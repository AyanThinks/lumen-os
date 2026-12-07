//! lumen-boot: the Lumen UEFI loader.
//!
//! 1. Chooses an A/B slot from `\lumen\boot.cfg` (`active`, `pending`, `tries`): a pending
//!    slot gets 3 counted attempts, then the loader rolls back to `active` (ADR-012).
//! 2. Verifies the slot's manifest signature (Ed25519, public key pinned into this loader at
//!    build time as `LUMEN_PUBKEY`), then the SHA-256 of `kernel.elf` and `initfs` against it.
//! 3. Loads PT_LOAD segments into one contiguous physical allocation.
//! 4. Builds page tables: identity map + higher-half direct map (2 MiB pages)
//!    and the kernel image at `KERNEL_VIRT_BASE` (4 KiB pages).
//! 5. Records the GOP framebuffer and ACPI RSDP, exits boot services, converts
//!    the memory map into `BootInfo`, switches CR3 and jumps to the kernel.
#![no_std]
#![no_main]
#![deny(clippy::undocumented_unsafe_blocks, unsafe_op_in_unsafe_fn)]

extern crate alloc;

mod serial;

use lumen_elf as elf;

use core::arch::asm;
use core::ptr;

use lumen_abi::{
    BOOT_MAGIC, BOOT_PROTOCOL_VERSION, BOOT_STACK_SIZE, BootInfo, Framebuffer, HHDM_BASE, KERNEL_VIRT_BASE,
    MAX_MEMORY_REGIONS, MemoryKind, MemoryRegion, PixelFormat,
};
use sha2::{Digest, Sha256};
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::MemoryMap;
use uefi::prelude::*;
use uefi::proto::console::gop::{self, GraphicsOutput};
use uefi::table::cfg::ConfigTableEntry;

/// Memory we hand to the kernel and that must survive (kernel image, stack, BootInfo, page tables).
const KERNEL_MEMORY: MemoryType = MemoryType::custom(0x8000_0001);
const PAGE: u64 = 4096;
const GIB: u64 = 1 << 30;

/// Ed25519 public key (hex) that signs slot manifests, pinned at build time.
const PINNED_PUBKEY: &str = env!("LUMEN_PUBKEY");
const MAX_TRIES: u32 = 3;

/// `\lumen\boot.cfg`: fixed 512 bytes of `key=value` lines, rewritten in place.
struct BootCfg {
    active: u8,
    pending: Option<u8>,
    tries: u32,
}

impl BootCfg {
    fn parse(b: &[u8]) -> BootCfg {
        let mut c = BootCfg { active: b'a', pending: None, tries: 0 };
        let text = core::str::from_utf8(&b[..b.iter().position(|&x| x == 0).unwrap_or(b.len())]).unwrap_or("");
        for l in text.lines() {
            match l.trim().split_once('=') {
                Some(("active", v)) if v == "a" || v == "b" => c.active = v.as_bytes()[0],
                Some(("pending", v)) if v == "a" || v == "b" => c.pending = Some(v.as_bytes()[0]),
                Some(("tries", v)) => c.tries = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        c
    }
    fn render(&self) -> [u8; 512] {
        let mut out = [b' '; 512];
        let mut w = alloc::string::String::new();
        let p = self.pending.map_or("none", |p| if p == b'a' { "a" } else { "b" });
        let _ = core::fmt::write(
            &mut w,
            format_args!("active={}\npending={}\ntries={}\n", self.active as char, p, self.tries),
        );
        out[..w.len()].copy_from_slice(w.as_bytes());
        out[511] = b'\n';
        out
    }
}

/// A verified slot manifest: (kernel sha256, kernel size, initfs sha256, initfs size, version).
struct Slot {
    kernel: ([u8; 32], usize),
    initfs: ([u8; 32], usize),
    version: u32,
}

fn verify_slot(fs: &mut uefi::fs::FileSystem, slot: u8) -> Result<Slot, &'static str> {
    let name = |f: &str| alloc::format!("\\lumen\\slot-{}\\{}", slot as char, f);
    let path = |f: &str| uefi::CString16::try_from(name(f).as_str()).map_err(|_| "path");
    let m = fs.read(path("manifest")?.as_ref()).map_err(|_| "cannot read slot manifest")?;
    let sig = fs.read(path("manifest.sig")?.as_ref()).map_err(|_| "cannot read slot signature")?;
    let text = &m[..m.iter().position(|&b| b == 0).unwrap_or(m.len())];
    let key = ed25519_compact::PublicKey::from_slice(&parse_hex32(PINNED_PUBKEY)).map_err(|_| "bad pinned key")?;
    let sig =
        ed25519_compact::Signature::from_slice(sig.get(..64).ok_or("short signature")?).map_err(|_| "bad signature")?;
    key.verify(text, &sig).map_err(|_| "slot manifest signature does not verify")?;
    let text = core::str::from_utf8(text).map_err(|_| "manifest not UTF-8")?;
    if text.lines().next() != Some("lumen-slot1") {
        return Err("not a lumen-slot1 manifest");
    }
    let file = |k: &str| -> Result<([u8; 32], usize), &'static str> {
        let v = text.lines().find_map(|l| l.strip_prefix(k)).ok_or("manifest field missing")?;
        let (h, n) = v.split_once(' ').ok_or("manifest field")?;
        if h.len() != 64 {
            return Err("manifest hash");
        }
        Ok((parse_hex32(h), n.trim().parse().map_err(|_| "manifest size")?))
    };
    let version = text.lines().find_map(|l| l.strip_prefix("version=")).and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok(Slot { kernel: file("kernel=")?, initfs: file("initfs=")?, version })
}

macro_rules! log {
    ($($t:tt)*) => { serial::_print(format_args!("lumen-boot: {}\n", format_args!($($t)*))) };
}

fn die(msg: &str) -> ! {
    log!("FATAL: {}", msg);
    loop {
        // SAFETY: halting the CPU forever is always sound.
        unsafe { asm!("cli; hlt") };
    }
}

fn alloc_pages(count: u64) -> u64 {
    let p = boot::allocate_pages(AllocateType::AnyPages, KERNEL_MEMORY, count as usize)
        .unwrap_or_else(|_| die("out of memory"));
    let addr = p.as_ptr() as u64;
    // SAFETY: freshly allocated, identity-mapped by firmware, `count` pages long.
    unsafe { ptr::write_bytes(addr as *mut u8, 0, (count * PAGE) as usize) };
    addr
}

fn hex16(d: &[u8; 32]) -> alloc::string::String {
    d[..8].iter().map(|b| alloc::format!("{b:02x}")).collect()
}

fn parse_hex32(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    if b.len() != 64 {
        die("pinned digest is not 64 hex chars");
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = (b[2 * i] as char).to_digit(16).unwrap_or_else(|| die("bad hex"));
        let lo = (b[2 * i + 1] as char).to_digit(16).unwrap_or_else(|| die("bad hex"));
        out[i] = (hi * 16 + lo) as u8;
    }
    out
}

/// Page-table builder working on identity-mapped physical frames (valid while in UEFI).
struct Tables {
    pml4: u64,
}

const P: u64 = 1; // present
const W: u64 = 1 << 1; // writable
const HUGE: u64 = 1 << 7; // 2 MiB page in a PD entry
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

impl Tables {
    fn entry(table: u64, idx: u64) -> *mut u64 {
        (table + idx * 8) as *mut u64
    }

    /// Returns the next-level table for `table[idx]`, allocating it if absent.
    fn next(table: u64, idx: u64) -> u64 {
        let e = Self::entry(table, idx);
        // SAFETY: `table` is a page-table frame we allocated (identity mapped); idx < 512.
        unsafe {
            if *e & P == 0 {
                *e = alloc_pages(1) | P | W;
            }
            *e & ADDR_MASK
        }
    }

    fn map_4k(&self, virt: u64, phys: u64) {
        let pdpt = Self::next(self.pml4, (virt >> 39) & 511);
        let pd = Self::next(pdpt, (virt >> 30) & 511);
        let pt = Self::next(pd, (virt >> 21) & 511);
        // SAFETY: pt is a valid table frame.
        unsafe { *Self::entry(pt, (virt >> 12) & 511) = phys | P | W };
    }
}

#[entry]
fn main() -> Status {
    serial::init();
    log!("starting (protocol v{})", BOOT_PROTOCOL_VERSION);

    // ── 1. Choose a slot (A/B with counted trials) and verify it ─────────────
    let fs = boot::get_image_file_system(boot::image_handle()).unwrap_or_else(|_| die("no boot filesystem"));
    let mut fs = uefi::fs::FileSystem::new(fs);
    let mut cfg = fs.read(cstr16!("\\lumen\\boot.cfg")).map(|b| BootCfg::parse(&b)).unwrap_or(BootCfg {
        active: b'a',
        pending: None,
        tries: 0,
    });
    let mut slot = cfg.active;
    if let Some(p) = cfg.pending {
        if cfg.tries < MAX_TRIES {
            cfg.tries += 1;
            slot = p;
            log!("trying pending slot {} (attempt {} of {})", p as char, cfg.tries, MAX_TRIES);
        } else {
            log!("slot {} failed {} boot attempts: rolling back to slot {}", p as char, MAX_TRIES, cfg.active as char);
            cfg.pending = None;
            cfg.tries = 0;
        }
        // The attempt is recorded before the slot runs, so hangs and crashes count too.
        if fs.write(cstr16!("\\lumen\\boot.cfg"), cfg.render()).is_err() {
            log!("warning: boot.cfg is read-only; attempts are not being counted");
        }
    }
    let manifest = match verify_slot(&mut fs, slot) {
        Ok(m) => m,
        Err(e) if cfg.pending == Some(slot) => {
            log!("slot {} rejected ({}): falling back to slot {}", slot as char, e, cfg.active as char);
            cfg.pending = None;
            cfg.tries = 0;
            let _ = fs.write(cstr16!("\\lumen\\boot.cfg"), cfg.render());
            slot = cfg.active;
            verify_slot(&mut fs, slot).unwrap_or_else(|e| {
                log!("{}", e);
                die("slot manifest rejected: refusing to boot")
            })
        }
        Err(e) => {
            log!("{}", e);
            die("slot manifest rejected: refusing to boot")
        }
    };
    log!("slot {} (version {}): manifest signature verified", slot as char, manifest.version);
    let slot_path = |f: &str| {
        uefi::CString16::try_from(alloc::format!("\\lumen\\slot-{}\\{}", slot as char, f).as_str())
            .unwrap_or_else(|_| die("path"))
    };
    let mut kernel = fs.read(slot_path("kernel.elf").as_ref()).unwrap_or_else(|_| die("cannot read kernel.elf"));
    kernel.truncate(manifest.kernel.1);
    let digest: [u8; 32] = Sha256::digest(&kernel).into();
    if kernel.len() != manifest.kernel.1 || digest != manifest.kernel.0 {
        die("kernel SHA-256 mismatch: refusing to boot");
    }
    log!("kernel verified (sha256 {}..., {} bytes)", hex16(&digest), kernel.len());

    // ── 2. Load ELF segments ────────────────────────────────────────────────
    let image = elf::parse(&kernel).unwrap_or_else(|e| die(e));
    let lo = image.min_vaddr & !(PAGE - 1);
    let hi = (image.max_vaddr + PAGE - 1) & !(PAGE - 1);
    if lo < KERNEL_VIRT_BASE {
        die("kernel not linked in the higher half");
    }
    let pages = (hi - lo) / PAGE;
    let kphys = alloc_pages(pages);
    for seg in image.segments() {
        let dst = kphys + (seg.vaddr - lo);
        let src = image.bytes(&seg);
        // SAFETY: dst..dst+filesz lies inside the allocation (checked by elf::parse bounds); bss already zeroed.
        unsafe { ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len()) };
    }
    log!("kernel loaded at phys {:#x} ({} pages), entry {:#x}", kphys, pages, image.entry);

    // ── 2b. Initial filesystem (verified like the kernel) ───────────────────
    let mut initfs = fs.read(slot_path("initfs").as_ref()).unwrap_or_else(|_| die("cannot read initfs"));
    initfs.truncate(manifest.initfs.1);
    let initfs_digest: [u8; 32] = Sha256::digest(&initfs).into();
    if initfs.len() != manifest.initfs.1 || initfs_digest != manifest.initfs.0 {
        die("initfs SHA-256 mismatch: refusing to boot");
    }
    let initfs_pages = (initfs.len() as u64).div_ceil(PAGE).max(1);
    let initfs_phys = alloc_pages(initfs_pages);
    // SAFETY: freshly allocated region of initfs_pages pages, identity mapped.
    unsafe { ptr::copy_nonoverlapping(initfs.as_ptr(), initfs_phys as *mut u8, initfs.len()) };
    log!("initfs verified (sha256 {}..., {} bytes)", hex16(&initfs_digest), initfs.len());

    // ── 3. Framebuffer + ACPI ───────────────────────────────────────────────
    let framebuffer = boot::get_handle_for_protocol::<GraphicsOutput>()
        .ok()
        .and_then(|h| boot::open_protocol_exclusive::<GraphicsOutput>(h).ok())
        .map(|mut g| {
            let info = g.current_mode_info();
            let (w, h) = info.resolution();
            let format = match info.pixel_format() {
                gop::PixelFormat::Rgb => PixelFormat::Rgbx,
                gop::PixelFormat::Bgr => PixelFormat::Bgrx,
                _ => PixelFormat::None,
            };
            let phys_base = if format == PixelFormat::None { 0 } else { g.frame_buffer().as_mut_ptr() as u64 };
            Framebuffer { phys_base, width: w as u32, height: h as u32, stride: info.stride() as u32, format }
        })
        .unwrap_or(Framebuffer { phys_base: 0, width: 0, height: 0, stride: 0, format: PixelFormat::None });
    log!(
        "framebuffer {}x{} stride {} {:?} at {:#x}",
        framebuffer.width,
        framebuffer.height,
        framebuffer.stride,
        framebuffer.format,
        framebuffer.phys_base
    );

    let rsdp_phys = uefi::system::with_config_table(|t| {
        t.iter().find(|e| e.guid == ConfigTableEntry::ACPI2_GUID).map(|e| e.address as u64).unwrap_or(0)
    });

    // ── 4. Page tables ──────────────────────────────────────────────────────
    let mut top = 4 * GIB; // always cover the 32-bit MMIO hole (framebuffer, LAPIC, IOAPIC)
    if let Ok(mm) = boot::memory_map(MemoryType::LOADER_DATA) {
        for d in mm.entries() {
            top = top.max(d.phys_start + d.page_count * PAGE);
        }
    }
    top = top.next_multiple_of(GIB).min(512 * GIB);
    if framebuffer.phys_base >= top {
        die("framebuffer above direct-map range");
    }
    let tables = Tables { pml4: alloc_pages(1) };
    // One PDPT shared by the identity map (PML4[0]) and the HHDM (PML4[256]): same physical range.
    let pdpt = alloc_pages(1);
    for gib in 0..top / GIB {
        let pd = alloc_pages(1);
        for i in 0..512u64 {
            // SAFETY: pd is a fresh table frame.
            unsafe { *Tables::entry(pd, i) = (gib * GIB + i * (2 << 20)) | P | W | HUGE };
        }
        // SAFETY: pdpt is a fresh table frame.
        unsafe { *Tables::entry(pdpt, gib) = pd | P | W };
    }
    // SAFETY: pml4 is a fresh table frame.
    unsafe {
        *Tables::entry(tables.pml4, 0) = pdpt | P | W;
        *Tables::entry(tables.pml4, (HHDM_BASE >> 39) & 511) = pdpt | P | W;
    }
    for i in 0..pages {
        tables.map_4k(lo + i * PAGE, kphys + i * PAGE);
    }
    log!("page tables: identity + HHDM {} GiB, kernel {} pages", top / GIB, pages);

    // ── 5. Stack and BootInfo (allocated before exit; filled after) ─────────
    let stack = alloc_pages(BOOT_STACK_SIZE / PAGE);
    let bi_pages = (size_of::<BootInfo>() as u64).div_ceil(PAGE);
    let bi_phys = alloc_pages(bi_pages);
    let bi = bi_phys as *mut BootInfo;
    // SAFETY: bi points to zeroed, suitably aligned (page) memory large enough for BootInfo.
    unsafe {
        (*bi).magic = BOOT_MAGIC;
        (*bi).version = BOOT_PROTOCOL_VERSION;
        (*bi).framebuffer = framebuffer;
        (*bi).rsdp_phys = rsdp_phys;
        (*bi).kernel_phys_base = kphys;
        (*bi).kernel_size = pages * PAGE;
        (*bi).kernel_sha256 = digest;
        (*bi).hhdm_size = top;
        (*bi).initfs_phys = initfs_phys;
        (*bi).initfs_size = initfs.len() as u64;
        (*bi).initfs_sha256 = initfs_digest;
    }
    drop(initfs);
    {
        let mut cmd = fs.read(cstr16!("\\lumen\\cmdline")).unwrap_or_default();
        while cmd.last().is_some_and(|c| c.is_ascii_whitespace()) {
            cmd.pop();
        }
        // SAFETY: bi points to our zeroed, exclusively owned BootInfo allocation.
        let info = unsafe { &mut *bi };
        let n = cmd.len().min(lumen_abi::MAX_CMDLINE);
        info.cmdline[..n].copy_from_slice(&cmd[..n]);
        info.cmdline_len = n as u32;
        log!("cmdline: \"{}\"", info.cmdline().trim());
        let tag = [b' ', b's', b'l', b'o', b't', b'=', slot];
        let start = if n == 0 { 1 } else { 0 };
        let tag = &tag[start..];
        if n + tag.len() <= lumen_abi::MAX_CMDLINE {
            info.cmdline[n..n + tag.len()].copy_from_slice(tag);
            info.cmdline_len = (n + tag.len()) as u32;
        }
    }
    let entry = image.entry;
    drop(kernel);
    log!("exiting boot services");

    // ── 6. Exit boot services, convert memory map, jump ─────────────────────
    // SAFETY: no boot-services objects (protocols, allocations we still use via UEFI) are alive past here.
    let mm = unsafe { boot::exit_boot_services(None) };
    let mut n = 0usize;
    for d in mm.entries() {
        if n == MAX_MEMORY_REGIONS {
            break;
        }
        let kind = match d.ty {
            MemoryType::CONVENTIONAL | MemoryType::LOADER_CODE | MemoryType::LOADER_DATA => MemoryKind::Usable,
            MemoryType::BOOT_SERVICES_CODE | MemoryType::BOOT_SERVICES_DATA => MemoryKind::BootServices,
            MemoryType::ACPI_RECLAIM => MemoryKind::AcpiReclaim,
            t if t == KERNEL_MEMORY => MemoryKind::KernelAndBoot,
            _ => MemoryKind::Reserved,
        };
        // SAFETY: bi is valid; n < MAX_MEMORY_REGIONS.
        unsafe { (*bi).regions[n] = MemoryRegion { start: d.phys_start, pages: d.page_count, kind, _pad: 0 } };
        n += 1;
    }
    let tsc = rdtsc();
    // SAFETY: as above.
    unsafe {
        (*bi).region_count = n as u32;
        (*bi).loader_tsc = tsc;
    }
    // The map buffer is LOADER_DATA, which we just reported as usable; never touch it again.
    core::mem::forget(mm);
    serial::_print(format_args!("lumen-boot: jumping to kernel\n"));

    let stack_top = HHDM_BASE + stack + BOOT_STACK_SIZE - 8; // SysV: rsp+8 16-aligned at entry
    // SAFETY: the new tables identity-map this code, map the kernel at its link address and the
    // stack/BootInfo via the HHDM. Interrupts are disabled; the kernel installs its own GDT/IDT.
    unsafe {
        asm!(
            "cli",
            "mov cr3, {pml4}",
            "mov rsp, {stack}",
            "xor ebp, ebp",
            "push 0",          // fake return address
            "jmp {entry}",
            pml4 = in(reg) tables.pml4,
            stack = in(reg) stack_top + 8,
            entry = in(reg) entry,
            in("rdi") HHDM_BASE + bi_phys,
            options(noreturn)
        );
    }
}

fn rdtsc() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: rdtsc has no side effects.
    unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}
