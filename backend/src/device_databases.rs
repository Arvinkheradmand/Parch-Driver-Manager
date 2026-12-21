use std::{
    env, fs::{self, File, OpenOptions}, io::Write,
    path::{Path, PathBuf}, process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use super::quote;

struct Spec { name: &'static str, url: &'static str, kind: &'static str, minimum: usize }

const SPECS: &[Spec] = &[
    Spec { name: "pnp.ids", url: "https://raw.githubusercontent.com/vcrhonek/hwdata/master/pnp.ids", kind: "pnp", minimum: 100 },
    Spec { name: "iab.txt", url: "https://raw.githubusercontent.com/vcrhonek/hwdata/master/iab.txt", kind: "iab", minimum: 100 },
    Spec { name: "oui.txt", url: "https://standards-oui.ieee.org/oui/oui.txt", kind: "oui", minimum: 500 },
];

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const REFRESH_INTERVAL: u64 = 24 * 60 * 60;

fn cache_dir() -> PathBuf {
    let base = env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("parch-driver-manager").join("device-databases")
}

fn run(program: &str, args: &[&str]) -> std::process::Output {
    if env::var_os("FLATPAK_ID").is_some() {
        let mut values = vec!["--host", program];
        values.extend_from_slice(args);
        Command::new("flatpak-spawn").args(values).output().unwrap_or_else(|_| {
            Command::new("sh").arg("-c").arg("exit 127").output().expect("shell exists")
        })
    } else {
        Command::new(program).args(args).output().unwrap_or_else(|_| {
            Command::new("sh").arg("-c").arg("exit 127").output().expect("shell exists")
        })
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn valid(spec: &Spec, data: &str) -> bool {
    if data.len() < 1024 || data.len() as u64 > MAX_BYTES { return false; }
    let count = match spec.kind {
        "pnp" => data.lines().filter(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') { return false; }
            let mut fields = line.split_whitespace();
            let id = fields.next().unwrap_or("");
            id.len() == 3 && id.bytes().all(|b| b.is_ascii_alphanumeric()) && fields.next().is_some()
        }).count(),
        "sdio" => data.lines().filter(|line| {
            let line = line.trim_start_matches('\t').trim();
            if line.is_empty() || line.starts_with('#') { return false; }
            let id = line.split_whitespace().next().unwrap_or("");
            id.len() == 4 && id.bytes().all(|b| b.is_ascii_hexdigit())
        }).count(),
        "oui" | "iab" => data.lines().filter(|line| line.contains("(hex)") || line.contains("(base 16)")).count(),
        _ => return false,
    };
    count >= spec.minimum
}

fn cache_path(spec: &Spec) -> PathBuf { cache_dir().join(spec.name) }

fn system_path(spec: &Spec) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("/run/host/usr/share/hwdata").join(spec.name),
        PathBuf::from("/run/host/usr/share/misc").join(spec.name),
        PathBuf::from("/run/host/usr/share").join(spec.name),
        PathBuf::from("/usr/share/hwdata").join(spec.name),
        PathBuf::from("/usr/share/misc").join(spec.name),
        PathBuf::from("/usr/share").join(spec.name),
        PathBuf::from("/var/lib/hwdata").join(spec.name),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

fn read_valid(path: &Path, spec: &Spec) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BYTES { return None; }
    let data = fs::read_to_string(path).ok()?;
    valid(spec, &data).then_some(data)
}

fn checksum(path: &Path) -> Option<String> {
    let output = run("sha256sum", &[path.to_str()?]);
    if !output.status.success() { return None; }
    let digest = String::from_utf8_lossy(&output.stdout).split_whitespace().next()?.to_owned();
    (digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digest)
}

fn checksum_verified(path: &Path, manifest: &Path) -> bool {
    let expected = fs::read_to_string(manifest).ok()
        .and_then(|value| value.split_whitespace().next().map(str::to_owned));
    match (expected, checksum(path)) {
        (Some(expected), Some(actual)) => expected == actual,
        _ => false,
    }
}

fn cached(spec: &Spec) -> Option<String> {
    let current = cache_path(spec);
    if read_valid(&current, spec).is_some()
        && checksum_verified(&current, &cache_dir().join(format!("{}.sha256", spec.name))) {
        return read_valid(&current, spec);
    }
    let previous = PathBuf::from(format!("{}.previous", current.display()));
    let previous_manifest = PathBuf::from(format!("{}.sha256", previous.display()));
    if read_valid(&previous, spec).is_some() && checksum_verified(&previous, &previous_manifest) {
        return read_valid(&previous, spec);
    }
    system_path(spec).and_then(|path| read_valid(&path, spec))
}

fn timestamp(path: &Path) -> u64 {
    fs::read_to_string(path).ok().and_then(|value| value.trim().parse().ok()).unwrap_or(0)
}

fn atomic_write(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| "Invalid database cache path".to_owned())?;
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create database cache: {e}"))?;
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)
        .map_err(|e| format!("Cannot create temporary database: {e}"))?;
    let result = (|| {
        file.write_all(data).map_err(|e| format!("Cannot write database: {e}"))?;
        file.sync_all().map_err(|e| format!("Cannot sync database: {e}"))?;
        fs::rename(&temporary, path).map_err(|e| format!("Cannot publish database: {e}"))?;
        if let Ok(directory) = File::open(parent) { let _ = directory.sync_all(); }
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result
}

fn metadata(spec: &Spec) -> String {
    let current = cache_path(spec);
    let previous = PathBuf::from(format!("{}.previous", current.display()));
    let current_ok = read_valid(&current, spec).is_some()
        && checksum_verified(&current, &cache_dir().join(format!("{}.sha256", spec.name)));
    let previous_ok = read_valid(&previous, spec).is_some()
        && checksum_verified(&previous, &PathBuf::from(format!("{}.sha256", previous.display())));
    let system = system_path(spec).filter(|path| read_valid(path, spec).is_some());
    let (path, available) = if current_ok {
        (current, true)
    } else if previous_ok {
        (previous, true)
    } else if let Some(path) = system {
        (path, true)
    } else {
        (current, false)
    };
    let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let updated = fs::metadata(&path).ok().and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|t| t.as_secs()).unwrap_or(0);
    format!("{{\"name\":{},\"source\":{},\"size_bytes\":{},\"updated_at\":{},\"available\":{}}}",
        quote(spec.name), quote(spec.url), size, updated, available)
}


pub fn pnp_vendor_name(id: &str) -> Option<String> {
    let normalized = id.trim().to_ascii_uppercase();
    if normalized.len() != 3 || !normalized.bytes().all(|b| b.is_ascii_alphanumeric()) { return None; }
    let spec = SPECS.iter().find(|item| item.kind == "pnp")?;
    let data = cached(spec)?;
    data.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let key = fields.next()?;
        if key.eq_ignore_ascii_case(&normalized) {
            let name = fields.collect::<Vec<_>>().join(" ");
            if name.is_empty() { None } else { Some(name) }
        } else { None }
    })
}


pub fn oui_vendor_name(mac: &str) -> Option<String> {
    let prefix = mac.split(':').take(3).collect::<Vec<_>>().join("").to_ascii_uppercase();
    if prefix.len() != 6 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
    let oui_spec = SPECS.iter().find(|item| item.kind == "oui")?;
    if let Some(oui_data) = cached(oui_spec) {
        if let Some(name) = oui_data.lines().find_map(|line| {
            let (assignment, name) = line.split_once("(hex)")?;
            let normalized = assignment.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_ascii_uppercase();
            if normalized.ends_with(&prefix) {
                let value = name.trim();
                if value.is_empty() { None } else { Some(value.to_owned()) }
            } else { None }
        }) { return Some(name); }
    }
    let iab_spec = SPECS.iter().find(|item| item.kind == "iab")?;
    let iab_data = cached(iab_spec)?;
    iab_data.lines().find_map(|line| {
        let (assignment, name) = line.split_once("(hex)")?;
        let normalized = assignment.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_ascii_uppercase();
        if normalized.ends_with(&prefix) {
            let value = name.trim();
            if value.is_empty() { None } else { Some(value.to_owned()) }
        } else { None }
    })
}

pub fn status_json() -> String {
    format!("{{{}}}", SPECS.iter().map(|spec| format!("{}:{}", quote(spec.kind), metadata(spec))).collect::<Vec<_>>().join(","))
}

fn download(spec: &Spec) -> Result<usize, String> {
    let destination = cache_path(spec);
    let parent = destination.parent().ok_or_else(|| "Invalid database cache path".to_owned())?;
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create database cache: {e}"))?;
    let temporary = parent.join(format!("{}.download-{}", spec.name, std::process::id()));
    let _ = fs::remove_file(&temporary);
    let output_path = temporary.to_str().unwrap_or("");
    let output = run("curl", &[
        "--fail", "--location", "--silent", "--show-error",
        "--connect-timeout", "5", "--max-time", "40", "--max-filesize", "33554432",
        "--proto", "=https", "--proto-redir", "=https", "--tlsv1.2",
        "--output", output_path, spec.url,
    ]);
    if !output.status.success() {
        let curl_detail = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let fallback = run("wget", &[
            "--https-only", "--timeout=40", "--tries=1", "--quota=32m",
            "--output-document", output_path, spec.url,
        ]);
        if !fallback.status.success() {
            let _ = fs::remove_file(&temporary);
            let wget_detail = String::from_utf8_lossy(&fallback.stderr).trim().to_owned();
            let detail = [curl_detail, wget_detail].into_iter().filter(|value| !value.is_empty()).collect::<Vec<_>>().join("; ");
            return Err(if detail.is_empty() { format!("Download failed for {}", spec.name) } else { detail });
        }
    }
    let meta = fs::metadata(&temporary).map_err(|e| format!("Cannot inspect {}: {e}", spec.name))?;
    if meta.len() > MAX_BYTES { let _ = fs::remove_file(&temporary); return Err(format!("{} exceeds the size limit", spec.name)); }
    let data = fs::read(&temporary).map_err(|e| format!("Cannot read {}: {e}", spec.name))?;
    let text = std::str::from_utf8(&data).map_err(|_| format!("{} is not valid UTF-8", spec.name))?;
    if !valid(spec, text) { let _ = fs::remove_file(&temporary); return Err(format!("{} failed structural validation", spec.name)); }
    let size = data.len();
    let downloaded_digest = checksum(&temporary).ok_or_else(|| format!("Cannot calculate SHA-256 for {}", spec.name))?;
    let previous_path = PathBuf::from(format!("{}.previous", destination.display()));
    if let Some(previous) = read_valid(&destination, spec) {
        atomic_write(&previous_path, previous.as_bytes())?;
        let previous_digest = checksum(&previous_path).ok_or_else(|| format!("Cannot verify previous {}", spec.name))?;
        atomic_write(&PathBuf::from(format!("{}.sha256", previous_path.display())), previous_digest.as_bytes())?;
    }
    fs::rename(&temporary, &destination).map_err(|e| format!("Cannot replace {}: {e}", spec.name))?;
    if let Err(error) = atomic_write(&parent.join(format!("{}.sha256", spec.name)), downloaded_digest.as_bytes()) {
        let rollback = if read_valid(&previous_path, spec).is_some()
            && checksum_verified(&previous_path, &PathBuf::from(format!("{}.sha256", previous_path.display()))) {
            fs::read(&previous_path).and_then(|bytes| fs::write(&destination, bytes))
        } else {
            fs::remove_file(&destination)
        };
        return Err(format!("Cannot persist checksum for {}: {error}; rollback {}",
            spec.name, if rollback.is_ok() { "succeeded" } else { "failed" }));
    }
    atomic_write(&parent.join(format!("{}.updated", spec.name)), now().to_string().as_bytes())?;
    Ok(size)
}

pub fn refresh_json(force: bool) -> String {
    let mut updated = false;
    let mut failures = Vec::new();
    for spec in SPECS {
        let stamp = cache_dir().join(format!("{}.updated", spec.name));
        let due = force || cached(spec).is_none() || now().saturating_sub(timestamp(&stamp)) >= REFRESH_INTERVAL;
        if due {
            match download(spec) {
                Ok(_) => updated = true,
                Err(error) => failures.push(format!("{}: {}", spec.name, error)),
            }
        }
    }
    let ok = failures.is_empty();
    let message = if ok {
        if updated { "Additional hardware identification databases updated.".to_owned() }
        else { "Additional hardware identification databases are up to date.".to_owned() }
    } else {
        format!("Some additional databases could not be updated: {}", failures.join("; "))
    };
    let fields = SPECS.iter().map(|spec| format!("{}:{}", quote(spec.kind), metadata(spec))).collect::<Vec<_>>().join(",");
    format!("{{\"ok\":{},\"updated\":{},\"message\":{},{} }}", ok, updated, quote(&message), fields)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pnp_database_requires_three_character_ids() {
        let spec = SPECS.iter().find(|s| s.kind == "pnp").unwrap();
        let sample = format!("{}{}", "ABC Example manufacturer\n".repeat(100), "AB Invalid\n");
        assert!(valid(spec, &sample));
        assert!(!valid(spec, "AB Invalid\n".repeat(100).as_str()));
    }

    #[test]
    fn iab_database_requires_registry_records() {
        let spec = SPECS.iter().find(|s| s.kind == "iab").unwrap();
        assert!(valid(spec, &format!("{}","00-00-00-00-0   (hex) Example Vendor\n".repeat(100))));
        assert!(!valid(spec, &format!("{}","random text\n".repeat(100))));
    }

    #[test]
    fn oui_database_requires_registry_records() {
        let spec = SPECS.iter().find(|s| s.kind == "oui").unwrap();
        assert!(valid(spec, &format!("{}","00-00-00   (hex) Example Vendor\n".repeat(500))));
        assert!(!valid(spec, &format!("{}","random text\n".repeat(500))));
    }
}
