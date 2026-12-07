//! term: the Phase 2 glass terminal.
//!
//! Draws a Liquid Glass window (tokens: `window` radius, `medium` blur, dark mode) over the
//! wallpaper and renders text with Noto Sans Mono (OFL). Input comes from the PS/2 driver and,
//! for automation, from the serial port; every completed line and every output line is mirrored
//! to the kernel log as `[term] …`, which is what the QEMU test harness reads.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use lumen_glass::tokens::{ACCENTS, TEXT_DARK_PRIMARY, TEXT_DARK_SECONDARY};
use lumen_glass::{Canvas, GlassStyle, Rect, Rgba};
use lumen_proto::input::{self, Event, MOD_CTRL, key};
use lumen_proto::{R, W, console};
use lumen_rt::{
    Channel, IoPorts, SIG_PEER_CLOSED, SIG_READABLE, Startup, Vmo, WaitItem, deadline_after, debug, println,
};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, get_raster, get_raster_width};

lumen_rt::entry!(main);

const FONT: RasterHeight = RasterHeight::Size16;
const LINE_H: i32 = 19;
const PAD: i32 = 18;
const TITLE_H: i32 = 38;
const SCROLLBACK: usize = 500;

struct Screen {
    canvas: Canvas,
    bg: Canvas,
    fb: *mut u32,
    stride: i32,
    bgr: bool,
    text: Rect,
    cw: i32,
    cols: usize,
    rows: usize,
    lines: Vec<String>,
    prompt: String,
    input: String,
    cursor: usize,
    history: Vec<String>,
    hist_pos: usize,
    ready: bool,
}

impl Screen {
    fn present(&mut self, r: Rect) {
        // SAFETY: the framebuffer mapping covers stride × height pixels; the canvas matches.
        unsafe { lumen_glass::present(&self.canvas, self.fb, self.stride, self.bgr, r) };
    }

    fn draw_str(&mut self, x: i32, y: i32, s: &str, color: Rgba, weight: FontWeight) -> i32 {
        let mut x = x;
        for ch in s.chars() {
            let g = get_raster(ch, weight, FONT).or_else(|| get_raster('?', weight, FONT));
            if let Some(g) = g {
                for (dy, row) in g.rows().enumerate() {
                    for (dx, &a) in row.iter().enumerate() {
                        if a > 0 {
                            self.canvas.blend(x + dx as i32, y + dy as i32, color, a as i32 * 256 / 255);
                        }
                    }
                }
            }
            x += self.cw;
        }
        x
    }

    /// The visible rows: scrollback tail plus the current input line (wrapped).
    fn visible(&self) -> Vec<(String, bool)> {
        let mut all: Vec<(String, bool)> = Vec::new();
        for l in self.lines.iter() {
            all.extend(wrap(l, self.cols).into_iter().map(|s| (s, false)));
        }
        if self.ready {
            let cur = alloc::format!("{}{}", self.prompt, self.input);
            all.extend(wrap(&cur, self.cols).into_iter().map(|s| (s, true)));
        }
        let skip = all.len().saturating_sub(self.rows);
        all.split_off(skip)
    }

    fn redraw_text(&mut self) {
        let t = self.text;
        self.canvas.copy_from(&self.bg, t);
        let rows = self.visible();
        let accent = ACCENTS[0].color;
        let mut cursor_at = None;
        for (i, (line, is_input)) in rows.iter().enumerate() {
            let y = t.y + i as i32 * LINE_H;
            if *is_input && line.starts_with(self.prompt.as_str()) && !self.prompt.is_empty() {
                let x = self.draw_str(t.x, y, &self.prompt.clone(), accent, FontWeight::Bold);
                self.draw_str(x, y, &line[self.prompt.len()..], TEXT_DARK_PRIMARY, FontWeight::Regular);
            } else {
                let color = if *is_input { TEXT_DARK_PRIMARY } else { TEXT_DARK_SECONDARY };
                self.draw_str(t.x, y, line, color, FontWeight::Regular);
            }
            if *is_input {
                cursor_at = Some((i, line.chars().count()));
            }
        }
        if let Some((row, _)) = cursor_at {
            let col = (self.prompt.len() + self.cursor) % self.cols.max(1);
            let x = t.x + col as i32 * self.cw;
            let y = t.y + row as i32 * LINE_H;
            self.canvas.fill_rect(Rect::new(x, y + 1, 2, LINE_H - 3), accent.with_alpha(220));
        }
        self.present(t);
    }

    fn output(&mut self, s: &str) {
        for l in s.split('\n') {
            if !l.is_empty() || s.contains('\n') {
                debug(l);
            }
        }
        let mut parts = s.split('\n').peekable();
        while let Some(p) = parts.next() {
            if parts.peek().is_none() && p.is_empty() {
                break;
            }
            self.lines.push(String::from(p));
        }
        if self.lines.len() > SCROLLBACK {
            let n = self.lines.len() - SCROLLBACK;
            self.lines.drain(..n);
        }
    }

    fn key(&mut self, ch: char, code: u16, mods: u8, sh: &Channel) {
        if !self.ready {
            return;
        }
        match (ch, code) {
            ('\n', _) | (_, key::ENTER) => {
                let line = core::mem::take(&mut self.input);
                self.cursor = 0;
                let echo = alloc::format!("{}{}", self.prompt, line);
                debug(&echo);
                self.lines.push(echo);
                if !line.trim().is_empty() && self.history.last() != Some(&line) {
                    self.history.push(line.clone());
                }
                self.hist_pos = self.history.len();
                self.ready = false;
                let _ = sh.send(&W::new(console::LINE).str(&line).done(), Vec::new());
            }
            ('\u{8}', _) | (_, key::BACKSPACE) => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.input.remove(self.cursor);
                }
            }
            (_, key::LEFT) => self.cursor = self.cursor.saturating_sub(1),
            (_, key::RIGHT) => self.cursor = (self.cursor + 1).min(self.input.len()),
            (_, key::HOME) => self.cursor = 0,
            (_, key::END) => self.cursor = self.input.len(),
            (_, key::UP) if self.hist_pos > 0 => {
                self.hist_pos -= 1;
                self.input = self.history[self.hist_pos].clone();
                self.cursor = self.input.len();
            }
            (_, key::DOWN) => {
                self.hist_pos = (self.hist_pos + 1).min(self.history.len());
                self.input = self.history.get(self.hist_pos).cloned().unwrap_or_default();
                self.cursor = self.input.len();
            }
            ('\u{c}', _) if mods & MOD_CTRL != 0 => self.lines.clear(),
            ('\u{3}', _) if mods & MOD_CTRL != 0 => {
                self.input.clear();
                self.cursor = 0;
            }
            (c, _) if (' '..='~').contains(&c) && self.input.len() < 512 => {
                self.input.insert(self.cursor, c);
                self.cursor += 1;
            }
            _ => return,
        }
        self.redraw_text();
    }
}

fn wrap(s: &str, cols: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return alloc::vec![String::new()];
    }
    chars.chunks(cols.max(1)).map(|c| c.iter().collect()).collect()
}

fn main(mut s: Startup) -> i64 {
    let fb_vmo = Vmo(s.take(0));
    let kbd = Channel(s.take(1));
    let sh = Channel(s.take(2));
    let serial = IoPorts(s.take(3));
    let info = lumen_rt::sys_info().framebuffer;
    let (w, h) = (info.width as i32, info.height as i32);
    let Ok(fbmap) = fb_vmo.map(true) else {
        println!("term: cannot map framebuffer");
        return 1;
    };
    let fb = fbmap.leak().as_mut_ptr() as *mut u32;

    // Window chrome: wallpaper, layered shadow, glass window, title bar with window controls.
    let t0 = lumen_rt::clock_ms();
    let mut canvas = Canvas::new(w, h);
    lumen_glass::wallpaper(&mut canvas);
    let ww = (w - 120).min(1000);
    let wh = (h - 120).min(640);
    let win = Rect::new((w - ww) / 2, (h - wh) / 2 - 10, ww, wh);
    lumen_glass::shadow(&mut canvas, win, lumen_glass::tokens::RADIUS_WINDOW, 3, true);
    lumen_glass::glass(&mut canvas, win, &GlassStyle::window(true, true));
    let dots = [Rgba::rgb(0xFF, 0x5F, 0x57), Rgba::rgb(0xFE, 0xBC, 0x2E), Rgba::rgb(0x28, 0xC8, 0x40)];
    for (i, c) in dots.iter().enumerate() {
        lumen_glass::fill_shape(&mut canvas, Rect::new(win.x + 16 + i as i32 * 20, win.y + 13, 12, 12), 6.0, *c);
    }
    canvas.fill_rect(Rect::new(win.x + 1, win.y + TITLE_H, win.w - 2, 1), lumen_glass::tokens::HAIRLINE_DARK);
    let cw = get_raster_width(FontWeight::Regular, FONT) as i32;
    let text = Rect::new(win.x + PAD, win.y + TITLE_H + 12, win.w - 2 * PAD, win.h - TITLE_H - 12 - PAD);
    let mut scr = Screen {
        bg: Canvas { w, h, px: canvas.px.clone() },
        canvas,
        fb,
        stride: info.stride as i32,
        bgr: info.format == lumen_rt::lumen_abi::PixelFormat::Bgrx,
        text,
        cw,
        cols: (text.w / cw) as usize,
        rows: (text.h / LINE_H) as usize,
        lines: Vec::new(),
        prompt: String::new(),
        input: String::new(),
        cursor: 0,
        history: Vec::new(),
        hist_pos: 0,
        ready: false,
    };
    let title = "Terminal - lsh";
    let tx = win.x + (win.w - title.chars().count() as i32 * cw) / 2;
    scr.draw_str(tx, win.y + 10, title, TEXT_DARK_PRIMARY, FontWeight::Bold);
    scr.bg.px.copy_from_slice(&scr.canvas.px);
    let all = scr.canvas.bounds();
    scr.present(all);
    println!(
        "term: glass terminal {}x{} ({} cols x {} rows), drawn in {} ms",
        w,
        h,
        scr.cols,
        scr.rows,
        lumen_rt::clock_ms() - t0
    );
    println!("term: window x={} y={} w={} h={}", win.x, win.y, win.w, win.h);

    loop {
        let mut items = [
            WaitItem { handle: kbd.0.raw(), signals: SIG_READABLE, ..Default::default() },
            WaitItem { handle: sh.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() },
        ];
        let _ = lumen_rt::wait_many(&mut items, deadline_after(15));
        // Serial input (automation): one line at a time, terminated by CR or LF.
        while serial.inb(0x3FD) & 1 != 0 {
            let b = serial.inb(0x3F8);
            match b {
                b'\r' | b'\n' => scr.key('\n', 0, 0, &sh),
                0x20..=0x7E => scr.key(b as char, 0, 0, &sh),
                _ => {}
            }
        }
        while let Ok(m) = kbd.try_recv() {
            if let Some(Event::Key(k)) = input::decode(&m.data)
                && k.pressed
            {
                scr.key(char::from_u32(k.ch).unwrap_or('\0'), k.code, k.mods, &sh);
            }
        }
        let mut changed = false;
        loop {
            match sh.try_recv() {
                Ok(m) => {
                    let mut r = R::new(&m.data);
                    match r.u8() {
                        Some(console::OUTPUT) => scr.output(&r.string().unwrap_or_default()),
                        Some(console::CLEAR) => scr.lines.clear(),
                        Some(console::PROMPT) => {
                            scr.prompt = r.string().unwrap_or_default();
                            scr.ready = true;
                            debug(&scr.prompt);
                        }
                        _ => {}
                    }
                    changed = true;
                }
                Err(e) if e == lumen_rt::Error::PEER_CLOSED => {
                    if items[1].observed & SIG_PEER_CLOSED != 0 && !scr.ready {
                        scr.output("[shell exited]\n");
                        scr.redraw_text();
                        return 0;
                    }
                    break;
                }
                Err(_) => break,
            }
        }
        if changed {
            scr.redraw_text();
        }
    }
}
