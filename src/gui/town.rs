//! The town in 3D: where every building stands, what it looks like, and the
//! people, trucks and balloons that move between them. The city view decides
//! what happens; this file only shows it.

use super::stage::{hit, rgb, unit, Camera, Eye, Kind, Look, Scene, Shape, Thing, V3};
use eframe::egui::{Pos2, Rect};
use std::f32::consts::{FRAC_PI_2, TAU};

/// Distance between two lots, street included.
pub const PITCH: f32 = 1.7;
/// From the middle of a street to its pavement.
const STREET: f32 = 0.26;
const TALL: f32 = 4.6;
const WIDE: f32 = 0.98;
/// Most figures that walk at the same time; the rest join a group.
pub const CROWD: usize = 40;

type P2 = [f32; 2];

/// Steady random number from 0 to 1.
pub fn dice(a: u32, b: u32) -> f32 {
    let mut h = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A_2D39);
    ((h ^ (h >> 15)) & 0xFF_FFFF) as f32 / 0xFF_FFFF as f32
}

pub fn seed(name: &str) -> f32 {
    dice(name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)), 1)
}

/// Color of a hue from 0 to 1, for apps without a picture.
pub fn hue(h: f32) -> V3 {
    let c = |o: f32| 0.5 + 0.5 * ((h + o) * TAU).cos();
    [0.10 + 0.5 * c(0.0), 0.10 + 0.5 * c(0.67), 0.12 + 0.5 * c(0.33)]
}

/// Ring of lots around the middle, nearest first, so the biggest apps stand
/// downtown.
fn ring(k: i32) -> Vec<(i32, i32)> {
    let mut v: Vec<(i32, i32)> = (-k..=k).flat_map(|x| (-k..=k).map(move |z| (x, z))).filter(|(x, z)| x.abs().max(z.abs()) == k).collect();
    v.sort_by_key(|(x, z)| (x * x + z * z, *z, *x));
    v
}

/// The town plan. Downtown is `(2r+1)²` lots; around it `belt` rings with four
/// cottages a lot; in front a row for the warehouses.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub r: i32,
    belt: i32,
    lots: Vec<(i32, i32)>,
    homes: Vec<P2>,
}

/// Lots of the front row that hold the warehouses.
const DEPOT: [i32; 4] = [-1, 1, -2, 2];

impl Plan {
    pub fn new(r: i32, belt: i32) -> Plan {
        let lots = (0..=r).flat_map(ring).collect();
        let homes = (r + 1..=r + belt)
            .flat_map(ring)
            .filter(|(_, z)| *z <= r)
            .flat_map(|(x, z)| [(-1.0, -1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, 1.0f32)].map(|(a, b)| [x as f32 * PITCH + a * 0.29, z as f32 * PITCH + b * 0.29]))
            .collect();
        Plan { r, belt, lots, homes }
    }

    /// Rings needed for `n` buildings.
    pub fn rings(n: usize) -> i32 {
        (2..12).find(|r| ((2 * r + 1) * (2 * r + 1)) as usize >= n).unwrap_or(12)
    }

    pub fn room(&self) -> (usize, usize) {
        (self.lots.len(), self.homes.len())
    }

    pub fn lot(&self, slot: usize) -> P2 {
        let (x, z) = self.lots[slot.min(self.lots.len() - 1)];
        [x as f32 * PITCH, z as f32 * PITCH]
    }

    pub fn home(&self, i: usize) -> P2 {
        self.homes.get(i).copied().unwrap_or([0.0, 0.0])
    }

    fn front(&self) -> f32 {
        (self.r + 1) as f32 * PITCH
    }

    pub fn depot(&self, i: usize) -> P2 {
        [DEPOT[i.min(3)] as f32 * PITCH, self.front()]
    }

    /// The square between the warehouses.
    pub fn square(&self) -> P2 {
        [0.0, self.front()]
    }

    fn half(&self) -> f32 {
        (self.r + self.belt) as f32 * PITCH + PITCH / 2.0
    }

    /// Where the main road leaves the town.
    pub fn gate(&self) -> P2 {
        [self.half() + 1.2, self.front() + PITCH / 2.0]
    }
}

/// A way along the streets, `lane` to the right of their middle.
fn route(from: P2, to: P2, lane: f32) -> Vec<P2> {
    let street = |v: f32| ((v / PITCH - 0.5).round() + 0.5) * PITCH;
    // Out of the front door, over the nearest side street, to the other front.
    let (z1, z2) = (street(from[1] + 0.3), street(to[1] + 0.3));
    let x = street((from[0] + to[0]) / 2.0 + 0.01);
    let mid: Vec<P2> = if (z1 - z2).abs() < 0.01 { vec![[from[0], z1], [to[0], z1]] } else { vec![[from[0], z1], [x, z1], [x, z2], [to[0], z2]] };
    let mid: Vec<P2> = mid.windows(2).filter(|w| w[0] != w[1]).map(|w| w[0]).chain(mid.last().copied()).collect();
    let side = |a: P2, b: P2| {
        let d = [(b[0] - a[0]).signum() * ((b[0] - a[0]).abs() > 0.01) as u8 as f32, (b[1] - a[1]).signum() * ((b[1] - a[1]).abs() > 0.01) as u8 as f32];
        [-d[1] * lane, d[0] * lane]
    };
    let mut v = vec![from];
    for i in 0..mid.len() {
        let (a, b) = (i.checked_sub(1).map(|j| side(mid[j], mid[i])), mid.get(i + 1).map(|n| side(mid[i], *n)));
        let off = match (a, b) {
            (Some(a), Some(b)) if a[0] * b[0] + a[1] * b[1] == 0.0 => [a[0] + b[0], a[1] + b[1]],
            (Some(a), _) | (None, Some(a)) => a,
            _ => [0.0; 2],
        };
        v.push([mid[i][0] + off[0], mid[i][1] + off[1]]);
    }
    v.push(to);
    v
}

fn length(p: &[P2]) -> f32 {
    p.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum()
}

fn along(p: &[P2], mut s: f32) -> P2 {
    for w in p.windows(2) {
        let l = (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1]);
        if s <= l && l > 0.0 {
            let k = s.max(0.0) / l;
            return [w[0][0] + (w[1][0] - w[0][0]) * k, w[0][1] + (w[1][1] - w[0][1]) * k];
        }
        s -= l;
    }
    *p.last().unwrap_or(&[0.0; 2])
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Who {
    /// Disk traffic; true: away from the app.
    Truck(bool),
    /// Somebody who moves in (true) or away.
    Walker(bool),
}

pub struct Mover {
    path: Vec<P2>,
    len: f32,
    gone: f32,
    pub who: Who,
    color: V3,
    /// How many this one stands for.
    pub many: u32,
    pub label: String,
    /// Key of the way it goes, to let more of the same join.
    way: (P2, P2),
}

pub struct Balloon {
    at: P2,
    top: f32,
    /// 0 to 1 on its way.
    gone: f32,
    pub up: bool,
}

pub struct Block<'a> {
    pub slot: usize,
    /// Memory shown, as a part of the biggest building's.
    pub share: f32,
    pub grown: f32,
    /// Packed-away part, 0 to 1.
    pub packed: f32,
    pub lit: Vec<f32>,
    pub seed: f32,
    pub color: V3,
    pub icon: Option<u32>,
    pub name: &'a str,
    /// Share of the GPU it uses.
    pub gpu: f32,
    /// How much heat it makes, 0 to 1.
    pub warm: f32,
    pub sound: bool,
    /// macOS itself: the town hall.
    pub hall: bool,
}

impl Block<'_> {
    /// Width and height. The volume follows the memory.
    pub fn size(&self) -> (f32, f32) {
        let s = self.share.clamp(0.0, 1.0);
        ((WIDE * s.powf(0.2)).max(0.40), TALL * s.powf(0.6) + 0.30 * self.grown)
    }
}

pub struct Home {
    pub lit: f32,
    pub seed: f32,
}

pub struct Depot {
    /// Part of the biggest one; None: locked.
    pub share: Option<f32>,
}

/// Height of a warehouse.
pub fn depot_height(d: &Depot) -> f32 {
    d.share.map_or(0.45, |s| 0.45 + 0.75 * s)
}

/// The battery on the square in front of the town.
#[derive(Clone, Copy)]
pub struct Cell {
    pub full: f32,
    pub charging: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Pick {
    Battery,
    Tower(usize),
    Home(usize),
    Depot(usize),
}

pub struct Town {
    pub plan: Plan,
    pub camera: Camera,
    pub movers: Vec<Mover>,
    pub balloons: Vec<Balloon>,
    /// Trees, lamps and lawns, and the lots they were made for.
    still: Option<(Vec<bool>, Vec<(Shape, Thing)>)>,
    pub time: f32,
    /// Where the camera comes to rest.
    pub home: Eye,
}

impl Default for Town {
    fn default() -> Town {
        Town::new(Plan::new(3, 2))
    }
}

impl Town {
    pub fn set_plan(&mut self, plan: Plan) {
        *self = Town::new(plan);
    }

    pub fn new(plan: Plan) -> Town {
        let far = 9.5 + plan.half() * 0.9;
        let goal = Eye { target: [0.0, 1.7, 0.2], yaw: 0.62, pitch: 0.27, dist: far };
        let from = Eye { target: [0.0, 1.5, 0.0], yaw: 1.5, pitch: 0.16, dist: far * 0.45 };
        let reach = plan.half() + 2.0;
        Town { plan, camera: Camera::new(from, goal, 2.5, 60.0, reach), movers: Vec::new(), balloons: Vec::new(), still: None, time: 0.0, home: goal }
    }

    pub fn truck(&mut self, slot: usize, out: bool) {
        if super::stage::still() {
            return;
        }
        let from = self.plan.lot(slot);
        let i = (0..4).min_by(|a, b| (self.plan.depot(*a)[0] - from[0]).abs().total_cmp(&(self.plan.depot(*b)[0] - from[0]).abs())).unwrap_or(0);
        let to = self.plan.depot(i);
        let (a, b) = (if out { from } else { to }, if out { to } else { from });
        let path = route(a, b, 0.12);
        let len = length(&path);
        self.movers.push(Mover { len, path, gone: 0.35, who: Who::Truck(out), color: if out { rgb(255, 150, 30) } else { rgb(60, 170, 255) }, many: 1, label: String::new(), way: (a, b) });
    }

    /// Somebody walks. When it is crowded, or several go the same way at the
    /// same moment, they go as one group.
    pub fn walk(&mut self, from: P2, to: P2, comes: bool, color: V3, label: &str) {
        if super::stage::still() {
            return;
        }
        let walkers = self.movers.iter().filter(|m| matches!(m.who, Who::Walker(_))).count();
        let same = |m: &&mut Mover| m.who == Who::Walker(comes) && m.way == (from, to) && m.gone < 0.5;
        if let Some(m) = self.movers.iter_mut().find(same) {
            m.many += 1;
            // A mixed group has no name.
            if m.label != label {
                m.label.clear();
            }
            return;
        }
        if walkers >= CROWD {
            // Join the youngest group that is still near its door.
            if let Some(m) = self.movers.iter_mut().rev().find(|m| m.who == Who::Walker(comes)) {
                m.many += 1;
                m.label = String::new();
            }
            return;
        }
        let path = if (from[0] - to[0]).hypot(from[1] - to[1]) < 0.01 {
            // Around the block and back.
            let (x, z, d) = (from[0], from[1], PITCH / 2.0 - STREET - 0.05);
            vec![from, [x, z + d], [x + d, z + d], [x + d, z - d], [x - d, z - d], [x - d, z + d], [x, z + d], from]
        } else {
            route(from, to, STREET + 0.07)
        };
        self.movers.push(Mover { len: length(&path), path, gone: 0.0, who: Who::Walker(comes), color, many: 1, label: label.into(), way: (from, to) });
    }

    pub fn balloon(&mut self, at: P2, top: f32, up: bool) {
        if super::stage::still() {
            return;
        }
        // Next to each other, not inside each other.
        let n = self.balloons.len() as u32;
        let off = [(dice(n, 3) - 0.5) * 0.9, (dice(n, 4) - 0.5) * 0.9];
        self.balloons.push(Balloon { at: [at[0] + off[0], at[1] + off[1]], top, gone: 0.0, up });
    }

    /// Moves everything on. True while something moves.
    pub fn step(&mut self, dt: f32) -> bool {
        if !super::stage::still() {
            self.time += dt;
        }
        for m in &mut self.movers {
            // A long way takes little longer than a short one.
            let speed = match m.who {
                Who::Truck(_) => (m.len / 5.0).max(1.8),
                Who::Walker(_) => (m.len / 5.0).max(0.9),
            };
            m.gone += speed * dt;
        }
        self.movers.retain(|m| m.gone < m.len - if matches!(m.who, Who::Truck(_)) { 0.35 } else { 0.0 });
        for b in &mut self.balloons {
            b.gone += dt / 7.0;
        }
        self.balloons.retain(|b| b.gone < 1.0);
        let glides = self.camera.glide(dt);
        glides || !self.movers.is_empty() || !self.balloons.is_empty()
    }

    /// What does not move: lawns, trees, lamp posts, the wood around the town.
    fn scenery(&self, taken: &[bool]) -> Vec<(Shape, Thing)> {
        let mut v = Vec::new();
        let p = &self.plan;
        let tree = |v: &mut Vec<(Shape, Thing)>, x: f32, z: f32, s: f32, n: u32| {
            let h = s * (0.8 + 0.5 * dice(n, 1));
            let green = [rgb(58, 98, 44), rgb(78, 112, 48), rgb(44, 84, 52), rgb(120, 104, 44)][(dice(n, 2) * 3.99) as usize];
            v.push((Shape::Bush, Thing::new(Kind::Plain, [x, 0.0, z], [h * 0.12, h * 0.6, h * 0.12], rgb(74, 54, 40))));
            if dice(n, 5) < 0.4 {
                for k in 0..3 {
                    let f = k as f32;
                    v.push((Shape::Cone, Thing::new(Kind::Leaves, [x, h * (0.25 + 0.27 * f), z], [h * (0.62 - 0.14 * f), h * 0.5, h * (0.62 - 0.14 * f)], green)));
                }
            } else {
                v.push((Shape::Bush, Thing::new(Kind::Leaves, [x, h * 0.35, z], [h * 0.72, h * 0.8, h * 0.72], green)));
                v.push((Shape::Bush, Thing::new(Kind::Leaves, [x + h * 0.18, h * 0.3, z + h * 0.12], [h * 0.5, h * 0.5, h * 0.5], green)));
            }
        };
        let lawn = |v: &mut Vec<(Shape, Thing)>, x: f32, z: f32| {
            let w = PITCH - 2.0 * STREET - 0.16;
            v.push((Shape::Box, Thing::new(Kind::Leaves, [x, 0.0, z], [w, 0.025, w], rgb(66, 98, 46))));
        };
        let (r, out) = (p.r, p.r + p.belt);
        let mut n = 0;
        for x in -out..=out {
            for z in -out..=r + 1 {
                let (cx, cz) = (x as f32 * PITCH, z as f32 * PITCH);
                n += 1;
                let e = PITCH / 2.0 - STREET - 0.06;
                for (sx, sz) in [(1.0, 1.0), (-1.0, -1.0)] {
                    let (lx, lz) = (cx + sx * e, cz + sz * e);
                    v.push((Shape::Pole, Thing::new(Kind::Metal, [lx, 0.0, lz], [0.018, 0.34, 0.018], [0.08; 3])));
                    v.push((Shape::Bush, Thing::new(Kind::Lamp, [lx, 0.33, lz], [0.05, 0.05, 0.05], [1.0, 0.72, 0.38])));
                }
                let downtown = x.abs() <= r && z.abs() <= r;
                let free = match p.lots.iter().position(|l| *l == (x, z)) {
                    Some(i) => !taken.get(i).copied().unwrap_or(false),
                    None => z == r + 1 && x != 0 && !DEPOT.contains(&x),
                };
                if !downtown && z <= r {
                    lawn(&mut v, cx, cz);
                    for k in 0..3 {
                        if dice(n, k + 10) < 0.7 {
                            let a = [(0.0, 0.0), (0.42, -0.02), (-0.02, 0.44)][k as usize];
                            tree(&mut v, cx + a.0, cz + a.1, 0.26, n * 7 + k);
                        }
                    }
                } else if free {
                    // A park, sometimes with a pond.
                    lawn(&mut v, cx, cz);
                    let pond = dice(n, 20) < 0.35;
                    if pond {
                        v.push((Shape::Pole, Thing::new(Kind::Water, [cx, 0.0, cz], [0.62, 0.032, 0.5], rgb(40, 76, 96))));
                    }
                    for k in 0..7 {
                        let a = k as f32 / 7.0 * TAU + dice(n, 21);
                        let d = 0.36 + 0.09 * dice(n, k + 30);
                        tree(&mut v, cx + a.cos() * d, cz + a.sin() * d, 0.34, n * 11 + k);
                    }
                } else if downtown {
                    for (k, (sx, sz)) in [(1.0, -1.0), (-1.0, 1.0)].into_iter().enumerate() {
                        if dice(n, k as u32 + 40) < 0.6 {
                            tree(&mut v, cx + sx * e, cz + sz * e, 0.27, n * 13 + k as u32);
                        }
                    }
                }
            }
        }
        // The wood.
        for k in 0..260 {
            let a = dice(k, 50) * TAU;
            let d = p.half() * 1.15 + 1.2 + dice(k, 51).powf(1.4) * 22.0;
            let (x, z) = (a.cos() * d, a.sin() * d);
            if z < p.front() + 2.2 || dice(k, 52) < 0.35 {
                tree(&mut v, x, z, 0.42 + 0.5 * dice(k, 53), 9000 + k);
            }
        }
        v
    }

    /// The picture of this moment.
    pub fn scene(&mut self, look: Look, blocks: &[Block], homes: &[Option<Home>], depots: &[Depot], hot: Option<Pick>) -> Scene {
        let p = self.plan.clone();
        let mut s = Scene::new(look, self.camera);
        s.time = self.time;
        s.focus = ([0.0, 0.5, 0.4], p.half() + 3.0);
        s.town = [PITCH, (2 * (p.r + p.belt) + 1) as f32, p.front() + PITCH / 2.0 + STREET + 0.05];
        s.add(Shape::Box, Thing::new(Kind::Town, [0.0, -0.1, 0.0], [260.0, 0.1, 260.0], [0.1; 3]));

        let mut taken = vec![false; p.lots.len()];
        for b in blocks {
            if let Some(t) = taken.get_mut(b.slot) {
                *t = true;
            }
        }
        if self.still.as_ref().is_none_or(|(t, _)| *t != taken) {
            let v = self.scenery(&taken);
            self.still = Some((taken, v));
        }
        for (shape, t) in &self.still.as_ref().unwrap().1 {
            s.add(*shape, *t);
        }

        for (i, b) in blocks.iter().enumerate() {
            self.tower(&mut s, b, hot == Some(Pick::Tower(i)));
        }
        for (i, h) in homes.iter().enumerate().take(p.homes.len()) {
            let Some(h) = h else { continue };
            let at = p.home(i);
            let turn = (dice(i as u32, 60) * 4.0).floor() * FRAC_PI_2;
            let wall = [rgb(214, 202, 182), rgb(196, 178, 158), rgb(172, 186, 192), rgb(206, 170, 140)][(h.seed * 3.99) as usize];
            let roof = [rgb(150, 72, 52), rgb(116, 66, 56), rgb(82, 84, 96), rgb(128, 88, 58)][(h.seed * 37.0).fract().mul_add(3.99, 0.0) as usize];
            let (w, d) = if (turn / FRAC_PI_2) as i32 % 2 == 0 { (0.32, 0.25) } else { (0.32, 0.25) };
            let up = 1.0 + 0.3 * (h.seed * 91.0).fract();
            let glow = if hot == Some(Pick::Home(i)) { 0.6 } else { 0.0 };
            s.add(Shape::Box, Thing::new(Kind::House, [at[0], 0.02, at[1]], [w, 0.16 * up, d], wall).turn(turn).a([h.lit, 0.0, 0.0, h.seed]).glow(glow * 0.3));
            s.add(Shape::Roof, Thing::new(Kind::Tiles, [at[0], 0.02 + 0.16 * up, at[1]], [w + 0.06, 0.13, d + 0.07], roof).turn(turn).glow(glow * 0.5));
            if h.seed > 0.4 {
                let (sn, c) = turn.sin_cos();
                s.add(Shape::Box, Thing::new(Kind::Plain, [at[0] + 0.09 * c, 0.1 + 0.16 * up, at[1] - 0.09 * sn], [0.04, 0.13, 0.04], rgb(120, 70, 58)));
            }
            if h.lit > 0.05 {
                s.add(Shape::Box, Thing::new(Kind::Spot, [at[0], 0.05, at[1]], [0.9, 0.002, 0.9], [1.0, 0.62, 0.28]).glow(0.35 * h.lit * look.lamps));
            }
        }
        for (i, d) in depots.iter().enumerate().take(4) {
            let at = p.depot(i);
            let h = depot_height(d);
            let c = if d.share.is_some() { rgb(74, 130, 120) } else { rgb(84, 88, 98) };
            let g = if hot == Some(Pick::Depot(i)) { 0.12 } else { 0.0 };
            s.add(Shape::Box, Thing::new(Kind::Warehouse, [at[0], 0.0, at[1]], [1.06, h, 0.96], c).a([if d.share.is_some() { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0]).glow(g));
            // A saw-tooth roof.
            for k in 0..3 {
                s.add(Shape::Roof, Thing::new(Kind::Metal, [at[0], h, at[1] - 0.32 + 0.32 * k as f32], [1.08, 0.17, 0.32], c.map(|x| x * 0.8)));
            }
        }
        for m in &self.movers {
            self.mover(&mut s, m);
        }
        for b in &self.balloons {
            let k = if b.up { b.gone } else { 1.0 - b.gone };
            let y = b.top + k * 6.5;
            let sway = (b.gone * 9.0).sin() * 0.12;
            let size = 0.40 * (b.gone * 8.0).min(1.0).min((1.0 - b.gone) * 8.0);
            let c = if b.up { rgb(255, 130, 40) } else { rgb(70, 160, 255) };
            let at = [b.at[0] + sway, y, b.at[1]];
            s.add(Shape::Ball, Thing::new(Kind::Balloon, at, [size, size * 1.15, size], c).glow(0.35 * look.lamps + 0.05));
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0], y - size * 0.35, at[2]], [size * 0.24, size * 0.2, size * 0.24], rgb(120, 82, 50)));
        }
        s
    }

    /// macOS itself: columns, a dome and a lantern. As tall as its memory says.
    fn hall(&self, s: &mut Scene, at: P2, w: f32, h: f32) {
        let stone = rgb(206, 198, 184);
        for (k, y) in [(1.0, 0.0), (0.9, 0.04)] {
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0], y, at[1]], [w * k + 0.2, 0.04, w * k + 0.2], stone));
        }
        for i in 0..6 {
            let x = (i as f32 / 5.0 - 0.5) * w * 0.94;
            for (x, z) in [(x, w / 2.0 + 0.045), (x, -w / 2.0 - 0.045), (w / 2.0 + 0.045, x), (-w / 2.0 - 0.045, x)] {
                s.add(Shape::Bush, Thing::new(Kind::Plain, [at[0] + x, 0.07, at[1] + z], [0.05, 0.04, 0.05], stone));
                s.add(Shape::Pole, Thing::new(Kind::Plain, [at[0] + x, 0.08, at[1] + z], [0.05, h * 0.42, 0.05], stone));
            }
        }
        s.add(Shape::Box, Thing::new(Kind::Plain, [at[0], 0.08 + h * 0.42, at[1]], [w + 0.17, 0.06, w + 0.17], stone));
        s.add(Shape::Pole, Thing::new(Kind::Plain, [at[0], h, at[1]], [w * 0.74, 0.14, w * 0.74], stone));
        s.add(Shape::Ball, Thing::new(Kind::Metal, [at[0], h - 0.18, at[1]], [w * 0.68, w * 0.72, w * 0.68], rgb(90, 170, 150)));
        s.add(Shape::Pole, Thing::new(Kind::Lamp, [at[0], h + w * 0.72 - 0.2, at[1]], [0.09, 0.12, 0.09], [1.0, 0.75, 0.4]));
        s.add(Shape::Cone, Thing::new(Kind::Metal, [at[0], h + w * 0.72 - 0.08, at[1]], [0.12, 0.26, 0.12], rgb(90, 170, 150)));
    }

    fn tower(&self, s: &mut Scene, b: &Block, hot: bool) {
        let at = self.plan.lot(b.slot);
        let (w, h) = b.size();
        let first = s.lit.len() as f32;
        let many = b.lit.len().max(1) as f32;
        s.lit.extend(if b.lit.is_empty() { &[0.0][..] } else { &b.lit });
        let mean = b.lit.iter().sum::<f32>() / many;
        let cut = b.packed * h;
        let glow = if hot { 0.14 } else { 0.0 };
        // Parts from the ground up: (part of the width, up to this part of the height).
        let parts: &[(f32, f32)] = if h < 1.3 || b.hall {
            &[(1.0, 1.0)]
        } else {
            match (b.seed * 5.0) as u32 {
                0 => &[(1.0, 0.16), (0.80, 1.0)],
                1 => &[(1.0, 0.45), (0.80, 0.78), (0.58, 1.0)],
                2 => &[(1.0, 0.70), (0.74, 1.0)],
                3 => &[(1.0, 0.30), (0.86, 0.62), (0.70, 0.86), (0.46, 1.0)],
                _ => &[(0.94, 1.0)],
            }
        };
        let mut lo = 0.0;
        for (i, (k, up)) in parts.iter().enumerate() {
            let (hi, w) = (h * up, w * k);
            let last = i + 1 == parts.len();
            // The logo goes where there is room for it.
            let logo = if i == parts.len().saturating_sub(if parts.len() > 2 { 2 } else { 1 }) { b.icon } else { None };
            s.add(
                Shape::Box,
                Thing::new(Kind::Tower, [at[0], lo, at[1]], [w, hi - lo, w], b.color).glow(glow).a([many, first, cut, b.seed]).b([mean, logo.unwrap_or(0) as f32, logo.is_some() as u8 as f32 + b.warm.clamp(0.0, 1.0) * 0.4, lo]),
            );
            if last && !b.hall {
                self.roof(s, b, [at[0], hi, at[1]], w, h);
            }
            lo = hi;
        }
        if b.hall {
            self.hall(s, at, w, h);
        }
        if b.sound {
            // Notes rise from whoever plays sound.
            for k in 0..3 {
                let t = (self.time * 0.35 + k as f32 / 3.0).fract();
                let (x, y) = ((t * 7.0 + k as f32 * 2.0).sin() * 0.16 + 0.12 * k as f32 - 0.12, h + 0.25 + t * 1.2);
                let k = 1.3 * (t * 6.0).min(1.0).min((1.0 - t) * 4.0);
                let ink = [[1.0, 0.35, 0.65], [0.45, 0.9, 1.0], [1.0, 0.85, 0.3]][k as usize % 3];
                let g = |s: &mut Scene, shape, dx: f32, dy: f32, size: V3| s.add(shape, Thing::new(Kind::Glow, [at[0] + x + dx * k, y + dy * k, at[1]], size.map(|v| v * k), ink).glow(1.6));
                g(s, Shape::Bush, 0.0, 0.0, [0.11, 0.085, 0.08]);
                g(s, Shape::Box, 0.045, 0.04, [0.018, 0.24, 0.018]);
                g(s, Shape::Box, 0.085, 0.22, [0.09, 0.05, 0.018]);
            }
        }
        if hot {
            s.add(Shape::Box, Thing::new(Kind::Spot, [at[0], 0.035, at[1]], [2.6, 0.002, 2.6], [0.5, 0.75, 1.0]).glow(1.3));
        }
        if b.grown < 1.0 {
            s.add(Shape::Box, Thing::new(Kind::Ring, [at[0], 0.04, at[1]], [2.4, 0.002, 2.4], [1.0, 0.8, 0.4]).glow(2.0).a([b.grown, 0.0, 0.0, 0.0]));
        }
        if b.warm > 0.0 {
            // The ground around a hot house glows too.
            s.add(Shape::Box, Thing::new(Kind::Spot, [at[0], 0.032, at[1]], [2.5, 0.002, 2.5], [1.0, 0.20, 0.03]).glow(1.5 * b.warm));
        }
        // Light that falls out of the windows.
        s.add(Shape::Box, Thing::new(Kind::Spot, [at[0], 0.03, at[1]], [2.1, 0.002, 2.1], [1.0, 0.66, 0.32]).glow(0.7 * mean * s.look.lamps));
    }

    fn roof(&self, s: &mut Scene, b: &Block, at: V3, w: f32, h: f32) {
        let n = (b.seed * 1e6) as u32;
        // A low wall around the roof, and what stands on roofs.
        let dark = b.color.map(|c| c * 0.4 + 0.03);
        for (x, z, sx, sz) in [(0.0, 0.5, 1.0, 0.03), (0.0, -0.5, 1.0, 0.03), (0.5, 0.0, 0.03, 1.0), (-0.5, 0.0, 0.03, 1.0f32)] {
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0] + x * w, at[1], at[2] + z * w], [sx * w + 0.02, 0.035, sz * w + 0.02], dark));
        }
        for k in 0..3 {
            let (x, z) = ((dice(n, k) - 0.5) * 0.55 * w, (dice(n, k + 5) - 0.5) * 0.55 * w);
            let d = w * (0.12 + 0.12 * dice(n, k + 9));
            s.add(Shape::Box, Thing::new(Kind::Plain, [at[0] + x, at[1], at[2] + z], [d, 0.05 + 0.05 * dice(n, k + 12), d * 0.8], [0.22; 3]));
        }
        if h > 1.0 && dice(n, 20) < 0.35 {
            let (x, z) = (at[0] - w * 0.25, at[2] + w * 0.22);
            s.add(Shape::Pole, Thing::new(Kind::Plain, [x, at[1] + 0.05, z], [0.13, 0.13, 0.13], rgb(120, 84, 56)));
            s.add(Shape::Cone, Thing::new(Kind::Plain, [x, at[1] + 0.18, z], [0.15, 0.06, 0.15], rgb(80, 60, 48)));
        }
        if h > 2.0 {
            let mast = 0.35 + 0.5 * dice(n, 21);
            s.add(Shape::Cone, Thing::new(Kind::Metal, [at[0], at[1], at[2]], [0.05, mast, 0.05], [0.5; 3]));
            s.add(Shape::Bush, Thing::new(Kind::Glow, [at[0], at[1] + mast - 0.02, at[2]], [0.045; 3], [1.0, 0.08, 0.05]).glow(4.0));
        }
        if b.gpu > 0.0 {
            // Searchlights: this app has the GPU draw for it.
            let a = 0.35 + b.gpu.min(1.0) * 0.9;
            s.add(Shape::Funnel, Thing::new(Kind::Beam, at, [0.5 + b.gpu * 0.9, 3.2, 0.5 + b.gpu * 0.9], [0.55, 0.8, 1.0]).glow(a));
        }
    }

    /// A glass tank on a stand; the light in it is the charge that is left.
    pub fn battery(&self, s: &mut Scene, c: Cell, hot: bool) {
        let at = self.plan.square();
        let put = |y: f32| [at[0], y, at[1]];
        let ink = if c.full < 0.15 { [1.0, 0.12, 0.05] } else if c.full < 0.35 { [1.0, 0.55, 0.08] } else { [0.16, 1.0, 0.35] };
        let steel = [0.32, 0.34, 0.38];
        s.add(Shape::Pole, Thing::new(Kind::Plain, put(0.0), [1.0, 0.05, 1.0], rgb(150, 146, 138)));
        s.add(Shape::Pole, Thing::new(Kind::Metal, put(0.05), [0.62, 0.10, 0.62], steel));
        let (lo, room) = (0.15, 1.35);
        let breath = if c.charging { 1.0 + 0.25 * (self.time * 3.0).sin() } else { 1.0 };
        s.add(Shape::Pole, Thing::new(Kind::Glow, put(lo), [0.42, room * c.full.clamp(0.02, 1.0), 0.42], ink).glow(0.9 * breath));
        for k in 0..=4 {
            let y = lo + room * k as f32 / 4.0;
            for i in 0..8 {
                let a = i as f32 / 8.0 * TAU;
                let p = [at[0] + a.cos() * 0.25, y, at[1] + a.sin() * 0.25];
                if k < 4 {
                    s.add(Shape::Box, Thing::new(Kind::Metal, p, [0.022, room / 4.0, 0.022], steel).turn(-a));
                }
                s.add(Shape::Box, Thing::new(Kind::Metal, p, [0.022, 0.02, 0.20], steel).turn(-a));
            }
        }
        s.add(Shape::Pole, Thing::new(Kind::Metal, put(lo + room), [0.60, 0.07, 0.60], steel));
        s.add(Shape::Pole, Thing::new(Kind::Metal, put(lo + room + 0.07), [0.20, 0.10, 0.20], [0.6; 3]));
        s.add(Shape::Box, Thing::new(Kind::Spot, put(0.055), [2.2, 0.002, 2.2], ink).glow((0.8 + hot as u8 as f32) * breath));
    }

    /// A flag on the roof of the app that is in front.
    pub fn flag(&self, s: &mut Scene, b: &Block) {
        let at = self.plan.lot(b.slot);
        let h = b.size().1 + if b.hall { 0.5 } else { 0.0 };
        let (x, z) = (at[0] + b.size().0 * 0.15, at[1] + b.size().0 * 0.15);
        s.add(Shape::Pole, Thing::new(Kind::Metal, [x, h, z], [0.03, 0.95, 0.03], [0.8; 3]));
        for i in 0..7 {
            let i = i as f32;
            let wave = (self.time * 4.0 - i * 0.7).sin() * 0.012 * i;
            let ink = if i as i32 % 2 == 0 { rgb(255, 64, 72) } else { rgb(240, 50, 60) };
            s.add(Shape::Box, Thing::new(Kind::Plain, [x + 0.05 + i * 0.07, h + 0.62 + wave * 0.6, z + wave], [0.072, 0.30, 0.016], ink).glow(0.35));
        }
    }

    /// A string of lights from roof to roof: two that are connected.
    pub fn string(&self, s: &mut Scene, a: V3, b: V3, ink: V3, faint: bool) {
        let far = (a[0] - b[0]).hypot(a[2] - b[2]).max(0.3);
        let n = (far / if faint { 0.16 } else { 0.085 }).ceil().min(120.0) as usize;
        for i in 0..=n {
            let k = i as f32 / n.max(1) as f32;
            let up = (0.45 + far * 0.24) * 4.0 * k * (1.0 - k);
            let at = [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k + up, a[2] + (b[2] - a[2]) * k];
            s.add(Shape::Bush, Thing::new(Kind::Glow, at, [0.042; 3], ink).glow(1.8));
        }
    }

    fn mover(&self, s: &mut Scene, m: &Mover) {
        let at = along(&m.path, m.gone);
        let (a, b) = (along(&m.path, m.gone - 0.10), along(&m.path, m.gone + 0.10));
        let turn = (b[0] - a[0]).atan2(b[1] - a[1]);
        let (sn, c) = turn.sin_cos();
        let put = |x: f32, y: f32, z: f32| [at[0] + x * c + z * sn, y, at[1] + z * c - x * sn];
        match m.who {
            Who::Truck(_) => {
                s.add(Shape::Box, Thing::new(Kind::Plain, put(0.0, 0.035, -0.04), [0.13, 0.14, 0.25], m.color).turn(turn).glow(0.10));
                s.add(Shape::Box, Thing::new(Kind::Plain, put(0.0, 0.03, 0.135), [0.12, 0.10, 0.08], [0.75; 3]).turn(turn));
                s.add(Shape::Box, Thing::new(Kind::Plain, put(0.0, 0.085, 0.16), [0.10, 0.035, 0.035], [0.02, 0.03, 0.05]).turn(turn));
                for x in [-0.04, 0.04] {
                    s.add(Shape::Box, Thing::new(Kind::Glow, put(x, 0.045, 0.177), [0.024, 0.018, 0.01], [1.0, 0.92, 0.7]).turn(turn).glow(5.0));
                    s.add(Shape::Box, Thing::new(Kind::Glow, put(x, 0.05, -0.168), [0.024, 0.014, 0.01], [1.0, 0.06, 0.03]).turn(turn).glow(3.0));
                }
                for (x, z) in [(-0.06, 0.12), (0.06, 0.12), (-0.06, -0.1), (0.06, -0.1)] {
                    s.add(Shape::Bush, Thing::new(Kind::Plain, put(x, 0.0, z), [0.03, 0.06, 0.06], [0.02; 3]).turn(turn));
                }
                s.add(Shape::Box, Thing::new(Kind::Spot, put(0.0, 0.03, 0.42), [0.34, 0.002, 0.62], [1.0, 0.85, 0.55]).turn(turn).glow(1.5 * s.look.lamps));
            }
            Who::Walker(comes) => {
                // Fades in at one door and out at the other.
                let k = (m.gone * 5.0).min(1.0).min((m.len - m.gone) * 5.0).clamp(0.05, 1.0);
                let light = if comes { [0.35, 1.0, 0.45] } else { [1.0, 0.35, 0.25] };
                for i in 0..m.many.min(3) {
                    let i = i as f32;
                    let step = (m.gone * 26.0 + i * 1.3).sin();
                    let (x, z, y) = (i * 0.09 - 0.045 * (m.many.min(3) - 1) as f32, -0.05 * i, step.abs() * 0.015);
                    let g = |sx: f32, sy: f32, sz: f32| [sx * k, sy * k, sz * k];
                    for (side, d) in [(-0.018, step), (0.018, -step)] {
                        s.add(Shape::Box, Thing::new(Kind::Plain, put(x + side, y, z + d * 0.025), g(0.024, 0.085, 0.026), rgb(40, 44, 66)).turn(turn));
                    }
                    s.add(Shape::Bush, Thing::new(Kind::Plain, put(x, y + 0.065 * k, z), g(0.085, 0.13, 0.06), m.color).turn(turn).glow(0.35));
                    s.add(Shape::Bush, Thing::new(Kind::Plain, put(x, y + 0.18 * k, z), g(0.06, 0.066, 0.06), rgb(232, 180, 140)).glow(0.12));
                }
                s.add(Shape::Box, Thing::new(Kind::Spot, put(0.0, 0.035, 0.0), [0.6, 0.002, 0.6], light).glow(1.5));
            }
        }
    }

    /// Head of a mover, for its label.
    pub fn place(&self, m: &Mover) -> V3 {
        let at = along(&m.path, m.gone);
        [at[0], 0.32, at[1]]
    }

    /// False when a tower other than `own` stands in front of this point.
    pub fn in_sight(&self, rect: Rect, at: V3, blocks: &[Block], own: Option<usize>) -> bool {
        let eye = self.camera.ray(rect, rect.center()).0;
        let way: V3 = std::array::from_fn(|i| at[i] - eye[i]);
        let far = way.iter().map(|x| x * x).sum::<f32>().sqrt();
        let ray = (eye, unit(way));
        blocks.iter().filter(|b| Some(b.slot) != own).all(|b| {
            let (p, (w, h)) = (self.plan.lot(b.slot), b.size());
            hit(ray, [p[0], 0.0, p[1]], [w, h, w]).is_none_or(|d| d > far - 0.05)
        })
    }

    /// What is under the mouse, nearest first.
    pub fn pick(&self, rect: Rect, mouse: Pos2, blocks: &[Block], homes: &[Option<Home>], depots: &[Depot]) -> Option<Pick> {
        let ray = self.camera.ray(rect, mouse);
        let towers = blocks.iter().enumerate().map(|(i, b)| {
            let (at, (w, h)) = (self.plan.lot(b.slot), b.size());
            (Pick::Tower(i), hit(ray, [at[0], 0.0, at[1]], [w, h, w]))
        });
        let homes = (0..homes.len().min(self.plan.homes.len())).filter(|i| homes[*i].is_some()).map(|i| {
            let at = self.plan.home(i);
            (Pick::Home(i), hit(ray, [at[0], 0.0, at[1]], [0.36, 0.32, 0.36]))
        });
        let depots = depots.iter().enumerate().take(4).map(|(i, d)| {
            let at = self.plan.depot(i);
            (Pick::Depot(i), hit(ray, [at[0], 0.0, at[1]], [1.06, depot_height(d) + 0.2, 0.96]))
        });
        let at = self.plan.square();
        let battery = std::iter::once((Pick::Battery, hit(ray, [at[0], 0.0, at[1]], [0.65, 1.65, 0.65])));
        towers.chain(homes).chain(depots).chain(battery).filter_map(|(p, d)| Some((p, d?))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|x| x.0)
    }
}

/// Light by the time of day, from 0 to 24 hours.
pub fn sky(hour: f32) -> Look {
    let day = Look {
        sun: unit([-0.55, 0.70, 0.45]),
        sun_strength: 1.0,
        sun_color: [1.62, 1.42, 1.12],
        ambient: [0.32, 0.44, 0.66],
        bounce: [0.20, 0.19, 0.14],
        zenith: [0.035, 0.15, 0.56],
        horizon: [0.36, 0.56, 0.86],
        fog: 0.0040,
        clouds: 0.55,
        lamps: 0.0,
    };
    let dusk = Look::dusk();
    let night = Look {
        sun: unit([0.45, 0.62, -0.50]),
        sun_strength: 0.55,
        sun_color: [0.28, 0.40, 0.68],
        ambient: [0.065, 0.095, 0.19],
        bounce: [0.040, 0.034, 0.045],
        zenith: [0.004, 0.008, 0.024],
        horizon: [0.050, 0.065, 0.130],
        fog: 0.0085,
        clouds: 0.25,
        lamps: 1.0,
    };
    let dawn = Look { sun: unit([0.75, 0.34, -0.45]), sun_color: [1.15, 0.72, 0.52], horizon: [0.50, 0.36, 0.36], zenith: [0.05, 0.11, 0.26], ..dusk };
    let marks = [(0.0, night), (5.0, night), (6.8, dawn), (9.5, day), (15.5, day), (18.2, dusk), (20.8, night), (24.0, night)];
    let i = marks.windows(2).position(|w| hour < w[1].0).unwrap_or(marks.len() - 2);
    let k = ((hour - marks[i].0) / (marks[i + 1].0 - marks[i].0)).clamp(0.0, 1.0);
    marks[i].1.mix(&marks[i + 1].1, k)
}

#[cfg(test)]
mod tests {
    use super::super::stage;
    use super::*;

    fn blocks(n: usize) -> Vec<Block<'static>> {
        (0..n)
            .map(|i| {
                let s = dice(i as u32, 70);
                Block {
                    slot: i,
                    share: (1.0 / (1.0 + i as f32 * 0.6)).max(0.004),
                    grown: 1.0,
                    packed: dice(i as u32, 71) * 0.4,
                    lit: (0..1 + (dice(i as u32, 72) * 60.0) as u32).map(|p| if dice(p, i as u32) < 0.35 { 1.0 } else { 0.0 }).collect(),
                    seed: s,
                    color: hue(dice(i as u32, 73)),
                    icon: (i < 6).then_some(i as u32),
                    name: "app",
                    gpu: if i == 1 { 0.5 } else { 0.0 },
                    warm: [0.0, 0.3, 0.0, 1.0, 0.0, 0.6][i % 6],
                    sound: i == 4,
                    hall: i == 2,
                }
            })
            .collect()
    }

    fn town() -> (Town, Vec<Block<'static>>, Vec<Option<Home>>, Vec<Depot>) {
        let mut t = Town::new(Plan::new(3, 2));
        t.camera.now = t.camera.goal;
        let homes = (0..200).map(|i| (i % 9 > 0).then(|| Home { lit: if dice(i, 80) < 0.3 { 0.8 } else { 0.0 }, seed: dice(i, 81) })).collect();
        (t, blocks(38), homes, vec![Depot { share: Some(1.0) }, Depot { share: Some(0.6) }, Depot { share: Some(0.2) }, Depot { share: None }])
    }

    #[test]
    fn a_tower_behind_another_one_is_out_of_sight() {
        let (mut t, _, _, _) = town();
        let b = |slot: usize, share: f32| Block { slot, share, grown: 1.0, packed: 0.0, lit: vec![], seed: 0.9, color: [0.5; 3], icon: None, name: "app", gpu: 0.0, warm: 0.0, sound: false, hall: false };
        // Straight from the front: the lot in the middle hides the one behind it.
        t.camera.now = Eye { target: [0.0, 0.5, 0.0], yaw: 0.0, pitch: 0.08, dist: 14.0 };
        let back = (0..49).find(|i| t.plan.lot(*i) == [0.0, -PITCH]).unwrap();
        let r = stage::screen(800.0, 600.0);
        let roof = |b: &Block, t: &Town| [t.plan.lot(b.slot)[0], b.size().1, t.plan.lot(b.slot)[1]];
        let both = [b(0, 1.0), b(back, 0.2)];
        assert!(t.in_sight(r, roof(&both[0], &t), &both, Some(0)));
        assert!(!t.in_sight(r, roof(&both[1], &t), &both, Some(back)));
        let both = [b(0, 0.2), b(back, 1.0)];
        assert!(t.in_sight(r, roof(&both[1], &t), &both, Some(back)), "taller than the one in front");
    }

    #[test]
    fn a_group_keeps_its_name_only_when_all_have_it() {
        let mut t = Town::new(Plan::new(3, 2));
        let (a, b) = (t.plan.lot(0), t.plan.lot(5));
        for _ in 0..3 {
            t.walk(a, b, true, [0.5; 3], "ps");
        }
        assert_eq!((t.movers.len(), t.movers[0].many, t.movers[0].label.as_str()), (1, 3, "ps"));
        t.walk(a, b, true, [0.5; 3], "df");
        assert_eq!((t.movers[0].many, t.movers[0].label.as_str()), (4, ""));
    }

    #[test]
    fn everything_has_its_own_place() {
        let p = Plan::new(3, 2);
        assert_eq!(p.room(), (49, 200));
        assert_eq!(p.lot(0), [0.0, 0.0]);
        // Lots keep their place when the town grows.
        let q = Plan::new(4, 2);
        assert!((0..49).all(|i| p.lot(i) == q.lot(i)));
        let all: Vec<(P2, f32)> = (0..49).map(|i| (p.lot(i), 0.5)).chain((0..200).map(|i| (p.home(i), 0.17))).chain((0..4).map(|i| (p.depot(i), 0.55))).collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                let gap = (a.0[0] - b.0[0]).abs().max((a.0[1] - b.0[1]).abs());
                assert!(gap >= a.1 + b.1, "{a:?} {b:?}");
            }
        }
        assert_eq!((Plan::rings(3), Plan::rings(26), Plan::rings(60)), (2, 3, 4));
    }

    #[test]
    fn traffic_stays_on_the_street_and_people_off_the_buildings() {
        let p = Plan::new(3, 2);
        for i in 0..49 {
            for d in 0..4 {
                for (a, b) in [(p.lot(i), p.depot(d)), (p.depot(d), p.lot(i))] {
                    for (lane, clear) in [(0.12, 0.5), (0.33, 0.48)] {
                        let r = route(a, b, lane);
                        assert_eq!((r[0], *r.last().unwrap()), (a, b));
                        let l = length(&r);
                        assert!(l < 40.0);
                        for k in 0..200 {
                            let q = along(&r, l * k as f32 / 200.0);
                            // Not through any other building.
                            for j in (0..49).filter(|j| *j != i) {
                                let c = p.lot(j);
                                assert!((q[0] - c[0]).abs().max((q[1] - c[1]).abs()) >= clear, "{i} {d} {lane}: {q:?} in {c:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_storm_of_programs_stays_a_small_crowd() {
        let mut t = Town::new(Plan::new(3, 2));
        for i in 0..1000 {
            t.walk(t.plan.lot(i % 45), t.plan.home(i % 190), i % 3 > 0, [0.5; 3], "x");
        }
        assert_eq!(t.movers.len(), CROWD);
        assert_eq!(t.movers.iter().map(|m| m.many).sum::<u32>(), 1000, "nobody is lost");
        for _ in 0..200 {
            t.step(0.05);
        }
        assert!(t.movers.is_empty(), "all have arrived");
    }

    #[test]
    fn a_click_hits_what_is_seen() {
        let (t, b, h, d) = town();
        let r = stage::screen(1000.0, 700.0);
        let top = |s: usize| {
            let (at, (_, h)) = (t.plan.lot(b[s].slot), b[s].size());
            t.camera.project(r, [at[0], h - 0.02, at[1]]).unwrap().0
        };
        assert_eq!(t.pick(r, top(0), &b, &h, &d), Some(Pick::Tower(0)));
        let at = t.plan.depot(1);
        let q = t.camera.project(r, [at[0], 0.4, at[1] + 0.48]).unwrap().0;
        assert_eq!(t.pick(r, q, &b, &h, &d), Some(Pick::Depot(1)));
        assert_eq!(t.pick(r, Pos2::new(500.0, 2.0), &b, &h, &d), None, "the sky");
    }

    #[test]
    fn a_big_town_is_quick_to_build() {
        let (mut t, _, h, d) = town();
        t.plan = Plan::new(4, 2);
        let b: Vec<Block> = blocks(60).into_iter().map(|mut b| { b.lit = vec![0.5; 34]; b }).collect();
        t.scene(sky(18.0), &b, &h, &d, None);
        let n = 50;
        let at = std::time::Instant::now();
        let mut things = 0;
        for _ in 0..n {
            things = t.scene(sky(18.0), &b, &h, &d, None).count();
        }
        let ms = at.elapsed().as_secs_f64() * 1e3 / n as f64;
        eprintln!("{things} things in {ms:.2} ms");
        // 1 ms in the app; tests are built without optimization.
        assert!(ms < 15.0, "{ms}");
    }

    #[test]
    fn pictures_of_the_town() {
        let (mut t, b, h, d) = town();
        for i in 0..14 {
            t.truck(i * 2 + 1, i % 2 == 0);
            t.walk(t.plan.lot(i), t.plan.home(i * 5), i % 3 > 0, hue(dice(i as u32, 9)), "x");
            t.step(0.25);
        }
        for i in 0..5 {
            t.balloon(t.plan.lot(i), 2.0, i % 2 == 0);
            t.step(0.35);
        }
        let mut wall = Vec::new();
        for y in 0..stage::ICON {
            for x in 0..stage::ICON {
                let on = (x as f32 - 64.0).hypot(y as f32 - 64.0) < 58.0;
                wall.extend(if on { [40, 130, 240, 255] } else { [0, 0, 0, 0] });
            }
        }
        let wall = std::sync::Arc::new(wall);
        let near = Eye { target: [0.6, 0.9, 1.2], yaw: 0.5, pitch: 0.22, dist: 7.0 };
        for (name, hour, eye) in [("dusk", 18.2, None), ("day", 12.0, None), ("night", 23.0, None), ("near", 18.6, Some(near))] {
            if std::env::var_os("DISKCLEAN_PICTURES").is_none() && name != "dusk" {
                continue;
            }
            if let Some(e) = eye {
                t.camera.now = e;
            }
            let mut s = t.scene(sky(hour), &b, &h, &d, Some(Pick::Tower(3)));
            t.battery(&mut s, Cell { full: 0.7, charging: true }, false);
            t.flag(&mut s, &b[3]);
            let roof = |i: usize| [t.plan.lot(b[i].slot)[0], b[i].size().1, t.plan.lot(b[i].slot)[1]];
            t.string(&mut s, roof(3), roof(9), [0.2, 0.9, 1.0], false);
            t.string(&mut s, roof(3), roof(20), [1.0, 0.6, 0.2], false);
            s.icons = (0..6).map(|i| (i, wall.clone())).collect();
            let Some((px, ms)) = stage::tests::picture(&s, 1400, 860) else { return };
            eprintln!("{name}: {} things, {ms:.1} ms a picture", s.count());
            stage::tests::save(name, &px, 1400, 860);
            let bright = px.chunks(4).filter(|p| p[0] > 180 && p[1] > 120).count();
            assert!(bright > 500, "{name}: lit windows, {bright}");
        }
    }
}
