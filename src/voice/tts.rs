//! Text-to-speech.
//! - Piper (local neural voice, ~60 MB English model) streamed to the speaker through cpal.
//! - System voice: Windows SAPI (no download), or speech-dispatcher / espeak-ng on Linux.
//! - Cloud voice: an OpenAI-compatible /audio/speech endpoint, streamed as raw PCM while it is made.
//!
//! `say()` returns at once; `stop()` cuts speech off (used for barge-in and Stop).

use crate::config::TtsEngine;
use anyhow::{anyhow, Result};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

/// Shared chime buffer mixed into the active TTS Player (so earcons never open a
/// competing 2nd ALSA/cpal playback stream).
static CHIME_Q: Mutex<Option<Arc<Mutex<VecDeque<i16>>>>> = Mutex::new(None);
static CHIME_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(22_050);

/// Push a short 24 kHz earcon into the active shared output stream (resampled to player rate).
pub fn play_chime(samples: Vec<i16>, src_rate: u32) {
    let q = CHIME_Q.lock().unwrap().clone();
    let Some(q) = q else { return };
    let dst_rate = CHIME_RATE.load(Ordering::Relaxed).max(8000);
    let mut qq = q.lock().unwrap();
    if qq.len() > dst_rate as usize {
        return; // don't pile up
    }
    if src_rate == dst_rate {
        qq.extend(samples);
    } else {
        let step = src_rate as f64 / dst_rate as f64;
        let mut pos = 0.0f64;
        while (pos as usize) + 1 < samples.len() {
            let i = pos as usize;
            let f = (pos - i as f64) as f32;
            let a = samples[i] as f32;
            let b = samples[i + 1] as f32;
            qq.push_back((a + (b - a) * f) as i16);
            pos += step;
        }
    }
}

enum Cmd {
    Say(String),
    Stop,
}

#[derive(Clone)]
pub struct Tts {
    tx: Sender<Cmd>,
    pub speaking: Arc<AtomicBool>,
    pub last_text: Arc<Mutex<String>>,
    gen: Arc<AtomicU64>,
}

/// What the cloud voice needs to know.
#[derive(Clone, Default)]
struct CloudCfg {
    provider: Option<crate::config::Provider>,
    model: String,
    voice: String,
    style: String,
    rate: f32,
}

impl Tts {
    /// The voice chosen in Settings.
    pub fn from_settings(s: &crate::config::Settings) -> Tts {
        let cloud = CloudCfg {
            provider: s.provider(&s.cloud_voice_provider).cloned(),
            model: s.cloud_voice_model.clone(),
            voice: s.cloud_voice.clone(),
            style: s.cloud_voice_style.clone(),
            rate: s.tts_rate,
        };
        Tts::build(s.tts_engine, s.piper_voice.clone(), s.tts_rate, cloud)
    }

    pub fn new(engine: TtsEngine, voice: String, rate: f32) -> Tts {
        Tts::build(engine, voice, rate, CloudCfg::default())
    }

    fn build(engine: TtsEngine, voice: String, rate: f32, cloud: CloudCfg) -> Tts {
        let (tx, rx) = channel::<Cmd>();
        let speaking = Arc::new(AtomicBool::new(false));
        let gen = Arc::new(AtomicU64::new(0));
        let t = Tts { tx, speaking: speaking.clone(), last_text: Arc::new(Mutex::new(String::new())), gen: gen.clone() };
        std::thread::Builder::new()
            .name("tts".into())
            .spawn(move || {
                let mut eng: Option<Box<dyn Engine>> = None;
                let mut failed = false;
                for cmd in rx {
                    match cmd {
                        Cmd::Stop => {
                            if let Some(e) = eng.as_mut() {
                                e.stop();
                            }
                            speaking.store(false, Ordering::SeqCst);
                        }
                        Cmd::Say(text) => {
                            if engine == TtsEngine::Off {
                                continue;
                            }
                            if eng.is_none() && !failed {
                                let made = if engine == TtsEngine::Cloud { CloudVoice::new(cloud.clone(), speaking.clone()).map(|c| Box::new(c) as Box<dyn Engine>) } else { make(engine, &voice, rate, speaking.clone()) };
                                match made {
                                    Ok(e) => eng = Some(e),
                                    Err(e) => {
                                        crate::log::warn(&format!("voice output unavailable: {e}"));
                                        failed = true;
                                        // fall back to the system voice
                                        // fall back to the offline natural voice, then the system voice
                                        if engine == TtsEngine::Cloud {
                                            if let Ok(e) = make(TtsEngine::Piper, &voice, rate, speaking.clone()) {
                                                eng = Some(e);
                                            }
                                        }
                                        if eng.is_none() && (engine == TtsEngine::Piper || engine == TtsEngine::Cloud) {
                                            if let Ok(e) = make(TtsEngine::System, &voice, rate, speaking.clone()) {
                                                eng = Some(e);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(e) = eng.as_mut() {
                                speaking.store(true, Ordering::SeqCst);
                                if let Err(err) = e.say(&text) {
                                    crate::log::warn(&format!("speak: {err}"));
                                    speaking.store(false, Ordering::SeqCst);
                                }
                            }
                        }
                    }
                }
            })
            .ok();
        let _ = &t.gen;
        t
    }

    pub fn say(&self, text: &str) {
        let text = clean(text);
        if text.is_empty() {
            return;
        }
        *self.last_text.lock().unwrap() = text.clone();
        self.gen.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Say(text));
    }

    pub fn stop(&self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
    }
}

/// Strip things that sound bad read aloud.
fn clean(t: &str) -> String {
    let t = t.replace(['*', '#', '`', '_'], " ");
    let mut out = String::new();
    for w in t.split_whitespace() {
        if w.starts_with("http://") || w.starts_with("https://") {
            out.push_str("the link ");
            continue;
        }
        out.push_str(w);
        out.push(' ');
    }
    out.trim().chars().take(600).collect()
}

trait Engine {
    fn say(&mut self, text: &str) -> Result<()>;
    fn stop(&mut self);
}

fn make(engine: TtsEngine, voice: &str, rate: f32, speaking: Arc<AtomicBool>) -> Result<Box<dyn Engine>> {
    match engine {
        TtsEngine::Piper => Ok(Box::new(Piper::new(voice, rate, speaking)?)),
        TtsEngine::System if std::env::var_os("GLIDE_TEST_TTS").is_some() => Ok(Box::new(Silent { speaking })),
        TtsEngine::System => system(rate, speaking),
        TtsEngine::Off => Err(anyhow!("off")),
        TtsEngine::Cloud => Err(anyhow!("cloud voice needs its settings")),
    }
}

/// A cloud voice: POST {base}/audio/speech with response_format "pcm" (24 kHz,
/// 16-bit mono) and play the audio while it downloads, so speech starts in a
/// fraction of a second.
struct CloudVoice {
    cfg: CloudCfg,
    player: Player,
    /// bumped by stop(); a download that sees a newer value stops feeding the speaker
    gen: Arc<AtomicU64>,
}

impl CloudVoice {
    fn new(cfg: CloudCfg, speaking: Arc<AtomicBool>) -> Result<CloudVoice> {
        let p = cfg.provider.as_ref().ok_or_else(|| anyhow!("pick a provider for the cloud voice in Settings → Voice"))?;
        if p.needs_key && crate::keys::rotation(&p.id).is_empty() {
            return Err(anyhow!("the cloud voice needs a {} key", p.name));
        }
        Ok(CloudVoice { cfg, player: Player::new(24_000, speaking)?, gen: Arc::new(AtomicU64::new(0)) })
    }
}

impl CloudVoice {
    /// Gemini speech: streamGenerateContent with AUDIO output; each SSE event
    /// carries base64 16-bit PCM at 24 kHz.
    fn say_gemini(&mut self, prov: crate::config::Provider, text: &str) -> Result<()> {
        let style = self.cfg.style.trim();
        let prompt = if style.is_empty() { text.to_string() } else { format!("Say in this style ({style}): {text}") };
        let body = serde_json::json!({
            "contents": [{"parts": [{"text": prompt}]}],
            "generationConfig": {
                "responseModalities": ["AUDIO"],
                "speechConfig": {"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": self.cfg.voice}}}
            }
        });
        let url = format!("{}/models/{}:streamGenerateContent?alt=sse", prov.base_url.trim_end_matches('/'), self.cfg.model);
        let q = self.player.queue.clone();
        let armed = self.player.armed.clone();
        let gen = self.gen.clone();
        let mine = gen.load(Ordering::SeqCst);
        std::thread::spawn(move || {
            use base64::Engine as _;
            use std::io::BufRead;
            let t0 = std::time::Instant::now();
            let headers = crate::providers::extra_headers(&prov);
            let resp = crate::providers::with_keys(&prov, |key| {
                let mut rb = crate::providers::agent().post(&url).header("content-type", "application/json").header("x-goog-api-key", key);
                for (k, v) in &headers {
                    rb = rb.header(k, v);
                }
                Ok(rb.send_json(&body)?)
            });
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    crate::log::warn(&format!("cloud voice: {}", crate::keys::redact(&e.to_string())));
                    armed.store(true, Ordering::SeqCst);
                    return;
                }
            };
            let rd = std::io::BufReader::new(resp.into_body().into_reader());
            let mut first = true;
            for line in rd.lines() {
                let Ok(line) = line else { break };
                if gen.load(Ordering::SeqCst) != mine {
                    return;
                }
                let Some(data) = line.strip_prefix("data:") else { continue };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(data.trim()) else { continue };
                for part in v["candidates"][0]["content"]["parts"].as_array().cloned().unwrap_or_default() {
                    let Some(b64) = part["inlineData"]["data"].as_str() else { continue };
                    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else { continue };
                    if first {
                        crate::log::info(&format!("cloud voice first audio in {} ms", t0.elapsed().as_millis()));
                        first = false;
                        armed.store(true, Ordering::SeqCst);
                    }
                    let mut q = q.lock().unwrap();
                    for c in bytes.chunks_exact(2) {
                        q.push_back(i16::from_le_bytes([c[0], c[1]]));
                    }
                }
            }
            armed.store(true, Ordering::SeqCst);
        });
        Ok(())
    }
}

impl Engine for CloudVoice {
    fn say(&mut self, text: &str) -> Result<()> {
        let prov = self.cfg.provider.clone().ok_or_else(|| anyhow!("no cloud voice provider"))?;
        if prov.wire == crate::config::Wire::Gemini {
            return self.say_gemini(prov, text);
        }
        let mut body = serde_json::json!({
            "model": self.cfg.model,
            "input": text,
            "voice": self.cfg.voice,
            "response_format": "pcm",
        });
        if !self.cfg.style.trim().is_empty() {
            body["instructions"] = serde_json::json!(self.cfg.style.trim());
        }
        if (self.cfg.rate - 1.0).abs() > 0.02 {
            body["speed"] = serde_json::json!(self.cfg.rate.clamp(0.5, 2.0));
        }
        let url = format!("{}/audio/speech", prov.base_url.trim_end_matches('/'));
        let q = self.player.queue.clone();
        let armed = self.player.armed.clone();
        let gen = self.gen.clone();
        let mine = gen.load(Ordering::SeqCst);
        // armed (which ends "speaking" after a short silence) only once audio arrives,
        // so the wait for the first bytes doesn't count as the end of speech
        std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            let headers = crate::providers::extra_headers(&prov);
            let resp = crate::providers::with_keys(&prov, |key| {
                let mut rb = crate::providers::agent().post(&url).header("content-type", "application/json");
                if !key.is_empty() {
                    rb = rb.header("authorization", &format!("Bearer {key}"));
                }
                for (k, v) in &headers {
                    rb = rb.header(k, v);
                }
                Ok(rb.send_json(&body)?)
            });
            let resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    crate::log::warn(&format!("cloud voice: {}", crate::keys::redact(&e.to_string())));
                    armed.store(true, Ordering::SeqCst);
                    return;
                }
            };
            use std::io::Read;
            let mut rd = resp.into_body().into_reader();
            let mut buf = [0u8; 4800];
            let mut odd: Option<u8> = None;
            let mut first = true;
            loop {
                if gen.load(Ordering::SeqCst) != mine {
                    return;
                }
                let n = match rd.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if first {
                    crate::log::info(&format!("cloud voice first audio in {} ms", t0.elapsed().as_millis()));
                    first = false;
                    armed.store(true, Ordering::SeqCst);
                }
                let mut q = q.lock().unwrap();
                let mut i = 0;
                if let Some(b) = odd.take() {
                    q.push_back(i16::from_le_bytes([b, buf[0]]));
                    i = 1;
                }
                while i + 1 < n {
                    q.push_back(i16::from_le_bytes([buf[i], buf[i + 1]]));
                    i += 2;
                }
                if i < n {
                    odd = Some(buf[i]);
                }
            }
            armed.store(true, Ordering::SeqCst);
        });
        Ok(())
    }
    fn stop(&mut self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        self.player.queue.lock().unwrap().clear();
    }
}

/// Test voice (GLIDE_TEST_TTS): no sound, but "speaks" for as long as a real
/// voice would and logs the words, so echo handling can be tested.
struct Silent {
    speaking: Arc<AtomicBool>,
}

impl Engine for Silent {
    fn say(&mut self, text: &str) -> Result<()> {
        crate::log::info(&format!("test voice says: {text}"));
        let sp = self.speaking.clone();
        let ms = 300 + text.len() as u64 * 55;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            sp.store(false, Ordering::SeqCst);
        });
        Ok(())
    }
    fn stop(&mut self) {
        self.speaking.store(false, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------- Piper

struct Piper {
    exe: std::path::PathBuf,
    model: std::path::PathBuf,
    rate: f32,
    sample_rate: u32,
    child: Option<std::process::Child>,
    player: Player,
    speaking: Arc<AtomicBool>,
}

/// Some newer HuggingFace Piper voice configs (e.g. en_GB-alan-medium) contain
/// 2-codepoint diphthong entries in `phoneme_id_map` that cause Piper 2023.11.14
/// to abort with SIGABRT ("Phonemes must be one codepoint"). Strip those invalid
/// entries once in place so the voice loads cleanly.
fn sanitize_piper_json(model: &std::path::Path) {
    let jp = model.with_extension("onnx.json");
    let Ok(raw) = std::fs::read_to_string(&jp) else { return };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw) else { return };
    if let Some(map) = v.get_mut("phoneme_id_map").and_then(|m| m.as_object_mut()) {
        let before = map.len();
        map.retain(|k, _| k.chars().count() == 1);
        if map.len() != before {
            crate::log::info(&format!(
                "sanitized {} multi-codepoint phoneme(s) in {}",
                before - map.len(),
                jp.display()
            ));
            if let Ok(clean) = serde_json::to_string_pretty(&v) {
                let _ = std::fs::write(&jp, clean);
            }
        }
    }
}

impl Piper {
    fn new(voice: &str, rate: f32, speaking: Arc<AtomicBool>) -> Result<Piper> {
        let exe = super::models::piper_exe();
        let mut model = super::models::voice_model(voice);
        if !exe.exists() {
            return Err(anyhow!("Piper isn't downloaded yet"));
        }
        if !model.exists() {
            // Fall back to any installed voice on disk if the configured one is missing
            for alt in ["en_US-lessac-medium", "en_US-amy-low", "en_GB-alan-low"] {
                let p = super::models::voice_model(alt);
                if p.exists() {
                    model = p;
                    break;
                }
            }
        }
        if !model.exists() {
            return Err(anyhow!("Piper voice isn't downloaded yet"));
        }
        sanitize_piper_json(&model);
        let cfg = std::fs::read_to_string(model.with_extension("onnx.json")).unwrap_or_default();
        let sample_rate = serde_json::from_str::<serde_json::Value>(&cfg).ok().and_then(|v| v["audio"]["sample_rate"].as_u64()).unwrap_or(22050) as u32;
        let player = Player::new(sample_rate, speaking.clone())?;
        Ok(Piper { exe, model, rate, sample_rate, child: None, player, speaking })
    }

    fn ensure(&mut self) -> Result<()> {
        if let Some(c) = self.child.as_mut() {
            if c.try_wait()?.is_none() {
                return Ok(());
            }
        }
        sanitize_piper_json(&self.model);
        let dir = self.exe.parent().unwrap().to_path_buf();
        let mut cmd = std::process::Command::new(&self.exe);
        cmd.arg("--model").arg(&self.model).arg("--output-raw").arg("--length_scale").arg(format!("{:.2}", 1.0 / self.rate.max(0.3)));
        cmd.arg("--sentence_silence").arg("0.1");
        cmd.current_dir(&dir).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        #[cfg(unix)]
        cmd.env("LD_LIBRARY_PATH", &dir);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd.spawn()?;
        let mut out = child.stdout.take().unwrap();
        let q = self.player.queue.clone();
        let armed = self.player.armed.clone();
        let sp = self.speaking.clone();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = [0u8; 4096];
            let mut odd: Option<u8> = None;
            loop {
                let n = match out.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        // Piper exited or crashed: NEVER leave `speaking` stuck true!
                        armed.store(true, Ordering::SeqCst);
                        if q.lock().unwrap().is_empty() {
                            sp.store(false, Ordering::SeqCst);
                        }
                        break;
                    }
                    Ok(n) => n,
                };
                // arm end-of-speech silence detector ONLY once real PCM bytes arrive
                // so Piper's cold-start load time never prematurely clears `speaking`
                armed.store(true, Ordering::SeqCst);
                let mut q = q.lock().unwrap();
                let mut i = 0;
                if let Some(b) = odd.take() {
                    q.push_back(i16::from_le_bytes([b, buf[0]]));
                    i = 1;
                }
                while i + 1 < n {
                    q.push_back(i16::from_le_bytes([buf[i], buf[i + 1]]));
                    i += 2;
                }
                if i < n {
                    odd = Some(buf[i]);
                }
            }
        });
        self.child = Some(child);
        let _ = self.sample_rate;
        Ok(())
    }
}

impl Engine for Piper {
    fn say(&mut self, text: &str) -> Result<()> {
        use std::io::Write;
        self.ensure()?;
        let line = text.replace('\n', " ");
        let c = self.child.as_mut().unwrap();
        let stdin = c.stdin.as_mut().ok_or_else(|| anyhow!("piper stdin closed"))?;
        writeln!(stdin, "{line}")?;
        stdin.flush()?;
        Ok(())
    }
    fn stop(&mut self) {
        // Only clear queued audio if currently speaking; keep the warm Piper process
        // alive when idle so the next reply starts in ~30 ms instead of cold-reloading!
        let mut q = self.player.queue.lock().unwrap();
        let had_audio = !q.is_empty();
        q.clear();
        drop(q);
        if had_audio {
            if let Some(mut c) = self.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// Plays a queue of mono i16 samples at `rate` on the default output device.
/// Automatically recovers if Linux ALSA hits a buffer underrun, and mixes in
/// earcon chimes on the exact same stream.
pub struct Player {
    pub(crate) queue: Arc<Mutex<VecDeque<i16>>>,
    pub(crate) armed: Arc<AtomicBool>,
    _keep: std::sync::mpsc::Sender<()>,
}

impl Player {
    pub fn new(rate: u32, speaking: Arc<AtomicBool>) -> Result<Player> {
        let queue = Arc::new(Mutex::new(VecDeque::<i16>::new()));
        let chimes = Arc::new(Mutex::new(VecDeque::<i16>::new()));
        *CHIME_Q.lock().unwrap() = Some(chimes.clone());
        CHIME_RATE.store(rate, Ordering::Relaxed);
        let armed = Arc::new(AtomicBool::new(false));
        let (keep_tx, keep_rx) = channel::<()>();
        let (ok_tx, ok_rx) = channel::<Result<()>>();
        let q = queue.clone();
        let a = armed.clone();
        std::thread::spawn(move || {
            let err_flag = Arc::new(AtomicBool::new(false));
            match open_out(rate, q.clone(), chimes.clone(), a.clone(), speaking.clone(), err_flag.clone()) {
                Ok(stream) => {
                    let mut s = Some(stream);
                    let _ = ok_tx.send(Ok(()));
                    let mut silent_ticks = 0u32;
                    loop {
                        match keep_rx.recv_timeout(std::time::Duration::from_millis(250)) {
                            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                // Hard watchdog: NEVER allow `speaking` to stay stuck true when queue is empty!
                                // (Protects against Piper crashes, ALSA stalls, or empty TTS responses.)
                                if speaking.load(Ordering::Relaxed) && q.lock().unwrap().is_empty() {
                                    silent_ticks += 1;
                                    let limit = if a.load(Ordering::Relaxed) { 3 } else { 14 }; // 0.75 s once armed, 3.5 s max startup wait
                                    if silent_ticks >= limit {
                                        crate::log::warn("tts watchdog: cleared stuck speaking state");
                                        a.store(false, Ordering::SeqCst);
                                        speaking.store(false, Ordering::SeqCst);
                                        silent_ticks = 0;
                                    }
                                } else {
                                    silent_ticks = 0;
                                }
                                // Recover transparently if ALSA reported a stream error/underrun
                                if err_flag.swap(false, Ordering::SeqCst) {
                                    s.take();
                                    std::thread::sleep(std::time::Duration::from_millis(40));
                                    match open_out(rate, q.clone(), chimes.clone(), a.clone(), speaking.clone(), err_flag.clone()) {
                                        Ok(ns) => s = Some(ns),
                                        Err(e) => {
                                            crate::log::warn(&format!("speaker reopen failed: {e}"));
                                            speaking.store(false, Ordering::SeqCst);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    drop(s);
                }
                Err(e) => {
                    let _ = ok_tx.send(Err(e));
                }
            }
        });
        ok_rx.recv().map_err(|_| anyhow!("audio thread died"))??;
        Ok(Player { queue, armed, _keep: keep_tx })
    }

    pub fn push_i16(&self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let mut q = self.queue.lock().unwrap();
        // Bound latency to ~8 seconds so audio never falls hopelessly behind
        if q.len() > 24_000 * 8 {
            let drop_n = q.len() - 24_000 * 4;
            q.drain(..drop_n);
        }
        q.extend(samples.iter().copied());
        self.armed.store(true, Ordering::Relaxed);
    }

    pub fn clear(&self) {
        self.queue.lock().unwrap().clear();
        self.armed.store(false, Ordering::Relaxed);
    }
}

fn open_out(
    rate: u32,
    q: Arc<Mutex<VecDeque<i16>>>,
    chimes: Arc<Mutex<VecDeque<i16>>>,
    armed: Arc<AtomicBool>,
    speaking: Arc<AtomicBool>,
    err_flag: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let dev = cpal::default_host().default_output_device().ok_or_else(|| anyhow!("no speaker found"))?;
    let cfg = dev.default_output_config()?;
    let ch = cfg.channels() as usize;
    let out_rate = cfg.sample_rate() as f64;
    let fmt = cfg.sample_format();
    let scfg: cpal::StreamConfig = cfg.into();
    let step = rate as f64 / out_rate;
    let mut pos = 0f64;
    let mut cpos = 0f64;
    let mut idle = 0u32;
    let next_from = move |q: &mut VecDeque<i16>, p: &mut f64| -> Option<f32> {
        if q.len() < 2 {
            return None;
        }
        let a = q[0] as f32 / 32768.0;
        let b = q[1] as f32 / 32768.0;
        let s = a + (b - a) * *p as f32;
        *p += step;
        while *p >= 1.0 {
            *p -= 1.0;
            q.pop_front();
            if q.len() < 2 {
                break;
            }
        }
        Some(s)
    };
    let err = move |e| {
        crate::log::warn(&format!("speaker: {e}"));
        err_flag.store(true, Ordering::SeqCst);
    };
    macro_rules! build {
        ($t:ty, $conv:expr) => {
            dev.build_output_stream(
                scfg.clone(),
                move |data: &mut [$t], _: &cpal::OutputCallbackInfo| {
                    let conv = $conv;
                    let mut qq = q.lock().unwrap();
                    let mut cq = chimes.lock().unwrap();
                    let mut any = false;
                    for frame in data.chunks_mut(ch) {
                        let s = next_from(&mut qq, &mut pos);
                        any |= s.is_some();
                        let c = next_from(&mut cq, &mut cpos).unwrap_or(0.0);
                        let mix = (s.unwrap_or(0.0) + c).clamp(-1.0, 1.0);
                        let v = conv(mix);
                        for x in frame.iter_mut() {
                            *x = v;
                        }
                    }
                    if any {
                        idle = 0;
                    } else if armed.load(Ordering::Relaxed) {
                        idle += 1;
                        if idle > 30 {
                            armed.store(false, Ordering::Relaxed);
                            speaking.store(false, Ordering::Relaxed);
                        }
                    }
                },
                err,
                None,
            )?
        };
    }
    let s = match fmt {
        cpal::SampleFormat::F32 => build!(f32, |x: f32| x),
        cpal::SampleFormat::I16 => build!(i16, |x: f32| (x * 32767.0) as i16),
        cpal::SampleFormat::U16 => build!(u16, |x: f32| (x * 32767.0 + 32768.0) as u16),
        cpal::SampleFormat::I32 => build!(i32, |x: f32| (x * 2147483647.0) as i32),
        f => return Err(anyhow!("speaker sample format {f:?} not supported")),
    };
    s.play()?;
    Ok(s)
}

// ---------------------------------------------------------------- system voice

#[cfg(not(windows))]
fn system(rate: f32, speaking: Arc<AtomicBool>) -> Result<Box<dyn Engine>> {
    let prog = ["spd-say", "espeak-ng", "espeak"].into_iter().find(|p| crate::apps::which(p)).ok_or_else(|| anyhow!("no system voice found (install speech-dispatcher or espeak-ng)"))?;
    Ok(Box::new(Cli { prog, rate, child: Arc::new(Mutex::new(None)), speaking }))
}

#[cfg(not(windows))]
struct Cli {
    prog: &'static str,
    rate: f32,
    child: Arc<Mutex<Option<std::process::Child>>>,
    speaking: Arc<AtomicBool>,
}

#[cfg(not(windows))]
impl Engine for Cli {
    fn say(&mut self, text: &str) -> Result<()> {
        self.stop();
        let mut c = std::process::Command::new(self.prog);
        match self.prog {
            "spd-say" => {
                c.arg("-w").arg("-l").arg("en").arg("-r").arg(format!("{}", ((self.rate - 1.0) * 100.0).clamp(-100.0, 100.0) as i32)).arg("--").arg(text);
            }
            _ => {
                c.arg("-s").arg(format!("{}", (175.0 * self.rate) as i32)).arg("--").arg(text);
            }
        }
        c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let child = c.spawn()?;
        *self.child.lock().unwrap() = Some(child);
        let slot = self.child.clone();
        let sp = self.speaking.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let mut g = slot.lock().unwrap();
            match g.as_mut() {
                Some(c) => {
                    if !matches!(c.try_wait(), Ok(None)) {
                        *g = None;
                        sp.store(false, Ordering::SeqCst);
                        break;
                    }
                }
                None => break,
            }
        });
        Ok(())
    }
    fn stop(&mut self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if self.prog == "spd-say" {
            let _ = std::process::Command::new("spd-say").arg("-C").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        }
    }
}

#[cfg(windows)]
fn system(rate: f32, speaking: Arc<AtomicBool>) -> Result<Box<dyn Engine>> {
    Ok(Box::new(sapi::Sapi::new(rate, speaking)?))
}

#[cfg(windows)]
mod sapi {
    use super::Engine;
    use anyhow::Result;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use windows::core::HSTRING;
    use windows::Win32::Media::Speech::{ISpVoice, SpVoice, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};

    pub struct Sapi {
        v: ISpVoice,
        speaking: Arc<AtomicBool>,
    }

    impl Sapi {
        pub fn new(rate: f32, speaking: Arc<AtomicBool>) -> Result<Sapi> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let v: ISpVoice = CoCreateInstance(&SpVoice, None, CLSCTX_ALL)?;
                let r = (((rate - 1.0) * 10.0).round() as i32).clamp(-10, 10);
                let _ = v.SetRate(r);
                // poll until done so `speaking` is accurate
                let v2 = v.clone();
                let sp = speaking.clone();
                let _ = (v2, sp);
                Ok(Sapi { v, speaking })
            }
        }
    }

    impl Engine for Sapi {
        fn say(&mut self, text: &str) -> Result<()> {
            unsafe {
                self.v.Speak(&HSTRING::from(text), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32, None)?;
            }
            // SAPI has no easy "done" callback here; estimate from text length.
            let sp = self.speaking.clone();
            let ms = 400 + text.len() as u64 * 65;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                sp.store(false, Ordering::SeqCst);
            });
            Ok(())
        }
        fn stop(&mut self) {
            unsafe {
                let _ = self.v.Speak(&HSTRING::from(""), (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32, None);
            }
            self.speaking.store(false, Ordering::SeqCst);
        }
    }
}
