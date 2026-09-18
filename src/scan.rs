use crate::cache::{self, Cache};
use crate::cat::{classify_dir, classify_file, Cat, CAT_COUNT};
use crate::changes;
use crate::history::{History, Trend};
use parking_lot::{Mutex, RwLock};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// One folder with a size sum. Sizes are allocated bytes (what the disk actually
/// holds), so sparse, compressed and cloud-evicted files count for what they use.
pub struct Node {
    pub name: String,
    pub path: PathBuf,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub cat: Option<Cat>,
    pub bundle: bool,
    /// Child nodes exist or are on their way. False means "expand on demand".
    pub expanded: AtomicBool,
    /// How many folder levels below this one get nodes of their own.
    pub levels: u8,
    pub size: AtomicU64,
    /// Bytes of files that sit directly in this folder.
    pub own: AtomicU64,
    pub files: AtomicU64,
    pub cats: [AtomicU64; CAT_COUNT],
}

#[derive(Default, Clone, Copy)]
struct Stats {
    bytes: u64,
    files: u64,
    cats: [u64; CAT_COUNT],
}

impl Stats {
    fn add(&mut self, bytes: u64, cat: Cat) {
        self.bytes += bytes;
        self.files += 1;
        self.cats[cat.index()] += bytes;
    }

    fn minus(&self, old: &Stats) -> Stats {
        Stats {
            bytes: self.bytes.wrapping_sub(old.bytes),
            files: self.files.wrapping_sub(old.files),
            cats: std::array::from_fn(|i| self.cats[i].wrapping_sub(old.cats[i])),
        }
    }
}

/// A subfolder found while listing, before it gets a node.
struct Sub {
    path: PathBuf,
    dev: u64,
    name: String,
    cat: Option<Cat>,
    bundle: bool,
    opaque: bool,
}

impl Sub {
    /// Node levels for this subfolder when its parent has `parent_levels`.
    fn levels(&self, parent_levels: usize) -> usize {
        if self.opaque {
            0
        } else {
            parent_levels.saturating_sub(1)
        }
    }

    fn make_node(&self, nodes: &mut Vec<Node>, parent: usize, parent_levels: usize) -> usize {
        let id = nodes.len();
        let levels = self.levels(parent_levels);
        let expanded = self.bundle || levels > 0;
        nodes.push(Node::new(
            self.name.clone(),
            self.path.clone(),
            Some(parent),
            self.cat,
            self.bundle,
            expanded,
            levels as u8,
        ));
        nodes[parent].children.push(id);
        id
    }
}

impl Node {
    pub fn new(
        name: String,
        path: PathBuf,
        parent: Option<usize>,
        cat: Option<Cat>,
        bundle: bool,
        expanded: bool,
        levels: u8,
    ) -> Self {
        Node {
            name,
            path,
            parent,
            children: Vec::new(),
            cat,
            bundle,
            expanded: AtomicBool::new(expanded),
            levels,
            size: AtomicU64::new(0),
            own: AtomicU64::new(0),
            files: AtomicU64::new(0),
            cats: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    fn add(&self, s: &Stats) {
        self.size.fetch_add(s.bytes, Relaxed);
        self.files.fetch_add(s.files, Relaxed);
        for (slot, &v) in self.cats.iter().zip(s.cats.iter()) {
            if v != 0 {
                slot.fetch_add(v, Relaxed);
            }
        }
    }

    fn stats(&self) -> Stats {
        Stats {
            bytes: self.size(),
            files: self.files.load(Relaxed),
            cats: self.cat_sizes(),
        }
    }

    fn reset(&self) {
        self.size.store(0, Relaxed);
        self.own.store(0, Relaxed);
        self.files.store(0, Relaxed);
        for slot in &self.cats {
            slot.store(0, Relaxed);
        }
    }

    pub fn size(&self) -> u64 {
        self.size.load(Relaxed)
    }

    pub fn cat_sizes(&self) -> [u64; CAT_COUNT] {
        std::array::from_fn(|i| self.cats[i].load(Relaxed))
    }

    pub fn top_cat(&self) -> Option<Cat> {
        let sizes = self.cat_sizes();
        let (i, &max) = sizes.iter().enumerate().max_by_key(|(_, v)| **v)?;
        (max > 0).then_some(crate::cat::ALL[i])
    }
}

pub struct Scanner {
    pub nodes: RwLock<Vec<Node>>,
    pub root: PathBuf,
    pub depth: usize,
    pub started: Instant,
    /// What the scanner is doing, or did, for the header line.
    pub note: Mutex<String>,
    pub errors: AtomicU64,
    pub error_paths: Mutex<Vec<String>>,
    pub history: Mutex<History>,
    active: AtomicUsize,
    event_id: AtomicU64,
    full_scan_at: AtomicU64,
    root_dev: u64,
    allowed_devs: Vec<u64>,
    skip: Vec<PathBuf>,
    seen: Mutex<HashSet<(u64, u64)>>,
}

impl Scanner {
    pub fn new(root: PathBuf, depth: usize) -> Self {
        let root_dev = std::fs::metadata(&root).map_or(0, |m| m.dev());
        let mut allowed_devs = vec![root_dev];
        if let Ok(rd) = std::fs::read_dir("/System/Volumes") {
            for entry in rd.flatten() {
                if entry.file_name() != "Data" {
                    if let Ok(md) = entry.metadata() {
                        allowed_devs.push(md.dev());
                    }
                }
            }
        }
        let skip = ["/Volumes", "/System/Volumes/Data", "/dev"].map(PathBuf::from).to_vec();
        let name = root.to_string_lossy().into_owned();
        let root_node = Node::new(name, root.clone(), None, None, false, depth > 0, depth as u8);
        let history = History::load(cache::file_for(&root, depth));
        Scanner {
            nodes: RwLock::new(vec![root_node]),
            root,
            depth,
            started: Instant::now(),
            note: Mutex::new(String::new()),
            errors: AtomicU64::new(0),
            error_paths: Mutex::new(Vec::new()),
            history: Mutex::new(history),
            active: AtomicUsize::new(0),
            event_id: AtomicU64::new(0),
            full_scan_at: AtomicU64::new(0),
            root_dev,
            allowed_devs,
            skip,
            seen: Mutex::new(HashSet::new()),
        }
    }

    pub fn scanning(&self) -> bool {
        self.active.load(Relaxed) > 0
    }

    /// Scan everything from scratch.
    pub fn start(self: &Arc<Self>) {
        let s = Arc::clone(self);
        s.active.fetch_add(1, Relaxed);
        rayon::spawn(move || {
            s.full_scan();
            s.active.fetch_sub(1, Relaxed);
        });
    }

    /// Start from the saved tree and rescan only the folders that changed since.
    pub fn resume(self: &Arc<Self>, cache: Cache) {
        *self.nodes.write() = cache.nodes;
        self.full_scan_at.store(cache.full_scan_at, Relaxed);
        let s = Arc::clone(self);
        s.active.fetch_add(1, Relaxed);
        std::thread::spawn(move || {
            *s.note.lock() = format!("checking what changed since the scan {}", ago(cache.full_scan_at));
            let now_id = changes::current_id();
            let roots = if s.root == Path::new("/") {
                vec![PathBuf::from("/"), PathBuf::from("/System/Volumes/Data")]
            } else {
                vec![s.root.clone()]
            };
            let ch = changes::since(&roots, cache.event_id, Duration::from_secs(60));
            if ch.complete {
                let groups = s.dirty_nodes(&ch.dirs);
                let n: usize = groups.iter().map(Vec::len).sum();
                *s.note.lock() = format!("rescanning {n} changed folders");
                let t = Instant::now();
                s.event_id.store(now_id, Relaxed);
                for group in groups {
                    group.into_par_iter().for_each(|id| s.rescan(id));
                }
                *s.note.lock() = format!(
                    "up to date · {} changed folders rescanned in {:.1}s · full scan {}",
                    n,
                    t.elapsed().as_secs_f64(),
                    ago(cache.full_scan_at)
                );
                s.save();
            } else {
                *s.note.lock() = "change log too old, scanning everything".into();
                s.full_scan();
            }
            s.active.fetch_sub(1, Relaxed);
        });
    }

    fn full_scan(&self) {
        let t = Instant::now();
        self.event_id.store(changes::current_id(), Relaxed);
        self.full_scan_at.store(unix_now(), Relaxed);
        let root_node = {
            let old = self.nodes.read();
            Node::new(
                old[0].name.clone(),
                old[0].path.clone(),
                None,
                None,
                false,
                self.depth > 0,
                self.depth as u8,
            )
        };
        *self.nodes.write() = vec![root_node];
        *self.note.lock() = "scanning".into();
        let root = self.root.clone();
        self.scan_dir(&root, self.root_dev, &[0], Some(0), self.depth, None, &self.seen);
        *self.note.lock() = format!("scanned in {:.1}s", t.elapsed().as_secs_f64());
        self.save();
    }

    pub fn save(&self) {
        let nodes = self.nodes.read();
        let _ = cache::save(
            &self.root,
            self.depth,
            self.event_id.load(Relaxed),
            self.full_scan_at.load(Relaxed),
            &nodes,
        );
        self.history.lock().record(unix_now(), &nodes);
    }

    pub fn trend(&self, path: &Path, size: u64) -> Option<Trend> {
        self.history.lock().trend(path, size)
    }

    /// The nodes that cover the changed folders, grouped by depth, deepest group first.
    /// A node inside a dirty leaf node is left out: the leaf gets a deep rescan anyway.
    fn dirty_nodes(&self, dirs: &[PathBuf]) -> Vec<Vec<usize>> {
        let nodes = self.nodes.read();
        let by_path: HashMap<&Path, usize> = nodes.iter().enumerate().map(|(i, n)| (n.path.as_path(), i)).collect();
        let data_prefix = Path::new("/System/Volumes/Data");
        let mut dirty = HashSet::new();
        for dir in dirs {
            let dir = match dir.strip_prefix(data_prefix) {
                Ok(rest) => Path::new("/").join(rest),
                Err(_) => dir.clone(),
            };
            let mut p = dir.as_path();
            loop {
                if let Some(&id) = by_path.get(p) {
                    dirty.insert(id);
                    break;
                }
                match p.parent() {
                    Some(parent) => p = parent,
                    None => break,
                }
            }
        }
        let mut by_depth: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        'next: for &id in &dirty {
            let mut depth = 0;
            let mut p = nodes[id].parent;
            while let Some(a) = p {
                if dirty.contains(&a) && nodes[a].levels == 0 {
                    continue 'next;
                }
                depth += 1;
                p = nodes[a].parent;
            }
            by_depth.entry(depth).or_default().push(id);
        }
        by_depth.into_values().rev().collect()
    }

    /// Recount one changed folder and push the difference up to its ancestors.
    /// A folder with child nodes only recounts its own files and its list of
    /// subfolders; the children that still exist keep their sums.
    fn rescan(&self, id: usize) {
        let (path, cat, levels) = {
            let nodes = self.nodes.read();
            (nodes[id].path.clone(), nodes[id].cat, nodes[id].levels as usize)
        };
        let seen = Mutex::new(HashSet::new());
        let dev = match std::fs::symlink_metadata(&path) {
            Ok(md) if md.is_dir() => md.dev(),
            _ => return self.remove(id),
        };
        if levels == 0 {
            let old = {
                let mut nodes = self.nodes.write();
                let old = nodes[id].stats();
                nodes[id].children.clear();
                nodes[id].reset();
                old
            };
            self.scan_dir(&path, dev, &[id], Some(id), 0, cat, &seen);
            self.push_delta(id, old);
            return;
        }
        let (own, subdirs) = match self.list(&path, dev, cat, &seen) {
            Ok(v) => v,
            Err(e) => return self.error(&path, &e),
        };
        let chain = self.chain(id);
        let fresh: Vec<(Sub, usize)> = {
            let mut nodes = self.nodes.write();
            let old = nodes[id].stats();
            let names: HashSet<&str> = subdirs.iter().map(|s| s.name.as_str()).collect();
            let kept: Vec<usize> = nodes[id]
                .children
                .iter()
                .copied()
                .filter(|&c| names.contains(nodes[c].name.as_str()))
                .collect();
            let mut total = own;
            for &c in &kept {
                let cs = nodes[c].stats();
                total.bytes += cs.bytes;
                total.files += cs.files;
                for i in 0..CAT_COUNT {
                    total.cats[i] += cs.cats[i];
                }
            }
            let known: HashSet<String> = kept.iter().map(|&c| nodes[c].name.clone()).collect();
            nodes[id].children = kept;
            nodes[id].reset();
            nodes[id].add(&total);
            nodes[id].own.store(own.bytes, Relaxed);
            let delta = total.minus(&old);
            for &a in &chain[..chain.len() - 1] {
                nodes[a].add(&delta);
            }
            subdirs
                .into_iter()
                .filter(|s| !known.contains(&s.name))
                .map(|s| {
                    let cid = s.make_node(&mut nodes, id, levels);
                    (s, cid)
                })
                .collect()
        };
        fresh.into_par_iter().for_each(|(sub, cid)| {
            let mut c = chain.clone();
            c.push(cid);
            self.scan_dir(&sub.path, sub.dev, &c, Some(cid), sub.levels(levels), sub.cat, &seen);
        });
    }

    /// Ancestors of a node from the root down, ending with the node itself.
    fn chain(&self, id: usize) -> Vec<usize> {
        let nodes = self.nodes.read();
        let mut chain = vec![id];
        let mut p = nodes[id].parent;
        while let Some(a) = p {
            chain.push(a);
            p = nodes[a].parent;
        }
        chain.reverse();
        chain
    }

    fn push_delta(&self, id: usize, old: Stats) {
        let nodes = self.nodes.read();
        let delta = nodes[id].stats().minus(&old);
        let mut p = nodes[id].parent;
        while let Some(a) = p {
            nodes[a].add(&delta);
            p = nodes[a].parent;
        }
    }

    fn remove(&self, id: usize) {
        let old = {
            let nodes = self.nodes.read();
            nodes[id].stats()
        };
        let mut nodes = self.nodes.write();
        nodes[id].reset();
        if let Some(p) = nodes[id].parent {
            nodes[p].children.retain(|&c| c != id);
        }
        drop(nodes);
        self.push_delta(id, old);
    }

    /// Folders reachable from the root. Rescans leave unreachable nodes behind.
    pub fn folder_count(&self) -> usize {
        let nodes = self.nodes.read();
        let mut stack = vec![0usize];
        let mut count = 0;
        while let Some(id) = stack.pop() {
            count += 1;
            stack.extend(nodes[id].children.iter().copied());
        }
        count
    }

    /// Give a leaf node children of its own. Refused while any scan runs, because two
    /// scans over the same subtree would count it twice.
    pub fn expand(self: &Arc<Self>, id: usize) -> bool {
        if self.scanning() {
            return false;
        }
        let (path, cat) = {
            let nodes = self.nodes.read();
            let n = &nodes[id];
            if n.bundle || n.expanded.swap(true, Relaxed) {
                return true;
            }
            n.reset();
            (n.path.clone(), n.cat)
        };
        let s = Arc::clone(self);
        s.active.fetch_add(1, Relaxed);
        rayon::spawn(move || {
            let seen = Mutex::new(HashSet::new());
            let dev = std::fs::symlink_metadata(&path).map_or(0, |m| m.dev());
            s.nodes.write()[id].levels = s.depth as u8;
            s.scan_dir(&path, dev, &[id], Some(id), s.depth, cat, &seen);
            s.active.fetch_sub(1, Relaxed);
        });
        true
    }

    /// `dev` is the device this folder sits on. `chain` holds every node whose total this
    /// folder belongs to; `here` is this folder's own node when it has one. `levels` says
    /// how many more levels get nodes.
    #[allow(clippy::too_many_arguments)]
    fn scan_dir(
        &self,
        path: &Path,
        dev: u64,
        chain: &[usize],
        here: Option<usize>,
        levels: usize,
        forced: Option<Cat>,
        seen: &Mutex<HashSet<(u64, u64)>>,
    ) {
        let (local, subdirs) = match self.list(path, dev, forced, seen) {
            Ok(v) => v,
            Err(e) => return self.error(path, &e),
        };

        let child_ids: Vec<Option<usize>> = if levels > 0 {
            let parent = here.expect("levels > 0 only for folders with a node");
            let mut nodes = self.nodes.write();
            for &id in chain {
                nodes[id].add(&local);
            }
            nodes[parent].own.fetch_add(local.bytes, Relaxed);
            subdirs
                .iter()
                .map(|sub| Some(sub.make_node(&mut nodes, parent, levels)))
                .collect()
        } else {
            let nodes = self.nodes.read();
            for &id in chain {
                nodes[id].add(&local);
            }
            if let Some(id) = here {
                nodes[id].own.fetch_add(local.bytes, Relaxed);
            }
            vec![None; subdirs.len()]
        };

        subdirs.into_par_iter().zip(child_ids).for_each(|(sub, id)| match id {
            Some(id) => {
                let mut c = chain.to_vec();
                c.push(id);
                self.scan_dir(&sub.path, sub.dev, &c, Some(id), sub.levels(levels), sub.cat, seen);
            }
            None => self.scan_dir(&sub.path, sub.dev, chain, None, 0, sub.cat, seen),
        });
    }

    /// The files of one folder summed up, and its subfolders that belong to the scan.
    fn list(
        &self,
        path: &Path,
        dev: u64,
        forced: Option<Cat>,
        seen: &Mutex<HashSet<(u64, u64)>>,
    ) -> std::io::Result<(Stats, Vec<Sub>)> {
        let mut local = Stats::default();
        let mut subdirs = Vec::new();
        crate::dir::for_each_entry(path, |entry| {
            if entry.is_dir {
                let name = String::from_utf8_lossy(entry.name);
                let p = path.join(OsStr::from_bytes(entry.name));
                let Ok(md) = std::fs::symlink_metadata(&p) else { return };
                if !self.allowed_devs.contains(&md.dev()) || self.skip.iter().any(|s| s == &p) {
                    return;
                }
                let class = classify_dir(&name);
                subdirs.push(Sub {
                    path: p,
                    dev: md.dev(),
                    name: name.into_owned(),
                    cat: forced.or(class.cat),
                    bundle: class.bundle,
                    opaque: class.bundle || class.cat.is_some_and(Cat::opaque),
                });
            } else {
                if entry.nlink > 1 && !seen.lock().insert((dev, entry.ino)) {
                    return;
                }
                let cat = forced.unwrap_or_else(|| classify_file(&String::from_utf8_lossy(entry.name)));
                local.add(entry.alloc, cat);
            }
        })?;
        Ok((local, subdirs))
    }

    fn error(&self, path: &Path, e: &std::io::Error) {
        if e.kind() == std::io::ErrorKind::NotFound {
            return;
        }
        self.errors.fetch_add(1, Relaxed);
        let mut paths = self.error_paths.lock();
        if paths.len() < 500 {
            paths.push(format!("{}: {}", path.display(), e));
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn ago(unix: u64) -> String {
    let secs = unix_now().saturating_sub(unix);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}
