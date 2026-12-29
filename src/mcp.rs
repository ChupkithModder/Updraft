//! MCP server on stdio, so any Claude Code session can drive the desktop.
use crate::ipc::Client;
use crate::script::HELP;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

/// The action language, with the shell this system has.
fn help() -> String {
    if cfg!(windows) {
        HELP.to_string()
    } else {
        HELP.replace("run POWERSHELL    ", "run BASH          ").replace("C:\\path\\file", "/path/to/file")
    }
}

pub fn tools() -> Value {
    let help = help();
    let act = format!(
        "Control this {os} PC. Runs a script of actions natively at full speed, then returns the screen: a list of elements with numbers and a screenshot ({} px wide). \
Write the WHOLE flow you can predict in one script; one call with ten lines is many times faster than ten calls. Prefer labels over coordinates.\n\n{help}",
        crate::engine::SHOT_W,
        os = if cfg!(windows) { "Windows" } else { "Linux" }
    );
    json!([
        {
            "name": "act",
            "description": act,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "script": { "type": "string", "description": "One action per line" },
                    "view": { "type": "string", "enum": ["full", "list", "none"], "description": "What to return: full = elements and screenshot (default), list = elements only (faster), none = just the result" }
                },
                "required": ["script"]
            },
            "_meta": { "anthropic/alwaysLoad": true }
        },
        {
            "name": "look",
            "description": "See the screen now: open windows, numbered elements and a screenshot. Pass region [x,y,w,h] in screenshot pixels to zoom in on small text.",
            "inputSchema": {
                "type": "object",
                "properties": { "region": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4 } }
            },
            "_meta": { "anthropic/alwaysLoad": true }
        }
    ])
}

fn content(v: &Value) -> Value {
    if let Some(e) = v["error"].as_str() {
        return json!({ "content": [{ "type": "text", "text": e }], "isError": true });
    }
    let mut c = vec![json!({ "type": "text", "text": v["text"].as_str().unwrap_or("done") })];
    if let Some(i) = v["image"].as_str() {
        c.push(json!({ "type": "image", "data": i, "mimeType": "image/jpeg" }));
    }
    json!({ "content": c })
}

pub fn serve() {
    let brain = std::env::var("UPDRAFT_BRAIN").is_ok();
    let mut link: Option<Client> = Client::ensure().ok();
    let mut call = |v: Value| -> Value {
        for _ in 0..2 {
            if link.is_none() {
                match Client::ensure() {
                    Ok(c) => link = Some(c),
                    Err(e) => return json!({ "error": format!("Updraft is not running: {e}") }),
                }
            }
            match link.as_mut().unwrap().call(&v) {
                Ok(r) => return r,
                Err(_) => link = None,
            }
        }
        json!({ "error": "Updraft closed the connection" })
    };
    let out = std::io::stdout();
    for l in std::io::stdin().lock().lines() {
        let Ok(l) = l else { break };
        let Ok(m) = serde_json::from_str::<Value>(&l) else { continue };
        let Some(id) = m.get("id").cloned() else { continue };
        let r = match m["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": m["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "updraft", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Updraft lets you see and control the user's desktop, with your own glowing cursor and on-screen notes. Use act for anything in a desktop app or the browser. Start each script with a short `say` line. Before sending a message, buying, or deleting for good, put an `ask` line in front of it. To explain something on screen, use note, circle and point rather than long replies."
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => {
                let (n, a) = (m["params"]["name"].as_str().unwrap_or(""), &m["params"]["arguments"]);
                match n {
                    "act" => Ok(content(&call(json!({ "op": "act", "script": a["script"], "view": a["view"], "brain": brain })))),
                    "look" => Ok(content(&call(json!({ "op": "look", "region": a["region"] })))),
                    _ => Err(format!("no tool {n}")),
                }
            }
            o => Err(format!("unknown method {o}")),
        };
        let v = match r {
            Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
            Err(e) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": e } }),
        };
        let mut o = out.lock();
        if writeln!(o, "{v}").and_then(|_| o.flush()).is_err() {
            break;
        }
    }
}
