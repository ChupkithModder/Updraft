use crate::play::Feel;
use crate::util::*;
use std::sync::atomic::*;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub type Key = VIRTUAL_KEY;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn {
    Left,
    Right,
    Middle,
}

/// Set while we hold the real pointer, so the overlay lets clicks fall through.
pub static BUSY: AtomicBool = AtomicBool::new(false);
/// Tick of the last Escape we injected ourselves, so the panic key does not trigger on it.
pub static OWN_ESC: AtomicU64 = AtomicU64::new(0);

fn ms_now() -> u64 {
    started().elapsed().as_millis() as u64
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } } }
}

fn move_to(x: f32, y: f32) -> INPUT {
    let (sx, sy, sw, sh) = unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN) as f32, GetSystemMetrics(SM_YVIRTUALSCREEN) as f32, GetSystemMetrics(SM_CXVIRTUALSCREEN) as f32, GetSystemMetrics(SM_CYVIRTUALSCREEN) as f32)
    };
    let dx = (((x.round() - sx) * 65536.0 + 32768.0) / sw) as i32;
    let dy = (((y.round() - sy) * 65536.0 + 32768.0) / sh) as i32;
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, time: 0, dwExtraInfo: 0 } },
    }
}

fn send(v: &[INPUT]) -> bool {
    let ok = unsafe { SendInput(v, std::mem::size_of::<INPUT>() as i32) as usize == v.len() };
    own_now();
    ok
}

pub fn pointer() -> (f32, f32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x as f32, p.y as f32)
}

pub fn warp(x: f32, y: f32) {
    send(&[move_to(x, y)]);
}

/// Wait until the person's hand is off the mouse, so we never fight over the pointer.
/// Tick of our own latest input, to tell it apart from the person's.
static OWN_AT: AtomicU32 = AtomicU32::new(0);

fn last_input() -> u32 {
    let mut i = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        let _ = GetLastInputInfo(&mut i);
    }
    i.dwTime
}

pub fn own_now() {
    OWN_AT.store(tick(), Ordering::SeqCst);
}

/// Tick of the person's latest click, Tab or Windows key: the ways to change window. Moving the mouse does not count.
static PERSON_AT: AtomicU32 = AtomicU32::new(0);
/// Watch for that until this tick.
static ALERT_UNTIL: AtomicU32 = AtomicU32::new(0);

pub fn tick() -> u32 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

/// Keep an eye on the person's own window switching for the next three minutes.
pub fn alert() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ALERT_UNTIL.store(tick().wrapping_add(180_000), Ordering::SeqCst);
    ONCE.call_once(|| {
        std::thread::spawn(|| loop {
            if (ALERT_UNTIL.load(Ordering::Relaxed).wrapping_sub(tick()) as i32) < 0 {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            let down = [VK_LBUTTON, VK_TAB, VK_LWIN, VK_RWIN].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
            if down && !BUSY.load(Ordering::SeqCst) && tick().wrapping_sub(OWN_AT.load(Ordering::SeqCst)) > 90 {
                PERSON_AT.store(tick(), Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(10));
        });
    });
}

/// Did the person click or switch windows after this tick?
pub fn person_since(t: u32) -> bool {
    let p = PERSON_AT.load(Ordering::SeqCst);
    p != 0 && p.wrapping_sub(t) as i32 > 0
}

/// Milliseconds since anyone last touched mouse or keyboard.
pub fn untouched_for() -> u32 {
    tick().wrapping_sub(last_input())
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

/// Press and release for a button, also when the person has the two swapped.
fn button(b: Btn) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    let swap = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    match b {
        Btn::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ if (b == Btn::Left) != swap => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        _ => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
    }
}

/// Click at once and leave the pointer there; for reflexes, where travelling back would cost the next hit.
pub fn tap(x: f32, y: f32) {
    let (dn, up) = button(Btn::Left);
    send(&[move_to(x, y), mouse(dn, 0)]);
    std::thread::sleep(Duration::from_millis(16));
    send(&[mouse(up, 0)]);
}

fn combo(spec: &str) -> Result<Vec<VIRTUAL_KEY>, String> {
    let v: Vec<VIRTUAL_KEY> = spec.split('+').filter(|p| !p.is_empty()).map(|p| key_code(p).ok_or_else(|| format!("unknown key \"{p}\""))).collect::<Result<_, _>>()?;
    if v.is_empty() { Err("which key?".into()) } else { Ok(v) }
}

/// Is this a key, or keys joined with +, rather than something to click on?
pub fn is_key(spec: &str) -> bool {
    combo(spec).is_ok()
}

/// Press keys down, or let them go again.
pub fn set_key(spec: &str, down: bool) -> Result<(), String> {
    let ks = combo(spec)?;
    if ks.contains(&VK_ESCAPE) {
        OWN_ESC.store(ms_now(), Ordering::SeqCst);
    }
    let v: Vec<INPUT> = if down { ks.iter().map(|k| vk(*k, false)).collect() } else { ks.iter().rev().map(|k| vk(*k, true)).collect() };
    if send(&v) { Ok(()) } else { Err("Windows refused the keystroke (is an administrator window in front?)".into()) }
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
    let (dn, up) = button(Btn::Left);
    BUSY.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(6));
    send(&[move_to(x, y)]);
    std::thread::sleep(Duration::from_millis(8));
    send(&[mouse(dn, 0)]);
    nap(ms, stop);
    send(&[mouse(up, 0)]);
    std::thread::sleep(Duration::from_millis(18));
    warp(home.0, home.1);
    BUSY.store(false, Ordering::SeqCst);
}

/// Click with the real pointer, then hand it straight back to where the person left it.
pub fn click(x: f32, y: f32, b: Btn, times: u32, mods: &[VIRTUAL_KEY], feel: Feel) -> bool {
    let (aim, press) = if feel == Feel::Game { (48, 64) } else { (10, 26) };
    let home = pointer();
    BUSY.store(true, Ordering::SeqCst);
    // The overlay needs a moment to become click-through before the press lands.
    std::thread::sleep(Duration::from_millis(6));
    let (dn, up) = button(b);
    for m in mods {
        send(&[vk(*m, false)]);
    }
    let mut ok = send(&[move_to(x, y)]);
    std::thread::sleep(Duration::from_millis(aim));
    for i in 0..times {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(30));
        }
        ok &= send(&[mouse(dn, 0)]);
        std::thread::sleep(Duration::from_millis(press));
        ok &= send(&[mouse(up, 0)]);
    }
    for m in mods.iter().rev() {
        send(&[vk(*m, true)]);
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
    let (dn, up) = button(b);
    if send(&[mouse(if down { dn } else { up }, 0)]) { Ok(()) } else { Err("Windows refused the click (is an administrator window in front?)".into()) }
}

/// Take hold of the real pointer, or let it go: meanwhile the overlay lets clicks fall through.
pub fn hold_hands(on: bool) {
    BUSY.store(on, Ordering::SeqCst);
}

/// Push the mouse without saying where to, for games that catch it.
pub fn nudge(dx: i32, dy: i32) {
    send(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 } } }]);
}

pub fn scroll(x: f32, y: f32, dx: i32, dy: i32) {
    let home = pointer();
    BUSY.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(6));
    warp(x, y);
    std::thread::sleep(Duration::from_millis(8));
    for _ in 0..dy.unsigned_abs() {
        send(&[mouse(MOUSEEVENTF_WHEEL, 120 * dy.signum())]);
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..dx.unsigned_abs() {
        send(&[mouse(MOUSEEVENTF_HWHEEL, 120 * dx.signum())]);
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(25));
    warp(home.0, home.1);
    BUSY.store(false, Ordering::SeqCst);
}

pub fn drag(a: (f32, f32), b: (f32, f32), btn: Btn, ms: u64, stop: &AtomicBool) {
    let home = pointer();
    BUSY.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(6));
    warp(a.0, a.1);
    std::thread::sleep(Duration::from_millis(20));
    let (dn, up) = button(btn);
    send(&[mouse(dn, 0)]);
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
    send(&[mouse(up, 0)]);
    std::thread::sleep(Duration::from_millis(25));
    warp(home.0, home.1);
    BUSY.store(false, Ordering::SeqCst);
}

fn vk(k: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(k.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let ext = matches!(
        k,
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_INSERT | VK_DELETE | VK_LWIN | VK_RWIN | VK_APPS | VK_DIVIDE | VK_RCONTROL | VK_RMENU | VK_SNAPSHOT | VK_NUMLOCK
    );
    let mut f = KEYBD_EVENT_FLAGS(0);
    if up {
        f |= KEYEVENTF_KEYUP;
    }
    if ext {
        f |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, wScan: scan, dwFlags: f, time: 0, dwExtraInfo: 0 } } }
}

pub fn key_code(name: &str) -> Option<VIRTUAL_KEY> {
    let n = name.trim().to_lowercase();
    Some(match n.as_str() {
        "ctrl" | "control" => VK_CONTROL,
        "shift" => VK_SHIFT,
        "alt" | "option" => VK_MENU,
        "win" | "super" | "meta" | "cmd" | "windows" => VK_LWIN,
        "enter" | "return" => VK_RETURN,
        "tab" => VK_TAB,
        "esc" | "escape" => VK_ESCAPE,
        "space" => VK_SPACE,
        "backspace" | "back" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" | "ins" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" | "pgup" => VK_PRIOR,
        "pagedown" | "pgdn" | "pgdown" => VK_NEXT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "menu" | "apps" => VK_APPS,
        "capslock" => VK_CAPITAL,
        "printscreen" | "prtsc" => VK_SNAPSHOT,
        "plus" => VK_OEM_PLUS,
        "minus" => VK_OEM_MINUS,
        "playpause" | "play" => VK_MEDIA_PLAY_PAUSE,
        "nexttrack" => VK_MEDIA_NEXT_TRACK,
        "prevtrack" => VK_MEDIA_PREV_TRACK,
        "volumeup" => VK_VOLUME_UP,
        "volumedown" => VK_VOLUME_DOWN,
        "mute" => VK_VOLUME_MUTE,
        _ => {
            if let Some(num) = n.strip_prefix('f').and_then(|x| x.parse::<u16>().ok()) {
                if (1..=24).contains(&num) {
                    return Some(VIRTUAL_KEY(VK_F1.0 + num - 1));
                }
            }
            let mut c = n.chars();
            let (Some(ch), None) = (c.next(), c.next()) else { return None };
            if ch.is_ascii_alphanumeric() {
                VIRTUAL_KEY(ch.to_ascii_uppercase() as u16)
            } else {
                let r = unsafe { VkKeyScanW(ch as u16) };
                if r == -1 {
                    return None;
                }
                VIRTUAL_KEY((r & 0xff) as u16)
            }
        }
    })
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
        if ks.contains(&VK_ESCAPE) {
            OWN_ESC.store(ms_now(), Ordering::SeqCst);
        }
        for _ in 0..n {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let mut v: Vec<INPUT> = ks.iter().map(|k| vk(*k, false)).collect();
            let up = ks.iter().rev().map(|k| vk(*k, true));
            if feel == Feel::Game {
                send(&v);
                std::thread::sleep(Duration::from_millis(50));
                v = up.collect();
            } else {
                v.extend(up);
            }
            if !send(&v) {
                return Err("Windows refused the keystroke (is an administrator window in front?)".into());
            }
            std::thread::sleep(Duration::from_millis(if feel == Feel::Game { 34 } else { 6 }));
        }
    }
    Ok(())
}

fn unicode(u: u16, up: bool) -> INPUT {
    let f = if up { KEYEVENTF_UNICODE | KEYEVENTF_KEYUP } else { KEYEVENTF_UNICODE };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0), wScan: u, dwFlags: f, time: 0, dwExtraInfo: 0 } } }
}

pub fn type_text(t: &str, stop: &AtomicBool) -> Result<(), String> {
    // Multi-line or long text goes through the clipboard: editors re-indent typed newlines.
    if (t.contains('\n') || t.chars().count() > 260) && paste(t) {
        return Ok(());
    }
    let mut v: Vec<INPUT> = Vec::new();
    let mut n = 0;
    for ch in t.chars() {
        match ch {
            '\r' => continue,
            '\n' => v.extend([vk(VK_RETURN, false), vk(VK_RETURN, true)]),
            '\t' => v.extend([vk(VK_TAB, false), vk(VK_TAB, true)]),
            _ => {
                let mut b = [0u16; 2];
                for u in ch.encode_utf16(&mut b) {
                    v.extend([unicode(*u, false), unicode(*u, true)]);
                }
            }
        }
        n += 1;
        if n % 12 == 0 {
            if stop.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            if !send(&v) {
                return Err("Windows refused the typing (is an administrator window in front?)".into());
            }
            v.clear();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if !v.is_empty() && !send(&v) {
        return Err("Windows refused the typing (is an administrator window in front?)".into());
    }
    Ok(())
}

const CF_UNICODETEXT: u32 = 13;

fn open_clip() -> bool {
    for _ in 0..12 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    false
}

pub fn clip_get() -> Option<String> {
    if !open_clip() {
        return None;
    }
    let r = unsafe {
        GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            Some(s)
        })
    };
    unsafe {
        let _ = CloseClipboard();
    }
    r
}

pub fn clip_set(t: &str) -> bool {
    if !open_clip() {
        return false;
    }
    let w = wide(&t.replace("\r\n", "\n").replace('\n', "\r\n"));
    let ok = unsafe {
        let _ = EmptyClipboard();
        match GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
            Ok(g) => {
                let p = GlobalLock(g) as *mut u16;
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                let _ = GlobalUnlock(g);
                SetClipboardData(CF_UNICODETEXT, Some(HANDLE(g.0))).is_ok()
            }
            Err(_) => false,
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    ok
}

/// Paste through the clipboard and put the person's text back. Refuses when they hold something
/// we could not restore, such as an image or files.
fn paste(t: &str) -> bool {
    let formats = unsafe { CountClipboardFormats() };
    let had_text = unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) }.is_ok();
    if formats > 0 && !had_text {
        return false;
    }
    let old = if had_text { clip_get() } else { None };
    if !clip_set(t) {
        return false;
    }
    let ok = send(&[vk(VK_CONTROL, false), vk(VIRTUAL_KEY(b'V' as u16), false), vk(VIRTUAL_KEY(b'V' as u16), true), vk(VK_CONTROL, true)]);
    std::thread::sleep(Duration::from_millis(140));
    if let Some(o) = old {
        clip_set(&o);
    }
    ok
}

/// Windows only lets the process that received the last input change the foreground window.
pub fn earn_foreground() {
    send(&[vk(VIRTUAL_KEY(0xE8), false), vk(VIRTUAL_KEY(0xE8), true)]);
}
