# lumen-font

**Status:** implemented

Inter (SIL OFL 1.1, `design/fonts/`) rasterized **at build time** by `build.rs` (using `fontdue` on the host) into alpha atlases. The atlases cover the token type scale (11, 12, 13, 14, 15, 17, 20, 26 and 34 px) in Regular and Semibold, for Latin-1 plus a few symbols.

At runtime the crate only blits glyphs, which means it has no floating point, no font parsing, and costs nothing at startup. `face(size, weight)` returns a `Face` with `measure`, `draw` (RGB canvas), `draw_argb` (client surfaces) and `ellipsize`.

Limits: no kerning, no shaping, no sizes outside the scale, and only Latin-1.
