//! Task Manager: live process list (refreshed every second) and memory totals.
//! Ending tasks needs a process capability that apps are not given yet; the UI says so.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;

use lumen_rt::{Startup, println};
use lumen_ui::{Event, Rect, Weight, Window, key};

lumen_rt::entry!(main);

const ROW: i32 = 26;

fn paint(win: &mut Window, procs: &[lumen_rt::ProcInfo], sel: usize, uptime_s: u64) {
    let p = win.palette();
    let (w, h) = (win.w, win.h);
    let running: Vec<&lumen_rt::ProcInfo> =
        procs.iter().filter(|x| x.state == lumen_rt::lumen_abi::syscall::PROC_RUNNING).collect();
    let mem: u64 = running.iter().map(|x| x.mem_pages * 4).sum();
    let mut b = win.begin();
    lumen_ui::heading(&mut b, 16, 12, "Processes", &p);
    let summary = alloc::format!(
        "{} running  ·  {} KiB in use  ·  up {}:{:02}:{:02}",
        running.len(),
        mem,
        uptime_s / 3600,
        (uptime_s / 60) % 60,
        uptime_s % 60
    );
    lumen_ui::caption(&mut b, 16, 42, &summary, &p);
    let cols = [16, 80, 280, 380, 470];
    for (c, name) in cols.iter().zip(["PID", "Name", "State", "Memory", "Handles"]) {
        b.text(*c, 70, name, 11, Weight::Semibold, p.text3);
    }
    b.fill(Rect::new(12, 88, w - 24, 1), 0.0, p.hairline);
    let rows = ((h - 130) / ROW).max(1) as usize;
    let top = sel.saturating_sub(rows - 1);
    for (i, x) in procs.iter().enumerate().skip(top).take(rows) {
        let y = 94 + (i - top) as i32 * ROW;
        let selected = i == sel;
        if selected {
            b.fill(Rect::new(8, y, w - 16, ROW - 2), 7.0, p.accent);
        }
        let fg = if selected { p.on_accent } else { p.text };
        let fg2 = if selected { p.on_accent } else { p.text2 };
        let state = if x.state == lumen_rt::lumen_abi::syscall::PROC_RUNNING {
            alloc::string::String::from("Running")
        } else {
            alloc::format!("Exited ({})", x.exit_code)
        };
        b.text(cols[0], y + 5, &alloc::format!("{}", x.pid), 12, Weight::Regular, fg2);
        b.text(cols[1], y + 5, lumen_rt::proc_name(x), 13, Weight::Semibold, fg);
        b.text(cols[2], y + 5, &state, 12, Weight::Regular, fg2);
        b.text(cols[3], y + 5, &alloc::format!("{} KiB", x.mem_pages * 4), 12, Weight::Regular, fg2);
        b.text(cols[4], y + 5, &alloc::format!("{}", x.handles), 12, Weight::Regular, fg2);
    }
    b.fill(Rect::new(12, h - 34, w - 24, 1), 0.0, p.hairline);
    lumen_ui::caption(&mut b, 16, h - 26, "End task is not available yet: apps hold no process capabilities.", &p);
    win.commit();
}

fn main(mut s: Startup) -> i64 {
    let (display, _fs, _arg) = lumen_ui::startup(&mut s);
    let Some(mut win) = Window::open(display, "Task Manager", 560, 420) else { return 1 };
    let mut sel = 0usize;
    let mut procs = lumen_rt::process_list();
    println!("taskmgr: {} processes", procs.len());
    paint(&mut win, &procs, sel, lumen_rt::clock_ms() / 1000);
    let mut last = lumen_rt::clock_ms();
    loop {
        let mut redraw = false;
        for ev in win.events(1000) {
            match ev {
                Event::Close => return 0,
                Event::Key(k) if k.pressed => match k.code {
                    key::UP => {
                        sel = sel.saturating_sub(1);
                        redraw = true;
                    }
                    key::DOWN => {
                        sel = (sel + 1).min(procs.len().saturating_sub(1));
                        redraw = true;
                    }
                    _ => {}
                },
                Event::Theme | Event::Resized => redraw = true,
                _ => {}
            }
        }
        let now = lumen_rt::clock_ms();
        if now - last >= 1000 {
            last = now;
            procs = lumen_rt::process_list();
            redraw = true;
        }
        if redraw {
            paint(&mut win, &procs, sel, now / 1000);
        }
    }
}
