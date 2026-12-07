//! COM1 16550 UART: the kernel log (polled TX, polled RX for the test harness handshake).

use core::fmt::{self, Write};

use crate::arch::cpu::{inb, outb};
use crate::sync::IrqLock;

const COM1: u16 = 0x3F8;

pub struct Uart;

pub static SERIAL: IrqLock<Uart> = IrqLock::new(Uart);

impl Uart {
    fn put(&mut self, b: u8) {
        while inb(COM1 + 5) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        outb(COM1, b);
    }
}

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                self.put(b'\r');
            }
            self.put(b);
        }
        Ok(())
    }
}

pub fn init() {
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x80);
    outb(COM1, 0x01); // 115200 baud
    outb(COM1 + 1, 0x00);
    outb(COM1 + 3, 0x03); // 8N1
    outb(COM1 + 2, 0xC7);
    outb(COM1 + 4, 0x03);
}

/// Non-blocking read of one received byte.
pub fn try_read() -> Option<u8> {
    if inb(COM1 + 5) & 1 != 0 { Some(inb(COM1)) } else { None }
}

pub fn _print(args: fmt::Arguments) {
    let _ = SERIAL.lock().write_fmt(args);
}

#[macro_export]
macro_rules! kprint {
    ($($t:tt)*) => { $crate::serial::_print(format_args!($($t)*)) };
}

#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($t:tt)*) => { $crate::serial::_print(format_args!("{}\n", format_args!($($t)*))) };
}
