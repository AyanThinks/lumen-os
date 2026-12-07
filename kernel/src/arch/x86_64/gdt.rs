//! GDT + TSS. Selector layout follows the SYSCALL/SYSRET convention so Phase 2 can
//! switch from `int 0x80` to `syscall` without renumbering:
//!   0x08 kernel code, 0x10 kernel data, 0x18 user data (RPL3 → 0x1B),
//!   0x20 user code (RPL3 → 0x23), 0x28 TSS (two slots).

use core::arch::asm;
use core::ptr::addr_of;

pub const KERNEL_CS: u16 = 0x08;
pub const KERNEL_DS: u16 = 0x10;
pub const USER_DS: u16 = 0x18 | 3;
pub const USER_CS: u16 = 0x20 | 3;
const TSS_SEL: u16 = 0x28;

/// IST slot used for #DF so a kernel stack overflow still gets a working stack.
pub const IST_DOUBLE_FAULT: u8 = 1;

#[repr(C, packed)]
struct Tss {
    _r0: u32,
    rsp: [u64; 3],
    _r1: u64,
    ist: [u64; 7],
    _r2: u64,
    _r3: u16,
    iomap_base: u16,
}

#[repr(C, align(16))]
struct Stack([u8; 16 * 1024]);

static mut DF_STACK: Stack = Stack([0; 16 * 1024]);
static mut TSS: Tss = Tss { _r0: 0, rsp: [0; 3], _r1: 0, ist: [0; 7], _r2: 0, _r3: 0, iomap_base: 104 };
static mut GDT: [u64; 7] = [
    0,
    0x00AF_9A00_0000_FFFF, // kernel code: P, DPL0, exec/read, L
    0x00CF_9200_0000_FFFF, // kernel data: P, DPL0, read/write
    0x00CF_F200_0000_FFFF, // user data:   P, DPL3, read/write
    0x00AF_FA00_0000_FFFF, // user code:   P, DPL3, exec/read, L
    0,                     // TSS low  (filled at init)
    0,                     // TSS high
];

#[repr(C, packed)]
struct Pointer {
    limit: u16,
    base: u64,
}

pub fn init() {
    // SAFETY: single-threaded early boot; nothing else references these statics yet.
    unsafe {
        let df_top = addr_of!(DF_STACK) as u64 + size_of::<Stack>() as u64;
        TSS.ist[(IST_DOUBLE_FAULT - 1) as usize] = df_top;

        let base = addr_of!(TSS) as u64;
        let limit = (size_of::<Tss>() - 1) as u64;
        GDT[5] = (limit & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (0x89 << 40) // P, type = available 64-bit TSS
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        GDT[6] = base >> 32;

        let ptr = Pointer { limit: (size_of::<[u64; 7]>() - 1) as u16, base: addr_of!(GDT) as u64 };
        asm!(
            "lgdt [{ptr}]",
            "push {cs}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {ds:x}",
            "mov es, {ds:x}",
            "mov ss, {ds:x}",
            "xor {tmp:e}, {tmp:e}",
            "mov fs, {tmp:x}",
            "mov gs, {tmp:x}",
            "ltr {tss:x}",
            ptr = in(reg) &ptr,
            cs = in(reg) KERNEL_CS as u64,
            ds = in(reg) KERNEL_DS as u64,
            tss = in(reg) TSS_SEL as u64,
            tmp = out(reg) _,
        );
    }
}

/// Stack the CPU switches to on a ring 3 → ring 0 transition.
pub fn set_kernel_stack(top: u64) {
    // SAFETY: only called with interrupts disabled (scheduler), single CPU.
    unsafe { TSS.rsp[0] = top };
    super::syscall_entry::set_kernel_stack(top);
}
