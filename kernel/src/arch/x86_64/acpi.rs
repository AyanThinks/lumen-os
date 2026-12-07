//! Just enough ACPI for Phase 1: RSDP → XSDT → MADT (CPU count, LAPIC/IOAPIC addresses).
//! All tables are checksum-verified before use.

use crate::arch::paging::phys_to_virt;

pub struct MadtInfo {
    pub cpus: u32,
    pub lapic_phys: u64,
    pub ioapic_phys: Option<u64>,
}

fn bytes(phys: u64, len: usize) -> &'static [u8] {
    // SAFETY: ACPI tables live in firmware-reserved/ACPI memory covered by the HHDM; never freed.
    unsafe { core::slice::from_raw_parts(phys_to_virt(phys), len) }
}

fn checksum_ok(b: &[u8]) -> bool {
    b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) == 0
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Returns `Err` with a reason if tables are missing or corrupt.
pub fn parse_madt(rsdp_phys: u64) -> Result<MadtInfo, &'static str> {
    if rsdp_phys == 0 {
        return Err("no RSDP from firmware");
    }
    let rsdp = bytes(rsdp_phys, 36);
    if &rsdp[0..8] != b"RSD PTR " || rsdp[15] < 2 {
        return Err("RSDP missing or ACPI < 2.0");
    }
    if !checksum_ok(&rsdp[..20]) || !checksum_ok(&rsdp[..u32_at(rsdp, 20) as usize]) {
        return Err("RSDP checksum");
    }
    let xsdt_phys = u64_at(rsdp, 24);
    let hdr = bytes(xsdt_phys, 36);
    let xsdt = bytes(xsdt_phys, u32_at(hdr, 4) as usize);
    if &xsdt[0..4] != b"XSDT" || !checksum_ok(xsdt) {
        return Err("XSDT invalid");
    }
    for i in 0..(xsdt.len() - 36) / 8 {
        let t = u64_at(xsdt, 36 + i * 8);
        let h = bytes(t, 36);
        if &h[0..4] != b"APIC" {
            continue;
        }
        let madt = bytes(t, u32_at(h, 4) as usize);
        if !checksum_ok(madt) {
            return Err("MADT checksum");
        }
        let mut info = MadtInfo { cpus: 0, lapic_phys: u32_at(madt, 36) as u64, ioapic_phys: None };
        let mut o = 44;
        while o + 2 <= madt.len() {
            let (ty, len) = (madt[o], madt[o + 1] as usize);
            if len < 2 || o + len > madt.len() {
                return Err("MADT entry overrun");
            }
            match ty {
                0 if u32_at(madt, o + 4) & 1 != 0 => info.cpus += 1,
                1 => info.ioapic_phys = Some(u32_at(madt, o + 4) as u64),
                5 => info.lapic_phys = u64_at(madt, o + 4),
                _ => {}
            }
            o += len;
        }
        return Ok(info);
    }
    Err("no MADT")
}
