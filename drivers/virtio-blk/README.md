# virtio-blk

**Status:** implemented (single outstanding request)

A virtio 1.0 block driver on the modern PCI transport. It negotiates `VERSION_1`, `FLUSH` and `RO`, uses one split virtqueue and takes MSI-X interrupts (falling back to polling), and DMAs zero-copy into the client's shared buffer. It runs in user space with only its BAR windows and one MSI capability.
