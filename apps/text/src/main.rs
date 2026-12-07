//! Text: a plain-text editor. Arg = file path. Ctrl+S saves; Ctrl+C copies the current line;
//! Ctrl+V pastes; clipboard history (Win+V) pastes too.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use lumen_rt::{Startup, println};
use lumen_ui::{Event, Fs, MOD_CTRL, Rect, Weight, Window, face, key};

lumen_rt::entry!(main);

const LINE_H: i32 = 20;
const PAD: i32 = 14;
const STATUS_H: i32 = 28;

struct Ed {
    path: String,
    lines: Vec<String>,
    row: usize,
    col: usize,
    top: usize,
    dirty: bool,
    status: String,
}

impl Ed {
    fn text(&self) -> String {
        self.lines.join("\n")
    }

    fn insert(&mut self, s: &str) {
        for (i, part) in s.split('\n').enumerate() {
            if i > 0 {
                self.newline();
            }
            let line = &mut self.lines[self.row];
            let at = line.char_indices().nth(self.col).map_or(line.len(), |(b, _)| b);
            line.insert_str(at, part);
            self.col += part.chars().count();
        }
        self.dirty = true;
    }

    fn newline(&mut self) {
        let line = &mut self.lines[self.row];
        let at = line.char_indices().nth(self.col).map_or(line.len(), |(b, _)| b);
        let rest = line.split_off(at);
        self.row += 1;
        self.lines.insert(self.row, rest);
        self.col = 0;
        self.dirty = true;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            let line = &mut self.lines[self.row];
            let (b, _) = line.char_indices().nth(self.col - 1).unwrap_or((0, ' '));
            line.remove(b);
            self.col -= 1;
        } else if self.row > 0 {
            let cur = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.lines[self.row].chars().count();
            self.lines[self.row].push_str(&cur);
        } else {
            return;
        }
        self.dirty = true;
    }

    fn len(&self, r: usize) -> usize {
        self.lines[r].chars().count()
    }
}

fn title(e: &Ed) -> String {
    let name = e.path.rsplit('/').next().unwrap_or("Untitled");
    alloc::format!("Text - {}{}", if e.path.is_empty() { "Untitled" } else { name }, if e.dirty { " *" } else { "" })
}

fn paint(win: &mut Window, e: &mut Ed) {
    let p = win.palette();
    let (w, h) = (win.w, win.h);
    let rows = ((h - STATUS_H - PAD) / LINE_H).max(1) as usize;
    if e.row < e.top {
        e.top = e.row;
    }
    if e.row >= e.top + rows {
        e.top = e.row + 1 - rows;
    }
    let f = face(13, Weight::Regular);
    let mut b = win.begin();
    for (i, line) in e.lines.iter().enumerate().skip(e.top).take(rows) {
        let y = PAD / 2 + (i - e.top) as i32 * LINE_H;
        b.text(PAD, y, line, 13, Weight::Regular, p.text);
        if i == e.row {
            let pre: String = line.chars().take(e.col).collect();
            let x = PAD + f.measure(&pre);
            b.fill(Rect::new(x, y, 2, LINE_H - 2), 1.0, p.accent);
        }
    }
    b.fill(Rect::new(0, h - STATUS_H, w, 1), 0.0, p.hairline);
    let pos = alloc::format!("Ln {}, Col {}  ·  {} lines", e.row + 1, e.col + 1, e.lines.len());
    b.text(PAD, h - STATUS_H + 7, &pos, 12, Weight::Regular, p.text2);
    let st = face(12, Weight::Regular).ellipsize(&e.status, w / 2);
    let sw = face(12, Weight::Regular).measure(&st);
    b.text(w - PAD - sw, h - STATUS_H + 7, &st, 12, Weight::Regular, p.text2);
    win.commit();
}

fn main(mut s: Startup) -> i64 {
    let (display, fs, path) = lumen_ui::startup(&mut s);
    let (lines, status) = if path.is_empty() {
        (alloc::vec![String::new()], String::from("New file"))
    } else {
        match fs.read_file(&path) {
            Ok(d) => {
                let t = String::from_utf8_lossy(&d).into_owned();
                (t.split('\n').map(String::from).collect(), alloc::format!("{} bytes", d.len()))
            }
            Err(e) => (alloc::vec![String::new()], e),
        }
    };
    let mut e = Ed { path, lines, row: 0, col: 0, top: 0, dirty: false, status };
    let Some(mut win) = Window::open(display, &title(&e), 640, 420) else { return 1 };
    println!("text: opened '{}' ({} lines)", e.path, e.lines.len());
    paint(&mut win, &mut e);
    let fs: Fs = fs;
    loop {
        let was_dirty = e.dirty;
        let mut redraw = false;
        for ev in win.events(1000) {
            redraw = true;
            match ev {
                Event::Close => return 0,
                Event::Key(k) if k.pressed => {
                    let ch = char::from_u32(k.ch).unwrap_or('\0');
                    let ctrl = k.mods & MOD_CTRL != 0;
                    match k.code {
                        0x1F if ctrl => {
                            // Ctrl+S
                            if e.path.is_empty() {
                                e.status = String::from("No file name (open a file from Files)");
                            } else {
                                let t = e.text();
                                match fs.write_file(&e.path, t.as_bytes()) {
                                    Ok(()) => {
                                        e.dirty = false;
                                        e.status = alloc::format!("Saved {} bytes", t.len());
                                        println!("text: saved {} ({} bytes)", e.path, t.len());
                                    }
                                    Err(err) => e.status = err,
                                }
                            }
                        }
                        0x2E if ctrl => {
                            // Ctrl+C: copy the current line (no selection model yet)
                            win.clip_set(&e.lines[e.row].clone());
                            e.status = String::from("Copied line");
                        }
                        0x2F if ctrl => win.clip_request(),
                        key::ENTER => e.newline(),
                        key::BACKSPACE => e.backspace(),
                        key::DELETE => {
                            if e.col < e.len(e.row) || e.row + 1 < e.lines.len() {
                                if e.col < e.len(e.row) {
                                    e.col += 1;
                                } else {
                                    e.row += 1;
                                    e.col = 0;
                                }
                                e.backspace();
                            }
                        }
                        key::LEFT => {
                            if e.col > 0 {
                                e.col -= 1;
                            } else if e.row > 0 {
                                e.row -= 1;
                                e.col = e.len(e.row);
                            }
                        }
                        key::RIGHT => {
                            if e.col < e.len(e.row) {
                                e.col += 1;
                            } else if e.row + 1 < e.lines.len() {
                                e.row += 1;
                                e.col = 0;
                            }
                        }
                        key::UP if e.row > 0 => {
                            e.row -= 1;
                            e.col = e.col.min(e.len(e.row));
                        }
                        key::DOWN if e.row + 1 < e.lines.len() => {
                            e.row += 1;
                            e.col = e.col.min(e.len(e.row));
                        }
                        key::HOME => e.col = 0,
                        key::END => e.col = e.len(e.row),
                        key::TAB => e.insert("    "),
                        _ if !ctrl && (' '..='~').contains(&ch) => e.insert(ch.encode_utf8(&mut [0; 4])),
                        _ => redraw = false,
                    }
                }
                Event::Paste(t) | Event::Clip(t) => e.insert(&t),
                _ => {}
            }
        }
        if was_dirty != e.dirty {
            win.set_title(&title(&e));
        }
        if redraw {
            paint(&mut win, &mut e);
        }
    }
}
