//! virtio-blk driver (virtio 1.0, modern PCI transport), in user space.
//!
//! Capabilities from init: MMIO windows for the device's BARs, one MSI interrupt, and a channel to
//! its single client (fsd). Data is DMA'd directly into the client's shared, physically contiguous
//! buffer (zero copy). If this process crashes, init masks nothing by hand: the kernel drops the
//! IRQ capability (masking it) and init starts a fresh instance, which resets the device.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};

use lumen_proto::{R, W, blk};
use lumen_rt::{Channel, Irq, Mapping, Startup, Vmo, deadline_after, println};

lumen_rt::entry!(main);

const QSIZE: u16 = 64;
const F_VERSION_1: u64 = 1 << 32;
const F_BLK_RO: u64 = 1 << 5;
const F_BLK_FLUSH: u64 = 1 << 9;
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const DESC_F_NEXT: u16 = 1;
const DESC_F_WRITE: u16 = 2;

struct Mmio(*mut u8);

impl Mmio {
    fn r8(&self, o: usize) -> u8 {
        // SAFETY: offsets come from the device's own capability structures inside a mapped BAR.
        unsafe { core::ptr::read_volatile(self.0.add(o)) }
    }
    fn r16(&self, o: usize) -> u16 {
        // SAFETY: as above.
        unsafe { core::ptr::read_volatile(self.0.add(o) as *const u16) }
    }
    fn r32(&self, o: usize) -> u32 {
        // SAFETY: as above.
        unsafe { core::ptr::read_volatile(self.0.add(o) as *const u32) }
    }
    fn w8(&self, o: usize, v: u8) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(self.0.add(o), v) }
    }
    fn w16(&self, o: usize, v: u16) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(self.0.add(o) as *mut u16, v) }
    }
    fn w32(&self, o: usize, v: u32) {
        // SAFETY: as above.
        unsafe { core::ptr::write_volatile(self.0.add(o) as *mut u32, v) }
    }
    fn w64(&self, o: usize, v: u64) {
        self.w32(o, v as u32);
        self.w32(o + 4, (v >> 32) as u32);
    }
}

struct Device {
    common: Mmio,
    notify: Mmio,
    device_cfg: Mmio,
    queue: Mapping,
    queue_phys: u64,
    req: Mapping,
    req_phys: u64,
    irq: Option<Irq>,
    avail_idx: u16,
    used_seen: u16,
    read_only: bool,
    flush: bool,
}

fn cfg8(c: &[u8], o: usize) -> u8 {
    c.get(o).copied().unwrap_or(0)
}
fn cfg32(c: &[u8], o: usize) -> u32 {
    c.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn fail(msg: &str) -> i64 {
    println!("virtio-blk: {}", msg);
    1
}

fn main(mut s: Startup) -> i64 {
    let ctl = Channel(s.take(0));
    let svc = Channel(s.take(1));
    // Device description from init: PCI config space, BAR windows (as VMO handles), MSI vector.
    let Ok(desc) = ctl.recv() else { return fail("no device description") };
    let mut r = R::new(&desc.data);
    let (Some(_tag), Some(cfg), Some(nbars)) = (r.u8(), r.bytes().map(Vec::from), r.u8()) else {
        return fail("bad description");
    };
    let mut handles = desc.handles.into_iter();
    let mut bars: [Option<Mapping>; 6] = Default::default();
    let mut keep = Vec::new();
    for _ in 0..nbars {
        let (Some(idx), Some(h)) = (r.u8(), handles.next()) else { return fail("bad BAR list") };
        let vmo = Vmo(h);
        match vmo.map(true) {
            Ok(m) => bars[idx as usize % 6] = Some(m),
            Err(e) => return fail(alloc::format!("map BAR{idx}: {e}").as_str()),
        }
        keep.push(vmo);
    }
    let msi = match (r.u8(), r.u64(), r.u32()) {
        (Some(1), Some(addr), Some(data)) => handles.next().map(|h| (Irq(h), addr, data)),
        _ => None,
    };

    // Walk the capability list for the virtio structures and MSI-X.
    let mut caps = [None::<(u8, u32)>; 6];
    let mut notify_mult = 0;
    let mut msix: Option<(u8, u32)> = None;
    let mut p = cfg8(&cfg, 0x34) as usize;
    for _ in 0..48 {
        if p < 0x40 || p >= cfg.len() {
            break;
        }
        match cfg8(&cfg, p) {
            0x09 => {
                let ty = cfg8(&cfg, p + 3) as usize;
                if ty < 6 && caps[ty].is_none() {
                    caps[ty] = Some((cfg8(&cfg, p + 4), cfg32(&cfg, p + 8)));
                }
                if ty == 2 {
                    notify_mult = cfg32(&cfg, p + 16);
                }
            }
            0x11 => {
                let t = cfg32(&cfg, p + 4);
                msix = Some(((t & 7) as u8, t & !7));
            }
            _ => {}
        }
        p = cfg8(&cfg, p + 1) as usize;
    }
    let at = |c: Option<(u8, u32)>| -> Option<Mmio> {
        let (bar, off) = c?;
        bars[bar as usize % 6].as_ref().map(|m| Mmio(m.ptr.wrapping_add(off as usize)))
    };
    let (Some(common), Some(notify), Some(device_cfg)) = (at(caps[1]), at(caps[2]), at(caps[4])) else {
        return fail("virtio capabilities missing (not a modern virtio device?)");
    };

    // Reset and negotiate (virtio 1.0 §3.1).
    common.w8(0x14, 0);
    for _ in 0..1_000_000 {
        if common.r8(0x14) == 0 {
            break;
        }
    }
    common.w8(0x14, 1 | 2); // ACKNOWLEDGE | DRIVER
    let feat = |sel: u32| {
        common.w32(0x00, sel);
        common.r32(0x04) as u64
    };
    let dev_features = feat(0) | (feat(1) << 32);
    if dev_features & F_VERSION_1 == 0 {
        return fail("device lacks VIRTIO_F_VERSION_1");
    }
    let want = dev_features & (F_VERSION_1 | F_BLK_FLUSH | F_BLK_RO);
    common.w32(0x08, 0);
    common.w32(0x0C, want as u32);
    common.w32(0x08, 1);
    common.w32(0x0C, (want >> 32) as u32);
    common.w8(0x14, 1 | 2 | 8); // FEATURES_OK
    if common.r8(0x14) & 8 == 0 {
        return fail("device rejected features");
    }

    // One split virtqueue (desc, avail, used on separate pages of a DMA buffer).
    let Ok(qvmo) = Vmo::create_contiguous(3 * 4096) else { return fail("no DMA memory") };
    let Ok(queue) = qvmo.map(true) else { return fail("map queue") };
    let queue_phys = qvmo.info().map(|i| i.phys).unwrap_or(0);
    let Ok(rvmo) = Vmo::create_contiguous(4096) else { return fail("no DMA memory") };
    let Ok(req) = rvmo.map(true) else { return fail("map req") };
    let req_phys = rvmo.info().map(|i| i.phys).unwrap_or(0);
    common.w16(0x16, 0);
    let qmax = common.r16(0x18);
    if qmax == 0 {
        return fail("queue 0 unavailable");
    }
    let qsize = QSIZE.min(qmax);
    common.w16(0x18, qsize);
    common.w64(0x20, queue_phys);
    common.w64(0x28, queue_phys + 4096);
    common.w64(0x30, queue_phys + 8192);
    common.w16(0x10, 0xFFFF); // no config-change interrupts

    // MSI-X entry 0 → our interrupt; fall back to polling if anything is missing.
    let mut irq = None;
    if let (Some((irq_h, addr, data)), Some((bir, off))) = (msi, msix)
        && let Some(t) = bars[bir as usize % 6].as_ref()
    {
        let e = Mmio(t.ptr.wrapping_add(off as usize));
        e.w32(0, addr as u32);
        e.w32(4, (addr >> 32) as u32);
        e.w32(8, data);
        e.w32(12, 0); // unmask
        common.w16(0x1A, 0);
        if common.r16(0x1A) == 0 {
            irq = Some(irq_h);
        }
    }
    if irq.is_none() {
        common.w16(0x1A, 0xFFFF);
    }
    common.w16(0x1C, 1); // queue_enable
    let notify_off = common.r16(0x1E) as usize * notify_mult as usize;
    common.w8(0x14, 1 | 2 | 8 | 4); // DRIVER_OK

    let mut dev = Device {
        common,
        notify: Mmio(notify.0.wrapping_add(notify_off)),
        device_cfg,
        queue,
        queue_phys,
        req,
        req_phys,
        irq,
        avail_idx: 0,
        used_seen: 0,
        read_only: dev_features & F_BLK_RO != 0,
        flush: dev_features & F_BLK_FLUSH != 0,
    };
    let _ = (&dev.common, dev.queue_phys);
    let sectors = dev.device_cfg.r32(0) as u64 | ((dev.device_cfg.r32(4) as u64) << 32);
    println!(
        "virtio-blk: {} MiB{}, MSI-X {}, flush {}",
        sectors / 2048,
        if dev.read_only { " read-only" } else { "" },
        if dev.irq.is_some() { "on" } else { "off (polling)" },
        dev.flush
    );

    serve(&mut dev, &svc, sectors, qsize)
}

fn serve(dev: &mut Device, svc: &Channel, sectors: u64, qsize: u16) -> i64 {
    let mut client_buf: Option<(Vmo, u64, u64)> = None; // (vmo, phys, size)
    loop {
        let Ok(m) = svc.recv() else {
            println!("virtio-blk: client gone, exiting");
            return 0;
        };
        let mut r = R::new(&m.data);
        let reply = match r.u8() {
            Some(blk::ATTACH) => match m.handles.into_iter().next() {
                Some(h) => {
                    let v = Vmo(h);
                    match v.info() {
                        Ok(i) if i.phys != 0 => {
                            client_buf = Some((v, i.phys, i.size));
                            W::new(blk::OK).done()
                        }
                        _ => W::new(blk::ERR).done(),
                    }
                }
                None => W::new(blk::ERR).done(),
            },
            Some(blk::INFO) => W::new(blk::OK).u64(sectors).u32(512).u8(dev.read_only as u8).done(),
            Some(op @ (blk::READ | blk::WRITE)) => {
                let (lba, count, off) = (r.u64().unwrap_or(0), r.u32().unwrap_or(0), r.u32().unwrap_or(0));
                let len = count as u64 * 512;
                let ok = match &client_buf {
                    Some((_, phys, size))
                        if off as u64 + len <= *size && lba + count as u64 <= sectors && count > 0 =>
                    {
                        if op == blk::WRITE && dev.read_only {
                            false
                        } else {
                            request(
                                dev,
                                qsize,
                                if op == blk::READ { T_IN } else { T_OUT },
                                lba,
                                Some((phys + off as u64, len as u32)),
                            )
                        }
                    }
                    _ => false,
                };
                W::new(if ok { blk::OK } else { blk::ERR }).done()
            }
            Some(blk::FLUSH) => {
                let ok = !dev.flush || request(dev, qsize, T_FLUSH, 0, None);
                W::new(if ok { blk::OK } else { blk::ERR }).done()
            }
            _ => W::new(blk::ERR).done(),
        };
        if svc.send(&reply, Vec::new()).is_err() {
            return 0;
        }
    }
}

/// Submit one request (header, optional data, status) and wait for completion.
fn request(d: &mut Device, qsize: u16, ty: u32, sector: u64, data: Option<(u64, u32)>) -> bool {
    // SAFETY: the request page is ours; the header is 16 bytes at 0, status byte at 64.
    let req = unsafe { d.req.as_mut_slice() };
    req[0..4].copy_from_slice(&ty.to_le_bytes());
    req[4..8].copy_from_slice(&0u32.to_le_bytes());
    req[8..16].copy_from_slice(&sector.to_le_bytes());
    req[64] = 0xFF;
    // SAFETY: the queue pages are ours (desc table at 0, avail at 4096, used at 8192).
    let q = unsafe { d.queue.as_mut_slice() };
    let mut desc = |i: usize, addr: u64, len: u32, flags: u16, next: u16| {
        let o = i * 16;
        q[o..o + 8].copy_from_slice(&addr.to_le_bytes());
        q[o + 8..o + 12].copy_from_slice(&len.to_le_bytes());
        q[o + 12..o + 14].copy_from_slice(&flags.to_le_bytes());
        q[o + 14..o + 16].copy_from_slice(&next.to_le_bytes());
    };
    desc(0, d.req_phys, 16, DESC_F_NEXT, 1);
    match data {
        Some((addr, len)) => {
            desc(1, addr, len, DESC_F_NEXT | if ty == T_IN { DESC_F_WRITE } else { 0 }, 2);
            desc(2, d.req_phys + 64, 1, DESC_F_WRITE, 0);
        }
        None => desc(1, d.req_phys + 64, 1, DESC_F_WRITE, 0),
    }
    let slot = 4096 + 4 + (d.avail_idx % qsize) as usize * 2;
    q[slot..slot + 2].copy_from_slice(&0u16.to_le_bytes());
    fence(Ordering::SeqCst);
    d.avail_idx = d.avail_idx.wrapping_add(1);
    q[4096 + 2..4096 + 4].copy_from_slice(&d.avail_idx.to_le_bytes());
    fence(Ordering::SeqCst);
    d.notify.w16(0, 0);

    let used_idx = |q: &[u8]| u16::from_le_bytes([q[8192 + 2], q[8192 + 3]]);
    let deadline = deadline_after(10_000);
    loop {
        fence(Ordering::SeqCst);
        // SAFETY: re-borrow of our own queue page to observe device writes.
        let q = unsafe { d.queue.as_mut_slice() };
        if used_idx(q) != d.used_seen {
            d.used_seen = d.used_seen.wrapping_add(1);
            break;
        }
        if lumen_rt::clock_ms() > deadline {
            println!("virtio-blk: request timed out");
            return false;
        }
        match &d.irq {
            Some(irq) => {
                let _ = irq.wait(deadline_after(50));
                irq.ack();
            }
            None => lumen_rt::yield_now(),
        }
    }
    // SAFETY: as above.
    let status = unsafe { d.req.as_mut_slice() }[64];
    status == 0
}
