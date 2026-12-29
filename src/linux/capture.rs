//! Pictures of the screen over X11, and keeping track of when it last changed so callers can wait for it to
//! settle instead of sleeping. Our own overlay is taken out of every picture.
use crate::gpu::Gpu;
use crate::util::*;
use crate::x::{self, x};
use std::sync::atomic::*;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::composite::ConnectionExt as _;
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, MapState};

pub struct Capture {
    pub gpu: Arc<Gpu>,
    users: Mutex<i32>,
    wake: Condvar,
    pub seq: AtomicU64,
    ready: AtomicBool,
    t0: Instant,
    last_change_ms: AtomicU64,
    /// Recent changes as (time, rows and columns touched), to tell a running animation from a page still loading.
    marks: Mutex<std::collections::VecDeque<(u64, u64)>>,
    /// Only movement inside this area counts as the screen still changing.
    watch: Mutex<Option<Rect>>,
}

pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

/// Where the overlay is drawing. Its glow repaints all the time and says nothing about the apps below.
pub static OWN: Mutex<Vec<Rect>> = Mutex::new(vec![]);

/// A shared memory segment the X server writes pictures into.
struct Shm {
    seg: u32,
    ptr: *mut u8,
    len: usize,
}
unsafe impl Send for Shm {}

impl Shm {
    fn new(len: usize) -> Option<Self> {
        let x = x();
        unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
            if id < 0 {
                return None;
            }
            let ptr = libc::shmat(id, std::ptr::null(), 0) as *mut u8;
            let seg = x.c.generate_id().ok()?;
            let ok = ptr as isize != -1 && x.c.shm_attach(seg, id as u32, false).ok().and_then(|c| c.check().ok()).is_some();
            // Gone by itself once both sides have let go.
            libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut());
            ok.then_some(Self { seg, ptr, len })
        }
    }
}

static SHM: Mutex<Option<Shm>> = Mutex::new(None);

/// Exactly what is on the screen, overlay and all.
fn screen(x0: u32, y0: u32, w: u32, h: u32) -> Res<Vec<u8>> {
    let x = x();
    let need = (w * h * 4) as usize;
    let mut shm = SHM.lock().unwrap();
    if shm.is_none() {
        *shm = Shm::new(x.w as usize * x.h as usize * 4);
    }
    if let Some(s) = shm.as_ref().filter(|s| s.len >= need) {
        x.c.shm_get_image(x.root, x0 as i16, y0 as i16, w as u16, h as u16, !0, ImageFormat::Z_PIXMAP.into(), s.seg, 0)?.reply()?;
        return Ok(unsafe { std::slice::from_raw_parts(s.ptr, need) }.to_vec());
    }
    let r = x.c.get_image(ImageFormat::Z_PIXMAP, x.root, x0 as i16, y0 as i16, w as u16, h as u16, !0)?.reply()?;
    Ok(r.data)
}

/// Repaint the places our overlay covers from the other windows' own contents, bottom to top.
fn without_overlay(bgra: &mut [u8], x0: i32, y0: i32, w: i32, h: i32) {
    let x = x();
    let ours = x::OVERLAYS.lock().unwrap().clone();
    let holes: Vec<(i32, i32, i32, i32)> = ours
        .iter()
        .filter(|o| x::viewable(**o))
        .filter_map(|o| x::inner(*o))
        .filter_map(|(l, t, ww, hh)| {
            let (a, b, c, d) = (l.max(x0), t.max(y0), (l + ww).min(x0 + w), (t + hh).min(y0 + h));
            (c > a && d > b).then_some((a, b, c, d))
        })
        .collect();
    if holes.is_empty() {
        return;
    }
    // Bare desktop first: the wallpaper, or black where nothing set one.
    let wall = x.c.intern_atom(false, b"_XROOTPMAP_ID").ok().and_then(|c| c.reply().ok()).and_then(|a| x::words(x.root, a.atom).first().copied());
    for &(a, b, c, d) in &holes {
        let img = wall.and_then(|p| x.c.get_image(ImageFormat::Z_PIXMAP, p, a as i16, b as i16, (c - a) as u16, (d - b) as u16, !0).ok()?.reply().ok());
        for row in 0..(d - b) as usize {
            let at = (((b - y0) as usize + row) * w as usize + (a - x0) as usize) * 4;
            let out = &mut bgra[at..at + (c - a) as usize * 4];
            match &img {
                Some(i) => out.copy_from_slice(&i.data[row * out.len()..][..out.len()]),
                None => out.fill(0),
            }
        }
    }
    let Some(tree) = x.c.query_tree(x.root).ok().and_then(|c| c.reply().ok()) else { return };
    for win in tree.children {
        if ours.contains(&win) {
            continue;
        }
        let Some(at) = x.c.get_window_attributes(win).ok().and_then(|c| c.reply().ok()) else { continue };
        if at.map_state != MapState::VIEWABLE || at.class == x11rb::protocol::xproto::WindowClass::INPUT_ONLY {
            continue;
        }
        let Some(g) = x.c.get_geometry(win).ok().and_then(|c| c.reply().ok()) else { continue };
        let bw = g.border_width as i32;
        let (l, t, ww, hh) = (g.x as i32, g.y as i32, g.width as i32 + 2 * bw, g.height as i32 + 2 * bw);
        for &(a, b, c, d) in &holes {
            let (a, b, c, d) = (a.max(l), b.max(t), c.min(l + ww), d.min(t + hh));
            if c <= a || d <= b {
                continue;
            }
            // Only works while a compositing manager keeps the contents; without one the picture is left as it is.
            let Ok(pix) = x.c.generate_id() else { continue };
            if x.c.composite_name_window_pixmap(win, pix).ok().and_then(|c| c.check().ok()).is_none() {
                continue;
            }
            let got = x.c.get_image(ImageFormat::Z_PIXMAP, pix, (a - l) as i16, (b - t) as i16, (c - a) as u16, (d - b) as u16, !0).ok().and_then(|c| c.reply().ok());
            let _ = x.c.free_pixmap(pix);
            let Some(img) = got else { continue };
            let (cw, alpha) = ((c - a) as usize, g.depth == 32);
            for (row, line) in img.data.chunks_exact(cw * 4).enumerate() {
                let at = (((b - y0) as usize + row) * w as usize + (a - x0) as usize) * 4;
                let out = &mut bgra[at..at + cw * 4];
                if !alpha {
                    out.copy_from_slice(line);
                    continue;
                }
                for (o, p) in out.chunks_exact_mut(4).zip(line.chunks_exact(4)) {
                    let k = 255 - p[3] as u32;
                    (0..3).for_each(|i| o[i] = (p[i] as u32 + o[i] as u32 * k / 255).min(255) as u8);
                }
            }
        }
    }
}

impl Capture {
    pub fn start(gpu: Arc<Gpu>) -> Res<Arc<Self>> {
        // Fails early, with a readable message, on a display we cannot read.
        screen(0, 0, 1, 1)?;
        let c = Arc::new(Self {
            gpu, users: Mutex::new(0), wake: Condvar::new(), seq: AtomicU64::new(0), ready: AtomicBool::new(false),
            t0: Instant::now(), last_change_ms: AtomicU64::new(0), marks: Mutex::default(), watch: Mutex::new(None),
        });
        let k = c.clone();
        std::thread::Builder::new().name("capture".into()).spawn(move || k.run()).unwrap();
        Ok(c)
    }

    pub fn acquire(&self) {
        *self.users.lock().unwrap() += 1;
        self.wake.notify_all();
    }
    pub fn release(&self) {
        *self.users.lock().unwrap() -= 1;
    }

    fn run(&self) {
        let mut last: Option<Vec<u8>> = None;
        loop {
            {
                let mut g = self.users.lock().unwrap();
                if *g <= 0 {
                    last = None;
                    self.ready.store(false, Ordering::SeqCst);
                    while *g <= 0 {
                        g = self.wake.wait(g).unwrap();
                    }
                }
            }
            match screen(0, 0, self.gpu.w, self.gpu.h) {
                Ok(now) => {
                    let (changed, part, cells) = match &last {
                        Some(old) => self.compare(old, &now),
                        None => (true, 0.0, 0),
                    };
                    if changed {
                        self.seq.fetch_add(1, Ordering::SeqCst);
                    }
                    // A blinking caret or a clock tick is not "the screen is still changing".
                    if part > 0.0025 {
                        self.mark(cells);
                    }
                    last = Some(now);
                    self.ready.store(true, Ordering::SeqCst);
                }
                Err(e) => log(format!("capture: {e}")),
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn mark(&self, cells: u64) {
        let now = self.t0.elapsed().as_millis() as u64;
        self.last_change_ms.store(now, Ordering::SeqCst);
        let mut m = self.marks.lock().unwrap();
        m.push_back((now, cells));
        while m.front().is_some_and(|x| now - x.0 > 1200) {
            m.pop_front();
        }
    }

    /// Did anything change, how much of the screen inside the watched area, and in which grid squares.
    fn compare(&self, a: &[u8], b: &[u8]) -> (bool, f32, u64) {
        const STEP: usize = 3;
        let (w, h) = (self.gpu.w as usize, self.gpu.h as usize);
        let watch = *self.watch.lock().unwrap();
        let own = OWN.lock().unwrap().clone();
        let (mut n, mut cells, mut any) = (0u32, 0u64, false);
        for y in (0..h).step_by(STEP) {
            let row = y * w * 4..(y + 1) * w * 4;
            if a[row.clone()] == b[row.clone()] {
                continue;
            }
            for x in (0..w).step_by(STEP) {
                let i = row.start + x * 4;
                if a[i].abs_diff(b[i]).max(a[i + 1].abs_diff(b[i + 1])).max(a[i + 2].abs_diff(b[i + 2])) < 10 {
                    continue;
                }
                let (fx, fy) = (x as f32, y as f32);
                if own.iter().any(|o| o.has(fx, fy)) {
                    continue;
                }
                any = true;
                if watch.is_none_or(|r| r.has(fx, fy)) {
                    n += 1;
                    cells |= 1 << ((y * 8 / h) * 8 + x * 8 / w);
                }
            }
        }
        (any, n as f32 / ((w / STEP) * (h / STEP)) as f32, cells)
    }

    pub fn watch(&self, r: Option<Rect>) {
        *self.watch.lock().unwrap() = r;
    }

    /// Never on Linux: pictures are compared, so `seq` sees every change.
    pub fn is_blind(&self) -> bool {
        false
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    pub fn wait_ready(&self, ms: u64) -> bool {
        let t = Instant::now();
        while !self.is_ready() {
            if t.elapsed().as_millis() as u64 > ms {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        true
    }

    /// Milliseconds since a meaningful part of the screen last changed.
    pub fn still_for(&self) -> u64 {
        (self.t0.elapsed().as_millis() as u64).saturating_sub(self.last_change_ms.load(Ordering::SeqCst))
    }

    /// Has one large area been repainting steadily for the last 600 ms, and nothing outside it?
    pub fn looping(&self) -> bool {
        let now = self.t0.elapsed().as_millis() as u64;
        let m = self.marks.lock().unwrap();
        let (mut old, mut new, mut n) = (0u64, 0u64, 0);
        for (t, c) in m.iter().filter(|x| now.saturating_sub(x.0) <= 600) {
            n += 1;
            if now - t > 300 {
                old |= c;
            } else {
                new |= c;
            }
        }
        // Small areas are more likely a loading spinner, and that is worth waiting for.
        n >= 7 && old == new && old.count_ones() >= 6
    }

    /// Return once nothing has moved for `quiet` ms, or after `max` ms.
    /// False when the screen was still moving after `max`.
    pub fn settle(&self, quiet: u64, max: u64, stop: &AtomicBool) -> bool {
        let t = Instant::now();
        while (t.elapsed().as_millis() as u64) < max && !stop.load(Ordering::Relaxed) {
            let e = t.elapsed().as_millis() as u64;
            if e >= quiet && self.still_for() >= quiet {
                return true;
            }
            // A game or video repaints the same large area for ever. Waiting longer would show nothing new.
            if e >= 700 && self.looping() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        false
    }

    pub fn grab(&self) -> Res<Frame> {
        self.region(0, 0, self.gpu.w, self.gpu.h)
    }

    pub fn region(&self, x: u32, y: u32, w: u32, h: u32) -> Res<Frame> {
        let x = x.min(self.gpu.w - 1);
        let y = y.min(self.gpu.h - 1);
        let w = w.clamp(1, self.gpu.w - x);
        let h = h.clamp(1, self.gpu.h - y);
        let mut bgra = screen(x, y, w, h)?;
        if !crate::config::flag("show_in_recordings") {
            without_overlay(&mut bgra, x as i32, y as i32, w as i32, h as i32);
        }
        Ok(Frame { w, h, bgra })
    }
}


impl Frame {
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Frame {
        let (x, y) = (x.min(self.w - 1), y.min(self.h - 1));
        let (w, h) = (w.clamp(1, self.w - x), h.clamp(1, self.h - y));
        let bgra = (y..y + h).flat_map(|r| &self.bgra[((r * self.w + x) * 4) as usize..((r * self.w + x + w) * 4) as usize]).copied().collect();
        Frame { w, h, bgra }
    }

    pub fn resized(&self, w: u32, h: u32) -> Frame {
        use fast_image_resize as fr;
        if (w, h) == (self.w, self.h) {
            return Frame { w, h, bgra: self.bgra.clone() };
        }
        let src = fr::images::ImageRef::new(self.w, self.h, &self.bgra, fr::PixelType::U8x4).unwrap();
        let mut dst = fr::images::Image::new(w, h, fr::PixelType::U8x4);
        let mut r = fr::Resizer::new();
        let o = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Hamming)).use_alpha(false);
        r.resize(&src, &mut dst, &o).unwrap();
        Frame { w, h, bgra: dst.into_vec() }
    }

    pub fn jpeg(&self, quality: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(200_000);
        let e = jpeg_encoder::Encoder::new(&mut out, quality);
        let _ = e.encode(&self.bgra, self.w as u16, self.h as u16, jpeg_encoder::ColorType::Bgra);
        out
    }

    pub fn png(&self, path: &std::path::Path) -> std::io::Result<()> {
        let f = std::fs::File::create(path)?;
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), self.w, self.h);
        e.set_color(png::ColorType::Rgb);
        e.set_compression(png::Compression::Fast);
        let mut w = e.write_header()?;
        let rgb: Vec<u8> = self.bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        w.write_image_data(&rgb)?;
        Ok(())
    }
}
