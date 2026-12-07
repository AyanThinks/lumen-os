# 09 — Roadmap and Phase Exit Criteria

Every phase ends with runnable, tested artifacts. Each phase states **implemented vs. stubbed** at exit.

| Phase | Goal | Exit criteria (summary) | Honest size |
|---|---|---|---|
| **0** | Specs, tokens, shortcut map, threat model, repo | ✅ Docs complete. Tokens and shortcut validators pass in CI, with regression tests. | done (awaiting approval) |
| **1** | Bootable minimal kernel in QEMU | See below | 1 pass (core) + follow-ups |
| **2** | Drivers, FS, basic terminal | virtio-blk/net/input, NVMe, xHCI+HID in user space. FAT32 rw. Strata v0 (single device, snapshots, no encryption) passes the crash suite. A text terminal over a framebuffer console with a tiny shell. | multiple passes |
| **3** | Prism + Liquid Glass + WM, demo scene | Hosted mode first, then on Lumen via virtio-gpu. Demo: wallpaper + 4 glass windows + taskbar mock. Golden images for radii/borders. Frame-time HUD. Glass ≤ 2 ms at 1440p on reference iGPU (measured on host). | multiple passes |
| **4** | Desktop shell + core apps | Start/Gallery, Control Center with edit mode, taskbar, shortcut engine (checklist §5 of docs/05), notifications, Settings, Files, Terminal, Text, Calculator, Capture, Clipboard. | largest phase |
| **5** | Packages, Windows compat, updates | lpk + pkgd. Linux ABI subset runs a corpus. Wine runs a defined 20-app list. A/B update with forced-failure rollback test. | very large |
| **6** | Hardening, perf, installer, ISO | IPC/boot/frame benchmarks gated in CI. Fuzzing. Installer. Reproducible ISO. aarch64 bring-up. | large |

## Phase 1 plan (preview, for approval)

**Goal:** `cargo xtask run` boots our own UEFI loader in QEMU (OVMF). It loads a Rust `no_std` kernel, which brings up long mode paging, GDT/IDT, exception handlers, a physical frame allocator, a kernel heap, the serial console, a GOP framebuffer with a glass-tinted boot splash (static, CPU-drawn, squircle with gradient border, proving the SDF math early), the local APIC timer, and a ticking preemptive scheduler with two kernel threads. Then it starts one user-mode process that makes a `debug_print` syscall and exits.

**File plan:**
```
rust-toolchain.toml, Cargo.toml (xtask), xtask/src/main.rs
boot/lumen-boot/{Cargo.toml,src/main.rs}            # UEFI: load kernel ELF, memory map, GOP, jump
kernel/{Cargo.toml,.cargo/config.toml,linker.ld}
kernel/src/{main.rs,serial.rs,panic.rs,logger.rs}
kernel/src/arch/x86_64/{gdt.rs,idt.rs,paging.rs,apic.rs,syscall.rs,usermode.rs}
kernel/src/mm/{frame.rs,heap.rs}
kernel/src/sched/{mod.rs,thread.rs}
kernel/src/gfx/splash.rs                            # squircle SDF + gradient border on framebuffer
abi/src/lib.rs                                      # syscall numbers
user/hello/src/main.rs                              # first user process (embedded in initfs)
tests/boot/expect.toml                              # serial-log assertions
.github/workflows/ci.yml (+ qemu job)
```

**Acceptance tests (automated, in CI via `qemu-system-x86_64 -nographic` + isa-debug-exit):**
1. Serial log contains, in order: `lumen-boot: kernel verified`, `kernel: paging ok`, `kernel: idt ok`, `kernel: heap ok (alloc test passed)`, `kernel: apic timer 1000Hz`, `sched: thread A`, `sched: thread B` (interleaved ≥ 10 times each, proving preemption), `user: hello from ring 3`, `kernel: all tests passed`.
2. Deliberate breakpoint and page-fault handler tests are caught and reported, and the kernel continues or halts as designed.
3. Boot from QEMU start to `all tests passed` in ≤ 2 s (TCG-acceleration-dependent; KVM ≤ 0.5 s).
4. **Visual:** the framebuffer screenshot (`QEMU screendump`) shows the splash card. A test samples pixels to verify a corner radius of 28 px ± 1 at 1×, and that the border's top-left pixel alpha is greater than its bottom-right.
5. `cargo clippy -D warnings` and `cargo fmt --check` pass. Kernel unit tests run under the custom test harness.

**Phase 1 non-goals (stated stubs):** no SMP (BSP only), no ACPI beyond the MADT lookup, no capabilities yet (the syscall table is flat), no Secure Boot signing (a hash check only, keys in Phase 6).

**Risk:** low. The one environment-dependent piece is OVMF firmware availability in CI (`apt install ovmf`).
