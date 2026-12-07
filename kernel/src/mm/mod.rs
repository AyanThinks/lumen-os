//! Memory management: physical frames, kernel heap, guarded kernel stacks, kernel MMIO window.
pub mod frame;
pub mod heap;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::paging::{self, CACHE_UC, GLOBAL, NO_EXEC, WRITABLE};
use crate::sync::IrqLock;

/// Kernel stacks live in their own region. Each slot is `STACK_SLOT_PAGES` pages; the lowest page
/// of every slot stays unmapped as a guard, so an overflow faults instead of corrupting memory.
const KSTACK_BASE: u64 = 0xFFFF_D000_0000_0000;
const STACK_SLOT_PAGES: u64 = 16; // 60 KiB usable + 4 KiB guard
static NEXT_SLOT: AtomicU64 = AtomicU64::new(0);
static FREE_SLOTS: IrqLock<Vec<u64>> = IrqLock::new(Vec::new());

fn slot_base(slot: u64) -> u64 {
    KSTACK_BASE + slot * STACK_SLOT_PAGES * frame::PAGE
}

/// Allocate a guarded kernel stack; returns its (16-byte aligned) top.
pub fn alloc_kernel_stack() -> Option<u64> {
    let slot = FREE_SLOTS.lock().pop().unwrap_or_else(|| NEXT_SLOT.fetch_add(1, Ordering::Relaxed));
    let base = slot_base(slot);
    for i in 1..STACK_SLOT_PAGES {
        let f = frame::alloc_zeroed()?;
        paging::map_page(paging::kernel_pml4(), base + i * frame::PAGE, f, WRITABLE | NO_EXEC | GLOBAL);
    }
    Some(base + STACK_SLOT_PAGES * frame::PAGE)
}

/// Free a kernel stack. Must not be the stack currently in use.
pub fn free_kernel_stack(top: u64) {
    let slot = (top - KSTACK_BASE) / (STACK_SLOT_PAGES * frame::PAGE) - 1;
    let base = slot_base(slot);
    for i in 1..STACK_SLOT_PAGES {
        if let Some(phys) = paging::unmap_page(paging::kernel_pml4(), base + i * frame::PAGE) {
            // SAFETY: the page was only mapped here, and the thread using it is dead and not running.
            unsafe { frame::free(phys) };
        }
    }
    FREE_SLOTS.lock().push(slot);
}

/// True if `addr` falls in the guard page of any kernel stack slot.
pub fn is_stack_guard(addr: u64) -> bool {
    let slots = NEXT_SLOT.load(Ordering::Relaxed);
    let end = KSTACK_BASE + slots * STACK_SLOT_PAGES * frame::PAGE;
    (KSTACK_BASE..end).contains(&addr) && ((addr - KSTACK_BASE) / frame::PAGE).is_multiple_of(STACK_SLOT_PAGES)
}

/// Uncached kernel mappings of device registers (LAPIC, IOAPIC).
const MMIO_BASE: u64 = 0xFFFF_E000_0000_0000;
static MMIO_NEXT: AtomicU64 = AtomicU64::new(MMIO_BASE);

pub fn map_mmio(phys: u64, len: u64) -> u64 {
    let page_off = phys & 0xFFF;
    let pages = (len + page_off).div_ceil(frame::PAGE);
    let virt = MMIO_NEXT.fetch_add(pages * frame::PAGE, Ordering::Relaxed);
    for i in 0..pages {
        paging::map_page(
            paging::kernel_pml4(),
            virt + i * frame::PAGE,
            (phys & !0xFFF) + i * frame::PAGE,
            WRITABLE | NO_EXEC | GLOBAL | CACHE_UC,
        );
    }
    virt + page_off
}
