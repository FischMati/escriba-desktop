//! Protocolo entre la app y los workers de IA (transcripción y LLM).
//!
//! Los workers son procesos hijos que hablan solo por stdin/stdout con tramas
//! `u32 LE largo || postcard`. No abren puertos: ningún otro proceso del equipo puede
//! hablarles, y en macOS corren dentro de un sandbox sin acceso a red.

use std::io::{self, Read, Write};

use serde::{Serialize, de::DeserializeOwned};

/// Tope por trama (un fragmento de 30 s de audio a 16 kHz ocupa ~2 MB).
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> io::Result<()> {
    let bytes = zeroize::Zeroizing::new(postcard::to_stdvec(msg).map_err(io::Error::other)?);
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::other("trama demasiado grande"));
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

/// `Ok(None)` cuando el otro extremo cerró el canal.
pub fn read_frame<R: Read, T: DeserializeOwned>(r: &mut R) -> io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::other("trama demasiado grande"));
    }
    let mut buf = zeroize::Zeroizing::new(vec![0u8; len]);
    r.read_exact(&mut buf)?;
    postcard::from_bytes(&buf).map(Some).map_err(io::Error::other)
}

pub mod asr {
    use serde::{Deserialize, Serialize};

    /// El worker recibe muestras propias para poder borrarlas después de transcribir.
    pub type Request = RequestWithPcm<Vec<f32>>;

    /// El emisor puede prestar el PCM como `&[f32]` con el mismo formato de trama.
    #[derive(Debug, Serialize, Deserialize)]
    pub enum RequestWithPcm<Pcm> {
        Load { model_path: String, gpu: bool },
        /// `pcm`: mono, 16 kHz, f32 en [-1, 1].
        Transcribe {
            id: u64,
            pcm: Pcm,
            offset_ms: u64,
            language: Option<String>,
            prompt: Option<String>,
        },
        Shutdown,
        /// Lectura provisional de la frase abierta. No se firma ni se guarda.
        Preview { id: u64, pcm: Pcm, offset_ms: u64, language: Option<String>, prompt: Option<String> },
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct Segment {
        pub start_ms: u64,
        pub end_ms: u64,
        pub text: String,
        pub no_speech_prob: f32,
    }

    #[derive(Debug, Serialize, Deserialize)]
    pub enum Response {
        Ready { model: String, info: String },
        Segments { id: u64, segments: Vec<Segment>, elapsed_ms: u64 },
        Error { id: Option<u64>, message: String },
    }
}

pub mod llm {
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct ChatMessage {
        /// "system" | "user" | "assistant"
        pub role: String,
        pub content: String,
    }

    #[derive(Debug, Serialize, Deserialize)]
    pub enum Request {
        Load { model_path: String, n_ctx: u32, gpu: bool },
        Generate {
            id: u64,
            messages: Vec<ChatMessage>,
            max_tokens: u32,
            temperature: f32,
        },
        /// Corta la generación en curso (si el id coincide).
        Cancel { id: u64 },
        Shutdown,
        Count { messages: Vec<ChatMessage> },
        /// Carga Qwen3-ASR GGUF + mmproj en llama.cpp (Metal/Vulkan) dentro del mismo sandbox.
        LoadQwen3Asr {
            model_path: String,
            mmproj_path: String,
            gpu: bool,
        },
        /// Transcribe un recorte 16 kHz mono usando Qwen3-ASR con idioma y prompt de vocabulario.
        TranscribeAudio {
            id: u64,
            pcm: Vec<f32>,
            language: Option<String>,
            prompt: Option<String>,
            max_tokens: u32,
        },
        /// Pre-carga un prefijo en la caché KV del LLM (solo equipos con ≥32 GB, sin generar tokens).
        Prefill {
            id: u64,
            messages: Vec<ChatMessage>,
            /// Si es `true`, omite el cierre `<turn|>\n<|turn>model\n` para coincidir con el prefijo exacto del resumen final.
            raw_prefix: bool,
        },
    }

    #[derive(Debug, Serialize, Deserialize)]
    pub enum Response {
        Ready { model: String, n_ctx: u32, info: String },
        Token { id: u64, text: String },
        Done { id: u64, prompt_tokens: u32, completion_tokens: u32, elapsed_ms: u64 },
        Error { id: Option<u64>, message: String },
        Count { tokens: usize, context: u32 },
        Transcript { id: u64, text: String, elapsed_ms: u64 },
        Prefilled { id: u64, cached_tokens: u32, decoded_tokens: u32, elapsed_ms: u64 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_pcm_matches_the_owned_frame() {
        let samples = [-1.0_f32, -0.0, 0.25, 1.0];
        let borrowed = asr::RequestWithPcm::Transcribe {
            id: 42,
            pcm: samples.as_slice(),
            offset_ms: 12_500,
            language: Some("es".into()),
            prompt: Some("Conversación".into()),
        };
        let owned = asr::Request::Transcribe {
            id: 42,
            pcm: samples.to_vec(),
            offset_ms: 12_500,
            language: Some("es".into()),
            prompt: Some("Conversación".into()),
        };
        let mut frame = Vec::new();
        let mut expected = Vec::new();
        write_frame(&mut frame, &borrowed).unwrap();
        write_frame(&mut expected, &owned).unwrap();
        assert_eq!(frame, expected);

        let Some(asr::Request::Transcribe { pcm, .. }) = read_frame(&mut frame.as_slice()).unwrap() else {
            panic!("se esperaba un pedido de transcripción");
        };
        assert_eq!(pcm.iter().map(|s| s.to_bits()).collect::<Vec<_>>(), samples.map(f32::to_bits));
    }

    #[test]
    fn frames_roundtrip_and_eof() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &asr::Request::Shutdown).unwrap();
        write_frame(
            &mut buf,
            &llm::Request::Load {
                model_path: "m.gguf".into(),
                n_ctx: 8192,
                gpu: true,
            },
        )
        .unwrap();
        let mut r = &buf[..];
        assert!(matches!(read_frame::<_, asr::Request>(&mut r).unwrap(), Some(asr::Request::Shutdown)));
        assert!(matches!(
            read_frame::<_, llm::Request>(&mut r).unwrap(),
            Some(llm::Request::Load { n_ctx: 8192, .. })
        ));
        assert!(read_frame::<_, asr::Request>(&mut r).unwrap().is_none());
    }
}

pub mod process;
#[cfg(windows)]
mod win_sandbox;
