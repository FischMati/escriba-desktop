//! Worker del modelo de lenguaje (llama.cpp, p. ej. Gemma 4) en un proceso aparte.
//!
//! - Solo stdin/stdout; la app lo lanza en un sandbox sin red.
//! - Logs de llama.cpp descartados (podrían incluir fragmentos del prompt).
//! - Genera de a un pedido; un `Cancel` corta la generación en curso.

use std::{
    collections::VecDeque,
    io::{self, BufReader, BufWriter, Write},
    path::Path,
    sync::mpsc,
    time::Instant,
};

use escriba_ipc::{
    llm::{Request, Response},
    read_frame, write_frame,
};
use llama_cpp_2::llama_backend::LlamaBackend;
use escriba_llm_worker::{Engine, PromptCache, generate_with_cache, load, prefill};
use zeroize::Zeroize;

fn run_loaded_llm(
    backend: &LlamaBackend,
    engine: &Engine,
    rx: &mpsc::Receiver<Request>,
    backlog: &mut VecDeque<Request>,
    out: &mut BufWriter<io::StdoutLock<'_>>,
) -> bool {
    let mut cache: Option<PromptCache<'_>> = None;
    while let Some(req) = backlog.pop_front().or_else(|| rx.recv().ok()) {
        match req {
            Request::Count { mut messages } => {
                let resp = escriba_llm_worker::count_prompt(engine, &messages)
                    .map(|tokens| Response::Count { tokens, context: engine.n_ctx })
                    .unwrap_or_else(|message| Response::Error { id: None, message });
                for m in &mut messages {
                    m.content.zeroize();
                }
                if write_frame(out, &resp).is_err() {
                    return false;
                }
            }
            Request::Prefill { id, mut messages, raw_prefix } => {
                let started = Instant::now();
                let res = (|| -> Result<(u32, u32), String> {
                    if cache.is_none() {
                        cache = Some(PromptCache::new(backend, engine)?);
                    }
                    let c = cache.as_mut().unwrap();
                    prefill(engine, c, &messages, raw_prefix, || {
                        let mut cancelled = false;
                        while let Ok(r) = rx.try_recv() {
                            match r {
                                Request::Cancel { id: cid } if cid == id => cancelled = true,
                                Request::Cancel { .. } => {}
                                other => {
                                    // Un pedido real (p. ej. Generate) interrumpe el prefill de inmediato.
                                    if matches!(other, Request::Generate { .. } | Request::Shutdown) {
                                        cancelled = true;
                                    }
                                    backlog.push_back(other);
                                }
                            }
                        }
                        cancelled
                    })
                })();
                for m in &mut messages {
                    m.content.zeroize();
                }
                let resp = match res {
                    Ok((cached_tokens, decoded_tokens)) => Response::Prefilled {
                        id,
                        cached_tokens,
                        decoded_tokens,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                    Err(message) => Response::Error { id: Some(id), message },
                };
                if write_frame(out, &resp).is_err() {
                    return false;
                }
            }
            Request::Generate {
                id,
                mut messages,
                max_tokens,
                temperature,
            } => {
                let started = Instant::now();
                let result = generate_with_cache(
                    backend,
                    engine,
                    cache.as_mut(),
                    &messages,
                    max_tokens,
                    temperature,
                    || {
                        let mut cancelled = false;
                        while let Ok(r) = rx.try_recv() {
                            match r {
                                Request::Cancel { id: cid } if cid == id => cancelled = true,
                                Request::Cancel { .. } => {}
                                other => backlog.push_back(other),
                            }
                        }
                        cancelled
                    },
                    |text| {
                        write_frame(out, &Response::Token { id, text: text.to_string() })
                            .map_err(|e| e.to_string())
                    },
                );
                for m in messages.iter_mut() {
                    m.content.zeroize();
                }
                let resp = match result {
                    Ok((prompt_tokens, completion_tokens)) => Response::Done {
                        id,
                        prompt_tokens,
                        completion_tokens,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                    Err(message) => Response::Error { id: Some(id), message },
                };
                if write_frame(out, &resp).is_err() {
                    return false;
                }
            }
            Request::Cancel { .. } => {}
            Request::Shutdown => return false,
            other => {
                // Nuevo Load / LoadQwen3Asr: salir para soltar `cache` y `engine` limpiamente.
                backlog.push_front(other);
                return true;
            }
        }
    }
    false
}

fn main() {
    escriba_core::hardening::harden_process();
    let mut backend = LlamaBackend::init().expect("inicializar llama.cpp");
    backend.void_logs();

    // Hilo lector: permite recibir `Cancel` mientras se genera.
    let (tx, rx) = mpsc::channel::<Request>();
    std::thread::spawn(move || {
        let stdin = io::stdin();
        let mut input = BufReader::new(stdin.lock());
        while let Ok(Some(req)) = read_frame::<_, Request>(&mut input) {
            if tx.send(req).is_err() {
                break;
            }
        }
    });

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut qwen3_asr: Option<escriba_llm_worker::qwen3_asr::Qwen3AsrEngine> = None;
    // Pedidos que llegaron durante una generación (no se descartan).
    let mut backlog: VecDeque<Request> = VecDeque::new();

    while let Some(req) = backlog.pop_front().or_else(|| rx.recv().ok()) {
        match req {
            Request::Load { model_path, n_ctx, gpu } => {
                qwen3_asr = None;
                match load(&backend, &model_path, n_ctx, gpu) {
                    Ok(e) => {
                        let r = Response::Ready {
                            model: Path::new(&model_path)
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            n_ctx: e.n_ctx,
                            info: format!("llama.cpp, gpu={gpu}, gemma4={}", e.gemma4),
                        };
                        if write_frame(&mut out, &r).is_err() {
                            break;
                        }
                        if !run_loaded_llm(&backend, &e, &rx, &mut backlog, &mut out) {
                            break;
                        }
                    }
                    Err(message) => {
                        if write_frame(&mut out, &Response::Error { id: None, message }).is_err() {
                            break;
                        }
                    }
                }
            }
            Request::LoadQwen3Asr {
                model_path,
                mmproj_path,
                gpu,
            } => {
                qwen3_asr = None;
                let resp = match escriba_llm_worker::qwen3_asr::Qwen3AsrEngine::load(
                    &backend,
                    &model_path,
                    &mmproj_path,
                    gpu,
                ) {
                    Ok(e) => {
                        let r = Response::Ready {
                            model: Path::new(&model_path)
                                .file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            n_ctx: 4096,
                            info: format!("llama.cpp+mtmd (Qwen3-ASR), gpu={gpu}"),
                        };
                        qwen3_asr = Some(e);
                        r
                    }
                    Err(message) => Response::Error { id: None, message },
                };
                if write_frame(&mut out, &resp).is_err() {
                    break;
                }
            }
            Request::TranscribeAudio {
                id,
                mut pcm,
                language,
                mut prompt,
                max_tokens,
            } => {
                let started = Instant::now();
                let result = match qwen3_asr.as_mut() {
                    Some(e) => e.transcribe(
                        &backend,
                        &pcm,
                        language.as_deref(),
                        prompt.as_deref(),
                        max_tokens,
                    ),
                    None => Err("Qwen3-ASR no cargado".into()),
                };
                pcm.zeroize();
                if let Some(p) = prompt.as_mut() {
                    p.zeroize();
                }
                let resp = match result {
                    Ok(text) => Response::Transcript {
                        id,
                        text,
                        elapsed_ms: started.elapsed().as_millis() as u64,
                    },
                    Err(message) => Response::Error { id: Some(id), message },
                };
                if write_frame(&mut out, &resp).is_err() {
                    break;
                }
            }
            Request::Count { .. } | Request::Prefill { .. } | Request::Generate { .. } => {
                let resp = Response::Error { id: None, message: "modelo no cargado".into() };
                if write_frame(&mut out, &resp).is_err() {
                    break;
                }
            }
            Request::Cancel { .. } => {}
            Request::Shutdown => break,
        }
    }
    let _ = out.flush();
}
