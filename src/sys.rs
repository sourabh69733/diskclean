use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

extern "C" {
    fn getuid() -> u32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut std::ffi::c_void, size: i32) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut u8, size: u32) -> i32;
    fn proc_listallpids(buffer: *mut u32, size: i32) -> i32;
    fn mach_timebase_info(out: *mut u32) -> i32;
    fn mach_host_self() -> u32;
    fn mach_port_deallocate(task: u32, port: u32) -> i32;
    static mach_task_self_: u32;
    static vm_kernel_page_size: usize;
    fn host_statistics64(host: u32, flavor: i32, out: *mut u32, count: *mut u32) -> i32;
    fn sysctlbyname(name: *const std::ffi::c_char, old: *mut std::ffi::c_void, size: *mut usize, new: *const std::ffi::c_void, new_size: usize) -> i32;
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

/// What a process has used so far.
#[derive(Clone, Copy, Debug)]
pub struct Used {
    /// CPU time in kernel clock ticks.
    pub ticks: u64,
    /// As `footprint`.
    pub mem: u64,
    /// Bytes read from and written to the disk.
    pub read: u64,
    pub write: u64,
    /// CPU time of everything it started that has quit, in ticks.
    pub kids: u64,
}

/// None for processes of other users.
pub fn used(pid: u32) -> Option<Used> {
    let mut b = [0u64; 20];
    // SAFETY: flavor 2 writes one rusage_info_v2 (160 bytes) into the buffer.
    let r = unsafe { proc_pid_rusage(pid as i32, 2, b.as_mut_ptr()) };
    (r == 0).then(|| Used { ticks: b[2] + b[3], mem: b[9], read: b[18], write: b[19], kids: b[12] + b[13] })
}

/// CPU time a process has used so far, and when it started (both in kernel
/// clock ticks). None for processes of other users.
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

/// A 32-bit number the kernel publishes under this name.
pub fn number(name: &std::ffi::CStr) -> Option<i32> {
    let (mut v, mut n) = (0i32, 4usize);
    // SAFETY: the kernel writes at most the 4 bytes of `v`.
    let r = unsafe { sysctlbyname(name.as_ptr(), (&raw mut v).cast(), &mut n, std::ptr::null(), 0) };
    (r == 0 && n == 4).then_some(v)
}

/// Where the memory of the Mac is, in pages of `size` bytes.
pub struct Pages {
    pub size: u64,
    pub free: u64,
    pub wired: u64,
    pub purgeable: u64,
    pub anonymous: u64,
    pub files: u64,
    pub compressor: u64,
    pub swapins: u64,
    pub swapouts: u64,
}

pub fn pages() -> Option<Pages> {
    const HOST_VM_INFO64: i32 = 4;
    // struct vm_statistics64 as 32-bit words. A newer macOS may have more.
    let mut w = [0u32; 256];
    let mut n = w.len() as u32;
    // SAFETY: the kernel writes at most `n` words. The port is ours to give back.
    let (r, size) = unsafe {
        let host = mach_host_self();
        let r = host_statistics64(host, HOST_VM_INFO64, w.as_mut_ptr(), &mut n);
        mach_port_deallocate(mach_task_self_, host);
        (r, vm_kernel_page_size as u64)
    };
    let one = |at: usize| w[at / 4] as u64;
    let two = |at: usize| one(at) | one(at + 4) << 32;
    (r == 0 && n >= 38).then(|| Pages {
        size,
        // Read ahead of time, just in case: `vm_stat` does not call it free.
        free: one(0).saturating_sub(one(92)),
        wired: one(12),
        purgeable: one(88),
        anonymous: one(140),
        files: one(136),
        compressor: one(128),
        swapins: two(112),
        swapouts: two(120),
    })
}

/// Nanoseconds in one kernel clock tick.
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
pub fn path_of(pid: u32) -> Option<String> {
    let mut b = [0u8; 4096];
    // SAFETY: the kernel writes at most the given number of bytes.
    let n = unsafe { proc_pidpath(pid as i32, b.as_mut_ptr(), b.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&b[..n as usize]).to_string())
}

/// Every running process.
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

/// What the kernel wrote down about a process.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Books {
    /// Seconds of CPU so far.
    pub cpu: f64,
    /// Bytes of memory that are compressed or swapped out.
    pub packed: u64,
    /// Joules its work on the processor took so far, and when it started (in
    /// clock ticks). Only for our own user's processes.
    pub energy: Option<f64>,
    pub start: u64,
}

/// CPU ticks, start and energy (nJ) of a process of our own user.
fn usage(pid: u32) -> Option<(u64, u64, u64)> {
    // rusage_info_v6: 58 numbers.
    let mut b = [0u64; 58];
    // SAFETY: flavor 6 writes one rusage_info_v6 (464 bytes) into the buffer.
    if unsafe { proc_pid_rusage(pid as i32, 6, b.as_mut_ptr()) } == 0 {
        return Some((b[2] + b[3], b[10], b[42]));
    }
    // An older macOS.
    cpu_ticks(pid).map(|(c, s)| (c, s, 0))
}

/// The kernel's ledger of every process, also those of other users, in about
/// a millisecond for all. `top` and `ps` have to be started for the same
/// numbers. Not a documented call: empty when this macOS does not have it.
pub fn books() -> std::collections::HashMap<u32, Books> {
    use std::ffi::{c_char, c_void};
    type Ask = unsafe extern "C" fn(i32, *mut c_void, *mut c_void, *mut c_void) -> i32;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Title {
        name: [u8; 32],
        _group: [u8; 32],
        _units: [u8; 32],
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Entry {
        balance: i64,
        _credit: i64,
        _debit: i64,
        _limit: [u64; 3],
    }
    const ENTRY_INFO: i32 = 1;
    const TEMPLATE_INFO: i32 = 2;
    const MOST: usize = 256;
    extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    // The call, the places of the two entries, which differ between versions,
    // and seconds per unit of CPU time.
    static HOW: std::sync::OnceLock<Option<(Ask, usize, usize, f64)>> = std::sync::OnceLock::new();
    let how = HOW.get_or_init(|| {
        // SAFETY: -2 is RTLD_DEFAULT; the name ends with a zero.
        let f = unsafe { dlsym(-2isize as *mut _, c"ledger".as_ptr()) };
        if f.is_null() {
            return None;
        }
        // SAFETY: the system call takes a command and three pointers.
        let ask = unsafe { std::mem::transmute::<*mut c_void, Ask>(f) };
        let mut t = vec![Title { name: [0; 32], _group: [0; 32], _units: [0; 32] }; MOST];
        let mut n = MOST as i64;
        // SAFETY: the kernel writes at most `n` titles, and how many into `n`.
        if unsafe { ask(TEMPLATE_INFO, t.as_mut_ptr().cast(), (&raw mut n).cast(), std::ptr::null_mut()) } != 0 {
            return None;
        }
        let at = |name: &[u8]| t.iter().take(n.max(0) as usize).position(|t| t.name.split(|c| *c == 0).next() == Some(name));
        let (cpu, packed) = (at(b"cpu_time")?, at(b"internal_compressed")?);
        // It says nanoseconds, but on Apple silicon it counts clock ticks. Our
        // own process tells which: we know its time.
        let mut e = [Entry::default(); MOST];
        let mut n = MOST as i64;
        // SAFETY: as below.
        if unsafe { ask(ENTRY_INFO, std::process::id() as usize as *mut _, e.as_mut_ptr().cast(), (&raw mut n).cast()) } != 0 {
            return None;
        }
        // SAFETY: reads a clock: the CPU time of this process (12).
        let real = unsafe { clock_gettime_nsec_np(12) } as f64;
        let off = |unit: f64| (e[cpu].balance.max(1) as f64 * unit / real.max(1.0)).ln().abs();
        let unit = if off(tick_ns()) < off(1.0) { tick_ns() } else { 1.0 };
        Some((ask, cpu, packed, unit / 1e9))
    });
    let Some((ask, cpu, packed, unit)) = *how else { return Default::default() };
    let mut e = [Entry::default(); MOST];
    pids()
        .into_iter()
        .filter_map(|pid| {
            let mut n = MOST as i64;
            // SAFETY: the pid goes in place of a pointer; the kernel writes at
            // most `n` entries, and how many into `n`.
            let r = unsafe { ask(ENTRY_INFO, pid as usize as *mut _, e.as_mut_ptr().cast(), (&raw mut n).cast()) };
            // The books leave out some time inside the kernel, up to a tenth.
            // For our own user's processes there is an exact number.
            (r == 0 && n > cpu.max(packed) as i64).then(|| {
                let own = usage(pid);
                let cpu = own.map_or(e[cpu].balance.max(0) as f64 * unit, |u| u.0 as f64 * tick_ns() / 1e9);
                (pid, Books { cpu, packed: e[packed].balance.max(0) as u64, energy: own.map(|u| u.2 as f64 / 1e9), start: own.map_or(0, |u| u.1) })
            })
        })
        .collect()
}

/// The folder a process works in. None for processes of other users.
pub fn folder_of(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    const PROC_PIDVNODEPATHINFO: i32 = 9;
    // Twice (folder, root): 152 bytes about the file, then 1024 of its path.
    let mut b = [0u8; 2352];
    // SAFETY: the kernel writes at most the given number of bytes.
    if unsafe { proc_pidinfo(pid as i32, PROC_PIDVNODEPATHINFO, 0, b.as_mut_ptr().cast(), b.len() as i32) } != b.len() as i32 {
        return None;
    }
    let path = b[152..1176].split(|c| *c == 0).next().filter(|p| !p.is_empty())?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(path)))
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

/// How long news may wait for the next picture. `request_repaint` would draw
/// two extra ones at once, also while a picture is due anyway.
#[cfg(feature = "gui")]
pub const SOON: Duration = Duration::from_millis(50);

/// A thread with a name, so that a profiler can tell who uses the CPU.
pub fn thread(name: &str, f: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new().name(name.to_string()).spawn(f);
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
