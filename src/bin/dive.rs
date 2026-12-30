use serde_json::{json, Value};
use std::io::Read;
use updraft::ipc::Client;

const USAGE: &str = "dive mcp                     MCP server for Claude Code
dive setup                   open the setup page
dive do \"SCRIPT\" [full|list|none]   run actions (use - to read the script from stdin)
dive look [FILE.jpg]         describe the screen, optionally saving the screenshot
dive ask \"TASK\"              hand a task to Claude and wait for it
dive snap FILE.png [plain]   picture of the screen with the overlay on it
dive hud STATE [TEXT]        show a state: bar, working, listening, ask, done, hidden
dive set KEY VALUE           change a setting
dive stop | toggle | boxes | status | restart | quit | prompt";

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let g = |i: usize| a.get(i).cloned().unwrap_or_default();
    match g(0).as_str() {
        "mcp" => return updraft::mcp::serve(),
        // Started by the app itself when another model than Claude is chosen.
        "agent" => return updraft::agent::serve(a),
        "setup" => {
            if let Err(e) = updraft::config::open_setup() {
                eprintln!("The setup page did not start: {e}");
                std::process::exit(1);
            }
            return;
        }
        "prompt" => return println!("{}", updraft::brain::describe()),
        "" | "help" | "-h" | "--help" => return println!("{USAGE}"),
        _ => {}
    }
    let mut c = match if g(0) == "quit" { Client::connect() } else { Client::ensure() } {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Updraft is not running: {e}");
            std::process::exit(1);
        }
    };
    let mut call = |v: Value| c.call(&v).unwrap_or_else(|e| json!({ "error": e.to_string() }));
    let show = |v: &Value| match v["text"].as_str().or(v["error"].as_str()) {
        Some(t) => println!("{t}"),
        None => println!("{v}"),
    };
    let save = |v: &Value, p: &str| {
        use base64::Engine;
        if let (false, Some(i)) = (p.is_empty(), v["image"].as_str()) {
            let _ = std::fs::write(p, base64::engine::general_purpose::STANDARD.decode(i).unwrap_or_default());
        }
    };
    match g(0).as_str() {
        "do" => {
            let mut s = g(1);
            if s == "-" {
                s.clear();
                let _ = std::io::stdin().read_to_string(&mut s);
            }
            let v = call(json!({ "op": "act", "script": s, "view": g(2) }));
            show(&v);
            save(&v, &g(3));
            if v["error"].is_string() || v["text"].as_str().map(|t| t.starts_with("FAILED")).unwrap_or(false) {
                std::process::exit(1);
            }
        }
        "look" => {
            let v = call(json!({ "op": "look" }));
            show(&v);
            save(&v, &g(1));
        }
        "ask" => {
            show(&call(json!({ "op": "ask", "text": g(1) })));
            std::thread::sleep(std::time::Duration::from_millis(300));
            loop {
                let v = call(json!({ "op": "status" }));
                if v["busy"] != true {
                    println!("{}", v["last"]);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        "snap" => {
            let p = std::path::absolute(g(1)).unwrap_or_default();
            show(&call(json!({ "op": "snap", "path": p, "plain": g(2) == "plain" })));
        }
        "hud" => show(&call(json!({ "op": "hud", "state": g(1), "text": g(2), "level": g(3).parse::<f64>().ok() }))),
        "set" => {
            let v: Value = serde_json::from_str(&g(2)).unwrap_or(json!(g(2)));
            show(&call(json!({ "op": "set", "key": g(1), "value": v })));
        }
        o @ ("stop" | "toggle" | "listen" | "boxes" | "status" | "restart" | "quit") => show(&call(json!({ "op": o }))),
        _ => println!("{USAGE}"),
    }
}
