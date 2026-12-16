//! The compact JSON plan format the main model answers with, plus a streaming
//! parser that hands over each action as soon as its JSON object is complete,
//! so the first click can happen while the rest of the plan is still arriving.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Action {
    #[serde(rename = "do", default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y2: Option<f64>,
    /// label of the element to click when it isn't on screen yet ("Compose button")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dy: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dx: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r: Option<f64>,
    /// what should be true after this action (checked by the decision model)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<String>,
    /// set by the model when the action sends, pays, deletes or can't be undone
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risky: Option<String>,
    /// press Enter after typing
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<bool>,
    /// sub-operation for clipboard ("read"|"write") or window ("minimize"|"maximize"|"snap_left"|"snap_right"|"close")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// fact text for remember / forget
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<String>,
    /// delay in seconds for remind / timer
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_secs: Option<u64>,
    /// spoken alert message for watch
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub say: Option<String>,
    /// polyline points [[x1,y1],[x2,y2],...] for fast continuous drawing strokes
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
    /// styling fields for the "output" action (Glide controlling its own on-screen reply card)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<bool>,
    /// repeat count (1..=60) and interval_ms for rapid key/click/scroll bursts (300+ actions/min)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeat: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    /// optional key to press immediately when wait_visual triggers (e.g. "space" to pause video)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub then_key: Option<String>,
}

impl Action {
    pub fn simple(kind: &str) -> Action {
        Action { kind: kind.into(), ..Default::default() }
    }

    /// Short human description for the panel and the action log.
    pub fn describe(&self) -> String {
        let k = self.kind.as_str();
        let at = || {
            if let Some(id) = self.id {
                format!("#{id}")
            } else if let Some(t) = &self.target {
                format!("\"{t}\"")
            } else if let (Some(x), Some(y)) = (self.x, self.y) {
                format!("({x:.0},{y:.0})")
            } else {
                String::new()
            }
        };
        match k {
            "click" => format!("click {}{}", at(), if self.n.unwrap_or(1) > 1 { " twice" } else { "" }),
            "type" => format!("type \"{}\"{}", clip(self.text.as_deref().unwrap_or(""), 40), if self.enter == Some(true) { " + Enter" } else { "" }),
            "key" => format!("press {}", self.keys.as_deref().unwrap_or("")),
            "scroll" => format!("scroll {}", self.dy.unwrap_or(0)),
            "stroke" => format!("draw stroke ({} pts)", self.points.as_ref().map(|v| v.len()).unwrap_or(0)),
            "open" => format!(
                "open {}{}",
                self.app.as_deref().or(self.url.as_deref()).or(self.path.as_deref()).unwrap_or(""),
                self.browser.as_ref().map(|b| format!(" in {b}")).unwrap_or_default()
            ),
            "focus" => format!("switch to \"{}\"", self.window.as_deref().unwrap_or("")),
            "shell" => format!("run `{}`", clip(self.cmd.as_deref().unwrap_or(""), 60)),
            "wait" => format!("wait {}ms", self.ms.unwrap_or(500)),
            "note" | "say" | "point" | "circle" => format!("guide \"{}\"", clip(self.text.as_deref().unwrap_or(""), 40)),
            "read" => "read active window text".into(),
            "clipboard" => format!("clipboard {}", self.op.as_deref().unwrap_or("read")),
            "window" => format!("window {} {}", self.op.as_deref().unwrap_or(""), self.window.as_deref().unwrap_or("")).trim().to_string(),
            "remember" => format!("remember \"{}\"", clip(self.fact.as_deref().or(self.text.as_deref()).unwrap_or(""), 40)),
            "forget" => format!("forget \"{}\"", clip(self.fact.as_deref().or(self.text.as_deref()).unwrap_or(""), 40)),
            "remind" | "timer" => format!("remind in {}s: {}", self.in_secs.unwrap_or(60), clip(self.text.as_deref().unwrap_or("Timer"), 30)),
            "watch" => format!("watch \"{}\"", clip(self.expect.as_deref().or(self.window.as_deref()).unwrap_or("window"), 35)),
            "wait_visual" => format!("wait for \"{}\"", clip(self.expect.as_deref().unwrap_or("visual change"), 38)),
            "output" => format!("update output {}", self.op.as_deref().unwrap_or("style")).trim().to_string(),
            other => format!("{other} {}", at()),
        }
    }
}

pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub say: Option<String>,
    pub actions: Vec<Action>,
    pub done: bool,
    pub ask: Option<String>,
    pub check: Option<String>,
}

pub fn parse_plan(text: &str) -> Option<Plan> {
    // Some models (DeepSeek, Qwen, Claude-style) answer with their own native
    // tool-call markup instead of the JSON we asked for. Read that too.
    if has_markup(text) {
        return native_calls(text);
    }
    let v = extract_json(text)?;
    if v.get("plan").is_none() && v.get("actions").is_none() && v.get("say").is_none() && v.get("done").is_none() {
        if let Some(p) = tool_call_json(&v) {
            return Some(p);
        }
    }
    let mut p = Plan {
        say: v["say"].as_str().filter(|s| !s.trim().is_empty()).map(|s| s.to_string()),
        done: v["done"].as_bool().unwrap_or(false),
        ask: v["ask"].as_str().filter(|s| !s.trim().is_empty()).map(|s| s.to_string()),
        check: v["check"].as_str().filter(|s| !s.trim().is_empty()).map(|s| s.to_string()),
        actions: vec![],
    };
    for a in v["plan"].as_array().or(v["actions"].as_array()).cloned().unwrap_or_default() {
        if let Ok(act) = serde_json::from_value::<Action>(normalize(a)) {
            if !act.kind.is_empty() {
                p.actions.push(act);
            }
        }
    }
    Some(p)
}

/// Accept a few spellings small models like to use.
pub fn normalize(mut a: Value) -> Value {
    if a.get("do").is_none() {
        for k in ["action", "type", "t", "op"] {
            if let Some(v) = a.get(k).cloned() {
                if v.is_string() {
                    if let Some(o) = a.as_object_mut() {
                        o.insert("do".into(), v);
                        if k == "type" {
                            o.remove("type");
                        }
                    }
                    break;
                }
            }
        }
    }
    if let Some(o) = a.as_object_mut() {
        // numbers sent as strings
        for k in ["id", "n", "dy", "dx", "ms", "in_secs"] {
            if let Some(Value::String(s)) = o.get(k).cloned() {
                if let Ok(n) = s.trim().trim_start_matches('#').parse::<i64>() {
                    o.insert(k.into(), Value::from(n));
                } else if k == "id" {
                    o.remove("id");
                    o.entry("target").or_insert(Value::String(s));
                }
            }
        }
        if let Some(Value::Array(keys)) = o.get("keys").cloned() {
            let joined = keys.iter().filter_map(|k| k.as_str()).collect::<Vec<_>>().join("+");
            o.insert("keys".into(), Value::String(joined));
        }
    }
    a
}

/// Find the first JSON object in a model reply (handles ```json fences and chatter).
pub fn extract_json(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        if v.is_object() {
            return Some(v);
        }
    }
    let bytes = t.as_bytes();
    let mut start = None;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => {
                if depth == 0 {
                    start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = start {
                        if let Ok(v) = serde_json::from_str::<Value>(&t[s..=i]) {
                            return Some(v);
                        }
                    }
                    start = None;
                }
                if depth < 0 {
                    depth = 0;
                }
            }
            _ => {}
        }
    }
    None
}

// ------------------------------------------------------------ native tool calls

/// Does this reply contain a model's native tool-call markup rather than our JSON?
pub fn has_markup(t: &str) -> bool {
    let l = t.to_lowercase();
    l.contains("dsml") || l.contains("<｜") || l.contains("<|") || l.contains("tool▁call") || l.contains("<invoke") || l.contains("<tool_call") || l.contains("<function_call") || l.contains("</parameter")
}

/// Remove DeepSeek's special markers so `<｜DSML｜invoke name="x">` reads `<invoke name="x">`.
fn strip_markers(t: &str) -> String {
    let mut s = t.replace('｜', "|").replace('▁', "_");
    for m in ["|DSML|", "|dsml|"] {
        s = s.replace(m, "");
    }
    // <|tool_calls_begin|>, <|tool_call_end|> ... -> drop
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    while let Some(i) = rest.find("<|") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("|>") {
            Some(j) => {
                out.push('\n');
                rest = &rest[i + 2 + j + 2..];
            }
            None => {
                rest = &rest[i + 2..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let k = format!("{name}=\"");
    let i = tag.find(&k)? + k.len();
    let j = tag[i..].find('"')?;
    Some(tag[i..i + j].to_string())
}

fn param_value(v: &str) -> Value {
    let t = v.trim();
    if let Ok(x) = serde_json::from_str::<Value>(t) {
        if !x.is_string() {
            return x;
        }
    }
    Value::String(t.to_string())
}

/// Turn `{name, arguments}` into one action (or a whole plan, if that's what it holds).
fn call_to_plan(name: &str, args: serde_json::Map<String, Value>, p: &mut Plan) {
    let n = name.trim().to_lowercase();
    let mut args = args;
    // a tool named "plan"/"respond"/"answer" carrying our own fields
    if let Some(Value::Array(steps)) = args.get("plan").or(args.get("actions")).cloned() {
        for a in steps {
            if let Ok(act) = serde_json::from_value::<Action>(normalize(a)) {
                if !act.kind.is_empty() {
                    p.actions.push(act);
                }
            }
        }
    }
    for k in ["say", "message", "reply", "answer", "content"] {
        if let Some(Value::String(s)) = args.get(k) {
            if p.say.is_none() && !s.trim().is_empty() && !matches!(n.as_str(), "type" | "note") {
                p.say = Some(s.clone());
            }
        }
    }
    if let Some(Value::Bool(true)) = args.get("done") {
        p.done = true;
    }
    if let Some(Value::String(q)) = args.get("ask") {
        p.ask = Some(q.clone());
    }
    if matches!(n.as_str(), "plan" | "respond" | "answer" | "reply" | "final" | "finish" | "done" | "say_to_user") {
        if n == "done" || n == "finish" || n == "final" {
            p.done = true;
        }
        return;
    }
    // generic tool names with the action kind inside ("computer", "do", "action")
    let kind = if matches!(n.as_str(), "do" | "action" | "computer" | "computer_use" | "act" | "tool") {
        args.get("do").or(args.get("action")).or(args.get("type")).and_then(|v| v.as_str()).map(String::from).unwrap_or_default()
    } else {
        n.clone()
    };
    if kind.is_empty() {
        return;
    }
    args.remove("action");
    args.insert("do".into(), Value::String(kind));
    if let Ok(act) = serde_json::from_value::<Action>(normalize(Value::Object(args))) {
        p.actions.push(act);
    }
}

fn tool_call_json(v: &Value) -> Option<Plan> {
    let f = v.get("function").unwrap_or(v);
    let name = f.get("name")?.as_str()?;
    let args = f.get("arguments").or(f.get("parameters")).or(f.get("input")).cloned().unwrap_or(Value::Null);
    let args = match args {
        Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(Value::Null),
        x => x,
    };
    let mut p = Plan::default();
    call_to_plan(name, args.as_object().cloned().unwrap_or_default(), &mut p);
    Some(p)
}

/// Parse DeepSeek DSML, Claude-style `<invoke>` XML, `<tool_call>{json}</tool_call>`
/// and DeepSeek's older `<|tool_call_begin|>` format into a plan.
pub fn native_calls(text: &str) -> Option<Plan> {
    let s = strip_markers(text);
    let mut p = Plan::default();
    // 1) <invoke name="x"> <parameter name="k">v</parameter> ... </invoke>
    let mut rest = s.as_str();
    while let Some(i) = rest.find("<invoke") {
        let after = &rest[i..];
        let tag_end = after.find('>').unwrap_or(after.len().saturating_sub(1));
        let tag = &after[..=tag_end.min(after.len() - 1)];
        let name = attr(tag, "name").unwrap_or_default();
        let body_start = (tag_end + 1).min(after.len());
        let end = after.find("</invoke").or_else(|| after[body_start..].find("<invoke").map(|x| x + body_start)).unwrap_or(after.len());
        let body = &after[body_start..end.max(body_start)];
        let mut args = serde_json::Map::new();
        // a stray value straight after the invoke tag ("<invoke name=do>drag</parameter>")
        let lead = body.split('<').next().unwrap_or("").trim();
        if !lead.is_empty() {
            args.insert("do".into(), Value::String(lead.to_string()));
        }
        let mut b = body;
        while let Some(j) = b.find("<parameter") {
            let pa = &b[j..];
            let te = match pa.find('>') {
                Some(x) => x,
                None => break,
            };
            let k = attr(&pa[..te], "name").unwrap_or_default();
            let ve = pa[te + 1..].find("</parameter").or_else(|| pa[te + 1..].find('<')).unwrap_or(pa.len() - te - 1);
            let v = &pa[te + 1..te + 1 + ve];
            if !k.is_empty() {
                args.insert(k, param_value(v));
            }
            b = &pa[te + 1 + ve..];
        }
        call_to_plan(&name, args, &mut p);
        rest = &after[end.max(1)..];
    }
    // 2) <tool_call>{...}</tool_call> and bare {"name":..,"arguments":..} blocks
    if p.actions.is_empty() && p.say.is_none() && !p.done {
        let mut r = s.as_str();
        while let Some(v) = extract_json(r) {
            let raw = v.to_string();
            if let Some(q) = tool_call_json(&v) {
                p.actions.extend(q.actions);
                p.say = p.say.or(q.say);
                p.done |= q.done;
            } else if v.get("plan").is_some() || v.get("say").is_some() {
                let q = parse_plan(&raw).unwrap_or_default();
                p.actions.extend(q.actions);
                p.say = p.say.or(q.say);
                p.done |= q.done;
            }
            // move past this object
            let key = v.as_object().and_then(|o| o.keys().next().cloned()).unwrap_or_default();
            match r.find(&format!("\"{key}\"")) {
                Some(i) => r = &r[i + key.len() + 2..],
                None => break,
            }
            if !r.contains('{') {
                break;
            }
        }
        // DeepSeek's older form: function<sep>name\n```json\n{args}\n```
        if p.actions.is_empty() {
            for part in s.split("function").skip(1) {
                let part = part.trim_start_matches(['|', '>', '_', ' ']);
                let name: String = part.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if let (false, Some(v)) = (name.is_empty(), extract_json(part)) {
                    call_to_plan(&name, v.as_object().cloned().unwrap_or_default(), &mut p);
                }
            }
        }
    }
    // any plain prose outside the markup can be the "say"
    if p.say.is_none() {
        let prose = clean_text(&s);
        if !prose.is_empty() {
            p.say = Some(prose);
        }
    }
    if p.actions.is_empty() && p.say.is_none() && !p.done && p.ask.is_none() {
        return None;
    }
    Some(p)
}

/// Text safe to show and speak: no tool-call markup, tags, JSON or shell code.
/// Returns an empty string when nothing readable is left.
pub fn clean_text(t: &str) -> String {
    let s = strip_markers(t);
    // drop <...> tags and everything inside invoke/parameter blocks
    let mut out = String::new();
    let mut depth_block = 0i32;
    let mut rest = s.as_str();
    while let Some(i) = rest.find('<') {
        if depth_block == 0 {
            out.push_str(&rest[..i]);
        }
        let after = &rest[i..];
        let close = match after.find('>') {
            Some(c) => c,
            None => {
                rest = "";
                break;
            }
        };
        let tag = after[1..close].trim().to_lowercase();
        let opens = ["invoke", "parameter", "tool_call", "function_call", "calls", "function_calls", "tool_calls"];
        if opens.iter().any(|o| tag.starts_with(o)) {
            depth_block += 1;
        } else if opens.iter().any(|o| tag.starts_with(&format!("/{o}"))) {
            depth_block = (depth_block - 1).max(0);
        }
        rest = &after[close + 1..];
    }
    if depth_block == 0 {
        out.push_str(rest);
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let out = out.trim().trim_matches(|c: char| c == '`').trim().to_string();
    if out.is_empty() {
        return out;
    }
    // looks like code or data rather than a sentence
    let codey = out.starts_with('{') || out.starts_with('[') || out.contains("$(") || out.contains("2>/dev/null") || out.contains("\":") || out.contains("&&") || out.matches('|').count() >= 2;
    if codey {
        return String::new();
    }
    out
}

/// Incremental parser for a streaming reply. Feed text deltas; it yields the
/// "say" text once complete and each action object as soon as it closes.
#[derive(Default)]
pub struct StreamParser {
    buf: String,
    pos: usize,
    in_plan: bool,
    plan_done: bool,
    depth: i32,
    in_str: bool,
    esc: bool,
    obj_start: Option<usize>,
    pub said: bool,
}

pub enum Event {
    Say(String),
    Act(Action),
}

impl StreamParser {
    pub fn feed(&mut self, delta: &str) -> Vec<Event> {
        self.buf.push_str(delta);
        let mut out = vec![];
        if has_markup(&self.buf) {
            // native tool-call markup: read it all at the end instead
            return out;
        }
        if !self.said {
            if let Some(s) = complete_string_field(&self.buf, "say") {
                self.said = true;
                if !s.trim().is_empty() {
                    out.push(Event::Say(s));
                }
            }
        }
        if !self.in_plan && !self.plan_done {
            let key = self.buf.find("\"plan\"").or_else(|| self.buf.find("\"actions\""));
            if let Some(k) = key {
                if let Some(br) = self.buf[k..].find('[') {
                    self.in_plan = true;
                    self.pos = k + br + 1;
                }
            }
        }
        if self.in_plan {
            let bytes = self.buf.as_bytes().to_vec();
            while self.pos < bytes.len() {
                let b = bytes[self.pos];
                let i = self.pos;
                self.pos += 1;
                if self.in_str {
                    if self.esc {
                        self.esc = false;
                    } else if b == b'\\' {
                        self.esc = true;
                    } else if b == b'"' {
                        self.in_str = false;
                    }
                    continue;
                }
                match b {
                    b'"' => self.in_str = true,
                    b'{' => {
                        if self.depth == 0 {
                            self.obj_start = Some(i);
                        }
                        self.depth += 1;
                    }
                    b'}' => {
                        self.depth -= 1;
                        if self.depth == 0 {
                            if let Some(s) = self.obj_start.take() {
                                if let Ok(v) = serde_json::from_str::<Value>(&self.buf[s..=i]) {
                                    if let Ok(a) = serde_json::from_value::<Action>(normalize(v)) {
                                        if !a.kind.is_empty() {
                                            out.push(Event::Act(a));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    b']' if self.depth == 0 => {
                        self.in_plan = false;
                        self.plan_done = true;
                        self.pos = usize::MAX / 2; // stop scanning; rest is read at the end
                        break;
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub fn text(&self) -> &str {
        &self.buf
    }
}

/// Returns the value of `"key": "..."` once its closing quote has arrived.
fn complete_string_field(buf: &str, key: &str) -> Option<String> {
    let k = buf.find(&format!("\"{key}\""))?;
    let after = &buf[k + key.len() + 2..];
    let colon = after.find(':')?;
    let rest = after[colon + 1..].trim_start();
    if !rest.starts_with('"') {
        return if rest.starts_with("null") { Some(String::new()) } else { None };
    }
    let b = rest.as_bytes();
    let mut esc = false;
    for i in 1..b.len() {
        if esc {
            esc = false;
            continue;
        }
        if b[i] == b'\\' {
            esc = true;
        } else if b[i] == b'"' {
            return serde_json::from_str::<String>(&rest[..=i]).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_actions_early() {
        let full = r#"{"say":"Opening Gmail","plan":[{"do":"open","url":"https://mail.google.com"},{"do":"click","target":"Compose","expect":"compose window open"},{"do":"type","text":"hi \"there\" {x}"}],"done":false}"#;
        let mut p = StreamParser::default();
        let mut got = vec![];
        for ch in full.as_bytes().chunks(7) {
            for e in p.feed(std::str::from_utf8(ch).unwrap()) {
                got.push(match e {
                    Event::Say(s) => format!("say:{s}"),
                    Event::Act(a) => a.describe(),
                });
            }
        }
        eprintln!("{got:?}");
        assert_eq!(got[0], "say:Opening Gmail");
        assert_eq!(got.len(), 4);
        assert!(got[3].contains("hi"));
        let plan = parse_plan(full).unwrap();
        assert_eq!(plan.actions.len(), 3);
    }

    #[test]
    fn reads_deepseek_dsml() {
        let t = "<｜DSML｜function_calls>\n<｜DSML｜invoke name=\"shell\">\n<｜DSML｜parameter name=\"cmd\" string=\"true\">loginctl show-session 2 -p LockedHint</｜DSML｜parameter>\n</｜DSML｜invoke>\n</｜DSML｜function_calls>";
        let p = parse_plan(t).unwrap();
        assert_eq!(p.actions.len(), 1);
        assert_eq!(p.actions[0].kind, "shell");
        assert!(p.actions[0].cmd.as_deref().unwrap().starts_with("loginctl"));
        assert!(p.say.is_none(), "{:?}", p.say);
        let t2 = "<｜DSML｜calls>\n<｜DSML｜invoke name=\"do\" string=\"true\">drag</｜DSML｜parameter>\n<｜DSML｜parameter name=\"x\" string=\"false\">640</｜DSML｜parameter>\n<｜DSML｜parameter name=\"y\" string=\"false\">600</｜DSML｜parameter>\n<｜DSML｜parameter name=\"x2\" string=\"false\">640</｜DSML｜parameter>\n<｜DSML｜parameter name=\"y2\" string=\"false\">100</｜DSML｜parameter>\n</｜DSML｜invoke>";
        let p = parse_plan(t2).unwrap();
        assert_eq!(p.actions[0].kind, "drag");
        assert_eq!(p.actions[0].x2, Some(640.0));
        assert_eq!(clean_text(t2), "");
        assert_eq!(clean_text(t), "");
        // the stream parser must not emit anything for markup
        let mut sp = StreamParser::default();
        assert!(sp.feed(t).is_empty());
    }

    #[test]
    fn reads_other_native_formats() {
        let t = "<tool_call>{\"name\":\"click\",\"arguments\":{\"id\":4}}</tool_call>";
        let p = parse_plan(t).unwrap();
        assert_eq!(p.actions[0].kind, "click");
        assert_eq!(p.actions[0].id, Some(4));
        let t = "Opening it now.<invoke name=\"open\"><parameter name=\"app\">firefox</parameter></invoke>";
        let p = parse_plan(t).unwrap();
        assert_eq!(p.actions[0].app.as_deref(), Some("firefox"));
        assert_eq!(p.say.as_deref(), Some("Opening it now."));
        assert_eq!(clean_text("Done, the file is saved."), "Done, the file is saved.");
    }

    #[test]
    fn extracts_from_fences_and_normalizes() {
        let t = "Sure!\n```json\n{\"say\":null,\"actions\":[{\"action\":\"click\",\"id\":\"12\"},{\"type\":\"key\",\"keys\":[\"ctrl\",\"l\"]}]}\n```";
        let p = parse_plan(t).unwrap();
        assert_eq!(p.actions[0].kind, "click");
        assert_eq!(p.actions[0].id, Some(12));
        assert_eq!(p.actions[1].keys.as_deref(), Some("ctrl+l"));
    }

    #[test]
    fn parses_new_v6_native_actions() {
        let t = r#"{"say":"Got it.","plan":[{"do":"read"},{"do":"clipboard","op":"write","text":"hello"},{"do":"window","op":"snap_left"},{"do":"remember","fact":"prefers dark mode"},{"do":"remind","in_secs":"120","text":"check tea"},{"do":"watch","window":"Terminal","expect":"done","say":"Build finished"}],"done":true}"#;
        let p = parse_plan(t).unwrap();
        assert_eq!(p.actions.len(), 6);
        assert_eq!(p.actions[0].kind, "read");
        assert_eq!(p.actions[1].op.as_deref(), Some("write"));
        assert_eq!(p.actions[2].op.as_deref(), Some("snap_left"));
        assert_eq!(p.actions[3].fact.as_deref(), Some("prefers dark mode"));
        assert_eq!(p.actions[4].in_secs, Some(120));
        assert_eq!(p.actions[5].say.as_deref(), Some("Build finished"));

        let t2 = r##"{"say":null,"plan":[{"do":"output","text":"Hello!","size":26,"color":"#22d3ee","bold":true,"pin":true},{"do":"stroke","points":[[10,20],[30,40],[50,20]]}],"done":true}"##;
        let p2 = parse_plan(t2).unwrap();
        assert_eq!(p2.actions.len(), 2);
        assert_eq!(p2.actions[0].kind, "output");
        assert_eq!(p2.actions[0].size, Some(26.0));
        assert_eq!(p2.actions[0].color.as_deref(), Some("#22d3ee"));
        assert_eq!(p2.actions[0].bold, Some(true));
        assert_eq!(p2.actions[1].kind, "stroke");
        assert_eq!(p2.actions[1].points.as_ref().map(|v| v.len()), Some(3));
    }
}
