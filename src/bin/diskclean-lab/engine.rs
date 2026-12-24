//! The scenes: small data structures built with real malloc blocks and raw
//! pointers. Every pointer write is one step, so it can be watched from outside.

use crate::lab::*;

extern "C" {
    fn calloc(n: usize, size: usize) -> *mut u8;
    fn free(p: *mut u8);
}

/// The scene was asked to end.
pub struct Stop;
type Run = Result<(), Stop>;

pub struct Lab<'a> {
    c: *mut Control,
    /// Waits for the next step; false ends the scene.
    pace: &'a mut dyn FnMut() -> bool,
    rng: u64,
    /// Blocks to free when the scene ends.
    live: Vec<u64>,
    freed_at: usize,
}

fn rd(addr: u64) -> u64 {
    // SAFETY: every caller passes a word of the control block or of a block from `alloc`.
    unsafe { (addr as *const u64).read_volatile() }
}

fn wr(addr: u64, v: u64) {
    // SAFETY: as for `rd`.
    unsafe { (addr as *mut u64).write_volatile(v) }
}

impl<'a> Lab<'a> {
    /// `c` must stay valid and be written by nobody else while the lab exists.
    pub fn new(c: *mut Control, seed: u64, pace: &'a mut dyn FnMut() -> bool) -> Self {
        Lab { c, pace, rng: seed | 1, live: Vec::new(), freed_at: 0 }
    }

    /// Runs a scene over and over until `pace` returns false.
    pub fn run(&mut self, scene: usize) {
        self.put(std::mem::offset_of!(Control, scene), scene as u64);
        let _ = match scene {
            0 => self.list(),
            1 => self.tree(),
            2 => self.array(),
            3 => self.table(),
            _ => self.reuse(),
        };
        for i in 0..VARS {
            self.set(i, 0);
        }
        for a in std::mem::take(&mut self.live) {
            // SAFETY: `live` holds blocks from calloc that were not freed yet.
            unsafe { free(a as *mut u8) };
        }
        for i in 0..FREED {
            wr(self.freed(i), 0);
        }
    }

    fn put(&self, offset: usize, v: u64) {
        wr(self.c as u64 + offset as u64, v);
    }
    /// Address of a variable.
    fn at(&self, i: usize) -> u64 {
        (self.c as usize + std::mem::offset_of!(Control, vars) + i * 8) as u64
    }
    fn get(&self, i: usize) -> u64 {
        rd(self.at(i))
    }
    fn set(&self, i: usize, v: u64) {
        wr(self.at(i), v);
    }
    fn freed(&self, i: usize) -> u64 {
        (self.c as usize + std::mem::offset_of!(Control, freed) + i * 16) as u64
    }

    fn step(&mut self, line: usize) -> Run {
        self.put(std::mem::offset_of!(Control, line), line as u64);
        let steps = self.c as u64 + std::mem::offset_of!(Control, steps) as u64;
        wr(steps, rd(steps) + 1);
        if (self.pace)() { Ok(()) } else { Err(Stop) }
    }

    fn rand(&mut self, n: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng % n
    }

    /// A value 10..99 not in `used`.
    fn fresh(&mut self, used: &mut Vec<u64>) -> u64 {
        loop {
            let v = 10 + self.rand(90);
            if !used.contains(&v) {
                used.push(v);
                return v;
            }
        }
    }

    fn alloc(&mut self, words: usize) -> u64 {
        // SAFETY: plain allocation, checked below.
        let a = unsafe { calloc(words, 8) } as u64;
        assert!(a != 0, "out of memory");
        self.own(a);
        a
    }

    fn own(&mut self, a: u64) {
        self.live.push(a);
        for i in 0..FREED {
            if rd(self.freed(i)) == a {
                wr(self.freed(i), 0);
            }
        }
    }

    fn release(&mut self, a: u64, words: usize) {
        let i = self.live.iter().position(|x| *x == a).expect("freed twice");
        self.live.swap_remove(i);
        // Written down first: a reader never takes the block for a live one.
        let slot = self.freed(self.freed_at);
        self.freed_at = (self.freed_at + 1) % FREED;
        wr(slot + 8, words as u64 * 8);
        wr(slot, a);
        // SAFETY: it came from calloc and was still in `live`.
        unsafe { free(a as *mut u8) };
    }

    fn list(&mut self) -> Run {
        const HEAD: usize = 0;
        const PREV: usize = 1;
        const CUR: usize = 2;
        const NEXT: usize = 3;
        const NEW: usize = 4;
        let mut n = 0;
        loop {
            while n < 7 {
                let a = self.alloc(2);
                self.set(NEW, a);
                self.step(1)?;
                let v = 10 + self.rand(90);
                wr(a, v);
                self.step(2)?;
                wr(a + 8, self.get(HEAD));
                self.step(3)?;
                self.set(HEAD, a);
                self.step(4)?;
                self.set(NEW, 0);
                self.step(5)?;
                n += 1;
            }
            self.set(CUR, self.get(HEAD));
            self.step(7)?;
            while self.get(CUR) != 0 {
                self.set(NEXT, rd(self.get(CUR) + 8));
                self.step(8)?;
                wr(self.get(CUR) + 8, self.get(PREV));
                self.step(9)?;
                self.set(PREV, self.get(CUR));
                self.step(10)?;
                self.set(CUR, self.get(NEXT));
                self.step(11)?;
            }
            self.set(HEAD, self.get(PREV));
            self.step(12)?;
            self.set(PREV, 0);
            self.step(13)?;
            for _ in 0..3 {
                self.set(CUR, self.get(HEAD));
                self.step(15)?;
                for _ in 0..1 + self.rand(n - 1) {
                    self.set(PREV, self.get(CUR));
                    self.step(16)?;
                    self.set(CUR, rd(self.get(CUR) + 8));
                    self.step(17)?;
                }
                wr(self.get(PREV) + 8, rd(self.get(CUR) + 8));
                self.step(18)?;
                self.release(self.get(CUR), 2);
                self.step(19)?;
                self.set(CUR, 0);
                self.set(PREV, 0);
                self.step(20)?;
                n -= 1;
            }
        }
    }

    fn tree(&mut self) -> Run {
        const ROOT: usize = 0;
        const CUR: usize = 1;
        const NEW: usize = 2;
        const TOP: usize = 3;
        const UP: usize = 4;
        const LEFT: u64 = 8;
        const RIGHT: u64 = 16;
        fn height(a: u64) -> i32 {
            if a == 0 { 0 } else { 1 + height(rd(a + LEFT)).max(height(rd(a + RIGHT))) }
        }
        fn lean(a: u64) -> i32 {
            height(rd(a + LEFT)) - height(rd(a + RIGHT))
        }
        /// The link to the deepest node with one side two levels deeper.
        fn uneven(link: u64) -> Option<u64> {
            let a = rd(link);
            if a == 0 {
                return None;
            }
            uneven(a + LEFT).or_else(|| uneven(a + RIGHT)).or_else(|| (lean(a).abs() > 1).then_some(link))
        }
        loop {
            let mut used = Vec::new();
            // Rising values first: they force rotations.
            let base = 10 + self.rand(20);
            for i in 0..11 {
                let v = if i < 5 { base + i * 9 } else { self.fresh(&mut used) };
                used.push(v);
                let a = self.alloc(3);
                self.set(NEW, a);
                self.step(1)?;
                wr(a, v);
                self.step(2)?;
                if self.get(ROOT) == 0 {
                    self.set(ROOT, a);
                    self.step(6)?;
                } else {
                    self.set(CUR, self.get(ROOT));
                    self.step(3)?;
                    loop {
                        let cur = self.get(CUR);
                        let link = cur + if v < rd(cur) { LEFT } else { RIGHT };
                        if rd(link) == 0 {
                            wr(link, a);
                            self.step(5)?;
                            break;
                        }
                        self.set(CUR, rd(link));
                        self.step(4)?;
                    }
                }
                self.set(CUR, 0);
                self.set(NEW, 0);
                self.step(7)?;
                while let Some(link) = uneven(self.at(ROOT)) {
                    let top = rd(link);
                    let (deep, sign) = if lean(top) > 0 { (LEFT, 1) } else { (RIGHT, -1) };
                    // Zigzag: first turn the child the other way.
                    if lean(rd(top + deep)) * sign < 0 {
                        self.rotate(top + deep, LEFT + RIGHT - deep, TOP, UP)?;
                    }
                    self.rotate(link, deep, TOP, UP)?;
                }
            }
            while self.get(ROOT) != 0 {
                let mut link = self.at(ROOT);
                loop {
                    let a = rd(link);
                    let kids = [rd(a + LEFT), rd(a + RIGHT)];
                    link = match kids {
                        [0, 0] => break,
                        [0, _] => a + RIGHT,
                        [_, 0] => a + LEFT,
                        _ => a + LEFT + 8 * self.rand(2),
                    };
                }
                self.set(CUR, rd(link));
                self.step(16)?;
                wr(link, 0);
                self.step(17)?;
                self.release(self.get(CUR), 3);
                self.step(18)?;
                self.set(CUR, 0);
                self.step(19)?;
            }
        }
    }

    /// Lifts the child at offset `deep` of the node behind `link` above it.
    fn rotate(&mut self, link: u64, deep: u64, top: usize, up: usize) -> Run {
        let inner = 8 + 16 - deep;
        self.set(top, rd(link));
        self.step(9)?;
        self.set(up, rd(self.get(top) + deep));
        self.step(10)?;
        wr(self.get(top) + deep, rd(self.get(up) + inner));
        self.step(11)?;
        wr(self.get(up) + inner, self.get(top));
        self.step(12)?;
        wr(link, self.get(up));
        self.step(13)?;
        self.set(top, 0);
        self.set(up, 0);
        self.step(14)
    }

    fn array(&mut self) -> Run {
        const ITEMS: usize = 0;
        const LEN: usize = 1;
        const CAP: usize = 2;
        const BIGGER: usize = 3;
        const NEW_CAP: usize = 4;
        const P: usize = 5;
        loop {
            let a = self.alloc(4);
            self.set(CAP, 4);
            self.set(ITEMS, a);
            self.step(1)?;
            for i in 0..32 {
                let (len, cap) = (self.get(LEN), self.get(CAP));
                if len == cap {
                    let b = self.alloc(cap as usize * 2);
                    self.set(NEW_CAP, cap * 2);
                    self.set(BIGGER, b);
                    self.step(8)?;
                    for k in 0..len {
                        wr(b + k * 8, rd(self.get(ITEMS) + k * 8));
                        self.step(9)?;
                    }
                    self.release(self.get(ITEMS), cap as usize);
                    self.step(10)?;
                    self.set(ITEMS, b);
                    self.set(CAP, cap * 2);
                    self.step(11)?;
                    self.set(BIGGER, 0);
                    self.set(NEW_CAP, 0);
                    self.step(12)?;
                }
                let v = 10 + self.rand(90);
                wr(self.get(ITEMS) + self.get(LEN) * 8, v);
                self.step(3)?;
                self.set(LEN, len + 1);
                self.step(4)?;
                // Taken again a while after each move, so it dangles for a bit.
                if matches!(i, 1 | 6 | 11 | 20) {
                    self.set(P, self.get(ITEMS) + 8);
                    self.step(6)?;
                }
            }
            self.set(P, 0);
            self.step(14)?;
            self.release(self.get(ITEMS), self.get(CAP) as usize);
            self.step(15)?;
            for i in [ITEMS, LEN, CAP] {
                self.set(i, 0);
            }
            self.step(16)?;
        }
    }

    fn table(&mut self) -> Run {
        const TABLE: usize = 0;
        const N: usize = 1;
        const BIGGER: usize = 2;
        const NEW_N: usize = 3;
        const E: usize = 4;
        loop {
            let a = self.alloc(4);
            self.set(N, 4);
            self.set(TABLE, a);
            self.step(1)?;
            let mut used = Vec::new();
            for count in 0..14 {
                let n = self.get(N);
                if count > n {
                    let b = self.alloc(n as usize * 2);
                    self.set(NEW_N, n * 2);
                    self.set(BIGGER, b);
                    self.step(9)?;
                    for i in 0..n {
                        let from = self.get(TABLE) + i * 8;
                        while rd(from) != 0 {
                            self.set(E, rd(from));
                            self.step(10)?;
                            let e = self.get(E);
                            wr(from, rd(e + 8));
                            self.step(11)?;
                            let to = b + rd(e) % (n * 2) * 8;
                            wr(e + 8, rd(to));
                            self.step(12)?;
                            wr(to, e);
                            self.step(13)?;
                        }
                    }
                    self.release(self.get(TABLE), n as usize);
                    self.step(14)?;
                    self.set(TABLE, b);
                    self.set(N, n * 2);
                    self.step(15)?;
                    for i in [BIGGER, NEW_N, E] {
                        self.set(i, 0);
                    }
                    self.step(16)?;
                }
                let e = self.alloc(2);
                self.set(E, e);
                self.step(3)?;
                let n = self.get(N);
                // At most 3 to a bucket, so a chain fits on screen.
                let key = loop {
                    let k = self.fresh(&mut used);
                    if used.iter().filter(|u| *u % n == k % n).count() <= 3 {
                        break k;
                    }
                    used.pop();
                };
                wr(e, key);
                self.step(4)?;
                let slot = self.get(TABLE) + key % self.get(N) * 8;
                wr(e + 8, rd(slot));
                self.step(5)?;
                wr(slot, e);
                self.step(6)?;
                self.set(E, 0);
                self.step(7)?;
            }
            for i in 0..self.get(N) {
                let slot = self.get(TABLE) + i * 8;
                while rd(slot) != 0 {
                    self.set(E, rd(slot));
                    self.step(18)?;
                    wr(slot, rd(self.get(E) + 8));
                    self.step(19)?;
                    self.release(self.get(E), 2);
                    self.step(20)?;
                }
            }
            let (t, n) = (self.get(TABLE), self.get(N) as usize);
            for i in [E, TABLE, N] {
                self.set(i, 0);
            }
            self.release(t, n);
            self.step(21)?;
        }
    }

    fn reuse(&mut self) -> Run {
        const ME: usize = 0;
        const SAVED: usize = 1;
        const BOSS: usize = 2;
        const RESULT: usize = 3;
        loop {
            let me = self.alloc(2);
            self.set(ME, me);
            self.step(1)?;
            wr(me, 1007);
            self.step(2)?;
            wr(me + 8, 0);
            self.step(3)?;
            self.set(SAVED, me);
            self.step(4)?;
            self.release(me, 2);
            self.step(6)?;
            self.set(ME, 0);
            self.step(7)?;
            let boss = self.alloc_at(me);
            self.set(BOSS, boss);
            self.step(9)?;
            wr(boss, 1);
            self.step(10)?;
            wr(boss + 8, 1);
            self.step(11)?;
            self.set(RESULT, rd(self.get(SAVED) + 8));
            self.step(13)?;
            self.set(SAVED, 0);
            self.step(15)?;
            self.set(BOSS, 0);
            self.set(RESULT, 0);
            self.release(boss, 2);
            self.step(16)?;
        }
    }

    /// Asks the allocator until it hands out `want` again, as a busy program
    /// would sooner or later. Gives up after a while and takes what it gets.
    fn alloc_at(&mut self, want: u64) -> u64 {
        let mut spare = Vec::new();
        let mut got = 0;
        for _ in 0..20_000 {
            // SAFETY: plain allocation; the ones not wanted are freed below.
            got = unsafe { calloc(2, 8) } as u64;
            if got == want {
                break;
            }
            spare.push(got);
        }
        if got != want {
            got = spare.pop().expect("tried at least once");
        }
        for a in spare {
            // SAFETY: from calloc above, used by nobody.
            unsafe { free(a as *mut u8) };
        }
        self.own(got);
        got
    }
}
