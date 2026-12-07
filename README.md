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
| 4: desktop shell + core apps | next |

![Phase 3: the Prism desktop on Lumen in QEMU, captured by the automated test](docs/img/phase3-desktop-qemu.png)

## Build, run, test (Phase 1)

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

`cargo xtask test` writes its screenshots, logs and reports to `target/lumen/`. Host tests: `cargo test -p lumen-strata -p lumen-fat -p lumen-proto -p lumen-abi -p lumen-elf -p lumen-glass`. That includes the Strata crash torture suite; set `STRATA_TORTURE=20000` for the long soak.
For real hardware (untested so far), copy `target/lumen/esp/*` to a FAT32 USB stick and boot it with Secure Boot **disabled**. The loader isn't signed until Phase 6.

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
