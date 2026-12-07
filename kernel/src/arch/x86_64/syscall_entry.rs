//! `syscall` instruction entry.
//!
//! The entry stub switches to the current thread's kernel stack and builds exactly the same
//! [`TrapFrame`](super::idt::TrapFrame) an interrupt would (vector = `SYSCALL_VECTOR`), then joins
//! the common trap path. Returning through `iretq` keeps one uniform frame format for context
//! switches, syscall restarts (`rip -= 2`) and signals. Single CPU: the user stack pointer is
//! parked in a static (interrupts are masked by SFMASK). SMP (Phase 6) moves these to per-CPU data
//! via `swapgs`.

use core::arch::global_asm;

use super::cpu;
use super::gdt::{KERNEL_CS, USER_CS, USER_DS};

/// Frame `vector` value marking a `syscall`-instruction entry (outside 0..=255).
pub const SYSCALL_VECTOR: u64 = 0x100;

#[unsafe(no_mangle)]
static mut SYSCALL_USER_RSP: u64 = 0;
#[unsafe(no_mangle)]
pub static mut SYSCALL_KSTACK: u64 = 0;

global_asm!(
    r#"
.section .text
.global syscall_entry
syscall_entry:
    mov [rip + SYSCALL_USER_RSP], rsp
    mov rsp, [rip + SYSCALL_KSTACK]
    push {uds}
    push qword ptr [rip + SYSCALL_USER_RSP]
    push r11
    push {ucs}
    push rcx
    push 0
    push {vec}
    jmp trap_common
"#,
    uds = const USER_DS as u64,
    ucs = const USER_CS as u64,
    vec = const SYSCALL_VECTOR,
);

unsafe extern "C" {
    fn syscall_entry();
}

pub fn init() {
    // SAFETY: architectural MSRs; the entry point and selectors are valid.
    unsafe {
        cpu::wrmsr(0xC000_0080, cpu::rdmsr(0xC000_0080) | 1); // EFER.SCE
        cpu::wrmsr(0xC000_0081, (0x10u64 << 48) | ((KERNEL_CS as u64) << 32)); // STAR
        cpu::wrmsr(0xC000_0082, syscall_entry as unsafe extern "C" fn() as usize as u64); // LSTAR
        cpu::wrmsr(0xC000_0084, 0x4_4700); // SFMASK: TF, IF, DF, NT, AC
    }
}

pub fn set_kernel_stack(top: u64) {
    // SAFETY: single CPU, called with interrupts disabled by the scheduler.
    unsafe { SYSCALL_KSTACK = top };
}
