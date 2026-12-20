# Parch Driver Manager 2

Native driver-management application for Parch Linux and compatible Arch-based systems. The interface is C++20/GTK4/Libadwaita; hardware discovery, package operations and backup handling live in a small Rust static library. The application has no Python runtime dependency and the Rust core has no third-party crate dependencies.

## Preserved application areas

- GPU, Network, Audio and Bluetooth hardware discovery and driver profiles
- Install/remove driver profiles, enable/disable kernel modules and confirmation prompts
- Hardware and operating-system information
- Driver package backups, restore and delete
- Activity log, progress feedback and background execution for privileged operations
- English/Persian interface direction and persistent language preference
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
