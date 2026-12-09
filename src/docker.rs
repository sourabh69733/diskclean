use crate::sys;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub kind: String,
    pub count: String,
    pub active: String,
    pub size: u64,
    pub reclaimable: u64,
}

/// `docker system df`, or `None` when Docker is not installed or not running.
pub fn usage() -> Option<Vec<Row>> {
    let out = sys::run("docker", &["system", "df", "--format", "{{json .}}"], Duration::from_secs(30))?;
    let rows: Vec<Row> = out
        .lines()
        .filter_map(|l| {
            Some(Row {
                kind: field(l, "Type")?,
                count: field(l, "TotalCount").unwrap_or_default(),
                active: field(l, "Active").unwrap_or_default(),
                size: parse(&field(l, "Size")?),
                reclaimable: parse(&field(l, "Reclaimable").unwrap_or_default()),
            })
        })
        .collect();
    (!rows.is_empty()).then_some(rows)
}

/// Number of untagged (`<none>`) images.
pub fn dangling() -> usize {
    sys::run("docker", &["images", "-qf", "dangling=true"], Duration::from_secs(30))
        .map_or(0, |s| s.lines().filter(|l| !l.trim().is_empty()).count())
}

fn field(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = line.find(&pat)? + pat.len();
    let len = line[start..].find('"')?;
    Some(line[start..start + len].to_string())
}

/// Docker sizes such as `7.46GB (80%)` use 1000-based units.
pub fn parse(s: &str) -> u64 {
    let s = s.split_whitespace().next().unwrap_or("");
    let idx = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let n: f64 = s[..idx].parse().unwrap_or(0.0);
    let mult = match &s[idx..] {
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => 1.0,
    };
    (n * mult) as u64
}
