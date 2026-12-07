//! Thin, documented wrappers over privileged x86_64 instructions.

use core::arch::asm;

pub fn outb(port: u16, v: u8) {
    // SAFETY: port I/O has no memory side effects visible to Rust.
    unsafe { asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags)) };
}

pub fn inb(port: u16) -> u8 {
    let v: u8;
    // SAFETY: as above.
    unsafe { asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags)) };
    v
}

pub fn rdmsr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: callers pass architectural MSRs that exist on all x86_64 CPUs we support.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags)) };
    ((hi as u64) << 32) | lo as u64
}

/// # Safety
/// Writing MSRs can change global CPU behaviour; caller must know the effect.
pub unsafe fn wrmsr(msr: u32, v: u64) {
    // SAFETY: delegated to caller.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") v as u32, in("edx") (v >> 32) as u32, options(nostack, preserves_flags))
    };
}

pub fn rdtsc() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: rdtsc only reads a counter.
    unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack, preserves_flags)) };
    ((hi as u64) << 32) | lo as u64
}

/// CPUID.1:ECX.RDRAND[bit 30].
pub fn has_rdrand() -> bool {
    let r = core::arch::x86_64::__cpuid(1);
    r.ecx & (1 << 30) != 0
}

pub fn cr2() -> u64 {
    let v;
    // SAFETY: reading CR2 has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

pub fn cr3() -> u64 {
    let v;
    // SAFETY: reading CR3 has no side effects.
    unsafe { asm!("mov {}, cr3", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// # Safety
/// `pml4_phys` must be a valid PML4 that maps the currently executing code and stack.
pub unsafe fn set_cr3(pml4_phys: u64) {
    // SAFETY: delegated to caller.
    unsafe { asm!("mov cr3, {}", in(reg) pml4_phys, options(nostack, preserves_flags)) };
}

pub fn cr0() -> u64 {
    let v;
    // SAFETY: read only.
    unsafe { asm!("mov {}, cr0", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// # Safety
/// Changing CR0 alters paging/protection behaviour.
pub unsafe fn set_cr0(v: u64) {
    // SAFETY: delegated to caller.
    unsafe { asm!("mov cr0, {}", in(reg) v, options(nostack, preserves_flags)) };
}

pub fn cr4() -> u64 {
    let v;
    // SAFETY: read only.
    unsafe { asm!("mov {}, cr4", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// # Safety
/// Changing CR4 alters paging/protection behaviour.
pub unsafe fn set_cr4(v: u64) {
    // SAFETY: delegated to caller.
    unsafe { asm!("mov cr4, {}", in(reg) v, options(nostack, preserves_flags)) };
}

pub fn invlpg(addr: u64) {
    // SAFETY: invalidating a TLB entry is always safe.
    unsafe { asm!("invlpg [{}]", in(reg) addr, options(nostack, preserves_flags)) };
}

pub struct Cpuid {
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
}

pub fn cpuid(leaf: u32, sub: u32) -> Cpuid {
    let r = core::arch::x86_64::__cpuid_count(leaf, sub);
    Cpuid { ebx: r.ebx, ecx: r.ecx, edx: r.edx }
}

pub fn interrupts_enabled() -> bool {
    let rflags: u64;
    // SAFETY: reading RFLAGS via the stack is side-effect free.
    unsafe { asm!("pushfq; pop {}", out(reg) rflags, options(nomem, preserves_flags)) };
    rflags & (1 << 9) != 0
}

pub fn enable_interrupts() {
    // SAFETY: the IDT is installed before the first call (see main init order).
    unsafe { asm!("sti", options(nomem, nostack)) };
}

pub fn disable_interrupts() {
    // SAFETY: cli is always safe in ring 0.
    unsafe { asm!("cli", options(nomem, nostack)) };
}

/// Wait for the next interrupt with interrupts enabled.
pub fn wait_for_interrupt() {
    // SAFETY: `sti; hlt` atomically enables interrupts and halts (no lost wakeup).
    unsafe { asm!("sti; hlt", options(nomem, nostack)) };
}

pub fn halt_forever() -> ! {
    loop {
        // SAFETY: halting is always sound.
        unsafe { asm!("cli; hlt", options(nomem, nostack)) };
    }
}

/// SMAP: allow supervisor access to user pages for the duration of `f`.
pub fn with_user_access<R>(f: impl FnOnce() -> R) -> R {
    let smap = super::paging::smap_enabled();
    if smap {
        // SAFETY: stac only toggles RFLAGS.AC.
        unsafe { asm!("stac", options(nomem, nostack)) };
    }
    let r = f();
    if smap {
        // SAFETY: clac only toggles RFLAGS.AC.
        unsafe { asm!("clac", options(nomem, nostack)) };
    }
    r
}
