# Parch Driver Manager 2

Native driver-management application for Parch Linux and compatible Arch-based systems. The interface is C++20/GTK4/Libadwaita; hardware discovery, package operations and backup handling live in a small Rust static library. The application has no Python runtime dependency and the Rust core has no third-party crate dependencies.

## Preserved application areas

- GPU, Network, Audio and Bluetooth hardware discovery and driver profiles
- Install/remove driver profiles, enable/disable kernel modules and confirmation prompts
- Hardware and operating-system information
- Driver package backups, restore and delete
- Activity log, progress feedback and background execution for privileged operations
- English/Persian interface direction and persistent language preference
- Native GTK4/Libadwaita layout kept visually aligned with the original Python UI, including its 720 px adaptive split-view breakpoint and theme-checked symbolic icons
- Dedicated database page showing live PCI/USB cache metadata, source URLs, last refresh, and local SHA-256 fingerprints plus system-provided hwdata fallback paths
- Background work does not disable navigation; package-mutating transactions are serialized while independent views remain accessible
- Pending package transactions can be cancelled from the progress bar or by closing the window. An active pacman transaction is not forcibly killed, avoiding package database and filesystem corruption.
- Matching NetworkManager, iwd, BlueZ, PipeWire and WirePlumber services are activated with their profiles and can be enabled or disabled from the profile page; removal stops only services for packages actually being removed and restores prior service states if pacman fails
- Light, dark and system theme preferences
- Responsive Libadwaita split view and the existing Adwaita visual language

## Runtime and packaging

For users, prefer the Flatpak or AppImage release. Flatpak supplies the GTK4/Libadwaita runtime; AppImage bundles the GTK dependency closure. Neither requires the user to install a compiler, Rust, Python, GTK development headers or JSON-GLib development files. Driver changes still require the host's `pacman`, kernel tools and PolicyKit authentication, because those are host-system operations rather than application libraries.

Flatpak's host integration is intentionally narrow at the command layer: the Rust core invokes fixed host commands and never evaluates user-provided shell strings. The application requests host read access for hardware discovery and delegates package/module changes to `pkexec`.

### Flatpak

```bash
flatpak install flathub org.gnome.Platform//48 org.gnome.Sdk//48 org.freedesktop.Sdk.Extension.rust-stable//24.08
flatpak-builder --user --install --force-clean --repo=/tmp/pdm-repo /tmp/pdm-build packaging/com.parchlinux.DriverManager.yml
```

### Native development build (Arch-based)

```bash
sudo pacman -S --needed base-devel cmake cargo gtk4 libadwaita json-glib
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
sudo cmake --install build
```

### Tests

```bash
cargo test --manifest-path backend/Cargo.toml --offline
```

## Notes

- The app uses `pkexec` for privileged changes. It does not silently fall back to passwordless `sudo` or run package operations as root without an authorization prompt.
- Package profiles are for Arch-based distributions using pacman. Other distributions are detected for display where possible, but their package-management commands are not interchangeable.
- Driver installation can change kernel modules and initramfs. Review the confirmation prompt and keep a working recovery path before changing graphics drivers.

## License

GPL-3.0-only. See [LICENSE](LICENSE).

## Hardware identification databases

PCI and USB vendor/device names are resolved from the upstream PCI ID and USB ID databases:
- PCI IDs: https://pci-ids.ucw.cz/
- USB IDs: https://www.linux-usb.org/usb.ids

The application checks the cached database age in the background at startup and periodically while it is running. Successful refreshes are cached under the user's XDG cache directory and are used on the next hardware inventory refresh. The Settings menu also provides a manual refresh action. Downloads are restricted to HTTPS, have connection/total timeouts, are checked for plausible database structure, and replace the previous cache atomically only after validation. If the network is unavailable or a download is invalid, the last known-good cache is retained and the installed system hwdata files remain a fallback.

These ID databases provide names and identifiers, not a guarantee that a compatible driver package exists. Kernel modalias/module data and the host distribution's package repositories must be checked separately before recommending or installing anything. The application does not download executable driver installers from search results.


## Driver matching and package safety

The application deliberately keeps four different data sources separate:

- **PCI/USB ID names:** the upstream PCI ID and USB ID text databases are used only to translate numeric vendor/device IDs into readable names.
- **Running-kernel driver matching:** device modalias values are matched against the host's installed kernel module alias database with modprobe resolve-alias. Candidate module details and firmware requirements are inspected with modinfo; this is the relevant source for the currently installed kernel.
- **Firmware packages:** required firmware names come from module metadata. Existing files are checked on the host, and missing files are looked up in the pacman file database. A suggested package is not installed until the user reviews the resolved pacman transaction.
- The Databases page can synchronize pacman's repository file lists with `pacman -Fy`; this enables firmware package lookup without installing, upgrading or removing packages.
- **Package availability:** package names are checked against the configured pacman repositories and dependency plans are resolved by pacman. Known AUR-only driver profiles are labeled separately and link to their PKGBUILD for manual review; the application does not build or install AUR packages.
- **Package conflicts:** the planner checks resolved packages against installed-package conflict and replacement metadata. Transactions that could replace installed packages are blocked for manual resolution rather than silently accepting removals.
- **Shared profile packages:** removing a driver profile preserves packages still used by another installed profile. Dependency removal is never cascaded.
- **Legacy blacklist compatibility:** module state is read from both the Python-era `parch-dm-blacklist.conf` and the current manager file; enabling a module removes only its matching entry from both while preserving unrelated configuration.
- **Partial-upgrade protection:** individual package installations are blocked when pacman reports pending system upgrades. Complete a full system upgrade before installing a driver profile.
- **Disk-space preflight:** resolved package download and installed sizes are checked against free space in the package cache and system filesystem, with a safety margin, before a transaction can be confirmed.
- **DKMS readiness:** driver profiles that require DKMS include the matching running-kernel headers package in the reviewed installation plan when it can be identified.

LKDDb is a useful kernel-version support reference, but it is not a package repository and does not prove that a driver is available in the running kernel or the configured distribution repositories. The live module-alias database is used for current-kernel matching; LKDDb data must remain supplemental rather than an installation authority.

## Automatic database refresh

The application itself refreshes the PCI and USB ID caches. It checks on startup and then periodically while open; a successful cache is considered fresh for 24 hours, while failed updates are retried after one hour. Settings also has a manual update action. This runtime approach updates existing installations directly and does not depend on a GitHub Actions run or a new application release.

Each download uses a fixed HTTPS source, bounded connection and total timeouts, a 32 MiB size ceiling, structural validation, SHA-256 metadata, and an atomic replacement. A failed or invalid download leaves the last known-good file in place. The installed host hwdata files are the fallback when no cache is available.

## Transaction and recovery guarantees

Driver and firmware package actions show the resolved package list before confirmation. The reviewed plan expires after five minutes and is resolved again immediately before commit; if the package plan changes, the transaction is cancelled and must be reviewed again. Removal does not cascade-remove dependencies. Only packages available in configured official pacman repositories are eligible for these automatic actions.

Driver backups are versioned and checksummed. They contain a complete installed-package inventory for reference plus a separate restorable list of driver packages recognized by the application's profiles. Restore first validates the backup, resolves the package and dependency plan, checks installed-package conflicts and pending system upgrades, and displays the resulting package list for explicit confirmation. The plan is revalidated immediately before commit. Restoring a backup is **not** a full-system image restore: it does not restore arbitrary system files, package versions, bootloader configuration, or guarantee recovery from an unbootable kernel. Architecture and file integrity are checked before restore; a kernel mismatch is reported after package restoration.
