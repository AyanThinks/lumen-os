//! Interrupt-safe spinlock.
//!
//! On a single CPU a plain spinlock deadlocks if an interrupt handler tries to
//! take a lock the interrupted code holds. `IrqLock` disables interrupts while
//! held and restores the previous interrupt state on release. (SMP in Phase 2
//! keeps the same API; the spin then also protects against other CPUs.)

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::cpu;

pub struct IrqLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: access to `data` is serialized by `locked` with interrupts disabled.
unsafe impl<T: Send> Sync for IrqLock<T> {}
// SAFETY: as above.
unsafe impl<T: Send> Send for IrqLock<T> {}

pub struct IrqGuard<'a, T> {
    lock: &'a IrqLock<T>,
    irq_was_enabled: bool,
}

impl<T> IrqLock<T> {
    pub const fn new(v: T) -> Self {
        Self { locked: AtomicBool::new(false), data: UnsafeCell::new(v) }
    }

    pub fn lock(&self) -> IrqGuard<'_, T> {
        let irq_was_enabled = cpu::interrupts_enabled();
        cpu::disable_interrupts();
        while self.locked.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            core::hint::spin_loop();
        }
        IrqGuard { lock: self, irq_was_enabled }
    }

    /// Used only by the panic path to avoid deadlocking on a lock held by the panicking code.
    ///
    /// # Safety
    /// Caller guarantees no other user of the lock will run again (we are about to halt).
    pub unsafe fn force_unlock(&self) {
        self.locked.store(false, Ordering::Release);
    }
}

impl<T> Deref for IrqGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: we hold the lock.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for IrqGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: we hold the lock exclusively.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for IrqGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        if self.irq_was_enabled {
            cpu::enable_interrupts();
        }
    }
}
