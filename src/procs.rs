//! Every process with its CPU, memory and disk use, once a second. Made to be
//! cheap: one call gives the whole list, one more each process of our own
//! user, and the program file is only looked up when a process is new.

use crate::sys;
use std::collections::HashMap;
use std::ffi::{c_void, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::Instant;

extern "C" {
    fn sysctl(mib: *const i32, n: u32, old: *mut c_void, size: *mut usize, new: *const c_void, new_size: usize) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut u8, size: u32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}

/// `struct kinfo_proc`: its size, and where the fields we use are.
const SIZE: usize = 648;
const STATE: usize = 36;
const PID: usize = 40;
const NAME: usize = 243;
const PARENT: usize = 560;
const GROUP: usize = 564;
/// Quit, but its parent has not asked how it went.
const ZOMBIE: u8 = 5;

/// One line of the kernel's list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub pid: u32,
    pub parent: u32,
    /// Its group: the processes one command of a shell started.
    pub group: u32,
    /// Seconds and microseconds.
    pub start: (i64, i32),
    name: [u8; 16],
}

impl Line {
    /// The first letters of its name.
    pub fn name(&self) -> String {
        String::from_utf8_lossy(self.name.split(|c| *c == 0).next().unwrap_or(&[])).to_string()
    }
}

fn parse(b: &[u8]) -> Vec<Line> {
    let int = |r: &[u8], at: usize| i32::from_ne_bytes(r[at..at + 4].try_into().unwrap());
    b.chunks_exact(SIZE)
        .filter(|r| r[STATE] != ZOMBIE)
        .filter_map(|r| {
            Some(Line {
                pid: u32::try_from(int(r, PID)).ok().filter(|p| *p != 0)?,
                parent: u32::try_from(int(r, PARENT)).unwrap_or(0),
                group: u32::try_from(int(r, GROUP)).unwrap_or(0),
                start: (i64::from_ne_bytes(r[..8].try_into().unwrap()), int(r, 8)),
                name: r[NAME..NAME + 16].try_into().unwrap(),
            })
        })
        .collect()
}

/// Answer of a `sysctl` of any length.
fn ask(mib: &[i32], buf: &mut Vec<u8>) -> bool {
    for _ in 0..4 {
        let mut n = 0;
        // SAFETY: only writes the size it needs.
        if unsafe { sysctl(mib.as_ptr(), mib.len() as u32, std::ptr::null_mut(), &mut n, std::ptr::null(), 0) } != 0 {
            return false;
        }
        // More may start until the next call.
        n += n / 8 + 64;
        buf.resize(n, 0);
        // SAFETY: the kernel writes at most `n` bytes, the length of `buf`.
        if unsafe { sysctl(mib.as_ptr(), mib.len() as u32, buf.as_mut_ptr().cast(), &mut n, std::ptr::null(), 0) } == 0 {
            buf.truncate(n);
            return true;
        }
    }
    false
}

/// Name and file of a program: the name as it was started, because a link has
/// a better one than its file (`claude`, not `2.1.4`). For processes of other
/// users only the file is known.
fn program(pid: u32) -> Option<(String, PathBuf)> {
    let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_string());
    let (started, file) = (started(pid), file(pid));
    let called = started.as_ref().and_then(name).or_else(|| file.as_ref().and_then(name))?;
    // A path from the folder it was started in says nothing here.
    Some((called, started.filter(|p| p.is_absolute()).or(file)?))
}

/// The path it was started with. None for processes of other users.
fn started(pid: u32) -> Option<PathBuf> {
    const KERN_PROCARGS2: i32 = 49;
    let mut b = Vec::new();
    // The number of arguments, then the program, then all the rest.
    if ask(&[1, KERN_PROCARGS2, pid as i32], &mut b) && b.len() > 4 {
        let path = b[4..].split(|c| *c == 0).next().unwrap_or(&[]);
        if !path.is_empty() {
            return Some(PathBuf::from(OsStr::from_bytes(path)));
        }
    }
    None
}

fn file(pid: u32) -> Option<PathBuf> {
    let mut b = [0u8; 4096];
    // SAFETY: the kernel writes at most the given number of bytes.
    let n = unsafe { proc_pidpath(pid as i32, b.as_mut_ptr(), b.len() as u32) };
    (n > 0).then(|| PathBuf::from(OsStr::from_bytes(&b[..n as usize])))
}

/// Every running process.
pub fn list() -> Vec<Line> {
    let mut b = Vec::new();
    // CTL_KERN, KERN_PROC, KERN_PROC_ALL.
    if ask(&[1, 14, 0], &mut b) { parse(&b) } else { Vec::new() }
}

/// One process, if it still runs.
pub fn one(pid: u32) -> Option<Line> {
    let mut b = Vec::new();
    // KERN_PROC_PID.
    ask(&[1, 14, 1, pid as i32], &mut b).then(|| parse(&b).first().copied()).flatten().filter(|l| l.pid == pid)
}

/// The words a process was started with, and the process number of the AI
/// session whose command it is. Empty for processes of other users.
pub fn words(pid: u32) -> (Vec<String>, Option<u32>) {
    const KERN_PROCARGS2: i32 = 49;
    let mut b = Vec::new();
    if !ask(&[1, KERN_PROCARGS2, pid as i32], &mut b) {
        return (Vec::new(), None);
    }
    (split_words(&b), session(&b))
}

/// Claude Code marks what it runs with its own process number and the id of
/// the session. These two are the only things read from the environment,
/// which may hold secrets.
fn session(b: &[u8]) -> Option<u32> {
    marked(b, b"CLAUDE_PID=")?.parse().ok()
}

fn marked(b: &[u8], key: &[u8]) -> Option<String> {
    b.split(|c| *c == 0).find_map(|w| w.strip_prefix(key)).map(|w| String::from_utf8_lossy(w).to_string())
}

/// The id of the Claude session that this is a command of, and the process
/// number of that session.
pub fn claude(pid: u32) -> Option<(String, Option<u32>)> {
    let mut b = Vec::new();
    if !ask(&[1, 49, pid as i32], &mut b) {
        return None;
    }
    Some((marked(&b, b"CLAUDE_CODE_SESSION_ID=")?, session(&b)))
}

/// How many words, the program, some zeros, then the words. After them comes
/// the environment.
fn split_words(b: &[u8]) -> Vec<String> {
    let Some(n) = b.get(..4).map(|n| i32::from_ne_bytes(n.try_into().unwrap())) else { return Vec::new() };
    let rest = &b[4..];
    let Some(end) = rest.iter().position(|c| *c == 0) else { return Vec::new() };
    let Some(first) = rest[end..].iter().position(|c| *c != 0) else { return Vec::new() };
    rest[end + first..].split(|c| *c == 0).take(n.max(0) as usize).map(|w| String::from_utf8_lossy(w).to_string()).collect()
}

#[derive(Clone, Debug)]
pub struct Program {
    pub parent: u32,
    pub name: String,
    pub exe: Option<PathBuf>,
    /// Percent of one core since the last look.
    pub cpu: f32,
    pub mem: u64,
    /// Bytes read from and written to the disk since the last look.
    pub read: u64,
    pub write: u64,
    /// Seconds.
    pub runtime: u64,
    line: Line,
    used: Option<sys::Used>,
}

#[derive(Default)]
pub struct Table {
    pub all: HashMap<u32, Program>,
    at: Option<Instant>,
    buf: Vec<u8>,
}

impl Table {
    pub fn refresh(&mut self) {
        // CTL_KERN, KERN_PROC, KERN_PROC_ALL.
        if !ask(&[1, 14, 0], &mut self.buf) {
            return;
        }
        let secs = self.at.map_or(0.0, |t| t.elapsed().as_secs_f64());
        self.at = Some(Instant::now());
        let (now, tick) = (sys::now(), sys::tick_ns() / 1e9);
        let mut old = std::mem::take(&mut self.all);
        for l in parse(&self.buf) {
            let was = old.remove(&l.pid).filter(|p| p.line.start == l.start);
            let used = sys::used(l.pid);
            let delta = was.as_ref().and_then(|w| w.used).zip(used).map(|(a, b)| (b.ticks.saturating_sub(a.ticks), b.read.saturating_sub(a.read), b.write.saturating_sub(a.write)));
            let (ticks, read, write) = delta.unwrap_or_default();
            // Another name in the kernel: it has loaded another program.
            let (name, exe) = match was {
                Some(w) if w.line.name == l.name => (w.name, w.exe),
                _ => match program(l.pid) {
                    Some((name, exe)) => (name, Some(exe)),
                    None => (l.name(), None),
                },
            };
            let cpu = if secs > 0.0 { (ticks as f64 * tick / secs * 100.0) as f32 } else { 0.0 };
            let runtime = (now - l.start.0).max(0) as u64;
            self.all.insert(l.pid, Program { parent: l.parent, name, exe, cpu, mem: used.map_or(0, |u| u.mem), read, write, runtime, line: l, used });
        }
    }

    /// Asks a process to quit (SIGTERM), unless its number belongs to another one by now.
    pub fn quit(&self, pid: u32) -> bool {
        let Some(p) = self.all.get(&pid) else { return false };
        let same = one(pid).is_some_and(|l| l.start == p.line.start);
        // SAFETY: sends a signal; no memory is passed.
        same && unsafe { kill(pid as i32, 15) } == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    #[test]
    fn the_same_processes_as_ps() {
        let mut t = Table::default();
        t.refresh();
        let out = Command::new("ps").args(["-axo", "pid=,ppid=,uid=,stat=,comm="]).output().unwrap();
        t.refresh();
        let (mut both, mut missing) = (0, 0);
        for l in String::from_utf8_lossy(&out.stdout).lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w[3].starts_with('Z') {
                continue;
            }
            match t.all.get(&w[0].parse().unwrap()) {
                Some(p) => {
                    both += 1;
                    assert_eq!(p.parent, w[1].parse::<u32>().unwrap(), "{l}");
                    assert!(!p.name.is_empty(), "{l}");
                }
                // Quit meanwhile, like `ps` itself.
                None => missing += 1,
            }
        }
        assert!(both > 50 && missing < both / 20, "{both} {missing}");
        assert!(t.all.len() < both + both / 20 + 10);
        let me = &t.all[&std::process::id()];
        assert!(me.exe.as_ref().unwrap().is_absolute() && me.name.starts_with("diskclean"), "{me:?}");
        assert!(me.mem > 1 << 20 && me.runtime < 100_000);
    }

    #[test]
    fn work_is_seen_and_a_new_program_gets_its_name() {
        let start = |c: &str| Command::new("/bin/sh").args(["-c", c]).stdout(Stdio::null()).spawn().unwrap();
        let mut kids = [start("while :; do :; done"), start("sleep 0.4; exec sleep 30")];
        let mut t = Table::default();
        std::thread::sleep(Duration::from_millis(150));
        t.refresh();
        let was = t.all[&kids[1].id()].name.clone();
        std::thread::sleep(Duration::from_millis(900));
        t.refresh();
        let (busy, other) = (t.all[&kids[0].id()].clone(), t.all[&kids[1].id()].clone());
        let ended = t.quit(kids[1].id());
        let how = kids[1].wait().unwrap();
        let again = t.quit(kids[1].id());
        let _ = kids[0].kill();
        let _ = kids[0].wait();
        // A machine under load may not give the loop a whole core.
        assert!(busy.cpu > 15.0 && busy.cpu < 110.0, "{}", busy.cpu);
        assert!(was != "sleep" && other.name == "sleep" && other.cpu < 15.0, "{was} {other:?}");
        assert!(ended && !how.success() && !again);
    }

    #[test]
    fn words_without_the_environment() {
        let mut b = 2i32.to_ne_bytes().to_vec();
        b.extend(b"/bin/node\0\0\0\0node\0play.js\0TOKEN=secret\0CLAUDE_PID=71\0");
        assert_eq!(split_words(&b), ["node", "play.js"]);
        assert_eq!((session(&b), session(b"\x01\0\0\0/bin/x\0x\0")), (Some(71), None));
        assert!(split_words(&b[..3]).is_empty() && split_words(&[1, 0, 0, 0]).is_empty());
        let mut kid = Command::new("/bin/sleep").arg("20").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let (w, l) = (words(kid.id()), one(kid.id()).unwrap());
        let _ = kid.kill();
        let _ = kid.wait();
        assert_eq!(w.0, ["/bin/sleep", "20"]);
        assert!(l.parent == std::process::id() && l.group > 0 && one(kid.id()).is_none());
    }

    #[test]
    fn a_short_answer_is_no_process() {
        assert!(parse(&[0; 100]).is_empty());
        // Number 0 is the kernel itself.
        assert!(parse(&[0; SIZE]).is_empty());
    }
}
