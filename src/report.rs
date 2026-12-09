use crate::cli::Args;
use crate::fmt::*;
use crate::scan::{self, Stat};
use crate::{clean, docker, history, paths, sys};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const LOW_SPACE: u64 = 30 << 30;

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.sort();
    v
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Items untouched for `days` and at least `min` bytes, biggest first,
/// skipping anything inside an item already picked.
fn pick_stale(items: &[PathBuf], stats: &[Stat], days: u64, min: u64, now: i64) -> Vec<(PathBuf, Stat)> {
    let cutoff = now - days as i64 * 86_400;
    let mut v: Vec<(PathBuf, Stat)> = items
        .iter()
        .cloned()
        .zip(stats.iter().copied())
        .filter(|(_, s)| s.newest < cutoff && s.bytes >= min)
        .collect();
    v.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes));
    let mut out: Vec<(PathBuf, Stat)> = Vec::new();
    for (p, s) in v {
        if !out.iter().any(|(q, _)| p.starts_with(q) || q.starts_with(&p)) {
            out.push((p, s));
        }
    }
    out
}

fn heading(title: &str, cols: &str) {
    println!("\n{}{}", bold(title), dim(cols));
}

/// Title plus a column header lined up with rows of `name`, size, change, last write.
fn table_heading(title: &str, name_w: usize) {
    println!("\n{}", bold(title));
    println!("  {}", dim(&format!("{}{}{}{}", pad("", name_w), rpad("size", 9), rpad("change", 11), rpad("last write", 12))));
}

pub fn run(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["-n", "--days", "--min"], &["--no-save"])?;
    let n = a.num("-n", 12)? as usize;
    let days = a.num("--days", 14)?;
    let min = a.size("--min", 500 << 20)?;
    let now = sys::now();
    let prev = history::last();
    let old = |k: &str| prev.as_ref().and_then(|p| p.values.get(k).copied());
    let mut snap: HashMap<String, u64> = HashMap::new();

    let since = prev.as_ref().map(|p| format!("   changes are since the last run, {} ago", age(now - p.time)));
    println!("{}{}", bold("Disk space report"), dim(&since.unwrap_or_default()));

    if let Some(d) = sys::disk() {
        let full = d.used as f64 / (d.used + d.avail).max(1) as f64;
        let cells = ((full * 30.0).round() as usize).min(30);
        let bar = format!("{}{}", "█".repeat(cells), "░".repeat(30 - cells));
        let bar = if d.avail < LOW_SPACE { red(&bar) } else if full > 0.85 { yellow(&bar) } else { green(&bar) };
        let delta = change(old("disk.free"), d.avail, 0, true);
        let delta = if delta.trim().is_empty() || delta.contains('·') {
            String::new()
        } else {
            format!("  ({} free)", delta.trim())
        };
        println!("\n  {bar}  {:.0}% full   {} free of {}{delta}", full * 100.0, bold(&size(d.avail)), size(d.total));
        if d.avail < LOW_SPACE {
            println!("  {}", red("Low on space: under 30 GB free. Run `diskclean clean`."));
        }
        snap.insert("disk.free".into(), d.avail);
        snap.insert("disk.used".into(), d.used);
    }

    let home = sys::home();
    let kids = children(&home);
    let spots = paths::spots();
    let stale_items: Vec<PathBuf> = paths::stale_roots().iter().flat_map(|r| children(r)).collect();
    let mut roots = kids.clone();
    roots.extend(spots.iter().map(|s| s.path.clone()));
    roots.extend(stale_items.iter().cloned());
    sys::status("Scanning your home folder…");
    let started = Instant::now();
    let stats = scan::measure(&roots);
    let (kid_stats, rest) = stats.split_at(kids.len());
    let (spot_stats, stale_stats) = rest.split_at(spots.len());
    let files: u64 = kid_stats.iter().map(|s| s.files).sum();

    for (p, s) in kids.iter().zip(kid_stats) {
        snap.insert(format!("home:{}", sys::short(p)), s.bytes);
    }
    for (sp, s) in spots.iter().zip(spot_stats) {
        snap.insert(format!("spot:{}", sys::short(&sp.path)), s.bytes);
    }

    // What grew since last time: the question to answer when space vanishes.
    if let Some(p) = &prev {
        let grew = history::growth(&p.values, &snap);
        if !grew.is_empty() {
            sys::clear_status();
            heading("Grew most since the last run", "");
            for (name, d) in grew {
                println!("  {}  {name}", red(&rpad(&format!("+{}", size(d as u64)), 10)));
            }
        }
    }

    sys::clear_status();
    table_heading("Biggest in your home folder", 30);
    let mut order: Vec<usize> = (0..kids.len()).collect();
    order.sort_by(|&x, &y| kid_stats[y].bytes.cmp(&kid_stats[x].bytes));
    for &i in order.iter().take(n) {
        let s = &kid_stats[i];
        let key = format!("home:{}", sys::short(&kids[i]));
        println!(
            "  {}{}{}{}",
            pad(&sys::short(&kids[i]), 30),
            rpad(&size(s.bytes), 9),
            change(old(&key), s.bytes, 11, false),
            dim(&rpad(&age(now - s.newest), 12))
        );
    }
    if kids.len() > n {
        let rest: u64 = order.iter().skip(n).map(|&i| kid_stats[i].bytes).sum();
        println!("  {}", dim(&format!("+ {} more items, {}", kids.len() - n, size(rest))));
    }

    table_heading("Watched places", 35);
    for (sp, s) in spots.iter().zip(spot_stats) {
        let key = format!("spot:{}", sys::short(&sp.path));
        let hint = if sp.hint.is_empty() { String::new() } else { format!("  {}", dim(&sp.hint)) };
        println!(
            "  {}{}{}{}{hint}",
            pad(&sp.label, 35),
            rpad(&size(s.bytes), 9),
            change(old(&key), s.bytes, 11, false),
            dim(&rpad(&age(now - s.newest), 12)),
        );
    }

    sys::status("Checking Docker…");
    let dk = docker::usage();
    sys::clear_status();
    heading("Docker", "");
    match &dk {
        None => println!("  {}", dim("Docker is not running.")),
        Some(rows) => {
            for r in rows {
                snap.insert(format!("docker:{}", r.kind), r.size);
                let free = if r.reclaimable > 0 { yellow(&format!("{} can be freed", size(r.reclaimable))) } else { dim("nothing to free") };
                println!("  {}{}   {}   {}", pad(&r.kind, 14), rpad(&size(r.size), 9), dim(&pad(&format!("{} total, {} in use", r.count, r.active), 22)), free);
            }
        }
    }

    let stale = pick_stale(&stale_items, stale_stats, days, min, now);
    if !stale.is_empty() {
        let total: u64 = stale.iter().map(|(_, s)| s.bytes).sum();
        heading(
            &format!("Old work, untouched for {days}+ days"),
            &format!("   {} in {} items, run `diskclean stale` for the full list", size(total), stale.len()),
        );
        for (p, s) in stale.iter().take(5) {
            println!("  {}{}  {}", pad(&sys::short(p), 70), rpad(&size(s.bytes), 9), dim(&format!("{} ago", age(now - s.newest))));
        }
    }

    sys::status("Measuring what can be cleaned…");
    let items = clean::plan(24, None, dk.as_deref());
    sys::clear_status();
    let safe = clean::safe_total(&items);
    heading("Safe to clean now", "");
    if safe > 0 {
        let ids: Vec<&str> = items
            .iter()
            .filter(|i| i.tier == clean::Tier::Safe && !matches!(i.action, clean::Action::Blocked))
            .map(|i| i.id.as_str())
            .collect();
        println!("  {} {}", bold(&size(safe)), dim(&format!("({})  run `diskclean clean`", ids.join(", "))));
        for i in items.iter().filter(|i| matches!(i.action, clean::Action::Blocked)) {
            println!("  {}", dim(&format!("{} not counted: {}", i.what, i.note)));
        }
    } else {
        println!("  {}", green("Nothing right now."));
    }

    println!("\n{}", dim(&format!("Scanned {files} files in {:.1}s.", started.elapsed().as_secs_f64())));
    if !a.has("--no-save") {
        let mut values: Vec<(String, u64)> = snap.into_iter().collect();
        values.sort();
        history::save(now, &values);
    }
    Ok(())
}

pub fn top(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["-n", "--depth"], &[])?;
    let n = a.num("-n", 20)? as usize;
    let depth = a.num("--depth", 1)?.clamp(1, 3) as usize;
    let root = match a.pos.first() {
        Some(p) => sys::expand(p),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    if fs::symlink_metadata(&root).is_err() {
        return Err(format!("{} does not exist", root.display()));
    }
    sys::status(&format!("Scanning {}…", sys::short(&root)));
    let started = Instant::now();
    let nodes = scan::tree(&root, depth);
    sys::clear_status();
    let now = sys::now();
    let total = nodes[0].stat.bytes.max(1);
    println!("{}  {}", bold(&sys::short(&root)), bold(&size(nodes[0].stat.bytes)));

    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for i in 1..nodes.len() {
        kids[nodes[i].parent].push(i);
    }
    for k in &mut kids {
        k.sort_by(|&x, &y| nodes[y].stat.bytes.cmp(&nodes[x].stat.bytes));
    }

    fn show(nodes: &[scan::Node], kids: &[Vec<usize>], at: usize, limit: usize, total: u64, now: i64) {
        let indent = "  ".repeat(nodes[at].depth + 1);
        let list = &kids[at];
        for &i in list.iter().take(limit) {
            let node = &nodes[i];
            let mut name = name_of(&node.path);
            if node.is_dir {
                name.push('/');
            }
            let pct = node.stat.bytes as f64 * 100.0 / total as f64;
            let width = 48usize.saturating_sub(indent.len());
            println!(
                "{indent}{}{}{}{}",
                pad(&name, width),
                rpad(&size(node.stat.bytes), 9),
                dim(&rpad(&format!("{pct:.1}%"), 7)),
                dim(&rpad(&age(now - node.stat.newest), 7))
            );
            // Break down folders that hold at least 2% of the total.
            if !kids[i].is_empty() && pct >= 2.0 {
                show(nodes, kids, i, 5, total, now);
            }
        }
        if list.len() > limit {
            let rest: u64 = list.iter().skip(limit).map(|&i| nodes[i].stat.bytes).sum();
            println!("{indent}{}", dim(&format!("+ {} more, {}", list.len() - limit, size(rest))));
        }
    }
    show(&nodes, &kids, 0, n, total, now);
    println!("{}", dim(&format!("{} files, scanned in {:.1}s", nodes[0].stat.files, started.elapsed().as_secs_f64())));
    Ok(())
}

pub fn stale(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["--days", "--min"], &["--delete", "--yes", "-y"])?;
    let days = a.num("--days", 14)?;
    let min = a.size("--min", 500 << 20)?;
    let roots: Vec<PathBuf> =
        if a.pos.is_empty() { paths::stale_roots() } else { a.pos.iter().map(|p| sys::expand(p)).collect() };
    let items: Vec<PathBuf> = roots.iter().flat_map(|r| children(r)).collect();
    sys::status("Scanning…");
    let stats = scan::measure(&items);
    sys::clear_status();
    let now = sys::now();
    let picked = pick_stale(&items, &stats, days, min, now);
    let roots_shown: Vec<String> = roots.iter().map(|r| sys::short(r)).collect();
    println!("{}", bold(&format!("Untouched for {days}+ days and at least {}", size(min))));
    println!("{}", dim(&format!("in {}", roots_shown.join(", "))));
    // Many small old items (for example 150 task folders of 200 MB) add up too.
    let small: Vec<(PathBuf, Stat)> =
        pick_stale(&items, &stats, days, 0, now).into_iter().filter(|(_, s)| s.bytes < min).collect();
    let small_total: u64 = small.iter().map(|(_, s)| s.bytes).sum();
    let small_note = (small_total >= 1 << 30).then(|| {
        dim(&format!(
            "  Also {} smaller old items adding up to {}. Use --min 0 to list them too.",
            small.len(),
            size(small_total)
        ))
    });
    if picked.is_empty() {
        println!("\n  {}", green("Nothing found."));
        if let Some(note) = small_note {
            println!("{note}");
        }
        return Ok(());
    }
    println!();
    for (p, s) in &picked {
        println!("  {}{}  {}", pad(&sys::short(p), 80), rpad(&size(s.bytes), 9), dim(&format!("{} ago", age(now - s.newest))));
    }
    let total: u64 = picked.iter().map(|(_, s)| s.bytes).sum();
    println!("\n  Total: {} in {} items", bold(&size(total)), picked.len());
    if let Some(note) = small_note {
        println!("{note}");
    }

    if !a.has("--delete") {
        println!("{}", dim("  Add --delete to remove them (you will be asked first)."));
        return Ok(());
    }
    let yes = a.has("--yes") || a.has("-y");
    if !yes {
        if !sys::interactive() {
            return Err("not running in a terminal; add --yes to delete without asking".into());
        }
        if !sys::confirm(&format!("\nPermanently delete these {} items ({})? This cannot be undone.", picked.len(), size(total))) {
            println!("Nothing deleted.");
            return Ok(());
        }
    }
    let before = sys::disk().map(|d| d.avail);
    let mut failed = 0;
    for (p, _) in &picked {
        sys::status(&format!("Deleting {}…", sys::short(p)));
        if let Err(e) = clean::remove(p) {
            failed += 1;
            sys::clear_status();
            println!("  {} {}: {e}", red("✗"), sys::short(p));
        }
    }
    sys::clear_status();
    let freed = match (before, sys::disk()) {
        (Some(b), Some(d)) => format!(" Freed {}, now {} free.", size(d.avail.saturating_sub(b)), size(d.avail)),
        _ => String::new(),
    };
    println!("{} Deleted {} items.{freed}", green("Done."), picked.len() - failed);
    Ok(())
}
