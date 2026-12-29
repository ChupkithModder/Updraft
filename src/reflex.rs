//! Reflexes: Claude describes once what to look for and what to do about it, then this loop reacts on its own,
//! dozens of times a second. Claude needs seconds per look, a moving target or a jump does not wait that long.
use crate::capture::{Capture, Frame};
use crate::input;
use crate::ui::Ui;
use crate::uia::{frame_of, front, title_of};
use crate::util::*;
use std::sync::atomic::*;
use std::time::{Duration, Instant};

/// What to look for: a colour, given directly or picked from a spot on the screen, or anything but that colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub color: Color,
    pub not: bool,
    pub tol: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Color {
    Rgb([u8; 3]),
    At(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum When {
    Seen(Look),
    Change,
    /// Something moving will be at this x in `early` milliseconds.
    Reaches { look: Look, x: f32, early: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// Click it wherever it shows up.
    Hit(Look),
    Click(f32, f32, When),
    Key(String, When),
    Hold(String, Look),
    Follow(Look),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reflex {
    pub act: Do,
    pub area: Option<[f32; 4]>,
    pub secs: f32,
    /// Stop after this many, 0 for no limit.
    pub times: u32,
}

const USAGE: &str = "reflex: write `reflex click LOOK in x,y,w,h for 30s`, `reflex click x,y when LOOK in x,y,w,h`, `reflex key space when LOOK in x,y,w,h for 30s`, `reflex hold space while LOOK in x,y,w,h for 30s` or `reflex follow LOOK in x,y,w,h for 20s`; LOOK is #rrggbb, `like x,y`, or either after `not`";

fn nums(s: &str) -> Option<Vec<f32>> {
    s.split(',').map(|p| p.trim().parse().ok()).collect()
}

fn pair(s: &str) -> Option<(f32, f32)> {
    nums(s).filter(|v| v.len() == 2).map(|v| (v[0], v[1]))
}

/// Read a look off the front of the words.
fn look(w: &mut &[&str]) -> Option<Look> {
    let not = w.first() == Some(&"not");
    if not {
        *w = &w[1..];
    }
    let (mut first, mut tol) = (*w.first()?, if not { 40 } else { 30 });
    let take = |w: &mut &[&str], n: usize| *w = &w[n..];
    if first == "like" {
        let mut p = *w.get(1)?;
        if let Some((a, t)) = p.split_once('~') {
            (p, tol) = (a, t.parse().ok()?);
        }
        let (x, y) = pair(p)?;
        take(w, 2);
        return Some(Look { color: Color::At(x, y), not, tol });
    }
    if let Some((a, t)) = first.split_once('~') {
        (first, tol) = (a, t.parse().ok()?);
    }
    let h = first.strip_prefix('#').filter(|h| h.len() == 6)?;
    let v = u32::from_str_radix(h, 16).ok()?;
    take(w, 1);
    Some(Look { color: Color::Rgb([(v >> 16) as u8, (v >> 8) as u8, v as u8]), not, tol })
}

fn when(w: &mut &[&str]) -> Option<When> {
    if w.first() == Some(&"change") {
        *w = &w[1..];
        return Some(When::Change);
    }
    let l = look(w)?;
    if w.first() != Some(&"reaches") {
        return Some(When::Seen(l));
    }
    let x = w.get(1)?.trim_start_matches("x=").split(',').next()?.parse().ok()?;
    *w = &w[2..];
    let mut early = 0.0;
    if w.first() == Some(&"early") {
        early = w.get(1)?.trim_end_matches("ms").parse().ok()?;
        *w = &w[2..];
    }
    Some(When::Reaches { look: l, x, early })
}

pub fn parse(s: &str) -> Result<Reflex, String> {
    let s = s.to_lowercase().replace(", ", ",");
    let v: Vec<&str> = s.split_whitespace().collect();
    let mut w = &v[..];
    let go = |w: &mut &[&str]| -> Option<Reflex> {
        let verb = *w.first()?;
        *w = &w[1..];
        let act = match verb {
            "click" => match w.first().and_then(|p| pair(p)) {
                Some((x, y)) if w.get(1) == Some(&"when") => {
                    *w = &w[2..];
                    Do::Click(x, y, when(w)?)
                }
                _ => Do::Hit(look(w)?),
            },
            "key" | "press" | "hold" => {
                let k = w.first()?.to_string();
                let link = *w.get(1)?;
                *w = &w[2..];
                match (verb, link) {
                    ("hold", "while" | "when") => Do::Hold(k, look(w)?),
                    (_, "when") => Do::Key(k, when(w)?),
                    _ => return None,
                }
            }
            "follow" => Do::Follow(look(w)?),
            _ => return None,
        };
        let mut r = Reflex { times: if matches!(act, Do::Click(..)) { 1 } else { 0 }, act, area: None, secs: 20.0 };
        while let Some(k) = w.first() {
            let n = match *k {
                "in" => {
                    let v = nums(w.get(1)?)?;
                    r.area = Some(v.try_into().ok()?);
                    2
                }
                "for" => {
                    r.secs = w.get(1)?.trim_end_matches("seconds").trim_end_matches('s').parse().ok()?;
                    if w.get(2).is_some_and(|x| x.starts_with("sec")) { 3 } else { 2 }
                }
                x if x.starts_with('x') => {
                    r.times = x[1..].parse().ok()?;
                    1
                }
                _ => return None,
            };
            *w = &w[n..];
        }
        r.secs = r.secs.clamp(0.5, 180.0);
        Some(r)
    };
    go(&mut w).ok_or_else(|| USAGE.to_string())
}

/// One patch of the wanted colour, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blob {
    pub x: f32,
    pub y: f32,
    pub r: Rect,
    pub cells: u32,
}

/// A small grey version of a picture, to notice changes with.
pub fn shades(f: &Frame) -> Vec<u8> {
    let step = (f.w.max(f.h) as usize).div_ceil(240).max(1);
    let (w, h) = ((f.w as usize / step).max(1), (f.h as usize / step).max(1));
    let mut v = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let i = (y * step * f.w as usize + x * step) * 4;
            v.push(((f.bgra[i] as u32 + 2 * f.bgra[i + 1] as u32 + f.bgra[i + 2] as u32) / 4) as u8);
        }
    }
    v
}

/// Every second pixel of every second row in grey: fine enough to notice a tick box, which `shades` is not.
pub fn dots(f: &Frame) -> (usize, Vec<u8>) {
    let at = |x: usize, y: usize| {
        let i = (y * f.w as usize + x) * 4;
        ((f.bgra[i] as u32 + 2 * f.bgra[i + 1] as u32 + f.bgra[i + 2] as u32) / 4) as u8
    };
    let mut v = Vec::with_capacity((f.w as usize / 2 + 1) * (f.h as usize / 2 + 1));
    (0..f.h as usize).step_by(2).for_each(|y| v.extend((0..f.w as usize).step_by(2).map(|x| at(x, y))));
    ((f.w as usize).div_ceil(2), v)
}

/// Something small is different, such as a tick or a highlighted button. A text caret, being narrow, is not enough.
pub fn nudged(a: &(usize, Vec<u8>), b: &(usize, Vec<u8>)) -> bool {
    let (mut n, mut left, mut right) = (0, usize::MAX, 0);
    for (i, _) in a.1.iter().zip(&b.1).enumerate().filter(|(_, (a, b))| a.abs_diff(**b) > 24) {
        let x = i % a.0;
        (n, left, right) = (n + 1, left.min(x), right.max(x));
    }
    n >= 12 && right - left >= 4
}

/// The colours that make up most of a picture, as they really are on this screen: "#86d675 71%, #ffffff 20%".
pub fn palette(f: &Frame) -> String {
    let step = (f.w.max(f.h) as usize).div_ceil(300).max(1);
    let mut m: std::collections::HashMap<[u8; 3], (u32, [u32; 3])> = Default::default();
    let mut all = 0u32;
    for y in (0..f.h as usize).step_by(step) {
        for x in (0..f.w as usize).step_by(step) {
            let i = (y * f.w as usize + x) * 4;
            let p = [f.bgra[i + 2], f.bgra[i + 1], f.bgra[i]];
            let e = m.entry(p.map(|v| v / 20)).or_default();
            e.0 += 1;
            (0..3).for_each(|k| e.1[k] += p[k] as u32);
            all += 1;
        }
    }
    let mut v: Vec<_> = m.into_values().collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    let hex = |e: &(u32, [u32; 3])| format!("#{:02x}{:02x}{:02x} {:.0}%", e.1[0] / e.0, e.1[1] / e.0, e.1[2] / e.0, 100.0 * e.0 as f32 / all.max(1) as f32);
    v.iter().take(7).filter(|e| e.0 * 250 >= all).map(hex).collect::<Vec<_>>().join(", ")
}

/// Which part of the picture is different, from 0 to 1.
pub fn differ(a: &[u8], b: &[u8]) -> f32 {
    a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 14).count() as f32 / a.len().max(1) as f32
}

/// Pixels sampled on a coarse grid; that is plenty for a target and keeps a look around a few milliseconds.
struct Grid {
    w: usize,
    h: usize,
    step: usize,
    on: Vec<bool>,
}

fn grid(f: &Frame, want: [u8; 3], tol: u8, not: bool) -> Grid {
    let step = (f.w.max(f.h) as usize).div_ceil(420).max(1);
    let (w, h) = (f.w as usize / step, f.h as usize / step);
    let mut on = vec![false; w * h];
    for y in 0..h {
        let row = (y * step + step / 2) * f.w as usize;
        for x in 0..w {
            let i = (row + x * step + step / 2) * 4;
            let p = &f.bgra[i..i + 3];
            let near = p[2].abs_diff(want[0]) <= tol && p[1].abs_diff(want[1]) <= tol && p[0].abs_diff(want[2]) <= tol;
            on[y * w + x] = near != not;
        }
    }
    Grid { w, h, step, on }
}

/// Connected patches, biggest first. Specks are left out.
fn blobs(mut g: Grid, ox: f32, oy: f32) -> Vec<Blob> {
    let mut out: Vec<Blob> = vec![];
    let mut todo: Vec<usize> = vec![];
    let s = g.step as f32;
    for i in 0..g.on.len() {
        if !g.on[i] {
            continue;
        }
        g.on[i] = false;
        todo.push(i);
        let (mut n, mut sx, mut sy, mut l, mut t, mut r, mut b) = (0u32, 0f64, 0f64, usize::MAX, usize::MAX, 0, 0);
        while let Some(j) = todo.pop() {
            let (x, y) = (j % g.w, j / g.w);
            n += 1;
            sx += x as f64;
            sy += y as f64;
            (l, t, r, b) = (l.min(x), t.min(y), r.max(x), b.max(y));
            for k in [(x > 0).then(|| j - 1), (x + 1 < g.w).then_some(j + 1), (y > 0).then(|| j.wrapping_sub(g.w)), (y + 1 < g.h).then_some(j + g.w)].into_iter().flatten() {
                if g.on[k] {
                    g.on[k] = false;
                    todo.push(k);
                }
            }
        }
        if n >= 4 {
            let at = |v: f64| (v / n as f64) as f32 * s + s / 2.0;
            out.push(Blob { x: ox + at(sx), y: oy + at(sy), r: Rect::new(ox + l as f32 * s, oy + t as f32 * s, (r - l + 1) as f32 * s, (b - t + 1) as f32 * s), cells: n });
        }
    }
    out.sort_by(|a, b| b.cells.cmp(&a.cells));
    out
}

/// Things standing close together count as one obstacle.
fn merged(mut v: Vec<Blob>, gap: f32) -> Vec<Rect> {
    v.sort_by(|a, b| a.r.x.total_cmp(&b.r.x));
    let mut out: Vec<Rect> = vec![];
    for b in v {
        match out.last_mut() {
            Some(o) if b.r.x - o.right() < gap => {
                let (r, t, d) = (o.right().max(b.r.right()), o.y.min(b.r.y), o.bottom().max(b.r.bottom()));
                *o = Rect::new(o.x, t, r - o.x, d - t);
            }
            _ => out.push(b.r),
        }
    }
    out
}

/// How long after a picture our reaction shows: reading it, sending the input, the app drawing.
const LAG: f32 = 0.022;

struct Loop<'a> {
    cap: &'a Capture,
    ui: &'a Ui,
    stop: &'a AtomicBool,
    area: Rect,
    seq: u64,
    t: Instant,
    end: Instant,
    home: crate::uia::Win,
    title: String,
    /// Where we last put the pointer. Found elsewhere, the person has taken it.
    mine: Option<(f32, f32)>,
    /// How far the person has pushed the mouse, and when they last did.
    pushed: (f32, Instant),
    looked: Instant,
    grabbed: Instant,
}

impl Loop<'_> {
    /// The next new picture of the area, or why it is over.
    fn next(&mut self) -> Result<Frame, String> {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            if Instant::now() >= self.end {
                return Err("time is up".into());
            }
            if self.looked.elapsed().as_millis() > 40 {
                self.looked = Instant::now();
                // Never act on a window that was not there when this began.
                if front() != self.home {
                    return Err(format!("\"{}\" came to the front", clip(&title_of(front()), 40)));
                }
            }
            self.felt();
            if self.pushed.0 > 60.0 {
                return Err("the user took the mouse".into());
            }
            let s = self.cap.seq.load(Ordering::SeqCst);
            // Without a new picture being announced, look anyway now and then: the feed can go silent.
            let due = self.grabbed.elapsed().as_millis() >= if self.cap.is_blind() { 5 } else { 45 };
            if s != self.seq || due {
                self.seq = s;
                self.grabbed = Instant::now();
                let a = self.area;
                return self.cap.region(a.x as u32, a.y as u32, a.w as u32, a.h as u32).map_err(|e| e.to_string());
            }
            std::thread::sleep(Duration::from_micros(700));
        }
    }

    /// Has the person pushed the mouse? Each push is added up, since the next move of our own would hide it.
    fn felt(&mut self) {
        let Some(m) = self.mine else { return };
        let p = input::pointer();
        let d = (p.0 - m.0).hypot(p.1 - m.1);
        if self.pushed.1.elapsed().as_millis() > 400 {
            self.pushed.0 = 0.0;
        }
        // Up to that much is rounding.
        if d > 1.5 {
            self.pushed = (self.pushed.0 + d, Instant::now());
            self.mine = Some(p);
        }
    }

    fn point(&mut self, x: f32, y: f32) -> (f32, f32) {
        // Looking at the picture took a moment, in which a push would otherwise go unnoticed.
        self.felt();
        let p = (x.clamp(self.area.x, self.area.right() - 1.0), y.clamp(self.area.y, self.area.bottom() - 1.0));
        self.mine = Some(p);
        self.ui.cursor_to(p.0, p.1, 24);
        p
    }
}

/// Runs until the time is up, the count is reached, or there is nothing left to react to. Says how it went.
/// `k` turns screenshot coordinates into screen pixels.
pub fn run(r: &Reflex, cap: &Capture, ui: &Ui, k: f32, stop: &AtomicBool) -> Result<String, String> {
    let screen = Rect::new(0.0, 0.0, cap.gpu.w as f32, cap.gpu.h as f32);
    let a = r.area.map(|a| Rect::new(a[0] * k, a[1] * k, a[2] * k, a[3] * k)).unwrap_or_else(|| frame_of(front()));
    let (l, t) = (a.x.max(0.0), a.y.max(0.0));
    let area = Rect::new(l, t, a.right().min(screen.right()) - l, a.bottom().min(screen.bottom()) - t);
    if area.w < 4.0 || area.h < 4.0 {
        return Err("that area is empty; give x,y,width,height in screenshot pixels".into());
    }
    let rgb = |l: &Look| -> Result<[u8; 3], String> {
        match l.color {
            Color::Rgb(c) => Ok(c),
            Color::At(x, y) => {
                let f = cap.region((x * k) as u32, (y * k) as u32, 1, 1).map_err(|e| e.to_string())?;
                Ok([f.bgra[2], f.bgra[1], f.bgra[0]])
            }
        }
    };
    let now = Instant::now();
    let mut c = Loop {
        cap, ui, stop, area, seq: 0, t: now, end: now + Duration::from_secs_f32(r.secs), home: front(), title: title_of(front()), mine: None, pushed: (0.0, now), looked: now, grabbed: now,
    };
    let home = input::pointer();
    input::BUSY.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(6));
    let out = match &r.act {
        Do::Hit(l) => rgb(l).and_then(|w| hit(&mut c, w, l, r.times)),
        Do::Follow(l) => rgb(l).and_then(|w| follow(&mut c, w, l)),
        Do::Hold(key, l) => rgb(l).and_then(|w| hold(&mut c, w, l, key)),
        Do::Click(x, y, w) => {
            let p = (x * k, y * k);
            trigger(&mut c, w, rgb, k, r.times, |c| {
                c.mine = Some(p);
                input::tap(p.0, p.1);
                Ok(())
            })
        }
        Do::Key(key, w) => trigger(&mut c, w, rgb, k, r.times, |_| input::tap_key(key)),
    };
    if c.mine.is_some() && out.as_ref().is_ok_and(|o| !o.contains("took the mouse")) {
        input::warp(home.0, home.1);
    }
    input::BUSY.store(false, Ordering::SeqCst);
    // Nothing to react to is mostly a wrong colour. Say which ones there are.
    let there = || cap.region(area.x as u32, area.y as u32, area.w as u32, area.h as u32).map(|f| format!(". Colours in that area now: {}", palette(&f))).unwrap_or_default();
    let out = match out {
        Ok(o) if o.starts_with("it never happened") || o.starts_with("nothing to hit: time") => o + &there(),
        Err(e) if e.starts_with("nothing of the colour") => return Err(e + &there()),
        o => o?,
    };
    if stop.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    let later = title_of(c.home);
    Ok(if later != c.title { format!("{out}. The window is now \"{}\"", clip(&later, 60)) } else { out })
}

fn hit(c: &mut Loop, want: [u8; 3], l: &Look, times: u32) -> Result<String, String> {
    // The click we are waiting to see the effect of: place, size, time.
    let mut last: Option<(f32, f32, f32, Instant)> = None;
    // Where it was on the picture before, when, and how fast it went then.
    let mut track: Option<(Blob, Instant, Option<(f32, f32)>)> = None;
    let (mut hits, mut again) = (0u32, 0u32);
    let (mut seen, mut first, mut latest) = (Instant::now(), None::<Instant>, Instant::now());
    let why = loop {
        let f = match c.next() {
            Ok(f) => f,
            Err(e) => break e,
        };
        let now = Instant::now();
        let v = blobs(grid(&f, want, l.tol, l.not), c.area.x, c.area.y);
        let size = |b: &Blob| b.r.w.max(b.r.h);
        // A target that was just hit may still be on this picture. Give it a moment before trying again.
        let before = last;
        let old = |b: &Blob| before.is_some_and(|p| ((b.x - p.0).powi(2) + (b.y - p.1).powi(2)).sqrt() < p.2.max(size(b)) * 0.4);
        let waiting = last.is_some_and(|p| p.3.elapsed().as_millis() < 130);
        if last.is_some() && !v.iter().any(old) {
            hits += 1;
            latest = now;
            last = None;
            if times > 0 && hits >= times {
                break "all done".into();
            }
        }
        let pick = v.iter().find(|b| !(waiting && old(b)));
        // How it moves, also while waiting. One jump is a new target somewhere else; only a steady pace is a moving one.
        let mut lead = (0.0, 0.0);
        if let Some(b) = pick.or(v.first()) {
            let mut pace = None;
            if let Some((p, at, was)) = track.filter(|(p, ..)| (p.x - b.x).hypot(p.y - b.y) < size(b) * 1.5 && p.cells.abs_diff(b.cells) * 3 < b.cells) {
                let dt = now.duration_since(at).as_secs_f32().max(0.001);
                let v = ((b.x - p.x) / dt, (b.y - p.y) / dt);
                if dt < 0.08 {
                    pace = Some(v);
                    if let Some(w) = was.filter(|w| v.0.hypot(v.1) > 40.0 && (v.0 - w.0).hypot(v.1 - w.1) < v.0.hypot(v.1).max(w.0.hypot(w.1)) * 0.7) {
                        lead = ((v.0 + w.0) / 2.0 * LAG, (v.1 + w.1) / 2.0 * LAG);
                    }
                }
            }
            track = Some((*b, now, pace));
        }
        let Some(b) = pick else {
            if first.is_some() && seen.elapsed().as_millis() > 2500 && !waiting {
                break "no more targets".into();
            }
            if first.is_none() && c.t.elapsed().as_secs() >= 8 {
                return Err(format!("nothing of the colour #{:02x}{:02x}{:02x} showed up in that area for 8 s", want[0], want[1], want[2]));
            }
            continue;
        };
        seen = now;
        if old(b) {
            again += 1;
            if again > 12 && again > hits * 2 {
                break "clicking it changes nothing".into();
            }
        }
        // Aim at where it will be by the time the click lands.
        // The next one is up while the last one is still on the picture: that one was hit too.
        if last.is_some() && !old(b) {
            hits += 1;
            latest = now;
            if times > 0 && hits >= times {
                break "all done".into();
            }
        }
        let p = c.point(b.x + lead.0, b.y + lead.1);
        input::tap(p.0, p.1);
        first.get_or_insert(now);
        last = Some((b.x, b.y, size(b), Instant::now()));
    };
    let Some(first) = first else { return Ok(format!("nothing to hit: {why}")) };
    let each = if hits > 1 { format!(", one every {} ms", latest.duration_since(first).as_millis() / (hits as u128 - 1).max(1)) } else { String::new() };
    Ok(format!("{hits} hit{each}, {again} needed another try; ended because {why}"))
}

fn follow(c: &mut Loop, want: [u8; 3], l: &Look) -> Result<String, String> {
    let mut track: Option<(Blob, Instant)> = None;
    let mut path: std::collections::VecDeque<(Instant, f32, f32)> = Default::default();
    let (mut on, mut all) = (0u32, 0u32);
    let why = loop {
        let f = match c.next() {
            Ok(f) => f,
            Err(e) => break e,
        };
        let now = Instant::now();
        all += 1;
        let v = blobs(grid(&f, want, l.tol, l.not), c.area.x, c.area.y);
        // Stay with the one we were on rather than jumping to whichever is biggest.
        let near = track.and_then(|(p, _)| v.iter().filter(|b| (b.x - p.x).hypot(b.y - p.y) < p.r.w.max(p.r.h) * 2.0 && b.cells * 3 > p.cells).min_by(|a, b| (a.x - p.x).hypot(a.y - p.y).total_cmp(&(b.x - p.x).hypot(b.y - p.y))));
        let Some(b) = near.or(v.first()) else {
            if track.is_some_and(|t| t.1.elapsed().as_millis() > 2500) {
                break "it is gone".into();
            }
            continue;
        };
        on += 1;
        let (mut x, mut y) = (b.x, b.y);
        if track.is_some_and(|(p, at)| now.duration_since(at).as_millis() >= 80 || (b.x - p.x).hypot(b.y - p.y) >= b.r.w.max(b.r.h) * 1.5) {
            path.clear();
        }
        // Its speed over a little while: between two pictures 4 ms apart, the smallest hiccup would look like a leap.
        while path.len() > 1 && now.duration_since(path[1].0).as_millis() >= 40 {
            path.pop_front();
        }
        if let Some((at, px, py)) = path.front() {
            let dt = now.duration_since(*at).as_secs_f32().max(0.004);
            (x, y) = (x + (b.x - px) / dt * LAG, y + (b.y - py) / dt * LAG);
        }
        path.push_back((now, b.x, b.y));
        track = Some((*b, now));
        let p = c.point(x, y);
        input::warp(p.0, p.1);
    };
    if on == 0 {
        return Err(format!("nothing of the colour #{:02x}{:02x}{:02x} showed up in that area", want[0], want[1], want[2]));
    }
    Ok(format!("stayed on it in {on} of {all} pictures; ended because {why}"))
}

fn hold(c: &mut Loop, want: [u8; 3], l: &Look, key: &str) -> Result<String, String> {
    let mut down = false;
    let mut n = 0;
    let why = loop {
        let f = match c.next() {
            Ok(f) => f,
            Err(e) => break e,
        };
        let see = !blobs(grid(&f, want, l.tol, l.not), 0.0, 0.0).is_empty();
        if see != down {
            // Never leave a key down behind a mistake in its name.
            input::set_key(key, see)?;
            down = see;
            n += see as u32;
        }
    };
    if down {
        input::set_key(key, false)?;
    }
    Ok(format!("held {key} {n} times; ended because {why}"))
}

fn trigger(c: &mut Loop, w: &When, rgb: impl Fn(&Look) -> Result<[u8; 3], String>, k: f32, times: u32, mut fire: impl FnMut(&mut Loop) -> Result<(), String>) -> Result<String, String> {
    let want = match w {
        When::Seen(l) | When::Reaches { look: l, .. } => rgb(l)?,
        When::Change => [0; 3],
    };
    let (mut n, mut was, mut at) = (0u32, false, Instant::now());
    let mut before: Option<Vec<u8>> = None;
    let mut old: Vec<(Rect, Instant)> = vec![];
    // The obstacle already dealt with, as (left edge then, speed, when).
    let mut dealt: Option<(f32, f32, Instant)> = None;
    let mut speed = 0f32;
    let why = loop {
        let f = match c.next() {
            Ok(f) => f,
            Err(e) => break e,
        };
        let now = Instant::now();
        let go = match w {
            When::Seen(l) => {
                let see = !blobs(grid(&f, want, l.tol, l.not), 0.0, 0.0).is_empty();
                // Once for each time it shows up, and again if it is still there well after.
                let go = see && (!was || (times != 1 && at.elapsed().as_millis() > 350));
                was = see;
                go
            }
            When::Change => {
                let v = shades(&f);
                let much = before.as_ref().is_some_and(|b| differ(b, &v) > 0.016);
                before = Some(v);
                let go = much && (!was || at.elapsed().as_millis() > 350);
                was = much;
                go
            }
            When::Reaches { look: l, x, early } => {
                let goal = x * k;
                let v = merged(blobs(grid(&f, want, l.tol, l.not), c.area.x, c.area.y), c.area.w * 0.05);
                // Speed from the same obstacle on an earlier picture, evened out over a few of them.
                for r in &v {
                    let twin = old.iter().filter(|(o, t)| (o.w - r.w).abs() < 0.35 * r.w.max(20.0) && (o.x - r.x).abs() < 160.0 && now.duration_since(*t).as_secs_f32() > 0.02).min_by(|a, b| (a.0.x - r.x).abs().total_cmp(&(b.0.x - r.x).abs()));
                    if let Some((o, t)) = twin.filter(|(o, _)| (o.x - r.x).abs() > 1.5 && r.x > c.area.x + 3.0 && r.right() < c.area.right() - 3.0) {
                        let s = (r.x - o.x) / now.duration_since(*t).as_secs_f32();
                        speed = if speed == 0.0 { s } else { speed * 0.7 + s * 0.3 };
                    }
                }
                old.retain(|(_, t)| now.duration_since(*t).as_millis() < 60);
                old.extend(v.iter().map(|r| (*r, now)));
                let ahead = early / 1000.0 + LAG;
                let hit = (speed.abs() > 20.0).then(|| {
                    v.iter().map(|r| if speed < 0.0 { r.x } else { r.right() }).find(|e| {
                        let done = dealt.is_some_and(|(x0, s, t)| (x0 + s * now.duration_since(t).as_secs_f32() - e).abs() < 24.0 + s.abs() * 0.06);
                        let soon = (e + speed * ahead - goal) * speed.signum();
                        // Reached within the next moment, and not long past.
                        !done && soon >= 0.0 && soon < speed.abs() * (0.12 + early / 1000.0)
                    })
                }).flatten();
                if let Some(e) = hit {
                    dealt = Some((e, speed, now));
                }
                hit.is_some()
            }
        };
        if go {
            fire(c)?;
            at = now;
            n += 1;
            if times > 0 && n >= times {
                break "all done".into();
            }
        }
    };
    if n == 0 && !why.contains("stopped") {
        return Ok(format!("it never happened; ended because {why}"));
    }
    Ok(format!("reacted {n} times; ended because {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: u32, h: u32, back: [u8; 3], spots: &[(i32, i32, i32, [u8; 3])]) -> Frame {
        let mut bgra = vec![255u8; (w * h * 4) as usize];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let c = spots.iter().rev().find(|s| (x - s.0).pow(2) + (y - s.1).pow(2) <= s.2 * s.2).map(|s| s.3).unwrap_or(back);
                let i = ((y * w as i32 + x) * 4) as usize;
                bgra[i..i + 3].copy_from_slice(&[c[2], c[1], c[0]]);
            }
        }
        Frame { w, h, bgra }
    }

    #[test]
    fn reads_every_form() {
        let red = Look { color: Color::Rgb([255, 0, 0]), not: false, tol: 30 };
        assert_eq!(parse("click #ff0000 in 10,20,300,200 for 30s x30").unwrap(), Reflex { act: Do::Hit(red.clone()), area: Some([10.0, 20.0, 300.0, 200.0]), secs: 30.0, times: 30 });
        assert_eq!(parse("click like 640,360 in 0, 0, 100, 100").unwrap().act, Do::Hit(Look { color: Color::At(640.0, 360.0), not: false, tol: 30 }));
        assert_eq!(parse("click 640,360 when #ff0000~12 in 0,0,9,9").unwrap(), Reflex { act: Do::Click(640.0, 360.0, When::Seen(Look { tol: 12, ..red.clone() })), area: Some([0.0, 0.0, 9.0, 9.0]), secs: 20.0, times: 1 });
        assert_eq!(parse("key space when not like 5,5 reaches 210 early 90ms in 1,2,3,4 for 60 seconds").unwrap().act, Do::Key("space".into(), When::Reaches { look: Look { color: Color::At(5.0, 5.0), not: true, tol: 40 }, x: 210.0, early: 90.0 }));
        assert_eq!(parse("key space when change in 1,2,3,4").unwrap().act, Do::Key("space".into(), When::Change));
        assert_eq!(parse("hold up while #ff0000 in 1,2,3,4 for 9s").unwrap().act, Do::Hold("up".into(), red.clone()));
        assert_eq!(parse("follow #ff0000").unwrap().act, Do::Follow(red));
        for bad in ["", "click", "click red", "key space", "key space when", "hold up in 1,2,3,4", "click #ff0000 in 1,2", "dance #ff0000", "click #ff0000 quickly"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_targets_and_ignores_specks() {
        let f = picture(900, 500, [40, 90, 200], &[(200, 120, 30, [250, 60, 60]), (700, 400, 18, [250, 60, 60]), (450, 250, 2, [250, 60, 60]), (300, 300, 40, [90, 90, 90])]);
        let v = blobs(grid(&f, [250, 60, 60], 30, false), 100.0, 50.0);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!((v[0].x - 300.0).abs() < 2.0 && (v[0].y - 170.0).abs() < 2.0, "{:?}", v[0]);
        assert!((v[1].x - 800.0).abs() < 2.0 && (v[1].y - 450.0).abs() < 2.0, "{:?}", v[1]);
    }

    #[test]
    fn a_ringed_target_is_hit_in_the_middle() {
        let f = picture(600, 600, [43, 135, 209], &[(320, 210, 48, [149, 195, 232]), (320, 210, 36, [43, 135, 209]), (320, 210, 24, [149, 195, 232]), (320, 210, 10, [43, 135, 209])]);
        let v = blobs(grid(&f, [149, 195, 232], 24, false), 0.0, 0.0);
        assert!((v[0].x - 320.0).abs() < 2.0 && (v[0].y - 210.0).abs() < 2.0, "{v:?}");
    }

    #[test]
    fn notices_a_tick_but_not_a_caret() {
        let plain = dots(&picture(1200, 800, [255; 3], &[]));
        assert!(nudged(&plain, &dots(&picture(1200, 800, [255; 3], &[(300, 300, 12, [0, 90, 200])]))));
        let mut caret = picture(1200, 800, [255; 3], &[]);
        (400..436).for_each(|y| (500..502).for_each(|x| caret.bgra[(y * 1200 + x) * 4..][..3].fill(0)));
        assert!(!nudged(&plain, &dots(&caret)));
    }

    #[test]
    fn names_the_main_colours() {
        assert_eq!(palette(&picture(300, 300, [134, 214, 117], &[(150, 150, 60, [20, 30, 40])])), "#86d675 87%, #141e28 13%");
    }

    #[test]
    fn neighbours_merge_into_one_obstacle() {
        let b = |x: f32, w: f32| Blob { x: x + w / 2.0, y: 10.0, r: Rect::new(x, 0.0, w, 20.0), cells: 9 };
        let v = merged(vec![b(300.0, 20.0), b(100.0, 20.0), b(125.0, 20.0)], 30.0);
        assert_eq!(v.iter().map(|r| (r.x, r.w)).collect::<Vec<_>>(), vec![(100.0, 45.0), (300.0, 20.0)]);
    }
}
