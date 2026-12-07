//! Kernel entropy: a ChaCha20-based DRBG, seeded from RDRAND (when the CPU has it) and TSC jitter,
//! and stirred with fresh RDRAND/TSC input on every request. Serves the `RANDOM` syscall, the
//! Linux personality's `getrandom` and AT_RANDOM.

use crate::arch::cpu;
use crate::sync::IrqLock;

struct Drbg {
    key: [u32; 8],
    counter: u64,
}

static RNG: IrqLock<Drbg> = IrqLock::new(Drbg { key: [0; 8], counter: 0 });

fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// One ChaCha20 block (RFC 8439 layout, 64-bit counter, zero nonce).
pub fn chacha20_block(key: &[u32; 8], counter: u64) -> [u32; 16] {
    let mut s = [0u32; 16];
    s[..4].copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
    s[4..12].copy_from_slice(key);
    s[12] = counter as u32;
    s[13] = (counter >> 32) as u32;
    let init = s;
    for _ in 0..10 {
        qr(&mut s, 0, 4, 8, 12);
        qr(&mut s, 1, 5, 9, 13);
        qr(&mut s, 2, 6, 10, 14);
        qr(&mut s, 3, 7, 11, 15);
        qr(&mut s, 0, 5, 10, 15);
        qr(&mut s, 1, 6, 11, 12);
        qr(&mut s, 2, 7, 8, 13);
        qr(&mut s, 3, 4, 9, 14);
    }
    for (o, i) in s.iter_mut().zip(init) {
        *o = o.wrapping_add(i);
    }
    s
}

fn rdrand() -> Option<u64> {
    if !cpu::has_rdrand() {
        return None;
    }
    for _ in 0..10 {
        let v: u64;
        let ok: u8;
        // SAFETY: RDRAND is available (CPUID checked); it only writes the output register and CF.
        unsafe { core::arch::asm!("rdrand {}; setc {}", out(reg) v, out(reg_byte) ok, options(nomem, nostack)) };
        if ok != 0 {
            return Some(v);
        }
    }
    None
}

fn stir(d: &mut Drbg) {
    let mut fresh = [0u32; 8];
    for (k, w) in fresh.iter_mut().enumerate() {
        let t = cpu::rdtsc();
        let r = rdrand().unwrap_or(t.rotate_left(17) ^ (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        *w = (r ^ t ^ (r >> 32)) as u32;
    }
    for (k, w) in d.key.iter_mut().enumerate() {
        *w ^= fresh[k];
    }
    // Ratchet: the next key comes from the generator itself (backtracking resistance).
    let b = chacha20_block(&d.key, d.counter);
    d.counter = d.counter.wrapping_add(1);
    d.key.copy_from_slice(&b[..8]);
}

/// Seed at boot; returns whether RDRAND contributed.
pub fn init() -> bool {
    let mut d = RNG.lock();
    for _ in 0..4 {
        stir(&mut d);
    }
    cpu::has_rdrand()
}

pub fn fill(out: &mut [u8]) {
    let mut d = RNG.lock();
    stir(&mut d);
    for chunk in out.chunks_mut(32) {
        let b = chacha20_block(&d.key, d.counter);
        d.counter = d.counter.wrapping_add(1);
        for (k, o) in chunk.iter_mut().enumerate() {
            *o = (b[8 + k / 4] >> (8 * (k % 4))) as u8;
        }
    }
    stir(&mut d);
}
