//! Boot splash: a Liquid Glass card drawn with `lumen-glass` (values from design tokens).
//!
//! Geometry is fixed so the boot test can measure it: a 400×240 panel-radius card centred on
//! screen, the logo mark 58 px below its top, and a 200×6 progress pill 172 px below its top.

use alloc::vec::Vec;

use lumen_abi::{Framebuffer, PixelFormat};
use lumen_glass::tokens::{ACCENTS, RADIUS_PANEL};
use lumen_glass::{Canvas, GlassStyle, Rect, Rgba, Shape, Spans};

use crate::arch::paging::phys_to_virt;
use crate::kprintln;
use crate::sync::IrqLock;

pub const CARD_W: i32 = 400;
pub const CARD_H: i32 = 240;

struct Splash {
    fb: *mut u32,
    stride: i32,
    bgr: bool,
    pill: Rect,
    pill_spans: Spans,
    /// Track pixels (glass + track tint), so progress redraws are cheap.
    base: Vec<u32>,
}

// SAFETY: the framebuffer pointer is only used under the SPLASH lock.
unsafe impl Send for Splash {}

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
    let (w, h) = (fbinfo.width as i32, fbinfo.height as i32);
    let mut c = Canvas::new(w, h);
    lumen_glass::wallpaper(&mut c);
    let card = Rect::new((w - CARD_W) / 2, (h - CARD_H) / 2, CARD_W, CARD_H);
    lumen_glass::shadow(&mut c, card, RADIUS_PANEL, 3, true);
    lumen_glass::glass(&mut c, card, &GlassStyle::panel(true));
    lumen_glass::logo(&mut c, card.x + CARD_W / 2, card.y + 58, 30);
    let pill = Rect::new(card.x + CARD_W / 2 - 100, card.y + 172, 200, 6);
    lumen_glass::fill_shape(&mut c, pill, 3.0, Rgba::rgb(255, 255, 255).with_alpha(38));
    let base = (pill.y..pill.bottom())
        .flat_map(|y| (pill.x..pill.right()).map(move |x| (x, y)))
        .map(|(x, y)| c.get(x, y))
        .collect();
    let fb = phys_to_virt(fbinfo.phys_base) as *mut u32;
    let bgr = fbinfo.format == PixelFormat::Bgrx;
    // SAFETY: the framebuffer holds stride × height pixels and the canvas matches the mode.
    unsafe { lumen_glass::present(&c, fb, fbinfo.stride as i32, bgr, c.bounds()) };
    let shape = Shape::new(card, RADIUS_PANEL);
    let geometry = CardGeometry { x: card.x, y: card.y, extent: shape.a, exponent: shape.n };
    let pill_spans = Spans::new(&Shape::new(pill, 3.0));
    *SPLASH.lock() = Some(Splash { fb, stride: fbinfo.stride as i32, bgr, pill, pill_spans, base });
    progress(0, 1);
    Some(geometry)
}

/// Redraw the progress pill fill to `done / total`.
pub fn progress(done: u32, total: u32) {
    let g = SPLASH.lock();
    let Some(s) = g.as_ref() else { return };
    let mut c = Canvas { w: s.pill.w, h: s.pill.h, px: s.base.clone() };
    let fill_to = s.pill.x as f32 + s.pill.w as f32 * done.min(total) as f32 / total.max(1) as f32;
    for y in 0..c.h {
        for x in 0..c.w {
            let (gx, gy) = (s.pill.x + x, s.pill.y + y);
            let cov = s.pill_spans.cov(gx, gy);
            let fill = ((fill_to - gx as f32).clamp(0.0, 1.0) * 256.0) as i32 * cov / 256;
            c.blend(x, y, ACCENTS[0].color, fill);
        }
    }
    for y in 0..c.h {
        for x in 0..c.w {
            let p = c.px[(y * c.w + x) as usize];
            let v = if s.bgr { p } else { ((p & 0xFF) << 16) | (p & 0xFF00) | ((p >> 16) & 0xFF) };
            // SAFETY: inside the framebuffer (the pill lies within the screen).
            unsafe { s.fb.add(((s.pill.y + y) * s.stride + s.pill.x + x) as usize).write_volatile(v) };
        }
    }
}
