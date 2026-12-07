# lumen-shortcuts

**Status:** implemented

The shortcut engine. At build time `build.rs` compiles `config/shortcuts/windows.toml` and `macos.toml` (`extends`, `{1-9}` expansion) into static tables.

At runtime it provides:
- chord normalisation (R1)
- scoped lookup (system vs app)
- `chord_for` for menus and help text
- conflict detection: R2 same-scope, R3 shadowing, R5 latent
- `SuperTap`, which detects Super pressed and released alone

Tests check that it agrees with `tools/check_shortcuts.py` on the shipped presets. Prism resolves every key press through `system_action` before an app sees it.

User remapping (editing the tables at runtime) is not exposed yet.
