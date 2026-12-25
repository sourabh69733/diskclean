//! Inside one process: a workshop. Every thread has a desk, the open files
//! stand on a shelf, and the back wall is the memory, block by block.

use super::memmap::{Block, MemMap};
use super::stage::{hit, rgb, unit, Camera, Eye, Kind, Look, Scene, Shape, Thing, V3};
use super::town::{dice, hue};
use super::*;
use crate::links::{Doing, Eyes, Look as Seen};
use egui::{pos2, FontId, Pos2, Rect};

const DESKS: usize = 48;
const BOOKS: usize = 36;
const ROW: usize = 8;

/// A sentence for programs people ask about.
pub(super) fn job(name: &str, role: &str) -> Option<&'static str> {
    const JOBS: [(&str, &str); 44] = [
        ("Renderer", "Shows one web page or window, shut off from the others"),
        ("GPU", "Draws for the whole app with the graphics chip"),
        ("Network", "Talks to the internet for the whole app"),
        ("Storage", "Keeps cookies and saved pages"),
        ("Audio", "Plays the sound of the app"),
        ("Main", "The main program: windows, menus and everything it starts"),
        ("kernel_task", "The heart of macOS: hands out time, memory and devices"),
        ("launchd", "The first program: it starts all the others"),
        ("WindowServer", "Puts all windows together and sends them to the screen"),
        ("Finder", "Shows your files and the desktop"),
        ("Dock", "The Dock, and switching between apps"),
        ("ControlCenter", "The icons at the top right of the screen"),
        ("mds", "Knows what is in your files, for Spotlight"),
        ("mds_stores", "Writes the index of Spotlight"),
        ("mdworker_shared", "Reads one file at a time for Spotlight"),
        ("coreaudiod", "Mixes the sound of all apps"),
        ("bluetoothd", "Talks to mice, keyboards and headphones"),
        ("airportd", "Looks after Wi-Fi"),
        ("configd", "Knows which network you are in"),
        ("mDNSResponder", "Finds the address behind a name like apple.com"),
        ("trustd", "Checks that web sites and apps are who they say"),
        ("securityd", "Guards passwords and keys"),
        ("loginwindow", "Lets you in, and keeps the screen locked"),
        ("logd", "Writes the diary of the system"),
        ("fseventsd", "Tells apps when a file has changed"),
        ("syspolicyd", "Checks an app before it opens the first time"),
        ("powerd", "Decides when the Mac sleeps"),
        ("thermalmonitord", "Keeps the Mac from getting too hot"),
        ("runningboardd", "Decides which apps may run at full speed"),
        ("cloudd", "Carries files to and from iCloud"),
        ("bird", "Carries files to and from iCloud Drive"),
        ("photoanalysisd", "Looks for people and things in your photos"),
        ("photolibraryd", "Keeps your photo library in order"),
        ("backupd", "Makes Time Machine backups"),
        ("softwareupdated", "Looks for updates"),
        ("softwareupdate", "Looks for updates"),
        ("notifyd", "Passes short messages between programs"),
        ("distnoted", "Passes short messages between programs"),
        ("cfprefsd", "Keeps the settings of all apps"),
        ("sharingd", "AirDrop and Handoff"),
        ("com.apple.WebKit.WebContent", "Shows one web page, shut off from the others"),
        ("MTLCompilerService", "Prepares drawing programs for the graphics chip"),
        ("zsh", "The command line: it reads what you type and starts programs"),
        ("bash", "The command line: it reads commands and starts programs"),
    ];
    let find = |n: &str| JOBS.iter().find(|j| j.0 == n).map(|j| j.1);
    // A name says more than a guess from the app's structure.
    find(name).or_else(|| find(role))
}

#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Desk(usize),
    Book(usize),
    Tile(usize),
}

pub(super) struct Room {
    camera: Camera,
    eyes: Eyes,
    pub map: MemMap,
    flat: bool,
    of: u32,
    time: f32,
    frame: Option<Instant>,
    /// Brightness of the desk lamps, and of the books in use.
    lamps: Vec<f32>,
    books: Vec<f32>,
    desks: Vec<u64>,
    shelf: Vec<(i32, String)>,
}

const HOME: Eye = Eye { target: [0.15, 1.05, -1.3], yaw: -0.30, pitch: 0.30, dist: 11.6 };

impl Default for Room {
    fn default() -> Room {
        let from = Eye { target: [0.0, 1.0, -2.0], yaw: 0.35, pitch: 0.12, dist: 5.0 };
        Room { camera: Camera::new(from, HOME, 3.0, 24.0, 5.0), eyes: Eyes::default(), map: MemMap::default(), flat: false, of: 0, time: 0.0, frame: None, lamps: Vec::new(), books: Vec::new(), desks: Vec::new(), shelf: Vec::new() }
    }
}

/// Who has which place. Everyone keeps theirs; a new one takes a free place,
/// and when all are taken, one that does something takes it from an idle one.
fn seat<K: PartialEq + Clone>(seats: &mut Vec<K>, all: &[(K, bool)], room: usize) {
    seats.retain(|s| all.iter().any(|(k, _)| k == s));
    for (k, busy) in all {
        if seats.contains(k) {
            continue;
        }
        if seats.len() < room {
            seats.push(k.clone());
        } else if *busy {
            if let Some(i) = seats.iter().rposition(|s| all.iter().any(|(o, b)| o == s && !b)) {
                seats[i] = k.clone();
            }
        }
    }
}

fn desk(i: usize) -> [f32; 2] {
    [(i % ROW) as f32 * 1.02 - 3.57, (i / ROW) as f32 * 0.98 - 2.5]
}

fn book(i: usize) -> V3 {
    // Three shelves on the right.
    [4.72, 0.42 + (i % 3) as f32 * 0.62, (i / 3) as f32 * 0.44 - 2.9]
}

/// Tiles of the wall: columns, side of one.
fn wall(n: usize) -> (usize, f32) {
    let (w, h) = (8.6f32, 2.9f32);
    let mut s = 0.30;
    while s > 0.04 && (n as f32 / (w / s).floor()).ceil() * s > h {
        s -= 0.005;
    }
    ((w / s).floor() as usize, s)
}

fn tile(i: usize, n: usize) -> V3 {
    let (cols, s) = wall(n);
    [-4.3 + (i % cols) as f32 * s + s / 2.0, 3.35 - ((i / cols) as f32 + 1.0) * s, -3.94]
}

fn light() -> Look {
    Look {
        sun: unit([0.42, 0.80, 0.52]),
        sun_strength: 0.85,
        sun_color: [1.05, 0.86, 0.66],
        ambient: [0.22, 0.26, 0.36],
        bounce: [0.12, 0.10, 0.09],
        zenith: [0.012, 0.016, 0.030],
        horizon: [0.030, 0.040, 0.070],
        fog: 0.004,
        clouds: 0.0,
        lamps: 1.0,
    }
}

impl Room {
    fn scene(&self, seen: &Seen, cells: &[(Block, f32)], hot: Option<Spot>, color: V3) -> Scene {
        let mut s = Scene::new(light(), self.camera);
        s.time = self.time;
        s.indoor = true;
        s.focus = ([0.0, 0.5, 0.0], 7.5);
        s.add(Shape::Box, Thing::new(Kind::Floor, [0.0, -0.1, 0.2], [60.0, 0.1, 60.0], rgb(120, 86, 58)));
        // Two walls, the left and front side are open to us.
        let paint = rgb(70, 78, 98);
        s.add(Shape::Box, Thing::new(Kind::Plain, [0.0, 0.0, -4.12], [10.2, 4.3, 0.2], paint));
        s.add(Shape::Box, Thing::new(Kind::Plain, [5.08, 0.0, 0.1], [0.2, 4.3, 8.2], paint.map(|c| c * 0.9)));
        for (at, size) in [([0.0, 0.0, -4.0], [10.0, 0.12, 0.05]), ([4.96, 0.0, 0.1], [0.05, 0.12, 8.2])] {
            s.add(Shape::Box, Thing::new(Kind::Plain, at, size, [0.5, 0.48, 0.44]));
        }
        // Lamps under the ceiling light the wall.
        for k in 0..5 {
            let x = k as f32 * 2.0 - 4.0;
            s.add(Shape::Cone, Thing::new(Kind::Metal, [x, 3.75, -3.55], [0.34, 0.2, 0.34], [0.25; 3]));
            s.add(Shape::Bush, Thing::new(Kind::Glow, [x, 3.70, -3.55], [0.16, 0.08, 0.16], [1.0, 0.8, 0.5]).glow(3.0));
        }
        let rows = seen.threads.len().clamp(1, DESKS).div_ceil(ROW) as f32;
        s.add(Shape::Box, Thing::new(Kind::Plain, [0.0, 0.0, -3.1 + rows * 0.5], [8.6, 0.012, rows * 0.98 + 0.4], color.map(|c| c * 0.30 + 0.03)));
        // The memory.
        let n = cells.len();
        let side = wall(n).1;
        for (i, (kind, glow)) in cells.iter().enumerate() {
            let at = tile(i, n);
            let ink = match kind {
                Block::Quiet => [0.09, 0.105, 0.14],
                Block::Written => [0.05, 0.22, 0.62],
                Block::Away => [0.16, 0.07, 0.26],
            };
            let mix: V3 = std::array::from_fn(|k| ink[k] + ([1.0, 0.45, 0.06][k] - ink[k]) * glow);
            let out = if *kind == Block::Away { 0.02 } else { 0.06 } + glow * 0.10;
            let g = glow * 1.4 + if hot == Some(Spot::Tile(i)) { 1.5 } else { 0.0 };
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0], at[1], at[2] + out / 2.0], [side * 0.86, side * 0.86, out], mix).glow(g));
        }
        // The threads.
        let wood = rgb(156, 116, 78);
        for (i, t) in seen.threads.iter().take(DESKS).enumerate() {
            let [x, z] = desk(i);
            let on = self.lamps.get(i).copied().unwrap_or(0.0);
            let g = if hot == Some(Spot::Desk(i)) { 0.35 } else { 0.0 };
            s.add(Shape::Box, Thing::new(Kind::Plain, [x, 0.36, z], [0.70, 0.035, 0.36], wood).glow(g));
            for (dx, dz) in [(-0.32, -0.15), (0.32, -0.15), (-0.32, 0.15), (0.32, 0.15)] {
                s.add(Shape::Box, Thing::new(Kind::Plain, [x + dx, 0.0, z + dz], [0.03, 0.36, 0.03], wood.map(|c| c * 0.6)));
            }
            // A screen that is on while the thread works.
            s.add(Shape::Box, Thing::new(Kind::Plain, [x + 0.10, 0.395, z + 0.02], [0.26, 0.012, 0.18], [0.12; 3]));
            s.add(Shape::Box, Thing::new(Kind::Plain, [x + 0.10, 0.40, z + 0.11], [0.26, 0.17, 0.012], [0.10; 3]));
            s.add(Shape::Box, Thing::new(Kind::Glow, [x + 0.10, 0.41, z + 0.102], [0.235, 0.145, 0.006], [0.35, 0.65, 1.0]).glow(0.02 + 1.1 * on));
            // A lamp.
            s.add(Shape::Pole, Thing::new(Kind::Metal, [x - 0.26, 0.395, z + 0.10], [0.018, 0.26, 0.018], [0.4; 3]));
            s.add(Shape::Cone, Thing::new(Kind::Plain, [x - 0.22, 0.62, z + 0.05], [0.15, 0.09, 0.15], rgb(190, 60, 44)));
            s.add(Shape::Bush, Thing::new(Kind::Glow, [x - 0.22, 0.60, z + 0.05], [0.06, 0.05, 0.06], [1.0, 0.75, 0.4]).glow(0.04 + 5.0 * on));
            if on > 0.02 {
                s.add(Shape::Box, Thing::new(Kind::Spot, [x - 0.05, 0.402, z], [0.9, 0.002, 0.6], [1.0, 0.72, 0.4]).glow(1.3 * on));
                s.add(Shape::Box, Thing::new(Kind::Spot, [x, 0.02, z - 0.1], [1.5, 0.002, 1.4], [1.0, 0.68, 0.36]).glow(0.55 * on));
            }
            // The worker: head up and hands moving, or asleep on the desk.
            let shirt = hue(dice((t.id & 0xFFFF_FFFF) as u32, 5));
            let (low, sway) = (0.10 * (1.0 - on), (self.time * (9.0 + 5.0 * t.cpu.min(1.0)) + i as f32).sin() * on);
            let zz = z - 0.32 + low * 0.9;
            s.add(Shape::Box, Thing::new(Kind::Plain, [x + 0.06, 0.0, z - 0.34], [0.20, 0.20, 0.20], [0.10; 3]));
            s.add(Shape::Bush, Thing::new(Kind::Plain, [x + 0.06, 0.18, zz], [0.24, 0.34 - low, 0.20], shirt).glow(0.05 + g));
            s.add(Shape::Ball, Thing::new(Kind::Plain, [x + 0.06, 0.48 - low * 1.1, zz + 0.02 + low * 0.7], [0.17, 0.18, 0.17], rgb(230, 178, 138)));
            s.add(Shape::Bush, Thing::new(Kind::Plain, [x + 0.06, 0.555 - low * 1.1, zz - 0.01 + low * 0.7], [0.18, 0.12, 0.18], [0.06 + 0.2 * dice(t.id as u32, 6), 0.05, 0.03]));
            for (dx, k) in [(-0.10, 1.0), (0.10, -1.0f32)] {
                s.add(Shape::Bush, Thing::new(Kind::Plain, [x + 0.06 + dx, 0.36 + 0.025 * (sway * k).max(0.0), z - 0.14], [0.065, 0.06, 0.22], shirt));
            }
        }
        // The open files.
        for k in 0..4 {
            s.add(Shape::Box, Thing::new(Kind::Plain, [4.75, 0.38 + 0.62 * k as f32, -0.45], [0.34, 0.035, 5.7], wood.map(|c| c * 0.7)));
        }
        for z in [-3.3, -0.45, 2.4] {
            s.add(Shape::Box, Thing::new(Kind::Plain, [4.75, 0.0, z], [0.34, 2.27, 0.04], wood.map(|c| c * 0.6)));
        }
        for (i, f) in seen.files.iter().take(BOOKS).enumerate() {
            let at = book(i);
            let on = self.books.get(i).copied().unwrap_or(0.0);
            let ink = hue(dice(f.path.len() as u32 * 31 + f.fd as u32, 8));
            let g = if hot == Some(Spot::Book(i)) { 0.8 } else { 0.0 };
            // Thicker for bigger files.
            let thick = (0.05 + 0.03 * (f.size as f32 / 4096.0).max(1.0).log10()).min(0.24);
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0] - 0.10 * on, at[1], at[2]], [0.26, 0.42, thick], ink.map(|c| c * 0.8)).glow(g + on * 0.6));
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0] - 0.10 * on - 0.132, at[1] + 0.27, at[2]], [0.004, 0.08, thick * 0.7], [0.8, 0.76, 0.66]));
            if on > 0.02 {
                // Pages fly to the desks, or back from them.
                let write = f.doing == Doing::Writing;
                let ink = if write { [1.0, 0.5, 0.1] } else { [0.35, 0.75, 1.0] };
                for k in 0..7 {
                    let t = (self.time * 0.6 + k as f32 / 7.0).fract();
                    let t = if write { 1.0 - t } else { t };
                    let to = [2.6, 0.6, at[2] * 0.4];
                    let q: V3 = std::array::from_fn(|j| at[j] + (to[j] - at[j]) * t + if j == 1 { 0.3 + 1.6 * t * (1.0 - t) } else { 0.0 });
                    s.add(Shape::Box, Thing::new(Kind::Glow, q, [0.13, 0.17, 0.008], ink).turn(1.2 + t * 4.0).glow(1.2 * on));
                }
            }
        }
        s
    }

    fn pick(&self, rect: Rect, m: Pos2, seen: &Seen, cells: usize) -> Option<Spot> {
        let ray = self.camera.ray(rect, m);
        let desks = (0..seen.threads.len().min(DESKS)).map(|i| {
            let [x, z] = desk(i);
            (Spot::Desk(i), hit(ray, [x, 0.0, z - 0.12], [0.72, 0.68, 0.66]))
        });
        let books = (0..seen.files.len().min(BOOKS)).map(|i| {
            let at = book(i);
            (Spot::Book(i), hit(ray, at, [0.3, 0.45, 0.3]))
        });
        let side = wall(cells).1;
        let tiles = (0..cells).map(|i| (Spot::Tile(i), hit(ray, tile(i, cells), [side, side, 0.1])));
        desks.chain(books).chain(tiles).filter_map(|(s, d)| Some((s, d?))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0)
    }

    pub fn show(&mut self, ui: &mut Ui, pid: u32, name: &str, proc: Option<&Proc>, by: &str, live: bool, kid: bool) {
        if self.of != pid {
            *self = Room { of: pid, flat: self.flat, ..Room::default() };
        }
        let ctx = ui.ctx().clone();
        if self.flat {
            if ui.button("← Back to the workshop").clicked() {
                self.flat = false;
            }
            self.map.show(ui, pid, proc, live);
            return;
        }
        let Some(proc) = proc else {
            muted(ui, "This process has quit.");
            return;
        };
        self.map.look(pid, live);
        let seen = if live { self.eyes.keep(pid, &ctx) } else { self.eyes.last(pid) };
        let cells = self.map.cells(pid);
        if seen.taken.is_some() && seen.threads.is_empty() {
            ui.label(RichText::new("The door is locked: macOS lets you look only into your own programs. This one belongs to the system or another user.").color(YELLOW));
            if let Some(j) = job(&proc.name, name) {
                ui.label(j);
            }
            return;
        }
        let (threads, files) = (seen.threads.len(), seen.files.len());
        let awake = seen.threads.iter().filter(|t| t.cpu > 0.0005).count();
        let (reads, writes) = seen.files.iter().fold((0, 0), |s, f| (s.0 + (f.doing == Doing::Reading) as usize, s.1 + (f.doing == Doing::Writing) as usize));
        seat(&mut self.desks, &seen.threads.iter().map(|t| (t.id, t.cpu > 0.0005)).collect::<Vec<_>>(), DESKS);
        seat(&mut self.shelf, &seen.files.iter().map(|f| ((f.fd, f.path.clone()), f.doing != Doing::Open)).collect::<Vec<_>>(), BOOKS);
        let seen = Seen {
            threads: self.desks.iter().filter_map(|d| seen.threads.iter().find(|t| t.id == *d)).cloned().collect(),
            files: self.shelf.iter().filter_map(|b| seen.files.iter().find(|f| f.fd == b.0 && f.path == b.1)).cloned().collect(),
            ..seen
        };
        let now = Instant::now();
        let dt = self.frame.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        self.frame = Some(now);
        self.lamps.resize(seen.threads.len(), 0.0);
        self.books.resize(seen.files.len(), 0.0);
        let mut busy = false;
        let ease = |x: &mut f32, on: bool| {
            let to = if on { 1.0 } else { 0.0 };
            *x += (to - *x) * (1.0 - (-dt * if on { 9.0 } else { 2.5 }).exp());
            if (*x - to).abs() < 0.01 {
                *x = to;
            }
            *x > 0.0
        };
        for (x, t) in self.lamps.iter_mut().zip(&seen.threads) {
            busy |= ease(x, t.cpu > 0.0005);
        }
        for (x, f) in self.books.iter_mut().zip(&seen.files) {
            busy |= ease(x, f.doing != Doing::Open);
        }
        busy |= cells.iter().any(|c| c.1 > 0.0);
        if live && !stage::still() {
            self.time += dt;
        }
        if self.camera.glide(dt) || (busy && live) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        let room = Vec2::new(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(320.0));
        let (rect, resp) = ui.allocate_exact_size(room, egui::Sense::click_and_drag());
        let p = ui.painter_at(rect);
        self.camera.steer(ui, &resp);
        if resp.dragged() || resp.double_clicked() || resp.hovered() && ui.input(|i| i.smooth_scroll_delta().y != 0.0 || i.zoom_delta() != 1.0) {
            ctx.request_repaint();
        }
        if resp.double_clicked() {
            self.camera.goal = HOME;
        }
        let hot = resp.hover_pos().filter(|_| !resp.dragged()).and_then(|m| self.pick(rect, m, &seen, cells.len()));
        stage::show(&p, rect, self.scene(&seen, &cells, hot, hue(town::seed(&proc.app))));

        // Labels: files in use, and the busiest threads.
        let mut used = Vec::new();
        let see = |at: V3| self.camera.project(rect, at).map(|q| q.0);
        let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
        for (i, f) in seen.files.iter().enumerate().take(BOOKS).filter(|(_, f)| f.doing != Doing::Open) {
            let at = book(i);
            if let Some(q) = see([at[0], at[1] + 0.5, at[2]]) {
                let (word, ink) = if f.doing == Doing::Writing { ("being written", Color32::from_rgb(255, 180, 110)) } else { ("being read", Color32::from_rgb(140, 215, 255)) };
                city::tag(&p, q, &format!("{} {word}", city::cut(&base(&f.path))), 12.0, ink, &mut used);
            }
        }
        let mut top: Vec<usize> = (0..seen.threads.len().min(DESKS)).filter(|i| seen.threads[*i].cpu > 0.005).collect();
        top.sort_by(|a, b| seen.threads[*b].cpu.total_cmp(&seen.threads[*a].cpu));
        for i in top.into_iter().take(6) {
            let (t, [x, z]) = (&seen.threads[i], desk(i));
            if let Some(q) = see([x, 0.85, z]) {
                let n = if t.name.is_empty() { "a thread".to_string() } else { city::cut(&t.name) };
                city::tag(&p, q, &format!("{n}  {:.0}%", t.cpu * 100.0), 11.5, Color32::from_rgb(255, 225, 170), &mut used);
            }
        }
        for (at, text) in [([0.0, 3.40, -3.9], "memory"), ([4.75, 2.55, -0.45], "open files"), ([-4.3, 0.2, desk(seen.threads.len().clamp(1, DESKS) - 1)[1] + 0.4], "threads: the workers")] {
            if let Some(q) = see(at) {
                city::tag(&p, q, text, 12.0, MUTED, &mut used);
            }
        }

        // The card, in plain words.
        let unit = self.map.unit(pid);
        let mut lines = vec![(format!("{} ({pid})", proc.name), 16.0, LIT)];
        if let Some(j) = job(&proc.name, name) {
            lines.push((j.into(), 13.0, TEXT));
        }
        lines.push((format!("Started by {by} {} ago", dur(proc.runtime)), 12.5, TEXT));
        lines.push((format!("{awake} of {threads} threads work right now, {:.0}% of a core{}", proc.cpu, crate::monitor::watts(proc.power).map_or(String::new(), |w| format!(", {w} of heat"))), 12.5, TEXT));
        lines.push((format!("{} of memory, one tile = {}", size(proc.mem), size(unit)), 12.5, TEXT));
        let move_ = match (reads, writes) {
            (0, 0) => "none moving".to_string(),
            (r, 0) => format!("{r} being read"),
            (0, w) => format!("{w} being written"),
            (r, w) => format!("{r} being read, {w} written"),
        };
        lines.push((format!("{files} open files, {move_} · {} lines to others", seen.lines), 12.5, TEXT));
        let out: Vec<String> = [(threads, DESKS, "threads"), (files, BOOKS, "files")].iter().filter(|(n, room, _)| n > room).map(|(n, room, w)| format!("{} idle {w}", n - room)).collect();
        if !out.is_empty() {
            lines.push((format!("Not drawn: {}", out.join(", ")), 12.0, MUTED));
        }
        if kid {
            lines.truncate(if job(&proc.name, name).is_some() { 2 } else { 1 });
            lines.push((format!("{awake} of {threads} workers are busy"), 15.0, TEXT));
        }
        let gals: Vec<_> = lines.into_iter().map(|(t, s, c)| (p.layout(t, FontId::proportional(s), c, 330.0), c)).collect();
        let (w, h) = gals.iter().fold((0.0f32, 0.0), |s, (g, _)| (s.0.max(g.size().x), s.1 + g.size().y + 4.0));
        let card = Rect::from_min_size(rect.min + Vec2::new(12.0, 12.0), Vec2::new(w + 24.0, h + 14.0));
        p.rect_filled(card, CornerRadius::same(10), Color32::from_rgba_unmultiplied(12, 14, 24, 190));
        let mut y = card.top() + 9.0;
        for (g, c) in gals {
            let step = g.size().y + 4.0;
            p.galley(pos2(card.left() + 12.0, y), g, c);
            y += step;
        }
        let keys = "blue tile = written by the app · grey = untouched code and files · purple = packed away · orange = just changed";
        if kid {
            city::tag(&p, rect.center_bottom() - Vec2::new(0.0, 12.0), "Lamp on = busy    Head down = asleep    Orange = just changed", 16.0, TEXT, &mut Vec::new());
        } else {
            city::tag(&p, rect.center_bottom() - Vec2::new(0.0, 8.0), keys, 11.5, TEXT, &mut Vec::new());
        }
        let flat = ui.put(Rect::from_min_size(rect.right_top() + Vec2::new(-150.0, 12.0), Vec2::new(138.0, 26.0)), egui::Button::new("Flat memory map"));
        if flat.clicked() {
            self.flat = true;
        }

        let tip = match hot {
            Some(Spot::Desk(i)) => {
                let t = &seen.threads[i];
                let n = if t.name.is_empty() { "A thread without a name".to_string() } else { format!("Thread \"{}\"", t.name) };
                Some(format!("{n}\n{}", if t.cpu > 0.0005 { format!("Works: {:.1}% of a core", t.cpu * 100.0) } else { "Asleep, waits for something to do".into() }))
            }
            Some(Spot::Book(i)) => {
                let f = &seen.files[i];
                let what = match f.doing {
                    Doing::Open => "Open, nobody reads it right now".to_string(),
                    Doing::Reading => format!("Being read, at {} of {}", size(f.at), size(f.size)),
                    Doing::Writing => "Being written".into(),
                };
                Some(format!("{}\n{}\n{what}", sys::short(std::path::Path::new(&f.path)), size(f.size)))
            }
            Some(Spot::Tile(i)) => cells.get(i).map(|c| {
                format!("{} of memory, {}", size(unit), match c.0 { Block::Quiet => "mostly untouched: code and files", Block::Written => "mostly written by the app", Block::Away => "mostly packed away or on disk" })
            }),
            None => None,
        };
        if let Some(t) = tip {
            resp.on_hover_text_at_pointer(t);
        }
    }
}

const LIT: Color32 = Color32::from_rgb(255, 210, 120);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::{OpenFile, Thread};

    fn seen() -> Seen {
        let mut s = Seen::default();
        for i in 0..30u64 {
            s.threads.push(Thread::new(i * 77 + 3, if i % 3 == 0 { "worker" } else { "" }, if i % 4 == 1 { 0.3 } else { 0.0 }));
        }
        for i in 0..22 {
            s.files.push(OpenFile::new(i, &format!("/tmp/file{i}"), 1 << (10 + i), [Doing::Open, Doing::Reading, Doing::Open, Doing::Open, Doing::Writing][i as usize % 5]));
        }
        s
    }

    #[test]
    fn nothing_stands_in_something_else() {
        for i in 0..DESKS {
            for j in 0..i {
                let (a, b) = (desk(i), desk(j));
                assert!((a[0] - b[0]).abs() > 0.8 || (a[1] - b[1]).abs() > 0.8);
            }
        }
        for n in [1, 90, 1800, 2400] {
            let (cols, s) = wall(n);
            let last = tile(n - 1, n);
            assert!(last[1] > 0.1 && cols as f32 * s <= 8.61, "{n}: {last:?}");
        }
    }

    #[test]
    fn places_are_kept_and_the_busy_ones_are_seen() {
        let mut s = Vec::new();
        seat(&mut s, &[(1, false), (2, false), (3, true)], 3);
        assert_eq!(s, [1, 2, 3]);
        seat(&mut s, &[(1, false), (2, false), (3, true), (4, false), (5, true)], 3);
        assert_eq!(s, [1, 5, 3], "5 takes the place of an idle one, 4 waits");
        seat(&mut s, &[(5, false), (3, false), (4, false)], 3);
        assert_eq!(s, [5, 3, 4]);
    }

    #[test]
    fn everyone_knows_their_job() {
        assert!(job("WindowServer", "Main").unwrap().contains("windows"));
        assert!(job("Google Chrome Helper", "GPU").unwrap().contains("graphics"));
        assert_eq!(job("something", "else"), None);
    }

    #[test]
    fn pictures_of_the_workshop() {
        let mut r = Room::default();
        r.camera.now = HOME;
        let seen = seen();
        r.lamps = seen.threads.iter().map(|t| (t.cpu > 0.0) as u8 as f32).collect();
        r.books = seen.files.iter().map(|f| (f.doing != Doing::Open) as u8 as f32).collect();
        r.time = 3.3;
        let cells: Vec<(Block, f32)> = (0..900).map(|i| ([Block::Quiet, Block::Written, Block::Away][(dice(i / 13, 4) * 2.99) as usize], if dice(i, 9) < 0.03 { 0.9 } else { 0.0 })).collect();
        let rect = stage::screen(1400.0, 860.0);
        let [x, z] = desk(9);
        let q = r.camera.project(rect, [x + 0.06, 0.45, z - 0.2]).unwrap().0;
        assert!(r.pick(rect, q, &seen, cells.len()) == Some(Spot::Desk(9)));
        let s = r.scene(&seen, &cells, Some(Spot::Desk(9)), rgb(60, 120, 220));
        let Some((px, ms)) = stage::tests::picture(&s, 1400, 860) else { return };
        eprintln!("workshop: {} things, {ms:.1} ms a picture", s.count());
        stage::tests::save("inside", &px, 1400, 860);
        assert!(px.chunks(4).filter(|p| p[2] > 150).count() > 1000);
    }
}
