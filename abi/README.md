# lumen-abi

**Status:** implemented (boot protocol v2, Phase 2 syscall ABI)

The contract between the UEFI loader, the kernel, and user programs: `BootInfo` (memory map, framebuffer, RSDP, kernel location and SHA-256, command line), address-space constants (`HHDM_BASE`, `KERNEL_VIRT_BASE`), the initfs location and digest, and the complete Phase 2 system-call ABI (numbers, errors, signals, rights, flags, structures). All types are `#[repr(C)]`. Any layout change must bump `BOOT_PROTOCOL_VERSION`; a host unit test pins the sizes.

`cargo test` runs the host tests.
