//! Network bytes of every process, once a second, from one `nettop` that runs
//! only while a view asks for it.

use crate::{monitor, sys};
use eframe::egui;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FORGET: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_secs(10);

extern "C" {
    fn openpty(master: *mut i32, slave: *mut i32, name: *mut i8, termios: *const u8, size: *const u8) -> i32;
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    fn setsid() -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

const F_SETFD: i32 = 2;
const FD_CLOEXEC: i32 = 1;
const TIOCSCTTY: u64 = 0x2000_7461;

/// Bytes in and out of each process in one second.
pub type Bytes = HashMap<u32, (u64, u64)>;

#[derive(Default)]
struct State {
    news: Vec<Bytes>,
    asked: Option<Instant>,
    running: bool,
    /// `nettop` gave up by itself: not again before this.
    again: Option<Instant>,
}

#[derive(Default)]
pub struct Feed {
    state: Arc<Mutex<State>>,
}

impl Feed {
    /// Called on every frame of a view that shows traffic; takes the seconds
    /// that have passed since.
    pub fn take(&self, ctx: &egui::Context) -> Vec<Bytes> {
        let mut s = self.state.lock().unwrap();
        s.asked = Some(Instant::now());
        if !s.running && s.again.is_none_or(|t| t <= Instant::now()) {
            s.running = true;
            s.news.clear();
            let (state, ctx) = (Arc::clone(&self.state), ctx.clone());
            sys::thread("net", move || {
                watch(|b| {
                    let mut s = state.lock().unwrap();
                    if s.asked.is_none_or(|t| t.elapsed() > FORGET) {
                        return false;
                    }
                    if b.values().any(|(i, o)| i + o > 0) && s.news.len() < 10 {
                        s.news.push(b);
                        ctx.request_repaint_after(sys::SOON);
                    }
                    true
                });
                let mut s = state.lock().unwrap();
                s.running = false;
                // Still wanted, so it ended by itself. Without a pause we
                // would start it on every frame.
                s.again = s.asked.filter(|t| t.elapsed() <= FORGET).map(|_| Instant::now() + RETRY);
            });
        }
        std::mem::take(&mut s.news)
    }
}

/// `nettop` holds its lines back unless it talks to a terminal, so it gets one.
fn start() -> Option<(Child, File)> {
    let (mut master, mut slave) = (0, 0);
    // SAFETY: both numbers are written before they are used; no name wanted.
    if unsafe { openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), std::ptr::null()) } != 0 {
        return None;
    }
    // No program we start may hold our end open: `nettop` ends when it closes.
    // SAFETY: plain requests on the two new descriptors.
    unsafe {
        fcntl(master, F_SETFD, FD_CLOEXEC);
        fcntl(slave, F_SETFD, FD_CLOEXEC);
    }
    // SAFETY: two new descriptors that nobody else owns.
    let (ours, theirs) = unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) };
    // With an empty input it would ask for keys all the time, at full speed.
    let keys = theirs.try_clone().ok()?;
    let mut cmd = Command::new("nettop");
    cmd.args(["-P", "-L", "0", "-d", "-s", "1", "-x", "-J", "bytes_in,bytes_out"]).stdin(keys).stdout(theirs).stderr(Stdio::null());
    // SAFETY: two system calls that are allowed between fork and exec. They
    // make this its own terminal, so macOS hangs up on it when we are gone.
    unsafe {
        cmd.pre_exec(|| {
            if setsid() < 0 || ioctl(0, TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Some((cmd.spawn().ok()?, ours))
}

/// Hands over every second until `each` says no. `nettop` ends with it, also
/// when the app dies: then its terminal is gone.
fn watch(mut each: impl FnMut(Bytes) -> bool) {
    let Some((mut child, out)) = start() else { return };
    let mut block = String::new();
    let mut blocks = 0;
    for line in BufReader::new(out).lines() {
        let Ok(line) = line else { break };
        if line.contains(",bytes_in,bytes_out,") {
            // The first block counts from the start of each process.
            blocks += 1;
            let b = if blocks > 2 { monitor::parse_nettop(&block) } else { Bytes::new() };
            block.clear();
            if !each(b) {
                break;
            }
        } else {
            block.push_str(line.trim_end());
            block.push('\n');
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Bytes one balloon carries: the smallest round size that keeps the sky under
/// about 2 balloons a second.
pub fn balloon_size(rate: u64) -> u64 {
    [10 << 10, 100 << 10, 1 << 20, 10 << 20].into_iter().find(|u| rate / u <= 2).unwrap_or(100 << 20)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn known_bytes_are_counted_and_nettop_ends() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        const N: usize = 3 << 20;
        let send = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            let mut c = std::net::TcpStream::connect(at).unwrap();
            c.write_all(&vec![7u8; N]).unwrap();
            std::thread::sleep(Duration::from_millis(2500));
        });
        let get = std::thread::spawn(move || {
            let mut b = Vec::new();
            l.accept().unwrap().0.read_to_end(&mut b).unwrap();
            b.len()
        });
        let (me, t) = (std::process::id(), Instant::now());
        let cost = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            crate::sys::run("ps", &["-axo", "ppid=,time=,comm="], Duration::from_secs(5)).unwrap_or_default()
        });
        let (mut seen, mut secs) = ((0, 0), Vec::new());
        watch(|b| {
            if let Some((i, o)) = b.get(&me) {
                seen = (seen.0 + i, seen.1 + o);
            }
            secs.push(t.elapsed().as_secs_f64());
            // Long enough for the look at its cost, after 4 s.
            secs.len() < 6 || secs.len() < 9 && (seen.1 as usize) < N
        });
        send.join().unwrap();
        assert_eq!(get.join().unwrap(), N);
        // This process sent and received them.
        for n in [seen.0, seen.1] {
            assert!((n as f64 / N as f64 - 1.0).abs() < 0.03, "{seen:?} of {N}");
        }
        let line = cost.join().unwrap().lines().find(|l| l.trim_start().starts_with(&me.to_string()) && l.contains("nettop")).map(str::to_string).unwrap();
        assert!(line.contains(" 0:00."), "nettop is idle most of the time: {line}");
        // Every second comes when it is over, not in a heap later.
        assert!(secs.windows(2).skip(1).all(|w| (0.5..1.8).contains(&(w[1] - w[0]))), "{secs:?}");
    }

    /// As when the app quits or is killed: nobody stops `nettop` by hand.
    #[test]
    fn nettop_does_not_outlive_us() {
        let (mut child, ours) = start().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(child.try_wait().unwrap().is_none(), "it runs");
        drop(ours);
        let t = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if t.elapsed() > Duration::from_secs(4) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("still there");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn balloons_have_round_sizes() {
        assert_eq!(balloon_size(0), 10 << 10);
        assert_eq!(balloon_size(5 << 20), 10 << 20);
        assert_eq!(balloon_size(1 << 30), 100 << 20);
    }
}
