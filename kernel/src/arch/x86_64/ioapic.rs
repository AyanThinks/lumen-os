//! I/O APIC: routes global system interrupts (GSIs) to IDT vectors on the boot CPU.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::mm;

static BASE: AtomicU64 = AtomicU64::new(0);
static GSI_BASE: AtomicU32 = AtomicU32::new(0);
static ENTRIES: AtomicU32 = AtomicU32::new(0);

fn write(reg: u32, v: u32) {
    let b = BASE.load(Ordering::Relaxed);
    // SAFETY: IOAPIC MMIO mapped uncached by `init`; IOREGSEL at +0, IOWIN at +0x10.
    unsafe {
        core::ptr::write_volatile(b as *mut u32, reg);
        core::ptr::write_volatile((b + 0x10) as *mut u32, v);
    }
}

fn read(reg: u32) -> u32 {
    let b = BASE.load(Ordering::Relaxed);
    // SAFETY: as above.
    unsafe {
        core::ptr::write_volatile(b as *mut u32, reg);
        core::ptr::read_volatile((b + 0x10) as *const u32)
    }
}

/// Map the IOAPIC and mask every input. Returns the number of redirection entries.
pub fn init(phys: u64, gsi_base: u32) -> u32 {
    BASE.store(mm::map_mmio(phys, 0x20), Ordering::Relaxed);
    GSI_BASE.store(gsi_base, Ordering::Relaxed);
    let n = ((read(1) >> 16) & 0xFF) + 1;
    ENTRIES.store(n, Ordering::Relaxed);
    for i in 0..n {
        write(0x10 + 2 * i, 1 << 16);
        write(0x11 + 2 * i, 0);
    }
    n
}

pub fn handles(gsi: u32) -> bool {
    let b = GSI_BASE.load(Ordering::Relaxed);
    BASE.load(Ordering::Relaxed) != 0 && gsi >= b && gsi < b + ENTRIES.load(Ordering::Relaxed)
}

/// Route `gsi` to `vector` on the CPU with APIC id `dest`, initially unmasked.
pub fn route(gsi: u32, vector: u8, level: bool, active_low: bool, dest: u32) {
    let i = gsi - GSI_BASE.load(Ordering::Relaxed);
    let lo = vector as u32 | ((active_low as u32) << 13) | ((level as u32) << 15);
    write(0x11 + 2 * i, dest << 24);
    write(0x10 + 2 * i, lo);
}

pub fn set_masked(gsi: u32, masked: bool) {
    let i = gsi - GSI_BASE.load(Ordering::Relaxed);
    let lo = read(0x10 + 2 * i);
    write(0x10 + 2 * i, if masked { lo | (1 << 16) } else { lo & !(1 << 16) });
}
