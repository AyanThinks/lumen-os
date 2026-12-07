//! Lumen boot protocol and system-call ABI.
//!
//! Shared, dependency-free, `no_std`. Everything crossing a boundary is `#[repr(C)]` so the loader
//! (UEFI target), the kernel (bare metal) and user programs agree on layout.
#![no_std]

/// Version of [`BootInfo`]. Bumped on any layout change; the kernel refuses mismatches.
pub const BOOT_PROTOCOL_VERSION: u32 = 2;
/// Magic at the start of [`BootInfo`].
pub const BOOT_MAGIC: u64 = 0x4C55_4D45_4E42_4F54;

/// Virtual base of the direct map of all physical memory.
pub const HHDM_BASE: u64 = 0xFFFF_8000_0000_0000;
/// Virtual base the kernel ELF is linked at (top 2 GiB, `-C code-model=kernel`).
pub const KERNEL_VIRT_BASE: u64 = 0xFFFF_FFFF_8000_0000;
/// Size of the initial kernel stack the loader provides.
pub const BOOT_STACK_SIZE: u64 = 64 * 1024;
/// Max memory-map entries carried in [`BootInfo`].
pub const MAX_MEMORY_REGIONS: usize = 256;
pub const MAX_CMDLINE: usize = 256;

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryKind {
    Usable = 1,
    /// Firmware boot-services memory: reclaimable once the kernel runs.
    BootServices = 2,
    /// Kernel image, boot stack, page tables, BootInfo, initfs: in use.
    KernelAndBoot = 3,
    AcpiReclaim = 4,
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PixelFormat {
    #[default]
    None = 0,
    /// Byte order R, G, B, X.
    Rgbx = 1,
    /// Byte order B, G, R, X (0x00RRGGBB as a little-endian u32).
    Bgrx = 2,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Framebuffer {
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
    pub rsdp_phys: u64,
    pub kernel_phys_base: u64,
    pub kernel_size: u64,
    pub kernel_sha256: [u8; 32],
    pub hhdm_size: u64,
    pub loader_tsc: u64,
    pub cmdline: [u8; MAX_CMDLINE],
    pub cmdline_len: u32,
    /// Initial filesystem (USTAR archive), verified by the loader.
    pub initfs_phys: u64,
    pub initfs_size: u64,
    pub initfs_sha256: [u8; 32],
}

impl BootInfo {
    pub fn cmdline(&self) -> &str {
        let n = (self.cmdline_len as usize).min(MAX_CMDLINE);
        core::str::from_utf8(&self.cmdline[..n]).unwrap_or("")
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.cmdline().split_ascii_whitespace().any(|w| w == flag)
    }
}

/// System calls (Phase 2 ABI).
///
/// Invoked with the `syscall` instruction: `rax` = number, arguments in `rdi, rsi, rdx, r10, r8,
/// r9`, result in `rax`. Results `>= ERR_BASE` are errors (`-1 ..= -4095` as two's complement).
/// All handles are capabilities: a process can only touch kernel objects it holds a handle to.
pub mod syscall {
    pub const EXIT: u64 = 0;
    pub const DEBUG_PRINT: u64 = 1;
    pub const YIELD: u64 = 2;
    pub const CLOCK_MS: u64 = 3;
    pub const HANDLE_CLOSE: u64 = 4;
    pub const HANDLE_DUP: u64 = 5;
    pub const CHANNEL_CREATE: u64 = 6;
    pub const CHANNEL_WRITE: u64 = 7;
    pub const CHANNEL_READ: u64 = 8;
    pub const WAIT_MANY: u64 = 9;
    pub const VMO_CREATE: u64 = 10;
    pub const VMO_MAP: u64 = 11;
    pub const VMO_UNMAP: u64 = 12;
    pub const VMO_READ: u64 = 13;
    pub const VMO_WRITE: u64 = 14;
    pub const VMO_INFO: u64 = 15;
    pub const PROCESS_SPAWN: u64 = 16;
    pub const PROCESS_KILL: u64 = 17;
    pub const PROCESS_INFO: u64 = 18;
    pub const PORT_IN: u64 = 19;
    pub const PORT_OUT: u64 = 20;
    pub const IRQ_ACK: u64 = 21;
    pub const RESOURCE_IOPORT: u64 = 22;
    pub const RESOURCE_MMIO: u64 = 23;
    pub const RESOURCE_IRQ: u64 = 24;
    pub const RESOURCE_MSI: u64 = 25;
    pub const SYS_INFO: u64 = 26;
    pub const RESOURCE_FRAMEBUFFER: u64 = 27;
    pub const SYS_POWEROFF: u64 = 28;
    pub const PROCESS_LIST: u64 = 29;
    /// Test builds only: leave QEMU via isa-debug-exit (root handle required).
    pub const SYS_EXIT_QEMU: u64 = 30;
    /// Spawn a static x86_64 Linux ELF under the Linux personality (Phase 5 v0 shim).
    /// a0 = ELF VMO, a1 = handle ids ptr, a2 = count (handle 1 becomes stdout/stderr),
    /// a3 = argv ptr (NUL-separated strings), a4 = argv byte length.
    pub const PROCESS_SPAWN_LINUX: u64 = 31;
    /// Fill a user buffer (≤ 4096 bytes) from the kernel DRBG.
    pub const RANDOM: u64 = 32;

    // ── errors (returned as negated values) ──
    pub const ERR_BASE: u64 = u64::MAX - 4095;
    pub const E_INVAL: u64 = (-1i64) as u64;
    pub const E_BAD_HANDLE: u64 = (-2i64) as u64;
    pub const E_WRONG_TYPE: u64 = (-3i64) as u64;
    pub const E_ACCESS_DENIED: u64 = (-4i64) as u64;
    pub const E_NO_MEMORY: u64 = (-5i64) as u64;
    pub const E_SHOULD_WAIT: u64 = (-6i64) as u64;
    pub const E_PEER_CLOSED: u64 = (-7i64) as u64;
    pub const E_TIMED_OUT: u64 = (-8i64) as u64;
    pub const E_BUFFER_TOO_SMALL: u64 = (-9i64) as u64;
    pub const E_NOT_FOUND: u64 = (-10i64) as u64;
    pub const E_OUT_OF_RANGE: u64 = (-11i64) as u64;
    pub const E_NOT_SUPPORTED: u64 = (-12i64) as u64;
    pub const E_FAULT: u64 = (-14i64) as u64;
    pub const E_BAD_STATE: u64 = (-15i64) as u64;
    pub const E_NOSYS: u64 = (-38i64) as u64;

    pub fn is_err(v: u64) -> bool {
        v >= ERR_BASE
    }

    pub fn error_name(v: u64) -> &'static str {
        match v {
            E_INVAL => "invalid argument",
            E_BAD_HANDLE => "bad handle",
            E_WRONG_TYPE => "wrong object type",
            E_ACCESS_DENIED => "access denied",
            E_NO_MEMORY => "out of memory",
            E_SHOULD_WAIT => "would block",
            E_PEER_CLOSED => "peer closed",
            E_TIMED_OUT => "timed out",
            E_BUFFER_TOO_SMALL => "buffer too small",
            E_NOT_FOUND => "not found",
            E_OUT_OF_RANGE => "out of range",
            E_NOT_SUPPORTED => "not supported",
            E_FAULT => "bad address",
            E_BAD_STATE => "bad state",
            E_NOSYS => "no such syscall",
            _ => "error",
        }
    }

    // ── signals (WAIT_MANY) ──
    pub const SIG_READABLE: u32 = 1;
    pub const SIG_PEER_CLOSED: u32 = 2;
    pub const SIG_IRQ: u32 = 4;
    pub const SIG_TERMINATED: u32 = 8;

    // ── rights ──
    pub const R_READ: u32 = 1;
    pub const R_WRITE: u32 = 2;
    pub const R_TRANSFER: u32 = 4;
    pub const R_DUPLICATE: u32 = 8;
    pub const R_MAP: u32 = 16;
    pub const R_MANAGE: u32 = 32;
    pub const R_SAME: u32 = u32::MAX;

    // ── flags ──
    pub const VMO_CONTIGUOUS: u64 = 1;
    pub const MAP_WRITE: u64 = 1;
    pub const MAP_EXEC: u64 = 2;
    pub const MAP_FIXED: u64 = 4;
    pub const IRQ_ISA: u64 = 1;
    pub const IRQ_LEVEL: u64 = 2;
    pub const IRQ_ACTIVE_LOW: u64 = 4;

    pub const MAX_MSG_BYTES: usize = 64 * 1024;
    pub const MAX_MSG_HANDLES: usize = 16;
    /// Deadline meaning "wait forever".
    pub const FOREVER: u64 = u64::MAX;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct WaitItem {
        pub handle: u32,
        pub signals: u32,
        /// Out: signals currently asserted.
        pub observed: u32,
        pub _pad: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct VmoInfo {
        pub size: u64,
        /// Physical base for contiguous/physical VMOs (for DMA), else 0.
        pub phys: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct MsiInfo {
        pub address: u64,
        pub data: u32,
        pub vector: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct SysInfo {
        pub version: [u8; 16],
        pub uptime_ms: u64,
        pub mem_total_pages: u64,
        pub mem_free_pages: u64,
        pub framebuffer: super::Framebuffer,
        pub cpus: u32,
        pub cmdline_len: u32,
        pub cmdline: [u8; 128],
        pub processes: u32,
        pub threads: u32,
        pub context_switches: u64,
        pub syscalls: u64,
        pub irqs: u64,
        /// Wall-clock time at boot (Unix seconds, UTC, from the CMOS RTC; 0 if unavailable).
        pub boot_unix: u64,
    }

    pub const PROC_RUNNING: u32 = 0;
    pub const PROC_EXITED: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct ProcInfo {
        pub pid: u32,
        pub state: u32,
        pub exit_code: i64,
        pub mem_pages: u64,
        pub handles: u32,
        pub _pad: u32,
        pub name: [u8; 24],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_stable() {
        assert_eq!(size_of::<MemoryRegion>(), 24);
        assert_eq!(size_of::<Framebuffer>(), 24);
        assert_eq!(size_of::<syscall::WaitItem>(), 16);
        assert_eq!(size_of::<syscall::ProcInfo>(), 56);
        assert_eq!(BOOT_PROTOCOL_VERSION, 2);
    }

    #[test]
    fn error_encoding() {
        assert!(syscall::is_err(syscall::E_FAULT));
        assert!(syscall::is_err(syscall::E_NOSYS));
        assert!(!syscall::is_err(0x7FFF_FFFF_0000));
        assert_eq!(syscall::E_FAULT as i64, -14);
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
        bi.cmdline_len = 9999;
        assert!(bi.has_flag("test"));
    }
}
