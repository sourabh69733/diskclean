//! Who talks to whom, and what a process does inside: pipes, sockets, open
//! files and threads, as the kernel lists them. Never what is said or read.
//! Only processes of the same user can be looked into.

use crate::sys;
use eframe::egui;
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, size: i32) -> i32;
    fn proc_pidfdinfo(pid: i32, fd: i32, flavor: i32, buffer: *mut c_void, size: i32) -> i32;
}

const VNODE: u32 = 1;
const SOCKET: u32 = 2;
const PIPE: u32 = 6;

/// Open descriptors as (number, type).
fn descriptors(pid: u32) -> Vec<(i32, u32)> {
    const PROC_PIDLISTFDS: i32 = 1;
    // SAFETY: with no buffer it only says how much room is needed.
    let need = unsafe { proc_pidinfo(pid as i32, PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if need <= 0 {
        return Vec::new();
    }
    let mut v = vec![(0i32, 0u32); need as usize / 8 + 16];
    // SAFETY: the kernel writes pairs of 4-byte numbers, at most the size given.
    let n = unsafe { proc_pidinfo(pid as i32, PROC_PIDLISTFDS, 0, v.as_mut_ptr().cast(), (v.len() * 8) as i32) };
    v.truncate(n.max(0) as usize / 8);
    v
}

/// What the kernel knows about one descriptor.
fn info<const N: usize>(pid: u32, fd: i32, flavor: i32) -> Option<[u8; N]> {
    let mut b = [0u8; N];
    // SAFETY: writes at most N bytes.
    (unsafe { proc_pidfdinfo(pid as i32, fd, flavor, b.as_mut_ptr().cast(), N as i32) } == N as i32).then_some(b)
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_ne_bytes(b[at..at + 8].try_into().unwrap())
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum How {
    Pipe,
    /// A socket inside this Mac.
    Socket,
    /// A network connection from this Mac to itself.
    Net,
}

/// Two processes and how many ways of each kind join them.
pub type Links = BTreeMap<(u32, u32, How), u32>;

/// One end of a connection, and the end it needs on the other side.
type End = (How, [u64; 4]);

fn ends(pid: u32) -> Vec<(End, End)> {
    let mut v = Vec::new();
    for (fd, kind) in descriptors(pid) {
        if kind == PIPE {
            if let Some(b) = info::<184>(pid, fd, 6) {
                let (own, peer) = (u64_at(&b, 160), u64_at(&b, 168));
                if own != 0 && peer != 0 {
                    v.push(((How::Pipe, [own, 0, 0, 0]), (How::Pipe, [peer, 0, 0, 0])));
                }
            }
        } else if kind == SOCKET {
            let Some(b) = info::<792>(pid, fd, 3) else { continue };
            match u32_at(&b, 256) {
                3 => {
                    let (own, peer) = (u64_at(&b, 160), u64_at(&b, 264));
                    if own != 0 && peer != 0 {
                        v.push(((How::Socket, [own, 0, 0, 0]), (How::Socket, [peer, 0, 0, 0])));
                    }
                }
                // Connected TCP: both addresses, both ports.
                2 if u32_at(&b, 344) == 4 => {
                    let there = [u64_at(&b, 296), u64_at(&b, 304), u32_at(&b, 264) as u64];
                    let here = [u64_at(&b, 312), u64_at(&b, 320), u32_at(&b, 268) as u64];
                    // Only to itself: then both ends are on this Mac.
                    if there[..2] == here[..2] {
                        let k = |a: u64, z: u64| (How::Net, [here[0], here[1], a, z]);
                        v.push((k(here[2], there[2]), k(there[2], here[2])));
                    }
                }
                _ => {}
            }
        }
    }
    v
}

/// Joins ends that belong together. An end nobody shows makes no link.
fn join(all: &[(u32, Vec<(End, End)>)]) -> Links {
    let mut owner: HashMap<&End, Vec<u32>> = HashMap::new();
    for (pid, e) in all {
        for (own, _) in e {
            owner.entry(own).or_default().push(*pid);
        }
    }
    let mut m = Links::new();
    for (pid, e) in all {
        for (own, peer) in e {
            for other in owner.get(peer).into_iter().flatten().filter(|o| *o > pid) {
                *m.entry((*pid, *other, own.0)).or_insert(0) += 1;
            }
        }
    }
    m
}

pub fn links(pids: &[u32]) -> Links {
    join(&pids.iter().map(|p| (*p, ends(*p))).filter(|x| !x.1.is_empty()).collect::<Vec<_>>())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub id: u64,
    pub name: String,
    /// Share of one core since the last look.
    pub cpu: f32,
    spent: u64,
}

impl Thread {
    #[cfg(test)]
    pub fn new(id: u64, name: &str, cpu: f32) -> Thread {
        Thread { id, name: name.into(), cpu, spent: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    Open,
    Reading,
    Writing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpenFile {
    pub fd: i32,
    pub path: String,
    pub size: u64,
    pub at: u64,
    writes: bool,
    pub doing: Doing,
}

impl OpenFile {
    #[cfg(test)]
    pub fn new(fd: i32, path: &str, size: u64, doing: Doing) -> OpenFile {
        OpenFile { fd, path: path.into(), size, at: 0, writes: false, doing }
    }
}

/// One look into a process.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub threads: Vec<Thread>,
    pub files: Vec<OpenFile>,
    /// Pipes and sockets.
    pub lines: usize,
    pub taken: Option<Instant>,
}

/// CPU time and name of every thread.
fn threads(pid: u32) -> Vec<Thread> {
    let mut ids = vec![0u64; 4096];
    // SAFETY: PROC_PIDLISTTHREADS (6) writes 8-byte numbers, at most the size given.
    let n = unsafe { proc_pidinfo(pid as i32, 6, 0, ids.as_mut_ptr().cast(), (ids.len() * 8) as i32) };
    ids.truncate(n.max(0) as usize / 8);
    ids.into_iter()
        .filter_map(|id| {
            let mut b = [0u8; 112];
            // SAFETY: PROC_PIDTHREADINFO (5) writes one proc_threadinfo, 112 bytes.
            if unsafe { proc_pidinfo(pid as i32, 5, id, b.as_mut_ptr().cast(), 112) } != 112 {
                return None;
            }
            let name = b[48..].split(|c| *c == 0).next().unwrap_or(&[]);
            Some(Thread { id, name: String::from_utf8_lossy(name).to_string(), cpu: 0.0, spent: u64_at(&b, 0) + u64_at(&b, 8) })
        })
        .collect()
}

fn files(pid: u32) -> (Vec<OpenFile>, usize) {
    let (mut v, mut lines) = (Vec::new(), 0);
    for (fd, kind) in descriptors(pid) {
        if kind != VNODE {
            lines += (kind == PIPE || kind == SOCKET) as usize;
            continue;
        }
        let Some(b) = info::<1200>(pid, fd, 2) else { continue };
        // Only plain files.
        if b[29] & 0xF0 != 0x80 {
            continue;
        }
        let path = String::from_utf8_lossy(b[176..].split(|c| *c == 0).next().unwrap_or(&[])).to_string();
        if !path.is_empty() {
            v.push(OpenFile { fd, path, size: u64_at(&b, 112), at: u64_at(&b, 8), writes: u32_at(&b, 0) & 2 != 0, doing: Doing::Open });
        }
    }
    (v, lines)
}

/// A new look; what changed since `old` says who works and which file moves.
pub fn look(pid: u32, old: &Look) -> Look {
    let now = Instant::now();
    let (mut threads, (mut files, lines)) = (threads(pid), files(pid));
    if let Some(t) = old.taken {
        let ns = now.duration_since(t).as_nanos().max(1) as f32;
        let was: HashMap<u64, u64> = old.threads.iter().map(|t| (t.id, t.spent)).collect();
        for t in &mut threads {
            t.cpu = was.get(&t.id).map_or(0.0, |w| t.spent.saturating_sub(*w) as f32 / ns);
        }
        let was: HashMap<(i32, &str), (u64, u64)> = old.files.iter().map(|f| ((f.fd, f.path.as_str()), (f.at, f.size))).collect();
        for f in &mut files {
            if let Some((at, size)) = was.get(&(f.fd, f.path.as_str())) {
                f.doing = if f.size != *size || (f.at != *at && f.writes) {
                    Doing::Writing
                } else if f.at != *at {
                    Doing::Reading
                } else {
                    Doing::Open
                };
            }
        }
    }
    Look { threads, files, lines, taken: Some(now) }
}

struct State<T> {
    value: T,
    asked: Option<Instant>,
    of: u32,
    running: bool,
}

impl<T: Default> Default for State<T> {
    fn default() -> Self {
        State { value: T::default(), asked: None, of: 0, running: false }
    }
}

/// Links of the whole Mac, new every 5 s while asked for.
#[derive(Default)]
pub struct Wires {
    state: Arc<Mutex<State<Arc<Links>>>>,
}

impl Wires {
    pub fn keep(&self, ctx: &egui::Context) -> Arc<Links> {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if !s.running {
            s.running = true;
            let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
            sys::thread("links", move || loop {
                let new = Arc::new(links(&sys::pids()));
                let mut s = state.lock().unwrap();
                if s.value != new {
                    s.value = new;
                    ctx.request_repaint_after(sys::SOON);
                }
                drop(s);
                std::thread::sleep(Duration::from_secs(5));
                let mut s = state.lock().unwrap();
                if s.asked.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
                    s.running = false;
                    return;
                }
            });
        }
        Arc::clone(&s.value)
    }
}

/// The inside of one process, twice a second while asked for.
#[derive(Default)]
pub struct Eyes {
    state: Arc<Mutex<State<Look>>>,
}

impl Eyes {
    /// The last look, without asking for a new one.
    pub fn last(&self, pid: u32) -> Look {
        let s = self.state.lock().unwrap();
        if s.of == pid { s.value.clone() } else { Look::default() }
    }

    pub fn keep(&self, pid: u32, ctx: &egui::Context) -> Look {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if s.of != pid {
            (s.of, s.value) = (pid, Look::default());
        }
        if !s.running {
            s.running = true;
            let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
            sys::thread("inside", move || loop {
                let (pid, old) = {
                    let mut s = state.lock().unwrap();
                    if s.asked.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                        s.running = false;
                        return;
                    }
                    (s.of, s.value.clone())
                };
                let new = look(pid, &old);
                let mut s = state.lock().unwrap();
                if s.of == pid {
                    s.value = new;
                    ctx.request_repaint_after(sys::SOON);
                }
                drop(s);
                std::thread::sleep(Duration::from_millis(500));
            });
        }
        s.value.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::process::{Command, Stdio};

    fn between(l: &Links, a: u32, b: u32, how: How) -> u32 {
        l.get(&(a.min(b), a.max(b), how)).copied().unwrap_or(0)
    }

    #[test]
    fn a_pipe_a_socket_and_a_connection_are_found() {
        let me = std::process::id();
        let mut cat = Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        // The child gets one end of a socket pair as its input.
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut sock = Command::new("cat").stdin(Stdio::from(std::os::fd::OwnedFd::from(theirs))).stdout(Stdio::null()).spawn().unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let near = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let far = l.accept().unwrap().0;
        let mut tcp = Command::new("cat").stdin(Stdio::from(std::os::fd::OwnedFd::from(far))).stdout(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let t = Instant::now();
        let all = links(&sys::pids());
        eprintln!("{} links in {:.1} ms", all.len(), t.elapsed().as_secs_f64() * 1e3);
        assert!(between(&all, me, cat.id(), How::Pipe) >= 1);
        assert_eq!(between(&all, me, sock.id(), How::Socket), 1);
        assert_eq!(between(&all, me, tcp.id(), How::Net), 1);
        assert_eq!(between(&all, cat.id(), sock.id(), How::Pipe), 0, "not with each other");
        drop((ours, near, cat.stdin.take()));
        for c in [&mut cat, &mut sock, &mut tcp] {
            let _ = c.wait();
        }
    }

    #[test]
    fn an_end_nobody_shows_makes_no_link() {
        let e = |a: u64, b: u64| ((How::Socket, [a, 0, 0, 0]), (How::Socket, [b, 0, 0, 0]));
        assert!(join(&[(1, vec![e(10, 99)]), (2, vec![e(20, 98)])]).is_empty());
        assert_eq!(join(&[(1, vec![e(10, 20)]), (2, vec![e(20, 10)])]).len(), 1);
        assert!(join(&[(1, vec![e(10, 20), e(20, 10)])]).is_empty(), "a process with itself");
    }

    #[test]
    fn a_file_that_is_read_shows_as_being_read() {
        let path = std::env::temp_dir().join(format!("diskclean-look-{}", std::process::id()));
        std::fs::write(&path, vec![1u8; 4 << 20]).unwrap();
        let me = std::process::id();
        let mut f = std::fs::File::open(&path).unwrap();
        let mut w = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        let mut b = vec![0u8; 1 << 20];
        f.read_exact(&mut b).unwrap();
        extern "C" {
            fn clock_gettime_nsec_np(clock: i32) -> u64;
        }
        // SAFETY: reads a clock: the CPU time of this thread (16).
        let spent = || unsafe { clock_gettime_nsec_np(16) } as f32;
        let (from, wall) = (spent(), Instant::now());
        let first = look(me, &Look::default());
        f.read_exact(&mut b).unwrap();
        // Some work for this thread, so that it shows.
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(100) {
            std::hint::black_box(b.iter().map(|x| *x as u64).sum::<u64>());
        }
        let second = look(me, &first);
        // What macOS says this thread got: on a busy Mac far less than a core.
        let got = (spent() - from) / wall.elapsed().as_nanos() as f32;
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let find = |l: &Look, writes: bool| l.files.iter().find(|f| f.path.ends_with(&name) && f.writes == writes).cloned().unwrap();
        assert_eq!(find(&first, false).doing, Doing::Open, "one look cannot tell");
        let f2 = find(&second, false);
        assert_eq!((f2.doing, f2.at, f2.size), (Doing::Reading, 2 << 20, 4 << 20));
        w.write_all(&[2; 100]).unwrap();
        f.seek(SeekFrom::Current(0)).unwrap();
        assert_eq!(find(&look(me, &second), true).doing, Doing::Writing);
        std::fs::remove_file(&path).unwrap();
        let busy = second.threads.iter().map(|t| t.cpu).fold(0.0, f32::max);
        assert!(got > 0.02 && second.threads.iter().any(|t| (t.cpu / got - 1.0).abs() < 0.35), "{got} of a core, busiest {busy}");
    }

    #[test]
    fn other_users_stay_closed() {
        // Process 1 belongs to root.
        assert!(look(1, &Look::default()).threads.is_empty() || sys::uid() == 0);
        assert!(ends(1).is_empty() || sys::uid() == 0);
    }
}
