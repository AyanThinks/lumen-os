//! Build pipeline: user programs → kernel (embeds them) → SHA-256 → loader (pins the digest) → ESP tree.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::{Result, out_dir, root, sh};

fn cargo(dir: &str) -> Command {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.current_dir(root().join(dir));
    // Don't leak the host build's flags into bare-metal builds.
    for v in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "CARGO_TARGET_DIR"] {
        c.env_remove(v);
    }
    c
}

pub struct Artifacts {
    pub kernel_sha256: String,
}

/// Build everything and stage `target/lumen/esp`. `cmdline` is written to `\lumen\cmdline`.
pub fn build_all(cmdline: &str) -> Result<Artifacts> {
    eprintln!("xtask: building user/hello");
    sh(cargo("user/hello").args(["build", "--release"]))?;
    let hello = root().join("user/hello/target/x86_64-unknown-none/release/hello");

    eprintln!("xtask: building kernel");
    sh(cargo("kernel").args(["build", "--release"]).env("LUMEN_USER_HELLO", &hello))?;
    let kernel = root().join("kernel/target/x86_64-unknown-none/release/kernel");
    let bytes = fs::read(&kernel).map_err(|e| format!("read kernel: {e}"))?;
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();

    eprintln!("xtask: building lumen-boot (pinning kernel sha256 {}…)", &digest[..16]);
    sh(cargo("boot/lumen-boot")
        .args(["build", "--release", "--target", "x86_64-unknown-uefi"])
        .env("LUMEN_KERNEL_SHA256", &digest))?;
    let loader = root().join("boot/lumen-boot/target/x86_64-unknown-uefi/release/lumen-boot.efi");

    let esp = out_dir().join("esp");
    let _ = fs::remove_dir_all(&esp);
    let mk = |p: PathBuf| fs::create_dir_all(&p).map_err(|e| format!("mkdir {}: {e}", p.display()));
    mk(esp.join("EFI/BOOT"))?;
    mk(esp.join("lumen"))?;
    let cp = |from: &PathBuf, to: PathBuf| {
        fs::copy(from, &to).map(|_| ()).map_err(|e| format!("copy to {}: {e}", to.display()))
    };
    cp(&loader, esp.join("EFI/BOOT/BOOTX64.EFI"))?;
    cp(&kernel, esp.join("lumen/kernel.elf"))?;
    fs::write(esp.join("lumen/cmdline"), cmdline).map_err(|e| e.to_string())?;
    eprintln!("xtask: ESP staged at {}", esp.display());
    Ok(Artifacts { kernel_sha256: digest })
}
