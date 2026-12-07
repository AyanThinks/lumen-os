# Phase 6: hardening, performance, distribution

## Goal
Make the system measurably robust and shippable:
- parsers that untrusted input reaches are fuzzed in CI
- performance numbers are measured on every run, and gated where the measurement is meaningful
- the build produces one reproducible, bootable disk image

## Scope decisions (made up front)

| Decision | Why |
|---|---|
| **Fuzzing runs on stable Rust** with a built-in mutation fuzzer (`cargo xtask fuzz`). It mutates seed inputs (bit flips, byte splices, truncation and length-field edits) with a deterministic RNG and runs every parser on them. A panic, hang or out-of-bounds access fails CI. The targets are the ELF loader, FAT, Strata (mount + fsck of corrupted images), `.lpk` packages, the IPC decoders, and the PE parser (moved out of `winrun` into `lib/pe` so it can be fuzzed). | `cargo-fuzz` needs nightly, and the project pins stable (ADR-014). Coverage-guided fuzzing (libFuzzer/AFL) is a later addition. Mutation fuzzing of every untrusted-input parser is the baseline. |
| **Benchmarks: `cargo xtask bench`** boots a `bench` program in QEMU that measures IPC call/reply round trips (p50/p99 over 20 000 calls), process spawn time and boot-to-shell time. It also runs the existing Prism frame benchmarks. **The gates apply only under KVM.** Under TCG (this build host) the numbers are recorded, not gated: emulation is 10–50× slower, and a gate there would measure the emulator. | docs/06 sets IPC p50 < 1 µs and p99 < 5 µs as a hardware target. The honest thing is to measure everywhere and gate where the hardware is real. |
| **Distribution = one reproducible raw disk image** (`cargo xtask dist`). It has an MBR with an ESP (FAT32: loader plus signed A/B slots) and a Strata system partition. You write it to a USB stick or attach it to a VM, and it boots. fsd learns to find Strata inside a partition. **Reproducibility** is verified by assembling the image twice and comparing SHA-256 values. | An ISO 9660 / El Torito hybrid and an interactive installer (partitioning a target disk from the running system) are **deferred**. The raw image is what a VM or `dd` needs, and both the image and the A/B update path are tested. |
| **Kernel entropy:** a `RANDOM` syscall backed by RDRAND (when present) mixed with TSC jitter through a ChaCha20 DRBG. `getrandom` in the Linux personality and AT_RANDOM use it. | Replaces the Phase 5 xorshift placeholder. |
| **aarch64 bring-up: not started.** | Out of reach in this phase. It is stated, not hidden. |

## File plan
```
lib/pe/                PE32+ parser (shared by winrun and the fuzzer)
xtask/src/fuzz.rs      mutation fuzzer + targets            xtask/src/bench.rs   QEMU benchmarks
user/bench/            in-OS benchmark program (IPC echo, spawn)
kernel                 RANDOM syscall (RDRAND + ChaCha20 DRBG)
services/fsd           Strata inside an MBR partition
xtask/src/dist.rs      reproducible disk image + double-build check, boot test of the image
```

## Acceptance tests
1. `cargo xtask fuzz`: 6 targets with at least 20 000 cases each, and zero panics, hangs or crashes.
2. `cargo xtask bench`: prints IPC p50/p99, spawn time and boot time. Under KVM: IPC p50 < 5 µs and p99 < 25 µs (the CI gate; docs/06's 1/5 µs remains the tuning goal). The Prism gate stays: cursor frame ≤ 2 ms at 1440p.
3. `cargo xtask dist`: assembling the image twice from one build gives byte-identical images (revised: compiler-level reproducibility across clean builds is listed under "Not done"). The image boots in QEMU to the desktop and shell, and `update status` works from it.
4. Every Phase 1–5 test still passes.

## Results

| Plan item | Outcome |
|---|---|
| 1. Fuzzing | ✅ `cargo xtask fuzz 20000`: **6 targets × 20 000 cases, 0 panics, 0 hangs**. Slowest single case: 9 ms (Strata mount + fsck). Targets: ELF (seeded with real user programs), `.lpk`, the IPC decoders, PE32+ (seeded with the compat corpus), the FAT32 ESP (metadata region), and Strata (mount, read, fsck of corrupted images). The first run found a bug in the fuzzer's own mutator, a stale window length after truncation. It found none in the targets, which already had bounds-checked parsers and garbage-input tests. |
| 2. Benchmarks | ✅ Measured (TCG; gates apply only under KVM, see the table below). **The benchmark found a scheduler problem:** IPC call/reply p50 was **4.99 ms**, exactly the 5 ms time slice. A woken receiver waited behind every runnable thread (Prism renders on the CPU). The fix is **direct handoff**: when a thread blocks, the thread it just woke runs next, bounded to one slice per chain so a ping-ponging pair cannot starve others. Result: p50 went to **0.136 ms (37×)** and the mean from 5.16 to 0.31 ms. p99 stays about 10 ms, which is when the chain budget ends and round-robin gives other threads their slices. |
| 3. Distribution image | ✅ `cargo xtask dist` builds `lumen-0.6.0-x86_64.img`: MBR, a FAT32 ESP with signed A/B slots, and a Strata partition (fsd now finds Strata inside a partition). **Assembled twice: identical SHA-256.** It boots alone in QEMU, with both volumes mounted and `update status` reporting slot A. |
| Kernel entropy | ✅ A ChaCha20 DRBG seeded from RDRAND + TSC (the boot log says which), stirred on every request. It provides the `RANDOM` syscall and `lumen_rt::random`, and it backs the Linux `getrandom` and AT_RANDOM. |
| 4. Regressions | See the final regression run in the README. |

**Benchmark numbers (this host: QEMU TCG, no KVM)**

| Metric | Before | After |
|---|---|---|
| IPC call/reply p50 / p99 / mean | 4 987 / 10 060 / 5 163 µs | **135.5 / 10 150 / 310 µs** |
| spawn + exit (20 runs, incl. copying the ELF) | p50 6 ms | p50 6 ms |
| QEMU start → init "system up" | 4.3 s | 4.3–6.1 s (host load varies) |
| Prism (host CPU), 1440p cursor-move frame | 0.44 ms | gate ≤ 2 ms: PASS |

Under KVM the CI gates are IPC p50 < 5 µs, p99 < 25 µs and boot < 20 s. **They have not run yet**, because this host has no KVM. docs/06's 1 µs / 5 µs remains the tuning target.

**Not done (honest list)**
- **ISO 9660 / El Torito image and an interactive installer** (partitioning a target disk from the running system). The raw image covers VMs and `dd` to USB. These are deferred.
- **Reproducibility** is verified for image *assembly* (same build → identical image). Bit-for-bit reproducibility of the *compiler outputs* across clean builds on different machines is not yet verified.
- **Coverage-guided fuzzing** (libFuzzer/AFL) needs nightly or external tooling. The stable mutation fuzzer is the baseline.
- **aarch64 bring-up: not started.**
- Secure Boot db enrolment and production signing keys are not done (the development key is per build tree).
- KASLR, stack canaries for user programs, and per-app sandbox manifests enforced by init are not done.
