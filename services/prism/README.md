# prism (display server)

**Status:** partial (single display; CPU rendering; no client-side damage double-buffering)

It owns the framebuffer (write-combining) and receives keyboard and mouse events from the PS/2 driver. It composites client surfaces, which are shared-memory ARGB VMOs it allocates and maps (protocol: `lumen_proto::display`), and draws server-side Liquid Glass window chrome. It routes keys to the focused client, sends resize, close and focus events, and logs window geometry for tests.

Known limits: clients draw into the same buffer Prism reads, so tearing is possible (double buffering is planned for Phase 4). Under TCG, frames that rebuild glass take seconds; on the host the same code takes about 20 ms (see `cargo xtask prism`).
