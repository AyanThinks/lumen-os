# selftest

**Status:** implemented

The isolation self-test, run by init at every boot. Mode 0 checks that it runs in ring 3 and that the kernel rejects a kernel pointer (EFAULT), a W+X mapping and a privileged request without root. Mode 1 reads kernel memory and must be killed (#PF). Mode 2 runs `cli` and must be killed (#GP).
