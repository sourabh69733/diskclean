//! The window that explains one busy program: what inside it takes the power,
//! measured at once, then the AI's root cause, follow-ups, and a stop button.

use super::ask::{session_of, stream, Turn};
use super::*;
use crate::parts::{self, Piece, Target};

pub struct Talk {
    name: String,
    target: Target,
    turns: Vec<Turn>,
    question: String,
    /// The program still ran at the last look.
    runs: (Instant, bool),
    /// An answer is on its way: when it is there, the next question can be typed.
    waits: bool,
}

/// What the first run printed about the inside of the program.
fn pieces(out: &str) -> Option<Vec<Piece>> {
    serde_json::from_str(out.lines().find_map(|l| l.strip_prefix("\u{1e}parts "))?).ok()
}

/// " · 200 MB". macOS does not tell it for its own processes.
fn mem(b: u64) -> String {
    if b > 0 { format!(" · {}", size(b)) } else { String::new() }
}

/// "Root cause: it loops" as its title and the rest.
fn titled(l: &str) -> Option<(&str, &str)> {
    let (t, rest) = l.split_once(':')?;
    let known = ["Root cause", "Why it runs", "Still needed", "Is it normal", "Do now"];
    known.contains(&t.trim()).then(|| (t.trim(), rest.trim()))
}

impl Talk {
    pub fn about(name: String, target: Target) -> Talk {
        let turns = vec![Talk::first(&target, "")];
        Talk { name, target, turns, question: String::new(), runs: (Instant::now(), true), waits: true }
    }

    fn first(t: &Target, q: &str) -> Turn {
        let mut args = vec!["ask".to_string()];
        if !q.is_empty() {
            args.push(q.to_string());
        }
        Turn { q: q.to_string(), job: stream("Ask", args, &[("DISKCLEAN_TARGET", serde_json::to_string(t).unwrap_or_default())]) }
    }

    fn follow(&mut self) {
        let q = std::mem::take(&mut self.question).trim().to_string();
        let turn = match self.turns.iter().rev().find_map(session_of) {
            Some((_, id)) if self.target.reason.is_some() => Turn { job: stream("Ask", vec!["ask".into(), "--copy".into(), id, q.clone()], &[]), q },
            Some((with, id)) => Turn { job: stream("Ask", vec!["ask".into(), "--with".into(), with, "--resume".into(), id, q.clone()], &[]), q },
            // The first one failed: ask all of it again.
            None => Talk::first(&self.target, &q),
        };
        self.turns.push(turn);
        self.waits = true;
    }

    fn facts(&self, ui: &mut Ui, found: Option<&[Piece]>, done: bool) {
        let t = &self.target;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{:.1} W", t.watts)).size(20.0).strong().color(warm(t.watts)));
            muted(ui, format!("{:.1} cores{}{}", t.cores, mem(t.mem), if self.runs.1 { format!(" · running for {}", crate::past::span(t.age())) } else { " · it has ended".into() }));
        });
        if let Some(r) = t.reason.as_ref().filter(|r| r.told()) {
            ui.label(RichText::new(format!("{}“{}”", if r.unsure { "maybe " } else { "" }, r.what)).color(ACCENT));
        }
        for l in [&t.trouble, &t.starts] {
            if !l.is_empty() {
                ui.label(RichText::new(if l == &t.starts { format!("{l} in the last 10 minutes") } else { l.clone() }).color(YELLOW));
                break;
            }
        }
        ui.add_space(8.0);
        match found {
            Some([]) if self.runs.1 => {}
            Some([]) => muted(ui, "It ended before it could be measured."),
            Some(v) => {
                ui.label(RichText::new("WHAT TAKES THE POWER INSIDE").size(12.0).color(MUTED).strong());
                if let Some(m) = parts::most(v).filter(|m| !m.ends_with("100% of it")) {
                    ui.label(RichText::new(m).strong());
                }
                let most = v.first().map_or(1.0, |p| p.watts).max(0.01);
                for p in v.iter().take(6).filter(|p| p.watts >= 0.01 || p.mem >= 50 << 20) {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("{}{:.2} W", if p.guess { "≈" } else { "" }, p.watts));
                            muted(ui, format!("{:.2} cores{}", p.cores, mem(p.mem)));
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.add(egui::Label::new(parts::many(p)).truncate());
                            });
                        });
                    });
                    meter(ui, p.watts / most, warm(p.watts as f32), 4.0);
                    ui.add_space(3.0);
                }
                if let Some(l) = parts::missing(t, v) {
                    muted(ui, l);
                }
            }
            None if !done => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    muted(ui, "Measuring what inside it takes the power…");
                });
            }
            None => {}
        }
    }
}

fn answer(ui: &mut Ui, text: &str) {
    for l in text.lines() {
        let l = l.replace("**", "");
        let l = l.trim();
        if l.is_empty() || l.starts_with('\u{1e}') || l.starts_with("· ") || l.starts_with("Asking ") || l.starts_with("Following up ") {
            continue;
        }
        match titled(l) {
            Some((t, rest)) => {
                ui.add_space(6.0);
                ui.label(RichText::new(t).strong().color(if t == "Do now" { GREEN } else { ACCENT }));
                ui.add(egui::Label::new(RichText::new(rest).size(15.0).color(TEXT)).wrap().selectable(true));
            }
            None => {
                ui.add(egui::Label::new(RichText::new(l).size(15.0).color(TEXT)).wrap().selectable(true));
            }
        }
    }
}

impl super::hot::Hot {
    pub(super) fn talk_modal(&mut self, ctx: &egui::Context) {
        let Some(t) = &mut self.talk else { return };
        if t.runs.0.elapsed() > Duration::from_secs(1) {
            t.runs = (Instant::now(), t.target.running());
        }
        let busy = t.turns.last().is_some_and(|x| !x.job.done.load(Relaxed));
        let (mut close, mut stop, mut send) = (false, false, false);
        let height = ctx.content_rect().height();
        let r = egui::Modal::new(egui::Id::unique("diskclean-talk")).show(ctx, |ui| {
            ui.set_width(680.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button("Close").clicked();
                    if !t.target.stop.is_empty() && t.runs.1 {
                        stop = ui.add(egui::Button::new(RichText::new("Stop it…").color(Color32::WHITE)).fill(Color32::from_rgb(150, 50, 55))).clicked();
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&t.name).size(18.0).strong()).truncate()).on_hover_text(&t.name);
                    });
                });
            });
            ui.separator();
            // Always the same height: otherwise the buttons move while the answer comes.
            egui::ScrollArea::vertical().max_height((height - 220.0).clamp(200.0, 470.0)).auto_shrink([false, false]).stick_to_bottom(t.turns.len() > 1).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (i, turn) in t.turns.iter().enumerate() {
                    let text = turn.job.out.lock().unwrap().clone();
                    let done = turn.job.done.load(Relaxed);
                    if i == 0 {
                        t.facts(ui, pieces(&text).as_deref(), done);
                    }
                    if !turn.q.is_empty() {
                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(RichText::new(&turn.q).strong().color(ACCENT));
                    }
                    answer(ui, &text);
                    if !done && (i > 0 || pieces(&text).is_some()) {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spinner();
                            muted(ui, if t.target.reason.is_some() { "Asking the Claude session that started it. Usually 5 to 15 seconds." } else { "Asking the AI for the root cause. Usually 10 to 30 seconds." });
                        });
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let r = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut t.question).hint_text("Ask more, e.g. What breaks if I stop it?").desired_width(ui.available_width() - 70.0));
                if !busy && std::mem::take(&mut t.waits) {
                    r.request_focus();
                }
                send = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                send |= ui.add_enabled(!busy, egui::Button::new(RichText::new(" Ask ").color(Color32::BLACK)).fill(ACCENT)).clicked();
            });
            muted(ui, if t.target.reason.is_some() { "A copy of the session answers. The session itself goes on undisturbed." } else { "The AI answers from diskclean's numbers." });
        });
        if send && !busy && !t.question.trim().is_empty() {
            t.follow();
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if stop {
            self.confirm = Some((t.name.clone(), t.target.stop.clone()));
        } else if close || r.should_close() && self.confirm.is_none() {
            self.talk = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_command_prints() {
        let out = "Asking…\n\u{1e}parts [{\"name\":\"yes\",\"count\":2,\"watts\":1.5,\"guess\":false,\"cores\":1.0,\"mem\":5}]\nRoot cause: it loops\n";
        assert_eq!(pieces(out).unwrap()[0].count, 2);
        assert_eq!(pieces("Root cause: x"), None);
        assert_eq!(titled("Root cause: a: b"), Some(("Root cause", "a: b")));
        assert_eq!((titled("Note: x"), titled("none")), (None, None));
    }
    /// The place of this text on the screen.
    fn find(out: &egui::FullOutput, text: &str) -> Option<egui::Pos2> {
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
            _ => None,
        })
    }

    #[test]
    fn stop_in_the_window_asks_and_then_stops() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let id = crate::cause::Id { pid: child.id(), start: crate::procs::one(child.id()).unwrap().start };
        let job = Job { title: String::new(), out: Arc::new(Mutex::new("\u{1e}parts []\nRoot cause: it sleeps\nDo now: stop it\n".into())), done: Arc::new(AtomicBool::new(true)) };
        let target = Target { ids: vec![id], stop: vec![id], ..Target::default() };
        let mut hot = super::super::hot::Hot::default();
        hot.talk = Some(Talk { name: "sleep".into(), target, turns: vec![Turn { q: String::new(), job }], question: String::new(), runs: (Instant::now(), true), waits: false });
        let ctx = egui::Context::default();
        let frame = |hot: &mut super::super::hot::Hot, events: Vec<egui::Event>| {
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0))), events, ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                hot.talk_modal(ui.ctx());
                hot.stop_modal(ui.ctx());
            });
            out.textures_delta.clear();
            out
        };
        let click = |hot: &mut super::super::hot::Hot, text: &str| {
            for _ in 0..3 {
                frame(hot, vec![]);
            }
            let pos = find(&frame(hot, vec![]), text).unwrap_or_else(|| panic!("no {text} on the screen"));
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            frame(hot, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(hot, vec![button(false)]);
            find(&frame(hot, vec![]), "it sleeps").is_some()
        };
        assert!(click(&mut hot, "Stop it…"), "the answer stays behind the question");
        assert!(hot.confirm.is_some() && child.try_wait().unwrap().is_none(), "it asks first");
        click(&mut hot, "Stop it");
        assert!(hot.confirm.is_none() && hot.talk.is_some());
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(15));
        click(&mut hot, "Close");
        assert!(hot.talk.is_none());
    }
}
