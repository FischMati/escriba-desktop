//! Bóveda ficticia para la prueba de la UI. Vault::create exige una ruta nueva.
use escriba_core::{
    crypto::{KdfParams, random_array},
    model::{Profile, RawSegment},
    speakers::{SpeakerEdit, Turn},
    vault::Vault,
};
use std::{fs, path::PathBuf};

fn turn(start_ms: u64, speaker: &str, text: impl Into<String>) -> RawSegment {
    RawSegment {
        start_ms,
        end_ms: start_ms + 5000,
        speaker: Some(speaker.into()),
        text: text.into(),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Indicá una carpeta de prueba")?,
    );
    fs::create_dir_all(&dir)?;
    let secret = random_array::<32>()?;
    let (vault, _) = Vault::create(
        &dir.join("vault.db"),
        "ensayo del archivo municipal",
        &secret,
        Profile {
            display_name: "Equipo de prueba".into(),
            created_at: 0,
        },
        KdfParams::RECOMMENDED,
    )?;
    fs::write(dir.join("vault.device-secret.dev"), secret)?;

    let short = vault.create_meeting("Etiquetas del archivo", "es", &[])?;
    vault.start_meeting(&short.id)?;
    vault.append_transcript(
        &short.id,
        &[
            turn(
                0,
                "Voz 1",
                "¿Qué hacemos con los sobres de las fotografías?",
            ),
            turn(
                9000,
                "Voz 2",
                "Acordamos usar etiquetas verdes para identificar las fotografías antiguas.",
            ),
        ],
    )?;
    vault.end_meeting(&short.id)?;

    let long = vault.create_meeting("Entrega del catálogo", "es", &[])?;
    vault.start_meeting(&long.id)?;
    let mut turns = vec![turn(
        0,
        "Voz 1",
        "Propongo el miércoles para entregar el catálogo al museo. Es tentativo hasta que nos den la fecha.",
    )];
    for n in 1..=600 {
        turns.push(turn(n * 12_000, "Voz 1", format!(
            "Revisé la ficha {n} del archivo de fotografías. La copia está en el sobre de papel, junto a la hoja de inventario. Comprobé que el rótulo se lee y que coincide con la descripción. En el reverso está anotado el lugar. Pasemos a la ficha siguiente."
        )));
    }
    turns.push(turn(7_212_000, "Voz 1", "Ya tengo la respuesta del museo. Confirmo la entrega del catálogo para el jueves. Yo me encargo de llevarlo."));
    let confirmation = turns.len() - 1;
    turns.push(turn(7_220_000, "Voz 1", "Gracias, Clara. Voy a avisarle al museo."));
    let signed = vault.append_transcript(&long.id, &turns)?;
    vault.end_meeting(&long.id)?;
    let names = [
        ("Voz 1".into(), "Diego".into()),
        ("Voz 2".into(), "Clara".into()),
    ]
    .into();
    let notes = vault.edit_speakers(&long.id, 0, SpeakerEdit::Names { names, assignments: Default::default() })?;
    vault.edit_speakers(
        &long.id,
        notes.revision,
        SpeakerEdit::Turns {
            seq: signed[confirmation].seq,
            turns: vec![Turn {
                at: 0,
                voice: Some("Voz 2".into()),
            }],
        },
    )?;
    Ok(())
}
