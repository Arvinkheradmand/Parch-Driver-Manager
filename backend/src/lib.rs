use std::{
    env,
    ffi::{CStr, CString},
    fs::{self, File, OpenOptions}, io::Write,
    os::{raw::c_char, unix::{fs::PermissionsExt, process::ExitStatusExt}},
    path::{Path, PathBuf},
    collections::{HashMap, HashSet},
    process::{Command, Output, Stdio},
    ptr,
    time::{SystemTime, UNIX_EPOCH},
    sync::{Mutex, OnceLock, atomic::{AtomicU64, Ordering}},
    hash::{Hash, Hasher},
    collections::hash_map::DefaultHasher,
};

mod database;
mod hardware;

const BACKUP_PREFIX: &str = "parch-driver-backup-";
struct PendingPlan {
    action: String,
    id: usize,
    targets: Vec<String>,
    resolved: Vec<String>,
    context: String,
    token: String,
    created_at: u64,
}
static PENDING_PLANS: OnceLock<Mutex<HashMap<String, PendingPlan>>> = OnceLock::new();
fn pending_plans() -> &'static Mutex<HashMap<String, PendingPlan>> { PENDING_PLANS.get_or_init(|| Mutex::new(HashMap::new())) }
static PLAN_NONCE: AtomicU64 = AtomicU64::new(0);

fn store_pending_plan(plan: PendingPlan) -> Result<(), String> {
    let mut pending = pending_plans().lock().map_err(|_| "Unable to lock the operation planner".to_owned())?;
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    pending.retain(|_, entry| current.saturating_sub(entry.created_at) <= 300);
    if pending.len() >= 64 {
        if let Some(oldest) = pending.iter().min_by_key(|(_, entry)| entry.created_at).map(|(token, _)| token.clone()) {
            pending.remove(&oldest);
        }
    }
    pending.insert(plan.token.clone(), plan);
    Ok(())
}

fn take_pending_plan(token: &str) -> Result<PendingPlan, String> {
    pending_plans().lock()
        .map_err(|_| "Unable to lock the operation planner".to_owned())?
        .remove(token)
        .ok_or_else(|| "The operation plan is missing or expired. Review it again.".to_owned())
}

fn next_plan_nonce() -> u64 {
    PLAN_NONCE.fetch_add(1, Ordering::Relaxed)
}



#[derive(Clone)]
struct Profile { name: &'static str, description: &'static str, category: &'static str, packages: &'static [&'static str], module: &'static str }
const PROFILES: &[Profile] = &[
    Profile{name:"NVIDIA Open Kernel Modules",description:"Open-source NVIDIA GPU driver (nvidia-open)",category:"GPU",packages:&["nvidia-open-dkms","nvidia-utils","nvidia-settings"],module:"nvidia"},
    Profile{name:"NVIDIA Proprietary DKMS",description:"Proprietary NVIDIA kernel module built for the running kernel with DKMS",category:"GPU",packages:&["nvidia-dkms","nvidia-utils","nvidia-settings"],module:"nvidia"},
    Profile{name:"AMD Open Source",description:"Open-source AMDGPU stack (Mesa, Xorg and Vulkan)",category:"GPU",packages:&["mesa","xf86-video-amdgpu","vulkan-radeon"],module:"amdgpu"},
    Profile{name:"Intel Open Source",description:"Open-source Intel graphics stack (Mesa, Xorg and Vulkan)",category:"GPU",packages:&["mesa","xf86-video-intel","vulkan-intel"],module:"i915"},
    Profile{name:"NetworkManager",description:"NetworkManager, connection editor and basic networking tools",category:"Network",packages:&["networkmanager","nm-connection-editor"],module:""},
    Profile{name:"iwd + NetworkManager",description:"NetworkManager and iwd services; Wi-Fi backend selection remains user-managed",category:"Network",packages:&["networkmanager","iwd"],module:""},
    Profile{name:"Broadcom Wi-Fi (broadcom-wl)",description:"Broadcom proprietary Wi-Fi driver via DKMS",category:"Network",packages:&["broadcom-wl-dkms"],module:"wl"},
    Profile{name:"RTL8821CE Wi-Fi",description:"Realtek RTL8821CE driver",category:"Network",packages:&["rtl8821ce-dkms-git"],module:"8821ce"},
    Profile{name:"PipeWire Audio",description:"PipeWire with ALSA, PulseAudio compatibility and WirePlumber",category:"Audio",packages:&["pipewire","pipewire-alsa","pipewire-pulse","wireplumber"],module:""},
    Profile{name:"Parch Bluetooth Stack",description:"Parch Bluetooth meta-package with BlueZ and Bluedevil",category:"Bluetooth",packages:&["parch-bluetooth","bluez","bluez-utils","bluedevil"],module:"btusb"},
    Profile{name:"BlueZ + KDE Bluedevil",description:"Standard Bluetooth stack with KDE integration",category:"Bluetooth",packages:&["bluez","bluez-utils","bluedevil"],module:"btusb"},
    Profile{name:"BlueZ + Blueman",description:"Standard Bluetooth stack with GTK Blueman",category:"Bluetooth",packages:&["bluez","bluez-utils","blueman"],module:"btusb"},
];

fn quote(s: &str) -> String {
    let mut out=String::with_capacity(s.len()+2); out.push('"');
    for c in s.chars() { match c {'"'=>out.push_str("\\\""),'\\'=>out.push_str("\\\\"),'\n'=>out.push_str("\\n"),'\r'=>out.push_str("\\r"),'\t'=>out.push_str("\\t"),c if c<' '=>out.push(' '),_=>out.push(c)} }
    out.push('"'); out
}
fn run(program: &str, args: &[&str]) -> Output {
    Command::new(program).args(args).env("LC_ALL", "C").output().unwrap_or_else(|_| Output{status: std::process::ExitStatus::from_raw(127 << 8),stdout:vec![],stderr:format!("{program} not found").into_bytes()})
}
fn output_text(o: &Output) -> String { String::from_utf8_lossy(&o.stdout).trim().to_owned() }
fn host_command(program:&str,args:&[&str])->Output {
    if std::env::var_os("FLATPAK_ID").is_some(){let mut a=vec!["--host",program];a.extend_from_slice(args);run("flatpak-spawn",&a)}else{run(program,args)}
}
fn command_text(program:&str,args:&[&str])->String { let o=host_command(program,args); if o.status.success(){output_text(&o)}else{String::new()} }
fn installed_packages()->HashSet<String> { let out=host_command("pacman", &["-Qq"]); if out.status.success(){String::from_utf8_lossy(&out.stdout).lines().map(str::to_owned).collect()}else{HashSet::new()} }

#[derive(Clone)]
struct ServiceState {
    unit: &'static str,
    user: bool,
    enabled: bool,
    active: bool,
}

fn profile_service_units(profile: &Profile, package_scope: &[String]) -> Vec<(&'static str, bool)> {
    let has_package = |name: &str| {
        profile.packages.contains(&name) && package_scope.iter().any(|package| package.as_str() == name)
    };
    let mut units = Vec::new();
    if has_package("networkmanager") {
        units.push(("NetworkManager.service", false));
    }
    if has_package("iwd") {
        units.push(("iwd.service", false));
    }
    if has_package("bluez") {
        units.push(("bluetooth.service", false));
    }
    if has_package("pipewire") {
        units.push(("pipewire.socket", true));
    }
    if has_package("pipewire-pulse") {
        units.push(("pipewire-pulse.socket", true));
    }
    if has_package("wireplumber") {
        units.push(("wireplumber.service", true));
    }
    units
}

fn query_service_state(unit: &str, user: bool, verb: &str) -> Result<String, String> {
    let output = if user {
        host_command("systemctl", &["--user", verb, unit])
    } else {
        host_command("systemctl", &[verb, unit])
    };
    let state = output_text(&output);
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if detail.contains("Failed to connect to bus")
        || detail.contains("System has not been booted with systemd")
        || detail.contains("Access denied")
        || detail.contains("Permission denied")
    {
        return Err(format!("Cannot inspect {} state for {}: {}", verb, unit, detail));
    }
    if state.is_empty() && !output.status.success() {
        if detail.contains("could not be found")
            || detail.contains("not loaded")
            || detail.contains("No such file or directory")
            || detail.contains("not found")
        {
            return Ok("not-found".into());
        }
        return Err(if detail.is_empty() {
            format!("Cannot inspect {} state for {}", verb, unit)
        } else {
            format!("Cannot inspect {} state for {}: {}", verb, unit, detail)
        });
    }
    Ok(state)
}

fn service_is_enabled(unit: &str, user: bool) -> Result<bool, String> {
    let state = query_service_state(unit, user, "is-enabled")?;
    Ok(matches!(
        state.as_str(),
        "enabled" | "enabled-runtime" | "linked" | "linked-runtime" | "alias"
    ))
}

fn service_is_active(unit: &str, user: bool) -> Result<bool, String> {
    let state = query_service_state(unit, user, "is-active")?;
    Ok(matches!(state.as_str(), "active" | "activating" | "reloading"))
}

fn set_service_state(unit: &str, user: bool, action: &str, now: bool) -> Result<(), String> {
    let mut args = Vec::new();
    if user {
        args.extend(["--user", action]);
        if now { args.push("--now"); }
        args.push(unit);
        let output = host_command("systemctl", &args);
        if output.status.success() { Ok(()) } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    } else {
        args.extend(["/usr/bin/systemctl", action]);
        if now { args.push("--now"); }
        args.push(unit);
        privileged(&args, None).map(|_| ())
    }
}

fn snapshot_profile_services(profile: &Profile, package_scope: &[String]) -> Result<Vec<ServiceState>, String> {
    profile_service_units(profile, package_scope).into_iter().map(|(unit, user)| {
        Ok(ServiceState {
            unit,
            user,
            enabled: service_is_enabled(unit, user)?,
            active: service_is_active(unit, user)?,
        })
    }).collect()
}

fn restore_profile_services(states: &[ServiceState]) -> Result<(), String> {
    let mut errors = Vec::new();
    for state in states.iter().rev() {
        let result = if state.enabled && state.active {
            set_service_state(state.unit, state.user, "enable", true)
        } else if state.enabled {
            set_service_state(state.unit, state.user, "enable", false)
        } else if state.active {
            set_service_state(state.unit, state.user, "start", false)
        } else if state.unit == "wireplumber.service" {
            set_service_state(state.unit, state.user, "stop", false)
        } else {
            match service_is_enabled(state.unit, state.user) {
                Ok(true) => set_service_state(state.unit, state.user, "disable", true),
                Ok(false) => set_service_state(state.unit, state.user, "stop", false),
                Err(error) => Err(error),
            }
        };
        if let Err(error) = result {
            errors.push(format!("{}: {error}", state.unit));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

fn activate_profile_services(profile: &Profile, package_scope: &[String]) -> Result<(), String> {
    for (unit, user) in profile_service_units(profile, package_scope) {
        let action = if unit == "wireplumber.service" { "start" } else { "enable" };
        set_service_state(unit, user, action, action == "enable")
            .map_err(|error| format!("Could not activate {}: {error}", unit))?;
    }
    Ok(())
}

fn stop_profile_services(states: &[ServiceState]) -> Result<(), String> {
    for state in states {
        if state.enabled || state.active {
            let action = if state.enabled { "disable" } else { "stop" };
            if let Err(error) = set_service_state(state.unit, state.user, action, action == "disable") {
                let rollback = restore_profile_services(states);
                return Err(match rollback {
                    Ok(()) => format!("Could not stop {}: {error}. Previous service states were restored.", state.unit),
                    Err(rollback_error) => format!("Could not stop {}: {error}. Restoring previous service states also failed: {rollback_error}", state.unit),
                });
            }
        }
    }
    Ok(())
}
fn packages_json(pkgs:&[&str])->String { pkgs.iter().map(|p|quote(p)).collect::<Vec<_>>().join(",") }
fn get_lspci()->String { command_text("lspci", &["-nnk"]) }
fn device_category(line:&str)->&'static str { let s=line.to_ascii_lowercase(); if s.contains("vga compatible controller")||s.contains("3d controller")||s.contains("display controller"){"GPU"}else if s.contains("audio device")||s.contains("audio controller")||s.contains("multimedia audio"){"Audio"}else if s.contains("network controller")||s.contains("ethernet controller")||s.contains("wireless"){"Network"}else if s.contains("bluetooth"){"Bluetooth"}else{"Other"} }
fn legacy_hardware_json_from(raw:&str)->String { let mut devices=Vec::new();let bt_service=host_command("systemctl", &["is-active","bluetooth"]).status.success();let rfkill=command_text("rfkill", &["list"]).to_ascii_lowercase();let bt_rfkill=if rfkill.contains("hard blocked: yes"){"hard-blocked"}else if rfkill.contains("soft blocked: yes"){"soft-blocked"}else{"unblocked"}; let mut current:Option<(String,String,String,String)>=None;
    for line in raw.lines(){
        if !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty(){
            if let Some((pci,name,cat,driver))=current.take(){devices.push(format!("{{\"pci\":{},\"name\":{},\"category\":{},\"driver\":{}{} }}",quote(&pci),quote(&name),quote(&cat),if driver.is_empty(){"null".into()}else{quote(&driver)},if cat=="Bluetooth"{format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,quote(bt_rfkill))}else{String::new()}));}
            let mut parts=line.splitn(2,": "); let left=parts.next().unwrap_or(""); let name=parts.next().unwrap_or(line);
            let pci=left.split_whitespace().next().unwrap_or("").to_string(); current=Some((pci,name.to_string(),device_category(line).to_string(),String::new()));
        } else if let Some((_,_,_,driver))=current.as_mut(){let t=line.trim();if let Some(v)=t.strip_prefix("Kernel driver in use:"){*driver=v.trim().to_string();}}
    }
    if let Some((pci,name,cat,driver))=current{devices.push(format!("{{\"pci\":{},\"name\":{},\"category\":{},\"driver\":{}{} }}",quote(&pci),quote(&name),quote(&cat),if driver.is_empty(){"null".into()}else{quote(&driver)},if cat=="Bluetooth"{format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,quote(bt_rfkill))}else{String::new()}));}
    let usb=command_text("lsusb", &[]); for line in usb.lines(){let l=line.to_ascii_lowercase();let cat=if l.contains("bluetooth"){"Bluetooth"}else if l.contains("wireless")||l.contains("wifi")||l.contains("wlan"){"Network"}else{continue};devices.push(format!("{{\"pci\":\"\",\"name\":{},\"category\":{},\"driver\":null{}}}",quote(line),quote(cat),if cat=="Bluetooth"{format!(",\"service_active\":{},\"rfkill_status\":{}",bt_service,quote(bt_rfkill))}else{String::new()}));}
    if !devices.iter().any(|d|d.contains("Bluetooth")) && fs::read_dir("/sys/class/bluetooth").map(|mut x|x.next().is_some()).unwrap_or(false){devices.push(format!("{{\"pci\":\"\",\"name\":{},\"category\":\"Bluetooth\",\"driver\":null,\"service_active\":{},\"rfkill_status\":{}}}",quote("Bluetooth Adapter"),bt_service,quote(bt_rfkill)));}
    format!("[{}]",devices.join(","))
}
fn hardware_json_from(raw:&str)->String {
    if let Some(devices)=hardware::devices_json() {
        if devices != "[]" { return devices; }
    }
    legacy_hardware_json_from(raw)
}
fn lspci_gpu_vendor_present(raw: &str, vendor_id: &str, vendor_name: &str) -> bool {
    raw.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        (lower.contains("vga compatible controller")
            || lower.contains("3d controller")
            || lower.contains("display controller"))
            && (lower.contains(&format!("[{vendor_id}:")) || lower.contains(vendor_name))
    })
}

fn sysfs_gpu_vendor_present(devices_json: &str, vendor_id: &str) -> bool {
    let marker = format!("\"vendor_id\":\"{vendor_id}\"");
    devices_json.split("},{").any(|device| {
        device.contains("\"category\":\"GPU\"") && device.contains(&marker)
    })
}

fn gpu_json_from(raw: &str, devices_json: &str) -> String {
    let mut vendors = Vec::new();
    let mut models: Vec<String> = Vec::new();
    for line in raw.lines() {
        let lower = line.to_ascii_lowercase();
        if !(lower.contains("vga compatible controller")
            || lower.contains("3d controller")
            || lower.contains("display controller"))
        {
            continue;
        }
        let vendor = if lower.contains("nvidia") || lower.contains("[10de:") {
            "NVIDIA"
        } else if lower.contains("intel") || lower.contains("[8086:") {
            "Intel"
        } else if lower.contains("amd") || lower.contains("ati") || lower.contains("[1002:") {
            "AMD"
        } else {
            ""
        };
        if !vendor.is_empty() && !vendors.contains(&vendor) {
            vendors.push(vendor);
        }
        let name = line.split_once(": ").map(|value| value.1.split('[').next().unwrap_or("").trim()).unwrap_or("");
        if !name.is_empty() && !models.iter().any(|model| model.as_str() == name) {
            models.push(name.to_owned());
        }
    }

    // Sysfs inventory remains available when pciutils is missing or incomplete.
    for device in devices_json.split("},{") {
        if !device.contains("\"category\":\"GPU\"") {
            continue;
        }
        let field = |key: &str| {
            let marker = format!("\"{key}\":\"");
            device.split_once(&marker)
                .and_then(|(_, rest)| rest.split('"').next())
                .unwrap_or("")
                .to_owned()
        };
        let vendor_id = field("vendor_id").to_ascii_lowercase();
        let vendor = match vendor_id.as_str() {
            "10de" => "NVIDIA",
            "8086" => "Intel",
            "1002" => "AMD",
            _ => "",
        };
        if !vendor.is_empty() && !vendors.contains(&vendor) {
            vendors.push(vendor);
        }
        let name = field("name");
        if !name.is_empty() && !models.iter().any(|model| model == &name) {
            models.push(name);
        }
    }
    format!(
        "{{\"vendor\":{},\"model\":{},\"vendors\":[{}]}}",
        quote(&if vendors.is_empty() { "Unknown".into() } else { vendors.join(", ") }),
        quote(&models.join(", ")),
        vendors.iter().map(|vendor| quote(vendor)).collect::<Vec<_>>().join(",")
    )
}
fn host_file_text(path:&str)->String {
    if std::env::var_os("FLATPAK_ID").is_some() {
        command_text("cat", &[path])
    } else {
        fs::read_to_string(path).unwrap_or_default()
    }
}
fn host_file_bytes(path: &str) -> Vec<u8> {
    if std::env::var_os("FLATPAK_ID").is_some() {
        let output = host_command("cat", &[path]);
        if output.status.success() { output.stdout } else { Vec::new() }
    } else {
        fs::read(path).unwrap_or_default()
    }
}
fn system_json_from(raw:&str,devices_json:&str)->String {
    let cpu=host_file_text("/proc/cpuinfo").lines().find_map(|line|line.strip_prefix("model name\t:").map(str::trim).map(str::to_owned)).unwrap_or_else(||"Unknown".into());
    let mem=host_file_text("/proc/meminfo").lines().find_map(|line|line.strip_prefix("MemTotal:").and_then(|v|v.split_whitespace().next()).and_then(|v|v.parse::<f64>().ok()).map(|v|format!("{:.1} GB",v/1024.0/1024.0))).unwrap_or_else(||"Unknown".into());
    let host=host_file_text("/etc/hostname").trim().to_owned();
    let dmi=|name:&str|host_file_text(&format!("/sys/class/dmi/id/{name}")).trim().to_owned();
    let vendor=dmi("sys_vendor");
    let model=dmi("product_name");
    let chassis_raw=dmi("chassis_type");
    let chassis=match chassis_raw.as_str() {
        "3"|"4"|"5"|"6"|"7"|"15"|"16"|"24"=>"desktop",
        "8"|"9"|"10"|"14"=>"portable",
        "17"|"23"=>"server",
        _=>"unknown",
    }.to_owned();
    let os_release=host_file_text("/etc/os-release");
    let os=os_release.lines().find_map(|line|line.strip_prefix("PRETTY_NAME=").map(|v|v.trim_matches('"').to_owned())).unwrap_or_else(||"Unknown".into());
    let kernel=host_file_text("/proc/sys/kernel/osrelease").trim().to_owned();
    let kernel_flavor=if kernel.contains("-lts"){"lts"}else if kernel.contains("-zen"){"zen"}else if kernel.contains("-hardened"){"hardened"}else{"default"};
    let session_env=std::env::var("XDG_SESSION_TYPE").unwrap_or_default().to_ascii_lowercase();
    let session=if session_env=="wayland"||session_env=="x11"{session_env}else if std::env::var_os("WAYLAND_DISPLAY").is_some(){"wayland".into()}else if std::env::var_os("DISPLAY").is_some(){"x11".into()}else{"unknown".into()};
    let mut gpu_vendors=HashSet::new();
    for line in raw.lines(){let lower=line.to_ascii_lowercase();if lower.contains("vga compatible controller")||lower.contains("3d controller")||lower.contains("display controller"){if lower.contains("nvidia")||lower.contains("[10de:"){gpu_vendors.insert("nvidia");}else if lower.contains("intel")||lower.contains("[8086:"){gpu_vendors.insert("intel");}else if lower.contains("amd")||lower.contains("ati")||lower.contains("[1002:"){gpu_vendors.insert("amd");}}}
    for device in devices_json.split("},{") {
        if !device.contains("\"category\":\"GPU\"") {
            continue;
        }
        if device.contains("\"vendor_id\":\"10de\"") { gpu_vendors.insert("nvidia"); }
        if device.contains("\"vendor_id\":\"8086\"") { gpu_vendors.insert("intel"); }
        if device.contains("\"vendor_id\":\"1002\"") { gpu_vendors.insert("amd"); }
    }
    let hybrid=gpu_vendors.len()>1;
    let secure_data=host_file_bytes("/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c");
    let secure_data=if secure_data.is_empty(){host_file_bytes("/sys/firmware/efi/vars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c/data")}else{secure_data};
    let secure_available=!secure_data.is_empty();
    let secure=if secure_data.len()>=5{secure_data[4]==1}else{secure_data.first().copied().unwrap_or(0)==1};
    format!("{{\"cpu\":{},\"memory\":{},\"hostname\":{},\"os\":{},\"kernel\":{},\"kernel_flavor\":{},\"session\":{},\"vendor\":{},\"model\":{},\"chassis\":{},\"secure_boot\":{},\"secure_boot_available\":{},\"hybrid_graphics\":{}}}",
        quote(&cpu),quote(&mem),quote(&host),quote(&os),quote(&kernel),quote(kernel_flavor),quote(&session),quote(&vendor),quote(&model),quote(&chassis),secure,secure_available,hybrid)
}

fn valid_modalias(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value.chars().all(|character| character.is_ascii_alphanumeric() || ":_.*-".contains(character))
}

fn firmware_file_path(name: &str) -> String {
    if name.is_empty() || name.starts_with('/') || name.split('/').any(|part| part == ".." || part.is_empty()) {
        return String::new();
    }
    let roots = if std::env::var_os("FLATPAK_ID").is_some() {
        vec!["/run/host/usr/lib/firmware", "/run/host/lib/firmware"]
    } else {
        vec!["/usr/lib/firmware", "/lib/firmware"]
    };
    for root in roots {
        let path = Path::new(root).join(name);
        if path.is_file() { return path.to_string_lossy().into_owned(); }
        for suffix in [".xz", ".zst", ".gz"] {
            let compressed = Path::new(root).join(format!("{name}{suffix}"));
            if compressed.is_file() { return compressed.to_string_lossy().into_owned(); }
        }
    }
    String::new()
}

fn firmware_exists(name: &str) -> bool {
    !firmware_file_path(name).is_empty()
}

fn package_owner(path: &str) -> String {
    if path.is_empty() { return String::new(); }
    let host_path = path.strip_prefix("/run/host").unwrap_or(path);
    let output = host_command("pacman", &["-Qo", "--quiet", host_path]);
    if output.status.success() { output_text(&output) } else { String::new() }
}
fn firmware_package_candidates(name: &str) -> Vec<String> {
    if name.is_empty() || name.starts_with('/') || name.split('/').any(|part| part == ".." || part.is_empty()) {
        return Vec::new();
    }
    let mut packages = Vec::new();
    for suffix in ["", ".xz", ".zst", ".gz"] {
        let path = format!("usr/lib/firmware/{name}{suffix}");
        let output = host_command("pacman", &["-F", "--quiet", &path]);
        if output.status.success() {
            packages.extend(output_text(&output).lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| line.split_whitespace().next().unwrap_or("").split('/').last().unwrap_or("").to_owned())
                .filter(|package| valid_package_name(package)));
        }
    }
    packages.sort();
    packages.dedup();
    packages
}

fn device_details_json(modalias: &str) -> String {
    if !valid_modalias(modalias) {
        return format!("{{\"ok\":false,\"message\":{}}}", quote("Invalid hardware modalias"));
    }
    let output = host_command("modprobe", &["-R", modalias]);
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let message = if detail.is_empty() {
            "No installed kernel module alias matched this device"
        } else {
            detail.as_str()
        };
        return format!(
            "{{\"ok\":true,\"modalias\":{},\"kernel\":{},\"candidates\":[],\"message\":{}}}",
            quote(modalias), quote(host_file_text("/proc/sys/kernel/osrelease").trim()), quote(message)
        );
    }

    let loaded = command_text("lsmod", &[]);
    let mut candidates = Vec::new();
    for module in output_text(&output).lines().map(str::trim).filter(|name| {
        !name.is_empty() && name.chars().all(|character| character.is_ascii_alphanumeric() || "_-".contains(character))
    }).take(24) {
        let is_loaded = loaded.lines().any(|line| line.split_whitespace().next() == Some(module));
        let module_file = command_text("modinfo", &["-n", module]);
        let owner = package_owner(&module_file);
        let firmware_output = host_command("modinfo", &["-F", "firmware", module]);
        let mut firmware = Vec::new();
        if firmware_output.status.success() {
            for item in String::from_utf8_lossy(&firmware_output.stdout).lines().map(str::trim).filter(|item| !item.is_empty()).take(32) {
                let available = firmware_exists(item);
                let file_path = if available { firmware_file_path(item) } else { String::new() };
                let firmware_owner = if file_path.is_empty() { String::new() } else { package_owner(&file_path) };
                let package_candidates = if available { Vec::new() } else { firmware_package_candidates(item) };
                firmware.push(format!(
                    "{{\"file\":{},\"available\":{},\"package\":{},\"package_candidates\":[{}]}}",
                    quote(item), available, quote(&firmware_owner),
                    package_candidates.iter().map(|package| quote(package)).collect::<Vec<_>>().join(",")
                ));
            }
        }
        candidates.push(format!(
            "{{\"module\":{},\"loaded\":{},\"module_file\":{},\"package\":{},\"firmware\":[{}]}}",
            quote(module), is_loaded, quote(&module_file), quote(&owner), firmware.join(",")
        ));
    }
    format!(
        "{{\"ok\":true,\"modalias\":{},\"kernel\":{},\"candidates\":[{}],\"message\":{}}}",
        quote(modalias), quote(host_file_text("/proc/sys/kernel/osrelease").trim()),
        candidates.join(","), quote(if candidates.is_empty() { "No installed kernel module alias matched this device" } else { "Candidates are derived from the running kernel's module alias database" })
    )
}

fn hardware_json()->String{hardware_json_from(&get_lspci())}
fn gpu_json()->String{let raw=get_lspci();let devices=hardware_json_from(&raw);gpu_json_from(&raw,&devices)}
fn system_json()->String{let raw=get_lspci();let devices=hardware_json_from(&raw);system_json_from(&raw,&devices)}
fn running_kernel_header_package() -> String {
    let kernel = host_file_text("/proc/sys/kernel/osrelease").trim().to_owned();
    let pkgbase = host_file_text(&format!("/usr/lib/modules/{kernel}/pkgbase")).trim().to_owned();
    if !pkgbase.is_empty() && valid_package_name(&pkgbase) {
        return format!("{pkgbase}-headers");
    }
    let known = if kernel.contains("-rt-lts") {
        Some("linux-rt-lts-headers")
    } else if kernel.contains("-rt") {
        Some("linux-rt-headers")
    } else if kernel.contains("-lts") {
        Some("linux-lts-headers")
    } else if kernel.contains("-zen") {
        Some("linux-zen-headers")
    } else if kernel.contains("-hardened") {
        Some("linux-hardened-headers")
    } else if kernel.contains("arch") {
        Some("linux-headers")
    } else {
        None
    };
    known.unwrap_or("").to_owned()
}

fn kernel_json() -> String {
    let current = host_file_text("/proc/sys/kernel/osrelease").trim().to_owned();
    let packages = host_command("pacman", &["-Q"]);
    let mut kernel_packages = Vec::new();
    let mut firmware_packages = Vec::new();
    let mut installed_names = HashSet::new();
    if packages.status.success() {
        for line in String::from_utf8_lossy(&packages.stdout).lines() {
            let name = line.split_whitespace().next().unwrap_or("");
            if !name.is_empty() { installed_names.insert(name.to_owned()); }
            if name.starts_with("linux-firmware") {
                firmware_packages.push(line.to_owned());
            } else if name.starts_with("linux") {
                kernel_packages.push(line.to_owned());
            }
        }
    }
    let header_package = running_kernel_header_package();
    let headers_available = !header_package.is_empty() && installed_names.contains(&header_package);
    let dkms_status = command_text("dkms", &["status"]);
    let dkms_installed = installed_names.contains("dkms");
    let modules_path = if std::env::var_os("FLATPAK_ID").is_some() {
        PathBuf::from("/run/host/usr/lib/modules").join(&current)
    } else {
        PathBuf::from("/usr/lib/modules").join(&current)
    };
    let boot_path = if std::env::var_os("FLATPAK_ID").is_some() && Path::new("/run/host/boot").is_dir() {
        PathBuf::from("/run/host/boot")
    } else {
        PathBuf::from("/boot")
    };
    let mut boot_images = Vec::new();
    if let Ok(entries) = fs::read_dir(&boot_path) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("initramfs-") || name.starts_with("vmlinuz-") || name == "initramfs-linux.img" || name == "vmlinuz-linux" {
                boot_images.push(name);
            }
        }
    }
    boot_images.sort();
    let list = |items: &[String]| items.iter().map(|item| quote(item)).collect::<Vec<_>>().join(",");
    format!(
        "{{\"running_kernel\":{},\"kernel_modules_directory\":{},\"headers_available\":{},\"headers_package\":{},\"dkms_installed\":{},\"dkms_status\":{},\"kernel_packages\":[{}],\"firmware_packages\":[{}],\"boot_images\":[{}]}}",
        quote(&current), modules_path.is_dir(), headers_available, quote(&header_package), dkms_installed,
        quote(&dkms_status), list(&kernel_packages), list(&firmware_packages), list(&boot_images)
    )
}

fn snapshot()->String { let raw=get_lspci();let devices=hardware_json_from(&raw);let gpu=gpu_json_from(&raw,&devices);let sys=system_json_from(&raw,&devices);let kernel=kernel_json();let profiles=profiles_json_from(&raw,"ALL",&devices);format!("{{\"devices\":{},\"gpu\":{},\"system\":{},\"kernel\":{},\"profiles\":{}}}",devices,gpu,sys,kernel,profiles) }
fn profiles_json_from(raw_text:&str,category:&str,devices_json:&str)->String {
    let raw=raw_text.to_ascii_lowercase();
    let installed=installed_packages();
    let modules=command_text("lsmod",&[]);
    let nvidia_detected=lspci_gpu_vendor_present(raw_text,"10de","nvidia")||sysfs_gpu_vendor_present(devices_json,"10de");
    let amd_detected=lspci_gpu_vendor_present(raw_text,"1002","amd")||lspci_gpu_vendor_present(raw_text,"1002","ati")||sysfs_gpu_vendor_present(devices_json,"1002");
    let intel_detected=lspci_gpu_vendor_present(raw_text,"8086","intel")||sysfs_gpu_vendor_present(devices_json,"8086");
    let rows:Vec<String>=PROFILES.iter().enumerate()
        .filter(|(_,p)|(category=="ALL" || p.category==category) && (p.category!="GPU" || (p.name.starts_with("NVIDIA")&&nvidia_detected) || (p.name.starts_with("AMD")&&amd_detected) || (p.name.starts_with("Intel")&&intel_detected)))
        .map(|(i,p)|{
            // A profile is removable only when its complete declared package set
            // is installed. Runtime services and loaded modules are not proof
            // that this particular package profile is installed.
            let installed_count=p.packages.iter().filter(|pkg|installed.contains(**pkg)).count();
            let requires_dkms=p.packages.iter().any(|package|package.contains("dkms"));
            let header_package=if requires_dkms{running_kernel_header_package()}else{String::new()};
            let headers_ready=!requires_dkms||(!header_package.is_empty()&&installed.contains(&header_package));
            let all_packages_installed=installed_count==p.packages.len()&&headers_ready;
            let module_active=!p.module.is_empty() && (
                modules.lines().any(|line|line.split_whitespace().next()==Some(p.module))
                || raw.contains(format!("kernel driver in use: {}",p.module).as_str())
            );
            let module_disabled=if p.module.is_empty(){false}else{module_is_blacklisted(p.module)};
            let removable_count = p.packages.iter().filter(|package| {
                installed.contains(**package)
                    && !PROFILES.iter().enumerate().any(|(other_index, other)| {
                        other_index != i
                            && other.packages.contains(*package)
                            && other.packages.iter().any(|other_package| installed.contains(*other_package))
                    })
            }).count();
            let any_package_installed=removable_count>0||all_packages_installed;
            let service_scope=p.packages.iter().filter(|package|installed.contains(**package)).map(|package|(*package).to_owned()).collect::<Vec<_>>();
            let service_units=profile_service_units(p,&service_scope);
            let service_managed=!service_units.is_empty();
            let service_active=service_managed&&service_units.iter().all(|(unit,user)|service_is_active(unit,*user).unwrap_or(false));
            let aur_package = p.packages.iter()
                .find(|package| matches!(**package, "broadcom-wl-dkms" | "rtl8821ce-dkms-git")
                    && !host_command("pacman", &["-Si", **package]).status.success())
                .copied().unwrap_or("");
            let source = if aur_package.is_empty() { "official" } else { "aur-review" };
            format!("{{\"id\":{},\"category\":{},\"name\":{},\"description\":{},\"module\":{},\"packages\":[{}],\"installed\":{},\"any_installed\":{},\"installed_count\":{},\"removable_count\":{},\"module_active\":{},\"module_disabled\":{},\"service_managed\":{},\"service_active\":{},\"source\":{},\"aur_package\":{}}}",
                i,quote(p.category),quote(p.name),quote(p.description),quote(p.module),packages_json(p.packages),all_packages_installed,any_package_installed,installed_count,removable_count,module_active,module_disabled,service_managed,service_active,quote(source),quote(aur_package))
        }).collect();
    format!("[{}]",rows.join(","))
}
fn profiles_json(category:&str)->String { let raw=get_lspci();let devices=hardware_json_from(&raw);profiles_json_from(&raw,category,&devices) }
fn privileged(args: &[&str], input: Option<&str>) -> Result<String, String> {
    let Some(program) = args.first().copied() else {
        return Err("No privileged command was supplied".into());
    };
    let backend = env::var("PARCH_DM_BACKEND").unwrap_or_else(|_| "pkexec".into());
    let (runner, runner_args): (&str, &[&str]) = match backend.as_str() {
        "none" => (program, &args[1..]),
        "sudo" => ("sudo", args),
        "doas" => ("doas", args),
        _ => ("pkexec", args),
    };
    let mut command = if env::var_os("FLATPAK_ID").is_some() {
        let mut command = Command::new("flatpak-spawn");
        command.args(["--host", runner]);
        command.args(runner_args);
        command
    } else {
        let mut command = Command::new(runner);
        command.args(runner_args);
        command
    };
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| format!("Unable to start {runner}: {error}"))?;
    if let Some(data) = input {
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(error) = stdin.write_all(data.as_bytes()) {
                drop(stdin);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not send privileged command input: {error}"));
            }
        }
    }
    let output = child.wait_with_output().map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(output_text(&output))
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if message.is_empty() {
            "Authentication cancelled or command failed".into()
        } else {
            message
        })
    }
}

fn result(ok:bool,message:&str)->String{format!("{{\"ok\":{},\"message\":{}}}",ok,quote(message))}
fn valid_package_name(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c))
}

fn ensure_no_pending_system_upgrade() -> Result<(), String> {
    let output = host_command("pacman", &["-Qu"]);
    if !output.status.success() {
        return Err("Could not check pending system upgrades. Package installation was blocked to avoid an unsafe partial upgrade.".into());
    }
    let output_text = String::from_utf8_lossy(&output.stdout);
    let pending = output_text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(12)
        .collect::<Vec<_>>();
    if !pending.is_empty() {
        return Err(format!(
            "Pending system upgrades were detected ({}). Complete a full system upgrade before installing individual driver packages; partial upgrades are not supported.",
            pending.join(", ")
        ));
    }
    Ok(())
}

fn parse_pacman_size(value: &str) -> Result<u64, String> {
    let mut parts = value.split_whitespace();
    let amount = parts.next().and_then(|part| part.parse::<f64>().ok())
        .ok_or_else(|| format!("Unrecognized pacman package size: {value}"))?;
    let unit = parts.next().unwrap_or("B");
    let multiplier = match unit {
        "B" => 1.0,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        "KB" => 1000.0,
        "MB" => 1000.0 * 1000.0,
        "GB" => 1000.0 * 1000.0 * 1000.0,
        _ => return Err(format!("Unsupported pacman size unit: {unit}")),
    };
    Ok((amount * multiplier).ceil() as u64)
}

fn available_disk_bytes(path: &str) -> Result<u64, String> {
    let output = host_command("df", &["-Pk", path]);
    if !output.status.success() {
        return Err(format!("Could not inspect free disk space for {path}"));
    }
    let output_text = String::from_utf8_lossy(&output.stdout);
    let row = output_text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .last()
        .ok_or_else(|| format!("No disk-space information was returned for {path}"))?;
    let columns = row.split_whitespace().collect::<Vec<_>>();
    let available_kib = columns.get(3)
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| format!("Could not parse available disk space for {path}"))?;
    Ok(available_kib.saturating_mul(1024))
}

fn ensure_package_space(packages: &[String]) -> Result<(), String> {
    if packages.is_empty() {
        return Ok(());
    }
    let mut download_bytes = 0u64;
    let mut installed_bytes = 0u64;
    for package in packages {
        let info = host_command("pacman", &["-Si", package]);
        if !info.status.success() {
            return Err(format!("Could not inspect package sizes for {package}; installation was blocked"));
        }
        let mut download_size = None;
        let mut installed_size = None;
        for line in String::from_utf8_lossy(&info.stdout).lines() {
            let Some((field, value)) = line.split_once(':') else { continue; };
            match field.trim() {
                "Download Size" => download_size = Some(parse_pacman_size(value.trim())?),
                "Installed Size" => installed_size = Some(parse_pacman_size(value.trim())?),
                _ => {}
            }
        }
        download_bytes = download_bytes.saturating_add(
            download_size.ok_or_else(|| format!("Download size is unavailable for {package}"))?
        );
        installed_bytes = installed_bytes.saturating_add(
            installed_size.ok_or_else(|| format!("Installed size is unavailable for {package}"))?
        );
    }

    // Leave a 15% safety margin for metadata, temporary files and package hooks.
    let required_download = download_bytes.saturating_mul(115) / 100;
    let required_install = installed_bytes.saturating_mul(115) / 100;
    let configured_cache = host_command("pacman-conf", &["CacheDir"]);
    let mut cache_paths = if configured_cache.status.success() {
        String::from_utf8_lossy(&configured_cache.stdout)
            .lines()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if cache_paths.is_empty() {
        cache_paths.push("/var/cache/pacman/pkg".into());
    }
    let mut cache_available = None;
    for path in cache_paths {
        if host_command("test", &["-d", &path]).status.success() {
            let available = available_disk_bytes(&path)?;
            cache_available = Some(cache_available.map_or(available, |current: u64| current.max(available)));
        }
    }
    let cache_available = match cache_available {
        Some(value) => value,
        None => available_disk_bytes("/var")?,
    };
    let root_available = available_disk_bytes("/")?;
    let usr_available = available_disk_bytes("/usr")?;
    if cache_available < required_download {
        return Err(format!("Insufficient free space in the configured package cache: approximately {required_download} bytes are needed, but only {cache_available} bytes are available."));
    }
    if usr_available < required_install {
        return Err(format!("Insufficient free space on the /usr filesystem: approximately {required_install} bytes are needed, but only {usr_available} bytes are available."));
    }
    const ROOT_RESERVE: u64 = 64 * 1024 * 1024;
    if root_available < ROOT_RESERVE {
        return Err(format!("Insufficient free space on the root filesystem for package metadata and hooks: at least {ROOT_RESERVE} bytes are required, but only {root_available} bytes are available."));
    }
    Ok(())
}

fn installed_package_conflicts(packages: &[String], installed: &HashSet<String>) -> Result<Vec<String>, String> {
    let mut conflicts = HashSet::new();
    for package in packages {
        let info = host_command("pacman", &["-Si", package]);
        if !info.status.success() {
            return Err(format!("Could not inspect conflict metadata for resolved package {package}; installation was blocked"));
        }
        let mut reading_conflicts = false;
        for line in String::from_utf8_lossy(&info.stdout).lines() {
            if let Some((field, value)) = line.split_once(':') {
                let field = field.trim();
                reading_conflicts = field == "Conflicts With" || field == "Replaces";
                if reading_conflicts {
                    for entry in value.split_whitespace() {
                        let name = entry.split(|character| matches!(character, '<' | '>' | '=')).next().unwrap_or("").trim();
                        if valid_package_name(name) && installed.contains(name) && name != package.as_str() {
                            conflicts.insert(name.to_owned());
                        }
                    }
                }
            } else if reading_conflicts {
                for entry in line.split_whitespace() {
                    let name = entry.split(|character| matches!(character, '<' | '>' | '=')).next().unwrap_or("").trim();
                    if valid_package_name(name) && installed.contains(name) && name != package.as_str() {
                        conflicts.insert(name.to_owned());
                    }
                }
            }
        }
    }
    let mut result = conflicts.into_iter().collect::<Vec<_>>();
    result.sort();
    Ok(result)
}

fn resolve_package_plan(action: &str, profile: &Profile) -> Result<(Vec<String>, Vec<String>), String> {
    let installed = installed_packages();
    if profile.name.starts_with("NVIDIA") && action == "install" {
        validate_nvidia_post_transaction(action)?;
    }
    if profile.name.starts_with("NVIDIA") && action == "remove" {
        let another_driver_remains = ["nvidia-dkms", "nvidia-open-dkms", "nvidia"].iter()
            .any(|package| installed.contains(*package) && !profile.packages.contains(package));
        if !another_driver_remains {
            validate_nvidia_post_transaction(action)?;
        }
    }
    if action == "install" && profile.name.starts_with("NVIDIA") {
        let alternatives = ["nvidia-dkms", "nvidia-open-dkms", "nvidia"];
        let conflicting = alternatives.iter()
            .filter(|package| !profile.packages.contains(*package) && installed.contains(**package))
            .copied()
            .collect::<Vec<_>>();
        if !conflicting.is_empty() {
            return Err(format!("Another NVIDIA kernel driver is already installed: {}. Remove or resolve the existing driver manually before installing this variant. No packages were changed.", conflicting.join(", ")));
        }
    }
    if action == "install" {
        ensure_no_pending_system_upgrade()?;
        let mut targets = profile.packages.iter().map(|package| (*package).to_owned()).collect::<Vec<_>>();
        let requires_dkms = profile.packages.iter().any(|package| package.contains("dkms"));
        if requires_dkms {
            let headers = running_kernel_header_package();
            if headers.is_empty() {
                return Err("This driver requires DKMS, but the matching kernel headers package could not be identified. No packages were changed.".into());
            }
            if !targets.contains(&headers) {
                targets.push(headers);
            }
        }
        for package in &targets {
            if !valid_package_name(package) {
                return Err(format!("Invalid package name in profile: {package}"));
            }
            let info = host_command("pacman", &["-Si", package]);
            if !info.status.success() {
                return Err(format!(
                    "Package {package} is not available in the configured official pacman repositories. AUR packages are not built or installed automatically."
                ));
            }
        }
        let mut args = vec!["-Sp", "--needed", "--print-format", "%n"];
        args.extend(targets.iter().map(String::as_str));
        let output = host_command("pacman", &args);
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(if error.is_empty() { "pacman could not resolve the installation plan".into() } else { error });
        }
        let mut resolved = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| valid_package_name(line))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        resolved.sort();
        resolved.dedup();
        if resolved.is_empty() {
            return Err("The package manager returned an empty installation plan".into());
        }
        let conflicts = installed_package_conflicts(&resolved, &installed)?;
        if !conflicts.is_empty() {
            return Err(format!("The installation would conflict with already installed package(s): {}. Resolve these conflicts manually, then review the transaction again. No packages were changed.", conflicts.join(", ")));
        }
        ensure_package_space(&resolved)?;
        Ok((targets, resolved))
    } else if action == "remove" {
        let profile_index = PROFILES.iter()
            .position(|candidate| std::ptr::eq(candidate, profile))
            .unwrap_or(usize::MAX);
        let targets = profile.packages.iter()
            .filter(|package| {
                installed.contains(**package)
                    && !PROFILES.iter().enumerate().any(|(index, other)| {
                        index != profile_index
                            && other.packages.contains(*package)
                            && other.packages.iter().any(|other_package| installed.contains(*other_package))
                    })
            })
            .map(|package| (*package).to_owned())
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return Err("No packages can be removed safely: the profile's packages are either not installed or are shared with other installed driver profiles. Remove the dependent profiles first.".into());
        }
        // Shared profile packages and dependencies are deliberately preserved.
        Ok((targets.clone(), targets))
    } else {
        Ok((Vec::new(), Vec::new()))
    }
}

fn resolve_single_package_plan(package: &str) -> Result<(Vec<String>, Vec<String>), String> {
    ensure_no_pending_system_upgrade()?;
    if !valid_package_name(package) {
        return Err("Invalid package name".into());
    }
    let info = host_command("pacman", &["-Si", package]);
    if !info.status.success() {
        return Err(format!("Package {package} is not available in the configured official repositories. AUR packages are not installed automatically."));
    }
    let output = host_command("pacman", &["-Sp", "--needed", "--print-format", "%n", package]);
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if error.is_empty() { "pacman could not resolve the package installation plan".into() } else { error });
    }
    let mut resolved = String::from_utf8_lossy(&output.stdout).lines()
        .map(str::trim).filter(|line| valid_package_name(line)).map(str::to_owned)
        .collect::<Vec<_>>();
    resolved.sort();
    resolved.dedup();
    if resolved.is_empty() {
        return Err("The package manager returned an empty installation plan".into());
    }
    let conflicts = installed_package_conflicts(&resolved, &installed_packages())?;
    if !conflicts.is_empty() {
        return Err(format!("The installation would conflict with already installed package(s): {}. Resolve these conflicts manually, then review the transaction again. No packages were changed.", conflicts.join(", ")));
    }
    ensure_package_space(&resolved)?;
    Ok((vec![package.to_owned()], resolved))
}

fn package_plan(package: &str) -> String {
    let (targets, resolved) = match resolve_single_package_plan(package) {
        Ok(value) => value,
        Err(error) => return format!("{{\"ok\":false,\"message\":{}}}", quote(&error)),
    };
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut hasher = DefaultHasher::new();
    "package".hash(&mut hasher);
    package.hash(&mut hasher);
    targets.hash(&mut hasher);
    resolved.hash(&mut hasher);
    current.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    next_plan_nonce().hash(&mut hasher);
    let token = format!("{:016x}", hasher.finish());
    let plan = PendingPlan {
        action: "package".to_owned(),
        id: 0,
        targets,
        resolved: resolved.clone(),
        context: String::new(),
        token: token.clone(),
        created_at: current,
    };
    if let Err(error) = store_pending_plan(plan) {
        return format!("{{\"ok\":false,\"message\":{}}}", quote(&error));
    }
    format!(
        "{{\"ok\":true,\"token\":{},\"message\":{},\"packages\":[{}]}}",
        quote(&token), quote(&format!("Package transaction for {package}")),
        resolved.iter().map(|name| quote(name)).collect::<Vec<_>>().join(",")
    )
}

fn package_commit(package: &str, token: &str) -> String {
    let plan = match take_pending_plan(token) {
        Ok(plan) if plan.action == "package" && plan.id == 0 => plan,
        Ok(_) => return result(false, "The package plan token does not match this transaction."),
        Err(error) => return result(false, &error),
    };
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if current.saturating_sub(plan.created_at) > 300 {
        return result(false, "The package plan expired. Review it again before continuing.");
    }
    let (targets, resolved) = match resolve_single_package_plan(package) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    if targets != plan.targets || resolved != plan.resolved {
        return result(false, "The package transaction changed after review. Nothing was changed; review the new plan.");
    }
    let args = ["/usr/bin/pacman", "-S", "--needed", "--noconfirm", package];
    if let Err(error) = privileged(&args, None) {
        return result(false, &error);
    }
    if !installed_packages().contains(package) {
        return result(false, "pacman returned success, but the requested package could not be verified");
    }
    result(true, &format!("Installed and verified {package}"))
}

fn operation_plan(action: &str, id: usize) -> String {
    let Some(profile) = PROFILES.get(id) else {
        return format!("{{\"ok\":false,\"message\":{}}}", quote("Unknown driver profile"));
    };
    if !matches!(action, "install" | "remove" | "enable" | "disable") {
        return format!("{{\"ok\":false,\"message\":{}}}", quote("Unsupported operation"));
    }
    if matches!(action, "enable" | "disable") && profile.module.is_empty() {
        return format!("{{\"ok\":false,\"message\":{}}}", quote("This profile has no kernel module"));
    }
    if !profile.module.is_empty() && !profile.module.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return format!("{{\"ok\":false,\"message\":{}}}", quote("Invalid module name"));
    }

    let (targets, resolved) = match resolve_package_plan(action, profile) {
        Ok(value) => value,
        Err(error) => return format!("{{\"ok\":false,\"message\":{}}}", quote(&error)),
    };
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut hasher = DefaultHasher::new();
    action.hash(&mut hasher);
    id.hash(&mut hasher);
    targets.hash(&mut hasher);
    resolved.hash(&mut hasher);
    current.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    next_plan_nonce().hash(&mut hasher);
    let token = format!("{:016x}", hasher.finish());

    let plan = PendingPlan {
        action: action.to_owned(),
        id,
        targets: targets.clone(),
        resolved: resolved.clone(),
        context: String::new(),
        token: token.clone(),
        created_at: current,
    };
    if let Err(error) = store_pending_plan(plan) {
        return format!("{{\"ok\":false,\"message\":{}}}", quote(&error));
    }

    let summary = if action == "install" {
        format!("Packages to be installed after dependency resolution:\n{}", resolved.join("\n"))
    } else if action == "remove" {
        format!("Only these explicitly selected packages will be removed. Dependencies will be kept:\n{}", targets.join("\n"))
    } else if action == "disable" {
        format!("Kernel module {} will be unloaded and added to the application's managed blacklist file.", profile.module)
    } else {
        format!("Kernel module {} will be removed from the application's managed blacklist file and loaded.", profile.module)
    };
    format!(
        "{{\"ok\":true,\"token\":{},\"message\":{},\"packages\":[{}]}}",
        quote(&token), quote(&summary), resolved.iter().map(|package| quote(package)).collect::<Vec<_>>().join(",")
    )
}

fn ensure_nvidia_dkms_ready() -> Result<(), String> {
    let installed = installed_packages();
    if !installed.contains("dkms") {
        return Err("The NVIDIA DKMS package is installed, but DKMS itself is missing".into());
    }
    let kernel = host_file_text("/proc/sys/kernel/osrelease").trim().to_owned();
    let headers = running_kernel_header_package();
    if headers.is_empty() || !installed.contains(&headers) {
        return Err(format!("The NVIDIA package is installed, but matching kernel headers for {kernel} are missing"));
    }
    let status = host_command("dkms", &["status"]);
    if !status.status.success() {
        return Err("Could not read DKMS status after NVIDIA installation".into());
    }
    let is_installed = |text: &str| {
        text.lines().any(|line| {
            line.trim_start().starts_with("nvidia/")
                && line.contains(&kernel)
                && line.to_ascii_lowercase().contains(": installed")
        })
    };
    let before = output_text(&status);
    if is_installed(&before) {
        return Ok(());
    }
    privileged(&["/usr/bin/dkms", "autoinstall"], None)
        .map_err(|error| format!("NVIDIA DKMS build failed: {error}"))?;
    let after = host_command("dkms", &["status"]);
    if !after.status.success() {
        return Err("DKMS completed but NVIDIA status could not be queried".into());
    }
    let after_text = output_text(&after);
    if !is_installed(&after_text) {
        return Err(format!("NVIDIA DKMS did not reach the installed state for running kernel {kernel}. Check DKMS logs and kernel headers."));
    }
    Ok(())
}

fn validate_nvidia_post_transaction(action: &str) -> Result<(), String> {
    const CONFIG: &str = "/etc/modprobe.d/parch-driver-manager-nvidia.conf";
    const MARKER: &str = "# Managed by Parch Driver Manager";
    let exists = host_command("test", &["-e", CONFIG]).status.success();
    if host_command("test", &["-L", CONFIG]).status.success()
        || (exists && !host_command("test", &["-f", CONFIG]).status.success())
    {
        return Err("The NVIDIA configuration path is not a regular file; it was left untouched. No packages were changed.".into());
    }
    let managed = host_file_text(CONFIG).lines().any(|line| line.trim() == MARKER);
    if action == "install" && exists && !managed {
        return Err("The NVIDIA configuration path already contains unmanaged content; it was left untouched. No packages were changed.".into());
    }
    let needs_initramfs = action == "install" || (action == "remove" && managed);
    if needs_initramfs && !host_command("test", &["-x", "/usr/bin/mkinitcpio"]).status.success() {
        return Err("The NVIDIA profile requires /usr/bin/mkinitcpio for safe initramfs regeneration, but it is unavailable. No packages were changed.".into());
    }
    Ok(())
}

fn nvidia_post_transaction(action: &str) -> Result<(), String> {
    const CONFIG: &str = "/etc/modprobe.d/parch-driver-manager-nvidia.conf";
    const MARKER: &str = "# Managed by Parch Driver Manager";
    let previous = host_file_text(CONFIG);
    let exists = host_command("test", &["-e", CONFIG]).status.success();
    if host_command("test", &["-L", CONFIG]).status.success()
        || (exists && !host_command("test", &["-f", CONFIG]).status.success())
    {
        return Err("The NVIDIA configuration path is not a regular file; it was left untouched".into());
    }
    let managed = previous.lines().any(|line| line.trim() == MARKER);

    if action == "install" {
        if exists && !managed {
            return Err("The NVIDIA configuration path already contains unmanaged content; it was left untouched".into());
        }
        let mut next = previous.clone();
        if !managed {
            next = format!("{MARKER}\n");
        }
        if !next.lines().any(|line| line.trim() == "blacklist nouveau") {
            next.push_str("blacklist nouveau\n");
        }
        if !next.lines().any(|line| line.trim() == "options nouveau modeset=0") {
            next.push_str("options nouveau modeset=0\n");
        }
        privileged(&["/usr/bin/tee", CONFIG], Some(&next))
            .map_err(|error| format!("Could not write the managed Nouveau configuration: {error}"))?;
        if let Err(error) = privileged(&["/usr/bin/mkinitcpio", "-P"], None) {
            let rollback = if previous.is_empty() {
                privileged(&["/usr/bin/rm", "-f", CONFIG], None)
            } else {
                privileged(&["/usr/bin/tee", CONFIG], Some(&previous))
            };
            let rebuild = privileged(&["/usr/bin/mkinitcpio", "-P"], None);
            return Err(format!(
                "NVIDIA packages were changed, but initramfs regeneration failed: {error}. Configuration rollback: {}. Initramfs recovery: {}",
                if rollback.is_ok() { "succeeded" } else { "failed" },
                if rebuild.is_ok() { "succeeded" } else { "failed" }
            ));
        }
        return Ok(());
    }

    if action == "remove" && managed {
        let remaining = previous.lines()
            .filter(|line| {
                let trimmed = line.trim();
                trimmed != MARKER
                    && trimmed != "blacklist nouveau"
                    && trimmed != "options nouveau modeset=0"
            })
            .collect::<Vec<_>>()
            .join("\n");
        let remove_result = if remaining.trim().is_empty() {
            privileged(&["/usr/bin/rm", "-f", CONFIG], None)
        } else {
            privileged(&["/usr/bin/tee", CONFIG], Some(&(remaining.clone() + "\n")))
        };
        remove_result.map_err(|error| format!("Could not remove the managed Nouveau configuration: {error}"))?;
        if let Err(error) = privileged(&["/usr/bin/mkinitcpio", "-P"], None) {
            let rollback = privileged(&["/usr/bin/tee", CONFIG], Some(&previous));
            let rebuild = privileged(&["/usr/bin/mkinitcpio", "-P"], None);
            return Err(format!(
                "NVIDIA packages were removed, but initramfs regeneration failed: {error}. Configuration rollback: {}. Initramfs recovery: {}",
                if rollback.is_ok() { "succeeded" } else { "failed" },
                if rebuild.is_ok() { "succeeded" } else { "failed" }
            ));
        }
    }
    Ok(())
}

const LEGACY_MODULE_BLACKLIST_PATH: &str = "/etc/modprobe.d/parch-dm-blacklist.conf";
const CURRENT_MODULE_BLACKLIST_PATH: &str = "/etc/modprobe.d/parch-driver-manager.conf";

fn module_is_blacklisted(module: &str) -> bool {
    let line = format!("blacklist {module}");
    [LEGACY_MODULE_BLACKLIST_PATH, CURRENT_MODULE_BLACKLIST_PATH]
        .iter()
        .any(|path| host_file_text(path).lines().any(|entry| entry.trim() == line.as_str()))
}

fn rollback_module_blacklist(changes: &[(String, Option<String>)]) -> Result<(), String> {
    let mut failures = Vec::new();
    for (path, previous) in changes.iter().rev() {
        let outcome = match previous {
            Some(content) => privileged(&["/usr/bin/tee", path], Some(content)),
            None => privileged(&["/usr/bin/rm", "-f", path], None),
        };
        if let Err(error) = outcome {
            failures.push(format!("{path}: {error}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

fn set_module_blacklist(module: &str, disable: bool) -> Result<Vec<(String, Option<String>)>, String> {
    let line = format!("blacklist {module}");
    let paths: &[&str] = if disable {
        &[LEGACY_MODULE_BLACKLIST_PATH]
    } else {
        &[LEGACY_MODULE_BLACKLIST_PATH, CURRENT_MODULE_BLACKLIST_PATH]
    };
    let mut changes = Vec::new();

    for path in paths {
        if host_command("test", &["-L", path]).status.success() {
            let rollback = rollback_module_blacklist(&changes);
            return Err(match rollback {
                Ok(()) => format!("The module blacklist path {path} is a symbolic link; it was left untouched. Earlier changes were rolled back."),
                Err(error) => format!("The module blacklist path {path} is a symbolic link; rollback of earlier changes failed: {error}"),
            });
        }
        let exists = host_command("test", &["-e", path]).status.success();
        if exists && !host_command("test", &["-f", path]).status.success() {
            let rollback = rollback_module_blacklist(&changes);
            return Err(match rollback {
                Ok(()) => format!("The module blacklist path {path} is not a regular file; it was left untouched. Earlier changes were rolled back."),
                Err(error) => format!("The module blacklist path {path} is not a regular file; rollback of earlier changes failed: {error}"),
            });
        }
        let previous = if exists {
            let output = host_command("cat", &[path]);
            if !output.status.success() {
                let rollback = rollback_module_blacklist(&changes);
                return Err(match rollback {
                    Ok(()) => format!("Could not safely read module blacklist file {path}; earlier changes were rolled back."),
                    Err(error) => format!("Could not safely read module blacklist file {path}; rollback of earlier changes failed: {error}"),
                });
            }
            String::from_utf8_lossy(&output.stdout).into_owned()
        } else {
            String::new()
        };

        let next = if disable {
            if previous.lines().any(|entry| entry.trim() == line.as_str()) {
                previous.clone()
            } else {
                format!("{}{}{}\n", previous, if previous.is_empty() || previous.ends_with('\n') { "" } else { "\n" }, line)
            }
        } else {
            let lines = previous.lines().filter(|entry| entry.trim() != line.as_str()).collect::<Vec<_>>();
            let mut content = lines.join("\n");
            if !lines.is_empty() && previous.ends_with('\n') {
                content.push('\n');
            }
            content
        };

        if next == previous {
            continue;
        }
        let applied = if next.is_empty() && exists {
            privileged(&["/usr/bin/rm", "-f", path], None)
        } else {
            privileged(&["/usr/bin/tee", path], Some(&next))
        };
        if let Err(error) = applied {
            let rollback = rollback_module_blacklist(&changes);
            return Err(match rollback {
                Ok(()) => format!("Could not update {path}: {error}. Previous blacklist files were restored."),
                Err(rollback_error) => format!("Could not update {path}: {error}. Blacklist rollback failed: {rollback_error}"),
            });
        }
        changes.push(((*path).to_owned(), if exists { Some(previous) } else { None }));
    }
    Ok(changes)
}

fn operate(action: &str, id: usize, token: &str) -> String {
    let plan = match take_pending_plan(token) {
        Ok(plan) if plan.action == action && plan.id == id => plan,
        Ok(_) => return result(false, "The operation plan token does not match this action."),
        Err(error) => return result(false, &error),
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if now.saturating_sub(plan.created_at) > 300 {
        return result(false, "The operation plan expired. Review it again before continuing.");
    }
    let Some(profile) = PROFILES.get(id) else {
        return result(false, "Unknown driver profile");
    };

    let (targets, resolved) = match resolve_package_plan(action, profile) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    if targets != plan.targets || resolved != plan.resolved {
        return result(false, "The package transaction changed after review. Nothing was changed; review the new plan.");
    }

    if action == "install" || action == "remove" {
        let mut args = vec![
            "/usr/bin/pacman",
            if action == "install" { "-S" } else { "-R" },
        ];
        if action == "install" {
            args.push("--needed");
        }
        args.push("--noconfirm");
        args.extend(targets.iter().map(String::as_str));
        let service_states = match snapshot_profile_services(profile, &targets) {
            Ok(states) => states,
            Err(error) => return result(false, &format!("Could not safely inspect related service states; no package changes were made: {error}")),
        };
        if action == "remove" {
            if let Err(error) = stop_profile_services(&service_states) {
                return result(false, &format!("Could not stop profile services before package removal; no packages were removed: {error}"));
            }
        }
        if let Err(error) = privileged(&args, None) {
            if action == "remove" {
                if let Err(restore_error) = restore_profile_services(&service_states) {
                    return result(false, &format!("Package removal failed: {error}. Restoring the previous service states also failed: {restore_error}"));
                }
            }
            return result(false, &error);
        }

        let after = installed_packages();
        if action == "install" && !targets.iter().all(|package| after.contains(package)) {
            return result(false, "pacman returned success, but package verification failed. Check the package manager log.");
        }
        if action == "remove" && targets.iter().any(|package| after.contains(package)) {
            return result(false, "Some selected packages are still installed; removal could not be verified.");
        }

        if action == "install" {
            if let Err(error) = activate_profile_services(profile, &targets) {
                let rollback = restore_profile_services(&service_states);
                return result(false, &match rollback {
                    Ok(()) => format!("Packages were installed and verified, but profile service activation failed: {error}. Previous service states were restored."),
                    Err(rollback_error) => format!("Packages were installed and verified, but profile service activation failed: {error}. Restoring previous service states also failed: {rollback_error}"),
                });
            }
        }
        if action == "install" && profile.name.starts_with("NVIDIA") {
            if let Err(error) = ensure_nvidia_dkms_ready() {
                return result(false, &format!("NVIDIA packages were installed, but the kernel module is not ready: {error}"));
            }
        }
        if profile.name.starts_with("NVIDIA") {
            let another_nvidia_driver_remains = action == "remove"
                && ["nvidia-dkms", "nvidia-open-dkms", "nvidia"].iter().any(|package| after.contains(*package));
            if !another_nvidia_driver_remains {
                if let Err(error) = nvidia_post_transaction(action) {
                    return result(false, &format!("NVIDIA package transaction completed, but its kernel configuration hook failed: {error}"));
                }
            }
        }
        return result(true, if action == "install" {
            "Package transaction completed and installed packages were verified"
        } else {
            "Selected packages were removed and the result was verified"
        });
    }

    if action == "enable" || action == "disable" {
        let loaded = command_text("lsmod", &[]).lines()
            .any(|value| value.split_whitespace().next() == Some(profile.module));
        if action == "disable" && loaded {
            if let Err(error) = privileged(&["/usr/bin/modprobe", "-r", profile.module], None) {
                return result(false, &format!("The module is in use and could not be unloaded; no blacklist was written: {error}"));
            }
        }

        let changes = match set_module_blacklist(profile.module, action == "disable") {
            Ok(changes) => changes,
            Err(error) => {
                if action == "disable" && loaded {
                    return result(false, &match privileged(&["/usr/bin/modprobe", profile.module], None) {
                        Ok(_) => format!("{error}. The previously loaded module was restored."),
                        Err(reload_error) => format!("{error}. Reloading the previously active module also failed: {reload_error}"),
                    });
                }
                return result(false, &error);
            }
        };

        if action == "enable" {
            if let Err(error) = privileged(&["/usr/bin/modprobe", profile.module], None) {
                let rollback = rollback_module_blacklist(&changes);
                return result(false, &match rollback {
                    Ok(()) => format!("Module load failed; previous blacklist files were restored: {error}"),
                    Err(rollback_error) => format!("Module load failed: {error}. Restoring previous blacklist files also failed: {rollback_error}"),
                });
            }
            return result(true, "Kernel module is enabled and loaded; verify device binding after a refresh");
        }
        return result(true, "Kernel module is blacklisted and unloaded; a reboot may be required for all devices to switch drivers");
    }

    result(false, "Unsupported operation")
}

fn profile_service_action(id: usize, action: &str) -> String {
    if action != "enable" && action != "disable" {
        return result(false, "Unsupported service action");
    }
    let Some(profile) = PROFILES.get(id) else {
        return result(false, "Unknown driver profile");
    };
    let installed = installed_packages();
    let package_scope = profile.packages.iter()
        .filter(|package| installed.contains(**package))
        .map(|package| (*package).to_owned())
        .collect::<Vec<_>>();
    let units = profile_service_units(profile, &package_scope);
    if units.is_empty() {
        return result(false, "This driver profile does not manage systemd services");
    }
    let states = match snapshot_profile_services(profile, &package_scope) {
        Ok(states) => states,
        Err(error) => return result(false, &format!("Could not inspect service state: {error}")),
    };
    let operation = if action == "enable" {
        activate_profile_services(profile, &package_scope)
    } else {
        stop_profile_services(&states)
    };
    if let Err(error) = operation {
        let rollback = restore_profile_services(&states);
        return result(false, &match rollback {
            Ok(()) => format!("Service operation failed: {error}. Previous service states were restored."),
            Err(rollback_error) => format!("Service operation failed: {error}. Restoring previous service states also failed: {rollback_error}"),
        });
    }
    let verification = snapshot_profile_services(profile, &package_scope);
    let verified = match verification {
        Ok(current) if action == "enable" => current.iter().all(|state| {
            state.active && (state.unit == "wireplumber.service" || state.enabled)
        }),
        Ok(current) => current.iter().all(|state| !state.active && !state.enabled),
        Err(_) => false,
    };
    if !verified {
        let rollback = restore_profile_services(&states);
        return result(false, &match rollback {
            Ok(()) => "The service manager did not confirm the requested state. Previous service states were restored.".to_owned(),
            Err(error) => format!("The service manager did not confirm the requested state, and rollback failed: {error}"),
        });
    }
    result(true, if action == "enable" {
        "Profile services are active and verified"
    } else {
        "Profile services are stopped and disabled"
    })
}

fn dkms_rebuild_json() -> String {
    let installed = installed_packages();
    if !installed.contains("dkms") {
        return result(false, "DKMS is not installed. Install it from the official repositories first.");
    }
    let kernel = host_file_text("/proc/sys/kernel/osrelease").trim().to_owned();
    let header_package = running_kernel_header_package();
    if header_package.is_empty() {
        return result(false, "Could not identify the matching header package for this kernel. No package was installed.");
    }
    if !installed.contains(&header_package) {
        return result(false, &format!("The matching kernel headers package ({header_package}) is not installed. Install it before rebuilding DKMS modules."));
    }
    let before = host_command("dkms", &["status"]);
    if !before.status.success() {
        return result(false, "Unable to query DKMS status; no rebuild was started.");
    }
    let before_text = output_text(&before);
    if before_text.trim().is_empty() {
        return result(true, "No DKMS modules are registered for rebuilding.");
    }
    if let Err(error) = privileged(&["/usr/bin/dkms", "autoinstall"], None) {
        return result(false, &format!("DKMS rebuild failed: {error}"));
    }
    let after = host_command("dkms", &["status"]);
    if !after.status.success() || output_text(&after).trim().is_empty() {
        return result(false, "DKMS returned success but its post-rebuild status could not be verified.");
    }
    let status_text = output_text(&after);
    let current_kernel_entries = status_text.lines()
        .filter(|line| line.contains(&kernel))
        .collect::<Vec<_>>();
    if current_kernel_entries.is_empty() {
        return result(false, &format!("DKMS completed, but no module status for the running kernel {kernel} was found. Verify the module and kernel headers manually."));
    }
    let incomplete = current_kernel_entries.iter()
        .filter(|line| !line.to_ascii_lowercase().contains(": installed"))
        .copied()
        .collect::<Vec<_>>();
    if !incomplete.is_empty() {
        return result(false, &format!("DKMS rebuild did not produce an installed state for every module on kernel {kernel}:\n{}", incomplete.join("\n")));
    }
    result(true, &format!("DKMS modules rebuilt and verified for kernel {kernel}.\n{}", status_text))
}

fn backup_dir()->PathBuf{std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(||PathBuf::from("/tmp")).join("ParchDriverBackups")}
fn sync_file(path: &Path) -> Result<(), String> {
    let file = OpenOptions::new().write(true).open(path).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let path_text = path.to_str().ok_or_else(|| "Backup path is not valid UTF-8".to_owned())?;
    let output = host_command("sha256sum", &[path_text]);
    if !output.status.success() {
        return Err("sha256sum could not verify the backup files".into());
    }
    String::from_utf8_lossy(&output.stdout).split_whitespace().next()
        .map(str::to_owned)
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| "sha256sum returned an invalid digest".into())
}

fn backup_create() -> String {
    let root = backup_dir();
    if fs::symlink_metadata(&root).map(|metadata| metadata.file_type().is_symlink()).unwrap_or(false) {
        return result(false, "The backup directory must not be a symbolic link");
    }
    if let Err(error) = fs::create_dir_all(&root) {
        return result(false, &error.to_string());
    }
    if let Err(error) = fs::set_permissions(&root, fs::Permissions::from_mode(0o700)) {
        return result(false, &format!("Cannot secure the backup directory permissions: {error}"));
    }
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let stamp = command_text("date", &["+%Y%m%d-%H%M%S"]);
    let stamp = if stamp.is_empty() { current.to_string() } else { stamp };
    let mut final_path = root.join(format!("{BACKUP_PREFIX}{stamp}"));
    let mut suffix = 1;
    while final_path.exists() {
        final_path = root.join(format!("{BACKUP_PREFIX}{stamp}-{suffix}"));
        suffix += 1;
    }
    let temp_path = root.join(format!(".{BACKUP_PREFIX}{stamp}.tmp-{}", std::process::id()));
    if temp_path.exists() {
        if let Err(error) = fs::remove_dir_all(&temp_path) {
            return result(false, &format!("Cannot clean an earlier incomplete backup: {error}"));
        }
    }
    if let Err(error) = fs::create_dir(&temp_path) {
        return result(false, &error.to_string());
    }
    if let Err(error) = fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o700)) {
        let _ = fs::remove_dir_all(&temp_path);
        return result(false, &format!("Cannot secure the temporary backup permissions: {error}"));
    }

    let date = command_text("date", &["+%Y-%m-%d %H:%M:%S"]);
    let date = if date.is_empty() { current.to_string() } else { date };
    let installed = installed_packages();
    let mut driver_packages = Vec::new();
    for profile in PROFILES {
        let complete = profile.packages.iter().all(|package| installed.contains(*package));
        let requires_dkms = profile.packages.iter().any(|package| package.contains("dkms"));
        let headers_ready = !requires_dkms || {
            let headers = running_kernel_header_package();
            !headers.is_empty() && installed.contains(&headers)
        };
        if complete && headers_ready {
            for package in profile.packages {
                if !driver_packages.contains(package) {
                    driver_packages.push(*package);
                }
            }
        }
    }
    driver_packages.sort_unstable();

    let full_inventory = host_command("pacman", &["-Q"]);
    if !full_inventory.status.success() {
        let _ = fs::remove_dir_all(&temp_path);
        return result(false, "Cannot read the complete installed package inventory; backup was not created");
    }

    let raw = get_lspci();
    let hardware = hardware_json_from(&raw);
    let system = system_json_from(&raw, &hardware);
    let gpu = gpu_json_from(&raw, &hardware);
    let architecture = std::env::consts::ARCH;
    let kernel = host_file_text("/proc/sys/kernel/osrelease");
    let os_release = host_file_text("/etc/os-release");
    let os = os_release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=").map(|value| value.trim_matches('"').to_owned())).unwrap_or_else(|| "Unknown".into());

    let files = [
        ("pkglist.txt", format!("{}\n", driver_packages.join("\n"))),
        ("packages-full.txt", String::from_utf8_lossy(&full_inventory.stdout).into_owned()),
        ("modules.txt", command_text("lsmod", &[])),
        ("hardware.json", hardware),
        ("metadata.json", format!(
            "{{\"schema_version\":2,\"date\":{},\"driver_count\":{},\"architecture\":{},\"kernel\":{},\"os\":{},\"system\":{},\"gpu\":{}}}",
            quote(&date), driver_packages.len(), quote(architecture), quote(kernel.trim()), quote(&os), system, gpu
        )),
    ];

    for (name, contents) in &files {
        let path = temp_path.join(name);
        if let Err(error) = fs::write(&path, contents) {
            let _ = fs::remove_dir_all(&temp_path);
            return result(false, &format!("Backup write failed for {name}: {error}"));
        }
        if let Err(error) = fs::set_permissions(&path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_dir_all(&temp_path);
            return result(false, &format!("Cannot secure backup file {name}: {error}"));
        }
        if let Err(error) = sync_file(&path) {
            let _ = fs::remove_dir_all(&temp_path);
            return result(false, &format!("Backup sync failed for {name}: {error}"));
        }
    }

    let mut checksums = String::new();
    for (name, _) in &files {
        match sha256_file(&temp_path.join(name)) {
            Ok(digest) => checksums.push_str(&format!("{digest}  {name}\n")),
            Err(error) => {
                let _ = fs::remove_dir_all(&temp_path);
                return result(false, &error);
            }
        }
    }
    let checksum_path = temp_path.join("SHA256SUMS");
    if let Err(error) = fs::write(&checksum_path, checksums) {
        let _ = fs::remove_dir_all(&temp_path);
        return result(false, &format!("Cannot write backup checksums: {error}"));
    }
    if let Err(error) = fs::set_permissions(&checksum_path, fs::Permissions::from_mode(0o600)) {
        let _ = fs::remove_dir_all(&temp_path);
        return result(false, &format!("Cannot secure backup checksums: {error}"));
    }
    if let Err(error) = sync_file(&checksum_path) {
        let _ = fs::remove_dir_all(&temp_path);
        return result(false, &format!("Cannot sync backup checksums: {error}"));
    }
    if let Ok(directory) = File::open(&temp_path) {
        let _ = directory.sync_all();
    }
    if let Err(error) = fs::rename(&temp_path, &final_path) {
        let _ = fs::remove_dir_all(&temp_path);
        return result(false, &format!("Cannot publish completed backup: {error}"));
    }
    if let Ok(directory) = File::open(&root) {
        let _ = directory.sync_all();
    }
    result(true, &final_path.to_string_lossy())
}
fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending = vec![path.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(directory) else { continue; };
        for entry in entries.flatten() {
            let child = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&child) else { continue; };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            } else if metadata.is_dir() {
                pending.push(child);
            }
        }
    }
    total
}

fn read_backup_listing_file(path: &Path, max_bytes: u64) -> String {
    let Ok(metadata) = fs::symlink_metadata(path) else { return String::new(); };
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > max_bytes {
        return String::new();
    }
    fs::read_to_string(path).unwrap_or_default()
}

fn backup_list()->String{
    let dir=backup_dir();let mut rows=Vec::new();
    let root_metadata=match fs::symlink_metadata(&dir){Ok(value)=>value,Err(_)=>return "[]".into()};
    if !root_metadata.is_dir() || root_metadata.file_type().is_symlink(){return "[]".into();}
    let _=fs::set_permissions(&dir,fs::Permissions::from_mode(0o700));
    if let Ok(items)=fs::read_dir(&dir){for item in items.flatten(){
        let path=item.path();let name=item.file_name().to_string_lossy().to_string();
        let metadata=match fs::symlink_metadata(&path){Ok(value)=>value,Err(_)=>continue};
        if !name.starts_with(BACKUP_PREFIX)||!metadata.is_dir()||metadata.file_type().is_symlink(){continue;}
        let pkgs=read_backup_listing_file(&path.join("pkglist.txt"),4*1024*1024);
        let count=pkgs.lines().filter(|x|!x.trim().is_empty()).count();
        let metadata=read_backup_listing_file(&path.join("metadata.json"),1024*1024);
        let date=metadata.split("\"date\":\"").nth(1).and_then(|v|v.split('"').next()).unwrap_or_else(||name.trim_start_matches(BACKUP_PREFIX));
        rows.push(format!("{{\"name\":{},\"path\":{},\"date\":{},\"package_count\":{},\"size_bytes\":{}}}",quote(&name),quote(&path.to_string_lossy()),quote(date),count,dir_size(&path)));
    }}
    rows.sort();format!("[{}]",rows.into_iter().rev().collect::<Vec<_>>().join(","))
}
fn backup_uses_legacy_format(candidate: &Path) -> Result<bool, String> {
    let manifest = candidate.join("SHA256SUMS");
    match fs::symlink_metadata(&manifest) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err("Backup checksum manifest is not a regular file".into())
        }
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(format!("Cannot inspect backup checksum manifest: {error}")),
    }
}

fn verify_backup(candidate: &Path) -> Result<Vec<String>, String> {
    let legacy = backup_uses_legacy_format(candidate)?;
    let package_path = candidate.join("pkglist.txt");
    let package_metadata = fs::symlink_metadata(&package_path)
        .map_err(|error| format!("Driver package list is missing: {error}"))?;
    if !package_metadata.is_file() || package_metadata.file_type().is_symlink() || package_metadata.len() > 4 * 1024 * 1024 {
        return Err("Backup package list is not a regular file or exceeds the supported size limit".into());
    }

    if legacy {
        // Python 1.x backups contain pkglist.txt, metadata.json, modules.txt and
        // hardware.json, but predate the versioned SHA-256 manifest.
        for optional in ["metadata.json", "modules.txt", "hardware.json"] {
            let path = candidate.join(optional);
            if let Ok(metadata) = fs::symlink_metadata(&path) {
                if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > 32 * 1024 * 1024 {
                    return Err(format!("Legacy backup entry {optional} is not a regular file or exceeds the supported size limit"));
                }
            }
        }
    } else {
        let metadata_path = candidate.join("metadata.json");
        let metadata_file = fs::symlink_metadata(&metadata_path)
            .map_err(|error| format!("Backup metadata is missing: {error}"))?;
        if !metadata_file.is_file() || metadata_file.file_type().is_symlink() || metadata_file.len() > 1024 * 1024 {
            return Err("Backup metadata is not a regular file or exceeds the supported size limit".into());
        }
        let metadata = fs::read_to_string(&metadata_path)
            .map_err(|error| format!("Backup metadata cannot be read: {error}"))?;
        if !metadata.contains("\"schema_version\":2") {
            return Err("Unsupported backup schema version".into());
        }
        let expected_architecture = format!("\"architecture\":{}", quote(std::env::consts::ARCH));
        if !metadata.contains(&expected_architecture) {
            return Err(format!("Backup architecture does not match this system (expected {}).", std::env::consts::ARCH));
        }

        let checksum_path = candidate.join("SHA256SUMS");
        let checksum_metadata = fs::symlink_metadata(&checksum_path)
            .map_err(|error| format!("Backup checksum manifest cannot be read: {error}"))?;
        if checksum_metadata.len() > 1024 * 1024 {
            return Err("Backup checksum manifest exceeds the supported size limit".into());
        }
        let checksum_data = fs::read_to_string(&checksum_path)
            .map_err(|error| format!("Backup checksum manifest cannot be read: {error}"))?;
        let allowed = ["pkglist.txt", "packages-full.txt", "modules.txt", "hardware.json", "metadata.json"];
        let mut verified = HashSet::new();
        for line in checksum_data.lines() {
            let Some((expected, name)) = line.split_once("  ") else {
                return Err("Backup checksum manifest has an invalid entry".into());
            };
            if !allowed.contains(&name) || expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("Backup checksum manifest contains an unsupported entry".into());
            }
            let file_path = candidate.join(name);
            let file_metadata = fs::symlink_metadata(&file_path)
                .map_err(|error| format!("Backup file {name} is unavailable: {error}"))?;
            if !file_metadata.is_file() || file_metadata.file_type().is_symlink() || file_metadata.len() > 32 * 1024 * 1024 {
                return Err(format!("Backup entry {name} is not a regular file or exceeds the supported size limit"));
            }
            let actual = sha256_file(&file_path)?;
            if actual != expected {
                return Err(format!("Backup integrity check failed for {name}; restore was cancelled"));
            }
            verified.insert(name.to_owned());
        }
        if allowed.iter().any(|name| !verified.contains(*name)) {
            return Err("Backup is incomplete; one or more required files are not checksummed".into());
        }
    }

    let data = fs::read_to_string(&package_path)
        .map_err(|error| format!("Driver package list cannot be read: {error}"))?;
    let mut seen = HashSet::new();
    let mut packages = Vec::new();
    for name in data.lines().map(str::trim).filter(|name| !name.is_empty()) {
        if !valid_package_name(name) {
            return Err("Backup contains an invalid package name".into());
        }
        if seen.insert(name.to_owned()) {
            packages.push(name.to_owned());
        }
        if packages.len() > 4096 {
            return Err("Backup package list exceeds the supported safety limit".into());
        }
    }

    let installed = installed_packages();
    for package in &packages {
        if installed.contains(package) {
            continue;
        }
        let info = host_command("pacman", &["-Si", package]);
        if !info.status.success() {
            return Err(format!("Package {package} is unavailable in the configured repositories; no packages were restored"));
        }
    }
    Ok(packages)
}

fn backup_candidate_path(path: &str) -> Result<PathBuf, String> {
    let root_path = backup_dir();
    let root_metadata = fs::symlink_metadata(&root_path)
        .map_err(|error| format!("Backup directory is unavailable: {error}"))?;
    if !root_metadata.is_dir() || root_metadata.file_type().is_symlink() {
        return Err("The backup root must be a real directory, not a symbolic link".into());
    }
    let supplied_path = Path::new(path);
    let supplied_metadata = fs::symlink_metadata(supplied_path)
        .map_err(|error| format!("Backup path is unavailable: {error}"))?;
    if supplied_metadata.file_type().is_symlink() {
        return Err("Symbolic links cannot be used as backup snapshots".into());
    }
    let root = root_path.canonicalize()
        .map_err(|error| format!("Backup directory is unavailable: {error}"))?;
    let candidate = supplied_path.canonicalize()
        .map_err(|error| format!("Backup path is unavailable: {error}"))?;
    if !candidate.starts_with(&root)
        || candidate.parent() != Some(root.as_path())
        || !candidate.file_name().map(|name| name.to_string_lossy().starts_with(BACKUP_PREFIX)).unwrap_or(false)
        || !candidate.is_dir()
    {
        return Err("Invalid backup path".into());
    }
    Ok(candidate)
}

fn resolve_backup_packages(packages: &[String]) -> Result<Vec<String>, String> {
    if packages.is_empty() {
        return Ok(Vec::new());
    }
    let installed = installed_packages();
    if packages.iter().all(|package| installed.contains(package)) {
        return Ok(Vec::new());
    }
    ensure_no_pending_system_upgrade()?;
    let mut args = vec!["-Sp", "--needed", "--print-format", "%n"];
    args.extend(packages.iter().map(String::as_str));
    let output = host_command("pacman", &args);
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if detail.is_empty() {
            "pacman could not resolve the backup restore transaction".into()
        } else {
            detail
        });
    }
    let mut resolved = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|name| valid_package_name(name))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    resolved.sort();
    resolved.dedup();
    if resolved.is_empty() {
        return Err("The package manager returned an empty backup restore plan although some backup packages are missing".into());
    }
    let conflicts = installed_package_conflicts(&resolved, &installed)?;
    if !conflicts.is_empty() {
        return Err(format!("Backup restore would conflict with already installed package(s): {}. Resolve these conflicts manually, then review the backup again. No packages were changed.", conflicts.join(", ")));
    }
    ensure_package_space(&resolved)?;
    Ok(resolved)
}

fn backup_restore_plan(path: &str) -> String {
    let candidate = match backup_candidate_path(path) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    let packages = match verify_backup(&candidate) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    let legacy = match backup_uses_legacy_format(&candidate) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    if packages.is_empty() {
        return result(false, "This backup contains no recognized driver packages to restore");
    }
    let resolved = match resolve_backup_packages(&packages) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut hasher = DefaultHasher::new();
    "backup-restore".hash(&mut hasher);
    candidate.hash(&mut hasher);
    packages.hash(&mut hasher);
    resolved.hash(&mut hasher);
    current.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    next_plan_nonce().hash(&mut hasher);
    let token = format!("{:016x}", hasher.finish());
    let plan = PendingPlan {
        action: "backup-restore".into(),
        id: 0,
        targets: packages,
        resolved: resolved.clone(),
        context: format!("{}|legacy={legacy}", candidate.to_string_lossy()),
        token: token.clone(),
        created_at: current,
    };
    if let Err(error) = store_pending_plan(plan) {
        return result(false, &error);
    }
    format!(
        "{{\"ok\":true,\"token\":{},\"legacy\":{},\"message\":{},\"packages\":[{}]}}",
        quote(&token),
        legacy,
        quote(if legacy {
            "Legacy Python backup: package names and repository availability were validated, but no original checksum manifest exists."
        } else {
            "The following packages and dependencies will be installed after review"
        }),
        resolved.iter().map(|name| quote(name)).collect::<Vec<_>>().join(",")
    )
}

fn backup_restore_commit(path: &str, token: &str) -> String {
    let plan = match take_pending_plan(token) {
        Ok(plan) if plan.action == "backup-restore" && plan.id == 0 => plan,
        Ok(_) => return result(false, "The backup restore token does not match this transaction"),
        Err(error) => return result(false, &error),
    };
    let current = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    if current.saturating_sub(plan.created_at) > 300 {
        return result(false, "The backup restore plan expired. Review it again before continuing");
    }
    let candidate = match backup_candidate_path(path) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    let legacy = match backup_uses_legacy_format(&candidate) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    let expected_context = format!("{}|legacy={legacy}", candidate.to_string_lossy());
    if expected_context != plan.context {
        return result(false, "The selected backup changed after review. Nothing was changed");
    }
    let packages = match verify_backup(&candidate) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    let resolved = match resolve_backup_packages(&packages) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };
    if packages != plan.targets || resolved != plan.resolved {
        return result(false, "The backup restore transaction changed after review. Nothing was changed; review the new plan");
    }
    let installed_before = installed_packages();
    if packages.iter().all(|package| installed_before.contains(package)) {
        return result(true, "All driver packages from this backup are already installed; no changes were needed");
    }
    let mut args = vec!["/usr/bin/pacman", "-S", "--needed", "--noconfirm"];
    args.extend(packages.iter().map(String::as_str));
    if let Err(error) = privileged(&args, None) {
        return result(false, &error);
    }
    let installed = installed_packages();
    if !packages.iter().all(|package| installed.contains(package)) {
        return result(false, "Package manager returned success, but restored packages could not all be verified");
    }
    let metadata = fs::read_to_string(candidate.join("metadata.json")).unwrap_or_default();
    let kernel = host_file_text("/proc/sys/kernel/osrelease");
    let kernel_matches = metadata.contains(&format!("\"kernel\":{}", quote(kernel.trim())))
        || metadata.contains(&format!("\"version\":{}", quote(kernel.trim())));
    if !kernel_matches {
        return result(true, if legacy {
            "Legacy Python backup restored and verified. Its original checksums and kernel version could not be verified; rebuild DKMS modules and verify the initramfs before rebooting."
        } else {
            "Driver packages restored and verified. The kernel differs from the backup; rebuild DKMS modules and verify the initramfs before rebooting"
        });
    }
    result(true, if legacy {
        "Legacy Python backup package list restored and verified. The original backup had no checksum manifest."
    } else {
        "Driver packages restored and verified"
    })
}

fn backup_action(action: &str, path: &str) -> String {
    let candidate = match backup_candidate_path(path) {
        Ok(value) => value,
        Err(error) => return result(false, &error),
    };

    if action == "delete" {
        return match fs::remove_dir_all(&candidate) {
            Ok(_) => result(true, "Backup deleted"),
            Err(error) => result(false, &error.to_string()),
        };
    }

    if action == "restore" {
        return result(false, "Restore requires a reviewed transaction plan; use the backup restore preview");
    }

    result(false, "Unsupported backup action")
}

fn c_string(s:String)->*mut c_char{CString::new(s.replace('\0',"")).map(CString::into_raw).unwrap_or(ptr::null_mut())}
unsafe fn arg<'a>(p:*const c_char)->&'a str{if p.is_null(){""}else{CStr::from_ptr(p).to_str().unwrap_or("")}}
#[no_mangle] pub extern "C" fn pdm_free_string(p:*mut c_char){if !p.is_null(){unsafe{drop(CString::from_raw(p));}}}
#[no_mangle] pub extern "C" fn pdm_snapshot_json()->*mut c_char{c_string(snapshot())}
#[no_mangle] pub unsafe extern "C" fn pdm_device_details_json(modalias:*const c_char)->*mut c_char{c_string(device_details_json(arg(modalias)))}
#[no_mangle] pub extern "C" fn pdm_database_update_json(force:u8)->*mut c_char{c_string(database::refresh_json(force!=0))}
fn file_database_sync_json() -> String {
    match privileged(&["/usr/bin/pacman", "-Fy", "--noconfirm"], None) {
        Ok(_) => result(true, "Pacman file databases were synchronized. Firmware package lookups can now search repository file indexes."),
        Err(error) => result(false, &format!("Pacman file database synchronization failed: {error}")),
    }
}

#[no_mangle] pub extern "C" fn pdm_file_database_sync_json()->*mut c_char{c_string(file_database_sync_json())}
#[no_mangle] pub extern "C" fn pdm_database_status_json()->*mut c_char{c_string(database::status_json())}
#[no_mangle] pub unsafe extern "C" fn pdm_profiles_json(category:*const c_char)->*mut c_char{c_string(profiles_json(arg(category)))}
#[no_mangle] pub unsafe extern "C" fn pdm_operation_plan_json(action:*const c_char,id:u32)->*mut c_char{c_string(operation_plan(arg(action),id as usize))}
#[no_mangle] pub unsafe extern "C" fn pdm_package_plan_json(package:*const c_char)->*mut c_char{c_string(package_plan(arg(package)))}
#[no_mangle] pub unsafe extern "C" fn pdm_package_commit_json(package:*const c_char,token:*const c_char)->*mut c_char{c_string(package_commit(arg(package),arg(token)))}
#[no_mangle] pub unsafe extern "C" fn pdm_profile_service_action_json(id:usize,action:*const c_char)->*mut c_char{c_string(profile_service_action(id,arg(action)))}
#[no_mangle] pub extern "C" fn pdm_dkms_rebuild_json()->*mut c_char{c_string(dkms_rebuild_json())}
#[no_mangle] pub unsafe extern "C" fn pdm_operation_commit_json(action:*const c_char,id:u32,token:*const c_char)->*mut c_char{c_string(operate(arg(action),id as usize,arg(token)))}
#[no_mangle] pub extern "C" fn pdm_backup_create_json()->*mut c_char{c_string(backup_create())}
#[no_mangle] pub extern "C" fn pdm_backup_list_json()->*mut c_char{c_string(backup_list())}
#[no_mangle] pub unsafe extern "C" fn pdm_backup_action_json(action:*const c_char,path:*const c_char)->*mut c_char{c_string(backup_action(arg(action),arg(path)))}
#[no_mangle] pub unsafe extern "C" fn pdm_backup_plan_json(path:*const c_char)->*mut c_char{c_string(backup_restore_plan(arg(path)))}
#[no_mangle] pub unsafe extern "C" fn pdm_backup_restore_commit_json(path:*const c_char,token:*const c_char)->*mut c_char{c_string(backup_restore_commit(arg(path),arg(token)))}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_profile_has_a_supported_category_and_packages() {
        for p in PROFILES {
            assert!(matches!(p.category, "GPU" | "Network" | "Audio" | "Bluetooth"));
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
        assert_eq!(quote("x\\y\r\tz"), "\"x\\\\y\\r\\tz\"");
    }

    #[test]
    fn package_names_reject_shell_metacharacters_and_whitespace() {
        for valid in ["mesa", "nvidia-utils", "lib32-vulkan-intel", "foo_bar", "pkg.name", "pkg+variant"] {
            assert!(valid_package_name(valid), "expected valid package name: {valid}");
        }
        for invalid in ["", "../pkg", "pkg;rm", "pkg name", "$(id)", "pkg/name", "pkg\\name"] {
            assert!(!valid_package_name(invalid), "expected invalid package name: {invalid}");
        }
    }

    #[test]
    fn service_mapping_contains_only_services_for_declared_packages() {
        let network = &PROFILES.iter().find(|p| p.name == "NetworkManager").unwrap();
        let units = profile_service_units(network, &["networkmanager".to_owned()]);
        assert_eq!(units, vec![("NetworkManager.service", false)]);
        let audio = &PROFILES.iter().find(|p| p.name == "PipeWire Audio").unwrap();
        let units = profile_service_units(audio, &["pipewire".to_owned(), "wireplumber".to_owned()]);
        assert_eq!(units, vec![("pipewire.socket", true), ("wireplumber.service", true)]);
    }

    #[test]
    fn profile_operation_rejects_unknown_profile_without_system_changes() {
        let response = operation_plan("install", usize::MAX);
        assert!(response.starts_with("{"));
        assert!(response.find("Unknown driver profile").is_some());
    }

    #[test]
    fn profile_operation_rejects_unknown_action_without_system_changes() {
        let response = operation_plan("upgrade-everything", 0);
        assert!(response.starts_with("{"));
        assert!(response.find("Unsupported operation").is_some());
    }

    #[test]
    fn module_operations_are_rejected_for_userspace_only_profiles() {
        let index = PROFILES.iter().position(|p| p.name == "NetworkManager").unwrap();
        let response = operation_plan("enable", index);
        assert!(response.starts_with("{"));
        assert!(response.find("This profile has no kernel module").is_some());
    }

    #[test]
    fn pacman_size_parser_handles_binary_and_decimal_units() {
        assert_eq!(parse_pacman_size("1.5 MiB").unwrap(), 1_572_864);
        assert_eq!(parse_pacman_size("500 KB").unwrap(), 500_000);
        assert_eq!(parse_pacman_size("2 GiB").unwrap(), 2_147_483_648);
        assert!(parse_pacman_size("10 widgets").is_err());
    }

    #[test]
    fn modalias_validation_rejects_paths_and_control_characters() {
        assert!(valid_modalias("pci:v00008086d000015F3sv00001028sd000009A1"));
        assert!(!valid_modalias(""));
        assert!(!valid_modalias("../etc/passwd"));
        assert!(!valid_modalias("pci:value\n"));
        assert!(!valid_modalias(&"x".repeat(513)));
    }

    #[test]
    fn firmware_path_validation_rejects_traversal_before_filesystem_lookup() {
        assert!(firmware_file_path("").is_empty());
        assert!(firmware_file_path("/etc/passwd").is_empty());
        assert!(firmware_file_path("../outside.bin").is_empty());
        assert!(firmware_file_path("subdir/../outside.bin").is_empty());
    }

    #[test]
    fn gpu_detection_handles_multiple_vendors_and_models() {
        let raw = "00:02.0 VGA compatible controller: Intel Corporation UHD Graphics [8086:9a49]\n01:00.0 3D controller: NVIDIA Corporation RTX [10de:28a0]\n";
        let gpu = gpu_json_from(raw, "[]");
        assert!(gpu.contains("\\"Intel\\""));
        assert!(gpu.contains("\\"NVIDIA\\""));
        assert!(gpu.contains("UHD Graphics"));
        assert!(gpu.contains("RTX"));
        assert!(gpu.contains("\\"vendors\\":["));
    }

    #[test]
    fn pci_vendor_detection_requires_a_graphics_device_class() {
        assert!(lspci_gpu_vendor_present("01:00.0 VGA compatible controller: NVIDIA [10de:1234]", "10de", "nvidia"));
        assert!(!lspci_gpu_vendor_present("01:00.0 Ethernet controller: NVIDIA [10de:1234]", "10de", "nvidia"));
    }

    #[test]
    fn backup_listing_ignores_symlinks_and_oversized_files() {
        use std::{env, fs::File, io::Write as _, os::unix::fs::symlink};
        let root = env::temp_dir().join(format!("pdm-backup-test-{}-{}", std::process::id(), next_plan_nonce()));
        fs::create_dir_all(&root).unwrap();
        let regular = root.join("regular.txt");
        fs::write(&regular, "ok").unwrap();
        let link = root.join("link.txt");
        symlink(&regular, &link).unwrap();
        let large = root.join("large.txt");
        let mut file = File::create(&large).unwrap();
        file.write_all(&vec![b'x'; 32]).unwrap();
        assert_eq!(read_backup_listing_file(&regular, 8), "ok");
        assert_eq!(read_backup_listing_file(&regular, 1), "");
        assert_eq!(read_backup_listing_file(&link, 1024), "");
        assert_eq!(read_backup_listing_file(&large, 16), "");
        fs::remove_dir_all(root).unwrap();
    }
}
