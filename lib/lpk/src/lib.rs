//! `.lpk`: Lumen's signed container for app packages and system updates.
//!
//! An `.lpk` is a ustar archive:
//! * `manifest`: UTF-8 `key=value` lines, plus one `file=<sha256> <size> <path>` line per payload;
//! * `manifest.sig`: 64-byte Ed25519 signature over the exact manifest bytes;
//! * the payload files, at the paths the manifest names.
//!
//! [`open`] accepts a package only if the signature verifies against a trusted key **and** every
//! payload file is present with the listed size and SHA-256, with no unlisted extras and no unsafe
//! paths. Everything is bounds-checked: malformed input is an `Err`, never a panic.
#![no_std]

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub use ed25519_compact::{KeyPair, PublicKey, Seed};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Malformed(&'static str),
    BadSignature,
    UntrustedKey,
    Missing(String),
    Unlisted(String),
    HashMismatch(String),
    BadPath(String),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Malformed(w) => write!(f, "malformed package: {w}"),
            Error::BadSignature => write!(f, "signature does not verify"),
            Error::UntrustedKey => write!(f, "no trusted key"),
            Error::Missing(p) => write!(f, "listed file missing: {p}"),
            Error::Unlisted(p) => write!(f, "unlisted file: {p}"),
            Error::HashMismatch(p) => write!(f, "SHA-256 mismatch: {p}"),
            Error::BadPath(p) => write!(f, "unsafe path: {p}"),
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Manifest {
    pub fields: Vec<(String, String)>,
    pub files: Vec<FileEntry>,
}

impl Manifest {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
    pub fn name(&self) -> &str {
        self.get("name").unwrap_or("")
    }
    pub fn version(&self) -> u32 {
        self.get("version").and_then(|v| v.parse().ok()).unwrap_or(0)
    }
    pub fn kind(&self) -> &str {
        self.get("kind").unwrap_or("")
    }

    pub fn parse(text: &str) -> Result<Manifest> {
        let mut m = Manifest::default();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (k, v) = line.split_once('=').ok_or(Error::Malformed("manifest line without '='"))?;
            if k == "file" {
                let mut it = v.splitn(3, ' ');
                let (h, s, p) = (it.next(), it.next(), it.next());
                let (Some(h), Some(s), Some(p)) = (h, s, p) else { return Err(Error::Malformed("file line")) };
                let sha256 = unhex32(h).ok_or(Error::Malformed("file hash"))?;
                let size = s.parse().map_err(|_| Error::Malformed("file size"))?;
                check_path(p)?;
                m.files.push(FileEntry { path: p.into(), size, sha256 });
            } else {
                m.fields.push((k.into(), v.into()));
            }
        }
        if m.get("format") != Some("lpk1") {
            return Err(Error::Malformed("format is not lpk1"));
        }
        if m.name().is_empty() || !m.name().bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err(Error::Malformed("bad name"));
        }
        Ok(m)
    }

    pub fn render(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.fields {
            s += &alloc::format!("{k}={v}\n");
        }
        for f in &self.files {
            s += &alloc::format!("file={} {} {}\n", hex(&f.sha256), f.size, f.path);
        }
        s
    }
}

fn check_path(p: &str) -> Result<()> {
    let bad = p.is_empty()
        || p.starts_with('/')
        || p.contains('\\')
        || p.split('/').any(|c| c.is_empty() || c == "." || c == "..")
        || p == "manifest"
        || p == "manifest.sig"
        || p.len() > 200;
    if bad { Err(Error::BadPath(p.into())) } else { Ok(()) }
}

pub fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    b.iter().flat_map(|x| [H[(x >> 4) as usize] as char, H[(x & 15) as usize] as char]).collect()
}

pub fn unhex32(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let v = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = v(b[2 * i])? << 4 | v(b[2 * i + 1])?;
    }
    Some(out)
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Parse a public key in hex (64 chars).
pub fn public_key(hex64: &str) -> Option<PublicKey> {
    PublicKey::from_slice(&unhex32(hex64.trim())?).ok()
}

// ── ustar ───────────────────────────────────────────────────────────────────

/// Iterate (path, data) over a ustar archive.
pub fn tar_entries(tar: &[u8]) -> Result<Vec<(String, &[u8])>> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 512 <= tar.len() {
        let h = &tar[off..off + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let field = |a: usize, b: usize| {
            let f = &h[a..b];
            let n = f.iter().position(|&c| c == 0).unwrap_or(f.len());
            core::str::from_utf8(&f[..n]).map_err(|_| Error::Malformed("tar name not UTF-8"))
        };
        let size_s = field(124, 136)?;
        let size = usize::from_str_radix(size_s.trim_matches(|c: char| c == ' ' || c == '\0'), 8)
            .map_err(|_| Error::Malformed("tar size"))?;
        let (name, prefix) = (field(0, 100)?, field(345, 500)?);
        let path = if prefix.is_empty() { name.to_string() } else { alloc::format!("{prefix}/{name}") };
        let start = off + 512;
        let data = tar
            .get(start..start.checked_add(size).ok_or(Error::Malformed("tar size"))?)
            .ok_or(Error::Malformed("truncated"))?;
        let typ = h[156];
        if typ == b'0' || typ == 0 {
            out.push((path.trim_start_matches("./").to_string(), data));
        }
        off = start + size.div_ceil(512) * 512;
    }
    Ok(out)
}

/// Write a ustar archive of regular files.
pub fn tar_build(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, data) in files {
        let mut h = [0u8; 512];
        let (prefix, name) = if path.len() > 99 {
            let cut = path[..path.len().min(154)].rfind('/').unwrap_or(0);
            (&path[..cut], &path[cut + 1..])
        } else {
            ("", *path)
        };
        h[..name.len().min(100)].copy_from_slice(&name.as_bytes()[..name.len().min(100)]);
        h[100..108].copy_from_slice(b"0000644\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        let size = alloc::format!("{:011o}\0", data.len());
        h[124..136].copy_from_slice(size.as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..156].copy_from_slice(alloc::format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

// ── packages ────────────────────────────────────────────────────────────────

pub struct Package<'a> {
    pub manifest: Manifest,
    pub manifest_bytes: &'a [u8],
    pub signature: &'a [u8],
    pub files: Vec<(String, &'a [u8])>,
}

impl<'a> Package<'a> {
    pub fn file(&self, path: &str) -> Option<&'a [u8]> {
        self.files.iter().find(|(p, _)| p == path).map(|(_, d)| *d)
    }
}

/// Parse and fully verify a package against the trusted keys.
pub fn open<'a>(data: &'a [u8], trusted: &[PublicKey]) -> Result<Package<'a>> {
    let entries = tar_entries(data)?;
    let get = |n: &str| entries.iter().find(|(p, _)| p == n).map(|(_, d)| *d);
    let manifest_bytes = get("manifest").ok_or(Error::Missing("manifest".into()))?;
    let signature = get("manifest.sig").ok_or(Error::Missing("manifest.sig".into()))?;
    if trusted.is_empty() {
        return Err(Error::UntrustedKey);
    }
    let sig = ed25519_compact::Signature::from_slice(signature).map_err(|_| Error::BadSignature)?;
    if !trusted.iter().any(|k| k.verify(manifest_bytes, &sig).is_ok()) {
        return Err(Error::BadSignature);
    }
    let text = core::str::from_utf8(manifest_bytes).map_err(|_| Error::Malformed("manifest not UTF-8"))?;
    let manifest = Manifest::parse(text)?;
    let mut files = Vec::new();
    for f in &manifest.files {
        let d = get(&f.path).ok_or_else(|| Error::Missing(f.path.clone()))?;
        if d.len() as u64 != f.size || sha256(d) != f.sha256 {
            return Err(Error::HashMismatch(f.path.clone()));
        }
        files.push((f.path.clone(), d));
    }
    for (p, _) in &entries {
        if p != "manifest" && p != "manifest.sig" && !manifest.files.iter().any(|f| f.path == *p) {
            return Err(Error::Unlisted(p.clone()));
        }
    }
    Ok(Package { manifest, manifest_bytes, signature, files })
}

/// Build and sign a package. `fields` must include `name`, `version` and `kind`.
pub fn build(fields: &[(&str, &str)], files: &[(&str, &[u8])], key: &KeyPair) -> Vec<u8> {
    let mut m = Manifest { fields: alloc::vec![("format".into(), "lpk1".into())], files: Vec::new() };
    for (k, v) in fields {
        m.fields.push(((*k).into(), (*v).into()));
    }
    for (p, d) in files {
        m.files.push(FileEntry { path: (*p).into(), size: d.len() as u64, sha256: sha256(d) });
    }
    let text = m.render();
    let sig = key.sk.sign(text.as_bytes(), None);
    let mut all: Vec<(&str, &[u8])> = alloc::vec![("manifest", text.as_bytes()), ("manifest.sig", sig.as_ref())];
    all.extend_from_slice(files);
    tar_build(&all)
}

/// Sign arbitrary bytes (slot manifests).
pub fn sign(data: &[u8], key: &KeyPair) -> [u8; 64] {
    *key.sk.sign(data, None)
}

/// Verify a detached signature.
pub fn verify(data: &[u8], sig: &[u8], key: &PublicKey) -> bool {
    ed25519_compact::Signature::from_slice(sig).is_ok_and(|s| key.verify(data, &s).is_ok())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn key(n: u8) -> KeyPair {
        KeyPair::from_seed(Seed::new([n; 32]))
    }

    fn sample(k: &KeyPair) -> Vec<u8> {
        build(
            &[("kind", "app"), ("name", "hello"), ("version", "1"), ("program", "bin/hello")],
            &[("bin/hello", b"\x7fELF fake binary"), ("share/readme.txt", b"hi")],
            k,
        )
    }

    #[test]
    fn roundtrip() {
        let k = key(1);
        let data = sample(&k);
        let p = open(&data, &[k.pk]).unwrap();
        assert_eq!(p.manifest.name(), "hello");
        assert_eq!(p.manifest.version(), 1);
        assert_eq!(p.manifest.get("program"), Some("bin/hello"));
        assert_eq!(p.file("share/readme.txt"), Some(&b"hi"[..]));
    }

    #[test]
    fn rejects_wrong_key_and_tampering() {
        let k = key(1);
        let data = sample(&k);
        assert_eq!(open(&data, &[key(2).pk]).err(), Some(Error::BadSignature));
        assert_eq!(open(&data, &[]).err(), Some(Error::UntrustedKey));
        // Flip one payload byte.
        let mut t = data.clone();
        let pos = t.windows(4).position(|w| w == b"fake").unwrap();
        t[pos] ^= 1;
        assert_eq!(open(&t, &[k.pk]).err(), Some(Error::HashMismatch("bin/hello".into())));
        // Flip one manifest byte (signature no longer matches).
        let mut t = data.clone();
        let pos = t.windows(5).position(|w| w == b"hello").unwrap();
        t[pos] ^= 1;
        assert_eq!(open(&t, &[k.pk]).err(), Some(Error::BadSignature));
        // Flip one signature byte.
        let mut t = data.clone();
        let sig_off = t.windows(12).position(|w| w == b"manifest.sig").unwrap() + 512; // header → data
        t[sig_off] ^= 1;
        assert_eq!(open(&t, &[k.pk]).err(), Some(Error::BadSignature));
    }

    #[test]
    fn rejects_unlisted_and_unsafe() {
        let k = key(3);
        let m = "format=lpk1\nname=x\nversion=1\nkind=app\n";
        let sig = sign(m.as_bytes(), &k);
        let t = tar_build(&[("manifest", m.as_bytes()), ("manifest.sig", &sig), ("extra", b"x")]);
        assert_eq!(open(&t, &[k.pk]).err(), Some(Error::Unlisted("extra".into())));
        for p in ["../etc/passwd", "/abs", "a//b", "a/./b"] {
            let m = alloc::format!("format=lpk1\nname=x\nversion=1\nfile={} 1 {p}\n", hex(&[0; 32]));
            assert!(matches!(Manifest::parse(&m), Err(Error::BadPath(_))), "{p}");
        }
        // Garbage never panics.
        for n in 0..2000usize {
            let junk: Vec<u8> = (0..n).map(|i| (i * 31 + n) as u8).collect();
            let _ = open(&junk, &[k.pk]);
        }
    }

    #[test]
    fn long_paths() {
        let k = key(4);
        let long = "d/".repeat(60) + "file.txt";
        let data = build(&[("kind", "app"), ("name", "x"), ("version", "1")], &[(&long, b"abc")], &k);
        let p = open(&data, &[k.pk]).unwrap();
        assert_eq!(p.file(&long), Some(&b"abc"[..]));
    }
}
