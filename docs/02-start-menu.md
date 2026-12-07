# 02 — Start Menu: Two-Pane Glass Panel ("Controls Gallery")

## 1. Shared tile grid (used by Start, Control Center, and taskbar)
One grid system means a control renders identically wherever it is placed.

- Unit **U = 64 px**, gutter **G = 12 px**. A span of *n* units = `n·U + (n−1)·G`.
- In the Start gallery a caption label (12 px `caption`, 2 lines max, centered) sits **under** each tile. Row pitch = U + 4 + 16 + G = 96 px.

| Size | Code | Grid | Pixels | Shape | Typical content |
|---|---|---|---|---|---|
| Small circle | `S` | 1×1 | 56 Ø centered in 64 | circle | single action: Timer, Screenshot, Calculator, Dark Mode |
| Wide pill | `W` | 2×1 | 140×64 | pill (r = full) | toggle + status text: Wi-Fi "Home-5G", Bluetooth "2 devices" |
| Large square | `L` | 2×2 | 140×140 | squircle r=xl | scenes, widgets, Now Playing, Window Layout presets |
| Wide slider | `X` | 4×1 | 292×64 | rounded rect r=lg | Display brightness, Sound volume |
| App tile | `A` | 1×1 | 64×64 icon | app squircle | pinned apps, recent files (file-type icon) |

A control declares which sizes it supports (Control API, docs/06 §7). The gallery shows its default size. In edit mode you can cycle sizes.

## 2. Wireframe (100% scale, light mode)

```
             ┌──────────────────────────────────── 880 px ────────────────────────────────────┐
             │ ╭──────────────────────────────╮                                      [ ⌁ ] [⏻] │ ← 56 px header
             │ │ 🔍  Search apps, files, controls…│ ← glass field, r=sm, focus ring on open       │
             │ ╰──────────────────────────────╯                                                 │
             ├──────── 232 px ─────────┬──────────────── 648 px gallery ───────────────────────┤
             │╭───────────────────────╮│  SUGGESTIONS ──────────────────────────────────────── │ ← section header
             ││▣ All                  ││  (A)Terminal (A)Files  ( S )Timer [W Wi-Fi: Home-5G ]  │   caption2, tertiary,
             │╰───────────────────────╯│   Terminal    Files     Timer       Wi-Fi             │   hairline divider
             │ ▣ Apps                  │  (A)report.pdf (A)Notes                               │
             │ ▣ Battery               │  ─────────────────────────────────────────────────── │
             │ ▣ Clock                 │  PINNED ──────────────────────────────────────────── │
             │ ▣ Connectivity          │  (A)(A)(A)(A)(A)(A)(A)(A)                              │
             │ ▣ Desktop & Files       │  ─────────────────────────────────────────────────── │
             │ ▣ Display & Brightness  │  BATTERY ─────────────────────────────────────────── │
             │ ▣ Fast User Switching   │  [W 🔋 87% · 5h 10m ]  [W ⚡ Power mode: Balanced ]     │
             │ ▣ Focus                 │  CLOCK ───────────────────────────────────────────── │
             │ ▣ Home                  │  ( S )   ( S )      ( S )                              │
             │ ▣ Keyboards             │  Alarm  Stopwatch   Timer                              │
             │ ▣ Lock Screen           │  CONNECTIVITY ────────────────────────────────────── │
             │ ▣ Notes                 │  [W Share: Contacts ] [W Bluetooth: On ] [W Wi-Fi: …]  │
             │ ▣ Now Playing           │  NOW PLAYING ─────────────────────────────────────── │
             │ ▣ Screenshot            │  ┌──────────┐                                          │
             │ ▣ Shortcuts             │  │ L artwork │                                         │
             │ ▣ Sounds                │  │ ⏮ ⏯ ⏭   │                                          │
             │ ▣ Utilities             │  └──────────┘                                          │
             │ ▣ Voice Memos      ▾    │                      … (scrolls)                       │
             ├─────────────────────────┴─────────────────────────────────────────────────────────┤
             │ (◉) Wren Ortiz   ⚙ Settings   📁 Files        Drag a control to place it in…  [ Done ] │ ← 64 px footer
             └───────────────────────────────────────────────────────────────────────────────────┘
                                         ▲ 12 px gap above taskbar
```

Legend: `( S )` circle tile · `[W …]` wide pill · `(A)` app tile · `L` large square · `▣` 24 px colored rounded-square category icon (r=6).

### 2.1 Panel geometry
- Size 880 × 680 at 100%. It shrinks proportionally on small displays: min 640 × 520. Below that it goes full-height with the sidebar collapsed into a top chip row.
- Radius `panel` (28). Heavy blur tier. Shadow level 3. Floats 12 px above the taskbar, horizontally aligned with the Start button (centered taskbar → centered panel; left-aligned → left edge aligns with the taskbar's padding).
- Padding 16 px. Header 56 px. Footer 64 px. Sidebar 232 px. Gallery = 648 px → **8 columns** (8·64 + 7·12 = 596 px) plus 26 px padding each side.

### 2.2 Header
- Search field: 360 × 36, r=sm, light tier fill, 16 px magnifier glyph, placeholder in tertiary color. **It is auto-focused on open** and shows the accent focus ring.
- Right: an Edit button (⌁, a circle tile `S` at 32 px) and a Power circle. Power opens a glass menu: Sleep, Restart, Shut down, Lock, Sign out, Switch user.

### 2.3 Sidebar
- Rows 36 px tall with a 24 px colored icon and a `callout` label. The list scrolls independently (overscroll uses a spring).
- The selected row gets a **glass highlight pill** (light-tier fill, r=sm, inner hairline). It slides to the new row on the `snappy` spring.
- Selecting a category scrolls the gallery to that section (scroll-spy works in reverse too: scrolling the gallery moves the pill).
- "All" shows every section. Other entries filter the gallery to one section.
- Default categories: All, Apps, Battery, Clock, Connectivity, Desktop & Files, Display & Brightness, Fast User Switching, Focus, Home, Keyboards, Lock Screen, Notes, Now Playing, Screenshot, Shortcuts, Sounds, Utilities, Voice Memos, plus any category a third-party control registers (sorted alphabetically after the built-ins).

### 2.4 Gallery
- Sections: **Suggestions** first (up to 8 items). Ranked locally by time of day, recency, frequency, and current context (e.g. a headset was connected → Sound output). Then **Pinned** apps (user-ordered). Then **Recent** files (8). Then one section per category.
- Section header: `caption2` uppercase, tertiary color, a 1 px hairline to the right of the label, 24 px top margin.
- Packing: tiles flow left→right with dense packing. L tiles anchor first, then W, then S/A fill holes. The order is stable for a given set, so the layout doesn't jump.
- Each tile shows live state: a Bluetooth pill reads "On · 2 devices", Battery reads "87% · 5h 10m".

### 2.5 Footer
- **Normal mode:** user avatar + name (click → account menu), Settings, Files, and Power shortcut circles.
- **Edit mode** (Edit button, or long-press/drag of any tile): left shows the hint `Drag a control to place it in Control Center or the taskbar, or onto the desktop.` (secondary color). Right shows an accent **Done** button: pill, 88 × 32, on-accent text, `Enter` activates it.

## 3. Search
- Type-to-search: any printable key with no modifier, while the panel is open, goes to the field, even if focus was on a tile.
- Results replace the gallery with grouped results: **Best match** (L-style card with actions), Apps, Controls (rendered as their live tiles, so you can toggle Bluetooth straight from results), Settings, Files, Web (off by default; a toggle in Settings ▸ Search; never sends keystrokes until enabled).
- Index: local only, incremental via filesystem change journal. Target: first results in ≤ 50 ms after keystroke for a 1 M-file index.
- Prefix and fuzzy matching (initials "ff" → "Firefox-like browser"). Unicode-normalized and locale-aware collation.

## 4. Drag and drop rules
| Source | Target | Result |
|---|---|---|
| Any control tile | Control Center (open or the tray pill, which springs it open after 400 ms hover) | Inserted at the drop slot in its current size. If no slot fits that size, the next supported smaller size is used. If none fits, the drop is refused with a shake (or a fade under Reduce Motion). |
| Control tile | Taskbar tray area | Becomes a tray pill. Only `S` or `W` controls that declare `taskbar` placement are accepted. |
| Control tile | Desktop | Becomes a desktop widget at that size, snapping to a 16 px desktop grid. |
| App tile | Taskbar app area | Pinned at the drop index. |
| App tile | Desktop | Creates a shortcut. |
| File (recent) | Any app window or folder | Standard file drag (copy/move per modifier: Ctrl copy, Shift move, Alt link). |
| Tile | Back into gallery | No-op. The gallery is a catalog: dragging never removes from it. |

- Drag lift: the tile scales to 1.06, shadow goes to level 2, and the source spot shows a dashed placeholder.
- Valid targets show a 2 px accent outline glow. Invalid targets show nothing. The cursor badge shows `+` for add and `⊘` for refused.
- Keyboard alternative (required for a11y): focus a tile → `Shift+F10` or the Menu key → "Add to Control Center", "Add to Taskbar", "Add to Desktop", "Pin to Start". Tiles show a "+" badge on hover/focus that opens the same menu.

## 5. Context menu (glass, medium tier, r=lg)
`Add to Control Center` · `Add to Taskbar` · `Add to Desktop` · `Pin to Start / Unpin` · ─ · `Open settings for <control>` · `Size ▸ (S / W / L)` · (apps) `Run as administrator…` (capability-elevation prompt) · `Uninstall`.

## 6. Keyboard model
| Key | Action |
|---|---|
| Win / Ctrl+Esc | Toggle Start (focus in search) |
| Typing | Search |
| ↓ from search | Into gallery, first tile |
| ← → ↑ ↓ | Move through the tile grid. Edges cross sections. ← at column 0 goes to the sidebar. |
| Tab / Shift+Tab | Cycle regions: search → sidebar → gallery → footer |
| Enter / Space | Launch app / toggle control |
| Alt+Enter or → on a tile with detail | Expand detail (e.g. Wi-Fi list) |
| Shift+F10 / Menu | Context menu |
| Ctrl+E | Enter/exit edit mode |
| Esc | Clear search, then exit edit mode, then close the panel |

Focus is always visible (focus ring), and arrow-key motion uses the geometric nearest neighbour in the direction pressed.

## 7. Motion
Open: from 12 px below plus scale 0.96, with opacity and backdrop blur ramping in on the `default` spring. Close: `snappy`. Search results crossfade in 120 ms. Category scroll is a spring-driven scroll.

## 8. Acceptance criteria (Phase 4)
- Radius measured on screenshots: panel corner 28 ± 0.5 px, tiles per table (automated SDF-edge sampling test).
- Border: 1 px gradient present. Top-left pixel alpha > bottom-right pixel alpha (pixel probe test).
- Open-to-first-frame ≤ 1 frame after the key event. Search field focused (a11y tree check). p99 frame ≤ 8.33 ms during the open animation.
- All rows of §6 pass an input-injection test. Every drag rule in §4 has a test.
