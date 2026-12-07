//! Development signing key (Ed25519) for packages, updates and slot manifests.
//!
//! Generated from the OS RNG on first use and kept in `target/lumen/keys/` (never committed). This
//! is a development key: production key custody, rotation and revocation are Phase 6 work.

use std::fs;

use lumen_lpk::{KeyPair, Seed};

use crate::{Result, out_dir};

pub fn signing_key() -> Result<KeyPair> {
    let dir = out_dir().join("keys");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("dev-signing.seed");
    let seed = match fs::read(&path) {
        Ok(b) if b.len() == 32 => b,
        _ => {
            let mut b = vec![0u8; 32];
            use std::io::Read;
            fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| e.to_string())?;
            fs::write(&path, &b).map_err(|e| e.to_string())?;
            eprintln!("xtask: generated development signing key {}", path.display());
            b
        }
    };
    let mut s = [0u8; 32];
    s.copy_from_slice(&seed);
    Ok(KeyPair::from_seed(Seed::new(s)))
}

/// A second, untrusted key (for forgery tests).
pub fn rogue_key() -> KeyPair {
    KeyPair::from_seed(Seed::new([0x5A; 32]))
}

pub fn public_hex(k: &KeyPair) -> String {
    lumen_lpk::hex(k.pk.as_ref())
}
