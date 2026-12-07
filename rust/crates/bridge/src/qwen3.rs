//! Gestión del sidecar aislado `escriba-llm-worker` en modo Qwen3-ASR 1.7B (`llama.cpp` + `mtmd`).
//!
//! - Lanza el worker a través de `escriba_ipc::process::Worker::spawn` (macOS `sandbox-exec` / Windows AppContainer sin red).
//! - Serializa el acceso al worker detrás de un `Mutex` para que las pistas `me` y `them` puedan encolarse concurrentemente sin mezclar tramas Postcard.
//! - Watchdog de seguridad para cortar pedidos colgados.
//! - Descarga explícita (`unload`) al cerrar grabación para liberar ~2,5 GB antes del resumen en PCs de 16 GB.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use escriba_ipc::{
    llm,
    process::{Worker, find_worker},
};
use zeroize::Zeroize;

struct LoadedQwen3 {
    worker: Worker,
    worker_path: PathBuf,
    model_path: String,
    mmproj_path: String,
    gpu: bool,
    ready: Qwen3Ready,
}

#[derive(Debug, Clone)]
pub struct Qwen3Ready {
    pub model: String,
    pub n_ctx: u32,
    pub info: String,
    pub sandboxed: bool,
    pub pid: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Qwen3StatusSnapshot {
    pub loaded: bool,
    pub sandboxed: Option<bool>,
    pub pid: Option<u32>,
    pub model: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Qwen3Transcript {
    pub text: String,
    pub elapsed_ms: u64,
    pub audio_ms: u64,
}

struct Watchdog(Arc<AtomicBool>);

impl Watchdog {
    fn arm(pid: Option<u32>, limit: Duration) -> Self {
        let done = Arc::new(AtomicBool::new(false));
        if let Some(pid) = pid {
            let d = done.clone();
            std::thread::spawn(move || {
                let step = Duration::from_millis(500);
                let mut waited = Duration::ZERO;
                while waited < limit {
                    if d.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(step);
                    waited += step;
                }
                if !d.load(Ordering::SeqCst) {
                    kill_pid(pid);
                }
            });
        }
        Watchdog(done)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
        };
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

fn state() -> &'static Mutex<Option<LoadedQwen3>> {
    static STATE: OnceLock<Mutex<Option<LoadedQwen3>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

fn next_req_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn resolve_worker_binary(explicit: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        let path = PathBuf::from(p);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("No se encontró el binario del worker en {}", path.display()));
    }
    find_worker("escriba-llm-worker")
        .ok_or_else(|| "No se encontró escriba-llm-worker. Compilalo con `pnpm native`.".to_string())
}

fn check_file(path: &str, label: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if !p.is_file() {
        return Err(format!("Falta el archivo de {label}: {}", p.display()));
    }
    Ok(p)
}

fn shutdown_worker(mut loaded: LoadedQwen3) {
    let _ = loaded.worker.send(&llm::Request::Shutdown);
    // Drop mata y espera al proceso hijo si no salió por sí solo.
    drop(loaded);
}

fn spawn_and_load(
    worker_bin: &Path,
    model_path: &str,
    mmproj_path: &str,
    gpu: bool,
) -> Result<LoadedQwen3, String> {
    let model_file = check_file(model_path, "Qwen3-ASR")?;
    let mmproj_file = check_file(mmproj_path, "mmproj Qwen3-ASR")?;
    let model_dir = model_file.parent().unwrap_or_else(|| Path::new("."));
    let mmproj_dir = mmproj_file.parent().unwrap_or_else(|| Path::new("."));
    let mut readable: Vec<&Path> = vec![model_dir];
    if mmproj_dir != model_dir {
        readable.push(mmproj_dir);
    }

    let mut worker = Worker::spawn(worker_bin, &[], &readable)
        .map_err(|e| format!("No se pudo lanzar escriba-llm-worker: {e}"))?;
    let sandboxed = worker.sandboxed;
    let pid = worker.pid();

    let (model, n_ctx, info) = {
        let _dog = Watchdog::arm(pid, Duration::from_secs(180));
        worker
            .send(&llm::Request::LoadQwen3Asr {
                model_path: model_path.to_string(),
                mmproj_path: mmproj_path.to_string(),
                gpu,
            })
            .map_err(|e| format!("Error enviando LoadQwen3Asr al worker: {e}"))?;
        match worker
            .recv::<llm::Response>()
            .map_err(|e| format!("El worker Qwen3-ASR no respondió al cargar: {e}"))?
        {
            llm::Response::Ready { model, n_ctx, info } => (model, n_ctx, info),
            llm::Response::Error { message, .. } => return Err(message),
            _ => return Err("Respuesta inesperada del worker Qwen3-ASR al cargar".into()),
        }
    };

    let ready = Qwen3Ready {
        model,
        n_ctx,
        info,
        sandboxed,
        pid,
    };

    Ok(LoadedQwen3 {
        worker,
        worker_path: worker_bin.to_path_buf(),
        model_path: model_path.to_string(),
        mmproj_path: mmproj_path.to_string(),
        gpu,
        ready,
    })
}

pub fn load_blocking(
    worker_path: Option<String>,
    model_path: String,
    mmproj_path: String,
    gpu: bool,
) -> Result<Qwen3Ready, String> {
    let bin = resolve_worker_binary(worker_path.as_deref())?;
    let mut guard = state().lock().map_err(|_| "Estado del worker Qwen3-ASR corrupto".to_string())?;
    if let Some(cur) = guard.as_ref()
        && cur.worker_path == bin
        && cur.model_path == model_path
        && cur.mmproj_path == mmproj_path
        && cur.gpu == gpu
    {
        return Ok(cur.ready.clone());
    }
    if let Some(prev) = guard.take() {
        shutdown_worker(prev);
    }

    let loaded = match spawn_and_load(&bin, &model_path, &mmproj_path, gpu) {
        Ok(ok) => ok,
        Err(gpu_err) if gpu && !cfg!(target_os = "macos") => {
            // En Windows/Linux si Vulkan/GPU falla al inicializar, reintentar una vez en CPU.
            spawn_and_load(&bin, &model_path, &mmproj_path, false)
                .map_err(|cpu_err| format!("{gpu_err}; fallback CPU también falló: {cpu_err}"))?
        }
        Err(err) => return Err(err),
    };

    let ready = loaded.ready.clone();
    *guard = Some(loaded);
    Ok(ready)
}

pub fn transcribe_blocking(
    mut pcm: Vec<f32>,
    language: Option<String>,
    mut prompt: Option<String>,
    partial: bool,
    max_tokens: Option<u32>,
) -> Result<Qwen3Transcript, String> {
    let audio_ms = pcm.len() as u64 / 16;
    if audio_ms < 80 {
        pcm.zeroize();
        if let Some(p) = prompt.as_mut() {
            p.zeroize();
        }
        return Ok(Qwen3Transcript {
            text: String::new(),
            elapsed_ms: 0,
            audio_ms,
        });
    }

    let mut guard = state().lock().map_err(|_| "Estado del worker Qwen3-ASR corrupto".to_string())?;
    let loaded = guard
        .as_mut()
        .ok_or_else(|| "Qwen3-ASR no está cargado".to_string())?;

    let req_id = next_req_id();
    let timeout = Duration::from_secs(if partial { 60 } else { 180 });
    let limit = max_tokens.unwrap_or(if partial { 192 } else { 384 });

    let result = {
        let _dog = Watchdog::arm(loaded.worker.pid(), timeout);
        let send_res = loaded.worker.send(&llm::Request::TranscribeAudio {
            id: req_id,
            pcm: std::mem::take(&mut pcm),
            language,
            prompt: prompt.take(),
            max_tokens: limit,
        });
        match send_res {
            Err(e) => Err(format!("Error enviando audio al worker Qwen3-ASR: {e}")),
            Ok(()) => match loaded.worker.recv::<llm::Response>() {
                Ok(llm::Response::Transcript { text, elapsed_ms, .. }) => Ok(Qwen3Transcript {
                    text: text.trim().to_string(),
                    elapsed_ms,
                    audio_ms,
                }),
                Ok(llm::Response::Error { message, .. }) => Err(message),
                Ok(_) => Err("Respuesta inesperada del worker Qwen3-ASR".into()),
                Err(e) => Err(format!("El worker Qwen3-ASR terminó durante la transcripción: {e}")),
            },
        }
    };

    // Limpiar buffers locales ante cualquier camino de salida.
    pcm.zeroize();
    if let Some(p) = prompt.as_mut() {
        p.zeroize();
    }

    if result.is_err() {
        // Descartar worker caído/colgado para que el próximo intento lo relance limpio.
        if let Some(dead) = guard.take() {
            drop(dead);
        }
    }

    result
}

pub fn unload_blocking() -> bool {
    let Ok(mut guard) = state().lock() else {
        return false;
    };
    if let Some(prev) = guard.take() {
        shutdown_worker(prev);
        return true;
    }
    false
}

pub fn status_snapshot() -> Qwen3StatusSnapshot {
    let Ok(guard) = state().lock() else {
        return Qwen3StatusSnapshot {
            loaded: false,
            sandboxed: None,
            pid: None,
            model: None,
        };
    };
    match guard.as_ref() {
        Some(cur) => Qwen3StatusSnapshot {
            loaded: true,
            sandboxed: Some(cur.ready.sandboxed),
            pid: cur.ready.pid,
            model: Some(cur.ready.model.clone()),
        },
        None => Qwen3StatusSnapshot {
            loaded: false,
            sandboxed: None,
            pid: None,
            model: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_pcm_returns_empty_without_worker() {
        let out = transcribe_blocking(vec![0.0; 800], Some("es".into()), None, false, None).unwrap();
        assert!(out.text.is_empty());
        assert_eq!(out.audio_ms, 50);
    }

    #[test]
    fn transcribe_without_load_fails_cleanly() {
        let _ = unload_blocking();
        let err = transcribe_blocking(vec![0.0; 16_000], Some("es".into()), None, false, None).unwrap_err();
        assert!(err.contains("no está cargado"));
    }
}
