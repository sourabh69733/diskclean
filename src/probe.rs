//! Small tests of this Mac, run by diskclean on itself when asked: saving a
//! file, starting a program, and fetching data from near and far. Each takes
//! well under a second or so, and leaves nothing behind.

use std::fs::File;
use std::hint::black_box;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::time::Instant;

const F_NOCACHE: i32 = 48;
const F_FULLFSYNC: i32 = 51;

extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn wait4(pid: i32, status: *mut i32, options: i32, usage: *mut i64) -> i32;
    fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
}

/// A file that is gone when its test is over, however it ends.
struct Temp(PathBuf);

impl Temp {
    fn new(what: &str) -> Temp {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Temp(std::env::temp_dir().join(format!("diskclean-{what}-{}-{n}", std::process::id())))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Bytes with no pattern, so nothing can be squeezed.
fn noise(n: usize) -> Vec<u8> {
    let mut x = std::process::id() as u64 | 1;
    let mut v = Vec::with_capacity(n + 8);
    while v.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.truncate(n);
    v
}

/// Seconds for each part of saving a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Saved {
    /// Until macOS had taken the bytes.
    pub handed: f64,
    /// From then until the SSD said they are safe.
    pub safe: f64,
    pub bytes: usize,
}

pub fn save() -> Option<Saved> {
    let data = noise(1 << 20);
    let path = Temp::new("save");
    let t = Instant::now();
    let mut f = File::create(&path.0).ok()?;
    f.write_all(&data).ok()?;
    let handed = t.elapsed().as_secs_f64();
    let t = Instant::now();
    // SAFETY: a plain request on our own open file.
    if unsafe { fcntl(f.as_raw_fd(), F_FULLFSYNC) } != 0 {
        return None;
    }
    Some(Saved { handed, safe: t.elapsed().as_secs_f64(), bytes: data.len() })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Started {
    pub pid: u32,
    /// Until macOS had made the process.
    pub made: f64,
    /// From then until it had ended and macOS told us.
    pub lived: f64,
    /// Time a core worked for it.
    pub worked: f64,
}

/// Starts /usr/bin/true, a program that does nothing and ends.
pub fn start() -> Option<Started> {
    let t = Instant::now();
    let child = std::process::Command::new("/usr/bin/true").spawn().ok()?;
    let made = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let (mut status, mut usage) = (0, [0i64; 18]);
    // SAFETY: waits for our own child; rusage is 18 words of 8 bytes.
    let r = unsafe { wait4(child.id() as i32, &mut status, 0, usage.as_mut_ptr()) };
    let lived = t.elapsed().as_secs_f64();
    // Seconds and microseconds, for the program and for macOS on its behalf.
    let time = |i: usize| usage[i] as f64 + (usage[i + 1] & 0xFFFF_FFFF) as f64 / 1e6;
    (r == child.id() as i32 && status == 0).then(|| Started { pid: child.id(), made, lived, worked: time(0) + time(2) })
}

/// Seconds to fetch one thing: from the small and the big cache, from memory
/// and from the SSD.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Far {
    pub small: f64,
    pub big: f64,
    pub memory: f64,
    pub ssd: Option<f64>,
}

/// One line of the cache.
#[repr(align(128))]
#[derive(Clone, Copy)]
struct Line {
    next: u32,
    _rest: [u32; 31],
}

/// Seconds a step when each one says where the next is, in no order, so
/// nothing can be fetched ahead. The best of `rounds`: others also want the
/// core and the memory.
fn chase(bytes: usize, steps: usize, rounds: usize) -> f64 {
    let n = bytes / size_of::<Line>();
    let mut order: Vec<u32> = (0..n as u32).collect();
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    for i in (1..n).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        order.swap(i, (x % i as u64) as usize);
    }
    // One round through all of them.
    let mut lines = vec![Line { next: 0, _rest: [0; 31] }; n];
    for (i, next) in order.into_iter().enumerate() {
        lines[i].next = next;
    }
    let walk = |steps: usize, mut at: u32| {
        for _ in 0..steps {
            at = lines[at as usize].next;
        }
        black_box(at)
    };
    let mut at = walk(n.min(steps), 0);
    (0..rounds)
        .map(|_| {
            let t = Instant::now();
            // On from where the last one ended: the same way again would be
            // in the cache by now.
            at = walk(steps, at);
            t.elapsed().as_secs_f64() / steps as f64
        })
        .fold(f64::MAX, f64::min)
}

/// Average of reads from places all over a file that is not in memory.
fn ssd() -> Option<f64> {
    const PIECE: usize = 16384;
    const PIECES: usize = 1024;
    let path = Temp::new("far");
    let mut f = File::options().create_new(true).read(true).write(true).open(&path.0).ok()?;
    // SAFETY: a plain request on our own open file.
    if unsafe { fcntl(f.as_raw_fd(), F_NOCACHE, 1) } != 0 {
        return None;
    }
    f.write_all(&noise(PIECE * PIECES)).ok()?;
    f.sync_data().ok()?;
    let mut buf = vec![0; PIECE];
    let t = Instant::now();
    for i in 0..60 {
        f.read_exact_at(&mut buf, ((i * 619 + 7) % PIECES * PIECE) as u64).ok()?;
        black_box(&buf);
    }
    Some(t.elapsed().as_secs_f64() / 60.0)
}

pub fn far() -> Far {
    // SAFETY: only this thread; asks for a fast core, as for work a person waits for.
    unsafe { pthread_set_qos_class_self_np(0x21, 0) };
    Far { small: chase(32 << 10, 25_000, 60), big: chase(2 << 20, 25_000, 60), memory: chase(96 << 20, 200_000, 5), ssd: ssd() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(what: &str) -> usize {
        let name = format!("diskclean-{what}-{}-", std::process::id());
        std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&name)).count()
    }

    #[test]
    fn memory_is_farther_than_the_caches_and_the_ssd_farther_still() {
        let t = Instant::now();
        let f = far();
        eprintln!("{f:?} in {:.2?}", t.elapsed());
        assert!(f.small < f.big && f.big * 1.5 < f.memory && f.memory * 20.0 < f.ssd.unwrap(), "{f:?}");
        assert_eq!(left("far"), 0);
    }

    #[test]
    fn a_saved_file_is_timed_and_removed() {
        let s = save().unwrap();
        eprintln!("{s:?}");
        assert!(s.handed > 0.0 && s.safe > 0.0 && s.handed + s.safe < 3.0, "{s:?}");
        assert_eq!(left("save"), 0);
        // Also when a test stops half way.
        let path = Temp::new("half");
        std::fs::write(&path.0, "x").unwrap();
        assert_eq!(left("half"), 1);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _path = path;
            std::panic::resume_unwind(Box::new(()));
        }));
        assert_eq!(left("half"), 0);
    }

    #[test]
    fn a_program_that_does_nothing_still_costs_something() {
        let s = start().unwrap();
        eprintln!("{s:?}");
        assert!(s.pid > 1 && s.made > 0.0 && s.lived > 0.0 && s.worked > 0.0 && s.worked < 1.0, "{s:?}");
    }
}
