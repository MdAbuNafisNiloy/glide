//! The decision model: quick yes/no and pick-one answers between steps, so the
//! main model only runs when a real plan is needed.
//!
//! Backends:
//! - OpenAI Decisions format (POST .../decisions, questions as an array)
//! - Gemini Decisions (POST .../v1beta/decisions, questions as a map)
//! - any chat model, asked to answer the same questions as JSON

use crate::config::{DecisionKind, Settings};
use crate::providers::{self, ImageData, Msg};
use crate::usage::Usage;
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug)]
pub struct Choice {
    pub value: String,
    pub desc: String,
}

#[derive(Clone, Debug)]
pub enum Q {
    /// Probability that a statement is true.
    Yes { name: String, text: String },
    /// Pick one of the choices.
    Pick { name: String, text: String, choices: Vec<Choice> },
}

impl Q {
    pub fn yes(name: &str, text: impl Into<String>) -> Q {
        Q::Yes { name: name.into(), text: text.into() }
    }
    pub fn pick(name: &str, text: impl Into<String>, choices: Vec<(String, String)>) -> Q {
        Q::Pick { name: name.into(), text: text.into(), choices: choices.into_iter().map(|(value, desc)| Choice { value, desc }).collect() }
    }
    fn name(&self) -> &str {
        match self {
            Q::Yes { name, .. } | Q::Pick { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct A {
    pub name: String,
    /// for Yes questions: probability of yes
    pub yes: f64,
    /// for Pick questions: the chosen value
    pub pick: String,
    pub confidence: f64,
}

pub fn enabled(s: &Settings) -> bool {
    s.decision_kind != DecisionKind::Off && !s.decision.provider.is_empty() && !s.decision.model.is_empty()
}

/// True when the backend can look at screenshots.
pub fn sees_images(s: &Settings) -> bool {
    matches!(s.decision_kind, DecisionKind::OpenAiDecisions | DecisionKind::GeminiDecisions | DecisionKind::ChatModel)
}

pub fn decide(s: &Settings, input: &str, image: Option<&ImageData>, qs: &[Q]) -> Result<Vec<A>> {
    if !enabled(s) {
        bail!("decision model is off");
    }
    let t0 = std::time::Instant::now();
    let (answers, mut usage) = match s.decision_kind {
        DecisionKind::OpenAiDecisions => openai_decide(s, input, image, qs)?,
        DecisionKind::GeminiDecisions => gemini_decide(s, input, image, qs)?,
        DecisionKind::ChatModel => chat_decide(s, input, image, qs)?,
        DecisionKind::Off => unreachable!(),
    };
    usage.calls = 1;
    usage.cost = crate::usage::cost_of(s, &s.decision.model, usage.input, usage.output, usage.cached);
    crate::usage::record(true, usage);
    crate::log::info(&format!(
        "decide {} q={} in={} {:.0}ms -> {}",
        s.decision.model,
        qs.len(),
        usage.input,
        t0.elapsed().as_millis(),
        answers.iter().map(|a| if a.pick.is_empty() { format!("{}={:.2}", a.name, a.yes) } else { format!("{}={}({:.2})", a.name, a.pick, a.confidence) }).collect::<Vec<_>>().join(" ")
    ));
    Ok(answers)
}

fn decisions_url(s: &Settings) -> Result<(crate::config::Provider, String)> {
    let prov = s.provider(&s.decision.provider).ok_or_else(|| anyhow!("Unknown decision provider '{}'", s.decision.provider))?.clone();
    let url = if !prov.decisions_url.trim().is_empty() {
        prov.decisions_url.trim().to_string()
    } else {
        format!("{}/decisions", prov.base_url.trim_end_matches('/'))
    };
    Ok((prov, url))
}

fn openai_decide(s: &Settings, input: &str, image: Option<&ImageData>, qs: &[Q]) -> Result<(Vec<A>, Usage)> {
    let (prov, url) = decisions_url(s)?;
    let input_v = match image {
        None => json!(input),
        Some(img) => json!([{"role": "user", "content": [
            {"type": "input_text", "text": input},
            {"type": "input_image", "image_url": format!("data:image/jpeg;base64,{}", img.jpeg_b64)}
        ]}]),
    };
    let questions: Vec<Value> = qs
        .iter()
        .map(|q| match q {
            Q::Yes { name, text } => json!({"type": "predicate", "name": name, "instructions": text}),
            Q::Pick { name, text, choices } => json!({
                "type": "choice", "name": name, "instructions": text,
                "choices": choices.iter().map(|c| if c.desc.is_empty() { json!({"value": c.value}) } else { json!({"value": c.value, "description": c.desc}) }).collect::<Vec<_>>()
            }),
        })
        .collect();
    let body = json!({"model": s.decision.model, "input": input_v, "questions": questions, "prompt_cache_key": "nuvra"});
    let headers = providers::extra_headers(&prov);
    let resp = providers::with_keys(&prov, |key| {
        let mut rb = providers::agent().post(&url).header("content-type", "application/json");
        if !key.is_empty() {
            rb = rb.header("authorization", &format!("Bearer {key}"));
        }
        for (k, v) in &headers {
            if k != "x-opencode-session" {
                rb = rb.header(k, v);
            }
        }
        Ok(rb.send_json(&body)?)
    })?;
    let v: Value = resp.into_body().read_json()?;
    let arr = v["answers"].as_array().cloned().unwrap_or_default();
    let mut out = vec![];
    for (i, q) in qs.iter().enumerate() {
        let a = arr.iter().find(|a| a["name"].as_str() == Some(q.name())).or(arr.get(i)).cloned().unwrap_or(Value::Null);
        out.push(A {
            name: q.name().to_string(),
            yes: a["probability"].as_f64().unwrap_or(0.0),
            pick: a["choice"].as_str().map(|x| x.to_string()).or(a["choice"].as_bool().map(|b| b.to_string())).unwrap_or_default(),
            confidence: a["confidence"].as_f64().or(a["probability"].as_f64()).unwrap_or(0.0),
        });
    }
    let u = &v["usage"];
    let usage = Usage {
        input: u["input_tokens"].as_u64().unwrap_or(0),
        output: u["output_tokens"].as_u64().unwrap_or(0),
        cached: u["input_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0),
        ..Default::default()
    };
    Ok((out, usage))
}

fn gemini_decide(s: &Settings, input: &str, image: Option<&ImageData>, qs: &[Q]) -> Result<(Vec<A>, Usage)> {
    let (prov, url) = decisions_url(s)?;
    let input_v = match image {
        None => json!(input),
        Some(img) => json!([
            {"type": "text", "text": input},
            {"type": "image", "data": img.jpeg_b64, "mime_type": "image/jpeg", "resolution": "low"}
        ]),
    };
    let mut questions = Map::new();
    for q in qs {
        match q {
            Q::Yes { name, text } => {
                questions.insert(name.clone(), json!({"type": "noul", "instructions": text}));
            }
            Q::Pick { name, text, choices } => {
                let mut crit = Map::new();
                for c in choices {
                    crit.insert(c.value.clone(), json!(c.desc));
                }
                questions.insert(name.clone(), json!({"type": "choice", "instructions": text, "criteria": crit}));
            }
        }
    }
    let body = json!({"model": s.decision.model, "input": input_v, "questions": questions});
    let resp = providers::with_keys(&prov, |key| {
        Ok(providers::agent()
            .post(&url)
            .header("content-type", "application/json")
            .header("x-goog-api-key", key)
            .send_json(&body)?)
    })?;
    let v: Value = resp.into_body().read_json()?;
    let mut out = vec![];
    for q in qs {
        let a = &v["answers"][q.name()];
        out.push(A {
            name: q.name().to_string(),
            yes: a["noul"].as_f64().or(a["noul_probability_yes"].as_f64()).unwrap_or(0.0),
            pick: a["choice"].as_str().unwrap_or("").to_string(),
            confidence: a["confidence"].as_f64().unwrap_or(0.0),
        });
    }
    let u = &v["usage"];
    let usage = Usage {
        input: u["total_input_tokens"].as_u64().or(u["total_tokens"].as_u64()).unwrap_or(0),
        output: 0,
        cached: 0,
        ..Default::default()
    };
    Ok((out, usage))
}

fn chat_decide(s: &Settings, input: &str, image: Option<&ImageData>, qs: &[Q]) -> Result<(Vec<A>, Usage)> {
    let mut qtext = String::new();
    for q in qs {
        match q {
            Q::Yes { name, text } => qtext.push_str(&format!("- \"{name}\" (number 0..1, probability it is true): {text}\n")),
            Q::Pick { name, text, choices } => {
                qtext.push_str(&format!("- \"{name}\" (one of: {}): {text}\n", choices.iter().map(|c| format!("\"{}\"", c.value)).collect::<Vec<_>>().join(", ")));
                for c in choices.iter().filter(|c| !c.desc.is_empty()).take(80) {
                    qtext.push_str(&format!("    \"{}\" = {}\n", c.value, c.desc));
                }
            }
        }
    }
    let sys = "You are a fast judge. Answer every question about the input. Reply with ONLY a JSON object mapping each question name to its answer. No prose.";
    let mut user = Msg::user(format!("INPUT:\n{input}\n\nQUESTIONS:\n{qtext}"));
    user.image = image.cloned();
    let stop = AtomicBool::new(false);
    let mut quiet = |_: &str| {};
    let mut s2 = s.clone();
    s2.stream = false;
    let r = providers::chat(&s2, &s.decision, &[Msg::system(sys), user], 200, true, &stop, &mut quiet)?;
    let v = crate::plan::extract_json(&r.text).ok_or_else(|| anyhow!("decision model gave no JSON"))?;
    let mut out = vec![];
    for q in qs {
        let a = &v[q.name()];
        match q {
            Q::Yes { name, .. } => {
                let p = a.as_f64().or_else(|| a.as_bool().map(|b| if b { 0.95 } else { 0.05 })).or_else(|| a.as_str().map(|x| if x.to_lowercase().starts_with('y') || x == "true" { 0.95 } else { 0.05 })).unwrap_or(0.0);
                out.push(A { name: name.clone(), yes: p, confidence: p.max(1.0 - p), ..Default::default() });
            }
            Q::Pick { name, .. } => {
                let pick = a.as_str().map(|x| x.to_string()).or(a.as_i64().map(|n| n.to_string())).unwrap_or_default();
                out.push(A { name: name.clone(), pick, confidence: 0.8, ..Default::default() });
            }
        }
    }
    Ok((out, r.usage))
}
