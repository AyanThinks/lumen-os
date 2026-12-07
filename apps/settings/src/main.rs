//! Settings: appearance, display, keyboard and about. Up/Down select a row, Enter/Space toggles,
//! Left/Right adjusts. Changes go to Prism (the settings authority), which persists them and
//! broadcasts the new theme back to every app, this one included.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::{String, ToString};

use lumen_rt::{Startup, println};
use lumen_ui::{ACCENTS, Event, Rect, Settings, Weight, Window, key};

lumen_rt::entry!(main);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Toggle,
    Slider,
    Choice,
}

struct Row {
    section: &'static str,
    key: &'static str,
    label: &'static str,
    hint: &'static str,
    kind: Kind,
}

const ROWS: [Row; 8] = [
    Row {
        section: "Appearance",
        key: "dark",
        label: "Dark mode",
        hint: "Dark glass and light text",
        kind: Kind::Toggle,
    },
    Row {
        section: "Appearance",
        key: "accent",
        label: "Accent colour",
        hint: "Used for selection and active controls",
        kind: Kind::Choice,
    },
    Row {
        section: "Appearance",
        key: "reduce_transparency",
        label: "Reduce transparency",
        hint: "Frosted-solid surfaces instead of glass",
        kind: Kind::Toggle,
    },
    Row {
        section: "Appearance",
        key: "reduce_motion",
        label: "Reduce motion",
        hint: "Cross-fades instead of springs",
        kind: Kind::Toggle,
    },
    Row {
        section: "Display",
        key: "brightness",
        label: "Brightness",
        hint: "Software dimming of the whole screen",
        kind: Kind::Slider,
    },
    Row { section: "Display", key: "night_light", label: "Night Light", hint: "Warmer colours", kind: Kind::Toggle },
    Row {
        section: "Display",
        key: "hud",
        label: "Performance HUD",
        hint: "Frame time overlay (Win+G)",
        kind: Kind::Toggle,
    },
    Row {
        section: "Keyboard",
        key: "preset",
        label: "Shortcut preset",
        hint: "Windows or macOS key layout",
        kind: Kind::Choice,
    },
];

const SECTIONS: [&str; 4] = ["Appearance", "Display", "Keyboard", "About"];
const SIDEBAR: i32 = 170;

fn value(s: &Settings, key: &str) -> String {
    let text = s.serialize();
    text.lines()
        .find_map(|l| l.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
        .unwrap_or_default()
}

fn paint(win: &mut Window, sel: usize) {
    let p = win.palette();
    let s = win.settings.clone();
    let (w, h) = (win.w, win.h);
    let mut b = win.begin();
    b.fill(Rect::new(SIDEBAR, 0, 1, h), 0.0, p.hairline);
    let cur = ROWS.get(sel).map_or("About", |r| r.section);
    for (i, name) in SECTIONS.iter().enumerate() {
        let r = Rect::new(10, 14 + i as i32 * 36, SIDEBAR - 20, 30);
        if *name == cur {
            b.fill(r, 8.0, p.tile_hi);
        }
        b.text(r.x + 12, r.y + 7, name, 13, if *name == cur { Weight::Semibold } else { Weight::Regular }, p.text);
    }
    let x0 = SIDEBAR + 20;
    let mut y = 14;
    let mut last = "";
    for (i, row) in ROWS.iter().enumerate() {
        if row.section != last {
            last = row.section;
            b.text(x0, y + 4, row.section, 17, Weight::Semibold, p.text);
            y += 32;
        }
        let r = Rect::new(x0 - 8, y, w - x0 - 8, 44);
        if i == sel {
            b.fill(r, 10.0, p.tile_hi);
            b.ring(r, 10.0, 1, p.accent);
        }
        b.text(x0 + 4, y + 5, row.label, 13, Weight::Semibold, p.text);
        b.text(x0 + 4, y + 24, row.hint, 11, Weight::Regular, p.text2);
        let v = value(&s, row.key);
        let rx = r.right() - 16;
        match row.kind {
            Kind::Toggle => {
                lumen_ui::toggle(&mut b, rx - 40, y + 11, v == "1", &p);
            }
            Kind::Slider => {
                let n: i32 = v.parse().unwrap_or(100);
                lumen_ui::slider(&mut b, Rect::new(rx - 160, y + 17, 120, 10), n, &p);
                b.text(rx - 32, y + 13, &alloc::format!("{n}%"), 12, Weight::Regular, p.text2);
            }
            Kind::Choice => {
                if row.key == "accent" {
                    let n = ACCENTS.len() as i32;
                    for (k, a) in ACCENTS.iter().enumerate() {
                        let c = Rect::new(rx - 26 * (n - k as i32), y + 11, 20, 20);
                        b.fill(c, 10.0, a.color);
                        if k == s.accent {
                            b.ring(c.inflate(2), 12.0, 2, p.text);
                        }
                    }
                } else {
                    let t = if v == "macos" { "macOS" } else { "Windows" };
                    let tw = lumen_ui::face(13, Weight::Semibold).measure(t);
                    b.text(rx - tw, y + 13, t, 13, Weight::Semibold, p.accent);
                }
            }
        }
        y += 50;
    }
    if y + 60 < h {
        b.text(x0, y + 8, "About", 17, Weight::Semibold, p.text);
        b.text(
            x0,
            y + 36,
            "Lumen 0.4 (Phase 4) · capability microkernel · Prism compositor",
            12,
            Weight::Regular,
            p.text2,
        );
    }
    win.commit();
}

fn main(mut s: Startup) -> i64 {
    let (display, _fs, _arg) = lumen_ui::startup(&mut s);
    let Some(mut win) = Window::open(display, "Settings", 640, 520) else { return 1 };
    let mut sel = 0usize;
    paint(&mut win, sel);
    loop {
        let mut redraw = false;
        for ev in win.events(1000) {
            redraw = true;
            match ev {
                Event::Close => return 0,
                Event::Key(k) if k.pressed => {
                    let row = &ROWS[sel];
                    let cur = value(&win.settings, row.key);
                    let set = |v: String| {
                        println!("settings: {}={}", row.key, v);
                        win.set_setting(row.key, &v);
                    };
                    match k.code {
                        key::UP => sel = sel.saturating_sub(1),
                        key::DOWN => sel = (sel + 1).min(ROWS.len() - 1),
                        0x39 | key::ENTER if row.kind == Kind::Toggle => {
                            set(String::from(if cur == "1" { "0" } else { "1" }));
                        }
                        key::LEFT | key::RIGHT | key::ENTER | 0x39 => {
                            let d: i32 = if k.code == key::LEFT { -1 } else { 1 };
                            match row.key {
                                "brightness" => {
                                    let n: i32 = cur.parse().unwrap_or(100);
                                    set(((n + 10 * d).clamp(10, 100)).to_string());
                                }
                                "accent" => {
                                    let n: i32 = cur.parse().unwrap_or(0);
                                    set(((n + d).rem_euclid(ACCENTS.len() as i32)).to_string());
                                }
                                "preset" => set(String::from(if cur == "macos" { "windows" } else { "macos" })),
                                _ if row.kind == Kind::Toggle => set(String::from(if cur == "1" { "0" } else { "1" })),
                                _ => {}
                            }
                        }
                        _ => redraw = false,
                    }
                }
                _ => {}
            }
        }
        if redraw {
            paint(&mut win, sel);
        }
    }
}
