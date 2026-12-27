use std::sync::atomic::{AtomicBool, Ordering};

static COLOR: AtomicBool = AtomicBool::new(false);

pub fn init_color(want: bool) {
    use std::io::IsTerminal;
    let on = want && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    COLOR.store(on, Ordering::Relaxed);
}

fn paint(code: &str, s: &str) -> String {
    if COLOR.load(Ordering::Relaxed) {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn bold(s: &str) -> String {
    paint("1", s)
}
pub fn dim(s: &str) -> String {
    paint("2", s)
}
pub fn red(s: &str) -> String {
    paint("31", s)
}
pub fn green(s: &str) -> String {
    paint("32", s)
}
pub fn yellow(s: &str) -> String {
    paint("33", s)
}

/// Human size in 1024 units, the same numbers `du -h` and `df -h` show.
pub fn size(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    match (i, v) {
        (0, _) => format!("{b} B"),
        (_, v) if v >= 100.0 => format!("{v:.0} {}", UNITS[i]),
        (_, v) if v >= 10.0 => format!("{v:.1} {}", UNITS[i]),
        _ => format!("{v:.2} {}", UNITS[i]),
    }
}

/// Parses sizes like `500M`, `2G`, `1.5GB` or `100` (bytes).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let idx = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let n: f64 = s[..idx].parse().ok()?;
    let unit = s[idx..].trim().to_ascii_uppercase();
    let mult: u64 = match unit.trim_end_matches('B') {
        "" => 1,
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        _ => return None,
    };
    Some((n * mult as f64) as u64)
}

/// Short age like `now`, `12m`, `5h`, `3d`.
pub fn age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "now".to_string(),
        s if s < 3_600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3_600),
        s => format!("{}d", s / 86_400),
    }
}

/// "just now" or "5m ago".
pub fn ago(secs: i64) -> String {
    match age(secs) {
        a if a == "now" => "just now".to_string(),
        a => format!("{a} ago"),
    }
}

/// At most `n` letters.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

fn width(s: &str) -> usize {
    s.chars().count()
}

/// Left-aligns `s` in `w` columns, shortening the middle with `…` when too long.
pub fn pad(s: &str, w: usize) -> String {
    let n = width(s);
    if n <= w {
        return format!("{s}{}", " ".repeat(w - n));
    }
    if w < 5 {
        return s.chars().take(w).collect();
    }
    let keep = w - 1;
    let head = keep / 3;
    let tail = keep - head;
    let chars: Vec<char> = s.chars().collect();
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[n - tail..]);
    out
}

/// Right-aligns `s` in `w` columns.
pub fn rpad(s: &str, w: usize) -> String {
    let n = width(s);
    if n >= w {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(w - n))
    }
}

/// Size change from `old` to `new`, right-aligned in `w` columns. Blank when
/// there is no earlier value; growth is red unless `up_is_good`.
pub fn change(old: Option<u64>, new: u64, w: usize, up_is_good: bool) -> String {
    let Some(old) = old else { return " ".repeat(w) };
    let d = new as i64 - old as i64;
    if d.unsigned_abs() < 10 << 20 {
        return dim(&rpad("·", w));
    }
    let s = rpad(&format!("{}{}", if d > 0 { "+" } else { "-" }, size(d.unsigned_abs())), w);
    if (d > 0) == up_is_good {
        green(&s)
    } else {
        red(&s)
    }
}

/// Binary gigabytes with one decimal: "74.5 GB".
pub fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

/// Bytes per second, or "·" for nothing.
pub fn rate(b: u64) -> String {
    if b == 0 {
        "·".into()
    } else {
        format!("{}/s", size(b))
    }
}

/// Running time: "3d 4h", "2h 05m", "7m", "40s".
pub fn dur(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(gb(80 << 30), "80.0 GB");
        assert_eq!(rate(0), "·");
        assert_eq!(dur(40), "40s");
        assert_eq!(dur(3600 + 5 * 60), "1h 05m");
        assert_eq!(dur(3 * 86400 + 4 * 3600), "3d 4h");
    }
}
