# Phase 2 — Drivers, filesystem, basic terminal

## Goal
Turn the Phase 1 kernel into a working microkernel system. Drivers, the filesystem and the terminal run as isolated **user-space processes** that talk over capability-protected IPC. You can type into a glass terminal, manage files on a copy-on-write disk with snapshots, and survive a driver crash.

## Scope decisions (made up front)
| In | Deferred (and why) |
|---|---|
| Capability handles, channels with handle passing, VMOs, IRQ objects (IOAPIC + MSI-X), port-I/O and MMIO capabilities, process spawn/exit/kill with full memory reclaim, blocking waits with deadlines, `syscall` instruction entry | **SMP** → Phase 6. A single CPU keeps every syscall atomic (IF=0), and this phase is about the driver model. |
| virtio-blk (modern virtio-pci, MSI-X, DMA into the client's buffer), PS/2 keyboard (IOAPIC IRQ1) | **NVMe, xHCI/USB HID, virtio-net** → later phases. Same driver model, more device code; none of it is needed to prove the model. |
| **Strata v0**: CoW tree, BLAKE3-checksummed block pointers, ping-pong superblocks, snapshots (create/list/read/rollback/delete), fsck, mark-and-sweep allocator. Synchronous commit per operation. | Encryption, compression, multi-device → Strata v1 (Phase 6) |
| FAT12/16/32 **read-only** with MBR/GPT partition discovery (the ESP at `/boot`) | FAT write (the ESP is managed by the installer and update system in Phases 5–6) |
| Glass terminal: framebuffer, Noto Sans Mono bitmap font (OFL), line editing, history, mirrored to serial | ANSI/VT escape sequences beyond the basics |
| Shell `lsh` with built-ins: `help echo ls cat write append mkdir rm mv stat df snap fsck ps crash uptime mem clear poweroff stress` | Running separate program binaries from disk (Phase 4 app model) |

## File plan
```
lib/glass/            CPU Liquid Glass renderer (moved out of the kernel splash; shared with term, later Prism)
lib/strata/           Strata v0 filesystem core (no_std + alloc), host-tested, includes the crash-torture suite
lib/fat/              FAT12/16/32 reader + MBR/GPT partition scan, host-tested against `fatfs`-made images
lib/rt/               user runtime: syscalls, allocator, handles, channels, message codec, println
lib/proto/            IPC protocol definitions: block, fs, input, console, init
kernel/src/object/    handles, rights, channels, VMOs, IRQ objects, processes
kernel/src/arch/x86_64/{ioapic.rs,syscall_entry.rs}
kernel/src/initfs.rs  USTAR reader; kernel starts /bin/init with the root resource
services/init/        PCI enumeration, spawns + supervises drivers and services, restarts crashed drivers
drivers/virtio-blk/   modern virtio-pci block driver
drivers/ps2/          i8042 keyboard driver (scancode set 1 → key events, US layout)
services/fsd/         VFS: Strata at /, FAT at /boot, snapshots at /.snap/<name>/
services/term/        glass terminal on the framebuffer; serial mirror
services/sh/          lsh shell
xtask: initfs build, `mkfs` of the system disk, Phase 2 QEMU scenario tests
```

## Acceptance tests
**Host (`cargo test`):**
1. Strata unit tests: create/read/write/truncate/rename/remove, directories, large files (more than 1 indirection level), snapshots, rollback, delete with space reclaimed, fsck.
2. **Crash torture**: ≥ 2,000 randomized scenarios, each a random op sequence with a simulated power cut. Unflushed writes since the last flush are each kept or dropped at random. After remount, fsck must pass and the visible state must equal a state that was committed (the last one, or the one in flight).
3. FAT: read files and directories from FAT12, FAT16 and FAT32 images made by the independent `fatfs` crate, behind an MBR.

**QEMU (`cargo xtask test`)**, with the Phase 1 checks kept:
4. Boot to the `lumen$` prompt; the terminal is visible (screenshot check: glass panel plus text pixels).
5. Serial-scripted session: `ls /`, `cat /etc/motd`, `write`/`cat`, `mkdir`, `mv`, `rm`, `stat`, `df`, `ls /boot/lumen` (FAT on the ESP over virtio-blk).
6. Snapshots: create → modify → read old version via `/.snap/<name>/…` → rollback → verify → delete.
7. **Driver crash isolation**: `crash blk` kills the system-disk driver, init restarts it, and the next file operation succeeds without a reboot.
8. **Keyboard**: text typed through QEMU's PS/2 keyboard (monitor `sendkey`) runs as a command.
9. **Durability**: `poweroff`, boot again, and the data written in session 1 is still there.
10. **Power-cut**: start `stress`, SIGKILL QEMU mid-write, reboot. `fsck` reports clean, and files are whole (each one holds either its old content or its new content).
11. Isolation regression: the Phase 1 user-space attack tests still pass (now as `/bin/selftest`).

## Results

All acceptance tests pass locally. The QEMU tests ran under TCG software emulation, because the build host has no KVM. CI (`.github/workflows/ci.yml`) runs the same commands but hasn't run yet: the repository has no remote.

| # | Test | Result |
|---|---|---|
| 1 | Strata unit and model tests | ✅ 8 tests, including a 60-seed model equivalence check against an independent reference model |
| 2 | Crash torture | ✅ 2,000 scenarios in CI, all consistent. A **20,000-scenario soak** found one semantic bug (renaming a path onto its own parent succeeded, unlike POSIX). It's fixed, and the soak now passes: 19,720 of the 20,000 had a mid-operation power cut. |
| 3 | FAT vs `fatfs` | ✅ FAT12/16/32 behind an MBR plus an unpartitioned volume, long names, case-insensitivity, garbage rejection |
| 4 | Boot to prompt | ✅ ≈ 9 s wall clock under TCG (firmware ≈ 2 s, kernel ≈ 1.6 s, terminal first paint ≈ 5 s of software rendering) |
| 5–6 | Shell session, snapshots | ✅ 19 scripted checks (`target/lumen/phase2-report.txt`) |
| 7 | Driver crash isolation | ✅ `crash blk` kills both disk drivers. Init restarts them, fsd re-attaches and remounts, and the next `cat` succeeds. |
| 8 | PS/2 keyboard | ✅ `echo ps2-ok` typed through the QEMU monitor's `sendkey` |
| 9 | Durability | ✅ data written in session 1 is readable after ACPI power-off and reboot |
| 10 | Power cut | ✅ SIGKILL during `stress`. After reboot `fsck` is clean and `verify-stress` finds 16/16 files intact. |
| 11 | Isolation regression | ✅ `/bin/selftest` runs on every boot: EFAULT, W^X, no root capability, and #PF and #GP kills |

![Phase 2 glass terminal](../img/phase2-terminal.png)

**Deviations, and what's still stubbed:** see the scope table at the top: SMP, NVMe, USB and network are deferred, FAT is read-only, and the shell's commands are built in. Two more:
- The terminal mirrors output to the kernel log, not COM1 directly, so serial lines can't interleave mid-line.
- The IOMMU isn't programmed, so a malicious *device* could still DMA anywhere. That's planned for Phase 6.
