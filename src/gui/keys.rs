//! Keyboard shortcuts for the desktop app, and the global ⌃⌥D.

use super::*;
use egui::{Key, Modifiers};
use global_hotkey::hotkey::{Code, HotKey, Modifiers as HkMods};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// The global shortcut that brings diskclean to the front: Control-Option-D.
pub fn global_key() -> HotKey {
    HotKey::new(Some(HkMods::CONTROL | HkMods::ALT), Code::KeyD)
}

/// Registers ⌃⌥D for this window. `hit` is set (and the window repainted)
/// when it is pressed. The menu bar item registers the same key; whichever
/// runs handles it, and both just bring the app forward.
pub(super) fn register_global(ctx: &egui::Context, hit: &Arc<AtomicBool>) -> Option<GlobalHotKeyManager> {
    let m = GlobalHotKeyManager::new().ok()?;
    m.register(global_key()).ok()?;
    let (c, h) = (ctx.clone(), Arc::clone(hit));
    GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
        if e.state == HotKeyState::Pressed {
            h.store(true, Relaxed);
            c.request_repaint();
        }
    }));
    Some(m)
}

/// Shortcuts shown in the ⌘? window: (keys, what).
const SHORTCUTS: &[(&str, &str)] = &[
    ("⌘1 … ⌘0", "Switch view (⌘9 is Ask AI, ⌘0 is City)"),
    ("⌘Y", "Why is it hot: who started what, and what was left behind"),
    ("⌘P", "Pointers: watch a program's memory; Space pauses it, → runs one line"),
    ("⌘F", "Filter apps and processes by name; in Ask AI, type a question"),
    ("Esc", "Leave the filter, clear it, close a popup, go up a folder in Browse, or leave a building in City"),
    ("↑  ↓", "Select a row in Apps, Processes or Browse"),
    ("Return", "Apps: show its processes · Browse: open the folder"),
    ("⌘⌫", "Quit the selected app or process, or move the selected item to the Trash (asks first)"),
    ("⌘R", "Refresh: measure folders again, reload Docker images or history"),
    ("Space", "Pause or resume updates; do it again on a journey"),
    ("⌘W", "Close the window"),
    ("⌘?", "Show this list"),
    ("⌃⌥D", "From anywhere: open diskclean or bring it to the front"),
];

/// Row keys for a table, read only when no popup is open and no text field
/// has the keyboard.
#[derive(Default)]
pub(super) struct RowKeys {
    pub up: bool,
    pub down: bool,
    pub enter: bool,
    pub delete: bool,
}

/// New selected index after ↑/↓ in a list of `len` rows.
pub(super) fn step(cur: Option<usize>, len: usize, k: &RowKeys) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match (cur, k.up, k.down) {
        (None, _, true) | (None, true, _) => Some(0),
        (Some(i), true, false) => Some(i.saturating_sub(1)),
        (Some(i), false, true) => Some((i + 1).min(len - 1)),
        (c, _, _) => c.map(|i| i.min(len - 1)),
    }
}

impl Gui {
    /// A popup that owns the keyboard is open.
    pub(super) fn modal_open(&self) -> bool {
        self.confirm.is_some()
            || self.confirm_clean.is_some()
            || self.job.is_some()
            || self.show_keys
            || self.explore.as_ref().is_some_and(|e| e.trash.is_some())
            || self.images.confirm.is_some()
            || self.hot.open_modal()
            || self.cleaner.as_ref().is_some_and(|c| c.confirm)
    }

    pub(super) fn row_keys(&self, ctx: &egui::Context) -> RowKeys {
        if self.modal_open() || ctx.egui_wants_keyboard_input() {
            return RowKeys::default();
        }
        ctx.input_mut(|i| RowKeys {
            up: i.consume_key(Modifiers::NONE, Key::ArrowUp),
            down: i.consume_key(Modifiers::NONE, Key::ArrowDown),
            enter: i.consume_key(Modifiers::NONE, Key::Enter),
            delete: i.consume_key(Modifiers::COMMAND, Key::Backspace),
        })
    }

    /// Window-wide shortcuts, read once per frame before the views draw.
    pub(super) fn keys(&mut self, ctx: &egui::Context) {
        if self.hotkey_hit.swap(false, Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let help = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Slash) || i.consume_key(Modifiers::COMMAND, Key::Questionmark));
        if help {
            self.show_keys = !self.show_keys;
        }
        // Popups handle their own keys (Esc closes them).
        if self.modal_open() {
            return;
        }
        const NUMS: [Key; 10] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::Num0];
        for (i, k) in NUMS.iter().enumerate() {
            if ctx.input_mut(|inp| inp.consume_key(Modifiers::COMMAND, *k)) {
                self.set_view(VIEWS[i].0);
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::P)) {
            self.set_view(View::Pointers);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Y)) {
            self.set_view(View::Hot);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            if !matches!(self.view, View::Apps | View::Processes | View::Ask) {
                self.set_view(View::Apps);
            }
            self.focus_filter = true;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::R)) {
            self.refresh_view(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::W)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let typing = ctx.egui_wants_keyboard_input();
        if typing {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                ctx.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
            }
            return;
        }
        if self.view == View::Pointers && !self.paused {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
                self.pointers.toggle();
            }
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                self.pointers.step();
            }
        }
        let journey = self.view == View::City && self.city.journey.is_some();
        if !journey && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space)) {
            self.paused = !self.paused;
        }
        let filtered = matches!(self.view, View::Apps | View::Processes) && !self.filter.is_empty();
        if filtered && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.filter.clear();
        }
    }

    fn refresh_view(&mut self, ctx: &egui::Context) {
        match self.view {
            View::Disk => match self.explore.as_mut() {
                Some(ex) => ex.refresh(),
                None => self.mon.wants.rescan.store(true, Relaxed),
            },
            View::Docker => self.images.refresh(ctx),
            View::History => self.hist = None,
            View::Hot => self.hot.reload(),
            _ => {
                self.mon.refresh();
                self.last = Instant::now();
            }
        }
    }

    pub(super) fn shortcuts_modal(&mut self, ctx: &egui::Context) {
        if !self.show_keys {
            return;
        }
        let r = egui::Modal::new(egui::Id::unique("diskclean-keys")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Keyboard shortcuts");
            ui.add_space(6.0);
            egui::Grid::new("keys").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
                for (k, what) in SHORTCUTS {
                    ui.label(RichText::new(*k).strong().color(ACCENT).monospace());
                    ui.label(*what);
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            muted(ui, "⌃⌥D works while the window or the menu bar item is running.");
            ui.add_space(4.0);
            if ui.button("Close").clicked() {
                self.show_keys = false;
            }
        });
        if r.should_close() {
            self.show_keys = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_steps_stay_in_range() {
        let k = |up, down| RowKeys { up, down, ..RowKeys::default() };
        assert_eq!(step(None, 5, &k(false, true)), Some(0));
        assert_eq!(step(Some(0), 5, &k(true, false)), Some(0));
        assert_eq!(step(Some(4), 5, &k(false, true)), Some(4));
        assert_eq!(step(Some(2), 5, &k(false, true)), Some(3));
        assert_eq!(step(Some(9), 5, &k(false, false)), Some(4), "list shrank");
        assert_eq!(step(Some(1), 0, &k(false, true)), None);
    }
}
