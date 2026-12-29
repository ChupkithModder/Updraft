//! Keyboard and mouse through XTEST, and telling the person's own input apart from ours through XInput.
use crate::play::Feel;
use crate::util::*;
use crate::x::{self, x};
use std::collections::HashMap;
use std::sync::atomic::*;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn {
    Left,
    Right,
    Middle,
}

/// An X keysym.
pub type Key = u32;

const ESCAPE: Key = 0xff1b;
const TAB: Key = 0xff09;
const RETURN: Key = 0xff0d;
const CONTROL: Key = 0xffe3;
const SHIFT: Key = 0xffe1;

/// Set while we hold the real pointer, so the overlay lets clicks fall through.
pub static BUSY: AtomicBool = AtomicBool::new(false);
/// Escape pressed twice within a second by the person.
pub static PANIC: AtomicBool = AtomicBool::new(false);
/// The prompt hotkey was pressed.
pub static HOTKEY: AtomicBool = AtomicBool::new(false);

fn busy() {
    BUSY.store(true, Ordering::SeqCst);
    x::pass_through();
}

// ---------------------------------------------------------------- the keymap

struct Map {
    min: u8,
    per: usize,
    syms: Vec<u32>,
    /// Keycodes with nothing on them, borrowed to type characters the layout does not have.
    spare: Vec<u8>,
    lent: HashMap<Key, u8>,
    next: usize,
}

static MAP: Mutex<Option<Map>> = Mutex::new(None);

fn load_map() -> Option<Map> {
    let x = x();
    let (min, max) = (x.c.setup().min_keycode, x.c.setup().max_keycode);
    let r = x.c.get_keyboard_mapping(min, max - min + 1).ok()?.reply().ok()?;
    let per = r.keysyms_per_keycode as usize;
    let spare = r.keysyms.chunks(per).enumerate().filter(|(_, s)| s.iter().all(|k| *k == 0)).map(|(i, _)| min + i as u8).rev().take(8).collect();
    Some(Map { min, per, syms: r.keysyms, spare, lent: HashMap::new(), next: 0 })
}

/// The key that produces this symbol, and whether it needs Shift.
fn code_of(k: Key) -> Option<(u8, bool)> {
    let mut g = MAP.lock().unwrap();
    if g.is_none() {
        *g = load_map();
    }
    let m = g.as_mut()?;
    for level in 0..2 {
        if let Some(i) = m.syms.chunks(m.per).position(|s| s.get(level) == Some(&k)) {
            return Some((m.min + i as u8, level == 1));
        }
    }
    if let Some(c) = m.lent.get(&k) {
        return Some((*c, false));
    }
    if m.spare.is_empty() {
        return None;
    }
    let c = m.spare[m.next % m.spare.len()];
    m.next += 1;
    m.lent.retain(|_, v| *v != c);
    let x = x();
    x.c.change_keyboard_mapping(1, c, 2, &[k, k]).ok()?;
    x::sync();
    // Apps need a moment to read the new keymap before the key arrives.
    std::thread::sleep(Duration::from_millis(14));
    m.lent.insert(k, c);
    Some((c, false))
}

/// Give borrowed keys back.
fn restore_map() {
    if let Some(m) = MAP.lock().unwrap().as_mut() {
        if m.lent.is_empty() {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
        for (_, c) in m.lent.drain() {
            let _ = x().c.change_keyboard_mapping(1, c, 2, &[0, 0]);
        }
        x::sync();
    }
}

fn fake(kind: u8, detail: u8, x_: i16, y_: i16) -> bool {
    let x = x();
    x.c.xtest_fake_input(kind, detail, 0, x.root, x_, y_, 0).is_ok() && x.c.flush().is_ok()
}

fn raw_key(code: u8, down: bool) -> bool {
    fake(if down { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT }, code, 0, 0)
}

fn key_event(k: Key, down: bool) -> bool {
    code_of(k).is_some_and(|(c, _)| raw_key(c, down))
}

fn button_event(b: u8, down: bool) -> bool {
    fake(if down { xproto::BUTTON_PRESS_EVENT } else { xproto::BUTTON_RELEASE_EVENT }, b, 0, 0)
}

/// The button to press, also when the person has the two swapped.
fn button(b: Btn) -> u8 {
    let swap = x().c.get_pointer_mapping().ok().and_then(|c| c.reply().ok()).is_some_and(|r| r.map.first() == Some(&3));
    match b {
        Btn::Middle => 2,
        _ if (b == Btn::Left) != swap => 1,
        _ => 3,
    }
}

pub fn pointer() -> (f32, f32) {
    let x = x();
    x.c.query_pointer(x.root).ok().and_then(|c| c.reply().ok()).map(|p| (p.root_x as f32, p.root_y as f32)).unwrap_or_default()
}

fn warp_ok(px: f32, py: f32) -> bool {
    let ok = fake(xproto::MOTION_NOTIFY_EVENT, 0, px.round() as i16, py.round() as i16);
    x::sync();
    ok
}

pub fn warp(px: f32, py: f32) {
    warp_ok(px, py);
}

// ---------------------------------------------------------------- the person

/// Time of the person's latest input of any kind.
static LAST_INPUT: AtomicU32 = AtomicU32::new(0);
/// Tick of their latest click, Tab or Super key: the ways to change window.
static PERSON_AT: AtomicU32 = AtomicU32::new(0);

pub fn tick() -> u32 {
    started().elapsed().as_millis() as u32 + 1
}

pub fn alert() {
    watch_person();
}

/// Did the person click or switch windows after this tick?
pub fn person_since(t: u32) -> bool {
    let p = PERSON_AT.load(Ordering::SeqCst);
    p != 0 && p.wrapping_sub(t) as i32 > 0
}

/// Milliseconds since the person last touched mouse or keyboard.
pub fn untouched_for() -> u32 {
    let t = LAST_INPUT.load(Ordering::SeqCst);
    if t == 0 {
        u32::MAX
    } else {
        tick().wrapping_sub(t)
    }
}

static HOTKEY_SPEC: Mutex<String> = Mutex::new(String::new());

/// Listen for the person's input, and for the hotkey that opens the prompt bar.
pub fn register_hotkey(spec: &str) {
    *HOTKEY_SPEC.lock().unwrap() = spec.to_string();
    watch_person();
}

fn watch_person() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::thread::Builder::new()
            .name("person".into())
            .spawn(|| {
                if let Err(e) = listen() {
                    log(format!("cannot watch input, so Esc Esc and the hotkey do not work: {e}"));
                }
            })
            .unwrap();
    });
}

fn listen() -> Res<()> {
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    c.xinput_xi_query_version(2, 1)?.reply()?;
    // XTEST devices are how our own input (and other automation) arrives.
    let devices = c.xinput_xi_query_device(0u16)?.reply()?;
    let ours: Vec<u16> = devices.infos.iter().filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST")).map(|d| d.deviceid).collect();
    let mask = xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_BUTTON_PRESS | xinput::XIEventMask::RAW_MOTION;
    c.xinput_xi_select_events(root, &[xinput::EventMask { deviceid: 1, mask: vec![mask] }])?.check()?;

    let spec = HOTKEY_SPEC.lock().unwrap().clone();
    let spec = if spec.is_empty() { "ctrl+space".into() } else { spec };
    let mut mods = xproto::ModMask::from(0u16);
    let mut key: Key = 0x20;
    for p in spec.split('+') {
        match p.trim().to_lowercase().as_str() {
            "ctrl" | "control" => mods |= xproto::ModMask::CONTROL,
            "alt" => mods |= xproto::ModMask::M1,
            "shift" => mods |= xproto::ModMask::SHIFT,
            "win" | "super" => mods |= xproto::ModMask::M4,
            k => key = key_code(k).unwrap_or(0x20),
        }
    }
    if let Some((code, _)) = code_of(key) {
        // Caps Lock and Num Lock count as modifiers to X; the hotkey should work with them on.
        for lock in [0u16, 2, 16, 18] {
            let m = xproto::ModMask::from(u16::from(mods) | lock);
            if c.grab_key(false, root, m, code, xproto::GrabMode::ASYNC, xproto::GrabMode::ASYNC)?.check().is_err() {
                log(format!("hotkey {spec} is taken by another program; `dive toggle` still opens the bar"));
                break;
            }
        }
    }
    let code = |k: Key| code_of(k).map(|c| c.0 as u32).unwrap_or(0);
    let (esc, tab, sup_l, sup_r) = (code(ESCAPE), code(TAB), code(0xffeb), code(0xffec));
    let mut last_esc: Option<Instant> = None;
    loop {
        let ev = c.wait_for_event()?;
        let person = |source: u16| !ours.contains(&source);
        let now = |switches: bool| {
            LAST_INPUT.store(tick(), Ordering::SeqCst);
            if switches {
                PERSON_AT.store(tick(), Ordering::SeqCst);
            }
        };
        match ev {
            Event::XinputRawMotion(e) if person(e.sourceid) => now(false),
            Event::XinputRawButtonPress(e) if person(e.sourceid) => now(e.detail <= 3),
            Event::XinputRawKeyPress(e) if person(e.sourceid) => {
                now([tab, sup_l, sup_r].contains(&e.detail));
                if e.detail == esc {
                    if last_esc.is_some_and(|t| t.elapsed().as_millis() < 1000) {
                        PANIC.store(true, Ordering::SeqCst);
                        last_esc = None;
                    } else {
                        last_esc = Some(Instant::now());
                    }
                }
            }
            Event::KeyPress(_) => HOTKEY.store(true, Ordering::SeqCst),
            _ => {}
        }
    }
}

pub fn yield_to_user(stop: &AtomicBool) {
    let t = Instant::now();
    let mut last = pointer();
    let mut quiet = Instant::now();
    // Two samples 12 ms apart are enough to see a hand that is moving right now.
    let mut need = 12;
    while t.elapsed() < Duration::from_secs(6) && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(4));
        let p = pointer();
        if (p.0 - last.0).abs() + (p.1 - last.1).abs() > 2.0 {
            quiet = Instant::now();
            need = 260;
            last = p;
        }
        if quiet.elapsed().as_millis() >= need {
            return;
        }
    }
}

/// Click at once and leave the pointer there; for reflexes, where travelling back would cost the next hit.
pub fn tap(px: f32, py: f32) {
    let b = button(Btn::Left);
    // Our own cursor follows the target and must not take the click.
    x::pass_through();
    warp(px, py);
    button_event(b, true);
    std::thread::sleep(Duration::from_millis(16));
    button_event(b, false);
}

fn combo(spec: &str) -> Result<Vec<Key>, String> {
    let v: Vec<Key> = spec.split('+').filter(|p| !p.is_empty()).map(|p| key_code(p).ok_or_else(|| format!("unknown key \"{p}\""))).collect::<Result<_, _>>()?;
    if v.is_empty() { Err("which key?".into()) } else { Ok(v) }
}

/// Is this a key, or keys joined with +, rather than something to click on?
pub fn is_key(spec: &str) -> bool {
    combo(spec).is_ok()
}

/// Press keys down, or let them go again.
pub fn set_key(spec: &str, down: bool) -> Result<(), String> {
    let ks = combo(spec)?;
    let ok = if down { ks.iter().all(|k| key_event(*k, true)) } else { ks.iter().rev().fold(true, |ok, k| key_event(*k, false) && ok) };
    if ok { Ok(()) } else { Err("the keystroke was refused".into()) }
}

/// One press, long enough for a game that only looks at the keyboard once per picture.
pub fn tap_key(spec: &str) -> Result<(), String> {
    set_key(spec, true)?;
    std::thread::sleep(Duration::from_millis(34));
    set_key(spec, false)
}

fn nap(ms: u64, stop: &AtomicBool) {
    let t = Instant::now();
    while (t.elapsed().as_millis() as u64) < ms && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(4));
    }
}

pub fn hold_key(spec: &str, ms: u64, stop: &AtomicBool) -> Result<(), String> {
    set_key(spec, true)?;
    nap(ms, stop);
    set_key(spec, false)
}

pub fn hold_button(x: f32, y: f32, ms: u64, stop: &AtomicBool) {
    let home = pointer();
    let (dn, up) = (button(Btn::Left), button(Btn::Left));
    busy();
    warp(x, y);
    std::thread::sleep(Duration::from_millis(8));
    button_event(dn, true);
    nap(ms, stop);
    button_event(up, false);
    std::thread::sleep(Duration::from_millis(18));
    warp(home.0, home.1);
    BUSY.store(false, Ordering::SeqCst);
}

/// Click with the real pointer, then hand it straight back to where the person left it.
pub fn click(x: f32, y: f32, b: Btn, times: u32, mods: &[Key], feel: Feel) -> bool {
    let (aim, press) = if feel == Feel::Game { (48, 64) } else { (10, 26) };
    let home = pointer();
    busy();
    let b = button(b);
    for m in mods {
        key_event(*m, true);
    }
    let mut ok = warp_ok(x, y);
    std::thread::sleep(Duration::from_millis(aim));
    for i in 0..times {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(30));
        }
        ok &= button_event(b, true);
        std::thread::sleep(Duration::from_millis(press));
        ok &= button_event(b, false);
    }
    for m in mods.iter().rev() {
        key_event(*m, false);
    }
    std::thread::sleep(Duration::from_millis(18));
    // A game takes its own pointer from this one; pulling it away would undo a hover.
    if feel == Feel::Desk {
        warp(home.0, home.1);
    }
    BUSY.store(false, Ordering::SeqCst);
    ok
}

/// Press a button where the pointer is, or let it go again.
pub fn set_button(b: Btn, down: bool) -> Result<(), String> {
    if button_event(button(b), down) { Ok(()) } else { Err("the click was refused".into()) }
}

/// Take hold of the real pointer, or let it go: meanwhile the overlay lets clicks fall through.
pub fn hold_hands(on: bool) {
    if on {
        busy();
    } else {
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// Push the mouse without saying where to, for games that catch it. Detail 1 makes a movement relative.
pub fn nudge(dx: i32, dy: i32) {
    fake(xproto::MOTION_NOTIFY_EVENT, 1, dx as i16, dy as i16);
}

pub fn scroll(px: f32, py: f32, dx: i32, dy: i32) {
    let home = pointer();
    busy();
    warp(px, py);
    std::thread::sleep(Duration::from_millis(8));
    // Wheels are buttons to X: up, down, left, right.
    for (n, b) in [(dy, if dy > 0 { 4 } else { 5 }), (dx, if dx > 0 { 7 } else { 6 })] {
        for _ in 0..n.unsigned_abs() {
            button_event(b, true);
            button_event(b, false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    std::thread::sleep(Duration::from_millis(25));
    warp(home.0, home.1);
    BUSY.store(false, Ordering::SeqCst);
}

pub fn drag(a: (f32, f32), b: (f32, f32), btn: Btn, ms: u64, stop: &AtomicBool) {
    let home = pointer();
    busy();
    warp(a.0, a.1);
    std::thread::sleep(Duration::from_millis(20));
    let b_ = button(btn);
    button_event(b_, true);
    std::thread::sleep(Duration::from_millis(40));
    let t = Instant::now();
    loop {
        let k = (t.elapsed().as_millis() as f32 / ms.max(1) as f32).min(1.0);
        let e = k * k * (3.0 - 2.0 * k);
        warp(a.0 + (b.0 - a.0) * e, a.1 + (b.1 - a.1) * e);
        if k >= 1.0 || stop.load(Ordering::Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_millis(7));
    }
    std::thread::sleep(Duration::from_millis(50));
    button_event(b_, false);
    std::thread::sleep(Duration::from_millis(25));
    warp(home.0, home.1);
    BUSY.store(false, Ordering::SeqCst);
}

pub fn key_code(name: &str) -> Option<Key> {
    let n = name.trim().to_lowercase();
    Some(match n.as_str() {
        "ctrl" | "control" => CONTROL,
        "shift" => SHIFT,
        "alt" | "option" => 0xffe9,
        "win" | "super" | "meta" | "cmd" | "windows" => 0xffeb,
        "enter" | "return" => RETURN,
        "tab" => TAB,
        "esc" | "escape" => ESCAPE,
        "space" => 0x20,
        "backspace" | "back" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" | "ins" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "pgup" => 0xff55,
        "pagedown" | "pgdn" | "pgdown" => 0xff56,
        "up" => 0xff52,
        "down" => 0xff54,
        "left" => 0xff51,
        "right" => 0xff53,
        "menu" | "apps" => 0xff67,
        "capslock" => 0xffe5,
        "printscreen" | "prtsc" => 0xff61,
        "plus" => '+' as u32,
        "minus" => '-' as u32,
        "playpause" | "play" => 0x1008ff14,
        "nexttrack" => 0x1008ff17,
        "prevtrack" => 0x1008ff16,
        "volumeup" => 0x1008ff13,
        "volumedown" => 0x1008ff11,
        "mute" => 0x1008ff12,
        _ => {
            if let Some(num) = n.strip_prefix('f').and_then(|x| x.parse::<u32>().ok()) {
                if (1..=24).contains(&num) {
                    return Some(0xffbe + num - 1);
                }
            }
            let mut c = n.chars();
            let (Some(ch), None) = (c.next(), c.next()) else { return None };
            keysym(ch)
        }
    })
}

fn keysym(c: char) -> Key {
    let u = c as u32;
    if (0x20..0x7f).contains(&u) || (0xa0..0x100).contains(&u) {
        u
    } else {
        0x0100_0000 + u
    }
}

/// "ctrl+shift+t", "tab tab enter", "down*5"
pub fn keys(spec: &str, stop: &AtomicBool) -> Result<(), String> {
    keys_as(spec, Feel::Desk, stop)
}

pub fn keys_as(spec: &str, feel: Feel, stop: &AtomicBool) -> Result<(), String> {
    for tok in spec.split_whitespace() {
        let (combo, n) = match tok.rsplit_once('*') {
            Some((c, n)) if !c.is_empty() && n.parse::<u32>().is_ok() => (c, n.parse::<u32>().unwrap().min(200)),
            _ => (tok, 1),
        };
        let parts: Vec<&str> = if combo == "+" { vec!["+"] } else { combo.split('+').filter(|p| !p.is_empty()).collect() };
        let mut ks = vec![];
        for p in &parts {
            ks.push(key_code(p).ok_or_else(|| format!("unknown key \"{p}\""))?);
        }
        for _ in 0..n {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let down = ks.iter().all(|k| key_event(*k, true));
            if feel == Feel::Game {
                std::thread::sleep(Duration::from_millis(50));
            }
            let up = ks.iter().rev().fold(true, |ok, k| key_event(*k, false) && ok);
            if !down || !up {
                return Err("the keystroke was refused".into());
            }
            std::thread::sleep(Duration::from_millis(if feel == Feel::Game { 34 } else { 6 }));
        }
    }
    Ok(())
}

fn type_char(c: char) -> bool {
    let k = match c {
        '\n' => RETURN,
        '\t' => TAB,
        c => keysym(c),
    };
    let Some((code, shift)) = code_of(k) else { return false };
    let held = shift.then(|| code_of(SHIFT)).flatten();
    if let Some((s, _)) = held {
        raw_key(s, true);
    }
    let ok = raw_key(code, true) && raw_key(code, false);
    if let Some((s, _)) = held {
        raw_key(s, false);
    }
    ok
}

pub fn type_text(t: &str, stop: &AtomicBool) -> Result<(), String> {
    // Multi-line or long text goes through the clipboard: editors re-indent typed newlines.
    if (t.contains('\n') || t.chars().count() > 260) && paste(t) {
        return Ok(());
    }
    let mut r = Ok(());
    for (n, ch) in t.chars().filter(|c| *c != '\r').enumerate() {
        if n % 12 == 11 {
            x::sync();
            std::thread::sleep(Duration::from_millis(5));
            if stop.load(Ordering::Relaxed) {
                r = Err("stopped".into());
                break;
            }
        }
        if !type_char(ch) {
            r = Err(format!("could not type \"{ch}\""));
            break;
        }
    }
    x::sync();
    restore_map();
    r
}

/// The clipboard belongs to whoever set it for as long as they live, so one handle is kept.
static CLIP: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

fn with_clip<T>(f: impl FnOnce(&mut arboard::Clipboard) -> Option<T>) -> Option<T> {
    let mut g = CLIP.lock().unwrap();
    if g.is_none() {
        *g = arboard::Clipboard::new().ok();
    }
    f(g.as_mut()?)
}

pub fn clip_get() -> Option<String> {
    with_clip(|c| c.get_text().ok())
}

pub fn clip_set(t: &str) -> bool {
    with_clip(|c| c.set_text(t).ok()).is_some()
}

/// Paste through the clipboard and put the person's text back.
fn paste(t: &str) -> bool {
    let old = clip_get();
    // Something that is not text could not be put back.
    let owned = || x().c.intern_atom(false, b"CLIPBOARD").ok().and_then(|c| c.reply().ok()).and_then(|a| x().c.get_selection_owner(a.atom).ok()?.reply().ok()).is_some_and(|o| o.owner != 0);
    if old.is_none() && owned() {
        return false;
    }
    // Terminals keep Ctrl+V for themselves.
    let class = x::text(x::active(), xproto::AtomEnum::WM_CLASS).to_lowercase();
    let terminal = ["term", "konsole", "kitty", "alacritty", "ghostty", "tilix"].iter().any(|k| class.contains(k));
    if !clip_set(t) {
        return false;
    }
    let ok = keys(if terminal { "ctrl+shift+v" } else { "ctrl+v" }, &AtomicBool::new(false)).is_ok();
    std::thread::sleep(Duration::from_millis(140));
    if let Some(o) = old {
        clip_set(&o);
    }
    ok
}
