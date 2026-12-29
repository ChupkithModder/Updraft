use crate::capture::Frame;
use crate::util::*;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// A window.
pub type Win = HWND;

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
    pub el: Option<IUIAutomationElement>,
}

pub struct Uia {
    auto: IUIAutomation,
    req: IUIAutomationCacheRequest,
    seen: IUIAutomationCondition,
    list: IUIAutomationCondition,
}

const KINDS: &[(UIA_CONTROLTYPE_ID, &str)] = &[
    (UIA_ButtonControlTypeId, "button"),
    (UIA_SplitButtonControlTypeId, "button"),
    (UIA_CheckBoxControlTypeId, "checkbox"),
    (UIA_RadioButtonControlTypeId, "radio"),
    (UIA_ComboBoxControlTypeId, "combo"),
    (UIA_EditControlTypeId, "edit"),
    (UIA_DocumentControlTypeId, "doc"),
    (UIA_HyperlinkControlTypeId, "link"),
    (UIA_MenuItemControlTypeId, "menu"),
    (UIA_TabItemControlTypeId, "tab"),
    (UIA_ListItemControlTypeId, "item"),
    (UIA_TreeItemControlTypeId, "tree"),
    (UIA_DataItemControlTypeId, "row"),
    (UIA_SliderControlTypeId, "slider"),
    (UIA_SpinnerControlTypeId, "spin"),
    (UIA_HeaderItemControlTypeId, "header"),
    (UIA_TextControlTypeId, "text"),
];

pub fn title_of(h: HWND) -> String {
    let mut b = [0u16; 300];
    let n = unsafe { GetWindowTextW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

pub fn class_of(h: HWND) -> String {
    let mut b = [0u16; 200];
    let n = unsafe { GetClassNameW(h, &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}

pub fn pid_of(h: HWND) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut p)) };
    p
}

/// Full path of the program a window belongs to.
pub fn path_of(h: HWND) -> String {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid_of(h)) else { return String::new() };
        let mut b = [0u16; 1040];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        if r.is_ok() { String::from_utf16_lossy(&b[..n as usize]) } else { String::new() }
    }
}

pub fn exists(h: HWND) -> bool {
    unsafe { IsWindow(Some(h)) }.as_bool()
}

/// The window this one was opened from, for a dialog.
pub fn owner_of(h: HWND) -> Option<HWND> {
    unsafe { GetWindow(h, GW_OWNER) }.ok()
}

/// Has it stopped answering?
pub fn hung(h: HWND) -> bool {
    unsafe { IsHungAppWindow(h) }.as_bool()
}

/// How much larger than normal things are drawn in this window.
pub fn dpi_of(h: HWND) -> f32 {
    unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(h) }.max(96) as f32 / 96.0
}

pub fn exe_of(h: HWND) -> String {
    path_of(h).rsplit('\\').next().unwrap_or("").to_string()
}

fn cloaked(h: HWND) -> bool {
    let mut v = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut v as *mut _ as _, 4);
    }
    v != 0
}

pub fn frame_of(h: HWND) -> Rect {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(h, &mut r);
        }
    }
    Rect::new(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32)
}

/// Visible top-level windows of other programs, front to back.
pub fn windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
        let v = &mut *(l.0 as *mut Vec<HWND>);
        if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && pid_of(h) != GetCurrentProcessId() && !cloaked(h) {
            v.push(h);
        }
        true.into()
    }
    let mut v: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// The window that receives key presses on the thread that owns `h`.
pub fn keyboard_window(h: HWND) -> HWND {
    unsafe {
        let mut g = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let _ = GetGUIThreadInfo(GetWindowThreadProcessId(h, None), &mut g);
        g.hwndFocus
    }
}

fn is_popup(h: HWND) -> bool {
    let c = class_of(h);
    c == "#32768" || c == "ComboLBox" || c.contains("Popup") || c.contains("DropDown") || c == "Xaml_WindowedPopupClass"
}

/// The window the person is working in, never one of ours.
pub fn front() -> HWND {
    let f = unsafe { GetForegroundWindow() };
    if !f.is_invalid() && pid_of(f) != unsafe { GetCurrentProcessId() } && !title_of(f).is_empty() {
        return f;
    }
    windows().into_iter().find(|h| !title_of(*h).is_empty() && class_of(*h) != "Shell_TrayWnd" && !is_popup(*h) && frame_of(*h).area() > 5000.0).unwrap_or(f)
}

/// Menus and dropdowns floating above the front window, topmost first, then the window itself.
pub fn scopes() -> Vec<HWND> {
    let f = front();
    let pid = pid_of(f);
    let mut out = vec![];
    for h in windows() {
        if h == f {
            break;
        }
        let r = frame_of(h);
        if r.w < 12.0 || r.h < 12.0 {
            continue;
        }
        if is_popup(h) || (pid_of(h) == pid && class_of(h) != "Shell_TrayWnd") {
            out.push(h);
        }
    }
    out.truncate(4);
    out.push(f);
    out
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

impl Uia {
    pub fn new() -> Res<Self> {
        unsafe {
            let auto: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            if let Ok(a2) = auto.cast::<IUIAutomation2>() {
                let _ = a2.SetConnectionTimeout(700);
                let _ = a2.SetTransactionTimeout(1200);
                let _ = a2.SetAutoSetFocus(false);
            }
            let req = auto.CreateCacheRequest()?;
            for p in [
                UIA_NamePropertyId, UIA_ControlTypePropertyId, UIA_BoundingRectanglePropertyId, UIA_IsEnabledPropertyId,
                UIA_HasKeyboardFocusPropertyId, UIA_ValueValuePropertyId, UIA_ToggleToggleStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId, UIA_HelpTextPropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId,
            ] {
                req.AddProperty(p)?;
            }
            req.SetAutomationElementMode(AutomationElementMode_Full)?;
            let on = auto.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
            let mut conds = vec![];
            for (id, _) in KINDS {
                conds.push(Some(auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(id.0))?));
            }
            let any = auto.CreateOrConditionFromNativeArray(&conds)?;
            let list = auto.CreateAndCondition(&on, &any)?;
            Ok(Self { auto, req, seen: on, list })
        }
    }

    fn read(&self, e: &IUIAutomationElement) -> Option<Elem> {
        unsafe {
            let r = e.CachedBoundingRectangle().ok()?;
            let rect = Rect::new(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
            if rect.w < 3.0 || rect.h < 3.0 {
                return None;
            }
            let ct = e.CachedControlType().ok()?;
            let kind = KINDS.iter().find(|k| k.0 == ct).map(|k| k.1).unwrap_or("pane");
            let mut name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
            if name.trim().is_empty() {
                name = e.CachedHelpText().map(|b| b.to_string()).unwrap_or_default();
            }
            let var = |p| e.GetCachedPropertyValue(p).ok();
            let value = var(UIA_ValueValuePropertyId).and_then(|v| BSTR::try_from(&v).ok()).map(|b| b.to_string()).unwrap_or_default();
            let num = |p| var(p).and_then(|v| i32::try_from(&v).ok());
            let yes = |p| var(p).and_then(|v| bool::try_from(&v).ok()).unwrap_or(false);
            let state = match kind {
                "checkbox" | "button" => match num(UIA_ToggleToggleStatePropertyId) {
                    Some(1) => "on",
                    Some(0) if kind == "checkbox" => "off",
                    _ => "",
                },
                "tab" | "item" | "radio" | "tree" | "row" if yes(UIA_SelectionItemIsSelectedPropertyId) => "selected",
                _ => "",
            };
            Some(Elem {
                id: 0, kind, name, value, rect, state,
                enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
                focused: e.CachedHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
                el: Some(e.clone()),
            })
        }
    }

    fn all(&self, h: HWND, cond: &IUIAutomationCondition) -> Vec<Elem> {
        unsafe {
            let Ok(root) = self.auto.ElementFromHandle(h) else { return vec![] };
            let Ok(arr) = root.FindAllBuildCache(TreeScope_Descendants, cond, &self.req) else { return vec![] };
            let n = arr.Length().unwrap_or(0);
            (0..n.min(1500)).filter_map(|i| arr.GetElement(i).ok()).filter_map(|e| self.read(&e)).collect()
        }
    }

    /// Everything worth acting on in the front window and its open menus.
    pub fn snapshot(&self, max: usize) -> Vec<Elem> {
        let mut out: Vec<Elem> = vec![];
        for h in scopes() {
            let fr = frame_of(h);
            for e in self.all(h, &self.list) {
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

    /// Best match for a label, looking in open menus first. `nth` picks among equal matches.
    pub fn find(&self, want: &str, typing: bool, nth: usize) -> Option<Elem> {
        self.find_all(want, typing, nth).into_iter().next()
    }

    /// The same, followed by whatever else fits the label just as well.
    pub fn find_all(&self, want: &str, typing: bool, nth: usize) -> Vec<Elem> {
        self.matches(want, typing, nth).unwrap_or_default()
    }

    fn matches(&self, want: &str, typing: bool, nth: usize) -> Option<Vec<Elem>> {
        let stem = want.trim().trim_end_matches(['…', '.', ':']).trim().to_string();
        if stem.is_empty() {
            return None;
        }
        let cond = unsafe {
            let flags = PropertyConditionFlags(PropertyConditionFlags_IgnoreCase.0 | PropertyConditionFlags_MatchSubstring.0);
            let c = self.auto.CreatePropertyConditionEx(UIA_NamePropertyId, &VARIANT::from(BSTR::from(stem.as_str())), flags).ok()?;
            self.auto.CreateAndCondition(&c, &self.seen).ok()?
        };
        for h in scopes() {
            let fr = frame_of(h);
            let mut v: Vec<(i32, Elem)> = self
                .all(h, &cond)
                .into_iter()
                .filter(|e| e.kind != "pane" && fr.has(e.rect.cx(), e.rect.cy()))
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
                    return Some(vec![same.swap_remove(nth - 1)]);
                }
                continue;
            }
            return Some(same);
        }
        None
    }

    /// Scroll something into view that exists but is out of sight, such as a row far down a list.
    pub fn reveal(&self, want: &str, typing: bool) -> bool {
        let stem = want.trim().trim_end_matches(['…', '.', ':']).trim();
        if stem.chars().count() < 2 {
            return false;
        }
        unsafe {
            let flags = PropertyConditionFlags(PropertyConditionFlags_IgnoreCase.0 | PropertyConditionFlags_MatchSubstring.0);
            let Ok(cond) = self.auto.CreatePropertyConditionEx(UIA_NamePropertyId, &VARIANT::from(BSTR::from(stem)), flags) else { return false };
            for h in scopes() {
                let Ok(root) = self.auto.ElementFromHandle(h) else { continue };
                let Ok(arr) = root.FindAllBuildCache(TreeScope_Descendants, &cond, &self.req) else { continue };
                let best = (0..arr.Length().unwrap_or(0).min(400))
                    .filter_map(|i| arr.GetElement(i).ok())
                    .filter_map(|e| {
                        let ct = e.CachedControlType().ok()?;
                        let kind = KINDS.iter().find(|k| k.0 == ct).map(|k| k.1).unwrap_or("pane");
                        let s = score(&e.CachedName().ok()?.to_string(), stem)?;
                        (s >= 60 && kind != "pane" && kind != "doc").then_some((s + weight(kind, typing), e))
                    })
                    .max_by_key(|x| x.0);
                if let Some((_, e)) = best {
                    if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId) {
                        return p.ScrollIntoView().is_ok();
                    }
                }
            }
        }
        false
    }

    /// Where an element is right now. None once it is gone or scrolled away.
    pub fn locate(&self, e: &Elem) -> Option<Rect> {
        let Some(el) = &e.el else { return Some(e.rect) };
        unsafe {
            let r = el.CurrentBoundingRectangle().ok()?;
            let off = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
            let r = Rect::new(r.left as f32, r.top as f32, (r.right - r.left) as f32, (r.bottom - r.top) as f32);
            (r.w >= 2.0 && r.h >= 2.0 && !off).then_some(r)
        }
    }

    pub fn text_of(&self, el: &IUIAutomationElement, max: i32) -> Option<String> {
        unsafe {
            let p: IUIAutomationTextPattern = el.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let t = p.DocumentRange().ok()?.GetText(max).ok()?.to_string();
            (!t.trim().is_empty()).then_some(t)
        }
    }

    /// Text of the page or document in front, without scrolling.
    pub fn read_text(&self, max: i32) -> String {
        let h = front();
        unsafe {
            let Ok(root) = self.auto.ElementFromHandle(h) else { return String::new() };
            for id in [UIA_DocumentControlTypeId, UIA_EditControlTypeId] {
                let Ok(c) = self.auto.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(id.0)) else { continue };
                let Ok(c) = self.auto.CreateAndCondition(&c, &self.seen) else { continue };
                let Ok(arr) = root.FindAllBuildCache(TreeScope_Descendants, &c, &self.req) else { continue };
                let mut best = String::new();
                for i in 0..arr.Length().unwrap_or(0).min(8) {
                    if let Some(t) = arr.GetElement(i).ok().and_then(|e| self.text_of(&e, max)) {
                        if t.len() > best.len() {
                            best = t;
                        }
                    }
                }
                if !best.is_empty() {
                    return best;
                }
            }
        }
        self.all(h, &self.list).into_iter().filter(|e| !e.name.trim().is_empty()).map(|e| e.name).collect::<Vec<_>>().join("\n").chars().take(max as usize).collect()
    }

    /// The `n` characters before the caret in the focused field. None when it cannot be told.
    pub fn before_caret(&self, n: i32) -> Option<String> {
        unsafe {
            let e = self.auto.GetFocusedElement().ok()?;
            if e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                return None;
            }
            let p: IUIAutomationTextPattern = e.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let r = p.GetSelection().ok()?.GetElement(0).ok()?;
            r.MoveEndpointByRange(TextPatternRangeEndpoint_Start, &r, TextPatternRangeEndpoint_End).ok()?;
            r.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -n).ok()?;
            Some(r.GetText(n * 2).ok()?.to_string())
        }
    }

    pub fn focus_pid(&self) -> Option<(u32, String)> {
        unsafe {
            let e = self.auto.GetFocusedElementBuildCache(&self.req).ok()?;
            let k = format!("{:?}{}", e.CachedControlType().ok()?, e.CachedName().ok()?);
            Some((e.CurrentProcessId().ok()? as u32, k))
        }
    }

    pub fn focused(&self) -> Option<Elem> {
        unsafe { self.auto.GetFocusedElementBuildCache(&self.req).ok().and_then(|e| self.read(&e)) }
    }
}

/// Text recognition for apps that expose nothing, such as games and canvases.
pub fn ocr(f: &Frame) -> Vec<(String, Rect)> {
    fn go(f: &Frame) -> Res<Vec<(String, Rect)>> {
        use windows::Graphics::Imaging::*;
        use windows::Media::Ocr::*;
        use windows::Storage::Streams::DataWriter;
        let w = DataWriter::new()?;
        w.WriteBytes(&f.bgra)?;
        let bmp = SoftwareBitmap::CreateCopyFromBuffer(&w.DetachBuffer()?, BitmapPixelFormat::Bgra8, f.w as i32, f.h as i32)?;
        let eng = OcrEngine::TryCreateFromUserProfileLanguages()?;
        let res = eng.RecognizeAsync(&bmp)?.join()?;
        let mut out = vec![];
        for l in res.Lines()? {
            let mut run: Vec<(String, Rect)> = vec![];
            for wd in l.Words()? {
                let r = wd.BoundingRect()?;
                run.push((wd.Text()?.to_string(), Rect::new(r.X, r.Y, r.Width, r.Height)));
            }
            // A wide gap means two separate labels that happen to share a line.
            let mut cur: Option<(String, Rect)> = None;
            for (t, r) in run {
                cur = Some(match cur {
                    Some((a, b)) if r.x - b.right() < b.h.max(r.h) * 1.1 => {
                        let y = b.y.min(r.y);
                        (format!("{a} {t}"), Rect::new(b.x, y, r.right() - b.x, b.bottom().max(r.bottom()) - y))
                    }
                    Some(o) => {
                        out.push(o);
                        (t, r)
                    }
                    None => (t, r),
                });
            }
            out.extend(cur);
        }
        Ok(out)
    }
    go(f).unwrap_or_else(|e| {
        log(format!("ocr: {e}"));
        vec![]
    })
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
