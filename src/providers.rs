//! Provider presets and the three chat wire formats (OpenAI-compatible,
//! Anthropic, Gemini), with streaming, key rotation and usage accounting.

use crate::config::{ModelRef, Provider, Settings, Wire};
use crate::usage::Usage;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

pub const USER_AGENT: &str = concat!("glide/", env!("CARGO_PKG_VERSION"));

fn p(id: &str, name: &str, wire: Wire, base: &str, models: &[&str]) -> Provider {
    Provider {
        id: id.into(),
        name: name.into(),
        wire,
        base_url: base.into(),
        decisions_url: String::new(),
        headers: vec![],
        models: models.iter().map(|s| s.to_string()).collect(),
        needs_key: true,
    }
}

/// Built-in providers. Model lists are only suggestions; any id can be typed,
/// and "Fetch models" asks the provider for its real list.
pub fn presets() -> Vec<Provider> {
    let mut v = vec![];
    v.push(p("meta", "Meta Model API", Wire::OpenAi, "https://api.meta.ai/v1", &["muse-ember-1.1", "muse-spark-1.1"]));
    let mut oc = p("opencode-go", "OpenCode Go", Wire::OpenAi, "https://opencode.ai/inference/go/v1", &[]);
    oc.decisions_url = "https://opencode.ai/inference/go/openai/v1/decisions".into();
    oc.headers = vec![("x-opencode-session".into(), "auto".into())];
    v.push(oc);
    let mut oa = p("openai", "OpenAI", Wire::OpenAi, "https://api.openai.com/v1", &[]);
    oa.decisions_url = "https://api.openai.com/v1/decisions".into();
    oa.models = vec!["gpt-6-luna".into()];
    v.push(oa);
    v.push(p("anthropic", "Anthropic", Wire::Anthropic, "https://api.anthropic.com", &[]));
    let mut g = p("gemini", "Google Gemini", Wire::Gemini, "https://generativelanguage.googleapis.com/v1beta", &["gemini-decision-1", "gemini-4-live", "gemini-3.8-live"]);
    g.decisions_url = "https://generativelanguage.googleapis.com/v1beta/decisions".into();
    v.push(g);
    v.push(p("openrouter", "OpenRouter", Wire::OpenAi, "https://openrouter.ai/api/v1", &["meta/muse-ember"]));
    v.push(p("groq", "Groq", Wire::OpenAi, "https://api.groq.com/openai/v1", &[]));
    v.push(p("deepseek", "DeepSeek", Wire::OpenAi, "https://api.deepseek.com/v1", &["deepseek-chat", "deepseek-reasoner"]));
    v.push(p("mistral", "Mistral", Wire::OpenAi, "https://api.mistral.ai/v1", &[]));
    v.push(p("xai", "xAI", Wire::OpenAi, "https://api.x.ai/v1", &[]));
    v.push(p("together", "Together", Wire::OpenAi, "https://api.together.xyz/v1", &[]));
    v.push(p("fireworks", "Fireworks", Wire::OpenAi, "https://api.fireworks.ai/inference/v1", &[]));
    v.push(p("cerebras", "Cerebras", Wire::OpenAi, "https://api.cerebras.ai/v1", &[]));
    let mut ol = p("ollama", "Ollama (local)", Wire::OpenAi, "http://localhost:11434/v1", &[]);
    ol.needs_key = false;
    v.push(ol);
    let mut lm = p("lmstudio", "LM Studio (local)", Wire::OpenAi, "http://localhost:1234/v1", &[]);
    lm.needs_key = false;
    v.push(lm);
    v
}

pub fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        let cfg = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(180)))
            .user_agent(USER_AGENT)
            .build();
        cfg.into()
    })
}

#[derive(Clone)]
pub struct ImageData {
    pub jpeg_b64: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Clone)]
pub struct Msg {
    pub role: Role,
    pub text: String,
    pub image: Option<ImageData>,
}

impl Msg {
    pub fn system(t: impl Into<String>) -> Msg {
        Msg { role: Role::System, text: t.into(), image: None }
    }
    pub fn user(t: impl Into<String>) -> Msg {
        Msg { role: Role::User, text: t.into(), image: None }
    }
    pub fn assistant(t: impl Into<String>) -> Msg {
        Msg { role: Role::Assistant, text: t.into(), image: None }
    }
}

pub struct ChatResult {
    pub text: String,
    pub usage: Usage,
}

/// Session id used for headers that ask for one (OpenCode's x-opencode-session).
pub fn session_id() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        format!("glide-{:x}-{}", n, std::process::id())
    })
}

pub(crate) fn extra_headers(p: &Provider) -> Vec<(String, String)> {
    p.headers
        .iter()
        .map(|(k, v)| (k.clone(), if v == "auto" { session_id().to_string() } else { v.clone() }))
        .collect()
}

/// Run one request with key rotation. `f` gets the key ("" for keyless
/// providers) and returns the HTTP status with the response.
pub(crate) fn with_keys<F>(prov: &Provider, mut f: F) -> Result<ureq::http::Response<ureq::Body>>
where
    F: FnMut(&str) -> Result<ureq::http::Response<ureq::Body>>,
{
    let keys = if prov.needs_key { crate::keys::rotation(&prov.id) } else { vec![String::new()] };
    if keys.is_empty() {
        bail!("No API key for {}. Add one in Settings → Providers.", prov.name);
    }
    let mut last_err = String::new();
    for key in keys.iter() {
        let mut tries = 0;
        loop {
            tries += 1;
            let resp = f(key)?;
            let status = resp.status().as_u16();
            if status < 400 {
                return Ok(resp);
            }
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            let mut body = String::new();
            let _ = resp.into_body().into_reader().take(4000).read_to_string(&mut body);
            last_err = crate::keys::redact(&format!("HTTP {status}: {}", body.trim()));
            crate::log::warn(&format!("{}: {last_err}", prov.name));
            match status {
                429 | 402 => {
                    if !key.is_empty() {
                        crate::keys::rest(&prov.id, key, Duration::from_secs(retry_after.unwrap_or(60).clamp(5, 3600)));
                    }
                    break; // next key
                }
                401 | 403 => {
                    if !key.is_empty() {
                        crate::keys::rest(&prov.id, key, Duration::from_secs(3600));
                    }
                    break;
                }
                500..=599 if tries < 2 => {
                    std::thread::sleep(Duration::from_millis(400));
                    continue;
                }
                _ => return Err(anyhow!("{} error: {last_err}", prov.name)),
            }
        }
    }
    Err(anyhow!("{}: every key failed. Last error: {last_err}", prov.name))
}

fn data_url(img: &ImageData) -> String {
    format!("data:image/jpeg;base64,{}", img.jpeg_b64)
}

/// Per-provider adaptive reasoning level for OpenAI-compatible APIs:
/// 0 = try "none" (fastest, zero thinking), 1 = try "low", 2 = omit reasoning_effort.
static REASONING_LEVEL: std::sync::Mutex<Option<std::collections::HashMap<String, u8>>> = std::sync::Mutex::new(None);
/// Providers that rejected Gemini `thinkingConfig` this session.
static NO_GEMINI_THINK: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
/// Providers that rejected `response_format: json_object` this session.
static NO_JSON_MODE: std::sync::Mutex<std::collections::BTreeSet<String>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

fn reasoning_level(prov_id: &str) -> u8 {
    let g = REASONING_LEVEL.lock().unwrap();
    g.as_ref().and_then(|m| m.get(prov_id).copied()).unwrap_or(0)
}

fn set_reasoning_level(prov_id: &str, lv: u8) {
    let mut g = REASONING_LEVEL.lock().unwrap();
    g.get_or_insert_with(std::collections::HashMap::new).insert(prov_id.to_string(), lv);
}

fn supports_json_mode(prov_id: &str) -> bool {
    matches!(
        prov_id,
        "openai" | "deepseek" | "groq" | "openrouter" | "together" | "fireworks" | "cerebras" | "mistral" | "xai" | "ollama" | "lmstudio"
    )
}

/// Send a chat request. `on_delta` receives text as it streams in.
pub fn chat(
    s: &Settings,
    mref: &ModelRef,
    msgs: &[Msg],
    max_tokens: u32,
    json_mode: bool,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&str),
) -> Result<ChatResult> {
    let prov = s.provider(&mref.provider).ok_or_else(|| anyhow!("Unknown provider '{}'", mref.provider))?.clone();
    if mref.model.trim().is_empty() {
        bail!("No model chosen for {}", prov.name);
    }
    let stream = s.stream;
    let t0 = std::time::Instant::now();
    let want_json = json_mode && supports_json_mode(&prov.id) && !NO_JSON_MODE.lock().unwrap().contains(&prov.id);
    let mut res = match prov.wire {
        Wire::OpenAi => {
            let mut lv = if s.fast_reasoning { reasoning_level(&prov.id) } else { 2 };
            let mut jmode = want_json;
            let mut tries = 0u8;
            let mut out = loop {
                tries += 1;
                let effort = match lv {
                    0 => Some("none"),
                    1 => Some("low"),
                    _ => None,
                };
                match openai_chat(&prov, &mref.model, msgs, max_tokens, jmode, stream, effort, cancel, on_delta) {
                    Ok(r) => break Ok(r),
                    Err(e) if tries < 4 && (lv < 2 || jmode) && { let m = e.to_string(); m.contains("HTTP 400") || m.contains("HTTP 422") } => {
                        let m = e.to_string().to_lowercase();
                        if jmode && (m.contains("response_format") || m.contains("json")) {
                            crate::log::info(&format!("{} doesn't take json_object; retrying without it", prov.name));
                            NO_JSON_MODE.lock().unwrap().insert(prov.id.clone());
                            jmode = false;
                        } else if lv < 2 {
                            lv += 1;
                            set_reasoning_level(&prov.id, lv);
                            crate::log::info(&format!("{} stepped reasoning_effort -> {}", prov.name, if lv == 1 { "low" } else { "omitted" }));
                        } else if jmode {
                            NO_JSON_MODE.lock().unwrap().insert(prov.id.clone());
                            jmode = false;
                        } else {
                            break Err(e);
                        }
                    }
                    Err(e) => break Err(e),
                }
            }?;
            // If a reasoning model burned all `max_tokens` inside hidden reasoning and returned empty content,
            // retry once with a higher token cap so we don't fail with "empty reply"!
            if out.text.trim().is_empty() && out.usage.output >= max_tokens.saturating_sub(24) as u64 && !cancel.load(Ordering::Relaxed) {
                let bigger = (max_tokens * 2).clamp(2400, 4096);
                crate::log::warn(&format!("{}:{} hit max_tokens={} with empty content; retrying with {}", prov.id, mref.model, max_tokens, bigger));
                let effort = match reasoning_level(&prov.id) {
                    0 => Some("none"),
                    1 => Some("low"),
                    _ => None,
                };
                if let Ok(r2) = openai_chat(&prov, &mref.model, msgs, bigger, jmode, stream, effort, cancel, on_delta) {
                    out = r2;
                }
            }
            out
        }
        Wire::Anthropic => anthropic_chat(&prov, &mref.model, msgs, max_tokens, stream, cancel, on_delta)?,
        Wire::Gemini => {
            let fast = s.fast_reasoning && !NO_GEMINI_THINK.lock().unwrap().contains(&prov.id);
            match gemini_chat(&prov, &mref.model, msgs, max_tokens, json_mode, stream, fast, cancel, on_delta) {
                Err(e) if fast && { let m = e.to_string(); m.contains("HTTP 400") || m.contains("HTTP 422") } => {
                    crate::log::info(&format!("{} doesn't take thinkingConfig; retrying without it", prov.name));
                    NO_GEMINI_THINK.lock().unwrap().insert(prov.id.clone());
                    gemini_chat(&prov, &mref.model, msgs, max_tokens, json_mode, stream, false, cancel, on_delta)?
                }
                r => r?,
            }
        }
    };
    res.usage.calls = 1;
    res.usage.cost = crate::usage::cost_of(s, &mref.model, res.usage.input, res.usage.output, res.usage.cached);
    crate::log::info(&format!(
        "chat {}:{} in={} cached={} out={} {:.0}ms",
        prov.id,
        mref.model,
        res.usage.input,
        res.usage.cached,
        res.usage.output,
        t0.elapsed().as_millis()
    ));
    Ok(res)
}

/// Read a server-sent-events body, calling `f` for every `data:` payload.
fn sse(body: ureq::Body, cancel: &AtomicBool, mut f: impl FnMut(&str) -> bool) -> Result<()> {
    let r = BufReader::new(body.into_reader());
    let mut data = String::new();
    for line in r.lines() {
        if cancel.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        let line = line?;
        if line.is_empty() {
            if !data.is_empty() {
                let d = std::mem::take(&mut data);
                if d.trim() == "[DONE]" {
                    break;
                }
                if !f(&d) {
                    break;
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
    }
    if !data.is_empty() && data.trim() != "[DONE]" {
        f(&data);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn openai_chat(
    prov: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
    json_mode: bool,
    stream: bool,
    reasoning_effort: Option<&str>,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&str),
) -> Result<ChatResult> {
    let messages: Vec<Value> = msgs
        .iter()
        .map(|m| {
            let role = match m.role {
                Role::System => "system",
                Role::User => "user",
                Role::Assistant => "assistant",
            };
            match &m.image {
                Some(img) => json!({"role": role, "content": [
                    {"type": "text", "text": m.text},
                    {"type": "image_url", "image_url": {"url": data_url(img)}}
                ]}),
                None => json!({"role": role, "content": m.text}),
            }
        })
        .collect();
    let mut body = json!({"model": model, "messages": messages});
    // OpenAI's own API wants max_completion_tokens; everyone else takes max_tokens.
    if prov.base_url.contains("api.openai.com") {
        body["max_completion_tokens"] = json!(max_tokens);
    } else {
        body["max_tokens"] = json!(max_tokens);
    }
    if let Some(eff) = reasoning_effort {
        body["reasoning_effort"] = json!(eff);
    }
    if prov.id == "openai" {
        body["prompt_cache_key"] = json!("glide-v6");
    }
    if json_mode {
        body["response_format"] = json!({"type": "json_object"});
    }
    if stream {
        body["stream"] = json!(true);
        body["stream_options"] = json!({"include_usage": true});
    }
    let url = format!("{}/chat/completions", prov.base_url.trim_end_matches('/'));
    let headers = extra_headers(prov);
    let resp = with_keys(prov, |key| {
        let mut rb = agent().post(&url).header("content-type", "application/json");
        if !key.is_empty() {
            rb = rb.header("authorization", &format!("Bearer {key}"));
        }
        for (k, v) in &headers {
            rb = rb.header(k, v);
        }
        Ok(rb.send_json(&body)?)
    })?;
    let mut usage = Usage::default();
    let mut text = String::new();
    let take_usage = |u: &Value, usage: &mut Usage| {
        usage.input = u["prompt_tokens"].as_u64().unwrap_or(usage.input);
        usage.output = u["completion_tokens"].as_u64().unwrap_or(usage.output);
        usage.cached = u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(usage.cached);
    };
    if stream {
        sse(resp.into_body(), cancel, |d| {
            if let Ok(v) = serde_json::from_str::<Value>(d) {
                if let Some(c) = v["choices"][0]["delta"]["content"].as_str() {
                    text.push_str(c);
                    on_delta(c);
                }
                if v["usage"].is_object() {
                    take_usage(&v["usage"], &mut usage);
                }
            }
            true
        })?;
    } else {
        let v: Value = resp.into_body().read_json()?;
        text = v["choices"][0]["message"]["content"].as_str().unwrap_or("").to_string();
        on_delta(&text);
        take_usage(&v["usage"], &mut usage);
    }
    if usage.input == 0 {
        usage.input = estimate_tokens(msgs);
        usage.output = (text.len() / 4) as u64;
    }
    Ok(ChatResult { text, usage })
}

fn anthropic_chat(
    prov: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
    stream: bool,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&str),
) -> Result<ChatResult> {
    let system: String = msgs.iter().filter(|m| m.role == Role::System).map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n\n");
    let messages: Vec<Value> = msgs
        .iter()
        .filter(|m| m.role != Role::System)
        .map(|m| {
            let role = if m.role == Role::Assistant { "assistant" } else { "user" };
            let mut content = vec![];
            if let Some(img) = &m.image {
                content.push(json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": img.jpeg_b64}}));
            }
            content.push(json!({"type": "text", "text": m.text}));
            json!({"role": role, "content": content})
        })
        .collect();
    let mut body = json!({
        "model": model,
        "max_tokens": max_tokens,
        // the system prompt is the stable prefix, so mark it cacheable
        "system": [{"type": "text", "text": system, "cache_control": {"type": "ephemeral"}}],
        "messages": messages,
    });
    if stream {
        body["stream"] = json!(true);
    }
    let url = format!("{}/v1/messages", prov.base_url.trim_end_matches('/'));
    let headers = extra_headers(prov);
    let resp = with_keys(prov, |key| {
        let mut rb = agent()
            .post(&url)
            .header("content-type", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", key);
        for (k, v) in &headers {
            rb = rb.header(k, v);
        }
        Ok(rb.send_json(&body)?)
    })?;
    let mut usage = Usage::default();
    let mut text = String::new();
    if stream {
        sse(resp.into_body(), cancel, |d| {
            if let Ok(v) = serde_json::from_str::<Value>(d) {
                match v["type"].as_str().unwrap_or("") {
                    "content_block_delta" => {
                        if let Some(t) = v["delta"]["text"].as_str() {
                            text.push_str(t);
                            on_delta(t);
                        }
                    }
                    "message_start" => {
                        let u = &v["message"]["usage"];
                        let cr = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                        let cw = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
                        usage.input = u["input_tokens"].as_u64().unwrap_or(0) + cr + cw;
                        usage.cached = cr;
                    }
                    "message_delta" => {
                        usage.output = v["usage"]["output_tokens"].as_u64().unwrap_or(usage.output);
                    }
                    _ => {}
                }
            }
            true
        })?;
    } else {
        let v: Value = resp.into_body().read_json()?;
        for b in v["content"].as_array().cloned().unwrap_or_default() {
            if let Some(t) = b["text"].as_str() {
                text.push_str(t);
            }
        }
        on_delta(&text);
        let u = &v["usage"];
        let cr = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
        usage.input = u["input_tokens"].as_u64().unwrap_or(0) + cr + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
        usage.cached = cr;
        usage.output = u["output_tokens"].as_u64().unwrap_or(0);
    }
    Ok(ChatResult { text, usage })
}

#[allow(clippy::too_many_arguments)]
fn gemini_chat(
    prov: &Provider,
    model: &str,
    msgs: &[Msg],
    max_tokens: u32,
    json_mode: bool,
    stream: bool,
    fast: bool,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&str),
) -> Result<ChatResult> {
    let system: String = msgs.iter().filter(|m| m.role == Role::System).map(|m| m.text.as_str()).collect::<Vec<_>>().join("\n\n");
    let contents: Vec<Value> = msgs
        .iter()
        .filter(|m| m.role != Role::System)
        .map(|m| {
            let role = if m.role == Role::Assistant { "model" } else { "user" };
            let mut parts = vec![json!({"text": m.text})];
            if let Some(img) = &m.image {
                parts.push(json!({"inline_data": {"mime_type": "image/jpeg", "data": img.jpeg_b64}}));
            }
            json!({"role": role, "parts": parts})
        })
        .collect();
    let mut gen = json!({"maxOutputTokens": max_tokens});
    if json_mode {
        gen["responseMimeType"] = json!("application/json");
    }
    if fast {
        gen["thinkingConfig"] = json!({"thinkingBudget": 0});
    }
    let body = json!({
        "systemInstruction": {"parts": [{"text": system}]},
        "contents": contents,
        "generationConfig": gen,
    });
    let base = prov.base_url.trim_end_matches('/');
    let url = if stream {
        format!("{base}/models/{model}:streamGenerateContent?alt=sse")
    } else {
        format!("{base}/models/{model}:generateContent")
    };
    let headers = extra_headers(prov);
    let resp = with_keys(prov, |key| {
        let mut rb = agent().post(&url).header("content-type", "application/json").header("x-goog-api-key", key);
        for (k, v) in &headers {
            rb = rb.header(k, v);
        }
        Ok(rb.send_json(&body)?)
    })?;
    let mut usage = Usage::default();
    let mut text = String::new();
    let handle = |v: &Value, text: &mut String, usage: &mut Usage, on_delta: &mut dyn FnMut(&str)| {
        for part in v["candidates"][0]["content"]["parts"].as_array().cloned().unwrap_or_default() {
            if part["thought"].as_bool() == Some(true) {
                continue;
            }
            if let Some(t) = part["text"].as_str() {
                text.push_str(t);
                on_delta(t);
            }
        }
        let u = &v["usageMetadata"];
        if u.is_object() {
            usage.input = u["promptTokenCount"].as_u64().unwrap_or(usage.input);
            usage.output = u["candidatesTokenCount"].as_u64().unwrap_or(0) + u["thoughtsTokenCount"].as_u64().unwrap_or(0);
            usage.cached = u["cachedContentTokenCount"].as_u64().unwrap_or(0);
        }
    };
    if stream {
        sse(resp.into_body(), cancel, |d| {
            if let Ok(v) = serde_json::from_str::<Value>(d) {
                handle(&v, &mut text, &mut usage, on_delta);
            }
            true
        })?;
    } else {
        let v: Value = resp.into_body().read_json()?;
        handle(&v, &mut text, &mut usage, on_delta);
    }
    Ok(ChatResult { text, usage })
}

pub fn estimate_tokens(msgs: &[Msg]) -> u64 {
    msgs.iter()
        .map(|m| (m.text.len() / 4) as u64 + m.image.as_ref().map(|i| (i.width as u64 * i.height as u64) / 750).unwrap_or(0))
        .sum()
}

/// GET {base}/models — free, lists model ids the provider offers.
pub fn fetch_models(prov: &Provider) -> Result<Vec<String>> {
    let url = match prov.wire {
        Wire::Gemini => format!("{}/models", prov.base_url.trim_end_matches('/')),
        Wire::Anthropic => format!("{}/v1/models", prov.base_url.trim_end_matches('/')),
        Wire::OpenAi => format!("{}/models", prov.base_url.trim_end_matches('/')),
    };
    let headers = extra_headers(prov);
    let resp = with_keys(prov, |key| {
        let mut rb = agent().get(&url);
        match prov.wire {
            Wire::Gemini => rb = rb.header("x-goog-api-key", key),
            Wire::Anthropic => rb = rb.header("x-api-key", key).header("anthropic-version", "2023-06-01"),
            Wire::OpenAi => {
                if !key.is_empty() {
                    rb = rb.header("authorization", &format!("Bearer {key}"))
                }
            }
        }
        for (k, v) in &headers {
            rb = rb.header(k, v);
        }
        Ok(rb.call()?)
    })?;
    let v: Value = resp.into_body().read_json()?;
    let mut out = vec![];
    for m in v["data"].as_array().or(v["models"].as_array()).cloned().unwrap_or_default() {
        if let Some(id) = m["id"].as_str() {
            out.push(id.to_string());
        } else if let Some(n) = m["name"].as_str() {
            out.push(n.trim_start_matches("models/").to_string());
        }
    }
    out.sort();
    Ok(out)
}

/// POST {base}/audio/transcriptions (OpenAI / Groq Whisper-compatible multipart upload).
pub fn transcribe_wav(s: &Settings, wav: &[u8]) -> Result<String> {
    let prov = s
        .provider(&s.cloud_stt_provider)
        .ok_or_else(|| anyhow!("Unknown cloud STT provider '{}'", s.cloud_stt_provider))?
        .clone();
    let model = if s.cloud_stt_model.trim().is_empty() { "whisper-large-v3-turbo" } else { s.cloud_stt_model.trim() };
    let boundary = "----GlideAudioBoundary7f3a9c";
    let mut body: Vec<u8> = Vec::with_capacity(wav.len() + 512);
    let push_field = |buf: &mut Vec<u8>, name: &str, val: &str| {
        buf.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{val}\r\n").as_bytes());
    };
    push_field(&mut body, "model", model);
    push_field(&mut body, "language", "en");
    push_field(&mut body, "response_format", "json");
    body.extend_from_slice(
        format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes(),
    );
    body.extend_from_slice(wav);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let url = format!("{}/audio/transcriptions", prov.base_url.trim_end_matches('/'));
    let ct = format!("multipart/form-data; boundary={boundary}");
    let headers = extra_headers(&prov);
    let t0 = std::time::Instant::now();
    let resp = with_keys(&prov, |key| {
        let mut rb = agent().post(&url).header("content-type", &ct);
        if !key.is_empty() {
            rb = rb.header("authorization", &format!("Bearer {key}"));
        }
        for (k, v) in &headers {
            rb = rb.header(k, v);
        }
        Ok(rb.send(&body[..])?)
    })?;
    let v: Value = resp.into_body().read_json()?;
    let text = v["text"].as_str().unwrap_or("").trim().to_string();
    crate::log::info(&format!("stt {}:{} {}ms -> {}", prov.id, model, t0.elapsed().as_millis(), text));
    Ok(text)
}
