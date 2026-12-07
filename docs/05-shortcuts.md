# 05 — Shortcut Map

**Source of truth:** `config/shortcuts/windows.toml` (default) and `config/shortcuts/macos.toml` (extends it).
`tools/check_shortcuts.py` enforces rules R1–R7 and the required-Windows checklist (60 chords).
The Phase 4 runtime engine must pass the same test vectors.

## 1. Engine model
- **Pipeline:** kernel input driver → input server (`inputd`) → **shortcut engine** in the compositor → focused app.
  The secure attention sequence (**Ctrl+Alt+Del**) is intercepted in `inputd` itself and can't be grabbed, remapped, or faked by any user process. Synthetic events from `uinput`-like injection carry a flag, and SAS ignores them.
- **Scopes:** `system` (compositor grabs it first) and `app` (toolkit default, overridable per app). Rule: a focused text input consumes plain and Shift-modified printable keys before app-scope shortcuts. System scope always wins.
- **Layers (top wins):** per-app user override → user global overrides → preset (macOS-style extends Windows) → built-in.
- **Super tap** fires on key *release* only if no other key was pressed and the hold was < 400 ms. So Super+anything never opens Start.
- **Layout independence:** chords bind to *key positions* for letters/digits by default (`Super+Z` stays in the same place on AZERTY). Users can switch to "by character". Punctuation keys (Period, Slash, Plus, Minus, brackets) bind by character.

## 2. Conflict rules (enforced in CI and in the Remap UI)
| Rule | Condition | Result |
|---|---|---|
| R1 | Normalize modifier order `Ctrl Alt Shift Super` | — |
| R2 | Same chord, same scope, both enabled | **Error.** The UI shows both and asks which keeps it. |
| R3 | System chord equals an app-default chord | **Error** unless the app binding sets `allow_shadow` |
| R4 | Overriding a `locked` action (SAS) | **Refused** |
| R5 | Disabled binding would conflict | Warning shown *before* the user enables it |
| R6 | Duplicate enabled gesture | Error |
| R7 | Windows preset missing any brief-mandated chord | Error |
| Runtime | An app registers a global hotkey that collides | Refused. The app gets an error and the user sees a notification offering to remap. |

**Remap UI** (Settings ▸ Keyboard ▸ Shortcuts): searchable list grouped like §3. Click a row, press the new chord, and the conflict panel appears inline. "Reset to preset" works per row and globally. Import/export as TOML. Per-app overrides tab.

## 3. Default map (Windows preset)

### Shell and system
| Chord | Action |
|---|---|
| Win (tap), Ctrl+Esc | Start menu / Controls Gallery |
| Win+S | Search (Start in search mode) |
| Win+A | Control Center |
| Win+N | Notification Center + calendar |
| Win+D | Show/restore desktop |
| Win+, | Peek desktop |
| Win+E | Files |
| Win+R | Run dialog |
| Win+I | Settings |
| Win+X | Power-user menu |
| Win+V | Clipboard history |
| Win+L | Lock |
| Win+. / Win+; | Emoji and symbols panel |
| Win+T / Win+B | Focus taskbar / tray |
| Win+K | Cast |
| Win+H | Dictation (local model) |
| Win+G | Performance overlay (FPS, frame-time graph, GPU) |
| Win+Space / Win+Shift+Space | Next / previous input layout |
| Ctrl+Shift+Esc | Task Manager |
| Ctrl+Alt+Del | Secure attention screen (Lock, Switch user, Sign out, Task Manager, Power). **Locked.** |

### Windows and desktops
| Chord | Action |
|---|---|
| Win+← / Win+→ | Snap left/right half. Repeat to cycle ⅓/½/⅔. Then snap assist offers other windows. |
| Win+↑ / Win+↓ | Maximize (or snap top) / restore, then minimize |
| Win+Shift+← / → | Move window to monitor left/right |
| Win+Shift+↑ / ↓ | Stretch / unstretch vertically |
| Win+Z | Snap layouts flyout |
| Win+Home | Minimize all except active |
| Win+M / Win+Shift+M | Minimize all / restore |
| Win+Tab | Task View (windows + virtual desktops) |
| Win+Ctrl+D / F4 | New / close virtual desktop |
| Win+Ctrl+← / → | Previous / next desktop |
| Win+P | Display mode (PC only / Duplicate / Extend / Second only) |
| Alt+Tab / Alt+Shift+Tab | Glass switcher with live previews (hold Alt; Tab cycles; arrows move; W closes highlighted; Esc cancels) |
| Ctrl+Alt+Tab | Sticky switcher (stays open) |
| Alt+F4 | Close window. On the desktop: shutdown dialog. |
| Alt+Space | Window menu (Restore, Move, Size, Minimize, Maximize, Always on top, Close) |
| F11 | Fullscreen (app) |

### Taskbar
| Chord | Action |
|---|---|
| Win+1..9 | Launch / focus / minimize app N |
| Win+Shift+1..9 | New instance |
| Win+Ctrl+1..9 | Cycle app N's windows |
| Win+Alt+1..9 | Jump list of app N |

### Capture
| Chord | Action |
|---|---|
| PrintScreen | Capture UI (region, window, full, record) |
| Win+Shift+S | Region snip to clipboard + notification to annotate |
| Win+PrintScreen | Full screen saved to Pictures/Screenshots |
| Alt+PrintScreen | Active window |
| Win+Alt+R | Start/stop screen recording |

### Accessibility
| Chord | Action |
|---|---|
| Win+U | Accessibility settings |
| Win++ / Win+- / Win+Esc | Magnifier in / out / exit |
| Win+Ctrl+Enter | Screen reader on/off |
| Win+Ctrl+O | On-screen keyboard |
| Win+Ctrl+C | Color filters |
| Alt+Shift+PrintScreen | High contrast on/off |

### Editing and navigation (toolkit defaults, app scope)
Ctrl+C / Ctrl+Insert copy · Ctrl+X cut · Ctrl+V / Shift+Insert paste · Ctrl+Shift+V paste plain · Ctrl+Z undo · Ctrl+Y / Ctrl+Shift+Z redo · Ctrl+A select all · Ctrl+S save · Ctrl+Shift+S save as · Ctrl+O open · Ctrl+F find · F3 find next · Ctrl+H replace · Ctrl+P print · Ctrl+N new · Ctrl+W / Ctrl+F4 close tab or window · Ctrl+T new tab · Ctrl+Shift+T reopen tab · Ctrl+Tab / Ctrl+Shift+Tab switch tabs · F2 rename · F5 / Ctrl+R refresh · Del delete (to Trash) · **Shift+Del** cut in text; **permanent delete (with confirm) in Files** via per-app override · Ctrl+Shift+N new folder · Alt+Enter properties · Alt+← / Backspace back · Alt+→ forward · Alt+↑ parent · Ctrl+L / Alt+D address bar · Ctrl++ / Ctrl+- / Ctrl+0 zoom · F1 help · F6 cycle panes · F10 menu bar · Shift+F10 / Menu context menu · Ctrl+Backspace delete word · Ctrl+←/→ word · Ctrl+↑/↓ paragraph.

### Optional macOS-style extras (off by default in Windows preset)
| Binding | Default | Note |
|---|---|---|
| Spotlight-style search | Alt+Space | Conflicts with window menu (R5 warning). The UI makes you choose. |
| Overview (all windows, spread) | Ctrl+↑ | Shadows editor paragraph-up (R5 warning) |
| 3-finger swipe ↑ / ↓ | Overview / show desktop | |
| 3-finger swipe ← / → | Next / previous desktop | |
| 2-finger swipe from right edge | Notification Center | |
| 4-finger swipe ← | App switcher | |

## 4. macOS-style preset (summary of differences)
Super takes the Cmd role: Super+C/V/X/Z/A/S/F/P/N/W/T/Q/M/H. Super+Space search, Ctrl+Space input layout, Super+Tab switcher, Ctrl+↑ Overview (on), Ctrl+↓ Task View, Ctrl+←/→ desktops, F11 show desktop, Ctrl+Super+F fullscreen, Super+Shift+3/4/5 capture, Super+Alt+Esc Task Manager, Ctrl+Super+Q lock, Ctrl+Alt+arrows snapping, Ctrl+Super+1..9 taskbar apps, Alt+arrows word/paragraph. Gestures on. **Ctrl+Alt+Del is unchanged (locked).**

## 5. Shortcut test checklist (Phase 4 acceptance)
Automated via input injection in a headless compositor session (`tests/shortcuts/`). Each test asserts the observable outcome, not just that the handler ran:
- [ ] Every chord in `REQUIRED_WINDOWS` (60 entries) produces its action. Checked with a11y-tree / WM-state assertions.
- [ ] Win tap opens Start; Win+E does **not** open Start (tap detection).
- [ ] Alt+Tab with 3 windows: hold Alt, press Tab twice, release → third MRU window focused.
- [ ] Win+← then pick from snap assist → two windows tile 50/50 ± 1 px.
- [ ] Win+1 with app 1 focused → minimizes it.
- [ ] Ctrl+Alt+Del from an injected (synthetic) event → **ignored**. From the physical keyboard → SAS screen.
- [ ] An app requesting the global hotkey Win+E → refused with an error code.
- [ ] Switching the preset to macOS → Super+C copies in the Text editor, and Win+E no longer opens Files.
- [ ] Remapping Win+S to Alt+Space → R5/R2 dialog appears. Choosing "replace" unbinds the window menu.
- [ ] AZERTY layout: Win+Z (position) opens snap layouts.
