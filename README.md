# Parch Driver Manager 2

Native driver-management application for Parch Linux and compatible Arch-based systems. The interface is C++20/GTK4/Libadwaita; hardware discovery, package operations and backup handling live in a small Rust static library. The application has no Python runtime dependency and the Rust core has no third-party crate dependencies.

## Preserved application areas

- PCI and USB hardware inventory from sysfs, with vendor/device names resolved through validated `pci.ids` and `usb.ids` databases
- Automatic database refresh on startup and daily, with manual refresh, atomic replacement, SHA-256 verification and a retained known-good copy
- Upstream hardware IDs: [PCI ID Repository](https://pci-ids.ucw.cz/) and [Linux USB ID Repository](https://www.linux-usb.org/usb.ids); local `hwdata` copies are used as fallback. These databases identify devices; actual driver binding is read from sysfs and kernel module state.
- GPU inventory counts for dual/triple-adapter systems and per-device driver/module binding state
- Extended inventory for batteries and power supplies, thermal zones and cooling devices, individual hwmon channels, NVMe controllers, MTD flash, GPIO controllers, watchdogs, system LEDs and IIO sensors
- NVIDIA generation-aware profile selection: open modules are offered only when the detected model is recognized as Turing or newer; unknown generations fail closed, and legacy AUR packages are never installed automatically
- Package transaction preview using pacman's dependency resolver before confirmation; shared packages are retained during profile removal
- Module-state reporting from the effective modprobe configuration and `/sys/module`; global unload controls are blocked for shared and graphics-critical modules
- Kernel environment diagnostics for installed-kernel headers, registered DKMS modules and the detected initramfs generator
- Read-only kernel diagnostics with the loaded-module count and the latest warning-level messages from the current boot journal
- Read-only fwupd discovery showing whether the firmware update service is installed and how many supported devices it reports; firmware updates are not applied by the app
- Read-only health indicators for NetworkManager, Bluetooth and CUPS system services; service activation remains tied to the relevant driver-profile operation
- Versioned driver snapshots with package inventory, module configuration and SHA-256 integrity verification before restore
- Background hardware/package discovery so the GTK interface remains responsive
- English/Persian interface direction and persistent language preference
- Light, dark and system theme preferences
- Responsive Libadwaita split view and the existing Adwaita visual language

## Runtime and packaging

For systems where administrative changes are required, prefer the native Arch package: it installs the restricted Polkit helper and its time-limited authorization policy. Flatpak and AppImage remain portable UI builds and use per-operation host authentication. Flatpak supplies the GTK4/Libadwaita runtime; AppImage bundles the GTK dependency closure. Neither requires the user to install a compiler, Rust, Python, GTK development headers or JSON-GLib development files. Driver changes still require the host's `pacman`, kernel tools and PolicyKit authentication, because those are host-system operations rather than application libraries. Hardware discovery also uses host `pciutils` (`lspci`) and `usbutils` (`lsusb`); `curl` is used for online hardware-database refresh, while `rfkill` is optional and adds radio-block status.

Privileged native operations go through a dedicated helper with a strict allowlist for driver packages, selected services, supported module actions and the Parch-owned module configuration file. The Polkit action grants a temporary authorization for this helper only; it does not cache permission for arbitrary root commands. The native authorization window is short (about five minutes). Portable builds cannot install host Polkit policy and therefore request host authentication per operation.

### Flatpak

```bash
flatpak install flathub org.gnome.Platform//48 org.gnome.Sdk//48 org.freedesktop.Sdk.Extension.rust-stable//24.08
flatpak-builder --user --install --force-clean --repo=/tmp/pdm-repo /tmp/pdm-build packaging/com.parchlinux.DriverManager.yml
```

### Native development build (Arch-based)

```bash
sudo pacman -S --needed base-devel cmake cargo gettext gtk4 libadwaita json-glib polkit pciutils usbutils curl
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
sudo cmake --install build
```

### Tests

```bash
cargo test --manifest-path backend/Cargo.toml --offline --all-targets
```

## Hardware coverage boundaries

Inventory is assembled from interfaces exposed by the running Linux kernel and firmware, including sysfs, procfs, DMI/SMBIOS, PCI, USB, ACPI, DRM, hwmon, thermal, power-supply, and supported device classes. The amount of detail depends on the kernel, firmware, permissions, and installed host utilities; unavailable fields remain unknown rather than being guessed.

Kernel modalias matches are candidate modules, not proof that a driver supports every function of a device. PCI/USB ID databases provide names, not a universal compatibility database. Driver availability and model-specific support still depend on the kernel, firmware packages, upstream drivers, and vendor support. NVIDIA automatic profile selection is deliberately restricted to recognized generations; unknown and legacy models require manual review.

## Notes

- Native builds use `pkexec` and a restricted helper. The unlock control grants a short-lived Polkit authorization only for that helper; no password is stored by the application. Portable builds use per-operation authentication.
- Package profiles are for Arch-based distributions using pacman. Other distributions are detected for display where possible, but their package-management commands are not interchangeable.
- Driver installation can change kernel modules and initramfs. Review the confirmation prompt and keep a working recovery path before changing graphics drivers.

## License

GPL-3.0-only. See [LICENSE](LICENSE).
