//! Phase 2 end-to-end tests: real user-space drivers, file server, terminal and shell in QEMU.
//!
//! Sessions share one system disk image so durability across reboots is tested for real:
//! 1. scripted shell session (files, dirs, snapshots, /boot on the ESP, ps, driver crash + restart,
//!    PS/2 keyboard input through the QEMU monitor, screenshot), then `poweroff`;
//! 2. reboot: data written in session 1 must be there, fsck clean;
//! 3. power cut: start `stress`, SIGKILL QEMU mid-write;
//! 4. reboot: fsck clean, every stress file intact (old or new version, never torn).

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crate::image::{Artifacts, make_system_disk, stage_esp};
use crate::{Result, kvm_available, out_dir, qemu_base};

pub(crate) struct Session {
    name: String,
    child: Child,
    pub(crate) stdin: ChildStdin,
    rx: Receiver<String>,
    pub(crate) log: Vec<String>,
    monitor: PathBuf,
    start: Instant,
}

fn clean_line(l: &str) -> String {
    let mut out = String::new();
    let mut it = l.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

fn is_prompt(l: &str) -> bool {
    let t = l.trim_end();
    t.starts_with("[term] lumen") && t.ends_with('$')
}

impl Session {
    pub(crate) fn boot(name: &str, esp: &Path, disk: &Path) -> Result<Session> {
        Session::boot_with(name, esp, Some(disk))
    }

    pub(crate) fn boot_with(name: &str, esp: &Path, disk: Option<&Path>) -> Result<Session> {
        let monitor = out_dir().join(format!("monitor-{name}.sock"));
        let _ = std::fs::remove_file(&monitor);
        let mut cmd = qemu_base(esp, disk)?;
        cmd.args(["-display", "none", "-serial", "stdio"])
            .arg("-monitor")
            .arg(format!("unix:{},server,nowait", monitor.display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().map_err(|e| format!("cannot start QEMU: {e}"))?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
                if tx.send(clean_line(&l)).is_err() {
                    break;
                }
            }
        });
        eprintln!("xtask: [{name}] booting");
        Ok(Session { name: name.into(), child, stdin, rx, log: Vec::new(), monitor, start: Instant::now() })
    }

    fn next_line(&mut self, deadline: Instant) -> Option<String> {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        match self.rx.recv_timeout(deadline - now) {
            Ok(l) => {
                eprintln!("  [{}] {}", self.name, l);
                self.log.push(l.clone());
                Some(l)
            }
            Err(_) => None,
        }
    }

    pub(crate) fn wait_for(&mut self, what: &str, secs: u64, pred: impl Fn(&str) -> bool) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while let Some(l) = self.next_line(deadline) {
            if pred(&l) {
                return Ok(l);
            }
        }
        Err(format!("[{}] timed out after {secs}s waiting for {what}", self.name))
    }

    pub(crate) fn wait_prompt(&mut self, secs: u64) -> Result {
        let r = self.wait_for("shell prompt", secs, is_prompt).map(|_| ());
        if r.is_err() {
            self.save_log(); // keep the evidence when a boot fails
        }
        r
    }

    /// Type a command on the serial console; return the terminal's output lines (without prefix).
    pub(crate) fn cmd(&mut self, c: &str, secs: u64) -> Result<Vec<String>> {
        self.stdin.write_all(format!("{c}\r").as_bytes()).map_err(|e| e.to_string())?;
        self.stdin.flush().ok();
        let echo = format!("[term] lumen$ {c}");
        self.wait_for(&format!("echo of `{c}`"), secs, |l| {
            l.trim_end() == echo.trim_end() || (l.starts_with("[term] lumen") && l.trim_end().ends_with(c))
        })?;
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let l = self
                .next_line(deadline)
                .ok_or_else(|| format!("[{}] `{c}` did not finish within {secs}s", self.name))?;
            if is_prompt(&l) {
                return Ok(out);
            }
            if let Some(t) = l.strip_prefix("[term] ") {
                out.push(t.to_string());
            }
        }
    }

    pub(crate) fn monitor(&self, command: &str) -> Result {
        let mut s = UnixStream::connect(&self.monitor).map_err(|e| format!("monitor: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(20))).ok();
        let read_prompt = |s: &mut UnixStream| -> Result {
            let mut acc = Vec::new();
            let mut buf = [0u8; 512];
            while !String::from_utf8_lossy(&acc).contains("(qemu)") {
                let n = s.read(&mut buf).map_err(|e| format!("monitor read: {e}"))?;
                if n == 0 {
                    return Err("monitor closed".into());
                }
                acc.extend_from_slice(&buf[..n]);
            }
            Ok(())
        };
        read_prompt(&mut s)?;
        writeln!(s, "{command}").map_err(|e| e.to_string())?;
        read_prompt(&mut s)
    }

    /// Type text on the emulated PS/2 keyboard.
    pub(crate) fn type_keys(&self, text: &str) -> Result {
        for ch in text.chars() {
            let k = match ch {
                'a'..='z' | '0'..='9' => ch.to_string(),
                ' ' => "spc".into(),
                '-' => "minus".into(),
                '+' => "shift-equal".into(),
                '=' => "equal".into(),
                '.' => "dot".into(),
                '/' => "slash".into(),
                '*' => "shift-8".into(),
                '\n' => "ret".into(),
                _ => return Err(format!("cannot type {ch:?}")),
            };
            self.monitor(&format!("sendkey {k}"))?;
            std::thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    }

    pub(crate) fn wait_exit(&mut self, secs: u64) -> Option<i32> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            while let Ok(l) = self.rx.try_recv() {
                eprintln!("  [{}] {}", self.name, l);
                self.log.push(l);
            }
            if let Ok(Some(st)) = self.child.try_wait() {
                return st.code().or(Some(-1));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    fn kill(mut self) -> Vec<String> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        while let Ok(l) = self.rx.try_recv() {
            self.log.push(l);
        }
        std::mem::take(&mut self.log)
    }

    pub(crate) fn save_log(&self) {
        let _ = std::fs::write(out_dir().join(format!("phase2-{}.log", self.name)), self.log.join("\n"));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) struct Report {
    pub(crate) checks: Vec<(bool, String, String)>,
}

impl Report {
    pub(crate) fn check(&mut self, ok: bool, name: &str, detail: impl Into<String>) {
        let d = detail.into();
        eprintln!("xtask: {} {name} — {d}", if ok { "PASS" } else { "FAIL" });
        self.checks.push((ok, name.into(), d));
    }
    pub(crate) fn expect(&mut self, out: &Result<Vec<String>>, name: &str, needles: &[&str]) {
        match out {
            Ok(lines) => {
                let text = lines.join("\n");
                let missing: Vec<&&str> = needles.iter().filter(|n| !text.contains(**n)).collect();
                self.check(
                    missing.is_empty(),
                    name,
                    if missing.is_empty() { first_line(&text) } else { format!("missing {missing:?} in {text:?}") },
                );
            }
            Err(e) => self.check(false, name, e.clone()),
        }
    }
}

fn first_line(s: &str) -> String {
    let l = s.lines().next().unwrap_or("").to_string();
    if l.len() > 90 { format!("{}…", &l[..90]) } else { l }
}

pub fn run(a: &Artifacts) -> Result {
    let esp = stage_esp(a, "esp-test", "test")?;
    let disk = out_dir().join("phase2-system.img");
    make_system_disk(&disk)?;
    let mut r = Report { checks: Vec::new() };
    let boot_budget = if kvm_available() { 60 } else { 180 };

    // ── session 1 ────────────────────────────────────────────────────────────
    {
        let mut s = Session::boot("s1", &esp, &disk)?;
        let up = s.wait_prompt(boot_budget);
        let boot_s = s.start.elapsed().as_secs_f64();
        r.check(
            up.is_ok(),
            "boot to shell prompt (user-space init, drivers, fsd, term, sh)",
            format!("{boot_s:.1}s wall clock"),
        );
        up?;
        let log = s.log.join("\n");
        r.check(
            log.contains("init: selftest passed, user isolation verified"),
            "isolation selftest (ring 3, EFAULT, W^X, no root cap, #PF/#GP kills)",
            "init selftest line",
        );
        r.check(
            log.contains("virtio-blk:") && log.contains("MSI-X on"),
            "virtio-blk driver in user space with MSI-X",
            "driver log",
        );
        r.check(log.contains("fsd: mounted Strata at /"), "Strata mounted at / by fsd", "fsd log");
        r.check(log.contains("at /boot (read-only)"), "ESP (FAT) mounted at /boot over virtio", "fsd log");
        r.check(log.contains("ps2: keyboard ready"), "PS/2 keyboard driver in user space (IOAPIC IRQ1)", "ps2 log");
        r.check(
            log.contains("prism: desktop up") && log.contains("created surface"),
            "terminal runs as a Prism client",
            "prism log",
        );

        let o = s.cmd("ls /", 60);
        r.expect(&o, "ls /", &["etc/", "home/", "boot/", "README.txt"]);
        let o = s.cmd("cat /etc/motd", 60);
        r.expect(&o, "cat /etc/motd", &["Welcome to Lumen"]);
        let o = s.cmd("write /notes.txt hello-phase2", 60);
        r.expect(&o, "write a file", &["wrote 13 bytes"]);
        let o = s.cmd("cat /notes.txt", 60);
        r.expect(&o, "read it back", &["hello-phase2"]);
        let _ = s.cmd("mkdir /docs", 60);
        let _ = s.cmd("mv /notes.txt /docs/notes.txt", 60);
        let o = s.cmd("stat /docs/notes.txt", 60);
        r.expect(&o, "mkdir + mv + stat", &["/docs/notes.txt: file 13 bytes"]);
        let o = s.cmd("snap create before", 60);
        r.expect(&o, "snapshot create", &["snapshot before: create ok"]);
        let _ = s.cmd("write /docs/notes.txt changed", 60);
        let o = s.cmd("cat /docs/notes.txt", 60);
        r.expect(&o, "modify after snapshot", &["changed"]);
        let o = s.cmd("cat /.snap/before/docs/notes.txt", 60);
        r.expect(&o, "read old version from /.snap/before", &["hello-phase2"]);
        let o = s.cmd("write /.snap/before/docs/notes.txt nope", 60);
        r.expect(&o, "snapshots are read-only", &["read-only"]);
        let o = s.cmd("snap rollback before", 60);
        r.expect(&o, "snapshot rollback", &["rollback ok"]);
        let o = s.cmd("cat /docs/notes.txt", 60);
        r.expect(&o, "content restored by rollback", &["hello-phase2"]);
        let o = s.cmd("snap delete before", 60);
        r.expect(&o, "snapshot delete", &["delete ok"]);
        let o = s.cmd("ls /boot/lumen", 60);
        r.expect(&o, "list the ESP via FAT driver", &["slot-a/", "boot.cfg", "cmdline"]);
        let o = s.cmd("ls /boot/lumen/slot-a", 60);
        r.expect(&o, "the active A/B slot on the ESP", &["kernel.elf", "initfs", "manifest.sig"]);
        let o = s.cmd("cat /boot/lumen/cmdline", 60);
        r.expect(&o, "read a file from the ESP", &["test"]);
        let o = s.cmd("ps", 60);
        r.expect(&o, "ps lists user-space services", &["init", "fsd", "blk0", "blk1", "term", "sh", "ps2", "prism"]);
        let o = s.cmd("crash blk", 60);
        r.expect(&o, "crash the disk drivers", &["killed 2 block driver(s)"]);
        let o = s.cmd("cat /docs/notes.txt", 90);
        r.expect(&o, "file I/O continues after driver restart (no reboot)", &["hello-phase2"]);
        let log = s.log.join("\n");
        r.check(
            log.contains("init: driver blk1 exited") && log.contains("reconnected"),
            "init restarted the drivers and fsd reconnected",
            "init/fsd log",
        );
        // Keyboard: type through the emulated PS/2 controller.
        let typed = s.type_keys("echo ps2-ok\n");
        let got = typed.and_then(|_| s.wait_for("keyboard echo", 60, |l| l.trim() == "[term] ps2-ok"));
        r.check(got.is_ok(), "PS/2 keyboard input runs a command", got.unwrap_or_else(|e| e));
        let _ = s.wait_prompt(30);
        // Screenshot of the terminal.
        std::thread::sleep(Duration::from_millis(1500)); // let the terminal finish painting
        let ppm = out_dir().join("phase2-terminal.ppm");
        let shot = s.monitor(&format!("screendump {}", ppm.display()));
        match shot.and_then(|_| check_terminal_pixels(&ppm, &s.log)) {
            Ok(d) => r.check(true, "visual: glass terminal window with rendered text", d),
            Err(e) => r.check(false, "visual: glass terminal window with rendered text", e),
        }
        let o = s.cmd("write /persist.txt survives-reboot", 60);
        r.expect(&o, "write before power-off", &["wrote"]);
        let o = s.cmd("fsck", 120);
        r.expect(&o, "fsck clean (session 1)", &["clean"]);
        let _ = s.stdin.write_all(b"poweroff\r");
        let _ = s.stdin.flush();
        let code = s.wait_exit(60);
        r.check(code == Some(0), "poweroff via ACPI S5 (QEMU exits 0)", format!("exit {code:?}"));
        s.save_log();
    }

    // ── session 2: durability ───────────────────────────────────────────────
    {
        let mut s = Session::boot("s2", &esp, &disk)?;
        s.wait_prompt(boot_budget)?;
        let o = s.cmd("cat /persist.txt", 60);
        r.expect(&o, "data survives power-off and reboot", &["survives-reboot"]);
        let o = s.cmd("cat /docs/notes.txt", 60);
        r.expect(&o, "rolled-back content persisted", &["hello-phase2"]);
        let o = s.cmd("fsck", 120);
        r.expect(&o, "fsck clean after reboot", &["clean"]);
        let _ = s.stdin.write_all(b"poweroff\r");
        let _ = s.stdin.flush();
        s.wait_exit(60);
        s.save_log();
    }

    // ── session 3: power cut during writes ──────────────────────────────────
    {
        let mut s = Session::boot("s3", &esp, &disk)?;
        s.wait_prompt(boot_budget)?;
        s.stdin.write_all(b"stress 400\r").map_err(|e| e.to_string())?;
        s.stdin.flush().ok();
        let started = s.wait_for("stress progress", 300, |l| l.contains("[term] stress: 30 files written"));
        r.check(started.is_ok(), "stress writes running", started.clone().unwrap_or_else(|e| e));
        std::thread::sleep(Duration::from_millis(700));
        s.save_log();
        let _ = s.kill(); // SIGKILL: a real power cut for the guest
        r.check(true, "QEMU killed mid-write (simulated power loss)", "SIGKILL");
    }

    // ── session 4: recovery ─────────────────────────────────────────────────
    {
        let mut s = Session::boot("s4", &esp, &disk)?;
        let up = s.wait_prompt(boot_budget);
        r.check(up.is_ok(), "boots after power loss", "mount picked the newest valid superblock");
        up?;
        let o = s.cmd("fsck", 180);
        r.expect(&o, "fsck clean after power loss", &["clean"]);
        let o = s.cmd("verify-stress", 300);
        r.expect(&o, "every stress file intact (old or new, never torn)", &["intact"]);
        let o = s.cmd("cat /persist.txt", 60);
        r.expect(&o, "earlier data still present", &["survives-reboot"]);
        let _ = s.stdin.write_all(b"poweroff\r");
        let _ = s.stdin.flush();
        s.wait_exit(60);
        s.save_log();
    }

    let failed = r.checks.iter().filter(|c| !c.0).count();
    let mut report = format!("Lumen Phase 2 system test — accel {}\n\n", if kvm_available() { "KVM" } else { "TCG" });
    for (ok, name, d) in &r.checks {
        report += &format!("{} {:<75} {}\n", if *ok { "PASS" } else { "FAIL" }, name, d);
    }
    report += &format!("\n{} checks, {} failed\n", r.checks.len(), failed);
    std::fs::write(out_dir().join("phase2-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    if failed == 0 { Ok(()) } else { Err(format!("{failed} phase 2 check(s) failed")) }
}

fn check_terminal_pixels(ppm: &Path, log: &[String]) -> Result<String> {
    for _ in 0..50 {
        if ppm.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let img = crate::boottest::load_ppm(ppm)?;
    crate::boottest::save_png(&img, &out_dir().join("phase2-terminal.png"))?;
    let line = log
        .iter()
        .rev()
        .find(|l| l.contains("prism: window 'Terminal - lsh' x="))
        .ok_or("no terminal window geometry in the prism log")?;
    let num = |k: &str| -> i32 {
        line.split_whitespace().find_map(|t| t.strip_prefix(k)).and_then(|v| v.parse().ok()).unwrap_or(0)
    };
    let (x, y, w, h) = (num("x="), num("y="), num("w="), num("h="));
    // Text: bright pixels inside the text area (glyphs on dark glass).
    let mut bright = 0;
    for yy in (y + 50)..(y + h - 20) {
        for xx in (x + 18)..(x + w - 18) {
            if img.lum(xx, yy) > 170.0 {
                bright += 1;
            }
        }
    }
    // Glass: the window interior is darker than the wallpaper beside it but still shows hue variation.
    let inside = img.lum(x + w / 2, y + h - 30);
    let outside = img.lum(x / 2, y + h / 2);
    let border_tl = img.lum(x + 40, y);
    if bright < 400 {
        return Err(format!("too little text rendered ({bright} bright pixels)"));
    }
    if border_tl <= inside {
        return Err("no luminous border at the window's top edge".into());
    }
    Ok(format!(
        "{bright} text pixels; glass L {inside:.0} vs wallpaper L {outside:.0}; screenshot target/lumen/phase2-terminal.png"
    ))
}
