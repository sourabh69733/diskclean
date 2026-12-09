//! Parallel `du`-style walker. Counts allocated blocks (so sparse files such as
//! Docker.raw show their real size), stays on one filesystem, never follows
//! symlinks and counts hard-linked files once.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};

#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    pub bytes: u64,
    pub files: u64,
    /// Newest modification time (unix seconds) of anything inside.
    pub newest: i64,
}

impl Stat {
    pub fn add(&mut self, o: &Stat) {
        self.bytes += o.bytes;
        self.files += o.files;
        self.newest = self.newest.max(o.newest);
    }

    fn of(md: &Metadata) -> Stat {
        Stat { bytes: md.blocks() * 512, files: u64::from(!md.is_dir()), newest: md.mtime() }
    }
}

#[derive(Default)]
struct Acc {
    bytes: AtomicU64,
    files: AtomicU64,
    newest: AtomicI64,
}

impl Acc {
    fn add(&self, s: &Stat) {
        self.bytes.fetch_add(s.bytes, Relaxed);
        self.files.fetch_add(s.files, Relaxed);
        self.newest.fetch_max(s.newest, Relaxed);
    }

    fn get(&self) -> Stat {
        Stat { bytes: self.bytes.load(Relaxed), files: self.files.load(Relaxed), newest: self.newest.load(Relaxed) }
    }
}

struct Shared<'a> {
    /// Directories still to read (with their root index) and how many are being read now.
    queue: Mutex<(Vec<(PathBuf, usize)>, usize)>,
    wake: Condvar,
    accs: &'a [Acc],
    devs: &'a [u64],
    links: Mutex<HashSet<(u64, u64)>>,
}

impl Shared<'_> {
    fn first_link(&self, md: &Metadata) -> bool {
        md.is_dir() || md.nlink() < 2 || self.links.lock().unwrap().insert((md.dev(), md.ino()))
    }

    fn work(&self) {
        loop {
            let job = {
                let mut q = self.queue.lock().unwrap();
                loop {
                    if let Some(j) = q.0.pop() {
                        q.1 += 1;
                        break Some(j);
                    }
                    if q.1 == 0 {
                        break None;
                    }
                    q = self.wake.wait(q).unwrap();
                }
            };
            let Some((dir, root)) = job else {
                self.wake.notify_all();
                return;
            };
            let subdirs = self.read(&dir, root);
            let mut q = self.queue.lock().unwrap();
            let added = !subdirs.is_empty();
            q.0.extend(subdirs);
            q.1 -= 1;
            let finished = q.1 == 0 && q.0.is_empty();
            drop(q);
            if added || finished {
                self.wake.notify_all();
            }
        }
    }

    fn read(&self, dir: &Path, root: usize) -> Vec<(PathBuf, usize)> {
        let mut subdirs = Vec::new();
        let Ok(entries) = fs::read_dir(dir) else { return subdirs };
        let mut st = Stat::default();
        for e in entries.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                if md.dev() != self.devs[root] {
                    continue;
                }
                subdirs.push((e.path(), root));
            } else if !self.first_link(&md) {
                continue;
            }
            st.add(&Stat::of(&md));
        }
        self.accs[root].add(&st);
        subdirs
    }
}

/// Total size of each path (file or folder), measured in parallel.
pub fn measure(roots: &[PathBuf]) -> Vec<Stat> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8) * 2;
    measure_with(roots, threads, false)
}

extern "C" {
    fn setpriority(which: i32, who: u32, prio: i32) -> i32;
}

/// Puts the calling thread in macOS background mode: lowest CPU and disk priority.
fn background_thread() {
    const PRIO_DARWIN_THREAD: i32 = 3;
    const PRIO_DARWIN_BG: i32 = 0x1000;
    // SAFETY: only changes the scheduling class of the calling thread.
    unsafe {
        setpriority(PRIO_DARWIN_THREAD, 0, PRIO_DARWIN_BG);
    }
}

/// `measure` with a set number of threads; `gentle` runs them at background priority.
pub fn measure_with(roots: &[PathBuf], threads: usize, gentle: bool) -> Vec<Stat> {
    let metas: Vec<Option<Metadata>> = roots.iter().map(|r| fs::symlink_metadata(r).ok()).collect();
    let devs: Vec<u64> = metas.iter().map(|m| m.as_ref().map_or(0, |m| m.dev())).collect();
    let accs: Vec<Acc> = roots.iter().map(|_| Acc::default()).collect();
    let shared = Shared {
        queue: Mutex::new((Vec::new(), 0)),
        wake: Condvar::new(),
        accs: &accs,
        devs: &devs,
        links: Mutex::new(HashSet::new()),
    };
    {
        let mut q = shared.queue.lock().unwrap();
        for (i, md) in metas.iter().enumerate() {
            let Some(md) = md else { continue };
            if shared.first_link(md) {
                accs[i].add(&Stat::of(md));
            }
            if md.is_dir() {
                q.0.push((roots[i].clone(), i));
            }
        }
    }
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| {
                if gentle {
                    background_thread();
                }
                shared.work()
            });
        }
    });
    accs.iter().map(Acc::get).collect()
}

pub struct Node {
    pub path: PathBuf,
    pub parent: usize,
    pub depth: usize,
    pub is_dir: bool,
    pub stat: Stat,
}

/// Sizes of everything under `root` down to `depth` levels, in one walk.
/// `nodes[0]` is the root; every node comes after its parent.
pub fn tree(root: &Path, depth: usize) -> Vec<Node> {
    let root_md = fs::symlink_metadata(root).ok();
    let dev = root_md.as_ref().map_or(0, |m| m.dev());
    let mut nodes = vec![Node {
        path: root.to_path_buf(),
        parent: 0,
        depth: 0,
        is_dir: root_md.as_ref().is_some_and(|m| m.is_dir()),
        stat: Stat::default(),
    }];
    let mut leaves = Vec::new();
    let mut i = 0;
    while i < nodes.len() {
        if nodes[i].is_dir && nodes[i].depth < depth {
            if let Ok(md) = fs::symlink_metadata(&nodes[i].path) {
                nodes[i].stat = Stat::of(&md);
            }
            let child_depth = nodes[i].depth + 1;
            if let Ok(entries) = fs::read_dir(&nodes[i].path) {
                for e in entries.flatten() {
                    let Ok(md) = e.metadata() else { continue };
                    if md.is_dir() && md.dev() != dev {
                        continue;
                    }
                    let stat = if md.is_dir() { Stat::default() } else { Stat::of(&md) };
                    nodes.push(Node { path: e.path(), parent: i, depth: child_depth, is_dir: md.is_dir(), stat });
                }
            }
        } else if nodes[i].is_dir || i == 0 {
            leaves.push(i);
        }
        i += 1;
    }
    let paths: Vec<PathBuf> = leaves.iter().map(|&i| nodes[i].path.clone()).collect();
    for (&i, s) in leaves.iter().zip(measure(&paths)) {
        nodes[i].stat = s;
    }
    for i in (1..nodes.len()).rev() {
        let (s, p) = (nodes[i].stat, nodes[i].parent);
        nodes[p].stat.add(&s);
    }
    nodes
}
