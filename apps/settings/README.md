# Settings (`settings`)

**Status:** partial

Edits the shell settings that Prism owns:
- dark mode, accent colour, Reduce Transparency and Reduce Motion
- brightness, Night Light and the performance HUD
- the shortcut preset

Changes go to Prism as `SETTING` requests. Prism validates them, applies them, persists them to `/home/.config/shell.conf` and broadcasts `THEME` back to every client. Reduce Motion is stored but Prism does not read it yet (animations are springs either way).

Missing pages: network, sound devices, users, updates, and shortcut remapping.
