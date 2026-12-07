//! IPC and spawn microbenchmarks (see README).
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use lumen_rt::{Channel, Startup, println};

lumen_rt::entry!(main);

fn rdtsc() -> u64 {
    // SAFETY: RDTSC is permitted in user mode (CR4.TSD is clear) and only reads a counter.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn main(mut s: Startup) -> i64 {
    match s.arg {
        1 => {
            let c = Channel(s.take(0));
            while let Ok(m) = c.recv() {
                if c.send(&m.data, Vec::new()).is_err() {
                    break;
                }
            }
            0
        }
        2 => 0,
        _ => {
            let c = Channel(s.take(0));
            const N: usize = 20_000;
            let msg = [0x5Au8; 32];
            for _ in 0..200 {
                let _ = c.call(&msg, Vec::new()); // warm-up
            }
            let (ms0, t0) = (lumen_rt::clock_ms(), rdtsc());
            let mut cyc = Vec::with_capacity(N);
            for _ in 0..N {
                let a = rdtsc();
                if c.call(&msg, Vec::new()).is_err() {
                    println!("bench: echo server gone");
                    return 1;
                }
                cyc.push(rdtsc() - a);
            }
            let (ms1, t1) = (lumen_rt::clock_ms(), rdtsc());
            let per_ms = (t1 - t0) as f64 / ((ms1 - ms0).max(1)) as f64;
            let ns = |c: u64| (c as f64 / per_ms * 1_000_000.0) as u64;
            cyc.sort_unstable();
            let mean = cyc.iter().sum::<u64>() / N as u64;
            println!(
                "bench: ipc call/reply n={} p50={} ns p99={} ns mean={} ns ({} ms total, TSC {:.0} MHz)",
                N,
                ns(cyc[N / 2]),
                ns(cyc[N * 99 / 100]),
                ns(mean),
                ms1 - ms0,
                per_ms / 1000.0
            );
            0
        }
    }
}
