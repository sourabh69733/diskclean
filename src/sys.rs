use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

extern "C" {
    fn getuid() -> u32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    #[cfg(feature = "gui")]
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut std::ffi::c_void, size: i32) -> i32;
    #[cfg(feature = "gui")]
    fn proc_pidpath(pid: i32, buffer: *mut u8, size: u32) -> i32;
    #[cfg(feature = "gui")]
    fn proc_listallpids(buffer: *mut u32, size: i32) -> i32;
    #[cfg(feature = "gui")]
    fn mach_timebase_info(out: *mut u32) -> i32;
    #[cfg(feature = "gui")]
    fn clock_gettime_nsec_np(clock: i32) -> u64;
}

/// `struct proc_regioninfo`: one mapped range of a process. Counts are in pages.
#[cfg(feature = "gui")]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Region {
    _prot: [u32; 4],
    _offset: u64,
    _a: [u32; 3],
    pub resident: u32,
    _shared_now_private: u32,
    pub swapped: u32,
    pub dirtied: u32,
    _b: [u32; 7],
    pub addr: u64,
    pub size: u64,
}

/// Every mapped range of a process in address order; sizes and page states
/// only, never contents. Empty for processes of other users.
#[cfg(feature = "gui")]
pub fn regions(pid: u32) -> Vec<Region> {
    const PROC_PIDREGIONINFO: i32 = 7;
    let mut v = Vec::new();
    let mut at = 0u64;
    loop {
        let mut r = Region::default();
        let n = std::mem::size_of::<Region>() as i32;
        // SAFETY: the kernel writes at most `n` bytes, the size of `Region`.
        if unsafe { proc_pidinfo(pid as i32, PROC_PIDREGIONINFO, at, (&raw mut r).cast(), n) } != n || r.size == 0 {
            return v;
        }
        at = r.addr.saturating_add(r.size);
        v.push(r);
    }
}

/// Memory a process really costs, as Activity Monitor shows it: including
/// its compressed and swapped-out pages, and all of a VM's guest memory.
/// None for processes of other users.
pub fn footprint(pid: u32) -> Option<u64> {
    // rusage_info_v0: 16-byte uuid, then u64 fields; phys_footprint is the 8th.
    let mut buf = [0u64; 12];
    // SAFETY: flavor 0 writes one rusage_info_v0 (96 bytes) into a 96-byte buffer.
    let r = unsafe { proc_pid_rusage(pid as i32, 0, buf.as_mut_ptr()) };
    (r == 0 && buf[9] > 0).then_some(buf[9])
}

/// CPU time a process has used so far, and when it started (both in kernel
/// clock ticks). None for processes of other users.
#[cfg(feature = "gui")]
pub fn cpu_ticks(pid: u32) -> Option<(u64, u64)> {
    let mut buf = [0u64; 12];
    // SAFETY: flavor 0 writes one rusage_info_v0 (96 bytes) into a 96-byte buffer.
    let r = unsafe { proc_pid_rusage(pid as i32, 0, buf.as_mut_ptr()) };
    // After the 16-byte uuid: user time, system time, ..., start time.
    (r == 0).then(|| (buf[2] + buf[3], buf[10]))
}

/// Instructions this program has run so far.
#[cfg(feature = "gui")]
pub fn instructions() -> Option<u64> {
    let mut buf = [0u64; 37];
    // SAFETY: flavor 4 writes one rusage_info_v4 (37 words) into the buffer.
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, 4, buf.as_mut_ptr()) };
    (r == 0 && buf[31] > 0).then_some(buf[31])
}

/// Seconds since start-up without sleep: the clock macOS stamps events with.
#[cfg(feature = "gui")]
pub fn uptime() -> f64 {
    const CLOCK_UPTIME_RAW: i32 = 8;
    // SAFETY: reads a clock; no memory is passed.
    unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) as f64 / 1e9 }
}

/// Nanoseconds in one kernel clock tick.
#[cfg(feature = "gui")]
pub fn tick_ns() -> f64 {
    let mut t = [0u32; 2];
    // SAFETY: the kernel writes two u32 (numerator, denominator).
    unsafe { mach_timebase_info(t.as_mut_ptr()) };
    if t[1] == 0 { 1.0 } else { t[0] as f64 / t[1] as f64 }
}

/// Parent and short name (15 letters) of any process, also of one that just quit.
#[cfg(feature = "gui")]
pub fn parent_of(pid: u32) -> Option<(u32, String)> {
    const PROC_PIDT_SHORTBSDINFO: i32 = 13;
    // proc_bsdshortinfo: pid, ppid, pgid, status, 16 letters, 8 more numbers.
    let mut b = [0u8; 64];
    // SAFETY: the kernel writes at most 64 bytes. Argument 1: zombies too.
    if unsafe { proc_pidinfo(pid as i32, PROC_PIDT_SHORTBSDINFO, 1, b.as_mut_ptr().cast(), 64) } != 64 {
        return None;
    }
    let name = b[16..32].split(|c| *c == 0).next().unwrap_or(&[]);
    Some((u32::from_ne_bytes([b[4], b[5], b[6], b[7]]), String::from_utf8_lossy(name).to_string()))
}

/// The program file of any process that still runs.
#[cfg(feature = "gui")]
pub fn path_of(pid: u32) -> Option<String> {
    let mut b = [0u8; 4096];
    // SAFETY: the kernel writes at most the given number of bytes.
    let n = unsafe { proc_pidpath(pid as i32, b.as_mut_ptr(), b.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&b[..n as usize]).to_string())
}

/// Every running process.
#[cfg(feature = "gui")]
pub fn pids() -> Vec<u32> {
    let mut v = vec![0u32; 4096];
    loop {
        // SAFETY: the kernel writes at most the given number of bytes.
        let n = unsafe { proc_listallpids(v.as_mut_ptr(), (v.len() * 4) as i32) }.max(0) as usize;
        if n < v.len() {
            v.truncate(n);
            return v;
        }
        // Full: there may be more.
        v = vec![0; v.len() * 2];
    }
}

/// The process macOS holds responsible for this one: Safari for the pages it
/// shows, for example. Not a documented call, so it may be missing.
#[cfg(feature = "gui")]
pub fn responsible(pid: u32) -> Option<u32> {
    type Ask = unsafe extern "C" fn(i32) -> i32;
    extern "C" {
        fn dlsym(handle: *mut std::ffi::c_void, name: *const std::ffi::c_char) -> *mut std::ffi::c_void;
    }
    static ASK: std::sync::OnceLock<Option<Ask>> = std::sync::OnceLock::new();
    let ask = (*ASK.get_or_init(|| {
        // SAFETY: -2 is RTLD_DEFAULT; the name ends with a zero.
        let f = unsafe { dlsym(-2isize as *mut _, c"responsibility_get_pid_responsible_for_pid".as_ptr()) };
        // SAFETY: a function of this name takes a pid and gives a pid.
        (!f.is_null()).then(|| unsafe { std::mem::transmute::<*mut std::ffi::c_void, Ask>(f) })
    }))?;
    // SAFETY: see above; it fails with a negative number.
    u32::try_from(unsafe { ask(pid as i32) }).ok().filter(|p| *p != 0 && *p != pid)
}

pub fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The per-user macOS temp folder (`/var/folders/.../T`), where test runs leave `tmp*` dirs.
pub fn tmpdir() -> PathBuf {
    if let Some(t) = run("getconf", &["DARWIN_USER_TEMP_DIR"], Duration::from_secs(5)) {
        let t = t.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// Expands a leading `~`.
pub fn expand(p: &str) -> PathBuf {
    match p.strip_prefix('~') {
        Some(rest) => home().join(rest.trim_start_matches('/')),
        None => PathBuf::from(p),
    }
}

/// Path with the home folder shown as `~`.
pub fn short(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Runs a command and returns its stdout when it succeeds within `timeout`.
pub fn run(cmd: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let s = reader.join().ok()?;
                return status.success().then_some(s);
            }
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
}

pub fn running(process: &str) -> bool {
    Command::new("pgrep")
        .args(["-x", process])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub struct Disk {
    pub total: u64,
    pub used: u64,
    pub avail: u64,
}

/// Usage of the data volume (on macOS the root volume is a small read-only system snapshot).
pub fn disk() -> Option<Disk> {
    let target = if Path::new("/System/Volumes/Data").exists() { "/System/Volumes/Data" } else { "/" };
    let out = run("df", &["-k", target], Duration::from_secs(10))?;
    let f: Vec<&str> = out.lines().nth(1)?.split_whitespace().collect();
    let kb = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).map(|v| v * 1024);
    Some(Disk { total: kb(1)?, used: kb(2)?, avail: kb(3)? })
}

pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

pub fn confirm(question: &str) -> bool {
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// One-line progress message on stderr, overwritten by the next one.
pub fn status(msg: &str) {
    if std::io::stderr().is_terminal() {
        eprint!("\r\x1b[2K{msg}");
        let _ = std::io::stderr().flush();
    }
}

pub fn clear_status() {
    if std::io::stderr().is_terminal() {
        eprint!("\r\x1b[2K");
    }
}

/// The installed desktop app.
pub fn app_bundle() -> PathBuf {
    home().join("Applications/diskclean.app")
}

/// The app's own binary (has the desktop UI).
#[cfg(not(feature = "gui"))]
pub fn app_exe() -> PathBuf {
    app_bundle().join("Contents/MacOS/diskclean")
}

/// The menu bar helper inside the app. It has its own bundle id, so macOS
/// does not mistake the menu bar item for the app and swallow "open".
#[cfg(feature = "gui")]
pub fn bar_bundle() -> PathBuf {
    app_bundle().join("Contents/Helpers/diskclean-bar.app")
}

#[cfg(feature = "gui")]
pub fn bar_exe() -> PathBuf {
    bar_bundle().join("Contents/MacOS/diskclean")
}

/// An exclusive lock on `~/.local/share/diskclean/<name>`, held while the file
/// stays open. `None` when another process holds it.
pub fn lock(name: &str) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn flock(fd: i32, op: i32) -> i32;
    }
    let dir = home().join(".local/share/diskclean");
    let _ = std::fs::create_dir_all(&dir);
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(name)).ok()?;
    // LOCK_EX | LOCK_NB
    (unsafe { flock(f.as_raw_fd(), 2 | 4) } == 0).then_some(f)
}
