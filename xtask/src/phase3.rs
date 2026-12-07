//! Phase 3 system tests: the Prism desktop in QEMU, driven by the emulated PS/2 mouse and keyboard.

use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use crate::boottest::{load_ppm, save_png};
use crate::image::{Artifacts, make_system_disk, stage_esp};
use crate::phase2::{Report, Session};
use crate::{Result, kvm_available, out_dir};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Geo {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    minimized: bool,
}

pub(crate) fn num(line: &str, key: &str) -> Option<i32> {
    line.split_whitespace().find_map(|t| t.strip_prefix(key)).and_then(|v| v.trim_matches(',').parse().ok())
}

/// Latest geometry per window title from `prism: window '<title>' x=.. y=.. w=.. h=.. placement=.. minimized=..`.
fn windows(log: &[String]) -> HashMap<String, (Geo, String)> {
    let mut m = HashMap::new();
    for l in log {
        if let Some(rest) = l.split("prism: window '").nth(1) {
            let title = rest.split('\'').next().unwrap_or("").to_string();
            let g = Geo {
                x: num(rest, "x=").unwrap_or(0),
                y: num(rest, "y=").unwrap_or(0),
                w: num(rest, "w=").unwrap_or(0),
                h: num(rest, "h=").unwrap_or(0),
                minimized: rest.contains("minimized=true"),
            };
            let placement =
                rest.split("placement=").nth(1).and_then(|p| p.split_whitespace().next()).unwrap_or("").to_string();
            m.insert(title, (g, placement));
        }
    }
    m
}

fn icon(log: &[String], title: &str) -> Option<(i32, i32)> {
    let needle = format!("prism: taskbar icon '{title}'");
    log.iter()
        .rev()
        .find(|l| l.contains(&needle))
        .map(|l| (num(l, "x=").unwrap_or(0) + 20, num(l, "y=").unwrap_or(0) + 20))
}

pub(crate) struct Mouse {
    pub(crate) pos: (i32, i32),
}

impl Mouse {
    /// Move to (x, y) and click; returns where Prism saw the button go down.
    pub(crate) fn click(&mut self, s: &mut Session, x: i32, y: i32) -> Result<(i32, i32)> {
        for _attempt in 0..3 {
            s.monitor(&format!("mouse_move {} {}", x - self.pos.0, y - self.pos.1))?;
            std::thread::sleep(Duration::from_millis(400));
            s.monitor("mouse_button 1")?;
            let l = s.wait_for("button down", 60, |l| l.contains("prism: button down at"))?;
            let at = l.split("at ").nth(1).unwrap_or("0,0").trim();
            let mut it = at.split(',');
            let seen = (
                it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
                it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            );
            self.pos = seen;
            if (seen.0 - x).abs() <= 3 && (seen.1 - y).abs() <= 3 {
                return Ok(seen);
            }
            s.monitor("mouse_button 0")?; // missed: release and correct
            std::thread::sleep(Duration::from_millis(300));
        }
        Err(format!("could not position the pointer at {x},{y} (at {:?})", self.pos))
    }

    pub(crate) fn release(&mut self, s: &mut Session) -> Result {
        s.monitor("mouse_button 0")?;
        std::thread::sleep(Duration::from_millis(300));
        Ok(())
    }
}

pub fn run(a: &Artifacts) -> Result {
    let esp = stage_esp(a, "esp-test", "test")?;
    let disk = out_dir().join("phase3-system.img");
    make_system_disk(&disk)?;
    let mut r = Report { checks: Vec::new() };
    let boot_budget = if kvm_available() { 60 } else { 240 };
    let mut s = Session::boot("p3", &esp, &disk)?;
    s.wait_prompt(boot_budget)?;
    let log = s.log.clone();
    r.check(
        log.iter().any(|l| l.contains("prism: desktop up")),
        "Prism desktop up (display server owns the framebuffer)",
        "prism log",
    );
    r.check(log.iter().any(|l| l.contains("mouse ready")), "PS/2 mouse initialised (aux port, IRQ 12)", "ps2 log");
    let wins = windows(&log);
    r.check(wins.len() >= 4, "4 windows on the desktop", format!("{:?}", wins.keys().collect::<Vec<_>>()));

    // ── visual checks of the desktop: wait until Prism has drawn the terminal window ──
    let created = s.log.iter().position(|l| l.contains("created surface")).unwrap_or(0);
    if !s.log[created..].iter().any(|l| l.contains("prism: frame")) {
        s.wait_for("first frame with the terminal window", 120, |l| l.contains("prism: frame"))?;
    }
    std::thread::sleep(Duration::from_millis(1500));
    let ppm = out_dir().join("phase3-desktop.ppm");
    s.monitor(&format!("screendump {}", ppm.display()))?;
    std::thread::sleep(Duration::from_millis(500));
    match load_ppm(&ppm) {
        Ok(img) => {
            save_png(&img, &out_dir().join("phase3-desktop.png"))?;
            let border = |g: &Geo| img.lum(g.x + g.w / 2, g.y) - img.lum(g.x + g.w / 2, g.y + 20);
            let t = wins.get("Terminal - lsh").map(|w| w.0).unwrap_or_default();
            let n = wins.get("Notes").map(|w| w.0).unwrap_or_default();
            let (bt, bn) = (border(&t), border(&n));
            r.check(bt > 15.0, "luminous border on the focused window's top edge", format!("+{bt:.0} L"));
            let tl = img.lum(t.x + 30, t.y) - img.lum(t.right() - 30, t.bottom() - 1);
            r.check(tl > 0.0, "border gradient: top-left brighter than bottom-right", format!("{tl:+.0} L"));
            let shadow = img.lum(t.x + t.w / 2, t.bottom() + 14) < img.lum(t.x + t.w / 2, t.bottom() + 70) - 1.0;
            r.check(shadow, "layered shadow under the focused window", "darker just below the window");
            r.check(
                bt > bn - 4.0,
                "focused window border at least as bright as an unfocused one",
                format!("focused +{bt:.0} vs unfocused +{bn:.0}"),
            );
            let tb_y = img.h as i32 - 8 - 52;
            let tb = img.lum(img.w as i32 / 2, tb_y) - img.lum(img.w as i32 / 2, tb_y - 10);
            r.check(tb > 5.0, "glass taskbar pill at the bottom", format!("border +{tb:.0} L"));
        }
        Err(e) => r.check(false, "desktop screenshot", e),
    }

    // ── mouse: drag "About Lumen" by its title bar ──
    let mut m = Mouse { pos: (640, 400) };
    let about0 = wins.get("About Lumen").map(|w| w.0).unwrap_or_default();
    let drag = (|| -> Result<Geo> {
        m.click(&mut s, about0.x + 200, about0.y + 15)?;
        s.monitor("mouse_move 60 -40")?;
        std::thread::sleep(Duration::from_millis(300));
        s.monitor("mouse_move 60 -40")?;
        std::thread::sleep(Duration::from_millis(300));
        m.release(&mut s)?;
        let l = s.wait_for("About placed", 60, |l| {
            l.contains("prism: window 'About Lumen'") && !l.contains(&format!("x={} y={}", about0.x, about0.y))
        })?;
        Ok(windows(&[l]).get("About Lumen").map(|w| w.0).unwrap_or_default())
    })();
    match drag {
        Ok(g) => r.check(
            (g.x - about0.x - 120).abs() <= 8 && (g.y - about0.y + 80).abs() <= 8,
            "mouse drag moves a window (PS/2 mouse → Prism)",
            format!("({},{}) → ({},{})", about0.x, about0.y, g.x, g.y),
        ),
        Err(e) => r.check(false, "mouse drag moves a window (PS/2 mouse → Prism)", e),
    }
    m.pos = (m.pos.0 + 120, m.pos.1 - 80);

    // ── keyboard snapping (About is focused after the click) ──
    for (k, want, name) in [
        ("meta_l-left", "Left", "Win+Left snaps to the left half"),
        ("meta_l-up", "Maximized", "Win+Up maximizes"),
        ("meta_l-down", "Floating", "Win+Down restores"),
    ] {
        s.monitor(&format!("sendkey {k}"))?;
        let got = s.wait_for(name, 60, |l| {
            l.contains("prism: window 'About Lumen'") && l.contains(&format!("placement={want}"))
        });
        let detail =
            got.as_ref().map(|l| l.split("prism: ").nth(1).unwrap_or("").to_string()).unwrap_or_else(|e| e.clone());
        r.check(got.is_ok(), name, detail);
    }

    // ── minimize with the yellow control, restore from the taskbar ──
    let about = windows(&s.log).get("About Lumen").map(|w| w.0).unwrap_or_default();
    let min = (|| -> Result {
        m.click(&mut s, about.x + 42, about.y + 19)?;
        m.release(&mut s)?;
        s.wait_for("minimized", 60, |l| l.contains("prism: window 'About Lumen'") && l.contains("minimized=true"))
            .map(|_| ())
    })();
    r.check(
        min.is_ok(),
        "minimize control sends the window to the taskbar",
        min.err().unwrap_or_else(|| "minimized=true".into()),
    );
    let restore = (|| -> Result {
        let (ix, iy) = icon(&s.log, "About Lumen").ok_or("no taskbar icon logged")?;
        m.click(&mut s, ix, iy)?;
        m.release(&mut s)?;
        s.wait_for("restored", 60, |l| l.contains("prism: window 'About Lumen'") && l.contains("minimized=false"))
            .map(|_| ())
    })();
    r.check(
        restore.is_ok(),
        "taskbar icon restores the window",
        restore.err().unwrap_or_else(|| "minimized=false".into()),
    );

    // ── the terminal keeps working after a resize (Win+Left on the terminal) ──
    let term = windows(&s.log).get("Terminal - lsh").map(|w| w.0).unwrap_or_default();
    let resized = (|| -> Result<String> {
        m.click(&mut s, term.x + 300, term.y + 15)?;
        m.release(&mut s)?;
        s.monitor("sendkey meta_l-left")?;
        let l = s.wait_for("terminal resize", 60, |l| l.contains("term: resized to"))?;
        Ok(l)
    })();
    r.check(
        resized.is_ok(),
        "client resize: terminal gets a new surface and re-lays out",
        resized.clone().unwrap_or_else(|e| e),
    );
    let o = s.cmd("echo after-resize", 60);
    r.expect(&o, "shell still works in the resized terminal", &["after-resize"]);

    // Let Prism finish re-rendering after the snap (multi-second frames under TCG).
    let resized_at = s.log.iter().rposition(|l| l.contains("term: resized to")).unwrap_or(0);
    let snapped_at = s
        .log
        .iter()
        .rposition(|l| l.contains("prism: window 'Terminal - lsh'") && l.contains("placement=Left"))
        .unwrap_or(resized_at);
    if !s.log[snapped_at.max(resized_at)..].iter().any(|l| l.contains("prism: frame")) {
        let _ = s.wait_for("frame after the snap", 120, |l| l.contains("prism: frame"));
    }
    std::thread::sleep(Duration::from_millis(4000));
    let ppm2 = out_dir().join("phase3-after.ppm");
    if s.monitor(&format!("screendump {}", ppm2.display())).is_ok() {
        std::thread::sleep(Duration::from_millis(500));
        if let Ok(img) = load_ppm(&ppm2) {
            save_png(&img, &out_dir().join("phase3-after.png"))?;
        }
    }
    let _ = s.stdin.write_all(b"poweroff\r");
    let _ = s.stdin.flush();
    let code = s.wait_exit(60);
    r.check(code == Some(0), "poweroff from the desktop session", format!("exit {code:?}"));
    s.save_log();

    let failed = r.checks.iter().filter(|c| !c.0).count();
    let mut report = format!("Lumen Phase 3 desktop test — accel {}\n\n", if kvm_available() { "KVM" } else { "TCG" });
    for (ok, name, d) in &r.checks {
        report += &format!("{} {:<70} {}\n", if *ok { "PASS" } else { "FAIL" }, name, d);
    }
    report += &format!("\n{} checks, {} failed\n", r.checks.len(), failed);
    std::fs::write(out_dir().join("phase3-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    if failed == 0 { Ok(()) } else { Err(format!("{failed} phase 3 check(s) failed")) }
}

impl Geo {
    fn right(&self) -> i32 {
        self.x + self.w
    }
    fn bottom(&self) -> i32 {
        self.y + self.h
    }
}
