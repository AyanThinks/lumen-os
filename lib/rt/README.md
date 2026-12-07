# lumen-rt

**Status:** implemented (Phase 2 scope; single-threaded processes)

The user-space runtime. It provides `syscall` wrappers, owned `Handle`s (closed on drop), `Channel` (send/receive/call with handle transfer), `Vmo` and `Mapping`, `Process`, `Irq`, `IoPorts`, the `Root` resource helpers, `wait_many`, a growable VMO-backed heap, `println!` to the kernel log, and the `entry!` macro.
