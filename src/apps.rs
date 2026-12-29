use crate::input;
use crate::uia::*;
use crate::util::*;
use std::sync::atomic::*;
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn index() -> &'static RwLock<Vec<(String, String)>> {
    static I: OnceLock<RwLock<Vec<(String, String)>>> = OnceLock::new();
    I.get_or_init(|| RwLock::new(vec![]))
}

/// List every app Windows knows, Store apps included, as (name, shell id).
pub fn build_index() {
    fn go() -> Res<Vec<(String, String)>> {
        unsafe {
            let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
            let en: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
            let mut out = vec![];
            loop {
                let mut it = [None];
                let mut n = 0;
                if en.Next(&mut it, Some(&mut n)).is_err() || n == 0 {
                    break;
                }
                let Some(i) = it[0].take() else { break };
                let take = |k| -> Option<String> {
                    let p: PWSTR = i.GetDisplayName(k).ok()?;
                    let s = p.to_string().ok();
                    windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
                    s
                };
                if let (Some(n), Some(p)) = (take(SIGDN_NORMALDISPLAY), take(SIGDN_PARENTRELATIVEPARSING)) {
                    out.push((n, p));
                }
            }
            Ok(out)
        }
    }
    match go() {
        Ok(mut v) => {
            let listed: Vec<String> = v.iter().map(|a| a.0.to_lowercase()).collect();
            v.extend(registered().into_iter().filter(|a| !listed.contains(&a.0.to_lowercase())));
            log(format!("{} apps indexed", v.len()));
            *index().write().unwrap() = v;
        }
        Err(e) => log(format!("app index: {e}")),
    }
}

pub fn names() -> Vec<String> {
    index().read().unwrap().iter().map(|a| a.0.clone()).collect()
}

/// The top window of an app from the index, matched by the app name its title ends with or by its program name.
pub fn window_of(app: &str) -> Option<HWND> {
    let app = app.to_lowercase();
    let last = app.rsplit(' ').next().unwrap_or("").to_string();
    all_windows().into_iter().find(|(_, t, e)| {
        let (t, e) = (t.to_lowercase(), e.to_lowercase());
        let e = e.trim_end_matches(".exe");
        t == app || t.ends_with(&format!("- {app}")) || e == app || e == app.replace(' ', "") || (last.len() > 3 && e == last)
    }).map(|w| w.0)
}

const BROWSERS: &[&str] = &["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe"];

pub fn is_browser(h: HWND) -> bool {
    BROWSERS.contains(&exe_of(h).to_lowercase().as_str())
}

pub fn browser() -> Option<HWND> {
    all_windows().into_iter().map(|w| w.0).find(|h| is_browser(*h))
}

/// The browser web addresses open in, as people call it: "chrome", "edge". Empty when unknown.
pub fn default_browser() -> &'static str {
    use windows::Win32::System::Registry::*;
    let mut id = [0u16; 120];
    let mut size = std::mem::size_of_val(&id) as u32;
    let key = w!("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice");
    if unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("ProgId"), RRF_RT_REG_SZ, None, Some(id.as_mut_ptr() as _), Some(&mut size)) }.is_err() {
        return "";
    }
    let id = String::from_utf16_lossy(&id).to_lowercase();
    [("chrome", "chrome"), ("msedge", "edge"), ("firefox", "firefox"), ("brave", "brave"), ("opera", "opera"), ("vivaldi", "vivaldi")].iter().find(|b| id.starts_with(b.0)).map(|b| b.1).unwrap_or("")
}

/// Main volume, set exactly rather than by pressing keys. `level` from 0 to 1.
pub fn volume(level: Option<f32>, mute: Option<bool>) -> Res<()> {
    use windows::Win32::Media::Audio::{Endpoints::IAudioEndpointVolume, *};
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let v: IAudioEndpointVolume = en.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
        if let Some(l) = level {
            v.SetMasterVolumeLevelScalar(l.clamp(0.0, 1.0), std::ptr::null())?;
        }
        if let Some(m) = mute {
            v.SetMute(m, std::ptr::null())?;
        }
        Ok(())
    }
}

/// "3:42 PM", the way this PC writes the time.
pub fn clock() -> String {
    use windows::Win32::Globalization::*;
    let mut b = [0u16; 40];
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut b)) };
    String::from_utf16_lossy(&b[..(n.max(1) - 1) as usize])
}

/// "Tuesday, December 29"
pub fn today() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let d = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"][t.wDayOfWeek as usize % 7];
    let m = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][(t.wMonth.max(1) as usize - 1) % 12];
    format!("{d}, {m} {}", t.wDay)
}

/// Programs registered with Windows but missing from the Start menu, as (description, "path:" and the file).
fn registered() -> Vec<(String, String)> {
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::System::Registry::*;
    let mut out: Vec<(String, String)> = vec![];
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        unsafe {
            let mut k = HKEY::default();
            if RegOpenKeyExW(root, w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths"), None, KEY_READ, &mut k).is_err() {
                continue;
            }
            for i in 0.. {
                let mut name = [0u16; 260];
                let mut n = name.len() as u32;
                if RegEnumKeyExW(k, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None).is_err() {
                    break;
                }
                let mut path = [0u16; 600];
                let mut size = std::mem::size_of_val(&path) as u32;
                if RegGetValueW(k, PCWSTR(name.as_ptr()), None, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, None, Some(path.as_mut_ptr() as _), Some(&mut size)).is_err() {
                    continue;
                }
                let file = String::from_utf16_lossy(&path).trim_end_matches('\0').trim_matches('"').to_string();
                if !std::path::Path::new(&file).is_file() {
                    continue;
                }
                let f = wide(&file);
                let len = GetFileVersionInfoSizeW(PCWSTR(f.as_ptr()), None);
                let mut data = vec![0u8; len as usize];
                if len == 0 || GetFileVersionInfoW(PCWSTR(f.as_ptr()), None, len, data.as_mut_ptr() as _).is_err() {
                    continue;
                }
                let ask = |q: &str| -> Option<Vec<u16>> {
                    let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
                    let q = wide(q);
                    (VerQueryValueW(data.as_ptr() as _, PCWSTR(q.as_ptr()), &mut p, &mut n).as_bool() && n > 0).then(|| std::slice::from_raw_parts(p as *const u16, n as usize).to_vec())
                };
                // Translation is a pair of 16-bit numbers and its length comes in bytes, hence only the first two.
                let Some(t) = ask("\\VarFileInfo\\Translation") else { continue };
                let Some(d) = ask(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", t[0], t[1])) else { continue };
                let d = String::from_utf16_lossy(&d).trim_end_matches('\0').trim().to_string();
                if !d.is_empty() && !out.iter().any(|o| o.0 == d) {
                    out.push((d, format!("path:{file}")));
                }
            }
            let _ = RegCloseKey(k);
        }
    }
    out
}

fn lookup(name: &str) -> Option<(String, String)> {
    let g = index().read().unwrap();
    g.iter()
        // "chrome" means "Google Chrome", not "Chrome Remote Desktop"
        .filter_map(|(n, p)| score(n, name).map(|s| if crate::quick::made_by(&n.to_lowercase(), &name.trim().to_lowercase()) { 99 } else { s }).map(|s| (s - if n.to_lowercase().contains("uninstall") { 60 } else { 0 }, n, p)))
        .filter(|x| x.0 >= 44)
        .max_by_key(|x| x.0)
        .map(|x| (x.1.clone(), x.2.clone()))
}

fn shell(target: &str, args: Option<&str>) -> bool {
    let (t, a) = (wide(target), args.map(wide));
    let r = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(t.as_ptr()), a.as_ref().map(|a| PCWSTR(a.as_ptr())).unwrap_or(PCWSTR::null()), None, SW_SHOWNORMAL) };
    r.0 as isize > 32
}

pub fn raise(h: HWND) -> bool {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if GetForegroundWindow() == h {
            return true;
        }
        for _ in 0..4 {
            input::earn_foreground();
            let _ = SetForegroundWindow(h);
            let _ = BringWindowToTop(h);
            for _ in 0..12 {
                if GetForegroundWindow() == h {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let me = GetCurrentThreadId();
            let other = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let _ = AttachThreadInput(me, other, true);
            let _ = SetForegroundWindow(h);
            let _ = AttachThreadInput(me, other, false);
        }
        GetForegroundWindow() == h
    }
}

/// Every normal window, minimised ones included.
pub fn all_windows() -> Vec<(HWND, String, String)> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let v = &mut *(l.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool() && pid_of(h) != GetCurrentProcessId() {
            v.push(h);
        }
        true.into()
    }
    let mut v: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    let shown: Vec<HWND> = windows();
    v.into_iter()
        .filter(|h| shown.contains(h) || unsafe { IsIconic(*h) }.as_bool())
        .filter_map(|h| {
            let t = title_of(h);
            let c = class_of(h);
            (!t.is_empty() && c != "Progman" && c != "Shell_TrayWnd" && !c.starts_with("Windows.UI.Core")).then(|| (h, t, exe_of(h)))
        })
        .collect()
}

pub fn find_window(want: &str) -> Option<HWND> {
    let stem = want.trim().trim_end_matches(".exe");
    all_windows()
        .into_iter()
        .filter_map(|(h, t, e)| {
            let a = score(&t, stem).unwrap_or(0);
            let b = score(e.trim_end_matches(".exe"), stem).map(|s| s + 5).unwrap_or(0);
            let s = a.max(b);
            (s > 0).then_some((s, h))
        })
        .rev()
        .max_by_key(|x| x.0)
        .map(|x| x.1)
}

fn wait_new(before: &[HWND], fg: HWND, hint: &str, stop: &AtomicBool, max: u64) -> Option<HWND> {
    let t = Instant::now();
    while (t.elapsed().as_millis() as u64) < max && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(12));
        let now = unsafe { GetForegroundWindow() };
        let usable = |h: HWND| !h.is_invalid() && pid_of(h) != unsafe { GetCurrentProcessId() } && !title_of(h).is_empty() && frame_of(h).area() > 20000.0;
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

/// Open an app, file, folder, URL or settings page and wait until its window is in front.
pub fn open(what: &str, stop: &AtomicBool) -> std::result::Result<(String, Option<HWND>), String> {
    let what = what.trim();
    let before = windows();
    let fg = unsafe { GetForegroundWindow() };
    let expanded = expand(what);
    let is_url = what.contains("://") || what.starts_with("mailto:") || what.starts_with("ms-settings:") || what.starts_with("shell:");
    let looks_web = !is_url && !what.contains(' ') && !what.contains('\\') && what.contains('.') && !std::path::Path::new(&expanded).exists() && !what.to_lowercase().ends_with(".exe");
    let mut hint = String::new();
    let label;
    if is_url || looks_web {
        let u = if looks_web { format!("https://{what}") } else { what.to_string() };
        label = u.clone();
        if !shell(&u, None) {
            return Err(format!("could not open {u}"));
        }
        // A browser usually reuses its window, so its title changing is the signal.
        let title0 = title_of(fg);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(4) && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(15));
            let now = unsafe { GetForegroundWindow() };
            if (now != fg && !title_of(now).is_empty()) || (now == fg && title_of(now) != title0) {
                break;
            }
        }
        return Ok((label, None));
    } else if std::path::Path::new(&expanded).exists() {
        label = expanded.clone();
        if !shell(&expanded, None) {
            return Err(format!("could not open {expanded}"));
        }
    } else if let Some((name, id)) = lookup(what) {
        hint = name.clone();
        label = name;
        let target = id.strip_prefix("path:").map(str::to_string).unwrap_or(format!("shell:AppsFolder\\{id}"));
        if !shell(&target, None) {
            return Err(format!("could not start {label}"));
        }
    } else {
        let (cmd, args) = match expanded.split_once(' ') {
            Some((c, a)) => (c.to_string(), Some(a.to_string())),
            None => (expanded.clone(), None),
        };
        label = what.to_string();
        hint = cmd.clone();
        if !shell(&cmd, args.as_deref()) {
            return Err(format!("no app, file or site called \"{what}\""));
        }
    }
    match wait_new(&before, fg, &hint, stop, 9000) {
        Some(h) => Ok((label, Some(h))),
        None => Err(format!("{label} started but no window appeared")),
    }
}

fn expand(p: &str) -> String {
    let mut s = p.trim_matches('"').to_string();
    if let Some(r) = s.strip_prefix('~') {
        s = format!("{}{}", std::env::var("USERPROFILE").unwrap_or_default(), r);
    }
    while let Some(a) = s.find('%') {
        let Some(b) = s[a + 1..].find('%') else { break };
        let key = s[a + 1..a + 1 + b].to_string();
        let Ok(v) = std::env::var(&key) else { break };
        s = s.replace(&format!("%{key}%"), &v);
    }
    s
}

pub fn arrange(how: &str) -> std::result::Result<(), String> {
    let h = front();
    unsafe {
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut wa as *mut _ as _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let (w, hh) = (wa.right - wa.left, wa.bottom - wa.top);
        match how.trim() {
            "max" | "maximize" => {
                let _ = ShowWindow(h, SW_MAXIMIZE);
            }
            "min" | "minimize" => {
                let _ = ShowWindow(h, SW_MINIMIZE);
            }
            "restore" => {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            "close" => {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            side @ ("left" | "right" | "center") => {
                let _ = ShowWindow(h, SW_RESTORE);
                let (x, y, ww, wh) = match side {
                    "left" => (wa.left, wa.top, w / 2, hh),
                    "right" => (wa.left + w / 2, wa.top, w / 2, hh),
                    _ => (wa.left + w / 5, wa.top + hh / 10, w * 3 / 5, hh * 4 / 5),
                };
                // Windows 11 windows carry an invisible resize border outside their visible frame.
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let f = frame_of(h);
                let (bl, br, bb) = ((f.x as i32 - r.left).max(0), (r.right - f.right() as i32).max(0), (r.bottom - f.bottom() as i32).max(0));
                let _ = SetWindowPos(h, None, x - bl, y, ww + bl + br, wh + bb, SWP_NOZORDER);
            }
            other => return Err(format!("unknown window action \"{other}\"")),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn registered_programs_have_names_and_files() {
        let v = super::registered();
        assert!(v.len() > 3, "{v:?}");
        assert!(v.iter().all(|a| !a.0.contains('\0') && std::path::Path::new(a.1.trim_start_matches("path:")).is_file()));
        println!("{}", v.iter().map(|a| a.0.as_str()).collect::<Vec<_>>().join(" | "));
    }
}
