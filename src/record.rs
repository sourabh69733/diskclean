//! `diskclean record`: takes one system sample and appends it to
//! `~/.local/share/diskclean/samples.tsv`. A launchd agent runs it every
//! minute, so history exists even when no window is open. Each run also checks
//! the alert rules and sends a macOS notification when one fires.
//!
//! CPU comes from the kernel's cumulative tick counters and per-process CPU
//! time, both compared with the previous run, so a sample covers the whole
//! minute, not just the instant it was taken.

use crate::cli::Args;
use crate::monitor;
use crate::sys;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::time::Duration;
use sysinfo::{Networks, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const LABEL: &str = "local.diskclean.record";
/// Samples further apart than this are a gap (sleep, agent off).
pub const MAX_GAP: i64 = 300;
const KEEP_DAYS: i64 = 14;

pub fn data_dir() -> PathBuf {
    sys::home().join(".local/share/diskclean")
}
pub fn samples_file() -> PathBuf {
    data_dir().join("samples.tsv")
}
pub fn alerts_file() -> PathBuf {
    data_dir().join("alerts.tsv")
}
fn state_file() -> PathBuf {
    data_dir().join("record-state.tsv")
}
fn plist_file() -> PathBuf {
    sys::home().join(format!("Library/LaunchAgents/{LABEL}.plist"))
}
pub fn alerts_off_file() -> PathBuf {
    sys::home().join(".config/diskclean/alerts-off")
}

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub time: i64,
    /// Seconds this sample stands for.
    pub secs: i64,
    /// Average CPU use over the interval, % of all cores.
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap: u64,
    pub pressure: i32,
    pub battery: Option<u32>,
    /// Into (+) or out of (-) the battery.
    pub watts: f64,
    pub on_ac: bool,
    pub disk_free: u64,
    /// Bytes moved during the interval.
    pub net_in: u64,
    pub net_out: u64,
    /// Busiest apps: average cores used during the interval.
    pub apps_cpu: Vec<(String, f32)>,
    /// Biggest apps by memory.
    pub apps_mem: Vec<(String, u64)>,
}

fn clean(s: &str) -> String {
    s.replace(['\t', '\n', '|', '='], " ")
}

impl Sample {
    fn line(&self) -> String {
        let cpu: Vec<String> = self.apps_cpu.iter().map(|(n, c)| format!("{}={c:.2}", clean(n))).collect();
        let mem: Vec<String> = self.apps_mem.iter().map(|(n, b)| format!("{}={b}", clean(n))).collect();
        format!(
            "{}\t{}\t{:.1}\t{}\t{}\t{}\t{}\t{}\t{:.2}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.time,
            self.secs,
            self.cpu,
            self.mem_used,
            self.mem_total,
            self.swap,
            self.pressure,
            self.battery.map_or(-1, |b| b as i64),
            self.watts,
            u8::from(self.on_ac),
            self.disk_free,
            self.net_in,
            self.net_out,
            cpu.join("|"),
            mem.join("|")
        )
    }

    pub fn parse(line: &str) -> Option<Sample> {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 15 {
            return None;
        }
        let pairs = |s: &str| -> Vec<(String, String)> {
            s.split('|').filter_map(|p| p.rsplit_once('=')).map(|(n, v)| (n.to_string(), v.to_string())).collect()
        };
        let batt: i64 = f[7].parse().ok()?;
        Some(Sample {
            time: f[0].parse().ok()?,
            secs: f[1].parse().ok()?,
            cpu: f[2].parse().ok()?,
            mem_used: f[3].parse().ok()?,
            mem_total: f[4].parse().ok()?,
            swap: f[5].parse().ok()?,
            pressure: f[6].parse().ok()?,
            battery: (batt >= 0).then_some(batt as u32),
            watts: f[8].parse().ok()?,
            on_ac: f[9] == "1",
            disk_free: f[10].parse().ok()?,
            net_in: f[11].parse().ok()?,
            net_out: f[12].parse().ok()?,
            apps_cpu: pairs(f[13]).into_iter().filter_map(|(n, v)| Some((n, v.parse().ok()?))).collect(),
            apps_mem: pairs(f[14].trim_end()).into_iter().filter_map(|(n, v)| Some((n, v.parse().ok()?))).collect(),
        })
    }
}

/// Every sample in the file (oldest first).
pub fn load_samples() -> Vec<Sample> {
    fs::read_to_string(samples_file()).map(|t| t.lines().filter_map(Sample::parse).collect()).unwrap_or_default()
}

/// The last `n` lines of a file, reading only its end.
fn tail(path: &PathBuf, n: usize) -> Vec<String> {
    let Ok(mut f) = fs::File::open(path) else { return Vec::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let from = len.saturating_sub(64 * 1024);
    let _ = f.seek(SeekFrom::Start(from));
    let mut s = String::new();
    let _ = f.read_to_string(&mut s);
    let mut lines: Vec<String> = s.lines().map(str::to_string).collect();
    if from > 0 && !lines.is_empty() {
        lines.remove(0); // probably cut in half
    }
    let k = lines.len().saturating_sub(n);
    lines.split_off(k)
}

// ---------------------------------------------------------------- CPU ticks

extern "C" {
    fn mach_host_self() -> u32;
    fn host_processor_info(host: u32, flavor: i32, count: *mut u32, info: *mut *mut i32, info_count: *mut u32) -> i32;
    fn vm_deallocate(task: u32, address: usize, size: usize) -> i32;
    static mach_task_self_: u32;
}

/// Total (busy, all) CPU ticks of all cores since boot.
pub fn cpu_ticks() -> Option<(u64, u64)> {
    const PROCESSOR_CPU_LOAD_INFO: i32 = 2;
    let (mut count, mut info, mut info_count) = (0u32, std::ptr::null_mut::<i32>(), 0u32);
    // SAFETY: the kernel fills `info` with `info_count` integers (4 per core:
    // user, system, idle, nice); we read them and hand the memory back.
    unsafe {
        if host_processor_info(mach_host_self(), PROCESSOR_CPU_LOAD_INFO, &mut count, &mut info, &mut info_count) != 0 || info.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(info, info_count as usize);
        let (mut busy, mut all) = (0u64, 0u64);
        for c in v.chunks(4) {
            let t: Vec<u64> = c.iter().map(|&x| x as u32 as u64).collect();
            if t.len() == 4 {
                busy += t[0] + t[1] + t[3];
                all += t[0] + t[1] + t[2] + t[3];
            }
        }
        vm_deallocate(mach_task_self_, info as usize, info_count as usize * 4);
        Some((busy, all))
    }
}

// ---------------------------------------------------------------- state

#[derive(Default)]
struct State {
    time: i64,
    busy: u64,
    all: u64,
    rx: u64,
    tx: u64,
    /// pid -> (start time, CPU ms)
    procs: HashMap<u32, (u64, u64)>,
}

fn load_state() -> Option<State> {
    let text = fs::read_to_string(state_file()).ok()?;
    let mut lines = text.lines();
    let h: Vec<u64> = lines.next()?.split('\t').filter_map(|v| v.parse().ok()).collect();
    if h.len() < 5 {
        return None;
    }
    let mut s = State { time: h[0] as i64, busy: h[1], all: h[2], rx: h[3], tx: h[4], procs: HashMap::new() };
    for l in lines {
        let f: Vec<u64> = l.split('\t').filter_map(|v| v.parse().ok()).collect();
        if f.len() == 3 {
            s.procs.insert(f[0] as u32, (f[1], f[2]));
        }
    }
    Some(s)
}

fn save_state(s: &State) {
    let mut text = format!("{}\t{}\t{}\t{}\t{}\n", s.time, s.busy, s.all, s.rx, s.tx);
    for (pid, (start, ms)) in &s.procs {
        text.push_str(&format!("{pid}\t{start}\t{ms}\n"));
    }
    let _ = fs::write(state_file(), text);
}

// ---------------------------------------------------------------- sample

fn take() -> Result<Sample, String> {
    let now = sys::now();
    let prev = load_state();
    let mut sys_ = System::new().map_err(|e| e.to_string())?;
    sys_.refresh_memory();
    sys_.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cpu().with_memory().with_exe(UpdateKind::OnlyIfNotSet),
    );
    let nets = Networks::new_with_refreshed_list().map_err(|e| e.to_string())?;
    let (rx, tx) = nets
        .iter()
        .filter(|(n, _)| !n.to_string_lossy().starts_with("lo"))
        .fold((0u64, 0u64), |(r, t), (_, d)| (r + d.total_received(), t + d.total_transmitted()));
    let (busy, all) = cpu_ticks().unwrap_or((0, 0));

    let gap = prev.as_ref().is_none_or(|p| now - p.time > MAX_GAP || now <= p.time || busy < p.busy);
    let secs = if gap { 60 } else { now - prev.as_ref().unwrap().time };

    // Per-app CPU: CPU time used since the last run, as average cores.
    let mut apps_cpu: HashMap<String, f64> = HashMap::new();
    let mut apps_mem: HashMap<String, u64> = HashMap::new();
    let mut procs = HashMap::new();
    for p in sys_.processes().values().filter(|p| p.thread_kind().is_none()) {
        let pid = p.pid().as_u32();
        let ms = p.accumulated_cpu_time();
        let start = p.start_time();
        procs.insert(pid, (start, ms));
        let name = p.name().to_string_lossy().to_string();
        let app = monitor::app_name(&name, p.exe());
        *apps_mem.entry(app.clone()).or_default() += p.memory();
        if gap {
            continue;
        }
        let pv = prev.as_ref().unwrap();
        let used = match pv.procs.get(&pid) {
            Some(&(s0, m0)) if s0 == start => ms.saturating_sub(m0),
            // Started since the last run: all its CPU time is new.
            _ if start as i64 >= pv.time => ms,
            _ => 0,
        };
        if used > 0 {
            *apps_cpu.entry(app).or_default() += used as f64 / 1000.0 / secs as f64;
        }
    }
    let mut cpu_v: Vec<(String, f32)> = apps_cpu.into_iter().filter(|(_, c)| *c >= 0.01).map(|(n, c)| (n, c as f32)).collect();
    cpu_v.sort_by(|a, b| b.1.total_cmp(&a.1));
    cpu_v.truncate(10);
    let mut mem_v: Vec<(String, u64)> = apps_mem.into_iter().collect();
    mem_v.sort_by(|a, b| b.1.cmp(&a.1));
    mem_v.truncate(6);

    let cpu = match &prev {
        Some(p) if !gap && all > p.all => (busy - p.busy) as f32 * 100.0 / (all - p.all) as f32,
        _ => {
            // No usable previous run: measure the next second instead.
            std::thread::sleep(Duration::from_millis(1000));
            match cpu_ticks() {
                Some((b2, a2)) if a2 > all => (b2 - busy) as f32 * 100.0 / (a2 - all) as f32,
                _ => 0.0,
            }
        }
    };
    let (net_in, net_out) = match &prev {
        Some(p) if !gap && rx >= p.rx && tx >= p.tx => (rx - p.rx, tx - p.tx),
        _ => (0, 0),
    };

    save_state(&State { time: now, busy, all, rx, tx, procs });

    let vm = monitor::vm_stat();
    let bat = monitor::battery();
    Ok(Sample {
        time: now,
        secs,
        cpu,
        mem_used: vm.as_ref().map_or(sys_.used_memory(), |v| v.app + v.wired + v.compressed),
        mem_total: sys_.total_memory(),
        swap: sys_.used_swap(),
        pressure: monitor::pressure(),
        battery: bat.as_ref().map(|b| b.percent),
        watts: bat.as_ref().map_or(0.0, |b| b.watts),
        on_ac: bat.as_ref().is_none_or(|b| b.on_ac),
        disk_free: sys::disk().map_or(0, |d| d.avail),
        net_in,
        net_out,
        apps_cpu: cpu_v,
        apps_mem: mem_v,
    })
}

fn append(s: &Sample) {
    let _ = fs::create_dir_all(data_dir());
    let path = samples_file();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(s.line().as_bytes());
    }
    // Keep two weeks: trim once the file passes 8 MB.
    if fs::metadata(&path).is_ok_and(|m| m.len() > 8 << 20) {
        let cut = s.time - KEEP_DAYS * 86400;
        if let Ok(text) = fs::read_to_string(&path) {
            let keep: String = text
                .lines()
                .filter(|l| l.split('\t').next().and_then(|t| t.parse::<i64>().ok()).is_some_and(|t| t >= cut))
                .map(|l| format!("{l}\n"))
                .collect();
            let _ = fs::write(&path, keep);
        }
    }
}

// ---------------------------------------------------------------- alerts

pub struct Alert {
    pub time: i64,
    pub key: String,
    pub text: String,
}

pub fn load_alerts() -> Vec<Alert> {
    fs::read_to_string(alerts_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            Some(Alert { time: f.next()?.parse().ok()?, key: f.next()?.to_string(), text: f.next()?.to_string() })
        })
        .collect()
}

/// Rules over the latest samples: (key, cooldown seconds, message).
fn rules(recent: &[Sample]) -> Vec<(String, i64, String)> {
    let mut out = Vec::new();
    let Some(last) = recent.last() else { return out };
    // Only judge a run of samples with no gap in it.
    let run = |n: usize| -> Option<&[Sample]> {
        let s = &recent[recent.len().checked_sub(n)?..];
        s.windows(2).all(|w| w[1].time - w[0].time <= MAX_GAP).then_some(s)
    };
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;

    if last.disk_free > 0 && last.disk_free < 30 << 30 {
        out.push(("disk".into(), 6 * 3600, format!("Only {:.0} GB free on disk. Open diskclean to clean up.", gb(last.disk_free))));
    }
    if let Some(s) = run(3) {
        if s.iter().all(|x| x.on_ac && x.battery.is_some() && x.watts < -1.0) {
            let w = s.iter().map(|x| -x.watts).sum::<f64>() / s.len() as f64;
            out.push(("drain-ac".into(), 2 * 3600, format!("Battery is draining while plugged in ({w:.0} W): the charger is too weak for this load.")));
        }
        if s.iter().all(|x| x.pressure == 4) {
            out.push(("memory".into(), 2 * 3600, "Memory pressure has been critical for 3 minutes. Quit an app you do not need.".into()));
        }
    }
    if let Some(s) = run(5) {
        if s.iter().all(|x| !x.on_ac && x.watts < -20.0) {
            let w = s.iter().map(|x| -x.watts).sum::<f64>() / s.len() as f64;
            out.push(("drain".into(), 2 * 3600, format!("Heavy battery drain: {w:.0} W for 5 minutes. Check diskclean > Power.")));
        }
    }
    if let Some(s) = run(10) {
        // An app that used 2+ cores in each of the last 10 minutes.
        for (app, _) in &s[s.len() - 1].apps_cpu {
            let cores: Vec<f32> = s.iter().map(|x| x.apps_cpu.iter().find(|(n, _)| n == app).map_or(0.0, |(_, c)| *c)).collect();
            if cores.iter().all(|&c| c >= 2.0) {
                let avg = cores.iter().sum::<f32>() / cores.len() as f32;
                out.push((format!("busy:{app}"), 2 * 3600, format!("{app} has used {avg:.1} cores for 10 minutes. This heats the laptop and drains the battery.")));
            }
        }
    }
    out
}

fn notify(text: &str) {
    let esc = text.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("display notification \"{esc}\" with title \"diskclean\"");
    let _ = sys::run("osascript", &["-e", &script], Duration::from_secs(10));
}

fn check_alerts(now: i64) {
    if alerts_off_file().exists() {
        return;
    }
    let recent: Vec<Sample> = tail(&samples_file(), 12).iter().filter_map(|l| Sample::parse(l)).collect();
    let fired: Vec<Alert> = tail(&alerts_file(), 200).iter().filter_map(|l| {
        let mut f = l.splitn(3, '\t');
        Some(Alert { time: f.next()?.parse().ok()?, key: f.next()?.to_string(), text: f.next()?.to_string() })
    }).collect();
    for (key, cooldown, text) in rules(&recent) {
        if fired.iter().any(|a| a.key == key && now - a.time < cooldown) {
            continue;
        }
        notify(&text);
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(alerts_file()) {
            let _ = writeln!(f, "{now}\t{key}\t{}", text.replace(['\t', '\n'], " "));
        }
    }
}

// ---------------------------------------------------------------- launchd

fn uid() -> u32 {
    sys::uid()
}

pub fn installed() -> bool {
    plist_file().exists()
}

fn install() -> Result<(), String> {
    let bin = sys::home().join(".local/bin/diskclean");
    let exe = if bin.exists() { bin } else { std::env::current_exe().map_err(|e| e.to_string())? };
    let log = data_dir().join("record.log");
    let _ = fs::create_dir_all(data_dir());
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{}</string><string>record</string></array>
  <key>StartInterval</key><integer>60</integer>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Background</string>
  <key>LowPriorityIO</key><true/>
  <key>Nice</key><integer>10</integer>
  <key>StandardErrorPath</key><string>{}</string>
</dict>
</plist>
"#,
        exe.display(),
        log.display()
    );
    let path = plist_file();
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(&path, plist).map_err(|e| e.to_string())?;
    let domain = format!("gui/{}", uid());
    let _ = sys::run("launchctl", &["bootout", &format!("{domain}/{LABEL}")], Duration::from_secs(10));
    sys::run("launchctl", &["bootstrap", &domain, &path.display().to_string()], Duration::from_secs(10))
        .ok_or("launchctl could not load the agent")?;
    println!("Background recording is on: one sample a minute into {}.", sys::short(&samples_file()));
    println!("Turn it off with `diskclean record --uninstall`.");
    Ok(())
}

fn uninstall() -> Result<(), String> {
    let _ = sys::run("launchctl", &["bootout", &format!("gui/{}/{LABEL}", uid())], Duration::from_secs(10));
    let _ = fs::remove_file(plist_file());
    println!("Background recording is off. Past samples stay in {}.", sys::short(&samples_file()));
    Ok(())
}

fn status() {
    let lines = tail(&samples_file(), 1);
    let last = lines.last().and_then(|l| Sample::parse(l));
    let count = fs::read_to_string(samples_file()).map_or(0, |t| t.lines().count());
    println!("Background recording: {}", if installed() { "on" } else { "off" });
    println!("Alerts: {}", if alerts_off_file().exists() { "off" } else { "on" });
    println!("Samples: {count}{}", last.map(|s| format!(", last {}", crate::fmt::ago(sys::now() - s.time))).unwrap_or_default());
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &[], &["--install", "--uninstall", "--status"])?;
    if args.has("--install") {
        return install();
    }
    if args.has("--uninstall") {
        return uninstall();
    }
    if args.has("--status") {
        status();
        return Ok(());
    }
    let s = take()?;
    append(&s);
    check_alerts(s.time);
    Ok(())
}

/// `diskclean alerts on|off|test`
pub fn alerts(raw: &[String]) -> Result<(), String> {
    match raw.first().map(String::as_str) {
        Some("off") => {
            let f = alerts_off_file();
            if let Some(d) = f.parent() {
                let _ = fs::create_dir_all(d);
            }
            fs::write(&f, "").map_err(|e| e.to_string())?;
            println!("Alerts are off.");
        }
        Some("on") => {
            let _ = fs::remove_file(alerts_off_file());
            println!("Alerts are on{}.", if installed() { "" } else { " (they need `diskclean record --install`)" });
        }
        Some("test") => {
            notify("Test alert: notifications from diskclean work.");
            println!("Sent a test notification.");
        }
        _ => {
            let a = load_alerts();
            if a.is_empty() {
                println!("No alerts yet.");
            }
            let now = sys::now();
            for x in a.iter().rev().take(20) {
                println!("{:>8}  {}", crate::fmt::ago(now - x.time), x.text);
            }
            println!("\nUse `diskclean alerts on|off|test`.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: i64, f: impl Fn(&mut Sample)) -> Sample {
        let mut x = Sample { time: t, secs: 60, mem_total: 16 << 30, disk_free: 100 << 30, on_ac: true, battery: Some(80), pressure: 1, ..Sample::default() };
        f(&mut x);
        x
    }

    fn keys(v: &[Sample]) -> Vec<String> {
        rules(v).into_iter().map(|r| r.0).collect()
    }

    #[test]
    fn line_round_trip() {
        let a = s(1000, |x| {
            x.apps_cpu = vec![("Google Chrome".into(), 1.25), ("a=b|c".into(), 0.5)];
            x.apps_mem = vec![("Claude".into(), 123)];
            x.watts = -3.5;
        });
        let b = Sample::parse(a.line().trim_end()).unwrap();
        assert_eq!(b.time, 1000);
        assert_eq!(b.apps_cpu[0], ("Google Chrome".to_string(), 1.25));
        assert_eq!(b.apps_cpu[1].0, "a b c");
        assert_eq!(b.apps_mem, vec![("Claude".to_string(), 123)]);
        assert_eq!(b.watts, -3.5);
        assert_eq!(b.battery, Some(80));
    }

    #[test]
    fn quiet_system_has_no_alerts() {
        let v: Vec<Sample> = (0..12).map(|i| s(i * 60, |_| {})).collect();
        assert!(keys(&v).is_empty());
    }

    #[test]
    fn low_disk() {
        let v = vec![s(0, |x| x.disk_free = 20 << 30)];
        assert_eq!(keys(&v), vec!["disk"]);
    }

    #[test]
    fn draining_on_ac_needs_three_samples_in_a_row() {
        let drain = |x: &mut Sample| x.watts = -5.0;
        let v: Vec<Sample> = (0..3).map(|i| s(i * 60, drain)).collect();
        assert_eq!(keys(&v), vec!["drain-ac"]);
        let two: Vec<Sample> = vec![s(0, |_| {}), s(60, drain), s(120, drain)];
        assert!(keys(&two).is_empty());
        // A sleep gap breaks the run.
        let gap = vec![s(0, drain), s(60, drain), s(60 + MAX_GAP + 1, drain)];
        assert!(keys(&gap).is_empty());
    }

    #[test]
    fn busy_app_for_ten_minutes() {
        let busy = |c: f32| move |x: &mut Sample| x.apps_cpu = vec![("Docker VM".into(), c)];
        let v: Vec<Sample> = (0..10).map(|i| s(i * 60, busy(3.0))).collect();
        assert_eq!(keys(&v), vec!["busy:Docker VM"]);
        let mut short: Vec<Sample> = (0..10).map(|i| s(i * 60, busy(3.0))).collect();
        short[4].apps_cpu[0].1 = 1.0;
        assert!(keys(&short).is_empty());
    }

    #[test]
    fn heavy_drain_on_battery() {
        let v: Vec<Sample> = (0..5).map(|i| s(i * 60, |x| {
            x.on_ac = false;
            x.watts = -25.0;
        }))
        .collect();
        assert_eq!(keys(&v), vec!["drain"]);
    }
}
