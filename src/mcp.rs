//! `diskclean mcp`: a Model Context Protocol server on stdin/stdout, so
//! Claude Code, Claude Desktop, Codex or any MCP client can read this Mac's
//! state and history and, with the user's approval, clean up.
//!
//! Cleanup is two steps. `clean_preview` returns the exact list and a token;
//! `clean_run` then shows the user a macOS dialog with that list and deletes
//! nothing unless they click Clean there. The AI never approves on its own.

use crate::brain;
use crate::clean::{self, Action, Tier};
use crate::fmt::{dur, size};
use crate::monitor::{self, Monitor};
use crate::past::{self, parse_time, stamp};
use crate::{docker, record, sys};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

const PREVIEW_TTL: i64 = 15 * 60;

const INSTRUCTIONS: &str = "diskclean watches this Mac: CPU, memory, battery, disk, Docker and \
the apps behind them, with a minute-by-minute history and the Mac's own normal levels. \
Use the tools for facts instead of guessing, and say when there is not enough history. \
Times are local. CPU for an app is in cores (1.0 = one full core); total CPU is a percent of all cores. \
To free space: clean_plan, then clean_preview with the ids you suggest, show the user that list, \
then clean_run. clean_run asks the user in a macOS dialog; never say something was deleted unless \
clean_run reports it.";

fn tools() -> Value {
    let none = json!({"type": "object", "properties": {}, "additionalProperties": false});
    let range = |default: &str| {
        json!({"type": "object", "properties": {
            "from": {"type": "string", "description": format!("Start: '15:00' (today), '2026-12-09 14:00', '3h' or '2d' ago. Default: {default}.")},
            "to": {"type": "string", "description": "End, same forms. Default: now."}
        }, "additionalProperties": false})
    };
    json!([
        {"name": "status_now", "description": "Live state of this Mac right now: CPU, memory and swap, battery, disk free, the busiest apps with their normal CPU, Docker, and warnings. Takes about 2 seconds.", "inputSchema": none},
        {"name": "history", "description": "What happened over a time range, from the recorder (one sample a minute): average and peak CPU, memory, battery used, disk free change, network, the apps that used most CPU (heat) and most CPU on battery (drain) compared with their normal, the busiest hours, and alerts. Use for questions like 'why was it hot at 3pm' or 'what drained the battery today'.", "inputSchema": range("24 hours ago")},
        {"name": "why_hot", "description": "The root cause of heat and battery drain: energy of every process counted for whoever started it, e.g. 'node play.js' run by a 'Claude session' in folder 'web', with the test (headless) browsers it opened kept apart from the user's own browser. Also trouble found: programs left behind after what started them quit, the same thing opened again and again, a core kept busy for long. For programs a Claude session started, 'claude_started_it_to' tells what for, from that session's log, and if the session still works. FIRST choice for 'why is it hot / draining / slow', 'which Claude session', 'what opens Chrome'. No arguments: now. With from (and to): sums over that time. To stop something the user opens Why hot? (Cmd-Y) in diskclean or runs `diskclean why --stop N`; you can not.", "inputSchema": range("now")},
        {"name": "blame", "description": "Who used the battery, made the heat and filled the memory over a time range: battery percent per app (an estimate from this Mac's own watts-per-core fit; includes screen/idle, macOS system processes and sleep), extra watts per app, and memory footprint per app including while memory pressure was high. Use for 'why does my battery drain', 'why is it hot', 'what eats my RAM'. Default: last 3 days.", "inputSchema": range("3 days ago")},
        {"name": "unusual", "description": "What is out of line with this Mac's own normal over the 7 days before: apps using far more CPU than usual or new heavy apps, total CPU, swap, battery drain.", "inputSchema": range("15 minutes ago")},
        {"name": "disk_forecast", "description": "Disk free now, change over a day and a week, how fast space is used (with and without cleanups), days until only 10 GB is left, and which watched folders grew or shrank in the last day and week.", "inputSchema": none},
        {"name": "clean_plan", "description": "What can be cleaned now: id, size, 'safe' (comes back by itself, e.g. caches) or 'review' (loses something the user may want), blocked items and notes. Pass ids to clean_preview.", "inputSchema": none},
        {"name": "process_info", "description": "Find running processes by name, app name or pid: which app they belong to, CPU, memory, how long they have run, parent process and path.", "inputSchema": {"type": "object", "properties": {"query": {"type": "string", "description": "Process or app name (part of it is fine), or a pid."}}, "required": ["query"], "additionalProperties": false}},
        {"name": "docker", "description": "Docker details: whether it runs, VM CPUs and memory and its current use, running containers with CPU and memory, and disk used by images, containers, volumes and build cache with what can be reclaimed. Also the Docker guard: whether the VM holds memory it does not need (idle containers blocking Resource Saver) or has limits too big for this Mac, with the fix command.", "inputSchema": none},
        {"name": "clean_preview", "description": "Prepare a cleanup without deleting anything. Returns the exact folders and Docker commands for the given ids, sizes, a total and a one-time token for clean_run (valid 15 minutes). Show the list to the user.", "inputSchema": {"type": "object", "properties": {"ids": {"type": "array", "items": {"type": "string"}, "description": "Item ids from clean_plan."}}, "required": ["ids"], "additionalProperties": false}},
        {"name": "clean_run", "description": "Run a cleanup prepared by clean_preview. diskclean shows the user a macOS dialog with the exact list and deletes nothing unless they click Clean there. Returns what was freed, or that the user declined.", "inputSchema": {"type": "object", "properties": {"token": {"type": "string"}}, "required": ["token"], "additionalProperties": false}}
    ])
}

/// Folder paths and process paths are left out when the user turned on
/// `diskclean ai hide-names on`.
pub fn hide_names_file() -> PathBuf {
    crate::paths::config_dir().join("ai-hide-names")
}

fn hide() -> bool {
    hide_names_file().exists()
}

fn range(args: &Value, default_back: i64) -> Result<(i64, i64), String> {
    let now = sys::now();
    let get = |k: &str| args.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
    let from = match get("from") {
        Some(s) => parse_time(s, now).ok_or(format!("could not read time '{s}'"))?,
        None => now - default_back,
    };
    let to = match get("to") {
        Some(s) => parse_time(s, now).ok_or(format!("could not read time '{s}'"))?,
        None => now,
    };
    if to <= from {
        return Err("'to' must be after 'from'".into());
    }
    Ok((from, to))
}

/// Two decimals, so 1.149999976 prints as 1.15.
fn r2(x: f32) -> f64 {
    (x as f64 * 100.0).round() / 100.0
}

fn signed(b: i64) -> String {
    if b < 0 {
        format!("-{}", size(b.unsigned_abs()))
    } else {
        format!("+{}", size(b as u64))
    }
}

fn snapshot(full: bool) -> Result<Monitor, String> {
    let mut m = Monitor::new(false)?;
    std::thread::sleep(Duration::from_millis(1000));
    if full {
        m.collect_once();
    } else {
        m.refresh();
    }
    Ok(m)
}

fn status_now() -> Result<Value, String> {
    let m = snapshot(true)?;
    let s = &m.snap;
    let slow = m.slow.lock().unwrap();
    let samples = record::load_samples();
    let now = sys::now();
    let norm = brain::normals(&samples, now - 7 * 86400, now - 3600);
    let mut hist = monitor::History::default();
    hist.cpu.push_back(s.cpu.round() as u64);
    let mut apps = s.apps.clone();
    apps.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    let busy: Vec<Value> = apps
        .iter()
        .take(8)
        .map(|a| {
            let n = norm.get(&a.name);
            json!({"app": a.name, "cores": r2(a.cpu / 100.0), "memory": size(a.mem),
                   "normal_cores": n.map(|n| r2(n.median)), "high_cores": n.map(|n| r2(n.p90))})
        })
        .collect();
    apps.sort_by(|a, b| b.mem.cmp(&a.mem));
    let mem: Vec<Value> = apps.iter().take(5).map(|a| json!({"app": a.name, "memory": size(a.mem)})).collect();
    let battery = slow.battery.as_ref().map(|b| {
        json!({"percent": b.percent, "plugged_in": b.on_ac, "charging": b.charging, "watts": (b.watts * 10.0).round() / 10.0,
               "minutes_left": b.to_empty, "health_percent": b.health, "cycles": b.cycles})
    });
    let warnings: Vec<String> = monitor::insights(s, &slow, &hist).into_iter().map(|(_, t)| t).collect();
    Ok(json!({
        "time": stamp(now),
        "cpu_percent": s.cpu.round(), "cores": s.cores.len(), "load": s.load,
        "memory": {"used": size(s.mem_used), "total": size(s.mem_total), "swap": size(s.swap_used),
                   "pressure": match slow.pressure { 4 => "critical", 2 => "high", 1 => "normal", _ => "unknown" }},
        "battery": battery,
        "disk": slow.disk.as_ref().map(|d| json!({"free": size(d.avail), "total": size(d.total)})),
        "busiest_apps": busy, "biggest_memory": mem,
        "thermal": slow.power.thermal,
        "docker_running": slow.docker.as_ref().is_some_and(|d| d.running),
        "warnings": warnings,
        "recording_history": record::installed(),
    }))
}

fn history(args: &Value) -> Result<Value, String> {
    let (from, to) = range(args, 86400)?;
    let samples = record::load_samples();
    let s = past::summarize_range(&samples, record::load_alerts(), from, to);
    if s.samples == 0 {
        return Ok(json!({"from": stamp(from), "to": stamp(to), "samples": 0,
            "note": if record::installed() { "No samples in this range (the Mac was asleep or off)." } else { "History recording is off: run `diskclean record --install`." }}));
    }
    let norm = brain::normals(&samples, from - 7 * 86400, from);
    let awake = s.awake.max(1) as f64;
    let apps = |v: &[(String, f64)]| -> Vec<Value> {
        v.iter()
            .filter(|(_, cs)| *cs >= 30.0)
            .take(8)
            .map(|(a, cs)| {
                let n = norm.get(brain::alias(a));
                json!({"app": brain::alias(a), "core_minutes": (cs / 60.0).round(), "avg_cores": ((cs / awake) * 100.0).round() / 100.0,
                       "normal_cores": n.map(|n| r2(n.median)), "high_cores": n.map(|n| r2(n.p90))})
            })
            .collect()
    };
    // Busiest hours with the app behind each.
    let mut hours: std::collections::BTreeMap<i64, (f64, usize, std::collections::HashMap<&str, f64>)> = Default::default();
    let off = past::utc_offset(from);
    for x in samples.iter().filter(|x| x.time >= from && x.time < to) {
        let e = hours.entry((x.time + off).div_euclid(3600)).or_default();
        e.0 += x.cpu as f64;
        e.1 += 1;
        for (a, c) in &x.apps_cpu {
            *e.2.entry(a).or_default() += *c as f64;
        }
    }
    let mut hv: Vec<(i64, f64, String)> = hours
        .into_iter()
        .map(|(h, (sum, n, apps))| {
            let top = apps.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map(|(a, c)| format!("{a} ({:.1} cores)", c / n as f64)).unwrap_or_default();
            (h * 3600 - off, sum / n as f64, top)
        })
        .collect();
    hv.sort_by(|a, b| b.1.total_cmp(&a.1));
    let busiest: Vec<Value> = hv.iter().take(3).map(|(t, c, top)| json!({"hour": stamp(*t), "cpu_percent": c.round(), "top_app": top})).collect();
    let (found, _) = brain::unusual(&samples, from, to);
    Ok(json!({
        "from": stamp(from), "to": stamp(to), "samples": s.samples, "recorded": past::span(s.awake),
        "cpu": {"avg_percent": s.cpu_avg.round(), "peak_percent": s.cpu_peak.0.round(), "peak_at": stamp(s.cpu_peak.1)},
        "memory": {"avg_used_percent": s.mem_avg_pct.round(), "max_swap": size(s.swap_max), "high_pressure_for": past::span(s.pressure_high)},
        "battery": if s.on_battery > 0 { json!({"on_battery_for": past::span(s.on_battery), "percent_used": s.battery_used, "avg_watts": (s.battery_avg_w * 10.0).round() / 10.0}) } else { json!("plugged in the whole time") },
        "disk_free": {"start": size(s.disk_first), "end": size(s.disk_last), "change": signed(s.disk_last as i64 - s.disk_first as i64), "lowest": size(s.disk_min.0), "lowest_at": stamp(s.disk_min.1)},
        "network": {"in": size(s.net_in), "out": size(s.net_out)},
        "most_cpu": apps(&s.top_cpu),
        "most_cpu_on_battery": apps(&s.top_cpu_battery),
        "busiest_hours": busiest,
        "unusual": found.iter().map(|f| f.text.clone()).collect::<Vec<_>>(),
        "alerts": s.alerts.iter().map(|a| json!({"time": stamp(a.time), "text": a.text})).collect::<Vec<_>>(),
    }))
}

fn blame(args: &Value) -> Result<Value, String> {
    let (from, to) = range(args, 3 * 86400)?;
    let samples = record::load_samples();
    let r = crate::blame::report(&samples, from, to);
    let m = r.model;
    let battery = r.battery.as_ref().map(|b| {
        json!({
            "used_percent": b.used_awake + b.used_asleep,
            "used_asleep_percent": b.used_asleep,
            "awake_on_battery": crate::past::span(b.awake_secs),
            "avg_watts": r2(b.avg_w as f32),
            "by_app": b.apps.iter().filter(|e| e.battery_pct >= 0.5).take(12).map(|e| json!({
                "what": e.app, "battery_percent": r2(e.battery_pct as f32), "share_of_awake_energy": r2(e.share as f32),
                "tip": brain::tip(&e.app, false)})).collect::<Vec<_>>(),
        })
    });
    let memory = r.memory.as_ref().map(|mb| {
        json!({
            "ram": size(mb.mem_total),
            "high_pressure_for": crate::past::span(mb.tight_secs),
            "max_swap": size(mb.swap_max),
            "old_measure_note": mb.old_measure.then_some("Samples before 0.8 recorded resident size, far too low for VMs such as Docker; treat VM numbers as unknown."),
            "by_app": mb.apps.iter().filter(|a| a.peak >= 200 << 20).take(12).map(|a| json!({
                "app": a.app, "typical": size(a.typical), "peak": size(a.peak),
                "when_memory_tight": (mb.tight_secs > 0).then(|| size(a.when_tight)),
                "share_of_used_when_tight": (mb.tight_secs > 0).then(|| r2(a.tight_share as f32)),
                "tip": brain::tip(&a.app, true)})).collect::<Vec<_>>(),
        })
    });
    Ok(json!({
        "from": stamp(from), "to": stamp(to),
        "power_model": {"idle_watts": r2(m.base as f32), "watts_per_busy_core": r2(m.per_core as f32), "fitted_to_this_mac": m.fitted},
        "battery": battery.unwrap_or_else(|| json!("less than 15 minutes awake on battery in this range")),
        "heat": r.heat.iter().filter(|h| h.1 >= 0.1).take(8).map(|(a, avg, peak)| json!({"app": a, "avg_extra_watts": r2(*avg as f32), "max_watts": r2(*peak as f32)})).collect::<Vec<_>>(),
        "memory": memory,
    }))
}

/// Names for the AI. With hidden names a folder becomes "project 1" and a
/// script only the kind of program it is.
struct Names {
    hide: bool,
    seen: std::cell::RefCell<Vec<String>>,
}

impl Names {
    fn folder(&self, f: &str) -> Option<String> {
        if f.is_empty() || !self.hide {
            return (!f.is_empty()).then(|| f.to_string());
        }
        let mut seen = self.seen.borrow_mut();
        let i = seen.iter().position(|s| s == f).unwrap_or_else(|| {
            seen.push(f.to_string());
            seen.len() - 1
        });
        Some(format!("project {}", i + 1))
    }

    fn job(&self, c: &crate::cause::Cause) -> Option<String> {
        let j = c.job.as_str();
        if j.is_empty() || c.owner == crate::cause::MACOS || !self.hide || j.starts_with("test ") || j == "shell commands" {
            return (!j.is_empty()).then(|| j.to_string());
        }
        Some(format!("{} (name hidden)", j.split(' ').next().unwrap_or("program")))
    }

    /// A finding in words, without names.
    fn finding(&self, f: &crate::cause::Finding) -> String {
        use crate::cause::Sort;
        if !self.hide {
            return format!("{}. {}", f.text, f.detail);
        }
        match f.sort {
            Sort::Left => format!("{} process(es) left behind by something that has quit (name hidden)", f.stop.len()),
            Sort::Again => "a program starts the same thing again and again (name hidden)".into(),
            Sort::Stuck => "a program keeps a whole core busy for long (name hidden)".into(),
        }
    }
}

fn why_hot(args: &Value) -> Result<Value, String> {
    use crate::{trace, why};
    let names = Names { hide: hide(), seen: Default::default() };
    let note = "Watts of programs only: screen, radios and memory belong to no program. Energy of macOS's own processes is estimated.";
    let some = |n: u32| (n > 0).then_some(n);
    if args.get("from").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
        let (from, to) = range(args, 86400)?;
        let live = trace::ask();
        let (secs, list) = trace::history(from, to, live.as_ref());
        if secs < 1.0 {
            return Err("nothing recorded in that time: the menu bar item records this while it runs (since version 0.18)".into());
        }
        let all: f64 = list.iter().map(|x| x.1.joules).sum();
        return Ok(json!({
            "from": stamp(from), "to": stamp(to), "watched_for": crate::past::span(secs as i64), "note": note,
            "avg_watts": r2((all / secs) as f32), "watt_hours": r2((all / 3600.0) as f32),
            "by_cause": list.iter().filter(|x| why::share(&x.1, all) >= 0.5 || x.1.browsers > 0).take(25).map(|(c, t)| json!({
                "started_by": c.owner, "folder": names.folder(&c.folder), "what": names.job(c), "percent": r2(why::share(t, all) as f32),
                "watt_hours": r2((t.joules / 3600.0) as f32), "cpu_time": crate::past::span(t.secs as i64),
                "programs_started": some(t.starts), "test_browsers_opened": some(t.browsers), "peak_memory": size(t.mem)})).collect::<Vec<_>>(),
        }));
    }
    let (r, watched) = why::now(Duration::from_secs(3)).ok_or("could not watch the processes")?;
    // What Claude called a command can hold any name.
    let reasons = if names.hide { Default::default() } else { crate::reason::Book::default().all(&r) };
    let told = |ids: &[crate::cause::Id]| ids.first().and_then(|i| reasons.get(i)).map(|w| json!({"purpose": w.what, "asked_at": stamp(w.at), "guess": w.unsure.then_some(true), "session_now": w.state(sys::now())}));
    Ok(json!({
        "time": stamp(r.time), "note": note,
        "limit": (!watched).then_some("The menu bar item is not running, so this was only a 3 second look: parents that have quit are unknown."),
        "program_watts": r2(r.now.iter().map(|n| n.watts).sum()),
        "by_cause": r.now.iter().filter(|n| n.watts >= 0.02 || n.browser_starts > 0 || n.mem > 1 << 30).take(25).map(|n| json!({
            "started_by": n.cause.owner, "folder": names.folder(&n.cause.folder), "what": names.job(&n.cause), "watts": r2(n.watts), "cores": r2(n.cores), "memory": size(n.mem),
            "processes": n.procs, "test_browsers_open": some(n.test_browsers), "test_browsers_opened_last_10_min": some(n.browser_starts), "programs_started_last_10_min": some(n.starts),
            "about": crate::cause::about(&n.cause.job), "claude_started_it_to": told(&n.stop)})).collect::<Vec<_>>(),
        "trouble": r.findings.iter().map(|f| json!({"what": names.finding(f), "cost": why::cost(f), "can_be_stopped": !f.stop.is_empty(), "claude_started_it_to": told(&f.stop)})).collect::<Vec<_>>(),
    }))
}

fn unusual(args: &Value) -> Result<Value, String> {
    let (from, to) = range(args, 15 * 60)?;
    let samples = record::load_samples();
    let (found, base) = brain::unusual(&samples, from, to);
    let note = if base < 120 {
        Some(format!("Only {base} samples in the 7 days before; about 2 hours of history is the minimum and a few days gives good normals."))
    } else if found.is_empty() {
        Some("Everything is within this Mac's normal range.".to_string())
    } else {
        None
    };
    Ok(json!({"from": stamp(from), "to": stamp(to), "baseline_samples": base,
              "findings": found.iter().map(|f| f.text.clone()).collect::<Vec<_>>(), "note": note}))
}

fn disk_forecast() -> Result<Value, String> {
    let samples = record::load_samples();
    let now = sys::now();
    let disk = sys::disk();
    let f = brain::forecast(&samples, now);
    let hist = record::load_spot_history();
    let grew = |from: i64| -> Vec<Value> {
        brain::growth(&hist, from).into_iter().take(8).map(|(l, a, b)| json!({"place": l, "change": signed(b as i64 - a as i64), "now": size(b)})).collect()
    };
    let mut latest: Vec<&record::SpotRec> = Vec::new();
    if let Some(t) = hist.last().map(|r| r.time) {
        latest = hist.iter().filter(|r| r.time == t).collect();
        latest.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    }
    let days = |d: Option<f64>| d.map(|d| (d * 10.0).round() / 10.0);
    Ok(json!({
        "free": disk.as_ref().map(|d| size(d.avail)), "total": disk.as_ref().map(|d| size(d.total)),
        "change_last_day": f.as_ref().and_then(|f| f.change_day).map(signed),
        "change_last_week": f.as_ref().and_then(|f| f.change_week).map(signed),
        "net_trend_per_day": f.as_ref().map(|f| signed(f.net_per_day as i64)),
        "used_per_day_without_cleanups": f.as_ref().map(|f| size(f.used_per_day as u64)),
        "days_until_10gb_left_at_trend": f.as_ref().and_then(|f| days(f.days_net)),
        "days_until_10gb_left_without_cleanups": f.as_ref().and_then(|f| days(f.days_no_cleanup)),
        "history_days": f.as_ref().map(|f| (f.span_days * 10.0).round() / 10.0),
        "folders_changed_last_day": grew(now - 86400),
        "folders_changed_last_week": grew(now - 7 * 86400),
        "watched_places": latest.iter().take(12).map(|r| json!({"place": r.label, "size": size(r.bytes)})).collect::<Vec<_>>(),
        "watched_measured_at": hist.last().map(|r| stamp(r.time)),
    }))
}

fn plan_items() -> Vec<clean::Item> {
    let dk = docker::usage();
    clean::plan(24, None, dk.as_deref())
}

fn item_json(it: &clean::Item) -> Value {
    json!({"id": it.id, "what": it.what, "size": it.bytes.map(size),
           "kind": match (&it.action, it.tier) { (Action::Blocked, _) => "blocked", (_, Tier::Safe) => "safe", (_, Tier::Review) => "review" },
           "note": it.note})
}

fn clean_plan() -> Result<Value, String> {
    let items = plan_items();
    let review: u64 = items.iter().filter(|i| i.tier == Tier::Review && !matches!(i.action, Action::Blocked)).filter_map(|i| i.bytes).sum();
    Ok(json!({"items": items.iter().map(item_json).collect::<Vec<_>>(),
              "safe_total": size(clean::safe_total(&items)), "review_total": size(review)}))
}

fn process_info(args: &Value) -> Result<Value, String> {
    let q = args.get("query").and_then(Value::as_str).map(str::trim).filter(|q| !q.is_empty()).ok_or("query is required")?;
    let m = snapshot(false)?;
    let ql = q.to_lowercase();
    let pid: Option<u32> = q.parse().ok();
    let mut hits: Vec<&monitor::Proc> = m
        .snap
        .procs
        .iter()
        .filter(|p| Some(p.pid) == pid || p.name.to_lowercase().contains(&ql) || p.app.to_lowercase().contains(&ql))
        .collect();
    hits.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    let total = hits.len();
    let name_of = |pid: u32| m.snap.procs.iter().find(|p| p.pid == pid).map(|p| p.name.clone());
    let list: Vec<Value> = hits
        .iter()
        .take(15)
        .map(|p| {
            json!({"pid": p.pid, "name": p.name, "app": p.app, "cores": r2(p.cpu / 100.0), "memory": size(p.mem),
                   "running_for": if p.runtime > m.snap.uptime { None } else { Some(dur(p.runtime)) },
                   "parent": name_of(p.ppid).map(|n| format!("{n} ({})", p.ppid)),
                   "path": if hide() { None } else { Some(p.exe.clone()) }})
        })
        .collect();
    Ok(json!({"query": q, "matches": total, "processes": list}))
}

fn docker_tool() -> Result<Value, String> {
    let m = snapshot(true)?;
    let slow = m.slow.lock().unwrap();
    let vm = m.snap.apps.iter().find(|a| a.name == monitor::DOCKER_VM);
    let Some(d) = slow.docker.as_ref() else { return Ok(json!({"running": false})) };
    Ok(json!({
        "running": d.running,
        "vm": {"cpus": d.vm_cpus, "memory_limit": d.vm_mem.map(size), "cores_now": vm.map(|a| r2(a.cpu / 100.0)), "memory_now": vm.map(|a| size(a.mem))},
        "containers": d.containers.iter().map(|c| json!({"name": c.name, "cpu_percent": r2(c.cpu), "memory": c.mem, "net": c.net, "disk_io": c.block})).collect::<Vec<_>>(),
        "disk": d.df.iter().map(|r| json!({"type": r.kind, "count": r.count, "active": r.active, "size": size(r.size), "reclaimable": size(r.reclaimable)})).collect::<Vec<_>>(),
        "guard": crate::guard::findings(&crate::guard::gather()).iter().map(|f| json!({
            "finding": f.text,
            "fix_command": f.action.as_ref().map(|a| format!("diskclean {}", a.args().join(" "))),
            "fix_does": f.action.as_ref().map(|a| a.explain())})).collect::<Vec<_>>(),
        "guard_note": "Fixes change Docker and stop containers: suggest the command to the user; do not run it yourself.",
    }))
}

fn preview_file() -> PathBuf {
    record::data_dir().join("ai-preview.json")
}

fn token() -> String {
    let mut b = [0u8; 12];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = std::io::Read::read_exact(&mut f, &mut b);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn clean_preview(args: &Value) -> Result<Value, String> {
    let ids: Vec<String> = args.get("ids").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err("give at least one id from clean_plan".into());
    }
    let items = plan_items();
    let mut picked = Vec::new();
    let mut problems = Vec::new();
    for id in &ids {
        match items.iter().find(|i| &i.id == id) {
            None => problems.push(format!("{id}: nothing to clean right now (or unknown id)")),
            Some(i) if matches!(i.action, Action::Blocked) => problems.push(format!("{id}: blocked, {}", i.note)),
            Some(i) => picked.push(i),
        }
    }
    if picked.is_empty() {
        return Err(problems.join("; "));
    }
    let total: u64 = picked.iter().filter_map(|i| i.bytes).sum();
    let tok = token();
    let keep: Vec<&str> = picked.iter().map(|i| i.id.as_str()).collect();
    std::fs::create_dir_all(record::data_dir()).map_err(|e| e.to_string())?;
    std::fs::write(preview_file(), json!({"token": tok, "time": sys::now(), "ids": keep}).to_string()).map_err(|e| e.to_string())?;
    let list: Vec<Value> = picked
        .iter()
        .map(|i| {
            let t = clean::targets(i);
            let mut v = item_json(i);
            if hide() && matches!(i.action, Action::Remove(_)) {
                v["removes"] = json!(format!("{} folder(s) or file(s)", t.len()));
            } else {
                v["removes"] = json!(t.iter().take(15).collect::<Vec<_>>());
                if t.len() > 15 {
                    v["and_more"] = json!(t.len() - 15);
                }
            }
            v
        })
        .collect();
    Ok(json!({"items": list, "total": size(total), "skipped": problems, "token": tok,
              "next": "Show this list to the user. clean_run with the token asks them in a macOS dialog before deleting anything."}))
}

/// Shows the macOS dialog; true only if the user clicked Clean.
fn approve(client: &str, lines: &[String], total: u64) -> Result<bool, String> {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let text = format!(
        "{} asks diskclean to clean:\n\n{}\n\nTotal about {}. Nothing is deleted unless you click Clean.",
        client,
        lines.join("\n"),
        size(total)
    );
    let script = format!(
        "display dialog \"{}\" with title \"diskclean\" buttons {{\"Cancel\", \"Clean\"}} default button \"Cancel\" cancel button \"Cancel\" with icon caution giving up after 120",
        esc(&text)
    );
    let out = std::process::Command::new("osascript").args(["-e", &script]).output().map_err(|e| format!("could not show the dialog: {e}"))?;
    let s = String::from_utf8_lossy(&out.stdout);
    Ok(out.status.success() && s.contains("button returned:Clean") && !s.contains("gave up:true"))
}

fn clean_run(args: &Value, client: &str) -> Result<Value, String> {
    let tok = args.get("token").and_then(Value::as_str).ok_or("token is required")?;
    let saved: Value = std::fs::read_to_string(preview_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or("no cleanup was prepared; call clean_preview first")?;
    if saved["token"].as_str() != Some(tok) {
        return Err("unknown or replaced token; call clean_preview again".into());
    }
    if sys::now() - saved["time"].as_i64().unwrap_or(0) > PREVIEW_TTL {
        return Err("the preview expired; call clean_preview again".into());
    }
    // One use only.
    let _ = std::fs::remove_file(preview_file());
    let ids: Vec<String> = saved["ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
    // Measure again: sizes and folders may have changed since the preview.
    let items = plan_items();
    let picked: Vec<&clean::Item> = items.iter().filter(|i| ids.contains(&i.id) && !matches!(i.action, Action::Blocked)).collect();
    if picked.is_empty() {
        return Ok(json!({"cleaned": [], "note": "Nothing from the preview is left to clean."}));
    }
    let total: u64 = picked.iter().filter_map(|i| i.bytes).sum();
    let lines: Vec<String> = picked
        .iter()
        .map(|i| format!("• {} ({}){}", i.what, i.bytes.map_or("size unknown".into(), size), if i.tier == Tier::Review { " - review: " .to_string() + &i.note } else { String::new() }))
        .collect();
    if !approve(client, &lines, total)? {
        return Ok(json!({"cleaned": [], "approved": false, "note": "The user declined (or did not answer within 2 minutes). Nothing was deleted."}));
    }
    let before = sys::disk().map(|d| d.avail);
    let results: Vec<Value> = picked
        .iter()
        .filter_map(|i| clean::execute_quiet(i).map(|r| match r {
            Ok(m) => json!({"id": i.id, "ok": true, "result": m}),
            Err(m) => json!({"id": i.id, "ok": false, "error": m}),
        }))
        .collect();
    let after = sys::disk().map(|d| d.avail);
    Ok(json!({"approved": true, "cleaned": results,
              "freed": match (before, after) { (Some(b), Some(a)) => Some(size(a.saturating_sub(b))), _ => None },
              "free_now": after.map(size)}))
}

/// Runs one tool; errors become tool results the AI can read.
pub fn call(name: &str, args: &Value, client: &str) -> Result<Value, String> {
    match name {
        "status_now" => status_now(),
        "history" => history(args),
        "unusual" => unusual(args),
        "blame" => blame(args),
        "why_hot" => why_hot(args),
        "disk_forecast" => disk_forecast(),
        "clean_plan" => clean_plan(),
        "process_info" => process_info(args),
        "docker" => docker_tool(),
        "clean_preview" => clean_preview(args),
        "clean_run" => clean_run(args, client),
        _ => Err(format!("unknown tool {name}")),
    }
}

fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Handles one JSON-RPC message; `None` for notifications.
fn handle(msg: &Value, client: &mut String) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            if let Some(n) = params.pointer("/clientInfo/name").and_then(Value::as_str) {
                *client = n.to_string();
            }
            let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18");
            reply(&id, json!({"protocolVersion": version, "capabilities": {"tools": {"listChanged": false}},
                              "serverInfo": {"name": "diskclean", "version": env!("CARGO_PKG_VERSION")},
                              "instructions": INSTRUCTIONS}))
        }
        "ping" => reply(&id, json!({})),
        "tools/list" => reply(&id, json!({"tools": tools()})),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, err) = match call(name, &args, client) {
                Ok(v) => (v.to_string(), false),
                Err(e) => (e, true),
            };
            reply(&id, json!({"content": [{"type": "text", "text": text}], "isError": err}))
        }
        _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {method}")}}),
    })
}

pub fn run(raw: &[String]) -> Result<(), String> {
    // `diskclean mcp call TOOL [JSON]`: run one tool and print its result.
    if raw.first().map(String::as_str) == Some("call") {
        let name = raw.get(1).ok_or("usage: diskclean mcp call TOOL ['{\"arg\": ...}']")?;
        let args: Value = match raw.get(2) {
            Some(a) => serde_json::from_str(a).map_err(|e| format!("arguments are not JSON: {e}"))?,
            None => json!({}),
        };
        let v = call(name, &args, "diskclean")?;
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return Ok(());
    }
    if let Some(x) = raw.first() {
        return Err(format!("unknown option for mcp: {x} (use `call TOOL [JSON]`, or no arguments to serve)"));
    }
    let mut client = "An AI assistant".to_string();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg, &mut client),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(a) = answer {
            let _ = writeln!(out, "{a}");
            let _ = out.flush();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_names_stay_here() {
        use crate::cause::{Cause, Finding, Sort, MACOS};
        let c = |owner: &str, job: &str| Cause { owner: owner.into(), job: job.into(), folder: "secret-plan".into() };
        let f = Finding { sort: Sort::Left, text: "node secret.js runs on".into(), detail: "Started by Claude session in secret-plan.".into(), cores: 1.0, mem: 0, stop: Vec::new() };
        let n = Names { hide: true, seen: Default::default() };
        assert_eq!((n.folder("secret-plan"), n.folder("other"), n.folder("secret-plan"), n.folder("")), (Some("project 1".into()), Some("project 2".into()), Some("project 1".into()), None));
        assert_eq!(n.job(&c("Claude session", "node secret.js")).unwrap(), "node (name hidden)");
        assert_eq!(n.job(&c("Claude session", "test Chrome")).unwrap(), "test Chrome");
        assert_eq!(n.job(&c(MACOS, "mds_stores")).unwrap(), "mds_stores");
        assert!(!n.finding(&f).contains("secret"));
        let n = Names { hide: false, seen: Default::default() };
        assert_eq!(n.job(&c("Claude session", "node secret.js")).unwrap(), "node secret.js");
        assert!(n.finding(&f).contains("secret-plan"));
    }

    #[test]
    fn protocol_handshake_and_errors() {
        let mut client = String::new();
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "clientInfo": {"name": "claude-code"}}});
        let r = handle(&init, &mut client).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(client, "claude-code");
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &mut client).is_none());
        let l = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &mut client).unwrap();
        let names: Vec<&str> = l["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names.len(), 11);
        for t in l["result"]["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["type"], "object", "{}", t["name"]);
            assert!(t["description"].as_str().unwrap().len() > 40);
        }
        let bad = handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "nope"}), &mut client).unwrap();
        assert_eq!(bad["error"]["code"], -32601);
        let unknown = handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "rm_rf"}}), &mut client).unwrap();
        assert_eq!(unknown["result"]["isError"], true);
    }

    #[test]
    fn run_needs_a_fresh_matching_token() {
        let none = clean_run(&json!({"token": "0000"}), "test");
        assert!(none.is_err(), "a guessed token never runs");
        assert!(clean_run(&json!({}), "test").is_err());
    }

    #[test]
    fn time_ranges() {
        assert!(range(&json!({"from": "2h", "to": "3h"}), 60).is_err());
        assert!(range(&json!({"from": "tomorrowish"}), 60).is_err());
        let (f, t) = range(&json!({}), 900).unwrap();
        assert_eq!(t - f, 900);
    }
}
