//! City view: memory as buildings, processes as windows that light up while
//! they work, disk as warehouses, disk traffic as trucks, network traffic as
//! balloons, and people for programs that start and quit.
//! "Whole Mac" has one building per app; an app's city has one per process,
//! and clicking a process shows its memory block by block.

use super::town::{self, Block, Depot, Home, Pick, Plan, Town};
use super::*;
use crate::live::{Level, Live};
use crate::moves::{self, Kind, Move};
use crate::links::{self, How};
use crate::{net, scan, signs};
use egui::{pos2, Align2, FontId, Pos2, Rect};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Apps below this live in a cottage in the whole-Mac city.
const SMALL: u64 = 20 << 20;
const DARK: Color32 = Color32::from_rgb(110, 110, 118);
const LIT: Color32 = Color32::from_rgb(255, 210, 120);
const OUT: Color32 = Color32::from_rgb(255, 150, 50);
const INN: Color32 = Color32::from_rgb(90, 180, 255);
/// The town hall: the many small programs of macOS itself.
const HALL: &str = "macOS";
/// How long somebody new waits for their house to appear.
const WAIT: Duration = Duration::from_millis(1300);

/// One building's data: an app, or a process of the open app.
#[derive(Clone, Debug, Default, PartialEq)]
struct Load {
    key: String,
    name: String,
    /// Says more than `name` when several have the same one.
    title: Option<String>,
    /// Where it works, for those with a `title`.
    folder: Option<String>,
    pid: Option<u32>,
    /// All its processes; one for a process's own building.
    pids: Vec<u32>,
    mem: u64,
    /// Compressed or swapped out, part of `mem`.
    dark: u64,
    cpu: f32,
    power: monitor::Watts,
    read: u64,
    write: u64,
}

impl Load {
    fn title(&self) -> &str {
        self.title.as_ref().unwrap_or(&self.name)
    }

    fn add(&mut self, p: &monitor::Proc, dark: u64) {
        self.pids.push(p.pid);
        self.mem += p.mem;
        self.dark += dark.min(p.mem);
        self.cpu += p.cpu;
        self.power.add(p.power);
        self.read += p.read;
        self.write += p.write;
    }
}

/// One process of a building. It keeps its place while the process lives.
struct Window {
    pid: Option<u32>,
    /// Brightness on screen, 0 to 1.
    lit: f32,
}

struct Tower {
    load: Load,
    windows: Vec<Window>,
    /// 0 to 1: how much of the ground floor stands.
    grown: f32,
    slot: usize,
    /// Height on screen, in bytes; moves toward `load.mem`.
    shown: f32,
    /// Quit: sinks into the ground, then its slot is free.
    gone: bool,
    /// Heat on screen, 0 to 1; moves toward that of `load`.
    warm: f32,
    /// Disk traffic not yet put on a truck.
    out: f32,
    inn: f32,
}

struct Cottage {
    load: Load,
    lit: f32,
}

#[derive(Clone, Debug)]
struct Store {
    name: String,
    paths: Vec<PathBuf>,
    /// None when macOS does not let us look inside.
    bytes: Option<u64>,
}

#[derive(Default)]
struct Shared {
    dark: HashMap<u32, u64>,
    /// What a browser-style helper does ("GPU", "Network").
    roles: HashMap<u32, String>,
    stores: Option<(String, Vec<Store>)>,
}

/// Where somebody lives.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Lot(usize),
    Cottage(usize),
}

/// Where a click leads.
#[derive(Clone, Debug)]
enum Dest {
    App(String),
    Process(u32, String),
}

/// An app's picture: its place in the picture book, and its color.
struct Face {
    slot: Option<u32>,
    color: stage::V3,
}

#[derive(Default)]
pub(super) struct City {
    /// Open app; None is the whole Mac.
    app: Option<String>,
    inside: Option<(u32, String)>,
    towers: Vec<Tower>,
    cottages: Vec<Option<Cottage>>,
    hidden: (usize, u64),
    seen: Option<Instant>,
    frame: Option<Instant>,
    /// Tallest building in bytes, smoothed so the city does not jump.
    top: f32,
    shared: Arc<Mutex<Shared>>,
    dark_busy: Arc<AtomicBool>,
    dark_at: Option<Instant>,
    stores_busy: Arc<AtomicBool>,
    room: inside::Room,
    live: Live,
    town: Town,
    spots: HashMap<u32, Spot>,
    by_app: HashMap<String, Spot>,
    moves: moves::Feed,
    waiting: Vec<(Move, Instant)>,
    ticker: Ticker,
    net: net::Feed,
    /// Network bytes a second, smoothed, and what waits for a balloon.
    flow: f32,
    flow_at: Option<Instant>,
    parcels: HashMap<Option<Spot2>, (f32, f32)>,
    signs: signs::Feed,
    wires: links::Wires,
    /// App of processes that macOS runs for another one.
    owners: HashMap<u32, (String, String)>,
    /// Apps by memory, for the list.
    list: Vec<(String, u64)>,
    /// The app in front.
    front: Option<String>,
    faces: HashMap<String, Face>,
    pictures: Vec<(u32, Arc<Vec<u8>>)>,
    dive: Option<(f32, Dest)>,
    /// Light: 0 as outside, then day, evening, night.
    sky: u8,
    /// Big words, few labels.
    pub kid: bool,
    /// The panel that says what is real is open.
    pub facts: bool,
    /// Stop of the guided tour, and since when.
    tour: Option<(usize, Instant)>,
    /// The apps the tour talks about: the tallest and the busiest one. They
    /// stay the same, so that words and picture fit together.
    cast: [Option<String>; 2],
    calm: Option<Instant>,
    /// Open journey; it covers the city.
    pub journey: Option<journey::Journey>,
    /// Open floor below the city: the chip.
    pub machine: Option<machine::View>,
}

/// `Spot` as a key.
type Spot2 = (bool, usize);

fn key(s: Spot) -> Spot2 {
    match s {
        Spot::Lot(i) => (true, i),
        Spot::Cottage(i) => (false, i),
    }
}

/// Brightness of a window for each level of work.
fn glow(l: Level) -> f32 {
    [0.0, 0.7, 0.8, 0.9, 1.0][l.min(4) as usize]
}

/// Part of macOS that is not an app a person opens.
fn is_system(exe: &str) -> bool {
    // Root's processes hide their path.
    exe.is_empty() || (["/System/", "/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/"].iter().any(|d| exe.starts_with(d)) && !exe.contains(".app/"))
}

/// The line that says who came and who went.
#[derive(Default)]
pub(super) struct Ticker {
    now: Option<(String, Instant)>,
    next: Option<(u8, String)>,
    /// Starts and quits with their time, for the count.
    seen: std::collections::VecDeque<(Instant, bool)>,
}

impl Ticker {
    const HOLD: Duration = Duration::from_millis(2200);
    const SPAN: Duration = Duration::from_secs(10);

    fn hear(&mut self, m: &Move, more: bool, at: Instant) {
        for (kind, started) in [(Kind::Out, true), (Kind::In, false)] {
            if m.kind != kind {
                self.seen.push_back((at, started));
            }
        }
        let (rank, text) = say(m, more);
        if self.next.as_ref().is_none_or(|n| rank >= n.0) {
            self.next = Some((rank, text));
        }
    }

    /// What to show now: the line, and how many came and went lately.
    fn show(&mut self, at: Instant) -> (Option<&str>, usize, usize) {
        while self.seen.front().is_some_and(|(t, _)| at.duration_since(*t) > Self::SPAN) {
            self.seen.pop_front();
        }
        if self.now.as_ref().is_none_or(|(_, t)| at.duration_since(*t) > Self::HOLD) {
            if let Some((_, text)) = self.next.take() {
                self.now = Some((text, at));
            } else if self.now.as_ref().is_some_and(|(_, t)| at.duration_since(*t) > Self::HOLD * 3) {
                self.now = None;
            }
        }
        let came = self.seen.iter().filter(|s| s.1).count();
        (self.now.as_ref().map(|n| n.0.as_str()), came, self.seen.len() - came)
    }
}

/// A plain sentence for a move, and how interesting it is. `more`: other
/// processes of the same app are still there.
fn say(m: &Move, more: bool) -> (u8, String) {
    let app = |w: &moves::Who| if w.app.is_empty() { w.name.clone() } else { w.app.clone() };
    let who = if m.who.name.is_empty() { "A program".to_string() } else { app(&m.who) };
    let helper = !m.who.app.is_empty() && m.who.app == m.by.app;
    let known = !m.who.name.is_empty() && m.who.app != m.who.name;
    let by = if m.by.name.is_empty() || m.by.name == "launchd" { HALL.to_string() } else { app(&m.by) };
    let lived = m.lived.map(|d| match d.as_millis() {
        0 => "under 1 ms".into(),
        ms if ms < 1000 => format!("{ms} ms"),
        ms if ms < 90_000 => format!("{} s", ms / 1000),
        ms => dur(ms as u64 / 1000),
    });
    match m.kind {
        Kind::In if helper => (3, format!("{who} started a helper")),
        Kind::In => (4 + known as u8, format!("{by} started {who}")),
        Kind::Visit => {
            let what = if helper { "a helper".to_string() } else if m.who.name.is_empty() { "a program".into() } else { m.who.name.clone() };
            (1, format!("{by} ran {what}{}", lived.map_or(String::new(), |l| format!(", done in {l}"))))
        }
        Kind::Out if helper || more => (2, format!("A helper of {who} finished{}", lived.map_or(String::new(), |l| format!(" after {l}")))),
        Kind::Out => (3 + known as u8, format!("{who} quit{}", lived.map_or(String::new(), |l| format!(" after {l}")))),
    }
}

impl Tower {
    /// Processes that quit leave their window empty; new ones take the first
    /// empty one.
    fn move_in(&mut self) {
        for w in &mut self.windows {
            w.pid = w.pid.filter(|p| self.load.pids.contains(p));
        }
        for p in &self.load.pids {
            if self.windows.iter().any(|w| w.pid == Some(*p)) {
                continue;
            }
            match self.windows.iter_mut().find(|w| w.pid.is_none()) {
                Some(w) => w.pid = Some(*p),
                None => self.windows.push(Window { pid: Some(*p), lit: 0.0 }),
            }
        }
        while self.windows.last().is_some_and(|w| w.pid.is_none()) {
            self.windows.pop();
        }
    }
}

impl City {
    pub fn open(&mut self, app: Option<String>) {
        if self.app != app {
            self.towers.clear();
            self.cottages.clear();
            self.waiting.clear();
            self.parcels.clear();
            self.spots.clear();
            self.by_app.clear();
            self.top = 0.0;
            self.seen = None;
            self.town = Town::new(if app.is_some() { Plan::new(2, 1) } else { Plan::new(3, 2) });
        }
        self.dive = None;
        self.tour = None;
        self.app = app;
        self.inside = None;
    }

    pub fn start_tour(&mut self, stop: usize) {
        self.tour = Some((stop, Instant::now()));
        self.cast = [None, None];
    }

    pub fn enter(&mut self, pid: u32, name: String) {
        self.inside = Some((pid, name));
    }

    /// Leaves the journey or the machine, the inside of a process, then the app. False when already at the top.
    pub fn back(&mut self) -> bool {
        if self.tour.take().is_some() {
            self.town.camera.goal = self.town.home;
            return true;
        }
        if self.journey.take().is_some() || self.machine.take().is_some() {
            return true;
        }
        if self.inside.take().is_some() {
            return true;
        }
        let up = self.app.is_some();
        self.open(None);
        up
    }

    /// Takes new loads: known buildings get new targets, new ones take the
    /// first free lot, missing ones start to sink. Small ones get a cottage.
    fn update(&mut self, loads: Vec<Load>) {
        let mut loads = loads;
        loads.sort_by(|a, b| b.mem.cmp(&a.mem));
        // A standing one may shrink a bit more before it goes, so that it does
        // not come and go at the limit.
        let big = |l: &Load| self.app.is_some() || l.key == HALL || l.mem >= if self.towers.iter().any(|t| !t.gone && t.load.key == l.key) { SMALL * 3 / 4 } else { SMALL };
        let (mut loads, mut rest): (Vec<Load>, Vec<Load>) = loads.into_iter().partition(big);
        if self.app.is_some() && loads.len() > self.town.plan.room().0 {
            let camera = self.town.camera;
            self.town.set_plan(Plan::new(Plan::rings(loads.len()), 1));
            self.town.camera = camera;
        }
        // One lot stays free for somebody who moves in while another one sinks.
        rest.splice(0..0, loads.split_off(loads.len().min(self.town.plan.room().0 - 1)));
        let mut new: HashMap<String, Load> = loads.iter().map(|l| (l.key.clone(), l.clone())).collect();
        for t in &mut self.towers {
            match new.remove(&t.load.key) {
                Some(l) => {
                    t.load = l;
                    t.gone = false;
                    t.move_in();
                }
                None => {
                    t.gone = true;
                    (t.load.mem, t.load.read, t.load.write, t.load.cpu) = (0, 0, 0, 0.0);
                    t.load.pids.clear();
                    t.move_in();
                }
            }
        }
        let first = self.towers.is_empty();
        for l in loads {
            if new.remove(&l.key).is_none() {
                continue;
            }
            let slot = (0..).find(|s| self.towers.iter().all(|t| t.slot != *s)).unwrap_or(0);
            // On opening, the city is already standing.
            let shown = if first { l.mem as f32 } else { 0.0 };
            let mut t = Tower { shown, load: l, windows: Vec::new(), grown: if first { 1.0 } else { 0.0 }, slot, gone: false, warm: 0.0, out: 0.0, inn: 0.0 };
            t.move_in();
            self.towers.push(t);
        }
        self.settle(rest);
        self.spots.clear();
        self.by_app.clear();
        for t in self.towers.iter().filter(|t| !t.gone) {
            self.by_app.insert(t.load.key.clone(), Spot::Lot(t.slot));
            self.spots.extend(t.load.pids.iter().map(|p| (*p, Spot::Lot(t.slot))));
        }
        for (i, c) in self.cottages.iter().enumerate() {
            if let Some(c) = c {
                self.by_app.insert(c.load.key.clone(), Spot::Cottage(i));
                self.spots.extend(c.load.pids.iter().map(|p| (*p, Spot::Cottage(i))));
            }
        }
    }

    /// Gives the small ones a cottage; each keeps its own.
    fn settle(&mut self, rest: Vec<Load>) {
        let mut new: HashMap<String, Load> = rest.iter().map(|l| (l.key.clone(), l.clone())).collect();
        for c in &mut self.cottages {
            match c.as_ref().and_then(|c| new.remove(&c.load.key)) {
                Some(l) => c.as_mut().unwrap().load = l,
                None => *c = None,
            }
        }
        self.hidden = (0, 0);
        for l in rest {
            let Some(l) = new.remove(&l.key) else { continue };
            match self.cottages.iter().position(Option::is_none) {
                Some(i) => self.cottages[i] = Some(Cottage { load: l, lit: 0.0 }),
                None if self.cottages.len() < self.town.plan.room().1 && self.app.is_none() => self.cottages.push(Some(Cottage { load: l, lit: 0.0 })),
                None => self.hidden = (self.hidden.0 + 1, self.hidden.1 + l.mem),
            }
        }
    }

    fn door(&self, s: Spot) -> [f32; 2] {
        match s {
            Spot::Lot(i) => self.town.plan.lot(i),
            Spot::Cottage(i) => self.town.plan.home(i),
        }
    }

    /// Moves buildings and trucks by `dt` seconds. True while something moves.
    fn animate(&mut self, dt: f32, unit: f32) -> bool {
        let k = 1.0 - (-dt * 3.0).exp();
        let mut moving = false;
        for t in &mut self.towers {
            let target = t.load.mem as f32;
            let d = target - t.shown;
            if d.abs() > self.top * 0.002 {
                t.shown += d * k;
                moving = true;
            } else {
                t.shown = target;
            }
            let full = if t.gone { 0.0 } else { 1.0 };
            if t.grown != full {
                t.grown = if t.gone { t.grown - dt } else { t.grown + dt }.clamp(0.0, 1.0);
                moving = true;
            }
            let d = warmth(t.load.power.all()) - t.warm;
            if d.abs() > 0.01 {
                t.warm += d * k;
                moving = true;
            }
            t.out += t.load.write as f32 * dt / unit;
            t.inn += t.load.read as f32 * dt / unit;
            for (n, out) in [(&mut t.out, true), (&mut t.inn, false)] {
                while *n >= 1.0 {
                    *n -= 1.0;
                    self.town.truck(t.slot, out);
                }
            }
        }
        self.towers.retain(|t| !t.gone || t.shown > 0.0 || t.grown > 0.0);
        let top = self.towers.iter().map(|t| t.load.mem).max().unwrap_or(0).max(64 << 20) as f32;
        self.top = if self.top == 0.0 { top } else { self.top + (top - self.top) * k };
        self.town.step(dt) || moving
    }

    /// Fades windows toward what their process does now: on quickly, off
    /// slower. True while one is still changing.
    fn fade(&mut self, dt: f32, level: impl Fn(u32) -> Level) -> bool {
        let mut moving = false;
        let mut to = |lit: &mut f32, to: f32| {
            if *lit != to {
                *lit = if *lit < to { (*lit + dt * 6.0).min(to) } else { (*lit - dt * 2.0).max(to) };
                moving = true;
            }
        };
        for w in self.towers.iter_mut().flat_map(|t| &mut t.windows) {
            to(&mut w.lit, w.pid.map_or(0.0, |p| glow(level(p))));
        }
        for c in self.cottages.iter_mut().flatten() {
            to(&mut c.lit, c.load.pids.iter().map(|p| glow(level(*p))).fold(0.0, f32::max));
        }
        moving
    }

    /// The app a process works for. Parts of macOS that run only for one app
    /// (the pages of a browser, for example) belong to that app.
    fn owner_of(&mut self, p: &monitor::Proc) -> Option<String> {
        if !is_system(&p.exe) || p.exe.is_empty() {
            return Some(p.app.clone());
        }
        // A pid can be used again by another program.
        if let Some((_, app)) = self.owners.get(&p.pid).filter(|o| o.0 == p.name) {
            return Some(app.clone());
        }
        let app = sys::responsible(p.pid)
            .and_then(sys::path_of)
            .filter(|exe| exe.contains(".app/"))
            .map_or_else(|| p.app.clone(), |exe| monitor::app_name("", Some(Path::new(&exe))));
        self.owners.insert(p.pid, (p.name.clone(), app.clone()));
        Some(app)
    }

    /// Whom the ones at `at` are connected with: their place, how, how often.
    fn friends(&self, at: Spot, wires: &links::Links) -> Vec<(Spot, How, u32)> {
        let mut m: HashMap<(Spot2, How), (Spot, u32)> = HashMap::new();
        for ((a, b, how), n) in wires {
            let (Some(a), Some(b)) = (self.spots.get(a), self.spots.get(b)) else { continue };
            let other = match (*a == at, *b == at) {
                (true, false) => *b,
                (false, true) => *a,
                _ => continue,
            };
            m.entry((key(other), *how)).or_insert((other, 0)).1 += n;
        }
        let mut v: Vec<_> = m.into_iter().map(|((_, how), (s, n))| (s, how, n)).collect();
        v.sort_by_key(|(s, how, n)| (std::cmp::Reverse(*n), key(*s), *how));
        v
    }

    fn name_at(&self, s: Spot) -> &str {
        match s {
            Spot::Lot(i) => self.towers.iter().find(|t| t.slot == i).map_or("", |t| t.load.title()),
            Spot::Cottage(i) => self.cottages.get(i).and_then(Option::as_ref).map_or("", |c| c.load.title()),
        }
    }

    fn roof(&self, s: Spot) -> stage::V3 {
        let at = self.door(s);
        let h = match s {
            Spot::Lot(i) => self.towers.iter().find(|t| t.slot == i).map_or(0.3, |t| self.block(t, &signs::Signs::default()).size().1),
            Spot::Cottage(_) => 0.3,
        };
        [at[0], h, at[1]]
    }

    /// Who started the oldest one here, if that is somebody else.
    fn starter(&self, l: &Load, at: Spot, procs: &[monitor::Proc]) -> Option<(String, Option<Spot>)> {
        let of: HashMap<u32, &monitor::Proc> = procs.iter().map(|p| (p.pid, p)).collect();
        l.pids.iter().filter_map(|p| of.get(p)).filter(|p| self.spots.get(&p.ppid) != Some(&at)).max_by_key(|p| p.runtime).map(|p| match (p.ppid, self.spots.get(&p.ppid)) {
            (0 | 1, _) => (HALL.to_string(), self.by_app.get(HALL).copied()),
            (_, Some(s)) => (self.name_at(*s).to_string(), Some(*s)),
            (pp, None) => (of.get(&pp).map_or("a program that is gone".into(), |p| p.app.clone()), None),
        })
    }

    /// Lets people walk for programs that started or quit.
    fn walk(&mut self, news: Vec<Move>, now: Instant) {
        for m in news {
            let ours = |w: &moves::Who| self.app.as_ref().is_none_or(|a| &w.app == a);
            if !ours(&m.who) && !ours(&m.by) {
                continue;
            }
            let more = self.spots.iter().any(|(p, s)| *p != m.who.pid && self.by_app.get(&m.who.app) == Some(s)) || self.app.as_ref() == Some(&m.who.app);
            self.ticker.hear(&m, more, now);
            self.waiting.push((m, now));
        }
        let place = |w: &moves::Who| self.spots.get(&w.pid).or_else(|| self.by_app.get(&w.app)).copied();
        let mut go = Vec::new();
        self.waiting.retain(|(m, since)| {
            let (own, by) = (place(&m.who), place(&m.by).or(if m.by.name == "launchd" { self.by_app.get(HALL).copied() } else { None }));
            if m.kind == Kind::In && own.is_none() && now.duration_since(*since) < WAIT {
                return true;
            }
            go.push((m.clone(), own, by));
            false
        });
        for (m, own, by) in go {
            let color = self.faces.get(&m.who.app).or_else(|| self.faces.get(&m.by.app)).map_or_else(|| town::hue(town::seed(&m.who.name)), |f| f.color);
            let gate = self.town.plan.gate();
            let (from, to, comes) = match (m.kind, own, by) {
                (Kind::In, Some(o), b) => (b.map_or(gate, |b| self.door(b)), self.door(o), true),
                // Nowhere to live: once around the block of whoever sent it.
                (Kind::In | Kind::Visit, _, Some(b)) => (self.door(b), self.door(b), true),
                (Kind::Out, Some(o), _) => (self.door(o), gate, false),
                _ => continue,
            };
            self.town.walk(from, to, comes, color, &m.who.name);
        }
    }

    /// Fills balloons with what the network carried in the last second.
    fn send(&mut self, secs: Vec<net::Bytes>, unit: f32) {
        // Seconds without any traffic are not reported.
        if !secs.is_empty() {
            self.flow_at = Some(Instant::now());
        } else if self.flow_at.is_some_and(|t| t.elapsed() > Duration::from_millis(2500)) {
            self.flow = 0.0;
        }
        for s in secs {
            let mut all = 0.0;
            for (pid, (i, o)) in s {
                let Some(at) = self.spots.get(&pid) else { continue };
                all += (i + o) as f32;
                let p = self.parcels.entry(Some(key(*at))).or_default();
                p.0 += i as f32 / unit;
                p.1 += o as f32 / unit;
            }
            self.flow += (all - self.flow) * 0.5;
        }
        let mut go = Vec::new();
        for (at, p) in &mut self.parcels {
            for (n, up) in [(&mut p.0, false), (&mut p.1, true)] {
                // A full second at once would be a swarm: at most three.
                let full = n.floor();
                *n -= full;
                go.extend((0..(full as usize).min(3)).map(|_| (*at, up)));
            }
        }
        for (at, up) in go {
            let Some((lot, i)) = at else { continue };
            let spot = if lot { Spot::Lot(i) } else { Spot::Cottage(i) };
            let roof = self.towers.iter().find(|t| lot && t.slot == i).map_or(0.4, |t| self.block(t, &signs::Signs::default()).size().1 + 0.2);
            self.town.balloon(self.door(spot), roof, up);
        }
    }

    fn block<'a>(&self, t: &'a Tower, signs: &signs::Signs) -> Block<'a> {
        let face = self.faces.get(&t.load.key);
        let seed = town::seed(&t.load.key);
        Block {
            slot: t.slot,
            share: t.shown / self.top.max(1.0),
            grown: t.grown,
            packed: (t.load.dark as f32 / t.load.mem.max(1) as f32).min(1.0),
            lit: t.windows.iter().map(|w| w.lit).collect(),
            seed,
            color: face.map_or_else(|| town::hue(town::seed(&t.load.name)), |f| f.color),
            icon: face.and_then(|f| f.slot),
            name: t.load.title(),
            gpu: t.load.pids.iter().filter_map(|p| signs.gpu.get(p)).sum(),
            warm: t.warm,
            sound: t.load.pids.iter().any(|p| signs.sound.contains(p)),
            hall: t.load.key == HALL,
        }
    }

    /// Fetches the picture of one app a frame. True while some are missing.
    fn look_up(&mut self, procs: &[monitor::Proc]) -> bool {
        let Some(t) = self.towers.iter().find(|t| !t.gone && !self.faces.contains_key(&t.load.key)) else { return false };
        let app = self.app.as_ref().unwrap_or(&t.load.key);
        let bundle = |exe: &str| exe.find(".app/").map(|i| exe[..i + 4].to_string());
        // In an app's own city only its main program wears the picture.
        let rank = |l: &Load| (l.name == "Main", l.mem);
        let main = self.app.is_none() || self.towers.iter().all(|o| rank(&o.load) <= rank(&t.load));
        let path = procs.iter().filter(|p| &p.app == app).filter_map(|p| bundle(&p.exe)).min_by_key(String::len).filter(|_| main);
        let px = path.and_then(|p| signs::icon(&p, stage::ICON));
        let color = px.as_ref().map_or_else(|| town::hue(town::seed(&t.load.name)), |px| signs::icon_color(px).map(|c| c.powf(2.2)));
        let slot = px.and_then(|px| {
            let used = self.faces.values().filter(|f| f.slot.is_some()).count() as u32;
            // The book is full: this one goes without.
            (used < 64).then(|| {
                self.pictures.push((used, Arc::new(px)));
                used
            })
        });
        self.faces.insert(t.load.key.clone(), Face { slot, color });
        true
    }
}

/// How strong a house glows: not below a tenth of a watt, full at 4 W.
fn warmth(watts: f32) -> f32 {
    ((watts - 0.1) / 3.9).clamp(0.0, 1.0).sqrt()
}

/// Bytes one truck carries: the smallest round size that keeps the road under
/// about 5 trucks a second.
pub(super) fn truck_size(rate: u64) -> u64 {
    [50 << 10, 500 << 10, 5 << 20, 50 << 20].into_iter().find(|u| rate / u <= 5).unwrap_or(500 << 20)
}

/// "Google Chrome Helper (Renderer)" is "Renderer" in Chrome's own city.
fn short_name(proc_name: &str, app: &str) -> String {
    let rest = proc_name.strip_prefix(app).unwrap_or(proc_name).trim();
    let rest = rest.strip_prefix("Helper").unwrap_or(rest).trim();
    let rest = rest.strip_prefix('(').and_then(|r| r.strip_suffix(')')).unwrap_or(rest);
    match rest {
        "" if proc_name.contains("Helper") => "Helper".into(),
        "" => "Main".into(),
        r => r.into(),
    }
}

/// Gives processes with the same name a title: the folder they work in, with
/// a number when that is the same too. Without a folder they stay as they are.
fn tell_apart(v: &mut [Load], folder: impl Fn(u32) -> Option<PathBuf>) {
    let mut many: HashMap<String, usize> = HashMap::new();
    for l in v.iter() {
        *many.entry(l.name.clone()).or_default() += 1;
    }
    let place = |l: &Load| l.pid.and_then(&folder).and_then(|p| Some((place_name(&p)?, p)));
    // The most common name goes without saying, if all of them have a folder.
    let common = many.iter().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0))).map(|m| m.0.clone()).filter(|c| v.iter().filter(|l| l.name == *c).all(|l| place(l).is_some()));
    let mut had: HashMap<String, usize> = HashMap::new();
    let mut order: Vec<usize> = (0..v.len()).filter(|i| many[&v[*i].name] > 1).collect();
    order.sort_by_key(|i| v[*i].pid);
    for i in order {
        let l = &mut v[i];
        let Some((place, path)) = place(l) else { continue };
        let base = if common.as_ref() == Some(&l.name) { place } else { format!("{}: {place}", l.name) };
        let n = had.entry(base.clone()).or_default();
        *n += 1;
        l.title = Some(if *n > 1 { format!("{base} {n}") } else { base });
        l.folder = Some(sys::short(&path));
    }
}

/// The project a folder belongs to. None for `/`, where everything starts
/// that nobody gave a folder.
fn place_name(path: &Path) -> Option<String> {
    if path == sys::home() {
        return Some("home folder".into());
    }
    // Claude Code works in copies of a project: project/.claude/worktrees/copy.
    let text = path.to_string_lossy();
    let project = text.split_once("/.claude/worktrees/").map_or(path, |p| Path::new(p.0));
    project.file_name().map(|n| cut(&n.to_string_lossy()))
}

/// Job of each Chromium helper, from its `--type` and `--utility-sub-type`
/// arguments; the process name alone is just "Helper".
fn roles() -> HashMap<u32, String> {
    let out = sys::run("ps", &["-axww", "-o", "pid=,args="], Duration::from_secs(5)).unwrap_or_default();
    out.lines().filter_map(parse_role).collect()
}

fn parse_role(line: &str) -> Option<(u32, String)> {
    let mut w = line.split_whitespace();
    let pid = w.next()?.parse().ok()?;
    let mut role = None;
    for a in w {
        if let Some(t) = a.strip_prefix("--type=") {
            role = match t {
                "gpu-process" => Some("GPU".to_string()),
                "renderer" => Some("Renderer".to_string()),
                _ => role,
            };
        } else if a == "--extension-process" {
            role = Some("Extension".to_string());
        } else if let Some(t) = a.strip_prefix("--utility-sub-type=") {
            // "network.mojom.NetworkService" is "Network".
            let t = t.rsplit('.').next().unwrap_or(t);
            role = Some(t.strip_suffix("Service").filter(|t| !t.is_empty()).unwrap_or(t).to_string());
        }
    }
    Some((pid, role?))
}

/// Folders on disk that belong to an app, found by its bundle id and name.
fn app_places(app: &str, exe: &str) -> Vec<(String, Vec<PathBuf>, bool)> {
    let h = sys::home();
    if app == monitor::DOCKER_VM || app == "Docker" {
        return vec![("Docker disk".into(), vec![h.join("Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw")], false)];
    }
    if app == "Claude VM (Cowork)" {
        return vec![("Cowork VM disk".into(), vec![h.join("Library/Application Support/Claude/vm_bundles")], false)];
    }
    let Some(i) = exe.find(".app/") else {
        return if exe.is_empty() { Vec::new() } else { vec![("Program".into(), vec![PathBuf::from(exe)], false)] };
    };
    let bundle = PathBuf::from(&exe[..i + 4]);
    let id = sys::run("defaults", &["read", &bundle.join("Contents/Info").display().to_string(), "CFBundleIdentifier"], Duration::from_secs(5))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let file = bundle.file_stem().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    // Google keeps its apps in Google/Chrome.
    let names = [id.clone(), app.to_string(), file.clone(), file.replacen(' ', "/", 1)];
    let under = |dir: &str| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = names.iter().filter(|n| !n.is_empty()).filter_map(|n| h.join(dir).join(n).canonicalize().ok()).collect();
        v.sort();
        v.dedup();
        v
    };
    let mut out = vec![("App".to_string(), vec![bundle], false), ("Cache".into(), under("Library/Caches"), false), ("Data".into(), under("Library/Application Support"), false)];
    // Reading another app's container makes macOS ask the user; show it locked.
    let c = h.join("Library/Containers").join(&id);
    if !id.is_empty() && c.exists() {
        out.push(("Private data".into(), vec![c], true));
    }
    out.retain(|p| !p.1.is_empty());
    out
}

fn measure_stores(app: &str, exe: &str) -> Vec<Store> {
    let mut v: Vec<Store> = app_places(app, exe)
        .into_iter()
        .map(|(name, paths, locked)| {
            let open = !locked && paths.iter().all(|p| p.is_file() || std::fs::read_dir(p).is_ok());
            let bytes = open.then(|| scan::measure_with(&paths, 2, true).iter().map(|s| s.bytes).sum());
            Store { name, paths, bytes }
        })
        .collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    v
}

/// Long warehouse names would run off the left edge.
pub(super) fn cut(name: &str) -> String {
    if name.chars().count() <= 20 {
        return name.into();
    }
    name.chars().take(18).collect::<String>().trim_end().to_string() + "…"
}

fn traffic(read: u64, write: u64) -> String {
    match (read, write) {
        (0, 0) => "disk quiet".into(),
        (r, 0) => format!("reading {}", rate(r)),
        (0, w) => format!("writing {}", rate(w)),
        (r, w) => format!("reading {}, writing {}", rate(r), rate(w)),
    }
}

/// Color of a connection: for words, and for its lights.
fn paint(how: How) -> (Color32, stage::V3) {
    match how {
        How::Pipe => (Color32::from_rgb(255, 190, 110), [1.0, 0.50, 0.12]),
        How::Socket => (Color32::from_rgb(130, 225, 255), [0.15, 0.75, 1.0]),
        How::Net => (Color32::from_rgb(255, 150, 220), [1.0, 0.22, 0.70]),
    }
}

fn ways(how: How, n: u32) -> String {
    let (one, many) = match how {
        How::Pipe => ("a pipe", "pipes"),
        How::Socket => ("a local socket", "local sockets"),
        How::Net => ("a local connection", "local connections"),
    };
    if n == 1 { one.into() } else { format!("{n} {many}") }
}

/// A label on a dark pill.
pub(super) fn tag(p: &egui::Painter, at: Pos2, text: &str, size: f32, ink: Color32, used: &mut Vec<Rect>) -> Option<Rect> {
    let gal = p.layout_no_wrap(text.to_string(), FontId::proportional(size), ink);
    let r = Align2::CENTER_BOTTOM.anchor_size(at, gal.size()).expand2(Vec2::new(6.0, 2.0));
    if used.iter().any(|o| o.intersects(r)) || !p.clip_rect().contains_rect(r) {
        return None;
    }
    p.rect_filled(r, CornerRadius::same(7), Color32::from_rgba_unmultiplied(12, 14, 24, 170));
    p.galley(r.min + Vec2::new(6.0, 2.0), gal, ink);
    used.push(r);
    Some(r)
}

/// The button that opens the panel about what is real.
fn real(ui: &mut Ui, open: &mut bool) {
    if ui.button("?").on_hover_text("What is real here, and how diskclean knows it").clicked() {
        *open = !*open;
    }
}

impl Gui {
    pub(super) fn city(&mut self, ui: &mut Ui, slow: &Slow) {
        let ctx = ui.ctx().clone();
        let live = !self.paused && !self.mon.wants.idle.load(Relaxed);
        if self.city.calm.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.city.calm = Some(Instant::now());
            // Test hook: DISKCLEAN_STILL.
            stage::set_still(signs::calm() || std::env::var_os("DISKCLEAN_STILL").is_some());
        }
        facts::window(&ctx, &mut self.city.facts);
        let esc = !self.modal_open() && !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc {
            self.city.back();
        }

        if let Some(j) = &mut self.city.journey {
            let mut leave = false;
            let mut other = None;
            ui.horizontal(|ui| {
                leave = ui.button("← City").clicked();
                for (t, name) in journey::TALES {
                    if ui.selectable_label(j.tale == t, RichText::new(name).size(15.0)).clicked() && j.tale != t {
                        other = Some(t);
                    }
                }
                if j.started() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("↺ Show it again").clicked() {
                            j.replay();
                        }
                        muted(ui, "Space: do it again");
                    });
                }
            });
            j.show(ui);
            if leave {
                self.city.journey = None;
            } else if let Some(t) = other {
                self.city.journey = Some(journey::Journey::open(t));
            }
            return;
        }

        if let Some(m) = &mut self.city.machine {
            let mut leave = false;
            ui.horizontal(|ui| {
                leave = ui.button("↑ City").clicked();
                ui.heading(RichText::new("The machine under the city").strong());
                muted(ui, "what the chip itself is doing right now");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| real(ui, &mut self.city.facts));
            });
            m.show(ui, live, self.mon.snap.mem_used, self.mon.snap.mem_total);
            if leave {
                self.city.machine = None;
            }
            return;
        }

        let mut open: Option<Option<String>> = None;
        ui.horizontal(|ui| {
            if self.city.app.is_some() && ui.button(if self.city.inside.is_some() { "← City" } else { "← Whole Mac" }).clicked() {
                self.city.back();
            }
            let title = match (&self.city.app, &self.city.inside) {
                (_, Some((pid, n))) => match self.city.towers.iter().find(|t| t.load.pid == Some(*pid)).and_then(|t| t.load.title.as_ref()) {
                    Some(t) if !t.starts_with(n.as_str()) => format!("Inside {n}: {t} ({pid})"),
                    Some(t) => format!("Inside {t} ({pid})"),
                    None => format!("Inside {n} ({pid})"),
                },
                (Some(a), _) => format!("City of {a}"),
                _ => "City: whole Mac".into(),
            };
            ui.heading(RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                real(ui, &mut self.city.facts);
                let cur = self.city.app.clone().unwrap_or_else(|| "Whole Mac".into());
                egui::ComboBox::from_id_salt("city-app").width(150.0).selected_text(cut(&cur)).show_ui(ui, |ui| {
                    if ui.selectable_label(self.city.app.is_none(), "Whole Mac").clicked() {
                        open = Some(None);
                    }
                    for (name, mem) in self.city.list.iter().take(30) {
                        if ui.selectable_label(self.city.app.as_ref() == Some(name), format!("{name}  {}", gb(*mem))).clicked() {
                            open = Some(Some(name.clone()));
                        }
                    }
                });
                if self.city.inside.is_none() {
                    let name = ["☀ as outside", "☀ day", "☀ evening", "☀ night"][self.city.sky as usize % 4];
                    if ui.button(name).on_hover_text("The town has the time of day that you have. Click to choose another light.").clicked() {
                        self.city.sky = (self.city.sky + 1) % 4;
                    }
                }
                ui.toggle_value(&mut self.city.kid, "Kids").on_hover_text("Big words and few labels");
                if self.city.app.is_none() && ui.button("↓ The machine").on_hover_text("Go down to the chip: its workers, its desk and the traffic between them").clicked() {
                    self.city.tour = None;
                    self.city.machine = Some(machine::View::default());
                }
                if self.city.app.is_none() && ui.button("▶ Tour").on_hover_text("What is happening? A walk through the city, with what is going on right now").clicked() {
                    self.city.start_tour(0);
                }
                if self.city.app.is_none() && ui.button("▶ Journeys").on_hover_text("Follow a key press, a saved file or a new program on its way through the Mac").clicked() {
                    self.city.tour = None;
                    self.city.journey = Some(journey::Journey::open(journey::Tale::Key));
                }
            });
        });
        if let Some(a) = open {
            self.city.open(a);
        }
        if let Some((pid, _)) = self.city.inside.clone() {
            let proc = self.mon.snap.procs.iter().find(|p| p.pid == pid);
            let by = proc.map_or(0, |p| p.ppid);
            let by = if by <= 1 { HALL.to_string() } else { self.mon.snap.procs.iter().find(|p| p.pid == by).map_or("a program that is gone".into(), |p| p.name.clone()) };
            let name = self.city.inside.as_ref().map_or(String::new(), |i| i.1.clone());
            let kid = self.city.kid;
            self.city.room.show(ui, pid, &name, proc, &by, live, kid);
            return;
        }
        self.city_collect(&ctx, live);

        // New monitor sample: new targets.
        if self.city.seen != Some(self.last) {
            self.city.seen = Some(self.last);
            let loads = self.city_loads();
            self.city.front = signs::front().and_then(|pid| self.city.owner_of(self.mon.snap.procs.iter().find(|p| p.pid == pid)?)).filter(|a| a != "loginwindow");
            self.city.update(loads);
        }
        let c = &mut self.city;
        let stores: Option<Vec<Store>> = match &c.app {
            None => (!slow.spots.is_empty()).then(|| {
                slow.spots.iter().take(4).map(|s| Store { name: s.label.clone(), paths: vec![sys::expand(&s.path)], bytes: Some(s.bytes) }).collect()
            }),
            Some(app) => c.shared.lock().unwrap().stores.as_ref().filter(|s| &s.0 == app).map(|s| s.1.clone()),
        };

        let loads = || c.towers.iter().map(|t| &t.load).chain(c.cottages.iter().flatten().map(|h| &h.load));
        let sum = |f: fn(&Load) -> u64| loads().map(f).sum::<u64>();
        let made = c.towers.iter().filter(|t| !t.gone).map(|t| t.load.power.all()).chain(c.cottages.iter().flatten().map(|h| h.load.power.all())).sum::<f32>();
        let (mem, dark, read, write) = (sum(|l| l.mem) + c.hidden.1, sum(|l| l.dark), sum(|l| l.read), sum(|l| l.write));
        let unit = truck_size(read + write);
        let parcel = net::balloon_size(c.flow as u64);
        let now = Instant::now();
        let dt = c.frame.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        c.frame = Some(now);
        let mut lights = false;
        let mut signs = signs::Signs::default();
        let moving;
        if live {
            c.live.keep(&ctx);
            let state = Arc::clone(&c.live.state);
            let s = state.lock().unwrap();
            lights = c.fade(dt, |p| s.level(p));
            drop(s);
            let news = c.moves.take(&ctx);
            c.walk(news, now);
            let secs = c.net.take(&ctx);
            c.send(secs, parcel as f32);
            signs = c.signs.keep(&ctx);
            moving = c.animate(dt, unit as f32);
        } else {
            // Paused: one can still look around.
            moving = c.town.camera.glide(dt);
        }
        if c.look_up(&self.mon.snap.procs) || moving || c.dive.is_some() {
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if lights || !c.waiting.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(66));
        }

        // ---- the picture
        let room = Vec2::new(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(320.0));
        let (rect, resp) = ui.allocate_exact_size(room, egui::Sense::click_and_drag());
        let p = ui.painter_at(rect);
        if c.dive.is_none() {
            c.town.camera.steer(ui, &resp);
            if resp.dragged() || resp.hovered() && ui.input(|i| i.smooth_scroll_delta().y != 0.0 || i.zoom_delta() != 1.0) {
                ctx.request_repaint();
            }
        }
        let shown = &c.towers;
        let blocks: Vec<Block> = shown.iter().map(|t| c.block(t, &signs)).collect();
        let homes: Vec<Option<Home>> = c.cottages.iter().map(|h| h.as_ref().map(|h| Home { lit: h.lit, seed: town::seed(&h.load.key) })).collect();
        let most = stores.iter().flatten().filter_map(|s| s.bytes).max().unwrap_or(1).max(1) as f32;
        let depots: Vec<Depot> = stores.iter().flatten().take(4).map(|s| Depot { share: s.bytes.map(|b| b as f32 / most) }).collect();
        let hot = resp.hover_pos().filter(|_| !resp.dragged()).and_then(|m| c.town.pick(rect, m, &blocks, &homes, &depots));
        // Test hook: DISKCLEAN_POINT=app points at its building.
        let hot = hot.or_else(|| std::env::var("DISKCLEAN_POINT").ok().and_then(|a| c.towers.iter().position(|t| t.load.name == a)).map(Pick::Tower));
        let hour = match c.sky % 4 {
            0 => crate::past::hour(),
            1 => 12.0,
            2 => 18.2,
            _ => 23.0,
        };
        let mut look = town::sky(hour);
        look.warm(signs.heat);
        let mut scene = c.town.scene(look, &blocks, &homes, &depots, hot);
        let battery = slow.battery.as_ref().filter(|_| c.app.is_none());
        if let Some(b) = battery {
            c.town.battery(&mut scene, town::Cell { full: b.percent as f32 / 100.0, charging: b.charging }, hot == Some(Pick::Battery));
        }
        let front = |t: &Tower| c.app.is_none() && c.front.as_ref() == Some(&t.load.key);
        if let Some(i) = c.towers.iter().position(front) {
            c.town.flag(&mut scene, &blocks[i]);
        }
        // Whoever is pointed at shows whom it talks with, and who started it.
        let spot = match hot {
            Some(Pick::Tower(i)) => Some((Spot::Lot(c.towers[i].slot), &c.towers[i].load)),
            Some(Pick::Home(i)) => c.cottages[i].as_ref().map(|h| (Spot::Cottage(i), &h.load)),
            _ => None,
        };
        let friends = spot.filter(|_| live).map_or_else(Vec::new, |(at, _)| c.friends(at, &c.wires.keep(&ctx)));
        let starter = spot.and_then(|(at, l)| c.starter(l, at, &self.mon.snap.procs));
        if let Some((at, _)) = spot {
            let up = |v: stage::V3| [v[0], v[1] + 0.05, v[2]];
            for (o, how, _) in friends.iter().take(10) {
                c.town.string(&mut scene, up(c.roof(at)), up(c.roof(*o)), paint(*how).1, false);
            }
            if let Some((_, Some(o))) = &starter {
                c.town.string(&mut scene, up(c.roof(*o)), up(c.roof(at)), [0.9, 0.9, 1.0], true);
            }
        }
        scene.icons = std::mem::take(&mut c.pictures);
        stage::show(&p, rect, scene);

        // ---- words on top of it
        let camera = c.town.camera;
        let see = |at: stage::V3| camera.project(rect, at).map(|q| q.0);
        let mut used: Vec<Rect> = Vec::new();
        let white = Color32::from_rgb(240, 243, 250);
        let few = c.kid || c.tour.is_some();
        let big = if few { 16.0 } else { 12.0 };
        if c.dive.is_none() {
            let head = |b: &Block| {
                let at = c.town.plan.lot(b.slot);
                [at[0], b.size().1 + if b.size().1 > 2.0 { 0.9 } else { 0.25 }, at[1]]
            };
            let mut tall: Vec<(usize, &Block)> = blocks.iter().enumerate().filter(|(i, _)| !c.towers[*i].gone).collect();
            tall.sort_by(|a, b| b.1.share.total_cmp(&a.1.share));
            tall.sort_by_key(|(i, b)| (hot != Some(Pick::Tower(*i)), !b.hall));
            // The name of a tower that stands behind another one would seem to
            // belong to that one.
            let roof = |b: &Block| {
                let at = c.town.plan.lot(b.slot);
                [at[0], b.size().1, at[1]]
            };
            tall.retain(|(i, b)| hot == Some(Pick::Tower(*i)) || c.town.in_sight(rect, roof(b), &blocks, Some(b.slot)));
            for (_, b) in tall.iter().take(if few { 6 } else if c.app.is_some() { 14 } else { 16 }) {
                if let Some((q, foot)) = see(head(b)).zip(see(roof(b))) {
                    let text = if c.towers.iter().any(|t| t.slot == b.slot && front(t)) { format!("{} (in front)", b.name) } else { b.name.to_string() };
                    // Higher when there is no room, and a line down to its roof.
                    let r = [0.0, 1.4, 2.8].iter().find_map(|k| tag(&p, q - Vec2::new(0.0, big * k), &text, big, white, &mut used));
                    if let Some(r) = r.filter(|r| foot.y - r.bottom() > 3.0) {
                        p.line_segment([r.center_bottom(), foot], Stroke::new(1.0, Color32::from_white_alpha(120)));
                    }
                }
            }
            for (o, how, n) in friends.iter().take(10) {
                let at = c.roof(*o);
                if let Some(q) = see([at[0], at[1] + 0.12, at[2]]) {
                    tag(&p, q, &format!("{}: {}", cut(c.name_at(*o)), ways(*how, *n)), 11.5, paint(*how).0, &mut used);
                }
            }
            if let Some(b) = battery {
                let at = c.town.plan.square();
                if let Some(q) = see([at[0], 1.8, at[1]]) {
                    let more = if b.charging { ", charging" } else if b.on_ac { ", plugged in" } else { "" };
                    tag(&p, q, &format!("Battery {}%{more}", b.percent), big - 0.5, Color32::from_rgb(150, 255, 170), &mut used);
                }
            }
            for (i, s) in stores.iter().flatten().take(if few { 0 } else { 4 }).enumerate() {
                let at = c.town.plan.depot(i);
                if let Some(q) = see([at[0], town::depot_height(&depots[i]) + 0.35, at[1]]) {
                    tag(&p, q, &format!("{}  {}", cut(&s.name), s.bytes.map_or("locked".into(), size)), 11.5, Color32::from_rgb(150, 230, 205), &mut used);
                }
            }
            for m in c.town.movers.iter().filter(|m| !few && matches!(m.who, town::Who::Walker(_))) {
                if m.label.is_empty() || !c.town.in_sight(rect, c.town.place(m), &blocks, None) {
                    continue;
                }
                let text = if m.many > 1 { format!("{} ×{}", m.label, m.many) } else { m.label.clone() };
                if let Some(q) = see(c.town.place(m)) {
                    tag(&p, q, &cut(&text), 11.0, if m.who == town::Who::Walker(true) { Color32::from_rgb(150, 255, 170) } else { Color32::from_rgb(255, 170, 150) }, &mut used);
                }
            }
        }
        match &stores {
            None => drop(tag(&p, rect.center_bottom() - Vec2::new(0.0, 72.0), "Measuring the warehouses (files on disk)…", 12.0, MUTED, &mut used)),
            Some(v) if v.is_empty() => drop(tag(&p, rect.center_bottom() - Vec2::new(0.0, 72.0), "No files found for it", 12.0, MUTED, &mut used)),
            _ => {}
        }
        if c.towers.is_empty() {
            tag(&p, rect.center(), "Not running", 18.0, white, &mut used);
        }

        let (all_awake, all) = c.live.state.lock().unwrap().awake();
        let awake = |l: &Load| {
            let s = c.live.state.lock().unwrap();
            l.pids.iter().filter(|p| s.level(**p) > 0).count()
        };
        let here: Vec<&Load> = c.towers.iter().map(|t| &t.load).chain(c.cottages.iter().flatten().map(|h| &h.load)).collect();
        let (here_awake, here_all) = here.iter().fold((0, 0), |s, l| (s.0 + awake(l), s.1 + l.pids.len()));
        // The big line: what is going on.
        let (line, came, went) = c.ticker.show(now);
        let line = line.map(str::to_string);
        let mut lines: Vec<(String, f32, Color32)> = vec![
            (
                if all == 0 {
                    "Looking who is awake…".into()
                } else if c.app.is_some() {
                    format!("{here_awake} of {here_all} processes awake right now")
                } else {
                    format!("{all_awake} of {all} processes awake right now")
                },
                17.0,
                LIT,
            ),
            (format!("{} of memory, {} of it packed away{} · {}{}", size(mem), size(dark), if made >= 0.05 { format!(" · {made:.1} W of heat") } else { String::new() }, traffic(read, write), if c.flow >= 1.0 { format!(" · network {}", rate(c.flow as u64)) } else { String::new() }), 12.5, white),
            (format!("last 10 s: {came} {} started, {went} quit", if came == 1 { "program" } else { "programs" }), 12.5, white),
        ];
        if c.hidden.0 > 0 {
            lines.push((format!("{} more without a house ({})", c.hidden.0, size(c.hidden.1)), 12.5, MUTED));
        }
        if few {
            let n = if c.app.is_some() { (here_awake, here_all) } else { (all_awake, all) };
            lines = vec![(format!("{} programs work right now, {} are asleep", n.0, n.1.saturating_sub(n.0)), 22.0, LIT)];
        }
        if stage::still() {
            lines.push(("Still version: motion is turned off in macOS".into(), 12.5, MUTED));
        }
        let mut y = rect.top() + 12.0;
        for (t, s, ink) in lines {
            let gal = p.layout_no_wrap(t, FontId::proportional(s), ink);
            let r = Rect::from_min_size(pos2(rect.left() + 14.0, y), gal.size());
            p.rect_filled(r.expand2(Vec2::new(7.0, 1.5)), CornerRadius::same(6), Color32::from_rgba_unmultiplied(12, 14, 24, 130));
            y = r.bottom() + 4.0;
            p.galley(r.min, gal, ink);
        }
        if let Some(t) = line.filter(|_| c.tour.is_none()) {
            tag(&p, rect.center_bottom() - Vec2::new(0.0, 38.0), &t, if few { 22.0 } else { 17.0 }, white, &mut Vec::new());
        }
        // Key of the picture, along the bottom.
        let keys = [
            (LIT, "lit = working".to_string()),
            (DARK, "shutters = packed memory".into()),
            (Color32::from_rgb(235, 70, 30), "red glow = makes heat".into()),
            (OUT, "goes out".into()),
            (INN, "comes in".into()),
            (white, format!("truck = {} of files", size(unit))),
            (white, format!("balloon = {} of network", size(parcel))),
            (Color32::from_rgb(150, 200, 255), "beam = graphics".into()),
        ];
        let kids = [(LIT, "light on = somebody works".to_string()), (Color32::from_rgb(235, 70, 30), "red glow = works hard, gets hot".into()), (OUT, "truck = files".into()), (INN, "balloon = internet".into()), (GREEN, "people = programs that come and go".into())];
        let keys = if few { &kids[..] } else { &keys[..] };
        let small = if few { 14.0 } else { 11.5 };
        let gals: Vec<_> = keys.iter().map(|(c, t)| (*c, p.layout_no_wrap(t.clone(), FontId::proportional(small), white))).collect();
        let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 26.0), rect.max);
        p.rect_filled(bar, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(12, 14, 24, 150));
        let mut x = bar.left() + 12.0;
        for (ink, g) in gals {
            if x + g.size().x + 20.0 > bar.right() {
                break;
            }
            p.circle_filled(pos2(x + 4.0, bar.center().y), 4.0, ink);
            let w = g.size().x;
            p.galley(pos2(x + 13.0, bar.center().y - g.size().y / 2.0), g, white);
            x += w + 30.0;
        }

        // The guided tour: what is there right now, one thing after the other.
        if let Some((at, since)) = c.tour {
            let mut stops: Vec<(Option<stage::Eye>, String, String)> = Vec::new();
            let near = |x: f32, y: f32, z: f32, dist: f32| Some(stage::Eye { target: [x, y, z], yaw: 0.5, pitch: 0.24, dist });
            let house = |i: usize| {
                let (at, h) = (c.town.plan.lot(c.towers[i].slot), blocks[i].size().1);
                near(at[0], h * 0.42, at[1], 4.5 + h * 1.6)
            };
            let alive = |k: &Option<String>| k.as_ref().is_some_and(|k| c.towers.iter().any(|t| !t.gone && &t.load.key == k));
            if !alive(&c.cast[0]) {
                c.cast[0] = c.towers.iter().filter(|t| !t.gone && t.load.key != HALL).max_by_key(|t| t.load.mem).map(|t| t.load.key.clone());
            }
            if !alive(&c.cast[1]) || c.cast[1] == c.cast[0] {
                c.cast[1] = c.towers.iter().filter(|t| !t.gone && t.load.key != HALL && Some(&t.load.key) != c.cast[0].as_ref()).max_by(|a, b| a.load.cpu.total_cmp(&b.load.cpu)).map(|t| t.load.key.clone());
            }
            let role = |k: usize| c.towers.iter().enumerate().find(|(_, t)| !t.gone && Some(&t.load.key) == c.cast[k].as_ref());
            let open = |hall: bool| c.towers.iter().enumerate().filter(move |(_, t)| !t.gone && (t.load.key == HALL) == hall);
            stops.push((Some(c.town.home), "This is your Mac, right now".into(), format!("Every building is an app. {all} programs live here. {all_awake} of them are working, the others are asleep.")));
            if let Some((i, t)) = role(0) {
                stops.push((house(i), format!("{} has the tallest tower", t.load.name), format!("Tall means it needs a lot of memory: {}. A lit window means somebody in there works right now.", size(t.load.mem))));
            }
            if let Some((i, t)) = role(1) {
                stops.push((house(i), format!("{} works the hardest of the others", t.load.name), format!("{} of its {} programs are awake. Click a tower later to fly in and see them.", awake(&t.load), t.load.pids.len())));
            }
            if let Some((i, t)) = open(true).next() {
                stops.push((house(i), "The town hall is macOS itself".into(), format!("{} small helpers look after the screen, the sound, the network and everything else, so the apps do not have to.", t.load.pids.len())));
            }
            let gate = c.town.plan.gate();
            stops.push((near(gate[0] * 0.4, 0.5, gate[1] * 0.4, 8.0), "Programs come and go".into(), format!("When a program starts, somebody walks in. When it quits, they go home. In the last 10 seconds {came} came and {went} left.")));
            if !depots.is_empty() {
                let at = c.town.plan.depot(1);
                stops.push((near(at[0], 0.4, at[1], 6.5), "Files live in the warehouses".into(), format!("Trucks bring them to the apps and back. One truck carries {}. Right now: {}.", size(unit), traffic(read, write))));
            }
            stops.push((Some(stage::Eye { target: [0.0, 3.4, 0.0], pitch: 0.16, ..c.town.home }), "Balloons fly to the internet".into(), format!("Blue ones arrive, orange ones leave. Right now {} travel. One balloon carries {}.", rate(c.flow as u64), size(parcel))));
            if let Some(b) = battery {
                let at = c.town.plan.square();
                let state = if b.charging { "It is being filled." } else if b.on_ac { "The Mac is plugged in." } else { "The Mac lives from it now." };
                stops.push((near(at[0], 0.8, at[1], 5.5), "The glass tank is the battery".into(), format!("It is {}% full. {state}", b.percent)));
            }
            stops.push((Some(c.town.home), "Now look around yourself".into(), "Drag to turn, scroll to come closer, click a building to go in. All of this is real and happens now.".into()));
            let at = at.min(stops.len() - 1);
            let last = at + 1 == stops.len();
            let (eye, title, words) = &stops[at];
            if let Some(e) = eye.filter(|_| !resp.dragged() && since.elapsed().as_secs_f32() < 1.5) {
                c.town.camera.goal = e;
            }
            let wide = (rect.width() - 60.0).min(720.0);
            let center = |text: &str, size: f32, ink: Color32| {
                let mut job = egui::text::LayoutJob::simple(text.into(), FontId::proportional(size), ink, wide);
                job.halign = egui::Align::Center;
                ctx.fonts_mut(|f| f.layout_job(job))
            };
            let (a, b) = (center(title, 28.0, Color32::WHITE), center(words, 19.0, TEXT));
            let h = a.size().y + b.size().y.max(50.0) + 74.0;
            let r = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - h / 2.0 - 36.0), Vec2::new(wide + 40.0, h));
            p.rect_filled(r, CornerRadius::same(12), Color32::from_rgba_unmultiplied(10, 12, 20, 210));
            let y = r.top() + 12.0;
            let below = y + a.size().y + 8.0;
            p.galley(pos2(r.center().x, y), a, TEXT);
            p.galley(pos2(r.center().x, below), b, TEXT);
            for k in 0..stops.len() {
                let x = r.center().x + (k as f32 - (stops.len() as f32 - 1.0) / 2.0) * 14.0;
                p.circle_filled(pos2(x, r.bottom() - 24.0), if k == at { 5.0 } else { 3.0 }, if k == at { LIT } else { MUTED });
            }
            let mut button = |x: f32, text: &str| ui.put(Rect::from_center_size(pos2(x, r.bottom() - 24.0), Vec2::new(92.0, 30.0)), egui::Button::new(RichText::new(text).size(15.0))).clicked();
            if at > 0 && button(r.left() + 62.0, "← Back") {
                c.tour = Some((at - 1, now));
            } else if button(r.right() - 62.0, if last { "Done" } else { "Next →" }) {
                c.tour = (!last).then_some((at + 1, now));
                if last {
                    c.town.camera.goal = c.town.home;
                }
            } else if !last && since.elapsed() > Duration::from_secs(9) {
                c.tour = Some((at + 1, now));
            }
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let about = |l: &Load| {
            if few {
                let n = awake(l);
                let what = if n == 0 { "Everybody in there is asleep".into() } else if l.pid.is_some() { "Works right now".into() } else { format!("{n} of {} work right now", l.pids.len()) };
                return format!("{}\n{what}\nTakes {} of space\nClick to go in", l.title(), size(l.mem));
            }
            let mut s = format!("{}{}\n{}, {} compressed or swapped\n{:.0}% CPU", l.name, l.pid.map_or(String::new(), |p| format!(" ({p})")), size(l.mem), size(l.dark), l.cpu);
            let n = awake(l);
            s += &match (l.pid, n) {
                (Some(_), 0) => "\nAsleep".to_string(),
                (Some(_), _) => "\nAwake: working right now".to_string(),
                _ => format!("\n{n} of {} processes awake", l.pids.len()),
            };
            if let Some(f) = &l.folder {
                s += &format!("\nWorks in {f}");
            }
            if let Some(w) = monitor::watts(l.power) {
                s += &format!("\nMakes {w} of heat");
            }
            if l.read + l.write > 0 {
                s += &format!("\n{}", traffic(l.read, l.write));
            }
            if signs.sound.iter().any(|p| l.pids.contains(p)) {
                s += "\nPlays sound";
            }
            if let Some((who, _)) = &starter {
                s += &format!("\nStarted by {who}");
            }
            if !friends.is_empty() {
                let mut names: Vec<&str> = friends.iter().map(|f| c.name_at(f.0)).collect();
                let mut had = std::collections::HashSet::new();
                names.retain(|n| had.insert(*n));
                let more = if names.len() > 4 { format!(" and {} more", names.len() - 4) } else { String::new() };
                names.truncate(4);
                s += &format!("\nConnected with {}{more}", names.join(", "));
            }
            if l.key == HALL {
                s += "\nThe town hall: the many small programs that are macOS itself";
            }
            s + if l.pid.is_some() { "\nClick to look inside" } else { "\nClick to open its city" }
        };
        let mut browse = None;
        let mut tip = None;
        let mut go = None;
        match hot {
            Some(Pick::Tower(i)) => {
                let t = &c.towers[i];
                tip = Some(about(&t.load));
                go = Some((c.town.plan.lot(t.slot), blocks[i].size().1, &t.load));
            }
            Some(Pick::Home(i)) => {
                if let Some(h) = &c.cottages[i] {
                    tip = Some(about(&h.load));
                    go = Some((c.town.plan.home(i), 0.3, &h.load));
                }
            }
            Some(Pick::Battery) => {
                if let Some(b) = battery {
                    let flow = if b.watts.abs() < 0.1 { String::new() } else if b.watts > 0.0 { format!("\n{:.1} W go in", b.watts) } else { format!("\n{:.1} W go out", -b.watts) };
                    let left = b.to_empty.filter(|_| !b.on_ac).map_or(String::new(), |m| format!("\nEmpty in about {}", dur(m as u64 * 60)));
                    tip = Some(format!("The battery: {}% full{flow}{left}", b.percent));
                }
            }
            Some(Pick::Depot(i)) => {
                if let Some(s) = stores.as_ref().and_then(|v| v.get(i)) {
                    let list: Vec<String> = s.paths.iter().map(|p| sys::short(p)).collect();
                    tip = Some(format!("{}\n{}\n{}", s.name, list.join("\n"), if s.bytes.is_some() { "Click to browse it" } else { "macOS keeps this private, so its size is unknown" }));
                    if resp.clicked() && s.bytes.is_some() {
                        browse = s.paths.first().map(|p| if p.is_dir() { p.clone() } else { p.parent().unwrap_or(Path::new("/")).to_path_buf() });
                    }
                }
            }
            None => {}
        }
        if resp.clicked() && c.dive.is_none() {
            if let Some((at, h, l)) = go {
                // Fly to it, then go in.
                c.tour = None;
                let dest = l.pid.map_or(Dest::App(l.key.clone()), |p| Dest::Process(p, l.name.clone()));
                let e = c.town.camera.now;
                c.town.camera.goal = stage::Eye { target: [at[0], h * 0.55, at[1]], yaw: e.yaw, pitch: 0.12, dist: 2.2 };
                c.dive = Some((0.0, dest));
                ctx.request_repaint();
            }
        }
        if resp.double_clicked() && hot.is_none() {
            c.town.camera.goal = c.town.home;
            ctx.request_repaint();
        }
        if let Some((t, dest)) = &mut c.dive {
            *t += dt;
            if *t > 0.65 {
                match dest.clone() {
                    Dest::App(a) => c.open(Some(a)),
                    Dest::Process(pid, n) => {
                        c.dive = None;
                        c.town.camera.goal = c.town.home;
                        c.enter(pid, n);
                    }
                }
            }
        }
        if let Some(t) = tip {
            resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text_at_pointer(t);
        }
        if let Some(d) = browse {
            self.cleaner = None;
            self.explore = Some(explore::Explorer::open(d));
            // Not set_view: it locks `slow`, which is held while drawing.
            self.view = View::Disk;
        }
    }

    /// What every building stands for, from the last sample.
    fn city_loads(&mut self) -> Vec<Load> {
        let c = &mut self.city;
        let snap = &self.mon.snap;
        c.owners.retain(|pid, _| snap.procs.iter().any(|p| p.pid == *pid));
        let own: Vec<String> = snap.procs.iter().map(|p| c.owner_of(p).unwrap_or_else(|| p.app.clone())).collect();
        let sh = c.shared.lock().unwrap();
        let mut apps: HashMap<&str, (Load, bool)> = HashMap::new();
        for (p, app) in snap.procs.iter().zip(&own) {
            let (l, sys) = apps.entry(app).or_insert_with(|| (Load { key: app.clone(), name: app.clone(), ..Load::default() }, true));
            l.add(p, sh.dark.get(&p.pid).copied().unwrap_or(0));
            *sys &= is_system(&p.exe);
        }
        // Small parts of macOS share the town hall.
        let hall = |app: &str| apps.get(app).is_some_and(|(l, sys)| *sys && l.mem < SMALL);
        let mut whole = Load { key: HALL.into(), name: HALL.into(), ..Load::default() };
        for (p, _) in snap.procs.iter().zip(&own).filter(|(_, a)| hall(a)) {
            whole.add(p, sh.dark.get(&p.pid).copied().unwrap_or(0));
        }
        c.list = apps.values().filter(|(l, _)| !hall(&l.key)).map(|(l, _)| (l.key.clone(), l.mem)).chain((!whole.pids.is_empty()).then(|| (HALL.to_string(), whole.mem))).collect();
        c.list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        match &c.app {
            None => {
                let keep: Vec<String> = apps.keys().filter(|a| !hall(a)).map(|a| a.to_string()).collect();
                let mut v: Vec<Load> = keep.iter().filter_map(|k| apps.get(k.as_str())).map(|x| x.0.clone()).collect();
                if !whole.pids.is_empty() {
                    v.push(whole);
                }
                v
            }
            Some(app) => {
                let mut v: Vec<Load> = snap
                    .procs
                    .iter()
                    .zip(&own)
                    .filter(|(_, a)| if app == HALL { hall(a) } else { *a == app })
                    .map(|(p, _)| {
                        let name = if app == HALL { p.name.clone() } else { Some(short_name(&p.name, app)).filter(|n| n != "Helper").or_else(|| sh.roles.get(&p.pid).cloned()).unwrap_or_else(|| "Helper".into()) };
                        let mut l = Load { key: p.pid.to_string(), name, pid: Some(p.pid), ..Load::default() };
                        l.add(p, sh.dark.get(&p.pid).copied().unwrap_or(0));
                        l
                    })
                    .collect();
                tell_apart(&mut v, sys::folder_of);
                v
            }
        }
    }

    /// Background reads for the open city: compressed memory and
    /// the jobs of the helpers every 20 s, and
    /// the app's folders once per visit.
    fn city_collect(&mut self, ctx: &egui::Context, live: bool) {
        let c = &mut self.city;
        if live && c.dark_at.is_none_or(|t| t.elapsed() > Duration::from_secs(20)) && !c.dark_busy.swap(true, Relaxed) {
            c.dark_at = Some(Instant::now());
            let (sh, busy) = (Arc::clone(&c.shared), Arc::clone(&c.dark_busy));
            std::thread::spawn(move || {
                let (m, roles) = (monitor::compressed(), roles());
                let mut s = sh.lock().unwrap();
                (s.dark, s.roles) = (m, roles);
                drop(s);
                busy.store(false, Relaxed);
            });
        }
        let Some(app) = c.app.clone() else { return };
        if c.shared.lock().unwrap().stores.as_ref().is_some_and(|s| s.0 == app) {
            return;
        }
        // The main program's path: the shortest inside the app bundle.
        let Some(exe) = self.mon.snap.procs.iter().filter(|p| p.app == app && !p.exe.is_empty()).map(|p| p.exe.clone()).min_by_key(String::len) else { return };
        if c.stores_busy.swap(true, Relaxed) {
            return;
        }
        let (sh, busy, ctx) = (Arc::clone(&c.shared), Arc::clone(&c.stores_busy), ctx.clone());
        std::thread::spawn(move || {
            let v = measure_stores(&app, &exe);
            sh.lock().unwrap().stores = Some((app, v));
            busy.store(false, Relaxed);
            ctx.request_repaint();
        });
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(k: &str, mem: u64) -> Load {
        Load { key: k.into(), name: k.into(), mem: mem << 20, ..Load::default() }
    }

    #[test]
    fn small_apps_have_no_building() {
        let mut c = City::default();
        c.update(vec![load("a", 100), load("b", 21), load("c", 19)]);
        assert_eq!((c.towers.len(), c.cottages.len(), c.hidden), (2, 1, (0, 0)));
        c.update(vec![load("a", 100), load("b", 18), load("c", 19)]);
        assert!(c.towers.iter().all(|t| !t.gone), "b stays a while");
        c.update(vec![load("a", 100), load("b", 14), load("c", 19)]);
        assert!(c.towers.iter().any(|t| t.gone && t.load.key == "b"));
    }

    #[test]
    fn same_names_are_told_apart_by_folder() {
        let l = |pid: u32, name: &str| Load { key: pid.to_string(), name: name.into(), pid: Some(pid), ..Load::default() };
        let mut v = vec![l(9, "agent"), l(2, "agent"), l(3, "agent"), l(4, "agent"), l(5, "bash"), l(6, "bash"), l(7, "one")];
        tell_apart(&mut v, |pid| match pid {
            2 | 5 => Some("/w/shop".into()),
            9 => Some("/w/shop/.claude/worktrees/blue-fox".into()),
            3 | 7 => Some("/w/blog".into()),
            4 => Some("/w/blog".into()),
            _ => None,
        });
        let t: Vec<&str> = v.iter().map(Load::title).collect();
        assert_eq!(t, ["shop 2", "shop", "blog", "blog 2", "bash: shop", "bash", "one"]);
        let mut page = vec![l(1, "Renderer"), l(2, "Renderer"), l(3, "Renderer")];
        tell_apart(&mut page, |pid| Some(if pid == 2 { "/w/shop" } else { "/" }.into()));
        assert_eq!(page.iter().map(Load::title).collect::<Vec<_>>(), ["Renderer", "Renderer: shop", "Renderer"]);
        assert!(v[0].folder.as_ref().unwrap().ends_with("blue-fox"), "the tooltip has all of it");
        assert_eq!(sys::folder_of(std::process::id()), std::env::current_dir().ok());
    }

    #[test]
    fn the_tour_ends_when_one_goes_somewhere_else() {
        let mut c = City::default();
        c.start_tour(2);
        c.open(Some("x".into()));
        assert!(c.tour.is_none(), "it speaks about the whole Mac");
        assert!(c.back() && c.app.is_none(), "one step back leaves the app");
        c.start_tour(2);
        assert!(c.back() && c.tour.is_none());
    }

    #[test]
    fn old_traffic_is_forgotten() {
        let mut c = City { flow: 5000.0, flow_at: Some(Instant::now()), ..City::default() };
        c.send(Vec::new(), 1.0);
        assert_eq!(c.flow, 5000.0, "the next second may still come");
        c.flow_at = Instant::now().checked_sub(Duration::from_secs(3));
        c.send(Vec::new(), 1.0);
        assert_eq!(c.flow, 0.0);
    }

    #[test]
    fn only_real_heat_glows() {
        assert_eq!([0.0, 0.1, 4.0, 50.0].map(warmth), [0.0, 0.0, 1.0, 1.0]);
        assert!(warmth(1.0) > 0.4 && warmth(1.0) < 0.6);
    }

    #[test]
    fn buildings_keep_their_lots() {
        let mut c = City::default();
        c.open(Some("x".into()));
        c.update(vec![load("a", 100), load("b", 300), load("c", 200)]);
        let slot = |c: &City, k: &str| c.towers.iter().find(|t| t.load.key == k).map(|t| t.slot);
        // Biggest first when the city opens, already standing.
        assert_eq!((slot(&c, "b"), slot(&c, "c"), slot(&c, "a")), (Some(0), Some(1), Some(2)));
        assert_eq!(c.towers[0].shown, (300u64 << 20) as f32);
        c.animate(0.05, 1e6);
        // "b" quits and "d" starts: b sinks on its lot, d gets a new one.
        c.update(vec![load("a", 900), load("c", 200), load("d", 50)]);
        assert_eq!((slot(&c, "a"), slot(&c, "b"), slot(&c, "d")), (Some(2), Some(0), Some(3)));
        assert!(c.animate(0.1, 1e6), "still moving");
        for _ in 0..200 {
            c.animate(0.1, 1e6);
        }
        assert_eq!(slot(&c, "b"), None, "gone once it has sunk");
        assert!(!c.animate(0.1, 1e6), "settled: no more repaints");
        c.update(vec![load("a", 900), load("c", 200), load("d", 50), load("e", 10)]);
        assert_eq!(slot(&c, "e"), Some(0), "the free lot is used again");
    }

    #[test]
    fn windows_stay_with_their_process() {
        let mut c = City::default();
        let app = |pids: &[u32]| vec![Load { pids: pids.to_vec(), ..load("a", 100) }];
        c.update(app(&[1, 2, 3]));
        c.update(app(&[3, 1, 4, 5]));
        let seen: Vec<_> = c.towers[0].windows.iter().map(|w| w.pid).collect();
        assert_eq!(seen, [Some(1), Some(4), Some(3), Some(5)], "4 took the window 2 left");
        let level = |p: u32| if p == 4 { 4 } else { 0 };
        assert!(c.fade(0.1, level));
        for _ in 0..20 {
            c.fade(0.1, level);
        }
        assert!(!c.fade(0.1, level), "settled: no more repaints");
        assert_eq!(c.towers[0].windows.iter().map(|w| w.lit).collect::<Vec<_>>(), [0.0, 1.0, 0.0, 0.0]);
        c.update(app(&[1]));
        assert_eq!(c.towers[0].windows.len(), 1);
    }

    #[test]
    fn trucks_carry_the_traffic() {
        let mut c = City::default();
        c.update(vec![Load { write: 1000, read: 500, ..load("a", 100) }]);
        for _ in 0..10 {
            c.animate(0.1, 100.0);
        }
        // One second: 1000 bytes out and 500 in, 100 a truck (give or take rounding).
        let count = |out| c.town.movers.iter().filter(|m| m.who == town::Who::Truck(out)).count();
        assert!((9..=10).contains(&count(true)), "{}", count(true));
        assert!((4..=5).contains(&count(false)), "{}", count(false));
        assert_eq!(truck_size(117 << 10), 50 << 10);
        assert_eq!(truck_size(100 << 20), 50 << 20);
    }

    #[test]
    fn names_are_shortened() {
        assert_eq!(short_name("Google Chrome Helper (Renderer)", "Google Chrome"), "Renderer");
        assert_eq!(short_name("Google Chrome Helper", "Google Chrome"), "Helper");
        assert_eq!(short_name("Google Chrome", "Google Chrome"), "Main");
        let gpu = "  817 /Applications/X.app/Contents/MacOS/X Helper --type=gpu-process --lang=en";
        assert_eq!(parse_role(gpu), Some((817, "GPU".into())));
        assert_eq!(parse_role("9 X --type=utility --utility-sub-type=network.mojom.NetworkService"), Some((9, "Network".into())));
        assert_eq!(parse_role("10 /bin/zsh -l"), None);
        assert_eq!(short_name("chrome_crashpad_handler", "Google Chrome"), "chrome_crashpad_handler");
    }

    fn mv(kind: Kind, who: (&str, &str), by: (&str, &str), ms: Option<u64>) -> Move {
        let w = |(name, app): (&str, &str), pid| moves::Who { pid, name: name.into(), app: app.into() };
        Move { kind, who: w(who, 77), by: w(by, 1), lived: ms.map(Duration::from_millis) }
    }

    #[test]
    fn moves_are_told_in_plain_words() {
        let t = |m: Move| say(&m, false).1;
        assert_eq!(t(mv(Kind::In, ("X Helper", "X"), ("X", "X"), None)), "X started a helper");
        assert_eq!(t(mv(Kind::In, ("Mail", "Mail"), ("launchd", "launchd"), None)), "macOS started Mail");
        assert_eq!(t(mv(Kind::Visit, ("ps", "ps"), ("bash", "bash"), Some(5))), "bash ran ps, done in 5 ms");
        assert_eq!(t(mv(Kind::Out, ("Mail", "Mail"), ("launchd", "launchd"), Some(180_000))), "Mail quit after 3m");
        assert_eq!(t(mv(Kind::Out, ("", ""), ("", ""), None)), "A program quit");
        assert_eq!(say(&mv(Kind::Out, ("X", "X"), ("", ""), None), true).1, "A helper of X finished");
    }

    #[test]
    fn the_ticker_holds_a_line_and_counts_everything() {
        let (mut k, t) = (Ticker::default(), Instant::now());
        k.hear(&mv(Kind::Visit, ("ps", "ps"), ("bash", "bash"), Some(5)), false, t);
        k.hear(&mv(Kind::In, ("Mail", "Mail"), ("launchd", "launchd"), None), false, t);
        for _ in 0..30 {
            k.hear(&mv(Kind::Visit, ("ps", "ps"), ("bash", "bash"), Some(5)), false, t);
        }
        assert_eq!(k.show(t), (Some("macOS started Mail"), 32, 31), "the interesting one wins");
        k.hear(&mv(Kind::Out, ("Mail", "Mail"), ("launchd", "launchd"), None), false, t);
        assert_eq!(k.show(t + Duration::from_secs(1)).0, Some("macOS started Mail"), "long enough to read");
        assert_eq!(k.show(t + Duration::from_secs(3)).0, Some("Mail quit"));
        assert_eq!(k.show(t + Duration::from_secs(12)), (None, 0, 0));
    }

    #[test]
    fn people_walk_from_the_parent_to_their_house() {
        let mut c = City::default();
        let two = |c: &mut City, kid: bool| {
            let mut v = vec![Load { pids: vec![1], ..load("a", 100) }];
            if kid {
                v.push(Load { pids: vec![77], ..load("b", 50) });
            }
            c.update(v);
        };
        two(&mut c, false);
        let t = Instant::now();
        c.walk(vec![mv(Kind::In, ("b", "b"), ("a", "a"), None)], t);
        assert!(c.town.movers.is_empty(), "waits for the house");
        two(&mut c, true);
        c.walk(Vec::new(), t + Duration::from_millis(500));
        assert_eq!(c.town.movers.len(), 1);
        c.walk(vec![mv(Kind::Out, ("b", "b"), ("a", "a"), None), mv(Kind::Visit, ("ps", "ps"), ("a", "a"), Some(3))], t);
        assert_eq!(c.town.movers.len(), 3);
        // Neither lives here: only counted.
        c.walk(vec![mv(Kind::Visit, ("ps", "ps"), ("zz", "zz"), Some(3))].into_iter().map(|mut m| { m.by.pid = 5; m }).collect(), t);
        assert_eq!(c.town.movers.len(), 3);
        assert_eq!(c.ticker.show(t).1, 3);
    }

    #[test]
    fn connections_are_drawn_between_houses() {
        let mut c = City::default();
        c.update(vec![Load { pids: vec![1, 2], ..load("a", 100) }, Load { pids: vec![3], ..load("b", 50) }, Load { pids: vec![4], ..load("c", 5) }]);
        let wires = links::Links::from([((1, 2, How::Pipe), 4), ((1, 3, How::Pipe), 1), ((2, 3, How::Pipe), 2), ((2, 4, How::Net), 1), ((2, 99, How::Socket), 1)]);
        let f = c.friends(Spot::Lot(0), &wires);
        assert_eq!(f, [(Spot::Lot(1), How::Pipe, 3), (Spot::Cottage(0), How::Net, 1)], "not itself, and nobody unknown");
        assert_eq!((c.name_at(f[1].0), ways(f[0].1, f[0].2)), ("c", "3 pipes".to_string()));
    }

    #[test]
    fn balloons_carry_the_network() {
        let mut c = City::default();
        c.update(vec![Load { pids: vec![5], ..load("a", 100) }]);
        c.send(vec![HashMap::from([(5, (150, 80)), (6, (900, 900))])], 100.0);
        assert_eq!(c.town.balloons.iter().map(|b| b.up).collect::<Vec<_>>(), [false], "80 bytes wait for the rest");
        c.send(vec![HashMap::from([(5, (0, 30))])], 100.0);
        assert_eq!(c.town.balloons.iter().filter(|b| b.up).count(), 1);
    }
}
