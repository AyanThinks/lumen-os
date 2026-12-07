//! Images are created by the independent `fatfs` crate, then read back with lumen-fat.

use std::io::{Cursor, Read, Seek, SeekFrom, Write};

use lumen_fat::{FatFs, FatType, PartKind, ReadAt, partitions};

struct Disk(Vec<u8>);
impl ReadAt for Disk {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<(), ()> {
        let s = self.0.get(off as usize..off as usize + buf.len()).ok_or(())?;
        buf.copy_from_slice(s);
        Ok(())
    }
}

fn big() -> Vec<u8> {
    (0..300_000u32).map(|i| (i * 31 % 253) as u8).collect()
}

fn make_volume(size: usize, ty: fatfs::FatType) -> Vec<u8> {
    let mut img = vec![0u8; size];
    {
        let mut c = Cursor::new(&mut img[..]);
        fatfs::format_volume(&mut c, fatfs::FormatVolumeOptions::new().fat_type(ty).volume_label(*b"LUMEN-TEST "))
            .unwrap();
        c.seek(SeekFrom::Start(0)).unwrap();
        let fs = fatfs::FileSystem::new(c, fatfs::FsOptions::new()).unwrap();
        let root = fs.root_dir();
        root.create_dir("EFI").unwrap();
        root.create_dir("EFI/BOOT").unwrap();
        root.create_file("EFI/BOOT/BOOTX64.EFI").unwrap().write_all(b"MZ-loader").unwrap();
        root.create_dir("lumen").unwrap();
        root.create_file("lumen/cmdline").unwrap().write_all(b"test").unwrap();
        root.create_file("lumen/A rather long file name.txt").unwrap().write_all(b"long names work").unwrap();
        root.create_file("lumen/kernel.elf").unwrap().write_all(&big()).unwrap();
        for i in 0..40 {
            root.create_file(&format!("lumen/f{i:02}")).unwrap().write_all(&[i as u8; 3]).unwrap();
        }
        let mut check = String::new();
        root.open_file("lumen/cmdline").unwrap().read_to_string(&mut check).unwrap();
        assert_eq!(check, "test");
    }
    img
}

fn with_mbr(vol: Vec<u8>) -> Vec<u8> {
    let start = 2048usize;
    let mut disk = vec![0u8; start * 512];
    disk[446 + 4] = 0x0C;
    disk[446 + 8..446 + 12].copy_from_slice(&(start as u32).to_le_bytes());
    disk[446 + 12..446 + 16].copy_from_slice(&((vol.len() / 512) as u32).to_le_bytes());
    disk[510] = 0x55;
    disk[511] = 0xAA;
    disk.extend_from_slice(&vol);
    disk
}

fn check(disk: Vec<u8>, expect: FatType) {
    let mut d = Disk(disk);
    let parts = partitions(&mut d).unwrap();
    assert_eq!(parts.len(), 1);
    assert!(matches!(parts[0].kind, PartKind::Fat));
    let mut fs = FatFs::open(d, parts[0].start_lba * 512).unwrap();
    assert_eq!(fs.fat_type, expect);
    assert_eq!(fs.read_file("/lumen/cmdline").unwrap(), b"test");
    assert_eq!(fs.read_file("/LUMEN/CMDLINE").unwrap(), b"test", "case-insensitive");
    assert_eq!(fs.read_file("/lumen/A rather long file name.txt").unwrap(), b"long names work");
    assert_eq!(fs.read_file("/lumen/kernel.elf").unwrap(), big());
    assert_eq!(fs.read_file("/EFI/BOOT/BOOTX64.EFI").unwrap(), b"MZ-loader");
    let names: Vec<String> = fs.read_dir("/lumen").unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names.len(), 43, "{names:?}");
    assert!(names.contains(&"f39".to_string()));
    assert_eq!(fs.stat("/EFI").unwrap(), (true, 0));
    assert_eq!(fs.read_file("/nope"), Err(lumen_fat::Error::NotFound));
    assert_eq!(fs.read_file("/EFI"), Err(lumen_fat::Error::IsDir));
}

#[test]
fn fat12_mbr() {
    check(with_mbr(make_volume(4 << 20, fatfs::FatType::Fat12)), FatType::Fat12);
}

#[test]
fn fat16_mbr() {
    check(with_mbr(make_volume(32 << 20, fatfs::FatType::Fat16)), FatType::Fat16);
}

#[test]
fn fat32_mbr() {
    check(with_mbr(make_volume(80 << 20, fatfs::FatType::Fat32)), FatType::Fat32);
}

#[test]
fn unpartitioned_volume() {
    check(make_volume(32 << 20, fatfs::FatType::Fat16), FatType::Fat16);
}

#[test]
fn garbage_is_rejected_not_panicking() {
    let mut d = Disk(vec![0xA5u8; 1 << 20]);
    assert!(partitions(&mut d).unwrap().is_empty());
    assert!(FatFs::open(Disk(vec![0u8; 4096]), 0).is_err());
}
