//! Puente `napi-rs` (Node-API v9) de Escriba para Electron.
//!
//! Fase 1: sidecar Qwen3-ASR 1.7B aislado (`escriba-llm-worker`) + constructor de prompt de vocabulario.
//! Fase 2: SQLCipher (`rusqlite` + `bundled-sqlcipher-vendored-openssl`), Vault Gate (Argon2id + HKDF,
//!         compatibilidad retroactiva con bóvedas Tauri previas) y cifrado de audio AEAD por chunks 64 KB.
//! Fase 3: Sync E2EE, firmas Ed25519, contactos, invitaciones, división de sesiones y licencias.

mod audio_crypto;
mod keystore;
mod qwen3;
mod sqlcipher;
mod vault_state;

use std::path::PathBuf;

use napi::{
    Error, Result, Status,
    bindgen_prelude::{Buffer, Float32Array},
};
use napi_derive::napi;

pub use sqlcipher::{SqlCipherDb, SqlRunResult};

fn err(msg: impl ToString) -> Error {
    Error::new(Status::GenericFailure, msg.to_string())
}

#[napi(object)]
pub struct BridgeInfo {
    pub version: String,
    pub sandbox_expected: bool,
    pub sandbox_unavailable: Option<String>,
}

#[napi(object)]
pub struct Qwen3LoadOpts {
    pub worker_path: Option<String>,
    pub model_path: String,
    pub mmproj_path: String,
    pub gpu: Option<bool>,
}

#[napi(object)]
pub struct Qwen3ReadyInfo {
    pub model: String,
    pub n_ctx: u32,
    pub info: String,
    pub sandboxed: bool,
    pub pid: Option<u32>,
}

#[napi(object)]
pub struct Qwen3TranscribeOpts {
    pub pcm: Float32Array,
    pub language: Option<String>,
    pub prompt: Option<String>,
    pub partial: Option<bool>,
    pub max_tokens: Option<u32>,
}

#[napi(object)]
pub struct Qwen3TranscriptResult {
    pub text: String,
    pub elapsed_ms: f64,
    pub audio_ms: f64,
}

#[napi(object)]
pub struct Qwen3Status {
    pub loaded: bool,
    pub sandboxed: Option<bool>,
    pub pid: Option<u32>,
    pub model: Option<String>,
}

#[napi(object)]
pub struct AudioEncMeta {
    pub plain_size: f64,
    pub ext: String,
    pub chunk_size: u32,
}

#[napi]
pub fn bridge_info() -> BridgeInfo {
    BridgeInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        sandbox_expected: escriba_ipc::process::sandbox_expected(),
        sandbox_unavailable: escriba_ipc::process::sandbox_unavailable(),
    }
}

#[napi]
pub fn qwen3_hint(vocabulary: String, names: Vec<String>) -> Option<String> {
    escriba_core::prompts::qwen3_hint(&vocabulary, names.iter())
}

#[napi]
pub async fn qwen3_asr_load(opts: Qwen3LoadOpts) -> Result<Qwen3ReadyInfo> {
    let gpu = opts.gpu.unwrap_or(true);
    let ready = tokio::task::spawn_blocking(move || {
        qwen3::load_blocking(opts.worker_path, opts.model_path, opts.mmproj_path, gpu)
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;

    Ok(Qwen3ReadyInfo {
        model: ready.model,
        n_ctx: ready.n_ctx,
        info: ready.info,
        sandboxed: ready.sandboxed,
        pid: ready.pid,
    })
}

#[napi]
pub async fn qwen3_asr_transcribe(opts: Qwen3TranscribeOpts) -> Result<Qwen3TranscriptResult> {
    let pcm = opts.pcm.to_vec();
    let partial = opts.partial.unwrap_or(false);
    let res = tokio::task::spawn_blocking(move || {
        qwen3::transcribe_blocking(pcm, opts.language, opts.prompt, partial, opts.max_tokens)
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;

    Ok(Qwen3TranscriptResult {
        text: res.text,
        elapsed_ms: res.elapsed_ms as f64,
        audio_ms: res.audio_ms as f64,
    })
}

#[napi]
pub async fn qwen3_asr_unload() -> Result<bool> {
    tokio::task::spawn_blocking(qwen3::unload_blocking)
        .await
        .map_err(|e| err(format!("join error: {e}")))
}

#[napi]
pub fn qwen3_asr_status() -> Qwen3Status {
    let s = qwen3::status_snapshot();
    Qwen3Status {
        loaded: s.loaded,
        sandboxed: s.sandboxed,
        pid: s.pid,
        model: s.model,
    }
}

// ---------- Fase 2: Vault Gate, compatibilidad retroactiva, SQLCipher y audio cifrado ----------

#[napi]
pub fn vault_status(data_dir: String, legacy_dir: Option<String>) -> Result<serde_json::Value> {
    let info = vault_state::status(
        &PathBuf::from(data_dir),
        legacy_dir.as_deref().map(std::path::Path::new),
    );
    serde_json::to_value(info).map_err(err)
}

#[napi]
pub async fn vault_create(
    data_dir: String,
    display_name: String,
    passphrase: String,
) -> Result<serde_json::Value> {
    let (recovery_code, profile) = tokio::task::spawn_blocking(move || {
        vault_state::create(&PathBuf::from(data_dir), display_name, passphrase)
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;
    Ok(serde_json::json!({
        "recoveryCode": recovery_code,
        "profile": {
            "displayName": profile.display_name,
            "createdAt": profile.created_at,
        }
    }))
}

#[napi]
pub async fn vault_unlock(
    data_dir: String,
    passphrase: String,
    legacy_dir: Option<String>,
) -> Result<serde_json::Value> {
    let (profile, adopted_legacy) = tokio::task::spawn_blocking(move || {
        vault_state::unlock(
            &PathBuf::from(data_dir),
            passphrase,
            legacy_dir.as_deref().map(std::path::Path::new),
        )
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;
    Ok(serde_json::json!({
        "profile": {
            "displayName": profile.display_name,
            "createdAt": profile.created_at,
        },
        "adoptedLegacy": adopted_legacy,
    }))
}

#[napi]
pub async fn vault_recover(
    data_dir: String,
    recovery_code: String,
    new_passphrase: String,
    legacy_dir: Option<String>,
) -> Result<serde_json::Value> {
    let profile = tokio::task::spawn_blocking(move || {
        vault_state::recover(
            &PathBuf::from(data_dir),
            recovery_code,
            new_passphrase,
            legacy_dir.as_deref().map(std::path::Path::new),
        )
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;
    Ok(serde_json::json!({
        "displayName": profile.display_name,
        "createdAt": profile.created_at,
    }))
}

#[napi]
pub async fn vault_change_passphrase(
    current_passphrase: String,
    new_passphrase: String,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        vault_state::change_passphrase(current_passphrase, new_passphrase)
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)
}

#[napi]
pub fn vault_lock() -> bool {
    vault_state::lock()
}

/// Abre `yogurt.db` con la clave SQLCipher derivada en Rust desde la bóveda abierta (la clave nunca toca JS).
#[napi]
pub fn open_vault_store_db(db_path: String, read_only: Option<bool>) -> Result<SqlCipherDb> {
    vault_state::open_vault_store_db(db_path, read_only.unwrap_or(false)).map_err(err)
}

/// Exporta sesiones de `vault.db` (bóveda legacy o compartidas) para poblar `yogurt.db` sin perder ninguna.
#[napi]
pub fn vault_export_legacy_sessions() -> Result<serde_json::Value> {
    let sessions = vault_state::export_legacy_sessions().map_err(err)?;
    serde_json::to_value(sessions).map_err(err)
}

#[napi]
pub async fn vault_export_legacy_audio_enc(
    meeting_id: String,
    dest_enc_path: String,
) -> Result<bool> {
    tokio::task::spawn_blocking(move || {
        vault_state::export_legacy_audio_encrypted(&meeting_id, &PathBuf::from(dest_enc_path))
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)
}

#[napi]
pub async fn encrypt_audio_file(
    plain_path: String,
    enc_path: String,
    ext: String,
    remove_plain: Option<bool>,
) -> Result<f64> {
    let key = vault_state::audio_master_key().map_err(err)?;
    let size = tokio::task::spawn_blocking(move || {
        audio_crypto::encrypt_file(
            &key,
            &PathBuf::from(plain_path),
            &PathBuf::from(enc_path),
            &ext,
            remove_plain.unwrap_or(true),
        )
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;
    Ok(size as f64)
}

#[napi]
pub fn audio_enc_meta(enc_path: String) -> Result<AudioEncMeta> {
    let h = audio_crypto::read_header(&PathBuf::from(enc_path)).map_err(err)?;
    Ok(AudioEncMeta {
        plain_size: h.plain_size as f64,
        ext: h.ext,
        chunk_size: h.chunk_size,
    })
}

#[napi]
pub fn decrypt_audio_range(enc_path: String, start: f64, end: f64) -> Result<Buffer> {
    if start < 0.0 || end < start {
        return Err(err("Rango de audio inválido"));
    }
    let key = vault_state::audio_master_key().map_err(err)?;
    let bytes = audio_crypto::decrypt_range(
        &key,
        &PathBuf::from(enc_path),
        start as u64,
        end as u64,
    )
    .map_err(err)?;
    Ok(Buffer::from(bytes))
}

#[napi]
pub async fn decrypt_audio_to_file(enc_path: String, dest_path: String) -> Result<AudioEncMeta> {
    let key = vault_state::audio_master_key().map_err(err)?;
    let h = tokio::task::spawn_blocking(move || {
        audio_crypto::decrypt_to_file(&key, &PathBuf::from(enc_path), &PathBuf::from(dest_path))
    })
    .await
    .map_err(|e| err(format!("join error: {e}")))?
    .map_err(err)?;
    Ok(AudioEncMeta {
        plain_size: h.plain_size as f64,
        ext: h.ext,
        chunk_size: h.chunk_size,
    })
}
