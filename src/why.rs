//! `diskclean why`: what makes the heat, down to who started it.

use crate::cause::{Cause, Finding, Id, Now, Report, Tally, MACOS, QUIT, SERVICE};
use crate::cli::Args;
use crate::fmt::*;
use crate::past::span;
use crate::parts::Target;
use crate::reason::{Book, Reason};
use crate::{procs, sys, trace};
use std::time::Duration;

/// The state now: from the tracer that always runs, or from a short look of
/// our own. That one knows no history and no parents that have quit.
pub fn now(look: Duration) -> Option<(Report, bool)> {
    if let Some(r) = trace::ask().filter(|r| sys::now() - r.time < 60) {
        return Some((r, true));
    }
    let mut t = trace::Tracer::open()?;
    let since = sys::now();
    t.run_for(look, look);
    Some((t.report(since), false))
}

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Asks these to quit, unless a number belongs to another process by now.
/// Those that ignore it are not forced.
pub fn stop(ids: &[Id]) -> usize {
    let me = std::process::id();
    ids.iter()
        .filter(|i| i.pid > 1 && i.pid != me && procs::one(i.pid).is_some_and(|l| l.start == i.start))
        // SAFETY: sends a signal; no memory is passed.
        .filter(|i| unsafe { kill(i.pid as i32, 15) } == 0)
        .count()
}

/// "12 test browsers · 840 programs started".
pub fn starts(browsers: u32, programs: u32) -> String {
    let mut v = Vec::new();
    if browsers > 0 {
        v.push(format!("{browsers} test browser{} opened", if browsers == 1 { "" } else { "s" }));
    }
    if programs >= 20 {
        v.push(format!("{programs} programs started"));
    }
    v.join(", ")
}

pub fn cost(f: &Finding) -> String {
    let mut v = Vec::new();
    if f.cores >= 0.05 {
        v.push(format!("{:.1} cores", f.cores));
    }
    if f.mem >= 50 << 20 {
        v.push(size(f.mem));
    }
    v.join(", ")
}

pub fn guessed(part: f64, all: f64) -> &'static str {
    if part > all * 0.05 { "≈" } else { "" }
}

/// One owner with everything it had running.
#[derive(Clone, Debug, Default)]
pub struct Group {
    pub name: String,
    /// Watts, or joules for the past.
    pub amount: f64,
    pub guess: f64,
    pub note: String,
    pub parts: Vec<Part>,
    /// To ask about it, if it is one program and has no parts.
    pub target: Option<Target>,
}

#[derive(Clone, Debug, Default)]
pub struct Part {
    pub name: String,
    pub amount: f64,
    pub guess: f64,
    pub note: String,
    /// It opened many browsers or programs.
    pub many: bool,
    pub stop: Vec<Id>,
    pub target: Option<Target>,
}

fn group(rows: Vec<(Cause, Part, u64)>) -> Vec<Group> {
    let mut v: Vec<(Group, u64)> = Vec::new();
    for (c, mut p, mem) in rows {
        // Nothing is known about those that have quit: each stands for itself.
        let alone = c.owner == QUIT || c.job.is_empty() && c.folder.is_empty();
        let name = if c.owner == QUIT { c.text() } else { Cause { job: String::new(), ..c.clone() }.text() };
        p.name = if c.job.is_empty() { "itself".into() } else { c.job.clone() };
        let i = v.iter().position(|g| g.0.name == name).unwrap_or_else(|| {
            v.push((Group { name: name.clone(), ..Group::default() }, 0));
            v.len() - 1
        });
        let (g, m) = &mut v[i];
        g.amount += p.amount;
        g.guess += p.guess;
        *m += mem;
        g.target = p.target.clone().filter(|_| alone && g.parts.is_empty());
        if alone && g.parts.is_empty() && (!p.stop.is_empty() || !p.note.is_empty()) || !alone || !g.parts.is_empty() {
            g.parts.push(p);
        }
    }
    for (g, mem) in &mut v {
        g.parts.sort_by(|a, b| b.amount.total_cmp(&a.amount));
        if g.name == SERVICE {
            g.name = "Background services".into();
        }
        if *mem >= 50 << 20 {
            g.note = size(*mem);
        }
    }
    v.sort_by(|a, b| b.0.amount.total_cmp(&a.0.amount));
    v.into_iter().map(|g| g.0).collect()
}

pub fn groups_now(list: &[Now]) -> Vec<Group> {
    group(
        list.iter()
            .map(|n| {
                let part = Part { amount: n.watts as f64, guess: n.guess as f64, note: starts(n.browser_starts, n.starts), many: n.browser_starts > 0 || n.starts >= 300, stop: n.stop.clone(), target: Some(Target::new(n)), ..Part::default() };
                (n.cause.clone(), part, n.mem)
            })
            .collect(),
    )
}

pub fn groups_past(list: &[(Cause, Tally)]) -> Vec<Group> {
    // Most memory at different times does not add up, so it is left out.
    group(list.iter().map(|(c, t)| (c.clone(), Part { amount: t.joules, guess: t.guess, note: starts(t.browsers, t.starts), many: t.browsers > 0, ..Part::default() }, 0)).collect())
}

/// "Mostly Claude session in web: 62% (node play.js)."
pub fn sentence(g: &Group, all: f64) -> String {
    let part = |x: f64| x * 100.0 / all.max(1e-9);
    let top = g.parts.first().filter(|p| p.name != "itself" && p.amount > g.amount * 0.5).map_or(String::new(), |p| format!(", mainly {}", p.name));
    format!("{} {}: {:.0}% of the heat{top}", if part(g.amount) >= 50.0 { "Mostly" } else { "Most by" }, g.name, part(g.amount))
}

/// "Run the sound checks again (asked 14:02), its session has quit".
pub fn told(r: &Reason) -> String {
    let state = r.state(sys::now()).map_or(String::new(), |s| format!(", {s}"));
    format!("{}{} (asked {}){state}", if r.unsure { "maybe " } else { "" }, r.what, crate::past::clock(r.at))
}

fn print_now(r: &Report, watched: bool) {
    let reasons = Book::default().all(r);
    let why = |ids: &[Id]| ids.first().and_then(|i| reasons.get(i));
    let watts: f32 = r.now.iter().map(|n| n.watts).sum();
    println!("{}  {watts:.1} W by programs (screen and radio not counted)", bold("Hot now"));
    for n in r.now.iter().filter(|n| n.watts >= 0.03).take(12) {
        let watts = format!("{}{:.2} W", guessed(n.guess as f64, n.watts as f64), n.watts);
        let more = starts(n.browser_starts, n.starts);
        println!(
            "  {}{}{}{}{}",
            pad(&watts, 10),
            pad(&format!("{:.2} cores", n.cores), 13),
            pad(&size(n.mem), 9),
            n.cause.text(),
            if more.is_empty() { String::new() } else { dim(&format!("  ({more} in 10 min)")) }
        );
        if let Some(w) = why(&n.stop) {
            println!("  {}{}", pad("", 10), dim(&format!("why: {}  [{}]", told(w), w.pid)));
        }
    }
    println!();
    if r.findings.is_empty() {
        println!("{}  nothing left behind, stuck or started over and over.", bold("Trouble"));
    } else {
        println!("{}", bold("Trouble"));
        for (i, f) in r.findings.iter().enumerate() {
            println!("  {}. {}  {}", i + 1, yellow(&f.text), dim(&cost(f)));
            println!("     {}", dim(&f.detail));
            if let Some(w) = why(&f.stop) {
                println!("     {}", dim(&format!("why: {}  [{}]", told(w), w.pid)));
            }
        }
        if r.findings.iter().any(|f| !f.stop.is_empty()) {
            println!("  {}", dim("diskclean why --stop N stops one of them (asks first)."));
        }
    }
    if !reasons.is_empty() {
        println!("\n{}", dim("why: from Claude's own log on this Mac. `diskclean ask --program NUMBER` with the number in [ ] tells the root cause and asks the session that started it."));
    }
    if !watched {
        println!("\n{}", dim("The menu bar item is not running, so this was only a short look: no history, and nothing known about parents that have quit. `diskclean bar` or the app starts it."));
    }
}

pub fn share(t: &Tally, all: f64) -> f64 {
    if all > 0.0 { t.joules * 100.0 / all } else { 0.0 }
}

fn print_past(from: i64, label: &str) {
    let live = trace::ask();
    let (secs, list) = trace::history(from, sys::now() + 1, live.as_ref());
    if secs < 1.0 {
        println!("Nothing recorded {label}. The menu bar item records it while it runs.");
        return;
    }
    let all: f64 = list.iter().map(|x| x.1.joules).sum();
    println!("{}  {label}: {:.1} Wh by programs, {:.1} W on average, watched for {}", bold("Heat"), all / 3600.0, all / secs, span(secs as i64));
    for (c, t) in list.iter().filter(|x| share(&x.1, all) >= 0.5).take(20) {
        let more = starts(t.browsers, t.starts);
        println!(
            "  {}{}{}{}{}",
            pad(&format!("{}{:.0}%", guessed(t.guess, t.joules), share(t, all)), 6),
            pad(&format!("{:.2} Wh", t.joules / 3600.0), 10),
            pad(&format!("{} of a core", span(t.secs as i64)), 20),
            c.text(),
            if more.is_empty() { String::new() } else { dim(&format!("  ({more})")) }
        );
    }
    if list.iter().any(|x| x.0.owner == MACOS) {
        println!("{}", dim("  ≈ estimated: macOS only shows the energy of your own programs."));
    }
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["--hours", "--days", "--stop"], &["--no-color", "--yes", "-y", "--watch"])?;
    init_color(!a.has("--no-color"));
    if a.has("--watch") {
        println!("Watching. Ctrl-C ends it.");
        return if trace::watch() { Err("the watch ended".into()) } else { Err("the menu bar item or another diskclean watches already".into()) };
    }
    if a.get("--hours").is_some() || a.get("--days").is_some() {
        let hours = if a.get("--days").is_some() { a.num("--days", 1)? * 24 } else { a.num("--hours", 24)? };
        print_past(sys::now() - hours as i64 * 3600, &format!("in the last {}", if hours % 24 == 0 { format!("{} day(s)", hours / 24) } else { format!("{hours} hour(s)") }));
        return Ok(());
    }
    let (r, watched) = now(Duration::from_secs(4)).ok_or("could not watch the processes")?;
    if a.get("--stop").is_none() {
        print_now(&r, watched);
        return Ok(());
    }
    let n = a.num("--stop", 0)? as usize;
    let f = r.findings.get(n.wrapping_sub(1)).ok_or(format!("there is no finding {n}; `diskclean why` lists them"))?;
    if f.stop.is_empty() {
        return Err(format!("{}: this belongs to macOS and can not be stopped from here", f.text));
    }
    println!("{}  {}\n{}", yellow(&f.text), dim(&cost(f)), dim(&f.detail));
    if !(a.has("--yes") || a.has("-y")) {
        print!("Ask {} process(es) to quit? Unsaved work in them is lost. [y/N] ", f.stop.len());
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
        if !s.trim().eq_ignore_ascii_case("y") {
            println!("Nothing stopped.");
            return Ok(());
        }
    }
    println!("Asked {} of {} process(es) to quit.", stop(&f.stop), f.stop.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(owner: &str, job: &str, folder: &str, watts: f32) -> Now {
        Now { cause: Cause { owner: owner.into(), job: job.into(), folder: folder.into() }, watts, mem: 100 << 20, ..Now::default() }
    }

    #[test]
    fn one_group_for_each_session_and_app() {
        let list = [now("Claude session", "node play.js", "web", 2.0), now("Chrome", "", "", 1.5), now("Claude session", "", "web", 0.5), now("Claude session", "node play.js", "shop", 1.0), now(QUIT, "node x.js", "lab", 0.2), now(QUIT, "node y.js", "lab", 0.1)];
        let g = groups_now(&list);
        let names: Vec<&str> = g.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Claude session in web", "Chrome", "Claude session in shop", "node x.js in lab", "node y.js in lab"]);
        assert_eq!((g[0].amount, g[0].parts.len(), g[0].note.as_str()), (2.5, 2, "200 MB"));
        assert_eq!((g[0].parts[0].name.as_str(), g[0].parts[1].name.as_str(), g[1].parts.len()), ("node play.js", "itself", 0));
        assert_eq!(sentence(&g[0], 5.3), "Most by Claude session in web: 47% of the heat, mainly node play.js");
        assert_eq!(sentence(&g[1], 2.0), "Mostly Chrome: 75% of the heat");
    }

    #[test]
    fn stop_only_the_very_same_process() {
        let mut kid = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let l = procs::one(kid.id()).unwrap();
        assert_eq!(stop(&[Id { pid: l.pid, start: (l.start.0 - 1, l.start.1) }, Id { pid: 1, start: (0, 0) }]), 0, "the number was used again, and never pid 1");
        assert!(kid.try_wait().unwrap().is_none());
        assert_eq!(stop(&[Id { pid: l.pid, start: l.start }]), 1);
        assert!(!kid.wait().unwrap().success());
    }
}
