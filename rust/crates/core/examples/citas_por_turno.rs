//! Notas de prueba con una atribución deliberadamente equivocada y marcas antiguas.
use escriba_core::{
    crypto::{KdfParams, random_array},
    model::{NoteCitation, Profile, RawSegment},
    speakers::{SpeakerEdit, Turn},
    vault::Vault,
};
use std::{fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Indicá una carpeta nueva")?,
    );
    fs::create_dir_all(&dir)?;
    let secret = random_array::<32>()?;
    let (vault, _) = Vault::create(
        &dir.join("vault.db"),
        "ensayo de las citas",
        &secret,
        Profile {
            display_name: "Equipo de prueba".into(),
            created_at: 0,
        },
        KdfParams::RECOMMENDED,
    )?;
    fs::write(dir.join("vault.device-secret.dev"), secret)?;
    let id = vault.create_meeting("Agenda del taller", "es", &[])?.id;
    let first = "📅 El turno del jueves está confirmado. ";
    let second = "Cambio de plan. El turno del jueves se canceló.";
    let split = first.chars().count();
    vault.start_meeting(&id)?;
    vault.append_transcript(
        &id,
        &[
            RawSegment {
                start_ms: 1_250,
                end_ms: 4_000,
                speaker: Some("Voz 1".into()),
                text: "Revisemos la agenda.".into(),
            },
            RawSegment {
                start_ms: 37_700,
                end_ms: 43_000,
                speaker: Some("Voz 1".into()),
                text: format!("{first}{second}"),
            },
        ],
    )?;
    vault.end_meeting(&id)?;
    let names = [
        ("Voz 1".into(), "Clara".into()),
        ("Voz 2".into(), "Diego".into()),
    ]
    .into();
    let notes = vault.edit_speakers(&id, 0, SpeakerEdit::Names { names, assignments: Default::default() })?;
    vault.edit_speakers(
        &id,
        notes.revision,
        SpeakerEdit::Turns {
            seq: 1,
            turns: vec![
                Turn {
                    at: 0,
                    voice: Some("Voz 1".into()),
                },
                Turn {
                    at: split,
                    voice: Some("Voz 2".into()),
                },
            ],
        },
    )?;

    let text = "**Agenda**\n- 📅 El turno del jueves se canceló [00:37].\n- Mensaje posterior **[00:37]**.";
    let marks: Vec<_> = text
        .match_indices("[00:37]")
        .map(|(byte, _)| text[..byte].encode_utf16().count())
        .collect();
    let source = |offset, at, passage: &str| NoteCitation {
        offset,
        meeting_id: id,
        seq: 1,
        at,
        start_ms: 37_700,
        passage: passage.into(),
    };
    vault.save_summary_with_citations(
        &id,
        "general",
        text,
        "ensayo",
        Some(vec![
            source(marks[0], 0, first),
            source(marks[1], split, second),
        ]),
    )?;
    vault.save_summary(
        &id,
        "general",
        "Nota antigua [00:01], [00:02], [00:37], [59:59].",
        "ensayo",
    )?;

    // Simula una nota recibida con metadatos que no corresponden a la copia local.
    let damaged = "Otra sesión [00:37], segmento ausente [00:37], pasaje cambiado [00:37], hora suelta [00:01].";
    let mut bad: Vec<_> = damaged
        .match_indices("[00:37]")
        .map(|(i, _)| source(damaged[..i].encode_utf16().count(), split, second))
        .collect();
    bad[0].meeting_id = uuid::Uuid::new_v4();
    bad[1].seq = 100;
    bad[2].passage = "El jueves se mantuvo.".into();
    vault.save_summary_with_citations(&id, "general", damaged, "ensayo", Some(bad))?;
    Ok(())
}
