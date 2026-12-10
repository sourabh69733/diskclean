//! Ask view: a question to Claude or Codex with diskclean attached, and
//! buttons to add diskclean to the AI tools on this Mac.

use super::*;
use crate::ai;

const EXAMPLES: &[&str] = &[
    "Why is my laptop hot?",
    "What drained my battery today?",
    "When will my disk be full?",
    "What can I clean safely? Free space if it helps.",
    "Is anything unusual right now?",
];

#[derive(Default)]
pub(super) struct Ask {
    pub question: String,
    /// "auto", "claude" or "codex".
    pub with: String,
    pub run: Option<Job>,
    /// (client name, setup flag, installed, added), read when the view opens.
    pub clients: Option<Vec<(&'static str, &'static str, bool, bool)>>,
    /// Read the client list again once the add/remove job ends.
    reload: bool,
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
        let busy = self.ask.run.as_ref().is_some_and(|j| !j.done.load(Relaxed));
        let mut go = false;
        card(ui, "ASK ABOUT THIS MAC", |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.ask.question)
                        .hint_text("e.g. Why was my laptop hot at 3pm?   (Return to ask)")
                        .desired_width(ui.available_width() - 250.0),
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
                if ui.add_enabled(!busy, egui::Button::new(RichText::new("  Ask  ").color(Color32::BLACK)).fill(ACCENT)).clicked() {
                    go = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for ex in EXAMPLES {
                    if ui.add_enabled(!busy, egui::Button::new(RichText::new(*ex).size(12.0))).clicked() {
                        self.ask.question = ex.to_string();
                        go = true;
                    }
                }
            });
            ui.add_space(4.0);
            muted(ui, "Uses your own Claude or Codex login, no API key. It reads diskclean's numbers; any cleanup asks you in a macOS dialog first.");
        });
        if go && !busy && !self.ask.question.trim().is_empty() {
            let args = vec!["ask".into(), "--with".into(), self.ask.with.clone(), self.ask.question.trim().to_string()];
            self.ask.run = Some(stream("Ask", args));
        }
        ui.add_space(10.0);
        if let Some(j) = &self.ask.run {
            let done = j.done.load(Relaxed);
            let text = j.out.lock().unwrap().clone();
            card(ui, "ANSWER", |ui| {
                if !done {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        muted(ui, "Thinking… usually 10 to 30 seconds.");
                    });
                }
                let mut steps = Vec::new();
                let mut body = Vec::new();
                for l in text.lines() {
                    if l.starts_with("  · ") || l.starts_with("Asking ") {
                        steps.push(l.trim());
                    } else {
                        body.push(l);
                    }
                }
                for s in steps {
                    muted(ui, s);
                }
                let body = body.join("\n");
                if !body.trim().is_empty() {
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(RichText::new(body.trim()).size(15.0).color(TEXT)).wrap().selectable(true));
                }
            });
            if done {
                ui.ctx().request_repaint_after(Duration::from_secs(5));
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            }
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
