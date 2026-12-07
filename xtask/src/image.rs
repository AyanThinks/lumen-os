//! Build pipeline:
//! user programs → initfs (USTAR) → kernel → SHA-256 of kernel and initfs → loader (pins both)
//! → ESP trees (one per command line) and the Strata system disk image.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use crate::{Result, out_dir, root, sh};

/// User programs packed into the initfs as /bin/<name>.
pub const PROGRAMS: [(&str, &str); 15] = [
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
    ("winrun", "lumen-winrun"),
    ("bench", "lumen-bench"),
];

/// Programs shipped only as signed packages on the system disk (not in the initfs).
pub const PACKAGED: [(&str, &str); 1] = [("hello", "lumen-app-hello")];

pub fn cargo(dir: &str) -> Command {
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
    let key = crate::keys::signing_key()?;
    let mut c = cargo(".");
    c.args(["build", "--release", "--target", "x86_64-unknown-none"]);
    c.env("LUMEN_PUBKEY", crate::keys::public_hex(&key));
    for (_, pkg) in PROGRAMS.iter().chain(PACKAGED.iter()) {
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

    eprintln!("xtask: building lumen-boot (pinning signing key {}…)", &crate::keys::public_hex(&key)[..12]);
    sh(cargo("boot/lumen-boot")
        .args(["build", "--release", "--target", "x86_64-unknown-uefi"])
        .env("LUMEN_PUBKEY", crate::keys::public_hex(&key)))?;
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
    let slot = esp.join("lumen/slot-a");
    fs::create_dir_all(&slot).map_err(|e| e.to_string())?;
    cp(&a.kernel, slot.join("kernel.elf"))?;
    cp(&a.initfs, slot.join("initfs"))?;
    let key = crate::keys::signing_key()?;
    let (m, sig) = slot_manifest(&read(&a.kernel)?, &read(&a.initfs)?, 1, &key);
    fs::write(slot.join("manifest"), &m).map_err(|e| e.to_string())?;
    fs::write(slot.join("manifest.sig"), sig).map_err(|e| e.to_string())?;
    fs::write(esp.join("lumen/boot.cfg"), boot_cfg("a", "none", 0)).map_err(|e| e.to_string())?;
    fs::write(esp.join("lumen/cmdline"), cmdline).map_err(|e| e.to_string())?;
    Ok(esp)
}

pub fn read(p: &Path) -> Result<Vec<u8>> {
    fs::read(p).map_err(|e| format!("read {}: {e}", p.display()))
}

/// A signed slot manifest (what the loader verifies before trusting a slot's kernel and initfs).
pub fn slot_manifest(kernel: &[u8], initfs: &[u8], version: u32, key: &lumen_lpk::KeyPair) -> (Vec<u8>, [u8; 64]) {
    let text = format!(
        "lumen-slot1\nversion={version}\nkernel={} {}\ninitfs={} {}\n",
        hex(&Sha256::digest(kernel)),
        kernel.len(),
        hex(&Sha256::digest(initfs)),
        initfs.len()
    );
    let sig = lumen_lpk::sign(text.as_bytes(), key);
    (text.into_bytes(), sig)
}

/// `boot.cfg`: 512 bytes, rewritten in place by the loader and by init.
pub fn boot_cfg(active: &str, pending: &str, tries: u32) -> Vec<u8> {
    let mut v = format!("active={active}\npending={pending}\ntries={tries}\n").into_bytes();
    v.resize(511, b' ');
    v.push(b'\n');
    v
}

/// Create a fresh Strata system disk (64 MiB) with a few starter files.
pub fn make_system_disk(path: &Path) -> Result {
    make_system_disk_with(path, 64, &[])
}

/// A system disk of `mib` MiB with extra files (Phase 5: update packages in /home/Downloads).
pub fn make_system_disk_with(path: &Path, mib: u64, extra: &[(&str, Vec<u8>)]) -> Result {
    use lumen_strata::{Fs, MemDevice};
    let mut fs = Fs::format(MemDevice::new(mib * 256)).map_err(|e| format!("mkfs: {e:?}"))?;
    let e = |r: lumen_strata::Result<()>| r.map_err(|e| format!("mkfs: {e:?}"));
    e(fs.mkdir("/etc"))?;
    e(fs.mkdir("/home"))?;
    e(fs.write_file("/etc/motd", b"Welcome to Lumen (Phase 2). Type `help` for commands.\n"))?;
    e(fs.write_file("/etc/hostname", b"lumen\n"))?;
    e(fs.write_file(
        "/README.txt",
        b"This volume is Strata: copy-on-write, checksummed, with snapshots.\nTry: snap create first; write /x hi; cat /.snap/first/README.txt\n",
    ))?;
    e(add_packages(&mut fs))?;
    for (p, d) in extra {
        if let Some(i) = p.rfind('/') {
            let mut cur = String::new();
            for part in p[..i].split('/').filter(|s| !s.is_empty()) {
                cur.push('/');
                cur.push_str(part);
                let _ = fs.mkdir(&cur);
            }
        }
        e(fs.write_file(p, d))?;
    }
    e(fs.commit())?;
    let dev = fs.into_device();
    let mut bytes = Vec::with_capacity(dev.blocks.len() * 4096);
    for b in &dev.blocks {
        bytes.extend_from_slice(b.as_ref());
    }
    fs::write(path, bytes).map_err(|e| e.to_string())
}

/// Sample packages for the Phase 5 tests: hello v1 and v2, a tampered copy and a forged one.
fn add_packages(fs: &mut lumen_strata::Fs<lumen_strata::MemDevice>) -> lumen_strata::Result<()> {
    let bin = root().join("target/x86_64-unknown-none/release/hello");
    let (Ok(elf), Ok(key)) = (fs::read(&bin), crate::keys::signing_key()) else { return Ok(()) };
    fs.mkdir("/home/Downloads")?;
    let build = |v: &str, k: &lumen_lpk::KeyPair| {
        lumen_lpk::build(
            &[
                ("kind", "app"),
                ("name", "hello"),
                ("version", v),
                ("program", "bin/hello"),
                ("summary", "Sample packaged app"),
            ],
            &[("bin/hello", &elf), ("share/notes.txt", format!("hello version {v}\n").as_bytes())],
            k,
        )
    };
    let v1 = build("1", &key);
    fs.write_file("/home/Downloads/hello-1.lpk", &v1)?;
    fs.write_file("/home/Downloads/hello-2.lpk", &build("2", &key))?;
    let mut bad = v1.clone();
    let at = bad.windows(4).position(|w| w == b"\x7fELF").unwrap_or(0) + 4096; // inside the ELF payload
    bad[at] ^= 0x40;
    fs.write_file("/home/Downloads/hello-tampered.lpk", &bad)?;
    fs.write_file("/home/Downloads/hello-forged.lpk", &build("9", &crate::keys::rogue_key()))?;
    Ok(())
}

/// The initfs with an `etc/release` marker (so tests can tell which slot booted).
pub fn initfs_with(a: &Artifacts, release: &str, drop: &[&str]) -> Result<Vec<u8>> {
    let base = read(&a.initfs)?;
    let entries = lumen_lpk::tar_entries(&base).map_err(|e| e.to_string())?;
    let mut files: Vec<(String, Vec<u8>)> = entries
        .into_iter()
        .filter(|(p, _)| p != "etc/release" && !drop.contains(&p.as_str()))
        .map(|(p, d)| (p, d.to_vec()))
        .collect();
    files.push(("etc/release".into(), release.as_bytes().to_vec()));
    Ok(tar(&files))
}

pub const SLOT_KERNEL: u64 = 8 << 20;
pub const SLOT_INITFS: u64 = 16 << 20;

/// A real FAT32 ESP image with slot A populated (version 1) and slot B empty but preallocated.
pub fn esp_image(a: &Artifacts, path: &Path, cmdline: &str) -> Result {
    let key = crate::keys::signing_key()?;
    let loader = read(&a.loader)?;
    let kernel = read(&a.kernel)?;
    let initfs = initfs_with(a, "slot build 1", &[])?;
    if kernel.len() as u64 > SLOT_KERNEL || initfs.len() as u64 > SLOT_INITFS {
        return Err("kernel/initfs larger than the preallocated slot".into());
    }
    let (m, sig) = slot_manifest(&kernel, &initfs, 1, &key);
    let cfg = boot_cfg("a", "none", 0);
    use lumen_fat::ImageFile as F;
    let files = [
        F { path: "EFI/BOOT/BOOTX64.EFI", data: &loader, size: loader.len() as u64 },
        F { path: "lumen/cmdline", data: cmdline.as_bytes(), size: cmdline.len() as u64 },
        F { path: "lumen/boot.cfg", data: &cfg, size: 512 },
        F { path: "lumen/slot-a/kernel.elf", data: &kernel, size: SLOT_KERNEL },
        F { path: "lumen/slot-a/initfs", data: &initfs, size: SLOT_INITFS },
        F { path: "lumen/slot-a/manifest", data: &m, size: 1024 },
        F { path: "lumen/slot-a/manifest.sig", data: &sig, size: 64 },
        F { path: "lumen/slot-b/kernel.elf", data: &[], size: SLOT_KERNEL },
        F { path: "lumen/slot-b/initfs", data: &[], size: SLOT_INITFS },
        F { path: "lumen/slot-b/manifest", data: &[], size: 1024 },
        F { path: "lumen/slot-b/manifest.sig", data: &[], size: 64 },
    ];
    let img = lumen_fat::build_esp_image(96 << 20, &files)?;
    fs::write(path, img).map_err(|e| e.to_string())
}

/// A signed system update package (`kind=system`).
pub fn update_package(
    a: &Artifacts,
    version: u32,
    initfs: &[u8],
    key: &lumen_lpk::KeyPair,
    slot_key: &lumen_lpk::KeyPair,
) -> Result<Vec<u8>> {
    let kernel = read(&a.kernel)?;
    let (m, sig) = slot_manifest(&kernel, initfs, version, slot_key);
    let v = version.to_string();
    Ok(lumen_lpk::build(
        &[("kind", "system"), ("name", "lumen"), ("version", &v)],
        &[("kernel.elf", &kernel), ("initfs", initfs), ("slot.manifest", &m), ("slot.manifest.sig", &sig)],
        key,
    ))
}
