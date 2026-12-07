//! Phase 4 system tests: the desktop shell and core apps in QEMU, driven through the emulated
//! PS/2 keyboard and mouse (QEMU monitor `sendkey`, `mouse_move`, `mouse_button`).

use std::io::Write;
use std::time::Duration;

use crate::boottest::{Image, load_ppm, save_png};
use crate::image::{Artifacts, make_system_disk, stage_esp};
use crate::phase2::{Report, Session};
use crate::phase3::{Mouse, num};
use crate::{Result, kvm_available, out_dir};

fn key(s: &Session, k: &str) -> Result {
    s.monitor(&format!("sendkey {k}"))?;
    std::thread::sleep(Duration::from_millis(120));
    Ok(())
}

/// Read log lines until Prism has been idle (no frame that rebuilt glass) for `quiet` seconds.
fn settle(s: &mut Session, quiet: u64) {
    for _ in 0..40 {
        if s.wait_for("frame", quiet, |l| l.contains("prism: frame")).is_err() {
            return;
        }
    }
}

fn screenshot(s: &mut Session, name: &str) -> Option<Image> {
    let ppm = out_dir().join(format!("{name}.ppm"));
    s.monitor(&format!("screendump {}", ppm.display())).ok()?;
    std::thread::sleep(Duration::from_millis(700));
    let img = load_ppm(&ppm).ok()?;
    let _ = save_png(&img, &out_dir().join(format!("{name}.png")));
    Some(img)
}

/// Mean luminance across the taskbar pill's middle band.
fn taskbar_lum(img: &Image) -> f64 {
    let y = img.h as i32 - 8 - 26;
    let cx = img.w as i32 / 2;
    let mut sum = 0.0;
    let mut n = 0.0;
    for dy in [-14, -8, 8, 14] {
        for x in (cx - 160..cx + 160).step_by(4) {
            sum += img.lum(x, y + dy);
            n += 1.0;
        }
    }
    sum / n
}

/// Several processes log concurrently, so events of one step can arrive in any order: accept a
/// line already seen in the last 40 log lines, else wait for it.
fn seen_or_wait(s: &mut Session, what: &str, secs: u64, pred: impl Fn(&str) -> bool) -> Result<String> {
    let from = s.log.len().saturating_sub(40);
    if let Some(l) = s.log[from..].iter().find(|l| pred(l)) {
        return Ok(l.clone());
    }
    s.wait_for(what, secs, pred)
}

fn step(r: &mut Report, name: &str, res: Result<String>) {
    let detail = match &res {
        Ok(d) => d.clone(),
        Err(e) => e.clone(),
    };
    r.check(res.is_ok(), name, detail);
}

fn after(l: &str) -> String {
    l.split("prism: ").nth(1).or_else(|| l.split("] ").nth(1)).unwrap_or(l).to_string()
}

pub fn run(a: &Artifacts) -> Result {
    let esp = stage_esp(a, "esp-test", "test")?;
    let disk = out_dir().join("phase4-system.img");
    make_system_disk(&disk)?;
    let mut r = Report { checks: Vec::new() };
    let tcg = !kvm_available();
    let slow = if tcg { 240 } else { 60 };
    let mut s = Session::boot("p4", &esp, &disk)?;
    s.wait_prompt(slow)?;
    r.check(
        s.log.iter().any(|l| l.contains("prism: no saved settings")),
        "first boot: no saved shell settings, defaults used",
        "prism log",
    );
    settle(&mut s, 5);

    // ── 4. Super tap → Start; search "calc"; Enter launches Calculator; 2+3= shows 5 ──
    let res = (|| -> Result<String> {
        key(&s, "meta_l")?;
        s.wait_for("Start open", slow, |l| l.contains("prism: panel Start open"))?;
        s.type_keys("calc")?;
        s.wait_for("query", slow, |l| l.contains("prism: start query 'calc'"))?;
        key(&s, "ret")?;
        s.wait_for("calc launched", slow, |l| l.contains("init: launched calc"))?;
        seen_or_wait(&mut s, "calc ready", slow, |l| l.contains("calc: ready"))?;
        seen_or_wait(&mut s, "calc focused", slow, |l| l.contains("prism: focus 'Calculator'"))?;
        s.type_keys("2+3=")?;
        let l = s.wait_for("result", slow, |l| l.contains("calc: 2+3 ="))?;
        if l.contains("= 5") { Ok(after(&l)) } else { Err(l) }
    })();
    step(&mut r, "Super tap opens Start; 'calc' + Enter launches Calculator; 2+3= gives 5", res);
    settle(&mut s, 5);

    // ── 5. Win+A → Control Center; click Dark Mode → light glass ──
    let before = screenshot(&mut s, "phase4-dark").map(|i| taskbar_lum(&i)).unwrap_or(0.0);
    let mut m = Mouse { pos: (640, 400) };
    let res = (|| -> Result<String> {
        key(&s, "meta_l-a")?;
        s.wait_for("CC open", slow, |l| l.contains("prism: panel Control Center open"))?;
        let tile = s.wait_for("Dark Mode tile", 30, |l| l.contains("prism: cc tile 'Dark Mode'"))?;
        let (x, y) = (num(&tile, "x=").unwrap_or(0) + 32, num(&tile, "y=").unwrap_or(0) + 32);
        settle(&mut s, 4);
        m.click(&mut s, x, y)?;
        m.release(&mut s)?;
        let l = s.wait_for("dark=0", slow, |l| l.contains("prism: setting dark=0"))?;
        key(&s, "esc")?;
        s.wait_for("CC closed", slow, |l| l.contains("prism: panel Control Center closed"))?;
        Ok(after(&l))
    })();
    step(&mut r, "Win+A opens Control Center; clicking Dark Mode switches the theme", res);
    settle(&mut s, 6);
    let light = screenshot(&mut s, "phase4-light").map(|i| taskbar_lum(&i)).unwrap_or(0.0);
    r.check(
        light > before + 40.0,
        "light glass after toggling Dark Mode (taskbar luminance)",
        format!("{before:.0} → {light:.0} L"),
    );

    // ── 6. Control Center edit: add Lock Screen from Start's context menu, then remove it ──
    let res = (|| -> Result<String> {
        key(&s, "meta_l")?;
        s.wait_for("Start open", slow, |l| l.contains("prism: panel Start open"))?;
        s.type_keys("lock screen")?;
        s.wait_for("query", slow, |l| l.contains("prism: start query 'lock screen'"))?;
        key(&s, "shift-f10")?;
        key(&s, "ret")?;
        let add =
            s.wait_for("layout with Lock", slow, |l| l.contains("prism: setting layout=") && l.contains("Lock"))?;
        key(&s, "shift-f10")?;
        key(&s, "ret")?;
        s.wait_for("layout without Lock", slow, |l| l.contains("prism: setting layout=") && !l.contains("Lock"))?;
        key(&s, "esc")?;
        key(&s, "esc")?;
        s.wait_for("Start closed", slow, |l| l.contains("prism: panel Start closed"))?;
        Ok(format!("added then removed ({} tiles)", add.matches(',').count() + 1))
    })();
    step(&mut r, "Control Center edit: add Lock Screen from Start's menu, then remove it", res);
    settle(&mut s, 5);

    // ── 7. Settings app toggles Reduce Transparency ──
    let res = (|| -> Result<String> {
        key(&s, "meta_l-i")?;
        seen_or_wait(&mut s, "settings launched", slow, |l| l.contains("init: launched settings"))?;
        seen_or_wait(&mut s, "settings focused", slow, |l| l.contains("prism: focus 'Settings'"))?;
        key(&s, "down")?;
        key(&s, "down")?;
        key(&s, "spc")?;
        let l = s.wait_for("reduce_transparency=1", slow, |l| l.contains("prism: setting reduce_transparency=1"))?;
        Ok(after(&l))
    })();
    step(&mut r, "Settings app turns on Reduce Transparency (Prism applies and persists it)", res);
    settle(&mut s, 6);
    if let Some(img) = screenshot(&mut s, "phase4-solid") {
        // Frosted-solid: the taskbar shows no wallpaper colour variation behind it.
        let y = img.h as i32 - 8 - 52 + 4; // above the icons, below the rim highlight
        let cx = img.w as i32 / 2;
        let vals: Vec<f64> = (cx - 120..cx + 120).step_by(6).map(|x| img.lum(x, y)).collect();
        let mean = vals.iter().sum::<f64>() / vals.len() as f64;
        let var = vals.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / vals.len() as f64;
        r.check(var < 30.0, "Reduce Transparency: taskbar is frosted-solid", format!("luminance variance {var:.1}"));
    }
    let _ = key(&s, "spc"); // back to glass
    let _ = s.wait_for("reduce_transparency=0", slow, |l| l.contains("prism: setting reduce_transparency=0"));
    let _ = key(&s, "alt-f4");
    settle(&mut s, 5);

    // ── 8. Files → /etc → motd opens in Text; edit and save; the shell sees it ──
    let res = (|| -> Result<String> {
        key(&s, "meta_l-e")?;
        seen_or_wait(&mut s, "files listing /", slow, |l| l.contains("files: listing / ("))?;
        seen_or_wait(&mut s, "files focused", slow, |l| l.contains("prism: focus 'Files'"))?;
        s.type_keys("e")?;
        key(&s, "ret")?;
        let ls = s.wait_for("listing /etc", slow, |l| l.contains("files: listing /etc"))?;
        s.type_keys("m")?;
        key(&s, "ret")?;
        s.wait_for("open motd", slow, |l| l.contains("files: open /etc/motd"))?;
        seen_or_wait(&mut s, "text opened", slow, |l| l.contains("text: opened '/etc/motd'"))?;
        seen_or_wait(&mut s, "text focused", slow, |l| l.contains("prism: focus 'Text - motd'"))?;
        s.type_keys("hi from text ")?;
        key(&s, "ctrl-s")?;
        let saved = s.wait_for("saved", slow, |l| l.contains("text: saved /etc/motd"))?;
        Ok(format!("{}; {}", after(&ls), after(&saved)))
    })();
    step(&mut r, "Files lists /etc and opens motd in Text; Ctrl+S saves", res);
    let o = s.cmd("cat /etc/motd", slow);
    r.expect(&o, "shell `cat` shows the edit made in Text", &["hi from text"]);
    let _ = key(&s, "alt-f4");
    settle(&mut s, 4);

    // ── 9. Task Manager lists processes ──
    let res = (|| -> Result<String> {
        key(&s, "ctrl-shift-esc")?;
        let l = s.wait_for("taskmgr", slow, |l| l.contains("taskmgr:") && l.contains("processes"))?;
        let n: i32 = l
            .split("taskmgr: ")
            .nth(1)
            .and_then(|t| t.split_whitespace().next())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if n >= 10 { Ok(after(&l)) } else { Err(l) }
    })();
    step(&mut r, "Ctrl+Shift+Esc opens Task Manager, which lists processes", res);
    settle(&mut s, 4);

    // ── 10. Win+Shift+S saves a PNG screenshot and raises a toast ──
    let res = (|| -> Result<String> {
        key(&s, "meta_l-shift-s")?;
        let l = s.wait_for("screenshot saved", slow * 2, |l| l.contains("prism: saved /home/Pictures/screenshot-"))?;
        Ok(after(&l))
    })();
    step(&mut r, "Win+Shift+S saves a PNG screenshot to /home/Pictures", res);
    let o = s.cmd("ls /home/Pictures", slow);
    r.expect(&o, "the screenshot is visible to the shell (`ls`)", &["screenshot-", ".png"]);
    settle(&mut s, 4);

    // ── 11. Alt+Tab switches focus; Alt+F4 closes the focused app ──
    let res = (|| -> Result<String> {
        let cur = s.log.iter().rev().find(|l| l.contains("prism: focus '")).cloned().unwrap_or_default();
        key(&s, "alt-tab")?;
        s.wait_for("switcher", slow, |l| l.contains("prism: panel Switcher open"))?;
        let l = s.wait_for("new focus", slow, |l| l.contains("prism: focus '") && *l != *cur)?;
        Ok(format!("{} → {}", after(&cur), after(&l)))
    })();
    step(&mut r, "Alt+Tab switches focus (MRU switcher)", res);
    let res = (|| -> Result<String> {
        settle(&mut s, 3);
        key(&s, "alt-f4")?;
        let l = s.wait_for("client gone", slow, |l| l.contains("prism: client") && l.contains("disconnected"))?;
        Ok(after(&l))
    })();
    step(&mut r, "Alt+F4 closes the focused app", res);

    let _ = s.stdin.write_all(b"poweroff\r");
    let _ = s.stdin.flush();
    let code = s.wait_exit(90);
    r.check(code == Some(0), "poweroff", format!("exit {code:?}"));
    s.save_log();
    drop(s);

    // ── 5b. Settings persist across a reboot ──
    let mut s2 = Session::boot("p4b", &esp, &disk)?;
    let res = s2.wait_for("settings loaded", slow, |l| l.contains("prism: settings loaded"));
    let ok = res.as_ref().is_ok_and(|l| l.contains("dark=0"));
    r.check(
        ok,
        "shell settings persist across a reboot (light theme restored)",
        res.map(|l| after(&l)).unwrap_or_else(|e| e),
    );
    let _ = s2.wait_prompt(slow);
    let _ = s2.stdin.write_all(b"poweroff\r");
    let _ = s2.stdin.flush();
    let _ = s2.wait_exit(90);
    s2.save_log();

    let failed = r.checks.iter().filter(|c| !c.0).count();
    let mut report =
        format!("Lumen Phase 4 shell & apps test — accel {}\n\n", if kvm_available() { "KVM" } else { "TCG" });
    for (ok, name, d) in &r.checks {
        report += &format!("{} {:<78} {}\n", if *ok { "PASS" } else { "FAIL" }, name, d);
    }
    report += &format!("\n{} checks, {} failed\n", r.checks.len(), failed);
    std::fs::write(out_dir().join("phase4-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    if failed == 0 { Ok(()) } else { Err(format!("{failed} phase 4 check(s) failed")) }
}
