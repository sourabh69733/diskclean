use crate::cli::Args;
use crate::fmt::*;
use crate::sys;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// Sizes recorded by one `report` run.
pub struct Snapshot {
    pub time: i64,
    pub values: HashMap<String, u64>,
}

fn file() -> PathBuf {
    sys::home().join(".local/share/diskclean/history.tsv")
}

fn load() -> Vec<Snapshot> {
    let Ok(text) = fs::read_to_string(file()) else { return Vec::new() };
    let mut snaps: Vec<Snapshot> = Vec::new();
    for line in text.lines() {
        let mut f = line.splitn(3, '\t');
        let (Some(t), Some(k), Some(b)) = (f.next(), f.next(), f.next()) else { continue };
        let (Ok(t), Ok(b)) = (t.parse::<i64>(), b.parse::<u64>()) else { continue };
        if snaps.last().map(|s| s.time) != Some(t) {
            snaps.push(Snapshot { time: t, values: HashMap::new() });
        }
        snaps.last_mut().unwrap().values.insert(k.to_string(), b);
    }
    snaps
}

pub fn last() -> Option<Snapshot> {
    load().pop()
}

pub fn save(time: i64, values: &[(String, u64)]) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let body: String = values.iter().map(|(k, b)| format!("{time}\t{}\t{b}\n", k.replace(['\t', '\n'], " "))).collect();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(body.as_bytes());
    }
    // Keep the file small: past 4 MB, keep the latest 60 runs.
    if fs::metadata(&path).is_ok_and(|m| m.len() > 4 << 20) {
        let snaps = load();
        let keep = &snaps[snaps.len().saturating_sub(60)..];
        let text: String = keep
            .iter()
            .flat_map(|s| s.values.iter().map(move |(k, b)| format!("{}\t{k}\t{b}\n", s.time)))
            .collect();
        let _ = fs::write(&path, text);
    }
}

/// Watched folders that grew the most between two runs (over 100 MB).
pub fn growth(old: &HashMap<String, u64>, new: &HashMap<String, u64>) -> Vec<(String, i64)> {
    let mut v: Vec<(String, i64)> = new
        .iter()
        .filter_map(|(k, &b)| {
            let (kind, name) = k.split_once(':')?;
            if kind != "home" && kind != "spot" {
                return None;
            }
            let d = b as i64 - *old.get(k)? as i64;
            (d > 100 << 20).then(|| (name.to_string(), d))
        })
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.dedup_by(|a, b| a.0 == b.0);
    v.truncate(6);
    v
}

pub fn show(raw: &[String]) -> Result<(), String> {
    let a = Args::parse(raw, &["-n"], &[])?;
    let n = a.num("-n", 20)? as usize;
    let snaps = load();
    if snaps.is_empty() {
        println!("No history yet. Run `diskclean` once to record the first snapshot.");
        return Ok(());
    }
    let now = sys::now();
    println!("{}", bold(&format!("  {}{}{}{}", pad("when", 12), rpad("free", 10), rpad("used", 10), rpad("free change", 14))));
    let start = snaps.len().saturating_sub(n);
    for i in start..snaps.len() {
        let s = &snaps[i];
        let free = s.values.get("disk.free").copied().unwrap_or(0);
        let used = s.values.get("disk.used").copied().unwrap_or(0);
        let prev = (i > 0).then(|| snaps[i - 1].values.get("disk.free").copied()).flatten();
        let when = match age(now - s.time).as_str() {
            "now" => "just now".to_string(),
            a => format!("{a} ago"),
        };
        println!(
            "  {}{}{}{}",
            pad(&when, 12),
            rpad(&size(free), 10),
            rpad(&size(used), 10),
            change(prev, free, 14, true)
        );
    }
    if snaps.len() >= 2 {
        let (a, b) = (&snaps[snaps.len() - 2], &snaps[snaps.len() - 1]);
        let grew = growth(&a.values, &b.values);
        if !grew.is_empty() {
            println!("\n{}", bold("Grew most between the last two runs"));
            for (name, d) in grew {
                println!("  {}  {}", red(&rpad(&format!("+{}", size(d as u64)), 10)), name);
            }
        }
    }
    Ok(())
}
