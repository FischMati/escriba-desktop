//! Bóvedas descartables para el recorrido de interfaz. Usar dos carpetas nuevas.
use escriba_core::{
    crypto::{KdfParams, random_array},
    invite::InviteSecrets,
    model::{NoteCitation, Profile, RawSegment},
    now_ms,
    vault::{UnlockedVault, Vault},
};
use std::{error::Error, fs, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn vault(dir: &Path, name: &str) -> Result<UnlockedVault> {
    let key = random_array::<32>()?;
    let (vault, _) = Vault::create(
        &dir.join("vault.db"),
        "dos charlas ficticias",
        &key,
        Profile {
            display_name: name.into(),
            created_at: now_ms(),
        },
        KdfParams::INSECURE_FOR_TESTS,
    )?;
    fs::write(dir.join("vault.device-secret.dev"), key)?;
    Ok(vault)
}

fn deliver(a: &UnlockedVault, b: &UnlockedVault) -> Result<()> {
    for item in a.outbox()? {
        b.process_incoming(&item.envelope)?;
        a.outbox_done(&item.id)?;
    }
    Ok(())
}

fn fragment(text: &str, start_ms: u64) -> RawSegment {
    RawSegment {
        start_ms,
        end_ms: start_ms + 1000,
        text: text.into(),
        speaker: Some("Voz 1".into()),
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let [_, a, b, relay] = &args[..] else {
        return Err("Indicá dos carpetas nuevas y el relay local".into());
    };
    let owner = vault(Path::new(a), "Farid de prueba")?;
    let guest = vault(Path::new(b), "Luz de prueba")?;
    let invite = owner.create_invite(relay, None)?;
    let secrets = InviteSecrets::from_code(&invite.display_code)?;
    guest.accept_offer(&secrets, &secrets.open_offer(&invite.sealed_offer)?, relay)?;
    deliver(&guest, &owner)?;
    deliver(&owner, &guest)?;
    let contact = owner.contacts()?[0].id;
    // Datos que ya llegaron a ambos equipos antes de perder la conexión.
    for title in ["Taller del lunes", "Archivo del jueves"] {
        let id = owner.create_meeting(title, "es", &[contact])?.id;
        owner.start_meeting(&id)?;
        owner.append_transcript(
            &id,
            &[
                fragment("Acordamos reparar el telón.", 0),
                fragment("Faltan dos costuras.", 1000),
            ],
        )?;
        owner.finish_recording_at(&id, false, vec![], now_ms() - 86_400_000)?;
        if title == "Archivo del jueves" {
            owner.start_meeting(&id)?;
            owner.append_transcript(
                &id,
                &[
                    fragment("El jueves ensayamos la apertura.", 2000),
                    fragment("Traemos la partitura.", 3000),
                ],
            )?;
            owner.end_meeting(&id)?;
            owner.save_summary_with_citations(
                &id,
                "general",
                "Ensayo [00:02].",
                "ficticio",
                Some(vec![NoteCitation {
                    offset: 7,
                    meeting_id: id,
                    seq: 2,
                    at: 0,
                    start_ms: 2000,
                    passage: "El jueves ensayamos la apertura.".into(),
                }]),
            )?;
        }
        deliver(&owner, &guest)?;
        guest.save_summary(&id, "general", "Apunte privado de Luz.", "ficticio")?;
    }
    guest.save_settings(&serde_json::json!({ "relayUrl": relay, "syncEnabled": false }))?;
    Ok(())
}
