//! The "Why hot?" page: who makes the heat, down to the script or AI session
//! that started it, what was left behind, and a button to stop it.

use super::*;
use crate::cause::{self, Finding, Id, Report, Sort};
use crate::parts::Target;
use crate::why::{self, Group, Part};
use crate::reason::{Book, Reason};
use std::collections::{HashMap, HashSet};

const RANGES: [(i64, &str); 4] = [(0, "Now"), (1, "Last hour"), (24, "24 hours"), (168, "7 days")];
/// Between two looks at the tracer.
const EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Data {
    now: Option<Report>,
    /// False: only a short look of our own, nobody watches all the time.
    watched: bool,
    past: Option<(i64, f64, Vec<Group>)>,
    /// Why Claude started a job, by its first process.
    reasons: HashMap<Id, Reason>,
    book: Book,
}

pub struct Hot {
    hours: i64,
    data: Arc<Mutex<Data>>,
    busy: Arc<AtomicBool>,
    asked: Option<(Instant, i64)>,
    /// What to stop after a yes: its name, and the processes.
    pub(super) confirm: Option<(String, Vec<Id>)>,
    /// The window that explains one program.
    pub(super) talk: Option<super::talk::Talk>,
    /// What came of the last stop.
    done: Option<(Instant, String)>,
    /// Groups that show all their parts.
    open: HashSet<String>,
}

impl Default for Hot {
    fn default() -> Hot {
        // Test hook: DISKCLEAN_HOURS=24 opens that range.
        let hours = std::env::var("DISKCLEAN_HOURS").ok().and_then(|h| h.parse().ok()).unwrap_or(0);
        Hot { hours, data: Default::default(), busy: Default::default(), asked: None, confirm: None, talk: None, done: None, open: HashSet::new() }
    }
}

impl Hot {
    pub fn open_modal(&self) -> bool {
        self.confirm.is_some() || self.talk.is_some()
    }

    pub fn reload(&mut self) {
        self.asked = None;
    }

    /// Asks in the background: without a tracer an answer takes seconds.
    fn refresh(&mut self, ctx: &egui::Context) {
        let due = self.asked.is_none_or(|(t, h)| h != self.hours || t.elapsed() >= if h == 0 { EVERY } else { EVERY * 6 });
        if !due || self.busy.swap(true, Relaxed) {
            return;
        }
        self.asked = Some((Instant::now(), self.hours));
        let (data, busy, ctx, hours) = (Arc::clone(&self.data), Arc::clone(&self.busy), ctx.clone(), self.hours);
        sys::thread("why", move || {
            let r = why::now(Duration::from_secs(3));
            let past = (hours > 0).then(|| {
                let now = sys::now();
                let (secs, list) = crate::trace::history(now - hours * 3600, now + 1, r.as_ref().filter(|r| r.1).map(|r| &r.0));
                (hours, secs, why::groups_past(&list))
            });
            // Reading logs may take a moment: not while the page waits for the lock.
            let mut book = std::mem::take(&mut data.lock().unwrap().book);
            let reasons = r.as_ref().map(|r| book.all(&r.0)).unwrap_or_default();
            {
                let mut d = data.lock().unwrap();
                (d.book, d.reasons) = (book, reasons);
                (d.watched, d.now) = r.map_or((false, None), |(r, w)| (w, Some(r)));
                if past.is_some() {
                    d.past = past;
                }
            }
            busy.store(false, Relaxed);
            ctx.request_repaint();
        });
    }
}

fn hue(f: &Finding) -> Color32 {
    if f.sort == Sort::Left { RED } else { YELLOW }
}

impl Gui {
    pub(super) fn hot(&mut self, ui: &mut Ui, slow: &Slow) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("Why is it hot?").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (h, l) in RANGES.iter().rev() {
                    if ui.selectable_label(self.hot.hours == *h, *l).clicked() {
                        self.hot.hours = *h;
                    }
                }
            });
        });
        ui.add_space(6.0);
        if !self.paused {
            self.hot.refresh(ui.ctx());
        }
        if self.hot.done.as_ref().is_some_and(|d| d.0.elapsed() > Duration::from_secs(12)) {
            self.hot.done = None;
        }
        if let Some((_, text)) = &self.hot.done {
            ui.label(RichText::new(text).color(GREEN));
            ui.add_space(4.0);
        }
        let data = Arc::clone(&self.hot.data);
        let data = data.lock().unwrap();
        let Some(r) = &data.now else {
            card(ui, "", |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    muted(ui, "Looking at who started what…");
                });
            });
            return;
        };
        if !data.watched {
            card(ui, "ONLY A SHORT LOOK", |ui| {
                ui.label("The menu bar item watches all the time who starts what. It does not run now, so there is no history here, and nothing is known about parents that have quit.");
                if ui.button("Start the menu bar item").clicked() {
                    crate::bar::ensure_running();
                }
            });
            ui.add_space(10.0);
        }
        let mut stop: Option<(String, Vec<Id>)> = None;
        let mut ask: Option<(String, Target)> = None;
        if self.hot.hours == 0 {
            let groups = why::groups_now(&r.now);
            let all: f32 = r.now.iter().map(|n| n.watts).sum();
            card(ui, "", |ui| {
                let top = groups.first().filter(|_| all >= 0.7);
                ui.label(RichText::new(match top {
                    Some(g) => why::sentence(g, all as f64),
                    None => "Nothing much: programs are calm.".into(),
                }).size(20.0).strong());
                let load = slow.battery.as_ref().and_then(|b| b.load).map(|w| w as f32).filter(|w| *w > all);
                muted(ui, match load {
                    Some(w) => format!("Programs take {all:.1} W of {w:.1} W. The rest is the screen, radios and memory, which belong to no program."),
                    None => format!("Programs take {all:.1} W. The screen, radios and memory come on top; they belong to no program."),
                });
            });
            ui.add_space(10.0);
            card(ui, "TROUBLE", |ui| {
                if r.findings.is_empty() {
                    ui.label(RichText::new("Nothing left behind, stuck or started over and over.").color(GREEN));
                }
                for f in &r.findings {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("●").color(hue(f)));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !f.stop.is_empty() && ui.add(egui::Button::new(RichText::new("Stop…").color(Color32::WHITE)).fill(Color32::from_rgb(150, 50, 55))).clicked() {
                                stop = Some((f.text.clone(), f.stop.clone()));
                            }
                            let why = f.stop.first().and_then(|i| data.reasons.get(i));
                            // The program it is about, or only what was left behind.
                            let n = f.stop.first().and_then(|i| r.now.iter().find(|n| n.ids.contains(i) || n.stop.contains(i)));
                            if (n.is_some() || !f.stop.is_empty()) && ask_button(ui, why.is_some()) {
                                let t = n.map(Target::new).filter(|_| f.sort != Sort::Left).unwrap_or_else(|| Target { cause: cause::Cause { job: f.text.clone(), ..Default::default() }, ids: f.stop.clone(), stop: f.stop.clone(), cores: f.cores, mem: f.mem, ..Target::default() });
                                ask = Some((f.text.clone(), Target { trouble: format!("{}. {}", f.text, f.detail), reason: why.cloned(), ..t }));
                            }
                            ui.label(RichText::new(why::cost(f)).color(hue(f)).strong());
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(&f.text).strong()).truncate()).on_hover_text(&f.text);
                                    ui.add(egui::Label::new(RichText::new(&f.detail).color(MUTED)).truncate()).on_hover_text(&f.detail);
                                    if let Some(w) = why {
                                        reason(ui, w);
                                    }
                                });
                            });
                        });
                    });
                    ui.add_space(4.0);
                }
            });
            ui.add_space(10.0);
            card(ui, "WHO MAKES THE HEAT", |ui| {
                muted(ui, "Each program counts for the one that started it, also when that one has quit. ≈ is an estimate.");
                ui.add_space(6.0);
                self.hot.list(ui, &groups, |x| format!("{x:.2} W"), 0.03, &data.reasons, &mut stop, &mut ask);
            });
        } else {
            match data.past.as_ref().filter(|p| p.0 == self.hot.hours) {
                None => {
                    ui.spinner();
                }
                Some((_, secs, _)) if *secs < 1.0 => card(ui, "", |ui| muted(ui, "Nothing recorded in this time yet.")),
                Some((_, secs, groups)) => {
                    let all: f64 = groups.iter().map(|g| g.amount).sum();
                    card(ui, "", |ui| {
                        if let Some(g) = groups.first() {
                            ui.label(RichText::new(why::sentence(g, all)).size(20.0).strong());
                        }
                        muted(ui, format!("{} by programs, {:.1} W on average. Watched for {} of this time.", view::energy(all), all / secs, crate::past::span(*secs as i64)));
                    });
                    ui.add_space(10.0);
                    card(ui, "WHO MADE THE HEAT", |ui| {
                        self.hot.list(ui, groups, view::energy, all * 0.005, &HashMap::new(), &mut stop, &mut ask);
                    });
                }
            }
        }
        if stop.is_some() {
            self.hot.confirm = stop;
        }
        drop(data);
        if let Some((name, mut t)) = ask {
            // A new one: the page has not looked for its reason yet.
            if t.reason.is_none() && t.cause.owner == "Claude session" {
                t.reason = Book::default().of(&t.stop, &t.cause.job);
            }
            self.hot.talk = Some(super::talk::Talk::about(name, t));
        }
    }

    pub(super) fn hot_modal(&mut self, ctx: &egui::Context) {
        let Some((what, ids)) = self.hot.confirm.clone() else { return };
        let r = egui::Modal::new(egui::Id::unique("diskclean-stop")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Stop this?");
            ui.label(RichText::new(&what).strong());
            ui.label(format!("Sends a normal quit signal to {} process{}. Unsaved work in them is lost.", ids.len(), if ids.len() == 1 { "" } else { "es" }));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Stop it").color(Color32::WHITE)).fill(RED)).clicked() {
                    let n = why::stop(&ids);
                    self.hot.done = Some((Instant::now(), if n == 0 { "It had already quit.".into() } else { format!("Asked {n} process{} to quit.", if n == 1 { "" } else { "es" }) }));
                    self.hot.confirm = None;
                }
                if ui.button("Cancel").clicked() {
                    self.hot.confirm = None;
                }
            });
        });
        if r.should_close() {
            self.hot.confirm = None;
        }
    }
}

fn ask_button(ui: &mut Ui, own: bool) -> bool {
    let (text, more) = if own {
        ("Ask Claude", "Measures what inside it takes the power, then asks a copy of the session that started it for the root cause. The session itself is not disturbed. Uses your Claude plan, more for a long session.")
    } else {
        ("Ask AI", "Measures what inside it takes the power, then asks your AI for the root cause. Uses your own Claude or Codex plan.")
    };
    ui.small_button(text).on_hover_text(more).clicked()
}

/// "Run the sound checks again · asked 14:02", yellow if nobody may need it.
fn reason(ui: &mut Ui, w: &Reason) {
    let state = w.state(sys::now());
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(s) = &state {
                ui.label(RichText::new(s).size(12.0).color(YELLOW));
            }
            muted(ui, format!("asked {}", crate::past::clock(w.at)));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let more = if w.said.is_empty() { w.what.clone() } else { format!("{}\n\nClaude said before: {}", w.what, w.said.chars().take(600).collect::<String>()) };
                ui.add(egui::Label::new(if w.told() { RichText::new(format!("{}“{}”", if w.unsure { "maybe " } else { "" }, w.what)).size(12.5).color(ACCENT) } else { RichText::new(&w.what).size(12.5).color(MUTED) }).truncate()).on_hover_text(more);
            });
        });
    });
}

impl Hot {
    fn list(&mut self, ui: &mut Ui, groups: &[Group], unit: impl Fn(f64) -> String, least: f64, reasons: &HashMap<Id, Reason>, stop: &mut Option<(String, Vec<Id>)>, ask: &mut Option<(String, Target)>) {
        let most = groups.first().map_or(1.0, |g| g.amount).max(1e-6);
        // Watts mean something by themselves; the past only compares.
        let color = |x: f64| warm(if self.hours == 0 { x as f32 } else { (x / most) as f32 * 2.0 });
        for g in groups.iter().filter(|g| g.amount >= least).take(20) {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{}{}", why::guessed(g.guess, g.amount), unit(g.amount))).strong().color(color(g.amount)));
                    if let Some(t) = g.target.as_ref().filter(|t| !t.ids.is_empty()) {
                        if ask_button(ui, false) {
                            *ask = Some((g.name.clone(), t.clone()));
                        }
                    }
                    muted(ui, &g.note);
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&g.name).strong().size(15.0)).truncate());
                    });
                });
            });
            meter(ui, g.amount / most, color(g.amount), 5.0);
            let all = self.open.contains(&g.name);
            let seen: Vec<&Part> = g.parts.iter().filter(|p| all || p.amount >= least || p.many).collect();
            let shown = if all { seen.len() } else { seen.len().min(4) };
            for p in &seen[..shown] {
                let why = p.stop.first().and_then(|i| reasons.get(i));
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    ui.label(RichText::new("↳").color(MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !p.stop.is_empty() && ui.small_button("Stop…").clicked() {
                            *stop = Some((format!("{} · {}", p.name, g.name), p.stop.clone()));
                        }
                        if let Some(t) = p.target.as_ref().filter(|t| !t.ids.is_empty() && p.amount >= least) {
                            if ask_button(ui, why.is_some() || t.cause.owner == "Claude session") {
                                *ask = Some((format!("{} · {}", p.name, g.name), Target { reason: why.cloned(), ..t.clone() }));
                            }
                        }
                        ui.label(format!("{}{}", why::guessed(p.guess, p.amount), unit(p.amount)));
                        ui.label(RichText::new(&p.note).color(if p.many { YELLOW } else { MUTED }));
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.label(&p.name);
                            if let Some(t) = cause::about(&p.name) {
                                ui.add(egui::Label::new(RichText::new(t).color(MUTED).size(12.0)).truncate()).on_hover_text(t);
                            }
                        });
                    });
                });
                if let Some(w) = why {
                    ui.horizontal(|ui| {
                        ui.add_space(34.0);
                        reason(ui, w);
                    });
                }
            }
            if g.parts.len() > shown || all && g.parts.len() > 4 {
                ui.horizontal(|ui| {
                    ui.add_space(14.0);
                    let t = if all { "show less".to_string() } else { format!("{} more, small", g.parts.len() - shown) };
                    if ui.add(egui::Button::new(RichText::new(t).color(MUTED).size(12.0)).frame(false)).clicked() && !self.open.remove(&g.name) {
                        self.open.insert(g.name.clone());
                    }
                });
            }
            ui.add_space(8.0);
        }
    }
}
