//! Automated Phase 1 boot test.
//!
//! 1. Boots the staged ESP in QEMU (headless, serial on a pipe, QEMU monitor on a unix socket).
//! 2. Asserts the serial log contains every line of `tests/boot/expected.txt`, in order.
//! 3. Counts thread A/B alternations in the log (independent check of preemption).
//! 4. When the kernel reports it is waiting, takes a `screendump` and checks pixels:
//!    squircle corner geometry, border gradient direction, glass translucency, progress pill.
//! 5. Releases the kernel (one byte on serial) and requires QEMU exit status 33.
//!
//! Writes `target/lumen/boot-serial.log`, `boot-screen.png`, and `boot-test-report.txt`.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::image::{Artifacts, stage_esp};
use crate::{Result, out_dir, qemu_base, root};

struct Check {
    ok: bool,
    name: String,
    detail: String,
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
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

pub fn run(a: &Artifacts) -> Result {
    let out = out_dir();
    let esp = stage_esp(a, "esp-splash", "test splash-only")?;
    let sock = out.join("qemu-monitor.sock");
    let ppm = out.join("boot-screen.ppm");
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_file(&ppm);
    let timeout =
        Duration::from_secs(std::env::var("LUMEN_TEST_TIMEOUT").ok().and_then(|v| v.parse().ok()).unwrap_or(180));

    let mut cmd = qemu_base(&esp, None)?;
    cmd.args(["-display", "none", "-serial", "stdio"])
        .arg("-monitor")
        .arg(format!("unix:{},server,nowait", sock.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let kvm = crate::kvm_available();
    eprintln!("xtask: boot test starting (accel: {})", if kvm { "KVM" } else { "TCG software emulation" });
    let start = Instant::now();
    let mut child = cmd.spawn().map_err(|e| format!("cannot start QEMU: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<(Duration, String)>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
            if tx.send((start.elapsed(), strip_ansi(&line))).is_err() {
                break;
            }
        }
    });

    let mut log: Vec<(Duration, String)> = Vec::new();
    let mut screenshot_taken = false;
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(st);
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            break None;
        }
        while let Ok((t, line)) = rx.recv_timeout(Duration::from_millis(50)) {
            eprintln!("  | {line}");
            let waiting = line.contains("kernel: waiting for host");
            log.push((t, line));
            if waiting && !screenshot_taken {
                screenshot_taken = true;
                match screendump(&sock, &ppm) {
                    Ok(()) => eprintln!("xtask: screenshot saved"),
                    Err(e) => eprintln!("xtask: screendump failed: {e}"),
                }
                let _ = stdin.write_all(b"x");
                let _ = stdin.flush();
            }
        }
    };
    while let Ok((t, line)) = rx.recv_timeout(Duration::from_millis(200)) {
        log.push((t, line));
    }
    let mut stderr = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut stderr);
    }
    let serial: String = log.iter().map(|(_, l)| format!("{l}\n")).collect();
    std::fs::write(out.join("boot-serial.log"), &serial).map_err(|e| e.to_string())?;

    let mut checks = Vec::new();
    let code = status.and_then(|s| s.code());
    checks.push(Check {
        ok: code == Some(33),
        name: "QEMU exit status 33 (kernel reported success via isa-debug-exit)".into(),
        detail: match status {
            None => format!("timed out after {timeout:?}"),
            Some(s) => format!(
                "{s}{}",
                if stderr.trim().is_empty() { String::new() } else { format!("; qemu stderr: {}", stderr.trim()) }
            ),
        },
    });
    checks.extend(check_serial(&log, kvm)?);
    if screenshot_taken && ppm.exists() {
        checks.extend(check_pixels(&ppm, &serial)?);
    } else {
        checks.push(Check { ok: false, name: "screenshot captured".into(), detail: "no screendump".into() });
    }

    checks.push(tamper_test(a, "kernel.elf", "kernel SHA-256 mismatch")?);
    checks.push(tamper_test(a, "initfs", "initfs SHA-256 mismatch")?);
    checks.push(tamper_test(a, "manifest", "slot manifest rejected")?);

    let mut report = format!(
        "Lumen Phase 1 boot test (splash-only boot) — {} — accel {}\n\n",
        std::env::var("GITHUB_SHA").unwrap_or_else(|_| "local".into()),
        if kvm { "KVM" } else { "TCG" }
    );
    for c in &checks {
        report += &format!("{} {:<70} {}\n", if c.ok { "PASS" } else { "FAIL" }, c.name, c.detail);
    }
    let failed = checks.iter().filter(|c| !c.ok).count();
    report += &format!("\n{} checks, {} failed\n", checks.len(), failed);
    std::fs::write(out.join("boot-test-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    println!("artifacts: {}/{{boot-serial.log,boot-screen.png,boot-test-report.txt}}", out.display());
    if failed == 0 { Ok(()) } else { Err(format!("{failed} boot test check(s) failed")) }
}

/// Boot-chain negative test: flip one bit of `file`; the loader must refuse to boot.
fn tamper_test(a: &Artifacts, file: &str, expect: &str) -> Result<Check> {
    let bad = stage_esp(a, &format!("esp-tampered-{}", file.replace('.', "-")), "test")?;
    let path = bad.join("lumen/slot-a").join(file);
    let mut k = std::fs::read(&path).map_err(|e| e.to_string())?;
    let mid = k.len() / 2;
    k[mid] ^= 0x01;
    std::fs::write(&path, &k).map_err(|e| e.to_string())?;

    eprintln!("xtask: tamper test: booting with one flipped bit in {file} (expect refusal)");
    let mut cmd = qemu_base(&bad, None)?;
    cmd.args(["-display", "none", "-serial", "stdio"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("cannot start QEMU: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
            if tx.send(strip_ansi(&line)).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(120);
    let (mut refused, mut kernel_ran) = (false, false);
    while Instant::now() < deadline && !refused {
        if let Ok(l) = rx.recv_timeout(Duration::from_millis(200)) {
            eprintln!("  | {l}");
            refused |= l.contains(expect) && l.contains("refusing to boot");
            kernel_ran |= l.starts_with("kernel:");
        }
    }
    // Give a kernel that (wrongly) started a moment to show itself, then stop QEMU.
    std::thread::sleep(Duration::from_millis(1500));
    while let Ok(l) = rx.try_recv() {
        kernel_ran |= l.starts_with("kernel:");
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(Check {
        ok: refused && !kernel_ran,
        name: format!("security: loader refuses {file} with one flipped bit"),
        detail: format!("refused={refused}, kernel executed={kernel_ran}"),
    })
}

fn screendump(sock: &std::path::Path, ppm: &std::path::Path) -> Result {
    let mut s = None;
    for _ in 0..50 {
        if let Ok(c) = UnixStream::connect(sock) {
            s = Some(c);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut s = s.ok_or("cannot connect to QEMU monitor")?;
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
    writeln!(s, "screendump {}", ppm.display()).map_err(|e| e.to_string())?;
    read_prompt(&mut s)?;
    Ok(())
}

/// Ordered substring expectations + log-derived checks.
fn check_serial(log: &[(Duration, String)], kvm: bool) -> Result<Vec<Check>> {
    let path = root().join("tests/boot/expected.txt");
    let spec = std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let wanted: Vec<&str> = spec.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    let mut idx = 0;
    let mut missing = None;
    for w in &wanted {
        match log[idx..].iter().position(|(_, l)| l.contains(w)) {
            Some(p) => idx += p + 1,
            None => {
                missing = Some(*w);
                break;
            }
        }
    }
    let mut out = vec![Check {
        ok: missing.is_none(),
        name: format!("serial log contains all {} expected lines in order", wanted.len()),
        detail: missing.map_or("ok".into(), |m| format!("missing (in order): {m:?}")),
    }];

    let mut last = None;
    let mut alternations = 0;
    let mut rounds = [0, 0];
    for (_, l) in log {
        let who = if l.contains("sched: thread A round") {
            Some(0)
        } else if l.contains("sched: thread B round") {
            Some(1)
        } else {
            None
        };
        if let Some(w) = who {
            rounds[w] += 1;
            if last != Some(w) {
                alternations += 1;
            }
            last = Some(w);
        }
    }
    out.push(Check {
        ok: alternations >= 10 && rounds == [40, 40],
        name: "preemption visible in log: A/B output interleaved ≥ 10 times".into(),
        detail: format!("{alternations} alternations, rounds A={} B={}", rounds[0], rounds[1]),
    });

    let ms_of = |needle: &str| -> Option<u64> {
        let l = log.iter().find(|(_, l)| l.contains(needle))?;
        let s = l.1.split(needle).nth(1)?;
        s.split_whitespace().next()?.parse().ok()
    };
    let budget = if kvm { 1000 } else { 3000 };
    let handoff_ms = ms_of("loader handoff -> tests done");
    out.push(Check {
        ok: handoff_ms.is_some_and(|m| m <= budget),
        name: format!("kernel time: loader handoff → all tests done ≤ {budget} ms"),
        detail: format!("{handoff_ms:?} ms (TSC-measured inside the guest)"),
    });
    let t_loader = log.iter().find(|(_, l)| l.contains("lumen-boot: starting")).map(|(t, _)| *t);
    let t_done = log.iter().find(|(_, l)| l.contains("kernel: all tests passed")).map(|(t, _)| *t);
    out.push(Check {
        ok: t_done.is_some(),
        name: "wall clock: QEMU start → firmware → loader → tests passed".into(),
        detail: format!(
            "loader started at {:.2}s, tests passed at {:.2}s (host wall clock, includes OVMF)",
            t_loader.map_or(f64::NAN, |t| t.as_secs_f64()),
            t_done.map_or(f64::NAN, |t| t.as_secs_f64())
        ),
    });
    Ok(out)
}

pub struct Image {
    pub w: usize,
    pub h: usize,
    px: Vec<u8>,
}

impl Image {
    fn rgb(&self, x: i32, y: i32) -> (f64, f64, f64) {
        let i = (y as usize * self.w + x as usize) * 3;
        (self.px[i] as f64, self.px[i + 1] as f64, self.px[i + 2] as f64)
    }
    pub fn lum(&self, x: i32, y: i32) -> f64 {
        let (r, g, b) = self.rgb(x, y);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
}

pub fn load_ppm(path: &std::path::Path) -> Result<Image> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    // P6\n<w> <h>\n<max>\n<binary>
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 {
        while data[i].is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while !data[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&data[s..i]).to_string());
    }
    i += 1;
    if fields[0] != "P6" {
        return Err("screendump is not a binary PPM".into());
    }
    let w: usize = fields[1].parse().map_err(|_| "ppm width")?;
    let h: usize = fields[2].parse().map_err(|_| "ppm height")?;
    Ok(Image { w, h, px: data[i..i + w * h * 3].to_vec() })
}

pub fn save_png(img: &Image, path: &std::path::Path) -> Result {
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(&img.px).map_err(|e| e.to_string())
}

fn field<T: std::str::FromStr>(line: &str, key: &str) -> Option<T> {
    line.split_whitespace().find_map(|t| t.strip_prefix(key)).and_then(|v| v.parse().ok())
}

/// Weighted centroid of `lum - baseline` over `samples`, in sample units.
fn centroid(samples: &[f64], baseline: f64) -> Option<f64> {
    let peak = samples.iter().cloned().fold(f64::MIN, f64::max);
    if peak - baseline < 10.0 {
        return None;
    }
    let thr = baseline + 0.2 * (peak - baseline);
    let (mut sw, mut swx) = (0.0, 0.0);
    // Only the contiguous bump around the peak.
    let pk = samples.iter().position(|&v| v == peak)?;
    let mut lo = pk;
    while lo > 0 && samples[lo - 1] > thr {
        lo -= 1;
    }
    let mut hi = pk;
    while hi + 1 < samples.len() && samples[hi + 1] > thr {
        hi += 1;
    }
    for (k, v) in samples.iter().enumerate().take(hi + 1).skip(lo) {
        let wgt = v - baseline;
        sw += wgt;
        swx += wgt * k as f64;
    }
    Some(swx / sw)
}

fn check_pixels(ppm: &std::path::Path, serial: &str) -> Result<Vec<Check>> {
    let img = load_ppm(ppm)?;
    save_png(&img, &out_dir().join("boot-screen.png"))?;
    let line = serial.lines().find(|l| l.starts_with("splash: card")).ok_or("no splash geometry line in serial log")?;
    let (x0, y0, w, h): (i32, i32, i32, i32) = (
        field(line, "x=").unwrap(),
        field(line, "y=").unwrap(),
        field(line, "w=").unwrap(),
        field(line, "h=").unwrap(),
    );
    // Expected geometry comes from the design tokens, *not* from what the kernel reports.
    let tokens_path = root().join("design/tokens/tokens.json");
    let t: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&tokens_path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("tokens.json: {e}"))?;
    let tok = |p: &str| t.pointer(p).and_then(serde_json::Value::as_f64).ok_or(format!("token {p} missing"));
    let r = tok("/radius/panel")?;
    let smoothing = tok("/radius/smoothing")?;
    let border = tok("/border/width_px/focused")?;
    // Squircle definition (docs/01 §2.1): extent a = r(1+s); n such that the 45° inset equals r(1−1/√2).
    let a = (r * (1.0 + smoothing)).min(w as f64 / 2.0).min(h as f64 / 2.0);
    let n = -1.0 / (1.0 - r * (1.0 - std::f64::consts::FRAC_1_SQRT_2) / a).log2();
    let mut out = Vec::new();
    let reported: (Option<f64>, Option<f64>) = (field(line, "extent="), field(line, "exponent="));
    out.push(Check {
        ok: reported.0.is_some_and(|v| (v - a).abs() < 0.01) && reported.1.is_some_and(|v| (v - n).abs() < 0.01),
        name: "tokens: kernel squircle parameters match design/tokens/tokens.json".into(),
        detail: format!("tokens r={r} s={smoothing} → a={a:.2} n={n:.3}; kernel reported {reported:?}"),
    });

    // (1) 45° inset of the outer edge → equivalent radius. Border band centre along the diagonal is
    // inset + (BORDER/2)/√2 per axis; pixel k samples at k + 0.5.
    let diag: Vec<f64> = (0..24).map(|k| img.lum(x0 + k, y0 + k)).collect();
    let base = img.lum(x0 + 22, y0 + 22).max(img.lum(x0 - 3, y0 - 3));
    let r_eq = centroid(&diag, base).map(|c| {
        let inset = c + 0.5 - (border / 2.0) / std::f64::consts::SQRT_2;
        inset / (1.0 - std::f64::consts::FRAC_1_SQRT_2)
    });
    out.push(Check {
        ok: r_eq.is_some_and(|v| (v - r).abs() <= 1.0),
        name: format!("visual: card corner equivalent radius = {r} ± 1 px (45° inset)"),
        detail: r_eq.map_or("border not found".into(), |v| format!("measured {v:.2} px")),
    });

    // (2) Edge profile u ∈ [12, 44]: measured vertical inset vs squircle model and vs plain circle r.
    let sq = |u: f64| if u >= a { 0.0 } else { a - a * (1.0 - ((a - u) / a).powf(n)).powf(1.0 / n) };
    let circ = |u: f64| if u >= r { 0.0 } else { r - (r * r - (r - u) * (r - u)).sqrt() };
    let (mut e_sq, mut e_c, mut cnt) = (0.0, 0.0, 0.0);
    let mut worst: f64 = 0.0;
    for u in (12..=44).step_by(2) {
        let col: Vec<f64> = (-3..14).map(|v| img.lum(x0 + u, y0 + v)).collect();
        let base = col[0].max(img.lum(x0 + u, y0 + 12));
        if let Some(c) = centroid(&col, base) {
            let v = c - 3.0 + 0.5 - border / 2.0; // row offset of the outer edge
            let uc = u as f64 + 0.5;
            e_sq += (v - sq(uc)).powi(2);
            e_c += (v - circ(uc)).powi(2);
            worst = worst.max((v - sq(uc)).abs());
            cnt += 1.0;
        }
    }
    let (rms_sq, rms_c) = ((e_sq / cnt).sqrt(), (e_c / cnt).sqrt());
    out.push(Check {
        ok: cnt >= 15.0 && rms_sq <= 0.35 && rms_sq < rms_c,
        name: "visual: corner profile is a continuous squircle (fits better than a circular arc)".into(),
        detail: format!(
            "RMS vs squircle {rms_sq:.2} px (worst {worst:.2}), vs circle r={r} {rms_c:.2} px, {cnt} columns"
        ),
    });

    // (3) Border gradient: top-left brighter than bottom-right.
    let prominence = |x: i32, ys: std::ops::Range<i32>, inside: i32| {
        let peak = ys.map(|y| img.lum(x, y)).fold(f64::MIN, f64::max);
        peak - img.lum(x, inside)
    };
    let tl = prominence(x0 + 60, y0..y0 + 3, y0 + 8);
    let br = prominence(x0 + w - 60, y0 + h - 3..y0 + h, y0 + h - 9);
    out.push(Check {
        ok: tl > 0.0 && tl > 2.0 * br.max(0.0),
        name: "visual: luminous border brighter top-left than bottom-right (135° gradient)".into(),
        detail: format!("top-left border +{tl:.1} L, bottom-right +{br:.1} L"),
    });

    // (4) Glass translucency: the blurred backdrop's colour variation shows through the tint.
    let mut vals = Vec::new();
    for y in (y0 + 132..y0 + 165).step_by(3) {
        for x in (x0 + 20..x0 + w - 20).step_by(4) {
            let (rr, _, bb) = img.rgb(x, y);
            vals.push(bb - rr);
        }
    }
    let mean = vals.iter().sum::<f64>() / vals.len() as f64;
    let sd = (vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / vals.len() as f64).sqrt();
    let inside = img.lum(x0 + w / 2, y0 + 150);
    let outside = img.lum(x0 + w / 2, y0 - 120);
    out.push(Check {
        ok: sd > 2.0 && inside < outside + 40.0,
        name: "visual: glass is translucent (backdrop hue varies under tint) and tinted".into(),
        detail: format!("hue σ(b−r) = {sd:.1}, interior L {inside:.0} vs wallpaper L {outside:.0}"),
    });

    // (5) Progress pill fully filled with the accent at the end of boot.
    let (pr, pg, pb) = img.rgb(x0 + w / 2 + 90, y0 + 175);
    out.push(Check {
        ok: pb > 180.0 && pb > pr + 80.0 && pg > pr,
        name: "visual: boot progress pill complete (accent blue at 95%)".into(),
        detail: format!("rgb({pr:.0},{pg:.0},{pb:.0})"),
    });
    out.push(Check {
        ok: img.w >= 800 && img.h >= 600,
        name: "visual: framebuffer resolution".into(),
        detail: format!("{}x{}", img.w, img.h),
    });
    Ok(out)
}
