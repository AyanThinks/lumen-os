//! Build pipeline:
//! user programs → initfs (USTAR) → kernel → SHA-256 of kernel and initfs → loader (pins both)
//! → ESP trees (one per command line) and the Strata system disk image.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::{Result, out_dir, root, sh};

/// User programs packed into the initfs as /bin/<name>.
pub const PROGRAMS: [(&str, &str); 13] = [
    ("prism", "lumen-prism-service"),
    ("init", "lumen-init"),
    ("fsd", "lumen-fsd"),
    ("term", "lumen-term"),
    ("sh", "lumen-sh"),
    ("virtio-blk", "lumen-virtio-blk"),
    ("ps2", "lumen-ps2"),
    ("selftest", "lumen-user-selftest"),
    ("calc", "lumen-app-calc"),
    ("text", "lumen-app-text"),
    ("files", "lumen-app-files"),
    ("settings", "lumen-app-settings"),
    ("taskmgr", "lumen-app-taskmgr"),
];

fn cargo(dir: &str) -> Command {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.current_dir(root().join(dir));
    for v in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "CARGO_TARGET_DIR"] {
        c.env_remove(v);
    }
    c
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Artifacts {
    pub kernel: PathBuf,
    pub loader: PathBuf,
    pub initfs: PathBuf,
    pub kernel_sha256: String,
    pub initfs_sha256: String,
}

/// Minimal USTAR writer (regular files only, names < 100 bytes).
pub fn tar(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in files {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..108].copy_from_slice(b"0000755\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

pub fn build_all() -> Result<Artifacts> {
    let out = out_dir();
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    eprintln!("xtask: building user programs");
    let mut c = cargo(".");
    c.args(["build", "--release", "--target", "x86_64-unknown-none"]);
    for (_, pkg) in PROGRAMS {
        c.args(["-p", pkg]);
    }
    sh(&mut c)?;
    let mut files = Vec::new();
    for (bin, _) in PROGRAMS {
        let p = root().join("target/x86_64-unknown-none/release").join(bin);
        files.push((format!("bin/{bin}"), fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?));
    }
    let initfs_bytes = tar(&files);
    let initfs = out.join("initfs.tar");
    fs::write(&initfs, &initfs_bytes).map_err(|e| e.to_string())?;
    let initfs_sha256 = hex(&Sha256::digest(&initfs_bytes));

    eprintln!("xtask: building kernel");
    sh(cargo("kernel").args(["build", "--release"]))?;
    let kernel = root().join("kernel/target/x86_64-unknown-none/release/kernel");
    let kernel_sha256 = hex(&Sha256::digest(fs::read(&kernel).map_err(|e| format!("read kernel: {e}"))?));

    eprintln!(
        "xtask: building lumen-boot (pinning kernel {}… and initfs {}…)",
        &kernel_sha256[..12],
        &initfs_sha256[..12]
    );
    sh(cargo("boot/lumen-boot")
        .args(["build", "--release", "--target", "x86_64-unknown-uefi"])
        .env("LUMEN_KERNEL_SHA256", &kernel_sha256)
        .env("LUMEN_INITFS_SHA256", &initfs_sha256))?;
    let loader = root().join("boot/lumen-boot/target/x86_64-unknown-uefi/release/lumen-boot.efi");
    Ok(Artifacts { kernel, loader, initfs, kernel_sha256, initfs_sha256 })
}

/// Stage an ESP directory `target/lumen/<name>` with the given kernel command line.
pub fn stage_esp(a: &Artifacts, name: &str, cmdline: &str) -> Result<PathBuf> {
    let esp = out_dir().join(name);
    let _ = fs::remove_dir_all(&esp);
    for d in ["EFI/BOOT", "lumen"] {
        fs::create_dir_all(esp.join(d)).map_err(|e| e.to_string())?;
    }
    let cp = |from: &Path, to: PathBuf| {
        fs::copy(from, &to).map(|_| ()).map_err(|e| format!("copy to {}: {e}", to.display()))
    };
    cp(&a.loader, esp.join("EFI/BOOT/BOOTX64.EFI"))?;
    cp(&a.kernel, esp.join("lumen/kernel.elf"))?;
    cp(&a.initfs, esp.join("lumen/initfs"))?;
    fs::write(esp.join("lumen/cmdline"), cmdline).map_err(|e| e.to_string())?;
    Ok(esp)
}

/// Create a fresh Strata system disk (64 MiB) with a few starter files.
pub fn make_system_disk(path: &Path) -> Result {
    use lumen_strata::{Fs, MemDevice};
    let mut fs = Fs::format(MemDevice::new(64 * 256)).map_err(|e| format!("mkfs: {e:?}"))?;
    let e = |r: lumen_strata::Result<()>| r.map_err(|e| format!("mkfs: {e:?}"));
    e(fs.mkdir("/etc"))?;
    e(fs.mkdir("/home"))?;
    e(fs.write_file("/etc/motd", b"Welcome to Lumen (Phase 2). Type `help` for commands.\n"))?;
    e(fs.write_file("/etc/hostname", b"lumen\n"))?;
    e(fs.write_file(
        "/README.txt",
        b"This volume is Strata: copy-on-write, checksummed, with snapshots.\nTry: snap create first; write /x hi; cat /.snap/first/README.txt\n",
    ))?;
    e(fs.commit())?;
    let dev = fs.into_device();
    let mut bytes = Vec::with_capacity(dev.blocks.len() * 4096);
    for b in &dev.blocks {
        bytes.extend_from_slice(b.as_ref());
    }
    fs::write(path, bytes).map_err(|e| e.to_string())
}
