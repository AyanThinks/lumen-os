//! Lumen **Liquid Glass** CPU renderer (`no_std + alloc`).
//!
//! The same code draws the kernel boot splash, the Phase 2 terminal and (Phase 3) the Prism
//! compositor's software path. All constants come from `design/tokens/tokens.json` (see
//! [`tokens`]). Pipeline per glass surface, as in docs/01 §1:
//! backdrop sampled from the canvas → downsample ÷N → 3 box passes (≈ Gaussian σ) → saturation
//! → tint → grain → inner glow → inner stroke → 135° luminous gradient border → AA edge.
//!
//! Corner geometry: a radius `r` with smoothing `s` is the superellipse |x/a|^n + |y/a|^n = 1 with
//! `a = r(1+s)` and `n` chosen so its 45° inset equals a circle of radius `r` (docs/01 §2.1).
#![no_std]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// Opacity 0..=256.
    pub a: i32,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 256 }
    }
    pub const fn with_alpha(self, a: i32) -> Rgba {
        Rgba { a, ..self }
    }
    pub const fn packed(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Tier {
    pub sigma_px: i32,
    pub downsample: i32,
    pub saturation_256: i32,
    pub noise_256: i32,
}

#[derive(Clone, Copy, Debug)]
pub struct Accent {
    pub name: &'static str,
    pub color: Rgba,
    /// Glyph colour on an accent fill (white, or near-black for light accents).
    pub on: Rgba,
}

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl Spring {
    /// Advance a damped spring toward `target` by `dt` seconds (semi-implicit Euler, sub-stepped).
    pub fn step(&self, x: &mut f32, v: &mut f32, target: f32, dt: f32) {
        let steps = libm::ceilf(dt / 0.002).max(1.0) as u32;
        let h = dt / steps as f32;
        for _ in 0..steps {
            let a = (-self.stiffness * (*x - target) - self.damping * *v) / self.mass;
            *v += a * h;
            *x += *v * h;
        }
    }
    pub fn settled(x: f32, v: f32, target: f32) -> bool {
        libm::fabsf(x - target) < 0.01 && libm::fabsf(v) < 0.05
    }
}

/// Design tokens, generated at build time.
pub mod tokens {
    use super::{Accent, Rgba, Spring, Tier};
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}

use tokens::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let (x0, y0) = (self.x.max(o.x), self.y.max(o.y));
        let (x1, y1) = (self.right().min(o.right()), self.bottom().min(o.bottom()));
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.w <= 0 || self.h <= 0 {
            return *o;
        }
        if o.w <= 0 || o.h <= 0 {
            return *self;
        }
        let (x0, y0) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x0, y0, self.right().max(o.right()) - x0, self.bottom().max(o.bottom()) - y0)
    }
    pub fn inflate(&self, d: i32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2 * d, self.h + 2 * d)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// An 0x00RRGGBB pixel buffer. All drawing is limited to `clip` (damage-limited composition).
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    pub px: Vec<u32>,
    pub clip: Rect,
}

#[inline]
fn unpack(p: u32) -> (i32, i32, i32) {
    (((p >> 16) & 255) as i32, ((p >> 8) & 255) as i32, (p & 255) as i32)
}
#[inline]
fn pack(c: (i32, i32, i32)) -> u32 {
    ((c.0.clamp(0, 255) as u32) << 16) | ((c.1.clamp(0, 255) as u32) << 8) | c.2.clamp(0, 255) as u32
}
#[inline]
fn mix(a: (i32, i32, i32), b: (i32, i32, i32), t: i32) -> (i32, i32, i32) {
    (a.0 + (b.0 - a.0) * t / 256, a.1 + (b.1 - a.1) * t / 256, a.2 + (b.2 - a.2) * t / 256)
}
#[inline]
fn rgb_of(c: Rgba) -> (i32, i32, i32) {
    (c.r as i32, c.g as i32, c.b as i32)
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Canvas {
        Canvas { w, h, px: vec![0; (w * h) as usize], clip: Rect::new(0, 0, w, h) }
    }
    pub fn from_pixels(w: i32, h: i32, px: Vec<u32>) -> Canvas {
        Canvas { w, h, px, clip: Rect::new(0, 0, w, h) }
    }
    /// The drawable area: bounds ∩ clip.
    pub fn area(&self) -> Rect {
        self.clip.intersect(&self.bounds()).unwrap_or_default()
    }
    pub fn set_clip(&mut self, r: Rect) {
        self.clip = r;
    }
    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }
    #[inline]
    pub fn get(&self, x: i32, y: i32) -> u32 {
        self.px[(y.clamp(0, self.h - 1) * self.w + x.clamp(0, self.w - 1)) as usize]
    }
    #[inline]
    pub fn put(&mut self, x: i32, y: i32, p: u32) {
        if x >= 0 && y >= 0 && x < self.w && y < self.h {
            self.px[(y * self.w + x) as usize] = p;
        }
    }
    /// Blend `c` (with its alpha × `cov`/256) over the pixel.
    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Rgba, cov: i32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || cov <= 0 {
            return;
        }
        let i = (y * self.w + x) as usize;
        let a = c.a * cov / 256;
        self.px[i] = pack(mix(unpack(self.px[i]), rgb_of(c), a));
    }
    pub fn fill_rect(&mut self, r: Rect, c: Rgba) {
        if let Some(r) = r.intersect(&self.area()) {
            for y in r.y..r.bottom() {
                for x in r.x..r.right() {
                    self.blend(x, y, c, 256);
                }
            }
        }
    }
    /// Copy a region from another canvas of the same size.
    pub fn copy_from(&mut self, src: &Canvas, r: Rect) {
        if let Some(r) = r.intersect(&self.area()) {
            for y in r.y..r.bottom() {
                let o = (y * self.w + r.x) as usize;
                self.px[o..o + r.w as usize].copy_from_slice(&src.px[o..o + r.w as usize]);
            }
        }
    }
    /// Draw an alpha mask (row-major, `mw` wide) at (x, y) in colour `c`.
    pub fn mask(&mut self, x: i32, y: i32, mw: i32, mask: &[u8], c: Rgba) {
        for (i, &m) in mask.iter().enumerate() {
            if m != 0 {
                let (dx, dy) = (i as i32 % mw, i as i32 / mw);
                self.blend(x + dx, y + dy, c, m as i32 * 256 / 255);
            }
        }
    }
}

/// Copy `r` of the canvas to a 32-bpp linear framebuffer (BGRX or RGBX).
///
/// # Safety
/// `fb` must point to at least `stride * canvas.h` writable u32 pixels.
pub unsafe fn present(c: &Canvas, fb: *mut u32, stride: i32, bgr: bool, r: Rect) {
    let Some(r) = r.intersect(&c.bounds()) else { return };
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            let p = c.px[(y * c.w + x) as usize];
            let v = if bgr { p } else { ((p & 0xFF) << 16) | (p & 0xFF00) | ((p >> 16) & 0xFF) };
            // SAFETY: (x, y) is inside the canvas, which the caller guarantees fits the framebuffer.
            unsafe { fb.add((y * stride + x) as usize).write_volatile(v) };
        }
    }
}

// ── geometry ────────────────────────────────────────────────────────────────

/// Continuous squircle rounded rectangle (see crate docs).
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Corner extent a = r(1+s), clamped to half the size.
    pub a: f32,
    /// Superellipse exponent.
    pub n: f32,
}

impl Shape {
    pub fn new(r: Rect, radius: f32) -> Shape {
        Shape::newf(r.x as f32, r.y as f32, r.w as f32, r.h as f32, radius)
    }
    pub fn newf(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Shape {
        let half = (w / 2.0).min(h / 2.0);
        let r = radius.min(half).max(0.0);
        let a = (r * (1.0 + SMOOTHING)).min(half).max(0.0);
        let n = if r <= 0.0 || a <= 0.0 {
            2.0
        } else {
            let target = r * (1.0 - core::f32::consts::FRAC_1_SQRT_2);
            (-1.0 / libm::log2f(1.0 - target / a)).max(2.0)
        };
        Shape { x, y, w, h, a, n }
    }
    pub fn inset(&self, d: f32) -> Shape {
        Shape {
            x: self.x + d,
            y: self.y + d,
            w: self.w - 2.0 * d,
            h: self.h - 2.0 * d,
            a: (self.a - d).max(0.0),
            n: self.n,
        }
    }
    /// Horizontal extent at scanline height `sy`.
    pub fn span(&self, sy: f32) -> Option<(f32, f32)> {
        if sy < self.y || sy >= self.y + self.h || self.w <= 0.0 {
            return None;
        }
        let t = if self.a <= 0.0 {
            0.0
        } else if sy < self.y + self.a {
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

/// Precomputed coverage: 4 subsample rows per pixel row, fixed point 1/256 px.
pub struct Spans {
    y0: i32,
    rows: Vec<[(i32, i32); 4]>,
    /// Per row: fully-covered pixel range (fast path).
    solid: Vec<(i32, i32)>,
}

impl Spans {
    pub fn new(s: &Shape) -> Spans {
        let y0 = libm::floorf(s.y) as i32;
        let y1 = libm::ceilf(s.y + s.h) as i32;
        let mut rows = Vec::with_capacity((y1 - y0).max(0) as usize);
        let mut solid = Vec::with_capacity(rows.capacity());
        for py in y0..y1 {
            let row: [(i32, i32); 4] = core::array::from_fn(|k| {
                let sy = py as f32 + (k as f32 + 0.5) / 4.0;
                s.span(sy).map_or((0, 0), |(l, r)| ((l * 256.0) as i32, (r * 256.0) as i32))
            });
            let l = row.iter().map(|r| r.0).max().unwrap_or(0);
            let r = row.iter().map(|r| r.1).min().unwrap_or(0);
            solid.push(((l + 255) >> 8, r >> 8));
            rows.push(row);
        }
        Spans { y0, rows, solid }
    }
    /// Coverage of pixel (px, py), 0..=256.
    #[inline]
    pub fn cov(&self, px: i32, py: i32) -> i32 {
        let Some(i) = usize::try_from(py - self.y0).ok() else { return 0 };
        let Some(row) = self.rows.get(i) else { return 0 };
        let (sl, sr) = self.solid[i];
        if px >= sl && px < sr {
            return 256;
        }
        let (pl, pr) = (px * 256, px * 256 + 256);
        row.iter().map(|&(l, r)| (pr.min(r) - pl.max(l)).max(0)).sum::<i32>() / 4
    }
}

// ── primitives ──────────────────────────────────────────────────────────────

/// Fill a squircle with a (possibly translucent) colour, anti-aliased.
pub fn fill_shape(c: &mut Canvas, r: Rect, radius: f32, col: Rgba) {
    let sp = Spans::new(&Shape::new(r, radius));
    let Some(clip) = r.inflate(1).intersect(&c.area()) else { return };
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let cov = sp.cov(x, y);
            if cov > 0 {
                c.blend(x, y, col, cov);
            }
        }
    }
}

/// Stroke the inside edge of a squircle with width `w`.
pub fn stroke_shape(c: &mut Canvas, r: Rect, radius: f32, w: f32, col: Rgba) {
    let s = Shape::new(r, radius);
    let (outer, inner) = (Spans::new(&s), Spans::new(&s.inset(w)));
    let Some(clip) = r.inflate(1).intersect(&c.area()) else { return };
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let cov = outer.cov(x, y) - inner.cov(x, y);
            if cov > 0 {
                c.blend(x, y, col, cov);
            }
        }
    }
}

/// Approximate signed distance to a rounded box with circular corners (shadows only).
fn rbox_dist(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = libm::fabsf(px - cx) - (hw - r);
    let qy = libm::fabsf(py - cy) - (hh - r);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    libm::sqrtf(ox * ox + oy * oy) + qx.max(qy).min(0.0) - r
}

/// Layered soft shadow (tokens `shadow.level`), drawn only outside the shape.
pub fn shadow(c: &mut Canvas, r: Rect, radius: f32, level: usize, dark: bool) {
    let layers = SHADOW_LEVELS[level.min(4)];
    if layers.is_empty() {
        return;
    }
    let reach = layers.iter().map(|l| (l[0] + l[1]) as i32).max().unwrap_or(0);
    let outer = Spans::new(&Shape::new(r, radius));
    let mul = if dark { SHADOW_DARK_MUL_256 as f32 / 256.0 } else { 1.0 };
    let (hw, hh) = (r.w as f32 / 2.0, r.h as f32 / 2.0);
    let (cx, cy) = (r.x as f32 + hw, r.y as f32 + hh);
    let rad = radius.min(hw).min(hh);
    let Some(clip) = r.inflate(reach).intersect(&c.area()) else { return };
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let cov = outer.cov(x, y);
            if cov >= 256 {
                continue;
            }
            let mut a = 0.0f32;
            for &[oy, blur, spread, alpha] in layers {
                let d = rbox_dist(x as f32 + 0.5, y as f32 + 0.5 - oy, cx, cy, hw + spread, hh + spread, rad);
                let k = (1.0 - d / blur).clamp(0.0, 1.0);
                a += alpha * mul * k * k;
            }
            let a = ((a.min(0.9) * 256.0) as i32) * (256 - cov) / 256;
            c.blend(x, y, Rgba::rgb(0, 0, 0), a);
        }
    }
}

/// Procedural default wallpaper (deep indigo with soft colour fields). Integer math only.
pub fn wallpaper_pixel(x: i32, y: i32, w: i32, h: i32) -> u32 {
    let t = ((x + y) * 256 / (w + h).max(1)).clamp(0, 256);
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
            let f = ((r2 - d2) * 256 / r2) as i32;
            let f = f * f / 256 * k / 256;
            c = (c.0 + col.0 * f / 256, c.1 + col.1 * f / 256, c.2 + col.2 * f / 256);
        }
    }
    pack(c)
}

pub fn wallpaper(c: &mut Canvas) {
    let (w, h) = (c.w, c.h);
    for y in 0..h {
        for x in 0..w {
            c.px[(y * w + x) as usize] = wallpaper_pixel(x, y, w, h);
        }
    }
}

fn noise(x: i32, y: i32) -> i32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    (h >> 24) as i32 - 128
}

type Px = (i32, i32, i32);

fn box_blur(buf: &mut [Px], w: usize, h: usize, radius: usize) {
    let mut tmp = vec![(0, 0, 0); buf.len()];
    let win = (2 * radius + 1) as i32;
    for pass in 0..2 {
        let (src, dst): (&[Px], &mut [Px]) = if pass == 0 { (&*buf, &mut tmp) } else { (&tmp, &mut *buf) };
        let (outer, inner, so, si) = if pass == 0 { (h, w, w, 1) } else { (w, h, 1, w) };
        for o in 0..outer {
            let at = |i: isize| src[o * so + (i.clamp(0, inner as isize - 1) as usize) * si];
            let mut acc = (0, 0, 0);
            for i in -(radius as isize)..=(radius as isize) {
                let p = at(i);
                acc = (acc.0 + p.0, acc.1 + p.1, acc.2 + p.2);
            }
            for i in 0..inner {
                dst[o * so + i * si] = (acc.0 / win, acc.1 / win, acc.2 / win);
                let (add, sub) = (at(i as isize + radius as isize + 1), at(i as isize - radius as isize));
                acc = (acc.0 + add.0 - sub.0, acc.1 + add.1 - sub.1, acc.2 + add.2 - sub.2);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GlassStyle {
    pub tier: Tier,
    pub radius: f32,
    pub dark: bool,
    pub focused: bool,
    /// Reduce Transparency: solid surface, no blur.
    pub solid: bool,
    /// Extra tint alpha (adaptive contrast), clamped to the token range.
    pub tint_boost: i32,
}

impl GlassStyle {
    pub fn panel(dark: bool) -> GlassStyle {
        GlassStyle { tier: TIER_HEAVY, radius: RADIUS_PANEL, dark, focused: true, solid: false, tint_boost: 0 }
    }
    pub fn window(dark: bool, focused: bool) -> GlassStyle {
        GlassStyle { tier: TIER_MEDIUM, radius: RADIUS_WINDOW, dark, focused, solid: false, tint_boost: 0 }
    }
}

/// A rendered glass backdrop, cacheable while nothing underneath changes (Prism damage tracking).
pub struct Backdrop {
    bx0: i32,
    by0: i32,
    bw: usize,
    bh: usize,
    d: i32,
    data: Vec<(i32, i32, i32)>,
}

impl Backdrop {
    /// Sample, downsample and blur the canvas under `r`.
    pub fn capture(c: &Canvas, r: Rect, tier: Tier) -> Backdrop {
        let d = tier.downsample.max(1);
        let sigma = (tier.sigma_px / d).max(1);
        let margin = 3 * sigma;
        let (bx0, by0) = (r.x.div_euclid(d) - margin, r.y.div_euclid(d) - margin);
        let (bw, bh) = ((r.w / d + 2 * margin + 2) as usize, (r.h / d + 2 * margin + 2) as usize);
        let mut data = vec![(0, 0, 0); bw * bh];
        let step = (d / 4).max(1);
        let n = ((d + step - 1) / step) * ((d + step - 1) / step);
        for j in 0..bh {
            for i in 0..bw {
                let mut acc = (0, 0, 0);
                let mut sy = 0;
                while sy < d {
                    let mut sx = 0;
                    while sx < d {
                        let p = unpack(c.get((bx0 + i as i32) * d + sx, (by0 + j as i32) * d + sy));
                        acc = (acc.0 + p.0, acc.1 + p.1, acc.2 + p.2);
                        sx += step;
                    }
                    sy += step;
                }
                data[j * bw + i] = (acc.0 / n, acc.1 / n, acc.2 / n);
            }
        }
        let radius = ((libm::sqrtf((4 * sigma * sigma + 1) as f32) - 1.0) / 2.0 + 0.5) as usize;
        for _ in 0..3 {
            box_blur(&mut data, bw, bh, radius.max(1));
        }
        Backdrop { bx0, by0, bw, bh, d, data }
    }

    #[inline]
    fn sample(&self, x: i32, y: i32) -> (i32, i32, i32) {
        let fx = ((x * 256 + 128) / self.d - 128) - self.bx0 * 256;
        let fy = ((y * 256 + 128) / self.d - 128) - self.by0 * 256;
        let ix = (fx >> 8).clamp(0, self.bw as i32 - 2) as usize;
        let iy = (fy >> 8).clamp(0, self.bh as i32 - 2) as usize;
        let (tx, ty) = (fx & 255, fy & 255);
        let p = |i: usize, j: usize| self.data[j * self.bw + i];
        mix(mix(p(ix, iy), p(ix + 1, iy), tx), mix(p(ix, iy + 1), p(ix + 1, iy + 1), tx), ty)
    }
}

/// Draw a glass surface at `r` over whatever is on the canvas, optionally reusing a cached backdrop.
pub fn glass_with(c: &mut Canvas, r: Rect, st: &GlassStyle, backdrop: Option<&Backdrop>) {
    let shape = Shape::new(r, st.radius);
    let bw = if st.focused { BORDER_FOCUSED_PX } else { BORDER_PX };
    let outer = Spans::new(&shape);
    let border_in = Spans::new(&shape.inset(bw));
    let stroke_in = Spans::new(&shape.inset(bw + 0.5));
    let glow_in = Spans::new(&shape.inset(bw + 2.0));
    let (tint, range, grad, stroke, glow, solid) = if st.dark {
        (TINT_DARK, TINT_RANGE_DARK, BORDER_DARK, INNER_STROKE_DARK, INNER_GLOW_DARK, SOLID_DARK)
    } else {
        (TINT_LIGHT, TINT_RANGE_LIGHT, BORDER_LIGHT, INNER_STROKE_LIGHT, INNER_GLOW_LIGHT, SOLID_LIGHT)
    };
    let tint_a = (tint.a + st.tint_boost.clamp(0, range)).min(256);
    let boost = if st.focused { FOCUSED_BOOST_256 } else { 256 };
    let owned;
    let bd = match (st.solid, backdrop) {
        (true, _) => None,
        (false, Some(b)) => Some(b),
        (false, None) => {
            owned = Backdrop::capture(c, r, st.tier);
            Some(&owned)
        }
    };
    let Some(clip) = r.inflate(1).intersect(&c.area()) else { return };
    let span = (r.w + r.h).max(1) as f32;
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let c_out = outer.cov(x, y);
            if c_out == 0 {
                continue;
            }
            let mut col = match bd {
                None => rgb_of(solid),
                Some(b) => {
                    let p = b.sample(x, y);
                    let l = (77 * p.0 + 150 * p.1 + 29 * p.2) / 256;
                    let s = st.tier.saturation_256;
                    let p = (
                        (l + (p.0 - l) * s / 256).clamp(0, 255),
                        (l + (p.1 - l) * s / 256).clamp(0, 255),
                        (l + (p.2 - l) * s / 256).clamp(0, 255),
                    );
                    let p = mix(p, rgb_of(tint), tint_a);
                    let n = noise(x, y) * st.tier.noise_256 / 128;
                    (p.0 + n, p.1 + n, p.2 + n)
                }
            };
            let (c_b, c_s, c_g) = (border_in.cov(x, y), stroke_in.cov(x, y), glow_in.cov(x, y));
            if c_s > c_g {
                col = mix(col, rgb_of(glow), (c_s - c_g) * glow.a / 256);
            }
            if c_b > c_s {
                col = mix(col, rgb_of(stroke), (c_b - c_s) * stroke.a / 256);
            }
            if c_out > c_b {
                let t = (((x - r.x) + (y - r.y)) as f32 / span).clamp(0.0, 1.0);
                let a = if t < 0.5 {
                    grad[0] as f32 + (grad[1] - grad[0]) as f32 * t * 2.0
                } else {
                    grad[1] as f32 + (grad[2] - grad[1]) as f32 * (t - 0.5) * 2.0
                };
                let a = (a as i32 * boost / 256).min(256);
                col = mix(col, (255, 255, 255), (c_out - c_b) * a / 256);
            }
            let i = (y * c.w + x) as usize;
            let under = unpack(c.px[i]);
            c.px[i] = pack(if c_out < 256 { mix(under, col, c_out) } else { col });
        }
    }
}

pub fn glass(c: &mut Canvas, r: Rect, st: &GlassStyle) {
    glass_with(c, r, st, None)
}

/// Lumen logo mark: 2×2 accent squircles.
pub fn logo(c: &mut Canvas, cx: i32, top: i32, size: i32) {
    let gap = size / 5;
    let x0 = cx - size - gap / 2;
    for (k, acc) in [0usize, 1, 2, 4].iter().enumerate() {
        let col = ACCENTS[*acc].color;
        let (ox, oy) = (x0 + (k as i32 % 2) * (size + gap), top + (k as i32 / 2) * (size + gap));
        let r = Rect::new(ox, oy, size, size);
        let sp = Spans::new(&Shape::new(r, size as f32 * 0.3));
        for y in oy..oy + size {
            let t = (y - oy) * 256 / size.max(1);
            let shade = mix(mix(rgb_of(col), (255, 255, 255), 70), rgb_of(col), t);
            for x in ox..ox + size {
                let cov = sp.cov(x, y);
                if cov > 0 {
                    c.blend(x, y, Rgba::rgb(shade.0 as u8, shade.1 as u8, shade.2 as u8), cov);
                }
            }
        }
    }
}

// ── text (Noto Sans Mono, SIL OFL) ──────────────────────────────────────────

pub use noto_sans_mono_bitmap::{FontWeight, RasterHeight};

/// Advance width of one character cell.
pub fn text_cell(size: RasterHeight) -> i32 {
    noto_sans_mono_bitmap::get_raster_width(FontWeight::Regular, size) as i32
}

pub fn text_width(s: &str, size: RasterHeight) -> i32 {
    s.chars().count() as i32 * text_cell(size)
}

/// Draw `s` with its top-left at (x, y); returns the x after the last glyph.
pub fn text(c: &mut Canvas, x: i32, y: i32, s: &str, col: Rgba, weight: FontWeight, size: RasterHeight) -> i32 {
    let cw = text_cell(size);
    let area = c.area();
    let mut x = x;
    for ch in s.chars() {
        let g = noto_sans_mono_bitmap::get_raster(ch, weight, size)
            .or_else(|| noto_sans_mono_bitmap::get_raster('?', weight, size));
        if let Some(g) = g {
            let gr = Rect::new(x, y, g.width() as i32, g.height() as i32);
            if gr.intersect(&area).is_some() {
                for (dy, row) in g.rows().enumerate() {
                    for (dx, &a) in row.iter().enumerate() {
                        let (px, py) = (x + dx as i32, y + dy as i32);
                        if a > 0 && area.contains(px, py) {
                            c.blend(px, py, col, a as i32 * 256 / 255);
                        }
                    }
                }
            }
        }
        x += cw;
    }
    x
}

/// Draw text into an ARGB surface (alpha = glyph coverage), for client buffers.
#[allow(clippy::too_many_arguments)]
pub fn text_argb(
    buf: &mut [u32],
    w: i32,
    h: i32,
    x: i32,
    y: i32,
    s: &str,
    col: Rgba,
    weight: FontWeight,
    size: RasterHeight,
) -> i32 {
    let cw = text_cell(size);
    let mut x = x;
    for ch in s.chars() {
        let g = noto_sans_mono_bitmap::get_raster(ch, weight, size)
            .or_else(|| noto_sans_mono_bitmap::get_raster('?', weight, size));
        if let Some(g) = g {
            for (dy, row) in g.rows().enumerate() {
                for (dx, &a) in row.iter().enumerate() {
                    let (px, py) = (x + dx as i32, y + dy as i32);
                    if a > 0 && px >= 0 && py >= 0 && px < w && py < h {
                        let a = (a as i32 * col.a / 256).min(255) as u32;
                        let i = (py * w + px) as usize;
                        let old = buf[i] >> 24;
                        if a >= old {
                            buf[i] = (a << 24) | col.packed();
                        }
                    }
                }
            }
        }
        x += cw;
    }
    x
}

/// Fill a rectangle of an ARGB surface.
pub fn fill_argb(buf: &mut [u32], w: i32, h: i32, r: Rect, col: Rgba) {
    let Some(r) = r.intersect(&Rect::new(0, 0, w, h)) else { return };
    let v = ((col.a.clamp(0, 255) as u32) << 24) | col.packed();
    for y in r.y..r.bottom() {
        let o = (y * w) as usize;
        buf[o + r.x as usize..o + r.right() as usize].fill(v);
    }
}

// ── compositor helpers ──────────────────────────────────────────────────────

/// Blend an ARGB surface (alpha in the top byte, non-premultiplied) onto the canvas at (x, y).
pub fn blend_argb(c: &mut Canvas, x: i32, y: i32, w: i32, h: i32, src: &[u32]) {
    let Some(r) = Rect::new(x, y, w, h).intersect(&c.area()) else { return };
    for yy in r.y..r.bottom() {
        let so = ((yy - y) * w) as usize;
        let d = (yy * c.w) as usize;
        for xx in r.x..r.right() {
            let p = src[so + (xx - x) as usize];
            let a = (p >> 24) as i32;
            if a == 0 {
                continue;
            }
            let i = d + xx as usize;
            if a >= 255 {
                c.px[i] = p & 0xFF_FFFF;
            } else {
                c.px[i] = pack(mix(unpack(c.px[i]), unpack(p), a * 256 / 255));
            }
        }
    }
}

/// A precomputed layered shadow (alpha mask) for a rounded rectangle of a given size.
pub struct ShadowMask {
    pub w: i32,
    pub h: i32,
    pub reach: i32,
    alpha: Vec<u8>,
}

impl ShadowMask {
    pub fn new(w: i32, h: i32, radius: f32, level: usize, dark: bool) -> ShadowMask {
        let layers = SHADOW_LEVELS[level.min(4)];
        let reach = layers.iter().map(|l| (l[0] + l[1]) as i32).max().unwrap_or(0);
        let (mw, mh) = (w + 2 * reach, h + 2 * reach);
        let mut alpha = vec![0u8; (mw * mh).max(0) as usize];
        let r = Rect::new(reach, reach, w, h);
        let outer = Spans::new(&Shape::new(r, radius));
        let mul = if dark { SHADOW_DARK_MUL_256 as f32 / 256.0 } else { 1.0 };
        let (hw, hh) = (w as f32 / 2.0, h as f32 / 2.0);
        let (cx, cy) = (r.x as f32 + hw, r.y as f32 + hh);
        let rad = radius.min(hw).min(hh);
        for y in 0..mh {
            for x in 0..mw {
                let cov = outer.cov(x, y);
                if cov >= 256 {
                    continue;
                }
                let mut a = 0.0f32;
                for &[oy, blur, spread, al] in layers {
                    let d = rbox_dist(x as f32 + 0.5, y as f32 + 0.5 - oy, cx, cy, hw + spread, hh + spread, rad);
                    let k = (1.0 - d / blur).clamp(0.0, 1.0);
                    a += al * mul * k * k;
                }
                alpha[(y * mw + x) as usize] = ((a.min(0.9) * 255.0) as i32 * (256 - cov) / 256) as u8;
            }
        }
        ShadowMask { w, h, reach, alpha }
    }

    /// Bounds of the shadow for a window at (x, y).
    pub fn bounds(&self, x: i32, y: i32) -> Rect {
        Rect::new(x - self.reach, y - self.reach, self.w + 2 * self.reach, self.h + 2 * self.reach)
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32) {
        let b = self.bounds(x, y);
        let Some(r) = b.intersect(&c.area()) else { return };
        for yy in r.y..r.bottom() {
            let mo = ((yy - b.y) * b.w) as usize;
            for xx in r.x..r.right() {
                let a = self.alpha[mo + (xx - b.x) as usize] as i32;
                if a > 0 {
                    let i = (yy * c.w + xx) as usize;
                    let p = unpack(c.px[i]);
                    c.px[i] = pack((p.0 * (256 - a) / 256, p.1 * (256 - a) / 256, p.2 * (256 - a) / 256));
                }
            }
        }
    }
}

/// Original pointer artwork: a rounded arrow, white with a dark outline and soft shadow (16×24).
pub const CURSOR_W: i32 = 18;
pub const CURSOR_H: i32 = 26;

fn in_arrow(x: f32, y: f32) -> bool {
    // Arrow polygon (tip at 0,0): left edge, bottom-left notch, tail, right edge.
    let pts: [(f32, f32); 7] =
        [(0.0, 0.0), (0.0, 19.0), (4.5, 15.0), (8.0, 22.0), (11.0, 20.5), (7.5, 13.8), (13.5, 13.8)];
    let mut inside = false;
    let n = pts.len();
    for i in 0..n {
        let (x1, y1) = pts[i];
        let (x2, y2) = pts[(i + 1) % n];
        if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

/// Draw the pointer with its hotspot at (x, y).
pub fn cursor(c: &mut Canvas, x: i32, y: i32) {
    let area = c.area();
    for dy in -2..CURSOR_H {
        for dx in -2..CURSOR_W {
            let (px, py) = (x + dx, y + dy);
            if !area.contains(px, py) {
                continue;
            }
            // 4×4 supersampling for the body and a 1.4 px outline.
            let (mut body, mut outline, mut shadow) = (0, 0, 0);
            for sy in 0..4 {
                for sx in 0..4 {
                    let (fx, fy) = (dx as f32 + (sx as f32 + 0.5) / 4.0, dy as f32 + (sy as f32 + 0.5) / 4.0);
                    if in_arrow(fx - 1.0, fy - 1.0) {
                        body += 1;
                    }
                    let near = [
                        (-1.4f32, 0.0f32),
                        (1.4, 0.0),
                        (0.0, -1.4),
                        (0.0, 1.4),
                        (1.0, 1.0),
                        (-1.0, -1.0),
                        (1.0, -1.0),
                        (-1.0, 1.0),
                    ]
                    .iter()
                    .any(|(ox, oy)| in_arrow(fx - 1.0 + ox, fy - 1.0 + oy));
                    if near {
                        outline += 1;
                    }
                    if in_arrow(fx - 2.5, fy - 3.0) {
                        shadow += 1;
                    }
                }
            }
            if shadow > 0 {
                c.blend(px, py, Rgba::rgb(0, 0, 0), shadow * 4 * 60 / 256);
            }
            if outline > 0 {
                c.blend(px, py, Rgba::rgb(20, 20, 28), outline * 16);
            }
            if body > 0 {
                c.blend(px, py, Rgba::rgb(255, 255, 255), body * 16);
            }
        }
    }
}

/// Draw `src` (w×h, 0x00RRGGBB) scaled into `dst` with a "genie" funnel: at progress `t` (0..1)
/// rows nearer the target narrow faster, converging on `target` (e.g. a taskbar icon).
/// `t = 0` draws the plain scaled image into `dst`.
pub fn genie(c: &mut Canvas, src: &Canvas, dst: Rect, target: Rect, t: f32) {
    let t = t.clamp(0.0, 1.0);
    let area = c.area();
    let (tcx, tw) = (target.x as f32 + target.w as f32 / 2.0, target.w as f32);
    let top = dst.y as f32 + (target.y as f32 - dst.y as f32) * t * t;
    let bottom = dst.bottom() as f32 + (target.bottom() as f32 - dst.bottom() as f32) * t;
    let height = (bottom - top).max(1.0);
    for py in (top as i32).max(area.y)..(bottom as i32 + 1).min(area.bottom()) {
        let v = ((py as f32 + 0.5 - top) / height).clamp(0.0, 1.0);
        // The funnel: lower rows are pulled toward the target more strongly.
        let pull = (t * (0.35 + 0.65 * v) * 1.6).min(1.0);
        let half = (dst.w as f32 / 2.0) * (1.0 - pull) + (tw / 2.0) * pull;
        let cx = (dst.x as f32 + dst.w as f32 / 2.0) * (1.0 - pull) + tcx * pull;
        let (x0, x1) = (cx - half, cx + half);
        let sy = ((v * src.h as f32) as i32).clamp(0, src.h - 1);
        for px in (x0 as i32).max(area.x)..(x1 as i32 + 1).min(area.right()) {
            let u = ((px as f32 + 0.5 - x0) / (x1 - x0).max(1.0)).clamp(0.0, 0.999);
            let sx = (u * src.w as f32) as i32;
            let p = src.px[(sy * src.w + sx) as usize];
            c.px[(py * c.w + px) as usize] = p;
        }
    }
}

/// Fill a squircle into an ARGB surface (alpha = coverage × colour alpha).
pub fn fill_shape_argb(buf: &mut [u32], w: i32, h: i32, r: Rect, radius: f32, col: Rgba) {
    let sp = Spans::new(&Shape::new(r, radius));
    let Some(clip) = r.inflate(1).intersect(&Rect::new(0, 0, w, h)) else { return };
    for y in clip.y..clip.bottom() {
        for x in clip.x..clip.right() {
            let cov = sp.cov(x, y);
            if cov > 0 {
                let a = ((cov * col.a / 256) * 255 / 256) as u32;
                let i = (y * w + x) as usize;
                let old = buf[i];
                let oa = old >> 24;
                // Source-over in ARGB (non-premultiplied, approximate for our UI content).
                let na = a + oa * (255 - a) / 255;
                let mixc = |s: u32, d: u32| (s * a + d * oa * (255 - a) / 255).checked_div(na).unwrap_or(0);
                let (sr, sg, sb) = (col.r as u32, col.g as u32, col.b as u32);
                let (dr, dg, db) = ((old >> 16) & 255, (old >> 8) & 255, old & 255);
                buf[i] = (na << 24) | (mixc(sr, dr) << 16) | (mixc(sg, dg) << 8) | mixc(sb, db);
            }
        }
    }
}
