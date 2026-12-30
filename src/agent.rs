//! `dive agent`: stands in for `claude -p` when another model is chosen. It reads and writes the same lines of
//! JSON, so the app treats both alike, and talks to an OpenAI-compatible API.
use crate::ipc::Client;
use crate::{config, mcp, provider};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::*;

/// Pictures of the screen kept in the conversation. Older ones say little and cost a lot.
const PICTURES: usize = 3;
/// Replies with actions in one turn, so that a model going round in circles ends.
const ROUNDS: u32 = 80;

enum Ev {
    In(Value),
    Closed,
    Chunk(u64, Value),
    End(u64, Result<(), String>),
    Tool(Value),
}

fn out(v: Value) {
    let mut o = std::io::stdout().lock();
    if writeln!(o, "{v}").and_then(|_| o.flush()).is_err() {
        std::process::exit(0);
    }
}

fn event(e: Value) {
    out(json!({ "type": "stream_event", "event": e }));
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// A message as Claude Code takes it, turned into one for the API.
pub fn convert(content: &Value, vision: bool) -> Value {
    let Some(parts) = content.as_array() else { return content.clone() };
    let v: Vec<Value> = parts
        .iter()
        .filter_map(|p| match p["type"].as_str() {
            Some("text") => Some(json!({ "type": "text", "text": p["text"] })),
            Some("image") if vision => Some(picture(p["source"]["data"].as_str()?)),
            _ => None,
        })
        .collect();
    json!(v)
}

fn picture(data: &str) -> Value {
    json!({ "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{data}") } })
}

/// Leave only the latest pictures in place.
pub fn thin(history: &mut [Value]) {
    let mut seen = 0;
    for m in history.iter_mut().rev() {
        let Some(parts) = m["content"].as_array_mut() else { continue };
        for p in parts.iter_mut().rev() {
            if p["type"] == "image_url" {
                seen += 1;
                if seen > PICTURES {
                    *p = json!({ "type": "text", "text": "(an earlier picture of the screen)" });
                }
            }
        }
    }
}

/// One tool call, put together from the pieces as they arrive.
#[derive(Default, Clone, Debug)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: String,
    /// Whatever else came with it. Some services want it back.
    extra: Value,
    announced: bool,
}

/// One reply as it streams in.
#[derive(Default)]
pub struct Reply {
    pub text: String,
    thought: String,
    pub calls: Vec<Call>,
    tokens: u64,
    begun: bool,
}

impl Reply {
    /// Take in a piece, and give back what the app should hear about it.
    pub fn take(&mut self, v: &Value, seen: u64) -> Vec<Value> {
        let mut say = vec![];
        if let Some(n) = v["usage"]["prompt_tokens"].as_u64() {
            self.tokens = n;
        }
        let d = &v["choices"][0]["delta"];
        if d.is_null() {
            return say;
        }
        if !self.begun {
            self.begun = true;
            say.push(json!({ "type": "message_start", "message": { "usage": { "input_tokens": seen } } }));
        }
        if let Some(t) = d["reasoning_content"].as_str() {
            self.thought.push_str(t);
        }
        if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            say.push(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": t } }));
        }
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let i = c["index"].as_u64().unwrap_or(self.calls.len().saturating_sub(1) as u64) as usize;
            if i >= 32 {
                continue;
            }
            if self.calls.len() <= i {
                self.calls.resize(i + 1, Call::default());
            }
            let call = &mut self.calls[i];
            if let Some(x) = c["id"].as_str() {
                call.id = x.to_string();
            }
            if let Some(x) = c["function"]["name"].as_str() {
                call.name.push_str(x);
            }
            if !c["extra_content"].is_null() {
                call.extra = c["extra_content"].clone();
            }
            let new = c["function"]["arguments"].as_str().unwrap_or("");
            call.args.push_str(new);
            // Actions run while they are still being written, so pass them on as they come.
            let piece = if !call.announced && !call.name.is_empty() {
                call.announced = true;
                say.push(json!({ "type": "content_block_start", "index": i + 1, "content_block": { "type": "tool_use", "name": format!("mcp__updraft__{}", call.name) } }));
                call.args.clone()
            } else if call.announced {
                new.to_string()
            } else {
                String::new()
            };
            if !piece.is_empty() {
                say.push(json!({ "type": "content_block_delta", "index": i + 1, "delta": { "type": "input_json_delta", "partial_json": piece } }));
            }
        }
        say
    }

    fn message(&self) -> Value {
        let mut m = json!({ "role": "assistant", "content": self.text });
        if !self.calls.is_empty() {
            m["tool_calls"] = json!(self
                .calls
                .iter()
                .map(|c| {
                    let mut v = json!({ "id": c.id, "type": "function", "function": { "name": c.name, "arguments": c.args } });
                    if !c.extra.is_null() {
                        v["extra_content"] = c.extra.clone();
                    }
                    v
                })
                .collect::<Vec<_>>());
            if !self.thought.is_empty() {
                m["reasoning_content"] = json!(self.thought);
            }
        }
        m
    }
}

/// Say in the request how much to think. Services differ, so `refused` moves on to the next way of saying it.
fn thinking(body: &mut Value, think: bool, effort: &str, refused: u8) {
    match (think, refused) {
        (true, 0) if !effort.is_empty() => body["reasoning_effort"] = json!(effort),
        (false, 0) => body["thinking"] = json!({ "type": "disabled" }),
        (false, 1) => body["reasoning_effort"] = json!("none"),
        _ => {}
    }
}

struct Agent {
    rx: Receiver<Ev>,
    tx: Sender<Ev>,
    tools: Option<(Sender<(String, Value)>, Value)>,
    history: Vec<Value>,
    /// Said while a turn was running.
    queue: VecDeque<Value>,
    base: String,
    key: String,
    model: String,
    vision: bool,
    effort: String,
    think: bool,
    /// How many ways of saying how much to think the service has turned down.
    refused: u8,
    session: String,
    tokens: u64,
    n: u64,
}

impl Agent {
    fn control(&mut self, v: &Value) -> bool {
        match v["request"]["subtype"].as_str() {
            Some("interrupt") => true,
            Some("apply_flag_settings") => {
                if let Some(e) = v["request"]["settings"]["effortLevel"].as_str() {
                    self.effort = e.to_string();
                }
                false
            }
            _ => false,
        }
    }

    /// Something from the app while busy. True for "stop what you are doing".
    fn meanwhile(&mut self, v: Value) -> bool {
        if v["type"] == "control_request" {
            return self.control(&v);
        }
        if v["type"] == "user" {
            self.queue.push_back(v);
        }
        false
    }

    fn add(&mut self, v: &Value) {
        let content = convert(&v["message"]["content"], self.vision);
        self.history.push(json!({ "role": "user", "content": content }));
    }

    fn ask(&mut self) {
        self.n += 1;
        thin(&mut self.history);
        let mut body = json!({ "model": self.model, "messages": self.history, "stream": true, "stream_options": { "include_usage": true } });
        if let Some((_, t)) = &self.tools {
            body["tools"] = t.clone();
        }
        thinking(&mut body, self.think, &self.effort, self.refused);
        let (tx, n, url, key, session) = (self.tx.clone(), self.n, format!("{}/chat/completions", self.base), self.key.clone(), self.session.clone());
        std::thread::spawn(move || {
            let r = stream(&url, &key, &session, body.to_string(), &|v| tx.send(Ev::Chunk(n, v)).is_ok());
            let _ = tx.send(Ev::End(n, r));
        });
    }

    fn turn(&mut self) {
        let mut rounds = 0;
        let mut said = String::new();
        'again: loop {
            while let Some(v) = self.queue.pop_front() {
                self.add(&v);
                out(json!({ "type": "user", "isReplay": true, "message": v["message"] }));
            }
            self.ask();
            let mut reply = Reply::default();
            loop {
                match self.rx.recv() {
                    Ok(Ev::Chunk(n, v)) if n == self.n => reply.take(&v, self.tokens).into_iter().for_each(event),
                    Ok(Ev::End(n, r)) if n == self.n => match r {
                        Ok(()) => break,
                        // There are two ways of asking for no thinking, and one for a level.
                        Err(e) if self.refused < if self.think { 1 } else { 2 } && e.contains("answered 400") => {
                            self.refused += 1;
                            continue 'again;
                        }
                        Err(e) => return done("error_during_execution", &e, true, rounds),
                    },
                    Ok(Ev::In(v)) => {
                        if self.meanwhile(v) {
                            // Whatever was half written is dropped, so the conversation stays well formed.
                            self.n += 1;
                            return done("error_during_execution", &said, false, rounds);
                        }
                    }
                    Ok(Ev::Closed) | Err(_) => std::process::exit(0),
                    _ => {}
                }
            }
            if reply.tokens > 0 {
                self.tokens = reply.tokens;
            }
            for (i, c) in reply.calls.iter_mut().enumerate() {
                if c.id.is_empty() {
                    c.id = format!("call_{}_{i}", self.n);
                }
            }
            self.history.push(reply.message());
            if !reply.text.trim().is_empty() {
                said = reply.text.trim().to_string();
            }
            rounds += 1;
            if reply.calls.is_empty() {
                if said.is_empty() && reply.thought.is_empty() && reply.text.is_empty() {
                    return done("error_during_execution", "the model sent an empty reply", true, rounds);
                }
                return done("success", reply.text.trim(), false, rounds);
            }
            let mut stop = false;
            let mut pictures = vec![];
            for c in &reply.calls {
                let r = if stop { json!({ "error": "stopped" }) } else { self.run(c, &mut stop) };
                let text = r["error"].as_str().or(r["text"].as_str()).unwrap_or("done");
                self.history.push(json!({ "role": "tool", "tool_call_id": c.id, "content": text }));
                if let (true, Some(i)) = (self.vision, r["image"].as_str()) {
                    pictures.push(picture(i));
                }
            }
            if !pictures.is_empty() {
                pictures.insert(0, json!({ "type": "text", "text": "The screen as it is after that:" }));
                self.history.push(json!({ "role": "user", "content": pictures }));
            }
            if stop || rounds >= ROUNDS {
                return done("error_during_execution", &said, false, rounds);
            }
        }
    }

    fn run(&mut self, c: &Call, stop: &mut bool) -> Value {
        let Some((call, _)) = &self.tools else { return json!({ "error": "there are no tools here" }) };
        let Ok(a) = serde_json::from_str::<Value>(if c.args.trim().is_empty() { "{}" } else { &c.args }) else {
            return json!({ "error": "the arguments were not valid JSON" });
        };
        if call.send((c.name.clone(), a)).is_err() {
            return json!({ "error": "Updraft is not running" });
        }
        loop {
            match self.rx.recv() {
                Ok(Ev::Tool(v)) => return v,
                Ok(Ev::In(v)) => *stop |= self.meanwhile(v),
                Ok(Ev::Closed) | Err(_) => std::process::exit(0),
                _ => {}
            }
        }
    }
}

fn done(subtype: &str, text: &str, is_error: bool, turns: u32) {
    out(json!({ "type": "result", "subtype": subtype, "result": text, "is_error": is_error, "num_turns": turns }));
}

/// Read a streamed reply, handing over each piece.
fn stream(url: &str, key: &str, session: &str, body: String, piece: &dyn Fn(Value) -> bool) -> Result<(), String> {
    let mut q = provider::http().post(url).header("content-type", "application/json").header("user-agent", provider::AGENT).header("x-opencode-session", session);
    if !key.is_empty() {
        q = q.header("authorization", format!("Bearer {key}"));
    }
    let r = q.send(body).map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    let mut r = r.into_body();
    if status != 200 {
        let t = r.read_to_string().unwrap_or_default();
        let t = if key.is_empty() { t } else { t.replace(key, "***") };
        let auth = if status == 401 || status == 403 { "the API key was refused (auth), " } else { "" };
        return Err(format!("{auth}the service answered {status}: {}", crate::util::clip(&t, 200)));
    }
    let mut any = false;
    for l in BufReader::new(r.into_reader()).lines() {
        let l = l.map_err(|e| e.to_string())?;
        let Some(d) = l.strip_prefix("data:").map(str::trim) else { continue };
        if d == "[DONE]" {
            break;
        }
        let Ok(v) = serde_json::from_str::<Value>(d) else { continue };
        if let Some(e) = v["error"]["message"].as_str() {
            return Err(e.to_string());
        }
        any = true;
        if !piece(v) {
            break;
        }
    }
    if any { Ok(()) } else { Err("the service sent nothing back".into()) }
}

/// The tools run in the app, the same way they do for Claude Code.
fn tool_runner(tx: Sender<Ev>) -> Sender<(String, Value)> {
    let (call, calls) = channel::<(String, Value)>();
    std::thread::spawn(move || {
        let mut link: Option<Client> = None;
        for (name, a) in calls {
            let q = match name.as_str() {
                "act" => json!({ "op": "act", "script": a["script"], "view": a["view"], "brain": true }),
                "look" => json!({ "op": "look", "region": a["region"] }),
                _ => {
                    let _ = tx.send(Ev::Tool(json!({ "error": format!("there is no tool {name}") })));
                    continue;
                }
            };
            if link.is_none() {
                link = Client::ensure().ok();
            }
            let r = match link.as_mut().map(|l| l.call(&q)) {
                Some(Ok(r)) => r,
                _ => {
                    link = None;
                    json!({ "error": "Updraft closed the connection" })
                }
            };
            let _ = tx.send(Ev::Tool(r));
        }
    });
    call
}

fn declarations() -> Value {
    json!(mcp::tools()
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| json!({ "type": "function", "function": { "name": t["name"], "description": t["description"], "parameters": t["inputSchema"] } }))
        .collect::<Vec<_>>())
}

pub fn serve(args: Vec<String>) {
    let (tx, rx) = channel();
    let input = tx.clone();
    std::thread::spawn(move || {
        for l in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&l) {
                if input.send(Ev::In(v)).is_err() {
                    return;
                }
            }
        }
        let _ = input.send(Ev::Closed);
    });
    // Without tools this is the watcher behind `wait until`.
    let watching = arg(&args, "--mcp-config").is_none();
    let vision = config::get("api_vision").as_bool() != Some(false);
    let mut system = arg(&args, "--system-prompt").unwrap_or_default().replace("You are Claude, operating", "You are the assistant operating");
    if !vision {
        system.push_str("\n\nYou cannot see pictures. Work from the list of elements and the text on screen, and say so when a task needs eyes.");
    }
    let mut a = Agent {
        tools: (!watching).then(|| (tool_runner(tx.clone()), declarations())),
        rx,
        tx,
        history: vec![json!({ "role": "system", "content": system })],
        queue: VecDeque::new(),
        base: config::text("api_base").trim_end_matches('/').to_string(),
        key: provider::key_for(&config::text("api_base")),
        model: config::text("api_model"),
        vision,
        effort: arg(&args, "--effort").unwrap_or_default(),
        think: config::get("api_thinking").as_bool() != Some(false),
        refused: 0,
        session: format!("updraft-{}-{}", std::process::id(), std::time::UNIX_EPOCH.elapsed().map(|d| d.as_nanos()).unwrap_or(0)),
        tokens: 0,
        n: 0,
    };
    out(json!({ "type": "system", "subtype": "init", "mcp_servers": [] }));
    loop {
        if a.queue.is_empty() {
            match a.rx.recv() {
                Ok(Ev::In(v)) if v["type"] == "control_request" => {
                    a.control(&v);
                    continue;
                }
                Ok(Ev::In(v)) if v["type"] == "user" => a.add(&v),
                Ok(Ev::Closed) | Err(_) => return,
                _ => continue,
            }
        }
        if watching {
            if !a.vision {
                done("success", "stuck: this model cannot see pictures, use wait \"text\"", false, 1);
                continue;
            }
            // Each look stands on its own.
            if a.history.len() > 2 {
                a.history.drain(1..a.history.len() - 1);
            }
        }
        a.turn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_a_streamed_tool_call_together() {
        let mut r = Reply::default();
        let chunk = |d: Value| json!({ "choices": [{ "delta": d }] });
        let first = r.take(&chunk(json!({ "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "act", "arguments": "{\"script\": \"say Hi" } }] })), 7);
        let second = r.take(&chunk(json!({ "tool_calls": [{ "index": 0, "function": { "arguments": "\\nlook\"}" } }] })), 7);
        assert_eq!(first[0]["type"], "message_start");
        assert_eq!(first[1]["content_block"]["name"], "mcp__updraft__act");
        assert_eq!(first[2]["delta"]["partial_json"], "{\"script\": \"say Hi");
        assert_eq!(second[0]["delta"]["partial_json"], "\\nlook\"}");
        assert_eq!(r.calls[0].args, "{\"script\": \"say Hi\\nlook\"}");
        assert_eq!(r.message()["tool_calls"][0]["id"], "c1");
    }

    #[test]
    fn asks_for_no_thinking_two_ways() {
        let say = |think, refused| {
            let mut b = json!({});
            thinking(&mut b, think, "low", refused);
            b
        };
        assert_eq!(say(true, 0), json!({ "reasoning_effort": "low" }));
        assert_eq!(say(false, 0), json!({ "thinking": { "type": "disabled" } }));
        assert_eq!(say(false, 1), json!({ "reasoning_effort": "none" }));
        assert_eq!((say(true, 1), say(false, 2)), (json!({}), json!({})));
    }

    #[test]
    fn keeps_only_the_latest_pictures() {
        let mut h: Vec<Value> = (0..5).map(|i| json!({ "role": "user", "content": [picture(&i.to_string())] })).collect();
        thin(&mut h);
        let kept: Vec<bool> = h.iter().map(|m| m["content"][0]["type"] == "image_url").collect();
        assert_eq!(kept, vec![false, false, true, true, true]);
    }

    #[test]
    fn leaves_pictures_out_for_models_that_cannot_see() {
        let c = json!([{ "type": "image", "source": { "data": "AA" } }, { "type": "text", "text": "hi" }]);
        assert_eq!(convert(&c, false).as_array().unwrap().len(), 1);
        assert_eq!(convert(&c, true)[0]["image_url"]["url"], "data:image/jpeg;base64,AA");
    }
}
