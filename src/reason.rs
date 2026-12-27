//! Why a Claude session runs a program, in its own words.
//!
//! Claude Code gives what it runs the id of its session, and keeps a log of
//! each session on this Mac. The command that was open when the program
//! started, and what Claude called it, is the reason. This only reads the
//! log: no AI is asked, nothing leaves the Mac. The command itself is never
//! shown, it may hold secrets.

use crate::cause::{Cause, Id};
use crate::procs;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reason {
    /// What Claude called the command: "Run the sound checks again".
    pub what: String,
    /// What it said just before, for more. May be empty.
    pub said: String,
    /// When the session gave the order.
    pub at: i64,
    /// The program that was asked about, and its session.
    pub pid: u32,
    pub session: String,
    /// The log only names the program earlier: a guess.
    pub unsure: bool,
    /// The session still runs.
    pub open: bool,
    /// When the session last did something.
    pub active: i64,
}

impl Reason {
    /// False if the log has no word about the command.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub fn told(&self) -> bool {
        self.what != NONE
    }

    /// What the session's state says about the program: "its session has quit".
    pub fn state(&self, now: i64) -> Option<String> {
        let quiet = now - self.active;
        if !self.open {
            Some("its session has quit".into())
        } else if quiet >= 1800 {
            Some(format!("its session has done nothing for {}", crate::past::span(quiet)))
        } else {
            None
        }
    }
}

/// Shown if the log has the order, but not one word about it.
const NONE: &str = "Claude gave no reason for this command";

/// Seconds since 1970 of "2027-01-02T03:04:05.678Z".
fn stamp(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 20 || b[10] != b'T' || !s.is_ascii() {
        return None;
    }
    let n = |a: usize, z: usize| s[a..z].parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    // Days since 1970, with a year that starts in March.
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + d - 1 - 719468;
    let secs: f64 = s[17..].trim_end_matches('Z').parse().ok()?;
    Some((days * 86400 + n(11, 13)? * 3600 + n(14, 16)? * 60) as f64 + secs)
}

/// The time a line of the log was written, without reading all of it.
fn time_of(line: &[u8]) -> Option<f64> {
    // Text inside a message has its quotes escaped, so this is never part of one.
    const KEY: &str = "\"timestamp\":\"";
    let line = std::str::from_utf8(line).ok()?;
    let i = line.rfind(KEY)? + KEY.len();
    stamp(line.get(i..i + 24)?)
}

/// The log rounds to a thousandth of a second.
const SAME: f64 = 0.002;
const STEP: u64 = 1 << 20;
/// How far back from the start of the program the log is read.
const BACK: u64 = 24 << 20;

/// The part of the log before `at`, which is a place in the file.
fn part(f: &mut File, from: u64, to: u64) -> Option<Vec<u8>> {
    let mut b = vec![0; (to - from) as usize];
    f.seek(SeekFrom::Start(from)).ok()?;
    f.read_exact(&mut b).ok()?;
    Some(b)
}

/// The time of the first line after this place.
fn time_after(f: &mut File, mut at: u64, len: u64) -> Option<f64> {
    let mut first = at > 0;
    let mut line: Vec<u8> = Vec::new();
    while at < len {
        let to = (at + STEP / 4).min(len);
        let b = part(f, at, to)?;
        for l in b.split_inclusive(|c| *c == b'\n') {
            line.extend_from_slice(l);
            if l.ends_with(b"\n") {
                if !std::mem::take(&mut first) {
                    if let Some(t) = time_of(&line) {
                        return Some(t);
                    }
                }
                line.clear();
            }
        }
        at = to;
    }
    None
}

/// A place in the log at or after everything written until `t`. Logs grow to
/// hundreds of megabytes, so this halves instead of reading.
fn place(f: &mut File, len: u64, t: f64) -> u64 {
    let (mut a, mut z) = (0, len);
    while z - a > STEP {
        let mid = a + (z - a) / 2;
        match time_after(f, mid, z) {
            Some(x) if x <= t => a = mid,
            _ => z = mid,
        }
    }
    // The line at `z` may have begun before it.
    (z + 2 * STEP).min(len)
}

#[derive(Default)]
struct Order {
    id: String,
    at: f64,
    what: String,
    said: String,
    named: bool,
}

/// The order that a program started at `t` belongs to: one still open at that
/// time, best one that names it; else the last that named it before.
/// The flag is true for a guess.
fn find(text: &[u8], t: f64, name: &str) -> Option<(Order, bool)> {
    let mut orders: Vec<Order> = Vec::new();
    let mut ended: HashSet<String> = HashSet::new();
    let mut said = String::new();
    // Newer logs also note the moment a command really starts.
    let mut begun: HashMap<String, f64> = HashMap::new();
    for l in text.split(|c| *c == b'\n') {
        // Most of a log is something else. Searching text is many times faster than reading it as JSON.
        let Some(l) = Some(l).filter(|l| l.len() <= 2 << 20 && l.first() == Some(&b'{')).and_then(|l| std::str::from_utf8(l).ok()) else { continue };
        if !(l.contains("\"type\":\"assistant\"") || l.contains("\"type\":\"tool_result\"") || l.contains("\"type\":\"call-started\"")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        let kind = v["type"].as_str().unwrap_or("");
        let Some(at) = v["timestamp"].as_str().and_then(stamp).filter(|_| matches!(kind, "assistant" | "user" | "call-started")) else { continue };
        if kind == "call-started" {
            begun.insert(v["toolUseId"].as_str().unwrap_or("").to_string(), at);
            continue;
        }
        for c in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
            match c["type"].as_str().unwrap_or("") {
                "text" if kind == "assistant" && at <= t => said = c["text"].as_str().unwrap_or("").to_string(),
                // Same clock, and the order always comes first. The log rounds to a thousandth.
                "tool_use" if at <= t + SAME => {
                    let Some(cmd) = c.pointer("/input/command").and_then(Value::as_str) else { continue };
                    orders.push(Order {
                        id: c["id"].as_str().unwrap_or("").to_string(),
                        at,
                        what: c.pointer("/input/description").and_then(Value::as_str).unwrap_or("").trim().to_string(),
                        said: said.trim().to_string(),
                        named: !name.is_empty() && cmd.contains(name),
                    });
                }
                "tool_result" if at < t => {
                    // What was said before belongs to the order before.
                    said.clear();
                    ended.insert(c["tool_use_id"].as_str().unwrap_or("").to_string());
                }
                _ => {}
            }
        }
    }
    for o in &mut orders {
        o.at = begun.get(&o.id).copied().unwrap_or(o.at);
    }
    // One asked for at the same time may still wait for its turn.
    orders.retain(|o| o.at <= t + SAME);
    orders.sort_by(|a, b| a.at.total_cmp(&b.at));
    // Started within a moment of the order: that is it, whatever the names say.
    let i = orders.iter().rposition(|o| begun.contains_key(&o.id) && t - o.at < 0.3).map(|i| (i, false));
    let open = |o: &&Order| !ended.contains(&o.id);
    let i = i.or_else(|| orders.iter().rposition(|o| o.named && open(&o)).map(|i| (i, false)));
    let i = i.or_else(|| orders.iter().rposition(|o| open(&o)).map(|i| (i, false)));
    // Started in the background, or by something that was.
    let i = i.or_else(|| orders.iter().rposition(|o| o.named).map(|i| (i, true)));
    let (i, unsure) = i?;
    Some((orders.swap_remove(i), unsure))
}

fn read(log: &Path, t: f64, name: &str) -> Option<(Order, bool)> {
    let mut f = File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    let end = place(&mut f, len, t);
    // Most orders are near. Read far back only if they are not.
    let mut guess = None;
    for back in [4 * STEP, BACK] {
        let from = end.saturating_sub(back);
        match find(&part(&mut f, from, end)?, t, name) {
            Some((o, false)) => return Some((o, false)),
            x => guess = x.or(guess),
        }
        if from == 0 {
            break;
        }
    }
    guess
}

fn written(p: &Path) -> f64 {
    std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64())
}

/// Where Claude Code keeps its things.
fn folder() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| crate::sys::home().join(".claude"))
}

/// The log of a session, and those of its helpers.
fn logs(session: &str) -> Vec<PathBuf> {
    // The id becomes part of a path.
    if session.is_empty() || !session.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Vec::new();
    }
    let dirs = std::fs::read_dir(folder().join("projects")).into_iter().flatten().flatten().map(|e| e.path());
    let Some(dir) = dirs.into_iter().find(|d| d.join(format!("{session}.jsonl")).is_file()) else { return Vec::new() };
    let mut v = vec![dir.join(format!("{session}.jsonl"))];
    v.extend(std::fs::read_dir(dir.join(session).join("subagents")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")));
    v
}

/// The file name in "node play.mjs", to find it in a command.
fn file_in(job: &str) -> &str {
    let job = job.trim_start_matches("test ");
    job.split_whitespace().rfind(|w| w.contains('.') || w.len() > 3).unwrap_or("")
}

/// A running session by the number of its process: its id, and if it works.
fn session_at(pid: u32) -> Option<(String, bool)> {
    let v: Value = serde_json::from_slice(&std::fs::read(folder().join("sessions").join(format!("{pid}.json"))).ok()?).ok()?;
    // The number may belong to another program by now.
    let l = procs::one(pid)?;
    let since = v["startedAt"].as_i64()? / 1000;
    ((l.start.0 - 2..l.start.0 + 600).contains(&since)).then(|| (v["sessionId"].as_str().unwrap_or("").to_string(), v["status"] == "busy"))
}

/// The session that ordered a program, if it works now (nothing if it has
/// quit), and the process that session started for it: a shell, mostly. Its
/// start is the time of the order. False at the end: what was between them
/// has quit, so the start is only that of the program.
fn session_of(pid: u32) -> Option<(String, Option<bool>, procs::Line, bool)> {
    let me = procs::one(pid)?;
    let mut top = me;
    for _ in 0..30 {
        if let Some((id, busy)) = session_at(top.parent) {
            return Some((id, Some(busy), top, true));
        }
        match procs::one(top.parent) {
            Some(p) if p.pid > 1 => top = p,
            _ => break,
        }
    }
    // What was between them has quit. Apple's own programs hide their marks.
    let (id, parent) = procs::claude(pid)?;
    let busy = parent.and_then(session_at).filter(|s| s.0 == id).map(|s| s.1);
    Some((id, busy, me, false))
}

/// Why this program runs, if a Claude session started it and its log tells.
/// `job` is what we call it: "node play.mjs".
pub fn of(pid: u32, job: &str) -> Option<Reason> {
    let (session, busy, start, sure) = session_of(pid)?;
    let t = start.start.0 as f64 + start.start.1 as f64 / 1e6;
    let logs = logs(&session);
    let active = logs.iter().map(|p| written(p)).fold(0.0, f64::max) as i64;
    let mut best: Option<(Order, bool)> = None;
    for l in logs.iter().filter(|p| written(p) >= t - 1.0) {
        let Some(x) = read(l, t, file_in(job)) else { continue };
        let rank = |x: &(Order, bool)| (!x.1, x.0.named, x.0.at);
        if best.as_ref().is_none_or(|b| rank(&x) > rank(b)) {
            best = Some(x);
        }
    }
    let (o, unsure) = best?;
    let unsure = unsure || !sure && !o.named && t - o.at > 0.3;
    let what = match (o.what.is_empty(), first(&o.said)) {
        (false, _) => o.what,
        (_, s) if !s.is_empty() => format!("after saying: {s}"),
        _ => NONE.into(),
    };
    let active = if busy == Some(true) { crate::sys::now() } else { active };
    Some(Reason { what, said: o.said, at: o.at as i64, pid, session, unsure, open: busy.is_some(), active })
}

/// Reasons already looked up. A program's reason does not change, only how
/// its session is doing.
#[derive(Default)]
pub struct Book(HashMap<Id, (Instant, Option<Reason>)>);

impl Book {
    /// The reason of a job, by its first process that a Claude session
    /// started. Only that one is searched for: the others belong to the same
    /// order, and a search reads megabytes.
    pub fn of(&mut self, ids: &[Id], job: &str) -> Option<Reason> {
        let first = ids.iter().take(8).find(|i| procs::one(i.pid).is_some_and(|l| l.start == i.start) && session_of(i.pid).is_some())?;
        if let Some((_, r)) = self.0.get(first).filter(|x| x.0.elapsed() < Duration::from_secs(60)) {
            return r.clone();
        }
        let r = of(first.pid, job);
        self.0.insert(*first, (Instant::now(), r.clone()));
        r
    }

    /// For all of a report, by the first process of each job or finding.
    pub fn all(&mut self, r: &crate::cause::Report) -> HashMap<Id, Reason> {
        self.0.retain(|_, x| x.0.elapsed() < Duration::from_secs(600));
        let jobs = r.now.iter().map(|n| (&n.stop, n.cause.job.as_str())).chain(r.findings.iter().map(|f| (&f.stop, "")));
        jobs.filter_map(|(ids, job)| Some((*ids.first()?, self.of(ids, job)?))).collect()
    }
}

/// What to ask Claude about one of its programs, with what we measured.
pub fn question(cause: &Cause, r: &Reason, cost: &str, runs: i64) -> String {
    let q = |s: &str| s.replace(['\n', '"'], " ");
    format!(
        "This is diskclean, a monitor on the user's Mac. This is a copy of your session, made only to ask this. You have no tools here: do not go on with the work. \
         The user sees that a program you started takes power and asks about it.\n\
         Program: {} (process {}). Runs for {}. {cost}\n\
         You started it with the command described as \"{}\".{}{}\n\n\
         Answer the user in plain, short words, plain text, one line each:\n\
         Why: what it does and what for.\n\
         Still needed: yes, no or not sure, and until when.\n\
         Lighter: one real way to make it take less, or \"it is fine\".\n\
         Say so if this session does not tell. Do not guess.",
        q(&cause.text()),
        r.pid,
        crate::past::span(runs),
        q(&r.what),
        if r.unsure { " That is a guess from the log." } else { "" },
        r.state(crate::sys::now()).map_or(String::new(), |s| format!(" As seen from outside, {s}.")),
    )
}

/// Notes a copy of a session that we made, and clears our copies older than
/// a day: each is a log of some megabytes. Only ids noted here are deleted.
pub fn made_copy(id: &str) {
    tidy(&crate::record::data_dir().join("ask-copies.txt"), id, crate::sys::now(), |old| {
        for p in logs(old) {
            let _ = std::fs::remove_file(p);
        }
    });
}

fn tidy(list: &Path, id: &str, now: i64, delete: impl Fn(&str)) {
    let text = std::fs::read_to_string(list).unwrap_or_default();
    let mut keep = String::new();
    for (t, old) in text.lines().filter_map(|l| l.split_once(' ')).filter_map(|(t, o)| Some((t.parse::<i64>().ok()?, o))) {
        if now - t > 86400 {
            delete(old);
        } else {
            keep += &format!("{t} {old}\n");
        }
    }
    let _ = std::fs::write(list, keep + &format!("{now} {id}\n"));
}

/// The first sentence, not too long.
fn first(s: &str) -> String {
    let l = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let l = l.split_inclusive(". ").next().unwrap_or("").trim().trim_end_matches(':');
    if l.chars().count() > 160 { l.chars().take(157).collect::<String>() + "…" } else { l.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(id: &str, at: &str, cmd: &str, what: &str) -> String {
        format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"Bash","input":{{"command":"{cmd}","description":"{what}"}}}}]}},"timestamp":"2027-01-02T{at}Z"}}"#) + "\n"
    }
    fn result(id: &str, at: &str) -> String {
        format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":"ok"}}]}},"timestamp":"2027-01-02T{at}Z"}}"#) + "\n"
    }
    fn say(at: &str, text: &str) -> String {
        format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{text}"}}]}},"timestamp":"2027-01-02T{at}Z"}}"#) + "\n"
    }
    fn at(t: &str) -> f64 {
        stamp(&format!("2027-01-02T{t}Z")).unwrap()
    }
    #[test]
    fn the_noted_start_decides_between_two_at_once() {
        let begin = |id: &str, t: &str| format!(r#"{{"type":"call-started","name":"Bash","toolUseId":"{id}","timestamp":"2027-01-02T{t}Z"}}"#) + "\n";
        let log = order("a", "10:00:00.000", "sh a.sh", "First") + &order("b", "10:00:00.100", "sh b.sh", "Second") + &begin("a", "10:00:00.200") + &begin("b", "10:00:05.000");
        assert_eq!(what(&log, "10:00:00.230", ""), Some(("First".into(), false)), "the second waits for its turn");
        assert_eq!(what(&log, "10:00:05.020", ""), Some(("Second".into(), false)));
        assert_eq!(what(&log, "10:00:09.000", "a.sh"), Some(("First".into(), false)), "later the name helps");
    }

    fn what(log: &str, t: &str, name: &str) -> Option<(String, bool)> {
        find(log.as_bytes(), at(t), name).map(|(o, g)| (o.what, g))
    }

    #[test]
    fn times() {
        assert_eq!(stamp("1970-01-01T00:00:00.000Z"), Some(0.0));
        assert_eq!(stamp("2024-02-29T12:00:00.500Z"), Some(1709208000.5));
        assert_eq!(stamp("2026-12-27T09:19:44.907Z"), Some(1798363184.907));
        assert_eq!((stamp("yesterday"), stamp("2027-01-02 03:04:05.678Z"), stamp("")), (None, None, None));
        assert_eq!(time_of(result("a", "03:04:05.678").as_bytes()), Some(at("03:04:05.678")));
        assert_eq!(time_of(b"{\"type\":\"mode\"}"), None);
    }

    #[test]
    fn the_order_open_when_it_started() {
        let log = say("10:00:00.000", "Now the tests.") + &order("a", "10:00:01.000", "node play.mjs", "Play one round") + &result("a", "10:00:09.000") + &order("b", "10:05:00.000", "npm test", "Run all tests") + &result("b", "10:09:00.000") + &order("c", "10:10:00.000", "node play.mjs", "Play again");
        let is = |t, n: &str| what(&log, t, n);
        assert_eq!(is("10:00:01.300", "play.mjs"), Some(("Play one round".into(), false)));
        assert_eq!(is("10:06:00.000", "jest.js"), Some(("Run all tests".into(), false)), "no name needed, it was the only one open");
        assert_eq!(is("10:10:02.000", "play.mjs"), Some(("Play again".into(), false)), "no result yet");
        assert_eq!(is("10:09:30.000", "play.mjs"), Some(("Play one round".into(), true)), "all have ended: a guess by name");
        assert_eq!(is("10:09:30.000", "other.py"), None, "nothing better than wrong");
        assert_eq!(is("09:00:00.000", "play.mjs"), None, "older than all orders");
        assert_eq!(find(log.as_bytes(), at("10:00:02.000"), "").unwrap().0.said, "Now the tests.");
        assert_eq!(find(log.as_bytes(), at("10:06:00.000"), "").unwrap().0.said, "", "said for another order");
    }

    #[test]
    fn of_two_at_once_the_one_that_names_it() {
        let log = order("a", "10:00:00.000", "node one.mjs", "First") + &order("b", "10:00:00.100", "node two.mjs", "Second");
        assert_eq!(what(&log, "10:00:01.000", "one.mjs"), Some(("First".into(), false)));
        assert_eq!(what(&log, "10:00:01.000", "two.mjs"), Some(("Second".into(), false)));
    }

    #[test]
    fn finds_it_deep_in_a_big_log() {
        let p = std::env::temp_dir().join(format!("diskclean-reason-{}.jsonl", std::process::id()));
        let fill = "x".repeat(9000);
        let mut s = String::new();
        for i in 0..2000 {
            let (h, m, sec) = (i / 3600, i / 60 % 60, i % 60);
            s += &order(&format!("o{i}"), &format!("{h:02}:{m:02}:{sec:02}.000"), &format!("node n{i}.mjs"), &format!("Order {i}"));
            s += &format!("{{\"type\":\"file\",\"text\":\"{fill}\"}}\n");
            s += &result(&format!("o{i}"), &format!("{h:02}:{m:02}:{sec:02}.900"));
        }
        std::fs::write(&p, &s).unwrap();
        for i in [0, 1, 777, 1998, 1999] {
            let t = at("00:00:00.000") + i as f64 + 0.4;
            assert_eq!(read(&p, t, "").map(|o| (o.0.what, o.1)), Some((format!("Order {i}"), false)));
        }
        // Named long before, in the background.
        assert_eq!(read(&p, at("00:20:00.950"), "n900.mjs").map(|o| (o.0.what, o.1)), Some(("Order 900".into(), true)));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn only_plain_ids_and_good_sentences() {
        assert!(logs("../../x").is_empty() && logs("").is_empty());
        assert_eq!((file_in("node play.mjs"), file_in("bash each.sh"), file_in("npm run lint"), file_in("")), ("play.mjs", "each.sh", "lint", ""));
        assert_eq!(first("\nThe fix works. Next: more."), "The fix works.");
        assert_eq!(first("Running it:"), "Running it");
    }

    #[test]
    fn clears_only_its_own_old_copies() {
        let list = std::env::temp_dir().join(format!("diskclean-copies-{}", std::process::id()));
        let gone = std::cell::RefCell::new(Vec::new());
        for (id, now) in [("a", 1000), ("b", 50_000), ("c", 100_000), ("d", 100_001)] {
            tidy(&list, id, now, |o| gone.borrow_mut().push(o.to_string()));
        }
        assert_eq!(*gone.borrow(), ["a"]);
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "50000 b\n100000 c\n100001 d\n");
        std::fs::remove_file(&list).unwrap();
    }

    #[test]
    fn what_the_session_says_about_it() {
        let r = Reason { open: true, active: 1000, ..Reason::default() };
        assert_eq!((r.state(1100), r.state(1000 + 7200)), (None, Some("its session has done nothing for 2h 00m".into())));
        assert_eq!(Reason { open: false, ..r }.state(1100), Some("its session has quit".into()));
    }
}
/// Every order in the logs on this Mac has to be found by its start alone.
#[cfg(test)]
#[test]
#[ignore = "reads the real logs"]
fn real_logs() {
    use std::io::BufRead;
    let mut all: Vec<PathBuf> = std::fs::read_dir(folder().join("projects")).unwrap().flatten().flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "jsonl") && std::fs::metadata(p).unwrap().len() < 200 << 20).collect();
    all.sort_by(|a, b| written(b).total_cmp(&written(a)));
    let (mut n, mut right, mut guess, mut none, mut wrong, mut slow, mut two) = (0, 0, 0, 0, 0, 0f64, 0);
    for p in all.iter().take(60) {
        let mut calls = Vec::new();
        for l in std::io::BufReader::new(File::open(p).unwrap()).lines().map_while(Result::ok) {
            if l.contains("\"call-started\"") && l.contains("\"Bash\"") {
                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                if v["type"] == "call-started" && v["name"] == "Bash" {
                    calls.push((stamp(v["timestamp"].as_str().unwrap()).unwrap(), v["toolUseId"].as_str().unwrap().to_string()));
                }
            }
        }
        let step = (calls.len() / 12).max(1);
        for (i, (t, id)) in calls.iter().enumerate().step_by(step) {
            let at = Instant::now();
            let got = read(p, t + 0.05, "");
            slow = slow.max(at.elapsed().as_secs_f64());
            n += 1;
            match got {
                Some((o, g)) if o.id == *id => { right += 1; guess += g as i32 }
                Some(_) => { wrong += 1; two += (calls.get(i + 1).is_some_and(|c| c.0 - t < 1.0) || i > 0 && t - calls[i - 1].0 < 1.0) as i32 }
                None => none += 1,
            }
        }
    }
    println!("{n} orders: right {right} (guess {guess}), wrong {wrong} (of them two at once {two}), none {none}, slowest {:.0} ms", slow * 1e3);
}
