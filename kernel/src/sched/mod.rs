//! Preemptive round-robin scheduler (single CPU).
//!
//! Context switches go through trap frames: a thread that is not running has a saved
//! [`TrapFrame`] on its kernel stack. Timer interrupts, IRQ wake-ups, yields, blocking waits and
//! exits hand the current frame to [`switch`], which returns the frame to resume.
//!
//! **Blocking** is restartable: a syscall that must wait moves `rip` back over the `syscall`
//! instruction and blocks; when woken (or its deadline passes) the thread re-executes the syscall,
//! which re-checks its condition. No wake-up is ever lost, and spurious wakes are harmless.
//!
//! **Reaping**: dead threads' kernel stacks are freed, and dead processes torn down, at a later
//! switch, outside the scheduler lock and never for the stack or address space in use.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::cpu;
use crate::arch::gdt::{self, KERNEL_CS, KERNEL_DS, USER_CS, USER_DS};
use crate::arch::idt::{TrapFrame, VEC_YIELD};
use crate::arch::paging;
use crate::mm;
use crate::object::process::Process;
use crate::sync::IrqLock;

/// Milliseconds since the timer started (1 kHz).
pub static TICKS: AtomicU64 = AtomicU64::new(0);
pub const SLICE_TICKS: u64 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    Blocked { deadline: u64 },
    Dead(i64),
}

pub struct Thread {
    pub id: u32,
    #[allow(dead_code)] // shown by the Phase 4 task manager
    pub name: String,
    pub state: State,
    frame: *mut TrapFrame,
    kstack_top: u64,
    process: Option<Arc<Process>>,
}

// SAFETY: frame pointers are only dereferenced under the scheduler lock / in trap context.
unsafe impl Send for Thread {}

struct Scheduler {
    threads: Vec<Option<Thread>>,
    current: usize,
    slice_left: u64,
    switches: u64,
}

static SCHED: IrqLock<Option<Scheduler>> = IrqLock::new(None);

pub fn now_ms() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

pub fn init() {
    let main = Thread {
        id: 0,
        name: "kernel".into(),
        state: State::Ready,
        frame: core::ptr::null_mut(),
        kstack_top: 0,
        process: None,
    };
    *SCHED.lock() =
        Some(Scheduler { threads: alloc::vec![Some(main)], current: 0, slice_left: SLICE_TICKS, switches: 0 });
}

fn push_frame(kstack_top: u64, frame: TrapFrame) -> *mut TrapFrame {
    let at = (kstack_top - size_of::<TrapFrame>() as u64) as *mut TrapFrame;
    // SAFETY: the top of a freshly allocated, mapped kernel stack.
    unsafe { at.write(frame) };
    at
}

fn add(mut t: Thread) -> u32 {
    let mut g = SCHED.lock();
    let s = g.as_mut().expect("sched::init not called");
    let slot = s.threads.iter().skip(1).position(Option::is_none).map(|p| p + 1).unwrap_or(s.threads.len());
    t.id = slot as u32;
    if slot == s.threads.len() {
        s.threads.push(Some(t));
    } else {
        s.threads[slot] = Some(t);
    }
    slot as u32
}

extern "C" fn kthread_entry(f: usize, arg: usize) -> ! {
    // SAFETY: `f` was produced from a `fn(usize)` in spawn_kernel.
    let f: fn(usize) = unsafe { core::mem::transmute(f) };
    f(arg);
    {
        let mut g = SCHED.lock();
        let s = g.as_mut().unwrap();
        let cur = s.current;
        s.threads[cur].as_mut().unwrap().state = State::Dead(0);
    }
    loop {
        yield_now();
    }
}

pub fn spawn_kernel(name: &str, f: fn(usize), arg: usize) -> u32 {
    let top = mm::alloc_kernel_stack().expect("kernel stack");
    let frame_at = top - size_of::<TrapFrame>() as u64;
    let frame = push_frame(
        top,
        TrapFrame {
            rip: kthread_entry as extern "C" fn(usize, usize) -> ! as usize as u64,
            cs: KERNEL_CS as u64,
            rflags: 0x202,
            rsp: frame_at - 8,
            ss: KERNEL_DS as u64,
            rdi: f as usize as u64,
            rsi: arg as u64,
            ..Default::default()
        },
    );
    add(Thread { id: 0, name: name.into(), state: State::Ready, frame, kstack_top: top, process: None })
}

/// Start a ring-3 thread in `p`.
pub fn spawn_user(p: Arc<Process>, entry: u64, rsp: u64, arg0: u64, arg1: u64) -> Option<u32> {
    let top = mm::alloc_kernel_stack()?;
    let frame = push_frame(
        top,
        TrapFrame {
            rip: entry,
            cs: USER_CS as u64,
            rflags: 0x202,
            rsp,
            ss: USER_DS as u64,
            rdi: arg0,
            rsi: arg1,
            ..Default::default()
        },
    );
    Some(add(Thread { id: 0, name: p.name.clone(), state: State::Ready, frame, kstack_top: top, process: Some(p) }))
}

/// Work to do after the scheduler lock is released.
#[derive(Default)]
struct Reaped {
    procs: Vec<Arc<Process>>,
    stacks: Vec<u64>,
}

fn finish(frame: *mut TrapFrame, r: Reaped) -> *mut TrapFrame {
    for p in r.procs {
        p.teardown();
    }
    for k in r.stacks {
        mm::free_kernel_stack(k);
    }
    frame
}

fn switch(s: &mut Scheduler, frame: *mut TrapFrame, reaped: &mut Reaped) -> *mut TrapFrame {
    let prev = s.current;
    if let Some(t) = s.threads[prev].as_mut() {
        t.frame = frame;
    }
    s.slice_left = SLICE_TICKS;
    let n = s.threads.len();
    let next = (1..=n)
        .map(|k| (prev + k) % n)
        .find(|&i| s.threads[i].as_ref().is_some_and(|t| t.state == State::Ready))
        .expect("no runnable thread (the kernel idle thread never blocks)");
    let result = if next == prev {
        frame
    } else {
        s.current = next;
        s.switches += 1;
        let t = s.threads[next].as_ref().unwrap();
        let cr3 = t.process.as_ref().map_or_else(paging::kernel_pml4, |p| p.cr3);
        if cpu::cr3() & !0xFFF != cr3 {
            // SAFETY: every address space shares the kernel half, so the running code stays mapped.
            unsafe { cpu::set_cr3(cr3) };
        }
        gdt::set_kernel_stack(t.kstack_top);
        t.frame
    };
    // Reap dead threads that are neither the stack we are on (prev) nor the one we resume.
    for i in 1..n {
        if i == prev || i == s.current {
            continue;
        }
        if matches!(s.threads[i].as_ref().map(|t| t.state), Some(State::Dead(_))) {
            let t = s.threads[i].take().unwrap();
            reaped.stacks.push(t.kstack_top);
            if let Some(p) = t.process
                && p.inner.lock().threads_alive == 0
            {
                reaped.procs.push(p);
            }
        }
    }
    result
}

/// Timer interrupt: account the tick, wake expired sleepers, preempt when the slice is used up.
pub fn on_timer_tick(frame: *mut TrapFrame) -> *mut TrapFrame {
    let now = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    let mut reaped = Reaped::default();
    let f = {
        let mut g = SCHED.lock();
        let Some(s) = g.as_mut() else { return frame };
        let mut woke = false;
        for t in s.threads.iter_mut().flatten() {
            if let State::Blocked { deadline } = t.state
                && deadline <= now
            {
                t.state = State::Ready;
                woke = true;
            }
        }
        s.slice_left = s.slice_left.saturating_sub(1);
        if s.slice_left == 0 || (woke && s.current == 0) { switch(s, frame, &mut reaped) } else { frame }
    };
    finish(f, reaped)
}

/// Switch away now (yield, IRQ wake-up, after kill).
pub fn reschedule(frame: *mut TrapFrame) -> *mut TrapFrame {
    let mut reaped = Reaped::default();
    let f = {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("sched::init not called");
        switch(s, frame, &mut reaped)
    };
    finish(f, reaped)
}

/// Block the current thread until woken or `deadline` (ms; `u64::MAX` = never).
pub fn block_current(frame: *mut TrapFrame, deadline: u64) -> *mut TrapFrame {
    let mut reaped = Reaped::default();
    let f = {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("sched::init not called");
        let cur = s.current;
        assert!(cur != 0, "kernel idle thread must not block");
        s.threads[cur].as_mut().unwrap().state = State::Blocked { deadline };
        switch(s, frame, &mut reaped)
    };
    finish(f, reaped)
}

pub fn wake(tid: u32) {
    let mut g = SCHED.lock();
    if let Some(Some(t)) = g.as_mut().and_then(|s| s.threads.get_mut(tid as usize))
        && matches!(t.state, State::Blocked { .. })
    {
        t.state = State::Ready;
    }
}

/// Terminate the current thread (exit syscall or fatal user exception) and switch away.
pub fn exit_current(frame: *mut TrapFrame, code: i64) -> *mut TrapFrame {
    let proc_ = {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("sched::init not called");
        let cur = s.current;
        assert!(cur != 0, "kernel idle thread exited");
        let t = s.threads[cur].as_mut().unwrap();
        t.state = State::Dead(code);
        t.process.clone()
    };
    if let Some(p) = proc_ {
        p.thread_exited(code);
    }
    reschedule(frame)
}

/// Kill every thread of `p`. Returns true if the caller's own thread was among them.
pub fn kill_process(p: &Arc<Process>) -> bool {
    let (killed, self_killed) = {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("sched::init not called");
        let cur = s.current;
        let mut killed = 0;
        let mut self_killed = false;
        for (i, t) in s.threads.iter_mut().enumerate() {
            if let Some(t) = t
                && t.process.as_ref().is_some_and(|tp| Arc::ptr_eq(tp, p))
                && !matches!(t.state, State::Dead(_))
            {
                t.state = State::Dead(-9);
                killed += 1;
                self_killed |= i == cur;
            }
        }
        (killed, self_killed)
    };
    for _ in 0..killed {
        p.thread_exited(-9);
    }
    self_killed
}

pub fn yield_now() {
    // SAFETY: vector 0x81 is the kernel yield gate (DPL 0); it returns once rescheduled.
    unsafe { core::arch::asm!("int {v}", v = const VEC_YIELD) };
}

pub fn state(id: u32) -> Option<State> {
    SCHED.lock().as_ref()?.threads.get(id as usize)?.as_ref().map(|t| t.state)
}

pub fn current_tid() -> u32 {
    SCHED.lock().as_ref().map_or(0, |s| s.current as u32)
}

pub fn current_process() -> Option<Arc<Process>> {
    let g = SCHED.lock();
    let s = g.as_ref()?;
    s.threads[s.current].as_ref()?.process.clone()
}

pub fn switches() -> u64 {
    SCHED.lock().as_ref().map_or(0, |s| s.switches)
}

pub fn thread_count() -> u32 {
    SCHED
        .lock()
        .as_ref()
        .map_or(0, |s| s.threads.iter().flatten().filter(|t| !matches!(t.state, State::Dead(_))).count() as u32)
}
