//! Virtual memory objects: the only way user space gets memory.
//!
//! * `Anon`: zeroed pages owned by the VMO (heap, stacks, program segments, shared buffers).
//! * `Contig`: physically contiguous pages from the DMA pool (device-visible buffers).
//! * `Phys`: a window onto device memory or the framebuffer; pages are not owned.

use alloc::vec::Vec;

use crate::arch::paging::{CACHE_UC, CACHE_WC, phys_to_virt};
use crate::mm::frame::{self, PAGE};

pub enum Backing {
    Anon(Vec<u64>),
    Contig { phys: u64, pages: u64 },
    Phys { phys: u64, cache: u64, writable: bool },
}

pub struct Vmo {
    pub size: u64,
    pub backing: Backing,
}

pub const MAX_VMO: u64 = 256 << 20;

impl Vmo {
    pub fn anon(size: u64) -> Option<Vmo> {
        if size == 0 || size > MAX_VMO {
            return None;
        }
        let pages = size.div_ceil(PAGE);
        let mut v = Vec::with_capacity(pages as usize);
        for _ in 0..pages {
            match frame::alloc_zeroed() {
                Some(p) => v.push(p),
                None => {
                    for p in v {
                        // SAFETY: frames we just allocated and never mapped.
                        unsafe { frame::free(p) };
                    }
                    return None;
                }
            }
        }
        Some(Vmo { size: pages * PAGE, backing: Backing::Anon(v) })
    }

    pub fn contiguous(size: u64) -> Option<Vmo> {
        if size == 0 || size > 4 << 20 {
            return None;
        }
        let pages = size.div_ceil(PAGE);
        let phys = frame::alloc_contiguous(pages)?;
        Some(Vmo { size: pages * PAGE, backing: Backing::Contig { phys, pages } })
    }

    pub fn device(phys: u64, size: u64) -> Vmo {
        let pages = (size + (phys & 0xFFF)).div_ceil(PAGE);
        Vmo { size: pages * PAGE, backing: Backing::Phys { phys: phys & !0xFFF, cache: CACHE_UC, writable: true } }
    }

    pub fn framebuffer(phys: u64, size: u64) -> Vmo {
        let pages = size.div_ceil(PAGE);
        Vmo { size: pages * PAGE, backing: Backing::Phys { phys, cache: CACHE_WC, writable: true } }
    }

    /// Read-only view of boot-provided memory (the initfs).
    pub fn boot_readonly(phys: u64, size: u64) -> Vmo {
        Vmo { size, backing: Backing::Phys { phys, cache: 0, writable: false } }
    }

    pub fn pages(&self) -> u64 {
        self.size.div_ceil(PAGE)
    }

    /// Physical address of page `i`.
    pub fn page_phys(&self, i: u64) -> u64 {
        match &self.backing {
            Backing::Anon(v) => v[i as usize],
            Backing::Contig { phys, .. } | Backing::Phys { phys, .. } => phys + i * PAGE,
        }
    }

    pub fn cache_bits(&self) -> u64 {
        match self.backing {
            Backing::Phys { cache, .. } => cache,
            _ => 0,
        }
    }

    pub fn writable(&self) -> bool {
        !matches!(self.backing, Backing::Phys { writable: false, .. })
    }

    /// Physical base for DMA (contiguous and device VMOs only).
    pub fn dma_phys(&self) -> u64 {
        match self.backing {
            Backing::Contig { phys, .. } | Backing::Phys { phys, .. } => phys,
            Backing::Anon(_) => 0,
        }
    }

    /// RAM accounted to whoever maps this VMO.
    pub fn owned_pages(&self) -> u64 {
        match self.backing {
            Backing::Anon(ref v) => v.len() as u64,
            Backing::Contig { pages, .. } => pages,
            Backing::Phys { .. } => 0,
        }
    }

    pub fn read(&self, off: u64, buf: &mut [u8]) -> bool {
        if off.checked_add(buf.len() as u64).is_none_or(|e| e > self.size) {
            return false;
        }
        let mut done = 0;
        while done < buf.len() {
            let pos = off + done as u64;
            let (pi, po) = (pos / PAGE, (pos % PAGE) as usize);
            let n = (PAGE as usize - po).min(buf.len() - done);
            // SAFETY: page_phys(pi) is a page of this VMO, reachable via the HHDM.
            unsafe {
                core::ptr::copy_nonoverlapping(phys_to_virt(self.page_phys(pi)).add(po), buf[done..].as_mut_ptr(), n)
            };
            done += n;
        }
        true
    }

    pub fn write(&self, off: u64, data: &[u8]) -> bool {
        if !self.writable() || off.checked_add(data.len() as u64).is_none_or(|e| e > self.size) {
            return false;
        }
        let mut done = 0;
        while done < data.len() {
            let pos = off + done as u64;
            let (pi, po) = (pos / PAGE, (pos % PAGE) as usize);
            let n = (PAGE as usize - po).min(data.len() - done);
            // SAFETY: as in `read`.
            unsafe {
                core::ptr::copy_nonoverlapping(data[done..].as_ptr(), phys_to_virt(self.page_phys(pi)).add(po), n)
            };
            done += n;
        }
        true
    }
}

impl Drop for Vmo {
    fn drop(&mut self) {
        match &self.backing {
            Backing::Anon(v) => {
                for &p in v {
                    // SAFETY: the VMO is gone, so no mapping references its pages any more
                    // (mappings hold an Arc to the VMO).
                    unsafe { frame::free(p) };
                }
            }
            Backing::Contig { phys, pages } => frame::free_contiguous(*phys, *pages),
            Backing::Phys { .. } => {}
        }
    }
}
