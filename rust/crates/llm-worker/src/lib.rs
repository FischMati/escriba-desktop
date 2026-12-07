//! Motor de lenguaje local compartido. No abre red ni guarda consultas.
pub mod qwen3_asr;

use escriba_ipc::llm::ChatMessage;
pub use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::{
    context::{LlamaContext, params::LlamaContextParams},
    llama_batch::LlamaBatch,
    model::{LlamaChatMessage, LlamaModel, params::LlamaModelParams},
    sampling::LlamaSampler,
};
use std::num::NonZeroU32;
use zeroize::Zeroize;

const N_BATCH: usize = 512;

pub struct Engine {
    model: LlamaModel,
    pub n_ctx: u32,
    pub gemma4: bool,
}

pub fn context_size(prompt_tokens: usize, max_tokens: u32, limit: u32) -> Result<u32, String> {
    let required = prompt_tokens.checked_add(max_tokens as usize).ok_or("Texto demasiado largo")?;
    if required > limit as usize {
        return Err("Texto demasiado largo para el modelo".into());
    }
    Ok((required as u32)
        .saturating_add(255)
        .div_euclid(256)
        .saturating_mul(256)
        .max(2048)
        .min(limit))
}

pub fn load(backend: &LlamaBackend, path: &str, n_ctx: u32, gpu: bool) -> Result<Engine, String> {
    let params = LlamaModelParams::default().with_n_gpu_layers(if gpu { 999 } else { 0 });
    let model = LlamaModel::load_from_file(backend, path, &params).map_err(|e| format!("no se pudo cargar el modelo: {e}"))?;
    let n_ctx = n_ctx.min(model.n_ctx_train()).max(2048);
    let gemma4 = model
        .chat_template(None)
        .map(|t| t.as_c_str().to_string_lossy().contains("<|turn>"))
        .unwrap_or(false);
    Ok(Engine { model, n_ctx, gemma4 })
}

fn new_context<'a>(backend: &LlamaBackend, model: &'a LlamaModel, n_ctx: u32, swa_full: bool) -> Result<LlamaContext<'a>, String> {
    let threads = std::thread::available_parallelism().map(|n| n.get().min(8)).unwrap_or(4) as i32;
    let params = LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(n_ctx))
        .with_n_batch(N_BATCH as u32)
        .with_n_ubatch(128)
        // En equipos <32 GB (`swa_full=false`), las capas de ventana deslizante guardan solo su ventana
        // (~1,2 GB menos con 32k). Con `swa_full=true` (read-ahead en Macs ≥32 GB) se reutiliza la caché KV.
        .with_swa_full(swa_full)
        .with_n_threads(threads)
        .with_n_threads_batch(threads);
    model
        .new_context(backend, params)
        .map_err(|e| format!("no se pudo crear el contexto: {e}"))
}

/// Caché KV persistente de una secuencia para pre-cargar la transcripción durante la grabación
/// (`notes/readAhead.ts` de Yogurt) y reutilizarla al generar el resumen final.
pub struct PromptCache<'a> {
    ctx: LlamaContext<'a>,
    n_ctx: u32,
    tokens: Vec<llama_cpp_2::token::LlamaToken>,
}

impl<'a> PromptCache<'a> {
    pub fn new(backend: &LlamaBackend, e: &'a Engine) -> Result<Self, String> {
        let ctx = new_context(backend, &e.model, e.n_ctx, true)?;
        Ok(Self {
            ctx,
            n_ctx: e.n_ctx,
            tokens: Vec::new(),
        })
    }
}

/// Gemma 4: `<|turn>rol\n...<turn|>\n`, el asistente se llama `model`.
fn gemma4_prompt(messages: &[ChatMessage], raw_prefix: bool) -> String {
    let mut p = String::new();
    for (idx, m) in messages.iter().enumerate() {
        let role = if m.role == "assistant" { "model" } else { m.role.as_str() };
        p.push_str("<|turn>");
        p.push_str(role);
        p.push('\n');
        let is_last = idx + 1 == messages.len();
        if raw_prefix && is_last {
            p.push_str(m.content.trim_start());
        } else {
            p.push_str(m.content.trim());
            p.push_str("<turn|>\n");
        }
    }
    if !raw_prefix {
        p.push_str("<|turn>model\n");
    }
    p
}

fn build_prompt(e: &Engine, messages: &[ChatMessage], raw_prefix: bool) -> Result<String, String> {
    if e.gemma4 {
        return Ok(gemma4_prompt(messages, raw_prefix));
    }
    let tmpl = e.model.chat_template(None).map_err(|e| e.to_string())?;
    let chat = messages
        .iter()
        .map(|m| LlamaChatMessage::new(m.role.clone(), m.content.clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    e.model.apply_chat_template(&tmpl, &chat, !raw_prefix).map_err(|e| e.to_string())
}

fn prompt_tokens(e: &Engine, messages: &[ChatMessage], raw_prefix: bool) -> Result<Vec<llama_cpp_2::token::LlamaToken>, String> {
    let mut prompt = build_prompt(e, messages, raw_prefix)?;
    let tokens = e.model.vocab().tokenize(prompt.as_bytes(), true, true);
    prompt.zeroize();
    Ok(tokens)
}

pub fn count_prompt(e: &Engine, messages: &[ChatMessage]) -> Result<usize, String> {
    Ok(prompt_tokens(e, messages, false)?.len())
}

fn common_prefix_len(a: &[llama_cpp_2::token::LlamaToken], b: &[llama_cpp_2::token::LlamaToken]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

/// Pre-carga `messages` en `cache` decodificando solo los tokens nuevos respecto del prefijo ya en caché.
pub fn prefill(
    e: &Engine,
    cache: &mut PromptCache<'_>,
    messages: &[ChatMessage],
    raw_prefix: bool,
    mut cancelled: impl FnMut() -> bool,
) -> Result<(u32, u32), String> {
    let tokens = prompt_tokens(e, messages, raw_prefix)?;
    if tokens.len() + 256 > cache.n_ctx as usize {
        return Ok((cache.tokens.len() as u32, 0));
    }
    let common = common_prefix_len(&cache.tokens, &tokens);
    if common == tokens.len() {
        return Ok((common as u32, 0));
    }
    if common < cache.tokens.len() {
        let _ = cache.ctx.clear_kv_cache_seq(Some(0), Some(common as u32), None);
        cache.tokens.truncate(common);
    }
    let mut batch = LlamaBatch::new(N_BATCH, 1);
    let mut pos = common as i32;
    let mut decoded = 0u32;
    for chunk in tokens[common..].chunks(N_BATCH) {
        if cancelled() {
            return Err("Pre-carga cancelada".into());
        }
        batch.clear();
        for t in chunk {
            batch.add(*t, pos, &[0], false).map_err(|err| err.to_string())?;
            pos += 1;
        }
        cache.ctx.decode(&mut batch).map_err(|err| format!("decode: {err}"))?;
        cache.tokens.extend_from_slice(chunk);
        decoded += chunk.len() as u32;
    }
    Ok((cache.tokens.len() as u32, decoded))
}

/// Genera usando la caché KV pre-cargada si existe (reutilizando el prefijo común de la transcripción)
/// o creando un contexto limpio si `cache` es `None`.
pub fn generate_with_cache(
    backend: &LlamaBackend,
    e: &Engine,
    cache: Option<&mut PromptCache<'_>>,
    messages: &[ChatMessage],
    max_tokens: u32,
    temperature: f32,
    mut cancelled: impl FnMut() -> bool,
    mut on_token: impl FnMut(&str) -> Result<(), String>,
) -> Result<(u32, u32), String> {
    let Some(cache) = cache else {
        return generate(backend, e, messages, max_tokens, temperature, cancelled, on_token);
    };
    let tokens = prompt_tokens(e, messages, false)?;
    let vocab = e.model.vocab();
    let budget = cache.n_ctx as usize;
    if tokens.len() + max_tokens as usize > budget {
        return Err(format!(
            "el texto es demasiado largo para el modelo ({} tokens; máximo {})",
            tokens.len(),
            budget.saturating_sub(max_tokens as usize)
        ));
    }
    let mut common = common_prefix_len(&cache.tokens, &tokens);
    // Garantizar al menos 1 token a decodificar para obtener logits del último token del prompt.
    if common == tokens.len() && common > 0 {
        common -= 1;
    }
    if common < cache.tokens.len() {
        let _ = cache.ctx.clear_kv_cache_seq(Some(0), Some(common as u32), None);
        cache.tokens.truncate(common);
    }
    let mut batch = LlamaBatch::new(N_BATCH, 1);
    let mut pos = common as i32;
    let tail = &tokens[common..];
    for (i, chunk) in tail.chunks(N_BATCH).enumerate() {
        if cancelled() {
            return Err("Generación cancelada".into());
        }
        batch.clear();
        let last_chunk = (i + 1) * N_BATCH >= tail.len();
        for (j, t) in chunk.iter().enumerate() {
            batch
                .add(*t, pos, &[0], last_chunk && j == chunk.len() - 1)
                .map_err(|err| err.to_string())?;
            pos += 1;
        }
        cache.ctx.decode(&mut batch).map_err(|err| format!("decode: {err}"))?;
        cache.tokens.extend_from_slice(chunk);
    }

    let mut sampler = if temperature <= 0.0 {
        LlamaSampler::greedy()
    } else {
        LlamaSampler::chain_simple([
            LlamaSampler::top_k(64),
            LlamaSampler::top_p(0.95, 1),
            LlamaSampler::temp(temperature),
            LlamaSampler::dist(seed()),
        ])
    };

    let mut pending: Vec<u8> = Vec::new();
    let mut produced = 0u32;
    let gen_result = (|| -> Result<u32, String> {
        while produced < max_tokens {
            if cancelled() {
                return Err("Generación cancelada".into());
            }
            let token = sampler.sample(&cache.ctx, batch.n_tokens() - 1);
            sampler.accept(token);
            if vocab.is_eog(token) {
                break;
            }
            produced += 1;
            pending.extend_from_slice(&vocab.token_to_piece(token, false, None));
            let valid = match std::str::from_utf8(&pending) {
                Ok(s) => s.len(),
                Err(err) => err.valid_up_to(),
            };
            if valid > 0 {
                let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
                pending.drain(..valid);
                if text.contains("<turn|>") || text.contains("<|turn>") {
                    break;
                }
                on_token(&text)?;
            }
            batch.clear();
            batch.add(token, pos, &[0], true).map_err(|err| err.to_string())?;
            pos += 1;
            cache.ctx.decode(&mut batch).map_err(|err| format!("decode: {err}"))?;
        }
        Ok(produced)
    })();

    // Retirar los tokens generados de la caché KV, conservando el prefijo del prompt limpio.
    let _ = cache.ctx.clear_kv_cache_seq(Some(0), Some(tokens.len() as u32), None);
    cache.tokens.truncate(tokens.len());
    gen_result.map(|p| (tokens.len() as u32, p))
}

/// Contexto por pedido: se reserva para el texto real y se libera al terminar.
/// El modelo, el prompt y el muestreo son los mismos en escritorio y móvil.
pub fn generate(
    backend: &LlamaBackend,
    e: &Engine,
    messages: &[ChatMessage],
    max_tokens: u32,
    temperature: f32,
    mut cancelled: impl FnMut() -> bool,
    mut on_token: impl FnMut(&str) -> Result<(), String>,
) -> Result<(u32, u32), String> {
    let tokens = prompt_tokens(e, messages, false)?;
    let vocab = e.model.vocab();
    let budget = e.n_ctx as usize;
    if tokens.len() + max_tokens as usize > budget {
        return Err(format!(
            "el texto es demasiado largo para el modelo ({} tokens; máximo {})",
            tokens.len(),
            budget.saturating_sub(max_tokens as usize)
        ));
    }

    let context_tokens = context_size(tokens.len(), max_tokens, e.n_ctx)?;
    let mut ctx = new_context(backend, &e.model, context_tokens, false)?;
    let mut batch = LlamaBatch::new(N_BATCH, 1);
    let mut pos: i32 = 0;
    for (i, chunk) in tokens.chunks(N_BATCH).enumerate() {
        if cancelled() {
            return Err("Generación cancelada".into());
        }
        batch.clear();
        let last_chunk = (i + 1) * N_BATCH >= tokens.len();
        for (j, t) in chunk.iter().enumerate() {
            batch
                .add(*t, pos, &[0], last_chunk && j == chunk.len() - 1)
                .map_err(|e| e.to_string())?;
            pos += 1;
        }
        ctx.decode(&mut batch).map_err(|e| format!("decode: {e}"))?;
    }

    let mut sampler = if temperature <= 0.0 {
        LlamaSampler::greedy()
    } else {
        LlamaSampler::chain_simple([
            LlamaSampler::top_k(64),
            LlamaSampler::top_p(0.95, 1),
            LlamaSampler::temp(temperature),
            LlamaSampler::dist(seed()),
        ])
    };

    let mut pending: Vec<u8> = Vec::new();
    let mut produced = 0u32;
    while produced < max_tokens {
        if cancelled() {
            return Err("Generación cancelada".into());
        }
        let token = sampler.sample(&ctx, batch.n_tokens() - 1);
        sampler.accept(token);
        if vocab.is_eog(token) {
            break;
        }
        produced += 1;
        pending.extend_from_slice(&vocab.token_to_piece(token, false, None));
        // Emitir solo UTF-8 completo (las tildes pueden venir partidas entre tokens).
        let valid = match std::str::from_utf8(&pending) {
            Ok(s) => s.len(),
            Err(err) => err.valid_up_to(),
        };
        if valid > 0 {
            let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
            pending.drain(..valid);
            if text.contains("<turn|>") || text.contains("<|turn>") {
                break;
            }
            on_token(&text)?;
        }
        batch.clear();
        batch.add(token, pos, &[0], true).map_err(|e| e.to_string())?;
        pos += 1;
        ctx.decode(&mut batch).map_err(|e| format!("decode: {e}"))?;
    }
    Ok((tokens.len() as u32, produced))
}

fn seed() -> u32 {
    let mut b = [0u8; 4];
    let _ = escriba_core::crypto::fill_random(&mut b);
    u32::from_le_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_grows_without_truncating_input() {
        assert_eq!(context_size(300, 1500, 32768).unwrap(), 2048);
        assert_eq!(context_size(5000, 1500, 32768).unwrap(), 6656);
        assert_eq!(context_size(31268, 1500, 32768).unwrap(), 32768);
        assert!(context_size(31269, 1500, 32768).is_err());
        assert!(context_size(usize::MAX, 1500, 32768).is_err());
    }
}
