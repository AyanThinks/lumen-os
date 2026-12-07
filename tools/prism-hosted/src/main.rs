//! Prism on the host: the same compositor core as the OS, rendering to PNG files.
//!
//! ```text
//! prism-hosted demo  OUT.png [W H]     the Phase 3 demo desktop
//! prism-hosted anim  OUT_DIR           snap + minimize/restore animation frames
//! prism-hosted bench [OUT.txt]         frame-time benchmark at 1280×800 and 2560×1440
//! ```

use std::time::Instant;

use lumen_glass::{Canvas, Rect, Rgba};
use lumen_prism::Desktop;
use lumen_prism::demo::scene;
use lumen_proto::input::{Key, MOD_SUPER, key};

fn save(c: &Canvas, path: &str) {
    let f = std::fs::File::create(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), c.w as u32, c.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().unwrap();
    let data: Vec<u8> = c.px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    wr.write_image_data(&data).unwrap();
}

fn clock() -> impl Fn() -> u64 {
    let t0 = Instant::now();
    move || t0.elapsed().as_micros() as u64
}

fn settle(d: &mut Desktop, mut now: u64, us: &dyn Fn() -> u64, frames: &mut Vec<Canvas>) -> u64 {
    for _ in 0..400 {
        now += 16;
        let anim = d.tick(now);
        d.render(us);
        frames.push(Canvas::from_pixels(d.w, d.h, d.screen().px.clone()));
        if !anim {
            break;
        }
    }
    now
}

fn bench_size(w: i32, h: i32, out: &mut String) {
    let us = clock();
    let mut d = scene(w, h);
    d.animations = false;
    let t = Instant::now();
    d.render(&us);
    let cold = t.elapsed();
    let avg = |d: &mut Desktop, n: u32, f: &mut dyn FnMut(&mut Desktop, u32)| {
        let mut total = 0u128;
        let mut worst = 0u128;
        for i in 0..n {
            f(d, i);
            let t = Instant::now();
            d.render(&us);
            let e = t.elapsed().as_micros();
            total += e;
            worst = worst.max(e);
        }
        (total as f64 / n as f64 / 1000.0, worst as f64 / 1000.0)
    };
    let cursor = avg(&mut d, 200, &mut |d, i| d.pointer(if i % 2 == 0 { 7 } else { -7 }, 3, 0));
    let term = d.windows.last().unwrap().id;
    let text = avg(&mut d, 100, &mut |d, _| d.damage_content(term, Rect::new(10, 160, 300, 19)));
    // Drag the top window by its title bar (snapshot mode while the button is held).
    let tr = d.window(term).unwrap().rect;
    let (cx, cy) = d.cursor();
    d.pointer(tr.x + 200 - cx, tr.y + 15 - cy, 0);
    d.render(&us);
    d.pointer(0, 0, 1);
    d.render(&us);
    let drag = avg(&mut d, 60, &mut |d, i| d.pointer(if i < 30 { 4 } else { -4 }, 2, 1));
    let t = Instant::now();
    d.pointer(0, 0, 0); // drop: real glass rebuilt
    d.render(&us);
    let drop = t.elapsed().as_secs_f64() * 1000.0;
    let notes = d.windows[0].id;
    let t = Instant::now();
    d.raise(notes);
    d.render(&us);
    let focus = t.elapsed().as_secs_f64() * 1000.0;
    out.push_str(&format!(
        "{w}x{h}: first frame {:.1} ms | cursor move avg {:.3} ms (worst {:.3}) | terminal line update avg {:.3} ms | drag frame avg {:.2} ms (snapshot) | drop (glass rebuild) {:.1} ms | focus change {:.1} ms\n",
        cold.as_secs_f64() * 1000.0,
        cursor.0,
        cursor.1,
        text.0,
        drag.0,
        drop,
        focus
    ));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("demo") => {
            let out = args.get(1).cloned().unwrap_or("prism-demo.png".into());
            let (w, h) = (
                args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1280),
                args.get(3).and_then(|v| v.parse().ok()).unwrap_or(800),
            );
            let us = clock();
            let mut d = scene(w, h);
            d.pointer(-(w / 2) + w * 55 / 100, -(h / 2) + h * 30 / 100, 0);
            d.render(&us);
            save(d.screen(), &out);
            println!("wrote {out} ({}x{}), {} caches built", w, h, d.stats.caches_rebuilt);
        }
        Some("anim") => {
            let dir = args.get(1).cloned().unwrap_or("prism-anim".into());
            std::fs::create_dir_all(&dir).unwrap();
            let us = clock();
            let mut d = scene(1280, 800);
            d.render(&us);
            let mut frames = Vec::new();
            let mut now = 16;
            d.tick(now);
            d.key(Key { code: key::LEFT, pressed: true, ch: 0, mods: MOD_SUPER });
            now = settle(&mut d, now, &us, &mut frames);
            let about = d.windows.iter().find(|w| w.title == "About Lumen").unwrap().id;
            d.minimize(about);
            now = settle(&mut d, now, &us, &mut frames);
            d.restore(about);
            settle(&mut d, now, &us, &mut frames);
            let step = (frames.len() / 12).max(1);
            for (i, f) in frames.iter().step_by(step).enumerate() {
                save(f, &format!("{dir}/frame-{i:02}.png"));
            }
            println!("wrote {} frames to {dir} ({} simulated)", frames.len().div_ceil(step), frames.len());
        }
        Some("bench") => {
            let mut out = String::new();
            bench_size(1280, 800, &mut out);
            bench_size(2560, 1440, &mut out);
            print!("{out}");
            if let Some(p) = args.get(1) {
                std::fs::write(p, &out).unwrap();
            }
        }
        _ => {
            eprintln!("usage: prism-hosted demo OUT.png [W H] | anim DIR | bench [OUT.txt]");
            std::process::exit(2);
        }
    }
    let _ = Rgba::rgb(0, 0, 0);
}
