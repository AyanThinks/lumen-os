//! Shell integration: overlay panels (Start, Control Center, notifications, switcher, clipboard,
//! toasts), the shortcut engine, and settings. Each panel is a glass backdrop (cached like a
//! window's) plus an ARGB content buffer painted by `shell`.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use lumen_font::{Weight, face};
use lumen_glass::tokens::*;
use lumen_glass::{GlassStyle, Rect, Tier};
use lumen_proto::input::{Key, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER, key};
use lumen_shortcuts::SuperTap;

use crate::controls::{self, App, Kind, Tile};
use crate::shell::{self, Buf, Cc, Item, Notice, Settings, Start};
use crate::{Desktop, Event, GlassCache, Source};

/// Taskbar pseudo-ids for tray buttons (window ids count up from 1).
pub const TRAY_CC: u32 = u32::MAX - 1;
pub const TRAY_CLOCK: u32 = u32::MAX - 2;

const KEY_ALT: u16 = 0x38;
const KEY_ALT_R: u16 = 0xE038;
const KEY_SPACE: u16 = 0x39;
const KEY_F10: u16 = 0x44;
const KEY_MENU: u16 = 0xE05D;
const KEY_E: u16 = 0x12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanelKind {
    Start,
    ControlCenter,
    Notifications,
    Clipboard,
    Switcher,
    Toast(usize),
}

pub(crate) struct Panel {
    pub kind: PanelKind,
    pub rect: Rect,
    pub radius: f32,
    pub tier: Tier,
    pub cache: Option<GlassCache>,
    pub content: Vec<u32>,
}

pub(crate) struct Switcher {
    pub ids: Vec<u32>,
    pub sel: usize,
    /// Downscaled window snapshots (w, h, RGB pixels).
    pub thumbs: Vec<(i32, i32, Vec<u32>)>,
}

#[derive(Default)]
pub(crate) struct ShellState {
    pub start: Start,
    pub cc: Cc,
    pub nc: bool,
    pub clip: Option<usize>,
    pub switcher: Option<Switcher>,
    pub notices: Vec<Notice>,
    pub toasts: Vec<Notice>,
    pub clips: Vec<String>,
    pub mru: Vec<u32>,
    pub tap: SuperTap,
    pub timer_end: Option<u64>,
    pub unix_base: u64,
    pub dirty: bool,
    pub slider: Option<Tile>,
    pub capture: bool,
    pub last_second: u64,
}

const SWITCH_CARD_W: i32 = 200;
const SWITCH_CARD_H: i32 = 156;
const CLIP_W: i32 = 380;
const CLIP_ROW: i32 = 44;
const MAX_CLIPS: usize = 25;
const MAX_NOTICES: usize = 50;

fn nav_vertical(rects: &[Rect], cur: usize, dir: i32) -> usize {
    let Some(c) = rects.get(cur) else { return 0 };
    let (cx, cy) = (c.x + c.w / 2, c.y + c.h / 2);
    let mut best: Option<(i64, usize)> = None;
    for (i, r) in rects.iter().enumerate() {
        let (x, y) = (r.x + r.w / 2, r.y + r.h / 2);
        let dy = (y - cy) * dir;
        if i == cur || dy <= 8 {
            continue;
        }
        let score = dy as i64 * 4 + (x - cx).abs() as i64;
        if best.is_none_or(|(s, _)| score < s) {
            best = Some((score, i));
        }
    }
    best.map_or(cur, |(_, i)| i)
}

impl Desktop {
    // ── settings ────────────────────────────────────────────────────────────

    /// Apply stored settings (at startup).
    pub fn load_settings(&mut self, text: &str) {
        let s = Settings::parse(text);
        self.hud = s.hud;
        self.settings = s;
        self.damage_all();
        self.sh.dirty = true;
    }

    fn settings_changed(&mut self, theme: bool) {
        self.settings.hud = self.hud;
        self.events.push(Event::SettingsChanged(self.settings.serialize()));
        if theme {
            let dark = self.settings.dark;
            for w in &mut self.windows {
                if let Source::Demo(k) = w.source {
                    let (cw, ch) = (w.content.w, w.content.h);
                    w.content.pixels = crate::Pixels::Owned(crate::demo::render_themed(k, cw, ch, dark));
                }
            }
            self.damage_all();
        }
        self.sh.dirty = true;
    }

    /// Change one setting by name (from the Settings app). Returns false for unknown keys.
    pub fn set_setting(&mut self, key: &str, value: &str) -> bool {
        let mut text = self.settings.serialize();
        if !text.lines().any(|l| l.split_once('=').is_some_and(|(k, _)| k == key)) {
            return false;
        }
        text = text
            .lines()
            .map(|l| {
                if l.split_once('=').is_some_and(|(k, _)| k == key) {
                    alloc::format!("{key}={value}")
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let new = Settings::parse(&text);
        let theme = new.dark != self.settings.dark
            || new.accent != self.settings.accent
            || new.reduce_transparency != self.settings.reduce_transparency
            || new.brightness != self.settings.brightness
            || new.night_light != self.settings.night_light;
        if new.hud != self.hud {
            self.set_hud(new.hud);
        }
        self.settings = new;
        self.settings_changed(theme);
        true
    }

    /// Wall-clock seconds at `now_ms == 0` (from the RTC).
    pub fn set_unix_base(&mut self, unix_at_zero: u64) {
        self.sh.unix_base = unix_at_zero;
        self.taskbar.cache = None;
        let r = self.taskbar.rect;
        self.damage(r, -1);
    }

    pub fn unix_now(&self) -> u64 {
        self.sh.unix_base + self.now_ms / 1000
    }

    // ── notifications, clipboard ────────────────────────────────────────────

    pub fn notify(&mut self, title: &str, body: &str) {
        let n = Notice { title: title.into(), body: body.into(), at_ms: self.now_ms };
        self.sh.notices.insert(0, n.clone());
        self.sh.notices.truncate(MAX_NOTICES);
        if !self.settings.focus && !self.sh.nc {
            self.sh.toasts.insert(0, n);
            self.sh.toasts.truncate(3);
        }
        self.sh.dirty = true;
    }

    pub fn notices(&self) -> &[Notice] {
        &self.sh.notices
    }

    pub fn toasts(&self) -> usize {
        self.sh.toasts.len()
    }

    pub fn clip_set(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.sh.clips.retain(|c| c != text);
        self.sh.clips.insert(0, text.into());
        self.sh.clips.truncate(MAX_CLIPS);
        if self.sh.clip.is_some() {
            self.sh.dirty = true;
        }
    }

    pub fn clip_get(&self) -> Option<&str> {
        self.sh.clips.first().map(|s| s.as_str())
    }

    // ── state queries (tests, logs) ─────────────────────────────────────────

    pub fn panel_open(&self, k: PanelKind) -> bool {
        match k {
            PanelKind::Start => self.sh.start.open,
            PanelKind::ControlCenter => self.sh.cc.open,
            PanelKind::Notifications => self.sh.nc,
            PanelKind::Clipboard => self.sh.clip.is_some(),
            PanelKind::Switcher => self.sh.switcher.is_some(),
            PanelKind::Toast(i) => i < self.sh.toasts.len(),
        }
    }

    pub fn start_state(&self) -> &Start {
        &self.sh.start
    }

    pub fn cc_state(&self) -> &Cc {
        &self.sh.cc
    }

    pub fn switcher_selection(&self) -> Option<u32> {
        self.sh.switcher.as_ref().and_then(|s| s.ids.get(s.sel).copied())
    }

    /// Panel rectangle on screen, if shown.
    pub fn panel_rect(&self, k: PanelKind) -> Option<Rect> {
        self.wanted_panels().into_iter().find(|(kind, _, _, _)| *kind == k).map(|p| p.1)
    }

    /// Focus order, most recent first.
    pub fn mru(&self) -> &[u32] {
        &self.sh.mru
    }

    pub(crate) fn mru_touch(&mut self, id: u32) {
        self.sh.mru.retain(|&x| x != id);
        self.sh.mru.insert(0, id);
    }

    // ── opening and closing ─────────────────────────────────────────────────

    fn close_panels(&mut self) {
        let sh = &mut self.sh;
        if sh.start.open || sh.cc.open || sh.nc || sh.clip.is_some() {
            sh.dirty = true;
        }
        sh.start.open = false;
        sh.start.menu = None;
        sh.start.edit = false;
        sh.cc.open = false;
        sh.cc.edit = false;
        sh.nc = false;
        sh.clip = None;
        sh.slider = None;
    }

    pub fn toggle_start(&mut self) {
        let open = !self.sh.start.open;
        self.close_panels();
        if open {
            let st = &mut self.sh.start;
            st.open = true;
            st.query.clear();
            st.sel = 0;
            st.scroll = 0;
            st.category = 0;
        }
        self.sh.dirty = true;
    }

    pub fn toggle_cc(&mut self) {
        let open = !self.sh.cc.open;
        self.close_panels();
        self.sh.cc.open = open;
        self.sh.cc.focus = 0;
        self.sh.dirty = true;
    }

    pub fn toggle_nc(&mut self) {
        let open = !self.sh.nc;
        self.close_panels();
        self.sh.nc = open;
        if open {
            self.sh.toasts.clear();
        }
        self.sh.dirty = true;
    }

    pub fn toggle_clipboard(&mut self) {
        let open = self.sh.clip.is_none();
        self.close_panels();
        self.sh.clip = if open { Some(0) } else { None };
        self.sh.dirty = true;
    }

    fn launch(&mut self, app: App) {
        self.close_panels();
        self.events.push(Event::Launch { program: app.program().into(), arg: String::new() });
    }

    // ── actions ─────────────────────────────────────────────────────────────

    /// Activate a control (Start gallery, Control Center, or keyboard).
    pub fn activate_tile(&mut self, t: Tile) {
        let s = &mut self.settings;
        let mut theme = false;
        match t {
            Tile::Bluetooth => s.bluetooth = !s.bluetooth,
            Tile::WiFi => s.wifi = !s.wifi,
            Tile::Share => s.share = !s.share,
            Tile::Focus => s.focus = !s.focus,
            Tile::Stage => s.stage = !s.stage,
            Tile::NightLight => {
                s.night_light = !s.night_light;
                theme = true;
            }
            Tile::DarkMode => {
                s.dark = !s.dark;
                theme = true;
            }
            Tile::ReduceTransparency => {
                s.reduce_transparency = !s.reduce_transparency;
                theme = true;
            }
            Tile::PowerMode => s.power_mode = (s.power_mode + 1) % 3,
            Tile::Hud => {
                let on = !self.hud;
                self.set_hud(on);
            }
            Tile::Timer => {
                self.sh.timer_end = match self.sh.timer_end {
                    Some(_) => None,
                    None => Some(self.now_ms + 5 * 60_000),
                };
                self.sh.dirty = true;
                return;
            }
            Tile::Screenshot => return self.screenshot(),
            Tile::Lock => {
                return self.notify("Lock Screen", "The lock screen is not implemented yet.");
            }
            Tile::Mirror => return self.notify("Display Mirroring", "Only one display is connected."),
            Tile::WindowLayout => {
                self.close_panels();
                return self.snap(key::LEFT);
            }
            Tile::App(a) => return self.launch(a),
            Tile::Display | Tile::Sound | Tile::Battery | Tile::Keyboard | Tile::NowPlaying => return,
        }
        self.settings_changed(theme);
    }

    fn adjust_slider(&mut self, t: Tile, value: i32) {
        let v = value.clamp(if t == Tile::Display { 10 } else { 0 }, 100) as u8;
        let changed = match t {
            Tile::Display if self.settings.brightness != v => {
                self.settings.brightness = v;
                true
            }
            Tile::Sound if self.settings.volume != v => {
                self.settings.volume = v;
                true
            }
            _ => false,
        };
        if changed {
            if t == Tile::Display {
                // The post-process applies to every pixel; recompose the screen (caches stay valid).
                let full = Rect::new(0, 0, self.w, self.h);
                self.damage(full, crate::TOP);
            }
            self.settings_changed(false);
        }
    }

    /// Capture the screen (without shell panels) on the next frame.
    pub fn screenshot(&mut self) {
        self.close_panels();
        self.sh.capture = true;
    }

    pub(crate) fn finish_capture(&mut self) {
        if !self.sh.capture {
            return;
        }
        self.sh.capture = false;
        let png = shell::png(self.w, self.h, &self.screen.px);
        let unix = self.unix_now();
        let (y, m, d, _) = shell::civil((unix / 86_400) as i64);
        let t = unix % 86_400;
        let name = alloc::format!("screenshot-{y:04}{m:02}{d:02}-{:02}{:02}{:02}.png", t / 3600, (t / 60) % 60, t % 60);
        let path = alloc::format!("/home/Pictures/{name}");
        self.events.push(Event::SaveFile { path: path.clone(), data: png });
        self.notify("Screenshot saved", &path);
    }

    /// Run a system-scope shortcut action. Returns false if Prism does not implement it.
    pub fn run_action(&mut self, action: &str) -> bool {
        match action {
            "shell.start.toggle" | "shell.search" => self.toggle_start(),
            "shell.control_center.toggle" => self.toggle_cc(),
            "shell.notifications.toggle" => self.toggle_nc(),
            "shell.clipboard_history" => self.toggle_clipboard(),
            "shell.performance_overlay" => {
                let on = !self.hud;
                self.set_hud(on);
                self.settings_changed(false);
            }
            "shell.desktop.toggle_show" => {
                let any_visible = self.windows.iter().any(|w| !w.minimized);
                let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
                for id in ids {
                    if any_visible { self.minimize(id) } else { self.restore(id) }
                }
            }
            "wm.minimize_all" => {
                let ids: Vec<u32> = self.windows.iter().filter(|w| !w.minimized).map(|w| w.id).collect();
                for id in ids {
                    self.minimize(id);
                }
            }
            "wm.restore_minimized" => {
                let ids: Vec<u32> = self.windows.iter().filter(|w| w.minimized).map(|w| w.id).collect();
                for id in ids {
                    self.restore(id);
                }
            }
            "wm.snap.left" => self.snap(key::LEFT),
            "wm.snap.right" => self.snap(key::RIGHT),
            "wm.maximize_or_snap_up" => self.snap(key::UP),
            "wm.restore_or_minimize" => self.snap(key::DOWN),
            "wm.switcher.next" => self.switcher_step(1),
            "wm.switcher.prev" => self.switcher_step(-1),
            "wm.close" => {
                if let Some(id) = self.focus {
                    self.close(id);
                }
            }
            "app.files.open" => self.launch(App::Files),
            "app.settings.open" => self.launch(App::Settings),
            "app.task_manager.open" => self.launch(App::TaskManager),
            "capture.region" | "capture.fullscreen_save" | "capture.window" | "capture.ui" => self.screenshot(),
            a if a.starts_with("taskbar.app.activate:") => {
                let n: usize = a.rsplit(':').next().and_then(|d| d.parse().ok()).unwrap_or(0);
                let mut ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
                ids.sort_unstable();
                if let Some(&id) = ids.get(n.wrapping_sub(1)) {
                    if self.window(id).is_some_and(|w| w.minimized) {
                        self.restore(id);
                    } else if self.focus == Some(id) {
                        self.minimize(id);
                    } else {
                        self.raise(id);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    // ── Alt+Tab ─────────────────────────────────────────────────────────────

    fn switcher_step(&mut self, dir: i32) {
        if self.sh.switcher.is_none() {
            let mut ids: Vec<u32> = self.sh.mru.iter().copied().filter(|id| self.window(*id).is_some()).collect();
            for w in self.windows.iter().rev() {
                if !ids.contains(&w.id) {
                    ids.push(w.id);
                }
            }
            if ids.len() < 2 {
                return;
            }
            self.close_panels();
            self.rebuild_window_caches();
            let mut thumbs = Vec::new();
            for &id in &ids {
                let i = self.index(id).unwrap_or(0);
                let snap = self.snapshot(i);
                let s = ((SWITCH_CARD_W - 24) as f32 / snap.w as f32).min((SWITCH_CARD_H - 50) as f32 / snap.h as f32);
                let (tw, th) = (((snap.w as f32 * s) as i32).max(1), ((snap.h as f32 * s) as i32).max(1));
                let mut px = vec![0u32; (tw * th) as usize];
                for y in 0..th {
                    for x in 0..tw {
                        let (sx, sy) = ((x * snap.w / tw).min(snap.w - 1), (y * snap.h / th).min(snap.h - 1));
                        px[(y * tw + x) as usize] = snap.px[(sy * snap.w + sx) as usize];
                    }
                }
                thumbs.push((tw, th, px));
            }
            self.sh.switcher = Some(Switcher { ids, sel: 0, thumbs });
        }
        if let Some(sw) = &mut self.sh.switcher {
            let n = sw.ids.len() as i32;
            sw.sel = ((sw.sel as i32 + dir).rem_euclid(n)) as usize;
        }
        self.sh.dirty = true;
    }

    fn switcher_commit(&mut self) {
        if let Some(sw) = self.sh.switcher.take() {
            self.sh.dirty = true;
            if let Some(&id) = sw.ids.get(sw.sel) {
                if self.window(id).is_some_and(|w| w.minimized) {
                    self.restore(id);
                } else {
                    self.raise(id);
                }
            }
        }
    }

    // ── keyboard ────────────────────────────────────────────────────────────

    /// Keyboard routing: switcher → Super tap → system shortcuts → open panel → focused window.
    pub fn key(&mut self, k: Key) {
        if self.sh.switcher.is_some() {
            if !k.pressed && (k.code == KEY_ALT || k.code == KEY_ALT_R) {
                return self.switcher_commit();
            }
            if k.pressed && k.code == key::ESC {
                self.sh.switcher = None;
                self.sh.dirty = true;
                return;
            }
        }
        if self.sh.tap.feed(k.code, k.pressed, self.now_ms) {
            return self.toggle_start();
        }
        if !k.pressed {
            return;
        }
        let is_super = k.code == key::SUPER || k.code == 0xE05C;
        if !is_super
            && let Some(action) = lumen_shortcuts::system_action(self.settings.preset, k.code, k.mods)
            && self.run_action(action)
        {
            return;
        }
        if self.sh.start.open {
            return self.start_key(k);
        }
        if self.sh.cc.open {
            return self.cc_key(k);
        }
        if let Some(sel) = self.sh.clip {
            return self.clip_key(k, sel);
        }
        if self.sh.nc {
            if k.code == key::ESC {
                self.toggle_nc();
            } else if k.code == key::DELETE {
                self.sh.notices.clear();
                self.sh.dirty = true;
            }
            return;
        }
        if let Some(id) = self.focus
            && let Some(w) = self.window(id)
        {
            self.events.push(Event::Key { window: id, source: w.source, key: k });
        }
    }

    fn start_key(&mut self, k: Key) {
        self.sh.dirty = true;
        let l = self.sh.start.layout();
        let n = l.items.len();
        let st = &mut self.sh.start;
        if let Some((idx, hi)) = st.menu {
            let entries = l.items.get(idx).map(|(it, _)| st.menu_entries(*it, &self.settings)).unwrap_or_default();
            match k.code {
                key::UP => st.menu = Some((idx, hi.saturating_sub(1))),
                key::DOWN => st.menu = Some((idx, (hi + 1).min(entries.len().saturating_sub(1)))),
                key::ESC => st.menu = None,
                key::ENTER => {
                    st.menu = None;
                    if let (Some(e), Some((it, _))) = (entries.get(hi), l.items.get(idx)) {
                        self.menu_apply(*it, e);
                    }
                }
                _ => {}
            }
            return;
        }
        let shift = k.mods & MOD_SHIFT != 0;
        let ctrl = k.mods & MOD_CTRL != 0;
        match k.code {
            key::ESC => {
                if st.edit {
                    st.edit = false;
                } else if !st.query.is_empty() {
                    st.query.clear();
                    st.sel = 0;
                    st.scroll = 0;
                } else {
                    self.close_panels();
                }
            }
            key::LEFT => st.sel = st.sel.saturating_sub(1),
            key::RIGHT => st.sel = (st.sel + 1).min(n.saturating_sub(1)),
            key::UP | key::DOWN => {
                let rects: Vec<Rect> = l.items.iter().map(|(_, r)| *r).collect();
                st.sel = nav_vertical(&rects, st.sel, if k.code == key::UP { -1 } else { 1 });
            }
            key::PAGE_DOWN | key::PAGE_UP if st.query.is_empty() => {
                let c = controls::CATEGORIES.len();
                st.category = if k.code == key::PAGE_DOWN { (st.category + 1) % c } else { (st.category + c - 1) % c };
                st.sel = 0;
                st.scroll = 0;
            }
            key::ENTER => {
                if let Some((it, _)) = l.items.get(st.sel).copied() {
                    if st.edit {
                        self.toggle_in_cc(it.tile());
                    } else {
                        self.start_activate(it);
                    }
                }
                return;
            }
            KEY_F10 | KEY_MENU if shift || k.code == KEY_MENU => {
                if n > 0 {
                    st.menu = Some((st.sel, 0));
                }
            }
            KEY_E if ctrl => st.edit = !st.edit,
            key::BACKSPACE => {
                st.query.pop();
                st.sel = 0;
                st.scroll = 0;
            }
            _ if k.ch >= 0x20 && k.mods & (MOD_CTRL | MOD_ALT | MOD_SUPER) == 0 => {
                if let Some(c) = char::from_u32(k.ch)
                    && st.query.len() < 40
                {
                    st.query.push(c);
                    st.sel = 0;
                    st.scroll = 0;
                }
            }
            _ => {}
        }
        self.sh.start.scroll_to_selection();
    }

    fn start_activate(&mut self, it: Item) {
        match it {
            Item::App(a) => self.launch(a),
            Item::Tile(t) => {
                let kind = controls::info(t).kind;
                if kind != Kind::Toggle {
                    self.close_panels();
                }
                self.activate_tile(t);
            }
        }
    }

    fn toggle_in_cc(&mut self, t: Tile) {
        if let Some(p) = self.settings.layout.iter().position(|x| *x == t) {
            self.settings.layout.remove(p);
        } else {
            self.settings.layout.push(t);
        }
        self.settings_changed(false);
    }

    fn menu_apply(&mut self, it: Item, entry: &str) {
        match entry {
            shell::MENU_OPEN => self.start_activate(it),
            shell::MENU_ADD | shell::MENU_REMOVE => self.toggle_in_cc(it.tile()),
            _ => {}
        }
        self.sh.dirty = true;
    }

    fn cc_key(&mut self, k: Key) {
        self.sh.dirty = true;
        let (tiles, _, _) = self.sh.cc.layout(&self.settings);
        let n = tiles.len();
        let f = self.sh.cc.focus.min(n.saturating_sub(1));
        let focused = tiles.get(f).map(|(t, _)| *t);
        let slider = focused.filter(|t| controls::info(*t).kind == Kind::Slider);
        let ctrl = k.mods & MOD_CTRL != 0;
        match k.code {
            key::ESC => {
                if self.sh.cc.edit {
                    self.sh.cc.edit = false;
                } else {
                    self.close_panels();
                }
            }
            key::LEFT | key::RIGHT if self.sh.cc.edit && ctrl => {
                let to = if k.code == key::LEFT { f.checked_sub(1) } else { Some(f + 1).filter(|&t| t < n) };
                if let Some(to) = to {
                    self.settings.layout.swap(f, to);
                    self.sh.cc.focus = to;
                    self.settings_changed(false);
                }
            }
            key::LEFT | key::RIGHT if slider.is_some() && !self.sh.cc.edit => {
                let t = slider.unwrap_or(Tile::Sound);
                let cur = if t == Tile::Display { self.settings.brightness } else { self.settings.volume } as i32;
                self.adjust_slider(t, cur + if k.code == key::LEFT { -10 } else { 10 });
            }
            key::LEFT => self.sh.cc.focus = f.saturating_sub(1),
            key::RIGHT => self.sh.cc.focus = (f + 1).min(n.saturating_sub(1)),
            key::UP | key::DOWN => {
                let rects: Vec<Rect> = tiles.iter().map(|(_, r)| *r).collect();
                self.sh.cc.focus = nav_vertical(&rects, f, if k.code == key::UP { -1 } else { 1 });
            }
            key::DELETE | key::BACKSPACE if self.sh.cc.edit => {
                if f < self.settings.layout.len() {
                    self.settings.layout.remove(f);
                    self.sh.cc.focus = f.min(self.settings.layout.len().saturating_sub(1));
                    self.settings_changed(false);
                }
            }
            KEY_E if ctrl => self.sh.cc.edit = !self.sh.cc.edit,
            key::ENTER | KEY_SPACE if !self.sh.cc.edit => {
                if let Some(t) = focused {
                    self.activate_tile(t);
                }
            }
            _ => {}
        }
    }

    fn clip_key(&mut self, k: Key, sel: usize) {
        self.sh.dirty = true;
        let n = self.sh.clips.len();
        match k.code {
            key::ESC => self.sh.clip = None,
            key::UP => self.sh.clip = Some(sel.saturating_sub(1)),
            key::DOWN => self.sh.clip = Some((sel + 1).min(n.saturating_sub(1))),
            key::DELETE if sel < n => {
                self.sh.clips.remove(sel);
                self.sh.clip = Some(sel.min(self.sh.clips.len().saturating_sub(1)));
            }
            key::ENTER if sel < n => {
                let text = self.sh.clips.remove(sel);
                self.sh.clips.insert(0, text.clone());
                self.sh.clip = None;
                if let Some(id) = self.focus
                    && let Some(w) = self.window(id)
                {
                    self.events.push(Event::Paste { window: id, source: w.source, text });
                }
            }
            _ => {}
        }
    }

    // ── pointer ─────────────────────────────────────────────────────────────

    /// Pointer handling for panels and the tray. Returns true if consumed.
    pub(crate) fn panel_pointer(&mut self, x: i32, y: i32, pressed: bool, rpressed: bool, held: bool) -> bool {
        // Slider drag in Control Center.
        if let Some(t) = self.sh.slider {
            if !held {
                self.sh.slider = None;
                return true;
            }
            if let Some(cr) = self.panel_rect(PanelKind::ControlCenter) {
                let (tiles, _, _) = self.sh.cc.layout(&self.settings);
                if let Some((_, r)) = tiles.iter().find(|(tt, _)| *tt == t) {
                    let tr = shell::slider_track(*r);
                    let v = ((x - cr.x - tr.x) * 100) / tr.w.max(1);
                    self.adjust_slider(t, v);
                    self.sh.dirty = true;
                }
            }
            return true;
        }
        if !pressed && !rpressed {
            return false;
        }
        let panels = self.wanted_panels();
        let hit = panels.iter().rev().find(|p| p.1.contains(x, y)).map(|p| (p.0, p.1));
        match hit {
            Some((PanelKind::Start, r)) => {
                self.start_click(x - r.x, y - r.y, rpressed);
                true
            }
            Some((PanelKind::ControlCenter, r)) => {
                self.cc_click(x - r.x, y - r.y);
                true
            }
            Some((PanelKind::Clipboard, r)) => {
                let row = ((y - r.y - 44) / CLIP_ROW).max(0) as usize;
                if row < self.sh.clips.len() {
                    self.clip_key(Key { code: key::ENTER, pressed: true, ch: 0, mods: 0 }, row);
                }
                true
            }
            Some((PanelKind::Toast(_), _)) => {
                self.toggle_nc();
                true
            }
            Some((PanelKind::Notifications, _)) | Some((PanelKind::Switcher, _)) => true,
            None => {
                let any = self.sh.start.open || self.sh.cc.open || self.sh.nc || self.sh.clip.is_some();
                if any && !self.taskbar.rect.contains(x, y) {
                    self.close_panels();
                    return true;
                }
                false
            }
        }
    }

    fn start_click(&mut self, x: i32, y: i32, right: bool) {
        self.sh.dirty = true;
        let l = self.sh.start.layout();
        if let Some((m, entries)) = self.sh.start.menu_rect(&l, &self.settings) {
            let idx = self.sh.start.menu.map_or(0, |m| m.0);
            self.sh.start.menu = None;
            if m.contains(x, y) {
                if let Some(k) = (0..entries.len()).find(|&k| Start::menu_entry_rect(m, k).contains(x, y))
                    && let Some((it, _)) = l.items.get(idx)
                {
                    self.menu_apply(*it, entries[k]);
                }
                return;
            }
        }
        if l.edit_btn.contains(x, y) {
            self.sh.start.edit = !self.sh.start.edit;
            return;
        }
        if self.sh.start.edit && l.done.contains(x, y) {
            self.sh.start.edit = false;
            return;
        }
        if let Some(i) = l.categories.iter().position(|r| r.contains(x, y)) {
            let st = &mut self.sh.start;
            st.category = i;
            st.query.clear();
            st.sel = 0;
            st.scroll = 0;
            return;
        }
        if let Some(i) = l.items.iter().position(|(_, r)| r.inflate(4).contains(x, y) && l.gallery.contains(x, y)) {
            self.sh.start.sel = i;
            let it = l.items[i].0;
            if right {
                self.sh.start.menu = Some((i, 0));
            } else if self.sh.start.edit {
                self.toggle_in_cc(it.tile());
            } else {
                self.start_activate(it);
            }
        }
    }

    fn cc_click(&mut self, x: i32, y: i32) {
        self.sh.dirty = true;
        if Cc::edit_button().contains(x, y) {
            self.sh.cc.edit = !self.sh.cc.edit;
            return;
        }
        let (tiles, slots, _) = self.sh.cc.layout(&self.settings);
        if self.sh.cc.edit {
            if let Some(i) = tiles.iter().position(|(_, r)| Rect::new(r.x - 8, r.y - 8, 24, 24).contains(x, y)) {
                self.settings.layout.remove(i);
                self.settings_changed(false);
            } else if slots.iter().any(|r| r.contains(x, y)) {
                // Empty slot: open the gallery in edit mode to pick a control.
                self.close_panels();
                self.toggle_start();
                self.sh.start.edit = true;
            }
            return;
        }
        if let Some(i) = tiles.iter().position(|(_, r)| r.contains(x, y)) {
            let (t, r) = tiles[i];
            self.sh.cc.focus = i;
            if controls::info(t).kind == Kind::Slider {
                let tr = shell::slider_track(r);
                if tr.inflate(6).contains(x, y) {
                    self.adjust_slider(t, ((x - tr.x) * 100) / tr.w.max(1));
                    self.sh.slider = Some(t);
                }
            } else {
                self.activate_tile(t);
            }
        }
    }

    /// Taskbar clicks on the start button and tray. Returns true if consumed.
    pub(crate) fn tray_click(&mut self, id: u32) -> bool {
        match id {
            0 => self.toggle_start(),
            TRAY_CC => self.toggle_cc(),
            TRAY_CLOCK => self.toggle_nc(),
            _ => {
                self.close_panels();
                return false;
            }
        }
        true
    }

    // ── time ────────────────────────────────────────────────────────────────

    pub(crate) fn shell_tick(&mut self) {
        let now = self.now_ms;
        if let Some(end) = self.sh.timer_end
            && now >= end
        {
            self.sh.timer_end = None;
            self.notify("Timer", "Your 5-minute timer is done.");
        }
        let before = self.sh.toasts.len();
        self.sh.toasts.retain(|t| now.saturating_sub(t.at_ms) < shell::TOAST_MS);
        if self.sh.toasts.len() != before {
            self.sh.dirty = true;
        }
        let sec = now / 1000;
        if sec != self.sh.last_second {
            self.sh.last_second = sec;
            if self.sh.timer_end.is_some() && (self.sh.cc.open || self.sh.start.open) {
                self.sh.dirty = true;
            }
        }
    }

    // ── panel geometry and painting ─────────────────────────────────────────

    /// The panels that should be on screen, bottom to top: (kind, rect, radius, tier).
    pub(crate) fn wanted_panels(&self) -> Vec<(PanelKind, Rect, f32, Tier)> {
        let mut v = Vec::new();
        let bottom = self.h - crate::TASKBAR_H - 2 * crate::TASKBAR_GAP - 10;
        if !self.sh.nc {
            let mut y = bottom;
            for i in 0..self.sh.toasts.len() {
                y -= shell::TOAST_H;
                v.push((
                    PanelKind::Toast(i),
                    Rect::new(self.w - shell::TOAST_W - 12, y, shell::TOAST_W, shell::TOAST_H),
                    RADIUS_XL,
                    TIER_MEDIUM,
                ));
                y -= 10;
            }
        }
        if self.sh.start.open {
            let x = (self.w - shell::START_W) / 2;
            let y = (bottom - shell::START_H).max(8);
            v.push((
                PanelKind::Start,
                Rect::new(x, y, shell::START_W, shell::START_H.min(bottom - 8)),
                RADIUS_PANEL,
                TIER_HEAVY,
            ));
        }
        if self.sh.cc.open {
            let (_, _, h) = self.sh.cc.layout(&self.settings);
            let h = h.min(bottom - 8);
            v.push((
                PanelKind::ControlCenter,
                Rect::new(self.w - shell::CC_W - 12, bottom - h, shell::CC_W, h),
                RADIUS_PANEL,
                TIER_HEAVY,
            ));
        }
        if self.sh.nc {
            v.push((
                PanelKind::Notifications,
                Rect::new(self.w - shell::NC_W - 12, 12, shell::NC_W, bottom - 12),
                RADIUS_PANEL,
                TIER_HEAVY,
            ));
        }
        if self.sh.clip.is_some() {
            let n = self.sh.clips.len().clamp(1, 10) as i32;
            let h = 56 + n * CLIP_ROW;
            v.push((
                PanelKind::Clipboard,
                Rect::new((self.w - CLIP_W) / 2, bottom - h, CLIP_W, h),
                RADIUS_PANEL,
                TIER_HEAVY,
            ));
        }
        if let Some(sw) = &self.sh.switcher {
            let n = sw.ids.len() as i32;
            let per_row = ((self.w - 80) / (SWITCH_CARD_W + 12)).clamp(1, 8);
            let rows = (n + per_row - 1) / per_row;
            let w = n.min(per_row) * (SWITCH_CARD_W + 12) + 20;
            let h = rows * (SWITCH_CARD_H + 12) + 20;
            v.push((
                PanelKind::Switcher,
                Rect::new((self.w - w) / 2, (self.h - h) / 2, w, h),
                RADIUS_PANEL,
                TIER_HEAVY,
            ));
        }
        v
    }

    fn paint_panel(&self, kind: PanelKind, w: i32, h: i32) -> Vec<u32> {
        let mut px = vec![0u32; (w.max(1) * h.max(1)) as usize];
        let mut b = Buf { px: &mut px, w, h };
        let s = &self.settings;
        let p = s.palette();
        let (now, timer) = (self.now_ms, self.sh.timer_end);
        match kind {
            PanelKind::Start => self.sh.start.paint(&mut b, s, now, timer),
            PanelKind::ControlCenter => self.sh.cc.paint(&mut b, s, now, timer),
            PanelKind::Toast(i) => {
                if let Some(t) = self.sh.toasts.get(i) {
                    let ic = Rect::new(14, 14, 36, 36);
                    b.fill(ic, 10.0, p.accent);
                    b.icon(controls::Glyph::Note, ic.inflate(-9), p.on_accent);
                    let tf = face(13, Weight::Semibold).ellipsize(&t.title, w - 76);
                    b.text(62, 14, &tf, 13, Weight::Semibold, p.text);
                    let bf = face(12, Weight::Regular).ellipsize(&t.body, w - 76);
                    b.text(62, 34, &bf, 12, Weight::Regular, p.text2);
                }
            }
            PanelKind::Notifications => {
                shell::paint_calendar(&mut b, Rect::new(20, 18, w - 40, 260), self.unix_now(), &p);
                let mut y = 300;
                b.fill(Rect::new(16, y - 12, w - 32, 1), 0.0, p.hairline);
                b.text(20, y, "Notifications", 13, Weight::Semibold, p.text);
                if self.sh.notices.is_empty() {
                    b.text(20, y + 28, "No new notifications", 12, Weight::Regular, p.text3);
                } else {
                    b.text(
                        w - 20 - face(11, Weight::Regular).measure("Delete to clear"),
                        y + 2,
                        "Delete to clear",
                        11,
                        Weight::Regular,
                        p.text3,
                    );
                }
                y += 28;
                for n in &self.sh.notices {
                    if y + 62 > h - 8 {
                        break;
                    }
                    let card = Rect::new(14, y, w - 28, 58);
                    b.fill(card, RADIUS_LG, p.tile);
                    let tf = face(13, Weight::Semibold).ellipsize(&n.title, card.w - 28);
                    b.text(card.x + 14, card.y + 10, &tf, 13, Weight::Semibold, p.text);
                    let bf = face(12, Weight::Regular).ellipsize(&n.body, card.w - 28);
                    b.text(card.x + 14, card.y + 31, &bf, 12, Weight::Regular, p.text2);
                    y += 66;
                }
            }
            PanelKind::Clipboard => {
                b.text(18, 16, "Clipboard history", 13, Weight::Semibold, p.text);
                let hint = "Enter to paste · Delete to remove";
                b.text(w - 18 - face(11, Weight::Regular).measure(hint), 18, hint, 11, Weight::Regular, p.text3);
                let sel = self.sh.clip.unwrap_or(0);
                if self.sh.clips.is_empty() {
                    b.text(18, 56, "Nothing copied yet", 12, Weight::Regular, p.text3);
                }
                for (i, c) in self.sh.clips.iter().take(10).enumerate() {
                    let r = Rect::new(10, 44 + i as i32 * CLIP_ROW, w - 20, CLIP_ROW - 6);
                    b.fill(r, RADIUS_MD, if i == sel { p.accent } else { p.tile });
                    let line: String = c.chars().map(|ch| if ch == '\n' { ' ' } else { ch }).collect();
                    let t = face(13, Weight::Regular).ellipsize(&line, r.w - 24);
                    b.text(r.x + 12, r.y + 11, &t, 13, Weight::Regular, if i == sel { p.on_accent } else { p.text });
                }
            }
            PanelKind::Switcher => {
                if let Some(sw) = &self.sh.switcher {
                    let per_row = ((self.w - 80) / (SWITCH_CARD_W + 12)).clamp(1, 8) as usize;
                    for (i, id) in sw.ids.iter().enumerate() {
                        let (cx, cy) = ((i % per_row) as i32, (i / per_row) as i32);
                        let card = Rect::new(
                            16 + cx * (SWITCH_CARD_W + 12),
                            16 + cy * (SWITCH_CARD_H + 12),
                            SWITCH_CARD_W,
                            SWITCH_CARD_H,
                        );
                        b.fill(card, RADIUS_LG, if i == sw.sel { p.tile_hi } else { p.tile });
                        if i == sw.sel {
                            b.ring(card, RADIUS_LG, 2, p.accent);
                        }
                        if let Some((tw, th, tp)) = sw.thumbs.get(i) {
                            let (ox, oy) = (card.x + (card.w - tw) / 2, card.y + 12);
                            for y in 0..*th {
                                for x in 0..*tw {
                                    let (dx, dy) = (ox + x, oy + y);
                                    if dx >= 0 && dy >= 0 && dx < w && dy < h {
                                        b.px[(dy * w + dx) as usize] =
                                            0xFF00_0000 | (tp[(y * tw + x) as usize] & 0x00FF_FFFF);
                                    }
                                }
                            }
                        }
                        let title = self.window(*id).map(|w| w.title.as_str()).unwrap_or("");
                        b.text_center(
                            Rect::new(card.x + 8, 0, card.w - 16, 0),
                            card.bottom() - 26,
                            title,
                            12,
                            Weight::Semibold,
                            p.text,
                        );
                    }
                }
            }
        }
        px
    }

    /// Bring the panel list in line with the shell state; adds the right damage.
    pub(crate) fn sync_panels(&mut self) {
        if !self.sh.dirty {
            return;
        }
        self.sh.dirty = false;
        self.taskbar.fg_valid = false;
        let base = self.windows.len() as i32 + 1;
        let wanted = self.wanted_panels();
        let mut old = core::mem::take(&mut self.panels);
        let mut new = Vec::new();
        for (k, (kind, rect, radius, tier)) in wanted.into_iter().enumerate() {
            let content = self.paint_panel(kind, rect.w, rect.h);
            let z = base + k as i32;
            let cache = match old.iter().position(|p| p.kind == kind && p.rect == rect) {
                Some(i) => old.remove(i).cache,
                None => {
                    if let Some(i) = old.iter().position(|p| p.kind == kind) {
                        let o = old.remove(i);
                        self.damage(o.rect.inflate(2), z);
                    }
                    None
                }
            };
            self.damage(rect.inflate(2), z);
            new.push(Panel { kind, rect, radius, tier, cache, content });
        }
        for o in old {
            self.damage(o.rect.inflate(2), base);
        }
        self.panels = new;
    }

    pub(crate) fn ensure_panel(&mut self, k: usize) {
        if self.panels[k].cache.is_some() {
            return;
        }
        let (r, radius, tier) = (self.panels[k].rect, self.panels[k].radius, self.panels[k].tier);
        let style = GlassStyle {
            tier,
            radius,
            dark: self.settings.dark,
            focused: true,
            solid: self.settings.reduce_transparency,
            tint_boost: 0,
        };
        let b = r.inflate(crate::tier_reach(tier)).intersect(&Rect::new(0, 0, self.w, self.h)).unwrap_or(r);
        let n = self.windows.len();
        let icon_of = |_: u32| Rect::default();
        let below = core::mem::take(&mut self.panels);
        Desktop::compose(
            &mut self.scratch,
            &self.wall,
            &self.windows,
            n,
            Some(&self.taskbar),
            &below[..k],
            b,
            &icon_of,
        );
        self.panels = below;
        self.scratch.set_clip(b);
        lumen_glass::shadow(&mut self.scratch, r, radius, 3, self.settings.dark);
        self.scratch.set_clip(r);
        lumen_glass::glass(&mut self.scratch, r, &style);
        self.scratch.reset_clip();
        self.panels[k].cache = Some(crate::capture(&self.scratch, r, radius, false));
        self.stats.caches_rebuilt += 1;
        self.stats.last_rebuilds += 1;
    }

    /// Brightness and Night Light, applied to composed pixels in `r`.
    pub(crate) fn post_process(&mut self, r: Rect) {
        let b = self.settings.brightness.clamp(10, 100) as u32;
        let night = self.settings.night_light;
        if b >= 100 && !night {
            return;
        }
        let (gm, bm) = if night { (232u32, 178u32) } else { (256, 256) };
        let w = self.w;
        for y in r.y.max(0)..r.bottom().min(self.h) {
            let row = (y * w) as usize;
            for x in r.x.max(0)..r.right().min(w) {
                let p = &mut self.screen.px[row + x as usize];
                let (rr, gg, bb) = ((*p >> 16) & 0xFF, (*p >> 8) & 0xFF, *p & 0xFF);
                let rr = rr * b / 100;
                let gg = (gg * b / 100) * gm / 256;
                let bb = (bb * b / 100) * bm / 256;
                *p = (rr << 16) | (gg << 8) | bb;
            }
        }
    }

    /// Paint the taskbar's foreground (app icons, tray, clock) into an ARGB buffer.
    pub(crate) fn paint_taskbar_fg(&self) -> Vec<u32> {
        let r = self.taskbar.rect;
        let mut px = vec![0u32; (r.w.max(1) * r.h.max(1)) as usize];
        let mut b = Buf { px: &mut px, w: r.w, h: r.h };
        let p = self.settings.palette();
        for (id, ir) in &self.taskbar.icons {
            let ir = Rect::new(ir.x - r.x, ir.y - r.y, ir.w, ir.h);
            match *id {
                0 => {
                    // Start button: four-petal mark in the accent colour.
                    if self.sh.start.open {
                        b.fill(ir, 10.0, p.tile_hi);
                    }
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        b.fill(
                            Rect::new(ir.x + 10 + dx * 11, ir.y + 10 + dy * 11, 9, 9),
                            3.0,
                            if dx == dy { p.accent } else { p.accent.with_alpha(170) },
                        );
                    }
                }
                TRAY_CC => {
                    if self.sh.cc.open {
                        b.fill(ir, 10.0, p.tile_hi);
                    }
                    let g = [controls::Glyph::Wifi, controls::Glyph::Speaker, controls::Glyph::Battery];
                    for (k, gl) in g.iter().enumerate() {
                        b.icon(*gl, Rect::new(ir.x + 8 + k as i32 * 24, ir.y + 11, 18, 18), p.text);
                    }
                }
                TRAY_CLOCK => {
                    if self.sh.nc {
                        b.fill(ir, 10.0, p.tile_hi);
                    }
                    let (t, d) = shell::clock_text(self.unix_now());
                    b.text_center(ir, ir.y + 5, &t, 13, Weight::Semibold, p.text);
                    b.text_center(ir, ir.y + 22, &d, 11, Weight::Regular, p.text2);
                    if !self.sh.notices.is_empty() && !self.settings.focus {
                        b.fill(Rect::new(ir.right() - 8, ir.y + 4, 6, 6), 3.0, p.accent);
                    }
                }
                wid => {
                    let Some(w) = self.window(wid) else { continue };
                    let app = App::from_title(&w.title);
                    let acc = ACCENTS[app.map_or((wid as usize * 3) % ACCENTS.len(), |a| a.accent())];
                    let alpha = if w.minimized { 130 } else { 240 };
                    b.fill(ir.inflate(-2), 10.0, acc.color.with_alpha(alpha));
                    match app {
                        Some(a) => b.icon(a.glyph(), ir.inflate(-11), acc.on),
                        None => {
                            let letter: String = w.title.chars().take(1).collect();
                            b.text_center(ir, ir.y + 11, &letter, 15, Weight::Semibold, acc.on);
                        }
                    }
                    if !w.minimized {
                        let focused = self.focus == Some(wid);
                        let (dw, col) = if focused { (12, p.accent) } else { (4, p.text2) };
                        b.fill(Rect::new(ir.x + (ir.w - dw) / 2, ir.bottom() + 1, dw, 3), 1.5, col);
                    }
                }
            }
        }
        px
    }
}
