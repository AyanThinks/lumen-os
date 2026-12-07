# lumen-abi

**Status:** implemented (Phase 1 scope)

The contract between the UEFI loader, the kernel, and user programs: `BootInfo` (memory map, framebuffer, RSDP, kernel location and SHA-256, command line), address-space constants (`HHDM_BASE`, `KERNEL_VIRT_BASE`) and the Phase 1 syscall numbers. All types are `#[repr(C)]`. Any layout change must bump `BOOT_PROTOCOL_VERSION`; a host unit test pins the sizes.

`cargo test` runs the host tests.
