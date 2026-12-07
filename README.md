# Lumen OS (working codename)

> **Placeholder name.** "Lumen" stands in for `[OS NAME]` until a final name is
> chosen and cleared for trademark. The name appears in one constant
> (`OS_NAME` in `config/branding.toml`) plus these docs. Renaming is a search and replace.

Lumen is a from-scratch desktop operating system. It aims for macOS-level visual polish,
Windows-level productivity and familiarity, and a **Liquid Glass** visual identity.
It ships with no ads, no forced updates, and no telemetry by default.

## Status

| Phase | State |
|---|---|
| 0: specs, tokens, shortcut map | ✅ approved |
| 1: bootable kernel in QEMU | ✅ complete ([results](docs/09-roadmap.md#phase-1-results)) |
| **2: drivers, filesystem, terminal** | ✅ **complete**. It's a capability microkernel with user-space drivers (virtio-blk with MSI-X, PS/2), the Strata CoW filesystem with snapshots, the ESP at `/boot`, a glass terminal and a shell. Crashed drivers are restarted, and data survives power cuts. [Results](docs/phases/phase-2.md#results). |
| **3: compositor + glass renderer + WM** | ✅ **complete**. Prism display server with server-side Liquid Glass chrome, damage tracking and glass caches, PS/2 mouse, snapping, genie minimize and taskbar; the terminal is a client. CPU renderer only. [Results](docs/phases/phase-3.md#results). |
| **4: desktop shell + core apps** | ✅ **complete**. Start (Controls Gallery), Control Center with edit mode, tray, notifications, clipboard history, Alt+Tab, screenshots, light/dark themes and Reduce Transparency, and the shortcut engine. Apps: Settings, Files, Text, Calculator, Task Manager, Terminal. [Results](docs/phases/phase-4.md#results). |
| **5: packages, compat, updates** | ✅ **complete (scoped)**. Signed `.lpk` packages; signed A/B system updates with automatic rollback after 3 failed boots; static Linux ELF programs (glibc) via a Linux personality; Windows PE32+ console programs via a kernel32 subset. Wine is not included. [Results](docs/phases/phase-5.md#results). |
| **6: hardening, perf, distribution** | ✅ **complete (scoped)**. Mutation fuzzing of every untrusted-input parser, in-OS benchmarks (which found a 37× IPC latency fix), a kernel ChaCha20 DRBG, and a reproducible bootable disk image. No ISO or installer yet; aarch64 not started. [Results](docs/phases/phase-6.md#results). |

![Lumen in QEMU: Calculator launched from Start, captured by the Phase 4 test](docs/img/phase4-calculator.png)

**Last full regression** (`cargo xtask test`, QEMU with TCG emulation on the build host): Phase 1 15/15 · Phase 2 40/40 · Phase 3 17/17 · Phase 4 16/16 · Phase 5 42/42 (130 system checks). Plus `cargo xtask fuzz 20000` (6 parsers, 0 failures), `cargo xtask dist` (reproducible image assembly, boot test passes), and the host test suites. GitHub CI is configured for all of these but **has not run yet**: that happens on the first push with Actions enabled.

## Build, run, test

Prerequisites: `rustup` (the pinned toolchain in `rust-toolchain.toml` installs itself), QEMU and OVMF.

```bash
sudo apt-get install -y qemu-system-x86 ovmf      # Debian/Ubuntu; Fedora: qemu-system-x86 edk2-ovmf
```
```bash
cargo xtask test            # build + automated boot test (serial, screenshot pixel checks, tamper test)
```
```bash
cargo xtask run             # boot in a QEMU window; type in the window or on this terminal
```
```bash
cargo xtask run --headless  # same, no window
```
```bash
cargo xtask prism           # host: Prism demo PNGs, animation frames, frame-time benchmark
```
```bash
cargo xtask test phase5     # one phase (phase1 … phase5); plain `cargo xtask test` runs all of them
```
```bash
cargo xtask fuzz 20000      # mutation-fuzz ELF, FAT, Strata, .lpk, IPC and PE parsers
```
```bash
cargo xtask bench           # IPC/spawn/boot numbers in QEMU + Prism frame benchmarks
```
```bash
cargo xtask dist            # target/lumen/dist/lumen-0.6.0-x86_64.img: reproducible, boot-tested disk image
```

Phase 5 tests and the fuzzer need `clang`, `lld` and `llvm` (for the Windows PE corpus) and `gcc` (for the static Linux corpus).

`cargo xtask test` writes its screenshots, logs and reports to `target/lumen/`. Host tests: `cargo test -p lumen-strata -p lumen-fat -p lumen-proto -p lumen-abi -p lumen-elf -p lumen-glass`. That includes the Strata crash torture suite; set `STRATA_TORTURE=20000` for the long soak.
For real hardware (untested so far), write `target/lumen/dist/lumen-0.6.0-x86_64.img` to a USB stick and boot it with Secure Boot **disabled**. The loader verifies Ed25519-signed slot manifests with a development key, but it is not itself signed for Secure Boot.

## Repository docs

| Doc | Contents |
|---|---|
| [docs/00-product-spec.md](docs/00-product-spec.md) | Vision, personas, principles, scope, non-goals, success metrics |
| [docs/01-design-language.md](docs/01-design-language.md) | Liquid Glass material, tokens, geometry, borders, type, motion, accessibility |
| [docs/02-start-menu.md](docs/02-start-menu.md) | Two-pane Start menu / Controls Gallery: wireframe, tile system, drag and drop, keyboard |
| [docs/03-control-center.md](docs/03-control-center.md) | Control Center grid: wireframe, edit mode, expansion, Control API mapping |
| [docs/04-taskbar.md](docs/04-taskbar.md) | Hybrid taskbar/dock: geometry, modes, tray, flyouts |
| [docs/05-shortcuts.md](docs/05-shortcuts.md) | Complete shortcut map, presets, remapping and conflict rules |
| [docs/06-architecture.md](docs/06-architecture.md) | Kernel, boot, drivers, FS, compositor, shell, SDK, compat, updates, AI. Every decision comes with its trade-offs |
| [docs/07-threat-model.md](docs/07-threat-model.md) | Assets, adversaries, trust boundaries, STRIDE, mitigations |
| [docs/08-repo-layout.md](docs/08-repo-layout.md) | Repository and crate structure, conventions, CI |
| [docs/09-roadmap.md](docs/09-roadmap.md) | Phases 1 to 6: goals, exit criteria, risks. Includes the detailed Phase 1 plan |

Machine-readable sources of truth (checked in CI):

- `design/tokens/tokens.json`: every design token (blur tiers, tints, radii, borders, shadows, motion).
- `config/shortcuts/*.toml`: the default (Windows) and macOS-style shortcut presets.

## Verify the Phase 0 specs locally

```bash
python3 tools/validate_tokens.py design/tokens/tokens.json
python3 tools/check_shortcuts.py config/shortcuts/windows.toml config/shortcuts/macos.toml
```
```bash
python3 tools/check_crate_status.py
```

These scripts use only the Python 3.11+ standard library. CI (`.github/workflows/ci.yml`) runs them, plus rustfmt, clippy `-D warnings`, host unit tests, and the QEMU boot test.
