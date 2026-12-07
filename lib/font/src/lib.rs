//! Inter, pre-rasterized at build time (see `build.rs`), for the token type scale.
//!
//! Integer-only at runtime: no TrueType parsing or float rasterization in Lumen processes.
#![no_std]

extern crate alloc;

use alloc::vec::Vec;

use lumen_glass::{Canvas, Rgba};

static ATLAS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/atlas.bin"));

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Weight {
    Regular = 0,
    Semibold = 1,
}

/// Sizes available (px). Requests snap to the nearest available size.
pub const SIZES: [u8; 9] = [11, 12, 13, 14, 15, 17, 20, 26, 34];

#[derive(Clone, Copy)]
struct Glyph {
    xmin: i8,
    ymin: i8,
    w: u8,
    h: u8,
    adv4: u8,
    off: u32,
}

pub struct Face {
    pub size: u8,
    pub weight: Weight,
    pub ascent: i32,
    pub descent: i32,
    pub line_height: i32,
    glyphs: Vec<(u32, Glyph)>,
}

struct Atlas {
    faces: Vec<Face>,
}

fn parse() -> Atlas {
    let n = u16::from_le_bytes([ATLAS[0], ATLAS[1]]) as usize;
    let mut i = 2;
    let mut faces = Vec::with_capacity(n);
    for _ in 0..n {
        let weight = if ATLAS[i] == 0 { Weight::Regular } else { Weight::Semibold };
        let size = ATLAS[i + 1];
        let ascent = ATLAS[i + 2] as i8 as i32;
        let descent = ATLAS[i + 3] as i8 as i32;
        let line_height = ATLAS[i + 4] as i32;
        let count = u16::from_le_bytes([ATLAS[i + 5], ATLAS[i + 6]]) as usize;
        i += 7;
        let mut glyphs = Vec::with_capacity(count);
        for _ in 0..count {
            let c = u32::from_le_bytes(ATLAS[i..i + 4].try_into().unwrap());
            let g = Glyph {
                xmin: ATLAS[i + 4] as i8,
                ymin: ATLAS[i + 5] as i8,
                w: ATLAS[i + 6],
                h: ATLAS[i + 7],
                adv4: ATLAS[i + 8],
                off: (i + 9) as u32,
            };
            i += 9 + g.w as usize * g.h as usize;
            glyphs.push((c, g));
        }
        faces.push(Face { size, weight, ascent, descent, line_height, glyphs });
    }
    Atlas { faces }
}

/// Lazily parsed atlas (single-threaded user processes and the host).
struct Once(core::cell::UnsafeCell<Option<Atlas>>);
// SAFETY: Lumen processes are single-threaded; host tests only read after initialization.
unsafe impl Sync for Once {}
static FACES: Once = Once(core::cell::UnsafeCell::new(None));

fn atlas() -> &'static Atlas {
    // SAFETY: see `Once`; initialization happens on first use and is never repeated.
    unsafe {
        let slot = &mut *FACES.0.get();
        if slot.is_none() {
            *slot = Some(parse());
        }
        slot.as_ref().unwrap()
    }
}

pub fn face(size: u8, weight: Weight) -> &'static Face {
    let a = atlas();
    let best = SIZES.iter().min_by_key(|s| (**s as i32 - size as i32).abs()).copied().unwrap_or(13);
    a.faces.iter().find(|f| f.size == best && f.weight == weight).unwrap_or(&a.faces[0])
}

impl Face {
    fn glyph(&self, c: char) -> Option<&Glyph> {
        let c = c as u32;
        self.glyphs.binary_search_by_key(&c, |g| g.0).ok().map(|i| &self.glyphs[i].1).or_else(|| {
            let q = '?' as u32;
            self.glyphs.iter().find(|g| g.0 == q).map(|g| &g.1)
        })
    }

    /// Width of `s` in pixels.
    pub fn measure(&self, s: &str) -> i32 {
        let quarter: i32 = s.chars().map(|c| self.glyph(c).map_or(0, |g| g.adv4 as i32)).sum();
        (quarter + 2) / 4
    }

    /// Draw with the text's top at `y` (baseline = y + ascent). Returns the x after the text.
    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32, s: &str, col: Rgba) -> i32 {
        let base = y + self.ascent;
        let area = c.area();
        let mut pen4 = x * 4;
        for ch in s.chars() {
            let Some(g) = self.glyph(ch) else { continue };
            let gx = (pen4 + 2) / 4 + g.xmin as i32;
            let gy = base - g.h as i32 - g.ymin as i32;
            let bmp = &ATLAS[g.off as usize..g.off as usize + g.w as usize * g.h as usize];
            for yy in 0..g.h as i32 {
                for xx in 0..g.w as i32 {
                    let a = bmp[(yy * g.w as i32 + xx) as usize];
                    let (px, py) = (gx + xx, gy + yy);
                    if a > 0 && area.contains(px, py) {
                        c.blend(px, py, col, a as i32 * 256 / 255);
                    }
                }
            }
            pen4 += g.adv4 as i32;
        }
        (pen4 + 2) / 4
    }

    /// Draw into an ARGB surface (alpha = coverage × colour alpha).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_argb(&self, buf: &mut [u32], w: i32, h: i32, x: i32, y: i32, s: &str, col: Rgba) -> i32 {
        let base = y + self.ascent;
        let mut pen4 = x * 4;
        for ch in s.chars() {
            let Some(g) = self.glyph(ch) else { continue };
            let gx = (pen4 + 2) / 4 + g.xmin as i32;
            let gy = base - g.h as i32 - g.ymin as i32;
            let bmp = &ATLAS[g.off as usize..g.off as usize + g.w as usize * g.h as usize];
            for yy in 0..g.h as i32 {
                for xx in 0..g.w as i32 {
                    let a = bmp[(yy * g.w as i32 + xx) as usize] as u32;
                    let (px, py) = (gx + xx, gy + yy);
                    if a == 0 || px < 0 || py < 0 || px >= w || py >= h {
                        continue;
                    }
                    let a = (a * col.a.clamp(0, 256) as u32 / 256).min(255);
                    let i = (py * w + px) as usize;
                    let old = buf[i];
                    let oa = old >> 24;
                    if oa == 0 {
                        buf[i] = (a << 24) | col.packed();
                    } else {
                        // Blend over an existing (e.g. tile) pixel, keeping the larger alpha.
                        let t = a * 256 / 255;
                        let mixc = |s: u32, d: u32| (d * (256 - t) + s * t) / 256;
                        let (r, gg, b) = (
                            mixc(col.r as u32, (old >> 16) & 255),
                            mixc(col.g as u32, (old >> 8) & 255),
                            mixc(col.b as u32, old & 255),
                        );
                        buf[i] = (oa.max(a) << 24) | (r << 16) | (gg << 8) | b;
                    }
                }
            }
            pen4 += g.adv4 as i32;
        }
        (pen4 + 2) / 4
    }

    /// Truncate `s` with an ellipsis to fit `max` pixels.
    pub fn ellipsize(&self, s: &str, max: i32) -> alloc::string::String {
        if self.measure(s) <= max {
            return s.into();
        }
        let mut out = alloc::string::String::new();
        for c in s.chars() {
            out.push(c);
            if self.measure(&out) + self.measure("…") > max {
                out.pop();
                break;
            }
        }
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_has_all_faces_and_measures() {
        for s in SIZES {
            for w in [Weight::Regular, Weight::Semibold] {
                let f = face(s, w);
                assert_eq!((f.size, f.weight), (s, w));
                assert!(f.glyphs.len() > 180, "{s} {w:?}: {} glyphs", f.glyphs.len());
            }
        }
        let f = face(13, Weight::Regular);
        let w = f.measure("Hello, Lumen");
        assert!((60..110).contains(&w), "width {w}");
        assert!(face(13, Weight::Semibold).measure("Hello, Lumen") >= w);
        assert_eq!(face(16, Weight::Regular).size, 15);
        assert!(f.ellipsize("A very long title that will not fit", 80).ends_with('…'));
    }
}
