//! Reads the live memory of `diskclean-lab`: starts it, looks at it a few
//! hundred times a second and follows its pointers from the variables on.

use crate::lab::*;
use eframe::egui;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

extern "C" {
    static mach_task_self_: u32;
    fn task_for_pid(own: u32, pid: i32, task: *mut u32) -> i32;
    fn mach_port_deallocate(own: u32, name: u32) -> i32;
    fn mach_vm_read_overwrite(task: u32, addr: u64, size: u64, to: u64, got: *mut u64) -> i32;
    fn task_suspend2(task: u32, token: *mut u32) -> i32;
    fn task_resume2(token: u32) -> i32;
}

/// Most words shown of one array, and most blocks followed in one look.
const MAX_WORDS: usize = 64;
const MAX_OBJS: usize = 80;

/// The right to read another process's memory.
pub(super) struct Task {
    port: u32,
    own: bool,
}

impl Task {
    fn of(pid: u32) -> Result<Task, i32> {
        let mut port = 0;
        // SAFETY: `port` is a valid place for the result.
        match unsafe { task_for_pid(mach_task_self_, pid as i32, &mut port) } {
            0 => Ok(Task { port, own: false }),
            e => Err(e),
        }
    }

    #[cfg(test)]
    pub fn myself() -> Task {
        // SAFETY: set by the system before main.
        Task { port: unsafe { mach_task_self_ }, own: true }
    }

    fn read(&self, addr: u64, words: usize) -> Option<Vec<u64>> {
        let mut v = vec![0u64; words];
        let (size, mut got) = (words as u64 * 8, 0);
        // SAFETY: the kernel writes at most `size` bytes into `v`, and checks `addr`.
        let r = unsafe { mach_vm_read_overwrite(self.port, addr, size, v.as_mut_ptr() as u64, &mut got) };
        (r == 0 && got == size).then_some(v)
    }

    /// Runs `f` while the process stands still. Should diskclean die in the
    /// middle, macOS drops the token and the process goes on by itself.
    fn frozen<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut token = 0;
        // SAFETY: `token` is a valid place for the result.
        let held = !self.own && unsafe { task_suspend2(self.port, &mut token) } == 0;
        let r = f();
        if held {
            // SAFETY: the token of the suspend above, used once.
            unsafe { task_resume2(token) };
        }
        r
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if !self.own {
            // SAFETY: a port right this struct owns.
            unsafe { mach_port_deallocate(mach_task_self_, self.port) };
        }
    }
}

/// One block of memory, as read.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Obj {
    pub addr: u64,
    pub ty: Ty,
    pub words: Vec<u64>,
    /// The program gave it back; whatever is in it now is left over.
    pub freed: bool,
}

impl Obj {
    pub fn has(&self, addr: u64) -> bool {
        addr >= self.addr && addr < self.addr + self.words.len() as u64 * 8
    }
}

/// What a word of a block means.
pub(super) fn field(scene: &'static Scene, ty: Ty, i: usize) -> (String, Kind) {
    match ty {
        Ty::Vars => scene.vars.get(i).map_or((String::new(), Kind::Num), |f| (f.0.into(), f.1)),
        Ty::Items => (format!("[{i}]"), Kind::Num),
        Ty::Buckets => (format!("[{i}]"), Kind::Ptr(Ty::Entry)),
        _ => fields(ty).get(i).map_or((String::new(), Kind::Num), |f| (f.0.into(), f.1)),
    }
}

/// One look at the whole program. `objs[0]` holds the variables.
#[derive(Clone, Debug)]
pub(super) struct Snap {
    pub scene: usize,
    pub line: usize,
    pub steps: u64,
    pub objs: Vec<Obj>,
}

impl Snap {
    pub fn scene(&self) -> &'static Scene {
        &SCENES[self.scene]
    }
    /// The block that contains an address.
    pub fn find(&self, addr: u64) -> Option<&Obj> {
        self.objs.iter().find(|o| o.has(addr))
    }
    /// Where a word points: the block, unless it is no pointer or null.
    pub fn target(&self, o: &Obj, i: usize) -> Option<&Obj> {
        // What a freed block says about others means nothing any more.
        if o.freed || field(self.scene(), o.ty, i).1 == Kind::Num || o.words[i] == 0 {
            return None;
        }
        self.find(o.words[i])
    }
}

/// Follows every pointer from the variables on.
pub(super) fn look(task: &Task, control: u64) -> Option<Snap> {
    let c = task.read(control, CONTROL_WORDS)?;
    if c[0] != MAGIC {
        return None;
    }
    let scene = (c[1] as usize).min(SCENES.len() - 1);
    let (sc, vars, freed) = (&SCENES[scene], &c[4..4 + VARS], &c[4 + VARS..]);
    let freed: HashMap<u64, u64> = freed.chunks(2).filter(|f| f[0] != 0).map(|f| (f[0], f[1])).collect();
    let at = control + std::mem::offset_of!(Control, vars) as u64;
    let mut snap = Snap { scene, line: c[2] as usize, steps: c[3], objs: vec![Obj { addr: at, ty: Ty::Vars, words: vars[..sc.vars.len()].to_vec(), freed: false }] };
    let mut seen = HashSet::from([at, 0]);
    let mut inside = Vec::new();
    let mut i = 0;
    while i < snap.objs.len() && snap.objs.len() < MAX_OBJS {
        let mut found = Vec::new();
        let o = &snap.objs[i];
        for (k, w) in o.words.iter().enumerate().filter(|_| !o.freed) {
            let (ty, words) = match field(sc, o.ty, k).1 {
                Kind::Num => continue,
                Kind::Ptr(ty) => (ty, fields(ty).len()),
                Kind::Array(ty, len) => (ty, (vars[len] as usize).min(MAX_WORDS)),
                Kind::Inside(ty) => {
                    inside.push((*w, ty));
                    continue;
                }
            };
            if words > 0 && seen.insert(*w) {
                found.push((*w, ty, words));
            }
        }
        for (addr, ty, words) in found {
            if let Some(words) = task.read(addr, words) {
                snap.objs.push(Obj { addr, ty, words, freed: freed.contains_key(&addr) });
            }
        }
        i += 1;
    }
    // Pointers into a block nothing else points at: only a freed one is known.
    for (w, ty) in inside {
        if w == 0 || snap.find(w).is_some() {
            continue;
        }
        if let Some((addr, size)) = freed.iter().find(|(a, s)| w >= **a && w < **a + **s) {
            if let Some(words) = task.read(*addr, (*size as usize / 8).min(MAX_WORDS)) {
                snap.objs.push(Obj { addr: *addr, ty, words, freed: true });
            }
        }
    }
    Some(snap)
}

/// One word that changed between two looks.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Change {
    pub addr: u64,
    pub ty: Ty,
    pub name: String,
    pub pointer: bool,
    pub old: u64,
    pub new: u64,
}

pub(super) fn diff(old: &Snap, new: &Snap) -> Vec<Change> {
    let mut v = Vec::new();
    if old.scene != new.scene {
        return v;
    }
    let was: HashMap<(u64, Ty), &Obj> = old.objs.iter().map(|o| ((o.addr, o.ty), o)).collect();
    for o in &new.objs {
        let Some(b) = was.get(&(o.addr, o.ty)) else { continue };
        for (i, (x, y)) in b.words.iter().zip(&o.words).enumerate().filter(|(_, (x, y))| x != y) {
            let (name, kind) = field(new.scene(), o.ty, i);
            v.push(Change { addr: o.addr + i as u64 * 8, ty: o.ty, name, pointer: kind != Kind::Num, old: *x, new: *y });
        }
    }
    v
}

/// What the view wants and what the reader found.
pub(super) struct State {
    pub scene: usize,
    pub playing: bool,
    /// Between two steps; zero = as fast as the CPU goes.
    pub delay: Duration,
    /// Single steps asked for while paused.
    pub steps: u32,
    /// Last time the view was on screen.
    pub seen: Instant,
    pub snap: Option<Snap>,
    /// Newest first.
    pub log: VecDeque<Change>,
    /// When a word last changed.
    pub glow: HashMap<u64, Instant>,
    /// Word that changed last.
    pub latest: u64,
    pub looks_per_s: f64,
    pub steps_per_s: f64,
    pub pid: u32,
    pub error: Option<String>,
    running: bool,
}

impl Default for State {
    fn default() -> Self {
        State {
            scene: 0,
            playing: true,
            delay: Duration::from_millis(500),
            steps: 0,
            seen: Instant::now(),
            snap: None,
            log: VecDeque::new(),
            glow: HashMap::new(),
            latest: 0,
            looks_per_s: 0.0,
            steps_per_s: 0.0,
            pid: 0,
            error: None,
            running: false,
        }
    }
}

/// Starts the lab when needed and keeps `state` up to date from a thread.
#[derive(Default)]
pub(super) struct Lens {
    pub state: Arc<Mutex<State>>,
}

impl Lens {
    /// Called by the view on every frame.
    pub fn keep(&mut self, ctx: &egui::Context) {
        let mut s = self.state.lock().unwrap();
        s.seen = Instant::now();
        if s.running || s.error.is_some() {
            return;
        }
        s.running = true;
        let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
        std::thread::spawn(move || {
            let r = watch(&state, &ctx);
            let mut s = state.lock().unwrap();
            s.running = false;
            s.error = r.err();
            s.pid = 0;
            ctx.request_repaint();
        });
    }
}

/// Ends the lab when the reader stops for any reason.
struct Lab {
    child: Child,
    input: ChildStdin,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn lab_path() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.canonicalize().ok()?.parent()?.to_path_buf();
    // In the app bundle, or next to the program while developing.
    [dir.join("../Helpers/diskclean-lab"), dir.join("diskclean-lab")].into_iter().find(|p| p.is_file())
}

fn start() -> Result<(Lab, Task, u64), String> {
    let path = lab_path().ok_or("The demo program is missing. Run ./install.sh again.")?;
    let mut child = Command::new(path).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(|e| format!("Could not start the demo program: {e}"))?;
    let input = child.stdin.take().expect("piped");
    let out = child.stdout.take().expect("piped");
    let lab = Lab { child, input };
    let mut line = String::new();
    std::io::BufReader::new(out).read_line(&mut line).map_err(|e| e.to_string())?;
    let control = u64::from_str_radix(line.trim().trim_start_matches("0x"), 16).map_err(|_| "The demo program did not say where its memory is.")?;
    let task = Task::of(lab.child.id()).map_err(|e| format!("macOS did not let diskclean read the demo program (error {e}). Run ./install.sh again: it signs the program so this is allowed."))?;
    Ok((lab, task, control))
}

/// The view is off screen: hold the lab, and end it after a while.
const AWAY: Duration = Duration::from_millis(2500);
const GONE: Duration = Duration::from_secs(60);

fn watch(state: &Mutex<State>, ctx: &egui::Context) -> Result<(), String> {
    let (mut lab, task, control) = start()?;
    state.lock().unwrap().pid = lab.child.id();
    // What the lab was told so far; it starts paused.
    let (mut scene, mut playing, mut delay) = (0, false, Duration::from_millis(500));
    let (mut looks, mut since, mut steps_then) = (0u32, Instant::now(), None);
    let mut painted = Instant::now();
    loop {
        let mut say = String::new();
        let away;
        {
            let mut s = state.lock().unwrap();
            away = s.seen.elapsed() > AWAY;
            if s.seen.elapsed() > GONE {
                return Ok(());
            }
            if s.scene != scene {
                scene = s.scene;
                say += &format!("scene {scene}\n");
            }
            if s.delay != delay {
                delay = s.delay;
                say += &format!("delay {}\n", delay.as_millis());
            }
            let play = s.playing && !away;
            if play != playing {
                playing = play;
                say += if play { "play\n" } else { "pause\n" };
            }
            say += &"step\n".repeat(std::mem::take(&mut s.steps) as usize);
        }
        if !say.is_empty() {
            lab.input.write_all(say.as_bytes()).map_err(|_| "The demo program ended.")?;
        }
        // Only a program at full speed can change under a look.
        let snap = if delay.is_zero() && playing { task.frozen(|| look(&task, control)) } else { look(&task, control) };
        let snap = snap.ok_or("The demo program ended.")?;
        looks += 1;
        let now = Instant::now();
        let mut changed = false;
        {
            let mut s = state.lock().unwrap();
            let secs = since.elapsed().as_secs_f64();
            if secs >= 0.5 {
                s.looks_per_s = looks as f64 / secs;
                s.steps_per_s = steps_then.map_or(0.0, |t| snap.steps.saturating_sub(t) as f64 / secs);
                (looks, since, steps_then) = (0, now, Some(snap.steps));
            }
            match &s.snap {
                Some(old) if old.scene == snap.scene && old.steps == snap.steps => {}
                Some(old) if old.scene == snap.scene => {
                    changed = true;
                    for c in diff(old, &snap) {
                        s.glow.insert(c.addr, now);
                        s.latest = c.addr;
                        s.log.push_front(c);
                    }
                    s.log.truncate(40);
                    s.glow.retain(|_, t| t.elapsed() < Duration::from_secs(2));
                }
                _ => {
                    changed = true;
                    s.log.clear();
                    s.glow.clear();
                }
            }
            s.snap = Some(snap);
        }
        if changed && painted.elapsed() > Duration::from_millis(30) {
            painted = now;
            ctx.request_repaint();
        }
        std::thread::sleep(Duration::from_millis(match (away, playing) {
            (true, _) => 200,
            (_, true) => 3,
            _ => 15,
        }));
    }
}

#[cfg(test)]
#[path = "../bin/diskclean-lab/engine.rs"]
mod engine;

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Runs a scene in this process and looks at it after every step.
    pub fn run(scene: usize, steps: usize, mut each: impl FnMut(&Snap)) {
        let c = Box::into_raw(Box::new(Control { magic: MAGIC, scene: 0, line: 0, steps: 0, vars: [0; VARS], freed: [[0; 2]; FREED] }));
        let (task, mut n) = (Task::myself(), 0);
        let mut pace = || {
            each(&look(&task, c as u64).expect("own memory is readable"));
            n += 1;
            n < steps
        };
        engine::Lab::new(c, 7, &mut pace).run(scene);
        // SAFETY: made by Box::into_raw above; the lab is gone.
        drop(unsafe { Box::from_raw(c) });
    }

    #[test]
    fn every_line_of_every_scene_runs_and_no_heading_does() {
        for (i, sc) in SCENES.iter().enumerate() {
            let mut hit = vec![false; sc.code.len()];
            run(i, 3000, |s| hit[s.line] = true);
            for (line, hit) in sc.code.iter().zip(hit) {
                assert_eq!(hit, line.starts_with("  "), "{}: {line}", sc.name);
            }
        }
    }

    #[test]
    fn every_pointer_leads_to_a_block() {
        for i in 0..SCENES.len() {
            run(i, 3000, |s| {
                for o in s.objs.iter().filter(|o| !o.freed) {
                    for (k, w) in o.words.iter().enumerate() {
                        let (name, kind) = field(s.scene(), o.ty, k);
                        if kind != Kind::Num && *w != 0 {
                            assert!(s.target(o, k).is_some(), "{}: {name} = {w:#x} at line {}", s.scene().name, s.line);
                        }
                    }
                }
            });
        }
    }

    #[test]
    fn list_keeps_its_nodes_while_reversing() {
        let (mut before, mut order) = (Vec::new(), Vec::new());
        let walk = |s: &Snap| {
            let (mut v, mut at) = (Vec::new(), s.objs[0].words[0]);
            while let Some(o) = s.find(at) {
                v.push((o.addr, o.words[0]));
                at = o.words[1];
            }
            v
        };
        run(0, 400, |s| match s.line {
            7 => before = walk(s),
            12 => {
                order = walk(s);
                order.reverse();
                assert_eq!(order, before);
            }
            _ => {}
        });
        assert_eq!(order.len(), 7);
    }

    #[test]
    fn tree_stays_sorted_and_balanced() {
        fn check(s: &Snap, at: u64, lo: u64, hi: u64) -> i32 {
            let Some(o) = s.find(at) else { return 0 };
            assert!(o.words[0] >= lo && o.words[0] <= hi);
            let (l, r) = (check(s, o.words[1], lo, o.words[0]), check(s, o.words[2], o.words[0], hi));
            assert!((l - r).abs() <= 1, "leans: {l} against {r}");
            1 + l.max(r)
        }
        let mut last = 0;
        run(1, 3000, |s| {
            // An insert starts: the one before it is done.
            if s.line == 1 {
                check(s, s.objs[0].words[0], 0, u64::MAX);
                last = last.max(s.objs.len());
            }
        });
        assert_eq!(last, 1 + 10 + 1);
    }

    #[test]
    fn stale_pointers_are_seen_as_freed() {
        let mut dangling = 0;
        run(2, 600, |s| {
            if let Some(o) = s.target(&s.objs[0], 5) {
                dangling += o.freed as usize;
            }
        });
        assert!(dangling > 10);
        // Use after free: `saved` points at a freed block until someone else
        // gets it. Here the reader shares the allocator, so not on every run.
        let mut freed = 0;
        run(4, 200, |s| {
            let v = &s.objs[0].words;
            let old = s.target(&s.objs[0], 1);
            match s.line {
                7 => freed += old.is_some_and(|o| o.freed) as usize,
                13 if v[1] == v[2] => assert!(v[3] == 1 && old.is_some_and(|o| !o.freed)),
                13 => assert!(old.is_some_and(|o| o.freed)),
                _ => {}
            }
        });
        assert!(freed > 10);
    }

    #[test]
    fn a_step_shows_as_the_words_it_wrote() {
        let mut last: Option<Snap> = None;
        run(0, 60, |s| {
            if let Some(l) = last.take() {
                let d = diff(&l, s);
                if s.line == 9 {
                    assert!(d.len() == 1 || d.is_empty(), "one pointer write: {d:?}");
                    assert!(d.iter().all(|c| c.name == "next" && c.pointer));
                }
            }
            last = Some(s.clone());
        });
    }
}
