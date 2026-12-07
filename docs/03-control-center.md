# 03 — Control Center (Tile Grid Panel)

## 1. Placement
- Opened from the **Control Center pill** in the taskbar tray (shows Wi-Fi, volume, and battery glyphs) or **Win+A**.
- A tall glass panel docked to the right edge (or left/top/bottom edge when the taskbar sits there; it always opens adjacent to the tray). It floats 12 px from the screen edge and 12 px above the taskbar.
- Width = 4·U + 3·G + 2·16 padding = **324 px**. Height = content, max (screen − taskbar − 24), scrolls beyond that.
- Heavy blur, r=`panel` (28), shadow level 3.
- It uses the **same tile grid as the Start gallery** (U=64, G=12; docs/02 §1). In Control Center, circle tiles show their label only on hover/focus (tooltip) and in edit mode. Labels can be made always visible with Settings ▸ Control Center ▸ Show labels. W/L/X tiles carry their label inside.

## 2. Default layout (wireframe)

```
 ┌──────────────── 324 px ────────────────┐
 │  🔋 87%   ⚡Balanced          ✎  ⚙   │ ← 40 px header: battery, power mode, Edit, Settings
 │ ╭────────────────╮ ╭────────────────╮ │
 │ │ ▥▥  ▥▥  ▥▤ ▦  │ │ ┌────┐         │ │ row 1: Window Layout (W 2×1)   Now Playing (L 2×2)
 │ │ Window Layout  │ │ │ art│ Title   │ │
 │ ╰────────────────╯ │ └────┘ Artist  │ │
 │  ( ▣ )    ( ⧉ )    │  ⏮   ⏯   ⏭   │ │ row 2: Stage Groups (S) Display Mirror (S) │ (NP cont.)
 │  Stage    Mirror   ╰────────────────╯ │
 │  (ᛒ●)     (⇪●)    ╭────────────────╮ │ row 3: Bluetooth (S, active=accent) Share (S, active)
 │                    │ ☾  Focus       │ │        Focus (W 2×1, moon)
 │                    │    Off         │ │
 │                    ╰────────────────╯ │
 │ ╭────────────────╮  ( ☀︎◐ )  ( ⚡ )  │ row 4: Wi-Fi (W: "Home-5G")  Night Light (S) Power Mode (S)
 │ │ ◠ Wi-Fi        │                   │
 │ │   Home-5G    › │                   │
 │ ╰────────────────╯                   │
 │ ╭──────────────────────────────────╮ │ row 5: Display (X 4×1)
 │ │ Display                          │ │
 │ │ ☼ ━━━━━━━━━━━━●───────────── ☀  │ │
 │ ╰──────────────────────────────────╯ │
 │ ╭──────────────────────────────────╮ │ row 6: Sound (X 4×1)
 │ │ Sound                            │ │
 │ │ 🔈 ━━━━━━━━━━●─────────── 🔊 (🎧)│ │   ← output-device circle at end of track
 │ ╰──────────────────────────────────╯ │
 │  (◐)     (⌗)      (⏱)      (⛶)     │ row 7: Dark Mode, Calculator, Timer, Screenshot (S ×4)
 │  ┌┄┄┐    ┌┄┄┐     ┌┄┄┐     ┌┄┄┐     │ row 8: empty drop slots (dashed, 30% hairline)
 │  └┄┄┘    └┄┄┘     └┄┄┘     └┄┄┘     │
 └────────────────────────────────────────┘
```

**Deviation from brief, with the reason:** the brief puts "Window Layout (wide) + Now Playing (tall)" on row 1 and "Bluetooth, Share, Focus (wide)" on row 2. On a 4-column grid, a tall (2-row) Now Playing tile occupies columns 3–4 of row 2, so Bluetooth + Share + Focus (4 columns) can't fit there. Resolution: the Stage Groups and Mirror circles fill row 2 under Window Layout, and Bluetooth/Share/Focus move to row 3. Everything requested is present. Edit mode lets the user reproduce any other arrangement that fits the grid.

### 2.1 Tile behaviors
| Tile | Click | Long-press / › / Alt+Enter | Notes |
|---|---|---|---|
| Window Layout | Applies the hovered preset to the focused window (½ ½, ⅔ ⅓, ¼ grid, ⅓ ⅓ ⅓) | All layouts including user-saved ones | Mirrors Win+Z snap layouts |
| Now Playing | ⏯ toggles. Prev/next buttons. Artwork click → opens the source app. | Detail: scrubber, output picker, queue | Source = MPRIS-style media sessions from the Control API |
| Stage Groups | Toggles grouped-window mode | Group list | Our own design; not a copy of any vendor feature |
| Mirror | Cycles PC only → Duplicate → Extend → Second only | Display list + arrangement | Same as Win+P |
| Bluetooth | Toggles the radio | Device list, pair, battery levels | |
| Share | Toggles discoverability (Off / Contacts / Everyone 10 min) | Nearby devices | Local P2P protocol, documented open spec |
| Focus | Toggles the last-used focus mode | Mode list (Do Not Disturb, Work, Gaming, Sleep), schedules | |
| Wi-Fi | Toggles the radio | Network list, signal, connect, hidden network | |
| Night Light | Toggles it | Strength slider, schedule | |
| Power Mode | Cycles Saver / Balanced / Performance | Mode explanations, per-app GPU preference | |
| Display slider | Drag or arrows (±5%, Shift ±1%). Click the sun icons to jump to min/max. | Per-monitor sliders, HDR, scale | |
| Sound slider | Drag or arrows. Click 🔈 to mute. The 🎧 circle opens the output menu. | Per-app volume mixer, input device | |
| Dark Mode, Calculator, Timer, Screenshot | Single action | (Timer) presets | |

Toggle visual rule: **active = accent fill + on-accent glyph; inactive = translucent tile fill + primary glyph.** Wide pills show the status line in secondary text ("Off", "Home-5G", "2 devices").

### 2.2 Expand to detail
- The tile morphs (shared-element transition, `gentle` spring) into a detail card that covers the grid at full panel width. A back chevron (or Esc / ←) returns.
- Detail views come from the Control's `detail` view (Control API). They use the standard list component, so a Wi-Fi network list looks identical to the Bluetooth device list.

## 3. Edit mode
- Enter via ✎ in the header, **Ctrl+E**, a long-press on empty space, or dropping a control from the Start gallery.
- Every tile gets a **minus badge** (20 px red circle, white "−", at the top-left corner, offset −6/−6). Tiles wiggle ±1° (off under Reduce Motion; badges are still shown).
- **Reorder:** drag. Other tiles reflow live on independent `default` springs. A grid-packing solver keeps the order stable (row-major, first-fit, no holes left above the drop point).
- **Resize:** a corner handle on hover, or **Ctrl+Shift+Arrows** with keyboard focus, cycles only through sizes the control supports.
- **Remove:** minus badge or Delete. The tile shrinks into the badge and leaves an empty slot (it isn't destroyed; it's still in the gallery).
- **Add:** empty dashed slots accept drops from the Start gallery. With the CC open in edit mode, the Start menu opens beside it automatically ("Add controls…" button at the bottom).
- Done: the ✎ button turns into an accent "Done" pill, or press Enter or Esc. Layout is saved per user (`~/.config/lumen/control-center.toml`), versioned, and restored on reboot.

## 4. Keyboard
| Key | Action |
|---|---|
| Win+A | Open/close. Focus goes to the first tile. |
| Arrows | Grid navigation (geometric) |
| Space / Enter | Toggle / activate |
| Alt+Enter or → on a wide tile's chevron | Expand detail |
| ← / Esc in detail | Back |
| Esc | Exit edit mode, then close |
| Ctrl+E | Edit mode |
| Ctrl+Shift+Arrows (edit) | Resize focused tile |
| Alt+Arrows (edit) | Move focused tile |
| Delete (edit) | Remove focused tile |
| Each control may declare a global shortcut | Registered in the shortcut engine with conflict detection (docs/05) |

## 5. Theming and accessibility
- Fully token-driven: accent, tint, blur tier (users may choose medium instead of heavy), and labels on or off.
- Reduce Transparency → solid surfaces. Reduce Motion → crossfades and no wiggle. Screen readers announce each tile as `toggle button, Bluetooth, on, 2 devices connected`.

## 6. Acceptance criteria (Phase 4)
- Default layout renders exactly as §2 (golden-image test at 1×, 1.5×, 2×, both modes).
- Toggle reaction: visual change on the next frame; system state change ≤ 300 ms (or the tile shows a spinner ring).
- Reorder animation: no frame > 8.33 ms with 20 tiles at 120 Hz on reference iGPU.
- Edit-mode operations (add, remove, reorder, resize, persist, reboot, restore) all have automated tests.
