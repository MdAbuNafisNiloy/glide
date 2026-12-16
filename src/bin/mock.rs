//! glide-mock: a fake model server for testing Glide with no API key and no cost.
//! Speaks the OpenAI chat format (streaming and not), OpenAI Decisions and
//! Gemini Decisions. Its "planner" reads Glide's element list and builds a
//! plan from simple rules, so a real agent loop can run end to end.
//!
//!   glide-mock [port]      (default 8787)
//!
//! Every request is printed with its size so you can see what Glide sends.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};

static N: AtomicU64 = AtomicU64::new(0);

fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "8787".into());
    let server = tiny_http::Server::http(format!("127.0.0.1:{port}")).expect("bind");
    eprintln!("glide-mock listening on http://127.0.0.1:{port}");
    for mut req in server.incoming_requests() {
        let mut body = String::new();
        let _ = req.as_reader().read_to_string(&mut body);
        let url = req.url().to_string();
        let n = N.fetch_add(1, Ordering::SeqCst) + 1;
        let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let has_image = body.contains("data:image/jpeg") || body.contains("\"input_image\"") || body.contains("\"type\":\"image\"");
        eprintln!("#{n} {} {url}  {} bytes{}", req.method(), body.len(), if has_image { " (with screenshot)" } else { "" });
        let resp = if url.ends_with("/models") {
            json_resp(json!({"data":[{"id":"mock-planner"},{"id":"mock-decider"}]}))
        } else if url.contains("/chat/completions") {
            chat(&v)
        } else if url.contains("v1beta/decisions") {
            json_resp(gemini_decide(&v))
        } else if url.contains("/decisions") {
            json_resp(openai_decide(&v))
        } else {
            tiny_http::Response::from_string("not found").with_status_code(404).boxed()
        };
        let _ = req.respond(resp);
    }
}

fn json_resp(v: Value) -> tiny_http::ResponseBox {
    tiny_http::Response::from_string(v.to_string()).with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap()).boxed()
}

fn last_user_text(v: &Value) -> String {
    let msgs = v["messages"].as_array().cloned().unwrap_or_default();
    let m = msgs.iter().rev().find(|m| m["role"] == "user").cloned().unwrap_or(Value::Null);
    match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

struct El {
    id: u32,
    role: String,
    name: String,
}

fn elements(obs: &str) -> Vec<El> {
    let mut v = vec![];
    for line in obs.lines() {
        let t = line.trim();
        let mut it = t.splitn(2, ' ');
        let id = match it.next().and_then(|x| x.parse::<u32>().ok()) {
            Some(i) => i,
            None => continue,
        };
        let rest = it.next().unwrap_or("");
        let role = rest.split_whitespace().next().unwrap_or("").to_string();
        let name = rest.split('"').nth(1).unwrap_or("").to_string();
        v.push(El { id, role, name });
    }
    v
}

fn quoted(task: &str) -> Vec<String> {
    task.split(['"', '\'', '“', '”']).enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, s)| s.to_string()).collect()
}

/// A rule-based planner standing in for the main model.
fn plan_for(user: &str) -> Value {
    let task = user.lines().next().unwrap_or("").trim_start_matches("Task:").trim().to_string();
    let tl = task.to_lowercase();
    let els = elements(user);
    let steps_done = user.contains("Steps done so far");
    let q = quoted(&task);
    if tl.starts_with("what") || tl.ends_with('?') {
        return json!({"say":"This is the mock model answering a question.","plan":[],"done":true});
    }
    if steps_done && !user.contains("failed") && !user.contains("not on screen") && !user.contains("declined") {
        return json!({"say":"All done.","plan":[],"done":true});
    }
    if user.contains("declined") {
        return json!({"say":"Okay, I left it unsent.","plan":[],"done":true});
    }
    let mut plan = vec![];
    // type text into the first editable field
    let typed_already = user.contains("Already done for the user: Typing");
    if (tl.contains("type") || tl.contains("write") || tl.contains("enter")) && !typed_already {
        let text = q.first().cloned().unwrap_or_else(|| "hello from Glide".into());
        if let Some(e) = els.iter().find(|e| matches!(e.role.as_str(), "text" | "entry" | "edit" | "input" | "textbox" | "terminal" | "document")) {
            plan.push(json!({"do":"click","id":e.id}));
        }
        plan.push(json!({"do":"type","text":text}));
    }
    // click a button named in the task (the last quoted word, or a capitalised word)
    let typing = tl.contains("type") || tl.contains("write") || tl.contains("enter");
    let want: Vec<String> = q.iter().skip(if typing { 1 } else { 0 }).cloned().collect();
    for w in want {
        if let Some(e) = els.iter().find(|e| e.name.eq_ignore_ascii_case(&w)) {
            plan.push(json!({"do":"click","id":e.id,"expect":format!("{} was pressed",w)}));
        } else {
            plan.push(json!({"do":"click","target":format!("{w} button"),"expect":format!("{} was pressed",w)}));
        }
    }
    if plan.is_empty() {
        if els.is_empty() {
            plan.push(json!({"do":"look"}));
        } else {
            plan.push(json!({"do":"note","text":"Mock planner: nothing to do here"}));
        }
    }
    json!({"say":"On it.","plan":plan,"done":true})
}

/// serde_json sorts keys; models put "say" first, so do the same.
fn ordered(v: &Value) -> String {
    format!("{{\"say\":{},\"plan\":{},\"done\":{}}}", v["say"], if v["plan"].is_null() { json!([]) } else { v["plan"].clone() }, v["done"])
}

/// Write a plan the way DeepSeek does when it ignores the JSON instruction:
/// native DSML tool-call markup with full-width bars.
fn as_dsml(v: &Value) -> String {
    let b = "｜DSML｜";
    let mut out = format!("<{b}function_calls>\n");
    for a in v["plan"].as_array().cloned().unwrap_or_default() {
        let kind = a["do"].as_str().unwrap_or("look").to_string();
        out.push_str(&format!("<{b}invoke name=\"{kind}\">\n"));
        for (k, val) in a.as_object().cloned().unwrap_or_default() {
            if k == "do" {
                continue;
            }
            let (s, is_str) = match &val {
                Value::String(s) => (s.clone(), true),
                o => (o.to_string(), false),
            };
            out.push_str(&format!("<{b}parameter name=\"{k}\" string=\"{is_str}\">{s}</{b}parameter>\n"));
        }
        out.push_str(&format!("</{b}invoke>\n"));
    }
    if v["done"] == true && v["plan"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
        out.push_str(&format!("<{b}invoke name=\"done\">\n<{b}parameter name=\"say\" string=\"true\">{}</{b}parameter>\n</{b}invoke>\n", v["say"].as_str().unwrap_or("Done.")));
    }
    out.push_str(&format!("</{b}function_calls>"));
    out
}

fn chat(v: &Value) -> tiny_http::ResponseBox {
    let user = last_user_text(v);
    eprintln!("   observation sent to the model:\n{}", user.lines().map(|l| format!("   | {l}")).collect::<Vec<_>>().join("\n"));
    let mode = std::env::var("GLIDE_MOCK_MODE").unwrap_or_default();
    if let Some(ms) = std::env::var("GLIDE_MOCK_DELAY_MS").ok().and_then(|d| d.parse::<u64>().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let plan = match mode.as_str() {
        // DeepSeek-style native markup instead of JSON
        "dsml" => as_dsml(&plan_for(&user)),
        // a model that keeps trying something that isn't there
        "stuck" => r#"{"say":"Trying the Frobnicate button.","plan":[{"do":"click","target":"Frobnicate button","expect":"frobnicated"}],"done":false}"#.to_string(),
        // a model that chats and never finishes
        "idle" => r#"{"say":"What would you like me to do?","plan":[],"done":false}"#.to_string(),
        _ => ordered(&plan_for(&user)),
    };
    let in_tok = (serde_json::to_string(v).unwrap_or_default().len() / 4) as u64;
    let out_tok = (plan.len() / 4) as u64;
    eprintln!("   plan: {plan}");
    if v["stream"] == true {
        let mut sse = String::new();
        let chars: Vec<char> = plan.chars().collect();
        for chunk in chars.chunks(12) {
            let s: String = chunk.iter().collect();
            sse.push_str(&format!("data: {}\n\n", json!({"choices":[{"delta":{"content":s}}]})));
        }
        sse.push_str(&format!("data: {}\n\n", json!({"choices":[],"usage":{"prompt_tokens":in_tok,"completion_tokens":out_tok}})));
        sse.push_str("data: [DONE]\n\n");
        tiny_http::Response::from_string(sse).with_header(tiny_http::Header::from_bytes("Content-Type", "text/event-stream").unwrap()).boxed()
    } else {
        json_resp(json!({"choices":[{"message":{"role":"assistant","content":plan}}],"usage":{"prompt_tokens":in_tok,"completion_tokens":out_tok}}))
    }
}

fn input_text(v: &Value) -> String {
    match &v["input"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .flat_map(|x| match x {
                Value::String(s) => vec![s.clone()],
                Value::Object(_) => {
                    let mut out = vec![];
                    if let Some(t) = x["text"].as_str() {
                        out.push(t.to_string());
                    }
                    if let Some(c) = x["content"].as_array() {
                        out.extend(c.iter().filter_map(|p| p["text"].as_str().map(String::from)));
                    }
                    out
                }
                _ => vec![],
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Choose the choice whose value or description shares the most words with the question/input.
fn best(choices: &[(String, String)], question: &str, input: &str) -> (String, f64) {
    let target: String = question.split('"').nth(1).unwrap_or("").to_lowercase();
    let mut best = ("none".to_string(), 0.0);
    for (val, desc) in choices {
        let d = desc.to_lowercase();
        let score = if !target.is_empty() {
            let t = target.replace(" button", "");
            if d.contains(&format!("\"{t}\"")) {
                1.0
            } else if d.contains(&t) {
                0.7
            } else {
                0.0
            }
        } else if val == "computer" {
            if input.to_lowercase().contains("open") || input.to_lowercase().contains("click") { 0.9 } else { 0.2 }
        } else if val == "knowledge" {
            if input.to_lowercase().starts_with("what") { 0.9 } else { 0.1 }
        } else {
            0.0
        };
        if score > best.1 {
            best = (val.clone(), score);
        }
    }
    if best.1 == 0.0 {
        return ("none".into(), 0.9);
    }
    (best.0, 0.95)
}

fn openai_decide(v: &Value) -> Value {
    let input = input_text(v);
    let mut answers = vec![];
    for q in v["questions"].as_array().cloned().unwrap_or_default() {
        let name = q["name"].as_str().unwrap_or("").to_string();
        let text = q["instructions"].as_str().or(q["question"].as_str()).or(q["text"].as_str()).unwrap_or("").to_string();
        eprintln!("   decision {}: {}", q["type"], text);
        match q["type"].as_str() {
            Some("choice") => {
                let ch: Vec<(String, String)> = q["choices"].as_array().cloned().unwrap_or_default().iter().map(|c| (c["value"].as_str().unwrap_or("").to_string(), c["description"].as_str().unwrap_or("").to_string())).collect();
                let (pick, conf) = best(&ch, &text, &input);
                eprintln!("     → {pick} ({conf})");
                answers.push(json!({"name":name,"type":"choice","choice":pick,"confidence":conf}));
            }
            _ => answers.push(json!({"name":name,"type":"predicate","probability":0.9})),
        }
    }
    json!({"answers":answers,"usage":{"input_tokens":input.len()/4,"output_tokens":0}})
}

fn gemini_decide(v: &Value) -> Value {
    let input = input_text(v);
    let mut answers = serde_json::Map::new();
    if let Some(qs) = v["questions"].as_object() {
        for (name, q) in qs {
            if q["type"].as_str() == Some("choice") || q.get("criteria").is_some() {
                let text = q["instructions"].as_str().unwrap_or("").to_string();
                let ch: Vec<(String, String)> = q["criteria"].as_object().map(|m| m.iter().map(|(k, d)| (k.clone(), d.as_str().unwrap_or("").to_string())).collect()).unwrap_or_default();
                let (pick, conf) = best(&ch, &text, &input);
                eprintln!("   decision choice {text} → {pick}");
                answers.insert(name.clone(), json!({"choice":pick,"confidence":conf}));
            } else {
                answers.insert(name.clone(), json!({"noul":0.9,"confidence":0.9}));
            }
        }
    }
    json!({"answers":answers,"usage":{"total_input_tokens":input.len()/4}})
}
