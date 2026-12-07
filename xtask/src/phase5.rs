//! Phase 5 system tests: signed packages, A/B updates with automatic rollback, and the
//! compatibility layers, in QEMU with a real (writable) FAT32 ESP image.

use std::io::Write;

use crate::image::{Artifacts, esp_image, initfs_with, make_system_disk_with, update_package};
use crate::phase2::{Report, Session};
use crate::{Result, kvm_available, out_dir};

fn poweroff(s: &mut Session) -> Option<i32> {
    let _ = s.stdin.write_all(b"poweroff\r");
    let _ = s.stdin.flush();
    s.wait_exit(120)
}

fn find(s: &Session, from: usize, needle: &str) -> Option<String> {
    s.log[from..].iter().find(|l| l.contains(needle)).cloned()
}

pub fn run(a: &Artifacts) -> Result {
    let key = crate::keys::signing_key()?;
    let rogue = crate::keys::rogue_key();
    let esp = out_dir().join("phase5-esp.img");
    esp_image(a, &esp, "test")?;
    // Updates: v2 (good), v3 (init cannot start the file server: never healthy), and a forgery.
    let good = update_package(a, 2, &initfs_with(a, "slot build 2", &[])?, &key, &key)?;
    let broken = update_package(a, 3, &initfs_with(a, "slot build 3 (broken)", &["bin/fsd"])?, &key, &key)?;
    let forged = update_package(a, 9, &initfs_with(a, "forged", &[])?, &rogue, &rogue)?;
    let disk = out_dir().join("phase5-system.img");
    let mut extra: Vec<(String, Vec<u8>)> = vec![
        ("/home/Downloads/update-2.lpk".into(), good),
        ("/home/Downloads/update-3-broken.lpk".into(), broken),
        ("/home/Downloads/update-forged.lpk".into(), forged),
    ];
    extra.extend(crate::compat::build()?);
    let extra_ref: Vec<(&str, Vec<u8>)> =
        extra.into_iter().map(|(p, d)| (&*Box::leak(p.into_boxed_str()), d)).collect();
    make_system_disk_with(&disk, 192, &extra_ref)?;
    let mut r = Report { checks: Vec::new() };
    let slow = if kvm_available() { 90 } else { 300 };

    // ── boot 1: slot A, packages ──
    let mut s = Session::boot("p5-1", &esp, &disk)?;
    s.wait_prompt(slow)?;
    r.check(
        find(&s, 0, "lumen-boot: slot a (version 1): manifest signature verified").is_some(),
        "loader verifies the signed slot-A manifest (Ed25519) before the kernel",
        "lumen-boot log",
    );
    r.check(find(&s, 0, "init: running slot a").is_some(), "init reports slot A", "init log");
    let o = s.cmd("pkg verify /home/Downloads/hello-1.lpk", slow);
    r.expect(&o, "pkg verify accepts a signed package", &["signature OK", "hello 1"]);
    let o = s.cmd("pkg verify /home/Downloads/hello-tampered.lpk", slow);
    r.expect(&o, "pkg verify rejects a package with one flipped payload bit", &["REJECTED", "SHA-256 mismatch"]);
    let o = s.cmd("pkg verify /home/Downloads/hello-forged.lpk", slow);
    r.expect(&o, "pkg verify rejects a package signed by an untrusted key", &["REJECTED", "signature does not verify"]);
    let o = s.cmd("pkg install /home/Downloads/hello-1.lpk", slow);
    r.expect(&o, "pkg install puts hello 1 in /apps/hello", &["installed hello 1"]);
    let o = s.cmd("pkg list", slow);
    r.expect(&o, "pkg list shows it", &["hello", "Sample packaged app"]);
    let mark = s.log.len();
    let o = s.cmd("open hello", slow);
    r.expect(&o, "open hello launches the installed app", &["launched hello"]);
    let ran = s.wait_for("hello running", slow, |l| l.contains("hello: running version"));
    r.check(
        ran.as_ref().is_ok_and(|l| l.contains("version 1")) || find(&s, mark, "hello: running version 1").is_some(),
        "the packaged app runs (from Strata, not the initfs)",
        ran.unwrap_or_else(|e| e),
    );
    let o = s.cmd("pkg install /home/Downloads/hello-2.lpk", slow);
    r.expect(&o, "upgrade to hello 2 keeps the old version", &["installed hello 2", "was 1"]);
    let o = s.cmd("pkg rollback hello", slow);
    r.expect(&o, "pkg rollback restores version 1", &["rolled back hello to version 1"]);
    let o = s.cmd("pkg remove hello", slow);
    r.expect(&o, "pkg remove", &["removed hello"]);
    let o = s.cmd("pkg list", slow);
    r.expect(&o, "nothing left installed", &["no packages installed"]);

    // ── updates: forged refused, good one staged into slot B ──
    let o = s.cmd("update apply /home/Downloads/update-forged.lpk", slow);
    r.expect(&o, "update apply refuses an update signed by an untrusted key", &["REJECTED"]);
    let o = s.cmd("update apply /home/Downloads/update-2.lpk", slow * 2);
    r.expect(&o, "update apply writes version 2 into slot B", &["version 2 written to slot b"]);
    let o = s.cmd("update status", slow);
    r.expect(&o, "update status shows slot B pending", &["pending=b", "tries=0"]);
    let code = poweroff(&mut s);
    r.check(code == Some(0), "poweroff (boot 1)", format!("{code:?}"));
    s.save_log();
    drop(s);

    // ── boot 2: trial of slot B, confirmed healthy ──
    let mut s = Session::boot("p5-2", &esp, &disk)?;
    s.wait_prompt(slow)?;
    r.check(
        find(&s, 0, "lumen-boot: trying pending slot b (attempt 1 of 3)").is_some(),
        "loader tries the pending slot (attempt counted before it runs)",
        "lumen-boot log",
    );
    r.check(find(&s, 0, "init: release slot build 2").is_some(), "slot B runs the updated initfs", "init: release");
    let c = match find(&s, 0, "init: slot b healthy") {
        Some(l) => Ok(l),
        None => s.wait_for("confirm", slow, |l| l.contains("init: slot b healthy")),
    };
    r.check(c.is_ok(), "init confirms the healthy trial: slot B becomes active", c.unwrap_or_else(|e| e));
    let code = poweroff(&mut s);
    r.check(code == Some(0), "poweroff (boot 2)", format!("{code:?}"));
    s.save_log();
    drop(s);

    // ── boot 3: slot B is now the active slot; stage a broken update into slot A ──
    let mut s = Session::boot("p5-3", &esp, &disk)?;
    s.wait_prompt(slow)?;
    r.check(
        find(&s, 0, "lumen-boot: slot b (version 2)").is_some() && find(&s, 0, "trying pending").is_none(),
        "next boot uses slot B as active (no trial)",
        "lumen-boot log",
    );
    let o = s.cmd("update apply /home/Downloads/update-3-broken.lpk", slow * 2);
    r.expect(&o, "a (deliberately broken) update 3 is staged into slot A", &["version 3 written to slot a"]);
    let _ = poweroff(&mut s);
    s.save_log();
    drop(s);

    // ── boots 4–6: the broken slot is tried three times and never confirmed ──
    for attempt in 1..=3 {
        let mut s = Session::boot(&format!("p5-{}", 3 + attempt), &esp, &disk)?;
        let tried = s.wait_for("trial", slow, |l| l.contains("lumen-boot: trying pending slot a"));
        let up = match find(&s, 0, "init: system up") {
            Some(l) => Ok(l),
            None => s.wait_for("system up", slow, |l| l.contains("init: system up") || l.contains("FATAL")),
        };
        let not_confirmed = find(&s, 0, "confirmed as the active slot").is_none();
        r.check(
            tried.as_ref().is_ok_and(|l| l.contains(&format!("attempt {attempt} of 3")))
                && find(&s, 0, "slot build 3").is_some()
                && up.is_ok()
                && not_confirmed,
            &format!("broken slot A: attempt {attempt} of 3 runs and is not confirmed"),
            tried.unwrap_or_else(|e| e),
        );
        s.save_log();
        drop(s); // power is cut: the attempt still counts
    }

    // ── boot 7: automatic rollback to slot B ──
    let mut s = Session::boot("p5-7", &esp, &disk)?;
    let rb = s.wait_for("rollback", slow, |l| l.contains("failed 3 boot attempts: rolling back to slot b"));
    let rb = rb.or_else(|e| find(&s, 0, "failed 3 boot attempts").ok_or(e));
    r.check(rb.is_ok(), "after 3 failed attempts the loader rolls back automatically", rb.unwrap_or_else(|e| e));
    let up = s.wait_prompt(slow);
    r.check(
        up.is_ok() && find(&s, 0, "init: release slot build 2").is_some(),
        "the system comes up on the last good slot (B, build 2)",
        up.err().unwrap_or_else(|| "shell prompt".into()),
    );
    let o = s.cmd("update status", slow);
    r.expect(&o, "update status: running B, nothing pending", &["running slot b", "pending=none"]);

    crate::phase5_compat::run(&mut s, &mut r, slow);

    let code = poweroff(&mut s);
    r.check(code == Some(0), "poweroff (boot 7)", format!("{code:?}"));
    s.save_log();

    let failed = r.checks.iter().filter(|c| !c.0).count();
    let mut report = format!(
        "Lumen Phase 5 packages, updates & compatibility — accel {}\n\n",
        if kvm_available() { "KVM" } else { "TCG" }
    );
    for (ok, name, d) in &r.checks {
        report += &format!("{} {:<78} {}\n", if *ok { "PASS" } else { "FAIL" }, name, d);
    }
    report += &format!("\n{} checks, {} failed\n", r.checks.len(), failed);
    std::fs::write(out_dir().join("phase5-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    if failed == 0 { Ok(()) } else { Err(format!("{failed} phase 5 check(s) failed")) }
}
