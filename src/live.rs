//! Which processes are working right now. Reads every process's CPU time twice
//! a second while a view asks for it, and stops soon after nobody does.

use crate::sys;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_millis(500);
/// Other users' processes come from another source: `sys::books`, or `ps`,
/// which costs more.
const PS_EVERY: Duration = Duration::from_secs(2);
const FORGET: Duration = Duration::from_secs(3);

/// How hard a process works: 0 asleep, then up to 1%, 10%, 50% and more of
/// one core. Steps, so that small changes do not redraw anything.
pub type Level = u8;

pub fn level(cores: f64) -> Level {
    match cores {
        c if c <= 0.0 => 0,
        c if c < 0.01 => 1,
        c if c < 0.10 => 2,
        c if c < 0.50 => 3,
        _ => 4,
    }
}

/// Last reading of one process: CPU seconds so far, and its start time.
type Seen = HashMap<u32, (f64, u64)>;

/// Levels from two readings `secs` apart. A process that is new, was replaced
/// by another one with the same pid, or went backwards has no rate yet: 0.
fn levels(old: &Seen, new: &Seen, secs: f64) -> HashMap<u32, Level> {
    new.iter()
        .map(|(pid, (cpu, start))| {
            let used = old.get(pid).filter(|o| o.1 == *start).map_or(0.0, |o| cpu - o.0);
            (*pid, level(used / secs.max(0.001)))
        })
        .collect()
}

/// `ps` CPU time: `M:SS.ss`, `H:MM:SS` or `D-HH:MM:SS`, in seconds.
fn parse_time(t: &str) -> Option<f64> {
    t.split([':', '-']).try_fold((0.0, 0), |(sum, n), x| {
        let v: f64 = x.parse().ok()?;
        // Only the step from days to hours is 24.
        let k = if n == 1 && t.contains('-') { 24.0 } else { 60.0 };
        Some((sum * k + v, n + 1))
    }).map(|r| r.0)
}

fn parse_ps(out: &str) -> Seen {
    out.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            Some((w.next()?.parse().ok()?, (parse_time(w.next()?)?, 0)))
        })
        .collect()
}

#[derive(Default)]
pub struct State {
    levels: HashMap<u32, Level>,
    /// Goes up when a level changed.
    pub version: u64,
    /// The first comparison is done.
    pub ready: bool,
    asked: Option<Instant>,
    running: bool,
}

impl State {
    pub fn level(&self, pid: u32) -> Level {
        self.levels.get(&pid).copied().unwrap_or(0)
    }

    /// Awake processes and all processes.
    pub fn awake(&self) -> (usize, usize) {
        (self.levels.values().filter(|l| **l > 0).count(), self.levels.len())
    }

    fn put(&mut self, new: HashMap<u32, Level>) -> bool {
        let changed = !self.ready || self.levels != new;
        if changed {
            self.version += 1;
        }
        self.levels = new;
        self.ready = true;
        changed
    }
}

#[derive(Default)]
pub struct Live {
    pub state: Arc<Mutex<State>>,
}

impl Live {
    /// Called on every frame of a view that shows the levels.
    pub fn keep(&self, ctx: &egui::Context) {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if s.running {
            return;
        }
        s.running = true;
        // Whatever is left from an earlier visit is old.
        s.ready = false;
        let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
        sys::thread("live", move || watch(&state, &ctx));
    }
}

fn watch(state: &Mutex<State>, ctx: &egui::Context) {
    let tick = sys::tick_ns() / 1e9;
    let own = |pids: &[u32]| -> Seen { pids.iter().filter_map(|p| sys::cpu_ticks(*p).map(|(c, s)| (*p, (c as f64 * tick, s)))).collect() };
    // Processes of other users: from the kernel's books, or else from `ps`.
    let ps = || Some(sys::books().into_iter().map(|(p, b)| (p, (b.cpu, 0))).collect()).filter(|m: &Seen| !m.is_empty()).or_else(|| sys::run("ps", &["-axo", "pid=,time="], Duration::from_secs(5)).map(|o| parse_ps(&o)));
    let (mut last, mut at) = (own(&sys::pids()), Instant::now());
    let (mut ps_last, mut ps_at) = (ps().unwrap_or_default(), Instant::now());
    let mut others: HashMap<u32, Level> = HashMap::new();
    loop {
        std::thread::sleep(EVERY);
        {
            let mut s = state.lock().unwrap();
            if s.asked.is_none_or(|t| t.elapsed() > FORGET) {
                s.running = false;
                return;
            }
        }
        let now = Instant::now();
        let pids = sys::pids();
        let new = own(&pids);
        let mut all = levels(&last, &new, (now - at).as_secs_f64());
        (last, at) = (new, now);
        if ps_at.elapsed() >= PS_EVERY {
            let t = Instant::now();
            if let Some(p) = ps() {
                others = levels(&ps_last, &p, (t - ps_at).as_secs_f64());
                (ps_last, ps_at) = (p, t);
            }
        }
        let here: HashSet<u32> = pids.into_iter().collect();
        for (pid, l) in others.iter().filter(|o| here.contains(o.0)) {
            all.entry(*pid).or_insert(*l);
        }
        if state.lock().unwrap().put(all) {
            ctx.request_repaint_after(sys::SOON);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn busy_and_sleeping_children_are_told_apart() {
        let start = |c: &str| Command::new("/bin/sh").args(["-c", c]).stdout(Stdio::null()).spawn().unwrap();
        let mut kids = [start("while :; do :; done"), start("exec sleep 30")];
        std::thread::sleep(Duration::from_millis(300));
        let tick = sys::tick_ns() / 1e9;
        let read = || -> Seen { kids.iter().filter_map(|k| sys::cpu_ticks(k.id()).map(|(c, s)| (k.id(), (c as f64 * tick, s)))).collect() };
        let (a, t) = (read(), Instant::now());
        std::thread::sleep(Duration::from_millis(500));
        let l = levels(&a, &read(), t.elapsed().as_secs_f64());
        let got = (l.get(&kids[0].id()).copied(), l.get(&kids[1].id()).copied());
        for k in &mut kids {
            let _ = k.kill();
            let _ = k.wait();
        }
        // A machine under load may not give the loop a whole core.
        assert!(got.0 >= Some(3), "{got:?}");
        assert_eq!(got.1, Some(0));
    }

    #[test]
    fn no_rate_without_a_fair_comparison() {
        let old: Seen = [(1, (5.0, 7)), (2, (5.0, 7)), (3, (5.0, 0))].into();
        let new: Seen = [(1, (5.4, 7)), (2, (900.0, 8)), (3, (1.0, 0)), (4, (50.0, 9))].into();
        let l = levels(&old, &new, 0.5);
        assert_eq!((l[&1], l[&2], l[&3], l[&4]), (4, 0, 0, 0), "working, pid reused, went backwards, new");
        assert_eq!([0.0, 0.001, 0.05, 0.2, 3.0].map(level), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn same_levels_need_no_redraw() {
        let mut s = State::default();
        assert!(s.put([(1, 2), (2, 0)].into()));
        assert!(!s.put([(1, 2), (2, 0)].into()));
        assert_eq!((s.version, s.awake(), s.level(1), s.level(99)), (1, (1, 2), 2, 0));
        assert!(s.put([(1, 0), (2, 0)].into()));
    }

    #[test]
    fn ps_times_are_read() {
        assert_eq!(parse_time("0:00.09"), Some(0.09));
        assert_eq!(parse_time("123:45.50"), Some(7425.5));
        assert_eq!(parse_time("1:02:03"), Some(3723.0));
        assert_eq!(parse_time("2-03:04:05"), Some(183845.0));
        assert_eq!(parse_ps("  1   3:04.05\n junk\n 77 0:01.00\n").len(), 2);
    }

    #[test]
    fn all_processes_are_covered() {
        let pids = sys::pids();
        assert!(pids.contains(&std::process::id()) && pids.contains(&1));
        let ps = parse_ps(&sys::run("ps", &["-axo", "pid=,time="], Duration::from_secs(5)).unwrap());
        assert!(ps.contains_key(&1), "launchd belongs to root");
        assert!(sys::cpu_ticks(1).is_none() || sys::uid() == 0);
    }
}
