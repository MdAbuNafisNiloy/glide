//! API key storage and rotation.
//!
//! Keys live in keys.toml next to settings.toml, never in settings or logs.
//! Linux: file mode 0600. Windows: each key is encrypted with DPAPI (per user).
//! Several keys per provider are rotated round-robin; a key that hits a rate
//! limit or quota rests for a while and the next one is used.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KeyEntry {
    /// Plain key in memory. On disk it is `enc` on Windows.
    #[serde(skip)]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    plain: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    enc: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "t")]
    pub enabled: bool,
}

fn t() -> bool {
    true
}

impl KeyEntry {
    pub fn new(key: String, label: String) -> KeyEntry {
        KeyEntry { key, label, enabled: true, ..Default::default() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KeyStore {
    #[serde(default)]
    pub providers: HashMap<String, Vec<KeyEntry>>,
}

static STORE: Mutex<Option<KeyStore>> = Mutex::new(None);

struct RotState {
    next: usize,
    resting: HashMap<String, Instant>, // key fingerprint -> until
}

static ROT: Mutex<Option<HashMap<String, RotState>>> = Mutex::new(None);

fn path() -> std::path::PathBuf {
    crate::config::config_dir().join("keys.toml")
}

fn fingerprint(k: &str) -> String {
    // never log the key; a short non-reversible tag is enough to tell keys apart
    let mut h: u64 = 1469598103934665603;
    for b in k.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("{:08x}", h as u32)
}

pub fn masked(k: &str) -> String {
    let n = k.chars().count();
    if n <= 8 {
        return "••••".into();
    }
    let tail: String = k.chars().skip(n - 4).collect();
    format!("••••{tail}")
}

impl KeyStore {
    pub fn load() -> KeyStore {
        let mut ks: KeyStore = std::fs::read_to_string(path())
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        for list in ks.providers.values_mut() {
            for e in list.iter_mut() {
                e.key = if !e.enc.is_empty() {
                    unprotect(&e.enc).unwrap_or_default()
                } else {
                    e.plain.clone()
                };
            }
        }
        // Environment variables like GLIDE_KEY_META=sk-... are added (not saved).
        for (k, v) in std::env::vars() {
            if let Some(id) = k.strip_prefix("GLIDE_KEY_") {
                let id = id.to_lowercase().replace('_', "-");
                let list = ks.providers.entry(id).or_default();
                for part in v.split(',') {
                    let part = part.trim();
                    if !part.is_empty() && !list.iter().any(|e| e.key == part) {
                        list.push(KeyEntry { key: part.into(), label: "env".into(), enabled: true, ..Default::default() });
                    }
                }
            }
        }
        ks
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let mut out = self.clone();
        for (_, list) in out.providers.iter_mut() {
            list.retain(|e| e.label != "env");
            for e in list.iter_mut() {
                match protect(&e.key) {
                    Some(enc) => {
                        e.enc = enc;
                        e.plain.clear();
                    }
                    None => {
                        e.plain = e.key.clone();
                        e.enc.clear();
                    }
                }
            }
        }
        let p = path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let text = toml::to_string_pretty(&out)?;
        let tmp = p.with_extension("toml.tmp");
        write_private(&tmp, text.as_bytes())?;
        std::fs::rename(&tmp, &p)?;
        set_global(self.clone());
        Ok(())
    }

    pub fn keys(&self, provider: &str) -> Vec<String> {
        self.providers
            .get(provider)
            .map(|l| l.iter().filter(|e| e.enabled && !e.key.trim().is_empty()).map(|e| e.key.trim().to_string()).collect())
            .unwrap_or_default()
    }
}

#[cfg(unix)]
fn write_private(p: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(p)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(p: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(p, data)
}

pub fn set_global(ks: KeyStore) {
    *STORE.lock().unwrap() = Some(ks);
}

pub fn global() -> KeyStore {
    let mut g = STORE.lock().unwrap();
    if g.is_none() {
        *g = Some(KeyStore::load());
    }
    g.clone().unwrap()
}

/// Replace any known key in `text` with a mask. Used on every log line and error.
pub fn redact(text: &str) -> String {
    let g = STORE.lock().unwrap();
    let mut out = text.to_string();
    if let Some(ks) = g.as_ref() {
        for list in ks.providers.values() {
            for e in list {
                let k = e.key.trim();
                if k.len() >= 6 && out.contains(k) {
                    out = out.replace(k, &masked(k));
                }
            }
        }
    }
    out
}

/// Ordered list of keys to try for one request: rested keys are skipped
/// (unless every key is resting), and the starting point rotates.
pub fn rotation(provider: &str) -> Vec<String> {
    let keys = global().keys(provider);
    if keys.is_empty() {
        return vec![];
    }
    let mut g = ROT.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    let st = map.entry(provider.to_string()).or_insert(RotState { next: 0, resting: HashMap::new() });
    let now = Instant::now();
    st.resting.retain(|_, until| *until > now);
    let start = st.next % keys.len();
    st.next = st.next.wrapping_add(1);
    let mut ordered: Vec<String> = (0..keys.len()).map(|i| keys[(start + i) % keys.len()].clone()).collect();
    let (ok, rest): (Vec<_>, Vec<_>) = ordered.drain(..).partition(|k| !st.resting.contains_key(&fingerprint(k)));
    ok.into_iter().chain(rest).collect()
}

pub fn rest(provider: &str, key: &str, d: Duration) {
    let mut g = ROT.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    let st = map.entry(provider.to_string()).or_insert(RotState { next: 0, resting: HashMap::new() });
    st.resting.insert(fingerprint(key), Instant::now() + d);
    crate::log::info(&format!("key {} for {provider} rests for {}s", masked(key), d.as_secs()));
}

// ---------- Windows DPAPI ----------

#[cfg(windows)]
fn protect(plain: &str) -> Option<String> {
    use base64::Engine;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPT_INTEGER_BLOB};
    unsafe {
        let mut bytes = plain.as_bytes().to_vec();
        let input = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_mut_ptr() };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, None, None, None, None, 0, &mut out).ok()?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        Some(format!("dpapi:{}", base64::engine::general_purpose::STANDARD.encode(v)))
    }
}

#[cfg(windows)]
fn unprotect(enc: &str) -> Option<String> {
    use base64::Engine;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let raw = base64::engine::general_purpose::STANDARD.decode(enc.strip_prefix("dpapi:")?).ok()?;
    unsafe {
        let mut raw = raw;
        let input = CRYPT_INTEGER_BLOB { cbData: raw.len() as u32, pbData: raw.as_mut_ptr() };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut out).ok()?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        String::from_utf8(v).ok()
    }
}

#[cfg(not(windows))]
fn protect(_plain: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
fn unprotect(_enc: &str) -> Option<String> {
    None
}
