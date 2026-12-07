//! Interrupt objects: deliver a device interrupt to a user-space driver.
//!
//! The kernel's handler only marks the object pending (masking level-triggered lines) and wakes
//! waiters. The driver services the device, then `IRQ_ACK`s, which clears the pending state and
//! unmasks. A crashing driver's IRQ object is dropped: the line is masked and the vector freed.

use alloc::sync::{Arc, Weak};

use lumen_abi::syscall::SIG_IRQ;

use super::WaitQueue;
use crate::arch::ioapic;
use crate::sync::IrqLock;

pub const FIRST_VECTOR: u8 = 48;
pub const LAST_VECTOR: u8 = 127;

#[derive(Clone, Copy, Debug)]
pub enum Source {
    Gsi { gsi: u32, level: bool },
    Msi,
}

pub struct IrqObject {
    pub vector: u8,
    pub source: Source,
    pending: IrqLock<bool>,
    pub waiters: WaitQueue,
    count: core::sync::atomic::AtomicU64,
}

static TABLE: IrqLock<[Option<Weak<IrqObject>>; 256]> = IrqLock::new([const { None }; 256]);
pub static TOTAL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn alloc_vector() -> Option<u8> {
    let t = TABLE.lock();
    (FIRST_VECTOR..=LAST_VECTOR).find(|&v| t[v as usize].as_ref().is_none_or(|w| w.strong_count() == 0))
}

pub fn create(source: Source) -> Option<Arc<IrqObject>> {
    let vector = alloc_vector()?;
    let obj = Arc::new(IrqObject {
        vector,
        source,
        pending: IrqLock::new(false),
        waiters: WaitQueue::new(),
        count: core::sync::atomic::AtomicU64::new(0),
    });
    TABLE.lock()[vector as usize] = Some(Arc::downgrade(&obj));
    Some(obj)
}

impl IrqObject {
    pub fn signals(&self) -> u32 {
        if *self.pending.lock() { SIG_IRQ } else { 0 }
    }

    pub fn ack(&self) {
        *self.pending.lock() = false;
        if let Source::Gsi { gsi, level: true } = self.source {
            ioapic::set_masked(gsi, false);
        }
    }

    fn fire(&self) -> bool {
        *self.pending.lock() = true;
        self.count.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        if let Source::Gsi { gsi, level: true } = self.source {
            ioapic::set_masked(gsi, true);
        }
        self.waiters.wake_all()
    }
}

impl Drop for IrqObject {
    fn drop(&mut self) {
        if let Source::Gsi { gsi, .. } = self.source {
            ioapic::set_masked(gsi, true);
        }
        TABLE.lock()[self.vector as usize] = None;
    }
}

/// Called from the trap handler for device vectors. Returns true if a thread was woken.
pub fn dispatch(vector: u8) -> bool {
    TOTAL.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let obj = TABLE.lock()[vector as usize].as_ref().and_then(Weak::upgrade);
    match obj {
        Some(o) => o.fire(),
        None => false,
    }
}
