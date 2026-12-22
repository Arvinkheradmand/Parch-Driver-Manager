use std::{
    ffi::{CStr, CString},
    fs, io::Write,
    os::{raw::c_char, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
    collections::HashSet,
    process::{Command, Output, Stdio},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
};

mod database;
mod device_databases;
mod hardware;
mod inventory;

const BACKUP_PREFIX: &str = "parch-driver-backup-";

#[derive(Clone)]
struct Profile { name: &'static str, description: &'static str, category: &'static str, packages: &'static [&'static str], module: &'static str }
const PROFILES: &[Profile] = &[
    Profile{name:"NVIDIA Open Kernel Modules",description:"Turing and newer GPUs: open kernel modules with DKMS for supported kernels",category:"GPU",packages:&["nvidia-open-dkms","nvidia-utils","nvidia-settings","nvidia-prime"],module:"nvidia"},
    Profile{name:"NVIDIA Legacy Proprietary (manual)",description:"Pre-Turing GPUs need a model-specific legacy branch; automatic package selection and installation are disabled",category:"GPU",packages:&["nvidia-580xx-dkms"],module:"nvidia"},
    Profile{name:"NVIDIA Generation Unknown",description:"GPU generation could not be identified safely; automatic driver installation is disabled",category:"GPU",packages:&["nvidia-open-dkms","nvidia-utils"],module:"nvidia"},
    Profile{name:"Intel CPU Microcode",description:"Intel processor microcode package; the bootloader entry may need an explicit microcode initrd line",category:"CPU",packages:&["intel-ucode"],module:""},
    Profile{name:"AMD CPU Microcode",description:"AMD processor microcode package; the bootloader entry may need an explicit microcode initrd line",category:"CPU",packages:&["amd-ucode"],module:""},
    Profile{name:"Linux Firmware Bundle",description:"Firmware files for supported Linux kernel drivers and devices; this does not add a missing kernel driver",category:"Firmware",packages:&["linux-firmware"],module:""},
    Profile{name:"AMD Open Source",description:"Open-source AMDGPU stack (Mesa, Xorg and Vulkan)",category:"GPU",packages:&["mesa","xf86-video-amdgpu","vulkan-radeon"],module:"amdgpu"},
    Profile{name:"Intel Open Source",description:"Open-source Intel graphics stack (Mesa and Vulkan); the active i915 or xe kernel driver is detected per device",category:"GPU",packages:&["mesa","vulkan-intel"],module:""},
    Profile{name:"Other GPU (Mesa)",description:"Generic Mesa userspace for detected open-source GPUs not matched to Intel, AMD or NVIDIA profiles; hardware acceleration depends on kernel and Mesa support",category:"GPU",packages:&["mesa"],module:""},
    Profile{name:"NetworkManager",description:"NetworkManager, connection editor and basic networking tools",category:"Network",packages:&["networkmanager","nm-connection-editor"],module:""},
    Profile{name:"NetworkManager + iwd tools",description:"NetworkManager and iwd packages; existing Wi-Fi backend configuration is not changed",category:"Network",packages:&["networkmanager","iwd"],module:""},
    Profile{name:"Broadcom Wi-Fi (broadcom-wl)",description:"Broadcom proprietary Wi-Fi driver via DKMS",category:"Network",packages:&["broadcom-wl-dkms"],module:"wl"},
    Profile{name:"RTL8821CE Wi-Fi",description:"Realtek RTL8821CE driver",category:"Network",packages:&["rtl8821ce-dkms-git"],module:"8821ce"},
    Profile{name:"PipeWire Audio",description:"PipeWire with ALSA, PulseAudio compatibility and WirePlumber",category:"Audio",packages:&["pipewire","pipewire-alsa","pipewire-pulse","wireplumber"],module:""},
    Profile{name:"Printing Core (IPP Everywhere)",description:"Driverless IPP printing support through CUPS; device and network support depends on printer capabilities",category:"Printer",packages:&["cups","cups-filters","ipp-usb"],module:""},
    Profile{name:"Gutenprint Printer Drivers",description:"Additional open-source printer drivers for supported models; check the supported-device list before installation",category:"Printer",packages:&["gutenprint"],module:""},
    Profile{name:"HP Printer Support",description:"HP device support through HPLIP; model-specific features and plugin requirements vary",category:"Printer",packages:&["hplip"],module:""},
    Profile{name:"SANE Scanner Backends",description:"Scanner backends for supported USB and network scanners; exact model support varies by backend",category:"Scanner",packages:&["sane","sane-airscan"],module:""},

    Profile{name:"BlueZ Core",description:"Desktop-independent Bluetooth service and command-line utilities",category:"Bluetooth",packages:&["bluez","bluez-utils"],module:"btusb"},
    Profile{name:"BlueZ + KDE Bluedevil",description:"Standard Bluetooth stack with KDE integration",category:"Bluetooth",packages:&["bluez","bluez-utils","bluedevil"],module:"btusb"},
    Profile{name:"BlueZ + Blueman",description:"Standard Bluetooth stack with GTK Blueman",category:"Bluetooth",packages:&["bluez","bluez-utils","blueman"],module:"btusb"},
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
fn command_text(program:&str,args:&[&str])->String { let o=host_command(program,args); if o.status.success(){output_text(&o)}else{String::new()} }
fn service_status(service:&str)->String {
    let output=host_command("systemctl",&["is-active",service]);
    let status=String::from_utf8_lossy(&output.stdout).trim().to_ascii_lowercase();
    if status.is_empty(){"unknown".into()}else{status}
}
fn repository_packages()->HashSet<String> {
    let out=host_command("pacman",&["-Sl"]);
    if !out.status.success(){return HashSet::new();}
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|line| {
        let fields:Vec<&str>=line.split_whitespace().collect();
        fields.get(1).map(|name|name.rsplit('/').next().unwrap_or(name).to_owned())
    }).collect()
}
fn installed_packages()->HashSet<String> { let out=host_command("pacman", &["-Qq"]); if out.status.success(){String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect()}else{HashSet::new()} }
fn valid_package_name(name:&str)->bool {
    !name.is_empty() && name.len()<=256
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.chars().all(|c|c.is_ascii_alphanumeric()||"@._+-".contains(c))
}
fn profile_package_allowed(name:&str)->bool {
    PROFILES.iter().any(|profile|profile.packages.contains(&name))
}
fn valid_managed_blacklist(data:&str)->bool {
    data.len()<=65_536 && data.lines().all(|line|{
        let line=line.trim();
        line.is_empty()||line.starts_with('#')||line=="blacklist wl"||line=="blacklist 8821ce"
    })
}
fn package_shared_with_installed_profile(target_id:usize,pkg:&str,installed:&HashSet<String>)->bool {
    let Some(target)=PROFILES.get(target_id) else{return false};
    PROFILES.iter().enumerate().any(|(other_id,other)| {
        other_id!=target_id
            && other.packages.contains(&pkg)
            // A profile is considered installed only when one of its packages
            // unique to that profile is present. Shared dependencies alone do
            // not prove that the other profile is installed.
            && other.packages.iter().any(|other_pkg| {
                !target.packages.contains(other_pkg) && installed.contains(*other_pkg)
            })
    })
}
fn packages_json(pkgs:&[&str])->String { pkgs.iter().map(|p|quote(p)).collect::<Vec<_>>().join(",") }
fn get_lspci()->String { command_text("lspci", &["-nnk"]) }
fn device_category(line:&str)->&'static str { let s=line.to_ascii_lowercase(); if s.contains("vga compatible controller")||s.contains("3d controller")||s.contains("display controller"){"GPU"}else if s.contains("audio device")||s.contains("audio controller")||s.contains("multimedia audio"){"Audio"}else if s.contains("network controller")||s.contains("ethernet controller")||s.contains("wireless"){"Network"}else if s.contains("bluetooth"){"Bluetooth"}else{"Other"} }
fn hardware_json_from(raw:&str)->String { let mut devices=Vec::new();let bt_service=host_command("systemctl", &["is-active","bluetooth"]).status.success();let rfkill=command_text("rfkill", &["list"]).to_ascii_lowercase();let bt_rfkill=if rfkill.contains("hard blocked: yes"){"hard-blocked"}else if rfkill.contains("soft blocked: yes"){"soft-blocked"}else{"unblocked"}; let mut current:Option<(String,String,String,String)>=None;
    for line in raw.lines(){
        if !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty(){
            if let Some((pci,name,cat,driver))=current.take(){devices.push(format!("{{\"pci\":{},\"name\":{},\"category\":{},\"driver\":{}{} }}",quote(&pci),quote(&name),quote(&cat),if driver.is_empty(){"null".into()}else{quote(&driver)},if cat=="Bluetooth"{format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,quote(bt_rfkill))}else{String::new()}));}
            let mut parts=line.splitn(2,": "); let left=parts.next().unwrap_or(""); let name=parts.next().unwrap_or(line);
            let pci=left.split_whitespace().next().unwrap_or("").to_string(); current=Some((pci,name.to_string(),device_category(line).to_string(),String::new()));
        } else if let Some((_,_,_,driver))=current.as_mut(){let t=line.trim();if let Some(v)=t.strip_prefix("Kernel driver in use:"){*driver=v.trim().to_string();}}
    }
    if let Some((pci,name,cat,driver))=current{devices.push(format!("{{\"pci\":{},\"name\":{},\"category\":{},\"driver\":{}{} }}",quote(&pci),quote(&name),quote(&cat),if driver.is_empty(){"null".into()}else{quote(&driver)},if cat=="Bluetooth"{format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,quote(bt_rfkill))}else{String::new()}));}
    let usb=command_text("lsusb", &[]); for line in usb.lines(){let l=line.to_ascii_lowercase();let cat=if l.contains("bluetooth"){"Bluetooth"}else if l.contains("wireless")||l.contains("wifi")||l.contains("wlan")||l.contains("ethernet"){"Network"}else if l.contains("audio")||l.contains("sound"){"Audio"}else{continue};devices.push(format!("{{\"pci\":\"\",\"name\":{},\"category\":{},\"driver\":null{}}}",quote(line),quote(cat),if cat=="Bluetooth"{format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,quote(bt_rfkill))}else{String::new()}));}
    let bt_sysfs=host_command("ls",&["-A","/sys/class/bluetooth"]);let bt_sysfs_present=bt_sysfs.status.success()&&!output_text(&bt_sysfs).is_empty();
    if !devices.iter().any(|d|d.contains("Bluetooth")) && bt_sysfs_present{devices.push(format!("{{\"pci\":\"\",\"name\":{},\"category\":\"Bluetooth\",\"driver\":null,\"service_active\":{},\"rfkill_status\":{}}}",quote("Bluetooth Adapter"),bt_service,quote(bt_rfkill)));}
    format!("[{}]",devices.join(","))
}
fn drm_gpu_adapters()->Vec<(String,String)> {
    let root=if std::env::var_os("FLATPAK_ID").is_some()&&Path::new("/run/host/sys/class/drm").is_dir(){
        PathBuf::from("/run/host/sys/class/drm")
    }else{PathBuf::from("/sys/class/drm")};
    let mut adapters=Vec::new();
    let Ok(entries)=fs::read_dir(root) else{return adapters};
    for entry in entries.flatten(){
        let name=entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card")||name.contains('-')||name.starts_with("render"){continue;}
        let device=entry.path().join("device");
        if !device.exists(){continue;}
        let vendor=fs::read_to_string(device.join("vendor")).unwrap_or_default().trim().trim_start_matches("0x").to_ascii_lowercase();
        let product=fs::read_to_string(device.join("device")).unwrap_or_default().trim().trim_start_matches("0x").to_ascii_lowercase();
        adapters.push((vendor,product));
    }
    adapters
}
fn gpu_vendor_name_from_id(id:&str)->&'static str {
    match id {"10de"=>"NVIDIA","8086"=>"Intel","1002"=>"AMD",_=>"Other"}
}
fn drm_non_pci_adapter_count()->usize {
    let root=if std::env::var_os("FLATPAK_ID").is_some()&&Path::new("/run/host/sys/class/drm").is_dir(){
        PathBuf::from("/run/host/sys/class/drm")
    }else{PathBuf::from("/sys/class/drm")};
    let Ok(entries)=fs::read_dir(root) else{return 0};
    entries.flatten().filter(|entry|{
        let name=entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card")||name.contains('-')||name.starts_with("render"){return false;}
        let device=entry.path().join("device");
        if !device.exists(){return false;}
        fs::canonicalize(device).ok()
            .map(|path|!path.to_string_lossy().contains("/pci"))
            .unwrap_or(false)
    }).count()
}
fn gpu_adapter_count_from_sources(pci_count:usize,drm_count:usize,non_pci_drm_count:usize)->usize {
    if pci_count==0 {drm_count} else {pci_count+non_pci_drm_count}
}
fn pci_gpu_count(raw:&str)->usize {
    raw.lines().filter(|line|{
        let lower=line.to_ascii_lowercase();
        lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller")
    }).count()
}
fn gpu_adapter_count(raw:&str)->usize {
    let pci_count=pci_gpu_count(raw);
    gpu_adapter_count_from_sources(pci_count,drm_gpu_adapters().len(),drm_non_pci_adapter_count())
}
fn gpu_json_from(raw:&str)->String { let mut vendors=Vec::new();let mut models=Vec::new();
    for line in raw.lines(){let l=line.to_ascii_lowercase();if !(l.contains("vga compatible controller")||l.contains("3d controller")||l.contains("display controller")){continue;}
        let v=if l.contains("nvidia")||l.contains("[10de:"){"NVIDIA"}else if l.contains("intel")||l.contains("[8086:"){"Intel"}else if has_vendor_token(&l,"amd")||has_vendor_token(&l,"ati")||l.contains("[1002:"){"AMD"}else{""};
        if !v.is_empty()&&!vendors.contains(&v){vendors.push(v);} let name=line.split_once(": ").map(|x|x.1.split('[').next().unwrap_or("").trim()).unwrap_or("");if !name.is_empty(){models.push(name.to_string());}
    }
    for (vendor_id,device_id) in drm_gpu_adapters(){
        if vendor_id.len()!=4||!vendor_id.bytes().all(|byte|byte.is_ascii_hexdigit()){continue;}
        let vendor=gpu_vendor_name_from_id(&vendor_id);
        if !vendors.contains(&vendor){
            vendors.push(vendor);
            if !device_id.is_empty(){models.push(format!("{vendor} GPU [{vendor_id}:{device_id}]"));}
        }
    }
    format!("{{\"vendor\":{},\"model\":{},\"gpu_count\":{},\"vendors\":[{}]}}",quote(&if vendors.is_empty(){"Unknown".into()}else{vendors.join(", ")}),quote(&models.join(", ")),gpu_adapter_count(raw),vendors.iter().map(|v|quote(v)).collect::<Vec<_>>().join(","))
}
fn system_json_from(raw:&str)->String {
    let cpu=fs::read_to_string("/proc/cpuinfo").unwrap_or_default().lines().find_map(|line|line.strip_prefix("model name\t:").map(str::trim).map(str::to_owned)).unwrap_or_else(||"Unknown".into());
    let mem=fs::read_to_string("/proc/meminfo").unwrap_or_default().lines().find_map(|line|line.strip_prefix("MemTotal:").and_then(|v|v.split_whitespace().next()).and_then(|v|v.parse::<f64>().ok()).map(|v|format!("{:.1} GB",v/1024.0/1024.0))).unwrap_or_else(||"Unknown".into());
    let host=command_text("hostnamectl",&["hostname"]);
    let host_info=command_text("hostnamectl",&[]);
    let field=|key:&str|host_info.lines().find_map(|line|line.strip_prefix(key).map(str::trim).map(str::to_owned)).unwrap_or_default();
    let vendor=field("Hardware Vendor:");
    let model=field("Hardware Model:");
    let chassis_raw=field("Chassis:");
    let chassis=chassis_raw.split_whitespace().next().unwrap_or("Unknown").to_owned();
    let os=command_text("sh",&["-c",". /etc/os-release 2>/dev/null; printf '%s' \"${PRETTY_NAME:-Unknown}\""]);
    let kernel=command_text("uname",&["-r"]);
    let kernel_flavor=if kernel.contains("-lts"){"lts"}else if kernel.contains("-zen"){"zen"}else if kernel.contains("-hardened"){"hardened"}else{"default"};
    let session_env=std::env::var("XDG_SESSION_TYPE").unwrap_or_default().to_ascii_lowercase();
    let session=if session_env=="wayland"||session_env=="x11"{session_env}else if std::env::var_os("WAYLAND_DISPLAY").is_some(){"wayland".into()}else if std::env::var_os("DISPLAY").is_some(){"x11".into()}else{"unknown".into()};
    let mut gpu_vendors=HashSet::new();
    for line in raw.lines(){let lower=line.to_ascii_lowercase();if lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller"){if lower.contains("nvidia")||lower.contains("[10de:"){gpu_vendors.insert("nvidia");}else if lower.contains("intel")||lower.contains("[8086:"){gpu_vendors.insert("intel");}else if has_vendor_token(&lower,"amd")||has_vendor_token(&lower,"ati")||lower.contains("[1002:"){gpu_vendors.insert("amd");}}}
    for (vendor_id,_) in drm_gpu_adapters(){
        if vendor_id.len()==4&&vendor_id.bytes().all(|byte|byte.is_ascii_hexdigit()){
            let vendor=match gpu_vendor_name_from_id(&vendor_id) {
                "NVIDIA"=>"nvidia","Intel"=>"intel","AMD"=>"amd",_=>"other"
            };
            gpu_vendors.insert(vendor);
        }
    }
    let gpu_count=gpu_adapter_count(raw);
    let multi_gpu=gpu_count>1;
    let hybrid=multi_gpu&&gpu_vendors.len()>1;
    let nvidia_present=gpu_vendors.contains("nvidia");
    let prime_run_available=host_command("test",&["-x","/usr/bin/prime-run"]).status.success();
    let secure_path=Path::new("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c");
    let legacy_secure_path=Path::new("/sys/firmware/efi/vars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c/data");
    let secure_primary=host_command("cat",&[secure_path.to_str().unwrap_or("")]);
    let secure_data=if secure_primary.status.success(){secure_primary.stdout}else{host_command("cat",&[legacy_secure_path.to_str().unwrap_or("")]).stdout};
    let secure=if secure_data.len()>=5{if secure_data[4]==1{"true"}else{"false"}}else if secure_data.len()==1{if secure_data[0]==1{"true"}else{"false"}}else{"unknown"};
    let missing_headers=missing_kernel_headers();
    let kernel_headers=if missing_headers.is_empty(){"Available for detected installed kernels".to_owned()}else{format!("Missing for: {}",missing_headers.join(", "))};
    let dkms_output=command_text("dkms",&["status"]);
    let dkms_status=if dkms_output.is_empty(){"Unavailable or no DKMS modules registered".to_owned()}else{dkms_output.lines().take(6).collect::<Vec<_>>().join("; ")};
    let initramfs_tool=if host_command("mkinitcpio",&["-V"]).status.success(){"mkinitcpio"}else if host_command("dracut",&["--version"]).status.success(){"dracut"}else if host_command("booster",&["--version"]).status.success(){"booster"}else{"Not detected"};
    let fwupd_output=host_command("fwupdmgr",&["get-devices"]);
    let fwupd_status=if fwupd_output.status.success(){let count=String::from_utf8_lossy(&fwupd_output.stdout).lines().filter(|line|line.trim_start().starts_with("Device ID:")).count();if count==0{"Installed; no supported devices reported".to_owned()}else{format!("Installed; {count} firmware device(s) reported")}}else if host_command("fwupdmgr",&["--version"]).status.success(){"Installed; device query unavailable".to_owned()}else{"Not installed".to_owned()};
    let networkmanager_service=service_status("NetworkManager.service");
    let bluetooth_service=service_status("bluetooth.service");
    let cups_service=service_status("cups.service");
    let modules_output=host_command("lsmod",&[]);
    let loaded_modules=if modules_output.status.success(){
        format!("{} loaded",String::from_utf8_lossy(&modules_output.stdout).lines().skip(1).filter(|line|!line.trim().is_empty()).count())
    }else{"Unavailable".to_owned()};
    let kernel_log_output=host_command("journalctl",&["-k","-b","-p","warning..alert","--no-pager","-n","8","-o","short-monotonic"]);
    let kernel_log_summary=if kernel_log_output.status.success(){
        // Keep the Cow alive while `lines` borrows from its text buffer.
        let kernel_log_text=String::from_utf8_lossy(&kernel_log_output.stdout);
        let lines=kernel_log_text.lines().map(str::trim).filter(|line|!line.is_empty()).collect::<Vec<_>>();
        if lines.is_empty(){"No kernel warnings or errors in this boot".to_owned()}else{lines.join(" | ").chars().take(1600).collect()}
    }else{"Kernel journal unavailable".to_owned()};
    format!("{{\"cpu\":{},\"memory\":{},\"hostname\":{},\"os\":{},\"kernel\":{},\"kernel_flavor\":{},\"session\":{},\"vendor\":{},\"model\":{},\"chassis\":{},\"secure_boot\":{},\"hybrid_graphics\":{},\"multi_gpu\":{},\"gpu_count\":{},\"nvidia_present\":{},\"prime_run_available\":{},\"kernel_headers\":{},\"dkms_status\":{},\"initramfs_tool\":{},\"fwupd_status\":{},\"networkmanager_service\":{},\"bluetooth_service\":{},\"cups_service\":{},\"loaded_modules\":{},\"kernel_log_summary\":{}}}",
        quote(&cpu),quote(&mem),quote(&host),quote(&os),quote(&kernel),quote(kernel_flavor),quote(&session),quote(&vendor),quote(&model),quote(&chassis),quote(secure),hybrid,multi_gpu,gpu_count,nvidia_present,prime_run_available,quote(&kernel_headers),quote(&dkms_status),quote(initramfs_tool),quote(&fwupd_status),quote(&networkmanager_service),quote(&bluetooth_service),quote(&cups_service),quote(&loaded_modules),quote(&kernel_log_summary))
}
fn snapshot()->String { let raw=get_lspci();let devices=inventory::devices_json().unwrap_or_else(||hardware_json_from(&raw));let gpu=gpu_json_from(&raw);let sys=system_json_from(&raw);format!("{{\"devices\":{},\"gpu\":{},\"system\":{}}}",devices,gpu,sys) }
fn missing_kernel_headers()->Vec<String> {
    let output=host_command("find",&["/usr/lib/modules","-mindepth","1","-maxdepth","1","-type","d"]);
    let mut kernels=if output.status.success(){
        String::from_utf8_lossy(&output.stdout).lines().filter_map(|line|Path::new(line).file_name().map(|name|name.to_string_lossy().into_owned())).collect::<Vec<_>>()
    }else{Vec::new()};
    if kernels.is_empty(){
        let running=command_text("uname",&["-r"]);
        if !running.is_empty(){kernels.push(running);}
    }
    let mut missing=Vec::new();
    for kernel in kernels {
        let path=format!("/usr/lib/modules/{kernel}/build");
        if !host_command("test",&["-d",&path]).status.success(){missing.push(kernel);}
    }
    missing.sort();missing.dedup();missing
}
fn network_profile_supported(raw:&str,name:&str)->bool {
    if name.starts_with("NetworkManager") { return true; }
    raw.lines().filter(|line| {
        let lower=line.to_ascii_lowercase();
        lower.contains("network controller") || lower.contains("ethernet controller")
    }).any(|line| {
        let lower=line.to_ascii_lowercase();
        match name {
            "Broadcom Wi-Fi (broadcom-wl)" => lower.contains("network controller") && (lower.contains("broadcom") || lower.contains("[14e4:")),
            "RTL8821CE Wi-Fi" => lower.contains("network controller") && (lower.contains("rtl8821ce") || lower.contains("[10ec:c821]")),
            _ => true,
        }
    })
}
fn nvidia_generation_from_sources(raw:&str,nvidia_detected:bool)->&'static str {
    for line in raw.lines() {
        let lower=line.to_ascii_lowercase();
        if !(lower.contains("vga compatible controller") || lower.contains("3d controller") || lower.contains("display controller")) || !(lower.contains("nvidia") || lower.contains("[10de:")) { continue; }
        let model=lower.split_once(": ").map(|part|part.1).unwrap_or(&lower);
        if ["rtx 20","rtx 30","rtx 40","rtx 50","gtx 16","quadro rtx","quadro t","rtx a","rtx pro","rtx 6000","rtx 5000","rtx 4000","rtx 3000","tesla t4","titan rtx","a100","a30","a40","l4","l40","h100","h200","b100","b200","blackwell"].iter().any(|token|model.contains(token)) {
            return "modern";
        }
        if ["gtx 10","gtx 9","gtx 8","gtx 7","gtx 6","gtx 5","gtx 4","gtx 3","gtx 2","quadro m","quadro k","quadro p","tesla m","tesla k","tesla p","nvs","geforce 9","geforce 8","geforce 7","geforce 6","geforce 5","geforce 4"].iter().any(|token|model.contains(token)) {
            return "legacy";
        }
    }
    if nvidia_detected { "unknown" } else { "absent" }
}
fn nvidia_generation(raw:&str)->&'static str {
    // lspci may be unavailable in minimal installs and sandboxed builds.
    // The DRM/sysfs probe is an independent source of NVIDIA presence.
    nvidia_generation_from_sources(raw,gpu_vendor_present(raw,"NVIDIA"))
}
fn pdm_blacklist_contains(module:&str)->bool {
    if !module.chars().all(|c|c.is_ascii_alphanumeric()||c=='_'||c=='-'){return false}
    let path="/etc/modprobe.d/parch-dm-blacklist.conf";
    command_text("cat",&[path]).lines().any(|line|line.trim()==format!("blacklist {module}"))
}
fn module_toggle_safe(module:&str)->bool {
    !matches!(module,"btusb"|"bluetooth"|"iwlwifi"|"iwlmvm"|"ath9k"|"ath10k_pci"|"ath11k_pci"|"brcmfmac"|"r8169"|"e1000e"|"igb"|"igc"|"xhci_hcd"|"xhci_pci"|"snd_hda_intel"|"snd_usb_audio"|"amdgpu"|"i915"|"xe"|"nouveau"|"nvidia")
}
fn cpu_vendor_present(name:&str)->bool {
    let cpu=fs::read_to_string("/run/host/proc/cpuinfo").or_else(|_|fs::read_to_string("/proc/cpuinfo")).unwrap_or_default().to_ascii_lowercase();
    let wanted=name.to_ascii_lowercase();
    if wanted.starts_with("intel") { cpu.contains("genuineintel") || cpu.contains("intel") }
    else if wanted.starts_with("amd") { cpu.contains("authenticamd") || cpu.contains("amd") }
    else { false }
}
fn has_vendor_token(value:&str,token:&str)->bool {
    value.split(|character:char| !character.is_ascii_alphanumeric())
        .any(|part|part.eq_ignore_ascii_case(token))
}
fn gpu_vendor_matches_line(lower:&str,vendor:&str)->bool {
    match vendor {
        "NVIDIA" => has_vendor_token(lower,"nvidia") || lower.contains("[10de:"),
        "AMD" => has_vendor_token(lower,"amd") || has_vendor_token(lower,"ati") || lower.contains("[1002:"),
        "Intel" => has_vendor_token(lower,"intel") || lower.contains("[8086:"),
        "Other" => !(has_vendor_token(lower,"nvidia") || lower.contains("[10de:")
            || has_vendor_token(lower,"intel") || lower.contains("[8086:")
            || has_vendor_token(lower,"amd") || has_vendor_token(lower,"ati") || lower.contains("[1002:")),
        _ => false,
    }
}
fn gpu_vendor_present(raw:&str,vendor:&str)->bool {
    let pci_match=raw.lines().filter(|line| {
        let lower=line.to_ascii_lowercase();
        lower.contains("vga compatible controller") || lower.contains("3d controller") || lower.contains("display controller")
    }).any(|line| {
        gpu_vendor_matches_line(&line.to_ascii_lowercase(),vendor)
    });
    if pci_match { return true; }
    let root=if std::env::var_os("FLATPAK_ID").is_some()&&Path::new("/run/host/sys/class/drm").is_dir(){
        PathBuf::from("/run/host/sys/class/drm")
    }else{PathBuf::from("/sys/class/drm")};
    let Ok(entries)=fs::read_dir(root) else{return false};
    for entry in entries.flatten(){
        let name=entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card")||name.contains('-')||name.starts_with("render"){continue;}
        let device=entry.path().join("device");
        let id=fs::read_to_string(device.join("vendor")).unwrap_or_default().trim().to_ascii_lowercase();
        let matched=match vendor{
            "NVIDIA"=>id=="0x10de",
            "AMD"=>id=="0x1002",
            "Intel"=>id=="0x8086",
            "Other"=>!id.is_empty()&&!matches!(id.as_str(),"0x10de"|"0x1002"|"0x8086"),
            _=>false,
        };
        if matched{return true;}
    }
    false
}
fn profiles_json(category:&str)->String {
    let raw=get_lspci().to_ascii_lowercase();
    let installed=installed_packages();
    let available=repository_packages();
    let bluetooth_service_active=host_command("systemctl",&["is-active","bluetooth.service"]).status.success();
    let network_manager_active=host_command("systemctl",&["is-active","NetworkManager.service"]).status.success();
    let rows:Vec<String>=PROFILES.iter().enumerate()
        .filter(|(_,p)|(category=="ALL" || p.category==category)
            && (p.category!="GPU" || gpu_vendor_present(&raw,p.name.split_whitespace().next().unwrap_or("")))
            && (p.category!="CPU" || cpu_vendor_present(p.name))
            && (p.category!="Network" || network_profile_supported(&raw,p.name))
            && (!p.name.starts_with("NVIDIA Open") || nvidia_generation(&raw)=="modern")
            && (!p.name.starts_with("NVIDIA Legacy") || nvidia_generation(&raw)=="legacy")
            && (!p.name.starts_with("NVIDIA Generation") || nvidia_generation(&raw)=="unknown"))
        .map(|(i,p)|{
            let all_packages_installed=p.packages.iter().all(|pkg|installed.contains(*pkg));
            let any_package_installed=p.packages.iter().any(|pkg|installed.contains(*pkg));
            let module_disabled=if p.module.is_empty(){false}else{
                command_text("modprobe",&["-c"]).lines().any(|line|{
                    let fields:Vec<&str>=line.split_whitespace().collect();
                    fields.len()>=2&&fields[0]=="blacklist"&&fields[1]==p.module
                })
            };
            let module_loaded=if p.module.is_empty(){false}else{
                let path=if std::env::var_os("FLATPAK_ID").is_some(){
                    format!("/run/host/sys/module/{}",p.module.replace("-", "_"))
                }else{
                    format!("/sys/module/{}",p.module.replace("-", "_"))
                };
                Path::new(&path).is_dir()
            };
            let can_toggle_module=if module_disabled{pdm_blacklist_contains(p.module)}else{module_toggle_safe(p.module)};
            let installable=!p.name.starts_with("NVIDIA Generation") && p.packages.iter().all(|pkg|installed.contains(*pkg)||available.contains(*pkg));
            let service_active=if p.category=="Bluetooth"{bluetooth_service_active}else if p.packages.contains(&"networkmanager"){network_manager_active}else{true};
            format!("{{\"id\":{},\"category\":{},\"name\":{},\"description\":{},\"module\":{},\"packages\":[{}],\"installed\":{},\"fully_installed\":{},\"installable\":{},\"service_active\":{},\"module_disabled\":{},\"module_loaded\":{},\"module_toggle_safe\":{}}}",
                i,quote(p.category),quote(p.name),quote(p.description),quote(p.module),packages_json(p.packages),any_package_installed,all_packages_installed,installable,service_active,module_disabled,module_loaded,can_toggle_module)
        }).collect();
    format!("[{}]",rows.join(","))
}
fn helper_operation(args:&[&str],input:Option<&str>)->Result<Vec<String>,String>{
    let Some(program)=args.first().copied() else{return Err("Missing privileged operation".into())};
    match program {
        "/usr/bin/pacman" => {
            let mode=*args.get(1).ok_or_else(||"Missing package operation".to_owned())?;
            let operation=match mode{"-S"=>"pacman-install","-R"=>"pacman-remove",_=>return Err("Unsupported package-manager operation".into())};
            if input.is_some(){return Err("Unexpected input for package operation".into())}
            let mut packages=Vec::new();
            for value in args.iter().skip(2) {
                if *value=="--noconfirm"||*value=="--needed"{continue;}
                if !valid_package_name(value)||!profile_package_allowed(value){return Err("Package is not part of a managed driver profile".into())}
                packages.push((*value).to_owned());
            }
            if packages.is_empty(){return Err("No package targets were supplied".into())}
            let mut result=vec![operation.to_owned()];
            result.extend(packages);
            Ok(result)
        }
        "/usr/bin/systemctl" => {
            if input.is_some()||args.len()!=4||args[2]!="--now"{return Err("Unsupported service-manager request".into())}
            let operation=match args[1]{"enable"=>"service-enable","disable"=>"service-disable",_=>return Err("Unsupported service action".into())};
            if !matches!(args[3],"bluetooth.service"|"NetworkManager.service"|"cups.service"){return Err("Unsupported system service".into())}
            Ok(vec![operation.to_owned(),args[3].to_owned()])
        }
        "/usr/bin/modprobe" => {
            if input.is_some(){return Err("Unexpected input for kernel-module request".into())}
            if args.len()==3&&args[1]=="-r"&&module_toggle_safe(args[2]){
                Ok(vec!["module-unload".to_owned(),args[2].to_owned()])
            }else if args.len()==2&&PROFILES.iter().any(|profile|profile.module==args[1]){
                Ok(vec!["module-load".to_owned(),args[1].to_owned()])
            }else{
                Err("Unsupported or unsafe kernel-module request".into())
            }
        }
        "/usr/bin/tee" => {
            if args.len()!=2||args[1]!="/etc/modprobe.d/parch-dm-blacklist.conf"||!input.map(valid_managed_blacklist).unwrap_or(false){
                return Err("Unsupported or unsafe module-configuration write".into())
            }
            Ok(vec!["write-blacklist".to_owned()])
        }
        _=>Err("This privileged command is not allowlisted".into())
    }
}
fn privileged(args:&[&str],input:Option<&str>)->Result<String,String>{
    let helper_args=helper_operation(args,input)?;
    let mut cmd=if std::env::var_os("FLATPAK_ID").is_some(){
        // Flatpak cannot install host Polkit policy; use per-operation host authentication.
        let mut command=Command::new("flatpak-spawn");
        command.args(["--host","pkexec"]);
        command.args(args);
        command
    }else if std::env::var_os("APPDIR").is_some(){
        // AppImage also cannot install a host Polkit action; retain per-operation authentication.
        let mut command=Command::new("pkexec");
        command.args(args);
        command
    }else{
        let mut command=Command::new("pkexec");
        command.arg("/usr/lib/parch-driver-manager/pdm-privileged-helper");
        command.args(&helper_args);
        command
    };
    if input.is_some(){cmd.stdin(Stdio::piped());}
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child=cmd.spawn().map_err(|error|format!("Unable to start the restricted Polkit helper: {error}"))?;
    if let Some(data)=input{if let Some(mut stdin)=child.stdin.take(){stdin.write_all(data.as_bytes()).map_err(|error|error.to_string())?;}}
    let output=child.wait_with_output().map_err(|error|error.to_string())?;
    if output.status.success(){Ok(output_text(&output))}else{
        let message=String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if message.is_empty(){"Authentication cancelled or privileged operation failed".into()}else{message})
    }
}
fn result(ok:bool,message:&str)->String{format!("{{\"ok\":{},\"message\":{}}}",ok,quote(message))}
fn operation_plan_json(action:&str,id:usize)->String {
    let Some(profile)=PROFILES.get(id) else{return "{\"ok\":false,\"message\":\"Unknown driver profile\",\"packages\":[]}".into()};
    if action=="enable"||action=="disable" {
        if profile.module.is_empty()||!PROFILES.iter().any(|item|item.module==profile.module){return "{\"ok\":false,\"message\":\"This profile has no managed kernel module\",\"packages\":[]}".into()}
        if action=="disable"&&!module_toggle_safe(profile.module){return "{\"ok\":false,\"message\":\"Disabling this shared or graphics-critical module is blocked\",\"packages\":[]}".into()}
        if action=="enable"&&!pdm_blacklist_contains(profile.module){return "{\"ok\":false,\"message\":\"The module is not blacklisted by Parch Driver Manager\",\"packages\":[]}".into()}
        let message=if action=="enable"{"The module blacklist entry will be removed and the module loaded."}else{"The supported module will be blacklisted and unloaded."};
        return format!("{{\"ok\":true,\"message\":{},\"packages\":[]}}",quote(message));
    }
    if action!="install"&&action!="remove"{return "{\"ok\":false,\"message\":\"Unsupported package operation\",\"packages\":[]}".into()}
    let raw=get_lspci().to_ascii_lowercase();
    if action=="install" {
        let generation=nvidia_generation(&raw);
        if profile.name=="NVIDIA Open Kernel Modules"&&generation!="modern"{return "{\"ok\":false,\"message\":\"The NVIDIA GPU is not confirmed as Turing or newer\",\"packages\":[]}".into()}
        if profile.name.starts_with("NVIDIA Legacy Proprietary"){return "{\"ok\":false,\"message\":\"The legacy NVIDIA package is AUR-managed and is not installed automatically\",\"packages\":[]}".into()}
        if profile.name=="NVIDIA Generation Unknown"{return "{\"ok\":false,\"message\":\"The NVIDIA GPU generation is unknown; automatic installation is disabled\",\"packages\":[]}".into()}
    }
    let installed=installed_packages();
    let targets:Vec<&str>=if action=="install"{
        profile.packages.iter().copied().filter(|package|!installed.contains(*package)).collect()
    }else{
        profile.packages.iter().copied().filter(|package|installed.contains(*package)&&!package_shared_with_installed_profile(id,package,&installed)).collect()
    };
    if action=="install" {
        let available=repository_packages();
        let missing:Vec<&str>=targets.iter().copied().filter(|package|!available.contains(*package)).collect();
        if !missing.is_empty(){return format!("{{\"ok\":false,\"message\":{},\"packages\":[]}}",quote(&format!("Packages unavailable in configured repositories: {}",missing.join(", "))))}
    }
    if targets.is_empty(){
        let message=if action=="install"{"No package changes are required; the service may already be installed."}else{"No removable packages were found; shared packages are retained."};
        return format!("{{\"ok\":true,\"message\":{},\"packages\":[]}}",quote(message));
    }
    let mut resolved=Vec::new();
    if action=="install" {
        let mut args=vec!["-Sp","--needed","--print-format","%n"];
        args.extend(targets.iter().copied());
        let output=host_command("pacman",&args);
        if !output.status.success(){
            let detail=String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let message=if detail.is_empty(){"Pacman could not resolve the installation transaction"}else{detail.as_str()};
            return format!("{{\"ok\":false,\"message\":{},\"packages\":[]}}",quote(message));
        }
        for line in String::from_utf8_lossy(&output.stdout).lines().map(str::trim).filter(|line|!line.is_empty()){
            if valid_package_name(line)&&!resolved.iter().any(|existing:&String|existing==line){resolved.push(line.to_owned());}
        }
        if resolved.is_empty(){return "{\"ok\":false,\"message\":\"Pacman returned an empty transaction preview\",\"packages\":[]}".into()}
    }else{
        resolved=targets.iter().map(|package|package.to_string()).collect();
    }
    let packages=resolved.iter().map(|package|quote(package)).collect::<Vec<_>>().join(",");
    let message=if action=="install"{"Pacman resolved the following packages, including required dependencies."}else{"Only the listed profile packages will be removed; dependencies are not recursively removed."};
    format!("{{\"ok\":true,\"message\":{},\"package_count\":{},\"packages\":[{}]}}",quote(message),resolved.len(),packages)
}
fn operate(action:&str,id:usize)->String {
    let Some(p)=PROFILES.get(id) else{return result(false,"Unknown driver profile")};
    if action=="remove"&&!p.module.is_empty()&&pdm_blacklist_contains(p.module){
        return result(false,"This module is blacklisted by Parch Driver Manager. Enable the module before removing its driver profile so the managed blacklist is not left behind");
    }
    let installed=installed_packages();
    let shared_retained=if action=="remove" {p.packages.iter().filter(|pkg|installed.contains(**pkg)&&package_shared_with_installed_profile(id,pkg,&installed)).count()} else {0};
    let pkgs:Vec<&str>=if action=="install" {
        p.packages.iter().copied().filter(|pkg|!installed.contains(*pkg)).collect()
    } else {
        p.packages.iter().copied().filter(|pkg| {
            installed.contains(*pkg) && !package_shared_with_installed_profile(id,pkg,&installed)
        }).collect()
    };
    if action=="install"||action=="remove"{
        if action=="install" {
            let detected_gpu=nvidia_generation(&get_lspci());
            if p.name=="NVIDIA Open Kernel Modules" && detected_gpu!="modern" { return result(false,"The detected NVIDIA GPU is not confirmed as Turing or newer; refusing to install the open kernel module branch"); }
            if p.name.starts_with("NVIDIA Legacy Proprietary") { return result(false,"This legacy driver is AUR-managed and is intentionally not installed by the official-repository package manager"); }
            if p.name=="NVIDIA Generation Unknown" { return result(false,"The NVIDIA GPU generation is unknown; automatic installation is disabled to avoid a non-booting graphics stack"); }
            if p.packages.iter().any(|pkg|pkg.ends_with("-dkms")||pkg.ends_with("-dkms-git")) {
                let missing=missing_kernel_headers();
                if !missing.is_empty(){return result(false,&format!("Kernel headers are missing for installed kernel(s): {}. Install matching headers before installing this DKMS driver",missing.join(", ")))}
            }
            let available=repository_packages();
            let missing:Vec<&str>=p.packages.iter().copied().filter(|pkg|!installed.contains(*pkg)&&!available.contains(*pkg)).collect();
            if !missing.is_empty(){return result(false,&format!("Required packages are unavailable in configured repositories: {}",missing.join(", ")))}
        }
        if !pkgs.is_empty(){let mut args=vec!["/usr/bin/pacman",if action=="install"{"-S"}else{"-R"},"--noconfirm"];if action=="install"{args.push("--needed");}args.extend(pkgs.iter().copied());if let Err(e)=privileged(&args,None){return result(false,&e);}}
        if p.category=="Bluetooth" && action=="install" {
            if let Err(e)=privileged(&["/usr/bin/systemctl","enable","--now","bluetooth.service"],None){return result(false,&format!("Packages installed, but Bluetooth service could not be enabled: {e}"))}
        }
        if p.category=="Network" && p.packages.contains(&"networkmanager") && action=="install" {
            if let Err(e)=privileged(&["/usr/bin/systemctl","enable","--now","NetworkManager.service"],None){return result(false,&format!("Packages installed, but NetworkManager service could not be enabled: {e}"))}
        }
        if p.category=="Printer" && p.packages.contains(&"cups") && action=="install" {
            if let Err(e)=privileged(&["/usr/bin/systemctl","enable","--now","cups.service"],None){return result(false,&format!("Printer packages installed, but CUPS could not be enabled: {e}"))}
        }
        if action=="remove" {
            let after=installed_packages();
            if p.category=="Bluetooth" && !after.contains("bluez") {
                if let Err(e)=privileged(&["/usr/bin/systemctl","disable","--now","bluetooth.service"],None){return result(false,&format!("Packages were removed, but Bluetooth service could not be stopped: {e}"))}
            }
            if p.category=="Network" && p.packages.contains(&"networkmanager") && !after.contains("networkmanager") {
                if let Err(e)=privileged(&["/usr/bin/systemctl","disable","--now","NetworkManager.service"],None){return result(false,&format!("Packages were removed, but NetworkManager service could not be stopped: {e}"))}
            }
            if p.category=="Printer" && p.packages.contains(&"cups") && !after.contains("cups") {
                if let Err(e)=privileged(&["/usr/bin/systemctl","disable","--now","cups.service"],None){return result(false,&format!("Printer packages were removed, but CUPS could not be stopped: {e}"))}
            }
        }
        return if action=="install" {result(true,"Driver profile installed")} else if shared_retained>0 {result(true,&format!("Driver profile packages removed; {shared_retained} shared package(s) retained for other installed profiles"))} else {result(true,"Driver profile removed")};
    }
    if action=="enable"||action=="disable"{
        if p.category=="GPU"{return result(false,"GPU kernel modules cannot be toggled from a running desktop session")};
        if p.module.is_empty(){return result(false,"This profile has no kernel module")};
        if action=="disable"&&!module_toggle_safe(p.module){return result(false,"This is a shared or graphics-critical kernel module. Disabling it globally could disconnect hardware or break the desktop session; the operation was blocked")};
        if action=="enable"&&!pdm_blacklist_contains(p.module){return result(false,"This module is not blacklisted by Parch Driver Manager; external configuration was left untouched")};
        if !PROFILES.iter().any(|profile|profile.module==p.module){return result(false,"This module is not managed by a known driver profile")};
        if !p.module.chars().all(|c|c.is_ascii_alphanumeric()||c=='_'||c=='-'){return result(false,"Invalid module name")};
        let path="/etc/modprobe.d/parch-dm-blacklist.conf";
        let old_output=host_command("cat",&[path]);
        if !old_output.status.success() && host_command("test",&["-e",path]).status.success(){return result(false,"Unable to read existing module blacklist; refusing to overwrite it")}
        let old_raw=output_text(&old_output);
        let old=old_raw.lines().filter(|entry|{
            let line=entry.trim();
            line.is_empty()||line.starts_with('#')||line=="blacklist wl"||line=="blacklist 8821ce"
        }).collect::<Vec<_>>().join("\n");
        let line=format!("blacklist {}",p.module);
        let next=if action=="disable" {
            if old.lines().any(|x|x.trim()==line){old.clone()}
            else{format!("{}{}{}\n",old,if old.is_empty()||old.ends_with('\n'){""}else{"\n"},line)}
        } else {
            old.lines().filter(|x|x.trim()!=line).collect::<Vec<_>>().join("\n")
        };
        let loaded=command_text("lsmod",&[]).lines().any(|l|l.split_whitespace().next()==Some(p.module));
        if action=="disable" && loaded {
            if let Err(e)=privileged(&["/usr/bin/modprobe","-r",p.module],None){return result(false,&format!("Unable to unload module; blacklist was not changed: {e}"))}
        }
        if let Err(e)=privileged(&["/usr/bin/tee",path],Some(&next)) {
            if action=="disable" && loaded {let _=privileged(&["/usr/bin/modprobe",p.module],None);}
            return result(false,&format!("Unable to update module blacklist: {e}"));
        }
        if action=="enable" {
            if let Err(e)=privileged(&["/usr/bin/modprobe",p.module],None) {
                let rollback=privileged(&["/usr/bin/tee",path],Some(&old));
                return match rollback {
                    Ok(_)=>result(false,&format!("Unable to load module; previous blacklist restored: {e}")),
                    Err(restore)=>result(false,&format!("Unable to load module: {e}. Also failed to restore blacklist: {restore}"))
                };
            }
        }
        return result(true,if action=="disable"{"Kernel module disabled and blacklisted"}else{"Kernel module enabled and blacklist removed"});
    }
    result(false,"Unsupported operation")
}
fn write_private_file(path:&Path,data:&str)->std::io::Result<()> {
    fs::write(path,data.as_bytes())?;
    fs::set_permissions(path,fs::Permissions::from_mode(0o600))
}
fn backup_dir()->PathBuf{std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/tmp")).join("ParchDriverBackups")}
fn backup_create()->String{
    let dir=backup_dir();
    if let Ok(meta)=fs::symlink_metadata(&dir) {
        if meta.file_type().is_symlink()||!meta.is_dir(){return result(false,"Backup path must be a real directory, not a symlink")}
    }
    if let Err(e)=fs::create_dir_all(&dir){return result(false,&e.to_string())}
    if let Err(e)=fs::set_permissions(&dir,fs::Permissions::from_mode(0o700)){return result(false,&e.to_string())}
    let now=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let stamp=command_text("date",&["+%Y%m%d-%H%M%S"]);
    let stamp=if stamp.is_empty(){now.to_string()}else{stamp};
    let mut path=dir.join(format!("{BACKUP_PREFIX}{stamp}"));
    let mut suffix=1;
    while path.exists(){path=dir.join(format!("{BACKUP_PREFIX}{stamp}-{suffix}"));suffix+=1;}
    if let Err(e)=fs::create_dir_all(&path){return result(false,&e.to_string())}
    if let Err(e)=fs::set_permissions(&path,fs::Permissions::from_mode(0o700)){return result(false,&e.to_string())}
    let date=command_text("date",&["+%Y-%m-%d %H:%M:%S"]);
    let date=if date.is_empty(){now.to_string()}else{date};
    let installed=installed_packages();
    let mut pkgs=Vec::new();
    for p in PROFILES{for pkg in p.packages{if installed.contains(*pkg)&&!pkgs.contains(pkg){pkgs.push(*pkg)}}}
    pkgs.sort_unstable();
    let explicit_output=host_command("pacman",&["-Qqe"]);
    if !explicit_output.status.success(){let _=fs::remove_dir_all(&path);return result(false,"Unable to read the explicit package inventory; backup was not created")};
    let mut explicit=String::from_utf8_lossy(&explicit_output.stdout).lines().map(str::trim).filter(|line|valid_package_name(line)).map(str::to_owned).collect::<Vec<_>>();
    explicit.sort();explicit.dedup();
    let raw=get_lspci();
    let sys=system_json_from(&raw);
    let gpu=gpu_json_from(&raw);
    let hardware=inventory::devices_json().unwrap_or_else(||hardware_json_from(&raw));
    let blacklist_raw=command_text("cat",&["/etc/modprobe.d/parch-dm-blacklist.conf"]);
    let blacklist=blacklist_raw.lines().filter(|line|{
        let line=line.trim();
        line.is_empty()||line.starts_with('#')||line=="blacklist wl"||line=="blacklist 8821ce"
    }).collect::<Vec<_>>().join("\n");
    let write=write_private_file(&path.join("pkglist.txt"),&format!("{}\n",pkgs.join("\n")))
        .and_then(|_|write_private_file(&path.join("explicit-packages.txt"),&format!("{}\n",explicit.join("\n"))))
        .and_then(|_|write_private_file(&path.join("modules.txt"),&command_text("lsmod",&[])))
        .and_then(|_|write_private_file(&path.join("module-blacklist.conf"),&blacklist))
        .and_then(|_|write_private_file(&path.join("hardware.json"),&hardware))
        .and_then(|_|write_private_file(&path.join("metadata.json"),&format!("{{\"schema_version\":2,\"date\":{},\"driver_count\":{},\"explicit_package_count\":{},\"system\":{},\"gpu\":{}}}",quote(&date),pkgs.len(),explicit.len(),sys,gpu)));
    if let Err(e)=write{let _=fs::remove_dir_all(&path);return result(false,&e.to_string())}
    let files=["pkglist.txt","explicit-packages.txt","modules.txt","module-blacklist.conf","hardware.json","metadata.json"];
    let mut checksums=String::new();
    for name in files {
        let file=path.join(name);
        let output=host_command("sha256sum",&[file.to_str().unwrap_or("")]);
        if !output.status.success(){let _=fs::remove_dir_all(&path);return result(false,&format!("Unable to calculate backup integrity checksum for {name}"))}
        let digest=String::from_utf8_lossy(&output.stdout).split_whitespace().next().unwrap_or("").to_owned();
        if digest.len()!=64||!digest.bytes().all(|byte|byte.is_ascii_hexdigit()){let _=fs::remove_dir_all(&path);return result(false,&format!("Invalid integrity checksum for {name}"))}
        checksums.push_str(&format!("{digest}  {name}\n"));
    }
    if let Err(e)=write_private_file(&path.join("checksums.sha256"),&checksums){let _=fs::remove_dir_all(&path);return result(false,&format!("Unable to write backup integrity manifest: {e}"))}
    result(true,&path.to_string_lossy())
}
fn dir_size(path:&Path)->u64{
    let mut total: u64=0;
    if let Ok(entries)=fs::read_dir(path){
        for entry in entries.flatten(){
            let child=entry.path();
            if let Ok(meta)=fs::symlink_metadata(&child){
                if meta.file_type().is_symlink(){continue;}
                if meta.is_file(){total=total.saturating_add(meta.len());}
                else if meta.is_dir(){total=total.saturating_add(dir_size(&child));}
            }
        }
    }
    total
}
fn backup_list()->String{
    let dir=backup_dir();let mut rows=Vec::new();
    if let Ok(items)=fs::read_dir(&dir){for item in items.flatten(){
        let path=item.path();let name=item.file_name().to_string_lossy().to_string();
        let safe_dir=fs::symlink_metadata(&path).map(|m|m.is_dir()&&!m.file_type().is_symlink()).unwrap_or(false);
        if !name.starts_with(BACKUP_PREFIX)||!safe_dir{continue;}
        let pkgs=fs::read_to_string(path.join("pkglist.txt")).unwrap_or_default();
        let count=pkgs.lines().filter(|x|!x.trim().is_empty()).count();
        let metadata=fs::read_to_string(path.join("metadata.json")).unwrap_or_default();
        let date=metadata.split("\"date\":\"").nth(1).and_then(|v|v.split('"').next()).unwrap_or_else(||name.trim_start_matches(BACKUP_PREFIX));
        rows.push(format!("{{\"name\":{},\"path\":{},\"date\":{},\"driver_count\":{},\"size_bytes\":{}}}",quote(&name),quote(&path.to_string_lossy()),quote(date),count,dir_size(&path)));
    }}
    rows.sort();format!("[{}]",rows.into_iter().rev().collect::<Vec<_>>().join(","))
}
fn verify_backup_integrity(directory:&Path)->Result<(),String>{
    let manifest=directory.join("checksums.sha256");
    let metadata=fs::symlink_metadata(&manifest).map_err(|_|"Backup has no integrity manifest; create a fresh backup before restoring".to_owned())?;
    if metadata.file_type().is_symlink()||!metadata.is_file()||metadata.len()>4096{return Err("Invalid backup integrity manifest".into())}
    let contents=fs::read_to_string(&manifest).map_err(|error|format!("Cannot read backup integrity manifest: {error}"))?;
    let expected_files=["pkglist.txt","explicit-packages.txt","modules.txt","module-blacklist.conf","hardware.json","metadata.json"];
    let rows=contents.lines().collect::<Vec<_>>();
    if rows.len()!=expected_files.len(){return Err("Backup integrity manifest is incomplete".into())}
    for name in expected_files {
        let expected=rows.iter().find_map(|row|{
            let mut fields=row.split_whitespace();
            let digest=fields.next()?;
            let file=fields.next()?;
            if file==name{Some(digest)}else{None}
        }).ok_or_else(||format!("Backup integrity entry is missing for {name}"))?;
        if expected.len()!=64||!expected.bytes().all(|byte|byte.is_ascii_hexdigit()){return Err(format!("Invalid SHA-256 entry for {name}"))}
        let file=directory.join(name);
        let file_meta=fs::symlink_metadata(&file).map_err(|error|format!("Backup file {name} is missing: {error}"))?;
        if file_meta.file_type().is_symlink()||!file_meta.is_file()||file_meta.len()>32*1024*1024{return Err(format!("Backup file {name} is invalid or oversized"))}
        let output=host_command("sha256sum",&[file.to_str().unwrap_or("")]);
        if !output.status.success(){return Err(format!("Cannot verify backup file {name}"))}
        let actual=String::from_utf8_lossy(&output.stdout).split_whitespace().next().unwrap_or("").to_owned();
        if actual!=expected{return Err(format!("Backup integrity check failed for {name}; restore was cancelled"))}
    }
    Ok(())
}
fn validated_backup_path(root:&Path,candidate:&Path)->Result<PathBuf,String>{
    let root_metadata=fs::symlink_metadata(root).map_err(|error|format!("Backup directory unavailable: {error}"))?;
    if root_metadata.file_type().is_symlink()||!root_metadata.is_dir(){
        return Err("Backup directory must be a real directory, not a symlink".into());
    }
    let canonical_root=root.canonicalize().map_err(|error|format!("Backup directory unavailable: {error}"))?;
    let metadata=fs::symlink_metadata(candidate).map_err(|error|error.to_string())?;
    if metadata.file_type().is_symlink()||!metadata.is_dir()
        || !candidate.file_name().map(|name|name.to_string_lossy().starts_with(BACKUP_PREFIX)).unwrap_or(false) {
        return Err("Invalid backup path".into());
    }
    let canonical=candidate.canonicalize().map_err(|error|error.to_string())?;
    if canonical.parent()!=Some(canonical_root.as_path()) {
        return Err("Invalid backup path".into());
    }
    Ok(canonical)
}
fn backup_schema_supported(metadata:&str)->bool{
    metadata.starts_with("{\"schema_version\":2,")
}
fn backup_action(action:&str,path:&str)->String{
    let root=backup_dir();
    let canonical=match validated_backup_path(&root,Path::new(path)){
        Ok(path)=>path,
        Err(error)=>return result(false,&error),
    };
    if action=="delete"{return match fs::remove_dir_all(&canonical){Ok(_)=>result(true,"Backup deleted"),Err(e)=>result(false,&e.to_string())};}
    if action=="restore"{
        if let Err(error)=verify_backup_integrity(&canonical){return result(false,&error)}
        let metadata_path=canonical.join("metadata.json");
        let metadata=match fs::read_to_string(&metadata_path){Ok(value)=>value,Err(error)=>return result(false,&format!("Cannot read backup metadata: {error}"))};
        if !backup_schema_supported(&metadata){return result(false,"Unsupported or invalid backup schema version")}
        let manifest=canonical.join("pkglist.txt");
        let manifest_meta=match fs::symlink_metadata(&manifest){Ok(m)=>m,Err(e)=>return result(false,&e.to_string())};
        if manifest_meta.file_type().is_symlink()||!manifest_meta.is_file()||manifest_meta.len()>1024*1024{return result(false,"Invalid or oversized backup package manifest")};
        let data=match fs::read_to_string(&manifest){Ok(v)=>v,Err(e)=>return result(false,&e.to_string())};
        let config_path=canonical.join("module-blacklist.conf");
        let config_meta=match fs::symlink_metadata(&config_path){Ok(metadata)=>metadata,Err(error)=>return result(false,&format!("Module configuration snapshot is missing: {error}"))};
        if config_meta.file_type().is_symlink()||!config_meta.is_file()||config_meta.len()>65_536{return result(false,"Invalid or oversized module configuration snapshot")}
        let config=match fs::read_to_string(&config_path){Ok(value)=>value,Err(error)=>return result(false,&format!("Cannot read module configuration snapshot: {error}"))};
        if !valid_managed_blacklist(&config){return result(false,"Backup contains unsupported module configuration directives")}
        let safe_config=config.trim_end_matches('\n').to_owned();
        let mut args=vec!["/usr/bin/pacman","-S","--needed","--noconfirm"];
        let mut unique=HashSet::new();
        let mut pkgs=Vec::new();
        for line in data.lines().map(str::trim).filter(|line|!line.is_empty()) {
            if !valid_package_name(line)||!profile_package_allowed(line){return result(false,"Backup contains a package outside the managed driver profiles")};
            if unique.insert(line.to_owned()){pkgs.push(line);}
            if pkgs.len()>1000{return result(false,"Backup contains too many packages")};
        }
        let no_packages=pkgs.is_empty();
        if !no_packages{
            args.extend(pkgs);
            if let Err(error)=privileged(&args,None){return result(false,&error)}
        }
        if let Err(error)=privileged(&["/usr/bin/tee","/etc/modprobe.d/parch-dm-blacklist.conf"],Some(&safe_config)){
            return result(false,&format!("Driver packages were restored, but the managed module configuration was not: {error}"))
        }
        return result(true,if no_packages{"Module configuration restored; no driver packages needed installation. A reboot may be required."}else{"Driver packages and managed module configuration restored. A reboot may be required."})
    }
    result(false,"Unsupported backup action")
}

fn c_string(s:String)->*mut c_char{CString::new(s.replace('\0',"")).map(CString::into_raw).unwrap_or(ptr::null_mut())}
unsafe fn arg<'a>(p:*const c_char)->&'a str{if p.is_null(){""}else{CStr::from_ptr(p).to_str().unwrap_or("")}}
#[no_mangle] pub extern "C" fn pdm_free_string(p:*mut c_char){if !p.is_null(){unsafe{drop(CString::from_raw(p));}}}
#[no_mangle] pub extern "C" fn pdm_snapshot_json()->*mut c_char{c_string(snapshot())}
#[no_mangle] pub unsafe extern "C" fn pdm_profiles_json(category:*const c_char)->*mut c_char{c_string(profiles_json(arg(category)))}
#[no_mangle] pub unsafe extern "C" fn pdm_operation_json(action:*const c_char,id:u32)->*mut c_char{c_string(operate(arg(action),id as usize))}
#[no_mangle] pub unsafe extern "C" fn pdm_operation_plan_json(action:*const c_char,id:u32)->*mut c_char{c_string(operation_plan_json(arg(action),id as usize))}
#[no_mangle] pub extern "C" fn pdm_database_status_json()->*mut c_char{c_string(database::status_json())}
#[no_mangle] pub extern "C" fn pdm_database_refresh_json(force:u8)->*mut c_char{c_string(database::refresh_json(force!=0))}
#[no_mangle] pub extern "C" fn pdm_backup_create_json()->*mut c_char{c_string(backup_create())}
#[no_mangle] pub extern "C" fn pdm_backup_list_json()->*mut c_char{c_string(backup_list())}
#[no_mangle] pub unsafe extern "C" fn pdm_backup_action_json(action:*const c_char,path:*const c_char)->*mut c_char{c_string(backup_action(arg(action),arg(path)))}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_has_a_supported_category_and_packages() {
        for p in PROFILES {
            assert!(matches!(p.category, "GPU" | "CPU" | "Firmware" | "Network" | "Audio" | "Bluetooth" | "Printer" | "Scanner"));
            assert!(!p.name.is_empty());
            assert!(!p.packages.is_empty());
            assert!(p.packages.iter().all(|pkg| pkg.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c))));
        }
    }

    #[test]
    fn network_profiles_match_only_their_hardware_family() {
        let broadcom="03:00.0 Network controller: Broadcom Inc. BCM4360 [14e4:43a0]\n04:00.0 Ethernet controller: Broadcom Inc. NetXtreme";
        assert!(network_profile_supported(broadcom,"Broadcom Wi-Fi (broadcom-wl)"));
        assert!(!network_profile_supported("04:00.0 Ethernet controller: Broadcom Inc. NetXtreme","Broadcom Wi-Fi (broadcom-wl)"));
        assert!(network_profile_supported("03:00.0 Network controller: Realtek RTL8821CE 802.11ac Wireless Adapter","RTL8821CE Wi-Fi"));
        assert!(!network_profile_supported("03:00.0 Network controller: Intel Corporation Wi-Fi","RTL8821CE Wi-Fi"));
    }

    #[test]
    fn gpu_vendor_matching_does_not_read_ati_from_compatible() {
        let intel = "00:02.0 vga compatible controller: intel corporation uhd graphics [8086:9a49]";
        assert!(!gpu_vendor_matches_line(intel,"AMD"));
        assert!(!gpu_vendor_matches_line(intel,"Other"));
        assert!(gpu_vendor_matches_line("01:00.0 vga compatible controller: ati technologies [1002:6898]","AMD"));
        assert!(gpu_vendor_matches_line("01:00.0 vga compatible controller: unknown vendor [1234:5678]","Other"));
    }

    #[test]
    fn gpu_profiles_match_only_gpu_controller_lines() {
        let raw="00:02.0 VGA compatible controller: Intel Corporation UHD Graphics [8086:9a49]\n03:00.0 Network controller: Intel Corporation Wi-Fi [8086:2725]";
        assert!(gpu_vendor_present(raw,"Intel"));
        assert!(!gpu_vendor_present(raw,"NVIDIA"));
        assert!(!gpu_vendor_present("03:00.0 Network controller: Intel Corporation Wi-Fi [8086:2725]","Intel"));
        assert!(gpu_vendor_present("01:00.0 3D controller: NVIDIA Corporation [10de:2684]","NVIDIA"));
    }

    #[test]
    fn shared_packages_are_referenced_by_multiple_profiles() {
        assert!(PROFILES.iter().filter(|p|p.packages.contains(&"bluez")).count() >= 3);
        assert!(PROFILES.iter().filter(|p|p.packages.contains(&"mesa")).count() >= 2);
    }

    #[test]
    fn privileged_package_requests_are_limited_to_managed_profiles() {
        assert!(helper_operation(&["/usr/bin/pacman","-S","mesa"],None).is_ok());
        assert!(helper_operation(&["/usr/bin/pacman","-S","bash"],None).is_err());
        assert!(helper_operation(&["/usr/bin/pacman","-R","curl"],None).is_err());
        assert!(helper_operation(&["/usr/bin/systemctl","enable","--now","cups.service"],None).is_ok());
        assert!(helper_operation(&["/usr/bin/systemctl","enable","--now","ssh.service"],None).is_err());
    }

    #[test]
    fn privileged_blacklist_writes_reject_unmanaged_directives() {
        assert!(valid_managed_blacklist("# managed\nblacklist wl\nblacklist 8821ce\n"));
        assert!(!valid_managed_blacklist("install wl /bin/false\n"));
        assert!(!valid_managed_blacklist("blacklist nvidia\n"));
        assert!(helper_operation(&["/usr/bin/tee","/etc/modprobe.d/parch-dm-blacklist.conf"],Some("blacklist nvidia")).is_err());
    }

    #[test]
    fn package_names_reject_invalid_or_oversized_input() {
        assert!(valid_package_name("mesa"));
        assert!(valid_package_name("rtl8821ce-dkms-git"));
        assert!(!valid_package_name("../pacman.conf"));
        assert!(!valid_package_name("--help"));
        assert!(!valid_package_name(""));
        assert!(!valid_package_name(&"a".repeat(257)));
    }

    #[test]
    fn shared_profile_packages_are_protected() {
        let kde_profile=PROFILES.iter().position(|p|p.name=="BlueZ + KDE Bluedevil").unwrap();
        let blueman_installed=HashSet::from(["bluez".to_string(),"bluez-utils".to_string(),"blueman".to_string()]);
        assert!(package_shared_with_installed_profile(kde_profile,"bluez",&blueman_installed));
        assert!(package_shared_with_installed_profile(kde_profile,"bluez-utils",&blueman_installed));
        // bluedevil belongs to the Parch meta-profile too, but that profile
        // is not installed merely because common BlueZ dependencies exist.
        assert!(!package_shared_with_installed_profile(kde_profile,"bluedevil",&blueman_installed));

        let bluez_core_installed=HashSet::from(["bluez".to_string(),"bluez-utils".to_string()]);
        assert!(!package_shared_with_installed_profile(kde_profile,"bluedevil",&bluez_core_installed));
        assert!(PROFILES.iter().any(|profile|profile.name=="BlueZ Core"&&profile.packages.contains(&"bluez")));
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
    #[test]
    fn nvidia_sysfs_detection_without_lspci_keeps_manual_review_profile_visible() {
        assert_eq!(nvidia_generation_from_sources("", true), "unknown");
        assert_eq!(nvidia_generation_from_sources("", false), "absent");
    }

    #[test]
    fn nvidia_generation_recognizes_turing_and_blackwell_family_names() {
        assert_eq!(nvidia_generation_from_sources("01:00.0 VGA compatible controller: NVIDIA GeForce GTX 1650 [10de:1f82]",true),"modern");
        assert_eq!(nvidia_generation_from_sources("01:00.0 VGA compatible controller: NVIDIA GeForce RTX 5090 [10de:2b85]",true),"modern");
        assert_eq!(nvidia_generation_from_sources("01:00.0 VGA compatible controller: NVIDIA GeForce GTX 970 [10de:13c2]",true),"legacy");
    }

    #[test]
    fn nvidia_generation_detection_never_confuses_old_cards_with_open_modules() {
        assert_eq!(nvidia_generation_from_sources("01:00.0 VGA compatible controller: NVIDIA Corporation TU104 [GeForce RTX 2080] [10de:1e82]",true),"modern");
        assert_eq!(nvidia_generation_from_sources("01:00.0 VGA compatible controller: NVIDIA Corporation GP104 [GeForce GTX 1070] [10de:1b81]",true),"legacy");
        assert_eq!(nvidia_generation_from_sources("01:00.0 3D controller: NVIDIA Corporation [10de:1234]",true),"unknown");
        assert_eq!(nvidia_generation_from_sources("00:02.0 VGA compatible controller: Intel Corporation [8086:1234]",false),"absent");
    }

    #[test]
    fn ethernet_only_systems_still_offer_network_manager() {
        let raw="02:00.0 Ethernet controller: Intel Corporation I219-V [8086:15bc]";
        assert!(network_profile_supported(raw,"NetworkManager"));
        assert!(network_profile_supported(raw,"NetworkManager + iwd tools"));
        assert!(!network_profile_supported(raw,"Broadcom Wi-Fi (broadcom-wl)"));
    }

    #[test]
    fn gpu_count_merges_pci_and_non_pci_drm_without_double_counting() {
        assert_eq!(gpu_adapter_count_from_sources(2, 2, 0), 2);
        assert_eq!(gpu_adapter_count_from_sources(2, 3, 1), 3);
        assert_eq!(gpu_adapter_count_from_sources(0, 3, 0), 3);
        assert_eq!(gpu_adapter_count_from_sources(0, 2, 2), 2);
    }

    #[test]
    fn pci_gpu_count_counts_two_or_three_controllers_from_lspci_fixtures() {
        let two="00:02.0 VGA compatible controller: Intel UHD [8086:1234]\n01:00.0 3D controller: NVIDIA RTX [10de:1234]";
        let three="00:02.0 VGA compatible controller: Intel UHD [8086:1234]\n01:00.0 3D controller: NVIDIA RTX [10de:1234]\n02:00.0 Display controller: AMD Radeon [1002:1234]";
        assert_eq!(pci_gpu_count(two),2);
        assert_eq!(pci_gpu_count(three),3);
        assert_eq!(pci_gpu_count("00:02.0 VGA compatible controller: Intel UHD"),1);
    }

    #[test]
    fn shared_and_graphics_critical_modules_cannot_be_globally_blacklisted() {
        for module in ["btusb","iwlwifi","r8169","amdgpu","i915","nvidia"] {
            assert!(!module_toggle_safe(module));
        }
        assert!(module_toggle_safe("wl"));
    }

    #[test]
    fn safe_module_disable_has_a_confirmation_plan() {
        let id=PROFILES.iter().position(|profile|profile.module=="wl").unwrap();
        let plan=operation_plan_json("disable",id);
        assert!(plan.contains("\"ok\":true"));
        assert!(plan.contains("packages\":[]"));
    }

    #[test]
    fn backup_schema_version_must_match_exactly() {
        assert!(backup_schema_supported("{\"schema_version\":2,\"date\":\"today\"}"));
        assert!(!backup_schema_supported("{\"schema_version\":20,\"date\":\"today\"}"));
        assert!(!backup_schema_supported("{\"note\":\"schema_version 2\"}"));
        assert!(!backup_schema_supported("{\"schema_version\":1,}"));
    }

    #[test]
    fn backup_path_validation_rejects_symlinks_nested_paths_and_unmanaged_names() {
        use std::os::unix::fs::symlink;
        let nonce=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let root=std::env::temp_dir().join(format!("pdm-backup-validation-{}-{nonce}",std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let valid=root.join(format!("{BACKUP_PREFIX}valid"));
        fs::create_dir(&valid).unwrap();
        assert_eq!(validated_backup_path(&root,&valid).unwrap(),valid.canonicalize().unwrap());

        let unmanaged=root.join("ordinary-folder");
        fs::create_dir(&unmanaged).unwrap();
        assert!(validated_backup_path(&root,&unmanaged).is_err());

        let nested=valid.join(format!("{BACKUP_PREFIX}nested"));
        fs::create_dir(&nested).unwrap();
        assert!(validated_backup_path(&root,&nested).is_err());

        let linked=root.join(format!("{BACKUP_PREFIX}symlink"));
        symlink(&valid,&linked).unwrap();
        assert!(validated_backup_path(&root,&linked).is_err());

        let root_link=root.with_file_name(format!("pdm-backup-root-link-{}-{nonce}",std::process::id()));
        symlink(&root,&root_link).unwrap();
        assert!(validated_backup_path(&root_link,&root_link.join(valid.file_name().unwrap())).is_err());
        fs::remove_file(&root_link).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

}

#[no_mangle] pub extern "C" fn pdm_device_database_status_json()->*mut c_char{c_string(device_databases::status_json())}
#[no_mangle] pub extern "C" fn pdm_device_database_refresh_json(force:u8)->*mut c_char{c_string(device_databases::refresh_json(force!=0))}
