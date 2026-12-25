//! Display logic shared by the terminal UI and the desktop app: sorting,
//! filtering and when a number counts as busy.

// Some sort keys and helpers are only used by the desktop app.
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

use crate::monitor::{App, Proc};
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    /// Process count for apps, pid for processes.
    Count,
    Cpu,
    Mem,
    Energy,
    /// Read plus write.
    Disk,
    Read,
    Write,
    /// Download plus upload.
    Net,
    NetIn,
    NetOut,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Count => "count",
            Sort::Cpu => "CPU",
            Sort::Mem => "memory",
            Sort::Energy => "power",
            Sort::Disk => "disk",
            Sort::Read => "disk read",
            Sort::Write => "disk write",
            Sort::Net => "network",
            Sort::NetIn => "download",
            Sort::NetOut => "upload",
        }
    }
}

/// A table row that can be sorted and filtered.
pub trait Row {
    fn name(&self) -> &str;
    /// Second text the filter also matches (the app of a process).
    fn other(&self) -> &str {
        ""
    }
    fn key(&self, s: Sort) -> f64;
    /// Order between rows with equal keys, so the table does not jump.
    fn tie(&self, o: &Self) -> Ordering;
}

impl Row for App {
    fn name(&self) -> &str {
        &self.name
    }
    fn key(&self, s: Sort) -> f64 {
        match s {
            Sort::Name => 0.0,
            Sort::Count => self.procs as f64,
            Sort::Cpu => self.cpu as f64,
            Sort::Mem => self.mem as f64,
            Sort::Energy => self.power.all() as f64,
            Sort::Disk => (self.read + self.write) as f64,
            Sort::Read => self.read as f64,
            Sort::Write => self.write as f64,
            Sort::Net => (self.net_in + self.net_out) as f64,
            Sort::NetIn => self.net_in as f64,
            Sort::NetOut => self.net_out as f64,
        }
    }
    fn tie(&self, o: &Self) -> Ordering {
        self.name.cmp(&o.name)
    }
}

impl Row for Proc {
    fn name(&self) -> &str {
        &self.name
    }
    fn other(&self) -> &str {
        &self.app
    }
    fn key(&self, s: Sort) -> f64 {
        match s {
            Sort::Name => 0.0,
            Sort::Count => self.pid as f64,
            Sort::Cpu => self.cpu as f64,
            Sort::Mem => self.mem as f64,
            Sort::Energy => self.power.all() as f64,
            Sort::Disk => (self.read + self.write) as f64,
            Sort::Read => self.read as f64,
            Sort::Write => self.write as f64,
            Sort::Net => (self.net_in + self.net_out) as f64,
            Sort::NetIn => self.net_in as f64,
            Sort::NetOut => self.net_out as f64,
        }
    }
    fn tie(&self, o: &Self) -> Ordering {
        self.pid.cmp(&o.pid)
    }
}

/// Biggest first; by name A to Z.
pub fn sort<T: Row>(v: &mut [T], s: Sort) {
    v.sort_by(|a, b| {
        let o = if s == Sort::Name { a.name().to_lowercase().cmp(&b.name().to_lowercase()) } else { b.key(s).total_cmp(&a.key(s)) };
        o.then_with(|| a.tie(b))
    });
}

pub fn matches<T: Row>(filter: &str, r: &T) -> bool {
    filter.is_empty() || {
        let f = filter.to_lowercase();
        r.name().to_lowercase().contains(&f) || r.other().to_lowercase().contains(&f)
    }
}

/// Rows that match `filter`, sorted.
pub fn sorted<T: Row + Clone>(v: &[T], s: Sort, filter: &str) -> Vec<T> {
    let mut out: Vec<T> = v.iter().filter(|r| matches(filter, *r)).cloned().collect();
    sort(&mut out, s);
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Heat {
    Low,
    Mid,
    High,
}

/// How warm an app makes the Mac: from 3 W high, from 1 W mid.
pub fn warm(watts: f32) -> Heat {
    if watts >= 3.0 {
        Heat::High
    } else if watts >= 1.0 {
        Heat::Mid
    } else {
        Heat::Low
    }
}

/// "35 mWh" or "1.20 Wh" from joules.
pub fn energy(joules: f64) -> String {
    let mwh = joules / 3.6;
    if mwh >= 1000.0 {
        format!("{:.2} Wh", mwh / 1000.0)
    } else if mwh >= 10.0 {
        format!("{mwh:.0} mWh")
    } else {
        format!("{mwh:.1} mWh")
    }
}

/// How busy a percentage is: 80+ high, 50+ mid.
pub fn heat(pct: f64) -> Heat {
    if pct >= 80.0 {
        Heat::High
    } else if pct >= 50.0 {
        Heat::Mid
    } else {
        Heat::Low
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, name: &str, app: &str, cpu: f32) -> Proc {
        Proc { pid, name: name.into(), app: app.into(), cpu, ..Proc::default() }
    }

    #[test]
    fn sorts_biggest_first_with_stable_ties() {
        let v = vec![p(3, "b", "", 1.0), p(1, "a", "", 5.0), p(2, "c", "", 1.0)];
        let s = sorted(&v, Sort::Cpu, "");
        assert_eq!(s.iter().map(|x| x.pid).collect::<Vec<_>>(), vec![1, 2, 3]);
        let s = sorted(&v, Sort::Name, "");
        assert_eq!(s.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
    }

    #[test]
    fn filter_matches_name_or_app_ignoring_case() {
        let v = vec![p(1, "Google Chrome Helper", "Google Chrome", 0.0), p(2, "zsh", "Terminal", 0.0)];
        assert_eq!(sorted(&v, Sort::Cpu, "chrome").len(), 1);
        assert_eq!(sorted(&v, Sort::Cpu, "TERMINAL")[0].pid, 2);
        assert_eq!(sorted(&v, Sort::Cpu, "").len(), 2);
    }

    #[test]
    fn energy_in_words() {
        assert_eq!([energy(3600.0), energy(360.0), energy(3.6), energy(7200.0)], ["1.00 Wh", "100 mWh", "1.0 mWh", "2.00 Wh"]);
        assert_eq!([0.9, 1.0, 3.0].map(warm), [Heat::Low, Heat::Mid, Heat::High]);
    }

    #[test]
    fn heat_levels() {
        assert_eq!(heat(49.9), Heat::Low);
        assert_eq!(heat(50.0), Heat::Mid);
        assert_eq!(heat(80.0), Heat::High);
    }
}
