//! Live map of one process's memory: a square per block of pages, in address
//! order. Shows page states and sizes, never contents.

use super::*;
use egui::Rect;
use std::collections::HashMap;

const GLOW: Color32 = Color32::from_rgb(239, 159, 39);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Block {
    Quiet,
    Written,
    Away,
}

struct Cell {
    kind: Block,
    addr: u64,
    changed: Option<Instant>,
}

#[derive(Default)]
struct Inside {
    cells: Vec<Cell>,
    /// Bytes per cell.
    unit: u64,
    /// (resident, swapped, dirtied) per region at the last look, and when it changed.
    last: HashMap<u64, ([u32; 3], Option<Instant>)>,
    changed: usize,
    regions: usize,
    /// First look finished (it may have found nothing it may read).
    ready: bool,
}

/// Keeps the last look at one process; a thread takes a new one every second.
#[derive(Default)]
pub(super) struct MemMap {
    shared: Arc<Mutex<HashMap<u32, Inside>>>,
    busy: Arc<AtomicBool>,
    at: Option<Instant>,
}

/// Folds a process's regions into at most ~1800 cells of equal size.
fn build_cells(inn: &mut Inside, regs: &[sys::Region], now: Instant) {
    const PAGE: u64 = 16 << 10;
    let mut seen = HashMap::with_capacity(regs.len());
    let first = !inn.ready;
    inn.changed = 0;
    for r in regs {
        let sig = [r.resident, r.swapped, r.dirtied];
        let when = match inn.last.get(&r.addr) {
            Some((old, t)) if *old == sig => *t,
            _ if first => None,
            _ => {
                inn.changed += 1;
                Some(now)
            }
        };
        seen.insert(r.addr, (sig, when));
    }
    let pages: u64 = regs.iter().map(|r| (r.resident + r.swapped) as u64).sum();
    let per = (pages / 900).max(1).next_power_of_two();
    let mut cells = Vec::new();
    // Pages in the open cell: untouched, written, away.
    let (mut acc, mut addr, mut changed) = ([0u64; 3], 0, None::<Instant>);
    let mut close = |acc: &mut [u64; 3], addr: u64, changed: &mut Option<Instant>| {
        let kind = if acc[2] >= acc[0].max(acc[1]) { Block::Away } else if acc[1] > acc[0] { Block::Written } else { Block::Quiet };
        cells.push(Cell { kind, addr, changed: changed.take() });
        *acc = [0; 3];
    };
    for r in regs {
        let written = r.dirtied.min(r.resident) as u64;
        let mut left = [r.resident as u64 - written, written, r.swapped as u64];
        if left == [0; 3] {
            continue;
        }
        let when = seen.get(&r.addr).and_then(|s| s.1);
        while left.iter().sum::<u64>() > 0 {
            if acc == [0; 3] {
                addr = r.addr;
            }
            changed = changed.max(when);
            let mut room = per - acc.iter().sum::<u64>();
            for (a, l) in acc.iter_mut().zip(&mut left) {
                let t = room.min(*l);
                *a += t;
                *l -= t;
                room -= t;
            }
            if room == 0 {
                close(&mut acc, addr, &mut changed);
            }
        }
    }
    if acc != [0; 3] {
        close(&mut acc, addr, &mut changed);
    }
    inn.cells = cells;
    inn.unit = per * PAGE;
    inn.regions = regs.len();
    inn.last = seen;
    inn.ready = true;
}

impl MemMap {
    /// Every cell and how fresh its last change is, 1 to 0.
    pub fn cells(&self, pid: u32) -> Vec<(Block, f32)> {
        let s = self.shared.lock().unwrap();
        s.get(&pid).map_or_else(Vec::new, |i| i.cells.iter().map(|c| (c.kind, c.changed.map_or(0.0, |t| 1.0 - t.elapsed().as_secs_f32() / 3.0).max(0.0))).collect())
    }

    /// Bytes a cell stands for.
    pub fn unit(&self, pid: u32) -> u64 {
        self.shared.lock().unwrap().get(&pid).map_or(0, |i| i.unit)
    }

    /// Takes a new look when the last one is a second old.
    pub fn look(&mut self, pid: u32, live: bool) {
        if live && self.at.is_none_or(|t| t.elapsed() > Duration::from_millis(950)) && !self.busy.swap(true, Relaxed) {
            self.at = Some(Instant::now());
            let (sh, busy) = (Arc::clone(&self.shared), Arc::clone(&self.busy));
            std::thread::spawn(move || {
                let regs = sys::regions(pid);
                let mut s = sh.lock().unwrap();
                s.retain(|p, _| *p == pid);
                build_cells(s.entry(pid).or_default(), &regs, Instant::now());
                busy.store(false, Relaxed);
            });
        }
    }

    /// Memory of one process, block by block.
    pub fn show(&mut self, ui: &mut Ui, pid: u32, proc: Option<&Proc>, live: bool) {
        self.look(pid, live);
        let Some(proc) = proc else {
            muted(ui, "This process has quit.");
            return;
        };
        let sh = self.shared.lock().unwrap();
        let Some(inn) = sh.get(&pid).filter(|i| i.ready) else {
            ui.spinner();
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            return;
        };
        if inn.cells.is_empty() {
            ui.label(RichText::new("macOS only shows this for your own apps. This process belongs to the system or another user.").color(YELLOW));
            return;
        }
        ui.label(format!(
            "{} of its own · {:.0}% CPU · {} regions, {} grew or shrank in the last second · 1 square = {}, in address order, shared memory included",
            size(proc.mem),
            proc.cpu,
            inn.regions,
            inn.changed,
            size(inn.unit)
        ));
        let colors = |k: Block| match k {
            Block::Quiet => Color32::from_rgb(78, 84, 98),
            Block::Written => BLUE,
            Block::Away => PURPLE.gamma_multiply(0.7),
        };
        ui.horizontal_wrapped(|ui| {
            swatch(ui, colors(Block::Written), "written by the app");
            swatch(ui, colors(Block::Quiet), "unmodified (code, files)");
            swatch(ui, colors(Block::Away), "not in RAM");
            swatch(ui, GLOW, "region that just grew or shrank (fades over 5 s)");
        });
        ui.add_space(4.0);
        let room = Vec2::new(ui.available_width(), (ui.clip_rect().bottom() - ui.cursor().top() - 8.0).max(320.0));
        let n = inn.cells.len();
        // Largest square size that fits them all.
        let mut s = 22.0f32;
        while s > 6.0 && (n as f32 / (room.x / s).floor()).ceil() * s > room.y {
            s -= 0.5;
        }
        let cols = (room.x / s).floor().max(1.0) as usize;
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(room.x, n.div_ceil(cols) as f32 * s), egui::Sense::hover());
        let p = ui.painter_at(rect);
        for (i, cell) in inn.cells.iter().enumerate() {
            let at = rect.min + Vec2::new((i % cols) as f32 * s, (i / cols) as f32 * s);
            let glow = cell.changed.map_or(0.0, |t| 1.0 - t.elapsed().as_secs_f32() / 5.0).max(0.0);
            p.rect_filled(Rect::from_min_size(at, Vec2::splat(s - 1.5)), CornerRadius::same(2), colors(cell.kind).lerp_to_gamma(GLOW, glow));
        }
        let over = resp.hover_pos().map(|m| ((m.y - rect.top()) / s) as usize * cols + (((m.x - rect.left()) / s) as usize).min(cols - 1)).and_then(|i| inn.cells.get(i));
        if let Some(cell) = over {
            let k = match cell.kind {
                Block::Quiet => "unmodified",
                Block::Written => "written by the app",
                Block::Away => "not in RAM",
            };
            resp.on_hover_text_at_pointer(format!("{:#x}\n{}, mostly {k}", cell.addr, size(inn.unit)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_memory_folds_into_cells() {
        let regs = sys::regions(std::process::id());
        assert!(regs.len() > 20 && regs.windows(2).all(|w| w[0].addr < w[1].addr));
        let mut inn = Inside::default();
        build_cells(&mut inn, &regs, Instant::now());
        let pages: u64 = regs.iter().map(|r| (r.resident + r.swapped) as u64).sum();
        assert_eq!(inn.cells.len() as u64, (pages * (16 << 10)).div_ceil(inn.unit));
        assert!(inn.cells.iter().all(|c| c.changed.is_none()), "the first look has nothing to compare with");
        // Touch 32 MB: the next look sees it.
        let v = std::hint::black_box(vec![1u8; 32 << 20]);
        build_cells(&mut inn, &sys::regions(std::process::id()), Instant::now());
        assert!(inn.changed > 0 && inn.cells.iter().any(|c| c.changed.is_some()));
        drop(v);
    }
}
