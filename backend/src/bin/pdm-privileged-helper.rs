use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
    process::{Command, ExitCode},
};

fn allowed_package(name: &str) -> bool {
    matches!(name,
        "nvidia-open-dkms" | "nvidia-utils" | "nvidia-settings" | "nvidia-prime" | "nvidia-580xx-dkms" |
        "mesa" | "xf86-video-amdgpu" | "vulkan-radeon" | "vulkan-intel" | "intel-ucode" | "amd-ucode" | "linux-firmware" |
        "networkmanager" | "nm-connection-editor" | "iwd" | "broadcom-wl-dkms" | "rtl8821ce-dkms-git" |
        "pipewire" | "pipewire-alsa" | "pipewire-pulse" | "wireplumber" |
        "bluez" | "bluez-utils" | "bluedevil" | "blueman" | "parch-bluetooth" |
        "cups" | "cups-filters" | "ipp-usb" | "gutenprint" | "hplip" | "sane" | "sane-airscan"
    )
}

fn allowed_service(name: &str) -> bool {
    matches!(name, "bluetooth.service" | "NetworkManager.service" | "cups.service")
}

fn allowed_module_load(name: &str) -> bool {
    matches!(name, "wl" | "8821ce" | "btusb" | "nvidia" | "amdgpu")
}

fn allowed_module_unload(name: &str) -> bool {
    matches!(name, "wl" | "8821ce")
}

fn run(program: &str, args: &[String]) -> ExitCode {
    match Command::new(program).args(args).status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => {
            eprintln!("{program} exited with status {status}");
            ExitCode::from(status.code().unwrap_or(1).clamp(1, 255) as u8)
        }
        Err(error) => {
            eprintln!("Cannot execute {program}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn write_blacklist() -> ExitCode {
    let mut data = Vec::new();
    if let Err(error) = io::stdin().take(65_537).read_to_end(&mut data) {
        eprintln!("Cannot read module configuration: {error}");
        return ExitCode::FAILURE;
    }
    if data.len() > 65_536 {
        eprintln!("Module configuration is too large");
        return ExitCode::FAILURE;
    }
    let text = match std::str::from_utf8(&data) {
        Ok(value) => value,
        Err(_) => {
            eprintln!("Module configuration is not valid UTF-8");
            return ExitCode::FAILURE;
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() != 2 || fields[0] != "blacklist" || !allowed_module_unload(fields[1]) {
            eprintln!("Only the supported Wi-Fi module blacklist entries are permitted");
            return ExitCode::FAILURE;
        }
    }

    let directory = Path::new("/etc/modprobe.d");
    if !directory.is_dir() {
        eprintln!("The modprobe configuration directory is unavailable");
        return ExitCode::FAILURE;
    }
    let target = directory.join("parch-dm-blacklist.conf");
    if let Ok(metadata) = fs::symlink_metadata(&target) {
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            eprintln!("Refusing to replace a non-regular module configuration file");
            return ExitCode::FAILURE;
        }
    }
    let temporary = directory.join(format!(".parch-dm-blacklist.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let mut file = match OpenOptions::new().write(true).create_new(true).mode(0o644).open(&temporary) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("Cannot create temporary module configuration: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = file.write_all(&data).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&temporary);
        eprintln!("Cannot write module configuration: {error}");
        return ExitCode::FAILURE;
    }
    drop(file);
    if let Err(error) = fs::set_permissions(&temporary, fs::Permissions::from_mode(0o644))
        .and_then(|_| fs::rename(&temporary, &target))
    {
        let _ = fs::remove_file(&temporary);
        eprintln!("Cannot atomically publish module configuration: {error}");
        return ExitCode::FAILURE;
    }
    if let Ok(directory) = fs::File::open(directory) {
        let _ = directory.sync_all();
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let Some(operation) = args.next() else {
        eprintln!("A supported administrative operation is required");
        return ExitCode::FAILURE;
    };
    let rest = args.collect::<Vec<_>>();
    match operation.as_str() {
        "pacman-install" | "pacman-remove" => {
            if rest.is_empty() || rest.len() > 1000 || !rest.iter().all(|name| allowed_package(name)) {
                eprintln!("Invalid package operation or package name");
                return ExitCode::FAILURE;
            }
            let mut pacman_args = if operation == "pacman-install" {
                vec!["-S".to_owned(), "--needed".to_owned(), "--noconfirm".to_owned()]
            } else {
                vec!["-R".to_owned(), "--noconfirm".to_owned()]
            };
            pacman_args.extend(rest);
            run("/usr/bin/pacman", &pacman_args)
        }
        "service-enable" | "service-disable" => {
            if rest.len() != 1 || !allowed_service(&rest[0]) {
                eprintln!("Unsupported service operation");
                return ExitCode::FAILURE;
            }
            let action = if operation == "service-enable" { "enable" } else { "disable" };
            let service_args = vec![action.to_owned(), "--now".to_owned(), rest[0].clone()];
            run("/usr/bin/systemctl", &service_args)
        }
        "module-load" | "module-unload" => {
            if rest.len() != 1 || !(if operation == "module-unload" { allowed_module_unload(&rest[0]) } else { allowed_module_load(&rest[0]) }) {
                eprintln!("Unsupported kernel module operation");
                return ExitCode::FAILURE;
            }
            let module_args = if operation == "module-unload" {
                vec!["-r".to_owned(), rest[0].clone()]
            } else {
                vec![rest[0].clone()]
            };
            run("/usr/bin/modprobe", &module_args)
        }
        "write-blacklist" if rest.is_empty() => write_blacklist(),
        _ => {
            eprintln!("Administrative operation is not allowed");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names_are_restricted() {
        assert!(allowed_package("nvidia-open-dkms"));
        assert!(allowed_package("intel-ucode"));
        assert!(allowed_package("amd-ucode"));
        assert!(allowed_package("linux-firmware"));
        assert!(allowed_package("networkmanager"));
        assert!(allowed_package("cups"));
        assert!(allowed_package("gutenprint"));
        assert!(allowed_package("hplip"));
        assert!(allowed_package("sane"));
        assert!(allowed_package("sane-airscan"));
        assert!(!allowed_package("../pacman.conf"));
        assert!(!allowed_package("--config"));
        assert!(!matches!("ssh.service", "bluetooth.service" | "NetworkManager.service" | "cups.service"));
        assert!(!allowed_package("bash"));
    }

    #[test]
    fn service_allowlist_is_explicit() {
        assert!(allowed_service("cups.service"));
        assert!(allowed_service("bluetooth.service"));
        assert!(!allowed_service("ssh.service"));
        assert!(!allowed_service("systemd.service"));
    }

    #[test]
    fn only_profile_managed_modules_are_allowed() {
        assert!(allowed_module_unload("wl"));
        assert!(allowed_module_unload("8821ce"));
        assert!(!allowed_module_unload("btusb"));
        assert!(!allowed_module_unload("nvidia"));
        assert!(allowed_module_load("nvidia"));
    }
}
