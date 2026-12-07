//! Lumen user-space runtime.
//!
//! * [`sys`]: raw `syscall` wrappers (ABI in `lumen_abi::syscall`).
//! * [`Handle`]: an owned capability; dropping it closes it.
//! * [`Channel`], [`Vmo`], [`Process`], [`Irq`], [`IoPorts`]: typed wrappers.
//! * A growable heap backed by VMOs, `print!`/`println!` to the kernel log, and the
//!   [`entry!`] macro that turns `fn main(Startup) -> i64` into the program entry point.
#![no_std]
#![cfg_attr(not(target_os = "none"), allow(dead_code))]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::fmt;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, Ordering};

pub use lumen_abi;
use lumen_abi::syscall::{self as abi};
pub use lumen_abi::syscall::{
    FOREVER, MsiInfo, ProcInfo, SIG_IRQ, SIG_PEER_CLOSED, SIG_READABLE, SIG_TERMINATED, SysInfo, VmoInfo, WaitItem,
};

// ── raw syscalls ────────────────────────────────────────────────────────────

pub mod sys {
    use core::arch::asm;

    #[inline(always)]
    pub fn call6(n: u64, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> u64 {
        let r;
        // SAFETY: the `syscall` instruction transfers to the kernel; it clobbers rcx and r11 only.
        unsafe {
            asm!("syscall", inlateout("rax") n => r, in("rdi") a0, in("rsi") a1, in("rdx") a2, in("r10") a3,
                 in("r8") a4, in("r9") a5, lateout("rcx") _, lateout("r11") _, options(nostack));
        }
        r
    }
    pub fn call0(n: u64) -> u64 {
        call6(n, 0, 0, 0, 0, 0, 0)
    }
    pub fn call1(n: u64, a: u64) -> u64 {
        call6(n, a, 0, 0, 0, 0, 0)
    }
    pub fn call2(n: u64, a: u64, b: u64) -> u64 {
        call6(n, a, b, 0, 0, 0, 0)
    }
    pub fn call3(n: u64, a: u64, b: u64, c: u64) -> u64 {
        call6(n, a, b, c, 0, 0, 0)
    }
    pub fn call4(n: u64, a: u64, b: u64, c: u64, d: u64) -> u64 {
        call6(n, a, b, c, d, 0, 0)
    }
}

/// A kernel error code (one of `lumen_abi::syscall::E_*`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Error(pub u64);

impl Error {
    pub const PEER_CLOSED: Error = Error(abi::E_PEER_CLOSED);
    pub const SHOULD_WAIT: Error = Error(abi::E_SHOULD_WAIT);
    pub const TIMED_OUT: Error = Error(abi::E_TIMED_OUT);
    pub const INVALID: Error = Error(abi::E_INVAL);
    pub const NOT_FOUND: Error = Error(abi::E_NOT_FOUND);
    pub fn name(&self) -> &'static str {
        abi::error_name(self.0)
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.name())
    }
}

pub type Result<T> = core::result::Result<T, Error>;

fn check(v: u64) -> Result<u64> {
    if abi::is_err(v) { Err(Error(v)) } else { Ok(v) }
}

// ── handles ─────────────────────────────────────────────────────────────────

/// An owned capability. Dropping it closes the handle.
#[derive(Debug, PartialEq, Eq)]
pub struct Handle(u32);

impl Handle {
    /// # Safety
    /// `raw` must be a handle owned by the caller and not owned by any other `Handle`.
    pub const unsafe fn from_raw(raw: u32) -> Handle {
        Handle(raw)
    }
    pub fn raw(&self) -> u32 {
        self.0
    }
    pub fn into_raw(self) -> u32 {
        let r = self.0;
        core::mem::forget(self);
        r
    }
    pub fn dup(&self, rights: u32) -> Result<Handle> {
        check(sys::call2(abi::HANDLE_DUP, self.0 as u64, rights as u64)).map(|h| Handle(h as u32))
    }
    pub fn dup_same(&self) -> Result<Handle> {
        self.dup(abi::R_SAME)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        sys::call1(abi::HANDLE_CLOSE, self.0 as u64);
    }
}

// ── time & waiting ──────────────────────────────────────────────────────────

pub fn clock_ms() -> u64 {
    sys::call0(abi::CLOCK_MS)
}

pub fn deadline_after(ms: u64) -> u64 {
    clock_ms().saturating_add(ms)
}

/// Wait until any item's signals are asserted or `deadline` (absolute ms) passes.
pub fn wait_many(items: &mut [WaitItem], deadline: u64) -> Result<usize> {
    check(sys::call3(abi::WAIT_MANY, items.as_mut_ptr() as u64, items.len() as u64, deadline)).map(|i| i as usize)
}

pub fn wait_one(h: &Handle, signals: u32, deadline: u64) -> Result<u32> {
    let mut it = [WaitItem { handle: h.raw(), signals, observed: 0, _pad: 0 }];
    wait_many(&mut it, deadline)?;
    Ok(it[0].observed)
}

/// Fill `buf` from the kernel's ChaCha20 DRBG (RDRAND + TSC seeded).
pub fn random(buf: &mut [u8]) {
    for c in buf.chunks_mut(4096) {
        let _ = sys::call2(abi::RANDOM, c.as_mut_ptr() as u64, c.len() as u64);
    }
}

pub fn sleep_ms(ms: u64) {
    let _ = wait_many(&mut [], deadline_after(ms));
}

pub fn yield_now() {
    sys::call0(abi::YIELD);
}

pub fn exit(code: i64) -> ! {
    sys::call1(abi::EXIT, code as u64);
    loop {
        core::hint::spin_loop();
    }
}

// ── channels ────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct Channel(pub Handle);

pub struct Message {
    pub data: Vec<u8>,
    pub handles: Vec<Handle>,
}

impl Channel {
    pub fn create() -> Result<(Channel, Channel)> {
        let mut h = [0u32; 2];
        check(sys::call1(abi::CHANNEL_CREATE, h.as_mut_ptr() as u64))?;
        Ok((Channel(Handle(h[0])), Channel(Handle(h[1]))))
    }

    /// Send bytes and transfer handles (on success the handles move to the receiver).
    pub fn send(&self, data: &[u8], handles: Vec<Handle>) -> Result<()> {
        let raw: Vec<u32> = handles.iter().map(Handle::raw).collect();
        let r = check(sys::call6(
            abi::CHANNEL_WRITE,
            self.0.raw() as u64,
            data.as_ptr() as u64,
            data.len() as u64,
            raw.as_ptr() as u64,
            raw.len() as u64,
            0,
        ));
        if r.is_ok() {
            for h in handles {
                core::mem::forget(h); // now owned by the receiver
            }
        }
        r.map(|_| ())
    }

    /// Non-blocking receive.
    pub fn try_recv(&self) -> Result<Message> {
        let mut buf = vec![0u8; abi::MAX_MSG_BYTES];
        let mut hb = [0u32; abi::MAX_MSG_HANDLES];
        let r = check(sys::call6(
            abi::CHANNEL_READ,
            self.0.raw() as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            hb.as_mut_ptr() as u64,
            hb.len() as u64,
            0,
        ))?;
        let (n, nh) = ((r & 0xFFFF_FFFF) as usize, (r >> 32) as usize);
        buf.truncate(n);
        Ok(Message { data: buf, handles: hb[..nh].iter().map(|&h| Handle(h)).collect() })
    }

    /// Blocking receive with an absolute deadline.
    pub fn recv_until(&self, deadline: u64) -> Result<Message> {
        loop {
            match self.try_recv() {
                Err(e) if e == Error::SHOULD_WAIT => {
                    let s = wait_one(&self.0, SIG_READABLE | SIG_PEER_CLOSED, deadline)?;
                    if s & SIG_READABLE == 0 && s & SIG_PEER_CLOSED != 0 {
                        return Err(Error::PEER_CLOSED);
                    }
                }
                other => return other,
            }
        }
    }

    pub fn recv(&self) -> Result<Message> {
        self.recv_until(FOREVER)
    }

    /// Request/response: send, then wait for the reply.
    pub fn call(&self, data: &[u8], handles: Vec<Handle>) -> Result<Message> {
        self.send(data, handles)?;
        self.recv()
    }

    pub fn call_timeout(&self, data: &[u8], handles: Vec<Handle>, ms: u64) -> Result<Message> {
        self.send(data, handles)?;
        self.recv_until(deadline_after(ms))
    }
}

// ── memory ──────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct Vmo(pub Handle);

/// A mapping of a VMO into this address space. Unmapped on drop.
pub struct Mapping {
    pub ptr: *mut u8,
    pub len: usize,
}

impl Mapping {
    /// # Safety
    /// No other live reference may alias the returned slice for writes. (Shared DMA/MMIO memory
    /// is inherently aliased with a device, which is why this takes `&self`.)
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn as_mut_slice(&self) -> &mut [u8] {
        // SAFETY: the kernel mapped `len` bytes at `ptr`; aliasing is the caller's contract.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: mapped and at least readable for `len` bytes.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
    pub fn leak(self) -> &'static mut [u8] {
        let s = (self.ptr, self.len);
        core::mem::forget(self);
        // SAFETY: never unmapped once leaked.
        unsafe { core::slice::from_raw_parts_mut(s.0, s.1) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        sys::call1(abi::VMO_UNMAP, self.ptr as u64);
    }
}

impl Vmo {
    pub fn create(size: u64) -> Result<Vmo> {
        check(sys::call2(abi::VMO_CREATE, size, 0)).map(|h| Vmo(Handle(h as u32)))
    }
    pub fn create_contiguous(size: u64) -> Result<Vmo> {
        check(sys::call2(abi::VMO_CREATE, size, abi::VMO_CONTIGUOUS)).map(|h| Vmo(Handle(h as u32)))
    }
    pub fn map(&self, write: bool) -> Result<Mapping> {
        let info = self.info()?;
        let flags = if write { abi::MAP_WRITE } else { 0 };
        let p = check(sys::call3(abi::VMO_MAP, self.0.raw() as u64, 0, flags))?;
        Ok(Mapping { ptr: p as *mut u8, len: info.size as usize })
    }
    pub fn info(&self) -> Result<VmoInfo> {
        let mut i = VmoInfo::default();
        check(sys::call2(abi::VMO_INFO, self.0.raw() as u64, &mut i as *mut _ as u64))?;
        Ok(i)
    }
    pub fn read(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        check(sys::call4(abi::VMO_READ, self.0.raw() as u64, off, buf.as_mut_ptr() as u64, buf.len() as u64))
            .map(|_| ())
    }
    pub fn write(&self, off: u64, data: &[u8]) -> Result<()> {
        check(sys::call4(abi::VMO_WRITE, self.0.raw() as u64, off, data.as_ptr() as u64, data.len() as u64)).map(|_| ())
    }
}

// ── processes, devices, resources ───────────────────────────────────────────

#[derive(Debug)]
pub struct Process(pub Handle);

impl Process {
    /// Start `elf` (in a VMO) as a new process named `name`, moving `handles` into it.
    pub fn spawn(name: &str, elf: &Vmo, handles: Vec<Handle>, arg: u64) -> Result<Process> {
        let raw: Vec<u32> = handles.iter().map(Handle::raw).collect();
        let r = check(sys::call6(
            abi::PROCESS_SPAWN,
            name.as_ptr() as u64,
            name.len() as u64,
            elf.0.raw() as u64,
            raw.as_ptr() as u64,
            raw.len() as u64,
            arg,
        ));
        if r.is_ok() {
            for h in handles {
                core::mem::forget(h);
            }
        }
        r.map(|h| Process(Handle(h as u32)))
    }
    /// Spawn a static Linux ELF under the Linux personality; `handles[0]` becomes its stdout.
    pub fn spawn_linux(elf: &Vmo, handles: Vec<Handle>, argv: &[&str]) -> Result<Process> {
        let raw: Vec<u32> = handles.iter().map(Handle::raw).collect();
        let mut args = Vec::new();
        for a in argv {
            args.extend_from_slice(a.as_bytes());
            args.push(0);
        }
        let r = check(sys::call6(
            abi::PROCESS_SPAWN_LINUX,
            elf.0.raw() as u64,
            raw.as_ptr() as u64,
            raw.len() as u64,
            args.as_ptr() as u64,
            args.len() as u64,
            0,
        ));
        if r.is_ok() {
            for h in handles {
                core::mem::forget(h);
            }
        }
        r.map(|h| Process(Handle(h as u32)))
    }
    pub fn kill(&self) -> Result<()> {
        check(sys::call1(abi::PROCESS_KILL, self.0.raw() as u64)).map(|_| ())
    }
    pub fn info(&self) -> Result<ProcInfo> {
        let mut i = ProcInfo::default();
        check(sys::call2(abi::PROCESS_INFO, self.0.raw() as u64, &mut i as *mut _ as u64))?;
        Ok(i)
    }
    /// Wait for the process to exit; returns its exit code.
    pub fn wait_exit(&self, deadline: u64) -> Result<i64> {
        wait_one(&self.0, SIG_TERMINATED, deadline)?;
        Ok(self.info()?.exit_code)
    }
}

pub fn process_list() -> Vec<ProcInfo> {
    let mut v = vec![ProcInfo::default(); 64];
    let n = sys::call2(abi::PROCESS_LIST, v.as_mut_ptr() as u64, v.len() as u64);
    if abi::is_err(n) {
        return Vec::new();
    }
    v.truncate((n as usize).min(64));
    v
}

pub fn proc_name(i: &ProcInfo) -> &str {
    let n = i.name.iter().position(|&b| b == 0).unwrap_or(i.name.len());
    core::str::from_utf8(&i.name[..n]).unwrap_or("?")
}

#[derive(Debug)]
pub struct IoPorts(pub Handle);

impl IoPorts {
    pub fn inb(&self, port: u16) -> u8 {
        sys::call3(abi::PORT_IN, self.0.raw() as u64, port as u64, 1) as u8
    }
    pub fn inw(&self, port: u16) -> u16 {
        sys::call3(abi::PORT_IN, self.0.raw() as u64, port as u64, 2) as u16
    }
    pub fn inl(&self, port: u16) -> u32 {
        sys::call3(abi::PORT_IN, self.0.raw() as u64, port as u64, 4) as u32
    }
    pub fn outb(&self, port: u16, v: u8) {
        sys::call4(abi::PORT_OUT, self.0.raw() as u64, port as u64, 1, v as u64);
    }
    pub fn outw(&self, port: u16, v: u16) {
        sys::call4(abi::PORT_OUT, self.0.raw() as u64, port as u64, 2, v as u64);
    }
    pub fn outl(&self, port: u16, v: u32) {
        sys::call4(abi::PORT_OUT, self.0.raw() as u64, port as u64, 4, v as u64);
    }
}

#[derive(Debug)]
pub struct Irq(pub Handle);

impl Irq {
    pub fn ack(&self) {
        sys::call1(abi::IRQ_ACK, self.0.raw() as u64);
    }
    pub fn wait(&self, deadline: u64) -> Result<()> {
        wait_one(&self.0, SIG_IRQ, deadline).map(|_| ())
    }
}

/// The root resource (held by init only).
pub struct Root(pub Handle);

impl Root {
    pub fn ioports(&self, base: u16, len: u16) -> Result<IoPorts> {
        check(sys::call3(abi::RESOURCE_IOPORT, self.0.raw() as u64, base as u64, len as u64))
            .map(|h| IoPorts(Handle(h as u32)))
    }
    pub fn mmio(&self, phys: u64, len: u64) -> Result<Vmo> {
        check(sys::call3(abi::RESOURCE_MMIO, self.0.raw() as u64, phys, len)).map(|h| Vmo(Handle(h as u32)))
    }
    pub fn isa_irq(&self, irq: u8) -> Result<Irq> {
        check(sys::call3(abi::RESOURCE_IRQ, self.0.raw() as u64, irq as u64, abi::IRQ_ISA))
            .map(|h| Irq(Handle(h as u32)))
    }
    pub fn msi(&self) -> Result<(Irq, MsiInfo)> {
        let mut m = MsiInfo::default();
        let h = check(sys::call2(abi::RESOURCE_MSI, self.0.raw() as u64, &mut m as *mut _ as u64))?;
        Ok((Irq(Handle(h as u32)), m))
    }
    pub fn framebuffer(&self) -> Result<Vmo> {
        check(sys::call1(abi::RESOURCE_FRAMEBUFFER, self.0.raw() as u64)).map(|h| Vmo(Handle(h as u32)))
    }
    pub fn power_off(&self) -> Error {
        Error(sys::call1(abi::SYS_POWEROFF, self.0.raw() as u64))
    }
    pub fn exit_qemu(&self, success: bool) -> Error {
        Error(sys::call2(abi::SYS_EXIT_QEMU, self.0.raw() as u64, if success { 0 } else { 1 }))
    }
}

pub fn sys_info() -> SysInfo {
    // SAFETY: SysInfo is plain old data.
    let mut i: SysInfo = unsafe { core::mem::zeroed() };
    sys::call1(abi::SYS_INFO, &mut i as *mut _ as u64);
    i
}

pub fn cmdline_has(flag: &str) -> bool {
    let i = sys_info();
    let c = core::str::from_utf8(&i.cmdline[..i.cmdline_len as usize]).unwrap_or("");
    c.split_ascii_whitespace().any(|w| w == flag)
}

// ── printing (kernel log) ───────────────────────────────────────────────────

pub fn debug(s: &str) {
    for chunk in s.as_bytes().chunks(1000) {
        sys::call2(abi::DEBUG_PRINT, chunk.as_ptr() as u64, chunk.len() as u64);
    }
}

pub struct LogWriter(pub String);

impl fmt::Write for LogWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.push_str(s);
        Ok(())
    }
}

#[macro_export]
macro_rules! println {
    ($($t:tt)*) => {{
        let mut w = $crate::LogWriter(alloc::string::String::new());
        let _ = core::fmt::Write::write_fmt(&mut w, format_args!($($t)*));
        $crate::debug(&w.0);
    }};
}

// ── heap ────────────────────────────────────────────────────────────────────

const HEAP_BASE: u64 = 0x0000_0020_0000_0000;
const HEAP_CHUNK: u64 = 1 << 20;

struct UserHeap {
    lock: AtomicBool,
    heap: UnsafeCell<linked_list_allocator::Heap>,
    top: UnsafeCell<u64>,
}

// SAFETY: single-threaded processes; the flag guards against re-entrancy all the same.
unsafe impl Sync for UserHeap {}

#[cfg_attr(target_os = "none", global_allocator)]
static HEAP: UserHeap = UserHeap {
    lock: AtomicBool::new(false),
    heap: UnsafeCell::new(linked_list_allocator::Heap::empty()),
    top: UnsafeCell::new(HEAP_BASE),
};

fn grow(min: u64) -> Option<u64> {
    let size = min.next_multiple_of(HEAP_CHUNK).max(HEAP_CHUNK);
    let h = check(sys::call2(abi::VMO_CREATE, size, 0)).ok()?;
    // SAFETY: only called with the heap lock held.
    let top = unsafe { *HEAP.top.get() };
    let r = check(sys::call3(abi::VMO_MAP, h, top, abi::MAP_WRITE | abi::MAP_FIXED));
    sys::call1(abi::HANDLE_CLOSE, h); // the mapping keeps the VMO alive
    r.ok()?;
    // SAFETY: as above.
    unsafe { *HEAP.top.get() = top + size };
    Some(size)
}

// SAFETY: allocation is serialized by the lock flag; memory comes from VMO mappings we own.
unsafe impl GlobalAlloc for UserHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        while self.lock.swap(true, Ordering::Acquire) {}
        // SAFETY: exclusive access under the flag.
        let heap = unsafe { &mut *self.heap.get() };
        let mut r = heap.allocate_first_fit(layout);
        if r.is_err() {
            let fresh = heap.size() == 0;
            if let Some(added) = grow(layout.size() as u64 + layout.align() as u64 + 64) {
                if fresh {
                    // SAFETY: freshly mapped, unused region.
                    unsafe { heap.init(HEAP_BASE as *mut u8, added as usize) };
                } else {
                    // SAFETY: the new mapping is contiguous with the heap's current top.
                    unsafe { heap.extend(added as usize) };
                }
                r = heap.allocate_first_fit(layout);
            }
        }
        self.lock.store(false, Ordering::Release);
        r.map_or(core::ptr::null_mut(), |p| p.as_ptr())
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        while self.lock.swap(true, Ordering::Acquire) {}
        // SAFETY: exclusive access; ptr came from alloc with this layout.
        unsafe { (*self.heap.get()).deallocate(NonNull::new_unchecked(ptr), layout) };
        self.lock.store(false, Ordering::Release);
    }
}

// ── entry ───────────────────────────────────────────────────────────────────

/// What a program receives at start: its argument and the handles its parent passed (in order).
pub struct Startup {
    pub arg: u64,
    pub handles: Vec<Option<Handle>>,
}

impl Startup {
    /// Take the handle at `index` (0-based).
    pub fn take(&mut self, index: usize) -> Handle {
        self.handles.get_mut(index).and_then(Option::take).unwrap_or_else(|| panic!("startup handle {index} missing"))
    }
}

#[doc(hidden)]
pub fn __start(arg: u64, nhandles: u64, main: fn(Startup) -> i64) -> ! {
    let handles = (1..=nhandles as u32).map(|h| Some(Handle(h))).collect();
    let code = main(Startup { arg, handles });
    exit(code)
}

/// Define the program entry point: `lumen_rt::entry!(main);` with `fn main(s: Startup) -> i64`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text.entry")]
        pub extern "sysv64" fn _start(arg: u64, nhandles: u64) -> ! {
            $crate::__start(arg, nhandles, $main)
        }

        #[panic_handler]
        fn panic(info: &core::panic::PanicInfo) -> ! {
            $crate::println!("panic: {}", info);
            $crate::exit(101)
        }
    };
}
