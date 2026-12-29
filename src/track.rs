//! What moves on the screen, as whoever acts on it needs to know. The capture feeds it, the same way on every system.
use crate::motion::{Effect, Land, Landing, Motion, Shot};
use crate::util::*;
use std::sync::atomic::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Tracker {
    size: (f32, f32),
    t0: Instant,
    motion: Mutex<Motion>,
    /// Only movement inside this area counts as the screen still changing.
    watch: Mutex<Option<Rect>>,
    /// The row of tabs of the browser in front, where the loading wheel turns.
    tabs: Mutex<Option<Rect>>,
}

fn tracing() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("UPDRAFT_TRACE").is_some())
}

/// Keeps what the motion tracker sees, to go through it again later: see `replay` in motion.rs. Only for tests.
fn trace(kind: u8, t: u64, rest: &[&[u8]]) {
    use std::io::Write;
    static OUT: std::sync::OnceLock<Option<Mutex<std::io::BufWriter<std::fs::File>>>> = std::sync::OnceLock::new();
    if let Some(o) = OUT.get_or_init(|| std::env::var_os("UPDRAFT_TRACE").and_then(|p| std::fs::File::create(p).ok()).map(|f| Mutex::new(std::io::BufWriter::new(f)))) {
        let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut o = o.lock().unwrap();
        let _ = o.write_all(&[kind]).and_then(|_| o.write_all(&t.to_le_bytes())).and_then(|_| o.write_all(&clock.to_le_bytes()));
        for r in rest {
            let _ = o.write_all(r);
        }
        let _ = o.flush();
    }
}

impl Tracker {
    pub fn new(size: (f32, f32)) -> Self {
        Self { size, t0: Instant::now(), motion: Mutex::default(), watch: Mutex::new(None), tabs: Mutex::new(None) }
    }

    pub fn now_ms(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    /// Forget everything: nobody has been looking for a while.
    pub fn restart(&self) {
        let mut m = Motion::default();
        m.start(self.now_ms());
        *self.motion.lock().unwrap() = m;
    }

    pub fn tab_strip(&self) -> Option<Rect> {
        *self.tabs.lock().unwrap()
    }

    /// The latest small picture. `own` is where our overlay is drawing.
    pub fn feed(&self, s: &Option<Shot>, own: &Mutex<Vec<Rect>>) {
        let Some(s) = s.clone() else { return };
        let (watch, own) = (*self.watch.lock().unwrap(), own.lock().unwrap().clone());
        let mut m = self.motion.lock().unwrap();
        m.mask(self.size.0, self.size.1, watch, &own);
        let now = self.now_ms();
        if tracing() {
            let n = |v: usize| (v as u32).to_le_bytes();
            trace(b'F', now, &[&m.seen(), &m.crop().iter().flat_map(|v| n(*v)).collect::<Vec<u8>>(), &n(s.w), &n(s.h), &n(s.strip_w), &n(s.strip.len()), &s.dots, &s.strip]);
        }
        m.feed(now, s);
    }

    /// An action is about to happen. What it does shows in `effect`.
    pub fn begin(&self) {
        let mut m = self.motion.lock().unwrap();
        let now = self.now_ms();
        trace(b'B', now, &[]);
        m.begin(now);
    }
    /// This is what will be clicked; that it lights up is no answer yet.
    pub fn touch(&self, r: Rect) {
        let (w, h) = self.size;
        let v: Vec<u8> = [r.x, r.y, r.w, r.h, w, h].iter().flat_map(|v| (*v as i32).to_le_bytes()).collect();
        trace(b'T', self.now_ms(), &[&v]);
        self.motion.lock().unwrap().touch(w, h, r);
    }
    /// Begin to wait for the effect of what was done `ago` ms ago.
    pub fn landing(&self, ago: u64, set: impl FnOnce(&mut Landing)) -> Landing {
        let now = self.now_ms();
        let mut l = Landing::new(now.saturating_sub(ago), 450, 1100);
        set(&mut l);
        let v: Vec<u8> = [ago, l.patience, l.most, l.spin, l.quiet, l.toggle as u64, l.game as u64, l.page as u64].iter().flat_map(|v| (*v as u32).to_le_bytes()).collect();
        trace(b'L', now, &[&v]);
        l
    }
    /// Notes how it ended in the recording, to compare with a replay.
    pub fn landed(&self, ms: u64, how: Land) {
        let mut name = format!("{how:?}").into_bytes();
        name.resize(8, b' ');
        trace(b'E', self.now_ms(), &[&(ms as u32).to_le_bytes(), &name]);
    }

    pub fn step(&self, l: &mut Landing) -> Option<Land> {
        l.step(self.now_ms(), &self.motion.lock().unwrap())
    }
    pub fn effect(&self) -> Effect {
        self.motion.lock().unwrap().effect()
    }
    /// Something moves on this screen all by itself.
    pub fn lively(&self) -> bool {
        self.motion.lock().unwrap().lively()
    }
    /// It keeps moving the way it did a while ago, so it will not come to rest.
    pub fn steady(&self) -> bool {
        self.motion.lock().unwrap().steady(self.now_ms())
    }
    /// The browser in front is loading a page.
    pub fn loading(&self) -> bool {
        self.motion.lock().unwrap().loading()
    }
    /// The latest small grey picture.
    pub fn dots(&self) -> Vec<u8> {
        self.motion.lock().unwrap().dots()
    }
    pub fn tabs(&self, r: Option<Rect>) {
        *self.tabs.lock().unwrap() = r;
    }

    pub fn watch(&self, r: Option<Rect>) {
        *self.watch.lock().unwrap() = r;
    }

    /// Milliseconds since something last moved that does not move by itself.
    pub fn still_for(&self) -> u64 {
        self.motion.lock().unwrap().calm(self.now_ms())
    }

    /// Return once nothing unusual has moved for `quiet` ms, or after `max` ms.
    /// False when the screen was still moving after `max`, or will go on moving for ever.
    pub fn settle(&self, quiet: u64, max: u64, stop: &AtomicBool) -> bool {
        let t = Instant::now();
        while (t.elapsed().as_millis() as u64) < max && !stop.load(Ordering::Relaxed) {
            let e = t.elapsed().as_millis() as u64;
            if e >= quiet && self.still_for() >= quiet {
                return true;
            }
            if e >= quiet && self.steady() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        false
    }
}
