# 04 — Taskbar / Dock (Hybrid)

## 1. Geometry
```
                ╭──────────────────────────────────────────────────────────────────────────────╮
  12px gap →    │ (◈) [🔍 Search ]  ⧉  │ ▣ ▣● ▣●● ▣ ▣ ▣  │  ⌃  (EN) (◠ 🔊 🔋) (🔔3) (14:32 Mon 7 Dec)│ ▏
                ╰──────────────────────────────────────────────────────────────────────────────╯ ↑ show-desktop
                 Start  search pill Task  pinned+running apps   overflow lang  CC pill   notif   clock      sliver (6px)
                        (optional) View
```
- Height 52 px (compact: 44 px, large: 60 px). Icons 32 px (24/40). It floats 8 px from the screen edge (0 px with Settings ▸ Taskbar ▸ "Attach to edge", for those who want classic Windows behaviour).
- Glass, medium blur tier, r=`xl` (22) (r=0 when attached), shadow level 2. Gradient border per tokens.
- **Positions:** bottom (default), top, left, right. On left/right, the layout rotates. The clock stacks vertically and the search pill collapses to an icon.
- **Alignment:** centered (default) or left. With centered alignment, the Start button and search pill stay at the start of the app group, as in Windows 11. With left alignment the bar is full-width minus margins.
- Multi-monitor: a taskbar on every display (setting). Each shows "all windows" or "windows on this display".

## 2. Sections
| Section | Behaviour |
|---|---|
| **Start button** | Original Lumen mark (a rounded diamond made of four glass petals). Click/Win → Start. Right-click → the **Win+X power menu** (Apps, Power Options, Event Viewer equivalent "System Log", Device Manager, Disk Management, Terminal, Terminal (admin), Task Manager, Settings, Files, Search, Run, Shut down ▸, Desktop). |
| **Search pill** | Hidden, icon, or pill (default pill, 180 px). Opens Start in search mode. Win+S does the same. |
| **Task View** | Overview of windows and virtual desktops (Win+Tab). Desktop thumbnails along the top. Drag windows between desktops. |
| **Widgets** (optional, off by default) | Left-edge weather/glance pill. Opens a widget board made of Control API widgets. **No news feed or ads, ever.** |
| **Apps** | Pinned and running apps in one list (dock model). Running indicator: a 4 px dot (1 window) or a 12 px pill (2+ windows) under the icon, in accent when focused. Group by app (default) or "never combine, show labels" (Windows 10 style). Drag to reorder. Attention requests show an amber pulse. **Badges:** count bubbles at the top-right. **Progress:** a 3 px arc around the icon base (green normal, amber paused, red error). |
| **Tray overflow** (⌃) | Glass flyout with background-app icons, drag in/out to pin. |
| **Input language** | `EN` pill (shown when 2+ layouts exist). Click → layout list. Win+Space cycles. |
| **Control Center pill** | Wi-Fi, volume, and battery glyphs in one pill. Click → Control Center. Hovering over each glyph shows its own tooltip. Scroll over the volume glyph changes volume. |
| **Notifications** | Bell with a count. Opens the Notification Center (Win+N). Focus mode shows a moon instead. |
| **Clock** | Time + short date (format from locale). Click → glass calendar flyout: month grid, agenda from a local calendar provider, world clocks, focus timer. |
| **Show desktop** | A 6 px sliver at the far end. Click toggles show-desktop. Hovering for 500 ms peeks (windows fade to 10% outlines; optional, off by default). |

## 3. App icon interactions
- **Hover magnification** (dock polish; off by default for Windows familiarity, one switch): max ×1.5, cosine falloff over 3 neighbours, `bouncy` spring. Neighbour spacing expands so nothing overlaps.
- **Live previews:** hover for 400 ms shows glass cards with live thumbnails (compositor-shared textures, refreshed at 15 fps, 0 fps under battery saver). Each card has a close ✕, the title, and media controls if the window exports a media session. Hovering a card peeks that window.
- **Jump list:** right-click or drag up. Shows Pinned and Recent items (from the app's recent-docs API), app tasks (e.g. "New private window"), then Pin/Unpin, Close all windows.
- **Click:** not running → launch (bounce once, 1 spring cycle). Running with 1 window → focus, or minimize if already focused. 2+ windows → previews (or cycle with a setting). Middle-click / Shift+click → new instance. Ctrl+Shift+click → run elevated (capability prompt).
- **Minimize:** genie animation into the icon (Reduce Motion: scale+fade).

## 4. Auto-hide
| Mode | Behaviour |
|---|---|
| Always show (default) | Maximized windows stop at the taskbar. |
| Auto-hide | Slides out after 600 ms without the pointer, on the `default` spring. Reveal triggers: pointer at the edge for 150 ms (adjustable), edge swipe gesture, Win+T, or Win alone (with Start). |
| Smart-hide | Hidden only when a window overlaps the taskbar zone or one is fullscreen. Otherwise shown. |

Fullscreen apps always hide the taskbar. Notifications and attention badges peek it for 2 s unless Focus is on.

## 5. Keyboard
Win+T focuses the taskbar (arrows move, Enter launches, Shift+F10 opens the jump list). Win+B focuses the tray. Win+1..9 launches/switches to app N. Win+Shift+1..9 starts a new instance. Win+Ctrl+1..9 cycles that app's windows. Win+Alt+1..9 opens its jump list.

## 6. Acceptance criteria
- Golden images for 4 positions × 2 alignments × 2 modes. Radius 22 ± 0.5 px. Border gradient pixel probe.
- Reveal latency from edge-hover ≤ 150 ms + 1 frame. The slide animation never drops a frame on reference iGPU.
- Preview thumbnails cost ≤ 0.5 ms GPU per frame while visible.
- Win+1..9 and every row in docs/05 §Taskbar pass input-injection tests.
