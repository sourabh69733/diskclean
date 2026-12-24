//! The 3D stage: boxes, balls and cones with sunlight, shadows, glow and
//! haze, drawn by the GPU. The views fill a `Scene` with what they counted;
//! this file knows nothing about processes.

use eframe::{egui, egui_wgpu, wgpu};
use egui::{pos2, vec2, Pos2, Rect};
use std::sync::Arc;

pub type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}

/// Columns, as the GPU wants them.
type M4 = [[f32; 4]; 4];

fn mul(a: M4, b: M4) -> M4 {
    std::array::from_fn(|c| std::array::from_fn(|r| (0..4).map(|k| a[k][r] * b[c][k]).sum()))
}

fn look(eye: V3, right: V3, up: V3, fwd: V3) -> M4 {
    [
        [right[0], up[0], -fwd[0], 0.0],
        [right[1], up[1], -fwd[1], 0.0],
        [right[2], up[2], -fwd[2], 0.0],
        [-dot(right, eye), -dot(up, eye), dot(fwd, eye), 1.0],
    ]
}

/// What a thing is made of; the numbers are `kind` in stage.wgsl.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain = 0,
    Tower = 1,
    Town = 2,
    Glow = 3,
    House = 4,
    Tiles = 5,
    Leaves = 6,
    Warehouse = 8,
    Board = 9,
    Floor = 16,
    Chip = 10,
    Picture = 11,
    Metal = 12,
    /// A street lamp: as bright as `Look::lamps`.
    Lamp = 13,
    Water = 14,
    Balloon = 15,
    // See-through from here.
    Beam = 20,
    Shadow = 21,
    Ring = 22,
    Spot = 23,
    Ribbon = 24,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    Box,
    Pole,
    Cone,
    Ball,
    /// A gabled roof; the ridge runs along x.
    Roof,
    /// An open cone that widens upwards.
    Funnel,
    /// A ball with few corners, for things that are many or small.
    Bush,
}
const SHAPES: usize = 7;

/// One thing on the stage. Standing at `at` (middle of its floor).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Thing {
    pub at: V3,
    pub turn: f32,
    pub size: V3,
    kind: f32,
    pub color: V3,
    pub glow: f32,
    pub a: [f32; 4],
    pub b: [f32; 4],
}

impl Thing {
    pub fn new(kind: Kind, at: V3, size: V3, color: V3) -> Thing {
        Thing { at, turn: 0.0, size, kind: kind as u32 as f32, color, glow: 0.0, a: [0.0; 4], b: [0.0; 4] }
    }
    pub fn glow(mut self, g: f32) -> Thing {
        self.glow = g;
        self
    }
    pub fn turn(mut self, t: f32) -> Thing {
        self.turn = t;
        self
    }
    pub fn a(mut self, a: [f32; 4]) -> Thing {
        self.a = a;
        self
    }
    pub fn b(mut self, b: [f32; 4]) -> Thing {
        self.b = b;
        self
    }
}

/// sRGB to the linear colors the light works with.
pub fn rgb(r: u8, g: u8, b: u8) -> V3 {
    [r, g, b].map(|c| (c as f32 / 255.0).powf(2.2))
}

/// Light and air.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub sun: V3,
    pub sun_strength: f32,
    pub sun_color: V3,
    pub ambient: V3,
    pub bounce: V3,
    pub zenith: V3,
    pub horizon: V3,
    pub fog: f32,
    pub clouds: f32,
    /// How bright the street lamps are, 0 to 1.
    pub lamps: f32,
}

impl Look {
    /// The hotter the Mac, the redder the air; macOS has four steps.
    pub fn warm(&mut self, heat: u8) {
        let k = heat.min(3) as f32 / 3.0;
        let red = [0.85, 0.22, 0.06];
        for i in 0..3 {
            self.horizon[i] += (red[i] * (0.25 + self.horizon[0].min(0.6)) - self.horizon[i]) * k * 0.8;
        }
        self.fog *= 1.0 + 0.6 * k;
    }

    pub fn mix(&self, o: &Look, k: f32) -> Look {
        let m = |a: f32, b: f32| a + (b - a) * k;
        let v = |a: V3, b: V3| std::array::from_fn(|i| m(a[i], b[i]));
        Look {
            sun: unit(v(self.sun, o.sun)),
            sun_strength: m(self.sun_strength, o.sun_strength),
            sun_color: v(self.sun_color, o.sun_color),
            ambient: v(self.ambient, o.ambient),
            bounce: v(self.bounce, o.bounce),
            zenith: v(self.zenith, o.zenith),
            horizon: v(self.horizon, o.horizon),
            fog: m(self.fog, o.fog),
            clouds: m(self.clouds, o.clouds),
            lamps: m(self.lamps, o.lamps),
        }
    }

    /// Just after sunset: light enough to see the town, dark enough that
    /// every lit window counts.
    pub fn dusk() -> Look {
        Look {
            sun: unit([-0.72, 0.36, -0.60]),
            sun_strength: 1.0,
            sun_color: [1.25, 0.62, 0.34],
            ambient: [0.15, 0.22, 0.44],
            bounce: [0.09, 0.08, 0.11],
            zenith: [0.018, 0.045, 0.16],
            horizon: [0.50, 0.25, 0.22],
            fog: 0.0088,
            clouds: 0.45,
            lamps: 0.8,
        }
    }

    pub fn studio() -> Look {
        Look {
            sun: unit([-0.45, 0.75, 0.35]),
            sun_strength: 0.8,
            sun_color: [0.75, 0.82, 1.0],
            ambient: [0.16, 0.20, 0.28],
            bounce: [0.04, 0.06, 0.07],
            zenith: [0.012, 0.018, 0.035],
            horizon: [0.020, 0.045, 0.070],
            fog: 0.030,
            clouds: 0.0,
            lamps: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Eye {
    pub target: V3,
    pub yaw: f32,
    pub pitch: f32,
    pub dist: f32,
}

impl Eye {
    fn mix(self, o: Eye, k: f32) -> Eye {
        let m = |a: f32, b: f32| a + (b - a) * k;
        Eye { target: std::array::from_fn(|i| m(self.target[i], o.target[i])), yaw: m(self.yaw, o.yaw), pitch: m(self.pitch, o.pitch), dist: m(self.dist, o.dist) }
    }
    fn near(self, o: Eye) -> bool {
        (0..3).all(|i| (self.target[i] - o.target[i]).abs() < 0.004) && (self.yaw - o.yaw).abs() < 0.001 && (self.pitch - o.pitch).abs() < 0.001 && (self.dist - o.dist).abs() < 0.01
    }
}

const HALF_FOV: f32 = 0.36;

/// Nothing travels or turns: motion is off in macOS.
static STILL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn still() -> bool {
    STILL.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_still(on: bool) {
    STILL.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The eye that looks at the stage, and how the mouse moves it.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub now: Eye,
    pub goal: Eye,
    pub near: f32,
    pub far: f32,
    /// How far from the middle one can walk.
    pub reach: f32,
}

impl Camera {
    pub fn new(from: Eye, goal: Eye, near: f32, far: f32, reach: f32) -> Camera {
        Camera { now: from, goal, near, far, reach }
    }

    /// Drag turns, right or shift drag walks, scrolling zooms.
    pub fn steer(&mut self, ui: &egui::Ui, r: &egui::Response) {
        let g = &mut self.goal;
        let d = r.drag_delta();
        let walk = r.dragged_by(egui::PointerButton::Secondary) || ui.input(|i| i.modifiers.shift);
        if d != egui::Vec2::ZERO {
            if walk {
                let k = g.dist * 0.0016;
                let (s, c) = g.yaw.sin_cos();
                g.target[0] -= (d.x * c - d.y * s) * k;
                g.target[2] -= (-d.x * s - d.y * c) * k * -1.0;
                g.target[0] = g.target[0].clamp(-self.reach, self.reach);
                g.target[2] = g.target[2].clamp(-self.reach, self.reach);
            } else {
                g.yaw -= d.x * 0.006;
                g.pitch = (g.pitch + d.y * 0.005).clamp(0.06, 1.45);
            }
        }
        if r.hovered() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            g.dist = (g.dist * (-scroll * 0.0022).exp() / pinch).clamp(self.near, self.far);
        }
    }

    /// Eases to where it should be. True while it moves.
    pub fn glide(&mut self, dt: f32) -> bool {
        if still() || self.now.near(self.goal) {
            self.now = self.goal;
            return false;
        }
        self.now = self.now.mix(self.goal, 1.0 - (-dt * 5.0).exp());
        true
    }

    fn axes(&self) -> (V3, V3, V3, V3) {
        let e = self.now;
        let (sy, cy) = e.yaw.sin_cos();
        let (sp, cp) = e.pitch.sin_cos();
        let back = [sy * cp, sp, cy * cp];
        let eye = std::array::from_fn(|i| e.target[i] + back[i] * e.dist);
        let fwd = back.map(|x| -x);
        let right = [cy, 0.0, -sy];
        (eye, right, cross(right, fwd), fwd)
    }

    fn matrix(&self, aspect: f32) -> M4 {
        let (eye, r, u, f) = self.axes();
        let (n, far, t) = (0.1, 160.0, HALF_FOV.tan());
        let proj = [[1.0 / (t * aspect), 0.0, 0.0, 0.0], [0.0, 1.0 / t, 0.0, 0.0], [0.0, 0.0, far / (n - far), -1.0], [0.0, 0.0, n * far / (n - far), 0.0]];
        mul(proj, look(eye, r, u, f))
    }

    /// Where a point of the scene is on screen, and how far away.
    pub fn project(&self, rect: Rect, p: V3) -> Option<(Pos2, f32)> {
        let (eye, r, u, f) = self.axes();
        let v = sub(p, eye);
        let z = dot(v, f);
        if z < 0.15 {
            return None;
        }
        let k = rect.height() * 0.5 / (HALF_FOV.tan() * z);
        Some((rect.center() + vec2(dot(v, r), -dot(v, u)) * k, z))
    }

    /// The line of sight through a point of the screen.
    pub fn ray(&self, rect: Rect, m: Pos2) -> (V3, V3) {
        let (eye, r, u, f) = self.axes();
        let d = (m - rect.center()) / (rect.height() * 0.5) * HALF_FOV.tan();
        (eye, unit(std::array::from_fn(|i| f[i] + r[i] * d.x - u[i] * d.y)))
    }
}

/// Distance along a line of sight to a box standing on `at`.
pub fn hit(ray: (V3, V3), at: V3, size: V3) -> Option<f32> {
    let lo = [at[0] - size[0] / 2.0, at[1], at[2] - size[2] / 2.0];
    let (mut near, mut far) = (0.0f32, f32::MAX);
    for i in 0..3 {
        let d = if ray.1[i].abs() < 1e-8 { 1e-8 } else { ray.1[i] };
        let (a, b) = ((lo[i] - ray.0[i]) / d, (lo[i] + size[i] - ray.0[i]) / d);
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some(near)
}

/// Side of an app's picture in the picture book, in pixels.
pub const ICON: usize = 128;
const BOOK: usize = 8;
const ICON_LEVELS: u32 = 5;

/// Everything for one picture.
pub struct Scene {
    solid: [Vec<Thing>; SHAPES],
    /// The ground, drawn last: most of it is behind something.
    floor: Vec<Thing>,
    soft: [Vec<Thing>; SHAPES],
    /// Light of each window, 0 to 1. `Thing::a` of a tower points in here.
    pub lit: Vec<f32>,
    pub look: Look,
    pub camera: Camera,
    /// Distance between lots, lots a side, front edge of the town.
    pub town: [f32; 3],
    pub time: f32,
    /// No hills outside.
    pub indoor: bool,
    /// Middle and radius of what throws shadows.
    pub focus: (V3, f32),
    /// New app pictures: place in the book (0 to 63) and RGBA pixels.
    pub icons: Vec<(u32, Arc<Vec<u8>>)>,
}

impl Scene {
    pub fn new(look: Look, camera: Camera) -> Scene {
        Scene { solid: Default::default(), floor: Vec::new(), soft: Default::default(), lit: Vec::new(), look, camera, town: [1.0, 1.0, 1.0], time: 0.0, indoor: false, focus: ([0.0; 3], 10.0), icons: Vec::new() }
    }

    pub fn add(&mut self, shape: Shape, t: Thing) {
        if [Kind::Town, Kind::Board, Kind::Floor].iter().any(|k| t.kind == *k as u32 as f32) {
            self.floor.push(t);
            return;
        }
        let to = if t.kind >= 20.0 { &mut self.soft } else { &mut self.solid };
        to[shape as usize].push(t);
    }

    /// Number of things.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.solid.iter().chain(&self.soft).map(Vec::len).sum::<usize>() + self.floor.len()
    }

    fn uniforms(&self, size: [u32; 2]) -> [f32; 84] {
        let l = &self.look;
        let aspect = size[0] as f32 / size[1].max(1) as f32;
        // The sun looks straight at the focus.
        let fwd = l.sun.map(|x| -x);
        let right = unit(cross(fwd, [0.0, 1.0, 0.0]));
        let up = cross(right, fwd);
        let (c, r) = self.focus;
        let eye = std::array::from_fn(|i| c[i] + l.sun[i] * r * 2.0);
        let ortho = [[1.0 / r, 0.0, 0.0, 0.0], [0.0, 1.0 / r, 0.0, 0.0], [0.0, 0.0, -1.0 / (r * 4.0), 0.0], [0.0, 0.0, 0.0, 1.0]];
        let (e, rr, uu, ff) = self.camera.axes();
        let t = HALF_FOV.tan();
        let rays = [[rr[0] * t * aspect, rr[1] * t * aspect, rr[2] * t * aspect, 0.0], [uu[0] * t, uu[1] * t, uu[2] * t, 0.0], [ff[0], ff[1], ff[2], 0.0], [0.0; 4]];
        let mut v = Vec::with_capacity(84);
        for m in [self.camera.matrix(aspect), mul(ortho, look(eye, right, up, fwd)), rays] {
            v.extend(m.iter().flatten());
        }
        let four = |a: V3, b: f32| [a[0], a[1], a[2], b];
        for x in [
            four(e, 1.0),
            four(l.sun, l.sun_strength),
            four(l.sun_color, 0.0),
            four(l.ambient, 0.0),
            four(l.bounce, 0.0),
            four(l.zenith, 0.0),
            four(l.horizon, l.fog),
            four(self.town, self.indoor as u8 as f32),
            [self.time, l.clouds, l.lamps, size[1] as f32],
        ] {
            v.extend(x);
        }
        v.try_into().unwrap()
    }
}

fn bytes<T: Copy>(v: &[T]) -> &[u8] {
    // SAFETY: only used for f32 and `Thing`, which is made of f32: no gaps.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}

/// Corners as (position, normal).
fn mesh(shape: Shape) -> Vec<[f32; 6]> {
    use std::f32::consts::TAU;
    let mut v = Vec::new();
    let mut tri = |p: [V3; 3], n: [V3; 3]| v.extend((0..3).map(|i| [p[i][0], p[i][1], p[i][2], n[i][0], n[i][1], n[i][2]]));
    let mut quad = |p: [V3; 4], n: [V3; 4]| {
        tri([p[0], p[1], p[2]], [n[0], n[1], n[2]]);
        tri([p[0], p[2], p[3]], [n[0], n[2], n[3]]);
    };
    const N: usize = 20;
    let round = |i: usize, r: f32, y: f32| {
        let a = i as f32 / N as f32 * TAU;
        [a.cos() * r, y, a.sin() * r]
    };
    match shape {
        Shape::Box => {
            for (n, a, b) in [([1., 0., 0.], [0., 0., -1.], [0., 1., 0.]), ([-1., 0., 0.], [0., 0., 1.], [0., 1., 0.]), ([0., 0., 1.], [1., 0., 0.], [0., 1., 0.]), ([0., 0., -1.], [-1., 0., 0.], [0., 1., 0.]), ([0., 1., 0.], [1., 0., 0.], [0., 0., -1.]), ([0., -1., 0.], [1., 0., 0.], [0., 0., 1.0f32])] {
                let c = |s: f32, t: f32| -> V3 { std::array::from_fn(|i| (n[i] + a[i] * s + b[i] * t) * 0.5 + if i == 1 { 0.5 } else { 0.0 }) };
                quad([c(-1., -1.), c(1., -1.), c(1., 1.), c(-1., 1.)], [n; 4]);
            }
        }
        Shape::Pole | Shape::Cone | Shape::Funnel => {
            let (lo, hi) = match shape {
                Shape::Pole => (0.5, 0.5),
                Shape::Cone => (0.5, 0.0),
                _ => (0.06, 0.5),
            };
            for i in 0..N {
                let n = |i| {
                    let p = round(i, 1.0, lo - hi);
                    unit(p)
                };
                quad([round(i, lo, 0.0), round(i, hi, 1.0), round(i + 1, hi, 1.0), round(i + 1, lo, 0.0)], [n(i), n(i), n(i + 1), n(i + 1)]);
                if shape == Shape::Pole {
                    quad([[0., 1., 0.], round(i + 1, hi, 1.0), round(i, hi, 1.0), [0., 1., 0.]], [[0., 1., 0.]; 4]);
                }
            }
        }
        Shape::Ball | Shape::Bush => {
            let (n, m) = if shape == Shape::Ball { (N, 12) } else { (9, 6) };
            let round = |i: usize, r: f32, y: f32| {
                let a = i as f32 / n as f32 * TAU;
                [a.cos() * r, y, a.sin() * r]
            };
            let at = |i: usize, j: usize| {
                let b = j as f32 / m as f32 * TAU / 2.0;
                let p = round(i, b.sin(), -b.cos());
                (p.map(|x| x * 0.5), p)
            };
            for j in 0..m {
                for i in 0..n {
                    let c = [at(i, j), at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)];
                    quad(c.map(|c| [c.0[0], c.0[1] + 0.5, c.0[2]]), c.map(|c| c.1));
                }
            }
        }
        Shape::Roof => {
            let (h, s) = (0.5, unit([0., 1., 2.]));
            quad([[-h, 0., h], [h, 0., h], [h, 1., 0.], [-h, 1., 0.]], [s; 4]);
            quad([[h, 0., -h], [-h, 0., -h], [-h, 1., 0.], [h, 1., 0.]], [[0., s[1], -s[2]]; 4]);
            quad([[h, 0., h], [h, 0., -h], [h, 1., 0.], [h, 1., 0.]], [[1., 0., 0.]; 4]);
            quad([[-h, 0., -h], [-h, 0., h], [-h, 1., 0.], [-h, 1., 0.]], [[-1., 0., 0.]; 4]);
        }
    }
    v
}

const ALL: [Shape; SHAPES] = [Shape::Box, Shape::Pole, Shape::Cone, Shape::Ball, Shape::Roof, Shape::Funnel, Shape::Bush];
const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW: u32 = 2048;
const BLURS: usize = 5;

/// Pictures that depend on the size of the window.
struct Canvas {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    flat: wgpu::TextureView,
    /// One for each step down in size.
    down: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    up: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
    finish: wgpu::BindGroup,
}

pub struct Renderer {
    solid: wgpu::RenderPipeline,
    soft: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
    shade: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
    corners: wgpu::Buffer,
    /// First corner and number of corners of each shape.
    parts: Vec<(u32, u32)>,
    things: wgpu::Buffer,
    uniform: wgpu::Buffer,
    lit: wgpu::Buffer,
    book: wgpu::Texture,
    shadow: wgpu::TextureView,
    linear: wgpu::Sampler,
    main: wgpu::BindGroup,
    light: wgpu::BindGroup,
    canvas: Option<Canvas>,
    post: wgpu::BindGroupLayout,
    plain_target: bool,
}

fn buffer(d: &wgpu::Device, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    d.create_buffer(&wgpu::BufferDescriptor { label: Some("stage"), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
}

fn texture(d: &wgpu::Device, size: [u32; 2], format: wgpu::TextureFormat, samples: u32, levels: u32, usage: wgpu::TextureUsages) -> wgpu::Texture {
    d.create_texture(&wgpu::TextureDescriptor {
        label: Some("stage"),
        size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
        mip_level_count: levels,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn view(t: &wgpu::Texture) -> wgpu::TextureView {
    t.create_view(&wgpu::TextureViewDescriptor::default())
}

impl Renderer {
    pub fn new(d: &wgpu::Device, target: wgpu::TextureFormat) -> Renderer {
        use wgpu::{BindingType as B, BufferBindingType as T, ShaderStages as S};
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: S::VERTEX | S::FRAGMENT, ty, count: None };
        let buf = |ty| B::Buffer { ty, has_dynamic_offset: false, min_binding_size: None };
        let tex = |sample_type| B::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let color = wgpu::TextureSampleType::Float { filterable: true };
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let main_l = layout(&[
            entry(0, buf(T::Uniform)),
            wgpu::BindGroupLayoutEntry { visibility: S::FRAGMENT, ..entry(1, buf(T::Storage { read_only: true })) },
            entry(2, tex(color)),
            entry(3, B::Sampler(wgpu::SamplerBindingType::Filtering)),
        ]);
        let light_l = layout(&[entry(0, tex(wgpu::TextureSampleType::Depth)), entry(1, B::Sampler(wgpu::SamplerBindingType::Comparison))]);
        let post_l = layout(&[entry(0, tex(color)), entry(1, B::Sampler(wgpu::SamplerBindingType::Filtering)), entry(2, buf(T::Uniform)), entry(3, tex(color))]);
        let pl = |g: &[Option<&wgpu::BindGroupLayout>]| d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: g, immediate_size: 0 });
        let (both, only, post_pl) = (pl(&[Some(&main_l), Some(&light_l)]), pl(&[Some(&main_l)]), pl(&[Some(&post_l)]));
        let module = |s: &'static str| d.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(s.into()) });
        let (m, pm) = (module(include_str!("stage.wgsl")), module(include_str!("post.wgsl")));

        let corner = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
        let thing = wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4];
        let buffers = [
            Some(wgpu::VertexBufferLayout { array_stride: 24, step_mode: wgpu::VertexStepMode::Vertex, attributes: &corner }),
            Some(wgpu::VertexBufferLayout { array_stride: 80, step_mode: wgpu::VertexStepMode::Instance, attributes: &thing }),
        ];
        let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add };
        struct Job<'a> {
            layout: &'a wgpu::PipelineLayout,
            module: &'a wgpu::ShaderModule,
            vs: &'a str,
            fs: Option<&'a str>,
            format: wgpu::TextureFormat,
            things: bool,
            depth: Option<(bool, wgpu::CompareFunction)>,
            samples: u32,
            blend: bool,
        }
        let make = |j: Job| {
            let target = [Some(wgpu::ColorTargetState { format: j.format, blend: j.blend.then_some(wgpu::BlendState { color: add, alpha: add }), write_mask: wgpu::ColorWrites::ALL })];
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(j.fs.unwrap_or(j.vs)),
                layout: Some(j.layout),
                vertex: wgpu::VertexState { module: j.module, entry_point: Some(j.vs), compilation_options: Default::default(), buffers: if j.things { &buffers } else { &[] } },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: j.depth.map(|(write, cmp)| wgpu::DepthStencilState { format: DEPTH, depth_write_enabled: Some(write), depth_compare: Some(cmp), stencil: Default::default(), bias: Default::default() }),
                multisample: wgpu::MultisampleState { count: j.samples, ..Default::default() },
                fragment: j.fs.map(|f| wgpu::FragmentState { module: j.module, entry_point: Some(f), compilation_options: Default::default(), targets: &target }),
                multiview_mask: None,
                cache: None,
            })
        };
        let less = wgpu::CompareFunction::Less;
        let scene = |vs, fs, things, depth, blend| Job { layout: &both, module: &m, vs, fs: Some(fs), format: HDR, things, depth: Some(depth), samples: 4, blend };
        let flat = |fs, format| Job { layout: &post_pl, module: &pm, vs: "vs", fs: Some(fs), format, things: false, depth: None, samples: 1, blend: false };

        let mut corners: Vec<[f32; 6]> = Vec::new();
        let parts = ALL
            .iter()
            .map(|s| {
                let v = mesh(*s);
                let first = corners.len() as u32;
                corners.extend(&v);
                (first, v.len() as u32)
            })
            .collect();
        let corner_buf = d.create_buffer(&wgpu::BufferDescriptor { label: None, size: (corners.len() * 24) as u64, usage: wgpu::BufferUsages::VERTEX, mapped_at_creation: true });
        corner_buf.slice(..).get_mapped_range_mut().unwrap().copy_from_slice(bytes(&corners));
        corner_buf.unmap();

        let linear = d.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, mipmap_filter: wgpu::MipmapFilterMode::Linear, ..Default::default() });
        let compare = d.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, compare: Some(wgpu::CompareFunction::LessEqual), ..Default::default() });
        let use_ = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT;
        let shadow = view(&texture(d, [SHADOW; 2], DEPTH, 1, 1, use_));
        let side = (BOOK * ICON) as u32;
        let book = texture(d, [side; 2], wgpu::TextureFormat::Rgba8UnormSrgb, 1, ICON_LEVELS, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        let uniform = buffer(d, 336, wgpu::BufferUsages::UNIFORM);
        let lit = buffer(d, 4 * 4096, wgpu::BufferUsages::STORAGE);
        let main = Self::main_group(d, &main_l, &uniform, &lit, &book, &linear);
        let light = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &light_l,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&shadow) }, wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&compare) }],
        });
        Renderer {
            solid: make(scene("vs", "fs", true, (true, less), false)),
            soft: make(scene("vs", "fs_soft", true, (false, less), true)),
            sky: make(scene("vs_quad", "fs_sky", false, (false, wgpu::CompareFunction::LessEqual), false)),
            shade: make(Job { layout: &only, module: &m, vs: "vs_shadow", fs: None, format: HDR, things: true, depth: Some((true, less)), samples: 1, blend: false }),
            down: make(flat("down", HDR)),
            up: make(Job { blend: true, ..flat("up", HDR) }),
            finish: make(flat("finish", target)),
            corners: corner_buf,
            parts,
            things: buffer(d, 80 * 4096, wgpu::BufferUsages::VERTEX),
            uniform,
            lit,
            book,
            shadow,
            linear,
            main,
            light,
            canvas: None,
            post: post_l,
            plain_target: !target.is_srgb(),
        }
    }

    fn main_group(d: &wgpu::Device, l: &wgpu::BindGroupLayout, uniform: &wgpu::Buffer, lit: &wgpu::Buffer, book: &wgpu::Texture, s: &wgpu::Sampler) -> wgpu::BindGroup {
        d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: l,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: lit.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view(book)) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(s) },
            ],
        })
    }

    fn canvas(&mut self, d: &wgpu::Device, q: &wgpu::Queue, size: [u32; 2]) {
        if self.canvas.as_ref().is_some_and(|c| c.size == size) {
            return;
        }
        let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let both = target | wgpu::TextureUsages::TEXTURE_BINDING;
        let flat = view(&texture(d, size, HDR, 1, 1, both));
        let sizes: Vec<[u32; 2]> = (1..=BLURS).map(|k| size.map(|s| (s >> k).max(1))).collect();
        let small: Vec<wgpu::TextureView> = sizes.iter().map(|s| view(&texture(d, *s, HDR, 1, 1, both))).collect();
        let group = |src: &wgpu::TextureView, glow: &wgpu::TextureView, from: [u32; 2]| {
            let p = buffer(d, 16, wgpu::BufferUsages::UNIFORM);
            q.write_buffer(&p, 0, bytes(&[1.0 / from[0] as f32, 1.0 / from[1] as f32, 0.0, if self.plain_target { 0.0 } else { 1.0f32 }]));
            d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.post,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.linear) },
                    wgpu::BindGroupEntry { binding: 2, resource: p.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(glow) },
                ],
            })
        };
        // Down: full to 1/2, 1/2 to 1/4, ... Up: each size is added to the next bigger one.
        let down = (0..BLURS).map(|k| (small[k].clone(), group(if k == 0 { &flat } else { &small[k - 1] }, &flat, if k == 0 { size } else { sizes[k - 1] }))).map(|(v, g)| (v, g)).collect();
        let up = (1..BLURS).rev().map(|k| (small[k - 1].clone(), group(&small[k], &flat, sizes[k]))).collect();
        let finish = group(&flat, &small[0], size);
        self.canvas = Some(Canvas { size, color: view(&texture(d, size, HDR, 4, 1, target)), depth: view(&texture(d, size, DEPTH, 4, 1, target)), flat, down, up, finish });
    }

    fn icon(&self, q: &wgpu::Queue, slot: u32, rgba: &[u8]) {
        let mut side = ICON;
        let mut px = rgba.to_vec();
        for level in 0..ICON_LEVELS {
            q.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &self.book, mip_level: level, origin: wgpu::Origin3d { x: slot % BOOK as u32 * side as u32, y: slot / BOOK as u32 * side as u32, z: 0 }, aspect: wgpu::TextureAspect::All },
                &px,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(side as u32 * 4), rows_per_image: None },
                wgpu::Extent3d { width: side as u32, height: side as u32, depth_or_array_layers: 1 },
            );
            let half = side / 2;
            px = (0..half * half * 4)
                .map(|i| {
                    let (x, y, c) = (i / 4 % half * 2, i / 4 / half * 2, i % 4);
                    let at = |dx: usize, dy: usize| px[((y + dy) * side + x + dx) * 4 + c] as u32;
                    ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) / 4) as u8
                })
                .collect();
            side = half;
        }
    }

    /// Draws the scene into our own pictures; `finish` puts it on screen.
    pub fn draw(&mut self, d: &wgpu::Device, q: &wgpu::Queue, e: &mut wgpu::CommandEncoder, s: &Scene, size: [u32; 2]) {
        self.canvas(d, q, size);
        for (slot, px) in &s.icons {
            self.icon(q, *slot, px);
        }
        q.write_buffer(&self.uniform, 0, bytes(&s.uniforms(size)));
        let lights = &s.lit[..s.lit.len().min(4096)];
        if !lights.is_empty() {
            q.write_buffer(&self.lit, 0, bytes(lights));
        }
        let all: Vec<Thing> = s.solid.iter().chain(&s.soft).chain([&s.floor]).flatten().copied().collect();
        if all.len() as u64 * 80 > self.things.size() {
            self.things = buffer(d, (all.len() as u64 * 80).next_power_of_two(), wgpu::BufferUsages::VERTEX);
        }
        if !all.is_empty() {
            q.write_buffer(&self.things, 0, bytes(&all));
        }
        // (shape, first thing, things)
        let mut first = 0;
        let runs: Vec<(usize, u32, u32)> = s
            .solid
            .iter()
            .chain(&s.soft)
            .chain([&s.floor])
            .enumerate()
            .map(|(i, v)| {
                let r = (i, first, v.len() as u32);
                first += r.2;
                r
            })
            .collect();
        let put = |p: &mut wgpu::RenderPass, runs: &[(usize, u32, u32)]| {
            p.set_vertex_buffer(0, self.corners.slice(..));
            p.set_vertex_buffer(1, self.things.slice(..));
            for (i, from, n) in runs.iter().filter(|r| r.2 > 0) {
                let (c, len) = self.parts[i % SHAPES];
                p.draw(c..c + len, *from..from + n);
            }
        };
        let c = self.canvas.as_ref().unwrap();
        let clear = |view, store| wgpu::RenderPassDepthStencilAttachment { view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store }), stencil_ops: None };
        {
            let mut p = e.begin_render_pass(&wgpu::RenderPassDescriptor { label: Some("shadow"), depth_stencil_attachment: Some(clear(&self.shadow, wgpu::StoreOp::Store)), ..Default::default() });
            p.set_pipeline(&self.shade);
            p.set_bind_group(0, &self.main, &[]);
            put(&mut p, &runs[..SHAPES]);
        }
        {
            let color = wgpu::RenderPassColorAttachment { view: &c.color, depth_slice: None, resolve_target: Some(&c.flat), ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Discard } };
            let mut p = e.begin_render_pass(&wgpu::RenderPassDescriptor { label: Some("scene"), color_attachments: &[Some(color)], depth_stencil_attachment: Some(clear(&c.depth, wgpu::StoreOp::Discard)), ..Default::default() });
            p.set_bind_group(0, &self.main, &[]);
            p.set_bind_group(1, &self.light, &[]);
            p.set_pipeline(&self.solid);
            put(&mut p, &runs[..SHAPES]);
            // A box, the first shape.
            put(&mut p, &runs[2 * SHAPES..]);
            p.set_pipeline(&self.sky);
            p.draw(0..3, 0..1);
            p.set_pipeline(&self.soft);
            put(&mut p, &runs[SHAPES..2 * SHAPES]);
        }
        for (pipe, list, load) in [(&self.down, &c.down, wgpu::LoadOp::Clear(wgpu::Color::BLACK)), (&self.up, &c.up, wgpu::LoadOp::Load)] {
            for (view, group) in list {
                let color = wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } };
                let mut p = e.begin_render_pass(&wgpu::RenderPassDescriptor { label: Some("glow"), color_attachments: &[Some(color)], ..Default::default() });
                p.set_pipeline(pipe);
                p.set_bind_group(0, group, &[]);
                p.draw(0..3, 0..1);
            }
        }
    }

    pub fn finish(&self, p: &mut wgpu::RenderPass) {
        if let Some(c) = &self.canvas {
            p.set_pipeline(&self.finish);
            p.set_bind_group(0, &c.finish, &[]);
            p.draw(0..3, 0..1);
        }
    }
}

struct Draw {
    scene: Scene,
    size: [u32; 2],
    target: wgpu::TextureFormat,
}

impl egui_wgpu::CallbackTrait for Draw {
    fn prepare(&self, d: &wgpu::Device, q: &wgpu::Queue, _: &egui_wgpu::ScreenDescriptor, e: &mut wgpu::CommandEncoder, res: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        // Made when the first scene is shown.
        res.entry::<Renderer>().or_insert_with(|| Renderer::new(d, self.target)).draw(d, q, e, &self.scene, self.size);
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, p: &mut wgpu::RenderPass<'static>, res: &egui_wgpu::CallbackResources) {
        if let Some(r) = res.get::<Renderer>() {
            r.finish(p);
        }
    }
}

/// What the window's own picture is made of; set when the app starts.
pub static TARGET: std::sync::OnceLock<wgpu::TextureFormat> = std::sync::OnceLock::new();

/// Shows a scene inside `rect`.
pub fn show(p: &egui::Painter, rect: Rect, scene: Scene) {
    let Some(&target) = TARGET.get() else { return };
    let ppp = p.ctx().pixels_per_point();
    // Edges are smoothed anyway: three quarters of a fine screen's dots do.
    let ppp = ppp.min((ppp * 0.75).max(1.0));
    let size = [(rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32];
    if size[0] > 1 && size[1] > 1 {
        p.add(egui_wgpu::Callback::new_paint_callback(rect, Draw { scene, size, target }));
    }
}

/// Middle of the box in `rect`, for tests and pictures without a window.
#[cfg(test)]
pub fn screen(w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn wait<F: std::future::Future>(f: F) -> F::Output {
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(x) = f.as_mut().poll(&mut cx) {
                return x;
            }
            std::thread::yield_now();
        }
    }

    /// Draws without a window. None: no GPU here.
    pub fn picture(s: &Scene, w: u32, h: u32) -> Option<(Vec<u8>, f64)> {
        let i = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let a = wait(i.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
        let (d, q) = wait(a.request_device(&wgpu::DeviceDescriptor::default())).ok()?;
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut r = Renderer::new(&d, format);
        let out = texture(&d, [w, h], format, 1, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let row = (w * 4).next_multiple_of(256);
        let back = d.create_buffer(&wgpu::BufferDescriptor { label: None, size: (row * h) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut spent = 0.0;
        for n in 0..12 {
            let t = std::time::Instant::now();
            let mut e = d.create_command_encoder(&Default::default());
            r.draw(&d, &q, &mut e, s, [w, h]);
            {
                let v = view(&out);
                let color = wgpu::RenderPassColorAttachment { view: &v, depth_slice: None, resolve_target: None, ops: Default::default() };
                let mut p = e.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color)], ..Default::default() });
                r.finish(&mut p);
            }
            e.copy_texture_to_buffer(out.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &back, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } }, out.size());
            q.submit([e.finish()]);
            let _ = d.poll(wgpu::PollType::wait_indefinitely());
            if n >= 2 {
                spent += t.elapsed().as_secs_f64() / 10.0;
            }
        }
        back.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        let _ = d.poll(wgpu::PollType::wait_indefinitely());
        let data = back.slice(..).get_mapped_range().unwrap();
        Some((data.chunks(row as usize).flat_map(|r| r[..w as usize * 4].to_vec()).collect(), spent * 1e3))
    }

    /// For looking at: DISKCLEAN_PICTURES=folder.
    pub fn save(name: &str, px: &[u8], w: u32, h: u32) {
        let Some(dir) = std::env::var_os("DISKCLEAN_PICTURES") else { return };
        let mut f = format!("P6 {w} {h} 255\n").into_bytes();
        f.extend(px.chunks(4).flat_map(|p| [p[0], p[1], p[2]]));
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.ppm")), f).unwrap();
    }

    fn eye() -> Camera {
        let e = Eye { target: [0.0, 0.5, 0.0], yaw: 0.6, pitch: 0.4, dist: 8.0 };
        Camera::new(e, e, 2.0, 50.0, 5.0)
    }

    #[test]
    fn what_you_point_at_is_what_you_see() {
        let (c, r) = (eye(), screen(800.0, 600.0));
        for p in [[0.0, 0.0, 0.0], [1.5, 1.0, -1.0], [-2.0, 0.3, 0.7]] {
            let (q, z) = c.project(r, p).unwrap();
            let (o, d) = c.ray(r, q);
            let along: V3 = std::array::from_fn(|i| o[i] + d[i] * dot(sub(p, o), d));
            assert!(sub(along, p).iter().all(|x| x.abs() < 0.01), "{p:?} {along:?}");
            assert!(z > 0.0);
        }
        let mid = c.ray(r, r.center());
        let (near, far) = (hit(mid, [0.0, 0.0, 0.0], [1.0; 3]).unwrap(), hit(mid, [-1.4, 0.0, -2.0], [2.0; 3]));
        assert!(near > 6.0 && far.is_none_or(|f| f > near));
        assert_eq!(hit(mid, [30.0, 0.0, 0.0], [1.0; 3]), None);
    }

    #[test]
    fn the_shaders_work_and_things_show() {
        let mut s = Scene::new(Look::dusk(), eye());
        s.focus = ([0.0; 3], 6.0);
        s.add(Shape::Box, Thing::new(Kind::Town, [0.0, -0.1, 0.0], [60.0, 0.1, 60.0], [0.1; 3]));
        s.town = [1.7, 3.0, 3.0];
        let Some((empty, _)) = picture(&s, 320, 240) else { return };
        s.lit = vec![1.0; 4];
        for (i, shape) in ALL.iter().enumerate() {
            s.add(*shape, Thing::new(if i % 2 == 0 { Kind::Tower } else { Kind::Metal }, [i as f32 - 2.5, 0.0, 0.0], [0.7, 1.5, 0.7], [0.8, 0.4, 0.2]).a([4.0, 0.0, 0.0, 0.3]));
        }
        for (k, kind) in [Kind::Beam, Kind::Shadow, Kind::Ring, Kind::Spot, Kind::Ribbon, Kind::Picture, Kind::Chip, Kind::House, Kind::Warehouse, Kind::Board].into_iter().enumerate() {
            s.add(Shape::Box, Thing::new(kind, [k as f32 * 0.5 - 2.5, 0.05, 1.5], [0.4, 0.2, 0.4], [0.2, 0.6, 0.9]).glow(1.0).a([0.5; 4]));
        }
        let (full, _) = picture(&s, 320, 240).unwrap();
        let changed = empty.chunks(4).zip(full.chunks(4)).filter(|(a, b)| a != b).count();
        assert!(changed > 320 * 240 / 10, "{changed} dots changed");
        assert!(full.chunks(4).any(|p| p[0] > 200), "something glows");
        save("shapes", &full, 320, 240);
    }
}
