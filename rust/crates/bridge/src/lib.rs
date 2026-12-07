//! Puente `napi-rs` (Node-API v9) de Escriba para Electron.
//!
//! Fase 1: sidecar Qwen3-ASR 1.7B aislado (`escriba-llm-worker`) + constructor de prompt de vocabulario.
//! Fase 2: SQLCipher (`rusqlite`), Vault Gate (Argon2id + HKDF) y cifrado de audio AEAD por chunks.
//! Fase 3: Sync E2EE, firmas Ed25519, contactos, invitaciones, división de sesiones y licencias.

mod qwen3;

use napi::{
    Error, Result, Status,
    bindgen_prelude::Float32Array,
};
use napi_derive::napi;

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
    .map_err(|e| Error::new(Status::GenericFailure, format!("join error: {e}")))?
    .map_err(|e| Error::new(Status::GenericFailure, e))?;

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
    .map_err(|e| Error::new(Status::GenericFailure, format!("join error: {e}")))?
    .map_err(|e| Error::new(Status::GenericFailure, e))?;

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
        .map_err(|e| Error::new(Status::GenericFailure, format!("join error: {e}")))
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
