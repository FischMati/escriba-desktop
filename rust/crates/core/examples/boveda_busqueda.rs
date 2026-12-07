//! Genera una bóveda ficticia para la prueba de UI en un directorio nuevo.
use serde::Deserialize;
use std::{collections::BTreeMap, env, fs, path::PathBuf};

use escriba_core::{
    crypto::{KdfParams, random_array},
    model::{Profile, RawSegment},
    speakers::{SpeakerEdit, Turn},
    vault::Vault,
};

#[derive(Deserialize)]
struct Session {
    title: String,
    names: BTreeMap<String, String>,
    segments: Vec<Segment>,
}

#[derive(Deserialize)]
struct Segment {
    text: String,
    speaker: Option<String>,
    turns: Option<Vec<Turn>>,
}

fn load_corpus(
    vault: &escriba_core::vault::UnlockedVault,
    sessions: Vec<Session>,
) -> escriba_core::Result<()> {
    for session in sessions {
        let id = vault.create_meeting(&session.title, "es", &[])?.id;
        vault.start_meeting(&id)?;
        let mut notes = vault.edit_speakers(
            &id,
            0,
            SpeakerEdit::Names {
                names: session.names,
                assignments: Default::default(),
            },
        )?;
        for (seq, s) in session.segments.into_iter().enumerate() {
            let start_ms = (seq as u64 + 1) * 8_000;
            vault.append_transcript(
                &id,
                &[RawSegment {
                    start_ms,
                    end_ms: start_ms + 3_000,
                    speaker: s.speaker,
                    text: s.text,
                }],
            )?;
            if let Some(turns) = s.turns {
                notes = vault.edit_speakers(
                    &id,
                    notes.revision,
                    SpeakerEdit::Turns {
                        seq: seq as u32,
                        turns,
                    },
                )?;
            }
        }
        vault.end_meeting(&id)?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(env::args_os().nth(1).ok_or("Indicá un directorio nuevo")?);
    fs::create_dir(&dir)?;
    let secret = random_array::<32>()?;
    let (vault, _) = Vault::create(
        &dir.join("vault.db"),
        "palabras de la bóveda ficticia",
        &secret,
        Profile {
            display_name: "Equipo de prueba".into(),
            created_at: 0,
        },
        KdfParams::RECOMMENDED,
    )?;
    fs::write(dir.join("vault.device-secret.dev"), secret)?;
    if let Some(path) = env::args_os().nth(2) {
        load_corpus(&vault, serde_json::from_slice(&fs::read(path)?)?)?;
        return Ok(());
    }
    let sessions: &[(&str, &[(u64, &str)])] = &[
        (
            "Taller del barrio",
            &[
                (8_000, "Traje el papel para las tapas."),
                (131_100, "El diseño del señalador lleva un pingüino."),
                (
                    131_700,
                    "Guardé los sellos. La brújula amarilla quedó en el cajón del taller.",
                ),
            ],
        ),
        (
            "Salida al museo",
            &[
                (36_000, "Conviene llevar una brújula para el sendero."),
                (105_000, "La estación cierra al mediodía."),
            ],
        ),
        (
            "Huerta de otoño",
            &[
                (304_000, "La cosecha de zapallos pasó al sábado."),
                (363_000, "Plantamos caña junto al árbol."),
            ],
        ),
    ];
    for &(title, lines) in sessions {
        let id = vault.create_meeting(title, "es", &[])?.id;
        vault.start_meeting(&id)?;
        for &(start_ms, text) in lines {
            vault.append_transcript(
                &id,
                &[RawSegment {
                    start_ms,
                    end_ms: start_ms + 500,
                    speaker: None,
                    text: text.into(),
                }],
            )?;
        }
        if title == "Taller del barrio" {
            vault.edit_speakers(
                &id,
                0,
                SpeakerEdit::Turns {
                    seq: 2,
                    turns: vec![
                        Turn {
                            at: 0,
                            voice: Some("Voz 1".into()),
                        },
                        Turn {
                            at: "Guardé los sellos. ".chars().count(),
                            voice: Some("Voz 2".into()),
                        },
                    ],
                },
            )?;
        }
        vault.end_meeting(&id)?;
    }
    Ok(())
}
