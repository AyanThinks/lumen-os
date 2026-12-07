//! 4-level paging.
//!
//! The kernel replaces the loader's tables with its own:
//! * HHDM: all physical memory at `HHDM_BASE` (2 MiB pages, RW, NX, global),
//! * kernel image at `KERNEL_VIRT_BASE` with per-section W^X permissions,
//! * every kernel-half PML4 slot (256..512) pre-populated with a PDPT so that all
//!   address spaces share kernel mappings created later (heap, stacks),
//! * **no identity map**: a null or low pointer dereference in the kernel faults.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use lumen_abi::{BootInfo, HHDM_BASE, KERNEL_VIRT_BASE};

use super::cpu;
use crate::mm::frame;

pub const PRESENT: u64 = 1 << 0;
pub const WRITABLE: u64 = 1 << 1;
pub const USER: u64 = 1 << 2;
pub const HUGE: u64 = 1 << 7;
pub const GLOBAL: u64 = 1 << 8;
pub const NO_EXEC: u64 = 1 << 63;
const PWT: u64 = 1 << 3;
const PCD: u64 = 1 << 4;
/// With our PAT programming (see `init_pat`): PWT alone selects write-combining…
pub const CACHE_WC: u64 = PWT;
/// …and PCD|PWT selects strong uncached (device registers).
pub const CACHE_UC: u64 = PWT | PCD;
const ADDR: u64 = 0x000F_FFFF_FFFF_F000;

const PAGE: u64 = 4096;
const MIB2: u64 = 2 << 20;

static KERNEL_PML4: AtomicU64 = AtomicU64::new(0);
static SMAP: AtomicBool = AtomicBool::new(false);

pub fn phys_to_virt(p: u64) -> *mut u8 {
    (HHDM_BASE + p) as *mut u8
}

pub fn kernel_pml4() -> u64 {
    KERNEL_PML4.load(Ordering::Relaxed)
}

pub fn smap_enabled() -> bool {
    SMAP.load(Ordering::Relaxed)
}

fn table(phys: u64) -> &'static mut [u64; 512] {
    // SAFETY: `phys` is a page-table frame owned by the paging code, reachable via the HHDM.
    unsafe { &mut *(phys_to_virt(phys) as *mut [u64; 512]) }
}

fn alloc_table() -> u64 {
    frame::alloc_zeroed().expect("out of memory for page tables")
}

/// Walk to the PT for `virt`, allocating intermediate tables. Lower-half (user) paths get USER on
/// intermediate entries; permissions are enforced at the leaf.
fn walk_create(pml4: u64, virt: u64) -> &'static mut [u64; 512] {
    let user = virt < 0x0000_8000_0000_0000;
    let inter = PRESENT | WRITABLE | if user { USER } else { 0 };
    let mut t = pml4;
    for shift in [39u64, 30, 21] {
        let e = &mut table(t)[((virt >> shift) & 511) as usize];
        if *e & PRESENT == 0 {
            *e = alloc_table() | inter;
        }
        assert!(*e & HUGE == 0, "walk_create through a huge page at {virt:#x}");
        t = *e & ADDR;
    }
    table(t)
}

/// Map one 4 KiB page. Flushes the TLB entry if `pml4` is the active address space.
pub fn map_page(pml4: u64, virt: u64, phys: u64, flags: u64) {
    let pt = walk_create(pml4, virt);
    pt[((virt >> 12) & 511) as usize] = (phys & ADDR) | flags | PRESENT;
    if cpu::cr3() & ADDR == pml4 {
        cpu::invlpg(virt);
    }
}

/// Remove the 4 KiB mapping of `virt`; returns the physical frame it pointed to.
pub fn unmap_page(pml4: u64, virt: u64) -> Option<u64> {
    let mut t = pml4;
    for shift in [39u64, 30, 21] {
        let e = table(t)[((virt >> shift) & 511) as usize];
        if e & PRESENT == 0 || e & HUGE != 0 {
            return None;
        }
        t = e & ADDR;
    }
    let e = &mut table(t)[((virt >> 12) & 511) as usize];
    if *e & PRESENT == 0 {
        return None;
    }
    let phys = *e & ADDR;
    *e = 0;
    if cpu::cr3() & ADDR == pml4 || virt >= 0xFFFF_8000_0000_0000 {
        cpu::invlpg(virt);
    }
    Some(phys)
}

/// Free every page-table frame of the lower (user) half, then the PML4 itself. Leaf frames are
/// owned by VMOs and are not touched. `pml4` must not be the active address space.
pub fn free_address_space(pml4: u64) {
    assert!(cpu::cr3() & ADDR != pml4, "freeing the active address space");
    fn free_level(t: u64, level: u32) {
        if level > 1 {
            for i in 0..512 {
                let e = table(t)[i];
                if e & PRESENT != 0 && e & HUGE == 0 {
                    free_level(e & ADDR, level - 1);
                }
            }
        }
        // SAFETY: page-table frame owned exclusively by this dying address space.
        unsafe { frame::free(t) };
    }
    for i in 0..256 {
        let e = table(pml4)[i];
        if e & PRESENT != 0 {
            free_level(e & ADDR, 3);
        }
    }
    // SAFETY: as above; kernel-half entries point to shared tables that are not freed.
    unsafe { frame::free(pml4) };
}

/// Translate `virt` in address space `pml4`; returns (phys, effective leaf flags).
pub fn translate(pml4: u64, virt: u64) -> Option<(u64, u64)> {
    let mut t = pml4;
    let mut acc_user = USER;
    let mut acc_write = WRITABLE;
    for (level, shift) in [39u64, 30, 21, 12].into_iter().enumerate() {
        let e = table(t)[((virt >> shift) & 511) as usize];
        if e & PRESENT == 0 {
            return None;
        }
        acc_user &= e;
        acc_write &= e;
        let leaf = level == 3 || (level > 0 && e & HUGE != 0);
        if leaf {
            let page_mask = (1u64 << shift) - 1;
            return Some((
                (e & ADDR & !page_mask) | (virt & page_mask),
                (e & (PRESENT | NO_EXEC)) | acc_user | acc_write,
            ));
        }
        t = e & ADDR;
    }
    None
}

/// New address space: empty lower half, kernel half shared with the kernel PML4.
pub fn new_address_space() -> u64 {
    let pml4 = alloc_table();
    let k = table(kernel_pml4());
    let n = table(pml4);
    n[256..].copy_from_slice(&k[256..]);
    pml4
}

unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __data_start: u8;
    static __data_end: u8;
}

/// PAT entries: 0 WB, 1 WC, 2 UC-, 3 UC (repeated for 4–7). Only entry 1 differs from the reset value.
fn init_pat() {
    if cpu::cpuid(1, 0).edx & (1 << 16) != 0 {
        // SAFETY: done before any WC mapping exists; entries 0, 2, 3 keep their reset meaning.
        unsafe { cpu::wrmsr(0x277, 0x0007_0106_0007_0106) };
    }
}

pub struct Features {
    pub nx: bool,
    pub smep: bool,
    pub smap: bool,
    pub umip: bool,
    pub pge: bool,
}

pub fn init(bi: &BootInfo) -> Features {
    let ext = cpu::cpuid(0x8000_0001, 0);
    let l7 = cpu::cpuid(7, 0);
    let l1 = cpu::cpuid(1, 0);
    let f = Features {
        nx: ext.edx & (1 << 20) != 0,
        smep: l7.ebx & (1 << 7) != 0,
        smap: l7.ebx & (1 << 20) != 0,
        umip: l7.ecx & (1 << 2) != 0,
        pge: l1.edx & (1 << 13) != 0,
    };
    assert!(f.nx, "CPU without NX is unsupported");
    // SAFETY: enabling NXE (EFER bit 11) only adds meaning to bit 63 of entries; loader tables never set it.
    unsafe { cpu::wrmsr(0xC000_0080, cpu::rdmsr(0xC000_0080) | (1 << 11)) };
    // SAFETY: CR0.WP makes the kernel honour read-only pages; the kernel never writes to RO pages.
    unsafe { cpu::set_cr0(cpu::cr0() | (1 << 16)) };

    init_pat();
    let pml4 = alloc_table();
    {
        let t = table(pml4);
        for e in t[256..].iter_mut() {
            *e = alloc_table() | PRESENT | WRITABLE;
        }
    }

    // HHDM with 2 MiB pages.
    let mut p = 0;
    while p < bi.hhdm_size {
        let v = HHDM_BASE + p;
        let pdpt = table(pml4)[((v >> 39) & 511) as usize] & ADDR;
        let pde = &mut table(pdpt)[((v >> 30) & 511) as usize];
        if *pde & PRESENT == 0 {
            *pde = alloc_table() | PRESENT | WRITABLE;
        }
        let pd = *pde & ADDR;
        table(pd)[((v >> 21) & 511) as usize] = p | PRESENT | WRITABLE | HUGE | GLOBAL | NO_EXEC;
        p += MIB2;
    }

    // Kernel image, per section.
    // SAFETY: linker-defined symbols; we only take their addresses.
    let (ts, te, rs, re, ds, de) = unsafe {
        (
            &__text_start as *const u8 as u64,
            &__text_end as *const u8 as u64,
            &__rodata_start as *const u8 as u64,
            &__rodata_end as *const u8 as u64,
            &__data_start as *const u8 as u64,
            &__data_end as *const u8 as u64,
        )
    };
    let to_phys = |v: u64| bi.kernel_phys_base + (v - KERNEL_VIRT_BASE);
    for (start, end, flags) in [(ts, te, GLOBAL), (rs, re, GLOBAL | NO_EXEC), (ds, de, GLOBAL | WRITABLE | NO_EXEC)] {
        let mut v = start;
        while v < end {
            map_page(pml4, v, to_phys(v), flags);
            v += PAGE;
        }
    }

    // SAFETY: the new tables map the running code (kernel image) and the boot stack + BootInfo
    // (both accessed through the HHDM).
    unsafe { cpu::set_cr3(pml4) };
    KERNEL_PML4.store(pml4, Ordering::Relaxed);

    let mut cr4 = cpu::cr4();
    if f.pge {
        cr4 |= 1 << 7;
    }
    if f.smep {
        cr4 |= 1 << 20;
    }
    if f.smap {
        cr4 |= 1 << 21;
    }
    if f.umip {
        cr4 |= 1 << 11;
    }
    // SAFETY: SMEP/SMAP/UMIP/PGE only tighten protection; user-memory access goes through with_user_access.
    unsafe { cpu::set_cr4(cr4) };
    SMAP.store(f.smap, Ordering::Relaxed);
    f
}
