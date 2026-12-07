//! Phase 4 shell tests: Start, Control Center, switcher, notifications, settings, goldens.

use lumen_prism::controls::{App, Tile};
use lumen_prism::demo::scene;
use lumen_prism::shell::{Item, Settings};
use lumen_prism::{Desktop, Event, PanelKind};
use lumen_proto::input::{Key, MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_SUPER, key};

fn us() -> u64 {
    0
}

fn desk(w: i32, h: i32) -> Desktop {
    let mut d = scene(w, h);
    d.animations = false;
    d.set_unix_base(1_796_601_600); // 2026-12-07 00:00 UTC
    d.tick(9 * 3_600_000 + 41 * 60_000);
    d.render(&us);
    d.take_events();
    d
}

fn press(d: &mut Desktop, code: u16, mods: u8) {
    d.key(Key { code, pressed: true, ch: 0, mods });
    d.key(Key { code, pressed: false, ch: 0, mods });
}

fn super_tap(d: &mut Desktop) {
    d.key(Key { code: key::SUPER, pressed: true, ch: 0, mods: MOD_SUPER });
    d.key(Key { code: key::SUPER, pressed: false, ch: 0, mods: 0 });
}

fn type_text(d: &mut Desktop, s: &str) {
    for c in s.chars() {
        d.key(Key { code: 0x10, pressed: true, ch: c as u32, mods: 0 });
    }
}

fn launches(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match e {
            Event::Launch { program, .. } => Some(program.clone()),
            _ => None,
        })
        .collect()
}

/// Incremental rendering must match a full recomposition.
fn assert_consistent(d: &mut Desktop) {
    d.render(&us);
    let inc = d.screen().px.clone();
    d.damage_all();
    d.render(&us);
    let full = &d.screen().px;
    let diff = inc.iter().zip(full.iter()).filter(|(a, b)| a != b).count();
    if diff > 0 {
        let w = d.w as usize;
        let idx: Vec<usize> =
            inc.iter().zip(full.iter()).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
        let (x0, x1) = (idx.iter().map(|i| i % w).min().unwrap(), idx.iter().map(|i| i % w).max().unwrap());
        let (y0, y1) = (idx.iter().map(|i| i / w).min().unwrap(), idx.iter().map(|i| i / w).max().unwrap());
        eprintln!("diff bbox x {x0}..{x1} y {y0}..{y1}; panels {:?}", d.panel_rect(PanelKind::Switcher));
    }
    assert!(diff == 0, "{diff} pixels differ between incremental and full render");
}

#[test]
fn super_tap_opens_start_and_search_launches() {
    let mut d = desk(1280, 800);
    super_tap(&mut d);
    assert!(d.panel_open(PanelKind::Start));
    // A Super chord is not a tap.
    let mut e = desk(1280, 800);
    e.key(Key { code: key::SUPER, pressed: true, ch: 0, mods: MOD_SUPER });
    e.key(Key { code: 0x20, pressed: true, ch: 0, mods: MOD_SUPER });
    e.key(Key { code: key::SUPER, pressed: false, ch: 0, mods: 0 });
    assert!(!e.panel_open(PanelKind::Start));

    type_text(&mut d, "calc");
    let st = d.start_state();
    assert_eq!(st.query, "calc");
    let secs = st.sections();
    assert_eq!(secs.len(), 1);
    assert_eq!(secs[0].1, vec![Item::App(App::Calculator)]);
    assert_consistent(&mut d);
    press(&mut d, key::ENTER, 0);
    assert_eq!(launches(&d.take_events()), vec!["calc".to_string()]);
    assert!(!d.panel_open(PanelKind::Start), "launching closes Start");
}

#[test]
fn start_keyboard_navigation_and_escape() {
    let mut d = desk(1280, 800);
    press(&mut d, 0x1F, MOD_SUPER); // Win+S: search
    assert!(d.panel_open(PanelKind::Start));
    press(&mut d, key::RIGHT, 0);
    press(&mut d, key::RIGHT, 0);
    assert_eq!(d.start_state().sel, 2);
    press(&mut d, key::DOWN, 0);
    assert!(d.start_state().sel > 2);
    type_text(&mut d, "zz");
    press(&mut d, key::ESC, 0);
    assert!(d.panel_open(PanelKind::Start) && d.start_state().query.is_empty(), "Esc clears first");
    press(&mut d, key::ESC, 0);
    assert!(!d.panel_open(PanelKind::Start), "then closes");
}

#[test]
fn control_center_toggles_and_theme() {
    let mut d = desk(1280, 800);
    press(&mut d, 0x1E, MOD_SUPER); // Win+A
    assert!(d.panel_open(PanelKind::ControlCenter));
    assert!(d.settings.dark);
    d.activate_tile(Tile::DarkMode);
    assert!(!d.settings.dark, "Dark Mode tile switches to light");
    let evs = d.take_events();
    let saved = evs
        .iter()
        .find_map(|e| if let Event::SettingsChanged(s) = e { Some(s.clone()) } else { None })
        .expect("settings persisted");
    assert!(saved.contains("dark=0"));
    assert!(!Settings::parse(&saved).dark);
    assert_consistent(&mut d);
    let bt = d.settings.bluetooth;
    d.activate_tile(Tile::Bluetooth);
    assert_ne!(d.settings.bluetooth, bt);
    press(&mut d, key::ESC, 0);
    assert!(!d.panel_open(PanelKind::ControlCenter));
}

#[test]
fn control_center_edit_add_remove_reorder_persist() {
    let mut d = desk(1280, 800);
    let before = d.settings.layout.clone();
    assert!(!before.contains(&Tile::Lock));
    // Add Lock Screen from Start's context menu.
    super_tap(&mut d);
    type_text(&mut d, "lock screen");
    press(&mut d, 0x44, MOD_SHIFT); // Shift+F10
    assert!(d.start_state().menu.is_some());
    press(&mut d, key::ENTER, 0); // "Add to Control Center"
    assert_eq!(d.settings.layout.last(), Some(&Tile::Lock));
    press(&mut d, key::ESC, 0);
    press(&mut d, key::ESC, 0);
    // Reorder and remove in edit mode.
    press(&mut d, 0x1E, MOD_SUPER);
    press(&mut d, 0x12, MOD_CTRL); // Ctrl+E
    assert!(d.cc_state().edit);
    let first = d.settings.layout[0];
    press(&mut d, key::RIGHT, MOD_CTRL);
    assert_eq!(d.settings.layout[1], first, "Ctrl+Right moves the focused tile");
    let n = d.settings.layout.len();
    press(&mut d, key::DELETE, 0);
    assert_eq!(d.settings.layout.len(), n - 1);
    let text = d.settings.serialize();
    assert_eq!(Settings::parse(&text), d.settings, "layout survives a round trip");
    assert_consistent(&mut d);
}

#[test]
fn sliders_and_post_process() {
    let mut d = desk(640, 400);
    let before: u64 = d.screen().px.iter().map(|p| ((p >> 8) & 255) as u64).sum();
    assert!(d.set_setting("brightness", "50"));
    d.render(&us);
    let after: u64 = d.screen().px.iter().map(|p| ((p >> 8) & 255) as u64).sum();
    assert!(after * 10 < before * 6, "brightness 50% darkens the screen ({after} vs {before})");
    assert!(!d.set_setting("nonsense", "1"));
}

#[test]
fn alt_tab_is_mru_and_escape_cancels() {
    let mut d = desk(1280, 800);
    let ids: Vec<u32> = d.windows.iter().map(|w| w.id).collect();
    d.raise(ids[0]);
    d.raise(ids[1]);
    // MRU: ids[1], ids[0], ...
    d.key(Key { code: key::TAB, pressed: true, ch: 0, mods: MOD_ALT });
    assert_eq!(d.switcher_selection(), Some(ids[0]));
    assert!(d.panel_open(PanelKind::Switcher));
    assert_consistent(&mut d);
    d.key(Key { code: 0x38, pressed: false, ch: 0, mods: 0 });
    assert_eq!(d.focused(), Some(ids[0]));
    assert_eq!(d.mru()[0], ids[0]);
    d.key(Key { code: key::TAB, pressed: true, ch: 0, mods: MOD_ALT });
    d.key(Key { code: key::ESC, pressed: true, ch: 0, mods: MOD_ALT });
    d.key(Key { code: 0x38, pressed: false, ch: 0, mods: 0 });
    assert_eq!(d.focused(), Some(ids[0]), "Esc cancels the switch");
    // Alt+F4 asks the focused window to close (demo windows close at once).
    let n = d.windows.len();
    press(&mut d, key::F4, MOD_ALT);
    assert_eq!(d.windows.len(), n - 1);
}

#[test]
fn notifications_toasts_expire_and_dnd() {
    let mut d = desk(1280, 800);
    d.notify("Hello", "World");
    assert_eq!(d.toasts(), 1);
    assert_consistent(&mut d);
    let t = 9 * 3_600_000 + 41 * 60_000;
    d.tick(t + 6000);
    assert_eq!(d.toasts(), 0, "toasts expire");
    assert_eq!(d.notices().len(), 1, "but stay in the notification center");
    d.activate_tile(Tile::Focus);
    d.notify("Quiet", "no toast");
    assert_eq!(d.toasts(), 0, "Focus (Do Not Disturb) suppresses toasts");
    press(&mut d, 0x31, MOD_SUPER); // Win+N
    assert!(d.panel_open(PanelKind::Notifications));
    assert_consistent(&mut d);
}

#[test]
fn clipboard_history_paste() {
    let mut d = desk(1280, 800);
    d.clip_set("one");
    d.clip_set("two");
    d.clip_set("one");
    assert_eq!(d.clip_get(), Some("one"));
    press(&mut d, 0x2F, MOD_SUPER); // Win+V
    assert!(d.panel_open(PanelKind::Clipboard));
    press(&mut d, key::DOWN, 0);
    d.take_events();
    press(&mut d, key::ENTER, 0);
    let evs = d.take_events();
    assert!(evs.iter().any(|e| matches!(e, Event::Paste { text, .. } if text == "two")));
    assert_eq!(d.clip_get(), Some("two"));
}

#[test]
fn screenshot_saves_png() {
    let mut d = desk(320, 200);
    press(&mut d, 0x1F, MOD_SUPER | MOD_SHIFT); // Win+Shift+S
    d.render(&us);
    let evs = d.take_events();
    let (path, data) = evs
        .iter()
        .find_map(|e| if let Event::SaveFile { path, data } = e { Some((path.clone(), data.clone())) } else { None })
        .expect("screenshot saved");
    assert!(path.starts_with("/home/Pictures/screenshot-20261207-0941"), "{path}");
    let dec = png::Decoder::new(std::io::Cursor::new(data));
    let info = dec.read_info().unwrap();
    assert_eq!((info.info().width, info.info().height), (320, 200));
    assert_eq!(d.toasts(), 1);
}

#[test]
fn app_shortcuts_launch() {
    let mut d = desk(1280, 800);
    press(&mut d, 0x12, MOD_SUPER); // Win+E
    press(&mut d, 0x17, MOD_SUPER); // Win+I
    press(&mut d, 0x01, MOD_CTRL | MOD_SHIFT); // Ctrl+Shift+Esc
    assert_eq!(launches(&d.take_events()), vec!["files", "settings", "taskmgr"]);
}

fn golden(name: &str, d: &Desktop) {
    let path = format!("{}/../../design/golden/{name}.png", env!("CARGO_MANIFEST_DIR"));
    let px = &d.screen().px;
    if std::env::var("PRISM_UPDATE_GOLDEN").is_ok() {
        let f = std::fs::File::create(&path).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), d.w as u32, d.h as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let data: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        e.write_header().unwrap().write_image_data(&data).unwrap();
        return;
    }
    let dec = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&path).unwrap_or_else(|_| panic!("missing golden {path}; run with PRISM_UPDATE_GOLDEN=1")),
    ));
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    r.next_frame(&mut buf).unwrap();
    let mut se = 0f64;
    for (a, c) in px.iter().zip(buf.chunks_exact(3)) {
        for (k, s) in [16, 8, 0].iter().enumerate() {
            let dd = ((a >> s) & 255) as f64 - c[k] as f64;
            se += dd * dd;
        }
    }
    let mse = se / (px.len() * 3) as f64;
    let p = if mse == 0.0 { 99.0 } else { 10.0 * (255.0f64 * 255.0 / mse).log10() };
    assert!(p >= 40.0, "{name}: PSNR {p:.1} dB vs golden");
}

#[test]
fn shell_goldens() {
    let mut d = desk(1280, 800);
    super_tap(&mut d);
    d.render(&us);
    golden("shell-start", &d);
    press(&mut d, key::ESC, 0);
    press(&mut d, 0x1E, MOD_SUPER);
    d.render(&us);
    golden("shell-control-center", &d);
    press(&mut d, 0x12, MOD_CTRL);
    d.render(&us);
    golden("shell-control-center-edit", &d);
    press(&mut d, key::ESC, 0);
    press(&mut d, key::ESC, 0);
    d.activate_tile(Tile::DarkMode);
    d.render(&us);
    golden("shell-light", &d);
    d.activate_tile(Tile::DarkMode);
    d.activate_tile(Tile::ReduceTransparency);
    d.render(&us);
    golden("shell-reduce-transparency", &d);
}
