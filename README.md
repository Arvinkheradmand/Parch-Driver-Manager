# Parch Driver Manager 2

Native driver-management application for Parch Linux and compatible Arch-based systems. The desktop interface is C++20 with GTK4/Libadwaita; hardware discovery, package operations, module management and backup handling live in a Rust static library. The native source contains no Python runtime or Python implementation.

## Application areas

- GPU, Network, Audio, Bluetooth and USB hardware discovery and installable driver/support profiles
- USB-aware Android MTP and Apple mobile-device file-transfer support, with USB network/audio/Bluetooth adapters linked to their matching driver pages
- Per-device USB inventory with best-effort phone, storage, input, camera, audio, network and accessory classification, interface-driver reporting and device-specific icons
- Install/remove driver profiles and enable/disable kernel modules
- Hardware, operating-system, kernel, session, CPU, memory and architecture information
- Driver package backups with app-owned profile metadata, managed configuration snapshots, restore and guarded deletion
- Persistent activity log with real-time filtering, clipboard/file export, bounded history, progress feedback and background execution
- Driver package update detection and profile-scoped updates
- English and Persian translations with persistent language preference
- Light, dark and system theme preferences
- Responsive Libadwaita split view and Adwaita visual language

## Graphics support

The NVIDIA profiles cover:

- Prebuilt proprietary module for the standard `linux` kernel
- Prebuilt open module for supported GPUs on the standard `linux` kernel
- Prebuilt proprietary module for `linux-lts`
- Proprietary DKMS
- Open DKMS for supported Turing-generation and newer GPUs
- Legacy 470xx (Kepler) and 390xx DKMS branches where the configured repositories/AUR helper provide them

Before installing an NVIDIA profile, the backend verifies that an NVIDIA GPU is detected and that Secure Boot is verifiably disabled. An enabled or unreadable Secure Boot state is treated as unsafe; module signing and key enrollment are not automated. Prebuilt profiles are restricted to their matching running kernel. DKMS profiles require headers matching the active kernel; unknown/custom kernel layouts are not guessed.

On hybrid Intel/AMD + NVIDIA systems, the PRIME helper is added. Graphics recovery now checks and loads the detected Intel (`i915`/`xe`) or AMD (`amdgpu`/`radeon`) kernel modules before continuing through the NVIDIA-specific recovery path. It checks the installed NVIDIA branch, rebuilds DKMS modules, refreshes `depmod`, stages the Nouveau blacklist and `nvidia_drm modeset=1`, regenerates the initramfs and attempts to load NVIDIA modules. It does not forcibly unload Nouveau or reboot the machine.

## Network, audio, Bluetooth and USB profiles

Network profiles include NetworkManager with WPA supplicant, an iwd option, and hardware-matched Broadcom/RTL8821CE DKMS choices. NetworkManager and iwd services are enabled after installation; the application does not overwrite an existing NetworkManager Wi-Fi backend configuration. Audio profiles include PipeWire and Intel SOF firmware support. Bluetooth profiles provide BlueZ integration choices and reconcile the Bluetooth service with remaining installed profiles. The USB inventory classifies devices from USB product names, interface classes and bound drivers, preserves multiple identical devices on separate ports, and provides Android MTP and Apple mobile-device support profiles. USB network/audio/Bluetooth adapters are also surfaced in their matching hardware pages. Vendor-specific driver packages for every USB Wi-Fi chipset are not yet covered. USB network, audio and Bluetooth adapters link to their matching driver pages. Storage, HID, UVC camera and many other USB drivers are supplied by the kernel and are not given fake package-install buttons.

## Privilege and package handling

- Privileged operations use fixed executable paths and argument arrays; no user-supplied shell command is evaluated.
- Package removal is limited to primary/profile packages recorded as installed by this application. Packages already present before profile installation are not claimed as app-owned and are not offered for removal. Shared packages are retained while another installed profile needs them.
- `PARCH_DM_BACKEND` accepts `pkexec` (default), `sudo`, `doas`, or `none`. The `none` mode is accepted only when the process is already root.
- Packages in configured pacman repositories are installed through pacman. AUR-only packages require `paru` or `yay` on the host, with authentication configured to work from a graphical session. AUR operations must be started from a regular user session; the application refuses to invoke an AUR helper as root. If a package transaction fails after partially installing requested packages, the backend detects newly installed requested packages and attempts a non-recursive rollback. NVIDIA, Broadcom and RTL DKMS profiles require the matching headers for the running kernel; supported kernel families are mapped explicitly, while unknown custom kernels are rejected instead of guessing.
- Driver backups are canonicalized against the configured backup directory, package names are validated against known profiles, and symbolic links are not followed when calculating backup size.
- Long-running operations use a managed worker thread; application shutdown joins the worker instead of leaving a detached thread accessing application state.

## Runtime and packaging

The backup directory defaults to `~/ParchDriverBackups` and can be overridden with `PARCH_DM_BACKUP_DIR`. Persistent application logs use `~/.cache/parch-driver-manager/parch-dm.log` by default and can be redirected with `PARCH_DM_CACHE_DIR`. Language selection prefers `PARCH_DM_LANG`, then the saved preference, then the system locale.

The application targets Arch-based systems using pacman. Host package databases, kernel modules, initramfs tools and PolicyKit remain host responsibilities. Flatpak host integration uses `flatpak-spawn --host`; a sandbox cannot independently manage the host kernel.

### Native development build

Requirements: Rust/Cargo, CMake, a C++20 compiler, GTK4, Libadwaita and JSON-GLib development files, plus gettext tools (`msgfmt`).

```sh
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --parallel
sudo cmake --install build
```

The installed application does not require Python, Rust/Cargo or development headers at runtime.

## Verification status

This branch is being updated in source-authoring mode. No tests, build, package build, or GitHub Actions workflow have been run as part of these changes. Runtime performance and resource usage have not been benchmarked yet; native implementation alone is not a substitute for measurement.

## License

GPL-3.0-only. See [LICENSE](LICENSE).


## Hardware detection and diagnostics

The native application detects PCI graphics, network and audio controllers and enumerates attached USB devices individually. USB device labels include a best-effort type classification for phones (including Android and iPhone devices when their USB product strings identify them), removable storage, keyboards, mice, cameras, audio devices, Bluetooth and Wi-Fi adapters, printers, controllers, hubs and unknown USB hardware. USB product strings vary by manufacturer and firmware, so some devices may appear as a generic USB device.

Graphics management is kept in the GPU page for Intel, AMD and NVIDIA adapters. The maintenance action checks open-source kernel modules for AMD/Intel and performs NVIDIA-specific DKMS, Nouveau, DRM modeset and Secure Boot checks only when an NVIDIA adapter is present.

Backups include the detected hardware snapshot, installed managed driver package list and versions, DKMS status, loaded modules, and configuration files managed by this application. Backups do not include arbitrary user configuration or credentials.

The interface supports English and Persian only. No automatic cloud-based driver recommendation service is used.
