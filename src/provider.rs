//! Models other than Claude, reached over an OpenAI-compatible API: where they are, the key, and the list of models.
use crate::config;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

/// Name and address of the services offered on the setup page.
pub const PRESETS: &[(&str, &str)] = &[
    ("OpenCode Go", "https://opencode.ai/inference/go/v1"),
    ("OpenRouter", "https://openrouter.ai/api/v1"),
    ("OpenAI", "https://api.openai.com/v1"),
    ("DeepSeek", "https://api.deepseek.com/v1"),
    ("Ollama on this computer", "http://localhost:11434/v1"),
];

pub const AGENT: &str = concat!("updraft/", env!("CARGO_PKG_VERSION"));

/// True when requests go to an API instead of Claude Code.
pub fn other() -> bool {
    config::text("provider") == "api"
}

/// The file the key is kept in. It stays out of config.json, which is shown around more freely.
pub fn key_file() -> PathBuf {
    let p = config::text("api_key_file");
    if p.is_empty() {
        config::home().join("api_key")
    } else if let Some(rest) = p.strip_prefix("~/") {
        PathBuf::from(std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default()).join(rest)
    } else {
        p.into()
    }
}

/// The key in that file: the word that looks like one, so that a line of notes around it does no harm.
pub fn key_in(text: &str) -> String {
    let words = || text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '=');
    words().find(|w| w.starts_with("sk-")).or_else(|| words().filter(|w| !w.is_empty()).last()).unwrap_or("").to_string()
}

pub fn key() -> String {
    std::fs::read_to_string(key_file()).map(|t| key_in(&t)).unwrap_or_default()
}

/// A key belongs to the service it was given for, and is never sent anywhere else.
pub fn goes_with(saved_for: &str, base: &str) -> bool {
    saved_for.is_empty() || saved_for.trim_end_matches('/') == base.trim_end_matches('/')
}

/// The service the saved key is for. Empty when nobody has said yet.
pub fn key_owner() -> String {
    Some(config::text("api_key_for")).filter(|s| !s.is_empty()).unwrap_or_else(|| config::text("api_base"))
}

/// The saved key, if it belongs to this address.
pub fn key_for(base: &str) -> String {
    if goes_with(&key_owner(), base) { key() } else { String::new() }
}

/// Write a key that only this user can read.
pub fn save_key(key: &str) -> std::io::Result<()> {
    use std::io::Write;
    let p = config::home().join("api_key");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&p)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(key.trim().as_bytes())
}

pub fn http() -> ureq::Agent {
    ureq::Agent::new_with_config(ureq::Agent::config_builder().http_status_as_error(false).timeout_connect(Some(Duration::from_secs(20))).build())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub id: String,
    /// Whether it takes pictures, when the service says.
    pub vision: Option<bool>,
}

pub fn read_models(v: &Value) -> Vec<Model> {
    let list = v["data"].as_array().or_else(|| v.as_array());
    list.into_iter()
        .flatten()
        // Services that list other kinds of model as well say which are for chat.
        .filter(|m| m["type"].as_str().is_none_or(|t| t == "chat" || t == "model"))
        .filter_map(|m| {
            let id = m["id"].as_str()?.to_string();
            let inputs = m["modalities"]["input"].as_array().or_else(|| m["architecture"]["input_modalities"].as_array());
            let vision = inputs.map(|a| a.iter().any(|x| x.as_str().is_some_and(|s| s.starts_with("image"))));
            Some(Model { id, vision })
        })
        .collect()
}

pub fn models(base: &str, key: &str) -> Result<Vec<Model>, String> {
    let mut q = http().get(format!("{}/models", base.trim_end_matches('/'))).header("user-agent", AGENT);
    if !key.is_empty() {
        q = q.header("authorization", format!("Bearer {key}"));
    }
    let mut r = q.call().map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    let body = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
    if status != 200 {
        return Err(format!("the service answered {status}: {}", crate::util::clip(&body, 200)));
    }
    let list = read_models(&serde_json::from_str(&body).map_err(|e| e.to_string())?);
    if list.is_empty() {
        return Err("the service listed no models".into());
    }
    Ok(list)
}

/// One small request with a tool: does the key work, and can the model act?
pub fn test(base: &str, key: &str, model: &str) -> Result<String, String> {
    let body = serde_json::json!({
        "model": model,
        "messages": [{ "role": "user", "content": "Call the tool `ready` now." }],
        "tools": [{ "type": "function", "function": { "name": "ready", "description": "Say that you are ready", "parameters": { "type": "object", "properties": {} } } }]
    });
    let t = std::time::Instant::now();
    let mut q = http()
        .post(format!("{}/chat/completions", base.trim_end_matches('/')))
        .header("content-type", "application/json")
        .header("user-agent", AGENT)
        .header("x-opencode-session", format!("updraft-test-{}", std::process::id()));
    if !key.is_empty() {
        q = q.header("authorization", format!("Bearer {key}"));
    }
    let mut r = q.send(body.to_string()).map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    let text = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let text = if key.is_empty() { text } else { text.replace(key, "***") };
    if status != 200 {
        return Err(format!("the service answered {status}: {}", crate::util::clip(&text, 200)));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let s = t.elapsed().as_secs_f32();
    if v["choices"][0]["message"]["tool_calls"][0]["function"]["name"] == "ready" {
        Ok(format!("Works, answered in {s:.1} s and used the tool."))
    } else {
        Err(format!("It answered in {s:.1} s but did not use the tool, so it may not be able to act."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_key_in_a_file() {
        assert_eq!(key_in("sk-abc123\n"), "sk-abc123");
        assert_eq!(key_in("my go key: sk-abc123 (private)"), "sk-abc123");
        assert_eq!(key_in("KEY=\"tok_9\""), "tok_9");
        assert_eq!(key_in(""), "");
    }

    #[test]
    fn a_key_stays_with_its_service() {
        assert!(goes_with("https://a.example/v1/", "https://a.example/v1"));
        assert!(!goes_with("https://a.example/v1", "https://b.example/v1"));
    }

    #[test]
    fn reads_model_lists() {
        let v = json!({ "data": [
            { "id": "a", "type": "chat", "modalities": { "input": ["text", "image/png"] } },
            { "id": "b", "modalities": { "input": ["text"] } },
            { "id": "c" },
            { "id": "d", "type": "embedding" }
        ] });
        let m = read_models(&v);
        assert_eq!(m.iter().map(|m| (m.id.as_str(), m.vision)).collect::<Vec<_>>(), vec![("a", Some(true)), ("b", Some(false)), ("c", None)]);
    }
}
