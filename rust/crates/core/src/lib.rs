//! Núcleo de Escriba: criptografía, bóveda cifrada local y protocolo E2E entre pares.
//!
//! Este crate no hace red ni audio: solo transforma datos en claro <-> datos cifrados.
//! La app (Tauri) y el relay lo usan como biblioteca.

pub mod codes;
pub mod crypto;
pub mod division;
mod error;
pub mod hardening;
pub mod identity;
pub mod invite;
pub mod license;
pub mod model;
pub mod prompts;
pub mod speakers;
pub mod protocol;
pub mod vault;

pub use error::{Error, Result};

/// Marca de tiempo en milisegundos desde época Unix.
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
