use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

/// Folder that holds config.json, the log and the voice helper: the project folder when running
/// from a cargo target directory, otherwise the folder the exe is in.
pub fn home() -> PathBuf {
    static H: OnceLock<PathBuf> = OnceLock::new();
    H.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        for a in dir.ancestors() {
            if a.join("Cargo.toml").exists() || a.join("config.json").exists() {
                return a.to_path_buf();
            }
        }
        dir
    })
    .clone()
}

fn defaults() -> Value {
    json!({
        "hotkey": "ctrl+space",
        "instant": true,
        "model": "claude-sonnet-5-6",
        "cursor": "clay",
        "effort": "low",
        "careful_effort": "medium",
        "action_speed": "fast",
        "scale": 0.0,
        "show_in_recordings": false,
        "voice_model": "small.en",
        "setup_done": false,
        "provider": "claude",
        "api_base": "",
        "api_model": "",
        "api_vision": true,
        "api_thinking": true,
        "api_key_file": "",
        "api_key_for": "",
        "keep_listening": true,
        "confirm_risky": true,
        "claude_path": "",
        "voice_python": ""
    })
}

fn store() -> &'static RwLock<Value> {
    static C: OnceLock<RwLock<Value>> = OnceLock::new();
    C.get_or_init(|| {
        let mut v = defaults();
        let p = home().join("config.json");
        match std::fs::read_to_string(&p) {
            Ok(t) => {
                if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&t) {
                    for (k, x) in m {
                        v[k] = x;
                    }
                }
            }
            Err(_) => {
                let _ = std::fs::write(&p, serde_json::to_string_pretty(&v).unwrap_or_default());
            }
        }
        RwLock::new(v)
    })
}

pub fn get(k: &str) -> Value {
    store().read().map(|v| v[k].clone()).unwrap_or(Value::Null)
}
pub fn text(k: &str) -> String {
    get(k).as_str().unwrap_or("").to_string()
}
pub fn flag(k: &str) -> bool {
    get(k).as_bool().unwrap_or(false)
}
pub fn set(k: &str, val: Value) {
    if let Ok(mut v) = store().write() {
        v[k] = val;
        let _ = std::fs::write(home().join("config.json"), serde_json::to_string_pretty(&*v).unwrap_or_default());
    }
}

/// Show the setup page, a program of its own beside this one.
pub fn open_setup() -> std::io::Result<()> {
    let exe = std::env::current_exe()?.with_file_name(if cfg!(windows) { "updraft-setup.exe" } else { "updraft-setup" });
    std::process::Command::new(exe).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn()?;
    Ok(())
}

/// Seconds multiplier for pointer travel. Smaller is quicker.
pub fn pace() -> f32 {
    match text("action_speed").as_str() {
        "deliberate" => 2.6,
        "balanced" => 1.5,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    /// The microphone stays on between requests until it is switched off. Ending after each one is only for those who
    /// ask for it in their config.json.
    #[test]
    fn it_keeps_listening_unless_told_otherwise() {
        assert_eq!(super::defaults()["keep_listening"], true);
    }
}
