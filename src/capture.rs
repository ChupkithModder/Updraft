use crate::gpu::Gpu;
use crate::motion::{thin, Shot};
use crate::track::Tracker;
use crate::util::*;
use std::sync::atomic::*;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

/// Continuously mirrors the desktop into a GPU texture while a session is live, and keeps track of what moves
/// on it, so callers can wait for the effect of an action instead of sleeping.
pub struct Capture {
    pub gpu: Arc<Gpu>,
    pub latest: ID3D11Texture2D,
    users: Mutex<i32>,
    wake: Condvar,
    pub seq: AtomicU64,
    ready: AtomicBool,
    /// Set when Windows' duplication stays silent although the screen is changing; plain grabs take over.
    blind: AtomicBool,
    track: Tracker,
    /// When the apps on screen drew something large, to tell how smoothly a game runs.
    drawn: Mutex<std::collections::VecDeque<u64>>,
}
unsafe impl Send for Capture {}
unsafe impl Sync for Capture {}

pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

impl std::ops::Deref for Capture {
    type Target = Tracker;
    fn deref(&self) -> &Tracker {
        &self.track
    }
}

impl Capture {
    pub fn start(gpu: Arc<Gpu>) -> Res<Arc<Self>> {
        let latest = gpu.texture(gpu.w, gpu.h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32, 1, D3D11_USAGE_DEFAULT, 0, 0, None, 0)?;
        let gpu_size = (gpu.w as f32, gpu.h as f32);
        let c = Arc::new(Self {
            gpu, latest, users: Mutex::new(0), wake: Condvar::new(), seq: AtomicU64::new(0),
            ready: AtomicBool::new(false), blind: AtomicBool::new(false), track: Tracker::new(gpu_size), drawn: Mutex::default(),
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
        let staging = self.gpu.texture(self.gpu.w, self.gpu.h, DXGI_FORMAT_B8G8R8A8_UNORM, 0, 1, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32, 0, None, 0).ok();
        let mut dup: Option<IDXGIOutputDuplication> = None;
        let mut tried: Option<Instant> = None;
        let mut first = true;
        let mut fails = 0;
        let mut probe: Option<Frame> = None;
        // For tests: behave like a PC where duplication delivers nothing.
        let deaf = std::env::var_os("UPDRAFT_DEAF").is_some();
        let (mut probed, mut heard, mut strikes) = (Instant::now(), Instant::now(), 0);
        let mut since = Instant::now();
        let mut rects = vec![RECT::default(); 512];
        // The latest small picture, the frame it was made from, and a copy still on its way from the graphics card.
        let (mut shot, mut shot_of, mut coming): (Option<Shot>, u64, Option<u64>) = (None, 0, None);
        let mut fed = Instant::now();
        loop {
            if !self.wanted() {
                (dup, tried, shot, coming, probe) = (None, None, None, None, None);
                self.ready.store(false, Ordering::SeqCst);
                let mut g = self.users.lock().unwrap();
                while *g <= 0 {
                    g = self.wake.wait(g).unwrap();
                }
                drop(g);
                self.track.restart();
                // The feed that was silent before mostly still is. Its first real frame says otherwise.
                strikes = 0;
            }
            if dup.is_none() && tried.is_none_or(|t| t.elapsed().as_millis() > 400) {
                tried = Some(Instant::now());
                if let Some(out) = &self.gpu.output {
                    match unsafe { out.DuplicateOutput(&self.gpu.dev) } {
                        Ok(d) => {
                            (dup, first, since, heard) = (Some(d), true, Instant::now(), Instant::now());
                            fails = 0;
                        }
                        Err(e) => {
                            // Games going full screen refuse this for a while. Plain grabs still work then.
                            if fails == 0 {
                                log(format!("duplicate output: {e}"));
                            }
                            fails += 1;
                        }
                    }
                }
                if dup.is_none() {
                    self.blind.store(true, Ordering::SeqCst);
                }
            }
            if let Some(d) = dup.clone() {
                // Windows sends nothing while the screen is still, so take the first picture ourselves.
                if first && since.elapsed().as_millis() >= 25 {
                    if let Ok(f) = plain_grab(0, 0, self.gpu.w, self.gpu.h) {
                        self.take(&f);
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
                            if !first && self.large(&d, &info, &mut rects) {
                                let (now, mut v) = (self.track.now_ms(), self.drawn.lock().unwrap());
                                v.push_back(now);
                                while v.front().is_some_and(|t| now - t > 30_000) {
                                    v.pop_front();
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
                            first = false;
                            self.ready.store(true, Ordering::SeqCst);
                        }
                        let _ = unsafe { d.ReleaseFrame() };
                    }
                    Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                        // Silence normally means a still screen, but on some PCs duplication goes deaf. Look for ourselves.
                        if !first && !self.is_blind() && heard.elapsed().as_millis() > 60 && probed.elapsed().as_millis() >= 80 {
                            if let Ok(now) = shrunk_grab(self.gpu.w, self.gpu.h, PROBE.0, PROBE.1) {
                                if probe.as_ref().is_some_and(|old| apart(old, &now) > 3) {
                                    strikes += 1;
                                    if let Ok(f) = plain_grab(0, 0, self.gpu.w, self.gpu.h) {
                                        self.take(&f);
                                    }
                                    if strikes >= 2 {
                                        log("desktop duplication misses changes, switching to plain grabs");
                                        self.blind.store(true, Ordering::SeqCst);
                                    }
                                }
                                probe = Some(now);
                            }
                            probed = Instant::now();
                        }
                    }
                    Err(e) => {
                        log(format!("capture lost: {e}"));
                        (dup, tried) = (None, None);
                    }
                }
            }
            let tabs = self.track.tab_strip();
            if self.is_blind() {
                coming = None;
                if fed.elapsed().as_millis() >= 45 {
                    fed = Instant::now();
                    if let Ok(f) = plain_grab(0, 0, self.gpu.w, self.gpu.h) {
                        let s = unsafe { thin(f.bgra.as_ptr(), f.w as usize * 4, f.w as usize, f.h as usize, tabs) };
                        if shot.as_ref().is_none_or(|o| o.dots != s.dots || o.strip != s.strip) {
                            self.take(&f);
                            shot = Some(s);
                        }
                        shot_of = self.seq.load(Ordering::SeqCst);
                        self.track.feed(&shot, &HIDDEN);
                    }
                }
            } else if let Some(st) = staging.as_ref().filter(|_| self.is_ready()) {
                let seq = self.seq.load(Ordering::SeqCst);
                if let Some(of) = coming {
                    // The copy is ready a moment after it was asked for. Waiting for it would stall the overlay.
                    let _g = self.gpu.lock.lock().unwrap();
                    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                    if unsafe { self.gpu.ctx.Map(st, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)) }.is_ok() {
                        let s = unsafe { thin(m.pData as *const u8, m.RowPitch as usize, self.gpu.w as usize, self.gpu.h as usize, tabs) };
                        unsafe { self.gpu.ctx.Unmap(st, 0) };
                        drop(_g);
                        (shot, shot_of, coming) = (Some(s), of, None);
                        self.track.feed(&shot, &HIDDEN);
                    }
                } else if fed.elapsed().as_millis() >= 28 {
                    if seq != shot_of || shot.is_none() {
                        fed = Instant::now();
                        let _g = self.gpu.lock.lock().unwrap();
                        unsafe {
                            self.gpu.ctx.CopyResource(st, &self.latest);
                            self.gpu.ctx.Flush();
                        }
                        coming = Some(seq);
                    } else if fed.elapsed().as_millis() >= 48 {
                        fed = Instant::now();
                        self.track.feed(&shot, &HIDDEN);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    /// Put a picture we took ourselves in place of the one duplication should have given.
    fn take(&self, f: &Frame) {
        let g = self.gpu.lock.lock().unwrap();
        unsafe { self.gpu.ctx.UpdateSubresource(&self.latest, 0, None, f.bgra.as_ptr() as _, f.w * 4, 0) };
        drop(g);
        self.seq.fetch_add(1, Ordering::SeqCst);
        self.ready.store(true, Ordering::SeqCst);
    }

    /// Did an app redraw a good part of the screen, rather than our own overlay or a caret?
    fn large(&self, d: &IDXGIOutputDuplication, info: &DXGI_OUTDUPL_FRAME_INFO, rects: &mut [RECT]) -> bool {
        let mut used = 0u32;
        if info.TotalMetadataBufferSize == 0 || unsafe { d.GetFrameDirtyRects(std::mem::size_of_val(rects) as u32, rects.as_mut_ptr(), &mut used) }.is_err() {
            return false;
        }
        let own = OWN.lock().unwrap().clone();
        let area: f32 = rects[..used as usize / std::mem::size_of::<RECT>()]
            .iter()
            .filter(|r| !own.iter().any(|o| r.left as f32 >= o.x - 8.0 && r.top as f32 >= o.y - 8.0 && r.right as f32 <= o.right() + 8.0 && r.bottom as f32 <= o.bottom() + 8.0))
            .map(|r| ((r.right - r.left) * (r.bottom - r.top)) as f32)
            .sum();
        area > (self.gpu.w * self.gpu.h) as f32 * 0.08
    }

    /// How many pictures a second were drawn in the last `ms`, and the longest pause between two of them.
    /// None when Windows does not say.
    pub fn pace(&self, ms: u64) -> Option<(f32, u64)> {
        if self.is_blind() {
            return None;
        }
        let from = self.track.now_ms().saturating_sub(ms);
        let v: Vec<u64> = self.drawn.lock().unwrap().iter().copied().filter(|t| *t >= from).collect();
        if v.len() < 10 {
            return None;
        }
        let gap = v.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0);
        Some(((v.len() - 1) as f32 * 1000.0 / (v[v.len() - 1] - v[0]).max(1) as f32, gap))
    }

    /// Windows' screen feed is silent just now, so `seq` misses small changes. Whoever waits for one has to look.
    pub fn is_blind(&self) -> bool {
        // For tests: work as if Windows never announced a change.
        static ALWAYS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("UPDRAFT_BLIND").is_some());
        *ALWAYS || self.blind.load(Ordering::SeqCst)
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

    pub fn grab(&self) -> Res<Frame> {
        self.region(0, 0, self.gpu.w, self.gpu.h)
    }

    pub fn region(&self, x: u32, y: u32, w: u32, h: u32) -> Res<Frame> {
        let live = !self.is_blind() && self.wait_ready(350) && !self.is_blind();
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

/// How many dots differ between two shrunken grabs. A feed that works would have told of even the smallest change.
fn apart(a: &Frame, b: &Frame) -> usize {
    a.bgra.chunks_exact(4).zip(b.bgra.chunks_exact(4)).filter(|(p, q)| p[0].abs_diff(q[0]).max(p[1].abs_diff(q[1])).max(p[2].abs_diff(q[2])) >= 10).count()
}

/// Where the overlay is drawing. Its glow repaints all the time and says nothing about the apps below.
pub static OWN: Mutex<Vec<Rect>> = Mutex::new(vec![]);

/// Pictures never show the overlay here, so nothing has to be left out of them: least of all the spot under our own
/// cursor, which is where a click shows its answer first.
static HIDDEN: Mutex<Vec<Rect>> = Mutex::new(vec![]);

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
