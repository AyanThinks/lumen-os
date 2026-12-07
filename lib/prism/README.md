# lumen-prism — compositor core

**Status:** partial (CPU reference renderer; GPU backend not started)

The scene, window manager, damage tracking and glass-cache model behind the Prism display server. It's `no_std + alloc`, so the same code runs in the OS (`services/prism`) and on the host (`tools/prism-hosted`, tests).

- Damage rectangles are tagged with the z-index of the layer that caused them. Damage can only invalidate glass caches of layers above its source.
- Each window and the taskbar has a cached glass rendering (blurred backdrop, tint, border, decorations). Caches rebuild only when something beneath them changes, so cursor and text updates never re-blur.
- Window management: z-order, focus, title-bar drag, close/minimize/maximize controls, snapping with Win+←/→/↑/↓ (work area excludes the taskbar), Alt+Tab, Win+D, Win+G (performance HUD), and minimize to the taskbar with a genie warp.
- Animations are spring-driven (token springs) and run on window snapshots; real glass is rebuilt when the motion ends.

Tests (`cargo test -p lumen-prism`): window-manager geometry, incremental vs full render (pixel-exact across 9 operations), cursor motion never rebuilding glass, springs, animation end state, and 3 golden images (PSNR ≥ 40 dB vs `design/golden/`).
