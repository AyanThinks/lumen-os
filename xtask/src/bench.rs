//! `cargo xtask bench`: boot-to-shell time, IPC call/reply latency and spawn time measured in
//! QEMU, plus the hosted Prism frame benchmarks. Gates apply only under KVM; under TCG the
//! numbers measure the emulator, so they are recorded but not gated.

use std::io::Write;
use std::time::Instant;

use crate::image::{build_all, make_system_disk, stage_esp};
use crate::phase2::Session;
use crate::{Result, kvm_available, out_dir};

fn field(l: &str, key: &str) -> Option<u64> {
    l.split_whitespace().find_map(|t| t.strip_prefix(key)).and_then(|v| v.parse().ok())
}

pub fn run() -> Result {
    let a = build_all()?;
    let esp = stage_esp(&a, "esp-bench", "test bench")?;
    let disk = out_dir().join("bench-system.img");
    make_system_disk(&disk)?;
    let kvm = kvm_available();
    let slow = if kvm { 120 } else { 900 };
    let t0 = Instant::now();
    let mut s = Session::boot("bench", &esp, &disk)?;
    let up = s.wait_for("system up", slow, |l| l.contains("init: system up"));
    let boot_s = t0.elapsed().as_secs_f64();
    let kernel_tests = s.log.iter().find(|l| l.contains("kernel: timing:")).cloned().unwrap_or_default();
    let ipc = s.wait_for("ipc benchmark", slow, |l| l.contains("bench: ipc call/reply"))?;
    let spawn = s.wait_for("spawn benchmark", slow, |l| l.contains("init: bench: spawn+exit"))?;
    let _ = up;
    let _ = s.wait_prompt(slow);
    let _ = s.stdin.write_all(b"poweroff\r");
    let _ = s.stdin.flush();
    let _ = s.wait_exit(60);
    s.save_log();
    let (p50, p99) = (field(&ipc, "p50=").unwrap_or(0), field(&ipc, "p99=").unwrap_or(0));
    let mut report = format!("Lumen benchmarks — accel {}\n\n", if kvm { "KVM" } else { "TCG (recorded, not gated)" });
    report += &format!("boot: QEMU start → init 'system up': {boot_s:.1} s\n");
    report += &format!("      {}\n", kernel_tests.split("] ").last().unwrap_or(&kernel_tests).trim());
    report += &format!("ipc:  {}\n", ipc.split("bench: ").nth(1).unwrap_or(&ipc));
    report += &format!("spawn: {}\n", spawn.split("bench: ").nth(1).unwrap_or(&spawn));
    let mut failed = Vec::new();
    if kvm {
        let gates =
            [("IPC p50 < 5 µs", p50 < 5_000), ("IPC p99 < 25 µs", p99 < 25_000), ("boot < 20 s", boot_s < 20.0)];
        for (name, ok) in gates {
            report += &format!("{} {name}\n", if ok { "PASS" } else { "FAIL" });
            if !ok {
                failed.push(name);
            }
        }
    }
    std::fs::write(out_dir().join("bench-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    crate::prism_tools()?; // hosted Prism frame benchmarks (gated: cursor frame ≤ 2 ms at 1440p)
    if failed.is_empty() { Ok(()) } else { Err(format!("benchmark gates failed: {}", failed.join(", "))) }
}
