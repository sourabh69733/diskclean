//! Which programs start and quit, as it happens. The kernel tells us about
//! every fork and exit, so also programs that live a few milliseconds are
//! seen. Runs only while a view asks for it.

use crate::{monitor, sys};
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// News are handed over this often. A program that came and went in between
/// is one piece of news: a visit.
const EVERY: Duration = Duration::from_millis(250);
/// A new process has its parent's name until it loads its own program.
const NAMED: Duration = Duration::from_millis(60);
const FORGET: Duration = Duration::from_secs(3);
/// News kept for a view that is slow to fetch them. The rest is only counted.
const KEEP: usize = 2000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Kevent {
    ident: usize,
    filter: i16,
    flags: u16,
    fflags: u32,
    data: isize,
    udata: *mut c_void,
}

extern "C" {
    fn kqueue() -> i32;
    fn kevent(kq: i32, changes: *const Kevent, n: i32, events: *mut Kevent, max: i32, timeout: *const [i64; 2]) -> i32;
    fn close(fd: i32) -> i32;
}

const EVFILT_PROC: i16 = -5;
const EV_ADD: u16 = 0x1;
const EV_CLEAR: u16 = 0x20;
const NOTE_EXIT: u32 = 0x8000_0000;
const NOTE_FORK: u32 = 0x4000_0000;
const NOTE_EXEC: u32 = 0x2000_0000;
const NONE: Kevent = Kevent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: std::ptr::null_mut() };

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Started and still there.
    In,
    Out,
    /// Started and quit within a moment.
    Visit,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Who {
    pub pid: u32,
    /// The program's file name.
    pub name: String,
    /// The app it belongs to, as everywhere in diskclean.
    pub app: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    pub kind: Kind,
    pub who: Who,
    /// Who started it. Empty when that one was gone already.
    pub by: Who,
    /// None: it was here before we looked.
    pub lived: Option<Duration>,
}

fn who(pid: u32) -> Option<Who> {
    let path = sys::path_of(pid).map(PathBuf::from);
    let name = match &path {
        Some(p) => p.file_name()?.to_string_lossy().to_string(),
        None => sys::parent_of(pid)?.1,
    };
    Some(Who { pid, app: monitor::app_name(&name, path.as_deref()), name })
}

struct Known {
    who: Who,
    by: Who,
    born: Option<Instant>,
    /// Already told as started.
    told: bool,
    /// Runs its own program, not a copy of its parent.
    own: bool,
    gone: Option<Instant>,
}

/// An open kernel queue that watches every process.
struct Watch {
    kq: i32,
    known: HashMap<u32, Known>,
    /// Told as gone, but still listed until the parent has noticed.
    dead: HashSet<u32>,
    out: Vec<Move>,
    listed: Instant,
}

impl Watch {
    fn open() -> Option<Watch> {
        // SAFETY: no arguments; the result is checked.
        let kq = unsafe { kqueue() };
        if kq < 0 {
            return None;
        }
        let mut w = Watch { kq, known: HashMap::new(), dead: HashSet::new(), out: Vec::new(), listed: Instant::now() };
        for pid in sys::pids() {
            if w.add(pid) {
                let known = Known { who: who(pid).unwrap_or_default(), by: Who::default(), born: None, told: true, own: true, gone: None };
                w.known.insert(pid, known);
            }
        }
        // Started while we were busy with the others.
        w.list(None);
        Some(w)
    }

    /// False if the process is gone.
    fn add(&self, pid: u32) -> bool {
        let e = Kevent { ident: pid as usize, filter: EVFILT_PROC, flags: EV_ADD | EV_CLEAR, fflags: NOTE_FORK | NOTE_EXEC | NOTE_EXIT, ..NONE };
        // SAFETY: one change, no room for events.
        unsafe { kevent(self.kq, &e, 1, std::ptr::null_mut(), 0, std::ptr::null()) == 0 }
    }

    /// Finds the processes we do not know yet. `forked`: the only one that
    /// started something since the last look.
    fn list(&mut self, forked: Option<u32>) {
        self.listed = Instant::now();
        let pids = sys::pids();
        if !self.dead.is_empty() {
            let here: HashSet<u32> = pids.iter().copied().collect();
            self.dead.retain(|p| here.contains(p));
        }
        for pid in pids {
            if pid == 0 || self.known.get(&pid).is_some_and(|k| k.gone.is_none()) {
                continue;
            }
            // Asked first: a program that does little is gone in a moment.
            let parent = sys::parent_of(pid).map(|p| p.0);
            let alive = self.add(pid);
            if !alive && (self.dead.contains(&pid) || self.known.contains_key(&pid)) {
                continue;
            }
            self.dead.remove(&pid);
            // The number of a process that just quit: tell about that one first.
            if let Some(k) = self.known.remove(&pid) {
                self.tell(k);
            }
            let now = Instant::now();
            let by = parent.or(forked).and_then(|p| self.known.get(&p)).map(|k| k.who.clone()).unwrap_or_default();
            // It may have loaded its program before we started to watch it.
            let me = who(pid);
            let own = me.as_ref().is_some_and(|m| m.name != by.name);
            let who = me.unwrap_or(Who { pid, ..by.clone() });
            self.known.insert(pid, Known { who, by, born: Some(now), told: false, own, gone: (!alive).then_some(now) });
        }
    }

    /// Waits for news from the kernel, at most `wait`.
    fn step(&mut self, wait: Duration) {
        let mut ev = [NONE; 128];
        let t = [wait.as_secs() as i64, wait.subsec_nanos() as i64];
        // SAFETY: room for 128 events, and a timespec.
        let n = unsafe { kevent(self.kq, std::ptr::null(), 0, ev.as_mut_ptr(), ev.len() as i32, &t) }.max(0) as usize;
        let now = Instant::now();
        // First the new ones: one of them may quit in this same batch.
        let mut forks = ev[..n].iter().filter(|e| e.fflags & NOTE_FORK != 0).map(|e| e.ident as u32);
        if let Some(first) = forks.next() {
            let mut only = forks.next().is_none().then_some(first);
            // In a storm one look finds many.
            if let Some(rest) = Duration::from_millis(1).checked_sub(self.listed.elapsed()) {
                std::thread::sleep(rest);
                // Somebody else may have started something meanwhile.
                only = None;
            }
            self.list(only);
        }
        for e in &ev[..n] {
            let pid = e.ident as u32;
            let Some(k) = self.known.get_mut(&pid) else { continue };
            if e.fflags & NOTE_EXEC != 0 {
                if let Some(w) = who(pid) {
                    (k.who, k.own) = (w, true);
                }
            }
            if e.fflags & NOTE_EXIT != 0 && k.gone.is_none() {
                k.gone = Some(now);
            }
        }
    }

    fn tell(&mut self, k: Known) {
        let kind = match (k.told, k.gone.is_some()) {
            (_, true) if k.told => Kind::Out,
            (_, true) => Kind::Visit,
            _ => Kind::In,
        };
        let lived = k.born.map(|b| k.gone.unwrap_or_else(Instant::now) - b);
        self.out.push(Move { kind, who: k.who, by: k.by, lived });
    }

    /// Everything that is certain by now.
    fn news(&mut self) -> Vec<Move> {
        let gone: Vec<u32> = self.known.iter().filter(|k| k.1.gone.is_some()).map(|k| *k.0).collect();
        for pid in gone {
            if let Some(k) = self.known.remove(&pid) {
                self.dead.insert(pid);
                self.tell(k);
            }
        }
        for (pid, k) in self.known.iter_mut().filter(|k| !k.1.told && k.1.born.is_some_and(|b| b.elapsed() >= NAMED)) {
            if !k.own {
                if let Some(w) = who(*pid) {
                    k.who = w;
                }
            }
            k.told = true;
            self.out.push(Move { kind: Kind::In, who: k.who.clone(), by: k.by.clone(), lived: None });
        }
        std::mem::take(&mut self.out)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: our own descriptor, closed once.
        unsafe { close(self.kq) };
    }
}

#[derive(Default)]
pub struct State {
    news: Vec<Move>,
    asked: Option<Instant>,
    running: bool,
}

impl State {
    fn put(&mut self, mut new: Vec<Move>) {
        let room = KEEP.saturating_sub(self.news.len());
        new.truncate(room);
        self.news.append(&mut new);
    }
}

#[derive(Default)]
pub struct Feed {
    state: Arc<Mutex<State>>,
}

impl Feed {
    /// Called on every frame of a view that shows the news; takes them.
    pub fn take(&self, ctx: &egui::Context) -> Vec<Move> {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if !s.running {
            s.running = true;
            s.news.clear();
            let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
            sys::thread("moves", move || run(&state, &ctx));
        }
        std::mem::take(&mut s.news)
    }
}

fn run(state: &Mutex<State>, ctx: &egui::Context) {
    let mut watch = Watch::open();
    loop {
        let t = Instant::now();
        match &mut watch {
            Some(w) => {
                while let Some(rest) = EVERY.checked_sub(t.elapsed()) {
                    w.step(rest);
                }
            }
            None => std::thread::sleep(EVERY),
        }
        let new = watch.as_mut().map(Watch::news).unwrap_or_default();
        let mut s = state.lock().unwrap();
        if s.asked.is_none_or(|t| t.elapsed() > FORGET) {
            s.running = false;
            return;
        }
        if !new.is_empty() {
            s.put(new);
            drop(s);
            ctx.request_repaint_after(sys::SOON);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn collect(w: &mut Watch, secs: f64) -> Vec<Move> {
        let (t, mut all) = (Instant::now(), Vec::new());
        while t.elapsed().as_secs_f64() < secs {
            w.step(Duration::from_millis(50));
            all.extend(w.news());
        }
        all
    }

    /// Until all are through, however slow a busy Mac is, and a little longer.
    fn collect_all(w: &mut Watch, kids: std::thread::JoinHandle<Vec<u32>>) -> (Vec<Move>, Vec<u32>) {
        let mut all = Vec::new();
        while !kids.is_finished() {
            all.extend(collect(w, 0.1));
        }
        all.extend(collect(w, 0.8));
        (all, kids.join().unwrap())
    }

    /// Starts 40 programs that do nothing; how many were seen with their parent.
    fn see_short_ones() -> usize {
        let mut w = Watch::open().unwrap();
        let kids = std::thread::spawn(|| {
            (0..40)
                .map(|_| {
                    let mut c = Command::new("/usr/bin/true").spawn().unwrap();
                    let _ = c.wait();
                    std::thread::sleep(Duration::from_millis(15));
                    c.id()
                })
                .collect::<Vec<u32>>()
        });
        let (all, kids) = collect_all(&mut w, kids);
        let mine: Vec<&Move> = all.iter().filter(|m| m.kind != Kind::Out && kids.contains(&m.who.pid) && m.by.pid == std::process::id()).collect();
        let mut pids: Vec<u32> = mine.iter().map(|m| m.who.pid).collect();
        pids.sort_unstable();
        pids.dedup();
        assert_eq!(pids.len(), mine.len(), "each only once");
        assert!(all.iter().filter(|m| kids.contains(&m.who.pid)).all(|m| m.by.pid == 0 || m.by.pid == std::process::id()), "never a wrong parent");
        // On a busy Mac one may live long enough to be told as two news.
        let left = |m: &Move| all.iter().any(|o| o.kind == Kind::Out && o.who.pid == m.who.pid);
        assert!(mine.iter().all(|m| if m.kind == Kind::Visit { m.lived.unwrap() < Duration::from_millis(500) } else { left(m) }), "{mine:?}");
        mine.len()
    }

    /// One that is gone within a millisecond can be missed, and the panel
    /// about what is real says so. It must stay rare; a busy Mac gets three
    /// chances.
    #[test]
    fn short_programs_are_seen_with_their_parent() {
        let mut seen = Vec::new();
        while seen.len() < 3 && seen.last().is_none_or(|n| *n < 37) {
            seen.push(see_short_ones());
        }
        assert!(seen.last().unwrap() >= &37, "{seen:?} of 40");
    }

    /// One that lives a millisecond can be gone before its name is read; one
    /// that lives a little longer has it.
    #[test]
    fn short_programs_have_their_own_name() {
        let mut w = Watch::open().unwrap();
        let kids = std::thread::spawn(|| {
            (0..15)
                .map(|_| {
                    let mut c = Command::new("/bin/sleep").arg("0.04").spawn().unwrap();
                    let _ = c.wait();
                    c.id()
                })
                .collect::<Vec<u32>>()
        });
        let (all, kids) = collect_all(&mut w, kids);
        let names: Vec<&str> = all.iter().filter(|m| m.kind != Kind::Out && kids.contains(&m.who.pid)).map(|m| m.who.name.as_str()).collect();
        assert_eq!(names, ["sleep"; 15]);
    }

    #[test]
    fn a_program_moves_in_and_out() {
        let mut w = Watch::open().unwrap();
        let mut c = Command::new("/bin/sleep").arg("30").stdout(Stdio::null()).spawn().unwrap();
        let came = collect(&mut w, 0.5);
        let _ = c.kill();
        let _ = c.wait();
        let went = collect(&mut w, 0.4);
        let of = |v: &[Move]| v.iter().filter(|m| m.who.pid == c.id()).cloned().collect::<Vec<_>>();
        let (came, went) = (of(&came), of(&went));
        assert_eq!((came.len(), went.len()), (1, 1), "{came:?} {went:?}");
        assert_eq!((came[0].kind, came[0].who.name.as_str(), came[0].by.pid), (Kind::In, "sleep", std::process::id()));
        assert_eq!((went[0].kind, went[0].who.name.as_str()), (Kind::Out, "sleep"));
        assert!(went[0].lived.unwrap() > Duration::from_millis(400));
    }

    #[test]
    fn unread_news_do_not_pile_up() {
        let m = Move { kind: Kind::In, who: Who::default(), by: Who::default(), lived: None };
        let mut s = State::default();
        for _ in 0..5 {
            s.put(vec![m.clone(); 900]);
        }
        assert_eq!(s.news.len(), KEEP);
    }
}
