//! Boot splash: a CPU-rendered Liquid Glass card over a generated wallpaper.
//!
//! This is a faithful, small-scale version of the Phase 3 GPU glass pipeline
//! (docs/01 §1), run once at boot:
//!   wallpaper → layered shadow → backdrop downsample (÷8) → 3× box blur (≈ Gaussian)
//!   → saturation 1.8 → dark tint α .60 → grain → inner glow → inner stroke
//!   → 135° gradient border (focused ×1.35) → logo + progress pill.
//! Values come from design/tokens/tokens.json ("heavy" tier, "panel" radius, dark mode).
//!
//! Corner geometry ("continuous squircle"): a corner with radius `r` and smoothing `s`
//! is a superellipse |x/a|^n + |y/a|^n = 1 with extent a = r(1+s), and exponent n chosen
//! so that its 45° inset equals a circular corner's, r(1 − 1/√2). The boot test in
//! `xtask` measures exactly that inset on a screenshot.

use alloc::vec;
use alloc::vec::Vec;

use lumen_abi::{Framebuffer, PixelFormat};

use crate::arch::paging::phys_to_virt;
use crate::kprintln;
use crate::sync::IrqLock;

// ── tokens: generated from design/tokens/tokens.json by build.rs ─────────────
mod tokens {
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}
use tokens::*;

pub const CARD_W: i32 = 400;
pub const CARD_H: i32 = 240;

type Rgb = (i32, i32, i32);

struct Fb {
    base: *mut u8,
    w: i32,
    h: i32,
    stride: i32,
    bgr: bool,
}

// SAFETY: the framebuffer is only touched under the SPLASH lock.
unsafe impl Send for Fb {}

impl Fb {
    fn put(&self, x: i32, y: i32, c: Rgb) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let (r, g, b) = (c.0.clamp(0, 255) as u32, c.1.clamp(0, 255) as u32, c.2.clamp(0, 255) as u32);
        let px = if self.bgr { (r << 16) | (g << 8) | b } else { (b << 16) | (g << 8) | r };
        // SAFETY: (x, y) bounds-checked against the mode the firmware reported.
        unsafe { (self.base as *mut u32).add((y * self.stride + x) as usize).write_volatile(px) };
    }
}

/// Superellipse rounded rectangle in pixel space.
#[derive(Clone, Copy)]
struct Shape {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    a: f32,
    n: f32,
}

impl Shape {
    fn new(x: f32, y: f32, w: f32, h: f32, r: f32) -> Self {
        let a = (r * (1.0 + SMOOTHING)).min(w / 2.0).min(h / 2.0);
        // Solve a(1 − 2^(−1/n)) = r(1 − 1/√2) for n.
        let target = r * (1.0 - core::f32::consts::FRAC_1_SQRT_2);
        let n = -1.0 / libm::log2f(1.0 - target / a);
        Self { x, y, w, h, a, n }
    }
    fn inset(&self, d: f32) -> Self {
        Self {
            x: self.x + d,
            y: self.y + d,
            w: self.w - 2.0 * d,
            h: self.h - 2.0 * d,
            a: (self.a - d).max(0.5),
            n: self.n,
        }
    }
    /// Horizontal extent [l, r) of the shape at scanline height `sy` (float), if any.
    fn span(&self, sy: f32) -> Option<(f32, f32)> {
        if sy < self.y || sy >= self.y + self.h {
            return None;
        }
        let t = if sy < self.y + self.a {
            (self.y + self.a - sy) / self.a
        } else if sy > self.y + self.h - self.a {
            (sy - (self.y + self.h - self.a)) / self.a
        } else {
            0.0
        };
        let inset =
            if t <= 0.0 { 0.0 } else { self.a - self.a * libm::powf(1.0 - libm::powf(t, self.n), 1.0 / self.n) };
        Some((self.x + inset, self.x + self.w - inset))
    }
}

/// Precomputed coverage spans: 4 subsamples per pixel row, fixed-point 1/256 px.
struct Spans {
    y0: i32,
    rows: Vec<[(i32, i32); 4]>,
}

impl Spans {
    fn new(s: &Shape) -> Self {
        let y0 = libm::floorf(s.y) as i32;
        let y1 = libm::ceilf(s.y + s.h) as i32;
        let rows = (y0..y1)
            .map(|py| {
                core::array::from_fn(|k| {
                    let sy = py as f32 + (k as f32 + 0.5) / 4.0;
                    s.span(sy).map_or((0, 0), |(l, r)| ((l * 256.0) as i32, (r * 256.0) as i32))
                })
            })
            .collect();
        Self { y0, rows }
    }
    /// Coverage of pixel (px, py) in 0..=256.
    fn cov(&self, px: i32, py: i32) -> i32 {
        let Some(row) = usize::try_from(py - self.y0).ok().and_then(|i| self.rows.get(i)) else { return 0 };
        let (pl, pr) = (px * 256, px * 256 + 256);
        row.iter().map(|&(l, r)| (pr.min(r) - pl.max(l)).max(0)).sum::<i32>() / 4
    }
}

fn mix(a: Rgb, b: Rgb, t256: i32) -> Rgb {
    (a.0 + (b.0 - a.0) * t256 / 256, a.1 + (b.1 - a.1) * t256 / 256, a.2 + (b.2 - a.2) * t256 / 256)
}

/// Procedural wallpaper: deep indigo gradient with soft colour fields (integer math only).
fn wallpaper(x: i32, y: i32, w: i32, h: i32) -> Rgb {
    let t = ((x + y) * 256 / (w + h)).clamp(0, 256);
    let mut c = mix((0x0B, 0x10, 0x26), (0x1E, 0x0E, 0x30), t);
    let blobs = [
        (w * 30 / 100, h * 38 / 100, w * 34 / 100, (0x0A, 0x60, 0xE0), 200),
        (w * 72 / 100, h * 66 / 100, w * 36 / 100, (0x7A, 0x3C, 0xE8), 190),
        (w * 64 / 100, h * 20 / 100, w * 20 / 100, (0xE8, 0x48, 0x90), 170),
        (w * 16 / 100, h * 86 / 100, w * 24 / 100, (0x10, 0xB0, 0xA8), 130),
    ];
    for (cx, cy, r, col, k) in blobs {
        let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
        let (d2, r2) = (dx * dx + dy * dy, (r as i64) * (r as i64));
        if d2 < r2 {
            let f = ((r2 - d2) * 256 / r2) as i32; // 0..256, smooth in d²
            let f = f * f / 256 * k / 256;
            c = (c.0 + col.0 * f / 256, c.1 + col.1 * f / 256, c.2 + col.2 * f / 256);
        }
    }
    (c.0.min(255), c.1.min(255), c.2.min(255))
}

/// Cheap per-pixel hash for grain.
fn noise(x: i32, y: i32) -> i32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    (h >> 24) as i32 - 128
}

fn box_blur(buf: &mut [Rgb], w: usize, h: usize, radius: usize) {
    let mut tmp = vec![(0, 0, 0); buf.len()];
    let win = (2 * radius + 1) as i32;
    for pass in 0..2 {
        let (src, dst): (&[Rgb], &mut [Rgb]) = if pass == 0 { (&*buf, &mut tmp) } else { (&tmp, &mut *buf) };
        let (outer, inner, step_o, step_i) = if pass == 0 { (h, w, w, 1) } else { (w, h, 1, w) };
        for o in 0..outer {
            let at = |i: isize| src[o * step_o + (i.clamp(0, inner as isize - 1) as usize) * step_i];
            let mut acc = (0, 0, 0);
            for i in -(radius as isize)..=(radius as isize) {
                let p = at(i);
                acc = (acc.0 + p.0, acc.1 + p.1, acc.2 + p.2);
            }
            for i in 0..inner {
                dst[o * step_o + i * step_i] = (acc.0 / win, acc.1 / win, acc.2 / win);
                let (add, sub) = (at(i as isize + radius as isize + 1), at(i as isize - radius as isize));
                acc = (acc.0 + add.0 - sub.0, acc.1 + add.1 - sub.1, acc.2 + add.2 - sub.2);
            }
        }
    }
}

/// Approximate distance (px) from point to a rounded box (circular corners) — for shadows.
fn rbox_dist(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = libm::fabsf(px - cx) - (hw - r);
    let qy = libm::fabsf(py - cy) - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    libm::sqrtf(ox * ox + oy * oy) + qx.max(qy).min(0.0) - r
}

struct Splash {
    fb: Fb,
    pill: Shape,
    pill_spans: Spans,
    /// Glass pixels under the pill, so progress can be redrawn without re-rendering the card.
    pill_base: Vec<Rgb>,
    pill_box: (i32, i32, i32, i32),
}

static SPLASH: IrqLock<Option<Splash>> = IrqLock::new(None);

pub struct CardGeometry {
    pub x: i32,
    pub y: i32,
    pub extent: f32,
    pub exponent: f32,
}

pub fn draw(fbinfo: &Framebuffer) -> Option<CardGeometry> {
    if fbinfo.format == PixelFormat::None || fbinfo.phys_base == 0 {
        kprintln!("splash: no linear framebuffer, skipping");
        return None;
    }
    let fb = Fb {
        base: phys_to_virt(fbinfo.phys_base),
        w: fbinfo.width as i32,
        h: fbinfo.height as i32,
        stride: fbinfo.stride as i32,
        bgr: fbinfo.format == PixelFormat::Bgrx,
    };
    let (sw, sh) = (fb.w, fb.h);
    let (cx, cy) = ((sw - CARD_W) / 2, (sh - CARD_H) / 2);
    let card = Shape::new(cx as f32, cy as f32, CARD_W as f32, CARD_H as f32, RADIUS_PANEL);

    // 1. Wallpaper.
    for y in 0..sh {
        for x in 0..sw {
            fb.put(x, y, wallpaper(x, y, sw, sh));
        }
    }

    // 2. Layered shadow (level 3, dark ×1.6), only where the card does not cover.
    let outer = Spans::new(&card);
    let m = 100;
    let (hw, hh) = (CARD_W as f32 / 2.0, CARD_H as f32 / 2.0);
    for y in (cy - m).max(0)..(cy + CARD_H + m).min(sh) {
        for x in (cx - m).max(0)..(cx + CARD_W + m).min(sw) {
            let cov = outer.cov(x, y);
            if cov >= 256 {
                continue;
            }
            let mut a = 0.0f32;
            for [oy, blur, spread, alpha] in SHADOW_PANEL {
                let d = rbox_dist(
                    x as f32 + 0.5,
                    y as f32 + 0.5 - oy,
                    cx as f32 + hw,
                    cy as f32 + hh,
                    hw + spread,
                    hh + spread,
                    RADIUS_PANEL,
                );
                let k = (1.0 - d / blur).clamp(0.0, 1.0);
                a += alpha * SHADOW_DARK_MUL * k * k;
            }
            let a = ((a.min(0.9) * 256.0) as i32) * (256 - cov) / 256;
            let base = wallpaper(x, y, sw, sh);
            fb.put(x, y, mix(base, (0, 0, 0), a));
        }
    }

    // 3. Backdrop: downsample ÷8 (4×4 supersampled), blur, saturate, tint.
    let d = HEAVY_DOWNSAMPLE;
    let sigma_ds = HEAVY_SIGMA_PX / d; // 6 px in downsampled space
    let margin = 3 * sigma_ds;
    let (bx0, by0) = (cx / d - margin, cy / d - margin);
    let (bw, bh) = ((CARD_W / d + 2 * margin + 2) as usize, (CARD_H / d + 2 * margin + 2) as usize);
    let mut back = vec![(0, 0, 0); bw * bh];
    for j in 0..bh {
        for i in 0..bw {
            let mut acc = (0, 0, 0);
            for sy in 0..4 {
                for sx in 0..4 {
                    let (x, y) = ((bx0 + i as i32) * d + sx * 2 + 1, (by0 + j as i32) * d + sy * 2 + 1);
                    let c = wallpaper(x.clamp(0, sw - 1), y.clamp(0, sh - 1), sw, sh);
                    acc = (acc.0 + c.0, acc.1 + c.1, acc.2 + c.2);
                }
            }
            back[j * bw + i] = (acc.0 / 16, acc.1 / 16, acc.2 / 16);
        }
    }
    // Three box passes of width w approximate a Gaussian: σ² = 3·(w² − 1)/12.
    let radius = ((libm::sqrtf((4 * sigma_ds * sigma_ds + 1) as f32) - 1.0) / 2.0 + 0.5) as usize;
    for _ in 0..3 {
        box_blur(&mut back, bw, bh, radius);
    }
    let sample = |x: i32, y: i32| -> Rgb {
        // Bilinear upsample, 8.8 fixed point, pixel centres aligned.
        let fx = ((x * 256 + 128) / d - 128) - bx0 * 256;
        let fy = ((y * 256 + 128) / d - 128) - by0 * 256;
        let (ix, iy) = ((fx >> 8).clamp(0, bw as i32 - 2) as usize, (fy >> 8).clamp(0, bh as i32 - 2) as usize);
        let (tx, ty) = (fx & 255, fy & 255);
        let p = |i: usize, j: usize| back[j * bw + i];
        mix(mix(p(ix, iy), p(ix + 1, iy), tx), mix(p(ix, iy + 1), p(ix + 1, iy + 1), tx), ty)
    };

    // 4. Compose glass + border layers.
    let border_in = Spans::new(&card.inset(BORDER_FOCUSED_PX));
    let stroke_in = Spans::new(&card.inset(BORDER_FOCUSED_PX + 0.5));
    let glow_in = Spans::new(&card.inset(BORDER_FOCUSED_PX + 2.0));
    let border_alpha = |t: f32| -> f32 {
        let [s, mid, e] = BORDER_DARK;
        FOCUSED_BOOST * if t < 0.5 { s + (mid - s) * t * 2.0 } else { mid + (e - mid) * (t - 0.5) * 2.0 }
    };
    let glass_at = |x: i32, y: i32| -> Rgb {
        let mut c = sample(x, y);
        let l = (77 * c.0 + 150 * c.1 + 29 * c.2) / 256;
        c = (
            l + (c.0 - l) * HEAVY_SATURATION_256 / 256,
            l + (c.1 - l) * HEAVY_SATURATION_256 / 256,
            l + (c.2 - l) * HEAVY_SATURATION_256 / 256,
        );
        c = mix((c.0.clamp(0, 255), c.1.clamp(0, 255), c.2.clamp(0, 255)), TINT_DARK, TINT_DARK_ALPHA_256);
        let n = noise(x, y) * NOISE_ALPHA_256 / 128;
        (c.0 + n, c.1 + n, c.2 + n)
    };
    for y in cy - 1..cy + CARD_H + 1 {
        for x in cx - 1..cx + CARD_W + 1 {
            let c_out = outer.cov(x, y);
            if c_out == 0 {
                continue;
            }
            let c_b = border_in.cov(x, y);
            let c_s = stroke_in.cov(x, y);
            let c_g = glow_in.cov(x, y);
            let mut c = glass_at(x, y);
            // inner glow band (white) then inner stroke (black), then border on top
            c = mix(c, (255, 255, 255), (c_s - c_g) * INNER_GLOW_ALPHA / 256);
            c = mix(c, (0, 0, 0), (c_b - c_s) * INNER_STROKE_ALPHA / 256);
            let t = ((x - cx) + (y - cy)) as f32 / (CARD_W + CARD_H) as f32;
            let ba = (border_alpha(t.clamp(0.0, 1.0)) * 256.0) as i32;
            c = mix(c, (255, 255, 255), (c_out - c_b) * ba / 256);
            // edge anti-aliasing against what is underneath (wallpaper; shadow is ~0 at the edge)
            if c_out < 256 {
                c = mix(wallpaper(x, y, sw, sh), c, c_out);
            }
            fb.put(x, y, c);
        }
    }

    // 5. Logo mark: 2×2 accent squircles.
    let (lx, ly, ls, gap) = (cx + CARD_W / 2 - 33, cy + 58, 30, 6);
    for (k, col) in ACCENTS.iter().enumerate() {
        let (ox, oy) = (lx + (k as i32 % 2) * (ls + gap), ly + (k as i32 / 2) * (ls + gap));
        let sq = Spans::new(&Shape::new(ox as f32, oy as f32, ls as f32, ls as f32, 9.0));
        for y in oy..oy + ls {
            for x in ox..ox + ls {
                let cov = sq.cov(x, y);
                if cov > 0 {
                    let top = mix(*col, (255, 255, 255), 70); // soft two-stop gradient
                    let shade = mix(top, *col, (y - oy) * 256 / ls);
                    let under = if outer.cov(x, y) >= 256 { glass_at(x, y) } else { wallpaper(x, y, sw, sh) };
                    fb.put(x, y, mix(under, shade, cov));
                }
            }
        }
    }

    // 6. Progress pill (track now, fill via `progress`).
    let pill = Shape::new((cx + CARD_W / 2 - 100) as f32, (cy + 172) as f32, 200.0, 6.0, 3.0);
    let pill_spans = Spans::new(&pill);
    let pill_box = (pill.x as i32, pill.y as i32, 200, 6);
    let mut pill_base = Vec::with_capacity(200 * 6);
    for y in pill_box.1..pill_box.1 + pill_box.3 {
        for x in pill_box.0..pill_box.0 + pill_box.2 {
            let g = glass_at(x, y);
            pill_base.push(mix(g, (255, 255, 255), pill_spans.cov(x, y) * 38 / 256)); // track α .15
        }
    }
    let geometry = CardGeometry { x: cx, y: cy, extent: card.a, exponent: card.n };
    *SPLASH.lock() = Some(Splash { fb, pill, pill_spans, pill_base, pill_box });
    progress(0, 1);
    Some(geometry)
}

/// Redraw the progress pill fill to `done / total`.
pub fn progress(done: u32, total: u32) {
    let g = SPLASH.lock();
    let Some(s) = g.as_ref() else { return };
    let (x0, y0, w, h) = s.pill_box;
    let fill_to = s.pill.x + s.pill.w * done.min(total) as f32 / total.max(1) as f32;
    let accent = ACCENTS[0];
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let base = s.pill_base[((y - y0) * w + (x - x0)) as usize];
            let cov = s.pill_spans.cov(x, y);
            let fill = ((fill_to - x as f32).clamp(0.0, 1.0) * 256.0) as i32 * cov / 256;
            s.fb.put(x, y, mix(base, accent, fill));
        }
    }
}
