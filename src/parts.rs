//! What a program is made of, measured: which of its processes take the
//! power. And all we know about it, to ask an AI for the root cause.

use crate::cause::{Cause, Id, Kind, Now};
use crate::fmt::size;
use crate::reason::Reason;
use crate::{monitor, past, procs, sys, trace, why};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// Processes of the same kind inside one program.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub name: String,
    pub count: u32,
    pub watts: f64,
    pub guess: bool,
    pub cores: f64,
    pub mem: u64,
}

/// One busy program to ask about.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Target {
    pub cause: Cause,
    pub ids: Vec<Id>,
    /// What to stop; empty for apps, sessions and macOS.
    pub stop: Vec<Id>,
    pub watts: f32,
    pub cores: f32,
    pub mem: u64,
    /// "2 test browsers opened, 840 programs started".
    pub starts: String,
    /// The finding about it, if there is one.
    pub trouble: String,
    /// Known only for programs of a Claude session.
    pub reason: Option<Reason>,
}

impl Target {
    pub fn new(n: &Now) -> Target {
        // A recorder from before 0.20 does not tell all processes.
        let ids = if n.ids.is_empty() { &n.stop } else { &n.ids }.clone();
        Target { cause: n.cause.clone(), ids, stop: n.stop.clone(), watts: n.watts, cores: n.cores, mem: n.mem, starts: why::starts(n.browser_starts, n.starts), ..Target::default() }
    }

    pub fn running(&self) -> bool {
        self.ids.iter().any(|i| procs::one(i.pid).is_some_and(|l| l.start == i.start))
    }

    /// How long its oldest process runs.
    pub fn age(&self) -> i64 {
        self.ids.iter().filter(|i| procs::one(i.pid).is_some_and(|l| l.start == i.start)).map(|i| sys::now() - i.start.0).max().unwrap_or(0)
    }

    pub fn cost(&self) -> String {
        // macOS does not tell the memory of its own processes.
        let mem = if self.mem > 0 { format!(", {}", size(self.mem)) } else { String::new() };
        format!("{:.1} W, {:.1} cores{mem}", self.watts, self.cores)
    }
}

/// "drawing (graphics)" for a helper of Chrome and apps built on it.
fn helper(words: &[String]) -> Option<&'static str> {
    let value = |k: &str| words.iter().find_map(|w| w.strip_prefix(k));
    Some(match value("--type=")? {
        "renderer" => "pages",
        "gpu-process" => "drawing (graphics)",
        _ => match value("--utility-sub-type=").unwrap_or("") {
            t if t.contains("etwork") => "network",
            t if t.contains("udio") => "sound",
            _ => "helpers",
        },
    })
}

fn name(l: &procs::Line) -> String {
    let f = trace::facts(l);
    if let Some(what) = helper(&f.words) {
        let app = f.path.split(".app/").next().and_then(|p| p.rsplit('/').next()).unwrap_or("").replace("Google ", "");
        let test = f.words.iter().any(|w| w.starts_with("--headless") || w.starts_with("--user-data-dir="));
        return format!("{}{app}: {what}", if test && app == "Chrome" { "test " } else { "" });
    }
    match crate::cause::label(&f.path, &f.words, &f.app) {
        (Kind::App | Kind::TestBrowser, n) => format!("{n}: main process"),
        (_, n) => n,
    }
}

/// Watches these processes for a moment. For a job also all they start
/// meanwhile, however deep.
pub fn measure(t: &Target, time: Duration) -> Vec<Piece> {
    let mut meter = monitor::Meter::open();
    std::thread::sleep(time);
    let (took, secs) = meter.read();
    let all: HashMap<u32, procs::Line> = procs::list().into_iter().map(|l| (l.pid, l)).collect();
    let mine: HashSet<u32> = t.ids.iter().filter(|i| all.get(&i.pid).is_some_and(|l| l.start == i.start)).map(|i| i.pid).collect();
    let belongs = |mut pid: u32| {
        for _ in 0..30 {
            if mine.contains(&pid) {
                return true;
            }
            match all.get(&pid).filter(|l| !t.stop.is_empty() && l.parent > 1) {
                Some(l) => pid = l.parent,
                None => return false,
            }
        }
        false
    };
    let secs = secs.max(0.1);
    let rows = all.values().filter(|l| belongs(l.pid)).map(|l| {
        let j = took.get(&l.pid).copied().unwrap_or_default();
        Piece { name: name(l), count: 1, watts: (j.cpu + j.gpu) / secs, guess: j.guess, cores: j.secs / secs, mem: sys::used(l.pid).map_or(0, |u| u.mem) }
    });
    sum(rows)
}

fn sum(rows: impl Iterator<Item = Piece>) -> Vec<Piece> {
    let mut by: HashMap<String, Piece> = HashMap::new();
    for p in rows {
        let e = by.entry(p.name.clone()).or_insert_with(|| Piece { name: p.name.clone(), ..Piece::default() });
        e.count += 1;
        e.watts += p.watts;
        e.cores += p.cores;
        e.mem += p.mem;
        e.guess |= p.guess;
    }
    let mut v: Vec<Piece> = by.into_values().collect();
    v.sort_by(|a, b| b.watts.total_cmp(&a.watts).then_with(|| b.mem.cmp(&a.mem)).then_with(|| a.name.cmp(&b.name)));
    v
}

/// "6 × node play.js takes 96% of it".
pub fn most(v: &[Piece]) -> Option<String> {
    let all: f64 = v.iter().map(|p| p.watts).sum();
    let p = v.first().filter(|_| all >= 0.05)?;
    Some(format!("{} {} {:.0}% of it", many(p), if p.count > 1 { "take" } else { "takes" }, p.watts * 100.0 / all))
}

/// Said when the parts explain less than half of the heat.
pub fn missing(t: &Target, v: &[Piece]) -> Option<String> {
    let now: f64 = v.iter().map(|p| p.watts).sum();
    (!v.is_empty() && t.watts >= 0.5 && now < t.watts as f64 * 0.5).then(|| format!("Right now it takes only {now:.1} W. The rest of the {:.1} W was taken moments ago, by parts that have calmed down or by short programs that have ended.", t.watts))
}

pub fn many(p: &Piece) -> String {
    if p.count > 1 { format!("{} × {}", p.count, p.name) } else { p.name.clone() }
}

/// The question for the root cause. `hide` leaves out the names of scripts
/// and folders, for an AI that does not know them yet.
pub fn question(t: &Target, parts: &[Piece], hide: bool) -> String {
    let clean = |s: &str| s.replace(['\n', '"'], " ");
    let short = |s: &str| if hide && s.contains(' ') && !s.contains(": ") { format!("{} (name hidden)", s.split(' ').next().unwrap_or("")) } else { clean(s) };
    let own = t.reason.is_some();
    let mut q = String::from("This is diskclean, a monitor on the user's Mac. ");
    if own {
        q += "This is a copy of your session, made only to ask this. Do not go on with the work and use no tools. The user asks why one of your programs makes the Mac hot.\n";
    } else {
        q += "The user asks why a program is busy and makes the Mac hot. Look closer with the diskclean tools if the numbers here are not enough: process_info, why_hot, unusual, history.\n";
    }
    let who = if hide { Cause { job: short(&t.cause.job), folder: String::new(), ..t.cause.clone() }.text() } else { t.cause.text() };
    q += &format!("Program: {}. It takes {}{}.\n", clean(&who), t.cost(), if t.starts.is_empty() { String::new() } else { format!(", with {} in the last 10 minutes", t.starts) });
    if let Some(r) = &t.reason {
        if r.told() {
            q += &format!("You started it with the command described as \"{}\"{}.\n", clean(&r.what), if r.unsure { " (a guess from the log)" } else { "" });
        }
    }
    if t.running() {
        q += &format!("IT IS STILL RUNNING NOW, since {}.", past::span(t.age()));
        if own {
            q += " Its result is missing here only because this copy was made while it runs. It was not interrupted.";
        }
    } else {
        q += "It has ended a moment ago.";
    }
    q.push('\n');
    if !parts.is_empty() {
        let v: Vec<String> = parts.iter().take(8).map(|p| format!("{} {:.2} W, {:.2} cores{}", short(&many(p)), p.watts, p.cores, if p.mem > 0 { format!(", {}", size(p.mem)) } else { String::new() })).collect();
        q += &format!("Measured inside it just now: {}.\n", v.join("; "));
    }
    if let Some(l) = missing(t, parts) {
        q += &format!("{l}\n");
    }
    if !t.trouble.is_empty() && !hide {
        q += &format!("diskclean also noticed: {}\n", clean(&t.trouble));
    }
    q += "Answer the user in short, everyday words. Plain text without markdown. Exactly these four parts, each on its own line, one or two sentences each:\n\
          Root cause: which part takes the power, and what it does that needs it.\n\
          Why it runs: what it is for, and who or what started it.\n";
    q += if own { "Still needed: yes or no, and when it ends.\n" } else { "Is it normal: yes or no, compared with what this program usually does.\n" };
    q += "Do now: the one best thing for the user to do. If waiting is fine, say so.\n\
          Take the measured numbers as facts. Say so if you do not know something. Do not guess.";
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(name: &str, watts: f64) -> Piece {
        Piece { name: name.into(), count: 1, watts, cores: watts / 2.0, mem: 1 << 20, guess: false }
    }

    #[test]
    fn the_same_kind_counts_together() {
        let v = sum([part("node a.js", 0.5), part("test Chrome: pages", 0.4), part("node a.js", 0.5)].into_iter());
        assert_eq!(v.iter().map(many).collect::<Vec<_>>(), ["2 × node a.js", "test Chrome: pages"]);
        assert_eq!((v[0].watts, v[0].cores, v[0].mem), (1.0, 0.5, 2 << 20));
        assert_eq!(most(&v).unwrap(), "2 × node a.js take 71% of it");
        assert_eq!((most(&[]), most(&[part("x", 0.01)])), (None, None));
        let t = |watts| Target { watts, ..Target::default() };
        assert!(missing(&t(6.0), &v).unwrap().contains("only 1.4 W. The rest of the 6.0 W"));
        assert_eq!((missing(&t(2.0), &v), missing(&t(6.0), &[])), (None, None));
    }

    #[test]
    fn helpers_have_plain_names() {
        let w = |s: &str| s.split('|').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(helper(&w("Chrome|--type=gpu-process")), Some("drawing (graphics)"));
        assert_eq!(helper(&w("Chrome|--type=utility|--utility-sub-type=audio.mojom.AudioService")), Some("sound"));
        assert_eq!(helper(&w("node|play.js")), None);
    }

    #[test]
    fn the_question_has_the_facts_and_hides_names() {
        let cause = Cause { owner: "Claude session".into(), job: "node play.js".into(), folder: "site".into() };
        let mut t = Target { cause, watts: 2.0, cores: 1.0, mem: 100 << 20, trouble: "node play.js opened 9 test browsers".into(), ..Target::default() };
        let v = [part("node play.js", 1.5), part("test Chrome: pages", 0.5)];
        let q = question(&t, &v, true);
        assert!(!q.contains("play.js") && !q.contains("site") && q.contains("node (name hidden) 1.50 W") && q.contains("test Chrome: pages 0.50 W"), "{q}");
        assert!(q.contains("Is it normal:") && q.contains("ended a moment ago"));
        t.reason = Some(Reason { what: "Play \"it\"".into(), ..Reason::default() });
        let q = question(&t, &v, false);
        assert!(q.contains("node play.js, Claude session in site") && q.contains("described as \"Play  it \"") && q.contains("Still needed:") && q.contains("9 test browsers"), "{q}");
    }

    #[test]
    fn measures_a_busy_job_with_what_it_starts() {
        let mut kid = std::process::Command::new("/bin/sh").args(["-c", "/usr/bin/yes > /dev/null & /usr/bin/yes > /dev/null; true"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let l = procs::one(kid.id()).unwrap();
        let id = Id { pid: l.pid, start: l.start };
        let t = Target { ids: vec![id], stop: vec![id], ..Target::default() };
        let v = measure(&t, Duration::from_millis(600));
        for l in procs::list().iter().filter(|l| l.parent == kid.id()) {
            why::stop(&[Id { pid: l.pid, start: l.start }]);
        }
        let _ = kid.wait();
        assert_eq!((v[0].name.as_str(), v[0].count), ("yes", 2), "{v:?}");
        assert!(v[0].cores > 0.3 && !t.running());
    }
}
