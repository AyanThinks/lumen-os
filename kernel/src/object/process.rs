//! Processes: an address space, a handle table, and (Phase 2) one thread.

use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use lumen_abi::syscall::*;
use lumen_elf::{PF_W, PF_X};

use super::vmo::Vmo;
use super::{Handle, KObj, WaitQueue};
use crate::arch::paging::{self, NO_EXEC, USER, WRITABLE};
use crate::mm::frame::PAGE;
use crate::sched;
use crate::sync::IrqLock;

pub const USER_STACK_TOP: u64 = 0x0000_7FFF_FFFF_0000;
pub const USER_STACK_SIZE: u64 = 256 * 1024;
pub const MMAP_BASE: u64 = 0x0000_0010_0000_0000;
pub const MMAP_END: u64 = 0x0000_7000_0000_0000;
pub const IMAGE_END: u64 = 0x0000_0001_0000_0000;
pub const MAX_HANDLES: usize = 1024;

pub struct Mapping {
    pub base: u64,
    pub pages: u64,
    pub vmo: Arc<Vmo>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProcState {
    Running,
    Exited(i64),
}

pub struct ProcInner {
    pub handles: Vec<Option<Handle>>,
    pub mappings: Vec<Mapping>,
    mmap_next: u64,
    pub state: ProcState,
    pub threads_alive: u32,
    torn_down: bool,
}

pub struct Process {
    pub pid: u32,
    pub name: String,
    pub cr3: u64,
    /// Linux personality (syscalls go to `syscall::linux`).
    pub linux: AtomicBool,
    /// Linux program break (start, current), page-granular backing.
    pub brk_start: AtomicU64,
    pub brk: AtomicU64,
    pub inner: IrqLock<ProcInner>,
    pub waiters: WaitQueue,
}

static NEXT_PID: AtomicU32 = AtomicU32::new(1);
static REGISTRY: IrqLock<Vec<Weak<Process>>> = IrqLock::new(Vec::new());

pub fn all() -> Vec<Arc<Process>> {
    let mut r = REGISTRY.lock();
    r.retain(|w| w.strong_count() > 0);
    r.iter().filter_map(Weak::upgrade).collect()
}

impl Process {
    fn new(name: &str) -> Arc<Process> {
        let p = Arc::new(Process {
            pid: NEXT_PID.fetch_add(1, Ordering::Relaxed),
            name: name.into(),
            cr3: paging::new_address_space(),
            linux: AtomicBool::new(false),
            brk_start: AtomicU64::new(0),
            brk: AtomicU64::new(0),
            inner: IrqLock::new(ProcInner {
                handles: Vec::new(),
                mappings: Vec::new(),
                mmap_next: MMAP_BASE,
                state: ProcState::Running,
                threads_alive: 0,
                torn_down: false,
            }),
            waiters: WaitQueue::new(),
        });
        REGISTRY.lock().push(Arc::downgrade(&p));
        p
    }

    pub fn signals(&self) -> u32 {
        if matches!(self.inner.lock().state, ProcState::Exited(_)) { SIG_TERMINATED } else { 0 }
    }

    // ── handles ──

    pub fn add_handle(&self, h: Handle) -> Result<u32, u64> {
        let mut i = self.inner.lock();
        if let Some(pos) = i.handles.iter().position(Option::is_none) {
            i.handles[pos] = Some(h);
            return Ok(pos as u32 + 1);
        }
        if i.handles.len() >= MAX_HANDLES {
            return Err(E_NO_MEMORY);
        }
        i.handles.push(Some(h));
        Ok(i.handles.len() as u32)
    }

    pub fn get(&self, h: u32) -> Result<Handle, u64> {
        let i = self.inner.lock();
        i.handles.get((h as usize).wrapping_sub(1)).and_then(Clone::clone).ok_or(E_BAD_HANDLE)
    }

    pub fn take(&self, h: u32) -> Result<Handle, u64> {
        let mut i = self.inner.lock();
        i.handles.get_mut((h as usize).wrapping_sub(1)).and_then(Option::take).ok_or(E_BAD_HANDLE)
    }

    pub fn handle_count(&self) -> u32 {
        self.inner.lock().handles.iter().filter(|h| h.is_some()).count() as u32
    }

    // ── memory ──

    /// Map `vmo` (all of it). `fixed`: exactly at `addr`; otherwise the next free mmap address.
    pub fn map(&self, vmo: Arc<Vmo>, addr: Option<u64>, write: bool, exec: bool) -> Result<u64, u64> {
        if write && exec {
            return Err(E_ACCESS_DENIED); // W^X for every user mapping
        }
        if write && !vmo.writable() {
            return Err(E_ACCESS_DENIED);
        }
        let pages = vmo.pages();
        let len = pages * PAGE;
        let mut i = self.inner.lock();
        let base = match addr {
            Some(a) => {
                if a & 0xFFF != 0 || a.checked_add(len).is_none_or(|e| e > USER_STACK_TOP - USER_STACK_SIZE) {
                    return Err(E_INVAL);
                }
                if i.mappings.iter().any(|m| a < m.base + m.pages * PAGE && m.base < a + len) {
                    return Err(E_INVAL);
                }
                a
            }
            None => {
                let a = i.mmap_next;
                if a + len > MMAP_END {
                    return Err(E_NO_MEMORY);
                }
                i.mmap_next = a + len + PAGE; // leave an unmapped guard page between mappings
                a
            }
        };
        let flags = USER | if write { WRITABLE } else { 0 } | if exec { 0 } else { NO_EXEC } | vmo.cache_bits();
        for p in 0..pages {
            paging::map_page(self.cr3, base + p * PAGE, vmo.page_phys(p), flags);
        }
        i.mappings.push(Mapping { base, pages, vmo });
        Ok(base)
    }

    pub fn unmap(&self, base: u64) -> Result<(), u64> {
        let m = {
            let mut i = self.inner.lock();
            let pos = i.mappings.iter().position(|m| m.base == base).ok_or(E_NOT_FOUND)?;
            i.mappings.remove(pos)
        };
        for p in 0..m.pages {
            paging::unmap_page(self.cr3, m.base + p * PAGE);
        }
        drop(m); // may free the VMO's pages
        Ok(())
    }

    /// Change page permissions of `[addr, addr+len)` inside existing mappings (W^X enforced).
    pub fn protect(&self, addr: u64, len: u64, write: bool, exec: bool) -> Result<(), u64> {
        if write && exec {
            return Err(E_ACCESS_DENIED);
        }
        if addr & 0xFFF != 0 {
            return Err(E_INVAL);
        }
        let i = self.inner.lock();
        let end = addr.checked_add(len.next_multiple_of(PAGE)).ok_or(E_INVAL)?;
        let mut a = addr;
        while a < end {
            let m = i.mappings.iter().find(|m| a >= m.base && a < m.base + m.pages * PAGE).ok_or(E_NOT_FOUND)?;
            if write && !m.vmo.writable() {
                return Err(E_ACCESS_DENIED);
            }
            let pg = (a - m.base) / PAGE;
            let flags = USER | if write { WRITABLE } else { 0 } | if exec { 0 } else { NO_EXEC } | m.vmo.cache_bits();
            paging::map_page(self.cr3, a, m.vmo.page_phys(pg), flags);
            a += PAGE;
        }
        Ok(())
    }

    pub fn mem_pages(&self) -> u64 {
        self.inner.lock().mappings.iter().map(|m| m.vmo.owned_pages()).sum()
    }

    // ── lifecycle ──

    /// Record that a thread finished; the last one turns the process into a zombie.
    pub fn thread_exited(&self, code: i64) {
        let last = {
            let mut i = self.inner.lock();
            i.threads_alive = i.threads_alive.saturating_sub(1);
            if i.threads_alive == 0 && i.state == ProcState::Running {
                i.state = ProcState::Exited(code);
                true
            } else {
                false
            }
        };
        if last {
            self.waiters.wake_all();
        }
    }

    pub fn thread_started(&self) {
        self.inner.lock().threads_alive += 1;
    }

    /// Release everything the process holds. Called by the scheduler's reaper once no thread of
    /// the process can run and its address space is not active.
    pub fn teardown(&self) {
        let (handles, mappings) = {
            let mut i = self.inner.lock();
            if i.torn_down {
                return;
            }
            i.torn_down = true;
            (core::mem::take(&mut i.handles), core::mem::take(&mut i.mappings))
        };
        drop(handles); // closes channels (peers see PEER_CLOSED), IRQs, child process refs
        for m in &mappings {
            for p in 0..m.pages {
                paging::unmap_page(self.cr3, m.base + p * PAGE);
            }
        }
        drop(mappings);
        paging::free_address_space(self.cr3);
    }

    pub fn info(&self) -> ProcInfo {
        let (state, code) = match self.inner.lock().state {
            ProcState::Running => (PROC_RUNNING, 0),
            ProcState::Exited(c) => (PROC_EXITED, c),
        };
        let mut name = [0u8; 24];
        let n = self.name.len().min(23);
        name[..n].copy_from_slice(&self.name.as_bytes()[..n]);
        ProcInfo {
            pid: self.pid,
            state,
            exit_code: code,
            mem_pages: self.mem_pages(),
            handles: self.handle_count(),
            _pad: 0,
            name,
        }
    }
}

/// Create a process from a static ELF image, give it `handles` (as handles 1..=n), start its
/// thread with rdi = `arg`, rsi = n.
fn load_segments(p: &Arc<Process>, img: &lumen_elf::Image<'_>) -> Result<(), u64> {
    for seg in img.segments() {
        let w = seg.flags & PF_W != 0;
        let x = seg.flags & PF_X != 0;
        if w && x {
            return Err(E_ACCESS_DENIED);
        }
        let start = seg.vaddr & !(PAGE - 1);
        let end = (seg.vaddr + seg.memsz).next_multiple_of(PAGE);
        if end <= start {
            continue;
        }
        let vmo = Vmo::anon(end - start).ok_or(E_NO_MEMORY)?;
        vmo.write(seg.vaddr - start, img.bytes(&seg));
        p.map(Arc::new(vmo), Some(start), w, x)?;
    }
    Ok(())
}

pub fn spawn(name: &str, elf: &[u8], handles: Vec<Handle>, arg: u64) -> Result<Arc<Process>, u64> {
    let img = lumen_elf::parse(elf).map_err(|_| E_INVAL)?;
    if img.max_vaddr > IMAGE_END || img.min_vaddr < 0x10000 {
        return Err(E_INVAL);
    }
    let p = Process::new(name);
    let fail = |p: Arc<Process>, e: u64| {
        p.teardown();
        e
    };
    if let Err(e) = load_segments(&p, &img) {
        return Err(fail(p, e));
    }
    let Some(stack) = Vmo::anon(USER_STACK_SIZE) else { return Err(fail(p, E_NO_MEMORY)) };
    let n = handles.len() as u64;
    {
        let mut i = p.inner.lock();
        i.mappings.push(Mapping { base: USER_STACK_TOP - USER_STACK_SIZE, pages: stack.pages(), vmo: Arc::new(stack) });
        let m = i.mappings.last().unwrap();
        for pg in 0..m.pages {
            paging::map_page(p.cr3, m.base + pg * PAGE, m.vmo.page_phys(pg), USER | WRITABLE | NO_EXEC);
        }
        i.handles = handles.into_iter().map(Some).collect();
    }
    p.thread_started();
    if sched::spawn_user(p.clone(), img.entry, USER_STACK_TOP - 8, arg, n).is_none() {
        p.thread_exited(-1);
        return Err(fail(p, E_NO_MEMORY));
    }
    Ok(p)
}

/// Spawn a static Linux ELF: Linux initial stack (argc, argv, envp, auxv) and personality.
pub fn spawn_linux(elf: &[u8], handles: Vec<Handle>, argv: &[String]) -> Result<Arc<Process>, u64> {
    let img = lumen_elf::parse(elf).map_err(|_| E_INVAL)?;
    if img.max_vaddr > IMAGE_END || img.min_vaddr < 0x10000 {
        return Err(E_INVAL);
    }
    let rd = |o: usize, n: usize| -> u64 {
        let mut v = 0u64;
        for k in (0..n).rev() {
            v = v << 8 | *elf.get(o + k).unwrap_or(&0) as u64;
        }
        v
    };
    let (phoff, phnum) = (rd(0x20, 8), rd(0x38, 2));
    let name = argv.first().map(|a| a.rsplit('/').next().unwrap_or(a)).unwrap_or("linux");
    let p = Process::new(name);
    p.linux.store(true, Ordering::Relaxed);
    let fail = |p: Arc<Process>, e: u64| {
        p.teardown();
        e
    };
    if let Err(e) = load_segments(&p, &img) {
        return Err(fail(p, e));
    }
    let brk = img.max_vaddr.next_multiple_of(PAGE);
    p.brk_start.store(brk, Ordering::Relaxed);
    p.brk.store(brk, Ordering::Relaxed);
    // Build the stack image top-down inside the stack VMO.
    let Some(stack) = Vmo::anon(USER_STACK_SIZE) else { return Err(fail(p, E_NO_MEMORY)) };
    let base = USER_STACK_TOP - USER_STACK_SIZE;
    let mut sp = USER_STACK_TOP - 16;
    let put = |sp: &mut u64, bytes: &[u8]| -> u64 {
        *sp -= bytes.len() as u64;
        stack.write(*sp - base, bytes);
        *sp
    };
    let env = ["HOME=/home", "PATH=/bin", "TERM=lumen", "LANG=C.UTF-8"];
    let mut argp = Vec::new();
    for a in argv {
        let mut b = a.as_bytes().to_vec();
        b.push(0);
        argp.push(put(&mut sp, &b));
    }
    let mut envp = Vec::new();
    for e in env {
        let mut b = e.as_bytes().to_vec();
        b.push(0);
        envp.push(put(&mut sp, &b));
    }
    let mut rnd = [0u8; 16];
    crate::rng::fill(&mut rnd);
    let random = put(&mut sp, &rnd);
    let platform = put(&mut sp, b"x86_64\0");
    sp &= !15;
    let first_load = img.min_vaddr & !(PAGE - 1);
    let auxv: [(u64, u64); 13] = [
        (3, first_load + phoff), // AT_PHDR (program headers live in the first PT_LOAD)
        (4, 56),                 // AT_PHENT
        (5, phnum),              // AT_PHNUM
        (6, PAGE),               // AT_PAGESZ
        (9, img.entry),          // AT_ENTRY
        (11, 0),                 // AT_UID
        (12, 0),                 // AT_EUID
        (13, 0),                 // AT_GID
        (14, 0),                 // AT_EGID
        (23, 0),                 // AT_SECURE
        (25, random),            // AT_RANDOM
        (15, platform),          // AT_PLATFORM
        (0, 0),                  // AT_NULL
    ];
    let mut words: Vec<u64> = Vec::new();
    words.push(argv.len() as u64);
    words.extend(&argp);
    words.push(0);
    words.extend(&envp);
    words.push(0);
    for (k, v) in auxv {
        words.push(k);
        words.push(v);
    }
    if words.len() % 2 == 1 {
        sp -= 8; // keep rsp 16-byte aligned at _start
    }
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let rsp = put(&mut sp, &bytes);
    {
        let mut i = p.inner.lock();
        i.mappings.push(Mapping { base, pages: stack.pages(), vmo: Arc::new(stack) });
        let m = i.mappings.last().unwrap();
        for pg in 0..m.pages {
            paging::map_page(p.cr3, m.base + pg * PAGE, m.vmo.page_phys(pg), USER | WRITABLE | NO_EXEC);
        }
        i.handles = handles.into_iter().map(Some).collect();
    }
    p.thread_started();
    if sched::spawn_user(p.clone(), img.entry, rsp, 0, 0).is_none() {
        p.thread_exited(-1);
        return Err(fail(p, E_NO_MEMORY));
    }
    Ok(p)
}

impl KObj {
    pub fn as_process(&self) -> Result<&Arc<Process>, u64> {
        match self {
            KObj::Process(p) => Ok(p),
            _ => Err(E_WRONG_TYPE),
        }
    }
}
