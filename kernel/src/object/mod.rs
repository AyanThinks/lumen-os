//! Kernel objects and capability handles.
//!
//! A process can only name kernel objects through **handles** in its own handle table. Each
//! handle carries **rights** (`R_READ`, `R_WRITE`, `R_TRANSFER`, ...). Handles can be duplicated
//! with fewer rights and moved to other processes over channels; there is no ambient authority.
//! The privileged [`KObj::Root`] resource is given only to `/bin/init`, which derives narrower
//! capabilities (I/O ports, MMIO, IRQs) from it for each driver.

pub mod channel;
pub mod irq;
pub mod process;
pub mod vmo;

use alloc::sync::Arc;
use alloc::vec::Vec;

use lumen_abi::syscall::*;

use crate::sync::IrqLock;

#[derive(Clone)]
pub enum KObj {
    Root,
    Channel(Arc<channel::Endpoint>),
    Vmo(Arc<vmo::Vmo>),
    Irq(Arc<irq::IrqObject>),
    IoPorts { base: u16, len: u16 },
    Process(Arc<process::Process>),
}

impl KObj {
    pub fn default_rights(&self) -> u32 {
        match self {
            KObj::Root => R_READ | R_WRITE | R_MANAGE | R_DUPLICATE,
            KObj::Channel(_) => R_READ | R_WRITE | R_TRANSFER | R_DUPLICATE,
            KObj::Vmo(_) => R_READ | R_WRITE | R_MAP | R_TRANSFER | R_DUPLICATE,
            KObj::Irq(_) => R_READ | R_TRANSFER | R_DUPLICATE,
            KObj::IoPorts { .. } => R_READ | R_WRITE | R_TRANSFER | R_DUPLICATE,
            KObj::Process(_) => R_READ | R_MANAGE | R_TRANSFER | R_DUPLICATE,
        }
    }

    /// Signals currently asserted on the object.
    pub fn signals(&self) -> u32 {
        match self {
            KObj::Channel(e) => e.signals(),
            KObj::Irq(i) => i.signals(),
            KObj::Process(p) => p.signals(),
            _ => 0,
        }
    }

    /// Register thread `tid` to be woken when the object's signals change.
    pub fn add_waiter(&self, tid: u32) -> bool {
        match self {
            KObj::Channel(e) => e.add_waiter(tid),
            KObj::Irq(i) => i.waiters.add(tid),
            KObj::Process(p) => p.waiters.add(tid),
            _ => return false,
        }
        true
    }
}

#[derive(Clone)]
pub struct Handle {
    pub obj: KObj,
    pub rights: u32,
}

impl Handle {
    pub fn new(obj: KObj) -> Handle {
        let rights = obj.default_rights();
        Handle { obj, rights }
    }
}

/// Threads waiting on an object. Deduplicated; drained on wake (waits are restartable, so a
/// spurious wake is harmless).
pub struct WaitQueue(IrqLock<Vec<u32>>);

impl WaitQueue {
    pub const fn new() -> WaitQueue {
        WaitQueue(IrqLock::new(Vec::new()))
    }
    pub fn add(&self, tid: u32) {
        let mut w = self.0.lock();
        if !w.contains(&tid) {
            w.push(tid);
        }
    }
    pub fn wake_all(&self) -> bool {
        let tids = core::mem::take(&mut *self.0.lock());
        let any = !tids.is_empty();
        for t in tids {
            crate::sched::wake(t);
        }
        any
    }
}
