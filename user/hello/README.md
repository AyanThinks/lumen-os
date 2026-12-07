# lumen-user-hello

**Status:** implemented (test program)

The first ring-3 program. Mode 0 prints from CPL 3, checks that the kernel rejects a kernel pointer with `EFAULT`, yields, and exits 0. Modes 1 and 2 deliberately read kernel memory and execute `cli`. The kernel must kill both, and the boot test asserts it does.
