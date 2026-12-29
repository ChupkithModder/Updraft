//! The X11 connection everything shares, and the window facts that come with it (EWMH).
use crate::util::*;
use std::sync::{Mutex, OnceLock};
use x11rb::connection::Connection;
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW, _NET_CLIENT_LIST_STACKING, _NET_CLOSE_WINDOW, _NET_WM_NAME, _NET_WM_PID,
        _NET_WM_STATE, _NET_WM_STATE_HIDDEN, _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_WINDOW_TYPE_DOCK,
        _NET_FRAME_EXTENTS, _GTK_FRAME_EXTENTS, _NET_WORKAREA, _NET_CURRENT_DESKTOP, WM_CHANGE_STATE, UTF8_STRING,
    }
}

pub struct X {
    pub c: RustConnection,
    pub root: Window,
    pub a: Atoms,
    pub w: u16,
    pub h: u16,
}

pub fn x() -> &'static X {
    static X_: OnceLock<X> = OnceLock::new();
    X_.get_or_init(|| {
        let (c, screen) = x11rb::connect(None).expect("cannot open the X display");
        let s = &c.setup().roots[screen];
        let (root, w, h) = (s.root, s.width_in_pixels, s.height_in_pixels);
        let a = Atoms::new(&c).expect("atoms").reply().expect("atoms");
        X { c, root, a, w, h }
    })
}

/// Our own overlay windows. They are left out of pictures and let clicks through while we click.
pub static OVERLAYS: Mutex<Vec<Window>> = Mutex::new(vec![]);

/// Make the whole overlay invisible to the pointer, right now.
pub fn pass_through() {
    let x = x();
    for w in OVERLAYS.lock().unwrap().iter() {
        let _ = x.c.shape_rectangles(SO::SET, SK::INPUT, ClipOrdering::UNSORTED, *w, 0, 0, &[]);
    }
    sync();
}

pub fn sync() {
    let _ = x().c.get_input_focus().ok().and_then(|c| c.reply().ok());
}

pub fn words(w: Window, prop: Atom) -> Vec<u32> {
    let x = x();
    x.c.get_property(false, w, prop, AtomEnum::ANY, 0, 4096)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|v| v.collect()))
        .unwrap_or_default()
}

pub fn text(w: Window, prop: impl Into<Atom>) -> String {
    let x = x();
    x.c.get_property(false, w, prop.into(), AtomEnum::ANY, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| String::from_utf8_lossy(&r.value).into_owned())
        .unwrap_or_default()
}

/// Managed top-level windows, bottom to top.
pub fn clients() -> Vec<Window> {
    words(x().root, x().a._NET_CLIENT_LIST_STACKING)
}

pub fn active() -> Window {
    words(x().root, x().a._NET_ACTIVE_WINDOW).first().copied().unwrap_or(0)
}

pub fn minimised(w: Window) -> bool {
    words(w, x().a._NET_WM_STATE).contains(&x().a._NET_WM_STATE_HIDDEN)
}

pub fn viewable(w: Window) -> bool {
    x().c.get_window_attributes(w).ok().and_then(|c| c.reply().ok()).is_some_and(|a| a.map_state == MapState::VIEWABLE)
}

/// Where the window's own contents are on the screen.
pub fn inner(w: Window) -> Option<(i32, i32, i32, i32)> {
    let x = x();
    let g = x.c.get_geometry(w).ok()?.reply().ok()?;
    let p = x.c.translate_coordinates(w, x.root, 0, 0).ok()?.reply().ok()?;
    Some((p.dst_x as i32, p.dst_y as i32, g.width as i32, g.height as i32))
}

/// What can be seen of the window: with its title bar, without the invisible shadow some apps draw.
pub fn frame(w: Window) -> Rect {
    let Some((mut l, mut t, mut wd, mut ht)) = inner(w) else { return Rect::default() };
    let at = x().a;
    if let [a, b, c, d] = words(w, at._GTK_FRAME_EXTENTS)[..] {
        (l, t, wd, ht) = (l + a as i32, t + c as i32, wd - (a + b) as i32, ht - (c + d) as i32);
    } else if let [a, b, c, d] = words(w, at._NET_FRAME_EXTENTS)[..] {
        (l, t, wd, ht) = (l - a as i32, t - c as i32, wd + (a + b) as i32, ht + (c + d) as i32);
    }
    Rect::new(l as f32, t as f32, wd as f32, ht as f32)
}

/// Ask the window manager for something, the way a taskbar does.
pub fn ask_wm(w: Window, kind: Atom, data: [u32; 5]) {
    let x = x();
    let ev = ClientMessageEvent::new(32, w, kind, data);
    let _ = x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev);
    let _ = x.c.flush();
}
