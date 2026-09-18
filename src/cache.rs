//! The folder tree of the last scan, saved under ~/Library/Caches/hog so the next
//! run only rescans what changed.

use crate::cat::ALL;
use crate::scan::Node;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

const MAGIC: &[u8; 4] = b"HOG1";

pub struct Cache {
    pub event_id: u64,
    pub full_scan_at: u64,
    pub nodes: Vec<Node>,
}

pub fn file_for(root: &Path, depth: usize) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .chain(depth.to_le_bytes().iter())
    {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    Some(
        PathBuf::from(home)
            .join("Library/Caches/hog")
            .join(format!("{h:016x}.hog")),
    )
}

pub fn load(root: &Path, depth: usize) -> Option<Cache> {
    let data = std::fs::read(file_for(root, depth)?).ok()?;
    let mut r = Reader { data: &data, pos: 0 };
    if r.bytes(4)? != MAGIC {
        return None;
    }
    if r.str()? != root.to_string_lossy() || r.u64()? != depth as u64 {
        return None;
    }
    let event_id = r.u64()?;
    let full_scan_at = r.u64()?;
    let count = r.u64()? as usize;
    let mut nodes = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.str()?.to_owned();
        let path = PathBuf::from(r.str()?);
        let parent = match r.u64()? {
            u64::MAX => None,
            p => Some(p as usize),
        };
        let nchildren = r.u64()? as usize;
        let mut children = Vec::with_capacity(nchildren);
        for _ in 0..nchildren {
            children.push(r.u64()? as usize);
        }
        let cat = match r.u8()? {
            255 => None,
            i => Some(*ALL.get(i as usize)?),
        };
        let flags = r.u8()?;
        let levels = r.u8()?;
        let mut node = Node::new(name, path, parent, cat, flags & 1 != 0, flags & 2 != 0, levels);
        node.children = children;
        node.size.store(r.u64()?, Relaxed);
        node.own.store(r.u64()?, Relaxed);
        node.files.store(r.u64()?, Relaxed);
        for slot in &node.cats {
            slot.store(r.u64()?, Relaxed);
        }
        nodes.push(node);
    }
    if nodes.is_empty() {
        return None;
    }
    Some(Cache {
        event_id,
        full_scan_at,
        nodes,
    })
}

/// Saves the folders reachable from the root, with ids renumbered.
pub fn save(root: &Path, depth: usize, event_id: u64, full_scan_at: u64, nodes: &[Node]) -> io::Result<()> {
    let file = file_for(root, depth).ok_or(io::ErrorKind::NotFound)?;
    std::fs::create_dir_all(file.parent().unwrap())?;
    let mut order = vec![0usize];
    let mut i = 0;
    while i < order.len() {
        order.extend(nodes[order[i]].children.iter().copied());
        i += 1;
    }
    let remap: HashMap<usize, usize> = order.iter().enumerate().map(|(new, &old)| (old, new)).collect();

    let mut out = Vec::with_capacity(order.len() * 256);
    out.extend_from_slice(MAGIC);
    put_str(&mut out, &root.to_string_lossy());
    put_u64(&mut out, depth as u64);
    put_u64(&mut out, event_id);
    put_u64(&mut out, full_scan_at);
    put_u64(&mut out, order.len() as u64);
    for &old in &order {
        let n = &nodes[old];
        put_str(&mut out, &n.name);
        put_str(&mut out, &n.path.to_string_lossy());
        put_u64(&mut out, n.parent.map_or(u64::MAX, |p| remap[&p] as u64));
        put_u64(&mut out, n.children.len() as u64);
        for c in &n.children {
            put_u64(&mut out, remap[c] as u64);
        }
        out.push(n.cat.map_or(255, |c| c.index() as u8));
        out.push(n.bundle as u8 | (n.expanded.load(Relaxed) as u8) << 1);
        out.push(n.levels);
        put_u64(&mut out, n.size.load(Relaxed));
        put_u64(&mut out, n.own.load(Relaxed));
        put_u64(&mut out, n.files.load(Relaxed));
        for slot in &n.cats {
            put_u64(&mut out, slot.load(Relaxed));
        }
    }
    let tmp = file.with_extension("tmp");
    std::fs::File::create(&tmp)?.write_all(&out)?;
    std::fs::rename(tmp, file)
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u64(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.data.get(self.pos..self.pos + n)?;
        self.pos += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.bytes(1)?[0])
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes(8)?.try_into().ok()?))
    }
    fn str(&mut self) -> Option<&'a str> {
        let n = self.u64()? as usize;
        std::str::from_utf8(self.bytes(n)?).ok()
    }
}
