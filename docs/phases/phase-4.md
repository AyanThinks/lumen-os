# Phase 4: desktop shell and core apps

## Goal
Turn the Phase 3 compositor into a usable desktop matching docs/02–05:
- the Start menu (Controls Gallery)
- Control Center with edit mode
- the taskbar tray, calendar and notifications
- the Alt+Tab switcher
- the shortcut engine with Windows and macOS presets
- clipboard history and screenshots
- a set of core apps: Settings, Files, Text, Calculator, Task Manager and Terminal

## Design decisions (made up front)
| Decision | Why |
|---|---|
| **Fonts are rasterized at build time.** Inter (OFL) is turned into per-size alpha atlases by `lib/font/build.rs` using `fontdue` on the host. The OS gets integer glyph bitmaps for the token type scale. | Lumen user programs are soft-float (no FPU state switching yet). Parsing and rasterizing TrueType at runtime would cost seconds per process under emulation. The atlas costs nothing at runtime. Trade-offs: no kerning, and no arbitrary sizes. |
| **The shell runs inside Prism** (ADR-007): Start, Control Center, notifications, switcher, calendar, clipboard history and screenshots. Apps are separate client processes. | Shell panels need sub-frame response and access to every window's pixels (switcher thumbnails, screenshots). |
| **Prism is the settings authority** for the UI: theme, accent, Reduce Transparency, Reduce Motion, brightness, shortcut preset and the Control Center layout. Settings persist through fsd to `/home/.config/shell.conf` and are broadcast to clients as `THEME` events. | One place to persist and apply, and apps never write system state. |
| **The shortcut engine is a library** (`lib/shortcuts`). It compiles `config/shortcuts/*.toml` at build time and implements rules R1–R7. Tests check that it agrees with `tools/check_shortcuts.py` on the same files. | One definition, two independent implementations of the conflict rules. |
| **Apps are launched by init**, which holds the program images, on request from Prism. Each app gets only a display channel and, where needed, a filesystem channel. Task Manager also gets a process-control channel. | Least privilege. Apps never hold the root capability. |

## File plan
```
lib/font/          build-time Inter atlases (sizes 11–34, regular + semibold), measure/draw (RGB + ARGB)
lib/shortcuts/     presets from TOML (build.rs), chord normalisation, matching, conflict rules R1–R7
lib/ui/            minimal toolkit for apps: theme, buttons, list, text field, toggle, slider, sidebar
lib/prism/         + shell: theme/settings, Start (gallery, search, categories, keyboard nav, context menu),
                     Control Center (grid, tiles, toggles, sliders, edit mode, add/remove/reorder, persistence),
                     tray, calendar, toasts + notification center, Alt+Tab switcher, clipboard history
lib/proto/display  + POINTER, THEME, SETTING, NOTIFY, CLIP_SET/GET, ARGS
kernel             + CMOS RTC → wall-clock time in SysInfo
services/prism     + fs client (settings, screenshots as PNG), app launching via init
services/init      + app table and LAUNCH handling
apps/settings  apps/files  apps/text  apps/calc  apps/taskmgr   (Terminal = term + sh, launchable)
```

## Acceptance tests
**Host**
1. Shortcuts: every chord in the required Windows checklist (docs/05) resolves to its action in the Windows preset. The macOS preset differs where specified. R2, R3 and R4 conflicts match the Python checker. Super-tap detection works.
2. Shell logic (`lumen-prism`):
   - Super tap opens Start with the search field focused, and typing filters the gallery.
   - Arrows move the selection, Enter launches, Esc clears and then closes.
   - Win+A opens Control Center. Toggles flip state. The Dark Mode tile switches the theme.
   - Edit mode can remove, reorder and add (from Start via "Add to Control Center"), and the layout survives a serialize/parse round trip.
   - Alt+Tab cycles windows in MRU order. Notifications queue and expire.
3. Golden images: Start menu, Control Center, Control Center edit mode, light-mode desktop, Reduce Transparency.

**QEMU**, with all earlier tests kept:
4. Super (tap) opens Start. Typing "calc" and pressing Enter launches Calculator, and `2+3=` shows 5.
5. Win+A opens Control Center. Toggling Dark Mode switches to light glass (screenshot luminance check). Settings persist across a reboot.
6. Control Center edit mode: add Timer from Start's context menu, then remove it.
7. The Settings app toggles Reduce Transparency and the desktop becomes frosted-solid.
8. Files lists `/etc` and opens `motd` in Text. Text edits and saves a file, and the shell `cat` shows the change.
9. Task Manager lists processes.
10. Win+Shift+S saves a PNG screenshot to `/home/Pictures` (checked with `ls`) and raises a toast.
11. Alt+Tab switches focus, and Alt+F4 closes the focused app.
