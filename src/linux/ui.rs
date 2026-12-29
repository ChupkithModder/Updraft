//! The overlay: see-through X11 windows that let clicks fall through, drawn with Cairo. Needs a compositing
//! window manager (XFCE, KDE, picom and friends) for the see-through part.
use crate::capture::{Capture, Frame};
use crate::gpu::Gpu;
use crate::util::*;
use crate::x::{self, x};
use crate::{config, input};
use crate::paint;
use gtk::cairo;
use gtk::gdk;
use gtk::glib;
use gtk::pango;
use gtk::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::*;
use std::sync::mpsc::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, InputFocus};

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
}

impl Ui {
    fn go(&self, c: Cmd) {
        let _ = self.tx.send(c);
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

enum Ev {
    Down(f32, f32),
    Up(f32, f32),
    Move,
    Key(gdk::keys::Key, bool, bool),
    Text(String),
    Blur,
}

thread_local! {
    static EVENTS: RefCell<Vec<(u32, Ev)>> = const { RefCell::new(vec![]) };
}

fn event(w: u32, e: Ev) {
    EVENTS.with(|q| q.borrow_mut().push((w, e)));
}

/// One overlay window and the picture it shows.
struct Surface {
    win: gtk::Window,
    img: Rc<RefCell<cairo::ImageSurface>>,
    xid: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    solid: bool,
}

impl Surface {
    fn new(x_: i32, y_: i32, w: u32, h: u32) -> Res<Self> {
        let win = gtk::Window::new(gtk::WindowType::Popup);
        win.set_title("Updraft");
        win.set_app_paintable(true);
        if let Some(v) = gtk::prelude::WidgetExt::screen(&win).and_then(|s| s.rgba_visual()) {
            win.set_visual(Some(&v));
        }
        win.set_type_hint(gdk::WindowTypeHint::Notification);
        win.set_default_size(w as i32, h as i32);
        win.resize(w as i32, h as i32);
        win.move_(x_, y_);
        let img = Rc::new(RefCell::new(cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32)?));
        let shown = img.clone();
        win.connect_draw(move |_, c| {
            c.set_operator(cairo::Operator::Source);
            let _ = c.set_source_surface(&*shown.borrow(), 0.0, 0.0);
            let _ = c.paint();
            glib::Propagation::Stop
        });
        win.add_events(gdk::EventMask::BUTTON_PRESS_MASK | gdk::EventMask::BUTTON_RELEASE_MASK | gdk::EventMask::POINTER_MOTION_MASK | gdk::EventMask::KEY_PRESS_MASK | gdk::EventMask::FOCUS_CHANGE_MASK);
        win.realize();
        let xid = win.window().and_then(|g| g.downcast::<gdkx11::X11Window>().ok()).ok_or("no X window")?.xid() as u32;
        win.connect_button_press_event(move |_, e| {
            let p = e.position();
            if e.button() == 1 && e.event_type() == gdk::EventType::ButtonPress {
                event(xid, Ev::Down(p.0 as f32, p.1 as f32));
            }
            glib::Propagation::Stop
        });
        win.connect_button_release_event(move |_, e| {
            let p = e.position();
            if e.button() == 1 {
                event(xid, Ev::Up(p.0 as f32, p.1 as f32));
            }
            glib::Propagation::Stop
        });
        win.connect_motion_notify_event(move |_, _| {
            event(xid, Ev::Move);
            glib::Propagation::Proceed
        });
        x::OVERLAYS.lock().unwrap().push(xid);
        let sf = Self { win, img, xid, x: x_, y: y_, w, h, solid: false };
        sf.shape(false);
        Ok(sf)
    }

    fn show(&self, on: bool) {
        if on {
            self.win.show();
            if let Some(g) = self.win.window() {
                g.raise();
                g.display().sync();
            }
            self.show_shaped();
        } else {
            self.win.hide();
        }
    }

    fn place(&mut self, x_: i32, y_: i32) {
        if (x_, y_) != (self.x, self.y) {
            self.x = x_;
            self.y = y_;
            self.win.move_(x_, y_);
        }
    }

    /// Catch the mouse, or let it fall through.
    fn catch(&mut self, on: bool) {
        // While we click, the input thread has already let go of every window.
        let on = on && !input::BUSY.load(Ordering::SeqCst);
        if input::BUSY.load(Ordering::SeqCst) {
            self.solid = false;
        }
        if on != self.solid {
            self.solid = on;
            self.shape(on);
        }
    }

    /// Set straight on the X window, the same way the input thread does it just before a click.
    fn shape(&self, solid: bool) {
        use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
        use x11rb::protocol::xproto::{ClipOrdering, Rectangle};
        let all = [Rectangle { x: 0, y: 0, width: self.w as u16, height: self.h as u16 }];
        let _ = x().c.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, self.xid, 0, 0, if solid { &all } else { &[] });
        let _ = x().c.flush();
    }

    fn show_shaped(&self) {
        // GTK may set a shape of its own while mapping.
        x::sync();
        self.shape(self.solid);
    }

    /// Redraw the picture's pixels, then whatever is drawn over them.
    fn paint(&self, pixels: impl FnOnce(&mut [u8], usize, usize, usize), over: impl FnOnce(&cairo::Context) -> Res<()>) -> Res<()> {
        {
            let mut img = self.img.borrow_mut();
            let stride = img.stride() as usize;
            let mut data = img.data()?;
            pixels(&mut data, self.w as usize, self.h as usize, stride);
        }
        let c = cairo::Context::new(&*self.img.borrow())?;
        over(&c)?;
        drop(c);
        self.win.queue_draw();
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        x::OVERLAYS.lock().unwrap().retain(|w| *w != self.xid);
        unsafe { self.win.destroy() };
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
    layout: pango::Layout,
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
    t: Vec<char>,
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
    family: String,
    pc: pango::Context,
    im: gtk::IMMulticontext,
    t0: Instant,
    tl: f32,

    hud_sf: Surface,
    hud: Hud,
    pill_w: Spring,
    pill_h: Spring,
    drop: Spring,
    fade: Spring,
    text_a: f32,
    label: Option<(String, f32, pango::Layout, f32)>,
    edit: Edit,
    hits: Vec<(Hit, Rect)>,
    hover: Option<Hit>,
    level: Spring,
    rot: f32,
    trail: [Rect; 4],
    spin: Spring,
    since: Instant,
    capturing: bool,
    prev_fg: u32,
    confirm: Option<Sender<bool>>,
    after: Option<Hud>,
    seen: bool,

    cur: Option<Cursor>,
    notes: Vec<Note>,
    loops: Vec<Loop>,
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
    gtk::init()?;
    let (tx, rx) = channel::<Cmd>();
    let ui = Ui { tx };
    let app = Rc::new(RefCell::new(App::new(gpu, cap, ev)?));
    if !gdk::Screen::default().is_some_and(|s| s.is_composited()) {
        log("no compositing manager: the overlay will have solid backgrounds (turn compositing on, or run picom)");
    }
    input::register_hotkey(&config::text("hotkey"));
    let _ = ready.send(ui);
    let mut idle = 0u32;
    glib::timeout_add_local(Duration::from_millis(14), move || {
        let mut app = app.borrow_mut();
        if input::HOTKEY.swap(false, Ordering::SeqCst) {
            app.toggle();
        }
        while let Ok(c) = rx.try_recv() {
            idle = 0;
            if !app.command(c) {
                gtk::main_quit();
                return glib::ControlFlow::Break;
            }
        }
        for e in EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut())) {
            idle = 0;
            app.input(e);
        }
        // With nothing on screen there is nothing to hover, move or draw.
        if app.notes.is_empty() && app.hud == Hud::Hidden && app.cur.is_none() && app.loops.is_empty() && app.fade.x <= 0.0 && idle > 3 {
            app.tl = app.t0.elapsed().as_secs_f32();
            return glib::ControlFlow::Continue;
        }
        app.poll();
        match app.frame() {
            Ok(true) => idle = 0,
            Ok(false) => idle = idle.saturating_add(1),
            Err(e) => log(format!("overlay: {e}")),
        }
        glib::ControlFlow::Continue
    });
    gtk::main();
    Ok(())
}

impl App {
    fn new(gpu: Arc<Gpu>, cap: Arc<Capture>, ev: Box<dyn Fn(Event)>) -> Res<Self> {
        let map = pangocairo::FontMap::default();
        let pc = map.create_context();
        let names: Vec<String> = map.list_families().iter().map(|f| f.name().to_string()).collect();
        let family = ["SF Pro Display", "Inter", "Cantarell", "Noto Sans"].iter().find(|f| names.iter().any(|n| n == *f)).copied().unwrap_or("Sans").to_string();
        log(format!("overlay font: {family}"));
        let mut s = config::get("scale").as_f64().unwrap_or(0.0) as f32;
        if s <= 0.1 {
            s = (gpu.h as f32 / 1080.0).clamp(1.0, 2.4);
        }
        s = s.min(gpu.w as f32 / (HUD_W + 10.0));
        let showable = config::flag("show_in_recordings");
        let (w, h) = ((HUD_W * s) as u32, (HUD_H * s) as u32);
        let hud_sf = Surface::new(((gpu.w - w) / 2) as i32, 0, w, h)?;
        let id = hud_sf.xid;
        let im = gtk::IMMulticontext::new();
        im.set_client_window(hud_sf.win.window().as_ref());
        im.connect_commit(move |_, t| event(id, Ev::Text(t.to_string())));
        let keys = im.clone();
        hud_sf.win.connect_key_press_event(move |_, e| {
            if !keys.filter_keypress(e) {
                let m = e.state();
                let ctrl = m.contains(gdk::ModifierType::CONTROL_MASK);
                event(id, Ev::Key(e.keyval().to_lower(), ctrl, m.contains(gdk::ModifierType::SHIFT_MASK)));
            }
            glib::Propagation::Stop
        });
        hud_sf.win.connect_focus_out_event(move |_, _| {
            event(id, Ev::Blur);
            glib::Propagation::Proceed
        });
        Ok(Self {
            s, family, pc, im,
            t0: Instant::now(), tl: 0.0, hud_sf, hud: Hud::Hidden, pill_w: Spring::new(110.0, 21.0), pill_h: Spring::new(30.0, 21.0),
            drop: Spring::new(-26.0, 17.0), fade: Spring::new(0.0, 22.0), text_a: 0.0, label: None, edit: Edit::default(), hits: vec![], hover: None,
            level: Spring::new(0.0, 18.0), rot: 0.0, trail: [Rect::default(); 4], spin: Spring::new(0.0, 5.0), since: Instant::now(), capturing: false, prev_fg: 0,
            confirm: None, after: None, seen: false, cur: None, notes: vec![], loops: vec![], showable, gpu, cap, ev,
        })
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
        let x = x();
        if let Some(f) = x.c.get_input_focus().ok().and_then(|c| c.reply().ok()) {
            if f.focus != self.hud_sf.xid {
                self.prev_fg = f.focus;
            }
        }
        // An unmapped window cannot take the focus, so wait for it to be on screen.
        self.hud_sf.show(true);
        x::sync();
        let _ = x.c.set_input_focus(InputFocus::PARENT, self.hud_sf.xid, x11rb::CURRENT_TIME);
        let _ = x.c.flush();
        self.im.focus_in();
    }
    fn unfocus(&mut self) {
        let x = x();
        let own = x.c.get_input_focus().ok().and_then(|c| c.reply().ok()).is_some_and(|f| f.focus == self.hud_sf.xid);
        self.im.focus_out();
        self.im.reset();
        if own && self.prev_fg != 0 {
            let _ = x.c.set_input_focus(InputFocus::PARENT, self.prev_fg, x11rb::CURRENT_TIME);
            x::sync();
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

    fn layout(&self, t: &str, size: f32, weight: i32, max: f32) -> (pango::Layout, f32, f32) {
        let l = pango::Layout::new(&self.pc);
        let mut f = pango::FontDescription::new();
        f.set_family(&self.family);
        f.set_weight(if weight >= 500 { pango::Weight::Medium } else { pango::Weight::Normal });
        f.set_absolute_size((size * self.s * pango::SCALE as f32) as f64);
        l.set_font_description(Some(&f));
        if max <= 5000.0 {
            l.set_width((max * self.s * pango::SCALE as f32) as i32);
            l.set_wrap(pango::WrapMode::WordChar);
        }
        l.set_text(t);
        let (w, h) = l.pixel_size();
        (l, w as f32, h as f32)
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
            Hud::Bar => (self.edit.t.iter().collect(), 14.2, 400),
            Hud::Hidden | Hud::Spark => (String::new(), 13.6, 500),
        }
    }

    fn measure(&mut self) {
        if self.hud == Hud::Hidden {
            return;
        }
        let (t, size, wt) = self.words();
        let (l, w, _) = self.layout(&t, size, wt, 9000.0);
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
        let (layout, _, _) = self.layout(text, font, 400, max);
        layout.set_line_spacing(1.04);
        let (w, h) = layout.pixel_size();
        let (cw, ch) = ((w as f32).min(max * s) + 25.0 * s, h as f32 + 18.0 * s);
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
        let sf = Surface::new((x - pad).round() as i32, (y - pad).round() as i32, (cw + pad * 2.0).ceil() as u32, (ch + pad * 2.0).ceil() as u32)?;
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
            sf, card: Rect::new(pad, pad, cw, ch), layout, len: text.chars().count() as u32, shown: 0.0, alpha: Spring { x: 0.0, v: 0.0, to: 1.0, k: 26.0 },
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
        let sf = Surface::new((r.cx() - w / 2.0).round() as i32, (r.cy() - h / 2.0).round() as i32, w.ceil() as u32, h.ceil() as u32)?;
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
            let sf = match Surface::new(hx as i32 - sz as i32 / 2, hy as i32 - sz as i32 / 2, sz, sz) {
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
        if input::PANIC.swap(false, Ordering::SeqCst) && (matches!(self.hud, Hud::Working(_) | Hud::Ask(_)) || crate::engine::TASK.load(Ordering::Relaxed)) {
            self.stop();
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

    /// Where the text cursor before character `i` is, in pixels from the start of the line.
    fn caret(l: &pango::Layout, i: usize) -> f32 {
        let t = l.text();
        let at = t.char_indices().nth(i).map(|c| c.0).unwrap_or(t.len());
        l.index_to_pos(at as i32).x() as f32 / pango::SCALE as f32
    }

    fn input(&mut self, (win, e): (u32, Ev)) {
        if win == self.hud_sf.xid {
            match e {
                Ev::Up(x, y) => match self.hits.iter().find(|q| q.1.has(x, y)).map(|q| q.0) {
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
                Ev::Down(x, _) if self.hud == Hud::Bar => {
                    if let Some((_, _, l, _)) = &self.label {
                        let tx = x - (self.pill().x + 20.0 * self.s) + self.edit.scroll;
                        let (_, byte, trailing) = l.xy_to_index((tx * pango::SCALE as f32) as i32, 4 * pango::SCALE);
                        let at = l.text().char_indices().take_while(|c| c.0 < byte as usize).count() + trailing as usize;
                        self.edit.at = at.min(self.edit.t.len());
                        self.edit.mark = self.edit.at;
                        self.edit.blink = 0.0;
                    }
                }
                Ev::Text(t) if self.hud == Hud::Bar => self.typed(&t),
                Ev::Key(k, ctrl, shift) if self.hud == Hud::Bar => {
                    // Keys the input method passes on as they are still carry a character.
                    match k.to_unicode().filter(|c| !ctrl && !c.is_control()) {
                        Some(c) => self.typed(&c.to_string()),
                        None => self.keydown(k, ctrl, shift),
                    }
                }
                Ev::Blur if self.hud == Hud::Bar && self.edit.t.is_empty() && self.since.elapsed().as_millis() > 400 => self.toggle(),
                _ => {}
            }
            return;
        }
        let s = self.s;
        let Some(n) = self.notes.iter_mut().find(|n| n.sf.xid == win) else { return };
        match e {
            Ev::Down(x, y) => {
                if Rect::new(n.card.x - 11.0 * s, n.card.y - 11.0 * s, 20.0 * s, 20.0 * s).has(x, y) {
                    n.dying = true;
                    n.alpha.to = 0.0;
                } else {
                    n.grab = Some((x as i32, y as i32));
                }
            }
            Ev::Move => {
                if let Some(g) = n.grab {
                    let (px, py) = input::pointer();
                    let (nx, ny) = (px as i32 - g.0, py as i32 - g.1);
                    n.pinned |= (nx - n.sf.x).abs() + (ny - n.sf.y).abs() > 2;
                    n.sf.place(nx, ny);
                }
            }
            Ev::Up(..) => n.grab = None,
            _ => {}
        }
    }

    fn submit(&mut self) {
        let t = self.edit.t.iter().collect::<String>().trim().to_string();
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
    fn insert(&mut self, u: &[char]) {
        let (a, b) = self.sel();
        self.edit.t.splice(a..b, u.iter().copied());
        self.edit.at = a + u.len();
        self.edit.mark = self.edit.at;
        self.edit.blink = 0.0;
        self.measure();
    }
    fn typed(&mut self, t: &str) {
        let u: Vec<char> = t.replace(['\r', '\n', '\t'], " ").chars().filter(|c| !c.is_control()).collect();
        if !u.is_empty() {
            self.insert(&u);
        }
    }
    fn keydown(&mut self, k: gdk::keys::Key, ctrl: bool, shift: bool) {
        use gdk::keys::constants as key;
        let to = match k {
            key::Return | key::KP_Enter => return self.submit(),
            key::Escape => return self.toggle(),
            key::BackSpace => {
                if self.edit.at == self.edit.mark && self.edit.at > 0 {
                    self.edit.mark = if ctrl { self.word(-1) } else { self.edit.at - 1 };
                }
                return self.insert(&[]);
            }
            key::Delete => {
                if self.edit.at == self.edit.mark {
                    self.edit.mark = (self.edit.at + 1).min(self.edit.t.len());
                }
                return self.insert(&[]);
            }
            key::a if ctrl => {
                self.edit.mark = 0;
                self.edit.at = self.edit.t.len();
                return;
            }
            key::c | key::x if ctrl => {
                let (a, b) = self.sel();
                if a != b {
                    input::clip_set(&self.edit.t[a..b].iter().collect::<String>());
                    if k == key::x {
                        self.insert(&[]);
                    }
                }
                return;
            }
            key::v if ctrl => {
                if let Some(t) = input::clip_get() {
                    self.typed(&t);
                }
                return;
            }
            key::Left if ctrl => self.word(-1),
            key::Right if ctrl => self.word(1),
            key::Left => self.edit.at.saturating_sub(1),
            key::Right => (self.edit.at + 1).min(self.edit.t.len()),
            key::Home => 0,
            key::End => self.edit.t.len(),
            _ => return,
        };
        self.edit.at = to;
        if !shift {
            self.edit.mark = to;
        }
        self.edit.blink = 0.0;
    }
    fn word(&self, dir: i32) -> usize {
        let sp = |c: char| c == ' ';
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
    // ---------------------------------------------------------------- frame

    fn pill(&self) -> Rect {
        let s = self.s;
        let (w, h) = (self.pill_w.x * s, self.pill_h.x * s);
        let top = (SPARK_Y + SPARK_R * 1.13 - 2.6) * s + self.drop.x * s;
        Rect::new(self.hud_sf.w as f32 / 2.0 - w / 2.0, top, w, h)
    }

    /// Advance and draw everything. Returns false when nothing is moving.
    fn frame(&mut self) -> Res<bool> {
        let now = self.t0.elapsed().as_secs_f32();
        let dt = (now - self.tl).clamp(0.0005, 0.05);
        self.tl = now;
        let mut busy = false;
        {
            let at = |f: &Surface| Rect::new(f.x as f32, f.y as f32, f.w as f32, f.h as f32);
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
            self.place_hits();
            self.draw_hud(now)?;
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
                let half = c.sf.w as f32 / 2.0;
                let (wx, wy) = ((c.x - half).floor(), (c.y - half).floor());
                self.draw_cursor(&c, (c.x - wx, c.y - wy));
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
                self.draw_note(n)?;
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
                self.draw_loop(l);
            }
        }
        loops.retain(|l| !(l.dying && l.alpha.x < 0.01));
        self.loops = loops;
        Ok(busy)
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
            v.push((Hit::Spark, Rect::new(self.hud_sf.w as f32 / 2.0 - r, SPARK_Y * s - r, r * 2.0, r * 1.75)));
        }
        self.hits = v;
    }

    fn draw_hud(&self, now: f32) -> Res<()> {
        let s = self.s;
        let p = self.pill();
        let bar = (self.pill_h.x - 30.0) / 4.0;
        let breathe = 1.0 + 0.018 * (now * 2.1).sin() + 0.05 * self.level.x;
        let cb = paint::HudIn {
            s,
            time: now,
            pill: [p.cx(), p.cy(), p.w / 2.0, p.h / 2.0],
            spark: [self.hud_sf.w as f32 / 2.0, (SPARK_Y + self.drop.x) * s, SPARK_R * s * breathe * (0.7 + 0.3 * self.fade.x), self.rot],
            alpha: self.fade.x.clamp(0.0, 1.0),
            glow: 0.92 + 0.10 * (now * 2.6).sin() + 0.5 * self.level.x,
            activity: self.spin.x,
            level: self.level.x,
            bar: if self.hud == Hud::Bar { bar.clamp(0.0, 1.0) } else { 0.0 },
            radius: (self.pill_h.x * 0.5).min(23.0) * s,
        };
        self.hud_sf.paint(|b, w, h, st| paint::hud(b, w, h, st, &cb), |g| self.draw_words(g))
    }

    /// Words and buttons over the pill.
    fn draw_words(&self, g: &cairo::Context) -> Res<()> {
        let s = self.s;
        let p = self.pill();
        let a = self.fade.x * self.text_a;
        if self.hud == Hud::Hidden || a < 0.01 {
            return Ok(());
        }
        let Some((txt, size, lay, _)) = &self.label else { return Ok(()) };
        let height = lay.pixel_size().1 as f32;
        let ty = p.cy() - height / 2.0 - 0.3 * s;
        let button = |c: (f32, f32), r: f32, hot: bool| {
            let r = r * s * if hot { 1.06 } else { 1.0 };
            disc(g, c, r, [0.055, 0.04, 0.035], a)
        };
        match &self.hud {
            Hud::Working(_) | Hud::Listening(_) => {
                // While the pill is still growing, words must not run under the button.
                g.save()?;
                g.rectangle(p.x as f64, p.y as f64, (p.w - 27.0 * s).max(0.0) as f64, p.h as f64);
                g.clip();
                text(g, (p.x + 14.0 * s, ty), lay, INK, a)?;
                g.restore()?;
                let c = (p.right() - 15.5 * s, p.cy());
                button(c, 9.6, self.hover == Some(Hit::Stop))?;
                let k = 3.35 * s;
                round_rect(g, Rect::new(c.0 - k, c.1 - k, 2.0 * k, 2.0 * k), 1.3 * s, [1.0; 3], a)?;
            }
            Hud::Done(_) => text(g, (p.cx() - lay.pixel_size().0 as f32 / 2.0, ty), lay, INK, a)?,
            Hud::Ask(_) => {
                text(g, (p.x + 16.0 * s, ty), lay, INK, a)?;
                for (h, label, bg, fg) in [(Hit::Allow, "Allow", [0.875, 0.345, 0.13], [1.0f32; 3]), (Hit::Deny, "No", INK, INK)] {
                    let Some(r) = self.hits.iter().find(|x| x.0 == h).map(|x| x.1) else { continue };
                    let hot = self.hover == Some(h);
                    let al = if h == Hit::Allow { if hot { 1.0 } else { 0.94 } } else if hot { 0.17 } else { 0.09 };
                    round_rect(g, r, r.h / 2.0, bg, a * al)?;
                    let (l, w, hh) = self.layout(label, 13.6, 500, 9000.0);
                    text(g, (r.cx() - w / 2.0, r.cy() - hh / 2.0 - 0.3 * s), &l, fg, a)?;
                }
            }
            Hud::Bar => {
                let field = Rect::new(p.x + 15.0 * s, p.y, p.w - 54.0 * s, p.h);
                let cx = Self::caret(lay, self.edit.at);
                let sc = (cx - field.w + 4.0 * s).max(0.0);
                g.save()?;
                g.rectangle((field.x - 2.0 * s) as f64, field.y as f64, (field.w + 5.0 * s).max(0.0) as f64, field.h as f64);
                g.clip();
                let (sa, sb) = self.sel();
                let hgt = size * s * 1.22;
                if sa != sb {
                    let r = Rect::new(field.x + Self::caret(lay, sa) - sc, p.cy() - hgt / 2.0, Self::caret(lay, sb) - Self::caret(lay, sa), hgt);
                    round_rect(g, r, 3.0 * s, [1.0, 0.56, 0.32], 0.45 * a)?;
                }
                if txt.is_empty() {
                    let (l, _, hh) = self.layout("Ask Claude", *size, 400, 9000.0);
                    text(g, (field.x, p.cy() - hh / 2.0 - 0.3 * s), &l, INK, 0.42 * a)?;
                } else {
                    text(g, (field.x - sc, ty), lay, INK, a)?;
                }
                if self.edit.blink % 1.06 < 0.56 {
                    let r = Rect::new(field.x + cx - sc + if txt.is_empty() { -0.7 } else { 0.6 } * s, p.cy() - hgt / 2.0, 1.4 * s, hgt);
                    round_rect(g, r, 0.7 * s, [0.88, 0.36, 0.14], a)?;
                }
                g.restore()?;
                let c = (p.right() - 17.0 * s, p.cy());
                button(c, 11.4, matches!(self.hover, Some(Hit::Send | Hit::Mic)))?;
                ink(g, [1.0; 3], a);
                g.set_line_cap(cairo::LineCap::Round);
                let line = |x0: f32, y0: f32| ((c.0 + x0 * s) as f64, (c.1 + y0 * s) as f64);
                if txt.trim().is_empty() {
                    // A microphone.
                    let k = s * 0.62;
                    round_rect(g, Rect::new(c.0 - 3.0 * k, c.1 - 9.0 * k, 6.0 * k, 11.0 * k), 3.0 * k, [1.0; 3], a)?;
                    g.set_line_width((1.25 * s) as f64);
                    for i in 0..=18 {
                        let t = std::f32::consts::PI * (1.0 - i as f32 / 18.0);
                        let (x, y) = ((c.0 + 6.0 * t.cos() * k) as f64, (c.1 + (-1.0 + 6.6 * t.sin()) * k) as f64);
                        if i == 0 {
                            g.move_to(x, y);
                        } else {
                            g.line_to(x, y);
                        }
                    }
                    g.move_to(c.0 as f64, (c.1 + 5.8 * k) as f64);
                    g.line_to(c.0 as f64, (c.1 + 9.0 * k) as f64);
                } else {
                    g.set_line_width((1.55 * s) as f64);
                    for (from, to) in [((0.0, 4.4), (0.0, -4.2)), ((-3.6, -0.7), (0.0, -4.3)), ((3.6, -0.7), (0.0, -4.3))] {
                        let (a, b) = (line(from.0, from.1), line(to.0, to.1));
                        g.move_to(a.0, a.1);
                        g.line_to(b.0, b.1);
                    }
                }
                g.stroke()?;
            }
            Hud::Hidden | Hud::Spark => {}
        }
        Ok(())
    }

    fn draw_cursor(&self, c: &Cursor, tip: (f32, f32)) {
        let hex = |v: u32| [(v >> 16 & 255) as f32 / 255.0, (v >> 8 & 255) as f32 / 255.0, (v & 255) as f32 / 255.0];
        let (body, edge, width, glow) = match config::text("cursor").as_str() {
            "cocoa" => (0x3B2820, 0xFFF4EA, 1.4, 0.42),
            "rust" => (0x9A4529, 0xFFF4EA, 1.4, 0.30),
            "ivory" => (0xFFF6EC, 0xC9653F, 1.5, 0.26),
            _ => (0xD97757, 0xFFFFFF, 1.4, 0.24),
        };
        let cb = paint::CursorIn {
            s: self.s, tip, unit: 3.9 * self.s, lean: c.lean * 0.35, glow: 1.0 + 0.35 * c.press, press: c.press, ring: c.ring,
            alpha: c.alpha.x.clamp(0.0, 1.0), body: hex(body), halo: glow, edge: hex(edge), width,
        };
        if let Err(e) = c.sf.paint(|b, w, h, st| paint::cursor(b, w, h, st, &cb), |_| Ok(())) {
            log(format!("cursor: {e}"));
        }
    }

    fn draw_note(&self, n: &Note) -> Res<()> {
        let s = self.s;
        let c = n.card;
        let alpha = n.alpha.x.clamp(0.0, 1.0);
        let k = 0.965 + 0.035 * alpha;
        let card = [c.cx(), c.cy(), c.w / 2.0 * k, c.h / 2.0 * k];
        let close = (n.close.x, c.x - s, c.y - s);
        n.sf.paint(
            |b, w, h, st| paint::note(b, w, h, st, s, card, alpha, close, n.tint, 9.5 * s),
            |g| {
                let at = (c.x + 12.0 * s, c.y + 8.5 * s);
                let shown = (n.shown as u32).min(n.len) as usize;
                let words = n.layout.text();
                let cut = words.char_indices().nth(shown).map(|c| c.0).unwrap_or(words.len());
                // The unwritten part is laid out but transparent, so lines never jump while it types.
                let attrs = pango::AttrList::new();
                if cut < words.len() {
                    let mut hide = pango::AttrInt::new_foreground_alpha(1);
                    hide.set_start_index(cut as u32);
                    hide.set_end_index(words.len() as u32);
                    attrs.insert(hide);
                }
                n.layout.set_attributes(Some(&attrs));
                text(g, at, &n.layout, [0.04, 0.035, 0.03], alpha)?;
                let tail = 1.0 - ((n.shown - n.len as f32) / 18.0).clamp(0.0, 1.0);
                if tail > 0.01 {
                    let pos = n.layout.index_to_pos(cut as i32);
                    let px = |v: i32| v as f32 / pango::SCALE as f32;
                    let r = n.font * 0.36 * s * tail.sqrt();
                    disc(g, (at.0 + px(pos.x()) + n.font * 0.42 * s, at.1 + px(pos.y()) + px(pos.height()) * 0.53), r, [0.04, 0.035, 0.03], alpha)?;
                }
                Ok(())
            },
        )
    }

    fn draw_loop(&self, l: &Loop) {
        let k = 1.0 - (1.0 - l.t).powi(3);
        let e = [l.at.cx(), l.at.cy(), l.at.w / 2.0, l.at.h / 2.0];
        let (s, a, seed) = (self.s, l.alpha.x.clamp(0.0, 1.0), l.seed);
        if let Err(e) = l.sf.paint(|b, w, h, st| paint::ring(b, w, h, st, s, e, k, a, seed), |_| Ok(())) {
            log(format!("circle: {e}"));
        }
    }

    /// Composite the overlay over the desktop into a PNG. `only` uses a plain gradient instead of the desktop.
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
            self.cap.grab()?
        };
        let shown = self.loops.iter().map(|l| &l.sf).chain(self.notes.iter().map(|n| &n.sf)).chain((self.hud != Hud::Hidden).then_some(&self.hud_sf)).chain(self.cur.as_ref().map(|c| &c.sf));
        // Pictures from `grab` leave the overlay out, unless it was asked to show in them.
        for sf in shown.filter(|_| only || !self.showable) {
            let mut img = sf.img.borrow_mut();
            let stride = img.stride() as usize;
            let px = img.data()?;
            for y in 0..sf.h as i32 {
                for x in 0..sf.w as i32 {
                    let (sx, sy) = (sf.x + x, sf.y + y);
                    if sx < 0 || sy < 0 || sx >= f.w as i32 || sy >= f.h as i32 {
                        continue;
                    }
                    let i = y as usize * stride + x as usize * 4;
                    let o = ((sy as u32 * f.w + sx as u32) * 4) as usize;
                    let a = px[i + 3] as u32;
                    for c in 0..3 {
                        f.bgra[o + c] = (px[i + c] as u32 + f.bgra[o + c] as u32 * (255 - a) / 255).min(255) as u8;
                    }
                }
            }
        }
        f.png(path)?;
        Ok(())
    }
}

fn ink(g: &cairo::Context, c: [f32; 3], a: f32) {
    g.set_source_rgba(c[0] as f64, c[1] as f64, c[2] as f64, a as f64);
}

fn text(g: &cairo::Context, at: (f32, f32), l: &pango::Layout, c: [f32; 3], a: f32) -> Res<()> {
    ink(g, c, a);
    g.move_to(at.0 as f64, at.1 as f64);
    pangocairo::functions::show_layout(g, l);
    g.new_path();
    Ok(())
}

fn disc(g: &cairo::Context, at: (f32, f32), r: f32, c: [f32; 3], a: f32) -> Res<()> {
    ink(g, c, a);
    g.new_path();
    g.arc(at.0 as f64, at.1 as f64, r as f64, 0.0, std::f64::consts::TAU);
    g.fill()?;
    Ok(())
}

fn round_rect(g: &cairo::Context, r: Rect, rad: f32, c: [f32; 3], a: f32) -> Res<()> {
    use std::f64::consts::FRAC_PI_2 as Q;
    ink(g, c, a);
    let (x, y, w, h) = (r.x as f64, r.y as f64, r.w as f64, r.h as f64);
    let k = (rad as f64).min(w / 2.0).min(h / 2.0).max(0.0);
    g.new_path();
    g.arc(x + w - k, y + k, k, -Q, 0.0);
    g.arc(x + w - k, y + h - k, k, 0.0, Q);
    g.arc(x + k, y + h - k, k, Q, 2.0 * Q);
    g.arc(x + k, y + k, k, 2.0 * Q, 3.0 * Q);
    g.close_path();
    g.fill()?;
    Ok(())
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

