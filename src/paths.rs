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
    let mut v = vec![
        spot(
            "Docker disk image",
            h.join("Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw"),
            "diskclean clean --only docker-cache",
        ),
        spot("System temp folder", sys::tmpdir(), "diskclean clean --only tmp-old"),
        spot("Claude session temp", PathBuf::from(format!("/private/tmp/claude-{}", sys::uid())), "diskclean clean --only claude-tmp"),
        spot("Claude app VM", h.join("Library/Application Support/Claude/vm_bundles"), "only used by Cowork mode"),
        spot("Ollama models", h.join(".ollama/models"), "ollama list / ollama rm <model>"),
        spot("Android SDK and emulators", h.join("Library/Android"), "Android Studio > Device Manager"),
        spot("App caches", h.join("Library/Caches"), "diskclean clean"),
        spot("Downloads", h.join("Downloads"), "review by hand"),
        spot("Trash", h.join(".Trash"), "diskclean clean --only trash"),
    ];
    let mine: Vec<Spot> = config_lines("watch.txt")
        .into_iter()
        .map(|(label, rest)| {
            let (path, hint) = match rest.split_once(" | ") {
                Some((p, h)) => (sys::expand(p.trim()), h.trim().to_string()),
                None => (sys::expand(rest.trim()), String::new()),
            };
            Spot { label: label.unwrap_or_else(|| sys::short(&path)), path, hint }
        })
        .collect();
    v.extend(mine);
    v.retain(|s| s.path.exists());
    v
}

/// Folders whose direct children `stale` checks for old, unused work.
pub fn stale_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = config_lines("stale.txt").into_iter().map(|(_, p)| sys::expand(p.trim())).collect();
    v.push(sys::home().join("Downloads"));
    v.dedup();
    v.retain(|p| p.is_dir());
    v
}

pub fn config_dir() -> PathBuf {
    sys::home().join(".config/diskclean")
}

/// Lines of `~/.config/diskclean/<name>`: `text` or `Label = text`, `#` comments.
fn config_lines(name: &str) -> Vec<(Option<String>, String)> {
    let Ok(text) = std::fs::read_to_string(config_dir().join(name)) else { return Vec::new() };
    parse_lines(&text)
}

fn parse_lines(text: &str) -> Vec<(Option<String>, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| match l.split_once(" = ") {
            Some((label, rest)) => (Some(label.trim().to_string()), rest.trim().to_string()),
            None => (None, l.to_string()),
        })
        .collect()
}

/// A folder whose old entries `clean` offers to delete (asking first).
#[derive(Debug, PartialEq)]
pub struct FolderRule {
    pub id: String,
    pub what: String,
    pub dir: PathBuf,
    pub days: u64,
    pub note: Option<String>,
}

/// Rules from `clean.txt`: `id | what | folder | days`, optionally `| note`.
pub fn folder_rules() -> Vec<FolderRule> {
    std::fs::read_to_string(config_dir().join("clean.txt")).map(|t| parse_rules(&t)).unwrap_or_default()
}

fn parse_rules(text: &str) -> Vec<FolderRule> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('|').map(str::trim).collect();
            let (id, what, dir, days, note) = match f[..] {
                [a, b, c, d] => (a, b, c, d, None),
                [a, b, c, d, e] => (a, b, c, d, Some(e.to_string()).filter(|n| !n.is_empty())),
                _ => return None,
            };
            if id.is_empty() || id.contains(char::is_whitespace) {
                return None;
            }
            Some(FolderRule { id: id.into(), what: what.into(), dir: sys::expand(dir), days: days.parse().ok()?, note })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_lines_with_labels_and_comments() {
        let v = parse_lines("# note\n\n~/a\nWork = ~/b | diskclean stale\n");
        assert_eq!(v, vec![(None, "~/a".to_string()), (Some("Work".to_string()), "~/b | diskclean stale".to_string())]);
    }

    #[test]
    fn folder_rules_need_four_fields() {
        let v = parse_rules("# id | what | folder | days\njobs | Old jobs | ~/jobs | 7\nbad line\nx y | z | ~/q | 1\nn | n | ~/n | soon\nr | Runs | /tmp/r | 3 | can be downloaded again\n");
        assert_eq!(v.len(), 2, "{v:?}");
        assert_eq!(v[0], FolderRule { id: "jobs".into(), what: "Old jobs".into(), dir: sys::home().join("jobs"), days: 7, note: None });
        assert_eq!(v[1].note.as_deref(), Some("can be downloaded again"));
    }
}
