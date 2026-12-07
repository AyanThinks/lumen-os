# Hello (`hello`)

**Status:** implemented

A sample app that is **not** in the system image. `cargo xtask` signs it into `hello-1.lpk` and `hello-2.lpk` on the system disk, and the Phase 5 tests install it, upgrade it, roll it back, launch it and remove it. It shows the version recorded in its installed manifest.
