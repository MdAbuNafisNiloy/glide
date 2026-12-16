//! Local, English-only voice: Vosk for live speech-to-text, Piper (or the
//! system voice) for text-to-speech. Nothing here calls the network except
//! the one-time model download in models.rs.
pub mod earcon;
pub mod models;
pub mod stt;
pub mod tts;
