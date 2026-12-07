# lumen-boot

**Status:** partial

The Lumen UEFI loader (x86_64). Implemented:
- reads `\lumen\kernel.elf` and verifies its **SHA-256 against a digest pinned into the loader at build time**. A one-bit change is refused (covered by the boot test's tamper check).
- loads PT_LOAD segments into one contiguous allocation.
- builds page tables: identity map and HHDM (2 MiB pages) plus the kernel at `KERNEL_VIRT_BASE`.
- records the GOP framebuffer, ACPI 2.0 RSDP and the command line (`\lumen\cmdline`), exits boot services, and converts the memory map.

Not yet: Ed25519 signatures and Secure Boot signing (Phase 6), A/B slot selection (Phase 5), TPM measurements (Phase 6), framebuffers above the direct-map range, aarch64.
