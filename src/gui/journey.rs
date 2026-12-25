//! Journeys: a key press, a saved file, a started program and a piece of data
//! followed from place to place, slowed down. Real times where they can be
//! read, and it says where they cannot.

use super::sets::{self, Set};
use super::stage::{Camera, Eye};
use super::*;
use crate::probe;
use block2::RcBlock;
use eframe::{egui_wgpu, wgpu};
use egui::{pos2, vec2, FontId, Rect};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSScreen};
use std::ptr::NonNull;

const WALL: Color32 = Color32::from_rgb(55, 138, 221);
const DIM: Color32 = Color32::from_rgb(58, 64, 80);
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

/// What is followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tale {
    Key,
    Save,
    Start,
    Far,
}

pub(super) const TALES: [(Tale, &str); 4] = [(Tale::Key, "I press a key"), (Tale::Save, "I save a file"), (Tale::Start, "I start a program"), (Tale::Far, "How far is the data?")];

pub(super) struct Step {
    pub name: &'static str,
    title: &'static str,
    /// What happens, for a child.
    words: &'static str,
    /// The clock behind the number, or why there is none.
    source: &'static str,
    measured: bool,
    pub set: Set,
}

const fn step(set: Set, measured: bool, name: &'static str, title: &'static str, words: &'static str, source: &'static str) -> Step {
    Step { name, title, words, source, measured, set }
}

impl Tale {
    pub(super) fn steps(self) -> &'static [Step] {
        match self {
            Tale::Key => &KEY,
            Tale::Save => &SAVE,
            Tale::Start => &START,
            Tale::Far => &FAR,
        }
    }

    /// Before it starts: what to do, and what happens then.
    fn invite(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Tale::Key => ("Press the space bar", "and follow it all the way to the screen, slowed down so you can see it.", "diskclean notes only when the space bar went down in this window. It keeps nothing after you leave."),
            Tale::Save => ("Save a file", "and see where it goes before it is really safe.", "Press space or the button. diskclean writes a test file of 1 MB, takes the time, and removes it."),
            Tale::Start => ("Start a program", "and see it move in, work and leave.", "Press space or the button. diskclean starts /usr/bin/true, a tiny program of macOS that does nothing."),
            Tale::Far => ("Fetch some data", "from very near and from very far away.", "Press space or the button. A test of about a second. Its file of 16 MB is removed at once."),
        }
    }
}

const KEY: [Step; 6] = [
    step(Set::Keys, false, "Keyboard", "Your finger presses a key", "Under the key, a tiny switch closes. The keyboard notices and sends a number that means: space bar.", "This happens inside the keyboard. No program can put a clock there."),
    step(Set::Door, false, "Knock", "Knock, knock!", "The keyboard knocks on the chip's door. The chip stops its work for a tiny moment to listen. Grown-ups call this an interrupt.", "macOS does not tell apps when the knock came."),
    step(Set::Office, true, "macOS", "macOS carries the message", "macOS writes down the time. Then it looks which window is in front, and hands the key to that app.", "From the time macOS stamped on the key until diskclean got it."),
    step(Set::House, true, "App", "The app wakes up", "diskclean was waiting. Now it sees the key and works out what the new picture should look like.", "From getting the key until the new picture was worked out."),
    step(Set::Painter, true, "Painter", "The painter colors the picture", "A special part of the chip, the GPU, gives every dot of this window its color.", "Until the GPU said it was done. Waiting for an empty canvas is part of it."),
    step(Set::Screen, false, "Screen", "The screen shows it", "The screen changes its picture many times a second. At the next change, you saw the key go down.", "macOS does not tell this window when its picture was really shown."),
];

const SAVE: [Step; 5] = [
    step(Set::Packing, false, "App", "The app packs a box", "You click Save. The app puts everything that must be kept into one box and writes a name on it.", "Here the box was packed before the clock started."),
    step(Set::Office, true, "macOS", "macOS takes the box", "The app gives the box to macOS and goes on with its work. For the app, the file is saved now.", "Until macOS had taken all bytes from diskclean."),
    step(Set::Desk, false, "Memory", "It waits on the desk", "But the box is only on the desk, in memory. If the power went out now, it would be gone. So macOS brings it away soon.", "How long a file waits here is up to macOS. In this test it was sent on at once."),
    step(Set::Store, true, "SSD", "The warehouse takes it in", "The box drives to the warehouse, the SSD. Tiny cells there lock in every bit. Only now is it really safe.", "From asking for it to be made safe until the SSD said: done."),
    step(Set::Asleep, false, "Safe", "Safe, even without power", "Now the Mac can sleep or be switched off. The warehouse needs no power to remember.", "A rule of how an SSD works, not something measured here."),
];

const START: [Step; 5] = [
    step(Set::House, false, "App", "An app asks for a helper", "You click an icon, or an app needs help. It asks macOS: please start this program for me.", "This time diskclean asked. The clock starts right after."),
    step(Set::Build, true, "macOS", "macOS builds a new house", "macOS gives the newcomer a number, a place in memory and a first worker. Then it opens the door.", "From asking until macOS said: it is there."),
    step(Set::Work, true, "Works", "The program works", "The new program finds its tools, does its job, and says goodbye. This one had nothing to do, so it left at once.", "From being there until macOS told us that it had ended."),
    step(Set::Gone, false, "Gone", "The house is taken down", "macOS takes back the memory and the number. Nothing is left, and the next program can use the place.", "This happens inside macOS, partly before it tells us of the end."),
    step(Set::Town, false, "Town", "This happens all day long", "Your Mac does this over and over, also when you do nothing. In the city you can see them walk in and out.", "The city counts the real ones as they happen."),
];

const FAR: [Step; 4] = [
    step(Set::Pocket, true, "Pocket", "First look: in the pocket", "Each worker in the chip has a tiny pocket right at hand. What was just used is still in there.", "Average of 200,000 fetches from 32 KB. Grown-ups call this the L1 cache."),
    step(Set::Shelf, true, "Shelf", "Then: on the shelf nearby", "Not in the pocket? The workers of a team share a shelf. It holds much more, but takes a few steps.", "Average of 200,000 fetches from 2 MB. Grown-ups call this the L2 cache."),
    step(Set::Desk, true, "Memory", "Then: on the big desk", "Everything open right now lies here, in memory. It is outside the workshop, so the worker has to wait.", "Average of 200,000 fetches from all over 96 MB, in no order."),
    step(Set::Store, true, "SSD", "At last: the warehouse", "Everything else is far away on the SSD. In that time a worker could do a huge pile of other work, and does.", "Average of 60 reads of 16 KB each, from a file that was not in memory."),
];

/// What the test of a tale brought.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Told {
    Saved(probe::Saved),
    Started(probe::Started),
    Far(probe::Far),
}

impl Told {
    fn run(tale: Tale) -> Option<Told> {
        match tale {
            Tale::Key => None,
            Tale::Save => probe::save().map(Told::Saved),
            Tale::Start => probe::start().map(Told::Started),
            Tale::Far => Some(Told::Far(probe::far())),
        }
    }

    /// Real time of each step, where it was measured.
    fn times(&self) -> [Option<f64>; 6] {
        match self {
            Told::Saved(s) => [None, Some(s.handed), None, Some(s.safe), None, None],
            Told::Started(s) => [None, Some(s.made), Some(s.lived), None, None, None],
            Told::Far(f) => [Some(f.small), Some(f.big), Some(f.memory), f.ssd, None, None],
        }
    }

    fn extra(&self, step: usize) -> Option<String> {
        match (self, step) {
            (Told::Saved(s), 1) => Some(format!("That was {}.", super::size(s.bytes as u64))),
            (Told::Saved(s), 3) => Some(format!("It took {:.0} times as long as handing it over.", s.safe / s.handed)),
            (Told::Started(s), 1) => Some(format!("It got the number {}.", s.pid)),
            (Told::Started(s), 2) => Some(format!("A core worked {} for it.", ms(s.worked))),
            (Told::Far(f), 1..=3) => {
                let t = [f.small, f.big, f.memory, f.ssd?][step];
                Some(format!("If the pocket took one second, this would take {}.", human(t / f.small)))
            }
            _ => None,
        }
    }
}

/// Seconds in the words of a person.
fn human(s: f64) -> String {
    match s {
        s if s < 99.5 => format!("{s:.0} seconds"),
        s if s < 5400.0 => format!("{:.0} minutes", s / 60.0),
        s if s < 129_600.0 => format!("{:.0} hours", s / 3600.0),
        s => format!("{:.0} days", s / 86400.0),
    }
}

fn ms(s: f64) -> String {
    match s {
        s if s < 1e-7 => format!("{:.1} ns", s * 1e9),
        s if s < 1e-6 => format!("{:.0} ns", s * 1e9),
        s if s < 1e-4 => format!("{:.0} µs", s * 1e6),
        s if s < 1e-3 => format!("{:.2} ms", s * 1e3),
        s if s < 0.01 => format!("{:.1} ms", s * 1e3),
        s => format!("{:.0} ms", s * 1e3),
    }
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

/// A test on its way.
#[derive(Default)]
struct Lab {
    running: AtomicBool,
    told: Mutex<Option<Option<Told>>>,
}

pub(super) struct Journey {
    pub tale: Tale,
    press: Arc<Mutex<Press>>,
    _ear: Option<Ear>,
    lab: Arc<Lab>,
    told: Option<Told>,
    failed: bool,
    /// Start of the replay.
    start: Option<Instant>,
    /// A step picked by hand; the replay stops there.
    held: Option<usize>,
    /// Totals of earlier presses.
    past: Vec<f64>,
    noted: bool,
    hz: u32,
    camera: Camera,
    /// Where the places look: at the camera, but not after the mouse.
    face: f32,
    /// Step the camera went to.
    seen: Option<usize>,
    time: f32,
    frame: Option<Instant>,
}

impl Journey {
    pub fn open(tale: Tale) -> Journey {
        let press = Arc::new(Mutex::new(Press::default()));
        let hz = objc2::MainThreadMarker::new().and_then(NSScreen::mainScreen).map_or(60, |s| s.maximumFramesPerSecond().max(1) as u32);
        let from = Eye { yaw: -0.9, dist: 34.0, ..sets::HOME };
        Journey {
            tale,
            _ear: (tale == Tale::Key).then(|| Ear::new(&press)).flatten(),
            press,
            lab: Arc::default(),
            told: None,
            failed: false,
            start: None,
            held: None,
            past: Vec::new(),
            noted: false,
            hz,
            camera: Camera::new(from, sets::HOME, 3.0, 40.0, 8.0),
            face: sets::HOME.yaw,
            seen: None,
            time: 0.0,
            frame: None,
        }
    }

    fn steps(&self) -> &'static [Step] {
        self.tale.steps()
    }

    /// Runs the test of this tale; the replay starts when it is done.
    pub fn go(&mut self, ctx: &egui::Context) {
        if self.tale == Tale::Key || self.lab.running.swap(true, Relaxed) {
            return;
        }
        (self.start, self.held, self.failed) = (None, None, false);
        let (lab, tale, ctx) = (Arc::clone(&self.lab), self.tale, ctx.clone());
        std::thread::spawn(move || {
            let told = Told::run(tale);
            *lab.told.lock().unwrap() = Some(told);
            lab.running.store(false, Relaxed);
            ctx.request_repaint();
        });
    }

    fn times(&self) -> [Option<f64>; 6] {
        if self.tale == Tale::Key { self.press.lock().unwrap().times() } else { self.told.map_or([None; 6], |t| t.times()) }
    }

    /// Step on stage and how far it is, 0 to 1. None before the start.
    fn now(&self) -> Option<(usize, f32)> {
        let t = self.start?.elapsed().as_secs_f32();
        if let Some(i) = self.held {
            return Some((i, 1.0));
        }
        let (i, k) = at(t, self.steps().len());
        Some((i, if stage::still() { 1.0 } else { k }))
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let pressed = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Space, pressed: true, repeat: false, .. })));
        let timed = pressed && self.tale == Tale::Key;
        if timed {
            (self.start, self.held, self.noted) = (Some(Instant::now()), None, false);
            // Without a stamp of its own (test input), old readings are not this press.
            let mut p = self.press.lock().unwrap();
            if p.drawn.is_some() {
                *p = Press::default();
            }
        } else if pressed {
            self.go(&ctx);
        }
        if let Some(told) = self.lab.told.lock().unwrap().take() {
            (self.told, self.failed) = (told, told.is_none());
            self.start = told.map(|_| Instant::now());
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
        let clock = Instant::now();
        let dt = self.frame.map_or(0.0, |t| clock.duration_since(t).as_secs_f32().min(0.1));
        self.frame = Some(clock);
        if !stage::still() {
            self.time += dt;
        }
        let steps = self.steps();
        let at = now.map(|n| n.0);
        if self.seen != at {
            self.seen = at;
            self.camera.goal = at.map_or(sets::HOME, |i| sets::eye(i, steps.len()));
        }
        let mut moving = self.camera.glide(dt);
        let to = at.map_or(sets::HOME, |i| sets::eye(i, steps.len())).yaw;
        self.face = if stage::still() || (to - self.face).abs() < 0.001 { to } else { self.face + (to - self.face) * (1.0 - (-dt * 5.0).exp()) };
        moving |= self.face != to;

        let size = vec2(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(420.0));
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        let p = ui.painter_at(rect);
        self.camera.steer(ui, &resp);
        if resp.dragged() || resp.hovered() && ui.input(|i| i.smooth_scroll_delta().y != 0.0 || i.zoom_delta() != 1.0) {
            ctx.request_repaint();
        }
        // How far each place is with its work, 0 to 1.
        let on: Vec<f32> = (0..steps.len())
            .map(|i| match now {
                // The very first picture already shows the key down: it is the
                // answer to the press whose times are taken.
                Some((0, k)) if i == 0 => (k * STEP / MOVE).clamp(0.01, 1.0),
                Some((n, k)) if n == i => ((k * STEP - 0.6) / (MOVE - 0.6)).clamp(0.0, 1.0),
                Some((n, _)) if n > i => 1.0,
                _ => 0.0,
            })
            .collect();
        let go = now.map(|(i, k)| (i, if self.held.is_some() { 1.0 } else { (k * STEP / 0.9).min(1.0) }));
        stage::show(&p, rect, sets::scene(self.camera, steps, &on, go, self.face, self.time));
        if timed {
            p.add(egui_wgpu::Callback::new_paint_callback(rect, Finish { press: Arc::clone(&self.press), ctx: ctx.clone(), once: AtomicBool::new(false) }));
        }

        // Names over the places, and their times once they are known.
        let times = self.times();
        let mut used = Vec::new();
        for (i, s) in steps.iter().enumerate() {
            let place = sets::spot(i, steps.len());
            let Some((q, _)) = self.camera.project(rect, [place[0], 2.55, place[1]]) else { continue };
            let t = times[i].filter(|_| at.is_some_and(|n| n >= i)).map_or(String::new(), |t| format!("  {}", ms(t)));
            let here = at == Some(i);
            if here || at.is_none() || q.y < rect.top() + rect.height() * 0.5 {
                city::tag(&p, q, &format!("{}{t}", s.name), if here { 16.0 } else { 13.0 }, if here { Color32::WHITE } else { TEXT }, &mut used);
            }
            if resp.clicked() && self.start.is_some() && resp.interact_pointer_pos().is_some_and(|m| m.distance(q + vec2(0.0, 30.0)) < 55.0) {
                self.held = Some(i);
                ctx.request_repaint();
            }
        }

        // The words.
        let mid = rect.center().x;
        let back = |r: Rect| p.rect_filled(r, CornerRadius::same(12), Color32::from_rgba_unmultiplied(10, 12, 20, 205));
        let center = |text: String, size: f32, c: Color32, wide: f32| {
            let mut job = egui::text::LayoutJob::simple(text, FontId::proportional(size), c, wide);
            job.halign = egui::Align::Center;
            ctx.fonts_mut(|f| f.layout_job(job))
        };
        let wide = (rect.width() - 60.0).min(800.0);
        let Some((i, _)) = now else {
            let (a, b, c) = self.tale.invite();
            let (b, c) = if self.lab.running.load(Relaxed) { ("Taking the time…", c) } else if self.failed { ("That did not work. Try again.", c) } else { (b, c) };
            let lines = [center(a.into(), 32.0, Color32::WHITE, wide), center(b.into(), 18.0, TEXT, wide), center(c.into(), 13.0, MUTED, wide)];
            let h: f32 = lines.iter().map(|g| g.size().y + 8.0).sum();
            let r = Rect::from_center_size(pos2(mid, rect.bottom() - h / 2.0 - 34.0), vec2(wide + 30.0, h + 26.0));
            back(r);
            let mut y = r.top() + 14.0;
            for g in lines {
                let step = g.size().y + 8.0;
                p.galley(pos2(mid, y), g, TEXT);
                y += step;
            }
            if self.tale != Tale::Key {
                let b = egui::Button::new(RichText::new(format!("▶  {a}")).size(17.0)).fill(WALL.gamma_multiply(0.8));
                if ui.put(Rect::from_center_size(pos2(mid, r.top() - 26.0), vec2(210.0, 36.0)), b).clicked() {
                    self.go(&ctx);
                }
            }
            if moving {
                ctx.request_repaint_after(Duration::from_millis(33));
            }
            return;
        };
        let s = &steps[i];
        let extra = match (self.tale, i) {
            (Tale::Key, 3) => press.work.map(|w| format!("That took {} tiny instructions.", millions(w))),
            (Tale::Key, 4) if press.dots > 0 => Some(format!("That is {} dots.", millions(press.dots))),
            (Tale::Key, 5) => Some(format!("This screen can do it {} times a second: once every {}.", self.hz, ms(1.0 / self.hz as f64))),
            _ => self.told.and_then(|t| t.extra(i)),
        };
        let title = center(s.title.into(), 25.0, Color32::WHITE, wide);
        let words = center(format!("{} {}", s.words, extra.unwrap_or_default()), 17.0, TEXT, wide);
        let (badge, c) = match (s.measured, times[i]) {
            (true, Some(t)) => (format!("measured just now: {}", ms(t)), GREEN),
            (true, None) => ("could not be measured this time".into(), YELLOW),
            _ => ("explained, not measured".into(), PURPLE),
        };
        let badge = p.layout_no_wrap(badge, FontId::proportional(13.5), c);
        let source = p.layout_no_wrap(s.source.into(), FontId::proportional(12.5), MUTED);
        let bar = self.parts(&press, &times);
        let h = title.size().y + words.size().y.max(44.0) + 62.0 + if bar.is_some() { 74.0 } else { 0.0 };
        let r = Rect::from_center_size(pos2(mid, rect.bottom() - h / 2.0 - 10.0), vec2(wide + 40.0, h));
        back(r);
        let mut y = r.top() + 10.0;
        let step = title.size().y + 5.0;
        p.galley(pos2(mid, y), title, TEXT);
        y += step;
        let step = words.size().y.max(44.0) + 8.0;
        p.galley(pos2(mid, y), words, TEXT);
        y += step;
        let all = badge.size().x + 22.0 + 10.0 + source.size().x;
        let chip = Rect::from_min_size(pos2(mid - all / 2.0, y), badge.size() + vec2(22.0, 8.0));
        p.rect(chip, CornerRadius::same(12), c.gamma_multiply(0.15), Stroke::new(1.0, c.gamma_multiply(0.6)), egui::StrokeKind::Inside);
        p.galley(chip.min + vec2(11.0, 4.0), badge, c);
        p.galley(pos2(chip.right() + 10.0, y + 5.0), source, MUTED);
        if let Some((text, parts, note)) = bar {
            self.bar(&p, Rect::from_min_max(pos2(r.left() + 20.0, y + 34.0), pos2(r.right() - 20.0, r.bottom())), i, &text, &parts, &note);
        }
        // Draw on while the replay runs.
        moving |= self.held.is_none() && self.start.is_some_and(|s| s.elapsed().as_secs_f32() < STEP * steps.len() as f32);
        if moving {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    /// The real times to scale: a sentence, the parts, and a note.
    #[allow(clippy::type_complexity)]
    fn parts(&self, press: &Press, times: &[Option<f64>; 6]) -> Option<(String, Vec<(usize, f64, Color32, String)>, String)> {
        let steps = self.steps();
        let replay = STEP as f64 * steps.len() as f64;
        let slower = |t: f64| replay_words(replay / t);
        let part = |i: usize, c: Color32| Some((i, times[i]?, c, steps[i].name.to_string()));
        match self.tale {
            Tale::Key => {
                let total = press.total()?;
                let wait = 1.0 / self.hz as f64;
                let mut note = "A blink of your eye takes about 100 ms or more.".to_string();
                if self.past.len() > 1 {
                    let last: Vec<String> = self.past.iter().rev().take(6).map(|t| ms(*t)).collect();
                    note += &format!("   Your presses, newest first: {}", last.join(", "));
                }
                let text = format!("The real thing took {}, and then the screen's next change. This replay is {} slower.", ms(total), slower(total + wait));
                Some((text, vec![part(2, PURPLE)?, part(3, WALL)?, part(4, GREEN)?, (5, wait, DIM, format!("one screen change: {}", ms(wait)))], note))
            }
            Tale::Save => {
                let v = vec![part(1, PURPLE)?, part(3, GREEN)?];
                let total: f64 = v.iter().map(|x| x.1).sum();
                Some((format!("The real thing took {}. This replay is {} slower.", ms(total), slower(total)), v, "The test file is already gone again.".into()))
            }
            Tale::Start => {
                let v = vec![part(1, PURPLE)?, part(2, GREEN)?];
                let total: f64 = v.iter().map(|x| x.1).sum();
                Some((format!("From the first request to the end: {}. This replay is {} slower.", ms(total), slower(total)), v, "A big app needs much longer: it loads far more code before its window is there.".into()))
            }
            Tale::Far => None,
        }
    }

    /// The real times to scale, under the slow replay.
    fn bar(&self, p: &egui::Painter, r: Rect, step: usize, text: &str, parts: &[(usize, f64, Color32, String)], note: &str) {
        let total: f64 = parts.iter().map(|x| x.1).sum();
        p.text(r.min, egui::Align2::LEFT_TOP, text, FontId::proportional(13.5), TEXT);
        let mut x = r.left();
        for (i, t, c, label) in parts {
            let len = (t / total) as f32 * r.width();
            let b = Rect::from_min_size(pos2(x, r.top() + 21.0), vec2(len.max(2.0), 18.0));
            p.rect_filled(b, CornerRadius::same(2), if *i == step { c.lerp_to_gamma(Color32::WHITE, 0.35) } else { *c });
            let g = p.layout_no_wrap(label.clone(), FontId::proportional(12.0), if *c == DIM { TEXT } else { Color32::BLACK });
            if g.size().x + 8.0 < len {
                p.galley(b.center() - g.size() / 2.0, g, TEXT);
            }
            x += len.max(2.0);
        }
        p.text(pos2(r.left(), r.top() + 43.0), egui::Align2::LEFT_TOP, note, FontId::proportional(12.0), MUTED);
    }

    pub fn started(&self) -> bool {
        self.start.is_some()
    }

    pub fn replay(&mut self) {
        (self.start, self.held, self.seen) = (Some(Instant::now()), None, None);
    }
}

fn replay_words(k: f64) -> String {
    // Two digits are enough.
    let d = 10f64.powf(k.max(1.0).log10().floor() - 1.0).max(1.0);
    let n = (k / d).round() * d;
    let mut s = format!("{n:.0}");
    let mut i = s.len();
    while i > 3 {
        i -= 3;
        s.insert(i, ',');
    }
    format!("about {s} times")
}

/// Step and how far into it after `t` seconds of replay; the last one stays.
fn at(t: f32, steps: usize) -> (usize, f32) {
    let i = (t / STEP) as usize;
    if i >= steps { (steps - 1, 1.0) } else { (i, t / STEP - i as f32) }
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
        let saved = Told::Saved(probe::Saved { handed: 1e-4, safe: 4e-3, bytes: 1 << 20 });
        let started = Told::Started(probe::Started { pid: 5, made: 1e-3, lived: 1e-3, worked: 1e-3 });
        let far = Told::Far(probe::Far { small: 1e-9, big: 5e-9, memory: 1e-7, ssd: Some(1e-4) });
        for (tale, times) in [(Tale::Key, p.times()), (Tale::Save, saved.times()), (Tale::Start, started.times()), (Tale::Far, far.times())] {
            for (s, t) in tale.steps().iter().zip(times) {
                assert!(s.words.len() > 40 && s.source.len() > 20, "{}", s.name);
                assert_eq!(s.measured, t.is_some(), "{tale:?} {}: the badge fits the data", s.name);
            }
        }
        assert_eq!(far.extra(2).unwrap(), "If the pocket took one second, this would take 2 minutes.");
        assert_eq!(saved.extra(3).unwrap(), "It took 40 times as long as handing it over.");
        assert_eq!((human(5.0), human(100_000.0), human(400_000.0)), ("5 seconds".into(), "28 hours".into(), "5 days".into()));
    }

    #[test]
    fn replay_goes_through_all_steps_and_stops() {
        assert_eq!(at(0.0, 6), (0, 0.0));
        assert_eq!(at(STEP * 2.5, 6).0, 2);
        assert_eq!(at(STEP * 6.0, 6), (5, 1.0));
        assert_eq!(at(1e6, 4), (3, 1.0));
        assert_eq!((replay_words(1234.0), replay_words(5_678_901.0)), ("about 1,200 times".into(), "about 5,700,000 times".into()));
    }

    #[test]
    fn clocks_and_counters_work() {
        let (t, n) = (sys::uptime(), sys::instructions().unwrap());
        std::hint::black_box((0..2_000_000u64).fold(0, |a, b| a ^ std::hint::black_box(b)));
        assert!(sys::uptime() > t);
        assert!(sys::instructions().unwrap() - n > 2_000_000);
        assert_eq!([0.0043, 0.0166, 0.00015, 2e-5, 1.2e-9, 1.1e-7].map(ms), ["4.3 ms", "17 ms", "0.15 ms", "20 µs", "1.2 ns", "110 ns"]);
        assert_eq!((millions(14_200_000).as_str(), millions(800).as_str()), ("14.2 million", "1 thousand"));
    }
}
