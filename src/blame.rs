//! `diskclean blame`: which apps used the battery, made the heat and filled
//! the memory, from the recorded samples.

use crate::brain::{self, BatteryBlame, MemBlame};
use crate::cli::Args;
use crate::fmt::*;
use crate::past::span;
use crate::{record, sys};

pub fn ncpu() -> f64 {
    std::thread::available_parallelism().map_or(8, |n| n.get()) as f64
}

pub struct Report {
    pub battery: Option<BatteryBlame>,
    pub heat: Vec<(String, f64, f64)>,
    pub memory: Option<MemBlame>,
    pub model: brain::PowerModel,
}

/// Blame for [from, to). The power model is fitted on all history, which
/// is steadier than one day.
pub fn report(samples: &[record::Sample], from: i64, to: i64) -> Report {
    let n = ncpu();
    let model = brain::power_model(samples, n);
    Report {
        battery: brain::battery_blame(samples, from, to, model, n),
        heat: brain::heat_blame(samples, from, to, model),
        memory: brain::memory_blame(samples, from, to),
        model,
    }
}

fn print(r: &Report, label: &str) {
    match &r.battery {
        None => println!("{}  less than 15 minutes on battery {label}; try a longer range (--days 7).", bold("Battery")),
        Some(b) => {
            let total = b.used_awake + b.used_asleep;
            println!(
                "{}  {label}: {}% used ({:.1} full charges), {} awake on battery at {:.1} W",
                bold("Battery"),
                total,
                total as f64 / 100.0,
                span(b.awake_secs),
                b.avg_w
            );
            println!(
                "{}",
                dim(&format!(
                    "  Estimate: this Mac draws {:.1} W idle plus {:.1} W per busy core{}. App share = its CPU share of the rest.",
                    b.model.base,
                    b.model.per_core,
                    if b.model.fitted { " (fitted to your own history)" } else { " (default: not enough history to fit)" }
                ))
            );
            for e in b.apps.iter().filter(|e| e.battery_pct >= 0.5).take(10) {
                let share = if e.app == brain::ASLEEP { "asleep".to_string() } else { format!("{:.0}%", e.share * 100.0) };
                println!("  {}{}{}", pad(&e.app, 34), pad(&format!("{:.0}% of battery", e.battery_pct), 18), dim(&share));
            }
        }
    }
    println!();
    println!("{}  {label}, extra watts from each app's CPU (plugged in or not)", bold("Heat"));
    for (a, avg, peak) in r.heat.iter().filter(|h| h.1 >= 0.1).take(8) {
        println!("  {}{}{}", pad(a, 34), pad(&format!("{avg:.1} W avg"), 18), dim(&format!("up to {peak:.1} W")));
    }
    println!();
    match &r.memory {
        None => println!("{}  no samples {label}.", bold("Memory")),
        Some(m) => {
            println!(
                "{}  {label}: {} of RAM, high pressure for {}, swap up to {}",
                bold("Memory"),
                gb(m.mem_total),
                span(m.tight_secs),
                gb(m.swap_max)
            );
            if m.old_measure {
                println!("{}", dim("  Recorded before 0.8, with resident size: too low for VMs like Docker. New samples use the real footprint."));
            }
            println!("  {}{}{}{}", pad("", 34), pad("typical", 11), pad("peak", 11), if m.tight_secs > 0 { "when memory was tight" } else { "" });
            for a in m.apps.iter().filter(|a| a.peak >= 200 << 20).take(10) {
                let tight = if m.tight_secs > 0 && a.when_tight > 0 { format!("{} ({:.0}% of used)", gb(a.when_tight), a.tight_share * 100.0) } else { String::new() };
                println!("  {}{}{}{}", pad(&a.app, 34), pad(&gb(a.typical), 11), pad(&gb(a.peak), 11), tight);
            }
        }
    }
    let mut tips = Vec::new();
    if let Some(b) = &r.battery {
        for e in b.apps.iter().take(3).filter(|e| e.battery_pct >= 5.0) {
            tips.extend(brain::tip(&e.app, false).map(|t| (e.app.clone(), t)));
        }
    }
    if let Some(m) = &r.memory {
        for a in m.apps.iter().take(3) {
            tips.extend(brain::tip(&a.app, true).map(|t| (a.app.clone(), t)));
        }
    }
    if !tips.is_empty() {
        println!("\n{}", bold("What would help"));
        for (a, t) in tips {
            println!("  • {}: {t}", bold(&a));
        }
    }
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let args = Args::parse(raw, &["--hours", "--days"], &[])?;
    let hours = match args.get("--hours") {
        Some(_) => args.num("--hours", 24)? as i64,
        None => args.num("--days", 3)? as i64 * 24,
    }
    .max(1);
    let all = record::load_samples();
    if all.is_empty() {
        println!("No history yet. Turn on background recording:\n  diskclean record --install");
        return Ok(());
    }
    let now = sys::now();
    let label = if hours % 24 == 0 { format!("last {} days", hours / 24) } else { format!("last {hours} hours") };
    print(&report(&all, now - hours * 3600, now + 1), &label);
    Ok(())
}
