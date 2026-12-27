//! `diskclean past`: what happened over the last hours or days, from the
//! samples `diskclean record` collects. The app's History view uses the same summary.

use crate::cli::Args;
use crate::fmt::*;
use crate::record::{self, Alert, Sample, MAX_GAP};
use crate::sys;
use std::collections::HashMap;

#[repr(C)]
struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
    gmtoff: i64,
    zone: *const i8,
}

extern "C" {
    fn localtime_r(t: *const i64, out: *mut Tm) -> *mut Tm;
    fn mktime(tm: *mut Tm) -> i64;
}

/// Local time to Unix seconds (month 1-12).
fn to_unix(year: i32, mon: i32, day: i32, hour: i32, min: i32) -> i64 {
    let mut tm = Tm { sec: 0, min, hour, mday: day, mon: mon - 1, year: year - 1900, wday: 0, yday: 0, isdst: -1, gmtoff: 0, zone: std::ptr::null() };
    // SAFETY: mktime only reads and normalizes `tm`.
    unsafe { mktime(&mut tm) }
}

/// Seconds east of UTC for local time at `t`.
pub fn utc_offset(t: i64) -> i64 {
    local(t).gmtoff
}

/// Local date and time as "2026-12-10 14:05".
pub fn stamp(t: i64) -> String {
    let a = local(t);
    format!("{}-{:02}-{:02} {:02}:{:02}", a.year + 1900, a.mon + 1, a.mday, a.hour, a.min)
}

/// Reads a time: "14:05" (today, or yesterday if that is still ahead),
/// "2026-12-09 14:05", "2026-12-09", "3h" / "2d" (that long ago), "now",
/// or Unix seconds.
pub fn parse_time(s: &str, now: i64) -> Option<i64> {
    let s = s.trim().to_lowercase();
    let s = s.trim_end_matches(" ago").trim();
    if s == "now" {
        return Some(now);
    }
    if let Some(n) = ["minutes", "minute", "mins", "min", "m"].iter().find_map(|u| s.strip_suffix(u)).and_then(|n| n.trim().parse::<f64>().ok()) {
        return Some(now - (n * 60.0) as i64);
    }
    if let Some(n) = s.strip_suffix('h').or(s.strip_suffix("hours")).or(s.strip_suffix("hour")).and_then(|n| n.trim().parse::<f64>().ok()) {
        return Some(now - (n * 3600.0) as i64);
    }
    if let Some(n) = s.strip_suffix('d').or(s.strip_suffix("days")).or(s.strip_suffix("day")).and_then(|n| n.trim().parse::<f64>().ok()) {
        return Some(now - (n * 86400.0) as i64);
    }
    if let Ok(n) = s.parse::<i64>() {
        return (n > 1_000_000_000).then_some(n);
    }
    let hm = |t: &str| -> Option<(i32, i32)> {
        let (h, m) = t.split_once(':')?;
        let (h, m) = (h.trim().parse().ok()?, m.trim().get(..2).unwrap_or(m.trim()).parse().ok()?);
        ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h, m))
    };
    let (date, time) = match s.split_once([' ', 'T', 't']) {
        Some((d, t)) => (Some(d), Some(t)),
        None if s.contains('-') => (Some(s), None),
        None => (None, Some(s)),
    };
    let (h, m) = match time {
        Some(t) => hm(t)?,
        None => (0, 0),
    };
    match date {
        Some(d) => {
            let p: Vec<i32> = d.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
            let [y, mo, da] = p[..] else { return None };
            ((1..=12).contains(&mo) && (1..=31).contains(&da)).then(|| to_unix(y, mo, da, h, m))
        }
        None => {
            let t = local(now);
            let today = to_unix(t.year + 1900, t.mon + 1, t.mday, h, m);
            Some(if today > now + 60 { today - 86400 } else { today })
        }
    }
}

fn local(t: i64) -> Tm {
    let mut tm = Tm { sec: 0, min: 0, hour: 0, mday: 0, mon: 0, year: 0, wday: 0, yday: 0, isdst: 0, gmtoff: 0, zone: std::ptr::null() };
    // SAFETY: localtime_r only writes into `tm`.
    unsafe {
        localtime_r(&t, &mut tm);
    }
    tm
}

/// Hour of the day now, with its minutes: 14.5 is half past two.
#[cfg(feature = "gui")]
pub fn hour() -> f32 {
    let a = local(sys::now());
    a.hour as f32 + a.min as f32 / 60.0
}

/// "14:05", or "Mon 14:05" when not today.
pub fn clock(t: i64) -> String {
    let a = local(t);
    let today = local(sys::now());
    if a.yday == today.yday && a.year == today.year {
        format!("{:02}:{:02}", a.hour, a.min)
    } else {
        const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        format!("{} {:02}:{:02}", DAYS[a.wday.clamp(0, 6) as usize], a.hour, a.min)
    }
}

pub fn span(secs: i64) -> String {
    let (h, m) = (secs / 3600, secs / 60 % 60);
    if h >= 48 {
        format!("{}d {}h", h / 24, h % 24)
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

#[derive(Default)]
pub struct Summary {
    pub samples: usize,
    /// Time covered by samples (the laptop was awake and recording).
    pub awake: i64,
    pub cpu_avg: f32,
    pub cpu_peak: (f32, i64),
    pub mem_avg_pct: f32,
    pub swap_max: u64,
    pub pressure_high: i64,
    pub on_battery: i64,
    /// Battery percent used while unplugged.
    pub battery_used: u32,
    pub battery_avg_w: f64,
    pub disk_first: u64,
    pub disk_last: u64,
    pub disk_min: (u64, i64),
    pub net_in: u64,
    pub net_out: u64,
    /// App -> core-seconds.
    pub top_cpu: Vec<(String, f64)>,
    pub top_cpu_battery: Vec<(String, f64)>,
    /// App -> highest memory seen.
    pub top_mem: Vec<(String, u64)>,
    pub alerts: Vec<Alert>,
}

pub fn summarize(all: &[Sample], alerts: Vec<Alert>, hours: i64) -> Summary {
    let now = sys::now();
    summarize_range(all, alerts, now - hours * 3600, i64::MAX)
}

/// The same for samples in `[from, to)`.
pub fn summarize_range(all: &[Sample], alerts: Vec<Alert>, from: i64, to: i64) -> Summary {
    let s: Vec<&Sample> = all.iter().filter(|x| x.time >= from && x.time < to).collect();
    let mut out = Summary { samples: s.len(), ..Summary::default() };
    out.alerts = alerts.into_iter().filter(|a| a.time >= from && a.time < to).collect();
    if s.is_empty() {
        return out;
    }
    let mut cpu: HashMap<&str, f64> = HashMap::new();
    let mut cpu_b: HashMap<&str, f64> = HashMap::new();
    let mut mem: HashMap<&str, u64> = HashMap::new();
    let (mut cpu_w, mut mem_w, mut batt_w) = (0.0f64, 0.0f64, 0.0f64);
    out.disk_first = s[0].disk_free;
    out.disk_min = (u64::MAX, 0);
    for (i, x) in s.iter().enumerate() {
        let w = x.secs.clamp(1, MAX_GAP);
        out.awake += w;
        cpu_w += x.cpu as f64 * w as f64;
        if x.mem_total > 0 {
            mem_w += x.mem_used as f64 * 100.0 / x.mem_total as f64 * w as f64;
        }
        if x.cpu > out.cpu_peak.0 {
            out.cpu_peak = (x.cpu, x.time);
        }
        out.swap_max = out.swap_max.max(x.swap);
        if x.pressure >= 2 {
            out.pressure_high += w;
        }
        if x.disk_free > 0 {
            out.disk_last = x.disk_free;
            if x.disk_free < out.disk_min.0 {
                out.disk_min = (x.disk_free, x.time);
            }
        }
        out.net_in += x.net_in;
        out.net_out += x.net_out;
        for (a, c) in &x.apps_cpu {
            *cpu.entry(a).or_default() += *c as f64 * w as f64;
            if !x.on_ac {
                *cpu_b.entry(a).or_default() += *c as f64 * w as f64;
            }
        }
        for (a, b) in &x.apps_mem {
            let e = mem.entry(a).or_default();
            *e = (*e).max(*b);
        }
        if !x.on_ac && x.battery.is_some() {
            out.on_battery += w;
            batt_w += -x.watts * w as f64;
            // Percent used: drops between consecutive unplugged samples.
            if let (Some(prev), Some(now_b)) = (i.checked_sub(1).and_then(|j| s[j].battery.filter(|_| !s[j].on_ac)), x.battery) {
                out.battery_used += prev.saturating_sub(now_b);
            }
        }
    }
    out.cpu_avg = (cpu_w / out.awake.max(1) as f64) as f32;
    out.mem_avg_pct = (mem_w / out.awake.max(1) as f64) as f32;
    out.battery_avg_w = if out.on_battery > 0 { batt_w / out.on_battery as f64 } else { 0.0 };
    if out.disk_min.0 == u64::MAX {
        out.disk_min = (0, 0);
    }
    let top = |m: HashMap<&str, f64>| {
        let mut v: Vec<(String, f64)> = m.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v.truncate(10);
        v
    };
    out.top_cpu = top(cpu);
    out.top_cpu_battery = top(cpu_b);
    let mut m: Vec<(String, u64)> = mem.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    m.sort_by(|a, b| b.1.cmp(&a.1));
    m.truncate(8);
    out.top_mem = m;
    out
}

/// Core-seconds as "2.4 core-hours" or "35 core-min".
pub fn core_time(cs: f64) -> String {
    if cs >= 3600.0 {
        format!("{:.1} core-hours", cs / 3600.0)
    } else {
        format!("{:.0} core-min", cs / 60.0)
    }
}

/// Change of each watched place since `from`: (label, size then, size now),
/// biggest change first. Uses the recorder's measurements every 6 hours.
pub fn folder_growth(hist: &[record::SpotRec], from: i64) -> Vec<(String, u64, u64)> {
    let mut first: HashMap<&str, &record::SpotRec> = HashMap::new();
    let mut last: HashMap<&str, &record::SpotRec> = HashMap::new();
    for r in hist.iter().filter(|r| r.time >= from) {
        first.entry(&r.path).or_insert(r);
        last.insert(&r.path, r);
    }
    let mut v: Vec<(String, u64, u64)> = last
        .iter()
        .filter_map(|(p, l)| {
            let f = first.get(p)?;
            (f.time < l.time && f.bytes.abs_diff(l.bytes) >= 100 << 20).then(|| (l.label.clone(), f.bytes, l.bytes))
        })
        .collect();
    v.sort_by_key(|(_, a, b)| std::cmp::Reverse(a.abs_diff(*b)));
    v
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &["--hours", "--days"], &[])?;
    let hours = match args.get("--days") {
        Some(_) => args.num("--days", 1)? as i64 * 24,
        None => args.num("--hours", 24)? as i64,
    }
    .max(1);
    let all = record::load_samples();
    if all.is_empty() {
        println!("No history yet. Turn on background recording:\n  diskclean record --install");
        return Ok(());
    }
    let s = summarize(&all, record::load_alerts(), hours);
    let title = if hours % 24 == 0 && hours > 24 { format!("Last {} days", hours / 24) } else { format!("Last {hours} h") };
    if s.samples == 0 {
        println!("{title}: no samples. Is recording on? `diskclean record --status`");
        return Ok(());
    }
    println!("{}  {}", bold(&title), dim(&format!("{} samples, recorded for {} (asleep or off the rest)", s.samples, span(s.awake))));
    if !record::installed() {
        println!("{}", yellow("Background recording is off: `diskclean record --install`"));
    }
    println!("\n{}      avg {:.0}%, peak {:.0}% at {}", bold("CPU"), s.cpu_avg, s.cpu_peak.0, clock(s.cpu_peak.1));
    println!(
        "{}   avg {:.0}% used, swap up to {}{}",
        bold("Memory"),
        s.mem_avg_pct,
        gb(s.swap_max),
        if s.pressure_high > 0 { format!(", pressure high for {}", span(s.pressure_high)) } else { String::new() }
    );
    if s.on_battery > 0 {
        println!("{}  {} on battery, used {}%, avg {:.1} W", bold("Battery"), span(s.on_battery), s.battery_used, s.battery_avg_w);
    } else {
        println!("{}  always plugged in", bold("Battery"));
    }
    let d = s.disk_last as i64 - s.disk_first as i64;
    let dtxt = if d < 0 { red(&format!("-{}", gb(d.unsigned_abs()))) } else { green(&format!("+{}", gb(d as u64))) };
    println!("{}     free {} -> {} ({dtxt}), lowest {} at {}", bold("Disk"), gb(s.disk_first), gb(s.disk_last), gb(s.disk_min.0), clock(s.disk_min.1));
    println!("{}  in {}, out {}", bold("Network"), size(s.net_in), size(s.net_out));
    let grew = folder_growth(&record::load_spot_history(), sys::now() - hours * 3600);
    if !grew.is_empty() {
        println!("\n{}", bold("Watched places that changed"));
        for (label, a, b) in grew.iter().take(8) {
            let d = if b >= a { red(&format!("+{}", gb(b - a))) } else { green(&format!("-{}", gb(a - b))) };
            println!("  {}  {label}  {}", rpad(&d, 18), dim(&format!("({} -> {})", gb(*a), gb(*b))));
        }
    }

    let list = |title: &str, v: &[(String, f64)]| {
        if v.is_empty() {
            return;
        }
        println!("\n{}", bold(title));
        for (a, cs) in v.iter().filter(|(_, cs)| *cs >= 30.0).take(8) {
            println!("  {}  {}", rpad(&core_time(*cs), 16), a);
        }
    };
    list("Most CPU time (what heated the laptop)", &s.top_cpu);
    list("CPU time while on battery (what drained it)", &s.top_cpu_battery);
    if !s.top_mem.is_empty() {
        println!("\n{}", bold("Most memory (highest seen)"));
        for (a, b) in s.top_mem.iter().take(6) {
            println!("  {}  {}", rpad(&gb(*b), 16), a);
        }
    }
    if !s.alerts.is_empty() {
        println!("\n{}", bold("Alerts"));
        for a in s.alerts.iter().rev().take(10) {
            println!("  {}  {}", rpad(&clock(a.time), 9), a.text);
        }
    }
    println!("\n{}", dim("Covers apps you own; system daemons like WindowServer are not counted per app."));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_as_people_say_them() {
        for (t, back) in [("1 hour ago", 3600), ("2 hours ago", 7200), ("30 min", 1800), ("45m", 2700), ("1 day ago", 86400), ("5 minutes ago", 300)] {
            assert_eq!(parse_time(t, 2_000_000_000), Some(2_000_000_000 - back), "{t}");
        }
    }

    #[test]
    fn reads_times() {
        let now = to_unix(2026, 12, 10, 18, 30);
        assert_eq!(parse_time("now", now), Some(now));
        assert_eq!(parse_time("3h", now), Some(now - 3 * 3600));
        assert_eq!(parse_time("2 days ago", now), Some(now - 2 * 86400));
        assert_eq!(parse_time("15:00", now), Some(to_unix(2026, 12, 10, 15, 0)));
        assert_eq!(parse_time("23:10", now), Some(to_unix(2026, 12, 9, 23, 10)), "still ahead today means yesterday");
        assert_eq!(parse_time("2026-12-09 14:05", now), Some(to_unix(2026, 12, 9, 14, 5)));
        assert_eq!(parse_time("2026-12-09T14:05:00", now), Some(to_unix(2026, 12, 9, 14, 5)));
        assert_eq!(parse_time("2026-12-09", now), Some(to_unix(2026, 12, 9, 0, 0)));
        assert_eq!(stamp(to_unix(2026, 12, 9, 14, 5)), "2026-12-09 14:05");
        for bad in ["", "25:00", "2026-13-01", "soon", "12"] {
            assert_eq!(parse_time(bad, now), None, "{bad}");
        }
    }

    #[test]
    fn folder_growth_first_vs_last_in_range() {
        let r = |t: i64, mb: u64, p: &str| record::SpotRec { time: t, bytes: mb << 20, path: p.into(), label: p.to_uppercase() };
        let hist = vec![r(0, 900, "a"), r(10, 1000, "a"), r(10, 500, "b"), r(20, 3000, "a"), r(20, 450, "b"), r(20, 200, "c")];
        let v = folder_growth(&hist, 5);
        assert_eq!(v, vec![("A".to_string(), 1000 << 20, 3000 << 20)], "b changed under 100 MB, c measured once");
    }
}
