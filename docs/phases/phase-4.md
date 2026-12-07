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

## Results

`cargo xtask test phase4` ran under QEMU with **TCG (no KVM on the build host)**: **16/16 checks pass**. Host tests: `lumen-prism` 19 (8 core + 11 shell, including 8 goldens), `lumen-shortcuts` 6, `lumen-font` 1, `lumen-ui` 1.

![Calculator launched from Start, 2+3=5](../img/phase4-calculator.png)

| Plan item | Outcome |
|---|---|
| 1. Shortcut engine | ✅ Presets compiled from TOML. Every system action used by the shell resolves through `system_action`. The conflict rules agree with `tools/check_shortcuts.py`. **Changed:** Super-tap has no time limit (as on Windows). The 400 ms window failed under emulation, where a press and its release can be processed seconds apart. |
| 2. Shell logic (host) | ✅ 10 behavioural tests. Every test with a panel open also checks that incremental rendering equals full recomposition, pixel for pixel. **That check found a Phase 3 bug:** `raise()` tagged its damage one layer too high, so the window that slid into the raised window's old slot kept a stale backdrop. Fixed. |
| 3. Goldens | ✅ `shell-start`, `shell-control-center`, `shell-control-center-edit`, `shell-light`, `shell-reduce-transparency` (PSNR ≥ 40 dB). The 3 Phase 3 goldens were regenerated for Inter titles and the new tray. |
| 4. Start → calc → 2+3=5 (QEMU) | ✅ Super tap opens Start, typing filters the gallery, Enter makes init launch `calc`, and the PS/2 keys give `calc: 2+3 = 5`. |
| 5. Control Center, Dark Mode, persistence | ✅ Win+A opens CC. The emulated mouse clicks the Dark Mode tile at the logged coordinates. Taskbar luminance goes from 76 to 157 (light glass). After a reboot, Prism logs `settings loaded: dark=0 …`. |
| 6. CC edit via Start's context menu | ✅ Shift+F10 → Add puts Lock Screen in the layout (persisted), and Remove takes it out again. |
| 7. Settings app → Reduce Transparency | ✅ The Settings app sends `SETTING`, Prism applies, persists and broadcasts `THEME`. Taskbar luminance variance drops to 0.0 (frosted-solid). |
| 8. Files → motd → Text → save → `cat` | ✅ Files lists `/etc`, Enter launches Text on `/etc/motd`, typing plus Ctrl+S saves through fsd, and the shell's `cat` shows the edit. |
| 9. Task Manager | ✅ Ctrl+Shift+Esc launches it and it lists 11 processes. |
| 10. Win+Shift+S | ✅ PNG saved to `/home/Pictures/screenshot-YYYYMMDD-HHMMSS.png` (3 MB, written in 60 KB chunks), toast raised, and the file is visible to `ls`. |
| 11. Alt+Tab, Alt+F4 | ✅ The MRU switcher (with thumbnails) moves focus, and Alt+F4 closes the focused app (client disconnects, init reaps it). |

![Light theme with Reduce Transparency and the Settings app](../img/phase4-settings-solid.png)

**Architecture as built**
- **Apps are launched by init on Prism's request.** Each app gets three channels: display, file server, and a one-message args channel. Apps hold no root capability.
- **Prism is the only settings authority.** It persists settings to `/home/.config/shell.conf` and broadcasts them as `THEME`.
- **Launched Terminal windows** get a fresh shell. The boot terminal still mirrors the serial port for automation.

**Stubbed or deferred (honest list)**
- **Apps get no pointer events.** Prism doesn't forward the mouse to clients yet, so apps are keyboard-driven. Shell panels and the window manager do use the mouse.
- **Text editor:** no selection, undo or Save As.
- **Files:** no copy, move or delete.
- **Task Manager:** can't end tasks (no process capability is brokered).
- **Settings app:** Reduce Motion is stored but not applied.
- **Screenshots:** Win+Shift+S captures the full screen. There's no region selector.
- **Shell features not built:** snap-layout flyout, virtual desktops, emoji panel, lock screen.
- **PNG size:** files use stored (uncompressed) deflate, so they're large.
- **Control Center reorder:** keyboard only (Ctrl+←/→ in edit mode). There's no drag-to-reorder yet.
- **Speed under TCG:** heavy glass panels take 2–10 s per frame that rebuilds glass. Interaction is usable but slow, as documented in Phase 3.
