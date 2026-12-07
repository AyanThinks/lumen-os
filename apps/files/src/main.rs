//! Files: browse the file system. Up/Down select, Enter opens (folders here, files in Text),
//! Backspace goes up, typing a letter jumps to the next entry starting with it.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use lumen_rt::{Startup, println};
use lumen_ui::{Entry, Event, Fs, Glyph, Rect, Weight, Window, face, key};

lumen_rt::entry!(main);

const SIDEBAR: i32 = 150;
const ROW: i32 = 30;
const PLACES: [(&str, &str); 5] =
    [("Home", "/home"), ("Pictures", "/home/Pictures"), ("System", "/"), ("Config", "/etc"), ("Boot (FAT)", "/boot")];

struct St {
    path: String,
    entries: Vec<Entry>,
    sel: usize,
    top: usize,
    error: Option<String>,
}

fn join(dir: &str, name: &str) -> String {
    if dir == "/" { alloc::format!("/{name}") } else { alloc::format!("{dir}/{name}") }
}

fn load(fs: &Fs, st: &mut St, path: &str) {
    match fs.read_dir(path) {
        Ok(mut v) => {
            v.sort_by(|a, b| {
                b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            });
            println!("files: listing {} ({} entries)", path, v.len());
            st.path = path.into();
            st.entries = v;
            st.sel = 0;
            st.top = 0;
            st.error = None;
        }
        Err(e) => st.error = Some(e),
    }
}

fn size_text(n: u64) -> String {
    if n < 1024 {
        alloc::format!("{n} B")
    } else if n < 1024 * 1024 {
        alloc::format!("{} KB", n.div_ceil(1024))
    } else {
        alloc::format!("{}.{} MB", n / (1024 * 1024), (n % (1024 * 1024)) * 10 / (1024 * 1024))
    }
}

fn paint(win: &mut Window, st: &mut St) {
    let p = win.palette();
    let (w, h) = (win.w, win.h);
    let mut b = win.begin();
    b.fill(Rect::new(SIDEBAR, 0, 1, h), 0.0, p.hairline);
    b.text(14, 12, "Places", 11, Weight::Semibold, p.text3);
    for (i, (name, path)) in PLACES.iter().enumerate() {
        let r = Rect::new(8, 32 + i as i32 * 32, SIDEBAR - 16, 28);
        if st.path == *path {
            b.fill(r, 8.0, p.tile_hi);
        }
        b.icon(Glyph::Folder, Rect::new(r.x + 8, r.y + 6, 16, 16), p.accent);
        b.text(r.x + 32, r.y + 6, name, 13, Weight::Regular, p.text);
    }
    let x0 = SIDEBAR + 16;
    b.text(x0, 12, &st.path, 17, Weight::Semibold, p.text);
    let cols = [x0 + 28, w - 120];
    b.text(cols[0], 44, "Name", 11, Weight::Semibold, p.text3);
    b.text(cols[1], 44, "Size", 11, Weight::Semibold, p.text3);
    b.fill(Rect::new(x0, 62, w - x0 - 12, 1), 0.0, p.hairline);
    let rows = ((h - 72) / ROW).max(1) as usize;
    if st.sel < st.top {
        st.top = st.sel;
    }
    if st.sel >= st.top + rows {
        st.top = st.sel + 1 - rows;
    }
    if let Some(e) = &st.error {
        b.text(x0, 76, e, 13, Weight::Regular, p.text2);
    } else if st.entries.is_empty() {
        b.text(x0, 76, "This folder is empty", 13, Weight::Regular, p.text3);
    }
    for (i, e) in st.entries.iter().enumerate().skip(st.top).take(rows) {
        let r = Rect::new(x0 - 6, 68 + (i - st.top) as i32 * ROW, w - x0 - 6, ROW - 2);
        let sel = i == st.sel;
        if sel {
            b.fill(r, 8.0, p.accent);
        }
        let fg = if sel { p.on_accent } else { p.text };
        let g = if e.is_dir { Glyph::Folder } else { Glyph::Text };
        b.icon(
            g,
            Rect::new(x0, r.y + 6, 16, 16),
            if sel {
                p.on_accent
            } else if e.is_dir {
                p.accent
            } else {
                p.text2
            },
        );
        let name = face(13, Weight::Regular).ellipsize(&e.name, cols[1] - cols[0] - 12);
        b.text(cols[0], r.y + 6, &name, 13, Weight::Regular, fg);
        let sz = if e.is_dir { String::from("--") } else { size_text(e.size) };
        b.text(cols[1], r.y + 6, &sz, 12, Weight::Regular, if sel { p.on_accent } else { p.text2 });
    }
    win.commit();
}

fn main(mut s: Startup) -> i64 {
    let (display, fs, arg) = lumen_ui::startup(&mut s);
    let mut st = St { path: String::new(), entries: Vec::new(), sel: 0, top: 0, error: None };
    load(&fs, &mut st, if arg.is_empty() { "/" } else { &arg });
    let Some(mut win) = Window::open(display, "Files", 620, 400) else { return 1 };
    paint(&mut win, &mut st);
    loop {
        let mut redraw = false;
        for ev in win.events(1000) {
            redraw = true;
            match ev {
                Event::Close => return 0,
                Event::Key(k) if k.pressed => {
                    let ch = char::from_u32(k.ch).unwrap_or('\0');
                    let n = st.entries.len();
                    match k.code {
                        key::UP => st.sel = st.sel.saturating_sub(1),
                        key::DOWN => st.sel = (st.sel + 1).min(n.saturating_sub(1)),
                        key::HOME => st.sel = 0,
                        key::END => st.sel = n.saturating_sub(1),
                        key::ENTER => {
                            if let Some(e) = st.entries.get(st.sel) {
                                let path = join(&st.path, &e.name);
                                if e.is_dir {
                                    load(&fs, &mut st, &path);
                                } else {
                                    println!("files: open {}", path);
                                    win.launch("text", &path);
                                }
                            }
                        }
                        key::BACKSPACE => {
                            let parent = match st.path.rfind('/') {
                                Some(0) | None => String::from("/"),
                                Some(i) => String::from(&st.path[..i]),
                            };
                            load(&fs, &mut st, &parent);
                        }
                        k if (0x3B..=0x3F).contains(&k) => {
                            // F1..F5: places
                            let (_, path) = PLACES[(k - 0x3B) as usize];
                            load(&fs, &mut st, path);
                        }
                        _ if ch.is_ascii_alphanumeric() || ch == '.' => {
                            let c = ch.to_ascii_lowercase();
                            let start = st.sel + 1;
                            let hit = (0..n).map(|i| (start + i) % n.max(1)).find(|&i| {
                                st.entries[i].name.chars().next().is_some_and(|f| f.to_ascii_lowercase() == c)
                            });
                            if let Some(i) = hit {
                                st.sel = i;
                            }
                        }
                        _ => redraw = false,
                    }
                }
                _ => {}
            }
        }
        if redraw {
            paint(&mut win, &mut st);
        }
    }
}
