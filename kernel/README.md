# lumen-kernel

**Status:** partial (single CPU, x86_64)

A capability microkernel. Drivers, filesystems, the terminal and the shell all run in user space.

| Area | Implemented |
|---|---|
| CPU | GDT with SYSCALL-compatible selectors, TSS (IST stack for #DF), IDT with assembly stubs for exceptions, timer, yield and 80 device vectors. `syscall` entry (LSTAR/SFMASK) builds the same trap frame as interrupts. |
| Memory | Frame free list plus a 16 MiB contiguous DMA pool. The kernel's own page tables have W^X sections, an NX direct map and no identity map. SMEP/SMAP/UMIP/PGE. PAT gives write-combining for the framebuffer and uncached MMIO. 32 MiB heap. Kernel stacks have guard pages and are freed. |
| Objects | Capability handles with rights. Channels (messages plus handle transfer). VMOs (anonymous, contiguous/DMA, device, framebuffer, read-only boot). IRQ objects (IOAPIC GSI with ACPI overrides, or MSI). I/O-port ranges. Processes. The root resource. |
| Syscalls | 31 calls. Every user pointer is validated against the caller's page tables and copied under SMAP. `WAIT_MANY` blocks with deadlines and restarts transparently. |
| Processes | Static ELF loading with enforced W^X. Kill. Full teardown (handles, mappings, page tables, kernel stack) through a deferred reaper. Exit codes −1xx mean "killed by exception xx". |
| Scheduling | Preemptive round-robin (5 ms slice), blocking and wake-up, deadline sleeps, immediate reschedule when an IRQ wakes a thread. |
| Platform | ACPI (MADT, overrides, FADT/DSDT `_S5`), IOAPIC, LAPIC timer calibrated against the PIT, ACPI power-off. |
| Boot | Starts `/bin/init` from the SHA-256-verified initfs with the root resource. Splash via `lumen-glass`. |

**Not yet:** SMP (Phase 6), multi-threaded processes, priority scheduling, demand paging and copy-on-write `fork`, `sysret` fast path, NX for the initfs view, IOMMU (DMA isolation is Phase 6).
