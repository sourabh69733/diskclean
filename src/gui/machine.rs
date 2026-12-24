//! The machine under the town: the parts of the chip in 3D, with the traffic
//! between them. Every moving thing stands for a number the chip counted
//! (see chip.rs); only the places are made up.

use super::*;
use super::stage::{hit, rgb, unit as toward, Camera, Eye, Kind, Look, Scene, Shape, Thing, V3};
use crate::chip::{Core, Feed, Machine, Traffic, Who, EVERYONE};
use egui::{pos2, FontId, Pos2, Rect};
use std::f32::consts::FRAC_PI_2;

const SUN: Color32 = Color32::from_rgb(255, 226, 125);
const TRUCK: Color32 = Color32::from_rgb(255, 165, 60);
const PICTURE: Color32 = Color32::from_rgb(120, 170, 255);
const FAST: V3 = [0.10, 0.42, 1.0];
const CALM: V3 = [0.08, 0.95, 0.55];
const PAINT: V3 = [0.72, 0.22, 1.0];
/// Seconds a cart needs for its road, whatever it carries.
const TRIP: f32 = 1.6;
/// One picture on the way to the screen stands for this many.
const PICTURES: f32 = 30.0;
/// A core below this is drawn asleep.
const ASLEEP: f32 = 0.02;

/// Where things drive. Reading goes to the part, writing back to the desk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Road {
    FastRead,
    FastWrite,
    CalmRead,
    CalmWrite,
    PaintRead,
    PaintWrite,
    Load,
    Save,
    Show,
}

const ROADS: [Road; 9] = [Road::FastRead, Road::FastWrite, Road::CalmRead, Road::CalmWrite, Road::PaintRead, Road::PaintWrite, Road::Load, Road::Save, Road::Show];

struct Cart {
    road: usize,
    /// 0 to 1 along the road.
    at: f32,
}

/// Smallest round number (1, 2 or 5 with zeros) from `least` up, so that at
/// most `many` carts a second are needed.
fn unit(total: f64, least: f64, many: f64) -> f64 {
    let start = least.log10().floor() as i32;
    (start..18)
        .flat_map(|e| [1.0, 2.0, 5.0].map(|d| d * 10f64.powi(e)))
        .find(|u| *u >= least * 0.999 && total / u <= many)
        .unwrap_or(1e18)
}

pub(super) struct View {
    feed: Feed,
    carts: Vec<Cart>,
    /// Part of the next cart that is already loaded, for each road.
    due: [f32; 9],
    /// What one memory cart (GB) and one truck (bytes) carry.
    cart: f64,
    truck: f64,
    /// Load of each core on screen, following the real one.
    shown: Vec<f32>,
    time: f32,
    camera: Camera,
    gpu: f32,
    /// Last numbers, and when they came: devices knock then.
    seen: Option<(Machine, Instant)>,
    frame: Option<Instant>,
    pockets: Option<[Option<u64>; 2]>,
}

const HOME: Eye = Eye { target: [0.75, 0.1, 1.9], yaw: 0.16, pitch: 0.70, dist: 21.0 };

impl Default for View {
    fn default() -> View {
        let from = Eye { target: [0.0, 0.0, 0.0], yaw: -0.9, pitch: 1.2, dist: 6.0 };
        View { feed: Feed::default(), carts: Vec::new(), due: [0.0; 9], cart: 0.0, truck: 0.0, shown: Vec::new(), time: 0.0, camera: Camera::new(from, HOME, 4.0, 34.0, 7.0), gpu: 0.0, seen: None, frame: None, pockets: None }
    }
}

/// Middle of the parts. x to the right, z to the front.
const TEAMS: [([f32; 2], f32); 2] = [([-2.35, -0.55], 0.92), ([-0.10, -0.55], 0.70)];
const PAINTER: [f32; 2] = [2.20, -0.05];
const DESK: [f32; 2] = [0.0, 4.15];
const STORE: [f32; 2] = [0.0, 6.55];
const SCREEN: [f32; 2] = [7.05, -0.6];

fn door(i: usize) -> [f32; 2] {
    [-6.3, -2.2 + 1.35 * i as f32]
}

/// Where core `k` of a team stands.
fn bench(team: usize, k: usize, of: usize) -> [f32; 2] {
    let (at, step) = TEAMS[team];
    let cols = if of > 6 { 3 } else { 2 };
    let rows = of.div_ceil(cols).max(1);
    let step = step * if rows > 2 { 2.0 / rows as f32 } else { 1.0 };
    [at[0] + ((k % cols) as f32 - (cols as f32 - 1.0) / 2.0) * step.min(TEAMS[team].1 * 2.0 / cols as f32), at[1] + ((k / cols) as f32 - (rows as f32 - 1.0) / 2.0) * step]
}

/// Start and end of a road's lane.
fn lane(road: Road) -> ([f32; 2], [f32; 2]) {
    let up = |x: f32, read: bool| if read { ([x - 0.17, 3.55], [x - 0.17, 1.95]) } else { ([x + 0.17, 1.95], [x + 0.17, 3.55]) };
    match road {
        Road::FastRead | Road::FastWrite => up(TEAMS[0].0[0], road == Road::FastRead),
        Road::CalmRead | Road::CalmWrite => up(TEAMS[1].0[0], road == Road::CalmRead),
        Road::PaintRead | Road::PaintWrite => up(PAINTER[0], road == Road::PaintRead),
        Road::Load => ([-0.17, 5.75], [-0.17, 4.75]),
        Road::Save => ([0.17, 4.75], [0.17, 5.75]),
        Road::Show => ([3.75, -0.6], [5.2, -0.6]),
    }
}

fn light() -> Look {
    Look {
        sun: toward([-0.50, 0.80, 0.30]),
        sun_strength: 0.9,
        sun_color: [0.80, 0.88, 1.05],
        ambient: [0.13, 0.17, 0.25],
        bounce: [0.05, 0.07, 0.08],
        zenith: [0.05, 0.08, 0.14],
        horizon: [0.03, 0.05, 0.09],
        fog: 0.012,
        clouds: 0.0,
        lamps: 1.0,
    }
}

impl View {
    /// The picture. `full`: used part of the memory, `gb`: its size, `beat`:
    /// seconds since the last numbers came.
    fn scene(&self, full: f32, gb: usize, beat: f32) -> Scene {
        let mut s = Scene::new(light(), self.camera);
        s.time = self.time;
        s.indoor = true;
        s.focus = ([0.3, 0.0, 1.5], 9.5);
        let mut put = |shape, t| s.add(shape, t);
        let flat = |at: [f32; 2], y: f32| [at[0], y, at[1]];
        put(Shape::Box, Thing::new(Kind::Floor, [0.0, -0.32, 0.0], [90.0, 0.1, 90.0], [0.05, 0.05, 0.06]));
        put(Shape::Box, Thing::new(Kind::Board, [0.4, -0.12, 1.7], [18.4, 0.12, 12.6], [0.1; 3]));
        for (x, z) in [(-8.5, -4.3), (9.3, -4.3), (-8.5, 7.7), (9.3, 7.7)] {
            put(Shape::Pole, Thing::new(Kind::Metal, [x, 0.0, z], [0.42, 0.05, 0.42], rgb(212, 170, 90)));
            put(Shape::Pole, Thing::new(Kind::Plain, [x, 0.05, z], [0.2, 0.004, 0.2], [0.01; 3]));
        }
        // Small parts that sit on every board.
        for k in 0..70u32 {
            let (a, b) = (town::dice(k, 1), town::dice(k, 2));
            let (x, z) = (a * 17.0 - 8.1, b * 11.4 - 4.0);
            let near = |c: [f32; 2], w: f32, d: f32| (x - c[0]).abs() < w && (z - c[1]).abs() < d;
            if near([0.0, 0.0], 4.2, 2.6) || near(DESK, 5.0, 2.7) || near(STORE, 2.7, 1.5) || near(SCREEN, 2.6, 1.6) || near([-5.7, 0.5], 2.3, 4.0) || near([4.4, -0.6], 1.2, 0.5) {
                continue;
            }
            let t = if town::dice(k, 3) < 0.5 { FRAC_PI_2 } else { 0.0 };
            if town::dice(k, 4) < 0.3 {
                put(Shape::Pole, Thing::new(Kind::Metal, [x, 0.0, z], [0.26, 0.34, 0.26], [0.45, 0.47, 0.52]));
            } else {
                put(Shape::Box, Thing::new(Kind::Plain, [x, 0.0, z], [0.26, 0.09, 0.14], rgb(96, 72, 52)).turn(t));
                put(Shape::Box, Thing::new(Kind::Metal, [x, 0.0, z], [0.32, 0.075, 0.13], [0.6; 3]).turn(t));
            }
        }
        // The chip: a frame, a dark plate, and gold at its feet.
        put(Shape::Box, Thing::new(Kind::Metal, [0.0, 0.0, 0.0], [7.7, 0.10, 4.5], [0.34, 0.36, 0.40]));
        put(Shape::Box, Thing::new(Kind::Plain, [0.0, 0.10, 0.0], [7.3, 0.03, 4.1], [0.012, 0.014, 0.02]));
        for i in 0..36 {
            let x = i as f32 * 0.205 - 3.59;
            for z in [-2.33, 2.33] {
                put(Shape::Box, Thing::new(Kind::Metal, [x, 0.0, z], [0.09, 0.03, 0.18], rgb(230, 180, 90)));
            }
        }
        let cores = self.seen.as_ref().map_or(&[][..], |(m, _)| &m.cores);
        for (t, ink) in [(0, FAST), (1, CALM)] {
            let team: Vec<usize> = (0..cores.len()).filter(|i| cores[*i].fast == (t == 0)).collect();
            let side = TEAMS[t].1 * 0.88 * if team.len() > 4 { 0.66 } else { 1.0 };
            for (k, i) in team.iter().enumerate() {
                let busy = self.shown.get(*i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                let at = bench(t, k, team.len());
                put(Shape::Box, Thing::new(Kind::Chip, flat(at, 0.13), [side, 0.16, side], ink).a([busy, 6.0, 0.0, *i as f32 * 0.13]));
                if busy >= ASLEEP {
                    // Light over a core: as high as it is busy.
                    let h = 0.25 + 2.1 * busy;
                    put(Shape::Funnel, Thing::new(Kind::Beam, flat(at, 0.3), [side * 1.5, h, side * 1.5], ink).glow(0.35 + 0.9 * busy));
                }
            }
            // Their pocket.
            let near = team.iter().map(|i| self.shown.get(*i).copied().unwrap_or(0.0)).sum::<f32>() / team.len().max(1) as f32;
            put(Shape::Box, Thing::new(Kind::Chip, [TEAMS[t].0[0], 0.13, 1.35], [TEAMS[t].1 * 2.0 - 0.1, 0.10, 0.62], ink.map(|c| c * 0.6 + 0.12)).a([near, 4.0, 0.0, 0.7]));
        }
        put(Shape::Box, Thing::new(Kind::Chip, flat(PAINTER, 0.13), [2.3, 0.16, 3.4], PAINT).a([self.gpu.clamp(0.0, 1.0), 14.0, 0.0, 0.37]));
        if self.gpu >= ASLEEP {
            put(Shape::Funnel, Thing::new(Kind::Beam, flat(PAINTER, 0.3), [3.2, 0.4 + 2.0 * self.gpu, 4.2], PAINT).glow(0.25 + 0.6 * self.gpu));
        }

        // Roads: copper with light in it.
        let rates = self.seen.as_ref().map_or([0.0; 9], |(m, _)| self.rates(m));
        for (road, rate) in ROADS.iter().zip(rates) {
            let (a, b) = lane(*road);
            let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
            let len = (a[0] - b[0]).hypot(a[1] - b[1]) + 0.1;
            let turn = (b[0] - a[0]).atan2(b[1] - a[1]);
            put(Shape::Box, Thing::new(Kind::Metal, flat(mid, 0.0), [0.26, 0.012, len], rgb(190, 120, 60)).turn(turn));
            if rate > 0.0 {
                let ink = match road {
                    Road::Load | Road::Save => [1.0, 0.5, 0.12],
                    Road::Show => [0.35, 0.55, 1.0],
                    _ => [1.0, 0.8, 0.3],
                };
                put(Shape::Box, Thing::new(Kind::Ribbon, flat(mid, 0.02), [0.34, 0.002, len], ink).turn(turn).glow(0.25 + 0.75 * (rate / 6.0).min(1.0)).a([9.0, 4.0, 0.0, 0.0]));
            }
        }
        for c in &self.carts {
            let road = ROADS[c.road];
            let (a, b) = lane(road);
            let at = [a[0] + (b[0] - a[0]) * c.at, a[1] + (b[1] - a[1]) * c.at];
            let turn = (b[0] - a[0]).atan2(b[1] - a[1]);
            let (size, ink) = match road {
                Road::Load | Road::Save => ([0.20, 0.17, 0.32], [1.0, 0.45, 0.08]),
                Road::Show => ([0.30, 0.22, 0.03], [0.30, 0.50, 1.0]),
                _ => ([0.15, 0.12, 0.20], [1.0, 0.75, 0.25]),
            };
            put(Shape::Box, Thing::new(Kind::Plain, flat(at, 0.05), size, ink).turn(turn).glow(1.5));
            put(Shape::Box, Thing::new(Kind::Spot, flat(at, 0.03), [0.7, 0.002, 0.7], ink).glow(0.9));
        }

        // The memory: one stick for each GB (at most 32), lit as far as it is used.
        let sticks = gb.clamp(1, 32);
        for i in 0..sticks {
            let step = (8.6 / sticks as f32).min(0.62);
            let x = (i as f32 - (sticks as f32 - 1.0) / 2.0) * step;
            let on = (full * sticks as f32 - i as f32).clamp(0.0, 1.0);
            put(Shape::Box, Thing::new(Kind::Plain, [x, 0.0, DESK[1]], [step * 0.62, 0.07, 1.22], [0.02; 3]));
            put(Shape::Box, Thing::new(Kind::Plain, [x, 0.07, DESK[1]], [step * 0.24, 0.72, 1.12], [0.02, 0.05, 0.09]));
            for k in 0..4 {
                let z = DESK[1] - 0.405 + 0.27 * k as f32;
                put(Shape::Box, Thing::new(Kind::Plain, [x, 0.22, z], [step * 0.44, 0.40, 0.20], [0.03; 3]).glow(0.0));
                if on > 0.0 {
                    put(Shape::Box, Thing::new(Kind::Glow, [x, 0.22 + 0.40 * on, z], [step * 0.45, 0.02, 0.205], [0.2, 0.75, 1.0]).glow(1.8));
                    put(Shape::Box, Thing::new(Kind::Glow, [x, 0.22, z], [step * 0.45, 0.40 * on, 0.205], [0.04, 0.26, 0.55]).glow(0.8));
                }
            }
        }

        // The SSD.
        put(Shape::Box, Thing::new(Kind::Plain, flat(STORE, 0.0), [4.4, 0.08, 1.5], [0.01, 0.06, 0.05]));
        for k in 0..4 {
            put(Shape::Box, Thing::new(Kind::Plain, [STORE[0] - 1.5 + k as f32, 0.08, STORE[1]], [0.84, 0.17, 1.16], [0.025; 3]));
        }
        for i in 0..18 {
            put(Shape::Box, Thing::new(Kind::Metal, [STORE[0] - 2.0 + i as f32 * 0.235, 0.08, STORE[1] - 0.70], [0.11, 0.012, 0.13], rgb(230, 180, 90)));
        }
        let disk = rates[6] + rates[7];
        put(Shape::Bush, Thing::new(Kind::Glow, [STORE[0] + 2.05, 0.08, STORE[1] + 0.6], [0.11; 3], [1.0, 0.5, 0.1]).glow(if disk > 0.0 { 5.0 } else { 0.1 }));

        // The screen.
        let shows = self.seen.as_ref().and_then(|(m, _)| m.frames).unwrap_or(0.0);
        put(Shape::Box, Thing::new(Kind::Metal, [SCREEN[0], 0.0, SCREEN[1]], [1.5, 0.05, 1.0], [0.5; 3]));
        put(Shape::Box, Thing::new(Kind::Metal, [SCREEN[0], 0.05, SCREEN[1] - 0.15], [0.3, 0.6, 0.08], [0.5; 3]));
        put(Shape::Box, Thing::new(Kind::Plain, [SCREEN[0], 0.42, SCREEN[1]], [3.7, 2.36, 0.10], [0.015; 3]));
        put(Shape::Box, Thing::new(Kind::Picture, [SCREEN[0], 0.46, SCREEN[1] + 0.03], [3.62, 2.28, 0.10], [0.02; 3]).a([shows / 60.0, 0.0, 0.0, 0.0]));
        put(Shape::Box, Thing::new(Kind::Spot, [SCREEN[0], 0.01, SCREEN[1] + 1.3], [4.6, 0.002, 2.6], [0.35, 0.5, 1.0]).glow(0.5));

        // The doors: whoever wants something knocks there.
        for i in 0..EVERYONE.len() {
            let at = door(i);
            let n = self.seen.as_ref().and_then(|(m, _)| m.knocks).map_or(0.0, |k| k[i]);
            let on = n >= 0.5;
            let ink = [1.0, 0.66, 0.2];
            put(Shape::Box, Thing::new(Kind::Metal, flat(at, 0.0), [0.95, 0.42, 0.72], [0.40, 0.42, 0.46]));
            put(Shape::Box, Thing::new(Kind::Plain, [at[0] - 0.45, 0.10, at[1]], [0.08, 0.22, 0.48], [0.01; 3]));
            put(Shape::Pole, Thing::new(Kind::Metal, [at[0] + 0.1, 0.42, at[1]], [0.26, 0.05, 0.26], [0.2; 3]));
            put(Shape::Ball, Thing::new(Kind::Glow, [at[0] + 0.1, 0.46, at[1]], [0.22; 3], ink).glow(if on { 0.8 + 4.0 * (1.0 - beat).max(0.0) } else { 0.03 }));
            // A wire to the chip.
            let len = -3.85 - (at[0] + 0.47);
            put(Shape::Box, Thing::new(Kind::Metal, [at[0] + 0.47 + len / 2.0, 0.0, at[1]], [len, 0.012, 0.07], rgb(190, 120, 60)));
            if at[1].abs() > 2.1 {
                let z = 2.1 * at[1].signum();
                put(Shape::Box, Thing::new(Kind::Metal, [-3.88, 0.0, (at[1] + z) / 2.0], [0.07, 0.012, (at[1] - z).abs() + 0.07], rgb(190, 120, 60)));
            }
            if on && beat < 1.0 {
                put(Shape::Box, Thing::new(Kind::Ring, [at[0], 0.03, at[1]], [2.6, 0.002, 2.6], ink).glow(1.6).a([beat, 0.0, 0.0, 0.0]));
                put(Shape::Bush, Thing::new(Kind::Glow, [at[0] + 0.47 + len * beat, 0.03, at[1]], [0.14; 3], ink).glow(4.0));
            }
        }
        s
    }

    /// Things a second on each road.
    fn rates(&self, m: &Machine) -> [f32; 9] {
        let t = |t: Option<Traffic>, read: bool| t.map_or(0.0, |t| if read { t.read } else { t.write }) / self.cart as f32;
        ROADS.map(|r| match r {
            Road::FastRead => t(m.fast, true),
            Road::FastWrite => t(m.fast, false),
            Road::CalmRead => t(m.calm, true),
            Road::CalmWrite => t(m.calm, false),
            Road::PaintRead => t(m.painter, true),
            Road::PaintWrite => t(m.painter, false),
            Road::Load => m.ssd.map_or(0.0, |s| s.0 / self.truck) as f32,
            Road::Save => m.ssd.map_or(0.0, |s| s.1 / self.truck) as f32,
            Road::Show => m.frames.unwrap_or(0.0) / PICTURES,
        })
    }

    /// New numbers: picks what a cart carries, and keeps it while it fits.
    fn take(&mut self, m: &Machine) {
        let mem: f64 = [m.fast, m.calm, m.painter].iter().flatten().map(|t| t.total as f64).sum();
        let disk = m.ssd.map_or(0.0, |s| s.0 + s.1);
        for (u, best) in [(&mut self.cart, unit(mem, 0.5, 14.0)), (&mut self.truck, city::truck_size(disk as u64) as f64)] {
            // Change it only when the road is too full or nearly empty.
            if *u == 0.0 || best > *u || best * 3.0 < *u {
                *u = best;
            }
        }
        self.shown.resize(m.cores.len(), 0.0);
        self.seen = Some((m.clone(), Instant::now()));
    }

    /// Moves everything by `dt` seconds. True while something moves.
    fn animate(&mut self, dt: f32) -> bool {
        let Some((m, _)) = &self.seen else { return false };
        let rates = self.rates(m);
        let mut moving = false;
        for (i, c) in m.cores.iter().enumerate() {
            self.shown[i] += (c.busy - self.shown[i]) * (dt * 5.0).min(1.0);
            moving |= self.shown[i] >= ASLEEP;
        }
        self.gpu += (m.gpu.unwrap_or(0.0) - self.gpu) * (dt * 5.0).min(1.0);
        for c in &mut self.carts {
            c.at += dt / TRIP;
        }
        self.carts.retain(|c| c.at < 1.0);
        for (road, r) in rates.iter().enumerate().filter(|_| !stage::still()) {
            self.due[road] += r * dt;
            while self.due[road] >= 1.0 {
                self.due[road] -= 1.0;
                // Spread along the way driven since the last frame.
                self.carts.push(Cart { road, at: (self.due[road] / r).min(dt) / TRIP });
            }
        }
        moving || !self.carts.is_empty()
    }

    pub fn show(&mut self, ui: &mut Ui, live: bool, used: u64, total: u64) {
        let ctx = ui.ctx().clone();
        let mut closed = false;
        if live {
            self.feed.keep(&ctx);
            let state = Arc::clone(&self.feed.state);
            let s = state.lock().unwrap();
            closed = s.closed;
            if let Some(m) = s.now.as_ref().filter(|m| self.seen.as_ref().is_none_or(|o| o.0 != **m)) {
                self.take(m);
            }
        }
        if closed {
            ui.add_space(40.0);
            ui.label("macOS does not let diskclean read this chip's counters.");
            return;
        }
        let now = Instant::now();
        let dt = self.frame.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.2));
        self.frame = Some(now);
        if live && self.animate(dt) {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let Some((m, since)) = self.seen.clone() else {
            ui.add_space(40.0);
            ui.label("Asking the chip…");
            return;
        };
        let pockets = *self.pockets.get_or_insert_with(|| {
            let o = sys::run("sysctl", &["hw.perflevel0.l2cachesize", "hw.perflevel1.l2cachesize"], Duration::from_secs(2)).unwrap_or_default();
            [0, 1].map(|i| o.lines().find_map(|l| l.strip_prefix(&format!("hw.perflevel{i}.l2cachesize: "))?.trim().parse().ok()))
        });

        if live && !stage::still() {
            self.time += dt;
        }
        if self.camera.glide(dt) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        let size = Vec2::new(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(320.0));
        let (all, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let p = ui.painter_at(all);
        self.camera.steer(ui, &resp);
        if resp.double_clicked() {
            self.camera.goal = HOME;
        }
        if resp.dragged() || resp.double_clicked() || resp.hovered() && ui.input(|i| i.smooth_scroll_delta().y != 0.0 || i.zoom_delta() != 1.0) {
            ctx.request_repaint();
        }
        let full = if total > 0 { (used as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
        let beat = if live { since.elapsed().as_secs_f32() } else { 9.0 };
        stage::show(&p, all, self.scene(full, (total >> 30) as usize, beat));

        let none = || "not readable on this Mac".to_string();
        let speed = |t: Option<Traffic>| t.map_or_else(none, gbs);
        // Every part: its box, its name, a number, and the words behind it.
        let mut parts: Vec<(V3, V3, &str, String, String)> = Vec::new();
        for (t, name, size, flow, words) in [
            (0, "Fast workers", pockets[0], m.fast, "The strongest parts of the chip (performance cores). They wake up for heavy work and need more energy."),
            (1, "Calm workers", pockets[1], m.calm, "Smaller parts of the chip (efficiency cores). They do the everyday work and save battery."),
        ] {
            let team: Vec<&Core> = m.cores.iter().filter(|c| c.fast == (t == 0)).collect();
            let awake = team.iter().filter(|c| c.busy >= ASLEEP).count();
            let load = team.iter().map(|c| c.busy).sum::<f32>() / team.len().max(1) as f32;
            let line = if team.is_empty() { none() } else { format!("{:.0}% busy", load * 100.0) };
            let pocket = size.map_or(String::new(), |s| format!(" ({:.0} MB)", s as f64 / 1048576.0));
            let each: String = team
                .iter()
                .enumerate()
                .map(|(k, c)| {
                    let at = c.ghz.filter(|_| c.busy >= ASLEEP).map_or(String::new(), |g| format!(" at {g:.1} GHz"));
                    format!("\n{}: {:.0}%{at}", k + 1, c.busy * 100.0)
                })
                .collect();
            let w = TEAMS[t].1 * 2.0;
            parts.push(([TEAMS[t].0[0], 0.0, 0.2], [w, 0.4, 3.0], name, line, format!("{words}\n\n{awake} of {} working now{each}\n\nThe flat field in front is their pocket (cache{pocket}): what they use most, very close. What is not in there comes from the memory: {}", team.len(), speed(flow))));
        }
        parts.push(([PAINTER[0], 0.0, PAINTER[1]], [2.3, 0.4, 3.4], "Painter (GPU)", m.gpu.map_or_else(none, |g| format!("{:.0}% busy", g * 100.0)), format!("It gives every dot of every window its color.\n\nTo and from the memory: {}\n\nThe more of its squares shine, the busier it is.", speed(m.painter))));
        parts.push(([DESK[0], 0.0, DESK[1]], [8.8, 0.8, 1.3], "Memory", format!("{} of {} in use · moving {}", super::size(used), super::size(total), speed(m.memory)), "The desk that everyone in the chip works from (RAM). It is big and quick, but not as close as a pocket. Each stick stands for 1 GB, and shines as far as it is used.\n\nThe number counts everything carried to it and away from it, also by parts not drawn here. So the roads need not add up to it.\n\nmacOS does not say which app the traffic belongs to.".into()));
        parts.push(([STORE[0], 0.0, STORE[1]], [4.4, 0.3, 1.5], "Warehouse (SSD)", m.ssd.map_or_else(none, |s| format!("out {}/s · in {}/s", super::size(s.0 as u64), super::size(s.1 as u64))), "Files live here, also when the Mac is off. It is far from the workers, so things are first brought to the memory.\n\nOut: read from the SSD. In: written to it.".into()));
        parts.push(([SCREEN[0], 0.0, SCREEN[1]], [3.7, 2.8, 0.4], "Screen", m.frames.map_or_else(none, |f| format!("{f:.0} pictures a second")), "New pictures the built-in screen got. When nothing on it changes, it needs fewer of them. The colors here are only a decoration, not your screen.".into()));
        for (i, w) in EVERYONE.iter().enumerate() {
            let (name, why) = match w {
                Who::Trackpad => ("Trackpad", "It felt a finger. The built-in keyboard probably knocks here too; that was not tested."),
                Who::Ssd => ("SSD", "Something was read or written, or it needs a new order."),
                Who::Screen => ("Screen", "It is ready for the next picture."),
                Who::Gpu => ("Painter", "A picture is done, or it needs more work."),
                Who::Others => ("Others", "Sound, sensors, USB, power and more. macOS does not list knocks from Wi-Fi."),
            };
            let at = door(i);
            let n = m.knocks.map(|k| k[i]);
            parts.push(([at[0], 0.0, at[1]], [1.0, 0.7, 0.8], name, n.map_or_else(|| "not readable".into(), knocks), format!("{why}\n\nA knock (interrupt) makes a worker stop for a tiny moment and look who is there.")));
        }
        let mut taken = Vec::new();
        let see = |at: V3| self.camera.project(all, at).map(|q| q.0);
        for (i, (at, size, name, line, _)) in parts.iter().enumerate() {
            let small = i >= 6;
            // On the front edge of the thing, the screen on its top.
            let q = match i {
                5 => see([at[0], size[1] + 0.12, at[2]]),
                0..=2 => see([at[0], 0.45, at[2] - size[2] / 2.0 - 0.35]),
                3 | 4 => see([at[0] + size[0] * 0.27, 0.0, at[2] + size[2] / 2.0 + 0.12]).map(|q| q + Vec2::new(0.0, 40.0)),
                _ => see([at[0], 0.75, at[2] - 0.1]),
            };
            let Some(q) = q else { continue };
            if small {
                city::tag(&p, q, &format!("{name}: {line}"), 11.5, TEXT, &mut taken);
            } else {
                label(&p, q, name, line);
            }
        }
        let ray = resp.hover_pos().filter(|_| !resp.dragged()).map(|m| self.camera.ray(all, m));
        let over = ray.and_then(|r| parts.iter().filter_map(|x| Some((hit(r, x.0, x.1)?, x))).min_by(|a, b| a.0.total_cmp(&b.0)));

        // Key of the picture.
        let y = all.bottom() - 15.0;
        let bar = Rect::from_min_max(pos2(all.left(), all.bottom() - 30.0), all.max);
        p.rect_filled(bar, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(12, 14, 24, 170));
        let mut x = all.left() + 12.0;
        for (color, what) in [
            (SUN, format!("cart = {} of memory traffic", carried(self.cart))),
            (TRUCK, format!("truck = {} of files", super::size(self.truck as u64))),
            (PICTURE, format!("one small picture = {PICTURES:.0} real ones")),
            (MUTED, "counted by the chip, once a second; real data is far faster than these carts".to_string()),
        ] {
            p.circle_filled(pos2(x + 5.0, y), 4.5, color);
            let g = p.layout_no_wrap(what, FontId::proportional(12.0), TEXT);
            let w = g.size().x;
            p.galley(pos2(x + 15.0, y - g.size().y / 2.0), g, TEXT);
            x += w + 34.0;
        }
        if let Some((_, part)) = over {
            let (name, text) = (part.2, part.4.clone());
            resp.on_hover_ui_at_pointer(|ui| {
                ui.set_max_width(320.0);
                ui.label(RichText::new(name).strong());
                ui.label(text);
            });
        }
    }
}

/// A name with a number under it.
fn label(p: &egui::Painter, at: Pos2, name: &str, line: &str) {
    let (a, b) = (p.layout_no_wrap(name.into(), FontId::proportional(15.0), Color32::WHITE), p.layout_no_wrap(line.into(), FontId::proportional(12.5), Color32::from_rgb(190, 215, 255)));
    let w = a.size().x.max(b.size().x) + 20.0;
    let r = Rect::from_min_size(at - Vec2::new(w / 2.0, 42.0), Vec2::new(w, 40.0));
    p.rect_filled(r, CornerRadius::same(8), Color32::from_rgba_unmultiplied(12, 14, 24, 180));
    p.galley(pos2(at.x - a.size().x / 2.0, r.top() + 3.0), a, Color32::WHITE);
    p.galley(pos2(at.x - b.size().x / 2.0, r.top() + 21.0), b, TEXT);
}

fn gbs(t: Traffic) -> String {
    let more = if t.more { " or more" } else { "" };
    if t.total < 1.0 { "under 1 GB/s".into() } else { format!("{:.0} GB/s{more}", t.total) }
}

/// Load of one cart; `gb` comes from `unit`, so it is a round number.
fn carried(gb: f64) -> String {
    if gb < 1.0 { format!("{:.0} MB", gb * 1000.0) } else { format!("{gb:.0} GB") }
}

fn knocks(n: f32) -> String {
    match n {
        n if n < 0.5 => "quiet".into(),
        n if n < 1.5 => "1 knock a second".into(),
        n => format!("{n:.0} knocks a second"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traffic(read: f32, write: f32) -> Option<Traffic> {
        Some(Traffic { total: read + write, read, write, more: false })
    }

    #[test]
    fn carts_carry_what_was_counted() {
        let mut v = View::default();
        let m = Machine { fast: traffic(10.0, 5.0), painter: traffic(0.0, 2.0), ssd: Some((3e6, 0.0)), frames: Some(60.0), ..Machine::default() };
        v.take(&m);
        let mut sent = [0; 9];
        for _ in 0..200 {
            let before = v.carts.len();
            let left = v.carts.iter().filter(|c| c.at + 0.05 / TRIP < 1.0).count();
            v.animate(0.05);
            v.carts[left..].iter().for_each(|c| sent[c.road] += 1);
            assert!(before < 80, "roads never fill up");
        }
        // 10 seconds.
        for (road, want) in [(0, 100.0 / v.cart), (1, 50.0 / v.cart), (5, 20.0 / v.cart), (6, 30e6 / v.truck), (8, 600.0 / PICTURES as f64)] {
            assert!((sent[road] as f64 - want).abs() <= 1.0, "{:?}: {} for {want}", ROADS[road], sent[road]);
        }
        assert_eq!((sent[2], sent[3], sent[4], sent[7]), (0, 0, 0, 0));
    }

    #[test]
    fn a_still_machine_stands_still() {
        let mut v = View::default();
        assert!(!v.animate(0.05), "no numbers yet");
        v.take(&Machine { cores: vec![Core { fast: true, busy: 0.0, ghz: None }], ..Machine::default() });
        assert!(!v.animate(0.05));
    }

    #[test]
    fn cart_sizes_are_round_and_steady() {
        assert_eq!([0.0, 6.0, 20.0, 90.0].map(|t| unit(t, 0.5, 14.0)), [0.5, 0.5, 2.0, 10.0]);
        assert_eq!((carried(0.5), carried(10.0)), ("500 MB".into(), "10 GB".into()));
        let mut v = View::default();
        let mut at = |gb: f32| {
            v.take(&Machine { fast: traffic(gb, 0.0), ..Machine::default() });
            v.cart
        };
        assert_eq!([at(20.0), at(12.0), at(90.0), at(50.0), at(3.0)], [2.0, 2.0, 10.0, 10.0, 0.5], "small changes keep the size");
    }

    #[test]
    fn a_picture_of_the_machine() {
        let mut v = View::default();
        v.camera.now = HOME;
        let core = |fast, busy| Core { fast, busy, ghz: Some(3.0) };
        v.take(&Machine {
            cores: vec![core(false, 0.6), core(false, 0.35), core(false, 0.2), core(false, 0.0), core(true, 0.9), core(true, 0.4), core(true, 0.05), core(true, 0.0)],
            gpu: Some(0.45),
            fast: traffic(9.0, 5.0),
            calm: traffic(4.0, 2.0),
            painter: traffic(8.0, 4.0),
            ssd: Some((3e6, 2e6)),
            frames: Some(60.0),
            knocks: Some([20.0, 5.0, 60.0, 0.0, 9.0]),
            ..Machine::default()
        });
        for _ in 0..60 {
            v.animate(0.05);
            v.time += 0.05;
        }
        let s = v.scene(0.7, 16, 0.4);
        let Some((px, ms)) = stage::tests::picture(&s, 1400, 860) else { return };
        eprintln!("machine: {} things, {ms:.1} ms a picture", s.count());
        stage::tests::save("machine", &px, 1400, 860);
        assert!(px.chunks(4).filter(|p| p[2] > 170).count() > 2000, "lights");
    }

    #[test]
    fn cores_have_room_on_every_chip() {
        for n in [2, 4, 6, 8, 10, 12, 16] {
            for t in 0..2 {
                let v: Vec<[f32; 2]> = (0..n).map(|k| bench(t, k, n)).collect();
                for (i, a) in v.iter().enumerate() {
                    assert!((a[0] - TEAMS[t].0[0]).abs() < 1.0 && (a[1] - TEAMS[t].0[1]).abs() < 1.0, "{n} {a:?}");
                    assert!(v[..i].iter().all(|b| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) > 0.2), "{n}");
                }
            }
        }
    }
}
