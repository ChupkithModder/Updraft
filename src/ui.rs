use crate::capture::{Capture, Frame};
use crate::gpu::Gpu;
use crate::util::*;
use crate::{config, input, uia};
use std::cell::RefCell;
use std::sync::atomic::*;
use std::sync::mpsc::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{ScreenToClient, HBRUSH};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Debug, PartialEq)]
pub enum Hud {
    Hidden,
    Bar,
    Working(String),
    Listening(String),
    Ask(String),
    Done(String),
    /// Just the logo, above something Claude is saying.
    Spark,
}

pub enum Event {
    Submit(String),
    Stop,
    /// Start or stop listening.
    Mic(bool),
    /// The prompt bar has opened; the microphone may be next.
    Bar,
    Quit,
}

enum Cmd {
    Hud(Hud),
    CursorTo(f32, f32, u64),
    CursorDrag(f32, f32, u64),
    CursorClick,
    CursorPing,
    CursorOff,
    Note { text: String, near: Rect, side: i32, win: Rect, tint: String },
    Reply(String),
    Fresh,
    Rest,
    Circle(Rect),
    Clear,
    Level(f32),
    Confirm(String, Sender<bool>),
    CancelConfirm,
    Toggle,
    Quit,
    Snap(std::path::PathBuf, bool, Sender<bool>),
    Boxes(Sender<serde_json::Value>),
}

#[derive(Clone)]
pub struct Ui {
    tx: Sender<Cmd>,
    tid: u32,
}

impl Ui {
    fn go(&self, c: Cmd) {
        let _ = self.tx.send(c);
        unsafe {
            let _ = PostThreadMessageW(self.tid, WM_APP, WPARAM(0), LPARAM(0));
        }
    }
    pub fn hud(&self, h: Hud) {
        self.go(Cmd::Hud(h));
    }
    pub fn cursor_to(&self, x: f32, y: f32, ms: u64) {
        self.go(Cmd::CursorTo(x, y, ms));
    }
    pub fn cursor_drag(&self, x: f32, y: f32, ms: u64) {
        self.go(Cmd::CursorDrag(x, y, ms));
    }
    pub fn cursor_click(&self) {
        self.go(Cmd::CursorClick);
    }
    pub fn cursor_ping(&self) {
        self.go(Cmd::CursorPing);
    }
    pub fn cursor_off(&self) {
        self.go(Cmd::CursorOff);
    }
    /// Words to the person: a bubble under the pill that leaves by itself once there was time to read it.
    pub fn reply(&self, text: &str) {
        self.go(Cmd::Reply(plain(text)));
    }
    /// side: -1 left of `near`, 1 right of it, 0 hugging it, 2 under the indicator
    /// `side`: 1 or -1 beside `near`, 0 next to it (or beside `win` when there is room), 2 under the pill.
    pub fn note(&self, text: String, near: Rect, side: i32, win: Rect, tint: String) {
        self.go(Cmd::Note { text: plain(&text), near, side, win, tint });
    }
    /// Nothing has happened for a while. Leaves the prompt bar and listening alone.
    pub fn rest(&self) {
        self.go(Cmd::Rest);
    }
    /// A new task: earlier cards go, except those the person has moved somewhere on purpose.
    pub fn fresh(&self) {
        self.go(Cmd::Fresh);
    }
    /// Closing words: in the pill when short, on a card when long.
    pub fn answer(&self, text: &str) {
        let t = plain(text);
        if t.chars().count() <= 44 && !t.contains('\n') {
            self.hud(Hud::Done(if t.is_empty() { "Done".into() } else { t.trim_end_matches('.').to_string() }));
        } else {
            self.hud(Hud::Spark);
            self.reply(&t);
        }
    }
    pub fn circle(&self, r: Rect) {
        self.go(Cmd::Circle(r));
    }
    pub fn clear(&self) {
        self.go(Cmd::Clear);
    }
    pub fn level(&self, v: f32) {
        self.go(Cmd::Level(v));
    }
    pub fn toggle(&self) {
        self.go(Cmd::Toggle);
    }
    pub fn quit(&self) {
        self.go(Cmd::Quit);
    }
    pub fn confirm(&self, q: &str, stop: &AtomicBool) -> bool {
        let (a, b) = channel();
        self.go(Cmd::Confirm(q.into(), a));
        let t = Instant::now();
        loop {
            match b.recv_timeout(Duration::from_millis(60)) {
                Ok(v) => return v,
                Err(RecvTimeoutError::Timeout) if !stop.load(Ordering::SeqCst) && t.elapsed().as_secs() < 120 => {}
                Err(_) => {
                    self.go(Cmd::CancelConfirm);
                    return false;
                }
            }
        }
    }
    /// Save what the screen looks like with the overlay on it, even when recordings cannot see it.
    pub fn snap(&self, p: std::path::PathBuf, only: bool) -> bool {
        let (a, b) = channel();
        self.go(Cmd::Snap(p, only, a));
        b.recv_timeout(Duration::from_secs(8)).unwrap_or(false)
    }
    pub fn boxes(&self) -> serde_json::Value {
        let (a, b) = channel();
        self.go(Cmd::Boxes(a));
        b.recv_timeout(Duration::from_secs(3)).unwrap_or_default()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Cb {
    size: [f32; 2],
    time: f32,
    s: f32,
    a: [f32; 4],
    b: [f32; 4],
    c: [f32; 4],
    d: [f32; 4],
    e: [f32; 4],
}

struct Target {
    rtv: ID3D11RenderTargetView,
    bmp: ID2D1Bitmap1,
    w: u32,
    h: u32,
}

struct Surface {
    hwnd: HWND,
    sc: IDXGISwapChain1,
    tg: Target,
    _dc: (IDCompositionTarget, IDCompositionVisual),
    x: i32,
    y: i32,
    solid: bool,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

type RawEv = (isize, u32, usize, isize);
thread_local! {
    static EVENTS: RefCell<Vec<RawEv>> = const { RefCell::new(vec![]) };
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEMOVE | WM_CHAR | WM_KEYDOWN | WM_KILLFOCUS | WM_CAPTURECHANGED => {
            EVENTS.with(|e| e.borrow_mut().push((h.0 as isize, m, w.0, l.0)));
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            LRESULT(if ex & WS_EX_NOACTIVATE.0 != 0 { MA_NOACTIVATE as isize } else { MA_ACTIVATE as isize })
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(h, m, w, l),
    }
}

/// Critically damped spring.
#[derive(Clone, Copy)]
struct Spring {
    x: f32,
    v: f32,
    to: f32,
    k: f32,
}
impl Spring {
    fn new(x: f32, k: f32) -> Self {
        Self { x, v: 0.0, to: x, k }
    }
    fn step(&mut self, dt: f32) {
        let (w, d) = (self.k, self.x - self.to);
        let t = self.v + w * d;
        let e = (-w * dt).exp();
        self.x = self.to + (d + t * dt) * e;
        self.v = (self.v - w * t * dt) * e;
        if (self.x - self.to).abs() < 0.002 && self.v.abs() < 0.02 {
            self.x = self.to;
            self.v = 0.0;
        }
    }
    fn moving(&self) -> bool {
        self.x != self.to || self.v != 0.0
    }
}

struct Note {
    sf: Surface,
    card: Rect,
    layout: IDWriteTextLayout,
    len: u32,
    shown: f32,
    alpha: Spring,
    close: Spring,
    tint: [f32; 3],
    grab: Option<(i32, i32)>,
    pinned: bool,
    /// A bubble that goes away on its own, this long after it was last looked at.
    leaves: Option<(Instant, u64)>,
    /// Bubbles sit right under the logo and make room when the pill opens: height on screen, and offset from that spot.
    drop: Spring,
    below: f32,
    dirty: bool,
    dying: bool,
    font: f32,
}

struct Loop {
    sf: Surface,
    at: Rect,
    seed: f32,
    t: f32,
    alpha: Spring,
    dying: bool,
    dirty: bool,
}

struct Cursor {
    /// Tracing a marker loop: centre, radii, progress.
    orbit: Option<(f32, f32, f32, f32, f32)>,
    sf: Surface,
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    from: (f32, f32),
    to: (f32, f32),
    t0: Instant,
    ms: f32,
    lean: f32,
    press: f32,
    ring: f32,
    alpha: Spring,
    drag: bool,
}

#[derive(Default)]
struct Edit {
    t: Vec<u16>,
    at: usize,
    mark: usize,
    scroll: f32,
    blink: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Stop,
    Send,
    Mic,
    Allow,
    Deny,
    Field,
    Spark,
}

struct App {
    gpu: Arc<Gpu>,
    cap: Arc<Capture>,
    ev: Box<dyn Fn(Event)>,
    s: f32,
    vs: ID3D11VertexShader,
    ps: [ID3D11PixelShader; 4],
    cb: ID3D11Buffer,
    samp: ID3D11SamplerState,
    logo: ID3D11ShaderResourceView,
    back: Option<(ID3D11Texture2D, ID3D11ShaderResourceView, u64)>,
    d2d: ID2D1DeviceContext,
    dw: IDWriteFactory,
    dcomp: IDCompositionDevice,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    family: HSTRING,
    t0: Instant,
    tl: f32,

    hud_sf: Surface,
    hud: Hud,
    pill_w: Spring,
    pill_h: Spring,
    drop: Spring,
    fade: Spring,
    text_a: f32,
    label: Option<(String, f32, IDWriteTextLayout, f32)>,
    edit: Edit,
    hits: Vec<(Hit, Rect)>,
    hover: Option<Hit>,
    level: Spring,
    rot: f32,
    trail: [Rect; 4],
    spin: Spring,
    since: Instant,
    capturing: bool,
    prev_fg: HWND,
    confirm: Option<Sender<bool>>,
    after: Option<Hud>,
    seen: bool,

    cur: Option<Cursor>,
    notes: Vec<Note>,
    loops: Vec<Loop>,
    esc: (bool, Option<Instant>),
    showable: bool,
}

const HUD_W: f32 = 760.0;
const HUD_H: f32 = 190.0;
/// Comfortable reading time, with a moment to notice there is something to read.
pub fn read_ms(t: &str) -> u64 {
    (1300 + t.chars().count() as u64 * 60).clamp(2300, 16_000)
}

const SPARK_Y: f32 = 42.0;
const SPARK_R: f32 = 23.0;
const CUR: f32 = 190.0;
const INK: [f32; 3] = [0.125, 0.082, 0.063];

fn col(c: [f32; 3], a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c[0], g: c[1], b: c[2], a }
}
fn rf(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() }
}
fn ease(t: f32) -> f32 {
    // Quick start, long soft landing: how a confident hand moves a mouse.
    let t = t.clamp(0.0, 1.0);
    if t < 0.35 {
        let k = t / 0.35;
        0.42 * k * k
    } else {
        1.0 - 0.58 * (1.0 - (t - 0.35) / 0.65).powi(3)
    }
}

pub fn run(gpu: Arc<Gpu>, cap: Arc<Capture>, ready: Sender<Ui>, ev: Box<dyn Fn(Event)>) -> Res<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let (tx, rx) = channel::<Cmd>();
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let ui = Ui { tx, tid: GetCurrentThreadId() };
        let mut app = App::new(gpu, cap, ev)?;
        register_hotkey();
        let _ = ready.send(ui);
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                match msg.message {
                    WM_QUIT => return Ok(()),
                    WM_HOTKEY => app.toggle(),
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            while let Ok(c) = rx.try_recv() {
                if !app.command(c) {
                    return Ok(());
                }
            }
            for e in EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut())) {
                app.input(e);
            }
            app.poll();
            if app.frame()? {
                let _ = DwmFlush();
            } else {
                // Asleep unless something on screen can be hovered.
                let wait = if !app.notes.is_empty() || app.hud != Hud::Hidden { 30 } else { INFINITE };
                MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT);
                app.tl = app.t0.elapsed().as_secs_f32();
            }
        }
    }
}

fn register_hotkey() {
    let spec = config::text("hotkey");
    let mut m = HOT_KEY_MODIFIERS(0) | MOD_NOREPEAT;
    let mut key = VK_SPACE;
    for p in spec.split('+') {
        match p.trim().to_lowercase().as_str() {
            "ctrl" | "control" => m |= MOD_CONTROL,
            "alt" => m |= MOD_ALT,
            "shift" => m |= MOD_SHIFT,
            "win" => m |= MOD_WIN,
            k => key = input::key_code(k).unwrap_or(VK_SPACE),
        }
    }
    if let Err(e) = unsafe { RegisterHotKey(None, 1, m, key.0 as u32) } {
        log(format!("hotkey {spec} is taken: {e}"));
    }
}

impl App {
    fn new(gpu: Arc<Gpu>, cap: Arc<Capture>, ev: Box<dyn Fn(Event)>) -> Res<Self> {
        unsafe {
            let hi = GetModuleHandleW(None)?;
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hi.into(),
                lpszClassName: w!("UpdraftOverlay"),
                hbrBackground: HBRUSH::default(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let src = include_str!("overlay.hlsl");
            let vsb = Gpu::compile(src, "vs", "vs_5_0")?;
            let mut vs = None;
            gpu.dev.CreateVertexShader(&vsb, None, Some(&mut vs))?;
            let ps = |n: &str| -> Res<ID3D11PixelShader> {
                let b = Gpu::compile(src, n, "ps_5_0")?;
                let mut p = None;
                gpu.dev.CreatePixelShader(&b, None, Some(&mut p))?;
                Ok(p.unwrap())
            };
            let ps = [ps("ps_hud")?, ps("ps_cursor")?, ps("ps_note")?, ps("ps_loop")?];
            let mut cb = None;
            gpu.dev.CreateBuffer(
                &D3D11_BUFFER_DESC {
                    ByteWidth: std::mem::size_of::<Cb>() as u32,
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut cb),
            )?;
            let mut samp = None;
            gpu.dev.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut samp),
            )?;
            let bytes = include_bytes!("../assets/logo.r16");
            let lt = gpu.texture(512, 512, DXGI_FORMAT_R16_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32, 1, D3D11_USAGE_IMMUTABLE, 0, 0, Some(bytes), 1024)?;
            let mut logo = None;
            gpu.dev.CreateShaderResourceView(&lt, None, Some(&mut logo))?;

            let dxgi: IDXGIDevice = gpu.dev.cast()?;
            let fac: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)?;
            let d2d = fac.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            d2d.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = d2d.CreateSolidColorBrush(&col([0.0; 3], 1.0), None)?;
            let round = fac.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 10.0,
                    ..Default::default()
                },
                None,
            )?;
            let round: ID2D1StrokeStyle = round.cast()?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut fonts = None;
            dw.GetSystemFontCollection(&mut fonts, true)?;
            let fonts = fonts.unwrap();
            let mut family = HSTRING::from("Segoe UI");
            for f in ["SF Pro Display", "SF Pro Text", "Inter", "Segoe UI Variable Display"] {
                let (mut i, mut ok) = (0, BOOL(0));
                let n = HSTRING::from(f);
                if fonts.FindFamilyName(&n, &mut i, &mut ok).is_ok() && ok.as_bool() {
                    family = n;
                    break;
                }
            }
            log(format!("overlay font: {family}"));
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;

            let mut s = config::get("scale").as_f64().unwrap_or(0.0) as f32;
            if s <= 0.1 {
                s = (gpu.h as f32 / 1080.0).clamp(1.0, 2.4);
            }
            s = s.min(gpu.w as f32 / (HUD_W + 10.0));
            let showable = config::flag("show_in_recordings");
            let mk = Maker { gpu: &gpu, d2d: &d2d, dcomp: &dcomp, showable };
            let (w, h) = ((HUD_W * s) as u32, (HUD_H * s) as u32);
            let hud_sf = mk.surface(((gpu.w - w) / 2) as i32, 0, w, h)?;
            Ok(Self {
                s, vs: vs.unwrap(), ps, cb: cb.unwrap(), samp: samp.unwrap(), logo: logo.unwrap(), back: None, d2d, dw, dcomp, brush, round, family,
                t0: Instant::now(), tl: 0.0, hud_sf, hud: Hud::Hidden, pill_w: Spring::new(110.0, 21.0), pill_h: Spring::new(30.0, 21.0),
                drop: Spring::new(-26.0, 17.0), fade: Spring::new(0.0, 22.0), text_a: 0.0, label: None, edit: Edit::default(), hits: vec![], hover: None,
                level: Spring::new(0.0, 18.0), rot: 0.0, trail: [Rect::default(); 4], spin: Spring::new(0.0, 5.0), since: Instant::now(), capturing: false, prev_fg: HWND::default(),
                confirm: None, after: None, seen: false, cur: None, notes: vec![], loops: vec![], esc: (false, None), showable, gpu, cap, ev,
            })
        }
    }

    fn maker(&self) -> Maker<'_> {
        Maker { gpu: &self.gpu, d2d: &self.d2d, dcomp: &self.dcomp, showable: self.showable }
    }

    // ---------------------------------------------------------------- commands

    fn command(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::Hud(h) => {
                // A question or a half-typed message is never replaced by a status update.
                let busy = (self.hud == Hud::Bar && h != Hud::Bar) || self.confirm.is_some();
                if busy {
                    self.after = Some(h);
                } else {
                    self.set(h);
                }
            }
            Cmd::Toggle => self.toggle(),
            Cmd::CursorTo(x, y, ms) => self.move_cursor(x, y, ms, false),
            Cmd::CursorDrag(x, y, ms) => self.move_cursor(x, y, ms, true),
            Cmd::CursorClick => {
                if let Some(c) = &mut self.cur {
                    c.press = 1.0;
                    c.ring = 0.001;
                }
            }
            Cmd::CursorPing => {
                if let Some(c) = &mut self.cur {
                    c.ring = 0.001;
                }
            }
            Cmd::CursorOff => {
                if let Some(c) = &mut self.cur {
                    c.alpha.to = 0.0;
                }
            }
            Cmd::Note { text, near, side, win, tint } => {
                if let Err(e) = self.add_note(&text, near, side, win, &tint) {
                    log(format!("note: {e}"));
                }
            }
            Cmd::Circle(r) => {
                if let Err(e) = self.add_loop(r) {
                    log(format!("circle: {e}"));
                }
            }
            Cmd::Rest => {
                if matches!(self.hud, Hud::Working(_)) && !crate::engine::TASK.load(Ordering::SeqCst) {
                    self.set(Hud::Hidden);
                }
                if let Some(c) = &mut self.cur {
                    c.alpha.to = 0.0;
                }
            }
            Cmd::Reply(t) => {
                for n in self.notes.iter_mut().filter(|n| n.leaves.is_some() && !n.pinned) {
                    n.dying = true;
                    n.alpha.to = 0.0;
                }
                let ms = 1500 + read_ms(&t) * 3 / 2;
                match self.add_note(&t, Rect::default(), 2, Rect::default(), "") {
                    Ok(()) => {
                        if let Some(n) = self.notes.last_mut() {
                            n.leaves = Some((Instant::now(), ms));
                        }
                    }
                    Err(e) => log(format!("reply: {e}")),
                }
            }
            Cmd::Fresh => {
                for n in self.notes.iter_mut().filter(|n| !n.pinned) {
                    n.dying = true;
                    n.alpha.to = 0.0;
                }
                for l in &mut self.loops {
                    l.dying = true;
                    l.alpha.to = 0.0;
                }
            }
            Cmd::Clear => {
                for n in &mut self.notes {
                    n.dying = true;
                    n.alpha.to = 0.0;
                }
                for l in &mut self.loops {
                    l.dying = true;
                    l.alpha.to = 0.0;
                }
            }
            Cmd::Level(v) => self.level.to = v.clamp(0.0, 1.0),
            Cmd::Confirm(q, tx) => {
                self.after = Some(match &self.hud {
                    Hud::Bar | Hud::Hidden | Hud::Ask(_) => Hud::Working("Working".into()),
                    h => h.clone(),
                });
                self.confirm = Some(tx);
                self.set(Hud::Ask(q));
            }
            Cmd::CancelConfirm => {
                self.confirm = None;
                let h = self.after.take().unwrap_or(Hud::Hidden);
                self.set(h);
            }
            Cmd::Quit => return false,
            Cmd::Snap(p, only, tx) => {
                let r = self.snap(&p, only);
                if let Err(e) = &r {
                    log(format!("snap: {e}"));
                }
                let _ = tx.send(r.is_ok());
            }
            Cmd::Boxes(tx) => {
                let (ox, oy) = (self.hud_sf.x as f32, self.hud_sf.y as f32);
                let hits: Vec<_> = self.hits.iter().map(|(h, r)| serde_json::json!([format!("{h:?}"), r.x + ox, r.y + oy, r.w, r.h])).collect();
                let notes: Vec<_> = self.notes.iter().map(|n| serde_json::json!([n.sf.x as f32 + n.card.x, n.sf.y as f32 + n.card.y, n.card.w, n.card.h])).collect();
                let _ = tx.send(serde_json::json!({"hud": format!("{:?}", self.hud), "hits": hits, "notes": notes, "loops": self.loops.len(), "pointer": input::pointer(),
                    "cursor": self.cur.as_ref().map(|c| [c.x, c.y])}));
            }
        }
        true
    }

    fn set(&mut self, h: Hud) {
        if h == self.hud {
            return;
        }
        let was = std::mem::replace(&mut self.hud, h.clone());
        self.since = Instant::now();
        let kind = |h: &Hud| std::mem::discriminant(h);
        if kind(&was) != kind(&h) {
            log(match &h {
                Hud::Hidden => "bar: hidden",
                Hud::Spark => "bar: spark",
                Hud::Bar => "bar: typing",
                Hud::Listening(_) => "bar: listening",
                Hud::Working(_) => "bar: working",
                Hud::Ask(_) => "bar: asking",
                Hud::Done(_) => "bar: done",
            });
            self.text_a = 0.0;
        } else {
            self.text_a = self.text_a.min(0.35);
        }
        if h == Hud::Hidden {
            self.drop.to = -30.0;
            self.fade.to = 0.0;
        } else {
            self.drop.to = 0.0;
            self.fade.to = 1.0;
            if !self.capturing {
                self.capturing = true;
                self.cap.acquire();
            }
            if !self.seen {
                self.seen = true;
                self.hud_sf.show(true);
            }
        }
        self.spin.to = match h {
            Hud::Working(_) => 1.0,
            Hud::Listening(_) => 0.25,
            _ => 0.0,
        };
        if !matches!(h, Hud::Listening(_)) {
            self.level.to = 0.0;
        }
        if matches!(was, Hud::Bar) && h != Hud::Bar {
            self.unfocus();
        }
        if h == Hud::Bar {
            // Typing takes over from talking, so the microphone never listens unseen.
            (self.ev)(Event::Mic(false));
            (self.ev)(Event::Bar);
            self.edit = Edit::default();
            self.focus();
        }
        self.measure();
    }

    fn focus(&mut self) {
        unsafe {
            let fg = GetForegroundWindow();
            if uia::pid_of(fg) != GetCurrentProcessId() {
                self.prev_fg = fg;
            }
            self.hud_sf.ex(WS_EX_NOACTIVATE.0, false);
            input::earn_foreground();
            let _ = SetForegroundWindow(self.hud_sf.hwnd);
            let _ = SetFocus(Some(self.hud_sf.hwnd));
        }
    }
    fn unfocus(&mut self) {
        unsafe {
            let own = GetForegroundWindow() == self.hud_sf.hwnd;
            self.hud_sf.ex(WS_EX_NOACTIVATE.0, true);
            if own && !self.prev_fg.is_invalid() {
                let _ = SetForegroundWindow(self.prev_fg);
            }
        }
    }

    fn toggle(&mut self) {
        match self.hud {
            Hud::Bar => {
                let h = self.after.take().unwrap_or(Hud::Hidden);
                self.set(h);
            }
            Hud::Ask(_) => {}
            // From talking to typing.
            Hud::Listening(_) => {
                self.after = None;
                self.set(Hud::Bar);
            }
            _ => {
                self.after = matches!(self.hud, Hud::Working(_)).then(|| self.hud.clone());
                self.set(Hud::Bar);
            }
        }
    }

    fn answer(&mut self, yes: bool) {
        if let Some(c) = self.confirm.take() {
            let _ = c.send(yes);
        }
        let h = self.after.take().unwrap_or(Hud::Working("Working".into()));
        self.set(h);
    }

    // ---------------------------------------------------------------- layout

    fn layout(&self, t: &str, size: f32, weight: i32, max: f32) -> Res<(IDWriteTextLayout, f32, f32)> {
        unsafe {
            let f = self.dw.CreateTextFormat(&self.family, None, DWRITE_FONT_WEIGHT(weight), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size * self.s, w!("en-us"))?;
            let w: Vec<u16> = t.encode_utf16().collect();
            let l = self.dw.CreateTextLayout(&w, &f, max * self.s, 5000.0)?;
            l.SetWordWrapping(if max > 5000.0 { DWRITE_WORD_WRAPPING_NO_WRAP } else { DWRITE_WORD_WRAPPING_WRAP })?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok((l, m.widthIncludingTrailingWhitespace, m.height))
        }
    }

    fn words(&self) -> (String, f32, i32) {
        match &self.hud {
            Hud::Working(t) | Hud::Done(t) => (t.clone(), 13.6, 500),
            Hud::Listening(t) => {
                let n = t.chars().count();
                let t = if n > 52 { format!("…{}", t.chars().skip(n - 50).collect::<String>()) } else { t.clone() };
                (if t.is_empty() { "Listening".into() } else { t }, 13.6, 500)
            }
            Hud::Ask(t) => (t.clone(), 14.0, 500),
            Hud::Bar => (String::from_utf16_lossy(&self.edit.t), 14.2, 400),
            Hud::Hidden | Hud::Spark => (String::new(), 13.6, 500),
        }
    }

    fn measure(&mut self) {
        if self.hud == Hud::Hidden {
            return;
        }
        let (t, size, wt) = self.words();
        let Ok((l, w, _)) = self.layout(&t, size, wt, 9000.0) else { return };
        let w = w / self.s;
        self.label = Some((t, size, l, w));
        let (pw, ph) = match self.hud {
            Hud::Bar => ((w + 64.0).clamp(236.0, 440.0), 34.0),
            Hud::Ask(_) => (w + 16.0 + 16.0 + 64.0 + 6.0 + 48.0 + 6.0, 38.0),
            Hud::Done(_) => (w + 28.0, 30.0),
            Hud::Spark => (0.0, 0.0),
            _ => (w + 14.0 + 10.0 + 19.0 + 6.0, 30.0),
        };
        self.pill_w.to = pw.min(HUD_W - 60.0);
        self.pill_h.to = ph;
        if self.fade.x < 0.02 {
            self.pill_w.x = self.pill_w.to * 0.82;
            self.pill_h.x = self.pill_h.to;
        }
    }

    // ---------------------------------------------------------------- notes, loops, cursor

    /// Where a bubble starts: below the pill, or below the logo when there is no pill.
    fn under(&self) -> f32 {
        (if matches!(self.hud, Hud::Hidden | Hud::Spark) { 80.0 } else { 108.0 }) * self.s
    }

    fn add_note(&mut self, text: &str, near: Rect, side: i32, win: Rect, tint: &str) -> Res<()> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        let s = self.s;
        let n = text.chars().count();
        let (font, max) = match n {
            0..=150 => (19.0, 292.0),
            151..=320 => (16.5, 340.0),
            _ => (14.5, 440.0),
        };
        let (layout, w, h) = self.layout(text, font, 400, max)?;
        unsafe {
            layout.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, font * s * 1.27, font * s * 0.98)?;
        }
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe { layout.GetMetrics(&mut m)? };
        let _ = h;
        let (cw, ch) = (w.min(max * s) + 25.0 * s, m.height + 18.0 * s);
        let pad = 30.0 * s;
        let (sw, sh) = (self.gpu.w as f32, self.gpu.h as f32);
        let gap = 13.0 * s;
        let under = self.under();
        let taken: Vec<Rect> = self.notes.iter().filter(|n| !n.dying).map(|n| Rect::new(n.sf.x as f32 + n.card.x, n.sf.y as f32 + n.card.y, n.card.w, n.card.h)).collect();
        let hud = Rect::new(sw / 2.0 - 170.0 * s, 0.0, 340.0 * s, 104.0 * s);
        let bottom = sh - 60.0 * s;
        let clampx = |x: f32| x.clamp(14.0 * s, sw - cw - 14.0 * s);
        let clampy = |y: f32| y.clamp(14.0 * s, (bottom - ch).max(14.0 * s));
        let mut spots: Vec<(f32, f32)> = vec![];
        match side {
            2 => spots.push((sw / 2.0 - cw / 2.0, under)),
            0 => {
                let my = near.cy() - ch / 2.0;
                // Beside the window keeps the thing itself readable.
                if win.w > 0.0 && win.right() + gap + cw < sw - 8.0 {
                    spots.push((win.right() + gap, my));
                } else if win.w > 0.0 && win.x - gap - cw > 8.0 {
                    spots.push((win.x - gap - cw, my));
                }
                if near.right() + gap + cw < sw - 8.0 {
                    spots.push((near.right() + gap, my));
                }
                spots.push((near.cx() - cw / 2.0, near.bottom() + gap));
                if near.x - gap - cw > 8.0 {
                    spots.push((near.x - gap - cw, my));
                }
                spots.push((near.cx() - cw / 2.0, near.y - gap - ch));
            }
            _ => {
                let top = near.y.max(0.0) + 34.0 * s;
                let out = if side > 0 { near.right() + gap } else { near.x - gap - cw };
                let x = if out >= 8.0 && out + cw <= sw - 8.0 {
                    out
                } else if side > 0 {
                    near.right().min(sw) - cw - 26.0 * s
                } else {
                    near.x.max(0.0) + 26.0 * s
                };
                spots.push((x, top));
            }
        }
        // A free spot right next to the thing beats sliding down to a distant one.
        let free = |x: f32, y: f32| {
            let r = Rect::new(x - 4.0, y - gap * 0.5, cw + 8.0, ch + gap);
            !hud.overlaps(&r) && !taken.iter().any(|t| t.overlaps(&r)) && !(side == 0 && near.overlaps(&Rect::new(x, y, cw, ch)))
        };
        let mut best = if side == 0 { spots.iter().map(|(x, y)| (clampx(*x), clampy(*y))).find(|(x, y)| free(*x, *y)) } else { None };
        let slide: &[(f32, f32)] = if best.is_some() { &[] } else { &spots };
        'o: for (x, y) in slide {
            let (x, mut y) = (clampx(*x), clampy(*y));
            for _ in 0..40 {
                let r = Rect::new(x - 4.0, y - gap * 0.9, cw + 8.0, ch + gap * 1.8);
                let hit = taken.iter().find(|t| t.overlaps(&r)).copied().or((side != 2 && hud.overlaps(&r)).then_some(hud));
                match hit {
                    None => {
                        best = Some((x, y));
                        break 'o;
                    }
                    Some(t) => y = t.bottom() + gap,
                }
                if y + ch > bottom {
                    break;
                }
            }
        }
        let (x, y) = best.unwrap_or_else(|| (clampx(spots[0].0), clampy(spots[0].1)));
        let sf = self.maker().surface((x - pad).round() as i32, (y - pad).round() as i32, (cw + pad * 2.0).ceil() as u32, (ch + pad * 2.0).ceil() as u32)?;
        sf.show(true);
        let tint = match tint {
            "green" => [0.24, 0.82, 0.39],
            "yellow" => [1.0, 0.87, 0.35],
            "orange" => [1.0, 0.72, 0.50],
            "blue" => [0.60, 0.83, 1.0],
            "red" | "pink" => [1.0, 0.66, 0.66],
            _ => [1.0, 1.0, 1.0],
        };
        if self.notes.len() >= 14 {
            self.notes.remove(0);
        }
        self.notes.push(Note {
            sf, card: Rect::new(pad, pad, cw, ch), layout, len: text.encode_utf16().count() as u32, shown: 0.0, alpha: Spring { x: 0.0, v: 0.0, to: 1.0, k: 26.0 },
            close: Spring::new(0.0, 28.0), tint, grab: None, pinned: false, leaves: None, drop: Spring::new((y - pad).round(), 20.0), below: y - under, dirty: true, dying: false, font,
        });
        Ok(())
    }

    fn add_loop(&mut self, r: Rect) -> Res<()> {
        let s = self.s;
        let (rx, ry) = loop_size(r, s);
        if let Some(c) = &mut self.cur {
            c.orbit = Some((r.cx(), r.cy(), rx, ry, 0.0));
        }
        let pad = 22.0 * s;
        let (w, h) = ((rx * 1.08 + pad) * 2.0, (ry * 1.08 + pad) * 2.0);
        let sf = self.maker().surface((r.cx() - w / 2.0).round() as i32, (r.cy() - h / 2.0).round() as i32, w.ceil() as u32, h.ceil() as u32)?;
        sf.show(true);
        self.loops.push(Loop {
            sf, at: Rect::new(w / 2.0 - rx, h / 2.0 - ry, rx * 2.0, ry * 2.0), seed: self.loops.len() as f32 * 1.7 + 0.6, t: 0.0,
            alpha: Spring { x: 0.0, v: 0.0, to: 1.0, k: 30.0 }, dying: false, dirty: true,
        });
        Ok(())
    }

    fn move_cursor(&mut self, x: f32, y: f32, ms: u64, drag: bool) {
        let s = self.s;
        if self.cur.is_none() {
            let sz = (CUR * s) as u32;
            // It comes out of the spark, so it is clear whose cursor this is.
            let (hx, hy) = (self.gpu.w as f32 / 2.0, SPARK_Y * s);
            let sf = match self.maker().surface(hx as i32 - sz as i32 / 2, hy as i32 - sz as i32 / 2, sz, sz) {
                Ok(v) => v,
                Err(e) => return log(format!("cursor: {e}")),
            };
            sf.show(true);
            self.cur = Some(Cursor {
                orbit: None, sf, x: hx, y: hy, vx: 0.0, vy: 0.0, from: (hx, hy), to: (hx, hy), t0: Instant::now(), ms: 1.0, lean: 0.0, press: 0.0, ring: 0.0,
                alpha: Spring::new(0.0, 30.0), drag: false,
            });
        }
        let c = self.cur.as_mut().unwrap();
        c.alpha.to = 1.0;
        c.orbit = None;
        c.from = (c.x, c.y);
        c.to = (x, y);
        c.t0 = Instant::now();
        c.ms = ms.max(1) as f32;
        c.drag = drag;
    }

    // ---------------------------------------------------------------- input

    fn poll(&mut self) {
        let (px, py) = input::pointer();
        let through = input::BUSY.load(Ordering::SeqCst);
        // Only the drawn shapes catch the mouse; everything else falls through to the app below.
        let (lx, ly) = (px - self.hud_sf.x as f32, py - self.hud_sf.y as f32);
        let hit = if self.hud == Hud::Hidden || through { None } else { self.hits.iter().find(|h| h.1.has(lx, ly)).map(|h| h.0) };
        self.hover = hit;
        self.hud_sf.catch(hit.is_some() || (self.hud == Hud::Bar && !through && self.pill().has(lx, ly)));
        let m = 11.0 * self.s;
        for n in &mut self.notes {
            let (x, y) = (px - n.sf.x as f32, py - n.sf.y as f32);
            let c = n.card;
            let over = !through && !n.dying && Rect::new(c.x - m, c.y - m, c.w + m, c.h + m).has(x, y);
            n.sf.catch(over || n.grab.is_some());
            n.close.to = if over { 1.0 } else { 0.0 };
            if let Some((t, ms)) = &mut n.leaves {
                if over || n.pinned {
                    *t = Instant::now();
                } else if t.elapsed().as_millis() as u64 > *ms && !n.dying {
                    n.dying = true;
                    n.alpha.to = 0.0;
                }
            }
        }
        if self.hud == Hud::Spark && !self.notes.iter().any(|n| n.leaves.is_some() && !n.dying && !n.pinned) && self.since.elapsed().as_millis() > 300 {
            self.set(Hud::Hidden);
        }
        // Escape twice within a second stops the task, whatever window has focus.
        if matches!(self.hud, Hud::Working(_) | Hud::Ask(_)) || crate::engine::TASK.load(Ordering::Relaxed) {
            let dn = unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0;
            let own = (started().elapsed().as_millis() as u64).saturating_sub(input::OWN_ESC.load(Ordering::SeqCst)) < 200;
            if dn && !self.esc.0 && !own && self.hud != Hud::Bar {
                if self.esc.1.map(|t| t.elapsed().as_millis() < 1000).unwrap_or(false) {
                    self.esc.1 = None;
                    self.stop();
                } else {
                    self.esc.1 = Some(Instant::now());
                }
            }
            self.esc.0 = dn;
        }
        if let Hud::Done(t) = &self.hud {
            if self.since.elapsed().as_millis() as u64 > read_ms(t) && self.hover.is_none() {
                self.set(Hud::Hidden);
            }
        }
    }

    fn stop(&mut self) {
        if let Some(c) = self.confirm.take() {
            let _ = c.send(false);
        }
        self.after = None;
        (self.ev)(Event::Stop);
        self.set(Hud::Done("Stopped".into()));
        if let Some(c) = &mut self.cur {
            c.alpha.to = 0.0;
        }
    }

    fn input(&mut self, (h, m, w, l): RawEv) {
        let hwnd = HWND(h as _);
        let (x, y) = ((l & 0xffff) as i16 as f32, ((l >> 16) & 0xffff) as i16 as f32);
        if hwnd == self.hud_sf.hwnd {
            match m {
                WM_LBUTTONUP => match self.hits.iter().find(|q| q.1.has(x, y)).map(|q| q.0) {
                    Some(Hit::Stop) => {
                        if matches!(self.hud, Hud::Listening(_)) {
                            (self.ev)(Event::Mic(false));
                            self.set(Hud::Hidden);
                        } else {
                            self.stop()
                        }
                    }
                    Some(Hit::Send) => self.submit(),
                    Some(Hit::Mic) => {
                        self.after = None;
                        self.set(Hud::Listening(String::new()));
                        (self.ev)(Event::Mic(true));
                    }
                    Some(Hit::Allow) => self.answer(true),
                    Some(Hit::Deny) => self.answer(false),
                    Some(Hit::Spark) if matches!(self.hud, Hud::Working(_) | Hud::Done(_) | Hud::Spark) => self.toggle(),
                    _ => {}
                },
                WM_LBUTTONDOWN if self.hud == Hud::Bar => {
                    if let Some((_, _, l, _)) = &self.label {
                        let tx = x - (self.pill().x + 20.0 * self.s) + self.edit.scroll;
                        let (mut tr, mut ins, mut hm) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
                        if unsafe { l.HitTestPoint(tx, 4.0, &mut tr, &mut ins, &mut hm) }.is_ok() {
                            self.edit.at = (hm.textPosition as usize + tr.as_bool() as usize).min(self.edit.t.len());
                            self.edit.mark = self.edit.at;
                            self.edit.blink = 0.0;
                        }
                    }
                }
                WM_CHAR if self.hud == Hud::Bar => self.character(w as u16),
                WM_KEYDOWN if self.hud == Hud::Bar => self.keydown(VIRTUAL_KEY(w as u16)),
                WM_KILLFOCUS if self.hud == Hud::Bar && self.edit.t.is_empty() && self.since.elapsed().as_millis() > 400 => self.toggle(),
                _ => {}
            }
            return;
        }
        let s = self.s;
        let Some(n) = self.notes.iter_mut().find(|n| n.sf.hwnd == hwnd) else { return };
        match m {
            WM_LBUTTONDOWN => {
                if Rect::new(n.card.x - 11.0 * s, n.card.y - 11.0 * s, 20.0 * s, 20.0 * s).has(x, y) {
                    n.dying = true;
                    n.alpha.to = 0.0;
                } else {
                    n.grab = Some((x as i32, y as i32));
                    unsafe { SetCapture(hwnd) };
                }
            }
            WM_MOUSEMOVE => {
                if let Some(g) = n.grab {
                    let (px, py) = input::pointer();
                    n.pinned |= (x as i32 - g.0).abs() + (y as i32 - g.1).abs() > 2;
                    n.sf.place(px as i32 - g.0, py as i32 - g.1);
                }
            }
            WM_LBUTTONUP => {
                n.grab = None;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            WM_CAPTURECHANGED => n.grab = None,
            _ => {}
        }
    }

    fn submit(&mut self) {
        let t = String::from_utf16_lossy(&self.edit.t).trim().to_string();
        if t.is_empty() {
            return;
        }
        self.after = None;
        self.set(Hud::Working("Thinking".into()));
        (self.ev)(Event::Submit(t));
    }

    fn sel(&self) -> (usize, usize) {
        (self.edit.at.min(self.edit.mark), self.edit.at.max(self.edit.mark))
    }
    fn insert(&mut self, u: &[u16]) {
        let (a, b) = self.sel();
        self.edit.t.splice(a..b, u.iter().copied());
        self.edit.at = a + u.len();
        self.edit.mark = self.edit.at;
        self.edit.blink = 0.0;
        self.measure();
    }
    fn character(&mut self, c: u16) {
        match c {
            0x0d | 0x0a => self.submit(),
            0x1b => self.toggle(),
            0x08 => {
                if self.edit.at == self.edit.mark && self.edit.at > 0 {
                    let low = (0xdc00..0xe000).contains(&self.edit.t[self.edit.at - 1]);
                    self.edit.mark = self.edit.at.saturating_sub(if low { 2 } else { 1 });
                }
                self.insert(&[]);
            }
            0x7f => {
                if self.edit.at == self.edit.mark {
                    self.edit.mark = self.word(-1);
                }
                self.insert(&[]);
            }
            0x01 => {
                self.edit.mark = 0;
                self.edit.at = self.edit.t.len();
            }
            0x03 | 0x18 => {
                let (a, b) = self.sel();
                if a != b {
                    input::clip_set(&String::from_utf16_lossy(&self.edit.t[a..b]));
                    if c == 0x18 {
                        self.insert(&[]);
                    }
                }
            }
            0x16 => {
                if let Some(t) = input::clip_get() {
                    let u: Vec<u16> = t.replace(['\r', '\n', '\t'], " ").encode_utf16().collect();
                    self.insert(&u);
                }
            }
            c if c >= 0x20 => self.insert(&[c]),
            _ => {}
        }
    }
    fn word(&self, dir: i32) -> usize {
        let sp = |c: u16| c == 32;
        let t = &self.edit.t;
        let mut i = self.edit.at;
        if dir < 0 {
            while i > 0 && sp(t[i - 1]) {
                i -= 1;
            }
            while i > 0 && !sp(t[i - 1]) {
                i -= 1;
            }
        } else {
            while i < t.len() && !sp(t[i]) {
                i += 1;
            }
            while i < t.len() && sp(t[i]) {
                i += 1;
            }
        }
        i
    }
    fn keydown(&mut self, k: VIRTUAL_KEY) {
        let down = |v: VIRTUAL_KEY| unsafe { GetKeyState(v.0 as i32) } < 0;
        let (ctrl, shift) = (down(VK_CONTROL), down(VK_SHIFT));
        let to = match k {
            VK_LEFT if ctrl => self.word(-1),
            VK_RIGHT if ctrl => self.word(1),
            VK_LEFT => self.edit.at.saturating_sub(1),
            VK_RIGHT => (self.edit.at + 1).min(self.edit.t.len()),
            VK_HOME => 0,
            VK_END => self.edit.t.len(),
            VK_DELETE => {
                if self.edit.at == self.edit.mark {
                    self.edit.mark = (self.edit.at + 1).min(self.edit.t.len());
                }
                return self.insert(&[]);
            }
            _ => return,
        };
        self.edit.at = to;
        if !shift {
            self.edit.mark = to;
        }
        self.edit.blink = 0.0;
    }

    // ---------------------------------------------------------------- frame

    fn pill(&self) -> Rect {
        let s = self.s;
        let (w, h) = (self.pill_w.x * s, self.pill_h.x * s);
        let top = (SPARK_Y + SPARK_R * 1.13 - 2.6) * s + self.drop.x * s;
        Rect::new(self.hud_sf.tg.w as f32 / 2.0 - w / 2.0, top, w, h)
    }

    /// Advance and draw everything. Returns false when nothing is moving.
    fn frame(&mut self) -> Res<bool> {
        let now = self.t0.elapsed().as_secs_f32();
        let dt = (now - self.tl).clamp(0.0005, 0.05);
        self.tl = now;
        let mut busy = false;
        {
            let at = |f: &Surface| Rect::new(f.x as f32, f.y as f32, f.tg.w as f32, f.tg.h as f32);
            let mut own: Vec<Rect> = self.notes.iter().map(|n| at(&n.sf)).chain(self.loops.iter().map(|l| at(&l.sf))).collect();
            own.push(at(&self.hud_sf));
            if let Some(c) = &self.cur {
                // Moving repaints everything between here and where it just was.
                let r = at(&c.sf);
                self.trail.rotate_left(1);
                self.trail[3] = r;
                let (l, t) = self.trail.iter().fold((r.x, r.y), |a, q| (a.0.min(q.x), a.1.min(q.y)));
                let (rr, b) = self.trail.iter().fold((r.right(), r.bottom()), |a, q| (a.0.max(q.right()), a.1.max(q.bottom())));
                own.push(Rect::new(l, t, rr - l, b - t));
            }
            *crate::capture::OWN.lock().unwrap() = own;
        }

        if self.hud != Hud::Hidden || self.fade.x > 0.0 {
            busy = true;
            for q in [&mut self.pill_w, &mut self.pill_h, &mut self.drop, &mut self.fade, &mut self.level, &mut self.spin] {
                q.step(dt);
            }
            self.text_a = (self.text_a + dt * 7.5).min(1.0);
            self.edit.blink += dt;
            self.rot += dt * (0.10 + 1.15 * self.spin.x);
            self.refresh_backdrop();
            let _g = self.gpu.lock.lock().unwrap();
            self.draw_hud(&self.hud_sf.tg, now)?;
            unsafe { self.hud_sf.sc.Present(0, DXGI_PRESENT(0)).ok()? };
            drop(_g);
            self.place_hits();
            if self.hud == Hud::Hidden && self.fade.x <= 0.001 && !self.fade.moving() {
                self.seen = false;
                self.hud_sf.show(false);
                if self.capturing {
                    self.capturing = false;
                    self.cap.release();
                }
            }
        }

        if let Some(mut c) = self.cur.take() {
            busy = true;
            let k = (c.t0.elapsed().as_secs_f32() * 1000.0 / c.ms).min(1.0);
            let e = if c.drag { k * k * (3.0 - 2.0 * k) } else { ease(k) };
            let (dx, dy) = (c.to.0 - c.from.0, c.to.1 - c.from.1);
            let bow = if c.drag { 0.0 } else { (k * std::f32::consts::PI).sin() * 0.055 };
            let (mut nx, mut ny) = (c.from.0 + dx * e - dy * bow, c.from.1 + dy * e + dx * bow);
            if let Some((ox, oy, rx, ry, f)) = &mut c.orbit {
                *f += dt / 0.42;
                (nx, ny) = loop_at(*ox, *oy, *rx, *ry, 1.0 - (1.0 - f.min(1.0)).powi(3));
                // Then step aside so the thing just circled stays readable.
                let off = ((*f - 1.0) / 0.5).clamp(0.0, 1.0);
                let off = off * off * (3.0 - 2.0 * off) * 13.0 * self.s;
                (nx, ny) = (nx + off * 0.5, ny - off);
                if *f >= 1.5 {
                    c.orbit = None;
                    c.from = (nx, ny);
                    c.to = (nx, ny);
                }
            }
            let mix = 1.0 - (-dt * 42.0f32).exp();
            c.vx += ((nx - c.x) * 0.07 / dt * 0.55 - c.vx) * mix;
            c.vy += ((ny - c.y) * 0.07 / dt * 0.55 - c.vy) * mix;
            c.x = nx;
            c.y = ny;
            c.lean += ((c.vx / (self.s * 900.0)).clamp(-0.22, 0.22) - c.lean) * (1.0 - (-dt * 20.0f32).exp());
            c.press = if c.drag && k < 1.0 { 1.0 } else { (c.press - dt * 6.5).max(0.0) };
            if c.ring > 0.0 {
                c.ring += dt * 2.7;
                if c.ring >= 1.0 {
                    c.ring = 0.0;
                }
            }
            c.alpha.step(dt);
            if c.alpha.to == 0.0 && c.alpha.x < 0.004 {
                drop(c);
            } else {
                let half = c.sf.tg.w as f32 / 2.0;
                let (wx, wy) = ((c.x - half).floor(), (c.y - half).floor());
                {
                    let _g = self.gpu.lock.lock().unwrap();
                    self.draw_cursor(&c.sf.tg, &c, now, (c.x - wx, c.y - wy));
                    unsafe { c.sf.sc.Present(0, DXGI_PRESENT(0)).ok()? };
                }
                c.sf.place(wx as i32, wy as i32);
                self.cur = Some(c);
            }
        }

        let mut notes = std::mem::take(&mut self.notes);
        let (under, pad) = (self.under(), 30.0 * self.s);
        for n in &mut notes {
            if n.leaves.is_some() && !n.pinned && n.grab.is_none() {
                n.drop.to = (under + n.below - pad).round();
                if n.drop.moving() {
                    busy = true;
                    n.drop.step(dt);
                    n.sf.place(n.sf.x, n.drop.x.round() as i32);
                }
            }
            let live = n.alpha.moving() || n.close.moving() || n.shown < n.len as f32 + 20.0;
            if live || n.dirty {
                busy = true;
                n.alpha.step(dt);
                n.close.step(dt);
                n.shown += dt * (150.0 + n.len as f32 * 0.9);
                n.dirty = false;
                let _g = self.gpu.lock.lock().unwrap();
                self.draw_note(&n.sf.tg, n, now)?;
                unsafe { n.sf.sc.Present(0, DXGI_PRESENT(0)).ok()? };
            }
        }
        notes.retain(|n| !(n.dying && n.alpha.x < 0.01));
        self.notes = notes;

        let mut loops = std::mem::take(&mut self.loops);
        for l in &mut loops {
            if l.t < 1.0 || l.alpha.moving() || l.dirty {
                busy = true;
                l.t = (l.t + dt / 0.42).min(1.0);
                l.alpha.step(dt);
                l.dirty = false;
                let _g = self.gpu.lock.lock().unwrap();
                self.draw_loop(&l.sf.tg, l, now);
                unsafe { l.sf.sc.Present(0, DXGI_PRESENT(0)).ok()? };
            }
        }
        loops.retain(|l| !(l.dying && l.alpha.x < 0.01));
        self.loops = loops;
        Ok(busy)
    }

    /// Keep a blurred copy of what is behind the pill, for the frosted glass.
    fn refresh_backdrop(&mut self) {
        if self.showable || !self.cap.is_ready() {
            return;
        }
        let seq = self.cap.seq.load(Ordering::SeqCst);
        if self.back.as_ref().map(|b| b.2 == seq).unwrap_or(false) {
            return;
        }
        let (w, h) = (self.hud_sf.tg.w, self.hud_sf.tg.h);
        if self.back.is_none() {
            let bind = (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32;
            let t = match self.gpu.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, bind, 0, D3D11_USAGE_DEFAULT, 0, D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32, None, 0) {
                Ok(t) => t,
                Err(e) => return log(format!("frosted glass: {e}")),
            };
            let mut v = None;
            if let Err(e) = unsafe { self.gpu.dev.CreateShaderResourceView(&t, None, Some(&mut v)) } {
                return log(format!("frosted glass view: {e}"));
            }
            log("frosted glass on");
            self.back = Some((t, v.unwrap(), 0));
        }
        let b = self.back.as_mut().unwrap();
        b.2 = seq;
        let (x, y) = (self.hud_sf.x.max(0) as u32, self.hud_sf.y.max(0) as u32);
        let _g = self.gpu.lock.lock().unwrap();
        unsafe {
            let bx = D3D11_BOX { left: x, top: y, front: 0, right: (x + w).min(self.gpu.w), bottom: (y + h).min(self.gpu.h), back: 1 };
            self.gpu.ctx.CopySubresourceRegion(&b.0, 0, 0, 0, 0, &self.cap.latest, 0, Some(&bx));
            self.gpu.ctx.GenerateMips(&b.1);
        }
    }

    fn quad(&self, t: &Target, ps: usize, mut cb: Cb, now: f32) {
        cb.size = [t.w as f32, t.h as f32];
        cb.time = now;
        cb.s = self.s;
        unsafe {
            let c = &self.gpu.ctx;
            c.ClearRenderTargetView(&t.rtv, &[0.0; 4]);
            c.OMSetRenderTargets(Some(&[Some(t.rtv.clone())]), None);
            c.OMSetBlendState(None, None, 0xffffffff);
            c.RSSetState(None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: t.w as f32, Height: t.h as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(&self.ps[ps], None);
            c.UpdateSubresource(&self.cb, 0, None, &cb as *const _ as _, 0, 0);
            c.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.samp.clone())]));
            c.PSSetShaderResources(0, Some(&[Some(self.logo.clone()), self.back.as_ref().map(|b| b.1.clone())]));
            c.Draw(3, 0);
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None, None]));
        }
    }

    fn ink(&self, c: [f32; 3], a: f32) -> &ID2D1SolidColorBrush {
        unsafe {
            self.brush.SetColor(&col(c, 1.0));
            self.brush.SetOpacity(a);
        }
        &self.brush
    }

    fn place_hits(&mut self) {
        let (p, s) = (self.pill(), self.s);
        let mut v = vec![];
        let btn = |r: f32, inset: f32| Rect::new(p.right() - (inset + r * 2.0) * s, p.cy() - r * s, r * 2.0 * s, r * 2.0 * s);
        match self.hud {
            Hud::Working(_) | Hud::Listening(_) => v.push((Hit::Stop, btn(12.0, 3.0))),
            Hud::Bar => {
                v.push((if self.edit.t.is_empty() { Hit::Mic } else { Hit::Send }, btn(13.0, 3.5)));
                v.push((Hit::Field, Rect::new(p.x, p.y, p.w - 33.0 * s, p.h)));
            }
            Hud::Ask(_) => {
                let no = Rect::new(p.right() - 54.0 * s, p.y + 5.0 * s, 48.0 * s, p.h - 10.0 * s);
                v.push((Hit::Deny, no));
                v.push((Hit::Allow, Rect::new(no.x - 70.0 * s, no.y, 64.0 * s, no.h)));
            }
            _ => {}
        }
        if self.hud != Hud::Hidden {
            let r = SPARK_R * 1.05 * s;
            v.push((Hit::Spark, Rect::new(self.hud_sf.tg.w as f32 / 2.0 - r, SPARK_Y * s - r, r * 2.0, r * 1.75)));
        }
        self.hits = v;
    }

    fn draw_hud(&self, t: &Target, now: f32) -> Res<()> {
        let s = self.s;
        let p = self.pill();
        let bar = (self.pill_h.x - 30.0) / 4.0;
        let breathe = 1.0 + 0.018 * (now * 2.1).sin() + 0.05 * self.level.x;
        let cb = Cb {
            a: [p.cx(), p.cy(), p.w / 2.0, p.h / 2.0],
            b: [t.w as f32 / 2.0, (SPARK_Y + self.drop.x) * s, SPARK_R * s * breathe * (0.7 + 0.3 * self.fade.x), self.rot],
            c: [self.fade.x, 0.92 + 0.10 * (now * 2.6).sin() + 0.5 * self.level.x, self.spin.x, if self.back.is_some() { 1.0 } else { 0.0 }],
            d: [self.level.x, if self.hud == Hud::Bar { bar.clamp(0.0, 1.0) } else { 0.0 }, (self.pill_h.x * 0.5).min(23.0) * s, 1.0],
            ..Default::default()
        };
        self.quad(t, 0, cb, now);
        let a = self.fade.x * self.text_a;
        if self.hud == Hud::Hidden || a < 0.01 {
            return Ok(());
        }
        unsafe {
            let g = &self.d2d;
            g.SetTarget(&t.bmp);
            g.BeginDraw();
            g.SetTransform(&Matrix3x2::identity());
            let Some((txt, size, lay, _)) = &self.label else { return g.EndDraw(None, None) };
            let mut m = DWRITE_TEXT_METRICS::default();
            lay.GetMetrics(&mut m)?;
            let ty = p.cy() - m.height / 2.0 - 0.3 * s;
            let button = |c: (f32, f32), r: f32, hot: bool| {
                let r = r * s * if hot { 1.06 } else { 1.0 };
                g.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: c.0, Y: c.1 }, radiusX: r, radiusY: r }, self.ink([0.055, 0.04, 0.035], a));
            };
            match &self.hud {
                Hud::Working(_) | Hud::Listening(_) => {
                    // While the pill is still growing, words must not run under the button.
                    g.PushAxisAlignedClip(&D2D_RECT_F { left: p.x, top: p.y, right: p.right() - 27.0 * s, bottom: p.bottom() }, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    g.DrawTextLayout(Vector2 { X: p.x + 14.0 * s, Y: ty }, lay, self.ink(INK, a), D2D1_DRAW_TEXT_OPTIONS_NONE);
                    g.PopAxisAlignedClip();
                    let c = (p.right() - 15.5 * s, p.cy());
                    button(c, 9.6, self.hover == Some(Hit::Stop));
                    let k = 3.35 * s;
                    g.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: c.0 - k, top: c.1 - k, right: c.0 + k, bottom: c.1 + k }, radiusX: 1.3 * s, radiusY: 1.3 * s }, self.ink([1.0; 3], a));
                }
                Hud::Done(_) => {
                    g.DrawTextLayout(Vector2 { X: p.cx() - m.width / 2.0, Y: ty }, lay, self.ink(INK, a), D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
                Hud::Ask(_) => {
                    g.DrawTextLayout(Vector2 { X: p.x + 16.0 * s, Y: ty }, lay, self.ink(INK, a), D2D1_DRAW_TEXT_OPTIONS_NONE);
                    for (h, label, bg, fg) in [(Hit::Allow, "Allow", [0.875, 0.345, 0.13], [1.0f32; 3]), (Hit::Deny, "No", [0.125, 0.082, 0.063], INK)] {
                        let Some(r) = self.hits.iter().find(|x| x.0 == h).map(|x| x.1) else { continue };
                        let hot = self.hover == Some(h);
                        let al = if h == Hit::Allow { if hot { 1.0 } else { 0.94 } } else if hot { 0.17 } else { 0.09 };
                        g.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rf(r), radiusX: r.h / 2.0, radiusY: r.h / 2.0 }, self.ink(bg, a * al));
                        let (l, w, hh) = self.layout(label, 13.6, 500, 9000.0)?;
                        g.DrawTextLayout(Vector2 { X: r.cx() - w / 2.0, Y: r.cy() - hh / 2.0 - 0.3 * s }, &l, self.ink(fg, a), D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                Hud::Bar => {
                    let field = Rect::new(p.x + 15.0 * s, p.y, p.w - 54.0 * s, p.h);
                    let caret = |i: usize| {
                        let (mut x, mut y, mut hm) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
                        let _ = lay.HitTestTextPosition(i as u32, false, &mut x, &mut y, &mut hm);
                        x
                    };
                    let cx = caret(self.edit.at);
                    let sc = (cx - field.w + 4.0 * s).max(0.0);
                    g.PushAxisAlignedClip(&D2D_RECT_F { left: field.x - 2.0 * s, top: field.y, right: field.right() + 3.0 * s, bottom: field.bottom() }, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let (sa, sb) = self.sel();
                    let hgt = size * s * 1.22;
                    if sa != sb {
                        let r = Rect::new(field.x + caret(sa) - sc, p.cy() - hgt / 2.0, caret(sb) - caret(sa), hgt);
                        g.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rf(r), radiusX: 3.0 * s, radiusY: 3.0 * s }, self.ink([1.0, 0.56, 0.32], 0.45 * a));
                    }
                    if txt.is_empty() {
                        let (l, _, hh) = self.layout("Ask Claude", *size, 400, 9000.0)?;
                        g.DrawTextLayout(Vector2 { X: field.x, Y: p.cy() - hh / 2.0 - 0.3 * s }, &l, self.ink(INK, 0.42 * a), D2D1_DRAW_TEXT_OPTIONS_NONE);
                    } else {
                        g.DrawTextLayout(Vector2 { X: field.x - sc, Y: ty }, lay, self.ink(INK, a), D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                    if self.edit.blink % 1.06 < 0.56 {
                        let r = Rect::new(field.x + cx - sc + if txt.is_empty() { -0.7 } else { 0.6 } * s, p.cy() - hgt / 2.0, 1.4 * s, hgt);
                        g.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rf(r), radiusX: 0.7 * s, radiusY: 0.7 * s }, self.ink([0.88, 0.36, 0.14], a));
                    }
                    g.PopAxisAlignedClip();
                    let c = (p.right() - 17.0 * s, p.cy());
                    button(c, 11.4, matches!(self.hover, Some(Hit::Send | Hit::Mic)));
                    if txt.trim().is_empty() {
                        self.draw_mic(c.0, c.1, a);
                    } else {
                        let line = |x0: f32, y0: f32, x1: f32, y1: f32| {
                            g.DrawLine(Vector2 { X: c.0 + x0 * s, Y: c.1 + y0 * s }, Vector2 { X: c.0 + x1 * s, Y: c.1 + y1 * s }, self.ink([1.0; 3], a), 1.55 * s, &self.round)
                        };
                        line(0.0, 4.4, 0.0, -4.2);
                        line(-3.6, -0.7, 0.0, -4.3);
                        line(3.6, -0.7, 0.0, -4.3);
                    }
                }
                Hud::Hidden | Hud::Spark => {}
            }
            g.EndDraw(None, None)?;
            g.SetTarget(None);
        }
        Ok(())
    }

    /// White microphone, sized for the round button.
    fn draw_mic(&self, x: f32, y: f32, a: f32) {
        let s = self.s * 0.62;
        let w = 1.25 * self.s;
        let v = |dx: f32, dy: f32| Vector2 { X: x + dx * s, Y: y + dy * s };
        let ink = self.ink([1.0; 3], a);
        unsafe {
            let g = &self.d2d;
            let r = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x - 3.0 * s, top: y - 9.0 * s, right: x + 3.0 * s, bottom: y + 2.0 * s }, radiusX: 3.0 * s, radiusY: 3.0 * s };
            g.FillRoundedRectangle(&r, ink);
            let mut last = v(-6.0, -1.0);
            for i in 1..=18 {
                let t = std::f32::consts::PI * (1.0 - i as f32 / 18.0);
                let n = v(6.0 * t.cos(), -1.0 + 6.6 * t.sin());
                g.DrawLine(last, n, ink, w, &self.round);
                last = n;
            }
            g.DrawLine(v(0.0, 5.8), v(0.0, 9.0), ink, w, &self.round);
        }
    }

    fn draw_cursor(&self, t: &Target, c: &Cursor, now: f32, tip: (f32, f32)) {
        let hex = |v: u32| [(v >> 16 & 255) as f32 / 255.0, (v >> 8 & 255) as f32 / 255.0, (v & 255) as f32 / 255.0];
        // Flat colours on purpose: at this size a gradient only looks like a sticker.
        let (body, edge, width, glow) = match config::text("cursor").as_str() {
            "cocoa" => (0x3B2820, 0xFFF4EA, 1.4, 0.42),
            "rust" => (0x9A4529, 0xFFF4EA, 1.4, 0.30),
            "ivory" => (0xFFF6EC, 0xC9653F, 1.5, 0.26),
            _ => (0xD97757, 0xFFFFFF, 1.4, 0.24),
        };
        let (b, e) = (hex(body), hex(edge));
        let cb = Cb {
            a: [tip.0, tip.1, 3.9 * self.s, c.lean * 0.35],
            b: [1.0 + 0.35 * c.press, c.press, c.ring, c.alpha.x],
            c: [c.vx, c.vy, 0.0, 0.0],
            d: [b[0], b[1], b[2], glow],
            e: [e[0], e[1], e[2], width],
            ..Default::default()
        };
        self.quad(t, 1, cb, now);
    }

    fn draw_note(&self, t: &Target, n: &Note, now: f32) -> Res<()> {
        let s = self.s;
        let c = n.card;
        let k = 0.965 + 0.035 * n.alpha.x.min(1.0);
        let cb = Cb {
            a: [c.cx(), c.cy(), c.w / 2.0 * k, c.h / 2.0 * k],
            b: [n.alpha.x, n.close.x, c.x - 1.0 * s, c.y - 1.0 * s],
            c: [n.tint[0], n.tint[1], n.tint[2], 9.5 * s],
            ..Default::default()
        };
        self.quad(t, 2, cb, now);
        unsafe {
            let g = &self.d2d;
            g.SetTarget(&t.bmp);
            g.BeginDraw();
            g.SetTransform(&Matrix3x2::identity());
            let at = Vector2 { X: c.x + 12.0 * s, Y: c.y + 8.5 * s };
            let shown = (n.shown as u32).min(n.len);
            // The unwritten part is laid out but transparent, so lines never jump while it types.
            n.layout.SetDrawingEffect(None, DWRITE_TEXT_RANGE { startPosition: 0, length: n.len })?;
            if shown < n.len {
                let clear = g.CreateSolidColorBrush(&col([0.0; 3], 0.0), None)?;
                n.layout.SetDrawingEffect(&clear, DWRITE_TEXT_RANGE { startPosition: shown, length: n.len - shown })?;
            }
            g.DrawTextLayout(at, &n.layout, self.ink([0.04, 0.035, 0.03], n.alpha.x), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
            let tail = 1.0 - ((n.shown - n.len as f32) / 18.0).clamp(0.0, 1.0);
            if tail > 0.01 {
                let (mut x, mut y, mut hm) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
                n.layout.HitTestTextPosition(shown.saturating_sub(1), true, &mut x, &mut y, &mut hm)?;
                let r = n.font * 0.36 * s * tail.sqrt();
                let e = D2D1_ELLIPSE { point: Vector2 { X: at.X + x + n.font * 0.42 * s, Y: at.Y + y + hm.height * 0.53 }, radiusX: r, radiusY: r };
                g.FillEllipse(&e, self.ink([0.04, 0.035, 0.03], n.alpha.x));
            }
            g.EndDraw(None, None)?;
            g.SetTarget(None);
        }
        Ok(())
    }

    fn draw_loop(&self, t: &Target, l: &Loop, now: f32) {
        let k = 1.0 - (1.0 - l.t).powi(3);
        let cb = Cb { a: [l.at.cx(), l.at.cy(), l.at.w / 2.0, l.at.h / 2.0], b: [k, l.alpha.x, l.seed, 0.0], ..Default::default() };
        self.quad(t, 3, cb, now);
    }

    /// Composite the overlay over the captured desktop into a PNG. `only` uses a plain gradient
    /// instead of the desktop.
    fn snap(&mut self, path: &std::path::Path, only: bool) -> Res<()> {
        let mut f = if only {
            let (w, h) = (self.gpu.w, self.gpu.h);
            let mut b = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
                    let i = ((y * w + x) * 4) as usize;
                    b[i] = (250.0 - 60.0 * u) as u8;
                    b[i + 1] = (150.0 + 80.0 * v + 20.0 * (u * 9.0).sin()) as u8;
                    b[i + 2] = (70.0 + 60.0 * u) as u8;
                    b[i + 3] = 255;
                }
            }
            Frame { w, h, bgra: b }
        } else {
            self.cap.acquire();
            let r = self.cap.grab();
            self.cap.release();
            r?
        };
        let now = self.t0.elapsed().as_secs_f32();
        let mk = self.maker();
        let mut jobs: Vec<(i32, i32, Vec<u8>, u32, u32)> = vec![];
        let shoot = |x: i32, y: i32, w: u32, h: u32, draw: &dyn Fn(&Target) -> Res<()>| -> Res<(i32, i32, Vec<u8>, u32, u32)> {
            let (tex, tg) = mk.offscreen(w, h)?;
            {
                let _g = self.gpu.lock.lock().unwrap();
                draw(&tg)?;
            }
            Ok((x, y, self.gpu.read(&tex, 0, 0, w, h)?, w, h))
        };
        for l in &self.loops {
            jobs.push(shoot(l.sf.x, l.sf.y, l.sf.tg.w, l.sf.tg.h, &|t| {
                self.draw_loop(t, l, now);
                Ok(())
            })?);
        }
        for n in &self.notes {
            jobs.push(shoot(n.sf.x, n.sf.y, n.sf.tg.w, n.sf.tg.h, &|t| self.draw_note(t, n, now))?);
        }
        if self.hud != Hud::Hidden {
            jobs.push(shoot(self.hud_sf.x, self.hud_sf.y, self.hud_sf.tg.w, self.hud_sf.tg.h, &|t| self.draw_hud(t, now))?);
        }
        if let Some(c) = &self.cur {
            jobs.push(shoot(c.sf.x, c.sf.y, c.sf.tg.w, c.sf.tg.h, &|t| {
                self.draw_cursor(t, c, now, (c.x - c.sf.x as f32, c.y - c.sf.y as f32));
                Ok(())
            })?);
        }
        for (x0, y0, px, w, h) in jobs {
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let (sx, sy) = (x0 + x, y0 + y);
                    if sx < 0 || sy < 0 || sx >= f.w as i32 || sy >= f.h as i32 {
                        continue;
                    }
                    let i = ((y * w as i32 + x) * 4) as usize;
                    let o = ((sy as u32 * f.w + sx as u32) * 4) as usize;
                    let a = px[i + 3] as u32;
                    for c in 0..3 {
                        f.bgra[o + c] = (px[i + c] as u32 + f.bgra[o + c] as u32 * (255 - a) / 255).min(255) as u8;
                    }
                }
            }
        }
        f.png(path).map_err(|e| Error::new(E_FAIL, e.to_string()))
    }
}

/// Cards show plain text, so drop the markdown Claude sometimes writes anyway.
fn plain(t: &str) -> String {
    t.trim().lines().map(|l| l.strip_prefix("- ").map(|r| format!("\u{2022} {r}")).unwrap_or(l.trim_start_matches('#').trim().to_string())).collect::<Vec<_>>().join("\n").replace("**", "").replace('`', "")
}

fn loop_size(r: Rect, s: f32) -> (f32, f32) {
    (r.w / 2.0 * 1.10 + 13.0 * s, r.h / 2.0 * 1.12 + 10.0 * s)
}

/// Point on a marker loop, `f` 0..1 along the stroke. Matches ps_loop.
fn loop_at(cx: f32, cy: f32, rx: f32, ry: f32, f: f32) -> (f32, f32) {
    let a = -2.2 + f * std::f32::consts::TAU * 1.09;
    let g = 1.0 - 0.055 * (f - 0.5);
    (cx + rx * g * a.cos(), cy + ry * g * a.sin())
}

pub fn loop_ends(r: Rect, screen_h: f32) -> ((f32, f32), (f32, f32)) {
    let mut s = config::get("scale").as_f64().unwrap_or(0.0) as f32;
    if s <= 0.1 {
        s = (screen_h / 1080.0).clamp(1.0, 2.4);
    }
    let (rx, ry) = loop_size(r, s);
    (loop_at(r.cx(), r.cy(), rx, ry, 0.0), loop_at(r.cx(), r.cy(), rx, ry, 1.0))
}

struct Maker<'a> {
    gpu: &'a Arc<Gpu>,
    d2d: &'a ID2D1DeviceContext,
    dcomp: &'a IDCompositionDevice,
    showable: bool,
}

impl Maker<'_> {
    fn target(&self, tex: &ID3D11Texture2D, w: u32, h: u32) -> Res<Target> {
        unsafe {
            let mut rtv = None;
            self.gpu.dev.CreateRenderTargetView(tex, None, Some(&mut rtv))?;
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = self.d2d.CreateBitmapFromDxgiSurface(&tex.cast::<IDXGISurface>()?, Some(&props))?;
            Ok(Target { rtv: rtv.unwrap(), bmp, w, h })
        }
    }

    fn offscreen(&self, w: u32, h: u32) -> Res<(ID3D11Texture2D, Target)> {
        let t = self.gpu.texture(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET.0 as u32, 1, D3D11_USAGE_DEFAULT, 0, 0, None, 0)?;
        let g = self.target(&t, w, h)?;
        Ok((t, g))
    }

    fn surface(&self, x: i32, y: i32, w: u32, h: u32) -> Res<Surface> {
        unsafe {
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hi = GetModuleHandleW(None)?;
            let hwnd = CreateWindowExW(ex, w!("UpdraftOverlay"), w!("Updraft"), WS_POPUP, x, y, w as i32, h as i32, None, None, Some(hi.into()), None)?;
            if !self.showable {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            let dxgi: IDXGIDevice = self.gpu.dev.cast()?;
            let fac: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let sc = fac.CreateSwapChainForComposition(&self.gpu.dev, &desc, None)?;
            let tex: ID3D11Texture2D = sc.GetBuffer(0)?;
            let tg = self.target(&tex, w, h)?;
            let target = self.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let vis = self.dcomp.CreateVisual()?;
            vis.SetContent(&sc)?;
            target.SetRoot(&vis)?;
            self.dcomp.Commit()?;
            Ok(Surface { hwnd, sc, tg, _dc: (target, vis), x, y, solid: false })
        }
    }
}

impl Surface {
    fn show(&self, on: bool) {
        unsafe {
            if on {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
    fn place(&mut self, x: i32, y: i32) {
        if (x, y) != (self.x, self.y) {
            self.x = x;
            self.y = y;
            unsafe {
                let _ = SetWindowPos(self.hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER);
            }
        }
    }
    fn ex(&mut self, bit: u32, on: bool) {
        unsafe {
            let v = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let n = if on { v | bit } else { v & !bit };
            if n != v {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, n as isize);
            }
        }
    }
    /// Take mouse input, or let it pass to whatever is underneath.
    fn catch(&mut self, on: bool) {
        if on != self.solid {
            self.solid = on;
            self.ex(WS_EX_TRANSPARENT.0, !on);
        }
    }
}

#[allow(dead_code)]
fn to_client(h: HWND, x: i32, y: i32) -> (i32, i32) {
    let mut p = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(h, &mut p);
    }
    (p.x, p.y)
}
