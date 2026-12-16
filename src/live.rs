//! Real-time Gemini Live multimodal session (`gemini-4-live` via Google AI Studio WebSocket).
//!
//! Streams 16 kHz mono microphone audio + change-gated desktop screenshots directly
//! to `BidiGenerateContent`, receives live transcriptions, optional 24 kHz audio
//! (with instant barge-in), and executes low-latency computer-use tool calls
//! (`act_burst`, `delegate_task`, `steer_task`, `stop_task`, `update_output`, `get_screen_info`).
//!
//! Handles the 10-minute Live WebSocket limit transparently via `sessionResumption`
//! handles, `goAway` notices, and proactive 9m20s handover.
//! Zero-retention: audio and video frames exist only in RAM and are never written to disk.

use crate::agent::{self, Ev, Notify, Shared};
use crate::config::Settings;
use crate::keys;
use crate::plan::Action;
use crate::screen::{self, Tiles};
use crate::voice::{stt, tts::Player};
use anyhow::{anyhow, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WsError, Message, WebSocket};

/// Proactively rotate the WebSocket ahead of the 10-minute (600 s) Live limit.
const PROACTIVE_ROTATE_SECS: u64 = 560;

#[derive(Debug, Clone)]
pub enum LiveEv {
    Connecting,
    Connected { resumed: bool },
    Reconnecting(String),
    Heard(String),
    AssistantDelta(String),
    TurnComplete,
    Tool(String),
    Error(String),
    Disconnected,
}

pub struct LiveSession {
    pub rx: Receiver<LiveEv>,
    pub level: Arc<AtomicU32>,
    pub speaking: Arc<AtomicBool>,
    pub mic_muted: Arc<AtomicBool>,
    pub audio_out: Arc<AtomicBool>,
    pub screen_share: Arc<AtomicBool>,
    pub connected: Arc<AtomicBool>,
    pub started_at: Instant,
    text_tx: Sender<String>,
    stop: Arc<AtomicBool>,
}

impl LiveSession {
    pub fn start(
        s: Settings,
        sh: Arc<Shared>,
        agent_tx: Sender<Ev>,
        notify: Notify,
        audio_out_init: bool,
    ) -> Result<LiveSession> {
        // Verify we have a Gemini / AI Studio key up front so the user gets an instant message
        if pick_api_key(&s).is_none() {
            return Err(anyhow!(
                "Add a Google AI Studio key under Settings → API keys → Google Gemini to use Gemini Live."
            ));
        }

        let (ev_tx, ev_rx) = channel();
        let (text_tx, text_rx) = channel();
        let level = Arc::new(AtomicU32::new(0));
        let speaking = Arc::new(AtomicBool::new(false));
        let mic_muted = Arc::new(AtomicBool::new(false));
        let audio_out = Arc::new(AtomicBool::new(audio_out_init));
        let screen_share = Arc::new(AtomicBool::new(s.live_screen_share));
        let connected = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let ls = LiveSession {
            rx: ev_rx,
            level: level.clone(),
            speaking: speaking.clone(),
            mic_muted: mic_muted.clone(),
            audio_out: audio_out.clone(),
            screen_share: screen_share.clone(),
            connected: connected.clone(),
            started_at: Instant::now(),
            text_tx,
            stop: stop.clone(),
        };

        std::thread::Builder::new().name("gemini-live".into()).spawn(move || {
            run_live_loop(
                s,
                sh,
                agent_tx,
                notify,
                ev_tx,
                text_rx,
                level,
                speaking,
                mic_muted,
                audio_out,
                screen_share,
                connected,
                stop,
            );
        })?;

        Ok(ls)
    }

    /// Send typed user text directly into the active Gemini Live session.
    pub fn send_text(&self, text: String) {
        let _ = self.text_tx.send(text);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn pick_api_key(s: &Settings) -> Option<String> {
    let pid = if s.live_provider.trim().is_empty() { "gemini" } else { s.live_provider.trim() };
    keys::rotation(pid)
        .into_iter()
        .find(|k| !k.trim().is_empty())
        .or_else(|| std::env::var("GEMINI_API_KEY").ok().filter(|v| !v.trim().is_empty()))
        .or_else(|| std::env::var("GOOGLE_API_KEY").ok().filter(|v| !v.trim().is_empty()))
}

fn ws_url(api_key: &str) -> String {
    format!(
        "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={api_key}"
    )
}

pub fn build_setup_payload(s: &Settings, resumption_handle: Option<&str>) -> Value {
    let raw_model = if s.live_model.trim().is_empty() { "gemini-4-live" } else { s.live_model.trim() };
    let model = if raw_model.starts_with("models/") {
        raw_model.to_string()
    } else {
        format!("models/{raw_model}")
    };
    let voice = if s.live_voice.trim().is_empty() { "Puck" } else { s.live_voice.trim() };
    let os = if cfg!(windows) { "Windows" } else { "Linux" };

    let mut sys = format!(
        "You are Glide Live, a real-time voice + screen desktop assistant on {os}. \
You continuously hear the user's microphone and see their desktop screen frames.\n\
Rules:\n\
1. LISTEN FILTER: most of what you hear is NOT for you (TV, videos, music, people talking to each other). Do nothing unless the user clearly speaks to you. Never speak; act and stay silent.\n\
2. QUICK THINGS YOU DO YOURSELF with `act_burst`, right away: anything on the screen you see now that takes a few actions (click a button, type into a field, press keys, scroll, open a menu, a small drawing). Point on the 0-1000 grid over the whole screen; double-click is {{\"do\":\"click\",\"n\":2}}. Then watch the next frames: if it worked, do the next part; if not, try once more differently.\n\
3. BIG JOBS go to `delegate_task`: several apps, long forms, writing a long text, anything over ~10 steps or needing exact element lists. Put the whole request in one goal.\n\
4. WHILE A TASK RUNS: more about the same thing (\"finish it\", \"make the text bigger\", \"no, the other one\") is `steer_task`, never a new delegate_task. \"Stop\" is `stop_task`. Only a completely different request is a new delegate_task.\n\
5. To OPEN an app or site call `open_app` (no dock, no app menu, no Super key, NEVER a terminal or shell command). If an act_burst result is refused, do what the refusal says. After each act_burst wait for the next frames before sending another; never send the same burst twice. Use URLs and keyboard shortcuts when they are faster than clicking (ctrl+l then a URL, ctrl+t, ctrl+w, ctrl+f).\n\
6. OUTPUT CARD: to show, write, color, resize, pin or clear text on screen, call `update_output`.\n\
7. Never call a tool for speech that was not clearly meant for you."
    );
    let mem = crate::memory::prompt_block(400);
    if !mem.is_empty() {
        sys.push('\n');
        sys.push_str(mem.trim());
    }
    if !s.custom_instructions.trim().is_empty() {
        sys.push_str("\nUser instructions: ");
        sys.push_str(s.custom_instructions.trim());
    }

    let resumption = match resumption_handle {
        Some(h) if !h.is_empty() => json!({ "handle": h }),
        _ => json!({}),
    };

    json!({
        "setup": {
            "model": model,
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {
                    "voiceConfig": {
                        "prebuiltVoiceConfig": {
                            "voiceName": voice
                        }
                    }
                }
            },
            "systemInstruction": {
                "parts": [{ "text": sys }]
            },
            "inputAudioTranscription": {},
            "outputAudioTranscription": {},
            "sessionResumption": resumption,
            "contextWindowCompression": {
                "slidingWindow": {}
            },
            "tools": [{
                "functionDeclarations": [
                    {
                        "name": "act_burst",
                        "description": "Do 1 to 25 quick actions on the screen right now: click, type, key, scroll, drag, stroke, wait. You see the result in the next screen frames.",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {
                                "actions_json": {
                                    "type": "STRING",
                                    "description": "JSON array of actions. x/y (and x2/y2, stroke points) are on a 0-1000 grid over the WHOLE screen: (0,0) top-left, (1000,1000) bottom-right. Examples: [{\"do\":\"click\",\"x\":512,\"y\":300}] [{\"do\":\"click\",\"x\":512,\"y\":300,\"n\":2}] [{\"do\":\"type\",\"text\":\"hello\",\"enter\":true}] [{\"do\":\"key\",\"keys\":\"ctrl+t\"}] [{\"do\":\"scroll\",\"dy\":5}] [{\"do\":\"stroke\",\"points\":[[400,400],[600,400],[600,600]]}]"
                                },
                                "reason": {
                                    "type": "STRING",
                                    "description": "2-5 words: what this does"
                                }
                            },
                            "required": ["actions_json"]
                        }
                    },
                    {
                        "name": "open_app",
                        "description": "Open (or focus, if already open) an installed app or a website by name, e.g. \"Drawing\", \"Pinta\", \"Gmail\", \"youtube.com\". The ONLY way to open apps: never use the dock, the app menu, the Super key or a terminal for that.",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {
                                "name": { "type": "STRING", "description": "App or site name" }
                            },
                            "required": ["name"]
                        }
                    },
                    {
                        "name": "delegate_task",
                        "description": "Hand a complex multi-step desktop workflow to Glide's main planner + decision engine in the background while staying live on voice.",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {
                                "goal": {
                                    "type": "STRING",
                                    "description": "Clear description of the full task to execute on the desktop"
                                }
                            },
                            "required": ["goal"]
                        }
                    },
                    {
                        "name": "steer_task",
                        "description": "Send a live mid-task correction or new instruction to the currently running delegated task.",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {
                                "instruction": {
                                    "type": "STRING",
                                    "description": "Correction or steering guidance for the running task"
                                }
                            },
                            "required": ["instruction"]
                        }
                    },
                    {
                        "name": "stop_task",
                        "description": "Immediately stop any running desktop task or burst.",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {}
                        }
                    },
                    {
                        "name": "update_output",
                        "description": "Show, update, resize, color, underline, bold, pin, or clear text on Glide's persistent on-screen reply card (also great for live scoreboards or labels).",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {
                                "text": { "type": "STRING", "description": "Text to display on screen" },
                                "title": { "type": "STRING", "description": "Optional header title" },
                                "size": { "type": "NUMBER", "description": "Font size in px (11 to 42)" },
                                "color": { "type": "STRING", "description": "Color name (cyan, gold, red, green, white...) or #RRGGBB hex" },
                                "bg": { "type": "STRING", "description": "Optional background tint color or #RRGGBB hex" },
                                "bold": { "type": "BOOLEAN" },
                                "italic": { "type": "BOOLEAN" },
                                "underline": { "type": "BOOLEAN" },
                                "mono": { "type": "BOOLEAN" },
                                "pin": { "type": "BOOLEAN" },
                                "op": { "type": "STRING", "description": "show | append | clear | hide | reset" }
                            }
                        }
                    },
                    {
                        "name": "get_screen_info",
                        "description": "Inspect active window title/app, current clock time, and interactive accessibility elements with IDs and coordinates.",
                        "parameters": {
                            "type": "OBJECT",
                            "properties": {}
                        }
                    }
                ]
            }]
        }
    })
}

fn set_nonblocking(ws: &WebSocket<MaybeTlsStream<std::net::TcpStream>>) {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_nonblocking(true);
        }
        MaybeTlsStream::Rustls(s) => {
            let _ = s.get_ref().set_nonblocking(true);
        }
        _ => {}
    }
}

/// Non-blocking-safe WebSocket send that retries briefly on WouldBlock instead of dropping the connection.
fn ws_send(ws: &mut WebSocket<MaybeTlsStream<std::net::TcpStream>>, msg: Message) -> std::result::Result<(), WsError> {
    match ws.send(msg) {
        Ok(()) => Ok(()),
        Err(WsError::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(2));
                match ws.flush() {
                    Ok(()) => return Ok(()),
                    Err(WsError::Io(e2)) if matches!(e2.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
                    Err(e2) => return Err(e2),
                }
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_live_loop(
    s: Settings,
    sh: Arc<Shared>,
    agent_tx: Sender<Ev>,
    notify: Notify,
    ev_tx: Sender<LiveEv>,
    text_rx: Receiver<String>,
    level: Arc<AtomicU32>,
    speaking: Arc<AtomicBool>,
    mic_muted: Arc<AtomicBool>,
    audio_out: Arc<AtomicBool>,
    screen_share: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let emit = |e: LiveEv| {
        let _ = ev_tx.send(e);
        notify();
    };

    // 1. Start unified 16 kHz mic capture (reuses Glide's battle-tested cpal resampler)
    let (mic_tx, mic_rx) = channel::<Vec<i16>>();
    let mic_stop = stop.clone();
    let mic_muted2 = mic_muted.clone();
    let level2 = level.clone();
    let _mic_thread = std::thread::Builder::new().name("live-mic".into()).spawn(move || {
        match stt::open_mic(mic_tx, mic_muted2, level2) {
            Ok(stream) => {
                while !mic_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(80));
                }
                drop(stream);
            }
            Err(e) => crate::log::warn(&format!("live mic unavailable: {e}")),
        }
    });

    // 2. Open 24 kHz audio output player (optional — only fed when audio_out is true)
    let player = Player::new(24_000, speaking.clone()).ok();

    let mut resumption_handle: Option<String> = None;
    let mut seen_call_ids: HashSet<String> = HashSet::new();
    let mut backoff_ms = 800u64;
    // give up after a few failed connects so the app can fall back to the local mic
    let mut connect_fails = 0u32;

    while !stop.load(Ordering::Relaxed) {
        let Some(api_key) = pick_api_key(&s) else {
            emit(LiveEv::Error("No Google Gemini API key configured.".into()));
            break;
        };

        let is_resume = resumption_handle.is_some();
        if is_resume {
            emit(LiveEv::Reconnecting("Resuming Gemini Live session…".into()));
        } else {
            emit(LiveEv::Connecting);
        }

        let url = ws_url(&api_key);
        let (mut ws, _) = match tungstenite::connect(url.as_str()) {
            Ok(pair) => {
                connect_fails = 0;
                pair
            }
            Err(e) => {
                let msg = format!("Live connect failed: {e}");
                crate::log::warn(&msg);
                emit(LiveEv::Error(msg));
                connect_fails += 1;
                if connect_fails >= 3 {
                    break;
                }
                // Wait with backoff before retrying
                let t0 = Instant::now();
                while t0.elapsed() < Duration::from_millis(backoff_ms) && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(80));
                }
                backoff_ms = (backoff_ms * 2).min(8000);
                continue;
            }
        };

        // Send initial BidiGenerateContentSetup payload
        let setup = build_setup_payload(&s, resumption_handle.as_deref());
        if let Err(e) = ws.send(Message::Text(setup.to_string().into())) {
            crate::log::warn(&format!("live setup send failed: {e}"));
            continue;
        }

        set_nonblocking(&ws);
        let session_started = Instant::now();
        let mut setup_done = false;
        let mut go_away_at: Option<Instant> = None;
        let mut pcm_buf: Vec<i16> = Vec::with_capacity(3200);
        let mut last_audio_send = Instant::now();
        let mut last_video_send = Instant::now() - Duration::from_secs(10);
        let mut prev_tiles: Option<Tiles> = None;
        let mut sent_transcription_this_turn = false;
        let (tool_res_tx, tool_res_rx) = channel::<Value>();

        let fps = s.live_video_fps.clamp(0.25, 3.0);
        let frame_interval = Duration::from_millis((1000.0 / fps) as u64);

        let mut need_reconnect = false;

        while !stop.load(Ordering::Relaxed) && !need_reconnect {
            // Check 10-minute session wall or goAway notice
            let near_limit = session_started.elapsed() >= Duration::from_secs(PROACTIVE_ROTATE_SECS);
            let go_away_due = go_away_at.map(|t| t.elapsed() >= Duration::from_secs(6) || !speaking.load(Ordering::Relaxed)).unwrap_or(false);
            if setup_done && (near_limit || go_away_due) {
                crate::log::info("live: proactively rotating WebSocket with sessionResumption handle");
                break;
            }

            // A. Drain incoming server frames (non-blocking)
            for _ in 0..16 {
                match ws.read() {
                    Ok(Message::Text(txt)) => {
                        handle_server_json(
                            txt.as_str(),
                            &s,
                            &sh,
                            &agent_tx,
                            &notify,
                            &emit,
                            &tool_res_tx,
                            &player,
                            &audio_out,
                            &connected,
                            &mut setup_done,
                            is_resume,
                            &mut backoff_ms,
                            &mut resumption_handle,
                            &mut go_away_at,
                            &mut seen_call_ids,
                            &mut sent_transcription_this_turn,
                        );
                    }
                    Ok(Message::Binary(bin)) => {
                        if let Ok(txt) = std::str::from_utf8(&bin) {
                            handle_server_json(
                                txt,
                                &s,
                                &sh,
                                &agent_tx,
                                &notify,
                                &emit,
                                &tool_res_tx,
                                &player,
                                &audio_out,
                                &connected,
                                &mut setup_done,
                                is_resume,
                                &mut backoff_ms,
                                &mut resumption_handle,
                                &mut go_away_at,
                                &mut seen_call_ids,
                                &mut sent_transcription_this_turn,
                            );
                        }
                    }
                    Ok(Message::Ping(p)) => {
                        let _ = ws.send(Message::Pong(p));
                    }
                    Ok(Message::Close(frame)) => {
                        let reason = frame.map(|f| format!("{} {}", f.code, f.reason)).unwrap_or_else(|| "closed".into());
                        crate::log::info(&format!("live ws closed: {reason}"));
                        if !setup_done && (reason.contains("1008") || reason.contains("not found") || reason.contains("API key")) {
                            emit(LiveEv::Error(format!("Gemini Live rejected setup: {reason}")));
                            stop.store(true, Ordering::SeqCst);
                        }
                        need_reconnect = true;
                        break;
                    }
                    Ok(_) => {}
                    Err(WsError::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
                    Err(e) => {
                        crate::log::warn(&format!("live ws read error: {e}"));
                        need_reconnect = true;
                        break;
                    }
                }
            }

            if need_reconnect || stop.load(Ordering::Relaxed) {
                break;
            }

            // B. Send pending tool responses immediately
            while let Ok(resp_val) = tool_res_rx.try_recv() {
                let payload = json!({ "toolResponse": { "functionResponses": [resp_val] } });
                if let Err(e) = ws_send(&mut ws, Message::Text(payload.to_string().into())) {
                    crate::log::warn(&format!("live toolResponse send failed: {e}"));
                    need_reconnect = true;
                    break;
                }
            }

            if !setup_done {
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }

            // C. Forward typed text inputs immediately
            while let Ok(txt) = text_rx.try_recv() {
                if !txt.trim().is_empty() {
                    let payload = json!({ "realtimeInput": { "text": txt } });
                    if let Err(e) = ws_send(&mut ws, Message::Text(payload.to_string().into())) {
                        crate::log::warn(&format!("live text send failed: {e}"));
                        need_reconnect = true;
                        break;
                    }
                }
            }

            // D. Batch & stream 16 kHz PCM16 mic chunks (~100 ms frames)
            while let Ok(chunk) = mic_rx.try_recv() {
                // Mute mic feedback briefly only if audio_out is playing and speaking
                let echo_guard = audio_out.load(Ordering::Relaxed) && speaking.load(Ordering::Relaxed);
                if !echo_guard && !mic_muted.load(Ordering::Relaxed) {
                    pcm_buf.extend_from_slice(&chunk);
                }
            }
            if pcm_buf.len() >= 1600 || (!pcm_buf.is_empty() && last_audio_send.elapsed() >= Duration::from_millis(120)) {
                let mut bytes = Vec::with_capacity(pcm_buf.len() * 2);
                for &sample in &pcm_buf {
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
                pcm_buf.clear();
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                let payload = json!({
                    "realtimeInput": {
                        "audio": {
                            "data": b64,
                            "mimeType": "audio/pcm;rate=16000"
                        }
                    }
                });
                if let Err(e) = ws_send(&mut ws, Message::Text(payload.to_string().into())) {
                    crate::log::warn(&format!("live audio send failed: {e}"));
                    need_reconnect = true;
                }
                last_audio_send = Instant::now();
            }

            // E. Stream change-gated desktop JPEG frames (RAM-only, never persisted)
            if screen_share.load(Ordering::Relaxed) && last_video_send.elapsed() >= frame_interval {
                last_video_send = Instant::now();
                if let Ok(frame) = screen::capture() {
                    let cur_tiles = screen::tiles(&frame);
                    let changed = prev_tiles.as_ref().map(|p| screen::diff(p, &cur_tiles).is_some()).unwrap_or(true);
                    if changed {
                        prev_tiles = Some(cur_tiles);
                        if let Ok((img, _)) = screen::encode(&frame, 1024, 60) {
                            let payload = json!({
                                "realtimeInput": {
                                    "video": {
                                        "data": img.jpeg_b64,
                                        "mimeType": "image/jpeg"
                                    }
                                }
                            });
                            if let Err(e) = ws_send(&mut ws, Message::Text(payload.to_string().into())) {
                                crate::log::warn(&format!("live video send failed: {e}"));
                                need_reconnect = true;
                            }
                        }
                    }
                }
            }

            std::thread::sleep(Duration::from_millis(15));
        }

        connected.store(false, Ordering::SeqCst);
        let _ = ws.close(None);
    }

    if let Some(p) = &player {
        p.clear();
    }
    connected.store(false, Ordering::SeqCst);
    emit(LiveEv::Disconnected);
}

#[allow(clippy::too_many_arguments)]
fn handle_server_json(
    raw: &str,
    s: &Settings,
    sh: &Arc<Shared>,
    agent_tx: &Sender<Ev>,
    notify: &Notify,
    emit: &impl Fn(LiveEv),
    tool_res_tx: &Sender<Value>,
    player: &Option<Player>,
    audio_out: &Arc<AtomicBool>,
    connected: &Arc<AtomicBool>,
    setup_done: &mut bool,
    is_resume: bool,
    backoff_ms: &mut u64,
    resumption_handle: &mut Option<String>,
    go_away_at: &mut Option<Instant>,
    seen_call_ids: &mut HashSet<String>,
    sent_transcription_this_turn: &mut bool,
) {
    let Ok(v) = serde_json::from_str::<Value>(raw) else { return };

    if v.get("setupComplete").is_some() {
        *setup_done = true;
        *backoff_ms = 800;
        connected.store(true, Ordering::SeqCst);
        emit(LiveEv::Connected { resumed: is_resume });
        return;
    }

    if let Some(upd) = v.get("sessionResumptionUpdate") {
        let resumable = upd["resumable"].as_bool().unwrap_or(true);
        if resumable {
            if let Some(h) = upd["newHandle"].as_str().filter(|h| !h.is_empty()) {
                *resumption_handle = Some(h.to_string());
            }
        }
    }

    if let Some(ga) = v.get("goAway") {
        crate::log::info(&format!("live goAway received: {}", ga));
        if go_away_at.is_none() {
            *go_away_at = Some(Instant::now());
        }
    }

    if let Some(sc) = v.get("serverContent") {
        if sc["interrupted"].as_bool() == Some(true) {
            if let Some(p) = player {
                p.clear();
            }
            *sent_transcription_this_turn = false;
            emit(LiveEv::TurnComplete);
        }
        if let Some(it) = sc["inputTranscription"]["text"].as_str() {
            if !it.trim().is_empty() {
                emit(LiveEv::Heard(it.to_string()));
            }
        }
        if let Some(ot) = sc["outputTranscription"]["text"].as_str() {
            if !ot.is_empty() {
                *sent_transcription_this_turn = true;
                emit(LiveEv::AssistantDelta(ot.to_string()));
            }
        }
        if let Some(parts) = sc["modelTurn"]["parts"].as_array() {
            for part in parts {
                if let Some(txt) = part["text"].as_str() {
                    if !txt.is_empty() && !*sent_transcription_this_turn {
                        emit(LiveEv::AssistantDelta(txt.to_string()));
                    }
                }
                if let Some(inline) = part.get("inlineData") {
                    let mime = inline["mimeType"].as_str().unwrap_or("");
                    if mime.starts_with("audio/pcm") && audio_out.load(Ordering::Relaxed) {
                        if let (Some(b64), Some(p)) = (inline["data"].as_str(), player.as_ref()) {
                            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                let samples: Vec<i16> = bytes
                                    .chunks_exact(2)
                                    .map(|c| i16::from_le_bytes([c[0], c[1]]))
                                    .collect();
                                p.push_i16(&samples);
                            }
                        }
                    }
                }
            }
        }
        if sc["turnComplete"].as_bool() == Some(true) {
            *sent_transcription_this_turn = false;
            emit(LiveEv::TurnComplete);
        }
    }

    if let Some(calls) = v["toolCall"]["functionCalls"].as_array() {
        for call in calls {
            let id = call["id"].as_str().unwrap_or("").to_string();
            let name = call["name"].as_str().unwrap_or("").to_string();
            let args = call["args"].clone();
            if !id.is_empty() && !seen_call_ids.insert(id.clone()) {
                continue; // deduplicate across reconnects
            }
            crate::log::info(&format!("live tool: {name} {}", crate::plan::clip(&args.to_string(), 200)));
            emit(LiveEv::Tool(name.clone()));
            let s2 = s.clone();
            let sh2 = sh.clone();
            let agent_tx2 = agent_tx.clone();
            let notify2 = notify.clone();
            let res_tx = tool_res_tx.clone();
            std::thread::spawn(move || {
                let result = dispatch_live_tool(&name, &args, &s2, &sh2, &agent_tx2, &notify2);
                let _ = res_tx.send(json!({
                    "id": id,
                    "name": name,
                    "response": { "result": result }
                }));
            });
        }
    }
}

fn dispatch_live_tool(
    name: &str,
    args: &Value,
    s: &Settings,
    sh: &Arc<Shared>,
    agent_tx: &Sender<Ev>,
    notify: &Notify,
) -> String {
    match name {
        "act_burst" => {
            let raw = args["actions_json"].as_str().unwrap_or("[]");
            let parsed: Result<Vec<Action>, _> = serde_json::from_str(raw);
            match parsed {
                Ok(actions) if !actions.is_empty() => {
                    if let Some(why) = burst_refusal(&actions, raw) {
                        crate::log::info(&format!("live: refused burst ({why})"));
                        return why;
                    }
                    if sh.busy.load(Ordering::SeqCst) {
                        return "A task is running and using the mouse: use steer_task, or stop_task first.".into();
                    }
                    sh.stop.store(false, Ordering::SeqCst);
                    match agent::run_burst_actions(s, sh, agent_tx, notify, &actions) {
                        Ok(msg) => msg,
                        Err(e) => format!("error: {e}"),
                    }
                }
                Ok(_) => "no actions provided".into(),
                Err(e) => format!("invalid actions_json: {e}"),
            }
        }
        "open_app" => {
            let app = args["name"].as_str().unwrap_or("").trim();
            if app.is_empty() {
                return "empty name".into();
            }
            // Glide's own launcher: finds the installed app (or the website) and
            // focuses it if it is already open. No terminal, no menus, no guessing.
            dispatch_live_tool("delegate_task", &serde_json::json!({"goal": format!("open {app}")}), s, sh, agent_tx, notify)
        }
        "delegate_task" => {
            let goal = args["goal"].as_str().unwrap_or("").trim().to_string();
            if goal.is_empty() {
                return "empty goal".into();
            }
            // Live often sends the same request several times in a row: do it once
            {
                static LAST: std::sync::Mutex<Option<(String, Instant)>> = std::sync::Mutex::new(None);
                let key: String = goal.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
                let key = key.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut g = LAST.lock().unwrap();
                if let Some((k, t)) = g.as_ref() {
                    if *k == key && t.elapsed() < Duration::from_secs(20) {
                        crate::log::info(&format!("live: dropped repeat of \"{goal}\""));
                        return "Already doing exactly that. Don't send it again.".into();
                    }
                }
                *g = Some((key, Instant::now()));
            }
            // Live tends to re-delegate the same job ("finish it"): while a task runs,
            // that is a correction to it, not a reason to kill it. A different job
            // comes after Live's stop_task.
            if sh.busy.load(Ordering::SeqCst) {
                sh.steering.lock().unwrap().push(goal.clone());
                notify();
                return format!("A task is running; added to it: {goal}");
            }
            sh.stop.store(false, Ordering::SeqCst);
            agent::spawn(s.clone(), sh.clone(), agent_tx.clone(), notify.clone(), goal.clone());
            format!("Started background task: {goal}")
        }
        "steer_task" => {
            let ins = args["instruction"].as_str().unwrap_or("").trim().to_string();
            if !ins.is_empty() {
                sh.steering.lock().unwrap().push(ins.clone());
                format!("Steered running task: {ins}")
            } else {
                "empty instruction".into()
            }
        }
        "stop_task" => {
            sh.stop.store(true, Ordering::SeqCst);
            *sh.ok_answer.lock().unwrap() = Some(false);
            notify();
            "Stopped".into()
        }
        "update_output" => {
            let op = args["op"].as_str().unwrap_or("show").to_lowercase();
            let mut rep = sh.reply.lock().unwrap();
            match op.as_str() {
                "hide" | "close" | "clear" => {
                    rep.visible = false;
                    rep.pinned = false;
                    if op == "clear" {
                        rep.text.clear();
                    }
                }
                "reset" => {
                    rep.font_size = 15.0;
                    rep.color = None;
                    rep.bg = None;
                    rep.bold = false;
                    rep.italic = false;
                    rep.underline = false;
                    rep.mono = false;
                }
                "append" => {
                    if let Some(t) = args["text"].as_str() {
                        if !rep.text.is_empty() {
                            rep.text.push('\n');
                        }
                        rep.text.push_str(t);
                    }
                    rep.visible = true;
                }
                _ => {
                    if let Some(t) = args["text"].as_str() {
                        rep.text = t.to_string();
                    }
                    rep.visible = true;
                }
            }
            if let Some(title) = args["title"].as_str() {
                rep.title = title.to_string();
            }
            if let Some(sz) = args["size"].as_f64() {
                rep.font_size = (sz as f32).clamp(11.0, 42.0);
            }
            if let Some(c) = args["color"].as_str().and_then(crate::local::parse_color) {
                rep.color = Some(c);
            }
            if let Some(b) = args["bg"].as_str().and_then(crate::local::parse_color) {
                rep.bg = Some(b);
            }
            if let Some(b) = args["bold"].as_bool() {
                rep.bold = b;
            }
            if let Some(it) = args["italic"].as_bool() {
                rep.italic = it;
            }
            if let Some(u) = args["underline"].as_bool() {
                rep.underline = u;
            }
            if let Some(m) = args["mono"].as_bool() {
                rep.mono = m;
            }
            if let Some(pin) = args["pin"].as_bool() {
                rep.pinned = pin;
            }
            rep.rev += 1;
            drop(rep);
            notify();
            "updated output card".into()
        }
        "get_screen_info" => agent::screen_summary_for_live(s),
        other => format!("unknown tool '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_gemini_4_live_setup_with_resumption_and_tools() {
        let s = Settings::default();
        let p = build_setup_payload(&s, Some("handle-123"));
        assert_eq!(p["setup"]["model"].as_str(), Some("models/gemini-4-live"));
        assert_eq!(p["setup"]["sessionResumption"]["handle"].as_str(), Some("handle-123"));
        assert!(p["setup"]["contextWindowCompression"]["slidingWindow"].is_object());
        let decls = p["setup"]["tools"][0]["functionDeclarations"].as_array().unwrap();
        assert!(decls.iter().any(|d| d["name"] == "act_burst"));
        assert!(decls.iter().any(|d| d["name"] == "update_output"));
        assert!(decls.iter().any(|d| d["name"] == "delegate_task"));
    }
}


/// Things Live must not do with raw input: open terminals or the launcher to
/// start apps, type shell commands, or fire the same burst again right away.
fn burst_refusal(actions: &[Action], raw: &str) -> Option<String> {
    for a in actions {
        let keys = a.keys.as_deref().unwrap_or("").to_lowercase().replace(' ', "");
        if keys.contains("ctrl+alt+t") || (a.kind == "key" && matches!(keys.as_str(), "super" | "super_l" | "super_r" | "meta" | "win" | "cmd")) {
            return Some("Refused: don't open a terminal or the app menu. Call open_app with the app's name.".into());
        }
        let text = a.text.as_deref().unwrap_or("").to_lowercase();
        if text.contains("||") || text.contains("&&") || text.starts_with("sudo ") {
            return Some("Refused: no shell commands. Call open_app with the app's name.".into());
        }
    }
    static LAST: std::sync::Mutex<Vec<(String, Instant)>> = std::sync::Mutex::new(Vec::new());
    let key: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let mut g = LAST.lock().unwrap();
    g.retain(|(_, t)| t.elapsed() < Duration::from_secs(10));
    if g.iter().any(|(k, _)| *k == key) {
        return Some("Refused: you just did exactly this and it didn't help. Look at the screen and try something different, or delegate_task.".into());
    }
    g.push((key, Instant::now()));
    None
}

#[cfg(test)]
mod burst_tests {
    use super::*;
    fn acts(j: &str) -> Vec<Action> {
        serde_json::from_str(j).unwrap()
    }
    #[test]
    fn no_terminals_no_repeats() {
        let t = r#"[{"do":"key","keys":"ctrl+alt+t"}]"#;
        assert!(burst_refusal(&acts(t), t).is_some());
        let sh = r#"[{"do":"type","text":"pinta || drawing","enter":true}]"#;
        assert!(burst_refusal(&acts(sh), sh).is_some());
        let c = r#"[{"do":"click","x":431,"y":966}]"#;
        assert!(burst_refusal(&acts(c), c).is_none());
        assert!(burst_refusal(&acts(c), c).is_some());
    }
}
