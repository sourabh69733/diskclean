use crate::sys;
use std::path::PathBuf;

/// A place known to fill up, shown in every report.
pub struct Spot {
    pub label: String,
    pub path: PathBuf,
    pub hint: String,
}

fn spot(label: &str, path: PathBuf, hint: &str) -> Spot {
    Spot { label: label.to_string(), path, hint: hint.to_string() }
}

pub fn spots() -> Vec<Spot> {
    let h = sys::home();
    let tb = h.join("projects/my-app");
    let mut v = vec![
        spot(
            "Docker disk image",
            h.join("Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw"),
            "diskclean clean --only docker-cache",
        ),
        spot("System temp folder", sys::tmpdir(), "diskclean clean --only tmp-old"),
        spot("Claude session temp", PathBuf::from(format!("/private/tmp/claude-{}", sys::uid())), "diskclean clean --only claude-tmp"),
        spot("Claude app VM", h.join("Library/Application Support/Claude/vm_bundles"), "only used by Cowork mode"),
        spot("Batch jobs", h.join(".batch/jobs"), "diskclean clean --only batch-jobs"),
        spot("my-app scratchpad", tb.join("scratchpad"), "diskclean stale"),
        spot("my-app datasets", tb.join("datasets"), "diskclean top <path>"),
        spot("my-app Tasks", tb.join("Tasks"), "diskclean stale"),
        spot("Ollama models", h.join(".ollama/models"), "ollama list / ollama rm <model>"),
        spot("Android SDK and emulators", h.join("Library/Android"), "Android Studio > Device Manager"),
        spot("App caches", h.join("Library/Caches"), "diskclean clean"),
        spot("Downloads", h.join("Downloads"), "review by hand"),
        spot("Trash", h.join(".Trash"), "diskclean clean --only trash"),
    ];
    for (label, path) in config_lines("watch.txt") {
        let label = label.unwrap_or_else(|| sys::short(&path));
        v.push(Spot { label, path, hint: String::new() });
    }
    v.retain(|s| s.path.exists());
    v
}

/// Folders whose direct children `stale` checks for old, unused work.
pub fn stale_roots() -> Vec<PathBuf> {
    let h = sys::home();
    let tb = h.join("projects/my-app");
    let mut v = vec![
        tb.join("scratchpad"),
        tb.join("scratch/old"),
        tb.join("Tasks"),
        tb.join("datasets"),
        h.join(".batch/jobs"),
        h.join("Downloads"),
    ];
    v.extend(config_lines("stale.txt").into_iter().map(|(_, p)| p));
    v.retain(|p| p.is_dir());
    v
}

/// Lines of `~/.config/diskclean/<name>`: `path` or `Label = path`, `#` comments.
fn config_lines(name: &str) -> Vec<(Option<String>, PathBuf)> {
    let file = sys::home().join(".config/diskclean").join(name);
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.split_once(" = ") {
            Some((label, path)) => (Some(label.trim().to_string()), sys::expand(path.trim())),
            None => (None, sys::expand(l)),
        })
        .collect()
}
