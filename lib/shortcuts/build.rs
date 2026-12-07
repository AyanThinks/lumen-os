//! Compile config/shortcuts/{windows,macos}.toml (macos extends windows) into static tables.
use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Clone)]
struct B {
    keys: Vec<String>,
    scope: String,
    enabled: bool,
    locked: bool,
}

fn load(dir: &str, name: &str) -> BTreeMap<String, B> {
    let path = format!("{dir}/{name}.toml");
    println!("cargo:rerun-if-changed={path}");
    let v: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut out = match v.get("meta").and_then(|m| m.get("extends")).and_then(|e| e.as_str()) {
        Some(base) => load(dir, base),
        None => BTreeMap::new(),
    };
    for b in v.get("binding").and_then(|b| b.as_array()).cloned().unwrap_or_default() {
        let action = b["action"].as_str().unwrap().to_string();
        let keys: Vec<String> = b
            .get("keys")
            .and_then(|k| k.as_array())
            .map(|a| a.iter().map(|x| x.as_str().unwrap().to_string()).collect())
            .unwrap_or_default();
        let entry =
            out.entry(action).or_insert(B { keys: vec![], scope: "system".into(), enabled: true, locked: false });
        if entry.locked {
            continue; // R4: locked actions cannot be overridden (the Python checker reports this as an error)
        }
        entry.keys = keys;
        if let Some(s) = b.get("scope").and_then(|s| s.as_str()) {
            entry.scope = s.into();
        }
        if let Some(e) = b.get("enabled").and_then(|e| e.as_bool()) {
            entry.enabled = e;
        }
        if let Some(l) = b.get("locked").and_then(|e| e.as_bool()) {
            entry.locked = l;
        }
    }
    out
}

fn main() {
    let dir = format!("{}/../../config/shortcuts", std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let mut o = String::from("// @generated from config/shortcuts by build.rs\n");
    for preset in ["windows", "macos"] {
        let p = load(&dir, preset);
        writeln!(o, "pub static {}: &[Raw] = &[", preset.to_uppercase()).unwrap();
        for (action, b) in &p {
            for k in &b.keys {
                // Expand {1-9} templates.
                if let Some(pos) = k.find("{1-9}") {
                    for n in 1..=9 {
                        let chord = format!("{}{}{}", &k[..pos], n, &k[pos + 5..]);
                        let act = action.replace("{n}", &n.to_string());
                        writeln!(
                            o,
                            "    Raw {{ action: {act:?}, chord: {chord:?}, app: {}, enabled: {}, locked: {} }},",
                            b.scope == "app",
                            b.enabled,
                            b.locked
                        )
                        .unwrap();
                    }
                } else {
                    writeln!(
                        o,
                        "    Raw {{ action: {action:?}, chord: {k:?}, app: {}, enabled: {}, locked: {} }},",
                        b.scope == "app",
                        b.enabled,
                        b.locked
                    )
                    .unwrap();
                }
            }
        }
        writeln!(o, "];").unwrap();
    }
    std::fs::write(format!("{}/presets.rs", std::env::var("OUT_DIR").unwrap()), o).unwrap();
}
