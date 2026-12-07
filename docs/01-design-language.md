# 01 — Liquid Glass Design Language

Source of truth for every value: `design/tokens/tokens.json`. This doc explains intent.
If the doc and the JSON disagree, the JSON wins and the doc is a bug.
`tools/validate_tokens.py` enforces the invariants listed here in CI.

## 1. Material model

Every surface (window, panel, menu, widget, notification, taskbar) is composited as a stack, bottom to top:

```
 ┌──────────────────────────────────────────────────────────────┐
 │ 8  Specular catch-light (cursor/focus-driven, additive)      │
 │ 7  Border: 1–1.5px gradient stroke + 0.5px inner stroke      │
 │ 6  Content (text, icons, tiles)                              │
 │ 5  Inner glow (1.5px soft white rim inside the edge)         │
 │ 4  Grain noise (2–3% alpha, breaks banding)                  │
 │ 3  Tint (mode color × adaptive alpha)                        │
 │ 2  Refraction (edge-band displacement of the blurred sample) │
 │ 1  Backdrop: sample → downsample → dual-Kawase blur → sat.   │
 │ 0  Layered shadow (outside the shape, under everything)      │
 └──────────────────────────────────────────────────────────────┘
```

### 1.1 Blur tiers
| Tier | σ (px) | Downsample | Saturation | Used by |
|---|---|---|---|---|
| light | 12 | ½ | 1.35 | tiles on glass, tooltips, taskbar hover preview chrome |
| medium | 24 | ¼ | 1.55 | taskbar, menus, notifications, window sidebars |
| heavy | 48 | ⅛ | 1.80 | Start menu, Control Center, lock screen, Alt+Tab, modals |

The saturation boost keeps the glass colorful. Without it, heavy blur turns wallpapers to mud.

### 1.2 Refraction
Inside a 6 px band along the edge, the blurred backdrop sample is displaced along the shape's inward normal. The displacement scales with distance from the edge, up to 3 px, with a 0.35 px R/B channel split (chromatic). The normal comes analytically from the squircle SDF (see §2), so it costs no extra texture reads. It is off under Reduce Transparency and in power-saver mode.

### 1.3 Specular catch-light
This is a soft elongated highlight along the top-left border arc. Its angle follows the cursor's position relative to the surface center, at most ±18° and smoothed over 120 ms. Intensity is 0.55 when focused and 0.25 when unfocused. It never animates under Reduced Motion. Instead it stays fixed at 135°.

### 1.4 Adaptive tint and contrast (glass never hurts readability)
1. The compositor already has the blurred backdrop. From the ¼-res blur it computes the mean and the 90th-percentile luminance under each text-bearing region. The region list comes from the toolkit's layout via a `ContrastRegion` hint.
2. It picks the minimum tint alpha in `[base, base + adaptive_range]` that gives ≥ 4.5:1 for body text and ≥ 3:1 for large text and icons. The result is low-pass filtered over 200 ms so it never flickers.
3. In **Auto mode**, if the backdrop mean luminance stays > 0.6 for 1 s, the surface flips to the light palette. If it stays < 0.35, it flips to dark (hysteresis band 0.35–0.6).
4. The validator proves that the worst-case backdrops (black, white, saturated primaries) are reachable within the range. Current worst case: dark-mode secondary text needs α 0.77 of a max 0.82.

### 1.5 Tiles and controls on glass
- Inactive: frosted lighter fill (`glass.tile_fill.*.inactive`), light blur tier, no border gradient except a 0.5 px hairline.
- Hover / pressed: fill steps up. Pressed also scales to 0.96 on the `snappy` spring.
- **Active toggle:** solid accent fill with an on-accent glyph (white, or near-black for orange/yellow/green accents, chosen for ≥ 3:1). A 150 ms glow pulse plays on activation.

## 2. Geometry

### 2.1 Squircle corners
All corners are continuous superellipse curves. **Exact definition** (implemented in the Phase 1 splash and checked by the boot test): a corner of radius `r` and smoothing `s` (token `radius.smoothing` = 0.6) is the superellipse `|x/a|^n + |y/a|^n = 1` with extent `a = r(1+s)`. The exponent `n` is chosen so that its 45° inset equals that of a circular corner of radius `r`, i.e. `a(1 − 2^(−1/n)) = r(1 − 1/√2)`. For `panel` (r = 28) that gives a = 44.8 and n ≈ 3.43. So "radius 28" looks as round as a 28 px circle at the diagonal, but the curve eases into the straight edges with no curvature jump. If `a` would exceed half the shape's width or height, it's clamped. The GPU renderer (Phase 3) evaluates the same curve as an SDF in the fragment shader, so one shader produces fill, border, inner glow, refraction normal, and anti-aliasing at any scale.

| Token | px | Use |
|---|---|---|
| xs | 6 | checkboxes, small badges |
| sm | 8 | buttons, text fields, menu items |
| md | 12 | small tiles, list selection pills, thumbnails |
| window | 14 | top-level windows (0 when maximized/snapped-to-edge) |
| lg | 16 | wide tiles, flyouts, notifications |
| xl | 22 | large tiles, taskbar |
| panel | 28 | Start menu, Control Center, Alt+Tab, lock card |
| pill / circle | full | toggles, tray pills, single-action circle buttons |

**Concentricity rule:** inner radius = outer radius − padding (minimum `xs`). The toolkit enforces this automatically for nested glass.

### 2.2 Borders
- Width: 1 px at all scales (snapped to device pixels; the stroke itself is never fractional), and 1.5 px when a window/panel is focused.
- Gradient at 135°: top-left `start` → `mid` → bottom-right `end`. The light and dark palettes are in tokens.
- Inner stroke: 0.5 px, inset 1 px, dark-ish. It separates glass from bright backdrops.
- Focused surfaces multiply border alpha by 1.35, step their shadow from level 2 to 3, and brighten the specular.
- Unfocused windows: content dims 4% and tint alpha rises by 0.06. Applied with the `gentle` spring.

### 2.3 Shadows
Five levels, each 0 to 3 stacked Gaussian layers (tokens `shadow.level`). In dark mode alphas are ×1.6. Shadows render once per size from a cached 9-slice SDF texture, so they cost nearly nothing per frame.

## 3. Color
- Accent (user-chosen; default blue `#0A84FF`): drives active toggles, focus rings, selection, progress, and the Start "Done" button.
- Modes: Light, Dark, Auto (time-based or wallpaper-adaptive, per §1.4).
- Text roles: primary / secondary / tertiary. Tertiary is only for ≥ 15 px or decorative text.
- Focus ring: 2 px accent, 2 px offset, plus a 35% accent halo. It is always drawn for keyboard focus and never for mouse focus (the `:focus-visible` model).

## 4. Typography
- **Inter Variable** (SIL OFL) at launch. Fallback chain: Noto families for CJK, Arabic, Indic, and emoji. Shaping uses HarfBuzz-compatible shaping (rustybuzz). Rendering uses grayscale AA with subpixel positioning. No subpixel RGB, because it breaks on glass.
- Type scale in tokens (`caption2` 11 to `display` 34). Optical size axis follows the point size.
- Large Text setting: scales the type ramp ×1.0 to ×2.0 in 5 steps. Layouts reflow instead of clipping.

## 5. Iconography (original only)
- 24-unit grid, 2 px keyline, rounded caps and joins. Glyphs use a single weight (monoline) for UI.
- App icons: squircle tile with soft two-stop gradient and one bold, simple central motif. Soft inner highlight. No text in icons.
- Shipped as SVG-subset vector, rasterized and cached per scale.
- Every icon is designed in-house. A CI check (`tools/` in Phase 4) rejects assets whose hash matches known third-party sets.

## 6. Motion
- 120 fps target. Every animation is a spring (tokens `motion.spring`) driven by the compositor's animation clock, not the app. Apps request transitions declaratively, so they stay smooth even when an app stalls.
- **Interruptible:** a retarget keeps the current velocity. Nothing ever "jumps".
- Damping ratios are validated to sit in [0.4, 1.0] and settle in < 700 ms.

| Interaction | Spring | Notes |
|---|---|---|
| Toggle | snappy (ζ 0.83, ~210 ms) | fill color crossfades, glyph scales 0.9→1 |
| Panel open / close | default / snappy | scale 0.96→1 + opacity + blur radius ramps in (blur animates from σ/3) |
| Tile reorder | default | displaced tiles move on independent springs, staggered 12 ms |
| Window minimize | genie | mesh-warped 16×16 grid toward the taskbar icon, 380 ms |
| Taskbar magnification | bouncy (ζ 0.51) | cosine falloff over 3 neighbours, max ×1.5 |
| Expand to detail | gentle | shared-element transition from tile to detail card |

**Micro-interactions:** a 1–2 px "nudge" at the end of drag reorders and a press-depth scale. Where hardware supports it, the touchpad gives a haptic tick.

## 7. Accessibility fallbacks (each one a single switch)
| Setting | Effect |
|---|---|
| Reduce Transparency | All glass → `glass.reduce_transparency` solid colors. No blur, refraction, or specular. Borders stay. |
| Increase Contrast | Borders 2 px solid. Tile fills +20% opacity. Secondary text → primary. |
| High Contrast themes | `glass.high_contrast` palette, ≥ 7:1, system colors exposed to apps |
| Reduce Motion | Springs → 120 ms crossfades. Genie → fade+scale. No parallax or specular follow. |
| Large Text | Type ramp ×1–2, layouts reflow |
| Screen reader | Every component exposes an AccessKit-style node (role, name, state, actions) |

Power-aware degradation (automatic, in order): drop refraction, then specular follow, then go one blur tier lighter, then cache static backdrops only, then fall back to Reduce Transparency. It triggers when the frame budget is missed for 30 consecutive frames or the user enables battery saver.

## 8. Component inventory (Phase 4 builds these in the SDK)
Button (filled/tinted/plain/circle), Toggle (switch and tile), Slider (tile slider with end icons), Segmented control, Text field / Search field, Menu / Context menu, Popover / Flyout, List / Sidebar with selection pill, Tile (S circle, M square, Wide pill, L square, Tall), Window chrome (mac-style left or Windows-style right controls), Notification card, Progress (bar/ring/icon badge), Tooltip, Sheet / Dialog.
