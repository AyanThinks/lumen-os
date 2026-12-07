//! PE32+ parser: headers, sections, imports, base relocations. Total on malformed input.
#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub va: u32,
    pub vsize: u32,
    pub raw_off: u32,
    pub raw_size: u32,
    pub exec: bool,
    pub write: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub dll: String,
    /// Name, or `#ordinal`.
    pub name: String,
    /// RVA of the IAT slot to patch.
    pub iat: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub image_base: u64,
    pub entry: u32,
    pub size_of_image: u32,
    pub console: bool,
    pub has_tls: bool,
    pub sections: Vec<Section>,
    pub imports: Vec<Import>,
    /// RVAs of 64-bit values to adjust when relocating (IMAGE_REL_BASED_DIR64).
    pub relocs: Vec<u32>,
}

pub type Result<T> = core::result::Result<T, &'static str>;

fn u16le(b: &[u8], o: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(b.get(o..o.checked_add(2).ok_or("offset")?).ok_or("truncated")?.try_into().unwrap()))
}
fn u32le(b: &[u8], o: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(o..o.checked_add(4).ok_or("offset")?).ok_or("truncated")?.try_into().unwrap()))
}
fn u64le(b: &[u8], o: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(b.get(o..o.checked_add(8).ok_or("offset")?).ok_or("truncated")?.try_into().unwrap()))
}

const MAX_SECTIONS: usize = 96;
const MAX_IMPORTS: usize = 4096;
const MAX_RELOCS: usize = 1 << 20;

impl Image {
    /// File offset of an RVA (inside a section's raw data).
    pub fn file_offset(&self, rva: u32) -> Option<usize> {
        self.sections.iter().find_map(|s| {
            let end = s.va as u64 + s.raw_size.min(s.vsize.max(s.raw_size)) as u64;
            ((rva as u64) >= s.va as u64 && (rva as u64) < end).then(|| (s.raw_off + (rva - s.va)) as usize)
        })
    }
}

fn cstr(img: &[u8], off: usize) -> Result<String> {
    let s = img.get(off..).ok_or("string")?;
    let n = s.iter().take(256).position(|&c| c == 0).ok_or("unterminated string")?;
    core::str::from_utf8(&s[..n]).map(String::from).map_err(|_| "non-UTF-8 name")
}

pub fn parse(img: &[u8]) -> Result<Image> {
    if img.get(..2) != Some(b"MZ") {
        return Err("no MZ header");
    }
    let pe = u32le(img, 0x3C)? as usize;
    if img.get(pe..pe.checked_add(4).ok_or("e_lfanew")?) != Some(b"PE\0\0") {
        return Err("no PE signature");
    }
    let coff = pe + 4;
    if u16le(img, coff)? != 0x8664 {
        return Err("not x86-64");
    }
    let nsec = u16le(img, coff + 2)? as usize;
    if nsec > MAX_SECTIONS {
        return Err("too many sections");
    }
    let opt_size = u16le(img, coff + 16)? as usize;
    let opt = coff + 20;
    if u16le(img, opt)? != 0x20B {
        return Err("not PE32+");
    }
    let console = u16le(img, opt + 68)? == 3;
    let entry = u32le(img, opt + 16)?;
    let image_base = u64le(img, opt + 24)?;
    let size_of_image = u32le(img, opt + 56)?;
    let ndirs = u32le(img, opt + 108)? as usize;
    let dir = |i: usize| -> Result<(u32, u32)> {
        if i >= ndirs {
            return Ok((0, 0));
        }
        Ok((u32le(img, opt + 112 + i * 8)?, u32le(img, opt + 116 + i * 8)?))
    };
    let mut sections = Vec::new();
    for k in 0..nsec {
        let o = opt.checked_add(opt_size).and_then(|x| x.checked_add(k * 40)).ok_or("section table")?;
        let ch = u32le(img, o + 36)?;
        let s = Section {
            vsize: u32le(img, o + 8)?,
            va: u32le(img, o + 12)?,
            raw_size: u32le(img, o + 16)?,
            raw_off: u32le(img, o + 20)?,
            exec: ch & 0x2000_0000 != 0,
            write: ch & 0x8000_0000 != 0,
        };
        if (s.raw_off as u64 + s.raw_size as u64) > img.len() as u64 {
            return Err("section data beyond end of file");
        }
        if s.va.checked_add(s.vsize.max(s.raw_size)).is_none_or(|e| e > size_of_image.max(1) + 0x1000) {
            return Err("section beyond SizeOfImage");
        }
        sections.push(s);
    }
    let mut image = Image {
        image_base,
        entry,
        size_of_image,
        console,
        has_tls: dir(9)?.0 != 0,
        sections,
        imports: Vec::new(),
        relocs: Vec::new(),
    };
    // Imports.
    let (imp, _) = dir(1)?;
    if imp != 0 {
        let mut d = imp;
        loop {
            let o = image.file_offset(d).ok_or("import directory outside sections")?;
            let (ilt, name_rva, iat) = (u32le(img, o)?, u32le(img, o + 12)?, u32le(img, o + 16)?);
            if name_rva == 0 {
                break;
            }
            let dll = cstr(img, image.file_offset(name_rva).ok_or("dll name")?)?;
            let lookup = if ilt != 0 { ilt } else { iat };
            let mut k = 0u32;
            loop {
                let to =
                    image.file_offset(lookup.checked_add(k * 8).ok_or("thunk")?).ok_or("thunk outside sections")?;
                let t = u64le(img, to)?;
                if t == 0 {
                    break;
                }
                let name = if t >> 63 != 0 {
                    alloc::format!("#{}", t & 0xFFFF)
                } else {
                    let no = image.file_offset((t as u32).checked_add(2).ok_or("name")?).ok_or("import name")?;
                    cstr(img, no)?
                };
                image.imports.push(Import { dll: dll.clone(), name, iat: iat.checked_add(k * 8).ok_or("iat")? });
                if image.imports.len() > MAX_IMPORTS {
                    return Err("too many imports");
                }
                k += 1;
            }
            d = d.checked_add(20).ok_or("imports")?;
        }
    }
    // Base relocations.
    let (rel, rel_size) = dir(5)?;
    let mut off = 0u32;
    while rel != 0 && off.checked_add(8).is_some_and(|e| e <= rel_size) {
        let o = image.file_offset(rel + off).ok_or("reloc block outside sections")?;
        let (page, block) = (u32le(img, o)?, u32le(img, o + 4)?);
        if block < 8 || block > rel_size - off {
            return Err("bad reloc block");
        }
        for k in 0..(block - 8) / 2 {
            let e = u16le(img, o + 8 + k as usize * 2)?;
            match e >> 12 {
                0 => {}
                10 => image.relocs.push(page.checked_add((e & 0xFFF) as u32).ok_or("reloc")?),
                _ => return Err("unsupported relocation type"),
            }
            if image.relocs.len() > MAX_RELOCS {
                return Err("too many relocations");
            }
        }
        off += block;
    }
    Ok(image)
}
