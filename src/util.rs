use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

#[cfg(windows)]
pub type Res<T> = windows::core::Result<T>;
#[cfg(not(windows))]
pub type Res<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[cfg(windows)]
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn clip(s: &str, max: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        let mut t: String = one.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    /// The same with this much more on every side.
    pub fn grow(&self, x: f32, y: f32) -> Rect {
        Rect::new(self.x - x, self.y - y, self.w + 2.0 * x, self.h + 2.0 * y)
    }
    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }
}

fn log_file() -> &'static Mutex<Option<std::fs::File>> {
    static F: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();
    F.get_or_init(|| {
        let p = crate::config::home().join("updraft.log");
        if std::fs::metadata(&p).map(|m| m.len() > 2_000_000).unwrap_or(false) {
            let _ = std::fs::rename(&p, p.with_extension("old.log"));
        }
        Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(p).ok())
    })
}

pub fn started() -> Instant {
    static T: OnceLock<Instant> = OnceLock::new();
    *T.get_or_init(Instant::now)
}

pub fn log(msg: impl AsRef<str>) {
    let t = started().elapsed().as_secs_f32();
    if let Ok(mut g) = log_file().lock() {
        if let Some(f) = g.as_mut() {
            let _ = writeln!(f, "[{t:9.3}] {}", msg.as_ref());
        }
    }
}
