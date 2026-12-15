//! Disk view folder browser: drill into any folder, sorted by size.

use super::*;
use crate::scan;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(super) struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub files: u64,
    pub newest: i64,
    pub is_dir: bool,
}

type Cache = Arc<Mutex<HashMap<PathBuf, (u64, Vec<Entry>)>>>;

#[derive(Default)]
pub(super) struct Explorer {
    /// Breadcrumb: the folder opened first, then each folder clicked.
    pub stack: Vec<PathBuf>,
    cache: Cache,
    busy: Arc<Mutex<HashSet<PathBuf>>>,
    pub trash: Option<Entry>,
    pub msg: Option<String>,
    /// Selected row, moved with ↑/↓.
    sel: Option<PathBuf>,
}

impl Explorer {
    pub fn open(path: PathBuf) -> Explorer {
        Explorer { stack: vec![path], ..Explorer::default() }
    }

    fn current(&self) -> &Path {
        self.stack.last().map(PathBuf::as_path).unwrap_or(Path::new("/"))
    }

    /// Measures `p` two levels deep in the background, so the next click is instant.
    fn ensure(&self, p: &Path, ctx: &egui::Context) {
        if self.cache.lock().unwrap().contains_key(p) || !self.busy.lock().unwrap().insert(p.to_path_buf()) {
            return;
        }
        let (cache, busy, p, ctx) = (Arc::clone(&self.cache), Arc::clone(&self.busy), p.to_path_buf(), ctx.clone());
        std::thread::spawn(move || {
            let nodes = scan::tree(&p, 2);
            let mut lists: HashMap<usize, Vec<Entry>> = HashMap::new();
            for n in nodes.iter().skip(1) {
                lists.entry(n.parent).or_default().push(Entry {
                    name: n.path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(),
                    path: n.path.clone(),
                    bytes: n.stat.bytes,
                    files: n.stat.files,
                    newest: n.stat.newest,
                    is_dir: n.is_dir,
                });
            }
            let mut c = cache.lock().unwrap();
            for (i, n) in nodes.iter().enumerate() {
                // Children of depth-1 folders are complete; deeper ones are not listed.
                if n.is_dir && n.depth <= 1 {
                    let mut v = lists.remove(&i).unwrap_or_default();
                    v.sort_by(|a, b| b.bytes.cmp(&a.bytes));
                    c.insert(n.path.clone(), (n.stat.bytes, v));
                }
            }
            busy.lock().unwrap().remove(&p);
            ctx.request_repaint();
        });
    }

    /// Measures the open folder again.
    pub fn refresh(&mut self) {
        let cur = self.current().to_path_buf();
        self.forget(&cur);
        self.msg = None;
    }

    /// Drops `p` and every folder above it, whose sizes are now wrong.
    fn forget(&self, p: &Path) {
        let mut c = self.cache.lock().unwrap();
        c.retain(|k, _| !p.starts_with(k) && !k.starts_with(p));
    }
}

/// Moves a file or folder to the Trash the way Finder does (Put Back works,
/// and names already in the Trash are kept).
pub(super) fn to_trash(p: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| format!("could not move to Trash: {}", e.localizedDescription()))
}

impl Gui {
    pub(super) fn explorer(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let rk = self.row_keys(&ctx);
        let back = !self.modal_open() && !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let Some(ex) = self.explore.as_mut() else { return };
        let cur = ex.current().to_path_buf();
        ex.ensure(&cur, &ctx);

        let mut close = false;
        let mut go: Option<usize> = None;
        let mut into: Option<PathBuf> = None;
        let mut refresh = false;
        ui.horizontal(|ui| {
            if ui.button("← Disk").clicked() {
                close = true;
            }
            ui.heading(RichText::new("Browse").strong());
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (i, p) in ex.stack.iter().enumerate() {
                if i > 0 {
                    muted(ui, "›");
                }
                let label = if i == 0 { sys::short(p) } else { p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default() };
                let last = i + 1 == ex.stack.len();
                if ui.add(egui::Button::new(RichText::new(label).color(if last { ACCENT } else { TEXT })).frame(false)).clicked() && !last {
                    go = Some(i);
                }
            }
        });
        ui.add_space(4.0);

        let data = ex.cache.lock().unwrap().get(&cur).cloned();
        let busy = ex.busy.lock().unwrap().contains(&cur);
        let empty = Vec::new();
        let rows = data.as_ref().map_or(&empty, |d| &d.1);
        let pos = ex.sel.as_ref().and_then(|p| rows.iter().position(|e| &e.path == p));
        let sel = keys::step(pos, rows.len(), &rk);
        let scroll = (sel != pos).then_some(sel).flatten();
        ex.sel = sel.map(|i| rows[i].path.clone());
        if let Some(e) = sel.map(|i| &rows[i]) {
            if rk.enter && e.is_dir {
                into = Some(e.path.clone());
            }
            if rk.delete {
                ex.trash = Some(e.clone());
            }
        }
        if back {
            if ex.stack.len() > 1 {
                go = Some(ex.stack.len() - 2);
            } else {
                close = true;
            }
        }
        let mut clicked = None;
        card(ui, "", |ui| {
            let Some((total, list)) = data.as_ref() else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if busy { "Measuring… big folders take up to a minute." } else { "Starting…" });
                });
                return;
            };
            ui.horizontal(|ui| {
                big(ui, size(*total), TEXT);
                muted(ui, format!("{} items", list.len()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Measure again").clicked() {
                        refresh = true;
                    }
                    if ui.button("Show in Finder").clicked() {
                        let _ = std::process::Command::new("open").arg(&cur).spawn();
                    }
                });
            });
            if let Some(m) = &ex.msg {
                ui.label(RichText::new(m).color(YELLOW));
            }
            ui.add_space(4.0);
            let now = sys::now();
            let max = list.first().map_or(1, |e| e.bytes).max(1);
            let mut t = TableBuilder::new(ui).id_salt("explore").sense(egui::Sense::click());
            if let Some(i) = scroll {
                t = t.scroll_to_row(i, None);
            }
            t.striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::remainder().at_least(240.0).clip(true))
                .column(Column::exact(90.0))
                .column(Column::exact(160.0))
                .column(Column::exact(80.0))
                .column(Column::exact(80.0))
                .column(Column::exact(150.0))
                .header(24.0, |mut h| {
                    for t in ["Name", "Size", "", "Files", "Changed", ""] {
                        h.col(|ui| {
                            ui.label(RichText::new(t).strong().color(MUTED));
                        });
                    }
                })
                .body(|body| {
                    body.rows(26.0, list.len(), |mut r| {
                        let e = &list[r.index()];
                        r.set_selected(sel == Some(r.index()));
                        r.col(|ui| {
                            let icon = if e.is_dir { "▸ " } else { "  " };
                            let t = RichText::new(format!("{icon}{}", e.name)).color(if e.is_dir { TEXT } else { MUTED });
                            let resp = ui.add(egui::Label::new(t).truncate().sense(egui::Sense::click()));
                            if e.is_dir && resp.on_hover_text("Open").clicked() {
                                into = Some(e.path.clone());
                            }
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(size(e.bytes)).strong());
                        });
                        r.col(|ui| {
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.add_space(9.0);
                                meter(ui, e.bytes as f64 / max as f64, ACCENT, 6.0);
                            });
                        });
                        r.col(|ui| muted(ui, if e.is_dir { e.files.to_string() } else { String::new() }));
                        r.col(|ui| muted(ui, if e.newest > 0 { crate::fmt::ago(now - e.newest) } else { String::new() }));
                        r.col(|ui| {
                            if ui.small_button("Finder").clicked() {
                                let _ = std::process::Command::new("open").arg("-R").arg(&e.path).spawn();
                            }
                            if ui.small_button("Trash…").clicked() {
                                ex.trash = Some(e.clone());
                            }
                        });
                        if r.response().clicked() {
                            clicked = Some(e.path.clone());
                        }
                    });
                });
        });

        if clicked.is_some() {
            ex.sel = clicked;
        }
        if refresh {
            ex.refresh();
        }
        if let Some(p) = into {
            ex.stack.push(p);
            ex.msg = None;
        }
        if let Some(i) = go {
            ex.stack.truncate(i + 1);
            ex.msg = None;
        }
        if close {
            self.explore = None;
        }
    }

    pub(super) fn explorer_modal(&mut self, ctx: &egui::Context) {
        let Some(ex) = self.explore.as_mut() else { return };
        let Some(e) = ex.trash.clone() else { return };
        let r = egui::Modal::new(egui::Id::unique("diskclean-trash")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading(format!("Move \"{}\" to Trash?", e.name));
            ui.label(format!("{} · {}", size(e.bytes), sys::short(&e.path)));
            ui.label("It stays in the Trash until you empty it, so you can drag it back.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Move to Trash").color(Color32::WHITE)).fill(RED)).clicked() {
                    ex.msg = Some(match to_trash(&e.path) {
                        Ok(()) => format!("Moved {} ({}) to the Trash.", e.name, size(e.bytes)),
                        Err(err) => err,
                    });
                    ex.forget(&e.path);
                    ex.trash = None;
                }
                if ui.button("Cancel").clicked() {
                    ex.trash = None;
                }
            });
        });
        if r.should_close() {
            ex.trash = None;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn moves_to_trash_and_keeps_same_names() {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let dir = std::env::temp_dir().join(format!("diskclean-trash-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("diskclean-trash-test.txt");
        let mut landed = Vec::new();
        for _ in 0..2 {
            std::fs::write(&f, "x").unwrap();
            let url = NSURL::fileURLWithPath(&NSString::from_str(&f.to_string_lossy()));
            let mut out = None;
            NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, Some(&mut out)).unwrap();
            assert!(!f.exists());
            landed.push(out.unwrap().path().unwrap().to_string());
        }
        // Same name twice: two different files in the Trash, none overwritten.
        assert_ne!(landed[0], landed[1]);
        for p in &landed {
            std::fs::remove_file(p).unwrap();
        }
        std::fs::remove_dir(&dir).unwrap();
        // The function the app calls.
        std::fs::create_dir_all(&dir).unwrap();
        assert!(super::to_trash(&dir.join("missing")).is_err());
        std::fs::remove_dir(&dir).unwrap();
    }
}
