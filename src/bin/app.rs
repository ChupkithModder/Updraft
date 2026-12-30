#![windows_subsystem = "windows"]
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::sync::{Arc, OnceLock};
use updraft::brain::Brain;
use updraft::capture::Capture;
use updraft::engine::{self, Req};
use updraft::ui::{self, Event, Hud, Ui};
use updraft::util::*;
use updraft::voice::Voice;
use updraft::{config, gpu, ipc};
#[cfg(windows)]
use windows::Win32::UI::HiDpi::*;

fn main() {
    // The overlay places its own windows in real pixels, which only the X11 side of GTK allows.
    #[cfg(target_os = "linux")]
    {
        std::env::set_var("GDK_BACKEND", "x11");
        std::env::set_var("GDK_SCALE", "1");
        std::env::set_var("GDK_DPI_SCALE", "1");
    }
    #[cfg(windows)]
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    if let Ok(mut c) = ipc::Client::connect() {
        // Already running: starting it again just opens the prompt.
        let _ = c.call(&json!({ "op": "toggle" }));
        return;
    }
    #[cfg(windows)]
    if hand_over() {
        return;
    }
    std::panic::set_hook(Box::new(|i| log(format!("panic: {i}"))));
    started();
    log("---- Updraft starting");
    if let Err(e) = go() {
        log(format!("fatal: {e}"));
    }
}

#[cfg(windows)]
/// A program started by another app can be closed along with it: the Claude desktop app ends everything it started
/// whenever it updates. So unless Windows itself started us, ask Windows to do that and leave.
fn hand_over() -> bool {
    // Tests pass settings this way, and those would get lost.
    if ["UPDRAFT_PIPE", "UPDRAFT_VOICE_WAV", "UPDRAFT_DEAF", "UPDRAFT_LESSONS"].iter().any(|k| std::env::var_os(k).is_some()) {
        return false;
    }
    // An unknown starter counts as Windows, so this can never go round in circles.
    let Some(name) = started_by() else { return false };
    if name.is_empty() || name == "explorer.exe" || unsafe { windows::Win32::UI::WindowsAndMessaging::GetShellWindow() }.is_invalid() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let ok = std::process::Command::new("explorer.exe").arg(exe).spawn().is_ok();
    log(format!("started by {name}, handing over to Windows: {ok}"));
    ok
}

#[cfg(windows)]
/// File name of the program that started this one, if it is still there.
fn started_by() -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::*;
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(h: HANDLE, class: u32, out: *mut usize, len: u32, got: *mut u32) -> i32;
    }
    unsafe {
        // PROCESS_BASIC_INFORMATION: the last of its six fields is the parent.
        let mut b = [0usize; 6];
        if NtQueryInformationProcess(GetCurrentProcess(), 0, b.as_mut_ptr(), std::mem::size_of_val(&b) as u32, std::ptr::null_mut()) < 0 {
            return None;
        }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, b[5] as u32).ok()?;
        let (mut n, mut w) = (520u32, [0u16; 520]);
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(w.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        Some(String::from_utf16_lossy(&w[..n as usize]).rsplit('\\').next().unwrap_or("").to_lowercase())
    }
}

fn go() -> Res<()> {
    let gpu = Arc::new(gpu::Gpu::new()?);
    log(format!("display {}x{}", gpu.w, gpu.h));
    let cap = Capture::start(gpu.clone())?;
    static PARTS: OnceLock<(Brain, Voice)> = OnceLock::new();
    let (tx, rx) = channel::<Ui>();
    let (g, c) = (gpu.clone(), cap.clone());
    let th = std::thread::Builder::new()
        .name("ui".into())
        .spawn(move || {
            ui::run(g, c, tx, Box::new(|e| {
                let Some((b, v)) = PARTS.get() else { return };
                match e {
                    Event::Submit(t) => b.submit(&t),
                    Event::Stop => {
                        v.end();
                        b.stop();
                    }
                    Event::Mic(true) => {
                        b.ready();
                        v.start();
                    }
                    Event::Mic(false) => v.end(),
                    Event::Bar => {
                        b.ready();
                        v.warm();
                    }
                    Event::Quit => std::process::exit(0),
                }
            }))
        })
        .unwrap();
    let Ok(ui) = rx.recv() else {
        return th.join().unwrap_or(Ok(()));
    };
    let eng = engine::start(cap.clone(), ui.clone());
    let brain = Brain::new(eng.clone(), ui.clone());
    let voice = Voice::new(ui.clone(), brain.clone());
    let _ = PARTS.set((brain.clone(), voice));
    let (u, b, e) = (ui.clone(), brain.clone(), eng.clone());
    ipc::serve(Arc::new(move |v: Value| {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        match v["op"].as_str().unwrap_or("") {
            "ping" => json!({ "ok": true, "pid": std::process::id() }),
            "act" => e.ask(|reply| Req::Act { script: s("script"), view: s("view"), brain: v["brain"].as_bool().unwrap_or(false), reply }),
            "look" => {
                let r: Vec<f32> = v["region"].as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
                e.ask(|reply| Req::Look { region: r.try_into().ok(), reply })
            }
            "ask" => {
                b.submit(&s("text"));
                json!({ "ok": true })
            }
            "status" => json!({ "busy": engine::TASK.load(Ordering::SeqCst), "last": b.report() }),
            "stop" => {
                u.hud(Hud::Done("Stopped".into()));
                b.stop();
                json!({ "ok": true })
            }
            "restart" => {
                b.restart();
                json!({ "ok": true })
            }
            // Several settings at once, from the setup page.
            "settings" => {
                for (k, x) in v["values"].as_object().into_iter().flatten() {
                    config::set(k, x.clone());
                }
                b.restart();
                json!({ "ok": true })
            }
            "set" => {
                config::set(&s("key"), v["value"].clone());
                b.restart();
                json!({ "ok": true })
            }
            "toggle" => {
                u.toggle();
                json!({ "ok": true })
            }
            "listen" => {
                if let Some((_, v)) = PARTS.get() {
                    v.start();
                }
                json!({ "ok": true })
            }
            "hud" => {
                let t = s("text");
                u.hud(match s("state").as_str() {
                    "hidden" => Hud::Hidden,
                    "spark" => Hud::Spark,
                    "bar" => Hud::Bar,
                    "listening" => Hud::Listening(t),
                    "ask" => Hud::Ask(t),
                    "done" => Hud::Done(t),
                    _ => Hud::Working(t),
                });
                if let Some(l) = v["level"].as_f64() {
                    u.level(l as f32);
                }
                json!({ "ok": true })
            }
            "snap" => json!({ "ok": u.snap(s("path").into(), v["plain"].as_bool().unwrap_or(false)) }),
            "boxes" => u.boxes(),
            "quit" => {
                b.shutdown();
                u.quit();
                // Leave even if the overlay is wedged.
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(900));
                    std::process::exit(0);
                });
                json!({ "ok": true })
            }
            o => json!({ "error": format!("unknown op {o}") }),
        }
    }))?;
    brain.warm();
    if !config::flag("setup_done") {
        if let Err(e) = config::open_setup() {
            log(format!("setup page: {e}"));
        }
    }
    log("ready");
    let r = th.join().unwrap_or(Ok(()));
    brain.shutdown();
    r
}
