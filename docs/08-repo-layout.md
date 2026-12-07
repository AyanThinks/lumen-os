# 08 — Repository Layout

One monorepo with one Cargo workspace, except the kernel and loader. They are separate workspaces because they need `no_std` targets and a pinned nightly toolchain. Everything is built through `cargo xtask`.

```
lumen/
├── README.md
├── rust-toolchain.toml              # pinned toolchain (Phase 1)
├── Cargo.toml                       # host/user-space workspace
├── xtask/                           # build orchestration: `cargo xtask build|image|run|test|iso`
├── boot/
│   └── lumen-boot/                  # UEFI loader (x86_64-unknown-uefi)
├── kernel/                          # separate workspace, target x86_64-unknown-none
│   ├── src/arch/x86_64/             # GDT, IDT, APIC, paging, syscalls, SMP
│   ├── src/arch/aarch64/            # (Phase 6+)
│   ├── src/mm/                      # physical frames, virtual memory, heap
│   ├── src/cap/                     # capability tables, rights, objects
│   ├── src/ipc/                     # endpoints, call/reply fastpath, notification, rings
│   ├── src/sched/                   # scheduler (EEVDF-like + RT class)
│   └── tests/                       # QEMU integration tests (custom test harness)
├── abi/                             # ✅ boot protocol + syscall numbers (shared, no_std)
├── user/hello/                      # ✅ first ring-3 program (+ isolation tests)
├── lib/
│   ├── elf/                         # ✅ bounds-checked ELF64 reader (loader + kernel)
│   ├── rt/                          # user-space runtime (start, alloc, syscalls)
│   ├── libc/                        # Lumen libc (relibc-style)
│   ├── ipc-gen/                     # schema → Rust/C stubs generator
│   └── tokens/                      # tokens.json → Rust consts (Phase 1: kernel/build.rs does this for the splash)
├── services/
│   ├── init/  devmgr/  netd/  audiod/  powerd/  searchd/  notifyd/  updated/  pkgd/  gate/  inputd/
│   └── fs/strata/  fs/fat/  fs/vfs/
├── drivers/
│   ├── virtio-blk/ virtio-net/ virtio-gpu/ virtio-input/
│   ├── nvme/ ahci/ xhci/ hid/ hda/ e1000/ i8042/ acpi/
│   └── gpu-host/                    # linuxkpi shim + Mesa (third-party, license boundary)
├── graphics/
│   ├── prism/                       # compositor: scene, WM, outputs, protocol
│   ├── prism-glass/                 # glass renderer: shaders (WGSL), blur, SDF, contrast
│   ├── prism-hosted/                # run Prism in a host-OS window (dev mode)
│   └── swrender/                    # CPU fallback renderer
├── shell/
│   ├── taskbar/  start/  control-center/  notifications/  lock/  osd/  switcher/  widgets/
│   └── input-shortcuts/             # shortcut engine (implements docs/05 rules R1–R7)
├── sdk/
│   ├── facet/                       # UI toolkit
│   ├── facet-c/                     # stable C ABI
│   ├── control/                     # Control API client library
│   └── portals/
├── apps/
│   ├── files/ terminal/ settings/ text/ store/ taskmgr/ capture/ calculator/ clipboard/
├── compat/
│   ├── linux-abi/                   # Linux syscall personality server
│   └── wine/                        # Wine packaging, bottle manager, DXVK integration
├── design/
│   ├── tokens/tokens.json           # ✅ Phase 0
│   ├── icons/                       # original SVG sources
│   └── golden/                      # golden images for visual tests (Phase 3+)
├── config/
│   ├── branding.toml                # ✅ Phase 0
│   └── shortcuts/{windows,macos}.toml  # ✅ Phase 0
├── docs/                            # ✅ Phase 0 specs; docs/adr/ for future decisions
├── tools/                           # ✅ validators (tokens, shortcuts) + their tests
├── tests/                           # cross-component: boot tests, shortcut injection, visual
├── third_party/                     # vendored code + LICENSES + boundary notes
└── .github/workflows/ci.yml         # ✅ Phase 0 (grows each phase)
```

**Conventions**
- Crate names: `lumen-<area>-<name>` (e.g. `lumen-shell-start`).
- Every crate has a README stating its **status** (`implemented` / `partial` / `stub`). CI fails if a crate is missing it. This is the honesty rule, mechanized.
- `unsafe` only in `kernel/`, `drivers/`, `lib/rt`, each block with a `// SAFETY:` comment (clippy `undocumented_unsafe_blocks` = deny).
- Commit messages follow Conventional Commits. PRs need green CI.
- License: Apache-2.0 OR MIT for first-party code. `third_party/` keeps upstream licenses.

**Phase 1 notes:** the kernel, loader, user programs and xtask are separate Cargo packages, because they build for different targets. Each has an empty `[workspace]` table and its own `Cargo.lock`, and `cargo xtask` drives them. `tests/boot/expected.txt` holds the ordered serial-log assertions for the boot test. `tools/check_crate_status.py` enforces the README status rule above.
