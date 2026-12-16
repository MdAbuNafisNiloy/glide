//! Live speech-to-text with multi-engine support and dynamic VAD noise gating:
//! - Vosk (small 40 MB or large offline streaming models)
//! - Whisper Local (offline whisper.cpp on VAD-segmented speech)
//! - Whisper Cloud (Groq / OpenAI /audio/transcriptions, ~150 ms)
//! Supports Always-On, Wake-Word + Follow-Up, and Push-to-Talk modes.

use crate::config::{Settings, SttEngine, VoiceMode};
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::ffi::{c_char, c_float, c_int, c_short, c_void, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Heard {
    Partial(String),
    /// text and average word confidence (0..1; 1.0 when unknown)
    Final(String, f32),
    Error(String),
}

type ModelNew = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type RecNew = unsafe extern "C" fn(*mut c_void, c_float) -> *mut c_void;
type Accept = unsafe extern "C" fn(*mut c_void, *const c_short, c_int) -> c_int;
type GetStr = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type Free = unsafe extern "C" fn(*mut c_void);
type SetLog = unsafe extern "C" fn(c_int);
type SetWords = unsafe extern "C" fn(*mut c_void, c_int);
type Reset = unsafe extern "C" fn(*mut c_void);

struct Vosk {
    _lib: libloading::Library,
    model_new: ModelNew,
    model_free: Free,
    rec_new: RecNew,
    rec_free: Free,
    accept: Accept,
    partial: GetStr,
    result: GetStr,
    set_words: Option<SetWords>,
    reset: Option<Reset>,
}

impl Vosk {
    fn load(path: &Path) -> Result<Vosk> {
        unsafe {
            #[cfg(windows)]
            let lib: libloading::Library = libloading::os::windows::Library::load_with_flags(path, 0x0000_0008 /* LOAD_WITH_ALTERED_SEARCH_PATH */)?.into();
            #[cfg(not(windows))]
            let lib = libloading::Library::new(path)?;
            let set_log: libloading::Symbol<SetLog> = lib.get(b"vosk_set_log_level\0")?;
            set_log(-1);
            let v = Vosk {
                model_new: *lib.get::<ModelNew>(b"vosk_model_new\0")?,
                model_free: *lib.get::<Free>(b"vosk_model_free\0")?,
                rec_new: *lib.get::<RecNew>(b"vosk_recognizer_new\0")?,
                rec_free: *lib.get::<Free>(b"vosk_recognizer_free\0")?,
                accept: *lib.get::<Accept>(b"vosk_recognizer_accept_waveform_s\0")?,
                partial: *lib.get::<GetStr>(b"vosk_recognizer_partial_result\0")?,
                result: *lib.get::<GetStr>(b"vosk_recognizer_result\0")?,
                set_words: lib.get::<SetWords>(b"vosk_recognizer_set_words\0").ok().map(|f| *f),
                reset: lib.get::<Reset>(b"vosk_recognizer_reset\0").ok().map(|f| *f),
                _lib: lib,
            };
            Ok(v)
        }
    }
}

fn json_field(p: *const c_char, key: &str) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string();
    serde_json::from_str::<serde_json::Value>(&s)
        .ok()
        .and_then(|v| v.get(key).and_then(|x| x.as_str()).map(|x| x.trim().to_string()))
        .unwrap_or_default()
}

/// Text and mean word confidence from a Vosk final result.
fn final_result(p: *const c_char) -> (String, f32) {
    if p.is_null() {
        return (String::new(), 0.0);
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().to_string();
    parse_final(&s)
}

pub fn parse_final(s: &str) -> (String, f32) {
    let v: serde_json::Value = serde_json::from_str(s).unwrap_or_default();
    let text = v["text"].as_str().unwrap_or("").trim().to_string();
    let confs: Vec<f64> = v["result"].as_array().map(|a| a.iter().filter_map(|w| w["conf"].as_f64()).collect()).unwrap_or_default();
    let conf = if confs.is_empty() { 1.0 } else { (confs.iter().sum::<f64>() / confs.len() as f64) as f32 };
    (text, conf)
}

pub struct Listener {
    pub rx: Receiver<Heard>,
    /// set to throw away whatever the recognizer has heard so far
    pub reset: Arc<AtomicBool>,
    /// true = drop audio (mic muted)
    pub muted: Arc<AtomicBool>,
    /// true while the user holds the push-to-talk key (in PushToTalk mode)
    pub ptt_active: Arc<AtomicBool>,
    /// mic level 0..1000 for the UI meter
    pub level: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub fn ready(model_dir: &Path) -> Result<()> {
    if !super::models::vosk_lib_path().exists() {
        return Err(anyhow!("speech recognizer library not downloaded"));
    }
    if !model_dir.exists() {
        return Err(anyhow!("speech model not found at {}", model_dir.display()));
    }
    Ok(())
}

pub fn ready_for(s: &Settings) -> Result<()> {
    match s.stt_engine {
        SttEngine::VoskSmall | SttEngine::VoskLarge => ready(&s.stt_dir()),
        SttEngine::WhisperLocal => {
            if super::models::whisper_exe().is_none() {
                return Err(anyhow!("whisper-cli not found (install whisper.cpp or place whisper-cli in voice/whisper/)"));
            }
            let mp = super::models::whisper_model_path(&s.whisper_model);
            if !mp.exists() {
                return Err(anyhow!("Whisper model not downloaded ({})", mp.display()));
            }
            Ok(())
        }
        SttEngine::WhisperCloud => {
            let p = s.provider(&s.cloud_stt_provider).ok_or_else(|| anyhow!("unknown cloud STT provider"))?;
            if p.needs_key && crate::keys::rotation(&p.id).is_empty() {
                return Err(anyhow!("add a {} API key for Cloud Whisper", p.name));
            }
            Ok(())
        }
    }
}

/// Test microphone: lines appended to the file at GLIDE_TEST_HEAR ("text" or
/// "text|0.8") arrive as finished phrases, exactly as Vosk would deliver them,
/// and are lost while the mic is muted, just like real audio.
pub fn start_scripted(path: std::path::PathBuf, notify: Arc<dyn Fn() + Send + Sync>) -> Listener {
    let (tx, rx) = channel();
    let muted = Arc::new(AtomicBool::new(false));
    let ptt_active = Arc::new(AtomicBool::new(false));
    let level = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let reset = Arc::new(AtomicBool::new(false));
    {
        let (muted, stop, reset, level) = (muted.clone(), stop.clone(), reset.clone(), level.clone());
        std::thread::spawn(move || {
            let mut seen = std::fs::read_to_string(&path).map(|s| s.len()).unwrap_or(0);
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                reset.store(false, Ordering::SeqCst);
                let all = std::fs::read_to_string(&path).unwrap_or_default();
                if all.len() <= seen {
                    continue;
                }
                let new = all[seen..].to_string();
                seen = all.len();
                for line in new.lines().filter(|l| !l.trim().is_empty()) {
                    if muted.load(Ordering::SeqCst) {
                        crate::log::info(&format!("test mic (muted, not heard): {line}"));
                        continue;
                    }
                    let (t, c) = match line.rsplit_once('|') {
                        Some((t, c)) => (t.to_string(), c.trim().parse().unwrap_or(1.0)),
                        None => (line.to_string(), 1.0),
                    };
                    let words: Vec<&str> = t.split_whitespace().collect();
                    if words.len() > 2 {
                        for n in 1..=words.len() {
                            let _ = tx.send(Heard::Partial(words[..n].join(" ")));
                            level.store(200 + (n as u32 * 37) % 200, Ordering::Relaxed);
                            notify();
                            std::thread::sleep(std::time::Duration::from_millis(220));
                        }
                        level.store(0, Ordering::Relaxed);
                    }
                    crate::log::info(&format!("test mic heard: {t}"));
                    let _ = tx.send(Heard::Final(t, c));
                    notify();
                }
            }
        });
    }
    Listener { rx, reset, muted, ptt_active, level, stop }
}

/// Start listening with Vosk on a specific model directory (CLI helper).
pub fn start(model_dir: &Path, notify: Arc<dyn Fn() + Send + Sync>) -> Result<Listener> {
    let mut s = Settings::load();
    s.stt_engine = SttEngine::VoskSmall;
    s.stt_model_dir = model_dir.to_string_lossy().to_string();
    start_with_settings(&s, notify)
}

/// Start listening using the configured STT engine (Vosk / WhisperLocal / WhisperCloud).
pub fn start_with_settings(s: &Settings, notify: Arc<dyn Fn() + Send + Sync>) -> Result<Listener> {
    ready_for(s)?;
    let (tx, rx) = channel();
    let muted = Arc::new(AtomicBool::new(false));
    let ptt_active = Arc::new(AtomicBool::new(false));
    let level = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let reset = Arc::new(AtomicBool::new(false));
    let (atx, arx) = channel::<Vec<i16>>();
    let (ok_tx, ok_rx) = channel::<Result<()>>();
    let engine = s.stt_engine;
    let ptt_mode = s.voice_mode == VoiceMode::PushToTalk;

    {
        let stop = stop.clone();
        let reset = reset.clone();
        let notify = notify.clone();
        let ptt = ptt_active.clone();
        let s2 = s.clone();
        std::thread::Builder::new().name("stt".into()).spawn(move || match engine {
            SttEngine::VoskSmall | SttEngine::VoskLarge => recognize_vosk(s2.stt_dir(), arx, tx, stop, reset, ptt, ptt_mode, notify, ok_tx),
            SttEngine::WhisperLocal | SttEngine::WhisperCloud => recognize_whisper(s2, arx, tx, stop, reset, ptt, ptt_mode, notify, ok_tx),
        })?;
    }
    ok_rx.recv().map_err(|_| anyhow!("speech recognizer thread died"))??;
    {
        let muted = muted.clone();
        let level = level.clone();
        let stop = stop.clone();
        let (etx, erx) = channel::<Result<()>>();
        std::thread::Builder::new().name("mic".into()).spawn(move || {
            match open_mic(atx, muted, level) {
                Ok(stream) => {
                    let _ = etx.send(Ok(()));
                    while !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    drop(stream);
                }
                Err(e) => {
                    let _ = etx.send(Err(e));
                }
            }
        })?;
        erx.recv().map_err(|_| anyhow!("microphone thread died"))??;
    }
    Ok(Listener { rx, reset, muted, ptt_active, level, stop })
}

/// Adaptive energy VAD with auto-calibrating ambient noise floor.
pub struct Vad {
    noise_floor: f32,
    speaking: bool,
    silent_samples: usize,
    speech_samples: usize,
}

impl Vad {
    pub fn new() -> Self {
        Vad { noise_floor: 0.008, speaking: false, silent_samples: 0, speech_samples: 0 }
    }

    /// Feed a 16 kHz PCM chunk. Returns `(is_speech_now, utterance_just_ended)`.
    pub fn push(&mut self, chunk: &[i16]) -> (bool, bool) {
        if chunk.is_empty() {
            return (self.speaking, false);
        }
        let rms = (chunk.iter().map(|&s| {
            let f = s as f32 / 32768.0;
            f * f
        }).sum::<f32>() / chunk.len() as f32).sqrt();
        let thresh = (self.noise_floor * 2.0).clamp(0.008, 0.08);
        if rms > thresh {
            self.speaking = true;
            self.silent_samples = 0;
            self.speech_samples += chunk.len();
            return (true, false);
        }
        if self.speaking {
            self.silent_samples += chunk.len();
            // ~650 ms of trailing silence ends the utterance
            if self.silent_samples >= 10_400 {
                let had_voice = self.speech_samples >= 3_200; // >= 200 ms of real speech
                self.speaking = false;
                self.silent_samples = 0;
                self.speech_samples = 0;
                return (false, had_voice);
            }
            return (true, false);
        }
        // slowly track ambient noise floor during silence
        self.noise_floor = self.noise_floor * 0.96 + rms * 0.04;
        (false, false)
    }

    pub fn reset(&mut self) {
        self.speaking = false;
        self.silent_samples = 0;
        self.speech_samples = 0;
    }
}

/// Encode 16 kHz mono 16-bit PCM into a standard WAV byte buffer.
pub fn encode_wav_16k_mono(pcm: &[i16]) -> Vec<u8> {
    let data_bytes = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&16_000u32.to_le_bytes()); // sample rate
    out.extend_from_slice(&32_000u32.to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in pcm {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn recognize_whisper(
    s: Settings,
    arx: Receiver<Vec<i16>>,
    tx: Sender<Heard>,
    stop: Arc<AtomicBool>,
    reset: Arc<AtomicBool>,
    ptt: Arc<AtomicBool>,
    ptt_mode: bool,
    notify: Arc<dyn Fn() + Send + Sync>,
    ok: Sender<Result<()>>,
) {
    let _ = ok.send(Ok(()));
    let mut vad = Vad::new();
    let mut pre_roll: Vec<i16> = Vec::with_capacity(4800);
    let mut buf: Vec<i16> = Vec::new();
    let mut was_ptt = false;

    while !stop.load(Ordering::Relaxed) {
        if reset.swap(false, Ordering::SeqCst) {
            while arx.try_recv().is_ok() {}
            buf.clear();
            pre_roll.clear();
            vad.reset();
            continue;
        }
        let chunk = match arx.recv_timeout(std::time::Duration::from_millis(80)) {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if ptt_mode && was_ptt && !ptt.load(Ordering::Relaxed) && buf.len() >= 3200 {
                    was_ptt = false;
                    let pcm = std::mem::take(&mut buf);
                    transcribe_segment(&s, &pcm, &tx, &notify);
                }
                continue;
            }
            Err(_) => break,
        };
        if ptt_mode {
            let down = ptt.load(Ordering::Relaxed);
            if down {
                if !was_ptt {
                    buf.clear();
                    let _ = tx.send(Heard::Partial("Listening…".into()));
                    notify();
                }
                was_ptt = true;
                if buf.len() < 16_000 * 25 {
                    buf.extend_from_slice(&chunk);
                }
            } else if was_ptt {
                was_ptt = false;
                if buf.len() >= 3200 {
                    let pcm = std::mem::take(&mut buf);
                    transcribe_segment(&s, &pcm, &tx, &notify);
                } else {
                    buf.clear();
                    let _ = tx.send(Heard::Partial(String::new()));
                    notify();
                }
            }
            continue;
        }

        let (active, ended) = vad.push(&chunk);
        if active {
            if buf.is_empty() {
                buf.extend_from_slice(&pre_roll);
                let _ = tx.send(Heard::Partial("Listening…".into()));
                notify();
            }
            if buf.len() < 16_000 * 20 {
                buf.extend_from_slice(&chunk);
            } else {
                // cap segment at 20 s
                let pcm = std::mem::take(&mut buf);
                vad.reset();
                transcribe_segment(&s, &pcm, &tx, &notify);
            }
        } else if ended && buf.len() >= 3200 {
            let pcm = std::mem::take(&mut buf);
            transcribe_segment(&s, &pcm, &tx, &notify);
        } else {
            // keep ~250 ms pre-roll so the first syllable isn't clipped
            pre_roll.extend_from_slice(&chunk);
            if pre_roll.len() > 4000 {
                let drop_n = pre_roll.len() - 4000;
                pre_roll.drain(0..drop_n);
            }
        }
    }
}

fn transcribe_segment(s: &Settings, pcm: &[i16], tx: &Sender<Heard>, notify: &Arc<dyn Fn() + Send + Sync>) {
    let _ = tx.send(Heard::Partial("Transcribing…".into()));
    notify();
    let wav = encode_wav_16k_mono(pcm);
    let res = match s.stt_engine {
        SttEngine::WhisperCloud => crate::providers::transcribe_wav(s, &wav),
        SttEngine::WhisperLocal => run_whisper_cli(s, &wav),
        _ => Ok(String::new()),
    };
    let _ = tx.send(Heard::Partial(String::new()));
    match res {
        Ok(text) => {
            let t = clean_whisper(&text);
            if !t.is_empty() {
                let _ = tx.send(Heard::Final(t, 0.95));
            }
        }
        Err(e) => {
            let _ = tx.send(Heard::Error(format!("STT: {}", crate::keys::redact(&e.to_string()))));
        }
    }
    notify();
}

fn clean_whisper(s: &str) -> String {
    let t = s.trim();
    // Whisper sometimes hallucinates "[BLANK_AUDIO]" or "(music)" on pure noise
    if t.is_empty() || (t.starts_with('[') && t.ends_with(']')) || (t.starts_with('(') && t.ends_with(')')) {
        return String::new();
    }
    let low = t.to_lowercase();
    if matches!(low.as_str(), "thank you." | "thanks for watching." | "you" | "bye." | "thank you" | "the") {
        return String::new();
    }
    t.to_string()
}

fn run_whisper_cli(s: &Settings, wav: &[u8]) -> Result<String> {
    let exe = super::models::whisper_exe().ok_or_else(|| anyhow!("whisper-cli not found"))?;
    let model = super::models::whisper_model_path(&s.whisper_model);
    let tmp = std::env::temp_dir().join(format!("glide-utt-{}.wav", std::process::id()));
    std::fs::write(&tmp, wav)?;
    let mut cmd = std::process::Command::new(&exe);
    // greedy decoding (-bs 1 -bo 1) + half CPU threads: 3x faster on low-spec CPUs!
    let threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 2).clamp(1, 4).to_string();
    cmd.args(["-m"]).arg(&model).args(["-f"]).arg(&tmp).args(["-l", "en", "-nt", "-np", "-t", &threads, "-bs", "1", "-bo", "1"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let out = cmd.output();
    let _ = std::fs::remove_file(&tmp);
    let out = out?;
    if !out.status.success() {
        return Err(anyhow!("whisper-cli failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim()).collect::<Vec<_>>().join(" ").trim().to_string())
}

#[allow(clippy::too_many_arguments)]
fn recognize_vosk(
    dir: std::path::PathBuf,
    arx: Receiver<Vec<i16>>,
    tx: Sender<Heard>,
    stop: Arc<AtomicBool>,
    reset: Arc<AtomicBool>,
    ptt: Arc<AtomicBool>,
    ptt_mode: bool,
    notify: Arc<dyn Fn() + Send + Sync>,
    ok: Sender<Result<()>>,
) {
    let v = match Vosk::load(&super::models::vosk_lib_path()) {
        Ok(v) => v,
        Err(e) => {
            let _ = ok.send(Err(anyhow!("couldn't load the speech library: {e}")));
            return;
        }
    };
    let cpath = CString::new(dir.to_string_lossy().as_bytes()).unwrap_or_default();
    let model = unsafe { (v.model_new)(cpath.as_ptr()) };
    if model.is_null() {
        let _ = ok.send(Err(anyhow!("couldn't load the speech model in {}", dir.display())));
        return;
    }
    let rec = unsafe { (v.rec_new)(model, 16000.0) };
    if rec.is_null() {
        unsafe { (v.model_free)(model) };
        let _ = ok.send(Err(anyhow!("couldn't start the speech recognizer")));
        return;
    }
    if let Some(sw) = v.set_words {
        unsafe { sw(rec, 1) }; // word confidences, to drop mumbles
    }
    let _ = ok.send(Ok(()));
    let mut last_partial = String::new();
    let mut vad = Vad::new();
    let mut pre_roll: Vec<i16> = Vec::with_capacity(6400);
    let mut in_speech = false;
    let mut was_ptt = false;
    while !stop.load(Ordering::Relaxed) {
        if reset.swap(false, Ordering::SeqCst) {
            while arx.try_recv().is_ok() {}
            if let Some(r) = v.reset {
                unsafe { r(rec) };
            }
            last_partial.clear();
            pre_roll.clear();
            in_speech = false;
            vad.reset();
            continue;
        }
        let chunk = match arx.recv_timeout(std::time::Duration::from_millis(120)) {
            Ok(c) => c,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if ptt_mode && was_ptt && !ptt.load(Ordering::Relaxed) {
                    was_ptt = false;
                    let sil = vec![0i16; 12_800];
                    let _ = unsafe { (v.accept)(rec, sil.as_ptr(), sil.len() as c_int) };
                    let (text, conf) = final_result(unsafe { (v.result)(rec) });
                    last_partial.clear();
                    if !text.is_empty() {
                        let _ = tx.send(Heard::Final(text, conf));
                        notify();
                    }
                }
                continue;
            }
            Err(_) => break,
        };
        if ptt_mode {
            if !ptt.load(Ordering::Relaxed) {
                if was_ptt {
                    was_ptt = false;
                    let sil = vec![0i16; 12_800];
                    let _ = unsafe { (v.accept)(rec, sil.as_ptr(), sil.len() as c_int) };
                    let (text, conf) = final_result(unsafe { (v.result)(rec) });
                    last_partial.clear();
                    if !text.is_empty() {
                        let _ = tx.send(Heard::Final(text, conf));
                        notify();
                    }
                }
                continue;
            }
            was_ptt = true;
        } else {
            // VAD gate with 350 ms pre-roll so the first syllable is NEVER clipped!
            let (active, ended) = vad.push(&chunk);
            if !active && !ended && !in_speech && last_partial.is_empty() {
                pre_roll.extend_from_slice(&chunk);
                if pre_roll.len() > 5600 {
                    let drop_n = pre_roll.len() - 5600;
                    pre_roll.drain(0..drop_n);
                }
                continue;
            }
            if active && !in_speech {
                in_speech = true;
                if !pre_roll.is_empty() {
                    let _ = unsafe { (v.accept)(rec, pre_roll.as_ptr(), pre_roll.len() as c_int) };
                    pre_roll.clear();
                }
            }
            if ended {
                in_speech = false;
            }
        }
        let r = unsafe { (v.accept)(rec, chunk.as_ptr(), chunk.len() as c_int) };
        if r < 0 {
            let _ = tx.send(Heard::Error("speech recognizer error".into()));
            continue;
        }
        if r == 1 {
            let (text, conf) = final_result(unsafe { (v.result)(rec) });
            last_partial.clear();
            if !text.is_empty() && text != "the" && text != "huh" {
                let _ = tx.send(Heard::Final(text, conf));
                notify();
            }
        } else {
            let p = json_field(unsafe { (v.partial)(rec) }, "partial");
            if p != last_partial {
                last_partial = p.clone();
                let _ = tx.send(Heard::Partial(p));
                notify();
            }
        }
    }
    unsafe {
        (v.rec_free)(rec);
        (v.model_free)(model);
    }
}

pub fn open_mic(atx: Sender<Vec<i16>>, muted: Arc<AtomicBool>, level: Arc<AtomicU32>) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let dev = host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))?;
    let cfg = dev.default_input_config()?;
    let ch = cfg.channels() as usize;
    let rate = cfg.sample_rate() as f64;
    let fmt = cfg.sample_format();
    let scfg: cpal::StreamConfig = cfg.into();
    let mut rs = Resampler::new(rate, 16000.0);
    let err = |e| crate::log::warn(&format!("mic: {e}"));
    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let atx = atx.clone();
            let muted = muted.clone();
            let level = level.clone();
            dev.build_input_stream(
                scfg.clone(),
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let conv = $conv;
                    let mut mono = Vec::with_capacity(data.len() / ch + 1);
                    let mut peak = 0f32;
                    for frame in data.chunks(ch) {
                        let s = frame.iter().map(|x| conv(*x)).sum::<f32>() / ch as f32;
                        peak = peak.max(s.abs());
                        mono.push(s);
                    }
                    level.store((peak * 1000.0) as u32, Ordering::Relaxed);
                    if muted.load(Ordering::Relaxed) {
                        return;
                    }
                    let out = rs.push(&mono);
                    if !out.is_empty() {
                        let _ = atx.send(out);
                    }
                },
                err,
                None,
            )?
        }};
    }
    let stream = match fmt {
        cpal::SampleFormat::F32 => build!(f32, |x: f32| x),
        cpal::SampleFormat::I16 => build!(i16, |x: i16| x as f32 / 32768.0),
        cpal::SampleFormat::U16 => build!(u16, |x: u16| (x as f32 - 32768.0) / 32768.0),
        cpal::SampleFormat::I32 => build!(i32, |x: i32| x as f32 / 2147483648.0),
        f => return Err(anyhow!("microphone sample format {f:?} not supported")),
    };
    stream.play()?;
    Ok(stream)
}

/// Linear resampler to 16-bit PCM.
pub struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(from: f64, to: f64) -> Self {
        Resampler { step: from / to, pos: 0.0, prev: 0.0 }
    }
    pub fn push(&mut self, input: &[f32]) -> Vec<i16> {
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 2);
        while self.pos < input.len() as f64 {
            let i = self.pos.floor() as isize;
            let frac = (self.pos - i as f64) as f32;
            let a = if i == 0 { self.prev } else { input[(i - 1) as usize] };
            let b = input[i as usize];
            let s = a + (b - a) * frac;
            out.push((s.clamp(-1.0, 1.0) * 32767.0) as i16);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        if let Some(l) = input.last() {
            self.prev = *l;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_confidence() {
        let (t, c) = parse_final(r#"{"result":[{"conf":0.4,"word":"lisa"},{"conf":0.6,"word":"one"}],"text":"lisa one"}"#);
        assert_eq!(t, "lisa one");
        assert!((c - 0.5).abs() < 1e-6);
        assert_eq!(parse_final(r#"{"text":"open firefox"}"#).1, 1.0);
    }

    #[test]
    fn resamples_48k_to_16k() {
        let mut r = Resampler::new(48000.0, 16000.0);
        let input = vec![0.5f32; 4800];
        let out = r.push(&input);
        assert!((out.len() as i32 - 1600).abs() <= 1, "{}", out.len());
        assert!(out[10] > 16000);
    }

    #[test]
    fn vad_detects_speech_and_silence() {
        let mut v = Vad::new();
        let quiet = vec![50i16; 1600];
        assert_eq!(v.push(&quiet), (false, false));
        let loud = vec![6000i16; 3200];
        assert_eq!(v.push(&loud), (true, false));
        let mut ended = false;
        for _ in 0..8 {
            if v.push(&quiet).1 {
                ended = true;
                break;
            }
        }
        assert!(ended);
    }

    #[test]
    fn encodes_valid_wav_header() {
        let wav = encode_wav_16k_mono(&[0, 1000, -1000, 0]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 8);
    }
}
