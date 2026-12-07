//! Los límites se identifican por la secuencia firmada, aun después de otros cortes.
use crate::model::Segment;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const LONG_PAUSE_MS: u64 = 30 * 60_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resume {
    pub closed_at: Option<i64>,
    pub resumed_at: i64,
}

impl Resume {
    pub fn pause_ms(&self) -> u64 {
        self.closed_at
            .map_or(0, |end| self.resumed_at.saturating_sub(end).max(0) as u64)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cut {
    pub at: i64,
    pub first: u32,
    pub last: u32,
    pub child: Uuid,
    pub offset: u64,
}

/// Coordenadas originales de las firmas. Sólo el corte autenticado de una sesión
/// puede crear estos rangos. Los segmentos nuevos se firman en la sesión actual.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Origin {
    pub first: u32,
    pub last: u32,
    pub signed_id: Uuid,
    pub offset: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DivisionState {
    pub resumes: BTreeMap<u32, Resume>,
    pub dismissed: BTreeSet<u32>,
    pub cuts: Vec<Cut>,
    pub(crate) origins: Vec<Origin>,
    #[serde(with = "crate::model::b64")]
    pub(crate) origin_signature: Vec<u8>,
}

impl DivisionState {
    pub(crate) fn record_resume(&mut self, seq: u32, end: Option<i64>, now: i64) {
        // Si una toma intermedia quedó sin texto, sigue siendo el mismo límite.
        self.resumes
            .entry(seq)
            .or_insert(Resume {
                closed_at: end,
                resumed_at: now,
            })
            .resumed_at = now;
    }

    pub fn pause_ms(&self, left: &Segment, right: &Segment) -> u64 {
        let audio_gap = right.start_ms.saturating_sub(left.end_ms);
        let real_gap = self.resumes.get(&right.seq).map_or(0, Resume::pause_ms);
        audio_gap.max(real_gap)
    }

    pub fn moved_to(&self, seq: u32) -> Option<&Cut> {
        self.cuts.iter().find(|c| (c.first..=c.last).contains(&seq))
    }

    pub(crate) fn was_moved(&self, seq: u32) -> bool {
        self.moved_to(seq).is_some()
    }

    pub(crate) fn next_after_cuts(&self) -> u32 {
        self.cuts
            .iter()
            .map(|c| c.last.saturating_add(1))
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn origin_certificate(&self, id: &Uuid) -> Vec<u8> {
        serde_json::to_vec(&("escriba/v1/split-origins", id, &self.origins))
            .expect("serializar coordenadas no falla")
    }

    pub(crate) fn verify_origins(&self, id: &Uuid, owner: &[u8; 32]) -> crate::Result<()> {
        if self.origins.is_empty() && self.origin_signature.is_empty() {
            return Ok(());
        }
        crate::identity::verify_with(owner, &self.origin_certificate(id), &self.origin_signature)
    }

    pub(crate) fn signed_coordinates(&self, id: Uuid, seq: u32) -> (Uuid, u64) {
        self.origins
            .iter()
            .find(|r| (r.first..=r.last).contains(&seq))
            .map_or((id, 0), |r| (r.signed_id, r.offset))
    }
}

/// Sobre de tamaño constante. Cada bóveda ya recibe el texto firmado por su
/// canal habitual y conserva sus propias anotaciones al aplicar la operación.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SharedSplit {
    #[serde(with = "crate::model::b64")]
    pub origin_signature: Vec<u8>,
    pub source: Uuid,
    pub child: Uuid,
    pub first: u32,
    pub last: u32,
    pub count: usize,
    pub prior_cuts: usize,
    pub revision: u64,
    pub title: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub left_end: Option<i64>,
    pub left_title: String,
    pub left_start: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_certificado_vincula_firmante_destino_y_coordenadas() {
        let owner = crate::identity::Identity::generate().unwrap();
        let child = Uuid::new_v4();
        let mut state = DivisionState::default();
        state.origins.push(Origin {
            first: 1,
            last: 3,
            signed_id: Uuid::new_v4(),
            offset: 2000,
        });
        state.origin_signature = owner.sign(&state.origin_certificate(&child));
        let author = &owner.public().sign_pk;
        assert!(state.verify_origins(&child, author).is_ok());
        assert!(state.verify_origins(&Uuid::new_v4(), author).is_err());
        state.origins[0].offset += 1;
        assert!(state.verify_origins(&child, author).is_err());
    }

    #[test]
    fn pausa_reconstruible_y_reanudaciones_sin_palabras() {
        let mut state = DivisionState::default();
        let segment = |seq, start_ms, end_ms| Segment {
            seq,
            start_ms,
            end_ms,
            text: "Prueba".into(),
            speaker: None,
            author: [0; 32],
            sig: vec![],
        };
        let left = segment(0, 500, 1000);
        let mut right = segment(1, 1000, 2000);
        assert_eq!(state.pause_ms(&left, &right), 0);
        right.start_ms += LONG_PAUSE_MS - 1;
        assert!(state.pause_ms(&left, &right) < LONG_PAUSE_MS);
        right.start_ms += 1;
        assert_eq!(state.pause_ms(&left, &right), LONG_PAUSE_MS);
        right.start_ms = 1000;
        state.record_resume(1, Some(9000), 8000);
        assert_eq!(state.pause_ms(&left, &right), 0);
        state.record_resume(1, Some(12_000), 9000 + LONG_PAUSE_MS as i64);
        assert_eq!(state.pause_ms(&left, &right), LONG_PAUSE_MS);
        assert_eq!(state.resumes.len(), 1);
    }
}

/// El sobre autentica al solicitante. Estas dos firmas identifican el límite
/// que vio, incluso si mientras tanto el autor renombró o prolongó la sesión.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SplitRequest {
    pub id: Uuid,
    pub source: Uuid,
    pub prior_cuts: usize,
    pub first: u32,
    #[serde(with = "crate::model::b64")]
    pub left_signature: Vec<u8>,
    #[serde(with = "crate::model::b64")]
    pub right_signature: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RequestStatus {
    Queued,
    Recording,
    Unavailable,
}

#[derive(Debug, Serialize)]
pub struct SplitRequestView {
    pub first: u32,
    pub status: RequestStatus,
}
