//! Channels: bidirectional message pipes with handle passing (two endpoints).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use lumen_abi::syscall::{E_PEER_CLOSED, E_SHOULD_WAIT, SIG_PEER_CLOSED, SIG_READABLE};

use super::Handle;
use crate::sync::IrqLock;

pub struct Message {
    pub data: Vec<u8>,
    pub handles: Vec<Handle>,
}

const MAX_QUEUE: usize = 256;

struct Shared {
    /// queues[s]: messages waiting to be read by endpoint `s`.
    queues: [VecDeque<Message>; 2],
    closed: [bool; 2],
    waiters: [Vec<u32>; 2],
}

pub struct Endpoint {
    side: usize,
    shared: Arc<IrqLock<Shared>>,
}

pub fn create() -> (Endpoint, Endpoint) {
    let shared = Arc::new(IrqLock::new(Shared {
        queues: [VecDeque::new(), VecDeque::new()],
        closed: [false; 2],
        waiters: [Vec::new(), Vec::new()],
    }));
    (Endpoint { side: 0, shared: shared.clone() }, Endpoint { side: 1, shared })
}

fn wake(tids: Vec<u32>) {
    for t in tids {
        crate::sched::wake(t);
    }
}

impl Endpoint {
    pub fn same_channel(&self, other: &Endpoint) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    pub fn write(&self, msg: Message) -> Result<(), (u64, Message)> {
        let peer = 1 - self.side;
        let woken = {
            let mut s = self.shared.lock();
            if s.closed[peer] {
                return Err((E_PEER_CLOSED, msg));
            }
            if s.queues[peer].len() >= MAX_QUEUE {
                return Err((E_SHOULD_WAIT, msg));
            }
            s.queues[peer].push_back(msg);
            core::mem::take(&mut s.waiters[peer])
        };
        wake(woken);
        Ok(())
    }

    /// Size of the next message (bytes, handles) without removing it.
    pub fn peek(&self) -> Result<(usize, usize), u64> {
        let s = self.shared.lock();
        match s.queues[self.side].front() {
            Some(m) => Ok((m.data.len(), m.handles.len())),
            None if s.closed[1 - self.side] => Err(E_PEER_CLOSED),
            None => Err(E_SHOULD_WAIT),
        }
    }

    pub fn read(&self) -> Option<Message> {
        self.shared.lock().queues[self.side].pop_front()
    }

    pub fn signals(&self) -> u32 {
        let s = self.shared.lock();
        let mut sig = 0;
        if !s.queues[self.side].is_empty() {
            sig |= SIG_READABLE;
        }
        if s.closed[1 - self.side] {
            sig |= SIG_PEER_CLOSED;
        }
        sig
    }

    pub fn add_waiter(&self, tid: u32) {
        let mut s = self.shared.lock();
        let w = &mut s.waiters[self.side];
        if !w.contains(&tid) {
            w.push(tid);
        }
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let (pending, woken) = {
            let mut s = self.shared.lock();
            s.closed[self.side] = true;
            let pending = core::mem::take(&mut s.queues[self.side]);
            (pending, core::mem::take(&mut s.waiters[1 - self.side]))
        };
        // Drop queued messages (and the handles inside them) outside the lock: they may contain
        // endpoints of this very channel.
        drop(pending);
        wake(woken);
    }
}
