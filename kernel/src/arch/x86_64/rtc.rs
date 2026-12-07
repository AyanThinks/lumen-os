//! CMOS real-time clock: read once at boot, combined with the timer for wall-clock time (UTC).

use super::cpu::{inb, outb};

fn reg(r: u8) -> u8 {
    outb(0x70, r | 0x80); // keep NMI disabled while selecting
    inb(0x71)
}

fn bcd(v: u8, binary: bool) -> u32 {
    if binary { v as u32 } else { ((v >> 4) * 10 + (v & 0xF)) as u32 }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Seconds since the Unix epoch (UTC), or 0 if the RTC looks invalid.
pub fn read_unix() -> u64 {
    for _ in 0..10_000 {
        if reg(0x0A) & 0x80 == 0 {
            break; // no update in progress
        }
    }
    let b = reg(0x0B);
    let binary = b & 0x04 != 0;
    let h24 = b & 0x02 != 0;
    let sec = bcd(reg(0x00), binary);
    let min = bcd(reg(0x02), binary);
    let raw_h = reg(0x04);
    let mut hour = bcd(raw_h & 0x7F, binary);
    if !h24 && raw_h & 0x80 != 0 {
        hour = (hour % 12) + 12;
    }
    let day = bcd(reg(0x07), binary);
    let month = bcd(reg(0x08), binary);
    let year = 2000 + bcd(reg(0x09), binary) as i64;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return 0;
    }
    let days = days_from_civil(year, month, day);
    (days * 86_400 + hour as i64 * 3600 + min as i64 * 60 + sec as i64).max(0) as u64
}
