//! Live system data for `diskclean live` and `diskclean sys`.
//!
//! Fast data (CPU, memory, network from `sysinfo`, processes from `procs`) comes on
//! every `refresh`. Slower macOS sources (vm_stat, battery, energy impact, Docker,
//! power settings, watched folder sizes) run in background threads and land in
//! `Slow`, so the screen never waits on them. This module has no screen code, so
//! a desktop front end can reuse it as is (some fields are only for that).
#![allow(dead_code)]

use crate::procs::Table;
use crate::{history, paths, scan, sys};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{Networks, System};

pub const HISTORY: usize = 600;

/// Power of a process or an app.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Watts {
    pub cpu: f32,
    /// Its part of what the graphics chip takes, by GPU time.
    pub gpu: f32,
    /// The part of `cpu` that is a guess from CPU time: macOS does not tell
    /// the energy of processes of other users.
    pub guess: f32,
}

impl Watts {
    pub fn all(self) -> f32 {
        self.cpu + self.gpu
    }

    /// More of it is guessed than measured.
    pub fn rough(self) -> bool {
        self.guess > self.all() * 0.5
    }

    pub fn add(&mut self, o: Watts) {
        self.cpu += o.cpu;
        self.gpu += o.gpu;
        self.guess += o.guess;
    }
}

/// "1.24 W", with "about" for a guess. None when it is next to nothing.
pub fn watts(w: Watts) -> Option<String> {
    (w.all() >= 0.005).then(|| format!("{}{:.2} W", if w.rough() { "≈" } else { "" }, w.all()))
}

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub app: String,
    pub exe: String,
    pub cpu: f32,
    pub mem: u64,
    /// Bytes per second read from and written to disk.
    pub read: u64,
    pub write: u64,
    /// Power it takes, almost all of which turns into heat.
    pub power: Watts,
    /// Network bytes per second (only while the network view is open).
    pub net_in: u64,
    pub net_out: u64,
    pub runtime: u64,
}

#[derive(Clone, Debug, Default)]
pub struct App {
    pub name: String,
    pub procs: usize,
    pub pids: Vec<u32>,
    pub cpu: f32,
    pub mem: u64,
    pub read: u64,
    pub write: u64,
    pub power: Watts,
    /// Joules since diskclean was opened.
    pub used: f64,
    pub net_in: u64,
    pub net_out: u64,
}

/// Memory split the way Activity Monitor shows it.
#[derive(Clone, Debug, Default)]
pub struct VmMem {
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
    pub cached: u64,
    pub free: u64,
    pub swapins: u64,
    pub swapouts: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Battery {
    pub percent: u32,
    /// Full charge capacity as a share of the design capacity.
    pub health: Option<u32>,
    pub cycles: u32,
    pub on_ac: bool,
    pub charging: bool,
    pub full: bool,
    /// Watts into (+) or out of (-) the battery.
    pub watts: f64,
    /// Watts the whole Mac takes, screen and all.
    pub load: Option<f64>,
    /// Minutes, when macOS has an estimate.
    pub to_empty: Option<u32>,
    pub to_full: Option<u32>,
    pub adapter_w: Option<u32>,
    pub adapter: String,
}

#[derive(Clone, Debug, Default)]
pub struct Blocker {
    pub pid: u32,
    pub process: String,
    pub kind: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct Container {
    pub name: String,
    pub cpu: f32,
    pub mem: String,
    pub mem_pct: f32,
    pub net: String,
    pub block: String,
}

#[derive(Clone, Debug, Default)]
pub struct DockerInfo {
    pub running: bool,
    pub vm_cpus: Option<u32>,
    pub vm_mem: Option<u64>,
    pub containers: Vec<Container>,
    pub df: Vec<crate::docker::Row>,
}

#[derive(Clone, Debug, Default)]
pub struct SpotSize {
    pub label: String,
    pub path: String,
    pub hint: String,
    pub bytes: u64,
    pub newest: i64,
    /// Size at the last `diskclean report` run.
    pub before: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Power {
    pub low_power_battery: Option<bool>,
    pub display_sleep_battery: Option<u32>,
    pub thermal: Vec<String>,
}

#[derive(Default)]
pub struct Slow {
    pub vm: Option<VmMem>,
    /// 1 normal, 2 warning, 4 critical.
    pub pressure: i32,
    pub battery: Option<Battery>,
    pub power_by: HashMap<u32, Watts>,
    /// Joules of each process since the last look at them.
    pub joules: HashMap<u32, f64>,
    pub net: HashMap<u32, (u64, u64)>,
    pub blockers: Vec<Blocker>,
    pub power: Power,
    pub docker: Option<DockerInfo>,
    pub disk: Option<sys::Disk>,
    pub spots: Vec<SpotSize>,
    pub spots_at: Option<i64>,
    pub spots_scanning: bool,
    pub last_report: Option<i64>,
    pub docker_info_at: Option<Instant>,
    pub docker_df_at: Option<Instant>,
}

/// Rolling history for the graphs, newest last.
#[derive(Default)]
pub struct History {
    pub cpu: VecDeque<u64>,
    pub mem: VecDeque<u64>,
    pub net_in: VecDeque<u64>,
    pub net_out: VecDeque<u64>,
    pub read: VecDeque<u64>,
    pub write: VecDeque<u64>,
    /// Battery power in deciwatts, in or out (see `Battery::watts` for direction).
    pub drain: VecDeque<u64>,
}

fn push(q: &mut VecDeque<u64>, v: u64) {
    if q.len() == HISTORY {
        q.pop_front();
    }
    q.push_back(v);
}

#[derive(Default)]
pub struct Snap {
    pub host: String,
    pub cpu_brand: String,
    pub cpu: f32,
    pub cores: Vec<f32>,
    pub load: [f64; 3],
    pub uptime: u64,
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub net_in: u64,
    pub net_out: u64,
    pub read: u64,
    pub write: u64,
    pub procs: Vec<Proc>,
    pub apps: Vec<App>,
}

/// Shared switches the screen flips so the background threads only do costly work when needed.
#[derive(Default)]
pub struct Wants {
    pub net: AtomicBool,
    pub rescan: AtomicBool,
    pub stop: AtomicBool,
    /// Window hidden or minimized: collect nothing.
    pub idle: AtomicBool,
}

pub struct Monitor {
    sys: System,
    table: Table,
    nets: Networks,
    last: Instant,
    pub slow: Arc<Mutex<Slow>>,
    pub wants: Arc<Wants>,
    pub snap: Snap,
    pub hist: History,
    /// Joules each app has used since diskclean was opened.
    used: HashMap<String, f64>,
    pub opened: Instant,
}

impl Monitor {
    /// Starts the background collectors. `background` false runs none (for one-shot use).
    pub fn new(background: bool) -> Result<Monitor, String> {
        let sys = System::new().map_err(|e| format!("cannot read system data: {e}"))?;
        let nets = Networks::new_with_refreshed_list().map_err(|e| format!("cannot read network data: {e}"))?;
        let slow = Arc::new(Mutex::new(Slow::default()));
        let wants = Arc::new(Wants::default());
        if background {
            if let Some((t, spots)) = load_spot_cache() {
                let mut s = slow.lock().unwrap();
                s.spots = spots;
                s.spots_at = Some(t);
                s.last_report = history::last().map(|h| h.time);
            }
            spawn_workers(&slow, &wants);
        }
        let mut m = Monitor { sys, table: Table::default(), nets, last: Instant::now(), slow, wants, snap: Snap::default(), hist: History::default(), used: HashMap::new(), opened: Instant::now() };
        m.snap.host = System::host_name().unwrap_or_default();
        m.refresh();
        Ok(m)
    }

    pub fn refresh(&mut self) {
        let secs = self.last.elapsed().as_secs_f64().max(0.2);
        self.last = Instant::now();
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.table.refresh();
        self.nets.refresh(true);

        let s = &mut self.snap;
        s.cpu = self.sys.global_cpu_usage();
        s.cores = self.sys.cpus().iter().map(|c| c.usage()).collect();
        if s.cpu_brand.is_empty() {
            s.cpu_brand = self.sys.cpus().first().map(|c| c.brand().to_string()).unwrap_or_default();
        }
        if let Ok(l) = System::load_average() {
            s.load = [l.one, l.five, l.fifteen];
        }
        s.uptime = System::uptime().unwrap_or(0);
        s.mem_total = self.sys.total_memory();
        s.swap_total = self.sys.total_swap();
        s.swap_used = self.sys.used_swap();

        let (mut rx, mut tx) = (0u64, 0u64);
        for (name, d) in self.nets.iter() {
            if !name.to_string_lossy().starts_with("lo") {
                rx += d.received();
                tx += d.transmitted();
            }
        }
        s.net_in = (rx as f64 / secs) as u64;
        s.net_out = (tx as f64 / secs) as u64;

        let mut slow = self.slow.lock().unwrap();
        let joules = std::mem::take(&mut slow.joules);
        s.mem_used = match &slow.vm {
            Some(v) => v.app + v.wired + v.compressed,
            None => self.sys.used_memory(),
        };
        s.procs = self
            .table
            .all
            .iter()
            .map(|(&pid, p)| {
                let (ni, no) = slow.net.get(&pid).copied().unwrap_or((0, 0));
                Proc {
                    pid,
                    ppid: p.parent,
                    app: app_of(pid, &p.name, p.exe.as_deref()),
                    exe: p.exe.as_ref().map(|e| e.display().to_string()).unwrap_or_default(),
                    name: p.name.clone(),
                    cpu: p.cpu,
                    mem: p.mem,
                    read: (p.read as f64 / secs) as u64,
                    write: (p.write as f64 / secs) as u64,
                    power: slow.power_by.get(&pid).copied().unwrap_or_default(),
                    net_in: ni,
                    net_out: no,
                    runtime: p.runtime,
                }
            })
            .collect();
        let battery_watts = slow.battery.as_ref().map(|b| b.watts);
        drop(slow);

        s.read = s.procs.iter().map(|p| p.read).sum();
        s.write = s.procs.iter().map(|p| p.write).sum();
        for p in &s.procs {
            if let Some(j) = joules.get(&p.pid) {
                *self.used.entry(p.app.clone()).or_default() += j;
            }
        }
        s.apps = group(&s.procs);
        for a in &mut s.apps {
            a.used = self.used.get(&a.name).copied().unwrap_or(0.0);
        }

        let h = &mut self.hist;
        push(&mut h.cpu, s.cpu.round() as u64);
        push(&mut h.mem, if s.mem_total > 0 { s.mem_used * 100 / s.mem_total } else { 0 });
        push(&mut h.net_in, s.net_in);
        push(&mut h.net_out, s.net_out);
        push(&mut h.read, s.read);
        push(&mut h.write, s.write);
        push(&mut h.drain, battery_watts.map_or(0, |w| (w.abs() * 10.0) as u64));
    }

    /// Sends SIGTERM to the given processes. Returns how many accepted it.
    pub fn terminate(&self, pids: &[u32]) -> usize {
        pids.iter().filter(|p| self.table.quit(**p)).count()
    }

    /// Runs every slow collector once, in this thread (for `diskclean sys`).
    pub fn collect_once(&mut self) {
        let vm = vm_stat();
        let pressure = pressure();
        let battery = battery();
        let (power_by, joules) = power_use();
        let blockers = blockers();
        let power = power();
        let disk = sys::disk();
        {
            let mut s = self.slow.lock().unwrap();
            s.vm = vm;
            s.pressure = pressure;
            s.battery = battery;
            (s.power_by, s.joules) = (power_by, joules);
            s.blockers = blockers;
            s.power = power;
            s.disk = disk;
        }
        let docker = docker_info(&DockerInfo::default(), true, true);
        self.slow.lock().unwrap().docker = Some(docker);
        self.refresh();
    }
}

/// Top-level app a process belongs to: the outermost `.app` bundle in its path.
const VM_PROCESS: &str = "com.apple.Virtualization.VirtualMachine";
pub const DOCKER_VM: &str = "Docker VM";

/// Like `app_name`, but names each virtual machine after the app that started
/// it (Docker, Claude, ...). All VMs run as the same Apple process.
pub fn app_of(pid: u32, name: &str, exe: Option<&Path>) -> String {
    if name != VM_PROCESS {
        return app_name(name, exe);
    }
    static OWNERS: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);
    let mut g = OWNERS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(n) = m.get(&pid) {
        return n.clone();
    }
    let owner = sys::run("launchctl", &["print", &format!("pid/{pid}")], Duration::from_secs(3)).and_then(|o| vm_owner(&o));
    let n = vm_label(owner.as_deref());
    // A pid is only reused after its VM is gone; drop stale entries now and then.
    if m.len() > 64 {
        m.clear();
    }
    m.insert(pid, n.clone());
    n
}

/// Bundle id of the app a VM belongs to, from `launchctl print pid/N`.
fn vm_owner(out: &str) -> Option<String> {
    out.lines().find_map(|l| l.trim().strip_prefix("bundle ID = ")).map(|b| b.trim().to_string())
}

fn vm_label(bundle: Option<&str>) -> String {
    match bundle {
        Some("com.docker.docker") => DOCKER_VM.to_string(),
        Some(b) if b.contains("anthropic") || b.contains("claude") => "Claude VM (Cowork)".to_string(),
        Some(b) if !b.is_empty() => {
            let last = b.rsplit('.').next().unwrap_or(b);
            let mut c = last.chars();
            let cap: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
            format!("{cap} VM")
        }
        _ => "Virtual machine".to_string(),
    }
}

pub fn app_name(name: &str, exe: Option<&Path>) -> String {
    if let Some(p) = exe {
        let s = p.to_string_lossy();
        if let Some(i) = s.find(".app/") {
            let pre = &s[..i];
            let app = &pre[pre.rfind('/').map_or(0, |j| j + 1)..];
            return match app {
                "claude" => "Claude Code".to_string(),
                _ => app.to_string(),
            };
        }
    }
    if name == VM_PROCESS {
        return "Virtual machine".to_string();
    }
    if name.starts_with("python") || name.starts_with("Python") {
        return "Python".to_string();
    }
    if name.starts_with("com.docker") || name == "vpnkit" || name.starts_with("docker") {
        return "Docker".to_string();
    }
    if name == "node" || name == "rustc" || name == "cargo" || name == "zsh" || name == "bash" {
        return name.to_string();
    }
    name.to_string()
}

pub fn group(procs: &[Proc]) -> Vec<App> {
    let mut m: HashMap<&str, App> = HashMap::new();
    for p in procs {
        let a = m.entry(p.app.as_str()).or_insert_with(|| App { name: p.app.clone(), ..App::default() });
        a.procs += 1;
        a.pids.push(p.pid);
        a.cpu += p.cpu;
        a.mem += p.mem;
        a.read += p.read;
        a.write += p.write;
        a.power.add(p.power);
        a.net_in += p.net_in;
        a.net_out += p.net_out;
    }
    m.into_values().collect()
}

/// Processes of an app whose parent is outside it (quitting these ends the app).
pub fn roots(procs: &[Proc], app: &App) -> Vec<u32> {
    let set: HashSet<u32> = app.pids.iter().copied().collect();
    procs.iter().filter(|p| set.contains(&p.pid) && !set.contains(&p.ppid)).map(|p| p.pid).collect()
}

// ---------------------------------------------------------------- workers

fn spawn_workers(slow: &Arc<Mutex<Slow>>, wants: &Arc<Wants>) {
    let every = |name: &str, slow: &Arc<Mutex<Slow>>, wants: &Arc<Wants>, period: Duration, wake: bool, f: fn(&Mutex<Slow>, &Wants)| {
        let slow = Arc::clone(slow);
        let wants = Arc::clone(wants);
        sys::thread(name, move || {
            while !wants.stop.load(Relaxed) {
                let t = Instant::now();
                if !wants.idle.load(Relaxed) || wake {
                    f(&slow, &wants);
                }
                let rest = period.saturating_sub(t.elapsed());
                // Sleep in short steps so a rescan request or stop is noticed quickly.
                let until = Instant::now() + rest;
                while Instant::now() < until && !wants.stop.load(Relaxed) && !(wake && wants.rescan.load(Relaxed)) {
                    std::thread::sleep(Duration::from_millis(200).min(until - Instant::now()));
                }
            }
        });
    };
    every("memory", slow, wants, Duration::from_secs(2), false, |s, _| {
        let vm = vm_stat();
        let p = pressure();
        let mut s = s.lock().unwrap();
        s.vm = vm;
        s.pressure = p;
    });
    every("battery", slow, wants, Duration::from_secs(5), false, |s, _| {
        let b = battery();
        s.lock().unwrap().battery = b;
    });
    every("power", slow, wants, Duration::from_secs(15), false, |s, _| {
        let b = blockers();
        let p = power();
        let d = sys::disk();
        let mut s = s.lock().unwrap();
        s.blockers = b;
        s.power = p;
        s.disk = d;
    });
    every("watts", slow, wants, Duration::from_secs(5), false, |s, _| {
        let (w, j) = power_use();
        let mut s = s.lock().unwrap();
        s.power_by = w;
        // Not yet picked up: both count.
        for (pid, j) in j {
            *s.joules.entry(pid).or_default() += j;
        }
    });
    // `nettop` is the costliest source: only run it while the network view is open.
    every("nettop", slow, wants, Duration::from_secs(4), false, |s, w| {
        if w.net.load(Relaxed) {
            let n = nettop();
            s.lock().unwrap().net = n;
        } else {
            s.lock().unwrap().net.clear();
        }
    });
    // Containers every 10 s; `docker info` (0.7 s of CPU) every 5 min and
    // `docker system df` every 2 min, since those change slowly.
    every("docker", slow, wants, Duration::from_secs(10), false, |s, _| {
        let (prev, info_due, df_due) = {
            let s = s.lock().unwrap();
            let due = |t: Option<Instant>, secs| t.is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
            (s.docker.clone().unwrap_or_default(), due(s.docker_info_at, 300) || s.docker.as_ref().is_none_or(|d| !d.running), due(s.docker_df_at, 120))
        };
        let d = docker_info(&prev, info_due, df_due);
        let mut s = s.lock().unwrap();
        if d.running {
            if info_due {
                s.docker_info_at = Some(Instant::now());
            }
            if df_due {
                s.docker_df_at = Some(Instant::now());
            }
        }
        s.docker = Some(d);
    });
    // Watched folder sizes are costly to measure: only when the Disk view asks.
    every("folders", slow, wants, Duration::from_secs(3600), true, |s, w| {
        if !w.rescan.swap(false, Relaxed) {
            return;
        }
        s.lock().unwrap().spots_scanning = true;
        let spots = spot_sizes(4);
        save_spot_cache(&spots, sys::now());
        let last = history::last().map(|h| h.time);
        let mut s = s.lock().unwrap();
        s.spots = spots;
        s.spots_at = Some(sys::now());
        s.spots_scanning = false;
        s.last_report = last;
    });
}

// ---------------------------------------------------------------- sources

pub fn vm_stat() -> Option<VmMem> {
    if let Some(p) = sys::pages() {
        return Some(VmMem {
            app: p.anonymous.saturating_sub(p.purgeable) * p.size,
            wired: p.wired * p.size,
            compressed: p.compressor * p.size,
            cached: (p.files + p.purgeable) * p.size,
            free: p.free * p.size,
            swapins: p.swapins,
            swapouts: p.swapouts,
        });
    }
    vm_stat_program()
}

/// The same from the program `vm_stat`.
fn vm_stat_program() -> Option<VmMem> {
    parse_vm_stat(&sys::run("vm_stat", &[], Duration::from_secs(5))?)
}

fn parse_vm_stat(out: &str) -> Option<VmMem> {
    let page: u64 = out
        .lines()
        .next()
        .and_then(|l| l.split("page size of ").nth(1))
        .and_then(|r| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(16384);
    let mut v: HashMap<&str, u64> = HashMap::new();
    for l in out.lines().skip(1) {
        if let Some((k, n)) = l.split_once(':') {
            if let Ok(n) = n.trim().trim_end_matches('.').parse::<u64>() {
                v.insert(k.trim().trim_matches('"'), n);
            }
        }
    }
    if v.is_empty() {
        return None;
    }
    let g = |k: &str| v.get(k).copied().unwrap_or(0);
    Some(VmMem {
        app: g("Anonymous pages").saturating_sub(g("Pages purgeable")) * page,
        wired: g("Pages wired down") * page,
        compressed: g("Pages occupied by compressor") * page,
        cached: (g("File-backed pages") + g("Pages purgeable")) * page,
        free: g("Pages free") * page,
        swapins: g("Swapins"),
        swapouts: g("Swapouts"),
    })
}

pub fn pressure() -> i32 {
    sys::number(c"kern.memorystatus_vm_pressure_level").unwrap_or(0)
}

/// Value after `"Key" = ` or `"Key"=` in ioreg output.
fn ioreg_val<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(i) = text[from..].find(&pat) {
        let rest = text[from + i + pat.len()..].trim_start();
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            let end = r.find(|c: char| c == ',' || c == '}' || c == '\n' || c == ')').unwrap_or(r.len());
            return Some(r[..end].trim());
        }
        from += i + pat.len();
    }
    None
}

pub fn battery() -> Option<Battery> {
    parse_battery(&sys::run("ioreg", &["-rn", "AppleSmartBattery"], Duration::from_secs(5))?)
}

fn parse_battery(out: &str) -> Option<Battery> {
    let num = |k: &str| ioreg_val(out, k).and_then(|v| v.parse::<u64>().ok());
    let yes = |k: &str| ioreg_val(out, k) == Some("Yes");
    let percent = num("CurrentCapacity")? as u32;
    let health = match (num("AppleRawMaxCapacity"), num("DesignCapacity")) {
        (Some(m), Some(d)) if d > 0 => Some((m * 100 / d) as u32),
        _ => None,
    };
    let volts = num("Voltage").unwrap_or(0) as f64 / 1000.0;
    // ioreg prints the signed current as an unsigned 64-bit number.
    let amps = num("InstantAmperage").or(num("Amperage")).map_or(0, |a| a as i64) as f64 / 1000.0;
    let mins = |k: &str| num(k).filter(|&m| m > 0 && m < 65535).map(|m| m as u32);
    let adapter = out
        .find("\"AdapterDetails\"")
        .map(|i| &out[i..])
        .map(|a| &a[..a.find('}').unwrap_or(a.len())])
        .unwrap_or("");
    let on_ac = yes("ExternalConnected");
    let watts = volts * amps;
    // IsCharging can lag; power flowing in on AC is charging.
    let charging = yes("IsCharging") || (on_ac && watts > 0.5);
    Some(Battery {
        percent,
        health,
        cycles: num("CycleCount").unwrap_or(0) as u32,
        on_ac,
        charging,
        full: yes("FullyCharged"),
        watts,
        // On battery the battery knows best; else the Mac's own meter, which
        // moves about once a minute.
        load: if !on_ac && watts < 0.0 { Some(-watts) } else { num("SystemLoad").map(|m| m as f64 / 1000.0).filter(|w| *w > 0.0 && *w < 500.0) },
        to_empty: if on_ac { None } else { mins("AvgTimeToEmpty").or(mins("TimeRemaining")) },
        to_full: if charging { mins("AvgTimeToFull") } else { None },
        adapter_w: if on_ac { ioreg_val(adapter, "Watts").and_then(|w| w.parse().ok()) } else { None },
        adapter: if on_ac {
            ioreg_val(adapter, "Name").map(|n| n.trim_matches('"').trim().to_string()).unwrap_or_default()
        } else {
            String::new()
        },
    })
}

/// Counters of the last look, for the change since then.
pub struct Meter {
    books: HashMap<u32, sys::Books>,
    at: Instant,
    #[cfg(feature = "gui")]
    gpu: Option<(crate::chip::GpuEnergy, HashMap<u32, u64>)>,
}

impl Meter {
    pub fn open() -> Meter {
        #[cfg(feature = "gui")]
        let gpu = crate::chip::GpuEnergy::open().map(|g| (g, crate::signs::gpu_time()));
        Meter {
            books: sys::books(),
            at: Instant::now(),
            #[cfg(feature = "gui")]
            gpu,
        }
    }

    /// Joules since the last look, and how many seconds that was.
    pub fn read(&mut self) -> (HashMap<u32, Joules>, f64) {
        #[cfg(feature = "gui")]
        let (total, times) = self.gpu.as_mut().map_or((0.0, HashMap::new()), |(meter, old)| {
            let new = crate::signs::gpu_time();
            let took = new.iter().map(|(p, t)| (*p, t.saturating_sub(old.get(p).copied().unwrap_or(0)))).collect();
            *old = new;
            (meter.read().unwrap_or(0.0), took)
        });
        #[cfg(not(feature = "gui"))]
        let (total, times) = (0.0, HashMap::new());
        let (books, secs) = (sys::books(), self.at.elapsed().as_secs_f64());
        self.at = Instant::now();
        let mut m = processor(&self.books, &books);
        self.books = books;
        graphics(&mut m, total, &times);
        (m, secs)
    }
}

/// Energy of a process for one stretch of time, in joules.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Joules {
    pub cpu: f64,
    pub gpu: f64,
    pub guess: bool,
    /// Seconds of CPU.
    pub secs: f64,
}

/// What each process took on the processor between two looks. Our own user's
/// processes have an energy counter. The others are taken to need as much for
/// a second of CPU as ours did.
fn processor(a: &HashMap<u32, sys::Books>, b: &HashMap<u32, sys::Books>) -> HashMap<u32, Joules> {
    let took: Vec<(u32, f64, Option<f64>)> = b
        .iter()
        .map(|(pid, now)| {
            // A new process, or an old number used again: all of it is new.
            let was = a.get(pid).filter(|w| w.start == now.start && w.cpu <= now.cpu).copied().unwrap_or_default();
            (*pid, now.cpu - was.cpu, now.energy.map(|e| (e - was.energy.unwrap_or(0.0)).max(0.0)))
        })
        .collect();
    let (secs, joules) = took.iter().filter_map(|t| Some((t.1, t.2?))).fold((0.0, 0.0), |s, t| (s.0 + t.0, s.1 + t.1));
    // Some Macs do not count energy: then a watt for a busy core.
    let counted = joules > 0.0;
    let per_sec = if counted && secs > 0.05 { (joules / secs).clamp(0.1, 10.0) } else { 1.0 };
    took.into_iter()
        .map(|(pid, secs, energy)| match energy.filter(|_| counted) {
            Some(j) => (pid, Joules { cpu: j, secs, ..Joules::default() }),
            None => (pid, Joules { cpu: secs * per_sec, gpu: 0.0, guess: true, secs }),
        })
        .collect()
}

/// Shares the energy of the graphics chip out by GPU time.
fn graphics(m: &mut HashMap<u32, Joules>, total: f64, times: &HashMap<u32, u64>) {
    let all: u64 = times.values().sum();
    for (pid, t) in times.iter().filter(|t| *t.1 > 0) {
        m.entry(*pid).or_default().gpu = total * *t as f64 / all as f64;
    }
}

/// Watts of every process now, and its joules since the last call.
fn power_use() -> (HashMap<u32, Watts>, HashMap<u32, f64>) {
    thread_local! {
        static METER: std::cell::RefCell<Option<Meter>> = const { std::cell::RefCell::new(None) };
    }
    METER.with_borrow_mut(|meter| {
        let first = meter.is_none();
        let meter = meter.get_or_insert_with(Meter::open);
        if meter.books.is_empty() {
            // This macOS does not show its books.
            let w = top_power().into_iter().map(|(p, percent)| (p, Watts { cpu: percent / 100.0, gpu: 0.0, guess: percent / 100.0 })).collect();
            return (w, HashMap::new());
        }
        let sum = |j: &Joules| j.cpu + j.gpu;
        let mut joules = HashMap::new();
        // After a long break the average since then is not what happens now.
        if first || meter.at.elapsed() > Duration::from_secs(30) {
            if !first {
                joules = meter.read().0.iter().map(|(p, j)| (*p, sum(j))).collect();
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let (now, secs) = meter.read();
        for (p, j) in &now {
            *joules.entry(*p).or_default() += sum(j);
        }
        let w = |j: f64| (j / secs) as f32;
        (now.into_iter().map(|(p, j)| (p, Watts { cpu: w(j.cpu), gpu: w(j.gpu), guess: if j.guess { w(j.cpu) } else { 0.0 } })).filter(|x| x.1.all() > 0.0005).collect(), joules)
    })
}

fn top_power() -> HashMap<u32, f32> {
    sys::run("top", &["-l", "2", "-s", "1", "-n", "40", "-o", "power", "-stats", "pid,power"], Duration::from_secs(10))
        .map_or_else(HashMap::new, |o| parse_top_power(&o))
}

/// Pid and power columns of the second `top` sample (the first has no rates).
fn parse_top_power(out: &str) -> HashMap<u32, f32> {
    let mut m = HashMap::new();
    let mut headers = 0;
    for l in out.lines() {
        if l.starts_with("PID") {
            headers += 1;
            continue;
        }
        if headers < 2 {
            continue;
        }
        let mut f = l.split_whitespace();
        if let (Some(Ok(pid)), Some(Ok(p))) = (f.next().map(str::parse::<u32>), f.next().map(str::parse::<f32>)) {
            m.insert(pid, p);
        }
    }
    m
}

/// Compressed (or swapped out) memory per pid, for every user's processes.
#[cfg(feature = "gui")]
pub fn compressed() -> HashMap<u32, u64> {
    let books = sys::books();
    if !books.is_empty() {
        return books.into_iter().map(|(pid, b)| (pid, b.packed)).collect();
    }
    sys::run("top", &["-l", "1", "-stats", "pid,cmprs"], Duration::from_secs(10)).map_or_else(HashMap::new, |o| parse_top_compressed(&o))
}

#[cfg(any(feature = "gui", test))]
fn parse_top_compressed(out: &str) -> HashMap<u32, u64> {
    out.lines()
        .skip_while(|l| !l.starts_with("PID"))
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            Some((f.next()?.parse().ok()?, crate::fmt::parse_size(f.next()?.trim_end_matches(['+', '-']))?))
        })
        .collect()
}

/// Network bytes per second per pid, from the second `nettop` sample.
fn nettop() -> HashMap<u32, (u64, u64)> {
    sys::run("nettop", &["-P", "-L", "2", "-d", "-s", "1", "-x", "-J", "bytes_in,bytes_out"], Duration::from_secs(8))
        .map_or_else(HashMap::new, |o| parse_nettop(&o))
}

/// Rows look like `apsd.382,7810,62579,`; the second sample holds the deltas.
pub fn parse_nettop(out: &str) -> HashMap<u32, (u64, u64)> {
    let last = out.rsplit(",bytes_in,bytes_out,").next().unwrap_or("");
    let mut m = HashMap::new();
    for l in last.lines() {
        let f: Vec<&str> = l.split(',').collect();
        if f.len() < 3 {
            continue;
        }
        let Some(pid) = f[0].rsplit('.').next().and_then(|p| p.parse::<u32>().ok()) else { continue };
        let (i, o) = (f[1].parse().unwrap_or(0), f[2].parse().unwrap_or(0));
        let e = m.entry(pid).or_insert((0, 0));
        e.0 += i;
        e.1 += o;
    }
    m
}

/// What keeps the Mac awake, from `pmset -g assertions`.
fn blockers() -> Vec<Blocker> {
    sys::run("pmset", &["-g", "assertions"], Duration::from_secs(5)).map_or_else(Vec::new, |o| parse_assertions(&o))
}

fn parse_assertions(out: &str) -> Vec<Blocker> {
    let keep = ["PreventUserIdleSystemSleep", "PreventSystemSleep", "NoIdleSleepAssertion", "PreventUserIdleDisplaySleep", "NoDisplaySleepAssertion"];
    let mut v = Vec::new();
    for l in out.lines() {
        let l = l.trim();
        let Some(rest) = l.strip_prefix("pid ") else { continue };
        let Some((pid, rest)) = rest.split_once('(') else { continue };
        let Some((process, rest)) = rest.split_once(')') else { continue };
        let Some(kind) = keep.iter().find(|k| rest.contains(*k)) else { continue };
        if process == "powerd" {
            continue; // "prevent sleep while display is on" is normal
        }
        let reason = rest.split("named: ").nth(1).unwrap_or("").trim().trim_matches('"').to_string();
        v.push(Blocker { pid: pid.parse().unwrap_or(0), process: process.to_string(), kind: kind.to_string(), reason });
    }
    v
}

fn power() -> Power {
    let mut p = Power::default();
    if let Some(out) = sys::run("pmset", &["-g", "custom"], Duration::from_secs(5)) {
        parse_pmset_custom(&out, &mut p);
    }
    if let Some(out) = sys::run("pmset", &["-g", "therm"], Duration::from_secs(5)) {
        p.thermal = parse_therm(&out);
    }
    p
}

/// Low Power Mode and display sleep from the "Battery Power:" section.
fn parse_pmset_custom(out: &str, p: &mut Power) {
    let mut in_batt = false;
    for l in out.lines() {
        if !l.starts_with(' ') {
            in_batt = l.starts_with("Battery Power");
            continue;
        }
        if !in_batt {
            continue;
        }
        let mut f = l.split_whitespace();
        match (f.next(), f.next().and_then(|v| v.parse::<u32>().ok())) {
            (Some("lowpowermode"), Some(v)) => p.low_power_battery = Some(v == 1),
            (Some("displaysleep"), Some(v)) => p.display_sleep_battery = Some(v),
            _ => {}
        }
    }
}

/// Thermal notes, without the "nothing recorded" lines.
fn parse_therm(out: &str) -> Vec<String> {
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Note: No ") && !l.contains("Thermal Warning Level") && !l.contains("Performance Warning Level"))
        .map(str::to_string)
        .collect()
}

fn docker_info(prev: &DockerInfo, info_due: bool, df_due: bool) -> DockerInfo {
    if !sys::running("com.docker.backend") && !sys::running("Docker") {
        return DockerInfo::default();
    }
    let mut d = DockerInfo { running: true, vm_cpus: prev.vm_cpus, vm_mem: prev.vm_mem, df: prev.df.clone(), ..DockerInfo::default() };
    if info_due {
        let Some(info) = sys::run("docker", &["info", "--format", "{{.NCPU}} {{.MemTotal}}"], Duration::from_secs(10)) else {
            return DockerInfo::default();
        };
        let mut f = info.split_whitespace();
        d.vm_cpus = f.next().and_then(|v| v.parse().ok());
        d.vm_mem = f.next().and_then(|v| v.parse().ok());
    }
    if let Some(out) = sys::run("docker", &["stats", "--no-stream", "--format", "{{json .}}"], Duration::from_secs(15)) {
        d.containers = parse_docker_stats(&out);
    }
    if df_due {
        if let Some(df) = crate::docker::usage() {
            d.df = df;
        }
    }
    d
}

/// One container per `{{json .}}` line, busiest first.
fn parse_docker_stats(out: &str) -> Vec<Container> {
    let mut v: Vec<Container> = out
            .lines()
            .filter(|l| l.contains('{'))
            .map(|l| Container {
                name: crate::docker::field(l, "Name").unwrap_or_default(),
                cpu: crate::docker::field(l, "CPUPerc").unwrap_or_default().trim_end_matches('%').parse().unwrap_or(0.0),
                mem: crate::docker::field(l, "MemUsage").unwrap_or_default(),
                mem_pct: crate::docker::field(l, "MemPerc").unwrap_or_default().trim_end_matches('%').parse().unwrap_or(0.0),
                net: crate::docker::field(l, "NetIO").unwrap_or_default(),
                block: crate::docker::field(l, "BlockIO").unwrap_or_default(),
            })
            .collect();
    v.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    v
}

fn spot_sizes(threads: usize) -> Vec<SpotSize> {
    let spots = paths::spots();
    let roots: Vec<_> = spots.iter().map(|s| s.path.clone()).collect();
    let stats = scan::measure_with(&roots, threads, true);
    let before = history::last().map(|h| h.values).unwrap_or_default();
    let mut v: Vec<SpotSize> = spots
        .iter()
        .zip(stats)
        .map(|(sp, st)| {
            let key = format!("spot:{}", sys::short(&sp.path));
            SpotSize {
                label: sp.label.clone(),
                path: sys::short(&sp.path),
                hint: sp.hint.clone(),
                bytes: st.bytes,
                newest: st.newest,
                before: before.get(&key).copied(),
            }
        })
        .collect();
    v.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    v
}

/// Watched folder sizes are slow to measure, so the last result is kept on disk.
fn spot_cache_file() -> std::path::PathBuf {
    sys::home().join(".local/share/diskclean/spots.tsv")
}

/// Measures every watched place on one low-priority thread and refreshes
/// the app's cache.
pub fn measure_spots() -> Vec<SpotSize> {
    let v = spot_sizes(1);
    save_spot_cache(&v, sys::now());
    v
}

fn save_spot_cache(spots: &[SpotSize], at: i64) {
    let mut text = format!("{at}\n");
    for s in spots {
        let clean = |v: &str| v.replace(['\t', '\n'], " ");
        text.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            s.bytes,
            s.newest,
            s.before.map_or(-1, |b| b as i64),
            clean(&s.label),
            clean(&s.path),
            clean(&s.hint)
        ));
    }
    let f = spot_cache_file();
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(f, text);
}

/// Updates the sizes after cleaning `bytes` from the place at `root`, of which
/// `trashed` went to the Trash, without measuring everything again.
#[cfg(feature = "gui")]
pub fn spot_cleaned(slow: &Mutex<Slow>, root: &std::path::Path, bytes: u64, trashed: u64) {
    // Docker shrinks its disk image by its own amount: measure that one file.
    let exact = root.is_file().then(|| scan::measure(&[root.to_path_buf()])[0].bytes);
    let trash = sys::home().join(".Trash");
    let mut s = slow.lock().unwrap();
    for sp in &mut s.spots {
        let p = sys::expand(&sp.path);
        if p == root {
            sp.bytes = exact.unwrap_or(sp.bytes.saturating_sub(bytes));
        } else if p == trash {
            sp.bytes += trashed;
        }
    }
    if let Some(at) = s.spots_at {
        save_spot_cache(&s.spots, at);
    }
}

fn load_spot_cache() -> Option<(i64, Vec<SpotSize>)> {
    let text = std::fs::read_to_string(spot_cache_file()).ok()?;
    let mut lines = text.lines();
    let t: i64 = lines.next()?.trim().parse().ok()?;
    let spots = lines
        .filter_map(|l| {
            let f: Vec<&str> = l.splitn(6, '\t').collect();
            if f.len() < 6 {
                return None;
            }
            let before: i64 = f[2].parse().ok()?;
            Some(SpotSize {
                bytes: f[0].parse().ok()?,
                newest: f[1].parse().ok()?,
                before: (before >= 0).then_some(before as u64),
                label: f[3].to_string(),
                path: f[4].to_string(),
                hint: f[5].to_string(),
            })
        })
        .collect();
    Some((t, spots))
}

/// Asks for a new folder measurement when there is none, or the last one is
/// over 6 hours old (a day on battery). Measuring takes a core or two for a
/// minute or more, and background recording already refreshes it every 6
/// hours plugged in; "Measure again" in the Disk view forces it.
pub fn want_spots(m: &Monitor) {
    let s = m.slow.lock().unwrap();
    let on_battery = s.battery.as_ref().is_some_and(|b| !b.on_ac);
    let max_age = if on_battery { 24 * 3600 } else { 6 * 3600 };
    if !s.spots_scanning && s.spots_at.is_none_or(|t| sys::now() - t > max_age) {
        m.wants.rescan.store(true, Relaxed);
    }
}

// ---------------------------------------------------------------- insights

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    Bad,
    Warn,
    Info,
}

/// Plain-language findings: what is wrong right now and why.
pub fn insights(snap: &Snap, slow: &Slow, hist: &History) -> Vec<(Level, String)> {
    let mut v = Vec::new();
    let ncores = snap.cores.len().max(1) as f32;
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;

    // CPU: judge on the last 30 s so a short spike does not alarm.
    let recent: Vec<u64> = hist.cpu.iter().rev().take(30).copied().collect();
    let avg = if recent.is_empty() { 0.0 } else { recent.iter().sum::<u64>() as f32 / recent.len() as f32 };
    let mut by_cpu: Vec<&App> = snap.apps.iter().collect();
    by_cpu.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    if avg >= 60.0 {
        let top = by_cpu.first();
        let who = top.map(|a| format!(": {} uses {:.1} of {} cores", a.name, a.cpu / 100.0, ncores as u32)).unwrap_or_default();
        v.push((if avg >= 85.0 { Level::Bad } else { Level::Warn }, format!("CPU busy ({avg:.0}% for 30 s){who}. This is what heats the laptop.")));
    }
    for a in by_cpu.iter().take(3) {
        if a.name.ends_with(" VM") && a.name != DOCKER_VM && a.cpu >= 150.0 {
            v.push((Level::Warn, format!("{} is using {:.1} cores.", a.name, a.cpu / 100.0)));
        }
        if a.name == DOCKER_VM && a.cpu >= 150.0 {
            let ctr = slow
                .docker
                .as_ref()
                .and_then(|d| d.containers.first())
                .map(|c| format!(" Busiest container: {} ({:.0}%).", c.name, c.cpu))
                .unwrap_or_default();
            v.push((Level::Warn, format!("Docker VM is using {:.1} cores.{ctr}", a.cpu / 100.0)));
        }
    }

    // Memory.
    match slow.pressure {
        4 => v.push((Level::Bad, "Memory pressure is critical: apps will slow down. Quit big apps.".into())),
        2 => v.push((Level::Warn, "Memory pressure is high: macOS is compressing and swapping.".into())),
        _ => {}
    }
    if snap.swap_used > 2 << 30 {
        v.push((Level::Warn, format!("Swap in use: {:.1} GB written to disk because memory is full.", gb(snap.swap_used))));
    }
    let mut by_mem: Vec<&App> = snap.apps.iter().collect();
    by_mem.sort_by(|a, b| b.mem.cmp(&a.mem));
    if let Some(a) = by_mem.first().filter(|a| a.mem > snap.mem_total / 4) {
        v.push((Level::Info, format!("{} holds {:.1} GB of memory ({} processes).", a.name, gb(a.mem), a.procs)));
    }

    // Battery.
    if let Some(b) = &slow.battery {
        if b.on_ac && b.watts < -1.0 {
            let w = b.adapter_w.map(|w| format!("{w} W charger")).unwrap_or_else(|| "charger".into());
            v.push((Level::Bad, format!("Battery draining while plugged in ({:.0} W): the {w} is too weak for this load.", -b.watts)));
        } else if !b.on_ac && b.watts < -15.0 {
            v.push((Level::Warn, format!("Heavy battery drain: {:.0} W. Check the energy column for the cause.", -b.watts)));
        }
        if let Some(h) = b.health.filter(|&h| h < 85) {
            v.push((if h < 80 { Level::Warn } else { Level::Info }, format!("Battery health {h}% after {} cycles: it holds {}% less than new.", b.cycles, 100 - h)));
        }
    }
    for t in &slow.power.thermal {
        v.push((Level::Bad, format!("Thermal: {t}")));
    }
    let blockers: Vec<String> = slow
        .blockers
        .iter()
        .filter(|b| b.kind.contains("Sleep") && !["WindowServer", "rcd", "coreaudiod"].contains(&b.process.as_str()))
        .map(|b| b.process.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !blockers.is_empty() {
        v.push((Level::Info, format!("Keeping the Mac awake: {}.", blockers.join(", "))));
    }
    if let Some(d) = slow.power.display_sleep_battery.filter(|&d| d == 0 || d > 15) {
        let when = if d == 0 { "never".into() } else { format!("after {d} min") };
        v.push((Level::Info, format!("On battery the screen turns off {when}; 5 min saves battery.")));
    }

    // Disk.
    if let Some(d) = &slow.disk {
        let free = gb(d.avail);
        if free < 30.0 {
            v.push((Level::Bad, format!("Disk almost full: {free:.0} GB free. Run `diskclean clean`.")));
        } else if free < 60.0 {
            v.push((Level::Warn, format!("Disk getting full: {free:.0} GB free.")));
        }
    }
    for s in &slow.spots {
        if let Some(b) = s.before {
            if s.bytes > b + (2 << 30) {
                v.push((Level::Info, format!("{} grew {:.1} GB since the last report.", s.label, gb(s.bytes - b))));
            }
        }
    }
    v.sort_by_key(|(l, _)| *l);
    v
}

// Real outputs captured on macOS (Apple M3); expected values were read from the
// files by hand, so a format change in a macOS update shows up here.
#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = 16384;

    #[test]
    fn vm_stat_pages_to_bytes() {
        let v = parse_vm_stat(include_str!("testdata/vm_stat.txt")).unwrap();
        assert_eq!(v.app, (336925 - 5911) * PAGE);
        assert_eq!(v.wired, 134718 * PAGE);
        assert_eq!(v.compressed, 383597 * PAGE);
        assert_eq!(v.cached, (152259 + 5911) * PAGE);
        assert_eq!(v.free, 4686 * PAGE);
        assert_eq!((v.swapins, v.swapouts), (333835, 720963));
        assert!(parse_vm_stat("garbage").is_none());
    }

    #[test]
    fn our_own_vm_stat_agrees_with_the_program() {
        let near = |a: u64, b: u64| a.abs_diff(b) < 300 << 20;
        // Memory moves between two looks: the best of three.
        let ok = (0..3).any(|_| {
            let (a, b) = (vm_stat().unwrap(), vm_stat_program().unwrap());
            near(a.app, b.app) && near(a.wired, b.wired) && near(a.compressed, b.compressed) && near(a.cached, b.cached) && near(a.free, b.free) && b.swapins - a.swapins < 50_000 && b.swapouts - a.swapouts < 50_000
        });
        assert!(ok, "{:?} {:?}", vm_stat(), vm_stat_program());
        assert!([1, 2, 4].contains(&pressure()));
    }

    #[test]
    fn vm_stat_reads_the_page_size() {
        let v = parse_vm_stat("Mach Virtual Memory Statistics: (page size of 4096 bytes)\nPages free:  10.\n").unwrap();
        assert_eq!(v.free, 40960);
    }

    #[test]
    fn battery_on_battery() {
        let b = parse_battery(include_str!("testdata/ioreg_battery.txt")).unwrap();
        assert_eq!((b.percent, b.cycles), (47, 537));
        assert_eq!(b.health, Some(3707 * 100 / 4563));
        assert!(!b.on_ac && !b.charging && !b.full);
        // InstantAmperage 18446744073709549282 is -2334 mA at 11.183 V.
        assert!((b.watts - 11.183 * -2.334).abs() < 0.01, "{}", b.watts);
        assert_eq!(b.to_empty, Some(71));
        assert_eq!(b.to_full, None, "65535 means no estimate");
        assert_eq!(b.adapter_w, None);
    }

    #[test]
    fn battery_charging_on_ac() {
        let t = r#"
    "CurrentCapacity" = 80
    "Voltage" = 12000
    "InstantAmperage" = 1500
    "ExternalConnected" = Yes
    "IsCharging" = No
    "AvgTimeToFull" = 45
    "AdapterDetails" = {"Watts"=35,"Name"="35W USB-C Power Adapter"}
"#;
        let b = parse_battery(t).unwrap();
        assert!(b.on_ac && b.charging, "power flowing in counts as charging");
        assert!((b.watts - 18.0).abs() < 0.01);
        assert_eq!(b.to_full, Some(45));
        assert_eq!(b.to_empty, None);
        assert_eq!(b.adapter_w, Some(35));
        assert_eq!(b.adapter, "35W USB-C Power Adapter");
        assert!(parse_battery("no battery here").is_none(), "desktop Macs have none");
    }

    #[test]
    fn power_is_measured_for_us_and_guessed_for_others() {
        let own = |cpu: f64, j: f64, start| sys::Books { cpu, energy: Some(j), start, ..Default::default() };
        let other = |cpu: f64| sys::Books { cpu, ..Default::default() };
        let a = [(1, own(2.0, 10.0, 7)), (2, own(5.0, 5.0, 7)), (3, other(9.0)), (4, own(50.0, 90.0, 7))].into();
        let b = [(1, own(3.0, 13.0, 7)), (2, own(5.0, 5.0, 7)), (3, other(9.5)), (4, own(1.0, 1.0, 8)), (5, other(0.25))].into();
        let took = processor(&a, &b);
        assert_eq!((took[&1].secs, took[&3].secs, took[&4].secs), (1.0, 0.5, 1.0));
        let plain = |m: HashMap<u32, Joules>| -> HashMap<u32, Joules> { m.into_iter().map(|(p, j)| (p, Joules { secs: 0.0, ..j })).collect() };
        let mut m = plain(took);
        let cpu = |j: f64, guess| Joules { cpu: j, gpu: 0.0, guess, secs: 0.0 };
        // Ours took 4 J for 2 s, so the others take 2 J for each second.
        assert_eq!(m, [(1, cpu(3.0, false)), (2, cpu(0.0, false)), (3, cpu(1.0, true)), (4, cpu(1.0, false)), (5, cpu(0.5, true))].into());
        graphics(&mut m, 8.0, &[(1, 300), (3, 100), (2, 0)].into());
        assert_eq!((m[&1].gpu, m[&2].gpu, m[&3].gpu), (6.0, 0.0, 2.0), "by GPU time");
        // A Mac that counts no energy.
        let b = [(1, own(3.0, 10.0, 7))].into();
        assert_eq!(plain(processor(&a, &b)), [(1, cpu(1.0, true))].into());
    }

    #[test]
    fn a_busy_program_takes_power() {
        let mut kid = std::process::Command::new("/bin/sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
        let (w, j) = power_use();
        let _ = kid.kill();
        let _ = kid.wait();
        let (w, j) = (w[&kid.id()], j[&kid.id()]);
        // A core of a Mac takes from a tenth of a watt to some watts.
        assert!(w.cpu > 0.02 && w.cpu < 15.0 && j > 0.0, "{w:?} {j} J");
        assert_eq!(w.guess, 0.0, "ours is measured");
    }

    #[test]
    fn watts_in_words() {
        let w = |cpu, guess| Watts { cpu, gpu: 0.0, guess };
        assert_eq!([w(1.236, 0.0), w(0.5, 0.5), w(0.5, 0.1), w(0.004, 0.0)].map(watts), [Some("1.24 W".into()), Some("≈0.50 W".into()), Some("0.50 W".into()), None]);
    }

    #[test]
    fn the_kernel_has_books_on_every_process() {
        // One that works for a while, so that units and rounding do not hide.
        let mut kid = std::process::Command::new("/bin/sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let ps = |pid: u32| -> f64 {
            let t = sys::run("ps", &["-o", "time=", "-p", &pid.to_string()], Duration::from_secs(5)).unwrap();
            t.trim().split(':').fold(0.0, |s, x| s * 60.0 + x.parse::<f64>().unwrap())
        };
        let (from, books, to) = (ps(kid.id()), sys::books(), ps(kid.id()));
        let _ = kid.kill();
        let _ = kid.wait();
        // A process of root, which only the books know.
        let (root, all) = (books[&1].cpu, ps(1));
        assert!(all < 1.0 || (root > all * 0.7 && root < all * 1.1), "{root} s, ps says {all} s");
        let got = books[&kid.id()].cpu;
        assert!(from > 0.1 && got > from - 0.02 && got < to + 0.02, "{got} s, ps says {from} to {to} s");
    }

    #[test]
    fn top_power_uses_second_sample() {
        let m = parse_top_power(include_str!("testdata/top_power.txt"));
        assert_eq!(m.get(&54203), Some(&231.6));
        assert_eq!(m.get(&411), Some(&18.0));
        assert_eq!(m.len(), 8, "-n 8 rows of the second sample");
    }

    #[test]
    fn nettop_second_block_per_pid() {
        let m = parse_nettop(include_str!("testdata/nettop.txt"));
        assert_eq!(m.get(&483), Some(&(30725, 10133)));
        assert_eq!(m.get(&730), Some(&(673, 42112)), "names with spaces and dots");
        assert_eq!(m.get(&16902), Some(&(34664, 0)));
        assert_eq!(m.values().filter(|v| v.0 + v.1 > 0).count(), 4);
        assert!(parse_nettop("").is_empty());
    }

    #[test]
    fn assertions_skip_powerd() {
        let v = parse_assertions(include_str!("testdata/pmset_assertions.txt"));
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!((v[0].pid, v[0].process.as_str(), v[0].kind.as_str(), v[0].reason.as_str()), (25975, "Claude", "NoIdleSleepAssertion", "Electron"));
    }

    #[test]
    fn pmset_custom_battery_section() {
        let mut p = Power::default();
        parse_pmset_custom(include_str!("testdata/pmset_custom.txt"), &mut p);
        assert_eq!((p.low_power_battery, p.display_sleep_battery), (Some(false), Some(120)));
        let mut q = Power::default();
        parse_pmset_custom("AC Power:\n lowpowermode 1\nBattery Power:\n lowpowermode 1\n displaysleep 2\n", &mut q);
        assert_eq!((q.low_power_battery, q.display_sleep_battery), (Some(true), Some(2)));
    }

    #[test]
    fn therm_keeps_only_real_warnings() {
        assert!(parse_therm(include_str!("testdata/pmset_therm.txt")).is_empty());
        let v = parse_therm("2026-12-10 Thermal Warning Level set to 0\nCPU_Speed_Limit \t= 80\n");
        assert_eq!(v, vec!["CPU_Speed_Limit \t= 80"]);
    }

    #[test]
    fn docker_stats_busiest_first() {
        let v = parse_docker_stats(include_str!("testdata/docker_stats.txt"));
        let names: Vec<&str> = v.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["hr-1803669196c5", "hr-982c2146a82f", "hr-aa490b80cb9a", "app-db"]);
        assert!((v[3].cpu - 1.44).abs() < 1e-4 && (v[3].mem_pct - 0.25).abs() < 1e-4);
        assert_eq!(v[3].block, "1.77MB / 299kB");
    }

    #[test]
    fn vm_owner_names() {
        let b = vm_owner(include_str!("testdata/launchctl_vm.txt"));
        assert_eq!(b.as_deref(), Some("com.docker.docker"));
        assert_eq!(vm_label(b.as_deref()), "Docker VM");
        assert_eq!(vm_label(Some("com.anthropic.claudefordesktop")), "Claude VM (Cowork)");
        assert_eq!(vm_label(Some("com.utmapp.UTM")), "UTM VM");
        assert_eq!(vm_label(None), "Virtual machine");
        assert_eq!(vm_owner("Could not find service"), None);
    }

    #[test]
    fn app_names() {
        let chrome = Path::new("/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Framework.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)");
        assert_eq!(app_name("Google Chrome Helper (Renderer)", Some(chrome)), "Google Chrome");
        assert_eq!(app_name("com.apple.Virtualization.VirtualMachine", None), "Virtual machine");
        assert_eq!(app_name("python3.12", None), "Python");
        assert_eq!(app_name("com.docker.backend", None), "Docker");
        assert_eq!(app_name("zsh", None), "zsh");
    }

    #[test]
    fn compressed_memory_from_top() {
        let m = parse_top_compressed("Processes: 3\n\nPID    CMPRS\n817    142M \n95    0B\n12    1024K+\n7   2G\n");
        assert_eq!((m[&817], m[&95], m[&12], m[&7]), (142 << 20, 0, 1 << 20, 2 << 30));
    }
}
