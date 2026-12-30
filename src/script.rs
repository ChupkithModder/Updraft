//! The little action language Claude writes. One action per line, so lines can run while the rest
//! of the script is still being generated.
use crate::input::{self, Btn};
use crate::play::{Note as Beat, What};
use crate::reflex::{self, Reflex};

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Id(u32),
    Point(f32, f32),
    Area(f32, f32, f32, f32),
    Name(String, usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Auto,
    Left,
    Right,
    By(Target),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Click { t: Target, b: Btn, n: u32, mods: Vec<String> },
    Hover(Target),
    Type(String),
    Fill(Target, String),
    Key(String),
    Scroll { dx: i32, dy: i32, at: Option<Target> },
    /// To the next or the previous video of a feed.
    Flip(bool),
    Drag(Target, Target, Btn),
    Open(String),
    Focus(String),
    Window(String),
    WaitMs(u64),
    WaitIdle,
    /// Something said to the person, on screen for as long as it takes to read.
    Reply(String),
    WaitText { text: String, gone: bool, secs: f32 },
    /// Until something has changed since our last action, and is still again. With `turn`, what that action did
    /// itself does not count: it is about the answer to it.
    WaitChange { secs: f32, area: Option<[f32; 4]>, turn: bool },
    Hold(String, u64),
    HoldAt(Target, u64),
    Reflex(Reflex),
    /// Keys, buttons and mouse movements on a time line.
    Play(Vec<Beat>),
    /// Watch for this long and show what happened as a row of pictures.
    Film(u64),
    /// Something found while testing: goes into the report with a picture.
    Bug(String),
    /// Do it if it is possible right now, and carry on if not.
    Maybe(Box<Act>, String),
    /// The lines over and over, until one fails, the text shows up, or the count is reached.
    Repeat { n: u32, until: Option<String>, lines: Vec<String> },
    /// Until the screen shows this, in anyone's words.
    WaitUntil { what: String, secs: f32 },
    /// The steps of a long job, one per line.
    Plan(String),
    Tick(Vec<usize>),
    /// Something to remember for the rest of the job.
    Jot(String),
    Learn { place: String, text: String },
    Forget(String),
    /// Return to the job a side request interrupted.
    Back,
    /// That job is not wanted any more.
    Drop,
    Note { place: Place, text: String, tint: String },
    Circle(Target),
    Point(Target, String),
    Clear,
    Say(String),
    Ask(String),
    Run(String),
    Read,
    Done(String),
}

pub const HELP: &str = r#"One action per line. TARGET is an element number from the last element list, "visible label" (add #2 for the second match), or x,y in screenshot pixels. Labels wait for the element to appear and scroll it into view, so chain whole flows without looking or scrolling in between.
open notepad | open youtube.com | open C:\path\file   starts it and waits for the window
focus "Chrome"                 bring a window forward
click TARGET | dclick | rclick | mclick | click+ctrl TARGET | hover TARGET
type some text                 types where the focus is; \n is a new line
fill TARGET: some text         click a field, replace its contents
key ctrl+s | key tab tab enter | key down*5
scroll down 5 | scroll up 3 at TARGET
drag TARGET -> TARGET
wait "text" 8 | wait gone "text" | wait idle | wait 300ms
window max|min|left|right|center|close
read                           full text of the front page or document
run POWERSHELL                 fastest for files, settings, processes; returns output
note TARGET: text | note right: text   leave a card on screen beside something
circle TARGET | point TARGET: text     mark something for the user
clear                          remove notes and marks
say Writing the email          2-4 word status shown to the user
reply Yes, that one is safe    words to the user, shown at once in a bubble while the rest of the script runs
ask Send this to Leah?         shows Allow / No and stops the script on No
done Opened Notepad            last line only: tells the user it is finished, if every line worked
Multi-line text: end the line with <<END, then the lines, then END."#;

/// Joins heredocs so callers always see complete actions.
#[derive(Default)]
pub struct Lines {
    open: Option<(String, String, Vec<String>)>,
    /// A `run` whose command goes on in the next line.
    more: Option<String>,
}

/// Does a PowerShell command need more lines? In text between @' and '@, inside braces, or after a pipe or backtick.
fn unfinished(s: &str) -> bool {
    let (mut text, mut depth) = (None, 0i32);
    for l in s.lines() {
        if let Some(q) = text {
            if !l.starts_with(q) {
                continue;
            }
        }
        let e = l.trim_end();
        text = if e.ends_with("@'") { Some("'@") } else if e.ends_with("@\"") { Some("\"@") } else { None };
        let mut quote = None;
        for c in l.chars() {
            match quote {
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None if c == '\'' || c == '"' => quote = Some(c),
                None => depth += (c == '{' || c == '(') as i32 - (c == '}' || c == ')') as i32,
            }
        }
    }
    let end = s.trim_end();
    text.is_some() || depth > 0 || end.ends_with('|') || end.ends_with('`')
}

impl Lines {
    pub fn feed(&mut self, line: &str) -> Option<String> {
        let line = line.trim_end_matches('\r');
        if let Some((head, tag, body)) = &mut self.open {
            if line.trim() == tag.as_str() {
                let out = format!("{head}{}", body.join("\n"));
                self.open = None;
                return Some(out);
            }
            body.push(line.to_string());
            return None;
        }
        if let Some(mut s) = self.more.take() {
            s.push('\n');
            s.push_str(line);
            if unfinished(&s) {
                self.more = Some(s);
                return None;
            }
            return Some(s);
        }
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            return None;
        }
        if let Some((head, tag)) = t.rsplit_once("<<") {
            let tag = tag.trim_matches(|c| c == '\'' || c == '"' || c == ' ');
            if !tag.is_empty() && tag.len() < 12 && tag.chars().all(|c| c.is_ascii_uppercase()) {
                self.open = Some((head.trim_end().to_string() + " ", tag.to_string(), vec![]));
                return None;
            }
        }
        if cfg!(windows) && t.starts_with("run ") && unfinished(t) {
            self.more = Some(t.to_string());
            return None;
        }
        Some(t.to_string())
    }

    pub fn finish(&mut self) -> Option<String> {
        self.open.take().map(|(h, _, b)| format!("{h}{}", b.join("\n"))).or(self.more.take())
    }

    pub fn split(script: &str) -> Vec<String> {
        let mut l = Lines::default();
        let mut v: Vec<String> = script.lines().filter_map(|x| l.feed(x)).collect();
        v.extend(l.finish());
        v
    }
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let pathy = b.windows(3).any(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && w[2] == b'\\') || s.contains("\\\\");
    if pathy {
        s.to_string()
    } else {
        s.replace("\\n", "\n").replace("\\t", "\t")
    }
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\u{201c}') && t.ends_with('\u{201d}'))) {
        let mut c = t.chars();
        c.next();
        c.next_back();
        return c.as_str().to_string();
    }
    t.to_string()
}

/// Read one target off the front of `s`; returns it with whatever follows.
fn target(s: &str) -> Result<(Target, &str), String> {
    let s = s.trim_start();
    if s.is_empty() {
        return Err("missing target".into());
    }
    for (o, c) in [('"', '"'), ('\u{201c}', '\u{201d}')] {
        if let Some(r) = s.strip_prefix(o) {
            let e = r.find(c).ok_or("unclosed quote")?;
            let name = r[..e].to_string();
            let mut rest = &r[e + c.len_utf8()..];
            let mut nth = 1;
            // Also with a space in between, as long as nothing but the end, a colon or an arrow follows.
            if let Some(x) = rest.trim_start().strip_prefix('#') {
                let n = x.chars().take_while(|c| c.is_ascii_digit()).count();
                let after = x[n..].trim_start();
                if n > 0 && (rest.starts_with('#') || after.is_empty() || after.starts_with(':') || after.starts_with("->")) {
                    nth = x[..n].parse().unwrap_or(1).max(1);
                    rest = &x[n..];
                }
            }
            return Ok((Target::Name(name, nth), rest));
        }
    }
    let n = s.find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.' || c == ' ')).unwrap_or(s.len());
    let nums = s[..n].trim_end().trim_end_matches(',');
    if !nums.is_empty() {
        let parts: Vec<f32> = nums.split(',').filter_map(|p| p.trim().parse().ok()).collect();
        let rest = &s[nums.len()..];
        // "3D Objects" and "2048 game" are labels that merely start with a digit.
        let r = rest.trim_start();
        let ends = r.is_empty() || r.starts_with([':', '=']) || r.starts_with("->") || r.starts_with("to ");
        match if ends { parts.len() } else { 0 } {
            1 if !nums.contains(' ') => return Ok((Target::Id(parts[0] as u32), rest)),
            2 => return Ok((Target::Point(parts[0], parts[1]), rest)),
            4 => return Ok((Target::Area(parts[0], parts[1], parts[2], parts[3]), rest)),
            _ => {}
        }
    }
    // An unquoted label runs up to a colon or an arrow.
    let e = [s.find(": "), s.find(" -> "), s.strip_suffix(':').map(|x| x.len())].into_iter().flatten().min().unwrap_or(s.len());
    Ok((Target::Name(s[..e].trim().to_string(), 1), &s[e..]))
}

fn only(s: &str) -> Result<Target, String> {
    target(s).map(|x| x.0)
}

/// "300ms", "2", "1.5s", "2 seconds", in milliseconds.
fn time(b: &str) -> Option<u64> {
    let n: f32 = b.trim_end_matches(|c: char| c.is_alphabetic() || c == ' ').parse().ok()?;
    Some((if b.ends_with("ms") || (n > 60.0 && !b.ends_with('s')) { n } else { n * 1000.0 }) as u64)
}

fn wait_change(rest: &str, turn: bool) -> Result<Act, String> {
    let r = rest.replace(", ", ",");
    let (mut secs, mut area) = (10.0f32, None);
    let mut w = r.split_whitespace();
    while let Some(x) = w.next() {
        match x {
            "in" => area = w.next().and_then(|a| a.split(',').map(|p| p.parse().ok()).collect::<Option<Vec<f32>>>()).and_then(|v| v.try_into().ok()),
            "for" | "within" | "max" | "seconds" | "s" => {}
            t => secs = time(t).ok_or("write `wait change 10` or `wait turn 20 in x,y,w,h`")? as f32 / 1000.0,
        }
    }
    if r.contains(" in ") && area.is_none() {
        return Err("the area is x,y,width,height in screenshot pixels".into());
    }
    Ok(Act::WaitChange { secs: secs.clamp(0.5, 120.0), area, turn })
}

/// "w 0-1500; space 400; turn 300,-40 500-900; lmb 900-980; to 640,360 300". Times are milliseconds from the start.
fn play(s: &str) -> Result<Vec<Beat>, String> {
    let mut out: Vec<Beat> = vec![];
    for p in s.replace(", ", ";").split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let w: Vec<&str> = p.split_whitespace().collect();
        let spot = |x: Option<&&str>| x.and_then(|x| x.split_once(',')).and_then(|(a, b)| Some((a.parse::<f32>().ok()?, b.parse::<f32>().ok()?)));
        let (what, rest) = match w[0].to_lowercase().as_str() {
            "turn" => (spot(w.get(1)).map(|(x, y)| What::Turn(x, y)).ok_or("write `turn 300,-40 0-500`: how far to push the mouse right and down")?, &w[2..]),
            "to" => (spot(w.get(1)).map(|(x, y)| What::To(x, y)).ok_or("write `to 640,360 500`")?, &w[2..]),
            "lmb" => (What::Button(Btn::Left), &w[1..]),
            "rmb" => (What::Button(Btn::Right), &w[1..]),
            "mmb" => (What::Button(Btn::Middle), &w[1..]),
            k if input::is_key(k) => (What::Key(k.to_string()), &w[1..]),
            k => return Err(format!("play: \"{k}\" is not a key, lmb, rmb, mmb, to or turn")),
        };
        let ms = |x: &str| x.trim_end_matches("ms").parse::<u64>().ok();
        let when = rest.first().copied().unwrap_or("0");
        let (from, to) = match when.split_once('-') {
            Some((a, b)) => (ms(a), ms(b)),
            // A single moment is a tap.
            None => (ms(when), ms(when).map(|m| m + if matches!(what, What::Turn(..)) { 200 } else { 70 })),
        };
        let (Some(from), Some(to)) = (from, to) else { return Err(format!("play: when? write `{p} 0-500` in milliseconds")) };
        if to <= from || to > 60_000 {
            return Err(format!("play: {when} is not a stretch of time within 60 seconds"));
        }
        out.push(Beat { what, from, to });
    }
    if out.is_empty() { Err("write `play w 0-1500; space 400; turn 300,0 500-900; lmb 900-980`".into()) } else { Ok(out) }
}

fn after_colon(s: &str) -> String {
    let t = s.trim_start();
    let t = t.strip_prefix(':').or_else(|| t.strip_prefix('=')).unwrap_or(t);
    t.strip_prefix(' ').unwrap_or(t).to_string()
}

pub fn parse(line: &str) -> Result<Act, String> {
    let line = line.trim_start();
    let cut = line.find(|c: char| c.is_whitespace() || c == ':' || c == '[').unwrap_or(line.len());
    let (verb, rest) = line.split_at(cut);
    let verb = verb.to_lowercase();
    let body = rest.strip_prefix(' ').unwrap_or(rest);
    let (base, mods) = match verb.split_once('+') {
        Some((b, m)) => (b.to_string(), m.split('+').map(|x| x.to_string()).collect()),
        None => (verb.clone(), vec![]),
    };
    let click = |b, n| Ok(Act::Click { t: only(body)?, b, n, mods: mods.clone() });
    match base.as_str() {
        "click" | "tap" => click(Btn::Left, 1),
        "dclick" | "doubleclick" => click(Btn::Left, 2),
        "tclick" => click(Btn::Left, 3),
        "rclick" | "rightclick" => click(Btn::Right, 1),
        "mclick" => click(Btn::Middle, 1),
        "hover" | "move" => Ok(Act::Hover(only(body)?)),
        "type" => Ok(Act::Type(unescape(body))),
        "fill" => {
            let (t, r) = target(body)?;
            Ok(Act::Fill(t, unescape(&after_colon(r))))
        }
        "key" | "keys" | "press" => Ok(Act::Key(body.trim().to_string())),
        "scroll" => {
            let (what, at) = match body.split_once(" at ") {
                Some((a, b)) => (a, Some(only(b)?)),
                None => (body, None),
            };
            let mut w = what.split_whitespace();
            let dir = w.next().unwrap_or("down").to_lowercase();
            let n: i32 = w.next().and_then(|x| x.parse().ok()).unwrap_or(5);
            let (dx, dy) = match dir.as_str() {
                "down" => (0, -n),
                "up" => (0, n),
                "left" => (-n, 0),
                "right" => (n, 0),
                o => return Err(format!("scroll {o}? use up, down, left or right")),
            };
            Ok(Act::Scroll { dx, dy, at })
        }
        "drag" | "rdrag" | "rightdrag" | "mdrag" => {
            let b = match verb.as_ref() {
                "drag" => Btn::Left,
                "mdrag" => Btn::Middle,
                _ => Btn::Right,
            };
            let (a, r) = target(body)?;
            let r = r.trim_start().trim_start_matches("->").trim_start_matches("to ");
            Ok(Act::Drag(a, only(r)?, b))
        }
        "open" | "launch" | "goto" => {
            // "chrome.exe https://..." means the address.
            let b = unquote(body);
            let url = b.rsplit(' ').next().filter(|u| u.starts_with("http://") || u.starts_with("https://")).map(|u| u.trim_matches('"').to_string());
            Ok(Act::Open(url.unwrap_or(b)))
        }
        "focus" | "switch" => Ok(Act::Focus(unquote(body))),
        "window" => Ok(Act::Window(body.trim().to_lowercase())),
        "wait" => {
            let b = body.trim();
            if b.is_empty() || b == "idle" {
                return Ok(Act::WaitIdle);
            }
            if b.starts_with(|c: char| c.is_ascii_digit()) {
                return Ok(Act::WaitMs(time(b).ok_or(format!("wait {b}?"))?.min(60_000)));
            }
            let what = b.strip_prefix("for ").unwrap_or(b);
            if let Some(r) = what.strip_prefix("until ").map(str::trim).filter(|r| !r.starts_with(['"', '\u{201c}'])) {
                // "wait until 8s" means a pause of that long. There is nothing on a screen to watch for.
                let bare = r.strip_suffix("ms").or_else(|| r.strip_suffix('s')).or_else(|| r.strip_suffix('m')).unwrap_or(r);
                if bare.parse::<f32>().is_ok() {
                    let (n, unit) = (r[..bare.len()].parse::<f32>().unwrap_or(0.0), &r[bare.len()..]);
                    // A large number without a unit is milliseconds, as in `wait 500`.
                    let ms = n * match unit { "ms" => 1.0, "m" => 60_000.0, "" if n > 60.0 => 1.0, _ => 1000.0 };
                    return Ok(Act::WaitMs((ms as u64).min(60_000)));
                }
                // The last word may be how long to wait at most.
                let (what, secs) = match r.rsplit_once(' ') {
                    Some((w, n)) if n.starts_with(|c: char| c.is_ascii_digit()) => match (n.strip_suffix('m').and_then(|m| m.parse::<f32>().ok()), n.trim_end_matches('s').parse::<f32>()) {
                        (Some(m), _) => (w, m * 60.0),
                        (_, Ok(s)) => (w, s),
                        _ => (r, 120.0),
                    },
                    _ => (r, 120.0),
                };
                return Ok(Act::WaitUntil { what: what.trim().trim_end_matches(" for").to_string(), secs: secs.clamp(2.0, 3600.0) });
            }
            let b = b.strip_prefix("until ").unwrap_or(b).trim_start();
            if let Some(r) = what.strip_prefix("change") {
                return wait_change(r, false);
            }
            if let Some(r) = what.strip_prefix("turn") {
                return wait_change(r, true);
            }
            let (gone, b) = match b.strip_prefix("gone ") {
                Some(r) => (true, r),
                None => (false, b.strip_prefix("for ").unwrap_or(b)),
            };
            let (t, r) = target(b)?;
            let secs = r.trim().trim_end_matches('s').parse().unwrap_or(10.0f32).min(1800.0);
            match t {
                Target::Name(text, _) => Ok(Act::WaitText { text, gone, secs }),
                _ => Err("wait needs \"text\", idle or a time".into()),
            }
        }
        "note" => {
            let mut b = rest;
            let mut tint = String::new();
            if let Some(r) = b.strip_prefix('[') {
                let e = r.find(']').ok_or("unclosed [")?;
                tint = r[..e].to_lowercase();
                b = &r[e + 1..];
            }
            let b = b.trim_start();
            let low = b.to_lowercase();
            let (place, text) = if b.starts_with(':') {
                (Place::Auto, after_colon(b))
            } else if low.starts_with("right:") {
                (Place::Right, after_colon(&b[5..]))
            } else if low.starts_with("left:") {
                (Place::Left, after_colon(&b[4..]))
            } else {
                match target(b) {
                    Ok((t, r)) if r.trim_start().starts_with(':') => (Place::By(t), after_colon(r)),
                    _ => (Place::Auto, b.to_string()),
                }
            };
            Ok(Act::Note { place, text: unescape(&text), tint })
        }
        "circle" | "mark" => Ok(Act::Circle(only(body)?)),
        "point" => {
            let (t, r) = target(body)?;
            Ok(Act::Point(t, unescape(&after_colon(r))))
        }
        "reply" | "tell" => Ok(Act::Reply(unescape(&unquote(&after_colon(body))))),
        "clear" => Ok(Act::Clear),
        "hold" => {
            let (what, t) = body.trim().rsplit_once(' ').ok_or("write `hold KEY 800ms` or `hold TARGET 1s`")?;
            let what = what.trim_end().trim_end_matches(" for");
            let ms = time(t).ok_or("hold needs a time at the end, such as 800ms")?.min(20_000);
            Ok(if input::is_key(what) { Act::Hold(what.to_string(), ms) } else { Act::HoldAt(only(what)?, ms) })
        }
        "reflex" => Ok(Act::Reflex(reflex::parse(body)?)),
        "play" => {
            // `play youtube` is not this.
            play(body).map(Act::Play)
        }
        "film" | "watch" => Ok(Act::Film(time(body.trim()).unwrap_or(2000).clamp(300, 30_000))),
        "bug" | "finding" => Ok(Act::Bug(unquote(&after_colon(body)))),
        "flip" => match body.trim() {
            "" | "down" | "next" => Ok(Act::Flip(true)),
            "up" | "back" | "previous" => Ok(Act::Flip(false)),
            x => Err(format!("flip down or flip up, not \"{x}\"")),
        },
        "maybe" | "try" => {
            let a = parse(body)?;
            if matches!(a, Act::Maybe(..) | Act::Repeat { .. } | Act::Done(_) | Act::Ask(_)) {
                return Err(format!("maybe does not go with `{}`", body.split_whitespace().next().unwrap_or("")));
            }
            Ok(Act::Maybe(Box::new(a), body.trim().to_string()))
        }
        "repeat" | "loop" => {
            let how = "write `repeat 10 <<END`, the lines, then END";
            let (head, rest) = body.split_once('\n').unwrap_or((body, ""));
            let mut w = head.trim().splitn(2, ' ');
            let n = w.next().and_then(|n| n.trim_start_matches('x').parse::<u32>().ok()).ok_or(how)?;
            let mut first = w.next().unwrap_or("").trim_start();
            let mut until = None;
            if let Some(r) = first.strip_prefix("until ") {
                let (t, r) = target(r)?;
                until = Some(match t {
                    Target::Name(t, _) => t,
                    _ => return Err("until needs a \"text\"".into()),
                });
                first = r.trim_start();
            }
            let lines: Vec<String> = std::iter::once(first).chain(rest.lines()).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
            if lines.is_empty() {
                return Err(how.into());
            }
            for l in &lines {
                if matches!(parse(l)?, Act::Repeat { .. } | Act::Done(_) | Act::Ask(_) | Act::Plan(_)) {
                    return Err(format!("`{l}` cannot be repeated"));
                }
            }
            Ok(Act::Repeat { n: n.clamp(1, 500), until, lines })
        }
        "plan" => Ok(Act::Plan(body.trim().to_string())),
        "tick" => {
            let v: Vec<usize> = body.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
            if v.is_empty() { Err("write `tick 2`: the number of the finished step".into()) } else { Ok(Act::Tick(v)) }
        }
        "jot" => Ok(Act::Jot(unquote(&after_colon(body)))),
        "learn" | "remember" => {
            let (p, t) = body.split_once(':').ok_or("write `learn PLACE: LESSON`")?;
            Ok(Act::Learn { place: unquote(p), text: unquote(t) })
        }
        "forget" => Ok(Act::Forget(unquote(body))),
        "back" => Ok(Act::Back),
        "drop" => Ok(Act::Drop),
        // Handled where Claude's reply comes in; nothing to do on the screen.
        "careful" => Ok(Act::WaitMs(0)),
        "say" | "status" => Ok(Act::Say(unquote(&after_colon(body)))),
        "ask" | "confirm" => Ok(Act::Ask(unquote(&after_colon(body)))),
        "run" | "shell" | "powershell" => Ok(Act::Run(body.to_string())),
        "read" => Ok(Act::Read),
        "done" => Ok(Act::Done(unquote(&after_colon(body)))),
        "look" | "see" | "screenshot" => Ok(Act::WaitIdle),
        _ => Err(format!("unknown action \"{verb}\"")),
    }
}

/// Pulls finished lines out of a tool call's JSON arguments while they are still streaming in.
#[derive(Default)]
pub struct Tap {
    raw: String,
    at: usize,
    inside: bool,
    done: bool,
    buf: String,
    lines: Lines,
}

impl Tap {
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.raw.push_str(chunk);
        let mut out = vec![];
        if !self.inside && !self.done {
            let Some(k) = self.raw.find("\"script\"") else { return out };
            let Some(q) = self.raw[k + 8..].find('"') else { return out };
            self.at = k + 8 + q + 1;
            self.inside = true;
        }
        while self.inside {
            let rest = &self.raw[self.at..];
            let Some(c) = rest.chars().next() else { break };
            let (ch, used) = match c {
                '"' => {
                    self.inside = false;
                    self.done = true;
                    break;
                }
                '\\' => {
                    let Some(e) = rest[1..].chars().next() else { break };
                    match e {
                        'n' => ('\n', 2),
                        't' => ('\t', 2),
                        'r' => ('\r', 2),
                        'b' => ('\u{8}', 2),
                        'f' => ('\u{c}', 2),
                        'u' => {
                            let Some(h) = rest.get(2..6) else { break };
                            let u = u32::from_str_radix(h, 16).unwrap_or(0xfffd);
                            if (0xd800..0xdc00).contains(&u) {
                                let Some(l) = rest.get(8..12) else { break };
                                let l = u32::from_str_radix(l, 16).unwrap_or(0xdc00);
                                (char::from_u32(0x10000 + ((u - 0xd800) << 10) + (l.wrapping_sub(0xdc00) & 0x3ff)).unwrap_or('\u{fffd}'), 12)
                            } else {
                                (char::from_u32(u).unwrap_or('\u{fffd}'), 6)
                            }
                        }
                        o => (o, 1 + o.len_utf8()),
                    }
                }
                o => (o, o.len_utf8()),
            };
            self.at += used;
            if ch == '\n' {
                let l = std::mem::take(&mut self.buf);
                out.extend(self.lines.feed(&l));
            } else {
                self.buf.push(ch);
            }
        }
        if self.done && !self.buf.is_empty() {
            let l = std::mem::take(&mut self.buf);
            out.extend(self.lines.feed(&l));
        }
        if self.done {
            out.extend(self.lines.finish());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_command_may_go_over_several_lines() {
        let s = "say Writing it\nrun $d='C:\\x'; @'\nimport bpy, math\nfor i in range(3): print({i})\n'@ | Set-Content \"$d\\a.py\"\nkey enter";
        let v = Lines::split(s);
        assert_eq!(v.len(), 3, "{v:?}");
        assert!(v[1].contains("import bpy") && v[1].ends_with("a.py\""));
        let v = Lines::split("run foreach ($i in 1..3) {\n  $i\n}\nkey enter");
        assert_eq!(v, ["run foreach ($i in 1..3) {\n  $i\n}", "key enter"]);
        let v = Lines::split("run Get-Process | Select-Object -First 3 Name\nrun echo \"it is (nearly\" done\nkey a");
        assert_eq!(v.len(), 3, "{v:?}");
        // Cut off in the middle: still one command.
        assert_eq!(Lines::split("run @'\nabc").len(), 1);
    }

    #[test]
    fn targets() {
        assert_eq!(parse("click 12"), Ok(Act::Click { t: Target::Id(12), b: Btn::Left, n: 1, mods: vec![] }));
        assert_eq!(parse("click 640,360"), Ok(Act::Click { t: Target::Point(640.0, 360.0), b: Btn::Left, n: 1, mods: vec![] }));
        assert_eq!(parse("click 640, 360"), Ok(Act::Click { t: Target::Point(640.0, 360.0), b: Btn::Left, n: 1, mods: vec![] }));
        assert_eq!(parse("fill \"PGN Content\" #2: 1. e4"), Ok(Act::Fill(Target::Name("PGN Content".into(), 2), "1. e4".into())));
        assert_eq!(parse("fill \"Tag\": #2 pencils"), Ok(Act::Fill(Target::Name("Tag".into(), 1), "#2 pencils".into())));
        assert_eq!(parse("open chrome.exe https://www.chess.com/play"), Ok(Act::Open("https://www.chess.com/play".into())));
        assert_eq!(parse("rclick \"Save as\"#2"), Ok(Act::Click { t: Target::Name("Save as".into(), 2), b: Btn::Right, n: 1, mods: vec![] }));
        assert_eq!(parse("click+ctrl Row 3"), Ok(Act::Click { t: Target::Name("Row 3".into(), 1), b: Btn::Left, n: 1, mods: vec!["ctrl".into()] }));
        assert_eq!(parse("click 3D Objects"), Ok(Act::Click { t: Target::Name("3D Objects".into(), 1), b: Btn::Left, n: 1, mods: vec![] }));
        assert_eq!(parse("click 2048 game"), Ok(Act::Click { t: Target::Name("2048 game".into(), 1), b: Btn::Left, n: 1, mods: vec![] }));
        assert_eq!(parse("drag 10,20 to 30,40"), Ok(Act::Drag(Target::Point(10.0, 20.0), Target::Point(30.0, 40.0), Btn::Left)));
        assert_eq!(parse("rdrag 10,20 -> 30,40"), Ok(Act::Drag(Target::Point(10.0, 20.0), Target::Point(30.0, 40.0), Btn::Right)));
        assert_eq!(parse("circle 10,20,30,40"), Ok(Act::Circle(Target::Area(10.0, 20.0, 30.0, 40.0))));
        assert_eq!(parse("drag 3 -> \"Trash\""), Ok(Act::Drag(Target::Id(3), Target::Name("Trash".into(), 1), Btn::Left)));
    }

    #[test]
    fn text_actions() {
        assert_eq!(parse("type hello: a, b"), Ok(Act::Type("hello: a, b".into())));
        assert_eq!(parse("type   indented"), Ok(Act::Type("  indented".into())));
        assert_eq!(parse("type a\\nb"), Ok(Act::Type("a\nb".into())));
        assert_eq!(parse("type C:\\new\\folder"), Ok(Act::Type("C:\\new\\folder".into())));
        assert_eq!(parse("fill \"To\": leah@example.com"), Ok(Act::Fill(Target::Name("To".into(), 1), "leah@example.com".into())));
        assert_eq!(parse("fill Subject: Re: hike"), Ok(Act::Fill(Target::Name("Subject".into(), 1), "Re: hike".into())));
        assert_eq!(parse("fill 7: 42"), Ok(Act::Fill(Target::Id(7), "42".into())));
        assert_eq!(parse("run dir C:\\new"), Ok(Act::Run("dir C:\\new".into())));
    }

    #[test]
    fn notes_and_waits() {
        assert_eq!((parse("bug 2: Really the door"), parse("bug 2 gone")), (Ok(Act::Bug("2: Really the door".into())), Ok(Act::Bug("2 gone".into()))));
        assert_eq!((parse("flip"), parse("flip up")), (Ok(Act::Flip(true)), Ok(Act::Flip(false))));
        assert_eq!(parse("note right: Leah: June works"), Ok(Act::Note { place: Place::Right, text: "Leah: June works".into(), tint: "".into() }));
        assert_eq!(parse("note 12: here"), Ok(Act::Note { place: Place::By(Target::Id(12)), text: "here".into(), tint: "".into() }));
        assert_eq!(parse("reply Not over it yet."), Ok(Act::Reply("Not over it yet.".into())));
        assert_eq!(parse("reply: \"Yes: that one\""), Ok(Act::Reply("Yes: that one".into())));
        assert_eq!(parse("note: plain"), Ok(Act::Note { place: Place::Auto, text: "plain".into(), tint: "".into() }));
        assert_eq!(parse("note[green] \"Send\": press this"), Ok(Act::Note { place: Place::By(Target::Name("Send".into(), 1)), text: "press this".into(), tint: "green".into() }));
        assert_eq!(parse("wait 300ms"), Ok(Act::WaitMs(300)));
        assert_eq!(parse("wait until 8s"), Ok(Act::WaitMs(8000)));
        assert_eq!(parse("wait until 2"), Ok(Act::WaitMs(2000)));
        assert_eq!(parse("wait until 1m"), Ok(Act::WaitMs(60_000)));
        assert_eq!(parse("wait until 500"), Ok(Act::WaitMs(500)));
        assert_eq!(parse("wait 2"), Ok(Act::WaitMs(2000)));
        assert_eq!(parse("wait 1.5s"), Ok(Act::WaitMs(1500)));
        assert_eq!(parse("wait gone \"Loading\" 20"), Ok(Act::WaitText { text: "Loading".into(), gone: true, secs: 20.0 }));
        assert!(parse("dance now").is_err());
        assert_eq!(parse("wait change"), Ok(Act::WaitChange { secs: 10.0, area: None, turn: false }));
        assert_eq!(parse("wait turn 20 in 120, 90, 560, 560"), Ok(Act::WaitChange { secs: 20.0, area: Some([120.0, 90.0, 560.0, 560.0]), turn: true }));
        assert_eq!(parse("wait for change in 1,2,3,4 for 5s"), Ok(Act::WaitChange { secs: 5.0, area: Some([1.0, 2.0, 3.0, 4.0]), turn: false }));
        assert!(parse("wait change 5 in the board").is_err());
        assert_eq!(parse("wait \"change\" 3"), Ok(Act::WaitText { text: "change".into(), gone: false, secs: 3.0 }));
    }

    #[test]
    fn games_lessons_and_side_jobs() {
        assert_eq!(parse("hold right 800ms"), Ok(Act::Hold("right".into(), 800)));
        assert_eq!(parse("hold shift+w for 2s"), Ok(Act::Hold("shift+w".into(), 2000)));
        assert_eq!(parse("hold 640,360 1.5s"), Ok(Act::HoldAt(Target::Point(640.0, 360.0), 1500)));
        assert_eq!(parse("hold \"Fire\" 1s"), Ok(Act::HoldAt(Target::Name("Fire".into(), 1), 1000)));
        assert!(parse("hold space").is_err());
        assert!(matches!(parse("reflex click #ff0000 in 1,2,300,400 for 20s"), Ok(Act::Reflex(_))));
        assert!(parse("reflex be quick").is_err());
        assert_eq!(parse("learn chess.com: Use the green Play button: it starts the game."), Ok(Act::Learn { place: "chess.com".into(), text: "Use the green Play button: it starts the game.".into() }));
        assert_eq!(parse("back"), Ok(Act::Back));
        assert_eq!(parse("drop"), Ok(Act::Drop));
        assert_eq!(parse("forget chess play button"), Ok(Act::Forget("chess play button".into())));
    }

    #[test]
    fn long_jobs_and_playing() {
        let key = |k: &str, from, to| Beat { what: What::Key(k.into()), from, to };
        assert_eq!(parse("play w 0-1500; shift+d 200-900, space 400"), Ok(Act::Play(vec![key("w", 0, 1500), key("shift+d", 200, 900), key("space", 400, 470)])));
        assert_eq!(parse("play turn 300,-40 500-900; to 640,360 0; lmb 900-980ms"), Ok(Act::Play(vec![Beat { what: What::Turn(300.0, -40.0), from: 500, to: 900 }, Beat { what: What::To(640.0, 360.0), from: 0, to: 70 }, Beat { what: What::Button(Btn::Left), from: 900, to: 980 }])));
        for bad in ["play", "play some music 0-100", "play w 500-100", "play turn 0-100"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(parse("film 3s"), Ok(Act::Film(3000)));
        assert_eq!(parse("wait until the world has loaded 90"), Ok(Act::WaitUntil { what: "the world has loaded".into(), secs: 90.0 }));
        assert_eq!(parse("wait until the download is at 100% for 20m"), Ok(Act::WaitUntil { what: "the download is at 100%".into(), secs: 1200.0 }));
        assert_eq!(parse("wait until the menu shows"), Ok(Act::WaitUntil { what: "the menu shows".into(), secs: 120.0 }));
        assert_eq!(parse("wait until \"Ready\" 20"), Ok(Act::WaitText { text: "Ready".into(), gone: false, secs: 20.0 }));
        assert!(matches!(parse("maybe click \"Accept all\""), Ok(Act::Maybe(a, _)) if matches!(*a, Act::Click { .. })));
        assert!(parse("maybe done").is_err());
        let v = Lines::split("repeat 5 until \"The end\" <<END\nclick \"Next\"\nwait change\nEND\ntick 1, 2");
        assert_eq!(parse(&v[0]), Ok(Act::Repeat { n: 5, until: Some("The end".into()), lines: vec!["click \"Next\"".into(), "wait change".into()] }));
        assert_eq!(parse(&v[1]), Ok(Act::Tick(vec![1, 2])));
        assert_eq!(parse("repeat 3 key down"), Ok(Act::Repeat { n: 3, until: None, lines: vec!["key down".into()] }));
        assert!(parse("repeat 3 dance").is_err() && parse("repeat 3").is_err());
        assert_eq!(parse("bug: The jump sticks"), Ok(Act::Bug("The jump sticks".into())));
    }

    #[test]
    fn heredoc() {
        let v = Lines::split("open notepad\ntype <<END\nline 1\n  line 2\nEND\nkey ctrl+s");
        assert_eq!(v, vec!["open notepad", "type line 1\n  line 2", "key ctrl+s"]);
    }

    /// Whatever way the arguments are chopped up, the streamed lines must equal the final script.
    #[test]
    fn tap_matches_whole_script() {
        let script = "say Writing “it”\nopen notepad\ntype caf\u{e9} \"quoted\" \\\\ tab\t\u{1f600} end\ntype <<END\na\n  b\nEND\nkey ctrl+s";
        for key in ["{\"script\":", "{\"view\":\"list\",\"script\": "] {
            for esc in [false, true] {
                let mut body = serde_json::to_string(script).unwrap();
                if esc {
                    body = body.replace('\u{1f600}', "\\ud83d\\ude00").replace('\u{e9}', "\\u00e9");
                }
                let json = format!("{key}{body}}}");
                let chars: Vec<char> = json.chars().collect();
                for size in [1, 2, 3, 5, 7, 11, 400] {
                    let mut t = Tap::default();
                    let mut got = vec![];
                    for c in chars.chunks(size) {
                        got.extend(t.push(&c.iter().collect::<String>()));
                    }
                    assert_eq!(got, Lines::split(script), "chunk {size} esc {esc}");
                }
            }
        }
    }
}
