//! lsh: the Lumen shell. Built-in commands over the filesystem and init protocols.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use lumen_proto::fs as p;
use lumen_proto::{R, W, console, init as ctl};
use lumen_rt::{Channel, Startup};

mod pkg;
mod update;

lumen_rt::entry!(main);

const HELP: &str = "\
Lumen shell (lsh). Commands:
  help                      this list
  echo TEXT...              print text
  ls [PATH]                 list a directory
  cat PATH                  print a file
  write PATH TEXT...        replace a file's contents
  append PATH TEXT...       append a line to a file
  mkdir PATH | rm PATH | mv FROM TO | stat PATH | truncate PATH SIZE
  cd [PATH] | pwd
  snap create|list|rollback|delete [NAME]   Strata snapshots (read old versions at /.snap/NAME)
  df                        space usage      fsck     consistency check
  stress N                  write N checksummed files to /stress   verify-stress   check them
  ps                        processes        crash blk   kill the disk drivers (init restarts them)
  uptime | mem | clear | poweroff
  pkg verify|install FILE   signed app packages (.lpk)   pkg list | remove NAME | rollback NAME
  open APP                  launch an app (built-in or installed)
  update status | apply FILE | rollback     signed A/B system updates
  win FILE.exe [ARGS]       run a Windows PE32+ console program (kernel32 subset)
  linux FILE [ARGS]         run a static x86_64 Linux program (Linux personality v0)";

struct Shell {
    con: Channel,
    fs: Channel,
    init: Channel,
    cwd: String,
}

fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

impl Shell {
    fn out(&self, s: &str) {
        let _ = self.con.send(&W::new(console::OUTPUT).str(s).done(), Vec::new());
    }

    fn abs(&self, path: &str) -> String {
        let joined = if path.starts_with('/') {
            path.to_string()
        } else if self.cwd == "/" {
            format!("/{path}")
        } else {
            format!("{}/{path}", self.cwd)
        };
        let mut parts: Vec<&str> = Vec::new();
        for c in joined.split('/') {
            match c {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                c => parts.push(c),
            }
        }
        format!("/{}", parts.join("/"))
    }

    fn fs_call(&self, req: Vec<u8>) -> Result<Vec<u8>, String> {
        let m = self.fs.call(&req, Vec::new()).map_err(|e| format!("file server: {e}"))?;
        p::result(&m.data)?;
        Ok(m.data)
    }

    fn simple(&self, op: u8, path: &str) -> Result<(), String> {
        self.fs_call(W::new(op).str(path).done()).map(|_| ())
    }

    fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        let st = self.fs_call(W::new(p::STAT).str(path).done())?;
        let mut r = p::result(&st).unwrap();
        if r.u8() == Some(1) {
            return Err(format!("{path}: is a directory"));
        }
        let size = r.u64().unwrap_or(0);
        let mut out = Vec::new();
        while (out.len() as u64) < size {
            let d = self.fs_call(W::new(p::READ).str(path).u64(out.len() as u64).u32(60_000).done())?;
            let mut r = p::result(&d).unwrap();
            let chunk = r.bytes().unwrap_or(&[]);
            if chunk.is_empty() {
                break;
            }
            out.extend_from_slice(chunk);
        }
        Ok(out)
    }

    fn init_call(&self, req: Vec<u8>) -> Result<String, String> {
        let m = self.init.call(&req, Vec::new()).map_err(|e| format!("init: {e}"))?;
        let mut r = R::new(&m.data);
        let ok = r.u8() == Some(ctl::OK);
        let s = r.string().unwrap_or_default();
        if ok { Ok(s) } else { Err(s) }
    }

    fn run(&mut self, line: &str) -> Result<String, String> {
        let args: Vec<&str> = line.split_whitespace().collect();
        let Some(&cmd) = args.first() else { return Ok(String::new()) };
        let arg = |i: usize| args.get(i).copied().ok_or_else(|| format!("{cmd}: missing argument (see help)"));
        let rest = |i: usize| line.splitn(i + 1, char::is_whitespace).nth(i).unwrap_or("").trim().to_string();
        match cmd {
            "help" => Ok(HELP.into()),
            "echo" => Ok(rest(1)),
            "pwd" => Ok(self.cwd.clone()),
            "cd" => {
                let target = self.abs(args.get(1).copied().unwrap_or("/"));
                let st = self.fs_call(W::new(p::STAT).str(&target).done())?;
                if p::result(&st).unwrap().u8() != Some(1) {
                    return Err(format!("cd: {target}: not a directory"));
                }
                self.cwd = target;
                Ok(String::new())
            }
            "ls" => {
                let path = self.abs(args.get(1).copied().unwrap_or("."));
                let d = self.fs_call(W::new(p::READ_DIR).str(&path).done())?;
                let mut e = p::decode_entries(&d).ok_or("ls: bad reply")?;
                e.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
                Ok(e.iter()
                    .map(|e| if e.is_dir { format!("{}/", e.name) } else { format!("{:<28} {:>9}", e.name, e.size) })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            "cat" => {
                let d = self.read_file(&self.abs(arg(1)?))?;
                Ok(String::from_utf8_lossy(&d).trim_end_matches('\n').into())
            }
            "write" | "append" => {
                let path = self.abs(arg(1)?);
                let mut text = rest(2);
                text.push('\n');
                let op = if cmd == "write" { p::WRITE_FILE } else { p::APPEND };
                self.fs_call(W::new(op).str(&path).bytes(text.as_bytes()).done())?;
                Ok(format!("{} {} bytes to {path}", if cmd == "write" { "wrote" } else { "appended" }, text.len()))
            }
            "mkdir" => self.simple(p::MKDIR, &self.abs(arg(1)?)).map(|_| String::new()),
            "rm" => self.simple(p::REMOVE, &self.abs(arg(1)?)).map(|_| String::new()),
            "mv" => {
                let (a, b) = (self.abs(arg(1)?), self.abs(arg(2)?));
                self.fs_call(W::new(p::RENAME).str(&a).str(&b).done()).map(|_| String::new())
            }
            "truncate" => {
                let path = self.abs(arg(1)?);
                let n: u64 = arg(2)?.parse().map_err(|_| "truncate: bad size")?;
                self.fs_call(W::new(p::TRUNCATE).str(&path).u64(n).done()).map(|_| String::new())
            }
            "stat" => {
                let path = self.abs(arg(1)?);
                let d = self.fs_call(W::new(p::STAT).str(&path).done())?;
                let mut r = p::result(&d).unwrap();
                let (dir, size, mtime) = (r.u8() == Some(1), r.u64().unwrap_or(0), r.u64().unwrap_or(0));
                Ok(format!(
                    "{path}: {} {} bytes, modified at {} ms",
                    if dir { "directory" } else { "file" },
                    size,
                    mtime
                ))
            }
            "snap" => match (args.get(1).copied(), args.get(2).copied()) {
                (Some("list"), _) | (None, _) => {
                    let d = self.fs_call(W::new(p::SNAP_LIST).done())?;
                    let mut r = p::result(&d).unwrap();
                    let n = r.u32().unwrap_or(0);
                    let mut s = format!("{n} snapshot(s)");
                    for _ in 0..n {
                        let name = r.string().unwrap_or_default();
                        s += &format!("\n  {name:<20} generation {}", r.u64().unwrap_or(0));
                    }
                    Ok(s)
                }
                (Some(op @ ("create" | "rollback" | "delete")), Some(name)) => {
                    let code = match op {
                        "create" => p::SNAP_CREATE,
                        "rollback" => p::SNAP_ROLLBACK,
                        _ => p::SNAP_DELETE,
                    };
                    self.fs_call(W::new(code).str(name).done())?;
                    Ok(format!("snapshot {name}: {op} ok"))
                }
                _ => Err("usage: snap create|list|rollback|delete NAME".into()),
            },
            "df" => {
                let d = self.fs_call(W::new(p::STATFS).done())?;
                let mut r = p::result(&d).unwrap();
                let (total, free, generation, snaps) =
                    (r.u64().unwrap_or(0), r.u64().unwrap_or(0), r.u64().unwrap_or(0), r.u64().unwrap_or(0));
                Ok(format!(
                    "/ (strata): {} KiB total, {} KiB used, {} KiB free; generation {generation}; {snaps} snapshot(s)",
                    total * 4,
                    (total - free) * 4,
                    free * 4
                ))
            }
            "fsck" => {
                let d = self.fs_call(W::new(p::FSCK).done())?;
                let mut r = p::result(&d).unwrap();
                let (generation, files, dirs, live, used, fallback) =
                    (r.u64(), r.u64(), r.u64(), r.u64(), r.u64(), r.u8());
                let n = r.u32().unwrap_or(0);
                let mut s = format!(
                    "fsck: generation {}, {} files, {} dirs, {} live blocks, {} allocated, fallback superblock {}: {}",
                    generation.unwrap_or(0),
                    files.unwrap_or(0),
                    dirs.unwrap_or(0),
                    live.unwrap_or(0),
                    used.unwrap_or(0),
                    if fallback == Some(1) { "valid" } else { "absent" },
                    if n == 0 { "clean".to_string() } else { format!("{n} ERROR(S)") }
                );
                for _ in 0..n {
                    s += &format!("\n  {}", r.string().unwrap_or_default());
                }
                Ok(s)
            }
            "stress" => {
                let n: u32 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(50);
                let _ = self.simple(p::MKDIR, "/stress");
                let t0 = lumen_rt::clock_ms();
                for i in 0..n {
                    let generation = lumen_rt::clock_ms();
                    let len = 2000 + (i as usize * 997) % 9000;
                    let mut body: Vec<u8> =
                        (0..len).map(|k| (k as u64 ^ generation ^ i as u64).wrapping_mul(31) as u8).collect();
                    let sum = fnv(&body);
                    body.extend_from_slice(format!("\nlumen-stress {i} {generation} {sum:016x}\n").as_bytes());
                    self.fs_call(W::new(p::WRITE_FILE).str(&format!("/stress/f{}", i % 16)).bytes(&body).done())?;
                    if i % 10 == 9 {
                        self.out(&format!("stress: {} files written", i + 1));
                    }
                }
                Ok(format!("stress: {n} writes in {} ms", lumen_rt::clock_ms() - t0))
            }
            "verify-stress" => {
                let d = self.fs_call(W::new(p::READ_DIR).str("/stress").done())?;
                let entries = p::decode_entries(&d).ok_or("bad reply")?;
                let mut bad = 0;
                for e in &entries {
                    let data = self.read_file(&format!("/stress/{}", e.name))?;
                    let text = String::from_utf8_lossy(&data);
                    let tail = text.trim_end().rsplit('\n').next().unwrap_or("");
                    let ok = tail.starts_with("lumen-stress ") && {
                        let sum = tail.rsplit(' ').next().unwrap_or("");
                        let body_len = data.len() - tail.len() - 2;
                        format!("{:016x}", fnv(&data[..body_len])) == sum
                    };
                    if !ok {
                        bad += 1;
                    }
                }
                if bad == 0 {
                    Ok(format!("verify-stress: {} files intact", entries.len()))
                } else {
                    Err(format!("verify-stress: {bad} CORRUPT file(s)"))
                }
            }
            "ps" => self.init_call(W::new(ctl::PS).done()),
            "crash" => self.init_call(W::new(ctl::CRASH).str(arg(1)?).done()),
            "poweroff" => self.init_call(W::new(ctl::POWEROFF).done()),
            "uptime" => {
                let i = lumen_rt::sys_info();
                Ok(format!(
                    "up {}.{:03} s, {} processes, {} threads, {} context switches, {} syscalls, {} device interrupts",
                    i.uptime_ms / 1000,
                    i.uptime_ms % 1000,
                    i.processes,
                    i.threads,
                    i.context_switches,
                    i.syscalls,
                    i.irqs
                ))
            }
            "mem" => {
                let i = lumen_rt::sys_info();
                Ok(format!("memory: {} MiB free of {} MiB", i.mem_free_pages * 4 / 1024, i.mem_total_pages * 4 / 1024))
            }
            "clear" => {
                let _ = self.con.send(&[console::CLEAR], Vec::new());
                Ok(String::new())
            }
            "pkg" => self.pkg(&args),
            "update" => self.update(&args),
            "win" | "linux" => {
                let path = self.abs(arg(1)?);
                let (mine, theirs) = Channel::create().map_err(|e| format!("{e}"))?;
                let req = W::new(ctl::SPAWN).str(cmd).str(&path).str(&rest(2)).done();
                let m = self.init.call(&req, alloc::vec![theirs.0]).map_err(|e| format!("init: {e}"))?;
                let mut r = R::new(&m.data);
                if r.u8() != Some(ctl::OK) {
                    return Err(r.string().unwrap_or_default());
                }
                // Relay output until the program exits (its end of the channel closes).
                let deadline = lumen_rt::deadline_after(120_000);
                let mut pending = Vec::new();
                while let Ok(m) = mine.recv_until(deadline) {
                    pending.extend_from_slice(&m.data);
                    while let Some(i) = pending.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=i).collect();
                        self.out(String::from_utf8_lossy(&line[..line.len() - 1]).as_ref());
                    }
                }
                if !pending.is_empty() {
                    self.out(String::from_utf8_lossy(&pending).as_ref());
                }
                Ok(String::new())
            }
            "open" => self.init_call(W::new(ctl::LAUNCH).str(arg(1)?).str(&rest(2)).done()),
            other => Err(format!("{other}: command not found (try help)")),
        }
    }
}

fn main(mut s: Startup) -> i64 {
    let mut sh = Shell { con: Channel(s.take(0)), fs: Channel(s.take(1)), init: Channel(s.take(2)), cwd: "/".into() };
    if let Ok(motd) = sh.read_file("/etc/motd") {
        sh.out(String::from_utf8_lossy(&motd).trim_end());
    }
    loop {
        let prompt = if sh.cwd == "/" { "lumen$ ".to_string() } else { format!("lumen:{}$ ", sh.cwd) };
        if sh.con.send(&W::new(console::PROMPT).str(&prompt).done(), Vec::new()).is_err() {
            return 0;
        }
        let Ok(m) = sh.con.recv() else { return 0 };
        let mut r = R::new(&m.data);
        if r.u8() != Some(console::LINE) {
            continue;
        }
        let line = r.string().unwrap_or_default();
        match sh.run(line.trim()) {
            Ok(out) if !out.is_empty() => sh.out(&out),
            Ok(_) => {}
            Err(e) => sh.out(&format!("error: {e}")),
        }
    }
}
