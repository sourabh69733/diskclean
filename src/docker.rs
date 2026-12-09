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
    parse_df(&sys::run("docker", &["system", "df", "--format", "{{json .}}"], Duration::from_secs(30))?)
}

fn parse_df(out: &str) -> Option<Vec<Row>> {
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

/// Value of a string field in one line of Docker's `{{json .}}` output.
pub fn field(line: &str, key: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_1000_based_units() {
        assert_eq!(parse("5.703GB"), 5_703_000_000);
        assert_eq!(parse("271.6MB (72%)"), 271_600_000);
        assert_eq!(parse("299kB"), 299_000);
        assert_eq!(parse("59B"), 59);
        assert_eq!(parse("0B (0%)"), 0);
        assert_eq!(parse(""), 0);
    }

    #[test]
    fn system_df_rows() {
        let v = parse_df(include_str!("testdata/docker_df.txt")).unwrap();
        assert_eq!(v.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(), vec!["Images", "Containers", "Local Volumes", "Build Cache"]);
        assert_eq!((v[0].size, v[0].reclaimable, v[0].count.as_str(), v[0].active.as_str()), (5_703_000_000, 1_682_000_000, "23", "2"));
        assert_eq!((v[3].size, v[3].reclaimable), (7_860_000_000, 3_036_000_000));
        assert!(parse_df("Cannot connect to the Docker daemon").is_none());
    }

    #[test]
    fn json_field() {
        assert_eq!(field(r#"{"Name":"db","CPUPerc":"1.5%"}"#, "CPUPerc").as_deref(), Some("1.5%"));
        assert_eq!(field(r#"{"Name":"db"}"#, "Size"), None);
    }
}
