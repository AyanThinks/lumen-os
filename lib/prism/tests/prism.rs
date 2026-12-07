//! Prism core tests: window management geometry, damage correctness, springs, golden images.

use lumen_glass::Rect;
use lumen_glass::tokens::*;
use lumen_prism::demo::{Kind, scene};
use lumen_prism::{Desktop, Event, Placement, TASKBAR_GAP, TASKBAR_H};
use lumen_proto::input::{Key, MOD_ALT, MOD_SUPER, key};

fn us() -> u64 {
    0
}

fn quiet(w: i32, h: i32) -> Desktop {
    let mut d = scene(w, h);
    d.animations = false;
    d.render(&us);
    d
}

fn super_key(code: u16) -> Key {
    Key { code, pressed: true, ch: 0, mods: MOD_SUPER }
}

fn top(d: &Desktop) -> u32 {
    d.windows.last().unwrap().id
}

#[test]
fn snap_geometry_respects_work_area() {
    let mut d = quiet(1280, 800);
    let wa = d.work_area();
    assert_eq!(wa.h, 800 - TASKBAR_H - 2 * TASKBAR_GAP);
    let id = top(&d);
    let original = d.window(id).unwrap().rect;
    d.key(super_key(key::LEFT));
    let l = d.window(id).unwrap().rect;
    assert_eq!(d.window(id).unwrap().placement, Placement::Left);
    assert!(l.x >= 0 && l.right() <= wa.w / 2 && l.bottom() <= wa.bottom(), "{l:?}");
    assert!(l.w > wa.w / 2 - 30 && l.h > wa.h - 30);
    d.key(super_key(key::RIGHT));
    let r = d.window(id).unwrap().rect;
    assert!(r.x >= wa.w / 2 && r.right() <= wa.w && r.w == l.w);
    d.key(super_key(key::UP));
    let m = d.window(id).unwrap().rect;
    assert_eq!(d.window(id).unwrap().placement, Placement::Maximized);
    assert!(m.w > wa.w - 30 && m.bottom() <= wa.bottom());
    d.key(super_key(key::DOWN));
    assert_eq!(d.window(id).unwrap().rect, original, "restore returns to the floating rect");
    d.key(super_key(key::DOWN));
    assert!(d.window(id).unwrap().minimized, "Win+Down on a floating window minimizes");
    let evs = d.take_events();
    assert!(evs.iter().any(|e| matches!(e, Event::Resize { .. })), "content resize events emitted");
}

#[test]
fn focus_raise_cycle_and_taskbar() {
    let mut d = quiet(1280, 800);
    let ids: Vec<u32> = d.windows.iter().map(|w| w.id).collect();
    assert_eq!(d.focused(), Some(*ids.last().unwrap()));
    d.raise(ids[0]);
    assert_eq!(top(&d), ids[0]);
    assert_eq!(d.focused(), Some(ids[0]));
    d.key(Key { code: key::TAB, pressed: true, ch: 0, mods: MOD_ALT });
    assert_ne!(d.focused(), Some(ids[0]), "Alt+Tab moves focus");
    // Minimize via Win+D and restore via taskbar click.
    d.key(super_key(0x20));
    assert!(d.windows.iter().all(|w| w.minimized));
    assert_eq!(d.focused(), None);
    d.render(&us);
    // Taskbar icon for ids[1] is the third icon slot (start button first).
    let (cx, cy) = d.cursor();
    let tb_y = 800 - TASKBAR_GAP - TASKBAR_H + 26;
    let width = 12 + 48 * 5 + 16 + lumen_glass::text_width("00:00", lumen_glass::RasterHeight::Size16) + 24;
    let tb_x = (1280 - width) / 2 + 12 + 48 * 2 + 20;
    d.pointer(tb_x - cx, tb_y - cy, 0);
    d.pointer(0, 0, 1);
    d.pointer(0, 0, 0);
    assert!(!d.window(ids[1]).unwrap().minimized, "taskbar click restores");
    assert_eq!(d.focused(), Some(ids[1]));
}

#[test]
fn title_drag_moves_and_controls_work() {
    let mut d = quiet(1280, 800);
    let id = top(&d);
    let r = d.window(id).unwrap().rect;
    let (cx, cy) = d.cursor();
    d.pointer(r.x + 300 - cx, r.y + 15 - cy, 0);
    d.pointer(0, 0, 1);
    d.pointer(40, 25, 1);
    d.pointer(10, 5, 1);
    d.pointer(0, 0, 0);
    let n = d.window(id).unwrap().rect;
    assert_eq!((n.x, n.y), (r.x + 50, r.y + 30));
    // Close control on a demo window removes it.
    let about = d.windows.iter().find(|w| w.title == "About Lumen").unwrap().id;
    d.raise(about);
    let ar = d.window(about).unwrap().rect;
    let (cx, cy) = d.cursor();
    d.pointer(ar.x + 22 - cx, ar.y + 19 - cy, 0);
    d.pointer(0, 0, 1);
    d.pointer(0, 0, 0);
    assert!(d.window(about).is_none(), "close control removed the demo window");
    // Maximize control.
    let (cx, cy) = d.cursor();
    let r = d.window(id).unwrap().rect;
    d.raise(id);
    d.pointer(r.x + 62 - cx, r.y + 19 - cy, 0);
    d.pointer(0, 0, 1);
    d.pointer(0, 0, 0);
    assert_eq!(d.window(id).unwrap().placement, Placement::Maximized);
}

/// Incremental rendering must produce exactly the pixels of a full re-render.
#[test]
fn damage_rendering_equals_full_render() {
    let mut d = quiet(800, 500);
    let ids: Vec<u32> = d.windows.iter().map(|w| w.id).collect();
    let (i0, i2, i3) = (ids[0], ids[2], ids[3]);
    type Step = Box<dyn Fn(&mut Desktop)>;
    let steps: Vec<Step> = vec![
        Box::new(|d: &mut Desktop| d.pointer(37, -21, 0)),
        Box::new(move |d: &mut Desktop| d.raise(i0)),
        Box::new(move |d: &mut Desktop| d.damage_content(i3, Rect::new(5, 5, 200, 40))),
        Box::new(|d: &mut Desktop| d.key(super_key(key::LEFT))),
        Box::new(move |d: &mut Desktop| d.minimize(i2)),
        Box::new(|d: &mut Desktop| {
            d.key(super_key(0x22)); // HUD on (its numbers differ per frame, so turn it off again)
            assert!(d.hud());
            d.render(&us);
            d.set_hud(false);
        }),
        Box::new(move |d: &mut Desktop| d.restore(i2)),
        Box::new(|d: &mut Desktop| d.pointer(-120, 80, 0)),
    ];
    for (i, step) in steps.iter().enumerate() {
        step(&mut d);
        d.render(&us);
        let incremental = d.screen().px.clone();
        d.damage_all();
        d.render(&us);
        let full = d.screen().px.clone();
        let diff = incremental.iter().zip(&full).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 0, "step {i}: {diff} pixels differ between incremental and full render");
    }
}

#[test]
fn cursor_motion_never_rebuilds_glass() {
    let mut d = quiet(1280, 800);
    let before = d.stats.caches_rebuilt;
    for i in 0..50 {
        d.pointer(if i % 2 == 0 { 9 } else { -9 }, 4, 0);
        d.render(&us);
    }
    assert_eq!(d.stats.caches_rebuilt, before);
    assert!(d.stats.last_pixels < 3000, "cursor frame touched {} px", d.stats.last_pixels);
}

#[test]
fn springs_settle_and_keep_velocity() {
    for (name, s) in [
        ("default", SPRING_DEFAULT),
        ("snappy", SPRING_SNAPPY),
        ("gentle", SPRING_GENTLE),
        ("bouncy", SPRING_BOUNCY),
        ("genie", SPRING_GENIE),
    ] {
        let (mut x, mut v) = (0.0f32, 0.0f32);
        let mut t = 0;
        while !lumen_glass::Spring::settled(x, v, 1.0) {
            s.step(&mut x, &mut v, 1.0, 0.001);
            t += 1;
            assert!(t < 1500, "{name} did not settle in 1.5 s");
        }
        assert!(t < 900, "{name} settled in {t} ms");
    }
    // Interruption: retargeting mid-flight keeps the current velocity (no jump).
    let s = SPRING_DEFAULT;
    let (mut x, mut v) = (0.0f32, 0.0f32);
    for _ in 0..60 {
        s.step(&mut x, &mut v, 1.0, 0.001);
    }
    let (x0, v0) = (x, v);
    s.step(&mut x, &mut v, -1.0, 0.0005);
    assert!((x - x0).abs() < 0.01 && v > 0.0 && (v - v0).abs() < v0, "retarget kept motion: x {x0}->{x}, v {v0}->{v}");
}

#[test]
fn animations_end_with_real_glass() {
    let mut d = scene(800, 500);
    d.render(&us);
    let id = top(&d);
    d.key(super_key(key::RIGHT));
    let mut now = 16;
    let mut frames = 0;
    while d.tick(now) {
        d.render(&us);
        now += 16;
        frames += 1;
        assert!(frames < 200);
    }
    d.render(&us);
    assert!(frames > 5, "snap animated over {frames} frames");
    let evs = d.take_events();
    assert!(
        evs.iter().any(|e| matches!(e, Event::Placed { window, placement: Placement::Right, .. } if *window == id))
    );
    // After settling, incremental == full.
    let inc = d.screen().px.clone();
    d.damage_all();
    d.render(&us);
    assert_eq!(inc, d.screen().px);
}

fn psnr(a: &[u32], b: &[u32]) -> f64 {
    let mut se = 0f64;
    for (x, y) in a.iter().zip(b) {
        for s in [16, 8, 0] {
            let d = ((x >> s) & 255) as f64 - ((y >> s) & 255) as f64;
            se += d * d;
        }
    }
    let mse = se / (a.len() * 3) as f64;
    if mse == 0.0 { 99.0 } else { 10.0 * (255.0f64 * 255.0 / mse).log10() }
}

fn golden(name: &str, d: &Desktop) {
    let path = format!("{}/../../design/golden/{name}.png", env!("CARGO_MANIFEST_DIR"));
    let px = &d.screen().px;
    if std::env::var("PRISM_UPDATE_GOLDEN").is_ok() {
        let f = std::fs::File::create(&path).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), d.w as u32, d.h as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        e.write_header().unwrap().write_image_data(&data).unwrap();
        return;
    }
    let dec = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&path).unwrap_or_else(|_| panic!("missing golden {path}; run with PRISM_UPDATE_GOLDEN=1")),
    ));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    r.next_frame(&mut buf).unwrap();
    let g: Vec<u32> = buf.chunks_exact(3).map(|c| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect();
    let p = psnr(px, &g);
    assert!(p >= 40.0, "{name}: PSNR {p:.1} dB vs golden");
}

#[test]
fn golden_images() {
    let mut d = quiet(640, 400);
    golden("prism-desktop", &d);
    let about = d.windows.iter().find(|w| w.title == "About Lumen").unwrap().id;
    d.raise(about);
    d.render(&us);
    golden("prism-focus-about", &d);
    let notes = d.windows.iter().find(|w| w.title == "Notes").unwrap().id;
    d.minimize(notes);
    d.render(&us);
    golden("prism-minimized-notes", &d);
    let _ = Kind::About;
}
