//! Relay ciego de Escriba.
//!
//! Solo guarda bytes opacos: sobres E2E en buzones y ofertas de invitación cifradas.
//! No tiene cuentas ni registra IPs. Un buzón solo lo puede leer/vaciar quien tiene la
//! clave Ed25519 de la que se deriva su id. Cualquiera puede depositar (con límites).

#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "server")]
pub mod server;

use serde::{Deserialize, Serialize};

pub const HDR_KEY: &str = "x-escriba-key";
pub const HDR_TS: &str = "x-escriba-ts";
pub const HDR_SIG: &str = "x-escriba-sig";
pub const HDR_DELETE_HASH: &str = "x-escriba-delete-hash";
pub const HDR_DELETE_TOKEN: &str = "x-escriba-delete-token";

/// Ventana de validez de una firma de autenticación.
pub const AUTH_WINDOW_MS: i64 = 5 * 60 * 1000;

// Límites compartidos por las dos implementaciones del relay (Rust y Cloudflare).
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
pub const MAX_SLOT_BYTES: usize = 64 * 1024;
pub const MAX_MAILBOX_MESSAGES: i64 = 2000;
pub const MAX_MAILBOX_BYTES: i64 = 48 * 1024 * 1024;
pub const MAX_FETCH_MESSAGES: i64 = 100;
pub const MAX_FETCH_BYTES: usize = 6 * 1024 * 1024;

/// Lo que firma el dueño de un buzón para leerlo o borrar mensajes.
pub fn auth_message(method: &str, path: &str, ts_ms: i64) -> Vec<u8> {
    format!("escriba-relay/v1\n{method}\n{path}\n{ts_ms}").into_bytes()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredMessage {
    pub id: String,
    #[serde(with = "escriba_core::model::b64")]
    pub data: Vec<u8>,
}

/// Ids de buzón/slot: 32 caracteres hex en minúscula.
pub fn valid_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
