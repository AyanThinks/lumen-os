//! Physical frame allocator: an intrusive free list threaded through free frames
//! (each free frame stores the physical address of the next one), accessed via the HHDM.
//! O(1) alloc/free, no metadata overhead. Frames below 1 MiB are never handed out.

use lumen_abi::{BootInfo, MemoryKind};

use crate::arch::paging::phys_to_virt;
use crate::sync::IrqLock;

pub const PAGE: u64 = 4096;
const NONE: u64 = u64::MAX;

struct FreeList {
    head: u64,
    free: u64,
    total: u64,
}

static FRAMES: IrqLock<FreeList> = IrqLock::new(FreeList { head: NONE, free: 0, total: 0 });

pub struct Stats {
    pub free: u64,
    pub total: u64,
}

pub fn init(bi: &BootInfo) -> Stats {
    let mut fl = FRAMES.lock();
    for r in &bi.regions[..bi.region_count as usize] {
        // BootServices memory is reclaimable: the loader copied everything the kernel needs.
        if !matches!(r.kind, MemoryKind::Usable | MemoryKind::BootServices) {
            continue;
        }
        let mut p = r.start.max(0x10_0000);
        let end = r.start + r.pages * PAGE;
        while p + PAGE <= end {
            // SAFETY: p is a free, HHDM-mapped frame reported by firmware; we own it now.
            unsafe { *(phys_to_virt(p) as *mut u64) = fl.head };
            fl.head = p;
            fl.free += 1;
            p += PAGE;
        }
    }
    fl.total = fl.free;
    Stats { free: fl.free, total: fl.total }
}

pub fn alloc() -> Option<u64> {
    let mut fl = FRAMES.lock();
    if fl.head == NONE {
        return None;
    }
    let p = fl.head;
    // SAFETY: head is a free frame whose first word holds the next pointer.
    fl.head = unsafe { *(phys_to_virt(p) as *const u64) };
    fl.free -= 1;
    Some(p)
}

pub fn alloc_zeroed() -> Option<u64> {
    let p = alloc()?;
    // SAFETY: we own the frame exclusively.
    unsafe { core::ptr::write_bytes(phys_to_virt(p), 0, PAGE as usize) };
    Some(p)
}

/// Return a frame (used by process teardown in Phase 2).
///
/// # Safety
/// `p` must have come from [`alloc`] and must no longer be mapped or referenced.
#[allow(dead_code)]
pub unsafe fn free(p: u64) {
    let mut fl = FRAMES.lock();
    // SAFETY: caller guarantees exclusive ownership of p.
    unsafe { *(phys_to_virt(p) as *mut u64) = fl.head };
    fl.head = p;
    fl.free += 1;
}

pub fn stats() -> Stats {
    let fl = FRAMES.lock();
    Stats { free: fl.free, total: fl.total }
}
