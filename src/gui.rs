//! `diskclean app`: native desktop window (egui). Uses the same data as `live`.

mod city;
mod cleaner;
mod explore;
mod hot;
mod images;
mod facts;
mod inside;
mod journey;
mod keys;
mod machine;
mod sets;
mod lens;
mod memmap;
mod pointers;
mod stage;
mod town;
mod ask;
mod talk;
pub use keys::global_key;

use crate::fmt::{dur, gb, rate, size};
use crate::view::{self, Heat, Row as _, Sort};
use crate::monitor::{self, App, Level, Monitor, Proc, Slow};
use crate::{brain, sys};
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};
use egui_extras::{Column, TableBuilder};
use egui_plot::{Line, Plot, PlotPoints};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BG: Color32 = Color32::from_rgb(18, 20, 26);
const CARD: Color32 = Color32::from_rgb(28, 31, 40);
const LINE: Color32 = Color32::from_rgb(45, 50, 62);
const ACCENT: Color32 = Color32::from_rgb(90, 200, 230);
const TEXT: Color32 = Color32::from_rgb(225, 228, 235);
const MUTED: Color32 = Color32::from_rgb(130, 136, 150);
const GREEN: Color32 = Color32::from_rgb(80, 200, 120);
const YELLOW: Color32 = Color32::from_rgb(235, 190, 70);
const RED: Color32 = Color32::from_rgb(235, 90, 90);
/// Heat.
const WARM: Color32 = Color32::from_rgb(245, 140, 60);
const BLUE: Color32 = Color32::from_rgb(100, 150, 245);
const PURPLE: Color32 = Color32::from_rgb(190, 120, 235);

#[derive(Clone, Copy, PartialEq)]
enum View {
    Overview,
    History,
    Apps,
    Processes,
    Power,
    Network,
    Docker,
    Disk,
    Ask,
    City,
    Pointers,
    Hot,
}

const VIEWS: [(View, &str, &str); 12] = [
    (View::Overview, "◉", "Overview"),
    (View::History, "◷", "History"),
    (View::Apps, "▦", "Apps"),
    (View::Processes, "≡", "Processes"),
    (View::Power, "⚡", "Power"),
    (View::Network, "⇅", "Network"),
    (View::Docker, "◈", "Docker"),
    (View::Disk, "▤", "Disk"),
    (View::Ask, "◇", "Ask AI"),
    (View::City, "◆", "City"),
    (View::Pointers, "→", "Pointers"),
    (View::Hot, "🔥", "Why hot?"),
];


/// A `diskclean` command run from a button, with its output.
struct Job {
    title: String,
    out: Arc<Mutex<String>>,
    done: Arc<AtomicBool>,
}

struct Gui {
    mon: Monitor,
    view: View,
    sort: Sort,
    filter: String,
    confirm: Option<(String, Vec<u32>)>,
    /// Title, `diskclean` arguments and explanation of a clean waiting for a yes.
    confirm_clean: Option<(String, Vec<String>, String)>,
    /// Docker guard state, gathered off the UI thread while the Docker view is open.
    guard: Arc<Mutex<Option<(Instant, crate::guard::State)>>>,
    guard_busy: Arc<AtomicBool>,
    job: Option<Job>,
    last: Instant,
    paused: bool,
    shot: Option<(String, Instant, bool)>,
    shot_step: usize,
    /// It had the keyboard in the last picture.
    front: bool,
    hist_hours: i64,
    /// The recorder's measurements of watched places (every 6 hours).
    hist_spots: Vec<crate::record::SpotRec>,
    /// Samples and alerts from `diskclean record`, reloaded every minute.
    hist: Option<(Instant, Vec<crate::record::Sample>, Vec<crate::record::Alert>)>,
    explore: Option<explore::Explorer>,
    /// Open Clean page of one watched place.
    cleaner: Option<cleaner::Cleaner>,
    city: city::City,
    pointers: pointers::Pointers,
    images: images::Images,
    hot: hot::Hot,
    /// Reload the image list once the running job ends.
    reload_images: bool,
    /// Selected row: app name in Apps, pid in Processes (moved with ↑/↓).
    sel_app: Option<String>,
    sel_pid: Option<u32>,
    /// Scroll the selected row into view on the next frame.
    scroll_sel: bool,
    show_keys: bool,
    focus_filter: bool,
    /// Set by the global ⌃⌥D handler.
    hotkey_hit: Arc<AtomicBool>,
    _hotkeys: Option<global_hotkey::GlobalHotKeyManager>,
    ask: ask::Ask,
}

/// Apps started from Finder or launchd get a bare PATH; add the usual tool
/// folders so docker and friends are found.
pub fn extend_path() {
    let home = sys::home();
    let extra = [
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
        home.join(".docker/bin").display().to_string(),
        "/Applications/Docker.app/Contents/Resources/bin".to_string(),
    ];
    let path = std::env::var("PATH").unwrap_or_default();
    let mut parts: Vec<String> = path.split(':').filter(|p| !p.is_empty()).map(str::to_string).collect();
    for e in extra {
        if !parts.contains(&e) {
            parts.push(e);
        }
    }
    std::env::set_var("PATH", parts.join(":"));
}

/// When a moving picture is due again: 30 a second, or 20 while another
/// window has the keyboard.
fn next(ctx: &egui::Context) -> Duration {
    // Test hook: a window at the side counts as in use, unless DISKCLEAN_ASIDE=idle.
    let used = ctx.input(|i| i.focused) || std::env::var("DISKCLEAN_ASIDE").is_ok_and(|v| v != "idle");
    Duration::from_millis(if used { 33 } else { 50 })
}

pub fn run(_raw: &[String]) -> Result<(), String> {
    extend_path();

    let mon = Monitor::new(true)?;
    let view = std::env::var("DISKCLEAN_VIEW").ok().and_then(|v| v.parse::<usize>().ok()).and_then(|i| VIEWS.get(i.wrapping_sub(1))).map_or(View::Overview, |v| v.0);
    let shot = std::env::var("DISKCLEAN_SHOT").ok().map(|p| (p, Instant::now(), false));
    if shot.is_none() {
        crate::bar::ensure_running();
        // For when it was closed; it gets some time to come first.
        crate::trace::keep(Duration::from_secs(20));
    }
    // Test hook: DISKCLEAN_ASIDE=1400 opens the window that far to the right, on
    // top of all others so that it keeps drawing, without taking the keyboard.
    let aside = std::env::var("DISKCLEAN_ASIDE").ok().map(|x| x.parse().unwrap_or(1400.0f32));
    let mut opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("diskclean")
            // Test hook: DISKCLEAN_WIDTH=points tries a narrower window.
            .with_inner_size([std::env::var("DISKCLEAN_WIDTH").ok().and_then(|w| w.parse().ok()).unwrap_or(1240.0), 820.0])
            .with_min_inner_size([920.0, 600.0]),
        ..Default::default()
    };
    if let Some(x) = aside {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        opts.viewport = opts.viewport.with_active(false).with_always_on_top().with_mouse_passthrough(true).with_position([x, 60.0]);
        opts.event_loop_builder = Some(Box::new(|b| {
            b.with_activation_policy(ActivationPolicy::Accessory).with_activate_ignoring_other_apps(false);
        }));
    }
    eframe::run_native(
        "diskclean",
        opts,
        Box::new(move |cc| {
            theme(&cc.egui_ctx);
            if let Some(r) = &cc.wgpu_render_state {
                let _ = stage::TARGET.set(r.target_format);
            }
            let mut g = Gui {
                mon,
                view: View::Overview,
                sort: Sort::Cpu,
                filter: String::new(),
                confirm: None,
                confirm_clean: None,
                guard: Arc::new(Mutex::new(None)),
                guard_busy: Arc::new(AtomicBool::new(false)),
                job: None,
                last: Instant::now(),
                paused: false,
                shot,
                shot_step: 0,
                front: false,
                hist_hours: 24,
                hist_spots: Vec::new(),
                hist: None,
                explore: None,
                cleaner: None,
                city: city::City::default(),
                pointers: pointers::Pointers::default(),
                images: images::Images::default(),
                hot: hot::Hot::default(),
                reload_images: false,
                sel_app: None,
                sel_pid: None,
                scroll_sel: false,
                show_keys: false,
                focus_filter: false,
                hotkey_hit: Arc::new(AtomicBool::new(false)),
                _hotkeys: None,
                ask: ask::Ask::default(),
            };
            g._hotkeys = keys::register_global(&cc.egui_ctx, &g.hotkey_hit);
            g.set_view(view);
            // Test hook: open the folder browser at a path.
            if let Some(p) = std::env::var("DISKCLEAN_BROWSE").ok().filter(|p| !p.is_empty()) {
                g.explore = Some(explore::Explorer::open(sys::expand(&p)));
                g.set_view(View::Disk);
            }
            // Test hook: open the city of an app.
            if let Some(a) = std::env::var("DISKCLEAN_CITY").ok().filter(|a| !a.is_empty()) {
                let pid = g.mon.snap.procs.iter().filter(|p| p.app == a).max_by_key(|p| p.mem).map(|p| p.pid);
                g.city.open(Some(a));
                if let Some(pid) = pid.filter(|_| std::env::var_os("DISKCLEAN_CITY_INSIDE").is_some()) {
                    g.city.enter(pid, "Main".into());
                }
                g.set_view(View::City);
            }
            // Test hook: open a journey (save, start, far; anything else is the key press).
            if let Ok(which) = std::env::var("DISKCLEAN_JOURNEY") {
                let tale = [journey::Tale::Save, journey::Tale::Start, journey::Tale::Far].into_iter().find(|t| format!("{t:?}").to_lowercase() == which);
                let mut j = journey::Journey::open(tale.unwrap_or(journey::Tale::Key));
                j.go(&cc.egui_ctx);
                g.city.journey = Some(j);
                g.set_view(View::City);
            }
            // Test hooks: the city for kids, the panel about what is real, the tour.
            g.city.kid = std::env::var_os("DISKCLEAN_KID").is_some();
            g.city.facts = std::env::var_os("DISKCLEAN_FACTS").is_some();
            if let Some(n) = std::env::var("DISKCLEAN_TOUR").ok().and_then(|n| n.parse().ok()) {
                g.city.start_tour(n);
            }
            // Test hook: open the machine under the city.
            if std::env::var_os("DISKCLEAN_MACHINE").is_some() {
                g.city.machine = Some(machine::View::default());
                g.set_view(View::City);
            }
            // Test hook: DISKCLEAN_POINTERS=scene,steps per second (0 = full speed).
            if let Some(p) = std::env::var("DISKCLEAN_POINTERS").ok().filter(|p| !p.is_empty()) {
                let (scene, speed) = p.split_once(',').unwrap_or((&p, ""));
                g.pointers.choose(scene.parse().unwrap_or(0), speed.parse().ok());
                g.set_view(View::Pointers);
            }
            // Test hook: open the Clean page of a path.
            if let Some(p) = std::env::var("DISKCLEAN_CLEAN").ok().filter(|p| !p.is_empty()) {
                g.cleaner = Some(cleaner::Cleaner::open(&p, sys::expand(&p)));
                g.set_view(View::Disk);
            }
            Ok(Box::new(g))
        }),
    )
    .map_err(|e| e.to_string())
}

fn theme(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    for (t, s) in [
        (egui::TextStyle::Body, 14.0),
        (egui::TextStyle::Button, 14.0),
        (egui::TextStyle::Small, 12.0),
        (egui::TextStyle::Heading, 22.0),
        (egui::TextStyle::Monospace, 13.0),
    ] {
        if let Some(f) = style.text_styles.get_mut(&t) {
            f.size = s;
        }
    }
    let v = &mut style.visuals;
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.extreme_bg_color = Color32::from_rgb(14, 16, 20);
    v.faint_bg_color = Color32::from_rgb(32, 36, 46);
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = Color32::from_rgb(40, 80, 110);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    ctx.set_global_style(style);
}

// ---------------------------------------------------------------- helpers

fn heat(p: f64) -> Color32 {
    match view::heat(p) {
        Heat::High => RED,
        Heat::Mid => YELLOW,
        Heat::Low => GREEN,
    }
}

fn warm(watts: f32) -> Color32 {
    match view::warm(watts) {
        Heat::High => RED,
        Heat::Mid => WARM,
        Heat::Low => GREEN,
    }
}

fn card<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !title.is_empty() {
                ui.label(RichText::new(title).size(13.0).color(MUTED).strong());
                ui.add_space(2.0);
            }
            add(ui)
        })
        .inner
}

fn big(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    ui.label(RichText::new(text).size(30.0).strong().color(color));
}

fn muted(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).color(MUTED));
}

/// Filled line graph of the last values, newest at the right.
fn graph(ui: &mut Ui, id: &str, series: &[(&VecDeque<u64>, Color32, f64)], height: f32, ymax: Option<f64>, unit: &'static str) {
    let mut p = Plot::new(id)
        .height(height)
        .show_axes([false, true])
        .show_grid([false, true])
        .allow_drag(false)
        .allow_zoom(false)
        .allow_scroll(false)
        .allow_boxed_zoom(false)
        .allow_double_click_reset(false)
        .show_background(false)
        .include_y(0.0)
        .include_x(-(monitor::HISTORY as f64 / 5.0))
        .include_x(0.0)
        .y_axis_min_width(40.0)
        .label_formatter(move |h| {
            let v = match h {
                egui_plot::HoverPosition::NearDataPoint { position, .. } => position,
                egui_plot::HoverPosition::Elsewhere { position } => position,
            };
            Some(format!("{:.0} s ago\n{}", -v.x, fmt_unit(v.y, unit)))
        })
        .y_axis_formatter(move |m, _| fmt_unit(m.value, unit));
    if let Some(m) = ymax {
        p = p.include_y(m);
    }
    p.show(ui, |pu| {
        for (i, (q, c, scale)) in series.iter().enumerate() {
            let n = q.len();
            let pts: PlotPoints = q.iter().enumerate().map(|(j, v)| [j as f64 - n as f64 + 1.0, *v as f64 * scale]).collect();
            pu.line(Line::new(format!("s{i}"), pts).color(*c).width(1.6).fill(0.0).fill_alpha(0.18));
        }
    });
}

/// Graph over clock time: x is hours relative to now. `shade` draws faint bands.
fn time_plot(ui: &mut Ui, id: &str, series: &[(&Vec<Vec<[f64; 2]>>, Color32)], shade: &[Vec<[f64; 2]>], hours: i64, ymax: Option<f64>, unit: &'static str) {
    let now = sys::now();
    let mut p = Plot::new(id)
        .height(150.0)
        .allow_drag(false)
        .allow_zoom(false)
        .allow_scroll(false)
        .allow_boxed_zoom(false)
        .allow_double_click_reset(false)
        .show_background(false)
        .include_x(-(hours as f64))
        .include_x(0.0)
        .include_y(0.0)
        .y_axis_min_width(40.0)
        .x_axis_formatter(move |m, _| crate::past::clock(now + (m.value * 3600.0) as i64))
        .y_axis_formatter(move |m, _| fmt_unit(m.value, unit))
        .label_formatter(move |h| {
            let v = match h {
                egui_plot::HoverPosition::NearDataPoint { position, .. } => position,
                egui_plot::HoverPosition::Elsewhere { position } => position,
            };
            Some(format!("{}\n{}", crate::past::clock(now + (v.x * 3600.0) as i64), fmt_unit(v.y, unit)))
        });
    if let Some(m) = ymax {
        p = p.include_y(m);
    }
    p.show(ui, |pu| {
        for (i, seg) in shade.iter().enumerate() {
            pu.line(Line::new(format!("shade{i}"), PlotPoints::from(seg.clone())).color(Color32::from_rgba_unmultiplied(235, 190, 70, 30)).width(0.0).fill(0.0).fill_alpha(0.12));
        }
        for (k, (segs, c)) in series.iter().enumerate() {
            for (i, seg) in segs.iter().enumerate() {
                pu.line(Line::new(format!("s{k}_{i}"), PlotPoints::from(seg.clone())).color(*c).width(1.5).fill(0.0).fill_alpha(0.15));
            }
        }
    });
}

fn fmt_unit(v: f64, unit: &str) -> String {
    match unit {
        "%" => format!("{v:.0}%"),
        "B/s" => {
            if v <= 0.0 {
                "0".into()
            } else {
                format!("{}/s", size(v as u64))
            }
        }
        "W" => format!("{v:.1} W"),
        "GB" => format!("{v:.0} GB"),
        _ => format!("{v:.1}"),
    }
}

/// Horizontal bar made of colored parts, each a share of `total`.
fn stacked(ui: &mut Ui, parts: &[(u64, Color32)], total: u64, h: f32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), Color32::from_rgb(40, 44, 56));
    let mut x = rect.left();
    for (b, c) in parts {
        let pw = (*b as f32 / total.max(1) as f32 * w).min(rect.right() - x);
        if pw > 0.0 {
            p.rect_filled(egui::Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(pw, h)), CornerRadius::ZERO, *c);
            x += pw;
        }
    }
}

fn meter(ui: &mut Ui, frac: f64, color: Color32, h: f32) {
    stacked(ui, &[((frac.clamp(0.0, 1.0) * 10_000.0) as u64, color)], 10_000, h);
}

/// One color of a legend with its meaning.
fn swatch(ui: &mut Ui, c: Color32, text: impl Into<String>) {
    ui.spacing_mut().item_spacing.x = 5.0;
    ui.label(RichText::new("■").color(c));
    ui.label(RichText::new(text).color(MUTED).size(12.0));
    ui.add_space(12.0);
}

fn legend(ui: &mut Ui, items: &[(&str, u64, Color32)]) {
    egui::Grid::new(ui.next_auto_id()).num_columns(2).spacing([18.0, 2.0]).show(ui, |ui| {
        for (i, (n, b, c)) in items.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("■").color(*c));
                ui.label(format!("{n} {}", gb(*b)));
            });
            if i % 2 == 1 {
                ui.end_row();
            }
        }
    });
}

fn save_bmp(path: &str, img: &egui::ColorImage) -> std::io::Result<()> {
    let (w, h) = (img.resolution()[0] as u32, img.resolution()[1] as u32);
    let data = w * h * 4;
    let mut b = Vec::with_capacity(54 + data as usize);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(54u32 + data).to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(-(h as i32)).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    for v in [0u32, data, 2835, 2835, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    for px in img.pixels() {
        b.extend_from_slice(&[px.b(), px.g(), px.r(), 255]);
    }
    std::fs::write(path, b)
}

// ---------------------------------------------------------------- app

impl eframe::App for Gui {
    /// Test hook: with DISKCLEAN_SHOT, DISKCLEAN_INPUT="x,y;@x,y;esc;Space;text:hi" sends one
    /// step every 1.5 s from second 3: a click, only a hover (@), a key by
    /// name, or "key" for a space bar event through macOS.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some((_, start, _)) = &self.shot else { return };
        let due = (start.elapsed().as_secs_f32() - 3.0) / 1.5;
        let Ok(steps) = std::env::var("DISKCLEAN_INPUT") else { return };
        let Some(step) = steps.split(';').nth(self.shot_step).filter(|_| due >= self.shot_step as f32) else { return };
        self.shot_step += 1;
        if let Some(key) = if step == "esc" { Some(egui::Key::Escape) } else { egui::Key::from_name(step) } {
            raw.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
            return;
        }
        if let Some(t) = step.strip_prefix("text:") {
            raw.events.push(egui::Event::Text(t.to_string()));
            return;
        }
        // A real macOS key event, for the journey.
        if step == "key" {
            journey::press_space();
            return;
        }
        let Some((Ok(x), Ok(y))) = step.trim_start_matches('@').split_once(',').map(|(x, y)| (x.parse(), y.parse())) else { return };
        let pos = egui::pos2(x, y);
        raw.events.push(egui::Event::PointerMoved(pos));
        if !step.starts_with('@') {
            for pressed in [true, false] {
                raw.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            }
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Hidden or minimized: stop collecting until the window is back.
        let hidden = ctx.input(|i| i.viewport().minimized == Some(true) || i.viewport().occluded == Some(true));
        self.mon.wants.idle.store(hidden || self.paused, Relaxed);
        if !hidden && !self.paused && self.last.elapsed() >= Duration::from_millis(1000) {
            self.mon.refresh();
            self.last = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(1000));
        // The menu bar item brought us to the front and wants a page.
        let front = ctx.input(|i| i.focused);
        if front && !self.front {
            if let Some((v, _, _)) = crate::bar::wanted_view().and_then(|n| VIEWS.get(n.wrapping_sub(1))) {
                self.set_view(*v);
            }
        }
        self.front = front;
        self.keys(ctx);
        // The journey listens to the space bar only while it is on screen.
        if self.view != View::City {
            self.city.journey = None;
        }
        // Test hook: DISKCLEAN_SHOT=file.bmp saves a screenshot after a few seconds and exits.
        if let Some((path, start, asked)) = &mut self.shot {
            let wait = std::env::var("DISKCLEAN_SHOT_WAIT").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
            if !*asked && start.elapsed() > Duration::from_secs(wait) {
                *asked = true;
                let path = path.clone();
                let (c, start) = (ctx.clone(), *start);
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                    let _ = save_bmp(&path, &img);
                    eprintln!("{} pictures in {:.0} s", c.cumulative_frame_nr(), start.elapsed().as_secs_f32());
                    c.send_viewport_cmd(egui::ViewportCommand::Close);
                })));
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        egui::Panel::left("nav")
            .exact_size(200.0)
            .resizable(false)
            .frame(Frame::new().fill(Color32::from_rgb(22, 24, 31)).inner_margin(Margin::symmetric(12, 16)))
            .show(ui, |ui| self.nav(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::same(18)))
            .show(ui, |ui| {
                let slow_arc = Arc::clone(&self.mon.slow);
                let slow = slow_arc.lock().unwrap();
                let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                // Test hook: DISKCLEAN_SHOT_SCROLL=px screenshots further down.
                if let Some(px) = self.shot.as_ref().and(std::env::var("DISKCLEAN_SHOT_SCROLL").ok()).and_then(|v| v.parse().ok()) {
                    area = area.vertical_scroll_offset(px);
                }
                area.show(ui, |ui| match self.view {
                    View::Overview => self.overview(ui, &slow),
                    View::History => self.history(ui, &slow),
                    View::Apps => self.apps(ui),
                    View::Processes => self.procs(ui),
                    View::Power => self.power(ui, &slow),
                    View::Network => self.network(ui),
                    View::Docker => self.docker(ui, &slow),
                    View::Disk => self.disk(ui, &slow),
                    View::Ask => self.ask_view(ui),
                    View::City => self.city(ui, &slow),
                    View::Pointers => self.pointers(ui),
                    View::Hot => self.hot(ui, &slow),
                });
            });
        self.modals(ui.ctx());
    }
}

impl Gui {
    fn set_view(&mut self, v: View) {
        if v != self.view {
            self.view = v;
            self.sort = match v {
                View::Network => Sort::NetIn,
                View::Power => Sort::Energy,
                _ => Sort::Cpu,
            };
        }
        self.mon.wants.net.store(v == View::Network, Relaxed);
        if v == View::Disk {
            monitor::want_spots(&self.mon);
        }
    }

    fn nav(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("diskclean").size(22.0).strong().color(ACCENT));
        let s = &self.mon.snap;
        ui.label(RichText::new(format!("{}\n{} cores · up {}", s.cpu_brand, s.cores.len(), dur(s.uptime))).size(12.0).color(MUTED));
        ui.add_space(14.0);
        // The newest page is the second one here; the numbers of the others stay.
        let last = VIEWS.len() - 1;
        for i in [0, last].into_iter().chain(1..last) {
            let (v, icon, name) = VIEWS[i];
            let sel = self.view == v;
            let text = RichText::new(format!("{icon}   {name}")).size(15.0).color(if sel { Color32::WHITE } else { TEXT });
            let b = egui::Button::new(text)
                .right_text(RichText::new(match v {
                    View::Pointers => "⌘P".into(),
                    View::Hot => "⌘Y".into(),
                    _ => format!("⌘{}", (i + 1) % 10),
                }).size(11.0).color(MUTED))
                .fill(if sel { Color32::from_rgb(40, 70, 95) } else { Color32::TRANSPARENT })
                .stroke(Stroke::NONE)
                .min_size(Vec2::new(ui.available_width(), 34.0));
            if ui.add(b).clicked() {
                self.set_view(v);
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            let label = if self.paused { "▶  Resume" } else { "⏸  Pause updates" };
            if ui.button(label).clicked() {
                self.paused = !self.paused;
            }
            muted(ui, "Updates every second · Space");
            if ui.add(egui::Button::new(RichText::new("⌨  Shortcuts  ⌘?").color(MUTED)).frame(false)).clicked() {
                self.show_keys = true;
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, title: &str, filter: bool) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new(title).strong());
            if filter {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.filter.is_empty() && ui.button("✕").clicked() {
                        self.filter.clear();
                    }
                    let r = ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter by name  ⌘F").desired_width(220.0));
                    if std::mem::take(&mut self.focus_filter) {
                        r.request_focus();
                    }
                });
            }
        });
        ui.add_space(6.0);
    }

    // ------------------------------------------------------------ overview

    fn overview(&mut self, ui: &mut Ui, slow: &Slow) {
        self.header(ui, "Overview", false);
        let s = &self.mon.snap;
        let ins = monitor::insights(s, slow, &self.mon.hist);
        card(ui, "WHAT NEEDS ATTENTION", |ui| {
            if ins.is_empty() {
                ui.label(RichText::new("● All normal").color(GREEN));
            }
            for (l, t) in &ins {
                let c = match l {
                    Level::Bad => RED,
                    Level::Warn => YELLOW,
                    Level::Info => BLUE,
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("●").color(c));
                    ui.label(t);
                });
            }
        });
        ui.add_space(10.0);

        let hist = &self.mon.hist;
        ui.columns(3, |c| {
            card(&mut c[0], "CPU", |ui| {
                ui.horizontal(|ui| {
                    big(ui, format!("{:.0}%", s.cpu), heat(s.cpu as f64));
                    muted(ui, format!("load {:.1} {:.1} {:.1}", s.load[0], s.load[1], s.load[2]));
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let n = s.cores.len().max(1) as f32;
                    let w = ((ui.available_width() - 4.0 * (n - 1.0)) / n).floor().max(2.0);
                    for u in &s.cores {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 26.0), egui::Sense::hover());
                        let p = ui.painter();
                        p.rect_filled(r, CornerRadius::same(3), Color32::from_rgb(40, 44, 56));
                        let h = r.height() * (*u / 100.0).clamp(0.0, 1.0);
                        p.rect_filled(egui::Rect::from_min_max(egui::pos2(r.left(), r.bottom() - h), r.max), CornerRadius::same(3), heat(*u as f64));
                    }
                });
                graph(ui, "cpu", &[(&hist.cpu, ACCENT, 1.0)], 90.0, Some(100.0), "%");
            });
            card(&mut c[1], "MEMORY", |ui| {
                let pct = s.mem_used as f64 * 100.0 / s.mem_total.max(1) as f64;
                ui.horizontal(|ui| {
                    big(ui, gb(s.mem_used), heat(pct));
                    let (t, col) = match slow.pressure {
                        4 => ("pressure critical", RED),
                        2 => ("pressure high", YELLOW),
                        1 => ("pressure normal", GREEN),
                        _ => ("", MUTED),
                    };
                    ui.vertical(|ui| {
                        muted(ui, format!("of {}", gb(s.mem_total)));
                        ui.label(RichText::new(t).color(col));
                    });
                });
                if let Some(v) = &slow.vm {
                    stacked(ui, &[(v.app, ACCENT), (v.wired, YELLOW), (v.compressed, PURPLE), (v.cached, MUTED)], s.mem_total, 10.0);
                    legend(ui, &[("Apps", v.app, ACCENT), ("Wired", v.wired, YELLOW), ("Compressed", v.compressed, PURPLE), ("Swap", s.swap_used, RED)]);
                }
                graph(ui, "mem", &[(&hist.mem, PURPLE, 1.0)], 62.0, Some(100.0), "%");
            });
            card(&mut c[2], "BATTERY", |ui| match &slow.battery {
                Some(b) => {
                    let col = if b.percent < 20 { RED } else if b.percent < 40 { YELLOW } else { GREEN };
                    ui.horizontal(|ui| {
                        big(ui, format!("{}%", b.percent), col);
                        ui.vertical(|ui| {
                            let (t, c) = battery_state(b);
                            ui.label(RichText::new(t).color(c));
                            if let Some(m) = b.to_empty {
                                muted(ui, format!("{} left", dur(m as u64 * 60)));
                            } else if let Some(m) = b.to_full {
                                muted(ui, format!("full in {}", dur(m as u64 * 60)));
                            }
                        });
                    });
                    meter(ui, b.percent as f64 / 100.0, col, 10.0);
                    muted(ui, format!("health {}  ·  {} cycles{}", b.health.map_or("?".into(), |h| format!("{h}%")), b.cycles, b.adapter_w.map_or(String::new(), |w| format!("  ·  {w} W charger"))));
                    graph(ui, "drain", &[(&hist.drain, YELLOW, 0.1)], 62.0, None, "W");
                }
                None => muted(ui, "No battery data yet"),
            });
        });
        ui.add_space(10.0);
        ui.columns(3, |c| {
            card(&mut c[0], "NETWORK", |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("↓ {}", rate(s.net_in))).size(18.0).color(GREEN));
                    ui.label(RichText::new(format!("↑ {}", rate(s.net_out))).size(18.0).color(PURPLE));
                });
                graph(ui, "net", &[(&hist.net_in, GREEN, 1.0), (&hist.net_out, PURPLE, 1.0)], 80.0, None, "B/s");
            });
            card(&mut c[1], "DISK", |ui| {
                if let Some(d) = &slow.disk {
                    let pct = d.used as f64 * 100.0 / d.total.max(1) as f64;
                    let col = if d.avail < 30 << 30 { RED } else if d.avail < 60 << 30 { YELLOW } else { GREEN };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} free", gb(d.avail))).size(18.0).color(col));
                        muted(ui, format!("of {} · {pct:.0}% full", gb(d.total)));
                    });
                    meter(ui, pct / 100.0, col, 8.0);
                }
                muted(ui, format!("read {}   write {}", rate(s.read), rate(s.write)));
                graph(ui, "disk", &[(&hist.read, GREEN, 1.0), (&hist.write, BLUE, 1.0)], 62.0, None, "B/s");
            });
            card(&mut c[2], "DOCKER", |ui| match slow.docker.as_ref() {
                Some(d) if d.running => {
                    let vm = s.apps.iter().find(|a| a.name == monitor::DOCKER_VM);
                    let cores = vm.map_or(0.0, |v| v.cpu / 100.0);
                    big(ui, format!("{cores:.1} cores"), heat(cores as f64 * 25.0));
                    muted(ui, format!("{} running container(s)", d.containers.len()));
                    muted(ui, format!("VM limit {} CPUs, {}", d.vm_cpus.map_or("?".into(), |c| c.to_string()), d.vm_mem.map_or("?".into(), gb)));
                    for c in d.containers.iter().take(3) {
                        ui.label(format!("{}  {:.0}%", c.name, c.cpu));
                    }
                }
                Some(_) => muted(ui, "Docker is not running"),
                None => muted(ui, "Checking…"),
            });
        });
        ui.add_space(10.0);

        let apps = s.apps.clone();
        let mut go: Option<String> = None;
        ui.columns(3, |c| {
            for (i, (title, key)) in [("TOP CPU", Sort::Cpu), ("TOP MEMORY", Sort::Mem), ("TOP HEAT", Sort::Energy)].into_iter().enumerate() {
                card(&mut c[i], title, |ui| {
                    let list = view::sorted(&apps, key, "");
                    let max = list.first().map_or(1.0, |a| a.key(key)).max(0.001);
                    for a in list.iter().filter(|a| a.key(key) > if key == Sort::Energy { 0.005 } else { 0.0 }).take(8) {
                        let v = a.key(key);
                        let txt = match key {
                            Sort::Cpu => format!("{v:.0}%"),
                            Sort::Mem => gb(a.mem),
                            _ => monitor::watts(a.power).unwrap_or_default(),
                        };
                        ui.horizontal(|ui| {
                            if ui.add(egui::Label::new(&a.name).truncate().sense(egui::Sense::click())).on_hover_text("Show its processes").clicked() {
                                go = Some(a.name.clone());
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(txt).strong());
                            });
                        });
                        meter(ui, v / max, [ACCENT, PURPLE, WARM][i], 4.0);
                    }
                });
            }
        });
        if let Some(name) = go {
            self.filter = name;
            self.set_view(View::Processes);
        }
    }

    // ------------------------------------------------------------ history

    fn history(&mut self, ui: &mut Ui, slow: &Slow) {
        use crate::past::{self, clock, core_time, span};
        use crate::record;
        if self.hist.as_ref().is_none_or(|(t, _, _)| t.elapsed() > Duration::from_secs(60)) {
            self.hist = Some((Instant::now(), record::load_samples(), record::load_alerts()));
            self.hist_spots = record::load_spot_history();
        }
        ui.horizontal(|ui| {
            ui.heading(RichText::new("History").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (h, l) in [(168, "7 days"), (24, "24 hours"), (6, "6 hours")] {
                    if ui.selectable_label(self.hist_hours == h, l).clicked() {
                        self.hist_hours = h;
                    }
                }
            });
        });
        ui.add_space(6.0);
        let installed = record::installed();
        let mut turn_on = false;
        if !installed {
            card(ui, "BACKGROUND RECORDING IS OFF", |ui| {
                ui.label("Turn it on to keep one sample a minute, even when this window is closed. It costs about 0.04 s of CPU a minute and also sends alerts (disk almost full, battery draining while plugged in, an app using 2+ cores for 10 minutes).");
                turn_on = ui.add(egui::Button::new(RichText::new("Turn on recording").color(Color32::BLACK)).fill(ACCENT)).clicked();
            });
            ui.add_space(10.0);
        }
        if turn_on {
            self.start_job("Background recording", &["record", "--install"]);
            self.hist = None;
        }
        let Some((_, samples, alerts)) = &self.hist else { return };
        let hours = self.hist_hours;
        let now = sys::now();
        let from = now - hours * 3600;
        let sum = past::summarize(samples, alerts.iter().map(|a| record::Alert { time: a.time, key: a.key.clone(), text: a.text.clone() }).collect(), hours);
        if sum.samples == 0 {
            card(ui, "", |ui| muted(ui, "No samples in this range yet. They appear one a minute once recording is on."));
            return;
        }
        muted(ui, format!("{} samples, recorded for {} (asleep or off the rest).", sum.samples, span(sum.awake)));
        ui.add_space(4.0);

        ui.columns(4, |c| {
            card(&mut c[0], "CPU", |ui| {
                big(ui, format!("{:.0}% avg", sum.cpu_avg), heat(sum.cpu_avg as f64));
                muted(ui, format!("peak {:.0}% at {}", sum.cpu_peak.0, clock(sum.cpu_peak.1)));
            });
            card(&mut c[1], "MEMORY", |ui| {
                big(ui, format!("{:.0}% avg", sum.mem_avg_pct), heat(sum.mem_avg_pct as f64));
                muted(ui, format!("swap up to {}{}", gb(sum.swap_max), if sum.pressure_high > 0 { format!(" · pressure high {}", span(sum.pressure_high)) } else { String::new() }));
            });
            card(&mut c[2], "BATTERY", |ui| {
                if sum.on_battery > 0 {
                    big(ui, format!("{}% used", sum.battery_used), if sum.battery_avg_w > 15.0 { YELLOW } else { GREEN });
                    muted(ui, format!("{} on battery · avg {:.1} W", span(sum.on_battery), sum.battery_avg_w));
                } else {
                    big(ui, "plugged in", TEXT);
                    muted(ui, "never on battery in this range");
                }
            });
            card(&mut c[3], "DISK FREE", |ui| {
                let d = sum.disk_last as i64 - sum.disk_first as i64;
                let (t, col) = if d < 0 { (format!("-{}", gb(d.unsigned_abs())), RED) } else { (format!("+{}", gb(d as u64)), GREEN) };
                big(ui, t, col);
                muted(ui, format!("{} -> {}", gb(sum.disk_first), gb(sum.disk_last)));
            });
        });
        ui.add_space(10.0);

        let pts: Vec<&record::Sample> = samples.iter().filter(|x| x.time >= from).collect();
        // Split lines at gaps so sleep does not draw a straight line across.
        let series = |f: &dyn Fn(&record::Sample) -> Option<f64>| -> Vec<Vec<[f64; 2]>> {
            let mut segs: Vec<Vec<[f64; 2]>> = vec![Vec::new()];
            let mut last_t = None;
            for x in &pts {
                if last_t.is_some_and(|t| x.time - t > record::MAX_GAP) {
                    segs.push(Vec::new());
                }
                last_t = Some(x.time);
                if let Some(v) = f(x) {
                    segs.last_mut().unwrap().push([(x.time - now) as f64 / 3600.0, v]);
                }
            }
            segs.retain(|s| !s.is_empty());
            segs
        };
        let cpu = series(&|x| Some(x.cpu as f64));
        let mem = series(&|x| (x.mem_total > 0).then(|| x.mem_used as f64 * 100.0 / x.mem_total as f64));
        let bat = series(&|x| x.battery.map(f64::from));
        let disk = series(&|x| (x.disk_free > 0).then(|| x.disk_free as f64 / (1u64 << 30) as f64));
        // Unplugged stretches, shaded on the battery graph.
        let unplugged = series(&|x| (!x.on_ac).then_some(100.0));
        ui.columns(2, |c| {
            card(&mut c[0], "CPU %", |ui| time_plot(ui, "h_cpu", &[(&cpu, ACCENT)], &[], hours, Some(100.0), "%"));
            card(&mut c[1], "MEMORY USED %", |ui| time_plot(ui, "h_mem", &[(&mem, PURPLE)], &[], hours, Some(100.0), "%"));
        });
        ui.add_space(10.0);
        ui.columns(2, |c| {
            card(&mut c[0], "BATTERY % (shaded: unplugged)", |ui| time_plot(ui, "h_bat", &[(&bat, GREEN)], &unplugged, hours, Some(100.0), "%"));
            card(&mut c[1], "DISK FREE (GB)", |ui| time_plot(ui, "h_disk", &[(&disk, BLUE)], &[], hours, None, "GB"));
        });
        ui.add_space(10.0);

        let rep = crate::blame::report(samples, from, now + 1);
        ui.columns(2, |c| {
            card(&mut c[0], "WHAT USED THE BATTERY (estimate)", |ui| {
                let Some(b) = &rep.battery else {
                    muted(ui, "Less than 15 minutes awake on battery in this range.");
                    return;
                };
                muted(ui, format!(
                    "{}% used · {:.1} W avg · model: {:.1} W idle + {:.1} W per busy core",
                    b.used_awake + b.used_asleep,
                    b.avg_w,
                    b.model.base,
                    b.model.per_core
                ));
                ui.add_space(4.0);
                let max = b.apps.first().map_or(1.0, |e| e.battery_pct).max(1.0);
                for e in b.apps.iter().filter(|e| e.battery_pct >= 0.5).take(8) {
                    let row = ui.horizontal(|ui| {
                        ui.add(egui::Label::new(&e.app).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("{:.0}%", e.battery_pct)).strong());
                        });
                    });
                    if let Some(t) = brain::tip(&e.app, false) {
                        row.response.on_hover_text(t);
                    }
                    meter(ui, e.battery_pct / max, YELLOW, 4.0);
                }
                if let Some((a, t)) = b.apps.iter().filter(|e| e.battery_pct >= 5.0).find_map(|e| brain::tip(&e.app, false).filter(|_| e.app != brain::IDLE).map(|t| (&e.app, t))) {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{a}: {t}")).color(MUTED).size(12.0));
                }
            });
            card(&mut c[1], "WHAT FILLS THE MEMORY", |ui| {
                let Some(m) = &rep.memory else {
                    muted(ui, "No samples in this range.");
                    return;
                };
                let tight = m.tight_secs > 0;
                muted(ui, format!(
                    "{} RAM · pressure high {} · swap up to {}{}",
                    gb(m.mem_total),
                    span(m.tight_secs),
                    gb(m.swap_max),
                    if tight { " · bars: memory held while it was tight" } else { "" }
                ));
                if m.old_measure {
                    ui.label(RichText::new("Recorded before 0.8 with resident size, too low for VMs like Docker. New samples use the real footprint.").color(YELLOW).size(12.0));
                }
                ui.add_space(4.0);
                for a in m.apps.iter().filter(|a| a.peak >= 200 << 20).take(8) {
                    let row = ui.horizontal(|ui| {
                        ui.add(egui::Label::new(&a.app).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            muted(ui, format!("peak {}", gb(a.peak)));
                            ui.label(RichText::new(gb(if tight { a.when_tight } else { a.typical })).strong());
                        });
                    });
                    if let Some(t) = brain::tip(&a.app, true) {
                        row.response.on_hover_text(t);
                    }
                    let v = if tight { a.when_tight } else { a.typical };
                    meter(ui, v as f64 / m.mem_total.max(1) as f64, PURPLE, 4.0);
                }
                if let Some((n, t)) = m.apps.iter().take(3).find_map(|a| brain::tip(&a.app, true).map(|t| (&a.app, t))) {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{n}: {t}")).color(MUTED).size(12.0));
                }
            });
        });
        ui.add_space(10.0);
        ui.columns(2, |c| {
            let list = |ui: &mut Ui, v: &[(String, f64)], color: Color32| {
                if v.is_empty() {
                    muted(ui, "nothing yet");
                }
                let max = v.first().map_or(1.0, |x| x.1).max(1.0);
                for (a, cs) in v.iter().filter(|(_, cs)| *cs >= 30.0).take(8) {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(a).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(core_time(*cs)).strong());
                        });
                    });
                    meter(ui, cs / max, color, 4.0);
                }
            };
            card(&mut c[0], "MOST CPU TIME (heat)", |ui| list(ui, &sum.top_cpu, ACCENT));
            card(&mut c[1], "ALERTS", |ui| {
                if sum.alerts.is_empty() {
                    muted(ui, "none in this range");
                }
                for a in sum.alerts.iter().rev().take(8) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(clock(a.time)).color(MUTED));
                        ui.label(&a.text);
                    });
                }
            });
        });
        let grew = past::folder_growth(&self.hist_spots, from);
        if !grew.is_empty() {
            ui.add_space(10.0);
            let mut clean_place = None;
            card(ui, "WATCHED PLACES THAT CHANGED", |ui| {
                egui::Grid::new("grew").num_columns(4).spacing([24.0, 6.0]).show(ui, |ui| {
                    for (label, a, b) in grew.iter().take(8) {
                        let (t, col) = if b >= a { (format!("+{}", gb(b - a)), RED) } else { (format!("-{}", gb(a - b)), GREEN) };
                        ui.label(RichText::new(t).color(col).strong());
                        ui.label(label);
                        muted(ui, format!("{} -> {}", gb(*a), gb(*b)));
                        if let Some(sp) = slow.spots.iter().find(|s| s.label == *label) {
                            if ui.small_button("Clean…").clicked() {
                                clean_place = Some(cleaner::Cleaner::open(&sp.label, sys::expand(&sp.path)));
                            }
                        }
                        ui.end_row();
                    }
                });
            });
            if clean_place.is_some() {
                self.cleaner = clean_place;
                self.explore = None;
                // Not set_view: it locks `slow`, which is held while drawing.
                self.view = View::Disk;
            }
        }
        ui.add_space(6.0);
        muted(ui, "Per-app CPU covers your own apps; system processes such as WindowServer are only in the total.");
    }

    // ------------------------------------------------------------ tables

    fn sort_header(&mut self, ui: &mut Ui, label: &str, s: Sort) {
        let active = self.sort == s;
        let t = RichText::new(if active { format!("{label} ▼") } else { label.to_string() }).strong().color(if active { ACCENT } else { MUTED });
        if ui.add(egui::Label::new(t).sense(egui::Sense::click())).clicked() {
            self.sort = s;
        }
    }

    fn apps(&mut self, ui: &mut Ui) {
        self.header(ui, "Apps", true);
        let list = view::sorted(&self.mon.snap.apps, self.sort, &self.filter);
        let total_mem = self.mon.snap.mem_total.max(1) as f64;
        let mut go = None;
        let mut quit = None;
        let rk = self.row_keys(ui.ctx());
        let cur = self.sel_app.as_ref().and_then(|n| list.iter().position(|a| &a.name == n));
        let sel = keys::step(cur, list.len(), &rk);
        if sel != cur {
            self.scroll_sel = true;
        }
        self.sel_app = sel.map(|i| list[i].name.clone());
        if let Some(i) = sel {
            if rk.enter {
                go = Some(list[i].name.clone());
            }
            if rk.delete {
                quit = Some(list[i].clone());
            }
        }
        let scroll = std::mem::take(&mut self.scroll_sel).then_some(sel).flatten();
        let mut clicked = None;
        card(ui, &format!("{} APPS · click a column to sort, a name to see its processes · ↑↓ Return ⌘⌫", list.len()), |ui| {
            let mut t = TableBuilder::new(ui)
                .id_salt("apps")
                .sense(egui::Sense::click());
            if let Some(i) = scroll {
                t = t.scroll_to_row(i, None);
            }
            t
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::remainder().at_least(220.0).clip(true))
                .columns(Column::exact(80.0), 6)
                .column(Column::exact(60.0))
                .header(24.0, |mut h| {
                    for (l, s) in [("App", Sort::Name), ("Procs", Sort::Count), ("CPU %", Sort::Cpu), ("Memory", Sort::Mem), ("Power", Sort::Energy), ("Read", Sort::Read), ("Write", Sort::Write)] {
                        h.col(|ui| self.sort_header(ui, l, s));
                    }
                    h.col(|_| {});
                })
                .body(|body| {
                    body.rows(24.0, list.len(), |mut r| {
                        let a = &list[r.index()];
                        r.set_selected(sel == Some(r.index()));
                        r.col(|ui| {
                            if ui.add(egui::Label::new(&a.name).truncate().sense(egui::Sense::click())).clicked() {
                                go = Some(a.name.clone());
                            }
                        });
                        r.col(|ui| {
                            muted(ui, a.procs.to_string());
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(format!("{:.1}", a.cpu)).color(heat(a.cpu as f64 / 2.0)));
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(size(a.mem)).color(heat(a.mem as f64 * 400.0 / total_mem)));
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(monitor::watts(a.power).unwrap_or("·".into())).color(warm(a.power.all())));
                        });
                        r.col(|ui| {
                            ui.label(rate(a.read));
                        });
                        r.col(|ui| {
                            ui.label(rate(a.write));
                        });
                        r.col(|ui| {
                            if ui.small_button("Quit").on_hover_text("Ask this app to quit").clicked() {
                                quit = Some(a.clone());
                            }
                        });
                        if r.response().clicked() {
                            clicked = Some(a.name.clone());
                        }
                    });
                });
        });
        if clicked.is_some() {
            self.sel_app = clicked;
        }
        if let Some(a) = quit {
            self.confirm = Some((a.name.clone(), monitor::roots(&self.mon.snap.procs, &a)));
        }
        if let Some(n) = go {
            self.filter = n;
            self.set_view(View::Processes);
        }
    }

    fn procs(&mut self, ui: &mut Ui) {
        self.header(ui, "Processes", true);
        let s = self.sort;
        let list: Vec<Proc> = view::sorted(&self.mon.snap.procs, s, &self.filter);
        let uptime = self.mon.snap.uptime;
        let mut quit = None;
        let rk = self.row_keys(ui.ctx());
        let cur = self.sel_pid.and_then(|p| list.iter().position(|x| x.pid == p));
        let sel = keys::step(cur, list.len(), &rk);
        if sel != cur {
            self.scroll_sel = true;
        }
        self.sel_pid = sel.map(|i| list[i].pid);
        if let (Some(i), true) = (sel, rk.delete) {
            quit = Some((format!("{} ({})", list[i].name, list[i].pid), vec![list[i].pid]));
        }
        let scroll = std::mem::take(&mut self.scroll_sel).then_some(sel).flatten();
        let mut clicked = None;
        card(ui, &format!("{} PROCESSES · ↑↓ select, ⌘⌫ quit", list.len()), |ui| {
            let mut t = TableBuilder::new(ui)
                .id_salt("procs")
                .sense(egui::Sense::click());
            if let Some(i) = scroll {
                t = t.scroll_to_row(i, None);
            }
            t
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::exact(70.0))
                .column(Column::remainder().at_least(200.0).clip(true))
                .column(Column::exact(170.0).clip(true))
                .columns(Column::exact(78.0), 5)
                .column(Column::exact(72.0))
                .column(Column::exact(60.0))
                .header(24.0, |mut h| {
                    for (l, s) in [("PID", Sort::Count), ("Process", Sort::Name)] {
                        h.col(|ui| self.sort_header(ui, l, s));
                    }
                    h.col(|ui| {
                        ui.label(RichText::new("App").strong().color(MUTED));
                    });
                    for (l, s) in [("CPU %", Sort::Cpu), ("Memory", Sort::Mem), ("Power", Sort::Energy), ("Read", Sort::Read), ("Write", Sort::Write)] {
                        h.col(|ui| self.sort_header(ui, l, s));
                    }
                    h.col(|ui| {
                        ui.label(RichText::new("Running").strong().color(MUTED));
                    });
                    h.col(|_| {});
                })
                .body(|body| {
                    body.rows(24.0, list.len(), |mut r| {
                        let p = &list[r.index()];
                        r.set_selected(sel == Some(r.index()));
                        r.col(|ui| muted(ui, p.pid.to_string()));
                        r.col(|ui| {
                            ui.add(egui::Label::new(&p.name).truncate()).on_hover_text(&p.exe);
                        });
                        r.col(|ui| muted(ui, &p.app));
                        r.col(|ui| {
                            ui.label(RichText::new(format!("{:.1}", p.cpu)).color(heat(p.cpu as f64 / 2.0)));
                        });
                        r.col(|ui| {
                            ui.label(size(p.mem));
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(monitor::watts(p.power).unwrap_or("·".into())).color(warm(p.power.all())));
                        });
                        r.col(|ui| {
                            ui.label(rate(p.read));
                        });
                        r.col(|ui| {
                            ui.label(rate(p.write));
                        });
                        r.col(|ui| muted(ui, if p.runtime > uptime { "·".into() } else { dur(p.runtime) }));
                        r.col(|ui| {
                            if ui.small_button("Quit").clicked() {
                                quit = Some((format!("{} ({})", p.name, p.pid), vec![p.pid]));
                            }
                        });
                        if r.response().clicked() {
                            clicked = Some(p.pid);
                        }
                    });
                });
        });
        if clicked.is_some() {
            self.sel_pid = clicked;
        }
        if quit.is_some() {
            self.confirm = quit;
        }
    }

    // ------------------------------------------------------------ power

    fn power(&mut self, ui: &mut Ui, slow: &Slow) {
        self.header(ui, "Power and battery", false);
        let hist = &self.mon.hist;
        let apps = view::sorted(&self.mon.snap.apps, Sort::Energy, "");
        ui.columns(2, |c| {
            card(&mut c[0], "BATTERY", |ui| match &slow.battery {
                Some(b) => {
                    let col = if b.percent < 20 { RED } else if b.percent < 40 { YELLOW } else { GREEN };
                    big(ui, format!("{}%", b.percent), col);
                    meter(ui, b.percent as f64 / 100.0, col, 10.0);
                    ui.add_space(6.0);
                    egui::Grid::new("bat").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                        let (t, c) = battery_state(b);
                        let row = |ui: &mut Ui, k: &str, v: RichText| {
                            muted(ui, k);
                            ui.label(v);
                            ui.end_row();
                        };
                        row(ui, "State", RichText::new(t).color(c));
                        row(ui, "Power flow", RichText::new(format!("{:+.1} W {}", b.watts, if b.watts < 0.0 { "out of battery" } else { "into battery" })));
                        if let Some(m) = b.to_empty {
                            row(ui, "Time left", RichText::new(dur(m as u64 * 60)));
                        }
                        if let Some(m) = b.to_full {
                            row(ui, "Full in", RichText::new(dur(m as u64 * 60)));
                        }
                        let hc = match b.health {
                            Some(h) if h < 80 => RED,
                            Some(h) if h < 85 => YELLOW,
                            _ => GREEN,
                        };
                        row(ui, "Health", RichText::new(b.health.map_or("?".into(), |h| format!("{h}% of new capacity"))).color(hc));
                        row(ui, "Cycles", RichText::new(b.cycles.to_string()));
                        if b.on_ac {
                            row(ui, "Charger", RichText::new(if b.adapter.is_empty() { b.adapter_w.map_or(String::new(), |w| format!("{w} W")) } else { b.adapter.clone() }));
                        }
                    });
                    ui.add_space(6.0);
                    muted(ui, "Battery power in or out (W)");
                    graph(ui, "drain2", &[(&hist.drain, YELLOW, 0.1)], 110.0, None, "W");
                }
                None => muted(ui, "No battery data yet"),
            });
            c[0].add_space(10.0);
            card(&mut c[0], "SETTINGS AND SLEEP", |ui| {
                let p = &slow.power;
                egui::Grid::new("pw").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                    muted(ui, "Low Power Mode on battery");
                    match p.low_power_battery {
                        Some(true) => ui.label(RichText::new("on").color(GREEN)),
                        Some(false) => ui.label(RichText::new("off").color(YELLOW)),
                        None => ui.label("?"),
                    };
                    ui.end_row();
                    muted(ui, "Screen off on battery after");
                    match p.display_sleep_battery {
                        Some(0) => ui.label(RichText::new("never").color(RED)),
                        Some(m) => ui.label(RichText::new(format!("{m} min")).color(if m > 15 { YELLOW } else { GREEN })),
                        None => ui.label("?"),
                    };
                    ui.end_row();
                    muted(ui, "Thermal warnings");
                    if p.thermal.is_empty() {
                        ui.label(RichText::new("none").color(GREEN));
                    } else {
                        ui.label(RichText::new(p.thermal.join("; ")).color(RED));
                    }
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Keeping the Mac awake").strong());
                if slow.blockers.is_empty() {
                    muted(ui, "nothing");
                }
                for b in &slow.blockers {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(&b.process);
                        muted(ui, format!("{}: {}", b.kind, b.reason));
                    });
                }
            });
            let list: Vec<&App> = apps.iter().filter(|a| a.power.all() >= 0.005).collect();
            let sum = |f: fn(&App) -> f32| apps.iter().map(f).sum::<f32>();
            let (cpu, gpu) = (sum(|a| a.power.cpu), sum(|a| a.power.gpu));
            card(&mut c[1], "POWER USE NOW", |ui| {
                let load = slow.battery.as_ref().and_then(|b| b.load).map(|w| w as f32);
                // The Mac's own meter moves slower than ours.
                let all = load.unwrap_or(0.0).max(cpu + gpu);
                let rest = all - cpu - gpu;
                ui.label(RichText::new(if load.is_some() { format!("{all:.1} W") } else { format!("{all:.1} W by apps") }).size(28.0).color(YELLOW));
                let mw = |w: f32| (w * 1000.0) as u64;
                stacked(ui, &[(mw(cpu), WARM), (mw(gpu), PURPLE), (mw(rest), Color32::from_rgb(92, 100, 122))], mw(all).max(1), 10.0);
                ui.horizontal_wrapped(|ui| {
                    swatch(ui, WARM, format!("processor {cpu:.1} W"));
                    swatch(ui, PURPLE, format!("graphics {gpu:.1} W"));
                    if load.is_some() {
                        swatch(ui, Color32::from_rgb(92, 100, 122), format!("screen and the rest {rest:.1} W"));
                    }
                });
                muted(ui, "Almost all power ends up as heat.");
            });
            c[1].add_space(10.0);
            card(&mut c[1], "HEAT BY APP", |ui| {
                muted(ui, format!("Now, and in total since diskclean opened {} ago. ≈ is an estimate.", dur(self.mon.opened.elapsed().as_secs())));
                ui.add_space(4.0);
                if list.is_empty() {
                    muted(ui, "Measuring…");
                }
                let most = list.first().map_or(1.0, |a| a.power.all());
                for a in list.iter().take(25) {
                    let w = a.power;
                    let r = ui.horizontal(|ui| {
                        ui.add(egui::Label::new(&a.name).truncate());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(monitor::watts(w).unwrap_or_default()).strong().color(warm(w.all())));
                            muted(ui, format!("{} · {:.0}%", view::energy(a.used), w.all() / (cpu + gpu).max(0.001) * 100.0));
                        });
                    });
                    r.response.on_hover_text(format!(
                        "Processor {:.2} W{}\nGraphics {:.2} W, by its GPU time\n{:.0}% of what all apps take",
                        w.cpu,
                        if w.guess > 0.0 { format!(" ({:.2} W of it estimated)", w.guess) } else { String::new() },
                        w.gpu,
                        w.all() / (cpu + gpu).max(0.001) * 100.0
                    ));
                    meter(ui, (w.all() / most) as f64, warm(w.all()), 4.0);
                }
            });
        });
    }

    // ------------------------------------------------------------ network

    fn network(&mut self, ui: &mut Ui) {
        self.header(ui, "Network", true);
        let s = &self.mon.snap;
        let hist = &self.mon.hist;
        card(ui, "", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("↓ {}", rate(s.net_in))).size(24.0).strong().color(GREEN));
                ui.add_space(20.0);
                ui.label(RichText::new(format!("↑ {}", rate(s.net_out))).size(24.0).strong().color(PURPLE));
                ui.add_space(20.0);
                muted(ui, format!("peak ↓ {}  ↑ {}", rate(hist.net_in.iter().max().copied().unwrap_or(0)), rate(hist.net_out.iter().max().copied().unwrap_or(0))));
            });
            graph(ui, "net2", &[(&hist.net_in, GREEN, 1.0), (&hist.net_out, PURPLE, 1.0)], 180.0, None, "B/s");
        });
        ui.add_space(10.0);
        let mut list = view::sorted(&s.apps, self.sort, &self.filter);
        list.retain(|a| a.net_in + a.net_out > 0);
        card(ui, "NETWORK BY APP (updates every 5 s)", |ui| {
            if list.is_empty() {
                muted(ui, "Measuring…");
                return;
            }
            TableBuilder::new(ui)
                .id_salt("nettab")
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::remainder().at_least(220.0).clip(true))
                .columns(Column::exact(110.0), 3)
                .header(24.0, |mut h| {
                    h.col(|ui| self.sort_header(ui, "App", Sort::Name));
                    h.col(|ui| self.sort_header(ui, "Download", Sort::NetIn));
                    h.col(|ui| self.sort_header(ui, "Upload", Sort::NetOut));
                    h.col(|ui| self.sort_header(ui, "CPU %", Sort::Cpu));
                })
                .body(|body| {
                    body.rows(24.0, list.len(), |mut r| {
                        let a = &list[r.index()];
                        r.col(|ui| {
                            ui.add(egui::Label::new(&a.name).truncate());
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(rate(a.net_in)).color(GREEN));
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(rate(a.net_out)).color(PURPLE));
                        });
                        r.col(|ui| {
                            ui.label(format!("{:.0}", a.cpu));
                        });
                    });
                });
        });
    }

    // ------------------------------------------------------------ docker

    fn docker(&mut self, ui: &mut Ui, slow: &Slow) {
        self.header(ui, "Docker", false);
        let Some(d) = slow.docker.as_ref() else {
            muted(ui, "Checking Docker…");
            return;
        };
        if !d.running {
            card(ui, "", |ui| muted(ui, "Docker is not running."));
            return;
        }
        self.guard_card(ui);
        let vm = self.mon.snap.apps.iter().find(|a| a.name == monitor::DOCKER_VM).cloned();
        ui.columns(2, |c| {
            card(&mut c[0], "VM ON THIS MAC NOW", |ui| {
                let cores = vm.as_ref().map_or(0.0, |v| v.cpu / 100.0);
                big(ui, format!("{cores:.1} cores"), heat(cores as f64 * 25.0));
                muted(ui, format!("{} memory · Docker's VM only; other VMs are in Apps", vm.as_ref().map_or("?".into(), |v| gb(v.mem))));
            });
            card(&mut c[1], "VM LIMITS", |ui| {
                big(ui, format!("{} CPUs · {}", d.vm_cpus.map_or("?".into(), |c| c.to_string()), d.vm_mem.map_or("?".into(), gb)), TEXT);
                muted(ui, "Change in Docker Desktop > Settings > Resources");
            });
        });
        ui.add_space(10.0);
        card(ui, &format!("RUNNING CONTAINERS ({})", d.containers.len()), |ui| {
            if d.containers.is_empty() {
                muted(ui, "None running.");
            }
            egui::Grid::new("ctr").striped(true).num_columns(5).spacing([24.0, 6.0]).show(ui, |ui| {
                if !d.containers.is_empty() {
                    for h in ["Container", "CPU", "Memory", "Net in / out", "Disk read / write"] {
                        ui.label(RichText::new(h).strong().color(MUTED));
                    }
                    ui.end_row();
                }
                for c in &d.containers {
                    ui.label(&c.name);
                    ui.label(RichText::new(format!("{:.1}%", c.cpu)).color(heat(c.cpu as f64 / 4.0)));
                    ui.label(&c.mem);
                    ui.label(&c.net);
                    ui.label(&c.block);
                    ui.end_row();
                }
            });
        });
        ui.add_space(10.0);
        let df = d.df.clone();
        card(ui, "DOCKER DISK USE", |ui| {
            egui::Grid::new("df").striped(true).num_columns(4).spacing([30.0, 6.0]).show(ui, |ui| {
                for h in ["Type", "Size", "Count", "Can free"] {
                    ui.label(RichText::new(h).strong().color(MUTED));
                }
                ui.end_row();
                for r in &df {
                    ui.label(&r.kind);
                    ui.label(size(r.size));
                    muted(ui, format!("{} total, {} in use", r.count, r.active));
                    ui.label(RichText::new(if r.reclaimable > 0 { size(r.reclaimable) } else { "·".into() }).color(YELLOW));
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            if ui.button("Free Docker build cache…").clicked() {
                self.confirm_clean = Some((
                    "Free Docker build cache?".into(),
                    vec!["clean".into(), "--yes".into(), "--only".into(), "docker-cache".into()],
                    "Runs `docker builder prune`. Images and containers stay; the next task image build is slower once.".into(),
                ));
            }
        });
        ui.add_space(10.0);
        self.docker_images(ui);
    }

    /// Docker guard findings with a button for each fix. Refreshed every
    /// minute, and right after a fix runs.
    fn guard_card(&mut self, ui: &mut Ui) {
        use crate::guard;
        let job_running = self.job.as_ref().is_some_and(|j| !j.done.load(Relaxed));
        let stale = self.guard.lock().unwrap().as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(60));
        if stale && !job_running && !self.guard_busy.swap(true, Relaxed) {
            let (g, b) = (Arc::clone(&self.guard), Arc::clone(&self.guard_busy));
            std::thread::spawn(move || {
                let s = guard::gather();
                *g.lock().unwrap() = Some((Instant::now(), s));
                b.store(false, Relaxed);
            });
        }
        let Some(state) = self.guard.lock().unwrap().as_ref().map(|(_, s)| s.clone()) else {
            return;
        };
        let found = guard::findings(&state);
        let mut pick = None;
        card(ui, "DOCKER GUARD", |ui| {
            if found.is_empty() {
                ui.label(RichText::new("Nothing to fix: Docker is not holding much more than it uses.").color(GREEN));
                if state.busy() {
                    muted(ui, "Docker is busy right now; the guard leaves running work alone.");
                }
            }
            for f in &found {
                ui.label(RichText::new(&f.text).color(TEXT));
                if let Some(a) = &f.action {
                    if ui.add_enabled(!job_running, egui::Button::new(a.label())).clicked() {
                        pick = Some(a.clone());
                    }
                }
                ui.add_space(6.0);
            }
            muted(ui, "Every fix asks first and refuses while Docker is busy, so running builds and tests are left alone.");
        });
        ui.add_space(10.0);
        if let Some(a) = pick {
            let mut args = a.args();
            args.push("--yes".into());
            self.confirm_clean = Some((format!("{}?", a.label()), args, a.explain()));
            *self.guard.lock().unwrap() = None;
        }
    }

    // ------------------------------------------------------------ disk

    fn disk(&mut self, ui: &mut Ui, slow: &Slow) {
        if self.explore.is_some() {
            self.explorer(ui);
            return;
        }
        if self.cleaner.is_some() {
            self.cleaner(ui);
            return;
        }
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Disk").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Browse home folder").clicked() {
                    self.explore = Some(explore::Explorer::open(sys::home()));
                }
            });
        });
        ui.add_space(6.0);
        let s = &self.mon.snap;
        let hist = &self.mon.hist;
        ui.columns(2, |c| {
            card(&mut c[0], "SPACE", |ui| {
                if let Some(d) = &slow.disk {
                    let pct = d.used as f64 * 100.0 / d.total.max(1) as f64;
                    let col = if d.avail < 30 << 30 { RED } else if d.avail < 60 << 30 { YELLOW } else { GREEN };
                    big(ui, format!("{} free", gb(d.avail)), col);
                    muted(ui, format!("of {} · {pct:.0}% full", gb(d.total)));
                    meter(ui, pct / 100.0, col, 12.0);
                }
            });
            card(&mut c[1], "ACTIVITY", |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("read {}", rate(s.read))).color(GREEN));
                    ui.label(RichText::new(format!("write {}", rate(s.write))).color(BLUE));
                });
                graph(ui, "disk2", &[(&hist.read, GREEN, 1.0), (&hist.write, BLUE, 1.0)], 70.0, None, "B/s");
            });
        });
        ui.add_space(10.0);

        let now = sys::now();
        let when = match (slow.spots_scanning, slow.spots_at) {
            (true, Some(t)) => format!("measured {}, measuring again (1 to 3 min)…", crate::fmt::ago(now - t)),
            (true, None) | (false, None) => "measuring, this takes 1 to 3 minutes…".to_string(),
            (false, Some(t)) => format!("measured {}", crate::fmt::ago(now - t)),
        };
        let spots = slow.spots.clone();
        let last_report = slow.last_report;
        let mut rescan = false;
        let mut browse: Option<std::path::PathBuf> = None;
        let mut clean_place: Option<cleaner::Cleaner> = None;
        card(ui, &format!("WATCHED PLACES · {when}"), |ui| {
            if let Some(t) = last_report {
                muted(ui, format!("Change is since the last `diskclean` report ({}).", crate::fmt::ago(now - t)));
            }
            egui::Grid::new("spots").striped(true).num_columns(5).spacing([28.0, 6.0]).show(ui, |ui| {
                for h in ["Place", "Size", "Change", "Last write", ""] {
                    ui.label(RichText::new(h).strong().color(MUTED));
                }
                ui.end_row();
                for sp in &spots {
                    ui.label(&sp.label).on_hover_text(&sp.path);
                    ui.label(RichText::new(size(sp.bytes)).strong());
                    match sp.before {
                        Some(b) if sp.bytes > b + (100 << 20) => ui.label(RichText::new(format!("+{}", size(sp.bytes - b))).color(RED)),
                        Some(b) if b > sp.bytes + (100 << 20) => ui.label(RichText::new(format!("-{}", size(b - sp.bytes))).color(GREEN)),
                        Some(_) => ui.label(RichText::new("·").color(MUTED)),
                        None => ui.label(""),
                    };
                    muted(ui, if sp.newest > 0 { crate::fmt::age(now - sp.newest) } else { String::new() });
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(RichText::new("Clean…").color(Color32::BLACK)).fill(ACCENT).small()).on_hover_text("Pick what to clean in this place").clicked() {
                            clean_place = Some(cleaner::Cleaner::open(&sp.label, sys::expand(&sp.path)));
                        }
                        if ui.small_button("Browse").on_hover_text("See what is inside, biggest first").clicked() {
                            browse = Some(sys::expand(&sp.path));
                        }
                        if ui.small_button("Finder").clicked() {
                            let _ = std::process::Command::new("open").arg("-R").arg(sys::expand(&sp.path)).spawn();
                        }
                    });
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            if ui.add_enabled(!slow.spots_scanning, egui::Button::new("Measure again")).clicked() {
                rescan = true;
            }
        });
        if rescan {
            self.mon.wants.rescan.store(true, Relaxed);
        }
        if let Some(p) = browse {
            self.explore = Some(explore::Explorer::open(p));
        }
        if clean_place.is_some() {
            self.cleaner = clean_place;
        }
        ui.add_space(10.0);
        let (mut preview, mut clean) = (false, false);
        card(ui, "CLEAN UP", |ui| {
            muted(ui, "Safe items: Docker build cache, dangling images, old temp folders, npm/pip/uv/Gradle/Homebrew caches. Nothing else is touched.");
            ui.horizontal(|ui| {
                preview = ui.button("Preview what would be cleaned").clicked();
                clean = ui.add(egui::Button::new(RichText::new("Clean safe items…").color(Color32::BLACK)).fill(ACCENT)).clicked();
            });
        });
        ui.add_space(10.0);
        card(ui, "BUSIEST DISK USERS NOW", |ui| {
            let mut w: Vec<&App> = s.apps.iter().filter(|a| a.read + a.write > 0).collect();
            w.sort_by(|a, b| (b.read + b.write).cmp(&(a.read + a.write)));
            if w.is_empty() {
                muted(ui, "Quiet.");
            }
            egui::Grid::new("io").num_columns(3).spacing([30.0, 6.0]).show(ui, |ui| {
                for a in w.iter().take(8) {
                    ui.label(&a.name);
                    ui.label(RichText::new(format!("read {}", rate(a.read))).color(GREEN));
                    ui.label(RichText::new(format!("write {}", rate(a.write))).color(BLUE));
                    ui.end_row();
                }
            });
        });
        if preview {
            self.start_job("Clean preview", &["clean", "--dry-run"]);
        }
        if clean {
            self.confirm_clean = Some((
                "Clean safe items?".into(),
                vec!["clean".into(), "--yes".into()],
                "Deletes caches and temp files that rebuild themselves: Docker build cache, dangling images, temp folders older than a day, and npm, pip, uv, Gradle, Homebrew and Go caches.".into(),
            ));
        }
    }

    // ------------------------------------------------------------ actions

    /// Runs `diskclean` with `args` in the background and shows its output.
    fn start_job(&mut self, title: &str, args: &[&str]) {
        let exe = std::env::current_exe().unwrap_or_else(|_| "diskclean".into());
        let mut a: Vec<&str> = args.to_vec();
        a.push("--no-color");
        self.start_cmd(title, &exe.display().to_string(), &a);
    }

    fn start_cmd(&mut self, title: &str, program: &str, args: &[&str]) {
        let out = Arc::new(Mutex::new(String::new()));
        let done = Arc::new(AtomicBool::new(false));
        let (o, d) = (Arc::clone(&out), Arc::clone(&done));
        let program = program.to_string();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        std::thread::spawn(move || {
            let r = std::process::Command::new(&program).args(&args).stdin(std::process::Stdio::null()).output();
            let text = match r {
                Ok(o) => {
                    let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                    if t.trim().is_empty() && o.status.success() { "Done.".to_string() } else { t }
                }
                Err(e) => format!("could not run {program}: {e}"),
            };
            // Drop progress lines that use carriage returns.
            *o.lock().unwrap() = text.split('\n').map(|l| l.rsplit('\r').next().unwrap_or("")).collect::<Vec<_>>().join("\n");
            d.store(true, Relaxed);
        });
        self.job = Some(Job { title: title.to_string(), out, done });
    }

    fn modals(&mut self, ctx: &egui::Context) {
        self.shortcuts_modal(ctx);
        self.explorer_modal(ctx);
        self.cleaner_modal(ctx);
        self.images_modal(ctx);
        self.hot.talk_modal(ctx);
        self.hot.stop_modal(ctx);
        if self.reload_images && self.job.as_ref().is_none_or(|j| j.done.load(Relaxed)) {
            self.reload_images = false;
            self.images.refresh(ctx);
        }
        if let Some((name, pids)) = self.confirm.clone() {
            let r = egui::Modal::new(egui::Id::unique("diskclean-quit")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(format!("Quit {name}?"));
                ui.label(format!("Sends a normal quit signal to {} process(es). Unsaved work in that app may be lost.", pids.len()));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("Quit it").color(Color32::WHITE)).fill(RED)).clicked() {
                        let n = self.mon.terminate(&pids);
                        self.confirm = None;
                        self.job = Some(Job {
                            title: "Quit".into(),
                            out: Arc::new(Mutex::new(format!("Asked {n} of {} process(es) of {name} to quit.", pids.len()))),
                            done: Arc::new(AtomicBool::new(true)),
                        });
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm = None;
                    }
                });
            });
            if r.should_close() {
                self.confirm = None;
            }
        }
        if let Some((title, args, text)) = self.confirm_clean.clone() {
            let r = egui::Modal::new(egui::Id::unique("diskclean-clean")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(&title);
                ui.label(&text);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let go = if args.first().is_some_and(|a| a == "docker-guard") { "Do it" } else { "Clean" };
                    if ui.add(egui::Button::new(RichText::new(go).color(Color32::BLACK)).fill(ACCENT)).clicked() {
                        self.confirm_clean = None;
                        let a: Vec<&str> = args.iter().map(String::as_str).collect();
                        self.start_job(title.trim_end_matches('?'), &a);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_clean = None;
                    }
                });
            });
            if r.should_close() {
                self.confirm_clean = None;
            }
        }
        let mut close = false;
        if let Some(job) = &self.job {
            let done = job.done.load(Relaxed);
            let text = job.out.lock().unwrap().clone();
            egui::Window::new(&job.title)
                .collapsible(false)
                .resizable(true)
                .default_width(640.0)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    if !done {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Working…");
                        });
                    }
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).monospace()).wrap());
                    });
                    if done && ui.button("Close").clicked() {
                        close = true;
                    }
                });
            if !done {
                ctx.request_repaint_after(Duration::from_millis(300));
            }
        }
        if close {
            self.job = None;
        }
    }
}

fn battery_state(b: &monitor::Battery) -> (String, Color32) {
    if b.charging {
        (format!("charging +{:.0} W", b.watts.max(0.0)), GREEN)
    } else if b.on_ac && b.watts < -0.5 {
        (format!("plugged in, draining {:.0} W", -b.watts), RED)
    } else if b.on_ac {
        ("plugged in".into(), TEXT)
    } else {
        (format!("on battery, {:.1} W", -b.watts), YELLOW)
    }
}
