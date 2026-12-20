# UI parity and icon audit

## Design source of truth

The Python reference archive `Parch-Driver-Manager-main.zip` is the visual baseline. The C++/GTK4 implementation must retain its visual identity rather than invent a new one.

The following values intentionally mirror `src/parch_driver_manager/ui/window.py` and `data/style.css`:

- Adw.OverlaySplitView sidebar width: 240–300 px.
- Default window size: 950 × 680 px; saved sizes are clamped to smaller responsive dimensions when needed.
- Narrow-layout breakpoint: max-width 720 px, collapsing the sidebar.
- Sidebar toolbar title: “Parch Drivers” / “Categories”.
- Content toolbar title and subtitle pattern.
- The application menu uses the native Gio.Menu / GtkPopoverMenu presentation used by the Python reference, with added settings kept in native submenus.
- Sidebar list margins: 8 px on each side.
- Sidebar row styling: 48 px minimum height, 6 px / 12 px padding, 8 px corner radius, 2 px / 6 px margins.
- Page content uses Adw.Clamp with maximum width 840 px.
- Page margins: 16 px top/bottom and 12 px start/end.
- Page vertical spacing: 20 px.
- Log page inner spacing: 12 px; backup action grid uses 12 px row/column spacing and 12 px outer margins.
- Crossfade page transition: 250 ms.
- Original page order is preserved: GPU, Network, Audio, Bluetooth, System Info, Backup, Logs. New pages are appended after those original pages.
- Responsive changes may reflow or collapse controls, but must not replace the original visual language.

## Icon names inherited from the Python implementation

| Area | Icon name |
|---|---|
| GPU | `computer-symbolic` |
| Network | `network-wireless-symbolic` |
| Audio | `audio-card-symbolic` |
| Bluetooth | `preferences-system-bluetooth-symbolic` |
| System Info | `preferences-system-symbolic` |
| Backup | `drive-harddisk-symbolic` |
| Logs | `text-x-generic-symbolic` |
| Success state | `emblem-ok-symbolic` |
| Warning state | `dialog-warning-symbolic` |
| Information state | `dialog-information-symbolic` |
| Refresh | `view-refresh-symbolic` |
| Sidebar toggle | `sidebar-show-symbolic` |
| Menu | `open-menu-symbolic` |
| Clear logs | `edit-clear-symbolic` |

## Icons for added pages

| Page | Icon name | Rationale |
|---|---|---|
| All Devices | `computer-symbolic` | Hardware inventory |
| Kernel & DKMS | `applications-system-symbolic` | System-level components |
| Databases | `software-update-available-symbolic` | Database refresh/update |

These are standard symbolic names in the Adwaita icon set. Do not fetch random icon images from search results or embed third-party raster icons for these native GTK controls.

Icon references: [GNOME Adwaita icon theme](https://github.com/GNOME/adwaita-icon-theme) and the [GNOME 48 Adwaita symbolic icon inventory](https://github.com/StorageB/icons/blob/main/GNOME48Adwaita/icons.md). Names are still checked against the actual icon theme active on the user's system at runtime.

## Runtime validation and fallback

All icon names must pass through `resolve_icon_name()`, which checks the active `GtkIconTheme` using `gtk_icon_theme_has_icon()`. This matters because themes and installed icon packages differ between systems.

The Python Bluetooth and success-state icon names are retained as first choices. If a theme does not provide `preferences-system-bluetooth-symbolic`, the implementation falls back to `bluetooth-symbolic`; if `emblem-ok-symbolic` is unavailable, it falls back to Adwaita's `changes-allow-symbolic`. If another icon is unavailable, use a known available semantic fallback and log a warning; never leave a broken icon or silently substitute an unrelated graphic.

When adding a new icon:
1. Prefer an existing icon already used by the Python reference.
2. Otherwise choose a standard Adwaita symbolic icon with matching meaning.
3. Validate its presence at runtime.
4. Provide a semantically related fallback.
5. Keep icon size, baseline alignment, spacing, and RTL-aware margins consistent with the original UI.

## Concurrency presentation

A background operation may show progress, a queue count, and a toast, but must not disable navigation or unrelated page controls. Driver/profile mutations that share package-manager or kernel-module state are serialized through the operation queue. Read-only inspection, database refreshes, logs, navigation, and unrelated UI interaction remain available while a driver transaction runs. Transaction review dialogs are non-modal.

A refresh requested while another refresh is in progress is coalesced and performed afterward. This prevents a completed install or database update from leaving the visible device/profile lists stale.
