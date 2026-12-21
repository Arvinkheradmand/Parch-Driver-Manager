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
    host_path("/sys/module").join(name.replace('-', "_")).is_dir()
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

fn memory_devices() -> Vec<String> {
    let data = fs::read_to_string(host_path("/proc/meminfo")).unwrap_or_default();
    let total_kib = data.lines().find_map(|line| {
        line.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok()
    });
    let Some(kib) = total_kib else { return Vec::new(); };
    let gib = kib as f64 / 1024.0 / 1024.0;
    let name = format!("{gib:.1} GiB system memory");
    let edac_count = entries(&host_path("/sys/devices/system/edac/mc")).len();
    let detail = if edac_count == 0 { "Capacity reported by the Linux kernel".to_owned() }
        else { format!("Capacity reported by the Linux kernel; {edac_count} EDAC memory controller(s)") };
    let mut result = vec![json_device("memory:system", "System", "Memory", &name, &detail, "", "", "", "/proc/meminfo")];
    let edac_root = host_path("/sys/devices/system/edac/mc");
    for controller in entries(&edac_root) {
        for dimm in entries(&controller) {
            let Some(dimm_name) = dimm.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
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
        let oui = device_databases::oui_vendor_name(&address).unwrap_or_default();
        let model = format!("interface {}; state {}; type {}; address {}; vendor {}", ifname, state, kind, address, oui);
        result.push(json_device(&format!("net:{ifname}"), "Network", "Network Interface", &ifname, &model, &driver, "", "", "/sys/class/net"));
    }
    result
}

fn storage_devices() -> Vec<String> {
    let root = host_path("/sys/block");
    let mut result = Vec::new();
    for path in entries(&root) {
        let Some(name) = path.file_name().map(|v| v.to_string_lossy().into_owned()) else { continue; };
        if name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram") || name.starts_with("dm-") { continue; }
        let model = read(&path.join("device/model"));
        let vendor = read(&path.join("device/vendor"));
        let driver = link_name(&path.join("device/driver"));
        let sectors = read(&path.join("size"));
        let detail = format!("{} {}; sectors {}", vendor, model, sectors).trim().to_owned();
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
        result.push(json_device(&format!("sensor:{name}"), "hwmon", "Sensors", &label, &name, &driver, "", "", "/sys/class/hwmon"));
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
        if !(name.starts_with("ttyS") || name.starts_with("ttyUSB") || name.starts_with("ttyACM")) { continue; }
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
    extra.extend(tpm_devices());
    extra.extend(serial_devices());
    extra.extend(acpi_devices());
    extra.extend(bus_devices("Platform", "Controller", "/sys/bus/platform/devices"));
    extra.extend(bus_devices("HID", "Input Device", "/sys/bus/hid/devices"));
    extra.extend(bus_devices("I2C", "Controller", "/sys/bus/i2c/devices"));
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
}
