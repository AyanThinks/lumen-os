# xtask

**Status:** implemented (Phase 1 scope)

`cargo xtask build | run [--headless] | test | clean`. It builds user programs, then the kernel (which embeds them), then hashes the kernel and pins that digest into the loader, then stages an ESP tree in `target/lumen/esp`. It boots that tree in QEMU with OVMF (and KVM when `/dev/kvm` is usable) and runs the automated boot test, which covers serial assertions, preemption, timing, screenshot pixel checks against the design tokens, and the tamper refusal.
