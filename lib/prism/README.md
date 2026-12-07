# lumen-prism — compositor core

**Status:** partial (CPU reference renderer; GPU backend not started)

The scene, window manager, damage tracking and glass-cache model behind the Prism display server. It's `no_std + alloc`, so the same code runs in the OS (`services/prism`) and on the host (`tools/prism-hosted`, tests).

- Damage rectangles are tagged with the z-index of the layer that caused them. Damage can only invalidate glass caches of layers above its source.
- Each window and the taskbar has a cached glass rendering (blurred backdrop, tint, border, decorations). Caches rebuild only when something beneath them changes, so cursor and text updates never re-blur.
- Window management: z-order, focus, title-bar drag, close/minimize/maximize controls, snapping with Win+←/→/↑/↓ (work area excludes the taskbar), Alt+Tab, Win+D, Win+G (performance HUD), and minimize to the taskbar with a genie warp.
- Animations are spring-driven (token springs) and run on window snapshots; real glass is rebuilt when the motion ends.

Tests (`cargo test -p lumen-prism`): window-manager geometry, incremental vs full render (pixel-exact across 9 operations), cursor motion never rebuilding glass, springs, animation end state, and 3 golden images (PSNR ≥ 40 dB vs `design/golden/`).

## Shell (Phase 4)

The desktop shell runs inside the compositor (ADR-007).

**Modules**
- `shell`: settings model, Start and Control Center layout and painting, calendar, PNG encoder
- `controls`: the 20 controls plus app tiles, sizes and categories, and grid packing
- `icons`: procedural glyphs
- `panels`: overlay panels with their own glass caches, input routing, and the shortcut engine

**Panels**
- Start (Controls Gallery: search, 13 categories, keyboard navigation, context menu, edit mode)
- Control Center (tiles, toggles, sliders, edit mode with add/remove/reorder)
- notification center with calendar, and toasts with Do Not Disturb
- clipboard history (Win+V)
- Alt+Tab switcher with live thumbnails, in MRU order

**Desktop-wide features**
- the taskbar tray and clock
- light and dark themes, Reduce Transparency, and brightness and Night Light as a post-process
- screenshots
- every system shortcut from `config/shortcuts/*.toml`, resolved by `lumen-shortcuts`

**Key routing order:** switcher, then Super tap, then system shortcuts, then the open panel, then the focused window.

**Tests** (`tests/shell.rs`) cover:
- search and launch
- keyboard navigation and Esc behaviour
- theme and settings persistence round-trip
- Control Center edit (add, remove, reorder)
- brightness post-process
- the MRU switcher and Alt+F4
- toasts, expiry and Do Not Disturb
- clipboard paste
- screenshot PNG validity
- app shortcuts

They also include 5 more goldens, and incremental-vs-full pixel equality with each panel open. That equality check found and fixed a Phase 3 `raise()` damage-ordering bug.

**Not done:**
- Reduce Motion is stored but not applied.
- Control Center drag-to-reorder by mouse (keyboard reorder works).
- Snap layouts flyout, virtual desktops, and region-select screenshots (Win+Shift+S captures the full screen).
- Pointer events are not forwarded to client apps.
