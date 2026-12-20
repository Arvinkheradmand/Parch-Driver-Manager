use std::{
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::{host_command, quote};

const PCI_URL: &str = "https://pci-ids.ucw.cz/v2.2/pci.ids";
const USB_URL: &str = "https://www.linux-usb.org/usb.ids";
const AUTO_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);

fn cache_dir() -> PathBuf {
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("parch-driver-manager").join("databases")
}

fn is_regular_non_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
        .unwrap_or(false)
}

fn checksum_matches(path: &Path, manifest: &Path) -> bool {
    if !is_regular_non_symlink(path) || !is_regular_non_symlink(manifest) {
        return false;
    }
    let expected = match fs::read_to_string(manifest) {
        Ok(value) => value.split_whitespace().next().unwrap_or("").to_owned(),
        Err(_) => return false,
    };
    if expected.len() != 64 || !expected.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let Some(path_text) = path.to_str() else { return false; };
    let actual = host_command("sha256sum", &[path_text]);
    if !actual.status.success() {
        return false;
    }
    let digest = String::from_utf8_lossy(&actual.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_owned();
    digest == expected
}

fn cached_database_path(name: &str) -> Option<PathBuf> {
    if name != "pci.ids" && name != "usb.ids" {
        return None;
    }
    let dir = cache_dir();
    let current_path = dir.join(name);
    if is_regular_non_symlink(&current_path) {
        if let Ok(current) = fs::read_to_string(&current_path) {
            if valid_database(name, &current) {
                let manifest = dir.join(format!("{name}.sha256"));
                // Accept pre-manifest caches for backward compatibility. Every
                // successful refresh writes a checksum manifest.
                let manifest_state = fs::symlink_metadata(&manifest);
                let trusted = match manifest_state {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                    Ok(_) => checksum_matches(&current_path, &manifest),
                    Err(_) => false,
                };
                if trusted {
                    return Some(current_path);
                }
            }
        }
    }

    // Fall back only to a structurally valid previous generation whose
    // checksum matches the manifest written before the last replacement.
    let previous_path = dir.join(format!("{name}.previous"));
    if !is_regular_non_symlink(&previous_path) {
        return None;
    }
    let previous = fs::read_to_string(&previous_path).ok()?;
    if !valid_database(name, &previous) {
        return None;
    }
    let manifest = PathBuf::from(format!("{}.sha256", previous_path.display()));
    if checksum_matches(&previous_path, &manifest) {
        Some(previous_path)
    } else {
        None
    }
}

pub fn cached_database(name: &str) -> Option<String> {
    let path = cached_database_path(name)?;
    fs::read_to_string(path).ok().filter(|data| valid_database(name, data))
}

fn timestamp(path: &Path) -> u64 {
    fs::read_to_string(path).ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn valid_database(name: &str, data: &str) -> bool {
    if data.len() < 1024 || !data.is_char_boundary(data.len()) {
        return false;
    }
    let entries = data.lines().filter(|line| {
        let line = line.trim_start_matches('\t');
        let mut parts = line.split_whitespace();
        let id = parts.next().unwrap_or("");
        id.len() == 4 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) && parts.next().is_some()
    }).count();
    match name {
        "pci.ids" => entries >= 100,
        "usb.ids" => entries >= 50,
        _ => false,
    }
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| "Invalid database cache path".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| format!("Cannot create database cache: {error}"))?;
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    let _ = fs::remove_file(&temp);
    let mut file = OpenOptions::new().write(true).create_new(true).open(&temp)
        .map_err(|error| format!("Cannot create temporary database file: {error}"))?;
    let result = (|| {
        file.write_all(data).map_err(|error| format!("Cannot write database cache: {error}"))?;
        file.sync_all().map_err(|error| format!("Cannot sync database cache: {error}"))?;
        fs::rename(&temp, path).map_err(|error| format!("Cannot publish updated database: {error}"))?;
        if let Ok(directory) = File::open(parent) {
            let _ = directory.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn preserve_previous_database(name: &str, destination: &Path) -> Result<(), String> {
    if !destination.exists() {
        return Ok(());
    }
    if !is_regular_non_symlink(destination) {
        return Err(format!("The existing {name} database is not a regular file"));
    }

    let previous = fs::read(destination)
        .map_err(|error| format!("Cannot read the existing {name} database before replacement: {error}"))?;
    let previous_text = std::str::from_utf8(&previous)
        .map_err(|_| format!("The existing {name} database is not valid UTF-8"))?;
    if !valid_database(name, previous_text) {
        // A corrupt cache is not a last-known-good copy. Keep it untouched until
        // the newly downloaded and validated database is ready to replace it.
        return Ok(());
    }

    let previous_path = PathBuf::from(format!("{}.previous", destination.display()));
    atomic_write(&previous_path, &previous)
        .map_err(|error| format!("Cannot preserve the last-known-good {name} database: {error}"))?;

    let checksum = host_command("sha256sum", &[previous_path.to_str().unwrap_or("")]);
    if !checksum.status.success() {
        return Err(format!("Cannot verify the preserved {name} database"));
    }
    let digest = String::from_utf8_lossy(&checksum.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_owned();
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("Invalid checksum for the preserved {name} database"));
    }
    let checksum_path = PathBuf::from(format!("{}.sha256", previous_path.display()));
    atomic_write(&checksum_path, format!("{digest}  {}\n", previous_path.file_name().unwrap_or_default().to_string_lossy()).as_bytes())?;
    Ok(())
}

fn download_database(name: &str, url: &str) -> Result<usize, String> {
    let dir = cache_dir();
    fs::create_dir_all(&dir).map_err(|error| format!("Cannot create database cache: {error}"))?;
    let destination = dir.join(name);
    let temporary = dir.join(format!("{name}.download-{}", std::process::id()));
    let _ = fs::remove_file(&temporary);

    let output = host_command("curl", &[
        "--fail", "--location", "--silent", "--show-error",
        "--connect-timeout", "5", "--max-time", "25", "--max-filesize", "33554432",
        "--proto", "=https", "--proto-redir", "=https", "--tlsv1.2",
        "--output", temporary.to_str().unwrap_or(""),
        url,
    ]);
    if !output.status.success() {
        let curl_detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let fallback = host_command("wget", &[
            "--https-only", "--timeout=25", "--tries=1", "--quota=32m",
            "--output-document", temporary.to_str().unwrap_or(""),
            url,
        ]);
        if !fallback.status.success() {
            let _ = fs::remove_file(&temporary);
            let wget_detail = String::from_utf8_lossy(&fallback.stderr).trim().to_owned();
            let detail = [curl_detail, wget_detail].into_iter().filter(|value| !value.is_empty()).collect::<Vec<_>>().join("; ");
            return Err(if detail.is_empty() {
                format!("Download failed for {name}; install curl or wget on the host and check HTTPS access")
            } else {
                format!("Download failed for {name}: {detail}")
            });
        }
    }

    let downloaded_size = match fs::metadata(&temporary) {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            let _ = fs::remove_file(&temporary);
            return Err(format!("Cannot inspect downloaded {name}: {error}"));
        }
    };
    if downloaded_size > 32 * 1024 * 1024 {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Downloaded {name} exceeded the 32 MiB safety limit"));
    }
    let data = fs::read(&temporary).map_err(|error| format!("Cannot read downloaded {name}: {error}"))?;
    if !valid_database(name, std::str::from_utf8(&data).unwrap_or("")) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Downloaded {name} failed structural validation; the existing database was kept"));
    }
    let size = data.len();
    let digest_output = host_command("sha256sum", &[temporary.to_str().unwrap_or("")]);
    if !digest_output.status.success() {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Could not calculate SHA-256 for downloaded {name}"));
    }
    let digest = String::from_utf8_lossy(&digest_output.stdout).split_whitespace().next().unwrap_or("").to_owned();
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Invalid SHA-256 result for downloaded {name}"));
    }
    let file = OpenOptions::new().write(true).open(&temporary)
        .map_err(|error| format!("Cannot verify downloaded {name}: {error}"))?;
    file.sync_all().map_err(|error| format!("Cannot sync downloaded {name}: {error}"))?;
    drop(file);
    preserve_previous_database(name, &destination)?;
    fs::rename(&temporary, &destination)
        .map_err(|error| format!("Cannot atomically replace {name}: {error}"))?;
    let digest_path = dir.join(format!("{name}.sha256"));
    if let Err(error) = atomic_write(&digest_path, format!("{digest}  {name}\n").as_bytes()) {
        let previous_path = PathBuf::from(format!("{}.previous", destination.display()));
        let rollback = if previous_path.is_file() {
            match fs::read(&previous_path) {
                Err(read_error) => Err(format!("cannot read previous database: {read_error}")),
                Ok(previous_data) => match std::str::from_utf8(&previous_data) {
                    Err(_) => Err("previous database is not valid UTF-8".into()),
                    Ok(previous_text) if !valid_database(name, previous_text) => {
                        Err("previous database failed structural validation".into())
                    }
                    Ok(_) => {
                        let previous_manifest = PathBuf::from(format!("{}.sha256", previous_path.display()));
                        let expected = fs::read_to_string(previous_manifest)
                            .ok()
                            .and_then(|value| value.split_whitespace().next().map(str::to_owned))
                            .unwrap_or_default();
                        let actual = host_command("sha256sum", &[previous_path.to_str().unwrap_or("")]);
                        let actual_digest = if actual.status.success() {
                            String::from_utf8_lossy(&actual.stdout).split_whitespace().next().unwrap_or("").to_owned()
                        } else {
                            String::new()
                        };
                        if expected.len() == 64 && expected == actual_digest {
                            atomic_write(&destination, &previous_data)
                        } else {
                            Err("previous database checksum could not be verified".into())
                        }
                    }
                },
            }
        } else {
            fs::remove_file(&destination).map_err(|remove_error| format!("cannot remove unverified new database: {remove_error}"))
        };
        if rollback.is_err() {
            let _ = fs::remove_file(&destination);
        }
        return Err(format!(
            "Could not persist the SHA-256 manifest for {name}: {error}. Previous database rollback: {}",
            if rollback.is_ok() { "succeeded" } else { "failed" }
        ));
    }
    if let Ok(directory) = File::open(&dir) {
        let _ = directory.sync_all();
    }
    Ok(size)
}

fn database_metadata(name: &str, source: &str) -> String {
    let cached_path = cached_database_path(name);
    let available = cached_path.is_some();
    let path = cached_path.unwrap_or_else(|| cache_dir().join(name));
    let size = fs::metadata(&path).map(|metadata| metadata.len()).unwrap_or(0);
    let modified = fs::metadata(&path).ok()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let digest = if available {
        fs::read_to_string(PathBuf::from(format!("{}.sha256", path.display())))
            .ok()
            .and_then(|value| value.split_whitespace().next().map(str::to_owned))
            .unwrap_or_default()
    } else {
        String::new()
    };
    format!(
        "{{\"name\":{},\"source\":{},\"size_bytes\":{},\"updated_at\":{},\"sha256\":{},\"available\":{}}}",
        quote(name), quote(source), size, modified, quote(&digest), available
    )
}

fn system_database_path(name: &str) -> String {
    let candidates: &[&str] = match name {
        "pci.ids" => &[
            "/run/host/usr/share/hwdata/pci.ids",
            "/run/host/usr/share/misc/pci.ids",
            "/run/host/usr/share/pci.ids",
            "/run/host/var/lib/pciutils/pci.ids",
            "/usr/share/hwdata/pci.ids",
            "/usr/share/misc/pci.ids",
            "/usr/share/pci.ids",
            "/var/lib/pciutils/pci.ids",
        ],
        "usb.ids" => &[
            "/run/host/usr/share/hwdata/usb.ids",
            "/run/host/usr/share/misc/usb.ids",
            "/run/host/usr/share/usb.ids",
            "/usr/share/hwdata/usb.ids",
            "/usr/share/misc/usb.ids",
            "/usr/share/usb.ids",
        ],
        _ => return String::new(),
    };
    candidates.iter().find(|path| Path::new(path).is_file()).copied().unwrap_or("").to_owned()
}

fn system_database_metadata(name: &str) -> String {
    let path = system_database_path(name);
    format!(
        "{{\"name\":{},\"path\":{},\"available\":{}}}",
        quote(name), quote(&path), !path.is_empty()
    )
}

pub fn status_json() -> String {
    format!(
        "{{\"ok\":true,\"pci\":{},\"usb\":{},\"system_pci\":{},\"system_usb\":{}}}",
        database_metadata("pci.ids", PCI_URL),
        database_metadata("usb.ids", USB_URL),
        system_database_metadata("pci.ids"),
        system_database_metadata("usb.ids")
    )
}

pub fn refresh_json(force: bool) -> String {
    let dir = cache_dir();
    let attempt_path = dir.join("last-attempt");
    let result_path = dir.join("last-result");
    let previous_attempt = timestamp(&attempt_path);
    let previous_failed = fs::read_to_string(&result_path).map(|value| value.trim() == "error").unwrap_or(false);
    let interval = if previous_failed { RETRY_INTERVAL } else { AUTO_INTERVAL };
    let current = now();
    let cache_missing = cached_database("pci.ids").is_none() || cached_database("usb.ids").is_none();

    if !force && !cache_missing && previous_attempt > 0 && current.saturating_sub(previous_attempt) < interval.as_secs() {
        return format!(
            "{{\"ok\":true,\"updated\":false,\"message\":{},\"pci\":{},\"usb\":{}}}",
            quote("Hardware ID databases are up to date; automatic refresh is not due yet."),
            database_metadata("pci.ids", PCI_URL),
            database_metadata("usb.ids", USB_URL)
        );
    }

    let pci = download_database("pci.ids", PCI_URL);
    let usb = download_database("usb.ids", USB_URL);
    let updated = pci.is_ok() || usb.is_ok();
    let ok = pci.is_ok() && usb.is_ok();
    let message = match (&pci, &usb) {
        (Ok(pci_size), Ok(usb_size)) => format!("Hardware ID databases updated (PCI: {pci_size} bytes, USB: {usb_size} bytes)."),
        (Err(pci_error), Err(usb_error)) => format!("{pci_error}; {usb_error}"),
        (Err(error), Ok(_)) => format!("USB database updated, but PCI update failed: {error}"),
        (Ok(_), Err(error)) => format!("PCI database updated, but USB update failed: {error}"),
    };

    let _ = atomic_write(&attempt_path, current.to_string().as_bytes());
    let _ = atomic_write(&result_path, if ok { b"ok" } else { b"error" });

    format!(
        "{{\"ok\":{},\"updated\":{},\"message\":{},\"pci\":{},\"usb\":{}}}",
        ok, updated, quote(&message),
        database_metadata("pci.ids", PCI_URL),
        database_metadata("usb.ids", USB_URL)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_html_and_truncated_downloads() {
        assert!(!valid_database("pci.ids", "<html>error</html>"));
        assert!(!valid_database("usb.ids", "not a database"));
    }

    #[test]
    fn accepts_structurally_valid_database_samples() {
        let mut pci = String::from("8086  Intel Corporation\n");
        let mut usb = String::from("1234  Example USB Vendor\n");
        for index in 0..150 {
            pci.push_str(&format!("\t{:04x}  Example PCI Device {index}\n", index));
        }
        for index in 0..80 {
            usb.push_str(&format!("\t{:04x}  Example USB Device {index}\n", index));
        }
        assert!(valid_database("pci.ids", &pci));
        assert!(valid_database("usb.ids", &usb));
    }

    #[test]
    fn cache_file_validation_rejects_symbolic_links() {
        use std::{env, os::unix::fs::symlink};
        let root = env::temp_dir().join(format!("pdm-database-test-{}-{}", std::process::id(), now()));
        fs::create_dir_all(&root).unwrap();
        let regular = root.join("regular.ids");
        fs::write(&regular, "safe").unwrap();
        let link = root.join("linked.ids");
        symlink(&regular, &link).unwrap();
        assert!(is_regular_non_symlink(&regular));
        assert!(!is_regular_non_symlink(&link));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_known_database_names_are_exposed() {
        assert!(cached_database("../settings.ini").is_none());
    }
}

#[cfg(test)]
mod validation_tests {
    use super::*;

    fn synthetic_database(entries: usize) -> String {
        (0..entries)
            .map(|index| format!("{index:04x}  Synthetic hardware entry with enough descriptive text to resemble an ID database record\n"))
            .collect::<Vec<_>>()
            .join("")
    }

    #[test]
    fn pci_and_usb_database_validation_uses_distinct_entry_thresholds() {
        let pci = synthetic_database(100);
        let usb = synthetic_database(50);
        assert!(valid_database("pci.ids", &pci));
        assert!(!valid_database("pci.ids", &synthetic_database(99)));
        assert!(valid_database("usb.ids", &usb));
        assert!(!valid_database("usb.ids", &synthetic_database(49)));
    }

    #[test]
    fn database_validation_rejects_unknown_names_and_short_content() {
        let data = synthetic_database(120);
        assert!(!valid_database("unknown.ids", &data));
        assert!(!valid_database("pci.ids", "8086 Intel\\n"));
        assert!(!valid_database("usb.ids", "0bda Realtek\\n"));
    }
}
