//! Read-only FAT12/16/32 with VFAT long file names, plus MBR and GPT partition discovery.
//!
//! Used by the Lumen file server to expose the EFI System Partition at `/boot`. All on-disk values
//! are bounds-checked: a malformed volume yields `Error::Corrupt`, never a panic.
#![no_std]
// Device traits report failure as `Err(())`: the filesystem decides what an I/O error means.
#![allow(clippy::result_unit_err)]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    Corrupt(&'static str),
    NotFound,
    NotDir,
    IsDir,
    NotFat,
}

pub type Result<T> = core::result::Result<T, Error>;

/// Byte-addressed read access to a disk.
pub trait ReadAt {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> core::result::Result<(), ()>;
}

fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// GPT EFI System Partition or MBR type 0xEF.
    Esp,
    /// MBR FAT types (0x01, 0x04, 0x06, 0x0B, 0x0C, 0x0E).
    Fat,
    /// GPT Microsoft basic data (often FAT).
    BasicData,
    /// GPT partition with the Lumen system GUID (Strata).
    LumenSystem,
    Other,
}

#[derive(Debug, Clone, Copy)]
pub struct Partition {
    pub start_lba: u64,
    pub sectors: u64,
    pub kind: PartKind,
}

pub const ESP_GUID: [u8; 16] = guid(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
pub const BASIC_DATA_GUID: [u8; 16] =
    guid(0xEBD0A0A2, 0xB9E5, 0x4433, [0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7]);
/// Lumen system partition type GUID (randomly generated for this project).
pub const LUMEN_SYSTEM_GUID: [u8; 16] =
    guid(0x4C554D45, 0x4E53, 0x5953, [0x8A, 0x1F, 0x3C, 0x5E, 0x7B, 0x90, 0x21, 0x64]);

/// Build the on-disk (mixed-endian) byte form of a GUID.
pub const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// Discover partitions (GPT preferred, else MBR). An unpartitioned FAT volume is reported as a
/// single partition at LBA 0.
pub fn partitions<D: ReadAt>(dev: &mut D) -> Result<Vec<Partition>> {
    let mut s0 = [0u8; 512];
    dev.read_at(0, &mut s0).map_err(|_| Error::Io)?;
    let mut s1 = [0u8; 512];
    dev.read_at(512, &mut s1).map_err(|_| Error::Io)?;
    if &s1[0..8] == b"EFI PART" {
        let entries_lba = le64(&s1, 72);
        let n = le32(&s1, 80).min(256) as u64;
        let esz = le32(&s1, 84) as u64;
        if !(128..=4096).contains(&esz) {
            return Err(Error::Corrupt("GPT entry size"));
        }
        let mut out = Vec::new();
        let mut e = vec![0u8; esz as usize];
        for i in 0..n {
            dev.read_at(entries_lba * 512 + i * esz, &mut e).map_err(|_| Error::Io)?;
            let ty: [u8; 16] = e[0..16].try_into().unwrap();
            if ty == [0; 16] {
                continue;
            }
            let (first, last) = (le64(&e, 32), le64(&e, 40));
            if last < first {
                return Err(Error::Corrupt("GPT entry range"));
            }
            let kind = match ty {
                ESP_GUID => PartKind::Esp,
                BASIC_DATA_GUID => PartKind::BasicData,
                LUMEN_SYSTEM_GUID => PartKind::LumenSystem,
                _ => PartKind::Other,
            };
            out.push(Partition { start_lba: first, sectors: last - first + 1, kind });
        }
        return Ok(out);
    }
    if s0[510] == 0x55 && s0[511] == 0xAA && !is_fat_boot_sector(&s0) {
        let mut out = Vec::new();
        for i in 0..4 {
            let e = &s0[446 + i * 16..446 + (i + 1) * 16];
            let (ty, start, len) = (e[4], le32(e, 8) as u64, le32(e, 12) as u64);
            if ty == 0 || len == 0 {
                continue;
            }
            let kind = match ty {
                0xEF => PartKind::Esp,
                0x01 | 0x04 | 0x06 | 0x0B | 0x0C | 0x0E => PartKind::Fat,
                _ => PartKind::Other,
            };
            out.push(Partition { start_lba: start, sectors: len, kind });
        }
        return Ok(out);
    }
    if is_fat_boot_sector(&s0) {
        return Ok(vec![Partition { start_lba: 0, sectors: 0, kind: PartKind::Fat }]);
    }
    Ok(Vec::new())
}

fn is_fat_boot_sector(s: &[u8]) -> bool {
    let bps = le16(s, 11);
    s[510] == 0x55 && s[511] == 0xAA && matches!(bps, 512 | 1024 | 2048 | 4096) && s[13].is_power_of_two() && s[16] >= 1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatType {
    Fat12,
    Fat16,
    Fat32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u32,
    first_cluster: u32,
}

pub struct FatFs<D> {
    dev: D,
    base: u64,
    pub fat_type: FatType,
    bytes_per_sector: u64,
    cluster_bytes: u64,
    fat_offset: u64,
    root_dir_offset: u64,
    root_dir_entries: u32,
    data_offset: u64,
    root_cluster: u32,
    clusters: u32,
    pub label: String,
}

impl<D: ReadAt> FatFs<D> {
    /// Open the FAT volume starting at byte offset `base`.
    pub fn open(mut dev: D, base: u64) -> Result<FatFs<D>> {
        let mut bs = [0u8; 512];
        dev.read_at(base, &mut bs).map_err(|_| Error::Io)?;
        if !is_fat_boot_sector(&bs) {
            return Err(Error::NotFat);
        }
        let bps = le16(&bs, 11) as u64;
        let spc = bs[13] as u64;
        let reserved = le16(&bs, 14) as u64;
        let nfats = bs[16] as u64;
        let root_entries = le16(&bs, 17) as u32;
        let total16 = le16(&bs, 19) as u64;
        let fat16_size = le16(&bs, 22) as u64;
        let total32 = le32(&bs, 32) as u64;
        let fat_size = if fat16_size != 0 { fat16_size } else { le32(&bs, 36) as u64 };
        let total = if total16 != 0 { total16 } else { total32 };
        if reserved == 0 || fat_size == 0 || total == 0 {
            return Err(Error::Corrupt("BPB"));
        }
        let root_dir_sectors = (root_entries as u64 * 32).div_ceil(bps);
        let data_start = reserved + nfats * fat_size + root_dir_sectors;
        if data_start >= total {
            return Err(Error::Corrupt("BPB geometry"));
        }
        let clusters = ((total - data_start) / spc) as u32;
        // Microsoft's rule: the cluster count alone decides the FAT type.
        let fat_type = if clusters < 4085 {
            FatType::Fat12
        } else if clusters < 65525 {
            FatType::Fat16
        } else {
            FatType::Fat32
        };
        let label_off = if fat_type == FatType::Fat32 { 71 } else { 43 };
        let label = String::from_utf8_lossy(&bs[label_off..label_off + 11]).trim_end().into();
        Ok(FatFs {
            dev,
            base,
            fat_type,
            bytes_per_sector: bps,
            cluster_bytes: bps * spc,
            fat_offset: base + reserved * bps,
            root_dir_offset: base + (reserved + nfats * fat_size) * bps,
            root_dir_entries: root_entries,
            data_offset: base + data_start * bps,
            root_cluster: if fat_type == FatType::Fat32 { le32(&bs, 44) } else { 0 },
            clusters,
            label,
        })
    }

    pub fn into_inner(self) -> D {
        self.dev
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    fn next_cluster(&mut self, c: u32) -> Result<Option<u32>> {
        let (off, eoc) = match self.fat_type {
            FatType::Fat12 => (c as u64 * 3 / 2, 0xFF8),
            FatType::Fat16 => (c as u64 * 2, 0xFFF8),
            FatType::Fat32 => (c as u64 * 4, 0x0FFF_FFF8),
        };
        let mut b = [0u8; 4];
        let n = if self.fat_type == FatType::Fat32 { 4 } else { 2 };
        self.dev.read_at(self.fat_offset + off, &mut b[..n]).map_err(|_| Error::Io)?;
        let v = match self.fat_type {
            FatType::Fat12 => {
                let w = u16::from_le_bytes([b[0], b[1]]) as u32;
                if c & 1 == 1 { w >> 4 } else { w & 0xFFF }
            }
            FatType::Fat16 => u16::from_le_bytes([b[0], b[1]]) as u32,
            FatType::Fat32 => u32::from_le_bytes(b) & 0x0FFF_FFFF,
        };
        if v >= eoc {
            return Ok(None);
        }
        if v < 2 || v >= self.clusters + 2 {
            return Err(Error::Corrupt("bad cluster chain"));
        }
        Ok(Some(v))
    }

    fn cluster_offset(&self, c: u32) -> u64 {
        self.data_offset + (c as u64 - 2) * self.cluster_bytes
    }

    /// Read a whole cluster chain (at most `limit` bytes).
    fn read_chain(&mut self, first: u32, limit: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        if first < 2 {
            return Ok(out);
        }
        let mut c = first;
        let mut hops = 0u32;
        loop {
            if c >= self.clusters + 2 {
                return Err(Error::Corrupt("cluster out of range"));
            }
            let take = (self.cluster_bytes).min(limit - out.len() as u64) as usize;
            let start = out.len();
            out.resize(start + take, 0);
            let off = self.cluster_offset(c);
            self.dev.read_at(off, &mut out[start..]).map_err(|_| Error::Io)?;
            if out.len() as u64 >= limit {
                break;
            }
            match self.next_cluster(c)? {
                Some(n) => c = n,
                None => break,
            }
            hops += 1;
            if hops > self.clusters {
                return Err(Error::Corrupt("cluster chain loop"));
            }
        }
        Ok(out)
    }

    fn dir_bytes(&mut self, dir: Option<&Entry>) -> Result<Vec<u8>> {
        match dir {
            None if self.fat_type != FatType::Fat32 => {
                let mut v = vec![0u8; self.root_dir_entries as usize * 32];
                self.dev.read_at(self.root_dir_offset, &mut v).map_err(|_| Error::Io)?;
                Ok(v)
            }
            None => self.read_chain(self.root_cluster, u64::MAX),
            Some(e) => self.read_chain(e.first_cluster, u64::MAX),
        }
    }

    fn parse_dir(raw: &[u8]) -> Vec<Entry> {
        let mut out = Vec::new();
        let mut lfn: Vec<u16> = Vec::new();
        for d in raw.chunks_exact(32) {
            if d[0] == 0 {
                break;
            }
            if d[0] == 0xE5 {
                lfn.clear();
                continue;
            }
            let attr = d[11];
            if attr == 0x0F {
                // VFAT long-name fragment, stored last-first; each holds 13 UTF-16 units.
                let seq = d[0] & 0x1F;
                if d[0] & 0x40 != 0 {
                    lfn.clear();
                    lfn.resize(seq as usize * 13, 0xFFFF);
                }
                let base = (seq as usize).saturating_sub(1) * 13;
                let units = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                for (k, &o) in units.iter().enumerate() {
                    if let Some(slot) = lfn.get_mut(base + k) {
                        *slot = le16(d, o);
                    }
                }
                continue;
            }
            if attr & 0x08 != 0 {
                lfn.clear(); // volume label
                continue;
            }
            let name = if !lfn.is_empty() {
                let units: Vec<u16> = lfn.iter().copied().take_while(|&u| u != 0 && u != 0xFFFF).collect();
                char::decode_utf16(units).map(|c| c.unwrap_or('?')).collect()
            } else {
                // 8.3 name, honouring the NT lowercase flags (byte 12: 0x08 base, 0x10 extension).
                let lower_base = d[12] & 0x08 != 0;
                let lower_ext = d[12] & 0x10 != 0;
                let mut n = String::new();
                for &c in d[0..8].iter().take_while(|&&c| c != b' ') {
                    n.push(if lower_base { c.to_ascii_lowercase() } else { c } as char);
                }
                let ext: String = d[8..11]
                    .iter()
                    .take_while(|&&c| c != b' ')
                    .map(|&c| if lower_ext { c.to_ascii_lowercase() } else { c } as char)
                    .collect();
                if !ext.is_empty() {
                    n.push('.');
                    n.push_str(&ext);
                }
                n
            };
            lfn.clear();
            if name == "." || name == ".." {
                continue;
            }
            let hi = le16(d, 20) as u32;
            let lo = le16(d, 26) as u32;
            out.push(Entry { name, is_dir: attr & 0x10 != 0, size: le32(d, 28), first_cluster: (hi << 16) | lo });
        }
        out
    }

    fn resolve(&mut self, path: &str) -> Result<Option<Entry>> {
        let mut cur: Option<Entry> = None;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if let Some(e) = &cur
                && !e.is_dir
            {
                return Err(Error::NotDir);
            }
            let raw = self.dir_bytes(cur.as_ref())?;
            let found = Self::parse_dir(&raw).into_iter().find(|e| e.name.eq_ignore_ascii_case(part));
            cur = Some(found.ok_or(Error::NotFound)?);
        }
        Ok(cur)
    }

    /// List a directory ("/" is the root).
    pub fn read_dir(&mut self, path: &str) -> Result<Vec<Entry>> {
        let e = self.resolve(path)?;
        if let Some(e) = &e
            && !e.is_dir
        {
            return Err(Error::NotDir);
        }
        let raw = self.dir_bytes(e.as_ref())?;
        Ok(Self::parse_dir(&raw))
    }

    /// Metadata for a path: `(is_dir, size)`.
    pub fn stat(&mut self, path: &str) -> Result<(bool, u32)> {
        Ok(match self.resolve(path)? {
            None => (true, 0),
            Some(e) => (e.is_dir, e.size),
        })
    }

    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let e = self.resolve(path)?.ok_or(Error::IsDir)?;
        if e.is_dir {
            return Err(Error::IsDir);
        }
        let v = self.read_chain(e.first_cluster, e.size as u64)?;
        if v.len() != e.size as usize {
            return Err(Error::Corrupt("file shorter than its size"));
        }
        Ok(v)
    }

    pub fn sector_size(&self) -> u64 {
        self.bytes_per_sector
    }
}
