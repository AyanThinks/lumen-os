//! Lumen kernel.
//!
//! Boot: serial → GDT/TSS → IDT (+#BP test) → frames → own page tables (+#PF recovery test) →
//! heap (+alloc test) → DMA pool → glass splash → ACPI → IOAPIC → LAPIC timer → `syscall` MSRs →
//! scheduler (+preemption test) → `/bin/init` from the verified initfs, holding the root resource.
//! Everything else (drivers, filesystems, terminal, shell) runs in user space.
//!
//! Command-line flags: `test` (exit QEMU on panic), `splash-only` (Phase 1 visual test: stop
//! after the kernel self-tests, wait for the host, exit).
#![no_std]
#![no_main]
#![deny(clippy::undocumented_unsafe_blocks, unsafe_op_in_unsafe_fn)]

extern crate alloc;

#[path = "arch/x86_64/mod.rs"]
mod arch;
mod gfx;
mod initfs;
mod mm;
mod object;
mod rng;
mod sched;
mod serial;
mod sync;
mod syscall;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use arch::{acpi, apic, cpu, gdt, idt, ioapic, paging};
use lumen_abi::{BOOT_MAGIC, BOOT_PROTOCOL_VERSION, BootInfo, HHDM_BASE, MemoryKind};
use mm::{frame, heap};
use object::{Handle, KObj, vmo::Vmo};
use sched::{State, TICKS};

static TEST_MODE: AtomicBool = AtomicBool::new(false);
static FAILURES: AtomicU32 = AtomicU32::new(0);

const TIMER_HZ: u32 = 1000;
const WORKER_ROUNDS: u32 = 40;
const BOOT_STEPS: u32 = 10;

/// Kernel entry. The loader jumps here with rdi = BootInfo (HHDM address) on a 64 KiB stack.
///
/// # Safety
/// Only the loader may call this, exactly once, with a valid `BootInfo`.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entry")]
pub unsafe extern "sysv64" fn _start(bi: *const BootInfo) -> ! {
    serial::init();
    // SAFETY: the loader passes a valid, permanently reserved BootInfo mapped via the HHDM.
    let bi = unsafe { &*bi };
    kmain(bi)
}

fn check(ok: bool, what: &str) {
    if !ok {
        FAILURES.fetch_add(1, Ordering::Relaxed);
        kprintln!("kernel: TEST FAILED: {}", what);
    }
}

fn step(n: u32) {
    gfx::splash::progress(n, BOOT_STEPS);
}

fn kmain(bi: &BootInfo) -> ! {
    let entry_tsc = cpu::rdtsc();
    if bi.magic != BOOT_MAGIC || bi.version != BOOT_PROTOCOL_VERSION {
        kprintln!("kernel: bad BootInfo (magic {:#x}, version {})", bi.magic, bi.version);
        cpu::halt_forever();
    }
    TEST_MODE.store(bi.has_flag("test"), Ordering::Relaxed);
    kprintln!(
        "kernel: Lumen {} entered (boot protocol v{}, cmdline \"{}\")",
        env!("CARGO_PKG_VERSION"),
        bi.version,
        bi.cmdline().trim()
    );

    gdt::init();
    kprintln!("kernel: gdt+tss ok");
    idt::init();
    kprintln!("kernel: idt ok");
    // SAFETY: int3 traps into our #BP handler, which logs and resumes at the next instruction.
    unsafe { core::arch::asm!("int3") };
    kprintln!("kernel: exception test 1/2 passed (breakpoint)");

    let fs = frame::init(bi);
    kprintln!("kernel: frames: {} MiB usable ({} frames)", fs.free * 4 / 1024, fs.free);

    let feat = paging::init(bi);
    let identity_gone = idt::probe_read(0x20_0000).is_none();
    let hhdm_ok = idt::probe_read(HHDM_BASE + 0x20_0000).is_some();
    check(identity_gone && hhdm_ok, "paging: identity map removed and HHDM readable");
    kprintln!(
        "kernel: paging ok (own PML4, W^X kernel sections, NX direct map, identity map removed; SMEP={} SMAP={} UMIP={})",
        feat.smep,
        feat.smap,
        feat.umip
    );
    let recovered = idt::probe_read(0xDEAD_0000).is_none();
    check(recovered, "page fault recovery");
    kprintln!("kernel: exception test 2/2 passed (page fault at 0xdead0000 caught and recovered)");

    heap::init();
    let used0 = heap::used();
    {
        let v: Vec<u64> = (0..100_000).collect();
        let sum: u64 = v.iter().sum();
        let b = Box::new([7u8; 4096]);
        let mut m = BTreeMap::new();
        for i in 0..1000u32 {
            m.insert(i, format!("v{i}"));
        }
        let ok = sum == 4_999_950_000 && b.iter().all(|&x| x == 7) && m[&999] == "v999";
        check(ok, "heap alloc test");
    }
    check(heap::used() == used0, "heap: all allocations freed");
    kprintln!(
        "kernel: heap ok (alloc test passed: 800 KB vec, box, 1000-entry btree; {} KiB heap, no leaks)",
        heap::HEAP_SIZE / 1024
    );
    let dma = frame::init_dma_pool();
    kprintln!("kernel: dma pool {} MiB at {:#x}", frame::DMA_POOL_PAGES * 4 / 1024, dma);

    let t0 = cpu::rdtsc();
    match gfx::splash::draw(&bi.framebuffer) {
        Some(g) => kprintln!(
            "splash: card x={} y={} w={} h={} extent={:.2} exponent={:.3} screen={}x{}",
            g.x,
            g.y,
            gfx::splash::CARD_W,
            gfx::splash::CARD_H,
            g.extent,
            g.exponent,
            bi.framebuffer.width,
            bi.framebuffer.height
        ),
        None => kprintln!("splash: skipped"),
    }
    let splash_tsc = cpu::rdtsc() - t0;
    step(4);

    let acpi_info = match acpi::parse(bi.rsdp_phys) {
        Ok(m) => {
            kprintln!(
                "acpi: MADT ok: {} CPU(s), LAPIC {:#x}, IOAPIC {:#x}, {} override(s); S5 {:?} via PM1a {:?}",
                m.cpus,
                m.lapic_phys,
                m.ioapic_phys.unwrap_or(0),
                m.overrides.len(),
                m.s5_typ,
                m.pm1a_cnt
            );
            Some(m)
        }
        Err(e) => {
            check(false, &format!("acpi: {e}"));
            None
        }
    };
    if let Some(a) = &acpi_info {
        if let Some(io) = a.ioapic_phys {
            let n = ioapic::init(io, a.ioapic_gsi_base);
            kprintln!("kernel: ioapic ok ({} inputs, all masked)", n);
        }
        *syscall::ACPI_POWER.lock() = (a.pm1a_cnt, a.s5_typ);
        *syscall::ISA.lock() = a.overrides.clone();
    }
    step(5);

    sched::init();
    let ti = apic::init(TIMER_HZ);
    arch::syscall_entry::init();
    cpu::enable_interrupts();
    let (k0, c0) = (TICKS.load(Ordering::Relaxed), cpu::rdtsc());
    while TICKS.load(Ordering::Relaxed) < k0 + 100 {
        cpu::wait_for_interrupt();
    }
    let measured_hz = 100 * apic::tsc_hz() / (cpu::rdtsc() - c0).max(1);
    check(measured_hz.abs_diff(TIMER_HZ as u64) * 10 <= TIMER_HZ as u64, "timer within 10% of 1000 Hz");
    kprintln!(
        "kernel: apic timer {}Hz (measured {} Hz vs TSC; lapic id {}, {} lapic ticks/ms, tsc {} MHz)",
        TIMER_HZ,
        measured_hz,
        ti.lapic_id,
        ti.lapic_ticks_per_ms,
        ti.tsc_mhz
    );
    kprintln!("kernel: syscall entry ok (LSTAR, SFMASK IF|DF|TF|AC|NT)");
    let now = arch::rtc::read_unix();
    syscall::BOOT_UNIX.store(now.saturating_sub(TICKS.load(Ordering::Relaxed) / 1000), Ordering::Relaxed);
    kprintln!("kernel: rtc {} (unix seconds, UTC)", now);
    let hw = rng::init();
    kprintln!(
        "kernel: entropy: ChaCha20 DRBG seeded ({})",
        if hw { "RDRAND + TSC" } else { "TSC jitter only: no RDRAND" }
    );
    step(6);

    // Preemption self-test: two CPU-bound kernel threads that never yield.
    let a = sched::spawn_kernel("A", worker, 0);
    let b = sched::spawn_kernel("B", worker, 1);
    let deadline = TICKS.load(Ordering::Relaxed) + 20_000;
    let done = |id| matches!(sched::state(id), Some(State::Dead(_)) | None);
    while !(done(a) && done(b)) {
        if TICKS.load(Ordering::Relaxed) > deadline {
            check(false, "threads finished within 20 s");
            break;
        }
        cpu::wait_for_interrupt();
    }
    let alternations = ALTERNATIONS.load(Ordering::Relaxed);
    check(alternations >= 10, "preemption: at least 10 A/B alternations");
    kprintln!(
        "sched: preemption verified ({} A/B alternations, {} context switches, slice {} ms)",
        alternations,
        sched::switches(),
        sched::SLICE_TICKS
    );
    step(8);

    let hz = apic::tsc_hz().max(1);
    let fs2 = frame::stats();
    kprintln!(
        "kernel: memory {} MiB free of {} MiB; heap in use {} KiB",
        fs2.free * 4 / 1024,
        fs2.total * 4 / 1024,
        heap::used() / 1024
    );
    kprintln!(
        "kernel: timing: loader handoff -> tests done {} ms (splash render {} ms, kernel entry {} ms after handoff)",
        (cpu::rdtsc() - bi.loader_tsc) * 1000 / hz,
        splash_tsc * 1000 / hz,
        (entry_tsc - bi.loader_tsc) * 1000 / hz
    );
    step(BOOT_STEPS);
    let failures = FAILURES.load(Ordering::Relaxed);
    if failures == 0 {
        kprintln!("kernel: all tests passed");
    } else {
        kprintln!("kernel: {} test(s) FAILED", failures);
    }

    if bi.has_flag("splash-only") {
        kprintln!("kernel: waiting for host (screendump), send any byte to exit");
        let until = TICKS.load(Ordering::Relaxed) + 15_000;
        while serial::try_read().is_none() && TICKS.load(Ordering::Relaxed) < until {
            cpu::wait_for_interrupt();
        }
        qemu_exit(failures == 0);
    }

    start_init(bi);
    loop {
        cpu::wait_for_interrupt();
    }
}

/// Hand control of the machine to user space: spawn `/bin/init` with the root resource.
fn start_init(bi: &BootInfo) {
    let ram: Vec<(u64, u64)> = bi.regions[..bi.region_count as usize]
        .iter()
        .filter(|r| matches!(r.kind, MemoryKind::Usable | MemoryKind::BootServices | MemoryKind::KernelAndBoot))
        .map(|r| (r.start, r.start + r.pages * frame::PAGE))
        .collect();
    syscall::set_ram_ranges(ram);
    syscall::set_boot_info(bi.framebuffer, bi.cmdline());

    // SAFETY: the loader placed and verified the initfs here; it is never freed or written.
    let tar = unsafe { core::slice::from_raw_parts(paging::phys_to_virt(bi.initfs_phys), bi.initfs_size as usize) };
    let Some(elf) = initfs::find(tar, "bin/init") else {
        check(false, "initfs contains bin/init");
        if TEST_MODE.load(Ordering::Relaxed) {
            qemu_exit(false);
        }
        return;
    };
    let initfs_vmo = Vmo::boot_readonly(bi.initfs_phys, bi.initfs_size);
    let handles = alloc::vec![
        Handle::new(KObj::Root),
        Handle {
            obj: KObj::Vmo(Arc::new(initfs_vmo)),
            rights: lumen_abi::syscall::R_READ
                | lumen_abi::syscall::R_MAP
                | lumen_abi::syscall::R_DUPLICATE
                | lumen_abi::syscall::R_TRANSFER
        },
    ];
    match object::process::spawn("init", elf, handles, 0) {
        Ok(p) => kprintln!(
            "kernel: started /bin/init as pid {} ({} KiB initfs); entering idle loop",
            p.pid,
            bi.initfs_size / 1024
        ),
        Err(e) => {
            kprintln!("kernel: cannot start /bin/init: {}", lumen_abi::syscall::error_name(e));
            if TEST_MODE.load(Ordering::Relaxed) {
                qemu_exit(false);
            }
        }
    }
}

static ALTERNATIONS: AtomicU32 = AtomicU32::new(0);
static LAST_WORKER: AtomicUsize = AtomicUsize::new(usize::MAX);

/// CPU-bound worker: busy-waits ~2 ms between prints and never yields voluntarily.
fn worker(id: usize) {
    let name = ["A", "B"][id];
    for round in 0..WORKER_ROUNDS {
        let start = TICKS.load(Ordering::Relaxed);
        while TICKS.load(Ordering::Relaxed) < start + 2 {
            core::hint::spin_loop();
        }
        kprintln!("sched: thread {} round {}", name, round);
        if LAST_WORKER.swap(id, Ordering::Relaxed) != id {
            ALTERNATIONS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// QEMU `isa-debug-exit` device: exit status = (value << 1) | 1 → 33 success, 35 failure.
pub fn qemu_exit(success: bool) -> ! {
    cpu::outb(0xF4, if success { 0x10 } else { 0x11 });
    cpu::halt_forever()
}

/// ACPI S5 soft-off. Falls back to halting if the platform does not power down.
pub fn power_off() -> ! {
    kprintln!("kernel: powering off");
    let (pm1a, s5) = *syscall::ACPI_POWER.lock();
    cpu::disable_interrupts();
    if let (Some(port), Some(typ)) = (pm1a, s5) {
        let v: u16 = (typ << 10) | (1 << 13);
        // SAFETY: PM1a_CNT from the FADT; writing SLP_TYP|SLP_EN enters the requested sleep state.
        unsafe { core::arch::asm!("out dx, ax", in("dx") port, in("ax") v) };
    }
    kprintln!("kernel: ACPI power-off did not take effect; halting");
    cpu::halt_forever()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    cpu::disable_interrupts();
    // SAFETY: we are about to halt; whoever held the serial lock will never run again.
    unsafe { serial::SERIAL.force_unlock() };
    kprintln!("KERNEL PANIC: {}", info);
    if TEST_MODE.load(Ordering::Relaxed) {
        qemu_exit(false);
    }
    cpu::halt_forever()
}
