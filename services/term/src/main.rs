//! term: the terminal, a Prism client.
//!
//! Draws text (Noto Sans Mono, OFL) into its shared ARGB surface with a transparent background;
//! Prism draws the Liquid Glass window around it. Keys arrive from Prism (focus-routed); for
//! automation, lines can also be typed on the serial port. Every completed and output line is
//! mirrored to the kernel log (`[term] …`), which the QEMU test harness reads.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use lumen_glass::tokens::{ACCENTS, TEXT_DARK_PRIMARY, TEXT_DARK_SECONDARY, TEXT_LIGHT_PRIMARY, TEXT_LIGHT_SECONDARY};
use lumen_glass::{FontWeight, RasterHeight, Rect};
use lumen_proto::input::{MOD_CTRL, key};
use lumen_proto::{R, W, console, display as dp};
use lumen_rt::{
    Channel, IoPorts, Mapping, SIG_PEER_CLOSED, SIG_READABLE, Startup, Vmo, WaitItem, deadline_after, debug, println,
};

lumen_rt::entry!(main);

const FONT: RasterHeight = RasterHeight::Size16;
const LINE_H: i32 = 19;
const PAD: i32 = 10;
const SCROLLBACK: usize = 500;

struct Term {
    display: Channel,
    surface: u32,
    map: Mapping,
    w: i32,
    h: i32,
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
    dark: bool,
}

fn wrap(s: &str, cols: usize) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    if chars.is_empty() {
        return alloc::vec![String::new()];
    }
    chars.chunks(cols.max(1)).map(|c| c.iter().collect()).collect()
}

impl Term {
    fn resize(&mut self, w: i32, h: i32, vmo: Vmo) {
        if let Ok(m) = vmo.map(true) {
            self.map = m;
            self.w = w;
            self.h = h;
            self.cols = ((w - 2 * PAD) / self.cw).max(1) as usize;
            self.rows = ((h - 2 * PAD) / LINE_H).max(1) as usize;
        }
    }

    fn visible(&self) -> Vec<(String, bool)> {
        let mut all: Vec<(String, bool)> = Vec::new();
        for l in &self.lines {
            all.extend(wrap(l, self.cols).into_iter().map(|s| (s, false)));
        }
        if self.ready {
            all.extend(
                wrap(&alloc::format!("{}{}", self.prompt, self.input), self.cols).into_iter().map(|s| (s, true)),
            );
        }
        let skip = all.len().saturating_sub(self.rows);
        all.split_off(skip)
    }

    fn redraw(&mut self) {
        let (w, h) = (self.w, self.h);
        // SAFETY: our own surface mapping; Prism only reads it.
        let buf: &mut [u32] = unsafe { core::slice::from_raw_parts_mut(self.map.ptr as *mut u32, (w * h) as usize) };
        buf.fill(0);
        let accent = ACCENTS[0].color;
        let (primary, secondary) = if self.dark {
            (TEXT_DARK_PRIMARY, TEXT_DARK_SECONDARY)
        } else {
            (TEXT_LIGHT_PRIMARY, TEXT_LIGHT_SECONDARY)
        };
        let rows = self.visible();
        let mut cursor_row = None;
        for (i, (line, is_input)) in rows.iter().enumerate() {
            let y = PAD + i as i32 * LINE_H;
            if *is_input && !self.prompt.is_empty() && line.starts_with(self.prompt.as_str()) {
                let x = lumen_glass::text_argb(buf, w, h, PAD, y, &self.prompt, accent, FontWeight::Bold, FONT);
                lumen_glass::text_argb(buf, w, h, x, y, &line[self.prompt.len()..], primary, FontWeight::Regular, FONT);
            } else {
                let col = if *is_input { primary } else { secondary };
                lumen_glass::text_argb(buf, w, h, PAD, y, line, col, FontWeight::Regular, FONT);
            }
            if *is_input {
                cursor_row = Some(i);
            }
        }
        if let Some(row) = cursor_row {
            let col = (self.prompt.len() + self.cursor) % self.cols.max(1);
            let r = Rect::new(PAD + col as i32 * self.cw, PAD + row as i32 * LINE_H + 1, 2, LINE_H - 3);
            lumen_glass::fill_argb(buf, w, h, r, accent.with_alpha(230));
        }
        let m = W::new(dp::COMMIT).u32(self.surface).u32(0).u32(0).u32(w as u32).u32(h as u32).done();
        let _ = self.display.send(&m, Vec::new());
    }

    fn output(&mut self, s: &str) {
        for l in s.split('\n') {
            debug(l);
        }
        for l in s.split('\n') {
            self.lines.push(String::from(l));
        }
        if self.lines.len() > SCROLLBACK {
            let n = self.lines.len() - SCROLLBACK;
            self.lines.drain(..n);
        }
    }

    fn key(&mut self, ch: char, code: u16, mods: u8, sh: &Channel) -> bool {
        if !self.ready {
            return false;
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
            _ => return false,
        }
        true
    }
}

fn main(mut s: Startup) -> i64 {
    let display = Channel(s.take(0));
    let sh = Channel(s.take(1));
    // arg 0: the boot terminal (also reads typed lines from the serial port); 1: launched from the shell.
    let serial = if s.arg == 0 { Some(IoPorts(s.take(2))) } else { None };
    let (w0, h0) = if s.arg == 0 { (704, 434) } else { (640, 400) };
    let title = if s.arg == 0 { "Terminal - lsh" } else { "Terminal" };
    if display.send(&W::new(dp::CREATE).str(title).u32(w0).u32(h0).done(), Vec::new()).is_err() {
        println!("term: no display server");
        return 1;
    }
    // Wait for our surface.
    let (surface, w, h, vmo) = loop {
        let Ok(m) = display.recv() else { return 1 };
        let mut r = R::new(&m.data);
        if r.u8() == Some(dp::SURFACE) {
            let (sid, w, h) = (r.u32().unwrap_or(0), r.u32().unwrap_or(0) as i32, r.u32().unwrap_or(0) as i32);
            if let Some(hd) = m.handles.into_iter().next() {
                break (sid, w, h, Vmo(hd));
            }
        }
    };
    let Ok(map) = vmo.map(true) else { return 1 };
    let cw = lumen_glass::text_cell(FONT);
    let mut t = Term {
        display,
        surface,
        map,
        w,
        h,
        cw,
        cols: ((w - 2 * PAD) / cw) as usize,
        rows: ((h - 2 * PAD) / LINE_H) as usize,
        lines: Vec::new(),
        prompt: String::new(),
        input: String::new(),
        cursor: 0,
        history: Vec::new(),
        hist_pos: 0,
        ready: false,
        dark: true,
    };
    println!("term: surface {} ({}x{}, {} cols x {} rows)", surface, w, h, t.cols, t.rows);
    t.redraw();

    loop {
        let mut items = [
            WaitItem { handle: t.display.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() },
            WaitItem { handle: sh.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() },
        ];
        let _ = lumen_rt::wait_many(&mut items, deadline_after(15));
        let mut dirty = false;
        while let Some(serial) = &serial
            && serial.inb(0x3FD) & 1 != 0
        {
            let b = serial.inb(0x3F8);
            dirty |= match b {
                b'\r' | b'\n' => t.key('\n', 0, 0, &sh),
                0x20..=0x7E => t.key(b as char, 0, 0, &sh),
                _ => false,
            };
        }
        loop {
            match t.display.try_recv() {
                Ok(m) => {
                    let mut r = R::new(&m.data);
                    match r.u8() {
                        Some(dp::KEY) => {
                            let _sid = r.u32();
                            let (code, pressed, ch, mods) =
                                (r.u16().unwrap_or(0), r.u8() == Some(1), r.u32().unwrap_or(0), r.u8().unwrap_or(0));
                            if pressed {
                                dirty |= t.key(char::from_u32(ch).unwrap_or('\0'), code, mods, &sh);
                            }
                        }
                        Some(dp::RESIZE) => {
                            let (_sid, w, h) = (r.u32(), r.u32().unwrap_or(0) as i32, r.u32().unwrap_or(0) as i32);
                            if let Some(hd) = m.handles.into_iter().next() {
                                t.resize(w, h, Vmo(hd));
                                println!("term: resized to {}x{} ({} cols x {} rows)", w, h, t.cols, t.rows);
                                dirty = true;
                            }
                        }
                        Some(dp::THEME) => {
                            let text = r.string().unwrap_or_default();
                            t.dark = !text.lines().any(|l| l == "dark=0");
                            dirty = true;
                        }
                        Some(dp::CLOSE) => {
                            println!("term: window closed");
                            return 0;
                        }
                        _ => {}
                    }
                }
                Err(e) if e == lumen_rt::Error::PEER_CLOSED => return 0,
                Err(_) => break,
            }
        }
        loop {
            match sh.try_recv() {
                Ok(m) => {
                    let mut r = R::new(&m.data);
                    match r.u8() {
                        Some(console::OUTPUT) => t.output(&r.string().unwrap_or_default()),
                        Some(console::CLEAR) => t.lines.clear(),
                        Some(console::PROMPT) => {
                            t.prompt = r.string().unwrap_or_default();
                            t.ready = true;
                            debug(&t.prompt);
                        }
                        _ => {}
                    }
                    dirty = true;
                }
                Err(e) if e == lumen_rt::Error::PEER_CLOSED => {
                    if !t.ready {
                        t.output("[shell exited]");
                        t.redraw();
                        return 0;
                    }
                    break;
                }
                Err(_) => break,
            }
        }
        if dirty {
            t.redraw();
        }
    }
}
