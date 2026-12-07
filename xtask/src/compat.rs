//! Build the Phase 5 compatibility corpora with host toolchains:
//! * Windows: clang (`x86_64-pc-windows-msvc`, freestanding) + lld-link + an import library
//!   generated from `tests/compat/win/kernel32.def` by llvm-dlltool → real PE32+ `.exe` files;
//! * Linux: `gcc -static` against glibc → static x86_64 ELF executables.

use std::fs;
use std::process::Command;

use crate::{Result, out_dir, root, sh};

pub const WIN: [&str; 6] = ["hello", "args", "heap", "files", "time", "missing"];
pub const LINUX: [&str; 5] = ["hello", "args", "malloc", "printf", "unsupported"];

fn tool(name: &str) -> Result<String> {
    for cand in [name.to_string(), format!("{name}-18"), format!("{name}-19"), format!("{name}-17")] {
        if Command::new("sh").arg("-c").arg(format!("command -v {cand}")).output().is_ok_and(|o| o.status.success()) {
            return Ok(cand);
        }
    }
    Err(format!("{name} not found (install clang, lld and llvm to build the Windows corpus)"))
}

/// (path on the system disk, bytes)
pub fn build() -> Result<Vec<(String, Vec<u8>)>> {
    let src = root().join("tests/compat");
    let out = out_dir().join("compat");
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let (clang, lld, dlltool) = (tool("clang")?, tool("lld-link")?, tool("llvm-dlltool")?);
    let lib = out.join("kernel32.lib");
    sh(Command::new(&dlltool).args(["-m", "i386:x86-64", "-d"]).arg(src.join("win/kernel32.def")).arg("-l").arg(&lib))?;
    for p in WIN {
        let obj = out.join(format!("{p}.obj"));
        let exe = out.join(format!("{p}.exe"));
        sh(Command::new(&clang)
            .args(["--target=x86_64-pc-windows-msvc", "-ffreestanding", "-fno-stack-protector", "-fno-builtin"])
            .args(["-mno-stack-arg-probe", "-O2", "-c"])
            .arg(src.join(format!("win/{p}.c")))
            .arg("-o")
            .arg(&obj))?;
        sh(Command::new(&lld)
            .args(["/nologo", "/nodefaultlib", "/entry:mainCRTStartup", "/subsystem:console"])
            .arg(&obj)
            .arg(&lib)
            .arg(format!("/out:{}", exe.display())))?;
        files.push((format!("/home/compat/win/{p}.exe"), fs::read(&exe).map_err(|e| e.to_string())?));
    }
    for p in LINUX {
        let bin = out.join(format!("linux-{p}"));
        sh(Command::new("gcc").args(["-static", "-O2", "-o"]).arg(&bin).arg(src.join(format!("linux/{p}.c"))))?;
        files.push((format!("/home/compat/linux/{p}"), fs::read(&bin).map_err(|e| e.to_string())?));
    }
    Ok(files)
}
