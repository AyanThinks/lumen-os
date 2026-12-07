//! Linux personality, v0: an in-kernel shim for static x86_64 Linux ELF binaries.
//!
//! ADR-009 places the Linux personality in a user-space server; that needs syscall-forwarding IPC
//! with register access (Phase 6). Until then this small, isolated shim translates a subset of
//! Linux syscalls onto Lumen objects. Anything not listed returns `-ENOSYS` and is logged once,
//! so nothing is silently faked. File descriptors 1 and 2 write to the process's handle 1 (an
//! output channel given by whoever spawned it); fd 0 reads as end-of-file.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::arch::idt::TrapFrame;
use crate::object::channel::Message;
use crate::object::process::Process;
use crate::object::vmo::Vmo;
use crate::{kprintln, sched};

use super::{BOOT_UNIX, endpoint_of, read_user, write_user};

const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const ENOMEM: i64 = 12;
const EACCES: i64 = 13;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const ENOTTY: i64 = 25;
const ENOSYS: i64 = 38;

fn err(e: i64) -> u64 {
    (-e) as u64
}

fn out(p: &Process, data: &[u8]) -> Result<u64, i64> {
    let ep = endpoint_of(p, 1, lumen_abi::syscall::R_WRITE).map_err(|_| EBADF)?;
    for c in data.chunks(lumen_abi::syscall::MAX_MSG_BYTES) {
        ep.write(Message { data: c.to_vec(), handles: Vec::new() }).map_err(|_| EBADF)?;
    }
    Ok(data.len() as u64)
}

fn name(n: u64) -> &'static str {
    match n {
        4 => "stat",
        13 => "rt_sigaction",
        14 => "rt_sigprocmask",
        25 => "mremap",
        35 => "nanosleep",
        56 => "clone",
        57 => "fork",
        59 => "execve",
        89 => "readlink",
        202 => "futex",
        257 => "openat",
        267 => "readlinkat",
        302 => "prlimit64",
        334 => "rseq",
        _ => "?",
    }
}

pub fn dispatch(frame: *mut TrapFrame, p: &Arc<Process>) -> *mut TrapFrame {
    // SAFETY: frame belongs to the current thread (trap entry).
    let f = unsafe { &mut *frame };
    let (n, a0, a1, a2, a3, a4) = (f.rax, f.rdi, f.rsi, f.rdx, f.r10, f.r8);
    let cr3 = p.cr3;
    let r: Result<u64, i64> = match n {
        0 => Ok(0), // read: stdin is at end-of-file
        1 if a0 == 1 || a0 == 2 => {
            read_user(cr3, a1, a2.min(1 << 20) as usize).map_err(|_| EFAULT).and_then(|d| out(p, &d))
        }
        1 => Err(EBADF),
        20 if a0 == 1 || a0 == 2 => (|| {
            // writev
            let mut total = 0u64;
            for k in 0..a2.min(64) {
                let iov = read_user(cr3, a1 + k * 16, 16).map_err(|_| EFAULT)?;
                let (base, len) = (
                    u64::from_le_bytes(iov[..8].try_into().unwrap()),
                    u64::from_le_bytes(iov[8..].try_into().unwrap()),
                );
                let d = read_user(cr3, base, len.min(1 << 20) as usize).map_err(|_| EFAULT)?;
                total += out(p, &d)?;
            }
            Ok(total)
        })(),
        20 => Err(EBADF),
        3 => Ok(0), // close
        5 if a0 <= 2 => {
            // fstat on stdio: a FIFO (so stdio picks full buffering), st_blksize 4096
            let mut st = [0u8; 144];
            st[24..28].copy_from_slice(&0o010_600u32.to_le_bytes());
            st[56..64].copy_from_slice(&4096u64.to_le_bytes());
            write_user(cr3, a1, &st).map(|_| 0).map_err(|_| EFAULT)
        }
        262 if a0 <= 2 && a3 & 0x1000 != 0 => {
            // newfstatat(fd, "", buf, AT_EMPTY_PATH) on stdio
            let mut st = [0u8; 144];
            st[24..28].copy_from_slice(&0o010_600u32.to_le_bytes());
            st[56..64].copy_from_slice(&4096u64.to_le_bytes());
            write_user(cr3, a2, &st).map(|_| 0).map_err(|_| EFAULT)
        }
        5 | 262 => Err(ENOENT),
        16 => Err(ENOTTY), // ioctl: no terminals
        9 => (|| {
            // mmap: anonymous private memory only
            const MAP_FIXED: u64 = 0x10;
            const MAP_ANONYMOUS: u64 = 0x20;
            if a3 & MAP_ANONYMOUS == 0 || a1 == 0 {
                return Err(if a3 & MAP_ANONYMOUS == 0 { EACCES } else { EINVAL });
            }
            let v = Vmo::anon(a1.next_multiple_of(4096)).ok_or(ENOMEM)?;
            let (write, exec) = (a2 & 2 != 0, a2 & 4 != 0);
            let at = if a3 & MAP_FIXED != 0 { Some(a0) } else { None };
            p.map(Arc::new(v), at, write, exec).map_err(|_| ENOMEM)
        })(),
        11 => p.unmap(a0).map(|_| 0).map_err(|_| EINVAL), // munmap: whole mappings only
        10 => p.protect(a0, a1, a2 & 2 != 0, a2 & 4 != 0).map(|_| 0).map_err(|_| EACCES), // mprotect
        28 => Ok(0),                                      // madvise: advisory
        12 => {
            // brk: grow with fresh pages at the old page-aligned end
            let cur = p.brk.load(Ordering::Relaxed);
            if a0 == 0 || a0 < p.brk_start.load(Ordering::Relaxed) {
                Ok(cur)
            } else if a0 <= cur.next_multiple_of(4096) {
                p.brk.store(a0, Ordering::Relaxed);
                Ok(a0)
            } else {
                let from = cur.next_multiple_of(4096);
                let to = a0.next_multiple_of(4096);
                match Vmo::anon(to - from).map(|v| p.map(Arc::new(v), Some(from), true, false)) {
                    Some(Ok(_)) => {
                        p.brk.store(a0, Ordering::Relaxed);
                        Ok(a0)
                    }
                    _ => Ok(cur),
                }
            }
        }
        158 => match a0 {
            0x1002 => {
                sched::set_fs_base(a1); // ARCH_SET_FS
                Ok(0)
            }
            _ => Err(EINVAL),
        },
        218 | 186 => Ok(sched::current_tid() as u64), // set_tid_address, gettid
        39 => Ok(p.pid as u64),                       // getpid
        110 => Ok(1),                                 // getppid
        102 | 104 | 107 | 108 => Ok(0),               // get[e]uid / get[e]gid
        273 => Ok(0),                                 // set_robust_list: single-threaded, nothing to clean up at exit
        318 => {
            // getrandom: the kernel ChaCha20 DRBG
            let mut buf = alloc::vec![0u8; a1.min(4096) as usize];
            crate::rng::fill(&mut buf);
            write_user(cr3, a0, &buf).map(|_| buf.len() as u64).map_err(|_| EFAULT)
        }
        63 => {
            // uname
            let mut u = [0u8; 390];
            for (k, s) in
                ["Linux", "lumen", "6.8.0-lumen-personality", "#1 Lumen", "x86_64", "(none)"].iter().enumerate()
            {
                u[k * 65..k * 65 + s.len()].copy_from_slice(s.as_bytes());
            }
            write_user(cr3, a0, &u).map(|_| 0).map_err(|_| EFAULT)
        }
        228 | 96 => {
            // clock_gettime / gettimeofday
            let ms = sched::now_ms();
            let real = n == 96 || a0 == 0 || a0 == 5;
            let secs = if real { BOOT_UNIX.load(Ordering::Relaxed) + ms / 1000 } else { ms / 1000 };
            let sub = if n == 96 { (ms % 1000) * 1000 } else { (ms % 1000) * 1_000_000 };
            let mut t = [0u8; 16];
            t[..8].copy_from_slice(&secs.to_le_bytes());
            t[8..].copy_from_slice(&sub.to_le_bytes());
            let ptr = if n == 96 { a0 } else { a1 };
            write_user(cr3, ptr, &t).map(|_| 0).map_err(|_| EFAULT)
        }
        60 | 231 => {
            return sched::exit_current(frame, a0 as i32 as i64); // exit, exit_group
        }
        other => {
            kprintln!("linux: {} (pid {}): unsupported syscall {} ({}) -> ENOSYS", p.name, p.pid, other, name(other));
            let _ = (a4,);
            Err(ENOSYS)
        }
    };
    f.rax = match r {
        Ok(v) => v,
        Err(e) => err(e),
    };
    frame
}
