//! The places of the journeys, as small models on a round table. The thing
//! that is followed glows and hops from one to the next.

use super::journey::Step;
use super::stage::{rgb, unit, Camera, Eye, Kind, Look, Scene, Shape, Thing, V3};
use super::town::dice;
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Set {
    Keys,
    Door,
    Office,
    House,
    Painter,
    Screen,
    Packing,
    Desk,
    Store,
    Asleep,
    Build,
    Work,
    Gone,
    Town,
    Pocket,
    Shelf,
}

/// Distance of the places from the middle of the table.
const RING: f32 = 5.7;
/// How far one stands to the side of a place.
const SIDE: f32 = 0.20;
pub(super) const HOME: Eye = Eye { target: [0.0, -1.1, 0.0], yaw: 0.25, pitch: 0.50, dist: 25.0 };

fn angle(i: usize, of: usize) -> f32 {
    i as f32 * TAU / of as f32
}

pub(super) fn spot(i: usize, of: usize) -> [f32; 2] {
    let (s, c) = angle(i, of).sin_cos();
    [s * RING, c * RING]
}

/// Where to look at place `i` from.
pub(super) fn eye(i: usize, of: usize) -> Eye {
    let (s, c) = angle(i, of).sin_cos();
    Eye { target: [s * (RING - 0.2), -0.10, c * (RING - 0.2)], yaw: angle(i, of) + SIDE, pitch: 0.25, dist: 9.0 }
}

fn light() -> Look {
    Look {
        sun: unit([0.45, 0.85, 0.40]),
        sun_strength: 1.0,
        sun_color: [1.05, 0.88, 0.70],
        ambient: [0.20, 0.24, 0.34],
        bounce: [0.12, 0.10, 0.08],
        zenith: [0.004, 0.006, 0.012],
        horizon: [0.003, 0.004, 0.008],
        fog: 0.006,
        clouds: 0.0,
        lamps: 1.0,
    }
}

const WOOD: V3 = [0.33, 0.17, 0.075];
const GOLD: V3 = [1.0, 0.74, 0.26];
const SKIN: V3 = [0.79, 0.45, 0.25];
const DARK: V3 = [0.02, 0.022, 0.03];

/// One place, in its own directions: x right, z to whoever looks.
struct Place<'a> {
    s: &'a mut Scene,
    at: [f32; 2],
    turn: f32,
    /// How far its work is, and the clock.
    on: f32,
    time: f32,
    awake: bool,
}

impl Place<'_> {
    fn put(&mut self, shape: Shape, mut t: Thing) {
        let (s, c) = self.turn.sin_cos();
        let [x, y, z] = t.at;
        t.at = [self.at[0] + x * c + z * s, y + 0.18, self.at[1] - x * s + z * c];
        t.turn += self.turn;
        self.s.add(shape, t);
    }

    fn cube(&mut self, at: V3, size: V3, color: V3) {
        self.put(Shape::Box, Thing::new(Kind::Plain, at, size, color));
    }

    fn metal(&mut self, shape: Shape, at: V3, size: V3, color: V3) {
        self.put(shape, Thing::new(Kind::Metal, at, size, color));
    }

    fn lamp(&mut self, shape: Shape, at: V3, size: V3, color: V3, glow: f32) {
        self.put(shape, Thing::new(Kind::Glow, at, size, color).glow(glow));
    }

    /// A person with the feet at `at`, busy or not.
    fn person(&mut self, at: V3, shirt: V3, busy: bool) {
        let [x, y, z] = at;
        let swing = if busy { (self.time * 9.0).sin() } else { 0.0 };
        for dx in [-0.09, 0.09] {
            self.put(Shape::Bush, Thing::new(Kind::Plain, [x + dx, y, z], [0.14, 0.42, 0.15], [0.05, 0.06, 0.12]));
        }
        self.put(Shape::Bush, Thing::new(Kind::Plain, [x, y + 0.32, z], [0.38, 0.52, 0.27], shirt));
        for (dx, k) in [(-0.21, 1.0f32), (0.21, -1.0)] {
            self.put(Shape::Bush, Thing::new(Kind::Plain, [x + dx, y + 0.46 + 0.07 * (swing * k).max(0.0), z + 0.10], [0.11, 0.13, 0.34], shirt.map(|c| c * 0.85)));
            self.put(Shape::Ball, Thing::new(Kind::Plain, [x + dx, y + 0.48 + 0.07 * (swing * k).max(0.0), z + 0.28], [0.10; 3], SKIN));
        }
        self.put(Shape::Ball, Thing::new(Kind::Plain, [x, y + 0.80, z], [0.29, 0.31, 0.29], SKIN));
        self.put(Shape::Bush, Thing::new(Kind::Plain, [x, y + 0.95, z - 0.03], [0.31, 0.19, 0.31], [0.07, 0.035, 0.015]));
        for dx in [-0.055, 0.055] {
            self.put(Shape::Ball, Thing::new(Kind::Plain, [x + dx, y + 0.94, z + 0.13], [0.035; 3], DARK));
        }
    }

    /// A house, `up` of it standing, `lit` of its windows on.
    fn house(&mut self, at: V3, k: f32, wall: V3, up: f32, lit: f32) {
        let [x, y, z] = at;
        let (w, h, d) = (1.7 * k, 1.35 * k * up, 1.25 * k);
        self.cube([x, y, z], [w + 0.08 * k, 0.05, d + 0.08 * k], [0.35, 0.33, 0.30]);
        if up <= 0.0 {
            return;
        }
        self.cube([x, y, z], [w, h, d], wall);
        for row in 0..2 {
            for col in 0..3 {
                let n = row * 3 + col;
                if row == 0 && col == 1 {
                    continue;
                }
                let (wx, wy) = ((col as f32 - 1.0) * 0.52 * k, (0.28 + 0.58 * row as f32) * k);
                if wy + 0.34 * k > h {
                    continue;
                }
                let on = (lit * 6.0 - n as f32).clamp(0.0, 1.0);
                self.cube([x + wx, y + wy - 0.03 * k, z + d / 2.0], [0.36 * k, 0.40 * k, 0.05 * k], [0.75, 0.72, 0.66]);
                self.lamp(Shape::Box, [x + wx, y + wy, z + d / 2.0 + 0.015 * k], [0.28 * k, 0.33 * k, 0.05 * k], [1.0, 0.72, 0.34], 0.03 + 1.7 * on);
            }
        }
        self.cube([x, y, z + d / 2.0], [0.36 * k, (0.62 * k).min(h), 0.06 * k], WOOD);
        self.metal(Shape::Ball, [x + 0.11 * k, y + 0.28 * k, z + d / 2.0 + 0.04 * k], [0.05 * k; 3], GOLD);
        if up >= 1.0 {
            self.put(Shape::Roof, Thing::new(Kind::Tiles, [x, y + h, z], [w + 0.22 * k, 0.70 * k, d + 0.24 * k], [0.36, 0.09, 0.05]));
            self.cube([x + 0.5 * k, y + h + 0.1 * k, z - 0.2 * k], [0.2 * k, 0.66 * k, 0.2 * k], [0.28, 0.12, 0.08]);
        }
        if lit > 0.0 {
            self.lit([x, 0.02, z + d / 2.0 + 0.4 * k], 2.0 * k, [1.0, 0.68, 0.34], 0.6 * lit);
        }
    }

    /// Light on the ground.
    fn lit(&mut self, at: V3, wide: f32, color: V3, glow: f32) {
        self.put(Shape::Box, Thing::new(Kind::Spot, at, [wide, 0.002, wide], color).glow(glow));
    }

    /// A box with a file in it.
    fn crate_(&mut self, at: V3, k: f32) {
        let [x, y, z] = at;
        self.put(Shape::Box, Thing::new(Kind::Plain, at, [0.62 * k, 0.46 * k, 0.5 * k], [0.55, 0.30, 0.12]).glow(0.12));
        self.cube([x, y, z], [0.63 * k, 0.465 * k, 0.10 * k], [0.8, 0.62, 0.34]);
        self.put(Shape::Box, Thing::new(Kind::Glow, [x - 0.12 * k, y + 0.14 * k, z + 0.25 * k], [0.24 * k, 0.17 * k, 0.012], [1.0, 0.95, 0.85]).glow(0.5));
    }

    fn laptop(&mut self, at: V3, k: f32, on: bool) {
        let [x, y, z] = at;
        self.metal(Shape::Box, [x, y, z], [2.3 * k, 0.09 * k, 1.5 * k], [0.55, 0.56, 0.60]);
        self.cube([x, y + 0.085 * k, z - 0.18 * k], [2.0 * k, 0.012, 0.75 * k], DARK);
        self.cube([x, y + 0.085 * k, z + 0.48 * k], [0.8 * k, 0.012, 0.42 * k], [0.32, 0.33, 0.36]);
        self.metal(Shape::Box, [x, y + 0.06 * k, z - 0.76 * k], [2.3 * k, 1.5 * k, 0.06 * k], [0.55, 0.56, 0.60]);
        self.cube([x, y + 0.12 * k, z - 0.735 * k], [2.2 * k, 1.38 * k, 0.05 * k], DARK);
        if on {
            self.put(Shape::Box, Thing::new(Kind::Picture, [x, y + 0.16 * k, z - 0.725 * k], [2.1 * k, 1.28 * k, 0.05 * k], [0.02; 3]));
            self.lit([x, y + 0.12 * k, z + 0.2 * k], 2.4 * k, [0.45, 0.6, 1.0], 0.35);
        }
    }

    /// The warehouse, its door open.
    fn warehouse(&mut self) {
        let teal = [0.03, 0.30, 0.24];
        self.cube([0.0, 0.0, -0.35], [2.7, 1.35, 1.5], teal);
        for k in 0..13 {
            let x = k as f32 * 0.21 - 1.26;
            // None in front of the door.
            let (deep, z) = if x.abs() < 0.8 { (1.48, -0.38) } else { (1.54, -0.35) };
            self.cube([x, 0.0, z], [0.05, 1.34, deep], teal.map(|c| c * 1.35));
        }
        for k in 0..3 {
            self.metal(Shape::Roof, [0.0, 1.35, -0.85 + 0.5 * k as f32], [2.8, 0.30, 0.5], teal.map(|c| c * 0.8));
        }
        self.cube([0.0, 0.0, 0.375], [1.5, 1.02, 0.06], [0.6, 0.58, 0.5]);
        self.lamp(Shape::Box, [0.0, 0.0, 0.40], [1.34, 0.94, 0.03], [1.0, 0.62, 0.26], 0.55);
        // Shelves with what is already there.
        for k in 0..12u32 {
            let (x, y) = ((k % 6) as f32 * 0.21 - 0.53, (k / 6) as f32 * 0.42 + 0.06);
            self.cube([x, y, 0.42], [0.15, 0.2 + 0.1 * dice(k, 3), 0.02], [0.25, 0.12, 0.05]);
        }
    }

    fn draw(&mut self, set: Set) {
        let (on, t) = (self.on, self.time);
        let work = self.awake && on > 0.0;
        match set {
            Set::Keys => {
                self.metal(Shape::Box, [0.0, 0.0, 0.0], [3.5, 0.14, 1.75], [0.55, 0.56, 0.60]);
                self.cube([0.0, 0.135, 0.0], [3.3, 0.02, 1.55], DARK);
                for row in 0..4 {
                    for col in 0..11 {
                        let x = (col as f32 - 5.0) * 0.285 + [0.0, 0.05, 0.09, 0.0][row];
                        if x.abs() > 1.52 {
                            continue;
                        }
                        self.cube([x, 0.15, row as f32 * 0.29 - 0.60], [0.245, 0.09, 0.245], [0.055, 0.06, 0.075]);
                    }
                }
                for x in [-1.42, -1.13, -0.84, 0.84, 1.13, 1.42] {
                    self.cube([x, 0.15, 0.56], [0.245, 0.09, 0.245], [0.055, 0.06, 0.075]);
                }
                // The space bar goes down at once: this is the answer to the press.
                let down = on > 0.0 && on < 0.75;
                let y = if down { 0.10 } else { 0.15 };
                self.put(Shape::Box, Thing::new(Kind::Plain, [0.0, y, 0.56], [1.40, 0.09, 0.245], if on > 0.0 { GOLD } else { [0.10, 0.11, 0.14] }).glow(if on > 0.0 { 1.4 } else { 0.0 }));
                if on > 0.0 {
                    self.lit([0.0, 0.17, 0.56], 1.9, GOLD, 0.9);
                }
                let up = if down { 0.0 } else { 0.55 };
                // A finger that comes out of a sleeve.
                let tip = y + 0.09 + up;
                self.put(Shape::Ball, Thing::new(Kind::Plain, [0.0, tip, 0.58], [0.36, 0.40, 0.36], SKIN));
                self.put(Shape::Pole, Thing::new(Kind::Plain, [0.0, tip + 0.20, 0.58], [0.36, 0.85, 0.36], SKIN));
                self.put(Shape::Ball, Thing::new(Kind::Plain, [0.0, tip + 0.52, 0.58], [0.385, 0.22, 0.385], SKIN));
                self.put(Shape::Pole, Thing::new(Kind::Plain, [0.0, tip + 1.0, 0.58], [0.56, 0.7, 0.56], [0.60, 0.13, 0.10]));
                self.put(Shape::Pole, Thing::new(Kind::Plain, [0.0, tip + 0.96, 0.58], [0.60, 0.10, 0.60], [0.85, 0.82, 0.76]));
                self.put(Shape::Ball, Thing::new(Kind::Plain, [0.0, tip + 0.08, 0.735], [0.20, 0.26, 0.06], [0.95, 0.66, 0.58]));
            }
            Set::Door => {
                self.metal(Shape::Box, [0.0, 0.0, 0.0], [3.3, 0.10, 2.3], [0.34, 0.36, 0.40]);
                for k in 0..15 {
                    self.metal(Shape::Box, [k as f32 * 0.22 - 1.54, 0.0, 1.2], [0.10, 0.04, 0.2], rgb(230, 180, 90));
                }
                self.put(Shape::Box, Thing::new(Kind::Chip, [0.0, 0.10, -0.45], [2.9, 0.20, 1.2], [0.10, 0.42, 1.0]).a([on * 0.9, 9.0, 0.0, 0.3]));
                // Frame, light behind it, and the door on its hinge.
                self.cube([0.0, 0.10, 0.45], [1.24, 1.72, 0.16], [0.6, 0.55, 0.48]);
                self.lamp(Shape::Box, [0.0, 0.10, 0.50], [0.98, 1.58, 0.10], [1.0, 0.75, 0.4], 0.1 + 1.2 * on);
                let open = 1.25 * ((on - 0.55) / 0.45).clamp(0.0, 1.0);
                let (sn, cs) = open.sin_cos();
                let hinge = |s: f32, y: f32, out: f32| [-0.48 + s * cs + out * sn, y, 0.58 + s * sn * 1.0 + out * cs];
                self.put(Shape::Box, Thing::new(Kind::Plain, hinge(0.48, 0.10, 0.0), [0.96, 1.56, 0.07], WOOD).turn(-open));
                for y in [0.28, 0.98] {
                    self.put(Shape::Box, Thing::new(Kind::Plain, hinge(0.48, y, 0.03), [0.66, 0.52, 0.03], WOOD.map(|c| c * 1.5)).turn(-open));
                }
                self.metal(Shape::Ball, hinge(0.84, 0.80, 0.09), [0.10; 3], GOLD);
                if self.awake && on < 0.6 {
                    for k in 0..3 {
                        let a = (on * 5.0 - k as f32).clamp(0.0, 1.0);
                        if a > 0.0 && a < 1.0 {
                            self.put(Shape::Box, Thing::new(Kind::Ring, [0.0, 0.11, 1.0], [3.4, 0.002, 3.4], GOLD).glow(2.2).a([a, 0.0, 0.0, 0.0]));
                        }
                    }
                }
                self.lit([0.0, 0.11, 1.0], 1.8, [1.0, 0.7, 0.35], on);
            }
            Set::Office => {
                let stone = rgb(214, 206, 190);
                for (k, y) in [(1.0, 0.0), (0.94, 0.09), (0.88, 0.18)] {
                    self.cube([0.0, y, -0.4], [3.1 * k, 0.09, 1.9 * k], stone);
                }
                self.cube([0.0, 0.27, -0.55], [2.3, 1.15, 1.1], stone.map(|c| c * 0.8));
                self.lamp(Shape::Box, [0.0, 0.27, 0.0], [0.62, 0.86, 0.04], [1.0, 0.7, 0.34], 0.15 + 1.2 * on);
                for k in 0..6 {
                    let x = (k as f32 - 2.5) * 0.46;
                    self.put(Shape::Pole, Thing::new(Kind::Plain, [x, 0.27, 0.22], [0.17, 1.15, 0.17], stone));
                    self.cube([x, 0.27, 0.22], [0.23, 0.05, 0.23], stone);
                }
                self.cube([0.0, 1.42, -0.32], [2.75, 0.15, 1.55], stone);
                self.put(Shape::Roof, Thing::new(Kind::Plain, [0.0, 1.57, -0.32], [2.75, 0.30, 1.55], stone.map(|c| c * 0.9)));
                self.metal(Shape::Ball, [0.0, 1.45, -0.45], [1.05, 1.05, 1.05], rgb(90, 170, 150));
                // Someone who hands the letter on.
                self.person([-0.95 + 1.6 * on, 0.0, 0.95], [0.10, 0.30, 0.62], work && on < 1.0);
                if on > 0.0 {
                    let x = -0.95 + 1.6 * on;
                    self.put(Shape::Box, Thing::new(Kind::Plain, [x, 0.46, 1.30], [0.42, 0.28, 0.03], [0.95, 0.92, 0.85]).glow(0.6));
                    self.put(Shape::Bush, Thing::new(Kind::Glow, [x, 0.55, 1.31], [0.09, 0.09, 0.04], [1.0, 0.12, 0.08]).glow(1.0));
                }
            }
            Set::House | Set::Packing => {
                self.house([0.0, 0.0, -0.45], 1.12, [0.10, 0.30, 0.66], 1.0, on);
                self.person([0.95, 0.0, 0.85], [0.60, 0.13, 0.10], work);
                if set == Set::Packing {
                    self.crate_([0.1, 0.0, 0.95], 0.6 + 0.4 * on);
                    for k in 0..4 {
                        let p = (on * 4.0 - k as f32).clamp(0.0, 1.0);
                        if p < 1.0 {
                            self.put(Shape::Box, Thing::new(Kind::Plain, [0.1, 0.5 + 0.75 * (1.0 - p) + 0.12 * k as f32, 0.95], [0.34, 0.03, 0.26], [0.9, 0.9, 0.95]).turn(0.4 * k as f32).glow(0.4));
                        }
                    }
                }
            }
            Set::Painter => {
                for x in [-0.85, 0.85] {
                    self.cube([x, 0.0, -0.15], [0.09, 2.0, 0.09], WOOD);
                }
                self.cube([0.0, 0.42, -0.02], [2.2, 0.07, 0.2], WOOD);
                self.cube([0.0, 0.49, -0.06], [2.05, 1.42, 0.06], [0.88, 0.87, 0.82]);
                let colors = [[1.0, 0.16, 0.10], [1.0, 0.62, 0.06], [0.16, 0.75, 0.22], [0.05, 0.62, 0.80], [0.12, 0.28, 0.95], [0.62, 0.18, 0.85]];
                for k in 0..54 {
                    if (k as f32) < on * 54.0 {
                        let (col, row) = (k % 9, k / 9);
                        let c = colors[(col + row * 2) % 6];
                        self.put(Shape::Box, Thing::new(Kind::Plain, [col as f32 * 0.22 - 0.88, 1.66 - row as f32 * 0.22, -0.03], [0.205, 0.205, 0.03], c).glow(0.55));
                    }
                }
                let k = (on * 54.0) as usize;
                let x = (k % 9) as f32 * 0.09 - 0.2;
                self.person([1.35 + x * 0.4, 0.0, 0.55], [0.9, 0.88, 0.82], work && on < 1.0);
                self.put(Shape::Bush, Thing::new(Kind::Plain, [1.35 + x * 0.4, 1.02, 0.5], [0.42, 0.13, 0.40], [0.5, 0.05, 0.08]));
                for (k, c) in colors.iter().enumerate() {
                    self.put(Shape::Pole, Thing::new(Kind::Plain, [k as f32 * 0.26 - 1.1, 0.0, 0.95], [0.18, 0.18, 0.18], [0.5, 0.5, 0.52]));
                    self.put(Shape::Pole, Thing::new(Kind::Glow, [k as f32 * 0.26 - 1.1, 0.18, 0.95], [0.15, 0.01, 0.15], *c).glow(0.7));
                }
            }
            Set::Screen => {
                self.metal(Shape::Box, [0.0, 0.0, -0.1], [1.3, 0.06, 0.8], [0.55; 3]);
                self.metal(Shape::Box, [0.0, 0.06, -0.25], [0.26, 0.6, 0.08], [0.55; 3]);
                self.cube([0.0, 0.38, -0.12], [3.0, 1.85, 0.10], DARK);
                if on > 0.0 {
                    self.put(Shape::Box, Thing::new(Kind::Picture, [0.0, 0.43, -0.09], [2.88, 1.75, 0.10], [0.02; 3]).a([on, 0.0, 0.0, 0.0]));
                    self.lit([0.0, 0.02, 0.9], 3.4, [0.5, 0.65, 1.0], on);
                }
            }
            Set::Desk => {
                self.cube([0.0, 0.72, -0.1], [3.1, 0.10, 1.5], [0.42, 0.22, 0.10]);
                for (x, z) in [(-1.4, -0.7), (1.4, -0.7), (-1.4, 0.5), (1.4, 0.5)] {
                    self.cube([x, 0.0, z], [0.12, 0.72, 0.12], WOOD);
                }
                // Memory sticks on the desk, one after the other lit.
                for k in 0..7 {
                    let x = k as f32 * 0.26 - 1.2;
                    let lit = (on * 7.0 - k as f32).clamp(0.0, 1.0);
                    self.cube([x, 0.82, -0.25], [0.07, 0.62, 0.95], [0.02, 0.07, 0.10]);
                    for j in 0..3 {
                        self.lamp(Shape::Box, [x, 0.92, -0.55 + 0.3 * j as f32], [0.13, 0.42, 0.22], [0.06, 0.40, 0.85], 0.05 + 1.1 * lit);
                    }
                }
                if on > 0.0 {
                    self.crate_([1.05, 0.82, 0.15], 0.9);
                    self.lit([0.0, 0.83, 0.0], 2.6, [0.3, 0.6, 1.0], 0.5 * on);
                }
            }
            Set::Store => {
                self.warehouse();
                if on > 0.0 {
                    self.crate_([0.0, 0.0, 1.25 - 0.75 * on], 1.0 - 0.15 * on);
                }
                let ink = if on >= 1.0 { [0.15, 1.0, 0.35] } else { [1.0, 0.45, 0.08] };
                self.lamp(Shape::Bush, [0.95, 0.95, 0.45], [0.16; 3], ink, if on > 0.0 { 3.0 } else { 0.1 });
                self.lit([0.0, 0.02, 1.0], 2.4, [1.0, 0.7, 0.35], 0.4 + 0.5 * on);
            }
            Set::Asleep => {
                self.laptop([-0.7, 0.0, 0.0], 1.0, on < 0.5);
                self.crate_([1.15, 0.0, 0.45], 1.2);
                self.lamp(Shape::Bush, [1.15, 0.72, 0.45], [0.18; 3], [0.15, 1.0, 0.35], 3.0 * on);
                self.lit([1.15, 0.02, 0.5], 2.0, [0.2, 1.0, 0.4], 0.7 * on);
            }
            Set::Build => {
                self.house([0.0, 0.0, -0.3], 1.0, [0.62, 0.42, 0.10], if on >= 0.98 { 1.0 } else { on * 0.98 }, if on >= 0.98 { 0.3 } else { 0.0 });
                // A crane that puts it there.
                self.metal(Shape::Box, [1.45, 0.0, -0.3], [0.14, 2.5, 0.14], [0.95, 0.62, 0.06]);
                self.metal(Shape::Box, [0.55, 2.5, -0.3], [2.4, 0.11, 0.12], [0.95, 0.62, 0.06]);
                if on < 0.98 {
                    let h = 1.35 * on + 0.35;
                    self.cube([0.0, h + 0.2, -0.3], [0.02, 2.3 - h, 0.02], DARK);
                    self.cube([0.0, h, -0.3], [0.8, 0.22, 0.6], [0.62, 0.42, 0.10]);
                }
                self.person([-1.15, 0.0, 0.7], [0.95, 0.50, 0.05], work && on < 1.0);
                self.put(Shape::Bush, Thing::new(Kind::Plain, [-1.15, 1.0, 0.7], [0.35, 0.18, 0.35], [1.0, 0.72, 0.05]));
            }
            Set::Work => {
                self.house([-0.75, 0.0, -0.6], 0.8, [0.62, 0.42, 0.10], 1.0, if on > 0.0 { 1.0 } else { 0.0 });
                self.cube([0.85, 0.62, 0.35], [1.3, 0.07, 0.7], [0.42, 0.22, 0.10]);
                for (x, z) in [(0.28, 0.08), (1.42, 0.08), (0.28, 0.62), (1.42, 0.62)] {
                    self.cube([x, 0.0, z], [0.07, 0.62, 0.07], WOOD);
                }
                self.put(Shape::Box, Thing::new(Kind::Chip, [0.85, 0.69, 0.42], [0.8, 0.10, 0.42], [0.08, 0.95, 0.55]).a([on, 6.0, 0.0, 0.4]));
                self.person([0.85, 0.12, -0.18], [0.62, 0.42, 0.10], work);
                if work {
                    for k in 0..6 {
                        let p = (t * 1.4 + dice(k, 2)).fract();
                        let a = dice(k, 5) * TAU;
                        self.lamp(Shape::Bush, [0.85 + a.cos() * 0.5 * p, 0.85 + 0.8 * p - 0.7 * p * p, 0.42 + a.sin() * 0.4 * p], [0.05 * (1.0 - p); 3], GOLD, 4.0);
                    }
                }
            }
            Set::Gone => {
                self.house([0.0, 0.0, -0.3], 1.0, [0.62, 0.42, 0.10], if on <= 0.02 { 1.0 } else { (1.0 - on) * 0.98 }, 0.0);
                if on > 0.0 && on < 1.0 {
                    self.put(Shape::Box, Thing::new(Kind::Ring, [0.0, 0.03, -0.3], [4.2, 0.002, 4.2], [0.8, 0.85, 1.0]).glow(1.2).a([on, 0.0, 0.0, 0.0]));
                }
                self.person([0.9 + 1.1 * on, 0.0, 0.8], [0.62, 0.42, 0.10], false);
                self.cube([-1.2, 0.0, 0.8], [0.07, 0.75, 0.07], WOOD);
                self.cube([-1.2, 0.55, 0.84], [0.75, 0.42, 0.04], if on >= 1.0 { [0.10, 0.45, 0.16] } else { [0.5, 0.45, 0.4] });
            }
            Set::Town => {
                for k in 0..9u32 {
                    let (x, z) = ((k % 3) as f32 * 1.05 - 1.05, (k / 3) as f32 * 0.85 - 0.95);
                    let h = 0.5 + 1.3 * dice(k, 4) * if k < 6 { 1.0 } else { 0.4 };
                    self.cube([x, 0.0, z], [0.6, h, 0.5], super::town::hue(dice(k, 9)).map(|c| c * 0.7));
                    for j in 0..(h / 0.17) as u32 {
                        for i in 0..3 {
                            let lit = dice(k * 40 + j * 3 + i, 1) < 0.25 + 0.5 * on;
                            self.lamp(Shape::Box, [x + (i as f32 - 1.0) * 0.17, 0.06 + j as f32 * 0.17, z + 0.25], [0.10, 0.09, 0.012], [1.0, 0.74, 0.36], if lit { 1.6 } else { 0.03 });
                        }
                    }
                }
                self.lit([0.0, 0.02, 0.9], 3.4, [1.0, 0.7, 0.38], 0.7 * on);
            }
            Set::Pocket => {
                self.put(Shape::Box, Thing::new(Kind::Chip, [0.0, 0.0, 0.0], [2.6, 0.18, 1.9], [0.10, 0.42, 1.0]).a([0.3 + 0.6 * on, 9.0, 0.0, 0.2]));
                self.person([0.0, 0.18, 0.1], [0.10, 0.30, 0.66], work && on < 1.0);
                self.cube([0.0, 0.52, 0.27], [0.22, 0.20, 0.06], [0.05, 0.16, 0.40]);
                if on > 0.0 {
                    self.lamp(Shape::Pole, [0.05, 0.62 + 0.75 * on, 0.32], [0.07, 0.34, 0.07], GOLD, 2.2);
                    self.lit([0.0, 0.19, 0.4], 1.6, GOLD, on);
                }
            }
            Set::Shelf => {
                self.put(Shape::Box, Thing::new(Kind::Chip, [0.0, 0.0, 0.0], [3.0, 0.14, 1.9], [0.10, 0.42, 1.0]).a([0.2 + 0.4 * on, 9.0, 0.0, 0.6]));
                for y in 0..4 {
                    self.cube([-0.35, 0.14 + 0.46 * y as f32, -0.45], [2.1, 0.06, 0.45], WOOD);
                }
                for x in [-1.4, 0.70] {
                    self.cube([x, 0.14, -0.45], [0.06, 1.44, 0.45], WOOD);
                }
                for k in 0..27u32 {
                    let (x, y) = ((k % 9) as f32 * 0.22 - 1.23, 0.20 + (k / 9) as f32 * 0.46);
                    let pick = k == 14 && on > 0.0;
                    self.put(Shape::Box, Thing::new(Kind::Plain, [x, y, -0.42 + if pick { 0.4 * on } else { 0.0 }], [0.14, 0.26 + 0.1 * dice(k, 2), 0.3], if pick { GOLD } else { super::town::hue(dice(k, 7)).map(|c| c * 0.7) }).glow(if pick { 1.8 } else { 0.0 }));
                }
                self.person([1.15 - 1.1 * on, 0.14, 0.45], [0.10, 0.30, 0.66], work && on < 1.0);
            }
        }
    }
}

/// The table with all places. `go`: the place the message is on its way to,
/// and how far it came.
/// `face`: the direction all places turn their front to, as a camera's yaw.
pub(super) fn scene(camera: Camera, steps: &[Step], on: &[f32], go: Option<(usize, f32)>, face: f32, time: f32) -> Scene {
    let mut s = Scene::new(light(), camera);
    s.time = time;
    s.indoor = true;
    let n = steps.len();
    let here = go.map(|g| g.0);
    s.focus = here.map_or(([0.0, 0.5, 0.0], 9.5), |i| {
        let p = spot(i, n);
        ([p[0] * 0.9, 0.6, p[1] * 0.9], 6.0)
    });
    s.add(Shape::Box, Thing::new(Kind::Floor, [0.0, -0.5, 0.0], [90.0, 0.1, 90.0], rgb(96, 70, 50)));
    // The table: wood, grass, and a road all around.
    s.add(Shape::Pole, Thing::new(Kind::Plain, [0.0, -0.4, 0.0], [17.2, 0.36, 17.2], WOOD));
    s.add(Shape::Pole, Thing::new(Kind::Leaves, [0.0, -0.04, 0.0], [16.7, 0.05, 16.7], rgb(74, 112, 58)));
    let many = 96;
    let step = TAU / many as f32;
    for k in 0..many {
        let a = k as f32 * step;
        let (sn, cs) = a.sin_cos();
        s.add(Shape::Box, Thing::new(Kind::Plain, [sn * RING, 0.0, cs * RING], [RING * step * 1.09, 0.03, 0.85], [0.05, 0.053, 0.062]).turn(a));
        // Done as far as the message came.
        let far = go.map_or(-1.0, |(i, t)| if i == 0 { 0.0 } else { (i as f32 - 1.0 + ease(t)) * TAU / n as f32 });
        let hot = a <= far + 0.01;
        if k % 2 == 0 {
            s.add(Shape::Box, Thing::new(Kind::Glow, [sn * RING, 0.032, cs * RING], [RING * step * 0.9, 0.006, 0.06], if hot { GOLD } else { [0.4, 0.42, 0.46] }).turn(a).glow(if hot { 2.2 } else { 0.35 }));
        }
    }
    // Trees between the places, and the Mac in the middle.
    for k in 0..46u32 {
        let (a, r) = (dice(k, 21) * TAU, 1.9 + 6.2 * dice(k, 22).sqrt());
        let near = (0..n).any(|i| {
            let d = (a - angle(i, n) + TAU * 1.5) % TAU - TAU / 2.0;
            d.abs() * r < 2.35 && r > 3.4
        });
        if near || (r - RING).abs() < 0.8 || r < 2.6 {
            continue;
        }
        let (x, z, h) = (a.sin() * r, a.cos() * r, 0.5 + 0.5 * dice(k, 23));
        let green = [0.05 + 0.05 * dice(k, 24), 0.20 + 0.08 * dice(k, 25), 0.05];
        s.add(Shape::Bush, Thing::new(Kind::Plain, [x, 0.0, z], [h * 0.14, h * 0.6, h * 0.14], WOOD));
        for f in 0..3 {
            let f = f as f32;
            s.add(Shape::Cone, Thing::new(Kind::Leaves, [x, h * (0.25 + 0.27 * f), z], [h * (0.66 - 0.15 * f), h * 0.5, h * (0.66 - 0.15 * f)], green));
        }
    }
    let yaw = camera.now.yaw;
    Place { s: &mut s, at: [0.0, 0.0], turn: yaw, on: 0.0, time, awake: false }.laptop([0.0, -0.17, 0.0], 1.0, true);
    for (i, st) in steps.iter().enumerate() {
        let at = spot(i, n);
        let mine = here == Some(i);
        let ink = if mine { GOLD } else { [0.3, 0.31, 0.34] };
        s.add(Shape::Pole, Thing::new(Kind::Plain, [at[0], 0.0, at[1]], [4.3, 0.12, 4.3], ink).glow(if mine { 0.8 } else { 0.0 }));
        s.add(Shape::Pole, Thing::new(Kind::Plain, [at[0], 0.0, at[1]], [4.15, 0.18, 4.15], rgb(150, 146, 138)));
        if mine {
            s.add(Shape::Funnel, Thing::new(Kind::Beam, [at[0], 0.2, at[1]], [4.6, 6.0, 4.6], [1.0, 0.85, 0.6]).glow(0.10));
            s.add(Shape::Box, Thing::new(Kind::Spot, [at[0], 0.185, at[1]], [5.0, 0.002, 5.0], [1.0, 0.85, 0.6]).glow(0.45));
        }
        Place { s: &mut s, at, turn: face - SIDE, on: on[i], time, awake: mine }.draw(st.set);
    }
    if let Some((i, t)) = go.filter(|g| g.1 < 1.0 && g.0 > 0) {
        for k in 0..9 {
            let t = ease((t - k as f32 * 0.022).max(0.0));
            let a = (i as f32 - 1.0 + t) * TAU / n as f32;
            let r = RING + 1.5 * (t * TAU / 2.0).sin();
            let at = [a.sin() * r, 0.9 + 1.0 * (t * TAU / 2.0).sin(), a.cos() * r];
            let size = 0.42 * (1.0 - k as f32 * 0.09);
            s.add(Shape::Ball, Thing::new(Kind::Glow, at, [size; 3], GOLD).glow(4.0 - 0.4 * k as f32));
            if k == 0 {
                s.add(Shape::Box, Thing::new(Kind::Spot, [at[0], 0.19, at[2]], [2.4, 0.002, 2.4], GOLD).glow(1.2));
            }
        }
    }
    s
}

fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::super::{journey, stage};
    use super::*;

    #[test]
    fn places_do_not_touch() {
        for (tale, _) in journey::TALES {
            let n = tale.steps().len();
            let (a, b) = (spot(0, n), spot(1, n));
            assert!((a[0] - b[0]).hypot(a[1] - b[1]) > 4.4, "{tale:?}");
        }
    }

    #[test]
    fn pictures_of_the_journeys() {
        let mut camera = Camera::new(HOME, HOME, 3.0, 40.0, 8.0);
        for (tale, _) in journey::TALES {
            let steps = tale.steps();
            let n = steps.len();
            for i in 0..=n {
                // All of them only when somebody wants to look.
                if i % n != 0 && std::env::var_os("DISKCLEAN_PICTURES").is_none() {
                    continue;
                }
                camera.now = if i == n { HOME } else { eye(i, n) };
                let on: Vec<f32> = (0..n).map(|k| if k < i { 1.0 } else if k == i { 0.6 } else { 0.0 }).collect();
                let s = scene(camera, steps, &on, (i < n).then_some((i, 1.0)), camera.now.yaw, 2.2);
                let Some((px, ms)) = stage::tests::picture(&s, 700, 520) else { return };
                stage::tests::save(&format!("tale-{tale:?}-{i}"), &px, 700, 520);
                assert!(px.chunks(4).filter(|p| p[0] > 120).count() > 3000, "{tale:?} {i}");
                if i == n {
                    eprintln!("{tale:?}: {} things, {ms:.1} ms a picture", s.count());
                }
            }
        }
    }
}
