//! Watches which process starts which, all the time, and books the energy of
//! each to its cause (`cause.rs`). Runs in the menu bar item, which is always
//! there; the app does it while there is none. Only one at a time: it owns a
//! socket, where the others ask for the state of things.

use crate::cause::{self, Facts, Report, Tallies, Tally, Tree, Use};
use crate::{monitor, procs, record, sys};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LOOK: Duration = Duration::from_secs(5);
/// One entry in the file covers this much.
const STRETCH: f64 = 300.0;
const KEEP_DAYS: i64 = 14;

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
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    fn proc_listpids(kind: u32, info: u32, buffer: *mut u32, size: i32) -> i32;
}

const EVFILT_PROC: i16 = -5;
const EV_ADD: u16 = 0x1;
const EV_CLEAR: u16 = 0x20;
const NOTE_EXIT: u32 = 0x8000_0000;
const NOTE_FORK: u32 = 0x4000_0000;
const NOTE_EXEC: u32 = 0x2000_0000;
const NONE: Kevent = Kevent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: std::ptr::null_mut() };

fn children(pid: u32) -> Vec<u32> {
    const PROC_PPID_ONLY: u32 = 6;
    let mut v = [0u32; 512];
    // SAFETY: the kernel writes at most the given number of bytes.
    let n = unsafe { proc_listpids(PROC_PPID_ONLY, pid, v.as_mut_ptr(), std::mem::size_of_val(&v) as i32) }.max(0) as usize / 4;
    v[..n.min(v.len())].iter().copied().filter(|p| *p != 0).collect()
}

/// Processes that macOS runs as services, with a job of their own.
fn services() -> HashSet<u32> {
    let out = sys::run("launchctl", &["list"], Duration::from_secs(5)).unwrap_or_default();
    // Apps have a job too; its name starts with "application.".
    out.lines().filter(|l| !l.contains("\tapplication.")).filter_map(|l| l.split('\t').next()?.parse().ok()).collect()
}

pub fn facts(l: &procs::Line) -> Facts {
    let path = sys::path_of(l.pid).unwrap_or_default();
    let name = path.rsplit('/').next().filter(|n| !n.is_empty()).map_or_else(|| l.name(), str::to_string);
    let app = monitor::app_of(l.pid, &name, Some(std::path::Path::new(&path)));
    let folder = sys::folder_of(l.pid).and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string())).unwrap_or_default();
    let tick = sys::tick_ns() / 1e9;
    let (cpu, kids) = sys::used(l.pid).map_or((0.0, 0.0), |u| (u.ticks as f64 * tick, u.kids as f64 * tick));
    let (words, session) = procs::words(l.pid);
    Facts { service: false, session, cpu, kids, pid: l.pid, parent: l.parent, group: l.group, start: l.start, words, app, folder, path: if path.is_empty() { l.name() } else { path } }
}

pub struct Tracer {
    kq: i32,
    pub tree: Tree,
    meter: monitor::Meter,
    began: Instant,
    looked: Instant,
}

impl Drop for Tracer {
    fn drop(&mut self) {
        // SAFETY: our own descriptor, closed once.
        unsafe { close(self.kq) };
    }
}

impl Tracer {
    pub fn open() -> Option<Tracer> {
        // SAFETY: no arguments; the result is checked.
        let kq = unsafe { kqueue() };
        if kq < 0 {
            return None;
        }
        let mut t = Tracer { kq, tree: Tree::default(), meter: monitor::Meter::open(), began: Instant::now(), looked: Instant::now() };
        t.sweep(false);
        // Started while we were busy with the others.
        t.sweep(true);
        Some(t)
    }

    /// Seconds on a clock that always goes on.
    pub fn now(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }

    fn follow(&self, pid: u32) -> bool {
        let e = Kevent { ident: pid as usize, filter: EVFILT_PROC, flags: EV_ADD | EV_CLEAR, fflags: NOTE_FORK | NOTE_EXEC | NOTE_EXIT, ..NONE };
        // SAFETY: one change, no room for events.
        unsafe { kevent(self.kq, &e, 1, std::ptr::null_mut(), 0, std::ptr::null()) == 0 }
    }

    /// Compares with the whole list of the kernel, in case something was missed.
    fn sweep(&mut self, new: bool) {
        let mut list = procs::list();
        // Parents first, so that children find them.
        list.sort_by_key(|l| (l.start, l.pid));
        let now = self.now();
        let mut jobs = None;
        for l in &list {
            if !self.tree.knows(l.pid, l.start) && self.follow(l.pid) {
                let mut f = facts(l);
                if l.parent == 1 && !f.path.starts_with("/System/") {
                    f.service = jobs.get_or_insert_with(services).contains(&l.pid);
                }
                self.tree.add(f, now, new);
            }
        }
        let here: HashSet<u32> = list.iter().map(|l| l.pid).collect();
        for pid in self.tree.pids() {
            if !here.contains(&pid) {
                self.tree.quit(pid, now);
            }
        }
    }

    /// Takes news from the kernel, for at most `wait`.
    pub fn step(&mut self, wait: Duration) {
        let mut ev = [NONE; 128];
        let t = [wait.as_secs() as i64, wait.subsec_nanos() as i64];
        // SAFETY: room for 128 events, and a timespec.
        let n = unsafe { kevent(self.kq, std::ptr::null(), 0, ev.as_mut_ptr(), ev.len() as i32, &t) }.max(0) as usize;
        let now = self.now();
        // First the new ones: a parent may quit in this same batch.
        for e in ev[..n].iter().filter(|e| e.fflags & NOTE_FORK != 0) {
            self.born(e.ident as u32, now);
        }
        for e in &ev[..n] {
            let pid = e.ident as u32;
            if e.fflags & NOTE_EXEC != 0 && e.fflags & NOTE_EXIT == 0 {
                if let Some(l) = procs::one(pid) {
                    self.tree.exec(facts(&l), now);
                }
            }
            if e.fflags & NOTE_EXIT != 0 {
                self.tree.quit(pid, now);
            }
        }
    }

    /// Finds what `parent` started, and what those started before we followed them.
    fn born(&mut self, parent: u32, now: f64) {
        let mut any = false;
        let mut todo = vec![parent];
        while let Some(p) = todo.pop() {
            for pid in children(p) {
                // Its end would have told us, and every look compares the start times.
                if self.tree.has(pid) {
                    continue;
                }
                let Some(l) = procs::one(pid) else { continue };
                if !self.follow(pid) {
                    continue;
                }
                self.tree.add(facts(&l), now, true);
                any = true;
                todo.push(pid);
            }
        }
        if !any {
            self.tree.blink(parent, now);
        }
    }

    /// Measures what everybody used since the last look.
    pub fn look(&mut self) {
        self.looked = Instant::now();
        self.sweep(true);
        let tick = sys::tick_ns() / 1e9;
        let (m, secs) = self.meter.read();
        let mut used: HashMap<u32, Use> = m.into_iter().map(|(pid, j)| (pid, Use { joules: j.cpu + j.gpu, guess: j.guess, secs: j.secs, ..Use::default() })).collect();
        for pid in self.tree.pids() {
            if let Some(u) = sys::used(pid) {
                let e = used.entry(pid).or_default();
                (e.kids, e.mem) = (Some(u.kids as f64 * tick), u.mem);
            }
        }
        let now = self.now();
        self.tree.look(&used, secs, now);
    }

    /// Watches for this long, with a look every few seconds.
    pub fn run_for(&mut self, time: Duration, every: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            let next = (self.looked + every).min(end);
            match next.checked_duration_since(Instant::now()) {
                Some(rest) => self.step(rest),
                None => self.look(),
            }
        }
        self.look();
    }

    pub fn report(&mut self, since: i64) -> Report {
        let now = self.now();
        Report { time: sys::now(), since, ..self.tree.report(now) }
    }
}

// ---------------------------------------------------------------- one for all

fn socket() -> PathBuf {
    record::data_dir().join("causes.sock")
}

pub fn file() -> PathBuf {
    record::data_dir().join("causes.tsv")
}

/// Asks the running tracer.
pub fn ask() -> Option<Report> {
    let mut s = UnixStream::connect(socket()).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut t = String::new();
    s.read_to_string(&mut t).ok()?;
    serde_json::from_str(&t).ok()
}

/// Takes the socket, unless a living tracer has it.
fn own() -> Option<UnixListener> {
    let p = socket();
    if UnixStream::connect(&p).is_ok() {
        return None;
    }
    fs::create_dir_all(record::data_dir()).ok()?;
    let _ = fs::remove_file(&p);
    let l = UnixListener::bind(&p).ok()?;
    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
    Some(l)
}

/// Traces for as long as this program runs, whenever no other does.
#[cfg(feature = "gui")]
pub fn keep(after: Duration) {
    sys::thread("trace", move || {
        std::thread::sleep(after);
        loop {
            // One odd process must not end the watch for good.
            let _ = std::panic::catch_unwind(watch);
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

/// Traces until something goes wrong. False if another one does it.
pub fn watch() -> bool {
    own().map(serve).is_some()
}

fn serve(l: UnixListener) {
    // A busy Mac is when this matters most, and who comes late misses parents
    // that quit at once. It is little work: "user initiated".
    // SAFETY: only changes this thread.
    unsafe { pthread_set_qos_class_self_np(0x19, 0) };
    use std::os::unix::fs::MetadataExt;
    let Some(mut t) = Tracer::open() else { return };
    let since = sys::now();
    let ours = fs::metadata(socket()).map(|m| m.ino()).ok();
    let text = Arc::new(Mutex::new(String::from("{}")));
    let out = Arc::clone(&text);
    sys::thread("answers", move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
            let t = out.lock().unwrap().clone();
            let _ = s.write_all(t.as_bytes());
        }
    });
    let (mut from, mut filled, mut warned) = (sys::now(), 0.0, None);
    loop {
        let before = Instant::now();
        t.run_for(LOOK, LOOK);
        let r = t.report(since);
        filled = r.part.0.max(filled);
        if filled >= STRETCH {
            let (secs, sums) = t.tree.take();
            save(from, secs, &sums);
            (from, filled) = (sys::now(), 0.0);
        }
        if let Ok(s) = serde_json::to_string(&r) {
            *text.lock().unwrap() = s;
        }
        // At most one look at the alerts file in ten minutes.
        if warned.is_none_or(|w: Instant| w.elapsed() > Duration::from_secs(600)) {
            let a = alerts(&r);
            if !a.is_empty() {
                warned = Some(Instant::now());
                record::send_alerts(r.time, a);
            }
        }
        // Somebody removed the socket: nobody can ask us any more.
        if before.elapsed() < LOOK * 4 && fs::metadata(socket()).map(|m| m.ino()).ok() != ours {
            let (secs, sums) = t.tree.take();
            save(from, secs, &sums);
            return;
        }
    }
}

/// Leftovers that cost something. Busy programs have an alert of their own.
fn alerts(r: &Report) -> Vec<(String, i64, String)> {
    r.findings
        .iter()
        .filter(|f| f.sort == cause::Sort::Left && (f.cores >= 0.3 || f.mem >= 1 << 30))
        .map(|f| (format!("left:{}", f.text.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ')), 6 * 3600, format!("{} ({}). diskclean can stop it: Why hot?", f.text, crate::why::cost(f))))
        .collect()
}

fn save(time: i64, secs: f64, sums: &Tallies) {
    let p = file();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        let _ = f.write_all(cause::lines(time, secs, sums).as_bytes());
    }
    // Two weeks are about 6 MB.
    if fs::metadata(&p).is_ok_and(|m| m.len() > 10 << 20) {
        let cut = sys::now() - KEEP_DAYS * 86400;
        if let Ok(t) = fs::read_to_string(&p) {
            let keep: Vec<&str> = t.lines().filter(|l| l.split('\t').next().and_then(|x| x.parse::<i64>().ok()).is_some_and(|x| x >= cut)).collect();
            // Whatever the age, half of it goes when it does not fit.
            let keep = if keep.iter().map(|l| l.len() + 1).sum::<usize>() > 9 << 20 { &keep[keep.len() / 2..] } else { &keep[..] };
            let new = p.with_extension("new");
            if fs::write(&new, keep.join("\n") + "\n").is_ok() {
                let _ = fs::rename(&new, &p);
            }
        }
    }
}

/// Sums over [from, to), with what is not in the file yet.
pub fn history(from: i64, to: i64, live: Option<&Report>) -> (f64, Vec<(cause::Cause, Tally)>) {
    let text = fs::read_to_string(file()).unwrap_or_default();
    let (mut secs, mut m) = cause::sum(&text, from, to);
    if let Some(r) = live.filter(|r| r.time >= from && r.time - (r.part.0 as i64) < to) {
        secs += r.part.0;
        for (c, t) in &r.part.1 {
            m.entry(c.clone()).or_default().add(t);
        }
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by(|a, b| b.1.joules.total_cmp(&a.1.joules));
    (secs, v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cause::Sort;
    use std::process::Command;

    /// The real kernel: a script starts another one and quits. That one lives
    /// on, and starts programs that are too short to be seen.
    #[test]
    fn follows_real_processes() {
        let dir = std::env::temp_dir().join(format!("diskclean-trace-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("first.sh"), "/bin/bash second.sh &\nwhile [ ! -e go ] && [ $SECONDS -lt 25 ]; do sleep 0.1; done\n").unwrap();
        // It ends by itself, whatever happens to this test.
        let second = "echo $$ > new; mv new pid; while [ ! -e go ] && [ $SECONDS -lt 25 ]; do sleep 0.1; done; i=0; while [ $i -lt 40 ]; do /usr/bin/true; i=$((i+1)); done; while [ $SECONDS -lt 25 ]; do :; done\n";
        fs::write(dir.join("second.sh"), second).unwrap();
        let mut t = Tracer::open().unwrap();
        let mut kid = Command::new("/bin/bash").arg("first.sh").current_dir(&dir).spawn().unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        let mut pid = 0;
        while kid.try_wait().unwrap().is_none() && Instant::now() < end {
            t.step(Duration::from_millis(50));
            pid = fs::read_to_string(dir.join("pid")).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(pid);
            // On a busy Mac we may be late: they wait until we have seen them.
            if t.tree.names_up(pid).first().is_some_and(|n| n == "bash second.sh") {
                fs::write(dir.join("go"), "").unwrap();
            }
        }
        t.run_for(Duration::from_secs(4), Duration::from_millis(500));
        let _ = fs::remove_dir_all(&dir);
        let up = t.tree.names_up(pid);
        // The test itself has parents too, so the job is not the script.
        let r = t.report(0);
        let n = r.now.iter().find(|n| n.stop.iter().any(|i| i.pid == pid)).cloned();
        for i in n.iter().flat_map(|n| &n.stop).filter(|i| i.pid == pid) {
            crate::why::stop(&[*i]);
        }
        assert_eq!(up[..2], ["bash second.sh", "bash first.sh"], "the first one has quit but is known");
        let n = n.expect("the script has no cause");
        assert!(n.starts >= 20 && n.cores > 0.01, "{} starts, {} cores", n.starts, n.cores);
        assert!(r.findings.iter().all(|f| f.sort != Sort::Left || !f.text.contains("second.sh")), "too early to call it left behind");
    }
}
