//! Calculator: type an expression (digits, + - * / % ( ) .), Enter or = evaluates.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;

use lumen_rt::{Startup, println};
use lumen_ui::{Event, Rect, Weight, Window, expr, face, key};

lumen_rt::entry!(main);

const KEYS: [[&str; 4]; 5] =
    [["C", "(", ")", "/"], ["7", "8", "9", "*"], ["4", "5", "6", "-"], ["1", "2", "3", "+"], ["0", ".", "%", "="]];

struct Calc {
    input: String,
    shown: String,
    error: bool,
    last_key: Option<char>,
    history: Option<String>,
}

fn paint(win: &mut Window, c: &Calc) {
    let p = win.palette();
    let (w, h) = (win.w, win.h);
    let mut b = win.begin();
    // Display.
    if let Some(hst) = &c.history {
        let f = face(13, Weight::Regular);
        let t = f.ellipsize(hst, w - 32);
        b.text(w - 16 - f.measure(&t), 14, &t, 13, Weight::Regular, p.text2);
    }
    let big = if c.shown.len() > 12 { 26 } else { 34 };
    let f = face(big, Weight::Semibold);
    let t = f.ellipsize(&c.shown, w - 32);
    b.text(w - 16 - f.measure(&t), 38, &t, big, Weight::Semibold, if c.error { p.text2 } else { p.text });
    // Keypad (visual; keyboard drives it).
    let top = 96;
    let (kw, kh) = ((w - 16 - 3 * 8) / 4, (h - top - 12 - 4 * 8) / 5);
    for (ry, rowk) in KEYS.iter().enumerate() {
        for (rx, k) in rowk.iter().enumerate() {
            let r = Rect::new(8 + rx as i32 * (kw + 8), top + ry as i32 * (kh + 8), kw, kh);
            let op = rx == 3 || ry == 0;
            let hit = c.last_key.is_some_and(|l| k.starts_with(l));
            let fill = if *k == "=" || hit {
                p.accent
            } else if op {
                p.tile_hi
            } else {
                p.tile
            };
            b.fill(r, 14.0, fill);
            let fg = if *k == "=" || hit { p.on_accent } else { p.text };
            b.text_center(r, r.y + (r.h - 22) / 2, k, 17, Weight::Semibold, fg);
        }
    }
    win.commit();
}

fn main(mut s: Startup) -> i64 {
    let (display, _fs, _arg) = lumen_ui::startup(&mut s);
    let Some(mut win) = Window::open(display, "Calculator", 300, 420) else { return 1 };
    let mut c = Calc { input: String::new(), shown: String::from("0"), error: false, last_key: None, history: None };
    println!("calc: ready");
    paint(&mut win, &c);
    loop {
        let mut dirty = false;
        for ev in win.events(1000) {
            match ev {
                Event::Close => return 0,
                Event::Key(k) if k.pressed => {
                    let ch = char::from_u32(k.ch).unwrap_or('\0');
                    dirty = true;
                    c.last_key = Some(ch);
                    match (ch, k.code) {
                        ('=', _) | (_, key::ENTER) => {
                            let src = c.input.clone();
                            match expr::eval(&src) {
                                Ok(v) => {
                                    let out = expr::format(v);
                                    println!("calc: {} = {}", src, out);
                                    c.history = Some(alloc::format!("{src} ="));
                                    c.shown = out.clone();
                                    c.input = out;
                                    c.error = false;
                                }
                                Err(e) => {
                                    println!("calc: {} -> error: {}", src, e);
                                    c.shown = String::from(e);
                                    c.error = true;
                                }
                            }
                            c.last_key = Some('=');
                        }
                        (_, key::ESC) | ('c' | 'C', _) => {
                            c.input.clear();
                            c.shown = String::from("0");
                            c.history = None;
                            c.error = false;
                            c.last_key = Some('C');
                        }
                        (_, key::BACKSPACE) => {
                            c.input.pop();
                            c.shown = if c.input.is_empty() { String::from("0") } else { c.input.clone() };
                        }
                        (ch, _) if "0123456789.+-*/%()x".contains(ch) && ch != '\0' && c.input.len() < 64 => {
                            if c.error {
                                c.input.clear();
                                c.error = false;
                            }
                            c.input.push(ch);
                            c.shown = c.input.clone();
                        }
                        _ => dirty = false,
                    }
                }
                Event::Resized | Event::Theme => dirty = true,
                _ => {}
            }
        }
        if dirty {
            paint(&mut win, &c);
        }
    }
}
