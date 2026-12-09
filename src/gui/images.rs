//! Docker view: image list with sizes and a delete button.

use super::*;

#[derive(Clone)]
pub(super) struct Img {
    pub name: String,
    pub id: String,
    /// What `docker rmi` gets: the name when tagged, else the id.
    pub target: String,
    pub size: u64,
    pub created: String,
    pub in_use: bool,
}

#[derive(Default)]
pub(super) struct Images {
    list: Arc<Mutex<Option<Result<Vec<Img>, String>>>>,
    loading: Arc<AtomicBool>,
    pub confirm: Option<Img>,
}

fn json(line: &str, key: &str) -> String {
    let pat = format!("\"{key}\":\"");
    line.find(&pat)
        .map(|i| &line[i + pat.len()..])
        .and_then(|r| r.find('"').map(|j| r[..j].to_string()))
        .unwrap_or_default()
}

fn load() -> Result<Vec<Img>, String> {
    let t = Duration::from_secs(20);
    let out = sys::run("docker", &["images", "--no-trunc", "--format", "{{json .}}"], t).ok_or("Docker did not answer.")?;
    // Images that any container (running or stopped) was made from.
    let used: Vec<String> = sys::run("docker", &["ps", "-a", "--no-trunc", "--format", "{{.Image}}"], t)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let mut v: Vec<Img> = out
        .lines()
        .filter(|l| l.contains('{'))
        .map(|l| {
            let (repo, tag, id) = (json(l, "Repository"), json(l, "Tag"), json(l, "ID"));
            let name = if repo == "<none>" { "<none> (untagged)".to_string() } else { format!("{repo}:{tag}") };
            let short = id.trim_start_matches("sha256:").chars().take(12).collect::<String>();
            let in_use = used.iter().any(|u| *u == name || *u == repo || u.contains(&short) || (tag == "latest" && *u == repo));
            let target = if repo == "<none>" { short.clone() } else { name.clone() };
            Img { name, id: short, target, size: crate::docker::parse(&json(l, "Size")), created: json(l, "CreatedSince"), in_use }
        })
        .collect();
    v.sort_by(|a, b| b.size.cmp(&a.size));
    Ok(v)
}

impl Images {
    pub fn refresh(&self, ctx: &egui::Context) {
        if self.loading.swap(true, Relaxed) {
            return;
        }
        let (list, loading, ctx) = (Arc::clone(&self.list), Arc::clone(&self.loading), ctx.clone());
        std::thread::spawn(move || {
            *list.lock().unwrap() = Some(load());
            loading.store(false, Relaxed);
            ctx.request_repaint();
        });
    }
}

impl Gui {
    pub(super) fn docker_images(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if self.images.list.lock().unwrap().is_none() {
            self.images.refresh(&ctx);
        }
        let data = self.images.list.lock().unwrap().clone();
        let loading = self.images.loading.load(Relaxed);
        let mut del = None;
        let mut reload = false;
        card(ui, "IMAGES", |ui| {
            ui.horizontal(|ui| {
                match &data {
                    Some(Ok(v)) => muted(ui, format!("{} images, {} listed. Images share layers, so deleting one frees less than its size. Images used by a container cannot be deleted.", v.len(), size(v.iter().map(|i| i.size).sum()))),
                    Some(Err(e)) => muted(ui, e),
                    None => muted(ui, "Loading…"),
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if loading {
                        ui.spinner();
                    } else if ui.button("Reload").clicked() {
                        reload = true;
                    }
                });
            });
            let Some(Ok(v)) = &data else { return };
            TableBuilder::new(ui)
                .id_salt("images")
                .striped(true)
                .vscroll(false)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::remainder().at_least(260.0).clip(true))
                .column(Column::exact(90.0))
                .column(Column::exact(140.0))
                .column(Column::exact(110.0))
                .column(Column::exact(80.0))
                .header(24.0, |mut h| {
                    for t in ["Image", "Size", "Created", "In use", ""] {
                        h.col(|ui| {
                            ui.label(RichText::new(t).strong().color(MUTED));
                        });
                    }
                })
                .body(|body| {
                    body.rows(26.0, v.len(), |mut r| {
                        let img = &v[r.index()];
                        r.col(|ui| {
                            ui.add(egui::Label::new(&img.name).truncate()).on_hover_text(format!("{}\nid {}", img.name, img.id));
                        });
                        r.col(|ui| {
                            ui.label(RichText::new(size(img.size)).strong());
                        });
                        r.col(|ui| muted(ui, &img.created));
                        r.col(|ui| {
                            if img.in_use {
                                ui.label(RichText::new("yes").color(GREEN));
                            } else {
                                muted(ui, "no");
                            }
                        });
                        r.col(|ui| {
                            if ui.add_enabled(!img.in_use, egui::Button::new("Delete…").small()).clicked() {
                                del = Some(img.clone());
                            }
                        });
                    });
                });
        });
        if reload {
            self.images.refresh(&ctx);
        }
        if del.is_some() {
            self.images.confirm = del;
        }
    }

    pub(super) fn images_modal(&mut self, ctx: &egui::Context) {
        let Some(img) = self.images.confirm.clone() else { return };
        let r = egui::Modal::new(egui::Id::unique("diskclean-rmi")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Delete this image?");
            ui.label(format!("{} · {}", img.name, size(img.size)));
            ui.label("Runs `docker rmi`. A task that needs it builds or pulls it again, which takes time.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Delete").color(Color32::WHITE)).fill(RED)).clicked() {
                    self.images.confirm = None;
                    self.start_cmd(&format!("Delete image {}", img.name), "docker", &["rmi", &img.target]);
                    self.reload_images = true;
                }
                if ui.button("Cancel").clicked() {
                    self.images.confirm = None;
                }
            });
        });
        if r.should_close() {
            self.images.confirm = None;
        }
    }
}
