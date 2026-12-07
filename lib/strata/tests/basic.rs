mod common;

use common::*;
use lumen_strata::{Error, Fs, Kind, MemDevice};

fn fresh() -> Fs<MemDevice> {
    Fs::format(MemDevice::new(4096)).unwrap()
}

fn remount(fs: Fs<MemDevice>) -> Fs<MemDevice> {
    Fs::mount(fs.into_device()).unwrap()
}

#[test]
fn files_dirs_and_persistence() {
    let mut fs = fresh();
    fs.mkdir("/etc").unwrap();
    fs.write_file("/etc/motd", b"welcome to lumen").unwrap();
    fs.create("/empty").unwrap();
    assert_eq!(fs.mkdir("/etc"), Err(Error::Exists));
    assert_eq!(fs.write_file("/nope/x", b""), Err(Error::NotFound));
    fs.commit().unwrap();
    let mut fs = remount(fs);
    assert_eq!(fs.read_file("/etc/motd").unwrap(), b"welcome to lumen");
    assert_eq!(fs.stat("/empty").unwrap().size, 0);
    let names: Vec<_> = fs.read_dir("/").unwrap().into_iter().map(|e| (e.name, e.kind)).collect();
    assert_eq!(names, vec![("etc".into(), Kind::Dir), ("empty".into(), Kind::File)]);
    assert!(fs.fsck().unwrap().errors.is_empty());
}

#[test]
fn inline_to_tree_large_files_and_truncate() {
    let mut fs = fresh();
    let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect(); // 171 blocks: depth 2
    fs.write_file("/big", &big).unwrap();
    fs.write("/big", 1_000_000, b"tail").unwrap(); // sparse extension
    fs.commit().unwrap();
    let mut fs = remount(fs);
    let got = fs.read_file("/big").unwrap();
    assert_eq!(got.len(), 1_000_004);
    assert_eq!(&got[..700_000], &big[..]);
    assert!(got[700_000..1_000_000].iter().all(|&b| b == 0));
    fs.truncate("/big", 5000).unwrap();
    fs.truncate("/big", 9000).unwrap(); // extended region must read as zeros
    let got = fs.read_file("/big").unwrap();
    assert_eq!(&got[..5000], &big[..5000]);
    assert!(got[5000..].iter().all(|&b| b == 0));
    fs.truncate("/big", 10).unwrap(); // back to inline
    fs.commit().unwrap();
    let report = fs.fsck().unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    // Space from the big file must be reclaimed after two commits (one-generation reserve).
    fs.write_file("/x", b"1").unwrap();
    fs.commit().unwrap();
    fs.write_file("/x", b"2").unwrap();
    fs.commit().unwrap();
    assert!(fs.statfs().free_blocks > 4096 - 40, "free {}", fs.statfs().free_blocks);
}

#[test]
fn rename_and_remove_rules() {
    let mut fs = fresh();
    fs.mkdir("/a").unwrap();
    fs.mkdir("/a/b").unwrap();
    fs.write_file("/a/b/f", b"x").unwrap();
    assert_eq!(fs.rename("/a", "/a/b/c"), Err(Error::InvalidPath));
    assert_eq!(fs.remove("/a"), Err(Error::NotEmpty));
    fs.rename("/a/b", "/b").unwrap();
    assert_eq!(fs.read_file("/b/f").unwrap(), b"x");
    fs.write_file("/g", b"g").unwrap();
    fs.rename("/g", "/b/f").unwrap(); // replace file
    assert_eq!(fs.read_file("/b/f").unwrap(), b"g");
    assert_eq!(fs.rename("/b", "/a"), Ok(())); // onto empty dir
    assert_eq!(fs.write_file("/.snap", b""), Err(Error::ReadOnly));
    assert!(fs.fsck().unwrap().errors.is_empty());
}

#[test]
fn snapshots_read_rollback_delete() {
    let mut fs = fresh();
    fs.write_file("/notes", b"v1").unwrap();
    fs.snapshot_create("before").unwrap();
    fs.write_file("/notes", b"v2").unwrap();
    fs.write_file("/new", b"n").unwrap();
    fs.commit().unwrap();
    assert_eq!(fs.read_file("/.snap/before/notes").unwrap(), b"v1");
    assert_eq!(fs.read_file("/.snap/before/new"), Err(Error::NotFound));
    assert_eq!(fs.write_file("/.snap/before/notes", b"x"), Err(Error::ReadOnly));
    let mut fs = remount(fs);
    assert_eq!(fs.snapshots().len(), 1);
    fs.snapshot_rollback("before").unwrap();
    assert_eq!(fs.read_file("/notes").unwrap(), b"v1");
    assert_eq!(fs.read_file("/new"), Err(Error::NotFound));
    fs.snapshot_delete("before").unwrap();
    assert!(fs.snapshots().is_empty());
    let r = fs.fsck().unwrap();
    assert!(r.errors.is_empty(), "{:?}", r.errors);
}

#[test]
fn snapshot_keeps_old_data_alive_and_delete_reclaims() {
    let mut fs = fresh();
    let data = vec![7u8; 400_000];
    fs.write_file("/f", &data).unwrap();
    fs.snapshot_create("s").unwrap();
    fs.remove("/f").unwrap();
    for i in 0..3 {
        fs.write_file("/t", &[i]).unwrap();
        fs.commit().unwrap();
    }
    let free_with_snap = fs.statfs().free_blocks;
    assert_eq!(fs.read_file("/.snap/s/f").unwrap(), data);
    fs.snapshot_delete("s").unwrap();
    for i in 0..3 {
        fs.write_file("/t", &[i]).unwrap();
        fs.commit().unwrap();
    }
    assert!(fs.statfs().free_blocks >= free_with_snap + 98, "{} vs {}", fs.statfs().free_blocks, free_with_snap);
}

#[test]
fn detects_corruption() {
    let mut fs = fresh();
    fs.write_file("/f", &vec![1u8; 20_000]).unwrap();
    fs.commit().unwrap();
    let mut dev = fs.into_device();
    // Flip a byte in every non-superblock block: any read must report corruption, never bad data.
    for b in dev.blocks.iter_mut().skip(2) {
        if b.iter().any(|&x| x != 0) {
            b[100] ^= 0xFF;
        }
    }
    match Fs::mount(dev) {
        Err(Error::Corrupt(_)) => {}
        Ok(mut fs) => assert!(matches!(fs.read_file("/f"), Err(Error::Corrupt(_)))),
        Err(e) => panic!("unexpected {e:?}"),
    }
}

#[test]
fn torn_superblock_falls_back() {
    let mut fs = fresh();
    fs.write_file("/f", b"old").unwrap();
    fs.commit().unwrap();
    fs.write_file("/f", b"new").unwrap();
    fs.commit().unwrap();
    let generation = fs.statfs().generation;
    let mut dev = fs.into_device();
    dev.blocks[(generation % 2) as usize][40] ^= 1; // newest superblock damaged
    let mut fs = Fs::mount(dev).unwrap();
    assert_eq!(fs.read_file("/f").unwrap(), b"old");
    assert!(fs.fsck().unwrap().errors.is_empty());
}

#[test]
fn model_equivalence_without_crashes() {
    for seed in 1..=60u64 {
        let mut rng = Rng(seed * 0x9E37_79B9);
        let mut fs = Fs::format(MemDevice::new(8192)).unwrap();
        let mut model = Model::default();
        for _ in 0..60 {
            let op = random_op(&mut rng);
            let expect = model.clone().apply(&op);
            let got = run_op(&mut fs, &op).and_then(|_| fs.commit());
            assert_eq!(got.is_ok(), expect, "seed {seed} op {op:?} -> {got:?}");
            if expect {
                model.apply(&op);
            }
        }
        assert_eq!(dump(&mut fs), model, "seed {seed}");
        let mut fs = Fs::mount(fs.into_device()).unwrap();
        assert_eq!(dump(&mut fs), model, "seed {seed} after remount");
        let r = fs.fsck().unwrap();
        assert!(r.errors.is_empty(), "seed {seed}: {:?}", r.errors);
    }
}
