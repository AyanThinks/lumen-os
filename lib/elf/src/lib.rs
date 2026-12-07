//! Minimal, bounds-checked ELF64 reader: just enough to load a static x86_64 executable.
//! Used by `lumen-boot` (kernel image) and the kernel (user programs).
#![no_std]

pub struct Image<'a> {
    data: &'a [u8],
    phoff: usize,
    phnum: usize,
    phentsize: usize,
    pub entry: u64,
    pub min_vaddr: u64,
    pub max_vaddr: u64,
}

pub struct Segment {
    pub offset: u64,
    pub vaddr: u64,
    pub filesz: u64,
    pub memsz: u64,
    /// Bit set of [`PF_X`], [`PF_W`], `PF_R` (4).
    pub flags: u32,
}

pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
const PT_LOAD: u32 = 1;

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

/// Parse and validate an ELF64 x86_64 `ET_EXEC`. Every segment is checked to lie
/// within the file, `filesz <= memsz`, no address overflow, image ≤ 256 MiB, and
/// the entry point inside the image.
pub fn parse(data: &[u8]) -> Result<Image<'_>, &'static str> {
    if data.get(0..4) != Some(b"\x7fELF".as_slice()) {
        return Err("not an ELF file");
    }
    if data.get(4) != Some(&2) || data.get(5) != Some(&1) {
        return Err("not ELF64 little-endian");
    }
    if u16_at(data, 16) != Some(2) {
        return Err("not an ET_EXEC executable");
    }
    if u16_at(data, 18) != Some(0x3E) {
        return Err("not x86_64");
    }
    let entry = u64_at(data, 24).ok_or("truncated header")?;
    let phoff = u64_at(data, 32).ok_or("truncated header")? as usize;
    let phentsize = u16_at(data, 54).ok_or("truncated header")? as usize;
    let phnum = u16_at(data, 56).ok_or("truncated header")? as usize;
    if phentsize < 56 {
        return Err("bad phentsize");
    }
    let mut img = Image { data, phoff, phnum, phentsize, entry, min_vaddr: 0, max_vaddr: 0 };
    let (mut lo, mut hi, mut any) = (u64::MAX, 0u64, false);
    for s in img.segments() {
        any = true;
        if s.filesz > s.memsz || s.offset.checked_add(s.filesz).is_none_or(|e| e > data.len() as u64) {
            return Err("segment out of file bounds");
        }
        lo = lo.min(s.vaddr);
        hi = hi.max(s.vaddr.checked_add(s.memsz).ok_or("segment overflow")?);
    }
    if !any {
        return Err("no PT_LOAD segments");
    }
    if hi - lo > 256 << 20 {
        return Err("image larger than 256 MiB");
    }
    if !(lo..hi).contains(&entry) {
        return Err("entry point outside image");
    }
    img.min_vaddr = lo;
    img.max_vaddr = hi;
    Ok(img)
}

impl Image<'_> {
    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        (0..self.phnum).filter_map(move |i| {
            let o = self.phoff.checked_add(i.checked_mul(self.phentsize)?)?;
            if u32_at(self.data, o)? != PT_LOAD {
                return None;
            }
            Some(Segment {
                flags: u32_at(self.data, o + 4)?,
                offset: u64_at(self.data, o + 8)?,
                vaddr: u64_at(self.data, o + 16)?,
                filesz: u64_at(self.data, o + 32)?,
                memsz: u64_at(self.data, o + 40)?,
            })
        })
    }

    /// File bytes of a segment (bounds were validated by [`parse`]).
    pub fn bytes(&self, s: &Segment) -> &[u8] {
        &self.data[s.offset as usize..(s.offset + s.filesz) as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(entry: u64, vaddr: u64, filesz: u64, memsz: u64, total: usize) -> [u8; 256] {
        let mut d = [0u8; 256];
        d[0..4].copy_from_slice(b"\x7fELF");
        d[4] = 2;
        d[5] = 1;
        d[16..18].copy_from_slice(&2u16.to_le_bytes());
        d[18..20].copy_from_slice(&0x3Eu16.to_le_bytes());
        d[24..32].copy_from_slice(&entry.to_le_bytes());
        d[32..40].copy_from_slice(&64u64.to_le_bytes());
        d[54..56].copy_from_slice(&56u16.to_le_bytes());
        d[56..58].copy_from_slice(&1u16.to_le_bytes());
        let p = 64;
        d[p..p + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        d[p + 4..p + 8].copy_from_slice(&5u32.to_le_bytes());
        d[p + 8..p + 16].copy_from_slice(&(total as u64 - filesz).to_le_bytes());
        d[p + 16..p + 24].copy_from_slice(&vaddr.to_le_bytes());
        d[p + 32..p + 40].copy_from_slice(&filesz.to_le_bytes());
        d[p + 40..p + 48].copy_from_slice(&memsz.to_le_bytes());
        d
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(b"nope").is_err());
        assert!(parse(&[0x7f, b'E', b'L', b'F', 1, 1]).is_err());
    }

    #[test]
    fn accepts_minimal_exec() {
        let d = header(0x400010, 0x400000, 16, 32, 256);
        let img = parse(&d).unwrap();
        assert_eq!((img.min_vaddr, img.max_vaddr), (0x400000, 0x400020));
        assert_eq!(img.segments().count(), 1);
    }

    #[test]
    fn rejects_out_of_bounds_and_bad_entry() {
        let mut d = header(0x400010, 0x400000, 16, 32, 256);
        d[64 + 32..64 + 40].copy_from_slice(&4096u64.to_le_bytes()); // filesz past EOF
        assert_eq!(parse(&d).err(), Some("segment out of file bounds"));
        let d = header(0x900000, 0x400000, 16, 32, 256);
        assert_eq!(parse(&d).err(), Some("entry point outside image"));
        let d = header(0x400010, 0x400000, 64, 32, 256);
        assert_eq!(parse(&d).err(), Some("segment out of file bounds"));
    }
}
