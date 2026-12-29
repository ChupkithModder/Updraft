//! One JSON object per line over a Unix socket that only this user can open.
use crate::util::*;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn name() -> PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| {
        let d = PathBuf::from(format!("/tmp/updraft-{}", unsafe { libc::getuid() }));
        let _ = std::fs::create_dir(&d);
        let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700));
        d
    });
    // One per display, so a second screen gets its own.
    let display: String = std::env::var("DISPLAY").unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    dir.join(format!("updraft-{display}{}.sock", std::env::var("UPDRAFT_PIPE").unwrap_or_default()))
}

pub fn serve(handler: Arc<dyn Fn(Value) -> Value + Send + Sync>) -> Res<()> {
    let path = name();
    if UnixStream::connect(&path).is_ok() {
        return Err("Updraft is already running".into());
    }
    let _ = std::fs::remove_file(&path);
    let l = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new().name("ipc".into()).spawn(move || {
        for s in l.incoming().map_while(Result::ok) {
            let hd = handler.clone();
            std::thread::spawn(move || {
                let Ok(mut f) = s.try_clone() else { return };
                let mut rd = BufReader::new(s);
                let mut l = String::new();
                while rd.read_line(&mut l).map(|n| n > 0).unwrap_or(false) {
                    let v = match serde_json::from_str(&l) {
                        Ok(v) => hd(v),
                        Err(e) => json!({"error": e.to_string()}),
                    };
                    l.clear();
                    let mut s = v.to_string();
                    s.push('\n');
                    if f.write_all(s.as_bytes()).is_err() {
                        break;
                    }
                }
            });
        }
    })?;
    Ok(())
}

pub struct Client {
    f: UnixStream,
    r: BufReader<UnixStream>,
}

impl Client {
    pub fn connect() -> std::io::Result<Self> {
        let f = UnixStream::connect(name())?;
        let r = BufReader::new(f.try_clone()?);
        Ok(Self { f, r })
    }

    /// Connect, starting the app first if it is not running.
    pub fn ensure() -> std::io::Result<Self> {
        if let Ok(c) = Self::connect() {
            return Ok(c);
        }
        let exe = std::env::current_exe()?.with_file_name("Updraft");
        std::process::Command::new(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            // Its own group, so it stays when whoever started it is closed.
            .process_group(0)
            .spawn()?;
        let t = Instant::now();
        loop {
            match Self::connect() {
                Ok(c) => return Ok(c),
                Err(e) if t.elapsed().as_secs() > 8 => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }

    pub fn call(&mut self, v: &Value) -> std::io::Result<Value> {
        let mut s = v.to_string();
        s.push('\n');
        self.f.write_all(s.as_bytes())?;
        let mut l = String::new();
        if self.r.read_line(&mut l)? == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "Updraft closed"));
        }
        serde_json::from_str(&l).map_err(std::io::Error::other)
    }
}
