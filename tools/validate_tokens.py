#!/usr/bin/env python3
"""Validate Liquid Glass design tokens.

Checks:
  1. Required groups/keys exist.
  2. Blur tiers strictly increase (sigma, downsample, saturation).
  3. Radius scale is monotonic and window radius sits between md and xl.
  4. Shadow levels exist and use well-formed layers.
  5. Springs are under/critically damped within a sane range (no infinite settle).
  6. LEGIBILITY: for every mode, worst-case backdrop (pure black and pure white,
     plus saturated primaries), text over glass must reach contrast.body_min
     using base tint alpha + at most `adaptive_range`. Reports the alpha the
     runtime adaptive-tint system would need.
  7. Reduce-Transparency and High-Contrast surfaces pass body_min outright.
  8. Every accent color has an on-accent glyph color meeting contrast.icon_min.

Exit code 0 on success, 1 on any failure. Standard library only.
"""
from __future__ import annotations

import json
import math
import re
import sys

FAILS: list[str] = []
NOTES: list[str] = []


def fail(msg: str) -> None:
    FAILS.append(msg)


# ---------- color helpers ----------
def parse_color(s: str) -> tuple[float, float, float, float]:
    s = s.strip()
    if s.startswith("#"):
        h = s[1:]
        if len(h) == 6:
            return (int(h[0:2], 16) / 255, int(h[2:4], 16) / 255, int(h[4:6], 16) / 255, 1.0)
        raise ValueError(f"bad hex color {s}")
    m = re.fullmatch(r"rgba\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*,\s*([0-9.]+)\s*\)", s)
    if m:
        r, g, b, a = m.groups()
        return (int(r) / 255, int(g) / 255, int(b) / 255, float(a))
    raise ValueError(f"unparseable color {s!r}")


def over(fg: tuple[float, float, float, float], bg: tuple[float, float, float]) -> tuple[float, float, float]:
    """Source-over in gamma space (matches how the compositor blends sRGB8 targets)."""
    a = fg[3]
    return tuple(fg[i] * a + bg[i] * (1 - a) for i in range(3))  # type: ignore[return-value]


def lin(c: float) -> float:
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def lum(rgb: tuple[float, float, float]) -> float:
    r, g, b = (lin(x) for x in rgb)
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def contrast(a: tuple[float, float, float], b: tuple[float, float, float]) -> float:
    la, lb = lum(a), lum(b)
    hi, lo = max(la, lb), min(la, lb)
    return (hi + 0.05) / (lo + 0.05)


WORST_BACKDROPS = {
    "black": (0.0, 0.0, 0.0),
    "white": (1.0, 1.0, 1.0),
    "red": (1.0, 0.0, 0.0),
    "green": (0.0, 1.0, 0.0),
    "blue": (0.0, 0.0, 1.0),
    "yellow": (1.0, 1.0, 0.0),
    "mid-gray": (0.5, 0.5, 0.5),
}


def require(d: dict, path: str):
    cur = d
    for part in path.split("."):
        if not isinstance(cur, dict) or part not in cur:
            fail(f"missing token: {path}")
            return None
        cur = cur[part]
    return cur


def main(path: str) -> int:
    with open(path, encoding="utf-8") as f:
        t = json.load(f)

    for p in [
        "color.accent.default", "color.on_accent", "color.text.light.primary", "color.text.dark.primary",
        "glass.tiers.light", "glass.tiers.medium", "glass.tiers.heavy",
        "glass.tint.light", "glass.tint.dark", "glass.reduce_transparency", "glass.high_contrast",
        "radius", "border.gradient.light", "border.gradient.dark", "shadow.level", "motion.spring",
        "motion.reduced_motion", "contrast.body_min", "type.scale.body",
    ]:
        require(t, p)
    if FAILS:
        return report()

    # 2. blur tiers monotonic
    tiers = [t["glass"]["tiers"][k] for k in ("light", "medium", "heavy")]
    for key in ("blur_sigma_px", "downsample", "saturation", "kawase_passes"):
        vals = [x[key] for x in tiers]
        if not all(a < b for a, b in zip(vals, vals[1:])):
            fail(f"glass.tiers.*.{key} must strictly increase light<medium<heavy, got {vals}")
    for name, tier in zip(("light", "medium", "heavy"), tiers):
        # Blur runs on a downsampled backdrop. The sigma left in downsampled space must be
        # large enough to hide aliasing (>=3px) and small enough to stay cheap (<=8px).
        # Exact pass offsets are calibrated against a true Gaussian in Phase 3 tests.
        ds_sigma = tier["blur_sigma_px"] / tier["downsample"]
        if not (3 <= ds_sigma <= 8):
            fail(f"tier {name}: sigma/downsample = {ds_sigma:.1f}px, must be in [3,8]")

    # 3. radius scale
    r = t["radius"]
    order = ["xs", "sm", "md", "lg", "xl", "panel"]
    vals = [r[k] for k in order]
    if not all(a < b for a, b in zip(vals, vals[1:])):
        fail(f"radius scale must increase {order}: {vals}")
    if not (r["md"] <= r["window"] <= r["xl"]):
        fail("radius.window must be between md and xl")
    if not (0 <= r["smoothing"] <= 1):
        fail("radius.smoothing must be in [0,1]")

    # 4. shadows
    for lvl, layers in t["shadow"]["level"].items():
        for layer in layers:
            if len(layer) != 4 or not (0 < layer[3] <= 0.3):
                fail(f"shadow level {lvl} malformed layer {layer}")
    for use, lvl in t["shadow"]["usage"].items():
        if lvl not in t["shadow"]["level"]:
            fail(f"shadow.usage.{use} references unknown level {lvl}")

    # 5. springs: damping ratio zeta = c / (2*sqrt(k*m)); settle time ~ 4/(zeta*omega)
    for name, s in t["motion"]["spring"].items():
        k, c, m = s["stiffness"], s["damping"], s["mass"]
        omega = math.sqrt(k / m)
        zeta = c / (2 * math.sqrt(k * m))
        settle_ms = 4 / (zeta * omega) * 1000 if zeta < 1 else 4 / omega * 1000 * zeta
        NOTES.append(f"spring {name:8s} zeta={zeta:.2f} settle~{settle_ms:.0f}ms")
        if not (0.4 <= zeta <= 1.0):
            fail(f"spring {name}: damping ratio {zeta:.2f} outside [0.4,1.0]")
        if settle_ms > 700:
            fail(f"spring {name}: settles in ~{settle_ms:.0f}ms (>700ms feels sluggish)")
    for use, sp in t["motion"]["usage"].items():
        if sp not in t["motion"]["spring"]:
            fail(f"motion.usage.{use} references unknown spring {sp}")

    # 6. legibility on glass with adaptive tint
    body_min = t["contrast"]["body_min"]
    for mode in ("light", "dark"):
        tint = t["glass"]["tint"][mode]
        tint_rgb = parse_color(tint["color"])[:3]
        base_a, rng = tint["alpha"], tint["adaptive_range"]
        text = t["color"]["text"][mode]
        for role in ("primary", "secondary"):
            tc = parse_color(text[role])
            worst_needed = 0.0
            for bname, bd in WORST_BACKDROPS.items():
                needed = None
                for step in range(0, 101):
                    a = min(1.0, base_a + rng * step / 100)
                    surface = over((*tint_rgb, a), bd)
                    if contrast(over(tc, surface), surface) >= body_min:
                        needed = a
                        break
                if needed is None:
                    fail(f"{mode}/{role} text over backdrop {bname}: cannot reach {body_min}:1 even at alpha {base_a + rng:.2f}")
                else:
                    worst_needed = max(worst_needed, needed)
            NOTES.append(f"glass {mode:5s} {role:9s}: worst-case tint alpha needed {worst_needed:.2f} (base {base_a}, max {base_a + rng:.2f})")

    # 7. reduce transparency / high contrast
    for mode in ("light", "dark"):
        rt = parse_color(t["glass"]["reduce_transparency"][mode]["color"])[:3]
        for role in ("primary", "secondary"):
            tc = parse_color(t["color"]["text"][mode][role])
            c = contrast(over(tc, rt), rt)
            if c < body_min:
                fail(f"reduce_transparency {mode}/{role}: {c:.2f}:1 < {body_min}")
        hc = t["glass"]["high_contrast"][mode]
        c = contrast(parse_color(hc["surface"])[:3], parse_color(hc["border"])[:3])
        if c < 7.0:
            fail(f"high_contrast {mode}: border/surface {c:.2f}:1 < 7 (AAA)")

    # 8. accent glyph contrast
    icon_min = t["contrast"]["icon_min"]
    on_accent = t["color"]["on_accent"]
    for name, val in t["color"]["accent"].items():
        if name == "default":
            if val not in t["color"]["accent"]:
                fail(f"accent.default '{val}' is not an accent")
            continue
        glyph = on_accent.get(name, on_accent["default"]) if isinstance(on_accent, dict) else on_accent
        c = contrast(parse_color(glyph)[:3], parse_color(val)[:3])
        NOTES.append(f"accent {name:8s} glyph {glyph} contrast {c:.2f}:1")
        if c < icon_min:
            fail(f"accent {name}: on-accent glyph {glyph} contrast {c:.2f}:1 < {icon_min}")

    return report()


def report() -> int:
    for n in NOTES:
        print("  ", n)
    if FAILS:
        print(f"\nFAILED ({len(FAILS)}):")
        for f in FAILS:
            print("  x", f)
        return 1
    print("\nOK: tokens valid")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1] if len(sys.argv) > 1 else "design/tokens/tokens.json"))
