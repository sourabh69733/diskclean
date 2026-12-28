//! Who is behind the heat. An app name says little: ten test browsers that a
//! script opens look like your own browser. So every process is kept with the
//! one that started it, also after that one has quit, and its energy counts
//! for the job at the top: "node play.js, Claude session in website".
//! No system calls in here: `trace` brings the facts.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

/// What a process is, as far as it matters for the question who started what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Only runs something else: shells, `timeout`, `env`.
    Wrapper,
    /// An AI agent at work in a folder.
    Session,
    /// A browser that a program controls: nobody looks at it.
    TestBrowser,
    /// Part of macOS.
    System,
    /// An app with a window or menu, or one of its helpers.
    App,
    Program,
}

const WRAPPERS: [&str; 22] = [
    "sh", "bash", "zsh", "fish", "dash", "login", "timeout", "gtimeout", "env", "nice", "nohup", "xargs", "time", "sudo", "disclaimer", "caffeinate", "script", "tee", "npx", "setsid", "stdbuf",
    "arch",
];
const RUNNERS: [&str; 9] = ["node", "python", "ruby", "perl", "deno", "bun", "java", "php", "osascript"];
/// Their first words say what they do.
const TOOLS: [&str; 16] = ["npm", "pnpm", "yarn", "cargo", "make", "go", "git", "docker", "next", "vite", "gradle", "mvn", "brew", "pip", "uv", "swift"];
const BROWSERS: [&str; 6] = ["Google Chrome", "Chromium", "Microsoft Edge", "Brave Browser", "firefox", "Firefox"];

fn base(p: &str) -> &str {
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p)
}

/// A word that is safe to show and store: a command or a file, no values.
fn plain(w: &str) -> bool {
    !w.is_empty() && w.len() <= 40 && !w.starts_with('-') && w.chars().all(|c| c.is_alphanumeric() || ":_.-@".contains(c))
}

/// The script an interpreter runs.
fn script(words: &[String]) -> Option<String> {
    let mut it = words.iter().skip(1);
    while let Some(w) = it.next() {
        match w.as_str() {
            "-e" | "-c" | "-p" | "--eval" | "--print" => return Some("(code in the command)".into()),
            "-m" => return it.next().filter(|m| plain(m)).map(|m| format!("-m {m}")),
            "-r" | "--require" | "--import" | "--loader" | "-W" | "-X" | "-jar" | "-cp" => {
                let next = it.next();
                if w == "-jar" {
                    return next.map(|n| base(n).to_string());
                }
            }
            w if w.starts_with('-') => {}
            w => {
                let file = base(w);
                let stem = file.split('.').next().unwrap_or(file);
                // "cli.js" is everywhere; its folder has the name.
                let dull = ["index", "cli", "main", "__main__", "bin", "run", "server"].contains(&stem);
                let folder = w.trim_end_matches(file).split('/').rfind(|d| !["", "dist", "bin", "lib", "src", "build", ".", "..", ".bin"].contains(d));
                return Some(match folder.filter(|_| dull) {
                    Some(d) => format!("{d}/{file}"),
                    None => file.to_string(),
                });
            }
        }
    }
    None
}

/// Kind and short label of a program from its file and the words it was
/// started with. Never the values of options: they may be secret.
pub fn label(path: &str, words: &[String], app: &str) -> (Kind, String) {
    let first = words.first().map_or("", |w| w.as_str());
    let file = base(path);
    // A program that is a link keeps the name it was called by.
    let called = Some(base(first.split(' ').next().unwrap_or(""))).filter(|n| !n.is_empty()).unwrap_or(file).trim_start_matches('-');
    if file == "claude" || called == "claude" && !path.contains("/Claude.app/") {
        return (Kind::Session, "Claude session".into());
    }
    if file == "codex" || called == "codex" {
        return (Kind::Session, "Codex session".into());
    }
    // A shell with a script of its own is more than a wrapper.
    if ["sh", "bash", "zsh", "dash", "fish"].contains(&file) {
        if let Some(s) = words.get(1).filter(|w| !w.starts_with('-') && !w.contains(char::is_whitespace)) {
            return (Kind::Program, format!("{file} {}", base(s)));
        }
    }
    if WRAPPERS.contains(&file) || WRAPPERS.contains(&called) {
        return (Kind::Wrapper, called.to_string());
    }
    if BROWSERS.iter().any(|b| file.starts_with(b)) {
        let has = |f: &str| words.iter().any(|w| w.starts_with(f));
        let helper = file.contains("Helper") || has("--type=");
        let hidden = file.contains("for Testing") || has("--headless") || has("--remote-debugging-p") && has("--user-data-dir=");
        if hidden && !helper {
            return (Kind::TestBrowser, format!("test {}", if file.starts_with("Google Chrome") { "Chrome" } else { file }));
        }
        return (Kind::App, app.to_string());
    }
    let in_app = path.contains(".app/");
    if path.starts_with("/System/") && !path.starts_with("/System/Applications/") || !in_app && ["/usr/libexec/", "/usr/sbin/", "/sbin/", "/Library/Apple/"].iter().any(|p| path.starts_with(p)) {
        // Apple's own Python lives there too.
        if !file.to_lowercase().starts_with("python") {
            return (Kind::System, file.to_string());
        }
    }
    let runner = RUNNERS.iter().find(|r| file.to_lowercase().starts_with(**r));
    // npm and others put what they do into one word: "npm run build".
    if first.contains(' ') && !first.starts_with('/') {
        let t: Vec<&str> = first.split_whitespace().take_while(|w| plain(w)).take(4).collect();
        if !t.is_empty() {
            return (Kind::Program, t.join(" "));
        }
    }
    let tool = |name: &str, words: &[String]| {
        let t: Vec<&str> = words.iter().map(String::as_str).take_while(|w| plain(w)).take(if name == "git" { 1 } else { 2 }).collect();
        format!("{name} {}", t.join(" ")).trim().to_string()
    };
    if let Some(r) = runner {
        // "node /x/bin/npm run build", before npm gives itself a better name.
        if let Some(t) = words.get(1).map(|w| base(w).trim_end_matches(".js").trim_end_matches("-cli")).filter(|t| TOOLS.contains(t) || *t == "npx") {
            return (Kind::Program, tool(t, &words[2..]));
        }
        return (Kind::Program, script(words).map_or(r.to_string(), |s| format!("{r} {s}")));
    }
    if TOOLS.contains(&called) {
        return (Kind::Program, tool(called, words.get(1..).unwrap_or_default()));
    }
    if in_app {
        return (Kind::App, app.to_string());
    }
    (Kind::Program, if called.is_empty() { app.to_string() } else { called.to_string() })
}

/// What `trace` finds out about a process.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub pid: u32,
    pub parent: u32,
    pub group: u32,
    pub start: (i64, i32),
    pub path: String,
    pub words: Vec<String>,
    pub app: String,
    pub folder: String,
    /// The AI session whose command it is, by its own word.
    pub session: Option<u32>,
    /// macOS started it as a background service.
    pub service: bool,
    /// CPU seconds so far: its own, and of all it started that has quit.
    pub cpu: f64,
    pub kids: f64,
}

/// Who the energy of a process counts for.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cause {
    /// An app, "Claude session", "macOS", or `QUIT`.
    pub owner: String,
    /// What it had running. Empty: the owner itself.
    pub job: String,
    /// Name of the folder it works in, if it is a job or session.
    pub folder: String,
}

/// Owner when nobody knows who started it.
pub const QUIT: &str = "Something that has quit";
pub const SERVICE: &str = "Background service";
pub const MACOS: &str = "macOS";

impl Cause {
    /// "node play.js, Claude session in website".
    pub fn text(&self) -> String {
        let at = |s: &str| if self.folder.is_empty() { s.to_string() } else { format!("{s} in {}", self.folder) };
        match self.job.as_str() {
            "" => at(&self.owner),
            j if self.owner == QUIT => at(j),
            j if self.owner == SERVICE => format!("{j}, background service"),
            j => format!("{j}, {}", at(&self.owner)),
        }
    }
}

struct Node {
    pid: u32,
    start: (i64, i32),
    parent: Option<u64>,
    kind: Kind,
    label: String,
    app: String,
    folder: String,
    service: bool,
    /// Name and folder of the AI session that ran it.
    agent: Option<(String, String)>,
    alive: bool,
    /// Since when nobody who started it is left.
    left: Option<f64>,
    /// CPU seconds that were counted for it and what it started.
    counted: f64,
    /// CPU seconds of children that quit, counted before they did.
    credit: f64,
    kids: Option<f64>,
    mem: u64,
    /// Cores in the last look, and since when it uses a whole one.
    cores: f32,
    hot: Option<f64>,
    cause: Option<Cause>,
}

/// Sums of one cause over some time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    pub joules: f64,
    /// The part of it that is an estimate.
    pub guess: f64,
    /// Seconds of CPU.
    pub secs: f64,
    /// Programs started, and how many of them were test browsers.
    pub starts: u32,
    pub browsers: u32,
    /// Most memory at one time.
    pub mem: u64,
}

impl Tally {
    pub fn add(&mut self, o: &Tally) {
        self.joules += o.joules;
        self.guess += o.guess;
        self.secs += o.secs;
        self.starts += o.starts;
        self.browsers += o.browsers;
        self.mem = self.mem.max(o.mem);
    }
}

pub type Tallies = HashMap<Cause, Tally>;

/// A process, safe against its number being used again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Id {
    pub pid: u32,
    pub start: (i64, i32),
}

/// One cause as it is now.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Now {
    pub cause: Cause,
    pub watts: f32,
    pub guess: f32,
    pub cores: f32,
    pub mem: u64,
    pub procs: u32,
    pub test_browsers: u32,
    /// In the last ten minutes.
    pub starts: u32,
    pub browser_starts: u32,
    /// All processes of this job, to stop it. Empty for apps, sessions and macOS.
    pub stop: Vec<Id>,
    /// All its processes, to look at them.
    #[serde(default)]
    pub ids: Vec<Id>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sort {
    /// Runs on though everything that started it has quit.
    Left,
    /// The same thing started again and again.
    Again,
    /// A whole core for a long time.
    Stuck,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub sort: Sort,
    pub text: String,
    pub detail: String,
    pub cores: f32,
    pub mem: u64,
    pub stop: Vec<Id>,
}

/// What the tracer tells whoever asks.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Report {
    /// Unix time, and when the tracer started.
    pub time: i64,
    pub since: i64,
    pub now: Vec<Now>,
    pub findings: Vec<Finding>,
    /// Not in the file yet: seconds, and the sums.
    pub part: (f64, Vec<(Cause, Tally)>),
}

/// Watts are the average of this many looks: one alone jumps a lot.
const LOOKS: usize = 3;
const AGAIN_SECS: f64 = 600.0;
const LEFT_SECS: f64 = 180.0;
const LEFT_BUSY_SECS: f64 = 600.0;
const STUCK_SECS: f64 = 600.0;

#[derive(Default)]
pub struct Tree {
    nodes: HashMap<u64, Node>,
    /// Living processes only.
    here: HashMap<u32, u64>,
    next: u64,
    /// The last looks: seconds and sums.
    looks: VecDeque<(f64, Tallies)>,
    /// Starts of the last ten minutes, by time.
    starts: VecDeque<(f64, Cause, bool)>,
    part: (f64, Tallies),
}

/// Use of one process since the last look.
#[derive(Clone, Copy, Debug, Default)]
pub struct Use {
    pub joules: f64,
    pub guess: bool,
    pub secs: f64,
    /// CPU seconds so far of all it started that has quit. None: not known.
    pub kids: Option<f64>,
    pub mem: u64,
}

impl Tree {
    pub fn knows(&self, pid: u32, start: (i64, i32)) -> bool {
        self.here.get(&pid).is_some_and(|i| self.nodes[i].start == start)
    }

    pub fn has(&self, pid: u32) -> bool {
        self.here.contains_key(&pid)
    }

    pub fn pids(&self) -> Vec<u32> {
        self.here.keys().copied().collect()
    }

    /// A process that is there. `new`: it started just now.
    pub fn add(&mut self, f: Facts, now: f64, new: bool) {
        if self.here.contains_key(&f.pid) {
            self.quit(f.pid, now);
        }
        let (kind, label) = label(&f.path, &f.words, &f.app);
        let id = self.next;
        self.next += 1;
        let agent = f.session.filter(|_| !matches!(kind, Kind::App | Kind::System | Kind::Session)).map(|s| match self.here.get(&s).map(|i| &self.nodes[i]) {
            Some(n) if n.kind == Kind::Session => (n.label.clone(), n.folder.clone()),
            _ => ("Claude session".to_string(), base(&f.folder).to_string()),
        });
        let mut parent = self.here.get(&f.parent).copied().filter(|_| f.parent > 1);
        let mut left = None;
        if parent.is_none() && !f.service {
            // Its parent quit before we looked. The first of its group started it, or something near that.
            let head = self.here.get(&f.group).copied().filter(|_| f.group > 1 && f.group != f.pid);
            if head.is_some() {
                parent = head;
            } else if kind == Kind::TestBrowser || f.group != f.pid && f.group > 1 && !matches!(kind, Kind::System | Kind::App) {
                left = Some(if new { now } else { f64::MIN });
            }
        }
        self.nodes.insert(
            id,
            Node {
                pid: f.pid,
                start: f.start,
                parent,
                kind,
                label,
                app: f.app,
                folder: f.folder,
                service: f.service,
                agent: agent.clone(),
                alive: true,
                left,
                // What it used before counts as known, or its end would look like a burst.
                counted: if new { 0.0 } else { f.cpu + f.kids },
                credit: 0.0,
                kids: Some(if new { 0.0 } else { f.kids }),
                mem: 0,
                cores: 0.0,
                hot: None,
                cause: None,
            },
        );
        self.here.insert(f.pid, id);
        // Apple's shells do not tell; what they started does.
        if agent.is_some() {
            let top = *self.chain(id).last().unwrap();
            let n = self.nodes.get_mut(&top).unwrap();
            if n.agent.is_none() && matches!(n.kind, Kind::Wrapper | Kind::Program | Kind::TestBrowser) && !n.service {
                n.agent = agent;
                self.nodes.values_mut().for_each(|n| n.cause = None);
            }
        }
        if new {
            let cause = self.cause(id);
            self.started(cause, now, kind == Kind::TestBrowser);
        }
    }

    fn started(&mut self, cause: Cause, now: f64, browser: bool) {
        let t = self.part.1.entry(cause.clone()).or_default();
        t.starts += 1;
        t.browsers += browser as u32;
        self.starts.push_back((now, cause, browser));
        // A storm: the oldest are the least news.
        if self.starts.len() > 20_000 {
            self.starts.pop_front();
        }
    }

    /// `pid` started something that was gone before we could look.
    pub fn blink(&mut self, pid: u32, now: f64) {
        if let Some(id) = self.here.get(&pid).copied() {
            let c = self.cause(id);
            self.started(c, now, false);
        }
    }

    /// The process has loaded another program.
    pub fn exec(&mut self, f: Facts, now: f64) {
        let Some(id) = self.here.get(&f.pid).copied() else { return self.add(f, now, true) };
        let (kind, label) = label(&f.path, &f.words, &f.app);
        let n = self.nodes.get_mut(&id).unwrap();
        let was = n.kind;
        (n.kind, n.label, n.app, n.folder, n.cause) = (kind, label, f.app, f.folder, None);
        for k in self.nodes.values_mut().filter(|k| k.parent == Some(id)) {
            k.cause = None;
        }
        if kind == Kind::TestBrowser && was != kind {
            // It was counted as a start when it was still a copy of its parent.
            let c = self.cause(id);
            self.part.1.entry(c.clone()).or_default().browsers += 1;
            self.starts.push_back((now, c, true));
        }
    }

    pub fn quit(&mut self, pid: u32, now: f64) {
        let Some(id) = self.here.remove(&pid) else { return };
        let (parent, counted) = {
            let n = self.nodes.get_mut(&id).unwrap();
            (n.alive, n.mem, n.cores) = (false, 0, 0.0);
            (n.parent, n.counted)
        };
        if let Some(p) = parent.and_then(|p| self.nodes.get_mut(&p)) {
            p.credit += counted;
        }
        for n in self.nodes.values_mut().filter(|n| n.alive && n.parent == Some(id) && n.left.is_none()) {
            n.left = Some(now);
        }
    }

    /// From a process up to the first one we know.
    fn chain(&self, id: u64) -> Vec<u64> {
        let mut v = vec![id];
        while let Some(p) = self.nodes[&v[v.len() - 1]].parent.filter(|p| self.nodes.contains_key(p) && v.len() < 60) {
            v.push(p);
        }
        v
    }

    #[cfg(test)]
    pub fn names_up(&self, pid: u32) -> Vec<String> {
        self.here.get(&pid).map_or(Vec::new(), |i| self.chain(*i).iter().map(|i| self.nodes[i].label.clone()).collect())
    }

    fn cause(&mut self, id: u64) -> Cause {
        if let Some(c) = &self.nodes[&id].cause {
            return c.clone();
        }
        let c = self.find(id).0;
        self.nodes.get_mut(&id).unwrap().cause = Some(c.clone());
        c
    }

    /// The cause, and the process at the top of its job.
    fn find(&self, id: u64) -> (Cause, Option<u64>) {
        let chain = self.chain(id);
        let n = |i: usize| &self.nodes[&chain[i]];
        let top = chain.len() - 1;
        let session = (0..=top).find(|i| n(*i).kind == Kind::Session);
        let (owner, folder, from) = match session {
            Some(s) => (n(s).label.clone(), n(s).folder.clone(), s),
            None if n(top).agent.is_some() => {
                let (name, folder) = n(top).agent.clone().unwrap();
                (name, folder, top + 1)
            }
            None => match n(top).kind {
                Kind::System => (MACOS.to_string(), String::new(), top + 1),
                Kind::App => (n(top).app.clone(), String::new(), top),
                _ if n(top).service => (SERVICE.to_string(), String::new(), top + 1),
                _ => (QUIT.to_string(), String::new(), top + 1),
            },
        };
        // Downwards: the first that does something itself.
        let at = (0..from).rev().find(|i| n(*i).kind != Kind::Wrapper && !(n(*i).kind == Kind::App && n(*i).app == owner));
        // Everything between was only there to run something.
        let at = at.or((from > top && top + 1 == from).then_some(top));
        let Some(at) = at else {
            let job = if from > 0 && (0..from).any(|i| n(i).kind == Kind::Wrapper) { "shell commands".to_string() } else { String::new() };
            return (Cause { owner, job, folder }, None);
        };
        let job = n(at);
        // Started by hand in a terminal: the folder says which project.
        let folder = if session.is_none() && n(top).agent.is_none() && !matches!(job.kind, Kind::System | Kind::App) && owner != MACOS && owner != SERVICE { base(&job.folder).to_string() } else { folder };
        (Cause { owner, job: job.label.clone(), folder }, Some(chain[at]))
    }

    /// Books what every process used in the last `secs`.
    pub fn look(&mut self, used: &HashMap<u32, Use>, secs: f64, now: f64) {
        let mut sums = Tallies::new();
        let mut mem: HashMap<Cause, u64> = HashMap::new();
        // What a second of CPU takes, for programs that quit between two looks.
        let (j, s) = used.values().filter(|u| !u.guess).fold((0.0, 0.0), |a, u| (a.0 + u.joules, a.1 + u.secs));
        let per_sec = if s > 0.05 { (j / s).clamp(0.0, 10.0) } else { 1.0 };
        for (pid, u) in used {
            let Some(id) = self.here.get(pid).copied() else { continue };
            let cause = self.cause(id);
            let n = self.nodes.get_mut(&id).unwrap();
            let mut t = Tally { joules: u.joules, guess: if u.guess { u.joules } else { 0.0 }, secs: u.secs, ..Tally::default() };
            if let (Some(new), Some(old)) = (u.kids, n.kids) {
                let gone = (new - old).max(0.0);
                let known = gone.min(n.credit);
                n.credit -= known;
                t.secs += gone - known;
                t.joules += (gone - known) * per_sec;
                n.counted += gone;
            } else if u.kids.is_some() {
                n.credit = 0.0;
            }
            n.kids = u.kids;
            n.counted += u.secs;
            n.mem = u.mem;
            n.cores = (u.secs / secs.max(0.1)) as f32;
            n.hot = if n.cores >= 0.85 { n.hot.or(Some(now)) } else { None };
            *mem.entry(cause.clone()).or_default() += u.mem;
            sums.entry(cause).or_default().add(&t);
        }
        for (c, m) in mem {
            sums.get_mut(&c).unwrap().mem = m;
        }
        for (c, t) in &sums {
            self.part.1.entry(c.clone()).or_default().add(t);
        }
        self.part.0 += secs;
        self.looks.push_back((secs, sums));
        if self.looks.len() > LOOKS {
            self.looks.pop_front();
        }
        while self.starts.front().is_some_and(|s| now - s.0 > AGAIN_SECS) {
            self.starts.pop_front();
        }
        self.forget();
    }

    /// Drops those that quit and have nothing running any more.
    fn forget(&mut self) {
        let mut keep: HashSet<u64> = HashSet::new();
        for id in self.here.values() {
            let mut at = Some(*id);
            while let Some(i) = at.filter(|i| keep.insert(*i)) {
                at = self.nodes.get(&i).and_then(|n| n.parent);
            }
        }
        self.nodes.retain(|i, _| keep.contains(i));
    }

    /// Hands over the sums since the last call.
    pub fn take(&mut self) -> (f64, Tallies) {
        std::mem::take(&mut self.part)
    }

    pub fn report(&mut self, now: f64) -> Report {
        let ids: Vec<u64> = self.here.values().copied().collect();
        let mut by: HashMap<Cause, Now> = HashMap::new();
        let mut stop: HashMap<Cause, Vec<u64>> = HashMap::new();
        let mut every: HashMap<Cause, Vec<u64>> = HashMap::new();
        let secs: f64 = self.looks.iter().map(|l| l.0).sum::<f64>().max(0.1);
        for id in &ids {
            let c = self.cause(*id);
            let n = &self.nodes[id];
            let e = by.entry(c.clone()).or_default();
            e.procs += 1;
            e.mem += n.mem;
            e.test_browsers += (n.kind == Kind::TestBrowser) as u32;
            every.entry(c.clone()).or_default().push(*id);
            if c.owner != MACOS && c.owner != SERVICE && !c.job.is_empty() && !matches!(n.kind, Kind::Session | Kind::System) {
                stop.entry(c).or_default().push(*id);
            }
        }
        for (_, sums) in &self.looks {
            for (c, t) in sums {
                let e = by.entry(c.clone()).or_default();
                e.watts += (t.joules / secs) as f32;
                e.guess += (t.guess / secs) as f32;
                e.cores += (t.secs / secs) as f32;
            }
        }
        for (_, c, browser) in &self.starts {
            let e = by.entry(c.clone()).or_default();
            if *browser { e.browser_starts += 1 } else { e.starts += 1 }
        }
        let mut list: Vec<Now> = by
            .into_iter()
            .map(|(c, mut e)| {
                e.stop = stop.get(&c).map_or(Vec::new(), |s| self.names(s));
                e.ids = every.get(&c).map_or(Vec::new(), |s| self.names(s));
                e.cause = c;
                e
            })
            .collect();
        list.sort_by(|a, b| b.watts.total_cmp(&a.watts).then_with(|| b.mem.cmp(&a.mem)).then_with(|| a.cause.cmp(&b.cause)));
        let findings = self.findings(&list, now);
        // Quiet and small ones say nothing about heat.
        list.retain(|e| e.watts >= 0.005 || e.mem >= 200 << 20 || e.browser_starts > 0 || e.starts >= 20);
        list.truncate(60);
        let mut part: Vec<(Cause, Tally)> = self.part.1.iter().map(|(c, t)| (c.clone(), *t)).collect();
        part.sort_by(|a, b| b.1.joules.total_cmp(&a.1.joules));
        part.truncate(ROWS);
        Report { now: list, findings, part: (self.part.0, part), ..Report::default() }
    }

    /// Oldest first: a parent before what it started, so it starts no more.
    fn names(&self, ids: &[u64]) -> Vec<Id> {
        let mut v: Vec<Id> = ids.iter().map(|i| Id { pid: self.nodes[i].pid, start: self.nodes[i].start }).collect();
        v.sort_by_key(|i| (i.start, i.pid));
        v
    }

    fn findings(&mut self, list: &[Now], now: f64) -> Vec<Finding> {
        let mut out = Vec::new();
        // ---- left behind
        let mut groups: HashMap<(String, String), Vec<u64>> = HashMap::new();
        for id in self.here.values() {
            let n = &self.nodes[id];
            let Some(since) = n.left else { continue };
            // The script further up may still use it. A session or a shell does not: they only gave the order.
            let used = |p: &u64| self.nodes[p].alive && matches!(self.nodes[p].kind, Kind::Program | Kind::TestBrowser);
            if self.chain(*id)[1..].iter().any(used) || n.label.contains("crashpad") {
                continue;
            }
            if now - since >= LEFT_SECS {
                let c = self.find(*id).0;
                groups.entry((n.label.clone(), if c.owner == QUIT { String::new() } else { Cause { job: String::new(), ..c }.text() })).or_default().push(*id);
            }
        }
        for ((what, by), ids) in groups {
            let set: HashSet<u64> = ids.iter().copied().collect();
            let all: Vec<u64> = self.here.values().filter(|i| self.chain(**i).iter().any(|x| set.contains(x))).copied().collect();
            let (cores, mem) = all.iter().map(|i| &self.nodes[i]).fold((0.0, 0), |a, n| (a.0 + n.cores, a.1 + n.mem));
            let browser = self.nodes[&ids[0]].kind == Kind::TestBrowser;
            let since = ids.iter().filter_map(|i| self.nodes[i].left).fold(f64::MAX, f64::min);
            // Some programs do this on purpose. They matter when they cost something.
            if !browser && (now - since < LEFT_BUSY_SECS || cores < 0.2 && mem < 300 << 20) {
                continue;
            }
            let n = ids.len();
            let oldest = ids.iter().map(|i| self.nodes[i].start.0).min().unwrap_or(0);
            out.push(Finding {
                sort: Sort::Left,
                text: if browser { format!("{n} {what}{} left behind", if n > 1 { "s" } else { "" }) } else { format!("{what} runs on, but what started it has quit") },
                detail: format!("{}{} process{}, the oldest since {}", if by.is_empty() { String::new() } else { format!("Started by {by}. ") }, all.len(), if all.len() == 1 { "" } else { "es" }, crate::past::clock(oldest)),
                cores,
                mem,
                stop: self.names(&all),
            });
        }
        // ---- again and again
        for e in list {
            if e.browser_starts >= 5 {
                out.push(Finding {
                    sort: Sort::Again,
                    text: format!("{} opened {} test browsers in 10 minutes", e.cause.text(), e.browser_starts),
                    detail: "Each one is a whole new browser. One that stays open for all tests would do.".into(),
                    cores: e.cores,
                    mem: e.mem,
                    stop: e.stop.clone(),
                });
            } else if e.starts >= 1200 && e.cores >= 0.2 {
                out.push(Finding {
                    sort: Sort::Again,
                    text: format!("{} started {} programs in 10 minutes", e.cause.text(), e.starts),
                    detail: "Each start costs CPU, mostly in macOS itself.".into(),
                    cores: e.cores,
                    mem: e.mem,
                    stop: e.stop.clone(),
                });
            }
        }
        // ---- stuck
        let hot: Vec<u64> = self.here.values().filter(|i| self.nodes[i].hot.is_some_and(|h| now - h >= STUCK_SECS)).copied().collect();
        for id in hot {
            let c = self.cause(id);
            let n = &self.nodes[&id];
            let what = if n.kind == Kind::App { n.app.clone() } else { n.label.clone() };
            let sys = n.kind == Kind::System;
            out.push(Finding {
                sort: Sort::Stuck,
                text: format!("{what} has kept a whole core busy for {} minutes", ((now - n.hot.unwrap()) / 60.0) as u32),
                detail: if sys { about(&n.label).unwrap_or("Part of macOS.").to_string() } else { format!("Part of {}. Long work, or stuck in a loop.", c.text()) },
                cores: n.cores,
                mem: n.mem,
                stop: if sys { Vec::new() } else { vec![Id { pid: n.pid, start: n.start }] },
            });
        }
        out.sort_by(|a, b| b.cores.total_cmp(&a.cores).then_with(|| b.mem.cmp(&a.mem)));
        out
    }
}

/// What a part of macOS does, and why it may be busy.
pub fn about(name: &str) -> Option<&'static str> {
    Some(match name {
        "WindowServer" => "Draws the screen. Busy when apps move or change a lot, more so with several displays.",
        "kernel_task" => "The core of macOS. Also keeps the chip free when it is too hot.",
        "mds" | "mds_stores" | "mdworker" | "mdworker_shared" | "mdbulkimport" | "corespotlightd" | "spotlightknowledged" | "spotlightknowledged.updater" => {
            "Spotlight reads new and changed files for search. Builds and tests that write many files keep it busy."
        }
        "fseventsd" => "Notes every change to files. Busy when something writes many files.",
        "mediaanalysisd" | "photoanalysisd" => "Looks for faces and text in photos and videos. It stops when it is done.",
        "syspolicyd" | "trustd" | "tccd" | "amfid" => "Checks programs before they start. Busy when many programs are started.",
        "XprotectService" | "XProtectRemediator" => "Looks for malware. Runs now and then.",
        "backupd" => "Time Machine makes a backup.",
        "cloudd" | "bird" | "fileproviderd" => "iCloud copies files.",
        "coreaudiod" => "Plays sound.",
        "bluetoothd" => "Bluetooth, for example headphones.",
        "logd" => "Writes what programs report about themselves.",
        "duetexpertd" | "suggestd" | "knowledge-agent" => "Learns from what you do for Siri suggestions.",
        "launchd" => "Starts all other programs.",
        "axassetsd" | "mobileassetd" | "softwareupdated" => "Downloads parts of macOS, such as voices and updates.",
        _ => return None,
    })
}

// ---------------------------------------------------------------- the file

/// Causes kept for each stretch of time.
pub const ROWS: usize = 15;

/// One stretch of time as lines of the file.
pub fn lines(time: i64, secs: f64, sums: &Tallies) -> String {
    let mut v: Vec<(&Cause, &Tally)> = sums.iter().collect();
    v.sort_by(|a, b| b.1.joules.total_cmp(&a.1.joules).then_with(|| a.0.cmp(b.0)));
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    v.iter()
        .enumerate()
        .filter(|(i, (_, t))| *i < ROWS || t.browsers > 0 || t.mem > 500 << 20)
        .map(|(_, (c, t))| {
            format!("{time}\t{secs:.0}\t{}\t{}\t{}\t{:.1}\t{:.1}\t{:.1}\t{}\t{}\t{}\n", clean(&c.owner), clean(&c.job), clean(&c.folder), t.joules, t.guess, t.secs, t.starts, t.browsers, t.mem)
        })
        .collect()
}

/// Sums over the part of the file in [from, to), and the seconds seen.
pub fn sum(text: &str, from: i64, to: i64) -> (f64, Tallies) {
    let (mut secs, mut last, mut m) = (0.0, 0, Tallies::new());
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        let (Some(Ok(time)), Some(Ok(s)), 11) = (f.first().map(|x| x.parse::<i64>()), f.get(1).map(|x| x.parse::<f64>()), f.len()) else { continue };
        if time < from || time >= to {
            continue;
        }
        if time != last {
            (secs, last) = (secs + s, time);
        }
        let n = |i: usize| f[i].parse::<f64>().unwrap_or(0.0);
        let t = Tally { joules: n(5), guess: n(6), secs: n(7), starts: n(8) as u32, browsers: n(9) as u32, mem: n(10) as u64 };
        m.entry(Cause { owner: f[2].into(), job: f[3].into(), folder: f[4].into() }).or_default().add(&t);
    }
    (secs, m)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    fn w(s: &str) -> Vec<String> {
        s.split('|').map(str::to_string).collect()
    }

    fn named(path: &str, words: &str) -> (Kind, String) {
        label(path, &w(words), "Some App")
    }

    #[test]
    fn names_say_what_runs() {
        let n = |p, a| named(p, a).1;
        assert_eq!(n("/opt/bin/node", "node|--inspect|/w/site/play.js|--key=secret"), "node play.js");
        assert_eq!(n("/opt/bin/node", "node|/w/node_modules/vite/bin/cli.js"), "node vite/cli.js");
        assert_eq!(n("/opt/bin/node", "node|-e|var password = 1"), "node (code in the command)");
        assert_eq!(n("/opt/bin/node", "npm run build --token secret|"), "npm run build");
        assert_eq!(n("/opt/bin/node", "node|/opt/bin/npm|run|build|--token|secret"), "npm run build");
        assert_eq!(n("/opt/bin/node", "node|/opt/lib/npm/bin/npx-cli.js|--yes|x"), "npx");
        assert_eq!(n("/opt/bin/cargo", "cargo"), "cargo");
        assert_eq!(label("/usr/bin/git", &[], "git").1, "git", "it quit before it could tell");
        assert_eq!(n("/opt/bin/node", "node|-r|./hook.js|run.js"), "node run.js", "its value is no script");
        assert_eq!(n("/x/Python.framework/Versions/3/Resources/Python.app/Contents/MacOS/Python", "python3|-m|pytest|-q"), "python -m pytest");
        assert_eq!(n("/opt/bin/node", "node"), "node");
        assert_eq!(n("/opt/bin/cargo", "cargo|test|--release"), "cargo test");
        assert_eq!(n("/usr/bin/git", "git|clone|https://me:secret@host/x"), "git clone");
        assert_eq!(n("/w/target/debug/thing", "thing|--password|x"), "thing");
        assert_eq!(n("/bin/bash", "bash|/tmp/each.sh|x"), "bash each.sh");
        assert_eq!(named("/bin/bash", "bash|-c|curl secret").0, Kind::Wrapper);
        assert_eq!(named("/bin/zsh", "-zsh").0, Kind::Wrapper);
    }

    #[test]
    fn kinds() {
        let chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
        assert_eq!(named(chrome, "Google Chrome").0, Kind::App, "the browser of the user");
        assert_eq!(named(chrome, "Google Chrome|--headless=new|--user-data-dir=/tmp/x"), (Kind::TestBrowser, "test Chrome".into()));
        assert_eq!(named(chrome, "Google Chrome|--remote-debugging-port=0|--user-data-dir=/tmp/x").0, Kind::TestBrowser);
        assert_eq!(named(chrome, "Google Chrome|--remote-debugging-port=9222").0, Kind::App, "their own profile");
        let helper = "/Applications/Google Chrome.app/Contents/Frameworks/x/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper";
        assert_eq!(named(helper, "Google Chrome Helper|--type=renderer|--headless").0, Kind::App);
        assert_eq!(named("/a/claude.app/Contents/MacOS/claude", "/a/claude").0, Kind::Session);
        assert_eq!(named("/h/.local/share/claude/versions/2.1.5", "claude").0, Kind::Session);
        assert_eq!(named("/Applications/Claude.app/Contents/MacOS/Claude", "Claude").0, Kind::App);
        assert_eq!(named("/usr/libexec/syspolicyd", "").0, Kind::System);
        assert_eq!(named("/System/Applications/Mail.app/Contents/MacOS/Mail", "").0, Kind::App);
        assert_eq!(named("/Applications/Tool.app/Contents/Resources/usr/sbin/x", "x").0, Kind::App);
    }

    /// A process of a test: numbers are easy to read, start = pid.
    fn p(pid: u32, parent: u32, path: &str, words: &str) -> Facts {
        let app = if path.contains("Chrome") { "Google Chrome" } else { "Some App" };
        Facts { pid, parent, group: pid, start: (pid as i64, 0), path: path.into(), words: w(words), app: app.into(), folder: "site".into(), ..Facts::default() }
    }

    const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
    const HELPER: &str = "/Applications/Google Chrome.app/Contents/x/Google Chrome Helper";

    /// An AI session (10) that runs a script (12) with a test browser (13, 14).
    fn scene() -> Tree {
        let mut t = Tree::default();
        t.add(p(10, 1, "/a/claude", "claude"), 0.0, false);
        t.add(p(20, 1, CHROME, "Google Chrome"), 0.0, false);
        t.add(p(21, 20, HELPER, "h|--type=renderer"), 0.0, false);
        t.add(p(11, 10, "/bin/zsh", "zsh|-c|node play.js"), 1.0, true);
        t.add(p(12, 11, "/opt/bin/node", "node|play.js"), 1.0, true);
        t.add(p(13, 12, CHROME, "Google Chrome|--headless"), 1.0, true);
        t.add(p(14, 13, HELPER, "h|--type=renderer"), 1.0, true);
        t
    }

    fn used(v: &[(u32, f64)]) -> HashMap<u32, Use> {
        v.iter().map(|(p, s)| (*p, Use { joules: *s, secs: *s, kids: Some(0.0), mem: 100 * MB, ..Use::default() })).collect()
    }

    fn get<'a>(r: &'a Report, text: &str) -> &'a Now {
        r.now.iter().find(|n| n.cause.text() == text).unwrap_or_else(|| panic!("{text} not in {:?}", r.now.iter().map(|n| n.cause.text()).collect::<Vec<_>>()))
    }

    const JOB: &str = "node play.js, Claude session in site";

    #[test]
    fn a_test_browser_counts_for_its_script_and_not_for_your_browser() {
        let mut t = scene();
        t.look(&used(&[(10, 0.1), (12, 0.5), (13, 1.0), (14, 2.5), (20, 0.5), (21, 0.5)]), 5.0, 5.0);
        let r = t.report(5.0);
        let job = get(&r, JOB);
        assert!((job.watts - 0.8).abs() < 1e-4 && (job.cores - 0.8).abs() < 1e-4, "{job:?}");
        assert_eq!((job.procs, job.test_browsers, job.browser_starts), (3, 1, 1));
        assert_eq!(job.stop.iter().map(|i| i.pid).collect::<Vec<_>>(), [12, 13, 14], "not the session, the parent first");
        let own = get(&r, "Google Chrome");
        assert!((own.watts - 0.2).abs() < 1e-4 && own.procs == 2 && own.stop.is_empty());
        assert!(get(&r, "Claude session in site").stop.is_empty());
        assert!(r.findings.is_empty(), "{:?}", r.findings);
    }

    #[test]
    fn what_is_left_behind_keeps_its_cause() {
        let mut t = scene();
        for pid in [12, 11] {
            t.quit(pid, 10.0);
        }
        t.look(&used(&[(13, 0.5), (14, 0.5)]), 5.0, 15.0);
        let r = t.report(15.0);
        assert_eq!(get(&r, JOB).procs, 2, "the script has quit, but was behind it");
        assert!(r.findings.is_empty(), "it may still be closing");
        let r = t.report(200.0);
        assert_eq!(r.findings.len(), 1);
        let f = &r.findings[0];
        assert_eq!((f.sort, f.text.as_str()), (Sort::Left, "1 test Chrome left behind"));
        assert!(f.detail.starts_with("Started by Claude session in site. 2 processes"), "{}", f.detail);
        assert_eq!((f.stop.iter().map(|i| i.pid).collect::<Vec<_>>(), f.mem), (vec![13, 14], 200 * MB));
        // The session goes too: still known.
        t.quit(10, 201.0);
        t.look(&used(&[(13, 0.5)]), 5.0, 205.0);
        assert_eq!(get(&t.report(205.0), JOB).procs, 2);
        for pid in [13, 14] {
            t.quit(pid, 206.0);
        }
        t.look(&used(&[(20, 0.1), (21, 0.1)]), 5.0, 210.0);
        assert_eq!((t.nodes.len(), t.report(210.0).findings.len()), (2, 0), "all forgotten");
    }

    #[test]
    fn a_browser_opened_through_a_shell_is_still_in_use() {
        let mut t = scene();
        t.add(p(70, 12, "/bin/sh", "sh|-c|chrome"), 5.0, true);
        t.add(p(71, 70, CHROME, "Google Chrome|--headless"), 5.0, true);
        t.quit(70, 6.0);
        assert!(t.report(900.0).findings.is_empty(), "the script runs");
        t.quit(12, 901.0);
        assert_eq!(t.report(1200.0).findings[0].text, "2 test Chromes left behind");
    }

    #[test]
    fn leftovers_from_before_we_looked() {
        let mut t = Tree::default();
        t.add(p(10, 1, "/a/claude", "claude"), 0.0, false);
        // Old browser: nobody knows from where. Two more tell their session: one runs, one is gone.
        t.add(p(30, 1, CHROME, "Google Chrome|--headless"), 0.0, false);
        t.add(Facts { session: Some(10), folder: "tmp".into(), ..p(31, 1, CHROME, "Google Chrome|--headless") }, 0.0, false);
        t.add(Facts { session: Some(99), folder: "web".into(), ..p(32, 1, CHROME, "Google Chrome|--headless") }, 0.0, false);
        let f = t.report(1.0).findings;
        let has = |start: &str| f.iter().filter(|f| f.detail.starts_with(start)).count();
        assert_eq!((f.len(), has("1 process,")), (3, 1));
        assert_eq!((has("Started by Claude session in site. 1 process,"), has("Started by Claude session in web. 1 process,")), (1, 1));
    }

    #[test]
    fn not_everything_without_a_parent_is_trouble() {
        let mut t = Tree::default();
        // A service, an app, a part of macOS, a daemon that leads its own group, a small helper.
        t.add(Facts { service: true, ..p(2, 1, "/opt/db/server", "server") }, 0.0, false);
        t.add(p(3, 1, "/Applications/Tool.app/Contents/MacOS/Tool", "Tool"), 0.0, false);
        t.add(p(4, 1, "/usr/libexec/thing", "thing"), 0.0, false);
        t.add(p(5, 1, "/opt/bin/daemon", "daemon"), 0.0, false);
        t.add(Facts { group: 900, ..p(6, 1, "/opt/bin/node", "node|small.js") }, 0.0, false);
        let mut u = used(&[(2, 2.0), (3, 2.0), (4, 2.0), (5, 2.0), (6, 0.1)]);
        for i in 0..4 {
            t.look(&u, 5.0, 700.0 + i as f64);
        }
        let r = t.report(704.0);
        assert!(r.findings.is_empty(), "{:?}", r.findings);
        assert_eq!(get(&r, "server, background service").procs, 1);
        assert_eq!((get(&r, "thing, macOS").procs, get(&r, "Some App").procs), (1, 1));
        // The small one gets big.
        u.get_mut(&6).unwrap().mem = 900 * MB;
        t.look(&u, 5.0, 710.0);
        assert_eq!(t.report(710.0).findings[0].text, "node small.js runs on, but what started it has quit");
    }

    #[test]
    fn a_shell_learns_its_session_from_what_it_starts() {
        let mut t = Tree::default();
        t.add(p(10, 1, "/a/claude", "claude"), 0.0, false);
        t.add(Facts { group: 40, ..p(41, 1, "/bin/bash", "bash|/tmp/each.sh") }, 0.0, false);
        assert_eq!(t.report(0.0).now.len(), 0);
        t.add(Facts { session: Some(10), ..p(42, 41, "/opt/bin/node", "npm run lint") }, 1.0, true);
        t.look(&used(&[(41, 1.0), (42, 4.0)]), 5.0, 5.0);
        let r = t.report(5.0);
        assert_eq!(get(&r, "bash each.sh, Claude session in site").procs, 2);
    }

    #[test]
    fn programs_too_short_to_be_seen_count() {
        let mut t = scene();
        t.look(&used(&[(12, 1.0), (13, 1.0)]), 5.0, 5.0);
        // The script reaped 3 seconds of children: 1.0 of them we saw in 13.
        t.quit(13, 6.0);
        let mut u = used(&[(12, 1.0)]);
        u.get_mut(&12).unwrap().kids = Some(3.0);
        t.look(&u, 5.0, 10.0);
        let (secs, sums) = t.take();
        let job = sums.iter().find(|x| x.0.text() == JOB).unwrap().1;
        assert_eq!((secs, job.secs), (10.0, 1.0 + 1.0 + 1.0 + 2.0));
        assert!((job.joules - 5.0).abs() < 1e-9, "a joule for each second here");
        assert_eq!(t.take().1.len(), 0);
    }

    #[test]
    fn the_past_of_an_old_child_is_no_burst() {
        let mut t = Tree::default();
        t.add(Facts { cpu: 5.0, kids: 7.0, ..p(50, 1, "/opt/bin/node", "node|old.js") }, 0.0, false);
        t.add(Facts { cpu: 4000.0, ..p(51, 50, "/opt/bin/node", "node|worker.js") }, 0.0, false);
        t.quit(51, 1.0);
        let mut u = used(&[(50, 0.5)]);
        u.get_mut(&50).unwrap().kids = Some(4007.0);
        t.look(&u, 5.0, 5.0);
        assert_eq!(t.take().1.values().map(|t| t.secs).sum::<f64>(), 0.5);
    }

    #[test]
    fn again_and_again() {
        let mut t = scene();
        for i in 0..5 {
            t.add(p(100 + i, 12, CHROME, "Google Chrome|--headless"), 10.0 + i as f64, true);
            t.quit(100 + i, 11.0 + i as f64);
        }
        let r = t.report(20.0);
        assert_eq!(r.findings[0].text, format!("{JOB} opened 6 test browsers in 10 minutes"));
        assert_eq!(r.findings[0].sort, Sort::Again);
        t.look(&used(&[]), 5.0, 700.0);
        assert!(t.report(700.0).findings.is_empty(), "long ago");
    }

    #[test]
    fn a_browser_is_first_a_copy_of_its_parent() {
        let mut t = scene();
        t.add(p(60, 12, "/opt/bin/node", "node|play.js"), 5.0, true);
        t.exec(p(60, 12, CHROME, "Google Chrome|--headless"), 5.0);
        let r = t.report(6.0);
        assert_eq!((get(&r, JOB).browser_starts, get(&r, JOB).test_browsers), (2, 2));
    }

    #[test]
    fn stuck_only_after_a_long_time() {
        let mut t = scene();
        t.look(&used(&[(12, 5.0)]), 5.0, 100.0);
        t.look(&used(&[(12, 5.0)]), 5.0, 600.0);
        assert!(t.report(600.0).findings.is_empty());
        t.look(&used(&[(12, 5.0)]), 5.0, 760.0);
        let r = t.report(760.0);
        assert_eq!(r.findings[0].text, "node play.js has kept a whole core busy for 11 minutes");
        assert_eq!(r.findings[0].stop, [Id { pid: 12, start: (12, 0) }]);
        t.look(&used(&[(12, 1.0)]), 5.0, 765.0);
        assert!(t.report(765.0).findings.is_empty(), "one pause and it is not stuck");
    }

    #[test]
    fn the_file_and_back() {
        let c = Cause { owner: "Claude session".into(), job: "node a\tb.js".into(), folder: "site".into() };
        let t = Tally { joules: 12.5, guess: 0.0, secs: 3.0, starts: 4, browsers: 2, mem: 5 * MB };
        let mut text = lines(1000, 300.0, &[(c.clone(), t)].into());
        text += &lines(1300, 200.0, &[(c.clone(), t)].into());
        text += "broken line\n1400\t5\n";
        let (secs, m) = sum(&text, 1000, 2000);
        assert_eq!(secs, 500.0);
        let got = m[&Cause { job: "node a b.js".into(), ..c }];
        assert_eq!((got.joules, got.starts, got.mem), (25.0, 8, 5 * MB));
        assert_eq!(sum(&text, 1300, 2000).0, 200.0);
        assert_eq!(lines(1, 1.0, &(0..40).map(|i| (Cause { owner: format!("{i}"), ..Cause::default() }, Tally::default())).collect()).lines().count(), ROWS);
    }
}
