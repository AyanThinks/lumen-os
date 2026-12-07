//! Rasterize Inter (SIL OFL, design/fonts/) at the token type scale into compact alpha atlases.
//!
//! Output format (little endian), per (weight, size) face:
//!   u8 weight, u8 size_px, i8 ascent, i8 descent, u8 line_height, u16 glyph count, then per glyph:
//!   u32 char, i8 xmin, i8 ymin, u8 width, u8 height, u8 advance (1/4 px), [width*height alpha bytes]
use std::io::Write;

const SIZES: [u8; 9] = [11, 12, 13, 14, 15, 17, 20, 26, 34];

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let out = std::env::var("OUT_DIR").unwrap();
    let mut data = Vec::new();
    let mut faces = 0u16;
    let chars: Vec<char> = (0x20u32..0x7F)
        .chain(0xA0..0x100)
        .chain([
            0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2026, 0x2190, 0x2191, 0x2192, 0x2193, 0x2212,
            0x00D7, 0x2318, 0x2325, 0x21E7, 0x2713, 0x2715, 0x2600, 0x263E,
        ])
        .filter_map(char::from_u32)
        .collect();
    for (weight, file) in [(0u8, "Inter-Regular.ttf"), (1u8, "Inter-SemiBold.ttf")] {
        let path = format!("{dir}/../../design/fonts/{file}");
        println!("cargo:rerun-if-changed={path}");
        let bytes = std::fs::read(&path).unwrap();
        let font = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap();
        for size in SIZES {
            let lm = font.horizontal_line_metrics(size as f32).unwrap();
            let mut glyphs = Vec::new();
            for &c in &chars {
                if font.lookup_glyph_index(c) == 0 && c != ' ' {
                    continue;
                }
                let (m, bmp) = font.rasterize(c, size as f32);
                if m.width > 255 || m.height > 255 {
                    continue;
                }
                glyphs.push((c, m, bmp));
            }
            faces += 1;
            data.push(weight);
            data.push(size);
            data.push(lm.ascent.round() as i8 as u8);
            data.push(lm.descent.round() as i8 as u8);
            data.push(lm.new_line_size.round() as u8);
            data.extend_from_slice(&(glyphs.len() as u16).to_le_bytes());
            for (c, m, bmp) in glyphs {
                data.extend_from_slice(&(c as u32).to_le_bytes());
                data.push(m.xmin as i8 as u8);
                data.push(m.ymin as i8 as u8);
                data.push(m.width as u8);
                data.push(m.height as u8);
                data.push((m.advance_width * 4.0).round().min(255.0) as u8);
                data.extend_from_slice(&bmp);
            }
        }
    }
    let mut f = std::fs::File::create(format!("{out}/atlas.bin")).unwrap();
    f.write_all(&faces.to_le_bytes()).unwrap();
    f.write_all(&data).unwrap();
}
