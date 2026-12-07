//! Lumen IPC protocols.
//!
//! Every message is a tag byte followed by little-endian fields, encoded with [`W`] and decoded
//! with [`R`]. Decoding is total: malformed input yields `None`, never a panic, because every
//! service treats its peers as untrusted.
#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Message writer.
#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    pub fn new(tag: u8) -> W {
        W(alloc::vec![tag])
    }
    pub fn u8(mut self, v: u8) -> W {
        self.0.push(v);
        self
    }
    pub fn u16(mut self, v: u16) -> W {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u32(mut self, v: u32) -> W {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(mut self, v: u64) -> W {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn bytes(mut self, b: &[u8]) -> W {
        self = self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
        self
    }
    pub fn str(self, s: &str) -> W {
        self.bytes(s.as_bytes())
    }
    pub fn done(self) -> Vec<u8> {
        self.0
    }
}

/// Message reader.
pub struct R<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> R<'a> {
    pub fn new(b: &'a [u8]) -> R<'a> {
        R { b, i: 0 }
    }
    pub fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(s)
    }
    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub fn string(&mut self) -> Option<String> {
        core::str::from_utf8(self.bytes()?).ok().map(String::from)
    }
    pub fn end(&self) -> bool {
        self.i == self.b.len()
    }
}

/// Block devices (fsd ↔ disk driver). Data moves through a shared, physically contiguous VMO
/// that the client hands over once with `ATTACH`; requests name an offset in it.
pub mod blk {
    pub const ATTACH: u8 = 1; // + handle: shared buffer VMO
    pub const INFO: u8 = 2; // → OK u64 sectors, u32 sector_size, u8 read_only
    pub const READ: u8 = 3; // u64 lba, u32 sectors, u32 buffer offset
    pub const WRITE: u8 = 4; // u64 lba, u32 sectors, u32 buffer offset
    pub const FLUSH: u8 = 5;
    pub const OK: u8 = 0;
    pub const ERR: u8 = 1;
    /// Shared buffer size the client must provide.
    pub const BUFFER: usize = 256 * 1024;
}

/// Filesystem service (clients ↔ fsd). Path-based and stateless.
pub mod fs {
    use super::*;

    pub const STAT: u8 = 1;
    pub const READ_DIR: u8 = 2;
    pub const READ: u8 = 3; // path, u64 off, u32 len
    pub const WRITE: u8 = 4; // path, u64 off, bytes
    pub const WRITE_FILE: u8 = 5; // path, bytes
    pub const MKDIR: u8 = 6;
    pub const REMOVE: u8 = 7;
    pub const RENAME: u8 = 8; // from, to
    pub const TRUNCATE: u8 = 9; // path, u64
    pub const SNAP_CREATE: u8 = 10;
    pub const SNAP_DELETE: u8 = 11;
    pub const SNAP_ROLLBACK: u8 = 12;
    pub const SNAP_LIST: u8 = 13;
    pub const STATFS: u8 = 14;
    pub const FSCK: u8 = 15;
    pub const APPEND: u8 = 16; // path, bytes

    pub const OK: u8 = 0;
    pub const ERR: u8 = 1; // + string message

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Entry {
        pub name: String,
        pub is_dir: bool,
        pub size: u64,
    }

    pub fn encode_entries(e: &[Entry]) -> Vec<u8> {
        let mut w = W::new(OK).u32(e.len() as u32);
        for x in e {
            w = w.str(&x.name).u8(x.is_dir as u8).u64(x.size);
        }
        w.done()
    }

    pub fn decode_entries(b: &[u8]) -> Option<Vec<Entry>> {
        let mut r = R::new(b);
        if r.u8()? != OK {
            return None;
        }
        let n = r.u32()? as usize;
        let mut v = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            v.push(Entry { name: r.string()?, is_dir: r.u8()? != 0, size: r.u64()? });
        }
        Some(v)
    }

    pub fn err(msg: &str) -> Vec<u8> {
        W::new(ERR).str(msg).done()
    }

    /// Split a reply into Ok(payload reader) or Err(message).
    pub fn result(b: &[u8]) -> Result<R<'_>, String> {
        let mut r = R::new(b);
        match r.u8() {
            Some(OK) => Ok(r),
            Some(ERR) => Err(r.string().unwrap_or_else(|| "error".into())),
            _ => Err("malformed reply".into()),
        }
    }
}

/// Keyboard events (input driver → terminal / compositor).
pub mod input {
    use super::*;

    pub const KEY: u8 = 1;
    pub const POINTER: u8 = 2;

    pub const MOD_SHIFT: u8 = 1;
    pub const MOD_CTRL: u8 = 2;
    pub const MOD_ALT: u8 = 4;
    pub const MOD_SUPER: u8 = 8;

    /// Non-character keys (`ch == 0`).
    pub mod key {
        pub const ENTER: u16 = 0x1C;
        pub const BACKSPACE: u16 = 0x0E;
        pub const TAB: u16 = 0x0F;
        pub const ESC: u16 = 0x01;
        pub const UP: u16 = 0xE048;
        pub const DOWN: u16 = 0xE050;
        pub const LEFT: u16 = 0xE04B;
        pub const RIGHT: u16 = 0xE04D;
        pub const HOME: u16 = 0xE047;
        pub const END: u16 = 0xE04F;
        pub const DELETE: u16 = 0xE053;
        pub const PAGE_UP: u16 = 0xE049;
        pub const PAGE_DOWN: u16 = 0xE051;
        pub const SUPER: u16 = 0xE05B;
        pub const F1: u16 = 0x3B;
        pub const F4: u16 = 0x3E;
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Key {
        /// Scancode set 1 make code (E0-prefixed codes as 0xE0xx).
        pub code: u16,
        pub pressed: bool,
        /// Unicode scalar for printable keys under the current layout and modifiers, else 0.
        pub ch: u32,
        pub mods: u8,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Pointer {
        pub dx: i16,
        pub dy: i16,
        pub buttons: u8,
        pub wheel: i8,
    }

    pub fn encode_key(k: &Key) -> Vec<u8> {
        W::new(KEY).u16(k.code).u8(k.pressed as u8).u32(k.ch).u8(k.mods).done()
    }

    pub fn encode_pointer(p: &Pointer) -> Vec<u8> {
        W::new(POINTER).u16(p.dx as u16).u16(p.dy as u16).u8(p.buttons).u8(p.wheel as u8).done()
    }

    pub enum Event {
        Key(Key),
        Pointer(Pointer),
    }

    pub fn decode(b: &[u8]) -> Option<Event> {
        let mut r = R::new(b);
        match r.u8()? {
            KEY => Some(Event::Key(Key { code: r.u16()?, pressed: r.u8()? != 0, ch: r.u32()?, mods: r.u8()? })),
            POINTER => Some(Event::Pointer(Pointer {
                dx: r.u16()? as i16,
                dy: r.u16()? as i16,
                buttons: r.u8()?,
                wheel: r.u8()? as i8,
            })),
            _ => None,
        }
    }
}

/// Terminal ↔ shell.
pub mod console {
    pub const OUTPUT: u8 = 1; // sh → term: string
    pub const CLEAR: u8 = 2; // sh → term
    pub const LINE: u8 = 3; // term → sh: string (one input line)
    pub const PROMPT: u8 = 4; // sh → term: string (prompt; also marks "ready for input")
}

/// Display protocol (clients ↔ Prism). Surfaces are shared-memory ARGB buffers (0xAARRGGBB,
/// non-premultiplied) that Prism allocates and both sides map; window chrome is drawn by Prism.
pub mod display {
    // client → Prism
    pub const CREATE: u8 = 1; // str title, u32 w, u32 h → SURFACE
    pub const COMMIT: u8 = 2; // u32 surface, i32 x, i32 y, i32 w, i32 h (damage, content coords)
    pub const DESTROY: u8 = 3; // u32 surface
    pub const SET_TITLE: u8 = 4; // u32 surface, str
    // Prism → client
    pub const SURFACE: u8 = 20; // u32 surface, u32 w, u32 h + handle: buffer VMO
    pub const KEY: u8 = 21; // u32 surface, then input::Key fields (u16 code, u8 pressed, u32 ch, u8 mods)
    pub const RESIZE: u8 = 22; // u32 surface, u32 w, u32 h + handle: new buffer VMO
    pub const CLOSE: u8 = 23; // u32 surface
    pub const FOCUS: u8 = 24; // u32 surface, u8 focused
    // Phase 4 shell services (client → server)
    pub const NOTIFY: u8 = 5; // str title, str body
    pub const CLIP_SET: u8 = 6; // str text
    pub const CLIP_GET: u8 = 7; // → CLIP
    pub const SETTING: u8 = 8; // str key, str value (Settings app; Prism validates)
    pub const LAUNCH: u8 = 9; // str program, str arg (Prism decides, init spawns)
    // (server → client)
    pub const THEME: u8 = 25; // str settings text (key=value lines)
    pub const PASTE: u8 = 26; // u32 surface, str text (clipboard history)
    pub const CLIP: u8 = 27; // str text (reply to CLIP_GET; empty if none)
}

/// Control requests to init (from the shell and fsd).
pub mod init {
    pub const PS: u8 = 1; // → OK string table
    pub const CRASH: u8 = 2; // service name → OK string
    pub const POWEROFF: u8 = 3;
    pub const RECONNECT_DISK: u8 = 4; // u32 disk index → OK + handle (new driver channel)
    pub const SELFTEST: u8 = 5; // → OK string
    pub const LAUNCH: u8 = 6; // prism → init: str program, str arg (no reply)
    pub const SPAWN: u8 = 7; // sh → init: str kind (win|linux), str path, str cmdline + handle: output channel
    pub const OK: u8 = 0;
    pub const ERR: u8 = 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_truncation() {
        let m = W::new(7).u8(1).u16(2).u32(3).u64(4).str("héllo").bytes(&[9, 9]).done();
        let mut r = R::new(&m);
        assert_eq!(r.u8(), Some(7));
        assert_eq!((r.u8(), r.u16(), r.u32(), r.u64()), (Some(1), Some(2), Some(3), Some(4)));
        assert_eq!(r.string().as_deref(), Some("héllo"));
        assert_eq!(r.bytes(), Some(&[9u8, 9][..]));
        assert!(r.end());
        for cut in 0..m.len() {
            let mut r = R::new(&m[..cut]);
            let ok = (|| {
                r.u8()?;
                r.u8()?;
                r.u16()?;
                r.u32()?;
                r.u64()?;
                r.string()?;
                r.bytes()
            })();
            assert!(ok.is_none(), "truncated message at {cut} decoded");
        }
    }

    #[test]
    fn huge_length_is_rejected() {
        let m = W::new(1).u32(u32::MAX).done();
        let mut r = R::new(&m);
        r.u8();
        assert!(r.bytes().is_none());
    }

    #[test]
    fn entries_and_events() {
        let e = alloc::vec![
            fs::Entry { name: "a".into(), is_dir: true, size: 0 },
            fs::Entry { name: "b.txt".into(), is_dir: false, size: 42 }
        ];
        assert_eq!(fs::decode_entries(&fs::encode_entries(&e)), Some(e));
        let k = input::Key { code: input::key::ENTER, pressed: true, ch: '\n' as u32, mods: input::MOD_SHIFT };
        match input::decode(&input::encode_key(&k)) {
            Some(input::Event::Key(k2)) => assert_eq!(k, k2),
            _ => panic!(),
        }
        assert!(fs::result(&fs::err("nope")).is_err());
    }
}
