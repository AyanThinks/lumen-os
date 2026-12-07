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

impl lumen_fat::WriteAt for Disk {
    fn write_at(&mut self, off: u64, buf: &[u8]) -> Result<(), ()> {
        let s = self.0.get_mut(off as usize..off as usize + buf.len()).ok_or(())?;
        s.copy_from_slice(buf);
        Ok(())
    }
}

/// The ESP builder's output is checked by the independent `fatfs` crate *and* by lumen-fat, and
/// in-place writes stay inside the file.
#[test]
fn esp_builder_and_in_place_writes() {
    use lumen_fat::{ImageFile, build_esp_image};
    let k = big();
    let files = [
        ImageFile { path: "EFI/BOOT/BOOTX64.EFI", data: b"MZ-loader", size: 9 },
        ImageFile { path: "lumen/boot.cfg", data: b"active=a\n", size: 512 },
        ImageFile { path: "lumen/slot-a/kernel.elf", data: &k, size: 400_000 },
        ImageFile { path: "lumen/slot-b/kernel.elf", data: b"", size: 400_000 },
        ImageFile { path: "lumen/slot-a/manifest.sig", data: &[7; 64], size: 64 },
    ];
    let img = build_esp_image(48 << 20, &files).unwrap();
    // Independent reader.
    {
        let part = &img[2048 * 512..];
        let fs = fatfs::FileSystem::new(Cursor::new(part.to_vec()), fatfs::FsOptions::new()).unwrap();
        assert_eq!(fs.fat_type(), fatfs::FatType::Fat32);
        let mut v = Vec::new();
        fs.root_dir().open_file("lumen/slot-a/kernel.elf").unwrap().read_to_end(&mut v).unwrap();
        assert_eq!(v.len(), 400_000);
        assert_eq!(&v[..k.len()], &k[..]);
        assert!(v[k.len()..].iter().all(|&b| b == 0));
        let mut cfg = String::new();
        fs.root_dir().open_file("lumen/boot.cfg").unwrap().read_to_string(&mut cfg).unwrap();
        assert!(cfg.starts_with("active=a\n"));
    }
    // lumen-fat: partition discovery, read, in-place write, read back.
    let mut d = Disk(img);
    let parts = partitions(&mut d).unwrap();
    assert_eq!(parts[0].start_lba, 2048);
    let mut fs = FatFs::open(d, 2048 * 512).unwrap();
    assert_eq!(fs.fat_type, FatType::Fat32);
    let names: Vec<String> = fs.read_dir("/lumen").unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["boot.cfg", "slot-a", "slot-b"]);
    let patch: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
    fs.write_in_place("/lumen/slot-b/kernel.elf", 1234, &patch).unwrap();
    let v = fs.read_file("/lumen/slot-b/kernel.elf").unwrap();
    assert_eq!(&v[1234..1234 + 5000], &patch[..]);
    assert!(v[..1234].iter().all(|&b| b == 0) && v[6234..].iter().all(|&b| b == 0));
    assert!(fs.write_in_place("/lumen/boot.cfg", 500, &[0; 13]).is_err(), "past the end is refused");
    fs.write_in_place("/lumen/boot.cfg", 0, b"active=b\n").unwrap();
    assert!(fs.read_file("/lumen/boot.cfg").unwrap().starts_with(b"active=b\n"));
    // Neighbouring file untouched.
    assert_eq!(&fs.read_file("/lumen/slot-a/kernel.elf").unwrap()[..k.len()], &k[..]);
}
