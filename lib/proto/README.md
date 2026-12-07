# lumen-proto

**Status:** implemented (Phase 2 protocols)

IPC message codec and protocols: block (with a shared DMA buffer), filesystem (path-based), input (keys and pointer), console, and init control. Decoding is total: malformed input returns `None` instead of panicking. Covered by host unit tests.
