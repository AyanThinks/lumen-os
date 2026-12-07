# Lumen OS (working codename)

> **Placeholder name.** "Lumen" stands in for `[OS NAME]` until a final name is
> chosen and cleared for trademark. The name appears in one constant
> (`OS_NAME` in `config/branding.toml`) plus these docs. Renaming is a search and replace.

Lumen is a from-scratch desktop operating system. It aims for macOS-level visual polish,
Windows-level productivity and familiarity, and a **Liquid Glass** visual identity.
It ships with no ads, no forced updates, and no telemetry by default.

## Status: Phase 0 (specification) is complete and awaiting approval

Nothing in this repository boots yet. Phase 0 produces the specs, design tokens,
shortcut map, and the validation tooling that later phases build on.

| Doc | Contents |
|---|---|
| [docs/00-product-spec.md](docs/00-product-spec.md) | Vision, personas, principles, scope, non-goals, success metrics |
| [docs/01-design-language.md](docs/01-design-language.md) | Liquid Glass material, tokens, geometry, borders, type, motion, accessibility |
| [docs/02-start-menu.md](docs/02-start-menu.md) | Two-pane Start menu / Controls Gallery: wireframe, tile system, drag and drop, keyboard |
| [docs/03-control-center.md](docs/03-control-center.md) | Control Center grid: wireframe, edit mode, expansion, Control API mapping |
| [docs/04-taskbar.md](docs/04-taskbar.md) | Hybrid taskbar/dock: geometry, modes, tray, flyouts |
| [docs/05-shortcuts.md](docs/05-shortcuts.md) | Complete shortcut map, presets, remapping and conflict rules |
| [docs/06-architecture.md](docs/06-architecture.md) | Kernel, boot, drivers, FS, compositor, shell, SDK, compat, updates, AI. Every decision comes with its trade-offs |
| [docs/07-threat-model.md](docs/07-threat-model.md) | Assets, adversaries, trust boundaries, STRIDE, mitigations |
| [docs/08-repo-layout.md](docs/08-repo-layout.md) | Repository and crate structure, conventions, CI |
| [docs/09-roadmap.md](docs/09-roadmap.md) | Phases 1 to 6: goals, exit criteria, risks. Includes the detailed Phase 1 plan |

Machine-readable sources of truth (checked in CI):

- `design/tokens/tokens.json`: every design token (blur tiers, tints, radii, borders, shadows, motion).
- `config/shortcuts/*.toml`: the default (Windows) and macOS-style shortcut presets.

## Verify Phase 0 locally

```bash
python3 tools/validate_tokens.py design/tokens/tokens.json
python3 tools/check_shortcuts.py config/shortcuts/windows.toml config/shortcuts/macos.toml
```

Both scripts use only the Python 3.11+ standard library. CI runs the same checks
(`.github/workflows/ci.yml`).
