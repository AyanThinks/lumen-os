//! Memory management: physical frames, kernel heap, guarded kernel stacks.
pub mod frame;
pub mod heap;

use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::paging::{self, GLOBAL, NO_EXEC, WRITABLE};

/// Kernel stacks live in their own region. Each slot is `STACK_SLOT_PAGES` pages; the lowest page
/// of every slot is left unmapped as a guard, so an overflow faults instead of corrupting memory.
const KSTACK_BASE: u64 = 0xFFFF_D000_0000_0000;
const STACK_SLOT_PAGES: u64 = 16; // 60 KiB usable + 4 KiB guard
static NEXT_SLOT: AtomicU64 = AtomicU64::new(0);

/// Allocate a guarded kernel stack; returns its (16-byte aligned) top.
pub fn alloc_kernel_stack() -> u64 {
    let slot = NEXT_SLOT.fetch_add(1, Ordering::Relaxed);
    let base = KSTACK_BASE + slot * STACK_SLOT_PAGES * frame::PAGE;
    for i in 1..STACK_SLOT_PAGES {
        let f = frame::alloc_zeroed().expect("out of memory for kernel stack");
        paging::map_page(paging::kernel_pml4(), base + i * frame::PAGE, f, WRITABLE | NO_EXEC | GLOBAL);
    }
    base + STACK_SLOT_PAGES * frame::PAGE
}

/// True if `addr` falls in the guard page of any kernel stack slot.
pub fn is_stack_guard(addr: u64) -> bool {
    let slots = NEXT_SLOT.load(Ordering::Relaxed);
    let end = KSTACK_BASE + slots * STACK_SLOT_PAGES * frame::PAGE;
    (KSTACK_BASE..end).contains(&addr) && ((addr - KSTACK_BASE) / frame::PAGE).is_multiple_of(STACK_SLOT_PAGES)
}
