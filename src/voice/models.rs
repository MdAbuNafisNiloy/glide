//! One-time download of the voice files into the data folder.
//!
//! Layout under <data>/voice/:
//!   vosk/                          libvosk.so (Linux) or libvosk.dll + its 3 MinGW DLLs (Windows)
//!   vosk-model-small-en-us-0.15/   the ~40 MB English model
//!   piper/                         piper executable + its libs and espeak-ng-data
//!   voices/en_US-lessac-medium.onnx (+ .onnx.json)
//!
//! You can also place these by hand (see README) and skip the download.

use crate::config::data_dir;
use anyhow::{anyhow, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const VOSK_VER: &str = "0.3.45";
pub const VOSK_MODEL: &str = "vosk-model-small-en-us-0.15";
pub const VOSK_MODEL_LARGE: &str = "vosk-model-en-us-0.22";

pub fn voice_dir() -> PathBuf {
    data_dir().join("voice")
}

pub fn whisper_dir() -> PathBuf {
    voice_dir().join("whisper")
}

/// Find whisper.cpp CLI binary (local download or on PATH).
pub fn whisper_exe() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["whisper-cli.exe", "main.exe", "whisper.exe"]
    } else {
        &["whisper-cli", "whisper-cpp", "whisper"]
    };
    for n in names {
        let p = whisper_dir().join(n);
        if p.exists() {
            return Some(p);
        }
    }
    for n in names {
        let bare = n.trim_end_matches(".exe");
        if crate::apps::which(bare) {
            return Some(PathBuf::from(bare));
        }
    }
    None
}

pub fn whisper_model_path(model: &str) -> PathBuf {
    let name = if model.trim().is_empty() { "ggml-tiny.en-q5_1.bin" } else { model.trim() };
    whisper_dir().join(name)
}

pub fn vosk_lib_path() -> PathBuf {
    let name = if cfg!(windows) { "libvosk.dll" } else { "libvosk.so" };
    // a copy next to the executable wins (portable installs)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            let p = d.join(name);
            if p.exists() {
                return p;
            }
        }
    }
    // the .deb ships it here
    #[cfg(target_os = "linux")]
    {
        let p = std::path::Path::new("/usr/lib/glide").join(name);
        if p.exists() {
            return p;
        }
    }
    voice_dir().join("vosk").join(name)
}

pub fn piper_exe() -> PathBuf {
    let name = if cfg!(windows) { "piper.exe" } else { "piper" };
    voice_dir().join("piper").join(name)
}

pub fn voice_model(voice: &str) -> PathBuf {
    voice_dir().join("voices").join(format!("{voice}.onnx"))
}

pub struct Item {
    pub what: &'static str,
    pub url: String,
    pub done: fn(&crate::config::Settings) -> bool,
    pub kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// zip whose files are flattened into voice/vosk
    VoskLib,
    /// zip extracted into voice/
    Zip,
    /// tar.gz (or zip on Windows) extracted into voice/
    Piper,
    /// single file saved into voice/voices
    File,
    /// single file saved into voice/whisper
    WhisperFile,
}

pub fn items(s: &crate::config::Settings, with_piper: bool) -> Vec<Item> {
    let mut v = vec![];
    match s.stt_engine {
        crate::config::SttEngine::VoskSmall | crate::config::SttEngine::VoskLarge => {
            let lib_zip = if cfg!(windows) { format!("vosk-win64-{VOSK_VER}.zip") } else { format!("vosk-linux-x86_64-{VOSK_VER}.zip") };
            v.push(Item {
                what: "speech recognizer library",
                url: format!("https://github.com/alphacep/vosk-api/releases/download/v{VOSK_VER}/{lib_zip}"),
                done: |_| vosk_lib_path().exists(),
                kind: Kind::VoskLib,
            });
            let (label, model) = if s.stt_engine == crate::config::SttEngine::VoskLarge {
                ("English accurate speech model (1.8 GB)", VOSK_MODEL_LARGE)
            } else {
                ("English speech model (40 MB)", VOSK_MODEL)
            };
            v.push(Item {
                what: label,
                url: format!("https://alphacephei.com/vosk/models/{model}.zip"),
                done: |s| s.stt_dir().join("am").exists() || s.stt_dir().join("conf").exists(),
                kind: Kind::Zip,
            });
        }
        crate::config::SttEngine::WhisperLocal => {
            let model = if s.whisper_model.trim().is_empty() { "ggml-base.en.bin" } else { s.whisper_model.trim() };
            v.push(Item {
                what: "Whisper English model",
                url: format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{model}"),
                done: |s| whisper_model_path(&s.whisper_model).exists(),
                kind: Kind::WhisperFile,
            });
        }
        crate::config::SttEngine::WhisperCloud => {}
    }
    if with_piper {
        let p = if cfg!(windows) { "piper_windows_amd64.zip" } else { "piper_linux_x86_64.tar.gz" };
        v.push(Item {
            what: "Piper voice engine",
            url: format!("https://github.com/rhasspy/piper/releases/download/2023.11.14-2/{p}"),
            done: |_| piper_exe().exists(),
            kind: Kind::Piper,
        });
        let voice = s.piper_voice.clone();
        let base = voice_url(&voice);
        v.push(Item { what: "English voice (60 MB)", url: format!("{base}.onnx"), done: |s| voice_model(&s.piper_voice).exists(), kind: Kind::File });
        v.push(Item {
            what: "voice settings",
            url: format!("{base}.onnx.json"),
            done: |s| voice_model(&s.piper_voice).with_extension("onnx.json").exists(),
            kind: Kind::File,
        });
    }
    v
}

/// en_US-lessac-medium -> https://huggingface.co/rhasspy/piper-voices/resolve/main/en/en_US/lessac/medium/en_US-lessac-medium
pub fn voice_url(voice: &str) -> String {
    let parts: Vec<&str> = voice.split('-').collect();
    let (lang, name, q) = (parts.first().copied().unwrap_or("en_US"), parts.get(1).copied().unwrap_or("lessac"), parts.get(2).copied().unwrap_or("medium"));
    let fam = lang.split('_').next().unwrap_or("en");
    format!("https://huggingface.co/rhasspy/piper-voices/resolve/main/{fam}/{lang}/{name}/{q}/{voice}")
}

#[derive(Default, Clone)]
pub struct Progress {
    pub label: String,
    pub got: u64,
    pub total: u64,
    pub done: bool,
    pub error: Option<String>,
}

pub fn all_present(s: &crate::config::Settings, with_piper: bool) -> bool {
    items(s, with_piper).iter().all(|i| (i.done)(s))
}

/// Download whatever is missing. Runs on the caller's thread.
pub fn download(s: &crate::config::Settings, with_piper: bool, prog: Arc<Mutex<Progress>>) -> Result<()> {
    std::fs::create_dir_all(voice_dir())?;
    for it in items(s, with_piper) {
        if (it.done)(s) {
            continue;
        }
        {
            let mut p = prog.lock().unwrap();
            p.label = format!("Downloading {}", it.what);
            p.got = 0;
            p.total = 0;
        }
        crate::log::info(&format!("download {}", it.url));
        let bytes = fetch(&it.url, &prog)?;
        prog.lock().unwrap().label = format!("Unpacking {}", it.what);
        match it.kind {
            Kind::VoskLib => unzip(&bytes, &voice_dir().join("vosk"), true)?,
            Kind::Zip => unzip(&bytes, &voice_dir(), false)?,
            Kind::Piper => {
                if it.url.ends_with(".zip") {
                    unzip(&bytes, &voice_dir(), false)?
                } else {
                    untar_gz(&bytes, &voice_dir())?
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(piper_exe(), std::fs::Permissions::from_mode(0o755));
                }
            }
            Kind::File => {
                let name = it.url.rsplit('/').next().unwrap_or("file");
                let d = voice_dir().join("voices");
                std::fs::create_dir_all(&d)?;
                std::fs::write(d.join(name), &bytes)?;
            }
            Kind::WhisperFile => {
                let name = it.url.rsplit('/').next().unwrap_or("ggml-base.en.bin");
                let d = whisper_dir();
                std::fs::create_dir_all(&d)?;
                std::fs::write(d.join(name), &bytes)?;
            }
        }
    }
    let mut p = prog.lock().unwrap();
    p.label = "Voice files ready".into();
    p.done = true;
    Ok(())
}

fn fetch(url: &str, prog: &Arc<Mutex<Progress>>) -> Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(None).http_status_as_error(false).build().into();
    let mut r = agent.get(url).header("User-Agent", crate::providers::USER_AGENT).call()?;
    if !r.status().is_success() {
        return Err(anyhow!("{} returned {}", url, r.status()));
    }
    let total = r.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    prog.lock().unwrap().total = total;
    let mut out = Vec::with_capacity(total as usize);
    let mut rd = r.body_mut().with_config().limit(400 * 1024 * 1024).reader();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = rd.read(&mut buf)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        prog.lock().unwrap().got = out.len() as u64;
    }
    Ok(out)
}

fn safe_join(base: &Path, name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::Prefix(_))) {
        return None;
    }
    Some(base.join(p))
}

pub fn unzip(bytes: &[u8], dest: &Path, flatten: bool) -> Result<()> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    for i in 0..z.len() {
        let mut f = z.by_index(i)?;
        let name = f.name().to_string();
        let out = if flatten {
            if f.is_dir() {
                continue;
            }
            let base = name.rsplit('/').next().unwrap_or(&name).to_string();
            match safe_join(dest, &base) {
                Some(p) => p,
                None => continue,
            }
        } else {
            match safe_join(dest, &name) {
                Some(p) => p,
                None => continue,
            }
        };
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(d) = out.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut w = std::fs::File::create(&out)?;
        std::io::copy(&mut f, &mut w)?;
        #[cfg(unix)]
        if let Some(mode) = f.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o777));
        }
    }
    Ok(())
}

pub fn untar_gz(bytes: &[u8], dest: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
    let mut a = tar::Archive::new(gz);
    a.set_preserve_permissions(true);
    for e in a.entries()? {
        let mut e = e?;
        let path = e.path()?.to_path_buf();
        if safe_join(dest, &path.to_string_lossy()).is_none() {
            continue;
        }
        e.unpack_in(dest)?;
    }
    Ok(())
}
