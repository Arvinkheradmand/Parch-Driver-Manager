use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use super::{database, host_command, quote};

#[derive(Default)]
struct IdDatabase {
    vendors: BTreeMap<String, String>,
    products: BTreeMap<(String, String), String>,
    subsystem_products: BTreeMap<(String, String, String, String), String>,
}

fn sysfs_path(path: &str) -> PathBuf {
    if std::env::var_os("FLATPAK_ID").is_some() {
        let host_path = PathBuf::from("/run/host").join(path.trim_start_matches('/'));
        if host_path.exists() { return host_path; }
    }
    PathBuf::from(path)
}

fn read_first(paths: &[&str]) -> Option<String> {
    paths.iter().find_map(|path| fs::read_to_string(path).ok())
}

fn parse_ids(data: &str) -> IdDatabase {
    let mut db = IdDatabase::default();
    let mut current_vendor = String::new();
    let mut current_device = String::new();

    for line in data.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some(rest) = line.strip_prefix('\t') {
            if rest.starts_with('\t') {
                let mut fields = rest.trim_start_matches('\t').splitn(3, char::is_whitespace);
                let subvendor = fields.next().unwrap_or("").trim();
                let subdevice = fields.next().unwrap_or("").trim();
                let name = fields.next().unwrap_or("").trim();
                if subvendor.len() == 4 && subdevice.len() == 4
                    && subvendor.chars().all(|c| c.is_ascii_hexdigit())
                    && subdevice.chars().all(|c| c.is_ascii_hexdigit())
                    && !current_vendor.is_empty() && !current_device.is_empty() && !name.is_empty() {
                    db.subsystem_products.insert(
                        (current_vendor.clone(), current_device.clone(),
                         subvendor.to_ascii_lowercase(), subdevice.to_ascii_lowercase()),
                        name.to_owned(),
                    );
                }
                continue;
            }
            let mut fields = rest.splitn(2, char::is_whitespace);
            let id = fields.next().unwrap_or("").trim();
            let name = fields.next().unwrap_or("").trim();
            if id.len() == 4 && id.chars().all(|c| c.is_ascii_hexdigit()) && !current_vendor.is_empty() {
                current_device = id.to_ascii_lowercase();
                db.products.insert(
                    (current_vendor.clone(), current_device.clone()),
                    name.to_owned(),
                );
            }
            continue;
        }

        let mut fields = line.splitn(2, char::is_whitespace);
        let id = fields.next().unwrap_or("").trim();
        let name = fields.next().unwrap_or("").trim();
        if id.len() == 4 && id.chars().all(|c| c.is_ascii_hexdigit()) && !name.is_empty() {
            current_vendor = id.to_ascii_lowercase();
            current_device.clear();
            db.vendors.insert(current_vendor.clone(), name.to_owned());
        } else {
            // Class sections are not vendors in either database. Clear the
            // previous vendor so indented class entries cannot be misattributed.
            current_vendor.clear();
            current_device.clear();
        }
    }

    db
}

fn pci_database() -> IdDatabase {
    database::cached_database("pci.ids")
        .or_else(|| read_first(&[
            "/run/host/usr/share/hwdata/pci.ids",
            "/run/host/usr/share/misc/pci.ids",
            "/run/host/usr/share/pci.ids",
            "/run/host/var/lib/pciutils/pci.ids",
            "/usr/share/hwdata/pci.ids",
            "/usr/share/misc/pci.ids",
            "/usr/share/pci.ids",
            "/var/lib/pciutils/pci.ids",
        ]))
        .map(|data| parse_ids(&data))
        .unwrap_or_default()
}

fn usb_database() -> IdDatabase {
    database::cached_database("usb.ids")
        .or_else(|| read_first(&[
            "/run/host/usr/share/hwdata/usb.ids",
            "/run/host/usr/share/misc/usb.ids",
            "/run/host/usr/share/usb.ids",
            "/usr/share/hwdata/usb.ids",
            "/usr/share/misc/usb.ids",
            "/usr/share/usb.ids",
        ]))
        .map(|data| parse_ids(&data))
        .unwrap_or_default()
}

fn read_value(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_owned()
}

fn normalized_id(value: &str) -> String {
    value.trim().trim_start_matches("0x").to_ascii_lowercase()
}

fn link_name(path: &Path) -> String {
    fs::read_link(path)
        .ok()
        .and_then(|target| target.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_default()
}
fn module_loaded(name: &str) -> bool {
    if name.is_empty() { return false; }
    let normalized=name.replace('-', "_");
    sysfs_path("/sys/module").join(normalized).is_dir()
}

fn candidate_modules(modalias: &str) -> Vec<String> {
    if modalias.is_empty() { return Vec::new(); }
    let output = host_command("modprobe", &["--resolve-alias", modalias]);
    if !output.status.success() { return Vec::new(); }
    let mut modules = Vec::new();
    for module in String::from_utf8_lossy(&output.stdout).split_whitespace() {
        if module.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !modules.iter().any(|item: &String| item == module) {
            modules.push(module.to_owned());
        }
    }
    modules
}

fn candidate_modules_json(modalias: &str) -> String {
    let modules = candidate_modules(modalias);
    format!("[{}]", modules.iter().map(|module| quote(module)).collect::<Vec<_>>().join(","))
}

fn sorted_entries(path: &Path) -> Vec<PathBuf> {
    let mut entries = match fs::read_dir(path) {
        Ok(entries) => entries.filter_map(Result::ok).map(|entry| entry.path()).collect::<Vec<_>>(),
        Err(_) => return Vec::new(),
    };
    entries.sort();
    entries
}

fn pci_category(class: &str) -> &'static str {
    let value = u32::from_str_radix(class.trim_start_matches("0x"), 16).unwrap_or(0);
    match (value >> 16) & 0xff {
        0x02 => "Network",
        0x03 => "GPU",
        0x04 => "Audio",
        0x01 => "Storage",
        0x05 => "Memory",
        0x06 => "Bridge",
        0x0c => "Controller",
        _ => "Other",
    }
}

fn usb_device_class_category(class: &str) -> &'static str {
    match class {
        "01" => "Audio",
        "02" | "0a" => "Network",
        "03" => "Input",
        "07" => "Printer",
        // USB class 0x06 is the broad Imaging class, not proof of a scanner.
        // Interface-level descriptors are used below for narrower classification.
        "06" => "USB",
        "08" => "Storage",
        "0e" => "Camera",
        "e0" => "Bluetooth",
        "09" => "USB",
        _ => "USB",
    }
}

fn usb_interface_category(class: &str, subclass: &str, protocol: &str, driver: &str) -> &'static str {
    let class = u8::from_str_radix(class.trim_start_matches("0x"), 16).unwrap_or(0);
    let subclass = u8::from_str_radix(subclass.trim_start_matches("0x"), 16).unwrap_or(0);
    let protocol = u8::from_str_radix(protocol.trim_start_matches("0x"), 16).unwrap_or(0);
    let module = driver.to_ascii_lowercase();

    if (class == 0xe0 && subclass == 0x01 && protocol == 0x01) || module.contains("btusb") {
        "Bluetooth"
    } else if class == 0x01 || module.contains("snd-usb-audio") {
        "Audio"
    } else if class == 0x03 {
        "Input"
    } else if class == 0x07 {
        "Printer"
    // USB class 0x06 / subclass 0x01 is the generic Still Image
    // Capture interface; it does not distinguish cameras from scanners.
    } else if class == 0x08 {
        "Storage"
    } else if class == 0x0e {
        "Camera"
    } else if ["r8152", "rtl8150", "ax88179", "cdc_ether", "rndis_host", "asix", "mt76", "rtl8", "ath9k_htc", "brcmfmac"]
        .iter()
        .any(|needle| module.contains(needle))
    {
        "Network"
    } else if class == 0x02 || class == 0x0a {
        "Network"
    } else {
        "Other"
    }
}

fn pci_devices(db: &IdDatabase) -> Vec<String> {
    let root = sysfs_path("/sys/bus/pci/devices");
    let mut devices = Vec::new();

    for path in sorted_entries(&root) {
        let address = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let vendor = normalized_id(&read_value(&path.join("vendor")));
        let device = normalized_id(&read_value(&path.join("device")));
        if vendor.is_empty() || device.is_empty() {
            continue;
        }

        let subsystem_vendor = normalized_id(&read_value(&path.join("subsystem_vendor")));
        let subsystem_device = normalized_id(&read_value(&path.join("subsystem_device")));
        let revision = normalized_id(&read_value(&path.join("revision")));
        let class = normalized_id(&read_value(&path.join("class")));
        let modalias = read_value(&path.join("modalias"));
        let driver = link_name(&path.join("driver"));
        let vendor_name = db.vendors.get(&vendor).cloned().unwrap_or_else(|| format!("Vendor {vendor}"));
        let device_name = db.products.get(&(vendor.clone(), device.clone()))
            .cloned()
            .unwrap_or_else(|| format!("Device {vendor}:{device}"));
        let subsystem_name = db.subsystem_products.get(&(
            vendor.clone(), device.clone(), subsystem_vendor.clone(), subsystem_device.clone()
        )).cloned().unwrap_or_default();
        let name = if subsystem_name.is_empty() {
            format!("{vendor_name} {device_name}")
        } else {
            format!("{vendor_name} {device_name} ({subsystem_name})")
        };
        let category = pci_category(&class);

        devices.push(format!(
            "{{\"bus\":\"PCI\",\"pci\":{},\"address\":{},\"vendor_id\":{},\"device_id\":{},\"subsystem_vendor_id\":{},\"subsystem_device_id\":{},\"revision\":{},\"class\":{},\"modalias\":{},\"candidate_modules\":{},\"driver\":{},\"driver_bound\":{},\"module_loaded\":{},\"category\":{},\"name\":{}}}",
            quote(&address), quote(&address), quote(&vendor), quote(&device), quote(&subsystem_vendor),
            quote(&subsystem_device), quote(&revision), quote(&class), quote(&modalias), if driver.is_empty() { candidate_modules_json(&modalias) } else { "[]".to_owned() },
            if driver.is_empty() { "null".to_owned() } else { quote(&driver) },
            !driver.is_empty(), module_loaded(&driver), quote(category), quote(&name)
        ));
    }

    devices
}

fn usb_devices(db: &IdDatabase, bluetooth_active: bool, rfkill_status: &str) -> Vec<String> {
    let root = sysfs_path("/sys/bus/usb/devices");
    let entries = sorted_entries(&root);
    let mut devices = Vec::new();

    for path in &entries {
        let address = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if address.contains(':') {
            continue;
        }

        let vendor = normalized_id(&read_value(&path.join("idVendor")));
        let device = normalized_id(&read_value(&path.join("idProduct")));
        if vendor.is_empty() || device.is_empty() {
            continue;
        }

        let revision = normalized_id(&read_value(&path.join("bcdDevice")));
        let device_class = normalized_id(&read_value(&path.join("bDeviceClass")));
        let manufacturer = read_value(&path.join("manufacturer"));
        let product = read_value(&path.join("product"));
        let modalias = read_value(&path.join("modalias"));
        let mut interface_json = Vec::new();
        let mut drivers = Vec::new();
        let mut candidate_drivers: Vec<String> = Vec::new();
        let mut categories: Vec<String> = Vec::new();

        for interface_path in entries.iter().filter(|candidate| {
            candidate.file_name().unwrap_or_default().to_string_lossy().starts_with(&(address.clone() + ":"))
        }) {
            let interface = interface_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let class = normalized_id(&read_value(&interface_path.join("bInterfaceClass")));
            let subclass = normalized_id(&read_value(&interface_path.join("bInterfaceSubClass")));
            let protocol = normalized_id(&read_value(&interface_path.join("bInterfaceProtocol")));
            let interface_modalias = read_value(&interface_path.join("modalias"));
            let driver = link_name(&interface_path.join("driver"));
            let category = usb_interface_category(&class, &subclass, &protocol, &driver);

            if !driver.is_empty() && !drivers.contains(&driver) {
                drivers.push(driver.clone());
            }
            let interface_candidates = if driver.is_empty() { candidate_modules(&interface_modalias) } else { Vec::new() };
            for candidate in &interface_candidates {
                if !candidate_drivers.contains(candidate) { candidate_drivers.push(candidate.clone()); }
            }
            if category != "Other" && !categories.iter().any(|item| item.as_str() == category) {
                categories.push(category.to_owned());
            }

            interface_json.push(format!(
                "{{\"name\":{},\"class\":{},\"subclass\":{},\"protocol\":{},\"modalias\":{},\"candidate_modules\":{},\"driver\":{},\"module_loaded\":{}}}",
                quote(&interface), quote(&class), quote(&subclass), quote(&protocol),
                quote(&interface_modalias), format!("[{}]", interface_candidates.iter().map(|module| quote(module)).collect::<Vec<_>>().join(",")),
                if driver.is_empty() { "null".to_owned() } else { quote(&driver) }, module_loaded(&driver)
            ));
        }

        let device_category = usb_device_class_category(&device_class);

        let category = if device_category == "USB" {
            categories.first().map(String::as_str).unwrap_or("USB")
        } else {
            device_category
        };
        let mut all_categories = categories.clone();
        if category != "Other" && !all_categories.iter().any(|item| item.as_str() == category) {
            all_categories.insert(0, category.to_owned());
        }
        let categories_json = all_categories.iter().map(|item| quote(item)).collect::<Vec<_>>().join(",");

        let vendor_name = db.vendors.get(&vendor).cloned().unwrap_or_else(|| format!("Vendor {vendor}"));
        let product_name = if !product.is_empty() {
            product
        } else {
            db.products.get(&(vendor.clone(), device.clone()))
                .cloned()
                .unwrap_or_else(|| format!("Device {vendor}:{device}"))
        };
        let name = if manufacturer.is_empty() {
            format!("{vendor_name} {product_name}")
        } else {
            format!("{manufacturer} {product_name}")
        };
        let driver = drivers.join(", ");
        let candidate_drivers_json = format!("[{}]", candidate_drivers.iter().map(|module| quote(module)).collect::<Vec<_>>().join(","));
        let any_module_loaded = drivers.iter().any(|module| module_loaded(module));

        let bluetooth_fields = if category == "Bluetooth" {
            format!(",\"service_active\":{},\"rfkill_status\":{}", bluetooth_active, quote(rfkill_status))
        } else {
            String::new()
        };
        devices.push(format!(
            "{{\"bus\":\"USB\",\"pci\":\"\",\"address\":{},\"vendor_id\":{},\"device_id\":{},\"revision\":{},\"device_class\":{},\"modalias\":{},\"driver\":{},\"candidate_modules\":{},\"driver_bound\":{},\"module_loaded\":{},\"category\":{},\"categories\":[{}],\"name\":{},\"interfaces\":[{}]{} }}",
            quote(&address), quote(&vendor), quote(&device), quote(&revision),
            quote(&device_class), quote(&modalias),
            if driver.is_empty() { "null".to_owned() } else { quote(&driver) },
            candidate_drivers_json, !drivers.is_empty(), any_module_loaded, quote(category), categories_json, quote(&name), interface_json.join(","), bluetooth_fields
        ));
    }

    devices
}

/// Enumerate PCI and USB devices using sysfs. Human-readable ID files are
/// optional: raw IDs and modaliases remain available if hwdata is missing.
pub fn devices_json() -> Option<String> {
    if !sysfs_path("/sys/bus/pci/devices").is_dir() && !sysfs_path("/sys/bus/usb/devices").is_dir() {
        return None;
    }

    let bluetooth_active = super::host_command("systemctl", &["is-active", "--quiet", "bluetooth.service"])
        .status.success();
    let mut rfkill_status = "unblocked";
    if let Ok(entries) = fs::read_dir(sysfs_path("/sys/class/rfkill")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if read_value(&path.join("type")).eq_ignore_ascii_case("bluetooth") {
                if read_value(&path.join("hard")).trim() == "1" {
                    rfkill_status = "hard-blocked";
                    break;
                }
                if read_value(&path.join("soft")).trim() == "1" {
                    rfkill_status = "soft-blocked";
                }
            }
        }
    }

    let pci = pci_devices(&pci_database());
    let usb = usb_devices(&usb_database(), bluetooth_active, rfkill_status);
    let mut all = pci;
    all.extend(usb);
    Some(format!("[{}]", all.join(",")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_ids_parser_maps_subsystem_vendor_and_device_names() {
        let data = "1234 Example Vendor\n\t5678 Example Device\n\t\t1abc 2def Example Board Partner\n";
        let db = parse_ids(data);
        assert_eq!(
            db.subsystem_products.get(&("1234".to_owned(), "5678".to_owned(), "1abc".to_owned(), "2def".to_owned())).map(String::as_str),
            Some("Example Board Partner")
        );
    }

    #[test]
    fn pci_classification_uses_the_base_class() {
        assert_eq!(pci_category("0x030000"), "GPU");
        assert_eq!(pci_category("0x020000"), "Network");
        assert_eq!(pci_category("0x040300"), "Audio");
        assert_eq!(pci_category("0x010601"), "Storage");
    }

    #[test]
    fn usb_imaging_device_class_is_not_assumed_to_be_a_scanner() {
        assert_eq!(usb_device_class_category("06"), "USB");
        assert_eq!(usb_device_class_category("07"), "Printer");
        assert_eq!(usb_device_class_category("0e"), "Camera");
    }

    #[test]
    fn usb_still_image_interface_is_not_assumed_to_be_a_scanner() {
        assert_eq!(usb_interface_category("0x06", "0x01", "0x01", ""), "Other");
        assert_eq!(usb_interface_category("0x07", "0x01", "0x02", ""), "Printer");
    }

    #[test]
    fn usb_interface_classification_detects_common_device_types() {
        assert_eq!(usb_interface_category("0xe0", "0x01", "0x01", ""), "Bluetooth");
        assert_eq!(usb_interface_category("0x01", "0x01", "0x00", ""), "Audio");
        assert_eq!(usb_interface_category("0x03", "0x01", "0x01", ""), "Input");
        assert_eq!(usb_interface_category("0x08", "0x06", "0x50", ""), "Storage");
        assert_eq!(usb_interface_category("0x06", "0x01", "0x01", ""), "Scanner");
        assert_eq!(usb_interface_category("0x07", "0x01", "0x02", ""), "Printer");
    }

    #[test]
    fn pci_id_parser_ignores_comments_and_subsystem_lines() {
        let db = parse_ids(
            "# comment\n8086  Intel Corporation\n\t1234  Example Device\n\t\t1111 2222  Example Subsystem\n",
        );
        assert_eq!(db.vendors.get("8086").map(String::as_str), Some("Intel Corporation"));
        assert_eq!(db.products.get(&("8086".to_owned(), "1234".to_owned())).map(String::as_str), Some("Example Device"));
    }

    #[test]
    fn usb_id_parser_reads_vendor_and_product_names() {
        let db = parse_ids(
            "0bda  Realtek Semiconductor Corp.\n\t8153  RTL8153 Gigabit Ethernet Adapter\n",
        );
        assert_eq!(db.products.get(&("0bda".to_owned(), "8153".to_owned())).map(String::as_str), Some("RTL8153 Gigabit Ethernet Adapter"));
    }

    #[test]
    fn id_parser_does_not_attach_malformed_or_orphaned_subsystems() {
        let db = parse_ids(
            "1234 Example Vendor\n\t5678 Example Device\n\t\t1abc 2def Valid Subsystem\n\t\tzzzz 2def Invalid Vendor ID\n\t\t1abc xyz Invalid Device ID\n\t\t1abc 2def\n\nC 03 Display controller\n\t0001 Orphaned class entry\n",
        );
        assert_eq!(
            db.subsystem_products.get(&("1234".to_owned(), "5678".to_owned(), "1abc".to_owned(), "2def".to_owned())).map(String::as_str),
            Some("Valid Subsystem")
        );
        assert_eq!(db.subsystem_products.len(), 1);
        assert!(!db.products.contains_key(&("1234".to_owned(), "0001".to_owned())));
    }

    #[test]
    fn id_parser_resets_parent_context_on_vendor_transitions() {
        let db = parse_ids(
            "1234 First Vendor\n\t0001 First Device\n5678 Second Vendor\n\t0002 Second Device\n\t\t1111 2222 Second Subsystem\n",
        );
        assert!(db.products.contains_key(&("1234".to_owned(), "0001".to_owned())));
        assert!(db.products.contains_key(&("5678".to_owned(), "0002".to_owned())));
        assert_eq!(
            db.subsystem_products.get(&("5678".to_owned(), "0002".to_owned(), "1111".to_owned(), "2222".to_owned())).map(String::as_str),
            Some("Second Subsystem")
        );
        assert!(!db.subsystem_products.contains_key(&("1234".to_owned(), "0001".to_owned(), "1111".to_owned(), "2222".to_owned())));
    }
}
