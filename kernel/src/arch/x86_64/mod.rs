//! x86_64 architecture support. Phase 6 adds `arch/aarch64` behind the same module surface.
pub mod acpi;
pub mod apic;
pub mod cpu;
pub mod gdt;
pub mod idt;
pub mod ioapic;
pub mod paging;
pub mod rtc;
pub mod syscall_entry;
