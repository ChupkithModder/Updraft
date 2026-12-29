use crate::gpu::Gpu;
use crate::util::*;
use std::sync::atomic::*;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// Continuously mirrors the desktop into a GPU texture while a session is live, and keeps track of
/// when the picture last changed so callers can wait for the screen to settle instead of sleeping.
pub struct Capture {
    pub gpu: Arc<Gpu>,
    pub latest: ID3D11Texture2D,
    users: Mutex<i32>,
    wake: Condvar,
    pub seq: AtomicU64,
    ready: AtomicBool,
    /// Set when Windows' duplication stays silent although the screen is changing; plain grabs take over.
    blind: AtomicBool,
    t0: Instant,
    last_change_ms: AtomicU64,
    /// Recent changes as (time, rows and columns touched), to tell a running animation from a page still loading.
    marks: Mutex<std::collections::VecDeque<(u64, u64)>>,
    /// Only movement inside this area counts as the screen still changing.
    watch: Mutex<Option<Rect>>,
}
unsafe impl Send for Capture {}
unsafe impl Sync for Capture {}

pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

impl Capture {
    pub fn start(gpu: Arc<Gpu>) -> Res<Arc<Self>> {
        let latest = gpu.texture(gpu.w, gpu.h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32, 1, D3D11_USAGE_DEFAULT, 0, 0, None, 0)?;
        let c = Arc::new(Self {
            gpu, latest, users: Mutex::new(0), wake: Condvar::new(), seq: AtomicU64::new(0),
            ready: AtomicBool::new(false), blind: AtomicBool::new(false), t0: Instant::now(), last_change_ms: AtomicU64::new(0), marks: Mutex::default(), watch: Mutex::new(None),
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
    fn wanted(&self) -> bool {
        *self.users.lock().unwrap() > 0
    }

    fn run(&self) {
        let mut dup: Option<IDXGIOutputDuplication> = None;
        let mut first = true;
        let mut fails = 0;
        let mut probe: Option<Frame> = None;
        // For tests: behave like a PC where duplication delivers nothing.
        let deaf = std::env::var_os("UPDRAFT_DEAF").is_some();
        let (mut probed, mut heard, mut strikes) = (Instant::now(), Instant::now(), 0);
        let mut since = Instant::now();
        let mut rects = vec![RECT::default(); 512];
        let screen = (self.gpu.w * self.gpu.h) as f32;
        loop {
            if !self.wanted() {
                dup = None;
                self.ready.store(false, Ordering::SeqCst);
                let mut g = self.users.lock().unwrap();
                while *g <= 0 {
                    g = self.wake.wait(g).unwrap();
                }
            }
            if dup.is_none() {
                first = true;
                since = Instant::now();
                let Some(out) = &self.gpu.output else { std::thread::sleep(Duration::from_millis(500)); continue };
                match unsafe { out.DuplicateOutput(&self.gpu.dev) } {
                    Ok(d) => dup = Some(d),
                    Err(e) => {
                        log(format!("duplicate output: {e}"));
                        std::thread::sleep(Duration::from_millis(150));
                        continue;
                    }
                }
            }
            let d = dup.as_ref().unwrap();
            // Windows sends nothing while the screen is still, so take the first picture ourselves.
            if first && since.elapsed().as_millis() >= 25 {
                if let Ok(f) = plain_grab(0, 0, self.gpu.w, self.gpu.h) {
                    let _g = self.gpu.lock.lock().unwrap();
                    unsafe { self.gpu.ctx.UpdateSubresource(&self.latest, 0, None, f.bgra.as_ptr() as _, f.w * 4, 0) };
                    drop(_g);
                    self.seq.fetch_add(1, Ordering::SeqCst);
                    self.ready.store(true, Ordering::SeqCst);
                }
                first = false;
            }
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res = None;
            // Never wait inside this call: it holds the device lock, which would stall the overlay.
            let got = if deaf { Err(DXGI_ERROR_WAIT_TIMEOUT.into()) } else { unsafe { d.AcquireNextFrame(0, &mut info, &mut res) } };
            match got {
                Ok(()) => {
                    // The very first frame can arrive empty; only a presented one counts.
                    if info.LastPresentTime != 0 {
                        (probe, heard, strikes) = (None, Instant::now(), 0);
                        if self.blind.swap(false, Ordering::SeqCst) {
                            log("desktop duplication is back");
                        }
                        let mut area = if first { screen } else { 0.0 };
                        let mut cells = 0u64;
                        let watch = *self.watch.lock().unwrap();
                        if !first && info.TotalMetadataBufferSize > 0 {
                            let mut used = 0u32;
                            let cap = (rects.len() * std::mem::size_of::<RECT>()) as u32;
                            if unsafe { d.GetFrameDirtyRects(cap, rects.as_mut_ptr(), &mut used) }.is_ok() {
                                let own = OWN.lock().unwrap().clone();
                                for r in &rects[..used as usize / std::mem::size_of::<RECT>()] {
                                    if own.iter().any(|o| r.left as f32 >= o.x - 8.0 && r.top as f32 >= o.y - 8.0 && r.right as f32 <= o.right() + 8.0 && r.bottom as f32 <= o.bottom() + 8.0) {
                                        continue;
                                    }
                                    let (mut l, mut t, mut rr, mut b) = (r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
                                    if let Some(w) = watch {
                                        (l, t, rr, b) = (l.max(w.x), t.max(w.y), rr.min(w.right()), b.min(w.bottom()));
                                    }
                                    area += (rr - l).max(0.0) * (b - t).max(0.0);
                                    if rr > l && b > t {
                                        cells |= cells_of(l / self.gpu.w as f32, t / self.gpu.h as f32, rr / self.gpu.w as f32, b / self.gpu.h as f32);
                                    }
                                }
                            } else {
                                area = screen;
                            }
                        }
                        if let Some(Ok(tex)) = res.as_ref().map(|r| r.cast::<ID3D11Texture2D>()) {
                            if first {
                                let mut d = D3D11_TEXTURE2D_DESC::default();
                                unsafe { tex.GetDesc(&mut d) };
                                log(format!("capture source {}x{} format {} protected {}", d.Width, d.Height, d.Format.0, info.ProtectedContentMaskedOut.0));
                            }
                            let _g = self.gpu.lock.lock().unwrap();
                            unsafe { self.gpu.ctx.CopyResource(&self.latest, &tex) };
                        }
                        self.seq.fetch_add(1, Ordering::SeqCst);
                        // A blinking caret or a clock tick is not "the screen is still changing".
                        if area > screen * 0.0025 {
                            self.mark(cells);
                        }
                        first = false;
                        self.ready.store(true, Ordering::SeqCst);
                    }
                    let _ = unsafe { d.ReleaseFrame() };
                    std::thread::sleep(Duration::from_millis(3));
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    // Silence normally means a still screen, but on some PCs duplication goes deaf. Look for ourselves.
                    let blind = self.blind.load(Ordering::SeqCst);
                    if !first && heard.elapsed().as_millis() > 60 && probed.elapsed().as_millis() >= if blind { 30 } else { 80 } {
                        if let Ok(now) = shrunk_grab(self.gpu.w, self.gpu.h, PROBE.0, PROBE.1) {
                            let (part, cells) = probe.as_ref().map(|old| self.compare(old, &now)).unwrap_or((0.0, 0));
                            if part > 0.0025 {
                                strikes += 1;
                                self.mark(cells);
                                if strikes == 2 && !blind {
                                    log("desktop duplication misses changes, switching to plain grabs");
                                    self.blind.store(true, Ordering::SeqCst);
                                }
                                if let Ok(f) = plain_grab(0, 0, self.gpu.w, self.gpu.h) {
                                    let _g = self.gpu.lock.lock().unwrap();
                                    unsafe { self.gpu.ctx.UpdateSubresource(&self.latest, 0, None, f.bgra.as_ptr() as _, f.w * 4, 0) };
                                    drop(_g);
                                    self.seq.fetch_add(1, Ordering::SeqCst);
                                }
                            }
                            probe = Some(now);
                        }
                        probed = Instant::now();
                    }
                    std::thread::sleep(Duration::from_millis(4))
                }
                Err(e) => {
                    if fails < 5 {
                        log(format!("capture lost: {e}"));
                    }
                    fails += 1;
                    dup = None;
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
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

    /// How much of the screen differs between two shrunken grabs, inside the watched area, and which grid squares.
    fn compare(&self, a: &Frame, b: &Frame) -> (f32, u64) {
        let (kx, ky) = (self.gpu.w as f32 / a.w as f32, self.gpu.h as f32 / a.h as f32);
        let watch = *self.watch.lock().unwrap();
        let (mut n, mut cells) = (0u32, 0u64);
        for (i, (p, q)) in a.bgra.chunks_exact(4).zip(b.bgra.chunks_exact(4)).enumerate() {
            if p[0].abs_diff(q[0]).max(p[1].abs_diff(q[1])).max(p[2].abs_diff(q[2])) < 10 {
                continue;
            }
            let (x, y) = (i as u32 % a.w, i as u32 / a.w);
            if watch.is_none_or(|w| w.has(x as f32 * kx, y as f32 * ky)) {
                n += 1;
                cells |= 1 << ((y * 8 / a.h) * 8 + x * 8 / a.w);
            }
        }
        (n as f32 / (a.w * a.h) as f32, cells)
    }

    pub fn watch(&self, r: Option<Rect>) {
        *self.watch.lock().unwrap() = r;
    }

    /// Windows' screen feed is silent just now, so `seq` misses small changes. Whoever waits for one has to look.
    pub fn is_blind(&self) -> bool {
        self.blind.load(Ordering::SeqCst)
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
        let live = self.wait_ready(350) && !self.blind.load(Ordering::SeqCst);
        let x = x.min(self.gpu.w - 1);
        let y = y.min(self.gpu.h - 1);
        let w = w.clamp(1, self.gpu.w - x);
        let h = h.clamp(1, self.gpu.h - y);
        if !live {
            return plain_grab(x, y, w, h);
        }
        Ok(Frame { w, h, bgra: self.gpu.read(&self.latest, x, y, w, h)? })
    }
}

/// Which squares of an 8 by 8 grid over the screen a rectangle touches, given in fractions of the screen.
fn cells_of(l: f32, t: f32, r: f32, b: f32) -> u64 {
    let i = |v: f32| ((v * 8.0) as i32).clamp(0, 7);
    let mut m = 0;
    for y in i(t)..=i(b - 0.001) {
        for x in i(l)..=i(r - 0.001) {
            m |= 1u64 << (y * 8 + x);
        }
    }
    m
}

/// Where the overlay is drawing. Its glow repaints all the time and says nothing about the apps below.
pub static OWN: Mutex<Vec<Rect>> = Mutex::new(vec![]);

/// Size of the small pictures compared to notice changes.
const PROBE: (u32, u32) = (640, 360);

/// Slower GDI copy for the moments when duplication has nothing to give.
fn plain_grab(x: u32, y: u32, w: u32, h: u32) -> Res<Frame> {
    gdi_grab((x, y, w, h), w, h)
}

fn shrunk_grab(sw: u32, sh: u32, w: u32, h: u32) -> Res<Frame> {
    gdi_grab((0, 0, sw, sh), w, h)
}

fn gdi_grab((x, y, sw, sh): (u32, u32, u32, u32), w: u32, h: u32) -> Res<Frame> {
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let sdc = GetDC(None);
        let dc = CreateCompatibleDC(Some(sdc));
        let bm = CreateCompatibleBitmap(sdc, w as i32, h as i32);
        let old = SelectObject(dc, bm.into());
        let r = if (sw, sh) == (w, h) {
            BitBlt(dc, 0, 0, w as i32, h as i32, Some(sdc), x as i32, y as i32, SRCCOPY)
        } else {
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchBlt(dc, 0, 0, w as i32, h as i32, Some(sdc), x as i32, y as i32, sw as i32, sh as i32, SRCCOPY).ok()
        };
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        GetDIBits(dc, bm, 0, h, Some(bgra.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        SelectObject(dc, old);
        let _ = DeleteObject(bm.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, sdc);
        r?;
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
