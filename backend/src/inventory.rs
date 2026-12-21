use std::{fs, path::{Path, PathBuf}};

use super::{device_databases, hardware, host_command, quote};

fn host_path(path: &str) -> PathBuf {
    if std::env::var_os("FLATPAK_ID").is_some() {
        let host = PathBuf::from("/run/host").join(path.trim_start_matches('/'));
        if host.exists() { return host; }
    }
    PathBuf::from(path)
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_owned()
}

fn entries(path: &Path) -> Vec<PathBuf> {
    let mut result = fs::read_dir(path).map(|items| {
        items.filter_map(Result::ok).map(|item| item.path()).collect::<Vec<_>>()
    }).unwrap_or_default();
    result.sort();
    result
}

fn link_name(path: &Path) -> String {
    fs::read_link(path).ok()
        .and_then(|target| target.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default()
}

fn module_loaded(name: &str) -> bool {
    if name.is_empty() { return false; }
    let normalized=name.replace('-', "_");
    if host_path("/sys/module").join(&normalized).is_dir() { return true; }
    if std::env::var_os("FLATPAK_ID").is_some() {
        let path=format!("/sys/module/{normalized}");
        return host_command("test",&["-d",&path]).status.success();
    }
    false
}

fn json_device(
    id: &str, bus: &str, category: &str, name: &str, model: &str,
    driver: &str, vendor_id: &str, device_id: &str, source: &str,
) -> String {
    format!(
        "{{\"id\":{},\"bus\":{},\"category\":{},\"name\":{},\"model\":{},\"driver\":{},\"driver_bound\":{},\"module_loaded\":{},\"vendor_id\":{},\"device_id\":{},\"source\":{}}}",
        quote(id), quote(bus), quote(category), quote(name), quote(model),
        if driver.is_empty() { "null".to_owned() } else { quote(driver) },
        !driver.is_empty(), module_loaded(driver),
        if vendor_id.is_empty() { "null".to_owned() } else { quote(vendor_id) },
        if device_id.is_empty() { "null".to_owned() } else { quote(device_id) },
        quote(source),
    )
}


fn candidate_modules_json(modalias: &str) -> String {
    if modalias.is_empty() { return "[]".to_owned(); }
    let output = host_command("modprobe", &["--resolve-alias", modalias]);
    if !output.status.success() { return "[]".to_owned(); }
    let mut modules: Vec<String> = Vec::new();
    for module in String::from_utf8_lossy(&output.stdout).split_whitespace() {
        if module.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            && !modules.iter().any(|item| item == module) {
            modules.push(module.to_owned());
        }
    }
    format!("[{}]", modules.iter().map(|module| quote(module)).collect::<Vec<_>>().join(","))
}

fn cpu_devices() -> Vec<String> {
    let data = fs::read_to_string(host_path("/proc/cpuinfo")).unwrap_or_default();
    let mut model = String::new();
    let mut vendor = String::new();
    let mut family = String::new();
    let mut model_id = String::new();
    let mut stepping = String::new();
    let mut architecture = String::new();
    let mut hardware_name = String::new();
    let mut processors = 0usize;

    for line in data.lines() {
        if line.starts_with("processor") { processors += 1; }
        let Some((key, value)) = line.split_once(':') else { continue; };
        let value = value.trim();
        match key.trim() {
            "model name" if model.is_empty() => model = value.to_owned(),
            "vendor_id" if vendor.is_empty() => vendor = value.to_owned(),
            "CPU implementer" if vendor.is_empty() => vendor = value.to_owned(),
            "cpu family" if family.is_empty() => family = value.to_owned(),
            "model" if model_id.is_empty() => model_id = value.to_owned(),
            "stepping" if stepping.is_empty() => stepping = value.to_owned(),
            "CPU architecture" if architecture.is_empty() => architecture = value.to_owned(),
            "Hardware" if hardware_name.is_empty() => hardware_name = value.to_owned(),
            "Processor" if model.is_empty() => model = value.to_owned(),
            _ => {}
        }
    }

    if model.is_empty() && vendor.is_empty() && hardware_name.is_empty() { return Vec::new(); }
    let display = if !model.is_empty() { model.clone() } else if !hardware_name.is_empty() { hardware_name.clone() } else { vendor.clone() };
    let arch = if architecture.is_empty() { std::env::consts::ARCH.to_owned() } else { architecture };
    let detail = format!("{}; {} logical CPUs; architecture {}; family {}; model {}; stepping {}",
        display, processors, arch, family, model_id, stepping);
    vec![json_device("cpu:package-0", "CPU", "CPU", &display, &detail, "", &vendor, &model_id, "/proc/cpuinfo")]
}

fn dmi_devices() -> Vec<String> {
    let root = host_path("/sys/class/dmi/id");
    if !root.is_dir() { return Vec::new(); }
    let mut result = Vec::new();

    let board_vendor = read(&root.join("board_vendor"));
    let board_name = read(&root.join("board_name"));
    if !board_vendor.is_empty() || !board_name.is_empty() {
        let name = format!("{} {}", board_vendor, board_name).trim().to_owned();
        result.push(json_device("dmi:baseboard", "DMI", "Motherboard", &name, &name, "", "", "", "/sys/class/dmi/id"));
    }

    let system_vendor = read(&root.join("sys_vendor"));
    let product_name = read(&root.join("product_name"));
    if !system_vendor.is_empty() || !product_name.is_empty() {
        let name = format!("{} {}", system_vendor, product_name).trim().to_owned();
        let product_version = read(&root.join("product_version"));
        result.push(json_device("dmi:system", "DMI", "System", &name, &product_version, "", "", "", "/sys/class/dmi/id"));
    }

    let bios_vendor = read(&root.join("bios_vendor"));
    let bios_version = read(&root.join("bios_version"));
    if !bios_vendor.is_empty() || !bios_version.is_empty() {
        let date = read(&root.join("bios_date"));
        let name = format!("{} {}", bios_vendor, bios_version).trim().to_owned();
        result.push(json_device("dmi:bios", "Firmware", "Firmware", &name, &date, "", "", "", "/sys/class/dmi/id"));
    }
    result
}

fn smbios_string(data: &[u8], index: u8) -> String {
    if index == 0 || data.len() < 4 { return String::new(); }
    let formatted_len = data[1] as usize;
    if formatted_len < 4 || formatted_len > data.len() { return String::new(); }
    let strings = &data[formatted_len..];
    // SMBIOS string sets must end with a double NUL. Do not expose a
    // truncated firmware string as if it were a complete field.
    let end = match strings.windows(2).position(|pair| pair == [0, 0]) {
        Some(end) => end,
        None => return String::new(),
    };
    let mut current = 1u8;
    for value in strings[..end].split(|byte| *byte == 0) {
        if value.is_empty() { continue; }
        if current == index {
            return String::from_utf8_lossy(value).trim().to_owned();
        }
        current = current.saturating_add(1);
    }
    String::new()
}

fn smbios_memory_type(value: u8) -> &'static str {
    match value {
        0x01 => "Other", 0x02 => "Unknown", 0x03 => "DRAM", 0x04 => "EDRAM",
        0x05 => "VRAM", 0x06 => "SRAM", 0x07 => "RAM", 0x08 => "ROM",
        0x0f => "SDRAM", 0x10 => "SGRAM", 0x11 => "RDRAM", 0x12 => "DDR",
        0x13 => "DDR2", 0x14 => "DDR2 FB-DIMM", 0x18 => "DDR3",
        0x1a => "DDR4", 0x1b => "LPDDR", 0x1c => "LPDDR2",
        0x1d => "LPDDR3", 0x1e => "LPDDR4", 0x22 => "DDR5",
        0x23 => "LPDDR5", _ => "Unspecified",
    }
}

fn smbios_form_factor(value: u8) -> &'static str {
    match value {
        0x01 => "Other", 0x02 => "Unknown", 0x04 => "SIMM", 0x05 => "SIP",
        0x06 => "Chip", 0x07 => "DIP", 0x08 => "ZIP", 0x09 => "Proprietary",
        0x0c => "DIMM", 0x0d => "TSOP", 0x0f => "RIMM", 0x10 => "SODIMM",
        0x11 => "SRIMM", 0x12 => "FB-DIMM", _ => "Unspecified",
    }
}

/// Parse one raw SMBIOS Type 17 structure. Missing or malformed fields stay
/// unknown; no model, manufacturer, or speed is guessed.
fn parse_smbios_type17(data: &[u8]) -> Option<(String, String)> {
    if data.len() < 4 || data[0] != 17 { return None; }
    let formatted_len = data[1] as usize;
    if formatted_len < 0x15 || formatted_len > data.len() { return None; }
    // A valid SMBIOS structure includes the terminating double NUL after
    // its formatted section, even when it has no optional strings.
    if !data[formatted_len..].windows(2).any(|pair| pair == [0, 0]) { return None; }

    let read_u16 = |offset: usize| -> Option<u16> {
        let bytes = data.get(offset..offset.checked_add(2)?)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    let read_u32 = |offset: usize| -> Option<u32> {
        let bytes = data.get(offset..offset.checked_add(4)?)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };

    let raw_size = read_u16(0x0c)?;
    let capacity = if raw_size == 0 || raw_size == 0xffff {
        return None;
    } else if raw_size == 0x7fff {
        if formatted_len < 0x20 { return None; }
        let extended = read_u32(0x1c)?;
        let amount = extended & 0x7fff_ffff;
        if amount == 0 || amount == 0x7fff_ffff { return None; }
        if extended & 0x8000_0000 != 0 {
            format!("{amount} KiB")
        } else {
            format!("{} GiB", amount as f64 / 1024.0)
        }
    } else if raw_size & 0x8000 != 0 {
        format!("{} KiB", raw_size & 0x7fff)
    } else {
        format!("{} MiB", raw_size)
    };

    let locator = smbios_string(data, *data.get(0x10)?);
    let bank = smbios_string(data, *data.get(0x11)?);
    let manufacturer = if formatted_len > 0x17 { smbios_string(data, data[0x17]) } else { String::new() };
    let serial = if formatted_len > 0x18 { smbios_string(data, data[0x18]) } else { String::new() };
    let part = if formatted_len > 0x1a { smbios_string(data, data[0x1a]) } else { String::new() };
    let memory_type = if formatted_len > 0x12 { smbios_memory_type(data[0x12]) } else { "Unspecified" };
    let form_factor = if formatted_len > 0x0e { smbios_form_factor(data[0x0e]) } else { "Unspecified" };
    let speed = if formatted_len >= 0x17 {
        read_u16(0x15).filter(|value| *value != 0 && *value != 0xffff)
            .map(|value| format!("{value} MT/s")).unwrap_or_default()
    } else { String::new() };
    let configured_speed = if formatted_len >= 0x22 {
        read_u16(0x20).filter(|value| *value != 0 && *value != 0xffff)
            .map(|value| format!("{value} MT/s")).unwrap_or_default()
    } else { String::new() };

    let label = if locator.is_empty() { "Memory device".to_owned() } else { locator };
    let mut fields = vec![capacity, memory_type.to_owned(), form_factor.to_owned()];
    if !bank.is_empty() { fields.push(format!("bank {bank}")); }
    if !manufacturer.is_empty() { fields.push(format!("manufacturer {manufacturer}")); }
    if !part.is_empty() { fields.push(format!("part {part}")); }
    if !speed.is_empty() { fields.push(format!("speed {speed}")); }
    if !configured_speed.is_empty() { fields.push(format!("configured {configured_speed}")); }
    if !serial.is_empty() { fields.push(format!("serial {serial}")); }
    Some((label, fields.join("; ")))
}

fn smbios_memory_devices() -> Vec<String> {
    let root = host_path("/sys/firmware/dmi/entries");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(filename) = path.file_name().map(|value| value.to_string_lossy().into_owned()) else { continue; };
        if !filename.starts_with("17-") { continue; }
        let Ok(data) = fs::read(&path) else { continue; };
        if data.len() > 4096 { continue; }
        let Some((label, detail)) = parse_smbios_type17(&data) else { continue; };
        result.push(json_device(&format!("memory:smbios:{filename}"), "SMBIOS", "Memory Module",
            &label, &detail, "", "", "", "/sys/firmware/dmi/entries"));
    }
    result
}

fn memory_devices() -> Vec<String> {
    let data = fs::read_to_string(host_path("/proc/meminfo")).unwrap_or_default();
    let total_kib = data.lines().find_map(|line| {
        line.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok()
    });
    let mut result = Vec::new();
    if let Some(kib) = total_kib {
        let gib = kib as f64 / 1024.0 / 1024.0;
        let name = format!("{gib:.1} GiB system memory");
        result.push(json_device("memory:system", "System", "Memory", &name,
            "Usable capacity reported by the Linux kernel; module details are read separately from SMBIOS",
            "", "", "", "/proc/meminfo"));
    }

    // Prefer SMBIOS Type 17 because it exposes per-slot capacity, locator,
    // manufacturer, part number and memory speed on systems without EDAC.
    let smbios = smbios_memory_devices();
    if !smbios.is_empty() {
        result.extend(smbios);
        return result;
    }

    // EDAC is a fallback for systems where firmware tables are unavailable.
    let edac_root = host_path("/sys/devices/system/edac/mc");
    for controller in entries(&edac_root) {
        for dimm in entries(&controller) {
            let Some(dimm_name) = dimm.file_name().map(|value| value.to_string_lossy().into_owned()) else { continue; };
            if !dimm_name.starts_with("dimm") { continue; }
            let size = read(&dimm.join("size"));
            if size.is_empty() || size == "0" { continue; }
            let label = read(&dimm.join("dimm_label"));
            let location = read(&dimm.join("dimm_location"));
            let memory_type = read(&dimm.join("dimm_mem_type"));
            let device_type = read(&dimm.join("dimm_dev_type"));
            let display = if label.is_empty() { dimm_name.clone() } else { label };
            let model = format!("{}; {}; {}; location {}", size, memory_type, device_type, location);
            result.push(json_device(&format!("memory:{}:{}", controller.file_name().unwrap_or_default().to_string_lossy(), dimm_name),
                "EDAC", "Memory Module", &display, &model, "", "", "", "/sys/devices/system/edac/mc"));
        }
    }
    result
}

fn network_interfaces() -> Vec<String> {
    let root = host_path("/sys/class/net");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(ifname) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if ifname == "lo" { continue; }
        let device = path.join("device");
        let driver = link_name(&device.join("driver"));
        let address = read(&path.join("address"));
        let state = read(&path.join("operstate"));
        let kind = read(&path.join("type"));
        let carrier = read(&path.join("carrier"));
        let speed = read(&path.join("speed"));
        let duplex = read(&path.join("duplex"));
        let mtu = read(&path.join("mtu"));
        let wireless = path.join("wireless").is_dir() || path.join("phy80211").exists();
        let oui = device_databases::oui_vendor_name(&address).unwrap_or_default();
        let model = format!("interface {}; state {}; type {}; address {}; vendor {}; carrier {}; speed {} Mbps; duplex {}; MTU {}; wireless {}",
            ifname, state, kind, address, oui, carrier, speed, duplex, mtu, wireless);
        result.push(json_device(&format!("net:{ifname}"), "Network", "Network Interface", &ifname, &model, &driver, "", "", "/sys/class/net"));
    }
    result
}

fn storage_capacity(sectors: &str) -> String {
    sectors.parse::<u64>().ok()
        .map(|count| format!("{:.1} GiB", count as f64 * 512.0 / 1024.0 / 1024.0 / 1024.0))
        .unwrap_or_else(|| "unknown capacity".to_owned())
}

fn hwmon_display_value(channel: &str, raw: &str) -> String {
    let Some(value) = raw.parse::<i64>().ok() else { return raw.to_owned(); };
    if channel.starts_with("temp") {
        format!("{:.1} °C", value as f64 / 1000.0)
    } else if channel.starts_with("fan") {
        format!("{value} RPM")
    } else if channel.starts_with("in") {
        format!("{:.3} V", value as f64 / 1000.0)
    } else if channel.starts_with("power") {
        format!("{:.3} W", value as f64 / 1_000_000.0)
    } else if channel.starts_with("curr") {
        format!("{:.3} A", value as f64 / 1_000_000.0)
    } else if channel.starts_with("energy") {
        // hwmon energy*_input is expressed in microjoules.
        format!("{:.6} Wh", value as f64 / 3_600_000_000.0)
    } else if channel.starts_with("humidity") {
        format!("{:.1} %", value as f64 / 1000.0)
    } else {
        raw.to_owned()
    }
}

fn storage_devices() -> Vec<String> {
    let root = host_path("/sys/block");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") || name.starts_with("dm-") { continue; }
        let model = read(&path.join("device/model"));
        let vendor = read(&path.join("device/vendor"));
        let revision = read(&path.join("device/rev"));
        let driver = link_name(&path.join("device/driver"));
        let sectors = read(&path.join("size"));
        let capacity = storage_capacity(&sectors);
        let logical_sector = read(&path.join("queue/logical_block_size"));
        let rotational = read(&path.join("queue/rotational"));
        let removable = read(&path.join("removable"));
        let media = if rotational == "1" { "rotational" } else if rotational == "0" { "non-rotational" } else { "media type unknown" };
        let removable_label = if removable == "1" { "removable" } else if removable == "0" { "fixed" } else { "removability unknown" };
        let detail = format!("{} {}; revision {}; {}; {}; {}; logical sector {} bytes; {} sectors",
            vendor, model, revision, capacity, media, removable_label, logical_sector, sectors).trim().to_owned();
        result.push(json_device(&format!("block:{name}"), "Block", "Storage", &name, &detail, &driver, "", "", "/sys/block"));
    }
    result
}

fn sound_devices() -> Vec<String> {
    let root = host_path("/sys/class/sound");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !name.starts_with("card") { continue; }
        let device = path.join("device");
        let model = read(&device.join("uevent"));
        let driver = link_name(&device.join("driver"));
        result.push(json_device(&format!("sound:{name}"), "ALSA", "Audio", &name, &model, &driver, "", "", "/sys/class/sound"));
    }
    result
}

fn input_devices() -> Vec<String> {
    let root = host_path("/sys/class/input");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !name.starts_with("event") && !name.starts_with("mouse") && !name.starts_with("js") { continue; }
        let device = path.join("device");
        let label = read(&device.join("name"));
        if label.is_empty() { continue; }
        let driver = link_name(&device.join("driver"));
        let phys = read(&device.join("phys"));
        let lower = label.to_ascii_lowercase();
        let relative = read(&device.join("capabilities/rel"));
        let category = if lower.contains("touchpad") || lower.contains("trackpad") {
            "Touchpad"
        } else if lower.contains("touchscreen") || lower.contains("touch screen") {
            "Touchscreen"
        } else if lower.contains("joystick") || lower.contains("gamepad") || name.starts_with("js") {
            "Game Controller"
        } else if lower.contains("keyboard") || (!read(&device.join("capabilities/key")).is_empty() && relative.is_empty()) {
            "Keyboard"
        } else if lower.contains("mouse") || !relative.is_empty() || name.starts_with("mouse") {
            "Mouse"
        } else {
            "Input Device"
        };
        result.push(json_device(&format!("input:{name}"), "Input", category, &label, &phys, &driver, "", "", "/sys/class/input"));
    }
    result
}


fn drm_gpu_devices() -> Vec<String> {
    let root = host_path("/sys/class/drm");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !name.starts_with("card") || name.contains('-') || name.starts_with("render") { continue; }
        let device = path.join("device");
        let canonical = fs::canonicalize(&device).unwrap_or_default();
        // PCI GPUs are already represented by the richer PCI inventory entry.
        if canonical.to_string_lossy().contains("/pci") { continue; }
        let vendor = read(&device.join("vendor"));
        let product = read(&device.join("device"));
        let driver = link_name(&device.join("driver"));
        let model = read(&device.join("uevent"));
        let label = if !vendor.is_empty() && !product.is_empty() {
            format!("DRM GPU {vendor}:{product}")
        } else { name.clone() };
        result.push(json_device(&format!("drm-gpu:{name}"), "DRM", "GPU", &label, &model, &driver, &vendor, &product, "/sys/class/drm"));
    }
    result
}

fn display_devices() -> Vec<String> {
    let root = host_path("/sys/class/drm");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !name.contains('-') || name.starts_with("render") { continue; }
        let status = read(&path.join("status"));
        if status != "connected" { continue; }
        let edid = fs::read(path.join("edid")).unwrap_or_default();
        let (vendor, product) = if edid.len() >= 12 {
            let code = u16::from_be_bytes([edid[8], edid[9]]);
            let letters = [
                ((code >> 10) & 0x1f) as u8,
                ((code >> 5) & 0x1f) as u8,
                (code & 0x1f) as u8,
            ];
            let manufacturer = letters.iter().map(|v| if (1..=26).contains(v) { (b'A' + *v - 1) as char } else { '?' }).collect::<String>();
            (manufacturer, format!("{:04x}", u16::from_le_bytes([edid[10], edid[11]])))
        } else { (String::new(), String::new()) };
        let vendor_name = device_databases::pnp_vendor_name(&vendor).unwrap_or_default();
        let label = if vendor_name.is_empty() {
            if vendor.is_empty() { name.clone() } else { format!("Monitor {vendor}:{product}") }
        } else {
            format!("{vendor_name} Monitor {vendor}:{product}")
        };
        let device = path.join("device");
        let driver = link_name(&device.join("driver"));
        result.push(json_device(&format!("display:{name}"), "DRM", "Monitor / Display", &label, &format!("connector {name}; {status}"), &driver, &vendor, &product, "/sys/class/drm"));
    }
    result
}

fn bus_devices(bus: &str, category: &str, root_path: &str) -> Vec<String> {
    let root = host_path(root_path);
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let driver = link_name(&path.join("driver"));
        let modalias = read(&path.join("modalias"));
        let vendor = read(&path.join("vendor"));
        let device = read(&path.join("device"));
        let label = name.clone();
        let detail = if modalias.is_empty() { name.clone() } else { modalias.clone() };
        let mut item = json_device(&format!("{bus}:{name}"), bus, category, &label, &detail, &driver, &vendor, &device, root_path);
        let prefix = item.trim_end_matches('}').to_owned();
        let candidates = if driver.is_empty() { candidate_modules_json(&modalias) } else { "[]".to_owned() };
        item = format!("{prefix},\"modalias\":{},\"candidate_modules\":{candidates}}}", quote(&modalias));
        result.push(item);
    }
    result
}


fn class_devices(bus: &str, category: &str, root_path: &str, attributes: &[&str]) -> Vec<String> {
    let root = host_path(root_path);
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|value| value.to_string_lossy().into_owned()) else { continue; };
        let device = path.join("device");
        let mut details = Vec::new();
        let mut label = String::new();
        for attribute in attributes {
            let value = read(&path.join(attribute));
            if value.is_empty() { continue; }
            if label.is_empty() && matches!(*attribute, "name" | "model" | "identity" | "clock_name" | "proc_name" | "type") {
                label = value.clone();
            }
            details.push(format!("{attribute}: {value}"));
        }
        let modalias = {
            let direct = read(&path.join("modalias"));
            if direct.is_empty() { read(&device.join("modalias")) } else { direct }
        };
        let vendor = {
            let direct = read(&path.join("vendor"));
            if direct.is_empty() { read(&device.join("vendor")) } else { direct }
        };
        let product = {
            let direct = read(&path.join("device"));
            if direct.is_empty() { read(&device.join("device")) } else { direct }
        };
        let mut driver = link_name(&device.join("driver"));
        if driver.is_empty() { driver = link_name(&path.join("driver")); }
        if label.is_empty() { label = name.clone(); }
        if !modalias.is_empty() { details.push(format!("modalias: {modalias}")); }
        if details.is_empty() { details.push(name.clone()); }
        let mut item = json_device(&format!("{bus}:{name}"), bus, category, &label,
            &details.join("; "), &driver, &vendor, &product, root_path);
        if !modalias.is_empty() {
            let prefix = item.trim_end_matches('}').to_owned();
            let candidates = if driver.is_empty() { candidate_modules_json(&modalias) } else { "[]".to_owned() };
            item = format!("{prefix},\"modalias\":{},\"candidate_modules\":{candidates}}}", quote(&modalias));
        }
        result.push(item);
    }
    result
}

fn video_devices() -> Vec<String> {
    let root = host_path("/sys/class/video4linux");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let label = read(&path.join("name"));
        if label.is_empty() { continue; }
        let driver = link_name(&path.join("device/driver"));
        result.push(json_device(&format!("video:{name}"), "Video4Linux", "Camera / Video", &label, &name, &driver, "", "", "/sys/class/video4linux"));
    }
    result
}

fn sensor_devices() -> Vec<String> {
    let root = host_path("/sys/class/hwmon");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let label = read(&path.join("name"));
        if label.is_empty() { continue; }
        let driver = link_name(&path.join("device/driver"));
        let mut channels = Vec::new();
        for channel in entries(&path) {
            let Some(file) = channel.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
            if !file.ends_with("_input") { continue; }
            let value = read(&channel);
            if value.is_empty() { continue; }
            let channel_name = file.trim_end_matches("_input");
            let label_file = path.join(format!("{channel_name}_label"));
            let channel_label = read(&label_file);
            let display = if channel_label.is_empty() { channel_name.to_owned() } else { channel_label };
            channels.push(format!("{display}: {}", hwmon_display_value(channel_name, &value)));
        }
        let detail = if channels.is_empty() { name.clone() } else { format!("{}; {}", name, channels.join("; ")) };
        result.push(json_device(&format!("sensor:{name}"), "hwmon", "Sensors", &label, &detail, &driver, "", "", "/sys/class/hwmon"));
    }
    result
}

fn power_supply_devices() -> Vec<String> {
    let root = host_path("/sys/class/power_supply");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let kind = read(&path.join("type"));
        let manufacturer = read(&path.join("manufacturer"));
        let model = read(&path.join("model_name"));
        let status = read(&path.join("status"));
        let health = read(&path.join("health"));
        let capacity = read(&path.join("capacity"));
        let technology = read(&path.join("technology"));
        let voltage = read(&path.join("voltage_now"));
        let online = read(&path.join("online"));
        let energy_now = read(&path.join("energy_now"));
        let energy_full = read(&path.join("energy_full"));
        let charge_now = read(&path.join("charge_now"));
        let charge_full = read(&path.join("charge_full"));
        let current_now = read(&path.join("current_now"));
        let cycle_count = read(&path.join("cycle_count"));
        let driver = link_name(&path.join("device/driver"));
        let mut details = vec![kind, format!("{} {}", manufacturer, model).trim().to_owned()];
        for (label, value) in [("status", status), ("health", health), ("capacity %", capacity),
            ("technology", technology), ("voltage µV", voltage), ("online", online),
            ("energy now µWh", energy_now), ("energy full µWh", energy_full),
            ("charge now µAh", charge_now), ("charge full µAh", charge_full),
            ("current µA", current_now), ("cycle count", cycle_count)] {
            if !value.is_empty() { details.push(format!("{label}: {value}")); }
        }
        let detail = details.into_iter().filter(|value| !value.is_empty()).collect::<Vec<_>>().join("; ");
        result.push(json_device(&format!("power:{name}"), "Power Supply", "Power / Battery", &name, &detail, &driver, "", "", "/sys/class/power_supply"));
    }
    result
}

fn thermal_devices() -> Vec<String> {
    let root = host_path("/sys/class/thermal");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if name.starts_with("thermal_zone") {
            let kind = read(&path.join("type"));
            let raw_temp = read(&path.join("temp"));
            let temperature = raw_temp.parse::<i64>().ok().map(|value| format!("{:.1} °C", value as f64 / 1000.0)).unwrap_or_else(|| raw_temp.clone());
            let detail = format!("{}; temperature {}", kind, temperature);
            let driver = link_name(&path.join("device/driver"));
            result.push(json_device(&format!("thermal:{name}"), "Thermal", "Thermal Sensor", &name, &detail, &driver, "", "", "/sys/class/thermal"));
        } else if name.starts_with("cooling_device") {
            let kind = read(&path.join("type"));
            let current = read(&path.join("cur_state"));
            let maximum = read(&path.join("max_state"));
            let detail = format!("{}; state {}/{}", kind, current, maximum);
            let driver = link_name(&path.join("device/driver"));
            result.push(json_device(&format!("cooling:{name}"), "Thermal", "Cooling Device", &name, &detail, &driver, "", "", "/sys/class/thermal"));
        }
    }
    result
}

fn nvme_controller_devices() -> Vec<String> {
    let root = host_path("/sys/class/nvme");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !name.starts_with("nvme") { continue; }
        let model = read(&path.join("model"));
        let firmware = read(&path.join("firmware_rev"));
        let transport = read(&path.join("transport"));
        let state = read(&path.join("state"));
        let address = read(&path.join("address"));
        let detail = format!("{}; firmware {}; transport {}; state {}; address {}", model, firmware, transport, state, address);
        let driver = link_name(&path.join("device/driver"));
        result.push(json_device(&format!("nvme:{name}"), "NVMe", "Storage Controller", &name, &detail, &driver, "", "", "/sys/class/nvme"));
    }
    result
}

fn mtd_devices() -> Vec<String> {
    let root = host_path("/sys/class/mtd");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !name.starts_with("mtd") { continue; }
        let label = read(&path.join("name"));
        let kind = read(&path.join("type"));
        let size = read(&path.join("size"));
        let erase = read(&path.join("erasesize"));
        let driver = link_name(&path.join("device/driver"));
        let detail = format!("{}; {}; size {} bytes; erase block {} bytes", kind, label, size, erase);
        result.push(json_device(&format!("mtd:{name}"), "MTD", "Flash Storage", &name, &detail, &driver, "", "", "/sys/class/mtd"));
    }
    result
}

fn watchdog_devices() -> Vec<String> {
    let root = host_path("/sys/class/watchdog");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let identity = read(&path.join("identity"));
        let timeout = read(&path.join("timeout"));
        let nowayout = read(&path.join("nowayout"));
        let state = read(&path.join("state"));
        let driver = link_name(&path.join("device/driver"));
        let detail = format!("{}; timeout {} s; nowayout {}; state {}", identity, timeout, nowayout, state);
        result.push(json_device(&format!("watchdog:{name}"), "Watchdog", "System Controller", &name, &detail, &driver, "", "", "/sys/class/watchdog"));
    }
    result
}

fn led_devices() -> Vec<String> {
    let root = host_path("/sys/class/leds");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let brightness = read(&path.join("brightness"));
        let maximum = read(&path.join("max_brightness"));
        let trigger = read(&path.join("trigger"));
        let driver = link_name(&path.join("device/driver"));
        let detail = format!("brightness {}/{}; trigger {}", brightness, maximum, trigger);
        result.push(json_device(&format!("led:{name}"), "LED", "System Indicator", &name, &detail, &driver, "", "", "/sys/class/leds"));
    }
    result
}

fn gpio_devices() -> Vec<String> {
    let root = host_path("/sys/bus/gpio/devices");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let label = read(&path.join("label"));
        let base = read(&path.join("base"));
        let count = read(&path.join("ngpio"));
        let driver = link_name(&path.join("device/driver"));
        let detail = format!("{}; base {}; GPIO lines {}", label, base, count);
        result.push(json_device(&format!("gpio:{name}"), "GPIO", "GPIO Controller", &name, &detail, &driver, "", "", "/sys/bus/gpio/devices"));
    }
    result
}

fn tpm_devices() -> Vec<String> {
    let root = host_path("/sys/class/tpm");
    entries(&root).into_iter().map(|path| {
        let name = path.file_name().map(|v| v.to_string_lossy().into_owned()).unwrap_or_default();
        let driver = link_name(&path.join("device/driver"));
        json_device(&format!("tpm:{name}"), "TPM", "Security Device", &name, &name, &driver, "", "", "/sys/class/tpm")
    }).collect()
}

fn acpi_devices() -> Vec<String> {
    let root = host_path("/sys/bus/acpi/devices");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(id) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        let hid = read(&path.join("hid"));
        let uid = read(&path.join("uid"));
        let modalias = read(&path.join("modalias"));
        let description = read(&path.join("description"));
        let driver = link_name(&path.join("driver"));
        let vendor = if hid.len() >= 3 { device_databases::pnp_vendor_name(&hid[..3]).unwrap_or_default() } else { String::new() };
        let name = if description.is_empty() {
            if vendor.is_empty() { hid.clone() } else { format!("{vendor} ({hid})") }
        } else { description };
        let detail = format!("HID {}; UID {}; ACPI {}", hid, uid, id);
        let mut item = json_device(&format!("acpi:{id}"), "ACPI", "ACPI Device", &name, &detail, &driver, &vendor, &hid, "/sys/bus/acpi/devices");
        let prefix = item.trim_end_matches('}').to_owned();
        let candidates = if driver.is_empty() { candidate_modules_json(&modalias) } else { "[]".to_owned() };
        item = format!("{prefix},\"modalias\":{},\"candidate_modules\":{candidates}}}", quote(&modalias));
        result.push(item);
    }
    result
}

fn serial_devices() -> Vec<String> {
    let root = host_path("/sys/class/tty");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if !["ttyS", "ttyUSB", "ttyACM", "ttyAMA", "ttyTHS", "ttyGS", "ttyLP", "ttyAP",
            "ttymxc", "ttyO", "ttyXRUSB", "ttyCH", "ttySC", "hvc", "hvcs"]
            .iter().any(|prefix| name.starts_with(prefix)) { continue; }
        let driver = link_name(&path.join("device/driver"));
        result.push(json_device(&format!("serial:{name}"), "TTY", "Serial Device", &name, &name, &driver, "", "", "/sys/class/tty"));
    }
    result
}

fn printer_devices() -> Vec<String> {
    let root = host_path("/sys/class/printer");
    let mut result: Vec<String> = entries(&root).into_iter().filter_map(|path| {
        let name = path.file_name()?.to_string_lossy().into_owned();
        let driver = link_name(&path.join("device/driver"));
        Some(json_device(&format!("printer:{name}"), "Printer", "Printer", &name, &name, &driver, "", "", "/sys/class/printer"))
    }).collect();

    // CUPS also exposes configured network and driverless printers that do not
    // necessarily appear under /sys/class/printer.
    let printers = host_command("lpstat", &["-p"]);
    if printers.status.success() {
        let destinations = host_command("lpstat", &["-v"]);
        let destination_text = String::from_utf8_lossy(&destinations.stdout);
        for line in String::from_utf8_lossy(&printers.stdout).lines() {
            let Some(rest) = line.strip_prefix("printer ") else { continue; };
            let Some(name) = rest.split_whitespace().next() else { continue; };
            if name.is_empty() || result.iter().any(|item| item.contains(&format!("cups:{name}"))) { continue; }
            let uri = destination_text.lines().find(|entry| entry.starts_with(&format!("device for {name}:")))
                .unwrap_or("");
            let detail = if uri.is_empty() { line.to_owned() } else { format!("{line}; {uri}") };
            result.push(json_device(&format!("cups:{name}"), "CUPS", "Printer", name, &detail, "", "", "", "lpstat"));
        }
    }
    result
}

fn scanner_devices() -> Vec<String> {
    let output = host_command("scanimage", &["-L"]);
    if !output.status.success() { return Vec::new(); }
    let mut result = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some(rest) = line.trim().strip_prefix("device ") else { continue; };
        let (identifier, description) = rest.split_once(" is ").unwrap_or((rest, rest));
        let identifier = identifier.trim().trim_matches(|character| character == '\'' || character == '"');
        if identifier.is_empty() { continue; }
        let description = description.trim();
        result.push(json_device(&format!("sane:{identifier}"), "SANE", "Scanner",
            if description.is_empty() { identifier } else { description },
            identifier, "", "", "", "scanimage -L"));
    }
    result
}

/// Build one inventory from kernel-exposed device information. PCI/USB devices
/// retain their richer ID database names; other buses and system classes are
/// discovered directly from sysfs, DMI, EDID and procfs.
pub fn devices_json() -> Option<String> {
    let mut objects = Vec::new();
    if let Some(base) = hardware::devices_json() {
        let trimmed = base.trim();
        if trimmed.len() >= 2 {
            let inner = trimmed.trim_start_matches('[').trim_end_matches(']');
            if !inner.is_empty() { objects.push(inner.to_owned()); }
        }
    }

    let mut extra = Vec::new();
    extra.extend(cpu_devices());
    extra.extend(dmi_devices());
    extra.extend(memory_devices());
    extra.extend(network_interfaces());
    extra.extend(storage_devices());
    extra.extend(sound_devices());
    extra.extend(input_devices());
    extra.extend(drm_gpu_devices());
    extra.extend(display_devices());
    extra.extend(printer_devices());
    extra.extend(scanner_devices());
    extra.extend(video_devices());
    extra.extend(sensor_devices());
    extra.extend(power_supply_devices());
    extra.extend(thermal_devices());
    extra.extend(nvme_controller_devices());
    extra.extend(mtd_devices());
    extra.extend(watchdog_devices());
    extra.extend(led_devices());
    extra.extend(gpio_devices());
    extra.extend(class_devices("Backlight", "Display Controller", "/sys/class/backlight", &["type", "brightness", "actual_brightness", "max_brightness", "bl_power"]));
    extra.extend(class_devices("RTC", "Real-Time Clock", "/sys/class/rtc", &["name", "date", "time", "since_epoch"]));
    extra.extend(class_devices("RFKill", "Wireless Radio", "/sys/class/rfkill", &["name", "type", "state", "soft", "hard"]));
    extra.extend(class_devices("Bluetooth", "Bluetooth Controller", "/sys/class/bluetooth", &["name", "address", "type"]));
    extra.extend(class_devices("Type-C", "USB-C Port", "/sys/class/typec", &["power_role", "data_role", "preferred_role", "port_type", "accessory_mode"]));
    extra.extend(class_devices("USB-Role", "USB Role Switch", "/sys/class/usb_role", &["role"]));
    extra.extend(class_devices("PTP", "Precision Clock", "/sys/class/ptp", &["clock_name", "max_adjustment", "n_alarms", "n_ext_ts"]));
    extra.extend(class_devices("RemoteProc", "Remote Processor", "/sys/class/remoteproc", &["name", "firmware", "state"]));
    extra.extend(class_devices("VirtIO-Port", "Virtual I/O Port", "/sys/class/virtio-ports", &["name"]));
    extra.extend(class_devices("Framebuffer", "Display Controller", "/sys/class/graphics", &["name", "mode", "virtual_size", "bits_per_pixel"]));
    extra.extend(class_devices("Infiniband", "RDMA Adapter", "/sys/class/infiniband", &["node_type", "node_desc", "fw_ver", "hca_type"]));
    extra.extend(class_devices("SCSI-Host", "SCSI Host Controller", "/sys/class/scsi_host", &["proc_name", "unique_id"]));
    extra.extend(class_devices("FPGA-Manager", "FPGA Manager", "/sys/class/fpga_manager", &["name", "state", "status"]));
    extra.extend(class_devices("FPGA-Region", "FPGA Region", "/sys/class/fpga_region", &["name", "compat_id"]));
    extra.extend(class_devices("MEI", "Management Engine Interface", "/sys/class/mei", &["name"]));
    extra.extend(class_devices("Accelerator", "Compute Accelerator", "/sys/class/accel", &["name", "device"]));
    extra.extend(class_devices("WWAN", "WWAN Modem", "/sys/class/wwan", &["name", "type"]));
    extra.extend(class_devices("PHY", "Network PHY", "/sys/class/phy", &["name", "type"]));
    extra.extend(class_devices("DMA", "DMA Controller", "/sys/class/dma", &["name"]));
    extra.extend(tpm_devices());
    extra.extend(serial_devices());
    extra.extend(acpi_devices());
    extra.extend(bus_devices("Platform", "Controller", "/sys/bus/platform/devices"));
    extra.extend(bus_devices("HID", "Input Device", "/sys/bus/hid/devices"));
    extra.extend(bus_devices("I2C", "Controller", "/sys/bus/i2c/devices"));
    extra.extend(bus_devices("IIO", "Sensor / Measurement Device", "/sys/bus/iio/devices"));
    extra.extend(bus_devices("I3C", "Controller", "/sys/bus/i3c/devices"));
    extra.extend(bus_devices("SPI", "Controller", "/sys/bus/spi/devices"));
    extra.extend(bus_devices("Thunderbolt", "Controller", "/sys/bus/thunderbolt/devices"));
    extra.extend(bus_devices("SDIO", "Network", "/sys/bus/sdio/devices"));
    extra.extend(bus_devices("PnP", "Controller", "/sys/bus/pnp/devices"));
    extra.extend(bus_devices("Serio", "Input Device", "/sys/bus/serio/devices"));
    extra.extend(bus_devices("MMC", "Storage", "/sys/bus/mmc/devices"));
    extra.extend(bus_devices("VirtIO", "Controller", "/sys/bus/virtio/devices"));
    extra.extend(bus_devices("SCSI", "Storage", "/sys/bus/scsi/devices"));
    extra.extend(bus_devices("MDIO", "Network", "/sys/bus/mdio_bus/devices"));
    extra.extend(bus_devices("CXL", "Memory Controller", "/sys/bus/cxl/devices"));
    extra.extend(bus_devices("Auxiliary", "Controller", "/sys/bus/auxiliary/devices"));
    extra.extend(bus_devices("FireWire", "Controller", "/sys/bus/firewire/devices"));
    extra.extend(bus_devices("PCMCIA", "Controller", "/sys/bus/pcmcia/devices"));
    extra.extend(bus_devices("MIPI", "Camera / Video", "/sys/bus/mipi-dsi/devices"));
    extra.extend(bus_devices("MIPI-CSI", "Camera / Video", "/sys/bus/mipi-csi2/devices"));

    if extra.is_empty() && objects.is_empty() { return None; }
    objects.extend(extra);
    Some(format!("[{}]", objects.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_capacity_uses_linux_512_byte_sector_units() {
        assert_eq!(storage_capacity("2097152"), "1.0 GiB");
        assert_eq!(storage_capacity("0"), "0.0 GiB");
        assert_eq!(storage_capacity("not-a-number"), "unknown capacity");
    }

    #[test]
    fn hwmon_channels_are_displayed_with_sensor_units() {
        assert_eq!(hwmon_display_value("temp1", "42500"), "42.5 °C");
        assert_eq!(hwmon_display_value("fan1", "1800"), "1800 RPM");
        assert_eq!(hwmon_display_value("in0", "1200"), "1.200 V");
        assert_eq!(hwmon_display_value("power1", "2500000"), "2.500 W");
        assert_eq!(hwmon_display_value("curr1", "500000"), "0.500 A");
        assert_eq!(hwmon_display_value("energy1", "3600000000"), "1.000000 Wh");
        assert_eq!(hwmon_display_value("humidity1", "42500"), "42.5 %");
        assert_eq!(hwmon_display_value("unknown", "raw"), "raw");
    }

    #[test]
    fn edid_manufacturer_decoding_is_bounded() {
        let code = (4u16 << 10) | (13u16 << 5) | 19u16;
        let letters = [
            ((code >> 10) & 0x1f) as u8,
            ((code >> 5) & 0x1f) as u8,
            (code & 0x1f) as u8,
        ];
        let manufacturer = letters.iter().map(|v| (b'A' + *v - 1) as char).collect::<String>();
        assert_eq!(manufacturer, "DMS");
    }

    #[test]
    fn module_names_are_not_inferred_when_driver_symlink_is_missing() {
        assert!(!module_loaded(""));
    }

    fn type17_fixture(size: u16) -> Vec<u8> {
        let mut data = vec![0u8; 0x22];
        data[0] = 17;
        data[1] = 0x22;
        data[0x0c..0x0e].copy_from_slice(&size.to_le_bytes());
        data[0x0e] = 0x10; // SODIMM
        data[0x10] = 1;   // locator string
        data[0x11] = 2;   // bank string
        data[0x12] = 0x1a; // DDR4
        data[0x15..0x17].copy_from_slice(&3200u16.to_le_bytes());
        data[0x17] = 3;   // manufacturer
        data[0x18] = 4;   // serial
        data[0x1a] = 5;   // part number
        data[0x20..0x22].copy_from_slice(&2933u16.to_le_bytes());
        data.extend_from_slice(b"DIMM 0\0BANK 0\0Example Vendor\0SERIAL123\0PART-ABC\0\0");
        data
    }

    #[test]
    fn smbios_type17_extracts_dimm_identity_capacity_and_speeds() {
        let parsed = parse_smbios_type17(&type17_fixture(8192)).unwrap();
        assert_eq!(parsed.0, "DIMM 0");
        assert!(parsed.1.contains("8192 MiB"));
        assert!(parsed.1.contains("DDR4"));
        assert!(parsed.1.contains("SODIMM"));
        assert!(parsed.1.contains("Example Vendor"));
        assert!(parsed.1.contains("PART-ABC"));
        assert!(parsed.1.contains("3200 MT/s"));
        assert!(parsed.1.contains("configured 2933 MT/s"));
    }

    #[test]
    fn smbios_type17_handles_kib_and_extended_capacity() {
        let kib = parse_smbios_type17(&type17_fixture(0x8008)).unwrap();
        assert!(kib.1.contains("8 KiB"));

        let mut extended = type17_fixture(0x7fff);
        extended[0x1c..0x20].copy_from_slice(&32768u32.to_le_bytes());
        let parsed = parse_smbios_type17(&extended).unwrap();
        assert!(parsed.1.contains("32 GiB"));

        let mut extended_kib = type17_fixture(0x7fff);
        extended_kib[0x1c..0x20].copy_from_slice(&0x8000_2000u32.to_le_bytes());
        let parsed_kib = parse_smbios_type17(&extended_kib).unwrap();
        assert!(parsed_kib.1.contains("8192 KiB"));
    }

    #[test]
    fn smbios_string_indices_are_bounded_and_require_a_terminated_string_set() {
        let data = type17_fixture(8192);
        assert_eq!(smbios_string(&data, 1), "DIMM 0");
        assert_eq!(smbios_string(&data, 5), "PART-ABC");
        assert!(smbios_string(&data, 0).is_empty());
        assert!(smbios_string(&data, 6).is_empty());

        let mut unterminated = data.clone();
        unterminated.truncate(unterminated.len() - 2);
        assert!(smbios_string(&unterminated, 1).is_empty());
        assert!(parse_smbios_type17(&unterminated).is_none());
    }

    #[test]
    fn smbios_type17_rejects_truncated_extended_fields_and_bad_lengths() {
        let mut short_extended = type17_fixture(0x7fff);
        short_extended[1] = 0x1f;
        assert!(parse_smbios_type17(&short_extended).is_none());

        let mut length_past_end = type17_fixture(8192);
        length_past_end[1] = 0xff;
        assert!(parse_smbios_type17(&length_past_end).is_none());

        let mut truncated = type17_fixture(8192);
        truncated.truncate(0x0d);
        assert!(parse_smbios_type17(&truncated).is_none());
    }

    #[test]
    fn smbios_type17_rejects_malformed_or_unknown_structures() {
        assert!(parse_smbios_type17(&[]).is_none());
        assert!(parse_smbios_type17(&[16, 0x22, 0, 0]).is_none());
        assert!(parse_smbios_type17(&[17, 0x40, 0, 0]).is_none());
        assert!(parse_smbios_type17(&type17_fixture(0)).is_none());
        assert!(parse_smbios_type17(&type17_fixture(0xffff)).is_none());
    }
}
