# Phase 3: the Prism compositor, the Liquid Glass renderer and the window manager

## Goal
Replace "one full-screen program owns the framebuffer" with **Prism**, a compositing window manager. Apps draw into shared-memory surfaces. Prism owns the screen and composites them with server-side Liquid Glass window chrome, layered shadows, backdrop blur with caching, damage tracking, spring animations, snapping and minimize-to-taskbar. Phase 3 ends with a demo scene: wallpaper, 4 glass windows (one of them the real terminal app) and a taskbar mock, all driven by mouse and keyboard.

## The GPU decision (made up front)
**Lumen has no GPU driver in this phase, and the plan here doesn't pretend otherwise.** ADR-004 puts real GPU support behind a linuxkpi + Mesa driver host. That's a multi-quarter effort, and it can't be developed or tested in this environment: there's no GPU, and QEMU's virtio-gpu 3D needs a host GPU. So:
- Prism's renderer sits behind a `Renderer` boundary, and the **CPU renderer (`lumen-glass`) is the reference implementation**. The GPU backend (wgpu/Vulkan) slots in behind the same scene, damage and cache model later.
- Performance is measured honestly on the CPU path, on the host (release build) and in QEMU. The 2 ms GPU glass budget from docs/06 can't be measured, and isn't claimed.
- The design keeps the CPU path viable: damage tracking and per-window glass caches mean typical frames (cursor motion, a text update) don't re-blur anything.

## File plan
```
lib/glass/          + ARGB client-surface blending, squircle-clipped blits, text (Noto Sans Mono), cursor, genie warp
lib/prism/          compositor core (no_std + alloc, host-testable):
  damage.rs         region (rect list, coalescing)
  anim.rs           springs from tokens
  scene.rs          windows, z-order, focus, taskbar, server-side decorations
  wm.rs             hit testing, drag/move, snap (½, maximize, restore), minimize/restore, focus cycling
  render.rs         compositor: wallpaper cache, per-window glass cache, damage-limited composition, HUD
lib/proto/display   client protocol: CREATE (→ surface + shared VMO), COMMIT(damage), events (key, pointer, resize, close, focus)
services/prism/     OS integration: framebuffer, PS/2 keyboard + mouse input, client channels, demo windows
services/term/      becomes a Prism client (draws text into its surface; Prism draws the window)
drivers/ps2/        + PS/2 mouse (aux port, IRQ 12)
tools/prism-hosted/ host binary: renders the demo scene and animations to PNG, runs the benchmarks
```

## Acceptance tests
**Host (`cargo test -p lumen-prism`, `cargo xtask prism`)**
1. WM geometry: snap left/right/maximize/restore work against the work area (screen minus taskbar), focus order is right, minimize/restore round-trips, and hit testing finds title bar, controls, taskbar icons and resize corner.
2. Damage: moving a window damages exactly old ∪ new bounds (plus shadow and blur reach), and a text update damages only its rect. Rendering only the damage gives the **same pixels** as a full re-render.
3. Springs: every token spring settles within its validated time, and interrupting a spring keeps its velocity.
4. Golden images at 640×400: demo scene, focused vs unfocused window, minimized state. Rendered pixels must match the committed goldens (PSNR ≥ 40 dB).
5. Performance report on the host CPU (release) at 1280×800 and 2560×1440: full frame, cursor move, window drag, text update. Gate: a cursor-move frame at 1440p must take ≤ 2 ms on the host CPU. That proves the damage and caching design, not GPU speed.

**QEMU (`cargo xtask test`)**, with all Phase 1 and 2 tests kept:
6. Boot to the desktop: wallpaper, 4 windows and a glass taskbar. Screenshot checks for the window border gradient, shadows, a focused window brighter than unfocused ones, and the taskbar pill.
7. The terminal is a Prism client. The whole Phase 2 shell session passes unchanged.
8. Mouse: drag a window by its title bar using QEMU's PS/2 mouse. The log and screenshot show the new position.
9. Keyboard: Win+← snaps the focused window to the left half, and Win+↑ maximizes it (geometry in the log).
10. Minimize: clicking the yellow control minimizes to the taskbar, and clicking the taskbar icon restores it.

## Results

Everything passes locally. Host tests ran natively. The QEMU tests ran under TCG software emulation (no KVM here), and the full regression of all phases passes: Phase 1 14/14, Phase 2 39/39, Phase 3 17/17. CI hasn't run yet because the repository has no remote.

| # | Test | Result |
|---|---|---|
| 1 | Window-manager geometry | ✅ snap left/right/maximize/restore within the work area, focus, Alt+Tab, Win+D, taskbar restore, title-bar drag, close and maximize controls |
| 2 | Damage correctness | ✅ incremental rendering is **pixel-identical** to a full re-render after each of 9 operations (move, raise, content update, snap, minimize, HUD, restore). Cursor motion never rebuilds glass. |
| 3 | Springs | ✅ all 5 token springs settle under 900 ms simulated, and retargeting keeps velocity |
| 4 | Golden images | ✅ 3 goldens at 640×400 (`design/golden/`), PSNR ≥ 40 dB |
| 5 | Performance (host CPU, release) | ✅ 1440p: cursor frame **0.49 ms** (gate ≤ 2 ms), text-line update 0.02 ms, drag frame 4.9 ms (snapshot), drop with glass rebuild 60 ms, focus change 72 ms. 1280×800: first frame 49 ms. |
| 6 | Desktop in QEMU | ✅ 4 windows and a glass taskbar. Pixel checks: luminous top border, gradient direction, shadow, focused brighter than unfocused, taskbar pill. |
| 7 | Terminal as a Prism client | ✅ the full Phase 2 shell session (39 checks) passes unchanged through Prism |
| 8 | Mouse drag | ✅ the window moved by exactly (+120, −80) after drag events from the PS/2 aux port |
| 9 | Keyboard snapping | ✅ Win+← left half, Win+↑ maximize, Win+↓ restore |
| 10 | Minimize / restore | ✅ the yellow control minimizes; clicking the taskbar icon restores |
| — | Client resize | ✅ Win+← on the terminal gives it a new 612×670 surface (84×34 cells), and the shell keeps working |

![Prism desktop in QEMU after the scripted session](../img/phase3-desktop-qemu.png)

![Genie minimize/restore frames, rendered by prism-hosted](../img/phase3-genie-strip.png)

**Honest limits:**
- **No GPU backend.** The 2 ms GPU glass budget from docs/06 can't be measured here and isn't claimed. The CPU path is the reference.
- Under TCG the OS takes **1–7 s** for frames that rebuild glass, because user programs use soft-float. Cursor and text frames are fast. KVM, or a future SSE-enabled user ABI (which needs FPU context switching in the kernel), fixes this. Animations are turned off in test mode for determinism.
- No double buffering of client surfaces, so tearing is possible.
- No proportional font yet (titles use Noto Sans Mono Bold).
- The Alt+Tab *switcher UI*, snap-layouts flyout and Start menu come in Phase 4.
