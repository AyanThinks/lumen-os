#!/usr/bin/env python3
"""Validate shortcut presets: syntax, conflicts, locked bindings, required checklist.

This is the reference implementation of the conflict rules the runtime shortcut
engine (crates/shell/input-shortcuts, Phase 4) must implement identically:

  R1  Chords are normalized: modifiers in canonical order Ctrl, Alt, Shift, Super.
  R2  Two ENABLED bindings with the same chord in the same scope -> error.
  R3  An ENABLED system binding with the same chord as an ENABLED app binding -> error
      (the system grab would silently shadow the app default), unless the app
      binding sets allow_shadow = true.
  R4  A preset that `extends` another may not override a `locked` action.
  R5  Disabled bindings are checked for *latent* conflicts (reported, not fatal),
      so the remap UI can warn before a user enables them.
  R6  Enabled gestures must be unique.
  R7  The Windows preset must contain every chord in REQUIRED_WINDOWS, mapped to the
      expected action (the acceptance checklist in docs/05).

Usage: check_shortcuts.py PRESET.toml [PRESET.toml ...]   (stdlib only, Python >= 3.11)
"""
from __future__ import annotations

import os
import re
import sys
import tomllib

MODS = ["Ctrl", "Alt", "Shift", "Super"]
NAMED_KEYS = {
    "Esc", "Tab", "Enter", "Space", "Backspace", "Delete", "Insert", "Home", "End",
    "PageUp", "PageDown", "Left", "Right", "Up", "Down", "PrintScreen", "Menu",
    "Period", "Comma", "Semicolon", "Slash", "Plus", "Minus", "BracketLeft", "BracketRight",
}
NAMED_KEYS |= {f"F{i}" for i in range(1, 25)}
NAMED_KEYS |= {chr(c) for c in range(ord("A"), ord("Z") + 1)}
NAMED_KEYS |= {str(d) for d in range(10)}

REQUIRED_WINDOWS = {
    "Super": "shell.start.toggle",
    "Super+D": "shell.desktop.toggle_show",
    "Super+E": "app.files.open",
    "Super+R": "shell.run_dialog",
    "Super+L": "session.lock",
    "Super+I": "app.settings.open",
    "Super+X": "shell.power_menu",
    "Super+V": "shell.clipboard_history",
    "Super+S": "shell.search",
    "Super+A": "shell.control_center.toggle",
    "Super+N": "shell.notifications.toggle",
    "Super+M": "wm.minimize_all",
    "Super+P": "display.project_mode",
    "Super+Tab": "shell.task_view",
    "Super+Period": "shell.emoji_panel",
    "Super+Home": "wm.minimize_others",
    "Shift+Super+S": "capture.region",
    "Super+Left": "wm.snap.left",
    "Super+Right": "wm.snap.right",
    "Super+Up": "wm.maximize_or_snap_up",
    "Super+Down": "wm.restore_or_minimize",
    "Shift+Super+Left": "wm.move_to_monitor.left",
    "Shift+Super+Right": "wm.move_to_monitor.right",
    "Shift+Super+Up": "wm.stretch_vertical",
    "Ctrl+Super+D": "desktop.new",
    "Ctrl+Super+Left": "desktop.prev",
    "Ctrl+Super+Right": "desktop.next",
    **{f"Super+{n}": f"taskbar.app.activate:{n}" for n in range(1, 10)},
    "Alt+Tab": "wm.switcher.next",
    "Alt+F4": "wm.close",
    "Alt+Space": "wm.window_menu",
    "Alt+Enter": "item.properties",
    "Ctrl+Shift+Esc": "app.task_manager.open",
    "Ctrl+Alt+Delete": "session.secure_attention",
    "Ctrl+C": "edit.copy", "Ctrl+X": "edit.cut", "Ctrl+V": "edit.paste",
    "Ctrl+Z": "edit.undo", "Ctrl+Y": "edit.redo", "Ctrl+A": "edit.select_all",
    "Ctrl+S": "file.save", "Ctrl+F": "edit.find", "Ctrl+P": "file.print",
    "Ctrl+N": "file.new", "Ctrl+W": "window.close_tab_or_window", "Ctrl+T": "tab.new",
    "F2": "item.rename", "F5": "view.refresh", "Delete": "item.delete",
    "Shift+Delete": "edit.cut",  # Files overrides per-app to delete_permanent (docs/05)
    "Ctrl+Shift+N": "files.new_folder",
    "PrintScreen": "capture.ui",
}

errors: list[str] = []
warnings: list[str] = []


def normalize(chord: str, where: str) -> str | None:
    parts = chord.split("+")
    key = parts[-1]
    mods = parts[:-1]
    if chord == "Super":  # tap
        return "Super"
    bad = [m for m in mods if m not in MODS]
    if bad:
        errors.append(f"{where}: unknown modifier(s) {bad} in {chord!r}")
        return None
    if len(set(mods)) != len(mods):
        errors.append(f"{where}: duplicate modifier in {chord!r}")
        return None
    if key not in NAMED_KEYS:
        errors.append(f"{where}: unknown key {key!r} in {chord!r}")
        return None
    return "+".join([m for m in MODS if m in mods] + [key])


def expand(binding: dict) -> list[tuple[str, str]]:
    """Return [(action, raw_chord)] with {1-9} templates expanded."""
    out = []
    for raw in binding.get("keys", []):
        m = re.search(r"\{(\d)-(\d)\}", raw)
        if m:
            lo, hi = int(m.group(1)), int(m.group(2))
            for n in range(lo, hi + 1):
                out.append((binding["action"].replace("{n}", str(n)), raw[: m.start()] + str(n) + raw[m.end():]))
        else:
            out.append((binding["action"], raw))
    return out


def load(path: str, seen: set[str] | None = None) -> dict:
    seen = seen or set()
    if path in seen:
        raise SystemExit(f"extends cycle at {path}")
    seen.add(path)
    with open(path, "rb") as f:
        data = tomllib.load(f)
    meta = data.get("meta", {})
    bindings = {b["action"]: dict(b) for b in data.get("binding", [])}
    gestures = {g["gesture"] + "→" + g["action"]: dict(g) for g in data.get("gesture", [])}
    if "extends" in meta:
        base_path = os.path.join(os.path.dirname(path), meta["extends"] + ".toml")
        base = load(base_path, seen)
        merged = {k: dict(v) for k, v in base["bindings"].items()}
        for action, b in bindings.items():
            if action in merged:
                if merged[action].get("locked"):
                    errors.append(f"{meta.get('id')}: overrides locked action {action!r} (R4)")
                    continue
                merged[action].update(b)
            else:
                b.setdefault("scope", "system")
                merged[action] = b
        g_merged = dict(base["gestures"])
        # gesture override: same action+gesture replaces; enabling handled by update
        g_merged.update(gestures)
        return {"meta": meta, "bindings": merged, "gestures": g_merged}
    for b in bindings.values():
        if "scope" not in b:
            errors.append(f"{meta.get('id')}: binding {b['action']!r} missing scope")
    return {"meta": meta, "bindings": bindings, "gestures": gestures}


def check(path: str) -> None:
    p = load(path)
    pid = p["meta"].get("id", path)
    table: dict[tuple[str, str], list[str]] = {}  # (scope, chord) -> actions (enabled)
    latent: list[tuple[str, str, str]] = []
    allow_shadow: set[str] = set()
    count = 0
    for action, b in p["bindings"].items():
        enabled = b.get("enabled", True)
        if b.get("allow_shadow"):
            allow_shadow.add(action)
        for act, raw in expand(b):
            norm = normalize(raw, f"{pid}:{act}")
            if norm is None:
                continue
            count += 1
            if enabled:
                table.setdefault((b["scope"], norm), []).append(act)
            else:
                latent.append((b["scope"], norm, act))

    # R2
    for (scope, chord), acts in table.items():
        if len(acts) > 1:
            errors.append(f"{pid}: R2 conflict [{scope}] {chord}: {acts}")
    # R3
    for (scope, chord), acts in table.items():
        if scope == "system" and ("app", chord) in table:
            app_acts = [a for a in table[("app", chord)] if a.split(":")[0] not in allow_shadow]
            if app_acts:
                errors.append(f"{pid}: R3 system {chord} {acts} shadows app {app_acts}")
    # R5
    for scope, chord, act in latent:
        hits = table.get((scope, chord), []) + (table.get(("app", chord), []) if scope == "system" else [])
        if hits:
            warnings.append(f"{pid}: latent conflict if enabled: {act} ({chord}) vs {hits}")
    # R6
    gseen: dict[str, str] = {}
    for g in p["gestures"].values():
        if g.get("enabled", True):
            if g["gesture"] in gseen:
                errors.append(f"{pid}: R6 gesture {g['gesture']} bound to {gseen[g['gesture']]} and {g['action']}")
            gseen[g["gesture"]] = g["action"]
    # R7
    if pid == "windows":
        lookup = {chord: acts for (scope, chord), acts in table.items()}
        for chord, action in REQUIRED_WINDOWS.items():
            norm = normalize(chord, "required")
            if norm not in lookup or action not in lookup[norm]:
                errors.append(f"windows: R7 required {chord} -> {action} missing (have {lookup.get(norm)})")
        print(f"  windows: required checklist {len(REQUIRED_WINDOWS)} chords verified")
    print(f"  {pid}: {len(p['bindings'])} actions, {count} chords, {len(gseen)} enabled gestures")


def main(paths: list[str]) -> int:
    for path in paths:
        check(path)
    for w in warnings:
        print("  ! " + w)
    if errors:
        print(f"\nFAILED ({len(errors)}):")
        for e in errors:
            print("  x " + e)
        return 1
    print("\nOK: shortcut presets valid")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:] or ["config/shortcuts/windows.toml", "config/shortcuts/macos.toml"]))
