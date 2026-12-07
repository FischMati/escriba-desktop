use super::*;
use escriba_core::{
    division::{RequestStatus, SplitRequest},
    protocol::{self, Body, Message},
};
use uuid::Uuid;

fn shared(owner: &UnlockedVault, guest: &UnlockedVault) -> Uuid {
    let (contact, _) = pair(owner, guest);
    let id = owner
        .create_meeting("Ensayo", "es", &[contact.id])
        .unwrap()
        .id;
    let rows: Vec<_> = ["Uno", "Dos", "Tres", "Cuatro"]
        .iter()
        .enumerate()
        .map(|(i, text)| RawSegment {
            start_ms: i as u64 * 1000,
            end_ms: i as u64 * 1000 + 800,
            speaker: None,
            text: (*text).into(),
        })
        .collect();
    owner.start_meeting(&id).unwrap();
    owner.append_transcript(&id, &rows).unwrap();
    owner.end_meeting(&id).unwrap();
    deliver(owner, guest);
    id
}

fn send(from: &UnlockedVault, to: &UnlockedVault, body: Body) -> Incoming {
    let envelope =
        protocol::seal(from.identity(), to.identity().public(), &Message::new(body)).unwrap();
    to.process_incoming(&envelope).unwrap()
}

fn request(guest: &UnlockedVault, owner: &UnlockedVault, id: Uuid, first: u32) -> SplitRequest {
    guest.request_meeting_split(&id, first).unwrap();
    let items = guest.outbox().unwrap();
    assert_eq!(items.len(), 1);
    let Body::RequestMeetingSplit { request } =
        protocol::open(owner.identity(), &items[0].envelope)
            .unwrap()
            .1
            .body
    else {
        panic!("faltó la solicitud")
    };
    request
}

fn reopen(v: UnlockedVault) -> UnlockedVault {
    let path = v.path().to_owned();
    drop(v);
    Vault::unlock(&path, "una contraseña larga", &[7; 32]).unwrap()
}

#[test]
fn reintento_tras_actualizar_y_reabrir_certifica_el_mismo_limite_con_la_toma_nueva() {
    let owner = new_vault("Farid ficticio");
    let guest = new_vault("Matías ficticio");
    let id = shared(&owner, &guest);
    for seq in [0, 4, u32::MAX] {
        assert!(guest.request_meeting_split(&id, seq).is_err());
    }
    let r = request(&guest, &owner, id, 2);
    guest.request_meeting_split(&id, 2).unwrap();
    assert!(guest.request_meeting_split(&id, 3).is_err());
    assert_eq!(guest.outbox().unwrap().len(), 1);
    // El primer sobre ya salió hacia una versión que desconocía el pedido.
    for item in guest.sync_outbox().unwrap() {
        guest.outbox_done(&item.id).unwrap();
    }
    let guest = reopen(guest);
    assert_eq!(
        guest.split_request_view(&id).unwrap().unwrap().status,
        RequestStatus::Queued
    );

    let owner = reopen(owner);
    let upgrade = owner.sync_outbox().unwrap();
    assert_eq!(upgrade.len(), 1);
    guest.process_incoming(&upgrade[0].envelope).unwrap();
    owner.outbox_done(&upgrade[0].id).unwrap();
    let retry = guest.sync_outbox().unwrap();
    assert_eq!(retry.len(), 1);
    let Body::RequestMeetingSplit { request: retried } =
        protocol::open(owner.identity(), &retry[0].envelope)
            .unwrap()
            .1
            .body
    else {
        panic!()
    };
    assert_eq!(retried.id, r.id);
    assert!(matches!(
        owner.process_incoming_with_capture_state(&retry[0].envelope, true),
        Err(Error::SplitPending)
    ));
    owner.rename_meeting(&id, "Ensayo renombrado").unwrap();
    owner.start_meeting(&id).unwrap();
    deliver(&guest, &owner);
    deliver(&owner, &guest);
    assert_eq!(
        guest.split_request_view(&id).unwrap().unwrap().status,
        RequestStatus::Recording
    );
    assert!(owner.apply_waiting_split_requests().unwrap().is_empty());
    assert_eq!(owner.meeting(&id).unwrap().status, MeetingStatus::Recording);
    owner
        .append_transcript(
            &id,
            &[RawSegment {
                start_ms: 4000,
                end_ms: 4900,
                text: "Cinco".into(),
                speaker: None,
            }],
        )
        .unwrap();
    owner.end_meeting(&id).unwrap();
    let owner = reopen(owner);
    // El rollback también conserva el pedido ya recibido si falla el certificado saliente.
    let db = rusqlite::Connection::open(owner.path()).unwrap();
    db.execute_batch("CREATE TRIGGER fallo BEFORE INSERT ON records WHEN NEW.kind='pending-meeting-split' BEGIN SELECT RAISE(ABORT,'sin espacio'); END;").unwrap();
    assert!(matches!(
        owner.apply_waiting_split_requests(),
        Err(Error::Db(_))
    ));
    assert_eq!(owner.meetings().unwrap().len(), 1);
    db.execute_batch("DROP TRIGGER fallo").unwrap();
    assert_eq!(owner.apply_waiting_split_requests().unwrap(), [id]);
    let child = owner.meeting(&id).unwrap().division.cuts[0].child;
    assert_eq!(owner.split_meeting(&id, 2).unwrap(), child);
    send(&guest, &owner, Body::RequestMeetingSplit { request: r });
    assert!(owner.apply_waiting_split_requests().unwrap().is_empty());
    deliver(&owner, &guest);
    deliver(&guest, &owner);
    assert!(guest.split_request_view(&id).unwrap().is_none());
    guest.request_meeting_split(&id, 2).unwrap();
    assert!(guest.outbox().unwrap().is_empty());
    for v in [&owner, &guest] {
        assert_eq!(v.meetings().unwrap().len(), 2);
        assert_eq!(v.meeting(&id).unwrap().title, "Ensayo renombrado");
        assert_eq!(v.meeting(&id).unwrap().division.cuts[0].child, child);
        assert_eq!(v.verify_transcript(&id).unwrap(), 2);
        assert_eq!(v.verify_transcript(&child).unwrap(), 3);
        assert_eq!(v.segments(&child).unwrap()[2].text, "Cinco");
    }
}

#[test]
fn cortes_locales_adelantados_y_respuestas_desordenadas_no_duplican() {
    for owner_first in [2, 3] {
        let owner = new_vault("Ficticio A");
        let guest = new_vault("Ficticio B");
        let id = shared(&owner, &guest);
        let r = request(&guest, &owner, id, 2);
        let child = owner.split_meeting(&id, owner_first).unwrap();
        deliver(&guest, &owner);
        deliver(&owner, &guest);
        // Una respuesta antigua no puede reabrir una solicitud resuelta.
        send(
            &owner,
            &guest,
            Body::SplitRequestStatus {
                source: id,
                request_id: r.id,
                status: RequestStatus::Recording,
            },
        );
        assert_eq!(owner.meetings().unwrap().len(), 2);
        assert_eq!(guest.meetings().unwrap().len(), 2);
        assert_eq!(guest.meeting(&id).unwrap().division.cuts[0].child, child);
        let state = guest.split_request_view(&id).unwrap();
        if owner_first == 2 {
            assert!(state.is_none());
        } else {
            assert_eq!(state.unwrap().status, RequestStatus::Unavailable);
            guest.request_meeting_split(&id, 1).unwrap();
            send(
                &owner,
                &guest,
                Body::SplitRequestStatus {
                    source: id,
                    request_id: r.id,
                    status: RequestStatus::Unavailable,
                },
            );
            assert_eq!(
                guest.split_request_view(&id).unwrap().unwrap().status,
                RequestStatus::Queued
            );
            deliver(&guest, &owner);
            deliver(&owner, &guest);
            assert!(guest.split_request_view(&id).unwrap().is_none());
        }
    }
}

#[test]
fn solo_el_participante_puede_solicitar_su_limite_y_solo_el_autor_puede_responder() {
    let owner = new_vault("Farid ficticio");
    let guest = new_vault("Matías ficticio");
    let other = new_vault("Contacto de prueba");
    let id = shared(&owner, &guest);
    pair(&owner, &other);
    pair(&guest, &other);
    let r = request(&guest, &owner, id, 2);
    send(
        &other,
        &owner,
        Body::RequestMeetingSplit { request: r.clone() },
    );
    deliver(&owner, &other);
    assert_eq!(other.meetings().unwrap().len(), 0);
    assert_eq!(owner.meetings().unwrap().len(), 1);
    send(
        &other,
        &guest,
        Body::SplitRequestStatus {
            source: id,
            request_id: r.id,
            status: RequestStatus::Unavailable,
        },
    );
    assert_eq!(
        guest.split_request_view(&id).unwrap().unwrap().status,
        RequestStatus::Queued
    );
    for left in [true, false] {
        let mut changed = r.clone();
        if left {
            changed.left_signature[0] ^= 1;
        } else {
            changed.right_signature[0] ^= 1;
        }
        send(
            &guest,
            &owner,
            Body::RequestMeetingSplit { request: changed },
        );
        let reply = owner.outbox().unwrap().pop().unwrap();
        assert!(matches!(
            protocol::open(guest.identity(), &reply.envelope)
                .unwrap()
                .1
                .body,
            Body::SplitRequestStatus {
                status: RequestStatus::Unavailable,
                ..
            }
        ));
        owner.outbox_done(&reply.id).unwrap();
        assert_eq!(owner.meetings().unwrap().len(), 1);
    }
    owner.start_meeting(&id).unwrap();
    deliver(&guest, &owner);
    let recipient = owner.meeting(&id).unwrap().shared_with[0];
    owner.delete_contact(&recipient).unwrap();
    owner.end_meeting(&id).unwrap();
    assert!(owner.apply_waiting_split_requests().unwrap().is_empty());
    assert_eq!(owner.meetings().unwrap().len(), 1);
    guest.delete_meeting(&id).unwrap();
    assert!(guest.split_request_view(&id).unwrap().is_none());
}

#[test]
fn fallo_al_guardar_solicitud_o_acuse_se_puede_reintentar_sin_perder_el_estado() {
    let owner = new_vault("Autor de prueba");
    let guest = new_vault("Destinatario de prueba");
    let id = shared(&owner, &guest);
    let db = rusqlite::Connection::open(guest.path()).unwrap();
    db.execute_batch("CREATE TRIGGER fallo BEFORE INSERT ON records WHEN NEW.kind='outgoing-split-request' BEGIN SELECT RAISE(ABORT,'sin espacio'); END;").unwrap();
    assert!(matches!(
        guest.request_meeting_split(&id, 2),
        Err(Error::Db(_))
    ));
    assert!(guest.split_request_view(&id).unwrap().is_none());
    assert!(guest.outbox().unwrap().is_empty());
    db.execute_batch("DROP TRIGGER fallo").unwrap();

    guest.request_meeting_split(&id, 2).unwrap();
    deliver(&guest, &owner);
    let item = owner.outbox().unwrap().pop().unwrap();
    db.execute_batch("CREATE TRIGGER fallo BEFORE INSERT ON records WHEN NEW.kind='outbox' BEGIN SELECT RAISE(ABORT,'sin espacio'); END;").unwrap();
    assert!(matches!(
        guest.process_incoming(&item.envelope),
        Err(Error::Db(_))
    ));
    assert_eq!(
        guest.split_request_view(&id).unwrap().unwrap().status,
        RequestStatus::Queued
    );
    assert_eq!(guest.meetings().unwrap().len(), 1);
    assert_eq!(guest.verify_transcript(&id).unwrap(), 4);
    db.execute_batch("DROP TRIGGER fallo").unwrap();
    guest.process_incoming(&item.envelope).unwrap();
    deliver(&guest, &owner);
    assert!(guest.split_request_view(&id).unwrap().is_none());
    assert_eq!(
        owner.meeting(&id).unwrap().division.cuts[0].child,
        guest.meeting(&id).unwrap().division.cuts[0].child
    );
}
