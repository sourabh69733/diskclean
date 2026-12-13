//! Docker guard: spots a Docker VM that holds memory or CPU it does not
//! need, and fixes it on request (stop idle containers, lower the VM's
//! limits, or quit Docker). Every action asks first and refuses while
//! Docker is busy, so running builds and tests are never cut off.

use crate::cli::Args;
use crate::fmt::*;
use crate::{brain, monitor, record, sys};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A container counts as busy above this CPU percent.
const BUSY_CPU: f32 = 5.0;
/// The VM counts as busy above this many cores over the last 15 minutes.
const BUSY_CORES: f64 = 0.3;

pub fn settings_file() -> PathBuf {
    sys::home().join("Library/Group Containers/group.com.docker/settings-store.json")
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub cpus: Option<u32>,
    pub mem: Option<u64>,
    pub saver: bool,
    pub saver_secs: Option<u64>,
}

pub fn read_settings() -> Option<Settings> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(settings_file()).ok()?).ok()?;
    Some(Settings {
        cpus: v["Cpus"].as_u64().map(|c| c as u32),
        mem: v["MemoryMiB"].as_u64().map(|m| m << 20),
        saver: v["UseResourceSaver"].as_bool().unwrap_or(false),
        saver_secs: v["AutoPauseTimeoutSeconds"].as_u64(),
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ctr {
    pub name: String,
    pub image: String,
    /// "3 days ago" style, from `docker ps`.
    pub up: String,
    pub cpu: f32,
    pub mem: u64,
}

/// "26.54MiB / 7.651GiB" -> bytes of the first number (1024-based).
fn mem_used(s: &str) -> u64 {
    let s = s.split('/').next().unwrap_or("").trim();
    let idx = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let n: f64 = s[..idx].parse().unwrap_or(0.0);
    let mult = match s[idx..].trim() {
        "KiB" | "kB" => 1024.0,
        "MiB" | "MB" => 1024.0 * 1024.0,
        "GiB" | "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    (n * mult) as u64
}

fn parse_ctrs(ps: &str, stats: &str) -> Vec<Ctr> {
    use crate::docker::field;
    let mut v: Vec<Ctr> = ps
        .lines()
        .filter(|l| l.contains('{'))
        .map(|l| Ctr {
            name: field(l, "Names").unwrap_or_default(),
            image: field(l, "Image").unwrap_or_default(),
            up: field(l, "RunningFor").unwrap_or_default(),
            ..Ctr::default()
        })
        .collect();
    for l in stats.lines().filter(|l| l.contains('{')) {
        let name = field(l, "Name").unwrap_or_default();
        if let Some(c) = v.iter_mut().find(|c| c.name == name) {
            c.cpu = field(l, "CPUPerc").unwrap_or_default().trim_end_matches('%').parse().unwrap_or(0.0);
            c.mem = mem_used(&field(l, "MemUsage").unwrap_or_default());
        }
    }
    v
}

pub fn docker_running() -> bool {
    sys::running("com.docker.backend")
}

/// Running containers with their CPU and memory now.
pub fn containers() -> Vec<Ctr> {
    let t = Duration::from_secs(20);
    let ps = sys::run("docker", &["ps", "--format", "{{json .}}"], t).unwrap_or_default();
    let stats = if ps.trim().is_empty() { String::new() } else { sys::run("docker", &["stats", "--no-stream", "--format", "{{json .}}"], t).unwrap_or_default() };
    parse_ctrs(&ps, &stats)
}

/// Memory macOS has given Docker's VM: its real footprint.
fn vm_footprint() -> u64 {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let Ok(mut s) = System::new() else { return 0 };
    s.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet));
    s.processes()
        .values()
        .filter(|p| p.name().to_string_lossy().contains("Virtualization"))
        .filter(|p| monitor::app_of(p.pid().as_u32(), &p.name().to_string_lossy(), p.exe()) == monitor::DOCKER_VM)
        .map(|p| sys::footprint(p.pid().as_u32()).unwrap_or_else(|| p.memory()))
        .sum()
}

/// Everything the rules look at, gathered once.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub running: bool,
    pub settings: Option<Settings>,
    pub ctrs: Vec<Ctr>,
    pub vm_mem: u64,
    /// Docker VM cores over the last 15 minutes, from the recorder.
    pub vm_cores: f64,
    pub ram: u64,
    pub ncpu: u32,
    /// Seconds of high memory pressure and the most swap, last 24 hours.
    pub tight_secs: i64,
    pub swap_max: u64,
    /// Times this week Docker used 2+ cores for 10 minutes (heat alerts).
    pub heat_alerts: usize,
}

impl State {
    pub fn busy(&self) -> bool {
        self.vm_cores >= BUSY_CORES || self.ctrs.iter().any(|c| c.cpu >= BUSY_CPU)
    }

    pub fn idle_ctrs(&self) -> Vec<&Ctr> {
        self.ctrs.iter().filter(|c| c.cpu < BUSY_CPU).collect()
    }
}

pub fn gather() -> State {
    let now = sys::now();
    let samples = record::load_samples();
    let recent: Vec<&record::Sample> = samples.iter().filter(|x| x.time >= now - 15 * 60).collect();
    let vm_cores = if recent.is_empty() {
        0.0
    } else {
        recent
            .iter()
            .map(|x| x.apps_cpu.iter().filter(|(a, _)| brain::alias(a) == monitor::DOCKER_VM).map(|(_, c)| *c as f64).sum::<f64>())
            .sum::<f64>()
            / recent.len() as f64
    };
    let day: Vec<&record::Sample> = samples.iter().filter(|x| x.time >= now - 86_400).collect();
    let heat_alerts = record::load_alerts()
        .iter()
        .filter(|a| a.time >= now - 7 * 86_400 && (a.key == format!("busy:{}", monitor::DOCKER_VM) || a.key == "busy:Virtual machines (Docker, Claude)"))
        .count();
    let running = docker_running();
    State {
        running,
        settings: read_settings(),
        ctrs: if running { containers() } else { Vec::new() },
        vm_mem: if running { vm_footprint() } else { 0 },
        vm_cores,
        ram: sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing().with_memory(sysinfo::MemoryRefreshKind::nothing().with_ram())).map_or(0, |x| x.total_memory()),
        ncpu: crate::blame::ncpu() as u32,
        tight_secs: day.iter().filter(|x| x.pressure >= 2).map(|x| x.secs.min(record::MAX_GAP)).sum(),
        swap_max: day.iter().map(|x| x.swap).max().unwrap_or(0),
        heat_alerts,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Stop these containers (`docker start NAME` brings one back).
    Stop(Vec<String>),
    /// New VM limits: memory in GB and CPUs. Restarts Docker.
    Limit { mem_gb: u64, cpus: u32 },
    Quit,
}

impl Action {
    /// The `diskclean docker-guard` arguments that do it.
    pub fn args(&self) -> Vec<String> {
        match self {
            Action::Stop(names) => [vec!["docker-guard".into(), "stop".into()], names.clone()].concat(),
            Action::Limit { mem_gb, cpus } => vec!["docker-guard".into(), "limit".into(), "--memory".into(), mem_gb.to_string(), "--cpus".into(), cpus.to_string()],
            Action::Quit => vec!["docker-guard".into(), "quit".into()],
        }
    }

    pub fn label(&self) -> String {
        match self {
            Action::Stop(n) => format!("Stop {}", if n.len() == 1 { n[0].clone() } else { format!("{} idle containers", n.len()) }),
            Action::Limit { mem_gb, cpus } => format!("Set Docker to {mem_gb} GB, {cpus} CPUs"),
            Action::Quit => "Quit Docker".into(),
        }
    }

    /// What happens, for the confirmation.
    pub fn explain(&self) -> String {
        match self {
            Action::Stop(n) => format!(
                "Runs `docker stop {}`. Their data stays; `docker start NAME` brings one back. With nothing running, Docker's Resource Saver pauses the VM and macOS gets its memory back.",
                n.join(" ")
            ),
            Action::Limit { mem_gb, cpus } => format!(
                "Quits Docker Desktop, sets its VM to {mem_gb} GB memory and {cpus} CPUs in its settings (a backup is kept), and starts it again. Running containers stop; ones with a restart policy start again. If builds fail for lack of memory, raise it in Docker Desktop > Settings > Resources."
            ),
            Action::Quit => "Quits Docker Desktop: its VM stops and all its memory goes back to macOS. Running containers stop. Open Docker again when you need it.".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub text: String,
    pub action: Option<Action>,
}

fn gb_f(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

/// The guard's rules, on gathered state.
pub fn findings(s: &State) -> Vec<Finding> {
    let mut out = Vec::new();
    if !s.running {
        return out;
    }
    let busy = s.busy();
    let idle: Vec<&Ctr> = s.idle_ctrs();
    let ctr_mem: u64 = s.ctrs.iter().map(|c| c.mem).sum();
    let saver = s.settings.as_ref().is_some_and(|x| x.saver);
    let names = |v: &[&Ctr]| v.iter().map(|c| format!("{} (up {})", c.name, c.up.trim_end_matches(" ago"))).collect::<Vec<_>>().join(", ");

    // 1. The VM holds far more than its containers use, and nothing is busy.
    if !busy && s.vm_mem >= 2 << 30 && ctr_mem < s.vm_mem / 4 {
        let what = if s.ctrs.is_empty() { "no containers are running".to_string() } else { format!("its containers use {}", size(ctr_mem)) };
        let (fix, action) = if s.ctrs.is_empty() {
            if saver {
                ("Resource Saver should pause it soon; quitting Docker frees it now.".to_string(), Action::Quit)
            } else {
                ("Quitting Docker frees it; turning on Resource Saver (Docker Desktop > Settings > Resources) pauses it on its own.".to_string(), Action::Quit)
            }
        } else if saver && idle.len() == s.ctrs.len() {
            (
                format!("Resource Saver cannot pause the VM while containers run, and all are idle: {}. Stopping them frees it.", names(&idle)),
                Action::Stop(idle.iter().map(|c| c.name.clone()).collect()),
            )
        } else {
            ("Stopping idle containers or quitting Docker frees it.".to_string(), Action::Stop(idle.iter().map(|c| c.name.clone()).collect()))
        };
        out.push(Finding { text: format!("Docker's VM holds {} of memory while {what}. {fix}", gb(s.vm_mem)), action: Some(action).filter(|a| !matches!(a, Action::Stop(v) if v.is_empty())) });
    }

    // 2. Limits sized for a bigger Mac.
    if let Some(set) = &s.settings {
        let ram_gb = gb_f(s.ram).round() as u64;
        let want_mem = (ram_gb / 4).max(4);
        let mem_gb = set.mem.map(|m| gb_f(m).round() as u64);
        let tight = s.tight_secs >= 3600 || s.swap_max >= 2 << 30;
        let mem_big = mem_gb.is_some_and(|m| m > want_mem && m * 2 >= ram_gb) && tight;
        let want_cpus = s.ncpu.saturating_sub(2).max(2);
        let cpus_all = set.cpus.is_some_and(|c| c >= s.ncpu) && s.heat_alerts > 0;
        if mem_big || cpus_all {
            let mut why = Vec::new();
            if mem_big {
                why.push(format!(
                    "Docker may take {} of your {} GB RAM, and memory was tight for {} in the last day (swap up to {}); macOS rarely gets VM memory back",
                    gb(set.mem.unwrap_or(0)),
                    ram_gb,
                    crate::past::span(s.tight_secs),
                    gb(s.swap_max)
                ));
            }
            if cpus_all {
                why.push(format!("it may use all {} cores and ran at 2+ cores for 10+ minutes {} times this week (heat)", s.ncpu, s.heat_alerts));
            }
            let mem = if mem_big { want_mem } else { mem_gb.unwrap_or(want_mem) };
            let cpus = if cpus_all { want_cpus } else { set.cpus.unwrap_or(want_cpus) };
            out.push(Finding {
                text: format!("{}. Suggested: {mem} GB memory, {cpus} CPUs (builds may run a little slower).", why.join("; and ")),
                action: Some(Action::Limit { mem_gb: mem, cpus }),
            });
        }
    }
    out
}

fn wait_until(secs: u64, f: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

fn quit_docker() -> Result<(), String> {
    sys::run("osascript", &["-e", "tell application id \"com.docker.docker\" to quit"], Duration::from_secs(30));
    if wait_until(90, || !docker_running()) {
        Ok(())
    } else {
        Err("Docker did not quit within 90 seconds; quit it from its menu bar icon.".into())
    }
}

/// Sets the VM limits in Docker Desktop's settings. Docker must be quit,
/// or it writes its own copy back.
fn write_limits(mem_gb: u64, cpus: u32) -> Result<(), String> {
    let path = settings_file();
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read Docker settings: {e}"))?;
    let mut v: Value = serde_json::from_str(&text).map_err(|e| format!("Docker settings are not valid JSON: {e}"))?;
    let obj = v.as_object_mut().ok_or("Docker settings are not a JSON object")?;
    let backup = path.with_extension("json.diskclean-backup");
    if !backup.exists() {
        std::fs::write(&backup, &text).map_err(|e| format!("backup failed: {e}"))?;
    }
    obj.insert("MemoryMiB".into(), (mem_gb * 1024).into());
    obj.insert("Cpus".into(), cpus.into());
    std::fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default()).map_err(|e| e.to_string())
}

fn refuse_if_busy(s: &State, force: bool) -> Result<(), String> {
    if s.busy() && !force {
        let busy: Vec<String> = s.ctrs.iter().filter(|c| c.cpu >= BUSY_CPU).map(|c| format!("{} ({:.0}% CPU)", c.name, c.cpu)).collect();
        return Err(format!(
            "Docker is busy ({}), so this would cut off running work. Try again when it is idle, or add --force.",
            if busy.is_empty() { format!("VM at {:.1} cores over the last 15 minutes", s.vm_cores) } else { busy.join(", ") }
        ));
    }
    Ok(())
}

fn confirm(yes: bool, q: &str) -> Result<(), String> {
    if yes || (sys::interactive() && sys::confirm(q)) {
        Ok(())
    } else if sys::interactive() {
        Err("Nothing changed.".into())
    } else {
        Err("Add --yes to do this without a prompt.".into())
    }
}

fn status(s: &State) {
    if !s.running {
        println!("Docker is not running: its VM uses no memory or CPU.");
        return;
    }
    let set = s.settings.clone().unwrap_or_default();
    println!(
        "{}  VM holds {} now (limit {}, {} CPUs) · {:.1} cores over the last 15 min · Resource Saver {}",
        bold("Docker"),
        gb(s.vm_mem),
        set.mem.map_or("?".into(), gb),
        set.cpus.map_or("?".into(), |c| c.to_string()),
        s.vm_cores,
        if set.saver { "on" } else { "off" }
    );
    if s.ctrs.is_empty() {
        println!("  No containers running.");
    }
    for c in &s.ctrs {
        let state = if c.cpu >= BUSY_CPU { yellow("busy") } else { dim("idle") };
        println!("  {}{}{}{}  {}", pad(&c.name, 28), pad(&format!("{:.1}% CPU", c.cpu), 12), pad(&size(c.mem), 10), pad(&c.up, 16), state);
    }
    let f = findings(s);
    println!();
    if f.is_empty() {
        println!("{}", green("Nothing to fix: Docker is not holding much more than it uses."));
    }
    for x in f {
        println!("• {}", x.text);
        if let Some(a) = x.action {
            println!("  {}", dim(&format!("{}: diskclean {}", a.label(), a.args().join(" "))));
        }
    }
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let sub = raw.first().map(String::as_str).unwrap_or("status");
    let rest = raw.get(1..).unwrap_or(&[]);
    let a = Args::parse(rest, &["--memory", "--cpus"], &["--yes", "--force"])?;
    let s = gather();
    match sub {
        "status" => {
            status(&s);
            Ok(())
        }
        "stop" => {
            if !s.running {
                return Err("Docker is not running.".into());
            }
            let names: Vec<String> = if a.pos.is_empty() { s.idle_ctrs().iter().map(|c| c.name.clone()).collect() } else { a.pos.clone() };
            if names.is_empty() {
                println!("No idle containers to stop.");
                return Ok(());
            }
            for n in &names {
                match s.ctrs.iter().find(|c| &c.name == n) {
                    None => return Err(format!("No running container named '{n}'.")),
                    Some(c) if c.cpu >= BUSY_CPU && !a.has("--force") => return Err(format!("{n} is busy ({:.0}% CPU); add --force to stop it anyway.", c.cpu)),
                    _ => {}
                }
            }
            confirm(a.has("--yes"), &format!("Stop {}? (`docker start NAME` brings one back)", names.join(", ")))?;
            let mut args = vec!["stop"];
            args.extend(names.iter().map(String::as_str));
            sys::run("docker", &args, Duration::from_secs(120)).ok_or("docker stop failed")?;
            println!("Stopped {}. Start one again with `docker start NAME`.", names.join(", "));
            if s.settings.as_ref().is_some_and(|x| x.saver) && names.len() == s.ctrs.len() {
                let secs = s.settings.as_ref().and_then(|x| x.saver_secs).unwrap_or(300);
                println!("Nothing runs now, so Resource Saver pauses the VM after {} minutes and macOS gets its memory back.", secs / 60);
            }
            Ok(())
        }
        "limit" => {
            let set = s.settings.clone().ok_or("Docker Desktop settings not found.")?;
            let mem: u64 = match a.get("--memory") {
                Some(_) => a.num("--memory", 4)?,
                None => set.mem.map_or(4, |m| gb_f(m).round() as u64),
            };
            let cpus = match a.get("--cpus") {
                Some(_) => a.num("--cpus", 4)? as u32,
                None => set.cpus.unwrap_or(s.ncpu),
            };
            let ram_gb = gb_f(s.ram).round() as u64;
            if !(2..ram_gb).contains(&mem) || !(1..=s.ncpu).contains(&cpus) {
                return Err(format!("Memory must be 2 to {} GB and CPUs 1 to {}.", ram_gb - 1, s.ncpu));
            }
            refuse_if_busy(&s, a.has("--force"))?;
            let stops = if s.ctrs.is_empty() { String::new() } else { format!(" Running containers stop: {}.", s.ctrs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")) };
            confirm(a.has("--yes"), &format!("Restart Docker with {mem} GB memory and {cpus} CPUs?{stops}"))?;
            if s.running {
                println!("Quitting Docker…");
                quit_docker()?;
            }
            write_limits(mem, cpus)?;
            println!("Set {mem} GB, {cpus} CPUs (old settings kept in {}). Starting Docker…", sys::short(&settings_file().with_extension("json.diskclean-backup")));
            sys::run("open", &["-b", "com.docker.docker"], Duration::from_secs(20));
            if wait_until(120, docker_running) {
                println!("Docker is running with the new limits.");
            } else {
                println!("Docker is still starting; check its menu bar icon.");
            }
            Ok(())
        }
        "quit" => {
            if !s.running {
                println!("Docker is not running.");
                return Ok(());
            }
            refuse_if_busy(&s, a.has("--force"))?;
            confirm(a.has("--yes"), "Quit Docker Desktop? Its VM stops and running containers stop.")?;
            quit_docker()?;
            println!("Docker has quit; its memory is back with macOS.");
            Ok(())
        }
        x => Err(format!("unknown docker-guard command '{x}' (status, stop, limit, quit)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctr(name: &str, cpu: f32, mem_mb: u64) -> Ctr {
        Ctr { name: name.into(), image: "img".into(), up: "3 days ago".into(), cpu, mem: mem_mb << 20 }
    }

    fn state() -> State {
        State {
            running: true,
            settings: Some(Settings { cpus: Some(8), mem: Some(8092 << 20), saver: true, saver_secs: Some(300) }),
            ctrs: vec![ctr("app-db", 2.5, 27)],
            vm_mem: 8 << 30,
            vm_cores: 0.03,
            ram: 16 << 30,
            ncpu: 8,
            tight_secs: 11 * 3600,
            swap_max: 8 << 30,
            heat_alerts: 3,
        }
    }

    #[test]
    fn idle_vm_and_big_limits() {
        let f = findings(&state());
        assert_eq!(f.len(), 2);
        assert!(f[0].text.contains("Resource Saver cannot pause"), "{}", f[0].text);
        assert_eq!(f[0].action, Some(Action::Stop(vec!["app-db".into()])));
        assert_eq!(f[1].action, Some(Action::Limit { mem_gb: 4, cpus: 6 }));
    }

    #[test]
    fn busy_docker_is_left_alone() {
        let mut s = state();
        s.ctrs.push(ctr("task-run", 180.0, 900));
        assert!(s.busy());
        assert!(findings(&s).iter().all(|f| !matches!(f.action, Some(Action::Stop(_)))));
        assert!(refuse_if_busy(&s, false).is_err());
        assert!(refuse_if_busy(&s, true).is_ok());
        // Recorded VM CPU alone also counts as busy.
        let mut s = state();
        s.vm_cores = 2.0;
        assert!(s.busy() && findings(&s).iter().all(|f| !matches!(f.action, Some(Action::Stop(_)))));
    }

    #[test]
    fn limits_only_when_they_hurt() {
        let mut s = state();
        s.tight_secs = 0;
        s.swap_max = 0;
        s.heat_alerts = 0;
        assert!(findings(&s).iter().all(|f| !matches!(f.action, Some(Action::Limit { .. }))));
        // Heat alone lowers CPUs and keeps memory.
        s.heat_alerts = 2;
        let f = findings(&s);
        assert_eq!(f.last().unwrap().action, Some(Action::Limit { mem_gb: 8, cpus: 6 }));
    }

    #[test]
    fn container_lists() {
        let ps = r#"{"Names":"app-db","Image":"postgres:16-alpine","RunningFor":"3 days ago"}"#;
        let st = r#"{"Name":"app-db","CPUPerc":"2.56%","MemUsage":"26.54MiB / 7.651GiB"}"#;
        let v = parse_ctrs(ps, st);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].cpu, v[0].mem, v[0].up.as_str()), (2.56, (26.54 * 1048576.0) as u64, "3 days ago"));
        assert_eq!(mem_used("1.5GiB / 7.6GiB"), 1610612736);
    }
}
