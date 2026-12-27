//! `diskclean why`: what makes the heat, down to who started it.

use crate::cause::{Finding, Id, Report, Tally, MACOS};
use crate::cli::Args;
use crate::fmt::*;
use crate::past::span;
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

fn print_now(r: &Report, watched: bool) {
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
    }
    println!();
    if r.findings.is_empty() {
        println!("{}  nothing left behind, stuck or started over and over.", bold("Trouble"));
    } else {
        println!("{}", bold("Trouble"));
        for (i, f) in r.findings.iter().enumerate() {
            println!("  {}. {}  {}", i + 1, yellow(&f.text), dim(&cost(f)));
            println!("     {}", dim(&f.detail));
        }
        if r.findings.iter().any(|f| !f.stop.is_empty()) {
            println!("  {}", dim("diskclean why --stop N stops one of them (asks first)."));
        }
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
