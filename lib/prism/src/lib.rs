//! # Prism — compositor core
//!
//! Platform-independent (`no_std + alloc`): the OS service (`services/prism`) and the host tool
//! (`tools/prism-hosted`) drive the same [`Desktop`].
//!
//! ## Rendering model (CPU reference renderer)
//! * The wallpaper is rendered once and cached.
//! * Every window and the taskbar has a **glass cache**: the final pixels of its glass chrome
//!   (blurred backdrop + tint + border + decorations) and its coverage. A cache is rebuilt only
//!   when the window moves, resizes, changes focus or title, or when **damage from a layer
//!   beneath it** touches its bounds plus blur reach.
//! * Damage is a list of rectangles tagged with the z-index of the layer that caused it. Damage
//!   from layer `s` can only invalidate caches of layers above `s`. Cursor and HUD damage never
//!   invalidates anything.
//! * A frame recomposes only the damaged rectangles: wallpaper, then per window shadow mask,
//!   glass cache and client content (ARGB), then taskbar, HUD and cursor.
//! * Moves, snaps and minimize animate a **snapshot** of the window (scaled or genie-warped)
//!   and rebuild real glass once the motion ends, so the CPU path stays interactive.

#![no_std]

extern crate alloc;

pub mod controls;
pub mod demo;
pub mod icons;
pub mod panels;
pub mod shell;

pub use panels::PanelKind;
pub use shell::Settings;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use lumen_glass::tokens::*;
use lumen_glass::{Canvas, FontWeight, GlassStyle, RasterHeight, Rect, Rgba, ShadowMask, Shape, Spans};
use lumen_proto::input::{Key, key};

pub const TITLE_H: i32 = 38;
pub const CONTENT_MARGIN: i32 = 8;
pub const TASKBAR_H: i32 = 52;
pub const TASKBAR_GAP: i32 = 8;
const ICON: i32 = 40;
const ICON_PITCH: i32 = 48;
const MIN_W: i32 = 200;
const MIN_H: i32 = 120;
const MAX_DAMAGE_RECTS: usize = 32;
/// Damage that must not invalidate any glass cache (cursor, HUD, animation frames).
const TOP: i32 = i32::MAX;

/// Window content: an ARGB buffer owned by Prism (demo windows) or shared with a client.
pub enum Pixels {
    Owned(Vec<u32>),
    /// Shared memory mapped from a client's VMO.
    Shared {
        ptr: *const u32,
        len: usize,
    },
}

impl Pixels {
    pub fn slice(&self) -> &[u32] {
        match self {
            Pixels::Owned(v) => v,
            // SAFETY: the platform guarantees the mapping stays valid while the window exists.
            Pixels::Shared { ptr, len } => unsafe { core::slice::from_raw_parts(*ptr, *len) },
        }
    }
}

pub struct Content {
    pub w: i32,
    pub h: i32,
    pub pixels: Pixels,
}

impl Content {
    pub fn blank(w: i32, h: i32) -> Content {
        Content { w, h, pixels: Pixels::Owned(vec![0; (w.max(0) * h.max(0)) as usize]) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Floating,
    Maximized,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Content drawn by Prism itself (regenerated on resize).
    Demo(demo::Kind),
    /// A client surface; the platform owns the buffer.
    Client { client: u32, surface: u32 },
}

struct GlassCache {
    rect: Rect,
    focused: bool,
    px: Vec<u32>,
    cov: Vec<u8>,
}

#[derive(Clone, Copy)]
enum AnimKind {
    /// Move/resize: snapshot scaled from `from` to `to`.
    Place { from: Rect, to: Rect },
    /// Minimize (`reverse` = restore): genie toward the taskbar icon.
    Genie { reverse: bool },
}

struct Anim {
    kind: AnimKind,
    x: f32,
    v: f32,
    snapshot: Canvas,
    last_bounds: Rect,
}

pub struct Window {
    pub id: u32,
    pub title: String,
    pub rect: Rect,
    pub source: Source,
    pub content: Content,
    pub minimized: bool,
    pub placement: Placement,
    restore: Rect,
    cache: Option<GlassCache>,
    shadow: Option<ShadowMask>,
    anim: Option<Anim>,
    /// Snapshot shown while dragging.
    drag_snapshot: Option<Canvas>,
}

impl Window {
    pub fn content_rect(&self) -> Rect {
        content_rect(self.rect)
    }
}

pub fn content_rect(r: Rect) -> Rect {
    Rect::new(
        r.x + CONTENT_MARGIN,
        r.y + TITLE_H,
        (r.w - 2 * CONTENT_MARGIN).max(0),
        (r.h - TITLE_H - CONTENT_MARGIN).max(0),
    )
}

/// Notifications for the platform (to forward to clients or act on).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Close {
        window: u32,
        source: Source,
    },
    Focus {
        window: u32,
        source: Source,
        focused: bool,
    },
    /// The window's content area changed size; the platform must supply a new buffer.
    Resize {
        window: u32,
        source: Source,
        w: i32,
        h: i32,
    },
    Key {
        window: u32,
        source: Source,
        key: Key,
    },
    /// The shell asks the platform to start an app (init holds the program images).
    Launch {
        program: String,
        arg: String,
    },
    /// Write a file (screenshots).
    SaveFile {
        path: String,
        data: Vec<u8>,
    },
    /// Settings changed: persist this text and broadcast the theme to clients.
    SettingsChanged(String),
    /// Paste text from clipboard history into a window.
    Paste {
        window: u32,
        source: Source,
        text: String,
    },
    /// Geometry settled (for logs/tests).
    Placed {
        window: u32,
        rect: Rect,
        placement: Placement,
        minimized: bool,
    },
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub frames: u64,
    pub last_frame_us: u64,
    pub last_pixels: u64,
    pub caches_rebuilt: u64,
    pub last_rebuilds: u32,
}

#[derive(Clone, Copy)]
enum Drag {
    Move { window: u32, dx: i32, dy: i32, start: Rect },
}

struct Taskbar {
    rect: Rect,
    cache: Option<GlassCache>,
    /// (window id, icon rect); window id 0 = start button.
    icons: Vec<(u32, Rect)>,
    clock: String,
    /// Foreground (icons, tray, clock) as ARGB, repainted when anything on it changes.
    fg: Vec<u32>,
    fg_valid: bool,
}

pub struct Desktop {
    pub w: i32,
    pub h: i32,
    pub windows: Vec<Window>,
    focus: Option<u32>,
    next_id: u32,
    wall: Canvas,
    screen: Canvas,
    scratch: Canvas,
    damage: Vec<(Rect, i32)>,
    cursor: (i32, i32),
    buttons: u8,
    drag: Option<Drag>,
    taskbar: Taskbar,
    hud: bool,
    pub animations: bool,
    pub stats: Stats,
    events: Vec<Event>,
    now_ms: u64,
    pub settings: shell::Settings,
    sh: panels::ShellState,
    panels: Vec<panels::Panel>,
}

fn tier_reach(t: lumen_glass::Tier) -> i32 {
    3 * t.sigma_px + t.downsample * 2
}

fn merge_damage(list: &mut Vec<(Rect, i32)>, r: Rect, src: i32) {
    if r.is_empty() {
        return;
    }
    list.push((r, src));
    if list.len() > MAX_DAMAGE_RECTS {
        let min_src = list.iter().map(|d| d.1).min().unwrap_or(src);
        let b = list.iter().fold(Rect::default(), |acc, d| acc.union(&d.0));
        list.clear();
        list.push((b, min_src));
    }
}

fn controls(r: Rect) -> [Rect; 3] {
    core::array::from_fn(|i| Rect::new(r.x + 16 + i as i32 * 20, r.y + 13, 12, 12))
}

const CONTROL_COLORS: [Rgba; 3] =
    [Rgba::rgb(0xFF, 0x5F, 0x57), Rgba::rgb(0xFE, 0xBC, 0x2E), Rgba::rgb(0x28, 0xC8, 0x40)];

impl Desktop {
    pub fn new(w: i32, h: i32) -> Desktop {
        let mut wall = Canvas::new(w, h);
        lumen_glass::wallpaper(&mut wall);
        let mut d = Desktop {
            w,
            h,
            windows: Vec::new(),
            focus: None,
            next_id: 1,
            screen: Canvas::from_pixels(w, h, wall.px.clone()),
            scratch: Canvas::new(w, h),
            wall,
            damage: Vec::new(),
            cursor: (w / 2, h / 2),
            buttons: 0,
            drag: None,
            taskbar: Taskbar {
                rect: Rect::default(),
                cache: None,
                icons: Vec::new(),
                clock: String::new(),
                fg: Vec::new(),
                fg_valid: false,
            },
            hud: false,
            animations: true,
            stats: Stats::default(),
            events: Vec::new(),
            now_ms: 0,
            settings: shell::Settings::default(),
            sh: panels::ShellState::default(),
            panels: Vec::new(),
        };
        d.layout_taskbar();
        d.damage_all();
        d
    }

    /// The area windows may occupy (screen minus the taskbar).
    pub fn work_area(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h - TASKBAR_H - 2 * TASKBAR_GAP)
    }

    pub fn screen(&self) -> &Canvas {
        &self.screen
    }

    /// Show or hide the performance overlay (Win+G).
    pub fn set_hud(&mut self, on: bool) {
        if self.hud != on {
            self.hud = on;
            let r = self.hud_rect();
            self.damage(r, -1);
        }
    }

    pub fn hud(&self) -> bool {
        self.hud
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }

    /// Taskbar icon rectangles: (window id, rect); id 0 is the start button.
    pub fn taskbar_icons(&self) -> &[(u32, Rect)] {
        &self.taskbar.icons
    }

    pub fn focused(&self) -> Option<u32> {
        self.focus
    }

    pub fn cursor(&self) -> (i32, i32) {
        self.cursor
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    pub fn window(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub fn damage_all(&mut self) {
        self.damage.clear();
        self.damage.push((Rect::new(0, 0, self.w, self.h), -1));
        for w in &mut self.windows {
            w.cache = None;
        }
        self.taskbar.cache = None;
        self.taskbar.fg_valid = false;
        for p in &mut self.panels {
            p.cache = None;
        }
        self.sh.dirty = true;
    }

    fn damage(&mut self, r: Rect, src: i32) {
        if let Some(r) = r.intersect(&Rect::new(0, 0, self.w, self.h)) {
            merge_damage(&mut self.damage, r, src);
        }
    }

    fn window_bounds(&self, i: usize) -> Rect {
        let w = &self.windows[i];
        match &w.shadow {
            Some(s) => s.bounds(w.rect.x, w.rect.y),
            None => w.rect.inflate(80),
        }
    }

    // ── windows ─────────────────────────────────────────────────────────────

    pub fn add_window(&mut self, title: &str, rect: Rect, source: Source, content: Content) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.windows.push(Window {
            id,
            title: title.into(),
            rect,
            source,
            content,
            minimized: false,
            placement: Placement::Floating,
            restore: rect,
            cache: None,
            shadow: None,
            anim: None,
            drag_snapshot: None,
        });
        let i = self.windows.len() - 1;
        let b = self.window_bounds(i);
        self.damage(b, i as i32);
        self.set_focus(Some(id));
        self.layout_taskbar();
        self.placed(i);
        id
    }

    /// Add a Prism-drawn demo window.
    pub fn add_demo(&mut self, kind: demo::Kind, rect: Rect) -> u32 {
        let cr = content_rect(rect);
        let content = Content {
            w: cr.w,
            h: cr.h,
            pixels: Pixels::Owned(demo::render_themed(kind, cr.w, cr.h, self.settings.dark)),
        };
        self.add_window(demo::title(kind), rect, Source::Demo(kind), content)
    }

    pub fn remove_window(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        let b = self.window_bounds(i);
        self.windows.remove(i);
        self.sh.mru.retain(|&x| x != id);
        if self.sh.switcher.is_some() {
            self.sh.switcher = None;
            self.sh.dirty = true;
        }
        self.damage(b, i as i32 - 1);
        if self.focus == Some(id) {
            let next = self.windows.iter().rev().find(|w| !w.minimized).map(|w| w.id);
            self.focus = None;
            self.set_focus(next);
        }
        self.layout_taskbar();
    }

    /// Replace a window's content buffer (after a resize, or a client's first buffer).
    pub fn set_content(&mut self, id: u32, content: Content) {
        if let Some(i) = self.index(id) {
            self.windows[i].content = content;
            let r = self.windows[i].content_rect();
            self.damage(r, i as i32);
        }
    }

    /// A client updated part of its content (content coordinates).
    pub fn damage_content(&mut self, id: u32, r: Rect) {
        if let Some(i) = self.index(id) {
            let w = &self.windows[i];
            if w.minimized {
                return;
            }
            let cr = w.content_rect();
            let r = Rect::new(cr.x + r.x, cr.y + r.y, r.w, r.h);
            if let Some(r) = r.intersect(&cr) {
                self.damage(r, i as i32);
            }
        }
    }

    pub fn set_title(&mut self, id: u32, title: &str) {
        if let Some(i) = self.index(id) {
            self.windows[i].title = title.into();
            self.windows[i].cache = None;
            let r = self.windows[i].rect;
            self.damage(r, i as i32);
            self.taskbar.fg_valid = false;
        }
    }

    fn set_focus(&mut self, id: Option<u32>) {
        if self.focus == id {
            return;
        }
        let old = self.focus;
        self.focus = id;
        if let Some(id) = id {
            self.mru_touch(id);
        }
        for (wid, focused) in [(old, false), (id, true)] {
            if let Some(i) = wid.and_then(|w| self.index(w)) {
                self.windows[i].cache = None;
                let (r, src) = (self.windows[i].rect, i as i32);
                self.damage(r, src);
                let w = &self.windows[i];
                self.events.push(Event::Focus { window: w.id, source: w.source, focused });
            }
        }
        self.taskbar.fg_valid = false;
        let tr = self.taskbar.rect;
        self.damage(tr, TOP);
    }

    /// Bring a window to the front and focus it.
    pub fn raise(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        if i + 1 != self.windows.len() {
            let w = self.windows.remove(i);
            self.windows.push(w);
            let top = self.windows.len() - 1;
            self.windows[top].cache = None;
            let b = self.window_bounds(top);
            // Windows that were above it shift down to index i and lost it from their backdrop.
            self.damage(b, i as i32 - 1);
        }
        self.set_focus(Some(id));
    }

    fn set_rect(&mut self, i: usize, r: Rect, placement: Placement) {
        let r = Rect::new(r.x, r.y, r.w.max(MIN_W), r.h.max(MIN_H));
        let old = self.window_bounds(i);
        let from = self.windows[i].rect;
        let size_changed = from.w != r.w || from.h != r.h;
        if self.animations && from != r && !self.windows[i].minimized {
            let snapshot = self.snapshot(i);
            let w = &mut self.windows[i];
            w.anim = Some(Anim { kind: AnimKind::Place { from, to: r }, x: 0.0, v: 0.0, snapshot, last_bounds: old });
        }
        let dark = self.settings.dark;
        let w = &mut self.windows[i];
        w.rect = r;
        w.placement = placement;
        w.cache = None;
        if size_changed {
            w.shadow = None;
            let cr = content_rect(r);
            if let Source::Demo(k) = w.source {
                w.content =
                    Content { w: cr.w, h: cr.h, pixels: Pixels::Owned(demo::render_themed(k, cr.w, cr.h, dark)) };
            }
            let ev = Event::Resize { window: w.id, source: w.source, w: cr.w, h: cr.h };
            self.events.push(ev);
        }
        let new = self.window_bounds(i);
        let src = if self.windows[i].anim.is_some() { TOP } else { i as i32 };
        self.damage(old, src);
        self.damage(new, src);
        if self.windows[i].anim.is_none() {
            self.placed(i);
        }
    }

    fn placed(&mut self, i: usize) {
        let w = &self.windows[i];
        self.events.push(Event::Placed { window: w.id, rect: w.rect, placement: w.placement, minimized: w.minimized });
    }

    /// Snap/maximize/restore the focused window (Win+arrows).
    pub fn snap(&mut self, dir: u16) {
        let Some(id) = self.focus else { return };
        let Some(i) = self.index(id) else { return };
        let wa = self.work_area();
        let g = 8;
        let half = Rect::new(wa.x + g, wa.y + g, wa.w / 2 - g - g / 2, wa.h - 2 * g);
        let cur = self.windows[i].placement;
        match dir {
            key::LEFT => {
                self.remember(i);
                self.set_rect(i, half, Placement::Left);
            }
            key::RIGHT => {
                self.remember(i);
                self.set_rect(i, Rect::new(wa.x + wa.w / 2 + g / 2, half.y, half.w, half.h), Placement::Right);
            }
            key::UP => {
                self.remember(i);
                self.set_rect(i, Rect::new(wa.x + g, wa.y + g, wa.w - 2 * g, wa.h - 2 * g), Placement::Maximized);
            }
            key::DOWN => {
                if cur == Placement::Floating {
                    self.minimize(id);
                } else {
                    let r = self.windows[i].restore;
                    self.set_rect(i, r, Placement::Floating);
                }
            }
            _ => {}
        }
    }

    fn remember(&mut self, i: usize) {
        if self.windows[i].placement == Placement::Floating {
            self.windows[i].restore = self.windows[i].rect;
        }
    }

    pub fn toggle_maximize(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        if self.windows[i].placement == Placement::Maximized {
            let r = self.windows[i].restore;
            self.set_rect(i, r, Placement::Floating);
        } else {
            self.focus_raise_then(id, |d| d.snap(key::UP));
        }
    }

    fn focus_raise_then(&mut self, id: u32, f: impl FnOnce(&mut Desktop)) {
        self.raise(id);
        f(self);
    }

    pub fn minimize(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        if self.windows[i].minimized {
            return;
        }
        let snapshot = self.snapshot(i);
        let b = self.window_bounds(i);
        let w = &mut self.windows[i];
        w.minimized = true;
        if self.animations {
            w.anim = Some(Anim { kind: AnimKind::Genie { reverse: false }, x: 0.0, v: 0.0, snapshot, last_bounds: b });
            self.damage(b, TOP);
        } else {
            self.damage(b, i as i32);
            self.placed(i);
        }
        if self.focus == Some(id) {
            let next = self.windows.iter().rev().find(|w| !w.minimized).map(|w| w.id);
            self.set_focus(next);
        }
        self.taskbar.fg_valid = false;
        let tr = self.taskbar.rect;
        self.damage(tr, TOP);
    }

    pub fn restore(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        if !self.windows[i].minimized {
            self.raise(id);
            return;
        }
        self.windows[i].minimized = false;
        self.raise(id);
        let i = self.index(id).unwrap();
        let snapshot = self.snapshot(i);
        let b = self.window_bounds(i);
        if self.animations {
            self.windows[i].anim =
                Some(Anim { kind: AnimKind::Genie { reverse: true }, x: 0.0, v: 0.0, snapshot, last_bounds: b });
            self.damage(b, TOP);
        } else {
            self.damage(b, i as i32);
            self.placed(i);
        }
    }

    /// Request to close (clients are asked; demo windows close immediately).
    pub fn close(&mut self, id: u32) {
        let Some(w) = self.window(id) else { return };
        match w.source {
            Source::Demo(_) => self.remove_window(id),
            src => self.events.push(Event::Close { window: id, source: src }),
        }
    }

    pub fn cycle_focus(&mut self) {
        let visible: Vec<u32> = self.windows.iter().filter(|w| !w.minimized).map(|w| w.id).collect();
        if visible.len() > 1 {
            self.raise(visible[0]); // bottom-most visible becomes top: cycles through all
        }
    }

    // ── input ───────────────────────────────────────────────────────────────

    fn cursor_rect(&self) -> Rect {
        Rect::new(self.cursor.0 - 3, self.cursor.1 - 3, lumen_glass::CURSOR_W + 6, lumen_glass::CURSOR_H + 6)
    }

    /// Relative pointer motion and button state (bit 0 = left).
    pub fn pointer(&mut self, dx: i32, dy: i32, buttons: u8) {
        let old = self.cursor_rect();
        self.cursor = ((self.cursor.0 + dx).clamp(0, self.w - 1), (self.cursor.1 + dy).clamp(0, self.h - 1));
        self.damage(old, TOP);
        let new = self.cursor_rect();
        self.damage(new, TOP);
        let (x, y) = self.cursor;
        let pressed = buttons & 1 != 0 && self.buttons & 1 == 0;
        let released = buttons & 1 == 0 && self.buttons & 1 != 0;
        let rpressed = buttons & 2 != 0 && self.buttons & 2 == 0;
        self.buttons = buttons;
        if self.drag.is_none() && self.panel_pointer(x, y, pressed, rpressed, buttons & 1 != 0) {
            return;
        }
        if let Some(Drag::Move { window, dx: ox, dy: oy, start }) = self.drag {
            if let Some(i) = self.index(window) {
                let old = self.window_bounds(i);
                let w = &mut self.windows[i];
                let nr = Rect::new(x - ox, y - oy, w.rect.w, w.rect.h);
                if w.drag_snapshot.is_none() {
                    let snap = self.snapshot(i);
                    self.windows[i].drag_snapshot = Some(snap);
                }
                self.windows[i].rect = nr;
                self.windows[i].placement = Placement::Floating;
                let new = self.window_bounds(i);
                self.damage(old, TOP);
                self.damage(new, TOP);
                if released {
                    self.drag = None;
                    let w = &mut self.windows[i];
                    w.drag_snapshot = None;
                    w.cache = None;
                    let (b0, b1) = (start.inflate(80), self.window_bounds(i));
                    self.damage(b0, i as i32);
                    self.damage(b1, i as i32);
                    self.placed(i);
                }
            }
            return;
        }
        if !pressed {
            return;
        }
        // Taskbar first (it is on top).
        if self.taskbar.rect.contains(x, y) {
            let hit = self.taskbar.icons.iter().find(|(_, r)| r.contains(x, y)).map(|(id, _)| *id);
            if let Some(id) = hit
                && !self.tray_click(id)
            {
                let minimized = self.window(id).is_some_and(|w| w.minimized);
                if minimized {
                    self.restore(id);
                } else if self.focus == Some(id) {
                    self.minimize(id);
                } else {
                    self.raise(id);
                }
            }
            return;
        }
        let hit = self.windows.iter().rev().find(|w| !w.minimized && w.rect.contains(x, y)).map(|w| (w.id, w.rect));
        if let Some((id, r)) = hit {
            self.raise(id);
            let c = controls(r);
            if c[0].inflate(3).contains(x, y) {
                self.close(id);
            } else if c[1].inflate(3).contains(x, y) {
                self.minimize(id);
            } else if c[2].inflate(3).contains(x, y) {
                self.toggle_maximize(id);
            } else if y < r.y + TITLE_H {
                self.drag = Some(Drag::Move { window: id, dx: x - r.x, dy: y - r.y, start: r });
            }
        }
    }

    // ── time ────────────────────────────────────────────────────────────────

    /// Advance animations and the clock. Returns true while something is animating.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let dt = if self.now_ms == 0 { 0.016 } else { ((now_ms - self.now_ms) as f32 / 1000.0).clamp(0.001, 0.05) };
        self.now_ms = now_ms;
        let (t, d) = shell::clock_text(self.unix_now());
        let clock = alloc::format!("{t} {d}");
        if clock != self.taskbar.clock {
            self.taskbar.clock = clock;
            self.taskbar.fg_valid = false;
            let r = self.taskbar.rect;
            self.damage(r, TOP);
        }
        self.shell_tick();
        let mut animating = false;
        let mut finished = Vec::new();
        for i in 0..self.windows.len() {
            let Some(a) = self.windows[i].anim.as_mut() else { continue };
            let spring = match a.kind {
                AnimKind::Place { .. } => SPRING_DEFAULT,
                AnimKind::Genie { .. } => SPRING_GENIE,
            };
            spring.step(&mut a.x, &mut a.v, 1.0, dt);
            let done = lumen_glass::Spring::settled(a.x, a.v, 1.0);
            let last = a.last_bounds;
            let cur = self.anim_bounds(i);
            self.damage(last, TOP);
            self.damage(cur, TOP);
            if let Some(a) = self.windows[i].anim.as_mut() {
                a.last_bounds = cur;
            }
            if done {
                finished.push(i);
            } else {
                animating = true;
            }
        }
        for i in finished {
            let last = self.windows[i].anim.take().map(|a| a.last_bounds).unwrap_or_default();
            self.windows[i].cache = None;
            let b = self.window_bounds(i);
            self.damage(last, i as i32);
            self.damage(b, i as i32);
            self.taskbar.fg_valid = false;
            let tr = self.taskbar.rect;
            self.damage(tr, TOP);
            self.placed(i);
        }
        animating
    }

    fn icon_rect(&self, id: u32) -> Rect {
        self.taskbar.icons.iter().find(|(w, _)| *w == id).map(|(_, r)| *r).unwrap_or(Rect::new(
            self.w / 2,
            self.h - 40,
            40,
            40,
        ))
    }

    fn anim_bounds(&self, i: usize) -> Rect {
        let w = &self.windows[i];
        let Some(a) = &w.anim else { return w.rect };
        match a.kind {
            AnimKind::Place { from, to } => lerp_rect(from, to, a.x).union(&to).inflate(40),
            AnimKind::Genie { .. } => w.rect.union(&self.icon_rect(w.id)).inflate(40),
        }
    }

    // ── rendering ───────────────────────────────────────────────────────────

    /// Final pixels of window `i` (glass + content), for animations.
    fn snapshot(&mut self, i: usize) -> Canvas {
        self.ensure_cache(i);
        let w = &self.windows[i];
        let r = w.rect;
        let mut c = Canvas::new(r.w.max(1), r.h.max(1));
        if let Some(cache) = &w.cache {
            for y in 0..r.h {
                for x in 0..r.w {
                    let k = (y * r.w + x) as usize;
                    c.px[k] = cache.px[k];
                }
            }
        }
        let cr = w.content_rect();
        lumen_glass::blend_argb(
            &mut c,
            cr.x - r.x,
            cr.y - r.y,
            w.content.w.min(cr.w),
            w.content.h.min(cr.h),
            &crop(&w.content, cr.w, cr.h),
        );
        c
    }

    fn hud_rect(&self) -> Rect {
        Rect::new(self.w - 300, 12, 288, 30)
    }

    fn layout_taskbar(&mut self) {
        let n = self.windows.len() as i32;
        let (tray_w, clock_w) = (80, 84);
        let width = 12 + ICON_PITCH * (n + 1) + 16 + tray_w + 4 + clock_w + 8;
        let r = Rect::new((self.w - width) / 2, self.h - TASKBAR_GAP - TASKBAR_H, width, TASKBAR_H);
        let mut icons = Vec::new();
        icons.push((0, Rect::new(r.x + 12, r.y + 6, ICON, ICON)));
        // Stable order (creation order), independent of stacking.
        let mut ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        ids.sort_unstable();
        for (k, id) in ids.into_iter().enumerate() {
            icons.push((id, Rect::new(r.x + 12 + ICON_PITCH * (k as i32 + 1), r.y + 6, ICON, ICON)));
        }
        let tx = r.right() - 8 - clock_w - 4 - tray_w;
        icons.push((panels::TRAY_CC, Rect::new(tx, r.y + 6, tray_w, ICON)));
        icons.push((panels::TRAY_CLOCK, Rect::new(tx + tray_w + 4, r.y + 6, clock_w, ICON)));
        if r != self.taskbar.rect {
            let old = self.taskbar.rect;
            self.damage(old, -1);
        }
        self.taskbar.rect = r;
        self.taskbar.icons = icons;
        self.taskbar.cache = None;
        self.taskbar.fg_valid = false;
        self.damage(r, -1);
    }

    /// Compose wallpaper + windows[0..upto] (+ taskbar) into `target` within `clip`.
    #[allow(clippy::too_many_arguments)]
    fn compose(
        target: &mut Canvas,
        wall: &Canvas,
        windows: &[Window],
        upto: usize,
        taskbar: Option<&Taskbar>,
        panels: &[panels::Panel],
        clip: Rect,
        icon_of: &dyn Fn(u32) -> Rect,
    ) {
        target.set_clip(clip);
        target.copy_from(wall, clip);
        for w in windows.iter().take(upto) {
            if let Some(a) = &w.anim {
                let (dst, t) = match a.kind {
                    AnimKind::Place { from, to } => (lerp_rect(from, to, a.x), 0.0),
                    AnimKind::Genie { reverse } => (w.rect, if reverse { 1.0 - a.x } else { a.x }),
                };
                if a.kind_is_place() || t < 0.999 {
                    lumen_glass::genie(target, &a.snapshot, dst, icon_of(w.id), t);
                }
                continue;
            }
            if w.minimized {
                continue;
            }
            if let Some(s) = &w.drag_snapshot {
                lumen_glass::genie(target, s, w.rect, w.rect, 0.0);
                continue;
            }
            if let Some(s) = &w.shadow {
                s.draw(target, w.rect.x, w.rect.y);
            }
            if let Some(c) = &w.cache {
                blit_cache(target, c);
            }
            let cr = w.content_rect();
            if cr.intersect(&clip).is_some() {
                let px = w.content.pixels.slice();
                if w.content.w == cr.w && w.content.h == cr.h {
                    lumen_glass::blend_argb(target, cr.x, cr.y, cr.w, cr.h, px);
                } else {
                    lumen_glass::blend_argb(
                        target,
                        cr.x,
                        cr.y,
                        w.content.w.min(cr.w),
                        w.content.h.min(cr.h),
                        &crop(&w.content, cr.w, cr.h),
                    );
                }
            }
        }
        if let Some(t) = taskbar {
            if let Some(c) = &t.cache {
                blit_cache(target, c);
            }
            if t.fg.len() == (t.rect.w * t.rect.h) as usize && t.rect.intersect(&clip).is_some() {
                lumen_glass::blend_argb(target, t.rect.x, t.rect.y, t.rect.w, t.rect.h, &t.fg);
            }
        }
        for p in panels {
            if p.rect.inflate(40).intersect(&clip).is_none() {
                continue;
            }
            if let Some(c) = &p.cache {
                blit_cache(target, c);
            }
            lumen_glass::blend_argb(target, p.rect.x, p.rect.y, p.rect.w, p.rect.h, &p.content);
        }
        target.reset_clip();
    }

    fn ensure_cache(&mut self, i: usize) {
        let focused = self.focus == Some(self.windows[i].id);
        let w = &self.windows[i];
        if w.minimized && w.anim.is_none() {
            return;
        }
        if let Some(c) = &w.cache
            && c.rect == w.rect
            && c.focused == focused
        {
            return;
        }
        let r = w.rect;
        if w.shadow.as_ref().is_none_or(|s| s.w != r.w || s.h != r.h) {
            self.windows[i].shadow = Some(ShadowMask::new(r.w, r.h, RADIUS_WINDOW, if focused { 3 } else { 2 }, true));
        }
        let dark = self.settings.dark;
        let mut style = GlassStyle::window(dark, focused);
        style.solid = self.settings.reduce_transparency;
        let reach = tier_reach(style.tier);
        let b = r.inflate(reach).intersect(&Rect::new(0, 0, self.w, self.h)).unwrap_or(r);
        let icon_of = |_: u32| Rect::default();
        Desktop::compose(&mut self.scratch, &self.wall, &self.windows, i, None, &[], b, &icon_of);
        if let Some(s) = &self.windows[i].shadow {
            self.scratch.set_clip(r);
            s.draw(&mut self.scratch, r.x, r.y);
        }
        self.scratch.set_clip(r);
        lumen_glass::glass(&mut self.scratch, r, &style);
        // Server-side decorations: hairline under the title bar, window controls, title.
        let dim = if focused { 256 } else { 150 };
        self.scratch.fill_rect(
            Rect::new(r.x + 1, r.y + TITLE_H - 1, r.w - 2, 1),
            if dark { HAIRLINE_DARK } else { HAIRLINE_LIGHT },
        );
        for (k, c) in controls(r).iter().enumerate() {
            let col = if focused { CONTROL_COLORS[k] } else { Rgba::rgb(0x6A, 0x6A, 0x74) };
            lumen_glass::fill_shape(&mut self.scratch, *c, 6.0, col.with_alpha(dim));
        }
        let title = self.windows[i].title.clone();
        let pal = self.settings.palette();
        let f = lumen_font::face(13, lumen_font::Weight::Semibold);
        let title = f.ellipsize(&title, r.w - 140);
        let tw = f.measure(&title);
        let tc = if focused { pal.text } else { pal.text2 };
        f.draw(&mut self.scratch, r.x + (r.w - tw) / 2, r.y + 12, &title, tc);
        self.scratch.reset_clip();
        self.windows[i].cache = Some(capture(&self.scratch, r, RADIUS_WINDOW, focused));
        self.stats.caches_rebuilt += 1;
        self.stats.last_rebuilds += 1;
    }

    fn ensure_taskbar(&mut self) {
        if self.taskbar.cache.is_some() {
            return;
        }
        let r = self.taskbar.rect;
        let style = GlassStyle {
            tier: TIER_MEDIUM,
            radius: RADIUS_XL,
            dark: self.settings.dark,
            focused: false,
            solid: self.settings.reduce_transparency,
            tint_boost: 0,
        };
        let b = r.inflate(tier_reach(style.tier)).intersect(&Rect::new(0, 0, self.w, self.h)).unwrap_or(r);
        let n = self.windows.len();
        let icon_of = |_: u32| Rect::default();
        Desktop::compose(&mut self.scratch, &self.wall, &self.windows, n, None, &[], b, &icon_of);
        self.scratch.set_clip(b);
        lumen_glass::shadow(&mut self.scratch, r, RADIUS_XL, 2, self.settings.dark);
        self.scratch.set_clip(r);
        lumen_glass::glass(&mut self.scratch, r, &style);
        self.scratch.reset_clip();
        self.taskbar.cache = Some(capture(&self.scratch, r, RADIUS_XL, false));
        self.stats.caches_rebuilt += 1;
        self.stats.last_rebuilds += 1;
    }

    /// Rebuild invalid window glass caches bottom→top; a rebuild adds damage that can cascade upward.
    pub(crate) fn rebuild_window_caches(&mut self) {
        for i in 0..self.windows.len() {
            let w = &self.windows[i];
            if w.minimized && w.anim.is_none() {
                continue;
            }
            if w.anim.is_some() || w.drag_snapshot.is_some() {
                continue;
            }
            let reach = w.rect.inflate(tier_reach(TIER_MEDIUM));
            let below = self.damage.iter().any(|(r, s)| *s < i as i32 && r.intersect(&reach).is_some());
            if below {
                self.windows[i].cache = None;
            }
            let had = self.windows[i].cache.is_some();
            self.ensure_cache(i);
            if !had {
                let b = self.window_bounds(i);
                self.damage(b, i as i32);
            }
        }
    }

    /// Render all pending damage into the screen canvas; returns the rectangles to present.
    pub fn render(&mut self, clock_us: &dyn Fn() -> u64) -> Vec<Rect> {
        let t0 = clock_us();
        self.stats.last_rebuilds = 0;
        self.sync_panels();
        if !self.taskbar.fg_valid {
            self.taskbar.fg = self.paint_taskbar_fg();
            self.taskbar.fg_valid = true;
            let r = self.taskbar.rect;
            self.damage(r, self.windows.len() as i32);
        }
        self.rebuild_window_caches();
        let n = self.windows.len() as i32;
        let tb_reach = self.taskbar.rect.inflate(tier_reach(TIER_MEDIUM));
        if self.damage.iter().any(|(r, s)| *s < n && r.intersect(&tb_reach).is_some()) {
            self.taskbar.cache = None;
        }
        let had = self.taskbar.cache.is_some();
        self.ensure_taskbar();
        if !had {
            let r = self.taskbar.rect;
            self.damage(r, n);
        }
        for k in 0..self.panels.len() {
            let z = n + 1 + k as i32;
            let reach = self.panels[k].rect.inflate(tier_reach(self.panels[k].tier));
            if self.damage.iter().any(|(r, s)| *s < z && r.intersect(&reach).is_some()) {
                self.panels[k].cache = None;
            }
            if self.panels[k].cache.is_none() {
                self.ensure_panel(k);
                let r = self.panels[k].rect.inflate(2);
                self.damage(r, z);
            }
        }
        // 2. Compose damaged rectangles.
        let rects: Vec<Rect> = coalesce(self.damage.iter().map(|d| d.0).collect());
        self.damage.clear();
        let mut pixels = 0u64;
        let nwin = self.windows.len();
        let icons = self.taskbar.icons.clone();
        let icon_of = move |id: u32| icons.iter().find(|(w, _)| *w == id).map(|(_, r)| *r).unwrap_or_default();
        for r in &rects {
            pixels += (r.w * r.h) as u64;
            Desktop::compose(
                &mut self.screen,
                &self.wall,
                &self.windows,
                nwin,
                Some(&self.taskbar),
                &self.panels,
                *r,
                &icon_of,
            );
            self.screen.set_clip(*r);
            if self.hud {
                self.draw_hud();
            }
            self.screen.reset_clip();
            self.post_process(*r);
            self.screen.set_clip(*r);
            lumen_glass::cursor(&mut self.screen, self.cursor.0, self.cursor.1);
            self.screen.reset_clip();
        }
        self.finish_capture();
        self.stats.frames += 1;
        self.stats.last_pixels = pixels;
        self.stats.last_frame_us = clock_us().saturating_sub(t0);
        if self.hud && !rects.is_empty() {
            // Keep the HUD's numbers current (cheap: solid surface, no glass).
            let hr = self.hud_rect();
            self.damage(hr, TOP);
        }
        rects
    }

    fn draw_hud(&mut self) {
        let r = self.hud_rect();
        lumen_glass::fill_shape(&mut self.screen, r, 15.0, SOLID_DARK.with_alpha(225));
        lumen_glass::stroke_shape(&mut self.screen, r, 15.0, 1.0, Rgba::rgb(255, 255, 255).with_alpha(60));
        let s = &self.stats;
        let txt = alloc::format!(
            "frame {}.{} ms  {}k px  {} rebuilt",
            s.last_frame_us / 1000,
            (s.last_frame_us % 1000) / 100,
            s.last_pixels / 1000,
            s.last_rebuilds
        );
        lumen_glass::text(
            &mut self.screen,
            r.x + 14,
            r.y + 7,
            &txt,
            TEXT_DARK_PRIMARY,
            FontWeight::Regular,
            RasterHeight::Size16,
        );
    }
}

impl Anim {
    fn kind_is_place(&self) -> bool {
        matches!(self.kind, AnimKind::Place { .. })
    }
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    let l = |x: i32, y: i32| (x as f32 + (y - x) as f32 * t) as i32;
    Rect::new(l(a.x, b.x), l(a.y, b.y), l(a.w, b.w).max(1), l(a.h, b.h).max(1))
}

fn capture(c: &Canvas, r: Rect, radius: f32, focused: bool) -> GlassCache {
    let sp = Spans::new(&Shape::new(r, radius));
    let mut px = vec![0u32; (r.w * r.h) as usize];
    let mut cov = vec![0u8; (r.w * r.h) as usize];
    for y in 0..r.h {
        for x in 0..r.w {
            let (sx, sy) = (r.x + x, r.y + y);
            let k = (y * r.w + x) as usize;
            if sx >= 0 && sy >= 0 && sx < c.w && sy < c.h {
                px[k] = c.px[(sy * c.w + sx) as usize];
            }
            cov[k] = (sp.cov(sx, sy) > 0) as u8;
        }
    }
    GlassCache { rect: r, focused, px, cov }
}

fn blit_cache(target: &mut Canvas, c: &GlassCache) {
    let Some(r) = c.rect.intersect(&target.area()) else { return };
    for y in r.y..r.bottom() {
        let so = ((y - c.rect.y) * c.rect.w) as usize;
        let d = (y * target.w) as usize;
        for x in r.x..r.right() {
            let k = so + (x - c.rect.x) as usize;
            if c.cov[k] != 0 {
                target.px[d + x as usize] = c.px[k];
            }
        }
    }
}

fn crop(c: &Content, w: i32, h: i32) -> Vec<u32> {
    let (w, h) = (w.min(c.w), h.min(c.h));
    let src = c.pixels.slice();
    let mut out = Vec::with_capacity((w * h).max(0) as usize);
    for y in 0..h {
        let o = (y * c.w) as usize;
        out.extend_from_slice(&src[o..o + w as usize]);
    }
    out
}

/// Merge overlapping/adjacent rectangles to avoid recomposing pixels twice.
pub fn coalesce(mut v: Vec<Rect>) -> Vec<Rect> {
    let mut changed = true;
    while changed {
        changed = false;
        'outer: for i in 0..v.len() {
            for j in i + 1..v.len() {
                if v[i].inflate(4).intersect(&v[j]).is_some() {
                    let u = v[i].union(&v[j]);
                    v[i] = u;
                    v.remove(j);
                    changed = true;
                    break 'outer;
                }
            }
        }
    }
    v
}
