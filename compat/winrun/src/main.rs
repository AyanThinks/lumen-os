//! winrun: run a PE32+ console executable against built-in kernel32 shims.
//!
//! Startup handles: 0 = output channel (raw console bytes), 1 = file server, 2 = args channel
//! (one message: str path, str command line). Exit code = the program's exit code; load errors
//! are reported on the output channel and exit with 126.
#![no_std]
#![no_main]
#![allow(non_snake_case, clippy::missing_safety_doc)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

use lumen_proto::{R, W, fs as p};
use lumen_rt::lumen_abi::syscall as abi;
use lumen_rt::{Channel, Startup, Vmo, deadline_after, println, sys};

lumen_rt::entry!(main);

// ── process-wide state (winrun is single-threaded) ──────────────────────────

struct State {
    out: Option<Channel>,
    fs: Option<Channel>,
    cmdline: Vec<u8>,
    last_error: u32,
    files: Vec<Option<File>>,
    out_buf: Vec<u8>,
    unix_base: u64,
}

struct File {
    path: String,
    pos: u64,
}

struct Global(UnsafeCell<State>);
// SAFETY: winrun has exactly one thread.
unsafe impl Sync for Global {}

static G: Global = Global(UnsafeCell::new(State {
    out: None,
    fs: None,
    cmdline: Vec::new(),
    last_error: 0,
    files: Vec::new(),
    out_buf: Vec::new(),
    unix_base: 0,
}));

fn st() -> &'static mut State {
    // SAFETY: single-threaded; shims never re-enter each other.
    unsafe { &mut *G.0.get() }
}

fn flush() {
    let s = st();
    if s.out_buf.is_empty() {
        return;
    }
    if let Some(o) = &s.out {
        for c in s.out_buf.chunks(30_000) {
            let _ = o.send(c, Vec::new());
        }
    }
    s.out_buf.clear();
}

fn emit(b: &[u8]) {
    st().out_buf.extend_from_slice(b);
    if st().out_buf.len() > 8192 || b.contains(&b'\n') {
        flush();
    }
}

fn fs_call(req: Vec<u8>) -> Result<Vec<u8>, String> {
    let fs = st().fs.as_ref().ok_or("no file server")?;
    let m = fs.call(&req, Vec::new()).map_err(|e| alloc::format!("{e}"))?;
    p::result(&m.data)?;
    Ok(m.data)
}

fn read_file(path: &str) -> Result<Vec<u8>, String> {
    let st = fs_call(W::new(p::STAT).str(path).done())?;
    let mut r = p::result(&st)?;
    let _ = r.u8();
    let size = r.u64().unwrap_or(0);
    let mut out = Vec::new();
    while (out.len() as u64) < size {
        let d = fs_call(W::new(p::READ).str(path).u64(out.len() as u64).u32(60_000).done())?;
        let mut r = p::result(&d)?;
        let c = r.bytes().unwrap_or(&[]);
        if c.is_empty() {
            break;
        }
        out.extend_from_slice(c);
    }
    Ok(out)
}

unsafe fn cstr(p: *const u8) -> String {
    let mut v = Vec::new();
    let mut i = 0;
    // SAFETY: the caller passes a NUL-terminated string (Win32 contract); bounded at 4 KiB.
    while i < 4096 && unsafe { *p.add(i) } != 0 {
        v.push(unsafe { *p.add(i) });
        i += 1;
    }
    String::from_utf8_lossy(&v).into_owned()
}

/// `C:\dir\file.txt` → `/dir/file.txt`; relative names are taken from `/`.
fn win_path(s: &str) -> String {
    let s = s.replace('\\', "/");
    let s = if s.len() >= 2 && s.as_bytes()[1] == b':' { String::from(&s[2..]) } else { s };
    if s.starts_with('/') { s } else { alloc::format!("/{s}") }
}

// ── kernel32 shims (Win64 ABI) ──────────────────────────────────────────────

const STDOUT: usize = 1;
const STDERR: usize = 2;
const STDIN: usize = 3;
const FILE_BASE: usize = 0x100;
const INVALID_HANDLE: usize = usize::MAX;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

unsafe extern "win64" fn GetStdHandle(n: u32) -> usize {
    match n as i32 {
        -11 => STDOUT,
        -12 => STDERR,
        -10 => STDIN,
        _ => INVALID_HANDLE,
    }
}

unsafe extern "win64" fn WriteFile(h: usize, buf: *const u8, n: u32, written: *mut u32, _ov: usize) -> i32 {
    // SAFETY: Win32 contract: buf points to n readable bytes.
    let data = unsafe { core::slice::from_raw_parts(buf, n as usize) };
    let ok = match h {
        STDOUT | STDERR => {
            emit(data);
            true
        }
        h if h >= FILE_BASE => {
            let Some(Some(f)) = st().files.get_mut(h - FILE_BASE) else {
                st().last_error = ERROR_INVALID_HANDLE;
                return 0;
            };
            let (path, pos) = (f.path.clone(), f.pos);
            let ok = data.chunks(60_000).enumerate().all(|(k, c)| {
                fs_call(W::new(p::WRITE).str(&path).u64(pos + (k * 60_000) as u64).bytes(c).done()).is_ok()
            });
            if ok && let Some(Some(f)) = st().files.get_mut(h - FILE_BASE) {
                f.pos += n as u64;
            }
            ok
        }
        _ => false,
    };
    if !written.is_null() {
        // SAFETY: optional out-parameter supplied by the caller.
        unsafe { *written = if ok { n } else { 0 } };
    }
    if !ok {
        st().last_error = ERROR_INVALID_HANDLE;
    }
    ok as i32
}

unsafe extern "win64" fn WriteConsoleA(h: usize, buf: *const u8, n: u32, written: *mut u32, _r: usize) -> i32 {
    // SAFETY: same contract as WriteFile.
    unsafe { WriteFile(h, buf, n, written, 0) }
}

unsafe extern "win64" fn ExitProcess(code: u32) -> ! {
    flush();
    lumen_rt::exit(code as i32 as i64)
}

unsafe extern "win64" fn GetCommandLineA() -> *const u8 {
    st().cmdline.as_ptr()
}

unsafe extern "win64" fn GetProcessHeap() -> usize {
    0x4EA9
}

const HDR: usize = 16;

unsafe extern "win64" fn HeapAlloc(_heap: usize, flags: u32, size: usize) -> *mut u8 {
    let Ok(layout) = core::alloc::Layout::from_size_align(size + HDR, 16) else { return core::ptr::null_mut() };
    // SAFETY: non-zero layout; the header records the size for HeapFree/HeapReAlloc.
    let p = unsafe { if flags & 0x8 != 0 { alloc::alloc::alloc_zeroed(layout) } else { alloc::alloc::alloc(layout) } };
    if p.is_null() {
        st().last_error = ERROR_NOT_ENOUGH_MEMORY;
        return p;
    }
    // SAFETY: p has HDR + size bytes.
    unsafe {
        (p as *mut usize).write(size);
        p.add(HDR)
    }
}

unsafe extern "win64" fn HeapFree(_heap: usize, _flags: u32, ptr: *mut u8) -> i32 {
    if ptr.is_null() {
        return 1;
    }
    // SAFETY: ptr came from HeapAlloc; its header holds the size.
    unsafe {
        let base = ptr.sub(HDR);
        let size = (base as *const usize).read();
        alloc::alloc::dealloc(base, core::alloc::Layout::from_size_align_unchecked(size + HDR, 16));
    }
    1
}

unsafe extern "win64" fn HeapReAlloc(heap: usize, flags: u32, ptr: *mut u8, size: usize) -> *mut u8 {
    // SAFETY: ptr came from HeapAlloc.
    unsafe {
        let old = (ptr.sub(HDR) as *const usize).read();
        let n = HeapAlloc(heap, flags, size);
        if !n.is_null() {
            core::ptr::copy_nonoverlapping(ptr, n, old.min(size));
            HeapFree(heap, 0, ptr);
        }
        n
    }
}

unsafe extern "win64" fn VirtualAlloc(_addr: usize, size: usize, _ty: u32, protect: u32) -> usize {
    // PAGE_EXECUTE_READWRITE (0x40) / PAGE_EXECUTE_WRITECOPY (0x80) break W^X: refused.
    if protect & 0xC0 != 0 {
        st().last_error = 5;
        return 0;
    }
    let Ok(v) = Vmo::create(size as u64) else {
        st().last_error = ERROR_NOT_ENOUGH_MEMORY;
        return 0;
    };
    let exec = protect & 0x30 != 0; // PAGE_EXECUTE / PAGE_EXECUTE_READ
    let flags = if exec { abi::MAP_EXEC } else { abi::MAP_WRITE };
    let r = sys::call3(abi::VMO_MAP, v.0.raw() as u64, 0, flags);
    core::mem::forget(v);
    if r > (1 << 63) { 0 } else { r as usize }
}

unsafe extern "win64" fn VirtualFree(addr: usize, _size: usize, _ty: u32) -> i32 {
    (sys::call1(abi::VMO_UNMAP, addr as u64) == 0) as i32
}

unsafe extern "win64" fn GetTickCount() -> u32 {
    lumen_rt::clock_ms() as u32
}

unsafe extern "win64" fn GetTickCount64() -> u64 {
    lumen_rt::clock_ms()
}

unsafe extern "win64" fn QueryPerformanceCounter(out: *mut i64) -> i32 {
    // SAFETY: out-parameter.
    unsafe { *out = (lumen_rt::clock_ms() * 1000) as i64 };
    1
}

unsafe extern "win64" fn QueryPerformanceFrequency(out: *mut i64) -> i32 {
    // SAFETY: out-parameter.
    unsafe { *out = 1_000_000 };
    1
}

unsafe extern "win64" fn GetSystemTimeAsFileTime(out: *mut u64) {
    let unix_ms = st().unix_base * 1000 + lumen_rt::clock_ms();
    // SAFETY: out-parameter (FILETIME is two u32s = one u64, little-endian).
    unsafe { *out = (unix_ms + 11_644_473_600_000) * 10_000 };
}

unsafe extern "win64" fn Sleep(ms: u32) {
    flush();
    lumen_rt::sleep_ms(ms as u64);
}

unsafe extern "win64" fn GetLastError() -> u32 {
    st().last_error
}

unsafe extern "win64" fn SetLastError(e: u32) {
    st().last_error = e;
}

unsafe extern "win64" fn lstrlenA(s: *const u8) -> i32 {
    // SAFETY: NUL-terminated input.
    unsafe { cstr(s).len() as i32 }
}

unsafe extern "win64" fn CreateFileA(
    name: *const u8,
    _access: u32,
    _share: u32,
    _sec: usize,
    disposition: u32,
    _flags: u32,
    _template: usize,
) -> usize {
    // SAFETY: NUL-terminated file name.
    let path = win_path(&unsafe { cstr(name) });
    let exists = fs_call(W::new(p::STAT).str(&path).done()).is_ok();
    let ok = match disposition {
        1 if exists => false,                                                               // CREATE_NEW
        2 | 1 => fs_call(W::new(p::WRITE_FILE).str(&path).bytes(&[]).done()).is_ok(),       // CREATE_ALWAYS
        3 | 5 => exists, // OPEN_EXISTING / TRUNCATE_EXISTING
        4 => exists || fs_call(W::new(p::WRITE_FILE).str(&path).bytes(&[]).done()).is_ok(), // OPEN_ALWAYS
        _ => false,
    };
    if disposition == 5 && ok {
        let _ = fs_call(W::new(p::TRUNCATE).str(&path).u64(0).done());
    }
    if !ok {
        st().last_error = ERROR_FILE_NOT_FOUND;
        return INVALID_HANDLE;
    }
    let files = &mut st().files;
    files.push(Some(File { path, pos: 0 }));
    FILE_BASE + files.len() - 1
}

unsafe extern "win64" fn ReadFile(h: usize, buf: *mut u8, n: u32, read: *mut u32, _ov: usize) -> i32 {
    let Some(Some(f)) = st().files.get_mut(h.wrapping_sub(FILE_BASE)) else {
        st().last_error = ERROR_INVALID_HANDLE;
        return 0;
    };
    let mut got = 0usize;
    while got < n as usize {
        let want = (n as usize - got).min(60_000) as u32;
        let Ok(d) = fs_call(W::new(p::READ).str(&f.path).u64(f.pos).u32(want).done()) else { break };
        let mut r = R::new(&d);
        let _ = r.u8();
        let c = r.bytes().unwrap_or(&[]);
        if c.is_empty() {
            break;
        }
        // SAFETY: buf has n writable bytes (Win32 contract); got + c.len() <= n.
        unsafe { core::ptr::copy_nonoverlapping(c.as_ptr(), buf.add(got), c.len()) };
        got += c.len();
        f.pos += c.len() as u64;
    }
    if !read.is_null() {
        // SAFETY: optional out-parameter.
        unsafe { *read = got as u32 };
    }
    1
}

unsafe extern "win64" fn GetFileSize(h: usize, high: *mut u32) -> u32 {
    let Some(Some(f)) = st().files.get(h.wrapping_sub(FILE_BASE)) else { return u32::MAX };
    let size = fs_call(W::new(p::STAT).str(&f.path).done())
        .ok()
        .and_then(|d| {
            let mut r = R::new(&d);
            let _ = (r.u8(), r.u8());
            r.u64()
        })
        .unwrap_or(0);
    if !high.is_null() {
        // SAFETY: optional out-parameter.
        unsafe { *high = (size >> 32) as u32 };
    }
    size as u32
}

unsafe extern "win64" fn CloseHandle(h: usize) -> i32 {
    match st().files.get_mut(h.wrapping_sub(FILE_BASE)) {
        Some(slot @ Some(_)) => {
            *slot = None;
            1
        }
        _ => (h == STDOUT || h == STDERR || h == STDIN) as i32,
    }
}

fn shim(dll: &str, name: &str) -> Option<usize> {
    if !dll.eq_ignore_ascii_case("kernel32.dll") {
        return None;
    }
    Some(match name {
        "GetStdHandle" => GetStdHandle as *const () as usize,
        "WriteFile" => WriteFile as *const () as usize,
        "WriteConsoleA" => WriteConsoleA as *const () as usize,
        "ExitProcess" => ExitProcess as *const () as usize,
        "GetCommandLineA" => GetCommandLineA as *const () as usize,
        "GetProcessHeap" => GetProcessHeap as *const () as usize,
        "HeapAlloc" => HeapAlloc as *const () as usize,
        "HeapFree" => HeapFree as *const () as usize,
        "HeapReAlloc" => HeapReAlloc as *const () as usize,
        "VirtualAlloc" => VirtualAlloc as *const () as usize,
        "VirtualFree" => VirtualFree as *const () as usize,
        "GetTickCount" => GetTickCount as *const () as usize,
        "GetTickCount64" => GetTickCount64 as *const () as usize,
        "QueryPerformanceCounter" => QueryPerformanceCounter as *const () as usize,
        "QueryPerformanceFrequency" => QueryPerformanceFrequency as *const () as usize,
        "GetSystemTimeAsFileTime" => GetSystemTimeAsFileTime as *const () as usize,
        "Sleep" => Sleep as *const () as usize,
        "GetLastError" => GetLastError as *const () as usize,
        "SetLastError" => SetLastError as *const () as usize,
        "lstrlenA" => lstrlenA as *const () as usize,
        "CreateFileA" => CreateFileA as *const () as usize,
        "ReadFile" => ReadFile as *const () as usize,
        "GetFileSize" => GetFileSize as *const () as usize,
        "CloseHandle" => CloseHandle as *const () as usize,
        _ => return None,
    })
}

// ── PE loader ───────────────────────────────────────────────────────────────

fn map_vmo(v: &Vmo, addr: Option<u64>, flags: u64) -> Result<u64, String> {
    let (a, f) = match addr {
        Some(a) => (a, flags | abi::MAP_FIXED),
        None => (0, flags),
    };
    let r = sys::call3(abi::VMO_MAP, v.0.raw() as u64, a, f);
    if r > (1 << 63) { Err(alloc::format!("map failed ({:#x})", r)) } else { Ok(r) }
}

/// Map a parsed image: one VMO per section, filled and patched through a writable staging view,
/// then mapped at its final address with W^X permissions.
fn load(file: &[u8]) -> Result<u64, String> {
    let img = lumen_pe::parse(file).map_err(|e| alloc::format!("not a supported PE32+ image: {e}"))?;
    if !img.console {
        return Err(String::from("not a console (CUI) program"));
    }
    if img.has_tls {
        return Err(String::from("TLS directories are not supported"));
    }
    if img.sections.iter().any(|s| s.va & 0xFFF != 0) {
        return Err(String::from("sections not page-aligned"));
    }
    let mut missing = Vec::new();
    for i in &img.imports {
        if shim(&i.dll, &i.name).is_none() {
            missing.push(alloc::format!("{}!{}", i.dll, i.name));
        }
    }
    if !missing.is_empty() {
        return Err(alloc::format!("unsupported imports: {}", missing.join(", ")));
    }
    // Choose the base: the preferred one if free, else relocate (needs .reloc).
    let probe = Vmo::create(img.size_of_image as u64).map_err(|e| alloc::format!("{e}"))?;
    let base = match map_vmo(&probe, Some(img.image_base), 0) {
        Ok(b) => {
            let _ = sys::call1(abi::VMO_UNMAP, b);
            img.image_base
        }
        Err(_) => {
            let b = map_vmo(&probe, None, 0)?;
            let _ = sys::call1(abi::VMO_UNMAP, b);
            if img.relocs.is_empty() {
                return Err(String::from("preferred base unavailable and the image has no relocations"));
            }
            b
        }
    };
    drop(probe);
    let mut views: Vec<(u32, u32, *mut u8)> = Vec::new();
    let mut finals = Vec::new();
    for s in &img.sections {
        let size = s.vsize.max(s.raw_size).next_multiple_of(4096);
        let v = Vmo::create(size as u64).map_err(|e| alloc::format!("{e}"))?;
        let stage = map_vmo(&v, None, abi::MAP_WRITE)? as *mut u8;
        let raw = &file[s.raw_off as usize..(s.raw_off + s.raw_size) as usize]; // bounds checked by parse
        // SAFETY: the staging view is `size` bytes and raw.len() <= size.
        unsafe { core::ptr::copy_nonoverlapping(raw.as_ptr(), stage, raw.len().min(size as usize)) };
        views.push((s.va, size, stage));
        finals.push((v, s.va, s.exec, s.write));
    }
    let at = |rva: u32| -> Result<*mut u64, String> {
        views
            .iter()
            .find(|(va, size, _)| rva >= *va && rva as u64 + 8 <= *va as u64 + *size as u64)
            // SAFETY: inside the section's staging view (checked above).
            .map(|(va, _, p)| unsafe { p.add((rva - va) as usize) } as *mut u64)
            .ok_or_else(|| alloc::format!("RVA {rva:#x} outside the image"))
    };
    let delta = base.wrapping_sub(img.image_base);
    if delta != 0 {
        for &rva in &img.relocs {
            let p = at(rva)?;
            // SAFETY: 8 bytes inside a writable staging view.
            unsafe { p.write_unaligned(p.read_unaligned().wrapping_add(delta)) };
        }
    }
    for i in &img.imports {
        let f = shim(&i.dll, &i.name).unwrap_or(0);
        // SAFETY: 8 bytes inside a writable staging view.
        unsafe { at(i.iat)?.write_unaligned(f as u64) };
    }
    for (v, va, exec, write) in &finals {
        let flags = if *exec {
            abi::MAP_EXEC
        } else if *write {
            abi::MAP_WRITE
        } else {
            0
        };
        map_vmo(v, Some(base + *va as u64), flags)?;
    }
    core::mem::forget(finals);
    Ok(base + img.entry as u64)
}

fn main(mut s: Startup) -> i64 {
    let out = Channel(s.take(0));
    let fs = Channel(s.take(1));
    let args = Channel(s.take(2));
    let (path, cmdline) = match args.recv_until(deadline_after(1000)) {
        Ok(m) => {
            let mut r = R::new(&m.data);
            (r.string().unwrap_or_default(), r.string().unwrap_or_default())
        }
        Err(_) => (String::new(), String::new()),
    };
    let g = st();
    g.out = Some(out);
    g.fs = Some(fs);
    // Windows command lines start with the program name.
    g.cmdline = if cmdline.is_empty() { path.clone() } else { alloc::format!("{path} {cmdline}") }.into_bytes();
    g.cmdline.push(0);
    g.unix_base = lumen_rt::sys_info().boot_unix;
    let img = match read_file(&path) {
        Ok(d) => d,
        Err(e) => {
            emit(alloc::format!("winrun: {path}: {e}\n").as_bytes());
            flush();
            return 126;
        }
    };
    let entry = match load(&img) {
        Ok(e) => e,
        Err(e) => {
            emit(alloc::format!("winrun: {path}: {e}\n").as_bytes());
            flush();
            return 126;
        }
    };
    println!("winrun: {} loaded, entry {:#x}", path, entry);
    // SAFETY: entry is the PE's entry point inside the RX mapping we just created; the program
    // follows the Win64 ABI and only calls our shims.
    let f: unsafe extern "win64" fn() -> u32 = unsafe { core::mem::transmute(entry as usize) };
    let code = unsafe { f() };
    flush();
    code as i32 as i64
}
