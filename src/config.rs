//! Settings for Glide. Stored as TOML next to the keys file.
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
    Turbo,
    Fastest,
}

impl ActionSpeed {
    pub fn label(self) -> &'static str {
        match self {
            ActionSpeed::Deliberate => "Deliberate",
            ActionSpeed::Balanced => "Balanced",
            ActionSpeed::Fast => "Fast",
            ActionSpeed::Turbo => "Turbo (200+ steps/min)",
            ActionSpeed::Fastest => "Fastest (300+ clicks/min)",
        }
    }
    /// (mouse glide ms, ms per typed char, settle ms after an action).
    pub fn timings(self) -> (u64, u64, u64) {
        match self {
            ActionSpeed::Deliberate => (360, 20, 420),
            ActionSpeed::Balanced => (130, 2, 120),
            ActionSpeed::Fast => (45, 0, 20),
            ActionSpeed::Turbo => (10, 0, 0),
            ActionSpeed::Fastest => (0, 0, 0),
        }
    }
}

/// Which steps stop for your OK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmLevel {
    /// never ask
    Off,
    /// only money, deleting and dangerous commands
    Money,
    /// also sending, posting and submitting
    Careful,
}

impl ConfirmLevel {
    pub fn label(self) -> &'static str {
        match self {
            ConfirmLevel::Off => "Never ask",
            ConfirmLevel::Money => "Only money and deleting",
            ConfirmLevel::Careful => "Also sending and posting",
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
    /// A natural cloud voice from an OpenAI-compatible /audio/speech endpoint, streamed as it is made.
    Cloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttEngine {
    /// Small 40 MB offline Vosk model (lowest CPU, live streaming partials).
    VoskSmall,
    /// Larger offline Vosk model (better accuracy, ~1.8 GB).
    VoskLarge,
    /// Offline whisper.cpp on VAD-segmented speech (high accuracy in noisy rooms).
    WhisperLocal,
    /// Fast cloud Whisper (/audio/transcriptions on Groq or OpenAI, ~150 ms).
    WhisperCloud,
}

impl SttEngine {
    pub fn label(self) -> &'static str {
        match self {
            SttEngine::VoskSmall => "Vosk Small (offline, 40 MB, instant)",
            SttEngine::VoskLarge => "Vosk Accurate (offline, 1.8 GB)",
            SttEngine::WhisperLocal => "Whisper Local (offline, accurate in noise)",
            SttEngine::WhisperCloud => "Whisper Cloud (Groq/OpenAI, ~150 ms, best accuracy)",
        }
    }
    pub const ALL: [SttEngine; 4] = [
        SttEngine::VoskSmall,
        SttEngine::VoskLarge,
        SttEngine::WhisperLocal,
        SttEngine::WhisperCloud,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    /// Always listening (with VAD noise gate + decision filter).
    AlwaysOn,
    /// Only triggers on "Hey Glide" / "Glide", then stays hot for follow-ups.
    WakeWord,
    /// Hold push-to-talk hotkey, release to send (zero false triggers).
    PushToTalk,
}

impl VoiceMode {
    pub fn label(self) -> &'static str {
        match self {
            VoiceMode::AlwaysOn => "Always listening (with noise gate)",
            VoiceMode::WakeWord => "Wake word ('Hey Glide') + follow-up window",
            VoiceMode::PushToTalk => "Push-to-talk hotkey",
        }
    }
    pub const ALL: [VoiceMode; 3] = [
        VoiceMode::AlwaysOn,
        VoiceMode::WakeWord,
        VoiceMode::PushToTalk,
    ];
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
    /// 0 for files written before Glide 0.5; used to move old settings to the faster defaults once.
    #[serde(default)]
    pub settings_version: u32,
    pub providers: Vec<Provider>,
    pub main: ModelRef,
    /// Optional faster/cheaper model for Q&A, summaries and simple tasks (falls back to `main`).
    pub quick: ModelRef,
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
    pub confirm_level: ConfirmLevel,
    pub allow_shell: bool,
    pub shell_without_asking: bool,
    /// Pause while you click or type outside Glide (moving the mouse never pauses it).
    pub pause_on_user: bool,
    /// Move the real mouse pointer to every click (instead of clicking through accessibility).
    pub real_mouse: bool,
    /// Ask the main model to skip long hidden reasoning (much faster replies).
    pub fast_reasoning: bool,
    /// Start Glide when you sign in.
    pub autostart: bool,
    /// Say every step out loud (the mic can't hear you while Glide talks).
    pub speak_progress: bool,

    pub voice_enabled: bool,
    pub stt_engine: SttEngine,
    pub voice_mode: VoiceMode,
    /// Push-to-talk key name (e.g. "alt_r", "f9", "ctrl+alt+space").
    pub ptt_key: String,
    /// Seconds to stay attentive without wake word after Glide speaks or finishes.
    pub follow_up_secs: u64,
    /// Whisper model file name for WhisperLocal ("ggml-tiny.en.bin" or "ggml-base.en.bin").
    pub whisper_model: String,
    /// Provider and model for WhisperCloud (/audio/transcriptions).
    pub cloud_stt_provider: String,
    pub cloud_stt_model: String,
    /// Play tiny synthesized sound cues for wake, done, approval and alerts.
    pub earcons: bool,
    pub stt_model_dir: String,
    pub tts_engine: TtsEngine,
    pub piper_voice: String,
    pub speak_replies: bool,
    pub tts_rate: f32,
    /// Cloud voice: which provider (OpenAI-compatible), model, voice and speaking style.
    pub cloud_voice_provider: String,
    pub cloud_voice_model: String,
    pub cloud_voice: String,
    pub cloud_voice_style: String,

    /// Draw numbered Set-of-Mark tags on screenshots sent to vision models.
    pub som_tags: bool,
    /// Send cropped diff regions instead of full screens when only a small area changed.
    pub diff_crop: bool,
    /// Launch Chromium-based browsers with --force-renderer-accessibility.
    pub chromium_a11y: bool,
    /// Auto-learn repeated multi-step tasks as zero-cost local routines.
    pub auto_learn_routines: bool,
    /// Enable proactive background engine (timers, reminders, window watchers).
    pub proactive_enabled: bool,
    /// Show subtle 1-click Island quick-actions when useful text/errors are copied.
    pub proactive_clipboard: bool,

    /// Two-stage safety: local fast probe -> Gemini Decision API confirmation check.
    pub two_stage_safety: bool,
    /// Trial real-time Gemini Live session (bidirectional voice + desktop video + live tool calls).
    pub live_enabled: bool,
    /// Provider for Gemini Live WebSocket (default "gemini", using your Google AI Studio key).
    pub live_provider: String,
    /// Live API model id (e.g. "gemini-4-live").
    pub live_model: String,
    /// Gemini Live native voice name (Puck, Charon, Kore, Fenrir, Aoede, Zephyr).
    pub live_voice: String,
    /// Stream change-gated desktop screenshots into the Live session.
    pub live_screen_share: bool,
    /// Max frames per second sent to Gemini Live when screen pixels change (0.5..=2.0).
    pub live_video_fps: f32,

    pub prices: Vec<Price>,
    pub stream: bool,
    /// See-through "glass" panel (needs a compositor; turn off if it shows a black box).
    pub glass: bool,
    /// Colour theme: glide (dark, default), daylight, pastel or contrast.
    pub theme: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            providers: crate::providers::presets(),
            main: ModelRef { provider: "meta".into(), model: "muse-ember-1.1".into() },
            quick: ModelRef { provider: String::new(), model: String::new() },
            decision_kind: DecisionKind::GeminiDecisions,
            decision: ModelRef { provider: "gemini".into(), model: "gemini-decision-1".into() },
            use_router: true,
            decision_grounding: true,
            hotkey: "ctrl+space".into(),
            action_speed: ActionSpeed::Fastest,
            custom_instructions: String::new(),
            use_accessibility: true,
            screenshot_max_width: 1280,
            jpeg_quality: 60,
            screenshot_only_when_needed: true,
            max_steps: 120,
            max_tokens: 1800,
            daily_budget_usd: 1.0,
            confirm_risky: true,
            confirm_level: ConfirmLevel::Careful,
            pause_on_user: true,
            real_mouse: true,
            fast_reasoning: true,
            autostart: false,
            speak_progress: false,
            settings_version: SETTINGS_VERSION,
            allow_shell: true,
            shell_without_asking: true,
            voice_enabled: true,
            stt_engine: SttEngine::VoskSmall,
            voice_mode: VoiceMode::AlwaysOn,
            ptt_key: "f9".into(),
            follow_up_secs: 12,
            whisper_model: "ggml-tiny.en-q5_1.bin".into(),
            cloud_stt_provider: "groq".into(),
            cloud_stt_model: "whisper-large-v3-turbo".into(),
            earcons: true,
            stt_model_dir: String::new(),
            tts_engine: TtsEngine::System,
            piper_voice: "en_US-lessac-medium".into(),
            speak_replies: false,
            tts_rate: 1.1,
            cloud_voice_provider: "openai".into(),
            cloud_voice_model: "gpt-4o-mini-tts".into(),
            cloud_voice: "fable".into(),
            cloud_voice_style: DEFAULT_VOICE_STYLE.into(),
            som_tags: true,
            diff_crop: true,
            chromium_a11y: true,
            auto_learn_routines: true,
            proactive_enabled: true,
            proactive_clipboard: true,
            two_stage_safety: true,
            live_enabled: true,
            live_provider: "gemini".into(),
            live_model: "gemini-4-live".into(),
            live_voice: "Puck".into(),
            live_screen_share: true,
            live_video_fps: 2.0,
            prices: vec![
                Price { model: "gemini-decision-1".into(), input: 0.10, output: 0.0, cached: 0.0 },
            ],
            stream: true,
            glass: true,
            theme: "glide".into(),
        }
    }
}

/// How the cloud voice should sound (sent as the speech model's instructions).
pub const DEFAULT_VOICE_STYLE: &str = "A calm, quick, confident AI assistant with a dry wit. Crisp diction, brisk pace, warm but never chatty.";

/// Bumped when a release changes defaults that existing settings files should pick up.
pub const SETTINGS_VERSION: u32 = 10;

pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("GLIDE_HOME") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        moved(dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("Glide"), "Nuvra")
    }
    #[cfg(not(windows))]
    {
        moved(dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("glide"), "nuvra")
    }
}

/// The app was called Nuvra in 0.3.x: carry its settings, keys and voice files over once.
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
    if let Ok(p) = std::env::var("GLIDE_HOME") {
        return PathBuf::from(p).join("data");
    }
    #[cfg(windows)]
    {
        moved(dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("Glide"), "Nuvra")
    }
    #[cfg(not(windows))]
    {
        moved(dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("glide"), "nuvra")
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
        if s.settings_version < 2 {
            // Glide 0.5: faster defaults. Harmless commands no longer ask, replies are
            // shorter, steps aren't read out loud (so the mic keeps listening).
            s.shell_without_asking = true;
            s.max_tokens = s.max_tokens.min(600);
            s.confirm_level = if s.confirm_risky { ConfirmLevel::Careful } else { ConfirmLevel::Off };
            s.speak_progress = false;
            if s.piper_voice == "en_US-lessac-medium" {
                s.piper_voice = "en_GB-alan-medium".into();
            }
            if s.tts_rate < 1.05 {
                s.tts_rate = 1.1;
            }
            s.real_mouse = true;
            s.fast_reasoning = true;
            s.pause_on_user = true;
        }
        if s.settings_version < 3 {
            // Glide 0.6: enable Jarvis engine defaults on upgrade.
            s.som_tags = true;
            s.diff_crop = true;
            s.chromium_a11y = true;
            s.auto_learn_routines = true;
            s.proactive_enabled = true;
            s.earcons = true;
            if s.follow_up_secs == 0 {
                s.follow_up_secs = 12;
            }
        }
        if s.settings_version < 4 {
            // Glide 0.6.1: Turbo burst speed + higher max_tokens so reasoning models never truncate empty.
            if s.max_tokens < 1600 {
                s.max_tokens = 1800;
            }
            if s.max_steps < 100 {
                s.max_steps = 120;
            }
            if s.action_speed == ActionSpeed::Fast {
                s.action_speed = ActionSpeed::Turbo;
            }
            if s.whisper_model == "ggml-base.en.bin" {
                s.whisper_model = "ggml-tiny.en-q5_1.bin".into();
            }
        }
        if s.settings_version < 5 {
            // Glide 0.7.0: Skydive engine + Gemini Live trial defaults.
            if s.live_provider.is_empty() {
                s.live_provider = "gemini".into();
            }
            if s.live_model.is_empty() {
                s.live_model = "gemini-4-live".into();
            }
            if s.live_voice.is_empty() {
                s.live_voice = "Puck".into();
            }
            if s.live_video_fps <= 0.0 {
                s.live_video_fps = 1.0;
            }
            s.two_stage_safety = true;
            s.live_screen_share = true;
            if let Some(gp) = s.providers.iter_mut().find(|p| p.id == "gemini") {
                for m in ["gemini-4-live", "gemini-3.8-live"] {
                    if !gp.models.iter().any(|x| x == m) {
                        gp.models.push(m.into());
                    }
                }
            }
        }
        if s.settings_version < 7 {
            // Glide 0.7.2: silent by default. It listens, shows text and acts;
            // talking closes the mic and slows everything down.
            s.speak_replies = false;
        }
        if s.settings_version < 8 {
            // Glide 0.7.3: Gemini Live is the default voice path (falls back to
            // the local recognizer when it can't connect)
            s.live_enabled = true;
        }
        if s.settings_version < 9 {
            // Glide 0.8: Live sees the screen at 2 fps / 1024 px (context only; it never clicks)
            s.live_video_fps = 2.0;
        }
        if s.settings_version < 10 {
            // Glide 0.8.2: Live back on (stopping it used to switch it off for good)
            s.live_enabled = true;
        }
        if s.settings_version < SETTINGS_VERSION {
            // Glide 0.7.1: switch to Fastest (300+ cpm) by default.
            if matches!(s.action_speed, ActionSpeed::Turbo | ActionSpeed::Fast) {
                s.action_speed = ActionSpeed::Fastest;
            }
            s.settings_version = SETTINGS_VERSION;
            let _ = s.save();
        }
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

    /// Fast/cheap model for Q&A and lightweight tasks; falls back to `main` if unset.
    pub fn quick_model(&self) -> &ModelRef {
        if !self.quick.provider.trim().is_empty() && !self.quick.model.trim().is_empty() {
            &self.quick
        } else {
            &self.main
        }
    }

    pub fn stt_dir(&self) -> PathBuf {
        if self.stt_model_dir.trim().is_empty() {
            let name = match self.stt_engine {
                SttEngine::VoskLarge => crate::voice::models::VOSK_MODEL_LARGE,
                _ => crate::voice::models::VOSK_MODEL,
            };
            data_dir().join("voice").join(name)
        } else {
            PathBuf::from(self.stt_model_dir.trim())
        }
    }
}
