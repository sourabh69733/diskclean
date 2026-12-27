//! Ask view: a question to Claude or Codex with diskclean attached, and
//! buttons to add diskclean to the AI tools on this Mac.

use super::*;
use crate::ai;

const EXAMPLES: &[&str] = &[
    "Why is my laptop hot?",
    "What drained my battery and filled my memory?",
    "When will my disk be full?",
    "What can I clean safely? Free space if it helps.",
    "Is anything unusual right now?",
];

#[derive(Default)]
pub(super) struct Ask {
    pub question: String,
    /// "auto", "claude" or "codex".
    pub with: String,
    /// This conversation: each question and its run. Follow-ups continue the
    /// AI's session; "New conversation" starts over.
    turns: Vec<Turn>,
    /// Scroll to the newest question once.
    scroll: bool,
    /// (client name, setup flag, installed, added), read when the view opens.
    pub clients: Option<Vec<(&'static str, &'static str, bool, bool)>>,
    /// Read the client list again once the add/remove job ends.
    reload: bool,
}

struct Turn {
    q: String,
    job: Job,
    /// A copy of the session that started this program was asked: its name,
    /// and what to stop.
    about: Option<(String, Vec<crate::cause::Id>)>,
}

impl Ask {
    /// Asks the Claude session that started a program about it.
    pub fn program(&mut self, name: &str, pid: u32, stop: Vec<crate::cause::Id>) {
        self.turns.clear();
        let args = vec!["ask".into(), "--program".into(), pid.to_string()];
        self.turns.push(Turn { q: format!("{name}: why does it run, and is it still needed?"), job: stream("Ask", args), about: Some((name.to_string(), stop)) });
        self.scroll = true;
    }

    pub fn busy(&self) -> bool {
        self.turns.last().is_some_and(|t| !t.job.done.load(Relaxed))
    }
}

/// (backend, session id) that `diskclean ask` printed for a finished turn.
fn session_of(t: &Turn) -> Option<(String, String)> {
    let out = t.job.out.lock().unwrap();
    let l = out.lines().find_map(|l| l.strip_prefix("\u{1e}session "))?;
    let (b, id) = l.split_once(' ')?;
    Some((b.to_string(), id.trim().to_string()))
}

/// Runs `diskclean ARGS` and streams its output into a job, line by line.
fn stream(title: &str, args: Vec<String>) -> Job {
    let out = Arc::new(Mutex::new(String::new()));
    let done = Arc::new(AtomicBool::new(false));
    let (o, d) = (Arc::clone(&out), Arc::clone(&done));
    std::thread::spawn(move || {
        use std::io::BufRead;
        let exe = std::env::current_exe().unwrap_or_else(|_| "diskclean".into());
        let child = std::process::Command::new(exe)
            .args(&args)
            .arg("--no-color")
            .env("DISKCLEAN_ASK_IDS", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn();
        match child {
            Ok(mut c) => {
                if let Some(so) = c.stdout.take() {
                    for l in std::io::BufReader::new(so).lines().map_while(Result::ok) {
                        let mut t = o.lock().unwrap();
                        t.push_str(&l);
                        t.push('\n');
                    }
                }
                let mut err = String::new();
                if let Some(mut se) = c.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut se, &mut err);
                }
                let _ = c.wait();
                if !err.trim().is_empty() {
                    o.lock().unwrap().push_str(&format!("\n{}", err.trim()));
                }
            }
            Err(e) => *o.lock().unwrap() = format!("could not start diskclean: {e}"),
        }
        d.store(true, Relaxed);
    });
    Job { title: title.to_string(), out, done }
}

impl Gui {
    pub(super) fn ask_view(&mut self, ui: &mut Ui) {
        self.header(ui, "Ask AI", false);
        if self.ask.with.is_empty() {
            self.ask.with = ai::saved_choice();
        }
        if self.ask.reload && self.job.as_ref().is_none_or(|j| j.done.load(Relaxed)) {
            self.ask.reload = false;
            self.ask.clients = None;
        }
        if self.ask.clients.is_none() {
            self.ask.clients = Some(ai::clients_state());
        }
        let busy = self.ask.busy();
        let talking = !self.ask.turns.is_empty();
        let mut go = false;
        let mut fresh = false;
        card(ui, "ASK ABOUT THIS MAC", |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.ask.question)
                        .hint_text(if self.ask.turns.last().is_some_and(|t| t.about.is_some()) { "Follow up, e.g. What breaks if I stop it?   (Return to send)" } else if talking { "Follow up, e.g. And yesterday?   (Return to send)" } else { "e.g. Why was my laptop hot at 3pm?   (Return to ask)" })
                        .desired_width(ui.available_width() - if talking { 420.0 } else { 250.0 }),
                );
                if std::mem::take(&mut self.focus_filter) {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                egui::ComboBox::from_id_salt("ask-with")
                    .width(90.0)
                    .selected_text(match self.ask.with.as_str() {
                        "claude" => "Claude",
                        "codex" => "Codex",
                        _ => "Auto",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.ask.with, "auto".to_string(), "Auto");
                        ui.selectable_value(&mut self.ask.with, "claude".to_string(), "Claude");
                        ui.selectable_value(&mut self.ask.with, "codex".to_string(), "Codex");
                    });
                let label = if talking { "  Follow up  " } else { "  Ask  " };
                if ui.add_enabled(!busy, egui::Button::new(RichText::new(label).color(Color32::BLACK)).fill(ACCENT)).clicked() {
                    go = true;
                }
                if talking && ui.add_enabled(!busy, egui::Button::new("New conversation")).clicked() {
                    fresh = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for ex in EXAMPLES {
                    if ui.add_enabled(!busy, egui::Button::new(RichText::new(*ex).size(12.0))).clicked() {
                        self.ask.question = ex.to_string();
                        go = true;
                        // An example is a new topic.
                        fresh = true;
                    }
                }
            });
            ui.add_space(4.0);
            muted(ui, "Uses your own Claude or Codex login, no API key. It reads diskclean's numbers; any cleanup asks you in a macOS dialog first.");
        });
        if fresh {
            self.ask.turns.clear();
        }
        if go && !busy && !self.ask.question.trim().is_empty() {
            let q = self.ask.question.trim().to_string();
            // Follow up in the same conversation if the picked AI holds it.
            let with = self.ask.with.clone();
            let follow = self.ask.turns.iter().rev().find_map(session_of).filter(|(b, _)| with == "auto" || with == *b);
            let about = follow.as_ref().and(self.ask.turns.last()).and_then(|t| t.about.clone());
            let args: Vec<String> = match follow {
                Some((_, id)) if about.is_some() => vec!["ask".into(), "--copy".into(), id, q.clone()],
                Some((b, id)) => vec!["ask".into(), "--with".into(), b, "--resume".into(), id, q.clone()],
                None => {
                    self.ask.turns.clear();
                    vec!["ask".into(), "--with".into(), with, q.clone()]
                }
            };
            self.ask.turns.push(Turn { q, job: stream("Ask", args), about });
            self.ask.question.clear();
            self.ask.scroll = true;
        }
        ui.add_space(10.0);
        let last = self.ask.turns.len().saturating_sub(1);
        let mut running = false;
        let mut stop = None;
        for (i, t) in self.ask.turns.iter().enumerate() {
            let done = t.job.done.load(Relaxed);
            running |= !done;
            let text = t.job.out.lock().unwrap().clone();
            card(ui, "", |ui| {
                ui.label(RichText::new(&t.q).size(15.0).strong().color(ACCENT));
                ui.add_space(4.0);
                let mut body = Vec::new();
                for l in text.lines() {
                    if l.starts_with('\u{1e}') {
                        continue;
                    } else if l.starts_with("  · ") || l.starts_with("Asking ") || l.starts_with("Following up ") {
                        muted(ui, l.trim());
                    } else {
                        body.push(l);
                    }
                }
                if !done {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        muted(ui, "Thinking… usually 10 to 30 seconds.");
                    });
                }
                let body = body.join("\n");
                if !body.trim().is_empty() {
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(body.trim()).size(15.0).color(TEXT)).wrap().selectable(true));
                }
                if let Some((name, ids)) = t.about.as_ref().filter(|_| done && i == last) {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let still = ids.iter().any(|x| crate::procs::one(x.pid).is_some_and(|l| l.start == x.start));
                        if !still {
                            muted(ui, "It has quit by now.");
                        } else if ui.add(egui::Button::new(RichText::new("Stop it…").color(Color32::WHITE)).fill(Color32::from_rgb(150, 50, 55))).clicked() {
                            stop = Some((name.clone(), ids.clone()));
                        }
                        muted(ui, "This is what a copy of the session thinks. The session itself was not disturbed.");
                    });
                }
            });
            if i == last && std::mem::take(&mut self.ask.scroll) {
                ui.scroll_to_cursor(Some(egui::Align::Center));
            }
            ui.add_space(8.0);
        }
        if stop.is_some() {
            self.hot.confirm = stop;
        }
        if running {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        ui.add_space(10.0);
        let mut setup = None;
        card(ui, "USE DISKCLEAN INSIDE YOUR AI TOOLS", |ui| {
            muted(ui, "Adds diskclean as a tool in Claude Code, Codex or Claude Desktop, so you can ask there too.");
            ui.add_space(4.0);
            egui::Grid::new("ai-clients").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
                for (name, flag, found, added) in self.ask.clients.clone().unwrap_or_default() {
                    ui.label(name);
                    ui.horizontal(|ui| {
                        if !found {
                            muted(ui, "not installed");
                        } else if added {
                            ui.label(RichText::new("✓ added").color(GREEN));
                            if ui.small_button("Remove").clicked() {
                                setup = Some(("remove", flag));
                            }
                        } else if ui.small_button("Add").clicked() {
                            setup = Some(("setup", flag));
                        }
                    });
                    ui.end_row();
                }
            });
        });
        if let Some((what, flag)) = setup {
            self.start_job(if what == "setup" { "Add diskclean" } else { "Remove diskclean" }, &["ai", what, flag]);
            self.ask.reload = true;
        }
    }
}
