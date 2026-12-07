//! Tipos de dominio. Todo esto se guarda cifrado; nada viaja ni se persiste en claro.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::identity::PublicIdentity;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub display_name: String,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactStatus {
    /// Enviamos la solicitud; falta que la otra parte la acepte.
    Pending,
    Active,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Contact {
    pub id: Uuid,
    pub display_name: String,
    pub identity: PublicIdentity,
    pub relay_url: String,
    pub status: ContactStatus,
    /// La persona confirmó el número de seguridad por otro canal (voz, en persona).
    pub verified: bool,
    pub paired_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeetingStatus {
    Draft,
    Recording,
    Ended,
}

/// Intervalo de la sesión durante el que la entrada dejó de entregar muestras.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputGap {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Meeting {
    pub id: Uuid,
    pub title: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// Clave de firma de quien transcribe: única fuente válida de segmentos.
    pub owner: [u8; 32],
    /// Contactos con quienes está compartida (del lado de quien recibe: el autor).
    pub shared_with: Vec<Uuid>,
    pub language: String,
    pub status: MeetingStatus,
    #[serde(default)]
    pub partial_transcript: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_gaps: Vec<InputGap>,
    #[serde(default)]
    pub division: crate::division::DivisionState,
    #[serde(default)]
    pub revision: u64,
}

/// Lo que viaja al compartir una sesión (sin datos locales como `shared_with`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SharedMeeting {
    pub id: Uuid,
    pub title: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub language: String,
    pub status: MeetingStatus,
}

/// Fragmento transcripto, firmado por el dispositivo que lo transcribió.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub seq: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
    pub author: [u8; 32],
    #[serde(with = "b64")]
    pub sig: Vec<u8>,
}

impl Segment {
    /// Bytes canónicos que se firman (incluye la sesión para que no se pueda mover).
    pub fn signing_bytes(meeting_id: &Uuid, seq: u32, start_ms: u64, end_ms: u64, speaker: Option<&str>, text: &str) -> Vec<u8> {
        serde_json::to_vec(&(
            "escriba/v1/segment",
            meeting_id,
            seq,
            start_ms,
            end_ms,
            speaker,
            text,
        ))
        .expect("serializar tupla no falla")
    }
}

/// Segmento recién salido del transcriptor, antes de numerar y firmar.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RawSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

/// Posición de la marca en la nota (UTF-16 para el WebView) y pasaje de la
/// transcripción firmada (posición en caracteres, como las correcciones de voz).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoteCitation {
    pub offset: usize,
    pub meeting_id: Uuid,
    pub seq: u32,
    pub at: usize,
    pub start_ms: u64,
    pub passage: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub id: Uuid,
    pub meeting_id: Uuid,
    pub template: String,
    /// Ausente en notas anteriores. Una lista vacía identifica una nota nueva sin fuentes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citations: Option<Vec<NoteCitation>>,
    pub text: String,
    pub model: String,
    pub created_at: i64,
    /// Quién lo generó (clave de firma). Distinto del propio si fue compartido.
    pub author: [u8; 32],
    pub shared: bool,
    #[serde(default)]
    pub edited: bool,
    /// Revisión local de las voces leídas por el modelo. Ausente en notas antiguas o recibidas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_revision: Option<u64>,
}

impl Summary {
    /// Los offsets de la interfaz están en UTF-16. Si se repite la hora, sólo
    /// mantenemos la atribución cuando se reconoce la línea original completa.
    pub fn citations_after_edit(&self, text: &str) -> Option<Vec<NoteCitation>> {
        let sources = self.citations.as_ref()?;
        let mut kept = Vec::new();
        for source in sources {
            let mark = format!("[{}]", crate::prompts::timestamp(source.start_ms));
            let mut original = self.text.match_indices(&mark);
            if original.next().is_none() { continue; }
            let unique = original.next().is_none();
            let Some((pos, _)) = self.text.match_indices(&mark)
                .find(|(p, _)| self.text[..*p].encode_utf16().count() == source.offset) else { continue };
            let start = self.text[..pos].rfind('\n').map_or(0, |p| p + 1);
            let end = pos + self.text[pos..].find('\n').unwrap_or(self.text.len() - pos);
            let line = &self.text[start..end];
            let mut matches = text.match_indices(&mark);
            let Some((new_first, _)) = matches.next() else { continue };
            let new_pos = if unique && matches.next().is_none() {
                new_first
            } else {
                if self.text.lines().filter(|s| *s == line).count() != 1 { continue; }
                let mut lines = text.split_inclusive('\n').scan(0, |offset, s| {
                    let at = *offset;
                    *offset += s.len();
                    Some((at, s.trim_end_matches('\n')))
                }).filter(|(_, s)| *s == line);
                let Some((at, _)) = lines.next() else { continue };
                if lines.next().is_some() { continue; }
                at + pos - start
            };
            kept.push(NoteCitation { offset: text[..new_pos].encode_utf16().count(), ..source.clone() });
        }
        Some(kept)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatTurn {
    pub id: Uuid,
    pub meeting_id: Uuid,
    pub question: String,
    pub answer: String,
    pub at: i64,
}

/// Invitación pendiente creada por este dispositivo.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InviteRecord {
    pub invite_id: String,
    /// Código normalizado (secreto). Se borra al completarse la vinculación.
    pub code: String,
    pub label: Option<String>,
    pub relay_url: String,
    pub created_at: i64,
}

/// Sobre ya cifrado esperando ser entregado al relay.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutboxItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_split: Option<String>,
    pub id: Uuid,
    pub relay_url: String,
    pub mailbox: String,
    #[serde(with = "b64")]
    pub envelope: Vec<u8>,
    pub created_at: i64,
}

/// Serde helper: bytes como base64 en JSON.
pub mod b64 {
    use data_encoding::BASE64;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        BASE64.decode(s.as_bytes()).map_err(serde::de::Error::custom)
    }
}
