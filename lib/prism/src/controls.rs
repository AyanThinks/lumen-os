//! The controls catalog: every tile the Start gallery shows and the Control Center can host.
//! A real system publishes these through the Control API (docs/06 ADR-007); in Phase 4 the
//! built-in controls are defined here.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    Moon,
    Sun,
    Wifi,
    Bluetooth,
    Share,
    Layout,
    Music,
    Stage,
    Mirror,
    Power,
    Timer,
    Calculator,
    Screenshot,
    Speaker,
    Battery,
    Keyboard,
    Lock,
    Note,
    Folder,
    Terminal,
    Text,
    Gear,
    Gauge,
    Plus,
    Eye,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum App {
    Terminal,
    Files,
    Text,
    Calculator,
    Settings,
    TaskManager,
}

pub const APPS: [App; 6] = [App::Terminal, App::Files, App::Text, App::Calculator, App::Settings, App::TaskManager];

impl App {
    pub fn name(self) -> &'static str {
        match self {
            App::Terminal => "Terminal",
            App::Files => "Files",
            App::Text => "Text",
            App::Calculator => "Calculator",
            App::Settings => "Settings",
            App::TaskManager => "Task Manager",
        }
    }
    /// Program name init launches.
    pub fn program(self) -> &'static str {
        match self {
            App::Terminal => "terminal",
            App::Files => "files",
            App::Text => "text",
            App::Calculator => "calc",
            App::Settings => "settings",
            App::TaskManager => "taskmgr",
        }
    }
    pub fn glyph(self) -> Glyph {
        match self {
            App::Terminal => Glyph::Terminal,
            App::Files => Glyph::Folder,
            App::Text => Glyph::Text,
            App::Calculator => Glyph::Calculator,
            App::Settings => Glyph::Gear,
            App::TaskManager => Glyph::Gauge,
        }
    }
    /// Accent index used for the app icon tile.
    pub fn accent(self) -> usize {
        match self {
            App::Terminal => 7,
            App::Files => 0,
            App::Text => 4,
            App::Calculator => 6,
            App::Settings => 7,
            App::TaskManager => 1,
        }
    }
    pub fn from_title(t: &str) -> Option<App> {
        APPS.iter().copied().find(|a| t.starts_with(a.name()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tile {
    WindowLayout,
    NowPlaying,
    Stage,
    Mirror,
    Bluetooth,
    Share,
    Focus,
    WiFi,
    NightLight,
    PowerMode,
    Display,
    Sound,
    DarkMode,
    Timer,
    Screenshot,
    Battery,
    Keyboard,
    Lock,
    ReduceTransparency,
    Hud,
    App(App),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    /// 1×1 circle
    S,
    /// 2×1 pill
    W,
    /// 2×2 square
    L,
    /// 4×1 slider
    X,
}

impl Size {
    pub fn cells(self) -> (i32, i32) {
        match self {
            Size::S => (1, 1),
            Size::W => (2, 1),
            Size::L => (2, 2),
            Size::X => (4, 1),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Toggle,
    Action,
    Slider,
    Status,
    Media,
}

pub struct Info {
    pub name: &'static str,
    pub category: &'static str,
    pub size: Size,
    pub kind: Kind,
    pub glyph: Glyph,
}

pub const CATEGORIES: [&str; 13] = [
    "All",
    "Apps",
    "Battery",
    "Clock",
    "Connectivity",
    "Desktop & Files",
    "Display & Brightness",
    "Focus",
    "Keyboards",
    "Lock Screen",
    "Now Playing",
    "Screenshot",
    "Sounds",
];

pub const ALL: [Tile; 20] = [
    Tile::Bluetooth,
    Tile::WiFi,
    Tile::Share,
    Tile::Focus,
    Tile::DarkMode,
    Tile::NightLight,
    Tile::Display,
    Tile::ReduceTransparency,
    Tile::Sound,
    Tile::NowPlaying,
    Tile::WindowLayout,
    Tile::Stage,
    Tile::Mirror,
    Tile::PowerMode,
    Tile::Battery,
    Tile::Timer,
    Tile::Screenshot,
    Tile::Keyboard,
    Tile::Lock,
    Tile::Hud,
];

pub fn info(t: Tile) -> Info {
    let i = |name, category, size, kind, glyph| Info { name, category, size, kind, glyph };
    match t {
        Tile::WindowLayout => i("Window Layout", "Desktop & Files", Size::W, Kind::Action, Glyph::Layout),
        Tile::NowPlaying => i("Now Playing", "Now Playing", Size::L, Kind::Media, Glyph::Music),
        Tile::Stage => i("Stage Groups", "Desktop & Files", Size::S, Kind::Toggle, Glyph::Stage),
        Tile::Mirror => i("Display Mirroring", "Display & Brightness", Size::S, Kind::Action, Glyph::Mirror),
        Tile::Bluetooth => i("Bluetooth", "Connectivity", Size::S, Kind::Toggle, Glyph::Bluetooth),
        Tile::Share => i("Share", "Connectivity", Size::S, Kind::Toggle, Glyph::Share),
        Tile::Focus => i("Focus", "Focus", Size::W, Kind::Toggle, Glyph::Moon),
        Tile::WiFi => i("Wi-Fi", "Connectivity", Size::W, Kind::Toggle, Glyph::Wifi),
        Tile::NightLight => i("Night Light", "Display & Brightness", Size::S, Kind::Toggle, Glyph::Sun),
        Tile::PowerMode => i("Power Mode", "Battery", Size::S, Kind::Action, Glyph::Power),
        Tile::Display => i("Display", "Display & Brightness", Size::X, Kind::Slider, Glyph::Sun),
        Tile::Sound => i("Sound", "Sounds", Size::X, Kind::Slider, Glyph::Speaker),
        Tile::DarkMode => i("Dark Mode", "Display & Brightness", Size::S, Kind::Toggle, Glyph::Moon),
        Tile::Timer => i("Timer", "Clock", Size::S, Kind::Action, Glyph::Timer),
        Tile::Screenshot => i("Screenshot", "Screenshot", Size::S, Kind::Action, Glyph::Screenshot),
        Tile::Battery => i("Battery", "Battery", Size::W, Kind::Status, Glyph::Battery),
        Tile::Keyboard => i("Keyboard", "Keyboards", Size::W, Kind::Status, Glyph::Keyboard),
        Tile::Lock => i("Lock Screen", "Lock Screen", Size::S, Kind::Action, Glyph::Lock),
        Tile::ReduceTransparency => i("Reduce Transparency", "Display & Brightness", Size::S, Kind::Toggle, Glyph::Eye),
        Tile::Hud => i("Performance HUD", "Display & Brightness", Size::S, Kind::Toggle, Glyph::Gauge),
        Tile::App(a) => Info { name: a.name(), category: "Apps", size: Size::S, kind: Kind::Action, glyph: a.glyph() },
    }
}

/// Default Control Center layout (docs/03 §2).
pub fn default_layout() -> Vec<Tile> {
    alloc::vec![
        Tile::WindowLayout,
        Tile::NowPlaying,
        Tile::Stage,
        Tile::Mirror,
        Tile::Bluetooth,
        Tile::Share,
        Tile::Focus,
        Tile::WiFi,
        Tile::NightLight,
        Tile::PowerMode,
        Tile::Display,
        Tile::Sound,
        Tile::DarkMode,
        Tile::App(App::Calculator),
        Tile::Timer,
        Tile::Screenshot,
    ]
}

pub fn code(t: Tile) -> String {
    match t {
        Tile::App(a) => alloc::format!("app:{}", a.program()),
        other => alloc::format!("{other:?}"),
    }
}

pub fn parse(s: &str) -> Option<Tile> {
    if let Some(p) = s.strip_prefix("app:") {
        return APPS.iter().find(|a| a.program() == p).map(|a| Tile::App(*a));
    }
    ALL.iter().copied().find(|t| alloc::format!("{t:?}") == s)
}

/// Pack tiles row-major, first-fit, on a 4-column grid. Returns (tile, col, row) per tile.
pub fn pack(tiles: &[Tile], cols: i32) -> Vec<(Tile, i32, i32)> {
    let mut used: Vec<[bool; 8]> = Vec::new();
    let mut out = Vec::new();
    for &t in tiles {
        let (w, h) = info(t).size.cells();
        let w = w.min(cols);
        'search: for row in 0.. {
            while used.len() < (row + h) as usize {
                used.push([false; 8]);
            }
            for col in 0..=(cols - w) {
                let free = (row..row + h).all(|r| (col..col + w).all(|c| !used[r as usize][c as usize]));
                if free {
                    for r in row..row + h {
                        for c in col..col + w {
                            used[r as usize][c as usize] = true;
                        }
                    }
                    out.push((t, col, row));
                    break 'search;
                }
            }
        }
    }
    out
}
