# lumen-elf

**Status:** implemented (static ET_EXEC only)

A minimal, bounds-checked ELF64 reader shared by the loader (kernel image) and the kernel (user programs). It validates header fields, segment bounds, `filesz ≤ memsz`, address overflow, image size (≤ 256 MiB) and entry-point placement. Not supported yet: dynamic linking, PIE, relocations, TLS, notes. `cargo test` runs the host tests.
