# lumen-glass

**Status:** partial (CPU renderer; GPU path is Phase 3+)

The Liquid Glass software renderer: continuous-squircle shapes with analytic anti-aliasing, layered shadows, downsampled backdrop blur (cacheable `Backdrop`), saturation, tint, grain, inner glow, inner stroke and the 135° luminous border. Also springs, the wallpaper and the logo mark. Every constant is generated from `design/tokens/tokens.json` by `build.rs`. Used by the kernel splash and the terminal.
