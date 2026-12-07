//! Isolation self-test, run by init at every boot.
//!
//! * mode 0: proves it runs at CPL 3; the kernel must reject a kernel pointer (EFAULT), a
//!   writable+executable mapping (W^X), and a privileged request without the root capability.
//! * mode 1: reads kernel memory: the kernel must kill it (page fault).
//! * mode 2: executes `cli`: the kernel must kill it (#GP).
//!
//! Modes 1 and 2 exit with 99 if they survive, which init reports as a failure.
#![no_std]
#![no_main]

extern crate alloc;

use core::arch::asm;

use lumen_rt::lumen_abi::{KERNEL_VIRT_BASE, syscall as abi};
use lumen_rt::{Startup, Vmo, println, sys};

lumen_rt::entry!(main);

fn main(s: Startup) -> i64 {
    match s.arg {
        0 => {
            let cs: u16;
            // SAFETY: reading CS has no side effects.
            unsafe { asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack)) };
            if cs & 3 != 3 {
                println!("ERROR: not running in ring 3");
                return 98;
            }
            println!("hello from ring 3 (cpl=3)");
            if sys::call2(abi::DEBUG_PRINT, KERNEL_VIRT_BASE, 16) != abi::E_FAULT {
                println!("ERROR: kernel accepted a kernel pointer");
                return 97;
            }
            println!("kernel pointer passed to syscall rejected with EFAULT");
            let v = Vmo::create(4096).expect("vmo");
            if sys::call3(abi::VMO_MAP, v.0.raw() as u64, 0, abi::MAP_WRITE | abi::MAP_EXEC) != abi::E_ACCESS_DENIED {
                println!("ERROR: writable+executable mapping allowed");
                return 96;
            }
            println!("writable+executable mapping refused (W^X)");
            if sys::call3(abi::RESOURCE_IOPORT, v.0.raw() as u64, 0x60, 1) != abi::E_ACCESS_DENIED {
                println!("ERROR: I/O ports granted without the root capability");
                return 95;
            }
            println!("I/O port request without root capability refused");
            0
        }
        1 => {
            println!("attempting to read kernel memory...");
            // SAFETY: intentionally invalid: the kernel must kill this process.
            let v = unsafe { core::ptr::read_volatile(KERNEL_VIRT_BASE as *const u64) };
            core::hint::black_box(v);
            println!("ERROR: read kernel memory");
            99
        }
        2 => {
            println!("attempting privileged instruction (cli)...");
            // SAFETY: intentionally invalid at CPL 3: must raise #GP.
            unsafe { asm!("cli") };
            println!("ERROR: executed cli in ring 3");
            99
        }
        _ => 2,
    }
}
