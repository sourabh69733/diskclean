//! Clean page for one watched place: lists what is inside, with a tick box per
//! item. Work files go to the Trash; only things that can be rebuilt or
//! downloaded again (and what is already in the Trash) are deleted directly.

use super::explore::to_trash;
use super::*;
use crate::{clean, docker, paths, scan};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;
/// Smaller items are counted but not listed.
const MIN_ITEM: u64 = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Docker,
    /// Handled by a rule of `diskclean clean`, by id.
    Rule(&'static str),
    Ollama,
    Caches,
    Trash,
    Android,
    ClaudeVm,
    Folder,
    /// Too broad to list (the home folder or above).
    Never,
}

#[derive(Clone, Debug, PartialEq)]
enum How {
    /// To the Trash, unless changed within the last `min_age` seconds.
    Trash { path: PathBuf, min_age: i64 },
    Delete(PathBuf),
    /// Planned again right before it runs, so only what still qualifies goes.
    Rule(String),
    Ollama(String),
}

#[derive(Clone, Debug)]
struct Opt {
    name: String,
    bytes: u64,
    newest: i64,
    note: String,
    how: How,
    /// Why it cannot be cleaned now.
    blocked: Option<String>,
    on: bool,
}

#[derive(Default)]
struct Found {
    opts: Vec<Opt>,
    /// Count and size of items too small to list.
    small: (usize, u64),
    err: Option<String>,
}

#[derive(Default)]
struct Outcome {
    text: String,
    failed: Vec<String>,
}

#[derive(Default)]
struct Shared {
    found: Option<Found>,
    /// What is being cleaned now.
    running: Option<String>,
    outcome: Option<Outcome>,
}

pub(super) struct Cleaner {
    label: String,
    path: PathBuf,
    kind: Kind,
    state: Arc<Mutex<Shared>>,
    loading: Arc<AtomicBool>,
    pub confirm: bool,
}

fn kind_of(p: &Path) -> Kind {
    let h = sys::home();
    if h.starts_with(p) || p == h.join("Library") {
        Kind::Never
    } else if p.ends_with("Docker.raw") {
        Kind::Docker
    } else if p == sys::tmpdir() {
        Kind::Rule("tmp-old")
    } else if p == Path::new(&format!("/private/tmp/claude-{}", sys::uid())) {
        Kind::Rule("claude-tmp")
    } else if p == h.join(".ollama/models") {
        Kind::Ollama
    } else if p == h.join("Library/Caches") {
        Kind::Caches
    } else if p == h.join(".Trash") {
        Kind::Trash
    } else if p == h.join("Library/Android") {
        Kind::Android
    } else if p == h.join("Library/Application Support/Claude/vm_bundles") {
        Kind::ClaudeVm
    } else {
        Kind::Folder
    }
}

fn explain(k: Kind) -> &'static str {
    match k {
        Kind::Docker => "Docker cleans these itself. Running containers, the images they use, and volumes are kept.",
        Kind::Rule("tmp-old") => "Only tmp* folders untouched for a day. They are deleted, not moved to the Trash.",
        Kind::Rule(_) => "Only sessions idle for 3+ days. They are deleted, and resuming one later loses its scratch files.",
        Kind::Ollama => "Removes the model. `ollama pull NAME` downloads it again.",
        Kind::Caches => "Deleted directly; apps rebuild or download them again. Caches of open apps and macOS are left alone.",
        Kind::Trash => "Deleted for good. This cannot be undone.",
        Kind::Android => "Moved to the Trash. Android Studio or Gradle downloads a part again if a project needs it.",
        Kind::ClaudeVm => "Moved to the Trash. Cowork sets up its VM again when you next use it; files kept only in the VM would be lost.",
        Kind::Folder => "Moved to the Trash, so you can put things back. Space comes back when you empty the Trash.",
        Kind::Never => "This folder is too broad to clean from here. Use Browse.",
    }
}

fn children(p: &Path) -> std::io::Result<Vec<PathBuf>> {
    Ok(std::fs::read_dir(p)?.flatten().filter(|e| e.file_name() != ".DS_Store").map(|e| e.path()).collect())
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()
}

/// Direct children of `root`; a child listed in `open` (a work folder of its
/// own) is replaced by what is inside it.
fn expand_children(root: &Path, open: &[PathBuf]) -> std::io::Result<Vec<PathBuf>> {
    let mut v = Vec::new();
    for c in children(root)? {
        if open.contains(&c) {
            v.extend(expand_children(&c, open).unwrap_or_default());
        } else {
            v.push(c);
        }
    }
    Ok(v)
}

fn running_apps() -> Vec<String> {
    let out = sys::run("lsappinfo", &["list"], Duration::from_secs(10)).unwrap_or_default();
    parse_bundles(&out)
}

fn parse_bundles(out: &str) -> Vec<String> {
    let mut v: Vec<String> =
        out.split("bundleID=\"").skip(1).filter_map(|s| s.split('"').next()).map(str::to_lowercase).collect();
    v.sort();
    v.dedup();
    v
}

fn claude_open() -> bool {
    running_apps().iter().any(|b| b == "com.anthropic.claudefordesktop")
}

/// Whether a folder in ~/Library/Caches belongs to an app that is open: named
/// after its bundle id ("com.spotify.client.helper") or its last part ("Codex").
fn in_use(cache: &str, running: &[String]) -> bool {
    let c = cache.to_lowercase();
    running.iter().any(|b| {
        c == *b || c.starts_with(&format!("{b}.")) || b.starts_with(&format!("{c}.")) || b.rsplit('.').next() == Some(c.as_str())
    })
}

fn system_cache(name: &str) -> bool {
    name.starts_with("com.apple.") || ["CloudKit", "GeoServices", "PassKit", "FamilyCircle"].contains(&name)
}

/// (name, size) of each model in `ollama list`.
fn parse_ollama(out: &str) -> Vec<(String, u64)> {
    out.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() >= 4).then(|| (f[0].to_string(), docker::parse(&format!("{}{}", f[2], f[3]))))
        })
        .collect()
}

/// Folders of the Android SDK that can go on their own, with a readable name.
fn android_parts(sdk: &Path) -> Vec<(String, PathBuf)> {
    let mut v = Vec::new();
    for part in ["ndk", "build-tools", "platforms", "sources", "cmake"] {
        for c in children(&sdk.join(part)).unwrap_or_default() {
            v.push((format!("{part} {}", file_name(&c)), c));
        }
    }
    for api in children(&sdk.join("system-images")).unwrap_or_default() {
        for flavor in children(&api).unwrap_or_default() {
            for abi in children(&flavor).unwrap_or_default() {
                v.push((format!("emulator image {} {} {}", file_name(&api), file_name(&flavor), file_name(&abi)), abi));
            }
        }
    }
    v
}

/// (device, system image folder) for every emulator device.
fn emulators(sdk: &Path) -> Vec<(String, PathBuf)> {
    children(&sys::home().join(".android/avd"))
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "avd"))
        .filter_map(|p| {
            let ini = std::fs::read_to_string(p.join("config.ini")).ok()?;
            let dir = ini.lines().find_map(|l| l.strip_prefix("image.sysdir.1")?.trim_start().strip_prefix('='))?;
            Some((file_name(&p).trim_end_matches(".avd").to_string(), sdk.join(dir.trim().trim_end_matches('/'))))
        })
        .collect()
}

/// One option per path, measured; small ones only counted.
fn measured(items: Vec<(String, PathBuf)>, make: impl Fn(&Path, &scan::Stat) -> (How, String, Option<String>)) -> Found {
    let list: Vec<PathBuf> = items.iter().map(|i| i.1.clone()).collect();
    let stats = scan::measure_with(&list, 4, true);
    let mut f = Found::default();
    for ((name, path), st) in items.into_iter().zip(&stats) {
        if st.bytes < MIN_ITEM {
            f.small.0 += 1;
            f.small.1 += st.bytes;
            continue;
        }
        let (how, note, blocked) = make(&path, st);
        f.opts.push(Opt { name, bytes: st.bytes, newest: st.newest, note, how, blocked, on: false });
    }
    f
}

fn find(kind: Kind, root: &Path) -> Found {
    let fail = |e: String| Found { err: Some(e), ..Found::default() };
    let unreadable = |e: std::io::Error| {
        fail(format!("Cannot read {}: {e}. Use Finder, or allow diskclean in System Settings > Privacy & Security > Full Disk Access.", sys::short(root)))
    };
    let now = sys::now();
    let mut f = match kind {
        Kind::Never => Found::default(),
        Kind::Docker | Kind::Rule(_) => {
            let (dk, ids) = match kind {
                Kind::Rule(id) => (None, vec![id]),
                _ => match docker::usage() {
                    Some(d) => (Some(d), vec!["docker-cache", "docker-dangling", "docker-images"]),
                    None => return fail("Docker is not running. Start it to clean its disk.".into()),
                },
            };
            let opts = clean::plan_only(24, None, dk.as_deref(), &ids)
                .into_iter()
                .map(|i| Opt { name: i.what, bytes: i.bytes.unwrap_or(0), newest: 0, note: i.note, how: How::Rule(i.id), blocked: None, on: false })
                .collect();
            Found { opts, ..Found::default() }
        }
        Kind::Ollama => {
            let Some(out) = sys::run("ollama", &["list"], Duration::from_secs(20)) else {
                return fail("Ollama did not answer. Open the Ollama app, then try again.".into());
            };
            let opts = parse_ollama(&out)
                .into_iter()
                .map(|(n, b)| Opt { name: n.clone(), bytes: b, newest: 0, note: "can be downloaded again".into(), how: How::Ollama(n), blocked: None, on: false })
                .collect();
            Found { opts, ..Found::default() }
        }
        Kind::Caches => {
            // ~/Library/Caches/Google holds one folder per Google app.
            let list = match expand_children(root, &[root.join("Google")]) {
                Ok(l) => l,
                Err(e) => return unreadable(e),
            };
            let apps = running_apps();
            let items = list.into_iter().filter(|p| !system_cache(&file_name(p))).map(|p| (file_name(&p), p)).collect();
            measured(items, |p, _| {
                let busy = in_use(&file_name(p), &apps).then(|| "app is open; quit it first".to_string());
                (How::Delete(p.to_path_buf()), "rebuilt when needed".into(), busy)
            })
        }
        Kind::Trash => {
            let list = match children(root) {
                Ok(l) => l,
                Err(e) => return unreadable(e),
            };
            measured(list.into_iter().map(|p| (file_name(&p), p)).collect(), |p, _| (How::Delete(p.to_path_buf()), "deleted for good".into(), None))
        }
        Kind::Android => {
            let sdk = root.join("sdk");
            let devices = emulators(&sdk);
            let emulating = sys::run("pgrep", &["-f", "qemu-system"], Duration::from_secs(5)).is_some();
            measured(android_parts(&sdk), |p, _| {
                let user = devices.iter().find(|(_, d)| d == p).map(|(n, _)| format!("used by emulator {n}; delete that device in Android Studio first"));
                let busy = (emulating && p.starts_with(sdk.join("system-images"))).then(|| "an emulator is running".to_string());
                (How::Trash { path: p.to_path_buf(), min_age: 0 }, "downloaded again if needed".into(), busy.or(user))
            })
        }
        Kind::ClaudeVm => {
            let list = match children(root) {
                Ok(l) => l,
                Err(e) => return unreadable(e),
            };
            let open = claude_open().then(|| "quit the Claude app first".to_string());
            measured(list.into_iter().map(|p| (file_name(&p), p)).collect(), |p, _| {
                (How::Trash { path: p.to_path_buf(), min_age: 0 }, "Cowork's VM".into(), open.clone())
            })
        }
        Kind::Folder => {
            let roots = paths::stale_roots();
            let list = match expand_children(root, &roots) {
                Ok(l) => l,
                Err(e) => return unreadable(e),
            };
            // Other watched or work folders deeper inside must not go with a parent.
            let keep: Vec<PathBuf> = roots.into_iter().chain(paths::spots().into_iter().map(|s| s.path)).collect();
            let rule = paths::folder_rules().into_iter().find(|r| r.dir == root);
            let min_age = rule.as_ref().map_or(DAY, |r| (r.days as i64 * DAY).max(DAY));
            let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).display().to_string();
            measured(list.into_iter().map(|p| (rel(&p), p)).collect(), |p, st| {
                let mut note = rule.as_ref().and_then(|r| r.note.clone()).unwrap_or_default();
                if p.join(".git").exists() {
                    note = "git repo: check for unpushed work".into();
                }
                let blocked = if keep.iter().any(|k| k.starts_with(p)) {
                    Some("holds another watched folder".into())
                } else {
                    (now - st.newest < min_age).then(|| recent(min_age))
                };
                (How::Trash { path: p.to_path_buf(), min_age }, note, blocked)
            })
        }
    };
    f.opts.sort_by(|a, b| a.blocked.is_some().cmp(&b.blocked.is_some()).then(b.bytes.cmp(&a.bytes)));
    f
}

fn recent(min_age: i64) -> String {
    if min_age <= DAY {
        format!("changed in the last {} hours", min_age / HOUR)
    } else {
        format!("changed in the last {} days", min_age / DAY)
    }
}

/// Cleans one item, checking again that it is still safe to. Returns bytes freed or moved.
fn clean_one(o: &Opt, root: &Path) -> Result<u64, String> {
    let inside = |p: &Path| {
        if p.starts_with(root) && p != root { Ok(()) } else { Err("not inside this place".to_string()) }
    };
    match &o.how {
        How::Trash { path, min_age } => {
            inside(path)?;
            if *min_age > 0 && sys::now() - scan::measure_with(&[path.clone()], 4, false)[0].newest < *min_age {
                return Err(format!("skipped: {}", recent(*min_age)));
            }
            if kind_of(root) == Kind::ClaudeVm && claude_open() {
                return Err("skipped: the Claude app is open".into());
            }
            to_trash(path).map(|_| o.bytes)
        }
        How::Delete(path) => {
            inside(path)?;
            if kind_of(root) == Kind::Caches && in_use(&file_name(path), &running_apps()) {
                return Err("skipped: the app was opened".into());
            }
            clean::remove(path).map(|_| o.bytes).map_err(|e| e.to_string())
        }
        How::Rule(id) => {
            let dk = id.starts_with("docker").then(docker::usage).flatten();
            let items = clean::plan_only(24, None, dk.as_deref(), &[id]);
            let Some(item) = items.first() else { return Ok(0) };
            clean::execute_quiet(item).unwrap_or_else(|| Err(item.note.clone())).map(|_| item.bytes.unwrap_or(0))
        }
        How::Ollama(name) => {
            sys::run("ollama", &["rm", name], Duration::from_secs(60)).map(|_| o.bytes).ok_or_else(|| "ollama rm failed".into())
        }
    }
}

fn goes_to_trash(o: &Opt) -> bool {
    matches!(o.how, How::Trash { .. })
}

impl Cleaner {
    pub fn open(label: &str, path: PathBuf) -> Cleaner {
        Cleaner {
            label: label.to_string(),
            kind: kind_of(&path),
            path,
            state: Arc::default(),
            loading: Arc::default(),
            confirm: false,
        }
    }

    fn load(&self) {
        if self.loading.swap(true, Relaxed) {
            return;
        }
        let (kind, path, st, l) = (self.kind, self.path.clone(), Arc::clone(&self.state), Arc::clone(&self.loading));
        std::thread::spawn(move || {
            let f = find(kind, &path);
            st.lock().unwrap().found = Some(f);
            l.store(false, Relaxed);
        });
    }

    /// Cleans the ticked items in the background, then updates the Disk view's sizes.
    fn run(&self, slow: &Arc<Mutex<Slow>>, ctx: &egui::Context) {
        let picked: Vec<Opt> = {
            let mut s = self.state.lock().unwrap();
            if s.running.is_some() {
                return;
            }
            let v = s.found.as_ref().map(|f| f.opts.iter().filter(|o| o.on && o.blocked.is_none()).cloned().collect()).unwrap_or_default();
            s.running = Some(String::new());
            s.outcome = None;
            v
        };
        let (st, slow, root, ctx) = (Arc::clone(&self.state), Arc::clone(slow), self.path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let (mut freed, mut trashed, mut done, mut failed) = (0u64, 0u64, HashSet::new(), Vec::new());
            for (i, o) in picked.iter().enumerate() {
                st.lock().unwrap().running = Some(format!("{} of {}: {}", i + 1, picked.len(), o.name));
                ctx.request_repaint();
                match clean_one(o, &root) {
                    Ok(b) => {
                        if goes_to_trash(o) { trashed += b } else { freed += b }
                        done.insert(o.name.clone());
                    }
                    Err(e) => failed.push(format!("{}: {e}", o.name)),
                }
            }
            monitor::spot_cleaned(&slow, &root, freed + trashed, trashed);
            let n = done.len();
            let items = if n == 1 { "item" } else { "items" };
            let text = if trashed > 0 {
                format!("Moved {n} {items} ({}) to the Trash. Empty the Trash to get the space back.", size(trashed))
            } else {
                format!("Cleaned {n} {items}, {}.", size(freed))
            };
            let mut s = st.lock().unwrap();
            if let Some(f) = s.found.as_mut() {
                f.opts.retain(|o| !done.contains(&o.name));
                f.opts.iter_mut().for_each(|o| o.on = false);
            }
            s.outcome = Some(Outcome { text, failed });
            s.running = None;
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(how: How) -> Opt {
        Opt { name: "x".into(), bytes: 5, newest: 0, note: String::new(), how, blocked: None, on: true }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("diskclean-cleaner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn open_apps_keep_their_caches() {
        let run = parse_bundles("x bundleID=\"com.spotify.client\"\n y bundleID=\"com.openai.codex\"\n bundleID=\"com.google.Chrome\" bundleID=\"com.anthropic.claudefordesktop\"");
        assert_eq!(run.len(), 4);
        for c in ["com.spotify.client", "Codex", "Chrome", "com.anthropic.claudefordesktop.ShipIt"] {
            assert!(in_use(c, &run), "{c}");
        }
        for c in ["node-gyp", "ru.keepcoder.Telegram", "com.spotify.clientele"] {
            assert!(!in_use(c, &run), "{c}");
        }
        assert!(system_cache("com.apple.helpd") && !system_cache("pip"));
    }

    #[test]
    fn ollama_list_is_read() {
        let v = parse_ollama("NAME  ID  SIZE  MODIFIED\nqwen2.5:1.5b  65ec  986 MB  7 months ago\nllama3.2:3b  a80c  2.0 GB  7 months ago\n");
        assert_eq!(v, vec![("qwen2.5:1.5b".into(), 986_000_000), ("llama3.2:3b".into(), 2_000_000_000)]);
    }

    #[test]
    fn places_get_the_right_cleaner() {
        let h = sys::home();
        assert_eq!(kind_of(&h), Kind::Never);
        assert_eq!(kind_of(Path::new("/")), Kind::Never);
        assert_eq!(kind_of(&h.join("Library/Caches")), Kind::Caches);
        assert_eq!(kind_of(&h.join("Downloads")), Kind::Folder);
        assert_eq!(kind_of(&h.join(".Trash")), Kind::Trash);
    }

    #[test]
    fn nested_work_folders_are_opened() {
        let d = scratch("nest");
        std::fs::create_dir_all(d.join("auto/job1")).unwrap();
        std::fs::create_dir_all(d.join("plain/inner")).unwrap();
        let mut v = expand_children(&d, &[d.join("auto")]).unwrap();
        v.sort();
        assert_eq!(v, vec![d.join("auto/job1"), d.join("plain")]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn recent_and_outside_items_are_refused() {
        let d = scratch("guard");
        let f = d.join("new.bin");
        std::fs::write(&f, "data").unwrap();
        // Written just now: the last check before the Trash refuses it.
        assert!(clean_one(&opt(How::Trash { path: f.clone(), min_age: DAY }), &d).unwrap_err().contains("last 24 hours"));
        assert!(f.exists());
        // The place itself, or anything outside it, is never removed.
        assert!(clean_one(&opt(How::Delete(d.clone())), &d).is_err());
        assert!(clean_one(&opt(How::Delete(f.clone())), &d.join("other")).is_err());
        assert!(f.exists());
        assert_eq!(clean_one(&opt(How::Delete(f.clone())), &d), Ok(5));
        assert!(!f.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_ticked_items_are_cleaned() {
        let d = scratch("run");
        let mut opts = Vec::new();
        for (n, on, locked) in [("a", true, false), ("b", false, false), ("c", true, true)] {
            std::fs::write(d.join(n), "data").unwrap();
            opts.push(Opt { name: n.into(), bytes: 100, on, blocked: locked.then(|| "locked".into()), ..opt(How::Delete(d.join(n))) });
        }
        let cl = Cleaner::open("t", d.clone());
        cl.state.lock().unwrap().found = Some(Found { opts, ..Found::default() });
        let spot = monitor::SpotSize { path: d.display().to_string(), bytes: 300, ..Default::default() };
        let slow = Arc::new(Mutex::new(Slow { spots: vec![spot], ..Default::default() }));
        cl.run(&slow, &egui::Context::default());
        for _ in 0..200 {
            if cl.state.lock().unwrap().running.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let st = cl.state.lock().unwrap();
        assert!(st.outcome.as_ref().unwrap().text.starts_with("Cleaned 1 item"));
        assert_eq!(st.found.as_ref().unwrap().opts.len(), 2);
        assert!(!d.join("a").exists() && d.join("b").exists() && d.join("c").exists());
        assert_eq!(slow.lock().unwrap().spots[0].bytes, 200);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Prints what each watched place offers. Read-only; run by hand:
    /// cargo test --release -- --ignored --nocapture list_real_places
    #[test]
    #[ignore]
    fn list_real_places() {
        extend_path();
        for sp in paths::spots() {
            let t = Instant::now();
            let k = kind_of(&sp.path);
            let f = find(k, &sp.path);
            let sum = |b: bool| f.opts.iter().filter(|o| o.blocked.is_some() == b).map(|o| o.bytes).sum::<u64>();
            println!("\n== {} {k:?}: {} items, {} open, {} locked, small {:?}, err {:?}, {:.1}s", sp.label, f.opts.len(), size(sum(false)), size(sum(true)), f.small, f.err, t.elapsed().as_secs_f32());
            let locked = f.opts.iter().filter(|o| o.blocked.is_some()).take(5);
            for o in f.opts.iter().filter(|o| o.blocked.is_none()).take(5).chain(locked) {
                println!("  {:>9}  {}  [{}] {}", size(o.bytes), o.name, o.note, o.blocked.as_deref().map_or(String::new(), |b| format!("LOCKED: {b}")));
            }
        }
    }
}
