# 00 — Product Specification

## 1. One-line pitch
The most beautiful desktop you have used. It works the way your Windows hands already expect.

## 2. Personas
| Persona | Comes from | Must-haves on day 1 | Delight |
|---|---|---|---|
| **Wren, power user** | Windows 11 | Win-key shortcuts, Alt+Tab, snap layouts, Explorer-like file manager, taskbar with jump lists, Task Manager | Glass, speed, nothing forced |
| **Mika, designer** | macOS | Smooth motion, typography, Control Center, Spotlight-style search, trackpad gestures (opt-in) | Real Windows productivity without ugliness |
| **Sam, gamer** | Windows | Steam / Win32 games via compat layer, low input latency, VRR, HDR, a "game mode" focus | No ads, no background bloat |
| **Ada, developer** | Linux / any | Terminal, POSIX/Linux compat, package manager, scripting of every shell feature | Reproducible atomic system |
| **Lee, low-vision user** | any | Screen reader, high contrast, large text, Reduce Transparency | Glass that never hurts legibility |

## 3. Product principles (ranked; earlier wins conflicts)
1. **User ownership.** No forced updates, ads, or upsells. Telemetry is opt-in. Local accounts are the default. The user can always roll back.
2. **Security by default.** Verified boot, full-disk encryption, capability permissions, sandboxed apps.
3. **Familiarity.** Nothing a Windows user relies on daily is missing or moved without a written justification in this repo.
4. **Speed.** Cold boot under 10 s to an interactive desktop on an NVMe reference machine. App launch under 1 s. Idle RAM under 1.2 GB after login.
5. **Consistency.** One design system, one Settings app, one way to do each thing.
6. **Beauty.** Liquid Glass, springs, squircles. Beauty never overrides 1 to 5. Glass never reduces legibility below WCAG AA.
7. **Accessibility and i18n from day one.** Every component ships with an a11y tree node, keyboard path, RTL layout, and translatable strings.

## 4. Scope (v1.0)
**In:** x86_64 UEFI PCs (aarch64 second), QEMU/VM, and Intel/AMD iGPUs plus a defined dGPU list. The desktop shell (taskbar, Start/Controls Gallery, Control Center, notifications, search, widgets, lock/login). Core apps: Files, Terminal, Settings, Text, Store, Task Manager, Capture, Calculator, Clipboard history. The native app format. Windows app compat (Win32/DX via translation). Linux ABI compat. Atomic updates.

**Out (v1.0 non-goals):** tablet-first UI, phone, mandatory cloud account, built-in ad or news feeds, legacy BIOS boot, 32-bit x86 kernel, kernel-mode anti-cheat compatibility (documented limitation).

## 5. Key user journeys (acceptance-level)
| # | Journey | Pass condition |
|---|---|---|
| J1 | Power on → desktop | ≤ 10 s on the reference box. The glass boot animation never stutters (no frame > 16.7 ms). |
| J2 | Press **Win**, type "term", press **Enter** | Terminal visible in ≤ 600 ms total. The search field already has focus when the panel opens. |
| J3 | Turn on Bluetooth from Control Center | **Win+A** → arrows → **Space**. The tile fills with accent within 1 frame and the BT state changes within 300 ms. |
| J4 | Drag "Timer" from Start gallery to Control Center | Drop target highlights. The tile springs into the slot and persists across reboot. |
| J5 | Snap two windows side by side | **Win+←**, then pick the other window from snap assist. Or use the Window Layout tile. |
| J6 | Install a Windows .exe | Double-click → compat prompt → runs in a sandbox. Its taskbar icon and Alt+Tab preview work. |
| J7 | Update | The user schedules it. It applies on next reboot, atomically. "Roll back" appears in the boot menu and in Settings. |
| J8 | Reduce Transparency on | All glass becomes frosted-solid on the next frame. Contrast is ≥ 4.5:1 everywhere (automated check). |

## 6. Success metrics (measured locally; never phoned home)
- p99 compositor frame time ≤ 8.33 ms at 1440p / 120 Hz on Intel Iris Xe class iGPU with 4 glass windows open.
- Input-to-photon ≤ 25 ms (cursor), ≤ 40 ms (typing in Terminal).
- 100% of the shortcut checklist (docs/05) passes in automated input-injection tests.
- Zero network connections on first boot until the user opts in. Verified by a firewall log test.

## 7. Business and ethics constraints
- No third-party trademarked icons, fonts, or assets. All icons are original. The UI font is an OFL-licensed variable font (Inter at launch; a custom cut is an option).
- macOS/Windows *behaviours* are matched. Their artwork, wording, and trade dress are not copied. Feature names are our own: "Controls Gallery", "Share" (not AirDrop), "Stage Groups" (not Stage Manager), "Overview" (not Mission Control).
- Licenses: kernel and system under Apache-2.0 / MIT dual license. Third-party code must be compatible. GPL components (e.g. ported drivers) live only in separate user-space processes, with a license boundary documented in `third_party/`.
