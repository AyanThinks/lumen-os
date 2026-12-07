//! System-call dispatch (Phase 2 ABI, see `lumen_abi::syscall`).
//!
//! Syscalls run with interrupts disabled on a single CPU, so each one is atomic with respect to
//! every other thread. User pointers are validated (lower half, mapped USER, writable where
//! written) against the caller's own page tables and copied under SMAP's `stac`/`clac` window.
//! Blocking calls are restartable: they rewind `rip` over the `syscall` instruction and sleep.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use lumen_abi::syscall::*;

use crate::arch::idt::TrapFrame;
use crate::arch::paging::{self, USER, WRITABLE};
use crate::arch::{apic, cpu};
use crate::object::channel::{self, Message};
use crate::object::process::{self, Process};
use crate::object::vmo::Vmo;
use crate::object::{Handle, KObj, irq};
use crate::{kprintln, sched};

mod linux;

pub static COUNT: AtomicU64 = AtomicU64::new(0);
pub static BOOT_UNIX: AtomicU64 = AtomicU64::new(0);
const USER_LIMIT: u64 = 0x0000_8000_0000_0000;

// ── user memory access ──────────────────────────────────────────────────────

fn validate(cr3: u64, ptr: u64, len: u64, write: bool) -> Result<(), u64> {
    if len == 0 {
        return Ok(());
    }
    let end = ptr.checked_add(len).ok_or(E_FAULT)?;
    if end > USER_LIMIT {
        return Err(E_FAULT);
    }
    let mut page = ptr & !0xFFF;
    while page < end {
        match paging::translate(cr3, page) {
            Some((_, f)) if f & USER != 0 && (!write || f & WRITABLE != 0) => {}
            _ => return Err(E_FAULT),
        }
        page += 0x1000;
    }
    Ok(())
}

pub fn read_user(cr3: u64, ptr: u64, len: usize) -> Result<Vec<u8>, u64> {
    validate(cr3, ptr, len as u64, false)?;
    let mut v = vec![0u8; len];
    cpu::with_user_access(|| {
        // SAFETY: range validated as mapped user memory of the current address space.
        unsafe { core::ptr::copy_nonoverlapping(ptr as *const u8, v.as_mut_ptr(), len) }
    });
    Ok(v)
}

pub fn write_user(cr3: u64, ptr: u64, data: &[u8]) -> Result<(), u64> {
    validate(cr3, ptr, data.len() as u64, true)?;
    cpu::with_user_access(|| {
        // SAFETY: range validated as writable user memory of the current address space.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len()) }
    });
    Ok(())
}

fn read_struct<T: Copy>(cr3: u64, ptr: u64) -> Result<T, u64> {
    let b = read_user(cr3, ptr, size_of::<T>())?;
    // SAFETY: T is a plain-old-data ABI struct; any bit pattern is valid.
    Ok(unsafe { core::ptr::read_unaligned(b.as_ptr() as *const T) })
}

fn write_struct<T: Copy>(cr3: u64, ptr: u64, v: &T) -> Result<(), u64> {
    // SAFETY: viewing a POD struct as bytes.
    let b = unsafe { core::slice::from_raw_parts(v as *const T as *const u8, size_of::<T>()) };
    write_user(cr3, ptr, b)
}

fn read_str(cr3: u64, ptr: u64, len: u64) -> Result<alloc::string::String, u64> {
    if len > 256 {
        return Err(E_INVAL);
    }
    let b = read_user(cr3, ptr, len as usize)?;
    alloc::string::String::from_utf8(b).map_err(|_| E_INVAL)
}

// ── handle helpers ──────────────────────────────────────────────────────────

fn need(h: &Handle, rights: u32) -> Result<(), u64> {
    if h.rights & rights == rights { Ok(()) } else { Err(E_ACCESS_DENIED) }
}

fn root(p: &Process, h: u32) -> Result<(), u64> {
    match p.get(h)?.obj {
        KObj::Root => Ok(()),
        _ => Err(E_ACCESS_DENIED),
    }
}

fn vmo_of(p: &Process, h: u32, rights: u32) -> Result<Arc<Vmo>, u64> {
    let h = p.get(h)?;
    need(&h, rights)?;
    match h.obj {
        KObj::Vmo(v) => Ok(v),
        _ => Err(E_WRONG_TYPE),
    }
}

fn endpoint_of(p: &Process, h: u32, rights: u32) -> Result<Arc<channel::Endpoint>, u64> {
    let h = p.get(h)?;
    need(&h, rights)?;
    match h.obj {
        KObj::Channel(e) => Ok(e),
        _ => Err(E_WRONG_TYPE),
    }
}

/// Physical memory the user may not map through RESOURCE_MMIO (RAM and kernel memory).
static RAM: crate::sync::IrqLock<Vec<(u64, u64)>> = crate::sync::IrqLock::new(Vec::new());

pub fn set_ram_ranges(r: Vec<(u64, u64)>) {
    *RAM.lock() = r;
}

static FB: crate::sync::IrqLock<Option<lumen_abi::Framebuffer>> = crate::sync::IrqLock::new(None);
static CMDLINE: crate::sync::IrqLock<Vec<u8>> = crate::sync::IrqLock::new(Vec::new());
pub static ACPI_POWER: crate::sync::IrqLock<(Option<u16>, Option<u16>)> = crate::sync::IrqLock::new((None, None));
pub static ISA: crate::sync::IrqLock<Vec<crate::arch::acpi::Override>> = crate::sync::IrqLock::new(Vec::new());

pub fn set_boot_info(fb: lumen_abi::Framebuffer, cmdline: &str) {
    *FB.lock() = Some(fb);
    *CMDLINE.lock() = cmdline.as_bytes().to_vec();
}

// ── dispatch ────────────────────────────────────────────────────────────────

pub fn dispatch(frame: *mut TrapFrame) -> *mut TrapFrame {
    COUNT.fetch_add(1, Ordering::Relaxed);
    // SAFETY: frame comes from trap_common for the current thread.
    let f = unsafe { &mut *frame };
    let Some(p) = sched::current_process() else {
        f.rax = E_NOSYS;
        return frame;
    };
    if p.linux.load(Ordering::Relaxed) {
        return linux::dispatch(frame, &p);
    }
    let (a0, a1, a2, a3, a4, a5) = (f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
    let cr3 = p.cr3;
    let r: Result<u64, u64> = match f.rax {
        EXIT => {
            return sched::exit_current(frame, a0 as i64);
        }
        YIELD => {
            f.rax = 0;
            return sched::reschedule(frame);
        }
        WAIT_MANY => return wait_many(frame, &p, a0, a1, a2),
        DEBUG_PRINT => debug_print(&p, a0, a1),
        CLOCK_MS => Ok(sched::now_ms()),
        HANDLE_CLOSE => p.take(a0 as u32).map(|_| 0),
        HANDLE_DUP => (|| {
            let h = p.get(a0 as u32)?;
            need(&h, R_DUPLICATE)?;
            let rights = if a1 as u32 == R_SAME { h.rights } else { h.rights & a1 as u32 };
            p.add_handle(Handle { obj: h.obj, rights }).map(u64::from)
        })(),
        CHANNEL_CREATE => (|| {
            let (e0, e1) = channel::create();
            let h0 = p.add_handle(Handle::new(KObj::Channel(Arc::new(e0))))?;
            let h1 = p.add_handle(Handle::new(KObj::Channel(Arc::new(e1))))?;
            let mut out = [0u8; 8];
            out[..4].copy_from_slice(&h0.to_le_bytes());
            out[4..].copy_from_slice(&h1.to_le_bytes());
            if let Err(e) = write_user(cr3, a0, &out) {
                let _ = (p.take(h0), p.take(h1));
                return Err(e);
            }
            Ok(0)
        })(),
        CHANNEL_WRITE => channel_write(&p, a0 as u32, a1, a2, a3, a4),
        CHANNEL_READ => channel_read(&p, a0 as u32, a1, a2, a3, a4),
        VMO_CREATE => (|| {
            let v = if a1 & VMO_CONTIGUOUS != 0 { Vmo::contiguous(a0) } else { Vmo::anon(a0) };
            let v = v.ok_or(E_NO_MEMORY)?;
            p.add_handle(Handle::new(KObj::Vmo(Arc::new(v)))).map(u64::from)
        })(),
        VMO_MAP => (|| {
            let write = a2 & MAP_WRITE != 0;
            let v = vmo_of(&p, a0 as u32, R_MAP | if write { R_WRITE } else { R_READ })?;
            let addr = if a2 & MAP_FIXED != 0 { Some(a1) } else { None };
            p.map(v, addr, write, a2 & MAP_EXEC != 0)
        })(),
        VMO_UNMAP => p.unmap(a0).map(|_| 0),
        VMO_READ => (|| {
            let v = vmo_of(&p, a0 as u32, R_READ)?;
            if a3 > 1 << 20 {
                return Err(E_INVAL);
            }
            let mut buf = vec![0u8; a3 as usize];
            if !v.read(a1, &mut buf) {
                return Err(E_OUT_OF_RANGE);
            }
            write_user(cr3, a2, &buf).map(|_| a3)
        })(),
        VMO_WRITE => (|| {
            let v = vmo_of(&p, a0 as u32, R_WRITE)?;
            if a3 > 1 << 20 {
                return Err(E_INVAL);
            }
            let buf = read_user(cr3, a2, a3 as usize)?;
            if v.write(a1, &buf) { Ok(a3) } else { Err(E_OUT_OF_RANGE) }
        })(),
        VMO_INFO => (|| {
            let v = vmo_of(&p, a0 as u32, 0)?;
            write_struct(cr3, a1, &VmoInfo { size: v.size, phys: v.dma_phys() }).map(|_| 0)
        })(),
        PROCESS_SPAWN => spawn(&p, a0, a1, a2 as u32, a3, a4, a5),
        PROCESS_SPAWN_LINUX => spawn_linux(&p, a0 as u32, a1, a2, a3, a4),
        RANDOM => (|| {
            if a1 > 4096 {
                return Err(E_INVAL);
            }
            let mut b = vec![0u8; a1 as usize];
            crate::rng::fill(&mut b);
            write_user(cr3, a0, &b).map(|_| a1)
        })(),
        PROCESS_KILL => match (|| {
            let h = p.get(a0 as u32)?;
            need(&h, R_MANAGE)?;
            let target = h.obj.as_process()?.clone();
            kprintln!("kernel: process {} ({}) killed by {}", target.pid, target.name, p.name);
            Ok(sched::kill_process(&target))
        })() {
            Ok(true) => {
                f.rax = 0;
                return sched::reschedule(frame); // the caller killed itself
            }
            Ok(false) => Ok(0),
            Err(e) => Err(e),
        },
        PROCESS_INFO => (|| {
            let h = p.get(a0 as u32)?;
            let t = h.obj.as_process()?;
            write_struct(cr3, a1, &t.info()).map(|_| 0)
        })(),
        PROCESS_LIST => (|| {
            let all = process::all();
            let n = all.len().min(a1 as usize);
            for (i, q) in all.iter().take(n).enumerate() {
                write_struct(cr3, a0 + (i * size_of::<ProcInfo>()) as u64, &q.info())?;
            }
            Ok(all.len() as u64)
        })(),
        PORT_IN | PORT_OUT => port_io(&p, f.rax == PORT_OUT, a0 as u32, a1, a2, a3),
        IRQ_ACK => (|| {
            let h = p.get(a0 as u32)?;
            match h.obj {
                KObj::Irq(i) => {
                    i.ack();
                    Ok(0)
                }
                _ => Err(E_WRONG_TYPE),
            }
        })(),
        RESOURCE_IOPORT => (|| {
            root(&p, a0 as u32)?;
            if a2 == 0 || a1 + a2 > 0x10000 {
                return Err(E_INVAL);
            }
            p.add_handle(Handle::new(KObj::IoPorts { base: a1 as u16, len: a2 as u16 })).map(u64::from)
        })(),
        RESOURCE_MMIO => (|| {
            root(&p, a0 as u32)?;
            let (phys, len) = (a1, a2);
            if len == 0 || len > 1 << 30 || phys.checked_add(len).is_none() {
                return Err(E_INVAL);
            }
            if RAM.lock().iter().any(|&(s, e)| phys < e && s < phys + len) {
                return Err(E_ACCESS_DENIED); // RAM is only reachable through VMOs
            }
            p.add_handle(Handle::new(KObj::Vmo(Arc::new(Vmo::device(phys, len))))).map(u64::from)
        })(),
        RESOURCE_IRQ => (|| {
            root(&p, a0 as u32)?;
            let (gsi, level, low) = if a2 & IRQ_ISA != 0 {
                let isa = ISA.lock();
                match isa.iter().find(|o| o.irq as u64 == a1) {
                    Some(o) => (o.gsi, o.flags & 0xC == 0xC, o.flags & 0x3 == 0x3),
                    None => (a1 as u32, false, false),
                }
            } else {
                (a1 as u32, a2 & IRQ_LEVEL != 0, a2 & IRQ_ACTIVE_LOW != 0)
            };
            if !crate::arch::ioapic::handles(gsi) {
                return Err(E_NOT_SUPPORTED);
            }
            let obj = irq::create(irq::Source::Gsi { gsi, level }).ok_or(E_NO_MEMORY)?;
            crate::arch::ioapic::route(gsi, obj.vector, level, low, apic::lapic_id());
            p.add_handle(Handle::new(KObj::Irq(obj))).map(u64::from)
        })(),
        RESOURCE_MSI => (|| {
            root(&p, a0 as u32)?;
            let obj = irq::create(irq::Source::Msi).ok_or(E_NO_MEMORY)?;
            let info = MsiInfo {
                address: 0xFEE0_0000 | ((apic::lapic_id() as u64) << 12),
                data: obj.vector as u32,
                vector: obj.vector as u32,
            };
            write_struct(cr3, a1, &info)?;
            p.add_handle(Handle::new(KObj::Irq(obj))).map(u64::from)
        })(),
        RESOURCE_FRAMEBUFFER => (|| {
            root(&p, a0 as u32)?;
            let fb = FB.lock().ok_or(E_NOT_FOUND)?;
            if fb.phys_base == 0 {
                return Err(E_NOT_FOUND);
            }
            let size = fb.stride as u64 * fb.height as u64 * 4;
            p.add_handle(Handle::new(KObj::Vmo(Arc::new(Vmo::framebuffer(fb.phys_base, size))))).map(u64::from)
        })(),
        SYS_INFO => sys_info(cr3, a0),
        SYS_POWEROFF => (|| {
            root(&p, a0 as u32)?;
            crate::power_off();
        })(),
        SYS_EXIT_QEMU => (|| {
            root(&p, a0 as u32)?;
            crate::qemu_exit(a1 == 0);
        })(),
        _ => Err(E_NOSYS),
    };
    f.rax = r.unwrap_or_else(|e| e);
    frame
}

fn debug_print(p: &Process, ptr: u64, len: u64) -> Result<u64, u64> {
    if len > 1024 {
        return Err(E_INVAL);
    }
    let mut b = read_user(p.cr3, ptr, len as usize)?;
    for c in b.iter_mut() {
        if !(0x20..0x7F).contains(c) {
            *c = b'?';
        }
    }
    // SAFETY: sanitized to printable ASCII.
    let s = unsafe { core::str::from_utf8_unchecked(&b) };
    kprintln!("[{}] {}", p.name, s);
    Ok(len)
}

fn channel_write(p: &Process, h: u32, data: u64, len: u64, hptr: u64, nh: u64) -> Result<u64, u64> {
    if len as usize > MAX_MSG_BYTES || nh as usize > MAX_MSG_HANDLES {
        return Err(E_INVAL);
    }
    let ep = endpoint_of(p, h, R_WRITE)?;
    let bytes = read_user(p.cr3, data, len as usize)?;
    let hraw = read_user(p.cr3, hptr, nh as usize * 4)?;
    let ids: Vec<u32> = hraw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    // Validate every handle before taking any.
    for (i, &id) in ids.iter().enumerate() {
        if id == h || ids[..i].contains(&id) {
            return Err(E_INVAL);
        }
        let hh = p.get(id)?;
        need(&hh, R_TRANSFER)?;
        if let KObj::Channel(e) = &hh.obj
            && e.same_channel(&ep)
        {
            return Err(E_INVAL); // a channel may not carry its own endpoints
        }
    }
    let handles: Vec<Handle> = ids.iter().map(|&id| p.take(id).unwrap()).collect();
    match ep.write(Message { data: bytes, handles }) {
        Ok(()) => Ok(0),
        Err((e, msg)) => {
            // Give the handles back on failure.
            for (id, hh) in ids.iter().zip(msg.handles) {
                let mut i = p.inner.lock();
                if let Some(slot) = i.handles.get_mut(*id as usize - 1) {
                    *slot = Some(hh);
                }
            }
            Err(e)
        }
    }
}

fn channel_read(p: &Process, h: u32, buf: u64, cap: u64, hbuf: u64, hcap: u64) -> Result<u64, u64> {
    let ep = endpoint_of(p, h, R_READ)?;
    let (n, nh) = ep.peek()?;
    if n as u64 > cap || nh as u64 > hcap {
        return Err(E_BUFFER_TOO_SMALL);
    }
    validate(p.cr3, buf, n as u64, true)?;
    validate(p.cr3, hbuf, nh as u64 * 4, true)?;
    let msg = ep.read().ok_or(E_SHOULD_WAIT)?;
    write_user(p.cr3, buf, &msg.data)?;
    let mut ids = Vec::new();
    for hh in msg.handles {
        ids.push(p.add_handle(hh)?);
    }
    let raw: Vec<u8> = ids.iter().flat_map(|i| i.to_le_bytes()).collect();
    write_user(p.cr3, hbuf, &raw)?;
    Ok(n as u64 | ((nh as u64) << 32))
}

fn wait_many(frame: *mut TrapFrame, p: &Arc<Process>, items: u64, n: u64, deadline: u64) -> *mut TrapFrame {
    // SAFETY: frame comes from trap_common for the current thread.
    let f = unsafe { &mut *frame };
    let res = (|| -> Result<Option<u64>, u64> {
        if n == 0 && deadline == FOREVER {
            return Err(E_INVAL);
        }
        if n > 16 {
            return Err(E_INVAL);
        }
        let mut list: Vec<WaitItem> = Vec::new();
        let mut objs = Vec::new();
        for i in 0..n {
            let it: WaitItem = read_struct(p.cr3, items + i * 16)?;
            let h = p.get(it.handle)?;
            list.push(it);
            objs.push(h.obj);
        }
        let mut hit = None;
        for (i, (it, o)) in list.iter_mut().zip(&objs).enumerate() {
            it.observed = o.signals();
            if it.observed & it.signals != 0 && hit.is_none() {
                hit = Some(i as u64);
            }
        }
        if hit.is_some() || sched::now_ms() >= deadline {
            for (i, it) in list.iter().enumerate() {
                write_struct(p.cr3, items + i as u64 * 16, it)?;
            }
            return match hit {
                Some(i) => Ok(Some(i)),
                None => Err(E_TIMED_OUT),
            };
        }
        let tid = sched::current_tid();
        for o in &objs {
            o.add_waiter(tid);
        }
        Ok(None)
    })();
    match res {
        Ok(Some(i)) => {
            f.rax = i;
            frame
        }
        Err(e) => {
            f.rax = e;
            frame
        }
        Ok(None) => {
            f.rip -= 2; // re-execute `syscall` when woken
            sched::block_current(frame, deadline)
        }
    }
}

fn spawn(p: &Process, name_ptr: u64, name_len: u64, vmo_h: u32, hptr: u64, nh: u64, arg: u64) -> Result<u64, u64> {
    let name = read_str(p.cr3, name_ptr, name_len)?;
    if nh as usize > MAX_MSG_HANDLES {
        return Err(E_INVAL);
    }
    let v = vmo_of(p, vmo_h, R_READ)?;
    if v.size > 64 << 20 {
        return Err(E_INVAL);
    }
    let mut elf = vec![0u8; v.size as usize];
    v.read(0, &mut elf);
    let hraw = read_user(p.cr3, hptr, nh as usize * 4)?;
    let ids: Vec<u32> = hraw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    for (i, &id) in ids.iter().enumerate() {
        if ids[..i].contains(&id) {
            return Err(E_INVAL);
        }
        need(&p.get(id)?, R_TRANSFER)?;
    }
    let handles: Vec<Handle> = ids.iter().map(|&id| p.take(id).unwrap()).collect();
    let child = process::spawn(&name, &elf, handles, arg)?;
    kprintln!("kernel: process {} ({}) started by {}", child.pid, child.name, p.name);
    p.add_handle(Handle::new(KObj::Process(child))).map(u64::from)
}

fn spawn_linux(p: &Process, vmo_h: u32, hptr: u64, nh: u64, argv: u64, argv_len: u64) -> Result<u64, u64> {
    if nh as usize > MAX_MSG_HANDLES || argv_len > 16 * 1024 {
        return Err(E_INVAL);
    }
    let v = vmo_of(p, vmo_h, R_READ)?;
    if v.size > 64 << 20 {
        return Err(E_INVAL);
    }
    let mut elf = vec![0u8; v.size as usize];
    v.read(0, &mut elf);
    let raw = read_user(p.cr3, argv, argv_len as usize)?;
    let args: Vec<alloc::string::String> = raw
        .split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| alloc::string::String::from_utf8_lossy(a).into_owned())
        .collect();
    let hraw = read_user(p.cr3, hptr, nh as usize * 4)?;
    let ids: Vec<u32> = hraw.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    for (i, &id) in ids.iter().enumerate() {
        if ids[..i].contains(&id) {
            return Err(E_INVAL);
        }
        need(&p.get(id)?, R_TRANSFER)?;
    }
    let handles: Vec<Handle> = ids.iter().map(|&id| p.take(id).unwrap()).collect();
    let child = process::spawn_linux(&elf, handles, &args)?;
    kprintln!("kernel: process {} ({}) started by {} (Linux personality)", child.pid, child.name, p.name);
    p.add_handle(Handle::new(KObj::Process(child))).map(u64::from)
}

fn port_io(p: &Process, out: bool, h: u32, port: u64, width: u64, value: u64) -> Result<u64, u64> {
    let hh = p.get(h)?;
    let KObj::IoPorts { base, len } = hh.obj else { return Err(E_WRONG_TYPE) };
    need(&hh, if out { R_WRITE } else { R_READ })?;
    if !matches!(width, 1 | 2 | 4) || port < base as u64 || port + width > base as u64 + len as u64 {
        return Err(E_ACCESS_DENIED);
    }
    let port = port as u16;
    // SAFETY: the caller holds a capability for exactly this port range.
    unsafe {
        if out {
            match width {
                1 => core::arch::asm!("out dx, al", in("dx") port, in("al") value as u8),
                2 => core::arch::asm!("out dx, ax", in("dx") port, in("ax") value as u16),
                _ => core::arch::asm!("out dx, eax", in("dx") port, in("eax") value as u32),
            }
            Ok(0)
        } else {
            let v: u32;
            match width {
                1 => {
                    let b: u8;
                    core::arch::asm!("in al, dx", in("dx") port, out("al") b);
                    v = b as u32;
                }
                2 => {
                    let w: u16;
                    core::arch::asm!("in ax, dx", in("dx") port, out("ax") w);
                    v = w as u32;
                }
                _ => core::arch::asm!("in eax, dx", in("dx") port, out("eax") v),
            }
            Ok(v as u64)
        }
    }
}

fn sys_info(cr3: u64, out: u64) -> Result<u64, u64> {
    let fs = crate::mm::frame::stats();
    let cmd = CMDLINE.lock().clone();
    let mut info = SysInfo {
        version: [0; 16],
        uptime_ms: sched::now_ms(),
        mem_total_pages: fs.total,
        mem_free_pages: fs.free,
        framebuffer: FB.lock().unwrap_or_default(),
        cpus: 1,
        cmdline_len: cmd.len().min(128) as u32,
        cmdline: [0; 128],
        processes: process::all().iter().filter(|p| p.signals() == 0).count() as u32,
        threads: sched::thread_count(),
        context_switches: sched::switches(),
        syscalls: COUNT.load(Ordering::Relaxed),
        irqs: irq::TOTAL.load(Ordering::Relaxed),
        boot_unix: BOOT_UNIX.load(Ordering::Relaxed),
    };
    let v = concat!("Lumen ", env!("CARGO_PKG_VERSION")).as_bytes();
    info.version[..v.len().min(16)].copy_from_slice(&v[..v.len().min(16)]);
    info.cmdline[..info.cmdline_len as usize].copy_from_slice(&cmd[..info.cmdline_len as usize]);
    write_struct(cr3, out, &info).map(|_| 0)
}
