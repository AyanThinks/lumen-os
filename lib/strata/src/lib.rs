//! # Strata v0 — copy-on-write filesystem core
//!
//! `no_std + alloc`. Runs inside the Lumen file server (`services/fsd`) and on the host
//! (unit tests, crash torture, `mkfs`).
//!
//! ## On-disk format (block size 4096)
//! * Blocks 0 and 1: **ping-pong superblocks**. Generation `g` is written to slot `g % 2`. Mount
//!   picks the valid one (magic + BLAKE3) with the highest generation, so a torn superblock write
//!   falls back to the previous commit.
//! * Every other block is reached through a 32-byte **block pointer**
//!   `{addr, birth generation, BLAKE3-128 of the block}`. Every read is verified against
//!   its pointer, so corruption is detected rather than returned.
//! * Inode table and file contents are **radix trees** of pointers (fan-out 128). One inode
//!   per block; files ≤ 3968 bytes are stored inline in the inode block.
//! * Directories are files containing `{ino u64, kind u8, len u8, name}` records.
//! * Snapshot table: up to 31 named snapshots `{name, generation, root}`.
//!
//! ## Consistency
//! Nothing reachable from a committed superblock is ever overwritten. A commit writes new blocks,
//! **flush**, writes the superblock, **flush**. Blocks a transaction frees stay reserved until the
//! *next* commit, so the previous superblock stays a valid fallback. A block replaced in the live
//! tree is kept if any snapshot's generation ≥ its birth (the snapshot shares it). Free space is
//! rebuilt by mark-and-sweep at mount and after snapshot delete/rollback, so there is no
//! allocator state on disk to corrupt.
#![no_std]
// Device traits report failure as `Err(())`: the filesystem decides what an I/O error means.
#![allow(clippy::result_unit_err)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

pub const BS: usize = 4096;
pub type Block = [u8; BS];

const FANOUT: usize = 128;
const MAGIC: &[u8; 8] = b"STRATA01";
const VERSION: u32 = 1;
const INODE_HDR: usize = 128;
/// Files up to this size live inside their inode block.
pub const INLINE_MAX: usize = BS - INODE_HDR;
pub const ROOT_INO: u64 = 1;
pub const MAX_NAME: usize = 255;
pub const MAX_SNAPSHOT_NAME: usize = 47;
pub const MAX_SNAPSHOTS: usize = 31;
const CACHE_BLOCKS: usize = 512;
/// Virtual directory exposing snapshots read-only: `/.snap/<name>/...`.
pub const SNAP_DIR: &str = ".snap";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    Corrupt(&'static str),
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    NoSpace,
    InvalidPath,
    TooLarge,
    ReadOnly,
    NoSnapshot,
    TooManySnapshots,
    /// A previous device error left the in-memory state unusable; remount.
    Failed,
}

pub type Result<T> = core::result::Result<T, Error>;

/// A 4 KiB-block device. Writes may be cached by the device until `flush` returns.
pub trait BlockDevice {
    fn block_count(&self) -> u64;
    fn read(&mut self, block: u64, buf: &mut Block) -> core::result::Result<(), ()>;
    fn write(&mut self, block: u64, buf: &Block) -> core::result::Result<(), ()>;
    fn flush(&mut self) -> core::result::Result<(), ()>;
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Ptr {
    pub addr: u64,
    pub birth: u64,
    pub csum: [u8; 16],
}

const NULL: Ptr = Ptr { addr: 0, birth: 0, csum: [0; 16] };

impl Ptr {
    pub fn is_null(&self) -> bool {
        self.addr == 0
    }
    fn encode(&self, o: &mut [u8]) {
        o[0..8].copy_from_slice(&self.addr.to_le_bytes());
        o[8..16].copy_from_slice(&self.birth.to_le_bytes());
        o[16..32].copy_from_slice(&self.csum);
    }
    fn decode(b: &[u8]) -> Ptr {
        Ptr { addr: le64(&b[0..8]), birth: le64(&b[8..16]), csum: b[16..32].try_into().unwrap() }
    }
}

fn le64(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().unwrap())
}
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn csum(b: &Block) -> [u8; 16] {
    blake3::hash(b).as_bytes()[..16].try_into().unwrap()
}

/// Root of a filesystem tree (live state or a snapshot).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Root {
    pub itable: Ptr,
    pub depth: u32,
    pub next_ino: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub name: String,
    pub generation: u64,
    pub root: Root,
}

#[derive(Clone, Debug)]
struct Superblock {
    generation: u64,
    total: u64,
    root: Root,
    snaptab: Ptr,
    snaps: Vec<Snapshot>,
}

impl Superblock {
    fn encode(&self) -> Box<Block> {
        let mut b = Box::new([0u8; BS]);
        b[0..8].copy_from_slice(MAGIC);
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[12..16].copy_from_slice(&(BS as u32).to_le_bytes());
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b[24..32].copy_from_slice(&self.total.to_le_bytes());
        self.root.itable.encode(&mut b[32..64]);
        b[64..68].copy_from_slice(&self.root.depth.to_le_bytes());
        b[72..80].copy_from_slice(&self.root.next_ino.to_le_bytes());
        self.snaptab.encode(&mut b[80..112]);
        let h = blake3::hash(&b[..BS - 32]);
        b[BS - 32..].copy_from_slice(h.as_bytes());
        b
    }
    fn decode(b: &Block) -> Option<Superblock> {
        if &b[0..8] != MAGIC || le32(&b[8..12]) != VERSION || le32(&b[12..16]) != BS as u32 {
            return None;
        }
        if blake3::hash(&b[..BS - 32]).as_bytes() != &b[BS - 32..] {
            return None;
        }
        Some(Superblock {
            generation: le64(&b[16..24]),
            total: le64(&b[24..32]),
            root: Root { itable: Ptr::decode(&b[32..64]), depth: le32(&b[64..68]), next_ino: le64(&b[72..80]) },
            snaptab: Ptr::decode(&b[80..112]),
            snaps: Vec::new(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    File = 1,
    Dir = 2,
}

impl Kind {
    fn from_u8(v: u8) -> Result<Kind> {
        match v {
            1 => Ok(Kind::File),
            2 => Ok(Kind::Dir),
            _ => Err(Error::Corrupt("bad inode kind")),
        }
    }
}

#[derive(Clone)]
struct Inode {
    kind: Kind,
    size: u64,
    mtime: u64,
    /// false: data inline; true: radix tree `data`/`depth`.
    tree: bool,
    depth: u32,
    data: Ptr,
    inline: Vec<u8>,
}

impl Inode {
    fn new(kind: Kind, mtime: u64) -> Inode {
        Inode { kind, size: 0, mtime, tree: false, depth: 0, data: NULL, inline: Vec::new() }
    }
    fn encode(&self) -> Box<Block> {
        let mut b = Box::new([0u8; BS]);
        b[0] = self.kind as u8;
        b[1] = self.tree as u8;
        b[8..16].copy_from_slice(&self.size.to_le_bytes());
        b[16..24].copy_from_slice(&self.mtime.to_le_bytes());
        b[24..28].copy_from_slice(&self.depth.to_le_bytes());
        self.data.encode(&mut b[32..64]);
        b[64..66].copy_from_slice(&(self.inline.len() as u16).to_le_bytes());
        b[INODE_HDR..INODE_HDR + self.inline.len()].copy_from_slice(&self.inline);
        b
    }
    fn decode(b: &Block) -> Result<Inode> {
        let kind = Kind::from_u8(b[0])?;
        let tree = b[1] != 0;
        let n = u16::from_le_bytes([b[64], b[65]]) as usize;
        if n > INLINE_MAX {
            return Err(Error::Corrupt("inline length"));
        }
        let size = le64(&b[8..16]);
        if !tree && size as usize != n {
            return Err(Error::Corrupt("inline size mismatch"));
        }
        Ok(Inode {
            kind,
            size,
            mtime: le64(&b[16..24]),
            tree,
            depth: le32(&b[24..28]),
            data: Ptr::decode(&b[32..64]),
            inline: b[INODE_HDR..INODE_HDR + n].to_vec(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stat {
    pub ino: u64,
    pub kind: Kind,
    pub size: u64,
    pub mtime: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub ino: u64,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default)]
pub struct StatFs {
    pub total_blocks: u64,
    pub free_blocks: u64,
    pub generation: u64,
    pub snapshots: usize,
}

#[derive(Clone, Debug, Default)]
pub struct FsckReport {
    pub generation: u64,
    pub files: u64,
    pub dirs: u64,
    pub blocks_live: u64,
    pub blocks_used_total: u64,
    pub snapshots: usize,
    pub fallback_superblock_valid: bool,
    pub errors: Vec<String>,
}

fn parse_dir(content: &[u8]) -> Result<Vec<DirEntry>> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < content.len() {
        if i + 10 > content.len() {
            return Err(Error::Corrupt("dir record truncated"));
        }
        let ino = le64(&content[i..i + 8]);
        let kind = Kind::from_u8(content[i + 8])?;
        let n = content[i + 9] as usize;
        let name = content.get(i + 10..i + 10 + n).ok_or(Error::Corrupt("dir name truncated"))?;
        let name = core::str::from_utf8(name).map_err(|_| Error::Corrupt("dir name utf8"))?;
        v.push(DirEntry { name: name.to_string(), ino, kind });
        i += 10 + n;
    }
    Ok(v)
}

fn encode_dir(entries: &[DirEntry]) -> Vec<u8> {
    let mut v = Vec::new();
    for e in entries {
        v.extend_from_slice(&e.ino.to_le_bytes());
        v.push(e.kind as u8);
        v.push(e.name.len() as u8);
        v.extend_from_slice(e.name.as_bytes());
    }
    v
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= MAX_NAME && n != "." && n != ".." && !n.contains('/') && !n.contains('\0')
}

fn split_path(path: &str) -> Result<Vec<&str>> {
    if !path.starts_with('/') {
        return Err(Error::InvalidPath);
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| !valid_name(p)) {
        return Err(Error::InvalidPath);
    }
    Ok(parts)
}

const fn cap(depth: u32) -> u64 {
    1u64 << (7 * depth)
}

/// Which tree a path refers to.
enum View {
    Live,
    Snap(Root),
    /// The virtual `/.snap` directory itself.
    SnapDir,
}

pub struct Fs<D: BlockDevice> {
    dev: D,
    total: u64,
    bitmap: Vec<u64>,
    free_count: u64,
    cursor: u64,
    /// Generation being built (committed generation + 1).
    txg: u64,
    live: Root,
    snaps: Vec<Snapshot>,
    snaptab: Ptr,
    cur: Superblock,
    prev: Option<Superblock>,
    /// Freed in this transaction, reserved until the next commit.
    freed_now: Vec<u64>,
    /// Freed in the previous transaction, released at the next commit.
    to_release: Vec<u64>,
    op_freed: Vec<Ptr>,
    op_alloc: Vec<u64>,
    dirty: bool,
    snaps_dirty: bool,
    cache: BTreeMap<u64, Box<Block>>,
    cache_order: VecDeque<u64>,
    failed: bool,
    /// Timestamp recorded as mtime by mutating operations (caller-supplied clock).
    pub clock: u64,
}

impl<D: BlockDevice> Fs<D> {
    // ── construction ────────────────────────────────────────────────────────

    /// Create an empty filesystem (root directory only) on `dev`.
    pub fn format(mut dev: D) -> Result<Fs<D>> {
        let total = dev.block_count();
        if total < 16 {
            return Err(Error::NoSpace);
        }
        let zero = [0u8; BS];
        dev.write(0, &zero).map_err(|_| Error::Io)?;
        dev.write(1, &zero).map_err(|_| Error::Io)?;
        let empty = Superblock { generation: 0, total, root: Root::default(), snaptab: NULL, snaps: Vec::new() };
        let mut fs = Fs::new(dev, total, empty, None);
        fs.op(|fs| {
            let ino = fs.alloc_ino();
            debug_assert_eq!(ino, ROOT_INO);
            let inode = Inode::new(Kind::Dir, 0);
            fs.write_inode(ino, &inode)
        })?;
        fs.commit()?;
        Ok(fs)
    }

    fn new(dev: D, total: u64, cur: Superblock, prev: Option<Superblock>) -> Fs<D> {
        let words = total.div_ceil(64) as usize;
        let mut fs = Fs {
            dev,
            total,
            bitmap: vec![0; words],
            free_count: total,
            cursor: 2,
            txg: cur.generation + 1,
            live: cur.root,
            snaps: cur.snaps.clone(),
            snaptab: cur.snaptab,
            cur,
            prev,
            freed_now: Vec::new(),
            to_release: Vec::new(),
            op_freed: Vec::new(),
            op_alloc: Vec::new(),
            dirty: false,
            snaps_dirty: false,
            cache: BTreeMap::new(),
            cache_order: VecDeque::new(),
            failed: false,
            clock: 0,
        };
        // Bits past the end of the device are permanently "used".
        for b in total..(words as u64 * 64) {
            fs.bitmap[(b / 64) as usize] |= 1 << (b % 64);
        }
        fs.mark(0);
        fs.mark(1);
        fs
    }

    /// Mount: choose the newest valid superblock, load snapshots, rebuild free space.
    pub fn mount(mut dev: D) -> Result<Fs<D>> {
        let mut sbs = Vec::new();
        for slot in 0..2u64 {
            let mut b = Box::new([0u8; BS]);
            dev.read(slot, &mut b).map_err(|_| Error::Io)?;
            if let Some(sb) = Superblock::decode(&b)
                && sb.generation % 2 == slot
                && sb.total <= dev.block_count()
            {
                sbs.push(sb);
            }
        }
        sbs.sort_by_key(|s| core::cmp::Reverse(s.generation));
        let mut it = sbs.into_iter();
        let cur = it.next().ok_or(Error::Corrupt("no valid superblock"))?;
        let prev = it.next();
        let total = cur.total;
        let mut fs = Fs::new(dev, total, cur, prev);
        fs.cur.snaps = fs.load_snaptab(fs.cur.snaptab)?;
        fs.snaps = fs.cur.snaps.clone();
        if let Some(p) = fs.prev.clone() {
            // The fallback superblock is best-effort: a damaged fallback must not block mounting.
            match fs.load_snaptab(p.snaptab) {
                Ok(s) => fs.prev.as_mut().unwrap().snaps = s,
                Err(_) => fs.prev = None,
            }
        }
        fs.sweep()?;
        Ok(fs)
    }

    pub fn into_device(self) -> D {
        self.dev
    }

    pub fn device(&mut self) -> &mut D {
        &mut self.dev
    }

    // ── block layer ─────────────────────────────────────────────────────────

    fn cache_put(&mut self, addr: u64, b: Box<Block>) {
        if self.cache.insert(addr, b).is_none() {
            self.cache_order.push_back(addr);
            if self.cache_order.len() > CACHE_BLOCKS
                && let Some(old) = self.cache_order.pop_front()
            {
                self.cache.remove(&old);
            }
        }
    }

    fn read_ptr(&mut self, p: Ptr) -> Result<Box<Block>> {
        if p.is_null() || p.addr >= self.total {
            return Err(Error::Corrupt("pointer out of range"));
        }
        if let Some(b) = self.cache.get(&p.addr)
            && csum(b) == p.csum
        {
            return Ok(b.clone());
        }
        let mut b = Box::new([0u8; BS]);
        self.dev.read(p.addr, &mut b).map_err(|_| Error::Io)?;
        if csum(&b) != p.csum {
            return Err(Error::Corrupt("checksum mismatch"));
        }
        self.cache_put(p.addr, b.clone());
        Ok(b)
    }

    fn mark(&mut self, b: u64) -> bool {
        let (w, bit) = ((b / 64) as usize, b % 64);
        let was = self.bitmap[w] & (1 << bit) != 0;
        if !was {
            self.bitmap[w] |= 1 << bit;
            self.free_count -= 1;
        }
        !was
    }

    fn unmark(&mut self, b: u64) {
        let (w, bit) = ((b / 64) as usize, b % 64);
        if self.bitmap[w] & (1 << bit) != 0 {
            self.bitmap[w] &= !(1 << bit);
            self.free_count += 1;
        }
    }

    fn alloc(&mut self) -> Result<u64> {
        if self.free_count == 0 {
            return Err(Error::NoSpace);
        }
        for i in 0..self.total {
            let b = 2 + (self.cursor - 2 + i) % (self.total - 2);
            if self.bitmap[(b / 64) as usize] & (1 << (b % 64)) == 0 {
                self.mark(b);
                self.cursor = b + 1;
                if self.cursor >= self.total {
                    self.cursor = 2;
                }
                self.op_alloc.push(b);
                return Ok(b);
            }
        }
        Err(Error::NoSpace)
    }

    fn write_block(&mut self, b: Box<Block>) -> Result<Ptr> {
        let addr = self.alloc()?;
        self.dev.write(addr, &b).map_err(|_| {
            self.failed = true;
            Error::Io
        })?;
        let p = Ptr { addr, birth: self.txg, csum: csum(&b) };
        self.cache_put(addr, b);
        Ok(p)
    }

    fn free(&mut self, p: Ptr) {
        if !p.is_null() {
            self.op_freed.push(p);
        }
    }

    /// Run a mutating operation atomically with respect to in-memory state.
    fn op<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.failed {
            return Err(Error::Failed);
        }
        let saved = (self.live, self.snaps.clone(), self.snaps_dirty);
        self.op_freed.clear();
        self.op_alloc.clear();
        match f(self) {
            Ok(v) => {
                for p in core::mem::take(&mut self.op_freed) {
                    if p.birth == self.txg {
                        self.unmark(p.addr); // never committed: reuse immediately
                    } else if self.snaps.iter().any(|s| s.generation >= p.birth) {
                        // shared with a snapshot: keep
                    } else {
                        self.freed_now.push(p.addr);
                    }
                }
                self.op_alloc.clear();
                self.dirty = true;
                Ok(v)
            }
            Err(e) => {
                (self.live, self.snaps, self.snaps_dirty) = saved;
                for b in core::mem::take(&mut self.op_alloc) {
                    self.unmark(b);
                    self.cache.remove(&b);
                }
                self.op_freed.clear();
                Err(e)
            }
        }
    }

    // ── radix trees ─────────────────────────────────────────────────────────

    fn read_node(&mut self, p: Ptr) -> Result<Box<[Ptr; FANOUT]>> {
        let b = self.read_ptr(p)?;
        let mut n = Box::new([NULL; FANOUT]);
        for (i, e) in n.iter_mut().enumerate() {
            *e = Ptr::decode(&b[i * 32..i * 32 + 32]);
        }
        Ok(n)
    }

    fn write_node(&mut self, n: &[Ptr; FANOUT]) -> Result<Ptr> {
        let mut b = Box::new([0u8; BS]);
        for (i, e) in n.iter().enumerate() {
            e.encode(&mut b[i * 32..i * 32 + 32]);
        }
        self.write_block(b)
    }

    fn tree_get(&mut self, root: Ptr, depth: u32, idx: u64) -> Result<Ptr> {
        if depth > 8 {
            return Err(Error::Corrupt("tree too deep"));
        }
        if idx >= cap(depth) {
            return Ok(NULL);
        }
        let (mut p, mut d) = (root, depth);
        while d > 0 {
            if p.is_null() {
                return Ok(NULL);
            }
            let n = self.read_node(p)?;
            p = n[((idx >> (7 * (d - 1))) & 127) as usize];
            d -= 1;
        }
        Ok(p)
    }

    /// Set leaf `idx` to `leaf` (CoW path). Does not free the previous leaf.
    fn tree_set(&mut self, root: Ptr, depth: u32, idx: u64, leaf: Ptr) -> Result<Ptr> {
        if depth == 0 {
            return Ok(leaf);
        }
        let mut node = if root.is_null() { Box::new([NULL; FANOUT]) } else { self.read_node(root)? };
        let shift = 7 * (depth - 1);
        let slot = ((idx >> shift) & 127) as usize;
        node[slot] = self.tree_set(node[slot], depth - 1, idx & ((1u64 << shift) - 1), leaf)?;
        self.free(root);
        if node.iter().all(Ptr::is_null) {
            return Ok(NULL);
        }
        self.write_node(&node)
    }

    fn tree_grow(&mut self, mut root: Ptr, mut depth: u32, idx: u64) -> Result<(Ptr, u32)> {
        while idx >= cap(depth) {
            if depth >= 6 {
                return Err(Error::TooLarge);
            }
            if !root.is_null() {
                let mut n = [NULL; FANOUT];
                n[0] = root;
                root = self.write_node(&n)?;
            }
            depth += 1;
        }
        Ok((root, depth))
    }

    fn tree_free_all(&mut self, root: Ptr, depth: u32) -> Result<()> {
        if root.is_null() {
            return Ok(());
        }
        if depth > 0 {
            let n = self.read_node(root)?;
            for c in n.iter() {
                self.tree_free_all(*c, depth - 1)?;
            }
        }
        self.free(root);
        Ok(())
    }

    /// Keep only the first `keep` leaves.
    fn tree_trunc(&mut self, root: Ptr, depth: u32, keep: u64) -> Result<Ptr> {
        if root.is_null() {
            return Ok(NULL);
        }
        if keep == 0 {
            self.tree_free_all(root, depth)?;
            return Ok(NULL);
        }
        if keep >= cap(depth) || depth == 0 {
            return Ok(root);
        }
        let mut n = self.read_node(root)?;
        let cc = cap(depth - 1);
        for (slot, child) in n.iter_mut().enumerate() {
            let start = slot as u64 * cc;
            if start >= keep {
                let c = *child;
                *child = NULL;
                self.tree_free_all(c, depth - 1)?;
            } else if keep < start + cc {
                *child = self.tree_trunc(*child, depth - 1, keep - start)?;
            }
        }
        self.free(root);
        if n.iter().all(Ptr::is_null) {
            return Ok(NULL);
        }
        self.write_node(&n)
    }

    // ── inodes ──────────────────────────────────────────────────────────────

    fn alloc_ino(&mut self) -> u64 {
        if self.live.next_ino == 0 {
            self.live.next_ino = ROOT_INO;
        }
        let i = self.live.next_ino;
        self.live.next_ino += 1;
        i
    }

    fn read_inode_in(&mut self, root: &Root, ino: u64) -> Result<Inode> {
        let p = self.tree_get(root.itable, root.depth, ino)?;
        if p.is_null() {
            return Err(Error::NotFound);
        }
        let b = self.read_ptr(p)?;
        Inode::decode(&b)
    }

    fn write_inode(&mut self, ino: u64, inode: &Inode) -> Result<()> {
        let old = self.tree_get(self.live.itable, self.live.depth, ino)?;
        let p = self.write_block(inode.encode())?;
        let (r, d) = self.tree_grow(self.live.itable, self.live.depth, ino)?;
        self.live.itable = self.tree_set(r, d, ino, p)?;
        self.live.depth = d;
        self.free(old);
        Ok(())
    }

    fn delete_inode(&mut self, ino: u64, inode: &Inode) -> Result<()> {
        if inode.tree {
            self.tree_free_all(inode.data, inode.depth)?;
        }
        let old = self.tree_get(self.live.itable, self.live.depth, ino)?;
        self.live.itable = self.tree_set(self.live.itable, self.live.depth, ino, NULL)?;
        self.free(old);
        Ok(())
    }

    fn read_at(&mut self, inode: &Inode, off: u64, buf: &mut [u8]) -> Result<usize> {
        if off >= inode.size {
            return Ok(0);
        }
        let n = ((inode.size - off) as usize).min(buf.len());
        if !inode.tree {
            buf[..n].copy_from_slice(&inode.inline[off as usize..off as usize + n]);
            return Ok(n);
        }
        let mut done = 0;
        while done < n {
            let pos = off + done as u64;
            let (bi, bo) = (pos / BS as u64, (pos % BS as u64) as usize);
            let take = (BS - bo).min(n - done);
            let p = self.tree_get(inode.data, inode.depth, bi)?;
            if p.is_null() {
                buf[done..done + take].fill(0);
            } else {
                let b = self.read_ptr(p)?;
                buf[done..done + take].copy_from_slice(&b[bo..bo + take]);
            }
            done += take;
        }
        Ok(n)
    }

    fn read_all(&mut self, inode: &Inode) -> Result<Vec<u8>> {
        let mut v = vec![0u8; inode.size as usize];
        self.read_at(inode, 0, &mut v)?;
        Ok(v)
    }

    fn make_tree(&mut self, inode: &mut Inode) -> Result<()> {
        if inode.tree {
            return Ok(());
        }
        let data = core::mem::take(&mut inode.inline);
        inode.tree = true;
        inode.depth = 0;
        inode.data = NULL;
        if !data.is_empty() {
            let mut b = Box::new([0u8; BS]);
            b[..data.len()].copy_from_slice(&data);
            inode.data = self.write_block(b)?;
        }
        Ok(())
    }

    fn write_at(&mut self, inode: &mut Inode, off: u64, data: &[u8]) -> Result<()> {
        let end = off.checked_add(data.len() as u64).ok_or(Error::TooLarge)?;
        if end > cap(5) * BS as u64 {
            return Err(Error::TooLarge);
        }
        if !inode.tree && end as usize <= INLINE_MAX {
            if inode.inline.len() < end as usize {
                inode.inline.resize(end as usize, 0);
            }
            inode.inline[off as usize..end as usize].copy_from_slice(data);
            inode.size = inode.size.max(end);
            return Ok(());
        }
        self.make_tree(inode)?;
        let mut done = 0;
        while done < data.len() {
            let pos = off + done as u64;
            let (bi, bo) = (pos / BS as u64, (pos % BS as u64) as usize);
            let take = (BS - bo).min(data.len() - done);
            let (r, d) = self.tree_grow(inode.data, inode.depth, bi)?;
            inode.data = r;
            inode.depth = d;
            let old = self.tree_get(inode.data, inode.depth, bi)?;
            let mut b = if old.is_null() || take == BS { Box::new([0u8; BS]) } else { self.read_ptr(old)? };
            b[bo..bo + take].copy_from_slice(&data[done..done + take]);
            let p = self.write_block(b)?;
            inode.data = self.tree_set(inode.data, inode.depth, bi, p)?;
            self.free(old);
            done += take;
        }
        inode.size = inode.size.max(end);
        Ok(())
    }

    fn truncate_inode(&mut self, inode: &mut Inode, size: u64) -> Result<()> {
        if size > cap(5) * BS as u64 {
            return Err(Error::TooLarge);
        }
        if !inode.tree {
            if size as usize <= INLINE_MAX {
                inode.inline.resize(size as usize, 0);
                inode.size = size;
                return Ok(());
            }
            self.make_tree(inode)?;
        }
        if size < inode.size {
            if size as usize <= INLINE_MAX {
                // Shrink back to inline.
                let mut v = vec![0u8; size as usize];
                self.read_at(inode, 0, &mut v)?;
                self.tree_free_all(inode.data, inode.depth)?;
                *inode = Inode { inline: v, size, tree: false, depth: 0, data: NULL, ..inode.clone() };
                return Ok(());
            }
            let keep = size.div_ceil(BS as u64);
            inode.data = self.tree_trunc(inode.data, inode.depth, keep)?;
            // Zero the tail of the last kept block so a later extension reads zeros.
            let tail = (size % BS as u64) as usize;
            if tail != 0 {
                let bi = size / BS as u64;
                let old = self.tree_get(inode.data, inode.depth, bi)?;
                if !old.is_null() {
                    let mut b = self.read_ptr(old)?;
                    b[tail..].fill(0);
                    let p = self.write_block(b)?;
                    inode.data = self.tree_set(inode.data, inode.depth, bi, p)?;
                    self.free(old);
                }
            }
        }
        inode.size = size;
        Ok(())
    }

    // ── paths ───────────────────────────────────────────────────────────────

    fn view<'a>(&self, parts: &'a [&'a str]) -> Result<(View, &'a [&'a str])> {
        if parts.first() == Some(&SNAP_DIR) {
            return match parts.get(1) {
                None => Ok((View::SnapDir, &[])),
                Some(name) => {
                    let s = self.snaps.iter().find(|s| s.name == *name).ok_or(Error::NotFound)?;
                    Ok((View::Snap(s.root), &parts[2..]))
                }
            };
        }
        Ok((View::Live, parts))
    }

    fn lookup_in(&mut self, root: &Root, parts: &[&str]) -> Result<(u64, Inode)> {
        let mut ino = ROOT_INO;
        let mut inode = self.read_inode_in(root, ino)?;
        for part in parts {
            if inode.kind != Kind::Dir {
                return Err(Error::NotDir);
            }
            let entries = parse_dir(&self.read_all(&inode)?)?;
            let e = entries.iter().find(|e| e.name == *part).ok_or(Error::NotFound)?;
            ino = e.ino;
            inode = self.read_inode_in(root, ino)?;
            if inode.kind != e.kind {
                return Err(Error::Corrupt("dir entry kind mismatch"));
            }
        }
        Ok((ino, inode))
    }

    /// Resolve a path for mutation: must be in the live tree.
    fn live_parts<'a>(&self, path: &'a str) -> Result<Vec<&'a str>> {
        let parts = split_path(path)?;
        if parts.first() == Some(&SNAP_DIR) {
            return Err(Error::ReadOnly);
        }
        Ok(parts)
    }

    fn lookup_live(&mut self, parts: &[&str]) -> Result<(u64, Inode)> {
        let root = self.live;
        self.lookup_in(&root, parts)
    }

    // ── public read API ─────────────────────────────────────────────────────

    pub fn stat(&mut self, path: &str) -> Result<Stat> {
        let parts = split_path(path)?;
        let (view, rest) = self.view(&parts)?;
        let root = match view {
            View::Live => self.live,
            View::Snap(r) => r,
            View::SnapDir => {
                return Ok(Stat { ino: 0, kind: Kind::Dir, size: self.snaps.len() as u64, mtime: 0 });
            }
        };
        let (ino, i) = self.lookup_in(&root, rest)?;
        Ok(Stat { ino, kind: i.kind, size: i.size, mtime: i.mtime })
    }

    pub fn read_dir(&mut self, path: &str) -> Result<Vec<DirEntry>> {
        let parts = split_path(path)?;
        let (view, rest) = self.view(&parts)?;
        let root = match view {
            View::Live => self.live,
            View::Snap(r) => r,
            View::SnapDir => {
                return Ok(self
                    .snaps
                    .iter()
                    .map(|s| DirEntry { name: s.name.clone(), ino: 0, kind: Kind::Dir })
                    .collect());
            }
        };
        let (_, i) = self.lookup_in(&root, rest)?;
        if i.kind != Kind::Dir {
            return Err(Error::NotDir);
        }
        let mut v = parse_dir(&self.read_all(&i)?)?;
        if matches!(view, View::Live) && rest.is_empty() && !self.snaps.is_empty() {
            v.push(DirEntry { name: SNAP_DIR.to_string(), ino: 0, kind: Kind::Dir });
        }
        Ok(v)
    }

    pub fn read(&mut self, path: &str, off: u64, buf: &mut [u8]) -> Result<usize> {
        let parts = split_path(path)?;
        let (view, rest) = self.view(&parts)?;
        let root = match view {
            View::Live => self.live,
            View::Snap(r) => r,
            View::SnapDir => return Err(Error::IsDir),
        };
        let (_, i) = self.lookup_in(&root, rest)?;
        if i.kind == Kind::Dir {
            return Err(Error::IsDir);
        }
        self.read_at(&i, off, buf)
    }

    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>> {
        let st = self.stat(path)?;
        if st.kind == Kind::Dir {
            return Err(Error::IsDir);
        }
        let mut v = vec![0u8; st.size as usize];
        let n = self.read(path, 0, &mut v)?;
        v.truncate(n);
        Ok(v)
    }

    // ── public mutation API (each call is atomic in memory; durable after `commit`) ──

    fn add_entry(&mut self, parent: &[&str], name: &str, kind: Kind) -> Result<u64> {
        let (pino, mut pi) = self.lookup_live(parent)?;
        if pi.kind != Kind::Dir {
            return Err(Error::NotDir);
        }
        let mut entries = parse_dir(&self.read_all(&pi)?)?;
        if entries.iter().any(|e| e.name == name) {
            return Err(Error::Exists);
        }
        if parent.is_empty() && name == SNAP_DIR {
            return Err(Error::InvalidPath);
        }
        let ino = self.alloc_ino();
        let clock = self.clock;
        self.write_inode(ino, &Inode::new(kind, clock))?;
        entries.push(DirEntry { name: name.to_string(), ino, kind });
        self.set_content(&mut pi, &encode_dir(&entries))?;
        pi.mtime = clock;
        self.write_inode(pino, &pi)?;
        Ok(ino)
    }

    fn set_content(&mut self, inode: &mut Inode, data: &[u8]) -> Result<()> {
        self.truncate_inode(inode, 0)?;
        self.write_at(inode, 0, data)
    }

    pub fn create(&mut self, path: &str) -> Result<()> {
        let parts = self.live_parts(path)?;
        let (name, parent) = parts.split_last().ok_or(Error::Exists)?;
        self.op(|fs| fs.add_entry(parent, name, Kind::File).map(|_| ()))
    }

    pub fn mkdir(&mut self, path: &str) -> Result<()> {
        let parts = self.live_parts(path)?;
        let (name, parent) = parts.split_last().ok_or(Error::Exists)?;
        self.op(|fs| fs.add_entry(parent, name, Kind::Dir).map(|_| ()))
    }

    pub fn write(&mut self, path: &str, off: u64, data: &[u8]) -> Result<()> {
        let parts = self.live_parts(path)?;
        self.op(|fs| {
            let (ino, mut i) = fs.lookup_live(&parts)?;
            if i.kind == Kind::Dir {
                return Err(Error::IsDir);
            }
            fs.write_at(&mut i, off, data)?;
            i.mtime = fs.clock;
            fs.write_inode(ino, &i)
        })
    }

    /// Create the file if needed and replace its contents.
    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let parts = self.live_parts(path)?;
        self.op(|fs| {
            let (ino, mut i) = match fs.lookup_live(&parts) {
                Ok(v) => v,
                Err(Error::NotFound) => {
                    let (name, parent) = parts.split_last().ok_or(Error::IsDir)?;
                    let ino = fs.add_entry(parent, name, Kind::File)?;
                    (ino, fs.read_inode_in(&fs.live.clone(), ino)?)
                }
                Err(e) => return Err(e),
            };
            if i.kind == Kind::Dir {
                return Err(Error::IsDir);
            }
            fs.set_content(&mut i, data)?;
            i.mtime = fs.clock;
            fs.write_inode(ino, &i)
        })
    }

    pub fn truncate(&mut self, path: &str, size: u64) -> Result<()> {
        let parts = self.live_parts(path)?;
        self.op(|fs| {
            let (ino, mut i) = fs.lookup_live(&parts)?;
            if i.kind == Kind::Dir {
                return Err(Error::IsDir);
            }
            fs.truncate_inode(&mut i, size)?;
            i.mtime = fs.clock;
            fs.write_inode(ino, &i)
        })
    }

    /// Remove a file or an empty directory.
    pub fn remove(&mut self, path: &str) -> Result<()> {
        let parts = self.live_parts(path)?;
        let (name, parent) = parts.split_last().ok_or(Error::InvalidPath)?;
        self.op(|fs| {
            let (pino, mut pi) = fs.lookup_live(parent)?;
            let mut entries = parse_dir(&fs.read_all(&pi)?)?;
            let pos = entries.iter().position(|e| e.name == *name).ok_or(Error::NotFound)?;
            let ino = entries[pos].ino;
            let i = fs.read_inode_in(&fs.live.clone(), ino)?;
            if i.kind == Kind::Dir && i.size > 0 && !parse_dir(&fs.read_all(&i)?)?.is_empty() {
                return Err(Error::NotEmpty);
            }
            fs.delete_inode(ino, &i)?;
            entries.remove(pos);
            fs.set_content(&mut pi, &encode_dir(&entries))?;
            pi.mtime = fs.clock;
            fs.write_inode(pino, &pi)
        })
    }

    /// Rename/move. An existing target file is replaced; an existing target directory must be empty.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let fp = self.live_parts(from)?;
        let tp = self.live_parts(to)?;
        if fp.is_empty() || tp.is_empty() {
            return Err(Error::InvalidPath);
        }
        if tp.len() > fp.len() && tp[..fp.len()] == fp[..] {
            return Err(Error::InvalidPath); // into its own subtree
        }
        if fp == tp {
            return self.lookup_live(&fp).map(|_| ());
        }
        if fp.len() > tp.len() && fp[..tp.len()] == tp[..] {
            return Err(Error::NotEmpty); // target is an ancestor of the source, so it is not empty
        }
        self.op(|fs| {
            let (fname, fparent) = fp.split_last().unwrap();
            let (tname, tparent) = tp.split_last().unwrap();
            if tparent.is_empty() && *tname == SNAP_DIR {
                return Err(Error::InvalidPath);
            }
            // Remove from the source directory.
            let (fpino, mut fpi) = fs.lookup_live(fparent)?;
            let mut fentries = parse_dir(&fs.read_all(&fpi)?)?;
            let pos = fentries.iter().position(|e| e.name == *fname).ok_or(Error::NotFound)?;
            let moving = fentries.remove(pos);
            fs.set_content(&mut fpi, &encode_dir(&fentries))?;
            fpi.mtime = fs.clock;
            fs.write_inode(fpino, &fpi)?;
            // Add to the target directory (re-read: it may be the same directory).
            let (tpino, mut tpi) = fs.lookup_live(tparent)?;
            if tpi.kind != Kind::Dir {
                return Err(Error::NotDir);
            }
            let mut tentries = parse_dir(&fs.read_all(&tpi)?)?;
            if let Some(tpos) = tentries.iter().position(|e| e.name == *tname) {
                let old = tentries[tpos].clone();
                let oi = fs.read_inode_in(&fs.live.clone(), old.ino)?;
                match (moving.kind, oi.kind) {
                    (Kind::File, Kind::File) => {}
                    (Kind::Dir, Kind::Dir) if parse_dir(&fs.read_all(&oi)?)?.is_empty() => {}
                    (_, Kind::Dir) => return Err(Error::IsDir),
                    (Kind::Dir, Kind::File) => return Err(Error::NotDir),
                }
                fs.delete_inode(old.ino, &oi)?;
                tentries.remove(tpos);
            }
            tentries.push(DirEntry { name: tname.to_string(), ..moving });
            fs.set_content(&mut tpi, &encode_dir(&tentries))?;
            tpi.mtime = fs.clock;
            fs.write_inode(tpino, &tpi)
        })
    }

    // ── transactions ────────────────────────────────────────────────────────

    pub fn is_dirty(&self) -> bool {
        self.dirty || self.snaps_dirty
    }

    /// Make all completed operations durable: data, flush, superblock, flush.
    pub fn commit(&mut self) -> Result<()> {
        if self.failed {
            return Err(Error::Failed);
        }
        if !self.is_dirty() {
            return Ok(());
        }
        let r = self.commit_inner();
        if r.is_err() {
            self.failed = true;
        }
        r
    }

    fn commit_inner(&mut self) -> Result<()> {
        if self.snaps_dirty {
            let old = self.snaptab;
            self.snaptab = if self.snaps.is_empty() {
                NULL
            } else {
                let mut b = Box::new([0u8; BS]);
                b[0..4].copy_from_slice(&(self.snaps.len() as u32).to_le_bytes());
                for (k, s) in self.snaps.iter().enumerate() {
                    let e = &mut b[64 + k * 128..64 + (k + 1) * 128];
                    e[0] = s.name.len() as u8;
                    e[1..1 + s.name.len()].copy_from_slice(s.name.as_bytes());
                    e[48..56].copy_from_slice(&s.generation.to_le_bytes());
                    s.root.itable.encode(&mut e[56..88]);
                    e[88..92].copy_from_slice(&s.root.depth.to_le_bytes());
                    e[96..104].copy_from_slice(&s.root.next_ino.to_le_bytes());
                }
                self.op_alloc.clear();
                let p = self.write_block(b)?;
                self.op_alloc.clear();
                p
            };
            if !old.is_null() {
                if old.birth == self.txg {
                    self.unmark(old.addr);
                } else {
                    self.freed_now.push(old.addr);
                }
            }
        }
        self.dev.flush().map_err(|_| Error::Io)?;
        let sb = Superblock {
            generation: self.txg,
            total: self.total,
            root: self.live,
            snaptab: self.snaptab,
            snaps: self.snaps.clone(),
        };
        self.dev.write(self.txg % 2, &sb.encode()).map_err(|_| Error::Io)?;
        self.dev.flush().map_err(|_| Error::Io)?;
        // Durable. Blocks freed in the previous transaction are no longer referenced by either
        // superblock slot; release them.
        for b in core::mem::take(&mut self.to_release) {
            self.unmark(b);
            self.cache.remove(&b);
        }
        self.to_release = core::mem::take(&mut self.freed_now);
        self.prev = Some(core::mem::replace(&mut self.cur, sb));
        self.txg += 1;
        self.dirty = false;
        self.snaps_dirty = false;
        Ok(())
    }

    // ── snapshots ───────────────────────────────────────────────────────────

    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snaps
    }

    /// Snapshot the current state (commits pending changes first).
    pub fn snapshot_create(&mut self, name: &str) -> Result<()> {
        if name.is_empty() || name.len() > MAX_SNAPSHOT_NAME || !valid_name(name) {
            return Err(Error::InvalidPath);
        }
        if self.snaps.iter().any(|s| s.name == name) {
            return Err(Error::Exists);
        }
        if self.snaps.len() >= MAX_SNAPSHOTS {
            return Err(Error::TooManySnapshots);
        }
        self.commit()?;
        self.snaps.push(Snapshot { name: name.to_string(), generation: self.cur.generation, root: self.cur.root });
        self.snaps_dirty = true;
        self.commit()
    }

    pub fn snapshot_delete(&mut self, name: &str) -> Result<()> {
        let pos = self.snaps.iter().position(|s| s.name == name).ok_or(Error::NoSnapshot)?;
        self.commit()?;
        self.snaps.remove(pos);
        self.snaps_dirty = true;
        self.commit()?;
        self.retire_and_sweep()
    }

    /// Make the live filesystem equal to the snapshot (the snapshot itself is kept).
    pub fn snapshot_rollback(&mut self, name: &str) -> Result<()> {
        let s = self.snaps.iter().find(|s| s.name == name).ok_or(Error::NoSnapshot)?.clone();
        self.commit()?;
        self.live = s.root;
        self.dirty = true;
        self.commit()?;
        self.retire_and_sweep()
    }

    /// Commit once more so that *neither* superblock slot references the retired tree, then
    /// rebuild free space so its blocks are reclaimed immediately.
    fn retire_and_sweep(&mut self) -> Result<()> {
        self.dirty = true;
        self.commit()?;
        self.sweep()
    }

    // ── space accounting, mark & sweep, fsck ────────────────────────────────

    fn load_snaptab(&mut self, p: Ptr) -> Result<Vec<Snapshot>> {
        if p.is_null() {
            return Ok(Vec::new());
        }
        let b = self.read_ptr(p)?;
        let n = le32(&b[0..4]) as usize;
        if n > MAX_SNAPSHOTS {
            return Err(Error::Corrupt("snapshot count"));
        }
        let mut v = Vec::new();
        for k in 0..n {
            let e = &b[64 + k * 128..64 + (k + 1) * 128];
            let len = (e[0] as usize).min(MAX_SNAPSHOT_NAME);
            let name = core::str::from_utf8(&e[1..1 + len]).map_err(|_| Error::Corrupt("snapshot name"))?;
            v.push(Snapshot {
                name: name.to_string(),
                generation: le64(&e[48..56]),
                root: Root { itable: Ptr::decode(&e[56..88]), depth: le32(&e[88..92]), next_ino: le64(&e[96..104]) },
            });
        }
        Ok(v)
    }

    /// Mark every block reachable from `root`; returns the number newly marked.
    fn mark_tree(&mut self, root: Ptr, depth: u32, inode_leaves: bool, stats: &mut (u64, u64)) -> Result<u64> {
        if root.is_null() {
            return Ok(0);
        }
        if root.addr >= self.total {
            return Err(Error::Corrupt("pointer out of range"));
        }
        if !self.mark(root.addr) {
            return Ok(0); // shared subtree already walked
        }
        let mut n = 1;
        if depth > 0 {
            let node = self.read_node(root)?;
            for c in node.iter() {
                n += self.mark_tree(*c, depth - 1, inode_leaves, stats)?;
            }
        } else if inode_leaves {
            let b = self.read_ptr(root)?;
            let i = Inode::decode(&b)?;
            match i.kind {
                Kind::File => stats.0 += 1,
                Kind::Dir => stats.1 += 1,
            }
            if i.tree {
                n += self.mark_tree(i.data, i.depth, false, stats)?;
            }
        } else {
            self.read_ptr(root)?; // verify data block checksum
        }
        Ok(n)
    }

    fn mark_state(&mut self, sb: &Superblock, stats: &mut (u64, u64)) -> Result<u64> {
        let mut n = self.mark_tree(sb.root.itable, sb.root.depth, true, stats)?;
        if !sb.snaptab.is_null() {
            n += self.mark(sb.snaptab.addr) as u64;
            self.read_ptr(sb.snaptab)?;
        }
        for s in sb.snaps.clone() {
            n += self.mark_tree(s.root.itable, s.root.depth, true, &mut (0, 0))?;
        }
        Ok(n)
    }

    /// Rebuild the allocation bitmap from everything reachable from both superblocks.
    fn sweep(&mut self) -> Result<()> {
        self.bitmap.iter_mut().for_each(|w| *w = 0);
        self.free_count = self.total;
        let words = self.bitmap.len() as u64;
        for b in self.total..words * 64 {
            self.bitmap[(b / 64) as usize] |= 1 << (b % 64);
        }
        self.mark(0);
        self.mark(1);
        let cur = self.cur.clone();
        self.mark_state(&cur, &mut (0, 0))?;
        if let Some(prev) = self.prev.clone()
            && self.mark_state(&prev, &mut (0, 0)).is_err()
        {
            self.prev = None; // damaged fallback: ignore
        }
        // Freed-but-reserved blocks are still referenced by `prev`, so they are marked above.
        Ok(())
    }

    pub fn statfs(&self) -> StatFs {
        StatFs {
            total_blocks: self.total,
            free_blocks: self.free_count,
            generation: self.cur.generation,
            snapshots: self.snaps.len(),
        }
    }

    /// Full consistency check of the committed state.
    pub fn fsck(&mut self) -> Result<FsckReport> {
        self.commit()?;
        let mut r = FsckReport {
            generation: self.cur.generation,
            snapshots: self.snaps.len(),
            fallback_superblock_valid: self.prev.is_some(),
            ..Default::default()
        };
        // Independent bitmap: count reachable blocks with fresh marking.
        let saved = (self.bitmap.clone(), self.free_count);
        self.bitmap.iter_mut().for_each(|w| *w = 0);
        self.free_count = self.total;
        let words = self.bitmap.len() as u64;
        for b in self.total..words * 64 {
            self.bitmap[(b / 64) as usize] |= 1 << (b % 64);
        }
        let cur = self.cur.clone();
        let mut st = (0, 0);
        match self.mark_tree(cur.root.itable, cur.root.depth, true, &mut st) {
            Ok(n) => r.blocks_live = n,
            Err(e) => r.errors.push(alloc::format!("live tree: {e:?}")),
        }
        (r.files, r.dirs) = st;
        match self.mark_state(&cur, &mut (0, 0)) {
            Ok(_) => {}
            Err(e) => r.errors.push(alloc::format!("snapshots: {e:?}")),
        }
        let reachable = self.bitmap.clone();
        r.blocks_used_total = self.total - self.free_count;
        // Every reachable block must be allocated in the working bitmap.
        for (w, (a, b)) in reachable.iter().zip(saved.0.iter()).enumerate() {
            if a & !b != 0 {
                r.errors.push(alloc::format!("reachable blocks not allocated near block {}", w * 64));
                break;
            }
        }
        (self.bitmap, self.free_count) = saved;
        // Directory structure: every entry resolves, every inode is referenced exactly once.
        let root = self.live;
        let mut seen = BTreeMap::new();
        let mut stack = vec![(ROOT_INO, String::from("/"))];
        seen.insert(ROOT_INO, 1u32);
        while let Some((ino, path)) = stack.pop() {
            let i = match self.read_inode_in(&root, ino) {
                Ok(i) => i,
                Err(e) => {
                    r.errors.push(alloc::format!("{path}: inode {ino}: {e:?}"));
                    continue;
                }
            };
            if i.kind != Kind::Dir {
                continue;
            }
            let entries = match self.read_all(&i).and_then(|c| parse_dir(&c)) {
                Ok(e) => e,
                Err(e) => {
                    r.errors.push(alloc::format!("{path}: {e:?}"));
                    continue;
                }
            };
            for e in entries {
                *seen.entry(e.ino).or_insert(0) += 1;
                if seen[&e.ino] > 1 {
                    r.errors.push(alloc::format!("{path}{}: inode {} linked twice", e.name, e.ino));
                    continue;
                }
                match self.read_inode_in(&root, e.ino) {
                    Ok(ci) if ci.kind != e.kind => r.errors.push(alloc::format!("{path}{}: kind mismatch", e.name)),
                    Ok(_) => stack.push((e.ino, alloc::format!("{path}{}/", e.name))),
                    Err(err) => r.errors.push(alloc::format!("{path}{}: {err:?}", e.name)),
                }
            }
        }
        if seen.len() as u64 != r.files + r.dirs {
            r.errors.push(alloc::format!(
                "orphaned inodes: {} in table, {} reachable from /",
                r.files + r.dirs,
                seen.len()
            ));
        }
        Ok(r)
    }
}

/// In-memory block device (host tests, `mkfs` image building).
pub struct MemDevice {
    pub blocks: Vec<Box<Block>>,
}

impl MemDevice {
    pub fn new(blocks: u64) -> MemDevice {
        MemDevice { blocks: (0..blocks).map(|_| Box::new([0u8; BS])).collect() }
    }
}

impl BlockDevice for MemDevice {
    fn block_count(&self) -> u64 {
        self.blocks.len() as u64
    }
    fn read(&mut self, block: u64, buf: &mut Block) -> core::result::Result<(), ()> {
        buf.copy_from_slice(self.blocks.get(block as usize).ok_or(())?.as_ref());
        Ok(())
    }
    fn write(&mut self, block: u64, buf: &Block) -> core::result::Result<(), ()> {
        self.blocks.get_mut(block as usize).ok_or(())?.copy_from_slice(buf);
        Ok(())
    }
    fn flush(&mut self) -> core::result::Result<(), ()> {
        Ok(())
    }
}
