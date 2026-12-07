//! IDT, interrupt entry stubs and trap dispatch.
//!
//! Every vector enters through a tiny assembly stub that normalizes the stack
//! (pushes a dummy error code when the CPU doesn't) and jumps to `trap_common`,
//! which saves all general-purpose registers into a [`TrapFrame`] and calls
//! [`trap_dispatch`]. The dispatcher returns the frame to resume — which may be a
//! *different* thread's frame: that is the context switch (see `sched`).

use core::arch::global_asm;
use core::ptr::addr_of;

use super::syscall_entry::SYSCALL_VECTOR;
use super::{apic, cpu, gdt};
use crate::{kprintln, object::irq, sched, syscall};

pub const VEC_TIMER: u8 = 32;
pub const VEC_YIELD: u8 = 0x81;
pub const VEC_SPURIOUS: u8 = 0xFF;

/// Register state saved on every trap. Field order mirrors the pushes in `trap_common`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TrapFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error: u64,
    // pushed by the CPU
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl TrapFrame {
    pub fn is_user_mode(&self) -> bool {
        self.cs & 3 == 3
    }
}

// Vectors where the CPU pushes an error code: 8, 10–14, 17, 21, 29, 30.
global_asm!(
    r#"
.macro STUB_NOERR v
    .global isr_\v
isr_\v:
    push 0
    push \v
    jmp trap_common
.endm
.macro STUB_ERR v
    .global isr_\v
isr_\v:
    push \v
    jmp trap_common
.endm

.section .text
.irp v, 0,1,2,3,4,5,6,7,9,15,16,18,19,20,22,23,24,25,26,27,28,31
    STUB_NOERR \v
.endr
.irp v, 8,10,11,12,13,14,17,21,29,30
    STUB_ERR \v
.endr
.irp v, 32,129,255
    STUB_NOERR \v
.endr
/* Device interrupt vectors 48..=127 (IOAPIC GSIs and MSI). */
.irp v, 48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127
    STUB_NOERR \v
.endr

/* (vector, stub address) pairs consumed by idt::init. */
.section .rodata
.balign 8
.global isr_table
isr_table:
.irp v, 0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,129,255
    .quad \v, isr_\v
.endr
.irp v, 48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,101,102,103,104,105,106,107,108,109,110,111,112,113,114,115,116,117,118,119,120,121,122,123,124,125,126,127
    .quad \v, isr_\v
.endr
.global isr_table_end
isr_table_end:

.section .text
.global trap_common
trap_common:
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    mov rdi, rsp
    cld
    call {dispatch}
    mov rsp, rax
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    add rsp, 16
    iretq

/* Fault-tolerant 8-byte read used by self-tests (`probe_read`). If the load at
   probe_read_insn faults, the #PF handler redirects RIP to probe_read_fixup. */
.global probe_read_raw
probe_read_raw:
    xor edx, edx
.global probe_read_insn
probe_read_insn:
    mov rax, [rdi]
    ret
.global probe_read_fixup
probe_read_fixup:
    xor eax, eax
    mov edx, 1
    ret
"#,
    dispatch = sym trap_dispatch,
);

unsafe extern "C" {
    static probe_read_insn: u8;
    static probe_read_fixup: u8;
    fn probe_read_raw(addr: u64) -> ProbeResult;
    static isr_table: [u64; 2];
    static isr_table_end: u8;
}

#[repr(C)]
struct ProbeResult {
    value: u64,
    faulted: u64,
}

/// Read 8 bytes at `addr`, returning `None` instead of crashing if it is unmapped.
pub fn probe_read(addr: u64) -> Option<u64> {
    // SAFETY: probe_read_raw only performs one load; a fault is recovered by the #PF fixup.
    let r = unsafe { probe_read_raw(addr) };
    if r.faulted == 0 { Some(r.value) } else { None }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Gate {
    off_lo: u16,
    sel: u16,
    ist: u8,
    attr: u8,
    off_mid: u16,
    off_hi: u32,
    _r: u32,
}

const MISSING: Gate = Gate { off_lo: 0, sel: 0, ist: 0, attr: 0, off_mid: 0, off_hi: 0, _r: 0 };
static mut IDT: [Gate; 256] = [MISSING; 256];

fn gate(handler: u64, dpl: u8, ist: u8) -> Gate {
    Gate {
        off_lo: handler as u16,
        sel: gdt::KERNEL_CS,
        ist,
        attr: 0x8E | (dpl << 5), // present, 64-bit interrupt gate (IF cleared on entry)
        off_mid: (handler >> 16) as u16,
        off_hi: (handler >> 32) as u32,
        _r: 0,
    }
}

pub fn init() {
    // SAFETY: isr_table..isr_table_end is an array of (u64 vector, u64 address) pairs emitted above.
    let table = unsafe {
        let start = addr_of!(isr_table);
        let len = (addr_of!(isr_table_end) as usize - start as usize) / 16;
        core::slice::from_raw_parts(start, len)
    };
    // SAFETY: early boot, single-threaded; IDT is static and lives forever.
    unsafe {
        for &[v, addr] in table {
            let v = v as u8;
            let dpl = if v == 3 { 3 } else { 0 };
            let ist = if v == 8 { gdt::IST_DOUBLE_FAULT } else { 0 };
            IDT[v as usize] = gate(addr, dpl, ist);
        }
        #[repr(C, packed)]
        struct Ptr {
            limit: u16,
            base: u64,
        }
        let p = Ptr { limit: (size_of::<[Gate; 256]>() - 1) as u16, base: addr_of!(IDT) as u64 };
        core::arch::asm!("lidt [{}]", in(reg) &p, options(readonly, nostack, preserves_flags));
    }
}

const NAMES: [&str; 32] = [
    "#DE divide error",
    "#DB debug",
    "NMI",
    "#BP breakpoint",
    "#OF overflow",
    "#BR bound range",
    "#UD invalid opcode",
    "#NM device not available",
    "#DF double fault",
    "coprocessor overrun",
    "#TS invalid TSS",
    "#NP segment not present",
    "#SS stack fault",
    "#GP general protection",
    "#PF page fault",
    "reserved",
    "#MF x87 fault",
    "#AC alignment check",
    "#MC machine check",
    "#XM SIMD fault",
    "#VE virtualization",
    "#CP control protection",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "reserved",
    "#HV hypervisor injection",
    "#VC VMM communication",
    "#SX security",
    "reserved",
];

/// Rust side of every trap. Returns the frame to resume (possibly another thread's).
extern "C" fn trap_dispatch(frame: *mut TrapFrame) -> *mut TrapFrame {
    // SAFETY: trap_common passes a pointer to the frame it just built on this stack.
    let f = unsafe { &mut *frame };
    if f.vector == SYSCALL_VECTOR {
        return syscall::dispatch(frame);
    }
    match f.vector as u8 {
        3 => {
            kprintln!("kernel: breakpoint caught at rip={:#x}, resuming", f.rip);
            frame
        }
        14 => page_fault(frame),
        v @ 0..=31 => {
            if f.is_user_mode() {
                kprintln!(
                    "kernel: user fault {} (err={:#x}) at rip={:#x}: killing process",
                    NAMES[v as usize],
                    f.error,
                    f.rip
                );
                sched::exit_current(frame, -(f.vector as i64) - 100)
            } else {
                panic!("{} in kernel: err={:#x}\n{:#x?}", NAMES[v as usize], f.error, f);
            }
        }
        VEC_TIMER => {
            apic::eoi();
            sched::on_timer_tick(frame)
        }
        VEC_YIELD => sched::reschedule(frame),
        VEC_SPURIOUS => frame,
        v @ irq::FIRST_VECTOR..=irq::LAST_VECTOR => {
            let woke = irq::dispatch(v);
            apic::eoi();
            if woke { sched::reschedule(frame) } else { frame }
        }
        v => {
            kprintln!("kernel: unexpected vector {}", v);
            frame
        }
    }
}

fn page_fault(frame: *mut TrapFrame) -> *mut TrapFrame {
    // SAFETY: valid frame pointer from trap_common.
    let f = unsafe { &mut *frame };
    let addr = cpu::cr2();
    let (insn, fixup) = (addr_of!(probe_read_insn) as u64, addr_of!(probe_read_fixup) as u64);
    if f.rip == insn {
        f.rip = fixup;
        return frame;
    }
    let why = match (f.error & 1 != 0, f.error & 2 != 0, f.error & 4 != 0, f.error & 16 != 0) {
        (false, _, _, _) => "not-present page",
        (true, _, _, true) => "instruction fetch from non-executable page",
        (true, true, _, _) => "write to read-only page",
        (true, false, true, _) => "user access to supervisor page",
        _ => "protection violation",
    };
    if f.is_user_mode() {
        kprintln!("kernel: user page fault at {:#x} ({}), rip={:#x}: killing process", addr, why, f.rip);
        return sched::exit_current(frame, -114);
    }
    if crate::mm::is_stack_guard(addr) {
        panic!("kernel stack overflow (guard page {:#x} hit), rip={:#x}", addr, f.rip);
    }
    panic!("#PF in kernel at {:#x} ({}), err={:#x}, rip={:#x}", addr, why, f.error, f.rip);
}
