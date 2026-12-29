//! Speech in, through a small local Whisper helper. Audio never leaves the PC.
use crate::brain::{self, Brain};
use crate::ui::{Hud, Ui};
use crate::util::*;
use crate::{config, engine, uia};
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::*;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Voice {
    p: Arc<Mutex<Option<(Child, ChildStdin)>>>,
    on: Arc<AtomicBool>,
    /// Listening was just switched on, so the pill has to say so.
    fresh: Arc<AtomicBool>,
    /// They went on speaking right after a request was handed over.
    more: Arc<AtomicBool>,
    /// The request that was taken back for that.
    held: Arc<Mutex<Option<String>>>,
    last: Arc<Mutex<String>>,
    ui: Ui,
    brain: Brain,
}

impl Voice {
    pub fn new(ui: Ui, brain: Brain) -> Self {
        let v = Self { p: Default::default(), on: Default::default(), fresh: Default::default(), more: Default::default(), held: Default::default(), last: Default::default(), ui, brain };
        let k = v.clone();
        // The microphone stays on through a conversation. Once a task's closing words have been up long enough,
        // the pill goes back to showing that.
        *v.brain.on_done.lock().unwrap() = Some(Box::new(move |shown| {
            if k.on.load(Ordering::SeqCst) {
                let k = k.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(shown));
                    if k.on.load(Ordering::SeqCst) && !engine::TASK.load(Ordering::SeqCst) {
                        k.ui.hud(Hud::Listening(String::new()));
                    }
                });
            }
        }));
        v
    }

    fn tell(&self, c: &str) -> bool {
        let mut g = self.p.lock().unwrap();
        if g.is_none() {
            match self.spawn() {
                Ok(x) => *g = Some(x),
                Err(e) => {
                    log(format!("voice: {e}"));
                    return false;
                }
            }
        }
        let ok = g.as_mut().map(|(_, i)| writeln!(i, "{c}").and_then(|_| i.flush()).is_ok()).unwrap_or(false);
        if !ok {
            *g = None;
        }
        ok
    }

    /// Gets the helper going, so that the microphone hears the first word. It does not listen yet.
    pub fn warm(&self) {
        let v = self.clone();
        std::thread::spawn(move || {
            let mut g = v.p.lock().unwrap();
            if g.is_none() {
                *g = v.spawn().map_err(|e| log(format!("voice: {e}"))).ok();
            }
        });
    }

    pub fn start(&self) {
        self.on.store(true, Ordering::SeqCst);
        self.fresh.store(true, Ordering::SeqCst);
        if self.p.lock().unwrap().is_none() {
            self.ui.hud(Hud::Listening("Starting".into()));
        }
        self.hints();
        if !self.tell("start") {
            self.off("Voice needs Python with faster-whisper");
        }
    }

    pub fn end(&self) {
        if self.on.swap(false, Ordering::SeqCst) {
            self.tell("stop");
            self.ui.level(0.0);
        }
    }

    /// Words that are likely to come up, so that "chess" is not heard as "chest". They stay on this PC.
    fn hints(&self) {
        let title = clip(&uia::title_of(uia::front()), 60);
        self.tell(&format!("words Hey Claude, open Chrome. Go to chess.com and play a bot. Put some lo-fi on YouTube. Take the e-pawn with your knight. {title}"));
    }

    /// Something was said. In the middle of a task, a lone word is more likely noise than a request, unless it means stop.
    fn heard(&self, t: &str, joined: bool) {
        self.more.store(false, Ordering::SeqCst);
        *self.held.lock().unwrap() = None;
        *self.last.lock().unwrap() = t.to_string();
        if joined {
            return self.brain.submit_rest(t);
        }
        let low = t.to_lowercase();
        let low = low.trim_matches(|c: char| !c.is_alphanumeric());
        if engine::TASK.load(Ordering::SeqCst) {
            if brain::is_stop(t) {
                self.ui.hud(Hud::Done("Stopped".into()));
                return self.brain.stop();
            }
            if !low.contains(' ') && !self.brain.extra() {
                return self.ui.hud(Hud::Working("Working".into()));
            }
        }
        self.brain.submit(t);
    }

    fn off(&self, why: &str) {
        self.on.store(false, Ordering::SeqCst);
        self.ui.hud(Hud::Done(clip(why, 60)));
    }

    fn spawn(&self) -> std::io::Result<(Child, ChildStdin)> {
        #[cfg(windows)]
        use std::os::windows::process::CommandExt;
        let py = config::text("voice_python");
        let mut c = if py.is_empty() {
            if cfg!(windows) {
                let mut c = Command::new("py");
                c.arg("-3");
                c
            } else {
                // A venv beside the project is the easy way to install faster-whisper on Linux.
                let venv = config::home().join(".venv/bin/python3");
                Command::new(if venv.is_file() { venv } else { "python3".into() })
            }
        } else {
            Command::new(py)
        };
        c.arg(config::home().join("tools").join("voice.py")).arg(config::text("voice_model")).arg("--warm");
        if let Ok(w) = std::env::var("UPDRAFT_VOICE_WAV") {
            c.args(["--wav", &w]);
        }
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        let mut ch = c.spawn()?;
        let id = ch.id();
        let i = ch.stdin.take().unwrap();
        let o = ch.stdout.take().unwrap();
        let err = ch.stderr.take().unwrap();
        std::thread::spawn(move || {
            for l in BufReader::new(err).lines().map_while(Result::ok) {
                log(format!("voice helper: {}", clip(&l, 300)));
            }
        });
        let me = self.clone();
        std::thread::spawn(move || {
            for l in BufReader::new(o).lines().map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&l) else { continue };
                if let Some(e) = v["error"].as_str() {
                    log(format!("voice: {e}"));
                    me.off(e);
                    continue;
                }
                if let Some(d) = v["loaded"].as_str() {
                    log(format!("voice: running on the {d}"));
                    continue;
                }
                if !me.on.load(Ordering::SeqCst) {
                    continue;
                }
                if let Some(x) = v["level"].as_f64() {
                    me.ui.level(x as f32);
                } else if v["ready"].as_bool() == Some(true) {
                    if me.fresh.swap(false, Ordering::SeqCst) {
                        log("voice: microphone on");
                        me.ui.hud(Hud::Listening(String::new()));
                    }
                } else if v["more"].as_bool() == Some(true) {
                    me.more.store(true, Ordering::SeqCst);
                } else if let Some(t) = v["partial"].as_str() {
                    if !t.is_empty() && me.more.swap(false, Ordering::SeqCst) && me.brain.recall() {
                        *me.held.lock().unwrap() = Some(me.last.lock().unwrap().clone());
                    } else if t.is_empty() {
                        me.more.store(false, Ordering::SeqCst);
                        // It was a cough after all.
                        if let Some(h) = me.held.lock().unwrap().take() {
                            me.brain.submit(&h);
                        }
                    }
                    let busy = engine::TASK.load(Ordering::SeqCst);
                    me.ui.hud(if t.is_empty() && busy { Hud::Working("Working".into()) } else { Hud::Listening(t.into()) });
                } else if let Some(t) = v["final"].as_str() {
                    me.ui.level(0.0);
                    if t.trim().is_empty() {
                        log("voice: nobody spoke for five minutes");
                        me.off("Voice off, nobody spoke for a while");
                    } else {
                        log(format!("voice: heard {} characters, sent {} s after the last word", t.chars().count(), v["after"]));
                        me.heard(t, v["joined"].as_bool() == Some(true));
                        if config::flag("keep_listening") {
                            me.hints();
                        } else {
                            me.end();
                        }
                    }
                }
            }
            // The helper is gone. The next click starts a new one.
            let mut g = me.p.lock().unwrap();
            if g.as_ref().is_some_and(|(c, _)| c.id() == id) {
                *g = None;
            }
            drop(g);
            if me.on.load(Ordering::SeqCst) {
                me.off("Voice stopped, click the microphone again");
            }
        });
        Ok((ch, i))
    }
}
