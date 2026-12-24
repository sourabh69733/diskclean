//! A journey: one key press followed from the finger to the screen, slowed
//! down. Real times where they can be read, and it says where they cannot.

use super::*;
use block2::RcBlock;
use eframe::{egui_wgpu, wgpu};
use egui::{pos2, vec2, Align2, FontId, Pos2, Rect, Shape};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSScreen};
use std::ptr::NonNull;

const SUN: Color32 = Color32::from_rgb(255, 226, 125);
const WALL: Color32 = Color32::from_rgb(55, 138, 221);
const DIM: Color32 = Color32::from_rgb(58, 64, 80);
const PAPER: Color32 = Color32::from_rgb(232, 236, 244);
/// Time for one step of the replay, and the part of it that moves.
const STEP: f32 = 4.0;
const MOVE: f32 = 1.8;
const SPACE: u16 = 49;

/// Clock readings of one press, in seconds since start-up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Press {
    /// macOS stamped the key.
    stamped: Option<f64>,
    /// macOS handed it to diskclean.
    arrived: Option<f64>,
    /// diskclean had the new picture worked out.
    drawn: Option<f64>,
    /// The GPU was done with it.
    painted: Option<f64>,
    /// Instructions diskclean ran between `arrived` and `drawn`.
    work: Option<u64>,
    work_from: Option<u64>,
    dots: u64,
}

impl Press {
    /// Seconds between two readings; None if one is missing or they make no
    /// sense (an event that was replayed or stamped by another clock).
    fn gap(a: Option<f64>, b: Option<f64>) -> Option<f64> {
        Some(b? - a?).filter(|d| (0.0..3.0).contains(d))
    }

    /// Real time of each step, where it was measured.
    fn times(&self) -> [Option<f64>; 6] {
        [None, None, Self::gap(self.stamped, self.arrived), Self::gap(self.arrived, self.drawn), Self::gap(self.drawn, self.painted), None]
    }

    fn total(&self) -> Option<f64> {
        self.times()[2..5].iter().try_fold(0.0, |s, t| Some(s + (*t)?))
    }
}

struct Step {
    name: &'static str,
    title: &'static str,
    /// What happens, for a child.
    words: &'static str,
    /// The clock behind the number, or why there is none.
    source: &'static str,
    measured: bool,
}

const STEPS: [Step; 6] = [
    Step {
        name: "Keyboard",
        title: "Your finger presses a key",
        words: "Under the key, a tiny switch closes. The keyboard notices and sends a number that means: space bar.",
        source: "This happens inside the keyboard. No program can put a clock there.",
        measured: false,
    },
    Step {
        name: "Knock",
        title: "Knock, knock!",
        words: "The keyboard knocks on the chip's door. The chip stops its work for a tiny moment to listen. Grown-ups call this an interrupt.",
        source: "macOS does not tell apps when the knock came.",
        measured: false,
    },
    Step {
        name: "macOS",
        title: "macOS carries the message",
        words: "macOS writes down the time. Then it looks which window is in front, and hands the key to that app.",
        source: "From the time macOS stamped on the key until diskclean got it.",
        measured: true,
    },
    Step {
        name: "App",
        title: "The app wakes up",
        words: "diskclean was waiting. Now it sees the key and works out what the new picture should look like.",
        source: "From getting the key until the new picture was worked out.",
        measured: true,
    },
    Step {
        name: "Painter",
        title: "The painter colors the picture",
        words: "A special part of the chip, the GPU, gives every dot of this window its color.",
        source: "Until the GPU said it was done. Waiting for an empty canvas is part of it.",
        measured: true,
    },
    Step {
        name: "Screen",
        title: "The screen shows it",
        words: "The screen changes its picture many times a second. At the next change, you saw the key go down.",
        source: "macOS does not tell this window when its picture was really shown.",
        measured: false,
    },
];

fn ms(s: f64) -> String {
    if s < 0.01 { format!("{:.1} ms", s * 1e3) } else { format!("{:.0} ms", s * 1e3) }
}

fn millions(n: u64) -> String {
    if n < 1_000_000 { format!("{} thousand", (n / 1000).max(1)) } else { format!("{:.1} million", n as f64 / 1e6) }
}

/// Asks macOS to show us the space bar's events on their way into this
/// program, for their time stamp. Only this window's keys pass here, and only
/// two clock readings are kept.
struct Ear {
    token: Retained<AnyObject>,
}

impl Ear {
    fn new(press: &Arc<Mutex<Press>>) -> Option<Ear> {
        let press = Arc::clone(press);
        let heard = RcBlock::new(move |e: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a valid event for the length of the call.
            let ev = unsafe { e.as_ref() };
            if ev.keyCode() == SPACE && !ev.isARepeat() {
                *press.lock().unwrap() = Press { stamped: Some(ev.timestamp()), arrived: Some(sys::uptime()), work_from: sys::instructions(), ..Press::default() };
            }
            e.as_ptr()
        });
        // SAFETY: the block returns the event it was given.
        let token = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &heard) }?;
        Some(Ear { token })
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        // SAFETY: the token of our own monitor, removed once.
        unsafe { NSEvent::removeMonitor(&self.token) };
    }
}

/// Test hook: a space bar event from this program itself, stamped now.
pub(super) fn press_space() {
    let Some(main) = objc2::MainThreadMarker::new() else { return };
    let app = objc2_app_kit::NSApplication::sharedApplication(main);
    let window = app.keyWindow().or_else(|| app.windows().firstObject()).map_or(0, |w| w.windowNumber());
    let text = objc2_foundation::NSString::from_str(" ");
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            objc2_foundation::NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            sys::uptime(),
            window,
            None,
            &text,
            &text,
            false,
            SPACE,
        );
        if let Some(e) = e {
            app.postEvent_atStart(&e, false);
        }
    }
}

/// Goes along with the frame that answers the press, and notes when the GPU
/// is done with it.
struct Finish {
    press: Arc<Mutex<Press>>,
    ctx: egui::Context,
    once: AtomicBool,
}

impl egui_wgpu::CallbackTrait for Finish {
    fn prepare(&self, device: &wgpu::Device, _: &wgpu::Queue, screen: &egui_wgpu::ScreenDescriptor, encoder: &mut wgpu::CommandEncoder, _: &mut egui_wgpu::CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if self.once.swap(true, Relaxed) {
            return Vec::new();
        }
        let drawn = Some(sys::uptime());
        {
            let mut p = self.press.lock().unwrap();
            p.drawn = drawn;
            p.work = sys::instructions().zip(p.work_from).map(|(b, a)| b.saturating_sub(a));
            p.dots = screen.size_in_pixels.iter().map(|x| *x as u64).product();
        }
        let done = Arc::new(AtomicBool::new(false));
        let (press, ctx, flag) = (Arc::clone(&self.press), self.ctx.clone(), Arc::clone(&done));
        encoder.on_submitted_work_done(move || {
            // A newer press has its own picture.
            let mut p = press.lock().unwrap();
            if p.drawn == drawn {
                p.painted = Some(sys::uptime());
            }
            drop(p);
            flag.store(true, Relaxed);
            ctx.request_repaint();
        });
        // wgpu only looks for finished work when asked.
        let device = device.clone();
        std::thread::spawn(move || {
            // Longer than a covered window makes the GPU wait.
            for _ in 0..10_000 {
                let _ = device.poll(wgpu::PollType::Poll);
                if done.load(Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        Vec::new()
    }

    fn paint(&self, _: egui::PaintCallbackInfo, _: &mut wgpu::RenderPass<'static>, _: &egui_wgpu::CallbackResources) {}
}

pub(super) struct Journey {
    press: Arc<Mutex<Press>>,
    _ear: Option<Ear>,
    /// Start of the replay.
    start: Option<Instant>,
    /// A step picked by hand; the replay stops there.
    held: Option<usize>,
    /// Totals of earlier presses.
    past: Vec<f64>,
    noted: bool,
    hz: u32,
}

impl Journey {
    pub fn open() -> Journey {
        let press = Arc::new(Mutex::new(Press::default()));
        let hz = objc2::MainThreadMarker::new().and_then(NSScreen::mainScreen).map_or(60, |s| s.maximumFramesPerSecond().max(1) as u32);
        Journey { _ear: Ear::new(&press), press, start: None, held: None, past: Vec::new(), noted: false, hz }
    }

    /// Step on stage and how far it is, 0 to 1. None before the first press.
    fn now(&self) -> Option<(usize, f32)> {
        let t = self.start?.elapsed().as_secs_f32();
        if let Some(i) = self.held {
            return Some((i, 1.0));
        }
        Some(at(t))
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let pressed = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Space, pressed: true, repeat: false, .. })));
        if pressed {
            (self.start, self.held, self.noted) = (Some(Instant::now()), None, false);
            // Without a stamp of its own (test input), old readings are not this press.
            let mut p = self.press.lock().unwrap();
            if p.drawn.is_some() {
                *p = Press::default();
            }
        }
        let press = *self.press.lock().unwrap();
        if let Some(t) = press.total().filter(|_| !self.noted) {
            self.noted = true;
            // Test hook: DISKCLEAN_JOURNEY=print writes the times out.
            if std::env::var_os("DISKCLEAN_JOURNEY").is_some_and(|v| v == "print") {
                eprintln!("{} = {}, {} instructions", press.times()[2..5].iter().map(|t| ms(t.unwrap_or(0.0))).collect::<Vec<_>>().join(" + "), ms(t), press.work.unwrap_or(0));
            }
            self.past.push(t);
        }
        let now = self.now();
        let size = vec2(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(560.0));
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        let p = ui.painter_at(rect);
        if pressed {
            p.add(egui_wgpu::Callback::new_paint_callback(rect, Finish { press: Arc::clone(&self.press), ctx: ctx.clone(), once: AtomicBool::new(false) }));
        }

        // The six places on the way.
        let gap = rect.width() / 6.0;
        let u = (gap / 160.0).clamp(0.7, 1.15);
        let road = rect.top() + 230.0;
        let place = |i: usize| pos2(rect.left() + gap * (i as f32 + 0.5), road);
        p.line_segment([place(0), place(5)], Stroke::new(3.0, LINE));
        let step = now.map(|n| n.0);
        for (i, s) in STEPS.iter().enumerate() {
            let on = match now {
                // The very first picture already shows the key down: it is the
                // answer to the press whose times are taken.
                Some((0, k)) if i == 0 => (k * STEP / MOVE).clamp(0.01, 1.0),
                Some((n, k)) if n == i => ((k * STEP - 0.6) / (MOVE - 0.6)).clamp(0.0, 1.0),
                Some((n, _)) if n > i => 1.0,
                _ => 0.0,
            };
            let c = place(i);
            art(&p, i, c - vec2(0.0, 105.0 * u), u, on);
            let active = step == Some(i);
            p.circle(c, 7.0, if on > 0.0 { SUN } else { DIM }, Stroke::NONE);
            p.text(c + vec2(0.0, 16.0), Align2::CENTER_TOP, s.name, FontId::proportional(16.0), if active { Color32::WHITE } else { MUTED });
            let t = press.times()[i].filter(|_| step.is_some_and(|n| n >= i));
            p.text(c + vec2(0.0, 38.0), Align2::CENTER_TOP, t.map_or(String::new(), ms), FontId::proportional(13.0), GREEN);
            if resp.clicked() && self.start.is_some() && resp.interact_pointer_pos().is_some_and(|m| (m.x - c.x).abs() < gap / 2.0 && m.y < road + 60.0) {
                self.held = Some(i);
                ctx.request_repaint();
            }
        }
        // The message on its way.
        if let Some((i, k)) = now {
            let go = (k * STEP / 0.8).min(1.0);
            let go = go * go * (3.0 - 2.0 * go);
            let from = place(i.saturating_sub(1));
            let at = from + (place(i) - from) * go;
            p.circle_filled(at, 17.0, SUN.gamma_multiply(0.25));
            p.circle_filled(at, 10.0, SUN);
        }

        let mid = rect.center().x;
        let mut y = road + 92.0;
        let Some((i, _)) = now else {
            p.text(pos2(mid, y), Align2::CENTER_TOP, "Press the space bar", FontId::proportional(34.0), Color32::WHITE);
            p.text(pos2(mid, y + 52.0), Align2::CENTER_TOP, "and follow it all the way to the screen, slowed down so you can see it.", FontId::proportional(18.0), MUTED);
            p.text(pos2(mid, y + 96.0), Align2::CENTER_TOP, "diskclean notes only when the space bar went down in this window. It keeps nothing after you leave.", FontId::proportional(13.0), MUTED);
            return;
        };
        let s = &STEPS[i];
        p.text(pos2(mid, y), Align2::CENTER_TOP, s.title, FontId::proportional(28.0), Color32::WHITE);
        y += 44.0;
        let extra = match i {
            3 => press.work.map(|w| format!(" That took {} tiny instructions.", millions(w))),
            4 if press.dots > 0 => Some(format!(" That is {} dots.", millions(press.dots))),
            5 => Some(format!(" This screen can do it {} times a second: once every {}.", self.hz, ms(1.0 / self.hz as f64))),
            _ => None,
        };
        let mut job = egui::text::LayoutJob::simple(format!("{}{}", s.words, extra.unwrap_or_default()), FontId::proportional(19.0), TEXT, (rect.width() - 80.0).min(760.0));
        job.halign = egui::Align::Center;
        let words = ctx.fonts_mut(|f| f.layout_job(job));
        let h = words.size().y;
        p.galley(pos2(mid, y), words, TEXT);
        y += h.max(50.0) + 14.0;
        let (badge, c) = match (s.measured, press.times()[i]) {
            (true, Some(t)) => (format!("measured just now: {}", ms(t)), GREEN),
            (true, None) => ("could not be measured this time".into(), YELLOW),
            _ => ("explained, not measured".into(), PURPLE),
        };
        let g = p.layout_no_wrap(badge, FontId::proportional(15.0), c);
        let r = Rect::from_center_size(pos2(mid, y + 12.0), g.size() + vec2(24.0, 10.0));
        p.rect(r, CornerRadius::same(12), c.gamma_multiply(0.15), Stroke::new(1.0, c.gamma_multiply(0.6)), egui::StrokeKind::Inside);
        p.galley(r.min + vec2(12.0, 5.0), g, c);
        p.text(pos2(mid, y + 36.0), Align2::CENTER_TOP, s.source, FontId::proportional(13.0), MUTED);

        self.bar(&p, rect, &press, i);
        // Draw on while something moves; otherwise wake up for the next step.
        if self.held.is_none() {
            if let Some(t) = self.start.map(|s| s.elapsed().as_secs_f32()).filter(|t| *t < STEP * 6.0) {
                let k = t % STEP;
                ctx.request_repaint_after(Duration::from_secs_f32(if k < MOVE { 0.03 } else { (STEP - k).max(0.01) }));
            }
        }
    }

    /// The real times to scale, under the slow replay.
    fn bar(&self, p: &egui::Painter, rect: Rect, press: &Press, step: usize) {
        let Some(total) = press.total() else { return };
        let wait = 1.0 / self.hz as f64;
        let (left, w) = (rect.left() + 40.0, rect.width() - 80.0);
        let y = rect.bottom() - 74.0;
        let slower = (STEP * 6.0) as f64 / (total + wait);
        p.text(pos2(left, y - 8.0), Align2::LEFT_BOTTOM, format!("The real thing took {}, and then the screen's next change. This replay is about {} times slower.", ms(total), (slower / 10.0).round() * 10.0), FontId::proportional(14.0), TEXT);
        let mut x = left;
        let parts = [(2, press.times()[2], PURPLE), (3, press.times()[3], WALL), (4, press.times()[4], GREEN), (5, Some(wait), DIM)];
        for (i, t, c) in parts {
            let len = (t.unwrap_or(0.0) / (total + wait)) as f32 * w;
            let r = Rect::from_min_size(pos2(x, y), vec2(len.max(2.0), 20.0));
            p.rect_filled(r, CornerRadius::same(2), if i == step { c.lerp_to_gamma(Color32::WHITE, 0.35) } else { c });
            let label = if i == 5 { format!("one screen change: {}", ms(wait)) } else { STEPS[i].name.to_string() };
            let g = p.layout_no_wrap(label, FontId::proportional(12.0), if i == 5 { TEXT } else { Color32::BLACK });
            if g.size().x + 8.0 < len {
                p.galley(r.center() - g.size() / 2.0, g, TEXT);
            }
            x += len.max(2.0);
        }
        let mut note = "A blink of your eye takes about 100 ms or more.".to_string();
        if self.past.len() > 1 {
            let last: Vec<String> = self.past.iter().rev().take(6).map(|t| ms(*t)).collect();
            note += &format!("   Your presses, newest first: {}", last.join(", "));
        }
        p.text(pos2(left, y + 28.0), Align2::LEFT_TOP, note, FontId::proportional(13.0), MUTED);
    }

    pub fn started(&self) -> bool {
        self.start.is_some()
    }

    pub fn replay(&mut self) {
        (self.start, self.held) = (Some(Instant::now()), None);
    }
}

/// Step and how far into it after `t` seconds of replay; the last one stays.
fn at(t: f32) -> (usize, f32) {
    let i = (t / STEP) as usize;
    if i >= STEPS.len() { (STEPS.len() - 1, 1.0) } else { (i, t / STEP - i as f32) }
}

/// Picture of a place, about 120 points wide. `on` goes from 0 (nothing
/// happened yet) to 1 (its work is done).
pub(super) fn art(p: &egui::Painter, i: usize, c: Pos2, u: f32, on: f32) {
    let q = |x: f32, y: f32| c + vec2(x, y) * u;
    let block = |x: f32, y: f32, w: f32, h: f32, round: u8, color: Color32| {
        p.rect_filled(Rect::from_min_size(q(x, y), vec2(w, h) * u), CornerRadius::same(round), color);
    };
    let warm = |c: Color32| c.lerp_to_gamma(SUN, on);
    match i {
        0 => {
            block(-60.0, -28.0, 120.0, 66.0, 8, Color32::from_rgb(44, 49, 62));
            for (row, n) in [(0, 8), (1, 7)] {
                for k in 0..n {
                    block(-53.0 + row as f32 * 6.0 + k as f32 * 13.4, -21.0 + row as f32 * 15.0, 11.0, 12.0, 3, DIM);
                }
            }
            // The space bar goes down at once: this is the answer to the press.
            let down = if on > 0.0 { 3.0 } else { 0.0 };
            block(-34.0, 12.0, 68.0, 17.0, 4, Color32::from_rgb(30, 33, 42));
            block(-34.0, 10.0 + down, 68.0, 15.0, 4, if on > 0.0 { SUN } else { PAPER.gamma_multiply(0.7) });
        }
        1 => {
            for k in 0..5 {
                let o = -28.0 + k as f32 * 14.0;
                for (x, y, w, h) in [(o - 2.0, -46.0, 4.0, 92.0), (-46.0, o - 2.0, 92.0, 4.0)] {
                    block(x, y, w, h, 0, MUTED);
                }
            }
            block(-38.0, -38.0, 76.0, 76.0, 6, Color32::from_rgb(40, 46, 58));
            block(-15.0, -18.0, 30.0, 48.0, 3, warm(DIM));
            p.circle_filled(q(9.0, 8.0), 2.5 * u, Color32::from_rgb(40, 46, 58));
            // Knocks: rings from the door's left side.
            for k in 0..3 {
                let r = 8.0 + k as f32 * 8.0;
                let a = ((on * 3.0 - k as f32) * 1.5).clamp(0.0, 1.0);
                let ring: Vec<Pos2> = (0..=8).map(|n| std::f32::consts::PI * (0.75 + n as f32 / 16.0)).map(|t| q(-18.0 + r * t.cos(), 6.0 + r * t.sin())).collect();
                p.add(Shape::line(ring, Stroke::new(2.5 * u, SUN.gamma_multiply(a))));
            }
        }
        2 => {
            // A post office with a clock, and the letter.
            p.add(Shape::convex_polygon(vec![q(-52.0, -18.0), q(0.0, -48.0), q(52.0, -18.0)], Color32::from_rgb(120, 96, 170), Stroke::NONE));
            block(-46.0, -18.0, 92.0, 58.0, 0, Color32::from_rgb(86, 70, 128));
            p.circle_filled(q(0.0, -26.0), 9.0 * u, PAPER);
            let t = on * std::f32::consts::TAU;
            p.line_segment([q(0.0, -26.0), q(7.0 * t.sin(), -26.0 - 7.0 * t.cos())], Stroke::new(1.5, Color32::BLACK));
            let x = -22.0 + 34.0 * on;
            block(x - 14.0, 4.0, 32.0, 22.0, 2, if on > 0.0 { SUN } else { DIM });
            p.add(Shape::line(vec![q(x - 14.0, 4.0), q(x + 2.0, 16.0), q(x + 18.0, 4.0)], Stroke::new(1.5, Color32::from_rgb(86, 70, 128))));
        }
        3 => {
            p.add(Shape::convex_polygon(vec![q(-48.0, -12.0), q(0.0, -50.0), q(48.0, -12.0)], Color32::from_rgb(133, 183, 235), Stroke::NONE));
            block(-40.0, -12.0, 80.0, 52.0, 0, WALL);
            for (x, y) in [(-30.0, -4.0), (12.0, -4.0), (-30.0, 18.0)] {
                block(x, y, 18.0, 15.0, 1, Color32::from_rgb(20, 36, 62).lerp_to_gamma(SUN, on));
            }
            block(12.0, 16.0, 18.0, 24.0, 1, Color32::from_rgb(24, 60, 110));
        }
        4 => {
            // An easel whose dots get their colors one after the other.
            for x in [-30.0, 30.0] {
                p.line_segment([q(x * 0.6, -20.0), q(x, 44.0)], Stroke::new(4.0 * u, Color32::from_rgb(133, 96, 60)));
            }
            block(-44.0, -44.0, 88.0, 66.0, 3, PAPER);
            let colors = [RED, SUN, GREEN, ACCENT, BLUE, PURPLE];
            for k in 0..24 {
                let (x, y) = ((k % 6) as f32 * 13.4, (k / 6) as f32 * 15.0);
                if (k as f32) < on * 24.0 {
                    block(-40.0 + x, -40.0 + y, 11.5, 12.5, 2, colors[(k * 5 + k / 6) % 6]);
                }
            }
        }
        _ => {
            block(-6.0, 26.0, 12.0, 14.0, 0, DIM);
            block(-24.0, 38.0, 48.0, 5.0, 2, DIM);
            block(-56.0, -44.0, 112.0, 72.0, 5, Color32::from_rgb(44, 49, 62));
            block(-51.0, -39.0, 102.0, 62.0, 2, Color32::from_rgb(12, 16, 26).lerp_to_gamma(Color32::from_rgb(40, 70, 110), on));
            if on > 0.0 {
                for k in 0..8 {
                    let t = k as f32 * std::f32::consts::TAU / 8.0;
                    let d = |r: f32| q(r * t.cos(), -8.0 + r * t.sin());
                    p.line_segment([d(10.0), d(10.0 + 16.0 * on)], Stroke::new(3.0 * u, SUN));
                }
                p.circle_filled(q(0.0, -8.0), 9.0 * u, SUN);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_in_order_or_missing() {
        let p = Press { stamped: Some(10.0), arrived: Some(10.002), drawn: Some(10.010), painted: Some(10.018), ..Press::default() };
        let t = p.times();
        assert!((t[2].unwrap() - 0.002).abs() < 1e-9 && (p.total().unwrap() - 0.018).abs() < 1e-9);
        assert_eq!((t[0], t[1], t[5]), (None, None, None), "never claimed as measured");
        // Stamped by another clock, or later than it arrived.
        for stamped in [Some(10.5), Some(2.0), None] {
            let p = Press { stamped, ..p };
            assert_eq!((p.times()[2], p.total()), (None, None));
        }
        assert_eq!(Press { painted: None, ..p }.total(), None, "GPU not done yet");
    }

    #[test]
    fn every_step_says_what_and_how_it_knows() {
        let p = Press { stamped: Some(1.0), arrived: Some(1.1), drawn: Some(1.2), painted: Some(1.3), ..Press::default() };
        for (s, t) in STEPS.iter().zip(p.times()) {
            assert!(s.words.len() > 40 && s.source.len() > 20, "{}", s.name);
            assert_eq!(s.measured, t.is_some(), "{}: the badge fits the data", s.name);
        }
    }

    #[test]
    fn replay_goes_through_all_steps_and_stops() {
        assert_eq!(at(0.0), (0, 0.0));
        assert_eq!(at(STEP * 2.5).0, 2);
        assert_eq!(at(STEP * 6.0), (5, 1.0));
        assert_eq!(at(1e6), (5, 1.0));
    }

    #[test]
    fn clocks_and_counters_work() {
        let (t, n) = (sys::uptime(), sys::instructions().unwrap());
        std::hint::black_box((0..2_000_000u64).fold(0, |a, b| a ^ std::hint::black_box(b)));
        assert!(sys::uptime() > t);
        assert!(sys::instructions().unwrap() - n > 2_000_000);
        assert_eq!((ms(0.0043).as_str(), ms(0.0166).as_str()), ("4.3 ms", "17 ms"));
        assert_eq!((millions(14_200_000).as_str(), millions(800).as_str()), ("14.2 million", "1 thousand"));
    }
}
