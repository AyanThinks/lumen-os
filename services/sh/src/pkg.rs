//! `pkg`: install, list, remove and roll back signed `.lpk` app packages.
//!
//! Install is atomic on Strata: files go to `/apps/.staging/<name>`, then one rename makes them
//! live. The previous version is kept at `/apps/.prev/<name>` for `pkg rollback`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use lumen_proto::W;
use lumen_proto::fs as p;

use crate::Shell;

/// The system's trusted package/update key, compiled into the (signed, verified) initfs image.
pub fn trusted() -> Vec<lumen_lpk::PublicKey> {
    option_env!("LUMEN_PUBKEY").and_then(lumen_lpk::public_key).into_iter().collect()
}

const CHUNK: usize = 60_000;

impl Shell {
    pub(crate) fn write_big(&self, path: &str, data: &[u8]) -> Result<(), String> {
        let mut chunks = data.chunks(CHUNK);
        self.fs_call(W::new(p::WRITE_FILE).str(path).bytes(chunks.next().unwrap_or(&[])).done())?;
        for c in chunks {
            self.fs_call(W::new(p::APPEND).str(path).bytes(c).done())?;
        }
        Ok(())
    }

    pub(crate) fn exists(&self, path: &str) -> bool {
        self.fs_call(W::new(p::STAT).str(path).done()).is_ok()
    }

    pub(crate) fn mkdir_p(&self, path: &str) {
        let mut cur = String::new();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            cur.push('/');
            cur.push_str(part);
            let _ = self.simple(p::MKDIR, &cur);
        }
    }

    pub(crate) fn rm_rf(&self, path: &str) -> Result<(), String> {
        let st = self.fs_call(W::new(p::STAT).str(path).done())?;
        if p::result(&st).ok().and_then(|mut r| r.u8()) == Some(1) {
            let d = self.fs_call(W::new(p::READ_DIR).str(path).done())?;
            for e in p::decode_entries(&d).unwrap_or_default() {
                self.rm_rf(&format!("{path}/{}", e.name))?;
            }
        }
        self.simple(p::REMOVE, path)
    }

    fn installed(&self, name: &str) -> Option<lumen_lpk::Manifest> {
        let m = self.read_file(&format!("/apps/{name}/manifest")).ok()?;
        lumen_lpk::Manifest::parse(core::str::from_utf8(&m).ok()?).ok()
    }

    pub(crate) fn pkg(&mut self, args: &[&str]) -> Result<String, String> {
        let keys = trusted();
        match args.get(1).copied() {
            Some("verify") | Some("info") => {
                let path = self.abs(args.get(2).ok_or("pkg verify FILE")?);
                let data = self.read_file(&path)?;
                let pk = lumen_lpk::open(&data, &keys).map_err(|e| format!("{path}: REJECTED: {e}"))?;
                let m = &pk.manifest;
                Ok(format!(
                    "{path}: signature OK, {} file(s) verified\n  {} {} (kind {}, program {})",
                    m.files.len(),
                    m.name(),
                    m.version(),
                    m.kind(),
                    m.get("program").unwrap_or("-")
                ))
            }
            Some("install") => {
                let path = self.abs(args.get(2).ok_or("pkg install FILE")?);
                let data = self.read_file(&path)?;
                let pk = lumen_lpk::open(&data, &keys).map_err(|e| format!("{path}: REJECTED: {e}"))?;
                let m = &pk.manifest;
                if m.kind() != "app" {
                    return Err(format!("{}: not an app package (kind {})", m.name(), m.kind()));
                }
                let name = m.name();
                let stage = format!("/apps/.staging/{name}");
                self.mkdir_p("/apps/.staging");
                self.mkdir_p("/apps/.prev");
                if self.exists(&stage) {
                    self.rm_rf(&stage)?;
                }
                self.mkdir_p(&stage);
                for (fp, d) in &pk.files {
                    if let Some(i) = fp.rfind('/') {
                        self.mkdir_p(&format!("{stage}/{}", &fp[..i]));
                    }
                    self.write_big(&format!("{stage}/{fp}"), d)?;
                }
                self.write_big(&format!("{stage}/manifest"), pk.manifest_bytes)?;
                let live = format!("/apps/{name}");
                let prev = format!("/apps/.prev/{name}");
                let old = self.installed(name).map(|o| o.version());
                if self.exists(&live) {
                    if self.exists(&prev) {
                        self.rm_rf(&prev)?;
                    }
                    self.fs_call(W::new(p::RENAME).str(&live).str(&prev).done())?;
                }
                self.fs_call(W::new(p::RENAME).str(&stage).str(&live).done())?;
                Ok(match old {
                    Some(v) => format!("installed {name} {} (was {v}; `pkg rollback {name}` restores it)", m.version()),
                    None => format!("installed {name} {} at {live}", m.version()),
                })
            }
            Some("list") => {
                let d = self.fs_call(W::new(p::READ_DIR).str("/apps").done()).unwrap_or_default();
                let mut out = Vec::new();
                for e in p::decode_entries(&d).unwrap_or_default() {
                    if e.name.starts_with('.') {
                        continue;
                    }
                    if let Some(m) = self.installed(&e.name) {
                        let prev = self.exists(&format!("/apps/.prev/{}", e.name));
                        out.push(format!(
                            "{:<16} {:>4}  {}{}",
                            m.name(),
                            m.version(),
                            m.get("summary").unwrap_or(""),
                            if prev { "  (rollback available)" } else { "" }
                        ));
                    }
                }
                Ok(if out.is_empty() { "no packages installed".into() } else { out.join("\n") })
            }
            Some("remove") => {
                let name = args.get(2).ok_or("pkg remove NAME")?;
                self.installed(name).ok_or(format!("{name}: not installed"))?;
                self.rm_rf(&format!("/apps/{name}"))?;
                let prev = format!("/apps/.prev/{name}");
                if self.exists(&prev) {
                    self.rm_rf(&prev)?;
                }
                Ok(format!("removed {name}"))
            }
            Some("rollback") => {
                let name = args.get(2).ok_or("pkg rollback NAME")?;
                let (live, prev, tmp) =
                    (format!("/apps/{name}"), format!("/apps/.prev/{name}"), format!("/apps/.staging/{name}-swap"));
                if !self.exists(&prev) {
                    return Err(format!("{name}: no previous version"));
                }
                if self.exists(&tmp) {
                    self.rm_rf(&tmp)?;
                }
                self.fs_call(W::new(p::RENAME).str(&live).str(&tmp).done())?;
                self.fs_call(W::new(p::RENAME).str(&prev).str(&live).done())?;
                self.fs_call(W::new(p::RENAME).str(&tmp).str(&prev).done())?;
                let v = self.installed(name).map_or(0, |m| m.version());
                Ok(format!("rolled back {name} to version {v}"))
            }
            _ => Err("usage: pkg verify|install FILE, pkg list, pkg remove|rollback NAME".into()),
        }
    }
}
