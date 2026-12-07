//! Kernel heap: 8 MiB at a fixed higher-half address, backed by individually
//! allocated frames, managed by `linked_list_allocator` behind an interrupt-safe lock.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::NonNull;

use linked_list_allocator::Heap;

use super::frame;
use crate::arch::paging::{self, GLOBAL, NO_EXEC, WRITABLE};
use crate::sync::IrqLock;

pub const HEAP_BASE: u64 = 0xFFFF_C000_0000_0000;
pub const HEAP_SIZE: u64 = 32 << 20;

struct KernelHeap(IrqLock<Heap>);

#[global_allocator]
static ALLOCATOR: KernelHeap = KernelHeap(IrqLock::new(Heap::empty()));

// SAFETY: all access to the inner Heap is serialized by IrqLock.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.lock().allocate_first_fit(layout).map_or(core::ptr::null_mut(), |p| p.as_ptr())
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: GlobalAlloc contract: ptr was returned by alloc with this layout.
        unsafe { self.0.lock().deallocate(NonNull::new_unchecked(ptr), layout) }
    }
}

pub fn init() {
    let pml4 = paging::kernel_pml4();
    let mut v = HEAP_BASE;
    while v < HEAP_BASE + HEAP_SIZE {
        let f = frame::alloc().expect("out of memory for kernel heap");
        paging::map_page(pml4, v, f, WRITABLE | NO_EXEC | GLOBAL);
        v += frame::PAGE;
    }
    // SAFETY: the range is freshly mapped, writable and used for nothing else.
    unsafe { ALLOCATOR.0.lock().init(HEAP_BASE as *mut u8, HEAP_SIZE as usize) };
}

pub fn used() -> usize {
    ALLOCATOR.0.lock().used()
}
