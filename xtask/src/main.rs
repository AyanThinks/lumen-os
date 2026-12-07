//! `cargo xtask` — build orchestration for Lumen.
//!
//! ```text
//! cargo xtask build            build user programs, kernel, loader; stage the ESP
//! cargo xtask run [--headless] boot in QEMU (OVMF), serial on stdio
//! cargo xtask test             automated boot test: serial assertions + screenshot pixel checks
//! cargo xtask clean            remove build outputs
//! ```
//! Environment: `LUMEN_OVMF_CODE`, `LUMEN_OVMF_VARS` override firmware paths;
//! `LUMEN_QEMU` overrides the QEMU binary; `LUMEN_TEST_TIMEOUT` (seconds, default 180).

mod boottest;
mod image;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

pub fn out_dir() -> PathBuf {
    root().join("target/lumen")
}

fn usage() -> ExitCode {
    eprintln!("usage: cargo xtask <build|run [--headless]|test|clean>");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.first().map(String::as_str) {
        Some("build") => image::build_all("").map(|a| println!("kernel sha256 {}", a.kernel_sha256)),
        Some("run") => image::build_all("").and_then(|_| run(args.iter().any(|a| a == "--headless"))),
        Some("test") => image::build_all("test").and_then(|_| boottest::run()),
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

/// Run a command, failing with a readable message.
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

/// Base QEMU command line shared by `run` and `test`.
pub fn qemu_base(esp: &Path) -> Result<Command> {
    let (code, vars) = ovmf()?;
    let out = out_dir();
    let vars_copy = out.join("OVMF_VARS.fd");
    std::fs::copy(&vars, &vars_copy).map_err(|e| format!("copy OVMF vars: {e}"))?;
    let mut c = Command::new(std::env::var("LUMEN_QEMU").unwrap_or_else(|_| "qemu-system-x86_64".into()));
    c.args(["-machine", "q35", "-cpu", "max", "-m", "512M", "-smp", "1", "-no-reboot"])
        .args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"])
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,readonly=on,file={}", code.display()))
        .arg("-drive")
        .arg(format!("if=pflash,format=raw,file={}", vars_copy.display()))
        .arg("-drive")
        .arg(format!("format=raw,file=fat:rw:{}", esp.display()));
    if kvm_available() {
        c.args(["-accel", "kvm"]);
    }
    Ok(c)
}

/// KVM is used only if /dev/kvm exists *and* this user may open it read-write.
pub fn kvm_available() -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

fn run(headless: bool) -> Result {
    let mut c = qemu_base(&out_dir().join("esp"))?;
    c.args(["-serial", "stdio"]);
    if headless {
        c.args(["-display", "none"]);
    }
    eprintln!("xtask: booting Lumen in QEMU (serial log below; close the window or Ctrl+C to stop)");
    let st = c.status().map_err(|e| format!("cannot start QEMU: {e}"))?;
    // 33 = kernel requested success exit via isa-debug-exit.
    if st.success() || st.code() == Some(33) { Ok(()) } else { Err(format!("QEMU exited with {st}")) }
}

fn clean() -> Result {
    for d in ["kernel/target", "boot/lumen-boot/target", "user/hello/target", "target/lumen"] {
        let _ = std::fs::remove_dir_all(root().join(d));
    }
    Ok(())
}
