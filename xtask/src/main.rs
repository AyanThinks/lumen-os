//! `cargo xtask` — build orchestration for Lumen.
//!
//! ```text
//! cargo xtask build            build user programs, initfs, kernel, loader; stage ESP + system disk
//! cargo xtask run [--headless] [--fresh]   boot in QEMU (OVMF); --fresh recreates the system disk
//! cargo xtask test [phase1|…|phase5]              automated QEMU tests (default: all)
//! cargo xtask dist                                 reproducible bootable disk image (ESP + Strata), boot-tested
//! cargo xtask bench                                IPC/spawn/boot in QEMU + Prism frame benchmarks
//! cargo xtask fuzz [N]                              mutation-fuzz every untrusted-input parser (default 20000 cases each)
//! cargo xtask clean            remove build outputs
//! ```
//! Environment: `LUMEN_OVMF_CODE`, `LUMEN_OVMF_VARS`, `LUMEN_QEMU`, `LUMEN_TEST_TIMEOUT` (s).

mod bench;
mod boottest;
mod compat;
mod dist;
mod fuzz;
mod image;
mod keys;
mod phase2;
mod phase3;
mod phase4;
mod phase5;
mod phase5_compat;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

pub fn out_dir() -> PathBuf {
    root().join("target/lumen")
}

fn usage() -> ExitCode {
    eprintln!("usage: cargo xtask <build|run [--headless] [--fresh]|test [phase1|phase2]|clean>");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    let res = match args.first().map(String::as_str) {
        Some("build") => image::build_all().and_then(|a| {
            image::stage_esp(&a, "esp", "")?;
            let disk = out_dir().join("system.img");
            if !disk.exists() {
                image::make_system_disk(&disk)?;
            }
            println!("kernel sha256 {}\ninitfs sha256 {}", a.kernel_sha256, a.initfs_sha256);
            Ok(())
        }),
        Some("run") => image::build_all().and_then(|a| {
            let esp = image::stage_esp(&a, "esp", "")?;
            let disk = out_dir().join("system.img");
            if has("--fresh") || !disk.exists() {
                image::make_system_disk(&disk)?;
            }
            run(&esp, &disk, has("--headless"))
        }),
        Some("test") => image::build_all().and_then(|a| {
            let which = args.get(1).map(String::as_str).unwrap_or("all");
            let mut failed = Vec::new();
            if matches!(which, "all" | "phase1")
                && let Err(e) = boottest::run(&a)
            {
                failed.push(e);
            }
            if matches!(which, "all" | "phase2")
                && let Err(e) = phase2::run(&a)
            {
                failed.push(e);
            }
            if matches!(which, "all" | "phase3")
                && let Err(e) = phase3::run(&a)
            {
                failed.push(e);
            }
            if matches!(which, "all" | "phase4")
                && let Err(e) = phase4::run(&a)
            {
                failed.push(e);
            }
            if matches!(which, "all" | "phase5")
                && let Err(e) = phase5::run(&a)
            {
                failed.push(e);
            }
            if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
        }),
        Some("fuzz") => fuzz::run(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(20_000)),
        Some("bench") => bench::run(),
        Some("dist") => dist::run(),
        Some("prism") => prism_tools(),
        Some("clean") => clean(),
        _ => return usage(),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: error: {e}");
            ExitCode::FAILURE
        }
    }
}

pub type Result<T = ()> = std::result::Result<T, String>;

pub fn sh(cmd: &mut Command) -> Result {
    let shown = format!("{cmd:?}");
    let st = cmd.status().map_err(|e| format!("cannot run {shown}: {e}"))?;
    if st.success() { Ok(()) } else { Err(format!("command failed ({st}): {shown}")) }
}

fn find_first(cands: &[&str]) -> Option<PathBuf> {
    cands.iter().map(PathBuf::from).find(|p| p.exists())
}

pub fn ovmf() -> Result<(PathBuf, PathBuf)> {
    let code = std::env::var("LUMEN_OVMF_CODE").ok().map(PathBuf::from).or_else(|| {
        find_first(&[
            "/usr/share/OVMF/OVMF_CODE_4M.fd",
            "/usr/share/OVMF/OVMF_CODE.fd",
            "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
            "/usr/share/edk2/ovmf/OVMF_CODE.fd",
            "/opt/homebrew/share/qemu/edk2-x86_64-code.fd",
            "/usr/local/share/qemu/edk2-x86_64-code.fd",
        ])
    });
    let vars = std::env::var("LUMEN_OVMF_VARS").ok().map(PathBuf::from).or_else(|| {
        find_first(&[
            "/usr/share/OVMF/OVMF_VARS_4M.fd",
            "/usr/share/OVMF/OVMF_VARS.fd",
            "/usr/share/edk2/x64/OVMF_VARS.4m.fd",
            "/usr/share/edk2/ovmf/OVMF_VARS.fd",
            "/opt/homebrew/share/qemu/edk2-i386-vars.fd",
            "/usr/local/share/qemu/edk2-i386-vars.fd",
        ])
    });
    match (code, vars) {
        (Some(c), Some(v)) => Ok((c, v)),
        _ => Err("OVMF firmware not found: install `ovmf` (Debian/Ubuntu) / `edk2-ovmf` (Fedora/Arch) or set LUMEN_OVMF_CODE and LUMEN_OVMF_VARS".into()),
    }
}

/// KVM is used only if /dev/kvm exists *and* this user may open it read-write.
pub fn kvm_available() -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

/// QEMU command line: q35, OVMF, the ESP as a virtio disk (FAT view of a host directory), and
/// optionally the Strata system disk as a second virtio disk.
pub fn qemu_base(esp: &Path, system_disk: Option<&Path>) -> Result<Command> {
    let (code, vars) = ovmf()?;
    let vars_copy = out_dir().join(format!("OVMF_VARS-{}.fd", esp.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::copy(&vars, &vars_copy).map_err(|e| format!("copy OVMF vars: {e}"))?;
    let mut c = Command::new(std::env::var("LUMEN_QEMU").unwrap_or_else(|_| "qemu-system-x86_64".into()));
    c.args(["-machine", "q35", "-cpu", "max", "-m", "512M", "-smp", "1", "-no-reboot"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,readonly=on,file={}", code.display()))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", vars_copy.display()))
        .arg("-drive")
        .arg(if esp.is_file() {
            // A real (writable) FAT32 ESP image: A/B updates rewrite boot.cfg and slot files.
            format!("if=none,id=esp,format=raw,file={}", esp.display())
        } else {
            format!("if=none,id=esp,format=raw,readonly=on,file=fat:{}", esp.display())
        })
        .args(["-device", "virtio-blk-pci,drive=esp,bootindex=0"]);
    if let Some(d) = system_disk {
        c.arg("-drive")
            .arg(format!("if=none,id=sys,format=raw,file={}", d.display()))
            .args(["-device", "virtio-blk-pci,drive=sys"]);
    }
    if kvm_available() {
        c.args(["-accel", "kvm"]);
    }
    Ok(c)
}

fn run(esp: &Path, disk: &Path, headless: bool) -> Result {
    let mut c = qemu_base(esp, Some(disk))?;
    c.args(["-serial", "stdio"]);
    if headless {
        c.args(["-display", "none"]);
    }
    eprintln!("xtask: booting Lumen in QEMU (serial log below; type in the window, or on this terminal for the shell)");
    let st = c.status().map_err(|e| format!("cannot start QEMU: {e}"))?;
    if st.success() || st.code() == Some(33) { Ok(()) } else { Err(format!("QEMU exited with {st}")) }
}

/// Host-side Prism artifacts: demo screenshot, animation frames, benchmark (with the 1440p gate).
pub fn prism_tools() -> Result {
    sh(Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into())).current_dir(root()).args([
        "build",
        "--release",
        "-p",
        "prism-hosted",
    ]))?;
    let bin = root().join("target/release/prism-hosted");
    let out = out_dir();
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    sh(Command::new(&bin).arg("demo").arg(out.join("prism-demo.png")))?;
    sh(Command::new(&bin).arg("demo").arg(out.join("prism-demo-1440p.png")).args(["2560", "1440"]))?;
    sh(Command::new(&bin).arg("anim").arg(out.join("prism-anim")))?;
    let report = out.join("prism-bench.txt");
    sh(Command::new(&bin).arg("bench").arg(&report))?;
    let text = std::fs::read_to_string(&report).map_err(|e| e.to_string())?;
    let line = text.lines().find(|l| l.starts_with("2560x1440")).ok_or("no 1440p benchmark line")?;
    let cursor: f64 = line
        .split("cursor move avg ")
        .nth(1)
        .and_then(|v| v.split(' ').next())
        .and_then(|v| v.parse().ok())
        .ok_or("parse")?;
    if cursor > 2.0 {
        return Err(format!("1440p cursor-move frame {cursor:.3} ms exceeds the 2 ms budget"));
    }
    println!("PASS 1440p cursor-move frame {cursor:.3} ms ≤ 2 ms (host CPU, release)");
    Ok(())
}

fn clean() -> Result {
    for d in ["kernel/target", "boot/lumen-boot/target", "target"] {
        let _ = std::fs::remove_dir_all(root().join(d));
    }
    Ok(())
}
