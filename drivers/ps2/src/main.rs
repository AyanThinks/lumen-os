//! PS/2 keyboard driver (user space).
//!
//! Capabilities received from init: the data port (0x60), the status/command port (0x64), the
//! keyboard IRQ (ISA IRQ 1 via the IOAPIC) and a channel to the input consumer. Nothing else:
//! a bug here cannot touch any other device or any memory but its own.
#![no_std]
#![no_main]

extern crate alloc;

use lumen_proto::input::{self, Key, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER};
use lumen_rt::{Channel, FOREVER, IoPorts, Irq, Startup, println};

lumen_rt::entry!(main);

struct Ctrl {
    data: IoPorts,
    cmd: IoPorts,
}

impl Ctrl {
    fn wait_write(&self) {
        for _ in 0..100_000 {
            if self.cmd.inb(0x64) & 2 == 0 {
                return;
            }
        }
    }
    fn command(&self, c: u8) {
        self.wait_write();
        self.cmd.outb(0x64, c);
    }
    fn write_data(&self, v: u8) {
        self.wait_write();
        self.data.outb(0x60, v);
    }
    fn read_data(&self) -> Option<u8> {
        for _ in 0..100_000 {
            if self.cmd.inb(0x64) & 1 != 0 {
                return Some(self.data.inb(0x60));
            }
        }
        None
    }
    fn flush(&self) {
        while self.cmd.inb(0x64) & 1 != 0 {
            self.data.inb(0x60);
        }
    }
}

/// US layout, scancode set 1 make codes 0x00..0x3A: (normal, shifted).
const KEYMAP: [(u8, u8); 0x3A] = [
    (0, 0),
    (27, 27),
    (b'1', b'!'),
    (b'2', b'@'),
    (b'3', b'#'),
    (b'4', b'$'),
    (b'5', b'%'),
    (b'6', b'^'),
    (b'7', b'&'),
    (b'8', b'*'),
    (b'9', b'('),
    (b'0', b')'),
    (b'-', b'_'),
    (b'=', b'+'),
    (8, 8),
    (b'\t', b'\t'),
    (b'q', b'Q'),
    (b'w', b'W'),
    (b'e', b'E'),
    (b'r', b'R'),
    (b't', b'T'),
    (b'y', b'Y'),
    (b'u', b'U'),
    (b'i', b'I'),
    (b'o', b'O'),
    (b'p', b'P'),
    (b'[', b'{'),
    (b']', b'}'),
    (b'\n', b'\n'),
    (0, 0),
    (b'a', b'A'),
    (b's', b'S'),
    (b'd', b'D'),
    (b'f', b'F'),
    (b'g', b'G'),
    (b'h', b'H'),
    (b'j', b'J'),
    (b'k', b'K'),
    (b'l', b'L'),
    (b';', b':'),
    (b'\'', b'"'),
    (b'`', b'~'),
    (0, 0),
    (b'\\', b'|'),
    (b'z', b'Z'),
    (b'x', b'X'),
    (b'c', b'C'),
    (b'v', b'V'),
    (b'b', b'B'),
    (b'n', b'N'),
    (b'm', b'M'),
    (b',', b'<'),
    (b'.', b'>'),
    (b'/', b'?'),
    (0, 0),
    (b'*', b'*'),
    (0, 0),
    (b' ', b' '),
];

#[derive(Default)]
struct Decoder {
    e0: bool,
    shift: bool,
    ctrl: bool,
    alt: bool,
    super_: bool,
    caps: bool,
}

impl Decoder {
    fn feed(&mut self, b: u8) -> Option<Key> {
        if b == 0xE0 {
            self.e0 = true;
            return None;
        }
        let pressed = b & 0x80 == 0;
        let make = b & 0x7F;
        let code = if core::mem::take(&mut self.e0) { 0xE000 | make as u16 } else { make as u16 };
        match code {
            0x2A | 0x36 => self.shift = pressed,
            0x1D | 0xE01D => self.ctrl = pressed,
            0x38 | 0xE038 => self.alt = pressed,
            0xE05B | 0xE05C => self.super_ = pressed,
            0x3A if pressed => self.caps = !self.caps,
            _ => {}
        }
        let mods = (self.shift as u8 * MOD_SHIFT)
            | (self.ctrl as u8 * MOD_CTRL)
            | (self.alt as u8 * MOD_ALT)
            | (self.super_ as u8 * MOD_SUPER);
        let ch = match KEYMAP.get(code as usize) {
            Some(&(n, s)) if code < 0x100 && n != 0 => {
                let letter = n.is_ascii_lowercase();
                let up = self.shift ^ (self.caps && letter);
                let c = if up { s } else { n };
                if self.ctrl && letter { (c & 0x1F) as u32 } else { c as u32 }
            }
            _ => 0,
        };
        Some(Key { code, pressed, ch, mods })
    }
}

fn main(mut s: Startup) -> i64 {
    let ctrl = Ctrl { data: IoPorts(s.take(0)), cmd: IoPorts(s.take(1)) };
    let irq = Irq(s.take(2));
    let out = Channel(s.take(3));

    // Initialise the i8042: ports off, flush, IRQ1 on (keep translation to set 1), port 1 on.
    ctrl.command(0xAD);
    ctrl.command(0xA7);
    ctrl.flush();
    ctrl.command(0x20);
    let cfg = ctrl.read_data().unwrap_or(0x45);
    ctrl.command(0x60);
    ctrl.write_data((cfg | 0x01 | 0x40) & !0x02 & !0x10);
    ctrl.command(0xAE);
    ctrl.write_data(0xF4); // keyboard: enable scanning
    let _ack = ctrl.read_data();
    ctrl.flush();
    irq.ack();
    println!("ps2: keyboard ready (config {:#04x})", cfg);

    let mut dec = Decoder::default();
    loop {
        if irq.wait(FOREVER).is_err() {
            return 1;
        }
        while ctrl.cmd.inb(0x64) & 1 != 0 {
            let b = ctrl.data.inb(0x60);
            if let Some(k) = dec.feed(b)
                && out.send(&input::encode_key(&k), alloc::vec::Vec::new()).is_err()
            {
                println!("ps2: consumer gone, exiting");
                return 0;
            }
        }
        irq.ack();
    }
}
