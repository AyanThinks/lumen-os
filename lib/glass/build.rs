//! Generate `tokens.rs` from design/tokens/tokens.json, the single source of truth.
use std::fmt::Write as _;

use serde_json::Value;

fn rgba(s: &str) -> (u8, u8, u8, f64) {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let p = |i| u8::from_str_radix(&h[i..i + 2], 16).unwrap();
        return (p(0), p(2), p(4), 1.0);
    }
    let inner = s.strip_prefix("rgba(").and_then(|r| r.strip_suffix(')')).expect("rgba() or #hex");
    let v: Vec<&str> = inner.split(',').map(str::trim).collect();
    (v[0].parse().unwrap(), v[1].parse().unwrap(), v[2].parse().unwrap(), v[3].parse().unwrap())
}

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let path = format!("{dir}/../../design/tokens/tokens.json");
    println!("cargo:rerun-if-changed={path}");
    let t: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let f = |p: &str| t.pointer(p).and_then(Value::as_f64).unwrap_or_else(|| panic!("token {p}"));
    let s = |p: &str| t.pointer(p).and_then(Value::as_str).unwrap_or_else(|| panic!("token {p}")).to_string();
    let a256 = |x: f64| (x * 256.0).round() as i32;
    let col = |p: &str| {
        let (r, g, b, a) = rgba(&s(p));
        format!("Rgba {{ r: {r}, g: {g}, b: {b}, a: {} }}", a256(a))
    };
    let mut o = String::from("// @generated from design/tokens/tokens.json by lib/glass/build.rs — do not edit.\n");
    macro_rules! c { ($($t:tt)*) => { writeln!(o, $($t)*).unwrap() } }
    for k in ["xs", "sm", "md", "lg", "window", "xl", "panel"] {
        c!("pub const RADIUS_{}: f32 = {:?};", k.to_uppercase(), f(&format!("/radius/{k}")) as f32);
    }
    c!("pub const SMOOTHING: f32 = {:?};", f("/radius/smoothing") as f32);
    for k in ["light", "medium", "heavy"] {
        let p = format!("/glass/tiers/{k}");
        c!(
            "pub const TIER_{}: Tier = Tier {{ sigma_px: {}, downsample: {}, saturation_256: {}, noise_256: {} }};",
            k.to_uppercase(),
            f(&format!("{p}/blur_sigma_px")) as i32,
            f(&format!("{p}/downsample")) as i32,
            a256(f(&format!("{p}/saturation"))),
            a256(f(&format!("{p}/noise_alpha")))
        );
    }
    for m in ["light", "dark"] {
        let up = m.to_uppercase();
        let (r, g, b, _) = rgba(&s(&format!("/glass/tint/{m}/color")));
        c!(
            "pub const TINT_{up}: Rgba = Rgba {{ r: {r}, g: {g}, b: {b}, a: {} }};",
            a256(f(&format!("/glass/tint/{m}/alpha")))
        );
        c!("pub const TINT_RANGE_{up}: i32 = {};", a256(f(&format!("/glass/tint/{m}/adaptive_range"))));
        let g: Vec<String> = ["start", "mid", "end"]
            .iter()
            .map(|k| format!("{}", a256(rgba(&s(&format!("/border/gradient/{m}/{k}"))).3)))
            .collect();
        c!("pub const BORDER_{up}: [i32; 3] = [{}];", g.join(", "));
        c!("pub const INNER_STROKE_{up}: Rgba = {};", col(&format!("/border/inner_stroke/{m}")));
        c!("pub const INNER_GLOW_{up}: Rgba = {};", col(&format!("/glass/inner_glow/{m}")));
        c!("pub const SOLID_{up}: Rgba = {};", col(&format!("/glass/reduce_transparency/{m}/color")));
        for k in ["primary", "secondary", "tertiary"] {
            c!("pub const TEXT_{up}_{}: Rgba = {};", k.to_uppercase(), col(&format!("/color/text/{m}/{k}")));
        }
        for k in ["inactive", "hover", "pressed"] {
            c!("pub const TILE_{up}_{}: Rgba = {};", k.to_uppercase(), col(&format!("/glass/tile_fill/{m}/{k}")));
        }
        c!("pub const HAIRLINE_{up}: Rgba = {};", col(&format!("/color/hairline/{m}")));
    }
    c!("pub const BORDER_PX: f32 = {:?};", f("/border/width_px/default") as f32);
    c!("pub const BORDER_FOCUSED_PX: f32 = {:?};", f("/border/width_px/focused") as f32);
    c!("pub const FOCUSED_BOOST_256: i32 = {};", a256(f("/border/focused_boost")));
    c!("pub const SHADOW_DARK_MUL_256: i32 = {};", a256(f("/shadow/dark_multiplier")));
    let levels = t.pointer("/shadow/level").and_then(Value::as_object).unwrap();
    let mut lv = Vec::new();
    for l in 0..=4 {
        let layers = levels[&l.to_string()].as_array().unwrap();
        let ls: Vec<String> = layers
            .iter()
            .map(|x| {
                let v: Vec<f64> = x.as_array().unwrap().iter().map(|y| y.as_f64().unwrap()).collect();
                format!("[{:?}, {:?}, {:?}, {:?}]", v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32)
            })
            .collect();
        lv.push(format!("&[{}]", ls.join(", ")));
    }
    c!("pub const SHADOW_LEVELS: [&[[f32; 4]]; 5] = [{}];", lv.join(", "));
    let accents = ["blue", "purple", "pink", "red", "orange", "yellow", "green", "graphite"];
    let acc: Vec<String> = accents
        .iter()
        .map(|k| {
            let (r, g, b, _) = rgba(&s(&format!("/color/accent/{k}")));
            let glyph = t
                .pointer(&format!("/color/on_accent/{k}"))
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| s("/color/on_accent/default"));
            let (gr, gg, gb, _) = rgba(&glyph);
            format!("Accent {{ name: \"{k}\", color: Rgba {{ r: {r}, g: {g}, b: {b}, a: 256 }}, on: Rgba {{ r: {gr}, g: {gg}, b: {gb}, a: 256 }} }}")
        })
        .collect();
    c!("pub const ACCENTS: [Accent; {}] = [{}];", accents.len(), acc.join(", "));
    for (k, v) in t.pointer("/motion/spring").and_then(Value::as_object).unwrap() {
        c!(
            "pub const SPRING_{}: Spring = Spring {{ stiffness: {:?}, damping: {:?}, mass: {:?} }};",
            k.to_uppercase(),
            v["stiffness"].as_f64().unwrap() as f32,
            v["damping"].as_f64().unwrap() as f32,
            v["mass"].as_f64().unwrap() as f32
        );
    }
    for (k, v) in t.pointer("/type/scale").and_then(Value::as_object).unwrap() {
        c!("pub const TYPE_{}: (u32, u32, u32) = ({}, {}, {});", k.to_uppercase(), v["size"], v["line"], v["weight"]);
    }
    std::fs::write(format!("{}/tokens.rs", std::env::var("OUT_DIR").unwrap()), o).unwrap();
}
