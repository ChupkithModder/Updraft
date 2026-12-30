use crate::capture::{Capture, Frame};
use crate::input::{self, Btn};
use crate::script::*;
use crate::ui::{Hud, Ui};
use crate::uia::*;
use crate::util::*;
use crate::motion::Land;
use crate::spot::{Ink, SHOWN};
use crate::{apps, config, games, job, judge, lessons, play, playtest, reflex};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::*;
use std::sync::mpsc::*;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::System::Com::*;
#[cfg(target_os = "linux")]
use crate::uia::Win as HWND;

pub static STOP: AtomicBool = AtomicBool::new(false);
/// True while the built-in assistant is on a task; keeps the indicator up between tool calls.
pub static TASK: AtomicBool = AtomicBool::new(false);
/// The script already told the user it is finished; Claude is only signing off.
pub static EARLY: AtomicBool = AtomicBool::new(false);
/// Set once Claude has said something to the person in the current task.
pub static SPOKE: AtomicBool = AtomicBool::new(false);
/// Set while a task is being cut short only because the person said something new.
pub static HEARD: AtomicBool = AtomicBool::new(false);
/// Cards left during the current task.
pub static CARDS: AtomicU64 = AtomicU64::new(0);

/// The job a side request interrupted, to go back to afterwards.
pub static MAIN: Mutex<Option<String>> = Mutex::new(None);
/// Lines of the current request that did something on the PC.
pub static HANDS: AtomicU64 = AtomicU64::new(0);
/// Claude is looking back on a finished job, out of sight. It must not touch anything then.
pub static REVIEW: AtomicBool = AtomicBool::new(false);
/// Lessons written down during the current job.
pub static LEARNED: AtomicU64 = AtomicU64::new(0);
/// What did not go to plan in the current job.
pub static TROUBLE: Mutex<Vec<String>> = Mutex::new(vec![]);

/// The person has said something while Claude is at work. It reaches Claude along with the next result, so whatever
/// is running comes to an end now: waits are cut short, and the rest of the script is left out.
pub static SAID: AtomicBool = AtomicBool::new(false);
/// What the job is, in the person's words.
pub static JOB: Mutex<String> = Mutex::new(String::new());

/// Allow or No is on screen, and what the person said to it instead of clicking.
pub static ASKING: AtomicBool = AtomicBool::new(false);
pub static SPOKEN: Mutex<Option<bool>> = Mutex::new(None);

/// Things that are done with a click when they look different: nothing else is going to happen.
fn is_toggle(kind: &str) -> bool {
    matches!(kind, "checkbox" | "radio" | "edit" | "spin" | "slider")
}

/// Something has to end right now: the job itself, or just what is running.
/// The question on screen is about a shell command. Only a click may allow one: a "yeah" in the room must not.
pub static COMMAND_ASKED: AtomicBool = AtomicBool::new(false);

/// What fits on a card. A longer command is not run, since nobody could see what they were allowing.
const SHOWN_CHARS: usize = 1000;
const SHOWN_LINES: usize = 20;

/// A command as it goes on the card: every character in sight, and nothing read as markup.
fn on_card(cmd: &str) -> Result<String, String> {
    if cmd.chars().count() > SHOWN_CHARS || cmd.trim().lines().count() > SHOWN_LINES {
        return Err(format!("this command is too long to show the user, who has to allow it. Split it into commands of at most {SHOWN_LINES} lines and {SHOWN_CHARS} characters"));
    }
    let hidden = |c: char| (c.is_control() && c != '\n' && c != '\t') || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
    let seen: String = cmd.trim().chars().map(|c| if hidden(c) { '\u{fffd}' } else if c == '`' { '\u{2cb}' } else { c }).collect();
    Ok(seen.lines().map(|l| format!("$ {}", l.replace("**", "*\u{200a}*"))).collect::<Vec<_>>().join("\n"))
}

fn cut() -> bool {
    STOP.load(Ordering::SeqCst) || SAID.load(Ordering::SeqCst)
}

fn trouble(what: String) {
    if TASK.load(Ordering::SeqCst) {
        let mut t = TROUBLE.lock().unwrap();
        if t.len() < 8 && !t.contains(&what) {
            t.push(what);
        }
    }
}

pub enum Req {
    Act { script: String, view: String, brain: bool, reply: Sender<Value> },
    Look { region: Option<[f32; 4]>, reply: Sender<Value> },
    /// Screen state sent along with a new task, so the first answer can already act.
    Context { reply: Sender<Value> },
    /// A request is on its way: have everything awake by the time it is here.
    Warm,
    Line(String),
    StreamStart,
    /// Forget which window the last task was working in.
    Fresh,
    /// The window of the job in progress is the one to return to later.
    Mark,
    /// Is the front window another one than that?
    Away { reply: Sender<Value> },
    StreamReset,
    /// Answered once everything before it has ended.
    Sync { reply: Sender<Value> },
}

#[derive(Clone)]
pub struct Engine {
    pub tx: Sender<Req>,
}

impl Engine {
    pub fn ask(&self, f: impl FnOnce(Sender<Value>) -> Req) -> Value {
        let (a, b) = channel();
        if self.tx.send(f(a)).is_err() {
            return json!({"error": "engine stopped"});
        }
        b.recv().unwrap_or(json!({"error": "engine stopped"}))
    }
}

/// A PowerShell that stays open, so a command costs milliseconds instead of a process start.
struct Shell {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<String>,
}

#[cfg(windows)]
impl Shell {
    fn new() -> std::io::Result<Self> {
        use std::os::windows::process::CommandExt;
        let mut child = Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "-"])
            .current_dir(std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        let so = child.stdout.take().unwrap();
        let (tx, out) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(so).lines() {
                let Ok(l) = l else { break };
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        writeln!(stdin, "[Console]::OutputEncoding=[Text.Encoding]::UTF8;$ProgressPreference='SilentlyContinue'")?;
        stdin.flush()?;
        Ok(Self { child, stdin, out })
    }
}

#[cfg(target_os = "linux")]
impl Shell {
    fn new() -> std::io::Result<Self> {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("bash")
            .args(["--noprofile", "--norc"])
            .current_dir(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Its own group, so that a command cut off takes its children with it.
            .process_group(0)
            .spawn()?;
        let stdin = child.stdin.take().unwrap();
        let so = child.stdout.take().unwrap();
        let (tx, out) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(so).lines() {
                let Ok(l) = l else { break };
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, stdin, out })
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Exec {
    cap: Arc<Capture>,
    ui: Ui,
    uia: Uia,
    last: Vec<Elem>,
    shell: Option<Shell>,
    live: bool,
    touched: Instant,
    cursor: Option<(f32, f32)>,
    /// Lines already run from a tool call that was still being written.
    ran: Vec<(String, Result<Option<String>, String>)>,
    /// When the last action that an app may still be reacting to finished.
    poked: Option<Instant>,
    /// The window this task is working in.
    home: Option<(HWND, u32)>,
    ran_at: Option<Instant>,
    /// Window and title of the job a side request interrupted.
    main: Option<(HWND, String)>,
    /// Addresses opened for the current request.
    opened: Vec<String>,
    /// The screen just before the last click, to see what it changed.
    before: Option<Frame>,
    /// Something worth telling Claude about the last label it used.
    hint: Option<String>,
    /// When the effect of the last action had been waited for.
    landed: Option<Instant>,
    /// How long a label may take to show up, when that is not the usual.
    patience: Option<u64>,
    /// The last `say`.
    saying: String,
    /// What was clicked last is a box to tick or the like, and which window was in front then.
    toggle: bool,
    /// A page was just asked for anew. It comes in pieces, with short pauses in between.
    anew: bool,
    front_was: Option<HWND>,
    /// Pictures of what has just happened, with their times.
    film: Vec<(f32, Frame)>,
    ink: Option<(Instant, std::sync::Arc<Ink>)>,
    /// The small Claude that watches for things to be finished.
    judge: Option<judge::Judge>,
    /// The game being played, to notice when it goes away by itself.
    game: Option<(HWND, String)>,
    /// The last scripts and how the screen looked after them, to notice going round in circles.
    trail: Vec<(String, Vec<u8>)>,
    /// The browser whose page has been read before. Until somebody asks, one shares nothing of what is on a page.
    read: Option<u32>,
}

pub const SHOT_W: f32 = 1280.0;

pub fn start(cap: Arc<Capture>, ui: Ui) -> Engine {
    let (tx, rx) = channel::<Req>();
    std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || {
            #[cfg(windows)]
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            std::thread::spawn(|| {
                #[cfg(windows)]
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                apps::build_index();
            });
            let uia = match Uia::new() {
                Ok(u) => u,
                Err(e) => {
                    log(format!("ui automation unavailable: {e}"));
                    return;
                }
            };
            let mut x = Exec {
                cap, ui, uia, last: vec![], shell: Shell::new().ok(), live: false, touched: Instant::now(), cursor: None, ran: vec![], poked: None, home: None, ran_at: None, main: None, opened: vec![], before: None, hint: None,
                landed: None, patience: None, saying: String::new(), toggle: false, anew: false, front_was: None, film: vec![], ink: None, judge: None, game: None, trail: vec![], read: None,
            };
            loop {
                match rx.recv_timeout(Duration::from_millis(400)) {
                    Ok(r) => x.handle(r),
                    Err(RecvTimeoutError::Timeout) => {
                        if x.live && !TASK.load(Ordering::SeqCst) && x.touched.elapsed().as_secs() >= 12 {
                            x.sleep();
                        }
                        if x.judge.as_ref().is_some_and(|j| j.used.elapsed().as_secs() > 240) {
                            x.judge = None;
                        }
                    }
                    Err(_) => break,
                }
            }
        })
        .unwrap();
    Engine { tx }
}

type Out = Result<Option<String>, String>;

impl Exec {
    fn scale(&self) -> f32 {
        (self.cap.gpu.w as f32 / SHOT_W).max(1.0)
    }
    fn wake(&mut self) {
        input::alert();
        if !self.live {
            self.live = true;
            self.cap.acquire();
        }
        self.touched = Instant::now();
    }
    fn sleep(&mut self) {
        self.live = false;
        self.cap.release();
        self.cursor = None;
        self.ui.rest();
    }

    fn handle(&mut self, r: Req) {
        self.touched = Instant::now();
        match r {
            Req::Warm => {
                self.wake();
                // The first look into a program takes much longer than the ones after it.
                self.uia.snapshot(40);
            }
            Req::StreamReset => {
                self.ran.clear();
                self.ran_at = None;
                self.opened.clear();
                self.trail.clear();
            }
            Req::Fresh => self.home = None,
            Req::Mark => {
                let h = self.home.map(|h| h.0).filter(|h| !title_of(*h).is_empty()).unwrap_or_else(front);
                self.main = Some((h, title_of(h)));
            }
            Req::Away { reply } => {
                let away = self.main.as_ref().is_some_and(|(h, t)| front() != *h || (apps::is_browser(*h) && alike(&title_of(*h), t) < 0.5));
                let _ = reply.send(json!(away));
            }
            Req::Sync { reply } => {
                let _ = reply.send(Value::Null);
            }
            Req::StreamStart => {
                self.ran.clear();
                self.ran_at = Some(Instant::now());
            }
            Req::Line(l) => {
                if REVIEW.load(Ordering::SeqCst) || self.ran.last().map(|x| x.1.is_err()).unwrap_or(false) || cut() {
                    return;
                }
                self.wake();
                let r = self.line(&l);
                self.ran.push((l, r));
            }
            Req::Act { brain: true, reply, .. } if REVIEW.load(Ordering::SeqCst) => {
                let _ = reply.send(json!({ "text": "Nothing was run: this is a review, answer in words only." }));
            }
            Req::Act { script, view, brain, reply } => {
                self.wake();
                if !brain && !TASK.load(Ordering::SeqCst) {
                    self.ui.hud(Hud::Working("Working".into()));
                }
                let v = self.act(&script, &view, brain);
                let _ = reply.send(v);
            }
            Req::Look { region, reply } => {
                self.wake();
                if !TASK.load(Ordering::SeqCst) {
                    self.ui.hud(Hud::Working("Looking".into()));
                }
                if TASK.load(Ordering::SeqCst) {
                    let _ = self.go_home();
                } else {
                    self.home = None;
                }
                let v = match region {
                    Some(r) => self.zoom(r),
                    None => self.state(true, true, String::new()),
                };
                let _ = reply.send(v);
            }
            Req::Context { reply } => {
                self.wake();
                self.cap.wait_ready(900);
                self.home = None;
                let v = self.state(true, true, String::new());
                let _ = reply.send(v);
            }
        }
        self.touched = Instant::now();
    }

    fn act(&mut self, script: &str, view: &str, brain: bool) -> Value {
        let t = self.ran_at.take().unwrap_or_else(Instant::now);
        let lines = Lines::split(script);
        let mut done = if brain { std::mem::take(&mut self.ran) } else { vec![] };
        if done.len() > lines.len() || done.iter().zip(&lines).any(|(a, b)| a.0 != *b) {
            // Never run anything twice: say what already happened and let Claude carry on from there.
            log("streamed lines differ from the final script");
            let ran: Vec<String> = done.iter().map(|d| d.0.clone()).collect();
            return self.state(true, false, format!("Only these lines ran; continue from here without repeating them:\n{}", ran.join("\n")));
        }
        let mut notes: Vec<String> = vec![];
        let mut ok = 0;
        let mut fail = None;
        let mut left = None;
        for (i, l) in lines.iter().enumerate() {
            let r = if i < done.len() {
                std::mem::replace(&mut done[i].1, Ok(None))
            } else if STOP.load(Ordering::SeqCst) {
                Err("stopped".into())
            } else if brain && SAID.load(Ordering::SeqCst) {
                left = Some(i);
                break;
            } else {
                self.line(l)
            };
            match r {
                Ok(n) => {
                    ok += 1;
                    if let Some(n) = n {
                        notes.push(format!("[{}] {n}", i + 1));
                    }
                }
                Err(e) if e == "stopped" && SAID.load(Ordering::SeqCst) && !STOP.load(Ordering::SeqCst) => {
                    left = Some(i);
                    break;
                }
                Err(e) => {
                    fail = Some(format!("line {} `{}`: {e}", i + 1, clip(l, 70)));
                    break;
                }
            }
        }
        if STOP.load(Ordering::SeqCst) {
            if !brain {
                STOP.store(false, Ordering::SeqCst);
            }
            if HEARD.load(Ordering::SeqCst) {
                return json!({"text": "The user is saying something. It follows.", "stopped": true});
            }
            return json!({"text": "The user pressed Stop. Do not continue this task or retry; wait for them.", "stopped": true});
        }
        let ms = t.elapsed().as_millis();
        let mut head = match &fail {
            None => format!("done {ok}/{} in {ms}ms", lines.len()),
            Some(f) => format!("FAILED after {ok}/{} in {ms}ms. {f}\nLines after that did not run.", lines.len()),
        };
        for n in &notes {
            head.push('\n');
            head.push_str(n);
        }
        if brain {
            job::did(&lines[..left.unwrap_or(lines.len())].join("\n"), &format!("{} {}", if fail.is_some() { &head } else { "worked." }, notes.join(" ")));
        }
        if brain && EARLY.load(Ordering::SeqCst) {
            return json!({ "text": format!("{head}\nThe user has been told. Reply with just: ok") });
        }
        if brain && SAID.load(Ordering::SeqCst) {
            // Where to come back to, in case what they want leads somewhere else.
            if self.main.is_none() {
                let h = front();
                self.main = Some((h, title_of(h)));
            }
            head.push_str("\nThe user has just said something; it follows.");
            if let Some(i) = left {
                head.push_str(&format!(" Not run any more, from line {}: {}", i + 1, clip(&lines[i..].join(" ; "), 300)));
            }
            return self.state(true, false, head);
        }
        let quiet = lines.iter().all(|l| matches!(parse(l), Ok(Act::Say(_) | Act::Reply(_) | Act::Note { .. } | Act::Circle(_) | Act::Point(..) | Act::Clear | Act::Run(_) | Act::Read | Act::Learn { .. } | Act::Forget(_) | Act::Drop | Act::Plan(_) | Act::Tick(_) | Act::Jot(_) | Act::Bug(_))));
        if view == "none" || (quiet && fail.is_none() && view.is_empty() && !lines.is_empty()) {
            return json!({ "text": head });
        }
        let head = match self.go_home() {
            Ok(()) => head,
            Err(e) => format!("{head}\n{e}"),
        };
        // Apps answer a click a moment later. Looking too soon shows the old screen, and Claude then clicks again.
        if self.landed.take().is_none_or(|t| t.elapsed().as_millis() > 200) {
            let game = self.gaming();
            if self.poked.is_some() {
                self.land(if game { 260 } else { 450 }, if game { 500 } else { 1100 });
            } else if !game {
                self.watch();
                self.cap.settle(60, 300, &STOP);
            }
        }
        self.poked = None;
        let round = self.circles(&lines);
        self.state(view != "list", false, if let Some(r) = round { format!("{head}\n{r}") } else { head })
    }

    /// The same script again, or a screen that stays the same: say so before it goes on for ever.
    fn circles(&mut self, lines: &[String]) -> Option<String> {
        if !lines.iter().any(|l| matches!(parse(l), Ok(Act::Click { .. } | Act::Key(_) | Act::Type(_) | Act::Fill(..) | Act::Drag(..)))) {
            return None;
        }
        let what = lines.iter().filter(|l| !l.starts_with("say ") && !l.starts_with("tick ")).cloned().collect::<Vec<_>>().join("\n");
        let look = self.cap.dots();
        let same = |a: &[u8], b: &[u8]| a.len() == b.len() && !a.is_empty() && a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 14).count() * 400 < a.len();
        self.trail.push((what.clone(), look.clone()));
        let n = self.trail.len();
        let still = self.trail.iter().rev().take_while(|t| same(&t.1, &look)).count();
        let again = self.trail.iter().rev().take_while(|t| t.0 == what).count();
        if n > 8 {
            self.trail.remove(0);
        }
        if still >= 3 {
            return Some(format!("The screen looks the same after each of your last {still} scripts: what you are trying has no effect. Do something different."));
        }
        (again >= 4 && again % 4 == 0).then(|| format!("That was the same script {again} times in a row. If this is meant to go on, use `repeat`; if not, do something different."))
    }

    fn feel(&mut self) -> play::Feel {
        if self.gaming() { play::Feel::Game } else { play::Feel::Desk }
    }

    /// Is the window in front a game? Those need longer presses, and never sit still.
    fn gaming(&mut self) -> bool {
        let h = front();
        if self.game.as_ref().is_some_and(|g| g.0 == h) {
            return true;
        }
        let yes = games::is_game(h);
        if yes {
            self.game = Some((h, title_of(h)));
        }
        yes
    }

    /// Have the screen watched where it matters: in the window in front.
    fn watch(&self) {
        let h = front();
        let f = frame_of(h);
        self.cap.watch(Some(f));
        self.cap.tabs(apps::is_browser(h).then(|| Rect::new(f.x + 10.0, f.y + 4.0, f.w - 160.0, 38.0 * dpi_of(h))));
    }

    /// Wait until the last action has shown its effect and that is over: `patience` ms for it to begin, `most` ms for
    /// it to end. What moves by itself does not count, and a page that is loading gets the time it needs.
    fn land(&mut self, patience: u64, most: u64) -> Land {
        self.land_as(patience, most, 2200)
    }

    fn land_as(&mut self, patience: u64, most: u64, spin: u64) -> Land {
        let (t, begun) = (self.poked.unwrap_or_else(Instant::now), Instant::now());
        let (game, toggle, was) = (self.gaming(), std::mem::take(&mut self.toggle), self.front_was.take());
        let anew = std::mem::take(&mut self.anew);
        let quiet = if !apps::is_browser(front()) { 100 } else if anew { 360 } else { 130 };
        let mut l = self.cap.landing(t.elapsed().as_millis() as u64, |l| (l.patience, l.most, l.spin, l.quiet, l.toggle, l.game, l.page) = (patience, most, spin, quiet, toggle, game, anew));
        let mut watched: Option<Instant> = None;
        let mut waited = false;
        let out = loop {
            if cut() {
                break Land::Cut;
            }
            // What was clicked may have opened another window, which is an answer whatever is in it.
            if watched.is_none_or(|w| w.elapsed().as_millis() > 60) {
                watched = Some(Instant::now());
                self.watch();
                if l.hit.is_none() && was.is_some_and(|w| w != front()) {
                    l.hit = Some(self.cap.now_ms() + 90);
                }
            }
            if let Some(o) = self.cap.step(&mut l) {
                break o;
            }
            waited |= l.loading(self.cap.now_ms());
            std::thread::sleep(Duration::from_millis(5));
        };
        let ms = begun.elapsed().as_millis();
        self.cap.landed(t.elapsed().as_millis() as u64, out);
        if TASK.load(Ordering::SeqCst) || ms > 1500 {
            log(format!("landed in {ms} ms: {out:?}{}", if waited { ", was loading" } else { "" }));
        }
        self.landed = Some(Instant::now());
        self.poked = None;
        out
    }

    /// Describe the screen: elements with ids and, unless told not to, a picture.
    fn state(&mut self, image: bool, others: bool, head: String) -> Value {
        let k = self.scale();
        let began = Instant::now();
        let mut listed = 0;
        let film = std::mem::take(&mut self.film);
        let image = image || !film.is_empty();
        let game = self.gaming();
        let (shot, els) = std::thread::scope(|s| {
            let (cap, film) = (&self.cap, &film);
            let j = image.then(|| {
                s.spawn(move || {
                    let f = cap.grab().ok()?;
                    let f = f.resized((f.w as f32 / k).round() as u32, (f.h as f32 / k).round() as u32);
                    let (w, h) = (f.w, f.h);
                    Some((w, h, if film.is_empty() { f.jpeg(78) } else { f.above(&film.iter().map(|x| &x.1).collect::<Vec<_>>()).jpeg(74) }))
                })
            });
            // Games share nothing about what is in them; asking only costs time.
            let els = if game { vec![] } else { self.uia.snapshot_awake(110) };
            listed = began.elapsed().as_millis();
            (j.and_then(|j| j.join().ok().flatten()), els)
        });
        if TASK.load(Ordering::SeqCst) {
            log(format!("looked in {} ms (list {listed} ms, {} elements)", began.elapsed().as_millis(), els.len()));
        }
        self.last = els;
        let h = front();
        if !game && apps::is_browser(h) {
            self.read = Some(pid_of(h));
        }
        let mut t = head;
        if !t.is_empty() {
            t.push('\n');
        }
        if let Some((_, name)) = self.game.clone().filter(|(g, _)| !exists(*g)) {
            t.push_str(&format!("The window of \"{}\" is gone. If you did not close it, it crashed or quit by itself.\n", clip(&name, 60)));
            self.game = None;
        }
        t.push_str(&format!("front window: \"{}\" ({}){}", clip(&title_of(h), 80), exe_of(h), if hung(h) { ", not responding right now" } else { "" }));
        if self.wandered().is_some() {
            t.push_str("\nThe user opened this window themselves and is using it. Leave it alone.");
        } else {
            self.settle_home();
        }
        let address = self.last.iter().find(|e| matches!(e.kind, "edit" | "combo") && e.name.to_lowercase().contains("address")).map(|e| e.value.clone()).unwrap_or_default();
        if let Some(l) = lessons::brief(&format!("{} {} {address}", title_of(h), exe_of(h).trim_end_matches(".exe")), TASK.load(Ordering::SeqCst)) {
            t.push('\n');
            t.push_str(&l);
        }
        if others {
            let list: Vec<String> = apps::all_windows().into_iter().filter(|w| w.0 != h).take(12).map(|w| format!("\"{}\" ({})", clip(&w.1, 40), w.2)).collect();
            if !list.is_empty() {
                t.push_str(&format!("\nother windows: {}", list.join(", ")));
            }
        }
        let notes = SHOWN.lock().unwrap().clone();
        if !notes.is_empty() {
            let at = |r: &Rect| format!("{:.0},{:.0} to {:.0},{:.0}", r.x / k, r.y / k, r.right() / k, r.bottom() / k);
            t.push_str(&format!("\nyour notes on screen, which the picture leaves out: {}", notes.iter().map(|(s, r)| format!("\"{}\" at {}", clip(s, 30), at(r))).collect::<Vec<_>>().join("; ")));
        }
        if self.last.is_empty() {
            t.push_str(if game { "\na game, so no list of elements; use screenshot coordinates or \"visible text\"" } else { "\nno readable elements; use screenshot coordinates or \"visible text\"" });
        }
        for e in &self.last {
            let c = (e.rect.cx() / k, e.rect.cy() / k);
            t.push_str(&format!("\n{} {} \"{}\" {:.0},{:.0}", e.id, e.kind, clip(&e.name, if e.kind == "text" { 90 } else { 60 }), c.0, c.1));
            if !e.value.is_empty() && e.value != e.name && matches!(e.kind, "edit" | "combo" | "doc" | "slider" | "spin") {
                t.push_str(&format!(" =\"{}\"", clip(&e.value, 80)));
            }
            if !e.state.is_empty() {
                t.push_str(&format!(" {}", e.state));
            }
            if e.focused {
                t.push_str(" focused");
            }
            if !e.enabled {
                t.push_str(" disabled");
            }
        }
        let mut v = json!({ "text": t });
        if let Some((w, h, j)) = shot {
            use base64::Engine as _;
            v["image"] = json!(base64::engine::general_purpose::STANDARD.encode(j));
            v["size"] = json!([w, h]);
        }
        v
    }

    fn zoom(&mut self, r: [f32; 4]) -> Value {
        use base64::Engine as _;
        let k = self.scale();
        match self.cap.region((r[0] * k) as u32, (r[1] * k) as u32, (r[2] * k) as u32, (r[3] * k) as u32) {
            Ok(f) => json!({
                "text": format!("region {},{} {}x{} at full resolution ({}x{}). Coordinates for actions are still those of the full screenshot. Main colours: {}", r[0], r[1], r[2], r[3], f.w, f.h, reflex::palette(&f)),
                "image": base64::engine::general_purpose::STANDARD.encode(f.jpeg(86))
            }),
            Err(e) => json!({ "error": e.to_string() }),
        }
    }

    fn glide(&mut self, x: f32, y: f32) {
        let from = self.cursor.unwrap_or_else(|| (self.cap.gpu.w as f32 / 2.0, self.cap.gpu.h as f32 * 0.09));
        let dist = ((x - from.0).powi(2) + (y - from.1).powi(2)).sqrt();
        let ms = ((48.0 + dist * 0.055).clamp(50.0, 165.0) * config::pace()) as u64;
        self.ui.cursor_to(x, y, ms);
        self.cursor = Some((x, y));
        // The picture for `wait change` costs nothing here: the pointer is still on its way.
        let t = Instant::now();
        self.before = self.cap.grab().ok();
        std::thread::sleep(Duration::from_millis(ms).saturating_sub(t.elapsed()));
    }

    /// Turn a target into a place on screen, waiting for labels that have not appeared yet.
    fn resolve(&mut self, t: &Target, typing: bool) -> Result<Rect, String> {
        let k = self.scale();
        match t {
            Target::Point(_, y) if *y * k > self.cap.gpu.h as f32 + 2.0 => Err("that spot is below the screen: the row of small pictures under the screenshot shows the past and cannot be clicked".into()),
            Target::Point(x, y) => Ok(Rect::new(x * k - 1.0, y * k - 1.0, 2.0, 2.0)),
            Target::Area(x, y, w, h) => Ok(Rect::new(x * k, y * k, w * k, h * k)),
            Target::Id(n) => {
                let e = self.last.iter().find(|e| e.id == *n).cloned().ok_or(format!("no element {n} in the last list"))?;
                if let Some(r) = self.uia.locate(&e) {
                    return Ok(r);
                }
                if e.name.is_empty() {
                    return Err(format!("element {n} is gone"));
                }
                self.named(&e.name, typing, 1, 1500)
            }
            Target::Name(n, nth) => self.named(n, typing, *nth, 4000),
        }
    }

    fn named(&mut self, name: &str, typing: bool, nth: usize, patience: u64) -> Result<Rect, String> {
        let game = self.gaming();
        // Programs that draw everything themselves never come up with more names, so only the picture can help.
        let bare = !game && self.last.len() < 8 && !apps::is_browser(front());
        let patience = self.patience.unwrap_or(if bare { patience.min(1500) } else { patience });
        self.first_read();
        let t = Instant::now();
        let mut next_ocr = 350u128;
        let mut next_reveal = 120u128;
        loop {
            if cut() {
                return Err("stopped".into());
            }
            // In a game only the picture can be searched.
            if game {
                next_ocr = next_ocr.min(t.elapsed().as_millis());
            }
            let mut fit = if game { vec![] } else { self.uia.find_all(name, typing, nth) };
            if fit.is_empty() && nth > 1 && !game && t.elapsed().as_millis() > 400 {
                // "The second one", when a label and its field share the name: there is only one that can be meant.
                fit = self.uia.find_all(name, typing, 1);
                fit.truncate(if fit.len() == 1 { 1 } else { 0 });
            }
            let mut fit = fit.into_iter();
            if let Some(e) = fit.next() {
                // Taking the first of several without a word is how the wrong "Play" gets clicked again and again.
                let k = self.scale();
                let at = |e: &Elem| format!("{} at {:.0},{:.0}", e.kind, e.rect.cx() / k, e.rect.cy() / k);
                let more: Vec<String> = fit.filter(|o| !o.rect.overlaps(&e.rect)).take(4).map(|o| at(&o)).collect();
                self.hint = (!more.is_empty()).then(|| format!("\"{}\" fits several things. Used the {}. If you meant another: {}", clip(name, 30), at(&e), more.join(", ")));
                // Menus slide in; clicking a moving target misses.
                let mut r = e.rect;
                self.toggle = is_toggle(e.kind);
                if self.cap.still_for() < 70 {
                    for _ in 0..12 {
                        std::thread::sleep(Duration::from_millis(16));
                        match self.uia.locate(&e) {
                            Some(n) if (n.x - r.x).abs() + (n.y - r.y).abs() < 1.5 => break,
                            Some(n) => r = n,
                            None => break,
                        }
                    }
                }
                return Ok(r);
            }
            if !game && t.elapsed().as_millis() >= next_reveal {
                next_reveal = t.elapsed().as_millis() + 900;
                if self.uia.reveal(name, typing) {
                    self.cap.settle(60, 500, &STOP);
                    continue;
                }
            }
            if t.elapsed().as_millis() >= next_ocr {
                if let Ok(f) = self.cap.grab() {
                    if let Some(r) = ocr_find(&f, name, nth) {
                        return Ok(r);
                    }
                }
                next_ocr = t.elapsed().as_millis() + 450;
            }
            let e = t.elapsed().as_millis() as u64;
            if e > patience || (e > 2400 && self.cap.still_for() > 2000) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if game {
            let seen: Vec<String> = self.cap.grab().map(|f| ocr(&f)).unwrap_or_default().into_iter().take(16).map(|l| format!("\"{}\"", clip(&l.0, 28))).collect();
            return Err(format!("\"{name}\" is not on screen. Readable: {}", seen.join(", ")));
        }
        let near: Vec<String> = self.uia.snapshot(60).iter().filter(|e| e.kind != "text" && !e.name.is_empty()).take(14).map(|e| format!("\"{}\"", clip(&e.name, 28))).collect();
        Err(format!("\"{name}\" is not on screen. Visible: {}", near.join(", ")))
    }

    fn mods(m: &[String]) -> Vec<input::Key> {
        m.iter().filter_map(|x| input::key_code(x)).collect()
    }

    /// The front window should own the spot about to be clicked; another app may be lying over it.
    #[cfg(target_os = "linux")]
    fn uncover(&self, x: f32, y: f32) -> Result<(), String> {
        let f = front();
        if !frame_of(f).has(x, y) {
            return Ok(());
        }
        if covering(f, x, y).is_some() {
            apps::raise(f);
            std::thread::sleep(Duration::from_millis(60));
            if let Some(h) = covering(f, x, y) {
                return Err(format!("\"{}\" covers that spot", clip(&title_of(h), 40)));
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    fn uncover(&self, x: f32, y: f32) -> Result<(), String> {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let f = front();
        if !frame_of(f).has(x, y) {
            return Ok(());
        }
        // Walk the windows from the top. Asking Windows what is at this point would only find our own cursor.
        let over = || {
            let top = apps::all_windows().into_iter().map(|w| w.0).find(|h| {
                let ex = WINDOW_EX_STYLE(unsafe { GetWindowLongW(*h, GWL_EXSTYLE) } as u32);
                // Recorders and game bars lay see-through windows over everything; clicks pass through those.
                let ghost = ex.contains(WS_EX_TRANSPARENT) || ex.contains(WS_EX_NOACTIVATE) || ex.contains(WS_EX_LAYERED | WS_EX_TOOLWINDOW);
                !ghost && frame_of(*h).has(x, y)
            })?;
            (top != f && pid_of(top) != pid_of(f)).then_some(top)
        };
        if over().is_some() {
            unsafe {
                let _ = BringWindowToTop(f);
                let _ = SetWindowPos(f, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
            std::thread::sleep(Duration::from_millis(60));
            if let Some(h) = over() {
                return Err(format!("\"{}\" covers that spot", clip(&title_of(h), 40)));
            }
        }
        Ok(())
    }

    /// What is at a spot Claude named by its coordinates, so that a note beside it does not cover its other end.
    fn thing(&self, near: Rect) -> Rect {
        if near.w > 4.0 || near.h > 4.0 {
            return near;
        }
        let most = self.cap.gpu.w as f32 * 0.3;
        self.last.iter().map(|e| e.rect).filter(|r| r.has(near.cx(), near.cy()) && r.w < most && r.h < 200.0).min_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h))).unwrap_or(near)
    }

    /// Where on the screen there is text. Several notes in a row share one look.
    fn ink(&mut self) -> std::sync::Arc<Ink> {
        if let Some((_, i)) = self.ink.as_ref().filter(|i| i.0.elapsed().as_millis() < 500) {
            return i.clone();
        }
        let i = std::sync::Arc::new(self.cap.grab().map(|f| Ink::of(&f.bgra, f.w as usize, f.h as usize)).unwrap_or_default());
        self.ink = Some((Instant::now(), i.clone()));
        i
    }

    /// The button that leads to the next or previous video in TikTok, YouTube Shorts and the like.
    /// Before something is looked up by name in a browser nobody has asked anything yet: give it the moment it needs.
    fn first_read(&mut self) {
        let h = front();
        if apps::is_browser(h) && self.read != Some(pid_of(h)) {
            self.uia.snapshot_awake(110);
            self.read = Some(pid_of(h));
        }
    }

    fn flipper(&mut self, down: bool) -> Option<Rect> {
        let names: &[&str] = if down { &["go to next video", "next video", "navigate to next reel", "next reel"] } else { &["go to previous video", "previous video", "navigate to previous reel", "previous reel"] };
        if !apps::is_browser(front()) {
            return None;
        }
        self.first_read();
        let fits = |e: &&Elem| e.kind == "button" && names.contains(&e.name.to_lowercase().as_str());
        // Where it was a moment ago is the quickest to check.
        if let Some(r) = self.last.iter().find(fits).and_then(|e| self.uia.locate(e)) {
            return Some(r);
        }
        self.uia.snapshot(110).iter().find(fits).map(|e| e.rect)
    }

    fn press(&mut self, r: Rect, b: Btn, n: u32, mods: &[String]) -> Result<(), String> {
        let (x, y) = (r.cx().clamp(0.0, self.cap.gpu.w as f32 - 1.0), r.cy().clamp(0.0, self.cap.gpu.h as f32 - 1.0));
        self.glide(x, y);
        input::yield_to_user(&STOP);
        if STOP.load(Ordering::SeqCst) {
            return Err("stopped".into());
        }
        self.uncover(x, y)?;
        let feel = self.feel();
        self.cap.touch(r);
        self.cap.begin();
        self.front_was = Some(front());
        self.ui.cursor_click();
        if !input::click(x, y, b, n, &Self::mods(mods), feel) {
            return Err("Windows refused the click (is an administrator window in front?)".into());
        }
        Ok(())
    }

    fn settle_home(&mut self) {
        self.home = Some((front(), input::tick()));
    }

    /// Our window, if the person has switched to another one themselves since our last action.
    fn wandered(&self) -> Option<HWND> {
        let (home, at) = self.home?;
        let f = front();
        let ours = !exists(home) || owner_of(f) == Some(home);
        (f != home && !ours && input::tick().wrapping_sub(at) < 180_000 && input::person_since(at)).then_some(home)
    }

    /// Never click or type into a window the person opened for themselves: wait for a pause, then return to ours.
    fn go_home(&mut self) -> Result<(), String> {
        let Some(home) = self.wandered() else { return Ok(()) };
        let t = Instant::now();
        self.ui.hud(Hud::Working("Waiting for you".into()));
        log(format!("the user went to \"{}\", waiting to return to \"{}\"", clip(&title_of(front()), 40), clip(&title_of(home), 40)));
        while input::untouched_for() < 1200 {
            if STOP.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            if t.elapsed().as_secs() > 45 {
                return Err(format!("the user is busy in \"{}\"; stop here and say what is left", clip(&title_of(front()), 40)));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        if front() != home && !apps::raise(home) {
            return Err(format!("could not get back to \"{}\"", clip(&title_of(home), 40)));
        }
        self.ui.hud(Hud::Working("Working".into()));
        self.settle_home();
        self.cap.watch(Some(frame_of(home)));
        self.cap.settle(120, 700, &STOP);
        Ok(())
    }

    fn line(&mut self, l: &str) -> Out {
        let t = Instant::now();
        let r = parse(l).and_then(|a| {
            let inner = if let Act::Maybe(b, _) = &a { b } else { &a };
            let live = matches!(inner, Act::Click { .. } | Act::Key(_) | Act::Type(_) | Act::Fill(..) | Act::Drag(..) | Act::Hold(..) | Act::HoldAt(..) | Act::Reflex(_) | Act::Play(_) | Act::Flip(_));
            let hands = live || matches!(inner, Act::Scroll { .. });
            let waits = matches!(a, Act::WaitMs(_) | Act::WaitIdle | Act::WaitText { .. } | Act::WaitChange { .. } | Act::WaitUntil { .. } | Act::Film(_));
            self.hint = None;
            if hands {
                self.go_home()?;
            }
            let moves = hands || matches!(a, Act::Open(_) | Act::Focus(_) | Act::Window(_));
            if moves || matches!(a, Act::Run(_)) {
                HANDS.fetch_add(1, Ordering::SeqCst);
            }
            if live {
                (self.before, self.toggle, self.anew, self.front_was) = (None, false, false, Some(front()));
                self.watch();
                self.cap.begin();
            }
            let r = self.perform(a);
            if moves {
                self.settle_home();
            }
            if live {
                self.poked = Some(Instant::now());
            } else if waits {
                self.poked = None;
            }
            match (r, self.hint.take()) {
                (Ok(n), Some(h)) => Ok(Some(n.map(|n| format!("{n}. {h}")).unwrap_or(h))),
                (r, _) => r,
            }
        });
        if let Err(e) = &r {
            if e != "stopped" {
                trouble(format!("`{}` failed: {}", clip(l, 70), clip(e, 110)));
            }
        }
        log(format!("{:>5}ms {} {}", t.elapsed().as_millis(), if r.is_ok() { "ok  " } else { "FAIL" }, clip(l, 90)));
        r
    }

    fn perform(&mut self, a: Act) -> Out {
        match a {
            Act::Click { t, b, n, mods } => {
                let r = self.resolve(&t, false)?;
                self.press(r, b, n, &mods)?;
            }
            Act::Hover(t) => {
                let r = self.resolve(&t, false)?;
                self.glide(r.cx(), r.cy());
                input::warp(r.cx(), r.cy());
                std::thread::sleep(Duration::from_millis(60));
            }
            Act::Type(s) => return self.enter(&s),
            Act::Fill(t, s) => {
                let r = self.resolve(&t, true)?;
                self.press(r, Btn::Left, 1, &[])?;
                std::thread::sleep(Duration::from_millis(30));
                input::keys("ctrl+a", &STOP)?;
                if s.is_empty() {
                    input::keys("delete", &STOP)?;
                } else {
                    return self.enter(&s);
                }
            }
            Act::Key(k) => {
                self.anew = k.to_lowercase().split_whitespace().any(|k| ["f5", "ctrl+f5", "ctrl+r", "ctrl+shift+r", "alt+left", "alt+right"].contains(&k));
                if k.contains("alt+left") {
                    trouble("had to go back a page".into());
                }
                let feel = self.feel();
                input::keys_as(&k, feel, &STOP)?
            }
            Act::Hold(k, ms) => {
                input::yield_to_user(&STOP);
                input::hold_key(&k, ms, &STOP)?
            }
            Act::HoldAt(t, ms) => {
                let r = self.resolve(&t, false)?;
                self.glide(r.cx(), r.cy());
                input::yield_to_user(&STOP);
                self.uncover(r.cx(), r.cy())?;
                self.ui.cursor_click();
                input::hold_button(r.cx(), r.cy(), ms, &STOP);
            }
            Act::Reflex(r) => {
                input::yield_to_user(&STOP);
                let out = reflex::run(&r, &self.cap, &self.ui, self.scale(), &STOP)?;
                self.cursor = None;
                self.landed = Some(Instant::now());
                return Ok(Some(out));
            }
            Act::Play(mut notes) => {
                input::yield_to_user(&STOP);
                let k = self.scale();
                for n in &mut notes {
                    if let play::What::To(x, y) = &mut n.what {
                        (*x, *y) = (*x * k, *y * k);
                    }
                }
                let total = notes.iter().map(|n| n.to).max().unwrap_or(0) + 80;
                let r = self.filmed(total, || {
                    let r = play::perform(&notes, cut);
                    // The last picture should show how it ended.
                    std::thread::sleep(Duration::from_millis(80));
                    r
                });
                self.cursor = None;
                return r.map(|ms| Some(format!("played {ms} ms{}. {}", self.smooth(ms), self.captions())));
            }
            Act::Film(ms) => {
                self.filmed(ms, || {
                    let t = Instant::now();
                    while (t.elapsed().as_millis() as u64) < ms && !cut() {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                });
                return Ok(Some(format!("watched for {ms} ms{}. {}", self.smooth(ms), self.captions())));
            }
            Act::Bug(text) => {
                if let Some(r) = playtest::change(&text) {
                    return r.map(Some);
                }
                let h = front();
                let title = self.game.as_ref().map(|g| g.1.clone()).unwrap_or_else(|| title_of(h));
                let r = frame_of(h);
                let f = self.cap.region(r.x.max(0.0) as u32, r.y.max(0.0) as u32, r.w as u32, r.h as u32).map_err(|e| e.to_string())?;
                let s = (1600.0 / f.w as f32).min(1.0);
                let (n, path) = playtest::add(&title, &text, &f.resized((f.w as f32 * s) as u32, (f.h as f32 * s) as u32).jpeg(80))?;
                return Ok(Some(format!("finding {n} is in the report, {}", path.display())));
            }
            Act::Maybe(a, text) => {
                self.patience = Some(700);
                let r = self.perform(*a);
                self.patience = None;
                return match r {
                    Err(e) if e != "stopped" => {
                        self.poked = None;
                        Ok(Some(format!("skipped `{}`: {}", clip(&text, 50), clip(&e, 60))))
                    }
                    r => r,
                };
            }
            Act::Repeat { n, until, lines } => return self.repeat(n, until, &lines),
            Act::WaitUntil { what, secs } => return self.until(&what, secs),
            Act::Plan(text) => {
                if job::plan(&text) == 0 {
                    return Err("write `plan <<END`, one step per line, then END".into());
                }
                self.status(None);
            }
            Act::Tick(v) => {
                job::tick(&v)?;
                self.status(None);
            }
            Act::Jot(f) => job::jot(&f),
            Act::Learn { place, text } => {
                if lessons::learn(&place, &text) {
                    LEARNED.fetch_add(1, Ordering::SeqCst);
                } else {
                    return Ok(Some("that lesson was not kept".into()));
                }
            }
            Act::Forget(what) => return Ok(Some(format!("{} lessons forgotten", lessons::forget(&what)))),
            Act::Back => return self.back(),
            Act::Drop => {
                *MAIN.lock().unwrap() = None;
                self.main = None;
            }
            Act::Flip(down) => {
                let r = self.flipper(down).ok_or("there is no feed of videos here; use scroll")?;
                self.press(r, Btn::Left, 1, &[])?;
            }
            Act::Scroll { dx, dy, at } => {
                let r = match &at {
                    Some(t) => self.resolve(t, false)?,
                    None => frame_of(front()),
                };
                self.glide(r.cx(), r.cy());
                input::scroll(r.cx(), r.cy(), dx, dy);
            }
            Act::Drag(a, b, button) => {
                let (a, b) = (self.resolve(&a, false)?, self.resolve(&b, false)?);
                self.glide(a.cx(), a.cy());
                input::yield_to_user(&STOP);
                let ms = (240.0 * config::pace()) as u64;
                self.ui.cursor_drag(b.cx(), b.cy(), ms);
                input::drag((a.cx(), a.cy()), (b.cx(), b.cy()), button, ms, &STOP);
                self.cursor = Some((b.cx(), b.cy()));
            }
            Act::Open(w) => {
                // Having to load the same page again means something led away from it.
                let page = w.to_lowercase().split('?').next().unwrap_or("").trim_end_matches('/').to_string();
                if page.matches('/').count() > 2 && self.opened.iter().any(|o| o.starts_with(&page) || page.starts_with(o.as_str())) {
                    trouble(format!("{} had to be opened again", clip(&page, 90)));
                }
                self.opened.push(page);
                let (name, h) = apps::open(&w, &STOP)?;
                if let Some(h) = h {
                    self.until_ready(h);
                }
                return Ok(Some(format!("opened {name}, front window \"{}\"", clip(&title_of(front()), 60))));
            }
            Act::Focus(w) => {
                let h = apps::find_window(&w).ok_or_else(|| {
                    let l: Vec<String> = apps::all_windows().into_iter().take(12).map(|w| format!("\"{}\"", clip(&w.1, 36))).collect();
                    format!("no window matches \"{w}\". Open: {}", l.join(", "))
                })?;
                if !apps::raise(h) {
                    return Err(format!("Windows would not bring \"{w}\" forward"));
                }
            }
            Act::Window(w) => apps::arrange(&w)?,
            Act::WaitMs(ms) => {
                let t = Instant::now();
                while (t.elapsed().as_millis() as u64) < ms && !cut() {
                    std::thread::sleep(Duration::from_millis(ms.min(10)));
                }
            }
            Act::WaitIdle => {
                let l = if self.poked.is_some() {
                    // Idle only counts once the last click or key has had time to change something.
                    self.land(if apps::is_browser(front()) { 600 } else { 300 }, 2000)
                } else if self.landed.is_some_and(|l| l.elapsed().as_millis() < 200) {
                    Land::Still
                } else {
                    self.watch();
                    if self.cap.settle(150, 1800, &STOP) { Land::Still } else { Land::Moving }
                };
                self.landed = Some(Instant::now());
                if l == Land::Moving {
                    return Ok(Some("the screen keeps moving, going on".into()));
                }
            }
            Act::WaitChange { secs, area: None, turn: false } => {
                // A click that has done nothing at all for this long needs another look, not more waiting.
                let secs = if self.poked.is_some() && secs <= 10.0 { secs.min(4.0) } else { secs };
                if self.poked.is_none() {
                    self.watch();
                    self.cap.begin();
                }
                match self.land_as((secs * 1000.0) as u64, 2500, 8000) {
                    Land::Small => return Ok(Some("only something small changed there".into())),
                    Land::Nothing => return Ok(Some(format!("nothing changed there in {secs} s"))),
                    Land::Cut => return Err("stopped".into()),
                    _ => {}
                }
            }
            Act::WaitChange { secs, area, turn } => {
                let k = self.scale();
                let r = area.map(|a| Rect::new(a[0] * k, a[1] * k, a[2] * k, a[3] * k)).unwrap_or_else(|| frame_of(front()));
                self.cap.watch(Some(r));
                if turn {
                    // Let our own move be drawn first, so that it does not count as the answer.
                    if let Some(p) = self.poked {
                        while p.elapsed().as_millis() < 450 && self.cap.still_for() as u128 > p.elapsed().as_millis() && !cut() {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                    self.cap.settle(90, 700, &STOP);
                }
                let (x, y, w, h) = (r.x.max(0.0) as u32, r.y.max(0.0) as u32, r.w as u32, r.h as u32);
                let look = |e: &Exec| e.cap.region(x, y, w, h).map(|f| (reflex::shades(&f), reflex::dots(&f))).map_err(|e| e.to_string());
                let was = match self.before.take().filter(|_| !turn && self.poked.is_some()) {
                    Some(f) => {
                        let f = f.crop(x, y, w, h);
                        (reflex::shades(&f), reflex::dots(&f))
                    }
                    None => look(self)?,
                };
                // A click that has done nothing at all for this long needs another look, not more waiting.
                let secs = if !turn && area.is_none() && self.poked.is_some() && secs <= 10.0 { secs.min(4.0) } else { secs };
                let mut small: Option<Instant> = None;
                // After a key there is no earlier picture; its effect may already be there.
                if !turn && self.poked.is_some_and(|p| (self.cap.still_for() as u128) < p.elapsed().as_millis()) {
                    self.cap.settle(120, 2500, &STOP);
                    self.landed = Some(Instant::now());
                    return Ok(None);
                }
                let t = Instant::now();
                let mut seq = self.cap.seq.load(Ordering::SeqCst);
                let mut checked = Instant::now();
                loop {
                    if cut() {
                        return Err("stopped".into());
                    }
                    // A ticked box or a pressed button may be all there is to it, or the start of something bigger.
                    if small.is_some_and(|s| s.elapsed().as_millis() > 800) {
                        return Ok(Some("only something small changed there".into()));
                    }
                    if t.elapsed().as_secs_f32() > secs {
                        return Ok(Some(format!("nothing {}changed there in {secs} s", if turn { "more " } else { "" })));
                    }
                    let s = self.cap.seq.load(Ordering::SeqCst);
                    // A blinking caret or a running clock is too small to count.
                    if s != seq || t.elapsed().as_millis() < 3 || checked.elapsed().as_millis() >= 80 {
                        let now = look(self)?;
                        if reflex::differ(&was.0, &now.0) > 0.0025 {
                            break;
                        }
                        if !turn && small.is_none() && reflex::nudged(&was.1, &now.1) {
                            small = Some(Instant::now());
                        }
                        (seq, checked) = (s, Instant::now());
                    }
                    std::thread::sleep(Duration::from_millis(12));
                }
                self.cap.settle(120, 2500, &STOP);
                self.landed = Some(Instant::now());
            }
            Act::WaitText { text, gone, secs } => {
                let t = Instant::now();
                let mut next_ocr = 0.3;
                loop {
                    if cut() {
                        return Err("stopped".into());
                    }
                    let game = self.gaming();
                    let mut hit = (!game && self.uia.find(&text, false, 1).is_some()) || score(&title_of(front()), &text).is_some();
                    if !hit && (gone || game || t.elapsed().as_secs_f32() > next_ocr) {
                        next_ocr = t.elapsed().as_secs_f32() + 0.5;
                        hit = self.cap.grab().ok().and_then(|f| ocr_find(&f, &text, 1)).is_some();
                    }
                    if hit != gone {
                        break;
                    }
                    if t.elapsed().as_secs_f32() > secs {
                        return Err(format!("\"{text}\" {} after {secs}s", if gone { "is still there" } else { "did not appear" }));
                    }
                    // Nobody needs a long wait to end on the spot, and looking all the time slows down what it is waiting for.
                    std::thread::sleep(Duration::from_millis(if t.elapsed().as_secs() > 8 { 400 } else { 40 }));
                }
            }
            Act::Note { place, text, tint } => {
                let (near, side) = match place {
                    Place::By(t) => (self.resolve(&t, false)?, 0),
                    Place::Left => (frame_of(front()), -1),
                    Place::Right => (frame_of(front()), 1),
                    Place::Auto => (frame_of(front()), 1),
                };
                CARDS.fetch_add(1, Ordering::SeqCst);
                if side == 0 {
                    let (near, ink) = (self.thing(near), self.ink());
                    self.ui.note_by(text, near, frame_of(front()), tint, ink);
                } else {
                    self.ui.note(text, near, side, frame_of(front()), tint);
                }
            }
            Act::Circle(t) => {
                let r = self.resolve(&t, false)?;
                let (a, b) = crate::ui::loop_ends(r, self.cap.gpu.h as f32);
                self.glide(a.0, a.1);
                self.ui.circle(r);
                self.cursor = Some(b);
            }
            Act::Point(t, s) => {
                let r = self.resolve(&t, false)?;
                self.glide(r.cx(), r.cy());
                self.ui.cursor_ping();
                if !s.trim().is_empty() {
                    CARDS.fetch_add(1, Ordering::SeqCst);
                    self.ui.note(s, r, 0, Rect::default(), String::new());
                }
            }
            Act::Reply(t) => {
                SPOKE.store(true, Ordering::SeqCst);
                self.ui.reply(&t);
            }
            Act::Clear => self.ui.clear(),
            Act::Say(s) => self.status(Some(s)),
            Act::Ask(q) => {
                if !self.ui.confirm(&clip(&q, 90), cut) {
                    if cut() {
                        return Err("stopped".into());
                    }
                    return Err("the user said No. Do not do it another way; ask what they want instead".into());
                }
            }
            Act::Run(c) => return self.run(&c).map(Some),
            Act::Done(s) => {
                self.ui.cursor_off();
                self.ui.answer(&s);
                if TASK.load(Ordering::SeqCst) {
                    EARLY.store(true, Ordering::SeqCst);
                }
            }
            Act::Read => {
                let t = self.uia.read_text(9000);
                return if t.trim().is_empty() { Err("nothing readable here; use the screenshot".into()) } else { Ok(Some(format!("text:\n{t}"))) };
            }
        }
        Ok(None)
    }

    /// The line at the top of the screen, with how far along a long job is.
    fn status(&mut self, say: Option<String>) {
        if let Some(s) = say {
            self.saying = s;
        }
        let s = if self.saying.is_empty() { "Working" } else { &self.saying };
        self.ui.hud(Hud::Working(match job::progress() {
            Some((d, n)) => format!("{} · {}/{n}", clip(s, 40), (d + 1).min(n)),
            None => clip(s, 46),
        }));
    }

    /// Do something while taking pictures of it, spread evenly, the last one at the end.
    fn filmed<T>(&mut self, ms: u64, f: impl FnOnce() -> T) -> T {
        let n = if ms < 900 { 4 } else { 8 };
        let r = frame_of(front());
        let (x, y, w, h) = (r.x.max(0.0) as u32, r.y.max(0.0) as u32, (r.w as u32).max(1), (r.h as u32).max(1));
        let k = self.scale();
        let (tw, th) = ((self.cap.gpu.w as f32 / k / 4.0) as u32, (self.cap.gpu.h as f32 / k / 4.0) as u32);
        let over = AtomicBool::new(false);
        let (cap, done) = (&self.cap, &over);
        let (out, film) = std::thread::scope(|s| {
            let j = s.spawn(move || {
                let t = Instant::now();
                let mut v: Vec<(f32, Frame)> = vec![];
                for i in 1..=n {
                    let at = ms * i / n;
                    while (t.elapsed().as_millis() as u64) < at && !done.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(3));
                    }
                    let late = done.load(Ordering::SeqCst) && (t.elapsed().as_millis() as u64) + 60 < at;
                    if let Ok(f) = cap.region(x, y, w, h) {
                        v.push((t.elapsed().as_secs_f32(), f.fit(tw, th)));
                    }
                    if late {
                        break;
                    }
                }
                v
            });
            let out = f();
            over.store(true, Ordering::SeqCst);
            (out, j.join().unwrap_or_default())
        });
        self.film = film;
        self.landed = Some(Instant::now());
        out
    }

    fn captions(&self) -> String {
        let v: Vec<String> = self.film.iter().map(|f| format!("{:.1}", f.0)).collect();
        format!("The small pictures under the screenshot show it, left to right and then down, at {} s", v.join(", "))
    }

    /// How smoothly it ran, when Windows can tell.
    fn smooth(&self, ms: u64) -> String {
        self.cap.pace(ms).map(|(fps, gap)| format!(", about {fps:.0} pictures a second{}", if gap >= 120 { format!(" with a pause of {gap} ms") } else { String::new() })).unwrap_or_default()
    }

    fn visible(&mut self, text: &str) -> bool {
        (!self.gaming() && self.uia.find(text, false, 1).is_some()) || score(&title_of(front()), text).is_some() || self.cap.grab().is_ok_and(|f| ocr_find(&f, text, 1).is_some())
    }

    fn repeat(&mut self, n: u32, until: Option<String>, lines: &[String]) -> Out {
        let mut notes: Vec<String> = vec![];
        let end = |i: u32, why: String, notes: &[String]| Ok(Some(format!("{i} of {n} rounds{why}{}", notes.iter().map(|n| format!("\n  {n}")).collect::<String>())));
        for i in 0..n {
            if i > 0 && self.poked.is_some() {
                let game = self.gaming();
                self.land(if game { 200 } else { 450 }, if game { 400 } else { 1500 });
            }
            if let Some(t) = until.as_ref().filter(|t| self.visible(t)) {
                return end(i, format!(", then \"{t}\" was there"), &notes);
            }
            for l in lines {
                match if cut() { Err("stopped".to_string()) } else { self.line(l) } {
                    // Handed over at the end, as long as it is not too much.
                    Ok(Some(x)) if notes.iter().map(|n| n.len()).sum::<usize>() < 6000 => notes.push(format!("round {}: {x}", i + 1)),
                    Ok(Some(_)) => {}
                    Ok(None) => {}
                    Err(e) if STOP.load(Ordering::SeqCst) => return Err(e),
                    Err(_) if SAID.load(Ordering::SeqCst) => return end(i, ", then the user said something".into(), &notes),
                    Err(e) if i == 0 => return Err(format!("in the first round, `{}`: {e}", clip(l, 60))),
                    Err(e) => return end(i, format!("; the next one ended at `{}`: {}", clip(l, 60), clip(&e, 160)), &notes),
                }
            }
        }
        end(n, String::new(), &notes)
    }

    /// Wait for something only somebody looking at the screen can tell. The small Claude looks whenever the picture
    /// has changed a good deal, and now and then in between.
    fn until(&mut self, what: &str, secs: f32) -> Out {
        if self.poked.is_some() {
            self.land(500, 1200);
        }
        let t = Instant::now();
        let mut seen: Vec<u8> = vec![];
        let (mut asked, mut gap) = (Instant::now(), 1.0f32);
        // How soon a small change is worth a look. Doubles each time it was nothing, so a progress bar does not cost much.
        let (mut soon, mut spotted) = (0.8f32, None::<Instant>);
        let mut words = String::new();
        let so_far = |w: &str| if w.is_empty() { String::new() } else { format!("; last seen: {w}") };
        loop {
            if STOP.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            if SAID.load(Ordering::SeqCst) {
                return Ok(Some(format!("waited {:.0} s, not there yet{}", t.elapsed().as_secs_f32(), so_far(&words))));
            }
            if t.elapsed().as_secs_f32() > secs {
                return Err(format!("not after {secs:.0} s: {what}{}", so_far(&words)));
            }
            let now = self.cap.dots();
            let other = if seen.len() == now.len() { seen.iter().zip(&now).filter(|(a, b)| a.abs_diff(**b) > 14).count() } else { now.len() };
            let news = other as f32 / now.len().max(1) as f32;
            let since = asked.elapsed().as_secs_f32();
            // Less than that is a caret or a clock.
            let at = if other >= 12 { Some(*spotted.get_or_insert_with(Instant::now)) } else { None };
            spotted = at;
            let small = since >= soon && at.is_some_and(|a| self.cap.still_for() >= 100 || a.elapsed().as_millis() > 500);
            if !(seen.is_empty() || since >= gap || (news > 0.2 && since > 0.8) || small) {
                std::thread::sleep(Duration::from_millis(40));
                continue;
            }
            // The same slow progress bar again and again: look less often. Something new: look closely again.
            gap = if news > 0.2 { 1.2 } else { (gap * 1.5).min(10.0) };
            soon = if small { (soon * 2.0).min(10.0) } else { (soon / 2.0).max(0.8) };
            spotted = None;
            (seen, asked) = (now, Instant::now());
            if self.judge.as_ref().is_none_or(|j| j.worn()) {
                self.judge = Some(judge::Judge::new()?);
            }
            let r = frame_of(front());
            let f = self.cap.region(r.x.max(0.0) as u32, r.y.max(0.0) as u32, r.w as u32, r.h as u32).map_err(|e| e.to_string())?;
            let s = (1024.0 / f.w.max(f.h) as f32).min(1.0);
            let pic = f.resized((f.w as f32 * s) as u32, (f.h as f32 * s) as u32).jpeg(74);
            let j = self.judge.as_mut().unwrap();
            j.ask(what, &pic);
            let v = loop {
                match j.answer(40) {
                    Ok(Some(v)) => break v,
                    Ok(None) if cut() || asked.elapsed().as_secs() > 20 => {
                        // An answer still on its way would be taken for the next one.
                        self.judge = None;
                        break judge::Verdict::No(words.clone());
                    }
                    Ok(None) => {}
                    Err(e) => {
                        self.judge = None;
                        return Err(format!("{e}; use `wait \"text\"` instead"));
                    }
                }
            };
            log(format!("watching for \"{}\": {v:?} in {} ms", clip(what, 60), asked.elapsed().as_millis()));
            match v {
                judge::Verdict::Yes => return Ok(Some(format!("it happened, after {:.0} s", t.elapsed().as_secs_f32()))),
                judge::Verdict::Stuck(w) => return Ok(Some(format!("it is held up after {:.0} s: {w}", t.elapsed().as_secs_f32()))),
                judge::Verdict::No(w) => {
                    words = w;
                    if !words.is_empty() && t.elapsed().as_secs() >= 3 {
                        self.ui.hud(Hud::Working(clip(&words, 46)));
                    }
                }
            }
        }
    }

    /// Back to the window, and the browser tab, of the job a side request interrupted.
    fn back(&mut self) -> Out {
        let job = MAIN.lock().unwrap().take().unwrap_or_else(|| JOB.lock().unwrap().clone());
        let (Some((h, title)), false) = (self.main.take(), job.is_empty()) else { return Ok(Some("there was no job to go back to".into())) };
        let job = clip(&job, 300);
        if title_of(h).is_empty() || !apps::raise(h) {
            return Ok(Some(format!("the window of the job (\"{}\") is gone. The job was: {job}", clip(&title, 50))));
        }
        self.settle_home();
        self.cap.watch(Some(frame_of(h)));
        self.cap.settle(90, 500, &STOP);
        if apps::is_browser(h) && alike(&title_of(h), &title) < 0.95 {
            let tabs: Vec<Elem> = self.uia.snapshot(200).into_iter().filter(|e| e.kind == "tab").collect();
            let best = tabs.into_iter().map(|e| (alike(&e.name, &title), e)).max_by(|a, b| a.0.total_cmp(&b.0));
            match best {
                Some((s, e)) if s >= 0.5 => {
                    if e.state != "selected" {
                        self.press(e.rect, Btn::Left, 1, &[])?;
                        self.cap.settle(120, 900, &STOP);
                    }
                }
                _ => return Ok(Some(format!("back in that window, but its tab \"{}\" is not there any more. The job: {job}", clip(&title, 50)))),
            }
            self.settle_home();
        }
        Ok(Some(format!("back in \"{}\". Carry on with the job: {job}", clip(&title_of(h), 60))))
    }

    /// A new window is drawn well before it takes input: wait for keyboard focus to land and stay.
    fn until_ready(&mut self, h: HWND) {
        let t = Instant::now();
        let pid = pid_of(h);
        self.cap.watch(Some(frame_of(h)));
        let mut last = (String::new(), String::new());
        let mut since = Instant::now();
        // A Store app's frame shows first and swallows keys until the app inside it takes the focus.
        #[cfg(windows)]
        if class_of(h) == "ApplicationFrameWindow" {
            while t.elapsed().as_millis() < 2500 && !STOP.load(Ordering::SeqCst) {
                if class_of(keyboard_window(h)) == "Windows.UI.Core.CoreWindow" {
                    std::thread::sleep(Duration::from_millis(40));
                    return;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        }
        while t.elapsed().as_millis() < 3500 && !STOP.load(Ordering::SeqCst) {
            let now = (self.uia.focus_pid().filter(|f| f.0 == pid).map(|f| f.1).unwrap_or_default(), title_of(h));
            if now != last {
                last = now;
                since = Instant::now();
            }
            let calm = since.elapsed().as_millis();
            // Some apps never report focus; a still picture is the next best sign.
            if (!last.0.is_empty() && calm >= 90 && self.cap.still_for() >= 60) || (calm >= 700 && self.cap.still_for() >= 300) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Type, then read back what is in front of the caret to be sure it arrived.
    /// Type, and press Enter afterwards for every line break at the end. Pasted along with the text, a field of one line
    /// would drop them without a word.
    fn enter(&mut self, s: &str) -> Out {
        let text = s.trim_end_matches(['\n', '\r']);
        let enters = s[text.len()..].matches('\n').count();
        let r = if text.is_empty() { None } else { self.write(text)? };
        for _ in 0..enters {
            let was = self.uia.focused();
            input::keys("enter", &STOP)?;
            // An address bar lets go of the keyboard once it has taken the Enter.
            if was.as_ref().is_some_and(|f| matches!(f.kind, "edit" | "combo") && f.name.to_lowercase().contains("address")) {
                self.anew = true;
                let t = Instant::now();
                while t.elapsed().as_millis() < 450 && self.uia.focused().is_some_and(|f| matches!(f.kind, "edit" | "combo") && f.name.to_lowercase().contains("address")) {
                    std::thread::sleep(Duration::from_millis(25));
                }
                if t.elapsed().as_millis() >= 450 {
                    log("the address bar still has the keyboard, pressing Enter again");
                    input::keys("enter", &STOP)?;
                }
            }
        }
        Ok(r)
    }

    fn write(&mut self, s: &str) -> Out {
        let flat = |x: &str| x.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let want: String = {
            let f: Vec<char> = flat(s).chars().collect();
            f[f.len().saturating_sub(24)..].iter().collect()
        };
        for attempt in 0..2 {
            let before = self.uia.before_caret(60);
            input::type_text(s, &STOP)?;
            let Some(before) = before else {
                // No readable caret. Say where the keys went so a wrong target is noticed.
                let f = self.uia.focused();
                return Ok(f.filter(|f| !matches!(f.kind, "edit" | "doc" | "combo")).map(|f| format!("typed with focus on {} \"{}\"", f.kind, clip(&f.name, 40))));
            };
            if want.is_empty() {
                return Ok(None);
            }
            let t = Instant::now();
            let mut now = String::new();
            while t.elapsed().as_millis() < 600 {
                now = self.uia.before_caret(60).unwrap_or_default();
                if flat(&now).ends_with(&want) {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(12));
            }
            if now == before && attempt == 0 {
                log("typed text did not arrive, trying once more");
                std::thread::sleep(Duration::from_millis(120));
                continue;
            }
            let f = self.uia.focused();
            let place = f.map(|f| format!("{} \"{}\"", f.kind, clip(&f.name, 40))).unwrap_or("nothing".into());
            if now == before {
                return Err(format!("the text did not arrive; focus is on {place}"));
            }
            // Autocomplete and auto-formatting change text legitimately, so report rather than fail.
            return Ok(Some(format!("{place} now ends with \"{}\"", clip(&now, 50))));
        }
        Ok(None)
    }

    /// Every shell command waits for the person's Allow. There is no setting that turns this off.
    fn allow(&mut self, cmd: &str) -> Result<(), String> {
        let card = on_card(cmd)?;
        self.ui.fresh();
        self.ui.note(card, Rect::default(), 2, Rect::default(), "orange".into());
        COMMAND_ASKED.store(true, Ordering::SeqCst);
        let yes = self.ui.confirm("Run this command?", cut);
        COMMAND_ASKED.store(false, Ordering::SeqCst);
        self.ui.fresh();
        log(format!("command {}: {}", if yes { "allowed" } else { "refused" }, clip(cmd, SHOWN_CHARS)));
        match yes {
            true => Ok(()),
            false if cut() => Err("stopped".into()),
            false => Err("the user did not allow this command. Do not do it another way; ask what they want instead".into()),
        }
    }

    fn run(&mut self, cmd: &str) -> Result<String, String> {
        use base64::Engine as _;
        self.allow(cmd)?;
        for attempt in 0..2 {
            if self.shell.is_none() {
                self.shell = Some(Shell::new().map_err(|e| e.to_string())?);
            }
            let sh = self.shell.as_mut().unwrap();
            while sh.out.try_recv().is_ok() {}
            let b = base64::engine::general_purpose::STANDARD.encode(cmd);
            #[cfg(target_os = "linux")]
            let l = format!("{{ eval \"$(echo '{b}' | base64 -d)\"; }} </dev/null 2>&1; printf '\\n#updraft-end#\\n'");
            #[cfg(windows)]
            let l = format!("try {{ Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{b}'))) 2>&1 | Out-String -Width 220 }} catch {{ 'ERROR: ' + $_ }}; '#updraft-end#'");
            if writeln!(sh.stdin, "{l}").and_then(|_| sh.stdin.flush()).is_err() {
                self.shell = None;
                if attempt == 0 {
                    continue;
                }
                return Err("the shell closed".into());
            }
            let t = Instant::now();
            let mut out = String::new();
            loop {
                match sh.out.recv_timeout(Duration::from_millis(50)) {
                    Ok(l) if l.trim() == "#updraft-end#" => {
                        let o = out.trim();
                        return Ok(if o.is_empty() { "(no output)".into() } else { o.chars().take(5000).collect() });
                    }
                    Ok(l) => {
                        out.push_str(l.trim_end());
                        out.push('\n');
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if STOP.load(Ordering::SeqCst) || t.elapsed().as_secs() > 45 {
                            self.shell = None;
                            return Err(format!("command cut off after {}s. Output so far: {}", t.elapsed().as_secs(), clip(&out, 400)));
                        }
                    }
                    Err(_) => {
                        self.shell = None;
                        return Err(format!("the shell exited. Output: {}", clip(&out, 400)));
                    }
                }
            }
        }
        Err("no shell available".into())
    }
}

/// How much two window or tab titles have in common, from 0 to 1. The browser's own name at the end does not count.
fn alike(a: &str, b: &str) -> f32 {
    let words = |t: &str| -> Vec<String> {
        let t = t.to_lowercase();
        let t = ["google chrome", "microsoft edge", "mozilla firefox", "microsoft\u{200b} edge", "brave", "opera", "vivaldi"].iter().find_map(|b| t.strip_suffix(b)).unwrap_or(&t);
        t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
    };
    let (a, b) = (words(a), words(b));
    let same = a.iter().filter(|w| b.contains(w)).count();
    same as f32 / a.len().min(b.len()).max(1) as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_are_compared_without_the_browser_name() {
        let a = super::alike;
        assert!(a("Play Chess Online Against the Computer - Chess.com", "Play Chess Online Against the Computer - Chess.com - Google Chrome") > 0.95);
        assert!(a("(3) lofi hip hop radio - YouTube - Google Chrome", "Play Chess Online - Chess.com - Google Chrome") < 0.2);
        assert_eq!(a("", "New Tab - Google Chrome"), 0.0);
    }
}

#[cfg(test)]
mod command_tests {
    use super::on_card;

    #[test]
    fn a_command_is_shown_as_it_is() {
        assert_eq!(on_card("# note\n- x `id` a**b").unwrap(), "$ # note\n$ - x \u{2cb}id\u{2cb} a*\u{200a}*b");
        assert_eq!(on_card("ls\r\u{202e}rm").unwrap(), "$ ls\u{fffd}\u{fffd}rm");
        assert!(on_card(&"a".repeat(1001)).is_err() && on_card(&"ls\n".repeat(21)).is_err());
    }
}
