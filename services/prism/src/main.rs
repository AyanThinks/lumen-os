//! prism: the Lumen display server.
//!
//! Owns the framebuffer; composites client surfaces (shared-memory ARGB VMOs) with server-side
//! Liquid Glass chrome using `lumen-prism`; runs the window manager; routes keyboard focus.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use lumen_glass::Rect;
use lumen_prism::demo::Kind;
use lumen_prism::{Content, Desktop, Event, Pixels, Source, content_rect};
use lumen_proto::input::{self, Event as InputEvent};
use lumen_proto::{R, W, display as dp};
use lumen_rt::{Channel, Mapping, SIG_PEER_CLOSED, SIG_READABLE, Startup, Vmo, WaitItem, deadline_after, println};

lumen_rt::entry!(main);

const NEW_CLIENT: u8 = 10;

/// A client surface. The VMO handle and mapping are held only to keep the shared buffer alive.
#[allow(dead_code)]
struct SurfaceBuf {
    id: u32,
    window: u32,
    w: i32,
    h: i32,
    vmo: Vmo,
    map: Mapping,
}

struct Client {
    id: u32,
    chan: Channel,
    surfaces: Vec<SurfaceBuf>,
}

fn alloc_buffer(w: i32, h: i32) -> Option<(Vmo, Mapping)> {
    let v = Vmo::create(((w.max(1) * h.max(1)) as u64) * 4).ok()?;
    let m = v.map(true).ok()?;
    Some((v, m))
}

struct Server {
    desk: Desktop,
    clients: Vec<Client>,
    next_client: u32,
    next_surface: u32,
}

impl Server {
    fn client_msg(&mut self, ci: usize, data: &[u8]) {
        let mut r = R::new(data);
        match r.u8() {
            Some(dp::CREATE) => {
                let title = r.string().unwrap_or_else(|| String::from("Untitled"));
                let (w, h) =
                    (r.u32().unwrap_or(400).clamp(64, 4096) as i32, r.u32().unwrap_or(300).clamp(64, 4096) as i32);
                let Some((vmo, map)) = alloc_buffer(w, h) else { return };
                let Ok(dup) = vmo.0.dup_same() else { return };
                self.next_surface += 1;
                let sid = self.next_surface;
                // Placement: the first terminal goes left of centre; others cascade.
                let ww = w + 2 * lumen_prism::CONTENT_MARGIN;
                let wh = h + lumen_prism::TITLE_H + lumen_prism::CONTENT_MARGIN;
                let n = self.desk.windows.len() as i32;
                let (x, y) = if title.starts_with("Terminal") { (60, 170) } else { (100 + 30 * n, 80 + 30 * n) };
                let content =
                    Content { w, h, pixels: Pixels::Shared { ptr: map.ptr as *const u32, len: (w * h) as usize } };
                let cid = self.clients[ci].id;
                let window = self.desk.add_window(
                    &title,
                    Rect::new(x, y, ww, wh),
                    Source::Client { client: cid, surface: sid },
                    content,
                );
                let c = &mut self.clients[ci];
                c.surfaces.push(SurfaceBuf { id: sid, window, w, h, vmo, map });
                let _ = c.chan.send(&W::new(dp::SURFACE).u32(sid).u32(w as u32).u32(h as u32).done(), alloc::vec![dup]);
                println!("prism: client {} created surface {} '{}' ({}x{})", cid, sid, title, w, h);
            }
            Some(dp::COMMIT) => {
                let sid = r.u32().unwrap_or(0);
                let (x, y, w, h) = (
                    r.u32().unwrap_or(0) as i32,
                    r.u32().unwrap_or(0) as i32,
                    r.u32().unwrap_or(0) as i32,
                    r.u32().unwrap_or(0) as i32,
                );
                if let Some(s) = self.clients[ci].surfaces.iter().find(|s| s.id == sid) {
                    self.desk.damage_content(s.window, Rect::new(x, y, w, h));
                }
            }
            Some(dp::SET_TITLE) => {
                let sid = r.u32().unwrap_or(0);
                let t = r.string().unwrap_or_default();
                if let Some(s) = self.clients[ci].surfaces.iter().find(|s| s.id == sid) {
                    self.desk.set_title(s.window, &t);
                }
            }
            Some(dp::DESTROY) => {
                let sid = r.u32().unwrap_or(0);
                if let Some(pos) = self.clients[ci].surfaces.iter().position(|s| s.id == sid) {
                    let s = self.clients[ci].surfaces.remove(pos);
                    self.desk.remove_window(s.window);
                }
            }
            _ => {}
        }
    }

    fn drop_client(&mut self, ci: usize) {
        let c = self.clients.remove(ci);
        for s in c.surfaces {
            self.desk.remove_window(s.window);
        }
        println!("prism: client {} disconnected", c.id);
    }

    fn client_index(&self, id: u32) -> Option<usize> {
        self.clients.iter().position(|c| c.id == id)
    }

    fn handle_events(&mut self) {
        for ev in self.desk.take_events() {
            match ev {
                Event::Key { source: Source::Client { client, surface }, key, .. } => {
                    if let Some(ci) = self.client_index(client) {
                        let m = W::new(dp::KEY)
                            .u32(surface)
                            .u16(key.code)
                            .u8(key.pressed as u8)
                            .u32(key.ch)
                            .u8(key.mods)
                            .done();
                        let _ = self.clients[ci].chan.send(&m, Vec::new());
                    }
                }
                Event::Focus { source: Source::Client { client, surface }, focused, .. } => {
                    if let Some(ci) = self.client_index(client) {
                        let _ = self.clients[ci]
                            .chan
                            .send(&W::new(dp::FOCUS).u32(surface).u8(focused as u8).done(), Vec::new());
                    }
                }
                Event::Close { source: Source::Client { client, surface }, .. } => {
                    if let Some(ci) = self.client_index(client) {
                        let _ = self.clients[ci].chan.send(&W::new(dp::CLOSE).u32(surface).done(), Vec::new());
                    }
                }
                Event::Resize { window, source: Source::Client { client, surface }, w, h } => {
                    let Some(ci) = self.client_index(client) else { continue };
                    let Some((vmo, map)) = alloc_buffer(w, h) else { continue };
                    let Ok(dup) = vmo.0.dup_same() else { continue };
                    let content =
                        Content { w, h, pixels: Pixels::Shared { ptr: map.ptr as *const u32, len: (w * h) as usize } };
                    self.desk.set_content(window, content);
                    if let Some(s) = self.clients[ci].surfaces.iter_mut().find(|s| s.id == surface) {
                        // The old mapping is unmapped here; the desktop already points at the new one.
                        *s = SurfaceBuf { id: surface, window, w, h, vmo, map };
                    }
                    let _ = self.clients[ci]
                        .chan
                        .send(&W::new(dp::RESIZE).u32(surface).u32(w as u32).u32(h as u32).done(), alloc::vec![dup]);
                }
                Event::Placed { window, rect, placement, minimized } => {
                    let title = self.desk.window(window).map(|w| w.title.clone()).unwrap_or_default();
                    println!(
                        "prism: window '{}' x={} y={} w={} h={} placement={:?} minimized={}",
                        title, rect.x, rect.y, rect.w, rect.h, placement, minimized
                    );
                }
                _ => {}
            }
        }
    }
}

fn main(mut s: Startup) -> i64 {
    let fb_vmo = Vmo(s.take(0));
    let input_chan = Channel(s.take(1));
    let ctl = Channel(s.take(2));
    let info = lumen_rt::sys_info().framebuffer;
    let (w, h) = (info.width as i32, info.height as i32);
    let Ok(fbmap) = fb_vmo.map(true) else {
        println!("prism: cannot map framebuffer");
        return 1;
    };
    let fb = fbmap.leak().as_mut_ptr() as *mut u32;
    let bgr = info.format == lumen_rt::lumen_abi::PixelFormat::Bgrx;
    let stride = info.stride as i32;
    let test_mode = lumen_rt::cmdline_has("test");

    let t0 = lumen_rt::clock_ms();
    let mut desk = Desktop::new(w, h);
    // Animations need many frames; under software emulation (tests) settle instantly instead.
    desk.animations = !test_mode;
    desk.add_demo(Kind::Notes, Rect::new(120, 40, 420, 220));
    desk.add_demo(Kind::GlassLab, Rect::new(820, 40, 400, 300));
    desk.add_demo(Kind::About, Rect::new(800, 370, 420, 280));
    let mut srv = Server { desk, clients: Vec::new(), next_client: 0, next_surface: 0 };
    let clock_us = || lumen_rt::clock_ms() * 1000;
    let present = |desk: &Desktop, rects: &[Rect]| {
        for r in rects {
            // SAFETY: the framebuffer mapping covers stride × height pixels; the screen canvas matches.
            unsafe { lumen_glass::present(desk.screen(), fb, stride, bgr, *r) };
        }
    };
    let rects = srv.desk.render(&clock_us);
    present(&srv.desk, &rects);
    srv.handle_events();
    println!(
        "prism: desktop up {}x{}; first frame {} ms; {} glass caches built; animations {}",
        w,
        h,
        lumen_rt::clock_ms() - t0,
        srv.desk.stats.caches_rebuilt,
        if srv.desk.animations { "on" } else { "off (test mode)" }
    );

    let mut last_tick = lumen_rt::clock_ms();
    let mut last_icons: Vec<(u32, Rect)> = Vec::new();
    loop {
        let animating = srv.desk.tick(lumen_rt::clock_ms());
        let mut items = alloc::vec![
            WaitItem { handle: input_chan.0.raw(), signals: SIG_READABLE, ..Default::default() },
            WaitItem { handle: ctl.0.raw(), signals: SIG_READABLE, ..Default::default() },
        ];
        for c in &srv.clients {
            items.push(WaitItem {
                handle: c.chan.0.raw(),
                signals: SIG_READABLE | SIG_PEER_CLOSED,
                ..Default::default()
            });
        }
        let deadline = if animating { deadline_after(16) } else { deadline_after(1000) };
        let _ = lumen_rt::wait_many(&mut items, deadline);

        while let Ok(m) = ctl.try_recv() {
            if m.data.first() == Some(&NEW_CLIENT) {
                for h in m.handles {
                    srv.next_client += 1;
                    let id = srv.next_client;
                    srv.clients.push(Client { id, chan: Channel(h), surfaces: Vec::new() });
                }
            }
        }
        while let Ok(m) = input_chan.try_recv() {
            match input::decode(&m.data) {
                Some(InputEvent::Key(k)) => srv.desk.key(k),
                Some(InputEvent::Pointer(p)) => {
                    let was = srv.desk.cursor();
                    srv.desk.pointer(p.dx as i32, p.dy as i32, p.buttons);
                    if p.buttons & 1 != 0 && was == srv.desk.cursor() {
                        let (x, y) = srv.desk.cursor();
                        println!("prism: button down at {},{}", x, y);
                    }
                }
                None => {}
            }
        }
        let mut ci = 0;
        while ci < srv.clients.len() {
            let mut gone = false;
            loop {
                match srv.clients[ci].chan.try_recv() {
                    Ok(m) => srv.client_msg(ci, &m.data),
                    Err(e) if e == lumen_rt::Error::PEER_CLOSED => {
                        gone = true;
                        break;
                    }
                    Err(_) => break,
                }
            }
            if gone {
                srv.drop_client(ci);
            } else {
                ci += 1;
            }
        }
        srv.handle_events();
        let icons: Vec<(u32, Rect)> = srv.desk.taskbar_icons().to_vec();
        if icons != last_icons {
            for (id, r) in &icons {
                let t = srv.desk.window(*id).map_or("start", |w| w.title.as_str());
                println!("prism: taskbar icon '{}' x={} y={} w={} h={}", t, r.x, r.y, r.w, r.h);
            }
            last_icons = icons;
        }
        let now = lumen_rt::clock_ms();
        if now - last_tick >= 1000 {
            last_tick = now;
            if srv.desk.cursor() == (-1, -1) {
                println!("prism: alive");
            }
        }
        let t = lumen_rt::clock_ms();
        let rects = srv.desk.render(&clock_us);
        present(&srv.desk, &rects);
        if srv.desk.stats.last_rebuilds > 0 {
            println!(
                "prism: frame {} rebuilt {} glass cache(s), {} px, {} ms",
                srv.desk.stats.frames,
                srv.desk.stats.last_rebuilds,
                srv.desk.stats.last_pixels,
                lumen_rt::clock_ms() - t
            );
        }
        srv.handle_events();
        let _ = content_rect;
    }
}
