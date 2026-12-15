use crate::cli::Args;
use crate::fmt::*;
use crate::{docker, scan, sys};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const IDS: &[&str] = &[
    "docker-cache",
    "docker-dangling",
    "docker-images",
    "tmp-old",
    "claude-tmp",
    "npm-cache",
    "yarn-cache",
    "pip-cache",
    "gradle-cache",
    "brew-cache",
    "go-cache",
    "uv-cache",
    "chrome-cache",
    "spotify-cache",
    "trash",
];

#[derive(Clone, Copy, PartialEq)]
pub enum Tier {
    /// Regenerated automatically; cleaned by `--yes`.
    Safe,
    /// Loses something you might want; asked about one by one.
    Review,
}

pub enum Action {
    Remove(Vec<PathBuf>),
    Docker(&'static [&'static str]),
    /// Cannot be cleaned right now (for example the app is open).
    Blocked,
}

pub struct Item {
    pub id: String,
    pub what: String,
    pub note: String,
    pub tier: Tier,
    pub bytes: Option<u64>,
    pub action: Action,
}

struct Cand {
    id: String,
    what: String,
    tier: Tier,
    note: String,
    paths: Vec<PathBuf>,
    /// Only paths untouched for this many seconds count (0 = all).
    min_age: i64,
    blocked: Option<String>,
}

fn cand(id: &'static str, what: &'static str, tier: Tier, paths: Vec<PathBuf>, min_age: i64, note: &str) -> Cand {
    Cand { id: id.into(), what: what.into(), tier, note: note.to_string(), paths, min_age, blocked: None }
}

fn cache(id: &'static str, what: &'static str, dir: PathBuf) -> Cand {
    let paths = if dir.exists() { vec![dir] } else { Vec::new() };
    cand(id, what, Tier::Safe, paths, 0, "re-downloaded when needed")
}

fn app_cache(id: &'static str, what: &'static str, dir: PathBuf, app: &str) -> Cand {
    let mut c = cache(id, what, dir);
    if !c.paths.is_empty() && sys::running(app) {
        c.blocked = Some(format!("quit {app} first"));
    }
    c
}

fn entries(dir: &Path, keep: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .map(|rd| rd.flatten().filter(|e| keep(&e.file_name().to_string_lossy())).map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// Everything that can be cleaned now, with sizes.
/// `days` overrides the age of every folder rule from clean.txt.
pub fn plan(age_hours: u64, days: Option<u64>, dk: Option<&[docker::Row]>) -> Vec<Item> {
    plan_only(age_hours, days, dk, &[])
}

/// `plan` for the given ids (all when empty), measuring only those.
pub fn plan_only(age_hours: u64, days: Option<u64>, dk: Option<&[docker::Row]>, ids: &[&str]) -> Vec<Item> {
    let h = sys::home();
    let mut items = Vec::new();

    if let Some(rows) = dk {
        let row = |kind: &str| rows.iter().find(|r| r.kind == kind);
        if let Some(r) = row("Build Cache").filter(|r| r.reclaimable > 0) {
            items.push(Item {
                id: "docker-cache".into(),
                what: "Docker build cache".into(),
                note: "rebuilt on the next build".into(),
                tier: Tier::Safe,
                bytes: Some(r.reclaimable),
                action: Action::Docker(&["builder", "prune", "-f"]),
            });
        }
        let dangling = docker::dangling();
        if dangling > 0 {
            items.push(Item {
                id: "docker-dangling".into(),
                what: "Untagged Docker images".into(),
                note: format!("{dangling} old <none> images"),
                tier: Tier::Safe,
                bytes: None,
                action: Action::Docker(&["image", "prune", "-f"]),
            });
        }
        if let Some(r) = row("Images").filter(|r| r.reclaimable > 0) {
            items.push(Item {
                id: "docker-images".into(),
                what: "Docker images no container uses".into(),
                note: "task images get rebuilt, which takes time".into(),
                tier: Tier::Review,
                bytes: Some(r.reclaimable),
                action: Action::Docker(&["image", "prune", "-af"]),
            });
        }
    }

    let claude_root = PathBuf::from(format!("/private/tmp/claude-{}", sys::uid()));
    let claude_sessions: Vec<PathBuf> =
        entries(&claude_root, |_| true).iter().flat_map(|project| entries(project, |_| true)).collect();
    let mut cands = vec![
        cand(
            "tmp-old",
            "Old temp folders in system temp",
            Tier::Safe,
            entries(&sys::tmpdir(), |n| n.starts_with("tmp")),
            age_hours as i64 * 3_600,
            "left behind by scripts and test runs",
        ),
        cand(
            "claude-tmp",
            "Scratch files of idle Claude sessions",
            Tier::Review,
            claude_sessions,
            3 * 86_400,
            "sessions idle 3+ days; resuming one loses its scratchpad",
        ),
        cache("npm-cache", "npm cache", h.join(".npm/_cacache")),
        cache("yarn-cache", "Yarn cache", h.join("Library/Caches/Yarn")),
        cache("pip-cache", "pip cache", h.join("Library/Caches/pip")),
        cache("gradle-cache", "Gradle cache", h.join(".gradle/caches")),
        cache("brew-cache", "Homebrew downloads", h.join("Library/Caches/Homebrew")),
        cache("go-cache", "Go build cache", h.join("Library/Caches/go-build")),
        cache("uv-cache", "uv (Python) cache", h.join(".cache/uv")),
        app_cache("chrome-cache", "Chrome cache", h.join("Library/Caches/Google/Chrome"), "Google Chrome"),
        app_cache("spotify-cache", "Spotify cache", h.join("Library/Caches/com.spotify.client"), "Spotify"),
        cand(
            "trash",
            "Trash",
            Tier::Review,
            entries(&h.join(".Trash"), |n| n != ".DS_Store"),
            0,
            "permanently deletes what is in the Trash",
        ),
    ];
    for r in crate::paths::folder_rules() {
        let d = days.unwrap_or(r.days);
        let note = match &r.note {
            Some(n) => format!("untouched {d}+ days; {n}"),
            None => format!("untouched {d}+ days; rule in clean.txt"),
        };
        cands.push(Cand { id: r.id, what: r.what, tier: Tier::Review, note, paths: entries(&r.dir, |_| true), min_age: d as i64 * 86_400, blocked: None });
    }
    cands.retain(|c| !c.paths.is_empty() && (ids.is_empty() || ids.contains(&c.id.as_str())));

    let all: Vec<PathBuf> = cands.iter().flat_map(|c| c.paths.iter().cloned()).collect();
    let stats = scan::measure(&all);
    let now = sys::now();
    let mut k = 0;
    for c in cands {
        let n = c.paths.len();
        let mut keep = Vec::new();
        let mut bytes = 0;
        for (p, s) in c.paths.into_iter().zip(&stats[k..k + n]) {
            if c.min_age == 0 || s.newest < now - c.min_age {
                bytes += s.bytes;
                keep.push(p);
            }
        }
        k += n;
        if bytes < 1 << 20 {
            continue;
        }
        let mut note = if c.min_age > 0 { format!("{} items, {}", keep.len(), c.note) } else { c.note };
        let action = match c.blocked {
            Some(why) => {
                note = why;
                Action::Blocked
            }
            None => Action::Remove(keep),
        };
        items.push(Item { id: c.id, what: c.what, note, tier: c.tier, bytes: Some(bytes), action });
    }
    items.retain(|i| ids.is_empty() || ids.contains(&i.id.as_str()));
    items
}

pub fn safe_total(items: &[Item]) -> u64 {
    items
        .iter()
        .filter(|i| i.tier == Tier::Safe && !matches!(i.action, Action::Blocked))
        .filter_map(|i| i.bytes)
        .sum()
}

fn print_plan(items: &[Item]) {
    println!("{}", bold(&format!("  {}{}{}{}", pad("kind", 8), pad("id", 17), rpad("size", 9), "   what")));
    for it in items {
        let tier = match (&it.action, it.tier) {
            (Action::Blocked, _) => dim(&pad("blocked", 8)),
            (_, Tier::Safe) => green(&pad("safe", 8)),
            (_, Tier::Review) => yellow(&pad("review", 8)),
        };
        let bytes = it.bytes.map_or("?".to_string(), size);
        println!("  {tier}{}{}   {}  {}", pad(&it.id, 17), rpad(&bytes, 9), it.what, dim(&format!("({})", it.note)));
    }
    let review: u64 = items
        .iter()
        .filter(|i| i.tier == Tier::Review && !matches!(i.action, Action::Blocked))
        .filter_map(|i| i.bytes)
        .sum();
    println!(
        "\n  Safe to clean: {}   Needs your OK: {}\n",
        bold(&size(safe_total(items))),
        size(review)
    );
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["--only", "--age-hours", "--days", "--job-days"], &["--yes", "-y", "--dry-run", "--review"])?;
    let yes = a.has("--yes") || a.has("-y");
    let only: Vec<String> = a
        .get("--only")
        .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let mut known: Vec<String> = IDS.iter().map(|s| s.to_string()).collect();
    known.extend(crate::paths::folder_rules().into_iter().map(|r| r.id));
    if let Some(bad) = only.iter().find(|o| !known.contains(o)) {
        return Err(format!("unknown id '{bad}'. Known ids: {}", known.join(", ")));
    }
    let age_hours = a.num("--age-hours", 24)?;
    // --job-days is the old name of --days.
    let days = if a.get("--days").is_some() { Some(a.num("--days", 7)?) } else if a.get("--job-days").is_some() { Some(a.num("--job-days", 7)?) } else { None };

    sys::status("Checking Docker…");
    let dk = docker::usage();
    sys::status("Measuring what can be cleaned…");
    let mut items = plan(age_hours, days, dk.as_deref());
    sys::clear_status();
    if !only.is_empty() {
        items.retain(|i| only.iter().any(|o| *o == i.id));
    }
    if items.is_empty() {
        println!("{}", green("Nothing to clean right now."));
        return Ok(());
    }
    print_plan(&items);
    if a.has("--dry-run") {
        println!("{}", dim("Dry run: nothing was deleted."));
        return Ok(());
    }

    let mut pick = vec![false; items.len()];
    let cleanable = |it: &Item| !matches!(it.action, Action::Blocked);
    if yes {
        for (i, it) in items.iter().enumerate() {
            let named = only.iter().any(|o| *o == it.id);
            pick[i] = cleanable(it) && (it.tier == Tier::Safe || a.has("--review") || named);
        }
    } else if sys::interactive() {
        let safe: Vec<usize> = (0..items.len()).filter(|&i| items[i].tier == Tier::Safe && cleanable(&items[i])).collect();
        if !safe.is_empty() && sys::confirm(&format!("Clean the {} safe items (about {})?", safe.len(), size(safe_total(&items)))) {
            for i in safe {
                pick[i] = true;
            }
        }
        for (i, it) in items.iter().enumerate() {
            if it.tier == Tier::Review && cleanable(it) {
                let bytes = it.bytes.map_or("?".to_string(), size);
                pick[i] = sys::confirm(&format!("Also clean {} ({bytes})? {}.", it.what, it.note));
            }
        }
    } else {
        println!("Not running in a terminal. Re-run with --yes to clean the safe items.");
        return Ok(());
    }
    if !pick.contains(&true) {
        println!("Nothing selected.");
        return Ok(());
    }

    let before = sys::disk().map(|d| d.avail);
    println!();
    for (it, _) in items.iter().zip(&pick).filter(|(_, &p)| p) {
        execute(it);
    }
    if let (Some(before), Some(d)) = (before, sys::disk()) {
        println!(
            "\n{} Freed {}. Now {} free.",
            green("Done."),
            bold(&size(d.avail.saturating_sub(before))),
            size(d.avail)
        );
    }
    Ok(())
}

fn execute(it: &Item) {
    sys::status(&format!("Cleaning {}…", it.what));
    let Some(result) = execute_quiet(it) else { return };
    sys::clear_status();
    match result {
        Ok(msg) => println!("  {} {}{}", green("✓"), pad(&it.id, 17), dim(&msg)),
        Err(msg) => println!("  {} {}{}", red("✗"), pad(&it.id, 17), msg),
    }
}

/// What cleaning `it` does: the folders it removes or the Docker command it runs.
pub fn targets(it: &Item) -> Vec<String> {
    match &it.action {
        Action::Remove(paths) => paths.iter().map(|p| sys::short(p)).collect(),
        Action::Docker(args) => vec![format!("docker {}", args.join(" "))],
        Action::Blocked => Vec::new(),
    }
}

/// Cleans one item without printing. `None` when it is blocked.
pub fn execute_quiet(it: &Item) -> Option<Result<String, String>> {
    let result = match &it.action {
        Action::Docker(args) => match sys::run("docker", args, Duration::from_secs(1800)) {
            Some(out) => Ok(out.lines().rev().find(|l| l.starts_with("Total")).unwrap_or("done").trim().to_string()),
            None => Err("docker command failed".to_string()),
        },
        Action::Remove(paths) => {
            let mut failed = Vec::new();
            for p in paths {
                if let Err(e) = remove(p) {
                    failed.push(format!("{}: {e}", sys::short(p)));
                }
            }
            match failed.first() {
                None => Ok(format!("removed {} item{}", paths.len(), if paths.len() == 1 { "" } else { "s" })),
                Some(first) => Err(format!("{} of {} failed, e.g. {first}", failed.len(), paths.len())),
            }
        }
        Action::Blocked => return None,
    };
    Some(result)
}

/// Deletes a file or folder, first making read-only folders writable
/// (task fixtures are often saved read-only, which makes plain `rm -rf` fail).
pub fn remove(p: &Path) -> std::io::Result<()> {
    let md = fs::symlink_metadata(p)?;
    if !md.is_dir() {
        return fs::remove_file(p);
    }
    if fs::remove_dir_all(p).is_ok() {
        return Ok(());
    }
    make_writable(p);
    fs::remove_dir_all(p)
}

fn make_writable(dir: &Path) {
    let Ok(md) = fs::symlink_metadata(dir) else { return };
    if !md.is_dir() {
        return;
    }
    let mut perm = md.permissions();
    if perm.mode() & 0o700 != 0o700 {
        perm.set_mode(perm.mode() | 0o700);
        let _ = fs::set_permissions(dir, perm);
    }
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                make_writable(&e.path());
            }
        }
    }
}
