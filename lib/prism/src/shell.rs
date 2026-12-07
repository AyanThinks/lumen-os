//! Desktop shell state, layout and painting (docs/02 Start, docs/03 Control Center, docs/04 tray).
//!
//! Everything here paints into ARGB overlay buffers in panel-local coordinates; `lib.rs` owns the
//! glass behind the panels, input routing and composition.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use lumen_font::{Weight, face};
use lumen_glass::tokens::*;
use lumen_glass::{Rect, Rgba};
use lumen_shortcuts::Preset;

use crate::controls::{self, App, Info, Kind, Size, Tile};
use crate::icons;

// ── settings ────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub dark: bool,
    pub accent: usize,
    pub reduce_transparency: bool,
    pub reduce_motion: bool,
    pub brightness: u8,
    pub night_light: bool,
    pub bluetooth: bool,
    pub share: bool,
    pub focus: bool,
    pub wifi: bool,
    pub stage: bool,
    pub volume: u8,
    pub power_mode: u8,
    pub preset: Preset,
    pub hud: bool,
    pub layout: Vec<Tile>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            dark: true,
            accent: 0,
            reduce_transparency: false,
            reduce_motion: false,
            brightness: 100,
            night_light: false,
            bluetooth: true,
            share: true,
            focus: false,
            wifi: true,
            stage: false,
            volume: 60,
            power_mode: 1,
            preset: Preset::Windows,
            hud: false,
            layout: controls::default_layout(),
        }
    }
}

impl Settings {
    /// `key=value` lines (stored at /home/.config/shell.conf).
    pub fn serialize(&self) -> String {
        let b = |v: bool| if v { "1" } else { "0" };
        let layout: Vec<String> = self.layout.iter().map(|t| controls::code(*t)).collect();
        alloc::format!(
            "dark={}\naccent={}\nreduce_transparency={}\nreduce_motion={}\nbrightness={}\nnight_light={}\nbluetooth={}\nshare={}\nfocus={}\nwifi={}\nstage={}\nvolume={}\npower_mode={}\npreset={}\nhud={}\nlayout={}\n",
            b(self.dark),
            self.accent,
            b(self.reduce_transparency),
            b(self.reduce_motion),
            self.brightness,
            b(self.night_light),
            b(self.bluetooth),
            b(self.share),
            b(self.focus),
            b(self.wifi),
            b(self.stage),
            self.volume,
            self.power_mode,
            if self.preset == Preset::MacOs { "macos" } else { "windows" },
            b(self.hud),
            layout.join(",")
        )
    }

    pub fn parse(s: &str) -> Settings {
        let mut out = Settings::default();
        for line in s.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let flag = v == "1";
            let num = v.parse::<u32>().unwrap_or(0);
            match k {
                "dark" => out.dark = flag,
                "accent" => out.accent = (num as usize).min(ACCENTS.len() - 1),
                "reduce_transparency" => out.reduce_transparency = flag,
                "reduce_motion" => out.reduce_motion = flag,
                "brightness" => out.brightness = num.clamp(10, 100) as u8,
                "night_light" => out.night_light = flag,
                "bluetooth" => out.bluetooth = flag,
                "share" => out.share = flag,
                "focus" => out.focus = flag,
                "wifi" => out.wifi = flag,
                "stage" => out.stage = flag,
                "volume" => out.volume = num.min(100) as u8,
                "power_mode" => out.power_mode = num.min(2) as u8,
                "preset" => out.preset = Preset::from_name(v),
                "hud" => out.hud = flag,
                "layout" => out.layout = v.split(',').filter_map(controls::parse).collect(),
                _ => {}
            }
        }
        out
    }

    pub fn accent(&self) -> Rgba {
        ACCENTS[self.accent.min(ACCENTS.len() - 1)].color
    }

    pub fn on_accent(&self) -> Rgba {
        ACCENTS[self.accent.min(ACCENTS.len() - 1)].on
    }

    pub fn palette(&self) -> Palette {
        if self.dark {
            Palette {
                text: TEXT_DARK_PRIMARY,
                text2: TEXT_DARK_SECONDARY,
                text3: TEXT_DARK_TERTIARY,
                tile: TILE_DARK_INACTIVE,
                tile_hi: TILE_DARK_HOVER,
                hairline: HAIRLINE_DARK,
                accent: self.accent(),
                on_accent: self.on_accent(),
            }
        } else {
            Palette {
                text: TEXT_LIGHT_PRIMARY,
                text2: TEXT_LIGHT_SECONDARY,
                text3: TEXT_LIGHT_TERTIARY,
                tile: TILE_LIGHT_INACTIVE,
                tile_hi: TILE_LIGHT_HOVER,
                hairline: HAIRLINE_LIGHT,
                accent: self.accent(),
                on_accent: self.on_accent(),
            }
        }
    }

    pub fn is_on(&self, t: Tile) -> bool {
        match t {
            Tile::Bluetooth => self.bluetooth,
            Tile::Share => self.share,
            Tile::Focus => self.focus,
            Tile::WiFi => self.wifi,
            Tile::NightLight => self.night_light,
            Tile::DarkMode => self.dark,
            Tile::Stage => self.stage,
            Tile::ReduceTransparency => self.reduce_transparency,
            Tile::Hud => self.hud,
            _ => false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub text: Rgba,
    pub text2: Rgba,
    pub text3: Rgba,
    pub tile: Rgba,
    pub tile_hi: Rgba,
    pub hairline: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
}

// ── shared painting ─────────────────────────────────────────────────────────

pub struct Buf<'a> {
    pub px: &'a mut [u32],
    pub w: i32,
    pub h: i32,
}

impl Buf<'_> {
    pub fn fill(&mut self, r: Rect, radius: f32, c: Rgba) {
        lumen_glass::fill_shape_argb(self.px, self.w, self.h, r, radius, c);
    }
    pub fn text(&mut self, x: i32, y: i32, s: &str, size: u8, weight: Weight, c: Rgba) -> i32 {
        face(size, weight).draw_argb(self.px, self.w, self.h, x, y, s, c)
    }
    pub fn text_center(&mut self, r: Rect, y: i32, s: &str, size: u8, weight: Weight, c: Rgba) {
        let f = face(size, weight);
        let s = f.ellipsize(s, r.w);
        let w = f.measure(&s);
        f.draw_argb(self.px, self.w, self.h, r.x + (r.w - w) / 2, y, &s, c);
    }
    pub fn icon(&mut self, g: controls::Glyph, r: Rect, c: Rgba) {
        icons::draw(self.px, self.w, self.h, g, r, c);
    }
    pub fn ring(&mut self, r: Rect, radius: f32, width: i32, c: Rgba) {
        // Outline: draw a filled shape, then the inside with zero alpha is not possible in ARGB
        // painting; draw four strokes via thin shapes instead.
        let rr = |x, y, w, h| Rect::new(x, y, w, h);
        let _ = radius;
        self.fill(rr(r.x, r.y, r.w, width), 1.0, c);
        self.fill(rr(r.x, r.bottom() - width, r.w, width), 1.0, c);
        self.fill(rr(r.x, r.y, width, r.h), 1.0, c);
        self.fill(rr(r.right() - width, r.y, width, r.h), 1.0, c);
    }
}

pub const UNIT: i32 = 64;
pub const GUTTER: i32 = 12;

pub fn span(cells: i32) -> i32 {
    cells * UNIT + (cells - 1) * GUTTER
}

pub fn tile_rect(t: Tile, x: i32, y: i32) -> Rect {
    let (cw, ch) = controls::info(t).size.cells();
    Rect::new(x, y, span(cw), span(ch))
}

/// Status line under a control's name.
pub fn status(t: Tile, s: &Settings, now_ms: u64, timer_end: Option<u64>) -> String {
    match t {
        Tile::Bluetooth => if s.bluetooth { "On · no adapter" } else { "Off" }.into(),
        Tile::WiFi => if s.wifi { "On · no adapter" } else { "Off" }.into(),
        Tile::Share => if s.share { "Contacts only" } else { "Off" }.into(),
        Tile::Focus => if s.focus { "Do Not Disturb" } else { "Off" }.into(),
        Tile::NightLight | Tile::DarkMode | Tile::Stage | Tile::ReduceTransparency | Tile::Hud => {
            if s.is_on(t) { "On" } else { "Off" }.into()
        }
        Tile::PowerMode => ["Saver", "Balanced", "Performance"][s.power_mode as usize % 3].into(),
        Tile::Display => alloc::format!("{}%", s.brightness),
        Tile::Sound => alloc::format!("{}% · no output device", s.volume),
        Tile::Battery => "AC power".into(),
        Tile::Keyboard => "English (US)".into(),
        Tile::Timer => match timer_end {
            Some(end) if end > now_ms => {
                let left = (end - now_ms) / 1000;
                alloc::format!("{}:{:02}", left / 60, left % 60)
            }
            _ => "5 min".into(),
        },
        Tile::NowPlaying => "Not playing".into(),
        Tile::WindowLayout => "Left | Right".into(),
        Tile::Mirror => "1 display".into(),
        Tile::Screenshot => "Full screen".into(),
        Tile::Lock => "Lock".into(),
        Tile::App(_) => "App".into(),
    }
}

/// Paint one control tile at `r` (panel-local). `label_below`: Start gallery style.
#[allow(clippy::too_many_arguments)]
pub fn paint_tile(
    b: &mut Buf,
    t: Tile,
    r: Rect,
    s: &Settings,
    p: &Palette,
    focused: bool,
    badge: bool,
    label_below: bool,
    now_ms: u64,
    timer_end: Option<u64>,
) {
    let Info { name, size, kind, glyph, .. } = controls::info(t);
    let on = kind == Kind::Toggle && s.is_on(t);
    let fill = if on { p.accent } else { p.tile };
    let fg = if on { p.on_accent } else { p.text };
    match size {
        Size::S => {
            let c = Rect::new(r.x + 4, r.y + 4, 56, 56);
            if let Tile::App(a) = t {
                let acc = ACCENTS[a.accent()];
                b.fill(c, 16.0, acc.color);
                b.icon(glyph, c.inflate(-14), acc.on);
            } else {
                b.fill(c, 28.0, fill);
                b.icon(glyph, c.inflate(-16), fg);
            }
            if label_below {
                b.text_center(Rect::new(r.x - 10, r.y, r.w + 20, 0), r.y + 66, name, 12, Weight::Regular, p.text2);
            }
        }
        Size::W => {
            b.fill(r, 32.0, p.tile);
            let ic = Rect::new(r.x + 10, r.y + 12, 40, 40);
            b.fill(ic, 20.0, fill);
            b.icon(glyph, ic.inflate(-10), fg);
            if t == Tile::WindowLayout {
                // Two halves: left and right presets.
                let half = Rect::new(r.x + 60, r.y + 16, 32, 32);
                b.fill(Rect::new(half.x, half.y, 15, 32), 5.0, p.tile_hi);
                b.fill(Rect::new(half.x + 17, half.y, 15, 32), 5.0, p.tile_hi);
                b.text(r.x + 98, r.y + 15, "Snap", 12, Weight::Semibold, p.text);
                b.text(r.x + 98, r.y + 33, "L | R", 11, Weight::Regular, p.text2);
            } else {
                let f = face(13, Weight::Semibold);
                let nm = f.ellipsize(name, r.w - 64);
                b.text(r.x + 58, r.y + 14, &nm, 13, Weight::Semibold, p.text);
                let st = face(11, Weight::Regular).ellipsize(&status(t, s, now_ms, timer_end), r.w - 64);
                b.text(r.x + 58, r.y + 34, &st, 11, Weight::Regular, p.text2);
            }
        }
        Size::L => {
            b.fill(r, RADIUS_XL, p.tile);
            let art = Rect::new(r.x + 14, r.y + 14, 52, 52);
            b.fill(art, 12.0, p.accent.with_alpha(200));
            b.icon(glyph, art.inflate(-12), p.on_accent);
            b.text(r.x + 14, r.y + 76, "Not Playing", 13, Weight::Semibold, p.text);
            b.text(r.x + 14, r.y + 94, "No media sessions", 11, Weight::Regular, p.text2);
            for (k, g) in ["<<", ">", ">>"].iter().enumerate() {
                let c = Rect::new(r.x + 16 + k as i32 * 40, r.y + 112, 24, 18);
                b.text_center(c, c.y, g, 13, Weight::Semibold, p.text2);
            }
        }
        Size::X => {
            b.fill(r, RADIUS_LG, p.tile);
            b.text(r.x + 14, r.y + 9, name, 13, Weight::Semibold, p.text);
            let value = if t == Tile::Display { s.brightness as i32 } else { s.volume as i32 };
            let track = slider_track(r);
            b.fill(track, 9.0, p.tile_hi);
            let fw = (track.w * value / 100).max(18);
            b.fill(Rect::new(track.x, track.y, fw, track.h), 9.0, p.text.with_alpha(220));
            b.icon(
                glyph,
                Rect::new(track.x + 3, track.y + 2, 14, 14),
                if p.text.r > 128 { Rgba::rgb(30, 30, 36) } else { Rgba::rgb(240, 240, 245) },
            );
            if t == Tile::Sound {
                let out = Rect::new(r.right() - 34, track.y - 4, 26, 26);
                b.fill(out, 13.0, p.tile_hi);
                b.icon(controls::Glyph::Speaker, out.inflate(-6), p.text);
            }
        }
    }
    if focused {
        let rad = match size {
            Size::S => 32.0,
            Size::W => 34.0,
            _ => RADIUS_XL,
        };
        let fr = if size == Size::S { Rect::new(r.x + 1, r.y + 1, 62, 62) } else { r.inflate(3) };
        b.ring(fr, rad, 2, p.accent);
    }
    if badge {
        let m = Rect::new(r.x - 6, r.y - 6, 20, 20);
        b.fill(m, 10.0, Rgba::rgb(0xFF, 0x45, 0x3A));
        b.fill(Rect::new(m.x + 5, m.y + 9, 10, 2), 1.0, Rgba::rgb(255, 255, 255));
    }
}

/// Track of a slider tile (panel-local).
pub fn slider_track(r: Rect) -> Rect {
    Rect::new(r.x + 14, r.y + 34, r.w - if r.w > 200 { 56 } else { 28 }, 18)
}

// ── Start menu ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    App(App),
    Tile(Tile),
}

impl Item {
    pub fn name(self) -> &'static str {
        match self {
            Item::App(a) => a.name(),
            Item::Tile(t) => controls::info(t).name,
        }
    }
    pub fn category(self) -> &'static str {
        match self {
            Item::App(_) => "Apps",
            Item::Tile(t) => controls::info(t).category,
        }
    }
    pub fn tile(self) -> Tile {
        match self {
            Item::App(a) => Tile::App(a),
            Item::Tile(t) => t,
        }
    }
}

pub const START_W: i32 = 880;
pub const START_H: i32 = 680;
pub const SIDEBAR_W: i32 = 232;
const HEADER_H: i32 = 64;
const FOOTER_H: i32 = 60;

#[derive(Default)]
pub struct Start {
    pub open: bool,
    pub query: String,
    pub category: usize,
    pub sel: usize,
    pub edit: bool,
    /// Context menu: (item index, highlighted entry).
    pub menu: Option<(usize, usize)>,
    pub scroll: i32,
}

pub struct StartLayout {
    pub items: Vec<(Item, Rect)>,
    pub sections: Vec<(String, i32)>,
    pub categories: Vec<Rect>,
    pub search: Rect,
    pub done: Rect,
    pub edit_btn: Rect,
    pub gallery: Rect,
}

pub const MENU_ADD: &str = "Add to Control Center";
pub const MENU_REMOVE: &str = "Remove from Control Center";
pub const MENU_OPEN: &str = "Open";

impl Start {
    /// Items visible for the current query/category, grouped into sections.
    pub fn sections(&self) -> Vec<(String, Vec<Item>)> {
        let all: Vec<Item> =
            controls::APPS.iter().map(|a| Item::App(*a)).chain(controls::ALL.iter().map(|t| Item::Tile(*t))).collect();
        let q = self.query.to_ascii_lowercase();
        if !q.is_empty() {
            let hits: Vec<Item> = all
                .into_iter()
                .filter(|i| {
                    i.name().to_ascii_lowercase().contains(&q) || i.category().to_ascii_lowercase().contains(&q)
                })
                .collect();
            return vec![(String::from("Results"), hits)];
        }
        let cat = controls::CATEGORIES[self.category.min(controls::CATEGORIES.len() - 1)];
        let mut out = Vec::new();
        if cat == "All" {
            out.push((
                String::from("Suggestions"),
                vec![
                    Item::App(App::Terminal),
                    Item::App(App::Files),
                    Item::App(App::Settings),
                    Item::Tile(Tile::Timer),
                    Item::Tile(Tile::DarkMode),
                    Item::Tile(Tile::Screenshot),
                ],
            ));
        }
        for c in controls::CATEGORIES.iter().skip(1) {
            if cat != "All" && cat != *c {
                continue;
            }
            let items: Vec<Item> = all.iter().copied().filter(|i| i.category() == *c).collect();
            if !items.is_empty() {
                out.push((String::from(*c), items));
            }
        }
        out
    }

    pub fn layout(&self) -> StartLayout {
        let gx = SIDEBAR_W + 26;
        let gw = START_W - gx - 18;
        let mut y = HEADER_H + 8 - self.scroll;
        let mut items = Vec::new();
        let mut sections = Vec::new();
        for (name, list) in self.sections() {
            sections.push((name, y));
            y += 26;
            let (mut x, mut row_h) = (gx, 0);
            for it in list {
                let t = it.tile();
                let size = controls::info(t).size;
                let (cw, ch) = size.cells();
                let w = span(cw);
                let h = span(ch) + if size == Size::S { 22 } else { 0 };
                if x + w > gx + gw {
                    x = gx;
                    y += row_h + GUTTER;
                    row_h = 0;
                }
                items.push((it, Rect::new(x, y, w, span(ch))));
                x += w + GUTTER;
                row_h = row_h.max(h);
            }
            y += row_h + 18;
        }
        let categories = (0..controls::CATEGORIES.len())
            .map(|i| Rect::new(12, HEADER_H + 4 + i as i32 * 36, SIDEBAR_W - 24, 32))
            .collect();
        StartLayout {
            items,
            sections,
            categories,
            search: Rect::new(16, 14, 380, 36),
            done: Rect::new(START_W - 16 - 88, START_H - FOOTER_H + 14, 88, 32),
            edit_btn: Rect::new(START_W - 16 - 36, 14, 36, 36),
            gallery: Rect::new(gx - 8, HEADER_H, gw + 16, START_H - HEADER_H - FOOTER_H),
        }
    }

    /// Keep the selection inside the visible gallery.
    pub fn scroll_to_selection(&mut self) {
        let l = self.layout();
        if let Some((_, r)) = l.items.get(self.sel) {
            if r.bottom() + 24 > l.gallery.bottom() {
                self.scroll += r.bottom() + 24 - l.gallery.bottom();
            }
            if r.y - 30 < l.gallery.y {
                self.scroll = (self.scroll - (l.gallery.y - (r.y - 30))).max(0);
            }
        }
    }

    pub fn menu_entries(&self, item: Item, s: &Settings) -> Vec<&'static str> {
        let mut v = Vec::new();
        if matches!(item, Item::App(_)) {
            v.push(MENU_OPEN);
        }
        if s.layout.contains(&item.tile()) {
            v.push(MENU_REMOVE);
        } else {
            v.push(MENU_ADD);
        }
        v
    }

    pub fn paint(&self, b: &mut Buf, s: &Settings, now_ms: u64, timer_end: Option<u64>) {
        let p = s.palette();
        let l = self.layout();
        // Search field.
        b.fill(l.search, RADIUS_SM, p.tile);
        b.ring(l.search.inflate(1), RADIUS_SM, 2, p.accent.with_alpha(220));
        b.icon(controls::Glyph::Eye, Rect::new(l.search.x + 10, l.search.y + 9, 18, 18), p.text2);
        if self.query.is_empty() {
            b.text(
                l.search.x + 36,
                l.search.y + 10,
                "Search apps, files, settings and controls",
                13,
                Weight::Regular,
                p.text3,
            );
        } else {
            let x = b.text(l.search.x + 36, l.search.y + 10, &self.query, 13, Weight::Regular, p.text);
            b.fill(Rect::new(x + 1, l.search.y + 9, 2, 18), 1.0, p.accent);
        }
        // Header buttons: edit and power.
        b.fill(l.edit_btn, 18.0, if self.edit { p.accent } else { p.tile });
        b.icon(controls::Glyph::Plus, l.edit_btn.inflate(-10), if self.edit { p.on_accent } else { p.text });
        let power = Rect::new(l.edit_btn.x - 44, l.edit_btn.y, 36, 36);
        b.fill(power, 18.0, p.tile);
        b.icon(controls::Glyph::Power, power.inflate(-10), p.text);
        // Sidebar.
        b.fill(Rect::new(SIDEBAR_W, HEADER_H, 1, START_H - HEADER_H - FOOTER_H), 0.0, p.hairline);
        for (i, r) in l.categories.iter().enumerate() {
            let selected = i == self.category && self.query.is_empty();
            if selected {
                b.fill(*r, RADIUS_SM, p.tile_hi);
            }
            let dot = Rect::new(r.x + 8, r.y + 6, 20, 20);
            b.fill(dot, 6.0, ACCENTS[i % ACCENTS.len()].color);
            b.text(
                r.x + 38,
                r.y + 8,
                controls::CATEGORIES[i],
                13,
                if selected { Weight::Semibold } else { Weight::Regular },
                p.text,
            );
        }
        // Gallery (clipped to its area by skipping out-of-range rows).
        let g = l.gallery;
        for (name, y) in &l.sections {
            if *y < g.y - 10 || *y > g.bottom() - 20 {
                continue;
            }
            let upper = name.to_ascii_uppercase();
            let x = b.text(g.x + 8, *y, &upper, 11, Weight::Semibold, p.text3);
            b.fill(Rect::new(x + 10, y + 7, g.right() - x - 26, 1), 0.0, p.hairline);
        }
        for (i, (it, r)) in l.items.iter().enumerate() {
            if r.y < g.y || r.bottom() + 20 > g.bottom() {
                continue;
            }
            let plus = self.edit || i == self.sel;
            paint_tile(b, it.tile(), *r, s, &p, i == self.sel, false, true, now_ms, timer_end);
            if plus && !s.layout.contains(&it.tile()) {
                let m = Rect::new(r.x + span(controls::info(it.tile()).size.cells().0) - 14, r.y - 6, 20, 20);
                b.fill(m, 10.0, p.accent);
                b.fill(Rect::new(m.x + 5, m.y + 9, 10, 2), 1.0, p.on_accent);
                b.fill(Rect::new(m.x + 9, m.y + 5, 2, 10), 1.0, p.on_accent);
            }
        }
        // Footer.
        let fy = START_H - FOOTER_H;
        b.fill(Rect::new(0, fy, START_W, 1), 0.0, p.hairline);
        if self.edit {
            b.text(
                20,
                fy + 22,
                "Drag a control to place it in Control Center, or press Shift+F10 on it.",
                12,
                Weight::Regular,
                p.text2,
            );
            b.fill(l.done, 16.0, p.accent);
            b.text_center(l.done, l.done.y + 8, "Done", 13, Weight::Semibold, p.on_accent);
        } else {
            let av = Rect::new(20, fy + 14, 32, 32);
            b.fill(av, 16.0, ACCENTS[1].color);
            b.text_center(av, av.y + 8, "L", 13, Weight::Semibold, Rgba::rgb(255, 255, 255));
            b.text(62, fy + 21, "Lumen user", 13, Weight::Semibold, p.text);
            let hint = "Enter to open  ·  Shift+F10 for options  ·  Ctrl+E to edit";
            let w = face(12, Weight::Regular).measure(hint);
            b.text(START_W - 20 - w, fy + 22, hint, 12, Weight::Regular, p.text3);
        }
        // Context menu on top.
        if let Some((m, entries)) = self.menu_rect(&l, s) {
            let hi = self.menu.map_or(0, |(_, h)| h);
            b.fill(m.inflate(1), RADIUS_LG, p.hairline);
            b.fill(m, RADIUS_LG, if s.dark { Rgba::rgb(0x2A, 0x2A, 0x32) } else { Rgba::rgb(0xF4, 0xF4, 0xF7) });
            for (k, e) in entries.iter().enumerate() {
                let er = Start::menu_entry_rect(m, k);
                if k == hi {
                    b.fill(er, RADIUS_SM, p.accent);
                }
                b.text(er.x + 12, er.y + 8, e, 13, Weight::Regular, if k == hi { p.on_accent } else { p.text });
            }
        }
    }

    /// The open context menu's rectangle and entries (panel-local).
    pub fn menu_rect(&self, l: &StartLayout, s: &Settings) -> Option<(Rect, Vec<&'static str>)> {
        let (idx, _) = self.menu?;
        let (it, r) = l.items.get(idx)?;
        let entries = self.menu_entries(*it, s);
        let n = entries.len() as i32;
        let m = Rect::new((r.x + 20).min(START_W - 250), (r.y + 40).min(START_H - 20 - n * 34), 230, 12 + n * 34);
        Some((m, entries))
    }

    pub fn menu_entry_rect(m: Rect, k: usize) -> Rect {
        Rect::new(m.x + 6, m.y + 6 + k as i32 * 34, m.w - 12, 32)
    }
}

// ── Control Center ──────────────────────────────────────────────────────────

pub const CC_W: i32 = 4 * UNIT + 3 * GUTTER + 2 * 16;
const CC_HEADER: i32 = 48;

#[derive(Default)]
pub struct Cc {
    pub open: bool,
    pub edit: bool,
    pub focus: usize,
}

impl Cc {
    /// Tile rects (panel-local), plus the placeholder slots.
    pub fn layout(&self, s: &Settings) -> (Vec<(Tile, Rect)>, Vec<Rect>, i32) {
        let packed = controls::pack(&s.layout, 4);
        let mut rows = 0;
        let mut out = Vec::new();
        for (t, c, r) in packed {
            let (_, ch) = controls::info(t).size.cells();
            rows = rows.max(r + ch);
            out.push((t, tile_rect(t, 16 + c * (UNIT + GUTTER), CC_HEADER + r * (UNIT + GUTTER))));
        }
        let slots: Vec<Rect> = (0..4)
            .map(|c| Rect::new(16 + c * (UNIT + GUTTER), CC_HEADER + rows * (UNIT + GUTTER), UNIT, UNIT))
            .collect();
        let height = CC_HEADER + (rows + 1) * (UNIT + GUTTER) + 8;
        (out, slots, height)
    }

    pub fn edit_button() -> Rect {
        Rect::new(CC_W - 16 - 64, 10, 64, 28)
    }

    pub fn paint(&self, b: &mut Buf, s: &Settings, now_ms: u64, timer_end: Option<u64>) {
        let p = s.palette();
        b.icon(controls::Glyph::Battery, Rect::new(18, 14, 20, 20), p.text);
        b.text(44, 16, "AC", 12, Weight::Semibold, p.text);
        b.icon(controls::Glyph::Power, Rect::new(78, 14, 20, 20), p.text2);
        b.text(102, 16, ["Saver", "Balanced", "Performance"][s.power_mode as usize % 3], 12, Weight::Regular, p.text2);
        let eb = Cc::edit_button();
        b.fill(eb, 14.0, if self.edit { p.accent } else { p.tile });
        b.text_center(
            eb,
            eb.y + 6,
            if self.edit { "Done" } else { "Edit" },
            12,
            Weight::Semibold,
            if self.edit { p.on_accent } else { p.text },
        );
        let (tiles, slots, _) = self.layout(s);
        for (i, (t, r)) in tiles.iter().enumerate() {
            paint_tile(b, *t, *r, s, &p, i == self.focus, self.edit, false, now_ms, timer_end);
        }
        for r in slots {
            let c = p.text3.with_alpha(70);
            b.ring(r.inflate(-6), 16.0, 1, c);
        }
    }
}

// ── notifications, calendar ─────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub at_ms: u64,
}

pub const TOAST_W: i32 = 340;
pub const TOAST_H: i32 = 64;
pub const TOAST_MS: u64 = 5000;
pub const NC_W: i32 = 360;

/// (year, month 1–12, day 1–31, weekday 0=Monday) from days since 1970-01-01.
pub fn civil(days: i64) -> (i64, u32, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let wd = ((days % 7 + 7 + 3) % 7) as u32; // 1970-01-01 was a Thursday
    (if m <= 2 { y + 1 } else { y }, m, d, wd)
}

pub const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

pub fn paint_calendar(b: &mut Buf, r: Rect, unix: u64, p: &Palette) {
    let days = (unix / 86_400) as i64;
    let (y, m, d, wd) = civil(days);
    b.text(r.x, r.y, &alloc::format!("{} {}", MONTHS[m as usize - 1], y), 17, Weight::Semibold, p.text);
    b.text(
        r.x,
        r.y + 24,
        &alloc::format!("{}, {} {}", DAYS[wd as usize], d, MONTHS[m as usize - 1]),
        12,
        Weight::Regular,
        p.text2,
    );
    let first_wd = (wd + 35 - (d - 1) % 7) % 7; // weekday of the 1st
    let len = [
        31,
        if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ][m as usize - 1];
    let cw = (r.w / 7).max(1);
    for (k, dn) in DAYS.iter().enumerate() {
        let c = Rect::new(r.x + k as i32 * cw, r.y + 52, cw, 18);
        b.text_center(c, c.y, &dn[..1], 11, Weight::Semibold, p.text3);
    }
    for day in 1..=len {
        let idx = first_wd + day - 1;
        let (col, row) = ((idx % 7) as i32, (idx / 7) as i32);
        let c = Rect::new(r.x + col * cw, r.y + 74 + row * 30, cw, 28);
        if day == d {
            let dot = Rect::new(c.x + (cw - 28) / 2, c.y, 28, 28);
            b.fill(dot, 14.0, p.accent);
            b.text_center(c, c.y + 7, &day.to_string(), 12, Weight::Semibold, p.on_accent);
        } else {
            b.text_center(c, c.y + 7, &day.to_string(), 12, Weight::Regular, p.text);
        }
    }
}

pub fn clock_text(unix: u64) -> (String, String) {
    let secs = unix % 86_400;
    let (_, m, d, wd) = civil((unix / 86_400) as i64);
    (
        alloc::format!("{}:{:02}", secs / 3600, (secs / 60) % 60),
        alloc::format!("{} {} {}", DAYS[wd as usize], d, &MONTHS[m as usize - 1][..3]),
    )
}

// ── PNG encoder (screenshots) ───────────────────────────────────────────────

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Encode RGB pixels (0x00RRGGBB) as a PNG with stored (uncompressed) deflate blocks.
pub fn png(w: i32, h: i32, px: &[u32]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * h * 3 + h) as usize);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let p = px[(y * w + x) as usize];
            raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let (mut a, mut bsum) = (1u32, 0u32);
    for &v in &raw {
        a = (a + v as u32) % 65_521;
        bsum = (bsum + a) % 65_521;
    }
    let mut chunks = raw.chunks(65_535).peekable();
    while let Some(c) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&((bsum << 16) | a).to_be_bytes());
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut chunk = |ty: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = Vec::with_capacity(4 + data.len());
        c.extend_from_slice(ty);
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}
