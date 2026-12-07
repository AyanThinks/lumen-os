//! Lumen boot protocol and syscall ABI.
//!
//! Shared, dependency-free, `no_std`. Everything here is `#[repr(C)]` so the
//! loader (UEFI target) and kernel (bare-metal target) agree on layout even
//! though they are compiled separately.
#![no_std]

/// Version of [`BootInfo`]. Bumped on any layout change; the kernel refuses mismatches.
pub const BOOT_PROTOCOL_VERSION: u32 = 1;
/// Magic at the start of [`BootInfo`] ("LUMENBOOT" folded into a u64).
pub const BOOT_MAGIC: u64 = 0x4C55_4D45_4E42_4F54;

/// Virtual base of the direct map of all physical memory (higher-half direct map).
/// Physical address `p` is accessible at `HHDM_BASE + p`.
pub const HHDM_BASE: u64 = 0xFFFF_8000_0000_0000;
/// Virtual base the kernel ELF is linked at (top 2 GiB, `-C code-model=kernel`).
pub const KERNEL_VIRT_BASE: u64 = 0xFFFF_FFFF_8000_0000;
/// Size of the initial kernel stack the loader provides.
pub const BOOT_STACK_SIZE: u64 = 64 * 1024;
/// Max memory-map entries carried in [`BootInfo`].
pub const MAX_MEMORY_REGIONS: usize = 256;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryKind {
    /// Free RAM the kernel may use.
    Usable = 1,
    /// Firmware boot-services memory: free once the kernel no longer needs loader data.
    /// (Treated as usable in Phase 1 — the loader copied everything it needs.)
    BootServices = 2,
    /// Kernel image, boot stack, page tables, BootInfo: in use.
    KernelAndBoot = 3,
    /// ACPI tables (reclaimable after parsing).
    AcpiReclaim = 4,
    /// Firmware runtime services, MMIO, reserved: never touch.
    Reserved = 5,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MemoryRegion {
    pub start: u64,
    pub pages: u64,
    pub kind: MemoryKind,
    pub _pad: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// No linear framebuffer available.
    None = 0,
    /// Byte order R, G, B, X.
    Rgbx = 1,
    /// Byte order B, G, R, X.
    Bgrx = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Framebuffer {
    /// Physical base address.
    pub phys_base: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels (not bytes) per scanline.
    pub stride: u32,
    pub format: PixelFormat,
}

#[repr(C)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    pub region_count: u32,
    pub regions: [MemoryRegion; MAX_MEMORY_REGIONS],
    pub framebuffer: Framebuffer,
    /// Physical address of the ACPI 2.0+ RSDP, or 0.
    pub rsdp_phys: u64,
    /// Physical address where the kernel image (lowest PT_LOAD vaddr) was placed.
    pub kernel_phys_base: u64,
    /// Bytes of the contiguous kernel image allocation.
    pub kernel_size: u64,
    /// SHA-256 of the kernel ELF file as verified by the loader.
    pub kernel_sha256: [u8; 32],
    /// Exclusive upper bound of the HHDM the loader built (physical bytes mapped).
    pub hhdm_size: u64,
    /// TSC value read by the loader just before jumping to the kernel.
    pub loader_tsc: u64,
    /// Contents of `\lumen\cmdline` on the boot volume (ASCII, not NUL-terminated).
    pub cmdline: [u8; MAX_CMDLINE],
    pub cmdline_len: u32,
}

pub const MAX_CMDLINE: usize = 256;

impl BootInfo {
    pub fn cmdline(&self) -> &str {
        let n = (self.cmdline_len as usize).min(MAX_CMDLINE);
        core::str::from_utf8(&self.cmdline[..n]).unwrap_or("")
    }

    /// True if the whitespace-separated command line contains `flag`.
    pub fn has_flag(&self, flag: &str) -> bool {
        self.cmdline().split_ascii_whitespace().any(|w| w == flag)
    }
}

/// Syscall interface (Phase 1: `int 0x80`; rax = number, rdi/rsi/rdx = args, rax = result).
/// Phase 2 moves to `syscall`/`sysret` and capability handles.
pub mod syscall {
    pub const VECTOR: u8 = 0x80;
    /// exit(code) -> !
    pub const EXIT: u64 = 0;
    /// debug_print(ptr, len) -> bytes written or error
    pub const DEBUG_PRINT: u64 = 1;
    /// yield() -> 0
    pub const YIELD: u64 = 2;

    pub const E_INVAL: u64 = u64::MAX; // -1
    pub const E_FAULT: u64 = u64::MAX - 13; // -14 (pointer not in user space / unmapped)
    pub const E_NOSYS: u64 = u64::MAX - 37; // -38
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_stable() {
        // The loader and kernel are built separately; a size change must bump BOOT_PROTOCOL_VERSION.
        assert_eq!(size_of::<MemoryRegion>(), 24);
        assert_eq!(size_of::<Framebuffer>(), 24);
        assert_eq!(BOOT_PROTOCOL_VERSION, 1);
    }

    #[test]
    fn cmdline_flags() {
        // SAFETY: BootInfo is plain old data; all-zero is a valid value.
        let mut bi: BootInfo = unsafe { core::mem::zeroed() };
        let s = b"  test  verbose\n";
        bi.cmdline[..s.len()].copy_from_slice(s);
        bi.cmdline_len = s.len() as u32;
        assert!(bi.has_flag("test") && bi.has_flag("verbose"));
        assert!(!bi.has_flag("tes"));
        bi.cmdline_len = 9999; // clamped, not out of bounds
        assert!(bi.has_flag("test"));
    }
}
