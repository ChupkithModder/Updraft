//! What is in a window, read from the accessibility tree (AT-SPI over D-Bus). Apps that share nothing are read
//! from the picture, with Tesseract when it is installed.
use crate::capture::Frame;
use crate::util::*;
use crate::x::{self, x};
use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zbus::blocking::{connection, Connection};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

/// A window. 0 is none.
pub type Win = u32;

/// An accessible object: the app's bus name and the object's path.
pub type Node = (String, OwnedObjectPath);

#[derive(Clone)]
pub struct Elem {
    pub id: u32,
    pub kind: &'static str,
    pub name: String,
    pub value: String,
    pub rect: Rect,
    pub enabled: bool,
    pub focused: bool,
    pub state: &'static str,
    pub el: Option<Node>,
}

// ---------------------------------------------------------------- windows

pub fn title_of(h: Win) -> String {
    if h == 0 {
        return String::new();
    }
    let t = x::text(h, x().a._NET_WM_NAME);
    if t.is_empty() {
        x::text(h, x11rb::protocol::xproto::AtomEnum::WM_NAME)
    } else {
        t
    }
}

pub fn class_of(h: Win) -> String {
    x::text(h, x11rb::protocol::xproto::AtomEnum::WM_CLASS).split('\0').rfind(|s| !s.is_empty()).unwrap_or("").to_string()
}

pub fn pid_of(h: Win) -> u32 {
    x::words(h, x().a._NET_WM_PID).first().copied().unwrap_or(0)
}

/// Full path of the program a window belongs to.
pub fn path_of(h: Win) -> String {
    std::fs::read_link(format!("/proc/{}/exe", pid_of(h))).map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
}

/// Has it stopped answering? X11 leaves that to the window manager.
pub fn hung(_h: Win) -> bool {
    false
}

/// How much larger than normal things are drawn in this window.
pub fn dpi_of(_h: Win) -> f32 {
    1.0
}

pub fn exe_of(h: Win) -> String {
    std::fs::read_link(format!("/proc/{}/exe", pid_of(h)))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().trim_end_matches(" (deleted)").to_string()))
        .unwrap_or_else(|| class_of(h))
}

pub fn frame_of(h: Win) -> Rect {
    x::frame(h)
}

fn panel(h: Win) -> bool {
    let a = x().a;
    x::words(h, a._NET_WM_WINDOW_TYPE).iter().any(|t| *t == a._NET_WM_WINDOW_TYPE_DOCK || *t == a._NET_WM_WINDOW_TYPE_DESKTOP)
}

/// Visible top-level windows of other programs, front to back.
pub fn windows() -> Vec<Win> {
    x::clients().into_iter().rev().filter(|h| x::viewable(*h) && !x::minimised(*h) && pid_of(*h) != std::process::id()).collect()
}

/// The window the person is working in, never one of ours.
pub fn front() -> Win {
    let f = x::active();
    if f != 0 && pid_of(f) != std::process::id() && !title_of(f).is_empty() && !panel(f) {
        return f;
    }
    windows().into_iter().find(|h| !title_of(*h).is_empty() && !panel(*h) && frame_of(*h).area() > 5000.0).unwrap_or(f)
}

pub fn exists(h: Win) -> bool {
    x::clients().contains(&h)
}

pub fn owner_of(h: Win) -> Option<Win> {
    x::words(h, x11rb::protocol::xproto::AtomEnum::WM_TRANSIENT_FOR.into()).first().copied()
}

/// Another program's window lying over `f` at this spot.
pub fn covering(f: Win, x_: f32, y_: f32) -> Option<Win> {
    let top = windows().into_iter().find(|h| frame_of(*h).has(x_, y_))?;
    (top != f && pid_of(top) != pid_of(f) && !panel(top)).then_some(top)
}

/// The same program's other windows above `f` (dialogs), topmost first, then `f` itself.
fn scopes() -> Vec<Win> {
    let f = front();
    let pid = pid_of(f);
    let mut out = vec![];
    for h in windows() {
        if h == f {
            break;
        }
        if pid_of(h) == pid && !panel(h) {
            out.push(h);
        }
    }
    out.truncate(4);
    out.push(f);
    out
}

// ---------------------------------------------------------------- AT-SPI

const ACC: &str = "org.a11y.atspi.Accessible";
const REGISTRY: &str = "org.a11y.atspi.Registry";

mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const EDITABLE: u32 = 7;
    pub const FOCUSED: u32 = 12;
    pub const PRESSED: u32 = 20;
    pub const SELECTED: u32 = 23;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
}

fn kind_of(role: u32, editable: bool) -> &'static str {
    match role {
        43 | 62 => "button",
        7 | 8 => "checkbox",
        44 | 45 => "radio",
        11 => "combo",
        79 | 40 => "edit",
        61 | 60 if editable => "edit",
        95 | 82 | 94 | 60 => "doc",
        88 => "link",
        33 | 35 => "menu",
        37 => "tab",
        32 => "item",
        91 => "tree",
        56 => "row",
        51 => "slider",
        52 => "spin",
        57 => "header",
        29 | 61 | 73 | 83 | 116 => "text",
        _ => "pane",
    }
}

struct Info {
    role: u32,
    states: u64,
    name: String,
}

impl Info {
    fn has(&self, s: u32) -> bool {
        self.states & (1 << s) != 0
    }
}

fn norm(s: &str) -> String {
    let s: String = s.to_lowercase().chars().filter(|c| !matches!(c, '&' | '…' | '\u{200b}' | '\u{200e}')).collect();
    s.replace("...", "").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How well an on-screen label matches what was asked for. None means no match.
pub fn score(have: &str, want: &str) -> Option<i32> {
    let (h, w) = (norm(have), norm(want));
    if w.is_empty() || h.is_empty() {
        return None;
    }
    if h == w {
        return Some(100);
    }
    let extra = ((h.chars().count() as i32 - w.chars().count() as i32) / 6).clamp(0, 18);
    let at = h.find(&w)?;
    let edge = |c: Option<char>| c.map(|c| !c.is_alphanumeric()).unwrap_or(true);
    let whole = edge(h[..at].chars().last()) && edge(h[at + w.len()..].chars().next());
    Some(match (at, whole) {
        (0, true) => 84,
        (_, true) => 70,
        (0, false) => 58,
        _ => 44,
    } - extra)
}

fn weight(kind: &str, typing: bool) -> i32 {
    match kind {
        "edit" | "combo" | "doc" | "spin" if typing => 60,
        "text" | "header" => -14,
        "doc" => -20,
        _ => 0,
    }
}

pub struct Uia {
    bus: Option<Connection>,
    /// The last tree walked, so that a label search right after a snapshot does not walk it again.
    cache: Mutex<HashMap<Win, (Instant, Vec<Elem>)>>,
}

fn a11y_bus() -> zbus::Result<Connection> {
    let session = Connection::session()?;
    let r = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &())?;
    let address: String = r.body().deserialize()?;
    connection::Builder::address(address.as_str())?.method_timeout(Duration::from_millis(900)).build()
}

impl Uia {
    pub fn new() -> Res<Self> {
        // Without it only the picture is left, which still works.
        let bus = a11y_bus().map_err(|e| log(format!("no accessibility bus, elements cannot be read: {e}"))).ok();
        Ok(Self { bus, cache: Default::default() })
    }

    fn call<B: serde::Serialize + zbus::zvariant::DynamicType, T>(&self, n: &Node, iface: &str, method: &str, body: &B) -> Option<T>
    where
        T: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let r = self.bus.as_ref()?.call_method(Some(n.0.as_str()), n.1.as_str(), Some(iface), method, body).ok()?;
        r.body().deserialize::<T>().ok()
    }

    fn prop(&self, n: &Node, iface: &str, name: &str) -> Option<OwnedValue> {
        self.call(n, "org.freedesktop.DBus.Properties", "Get", &(iface, name))
    }

    fn string(&self, n: &Node, name: &str) -> String {
        self.prop(n, ACC, name).and_then(|v| String::try_from(v).ok()).unwrap_or_default()
    }

    fn children(&self, n: &Node) -> Vec<Node> {
        self.call(n, ACC, "GetChildren", &()).unwrap_or_default()
    }

    fn info(&self, n: &Node) -> Option<Info> {
        let role: u32 = self.call(n, ACC, "GetRole", &())?;
        let s: Vec<u32> = self.call(n, ACC, "GetState", &())?;
        let states = s.first().copied().unwrap_or(0) as u64 | (s.get(1).copied().unwrap_or(0) as u64) << 32;
        Some(Info { role, states, name: self.string(n, "Name") })
    }

    fn extents(&self, n: &Node) -> Option<Rect> {
        let (x, y, w, h): (i32, i32, i32, i32) = self.call(n, "org.a11y.atspi.Component", "GetExtents", &0u32)?;
        Some(Rect::new(x as f32, y as f32, w as f32, h as f32))
    }

    fn pid(&self, bus_name: &str) -> u32 {
        let Some(bus) = &self.bus else { return 0 };
        bus.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetConnectionUnixProcessID", &bus_name)
            .ok()
            .and_then(|r| r.body().deserialize::<u32>().ok())
            .unwrap_or(0)
    }

    /// The accessible object that stands for this X window.
    fn root_of(&self, h: Win) -> Option<Node> {
        let desktop: Node = (REGISTRY.into(), OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root").ok()?);
        let pid = pid_of(h);
        let (title, at) = (title_of(h), frame_of(h));
        let mut best: Option<(i32, Node)> = None;
        for app in self.children(&desktop) {
            if self.pid(&app.0) != pid {
                continue;
            }
            for w in self.children(&app) {
                let Some(i) = self.info(&w) else { continue };
                if !i.has(state::SHOWING) {
                    continue;
                }
                let near = self.extents(&w).is_some_and(|r| (r.cx() - at.cx()).abs() < 40.0 && (r.cy() - at.cy()).abs() < 60.0);
                let s = if i.name == title { 4 } else { 0 } + if near { 2 } else { 0 } + i.has(state::ACTIVE) as i32;
                if best.as_ref().is_none_or(|b| s > b.0) {
                    best = Some((s, w));
                }
            }
        }
        best.map(|b| b.1)
    }

    fn value_of(&self, n: &Node, kind: &str) -> String {
        match kind {
            "edit" | "doc" | "combo" => self.text_of(n, 200).unwrap_or_default(),
            "slider" | "spin" => self.prop(n, "org.a11y.atspi.Value", "CurrentValue").and_then(|v| f64::try_from(v).ok()).map(|v| v.to_string()).unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn element(&self, n: &Node, i: &Info, rect: Rect) -> Elem {
        let kind = kind_of(i.role, i.has(state::EDITABLE));
        let mut name = i.name.clone();
        if name.trim().is_empty() {
            name = self.string(n, "Description");
        }
        // Labels often carry their words as text rather than as a name.
        if name.trim().is_empty() && kind == "text" {
            name = self.text_of(n, 200).unwrap_or_default();
        }
        let flag = match kind {
            "checkbox" if i.has(state::CHECKED) => "on",
            "checkbox" => "off",
            "button" if i.has(state::PRESSED) || i.has(state::CHECKED) => "on",
            "tab" | "item" | "radio" | "tree" | "row" if i.has(state::SELECTED) || (kind == "radio" && i.has(state::CHECKED)) => "selected",
            _ => "",
        };
        Elem {
            id: 0, kind, value: self.value_of(n, kind), name, rect, state: flag,
            enabled: i.has(state::SENSITIVE), focused: i.has(state::FOCUSED), el: Some(n.clone()),
        }
    }

    /// Everything showing in a window, in reading order.
    fn walk(&self, h: Win) -> Vec<Elem> {
        let Some(root) = self.root_of(h) else { return vec![] };
        let mut out = vec![];
        let mut todo = vec![root];
        let (mut seen, t) = (0, Instant::now());
        while let Some(n) = todo.pop() {
            seen += 1;
            if seen > 2500 || out.len() >= 700 || t.elapsed().as_millis() > 1500 {
                break;
            }
            let Some(i) = self.info(&n) else { continue };
            // Browsers leave "showing" off containers whose contents are on screen, so only closed menus are
            // passed over whole. Anything else is listed by its own state.
            let showing = i.has(state::SHOWING);
            if i.role == 33 && !showing {
                continue;
            }
            if showing && kind_of(i.role, i.has(state::EDITABLE)) != "pane" {
                if let Some(r) = self.extents(&n).filter(|r| r.w >= 3.0 && r.h >= 3.0) {
                    out.push(self.element(&n, &i, r));
                }
            }
            todo.extend(self.children(&n).into_iter().take(400).rev());
        }
        self.cache.lock().unwrap().insert(h, (Instant::now(), out.clone()));
        out
    }

    fn all(&self, h: Win) -> Vec<Elem> {
        if let Some((t, v)) = self.cache.lock().unwrap().get(&h) {
            if t.elapsed().as_millis() < 80 {
                return v.clone();
            }
        }
        self.walk(h)
    }

    /// Everything worth acting on in the front window and its open menus.
    pub fn snapshot(&self, max: usize) -> Vec<Elem> {
        let mut out: Vec<Elem> = vec![];
        for h in scopes() {
            let fr = frame_of(h);
            for e in self.walk(h) {
                if !fr.has(e.rect.cx(), e.rect.cy()) {
                    continue;
                }
                let empty = e.name.trim().is_empty() && e.value.trim().is_empty();
                if empty && !matches!(e.kind, "edit" | "combo" | "doc" | "slider" | "checkbox") {
                    continue;
                }
                // Labels inside a button or link repeat it.
                if e.kind == "text" && out.iter().rev().take(6).any(|o| o.kind != "doc" && o.rect.has(e.rect.cx(), e.rect.cy()) && norm(&o.name).contains(&norm(&e.name))) {
                    continue;
                }
                out.push(e);
            }
        }
        if out.len() > max {
            // Keep controls first, then the most prominent text.
            let mut texts: Vec<usize> = (0..out.len()).filter(|i| out[*i].kind == "text").collect();
            texts.sort_by(|a, b| out[*b].rect.h.total_cmp(&out[*a].rect.h));
            let room = max.saturating_sub(out.len() - texts.len()).max(max / 5);
            let drop: std::collections::HashSet<usize> = texts.into_iter().skip(room).collect();
            let mut i = 0;
            out.retain(|_| {
                i += 1;
                !drop.contains(&(i - 1))
            });
            out.truncate(max);
        }
        for (i, e) in out.iter_mut().enumerate() {
            e.id = i as u32 + 1;
        }
        out
    }

    /// The same, from a browser that may have to be woken first: they only start sharing what is on a page once somebody
    /// asks, so the first answer can come back without it.
    pub fn snapshot_awake(&self, max: usize) -> Vec<Elem> {
        let t = Instant::now();
        let mut v = self.snapshot(max);
        while t.elapsed().as_millis() < 500 && !v.iter().any(|e| e.kind == "doc") && crate::apps::is_browser(front()) {
            std::thread::sleep(Duration::from_millis(30));
            v = self.snapshot(max);
        }
        v
    }

    /// Best match for a label, looking in dialogs first. `nth` picks among equal matches.
    pub fn find(&self, want: &str, typing: bool, nth: usize) -> Option<Elem> {
        self.find_all(want, typing, nth).into_iter().next()
    }

    /// The same, followed by whatever else fits the label just as well.
    pub fn find_all(&self, want: &str, typing: bool, nth: usize) -> Vec<Elem> {
        let stem = want.trim().trim_end_matches(['…', '.', ':']).trim().to_string();
        if stem.is_empty() {
            return vec![];
        }
        for h in scopes() {
            let fr = frame_of(h);
            let mut v: Vec<(i32, Elem)> = self
                .all(h)
                .into_iter()
                .filter(|e| fr.has(e.rect.cx(), e.rect.cy()))
                .filter_map(|e| score(&e.name, &stem).map(|s| (s + weight(e.kind, typing) - if e.enabled { 0 } else { 30 }, e)))
                .collect();
            if v.is_empty() {
                continue;
            }
            v.sort_by(|a, b| b.0.cmp(&a.0));
            let top = v[0].0;
            let mut same: Vec<Elem> = v.into_iter().filter(|x| x.0 >= top - if nth > 1 { 25 } else { 0 }).map(|x| x.1).collect();
            if nth > 1 {
                same.sort_by(|a, b| a.rect.y.total_cmp(&b.rect.y).then(a.rect.x.total_cmp(&b.rect.x)));
                if same.len() >= nth {
                    return vec![same.swap_remove(nth - 1)];
                }
                continue;
            }
            return same;
        }
        vec![]
    }

    /// Scroll something into view that exists but is out of sight, such as a row far down a list.
    pub fn reveal(&self, want: &str, typing: bool) -> bool {
        let stem = want.trim().trim_end_matches(['…', '.', ':']).trim();
        if stem.chars().count() < 2 {
            return false;
        }
        // Out of sight means not showing, so this walk looks everywhere.
        for h in scopes() {
            let Some(root) = self.root_of(h) else { continue };
            let mut todo = vec![root];
            let mut best: Option<(i32, Node)> = None;
            let (mut seen, t) = (0, Instant::now());
            while let Some(n) = todo.pop() {
                seen += 1;
                if seen > 2500 || t.elapsed().as_millis() > 700 {
                    break;
                }
                let name = self.string(&n, "Name");
                if let Some(s) = score(&name, stem).filter(|s| *s >= 60) {
                    let Some(i) = self.info(&n) else { continue };
                    let kind = kind_of(i.role, i.has(state::EDITABLE));
                    let s = s + weight(kind, typing);
                    if kind != "pane" && kind != "doc" && best.as_ref().is_none_or(|b| s > b.0) {
                        best = Some((s, n.clone()));
                    }
                }
                todo.extend(self.children(&n).into_iter().take(400).rev());
            }
            if let Some((_, n)) = best {
                // 6: anywhere it can be seen.
                return self.call::<_, bool>(&n, "org.a11y.atspi.Component", "ScrollTo", &6u32).unwrap_or(false);
            }
        }
        false
    }

    /// Where an element is right now. None once it is gone or scrolled away.
    pub fn locate(&self, e: &Elem) -> Option<Rect> {
        let Some(n) = &e.el else { return Some(e.rect) };
        let i = self.info(n)?;
        let r = self.extents(n)?;
        (r.w >= 2.0 && r.h >= 2.0 && i.has(state::SHOWING)).then_some(r)
    }

    fn text_range(&self, n: &Node, from: i32, to: i32) -> Option<String> {
        self.call(n, "org.a11y.atspi.Text", "GetText", &(from, to))
    }

    fn number(&self, n: &Node, name: &str) -> Option<i32> {
        self.prop(n, "org.a11y.atspi.Text", name).and_then(|v| i32::try_from(v).ok())
    }

    pub fn text_of(&self, n: &Node, max: i32) -> Option<String> {
        let len = self.number(n, "CharacterCount")?;
        let t = self.text_range(n, 0, len.min(max))?;
        // Embedded objects are marked with this character; on its own it says nothing.
        let t = t.replace('\u{fffc}', "");
        (!t.trim().is_empty()).then_some(t)
    }

    /// Text of the page or document in front, without scrolling.
    pub fn read_text(&self, max: i32) -> String {
        let v = self.walk(front());
        let best = v
            .iter()
            .filter(|e| matches!(e.kind, "doc" | "edit"))
            .take(8)
            .filter_map(|e| self.text_of(e.el.as_ref()?, max))
            .max_by_key(|t| t.len());
        if let Some(t) = best {
            return t;
        }
        v.into_iter().filter(|e| !e.name.trim().is_empty()).map(|e| e.name).collect::<Vec<_>>().join("\n").chars().take(max as usize).collect()
    }

    fn focused_node(&self) -> Option<(Node, Info)> {
        let v = self.all(front());
        let e = v.iter().rev().find(|e| e.focused)?;
        let n = e.el.clone()?;
        let i = self.info(&n)?;
        Some((n, i))
    }

    /// The `n` characters before the caret in the focused field. None when it cannot be told.
    pub fn before_caret(&self, n: i32) -> Option<String> {
        let (node, i) = self.focused_node()?;
        if i.role == 40 {
            return None;
        }
        let at = self.number(&node, "CaretOffset")?;
        self.text_range(&node, (at - n).max(0), at)
    }

    pub fn focus_pid(&self) -> Option<(u32, String)> {
        let (n, i) = self.focused_node()?;
        Some((self.pid(&n.0), format!("{}{}", i.role, i.name)))
    }

    pub fn focused(&self) -> Option<Elem> {
        let (n, i) = self.focused_node()?;
        let r = self.extents(&n)?;
        Some(self.element(&n, &i, r))
    }
}

// ---------------------------------------------------------------- reading the picture

/// Text recognition for apps that expose nothing, such as games and canvases. Needs `tesseract`.
pub fn ocr(f: &Frame) -> Vec<(String, Rect)> {
    let child = Command::new("tesseract").args(["stdin", "stdout", "--psm", "11", "tsv"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return vec![] };
    let mut img = format!("P6\n{} {}\n255\n", f.w, f.h).into_bytes();
    img.extend(f.bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]));
    if child.stdin.take().is_none_or(|mut i| i.write_all(&img).is_err()) {
        let _ = child.wait();
        return vec![];
    }
    let Ok(o) = child.wait_with_output() else { return vec![] };
    lines(&String::from_utf8_lossy(&o.stdout))
}

/// Tesseract's word table, joined into labels.
fn lines(tsv: &str) -> Vec<(String, Rect)> {
    let mut out = vec![];
    let mut cur: Option<([&str; 4], String, Rect)> = None;
    for row in tsv.lines().skip(1) {
        let c: Vec<&str> = row.split('\t').collect();
        if c.len() < 12 || c[0] != "5" || c[11].trim().is_empty() {
            continue;
        }
        let n = |i: usize| c[i].parse::<f32>().unwrap_or(0.0);
        let (key, t, r) = ([c[1], c[2], c[3], c[4]], c[11].to_string(), Rect::new(n(6), n(7), n(8), n(9)));
        cur = Some(match cur {
            // A wide gap means two separate labels that happen to share a line.
            Some((k, a, b)) if k == key && r.x - b.right() < b.h.max(r.h) * 1.1 => {
                let y = b.y.min(r.y);
                (k, format!("{a} {t}"), Rect::new(b.x, y, r.right() - b.x, b.bottom().max(r.bottom()) - y))
            }
            Some((_, a, b)) => {
                out.push((a, b));
                (key, t, r)
            }
            None => (key, t, r),
        });
    }
    out.extend(cur.map(|(_, a, b)| (a, b)));
    out
}

pub fn ocr_find(f: &Frame, want: &str, nth: usize) -> Option<Rect> {
    let lines = ocr(f);
    let mut v: Vec<(i32, Rect)> = lines
        .iter()
        .filter_map(|(t, r)| {
            let s = score(t, want)?;
            // Narrow a long line down to the part that matched.
            let (h, w) = (t.to_lowercase(), want.to_lowercase());
            let (n, at) = (h.chars().count().max(1) as f32, h.find(&w).map(|b| h[..b].chars().count()).unwrap_or(0) as f32);
            let k = w.chars().count() as f32;
            Some((s, Rect::new(r.x + r.w * at / n, r.y, r.w * (k / n).min(1.0), r.h)))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.y.total_cmp(&b.1.y)));
    (v.len() >= nth).then(|| v[nth - 1].1)
}
