//! Procedural, original monoline icons (24-unit grid scaled to the target box).
//! Drawn with the glass primitives into an ARGB surface; no third-party artwork.

use lumen_glass::{Rect, Rgba};

use crate::controls::Glyph;

/// Draw `g` centred in `r` (square-ish) with colour `c`, into an ARGB buffer.
pub fn draw(buf: &mut [u32], bw: i32, bh: i32, g: Glyph, r: Rect, c: Rgba) {
    let s = r.w.min(r.h);
    let (ox, oy) = (r.x + (r.w - s) / 2, r.y + (r.h - s) / 2);
    let u = |v: i32| v * s / 24;
    let rr = |x: i32, y: i32, w: i32, h: i32| Rect::new(ox + u(x), oy + u(y), u(w).max(1), u(h).max(1));
    let fill = |buf: &mut [u32], rect: Rect, radius: f32| lumen_glass::fill_shape_argb(buf, bw, bh, rect, radius, c);
    let hole = |buf: &mut [u32], rect: Rect, radius: f32, under: Rgba| {
        lumen_glass::fill_shape_argb(buf, bw, bh, rect, radius, under)
    };
    let full = |rect: Rect| rect.w.min(rect.h) as f32 / 2.0;
    let line = |buf: &mut [u32], x: i32, y: i32, w: i32, h: i32| fill(buf, rr(x, y, w, h), 1.0);
    // Holes are punched with a translucent colour matching the tile so glyphs read as outlines.
    let bg = Rgba::rgb(0, 0, 0).with_alpha(0);
    match g {
        Glyph::Moon => {
            let a = rr(4, 4, 16, 16);
            fill(buf, a, full(a));
            let b = rr(10, 1, 15, 15);
            erase(buf, bw, bh, b, full(b));
        }
        Glyph::Sun => {
            let a = rr(8, 8, 8, 8);
            fill(buf, a, full(a));
            for (x, y, w, h) in [
                (11, 1, 2, 5),
                (11, 18, 2, 5),
                (1, 11, 5, 2),
                (18, 11, 5, 2),
                (4, 4, 3, 3),
                (17, 4, 3, 3),
                (4, 17, 3, 3),
                (17, 17, 3, 3),
            ] {
                line(buf, x, y, w, h);
            }
        }
        Glyph::Wifi => {
            for (k, d) in [(0, 22), (1, 15), (2, 8)] {
                let a = rr(12 - d / 2, 14 - d / 2 + 2, d, d);
                if k < 2 {
                    ring(buf, bw, bh, a, u(2).max(1), c);
                } else {
                    fill(buf, a, full(a));
                }
            }
            erase(buf, bw, bh, rr(0, 14, 24, 11), 0.0);
            let dot = rr(10, 16, 4, 4);
            fill(buf, dot, full(dot));
        }
        Glyph::Bluetooth => {
            line(buf, 11, 2, 2, 20);
            for k in 0..6 {
                line(buf, 13 + k, 3 + k, 2, 2);
                line(buf, 13 + k, 20 - k, 2, 2);
                line(buf, 7 + k, 7 + k, 2, 2);
                line(buf, 7 + k, 16 - k, 2, 2);
            }
        }
        Glyph::Share => {
            let a = rr(3, 3, 18, 18);
            ring(buf, bw, bh, a, u(2).max(1), c);
            line(buf, 11, 7, 2, 10);
            for k in 0..4 {
                line(buf, 11 - k, 7 + k, 2, 2);
                line(buf, 11 + k, 7 + k, 2, 2);
            }
        }
        Glyph::Layout => {
            fill(buf, rr(2, 4, 9, 16), u(2) as f32);
            fill(buf, rr(13, 4, 9, 7), u(2) as f32);
            fill(buf, rr(13, 13, 9, 7), u(2) as f32);
        }
        Glyph::Music => {
            line(buf, 15, 3, 2, 14);
            line(buf, 15, 3, 6, 2);
            let a = rr(8, 14, 9, 7);
            fill(buf, a, full(a));
        }
        Glyph::Stage => {
            fill(buf, rr(8, 4, 14, 14), u(2) as f32);
            line(buf, 2, 6, 3, 3);
            line(buf, 2, 11, 3, 3);
            line(buf, 2, 16, 3, 3);
        }
        Glyph::Mirror => {
            ring(buf, bw, bh, rr(2, 5, 13, 10), u(2).max(1), c);
            fill(buf, rr(9, 9, 13, 10), u(2) as f32);
        }
        Glyph::Power => {
            let a = rr(3, 4, 18, 18);
            ring(buf, bw, bh, a, u(2).max(1), c);
            erase(buf, bw, bh, rr(9, 1, 6, 9), 0.0);
            line(buf, 11, 1, 2, 11);
        }
        Glyph::Timer => {
            let a = rr(3, 4, 18, 18);
            ring(buf, bw, bh, a, u(2).max(1), c);
            line(buf, 11, 8, 2, 6);
            line(buf, 11, 13, 5, 2);
            line(buf, 9, 1, 6, 2);
        }
        Glyph::Calculator => {
            ring(buf, bw, bh, rr(4, 2, 16, 20), u(2).max(1), c);
            line(buf, 7, 5, 10, 4);
            for y in [12, 16] {
                for x in [7, 11, 15] {
                    line(buf, x, y, 2, 2);
                }
            }
        }
        Glyph::Screenshot => {
            for (x, y, w, h) in [
                (2, 2, 7, 2),
                (2, 2, 2, 7),
                (15, 2, 7, 2),
                (20, 2, 2, 7),
                (2, 20, 7, 2),
                (2, 15, 2, 7),
                (15, 20, 7, 2),
                (20, 15, 2, 7),
            ] {
                line(buf, x, y, w, h);
            }
            let a = rr(8, 8, 8, 8);
            fill(buf, a, full(a));
        }
        Glyph::Speaker => {
            fill(buf, rr(3, 9, 5, 6), 1.0);
            for k in 0..6 {
                line(buf, 8, 9 - k, 1 + k, 6 + 2 * k);
            }
            let a = rr(14, 6, 8, 12);
            ring(buf, bw, bh, a, u(2).max(1), c);
            erase(buf, bw, bh, rr(10, 4, 8, 16), 0.0);
        }
        Glyph::Battery => {
            ring(buf, bw, bh, rr(2, 7, 18, 10), u(2).max(1), c);
            line(buf, 20, 10, 2, 4);
            fill(buf, rr(4, 9, 11, 6), 1.0);
        }
        Glyph::Keyboard => {
            ring(buf, bw, bh, rr(2, 6, 20, 13), u(2).max(1), c);
            for y in [9, 12] {
                for x in [5, 9, 13, 17] {
                    line(buf, x, y, 2, 2);
                }
            }
            line(buf, 7, 15, 10, 2);
        }
        Glyph::Lock => {
            ring(buf, bw, bh, rr(7, 3, 10, 12), u(2).max(1), c);
            fill(buf, rr(5, 10, 14, 11), u(2) as f32);
        }
        Glyph::Note => {
            ring(buf, bw, bh, rr(4, 2, 16, 20), u(2).max(1), c);
            for y in [7, 11, 15] {
                line(buf, 7, y, 10, 2);
            }
        }
        Glyph::Folder => {
            fill(buf, rr(2, 5, 9, 4), u(1) as f32);
            fill(buf, rr(2, 7, 20, 13), u(2) as f32);
        }
        Glyph::Terminal => {
            ring(buf, bw, bh, rr(2, 3, 20, 18), u(2).max(1), c);
            for k in 0..3 {
                line(buf, 6 + k, 8 + k, 2, 2);
                line(buf, 6 + k, 12 - k, 2, 2);
            }
            line(buf, 11, 14, 6, 2);
        }
        Glyph::Text => {
            line(buf, 4, 4, 16, 3);
            line(buf, 10, 4, 4, 17);
        }
        Glyph::Gear => {
            let a = rr(5, 5, 14, 14);
            fill(buf, a, full(a));
            for (x, y) in [(10, 1), (10, 19), (1, 10), (19, 10)] {
                line(buf, x, y, 4, 4);
            }
            let h = rr(9, 9, 6, 6);
            hole(buf, h, full(h), bg);
            erase(buf, bw, bh, h, full(h));
        }
        Glyph::Gauge => {
            for (k, h) in [(0, 6), (1, 10), (2, 14), (3, 18)] {
                line(buf, 3 + k * 5, 21 - h, 3, h);
            }
        }
        Glyph::Plus => {
            line(buf, 11, 4, 2, 16);
            line(buf, 4, 11, 16, 2);
        }
        Glyph::Eye => {
            let a = rr(2, 6, 20, 12);
            ring(buf, bw, bh, a, u(2).max(1), c);
            let p = rr(9, 9, 6, 6);
            fill(buf, p, full(p));
        }
    }
}

/// Clear pixels inside a shape (make transparent).
fn erase(buf: &mut [u32], bw: i32, bh: i32, r: Rect, radius: f32) {
    let sp = lumen_glass::Spans::new(&lumen_glass::Shape::new(r, radius));
    let Some(clip) = r.intersect(&Rect::new(0, 0, bw, bh)) else { return };
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let cov = sp.cov(x, y);
            if cov > 0 {
                let i = (y * bw + x) as usize;
                let a = buf[i] >> 24;
                let na = a * (256 - cov as u32) / 256;
                buf[i] = (na << 24) | (buf[i] & 0xFF_FFFF);
            }
        }
    }
}

/// A ring (circle outline) of thickness `t`.
fn ring(buf: &mut [u32], bw: i32, bh: i32, r: Rect, t: i32, c: Rgba) {
    let rad = |r: Rect| r.w.min(r.h) as f32 / 2.0;
    let rad_o = if r.w == r.h { rad(r) } else { (r.w.min(r.h) / 4) as f32 };
    lumen_glass::fill_shape_argb(buf, bw, bh, r, rad_o, c);
    let inner = r.inflate(-t);
    let rad_i = if r.w == r.h { rad(inner) } else { (rad_o - t as f32).max(1.0) };
    erase(buf, bw, bh, inner, rad_i);
}
