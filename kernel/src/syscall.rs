//! Phase 1 system calls via `int 0x80` (DPL 3 interrupt gate).
//! rax = number, rdi/rsi = arguments, rax = return value.
//!
//! Every user pointer is validated before use: inside the lower half, no
//! overflow, every page mapped with the USER bit in the *caller's* address
//! space. Copies run under SMAP's `stac`/`clac` window only.

use lumen_abi::syscall::{DEBUG_PRINT, E_FAULT, E_INVAL, E_NOSYS, EXIT, YIELD};

use crate::arch::cpu;
use crate::arch::idt::TrapFrame;
use crate::arch::paging::{self, USER};
use crate::kprintln;
use crate::sched::{self, USER_LIMIT};

pub const VECTOR: u8 = lumen_abi::syscall::VECTOR;
const MAX_PRINT: usize = 1024;

pub fn dispatch(frame: *mut TrapFrame) -> *mut TrapFrame {
    // SAFETY: frame comes from trap_common.
    let f = unsafe { &mut *frame };
    match f.rax {
        EXIT => {
            kprintln!("user[{}]: exit({})", sched::current_name(), f.rdi as i64);
            sched::exit_current(frame, f.rdi as i64)
        }
        DEBUG_PRINT => {
            f.rax = debug_print(f.rdi, f.rsi);
            frame
        }
        YIELD => {
            f.rax = 0;
            sched::reschedule(frame)
        }
        _ => {
            f.rax = E_NOSYS;
            frame
        }
    }
}

/// Check that `[ptr, ptr+len)` is user-accessible in the current address space.
pub fn validate_user_range(ptr: u64, len: u64) -> bool {
    let Some(end) = ptr.checked_add(len) else { return false };
    if end > USER_LIMIT {
        return false;
    }
    let cr3 = sched::current_cr3();
    let mut page = ptr & !0xFFF;
    while page < end {
        match paging::translate(cr3, page) {
            Some((_, flags)) if flags & USER != 0 => {}
            _ => return false,
        }
        page += 0x1000;
    }
    true
}

fn debug_print(ptr: u64, len: u64) -> u64 {
    if len as usize > MAX_PRINT {
        return E_INVAL;
    }
    if !validate_user_range(ptr, len) {
        return E_FAULT;
    }
    let mut buf = [0u8; MAX_PRINT];
    let n = len as usize;
    cpu::with_user_access(|| {
        // SAFETY: range validated above as mapped user memory in the current address space.
        unsafe { core::ptr::copy_nonoverlapping(ptr as *const u8, buf.as_mut_ptr(), n) }
    });
    for b in &mut buf[..n] {
        if !(0x20..0x7F).contains(b) {
            *b = b'?';
        }
    }
    // SAFETY: all bytes are printable ASCII after sanitizing.
    let s = unsafe { core::str::from_utf8_unchecked(&buf[..n]) };
    kprintln!("user[{}]: {}", sched::current_name(), s);
    len
}
