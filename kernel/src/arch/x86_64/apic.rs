//! Local APIC + legacy PIC shutdown + timer calibration against the PIT.

use core::sync::atomic::{AtomicU64, Ordering};

use super::cpu::{inb, outb, rdmsr, rdtsc, wrmsr};
use super::idt::{VEC_SPURIOUS, VEC_TIMER};

static LAPIC_VIRT: AtomicU64 = AtomicU64::new(0);
static TSC_HZ: AtomicU64 = AtomicU64::new(0);

const REG_ID: u32 = 0x20;
const REG_TPR: u32 = 0x80;
const REG_EOI: u32 = 0xB0;
const REG_SVR: u32 = 0xF0;
const REG_LVT_TIMER: u32 = 0x320;
const REG_TIMER_INIT: u32 = 0x380;
const REG_TIMER_CUR: u32 = 0x390;
const REG_TIMER_DIV: u32 = 0x3E0;

fn write(reg: u32, v: u32) {
    let base = LAPIC_VIRT.load(Ordering::Relaxed);
    // SAFETY: LAPIC MMIO mapped through the HHDM; reg is an architectural register offset.
    unsafe { core::ptr::write_volatile((base + reg as u64) as *mut u32, v) };
}

fn read(reg: u32) -> u32 {
    let base = LAPIC_VIRT.load(Ordering::Relaxed);
    // SAFETY: as above.
    unsafe { core::ptr::read_volatile((base + reg as u64) as *const u32) }
}

pub fn eoi() {
    write(REG_EOI, 0);
}

pub fn tsc_hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

/// Remap the 8259 PICs off the exception vectors, then mask every line.
fn disable_pic() {
    outb(0x20, 0x11);
    outb(0xA0, 0x11);
    outb(0x21, 0xF0);
    outb(0xA1, 0xF8);
    outb(0x21, 4);
    outb(0xA1, 2);
    outb(0x21, 1);
    outb(0xA1, 1);
    outb(0x21, 0xFF);
    outb(0xA1, 0xFF);
}

/// Busy-wait `ms` milliseconds using PIT channel 2 (gate via port 0x61). Max ~54 ms.
fn pit_wait_ms(ms: u32) {
    let count = (1_193_182 * ms / 1000) as u16;
    outb(0x61, (inb(0x61) & 0xFD) | 1); // gate on, speaker off
    outb(0x43, 0xB0); // channel 2, lo/hi, mode 0, binary
    outb(0x42, count as u8);
    outb(0x42, (count >> 8) as u8);
    let g = inb(0x61) & 0xFE;
    outb(0x61, g); // restart counting
    outb(0x61, g | 1);
    while inb(0x61) & 0x20 == 0 {
        core::hint::spin_loop();
    }
}

pub struct TimerInfo {
    pub lapic_id: u32,
    pub lapic_ticks_per_ms: u32,
    pub tsc_mhz: u64,
}

/// Enable the LAPIC and start a periodic timer at `hz`.
pub fn init(hz: u32) -> TimerInfo {
    disable_pic();
    let base_msr = rdmsr(0x1B);
    // SAFETY: setting the global-enable bit of IA32_APIC_BASE.
    unsafe { wrmsr(0x1B, base_msr | (1 << 11)) };
    LAPIC_VIRT.store(crate::mm::map_mmio(base_msr & 0xF_FFFF_F000, 0x1000), Ordering::Relaxed);

    write(REG_TPR, 0);
    write(REG_SVR, 0x100 | VEC_SPURIOUS as u32);

    // Calibrate LAPIC timer and TSC over 20 ms of PIT time.
    write(REG_TIMER_DIV, 0x3); // divide by 16
    write(REG_LVT_TIMER, 1 << 16); // masked
    write(REG_TIMER_INIT, u32::MAX);
    let t0 = rdtsc();
    pit_wait_ms(20);
    let elapsed = u32::MAX - read(REG_TIMER_CUR);
    let t1 = rdtsc();
    let per_ms = elapsed / 20;
    TSC_HZ.store((t1 - t0) * 50, Ordering::Relaxed);

    write(REG_LVT_TIMER, VEC_TIMER as u32 | (1 << 17)); // periodic
    write(REG_TIMER_INIT, per_ms * 1000 / hz);
    TimerInfo { lapic_id: read(REG_ID) >> 24, lapic_ticks_per_ms: per_ms, tsc_mhz: (t1 - t0) * 50 / 1_000_000 }
}

pub fn lapic_id() -> u32 {
    read(REG_ID) >> 24
}
