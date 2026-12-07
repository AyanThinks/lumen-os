//! Hello: a sample app delivered only as a signed package (see `pkg`).
#![no_std]
#![no_main]

extern crate alloc;

use lumen_rt::{Startup, println};
use lumen_ui::{Event, Glyph, Rect, Weight, Window};

lumen_rt::entry!(main);

fn main(mut s: Startup) -> i64 {
    let (display, fs, _arg) = lumen_ui::startup(&mut s);
    let manifest = fs.read_file("/apps/hello/manifest").unwrap_or_default();
    let text = alloc::string::String::from_utf8_lossy(&manifest).into_owned();
    let version = text.lines().find_map(|l| l.strip_prefix("version=")).unwrap_or("?");
    let version = alloc::string::String::from(version);
    println!("hello: running version {}", version);
    let Some(mut win) = Window::open(display, "Hello", 360, 180) else { return 1 };
    loop {
        let p = win.palette();
        let mut b = win.begin();
        b.fill(Rect::new(20, 24, 56, 56), 16.0, p.accent);
        b.icon(Glyph::Plus, Rect::new(36, 40, 24, 24), p.on_accent);
        b.text(92, 26, "Hello from a package", 17, Weight::Semibold, p.text);
        b.text(92, 52, &alloc::format!("Version {version} · signed .lpk"), 13, Weight::Regular, p.text2);
        b.text(20, 110, "Installed with `pkg install`, launched with `open hello`.", 12, Weight::Regular, p.text3);
        win.commit();
        for ev in win.events(5000) {
            if ev == Event::Close {
                return 0;
            }
        }
    }
}
