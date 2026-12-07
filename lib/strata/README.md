# lumen-strata — Strata v0 filesystem core

**Status:** partial (v0: no encryption, compression or multi-device; synchronous commits)

A copy-on-write filesystem with BLAKE3-checksummed block pointers, ping-pong superblocks, radix-tree inodes and data, inline small files, named snapshots (create, read via `/.snap/<name>`, rollback, delete), a mark-and-sweep allocator rebuilt at mount, and `fsck`. `no_std + alloc`. The same code runs in the OS file server, on the host for tests, and in `xtask` to build disk images.

Tests (`cargo test -p lumen-strata`):
- unit tests, plus model-equivalence against an independent reference model
- corruption detection, and fallback from a torn superblock
- the **crash torture** suite: power cut after a random write, with each unflushed write kept, lost or turned to garbage. It runs 2,000 scenarios by default; `STRATA_TORTURE=20000` runs the soak, which passes.
