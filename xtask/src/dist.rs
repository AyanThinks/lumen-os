//! `cargo xtask dist`: the distribution image, a single raw disk you can write to a USB stick or
//! attach to a VM:
//!
//! ```text
//! LBA 0      MBR (2 partitions)
//! LBA 2048   EFI System Partition (type 0xEF, FAT32): loader, boot.cfg, signed A/B slots
//! …          Lumen system partition (type 0x4C, Strata): /etc, /home, /apps, sample packages
//! ```
//!
//! The image is assembled twice from the same build and the two SHA-256 digests must match
//! (deterministic assembly: fixed volume IDs, no timestamps, deterministic Ed25519 signatures).
//! Then it boots, alone, in QEMU.

use std::fs;
use std::io::Write;

use sha2::{Digest, Sha256};

use crate::image::{Artifacts, build_all, esp_image, make_system_disk_with, read};
use crate::phase2::Session;
use crate::{Result, kvm_available, out_dir};

const VERSION: &str = "0.6.0";

fn assemble(a: &Artifacts, tag: &str) -> Result<Vec<u8>> {
    let tmp = out_dir().join(format!("dist-{tag}"));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let esp_path = tmp.join("esp.img");
    esp_image(a, &esp_path, "")?;
    let esp_disk = read(&esp_path)?;
    let esp = &esp_disk[2048 * 512..]; // the partition (the builder put it at LBA 2048)
    let sys_path = tmp.join("system.img");
    make_system_disk_with(&sys_path, 128, &[])?;
    let sys = read(&sys_path)?;
    let esp_lba = 2048u64;
    let esp_sectors = esp.len() as u64 / 512;
    let sys_lba = (esp_lba + esp_sectors).next_multiple_of(2048);
    let sys_sectors = sys.len() as u64 / 512;
    let total = (sys_lba + sys_sectors) * 512;
    let mut img = vec![0u8; total as usize];
    let mut entry = |k: usize, ty: u8, lba: u64, n: u64| {
        let e = &mut img[446 + k * 16..446 + (k + 1) * 16];
        e[4] = ty;
        e[8..12].copy_from_slice(&(lba as u32).to_le_bytes());
        e[12..16].copy_from_slice(&(n as u32).to_le_bytes());
    };
    entry(0, 0xEF, esp_lba, esp_sectors);
    entry(1, 0x4C, sys_lba, sys_sectors);
    img[510] = 0x55;
    img[511] = 0xAA;
    img[(esp_lba * 512) as usize..(esp_lba * 512) as usize + esp.len()].copy_from_slice(esp);
    img[(sys_lba * 512) as usize..(sys_lba * 512) as usize + sys.len()].copy_from_slice(&sys);
    Ok(img)
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn run() -> Result {
    let a = build_all()?;
    let one = assemble(&a, "1")?;
    let two = assemble(&a, "2")?;
    let (h1, h2) = (hex(&Sha256::digest(&one)), hex(&Sha256::digest(&two)));
    let dir = out_dir().join("dist");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let img = dir.join(format!("lumen-{VERSION}-x86_64.img"));
    fs::write(&img, &one).map_err(|e| e.to_string())?;
    fs::write(dir.join(format!("lumen-{VERSION}-x86_64.img.sha256")), format!("{h1}  lumen-{VERSION}-x86_64.img\n"))
        .map_err(|e| e.to_string())?;
    let mut report =
        format!("Lumen distribution image {VERSION}\n\n{} ({} MiB)\nsha256 {h1}\n", img.display(), one.len() >> 20);
    let reproducible = h1 == h2;
    report += &format!("{} assembled twice: identical digests\n", if reproducible { "PASS" } else { "FAIL" });
    // Boot the image on its own: no separate ESP or system disk.
    let slow = if kvm_available() { 120 } else { 400 };
    let boot = fs::copy(&img, dir.join("boot-test.img")).map_err(|e| e.to_string());
    let booted = boot.and_then(|_| {
        let mut s = Session::boot_with("dist", &dir.join("boot-test.img"), None)?;
        s.wait_prompt(slow)?;
        let out = s.cmd("update status", slow)?;
        let both =
            s.log.iter().any(|l| l.contains("mounted Strata at /")) && s.log.iter().any(|l| l.contains("at /boot"));
        let _ = s.stdin.write_all(b"poweroff\r");
        let _ = s.stdin.flush();
        let _ = s.wait_exit(60);
        s.save_log();
        if both && out.iter().any(|l| l.contains("running slot a")) {
            Ok(out.join(" | "))
        } else {
            Err(format!("unexpected: {out:?}"))
        }
    });
    report += &match &booted {
        Ok(o) => format!("PASS boots alone in QEMU (ESP + Strata partitions on one disk): {o}\n"),
        Err(e) => format!("FAIL boot test: {e}\n"),
    };
    fs::write(out_dir().join("dist-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    if reproducible && booted.is_ok() { Ok(()) } else { Err("dist checks failed".into()) }
}
