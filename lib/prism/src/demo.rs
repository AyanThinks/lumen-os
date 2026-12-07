//! Built-in demo windows (drawn as ARGB content, exactly like a client would).

use alloc::vec;
use alloc::vec::Vec;

use lumen_glass::tokens::*;
use lumen_glass::{Canvas, FontWeight, GlassStyle, RasterHeight, Rect, Rgba};

use crate::{Content, Desktop, Pixels, Source, content_rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    About,
    Notes,
    GlassLab,
}

pub fn title(k: Kind) -> &'static str {
    match k {
        Kind::About => "About Lumen",
        Kind::Notes => "Notes",
        Kind::GlassLab => "Glass Lab",
    }
}

#[allow(clippy::too_many_arguments)]
fn text(buf: &mut [u32], w: i32, h: i32, x: i32, y: i32, s: &str, col: Rgba, bold: bool, big: bool) {
    let weight = if bold { FontWeight::Bold } else { FontWeight::Regular };
    let size = if big { RasterHeight::Size20 } else { RasterHeight::Size16 };
    lumen_glass::text_argb(buf, w, h, x, y, s, col, weight, size);
}

pub fn render(k: Kind, w: i32, h: i32) -> Vec<u32> {
    render_themed(k, w, h, true)
}

/// Demo content for the dark or light theme.
pub fn render_themed(k: Kind, w: i32, h: i32, dark: bool) -> Vec<u32> {
    let (w, h) = (w.max(1), h.max(1));
    let (pri, sec) =
        if dark { (TEXT_DARK_PRIMARY, TEXT_DARK_SECONDARY) } else { (TEXT_LIGHT_PRIMARY, TEXT_LIGHT_SECONDARY) };
    let mut b = vec![0u32; (w * h) as usize];
    match k {
        Kind::About => {
            // Logo mark (2×2 accent squircles) then text.
            let s = 22;
            for (i, acc) in [0usize, 1, 2, 4].iter().enumerate() {
                let r = Rect::new(20 + (i as i32 % 2) * (s + 5), 16 + (i as i32 / 2) * (s + 5), s, s);
                lumen_glass::fill_shape_argb(&mut b, w, h, r, 7.0, ACCENTS[*acc].color);
            }
            text(&mut b, w, h, 88, 18, "Lumen", pri, true, true);
            text(&mut b, w, h, 88, 44, "Phase 3 - Prism compositor", sec, false, false);
            let lines = [
                "Kernel     capability microkernel (Rust)",
                "Desktop    Prism, CPU Liquid Glass renderer",
                "Glass      blur tiers light/medium/heavy",
                "Storage    Strata (copy-on-write, snapshots)",
                "",
                "Win+Arrows snap   Win+G performance HUD",
                "Alt+Tab focus     drag title bars to move",
            ];
            for (i, l) in lines.iter().enumerate() {
                text(&mut b, w, h, 20, 84 + i as i32 * 21, l, sec, false, false);
            }
        }
        Kind::Notes => {
            text(&mut b, w, h, 14, 10, "Ideas for the shell", pri, true, false);
            let lines = [
                "- Start menu: two-pane Controls Gallery",
                "- Control Center tile grid + edit mode",
                "- Snap layouts flyout (Win+Z)",
                "- Alt+Tab switcher with live previews",
                "- Notification center",
            ];
            for (i, l) in lines.iter().enumerate() {
                text(&mut b, w, h, 14, 38 + i as i32 * 21, l, sec, false, false);
            }
        }
        Kind::GlassLab => {
            // Opaque striped pattern with three glass chips (light/medium/heavy) on top.
            let mut c = Canvas::new(w, h);
            let stripes = [ACCENTS[0].color, ACCENTS[4].color, ACCENTS[2].color, ACCENTS[6].color, ACCENTS[1].color];
            for y in 0..h {
                for x in 0..w {
                    let k = (((x + y) / 18) as usize) % stripes.len();
                    let s = stripes[k];
                    c.px[(y * w + x) as usize] = s.packed();
                }
            }
            let cw = (w - 4 * 14) / 3;
            for (i, (tier, name)) in
                [(TIER_LIGHT, "light"), (TIER_MEDIUM, "medium"), (TIER_HEAVY, "heavy")].iter().enumerate()
            {
                let r = Rect::new(14 + i as i32 * (cw + 14), 24, cw, h - 48);
                let st = GlassStyle {
                    tier: *tier,
                    radius: RADIUS_LG,
                    dark: true,
                    focused: true,
                    solid: false,
                    tint_boost: 0,
                };
                lumen_glass::glass(&mut c, r, &st);
                let tw = lumen_glass::text_width(name, RasterHeight::Size16);
                lumen_glass::text(
                    &mut c,
                    r.x + (r.w - tw) / 2,
                    r.y + r.h / 2 - 8,
                    name,
                    TEXT_DARK_PRIMARY,
                    FontWeight::Bold,
                    RasterHeight::Size16,
                );
            }
            for (o, p) in b.iter_mut().zip(c.px.iter()) {
                *o = 0xFF00_0000 | p;
            }
            // Round the content's bottom corners to sit inside the window radius.
            let _ = Rgba::rgb(0, 0, 0);
        }
    }
    b
}

/// A static terminal-like surface (used by the host tools and tests in place of the real client).
pub fn terminal_content(w: i32, h: i32) -> Content {
    let mut b = vec![0u32; (w.max(1) * h.max(1)) as usize];
    let accent = ACCENTS[0].color;
    let lines = [
        ("lumen$ ", "ls /"),
        ("", "etc/  home/  boot/  README.txt"),
        ("lumen$ ", "snap create before"),
        ("", "snapshot before: create ok"),
        ("lumen$ ", "ps"),
        ("", "  PID  NAME   STATE    MEM KiB"),
        ("", "    1  init   running     1336"),
        ("", "    7  fsd    running     2140"),
        ("", "   11  prism  running    14200"),
        ("lumen$ ", ""),
    ];
    for (i, (p, t)) in lines.iter().enumerate() {
        let y = 10 + i as i32 * 19;
        let x = lumen_glass::text_argb(&mut b, w, h, 10, y, p, accent, FontWeight::Bold, RasterHeight::Size16);
        let col = if p.is_empty() { TEXT_DARK_SECONDARY } else { TEXT_DARK_PRIMARY };
        lumen_glass::text_argb(&mut b, w, h, x, y, t, col, FontWeight::Regular, RasterHeight::Size16);
    }
    Content { w, h, pixels: Pixels::Owned(b) }
}

/// The Phase 3 demo scene, laid out proportionally to the screen size.
pub fn scene(w: i32, h: i32) -> Desktop {
    let mut d = Desktop::new(w, h);
    let sx = |v: i32| v * w / 1280;
    let sy = |v: i32| v * h / 800;
    d.add_demo(Kind::Notes, Rect::new(sx(120), sy(40), sx(420), sy(220)));
    d.add_demo(Kind::GlassLab, Rect::new(sx(820), sy(40), sx(400), sy(300)));
    d.add_demo(Kind::About, Rect::new(sx(800), sy(370), sx(420), sy(280)));
    let tr = Rect::new(sx(60), sy(170), sx(720), sy(480));
    let cr = content_rect(tr);
    d.add_window("Terminal - lsh", tr, Source::Client { client: 0, surface: 0 }, terminal_content(cr.w, cr.h));
    d
}
