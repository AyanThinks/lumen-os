//! First Lumen user program (ring 3).
//!
//! `rdi` selects the mode:
//! * 0: "hello" — proves it runs at CPL 3, that the kernel rejects a kernel pointer
//!   passed to a syscall (EFAULT), yields once, exits 0.
//! * 1: "snoop" — tries to read kernel memory; the kernel must kill it (#PF, -14).
//! * 2: "priv"  — executes `cli`; the kernel must kill it (#GP, -1).
//!
//! If modes 1/2 ever survive, they exit with 99 and the boot test fails.
#![no_std]
#![no_main]
#![deny(clippy::undocumented_unsafe_blocks, unsafe_op_in_unsafe_fn)]

use core::arch::asm;

use lumen_abi::{KERNEL_VIRT_BASE, syscall};

fn sys(n: u64, a: u64, b: u64) -> u64 {
    let r;
    // SAFETY: int 0x80 is the Phase 1 syscall gate; it only clobbers rax.
    unsafe { asm!("int 0x80", inlateout("rax") n => r, in("rdi") a, in("rsi") b, options(nostack)) };
    r
}

fn print(s: &str) -> u64 {
    sys(syscall::DEBUG_PRINT, s.as_ptr() as u64, s.len() as u64)
}

fn exit(code: i64) -> ! {
    sys(syscall::EXIT, code as u64, 0);
    loop {
        core::hint::spin_loop();
    }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entry")]
pub extern "sysv64" fn _start(mode: u64) -> ! {
    match mode {
        0 => {
            let cs: u16;
            // SAFETY: reading CS is side-effect free.
            unsafe { asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack)) };
            if cs & 3 == 3 {
                print("hello from ring 3 (cpl=3)");
            } else {
                print("ERROR: not running in ring 3");
                exit(98);
            }
            if sys(syscall::DEBUG_PRINT, KERNEL_VIRT_BASE, 16) == syscall::E_FAULT {
                print("kernel pointer passed to syscall rejected with EFAULT");
            } else {
                print("ERROR: kernel accepted a kernel pointer");
                exit(97);
            }
            sys(syscall::YIELD, 0, 0);
            exit(0)
        }
        1 => {
            print("attempting to read kernel memory...");
            // SAFETY: intentionally invalid — this must fault and the kernel must kill us.
            let v = unsafe { core::ptr::read_volatile(KERNEL_VIRT_BASE as *const u64) };
            core::hint::black_box(v);
            print("ERROR: read kernel memory");
            exit(99)
        }
        2 => {
            print("attempting privileged instruction (cli)...");
            // SAFETY: intentionally invalid at CPL 3 — must raise #GP.
            unsafe { asm!("cli") };
            print("ERROR: executed cli in ring 3");
            exit(99)
        }
        _ => exit(2),
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(101)
}
