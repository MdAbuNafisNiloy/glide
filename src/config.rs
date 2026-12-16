//! Settings for Nuvra. Stored as TOML next to the keys file.
//! API keys are NOT stored here; see keys.rs.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wire {
    /// OpenAI-style /chat/completions (OpenAI, Meta Model API, OpenCode Go, OpenRouter, Groq, ...)
    OpenAi,
    /// Anthropic /v1/messages
    Anthropic,
    /// Google Gemini generateContent
    Gemini,
}

impl Wire {
    pub fn label(self) -> &'static str {
        match self {
            Wire::OpenAi => "OpenAI-compatible",
            Wire::Anthropic => "Anthropic",
            Wire::Gemini => "Gemini",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provider {
    /// Stable id used to look up keys, e.g. "meta", "opencode-go".
    pub id: String,
    pub name: String,
    pub wire: Wire,
    /// Base URL; for OpenAI wire this is the part before /chat/completions.
    pub base_url: String,
    /// Optional URL for decision requests (OpenAI or Gemini decisions format).
    #[serde(default)]
    pub decisions_url: String,
    /// Extra headers, e.g. ("x-opencode-session", "auto").
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    /// Model ids to suggest in the dropdowns (free text is always allowed).
    #[serde(default)]
    pub models: Vec<String>,
    /// Whether this provider needs an API key at all (local servers don't).
    #[serde(default = "yes")]
    pub needs_key: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    /// No decision model: the main model checks every step (slower, costlier).
    Off,
    /// OpenAI /v1/decisions format (OpenAI, OpenCode Go /openai/v1/decisions, gateways).
    OpenAiDecisions,
    /// Google Gemini Decisions (/v1beta/decisions, questions as a map).
    GeminiDecisions,
    /// Any cheap chat model answering the same questions as JSON.
    ChatModel,
}

impl DecisionKind {
    pub fn label(self) -> &'static str {
        match self {
            DecisionKind::Off => "Off (main model checks each step)",
            DecisionKind::OpenAiDecisions => "Decisions API (OpenAI format)",
            DecisionKind::GeminiDecisions => "Gemini Decisions API",
            DecisionKind::ChatModel => "Any chat model (JSON answers)",
        }
    }
    pub const ALL: [DecisionKind; 4] = [
        DecisionKind::Off,
        DecisionKind::OpenAiDecisions,
        DecisionKind::GeminiDecisions,
        DecisionKind::ChatModel,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSpeed {
    Deliberate,
    Balanced,
    Fast,
}

impl ActionSpeed {
    pub fn label(self) -> &'static str {
        match self {
            ActionSpeed::Deliberate => "Deliberate",
            ActionSpeed::Balanced => "Balanced",
            ActionSpeed::Fast => "Fast",
        }
    }
    /// (mouse glide ms, ms per typed char, settle ms after an action)
    pub fn timings(self) -> (u64, u64, u64) {
        match self {
            ActionSpeed::Deliberate => (420, 35, 650),
            ActionSpeed::Balanced => (160, 6, 300),
            ActionSpeed::Fast => (0, 0, 120),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsEngine {
    Off,
    /// Piper neural voice (local, downloaded once).
    Piper,
    /// Windows built-in voice (SAPI) or espeak-ng / spd-say on Linux.
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Price {
    pub model: String,
    /// USD per 1M input tokens
    pub input: f64,
    /// USD per 1M output tokens
    pub output: f64,
    /// USD per 1M cached input tokens (0 = same as input)
    #[serde(default)]
    pub cached: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub providers: Vec<Provider>,
    pub main: ModelRef,
    pub decision_kind: DecisionKind,
    pub decision: ModelRef,
    /// Ask the decision model to route requests (question vs computer task) before the main model.
    pub use_router: bool,
    /// Let the decision model pick screen points on a grid when no accessibility element fits.
    pub decision_grounding: bool,

    pub hotkey: String,
    pub action_speed: ActionSpeed,
    pub custom_instructions: String,

    pub use_accessibility: bool,
    pub screenshot_max_width: u32,
    pub jpeg_quality: u8,
    /// Only send a screenshot to the main model when the accessibility tree is thin.
    pub screenshot_only_when_needed: bool,
    pub max_steps: u32,
    pub max_tokens: u32,
    /// Stop a task when today's spend passes this (USD). 0 = no cap.
    pub daily_budget_usd: f64,

    pub confirm_risky: bool,
    pub allow_shell: bool,
    pub shell_without_asking: bool,

    pub voice_enabled: bool,
    pub stt_model_dir: String,
    pub tts_engine: TtsEngine,
    pub piper_voice: String,
    pub speak_replies: bool,
    pub tts_rate: f32,

    pub prices: Vec<Price>,
    pub stream: bool,
    /// See-through "glass" panel (needs a compositor; turn off if it shows a black box).
    pub glass: bool,
    /// Colour theme: cloud (white, default), midnight, pastel or contrast.
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            providers: crate::providers::presets(),
            main: ModelRef { provider: "meta".into(), model: "muse-ember-1.1".into() },
            decision_kind: DecisionKind::GeminiDecisions,
            decision: ModelRef { provider: "gemini".into(), model: "gemini-decision-1".into() },
            use_router: true,
            decision_grounding: true,
            hotkey: "ctrl+space".into(),
            action_speed: ActionSpeed::Balanced,
            custom_instructions: String::new(),
            use_accessibility: true,
            screenshot_max_width: 1280,
            jpeg_quality: 60,
            screenshot_only_when_needed: true,
            max_steps: 40,
            max_tokens: 900,
            daily_budget_usd: 1.0,
            confirm_risky: true,
            allow_shell: true,
            shell_without_asking: false,
            voice_enabled: true,
            stt_model_dir: String::new(),
            tts_engine: TtsEngine::System,
            piper_voice: "en_US-lessac-medium".into(),
            speak_replies: true,
            tts_rate: 1.0,
            prices: vec![
                Price { model: "gemini-decision-1".into(), input: 0.10, output: 0.0, cached: 0.0 },
            ],
            stream: true,
            glass: true,
            theme: "cloud".into(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NUVRA_HOME") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        moved(dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("Nuvra"), "Glide")
    }
    #[cfg(not(windows))]
    {
        moved(dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("nuvra"), "glide")
    }
}

/// The app was called Glide before 0.3.0: carry its settings, keys and voice files over once.
fn moved(new: PathBuf, old_name: &str) -> PathBuf {
    if !new.exists() {
        let old = new.with_file_name(old_name);
        if old.is_dir() {
            let _ = std::fs::rename(&old, &new);
        }
    }
    new
}

pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("NUVRA_HOME") {
        return PathBuf::from(p).join("data");
    }
    #[cfg(windows)]
    {
        moved(dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Nuvra"), "Glide")
    }
    #[cfg(not(windows))]
    {
        moved(dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("nuvra"), "glide")
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        config_dir().join("settings.toml")
    }

    pub fn load() -> Settings {
        let p = Self::path();
        let mut s: Settings = match std::fs::read_to_string(&p) {
            Ok(t) => toml::from_str(&t).unwrap_or_else(|e| {
                crate::log::warn(&format!("settings.toml unreadable ({e}); using defaults"));
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        // Add presets that newer versions know about but the saved file lacks.
        for p in crate::providers::presets() {
            if !s.providers.iter().any(|x| x.id == p.id) {
                s.providers.push(p);
            }
        }
        s
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let p = Self::path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let t = toml::to_string_pretty(self)?;
        let tmp = p.with_extension("toml.tmp");
        std::fs::write(&tmp, t)?;
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    pub fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub fn price(&self, model: &str) -> Option<&Price> {
        self.prices.iter().find(|p| p.model == model)
    }

    pub fn stt_dir(&self) -> PathBuf {
        if self.stt_model_dir.trim().is_empty() {
            data_dir().join("voice").join("vosk-model-small-en-us-0.15")
        } else {
            PathBuf::from(self.stt_model_dir.trim())
        }
    }
}
