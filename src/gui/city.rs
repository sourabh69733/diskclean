//! City view: memory as buildings, processes as windows that light up while
//! they work, disk as warehouses, disk traffic as trucks.
//! "Whole Mac" has one building per app; an app's city has one per process,
//! and clicking a process shows its memory block by block.

use super::*;
use crate::live::{Level, Live};
use crate::scan;
use egui::{pos2, Align2, FontId, Pos2, Rect, Shape};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const COLS: usize = 10;
/// Distance between buildings, in building widths.
const PITCH: f32 = 1.25;
const MAX_BUILDINGS: usize = 60;
/// Apps below this have no building in the whole-Mac city.
const SMALL: u64 = 20 << 20;
const RAM: [Color32; 3] = [Color32::from_rgb(133, 183, 235), Color32::from_rgb(55, 138, 221), Color32::from_rgb(24, 95, 165)];
const DARK: [Color32; 3] = [Color32::from_rgb(110, 110, 118), Color32::from_rgb(76, 76, 84), Color32::from_rgb(56, 56, 64)];
const STORE: [Color32; 3] = [Color32::from_rgb(93, 202, 165), Color32::from_rgb(29, 158, 117), Color32::from_rgb(15, 110, 86)];
const LOCKED: [Color32; 3] = [Color32::from_rgb(70, 74, 86), Color32::from_rgb(56, 60, 70), Color32::from_rgb(46, 50, 60)];
const TRUCK: [Color32; 3] = [Color32::from_rgb(250, 199, 117), Color32::from_rgb(239, 159, 39), Color32::from_rgb(186, 117, 23)];
/// A window with nobody working behind it, and one with somebody.
const UNLIT: Color32 = Color32::from_rgb(20, 36, 62);
const LIT: Color32 = Color32::from_rgb(255, 226, 125);
/// Ground floor of every building, in building widths: room for windows.
const BASE: f32 = 0.55;
const GROUND: Color32 = Color32::from_rgb(26, 29, 37);
const ROAD: Color32 = Color32::from_rgb(48, 52, 62);

/// One building's data: an app, or a process of the open app.
#[derive(Clone, Debug, Default, PartialEq)]
struct Load {
    key: String,
    name: String,
    pid: Option<u32>,
    /// All its processes; one for a process's own building.
    pids: Vec<u32>,
    mem: u64,
    /// Compressed or swapped out, part of `mem`.
    dark: u64,
    cpu: f32,
    read: u64,
    write: u64,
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
    /// Disk traffic not yet put on a truck.
    out: f32,
    inn: f32,
}

struct Truck {
    from: f32,
    /// 0 at the building, 1 at the warehouses.
    at: f32,
    out: bool,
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

#[derive(Default)]
pub(super) struct City {
    /// Open app; None is the whole Mac.
    app: Option<String>,
    inside: Option<(u32, String)>,
    towers: Vec<Tower>,
    trucks: Vec<Truck>,
    hidden: (usize, u64),
    seen: Option<Instant>,
    frame: Option<Instant>,
    /// Tallest building in bytes, smoothed so the city does not jump.
    top: f32,
    shared: Arc<Mutex<Shared>>,
    dark_busy: Arc<AtomicBool>,
    dark_at: Option<Instant>,
    stores_busy: Arc<AtomicBool>,
    map: memmap::MemMap,
    live: Live,
    /// Open journey; it covers the city.
    pub journey: Option<journey::Journey>,
    /// Open floor below the city: the chip.
    pub machine: Option<machine::View>,
}

/// Brightness of a window for each level of work.
fn glow(l: Level) -> f32 {
    [0.0, 0.7, 0.8, 0.9, 1.0][l.min(4) as usize]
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
            self.trucks.clear();
            self.top = 0.0;
            self.seen = None;
        }
        self.app = app;
        self.inside = None;
    }

    pub fn enter(&mut self, pid: u32, name: String) {
        self.inside = Some((pid, name));
    }

    /// Leaves the journey or the machine, the inside of a process, then the app. False when already at the top.
    pub fn back(&mut self) -> bool {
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
    /// first free lot, missing ones start to sink.
    fn update(&mut self, loads: Vec<Load>) {
        let mut loads = loads;
        loads.sort_by(|a, b| b.mem.cmp(&a.mem));
        // Small apps would only be flat tiles. A standing one may shrink a bit
        // more before it goes, so that it does not come and go at the limit.
        let big = |l: &Load| self.app.is_some() || l.mem >= if self.towers.iter().any(|t| !t.gone && t.load.key == l.key) { SMALL * 3 / 4 } else { SMALL };
        let (mut loads, mut rest): (Vec<Load>, Vec<Load>) = loads.into_iter().partition(big);
        rest.extend(loads.split_off(loads.len().min(MAX_BUILDINGS)));
        self.hidden = (rest.len(), rest.iter().map(|l| l.mem).sum());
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
            let mut t = Tower { shown, load: l, windows: Vec::new(), grown: if first { 1.0 } else { 0.0 }, slot, gone: false, out: 0.0, inn: 0.0 };
            t.move_in();
            self.towers.push(t);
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
            t.out += t.load.write as f32 * dt / unit;
            t.inn += t.load.read as f32 * dt / unit;
            let from = lot(t.slot).0 + 0.5;
            while t.out >= 1.0 {
                t.out -= 1.0;
                self.trucks.push(Truck { from, at: 0.0, out: true });
            }
            while t.inn >= 1.0 {
                t.inn -= 1.0;
                self.trucks.push(Truck { from, at: 1.0, out: false });
            }
        }
        self.towers.retain(|t| !t.gone || t.shown > 0.0 || t.grown > 0.0);
        for t in &mut self.trucks {
            t.at += if t.out { dt } else { -dt } / 4.0;
        }
        self.trucks.retain(|t| (0.0..=1.0).contains(&t.at));
        let top = self.towers.iter().map(|t| t.load.mem).max().unwrap_or(0).max(64 << 20) as f32;
        self.top = if self.top == 0.0 { top } else { self.top + (top - self.top) * k };
        moving || !self.trucks.is_empty()
    }

    /// Fades windows toward what their process does now: on quickly, off
    /// slower. True while one is still changing.
    fn fade(&mut self, dt: f32, level: impl Fn(u32) -> Level) -> bool {
        let mut moving = false;
        for w in self.towers.iter_mut().flat_map(|t| &mut t.windows) {
            let to = w.pid.map_or(0.0, |p| glow(level(p)));
            if w.lit != to {
                w.lit = if w.lit < to { (w.lit + dt * 6.0).min(to) } else { (w.lit - dt * 2.0).max(to) };
                moving = true;
            }
        }
        moving
    }
}

/// How `n` windows fit on the two visible sides of a building `h` pixels high
/// and `u` wide a side: columns a side, rows, processes behind each window.
fn grid(n: usize, u: f32, h: f32) -> (usize, usize, usize) {
    let rows = |c: usize| ((h - 3.0) / (u / c as f32 * 1.1)).max(1.0) as usize;
    let most = ((u / 4.0) as usize).clamp(3, 9);
    let c = (3..=most).find(|c| 2 * c * rows(*c) >= n).unwrap_or(most);
    (c, rows(c), n.div_ceil(2 * c * rows(c)).max(1))
}

/// Ground position of a lot.
fn lot(slot: usize) -> (f32, f32) {
    ((slot % COLS) as f32 * PITCH, (slot / COLS) as f32 * PITCH)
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

/// Screen geometry: `u` pixels per ground unit, `o` where lot (0, 0) starts.
#[derive(Clone, Copy)]
struct Iso {
    u: f32,
    o: Pos2,
}

#[derive(Clone, Copy)]
struct Boxy {
    x: f32,
    y: f32,
    w: f32,
    d: f32,
}

impl Iso {
    fn at(&self, x: f32, y: f32, z: f32) -> Pos2 {
        pos2(self.o.x + (x - y) * self.u, self.o.y + (x + y) * self.u / 2.0 - z)
    }

    fn ground(&self, p: &egui::Painter, b: Boxy, c: Color32) {
        let (x, y) = (b.x + b.w, b.y + b.d);
        p.add(Shape::convex_polygon(vec![self.at(b.x, b.y, 0.0), self.at(x, b.y, 0.0), self.at(x, y, 0.0), self.at(b.x, y, 0.0)], c, Stroke::NONE));
    }

    /// A box from height `lo` to `hi` (pixels): roof, left and right side.
    fn solid(&self, p: &egui::Painter, b: Boxy, lo: f32, hi: f32, c: [Color32; 3]) {
        let (x, y) = (b.x + b.w, b.y + b.d);
        let face = |v: Vec<Pos2>, c| p.add(Shape::convex_polygon(v, c, Stroke::NONE));
        face(vec![self.at(b.x, y, lo), self.at(x, y, lo), self.at(x, y, hi), self.at(b.x, y, hi)], c[1]);
        face(vec![self.at(x, b.y, lo), self.at(x, y, lo), self.at(x, y, hi), self.at(x, b.y, hi)], c[2]);
        face(vec![self.at(b.x, b.y, hi), self.at(x, b.y, hi), self.at(x, y, hi), self.at(b.x, y, hi)], c[0]);
    }

    /// Windows on the left and right side, from the top floor down (the lower
    /// floors are often hidden by other buildings).
    fn windows(&self, p: &egui::Painter, b: Boxy, h: f32, lit: &[f32]) {
        let (cols, rows, each) = grid(lit.len(), self.u, h);
        let step = 1.0 / cols as f32;
        let floor = self.u * step * 1.1;
        let (x1, y1) = (b.x + b.w, b.y + b.d);
        let mut mesh = egui::Mesh::default();
        for (i, group) in lit.chunks(each).enumerate().take(2 * cols * rows) {
            let l = group.iter().copied().fold(0.0, f32::max);
            let (row, col) = (i / (2 * cols), i % (2 * cols));
            let right = col >= cols;
            let a = (col % cols) as f32 * step + step * 0.2;
            let (a, z) = ((a, a + step * 0.6), h - 2.0 - row as f32 * floor);
            let (hi, lo) = (z - floor * 0.15, z - floor * 0.8);
            let at = |k: f32, z: f32| if right { self.at(x1, y1 - k, z) } else { self.at(b.x + k, y1, z) };
            let c = UNLIT.lerp_to_gamma(LIT, l);
            let c = if right { c.lerp_to_gamma(Color32::BLACK, 0.15) } else { c };
            let n = mesh.vertices.len() as u32;
            for q in [at(a.0, lo), at(a.1, lo), at(a.1, hi), at(a.0, hi)] {
                mesh.colored_vertex(q, c);
            }
            mesh.add_triangle(n, n + 1, n + 2);
            mesh.add_triangle(n, n + 2, n + 3);
        }
        p.add(mesh);
    }

    fn outline(&self, b: Boxy, h: f32) -> Vec<Pos2> {
        let (x, y) = (b.x + b.w, b.y + b.d);
        vec![self.at(b.x, y, 0.0), self.at(x, y, 0.0), self.at(x, b.y, 0.0), self.at(x, b.y, h), self.at(b.x, b.y, h), self.at(b.x, y, h)]
    }
}

/// Whether `q` is inside a convex polygon.
fn inside(poly: &[Pos2], q: Pos2) -> bool {
    let side = |i: usize| {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        (b.x - a.x) * (q.y - a.y) - (b.y - a.y) * (q.x - a.x)
    };
    let n = poly.len();
    (0..n).all(|i| side(i) >= 0.0) || (0..n).all(|i| side(i) <= 0.0)
}

/// Long warehouse names would run off the left edge.
fn cut(name: &str) -> String {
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

impl Gui {
    pub(super) fn city(&mut self, ui: &mut Ui, slow: &Slow) {
        let ctx = ui.ctx().clone();
        let live = !self.paused && !self.mon.wants.idle.load(Relaxed);
        let esc = !self.modal_open() && !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if esc {
            self.city.back();
        }

        if let Some(j) = &mut self.city.journey {
            let mut leave = false;
            ui.horizontal(|ui| {
                leave = ui.button("← City").clicked();
                ui.heading(RichText::new("The journey of a key press").strong());
                if j.started() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("↺ Show it again").clicked() {
                            j.replay();
                        }
                        muted(ui, "Space: a new press · click a place to stay there");
                    });
                }
            });
            j.show(ui);
            if leave {
                self.city.journey = None;
            }
            return;
        }

        if let Some(m) = &mut self.city.machine {
            let mut leave = false;
            ui.horizontal(|ui| {
                leave = ui.button("↑ City").clicked();
                ui.heading(RichText::new("The machine under the city").strong());
                muted(ui, "what the chip itself is doing right now");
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
                (_, Some((pid, n))) => format!("Inside {n} ({pid})"),
                (Some(a), _) => format!("City of {a}"),
                _ => "City: whole Mac".into(),
            };
            ui.heading(RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let cur = self.city.app.clone().unwrap_or_else(|| "Whole Mac".into());
                egui::ComboBox::from_id_salt("city-app").width(210.0).selected_text(cur).show_ui(ui, |ui| {
                    if ui.selectable_label(self.city.app.is_none(), "Whole Mac").clicked() {
                        open = Some(None);
                    }
                    for a in view::sorted(&self.mon.snap.apps, Sort::Mem, "").iter().take(30) {
                        if ui.selectable_label(self.city.app.as_ref() == Some(&a.name), format!("{}  {}", a.name, gb(a.mem))).clicked() {
                            open = Some(Some(a.name.clone()));
                        }
                    }
                });
                if self.city.app.is_none() && ui.button("↓ The machine").on_hover_text("Go down to the chip: its workers, its desk and the traffic between them").clicked() {
                    self.city.machine = Some(machine::View::default());
                }
                if self.city.app.is_none() && ui.button("▶ Follow a key press").on_hover_text("What happens between your finger and the screen").clicked() {
                    self.city.journey = Some(journey::Journey::open());
                }
            });
        });
        if let Some(a) = open {
            self.city.open(a);
        }
        if let Some((pid, _)) = self.city.inside.clone() {
            self.city.map.show(ui, pid, self.mon.snap.procs.iter().find(|p| p.pid == pid), live);
            return;
        }
        self.city_collect(&ctx, live);

        let c = &mut self.city;
        // New monitor sample: new targets.
        if c.seen != Some(self.last) {
            c.seen = Some(self.last);
            let sh = c.shared.lock().unwrap();
            let snap = &self.mon.snap;
            let dark = |pids: &[u32], mem: u64| pids.iter().filter_map(|p| sh.dark.get(p)).sum::<u64>().min(mem);
            let loads: Vec<Load> = match &c.app {
                None => snap
                    .apps
                    .iter()
                    .map(|a| Load { key: a.name.clone(), name: a.name.clone(), pid: None, pids: a.pids.clone(), mem: a.mem, dark: dark(&a.pids, a.mem), cpu: a.cpu, read: a.read, write: a.write })
                    .collect(),
                Some(app) => snap
                    .procs
                    .iter()
                    .filter(|p| &p.app == app)
                    .map(|p| Load { key: p.pid.to_string(), name: Some(short_name(&p.name, app)).filter(|n| n != "Helper").or_else(|| sh.roles.get(&p.pid).cloned()).unwrap_or_else(|| "Helper".into()), pid: Some(p.pid), pids: vec![p.pid], mem: p.mem, dark: dark(&[p.pid], p.mem), cpu: p.cpu, read: p.read, write: p.write })
                    .collect(),
            };
            drop(sh);
            c.update(loads);
        }
        let stores: Option<Vec<Store>> = match &c.app {
            None => (!slow.spots.is_empty()).then(|| {
                slow.spots.iter().take(4).map(|s| Store { name: s.label.clone(), paths: vec![sys::expand(&s.path)], bytes: Some(s.bytes) }).collect()
            }),
            Some(app) => c.shared.lock().unwrap().stores.as_ref().filter(|s| &s.0 == app).map(|s| s.1.clone()),
        };

        let sum = |f: fn(&Load) -> u64| c.towers.iter().map(|t| f(&t.load)).sum::<u64>();
        let (mem, dark, read, write) = (sum(|l| l.mem) + c.hidden.1, sum(|l| l.dark), sum(|l| l.read), sum(|l| l.write));
        let unit = truck_size(read + write);
        let now = Instant::now();
        let dt = c.frame.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.2));
        c.frame = Some(now);
        let mut lights = false;
        if live {
            c.live.keep(&ctx);
            let state = Arc::clone(&c.live.state);
            let s = state.lock().unwrap();
            lights = c.fade(dt, |p| s.level(p));
        }
        if live && c.animate(dt, unit as f32) {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if lights {
            ctx.request_repaint_after(Duration::from_millis(66));
        }
        let awake = |t: &Tower| {
            let s = c.live.state.lock().unwrap();
            t.load.pids.iter().filter(|p| s.level(**p) > 0).count()
        };

        let what = if c.app.is_some() { "processes" } else { "apps" };
        let small = if c.hidden.0 > 0 { format!(" · {} smaller ones not drawn ({})", c.hidden.0, size(c.hidden.1)) } else { String::new() };
        ui.label(format!(
            "{} in {} {what}, {} of it compressed or swapped · {}{small}",
            size(mem),
            c.towers.iter().filter(|t| !t.gone).count() + c.hidden.0,
            size(dark),
            traffic(read, write)
        ));
        let (all_awake, all) = c.live.state.lock().unwrap().awake();
        let (here_awake, here) = c.towers.iter().fold((0, 0), |s, t| (s.0 + awake(t), s.1 + t.load.pids.len()));
        ui.label(RichText::new(if all == 0 {
            "Looking who is awake…".into()
        } else if c.app.is_some() {
            format!("{here_awake} of {here} processes awake right now")
        } else {
            format!("{all_awake} of {all} processes awake right now, {} of them not drawn: macOS itself and small apps", all_awake.saturating_sub(here_awake))
        }).color(LIT));
        ui.horizontal_wrapped(|ui| {
            swatch(ui, LIT, if c.app.is_some() { "lit = working right now, brighter = more CPU" } else { "window = one process, lit = working right now" });
            swatch(ui, RAM[1], "in RAM");
            swatch(ui, DARK[0], "packed away: compressed or swapped");
            swatch(ui, STORE[1], "files on disk (own height scale)");
            swatch(ui, TRUCK[1], format!("truck = {} of disk traffic", size(unit)));
        });

        // Scale the whole city to the space that is left.
        let room = Vec2::new(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(320.0));
        let (rect, resp) = ui.allocate_exact_size(room, egui::Sense::click());
        let p = ui.painter_at(rect);
        let rows = (c.towers.iter().map(|t| t.slot / COLS + 1).max().unwrap_or(1)).max(3) as f32;
        let (wx, road) = (COLS as f32 * PITCH, rows * PITCH + 0.3);
        let shop = road + 1.6;
        let wy = shop + 2.4;
        const RISE: f32 = 5.0;
        let u = (room.x / (wx + wy + 0.5)).min(room.y / ((wx + wy) / 2.0 + RISE + BASE + 1.0));
        let iso = Iso { u, o: pos2(rect.center().x + (wy - wx) / 2.0 * u, rect.top() + (RISE + BASE + 0.9) * u) };
        let g = |x: f32, y: f32, w: f32, d: f32| Boxy { x, y, w, d };
        iso.ground(&p, g(-0.3, -0.3, wx + 0.35, road), GROUND);
        iso.ground(&p, g(-0.3, road, wx + 0.35, 1.1), ROAD);
        iso.ground(&p, g(-0.3, shop - 0.2, wx + 0.35, 2.6), GROUND);

        let mouse = resp.hover_pos();
        let mut order: Vec<&Tower> = c.towers.iter().collect();
        order.sort_by_key(|t| (t.slot / COLS + t.slot % COLS, t.slot));
        let height = |t: &Tower| (t.shown / c.top * RISE * u + t.grown * BASE * u).max(1.5);
        let place = |t: &Tower| {
            let (x, y) = lot(t.slot);
            g(x, y, 1.0, 1.0)
        };
        let hit = mouse.and_then(|m| order.iter().rev().find(|t| inside(&iso.outline(place(t), height(t)), m)).map(|t| t.load.key.clone()));
        for t in &order {
            let (b, h) = (place(t), height(t));
            let off = h * (t.load.dark as f32 / t.load.mem.max(1) as f32).min(1.0);
            if off > 0.5 {
                iso.solid(&p, b, 0.0, off, DARK);
            }
            if h - off > 0.5 || off <= 0.5 {
                iso.solid(&p, b, off, h, RAM);
            }
            let mut z = u * 0.32;
            while z < h - 1.0 {
                p.add(Shape::line(vec![iso.at(b.x, b.y + 1.0, z), iso.at(b.x + 1.0, b.y + 1.0, z), iso.at(b.x + 1.0, b.y, z)], Stroke::new(0.7, Color32::from_white_alpha(45))));
                z += u * 0.32;
            }
            if t.grown > 0.5 && !t.windows.is_empty() {
                // A process's own building lights up as a whole floor.
                let lit: Vec<f32> = if t.load.pid.is_some() { vec![t.windows[0].lit; 6] } else { t.windows.iter().map(|w| w.lit).collect() };
                iso.windows(&p, b, h, &lit);
            }
            if hit.as_ref() == Some(&t.load.key) {
                p.add(Shape::closed_line(iso.outline(b, h), Stroke::new(1.5, Color32::WHITE)));
            }
        }
        // Names of the tallest buildings, where they do not cover each other.
        let mut tall = order.clone();
        tall.sort_by(|a, b| b.shown.total_cmp(&a.shown));
        let mut used: Vec<Rect> = Vec::new();
        let font = FontId::proportional(12.0);
        for t in tall.iter().take(16).filter(|t| !t.gone && t.shown > c.top * 0.03) {
            let b = place(t);
            let q = iso.at(b.x + 0.5, b.y + 0.5, height(t)) - Vec2::new(0.0, u * 0.45 + 2.0);
            let gal = p.layout_no_wrap(t.load.name.clone(), font.clone(), TEXT);
            let r = Align2::CENTER_BOTTOM.anchor_size(q, gal.size()).expand(2.0);
            if used.iter().any(|o| o.intersects(r)) || !rect.contains_rect(r) {
                continue;
            }
            p.rect_filled(r, CornerRadius::same(3), Color32::from_black_alpha(150));
            p.galley(r.min + Vec2::splat(2.0), gal, TEXT);
            used.push(r);
        }

        let dock = 2.95;
        for t in &c.trucks {
            let k = t.at * 1.35;
            let lane = road + if t.out { 0.25 } else { 0.65 };
            let (x, y) = if k < 1.0 { (t.from + (dock - t.from) * k, lane) } else { (dock, lane + (k - 1.0) * 4.0) };
            iso.solid(&p, g(x, y, 0.34, 0.22), 0.0, u * 0.2, TRUCK);
        }

        let mut browse = None;
        let mut tip = hit.as_ref().and_then(|k| c.towers.iter().find(|t| &t.load.key == k)).map(|t| {
            let l = &t.load;
            let mut s = format!("{}{}\n{}, {} compressed or swapped\n{:.0}% CPU", l.name, l.pid.map_or(String::new(), |p| format!(" ({p})")), size(l.mem), size(l.dark), l.cpu);
            let n = awake(t);
            s += &match (l.pid, n) {
                (Some(_), 0) => "\nAsleep".to_string(),
                (Some(_), _) => "\nAwake: working right now".to_string(),
                _ => format!("\n{n} of {} processes awake", l.pids.len()),
            };
            if l.read + l.write > 0 {
                s += &format!("\n{}", traffic(l.read, l.write));
            }
            s + if l.pid.is_some() { "\nClick to look inside" } else { "\nClick to open its city" }
        });
        match &stores {
            None => {
                p.text(iso.at(wx / 2.0, shop + 1.0, 0.0), Align2::CENTER_CENTER, "Measuring its files on disk…", font.clone(), MUTED);
            }
            Some(v) if v.is_empty() => {
                p.text(iso.at(wx / 2.0, shop + 1.0, 0.0), Align2::CENTER_CENTER, "No files found for it", font.clone(), MUTED);
            }
            Some(v) => {
                let max = v.iter().filter_map(|s| s.bytes).max().unwrap_or(1).max(1) as f32;
                for (i, s) in v.iter().take(4).enumerate() {
                    let b = g(i as f32 * 3.2, shop, 2.4, 2.0);
                    let h = s.bytes.map_or(0.25, |x| (x as f32 / max * 2.0).max(0.08)) * u;
                    iso.solid(&p, b, 0.0, h, if s.bytes.is_some() { STORE } else { LOCKED });
                    let mid = iso.at(b.x + 1.2, b.y + 1.0, h);
                    let ink = if s.bytes.is_some() { Color32::from_rgb(4, 44, 38) } else { TEXT };
                    p.text(mid, Align2::CENTER_CENTER, s.bytes.map_or("locked".into(), size), FontId::proportional(13.0), ink);
                    p.text(iso.at(b.x + 1.0, b.y + 2.0, 0.0) + Vec2::new(-2.0, 4.0), Align2::RIGHT_TOP, cut(&s.name), font.clone(), MUTED);
                    if mouse.is_some_and(|m| inside(&iso.outline(b, h), m)) {
                        p.add(Shape::closed_line(iso.outline(b, h), Stroke::new(1.5, Color32::WHITE)));
                        let list: Vec<String> = s.paths.iter().map(|p| sys::short(p)).collect();
                        tip = Some(format!("{}\n{}\n{}", s.name, list.join("\n"), if s.bytes.is_some() { "Click to browse it" } else { "macOS keeps this private, so its size is unknown" }));
                        if resp.clicked() && s.bytes.is_some() {
                            browse = s.paths.first().map(|p| if p.is_dir() { p.clone() } else { p.parent().unwrap_or(Path::new("/")).to_path_buf() });
                        }
                    }
                }
            }
        }
        if c.towers.is_empty() {
            p.text(rect.center(), Align2::CENTER_CENTER, "Not running", FontId::proportional(18.0), MUTED);
        }
        if resp.clicked() {
            if let Some(t) = hit.as_ref().and_then(|k| c.towers.iter().find(|t| &t.load.key == k)) {
                match t.load.pid {
                    Some(pid) => {
                        let n = t.load.name.clone();
                        c.enter(pid, n);
                    }
                    None => {
                        let n = t.load.name.clone();
                        c.open(Some(n));
                    }
                }
                ctx.request_repaint();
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

    /// Background reads for the open city: compressed memory every 20 s, and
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
        assert_eq!((c.towers.len(), c.hidden), (2, (1, 19 << 20)));
        c.update(vec![load("a", 100), load("b", 18), load("c", 19)]);
        assert!(c.towers.iter().all(|t| !t.gone), "b stays a while");
        c.update(vec![load("a", 100), load("b", 14), load("c", 19)]);
        assert!(c.towers.iter().any(|t| t.gone && t.load.key == "b"));
    }

    #[test]
    fn buildings_keep_their_lots() {
        let mut c = City { app: Some("x".into()), ..City::default() };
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
    fn every_process_gets_a_window() {
        for n in [1, 7, 40, 150, 900] {
            for (u, h) in [(18.0, 10.0), (36.0, 20.0), (36.0, 180.0)] {
                let (cols, rows, each) = grid(n, u, h);
                assert!(2 * cols * rows * each >= n, "{n} in {u} x {h}");
                assert!(u / cols as f32 >= 4.0, "windows can be seen");
            }
        }
        assert_eq!(grid(24, 36.0, 60.0).2, 1);
    }

    #[test]
    fn trucks_carry_the_traffic() {
        let mut c = City::default();
        c.update(vec![Load { write: 1000, read: 500, ..load("a", 100) }]);
        for _ in 0..10 {
            c.animate(0.1, 100.0);
        }
        // One second: 1000 bytes out and 500 in, 100 a truck (give or take rounding).
        let out = c.trucks.iter().filter(|t| t.out).count();
        assert!((9..=10).contains(&out), "{out}");
        assert!((4..=5).contains(&(c.trucks.len() - out)), "{}", c.trucks.len() - out);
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

    #[test]
    fn points_in_buildings() {
        let iso = Iso { u: 20.0, o: pos2(100.0, 100.0) };
        let o = iso.outline(Boxy { x: 0.0, y: 0.0, w: 1.0, d: 1.0 }, 50.0);
        assert!(inside(&o, pos2(100.0, 90.0)) && !inside(&o, pos2(130.0, 90.0)) && !inside(&o, pos2(100.0, 30.0)));
    }
}
