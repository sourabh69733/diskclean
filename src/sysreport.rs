//! `diskclean sys`: one plain-text snapshot of CPU, memory, battery, network,
//! disk and Docker, with the top apps for each.

use crate::fmt::*;
use crate::monitor::{self, App, Level, Monitor};
use std::time::Duration;

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

fn top(apps: &[App], n: usize, key: impl Fn(&App) -> f64, show: impl Fn(&App) -> String) {
    let mut v: Vec<&App> = apps.iter().filter(|a| key(a) > 0.0).collect();
    v.sort_by(|a, b| key(b).total_cmp(&key(a)));
    for a in v.into_iter().take(n) {
        println!("    {}  {}", rpad(&show(a), 10), pad(&a.name, 50));
    }
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let args = crate::cli::Args::parse(raw, &["-n"], &[])?;
    let n = args.num("-n", 5)? as usize;
    crate::sys::status("Sampling for a few seconds…");
    let mut m = Monitor::new(false)?;
    std::thread::sleep(Duration::from_millis(1000));
    m.collect_once();
    crate::sys::clear_status();

    let s = &m.snap;
    let slow = m.slow.lock().unwrap();
    // One sample has no history, so seed the CPU check with this reading.
    let mut hist = monitor::History::default();
    hist.cpu.push_back(s.cpu.round() as u64);

    println!("{}", bold(&format!("System now   {}, {} cores", s.cpu_brand, s.cores.len())));
    let ins = monitor::insights(s, &slow, &hist);
    if ins.is_empty() {
        println!("  {}", green("All normal."));
    }
    for (l, t) in &ins {
        let mark = match l {
            Level::Bad => red("●"),
            Level::Warn => yellow("●"),
            Level::Info => dim("○"),
        };
        println!("  {mark} {t}");
    }

    println!("\n{}  {:.0}% used, load {:.1} {:.1} {:.1}", bold("CPU"), s.cpu, s.load[0], s.load[1], s.load[2]);
    top(&s.apps, n, |a| a.cpu as f64, |a| format!("{:.0}%", a.cpu));

    let pressure = match slow.pressure {
        4 => red("critical"),
        2 => yellow("high"),
        1 => green("normal"),
        _ => "?".into(),
    };
    println!("\n{}  {} of {}, pressure {pressure}, swap {}", bold("Memory"), gb(s.mem_used), gb(s.mem_total), gb(s.swap_used));
    if let Some(v) = &slow.vm {
        println!("    {}", dim(&format!("apps {}, wired {}, compressed {}, cached {}", gb(v.app), gb(v.wired), gb(v.compressed), gb(v.cached))));
    }
    top(&s.apps, n, |a| a.mem as f64, |a| gb(a.mem));

    if let Some(b) = &slow.battery {
        let state = if b.charging {
            "charging"
        } else if b.on_ac && b.watts < -0.5 {
            "plugged in but draining"
        } else if b.on_ac {
            "plugged in"
        } else {
            "on battery"
        };
        let left = b.to_empty.map(|m| format!(", {}h {:02}m left", m / 60, m % 60)).unwrap_or_default();
        println!(
            "\n{}  {}%, {state} ({:+.1} W){left}, health {}, {} cycles{}",
            bold("Battery"),
            b.percent,
            b.watts,
            b.health.map(|h| format!("{h}%")).unwrap_or("?".into()),
            b.cycles,
            b.adapter_w.map(|w| format!(", {w} W charger")).unwrap_or_default()
        );
        println!("    {}", dim("energy impact by app:"));
        top(&s.apps, n, |a| a.energy as f64, |a| format!("{:.1}", a.energy));
    }

    println!("\n{}  in {}/s, out {}/s", bold("Network"), size(s.net_in), size(s.net_out));
    if let Some(d) = &slow.disk {
        println!(
            "\n{}  {} free of {} ({:.0}% full), read {}/s, write {}/s",
            bold("Disk"),
            gb(d.avail),
            gb(d.total),
            d.used as f64 * 100.0 / d.total.max(1) as f64,
            size(s.read),
            size(s.write)
        );
        top(&s.apps, n.min(3), |a| (a.read + a.write) as f64, |a| format!("{}/s", size(a.read + a.write)));
    }
    if let Some(d) = slow.docker.as_ref().filter(|d| d.running) {
        println!(
            "\n{}  VM limit {} CPUs, {}; {} running container(s)",
            bold("Docker"),
            d.vm_cpus.map_or("?".into(), |c| c.to_string()),
            d.vm_mem.map_or("?".into(), gb),
            d.containers.len()
        );
        for c in d.containers.iter().take(n) {
            println!("    {}  {}  {}", rpad(&format!("{:.0}%", c.cpu), 10), pad(&c.name, 30), dim(&c.mem));
        }
    }
    println!("\n{}", dim("Live view: diskclean live"));
    Ok(())
}
