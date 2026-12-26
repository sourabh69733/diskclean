//! The chip's own counters: how busy each core is, how much memory moves,
//! what the GPU, the SSD and the screen do, and who interrupts. They come from
//! IOReport, a private macOS library that needs no password. An update may
//! rename or remove any of them, so everything here is optional.

use crate::sys;
use eframe::egui;
use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(1);
const FORGET: Duration = Duration::from_secs(3);

/// Groups to read, by IOReport name.
const CORES: (&str, &str) = ("CPU Stats", "CPU Core Performance States");
const GPU: (&str, &str) = ("GPU Stats", "GPU Performance States");
const MEMORY: (&str, &str) = ("PMP", "DCS BW");
const SCREEN: (&str, &str) = ("DCP", "display stats");
const SSD: (&str, &str) = ("ANS2", "BW Monitor");
const KNOCKS: (&str, &str) = ("Interrupt Statistics (by index)", "");
const ENERGY: (&str, &str) = ("Energy Model", "");

type Cf = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(x: Cf);
    fn CFStringCreateWithCString(alloc: Cf, s: *const c_char, encoding: u32) -> Cf;
    fn CFStringGetCString(s: Cf, out: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFDictionaryGetValue(d: Cf, key: Cf) -> Cf;
    fn CFArrayGetCount(a: Cf) -> isize;
    fn CFArrayGetValueAtIndex(a: Cf, i: isize) -> Cf;
}

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(lib: *mut c_void, name: *const c_char) -> *mut c_void;
}

const UTF8: u32 = 0x0800_0100;

/// A Core Foundation object we have to release.
struct Owned(Cf);

impl Owned {
    fn new(x: Cf) -> Option<Owned> {
        (!x.is_null()).then_some(Owned(x))
    }

    fn string(s: &str) -> Option<Owned> {
        let c = CString::new(s).ok()?;
        // SAFETY: `c` is a valid C string for the length of the call.
        Owned::new(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: we own one reference to a non-null object.
        unsafe { CFRelease(self.0) };
    }
}

/// Text of a string that something else owns.
fn text(s: Cf) -> String {
    let mut buf = [0u8; 160];
    // SAFETY: a CFString or null, and the size of the buffer.
    if s.is_null() || unsafe { CFStringGetCString(s, buf.as_mut_ptr().cast(), buf.len() as isize, UTF8) } == 0 {
        return String::new();
    }
    let n = buf.iter().position(|b| *b == 0).unwrap_or(0);
    String::from_utf8_lossy(&buf[..n]).trim().to_string()
}

/// The functions of libIOReport we use.
struct Lib {
    channels: unsafe extern "C" fn(Cf, Cf, u64, u64, u64) -> Cf,
    merge: unsafe extern "C" fn(Cf, Cf, Cf),
    subscribe: unsafe extern "C" fn(Cf, Cf, *mut Cf, u64, Cf) -> Cf,
    sample: unsafe extern "C" fn(Cf, Cf, Cf) -> Cf,
    delta: unsafe extern "C" fn(Cf, Cf, Cf) -> Cf,
    group: unsafe extern "C" fn(Cf) -> Cf,
    subgroup: unsafe extern "C" fn(Cf) -> Cf,
    name: unsafe extern "C" fn(Cf) -> Cf,
    format: unsafe extern "C" fn(Cf) -> c_int,
    count: unsafe extern "C" fn(Cf, c_int) -> i64,
    states: unsafe extern "C" fn(Cf) -> c_int,
    state_name: unsafe extern "C" fn(Cf, c_int) -> Cf,
    state_time: unsafe extern "C" fn(Cf, c_int) -> i64,
}

impl Lib {
    fn open() -> Option<Lib> {
        // SAFETY: loads a system library; each symbol is checked for null and
        // cast to the signature it has in macOS.
        unsafe {
            let lib = dlopen(c"/usr/lib/libIOReport.dylib".as_ptr(), 1);
            if lib.is_null() {
                return None;
            }
            macro_rules! f {
                ($n:literal) => {{
                    let p = dlsym(lib, $n.as_ptr());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute(p)
                }};
            }
            Some(Lib {
                channels: f!(c"IOReportCopyChannelsInGroup"),
                merge: f!(c"IOReportMergeChannels"),
                subscribe: f!(c"IOReportCreateSubscription"),
                sample: f!(c"IOReportCreateSamples"),
                delta: f!(c"IOReportCreateSamplesDelta"),
                group: f!(c"IOReportChannelGetGroup"),
                subgroup: f!(c"IOReportChannelGetSubGroup"),
                name: f!(c"IOReportChannelGetChannelName"),
                format: f!(c"IOReportChannelGetFormat"),
                count: f!(c"IOReportSimpleGetIntegerValue"),
                states: f!(c"IOReportStateGetCount"),
                state_name: f!(c"IOReportStateGetNameForIndex"),
                state_time: f!(c"IOReportStateGetResidency"),
            })
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Count(i64),
    /// Time spent in each named state.
    States(Vec<(String, i64)>),
}

/// How much one counter grew between two readings.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    group: String,
    sub: String,
    name: String,
    value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Core {
    /// A performance core.
    pub fast: bool,
    /// 0 to 1.
    pub busy: f32,
    /// Average speed while it worked.
    pub ghz: Option<f32>,
}

/// Memory traffic of one part, in GB/s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Traffic {
    pub total: f32,
    pub read: f32,
    pub write: f32,
    /// The counter was often at its end: the real number may be higher.
    pub more: bool,
}

/// Who asks the chip for attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Trackpad,
    Ssd,
    Screen,
    Gpu,
    Others,
}

pub const EVERYONE: [Who; 5] = [Who::Trackpad, Who::Ssd, Who::Screen, Who::Gpu, Who::Others];

/// What the chip did in about the last second. None: this Mac or this macOS
/// does not say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Machine {
    pub cores: Vec<Core>,
    pub gpu: Option<f32>,
    pub memory: Option<Traffic>,
    pub fast: Option<Traffic>,
    pub calm: Option<Traffic>,
    pub painter: Option<Traffic>,
    /// Pictures a second.
    pub frames: Option<f32>,
    /// Bytes a second read from and written to the SSD.
    pub ssd: Option<(f64, f64)>,
    /// Interrupts a second, in the order of `EVERYONE`.
    pub knocks: Option<[f32; 5]>,
}

/// Core speeds in GHz for each step, slowest first.
#[derive(Default)]
struct Speeds {
    calm: Vec<f32>,
    fast: Vec<f32>,
}

fn idle(state: &str) -> bool {
    matches!(state, "IDLE" | "DOWN" | "OFF")
}

/// Share of the time not idle, and the average of `speed` over that time.
fn busy(states: &[(String, i64)], speed: &[f32]) -> (f32, Option<f32>) {
    let all: i64 = states.iter().map(|s| s.1.max(0)).sum();
    let work: Vec<i64> = states.iter().filter(|s| !idle(&s.0)).map(|s| s.1.max(0)).collect();
    let on: i64 = work.iter().sum();
    if all == 0 {
        // Switched off for the whole time.
        return (0.0, None);
    }
    let ghz = (speed.len() == work.len() && on > 0).then(|| work.iter().zip(speed).map(|(t, s)| *t as f32 * s).sum::<f32>() / on as f32);
    (on as f32 / all as f32, ghz)
}

/// `12GB/s` in GB/s.
fn rate(state: &str) -> Option<f32> {
    state.strip_suffix("GB/s")?.trim().parse().ok()
}

fn who(sub: &str) -> Who {
    // `dockchannel-mtp 0`: the device, then the number of its line.
    match sub.split_whitespace().next().unwrap_or("") {
        "mtp" | "dockchannel-mtp" => Who::Trackpad,
        "ans" => Who::Ssd,
        "dcp" | "dcpext" => Who::Screen,
        "gfx-asc" | "sgx" => Who::Gpu,
        _ => Who::Others,
    }
}

/// `per_sec`: how many readings a second a memory counter takes when it never
/// rests, learned on the way. Counters rest while their part of the chip is
/// switched off, and rest means no traffic, so the average has to be over all
/// of the time.
fn machine(lines: &[Line], secs: f64, speeds: &Speeds, per_sec: &mut f64) -> Machine {
    let of = |g: (&'static str, &'static str)| lines.iter().filter(move |l| l.group == g.0 && (g.1.is_empty() || l.sub == g.1));
    let secs = secs.max(0.001);
    let mut m = Machine::default();
    for l in of(CORES) {
        let fast = l.name.starts_with("PCPU");
        if let (true, Value::States(s)) = (fast || l.name.starts_with("ECPU"), &l.value) {
            let (busy, ghz) = busy(s, if fast { &speeds.fast } else { &speeds.calm });
            m.cores.push(Core { fast, busy, ghz });
        }
    }
    m.gpu = of(GPU).find_map(|l| match &l.value {
        Value::States(s) if l.name == "GPUPH" => Some(busy(s, &[]).0),
        _ => None,
    });

    let count = |l: &Line| if let Value::States(s) = &l.value { s.iter().map(|x| x.1.max(0)).sum::<i64>() } else { 0 };
    let most = of(MEMORY).map(count).max().unwrap_or(0) as f64;
    // Counters are updated a little late, so a short time says nothing about
    // their pace. One odd second must not count forever: let it fade.
    if secs >= 0.5 {
        *per_sec = (*per_sec * 0.995).max(most / secs);
    }
    let all = if *per_sec > 0.0 { *per_sec * secs } else { most };
    // (GB/s, share of the time at the counter's end)
    let flow = |name: String| {
        of(MEMORY).find(|l| l.name == name).and_then(|l| match &l.value {
            Value::States(s) if all > 0.0 => {
                let sum = s.iter().map(|(n, t)| rate(n).map(|r| r as f64 * *t as f64)).sum::<Option<f64>>()?;
                Some(((sum / all) as f32, s.last().map_or(0.0, |x| x.1 as f64 / all)))
            }
            _ => None,
        })
    };
    // Clusters are numbered; bigger chips have several.
    let part = |names: &[String]| -> Option<Traffic> {
        let mut t = Traffic::default();
        let mut found = false;
        for n in names {
            let Some((total, end)) = flow(format!("{n} RD+WR")) else { continue };
            found = true;
            t.total += total;
            t.more |= end > 0.1;
            // Reads and writes are rounded one by one; make them add up.
            let (r, w) = (flow(format!("{n} RD")).map_or(0.0, |x| x.0), flow(format!("{n} WR")).map_or(0.0, |x| x.0));
            let share = if r + w > 0.0 { r / (r + w) } else { 0.5 };
            t.read += total * share;
            t.write += total * (1.0 - share);
        }
        found.then_some(t)
    };
    let numbered = |n: &str| (0..8).map(|i| format!("{n}{i}")).collect::<Vec<_>>();
    m.memory = part(&["AMCC".into()]);
    m.fast = part(&numbered("PACC"));
    m.calm = part(&numbered("EACC"));
    m.painter = part(&["AGX".into()]);

    let sum = |g, pick: &dyn Fn(&Line) -> bool| {
        let v: Vec<i64> = of(g).filter(|l| pick(l)).filter_map(|l| if let Value::Count(n) = l.value { Some(n.max(0)) } else { None }).collect();
        (!v.is_empty()).then(|| v.iter().sum::<i64>() as f64 / secs)
    };
    m.frames = sum(SCREEN, &|l| l.name == "frame_count").map(|x| x as f32);
    m.ssd = sum(SSD, &|l| l.name == "AES F2H").zip(sum(SSD, &|l| l.name == "AES H2F"));
    // Each device has several counters; this one counts the interrupts.
    let first = |l: &Line| l.name.starts_with("First Level Interrupt Handler Count");
    if sum(KNOCKS, &first).is_some() {
        m.knocks = Some(EVERYONE.map(|w| sum(KNOCKS, &|l| first(l) && who(&l.sub) == w).unwrap_or(0.0) as f32));
    }
    m
}

/// Speed steps from `ioreg`: pairs of little-endian numbers, speed and voltage.
fn steps(ioreg: &str, key: &str) -> Vec<f32> {
    let hex = ioreg.split(&format!("\"{key}\" = <")).nth(1).and_then(|r| r.split('>').next()).unwrap_or("");
    let v: Vec<f32> = hex
        .as_bytes()
        .chunks_exact(16)
        .filter_map(|c| u32::from_str_radix(std::str::from_utf8(&c[..8]).ok()?, 16).ok())
        // Hz, or kHz on newer chips.
        .map(|x| x.swap_bytes() as f32).map(|x| if x < 1e8 { x / 1e6 } else { x / 1e9 })
        .collect();
    if v.iter().all(|x| (0.2..8.0).contains(x)) { v } else { Vec::new() }
}

/// An open subscription to the counters. Stays in the thread that made it.
/// Reads some groups of counters, always as the change since the last look.
struct Tap {
    lib: Lib,
    subscription: Cf,
    channels: Owned,
    key: Owned,
    last: (Owned, Instant),
}

impl Tap {
    fn open(groups: &[(&str, &str)]) -> Option<Tap> {
        let lib = Lib::open()?;
        let mut all: Option<Owned> = None;
        for (g, s) in groups {
            let (g, s) = (Owned::string(g)?, if s.is_empty() { None } else { Owned::string(s) });
            // SAFETY: live CFStrings, or null for "any subgroup".
            let c = Owned::new(unsafe { (lib.channels)(g.0, s.as_ref().map_or(std::ptr::null(), |s| s.0), 0, 0, 0) });
            match (&all, c) {
                // SAFETY: two live channel dictionaries.
                (Some(a), Some(c)) => unsafe { (lib.merge)(a.0, c.0, std::ptr::null()) },
                (None, c) => all = c,
                // This Mac does not have the group.
                (_, None) => {}
            }
        }
        let (all, mut channels) = (all?, std::ptr::null());
        // SAFETY: a live dictionary; the call hands out the channels it took.
        let subscription = unsafe { (lib.subscribe)(std::ptr::null(), all.0, &mut channels, 0, std::ptr::null()) };
        let channels = Owned::new(channels)?;
        if subscription.is_null() {
            return None;
        }
        // SAFETY: the subscription and its own channels.
        let first = Owned::new(unsafe { (lib.sample)(subscription, channels.0, std::ptr::null()) })?;
        Some(Tap { lib, subscription, channels, key: Owned::string("IOReportChannels")?, last: (first, Instant::now()) })
    }

    /// What happened since the last call, and how long that was.
    fn read(&mut self) -> Option<(Vec<Line>, Duration)> {
        // SAFETY: all objects are alive: we own them, or the delta does for
        // as long as `lines` is being built.
        unsafe {
            let new = Owned::new((self.lib.sample)(self.subscription, self.channels.0, std::ptr::null()))?;
            let now = Instant::now();
            let delta = Owned::new((self.lib.delta)(self.last.0 .0, new.0, std::ptr::null()))?;
            let secs = now - self.last.1;
            self.last = (new, now);
            Some((self.lines(&delta), secs))
        }
    }

    /// # Safety
    /// `delta` must come from this library.
    unsafe fn lines(&self, delta: &Owned) -> Vec<Line> {
        let l = &self.lib;
        let list = CFDictionaryGetValue(delta.0, self.key.0);
        if list.is_null() {
            return Vec::new();
        }
        (0..CFArrayGetCount(list))
            .filter_map(|i| {
                let c = CFArrayGetValueAtIndex(list, i);
                let value = match (l.format)(c) {
                    1 => Value::Count((l.count)(c, 0)),
                    2 => Value::States((0..(l.states)(c)).map(|k| (text((l.state_name)(c, k)), (l.state_time)(c, k))).collect()),
                    _ => return None,
                };
                Some(Line { group: text((l.group)(c)), sub: text((l.subgroup)(c)), name: text((l.name)(c)), value })
            })
            .collect()
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: a CF object we created.
        unsafe { CFRelease(self.subscription) };
    }
}

struct Chip {
    tap: Tap,
    speeds: Speeds,
    per_sec: f64,
}

impl Chip {
    fn open() -> Option<Chip> {
        let tap = Tap::open(&[CORES, GPU, MEMORY, SCREEN, SSD, KNOCKS])?;
        let io = sys::run("ioreg", &["-r", "-n", "pmgr", "-w0", "-d1"], Duration::from_secs(5)).unwrap_or_default();
        let speeds = Speeds { calm: steps(&io, "voltage-states1-sram"), fast: steps(&io, "voltage-states5-sram") };
        Some(Chip { tap, speeds, per_sec: 0.0 })
    }

    /// What happened since the last call.
    fn read(&mut self) -> Option<Machine> {
        let (lines, secs) = self.tap.read()?;
        Some(machine(&lines, secs.as_secs_f64(), &self.speeds, &mut self.per_sec))
    }
}

/// Energy the graphics part of the chip takes, for all programs together.
pub struct GpuEnergy(Tap);

impl GpuEnergy {
    pub fn open() -> Option<GpuEnergy> {
        Tap::open(&[ENERGY]).map(GpuEnergy)
    }

    /// Joules since the last call.
    pub fn read(&mut self) -> Option<f64> {
        gpu_joules(&self.0.read()?.0)
    }
}

/// This counter is in nJ. Those of the processor stay 0 on macOS 27.
fn gpu_joules(lines: &[Line]) -> Option<f64> {
    lines.iter().find(|l| l.group == ENERGY.0 && l.name == "GPU Energy").and_then(|l| match l.value {
        Value::Count(n) if n >= 0 => Some(n as f64 / 1e9),
        _ => None,
    })
}

#[derive(Default)]
pub struct State {
    pub now: Option<Machine>,
    /// macOS gave no access at all.
    pub closed: bool,
    asked: Option<Instant>,
    running: bool,
}

/// Reads the chip once a second while a view asks for it.
#[derive(Default)]
pub struct Feed {
    pub state: Arc<Mutex<State>>,
}

impl Feed {
    /// Called on every frame of the view that shows it.
    pub fn keep(&self, ctx: &egui::Context) {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if s.running || s.closed {
            return;
        }
        s.running = true;
        let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
        sys::thread("chip", move || {
            let mut chip = Chip::open();
            loop {
                if chip.is_some() {
                    std::thread::sleep(EVERY);
                }
                let now = chip.as_mut().and_then(Chip::read);
                let mut s = state.lock().unwrap();
                s.closed = chip.is_none();
                let over = s.asked.is_none_or(|t| t.elapsed() > FORGET);
                // Old numbers are not shown on the next visit.
                s.now = if over { None } else { now };
                if over || s.closed {
                    s.running = false;
                    ctx.request_repaint_after(sys::SOON);
                    return;
                }
                drop(s);
                ctx.request_repaint_after(sys::SOON);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(g: (&str, &str), name: &str, value: Value) -> Line {
        Line { group: g.0.into(), sub: g.1.into(), name: name.into(), value }
    }

    fn states(s: &[(&str, i64)]) -> Value {
        Value::States(s.iter().map(|(n, t)| (n.to_string(), *t)).collect())
    }

    fn sample() -> Vec<Line> {
        let knock = |sub: &str, name: &str, n| Line { group: KNOCKS.0.into(), sub: sub.into(), name: name.into(), value: Value::Count(n) };
        vec![
            line(CORES, "ECPU0", states(&[("IDLE", 50), ("V0P1", 25), ("V1P0", 25)])),
            line(CORES, "PCPU0", states(&[("IDLE", 90), ("DOWN", 0), ("V0P1", 0), ("V1P0", 10)])),
            line(CORES, "PCPU1", states(&[("IDLE", 0), ("DOWN", 0), ("V0P1", 0), ("V1P0", 0)])),
            line(GPU, "GPUPH", states(&[("OFF", 75), ("P1", 25)])),
            line(MEMORY, "AMCC RD+WR", states(&[("4GB/s", 500), ("8GB/s", 500), ("12GB/s", 0)])),
            line(MEMORY, "AMCC RD", states(&[("4GB/s", 1000), ("8GB/s", 0)])),
            line(MEMORY, "AMCC WR", states(&[("4GB/s", 1000), ("8GB/s", 0)])),
            line(MEMORY, "PACC0 RD+WR", states(&[("1GB/s", 0), ("32GB/s", 500)])),
            line(MEMORY, "AGX RD+WR", states(&[("4GB/s", 0), ("8GB/s", 0)])),
            line(SCREEN, "frame_count", Value::Count(120)),
            line(SSD, "AES F2H", Value::Count(4_000_000)),
            line(SSD, "AES H2F", Value::Count(2_000_000)),
            knock("dockchannel-mtp 0", "First Level Interrupt Handler Count", 100),
            knock("mtp 2", "First Level Interrupt Handler Count", 2),
            knock("ans 4", "First Level Interrupt Handler Count", 40),
            knock("ans 4", "First Level Interrupt Handler Time (MATUs)", 99999),
            knock("smc 2", "First Level Interrupt Handler Count", 6),
        ]
    }

    #[test]
    fn counters_become_a_machine() {
        let speeds = Speeds { calm: vec![1.0, 2.0], fast: vec![1.0, 4.0] };
        let m = machine(&sample(), 2.0, &speeds, &mut 0.0);
        assert_eq!(m.cores, [Core { fast: false, busy: 0.5, ghz: Some(1.5) }, Core { fast: true, busy: 0.1, ghz: Some(4.0) }, Core { fast: true, busy: 0.0, ghz: None }]);
        assert_eq!(m.gpu, Some(0.25));
        assert_eq!(m.memory, Some(Traffic { total: 6.0, read: 3.0, write: 3.0, more: false }));
        let fast = m.fast.unwrap();
        assert_eq!((fast.total, fast.more), (16.0, true), "it rested half of the time, and hit its end");
        assert_eq!(m.painter.unwrap().total, 0.0, "resting is no traffic, not a missing counter");
        assert_eq!((m.calm, m.frames, m.ssd), (None, Some(60.0), Some((2e6, 1e6))));
        assert_eq!(m.knocks, Some([51.0, 20.0, 0.0, 0.0, 3.0]));
    }

    #[test]
    fn odd_readings_do_not_spoil_later_ones() {
        let one = |n: i64| [line(MEMORY, "AMCC RD+WR", states(&[("4GB/s", 0), ("8GB/s", n)]))];
        let mut pace = 0.0;
        let mut seen = |n, secs| machine(&one(n), secs, &Speeds::default(), &mut pace).memory.unwrap().total;
        assert_eq!(seen(500, 0.005), 8.0, "nothing learned yet");
        assert_eq!(seen(4400, 1.0), 8.0);
        // A late update lands in a very short time.
        seen(500, 0.005);
        assert!((seen(4400, 1.0) - 8.0).abs() < 0.1);
        assert!((seen(2200, 1.0) - 4.0).abs() < 0.1, "it rested half of the time");
        // One second was measured 20% too short.
        seen(4400, 0.8);
        for _ in 0..60 {
            seen(4400, 1.0);
        }
        assert!((seen(4400, 1.0) - 8.0).abs() < 0.1, "forgotten after a while");
    }

    #[test]
    fn a_missing_or_renamed_counter_hides_only_itself() {
        let full = machine(&sample(), 1.0, &Speeds::default(), &mut 0.0);
        assert!(full.cores.iter().all(|c| c.ghz.is_none()), "unknown speeds are not guessed");
        for g in [CORES, GPU, MEMORY, SCREEN, SSD, KNOCKS] {
            for rename in [false, true] {
                let mut l = sample();
                if rename {
                    l.iter_mut().filter(|l| l.group == g.0).for_each(|l| l.name = "new name".into());
                } else {
                    l.retain(|l| l.group != g.0);
                }
                let m = machine(&l, 1.0, &Speeds::default(), &mut 0.0);
                let gone = [m.cores.is_empty(), m.gpu.is_none(), m.memory.is_none() && m.fast.is_none(), m.frames.is_none(), m.ssd.is_none(), m.knocks.is_none()];
                assert_eq!(gone.iter().filter(|x| **x).count(), 1, "{g:?} {rename}");
            }
        }
        // Another unit, or numbers of another kind.
        let odd = [line(MEMORY, "AMCC RD+WR", states(&[("4TB/s", 5)])), line(CORES, "PCPU0", Value::Count(5)), line(SCREEN, "frame_count", states(&[("x", 1)]))];
        assert_eq!(machine(&odd, 1.0, &Speeds::default(), &mut 0.0), Machine::default());
    }

    #[test]
    fn speed_steps_are_read() {
        let io = r#""voltage-states1-sram" = <008a582c160300000027cba329040000>, "x" = 1"#;
        let v = steps(io, "voltage-states1-sram");
        assert!((v[0] - 0.744).abs() < 1e-4 && (v[1] - 2.748).abs() < 1e-4, "{v:?}");
        assert!(steps(io, "voltage-states5-sram").is_empty());
        assert!(steps(r#""k" = <0000000016030000>"#, "k").is_empty(), "no speed is 0");
    }

    /// The real thing. Skipped where macOS has no such counters.
    #[test]
    fn this_mac_answers() {
        let Some(mut chip) = Chip::open() else { return };
        // One core for sure.
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(400) {
            std::hint::black_box(0);
        }
        let m = chip.read().unwrap();
        if !m.cores.is_empty() {
            assert!(m.cores.iter().map(|c| c.busy).sum::<f32>() > 0.5, "{m:?}");
        }
    }

    /// Run by hand on a calm Mac: copies memory at full speed and compares.
    /// Other programs come and go, so it takes turns and uses the middle one.
    #[test]
    #[ignore]
    fn memory_traffic_matches_a_known_copy() {
        let mut chip = Chip::open().unwrap();
        let (from, mut to) = (vec![1u8; 128 << 20], vec![2u8; 128 << 20]);
        let mut rows = Vec::new();
        for turn in 0..15 {
            chip.read();
            let (t, mut n) = (Instant::now(), 0);
            while t.elapsed() < Duration::from_secs(1) {
                if turn % 2 == 0 {
                    std::thread::sleep(Duration::from_millis(100));
                } else {
                    to.copy_from_slice(std::hint::black_box(&from));
                    std::hint::black_box(&mut to);
                    n += 1;
                }
            }
            // Every byte is read once and written once.
            let moved = 2.0 * n as f64 * from.len() as f64 / 1e9 / t.elapsed().as_secs_f64();
            let m = chip.read().unwrap();
            assert!(n == 0 || m.fast.unwrap().more, "one copy fills a fast core's counter");
            rows.push((moved, m.memory.unwrap().total as f64));
        }
        // Each copy against the calm turns before and after it.
        let mut found: Vec<f64> = rows.windows(3).step_by(2).map(|w| (w[1].1 - (w[0].1 + w[2].1) / 2.0) / w[1].0).collect();
        eprintln!("(copied, counted) {rows:.1?}\ncounted for each byte moved: {found:.2?}");
        found.sort_by(f64::total_cmp);
        assert!((found[found.len() / 2] - 1.0).abs() < 0.1);
    }

    /// Run by hand: many readings must not pile up memory.
    #[test]
    #[ignore]
    fn reading_leaks_nothing() {
        let mut chip = Chip::open().unwrap();
        let mut read = |n| (0..n).for_each(|_| assert!(chip.read().is_some()));
        read(200);
        let a = sys::footprint(std::process::id()).unwrap();
        let t = Instant::now();
        read(1000);
        let b = sys::footprint(std::process::id()).unwrap();
        eprintln!("{:.2} ms a reading, grew {} KB", t.elapsed().as_secs_f64(), b.saturating_sub(a) >> 10);
        assert!(b.saturating_sub(a) < 3 << 20);
    }
}
