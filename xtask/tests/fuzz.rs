//! `cargo xtask fuzz` (runs this as a test so panics unwind): deterministic mutation fuzzing of every parser that untrusted input reaches.
//!
//! Stable Rust has no libFuzzer integration, so this is a structure-unaware mutation fuzzer
//! (bit flips, interesting values in integer fields, truncation, splices, insertions) with a
//! fixed-seed RNG (reproducible: a failing case prints its seed and iteration). A target fails
//! on a panic or on a single case taking longer than 2 s (a hang under the fuzzer's inputs).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

type Result<T = ()> = std::result::Result<T, String>;

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn out_dir() -> std::path::PathBuf {
    root().join("target/lumen")
}

const WIN: [&str; 6] = ["hello", "args", "heap", "files", "time", "missing"];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
}

const INTERESTING: [u32; 10] = [0, 1, 2, 0x7F, 0x80, 0xFF, 0xFFFF, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF];

/// Mutate `data` in place, restricted to `window` (where the parser's metadata lives).
fn mutate(r: &mut Rng, data: &mut Vec<u8>, window: usize) {
    for _ in 0..1 + r.below(4) {
        let w = window.min(data.len()).max(1); // recomputed: earlier steps may truncate
        match r.below(7) {
            0 | 1 => {
                let i = r.below(w);
                if let Some(b) = data.get_mut(i) {
                    *b ^= 1 << r.below(8);
                }
            }
            2 => {
                let i = r.below(w);
                if let Some(b) = data.get_mut(i) {
                    *b = INTERESTING[r.below(INTERESTING.len())] as u8;
                }
            }
            3 => {
                let i = r.below(w.saturating_sub(4));
                let v = INTERESTING[r.below(INTERESTING.len())].to_le_bytes();
                if i + 4 <= data.len() {
                    data[i..i + 4].copy_from_slice(&v);
                }
            }
            4 if data.len() > 8 => {
                let n = r.below(data.len());
                data.truncate(n.max(1));
            }
            5 if data.len() > 16 => {
                // Splice: copy one chunk over another.
                let (a, b) = (r.below(w), r.below(data.len()));
                let n = r.below(64).min(data.len() - a).min(data.len() - b);
                let chunk = data[b..b + n].to_vec();
                data[a..a + n].copy_from_slice(&chunk);
            }
            _ => {
                let i = r.below(data.len());
                let n = r.below(32);
                let ins: Vec<u8> = (0..n).map(|_| r.next() as u8).collect();
                data.splice(i..i, ins);
            }
        }
    }
}

type Runner = Box<dyn Fn(&[u8])>;

struct Target {
    name: &'static str,
    seeds: Vec<Vec<u8>>,
    window: usize,
    run: Runner,
}

fn targets() -> Result<Vec<Target>> {
    let mut t = Vec::new();
    // ELF: real user programs as seeds.
    let mut elf_seeds = Vec::new();
    for p in ["selftest", "calc"] {
        if let Ok(d) = std::fs::read(root().join("target/x86_64-unknown-none/release").join(p)) {
            elf_seeds.push(d);
        }
    }
    if elf_seeds.is_empty() {
        return Err("no ELF seeds: run `cargo xtask build` first".into());
    }
    t.push(Target {
        name: "elf (kernel/process loader)",
        seeds: elf_seeds,
        window: 4096,
        run: Box::new(|d| {
            if let Ok(img) = lumen_elf::parse(d) {
                for s in img.segments() {
                    let _ = img.bytes(&s).len();
                }
            }
        }),
    });
    // .lpk packages.
    let key = lumen_lpk::KeyPair::from_seed(lumen_lpk::Seed::new([9; 32]));
    let pk = key.pk;
    let pkg = lumen_lpk::build(
        &[("kind", "app"), ("name", "fz"), ("version", "1"), ("program", "bin/fz")],
        &[("bin/fz", &[0x7f, b'E', b'L', b'F', 1, 2, 3]), ("share/a.txt", b"hello")],
        &key,
    );
    t.push(Target {
        name: "lpk (packages and updates)",
        seeds: vec![pkg],
        window: 8192,
        run: Box::new(move |d| {
            let _ = lumen_lpk::open(d, &[pk]);
            let _ = lumen_lpk::tar_entries(d);
            if let Ok(s) = core::str::from_utf8(d) {
                let _ = lumen_lpk::Manifest::parse(s);
            }
        }),
    });
    // IPC decoders (every service treats peers as untrusted).
    let entries = lumen_proto::fs::encode_entries(&[
        lumen_proto::fs::Entry { name: "a".into(), is_dir: true, size: 0 },
        lumen_proto::fs::Entry { name: "bb.txt".into(), is_dir: false, size: 99 },
    ]);
    let key_ev =
        lumen_proto::input::encode_key(&lumen_proto::input::Key { code: 0x1E, pressed: true, ch: 97, mods: 1 });
    t.push(Target {
        name: "ipc decoders (fs, input, R)",
        seeds: vec![entries, key_ev],
        window: 256,
        run: Box::new(|d| {
            let _ = lumen_proto::fs::decode_entries(d);
            let _ = lumen_proto::input::decode(d);
            let _ = lumen_proto::fs::result(d);
            let mut r = lumen_proto::R::new(d);
            while r.u8().is_some() {
                let _ = (r.string(), r.u64(), r.bytes(), r.u32(), r.u16());
            }
        }),
    });
    // PE32+ (winrun), seeds from the compat corpus when it has been built.
    let mut pe_seeds = Vec::new();
    for p in WIN {
        if let Ok(d) = std::fs::read(out_dir().join(format!("compat/{p}.exe"))) {
            pe_seeds.push(d);
        }
    }
    if pe_seeds.is_empty() {
        return Err("no PE seeds: run `cargo xtask fuzz` (it builds the compat corpus first)".into());
    }
    t.push(Target {
        name: "pe (Windows loader)",
        seeds: pe_seeds,
        window: 4096,
        run: Box::new(|d| {
            if let Ok(img) = lumen_pe::parse(d) {
                for s in &img.sections {
                    let _ = img.file_offset(s.va);
                }
            }
        }),
    });
    // FAT32 ESP: mutate the metadata region (MBR, boot sector, FATs, directories).
    let loader = vec![0x4Du8; 3000];
    let files = [
        lumen_fat::ImageFile { path: "EFI/BOOT/BOOTX64.EFI", data: &loader, size: 3000 },
        lumen_fat::ImageFile { path: "lumen/boot.cfg", data: b"active=a\n", size: 512 },
        lumen_fat::ImageFile { path: "lumen/slot-a/kernel.elf", data: &[1; 9000], size: 20_000 },
    ];
    let fat_img = lumen_fat::build_esp_image(36 << 20, &files)?;
    let meta = 2048 * 512 + (32 + 2 * 600) * 512 + 64 * 1024;
    let fat_base: Vec<u8> = fat_img[..meta.min(fat_img.len())].to_vec();
    let fat_tail_len = fat_img.len();
    t.push(Target {
        name: "fat (/boot volume, A/B slots)",
        seeds: vec![fat_base],
        window: meta,
        run: Box::new(move |d| {
            struct Disk<'a>(&'a [u8], usize);
            impl lumen_fat::ReadAt for Disk<'_> {
                fn read_at(&mut self, off: u64, buf: &mut [u8]) -> core::result::Result<(), ()> {
                    let off = off as usize;
                    if off.checked_add(buf.len()).is_none_or(|e| e > self.1) {
                        return Err(());
                    }
                    for (k, b) in buf.iter_mut().enumerate() {
                        *b = *self.0.get(off + k).unwrap_or(&0);
                    }
                    Ok(())
                }
            }
            let mut disk = Disk(d, fat_tail_len);
            for p in lumen_fat::partitions(&mut disk).unwrap_or_default().into_iter().take(4) {
                if let Ok(mut fs) = lumen_fat::FatFs::open(Disk(d, fat_tail_len), p.start_lba * 512) {
                    for dir in ["/", "/lumen", "/lumen/slot-a", "/EFI/BOOT"] {
                        let _ = fs.read_dir(dir);
                    }
                    let _ = fs.read_file("/lumen/boot.cfg");
                    let _ = fs.stat("/lumen/slot-a/kernel.elf");
                }
            }
        }),
    });
    // Strata: mount + read + fsck of a corrupted image.
    let strata_img = {
        use lumen_strata::{Fs, MemDevice};
        let mut fs = Fs::format(MemDevice::new(256)).map_err(|e| format!("{e:?}"))?;
        fs.mkdir("/etc").map_err(|e| format!("{e:?}"))?;
        fs.write_file("/etc/motd", b"hello").map_err(|e| format!("{e:?}"))?;
        fs.write_file("/big", &[7u8; 20_000]).map_err(|e| format!("{e:?}"))?;
        fs.commit().map_err(|e| format!("{e:?}"))?;
        fs.into_device().blocks.iter().flat_map(|b| b.iter().copied()).collect::<Vec<u8>>()
    };
    t.push(Target {
        name: "strata (root filesystem)",
        seeds: vec![strata_img],
        window: 64 * 4096,
        run: Box::new(|d| {
            use lumen_strata::{Fs, MemDevice};
            let mut dev = MemDevice::new(256);
            for (i, b) in dev.blocks.iter_mut().enumerate() {
                let s = d.get(i * 4096..((i + 1) * 4096).min(d.len())).unwrap_or(&[]);
                b[..s.len()].copy_from_slice(s);
            }
            if let Ok(mut fs) = Fs::mount(dev) {
                let _ = fs.read_dir("/");
                let _ = fs.read_dir("/etc");
                let _ = fs.read_file("/etc/motd");
                let _ = fs.read_file("/big");
                let _ = fs.fsck();
            }
        }),
    });
    Ok(t)
}

#[test]
fn fuzz_all_parsers() {
    let n = std::env::var("FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(2_000);
    if let Err(e) = run(n) {
        eprintln!("fuzz: {e}");
        panic!("{e}");
    }
}

fn run(iterations: usize) -> Result {
    let targets = targets()?;
    std::panic::set_hook(Box::new(|_| {})); // reported below, with the reproducer
    let mut failed = Vec::new();
    let mut report = String::from("Lumen fuzzing (structure-unaware mutation, fixed seeds)\n\n");
    for t in targets {
        let start = Instant::now();
        let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ t.name.len() as u64);
        let mut slowest = Duration::ZERO;
        let mut bad = None;
        for i in 0..iterations {
            let mut d = t.seeds[i % t.seeds.len()].clone();
            mutate(&mut r, &mut d, t.window);
            let t0 = Instant::now();
            let ok = catch_unwind(AssertUnwindSafe(|| (t.run)(&d))).is_ok();
            let dt = t0.elapsed();
            slowest = slowest.max(dt);
            if !ok || dt > Duration::from_secs(2) {
                let path =
                    out_dir().join(format!("fuzz-crash-{}.bin", t.name.split_whitespace().next().unwrap_or("x")));
                let _ = std::fs::write(&path, &d);
                bad = Some(format!(
                    "{} at case {i} ({}); input saved to {}",
                    if ok { "hang" } else { "panic" },
                    dt.as_millis(),
                    path.display()
                ));
                break;
            }
        }
        let line = match &bad {
            None => format!(
                "PASS {:<34} {iterations} cases in {:.1} s (slowest case {} ms)\n",
                t.name,
                start.elapsed().as_secs_f64(),
                slowest.as_millis()
            ),
            Some(e) => format!("FAIL {:<34} {e}\n", t.name),
        };
        eprint!("xtask: fuzz {line}");
        report += &line;
        if let Some(e) = bad {
            failed.push(format!("{}: {e}", t.name));
        }
    }
    let _ = std::panic::take_hook();
    std::fs::write(out_dir().join("fuzz-report.txt"), &report).map_err(|e| e.to_string())?;
    println!("\n{report}");
    if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
}
