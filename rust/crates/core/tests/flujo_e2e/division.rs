use super::*;

#[test]
fn dividir_con_dos_bovedas_fallo_parcial_y_entrega_desordenada() {
    use escriba_core::division::LONG_PAUSE_MS;
    use escriba_core::speakers::{SpeakerEdit, Turn};
    use rusqlite::Connection;
    let owner = new_vault("Farid");
    let guest = new_vault("Luz");
    let outsider = new_vault("Otra bóveda");
    let (recipient, author) = pair(&owner, &guest);
    let id = owner
        .create_meeting("Taller", "es", &[recipient.id])
        .unwrap()
        .id;
    let fragment = |s, text: &str| RawSegment {
        start_ms: s,
        end_ms: s + 1000,
        text: text.into(),
        speaker: Some("Voz 1".into()),
    };
    owner.start_meeting(&id).unwrap();
    owner
        .append_transcript(&id, &[fragment(0, "Uno"), fragment(1000, "Dos")])
        .unwrap();
    let yesterday = escriba_core::now_ms() - 86_400_000;
    owner
        .finish_recording_at(&id, false, vec![], yesterday)
        .unwrap();
    let resumed = owner.start_meeting(&id).unwrap().division.resumes[&2].resumed_at;
    owner
        .append_transcript(
            &id,
            &[
                fragment(2000, "Tres"),
                fragment(3000, "Cuatro"),
                fragment(4000, "Cinco"),
            ],
        )
        .unwrap();
    owner.end_meeting(&id).unwrap();
    let original = owner.segments(&id).unwrap();
    let m = owner.meeting(&id).unwrap();
    assert!(m.division.pause_ms(&original[1], &original[2]) >= LONG_PAUSE_MS);
    assert_eq!(m.division.pause_ms(&original[2], &original[3]), 0);
    assert!(owner.dismiss_split(&id, 1).is_err());
    owner.dismiss_split(&id, 2).unwrap();
    let pending = owner.outbox().unwrap();
    // La otra bóveda conoce los turnos excepto el último lote de texto.
    let mut delayed = None;
    for item in pending {
        use escriba_core::protocol::{Body, open};
        if matches!(open(guest.identity(), &item.envelope).unwrap().1.body, Body::Segments { ref segments, .. } if segments[0].seq == 2)
        {
            delayed = Some(item.envelope);
        } else {
            guest.process_incoming(&item.envelope).unwrap();
        }
        owner.outbox_done(&item.id).unwrap();
    }
    let edit = |v: &UnlockedVault, name: &str| {
        v.edit_speakers(
            &id,
            0,
            SpeakerEdit::Names {
                names: [("Voz 1".into(), name.into())].into(),
                assignments: vec![],
            },
        )
        .unwrap();
        v.edit_speakers(
            &id,
            1,
            SpeakerEdit::Turns {
                seq: 2,
                turns: vec![
                    Turn {
                        at: 0,
                        voice: Some("Voz 1".into()),
                    },
                    Turn { at: 2, voice: None },
                ],
            },
        )
        .unwrap();
    };
    edit(&owner, "Nombre de Farid");
    let note = guest
        .save_summary(&id, "general", "Nota privada de Luz", "local")
        .unwrap();
    let private = owner
        .save_summary(&id, "general", "Nota privada de Farid", "local")
        .unwrap();
    owner
        .add_chat_turn(&id, "Pregunta privada", "Respuesta privada")
        .unwrap();
    assert!(guest.split_meeting(&id, 1).is_err());
    for invalid in [0, 5, u32::MAX] {
        assert!(owner.split_meeting(&id, invalid).is_err());
    }

    // Esta prueba aísla la entrega y rollback de MeetingSplit; drenamos los SpeakersUpdate previos.
    for item in owner.outbox().unwrap() {
        owner.outbox_done(&item.id).unwrap();
    }
    assert!(owner.outbox().unwrap().is_empty());

    let inject = |v: &UnlockedVault| {
        Connection::open(v.path()).unwrap().execute_batch(
        "CREATE TRIGGER fail_cut BEFORE DELETE ON segments BEGIN SELECT RAISE(ABORT,'fallo inyectado'); END;").unwrap()
    };
    let recover = |v: &UnlockedVault| {
        Connection::open(v.path())
            .unwrap()
            .execute_batch("DROP TRIGGER fail_cut")
            .unwrap()
    };
    inject(&owner);
    assert!(matches!(owner.split_meeting(&id, 2), Err(Error::Db(_))));
    assert_eq!(owner.segments(&id).unwrap(), original);
    assert_eq!(owner.meetings().unwrap().len(), 1);
    assert!(owner.outbox().unwrap().is_empty());
    recover(&owner);
    // También falla la última escritura, después de preparar las dos sesiones.
    Connection::open(owner.path())
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_cut BEFORE INSERT ON records WHEN NEW.kind='outbox'
         BEGIN SELECT RAISE(ABORT,'envío pendiente sin espacio'); END;",
        )
        .unwrap();
    assert!(matches!(owner.split_meeting(&id, 2), Err(Error::Db(_))));
    assert_eq!(owner.meetings().unwrap().len(), 1);
    assert_eq!(owner.segments(&id).unwrap(), original);
    assert!(owner.outbox().unwrap().is_empty());
    recover(&owner);
    let child = owner.split_meeting(&id, 2).unwrap();
    assert_eq!(owner.split_meeting(&id, 2).unwrap(), child);
    let items = owner.outbox().unwrap();
    assert_eq!(items.len(), 1);
    let split = &items[0].envelope;
    assert!(outsider.process_incoming(split).is_err());
    assert!(guest.process_incoming(split).unwrap_err().is_transient());
    assert_eq!(guest.meetings().unwrap().len(), 1);
    let delayed = delayed.unwrap();
    guest.process_incoming(&delayed).unwrap();
    edit(&guest, "Nombre de Luz");
    for item in guest.outbox().unwrap() {
        guest.outbox_done(&item.id).unwrap();
    }
    inject(&guest);
    assert!(matches!(guest.process_incoming(split), Err(Error::Db(_))));
    assert_eq!(guest.meetings().unwrap().len(), 1);
    assert_eq!(guest.segments(&id).unwrap(), original);
    recover(&guest);
    guest.process_incoming(split).unwrap();
    assert!(matches!(guest.process_incoming(split), Err(Error::Replay)));
    assert_eq!(owner.meeting(&child).unwrap().shared_with, [recipient.id]);
    assert_eq!(guest.meeting(&child).unwrap().shared_with, [author.id]);
    for (v, name, private_id) in [
        (&owner, "Nombre de Farid", private.id),
        (&guest, "Nombre de Luz", note.id),
    ] {
        assert_eq!(v.meetings().unwrap().len(), 2);
        assert_eq!(v.verify_transcript(&id).unwrap(), 2);
        assert_eq!(v.verify_transcript(&child).unwrap(), 3);
        assert_eq!(v.meeting(&id).unwrap().ended_at, Some(yesterday));
        assert_eq!(v.meeting(&child).unwrap().started_at, Some(resumed));
        assert_eq!(v.segments(&id).unwrap(), original[..2]);
        for (old, shifted) in original[2..].iter().zip(v.segments(&child).unwrap()) {
            assert_eq!(
                (&old.sig, old.author, old.seq, &old.speaker, &old.text),
                (
                    &shifted.sig,
                    shifted.author,
                    shifted.seq,
                    &shifted.speaker,
                    &shifted.text
                )
            );
            assert_eq!(
                (old.start_ms - 2000, old.end_ms - 2000),
                (shifted.start_ms, shifted.end_ms)
            );
        }
        assert_eq!(v.speaker_notes(&child).unwrap().names["Voz 1"], name);
        assert!(v.speaker_notes(&id).unwrap().turns.is_empty());
        assert_eq!(v.speaker_notes(&child).unwrap().turns[&2].len(), 2);
        assert_eq!(v.summaries(&id).unwrap()[0].id, private_id);
        assert!(v.summaries(&child).unwrap().is_empty() && v.chat(&child).unwrap().is_empty());
    }
    assert!(guest.chat(&id).unwrap().is_empty());
    let receipts = guest.outbox().unwrap();
    assert_eq!(receipts.len(), 1);
    let (_, receipt) = escriba_core::protocol::open(owner.identity(), &receipts[0].envelope).unwrap();
    assert!(matches!(receipt.body, escriba_core::protocol::Body::MeetingSplitApplied { child: id } if id == child));
    owner.outbox_done(&items[0].id).unwrap();
    // Incluso después de podar la tabla de sobres vistos, el historial protege el corte.
    guest.prune_seen(i64::MAX).unwrap();
    guest.process_incoming(&delayed).unwrap();
    guest.process_incoming(split).unwrap();
    assert_eq!(guest.verify_transcript(&id).unwrap(), 2);
    let fresh = owner
        .append_transcript(&id, &[fragment(2000, "Otro día")])
        .unwrap();
    assert_eq!(fresh[0].seq, 5);
    let nested = owner.split_meeting(&child, 3).unwrap();
    deliver(&owner, &guest);
    assert_eq!(guest.verify_transcript(&nested).unwrap(), 2);
    assert_eq!(guest.verify_transcript(&child).unwrap(), 1);
    assert_eq!(guest.segments(&nested).unwrap()[0].sig, original[3].sig);
    assert_eq!(
        guest.segments(&id).unwrap().last().unwrap().text,
        "Otro día"
    );
    assert!(outsider.meetings().unwrap().is_empty());
}

#[test]
fn un_corte_antes_de_la_sesion_reconstruye_el_estado_y_respeta_el_borrado_local() {
    let a = new_vault("Primera");
    let b = new_vault("Segunda");
    let (destination, _) = pair(&a, &b);
    let id = a
        .create_meeting("Borrador", "es", &[destination.id])
        .unwrap()
        .id;
    a.start_meeting(&id).unwrap();
    a.rename_meeting(&id, "Jornada").unwrap();
    let piece = |s| RawSegment {
        start_ms: s,
        end_ms: s + 100,
        text: "Texto".into(),
        speaker: None,
    };
    a.append_transcript(&id, &[piece(100), piece(2000)])
        .unwrap();
    a.end_meeting(&id).unwrap();
    let child = a.split_meeting(&id, 1).unwrap();
    let mut messages = a.outbox().unwrap();
    let split = messages.pop().unwrap();
    assert!(matches!(
        b.process_incoming(&split.envelope),
        Err(Error::SplitPending)
    ));
    let share = messages.remove(0);
    b.process_incoming(&share.envelope).unwrap();
    // El corte se aplica antes de los tres cambios de metadatos que lo precedían.
    let text = messages.remove(2);
    b.process_incoming(&text.envelope).unwrap();
    b.process_incoming(&split.envelope).unwrap();
    for item in messages.iter().rev() {
        b.process_incoming(&item.envelope).unwrap();
    }
    let left = b.meeting(&id).unwrap();
    assert_eq!(left.title, "Jornada");
    assert_eq!(left.status, MeetingStatus::Ended);
    assert_eq!(left.started_at, a.meeting(&id).unwrap().started_at);
    assert_eq!(left.ended_at, None);
    b.delete_meeting(&id).unwrap();
    assert_eq!(b.verify_transcript(&child).unwrap(), 1);
    b.prune_seen(i64::MAX).unwrap();
    assert!(matches!(
        b.process_incoming(&split.envelope),
        Ok(Incoming::DeliveryConfirmed)
    ));
    assert_eq!(b.meetings().unwrap().len(), 1);
}
