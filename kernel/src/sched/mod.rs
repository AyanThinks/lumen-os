//! Preemptive round-robin scheduler (single CPU).
//!
//! Context switching is done entirely through trap frames: every thread that is
//! not running has a saved [`TrapFrame`] on its kernel stack. The timer
//! interrupt (or a yield/exit trap) hands the current frame to [`switch`], which
//! stores it and returns the next thread's frame; `trap_common` then restores
//! registers from that frame and `iretq`s into the next thread (ring 0 or 3).
//!
//! Phase 1 limits (documented, tested in Phase 2): no priorities, no sleeping
//! or blocking primitives besides yield, dead threads' stacks and address spaces
//! are not yet reclaimed.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use lumen_abi::HHDM_BASE;
use lumen_elf::{PF_W, PF_X};

use crate::arch::cpu;
use crate::arch::gdt::{self, KERNEL_CS, KERNEL_DS, USER_CS, USER_DS};
use crate::arch::idt::{TrapFrame, VEC_YIELD};
use crate::arch::paging::{self, NO_EXEC, USER, WRITABLE};
use crate::mm::{self, frame};
use crate::sync::IrqLock;

/// Timer interrupts since boot (1 kHz → milliseconds).
pub static TICKS: AtomicU64 = AtomicU64::new(0);
/// Timer ticks per time slice.
pub const SLICE_TICKS: u64 = 5;

pub const USER_LIMIT: u64 = 0x0000_8000_0000_0000;
pub const USER_STACK_TOP: u64 = 0x0000_7FFF_FFFF_0000;
const USER_STACK_PAGES: u64 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    Dead(i64),
}

pub struct Thread {
    #[allow(dead_code)] // reported by the Phase 2 task manager interface
    pub id: u32,
    pub name: &'static str,
    pub state: State,
    pub user: bool,
    frame: *mut TrapFrame,
    kstack_top: u64,
    cr3: u64,
}

// SAFETY: raw frame pointers are only dereferenced under the scheduler lock / in trap context.
unsafe impl Send for Thread {}

struct Scheduler {
    threads: Vec<Thread>,
    current: usize,
    slice_left: u64,
    switches: u64,
}

static SCHED: IrqLock<Option<Scheduler>> = IrqLock::new(None);

/// Adopt the currently running boot context as thread 0 ("main").
pub fn init() {
    let mut s = SCHED.lock();
    let threads = alloc::vec![Thread {
        id: 0,
        name: "main",
        state: State::Ready,
        user: false,
        frame: core::ptr::null_mut(),
        kstack_top: 0,
        cr3: paging::kernel_pml4(),
    }];
    *s = Some(Scheduler { threads, current: 0, slice_left: SLICE_TICKS, switches: 0 });
}

fn push_frame(kstack_top: u64, frame: TrapFrame) -> *mut TrapFrame {
    let at = (kstack_top - size_of::<TrapFrame>() as u64) as *mut TrapFrame;
    // SAFETY: the top of a freshly allocated, mapped kernel stack.
    unsafe { at.write(frame) };
    at
}

fn add(t: Thread) -> u32 {
    let mut g = SCHED.lock();
    let s = g.as_mut().expect("sched::init not called");
    let id = s.threads.len() as u32;
    crate::kprintln!("sched: thread {} \"{}\" created ({})", id, t.name, if t.user { "ring 3" } else { "ring 0" });
    s.threads.push(Thread { id, ..t });
    id
}

extern "C" fn kthread_entry(f: usize, arg: usize) -> ! {
    // SAFETY: `f` was produced from a `fn(usize)` in spawn_kernel.
    let f: fn(usize) = unsafe { core::mem::transmute(f) };
    f(arg);
    exit_kernel_thread(0)
}

pub fn spawn_kernel(name: &'static str, f: fn(usize), arg: usize) -> u32 {
    let top = mm::alloc_kernel_stack();
    let frame_at = top - size_of::<TrapFrame>() as u64;
    let frame = push_frame(
        top,
        TrapFrame {
            rip: kthread_entry as extern "C" fn(usize, usize) -> ! as usize as u64,
            cs: KERNEL_CS as u64,
            rflags: 0x202,
            rsp: frame_at - 8, // as if `call`ed: rsp ≡ 8 (mod 16)
            ss: KERNEL_DS as u64,
            rdi: f as usize as u64,
            rsi: arg as u64,
            ..Default::default()
        },
    );
    add(Thread { id: 0, name, state: State::Ready, user: false, frame, kstack_top: top, cr3: paging::kernel_pml4() })
}

/// Load a static ELF into a fresh address space and create a ring-3 thread for it.
/// Enforces: all segments in the lower half, no segment both writable and executable.
pub fn spawn_user(name: &'static str, elf: &[u8], arg: u64) -> Result<u32, &'static str> {
    let img = lumen_elf::parse(elf)?;
    let cr3 = paging::new_address_space();
    for seg in img.segments() {
        if seg.vaddr.checked_add(seg.memsz).is_none_or(|e| e > USER_STACK_TOP - USER_STACK_PAGES * frame::PAGE) {
            return Err("segment outside user range");
        }
        if seg.flags & PF_W != 0 && seg.flags & PF_X != 0 {
            return Err("W^X violation: writable+executable segment");
        }
        let flags =
            USER | if seg.flags & PF_W != 0 { WRITABLE } else { 0 } | if seg.flags & PF_X != 0 { 0 } else { NO_EXEC };
        let data = img.bytes(&seg);
        let mut page = seg.vaddr & !(frame::PAGE - 1);
        while page < seg.vaddr + seg.memsz {
            let phys = match paging::translate(cr3, page) {
                Some((p, _)) => p & !(frame::PAGE - 1),
                None => {
                    let f = frame::alloc_zeroed().ok_or("out of memory")?;
                    paging::map_page(cr3, page, f, flags);
                    f
                }
            };
            // Copy the part of the file image that overlaps this page.
            let lo = page.max(seg.vaddr);
            let hi = (page + frame::PAGE).min(seg.vaddr + seg.filesz);
            if lo < hi {
                let src = &data[(lo - seg.vaddr) as usize..(hi - seg.vaddr) as usize];
                // SAFETY: destination is inside the frame we own, via the HHDM.
                unsafe {
                    core::ptr::copy_nonoverlapping(src.as_ptr(), (HHDM_BASE + phys + (lo - page)) as *mut u8, src.len())
                };
            }
            page += frame::PAGE;
        }
    }
    for i in 1..=USER_STACK_PAGES {
        let f = frame::alloc_zeroed().ok_or("out of memory")?;
        paging::map_page(cr3, USER_STACK_TOP - i * frame::PAGE, f, USER | WRITABLE | NO_EXEC);
    }
    let kstack_top = mm::alloc_kernel_stack();
    let frame = push_frame(
        kstack_top,
        TrapFrame {
            rip: img.entry,
            cs: USER_CS as u64,
            rflags: 0x202,
            rsp: USER_STACK_TOP - 8,
            ss: USER_DS as u64,
            rdi: arg,
            ..Default::default()
        },
    );
    Ok(add(Thread { id: 0, name, state: State::Ready, user: true, frame, kstack_top, cr3 }))
}

fn switch(s: &mut Scheduler, frame: *mut TrapFrame) -> *mut TrapFrame {
    s.threads[s.current].frame = frame;
    s.slice_left = SLICE_TICKS;
    let n = s.threads.len();
    let next = (1..=n).map(|k| (s.current + k) % n).find(|&i| s.threads[i].state == State::Ready);
    let Some(next) = next else {
        panic!("no runnable thread (main must never exit)");
    };
    if next == s.current {
        return frame;
    }
    s.current = next;
    s.switches += 1;
    let t = &s.threads[next];
    if cpu::cr3() & !0xFFF != t.cr3 {
        // SAFETY: every address space shares the kernel half, so the running kernel code stays mapped.
        unsafe { cpu::set_cr3(t.cr3) };
    }
    gdt::set_kernel_stack(t.kstack_top);
    t.frame
}

/// Timer interrupt: account the tick and preempt when the slice is used up.
pub fn on_timer_tick(frame: *mut TrapFrame) -> *mut TrapFrame {
    TICKS.fetch_add(1, Ordering::Relaxed);
    let mut g = SCHED.lock();
    let Some(s) = g.as_mut() else { return frame };
    s.slice_left = s.slice_left.saturating_sub(1);
    if s.slice_left == 0 { switch(s, frame) } else { frame }
}

/// Voluntary yield (vector 0x81 or the YIELD syscall).
pub fn reschedule(frame: *mut TrapFrame) -> *mut TrapFrame {
    let mut g = SCHED.lock();
    let s = g.as_mut().expect("sched::init not called");
    switch(s, frame)
}

/// Terminate the current thread from trap context and switch away.
pub fn exit_current(frame: *mut TrapFrame, code: i64) -> *mut TrapFrame {
    let mut g = SCHED.lock();
    let s = g.as_mut().expect("sched::init not called");
    let cur = s.current;
    assert!(cur != 0, "main thread exited");
    s.threads[cur].state = State::Dead(code);
    switch(s, frame)
}

pub fn yield_now() {
    // SAFETY: vector 0x81 is the kernel yield gate (DPL 0); it returns once rescheduled.
    unsafe { core::arch::asm!("int {v}", v = const VEC_YIELD) };
}

fn exit_kernel_thread(code: i64) -> ! {
    {
        let mut g = SCHED.lock();
        let s = g.as_mut().expect("sched::init not called");
        let cur = s.current;
        s.threads[cur].state = State::Dead(code);
    }
    loop {
        yield_now(); // never returns: a dead thread is never selected again
    }
}

pub fn state(id: u32) -> Option<State> {
    SCHED.lock().as_ref()?.threads.get(id as usize).map(|t| t.state)
}

pub fn current_name() -> &'static str {
    SCHED.lock().as_ref().map_or("?", |s| s.threads[s.current].name)
}

pub fn current_cr3() -> u64 {
    SCHED.lock().as_ref().map_or(paging::kernel_pml4(), |s| s.threads[s.current].cr3)
}

pub fn switches() -> u64 {
    SCHED.lock().as_ref().map_or(0, |s| s.switches)
}
