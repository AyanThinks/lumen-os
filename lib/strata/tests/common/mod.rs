//! Shared test helpers: deterministic RNG, a power-cut simulating device, and an independent
//! reference model of filesystem semantics.
#![allow(dead_code)]

use std::collections::BTreeMap;

use lumen_strata::{BS, Block, BlockDevice, Fs, Kind};

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
}

/// Device whose writes are volatile until `flush`, and which can lose power after N writes.
pub struct SimDev {
    pub persistent: Vec<Box<Block>>,
    pub log: Vec<(u64, Box<Block>)>,
    pub budget: Option<u64>,
    pub dead: bool,
    pub writes: u64,
}

impl SimDev {
    pub fn new(blocks: usize) -> SimDev {
        SimDev {
            persistent: (0..blocks).map(|_| Box::new([0u8; BS])).collect(),
            log: vec![],
            budget: None,
            dead: false,
            writes: 0,
        }
    }
    /// Power cut: each unflushed write independently survives, vanishes, or lands as garbage.
    pub fn power_cut(self, rng: &mut Rng) -> SimDev {
        let mut p = self.persistent;
        for (b, data) in self.log {
            match rng.below(100) {
                0..=44 => p[b as usize] = data,
                45..=94 => {}
                _ => {
                    let mut g = Box::new([0u8; BS]);
                    for x in g.iter_mut() {
                        *x = rng.next() as u8;
                    }
                    p[b as usize] = g;
                }
            }
        }
        SimDev { persistent: p, log: vec![], budget: None, dead: false, writes: 0 }
    }
}

impl BlockDevice for SimDev {
    fn block_count(&self) -> u64 {
        self.persistent.len() as u64
    }
    fn read(&mut self, block: u64, buf: &mut Block) -> Result<(), ()> {
        if let Some((_, d)) = self.log.iter().rev().find(|(b, _)| *b == block) {
            buf.copy_from_slice(d.as_ref());
        } else {
            buf.copy_from_slice(self.persistent.get(block as usize).ok_or(())?.as_ref());
        }
        Ok(())
    }
    fn write(&mut self, block: u64, buf: &Block) -> Result<(), ()> {
        if self.dead {
            return Err(());
        }
        if let Some(b) = self.budget.as_mut() {
            if *b == 0 {
                self.dead = true;
                return Err(());
            }
            *b -= 1;
        }
        self.writes += 1;
        self.log.push((block, Box::new(*buf)));
        Ok(())
    }
    fn flush(&mut self) -> Result<(), ()> {
        if self.dead {
            return Err(());
        }
        for (b, d) in self.log.drain(..) {
            self.persistent[b as usize] = d;
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Node {
    Dir,
    File(Vec<u8>),
}

/// Independent reference model (no shared code with Strata).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Model {
    pub tree: BTreeMap<String, Node>,
    pub snaps: BTreeMap<String, BTreeMap<String, Node>>,
}

fn parent(p: &str) -> String {
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].into(),
    }
}

impl Model {
    fn is_dir(&self, p: &str) -> bool {
        p == "/" || self.tree.get(p) == Some(&Node::Dir)
    }
    fn children(&self, p: &str) -> Vec<String> {
        let pre = if p == "/" { "/".to_string() } else { format!("{p}/") };
        self.tree.keys().filter(|k| k.starts_with(&pre) && !k[pre.len()..].contains('/')).cloned().collect()
    }
    pub fn apply(&mut self, op: &Op) -> bool {
        match op {
            Op::WriteFile(p, d) => {
                if !self.is_dir(&parent(p)) || self.is_dir(p) {
                    return false;
                }
                self.tree.insert(p.clone(), Node::File(d.clone()));
            }
            Op::WriteAt(p, off, d) => match self.tree.get_mut(p) {
                Some(Node::File(c)) => {
                    let end = *off as usize + d.len();
                    if c.len() < end {
                        c.resize(end, 0);
                    }
                    c[*off as usize..end].copy_from_slice(d);
                }
                _ => return false,
            },
            Op::Truncate(p, n) => match self.tree.get_mut(p) {
                Some(Node::File(c)) => c.resize(*n as usize, 0),
                _ => return false,
            },
            Op::Mkdir(p) => {
                if !self.is_dir(&parent(p)) || self.tree.contains_key(p) {
                    return false;
                }
                self.tree.insert(p.clone(), Node::Dir);
            }
            Op::Remove(p) => match self.tree.get(p) {
                None => return false,
                Some(Node::Dir) if !self.children(p).is_empty() => return false,
                _ => {
                    self.tree.remove(p);
                }
            },
            Op::Rename(f, t) => {
                if !self.tree.contains_key(f) || t.starts_with(&format!("{f}/")) || !self.is_dir(&parent(t)) {
                    return false;
                }
                if f == t {
                    return true;
                }
                match (self.tree.get(f), self.tree.get(t)) {
                    (_, None) => {}
                    (Some(Node::File(_)), Some(Node::File(_))) => {}
                    (Some(Node::Dir), Some(Node::Dir)) if self.children(t).is_empty() => {}
                    _ => return false,
                }
                self.tree.remove(t);
                let pre = format!("{f}/");
                let moved: Vec<(String, Node)> = self
                    .tree
                    .iter()
                    .filter(|(k, _)| *k == f || k.starts_with(&pre))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                for (k, _) in &moved {
                    self.tree.remove(k);
                }
                for (k, v) in moved {
                    self.tree.insert(format!("{t}{}", &k[f.len()..]), v);
                }
            }
            Op::SnapCreate(n) => {
                if self.snaps.contains_key(n) {
                    return false;
                }
                self.snaps.insert(n.clone(), self.tree.clone());
            }
            Op::SnapDelete(n) => {
                if self.snaps.remove(n).is_none() {
                    return false;
                }
            }
            Op::SnapRollback(n) => match self.snaps.get(n) {
                Some(s) => self.tree = s.clone(),
                None => return false,
            },
        }
        true
    }
}

#[derive(Clone, Debug)]
pub enum Op {
    WriteFile(String, Vec<u8>),
    WriteAt(String, u64, Vec<u8>),
    Truncate(String, u64),
    Mkdir(String),
    Remove(String),
    Rename(String, String),
    SnapCreate(String),
    SnapDelete(String),
    SnapRollback(String),
}

pub fn content(rng: &mut Rng) -> Vec<u8> {
    let len = match rng.below(20) {
        0 => 0,
        1..=9 => rng.below(4000),
        10..=17 => 4000 + rng.below(20_000),
        _ => 520_000 + rng.below(80_000), // > 128 blocks: two-level data tree
    } as usize;
    let seed = rng.next() as u8;
    (0..len).map(|i| seed.wrapping_add((i * 7 + i / 4096) as u8)).collect()
}

pub fn random_op(rng: &mut Rng) -> Op {
    const PATHS: [&str; 10] = ["/a", "/b", "/c", "/d", "/d/x", "/d/y", "/e", "/e/z", "/e/z/w", "/d/e"];
    let p = || 0;
    let _ = p;
    let path = rng.pick(&PATHS).to_string();
    match rng.below(100) {
        0..=29 => Op::WriteFile(path, content(rng)),
        30..=41 => {
            let off = rng.below(30_000);
            let len = rng.below(9000) as usize;
            Op::WriteAt(path, off, (0..len).map(|i| (i as u8) ^ 0x5A).collect())
        }
        42..=49 => Op::Truncate(path, rng.below(25_000)),
        50..=63 => Op::Mkdir(path),
        64..=75 => Op::Remove(path),
        76..=87 => Op::Rename(path, rng.pick(&PATHS).to_string()),
        88..=93 => Op::SnapCreate(format!("s{}", rng.below(3))),
        94..=96 => Op::SnapDelete(format!("s{}", rng.below(3))),
        _ => Op::SnapRollback(format!("s{}", rng.below(3))),
    }
}

pub fn run_op<D: BlockDevice>(fs: &mut Fs<D>, op: &Op) -> lumen_strata::Result<()> {
    match op {
        Op::WriteFile(p, d) => fs.write_file(p, d),
        Op::WriteAt(p, off, d) => fs.write(p, *off, d),
        Op::Truncate(p, n) => fs.truncate(p, *n),
        Op::Mkdir(p) => fs.mkdir(p),
        Op::Remove(p) => fs.remove(p),
        Op::Rename(f, t) => fs.rename(f, t),
        Op::SnapCreate(n) => fs.snapshot_create(n),
        Op::SnapDelete(n) => fs.snapshot_delete(n),
        Op::SnapRollback(n) => fs.snapshot_rollback(n),
    }
}

fn dump_tree<D: BlockDevice>(fs: &mut Fs<D>, base: &str, prefix: &str, out: &mut BTreeMap<String, Node>) {
    let entries = fs.read_dir(if base.is_empty() { "/" } else { base }).expect("read_dir");
    for e in entries {
        if base.is_empty() && e.name == ".snap" {
            continue;
        }
        let full = format!("{base}/{}", e.name);
        let key = format!("{prefix}/{}", e.name);
        match e.kind {
            Kind::Dir => {
                out.insert(key.clone(), Node::Dir);
                dump_tree(fs, &full, &key, out);
            }
            Kind::File => {
                out.insert(key, Node::File(fs.read_file(&full).expect("read_file")));
            }
        }
    }
}

/// Read the whole visible state (live tree + every snapshot) back into a Model.
pub fn dump<D: BlockDevice>(fs: &mut Fs<D>) -> Model {
    let mut m = Model::default();
    dump_tree(fs, "", "", &mut m.tree);
    let names: Vec<String> = fs.snapshots().iter().map(|s| s.name.clone()).collect();
    for n in names {
        let mut t = BTreeMap::new();
        dump_tree(fs, &format!("/.snap/{n}"), "", &mut t);
        m.snaps.insert(n, t);
    }
    m
}
