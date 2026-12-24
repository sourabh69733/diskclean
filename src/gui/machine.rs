//! The machine under the town: the parts of the chip, with the traffic
//! between them. Every moving thing stands for a number the chip counted
//! (see chip.rs); only the places are made up.

use super::*;
use crate::chip::{Core, Feed, Machine, Traffic, Who, EVERYONE};
use egui::{pos2, vec2, Align2, FontId, Pos2, Rect};

const SUN: Color32 = Color32::from_rgb(255, 226, 125);
const DESK: Color32 = Color32::from_rgb(133, 96, 60);
const STORE: Color32 = Color32::from_rgb(29, 158, 117);
const TRUCK: Color32 = Color32::from_rgb(239, 159, 39);
const BOX: Color32 = Color32::from_rgb(26, 29, 37);
const ROAD: Color32 = Color32::from_rgb(48, 52, 62);
const FAST: Color32 = Color32::from_rgb(55, 138, 221);
const CALM: Color32 = Color32::from_rgb(93, 202, 165);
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

#[derive(Default)]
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
    /// Turn of each worker's hammer.
    turn: Vec<f32>,
    gpu: f32,
    /// Last numbers, and when they came: devices knock then.
    seen: Option<(Machine, Instant)>,
    frame: Option<Instant>,
    pockets: Option<[Option<u64>; 2]>,
}

impl View {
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
        self.turn.resize(m.cores.len(), 0.0);
        self.seen = Some((m.clone(), Instant::now()));
    }

    /// Moves everything by `dt` seconds. True while something moves.
    fn animate(&mut self, dt: f32) -> bool {
        let Some((m, _)) = &self.seen else { return false };
        let rates = self.rates(m);
        let mut moving = false;
        for (i, c) in m.cores.iter().enumerate() {
            self.shown[i] += (c.busy - self.shown[i]) * (dt * 5.0).min(1.0);
            if self.shown[i] >= ASLEEP {
                self.turn[i] = (self.turn[i] + dt * (1.0 + 9.0 * self.shown[i])) % std::f32::consts::TAU;
                moving = true;
            }
        }
        self.gpu += (m.gpu.unwrap_or(0.0) - self.gpu) * (dt * 5.0).min(1.0);
        for c in &mut self.carts {
            c.at += dt / TRIP;
        }
        self.carts.retain(|c| c.at < 1.0);
        for (road, r) in rates.iter().enumerate() {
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

        let size = vec2(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(600.0));
        let (all, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let p = ui.painter_at(all);
        let u = (all.width() / 1000.0).clamp(0.75, 1.3);
        let x = |k: f32| all.left() + all.width() * k;
        let y = |k: f32| all.top() + (all.height() - 50.0) * k;
        let part = |a: f32, b: f32, c: f32, d: f32| Rect::from_min_max(pos2(x(a), y(b)), pos2(x(c), y(d)));
        let door = part(0.0, 0.0, 0.18, 0.60);
        let fast = part(0.21, 0.0, 0.395, 0.34);
        let calm = part(0.415, 0.0, 0.60, 0.34);
        let paint = part(0.62, 0.0, 0.765, 0.34);
        let screen = part(0.85, 0.0, 1.0, 0.34);
        let desk = part(0.21, 0.50, 0.765, 0.64);
        let store = part(0.37, 0.82, 0.605, 0.98);

        // Roads, two lanes each.
        let up = |r: Rect| (r.center_bottom(), pos2(r.center().x, desk.top()));
        let lanes = |road: Road| -> (Pos2, Pos2) {
            let (a, b, side) = match road {
                Road::FastRead | Road::FastWrite => (up(fast).1, up(fast).0, road == Road::FastRead),
                Road::CalmRead | Road::CalmWrite => (up(calm).1, up(calm).0, road == Road::CalmRead),
                Road::PaintRead | Road::PaintWrite => (up(paint).1, up(paint).0, road == Road::PaintRead),
                Road::Load | Road::Save => (store.center_top(), pos2(store.center().x, desk.bottom()), road == Road::Load),
                Road::Show => return (pos2(paint.right(), paint.center().y), pos2(screen.left(), screen.center().y)),
            };
            let d = vec2(9.0 * u, 0.0);
            if side { (a - d, b - d) } else { (b + d, a + d) }
        };
        for (a, b) in [up(fast), up(calm), up(paint), (pos2(store.center().x, desk.bottom()), store.center_top())] {
            p.rect_filled(Rect::from_min_max(a, b).expand2(vec2(20.0 * u, 0.0)), CornerRadius::ZERO, ROAD);
        }
        let (a, b) = lanes(Road::Show);
        p.rect_filled(Rect::from_min_max(a, b).expand2(vec2(0.0, 11.0 * u)), CornerRadius::ZERO, ROAD);
        for c in &self.carts {
            let road = ROADS[c.road];
            let (a, b) = lanes(road);
            let at = a + (b - a) * c.at;
            match road {
                Road::Load | Road::Save => {
                    p.rect_filled(Rect::from_center_size(at, vec2(11.0, 15.0) * u), CornerRadius::same(2), TRUCK);
                }
                Road::Show => {
                    p.rect(Rect::from_center_size(at, vec2(15.0, 11.0) * u), CornerRadius::same(1), BLUE, Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Inside);
                }
                _ => {
                    p.circle_filled(at, 5.0 * u, SUN);
                }
            }
        }

        let hover = |r: Rect, id: &str, text: String| {
            ui.interact(r, ui.scope_id().with(("machine", id)), egui::Sense::hover()).on_hover_ui_at_pointer(|ui| {
                ui.set_max_width(320.0);
                ui.label(text);
            });
        };
        let none = || "not readable on this Mac".to_string();
        let speed = |t: Option<Traffic>| t.map_or_else(none, gbs);

        // Workers.
        for (is_fast, r, name, color, size, flow, words) in [
            (true, fast, "Fast workers", FAST, pockets[0], m.fast, "The strongest parts of the chip (performance cores). They wake up for heavy work and need more energy."),
            (false, calm, "Calm workers", CALM, pockets[1], m.calm, "Smaller parts of the chip (efficiency cores). They do the everyday work and save battery."),
        ] {
            panel(&p, r, name, u);
            let team: Vec<(usize, &Core)> = m.cores.iter().enumerate().filter(|c| c.1.fast == is_fast).collect();
            let inner = Rect::from_min_max(r.min + vec2(8.0, 30.0) * u, r.max - vec2(8.0, 46.0) * u);
            let rows = team.len().div_ceil(6).max(1);
            let cols = team.len().div_ceil(rows).max(1);
            let cell = vec2(inner.width() / cols as f32, inner.height() / rows as f32);
            for (k, (i, _)) in team.iter().enumerate() {
                let at = inner.min + vec2(cell.x * (k % cols) as f32, cell.y * (k / cols) as f32);
                worker(&p, Rect::from_min_size(at, cell), color, self.shown[*i], self.turn[*i]);
            }
            let awake = team.iter().filter(|c| c.1.busy >= ASLEEP).count();
            let load = team.iter().map(|c| c.1.busy).sum::<f32>() / team.len().max(1) as f32;
            let line = if team.is_empty() { none() } else { format!("{:.0}% busy", load * 100.0) };
            p.text(r.center_bottom() - vec2(0.0, 25.0 * u), Align2::CENTER_BOTTOM, line, FontId::proportional(14.0 * u), TEXT);
            let pocket = size.map_or(String::new(), |s| format!("pocket: {:.0} MB", s as f64 / 1048576.0));
            p.text(r.center_bottom() - vec2(0.0, 7.0 * u), Align2::CENTER_BOTTOM, pocket, FontId::proportional(12.0 * u), MUTED);
            let each = team.iter().enumerate().map(|(k, (_, c))| {
                let at = c.ghz.filter(|_| c.busy >= ASLEEP).map_or(String::new(), |g| format!(" at {g:.1} GHz"));
                format!("\n{}: {:.0}%{at}", k + 1, c.busy * 100.0)
            });
            hover(r, name, format!("{words}\n\n{awake} of {} working now{}\n\nTheir pocket (cache) keeps what they use most, very close. What is not in there comes from the desk: {}", team.len(), each.collect::<String>(), speed(flow)));
        }

        // Painter and screen.
        panel(&p, paint, "Painter", u);
        journey::art(&p, 4, paint.center() - vec2(0.0, 4.0 * u), u * 0.95, self.gpu.clamp(0.0, 1.0));
        p.text(paint.center_bottom() - vec2(0.0, 25.0 * u), Align2::CENTER_BOTTOM, m.gpu.map_or_else(none, |g| format!("{:.0}% busy", g * 100.0)), FontId::proportional(14.0 * u), TEXT);
        hover(paint, "painter", format!("The GPU. It gives every dot of every window its color.\n\nTo and from the desk: {}\n\nThe more dots of the picture are filled, the busier it is.", speed(m.painter)));
        panel(&p, screen, "Screen", u);
        journey::art(&p, 5, screen.center() - vec2(0.0, 4.0 * u), u * 0.95, if m.frames.is_some_and(|f| f >= 1.0) { 1.0 } else { 0.0 });
        p.text(screen.center_bottom() - vec2(0.0, 25.0 * u), Align2::CENTER_BOTTOM, m.frames.map_or_else(none, |f| format!("{f:.0} pictures a second")), FontId::proportional(14.0 * u), TEXT);
        hover(screen, "screen", "New pictures the built-in screen got. When nothing on it changes, it needs fewer of them.".into());

        // The desk, as full as the memory is.
        p.rect(desk, CornerRadius::same(6), DESK.gamma_multiply(0.45), Stroke::new(2.0, DESK), egui::StrokeKind::Inside);
        let full = if total > 0 { (used as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
        let inside = desk.shrink(4.0);
        p.rect_filled(Rect::from_min_size(inside.min, vec2(inside.width() * full, inside.height())), CornerRadius::same(4), DESK);
        p.text(desk.center() - vec2(0.0, 2.0), Align2::CENTER_BOTTOM, "The desk: memory", FontId::proportional(18.0 * u), Color32::WHITE);
        p.text(desk.center() + vec2(0.0, 2.0), Align2::CENTER_TOP, format!("{} of {} in use · moving {}", super::size(used), super::size(total), speed(m.memory)), FontId::proportional(14.0 * u), TEXT);
        hover(desk, "desk", "Everyone in the chip works from this one desk (RAM). It is big and quick, but not as close as a pocket.\n\nThe number counts everything carried to it and away from it, also by parts not drawn here. So the roads need not add up to it.\n\nmacOS does not say which app the traffic belongs to.".into());

        // The warehouse.
        p.rect(store, CornerRadius::same(6), STORE.gamma_multiply(0.55), Stroke::new(2.0, STORE), egui::StrokeKind::Inside);
        p.text(store.center() - vec2(0.0, 2.0), Align2::CENTER_BOTTOM, "Warehouse: SSD", FontId::proportional(18.0 * u), Color32::WHITE);
        p.text(store.center() + vec2(0.0, 2.0), Align2::CENTER_TOP, m.ssd.map_or_else(none, |s| format!("out {}/s · in {}/s", super::size(s.0 as u64), super::size(s.1 as u64))), FontId::proportional(13.0 * u), TEXT);
        hover(store, "store", "Files live here, also when the Mac is off. It is far from the workers, so things are first brought to the desk.\n\nOut: read from the SSD. In: written to it.".into());

        // The door.
        panel(&p, door, "Knock, knock!", u);
        let rows = 5.0;
        let step = (door.height() - 44.0 * u) / rows;
        let beat = if live { since.elapsed().as_secs_f32() } else { 9.0 };
        for (i, w) in EVERYONE.iter().enumerate() {
            let (name, why) = match w {
                Who::Trackpad => ("Trackpad", "It felt a finger. The built-in keyboard probably knocks here too; that was not tested."),
                Who::Ssd => ("SSD", "Something was read or written, or it needs a new order."),
                Who::Screen => ("Screen", "It is ready for the next picture."),
                Who::Gpu => ("Painter", "A picture is done, or it needs more work."),
                Who::Others => ("Others", "Sound, sensors, USB, power and more. macOS does not list knocks from Wi-Fi."),
            };
            let row = Rect::from_min_size(door.min + vec2(0.0, 36.0 * u + step * i as f32), vec2(door.width(), step));
            let n = m.knocks.map(|k| k[i]);
            let c = row.left_center() + vec2(26.0 * u, 0.0);
            let on = n.is_some_and(|n| n >= 0.5);
            p.circle_filled(c, 7.0 * u, if on { SUN } else { ROAD });
            if on && beat < 0.7 {
                p.circle_stroke(c, (7.0 + 14.0 * beat / 0.7) * u, Stroke::new(2.0, SUN.gamma_multiply(1.0 - beat / 0.7)));
            }
            p.text(row.left_center() + vec2(48.0 * u, -1.0), Align2::LEFT_BOTTOM, name, FontId::proportional(15.0 * u), TEXT);
            p.text(row.left_center() + vec2(48.0 * u, 1.0), Align2::LEFT_TOP, n.map_or_else(|| "not readable".into(), knocks), FontId::proportional(12.5 * u), MUTED);
            hover(row, name, format!("{why}\n\nA knock (interrupt) makes a worker stop for a tiny moment and look who is there."));
        }

        let y = all.bottom() - 34.0;
        let mut x = all.left();
        for (color, what) in [(SUN, format!("cart = {} of memory traffic", carried(self.cart))), (TRUCK, format!("truck = {} of files", super::size(self.truck as u64))), (BLUE, format!("one small picture = {PICTURES:.0} real ones"))] {
            p.circle_filled(pos2(x + 5.0, y + 8.0), 5.0, color);
            x = p.text(pos2(x + 15.0, y), Align2::LEFT_TOP, what, FontId::proportional(13.0), TEXT).right() + 22.0;
        }
        p.text(pos2(all.left(), y + 18.0), Align2::LEFT_TOP, "Counted by the chip, read once a second. The places are simplified, and real data is far faster than these carts.", FontId::proportional(12.0), MUTED);
    }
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

fn panel(p: &egui::Painter, r: Rect, name: &str, u: f32) {
    p.rect(r, CornerRadius::same(8), BOX, Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
    p.text(r.center_top() + vec2(0.0, 8.0 * u), Align2::CENTER_TOP, name, FontId::proportional(16.0 * u), Color32::WHITE);
}

/// A worker at a bench. The hammer swings as fast as the core is busy, and
/// the bar beside shows the same number.
fn worker(p: &egui::Painter, r: Rect, color: Color32, busy: f32, turn: f32) {
    let u = (r.width() / 48.0).min(r.height() / 92.0);
    let c = r.center();
    let q = |x: f32, y: f32| c + vec2(x, y) * u;
    let awake = busy >= ASLEEP;
    let body = if awake { color } else { color.gamma_multiply(0.35) };
    p.circle_filled(q(-5.0, -16.0), 8.0 * u, if awake { Color32::from_rgb(240, 205, 170) } else { Color32::from_rgb(120, 104, 90) });
    p.rect_filled(Rect::from_min_max(q(-14.0, -6.0), q(4.0, 22.0)), CornerRadius::same((5.0 * u) as u8), body);
    p.rect_filled(Rect::from_min_max(q(-20.0, 22.0), q(20.0, 27.0)), CornerRadius::same(1), DESK);
    if awake {
        let a = -0.9 + 0.75 * turn.sin();
        let hand = q(1.0, 2.0);
        let tip = hand + vec2(a.cos(), a.sin()) * 17.0 * u;
        p.line_segment([hand, tip], Stroke::new(3.0 * u, body));
        p.circle_filled(tip, 4.0 * u, Color32::from_rgb(190, 196, 208));
    } else {
        p.text(q(5.0, -20.0), Align2::LEFT_CENTER, "z", FontId::proportional(13.0 * u), MUTED);
    }
    let bar = Rect::from_min_max(q(-20.0, 32.0), q(20.0, 37.0));
    p.rect_filled(bar, CornerRadius::same(2), ROAD);
    p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * busy.clamp(0.0, 1.0), bar.height())), CornerRadius::same(2), if awake { SUN } else { ROAD });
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
}
