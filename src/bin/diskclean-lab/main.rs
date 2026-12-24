//! `diskclean-lab`: the program watched by the Pointers view. It prints the
//! address of its control block, takes one-line commands on stdin (`scene N`,
//! `delay MS`, `pause`, `play`, `step`) and ends when stdin closes.
//!
//! install.sh signs it with `get-task-allow`, which lets other programs of the
//! same user read its memory. Normal apps do not have that.

mod engine;
// The descriptions are for the reader.
#[allow(dead_code)]
#[path = "../../lab.rs"]
mod lab;

use lab::{Control, FREED, MAGIC, SCENES, VARS};
use std::cell::Cell;
use std::io::BufRead;
use std::sync::mpsc::{channel, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

fn main() {
    let c = Box::into_raw(Box::new(Control { magic: MAGIC, scene: 0, line: 0, steps: 0, vars: [0; VARS], freed: [[0; 2]; FREED] }));
    println!("{:#x}", c as u64);
    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
        std::process::exit(0);
    });

    let scene = Cell::new(0usize);
    let (mut delay, mut paused, mut spin) = (Duration::from_millis(500), true, 0u32);
    let mut pace = || {
        let start = Instant::now();
        loop {
            let msg = if paused {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else if delay.is_zero() {
                spin = spin.wrapping_add(1);
                if spin % 4096 != 0 {
                    return true;
                }
                rx.try_recv().map_err(|e| if e == TryRecvError::Empty { RecvTimeoutError::Timeout } else { RecvTimeoutError::Disconnected })
            } else {
                rx.recv_timeout(delay.saturating_sub(start.elapsed()))
            };
            let msg = match msg {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => return true,
                Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
            };
            let (cmd, arg) = msg.split_once(' ').unwrap_or((&msg, ""));
            match cmd {
                "pause" => paused = true,
                "play" => paused = false,
                "step" if paused => return true,
                "delay" => delay = Duration::from_millis(arg.parse().unwrap_or(500)),
                "scene" => {
                    scene.set(arg.parse::<usize>().unwrap_or(0).min(SCENES.len() - 1));
                    return false;
                }
                _ => {}
            }
        }
    };
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64);
    let mut l = engine::Lab::new(c, seed, &mut pace);
    loop {
        l.run(scene.get());
    }
}
