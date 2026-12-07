//! fsd: the file server.
//!
//! * `/`       Strata (copy-on-write, checksummed, snapshots) on the disk whose superblock says so.
//! * `/boot`   the EFI System Partition (FAT, read-only), found by partition scan.
//! * `/.snap/<name>/…`  read-only snapshot views (provided by Strata).
//!
//! Every mutating request is committed before the reply (synchronous durability). If a disk driver
//! dies mid-request, fsd waits for init to hand it a fresh driver, remounts from the last committed
//! state, and retries: the client never notices.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use lumen_fat::{FatFs, ReadAt, WriteAt};
use lumen_proto::fs::{self as p, Entry};
use lumen_proto::{R, W, blk};
use lumen_rt::{
    Channel, FOREVER, Mapping, SIG_PEER_CLOSED, SIG_READABLE, Startup, Vmo, WaitItem, deadline_after, println,
};
use lumen_strata::{BlockDevice, Fs, Kind};

lumen_rt::entry!(main);

const FSD_NEW_CLIENT: u8 = 10;
const FSD_DISK: u8 = 11;

/// A connection to one block driver plus the shared DMA buffer.
struct Conn {
    chan: Option<Channel>,
    vmo: Vmo,
    buf: Mapping,
    sectors: u64,
    read_only: bool,
}

impl Conn {
    fn new(chan: Channel) -> Option<Conn> {
        let vmo = Vmo::create_contiguous(blk::BUFFER as u64).ok()?;
        let buf = vmo.map(true).ok()?;
        let mut c = Conn { chan: None, vmo, buf, sectors: 0, read_only: false };
        c.attach(chan).then_some(c)
    }

    fn attach(&mut self, chan: Channel) -> bool {
        let Ok(dup) = self.vmo.0.dup_same() else { return false };
        let ok = chan.call(&[blk::ATTACH], alloc::vec![dup]).is_ok_and(|m| m.data.first() == Some(&blk::OK));
        let info = chan.call(&[blk::INFO], Vec::new());
        if let Ok(m) = info {
            let mut r = R::new(&m.data);
            if r.u8() == Some(blk::OK) {
                self.sectors = r.u64().unwrap_or(0);
                r.u32();
                self.read_only = r.u8() == Some(1);
            }
        }
        self.chan = Some(chan);
        ok
    }

    fn rw(&mut self, write: bool, lba: u64, data: &mut [u8]) -> Result<(), ()> {
        let chan = self.chan.as_ref().ok_or(())?;
        let mut done = 0usize;
        while done < data.len() {
            let n = (data.len() - done).min(blk::BUFFER);
            let sectors = n.div_ceil(512) as u32;
            // SAFETY: the shared buffer is only touched by this single-threaded server and, during
            // a request we are blocked on, by the device.
            let buf = unsafe { self.buf.as_mut_slice() };
            if write {
                buf[..n].copy_from_slice(&data[done..done + n]);
            }
            let op = if write { blk::WRITE } else { blk::READ };
            let req = W::new(op).u64(lba + (done / 512) as u64).u32(sectors).u32(0).done();
            match chan.call(&req, Vec::new()) {
                Ok(m) if m.data.first() == Some(&blk::OK) => {}
                _ => return Err(()),
            }
            if !write {
                data[done..done + n].copy_from_slice(&buf[..n]);
            }
            done += n;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ()> {
        let chan = self.chan.as_ref().ok_or(())?;
        match chan.call(&[blk::FLUSH], Vec::new()) {
            Ok(m) if m.data.first() == Some(&blk::OK) => Ok(()),
            _ => Err(()),
        }
    }
}

type Shared = Rc<RefCell<Conn>>;

/// Strata view of a disk or of one partition (4 KiB blocks = 8 sectors from `base`).
struct StrataDev(Shared, u64, u64);

impl StrataDev {
    fn whole(d: Shared) -> StrataDev {
        let n = d.borrow().sectors;
        StrataDev(d, 0, n)
    }
}

impl BlockDevice for StrataDev {
    fn block_count(&self) -> u64 {
        self.2 / 8
    }
    fn read(&mut self, block: u64, buf: &mut lumen_strata::Block) -> Result<(), ()> {
        if block >= self.2 / 8 {
            return Err(());
        }
        self.0.borrow_mut().rw(false, self.1 + block * 8, buf)
    }
    fn write(&mut self, block: u64, buf: &lumen_strata::Block) -> Result<(), ()> {
        if block >= self.2 / 8 {
            return Err(());
        }
        let mut b = *buf;
        self.0.borrow_mut().rw(true, self.1 + block * 8, &mut b)
    }
    fn flush(&mut self) -> Result<(), ()> {
        self.0.borrow_mut().flush()
    }
}

/// Byte-addressed view for FAT.
struct FatDev(Shared);

impl ReadAt for FatDev {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<(), ()> {
        let start = off / 512 * 512;
        let end = (off + buf.len() as u64).div_ceil(512) * 512;
        let mut tmp = alloc::vec![0u8; (end - start) as usize];
        self.0.borrow_mut().rw(false, start / 512, &mut tmp)?;
        let o = (off - start) as usize;
        buf.copy_from_slice(&tmp[o..o + buf.len()]);
        Ok(())
    }
}

/// Read-modify-write of whole sectors (the request handler flushes once afterwards).
impl WriteAt for FatDev {
    fn write_at(&mut self, off: u64, buf: &[u8]) -> Result<(), ()> {
        let start = off / 512 * 512;
        let end = (off + buf.len() as u64).div_ceil(512) * 512;
        let mut tmp = alloc::vec![0u8; (end - start) as usize];
        let mut c = self.0.borrow_mut();
        c.rw(false, start / 512, &mut tmp)?;
        let o = (off - start) as usize;
        tmp[o..o + buf.len()].copy_from_slice(buf);
        c.rw(true, start / 512, &mut tmp)
    }
}

struct Server {
    disks: Vec<Shared>,
    strata: Option<(usize, Fs<StrataDev>)>,
    /// (start sector, sectors) of the Strata volume on its disk; (0, 0) = whole disk.
    strata_part: (u64, u64),
    fat: Option<(usize, FatFs<FatDev>)>,
    ctl: Channel,
}

fn serr(e: lumen_strata::Error) -> String {
    use lumen_strata::Error::*;
    String::from(match e {
        Io => "I/O error",
        Corrupt(why) => return format!("filesystem corrupt: {why}"),
        NotFound => "no such file or directory",
        Exists => "already exists",
        NotDir => "not a directory",
        IsDir => "is a directory",
        NotEmpty => "directory not empty",
        NoSpace => "no space left on device",
        InvalidPath => "invalid path",
        TooLarge => "file too large",
        ReadOnly => "read-only (snapshot)",
        NoSnapshot => "no such snapshot",
        TooManySnapshots => "too many snapshots",
        Failed => "I/O error (remount pending)",
    })
}

fn ferr(e: lumen_fat::Error) -> String {
    match e {
        lumen_fat::Error::NotFound => "no such file or directory".into(),
        lumen_fat::Error::NotDir => "not a directory".into(),
        lumen_fat::Error::IsDir => "is a directory".into(),
        other => format!("{other:?}"),
    }
}

fn boot_path(path: &str) -> Option<&str> {
    if path == "/boot" { Some("/") } else { path.strip_prefix("/boot/") }
}

impl Server {
    fn mount_all(&mut self) {
        for (i, d) in self.disks.iter().enumerate() {
            let mut sb = alloc::vec![0u8; 8192];
            if d.borrow_mut().rw(false, 0, &mut sb).is_err() {
                continue;
            }
            // Strata on the whole disk, or inside an MBR/GPT partition (the distribution image).
            let mut cands: Vec<(u64, u64)> = Vec::new();
            if &sb[0..8] == b"STRATA01" || &sb[4096..4104] == b"STRATA01" {
                let n = d.borrow().sectors;
                cands.push((0, n));
            } else {
                for part in lumen_fat::partitions(&mut FatDev(d.clone())).unwrap_or_default() {
                    let mut pb = alloc::vec![0u8; 8192];
                    if d.borrow_mut().rw(false, part.start_lba, &mut pb).is_ok()
                        && (&pb[0..8] == b"STRATA01" || &pb[4096..4104] == b"STRATA01")
                    {
                        cands.push((part.start_lba, part.sectors));
                    }
                }
            }
            if self.strata.is_none()
                && let Some(&(base, len)) = cands.first()
            {
                match Fs::mount(StrataDev(d.clone(), base, len)) {
                    Ok(fs) => {
                        let st = fs.statfs();
                        println!(
                            "fsd: mounted Strata at / from disk {} (generation {}, {} MiB, {} MiB free, {} snapshot(s))",
                            i,
                            st.generation,
                            st.total_blocks * 4 / 1024,
                            st.free_blocks * 4 / 1024,
                            st.snapshots
                        );
                        self.strata = Some((i, fs));
                        self.strata_part = (base, len);
                    }
                    Err(e) => println!("fsd: disk {}: Strata mount failed: {}", i, serr(e)),
                }
                if cands[0].0 == 0 {
                    continue; // whole-disk Strata: no partition table to look at
                }
            }
            if self.fat.is_none() {
                let parts = lumen_fat::partitions(&mut FatDev(d.clone())).unwrap_or_default();
                for part in parts {
                    if let Ok(f) = FatFs::open(FatDev(d.clone()), part.start_lba * 512) {
                        println!(
                            "fsd: mounted {:?} volume '{}' at /boot (read-only) from disk {}",
                            f.fat_type, f.label, i
                        );
                        self.fat = Some((i, f));
                        break;
                    }
                }
            }
        }
        if self.strata.is_none() {
            println!("fsd: WARNING: no Strata volume found; / is unavailable");
        }
    }

    /// A disk's driver died: wait for init's replacement channel, re-attach, remount.
    fn recover(&mut self) -> bool {
        println!("fsd: disk driver lost; waiting for init to restart it");
        let deadline = deadline_after(15_000);
        let mut recovered = false;
        while let Ok(m) = self.ctl.recv_until(deadline) {
            let mut r = R::new(&m.data);
            match r.u8() {
                Some(FSD_DISK) => {
                    let idx = r.u32().unwrap_or(u32::MAX) as usize;
                    if let (Some(d), Some(h)) = (self.disks.get(idx), m.handles.into_iter().next()) {
                        let ok = d.borrow_mut().attach(Channel(h));
                        println!(
                            "fsd: disk {} reconnected to a new driver ({})",
                            idx,
                            if ok { "ok" } else { "attach failed" }
                        );
                        recovered = true;
                    }
                }
                Some(FSD_NEW_CLIENT) => {
                    // Clients arriving during recovery are rare; they will retry on error.
                }
                _ => {}
            }
            // Wait until every disk that has no live driver is back.
            let all = self.disks.iter().all(|d| {
                d.borrow().chan.as_ref().is_some_and(|c| {
                    lumen_rt::wait_one(&c.0, SIG_PEER_CLOSED, 0).map_or(true, |s| s & SIG_PEER_CLOSED == 0)
                })
            });
            if all {
                break;
            }
        }
        if recovered && let Some((i, _)) = self.strata.take() {
            let (base, len) = self.strata_part;
            let dev = if len == 0 {
                StrataDev::whole(self.disks[i].clone())
            } else {
                StrataDev(self.disks[i].clone(), base, len)
            };
            match Fs::mount(dev) {
                Ok(fs) => {
                    println!("fsd: remounted Strata (generation {})", fs.statfs().generation);
                    self.strata = Some((i, fs));
                }
                Err(e) => println!("fsd: remount failed: {}", serr(e)),
            }
        }
        recovered
    }

    fn handle(&mut self, req: &[u8]) -> Vec<u8> {
        let first = self.handle_once(req);
        // Driver gone? Recover and retry once.
        let io_failed = matches!(p::result(&first), Err(ref m) if m.starts_with("I/O error"));
        if io_failed && self.recover() {
            return self.handle_once(req);
        }
        first
    }

    fn handle_once(&mut self, req: &[u8]) -> Vec<u8> {
        let mut r = R::new(req);
        let Some(op) = r.u8() else { return p::err("empty request") };
        let path = match op {
            p::SNAP_CREATE | p::SNAP_DELETE | p::SNAP_ROLLBACK | p::SNAP_LIST | p::STATFS | p::FSCK => String::new(),
            _ => match r.string() {
                Some(s) => s,
                None => return p::err("bad request"),
            },
        };
        if let Some(bp) = boot_path(&path) {
            let Some((disk, fat)) = self.fat.as_mut() else { return p::err("no boot volume") };
            let disk = self.disks.get(*disk).cloned();
            return match op {
                p::STAT => match fat.stat(bp) {
                    Ok((d, size)) => W::new(p::OK).u8(d as u8).u64(size as u64).u64(0).done(),
                    Err(e) => p::err(&ferr(e)),
                },
                p::READ_DIR => match fat.read_dir(bp) {
                    Ok(v) => p::encode_entries(
                        &v.into_iter()
                            .map(|e| Entry { name: e.name, is_dir: e.is_dir, size: e.size as u64 })
                            .collect::<Vec<_>>(),
                    ),
                    Err(e) => p::err(&ferr(e)),
                },
                p::READ => {
                    let (off, len) = (r.u64().unwrap_or(0) as usize, r.u32().unwrap_or(0) as usize);
                    match fat.read_file(bp) {
                        Ok(d) => W::new(p::OK).bytes(d.get(off..(off + len).min(d.len())).unwrap_or(&[])).done(),
                        Err(e) => p::err(&ferr(e)),
                    }
                }
                // Only in-place overwrites of existing bytes (A/B slot files and boot.cfg are
                // preallocated); creating, growing or deleting files on /boot is not supported.
                p::WRITE => {
                    let off = r.u64().unwrap_or(0);
                    let data = r.bytes().unwrap_or(&[]);
                    let res = fat.write_in_place(bp, off, data);
                    let flushed = disk.is_none_or(|d| d.borrow_mut().flush().is_ok());
                    match res {
                        Ok(()) if flushed => W::new(p::OK).done(),
                        Ok(()) => p::err("flush failed"),
                        Err(lumen_fat::Error::Io) => p::err("I/O error (is /boot read-only?)"),
                        Err(e) => p::err(&ferr(e)),
                    }
                }
                _ => p::err("/boot supports in-place writes only"),
            };
        }
        let has_boot = self.fat.is_some();
        let Some((_, fs)) = self.strata.as_mut() else { return p::err("no root filesystem") };
        fs.clock = lumen_rt::clock_ms();
        let mutate = |fs: &mut Fs<StrataDev>, res: lumen_strata::Result<()>| -> Vec<u8> {
            match res.and_then(|_| fs.commit()) {
                Ok(()) => W::new(p::OK).done(),
                Err(e) => p::err(&serr(e)),
            }
        };
        match op {
            p::STAT => match fs.stat(&path) {
                Ok(s) => W::new(p::OK).u8((s.kind == Kind::Dir) as u8).u64(s.size).u64(s.mtime).done(),
                Err(e) => p::err(&serr(e)),
            },
            p::READ_DIR => match fs.read_dir(&path) {
                Ok(v) => {
                    let mut out: Vec<Entry> = Vec::new();
                    for e in v {
                        let full = if path.ends_with('/') {
                            format!("{path}{}", e.name)
                        } else {
                            format!("{path}/{}", e.name)
                        };
                        let size = if e.kind == Kind::File { fs.stat(&full).map_or(0, |s| s.size) } else { 0 };
                        out.push(Entry { name: e.name, is_dir: e.kind == Kind::Dir, size });
                    }
                    if path.trim_end_matches('/').is_empty() && has_boot {
                        out.push(Entry { name: "boot".into(), is_dir: true, size: 0 });
                    }
                    p::encode_entries(&out)
                }
                Err(e) => p::err(&serr(e)),
            },
            p::READ => {
                let (off, len) = (r.u64().unwrap_or(0), r.u32().unwrap_or(0).min(60_000) as usize);
                let mut buf = alloc::vec![0u8; len];
                match fs.read(&path, off, &mut buf) {
                    Ok(n) => W::new(p::OK).bytes(&buf[..n]).done(),
                    Err(e) => p::err(&serr(e)),
                }
            }
            p::WRITE => {
                let off = r.u64().unwrap_or(0);
                let data = r.bytes().unwrap_or(&[]).to_vec();
                let res = fs.write(&path, off, &data);
                mutate(fs, res)
            }
            p::APPEND => {
                let data = r.bytes().unwrap_or(&[]).to_vec();
                let res = match fs.stat(&path) {
                    Ok(s) => fs.write(&path, s.size, &data),
                    Err(lumen_strata::Error::NotFound) => fs.write_file(&path, &data),
                    Err(e) => Err(e),
                };
                mutate(fs, res)
            }
            p::WRITE_FILE => {
                let data = r.bytes().unwrap_or(&[]).to_vec();
                let res = fs.write_file(&path, &data);
                mutate(fs, res)
            }
            p::MKDIR => {
                let res = fs.mkdir(&path);
                mutate(fs, res)
            }
            p::REMOVE => {
                let res = fs.remove(&path);
                mutate(fs, res)
            }
            p::RENAME => {
                let to = r.string().unwrap_or_default();
                let res = fs.rename(&path, &to);
                mutate(fs, res)
            }
            p::TRUNCATE => {
                let size = r.u64().unwrap_or(0);
                let res = fs.truncate(&path, size);
                mutate(fs, res)
            }
            p::SNAP_CREATE | p::SNAP_DELETE | p::SNAP_ROLLBACK => {
                let name = r.string().unwrap_or_default();
                let res = match op {
                    p::SNAP_CREATE => fs.snapshot_create(&name),
                    p::SNAP_DELETE => fs.snapshot_delete(&name),
                    _ => fs.snapshot_rollback(&name),
                };
                mutate(fs, res)
            }
            p::SNAP_LIST => {
                let snaps = fs.snapshots().to_vec();
                let mut w = W::new(p::OK).u32(snaps.len() as u32);
                for s in snaps {
                    w = w.str(&s.name).u64(s.generation);
                }
                w.done()
            }
            p::STATFS => {
                let s = fs.statfs();
                W::new(p::OK).u64(s.total_blocks).u64(s.free_blocks).u64(s.generation).u64(s.snapshots as u64).done()
            }
            p::FSCK => match fs.fsck() {
                Ok(rep) => {
                    let mut w = W::new(p::OK)
                        .u64(rep.generation)
                        .u64(rep.files)
                        .u64(rep.dirs)
                        .u64(rep.blocks_live)
                        .u64(rep.blocks_used_total)
                        .u8(rep.fallback_superblock_valid as u8)
                        .u32(rep.errors.len() as u32);
                    for e in &rep.errors {
                        w = w.str(e);
                    }
                    w.done()
                }
                Err(e) => p::err(&serr(e)),
            },
            _ => p::err("unknown operation"),
        }
    }
}

fn main(mut s: Startup) -> i64 {
    let ctl = Channel(s.take(0));
    let mut disks = Vec::new();
    for i in 0..s.arg as usize {
        if let Some(c) = Conn::new(Channel(s.take(1 + i))) {
            println!("fsd: disk {}: {} MiB{}", i, c.sectors / 2048, if c.read_only { " (read-only)" } else { "" });
            disks.push(Rc::new(RefCell::new(c)));
        }
    }
    let mut srv = Server { disks, strata: None, strata_part: (0, 0), fat: None, ctl };
    srv.mount_all();
    let mut clients: Vec<Channel> = Vec::new();
    loop {
        let mut items: Vec<WaitItem> = Vec::new();
        items.push(WaitItem { handle: srv.ctl.0.raw(), signals: SIG_READABLE, ..Default::default() });
        for c in &clients {
            items.push(WaitItem { handle: c.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() });
        }
        let Ok(k) = lumen_rt::wait_many(&mut items, FOREVER) else { continue };
        if k == 0 {
            if let Ok(m) = srv.ctl.try_recv() {
                let mut r = R::new(&m.data);
                match r.u8() {
                    Some(FSD_NEW_CLIENT) => clients.extend(m.handles.into_iter().map(Channel)),
                    Some(FSD_DISK) => {
                        let idx = r.u32().unwrap_or(u32::MAX) as usize;
                        if let (Some(d), Some(h)) = (srv.disks.get(idx), m.handles.into_iter().next()) {
                            d.borrow_mut().attach(Channel(h));
                            println!("fsd: disk {} reconnected (idle)", idx);
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }
        let c = &clients[k - 1];
        match c.try_recv() {
            Ok(m) => {
                let reply = srv.handle(&m.data);
                let _ = clients[k - 1].send(&reply, Vec::new());
            }
            Err(_) => {
                clients.remove(k - 1);
            }
        }
    }
}
