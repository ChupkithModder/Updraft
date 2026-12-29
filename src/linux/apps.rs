//! Installed programs (.desktop files), windows (EWMH), sound and the clock.
use crate::uia::*;
use crate::util::*;
use crate::x::{self, x};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::*;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

fn index() -> &'static RwLock<Vec<(String, String)>> {
    static I: OnceLock<RwLock<Vec<(String, String)>>> = OnceLock::new();
    I.get_or_init(|| RwLock::new(vec![]))
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut v = vec![PathBuf::from(std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| format!("{home}/.local/share")))];
    v.extend(std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into()).split(':').map(PathBuf::from));
    v.push(format!("{home}/.local/share/flatpak/exports/share").into());
    v.push("/var/lib/flatpak/exports/share".into());
    v
}

/// Name of an application entry that belongs in a menu.
fn entry(t: &str) -> Option<String> {
    let mut name = None;
    let mut on = false;
    for l in t.lines() {
        if l.starts_with('[') {
            on = l.trim() == "[Desktop Entry]";
        } else if on {
            if let Some(n) = l.strip_prefix("Name=") {
                name.get_or_insert_with(|| n.trim().to_string());
            }
            if matches!(l.trim(), "NoDisplay=true" | "Hidden=true") || l.starts_with("Type=") && l.trim() != "Type=Application" {
                return None;
            }
        }
    }
    name
}

/// List every installed app, as (name, desktop file).
pub fn build_index() {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<(String, String)> = vec![];
    for d in data_dirs() {
        let Ok(r) = std::fs::read_dir(d.join("applications")) else { continue };
        for e in r.flatten() {
            let p = e.path();
            // The first directory wins, also when its entry is there to hide the app.
            if p.extension().is_none_or(|x| x != "desktop") || !seen.insert(e.file_name()) {
                continue;
            }
            if let Some(n) = std::fs::read_to_string(&p).ok().and_then(|t| entry(&t)) {
                out.push((n, p.to_string_lossy().into_owned()));
            }
        }
    }
    log(format!("{} apps indexed", out.len()));
    *index().write().unwrap() = out;
}

pub fn names() -> Vec<String> {
    index().read().unwrap().iter().map(|a| a.0.clone()).collect()
}

/// The top window of an app from the index, matched by the app name its title ends with or by its program name.
pub fn window_of(app: &str) -> Option<Win> {
    let app = app.to_lowercase();
    let last = app.rsplit(' ').next().unwrap_or("").to_string();
    all_windows().into_iter().find(|(_, t, e)| {
        let (t, e) = (t.to_lowercase(), e.to_lowercase());
        let e = e.trim_end_matches("-esr").trim_end_matches("-bin");
        t == app || t.ends_with(&format!("- {app}")) || e == app || e == app.replace(' ', "") || (last.len() > 3 && e == last)
    }).map(|w| w.0)
}

const BROWSERS: &[&str] = &["chrome", "chromium", "msedge", "firefox", "brave", "opera", "vivaldi", "librewolf"];

pub fn is_browser(h: Win) -> bool {
    let e = exe_of(h).to_lowercase();
    BROWSERS.iter().any(|b| e.starts_with(b))
}

pub fn browser() -> Option<Win> {
    all_windows().into_iter().map(|w| w.0).find(|h| is_browser(*h))
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(cmd).args(args).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// The browser web addresses open in, as people call it. Empty when unknown.
pub fn default_browser() -> &'static str {
    static B: OnceLock<&str> = OnceLock::new();
    B.get_or_init(|| {
        let id = run("xdg-settings", &["get", "default-web-browser"]).unwrap_or_default().to_lowercase();
        ["chromium", "chrome", "firefox", "brave", "opera", "vivaldi"].into_iter().find(|b| id.contains(b)).unwrap_or("")
    })
}

/// Main volume. `level` from 0 to 1. PipeWire first, then PulseAudio.
pub fn volume(level: Option<f32>, mute: Option<bool>) -> Res<()> {
    let both = |wp: &[&str], pa: &[&str]| -> Res<()> { run("wpctl", wp).or_else(|| run("pactl", pa)).map(|_| ()).ok_or_else(|| "no sound server answered".into()) };
    if let Some(l) = level {
        let p = format!("{:.0}%", l.clamp(0.0, 1.0) * 100.0);
        both(&["set-volume", "@DEFAULT_AUDIO_SINK@", &p], &["set-sink-volume", "@DEFAULT_SINK@", &p])?;
    }
    if let Some(m) = mute {
        let m = if m { "1" } else { "0" };
        both(&["set-mute", "@DEFAULT_AUDIO_SINK@", m], &["set-sink-mute", "@DEFAULT_SINK@", m])?;
    }
    Ok(())
}

/// "3:42 PM"
pub fn clock() -> String {
    run("date", &["+%-I:%M %p"]).unwrap_or_default()
}

/// "Tuesday, December 29"
pub fn today() -> String {
    run("date", &["+%A, %B %-d"]).unwrap_or_default()
}

fn lookup(name: &str) -> Option<(String, String)> {
    let g = index().read().unwrap();
    g.iter()
        .filter_map(|(n, p)| {
            // Also by the file's name: "chromium" for "Chromium Web Browser", "thunar" for "Thunar File Manager".
            let stem = Path::new(p).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            let by_file = (stem == name.trim().to_lowercase()).then_some(98);
            let s = score(n, name).map(|s| if crate::quick::made_by(&n.to_lowercase(), &name.trim().to_lowercase()) { 99 } else { s });
            s.max(by_file).map(|s| (s, n, p))
        })
        .filter(|x| x.0 >= 44)
        .max_by_key(|x| x.0)
        .map(|x| (x.1.clone(), x.2.clone()))
}

/// Start a program and leave it on its own.
fn spawn(cmd: &str, args: &[&str]) -> bool {
    use std::os::unix::process::CommandExt;
    let child = Command::new(cmd)
        .args(args)
        .current_dir(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
        // Browsers and toolkits then share what is in their windows, which is how elements get found.
        .env("ACCESSIBILITY_ENABLED", "1")
        .env("GNOME_ACCESSIBILITY", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    match child {
        Ok(mut c) => {
            std::thread::spawn(move || c.wait());
            true
        }
        Err(_) => false,
    }
}

pub fn raise(h: Win) -> bool {
    if x::active() == h {
        return true;
    }
    for _ in 0..3 {
        // Source 2: a pager, whose requests window managers honour without stealing-focus checks.
        x::ask_wm(h, x().a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
        for _ in 0..30 {
            if x::active() == h {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    false
}

/// Every normal window, minimised ones included, front to back.
pub fn all_windows() -> Vec<(Win, String, String)> {
    let at = x().a;
    x::clients()
        .into_iter()
        .rev()
        .filter(|h| pid_of(*h) != std::process::id())
        .filter(|h| !x::words(*h, at._NET_WM_WINDOW_TYPE).iter().any(|t| *t == at._NET_WM_WINDOW_TYPE_DESKTOP || *t == at._NET_WM_WINDOW_TYPE_DOCK))
        .filter_map(|h| {
            let t = title_of(h);
            (!t.is_empty()).then(|| (h, t, exe_of(h)))
        })
        .collect()
}

pub fn find_window(want: &str) -> Option<Win> {
    let stem = want.trim();
    all_windows()
        .into_iter()
        .filter_map(|(h, t, e)| {
            let a = score(&t, stem).unwrap_or(0);
            let b = score(&e, stem).map(|s| s + 5).unwrap_or(0);
            let s = a.max(b);
            (s > 0).then_some((s, h))
        })
        .rev()
        .max_by_key(|x| x.0)
        .map(|x| x.1)
}

fn wait_new(before: &[Win], fg: Win, hint: &str, stop: &AtomicBool, max: u64) -> Option<Win> {
    let t = Instant::now();
    while (t.elapsed().as_millis() as u64) < max && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(12));
        let now = x::active();
        let usable = |h: Win| h != 0 && pid_of(h) != std::process::id() && !title_of(h).is_empty() && frame_of(h).area() > 20000.0;
        if now != fg && usable(now) && !before.contains(&now) {
            return Some(now);
        }
        if let Some(h) = windows().into_iter().find(|h| !before.contains(h) && usable(*h)) {
            raise(h);
            return Some(h);
        }
        // Single-instance apps bring their old window forward instead of making one.
        if t.elapsed().as_millis() > 350 && now != fg && usable(now) {
            return Some(now);
        }
        if t.elapsed().as_millis() > 1400 && !hint.is_empty() {
            if let Some(h) = find_window(hint) {
                raise(h);
                return Some(h);
            }
        }
    }
    None
}

/// Open an app, file, folder or URL and wait until its window is in front.
pub fn open(what: &str, stop: &AtomicBool) -> std::result::Result<(String, Option<Win>), String> {
    let what = what.trim();
    let before = windows();
    let fg = x::active();
    let expanded = expand(what);
    let is_url = what.contains("://") || what.starts_with("mailto:");
    let on_path = |c: &str| c.contains('/') || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(c).is_file()));
    let exists = Path::new(&expanded).exists();
    let looks_web = !is_url && !exists && !what.contains(' ') && !what.starts_with('/') && what.contains('.') && !on_path(what);
    let mut hint = String::new();
    let label;
    if is_url || looks_web {
        let u = if looks_web { format!("https://{what}") } else { what.to_string() };
        label = u.clone();
        if !spawn("xdg-open", &[&u]) {
            return Err(format!("could not open {u}"));
        }
        // A browser usually reuses its window, so its title changing is the signal.
        let title0 = title_of(fg);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(4) && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(15));
            let now = x::active();
            if (now != fg && !title_of(now).is_empty()) || (now == fg && title_of(now) != title0) {
                break;
            }
        }
        return Ok((label, None));
    } else if exists && !(expanded.contains('/') && is_program(&expanded)) {
        label = expanded.clone();
        if !spawn("xdg-open", &[&expanded]) {
            return Err(format!("could not open {expanded}"));
        }
    } else if let Some((name, file)) = lookup(what) {
        hint = name.clone();
        label = name;
        if !spawn("gio", &["launch", &file]) {
            return Err(format!("could not start {label}"));
        }
    } else {
        let mut words = expanded.split_whitespace();
        let cmd = words.next().unwrap_or("").to_string();
        let args: Vec<&str> = words.collect();
        label = what.to_string();
        hint = cmd.clone();
        if !on_path(&cmd) || !spawn(&cmd, &args) {
            return Err(format!("no app, file or site called \"{what}\""));
        }
    }
    match wait_new(&before, fg, &hint, stop, 9000) {
        Some(h) => Ok((label, Some(h))),
        None => Err(format!("{label} started but no window appeared")),
    }
}

fn is_program(p: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn expand(p: &str) -> String {
    let mut s = p.trim_matches('"').to_string();
    let home = std::env::var("HOME").unwrap_or_default();
    if let Some(r) = s.strip_prefix('~') {
        s = format!("{home}{r}");
    }
    s.replace("$HOME", &home)
}

pub fn arrange(how: &str) -> std::result::Result<(), String> {
    let h = front();
    let at = x().a;
    let max = |on: u32| x::ask_wm(h, at._NET_WM_STATE, [on, at._NET_WM_STATE_MAXIMIZED_VERT, at._NET_WM_STATE_MAXIMIZED_HORZ, 2, 0]);
    let area = {
        let v = x::words(x().root, at._NET_WORKAREA);
        let n = x::words(x().root, at._NET_CURRENT_DESKTOP).first().copied().unwrap_or(0) as usize * 4;
        match v.get(n..n + 4) {
            Some(&[l, t, w, h]) => (l as i32, t as i32, w as i32, h as i32),
            _ => (0, 0, x().w as i32, x().h as i32),
        }
    };
    match how.trim() {
        "max" | "maximize" => max(1),
        "min" | "minimize" => x::ask_wm(h, at.WM_CHANGE_STATE, [3, 0, 0, 0, 0]),
        "restore" => {
            max(0);
            raise(h);
        }
        "close" => x::ask_wm(h, at._NET_CLOSE_WINDOW, [0, 2, 0, 0, 0]),
        side @ ("left" | "right" | "center") => {
            use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt as _};
            use x11rb::connection::Connection;
            max(0);
            let (l, t, w, hh) = area;
            let (nx, ny, nw, nh) = match side {
                "left" => (l, t, w / 2, hh),
                "right" => (l + w / 2, t, w / 2, hh),
                _ => (l + w / 5, t + hh / 10, w * 3 / 5, hh * 4 / 5),
            };
            // The window manager adds its title bar around the size asked for.
            let e = x::words(h, at._NET_FRAME_EXTENTS);
            let (bl, br, bt, bb) = match e[..] {
                [a, b, c, d] => (a as i32, b as i32, c as i32, d as i32),
                _ => (0, 0, 0, 0),
            };
            let aux = ConfigureWindowAux::new().x(nx).y(ny).width((nw - bl - br).max(100) as u32).height((nh - bt - bb).max(100) as u32);
            let _ = x().c.configure_window(h, &aux);
            let _ = x().c.flush();
        }
        other => return Err(format!("unknown window action \"{other}\"")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_entries() {
        let e = super::entry;
        assert_eq!(e("[Desktop Entry]\nType=Application\nName=Mousepad\n[Desktop Action new]\nName=New window"), Some("Mousepad".into()));
        assert_eq!(e("[Desktop Entry]\nType=Application\nName=Hidden\nNoDisplay=true"), None);
        assert_eq!(e("[Desktop Entry]\nType=Link\nName=Site"), None);
    }
}
