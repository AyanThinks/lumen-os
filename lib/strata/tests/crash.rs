//! Crash-consistency torture suite.
//!
//! For each scenario: run a random operation sequence once to count device writes, then replay
//! it with the power failing after a random write. Every unflushed write independently survives,
//! is lost, or lands as garbage. After remounting, the visible state (live tree and all snapshots)
//! must equal the reference model either before or after the in-flight operation, and fsck must
//! be clean. Scenarios: `STRATA_TORTURE` env var (default 2000).

mod common;

use common::*;
use lumen_strata::Fs;

const OPS: usize = 30;

fn scenario(seed: u64) -> (bool, u64) {
    let ops: Vec<Op> = {
        let mut r = Rng(seed);
        (0..OPS).map(|_| random_op(&mut r)).collect()
    };
    // Pass 1: count writes (and make the base image).
    let mut dev = SimDev::new(6144);
    dev.budget = None;
    let mut fs = Fs::format(dev).unwrap();
    let base_writes = fs.device().writes;
    for op in &ops {
        let _ = run_op(&mut fs, op).and_then(|_| fs.commit());
    }
    let total = fs.device().writes - base_writes;

    // Pass 2: replay with a power cut after a random number of writes.
    let mut rng = Rng(seed ^ 0xD1B5_4A32_D192_ED03);
    let cut = rng.below(total + 1);
    let mut fs = Fs::format(SimDev::new(6144)).unwrap();
    fs.device().budget = Some(cut);
    let mut model = Model::default();
    let mut inflight: Option<Model> = None;
    for op in &ops {
        let mut after = model.clone();
        let ok = after.apply(op);
        let r = run_op(&mut fs, op).and_then(|_| fs.commit());
        if fs.device().dead {
            inflight = if ok { Some(after) } else { None };
            break;
        }
        assert_eq!(r.is_ok(), ok, "seed {seed}: {op:?} -> {r:?}");
        if ok {
            model = after;
        }
    }
    let crashed = fs.device().dead;
    let dev = fs.into_device().power_cut(&mut rng);
    let mut fs = Fs::mount(dev).unwrap_or_else(|e| panic!("seed {seed}: mount after crash failed: {e:?}"));
    let report = fs.fsck().unwrap();
    assert!(report.errors.is_empty(), "seed {seed}: fsck {:?}", report.errors);
    let state = dump(&mut fs);
    let matches = state == model || inflight.as_ref() == Some(&state);
    assert!(matches, "seed {seed}: state after crash matches neither committed nor in-flight model");
    // The filesystem must stay fully usable after recovery.
    fs.write_file("/after-crash", b"ok").unwrap();
    fs.commit().unwrap();
    let mut fs = Fs::mount(fs.into_device()).unwrap();
    assert_eq!(fs.read_file("/after-crash").unwrap(), b"ok");
    (crashed, cut)
}

#[test]
fn crash_torture() {
    let n: u64 = std::env::var("STRATA_TORTURE").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    let mut crashed = 0;
    for s in 0..n {
        let (c, _) = scenario(0x5EED_0000 + s * 7919);
        crashed += c as u64;
    }
    println!("crash torture: {n} scenarios, {crashed} with a mid-operation power cut, all consistent");
    assert!(crashed * 10 >= n * 8, "too few scenarios actually crashed ({crashed}/{n})");
}
