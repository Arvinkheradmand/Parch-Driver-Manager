# Reliability and UX Engineering Plan

This document records the source audit and the implementation contract for the comprehensive driver-manager work.

## Current repository baseline

- UI: C++20, GTK4, Libadwaita, JSON-GLib.
- Core: Rust static library with a C ABI.
- Primary package target: Arch/Parch systems using pacman.
- Current UI areas: GPU, Network, Audio, Bluetooth, All Devices, Kernel & DKMS, System Info, Backup, Logs.
- Current driver catalog: a small hard-coded list in `backend/src/lib.rs`.
- Current tests: three Rust unit tests; no meaningful C++ UI/integration test suite.

## Confirmed correctness and reliability gaps

1. Hardware probing is primarily based on parsing human-readable `lspci -nnk` output. USB probing relies on `lsusb` display names and string matching. It does not consistently collect USB IDs, interface IDs, revisions, modaliases, or bound driver links from sysfs.
2. USB devices with vendor-specific names can be missed. Audio, storage, input, camera, printer, and other device classes are not comprehensively inventoried.
3. Driver profiles are hard-coded and do not resolve exact device IDs or kernel modalias matches.
4. Several profiles mix different concepts: kernel drivers, desktop audio/network stacks, and optional user-space utilities. These must be separated in the domain model.
5. Installed-state heuristics are not reliable. A running NetworkManager service or the presence of a Bluetooth adapter can make a profile appear installed even when its packages are not installed.
6. GPU profile matching is based partly on vendor-name substrings. Common packages such as Mesa can incorrectly make multiple profiles appear installed.
7. Some profile package names may refer to AUR/community packages, but the current installer invokes pacman as if every package were in an enabled official repository.
8. Removal uses `pacman -Rns --noconfirm` against profile package lists. The app does not show a complete dependency/removal preview and can target shared graphics/network components.
9. NVIDIA post-install/remove steps ignore some failures and have no transactional rollback.
10. The current backup is not a restorable system snapshot. It records a subset of profile package names, loaded modules, hardware JSON, and metadata. It does not preserve exact package versions, package archives, relevant configuration files, initramfs state, or a verified restore plan.
11. Restore only asks pacman to install package names from the backup. It does not restore exact versions or configuration and does not verify the resulting system state.
12. Backup manifests have no schema version or integrity hashes, and backup creation is not committed atomically.
13. Hardware refresh performs external commands synchronously from the GTK UI path, which can freeze the interface.
14. The original global busy flag blocked unrelated UI actions. The current feature branch replaces that UI-wide guard with an active-operation counter and a package-transaction guard. This keeps navigation and read-only views usable during a package operation, while package-mutating transactions remain serialized. A full cancellable task queue and per-device conflict scheduler are still outstanding.
15. The original Python UI uses static success emblems for its first four sidebar categories. The native port preserves that visual behavior for fidelity; those emblems must not be interpreted as a verified health indicator.
16. The original Python UI uses the descriptive PipeWire / ALSA sidebar subtitle. The native port preserves this label for visual parity; actual audio-server state must be shown in the Audio page rather than inferred from this subtitle.
17. Logs are held in memory and are not a durable, structured, exportable operation history.
18. The current test suite does not cover parsing, package-plan safety, rollback, backup corruption, path validation, command failures, or UI state transitions.
19. Packaging and release workflows need a single deliberate final verification path. Work on this branch must not trigger the main-branch CI workflows or publish releases.

## Required architecture

### A. Hardware inventory

Use sysfs as the source of truth for discovered devices:
- PCI: vendor/device/subsystem IDs, class, revision, modalias, driver symlink, IOMMU group where available.
- USB: vendor/product IDs, device/interface class, revision, modalias, interface driver, bus/port path.
- Other buses/classes: platform, ACPI, input, sound, network, Bluetooth, storage, camera, printer, and relevant system devices where available.

Use `lspci`, `lsusb`, `udevadm`, `modinfo`, and `modprobe -R` as supporting tools, not as the only source of truth. Missing tools or permissions must produce partial/unknown results, not false claims that no hardware exists.

### B. Driver knowledge and data sources

Do not hand-maintain a giant hardware-ID list. Ingest and cache upstream data with source, version, fetch time, checksum, license, and update status.

Candidate sources:
- PCI ID Repository: https://pci-ids.ucw.cz/
- hwdata: https://github.com/vcrhonek/hwdata
- LKDDb: https://github.com/cateee/lkddb
- Linux firmware: https://gitlab.com/kernel-firmware/linux-firmware
- Arch package database: https://archlinux.org/packages/
- Kernel's installed module alias data: `/usr/lib/modules/$(uname -r)/modules.alias` and sysfs modaliases.

Important distinction: a hardware-ID database identifies a device; it does not prove that a driver package exists for the running distribution/kernel. Recommendations must be cross-checked against the running kernel, installed module aliases, official package metadata, package signatures, architecture, and repository state.

AUR/community packages must be visibly distinguished from official repository packages. Do not silently build or install community packages. Require an explicit review of the PKGBUILD/source, provenance, dependencies, and build steps.

Do not download arbitrary executable driver installers from search results. Firmware and kernel drivers must come from trusted distribution repositories or explicitly verified upstream projects with compatible licensing and integrity metadata. A vendor utility is a separate item from a kernel driver.

### C. Package and driver model

Represent these separately:
- Kernel in-tree driver/module.
- Out-of-tree DKMS module.
- Firmware blob/package.
- Graphics userspace stack (Mesa/Vulkan/Xorg/Wayland components).
- Audio server/session stack (PipeWire/WirePlumber/ALSA).
- Network management service (NetworkManager/iwd).
- Bluetooth userspace stack (BlueZ and optional desktop frontends).
- Vendor-specific user-space utility.

Never label a userspace service or common library as the device's kernel driver.

### D. Safe operation engine

Every privileged operation must follow:
1. Detect distribution, architecture, kernel, package manager, package database health, and available free space.
2. Build a deterministic plan without changing the system.
3. Resolve exact packages, versions, dependencies, conflicts, removals, hooks, and reboot requirements.
4. Show the user the complete transaction preview.
5. Create and verify a recovery checkpoint appropriate to the operation.
6. Obtain PolicyKit authorization and run a single serialized transaction.
7. Capture structured stdout/stderr and the package-manager result.
8. Verify installed package versions, module availability/binding, firmware presence, and relevant services.
9. On failure, stop safely and execute only a prevalidated rollback plan; never claim rollback succeeded until verification passes.
10. Persist an audit record and recovery report.

For Arch-based systems, do not perform partial upgrades. Updating driver packages must respect Arch's full-system-upgrade model and must clearly show that the transaction can update other packages too.

Never use blind `--noconfirm` for transactions that have not been previewed and explicitly accepted. Never force-remove dependencies or bypass package signature verification.

### E. Backup and recovery

Use a versioned, checksummed manifest. Distinguish:
- Driver/package inventory snapshot.
- Exact package archive cache snapshot where available.
- Relevant configuration snapshot with ownership and permissions.
- DKMS/module state snapshot.
- Firmware inventory.
- Initramfs/kernel metadata.
- Hardware inventory at backup time.

Backups must be created in a temporary directory, fsynced where supported, verified, and atomically renamed into place. Restore must validate the manifest, paths, checksums, distribution/architecture/kernel compatibility, package availability, and disk space before changing anything.

Do not promise a full system rollback when only package names or a file list were saved. A full-system recovery image or filesystem snapshot is a separate capability and must be clearly labeled as such.

### F. UI/UX contract

- Keep the existing GTK4/Libadwaita visual language and native C++/Rust architecture.
- Add a dashboard with real system/driver health, pending actions, and clear warnings.
- Make all device lists searchable, filterable, sortable, and inspectable.
- Give each device a detail view: IDs, bus, modalias, bound module, candidate modules, firmware, packages, source confidence, and logs.
- Separate recommended, installed, available, unsupported, and unknown states.
- Show a full transaction preview before installation/removal/update.
- Show operation stages and meaningful progress without freezing navigation.
- Provide accessible keyboard navigation, tooltips, empty/loading/error states, responsive layouts, and correct Persian RTL mirroring.
- Language changes should apply immediately or clearly offer a restart action.
- Never display green/success status for an unverified state.

## Implementation and verification policy

- Implement in small reviewable commits on the dedicated feature branch.
- Do not run GitHub Actions, create a release, or merge to main during implementation.
- Add tests alongside each backend capability.
- The final verification is one deliberate pass after the implementation is complete: Rust tests, C++ compile, static analysis, packaging validation, UI smoke tests, mocked failure scenarios, and hardware validation where available.
- A clean CI run is evidence, not proof of bug-free behavior. Hardware-specific validation remains necessary.


### G. Responsive layout and display adaptation

Responsive behavior is a correctness requirement, not a cosmetic pass.

- Keep the navigation in the native adaptive split view. Reduce its preferred width so it collapses before the content becomes cramped; in collapsed mode the sidebar must remain reachable through the header toggle and page selection must close it.
- Driver action controls must wrap instead of forcing an action row wider than the viewport. Use a one-to-two-column flow layout and preserve readable button labels and touch targets.
- Backup actions must continue to wrap at narrow widths. Long hardware names, package names, kernel versions, and log lines must wrap or elide without causing horizontal overflow.
- Content remains centered and width-limited on large monitors; on narrow windows it uses the available width with compact margins. Vertical scrolling belongs to the page content, not the whole application shell.
- Avoid fixed heights that hide controls on short landscape displays. Log viewers and other large panels must shrink vertically and remain scrollable.
- Preserve RTL mirroring for Persian, including navigation, action ordering, margins, icons, and text alignment. Do not solve RTL by reversing strings or hard-coding left/right offsets.
- A window resize, orientation change, display-scale change, or moving the window between monitors must not require restarting the app or lose the current page/selection.

Responsive verification matrix (to be exercised in the final, user-approved verification run):

| Viewport class | Required checks |
| --- | --- |
| 320–360 px portrait | Split view collapses; controls wrap; no horizontal clipping; dialogs remain usable |
| 360–480 px portrait | Device rows, action buttons, backup controls, and settings remain readable |
| 480–720 px narrow/landscape | Navigation opens/closes correctly; content does not become cramped |
| 720–1024 px compact desktop/tablet | Split view uses available space without squeezing page content |
| 1024–1920 px desktop | Centered content, balanced whitespace, no stretched rows |
| 1920 px and wider | Content maximum width is respected; no oversized text or cards |
| Short landscape height (320–500 px) | All controls remain reachable through vertical scrolling |
| RTL and LTR at every class | No clipped labels, reversed action semantics, or broken alignment |

This matrix is a validation target, not a claim that every physical display has already been tested.


## H. Python UI visual parity and adaptive native layout

The C++ port should preserve the original Python application's visual language and composition rather than invent a new design. The responsive behavior may change the arrangement where the available width requires it.

- Use the original Adw.OverlaySplitView with 240–300 px preferred sidebar width.
- Use Adw.ToolbarView for both sidebar and content, with flat Adw.HeaderBar instances.
- Collapse the split view at max-width: 720px using the Libadwaita 1.4 AdwBreakpoint API, matching the original Python implementation.
- Preserve the original page shell: Adw.Clamp maximum width 840 px, 16 px vertical and 12 px horizontal margins, and 20 px section spacing.
- Preserve the original Adwaita navigation-row appearance, page titles, subtitles, icon choices, status emblems, and pill-style action buttons.
- Driver-row actions use a wrapping flow container: three items fit on wide layouts; on narrow layouts they wrap without forcing the row wider than the viewport.
- Use the active GTK icon theme as the source of symbolic icons. Check icon availability through GtkIconTheme; if a requested name is unavailable, log the issue and use a known available fallback rather than silently showing a missing-image glyph.
- Do not depend on the legacy emblem-ok-symbolic name: it was removed from the Adwaita 48 theme. Use the current changes-allow-symbolic status icon and the standard bluetooth-symbolic device icon instead of the legacy preferences-system-bluetooth-symbolic name.
- RTL layout must use direction-aware margins and alignment. Avoid hard-coded right/left spacing.

The native layout has been updated toward this contract. The exact visual result still requires the final, user-approved runtime verification at the viewport sizes listed above.

## I. Background operation behavior

The UI must not be globally disabled because one task is running.

- The operation indicator counts active background operations rather than acting as a global interaction lock.
- Background callbacks must check whether their target window/widgets still exist before touching them.
- Closing the window must not be vetoed merely because a background operation is active; the application lifetime must remain valid until held operations finish.
- Package-mutating operations (profile install/remove/module changes, package installation, DKMS rebuild, and backup restore) are serialized so the package manager is not invoked concurrently by the UI.
- Read-only navigation, page selection, log viewing, and hardware detail inspection remain available while a package transaction is running.
- The current implementation is a first concurrency correction, not the final scheduler. A proper operation registry, cancellable queue, per-device locks, task-specific progress and shutdown coordination still need implementation and review.


## J. Hardware database status and refresh UI

The native UI now exposes a dedicated Databases page backed by Rust cache metadata rather than placeholder values.

- The page reports the cached PCI ID and USB ID databases separately.
- It also reports the system-provided PCI/USB ID fallback files at the same host paths used by hardware discovery, including the host-mounted paths used in Flatpak.
- Source URLs, local cache validity, file size, last-modified time, and the locally calculated SHA-256 fingerprint are read from the real cache.
- The fingerprint is a local integrity identifier; it is not represented as an upstream signature or independently published checksum.
- The manual refresh action uses the same validated HTTPS downloader as startup/periodic refresh.
- After a successful partial or complete database refresh, the hardware inventory is rebuilt so displayed device names use the newly cached data.
- The currently implemented remote ID feeds are PCI IDs and USB IDs. Kernel modalias/module data, firmware metadata, and pacman repository metadata remain separate host-side sources; LKDDb and the full linux-firmware catalogue are not yet exposed as independently synchronized remote datasets.

The page is native GTK/Libadwaita and follows the original PreferencesGroup/ActionRow visual pattern. Its icon name is resolved against the active GTK icon theme with a fallback.
