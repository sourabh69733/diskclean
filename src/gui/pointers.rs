//! Pointers view: a small program's blocks and pointers, read from its live
//! memory while it runs.

use super::lens::{field, Change, Lens, Obj, Snap};
use super::*;
use crate::lab::{Kind, Ty, SCENES};
use egui::epaint::CubicBezierShape;
use egui::{pos2, vec2, Align2, FontId, Pos2, Rect, Shape};
use std::collections::HashMap;

const GLOW: Color32 = Color32::from_rgb(239, 159, 39);
const BOX: Color32 = Color32::from_rgb(38, 43, 56);
const GLOW_SECS: f32 = 1.2;
/// Above this many steps a second single lines cannot be followed by eye.
const TOO_FAST: f64 = 120.0;
/// Room for the variables above the blocks.
const TOP: f32 = 100.0;
/// Height of everything below the drawing.
const BELOW: f32 = 206.0;

/// Where a block is drawn, on its way to where it belongs.
#[derive(Clone, Copy)]
struct Spot {
    at: Pos2,
    to: Pos2,
}

pub(super) struct Pointers {
    lens: Lens,
    playing: bool,
    /// Steps a second; ignored at full speed.
    speed: f32,
    full: bool,
    scene: usize,
    spots: HashMap<u64, Spot>,
    /// Linked list: blocks from left to right.
    order: Vec<u64>,
    /// Arrays: which row or column each one took.
    lanes: HashMap<u64, usize>,
    pinned: Option<u64>,
    hover: Option<u64>,
}

impl Default for Pointers {
    fn default() -> Self {
        Pointers {
            lens: Lens::default(),
            playing: true,
            speed: 2.0,
            full: false,
            scene: 0,
            spots: HashMap::new(),
            order: Vec::new(),
            lanes: HashMap::new(),
            pinned: None,
            hover: None,
        }
    }
}

/// Last digits of an address, enough to tell blocks apart.
fn short(a: u64) -> String {
    format!("…{:05x}", a & 0xf_ffff)
}

fn value(v: u64) -> String {
    if v < 100_000 { v.to_string() } else { short(v) }
}

fn distance(b: u64) -> String {
    match b {
        0..1024 => format!("+{b}"),
        1024..1_048_576 => format!("+{}K", b >> 10),
        1_048_576..1_073_741_824 => format!("+{}M", b >> 20),
        _ => format!("+{}G", b >> 30),
    }
}

fn type_name(ty: Ty) -> &'static str {
    match ty {
        Ty::Vars => "variables",
        Ty::ListNode | Ty::TreeNode => "node",
        Ty::Items => "array of numbers",
        Ty::Buckets => "table of buckets",
        Ty::Entry => "entry",
        Ty::User => "user",
    }
}

/// Place of word `i` inside its block's drawing.
fn cell(ty: Ty, i: usize) -> Rect {
    let (x, y, w, h) = match ty {
        Ty::Vars => (i as f32 * 96.0, 0.0, 92.0, 42.0),
        Ty::ListNode => (0.0, i as f32 * 22.0, 64.0, 22.0),
        Ty::TreeNode if i == 0 => (0.0, 0.0, 54.0, 22.0),
        Ty::TreeNode => ((i - 1) as f32 * 27.0, 22.0, 27.0, 18.0),
        Ty::Items => ((i % 16) as f32 * 39.0, (i / 16) as f32 * 28.0, 39.0, 28.0),
        Ty::Buckets => (0.0, i as f32 * 19.0, 44.0, 19.0),
        Ty::Entry => (i as f32 * 34.0, 0.0, if i == 0 { 34.0 } else { 26.0 }, 16.0),
        Ty::User => (0.0, i as f32 * 26.0, 116.0, 26.0),
    };
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

fn extent(o: &Obj) -> Vec2 {
    (0..o.words.len()).fold(Rect::NOTHING, |r, i| r.union(cell(o.ty, i))).size()
}

impl Pointers {
    pub fn toggle(&mut self) {
        self.playing = !self.playing;
    }

    pub fn step(&mut self) {
        self.playing = false;
        self.lens.state.lock().unwrap().steps += 1;
    }

    pub fn choose(&mut self, scene: usize, speed: Option<f32>) {
        self.scene = scene.min(SCENES.len() - 1);
        self.full = speed.is_some_and(|s| s <= 0.0);
        if let Some(s) = speed.filter(|s| *s > 0.0) {
            self.speed = s;
        }
    }

    /// Decides where every block belongs. Blocks that hang loose for a moment
    /// (half-done rotation, just freed) stay where they were.
    fn arrange(&mut self, snap: &Snap) {
        let blocks = &snap.objs[1..];
        let vars = &snap.objs[0].words;
        self.order.retain(|a| blocks.iter().any(|o| o.addr == *a));
        self.lanes.retain(|a, _| blocks.iter().any(|o| o.addr == *a));
        let mut to: HashMap<u64, Pos2> = HashMap::new();
        let chain = |mut at: u64| {
            let mut v: Vec<u64> = Vec::new();
            while let Some(o) = snap.find(at).filter(|o| !v.contains(&o.addr)) {
                v.push(o.addr);
                at = if o.freed { 0 } else { *o.words.last().unwrap_or(&0) };
            }
            v
        };
        let mut lane = |a: u64| {
            if let Some(l) = self.lanes.get(&a) {
                return *l;
            }
            let l = (0..).find(|l| !self.lanes.values().any(|x| x == l)).unwrap_or(0);
            self.lanes.insert(a, l);
            l
        };
        match snap.scene {
            0 => {
                let linked = chain(vars[0]);
                if vars[1..].iter().all(|v| *v == 0) {
                    self.order = linked.clone();
                }
                for o in blocks.iter().filter(|o| !self.order.contains(&o.addr)).map(|o| o.addr).collect::<Vec<_>>() {
                    self.order.insert(if o == vars[4] { 0 } else { self.order.len() }, o);
                }
                for (i, a) in self.order.iter().enumerate() {
                    let loose = snap.find(*a).is_some_and(|o| o.freed) || (*a == vars[4] && !linked.contains(a));
                    to.insert(*a, pos2(i as f32 * 93.0, if loose { 130.0 } else { 26.0 }));
                }
            }
            1 => {
                let mut rank: Vec<(u64, u64)> = blocks.iter().map(|o| (o.words[0], o.addr)).collect();
                rank.sort();
                let x = |a: u64| rank.iter().position(|r| r.1 == a).unwrap_or(0) as f32 * 58.0;
                let mut next = vec![(vars[0], 0)];
                while let Some((a, depth)) = next.pop() {
                    if let Some(o) = snap.find(a).filter(|o| !to.contains_key(&o.addr)) {
                        to.insert(o.addr, pos2(x(o.addr), depth as f32 * 62.0));
                        next.extend(o.words[1..].iter().map(|k| (*k, depth + 1)));
                    }
                }
                for o in blocks {
                    let y = self.spots.get(&o.addr).map_or(270.0, |s| s.to.y);
                    to.entry(o.addr).or_insert(pos2(x(o.addr), y));
                }
            }
            3 => {
                for t in blocks.iter().filter(|o| o.ty == Ty::Buckets) {
                    let left = lane(t.addr) as f32 * 330.0;
                    to.insert(t.addr, pos2(left, 0.0));
                    for (i, w) in t.words.iter().enumerate().filter(|_| !t.freed) {
                        for (k, a) in chain(*w).into_iter().enumerate() {
                            to.insert(a, pos2(left + 74.0 + k as f32 * 86.0, i as f32 * 19.0 + 1.5));
                        }
                    }
                }
            }
            s => {
                for o in blocks {
                    let l = lane(o.addr) as f32;
                    to.insert(o.addr, if s == 2 { pos2(0.0, 20.0 + l * 120.0) } else { pos2(60.0 + l * 220.0, 60.0) });
                }
            }
        }
        self.spots.retain(|a, _| blocks.iter().any(|o| o.addr == *a));
        for o in blocks {
            // An entry on its way between two chains is held below them.
            let start = to.get(&o.addr).copied().unwrap_or(pos2(250.0, 312.0));
            let s = self.spots.entry(o.addr).or_insert(Spot { at: start, to: start });
            s.to = start;
        }
    }

    /// Moves blocks towards their places; true while any is on its way.
    fn glide(&mut self, dt: f32) -> bool {
        let k = 1.0 - (-dt * 11.0).exp();
        let mut moving = false;
        for s in self.spots.values_mut() {
            let d = s.to - s.at;
            if d.length() < 0.5 {
                s.at = s.to;
            } else {
                s.at += d * k;
                moving = true;
            }
        }
        moving
    }
}

fn arrow(p: &egui::Painter, from: Pos2, to: Pos2, bend: [Vec2; 2], c: Color32, w: f32) {
    let (a, b) = (from + bend[0], to + bend[1]);
    p.circle_filled(from, 2.5, c);
    p.add(CubicBezierShape::from_points_stroke([from, a, b, to], false, Color32::TRANSPARENT, Stroke::new(w, c)));
    let dir = if (to - b).length() > 1.0 { (to - b).normalized() } else { (to - from).normalized() };
    let side = vec2(-dir.y, dir.x) * 3.5;
    p.add(Shape::convex_polygon(vec![to, to - dir * 8.0 + side, to - dir * 8.0 - side], c, Stroke::NONE));
}

/// Where a line from `p` to the middle of `r` enters it.
fn edge(p: Pos2, r: Rect) -> Pos2 {
    let d = r.center() - p;
    let t = |d: f32, half: f32| if d.abs() < 0.01 { f32::INFINITY } else { half / d.abs() };
    let k = t(d.x, r.width() / 2.0 + 1.0).min(t(d.y, r.height() / 2.0 + 1.0));
    if k >= 1.0 { r.center() } else { r.center() - d * k }
}

/// Everything one frame needs to paint the program.
struct Paint<'a> {
    snap: &'a Snap,
    /// 0 to 1 per word: how freshly it changed.
    glow: HashMap<u64, f32>,
    picked: Option<u64>,
}

impl Paint<'_> {
    fn hot(&self, addr: u64) -> f32 {
        self.glow.get(&addr).copied().unwrap_or(0.0)
    }

    /// Color of the pointer in word `i` of `o`.
    fn ink(&self, o: &Obj, i: usize, base: Color32) -> Color32 {
        let c = if self.snap.target(o, i).is_some_and(|t| t.freed) { RED } else { base };
        c.lerp_to_gamma(GLOW, self.hot(o.addr + i as u64 * 8))
    }

    fn block(&self, p: &egui::Painter, o: &Obj, at: Pos2) {
        let whole = Rect::from_min_size(at, extent(o));
        let used = if o.ty == Ty::Items { self.snap.objs[0].words[1] as usize } else { usize::MAX };
        for (i, w) in o.words.iter().enumerate() {
            let r = cell(o.ty, i).translate(at.to_vec2());
            let (name, kind) = field(self.snap.scene(), o.ty, i);
            let hot = self.hot(o.addr + i as u64 * 8);
            let fill = if o.freed { Color32::from_rgb(50, 32, 36) } else { BOX };
            p.rect(r, CornerRadius::same(3), fill.lerp_to_gamma(GLOW, hot * 0.45), Stroke::new(1.0, if o.freed { RED.gamma_multiply(0.7) } else { LINE.gamma_multiply(1.6) }), egui::StrokeKind::Inside);
            let ink = if o.freed || i >= used { MUTED } else { TEXT };
            let font = FontId::monospace(if o.ty == Ty::Entry { 11.5 } else { 12.5 });
            match (o.ty, kind) {
                (Ty::Vars, _) => {
                    p.text(r.center_top() + vec2(0.0, 11.0), Align2::CENTER_CENTER, name, FontId::proportional(12.0), MUTED);
                    let (t, c) = match kind {
                        Kind::Num => (value(*w), TEXT),
                        _ if *w == 0 => ("null".into(), MUTED.gamma_multiply(0.7)),
                        _ => (short(*w), self.ink(o, i, ACCENT)),
                    };
                    p.text(r.center_top() + vec2(0.0, 28.0), Align2::CENTER_CENTER, t, font, c);
                }
                (Ty::User, _) => {
                    p.text(r.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, name, FontId::proportional(12.0), MUTED);
                    p.text(r.right_center() - vec2(8.0, 0.0), Align2::RIGHT_CENTER, value(*w), font, ink);
                }
                (_, Kind::Num) => {
                    p.text(r.center(), Align2::CENTER_CENTER, value(*w), font, ink);
                }
                _ if *w == 0 => {
                    p.text(r.center(), Align2::CENTER_CENTER, "∅", FontId::proportional(10.0), MUTED.gamma_multiply(0.6));
                }
                _ if o.freed => {
                    p.text(r.center(), Align2::CENTER_CENTER, "?", FontId::monospace(11.0), MUTED);
                }
                _ => {}
            }
            if o.ty == Ty::Buckets {
                p.text(r.left_center() - vec2(5.0, 0.0), Align2::RIGHT_CENTER, i.to_string(), FontId::monospace(9.5), MUTED);
            }
        }
        if self.picked == Some(o.addr) {
            p.rect_stroke(whole.expand(2.0), CornerRadius::same(4), Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Outside);
        }
    }

    /// The address above a block, on top of the arrows.
    fn label(&self, p: &egui::Painter, o: &Obj, at: Pos2) {
        if o.ty == Ty::Entry {
            return;
        }
        let (t, c) = if o.freed { (format!("{} freed", short(o.addr)), RED) } else { (short(o.addr), MUTED) };
        let g = p.layout_no_wrap(t, FontId::monospace(9.5), c);
        let r = Rect::from_min_size(at - vec2(0.0, g.size().y + 1.0), g.size());
        p.rect_filled(r, CornerRadius::ZERO, BG.gamma_multiply(0.75));
        p.galley(r.min, g, c);
    }

    /// Arrows from every pointer of `o`.
    fn arrows(&self, p: &egui::Painter, o: &Obj, at: Pos2, place: &dyn Fn(u64) -> Option<Pos2>) {
        for i in 0..o.words.len() {
            let Some(t) = self.snap.target(o, i) else { continue };
            let Some(to) = place(t.addr) else { continue };
            let from = cell(o.ty, i).translate(at.to_vec2());
            let mut r = Rect::from_min_size(to, extent(t));
            if o.words[i] != t.addr {
                r = cell(t.ty, ((o.words[i] - t.addr) / 8) as usize).translate(to.to_vec2());
            }
            if o.ty == Ty::Vars {
                // Fan out, so several variables on one block stay apart.
                let n = o.words.len() as f32;
                let wide = r.width().min(64.0);
                let end = pos2(r.left() + wide * (i as f32 + 1.0) / (n + 1.0), r.top() - if o.words[i] == t.addr { 13.0 } else { 0.0 });
                let start = from.center_bottom();
                let pull = ((end.y - start.y) * 0.5).clamp(14.0, 70.0);
                arrow(p, start, end, [vec2(0.0, pull), vec2(0.0, -pull)], self.ink(o, i, ACCENT).gamma_multiply(0.85), 1.5);
                continue;
            }
            let start = from.center();
            let far = o.ty == Ty::ListNode && (r.center().x - start.x).abs() > 130.0 && (r.top() - at.y).abs() < 20.0;
            let (end, bend) = if far {
                (r.center_bottom() + vec2(0.0, 1.0), [vec2(0.0, 48.0), vec2(0.0, 42.0)])
            } else {
                (edge(start, r), [Vec2::ZERO; 2])
            };
            arrow(p, start, end, bend, self.ink(o, i, BLUE), 1.8);
        }
    }

    /// The same blocks in address order. Returns the block under the mouse.
    fn strip(&self, ui: &mut Ui, w: f32) -> Option<u64> {
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 116.0), egui::Sense::hover());
        let p = ui.painter_at(rect);
        let mut objs: Vec<&Obj> = self.snap.objs[1..].iter().collect();
        objs.sort_by_key(|o| o.addr);
        let first = objs.first()?.addr;
        let tw = ((w - 4.0) / objs.len() as f32).min(84.0);
        let base = rect.bottom() - 42.0;
        let tile = |i: usize| Rect::from_min_size(pos2(rect.left() + i as f32 * tw, base), vec2(tw - 5.0, 24.0));
        let mut over = None;
        for (i, o) in objs.iter().enumerate() {
            let r = tile(i);
            let hot = (0..o.words.len()).map(|k| self.hot(o.addr + k as u64 * 8)).fold(0.0, f32::max);
            let c = if o.freed { Color32::from_rgb(50, 32, 36) } else { BOX };
            p.rect_filled(r, CornerRadius::same(3), c.lerp_to_gamma(GLOW, hot * 0.45));
            if self.picked == Some(o.addr) {
                p.rect_stroke(r, CornerRadius::same(3), Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Inside);
            }
            let name = match o.ty {
                Ty::Items | Ty::Buckets => format!("[{}]", o.words.len()),
                _ => value(o.words[0]),
            };
            p.with_clip_rect(r).text(r.center(), Align2::CENTER_CENTER, name, FontId::monospace(11.0), if o.freed { RED } else { TEXT });
            let label = if i == 0 { short(o.addr) } else { distance(o.addr - first) };
            p.text(r.center_bottom() + vec2(0.0, 9.0), Align2::CENTER_CENTER, label, FontId::monospace(9.0), MUTED);
            if resp.hover_pos().is_some_and(|m| r.contains(m)) {
                over = Some(o.addr);
            }
            // One arc per block it points at.
            let mut done = Vec::new();
            for k in 0..o.words.len() {
                let Some(j) = self.snap.target(o, k).and_then(|t| objs.iter().position(|x| x.addr == t.addr)) else { continue };
                if j == i || done.contains(&j) {
                    continue;
                }
                done.push(j);
                let up = (16.0 + (j as f32 - i as f32).abs() * 9.0).min(86.0);
                let lean = if j > i { 6.0 } else { -6.0 };
                let (a, b) = (r.center_top() + vec2(lean, 0.0), tile(j).center_top() - vec2(lean, 1.0));
                arrow(&p, a, b, [vec2(0.0, -up); 2], self.ink(o, k, BLUE).gamma_multiply(0.8), 1.3);
            }
        }
        over
    }

    /// The bytes of one block, as they lie in memory.
    fn bytes(&self, ui: &mut Ui, o: &Obj, latest: u64) {
        ui.label(RichText::new(format!("{} at {:#x}, {} bytes{}", type_name(o.ty), o.addr, o.words.len() * 8, if o.freed { ", freed" } else { "" })).color(if o.freed { RED } else { TEXT }));
        const ROWS: usize = 6;
        let hot = if o.has(latest) { ((latest - o.addr) / 8) as usize } else { 0 };
        let from = hot.saturating_sub(ROWS / 2).min(o.words.len().saturating_sub(ROWS));
        for (i, w) in o.words.iter().enumerate().skip(from).take(ROWS) {
            let (name, kind) = field(self.snap.scene(), o.ty, i);
            let c = TEXT.lerp_to_gamma(GLOW, self.hot(o.addr + i as u64 * 8));
            let hex: Vec<String> = w.to_le_bytes().iter().map(|b| format!("{b:02x}")).collect();
            let means = match kind {
                Kind::Num => value(*w),
                _ if *w == 0 => "null".into(),
                _ => short(*w),
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.label(RichText::new(format!("+{:<3}", i * 8)).monospace().size(11.0).color(MUTED));
                ui.label(RichText::new(hex.join(" ")).monospace().size(11.0).color(c));
                ui.add(egui::Label::new(RichText::new(format!("{name} {means}")).size(11.5).color(if kind == Kind::Num { MUTED } else { BLUE })).truncate());
            });
        }
        muted(ui, if o.words.len() > ROWS { format!("words {from} to {} of {}, lowest byte first", from + ROWS - 1, o.words.len()) } else { "8 bytes a line, lowest byte first".into() });
    }
}

fn change_text(c: &Change) -> String {
    let show = |v: u64| match (c.pointer, v) {
        (true, 0) => "null".to_string(),
        (true, v) => short(v),
        _ => value(v),
    };
    let place = if c.ty == Ty::Vars { String::new() } else { format!("{} ", short(c.addr)) };
    format!("{place}{}: {} → {}", c.name, show(c.old), show(c.new))
}

impl Gui {
    pub(super) fn pointers(&mut self, ui: &mut Ui) {
        self.header(ui, "Pointers", false);
        let ctx = ui.ctx().clone();
        let v = &mut self.pointers;
        ui.horizontal_wrapped(|ui| {
            for (i, s) in SCENES.iter().enumerate() {
                if ui.selectable_label(v.scene == i, s.name).clicked() {
                    v.scene = i;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let run = v.playing && !self.paused;
            if ui.button(if run { "⏸ Pause" } else { "▶ Play" }).clicked() {
                v.playing = !run;
                self.paused = false;
            }
            if ui.button("Step →").on_hover_text("Run one line (right arrow key)").clicked() {
                v.step();
            }
            ui.add_space(8.0);
            ui.add_enabled(!v.full, egui::Slider::new(&mut v.speed, 0.5..=60.0).logarithmic(true).max_decimals(1).suffix(" steps/s"));
            ui.checkbox(&mut v.full, "Full speed").on_hover_text("No waiting: the program runs as fast as the CPU allows. Uses one core while this view is open.");
        });
        muted(ui, SCENES[v.scene].about);

        v.lens.keep(&ctx);
        let state = Arc::clone(&v.lens.state);
        let mut s = state.lock().unwrap();
        s.scene = v.scene;
        s.playing = v.playing && !self.mon.wants.idle.load(Relaxed);
        s.delay = if v.full { Duration::ZERO } else { Duration::from_secs_f32(1.0 / v.speed) };
        if let Some(e) = s.error.clone() {
            ui.add_space(8.0);
            ui.label(RichText::new(e).color(YELLOW));
            if ui.button("Try again").clicked() {
                s.error = None;
            }
            return;
        }
        let Some(snap) = s.snap.clone().filter(|p| p.scene == v.scene) else {
            ui.spinner();
            return;
        };
        let fast = s.playing && (v.full || s.steps_per_s > TOO_FAST);
        let glow: HashMap<u64, f32> = s.glow.iter().map(|(a, t)| (*a, 1.0 - t.elapsed().as_secs_f32() / GLOW_SECS)).filter(|g| g.1 > 0.0 && !fast).collect();
        let (log, latest, pid): (Vec<Change>, _, _) = (s.log.iter().take(5).cloned().collect(), s.latest, s.pid);
        let rates = (s.steps_per_s, s.looks_per_s);
        drop(s);

        v.arrange(&snap);
        // At full speed every frame is a still of its own: nothing to glide between.
        let moving = v.glide(if fast { 10.0 } else { ui.input(|i| i.stable_dt).min(0.1) });
        if moving || !glow.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(if moving { 16 } else { 40 }));
        }
        let picked = v.hover.or(v.pinned).filter(|a| snap.find(*a).is_some());
        let shown = picked.or_else(|| snap.find(latest).map(|o| o.addr)).unwrap_or(snap.objs[0].addr);
        let paint = Paint { snap: &snap, glow, picked };

        const SIDE: f32 = 340.0;
        let wide = ui.available_width() >= 640.0 + SIDE;
        let w = if wide { ui.available_width() - SIDE - 14.0 } else { ui.available_width() };
        let mut hover = None;
        let panel = |ui: &mut Ui| {
            card(ui, "THE PROGRAM", |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (i, l) in snap.scene().code.iter().enumerate() {
                    let on = i == snap.line && !fast;
                    let c = if on { Color32::BLACK } else if l.starts_with(' ') { TEXT } else { MUTED };
                    let mut t = RichText::new(*l).monospace().size(11.0).color(c);
                    if on {
                        t = t.background_color(GLOW);
                    }
                    ui.label(t);
                }
                if fast {
                    muted(ui, "Too fast to mark the line that runs.");
                }
            });
            ui.add_space(8.0);
            card(ui, "BYTES", |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.spacing_mut().interact_size.y = 13.0;
                if let Some(o) = snap.find(shown) {
                    paint.bytes(ui, o, latest);
                }
            });
            ui.add_space(8.0);
            card(ui, "LAST WRITES SEEN", |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for c in &log {
                    ui.label(RichText::new(change_text(c)).monospace().size(11.0).color(if c.pointer { TEXT } else { MUTED }));
                }
            });
        };
        let stats = format!(
            "Read live from the process diskclean-lab ({pid}): {} steps/s, {:.0} looks/s{}",
            if rates.0 >= 1e6 { format!("{:.1} million", rates.0 / 1e6) } else { format!("{:.0}", rates.0) },
            rates.1,
            if rates.0 > rates.1 * 2.0 && rates.1 > 0.0 { format!(", so 1 step in {:.0} is seen", rates.0 / rates.1) } else { String::new() }
        );
        let spots = &v.spots;
        let mut clicked = None;
        let mut canvas = |ui: &mut Ui| {
            let h = (ui.clip_rect().bottom() - ui.cursor().top() - BELOW).max(430.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(w, h), egui::Sense::click());
            let p = ui.painter_at(rect);
            let origin = rect.min + vec2(18.0, TOP);
            let place = |a: u64| spots.get(&a).map(|s| origin + s.at.to_vec2());
            let vars = rect.min + vec2(4.0, 4.0);
            for o in &snap.objs[1..] {
                if let Some(at) = place(o.addr) {
                    paint.block(&p, o, at);
                    if resp.hover_pos().is_some_and(|m| Rect::from_min_size(at, extent(o)).expand(3.0).contains(m)) {
                        hover = Some(o.addr);
                    }
                }
            }
            paint.block(&p, &snap.objs[0], vars);
            for o in &snap.objs[1..] {
                if let Some(at) = place(o.addr) {
                    paint.arrows(&p, o, at, &place);
                }
            }
            paint.arrows(&p, &snap.objs[0], vars, &place);
            for o in &snap.objs[1..] {
                if let Some(at) = place(o.addr) {
                    paint.label(&p, o, at);
                }
            }
            if resp.hover_pos().is_some_and(|m| Rect::from_min_size(vars, extent(&snap.objs[0])).contains(m)) {
                hover = Some(snap.objs[0].addr);
            }
            if resp.clicked() {
                clicked = Some(hover);
            }
            muted(ui, "The same blocks in address order, with their distance from the first");
            hover = hover.or(paint.strip(ui, w));
            ui.horizontal_wrapped(|ui| {
                swatch(ui, ACCENT, "pointer in a variable");
                swatch(ui, BLUE, "pointer in a block");
                swatch(ui, GLOW, "just written");
                swatch(ui, RED, "points at freed memory");
            });
            ui.label(RichText::new(&stats).color(MUTED).size(12.0));
        };
        if wide {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(w);
                    canvas(ui);
                });
                ui.vertical(|ui| {
                    ui.set_width(SIDE);
                    panel(ui);
                });
            });
        } else {
            canvas(ui);
            panel(ui);
        }
        v.hover = hover;
        if let Some(c) = clicked {
            v.pinned = if v.pinned == c { None } else { c };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::lens::tests::run;

    #[test]
    fn blocks_do_not_overlap_once_settled() {
        for i in 0..SCENES.len() {
            let mut v = Pointers::default();
            run(i, 2500, |s| {
                v.arrange(s);
                let r: Vec<(u64, Rect)> = s.objs[1..].iter().map(|o| (o.addr, Rect::from_min_size(v.spots[&o.addr].to, extent(o)))).collect();
                for (k, (a, x)) in r.iter().enumerate() {
                    assert!(x.left() >= 0.0 && x.right() <= 645.0 && x.bottom() <= 330.0, "{} line {}: {a:#x} at {x:?}", s.scene().name, s.line);
                    for (b, y) in &r[k + 1..] {
                        assert!(!x.shrink(1.0).intersects(y.shrink(1.0)), "{} line {}: {a:#x} {x:?} on {b:#x} {y:?}", s.scene().name, s.line);
                    }
                }
            });
        }
    }

    #[test]
    fn edge_is_on_the_near_side() {
        let r = Rect::from_min_size(pos2(100.0, 0.0), vec2(20.0, 20.0));
        assert!((edge(pos2(0.0, 10.0), r).x - 99.0).abs() < 0.1);
        assert!((edge(pos2(300.0, 10.0), r).x - 121.0).abs() < 0.1);
        assert_eq!(distance(2048), "+2K");
        assert_eq!(value(42), "42");
        assert_eq!(short(0x6000_0012_a4c0), "…2a4c0");
    }
}
