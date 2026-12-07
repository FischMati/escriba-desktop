//! Atribuciones de lectura locales. Los desplazamientos cuentan caracteres Unicode
//! del texto firmado. Todos los turnos heredan el intervalo completo del segmento.
use crate::{Error, Result, model::Segment};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const OVERLAP: &str = "Voces superpuestas";
pub const REVIEW: &str = "Por revisar";

pub fn voice_number(label: &str) -> Option<u32> {
    group_number(label.strip_prefix("Voz ")?)
}

fn group_number(digits: &str) -> Option<u32> {
    let n: u32 = digits.parse().ok()?;
    (n > 0 && digits == n.to_string()).then_some(n)
}

/// Los grupos creados a mano quedan fuera de la numeración acústica, incluso
/// si el autor retoma la grabación en otro equipo.
pub(crate) fn nameable_group(label: &str) -> bool {
    voice_number(label).is_some() || label.strip_prefix("Persona ").and_then(group_number).is_some()
}

pub const PROVISIONAL: &str = " (por contrastar)";

/// El número identifica el grupo acústico, aun cuando la toma fue corta.
/// Las etiquetas sin número no permiten reconstruir una identidad.
pub fn voice_aliases<'a>(labels: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
    labels
        .filter_map(|label| {
            let voice = label.strip_suffix(PROVISIONAL)?;
            voice_number(voice)?;
            Some((label.to_owned(), voice.to_owned()))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub at: usize,
    pub voice: Option<String>,
}

/// Referencia acústica local por sesión (cifrada en la bóveda, nunca sincronizada).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, zeroize::Zeroize, zeroize::ZeroizeOnDrop)]
pub struct VoiceProfile {
    pub number: u32,
    pub center: Vec<f32>,
    #[serde(default)]
    pub anchor: Vec<f32>,
    pub hits: u32,
    pub weight: u16,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub struct SpeakerNotes {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub updated_at: i64,
    pub names: BTreeMap<String, String>,
    pub turns: BTreeMap<u32, Vec<Turn>>,
    #[serde(default, rename = "callNames", skip_serializing_if = "BTreeMap::is_empty")]
    pub call_names: BTreeMap<u32, String>,
    /// Segmentos ocultados localmente por la pasada final de eco (`echoIds`), sin alterar las firmas.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden: BTreeSet<u32>,
}

#[derive(Deserialize, Debug)]
pub struct SegmentAssignment {
    pub seq: u32,
    pub turns: Vec<Turn>,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpeakerEdit {
    Names {
        names: BTreeMap<String, String>,
        #[serde(default)]
        assignments: Vec<SegmentAssignment>,
    },
    Turns { seq: u32, turns: Vec<Turn> },
}

pub struct ReadingTurn<'a> {
    pub at: usize,
    pub voice: Option<&'a str>,
    pub label: &'a str,
    pub text: &'a str,
}

impl SpeakerNotes {
    pub fn reading<'a>(
        &'a self,
        s: &'a Segment,
        aliases: &'a BTreeMap<String, String>,
    ) -> Vec<ReadingTurn<'a>> {
        let part = |at, voice: Option<&'a str>, text| {
            let voice = voice.map(|v| aliases.get(v).map_or(v, String::as_str));
            ReadingTurn {
                at,
                voice,
                text,
                label: voice
                    .filter(|&v| v != REVIEW)
                    .map(|v| self.names.get(v).map_or(v, String::as_str))
                    .unwrap_or("Sin identificar"),
            }
        };
        let Some(turns) = self.turns.get(&s.seq) else {
            let mut turn = part(0, s.speaker.as_deref(), &s.text);
            if let Some(name) = self.call_names.get(&s.seq)
                && !turn.voice.is_some_and(|v| self.names.contains_key(v)) {
                turn.label = name;
            }
            return vec![turn];
        };
        let mut chars = s.text.char_indices();
        let mut byte = 0;
        turns
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let end = match turns.get(i + 1) {
                    Some(next) => {
                        for _ in t.at..next.at {
                            chars.next();
                        }
                        chars.clone().next().map_or(s.text.len(), |(b, _)| b)
                    }
                    None => s.text.len(),
                };
                let text = &s.text[byte..end];
                byte = end;
                part(t.at, t.voice.as_deref(), text)
            })
            .collect()
    }

    pub(crate) fn assign(&mut self, s: &Segment, turns: Vec<Turn>) -> Result<()> {
        if turns.is_empty() {
            self.turns.remove(&s.seq); // Restaurar la atribución original.
            return Ok(());
        }
        let chars = s.text.chars().count();
        if turns[0].at != 0
            || turns.last().unwrap().at >= chars
            || turns.windows(2).any(|w| w[0].at >= w[1].at)
            || turns.iter().any(|t| {
                t.voice.as_deref().is_some_and(|v| {
                    !nameable_group(v)
                        && v != OVERLAP
                        && v != REVIEW
                        && Some(v) != s.speaker.as_deref()
                })
            })
        {
            return Err(Error::Format(
                "Turnos o voces inválidos para este fragmento".into(),
            ));
        }
        self.turns.insert(s.seq, turns);
        Ok(())
    }
}
