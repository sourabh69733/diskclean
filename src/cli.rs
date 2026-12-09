use std::collections::{HashMap, HashSet};

/// Minimal argument parser: positionals, boolean flags and `--flag value` / `--flag=value`.
pub struct Args {
    pub pos: Vec<String>,
    flags: HashSet<String>,
    vals: HashMap<String, String>,
}

impl Args {
    pub fn parse(raw: &[String], val_flags: &[&str], bool_flags: &[&str]) -> Result<Args, String> {
        let mut a = Args { pos: Vec::new(), flags: HashSet::new(), vals: HashMap::new() };
        let mut it = raw.iter();
        while let Some(arg) = it.next() {
            if !arg.starts_with('-') || arg == "-" {
                a.pos.push(arg.clone());
                continue;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (arg.as_str(), None),
            };
            if val_flags.contains(&name) {
                let v = match inline {
                    Some(v) => v,
                    None => it.next().cloned().ok_or(format!("{name} needs a value"))?,
                };
                a.vals.insert(name.to_string(), v);
            } else if bool_flags.contains(&name) && inline.is_none() {
                a.flags.insert(name.to_string());
            } else {
                return Err(format!("unknown option '{arg}'"));
            }
        }
        Ok(a)
    }

    pub fn has(&self, f: &str) -> bool {
        self.flags.contains(f)
    }

    pub fn get(&self, f: &str) -> Option<&str> {
        self.vals.get(f).map(|s| s.as_str())
    }

    pub fn num(&self, f: &str, default: u64) -> Result<u64, String> {
        match self.get(f) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| format!("{f}: '{v}' is not a whole number")),
        }
    }

    pub fn size(&self, f: &str, default: u64) -> Result<u64, String> {
        match self.get(f) {
            None => Ok(default),
            Some(v) => crate::fmt::parse_size(v).ok_or(format!("{f}: '{v}' is not a size like 500M or 2G")),
        }
    }
}
