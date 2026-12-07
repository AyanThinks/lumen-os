//! init: PID 1, the capability broker and service supervisor.
//!
//! init is the only process holding the root resource. It derives a minimal capability set for
//! every service: the PS/2 driver gets two I/O ports and one IRQ; each disk driver gets its
//! device's BAR windows and one MSI; the terminal gets the framebuffer; the shell gets nothing
//! but channels. When a driver dies, init starts a fresh instance with the same capabilities and
//! hands the file server a new channel to it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use lumen_proto::{R, W, init as ctl};
use lumen_rt::{
    Channel, FOREVER, Handle, IoPorts, Irq, MsiInfo, Process, Root, SIG_PEER_CLOSED, SIG_READABLE, SIG_TERMINATED,
    Startup, Vmo, WaitItem, deadline_after, println,
};

lumen_rt::entry!(main);

/// fsd control messages (init → fsd).
pub const FSD_NEW_CLIENT: u8 = 10;
pub const FSD_DISK: u8 = 11;
/// prism control messages (init → prism).
pub const PRISM_NEW_CLIENT: u8 = 10;

fn tar_find<'a>(tar: &'a [u8], path: &str) -> Option<&'a [u8]> {
    let mut off = 0usize;
    while off + 512 <= tar.len() {
        let h = &tar[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            return None;
        }
        let field = |r: core::ops::Range<usize>| {
            let f = &h[r];
            let n = f.iter().position(|&b| b == 0).unwrap_or(f.len());
            core::str::from_utf8(&f[..n]).unwrap_or("")
        };
        let size = usize::from_str_radix(field(124..136).trim(), 8).ok()?;
        let name = field(0..100).trim_start_matches("./");
        if name == path.trim_start_matches('/') {
            return tar.get(off + 512..off + 512 + size);
        }
        off += 512 + size.div_ceil(512) * 512;
    }
    None
}

struct Pci(IoPorts);

impl Pci {
    fn addr(b: u8, d: u8, f: u8, off: u16) -> u32 {
        0x8000_0000 | (b as u32) << 16 | (d as u32) << 11 | (f as u32) << 8 | (off as u32 & 0xFC)
    }
    fn r32(&self, b: u8, d: u8, f: u8, off: u16) -> u32 {
        self.0.outl(0xCF8, Self::addr(b, d, f, off));
        self.0.inl(0xCFC)
    }
    fn w32(&self, b: u8, d: u8, f: u8, off: u16, v: u32) {
        self.0.outl(0xCF8, Self::addr(b, d, f, off));
        self.0.outl(0xCFC, v);
    }
}

struct PciDev {
    bus: u8,
    dev: u8,
    func: u8,
    vendor: u16,
    device: u16,
    class: u32,
    cfg: Vec<u8>,
    /// (BAR index, physical address, size) for memory BARs.
    bars: Vec<(u8, u64, u64)>,
}

fn scan(pci: &Pci) -> Vec<PciDev> {
    let mut out = Vec::new();
    for dev in 0..32u8 {
        for func in 0..8u8 {
            let id = pci.r32(0, dev, func, 0);
            if id & 0xFFFF == 0xFFFF {
                if func == 0 {
                    break;
                }
                continue;
            }
            let mut cfg = Vec::with_capacity(256);
            for o in (0..256u16).step_by(4) {
                cfg.extend_from_slice(&pci.r32(0, dev, func, o).to_le_bytes());
            }
            let class = pci.r32(0, dev, func, 8) >> 8;
            let header_type = cfg[0x0E];
            let mut bars = Vec::new();
            if header_type & 0x7F == 0 {
                let cmd = pci.r32(0, dev, func, 4);
                pci.w32(0, dev, func, 4, cmd & !0x3); // decode off while sizing
                let mut i = 0u8;
                while i < 6 {
                    let off = 0x10 + 4 * i as u16;
                    let orig = pci.r32(0, dev, func, off);
                    if orig & 1 != 0 || orig == 0 {
                        i += 1;
                        continue; // I/O BAR or unused
                    }
                    let is64 = (orig >> 1) & 3 == 2;
                    pci.w32(0, dev, func, off, 0xFFFF_FFFF);
                    let lo = pci.r32(0, dev, func, off);
                    pci.w32(0, dev, func, off, orig);
                    let (mut size, mut addr) = ((!(lo & !0xF)).wrapping_add(1) as u64, (orig & !0xF) as u64);
                    if is64 {
                        let orig_hi = pci.r32(0, dev, func, off + 4);
                        pci.w32(0, dev, func, off + 4, 0xFFFF_FFFF);
                        let hi = pci.r32(0, dev, func, off + 4);
                        pci.w32(0, dev, func, off + 4, orig_hi);
                        let mask = ((hi as u64) << 32) | (lo & !0xF) as u64;
                        size = (!mask).wrapping_add(1);
                        addr |= (orig_hi as u64) << 32;
                    }
                    if size != 0 && addr != 0 {
                        bars.push((i, addr, size));
                    }
                    i += if is64 { 2 } else { 1 };
                }
                pci.w32(0, dev, func, 4, cmd);
            }
            out.push(PciDev { bus: 0, dev, func, vendor: id as u16, device: (id >> 16) as u16, class, cfg, bars });
            if func == 0 && header_type & 0x80 == 0 {
                break;
            }
        }
    }
    out
}

/// Turn on memory decoding and bus mastering, turn off INTx, enable MSI-X.
fn enable_msix(pci: &Pci, d: &PciDev) {
    let cmd = pci.r32(d.bus, d.dev, d.func, 4);
    pci.w32(d.bus, d.dev, d.func, 4, (cmd & 0xFFFF) | 0x2 | 0x4 | 0x400);
    let mut p = d.cfg[0x34] as usize;
    for _ in 0..48 {
        if !(0x40..256).contains(&p) {
            break;
        }
        if d.cfg[p] == 0x11 {
            let v = pci.r32(d.bus, d.dev, d.func, p as u16);
            let ctrl = ((v >> 16) | 0x8000) & !0x4000;
            pci.w32(d.bus, d.dev, d.func, p as u16, (v & 0xFFFF) | (ctrl << 16));
        }
        p = d.cfg[p + 1] as usize;
    }
}

struct Disk {
    name: String,
    desc: Vec<u8>,
    bars: Vec<Vmo>,
    irq: Option<(Irq, MsiInfo)>,
    proc_: Option<Process>,
    restarts: u32,
}

struct Init {
    tar: &'static [u8],
    root: Root,
    /// init's own file-server channel (installed apps, boot health).
    fs: Option<Channel>,
}

impl Init {
    fn image(&self, path: &str) -> Result<Vmo, String> {
        let data = tar_find(self.tar, path).ok_or_else(|| format!("{path} not in initfs"))?;
        let v = Vmo::create(data.len().max(1) as u64).map_err(|e| format!("{e}"))?;
        v.write(0, data).map_err(|e| format!("{e}"))?;
        Ok(v)
    }

    fn fs_read(&self, path: &str) -> Result<Vec<u8>, String> {
        use lumen_proto::fs as p;
        let fs = self.fs.as_ref().ok_or("no file server")?;
        let call = |req: Vec<u8>| -> Result<Vec<u8>, String> {
            let m = fs.call(&req, Vec::new()).map_err(|e| format!("{e}"))?;
            p::result(&m.data)?;
            Ok(m.data)
        };
        let st = call(W::new(p::STAT).str(path).done())?;
        let mut r = p::result(&st)?;
        let _dir = r.u8();
        let size = r.u64().unwrap_or(0);
        let mut out = Vec::new();
        while (out.len() as u64) < size {
            let d = call(W::new(p::READ).str(path).u64(out.len() as u64).u32(60_000).done())?;
            let mut r = p::result(&d)?;
            let chunk = r.bytes().unwrap_or(&[]);
            if chunk.is_empty() {
                break;
            }
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }

    /// Spawn an installed app from `/apps/<name>` (its ELF was signature-checked at install).
    fn spawn_installed(&self, name: &str, handles: Vec<Handle>) -> Result<Process, String> {
        let manifest = self.fs_read(&format!("/apps/{name}/manifest")).map_err(|_| String::from("not an app"))?;
        let text = core::str::from_utf8(&manifest).map_err(|_| String::from("bad manifest"))?;
        let program = text
            .lines()
            .find_map(|l| l.strip_prefix("program="))
            .filter(|p| !p.contains("..") && !p.starts_with('/'))
            .ok_or("manifest names no program")?;
        let elf = self.fs_read(&format!("/apps/{name}/{program}"))?;
        let v = Vmo::create(elf.len().max(1) as u64).map_err(|e| format!("{e}"))?;
        v.write(0, &elf).map_err(|e| format!("{e}"))?;
        Process::spawn(name, &v, handles, 0).map_err(|e| format!("spawn {name}: {e}"))
    }

    fn spawn(&self, name: &str, path: &str, handles: Vec<Handle>, arg: u64) -> Result<Process, String> {
        let img = self.image(path)?;
        Process::spawn(name, &img, handles, arg).map_err(|e| format!("spawn {name}: {e}"))
    }

    /// Start a disk driver instance; returns the channel end for its client.
    fn start_disk(&self, d: &mut Disk) -> Result<Channel, String> {
        let (ctl_init, ctl_drv) = Channel::create().map_err(|e| format!("{e}"))?;
        let (svc_drv, svc_client) = Channel::create().map_err(|e| format!("{e}"))?;
        let p = self.spawn(&d.name, "bin/virtio-blk", alloc::vec![ctl_drv.0, svc_drv.0], 0)?;
        let mut handles: Vec<Handle> =
            d.bars.iter().map(|v| v.0.dup_same()).collect::<Result<_, _>>().map_err(|e| format!("{e}"))?;
        let mut msg = d.desc.clone();
        if let Some((irq, info)) = &d.irq {
            handles.push(irq.0.dup_same().map_err(|e| format!("{e}"))?);
            msg = W(msg).u8(1).u64(info.address).u32(info.data).done();
        } else {
            msg.push(0);
        }
        ctl_init.send(&msg, handles).map_err(|e| format!("{e}"))?;
        d.proc_ = Some(p);
        Ok(svc_client)
    }
}

fn selftest(init: &Init) -> bool {
    let mut codes = [0i64; 3];
    for (mode, code) in codes.iter_mut().enumerate() {
        let name = ["selftest", "selftest-snoop", "selftest-priv"][mode];
        match init.spawn(name, "bin/selftest", Vec::new(), mode as u64) {
            Ok(p) => *code = p.wait_exit(deadline_after(10_000)).unwrap_or(i64::MIN),
            Err(e) => {
                println!("init: {}", e);
                return false;
            }
        }
    }
    let ok = codes == [0, -114, -113];
    println!(
        "init: selftest {}: well-behaved={} snoop={} (#PF) priv={} (#GP)",
        if ok { "passed, user isolation verified" } else { "FAILED" },
        codes[0],
        codes[1],
        codes[2]
    );
    ok
}

fn main(mut s: Startup) -> i64 {
    let root = Root(s.take(0));
    let initfs = Vmo(s.take(1));
    let Ok(map) = initfs.map(false) else { return 1 };
    let mut init = Init { tar: map.leak(), root, fs: None };
    let test = lumen_rt::cmdline_has("test");
    println!("init: started (pid 1), initfs {} KiB", init.tar.len() / 1024);
    if let Some(rel) = tar_find(init.tar, "etc/release") {
        println!("init: release {}", core::str::from_utf8(rel).unwrap_or("?").trim());
    }

    let selftest_ok = selftest(&init);
    if !selftest_ok && test {
        init.root.exit_qemu(false);
    }

    // ── devices ──
    let Ok(pci_ports) = init.root.ioports(0xCF8, 8) else { return 2 };
    let pci = Pci(pci_ports);
    let devs = scan(&pci);
    for d in &devs {
        println!("init: pci 00:{:02x}.{} {:04x}:{:04x} class {:06x}", d.dev, d.func, d.vendor, d.device, d.class);
    }
    let mut disks = Vec::new();
    for d in devs.iter().filter(|d| d.vendor == 0x1AF4 && (d.device == 0x1042 || d.device == 0x1001)) {
        enable_msix(&pci, d);
        let mut bars = Vec::new();
        let mut desc = W::new(1).bytes(&d.cfg).u8(d.bars.len() as u8).done();
        for &(i, phys, size) in &d.bars {
            match init.root.mmio(phys, size) {
                Ok(v) => {
                    bars.push(v);
                    desc = W(desc).u8(i).done();
                }
                Err(e) => println!("init: BAR{} of 00:{:02x}: {}", i, d.dev, e),
            }
        }
        // Patch the BAR count to what we actually mapped.
        let n = bars.len() as u8;
        let pos = 1 + 4 + 256;
        desc[pos] = n;
        let irq = init.root.msi().ok();
        disks.push(Disk { name: format!("blk{}", disks.len()), desc, bars, irq, proc_: None, restarts: 0 });
    }
    let mut disk_channels = Vec::new();
    for d in disks.iter_mut() {
        match init.start_disk(d) {
            Ok(c) => disk_channels.push(c.0),
            Err(e) => println!("init: {}", e),
        }
    }

    // ── file server ──
    let (fsd_ctl, fsd_ctl_remote) = Channel::create().unwrap();
    let mut fsd_handles = alloc::vec![fsd_ctl_remote.0];
    let ndisks = disk_channels.len() as u64;
    fsd_handles.extend(disk_channels);
    let _fsd = init.spawn("fsd", "bin/fsd", fsd_handles, ndisks).map_err(|e| println!("init: {}", e));
    if let Ok((mine, theirs)) = Channel::create()
        && fsd_ctl.send(&[FSD_NEW_CLIENT], alloc::vec![theirs.0]).is_ok()
    {
        init.fs = Some(mine);
    }
    let init = init;

    // ── input, display server, terminal, shell ──
    let (input_drv, input_prism) = Channel::create().unwrap();
    let ps2 = (|| -> Result<Process, String> {
        let p60 = init.root.ioports(0x60, 1).map_err(|e| format!("{e}"))?;
        let p64 = init.root.ioports(0x64, 1).map_err(|e| format!("{e}"))?;
        let irq = init.root.isa_irq(1).map_err(|e| format!("{e}"))?;
        let mouse = init.root.isa_irq(12).map_err(|e| format!("{e}"))?;
        init.spawn("ps2", "bin/ps2", alloc::vec![p60.0, p64.0, irq.0, input_drv.0, mouse.0], 0)
    })();
    if let Err(e) = &ps2 {
        println!("init: ps2: {}", e);
    }
    let (prism_ctl, prism_ctl_remote) = Channel::create().unwrap();
    let prism = (|| -> Result<Process, String> {
        let fb = init.root.framebuffer().map_err(|e| format!("{e}"))?;
        let (fs_client, fs_server) = Channel::create().map_err(|e| format!("{e}"))?;
        fsd_ctl.send(&[FSD_NEW_CLIENT], alloc::vec![fs_server.0]).map_err(|e| format!("{e}"))?;
        init.spawn("prism", "bin/prism", alloc::vec![fb.0, input_prism.0, prism_ctl_remote.0, fs_client.0], 0)
    })();
    if let Err(e) = &prism {
        println!("init: prism: {}", e);
    }
    let (con_term, con_sh) = Channel::create().unwrap();
    let term = (|| -> Result<Process, String> {
        let (disp_client, disp_server) = Channel::create().map_err(|e| format!("{e}"))?;
        prism_ctl.send(&[PRISM_NEW_CLIENT], alloc::vec![disp_server.0]).map_err(|e| format!("{e}"))?;
        let serial = init.root.ioports(0x3F8, 8).map_err(|e| format!("{e}"))?;
        init.spawn("term", "bin/term", alloc::vec![disp_client.0, con_term.0, serial.0], 0)
    })();
    if let Err(e) = &term {
        println!("init: term: {}", e);
    }
    let mut sh_ctl = None;
    let mut sh_proc = None;
    let mut con_sh = Some(con_sh);
    let start_sh = |con: Channel, fsd_ctl: &Channel| -> Result<(Process, Channel), String> {
        let (fs_client, fs_server) = Channel::create().map_err(|e| format!("{e}"))?;
        fsd_ctl.send(&[FSD_NEW_CLIENT], alloc::vec![fs_server.0]).map_err(|e| format!("{e}"))?;
        let (ctl_init, ctl_sh) = Channel::create().map_err(|e| format!("{e}"))?;
        let p = init.spawn("sh", "bin/sh", alloc::vec![con.0, fs_client.0, ctl_sh.0], 0)?;
        Ok((p, ctl_init))
    };
    match start_sh(con_sh.take().unwrap(), &fsd_ctl) {
        Ok((p, c)) => {
            sh_proc = Some(p);
            sh_ctl = Some(c);
        }
        Err(e) => println!("init: sh: {}", e),
    }
    println!("init: system up ({} disk(s)); supervising", disks.len());
    let healthy = selftest_ok && prism.is_ok() && init.fs_read("/etc/hostname").is_ok();
    confirm_boot(&init, healthy);
    if lumen_rt::cmdline_has("bench") {
        run_benchmarks(&init);
    }
    // Apps launched on Prism's behalf: (process, channels init keeps open for them).
    let mut apps: Vec<(Process, Vec<Channel>)> = Vec::new();
    let mut extra_sh: Vec<Channel> = Vec::new();

    // ── supervision loop ──
    loop {
        let mut items = Vec::new();
        let mut who = Vec::new();
        if let Some(c) = &sh_ctl {
            items.push(WaitItem { handle: c.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() });
            who.push(usize::MAX);
        }
        for (i, d) in disks.iter().enumerate() {
            if let Some(p) = &d.proc_ {
                items.push(WaitItem { handle: p.0.raw(), signals: SIG_TERMINATED, ..Default::default() });
                who.push(i);
            }
        }
        items.push(WaitItem { handle: fsd_ctl.0.raw(), signals: SIG_PEER_CLOSED, ..Default::default() });
        who.push(usize::MAX - 1);
        items.push(WaitItem { handle: prism_ctl.0.raw(), signals: SIG_READABLE, ..Default::default() });
        who.push(usize::MAX - 2);
        for (k, c) in extra_sh.iter().enumerate() {
            items.push(WaitItem { handle: c.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() });
            who.push(usize::MAX - 16 - k);
        }
        for (k, (p, _)) in apps.iter().enumerate() {
            items.push(WaitItem { handle: p.0.raw(), signals: SIG_TERMINATED, ..Default::default() });
            who.push(usize::MAX - 1024 - k);
        }
        let Ok(k) = lumen_rt::wait_many(&mut items, FOREVER) else { continue };
        match who[k] {
            usize::MAX => {
                let c = sh_ctl.as_ref().unwrap();
                match c.try_recv() {
                    Ok(m) => {
                        let reply = if m.data.first() == Some(&ctl::LAUNCH) {
                            sh_launch(&init, &prism_ctl, &fsd_ctl, &m.data, &mut apps, &mut extra_sh)
                        } else if m.data.first() == Some(&ctl::SPAWN) {
                            sh_spawn(&init, &fsd_ctl, m, &mut apps)
                        } else {
                            handle_ctl(&init, &m.data, &mut disks)
                        };
                        let _ = c.send(&reply, Vec::new());
                    }
                    Err(_) => {
                        // The shell exited: it will not be restarted without a console.
                        println!("init: shell exited");
                        sh_ctl = None;
                        let _ = sh_proc.take();
                    }
                }
            }
            x if x == usize::MAX - 1 => {
                println!("init: file server exited");
                lumen_rt::sleep_ms(1000);
            }
            x if x == usize::MAX - 2 => {
                while let Ok(m) = prism_ctl.try_recv() {
                    let mut r = R::new(&m.data);
                    if r.u8() != Some(ctl::LAUNCH) {
                        continue;
                    }
                    let (prog, arg) = (r.string().unwrap_or_default(), r.string().unwrap_or_default());
                    match launch(&init, &prism_ctl, &fsd_ctl, &prog, &arg) {
                        Ok((p, keep, sh)) => {
                            let pid = p.info().map_or(0, |i| i.pid);
                            println!("init: launched {} (pid {})", prog, pid);
                            apps.push((p, keep));
                            extra_sh.extend(sh);
                        }
                        Err(e) => println!("init: launch {}: {}", prog, e),
                    }
                }
            }
            x if x >= usize::MAX - 1024 - apps.len() && x <= usize::MAX - 1024 => {
                let (p, _) = apps.remove(usize::MAX - 1024 - x);
                let code = p.info().map_or(0, |i| i.exit_code);
                println!("init: app {} exited (code {})", p.info().map_or(0, |i| i.pid), code);
            }
            x if x >= usize::MAX - 16 - extra_sh.len() && x <= usize::MAX - 16 => {
                let k = usize::MAX - 16 - x;
                match extra_sh[k].try_recv() {
                    Ok(m) => {
                        let reply = if m.data.first() == Some(&ctl::LAUNCH) {
                            let mut more = Vec::new();
                            let r = sh_launch(&init, &prism_ctl, &fsd_ctl, &m.data, &mut apps, &mut more);
                            extra_sh.extend(more);
                            r
                        } else if m.data.first() == Some(&ctl::SPAWN) {
                            sh_spawn(&init, &fsd_ctl, m, &mut apps)
                        } else {
                            handle_ctl(&init, &m.data, &mut disks)
                        };
                        let _ = extra_sh[k].send(&reply, Vec::new());
                    }
                    Err(_) => {
                        extra_sh.remove(k);
                    }
                }
            }
            i => {
                let d = &mut disks[i];
                let code = d.proc_.as_ref().and_then(|p| p.info().ok()).map_or(0, |inf| inf.exit_code);
                d.proc_ = None;
                d.restarts += 1;
                println!("init: driver {} exited (code {}); restarting (restart #{})", d.name, code, d.restarts);
                match init.start_disk(d) {
                    Ok(chan) => {
                        let msg = W::new(FSD_DISK).u32(i as u32).done();
                        if let Err(e) = fsd_ctl.send(&msg, alloc::vec![chan.0]) {
                            println!("init: cannot hand new {} to fsd: {}", d.name, e);
                        }
                    }
                    Err(e) => println!("init: restart of {} failed: {}", d.name, e),
                }
            }
        }
    }
}

/// A/B updates: if this boot is the trial of a pending slot and the system is healthy, make it
/// the active slot (ADR-012). The loader counts attempts; an unconfirmed slot is rolled back.
fn confirm_boot(init: &Init, healthy: bool) {
    let info = lumen_rt::sys_info();
    let cmd = core::str::from_utf8(&info.cmdline[..info.cmdline_len as usize]).unwrap_or("");
    let Some(slot) = cmd.split_whitespace().find_map(|t| t.strip_prefix("slot=")) else { return };
    let Ok(cfg) = init.fs_read("/boot/lumen/boot.cfg") else {
        println!("init: running slot {} (no boot.cfg)", slot);
        return;
    };
    let text = String::from_utf8_lossy(&cfg).into_owned();
    let get = |k: &str| text.lines().find_map(|l| l.trim().strip_prefix(k)).map(String::from).unwrap_or_default();
    let (active, pending, tries) = (get("active="), get("pending="), get("tries="));
    if pending != slot {
        println!("init: running slot {} (active {})", slot, active);
        return;
    }
    if !healthy {
        println!("init: trial of slot {} is NOT healthy; not confirming (attempt {})", slot, tries);
        return;
    }
    let mut new = format!("active={slot}\npending=none\ntries=0\n").into_bytes();
    new.resize(511, b' ');
    new.push(b'\n');
    let Some(fs) = init.fs.as_ref() else { return };
    let req = W::new(lumen_proto::fs::WRITE).str("/boot/lumen/boot.cfg").u64(0).bytes(&new).done();
    match fs.call(&req, Vec::new()).map(|m| lumen_proto::fs::result(&m.data).map(|_| ())) {
        Ok(Ok(())) => println!("init: slot {} healthy after trial {}: confirmed as the active slot", slot, tries),
        Ok(Err(e)) => println!("init: cannot confirm slot {}: {}", slot, e),
        Err(e) => println!("init: cannot confirm slot {}: {}", slot, e),
    }
}

/// `bench` on the command line: IPC round trips (client + echo server) and spawn+exit timing.
fn run_benchmarks(init: &Init) {
    let Ok((a, b)) = Channel::create() else { return };
    let echo = init.spawn("bench-echo", "bin/bench", alloc::vec![b.0], 1);
    match init.spawn("bench-ipc", "bin/bench", alloc::vec![a.0], 0) {
        Ok(p) => {
            let _ = p.wait_exit(deadline_after(600_000));
        }
        Err(e) => println!("init: bench: {}", e),
    }
    if let Ok(e) = echo {
        let _ = e.kill();
    }
    let mut times = Vec::new();
    for _ in 0..20 {
        let t0 = lumen_rt::clock_ms();
        if let Ok(p) = init.spawn("bench-spawn", "bin/bench", Vec::new(), 2) {
            let _ = p.wait_exit(deadline_after(10_000));
            times.push(lumen_rt::clock_ms() - t0);
        }
    }
    times.sort_unstable();
    if !times.is_empty() {
        println!(
            "init: bench: spawn+exit n={} p50={} ms max={} ms (includes copying the ELF out of the initfs)",
            times.len(),
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }
}

/// Programs Prism may ask for (anything else is refused).
const APPS: [&str; 5] = ["calc", "text", "files", "settings", "taskmgr"];

type Launched = (Process, Vec<Channel>, Option<Channel>);

/// Start an app with exactly: a display channel (registered with Prism), a file-server channel,
/// and an args channel holding one message. The terminal gets a fresh shell instead of args.
fn launch(init: &Init, prism_ctl: &Channel, fsd_ctl: &Channel, prog: &str, arg: &str) -> Result<Launched, String> {
    let err = |e: lumen_rt::Error| format!("{e}");
    let (disp_client, disp_server) = Channel::create().map_err(err)?;
    prism_ctl.send(&[PRISM_NEW_CLIENT], alloc::vec![disp_server.0]).map_err(err)?;
    if prog == "terminal" {
        let (con_term, con_sh) = Channel::create().map_err(err)?;
        let (fs_client, fs_server) = Channel::create().map_err(err)?;
        fsd_ctl.send(&[FSD_NEW_CLIENT], alloc::vec![fs_server.0]).map_err(err)?;
        let (ctl_init, ctl_sh) = Channel::create().map_err(err)?;
        let sh = init.spawn("sh", "bin/sh", alloc::vec![con_sh.0, fs_client.0, ctl_sh.0], 0)?;
        let term = init.spawn("term", "bin/term", alloc::vec![disp_client.0, con_term.0], 1)?;
        // The shell exits when its console (the terminal) closes; its handle is not needed.
        core::mem::forget(sh);
        return Ok((term, Vec::new(), Some(ctl_init)));
    }
    let (fs_client, fs_server) = Channel::create().map_err(err)?;
    fsd_ctl.send(&[FSD_NEW_CLIENT], alloc::vec![fs_server.0]).map_err(err)?;
    let (args_init, args_app) = Channel::create().map_err(err)?;
    args_init.send(&W::default().str(arg).done(), Vec::new()).map_err(err)?;
    let handles = alloc::vec![disp_client.0, fs_client.0, args_app.0];
    let p = if APPS.contains(&prog) {
        init.spawn(prog, &format!("bin/{prog}"), handles, 0)?
    } else if !prog.is_empty() && prog.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        init.spawn_installed(prog, handles)?
    } else {
        return Err(String::from("not an app"));
    };
    Ok((p, alloc::vec![args_init], None))
}

/// `win` / `linux` from a shell: run a foreign binary with only an output channel (and, for the
/// Windows loader, a file-server channel).
fn sh_spawn(init: &Init, fsd_ctl: &Channel, m: lumen_rt::Message, apps: &mut Vec<(Process, Vec<Channel>)>) -> Vec<u8> {
    let mut r = R::new(&m.data);
    let _ = r.u8();
    let (kind, path, cmdline) =
        (r.string().unwrap_or_default(), r.string().unwrap_or_default(), r.string().unwrap_or_default());
    let Some(out) = m.handles.into_iter().next() else { return W::new(ctl::ERR).str("no output channel").done() };
    let res = (|| -> Result<Process, String> {
        let err = |e: lumen_rt::Error| format!("{e}");
        match kind.as_str() {
            "win" => {
                let (fs_client, fs_server) = Channel::create().map_err(err)?;
                fsd_ctl.send(&[FSD_NEW_CLIENT], alloc::vec![fs_server.0]).map_err(err)?;
                let (args_init, args_app) = Channel::create().map_err(err)?;
                args_init.send(&W::default().str(&path).str(&cmdline).done(), Vec::new()).map_err(err)?;
                let p = init.spawn("winrun", "bin/winrun", alloc::vec![out, fs_client.0, args_app.0], 0)?;
                core::mem::forget(args_init); // keep the queued message readable
                Ok(p)
            }
            "linux" => {
                let elf = init.fs_read(&path)?;
                let v = Vmo::create(elf.len().max(1) as u64).map_err(err)?;
                v.write(0, &elf).map_err(err)?;
                let argv: Vec<&str> = core::iter::once(path.as_str()).chain(cmdline.split_whitespace()).collect();
                Process::spawn_linux(&v, alloc::vec![out], &argv).map_err(err)
            }
            _ => Err(String::from("unknown kind")),
        }
    })();
    match res {
        Ok(p) => {
            let pid = p.info().map_or(0, |i| i.pid);
            apps.push((p, Vec::new()));
            W::new(ctl::OK).str(&format!("{pid}")).done()
        }
        Err(e) => W::new(ctl::ERR).str(&format!("{path}: {e}")).done(),
    }
}

/// `open APP` from a shell: launch and reply.
fn sh_launch(
    init: &Init,
    prism_ctl: &Channel,
    fsd_ctl: &Channel,
    req: &[u8],
    apps: &mut Vec<(Process, Vec<Channel>)>,
    extra_sh: &mut Vec<Channel>,
) -> Vec<u8> {
    let mut r = R::new(req);
    let _ = r.u8();
    let (prog, arg) = (r.string().unwrap_or_default(), r.string().unwrap_or_default());
    match launch(init, prism_ctl, fsd_ctl, &prog, &arg) {
        Ok((p, keep, sh)) => {
            let pid = p.info().map_or(0, |i| i.pid);
            println!("init: launched {} (pid {})", prog, pid);
            apps.push((p, keep));
            extra_sh.extend(sh);
            W::new(ctl::OK).str(&format!("launched {prog} (pid {pid})")).done()
        }
        Err(e) => W::new(ctl::ERR).str(&format!("{prog}: {e}")).done(),
    }
}

fn handle_ctl(init: &Init, req: &[u8], disks: &mut [Disk]) -> Vec<u8> {
    let mut r = R::new(req);
    match r.u8() {
        Some(ctl::PS) => {
            let mut s = String::from("  PID  NAME             STATE      MEM KiB  HANDLES\n");
            for p in lumen_rt::process_list() {
                let state = if p.state == lumen_rt::lumen_abi::syscall::PROC_RUNNING {
                    String::from("running")
                } else {
                    format!("exit {}", p.exit_code)
                };
                s += &format!(
                    "{:>5}  {:<16} {:<10} {:>7}  {:>7}\n",
                    p.pid,
                    lumen_rt::proc_name(&p),
                    state,
                    p.mem_pages * 4,
                    p.handles
                );
            }
            W::new(ctl::OK).str(&s).done()
        }
        Some(ctl::CRASH) => {
            let what = r.string().unwrap_or_default();
            let mut killed = 0;
            for d in disks.iter() {
                if (what == "blk" || what == d.name) && d.proc_.as_ref().is_some_and(|p| p.kill().is_ok()) {
                    killed += 1;
                }
            }
            if killed == 0 {
                return W::new(ctl::ERR).str("no such driver (try: crash blk)").done();
            }
            W::new(ctl::OK).str(&format!("killed {killed} block driver(s); init will restart them")).done()
        }
        Some(ctl::POWEROFF) => {
            println!("init: power off requested");
            let e = init.root.power_off();
            W::new(ctl::ERR).str(&format!("power off failed: {e}")).done()
        }
        _ => W::new(ctl::ERR).str("unknown request").done(),
    }
}
