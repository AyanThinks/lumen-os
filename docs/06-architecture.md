# 06 — Architecture and Tech-Stack Decisions

Each decision lists: **choice**, **why**, **trade-offs accepted**, **risk**. Decisions are ADRs. A change requires a new ADR in `docs/adr/`.

```
┌──────────────────────────────────────────── user space ────────────────────────────────────────────┐
│  Apps (native .lpk)   Win32 apps (Wine-based + DXVK/VKD3D)   Linux ELF apps (ABI personality)         │
│        │                     │                                    │                                 │
│  SDK: Facet UI toolkit · design tokens · Control API · a11y tree · portals (file picker, share…)    │
│        │ Wayland-style protocol (lumen-wl + standard xdg-shell)                                     │
│  ┌─────▼──────────────────────────┐   ┌──────────────┐  ┌──────────────┐  ┌─────────────────────┐  │
│  │ Compositor "Prism"             │   │ Shell (in-   │  │ Session/login │  │ Services: netd,     │  │
│  │  scene graph · glass renderer  │◄─►│ process      │  │ "Gate"        │  │ audiod, powerd,     │  │
│  │  WM · shortcut engine · anim   │   │ plugins)     │  └──────────────┘  │ searchd, updated,   │  │
│  └─────┬──────────────────────────┘   └──────────────┘                    │ pkgd, notifyd, bt   │  │
│        │ render HAL (wgpu)                                                 └─────────────────────┘  │
│  ┌─────▼──────────────┐  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐                     │
│  │ GPU driver host    │  │ FS server    │  │ Net stack    │  │ Driver hosts │  (each an isolated   │
│  │ (Mesa/Vulkan port, │  │ "Strata" CoW │  │ (smoltcp →   │  │ USB, NVMe,   │   process; restart   │
│  │ virtio-gpu, simpledrm)│ + VFS         │  │ own TCP)     │  │ HDA, input…) │   on crash)          │
│  └────────────────────┘  └──────────────┘  └──────────────┘  └──────────────┘                     │
├──────────────────────────────────────────── kernel (Rust, no_std) ─────────────────────────────────┤
│  "Lumen kernel": capabilities · address spaces · threads · scheduler (EEVDF-like + RT class) · IPC   │
│  (sync call/reply + async shared-memory rings) · IRQ→notification routing · IOMMU · timers · SMP    │
└───────────────────────────────────────────── UEFI firmware ─────────────────────────────────────────┘
```

## ADR-001 Kernel: capability-based microkernel, written in Rust
- **Choice:** a small microkernel. In kernel: address spaces, threads, scheduling, IPC, capabilities, IRQ routing, IOMMU programming, and timers. Everything else (drivers, FS, network, compositor) runs in user space. The design is inspired by seL4/Fuchsia/Redox, with no code copied.
- **Why:** crash isolation for drivers (principle 3). A small trusted computing base (target < 30k LoC kernel). Capabilities map naturally onto app sandboxing (ADR-010). Rust removes memory-safety bugs, the largest CVE class.
- **Trade-offs vs. hybrid (NT/XNU):** IPC cost on hot paths. Mitigations: (1) shared-memory ring buffers for bulk data (storage, network, GPU command streams). The kernel only signals, it doesn't copy. (2) A "fastpath" synchronous call/reply with register-only payloads, with a target of < 1 µs round trip on modern x86. (3) Graphics buffers are shared via capability-protected memory objects (zero-copy, dma-buf-like).
- **vs. monolithic (Linux):** we give up Linux's driver base. That's the single largest risk (see ADR-004 for mitigation).
- **Risk:** performance tuning of IPC is a multi-month effort. Phase 6 includes an IPC benchmark gate (call/reply p50 < 1 µs, p99 < 5 µs).
- `unsafe` policy: only in `kernel/arch` and `kernel/mm`, each block has a `// SAFETY:` comment, and Miri/Kani proofs are run where feasible.

## ADR-002 Architectures
x86_64 first (QEMU q35 + OVMF, then real hardware). aarch64 (QEMU virt, then a Snapdragon/Apple-class later) in Phase 6+. The arch code sits behind the `kernel/arch` trait from day one.

## ADR-003 Boot
- **Choice:** our own UEFI loader (`boot/lumen-boot`, Rust on the `uefi` crate). It loads a signed kernel + init ramdisk ("initfs") and hands over a memory map, framebuffer (GOP), ACPI RSDP, and boot-time capabilities.
- **Secure Boot:** loader signed by our key (users can enroll their own MOK-style key; shim-style signing for the stock Microsoft CA is optional and a distribution decision). The loader verifies the kernel and initfs signatures (Ed25519). The kernel verifies each user-space service at spawn (dm-verity-like hash tree on the system image, ADR-012). TPM 2.0 measured boot (PCR 7/11) unlocks the disk key.
- **Fast init:** `init` is a dependency-graph service manager. It starts services in parallel, socket/IPC-endpoint activated (lazy), and the compositor and login start before networking. Budget: firmware hand-off → login screen ≤ 4 s.
- **Glass boot animation:** the loader draws the logo via GOP. The kernel keeps a simple framebuffer console (debug only, hidden by default). When the GPU driver comes up, Prism cross-fades the logo into a glass card. If no GPU arrives within 2 s, it uses the software renderer.
- *Phase 1 status:* the loader verifies a SHA-256 digest that `cargo xtask` pins into the loader binary at build time. That's an integrity check (tested with a tampered kernel), not yet an authenticity check. Ed25519 signatures plus Secure Boot signing replace it in Phase 6.
- **Why not GRUB/Limine?** Fewer moving parts in the Secure Boot chain, and a loader we fully control for A/B slot selection (ADR-012). Limine is a fallback if the loader blocks Phase 1, which is low risk.

## ADR-004 Drivers: user-space driver hosts with crash isolation
- Each driver is a user process holding only the capabilities it needs: MMIO ranges, IRQ notifications, DMA buffers via IOMMU domains. A driver can't DMA outside its buffers.
- `devmgr` enumerates PCI/ACPI/USB, matches drivers by manifest, and restarts crashed drivers (with exponential backoff). Clients see a transient `EAGAIN`-like error, and the storage/net layers retry.
- Native Rust drivers first: virtio-*, NVMe, AHCI, xHCI + HID, Intel HDA, e1000/igc, PS/2, i8042, ACPI via `acpica` port (or `acpi`/`aml` crates).
- **GPU (biggest risk):** writing modern Intel/AMD/NVIDIA Vulkan drivers from scratch isn't feasible. Plan: a **"linuxkpi" shim** (like FreeBSD's drm-kmod) that runs upstream Linux DRM kernel drivers (i915/xe, amdgpu) inside an isolated user-space driver host, plus **Mesa** (ANV/RADV) for Vulkan userspace. GPL code is confined to that process boundary (license note in `third_party/`). For QEMU: virtio-gpu (2D first, then Venus/virgl for 3D). There's always a CPU software-render fallback.
- **Wi-Fi/Bluetooth:** same shim approach for iwlwifi/ath; BlueZ-equivalent stack native. Also high risk; tracked separately.

## ADR-005 Filesystem: "Strata", copy-on-write
- **Choice:** a new CoW B-tree filesystem (APFS/btrfs/ZFS-inspired) as a user-space server.
  - Copy-on-write for all metadata and data. Checksums on everything (BLAKE3 for metadata, xxh3 or BLAKE3 for data, configurable).
  - O(1) **snapshots** and clones. **Versioning:** automatic hourly snapshots of `/home` with thinning (Time-Machine-like), exposed as "Previous versions" in Files.
  - Per-volume **encryption:** AES-256-XTS (with hardware AES) or Adiantum (without). Keys are wrapped by the TPM + user password (ADR-011). Per-user home volumes get separate keys.
  - Inline compression (zstd), reflinks, case-insensitive-preserving option for Windows-compat volumes.
- Also: FAT32 (ESP; rw), exFAT (rw), ext4 and NTFS (read first, write later).
- **Trade-off:** a new FS is the riskiest thing to lose data with. Mitigations: the system image is read-only and verified (ADR-012), so a bug can't brick boot. Strata is introduced in Phase 2 for `/home` only after passing a crash-consistency torture suite (power-cut simulation in QEMU, `xfstests`-style generic tests ported). Until then, `/home` can live on ext4-via-compat. Phase 2 exit requires 72 h of fuzzing plus crash testing with zero corruption.

## ADR-006 Graphics: compositor "Prism" and the Liquid Glass pipeline
- **Protocol:** a Wayland-compatible display server (so toolkits and XWayland-like bridges port easily), plus `lumen-wl` extensions: `glass_surface_v1` (request blur tier/tint/contrast regions), `control_v1`, `taskbar_v1` (badges, progress, jump lists), `animation_v1` (declarative compositor-driven transitions).
- **Render HAL:** `wgpu` (Vulkan backend on hardware, GL fallback). Hosted development runs Prism as a window on a Linux/Windows/macOS host, so the glass work (Phase 3) can start in parallel with drivers. A pure-CPU renderer (`tiny-skia`-class, NEON/AVX2) serves no-GPU machines with glass disabled.
- **Scene:** retained scene graph per output. Each surface = buffer + transform + glass params + shape (squircle SDF params).
- **Glass pass per frame:**
  1. **Damage tracking:** collect damaged rects. For each glass surface, *expand* damage behind it by 3σ (blur reach). If nothing under a glass surface changed, reuse its cached blurred backdrop (the dominant case, since most frames only change content *on* the glass).
  2. **Backdrop capture:** render the layers below the surface into an offscreen region, only for damaged glass, clipped to its bounds + 3σ.
  3. **Downsample + dual-Kawase blur** (tiers: ½/¼/⅛ downsample; 3–5 passes), then saturation and tint in the final upsample pass. Per-tier pass offsets are calibrated in tests against a reference Gaussian (PSNR ≥ 38 dB).
  4. **Composite shader** (one draw per glass surface): squircle SDF → coverage AA, edge-band refraction (normal from ∇SDF), tint with adaptive alpha, noise, inner glow, gradient border, inner stroke, and specular (cursor-angle uniform). Then content and shadow (cached 9-slice).
  5. **Adaptive contrast:** a compute pass reduces the luminance of the ¼-res backdrop under each `ContrastRegion` (mean + p90 via a 64-bin histogram) and feeds next frame's tint alpha (low-pass filtered).
- **Frame budget at 1440p/120 Hz on Intel Iris Xe:** total GPU ≤ 6 ms. Glass ≤ 2.0 ms with 6 visible glass surfaces, ≤ 0.6 ms when backdrops are cached. Degrade per docs/01 §7 if the budget is missed.
- **Also:** direct scan-out for fullscreen apps (bypass composition), HDR (scRGB/PQ pipeline, per-output tone mapping), multi-monitor with mixed refresh rates (independent per-output clocks), VRR, **fractional scaling** (logical coordinates, buffers at ceil(scale), compositor downsample with Lanczos; toolkit renders at exact fractional scale via `fractional_scale_v1` where supported), explicit sync.
- **Window manager:** in Prism. Handles snap layouts, snap assist, virtual desktops, Stage Groups, genie mesh animation, Alt+Tab with live textures, and window rules.

## ADR-007 Shell and Control API
- The shell (taskbar, Start/Controls Gallery, Control Center, notifications, lock, OSDs, widgets) runs as **in-process plugins of Prism**, written in Facet. It runs in a separate thread with a watchdog. A crash in a shell plugin restarts that plugin without losing windows.
  *Trade-off:* in-process is faster and has no latency cliffs (it's what makes 1-frame panel opens possible). A plugin crash could take Prism with it, which is mitigated by Rust + `catch_unwind` boundaries + supervisor restart with session restore. Alternative (separate process) is kept as an option behind the same protocol.
- **Control API** (`sdk/control`): apps and services publish controls over IPC:
  ```rust
  Control {
      id: "org.lumen.bluetooth",       // reverse-DNS, stable
      kind: Toggle | Slider | Button | Media | Status | Custom(view),
      sizes: [S, W, L],                 // supported; first = default
      placements: [Gallery, ControlCenter, Taskbar, Desktop],
      category: "Connectivity",
      state: { on: bool, title, subtitle, value: f32, icon, progress, badge },
      actions: { primary, secondary, increment, decrement },
      detail: Option<ViewDescriptor>,   // expanded view (list of items/actions)
      shortcut: Option<Chord>,          // registered via shortcut engine (R2/R3)
      capability: "net.bluetooth.toggle",// required to *invoke*; the publisher holds it
  }
  ```
  The shell renders controls (apps never draw tiles), so every tile looks consistent and can't spoof other tiles. `Custom(view)` is limited to L size, rendered in a sandboxed sub-surface with a visible app badge.
- Registered controls appear automatically in the Start gallery under their category. Placement is user-driven only. Apps can't add themselves to the Control Center or taskbar.

## ADR-008 Design system and SDK ("Facet")
- **Facet:** a Rust retained-mode UI toolkit with declarative views, reactive state, flexbox and grid layout (`taffy`), text via `cosmic-text`/`swash`/`rustybuzz`, a11y via AccessKit, IME, and RTL. Components from docs/01 §8.
- Tokens are compiled from `tokens.json` into Rust (`build.rs`), CSS (for web views), and a C header (for the C ABI). Third-party apps inherit radii, borders, blur tiers, and motion automatically. Theming API: `Theme::current()`, `on_theme_change`, `GlassMaterial::{Light,Medium,Heavy}`.
- Language bindings: Rust first-class. A stable **C ABI** (`libfacet`) enables C/C++/Swift/Zig/Python. A GTK/Qt platform-theme plugin makes existing Linux apps (via ADR-009) look native-ish.

## ADR-009 App compatibility
1. **Native:** `.lpk` packages (ADR-012 format) of ELF binaries linked against the Lumen libc (`relibc`-style, Rust) and the SDK.
2. **Linux ABI personality:** a user-space server implements the Linux syscall ABI (like WSL1 / FreeBSD Linuxulator) for unmodified ELF binaries. It needs futex, epoll, signals, `/proc` essentials, and memfd. Graphical apps connect via Wayland to Prism. This also unlocks most of the Linux userland and…
3. **Windows apps:** **Wine** (LGPL, unmodified upstream + patches upstreamed) running on the Linux personality, with **DXVK/VKD3D-Proton** for DirectX → Vulkan. `.exe` files open in a per-app sandboxed "bottle". The Store can ship curated configs. This is the realistic path; a from-scratch Win32 implementation isn't.
   - **Limitation, stated up front:** kernel-mode anti-cheat games and drivers won't work. Some DRM won't either.
- **Risk:** the Linux personality is large (Phase 5). Its fidelity is measured by a test corpus (LTP subset + top-200 Flatpak-class apps + top-100 Proton-rated games).
- *Phase 5 status:* **deviation, documented.** The Linux personality v0 is an **in-kernel** shim (`kernel/src/syscall/linux.rs`, about 25 syscalls, static binaries, stdio only), not a user-space server. Moving it out needs syscall-forwarding IPC with register access, planned after Phase 6. Windows support today is `winrun`, a user-space PE32+ loader with a kernel32 console subset. It is **not Wine**. Wine stays the plan once the personality can run it. Both corpora run in CI (`docs/phases/phase-5.md`).

## ADR-010 Security model (summary; detail in docs/07)
Capabilities everywhere. Apps get *no* ambient authority, only handles granted by manifest + user consent through **portals** (file picker returns a file capability, not a path). Admin = a time-limited capability grant through the Gate prompt on a secure desktop. There's no global root for apps.

## ADR-011 Accounts and encryption
Local accounts by default (cloud sign-in optional, never nagged). The disk key is sealed to TPM PCRs + PIN/password, and the recovery key is shown once at setup. Per-user home encryption is unlocked at login (Argon2id-stretched password wraps the key).

## ADR-012 Packages and updates
- **System image:** read-only, verified (Merkle tree, root hash signed), with **A/B slots** on Strata subvolumes. An update writes slot B in the background (low I/O priority), verifies it, and marks it *pending*. The next reboot, **at the time the user chose**, boots B. If B fails health checks 3×, the loader falls back to A automatically. Settings and the boot menu have "Roll back". There are no forced reboots, ever. Security updates show a notification the user can dismiss indefinitely, plus an optional "install at next restart".
- **Apps:** `.lpk` = content-addressed, signed, sandboxed bundles (manifest declares capabilities). Atomic install via reflinked trees and deduplicated chunks. Delta updates. Sources: the official Store (optional), and any user-added repo.
- `pkgd` provides a CLI (`lpk install/remove/rollback`) and a GUI Store.
- *Phase 5 status:*
  - Implemented: A/B slots on the ESP (preallocated files, `boot.cfg` attempt counter, loader-side Ed25519 verification of slot manifests), init health confirmation, and automatic rollback after 3 attempts, all tested with a deliberately broken update.
  - Apps: signed `.lpk` packages with staging + atomic rename, plus `pkg rollback`. The CLI lives in the shell (`pkg`, `update`). There is no separate `pkgd` service and no Store GUI yet.
  - Slots are files on the ESP, not Strata subvolumes. There's no Merkle-verified read-only system image yet: the initfs is verified as a whole by SHA-256.

## ADR-013 Local-first AI (optional)
Off by default and installed as a separate package. Smart search (semantic file/settings search via a small on-device embedding model) and an assistant (on-device LLM via a vendor-neutral inference service using GPU/NPU). Strictly opt-in for any cloud model, with per-request disclosure. It has no access to files beyond the search index without per-session consent.

## ADR-014 Languages and tooling
Rust **stable**, pinned via `rust-toolchain.toml` (1.97.0). *Phase 1 update:* nightly turned out to be unnecessary. Interrupt entry uses hand-written assembly stubs instead of `abi_x86_interrupt`, and the `x86_64-unknown-none` / `x86_64-unknown-uefi` targets ship prebuilt `core`/`alloc`. Build: Cargo workspace + `xtask` (Rust) for images and QEMU runs. No Make/CMake except in vendored third-party code. CI: GitHub Actions (format, clippy -D warnings, unit tests, Miri for `no_std` libs, QEMU boot tests with serial-log assertions, token/shortcut validators, golden-image tests from Phase 3).

## ADR-015 Core apps
All are Facet apps: **Files** (tabs, panes, Previous versions, Quick Look-style preview on Space), **Terminal** (GPU text, tabs, profiles; PowerShell-like and POSIX shells), **Settings** (single app, searchable, every setting is also scriptable via `lumenctl`), **Text** editor, **Store**, **Task Manager** (processes, performance graphs, startup apps, services, per-capability view), **Capture** (screenshot/recorder), **Calculator**, **Clipboard history** (Win+V; local only, excludes password-manager-flagged content).

## Risk register (top 8)
| # | Risk | Severity | Mitigation |
|---|---|---|---|
| 1 | GPU drivers on a new kernel | Critical | linuxkpi shim + Mesa in an isolated host. Hosted-mode Prism development lets Phase 3 proceed on a host OS in parallel. |
| 2 | Wi-Fi drivers | High | Same shim. USB-Ethernet/virtio first. |
| 3 | Linux personality + Wine fidelity | High | Corpus-driven testing; Wine upstream collaboration |
| 4 | Strata data loss | High | Read-only verified system image, torture suite, staged rollout to /home |
| 5 | IPC performance | Medium | Shared-memory rings, fastpath, benchmark gates |
| 6 | Glass cost on weak iGPUs | Medium | Backdrop caching, tier degradation, Reduce Transparency auto-fallback |
| 7 | Scope (this is a decade-scale project for a large team) | Critical | Phases have hard exit criteria. Each phase ships something runnable. Hosted mode decouples UI from kernel progress. |
| 8 | Trademark/trade-dress similarity | Medium | Original assets and names. Legal review before any public release. |
