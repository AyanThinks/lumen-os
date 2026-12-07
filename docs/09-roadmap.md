# 09 — Roadmap and Phase Exit Criteria

Every phase ends with runnable, tested artifacts. Each phase states **implemented vs. stubbed** at exit.

| Phase | Goal | Exit criteria (summary) | Honest size |
|---|---|---|---|
| **0** | Specs, tokens, shortcut map, threat model, repo | ✅ Docs complete. Tokens and shortcut validators pass in CI, with regression tests. | done |
| **1** | Bootable minimal kernel in QEMU | ✅ See [Phase 1 results](#phase-1-results) | done |
| **2** | Drivers, FS, basic terminal | ✅ [Results](phases/phase-2.md#results). virtio-blk and PS/2 in user space; Strata v0 passes the crash suite; FAT (read-only) at /boot; glass terminal and shell. NVMe, xHCI, virtio-net and FAT writing were deferred, as planned in the phase doc. | done |
| **3** | Prism + Liquid Glass + WM, demo scene | ✅ [Results](phases/phase-3.md#results). CPU reference renderer, both hosted and in the OS. The GPU backend was deferred with its rationale documented, so the GPU budget is not measured. | done |
| **4** | Desktop shell + core apps | ✅ [Results](phases/phase-4.md#results): Start/Gallery, Control Center with edit mode, tray, shortcut engine, notifications, clipboard history, screenshots, and the Settings, Files, Terminal, Text, Calculator and Task Manager apps. App pointer input was deferred. | done |
| **5** | Packages, Windows compat, updates | ✅/⚠️ [Results](phases/phase-5.md#results): signed `.lpk` packages (install, rollback, launch), A/B updates with a forced-failure rollback test, a Linux ABI subset (static glibc corpus), and a Win32 console subset (PE corpus). **Not met:** Wine with 20 apps, which needs a full Linux personality. | done (scoped) |
| **6** | Hardening, perf, installer, ISO | ✅/⚠️ [Results](phases/phase-6.md#results): fuzzing in CI (6 targets), benchmarks (gated under KVM; the benchmark found a 37× IPC latency fix), kernel DRBG, and a reproducible bootable disk image. **Deferred:** ISO/El Torito, the interactive installer, aarch64. | done (scoped) |

## Phase 1 plan (as approved)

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

## Phase 1 results

`cargo xtask test`, run locally under QEMU 8.2 + OVMF with **TCG software emulation (no KVM available on the build host)**, gave 13/13 checks passing. CI runs the same command on GitHub-hosted runners, with KVM when the runner exposes it. **CI hasn't run yet**, because the repository hasn't been pushed anywhere.

| Plan item | Outcome |
|---|---|
| 1. Serial log sequence | ✅ 28 ordered assertions (`tests/boot/expected.txt`), including the loader's hash verification, paging, IDT, heap, ACPI, 1 kHz timer (measured 999 Hz), ring-3 hello |
| Preemption (≥ 10 interleavings) | ✅ 24–26 A/B alternations across 40 rounds each. The threads never yield, so the interleaving can only come from preemption. Checked both inside the kernel and from the log by the harness. |
| 2. Breakpoint and page-fault tests | ✅ #BP resumes. A #PF at 0xdead0000 is recovered via an exception fixup. **Added:** a user process reading kernel memory is killed (#PF, supervisor page). One executing `cli` is killed (#GP). A kernel pointer passed to a syscall is rejected with EFAULT. |
| 3. Boot time ≤ 2 s from QEMU start (TCG) | ⚠️ **Criterion revised.** As written it was unachievable: OVMF alone takes ~2.3 s under TCG before our loader runs. New gates: **loader handoff → all tests done ≤ 3000 ms under TCG** (measured 1.5–1.6 s, of which ~1.0 s is the CPU-rendered splash) and **≤ 1000 ms under KVM** (not yet measured). Wall clock from QEMU start is reported, not gated (≈ 4.2 s TCG). |
| 4. Visual: radius 28 ± 1, border TL > BR | ✅ Equivalent radius measured 27.2 px. **Added:** the corner profile fits the token-defined squircle (RMS 0.17 px) better than a circular arc (0.52 px). Expected geometry is computed from `tokens.json`, not from the kernel's own report. Also checks glass translucency and progress-pill completion. A deliberate mutation (kernel drawing a circular corner) was caught by two checks. |
| 5. clippy `-D warnings`, fmt, unit tests | ✅ All six crates clippy-clean with `undocumented_unsafe_blocks` denied. Host unit tests for the ELF parser (3) and boot ABI (2). In-kernel self-tests run on every boot. *Not done:* a separate kernel unit-test runner (`custom_test_frameworks` needs nightly). The boot self-tests serve that role for now. |
| **Added:** tamper test | ✅ Flipping one bit in `kernel.elf` makes the loader refuse to boot, and no kernel code runs |

**Stubs carried into Phase 2:** SMP (BSP only), blocking primitives, reclaiming exited threads' memory, `syscall`/`sysret`, capabilities, an initfs (the user program is embedded in the kernel), PAT-based MMIO caching, and Ed25519 signature verification (currently a pinned SHA-256). Real hardware hasn't been tested.
