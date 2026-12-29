//! Tells what an action did apart from what was moving anyway. A game menu over drifting clouds never sits still,
//! so "wait until nothing moves" is the wrong question there; "wait until it moves like it did before" is the right one.
use crate::util::Rect;
use std::collections::VecDeque;
use std::sync::Arc;

/// The screen as a grid of squares, each with its own idea of what is normal.
pub const COLS: usize = 32;
pub const ROWS: usize = 18;
const N: usize = COLS * ROWS;

/// A small grey picture of the screen: one dot for every `step` pixels.
#[derive(Clone)]
pub struct Shot {
    pub w: usize,
    pub h: usize,
    pub dots: Arc<Vec<u8>>,
    /// The row of tabs of a browser in finer detail, to see the little loading wheel turn. Empty when there is none.
    pub strip: Arc<Vec<u8>>,
    pub strip_w: usize,
}

/// What has become of the last action.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Effect {
    None,
    /// Only what was clicked looks different: pressed, highlighted, ticked.
    Touch,
    /// Something little elsewhere: a counter, a word.
    Small,
    Big,
}

struct Beat {
    at: u64,
    /// Which squares changed more than they normally do.
    on: [u64; 9],
    /// Dots that changed though they normally keep still, counted for each little cell. None at all when it was a lot.
    faint: Vec<(u16, u16)>,
    count: u32,
    sum: f32,
}

#[derive(Default)]
pub struct Motion {
    ring: VecDeque<(u64, Shot)>,
    base: Option<Shot>,
    /// How much each square normally changes from one picture to the next, and over a longer while.
    pulse: Vec<f32>,
    drift: Vec<f32>,
    beats: VecDeque<Beat>,
    /// When something last moved that does not normally do so.
    loud: u64,
    /// Which dots move all by themselves.
    moves: Vec<bool>,
    /// When and where something small last changed in the row of tabs. A loading wheel turns on the spot.
    wheel: VecDeque<(u64, usize, usize)>,
    /// Squares that count. The rest is outside the window being watched, or is our own overlay.
    seen: Vec<bool>,
    crop: Crop,
    begun: u64,
    /// Something moves here all by itself, in this many squares and about this much from one picture to the next.
    lively: bool,
    many: u32,
    flow: f32,
    /// The things clicked last, in squares: left, top, right, bottom. They light up without that meaning anything.
    touched: VecDeque<[usize; 4]>,
}

const GAP: u64 = 40;

/// Cells are this many dots wide and high. A loading wheel fits into two by two of them.
const CELL: usize = 8;

type Crop = Option<[usize; 4]>;

/// The part of each square that differs between two pictures.
/// Only dots inside `crop` (left, top, right, bottom) count: around a window there may be a moving wallpaper.
fn parts(a: &Shot, b: &Shot, crop: Crop) -> Vec<f32> {
    let mut n = vec![0u32; N];
    if a.w != b.w || a.h != b.h {
        return vec![1.0; N];
    }
    if Arc::ptr_eq(&a.dots, &b.dots) {
        return vec![0.0; N];
    }
    let col: Vec<usize> = (0..a.w).map(|x| x * COLS / a.w).collect();
    let [l, top, right, bottom] = crop.map(|c| [c[0].min(a.w), c[1], c[2].min(a.w), c[3].min(a.h)]).unwrap_or([0, 0, a.w, a.h]);
    if l >= right {
        return vec![0.0; N];
    }
    for y in top..bottom {
        let row = (y * ROWS / a.h) * COLS;
        let r = y * a.w + l..y * a.w + right;
        let (p, q) = (&a.dots[r.clone()], &b.dots[r]);
        if p == q {
            continue;
        }
        for x in 0..right - l {
            n[row + col[l + x]] += (p[x].abs_diff(q[x]) > 11) as u32;
        }
    }
    let each = (a.w * a.h) as f32 / N as f32;
    n.into_iter().map(|c| c as f32 / each).collect()
}

/// A square and the four next to it.
fn near(i: usize) -> impl Iterator<Item = usize> {
    let (c, r) = (i % COLS, i / COLS);
    [Some(i), (c > 0).then(|| i - 1), (c + 1 < COLS).then_some(i + 1), (r > 0).then(|| i - COLS), (r + 1 < ROWS).then_some(i + COLS)].into_iter().flatten()
}

/// One dot of the small picture stands for this many pixels, each way.
fn step(w: u32) -> usize {
    ((w as f32 / 512.0).round() as usize).max(1)
}

/// Shrink a full picture to its grey dots.
///
/// # Safety
/// `p` has to point to `h` rows of `pitch` bytes, with at least `w` pixels of four bytes in each.
pub unsafe fn thin(p: *const u8, pitch: usize, w: usize, h: usize, tabs: Option<Rect>) -> Shot {
    let grey = |x: usize, y: usize| {
        let q = p.add(y * pitch + x * 4);
        ((*q as u32 + 2 * *q.add(1) as u32 + *q.add(2) as u32) / 4) as u8
    };
    let s = step(w as u32);
    let (sw, sh) = (w / s, h / s);
    let mut dots = Vec::with_capacity(sw * sh);
    for y in 0..sh {
        // Four looks at each patch, so that thin and small things do not slip through.
        let (a, b) = (s / 4, (s * 3 / 4).min(s - 1));
        dots.extend((0..sw).map(|x| ((grey(x * s + a, y * s + a) as u32 + grey(x * s + b, y * s + a) as u32 + grey(x * s + a, y * s + b) as u32 + grey(x * s + b, y * s + b) as u32) / 4) as u8));
    }
    let (mut strip, mut strip_w) = (vec![], 0);
    if let Some(r) = tabs {
        let (l, t) = (r.x.max(0.0) as usize, r.y.max(0.0) as usize);
        let (rr, b) = ((r.right().max(0.0) as usize).min(w), (r.bottom().max(0.0) as usize).min(h));
        strip_w = rr.saturating_sub(l).div_ceil(2);
        for y in (t..b).step_by(2) {
            strip.extend((l..rr).step_by(2).map(|x| grey(x, y)));
        }
    }
    Shot { w: sw, h: sh, dots: Arc::new(dots), strip: Arc::new(strip), strip_w }
}

impl Motion {
    /// Begin afresh. Until proven otherwise the screen counts as moving.
    pub fn start(&mut self, t: u64) {
        self.loud = t;
    }

    /// Only this part of the screen matters, and nothing under these spots.
    pub fn mask(&mut self, w: f32, h: f32, watch: Option<Rect>, own: &[Rect]) {
        let (cw, ch) = (w / COLS as f32, h / ROWS as f32);
        self.seen = (0..N)
            .map(|i| {
                let (x, y) = (((i % COLS) as f32 + 0.5) * cw, ((i / COLS) as f32 + 0.5) * ch);
                watch.is_none_or(|r| r.grow(cw, ch).has(x, y)) && !own.iter().any(|o| o.has(x, y))
            })
            .collect();
        // The outermost dots are half window, half whatever is behind it, and corners are round.
        self.crop = watch.map(|r| {
            let s = (w / 512.0).round().max(1.0);
            [((r.x.max(0.0) / s).ceil() + 1.0) as usize, ((r.y.max(0.0) / s).ceil() + 1.0) as usize, ((r.right().max(0.0) / s) as usize).saturating_sub(1), ((r.bottom().max(0.0) / s) as usize).saturating_sub(1)]
        });
    }

    pub fn crop(&self) -> [usize; 4] {
        self.crop.unwrap_or([0, 0, 1 << 20, 1 << 20])
    }

    pub fn seen(&self) -> Vec<u8> {
        self.seen.iter().map(|s| *s as u8).collect()
    }

    fn sees(&self, i: usize) -> bool {
        self.seen.get(i).copied().unwrap_or(true)
    }
    fn normal(v: &[f32], i: usize) -> f32 {
        v.get(i).copied().unwrap_or(0.0)
    }

    /// A new look at the screen, at `t` milliseconds.
    pub fn feed(&mut self, t: u64, s: Shot) {
        let Some(old) = self.ring.iter().rev().find(|(at, _)| t.saturating_sub(*at) >= GAP).map(|x| x.1.clone()) else {
            if self.ring.is_empty() {
                self.ring.push_back((t, s));
            }
            return;
        };
        let p = parts(&old, &s, self.crop);
        let mut b = Beat { at: t, on: [0; 9], faint: self.faint(&old, &s), count: 0, sum: 0.0 };
        let mut much = false;
        for (i, v) in p.iter().enumerate() {
            let mut usual = Self::normal(&self.pulse, i);
            // What drifts by itself drifts on, into squares where it had not been before.
            if *v > usual * 2.1 + 0.01 && self.lively {
                let next = near(i).map(|k| Self::normal(&self.pulse, k)).fold(0.0, f32::max);
                if next > usual && *v <= next * 1.6 + 0.02 {
                    usual = next;
                    self.pulse[i] = next;
                    self.drift[i] = self.drift[i].max(near(i).map(|k| self.drift[k]).fold(0.0, f32::max));
                }
            }
            if self.sees(i) && *v > usual * 2.1 + if usual > 0.0 { 0.02 } else { 0.01 } {
                b.on[i / 64] |= 1 << (i % 64);
                b.count += 1;
                much |= *v > 0.1;
            }
            b.sum += if self.sees(i) { *v } else { 0.0 };
        }
        // A blinking caret or a clock tick is not "the screen is still changing".
        // Where a lot moves by itself, a few squares more now and then are part of it.
        if if self.lively { b.count >= 4 + self.many / 24 || much && b.count >= 2 + self.many / 48 } else { b.count >= 2 || much } {
            self.loud = t;
        }
        if let Some((x, y)) = turned(&old, &s) {
            self.wheel.push_back((t, x, y));
        }
        while self.wheel.front().is_some_and(|x| t - x.0 > 450) {
            self.wheel.pop_front();
        }
        self.beats.push_back(b);
        while self.beats.front().is_some_and(|x| t - x.at > 1000) {
            self.beats.pop_front();
        }
        self.ring.push_back((t, s));
        while self.ring.front().is_some_and(|x| t - x.0 > 1100) {
            self.ring.pop_front();
        }
    }

    /// The cells in which something changed that does not move by itself.
    fn faint(&self, a: &Shot, b: &Shot) -> Vec<(u16, u16)> {
        if a.w != b.w || a.h != b.h || Arc::ptr_eq(&a.dots, &b.dots) {
            return vec![];
        }
        let [l, top, right, bottom] = self.crop();
        let (right, bottom, wide) = (right.min(a.w), bottom.min(a.h), a.w.div_ceil(CELL));
        let mut n = vec![0u16; wide * a.h.div_ceil(CELL)];
        let mut all = 0;
        for y in top..bottom {
            let r = y * a.w + l.min(right)..y * a.w + right;
            if a.dots[r.clone()] == b.dots[r.clone()] {
                continue;
            }
            for i in r {
                if a.dots[i].abs_diff(b.dots[i]) > 11 && !self.moves.get(i).copied().unwrap_or(false) {
                    n[y / CELL * wide + (i % a.w) / CELL] += 1;
                    all += 1;
                }
            }
        }
        if all > 1500 { vec![] } else { n.into_iter().enumerate().filter(|x| x.1 > 0).map(|(i, n)| (i as u16, n)).collect() }
    }

    /// An action is about to happen: remember how things look, and how they move by themselves.
    pub fn begin(&mut self, t: u64) {
        self.base = self.ring.back().map(|x| x.1.clone());
        // Right after another action the screen shows the effect of that one, not what is normal.
        if t.saturating_sub(self.begun) > 700 || self.pulse.is_empty() {
            self.learn();
        }
        self.begun = t;
    }

    fn learn(&mut self) {
        (self.pulse, self.drift, self.lively, self.many, self.flow) = (vec![0.0; N], vec![0.0; N], false, 0, 0.0);
        self.moves.clear();
        let mut v: Vec<&Shot> = self.ring.iter().map(|x| &x.1).collect();
        if v.len() < 6 {
            return;
        }
        let mut steps: Vec<Vec<f32>> = v.windows(2).map(|w| parts(w[0], w[1], self.crop)).collect();
        // Before a jump to something else there was another scene, which says nothing about this one.
        let sums: Vec<f32> = steps.iter().map(|s| s.iter().sum()).collect();
        let mut late = sums[sums.len().saturating_sub(5)..].to_vec();
        late.sort_by(f32::total_cmp);
        let jump = late[late.len() / 2] * 4.0 + 6.0;
        if let Some(c) = sums.iter().rposition(|s| *s > jump) {
            steps.drain(..=c);
            v.drain(..=c);
            if v.len() < 6 {
                return;
            }
        }
        let (last, half) = (v[v.len() - 1], steps.len() / 2);
        let long: Vec<Vec<f32>> = v.iter().step_by(2).map(|s| parts(s, last, self.crop)).collect();
        // Something that popped up once is news; something that moves again and again is normal. It has to go on until
        // now, though: a second ago there may have been another page here. It may have come from the square next
        // door, so count those as well.
        let on = |s: &[Vec<f32>], i: usize, part: usize| s.iter().filter(|s| near(i).any(|k| s[k] > 0.004)).count() * part >= s.len();
        let most = |s: &[Vec<f32>], i: usize| s.iter().map(|s| s[i]).fold(0.0, f32::max);
        for i in 0..N {
            if on(&steps, i, 2) && on(&steps[half..], i, 3) {
                // Much more of it earlier on was something else.
                self.pulse[i] = most(&steps[half..], i).max(most(&steps[..half], i).min(most(&steps[half..], i) * 1.5));
                let late = most(&long[long.len() / 2..], i);
                self.drift[i] = late.max(most(&long, i).min(late * 2.0));
            }
        }
        // Drifting things wander into the squares next to them.
        for v in [&mut self.pulse, &mut self.drift] {
            let o = v.clone();
            for (i, x) in v.iter_mut().enumerate() {
                *x = near(i).map(|k| o[k]).fold(0.0, f32::max);
            }
        }
        // Each dot that has moved in a square that keeps moving, and those right around it.
        let (w, h) = (last.w, last.h);
        let mut moved = vec![false; w * h];
        for p in v.windows(2).filter(|p| p[0].dots.len() == p[1].dots.len() && p[0].dots.len() == w * h && !Arc::ptr_eq(&p[0].dots, &p[1].dots)) {
            moved.iter_mut().zip(p[0].dots.iter().zip(p[1].dots.iter())).for_each(|(m, (a, b))| *m |= a.abs_diff(*b) > 11);
        }
        self.moves = vec![false; w * h];
        for i in moved.iter().enumerate().filter(|m| *m.1).map(|m| m.0) {
            if self.pulse[i / w * ROWS / h * COLS + i % w * COLS / w] == 0.0 {
                continue;
            }
            for y in (i / w).saturating_sub(2)..(i / w + 3).min(h) {
                let x = i % w;
                self.moves[y * w + x.saturating_sub(2)..y * w + (x + 3).min(w)].fill(true);
            }
        }
        self.many = self.pulse.iter().filter(|p| **p > 0.004).count() as u32;
        self.lively = self.many >= 12;
        let sums = steps[half..].iter().map(|s| s.iter().enumerate().filter(|(i, _)| self.sees(*i)).map(|x| x.1).sum::<f32>());
        self.flow = sums.sum::<f32>() / (steps.len() - half) as f32;
    }

    /// This is about to be clicked. `w` and `h` are the size of the screen.
    pub fn touch(&mut self, w: f32, h: f32, r: Rect) {
        let at = |v: f32, all: f32, n: usize| ((v / all * n as f32).max(0.0) as usize).min(n - 1);
        // A click into the middle of a big picture is not a click on a button.
        let r = if r.w * r.h > w * h * 0.12 { Rect::new(r.cx(), r.cy(), 1.0, 1.0) } else { r };
        self.touched.push_back([at(r.x - 6.0, w, COLS), at(r.y - 6.0, h, ROWS), at(r.right() + 6.0, w, COLS), at(r.bottom() + 6.0, h, ROWS)]);
        if self.touched.len() > 2 {
            self.touched.pop_front();
        }
    }

    /// Is all of this in or right around what was clicked? For a spot without a known size, one row of squares.
    fn on_touched(&self, v: &[usize]) -> bool {
        v.iter().all(|i| {
            let (c, r) = (i % COLS, i / COLS);
            self.touched.iter().any(|t| {
                let dot = t[2] - t[0] <= 1 && t[3] - t[1] <= 1;
                let (dx, dy) = if dot { (4, 0) } else { (0, 0) };
                c + dx >= t[0] && c <= t[2] + dx && r + dy >= t[1] && r <= t[3] + dy
            })
        })
    }

    pub fn dots(&self) -> Vec<u8> {
        self.ring.back().map(|s| s.1.dots.to_vec()).unwrap_or_default()
    }

    /// Does anything move here all by itself?
    pub fn lively(&self) -> bool {
        self.lively
    }

    /// Something little that was not there before the action keeps turning in one place: a loading wheel in the page.
    pub fn spinning(&self, t: u64) -> bool {
        // A caret blinks twice a second at most. A wheel turns with nearly every picture, or takes ten steps a second.
        self.keeps_on(t, 135, 4, 75) || self.keeps_on(t, 190, 4, 70) || self.keeps_on(t, 450, 8, 45)
    }

    /// Does something change in this many of the last pictures, always within the same small spot, with peace around it?
    fn keeps_on(&self, t: u64, ms: u64, least: usize, percent: usize) -> bool {
        let v: Vec<&Beat> = self.beats.iter().filter(|b| t.saturating_sub(b.at) <= ms).collect();
        let Some(wide) = self.ring.back().map(|s| s.1.w.div_ceil(CELL)).filter(|_| v.len() >= least) else { return false };
        // How much changed in a block of cells, in one picture.
        let sum = |b: &Beat, c: isize, r: isize, n: isize| -> u32 {
            let inside = |i: usize| (c..c + n).contains(&((i % wide) as isize)) && (r..r + n).contains(&((i / wide) as isize));
            b.faint.iter().filter(|f| inside(f.0 as usize)).map(|f| f.1 as u32).sum()
        };
        let recent: Vec<&&Beat> = v.iter().filter(|b| t.saturating_sub(b.at) <= 125).collect();
        let mut tried = vec![];
        for f in recent.iter().filter(|b| b.faint.len() <= 40).flat_map(|b| b.faint.iter()) {
            let (x, y) = (f.0 as isize % wide as isize, f.0 as isize / wide as isize);
            for at in [(x, y), (x - 1, y), (x, y - 1), (x - 1, y - 1)] {
                if tried.contains(&at) {
                    continue;
                }
                tried.push(at);
                let turns = v.iter().filter(|b| sum(b, at.0, at.1, 2) >= 2).count();
                if turns * 100 < v.len() * percent {
                    continue;
                }
                let own: u32 = v.iter().map(|b| sum(b, at.0, at.1, 2)).sum();
                let all: u32 = v.iter().map(|b| sum(b, at.0 - 2, at.1 - 2, 6)).sum();
                if (all - own) * 3 <= own && own <= 80 * v.len() as u32 {
                    return true;
                }
            }
        }
        false
    }

    /// Has everything become much calmer or wilder than it was, for a good moment? Where the whole picture moves all the
    /// time no single part of it can tell.
    fn turned_over(&self) -> bool {
        let Some(t) = self.beats.back().map(|b| b.at).filter(|t| self.flow > 12.0 && *t >= self.begun + 260) else { return false };
        let v: Vec<f32> = self.beats.iter().filter(|b| t - b.at <= 260).map(|b| b.sum).collect();
        v.len() >= 4 && (v.iter().all(|s| *s < self.flow * 0.5) || v.iter().all(|s| *s > self.flow * 2.0))
    }

    /// Has a good part of what was there gone, with nothing in its place yet? Then something is still on its way.
    pub fn emptied(&self) -> bool {
        let (Some(a), Some((_, b))) = (&self.base, self.ring.back()) else { return false };
        if a.w != b.w || a.h != b.h {
            return false;
        }
        let now = parts(a, b, self.crop);
        let (mut was, mut is) = (0u32, 0u32);
        for y in 0..a.h {
            let row = (y * ROWS / a.h) * COLS;
            for x in 1..a.w {
                let sq = row + x * COLS / a.w;
                if now[sq] > 0.027 && self.sees(sq) {
                    let i = y * a.w + x;
                    was += (a.dots[i].abs_diff(a.dots[i - 1]) > 11) as u32;
                    is += (b.dots[i].abs_diff(b.dots[i - 1]) > 11) as u32;
                }
            }
        }
        // What drifts by in the background has edges of its own.
        was > 60 && is * if self.lively { 2 } else { 5 } < was
    }

    /// What is different from the moment before the action, beyond what would have moved anyway.
    pub fn effect(&self) -> Effect {
        let (Some(a), Some((_, b))) = (&self.base, self.ring.back()) else { return Effect::None };
        let (mut on, mut sum) = (vec![], 0.0);
        for (i, v) in parts(a, b, self.crop).iter().enumerate() {
            let usual = Self::normal(&self.drift, i);
            if self.sees(i) && *v > usual * 1.35 + 0.027 {
                on.push(i);
                sum += v - usual;
            }
        }
        if self.turned_over() {
            Effect::Big
        } else if on.is_empty() {
            Effect::None
        } else if self.on_touched(&on) {
            Effect::Touch
        } else if on.len() >= 4 || sum > 0.6 {
            Effect::Big
        } else {
            Effect::Small
        }
    }

    /// Milliseconds without anything unusual moving.
    pub fn calm(&self, t: u64) -> u64 {
        t.saturating_sub(self.loud)
    }

    /// A browser tab is showing its loading wheel.
    pub fn loading(&self) -> bool {
        let Some((_, x, y)) = self.wheel.back() else { return false };
        self.wheel.iter().filter(|w| w.1.abs_diff(*x) <= 5 && w.2.abs_diff(*y) <= 5).count() >= 4
    }

    /// It keeps moving, but in the same places and just as much as a while ago: a game, a video or an animation,
    /// not something on its way to being finished. A small one is more likely a loading wheel, so that takes longer.
    pub fn steady(&self, t: u64) -> bool {
        let part = |from: u64, to: u64| {
            let (mut on, mut n, mut sum) = ([0u64; 9], 0, 0.0);
            for b in self.beats.iter().filter(|b| (from..to).contains(&t.saturating_sub(b.at))) {
                (0..9).for_each(|k| on[k] |= b.on[k]);
                n += (b.count > 0) as u32;
                sum += b.sum;
            }
            (on, n, sum)
        };
        let small = self.beats.back().is_some_and(|b| b.count < 14);
        let len = if small { 480 } else { 330 };
        let ((a, na, sa), (b, nb, sb)) = (part(0, len), part(len, len * 2));
        let both: u32 = (0..9).map(|k| (a[k] & b[k]).count_ones()).sum();
        let any: u32 = (0..9).map(|k| (a[k] | b[k]).count_ones()).sum();
        na >= 4 && nb >= 4 && any > 0 && both * 10 >= any * 7 && sa < sb * 1.7 && sb < sa * 1.7
    }
}

/// What came of waiting for the effect of an action.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Land {
    /// It happened, and is over.
    Still,
    /// No more than a tick or a highlight.
    Small,
    Nothing,
    /// It happened, but the screen keeps moving.
    Moving,
    Cut,
}

/// Waiting for an action to show its effect, and for that to be over.
pub struct Landing {
    /// How long it may take to begin, and then to end.
    pub patience: u64,
    pub most: u64,
    /// How long a loading wheel in the page is waited for.
    pub spin: u64,
    /// How long nothing may move before it counts as over.
    pub quiet: u64,
    /// What was clicked is done when it looks different, like a box to tick.
    pub toggle: bool,
    /// In a game small things turn all the time.
    pub game: bool,
    /// A page was asked for anew. That the browser's own buttons change is no answer yet.
    pub page: bool,
    pub began: u64,
    pub hit: Option<u64>,
    small: Option<u64>,
    /// When a loading wheel was last seen turning, in the page and in the tab.
    spun: Option<u64>,
    wheel: Option<u64>,
}

impl Landing {
    pub fn new(began: u64, patience: u64, most: u64) -> Self {
        Self { patience, most, spin: 2200, quiet: 110, toggle: false, game: false, page: false, began, hit: None, small: None, spun: None, wheel: None }
    }

    /// Was a page still loading a moment ago?
    pub fn loading(&self, t: u64) -> bool {
        self.wheel.is_some_and(|x| t - x < 220) || self.spun.is_some_and(|x| t - x < 70)
    }

    pub fn step(&mut self, t: u64, m: &Motion) -> Option<Land> {
        let e = t.saturating_sub(self.began);
        if m.loading() {
            self.wheel = Some(t);
        }
        if !self.game && e < self.spin.max(self.patience) && m.spinning(t) {
            self.spun = Some(t);
        }
        let busy = self.loading(t);
        let Some(hit) = self.hit else {
            match m.effect() {
                Effect::Big => self.hit = Some(t),
                Effect::None if e <= self.patience || busy && e < 9000 => {}
                Effect::Small | Effect::Touch if self.page && (e <= self.patience || busy && e < 9000) => {
                    self.small.get_or_insert(t);
                }
                Effect::None => return Some(if self.small.is_some() { Land::Small } else { Land::Nothing }),
                // It may be all there is to it, or the start of something bigger.
                x => {
                    let since = t - *self.small.get_or_insert(t);
                    if !busy && (since >= 120 && self.toggle || since >= 260 && x == Effect::Small && !m.lively() || e >= self.patience.min(500)) && m.calm(t) >= 60 {
                        return Some(Land::Small);
                    }
                    if e >= 9000 {
                        return Some(Land::Small);
                    }
                }
            }
            return None;
        };
        let (calm, since) = (m.calm(t), t.saturating_sub(hit));
        // Some pages never stop loading something or other. What can be seen is there, though.
        let wheel = self.wheel.is_some_and(|x| t - x < 220);
        if since + 40 >= self.quiet && calm >= self.quiet && (!busy || wheel && calm >= 700) {
            // An empty page is seldom the whole answer. Give the rest of it, or its loading wheel, a moment to show up.
            if self.game || calm >= self.quiet + 240 || !m.emptied() {
                return Some(Land::Still);
            }
        }
        // A page that is put up in pieces flashes a few times, which is not yet a screen that never rests.
        if !busy && since >= if self.page { 1000 } else { 250 } && m.steady(t) || since > if busy { self.most.max(6000) } else { self.most } {
            return Some(Land::Moving);
        }
        None
    }
}

/// The middle of the one small spot in the row of tabs that changed, if nothing else did there.
fn turned(a: &Shot, b: &Shot) -> Option<(usize, usize)> {
    if b.strip.is_empty() || a.strip.len() != b.strip.len() || a.strip_w != b.strip_w || Arc::ptr_eq(&a.strip, &b.strip) {
        return None;
    }
    let (mut n, mut l, mut r, mut t, mut d) = (0, usize::MAX, 0, usize::MAX, 0);
    for (i, _) in a.strip.iter().zip(b.strip.iter()).enumerate().filter(|(_, (a, b))| a.abs_diff(**b) > 18) {
        let (x, y) = (i % b.strip_w, i / b.strip_w);
        (n, l, r, t, d) = (n + 1, l.min(x), r.max(x), t.min(y), d.max(y));
    }
    // At the edges the page or the wallpaper may shine through.
    let inside = l > 0 && t > 0 && r + 1 < b.strip_w && (d + 1) * b.strip_w < b.strip.len();
    (n >= 3 && inside && r - l <= 16 && d - t <= 16).then(|| ((l + r) / 2, (t + d) / 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    const W: usize = 512;
    const H: usize = 288;

    /// Clouds drifting along the top, a menu that says `menu`, and a flat ground.
    fn scene(t: u64, clouds: bool, menu: u8, extra: impl Fn(usize, usize) -> Option<u8>) -> Shot {
        let mut v = vec![90u8; W * H];
        for y in 0..H {
            for x in 0..W {
                let i = y * W + x;
                if clouds && y < 150 {
                    let u = (x as u64 + t / 40) % 97;
                    if u < 38 {
                        v[i] = 200;
                    }
                }
                if (180..340).contains(&x) && (120..220).contains(&y) && (y / 6) % 3 == 0 && (x / 4 + menu as usize * 7 + y / 6 * menu as usize) % 3 != 0 {
                    v[i] = 250;
                }
                if let Some(c) = extra(x, y) {
                    v[i] = c;
                }
            }
        }
        Shot { w: W, h: H, dots: Arc::new(v), strip: Arc::default(), strip_w: 0 }
    }
    fn none(_: usize, _: usize) -> Option<u8> {
        None
    }

    #[test]
    fn a_menu_over_moving_clouds() {
        let mut m = Motion::default();
        for t in (0..1000).step_by(50) {
            m.feed(t, scene(t, true, 1, none));
        }
        m.begin(1000);
        assert!(m.lively());
        for t in (1000..1400).step_by(50) {
            m.feed(t, scene(t, true, 1, none));
            assert_eq!(m.effect(), Effect::None, "clouds are not an answer to the click, at {t}");
        }
        assert!(m.calm(1400) >= 350, "{}", m.calm(1400));
        for t in (1400..1700).step_by(50) {
            m.feed(t, scene(t, true, 2, none));
        }
        assert_eq!(m.effect(), Effect::Big);
        let why: Vec<_> = m.beats.iter().filter(|b| b.at > 1400).map(|b| (b.at, b.count, b.sum, (0..N).filter(|i| b.on[i / 64] >> (i % 64) & 1 == 1).map(|i| (i % COLS, i / COLS, m.pulse[i])).take(5).collect::<Vec<_>>())).collect();
        assert!((150..=300).contains(&m.calm(1650)), "calm again right after the new menu: {} {why:?}", m.calm(1650));
    }

    #[test]
    fn a_still_page_and_a_tick() {
        let mut m = Motion::default();
        for t in (0..500).step_by(50) {
            m.feed(t, scene(t, false, 1, none));
        }
        m.begin(500);
        assert!(!m.lively());
        m.feed(550, scene(0, false, 1, none));
        assert_eq!(m.effect(), Effect::None);
        let tick = |x: usize, y: usize| ((100..104).contains(&x) && (100..104).contains(&y)).then_some(10);
        m.feed(600, scene(0, false, 1, tick));
        assert_eq!(m.effect(), Effect::Small);
        m.feed(650, scene(0, false, 5, tick));
        assert_eq!(m.effect(), Effect::Big);
        // A text caret is too thin to count.
        let mut m = Motion::default();
        for t in (0..500).step_by(50) {
            m.feed(t, scene(t, false, 1, none));
        }
        m.begin(500);
        m.feed(550, scene(0, false, 1, |x, y| (x == 300 && (100..105).contains(&y)).then_some(10)));
        assert_eq!(m.effect(), Effect::None);
    }

    #[test]
    fn a_game_that_starts_is_steady_but_a_page_that_loads_is_not() {
        let mut m = Motion::default();
        for t in (0..500).step_by(50) {
            m.feed(t, scene(t, false, 1, none));
        }
        m.begin(500);
        for t in (500..1500).step_by(50) {
            m.feed(t, scene(t * 9, true, 1, none));
        }
        assert!(m.calm(1500) < 100 && m.steady(1500));
        let mut m = Motion::default();
        for t in (0..500).step_by(50) {
            m.feed(t, scene(t, false, 1, none));
        }
        m.begin(500);
        // Blocks appear one below the other.
        for t in (500..1500).step_by(50) {
            m.feed(t, scene(0, false, 1, move |x, y| (y < ((t - 500) / 4) as usize && (x / 9 + y / 5) % 2 == 0).then_some(220)));
            assert!(!m.steady(t), "at {t}");
        }
        assert!(m.calm(1500) < 100);
    }

    #[test]
    fn a_loading_wheel_in_the_tabs() {
        let tab = |k: usize| {
            let mut s = vec![230u8; 1280 * 20];
            for i in 0..5 {
                s[(6 + (k + i) % 6) * 1280 + 20 + (k * 2 + i) % 7] = 40;
            }
            Shot { strip: Arc::new(s), strip_w: 1280, ..scene(0, false, 1, none) }
        };
        let mut m = Motion::default();
        (0..12).for_each(|k| m.feed(k as u64 * 50, tab(k)));
        assert!(m.loading());
        (12..24).for_each(|k| m.feed(k as u64 * 50, tab(11)));
        assert!(!m.loading());
        // Something small that wanders along is not a wheel.
        let along = |k: usize| {
            let mut s = vec![230u8; 1280 * 20];
            (0..5).for_each(|i| s[(6 + i) * 1280 + 20 + k * 9] = 40);
            Shot { strip: Arc::new(s), strip_w: 1280, ..scene(0, false, 1, none) }
        };
        (24..40).for_each(|k| m.feed(k as u64 * 50, along(k)));
        assert!(!m.loading());
    }

    #[test]
    fn a_pressed_button_is_not_the_answer() {
        let button = |x: usize, y: usize| ((180..268).contains(&x) && (100..110).contains(&y)).then_some(200);
        let mut m = Motion::default();
        for t in (0..500).step_by(40) {
            m.feed(t, scene(0, false, 1, none));
        }
        m.touch(W as f32, H as f32, Rect::new(180.0, 100.0, 88.0, 10.0));
        m.begin(500);
        let mut l = Landing::new(500, 500, 1100);
        for t in (520..900).step_by(20) {
            m.feed(t, scene(0, false, 1, button));
            assert_eq!(m.effect(), Effect::Touch);
            assert_eq!(l.step(t, &m), None, "at {t}");
        }
        let mut out = None;
        for t in (900..1300).step_by(20) {
            m.feed(t, scene(0, false, 3, none));
            out = out.or(l.step(t, &m).map(|l| (l, t)));
        }
        assert!(matches!(out, Some((Land::Still, 1000..=1060))), "{out:?}");
    }

    #[test]
    fn the_reload_button_is_not_the_page() {
        // Its icon changes at once; the page itself comes 500 ms after the key.
        let run = |page: bool| {
            let mut m = Motion::default();
            for t in (0..500).step_by(40) {
                m.feed(t, scene(0, false, 1, none));
            }
            m.begin(500);
            let mut l = Landing::new(500, 600, 2000);
            (l.quiet, l.page) = (360, page);
            (520..3000).step_by(40).find_map(|t| {
                m.feed(t, scene(0, false, if t < 1000 { 1 } else { 2 }, |x, y| ((40..46).contains(&x) && (8..14).contains(&y)).then_some(240)));
                l.step(t, &m).map(|o| (o, t))
            })
        };
        assert!(matches!(run(true), Some((Land::Still, 1340..=1440))), "{:?}", run(true));
        assert!(matches!(run(false), Some((Land::Small, 700..=900))), "{:?}", run(false));
    }

    #[test]
    fn a_wheel_in_the_page_is_waited_for() {
        let mut m = Motion::default();
        for t in (0..500).step_by(40) {
            m.feed(t, scene(0, false, 1, none));
        }
        m.begin(500);
        let mut l = Landing::new(500, 500, 1100);
        for t in (520..2000).step_by(40) {
            let a = t as f32 / 130.0;
            m.feed(t, scene(0, false, 0, move |x, y| {
                let (dx, dy) = (x as f32 - 250.0, y as f32 - 60.0);
                let r = (dx * dx + dy * dy).sqrt();
                ((3.0..5.0).contains(&r) && (dy.atan2(dx) - a).rem_euclid(6.283) < 1.6).then_some(10)
            }));
            assert_eq!(l.step(t, &m), None, "at {t}");
        }
        let mut out = None;
        for t in (2000..2600).step_by(40) {
            m.feed(t, scene(0, false, 2, none));
            out = out.or(l.step(t, &m).map(|l| (l, t)));
        }
        assert!(matches!(out, Some((Land::Still, 2100..=2300))), "{out:?}");
    }

    #[test]
    fn an_empty_page_gets_a_moment_longer() {
        let words = |x: usize, y: usize| ((60..460).contains(&x) && (40..240).contains(&y) && (x / 2 + y / 3) % 3 == 0).then_some(20);
        let mut m = Motion::default();
        for t in (0..500).step_by(40) {
            m.feed(t, scene(0, false, 1, words));
        }
        m.begin(500);
        let mut l = Landing::new(500, 500, 1100);
        // The page goes at once, what comes instead takes until 760.
        for t in (520..760).step_by(20) {
            m.feed(t, scene(0, false, 1, |_, _| Some(230)));
            assert_eq!(l.step(t, &m), None, "at {t}");
        }
        let mut out = None;
        for t in (760..1200).step_by(20) {
            m.feed(t, scene(0, false, 2, words));
            out = out.or(l.step(t, &m).map(|l| (l, t)));
        }
        assert!(matches!(out, Some((Land::Still, 860..=940))), "{out:?}");
    }

    #[test]
    fn a_wild_scene_that_turns_quiet_has_changed() {
        // Everything jumps about, then only half as much does.
        let wild = |t: u64, all: bool| scene(0, false, 1, move |x, y| (all || y < 90).then(|| ((x * 7 + y * 13 + t as usize * 31) / 9 % 7 * 36) as u8));
        let mut m = Motion::default();
        for t in (0..1000).step_by(50) {
            m.feed(t, wild(t, true));
        }
        m.begin(1000);
        let mut l = Landing::new(1000, 4000, 1500);
        let mut out = None;
        for t in (1050..1400).step_by(50) {
            m.feed(t, wild(t, true));
            assert_eq!(l.step(t, &m), None, "at {t}");
        }
        for t in (1400..2600).step_by(50) {
            m.feed(t, wild(t, false));
            out = out.or(l.step(t, &m).map(|l| (l, t)));
        }
        assert!(matches!(out, Some((Land::Still | Land::Moving, 1600..=2300))), "{out:?}");
    }

    #[test]
    fn only_the_scene_that_is_on_now_counts() {
        // A wild game ends a moment before the click. What is normal now is the quiet that followed.
        let wild = |t: u64| scene(0, false, 1, move |x, y| Some(((x * 7 + y * 13 + t as usize * 31) / 9 % 7 * 36) as u8));
        let mut m = Motion::default();
        for t in (0..500).step_by(50) {
            m.feed(t, wild(t));
        }
        for t in (500..1000).step_by(50) {
            m.feed(t, scene(t, true, 1, none));
        }
        m.begin(1000);
        for t in (1000..1200).step_by(50) {
            m.feed(t, scene(t, true, 2, none));
        }
        assert_eq!(m.effect(), Effect::Big);
    }

    /// Goes through a recording of real screens. UPDRAFT_REPLAY=trace.bin,truth.json cargo test replay -- --ignored --nocapture
    #[test]
    #[ignore]
    fn replay() {
        let v = std::env::var("UPDRAFT_REPLAY").unwrap();
        let (trace, truth) = v.split_once(',').unwrap();
        let truth: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(truth).unwrap()).unwrap();
        let b = std::fs::read(trace).unwrap();
        let mut p = 0;
        let mut u = |n: usize| {
            p += n;
            b[p - n..p].to_vec()
        };
        let num = |v: Vec<u8>| v.iter().rev().fold(0u64, |a, b| a << 8 | *b as u64);
        let mut m = Motion::default();
        let mut l: Option<(Landing, u64, bool)> = None;
        let (mut last, mut early, mut late) = (scene(0, false, 0, none), 0, vec![]);
        let whys = std::env::var_os("UPDRAFT_WHY").is_some();
        let len = b.len();
        let mut at = 0;
        while at < len {
            let kind = u(1)[0];
            let (t, clock) = (num(u(8)), num(u(8)));
            at += 17;
            match kind {
                b'F' => {
                    m.seen = u(N).iter().map(|b| *b == 1).collect();
                    m.crop = Some([0; 4].map(|_| num(u(4)) as usize));
                    let (w, h, sw, sn) = (num(u(4)) as usize, num(u(4)) as usize, num(u(4)) as usize, num(u(4)) as usize);
                    at += N + 32;
                    if w > 0 {
                        last = Shot { w, h, dots: Arc::new(u(w * h)), strip: Arc::new(u(sn)), strip_w: sw };
                        at += w * h + sn;
                    }
                    m.feed(t, last.clone());
                }
                b'S' => m.start(t),
                b'T' => {
                    let r: Vec<f32> = (0..6).map(|_| num(u(4)) as u32 as i32 as f32).collect();
                    at += 24;
                    m.touch(r[4], r[5], Rect::new(r[0], r[1], r[2], r[3]));
                }
                b'B' => {
                    m.begin(t);
                    if whys {
                        println!("      begin at {clock}: flow {:.1}, {} squares, lately {:?}", m.flow, m.many, m.beats.iter().map(|b| b.sum as u32).collect::<Vec<_>>());
                    }
                }
                b'L' => {
                    let v: Vec<u64> = (0..8).map(|_| num(u(4))).collect();
                    at += 32;
                    let mut n = Landing::new(t - v[0], v[1], v[2]);
                    (n.spin, n.quiet, n.toggle, n.game, n.page) = (v[3], v[4], v[5] == 1, v[6] == 1, v[7] == 1);
                    l = Some((n, clock - v[0], false));
                }
                b'E' => {
                    println!("      live: ended after {} ms, {}", num(u(4)), String::from_utf8_lossy(&u(8)));
                    at += 12;
                }
                _ => panic!("lost at {at}"),
            }
            if let Some((n, from, _)) = &mut l {
                if whys {
                    println!("      {:5} {:?} calm {} spin {} wheel {} beat {:?}", clock - *from, m.effect(), m.calm(t), m.spinning(t), m.loading(), m.beats.back().map(|b| (b.count, b.sum)));
                }
                if let Some(o) = n.step(t, &m) {
                    if let Some(c) = truth.iter().find(|c| c["click"].as_f64().is_some_and(|k| (k - *from as f64).abs() < 250.0)) {
                        let d = clock as f64 - c["done"].as_f64().unwrap_or(0.0);
                        let ok = d > -20.0;
                        if ok { late.push(d as i64) } else { early += 1 }
                        println!("{} {:24} {:?} {:5} ms after the click, {:5.0} ms after it was done", if ok { "ok   " } else { "EARLY" }, c["name"].as_str().unwrap_or(""), o, clock - *from, d);
                    }
                    l = None;
                }
            }
        }
        late.sort();
        println!("{early} early, {} in time: {} ms late on average, {} at worst", late.len(), late.iter().sum::<i64>() / late.len().max(1) as i64, late.last().unwrap_or(&0));
    }
}
