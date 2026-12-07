//! `update`: signed A/B system updates (ADR-012).
//!
//! `update apply FILE` verifies a `kind=system` package, writes its kernel, initfs and signed
//! slot manifest into the preallocated files of the slot that is *not* running, then marks that
//! slot pending. The loader tries it up to 3 times; init confirms a healthy boot; otherwise the
//! loader rolls back by itself.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use lumen_proto::W;
use lumen_proto::fs as p;

use crate::Shell;

const CFG: &str = "/boot/lumen/boot.cfg";

fn running_slot() -> char {
    let info = lumen_rt::sys_info();
    let cmd = core::str::from_utf8(&info.cmdline[..info.cmdline_len as usize]).unwrap_or("");
    cmd.split_whitespace().find_map(|t| t.strip_prefix("slot=")).and_then(|s| s.chars().next()).unwrap_or('a')
}

fn cfg_bytes(active: char, pending: Option<char>, tries: u32) -> Vec<u8> {
    let p = pending.map_or(String::from("none"), String::from);
    let mut v = format!("active={active}\npending={p}\ntries={tries}\n").into_bytes();
    v.resize(511, b' ');
    v.push(b'\n');
    v
}

impl Shell {
    fn boot_write(&self, path: &str, data: &[u8]) -> Result<(), String> {
        let mut off = 0usize;
        for c in data.chunks(60_000) {
            self.fs_call(W::new(p::WRITE).str(path).u64(off as u64).bytes(c).done())?;
            off += c.len();
        }
        Ok(())
    }

    fn boot_size(&self, path: &str) -> Result<u64, String> {
        let st = self.fs_call(W::new(p::STAT).str(path).done())?;
        let mut r = p::result(&st)?;
        let _ = r.u8();
        Ok(r.u64().unwrap_or(0))
    }

    fn slot_version(&self, slot: char) -> String {
        let m = self.read_file(&format!("/boot/lumen/slot-{slot}/manifest")).unwrap_or_default();
        let t = String::from_utf8_lossy(&m).into_owned();
        t.lines().find_map(|l| l.strip_prefix("version=")).map(String::from).unwrap_or_else(|| "-".into())
    }

    pub(crate) fn update(&mut self, args: &[&str]) -> Result<String, String> {
        let running = running_slot();
        let other = if running == 'a' { 'b' } else { 'a' };
        match args.get(1).copied() {
            Some("status") | None => {
                let cfg = self.read_file(CFG).unwrap_or_default();
                let cfg = String::from_utf8_lossy(&cfg).into_owned();
                let line = cfg.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
                Ok(format!(
                    "running slot {running} (version {}); other slot {other} (version {})\nboot.cfg: {line}",
                    self.slot_version(running),
                    self.slot_version(other)
                ))
            }
            Some("apply") => {
                let path = self.abs(args.get(2).ok_or("update apply FILE")?);
                let data = self.read_file(&path)?;
                let keys = crate::pkg::trusted();
                let pk = lumen_lpk::open(&data, &keys).map_err(|e| format!("{path}: REJECTED: {e}"))?;
                if pk.manifest.kind() != "system" {
                    return Err(format!("{path}: not a system update (kind {})", pk.manifest.kind()));
                }
                let need = |f: &str| pk.file(f).ok_or_else(|| format!("{path}: missing {f}"));
                let (kernel, initfs, m, sig) =
                    (need("kernel.elf")?, need("initfs")?, need("slot.manifest")?, need("slot.manifest.sig")?);
                if !keys.iter().any(|k| lumen_lpk::verify(m, sig, k)) {
                    return Err(format!("{path}: slot manifest signature does not verify"));
                }
                let dir = format!("/boot/lumen/slot-{other}");
                for (f, d) in [("kernel.elf", kernel), ("initfs", initfs), ("manifest", m), ("manifest.sig", sig)] {
                    let cap = self.boot_size(&format!("{dir}/{f}"))?;
                    if d.len() as u64 > cap {
                        return Err(format!("{f}: {} bytes does not fit the slot's {cap}", d.len()));
                    }
                }
                // Mark nothing pending while the slot is being rewritten.
                self.boot_write(CFG, &cfg_bytes(running, None, 0))?;
                self.boot_write(&format!("{dir}/kernel.elf"), kernel)?;
                self.boot_write(&format!("{dir}/initfs"), initfs)?;
                let mut mp = m.to_vec();
                mp.resize(self.boot_size(&format!("{dir}/manifest"))? as usize, 0);
                self.boot_write(&format!("{dir}/manifest"), &mp)?;
                self.boot_write(&format!("{dir}/manifest.sig"), sig)?;
                self.boot_write(CFG, &cfg_bytes(running, Some(other), 0))?;
                Ok(format!(
                    "update {} version {} written to slot {other}; it will be tried at the next boot (up to 3 attempts, then automatic rollback)",
                    pk.manifest.name(),
                    pk.manifest.version()
                ))
            }
            Some("rollback") => {
                if self.slot_version(other) == "-" {
                    return Err(format!("slot {other} holds no system"));
                }
                self.boot_write(CFG, &cfg_bytes(running, Some(other), 0))?;
                Ok(format!("slot {other} (version {}) will be tried at the next boot", self.slot_version(other)))
            }
            _ => Err("usage: update status | apply FILE | rollback".into()),
        }
    }
}
