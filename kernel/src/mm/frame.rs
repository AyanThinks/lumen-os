//! Physical memory.
//!
//! * General frames: an intrusive free list threaded through free frames (O(1) alloc/free).
//! * DMA pool: one physically contiguous region (16 MiB, carved from the largest usable range at
//!   boot) with a page bitmap, for buffers devices access by physical address (VMO_CONTIGUOUS).
//!
//! Frames below 1 MiB are never handed out.

use alloc::vec;
use alloc::vec::Vec;

use lumen_abi::{BootInfo, MemoryKind};

use crate::arch::paging::phys_to_virt;
use crate::sync::IrqLock;

pub const PAGE: u64 = 4096;
const NONE: u64 = u64::MAX;
pub const DMA_POOL_PAGES: u64 = 4096; // 16 MiB

struct FreeList {
    head: u64,
    free: u64,
    total: u64,
}

static FRAMES: IrqLock<FreeList> = IrqLock::new(FreeList { head: NONE, free: 0, total: 0 });

struct DmaPool {
    base: u64,
    pages: u64,
    used: Vec<bool>,
    free: u64,
}

static DMA: IrqLock<Option<DmaPool>> = IrqLock::new(None);
static DMA_RANGE: IrqLock<(u64, u64)> = IrqLock::new((0, 0));

pub struct Stats {
    pub free: u64,
    pub total: u64,
}

pub fn init(bi: &BootInfo) -> Stats {
    // Reserve the DMA pool at the start of the largest usable region (2 MiB aligned).
    let mut best = (0u64, 0u64);
    for r in &bi.regions[..bi.region_count as usize] {
        if r.kind == MemoryKind::Usable && r.pages > best.1 {
            best = (r.start, r.pages);
        }
    }
    let dma_base = best.0.max(0x10_0000).next_multiple_of(2 << 20);
    let dma_end =
        if dma_base + DMA_POOL_PAGES * PAGE <= best.0 + best.1 * PAGE { dma_base + DMA_POOL_PAGES * PAGE } else { 0 };
    let dma = if dma_end != 0 { (dma_base, dma_end) } else { (0, 0) };
    *DMA_RANGE.lock() = dma;

    let mut fl = FRAMES.lock();
    for r in &bi.regions[..bi.region_count as usize] {
        if !matches!(r.kind, MemoryKind::Usable | MemoryKind::BootServices) {
            continue;
        }
        let mut p = r.start.max(0x10_0000);
        let end = r.start + r.pages * PAGE;
        while p + PAGE <= end {
            if p >= dma.0 && p < dma.1 {
                p = dma.1;
                continue;
            }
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

/// Called once the heap exists (the pool bitmap lives on the heap).
pub fn init_dma_pool() -> u64 {
    let (b, e) = *DMA_RANGE.lock();
    if b == 0 {
        return 0;
    }
    let pages = (e - b) / PAGE;
    *DMA.lock() = Some(DmaPool { base: b, pages, used: vec![false; pages as usize], free: pages });
    b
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

/// # Safety
/// `p` must have come from [`alloc`] and must no longer be mapped or referenced.
pub unsafe fn free(p: u64) {
    let mut fl = FRAMES.lock();
    // SAFETY: caller guarantees exclusive ownership of p.
    unsafe { *(phys_to_virt(p) as *mut u64) = fl.head };
    fl.head = p;
    fl.free += 1;
}

/// Allocate `pages` physically contiguous, zeroed pages from the DMA pool.
pub fn alloc_contiguous(pages: u64) -> Option<u64> {
    let mut g = DMA.lock();
    let pool = g.as_mut()?;
    if pages == 0 || pages > pool.free {
        return None;
    }
    let mut run = 0;
    for i in 0..pool.pages {
        if pool.used[i as usize] {
            run = 0;
            continue;
        }
        run += 1;
        if run == pages {
            let start = i + 1 - pages;
            for k in start..=i {
                pool.used[k as usize] = true;
            }
            pool.free -= pages;
            let phys = pool.base + start * PAGE;
            // SAFETY: the run is now exclusively ours.
            unsafe { core::ptr::write_bytes(phys_to_virt(phys), 0, (pages * PAGE) as usize) };
            return Some(phys);
        }
    }
    None
}

pub fn free_contiguous(phys: u64, pages: u64) {
    let mut g = DMA.lock();
    if let Some(pool) = g.as_mut() {
        let start = (phys - pool.base) / PAGE;
        for k in start..start + pages {
            if core::mem::replace(&mut pool.used[k as usize], false) {
                pool.free += 1;
            }
        }
    }
}

pub fn stats() -> Stats {
    let fl = FRAMES.lock();
    let dma = DMA.lock().as_ref().map_or(0, |p| p.free);
    Stats { free: fl.free + dma, total: fl.total + DMA_POOL_PAGES }
}
