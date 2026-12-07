//! ACPI: RSDP → XSDT → MADT (CPUs, LAPIC, IOAPIC, interrupt source overrides) and FADT/DSDT
//! (PM1a control port and the `_S5` sleep type for power-off). All tables are checksum-verified.

use alloc::vec::Vec;

use crate::arch::paging::phys_to_virt;

#[derive(Clone, Copy, Debug)]
pub struct Override {
    pub irq: u8,
    pub gsi: u32,
    pub flags: u16,
}

#[derive(Default)]
pub struct AcpiInfo {
    pub cpus: u32,
    pub lapic_phys: u64,
    pub ioapic_phys: Option<u64>,
    pub ioapic_gsi_base: u32,
    pub overrides: Vec<Override>,
    pub pm1a_cnt: Option<u16>,
    pub s5_typ: Option<u16>,
}

fn bytes(phys: u64, len: usize) -> &'static [u8] {
    // SAFETY: ACPI tables live in firmware memory covered by the HHDM and are never freed.
    unsafe { core::slice::from_raw_parts(phys_to_virt(phys), len) }
}

fn checksum_ok(b: &[u8]) -> bool {
    b.iter().fold(0u8, |a, &x| a.wrapping_add(x)) == 0
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn table(phys: u64) -> Option<&'static [u8]> {
    if phys == 0 {
        return None;
    }
    let h = bytes(phys, 36);
    let len = u32_at(h, 4) as usize;
    if !(36..=1 << 20).contains(&len) {
        return None;
    }
    let t = bytes(phys, len);
    checksum_ok(t).then_some(t)
}

pub fn parse(rsdp_phys: u64) -> Result<AcpiInfo, &'static str> {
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
    let xsdt = table(u64_at(rsdp, 24)).ok_or("XSDT invalid")?;
    if &xsdt[0..4] != b"XSDT" {
        return Err("XSDT signature");
    }
    let mut info = AcpiInfo::default();
    let mut have_madt = false;
    for i in 0..(xsdt.len() - 36) / 8 {
        let Some(t) = table(u64_at(xsdt, 36 + i * 8)) else { continue };
        match &t[0..4] {
            b"APIC" => {
                have_madt = true;
                info.lapic_phys = u32_at(t, 36) as u64;
                let mut o = 44;
                while o + 2 <= t.len() {
                    let (ty, len) = (t[o], t[o + 1] as usize);
                    if len < 2 || o + len > t.len() {
                        return Err("MADT entry overrun");
                    }
                    match ty {
                        0 if u32_at(t, o + 4) & 1 != 0 => info.cpus += 1,
                        1 if info.ioapic_phys.is_none() => {
                            info.ioapic_phys = Some(u32_at(t, o + 4) as u64);
                            info.ioapic_gsi_base = u32_at(t, o + 8);
                        }
                        2 => info.overrides.push(Override {
                            irq: t[o + 3],
                            gsi: u32_at(t, o + 4),
                            flags: u16_at(t, o + 8),
                        }),
                        5 => info.lapic_phys = u64_at(t, o + 4),
                        _ => {}
                    }
                    o += len;
                }
            }
            b"FACP" => {
                let port = u32_at(t, 64);
                if port != 0 && port < 0x10000 {
                    info.pm1a_cnt = Some(port as u16);
                }
                let dsdt = if t.len() >= 148 && u64_at(t, 140) != 0 { u64_at(t, 140) } else { u32_at(t, 40) as u64 };
                if let Some(d) = table(dsdt) {
                    info.s5_typ = find_s5(d);
                }
            }
            _ => {}
        }
    }
    if !have_madt {
        return Err("no MADT");
    }
    Ok(info)
}

/// Find `Name(_S5_, Package(){SLP_TYPa, ...})` in the DSDT AML and return SLP_TYPa.
fn find_s5(dsdt: &[u8]) -> Option<u16> {
    let pos = dsdt.windows(4).position(|w| w == b"_S5_")?;
    let mut i = pos + 4;
    if *dsdt.get(i)? != 0x12 {
        return None; // PackageOp
    }
    i += 1;
    let pkg_len_bytes = (dsdt.get(i)? >> 6) as usize;
    i += 1 + pkg_len_bytes;
    i += 1; // NumElements
    match *dsdt.get(i)? {
        0x0A => Some(*dsdt.get(i + 1)? as u16), // BytePrefix
        0x00 => Some(0),                        // ZeroOp
        0x01 => Some(1),                        // OneOp
        v if v < 0x0A => Some(v as u16),
        _ => None,
    }
}
