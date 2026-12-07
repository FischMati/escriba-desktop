use super::*;
use rusqlite::{Connection, params};
use uuid::Uuid;

fn signal(frames: usize) -> Vec<u8> {
    (0..frames)
        .flat_map(|i| ((i as u16).wrapping_mul(31)).to_le_bytes())
        .collect()
}

fn times(v: &UnlockedVault, id: &Uuid) -> Vec<(f64, f64)> {
    v.meeting_audio_info(id)
        .unwrap()
        .clips
        .iter()
        .map(|c| (c.start_ms, c.end_ms))
        .collect()
}

fn pcm(v: &UnlockedVault, id: &Uuid, index: u32) -> Vec<u8> {
    let wav = v.meeting_audio_wav(id, index).unwrap();
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[8..16], b"WAVEfmt ");
    assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
    assert_eq!(&wav[24..28], &16_000u32.to_le_bytes());
    assert_eq!(&wav[32..40], b"\x02\0\x10\0data");
    assert_eq!(&wav[40..44], &((wav.len() - 44) as u32).to_le_bytes());
    assert_eq!(&wav[4..8], &((wav.len() - 8) as u32).to_le_bytes());
    wav[44..].to_vec()
}

#[test]
fn las_muestras_se_mueven_una_sola_vez_aunque_el_corte_lo_pida_el_contacto() {
    let owner = new_vault("Grabador ficticio");
    let guest = new_vault("Contacto ficticio");
    let (contact, _) = pair(&owner, &guest);
    let id = owner
        .create_meeting("Prueba", "es", &[contact.id])
        .unwrap()
        .id;
    owner.start_meeting(&id).unwrap();
    let rows: Vec<_> = [0, 2001, 4000, 7000]
        .into_iter()
        .map(|ms| RawSegment {
            start_ms: ms,
            end_ms: ms + 500,
            text: "Voz de prueba".into(),
            speaker: None,
        })
        .collect();
    owner.append_transcript(&id, &rows).unwrap();
    deliver(&owner, &guest);
    let first = signal(16 * 2500);
    let tail = signal(16 * 3500);
    owner.append_audio(&id, 16 * 1000, &first).unwrap();
    owner.append_audio(&id, 16 * 6000, &tail).unwrap();
    assert!(owner.outbox().unwrap().is_empty());
    assert!(guest.append_audio(&id, 0, &first).is_err());
    assert!(guest.meeting_audio_wav(&id, 0).is_err());
    owner.end_meeting(&id).unwrap();
    deliver(&owner, &guest);
    let path = owner.path().to_owned();
    drop(owner);
    assert!(Vault::unlock(&path, "clave incorrecta", &[7; 32]).is_err());
    let owner = Vault::unlock(&path, "una contraseña larga", &[7; 32]).unwrap();
    assert_eq!(times(&owner, &id), [(1000., 3500.), (6000., 9500.)]);
    assert_eq!(owner.last_audio_end_ms(&id).unwrap(), 9500);
    assert!(
        !std::fs::read(&path)
            .unwrap()
            .windows(128)
            .any(|w| w == &first[32..160])
    );
    assert_eq!(pcm(&owner, &id, 0), first);
    assert!(owner.meeting_audio_wav(&id, 2).is_err());

    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER fail_after_audio BEFORE DELETE ON segments BEGIN SELECT RAISE(ABORT,'prueba'); END;").unwrap();
    assert!(owner.split_meeting(&id, 1).is_err());
    assert_eq!(pcm(&owner, &id, 0), first);
    assert_eq!(pcm(&owner, &id, 1), tail);
    assert_eq!(owner.meetings().unwrap().len(), 1);
    db.execute_batch("DROP TRIGGER fail_after_audio").unwrap();

    guest.request_meeting_split(&id, 1).unwrap();
    deliver(&guest, &owner);
    deliver(&owner, &guest);
    let child = owner.meeting(&id).unwrap().division.cuts[0].child;
    assert_eq!(guest.meeting(&id).unwrap().division.cuts[0].child, child);
    assert_eq!(owner.split_meeting(&id, 1).unwrap(), child);
    assert!(times(&guest, &id).is_empty() && times(&guest, &child).is_empty());
    let guest_rows: u32 = Connection::open(guest.path())
        .unwrap()
        .query_row("SELECT count(*) FROM audio_clips", [], |r| r.get(0))
        .unwrap();
    assert_eq!(guest_rows, 0);
    assert_eq!(times(&owner, &id), [(1000., 2001.)]);
    assert_eq!(times(&owner, &child), [(0., 1499.), (3999., 7499.)]);
    let split_byte = 1001 * 16 * 2;
    assert_eq!(pcm(&owner, &id, 0), first[..split_byte]);
    assert_eq!(pcm(&owner, &child, 0), first[split_byte..]);
    assert_eq!(pcm(&owner, &child, 1), tail);

    // Segundo corte en un hueco. La hija comienza con dos segundos sin muestras.
    let next = owner.split_meeting(&child, 2).unwrap();
    assert_eq!(times(&owner, &next), [(2000., 5500.)]);
    assert_eq!(times(&owner, &child), [(0., 1499.)]);
    for old in [id, child] {
        owner.delete_meeting(&old).unwrap();
        assert!(owner.meeting_audio_wav(&old, 0).is_err());
        assert_eq!(pcm(&owner, &next, 0), tail);
    }
    owner.delete_meeting(&next).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM audio_clips", [], |r| r
            .get::<_, u32>(0))
            .unwrap(),
        0
    );
}

#[test]
fn el_indice_no_lee_pcm_y_el_cifrado_vincula_sesion_posicion_y_muestras() {
    let v = new_vault("Archivo ficticio");
    let id = v.create_meeting("Prueba", "es", &[]).unwrap().id;
    let samples = signal(641);
    assert!(v.append_audio(&id, 0, &samples).is_err());
    v.start_meeting(&id).unwrap();
    for bad in [&[][..], &[0], &vec![0; 128002]] {
        assert!(v.append_audio(&id, 0, bad).is_err());
    }
    v.append_audio(&id, 0, &samples).unwrap();
    assert!(v.append_audio(&id, 640, &samples).is_err());
    v.append_audio(&id, 641, &samples).unwrap();
    assert_eq!(v.last_audio_end_ms(&id).unwrap(), 81);
    let db = Connection::open(v.path()).unwrap();
    db.execute(
        "UPDATE audio_clips SET body=(SELECT body FROM audio_clips WHERE idx=1) WHERE idx=0",
        [],
    )
    .unwrap();
    assert_eq!(times(&v, &id), [(0., 40.0625), (40.0625, 80.125)]);
    assert!(matches!(v.meeting_audio_wav(&id, 0), Err(Error::Decrypt)));
    db.execute(
        "UPDATE audio_clips SET header=(SELECT header FROM audio_clips WHERE idx=1) WHERE idx=0",
        [],
    )
    .unwrap();
    assert!(matches!(v.meeting_audio_info(&id), Err(Error::Decrypt)));
    let other = v.create_meeting("Otra sesión", "es", &[]).unwrap().id;
    db.execute(
        "INSERT INTO audio_clips SELECT ?1, idx, header, body FROM audio_clips WHERE meeting_id=?2",
        params![other.to_string(), id.to_string()],
    )
    .unwrap();
    assert!(matches!(
        v.meeting_audio_wav(&other, 1),
        Err(Error::Decrypt)
    ));
}

#[test]
fn una_boveda_anterior_se_abre_y_puede_continuar_sin_archivar() {
    let v = new_vault("Compatibilidad ficticia");
    let id = v.create_meeting("Anterior", "es", &[]).unwrap().id;
    let path = v.path().to_owned();
    drop(v);
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TABLE audio_clips")
        .unwrap();
    let v = Vault::unlock(&path, "una contraseña larga", &[7; 32]).unwrap();
    v.start_meeting(&id).unwrap();
    v.append_transcript(
        &id,
        &[RawSegment {
            start_ms: 0,
            end_ms: 1000,
            text: "Texto ficticio".into(),
            speaker: None,
        }],
    )
    .unwrap();
    v.end_meeting(&id).unwrap();
    assert!(times(&v, &id).is_empty());
    assert_eq!(v.last_audio_end_ms(&id).unwrap(), 0);
    assert!(v.meeting_audio_wav(&id, 0).is_err());
}
