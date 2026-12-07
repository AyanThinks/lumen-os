//! Lumen shortcut engine.
//!
//! Presets are compiled from `config/shortcuts/*.toml` at build time (the same files the Python
//! checker validates). This crate implements the runtime half of docs/05:
//! * R1: chords are normalised to `Ctrl+Alt+Shift+Super+Key` order;
//! * matching a key event (scancode + modifiers) to an action in system or app scope;
//! * Super-tap detection (Super pressed and released with no other key in between; like Windows,
//!   there is no time limit, which also keeps it reliable when input processing lags);
//! * the conflict rules R2 (same chord, same scope), R3 (system shadows app) and R5 (latent
//!   conflicts of disabled bindings), so a remap UI can explain conflicts before applying them.
#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug)]
pub struct Raw {
    pub action: &'static str,
    pub chord: &'static str,
    pub app: bool,
    pub enabled: bool,
    pub locked: bool,
}

include!(concat!(env!("OUT_DIR"), "/presets.rs"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Windows,
    MacOs,
}

impl Preset {
    pub fn bindings(self) -> &'static [Raw] {
        match self {
            Preset::Windows => WINDOWS,
            Preset::MacOs => MACOS,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Preset::Windows => "Windows",
            Preset::MacOs => "macOS-style",
        }
    }
    pub fn from_name(s: &str) -> Preset {
        if s.eq_ignore_ascii_case("macos") || s.starts_with("macOS") { Preset::MacOs } else { Preset::Windows }
    }
}

pub const MOD_SHIFT: u8 = 1;
pub const MOD_CTRL: u8 = 2;
pub const MOD_ALT: u8 = 4;
pub const MOD_SUPER: u8 = 8;

/// R1: canonical modifier order.
pub fn normalize(chord: &str) -> String {
    if chord == "Super" {
        return chord.into();
    }
    let parts: Vec<&str> = chord.split('+').collect();
    let (key, mods) = parts.split_last().unwrap_or((&"", &[]));
    let mut out = String::new();
    for m in ["Ctrl", "Alt", "Shift", "Super"] {
        if mods.contains(&m) {
            out.push_str(m);
            out.push('+');
        }
    }
    out.push_str(key);
    out
}

/// Name of a key from its scancode-set-1 make code (E0-prefixed codes as 0xE0xx).
pub fn key_name(code: u16) -> Option<&'static str> {
    const LETTERS: [(u16, &str); 26] = [
        (0x1E, "A"),
        (0x30, "B"),
        (0x2E, "C"),
        (0x20, "D"),
        (0x12, "E"),
        (0x21, "F"),
        (0x22, "G"),
        (0x23, "H"),
        (0x17, "I"),
        (0x24, "J"),
        (0x25, "K"),
        (0x26, "L"),
        (0x32, "M"),
        (0x31, "N"),
        (0x18, "O"),
        (0x19, "P"),
        (0x10, "Q"),
        (0x13, "R"),
        (0x1F, "S"),
        (0x14, "T"),
        (0x16, "U"),
        (0x2F, "V"),
        (0x11, "W"),
        (0x2D, "X"),
        (0x15, "Y"),
        (0x2C, "Z"),
    ];
    if let Some((_, n)) = LETTERS.iter().find(|(c, _)| *c == code) {
        return Some(n);
    }
    Some(match code {
        0x02 => "1",
        0x03 => "2",
        0x04 => "3",
        0x05 => "4",
        0x06 => "5",
        0x07 => "6",
        0x08 => "7",
        0x09 => "8",
        0x0A => "9",
        0x0B => "0",
        0x01 => "Esc",
        0x0E => "Backspace",
        0x0F => "Tab",
        0x1C | 0xE01C => "Enter",
        0x39 => "Space",
        0x0C => "Minus",
        0x0D => "Plus",
        0x33 => "Comma",
        0x34 => "Period",
        0x35 => "Slash",
        0x27 => "Semicolon",
        0x1A => "BracketLeft",
        0x1B => "BracketRight",
        0x3B => "F1",
        0x3C => "F2",
        0x3D => "F3",
        0x3E => "F4",
        0x3F => "F5",
        0x40 => "F6",
        0x41 => "F7",
        0x42 => "F8",
        0x43 => "F9",
        0x44 => "F10",
        0x57 => "F11",
        0x58 => "F12",
        0xE048 => "Up",
        0xE050 => "Down",
        0xE04B => "Left",
        0xE04D => "Right",
        0xE047 => "Home",
        0xE04F => "End",
        0xE049 => "PageUp",
        0xE051 => "PageDown",
        0xE053 => "Delete",
        0xE052 => "Insert",
        0xE037 | 0x54 => "PrintScreen",
        0xE05D => "Menu",
        _ => return None,
    })
}

/// Chord string for a key event, e.g. `Ctrl+Shift+Esc`.
pub fn chord(code: u16, mods: u8) -> Option<String> {
    let key = key_name(code)?;
    let mut s = String::new();
    for (bit, name) in [(MOD_CTRL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_SUPER, "Super")] {
        if mods & bit != 0 {
            s.push_str(name);
            s.push('+');
        }
    }
    s.push_str(key);
    Some(s)
}

/// Look up the action bound to `chord` (already normalised) in a scope.
pub fn lookup(preset: Preset, chord: &str, app_scope: bool) -> Option<&'static str> {
    preset.bindings().iter().find(|b| b.enabled && b.app == app_scope && normalize(b.chord) == chord).map(|b| b.action)
}

/// System-scope action for a key event (what the compositor handles before apps see the key).
pub fn system_action(preset: Preset, code: u16, mods: u8) -> Option<&'static str> {
    lookup(preset, &chord(code, mods)?, false)
}

/// App-scope (toolkit default) action for a key event.
pub fn app_action(preset: Preset, code: u16, mods: u8) -> Option<&'static str> {
    lookup(preset, &chord(code, mods)?, true)
}

/// First chord bound to an action (for menus and help text).
pub fn chord_for(preset: Preset, action: &str) -> Option<&'static str> {
    preset.bindings().iter().find(|b| b.enabled && b.action == action).map(|b| b.chord)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// R2: two enabled bindings share a chord in one scope.
    SameScope { chord: String, actions: Vec<&'static str> },
    /// R3: an enabled system binding shadows an enabled app binding.
    Shadows { chord: String, system: &'static str, app: &'static str },
    /// R5: a disabled binding would conflict if enabled (warning).
    Latent { chord: String, disabled: &'static str, with: &'static str },
}

/// All conflicts in a binding table (shipped presets must have only `Latent` ones).
pub fn conflicts(bindings: &[Raw]) -> Vec<Conflict> {
    let mut out = Vec::new();
    let norm: Vec<(String, &Raw)> = bindings.iter().map(|b| (normalize(b.chord), b)).collect();
    for (i, (c, b)) in norm.iter().enumerate() {
        if !b.enabled {
            if let Some((_, o)) = norm.iter().find(|(c2, o)| c2 == c && o.enabled && (o.app == b.app || !b.app)) {
                out.push(Conflict::Latent { chord: c.clone(), disabled: b.action, with: o.action });
            }
            continue;
        }
        for (c2, o) in norm.iter().skip(i + 1) {
            if c2 != c || !o.enabled {
                continue;
            }
            if o.app == b.app && o.action != b.action {
                out.push(Conflict::SameScope { chord: c.clone(), actions: alloc::vec![b.action, o.action] });
            } else if o.app != b.app {
                let (s, a) = if b.app { (o.action, b.action) } else { (b.action, o.action) };
                out.push(Conflict::Shadows { chord: c.clone(), system: s, app: a });
            }
        }
    }
    out
}

/// Detects a "tap" of the Super key: pressed and released with no other key in between.
#[derive(Default)]
pub struct SuperTap {
    down_at: Option<u64>,
    other: bool,
}

impl SuperTap {
    /// Feed every key event; returns true when a Super tap completed.
    pub fn feed(&mut self, code: u16, pressed: bool, now_ms: u64) -> bool {
        let is_super = code == 0xE05B || code == 0xE05C;
        match (is_super, pressed) {
            (true, true) => {
                if self.down_at.is_none() {
                    self.down_at = Some(now_ms);
                    self.other = false;
                }
                false
            }
            (true, false) => {
                let tap = self.down_at.take().is_some() && !self.other;
                let _ = now_ms;
                self.other = false;
                tap
            }
            (false, true) => {
                self.other = true;
                false
            }
            (false, false) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::process::Command;

    /// The required Windows checklist from docs/05 (same list as tools/check_shortcuts.py).
    const REQUIRED: &[(u16, u8, &str)] = &[
        (0x20, MOD_SUPER, "shell.desktop.toggle_show"),
        (0x12, MOD_SUPER, "app.files.open"),
        (0x13, MOD_SUPER, "shell.run_dialog"),
        (0x26, MOD_SUPER, "session.lock"),
        (0x17, MOD_SUPER, "app.settings.open"),
        (0x2D, MOD_SUPER, "shell.power_menu"),
        (0x2F, MOD_SUPER, "shell.clipboard_history"),
        (0x1F, MOD_SUPER, "shell.search"),
        (0x1E, MOD_SUPER, "shell.control_center.toggle"),
        (0x31, MOD_SUPER, "shell.notifications.toggle"),
        (0x32, MOD_SUPER, "wm.minimize_all"),
        (0x0F, MOD_SUPER, "shell.task_view"),
        (0x1F, MOD_SUPER | MOD_SHIFT, "capture.region"),
        (0xE04B, MOD_SUPER, "wm.snap.left"),
        (0xE048, MOD_SUPER, "wm.maximize_or_snap_up"),
        (0x20, MOD_SUPER | MOD_CTRL, "desktop.new"),
        (0x02, MOD_SUPER, "taskbar.app.activate:1"),
        (0x0F, MOD_ALT, "wm.switcher.next"),
        (0x3E, MOD_ALT, "wm.close"),
        (0x01, MOD_CTRL | MOD_SHIFT, "app.task_manager.open"),
        (0xE037, 0, "capture.ui"),
    ];

    #[test]
    fn windows_checklist_resolves() {
        for &(code, mods, action) in REQUIRED {
            assert_eq!(system_action(Preset::Windows, code, mods), Some(action), "{:?}", chord(code, mods));
        }
        assert_eq!(app_action(Preset::Windows, 0x2E, MOD_CTRL), Some("edit.copy"));
        assert_eq!(app_action(Preset::Windows, 0x1F, MOD_CTRL), Some("file.save"));
        assert_eq!(lookup(Preset::Windows, "Ctrl+Alt+Delete", false), Some("session.secure_attention"));
    }

    #[test]
    fn macos_preset_differs_where_specified() {
        assert_eq!(app_action(Preset::MacOs, 0x2E, MOD_SUPER), Some("edit.copy"));
        assert_eq!(system_action(Preset::MacOs, 0x39, MOD_SUPER), Some("shell.search"));
        assert_eq!(system_action(Preset::MacOs, 0x12, MOD_SUPER), None, "Win+E is free in the macOS preset");
        assert_eq!(lookup(Preset::MacOs, "Ctrl+Alt+Delete", false), Some("session.secure_attention"), "R4: locked");
    }

    #[test]
    fn normalisation_and_chords() {
        assert_eq!(normalize("Super+Shift+Ctrl+S"), "Ctrl+Shift+Super+S");
        assert_eq!(chord(0x1F, MOD_SUPER | MOD_SHIFT).unwrap(), "Shift+Super+S");
        assert_eq!(chord(0xE04B, MOD_SUPER).unwrap(), "Super+Left");
    }

    #[test]
    fn shipped_presets_have_only_latent_conflicts_and_match_python() {
        for p in [Preset::Windows, Preset::MacOs] {
            let c = conflicts(p.bindings());
            assert!(c.iter().all(|x| matches!(x, Conflict::Latent { .. })), "{p:?}: {c:?}");
        }
        let latent = conflicts(Preset::Windows.bindings())
            .into_iter()
            .filter_map(|c| if let Conflict::Latent { disabled, .. } = c { Some(disabled) } else { None })
            .collect::<std::collections::BTreeSet<_>>();
        assert!(latent.contains("shell.spotlight_search") && latent.contains("shell.overview"), "{latent:?}");
        // Cross-check with the independent Python implementation of the same rules.
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let out = Command::new("python3").current_dir(root).args(["tools/check_shortcuts.py"]).output();
        if let Ok(o) = out {
            let text = std::string::String::from_utf8_lossy(&o.stdout);
            assert!(o.status.success(), "python checker failed: {text}");
            assert!(text.contains("latent conflict if enabled: shell.spotlight_search"));
            assert!(text.contains("latent conflict if enabled: shell.overview"));
        }
    }

    #[test]
    fn detects_injected_conflicts() {
        let bad = [
            Raw { action: "a", chord: "Super+E", app: false, enabled: true, locked: false },
            Raw { action: "b", chord: "Super+E", app: false, enabled: true, locked: false },
            Raw { action: "c", chord: "Ctrl+C", app: false, enabled: true, locked: false },
            Raw { action: "d", chord: "Ctrl+C", app: true, enabled: true, locked: false },
        ];
        let c = conflicts(&bad);
        assert!(c.iter().any(|x| matches!(x, Conflict::SameScope { .. })));
        assert!(c.iter().any(|x| matches!(x, Conflict::Shadows { system: "c", app: "d", .. })));
    }

    #[test]
    fn super_tap() {
        let mut t = SuperTap::default();
        assert!(!t.feed(0xE05B, true, 0));
        assert!(t.feed(0xE05B, false, 120), "tap");
        t.feed(0xE05B, true, 200);
        t.feed(0x12, true, 220); // E while held: Win+E, not a tap
        assert!(!t.feed(0xE05B, false, 260));
        t.feed(0xE05B, true, 300);
        assert!(t.feed(0xE05B, false, 2900), "a long hold with no other key is still a tap");
    }
}
