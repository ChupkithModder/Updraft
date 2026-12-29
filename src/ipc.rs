//! One JSON object per line over a named pipe that only this Windows user can write to.
use crate::util::*;
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::FromRawHandle;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Pipes::*;

fn name() -> String {
    let user: String = std::env::var("USERNAME").unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    format!(r"\\.\pipe\updraft-{user}{}", std::env::var("UPDRAFT_PIPE").unwrap_or_default())
}

pub fn serve(handler: Arc<dyn Fn(Value) -> Value + Send + Sync>) -> Res<()> {
    let w = wide(&name());
    let make = move |first: bool| unsafe {
        let mode = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { FILE_FLAGS_AND_ATTRIBUTES(0) };
        let h = CreateNamedPipeW(PCWSTR(w.as_ptr()), mode, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 1 << 20, 1 << 16, 0, None);
        if h.is_invalid() {
            Err(windows::core::Error::from_thread())
        } else {
            Ok(h.0 as isize)
        }
    };
    let mut next = make(true)?;
    std::thread::Builder::new()
        .name("ipc".into())
        .spawn(move || loop {
            let raw = next;
            let h = windows::Win32::Foundation::HANDLE(raw as _);
            let r = unsafe { ConnectNamedPipe(h, None) };
            next = loop {
                match make(false) {
                    Ok(n) => break n,
                    Err(e) => {
                        log(format!("pipe: {e}"));
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            };
            // ERROR_PIPE_CONNECTED: the client got in before we started waiting, which is fine.
            if let Err(e) = r {
                if e.code().0 as u32 & 0xffff != 535 {
                    unsafe {
                        let _ = windows::Win32::Foundation::CloseHandle(h);
                    }
                    continue;
                }
            }
            let hd = handler.clone();
            std::thread::spawn(move || {
                let mut f = unsafe { File::from_raw_handle(raw as _) };
                let Ok(rd) = f.try_clone() else { return };
                let mut rd = BufReader::new(rd);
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
        })
        .unwrap();
    Ok(())
}

pub struct Client {
    f: File,
    r: BufReader<File>,
}

impl Client {
    pub fn connect() -> std::io::Result<Self> {
        let f = std::fs::OpenOptions::new().read(true).write(true).open(name())?;
        let r = BufReader::new(f.try_clone()?);
        Ok(Self { f, r })
    }

    /// Connect, starting the app first if it is not running.
    pub fn ensure() -> std::io::Result<Self> {
        if let Ok(c) = Self::connect() {
            return Ok(c);
        }
        use std::os::windows::process::CommandExt;
        // Otherwise the app keeps our caller's pipes open and the caller waits forever.
        unsafe {
            use windows::Win32::Foundation::*;
            use windows::Win32::System::Console::*;
            for k in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                if let Ok(h) = GetStdHandle(k) {
                    let _ = SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
                }
            }
        }
        let exe = std::env::current_exe()?.with_file_name("Updraft.exe");
        std::process::Command::new(exe)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0000_0008 | 0x0100_0000)
            .spawn()
            .or_else(|_| {
                std::process::Command::new(std::env::current_exe()?.with_file_name("Updraft.exe"))
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(0x0000_0008)
                    .spawn()
            })?;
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
