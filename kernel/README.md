# lumen-kernel

**Status:** partial (Phase 1: single CPU, x86_64)

Implemented and exercised by `cargo xtask test` on every boot:

| Area | What exists |
|---|---|
| CPU setup | GDT with SYSCALL-compatible selector layout, TSS with an IST stack for #DF, IDT with assembly entry stubs for all exception vectors plus timer, yield and syscall |
| Exceptions | All 32 named. #BP resumes. #PF supports fixups (`probe_read`). User faults kill the process. Kernel faults panic with full register state. Stack-guard hits are identified. |
| Memory | Free-list frame allocator over the UEFI map. The kernel's own 4-level page tables have W^X kernel sections, an NX direct map and no identity map. Shared kernel half. SMEP/SMAP/UMIP/PGE when available. 8 MiB heap behind an IRQ-safe lock. Guard-paged kernel stacks. |
| Time | 8259 PIC remapped and masked. LAPIC enabled, timer calibrated against PIT channel 2 (and TSC), periodic at 1 kHz. |
| ACPI | RSDP → XSDT → MADT with checksum validation (CPU count, LAPIC, IOAPIC) |
| Scheduling | Preemptive round-robin with a 5 ms slice. Kernel threads and ring-3 threads, each user process in its own address space. Context switch via trap frames. Yield. |
| User space | Static ELF loader that enforces W^X, keeps segments in the lower half and gives each process a 64 KiB stack. `int 0x80` syscalls: `exit`, `debug_print`, `yield`, with user pointer validation (range + page walk, SMAP window). |
| Graphics | CPU-rendered Liquid Glass boot splash with values generated from `design/tokens/tokens.json` |

**Stubs and known limits:** BSP only (no SMP), no blocking/sleep primitives, and dead threads' stacks and address spaces aren't reclaimed yet. `int 0x80` instead of `syscall`. No capabilities yet (flat syscall table). The first user program is embedded in the kernel image instead of an initfs. The LAPIC is reached through the write-back direct map, which is correct in QEMU; real hardware relies on firmware MTRRs (to be fixed with PAT in Phase 2). The splash takes ~1 s under TCG emulation (CPU-rendered, soft-float).
