//! The local brain: what is normal for this Mac, what is unusual now, and
//! when the disk fills. Plain statistics over the recorder's samples; no AI.
//! `diskclean mcp` hands these results to Claude or Codex.

use crate::record::{Sample, SpotRec};
use std::collections::HashMap;

/// Below this much free space macOS gets slow and apps start failing.
pub const DISK_FLOOR: u64 = 10 << 30;

/// Current name for an app recorded under an older name: before 0.5 every
/// VM was one row, and it was almost always Docker's.
pub fn alias(app: &str) -> &str {
    if app == "Virtual machines (Docker, Claude)" {
        crate::monitor::DOCKER_VM
    } else {
        app
    }
}

/// Typical (median) and high (90th percentile) use of one app, in cores.
#[derive(Clone, Debug, PartialEq)]
pub struct Normal {
    pub median: f32,
    pub p90: f32,
    /// Share of samples in which the app was among the busiest.
    pub seen: f32,
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let i = ((v.len() - 1) as f32 * p).round() as usize;
    v[i.min(v.len() - 1)]
}

/// Normal CPU use per app over the samples in `[from, to)`. An app missing
/// from a sample counts as idle there (the recorder keeps only the busiest).
pub fn normals(samples: &[Sample], from: i64, to: i64) -> HashMap<String, Normal> {
    let win: Vec<&Sample> = samples.iter().filter(|s| s.time >= from && s.time < to).collect();
    let mut vals: HashMap<&str, Vec<f32>> = HashMap::new();
    for s in &win {
        for (a, c) in &s.apps_cpu {
            vals.entry(alias(a)).or_default().push(*c);
        }
    }
    let n = win.len();
    vals.into_iter()
        .map(|(a, mut v)| {
            let seen = v.len() as f32 / n.max(1) as f32;
            v.resize(n, 0.0);
            let median = pct(&mut v, 0.5);
            let p90 = pct(&mut v, 0.9);
            (a.to_string(), Normal { median, p90, seen })
        })
        .collect()
}

/// Something that is out of line with this Mac's own history.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub what: String,
    /// Plain-language line, for example "Docker VM: 2.8 cores, normally 0.3".
    pub text: String,
    /// How many times its normal level (0 when there is no normal).
    pub factor: f32,
}

fn avg(v: impl Iterator<Item = f32>) -> f32 {
    let (s, n) = v.fold((0.0, 0), |(s, n), x| (s + x, n + 1));
    if n == 0 {
        0.0
    } else {
        s / n as f32
    }
}

/// What in `[from, to)` was unusual, measured against the 7 days before `from`.
/// Returns nothing useful until there are about two days of history.
pub fn unusual(samples: &[Sample], from: i64, to: i64) -> (Vec<Finding>, usize) {
    let base_from = from - 7 * 86400;
    let base: Vec<&Sample> = samples.iter().filter(|s| s.time >= base_from && s.time < from).collect();
    let now: Vec<&Sample> = samples.iter().filter(|s| s.time >= from && s.time < to).collect();
    let mut out = Vec::new();
    if now.is_empty() || base.len() < 120 {
        return (out, base.len());
    }
    let norm = normals(samples, base_from, from);
    let mut apps: HashMap<&str, f32> = HashMap::new();
    for s in &now {
        for (a, c) in &s.apps_cpu {
            *apps.entry(a).or_default() += c / now.len() as f32;
        }
    }
    for (a, cur) in apps {
        if cur < 0.5 {
            continue;
        }
        match norm.get(a).filter(|n| n.seen >= 0.01) {
            Some(n) if cur >= (2.0 * n.p90).max(n.p90 + 0.5) => out.push(Finding {
                what: a.to_string(),
                text: format!("{a}: {cur:.1} cores, normally {:.1} (high {:.1})", n.median, n.p90),
                factor: cur / n.p90.max(0.1),
            }),
            None if cur >= 1.0 => out.push(Finding {
                what: a.to_string(),
                text: format!("{a}: {cur:.1} cores, rarely busy before"),
                factor: 0.0,
            }),
            _ => {}
        }
    }
    let total = |v: &[&Sample]| -> Vec<f32> { v.iter().map(|s| s.cpu).collect() };
    let cur = avg(now.iter().map(|s| s.cpu));
    let p90 = pct(&mut total(&base), 0.9);
    if cur >= 25.0 && cur >= p90 * 1.5 {
        out.push(Finding { what: "cpu".into(), text: format!("Total CPU {cur:.0}%, normally up to {p90:.0}%"), factor: cur / p90.max(1.0) });
    }
    let swap = now.iter().map(|s| s.swap).max().unwrap_or(0);
    let mut sw: Vec<f32> = base.iter().map(|s| s.swap as f32).collect();
    let swap90 = pct(&mut sw, 0.9) as u64;
    if swap >= 2 << 30 && swap >= swap90 * 2 {
        out.push(Finding {
            what: "swap".into(),
            text: format!("Swap {:.1} GB, normally up to {:.1} GB", swap as f64 / 1e9, swap90 as f64 / 1e9),
            factor: swap as f32 / swap90.max(1) as f32,
        });
    }
    let drain = |v: &[&Sample]| -> Vec<f32> { v.iter().filter(|s| !s.on_ac && s.battery.is_some()).map(|s| (-s.watts) as f32).collect() };
    let (dn, mut db) = (drain(&now), drain(&base));
    if dn.len() >= 3 && db.len() >= 30 {
        let (cur, p90) = (avg(dn.into_iter()), pct(&mut db, 0.9));
        if cur >= 8.0 && cur >= p90 * 1.3 {
            out.push(Finding { what: "battery".into(), text: format!("Battery drain {cur:.1} W, normally up to {p90:.1} W"), factor: cur / p90.max(0.1) });
        }
    }
    out.sort_by(|a, b| b.factor.total_cmp(&a.factor));
    (out, base.len())
}

/// Where free disk space is heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Forecast {
    pub free: u64,
    /// Change over the last day and week (negative = less free space).
    pub change_day: Option<i64>,
    pub change_week: Option<i64>,
    /// Net trend over the last 3 days, bytes per day (cleanups included).
    pub net_per_day: f64,
    /// Space used up per day, ignoring cleanups and other jumps up.
    pub used_per_day: f64,
    /// Days until free space reaches `DISK_FLOOR` at each rate.
    pub days_net: Option<f64>,
    pub days_no_cleanup: Option<f64>,
    /// Days of history behind the numbers.
    pub span_days: f64,
}

/// Free space at the end of each hour, oldest first.
fn hourly(samples: &[Sample], from: i64) -> Vec<(i64, f64)> {
    let mut v: Vec<(i64, f64)> = Vec::new();
    for s in samples.iter().filter(|s| s.time >= from && s.disk_free > 0) {
        let h = s.time / 3600;
        match v.last_mut() {
            Some(last) if last.0 / 3600 == h => *last = (s.time, s.disk_free as f64),
            _ => v.push((s.time, s.disk_free as f64)),
        }
    }
    v
}

pub fn forecast(samples: &[Sample], now: i64) -> Option<Forecast> {
    let last = samples.iter().rev().find(|s| s.disk_free > 0)?;
    let at = |ago: i64| samples.iter().find(|s| s.time >= now - ago && s.disk_free > 0).filter(|s| s.time <= now - ago + 3 * 3600);
    let change = |ago| at(ago).map(|s| last.disk_free as i64 - s.disk_free as i64);
    let pts = hourly(samples, now - 3 * 86400);
    let span = pts.last().map_or(0, |l| l.0) - pts.first().map_or(0, |f| f.0);
    if pts.len() < 6 || span < 6 * 3600 {
        return Some(Forecast {
            free: last.disk_free,
            change_day: change(86400),
            change_week: change(7 * 86400),
            net_per_day: 0.0,
            used_per_day: 0.0,
            days_net: None,
            days_no_cleanup: None,
            span_days: span as f64 / 86400.0,
        });
    }
    // Least-squares slope of free space over time.
    let n = pts.len() as f64;
    let (mt, mf) = (pts.iter().map(|p| p.0 as f64).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
    let (mut sxy, mut sxx) = (0.0, 0.0);
    for (t, f) in &pts {
        sxy += (*t as f64 - mt) * (f - mf);
        sxx += (*t as f64 - mt).powi(2);
    }
    let net = if sxx > 0.0 { sxy / sxx * 86400.0 } else { 0.0 };
    let used: f64 = pts.windows(2).map(|w| (w[0].1 - w[1].1).max(0.0)).sum::<f64>() / (span as f64 / 86400.0);
    let room = last.disk_free.saturating_sub(DISK_FLOOR) as f64;
    let days = |rate: f64| (rate > 50e6).then(|| room / rate);
    Some(Forecast {
        free: last.disk_free,
        change_day: change(86400),
        change_week: change(7 * 86400),
        net_per_day: net,
        used_per_day: used,
        days_net: days(-net),
        days_no_cleanup: days(used),
        span_days: span as f64 / 86400.0,
    })
}

/// Watched places that grew or shrank since `from`: (label, before, now).
pub fn growth(hist: &[SpotRec], from: i64) -> Vec<(String, u64, u64)> {
    crate::past::folder_growth(hist, from)
}

/// Name for the power that does not come from app CPU use.
pub const IDLE: &str = "Screen, Wi-Fi and idle system";
/// Name for battery used while the Mac was asleep.
pub const ASLEEP: &str = "While asleep";
/// CPU the recorder cannot pin on an app: processes of other users
/// (WindowServer drawing the screen, audio, background daemons) and the
/// kernel, which also does the memory compression when memory is tight.
pub const SYSTEM: &str = "macOS system processes";

/// How battery draw grows with CPU use on this Mac: `base` watts when idle
/// (screen, radios, the rest of the system) plus `per_core` for each busy core.
#[derive(Clone, Copy, Debug)]
pub struct PowerModel {
    pub base: f64,
    pub per_core: f64,
    /// Fitted from this Mac's own samples (false: a safe default).
    pub fitted: bool,
}

fn cores_of(x: &Sample, ncpu: f64) -> f64 {
    x.cpu as f64 / 100.0 * ncpu
}

/// Unplugged samples with a real draw: (busy cores, watts out of the battery).
fn draws(samples: &[Sample], ncpu: f64) -> Vec<(f64, f64)> {
    samples
        .iter()
        .filter(|x| !x.on_ac && x.battery.is_some() && x.watts < -0.1 && x.secs <= crate::record::MAX_GAP)
        .map(|x| (cores_of(x, ncpu), -x.watts))
        .collect()
}

/// Least squares over every unplugged minute; falls back to the 10th
/// percentile as idle and 1.5 W a core if the fit makes no sense.
pub fn power_model(samples: &[Sample], ncpu: f64) -> PowerModel {
    let d = draws(samples, ncpu);
    let mut ws: Vec<f32> = d.iter().map(|p| p.1 as f32).collect();
    let low = if ws.is_empty() { 3.0 } else { pct(&mut ws, 0.1) as f64 };
    let mid = if ws.is_empty() { 6.0 } else { pct(&mut ws, 0.5) as f64 };
    if d.len() >= 60 {
        let n = d.len() as f64;
        let mx = d.iter().map(|p| p.0).sum::<f64>() / n;
        let my = d.iter().map(|p| p.1).sum::<f64>() / n;
        let sxx: f64 = d.iter().map(|p| (p.0 - mx).powi(2)).sum();
        let sxy: f64 = d.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        if sxx / n > 0.05 {
            let k = sxy / sxx;
            let b = my - k * mx;
            if (0.3..=10.0).contains(&k) && b >= 1.0 && b <= mid {
                return PowerModel { base: b, per_core: k, fitted: true };
            }
        }
    }
    PowerModel { base: low.max(1.0), per_core: 1.5, fitted: false }
}

pub struct EnergyShare {
    pub app: String,
    pub wh: f64,
    /// Part of all battery energy used in the range, 0..1.
    pub share: f64,
    /// Battery percent points this stands for.
    pub battery_pct: f64,
}

pub struct BatteryBlame {
    pub model: PowerModel,
    /// Seconds awake on battery.
    pub awake_secs: i64,
    pub avg_w: f64,
    /// Battery percent used awake and asleep (drops across a sleep gap).
    pub used_awake: u32,
    pub used_asleep: u32,
    pub apps: Vec<EnergyShare>,
}

/// Who used the battery in [from, to): each unplugged minute's draw is split
/// into the idle base and the rest, which goes to apps by their CPU share
/// that minute. Battery used while asleep is its own line.
pub fn battery_blame(samples: &[Sample], from: i64, to: i64, model: PowerModel, ncpu: f64) -> Option<BatteryBlame> {
    let s: Vec<&Sample> = samples.iter().filter(|x| x.time >= from && x.time < to).collect();
    let mut wh: HashMap<String, f64> = HashMap::new();
    let (mut awake, mut joules, mut used_awake, mut used_asleep) = (0i64, 0.0, 0u32, 0u32);
    for (i, x) in s.iter().enumerate() {
        if x.on_ac || x.battery.is_none() {
            continue;
        }
        if let Some(p) = i.checked_sub(1).map(|j| s[j]).filter(|p| !p.on_ac) {
            let drop = p.battery.unwrap_or(0).saturating_sub(x.battery.unwrap_or(0));
            if x.time - p.time > crate::record::MAX_GAP {
                used_asleep += drop;
            } else {
                used_awake += drop;
            }
        }
        if x.watts >= -0.1 || x.secs > crate::record::MAX_GAP {
            continue;
        }
        let hrs = x.secs as f64 / 3600.0;
        let w = -x.watts;
        awake += x.secs;
        joules += w * hrs;
        let base = model.base.min(w);
        *wh.entry(IDLE.to_string()).or_default() += base * hrs;
        let active = (w - base) * hrs;
        let total = cores_of(x, ncpu);
        let listed: f64 = x.apps_cpu.iter().map(|(_, c)| *c as f64).sum();
        let other = (total - listed).max(0.0);
        let den = listed + other;
        if den <= 0.0 {
            *wh.entry(SYSTEM.to_string()).or_default() += active;
            continue;
        }
        for (a, c) in &x.apps_cpu {
            *wh.entry(alias(a).to_string()).or_default() += active * *c as f64 / den;
        }
        if other > 0.0 {
            *wh.entry(SYSTEM.to_string()).or_default() += active * other / den;
        }
    }
    if awake < 15 * 60 {
        return None;
    }
    let mut apps: Vec<EnergyShare> = wh
        .into_iter()
        .map(|(app, e)| EnergyShare { share: e / joules, battery_pct: e / joules * used_awake as f64, app, wh: e })
        .collect();
    if used_asleep > 0 {
        apps.push(EnergyShare { app: ASLEEP.to_string(), wh: 0.0, share: 0.0, battery_pct: used_asleep as f64 });
    }
    apps.sort_by(|a, b| b.battery_pct.total_cmp(&a.battery_pct).then(b.wh.total_cmp(&a.wh)));
    Some(BatteryBlame { model, awake_secs: awake, avg_w: joules / (awake as f64 / 3600.0), used_awake, used_asleep, apps })
}

/// Average extra watts each app's CPU use costs, plugged in or not: the heat
/// it makes. (app, average watts, highest one-minute watts)
pub fn heat_blame(samples: &[Sample], from: i64, to: i64, model: PowerModel) -> Vec<(String, f64, f64)> {
    let s: Vec<&Sample> = samples.iter().filter(|x| x.time >= from && x.time < to).collect();
    let secs: i64 = s.iter().map(|x| x.secs).sum();
    let mut sum: HashMap<&str, (f64, f64)> = HashMap::new();
    for x in &s {
        for (a, c) in &x.apps_cpu {
            let e = sum.entry(alias(a)).or_default();
            e.0 += *c as f64 * x.secs as f64;
            e.1 = e.1.max(*c as f64);
        }
    }
    let mut v: Vec<(String, f64, f64)> = sum
        .into_iter()
        .map(|(a, (cs, peak))| (a.to_string(), cs / secs.max(1) as f64 * model.per_core, peak * model.per_core))
        .collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v
}

pub struct MemShare {
    pub app: String,
    /// Typical (median) and highest footprint.
    pub typical: u64,
    pub peak: u64,
    /// Average footprint while memory pressure was high, and its part of
    /// the memory in use then (0..1). Zero when pressure was never high.
    pub when_tight: u64,
    pub tight_share: f64,
}

pub struct MemBlame {
    #[allow(dead_code)]
    pub samples: usize,
    pub mem_total: u64,
    /// Seconds with high memory pressure.
    pub tight_secs: i64,
    pub swap_max: u64,
    /// Older samples only: memory per app was resident size, too low for VMs.
    pub old_measure: bool,
    pub apps: Vec<MemShare>,
}

/// Who holds the memory in [from, to), and who held it while memory was tight.
pub fn memory_blame(samples: &[Sample], from: i64, to: i64) -> Option<MemBlame> {
    let all: Vec<&Sample> = samples.iter().filter(|x| x.time >= from && x.time < to && x.mem_total > 0).collect();
    // Footprint samples when there are any: the older measure is not comparable.
    let new: Vec<&Sample> = all.iter().copied().filter(|x| x.mem_footprint).collect();
    let old_measure = new.is_empty();
    let s = if old_measure { all } else { new };
    if s.is_empty() {
        return None;
    }
    let tight: Vec<&&Sample> = s.iter().filter(|x| x.pressure >= 2).collect();
    let tight_used = tight.iter().map(|x| x.mem_used as f64).sum::<f64>() / tight.len().max(1) as f64;
    let mut vals: HashMap<&str, Vec<f32>> = HashMap::new();
    let mut tight_sum: HashMap<&str, f64> = HashMap::new();
    for x in &s {
        for (a, b) in &x.apps_mem {
            vals.entry(alias(a)).or_default().push(*b as f32);
            if x.pressure >= 2 {
                *tight_sum.entry(alias(a)).or_default() += *b as f64;
            }
        }
    }
    let mut apps: Vec<MemShare> = vals
        .into_iter()
        .map(|(a, mut v)| {
            // An app missing from a sample was too small to be listed: count it as 0.
            v.resize(s.len(), 0.0);
            let when_tight = tight_sum.get(a).map_or(0.0, |t| t / tight.len().max(1) as f64);
            MemShare {
                app: a.to_string(),
                typical: pct(&mut v, 0.5) as u64,
                peak: v.iter().cloned().fold(0.0, f32::max) as u64,
                when_tight: when_tight as u64,
                tight_share: if tight_used > 0.0 { when_tight / tight_used } else { 0.0 },
            }
        })
        .collect();
    apps.sort_by(|a, b| b.when_tight.cmp(&a.when_tight).then(b.typical.cmp(&a.typical)));
    Some(MemBlame {
        samples: s.len(),
        mem_total: s[0].mem_total,
        tight_secs: tight.iter().map(|x| x.secs.min(crate::record::MAX_GAP)).sum(),
        swap_max: s.iter().map(|x| x.swap).max().unwrap_or(0),
        old_measure,
        apps,
    })
}

/// What to do about an app that costs a lot of battery or memory.
pub fn tip(app: &str, memory: bool) -> Option<&'static str> {
    Some(match (app, memory) {
        (crate::monitor::DOCKER_VM, true) => "Docker's VM keeps memory up to its limit even when idle. Lower it in Docker Desktop > Settings > Resources, or stop idle containers so Resource Saver can pause the VM.",
        (crate::monitor::DOCKER_VM, false) => "Docker's VM uses CPU while containers build or run. Stop containers you are not using; fewer CPUs in Docker Desktop > Settings > Resources means less heat but slower builds.",
        ("Google Chrome", true) => "Turn on Memory Saver in chrome://settings/performance, close tabs you are not using, and remove unused extensions: each one is its own process.",
        ("Google Chrome", false) => "Turn on Energy Saver in chrome://settings/performance and close busy tabs (video, live dashboards). Safari usually uses less power on a Mac.",
        (IDLE, false) => "Screen and radios: lower the brightness, and set the display to sleep after a few minutes on battery (System Settings > Lock Screen).",
        (SYSTEM, false) => "Screen drawing, background daemons and the kernel. When memory is tight the kernel also spends CPU compressing and swapping it, so freeing memory lowers this too.",
        (ASLEEP, false) => "Battery used while asleep: Power Nap and network wake-ups. Turning off Power Nap on battery lowers it.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(t: i64, cpu: f32, apps: &[(&str, f32)], free_gb: f64) -> Sample {
        Sample {
            time: t,
            secs: 60,
            cpu,
            disk_free: (free_gb * (1u64 << 30) as f64) as u64,
            on_ac: true,
            apps_cpu: apps.iter().map(|(a, c)| (a.to_string(), *c)).collect(),
            ..Sample::default()
        }
    }

    #[test]
    fn normal_counts_missing_as_idle() {
        let s: Vec<Sample> = (0..10).map(|i| sample(i * 60, 10.0, if i < 2 { &[("A", 2.0)] } else { &[] }, 100.0)).collect();
        let n = normals(&s, 0, 600);
        assert_eq!(n["A"].median, 0.0);
        assert_eq!(n["A"].p90, 2.0);
        assert!((n["A"].seen - 0.2).abs() < 1e-6);
    }

    #[test]
    fn unusual_against_own_history() {
        let day = 86400;
        // Two quiet days where Docker idles near 0.3 cores, then an hour at 2.8.
        let mut s: Vec<Sample> = (0..2 * day / 600).map(|i| sample(i * 600, 15.0, &[("Docker VM", 0.3), ("Chrome", 0.4)], 100.0)).collect();
        let from = 2 * day;
        s.extend((0..6).map(|i| sample(from + i * 600, 50.0, &[("Docker VM", 2.8), ("Chrome", 0.5), ("NewTool", 1.2)], 100.0)));
        let (f, base) = unusual(&s, from, from + 3600);
        assert!(base >= 120);
        let names: Vec<&str> = f.iter().map(|x| x.what.as_str()).collect();
        assert!(names.contains(&"Docker VM"), "{names:?}");
        assert!(names.contains(&"NewTool"), "{names:?}");
        assert!(names.contains(&"cpu"), "{names:?}");
        assert!(!names.contains(&"Chrome"), "Chrome is within its normal: {names:?}");
        assert!(unusual(&s[..100], from, from + 3600).0.is_empty(), "too little history");
    }

    #[test]
    fn forecast_net_and_without_cleanups() {
        // 3 days losing 2 GB a day from 60 GB, with a 5 GB cleanup halfway.
        let s: Vec<Sample> = (0..=72)
            .map(|h| {
                let t = h * 3600;
                let free = 60.0 - 2.0 * h as f64 / 24.0 + if h >= 36 { 5.0 } else { 0.0 };
                sample(t, 10.0, &[], free)
            })
            .collect();
        let f = forecast(&s, 72 * 3600).unwrap();
        let gb = (1u64 << 30) as f64;
        assert!((f.used_per_day / gb - 2.0).abs() < 0.05, "{}", f.used_per_day / gb);
        // A 5 GB step halfway through 3 days adds 1.5 * 5 / 3 = 2.5 GB a day to
        // the least-squares slope: the net trend is about +0.5 GB a day.
        assert!((f.net_per_day / gb - 0.5).abs() < 0.1, "cleanup lifts the net trend: {}", f.net_per_day / gb);
        assert_eq!(f.days_net, None, "free space is rising on net");
        let left = f.days_no_cleanup.unwrap();
        // 59 GB free, 10 GB floor, 2 GB a day.
        assert!((left - 24.5).abs() < 0.5, "{left}");
        assert_eq!(f.change_day.map(|c| (c as f64 / gb).round()), Some(-2.0));
        // Growing free space: no fill date.
        let up: Vec<Sample> = (0..=24).map(|h| sample(h * 3600, 10.0, &[], 50.0 + h as f64)).collect();
        assert_eq!(forecast(&up, 24 * 3600).unwrap().days_net, None);
    }
    #[test]
    fn blame_splits_battery_by_cpu() {
        // 2 cores of Docker on half the minutes; draw = 4 W + 2 W a busy core.
        let s: Vec<Sample> = (0..240)
            .map(|i| {
                let busy = i % 2 == 0;
                let cores = if busy { 2.0 } else { 0.0 };
                Sample {
                    time: i * 60,
                    secs: 60,
                    cpu: (cores / 8.0 * 100.0) as f32,
                    battery: Some(100 - (i / 10) as u32),
                    watts: -(4.0 + 2.0 * cores as f64),
                    on_ac: false,
                    apps_cpu: if busy { vec![("Docker VM".into(), 2.0)] } else { vec![] },
                    ..Sample::default()
                }
            })
            .collect();
        let m = power_model(&s, 8.0);
        assert!(m.fitted && (m.base - 4.0).abs() < 0.01 && (m.per_core - 2.0).abs() < 0.01, "{m:?}");
        let b = battery_blame(&s, 0, 240 * 60, m, 8.0).unwrap();
        // Energy: idle 4 W all the time, Docker 4 W half the time: 4 vs 2.
        let share = |a: &str| b.apps.iter().find(|x| x.app == a).map_or(0.0, |x| x.share);
        assert!((share(IDLE) - 2.0 / 3.0).abs() < 0.01, "{}", share(IDLE));
        assert!((share("Docker VM") - 1.0 / 3.0).abs() < 0.01);
        assert_eq!((b.used_awake, b.used_asleep), (23, 0));
    }

    #[test]
    fn memory_blame_prefers_footprint_and_tight_times() {
        let mk = |t: i64, fp: bool, pressure: i32, apps: &[(&str, u64)]| Sample {
            time: t,
            secs: 60,
            mem_total: 16 << 30,
            mem_used: 14 << 30,
            pressure,
            mem_footprint: fp,
            apps_mem: apps.iter().map(|(a, b)| (a.to_string(), *b << 30)).collect(),
            ..Sample::default()
        };
        let s = vec![
            mk(0, false, 1, &[("Docker VM", 0)]),
            mk(60, true, 1, &[("Google Chrome", 5)]),
            mk(120, true, 2, &[("Docker VM", 8), ("Google Chrome", 4)]),
            mk(180, true, 2, &[("Docker VM", 8), ("Google Chrome", 3)]),
        ];
        let m = memory_blame(&s, 0, 240).unwrap();
        assert!(!m.old_measure);
        assert_eq!(m.samples, 3);
        assert_eq!(m.apps[0].app, "Docker VM");
        assert_eq!(m.apps[0].when_tight, 8 << 30);
        assert!((m.apps[0].tight_share - 8.0 / 14.0).abs() < 0.01);
        assert_eq!(m.tight_secs, 120);
    }
}
