//! lumen-ui: the app toolkit (Prism surface, theme, widgets, file-server client).
#![no_std]

extern crate alloc;

pub mod expr;

use alloc::string::String;
use alloc::vec::Vec;

pub use lumen_font::{Weight, face};
pub use lumen_glass::tokens::ACCENTS;
pub use lumen_glass::{Rect, Rgba};
pub use lumen_prism::controls::Glyph;
pub use lumen_prism::shell::{Buf, Palette, Settings};
pub use lumen_proto::input::{Key, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER, key};
use lumen_proto::{R, W, display as dp, fs as p};
use lumen_rt::{Channel, Mapping, SIG_PEER_CLOSED, SIG_READABLE, Vmo, WaitItem, deadline_after};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Resized,
    Close,
    Focus(bool),
    Theme,
    Paste(String),
    Clip(String),
}

/// A top-level window: one Prism surface.
pub struct Window {
    pub display: Channel,
    pub surface: u32,
    map: Mapping,
    pub w: i32,
    pub h: i32,
    pub settings: Settings,
    pub focused: bool,
}

impl Window {
    /// Create a surface of `w`×`h` content pixels and wait for its buffer.
    pub fn open(display: Channel, title: &str, w: i32, h: i32) -> Option<Window> {
        display.send(&W::new(dp::CREATE).str(title).u32(w as u32).u32(h as u32).done(), Vec::new()).ok()?;
        let mut settings = Settings::default();
        loop {
            let m = display.recv().ok()?;
            let mut r = R::new(&m.data);
            match r.u8() {
                Some(dp::SURFACE) => {
                    let (sid, w, h) = (r.u32()?, r.u32()? as i32, r.u32()? as i32);
                    let vmo = Vmo(m.handles.into_iter().next()?);
                    let map = vmo.map(true).ok()?;
                    return Some(Window { display, surface: sid, map, w, h, settings, focused: true });
                }
                Some(dp::THEME) => settings = Settings::parse(&r.string().unwrap_or_default()),
                _ => {}
            }
        }
    }

    pub fn palette(&self) -> Palette {
        self.settings.palette()
    }

    /// The surface's pixels (ARGB, premultiplied-free "straight" alpha as Prism expects).
    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the mapping covers w×h pixels of our own surface; Prism only reads it.
        unsafe { core::slice::from_raw_parts_mut(self.map.ptr as *mut u32, (self.w * self.h) as usize) }
    }

    /// Clear and hand out a painter for the whole surface.
    pub fn begin(&mut self) -> Buf<'_> {
        let (w, h) = (self.w, self.h);
        let px = self.pixels();
        px.fill(0);
        Buf { px, w, h }
    }

    pub fn commit(&self) {
        let m = W::new(dp::COMMIT).u32(self.surface).u32(0).u32(0).u32(self.w as u32).u32(self.h as u32).done();
        let _ = self.display.send(&m, Vec::new());
    }

    pub fn set_title(&self, t: &str) {
        let _ = self.display.send(&W::new(dp::SET_TITLE).u32(self.surface).str(t).done(), Vec::new());
    }

    pub fn notify(&self, title: &str, body: &str) {
        let _ = self.display.send(&W::new(dp::NOTIFY).str(title).str(body).done(), Vec::new());
    }

    pub fn clip_set(&self, text: &str) {
        let _ = self.display.send(&W::new(dp::CLIP_SET).str(text).done(), Vec::new());
    }

    /// Ask for the clipboard; the answer arrives as `Event::Clip`.
    pub fn clip_request(&self) {
        let _ = self.display.send(&W::new(dp::CLIP_GET).done(), Vec::new());
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let _ = self.display.send(&W::new(dp::SETTING).str(key).str(value).done(), Vec::new());
    }

    pub fn launch(&self, program: &str, arg: &str) {
        let _ = self.display.send(&W::new(dp::LAUNCH).str(program).str(arg).done(), Vec::new());
    }

    /// Wait up to `ms` for events (0 = poll). Resizes and theme changes are applied here.
    pub fn events(&mut self, ms: u64) -> Vec<Event> {
        let mut items =
            [WaitItem { handle: self.display.0.raw(), signals: SIG_READABLE | SIG_PEER_CLOSED, ..Default::default() }];
        if ms > 0 {
            let _ = lumen_rt::wait_many(&mut items, deadline_after(ms));
        }
        let mut out = Vec::new();
        loop {
            let m = match self.display.try_recv() {
                Ok(m) => m,
                Err(e) if e == lumen_rt::Error::PEER_CLOSED => {
                    out.push(Event::Close);
                    break;
                }
                Err(_) => break,
            };
            let mut r = R::new(&m.data);
            match r.u8() {
                Some(dp::KEY) => {
                    let _ = r.u32();
                    let k = Key {
                        code: r.u16().unwrap_or(0),
                        pressed: r.u8() == Some(1),
                        ch: r.u32().unwrap_or(0),
                        mods: r.u8().unwrap_or(0),
                    };
                    out.push(Event::Key(k));
                }
                Some(dp::RESIZE) => {
                    let (_sid, w, h) = (r.u32(), r.u32().unwrap_or(0) as i32, r.u32().unwrap_or(0) as i32);
                    if let Some(hd) = m.handles.into_iter().next()
                        && let Ok(map) = Vmo(hd).map(true)
                    {
                        self.map = map;
                        self.w = w;
                        self.h = h;
                        out.push(Event::Resized);
                    }
                }
                Some(dp::CLOSE) => out.push(Event::Close),
                Some(dp::FOCUS) => {
                    let _ = r.u32();
                    self.focused = r.u8() == Some(1);
                    out.push(Event::Focus(self.focused));
                }
                Some(dp::THEME) => {
                    self.settings = Settings::parse(&r.string().unwrap_or_default());
                    out.push(Event::Theme);
                }
                Some(dp::PASTE) => {
                    let _ = r.u32();
                    out.push(Event::Paste(r.string().unwrap_or_default()));
                }
                Some(dp::CLIP) => out.push(Event::Clip(r.string().unwrap_or_default())),
                _ => {}
            }
        }
        out
    }
}

// ── widgets ─────────────────────────────────────────────────────────────────

pub fn heading(b: &mut Buf, x: i32, y: i32, s: &str, p: &Palette) -> i32 {
    b.text(x, y, s, 20, Weight::Semibold, p.text)
}

pub fn label(b: &mut Buf, x: i32, y: i32, s: &str, p: &Palette) -> i32 {
    b.text(x, y, s, 13, Weight::Regular, p.text)
}

pub fn caption(b: &mut Buf, x: i32, y: i32, s: &str, p: &Palette) -> i32 {
    b.text(x, y, s, 12, Weight::Regular, p.text2)
}

pub fn button(b: &mut Buf, r: Rect, text: &str, primary: bool, focused: bool, p: &Palette) {
    b.fill(r, (r.h / 2) as f32, if primary { p.accent } else { p.tile });
    if focused {
        b.ring(r.inflate(2), 0.0, 2, p.accent);
    }
    b.text_center(r, r.y + (r.h - 16) / 2, text, 13, Weight::Semibold, if primary { p.on_accent } else { p.text });
}

/// A switch; returns its rect width.
pub fn toggle(b: &mut Buf, x: i32, y: i32, on: bool, p: &Palette) -> i32 {
    let r = Rect::new(x, y, 40, 22);
    b.fill(r, 11.0, if on { p.accent } else { p.text3.with_alpha(110) });
    let k = Rect::new(if on { x + 20 } else { x + 2 }, y + 2, 18, 18);
    b.fill(k, 9.0, Rgba::rgb(255, 255, 255));
    40
}

pub fn row(b: &mut Buf, r: Rect, text: &str, selected: bool, p: &Palette) {
    if selected {
        b.fill(r, 8.0, p.accent);
    }
    let t = face(13, Weight::Regular).ellipsize(text, r.w - 20);
    b.text(r.x + 10, r.y + (r.h - 16) / 2, &t, 13, Weight::Regular, if selected { p.on_accent } else { p.text });
}

pub fn slider(b: &mut Buf, r: Rect, value: i32, p: &Palette) {
    b.fill(r, (r.h / 2) as f32, p.tile_hi);
    let fw = (r.w * value.clamp(0, 100) / 100).max(r.h);
    b.fill(Rect::new(r.x, r.y, fw, r.h), (r.h / 2) as f32, p.accent);
}

// ── file server ─────────────────────────────────────────────────────────────

pub use lumen_proto::fs::Entry;

pub struct Fs(pub Channel);

const CHUNK: usize = 60_000;

impl Fs {
    fn call(&self, req: Vec<u8>) -> Result<Vec<u8>, String> {
        let m = self.0.call(&req, Vec::new()).map_err(|e| alloc::format!("file server: {e}"))?;
        p::result(&m.data)?;
        Ok(m.data)
    }

    /// (is_dir, size)
    pub fn stat(&self, path: &str) -> Result<(bool, u64), String> {
        let st = self.call(W::new(p::STAT).str(path).done())?;
        let mut r = p::result(&st)?;
        Ok((r.u8() == Some(1), r.u64().unwrap_or(0)))
    }

    pub fn read_dir(&self, path: &str) -> Result<Vec<Entry>, String> {
        let m = self.0.call(&W::new(p::READ_DIR).str(path).done(), Vec::new()).map_err(|e| alloc::format!("{e}"))?;
        match p::decode_entries(&m.data) {
            Some(v) => Ok(v),
            None => Err(p::result(&m.data).err().unwrap_or_else(|| "bad reply".into())),
        }
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let (dir, size) = self.stat(path)?;
        if dir {
            return Err(alloc::format!("{path}: is a directory"));
        }
        let mut out = Vec::new();
        while (out.len() as u64) < size {
            let d = self.call(W::new(p::READ).str(path).u64(out.len() as u64).u32(CHUNK as u32).done())?;
            let mut r = p::result(&d)?;
            let chunk = r.bytes().unwrap_or(&[]);
            if chunk.is_empty() {
                break;
            }
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }

    /// Replace a file's contents (chunked: the first message creates/truncates, the rest append).
    pub fn write_file(&self, path: &str, data: &[u8]) -> Result<(), String> {
        let mut chunks = data.chunks(CHUNK);
        let first = chunks.next().unwrap_or(&[]);
        self.call(W::new(p::WRITE_FILE).str(path).bytes(first).done())?;
        for c in chunks {
            self.call(W::new(p::APPEND).str(path).bytes(c).done())?;
        }
        Ok(())
    }

    pub fn mkdir(&self, path: &str) -> Result<(), String> {
        self.call(W::new(p::MKDIR).str(path).done()).map(|_| ())
    }
}

/// Standard app startup handles: 0 = display, 1 = file server, 2 = args (one message: str).
pub fn startup(s: &mut lumen_rt::Startup) -> (Channel, Fs, String) {
    let display = Channel(s.take(0));
    let fs = Fs(Channel(s.take(1)));
    let args = Channel(s.take(2));
    let arg = args.recv_until(deadline_after(200)).ok().and_then(|m| R::new(&m.data).string()).unwrap_or_default();
    (display, fs, arg)
}
