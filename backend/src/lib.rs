use std::{
    ffi::{CStr, CString},
    fs, io::Write,
    os::raw::c_char,
    path::{Path, PathBuf},
    collections::{HashMap,HashSet},
    process::{Command, Output, Stdio},
    sync::{Mutex,OnceLock},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
    panic::{catch_unwind, AssertUnwindSafe},
};

const BACKUP_PREFIX: &str = "parch-driver-backup-";

#[derive(Clone)]
struct Profile { name: &'static str, description: &'static str, category: &'static str, packages: &'static [&'static str], module: &'static str }
const PROFILES: &[Profile] = &[
    Profile{name:"NVIDIA Proprietary (Prebuilt)",description:"Prebuilt NVIDIA kernel module for the standard linux kernel; choose a DKMS profile for other kernel variants",category:"GPU",packages:&["nvidia","nvidia-utils","nvidia-settings"],module:"nvidia"},
    Profile{name:"NVIDIA Open (Prebuilt)",description:"Prebuilt open NVIDIA kernel module for the standard linux kernel; Turing-generation and newer GPUs only",category:"GPU",packages:&["nvidia-open","nvidia-utils","nvidia-settings"],module:"nvidia"},
    Profile{name:"NVIDIA Proprietary (LTS)",description:"Prebuilt proprietary NVIDIA kernel module for the linux-lts kernel",category:"GPU",packages:&["nvidia-lts","nvidia-utils","nvidia-settings"],module:"nvidia"},
    Profile{name:"NVIDIA Open Kernel Modules",description:"Open NVIDIA kernel modules for supported Turing-generation and newer GPUs; requires matching kernel headers",category:"GPU",packages:&["nvidia-open-dkms","nvidia-utils","nvidia-settings","dkms"],module:"nvidia"},
    Profile{name:"NVIDIA Proprietary DKMS",description:"Proprietary NVIDIA kernel driver for supported GPUs; requires matching kernel headers",category:"GPU",packages:&["nvidia-dkms","nvidia-utils","nvidia-settings","dkms"],module:"nvidia"},
    Profile{name:"NVIDIA Legacy 390xx",description:"Legacy driver branch for older NVIDIA GPUs; compatibility depends on the kernel and repositories",category:"GPU",packages:&["nvidia-390xx-dkms","nvidia-390xx-utils","dkms"],module:"nvidia"},
    Profile{name:"NVIDIA Legacy 470xx",description:"Legacy driver branch for Kepler-generation NVIDIA GPUs; package availability depends on the configured AUR helper",category:"GPU",packages:&["nvidia-470xx-dkms","nvidia-470xx-utils","dkms"],module:"nvidia"},
    Profile{name:"AMD Open Source",description:"Kernel AMDGPU driver with Mesa and Vulkan userspace support; legacy Radeon adapters are detected separately",category:"GPU",packages:&["mesa","vulkan-radeon"],module:""},
    Profile{name:"Intel Open Source",description:"Kernel i915 or xe driver with Mesa and Vulkan userspace support; the active module is detected at runtime",category:"GPU",packages:&["mesa","vulkan-intel"],module:""},
    Profile{name:"NetworkManager + WPA supplicant",description:"NetworkManager, WPA supplicant Wi-Fi authentication and connection editor",category:"Network",packages:&["networkmanager","wpa_supplicant","nm-connection-editor"],module:""},
    Profile{name:"iwd + NetworkManager",description:"Install NetworkManager and iwd; existing Wi-Fi backend configuration is not overwritten",category:"Network",packages:&["networkmanager","iwd"],module:""},
    Profile{name:"Broadcom Wi-Fi (broadcom-wl)",description:"Broadcom proprietary Wi-Fi driver via DKMS",category:"Network",packages:&["broadcom-wl-dkms","dkms"],module:"wl"},
    Profile{name:"RTL8821CE Wi-Fi",description:"Realtek RTL8821CE driver",category:"Network",packages:&["rtl8821ce-dkms-git","dkms"],module:"8821ce"},
    Profile{name:"PipeWire Audio",description:"PipeWire with ALSA, PulseAudio compatibility and WirePlumber",category:"Audio",packages:&["pipewire","pipewire-alsa","pipewire-pulse","wireplumber"],module:""},
    Profile{name:"Intel SOF Audio Firmware",description:"Intel Sound Open Firmware and ALSA use-case profiles for supported Intel audio controllers",category:"Audio",packages:&["sof-firmware","alsa-ucm-conf"],module:""},
    Profile{name:"Parch Bluetooth Stack",description:"Parch Bluetooth meta-package with BlueZ and Bluedevil",category:"Bluetooth",packages:&["parch-bluetooth","bluez","bluez-utils","bluedevil"],module:"btusb"},
    Profile{name:"BlueZ + KDE Bluedevil",description:"Standard Bluetooth stack with KDE integration",category:"Bluetooth",packages:&["bluez","bluez-utils","bluedevil"],module:"btusb"},
    Profile{name:"BlueZ + Blueman",description:"Standard Bluetooth stack with GTK Blueman",category:"Bluetooth",packages:&["bluez","bluez-utils","blueman"],module:"btusb"},
    Profile{name:"Android MTP File Transfer",description:"GVfs MTP support for Android phones and portable media devices",category:"USB",packages:&["gvfs-mtp"],module:""},
    Profile{name:"Apple Mobile Device Support",description:"libimobiledevice, ifuse and usbmuxd support for iPhone and iPad access",category:"USB",packages:&["libimobiledevice","ifuse","usbmuxd"],module:""},
];

fn quote(s: &str) -> String {
    let mut out=String::with_capacity(s.len()+2); out.push('"');
    for c in s.chars() { match c {'"'=>out.push_str("\\\""),'\\'=>out.push_str("\\\\"),'\n'=>out.push_str("\\n"),'\r'=>out.push_str("\\r"),'\t'=>out.push_str("\\t"),c if c<' '=>out.push(' '),_=>out.push(c)} }
    out.push('"'); out
}
fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).output().unwrap_or_else(|_| Output{status: std::process::ExitStatus::from_raw(127 << 8),stdout:vec![],stderr:format!("{program} not found").into_bytes()})
}
use std::os::unix::process::ExitStatusExt;
fn output_text(o: &Output) -> String { String::from_utf8_lossy(&o.stdout).trim().to_owned() }
fn host_command(program:&str,args:&[&str])->Output {
    if std::env::var_os("FLATPAK_ID").is_some(){let mut a=vec!["--host",program];a.extend_from_slice(args);run("flatpak-spawn",&a)}else{run(program,args)}
}
fn host_path_exists(path:&str)->bool{
    if std::env::var_os("FLATPAK_ID").is_some(){host_command("test",&["-e",path]).status.success()}
    else{Path::new(path).exists()}
}
fn host_read_text_option(path:&str)->Option<String>{
    if std::env::var_os("FLATPAK_ID").is_some(){
        let output=host_command("cat",&[path]);
        if output.status.success(){Some(String::from_utf8_lossy(&output.stdout).to_string())}else{None}
    }else{fs::read_to_string(path).ok()}
}
fn host_read_text(path:&str)->String{host_read_text_option(path).unwrap_or_default()}
fn host_read_bytes(path:&str)->Option<Vec<u8>>{
    if std::env::var_os("FLATPAK_ID").is_some(){
        let output=host_command("cat",&[path]);
        if output.status.success(){Some(output.stdout)}else{None}
    }else{fs::read(path).ok()}
}
fn host_command_timeout(program:&str,args:&[&str],seconds:u32)->Output{
    let duration=format!("{seconds}s");
    let mut timeout_args=vec!["--signal=TERM","--kill-after=2s",duration.as_str(),program];
    timeout_args.extend_from_slice(args);
    if executable_exists("timeout"){host_command("timeout",&timeout_args)}else{host_command(program,args)}
}
fn command_text(program:&str,args:&[&str])->String { let o=host_command(program,args); if o.status.success(){output_text(&o)}else{String::new()} }
fn installed_packages()->HashSet<String> { let out=host_command("pacman", &["-Qq"]); if out.status.success(){String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect()}else{HashSet::new()} }
fn packages_json(pkgs:&[&str])->String { pkgs.iter().map(|p|quote(p)).collect::<Vec<_>>().join(",") }
fn get_lspci()->String { command_text("lspci", &["-nnk"]) }
static LSPCI_CACHE:OnceLock<Mutex<Option<String>>>=OnceLock::new();
fn cached_lspci()->String{
    let cache=LSPCI_CACHE.get_or_init(||Mutex::new(None));
    if let Ok(mut guard)=cache.lock(){
        if let Some(raw)=guard.as_ref(){return raw.clone();}
        let raw=get_lspci();
        *guard=Some(raw.clone());
        raw
    }else{get_lspci()}
}
fn invalidate_lspci_cache(){
    if let Some(cache)=LSPCI_CACHE.get(){if let Ok(mut guard)=cache.lock(){*guard=None;}}
}
fn device_category(line:&str)->&'static str { let s=line.to_ascii_lowercase(); if s.contains("vga compatible controller")||s.contains("3d controller")||s.contains("display controller"){"GPU"}else if s.contains("audio device")||s.contains("audio controller")||s.contains("multimedia audio"){"Audio"}else if s.contains("network controller")||s.contains("ethernet controller")||s.contains("wireless"){"Network"}else if s.contains("bluetooth"){"Bluetooth"}else{"Other"} }
fn bluetooth_rfkill_status(raw:&str)->Option<&'static str>{
    if raw.trim().is_empty(){return None;}
    let mut in_bluetooth=false;
    let mut soft_blocked=false;
    let mut hard_blocked=false;
    for line in raw.lines(){
        let trimmed=line.trim();
        let lower=trimmed.to_ascii_lowercase();
        if lower.contains("bluetooth")&&trimmed.contains(':')&&!lower.starts_with("soft blocked")&&!lower.starts_with("hard blocked"){
            in_bluetooth=true;
            continue;
        }
        if !in_bluetooth{continue;}
        if let Some(value)=lower.strip_prefix("soft blocked:"){
            if value.trim()=="yes"{soft_blocked=true;}
        }else if let Some(value)=lower.strip_prefix("hard blocked:"){
            if value.trim()=="yes"{hard_blocked=true;}
            in_bluetooth=false;
        }else if !line.starts_with(' ')&&!line.starts_with('\t')&&!trimmed.is_empty(){
            in_bluetooth=false;
        }
    }
    Some(if hard_blocked{"hard-blocked"}else if soft_blocked{"soft-blocked"}else{"unblocked"})
}
fn hardware_json_from(raw:&str)->String {
    let bt_service=host_command("systemctl",&["is-active","bluetooth"]).status.success();
    let rfkill_text=command_text("rfkill",&["list"]);
    let rfkill=bluetooth_rfkill_status(&rfkill_text);
    let lsmod=command_text("lsmod",&[]);
    let bt_module=lsmod.lines().any(|line|line.starts_with("btusb ")||line.starts_with("bluetooth "));
    let mut devices:Vec<String>=Vec::new();
    let mut current:Option<(String,String,String,String,Vec<String>)>=None;
    let push_device=|devices:&mut Vec<String>,pci:&str,name:&str,category:&str,driver:&str,modules:&[String],bus:&str|{
        let module_json=modules.iter().map(|module|quote(module)).collect::<Vec<_>>().join(",");
        let driver_json=if driver.is_empty(){"null".to_string()}else{quote(driver)};
        let bluetooth_fields=if category=="Bluetooth"{
            format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,rfkill.map(quote).unwrap_or_else(||"null".into()))
        }else{String::new()};
        devices.push(format!("{{\"pci\":{},\"name\":{},\"category\":{},\"driver\":{},\"modules\":[{}],\"bus\":{}{} }}",
            quote(pci),quote(name),quote(category),driver_json,module_json,quote(bus),bluetooth_fields));
    };
    for line in raw.lines(){
        if !line.starts_with(' ')&&!line.starts_with('\t')&&!line.trim().is_empty(){
            if let Some((pci,name,category,driver,modules))=current.take(){
                push_device(&mut devices,&pci,&name,&category,&driver,&modules,"pci");
            }
            let mut parts=line.splitn(2,": ");
            let left=parts.next().unwrap_or("");
            let name=parts.next().unwrap_or(line);
            let pci=left.split_whitespace().next().unwrap_or("").to_string();
            current=Some((pci,name.to_string(),device_category(line).to_string(),String::new(),Vec::new()));
        }else if let Some((_,_,_,driver,modules))=current.as_mut(){
            let value=line.trim();
            if let Some(found)=value.strip_prefix("Kernel driver in use:"){
                *driver=found.trim().to_string();
            }else if let Some(found)=value.strip_prefix("Kernel modules:"){
                *modules=found.split(',').map(str::trim).filter(|module|!module.is_empty()).map(str::to_owned).collect();
            }
        }
    }
    if let Some((pci,name,category,driver,modules))=current.take(){
        push_device(&mut devices,&pci,&name,&category,&driver,&modules,"pci");
    }
    // Enumerate every attached USB device. Do not collapse devices by category:
    // a phone, storage device and keyboard can all be connected at once.
    let usb=command_text("lsusb",&[]);
    let usb_details=command_text("usb-devices",&[]);
    let mut usb_metadata:HashMap<String,(Vec<String>,Vec<String>)>=HashMap::new();
    for block in usb_details.split("\n\n"){
        let mut vendor=String::new();
        let mut product=String::new();
        let mut drivers:Vec<String>=Vec::new();
        let mut classes:Vec<String>=Vec::new();
        for line in block.lines(){
            let trimmed=line.trim();
            if let Some(value)=trimmed.strip_prefix("P:"){
                for field in value.split_whitespace(){
                    if let Some(v)=field.strip_prefix("Vendor="){vendor=v.to_ascii_lowercase();}
                    if let Some(v)=field.strip_prefix("ProdID="){product=v.to_ascii_lowercase();}
                }
            }
            if let Some(value)=trimmed.strip_prefix("I:"){
                for field in value.split_whitespace(){
                    if let Some(class)=field.strip_prefix("Cls="){
                        let code=class.split('(').next().unwrap_or("").to_ascii_lowercase();
                        if !code.is_empty()&&!classes.contains(&code){classes.push(code);}
                    }
                }
            }
            if let Some(value)=line.split("Driver=").nth(1){
                let driver=value.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                if !driver.is_empty()&&driver!="(none)"&&!drivers.contains(&driver){drivers.push(driver);}
            }
        }
        if !vendor.is_empty()&&!product.is_empty(){usb_metadata.insert(format!("{}:{}",vendor,product),(drivers,classes));}
    }
    for line in usb.lines(){
        let Some(id_pos)=line.find("ID ") else{continue;};
        let tail=&line[id_pos+3..];
        let mut fields=tail.split_whitespace();
        let id=fields.next().unwrap_or("").to_ascii_lowercase();
        if !id.contains(':'){continue;}
        let product=fields.collect::<Vec<_>>().join(" ");
        let lower=product.to_ascii_lowercase();
        let (drivers,classes)=usb_metadata.get(&id).cloned().unwrap_or_default();
        let driver=drivers.join(", ");
        let driver_lower=driver.to_ascii_lowercase();
        let has_class=|code:&str|classes.iter().any(|class|class==code);
        if lower.contains("root hub"){continue;}
        let (kind,icon)=if ["android","iphone","ipad","smartphone","mobile","mtp","ptp","galaxy","redmi","poco","oneplus","huawei mobile","honor","oppo","vivo","realme","pixel","xperia","nokia mobile","motorola mobile"].iter().any(|v|lower.contains(v))||driver_lower.contains("mtp"){
            ("Phone","phone-symbolic")
        }else if ["mass storage","flash disk","usb drive","thumb drive","storage"].iter().any(|v|lower.contains(v))||has_class("08")||driver_lower.contains("usb-storage")||driver_lower.contains("uas"){
            ("Storage","drive-removable-media-symbolic")
        }else if lower.contains("gamepad")||lower.contains("controller")||lower.contains("joystick"){
            ("Controller","input-gaming-symbolic")
        }else if lower.contains("printer")||has_class("07"){
            ("Printer","printer-symbolic")
        }else if lower.contains("hub")||has_class("09"){
            ("Hub","network-wired-symbolic")
        }else if lower.contains("webcam")||lower.contains("camera")||has_class("0e")||has_class("06")||driver_lower.contains("uvcvideo"){
            ("Camera","camera-web-symbolic")
        }else if lower.contains("keyboard")||lower.contains("mouse")||lower.contains("hid")||has_class("03")||driver_lower.contains("usbhid"){
            ("Input","input-keyboard-symbolic")
        }else if lower.contains("audio")||lower.contains("headset")||lower.contains("sound")||has_class("01")||driver_lower.contains("snd-usb-audio"){
            ("Audio","audio-card-symbolic")
        }else if lower.contains("bluetooth")||lower.contains("bt adapter")||has_class("e0")||driver_lower.contains("btusb"){
            ("Bluetooth","bluetooth-symbolic")
        }else if lower.contains("wireless")||lower.contains("wifi")||lower.contains("wlan")||lower.contains("ethernet")||has_class("02")||has_class("0a")||["r8152","rtl8xxxu","cdc_ether","rndis_host","asix","ax88179_178a"].iter().any(|v|driver_lower.contains(v)){
            ("Network","network-wireless-symbolic")
        }else{
            ("USB Device","drive-removable-media-symbolic")
        };
        let parts:Vec<&str>=line.split_whitespace().collect();
        let bus=parts.get(1).copied().unwrap_or("");
        let device=parts.get(3).copied().unwrap_or("");
        let location=format!("Bus {} Device {}",bus.trim_end_matches(','),device.trim_end_matches(':'));
        let modules=drivers.iter().map(|module|quote(module)).collect::<Vec<_>>().join(",");
        devices.push(format!("{{\"pci\":null,\"name\":{},\"category\":\"USB\",\"function_category\":{},\"driver\":{},\"modules\":[{}],\"bus\":\"usb\",\"device_type\":{},\"icon\":{},\"usb_id\":{},\"location\":{}}}",
            quote(if product.is_empty(){"USB device"}else{&product}),quote(match kind{"Bluetooth"=>"Bluetooth","Network"=>"Network","Audio"=>"Audio",_=>"USB"}),if driver.is_empty(){"null".into()}else{quote(&driver)},modules,
            quote(kind),quote(icon),quote(&id),quote(&location)));
        if kind=="Bluetooth"{existing_categories.insert("Bluetooth".into());}
    }
    if !existing_categories.contains("Bluetooth")&&fs::read_dir("/sys/class/bluetooth").map(|mut entries|entries.next().is_some()).unwrap_or(false){
        let modules=if bt_module{vec!["btusb".to_string()]}else{Vec::new()};
        let driver=if bt_module{"btusb"}else{""};
        push_device(&mut devices,"","Bluetooth Adapter","Bluetooth",driver,&modules,"sysfs");
    }
    format!("[{}]",devices.join(","))
}
fn gpu_json_from(raw:&str)->String {
    let mut vendors=Vec::new();
    let mut models=Vec::new();
    let mut adapters=Vec::new();
    let mut current:Option<(String,String,String,String,String,Vec<String>)>=None;
    let mut push=|row:&mut Option<(String,String,String,String,String,Vec<String>)>|{
        if let Some((pci,name,vendor,pci_id,driver,modules))=row.take(){
            let module_json=modules.iter().map(|m|quote(m)).collect::<Vec<_>>().join(",");
            adapters.push(format!("{{\"pci\":{},\"name\":{},\"vendor\":{},\"pci_id\":{},\"driver\":{},\"modules\":[{}]}}",
                quote(&pci),quote(&name),quote(&vendor),quote(&pci_id),if driver.is_empty(){"null".into()}else{quote(&driver)},module_json));
        }
    };
    for line in raw.lines(){
        let lower=line.to_ascii_lowercase();
        let is_gpu=lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller");
        if is_gpu{
            push(&mut current);
            let vendor=if lower.contains("nvidia")||lower.contains("[10de:"){"NVIDIA"}
                else if lower.contains("intel")||lower.contains("[8086:"){"Intel"}
                else if lower.contains("amd")||lower.contains("ati")||lower.contains("radeon")||lower.contains("advanced micro devices")||lower.contains("[1002:"){"AMD"}
                else{"Unknown"};
            let pci=line.split_whitespace().next().unwrap_or("").to_string();
            let name=line.split("]: ").last().unwrap_or(line).split(" [").next().unwrap_or("").trim().to_string();
            let pci_id=line.rfind('[').and_then(|i|line[i+1..].find(']').map(|e|line[i+1..i+1+e].to_string())).filter(|v|v.contains(':')).unwrap_or_default();
            if vendor!="Unknown"&&!vendors.contains(&vendor){vendors.push(vendor);}
            if !name.is_empty()&&!models.iter().any(|m|m==&name){models.push(name.clone());}
            current=Some((pci,name,vendor.to_string(),pci_id,String::new(),Vec::new()));
        }else if let Some((_,_,_,_,driver,modules))=current.as_mut(){
            let value=line.trim();
            if let Some(found)=value.strip_prefix("Kernel driver in use:"){*driver=found.trim().to_string();}
            else if let Some(found)=value.strip_prefix("Kernel modules:"){
                *modules=found.split(',').map(str::trim).filter(|m|!m.is_empty()).map(str::to_owned).collect();
            }
        }
    }
    push(&mut current);
    vendors.sort_unstable();
    let kernel=kernel_release();
    let headers=!kernel.is_empty()&&host_path_exists(&format!("/usr/lib/modules/{kernel}/build"));
    let secure=secure_boot_state().map(|v|v.to_string()).unwrap_or_else(||"null".into());
    let has_display=std::env::var_os("DISPLAY").is_some()||std::env::var_os("WAYLAND_DISPLAY").is_some();
    let opengl=if has_display&&executable_exists("glxinfo"){output_text(&host_command_timeout("glxinfo",&["-B"],3))}else{String::new()};
    let vulkan=if executable_exists("vulkaninfo"){output_text(&host_command_timeout("vulkaninfo",&["--summary"],4))}else{String::new()};
    format!("{{\"vendor\":{},\"model\":{},\"vendors\":[{}],\"adapters\":[{}],\"kernel_headers_available\":{},\"secure_boot\":{},\"opengl\":{},\"vulkan\":{}}}",
        quote(&if vendors.is_empty(){"Unknown".into()}else{vendors.join(", ")}),quote(&models.join(", ")),
        vendors.iter().map(|v|quote(v)).collect::<Vec<_>>().join(","),adapters.join(","),headers,secure,quote(&opengl),quote(&vulkan))
}
fn rfkill_wifi_status(raw:&str)->Option<&'static str>{
    if raw.trim().is_empty(){return None;}
    let mut in_wifi=false;
    let mut soft=false;
    let mut hard=false;
    for line in raw.lines(){
        let trimmed=line.trim();
        let lower=trimmed.to_ascii_lowercase();
        if (lower.contains("wireless lan")||lower.contains("wi-fi")||lower.contains("wifi")||lower.contains("wlan"))&&trimmed.contains(':'){
            in_wifi=true;continue;
        }
        if !in_wifi{continue;}
        if let Some(value)=lower.strip_prefix("soft blocked:"){if value.trim()=="yes"{soft=true;}}
        else if let Some(value)=lower.strip_prefix("hard blocked:"){if value.trim()=="yes"{hard=true;}in_wifi=false;}
        else if !line.starts_with(' ')&&!line.starts_with('\t')&&!trimmed.is_empty(){in_wifi=false;}
    }
    Some(if hard{"hard-blocked"}else if soft{"soft-blocked"}else{"unblocked"})
}
fn unit_active(unit:&str,user:bool)->bool{
    if user{host_command("systemctl",&["--user","is-active",unit]).status.success()}
    else{host_command("systemctl",&["is-active",unit]).status.success()}
}
fn services_json()->String{
    let rfkill=command_text("rfkill",&["list"]);
    let wifi=rfkill_wifi_status(&rfkill).map(quote).unwrap_or_else(||"null".into());
    format!("{{\"network_manager\":{},\"iwd\":{},\"bluetooth\":{},\"pipewire\":{},\"pipewire_pulse\":{},\"wireplumber\":{},\"pulseaudio\":{},\"wifi_rfkill\":{}}}",
        unit_active("NetworkManager.service",false),unit_active("iwd.service",false),unit_active("bluetooth.service",false),
        unit_active("pipewire.service",true)||unit_active("pipewire.socket",true),unit_active("pipewire-pulse.service",true)||unit_active("pipewire-pulse.socket",true),unit_active("wireplumber.service",true),
        unit_active("pulseaudio.service",true),wifi)
}
fn secure_boot_state()->Option<bool>{
    let secure_path=Path::new("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c");
    let legacy_path=Path::new("/sys/firmware/efi/vars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c/data");
    if let Some(bytes)=host_read_bytes(secure_path.to_str().unwrap_or_default()).or_else(||host_read_bytes(legacy_path.to_str().unwrap_or_default())){
        if bytes.len()>=5{return Some(bytes[4]==1);}
        if let Some(value)=bytes.first(){return Some(*value==1);}
    }
    if !host_path_exists("/sys/firmware/efi"){Some(false)}else{None}
}
fn system_json_from(raw:&str)->String {
    let cpu=fs::read_to_string("/proc/cpuinfo").unwrap_or_default().lines().find_map(|line|line.strip_prefix("model name\t:").map(str::trim).map(str::to_owned)).unwrap_or_else(||"Unknown".into());
    let mem=fs::read_to_string("/proc/meminfo").unwrap_or_default().lines().find_map(|line|line.strip_prefix("MemTotal:").and_then(|v|v.split_whitespace().next()).and_then(|v|v.parse::<f64>().ok()).map(|v|format!("{:.1} GB",v/1024.0/1024.0))).unwrap_or_else(||"Unknown".into());
    let host_file=host_read_text("/etc/hostname");let host=if host_file.trim().is_empty(){command_text("hostname",&[])}else{host_file.trim().to_owned()};
    let vendor=fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default().trim().to_owned();
    let model=fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default().trim().to_owned();
    let chassis_code=fs::read_to_string("/sys/class/dmi/id/chassis_type").unwrap_or_default();
    let chassis=match chassis_code.trim(){"3"|"4"|"5"|"6"|"7"=>"desktop","8"|"9"|"10"|"11"|"14"=>"laptop","30"|"31"|"32"=>"tablet",_=>"Unknown"};
    let os_release=host_read_text("/etc/os-release");
    let os=os_release.lines().find_map(|line|line.strip_prefix("PRETTY_NAME=").map(|v|v.trim().trim_matches('"').to_owned())).unwrap_or_else(||"Unknown".into());
    let kernel=command_text("uname",&["-r"]);
    let architecture=std::env::consts::ARCH;
    let kernel_flavor=if kernel.contains("-lts"){"lts"}else if kernel.contains("-zen"){"zen"}else if kernel.contains("-hardened"){"hardened"}else if kernel.contains("cachyos"){"cachyos"}else if kernel.contains("parch"){"parch"}else if kernel.contains("xanmod"){"xanmod"}else if kernel.contains("tkg"){"tkg"}else{"default"};
    let session_env=std::env::var("XDG_SESSION_TYPE").unwrap_or_default().to_ascii_lowercase();
    let session=if session_env=="wayland"||session_env=="x11"{session_env}else if std::env::var_os("WAYLAND_DISPLAY").is_some(){"wayland".into()}else if std::env::var_os("DISPLAY").is_some(){"x11".into()}else{"unknown".into()};
    let mut gpu_vendors=HashSet::new();
    for line in raw.lines(){let lower=line.to_ascii_lowercase();if lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller"){if lower.contains("nvidia")||lower.contains("[10de:"){gpu_vendors.insert("nvidia");}else if lower.contains("intel")||lower.contains("[8086:"){gpu_vendors.insert("intel");}else if lower.contains("amd")||lower.contains("ati")||lower.contains("radeon")||lower.contains("advanced micro devices")||lower.contains("[1002:"){gpu_vendors.insert("amd");}}}
    let hybrid=gpu_vendors.len()>1;
    let secure=secure_boot_state().map(|v|v.to_string()).unwrap_or_else(||"null".into());
    let kernel_build=!kernel.is_empty()&&host_path_exists(&format!("/usr/lib/modules/{kernel}/build"));
    format!("{{\"cpu\":{},\"memory\":{},\"architecture\":{},\"hostname\":{},\"os\":{},\"kernel\":{},\"kernel_flavor\":{},\"session\":{},\"vendor\":{},\"model\":{},\"chassis\":{},\"secure_boot\":{},\"hybrid_graphics\":{},\"kernel_headers_available\":{}}}",
        quote(&cpu),quote(&mem),quote(architecture),quote(&host),quote(&os),quote(&kernel),quote(kernel_flavor),quote(&session),quote(&vendor),quote(&model),quote(&chassis),secure,hybrid,kernel_build)
}
fn executable_exists(name:&str)->bool{
    if std::env::var_os("FLATPAK_ID").is_some(){
        return host_command("sh",&["-c","command -v \"$1\" >/dev/null 2>&1","sh",name]).status.success();
    }
    std::env::var_os("PATH").map(|paths|std::env::split_paths(&paths).any(|dir|dir.join(name).is_file())).unwrap_or(false)
}
fn nvidia_detected(raw:&str)->bool{
    raw.lines().any(|line|{
        let lower=line.to_ascii_lowercase();
        (lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller"))&&(lower.contains("nvidia")||lower.contains("[10de:"))
    })
}
fn hybrid_graphics(raw:&str)->bool{
    let mut vendors=HashSet::new();
    for line in raw.lines(){let lower=line.to_ascii_lowercase();if lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller"){
        if lower.contains("nvidia")||lower.contains("[10de:"){vendors.insert("nvidia");}
        else if lower.contains("intel")||lower.contains("[8086:"){vendors.insert("intel");}
        else if lower.contains("amd")||lower.contains("ati")||lower.contains("[1002:"){vendors.insert("amd");}
    }}
    vendors.contains("nvidia")&&vendors.len()>1
}
fn kernel_release()->String{command_text("uname",&["-r"])}
fn matching_kernel_headers()->Result<Vec<String>,String>{
    let kernel=kernel_release();
    if !kernel.is_empty()&&host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){return Ok(Vec::new());}
    let installed=installed_packages();
    let mappings=[
        ("cachyos-lts","linux-cachyos-lts","linux-cachyos-lts-headers"),
        ("cachyos-bore","linux-cachyos-bore","linux-cachyos-bore-headers"),
        ("cachyos-hardened","linux-cachyos-hardened","linux-cachyos-hardened-headers"),
        ("cachyos-rc","linux-cachyos-rc","linux-cachyos-rc-headers"),
        ("cachyos-server","linux-cachyos-server","linux-cachyos-server-headers"),
        ("cachyos","linux-cachyos","linux-cachyos-headers"),
        ("parch","linux-parch","linux-parch-headers"),
        ("xanmod","linux-xanmod","linux-xanmod-headers"),
        ("hardened","linux-hardened","linux-hardened-headers"),
        ("zen","linux-zen","linux-zen-headers"),
        ("lts","linux-lts","linux-lts-headers"),
        ("arch","linux","linux-headers"),
    ];
    let lower=kernel.to_ascii_lowercase();
    let selected=mappings.iter().find(|(token,package,_)|lower.contains(*token)&&installed.contains(*package));
    if let Some((_,_,header))=selected{return Ok(vec![(*header).to_string()]);}
    if lower.contains("arch")&&!lower.contains("parch")&&!lower.contains("cachyos")&&!lower.contains("xanmod")&&!lower.contains("hardened")&&!lower.contains("zen")&&!lower.contains("lts")&&installed.contains("linux"){
        return Ok(vec!["linux-headers".into()]);
    }
    Err(format!("Cannot identify a matching headers package for running kernel {kernel}. Install the exact headers package for this kernel before using a DKMS driver."))
}
fn rebuild_initramfs()->Result<(),String>{
    if executable_exists("mkinitcpio"){
        privileged(&["/usr/bin/mkinitcpio","-P"],None)
    }else if executable_exists("dracut"){
        privileged(&["/usr/bin/dracut","--regenerate-all","--force"],None)
    }else{Err("Neither mkinitcpio nor dracut is available to regenerate the initramfs.".into())}
}
fn configure_nvidia()->Result<(),String>{
    let path="/etc/modprobe.d/parch-dm-nvidia.conf";
    let previous=host_read_text_option(path);
    let content="# Managed by Parch Driver Manager.\nblacklist nouveau\noptions nouveau modeset=0\noptions nvidia_drm modeset=1\n";
    if let Err(error)=privileged(&["/usr/bin/tee",path],Some(content)){
        match previous{
            Some(old)=>{let _=privileged(&["/usr/bin/tee",path],Some(&old));}
            None=>{let _=privileged(&["/usr/bin/rm","-f",path],None);}
        }
        return Err(error);
    }
    if let Err(error)=rebuild_initramfs(){
        match previous{
            Some(old)=>{let _=privileged(&["/usr/bin/tee",path],Some(&old));}
            None=>{let _=privileged(&["/usr/bin/rm","-f",path],None);}
        }
        let _=rebuild_initramfs();
        return Err(error);
    }
    let legacy_path="/etc/modprobe.d/blacklist-nouveau.conf";
    if let Some(legacy)=host_read_text_option(legacy_path){
        let active:Vec<&str>=legacy.lines().map(str::trim).filter(|line|!line.is_empty()&&!line.starts_with('#')).collect();
        if active.len()==2&&active.contains(&"blacklist nouveau")&&active.contains(&"options nouveau modeset=0"){
            privileged(&["/usr/bin/rm","-f",legacy_path],None)?;
            if let Err(error)=rebuild_initramfs(){
                let _=privileged(&["/usr/bin/tee",legacy_path],Some(&legacy));
                let _=rebuild_initramfs();
                return Err(error);
            }
        }
    }
    Ok(())
}
fn remove_nvidia_configuration()->Result<(),String>{
    let app_path="/etc/modprobe.d/parch-dm-nvidia.conf";
    let app_previous=host_read_text_option(app_path);
    let legacy_path="/etc/modprobe.d/blacklist-nouveau.conf";
    let legacy_previous=host_read_text_option(legacy_path);
    let legacy_managed=legacy_previous.as_ref().map(|legacy|{
        let active:Vec<&str>=legacy.lines().map(str::trim).filter(|line|!line.is_empty()&&!line.starts_with('#')).collect();
        active.len()==2&&active.contains(&"blacklist nouveau")&&active.contains(&"options nouveau modeset=0")
    }).unwrap_or(false);
    privileged(&["/usr/bin/rm","-f",app_path],None)?;
    if legacy_managed{
        if let Err(error)=privileged(&["/usr/bin/rm","-f",legacy_path],None){
            if let Some(old)=app_previous.as_ref(){let _=privileged(&["/usr/bin/tee",app_path],Some(old));}
            return Err(error);
        }
    }
    if let Err(error)=rebuild_initramfs(){
        if let Some(old)=app_previous.as_ref(){let _=privileged(&["/usr/bin/tee",app_path],Some(old));}
        if legacy_managed{if let Some(old)=legacy_previous.as_ref(){let _=privileged(&["/usr/bin/tee",legacy_path],Some(old));}}
        let _=rebuild_initramfs();
        return Err(error);
    }
    Ok(())
}
fn nvidia_json_from(raw:&str)->String{
    let detected=nvidia_detected(raw);
    if !detected{return "{\"detected\":false}".into();}
    let smi=host_command_timeout("nvidia-smi",&["--query-gpu=name,driver_version,pci.bus_id","--format=csv,noheader"],8);
    let smi_ok=smi.status.success();
    let smi_text=if smi_ok{output_text(&smi)}else{String::new()};
    let smi_error=if smi_ok{String::new()}else{let value=String::from_utf8_lossy(&smi.stderr).trim().to_owned();if value.is_empty(){"nvidia-smi failed or timed out".into()}else{value}};
    let kernel=kernel_release();
    let headers=!kernel.is_empty()&&host_path_exists(&format!("/usr/lib/modules/{kernel}/build"));
    let mode=host_read_text("/sys/module/nvidia_drm/parameters/modeset").trim().to_string();
    let dkms=command_text("dkms",&["status"]);
    let modinfo=command_text("modinfo",&["nvidia"]);
    let secure=secure_boot_state().map(|v|v.to_string()).unwrap_or_else(||"null".into());
    format!("{{\"detected\":{},\"nvidia_smi_available\":{},\"nvidia_smi\":{},\"nvidia_smi_error\":{},\"nvidia_module_loaded\":{},\"nouveau_module_loaded\":{},\"nvidia_drm_module_loaded\":{},\"nvidia_drm_modeset\":{},\"kernel\":{},\"kernel_headers_available\":{},\"secure_boot\":{},\"dkms_status\":{},\"modinfo\":{},\"prime_run_available\":{}}}",
        detected,smi_ok,quote(&smi_text),quote(&smi_error),host_path_exists("/sys/module/nvidia"),host_path_exists("/sys/module/nouveau"),host_path_exists("/sys/module/nvidia_drm"),quote(&mode),quote(&kernel),headers,secure,quote(&dkms),quote(&modinfo),executable_exists("prime-run"))
}
fn hardware_json()->String{hardware_json_from(&get_lspci())}
fn gpu_json()->String{gpu_json_from(&get_lspci())}
fn system_json()->String{system_json_from(&get_lspci())}
fn snapshot()->String { let raw=cached_lspci();let devices=hardware_json_from(&raw);let gpu=gpu_json_from(&raw);let sys=system_json_from(&raw);let nvidia=nvidia_json_from(&raw);let services=services_json();let usb_count=devices.matches("\"category\":\"USB\"").count();format!("{{\"devices\":{},\"gpu\":{},\"system\":{},\"nvidia\":{},\"services\":{},\"usb\":{{\"count\":{}}}}}",devices,gpu,sys,nvidia,services,usb_count) }
fn active_gpu_module(raw:&str,vendor:&str,blacklist:&str)->String{
    let lines:Vec<&str>=raw.lines().collect();
    let mut fallback=String::new();
    for (index,line) in lines.iter().enumerate(){
        let lower=line.to_ascii_lowercase();
        let is_gpu=lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller");
        if !is_gpu{continue;}
        let matches_vendor=match vendor{
            "AMD"=>lower.contains("[1002:")||lower.contains("advanced micro devices")||lower.contains("radeon")||lower.contains("amd"),
            "Intel"=>lower.contains("[8086:")||lower.contains("intel"),
            _=>false,
        };
        if !matches_vendor{continue;}
        let end=((index+1)..lines.len()).find(|next|!lines[*next].starts_with(' ')&&!lines[*next].starts_with('\t')).unwrap_or(lines.len());
        let block=&lines[index+1..end];
        if let Some(module)=block.iter().find_map(|entry|entry.trim().strip_prefix("Kernel driver in use:").map(str::trim)){
            return module.to_string();
        }
        let advertised=block.iter().find_map(|entry|entry.trim().strip_prefix("Kernel modules:").map(str::trim)).unwrap_or("");
        let candidates:Vec<&str>=advertised.split(',').map(str::trim).filter(|module|match vendor{"AMD"=>*module=="amdgpu"||*module=="radeon","Intel"=>*module=="i915"||*module=="xe",_=>false}).collect();
        if let Some(blocked)=candidates.iter().find(|module|blacklist.lines().any(|entry|entry.trim()==format!("blacklist {}",module))){
            return (*blocked).to_string();
        }
        if candidates.len()==1{fallback=candidates[0].to_string();}
        else if vendor=="AMD"{
            if let Some(preferred)=candidates.first(){fallback=(*preferred).to_string();}
        }else if vendor=="Intel"{
            let preferred=if ["arc","dg1","dg2","meteor lake","lunar lake","panther lake","alchemist","battlemage"].iter().any(|token|lower.contains(*token)){"xe"}else{"i915"};
            if candidates.contains(&preferred){fallback=preferred.to_string();}
            else if let Some(available)=candidates.first(){fallback=(*available).to_string();}
        }
    }
    fallback
}
fn profile_primary_package(profile:&Profile)->Option<&'static str>{
    if profile.name.starts_with("AMD Open Source")||profile.name.starts_with("Intel Open Source"){
        profile.packages.get(1).copied().or_else(||profile.packages.first().copied())
    }else if profile.name.starts_with("iwd + NetworkManager"){
        profile.packages.get(1).copied().or_else(||profile.packages.first().copied())
    }else if profile.name.starts_with("BlueZ + KDE")||profile.name.starts_with("BlueZ + Blueman"){
        profile.packages.get(2).copied().or_else(||profile.packages.first().copied())
    }else{
        profile.packages.first().copied()
    }
}
fn gpu_vendor_detected(raw:&str,vendor:&str)->bool{
    raw.lines().any(|line|{
        let lower=line.to_ascii_lowercase();
        let is_gpu=lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller");
        if !is_gpu{return false;}
        match vendor{
            "NVIDIA"=>lower.contains("nvidia")||lower.contains("[10de:"),
            "AMD"=>lower.contains("advanced micro devices")||lower.contains("radeon")||lower.contains("amd")||lower.contains("[1002:"),
            "Intel"=>lower.contains("intel")||lower.contains("[8086:"),
            _=>false,
        }
    })
}
fn nvidia_model_has(raw:&str,tokens:&[&str])->bool{
    raw.lines().any(|line|{
        let lower=line.to_ascii_lowercase();
        let is_gpu=(lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller"))
            &&(lower.contains("nvidia")||lower.contains("[10de:"));
        is_gpu&&tokens.iter().any(|token|lower.contains(*token))
    })
}
fn nvidia_legacy_390(raw:&str)->bool{
    nvidia_model_has(raw,&["geforce gtx 4","geforce gtx 5","geforce gt 4","geforce gt 5","geforce 8","geforce 9","geforce 100","geforce 200","geforce 300","fermi","tesla c1060","tesla c2050","tesla c2070","tesla c2075","g80","g92","g94","gt200","gf100","gf104","gf106","gf108","gf110","gf114","gf116","gf117","gf118","gf119"])
}
fn nvidia_legacy_470(raw:&str)->bool{
    !nvidia_legacy_390(raw)
        && nvidia_model_has(raw,&["geforce gtx 6","geforce gtx 7","geforce gt 6","geforce gt 7","quadro k","tesla k","kepler","gk10","gk20"])
        && !nvidia_model_has(raw,&["gtx 750","gtx 750 ti"])
}
fn nvidia_open_supported(raw:&str)->bool{
    nvidia_model_has(raw,&["geforce rtx 20","geforce rtx 30","geforce rtx 40","geforce rtx 50","geforce gtx 16","quadro rtx","turing","ampere","ada","blackwell","tu10","tu11","ga10","gh10","gh20","ad10","gb20","a100","h100","l4","l40","a10","a40","a6000"])
}
fn network_device_matches(raw:&str,vendor_tokens:&[&str])->bool{
    raw.lines().any(|line|{
        let lower=line.to_ascii_lowercase();
        let is_network=lower.contains("network controller")||lower.contains("ethernet controller")||lower.contains("wireless")||lower.contains("wi-fi");
        is_network&&vendor_tokens.iter().any(|token|lower.contains(*token))
    })
}
fn profiles_json(category:&str)->String {
    let raw=cached_lspci().to_ascii_lowercase();
    let has_intel_sof_audio=raw.lines().any(|line|{
        let audio=line.contains("audio device")||line.contains("audio controller")||line.contains("multimedia audio");
        let sof_generation=["smart sound technology","cavs","audio dsp","sof","sst","tiger lake","alder lake","raptor lake","meteor lake","lunar lake","panther lake"].iter().any(|token|line.contains(*token));
        audio&&line.contains("intel")&&sof_generation
    });
    let installed=installed_packages();
    let mut updates=command_text("pacman",&["-Qu"]);
    let aur_updates=if executable_exists("paru"){command_text("paru",&["-Qua"])}else if executable_exists("yay"){command_text("yay",&["-Qua"])}else{String::new()};
    if !aur_updates.is_empty(){updates.push('\n');updates.push_str(&aur_updates);}
    let blacklist=host_read_text("/etc/modprobe.d/parch-dm-blacklist.conf");
    let running_kernel=kernel_release();
    let kernel_build_ready=!running_kernel.is_empty()&&host_path_exists(&format!("/usr/lib/modules/{running_kernel}/build"));
    let header_result=if kernel_build_ready{Ok(Vec::new())}else{matching_kernel_headers()};
    let header_packages=header_result.clone().unwrap_or_default();
    let headers_identified=header_result.is_ok();
    let rows:Vec<String>=PROFILES.iter().enumerate()
        .filter(|(_,p)|(category=="ALL" || p.category==category)
            && (p.category!="GPU" || (p.name.starts_with("NVIDIA")&&gpu_vendor_detected(&raw,"NVIDIA")) || (p.name.starts_with("AMD")&&gpu_vendor_detected(&raw,"AMD")) || (p.name.starts_with("Intel")&&gpu_vendor_detected(&raw,"Intel")))
            && (p.name!="Intel SOF Audio Firmware" || has_intel_sof_audio)
            && (p.name!="Broadcom Wi-Fi (broadcom-wl)" || network_device_matches(&raw,&["broadcom","[14e4:"]))
            && (p.name!="RTL8821CE Wi-Fi" || network_device_matches(&raw,&["rtl8821ce","8821ce"]))
            && (!p.name.starts_with("NVIDIA Legacy 390") || nvidia_legacy_390(&raw))
            && (!p.name.starts_with("NVIDIA Legacy 470") || nvidia_legacy_470(&raw))
            && (!p.name.starts_with("NVIDIA Open") || nvidia_open_supported(&raw))
            && (!p.name.starts_with("NVIDIA Proprietary") || (!nvidia_legacy_390(&raw)&&!nvidia_legacy_470(&raw))))
        .map(|(i,p)|{
            let all_packages_installed=p.packages.iter().all(|pkg|installed.contains(*pkg));
            let uses_dkms=p.packages.iter().any(|package|package.contains("dkms"));
            let dkms_ready=!uses_dkms||kernel_build_ready;
            let key_installed=if p.name.starts_with("NVIDIA Proprietary (Prebuilt)") {
                installed.contains("nvidia")
            } else if p.name.starts_with("NVIDIA Open (Prebuilt)") {
                installed.contains("nvidia-open")
            } else if p.name.starts_with("NVIDIA Open") {
                installed.contains("nvidia-open-dkms")
            } else if p.name.starts_with("NVIDIA Proprietary (LTS)") {
                installed.contains("nvidia-lts")
            } else if p.name.starts_with("NVIDIA Proprietary") {
                installed.contains("nvidia-dkms")
            } else if p.name.starts_with("NVIDIA Legacy 470") {
                installed.contains("nvidia-470xx-dkms")
            } else if p.name.starts_with("NVIDIA Legacy 390") {
                installed.contains("nvidia-390xx-dkms")
            } else if p.name.starts_with("AMD") {
                installed.contains("vulkan-radeon")
            } else if p.name.starts_with("Intel Open") {
                installed.contains("vulkan-intel")
            } else if p.name.starts_with("NetworkManager + WPA") {
                installed.contains("networkmanager")
            } else if p.name.starts_with("iwd + NetworkManager") {
                installed.contains("iwd")
            } else if p.name.starts_with("Broadcom") {
                installed.contains("broadcom-wl-dkms")
            } else if p.name.starts_with("RTL8821CE") {
                installed.contains("rtl8821ce-dkms-git")
            } else if p.name.starts_with("PipeWire") {
                installed.contains("pipewire")
            } else if p.name.starts_with("Intel SOF") {
                installed.contains("sof-firmware")
            } else if p.name.starts_with("Parch Bluetooth") {
                installed.contains("parch-bluetooth")
            } else if p.name.starts_with("BlueZ + KDE") {
                installed.contains("bluedevil")
            } else if p.name.starts_with("BlueZ + Blueman") {
                installed.contains("blueman")
            } else if p.name.starts_with("Android MTP") {
                installed.contains("gvfs-mtp")
            } else if p.name.starts_with("Apple Mobile") {
                installed.contains("libimobiledevice")||installed.contains("ifuse")||installed.contains("usbmuxd")
            } else { false };
            // Installed packages are not automatically considered app-owned. Ownership records protect packages that predate this application.
            let mut owned=profile_owned_packages(i);
            let previous_owned_count=owned.len();
            owned.retain(|package|installed.contains(package));
            if owned.len()!=previous_owned_count{let _=save_profile_owned_packages(i,&owned);}
            let managed=!owned.is_empty();
            let is_installed=all_packages_installed||key_installed||managed;
            let module=if p.name.starts_with("AMD"){active_gpu_module(&raw,"AMD",&blacklist)}else if p.name.starts_with("Intel"){active_gpu_module(&raw,"Intel",&blacklist)}else{p.module.to_string()};
            let module_disabled=if module.is_empty(){false}else{
                blacklist.lines().any(|line|line.trim()==format!("blacklist {}",module))
            };
            let update_available=p.packages.iter().any(|package|updates.lines().any(|line|line.split_whitespace().next()==Some(*package)));
            let mut owned_sorted:Vec<&str>=owned.iter().map(String::as_str).collect();
            owned_sorted.sort_unstable();
            let owned_json=owned_sorted.iter().map(|package|quote(package)).collect::<Vec<_>>().join(",");
            let mut shared:Vec<String>=owned.iter().filter(|package|{
                PROFILES.iter().enumerate().any(|(other_id,other)|other_id!=i&&other.packages.contains(&package.as_str())&&other.packages.iter().any(|required|*required!=package.as_str()&&installed.contains(*required)))
            }).cloned().collect();
            shared.sort();shared.dedup();
            let shared_json=shared.iter().map(|package|quote(package)).collect::<Vec<_>>().join(",");
            let mut missing:Vec<String>=p.packages.iter().filter(|package|!installed.contains(**package)).map(|package|(*package).to_string()).collect();
            if uses_dkms&&!kernel_build_ready{missing.extend(header_packages.iter().filter(|package|!installed.contains(*package)).cloned());}
            missing.sort();missing.dedup();
            let missing_json=missing.iter().map(|package|quote(package)).collect::<Vec<_>>().join(",");
            let headers_json=header_packages.iter().map(|package|quote(package)).collect::<Vec<_>>().join(",");
            let complete=all_packages_installed&&dkms_ready;
            format!("{{\"id\":{},\"category\":{},\"name\":{},\"description\":{},\"module\":{},\"packages\":[{}],\"owned_packages\":[{}],\"shared_packages\":[{}],\"missing_packages\":[{}],\"header_packages\":[{}],\"dkms_ready\":{},\"headers_identified\":{},\"installed\":{},\"complete\":{},\"managed\":{},\"module_disabled\":{},\"update_available\":{}}}",
                i,quote(p.category),quote(p.name),quote(p.description),quote(&module),packages_json(p.packages),owned_json,shared_json,missing_json,headers_json,dkms_ready,headers_identified,is_installed,complete,managed,module_disabled,update_available)
        }).collect();
    format!("[{}]",rows.join(","))
}
fn privileged(args:&[&str],input:Option<&str>)->Result<String,String>{
    if args.is_empty(){return Err("No privileged command was supplied.".into());}
    let backend=std::env::var("PARCH_DM_BACKEND").unwrap_or_else(|_|"pkexec".into());
    if !matches!(backend.as_str(),"pkexec"|"sudo"|"doas"|"none"){
        return Err("PARCH_DM_BACKEND must be pkexec, sudo, doas or none.".into());
    }
    let flatpak=std::env::var_os("FLATPAK_ID").is_some();
    let uid=host_command("id",&["-u"]);
    let already_root=uid.status.success()&&output_text(&uid).trim()=="0";
    let mut command=if already_root{
        if flatpak{let mut cmd=Command::new("flatpak-spawn");cmd.arg("--host").arg(args[0]).args(&args[1..]);cmd}
        else{let mut cmd=Command::new(args[0]);cmd.args(&args[1..]);cmd}
    }else{
        match backend.as_str(){
            "pkexec"=>{
                let mut cmd=if flatpak{let mut c=Command::new("flatpak-spawn");c.args(["--host","pkexec"]);c}else{Command::new("pkexec")};
                cmd.args(args);cmd
            }
            "sudo"=>{
                let mut cmd=if flatpak{let mut c=Command::new("flatpak-spawn");c.args(["--host","sudo","-A"]);c}else{let mut c=Command::new("sudo");c.arg("-A");c};
                cmd.arg("--").args(args);cmd
            }
            "doas"=>{
                let mut cmd=if flatpak{let mut c=Command::new("flatpak-spawn");c.args(["--host","doas","-n"]);c}else{let mut c=Command::new("doas");c.arg("-n");c};
                cmd.args(args);cmd
            }
            "none"=>return Err("PARCH_DM_BACKEND=none is allowed only when the application already runs as root.".into()),
            _=>unreachable!(),
        }
    };
    if input.is_some(){command.stdin(Stdio::piped());}
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child=command.spawn().map_err(|e|format!("Unable to start privileged command: {e}"))?;
    if let Some(data)=input{
        if let Some(mut stdin)=child.stdin.take(){
            if let Err(error)=stdin.write_all(data.as_bytes()){
                let _=child.kill();
                let _=child.wait();
                return Err(error.to_string());
            }
        }
    }
    let output=child.wait_with_output().map_err(|e|e.to_string())?;
    if output.status.success(){Ok(output_text(&output))}
    else{
        let message=String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if message.is_empty(){format!("{} exited with status {}",args[0],output.status)}else{message})
    }
}
fn rollback_packages_added_since(packages:&[String],before:&HashSet<String>)->Result<(),String>{
    let current=installed_packages();
    let newly_installed:Vec<String>=packages.iter().filter(|package|!before.contains(*package)&&current.contains(*package)).cloned().collect();
    rollback_new_packages(&newly_installed)
}
fn install_packages(packages:&[String])->Result<(),String>{
    if packages.is_empty(){return Ok(());}
    let before=installed_packages();
    let mut aur=Vec::new();
    for package in packages{
        if !package.chars().all(|c|c.is_ascii_alphanumeric()||"@._+-".contains(c)){return Err(format!("Unsafe package name: {package}"));}
        if !host_command("pacman",&["-Si",package]).status.success(){aur.push(package.clone());}
    }
    let running_as_root=String::from_utf8_lossy(&host_command("id",&["-u"]).stdout).trim()=="0";
    let helper=if running_as_root{None}else if executable_exists("paru"){Some("paru")}else if executable_exists("yay"){Some("yay")}else{None};
    if !aur.is_empty()&&helper.is_none(){
        return Err(if running_as_root{
            format!("AUR packages require a regular user account; do not run the application as root. Missing AUR packages: {}",aur.join(", "))
        }else{
            format!("These packages are not available in configured pacman repositories: {}. Install paru or yay to use this profile.",aur.join(", "))
        });
    }
    let operation=if let Some(helper)=helper{
        let mut args=vec!["-S","--needed","--noconfirm"];
        args.extend(packages.iter().map(|package|package.as_str()));
        let output=host_command(helper,&args);
        if output.status.success(){Ok(())}else{
            let message=String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(if message.is_empty(){format!("{helper} could not complete the package transaction.")}else{message})
        }
    }else{
        let mut args=vec!["/usr/bin/pacman","-S","--needed","--noconfirm"];
        args.extend(packages.iter().map(|package|package.as_str()));
        privileged(&args,None).map(|_|())
    };
    if let Err(error)=operation{
        let rollback=rollback_packages_added_since(packages,&before);
        let suffix=if rollback.is_ok(){" Newly installed requested packages were rolled back."}else{" WARNING: automatic rollback failed."};
        return Err(format!("{error}.{suffix}"));
    }
    Ok(())
}
fn rollback_new_packages(packages:&[String])->Result<(),String>{
    if packages.is_empty(){return Ok(());}
    let mut args=vec!["/usr/bin/pacman","-R","--noconfirm"];
    args.extend(packages.iter().map(|package|package.as_str()));
    privileged(&args,None).map(|_|())
}
fn result(ok:bool,message:&str)->String{format!("{{\"ok\":{},\"message\":{}}}",ok,quote(message))}
fn operate(action:&str,id:usize)->String {
    if !matches!(action,"install"|"update"|"remove"|"disable"|"enable"){return result(false,"Unsupported driver operation.");}
    let Some(profile)=PROFILES.get(id) else{return result(false,"Unknown driver profile")};
    if profile.name.starts_with("NVIDIA"){
        let gpu_raw=cached_lspci().to_ascii_lowercase();
        if profile.name.starts_with("NVIDIA Legacy 390")&&!nvidia_legacy_390(&gpu_raw){return result(false,"The detected NVIDIA adapter is not identified as a supported 390-series legacy GPU.");}
        if profile.name.starts_with("NVIDIA Legacy 470")&&!nvidia_legacy_470(&gpu_raw){return result(false,"The detected NVIDIA adapter is not identified as a supported 470-series Kepler GPU.");}
        if profile.name.starts_with("NVIDIA Open")&&!nvidia_open_supported(&gpu_raw){return result(false,"NVIDIA open kernel modules require a detected Turing-generation or newer GPU.");}
        if profile.name.starts_with("NVIDIA Proprietary")&&(nvidia_legacy_390(&gpu_raw)||nvidia_legacy_470(&gpu_raw)){return result(false,"The current proprietary NVIDIA profile does not match this legacy GPU. Choose the matching legacy profile shown for the detected adapter.");}
    }
    let installed=installed_packages();
    if action=="install"||action=="update"||action=="remove"{
        if action=="install"||action=="update"{
            let mut packages:Vec<String>=profile.packages.iter().map(|package|(*package).to_string()).collect();
            if action=="update"{
                packages.retain(|package|installed.contains(package));
                if packages.is_empty(){return result(false,"No installed packages in this profile have an available update.");}
            }
            let mut install_prime=false;
            if profile.name.starts_with("NVIDIA"){
                let raw=get_lspci();
                if !nvidia_detected(&raw){return result(false,"No NVIDIA GPU was detected. Installation was stopped.");}
                if secure_boot_state()!=Some(false){return result(false,"Secure Boot is enabled or could not be verified. Resolve module-signing requirements before installing NVIDIA kernel modules.");}
                let running_kernel=kernel_release();
                if profile.name.contains("(LTS)")&&(!running_kernel.contains("-lts")||!installed.contains("linux-lts")||!host_path_exists(&format!("/usr/lib/modules/{running_kernel}"))){
                    return result(false,"This prebuilt driver requires the currently running linux-lts kernel to be installed. Boot linux-lts or choose a DKMS profile for your current kernel.");
                }
                if profile.name.contains("(Prebuilt)")&&(running_kernel.contains("-lts")||running_kernel.contains("-zen")||running_kernel.contains("-hardened")||running_kernel.contains("-cachyos")||running_kernel.contains("-parch")||running_kernel.contains("-tkg")||running_kernel.contains("-xanmod")||running_kernel.contains("-rt")||running_kernel.contains("-mainline")||running_kernel.contains("-liquorix")||!installed.contains("linux")||!host_path_exists(&format!("/usr/lib/modules/{running_kernel}"))){
                    return result(false,"This prebuilt driver requires the currently running standard linux kernel. Choose a DKMS profile for other kernel variants.");
                }
                if action=="install"&&hybrid_graphics(&raw)&&!installed.contains("nvidia-prime"){packages.push("nvidia-prime".into());install_prime=true;}
            }
            let uses_dkms=profile.packages.iter().any(|package|package.contains("dkms"));
            if action=="install"{packages.retain(|package|!installed.contains(package));}
            if uses_dkms{
                let kernel=kernel_release();
                if kernel.is_empty(){return result(false,"Unable to determine the running kernel version for DKMS.");}
                if !host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){
                    match matching_kernel_headers(){
                        Ok(headers)=>packages.extend(headers.into_iter().filter(|header|!installed.contains(header))),
                        Err(error)=>return result(false,&error),
                    }
                }
                if !installed.contains("dkms"){packages.push("dkms".into());}
            }
            packages.sort();packages.dedup();
            let newly_installed:Vec<String>=packages.iter().filter(|package|!installed.contains(*package)).cloned().collect();
            let newly_owned:Vec<String>=if action=="install"{newly_installed.iter().filter(|package|profile.packages.contains(&package.as_str())).cloned().collect()}else{Vec::new()};
            if let Err(error)=install_packages(&packages){
                let after=installed_packages();
                let residual:Vec<String>=packages.iter().filter(|package|!installed.contains(*package)&&after.contains(*package)&&profile.packages.contains(&package.as_str())).cloned().collect();
                if !residual.is_empty(){let _=add_profile_owned_packages(id,&residual);}
                return result(false,&error);
            }
            if action=="install"&&!newly_owned.is_empty(){
                if let Err(error)=add_profile_owned_packages(id,&newly_owned){
                    let rollback=rollback_new_packages(&newly_installed);
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed and ownership could not be recorded."};
                    return result(false,&format!("Unable to save profile package ownership: {error}.{suffix}"));
                }
            }
            if install_prime{
                if let Err(error)=mark_nvidia_prime_managed(){
                    let rollback=rollback_new_packages(&newly_installed);
                    if rollback.is_ok()&&!newly_owned.is_empty(){let _=remove_profile_owned_packages(id,&newly_owned);}
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed."};
                    return result(false,&format!("Unable to record ownership of the PRIME helper: {error}.{suffix}"));
                }
            }
            if uses_dkms{
                let kernel=kernel_release();
                if !host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){
                    let rollback=rollback_new_packages(&newly_installed);
                    if rollback.is_ok()&&!newly_owned.is_empty(){let _=remove_profile_owned_packages(id,&newly_owned);}
                    if install_prime{clear_nvidia_prime_managed();}
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: automatic package rollback failed."};
                    return result(false,&format!("The running kernel {kernel} still has no matching build tree for DKMS.{suffix}"));
                }
                if !executable_exists("dkms"){
                    let rollback=rollback_new_packages(&newly_installed);
                    if rollback.is_ok()&&!newly_owned.is_empty(){let _=remove_profile_owned_packages(id,&newly_owned);}
                    if install_prime{clear_nvidia_prime_managed();}
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: automatic package rollback failed."};
                    return result(false,&format!("The DKMS command is unavailable.{suffix}"));
                }
                if let Err(error)=privileged(&["/usr/bin/dkms","autoinstall","-k",&kernel],None){
                    let rollback=rollback_new_packages(&newly_installed);
                    if rollback.is_ok()&&!newly_owned.is_empty(){let _=remove_profile_owned_packages(id,&newly_owned);}
                    if install_prime{clear_nvidia_prime_managed();}
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: automatic package rollback failed."};
                    return result(false,&format!("DKMS build failed: {error}.{suffix}"));
                }
                if let Err(error)=privileged(&["/usr/bin/depmod","-a",&kernel],None){
                    let rollback=rollback_new_packages(&newly_installed);
                    if rollback.is_ok()&&!newly_owned.is_empty(){let _=remove_profile_owned_packages(id,&newly_owned);}
                    if install_prime{clear_nvidia_prime_managed();}
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: automatic package rollback failed."};
                    return result(false,&format!("Kernel module dependency refresh failed after DKMS: {error}.{suffix}"));
                }
            }
            if profile.name.starts_with("NVIDIA"){
                if let Err(error)=configure_nvidia(){
                    let rollback=rollback_new_packages(&newly_installed);
                    if rollback.is_ok()&&!newly_owned.is_empty(){let _=remove_profile_owned_packages(id,&newly_owned);}
                    if install_prime{clear_nvidia_prime_managed();}
                    let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: automatic package rollback failed."};
                    return result(false,&format!("Graphics boot configuration failed: {error}.{suffix}"));
                }
            }
            if (profile.category=="Network"||profile.category=="Bluetooth")&&!profile.module.is_empty()&&!host_path_exists(&format!("/sys/module/{}",profile.module)){
                if !host_command("modinfo",&[profile.module]).status.success(){
                    return result(false,&format!("The {} package set was installed, but kernel module {} is unavailable for this kernel.",profile.category,profile.module));
                }
                if let Err(error)=privileged(&["/usr/bin/modprobe",profile.module],None){
                    let hint=if secure_boot_state()==Some(true){" Secure Boot may require signing this third-party module."}else{""};
                    return result(false,&format!("The packages were installed, but module {} could not be loaded: {}.{}",profile.module,error,hint));
                }
            }
        }else{
            let owned=profile_owned_packages(id);
            let mut packages:Vec<String>=profile.packages.iter().filter(|package|installed.contains(**package)&&owned.contains(**package)).map(|package|(*package).to_string()).collect();
            let another_nvidia_profile_before=profile.name.starts_with("NVIDIA")&&PROFILES.iter().enumerate().any(|(other_id,other)|other_id!=id&&other.category=="GPU"&&other.name.starts_with("NVIDIA")&&other.packages.first().map(|driver_package|installed.contains(*driver_package)).unwrap_or(false));
            let driver_package_owned=profile_primary_package(profile).map(|driver_package|owned.contains(driver_package)).unwrap_or(false);

            let remove_prime=profile.name.starts_with("NVIDIA")&&driver_package_owned&&!another_nvidia_profile_before&&nvidia_prime_is_managed()&&installed.contains("nvidia-prime");
            if remove_prime{packages.push("nvidia-prime".into());}
            packages.sort_unstable();packages.dedup();
            if profile.name.starts_with("NVIDIA")&&packages.iter().any(|package|profile.packages.first().map(|driver|package.as_str()==*driver).unwrap_or(false))&&!executable_exists("mkinitcpio")&&!executable_exists("dracut"){
                return result(false,"Neither mkinitcpio nor dracut is available. NVIDIA packages were not removed because the initramfs cannot be updated safely.");
            }
            // Never remove packages still required by another declared profile.
            // Use -R rather than -Rns so unrelated optional dependencies are not cascaded away.
            let mut shared_packages=Vec::new();
            packages.retain(|package|{
                let shared=PROFILES.iter().enumerate().any(|(other_id,other)|other_id!=id&&other.packages.contains(&package.as_str())&&other.packages.iter().any(|required|*required!=package.as_str()&&installed.contains(*required)));
                if shared{shared_packages.push(package.clone());false}else{true}
            });
            let driver_package_removed=profile_primary_package(profile).map(|driver|packages.iter().any(|package|package.as_str()==driver)).unwrap_or(false);
            if !packages.is_empty(){
                let mut args=vec!["/usr/bin/pacman","-R","--noconfirm"];
                args.extend(packages.iter().map(|package|package.as_str()));
                if let Err(error)=privileged(&args,None){return result(false,&error);}
            }
            if profile.name.starts_with("NVIDIA")&&driver_package_removed{
                let remaining=installed_packages();
                let another_nvidia_profile=PROFILES.iter().enumerate().any(|(other_id,other)|other_id!=id&&other.category=="GPU"&&other.name.starts_with("NVIDIA")&&other.packages.first().map(|driver_package|remaining.contains(*driver_package)).unwrap_or(false));
                if !another_nvidia_profile{
                    if let Err(error)=remove_nvidia_configuration(){
                        let suffix=if packages.is_empty(){" No driver packages had to be restored."}else if install_packages(&packages).is_ok(){" Driver packages were restored."}else{" WARNING: package rollback also failed; do not reboot until the NVIDIA configuration is repaired."};
                        return result(false,&format!("NVIDIA boot configuration cleanup failed: {error}.{suffix}"));
                    }
                    if nvidia_prime_is_managed(){clear_nvidia_prime_managed();}
                }
            }
            let mut ownership_to_remove:Vec<String>=packages.iter().filter(|package|profile.packages.contains(&package.as_str())).cloned().collect();
            let remaining=installed_packages();
            for shared_package in &shared_packages{
                let target=PROFILES.iter().enumerate().find_map(|(other_id,other)|{
                    if other_id==id||!other.packages.contains(&shared_package.as_str()){return None;}
                    let primary=profile_primary_package(other)?;
                    let other_owned=profile_owned_packages(other_id);
                    if other_owned.contains(primary)&&remaining.contains(primary){Some(other_id)}else{None}
                });
                if let Some(target_id)=target{
                    if add_profile_owned_packages(target_id,&[shared_package.clone()]).is_ok(){ownership_to_remove.push(shared_package.clone());}
                }
            }
            if let Err(error)=remove_profile_owned_packages(id,&ownership_to_remove){
                return result(false,&format!("Packages were removed, but the profile ownership record could not be updated: {error}"));
            }
        }
        if profile.category=="Network"{
            let now_installed=installed_packages();
            for (package,unit) in [("networkmanager","NetworkManager.service"),("iwd","iwd.service")]{
                if now_installed.contains(package){
                    if let Err(error)=privileged(&["/usr/bin/systemctl","enable","--now",unit],None){
                        return result(false,&format!("Network packages were updated, but {unit} could not be enabled: {error}"));
                    }
                }else if action=="remove"{
                    if host_command("systemctl",&["is-active",unit]).status.success(){
                        if let Err(error)=privileged(&["/usr/bin/systemctl","stop",unit],None){
                            return result(false,&format!("Network packages were removed, but {unit} could not be stopped: {error}"));
                        }
                    }
                    let _=privileged(&["/usr/bin/systemctl","disable",unit],None);
                }
            }
        }
        if profile.category=="Audio"&&profile.name=="PipeWire Audio"{
            if action!="remove"{
                let output=host_command("systemctl",&["--user","enable","--now","pipewire.socket","pipewire-pulse.socket","wireplumber.service"]);
                if !output.status.success(){
                    let message=String::from_utf8_lossy(&output.stderr).trim().to_string();
                    return result(false,&format!("PipeWire packages were installed, but the user audio services could not be enabled: {}",if message.is_empty(){"systemd user session is unavailable"}else{&message}));
                }
            }else if !installed_packages().contains("pipewire"){
                let _=host_command("systemctl",&["--user","stop","wireplumber.service","pipewire-pulse.socket","pipewire.socket","pipewire-pulse.service","pipewire.service"]);
            }
        }
        if profile.category=="Bluetooth"{
            // Keep BlueZ running while any Bluetooth profile still owns the shared stack.
            let bluez_remains=installed_packages().contains("bluez");
            if action!="remove"||bluez_remains{
                if let Err(error)=privileged(&["/usr/bin/systemctl","enable","--now","bluetooth.service"],None){
                    return result(false,&format!("Package operation completed, but Bluetooth service state could not be enabled: {error}"));
                }
            }else{
                if host_command("systemctl",&["is-active","bluetooth.service"]).status.success(){
                    if let Err(error)=privileged(&["/usr/bin/systemctl","stop","bluetooth.service"],None){
                        return result(false,&format!("Bluetooth packages were removed, but the service could not be stopped: {error}"));
                    }
                }
                let _=privileged(&["/usr/bin/systemctl","disable","bluetooth.service"],None);
            }
        }
        return result(true,if action=="install"{"Driver profile installed. A reboot may be required."}else if action=="update"{"Installed driver packages were updated. A reboot may be required."}else{"Driver profile removed."});
    }
    if action=="enable"||action=="disable"{
        if profile.module.is_empty(){return result(false,"This profile has no kernel module");}
        if !profile.module.chars().all(|c|c.is_ascii_alphanumeric()||c=='_'||c=='-'){return result(false,"Invalid module name");}
        let path="/etc/modprobe.d/parch-dm-blacklist.conf";
        let old=host_read_text(path);
        let line=format!("blacklist {}",profile.module);
        let next=if action=="disable"{
            if old.lines().any(|entry|entry.trim()==line){old.clone()}
            else{format!("{}{}{}\n",old,if old.is_empty()||old.ends_with('\n'){""}else{"\n"},line)}
        }else{old.lines().filter(|entry|entry.trim()!=line).collect::<Vec<_>>().join("\n")};
        if let Err(error)=privileged(&["/usr/bin/tee",path],Some(&next)){
            if old.is_empty(){let _=privileged(&["/usr/bin/rm","-f",path],None);}
            else{let _=privileged(&["/usr/bin/tee",path],Some(&old));}
            return result(false,&error);
        }
        if let Err(error)=rebuild_initramfs(){
            if old.is_empty(){let _=privileged(&["/usr/bin/rm","-f",path],None);}
            else{let _=privileged(&["/usr/bin/tee",path],Some(&old));}
            let _=rebuild_initramfs();
            return result(false,&format!("Module blacklist was rolled back because initramfs regeneration failed: {error}"));
        }
        if action=="disable"&&!host_path_exists(&format!("/sys/module/{}",profile.module)){
            return result(true,"Kernel module blacklisted; it was not loaded, so no unload was needed.");
        }
        let args=if action=="disable"{vec!["/usr/bin/modprobe","-r",profile.module]}else{vec!["/usr/bin/modprobe",profile.module]};
        return match privileged(&args,None){Ok(_)=>result(true,"Kernel module state updated."),Err(error)=>result(false,&error)};
    }
    result(false,"Unsupported operation")
}
fn gpu_repair()->String{
    let raw=get_lspci();
    let has_nvidia=nvidia_detected(&raw);
    let installed=installed_packages();
    let has_nvidia_driver=installed.contains("nvidia")||installed.contains("nvidia-open")||installed.contains("nvidia-lts")||installed.iter().any(|p|p.starts_with("nvidia-")&&p.ends_with("-dkms"));
    let nvidia_secure_boot_blocked=has_nvidia&&has_nvidia_driver&&secure_boot_state()!=Some(false);
    let gpu_lines:Vec<&str>=raw.lines().collect();
    let mut modules:Vec<String>=Vec::new();
    for (index,line) in gpu_lines.iter().enumerate(){
        let lower=line.to_ascii_lowercase();
        if !(lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller")){continue;}
        let block_end=((index+1)..gpu_lines.len()).find(|next|!gpu_lines[*next].starts_with(' ')&&!gpu_lines[*next].starts_with('\t')).unwrap_or(gpu_lines.len());
        let block=gpu_lines[index..block_end].join("\n");
        if lower.contains("[1002:")||lower.contains("advanced micro devices")||lower.contains("radeon")||lower.contains("amd"){
            let active=block.lines().find_map(|entry|entry.trim().strip_prefix("Kernel driver in use:").map(str::trim)).unwrap_or("");
            let advertised=block.lines().find_map(|entry|entry.trim().strip_prefix("Kernel modules:").map(str::trim)).unwrap_or("");
            let chosen=if active=="amdgpu"||active=="radeon"{active}else{
                let candidates:Vec<&str>=advertised.split(',').map(str::trim).filter(|module|*module=="amdgpu"||*module=="radeon").collect();
                if let Some(candidate)=candidates.first(){*candidate}
                else{return result(false,"The AMD adapter did not advertise a supported amdgpu or radeon kernel module. No module was loaded.");}
            };
            if !modules.iter().any(|module|module.as_str()==chosen){modules.push(chosen.to_string());}
        }else if lower.contains("[8086:")||lower.contains("intel"){
            let active=block.lines().find_map(|entry|entry.trim().strip_prefix("Kernel driver in use:").map(str::trim)).unwrap_or("");
            let advertised=block.lines().find_map(|entry|entry.trim().strip_prefix("Kernel modules:").map(str::trim)).unwrap_or("");
            let candidates:Vec<&str>=advertised.split(',').map(str::trim).filter(|module|*module=="i915"||*module=="xe").collect();
            let preferred=if ["arc","dg1","dg2","meteor lake","lunar lake","panther lake","alchemist","battlemage"].iter().any(|token|lower.contains(*token)){"xe"}else{"i915"};
            let chosen=if active=="xe"||active=="i915"{active}else if candidates.contains(&preferred){preferred}else if let Some(candidate)=candidates.first(){*candidate}else{return result(false,"The Intel adapter did not advertise a supported i915 or xe kernel module. No module was loaded.");};
            if !host_command("modinfo",&[chosen]).status.success(){return result(false,&format!("The selected Intel graphics module {chosen} is unavailable for this kernel."));}
            if !modules.iter().any(|module|module.as_str()==chosen){modules.push(chosen.to_string());}
        }
    }
    if !modules.is_empty(){
        let kernel=kernel_release();
        if kernel.is_empty(){return result(false,"Unable to determine the running kernel version.");}
        if let Err(error)=privileged(&["/usr/bin/depmod","-a",&kernel],None){return result(false,&format!("Kernel module dependency refresh failed: {error}"));}
        for module in &modules{
            if !host_path_exists(&format!("/sys/module/{module}")){
                if !host_command("modinfo",&[module.as_str()]).status.success(){return result(false,&format!("The {module} kernel module is unavailable for the running kernel."));}
                if let Err(error)=privileged(&["/usr/bin/modprobe",module.as_str()],None){return result(false,&format!("Unable to load the {module} graphics module: {error}"));}
            }
        }
    }
    if !has_nvidia{
        if modules.is_empty(){return result(false,"No supported Intel or AMD graphics module was identified for repair.");}
        return result(true,"All detected Intel and AMD graphics modules were checked and missing supported modules were loaded. No packages or boot settings were changed.");
    }
    if !has_nvidia_driver{
        if !modules.is_empty(){return result(true,"Detected Intel/AMD graphics modules were checked and loaded. An NVIDIA adapter is also present, but no NVIDIA driver profile is installed yet.");}
        return result(false,"No NVIDIA driver package was found. Install a supported NVIDIA profile first.");
    }
    if nvidia_secure_boot_blocked{
        if !modules.is_empty(){return result(true,"Detected Intel/AMD graphics modules were checked and loaded. NVIDIA recovery was skipped because Secure Boot is enabled or could not be verified.");}
        return result(false,"Secure Boot is enabled or could not be verified. Resolve module-signing requirements before repairing NVIDIA.");
    }
    let kernel=kernel_release();
    if kernel.is_empty(){return result(false,"Unable to determine the running kernel version.");}
    let needs_dkms=installed.iter().any(|p|p.starts_with("nvidia-")&&p.ends_with("-dkms"));
    if needs_dkms&&!host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){
        let headers=match matching_kernel_headers(){Ok(v)=>v,Err(e)=>return result(false,&e)};
        if let Err(e)=install_packages(&headers){return result(false,&format!("Unable to install matching kernel headers: {e}"));}
        if !host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){
            return result(false,&format!("Headers were installed for available kernels, but the running kernel {kernel} still has no build tree. Boot the matching kernel and retry."));
        }
    }
    if needs_dkms{
        if !executable_exists("dkms"){return result(false,"The installed NVIDIA branch requires DKMS, but the dkms command is unavailable.");}
        if let Err(e)=privileged(&["/usr/bin/dkms","autoinstall","-k",&kernel],None){return result(false,&format!("DKMS rebuild failed: {e}"));}
    }
    if let Err(e)=privileged(&["/usr/bin/depmod","-a",&kernel],None){return result(false,&format!("depmod failed: {e}"));}
    if let Err(e)=configure_nvidia(){return result(false,&format!("NVIDIA boot configuration failed: {e}"));}
    if host_path_exists("/sys/module/nouveau"){
        return result(true,"NVIDIA configuration and initramfs were updated. Nouveau is still loaded; reboot before checking NVIDIA.");
    }
    let drm_mode=host_read_text("/sys/module/nvidia_drm/parameters/modeset");
    if host_path_exists("/sys/module/nvidia_drm")&&!matches!(drm_mode.trim(),"Y"|"1"){
        return result(true,"NVIDIA modules are loaded, but DRM modeset is still disabled in this session. Reboot to apply the new setting.");
    }
    if let Err(error)=privileged(&["/usr/bin/modprobe","-a","nvidia","nvidia_modeset","nvidia_uvm","nvidia_drm"],None){
        return result(false,&format!("Could not load the NVIDIA kernel modules: {error}"));
    }
    let smi=host_command_timeout("nvidia-smi",&[],8);
    if !smi.status.success(){
        let error=String::from_utf8_lossy(&smi.stderr).trim().to_string();
        let error=if error.is_empty(){"nvidia-smi failed or timed out".to_string()}else{error};
        return result(false,&format!("Kernel modules were rebuilt and loaded, but nvidia-smi failed: {error}"));
    }
    result(true,"NVIDIA modules were rebuilt, the initramfs was updated, and nvidia-smi responded. Reboot if the desktop still uses the previous graphics stack.")
}
fn managed_nvidia_prime_path()->PathBuf{
    // Keep ownership metadata shared between the native and Flatpak builds.
    let base=if std::env::var_os("FLATPAK_ID").is_some(){
        std::env::var_os("HOME").map(|home|PathBuf::from(home).join(".local/share"))
    }else{
        std::env::var_os("XDG_DATA_HOME").filter(|value|!value.is_empty()).map(PathBuf::from)
            .or_else(||std::env::var_os("HOME").map(|home|PathBuf::from(home).join(".local/share")))
    }.unwrap_or_else(||PathBuf::from("/tmp"));
    base.join("parch-driver-manager").join("nvidia-prime-managed")
}
fn nvidia_prime_is_managed()->bool{managed_nvidia_prime_path().is_file()}
fn mark_nvidia_prime_managed()->Result<(),String>{
    let path=managed_nvidia_prime_path();
    let parent=path.parent().ok_or_else(||"Invalid application data directory".to_string())?;
    fs::create_dir_all(parent).map_err(|e|e.to_string())?;
    fs::write(path,"nvidia-prime\n").map_err(|e|e.to_string())
}
fn clear_nvidia_prime_managed(){
    let _=fs::remove_file(managed_nvidia_prime_path());
}
fn profile_ownership_path(id:usize)->Option<PathBuf>{
    let profile=PROFILES.get(id)?;
    let mut slug=String::new();
    let mut separator=false;
    for character in profile.name.chars(){
        if character.is_ascii_alphanumeric(){
            if separator&&!slug.is_empty(){slug.push('-');}
            slug.push(character.to_ascii_lowercase());
            separator=false;
        }else{separator=true;}
    }
    let parent=managed_nvidia_prime_path().parent()?.to_path_buf();
    Some(parent.join(format!("profile-{slug}.packages")))
}
fn profile_owned_packages(id:usize)->HashSet<String>{
    let Some(profile)=PROFILES.get(id) else{return HashSet::new();};
    let Some(path)=profile_ownership_path(id) else{return HashSet::new();};
    fs::read_to_string(path).ok().into_iter().flat_map(|content|content.lines().map(str::trim).map(str::to_string).collect::<Vec<_>>())
        .filter(|package|profile.packages.contains(&package.as_str())).collect()
}
fn save_profile_owned_packages(id:usize,owned:&HashSet<String>)->Result<(),String>{
    let Some(profile)=PROFILES.get(id) else{return Err("Unknown driver profile".into());};
    let path=profile_ownership_path(id).ok_or_else(||"Invalid profile ownership path".to_string())?;
    let parent=path.parent().ok_or_else(||"Invalid profile ownership directory".to_string())?;
    fs::create_dir_all(parent).map_err(|error|error.to_string())?;
    let mut packages:Vec<&str>=owned.iter().map(String::as_str).filter(|package|profile.packages.contains(package)).collect();
    packages.sort_unstable();
    if packages.is_empty(){
        match fs::remove_file(&path){Ok(())=>Ok(()),Err(error) if error.kind()==std::io::ErrorKind::NotFound=>Ok(()),Err(error)=>Err(error.to_string())}
    }else{
        let temporary=path.with_extension("packages.tmp");
        let content=format!("{}\n",packages.join("\n"));
        fs::write(&temporary,content).map_err(|error|error.to_string())?;
        fs::rename(&temporary,&path).map_err(|error|error.to_string())
    }
}
fn add_profile_owned_packages(id:usize,packages:&[String])->Result<(),String>{
    let mut owned=profile_owned_packages(id);
    for package in packages{
        if PROFILES.get(id).map(|profile|profile.packages.contains(&package.as_str())).unwrap_or(false){owned.insert(package.clone());}
    }
    save_profile_owned_packages(id,&owned)
}
fn remove_profile_owned_packages(id:usize,packages:&[String])->Result<(),String>{
    let mut owned=profile_owned_packages(id);
    for package in packages{owned.remove(package);}
    save_profile_owned_packages(id,&owned)
}
fn backup_dir()->PathBuf{std::env::var_os("PARCH_DM_BACKUP_DIR").filter(|value|!value.is_empty()).map(PathBuf::from).unwrap_or_else(||std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/tmp")).join("ParchDriverBackups"))}
fn backup_create()->String{
    let dir=backup_dir();
    if let Err(e)=fs::create_dir_all(&dir){return result(false,&e.to_string())}
    let now=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let stamp=command_text("date",&["+%Y%m%d-%H%M%S"]);
    let stamp=if stamp.is_empty(){now.to_string()}else{stamp};
    let mut path=dir.join(format!("{BACKUP_PREFIX}{stamp}"));
    let mut suffix=1;
    while path.exists(){path=dir.join(format!("{BACKUP_PREFIX}{stamp}-{suffix}"));suffix+=1;}
    if let Err(e)=fs::create_dir_all(&path){return result(false,&e.to_string())}
    let date=command_text("date",&["+%Y-%m-%d %H:%M:%S"]);
    let date=if date.is_empty(){now.to_string()}else{date};
    let installed=installed_packages();
    let mut pkgs=Vec::new();
    for p in PROFILES{for pkg in p.packages{if installed.contains(*pkg)&&!pkgs.contains(pkg){pkgs.push(*pkg)}}}
    if installed.contains("nvidia-prime")&&!pkgs.contains(&"nvidia-prime"){pkgs.push("nvidia-prime");}
    pkgs.sort_unstable();
    let raw=get_lspci();
    let sys=system_json_from(&raw);
    let gpu=gpu_json_from(&raw);
    let hardware=hardware_json_from(&raw);
    let kernel=kernel_release();
    let flavor=if kernel.contains("-lts"){"lts"}else if kernel.contains("-zen"){"zen"}else if kernel.contains("-hardened"){"hardened"}else if kernel.contains("cachyos"){"cachyos"}else if kernel.contains("parch"){"parch"}else if kernel.contains("xanmod"){"xanmod"}else if kernel.contains("tkg"){"tkg"}else{"default"};
    let kernel_json=format!("{{\"version\":{},\"flavor\":{}}}",quote(&kernel),quote(flavor));
    let metadata=format!("{{\"date\":{},\"driver_count\":{},\"kernel\":{},\"system\":{},\"gpu\":{}}}",quote(&date),pkgs.len(),kernel_json,sys,gpu);
    let mut versions=String::new();
    for package in &pkgs{
        let version=host_command("pacman",&["-Q",package]);
        if version.status.success(){versions.push_str(&output_text(&version));versions.push('\n');}
    }
    let config_dir=path.join("managed-config");
    if let Err(error)=fs::create_dir_all(&config_dir){let _=fs::remove_dir_all(&path);return result(false,&format!("Unable to create managed configuration backup: {error}"));}
    for (source,name) in [
        ("/etc/modprobe.d/parch-dm-nvidia.conf","parch-dm-nvidia.conf"),
        ("/etc/modprobe.d/parch-dm-blacklist.conf","parch-dm-blacklist.conf"),
    ]{
        if let Some(content)=host_read_text_option(source){
            if let Err(error)=fs::write(config_dir.join(name),content){
                let _=fs::remove_dir_all(&path);
                return result(false,&format!("Unable to save managed configuration {name}: {error}"));
            }
        }
    }
    let mut ownership=String::new();
    for (id,profile) in PROFILES.iter().enumerate(){
        for package in profile_owned_packages(id){
            ownership.push_str(profile.name);
            ownership.push('\t');
            ownership.push_str(&package);
            ownership.push('\n');
        }
    }
    if let Err(error)=fs::write(path.join("managed-profiles.txt"),ownership){
        let _=fs::remove_dir_all(&path);
        return result(false,&format!("Unable to save profile ownership metadata: {error}"));
    }
    let prime_ownership=if nvidia_prime_is_managed(){"nvidia-prime\n"}else{""};
    if let Err(error)=fs::write(path.join("managed-nvidia-prime.txt"),prime_ownership){
        let _=fs::remove_dir_all(&path);
        return result(false,&format!("Unable to save PRIME ownership metadata: {error}"));
    }
    let write=fs::write(path.join("pkglist.txt"),format!("{}\n",pkgs.join("\n")))
        .and_then(|_|fs::write(path.join("package-versions.txt"),versions))
        .and_then(|_|fs::write(path.join("dkms-status.txt"),command_text("dkms",&["status"])))
        .and_then(|_|fs::write(path.join("modules.txt"),command_text("lsmod",&[])))
        .and_then(|_|fs::write(path.join("hardware.json"),hardware))
        .and_then(|_|fs::write(path.join("metadata.json"),metadata));
    match write{Ok(_)=>result(true,&path.to_string_lossy()),Err(e)=>{let _=fs::remove_dir_all(&path);result(false,&e.to_string())}}
}
fn dir_size(path:&Path)->u64{let mut total=0u64;if let Ok(entries)=fs::read_dir(path){for entry in entries.flatten(){let p=entry.path();if let Ok(meta)=fs::symlink_metadata(&p){if meta.file_type().is_symlink(){continue;}if meta.is_file(){total=total.saturating_add(meta.len());}else if meta.is_dir(){total=total.saturating_add(dir_size(&p));}}}}total}
fn backup_list()->String{
    let dir=backup_dir();let mut rows=Vec::new();
    if fs::create_dir_all(&dir).is_err(){return "[]".into();}
    if let Ok(items)=fs::read_dir(&dir){for item in items.flatten(){
        let path=item.path();let name=item.file_name().to_string_lossy().to_string();
        if !name.starts_with(BACKUP_PREFIX)||!path.is_dir(){continue;}
        let pkgs=fs::read_to_string(path.join("pkglist.txt")).unwrap_or_default();
        let count=pkgs.lines().filter(|x|!x.trim().is_empty()).count();
        let metadata=fs::read_to_string(path.join("metadata.json")).unwrap_or_default();
        let date=metadata.split("\"date\":\"").nth(1).and_then(|v|v.split('"').next()).unwrap_or_else(||name.trim_start_matches(BACKUP_PREFIX));
        rows.push(format!("{{\"name\":{},\"path\":{},\"date\":{},\"driver_count\":{},\"size_bytes\":{}}}",quote(&name),quote(&path.to_string_lossy()),quote(date),count,dir_size(&path)));
    }}
    rows.sort();format!("[{}]",rows.into_iter().rev().collect::<Vec<_>>().join(","))
}
fn restore_managed_configs(backup:&Path)->Result<(),String>{
    let config_dir=backup.join("managed-config");
    if !config_dir.is_dir(){return Ok(());}
    let managed=[
        ("parch-dm-nvidia.conf","/etc/modprobe.d/parch-dm-nvidia.conf"),
        ("parch-dm-blacklist.conf","/etc/modprobe.d/parch-dm-blacklist.conf"),
    ];
    let mut previous:Vec<(String,Option<String>)>=Vec::new();
    for (name,target) in managed{
        let old=host_read_text_option(target);
        let saved=config_dir.join(name);
        let saved_content=if saved.is_file(){
            match fs::read_to_string(&saved){
                Ok(content)=>Some(content),
                Err(error)=>{
                    for (path,content) in previous.iter().rev(){
                        match content{
                            Some(value)=>{let _=privileged(&["/usr/bin/tee",path],Some(value));}
                            None=>{let _=privileged(&["/usr/bin/rm","-f",path],None);}
                        }
                    }
                    if !previous.is_empty(){let _=rebuild_initramfs();}
                    return Err(format!("Unable to read saved managed configuration {name}: {error}"));
                }
            }
        }else{None};
        if saved_content==old{continue;}
        let operation=match saved_content.as_ref(){
            Some(content)=>privileged(&["/usr/bin/tee",target],Some(content)),
            None=>privileged(&["/usr/bin/rm","-f",target],None),
        };
        if let Err(error)=operation{
            for (path,content) in previous.iter().rev(){
                match content{
                    Some(value)=>{let _=privileged(&["/usr/bin/tee",path],Some(value));}
                    None=>{let _=privileged(&["/usr/bin/rm","-f",path],None);}
                }
            }
            if !previous.is_empty(){let _=rebuild_initramfs();}
            return Err(format!("Unable to restore managed configuration {target}: {error}"));
        }
        previous.push((target.to_string(),old));
    }
    if previous.is_empty(){return Ok(());}
    if let Err(error)=rebuild_initramfs(){
        for (path,content) in previous.iter().rev(){
            match content{
                Some(value)=>{let _=privileged(&["/usr/bin/tee",path],Some(value));}
                None=>{let _=privileged(&["/usr/bin/rm","-f",path],None);}
            }
        }
        let _=rebuild_initramfs();
        return Err(format!("Managed configuration was rolled back because initramfs regeneration failed: {error}"));
    }
    Ok(())
}
fn backup_action(action:&str,path:&str)->String{
    let root=match fs::canonicalize(backup_dir()){Ok(v)=>v,Err(e)=>return result(false,&format!("Backup directory is unavailable: {e}"))};
    let candidate=match fs::canonicalize(Path::new(path)){Ok(v)=>v,Err(e)=>return result(false,&format!("Backup path cannot be resolved: {e}"))};
    if candidate==root||!candidate.starts_with(&root)||!candidate.file_name().map(|x|x.to_string_lossy().starts_with(BACKUP_PREFIX)).unwrap_or(false)||!candidate.is_dir(){
        return result(false,"Invalid backup path");
    }
    if action=="delete"{return match fs::remove_dir_all(&candidate){Ok(_)=>result(true,"Backup deleted"),Err(e)=>result(false,&e.to_string())};}
    if action=="restore"{
        let data=match fs::read_to_string(candidate.join("pkglist.txt")){Ok(v)=>v,Err(e)=>return result(false,&e.to_string())};
        let mut allowed:HashSet<&str>=PROFILES.iter().flat_map(|profile|profile.packages.iter().copied()).collect();
        allowed.insert("nvidia-prime");
        let mut packages:Vec<String>=Vec::new();
        for package in data.lines().map(str::trim).filter(|p|!p.is_empty()){
            if !package.chars().all(|c|c.is_ascii_alphanumeric()||"@._+-".contains(c))||!allowed.contains(package){
                return result(false,"Backup contains an unrecognized or unsafe package name.");
            }
            if !packages.iter().any(|p|p==package){packages.push(package.to_string());}
        }
        let installed=installed_packages();
        let has_nvidia_driver=packages.iter().any(|package|package=="nvidia"||package=="nvidia-open"||package=="nvidia-lts"||(package.starts_with("nvidia-")&&package!="nvidia-prime"));
        if has_nvidia_driver&&secure_boot_state()!=Some(false){return result(false,"Secure Boot is enabled or could not be verified. Resolve module-signing requirements before restoring NVIDIA drivers.");}
        let uses_dkms=packages.iter().any(|package|package.contains("dkms"));
        if uses_dkms{
            let kernel=kernel_release();
            if kernel.is_empty(){return result(false,"Unable to determine the running kernel version for DKMS restore.");}
            if !host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){
                let headers=match matching_kernel_headers(){Ok(headers)=>headers,Err(error)=>return result(false,&error)};
                packages.extend(headers.into_iter().filter(|header|!installed.contains(header)));
            }
            if !installed.contains("dkms"){packages.push("dkms".into());}
        }
        packages.sort();packages.dedup();
        let newly_installed:Vec<String>=packages.iter().filter(|package|!installed.contains(*package)).cloned().collect();
        if let Err(error)=install_packages(&packages){return result(false,&error);}
        if uses_dkms{
            let kernel=kernel_release();
            if !host_path_exists(&format!("/usr/lib/modules/{kernel}/build")){
                let rollback=rollback_new_packages(&newly_installed);
                let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed."};
                return result(false,&format!("The running kernel {kernel} still has no matching build tree for DKMS restore.{suffix}"));
            }
            if !executable_exists("dkms"){
                let rollback=rollback_new_packages(&newly_installed);
                let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed."};
                return result(false,&format!("The DKMS command is unavailable during restore.{suffix}"));
            }
            if let Err(error)=privileged(&["/usr/bin/dkms","autoinstall","-k",&kernel],None){
                let rollback=rollback_new_packages(&newly_installed);
                let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed."};
                return result(false,&format!("DKMS restore build failed: {error}.{suffix}"));
            }
            if let Err(error)=privileged(&["/usr/bin/depmod","-a",&kernel],None){
                let rollback=rollback_new_packages(&newly_installed);
                let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed."};
                return result(false,&format!("Kernel module dependency refresh failed after restore: {error}.{suffix}"));
            }
        }
        if let Err(error)=restore_managed_configs(&candidate){
            let rollback=rollback_new_packages(&newly_installed);
            let suffix=if rollback.is_ok(){" Newly installed packages were rolled back."}else{" WARNING: package rollback failed."};
            return result(false,&format!("Unable to restore managed driver configuration: {error}.{suffix}"));
        }
        let ownership_file=candidate.join("managed-profiles.txt");
        let ownership_manifest_present=ownership_file.is_file();
        if let Ok(contents)=fs::read_to_string(&ownership_file){
            let installed_now=installed_packages();
            let mut restored:HashMap<usize,HashSet<String>>=HashMap::new();
            for line in contents.lines(){
                let Some((profile_name,package))=line.split_once('\t') else{return result(false,"Backup contains an invalid profile ownership record.");};
                let Some((profile_id,profile))=PROFILES.iter().enumerate().find(|(_,profile)|profile.name==profile_name) else{return result(false,"Backup references an unknown driver profile.");};
                if !profile.packages.contains(&package)||!package.chars().all(|c|c.is_ascii_alphanumeric()||"@._+-".contains(c)){
                    return result(false,"Backup contains an invalid owned package name.");
                }
                if installed_now.contains(package){restored.entry(profile_id).or_default().insert(package.to_string());}
            }
            for (profile_id,_) in PROFILES.iter().enumerate(){
                if let Err(error)=save_profile_owned_packages(profile_id,&restored.remove(&profile_id).unwrap_or_default()){
                    return result(false,&format!("Packages and configuration were restored, but ownership metadata could not be restored: {error}"));
                }
            }
        }
        let prime_ownership_file=candidate.join("managed-nvidia-prime.txt");
        if let Ok(ownership)=fs::read_to_string(prime_ownership_file){
            if ownership.lines().any(|line|line.trim()=="nvidia-prime")&&installed_packages().contains("nvidia-prime"){
                if let Err(error)=mark_nvidia_prime_managed(){return result(false,&format!("Backup restored, but PRIME ownership metadata could not be saved: {error}"));}
            }else{clear_nvidia_prime_managed();}
        }
        let restored_packages=installed_packages();
        if ownership_manifest_present{
            let network_managed=PROFILES.iter().enumerate().any(|(id,profile)|profile.category=="Network"&&!profile_owned_packages(id).is_empty());
            if network_managed{
                for (package,unit) in [("networkmanager","NetworkManager.service"),("iwd","iwd.service")]{
                    if restored_packages.contains(package){
                        if let Err(error)=privileged(&["/usr/bin/systemctl","enable","--now",unit],None){
                            return result(false,&format!("Backup packages and configuration were restored, but {unit} could not be enabled: {error}"));
                        }
                    }
                }
            }
            let bluetooth_managed=PROFILES.iter().enumerate().any(|(id,profile)|profile.category=="Bluetooth"&&!profile_owned_packages(id).is_empty());
            if bluetooth_managed&&restored_packages.contains("bluez"){
                if let Err(error)=privileged(&["/usr/bin/systemctl","enable","--now","bluetooth.service"],None){
                    return result(false,&format!("Backup packages and configuration were restored, but Bluetooth could not be enabled: {error}"));
                }
            }
            let pipewire_managed=PROFILES.iter().enumerate().any(|(id,profile)|profile.name=="PipeWire Audio"&&profile_owned_packages(id).contains("pipewire"));
            if pipewire_managed&&restored_packages.contains("pipewire"){
                let output=host_command("systemctl",&["--user","enable","--now","pipewire.socket","pipewire-pulse.socket","wireplumber.service"]);
                if !output.status.success(){
                    let message=String::from_utf8_lossy(&output.stderr).trim().to_string();
                    return result(false,&format!("Backup was restored, but PipeWire user services could not be enabled: {}",if message.is_empty(){"systemd user session is unavailable"}else{&message}));
                }
            }
        }
        return result(true,if packages.is_empty(){"Managed driver configuration restored; no packages needed installation."}else{"Backup packages, configuration, ownership metadata and services restored."});
    }
    result(false,"Unsupported backup action")
}

fn c_string(s:String)->*mut c_char{CString::new(s.replace('\0',"")).map(CString::into_raw).unwrap_or(ptr::null_mut())}
fn guarded<F:FnOnce()->String>(operation:F)->*mut c_char{
    match catch_unwind(AssertUnwindSafe(operation)){
        Ok(value)=>c_string(value),
        Err(_)=>c_string(result(false,"The native backend caught an unexpected internal panic.")),
    }
}
unsafe fn arg<'a>(p:*const c_char)->&'a str{if p.is_null(){""}else{unsafe{CStr::from_ptr(p)}.to_str().unwrap_or("")}}
#[no_mangle] pub extern "C" fn pdm_free_string(p:*mut c_char){if !p.is_null(){unsafe{drop(CString::from_raw(p));}}}
#[no_mangle] pub extern "C" fn pdm_invalidate_hardware_cache(){invalidate_lspci_cache();}
#[no_mangle] pub extern "C" fn pdm_snapshot_json()->*mut c_char{guarded(snapshot)}
#[no_mangle] pub unsafe extern "C" fn pdm_profiles_json(category:*const c_char)->*mut c_char{guarded(||profiles_json(unsafe{arg(category)}))}
#[no_mangle] pub unsafe extern "C" fn pdm_operation_json(action:*const c_char,id:u32)->*mut c_char{guarded(||operate(unsafe{arg(action)},id as usize))}
#[no_mangle] pub extern "C" fn pdm_backup_create_json()->*mut c_char{guarded(backup_create)}
#[no_mangle] pub extern "C" fn pdm_backup_list_json()->*mut c_char{guarded(backup_list)}
#[no_mangle] pub unsafe extern "C" fn pdm_backup_action_json(action:*const c_char,path:*const c_char)->*mut c_char{guarded(||backup_action(unsafe{arg(action)},unsafe{arg(path)}))}
#[no_mangle] pub extern "C" fn pdm_gpu_repair_json()->*mut c_char{guarded(gpu_repair)}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_has_a_supported_category_and_packages() {
        for p in PROFILES {
            assert!(matches!(p.category, "GPU" | "Network" | "Audio" | "Bluetooth" | "USB"));
            assert!(!p.name.is_empty());
            assert!(!p.packages.is_empty());
            assert!(p.packages.iter().all(|pkg| pkg.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c))));
        }
    }

    #[test]
    fn module_names_are_safe_for_argument_based_execution() {
        for p in PROFILES.iter().filter(|p| !p.module.is_empty()) {
            assert!(p.module.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
        }
    }

    #[test]
    fn json_quoting_escapes_control_characters() {
        assert_eq!(quote("a\nb\"c"), "\"a\\nb\\\"c\"");
    }
}
