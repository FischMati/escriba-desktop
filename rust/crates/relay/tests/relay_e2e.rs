//! Dos bóvedas intercambiando todo a través de un relay real (HTTP en 127.0.0.1).

use escriba_core::{
    crypto::KdfParams,
    invite::InviteSecrets,
    model::*,
    vault::{Incoming, UnlockedVault, Vault},
};
use escriba_relay::{
    client::{ClientError, RelayClient},
    server::{Config, Relay, serve},
};

/// Con ESCRIBA_RELAY_TEST_URL se prueban otras implementaciones (p. ej. relay-cf).
async fn start_relay() -> String {
    if let Ok(url) = std::env::var("ESCRIBA_RELAY_TEST_URL") {
        return url;
    }
    let relay = Relay::open(None, Config::default()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(serve(listener, relay));
    url
}

fn vault(name: &str) -> UnlockedVault {
    let path = std::env::temp_dir()
        .join(format!("escriba-relay-test-{}", uuid::Uuid::new_v4()))
        .join("v.db");
    Vault::create(
        &path,
        "contraseña de prueba",
        &[3u8; 32],
        Profile {
            display_name: name.into(),
            created_at: 0,
        },
        KdfParams::INSECURE_FOR_TESTS,
    )
    .unwrap()
    .0
}

async fn flush(c: &RelayClient, v: &UnlockedVault) {
    for item in v.outbox().unwrap() {
        c.send(&item.relay_url, &item.mailbox, item.envelope.clone()).await.unwrap();
        v.outbox_done(&item.id).unwrap();
    }
}

async fn receive(c: &RelayClient, relay: &str, v: &UnlockedVault) -> Vec<Incoming> {
    let mut out = Vec::new();
    for m in c.fetch(relay, v.identity()).await.unwrap() {
        out.push(v.process_incoming(&m.data).unwrap());
        c.ack(relay, v.identity(), &m.id).await.unwrap();
    }
    out
}

#[tokio::test]
async fn vinculacion_y_sesion_compartida_por_relay() {
    let relay = start_relay().await;
    let c = RelayClient::new();
    c.health(&relay).await.unwrap();
    let doc = vault("Laura Ruiz");
    let pat = vault("Ana");
    // Cada persona activa su buzón al conectarse por primera vez (lectura firmada).
    for v in [&doc, &pat] {
        assert!(c.fetch(&relay, v.identity()).await.unwrap().is_empty());
    }

    // Invitación: la oferta va cifrada al relay
    let inv = doc.create_invite(&relay, None).unwrap();
    assert!(c.put_slot(&relay, &inv.invite_id, inv.sealed_offer.clone(), &inv.delete_token).await.unwrap());
    // Un slot no se puede pisar
    assert!(!c.put_slot(&relay, &inv.invite_id, b"otra".to_vec(), &inv.delete_token).await.unwrap());

    // Ana tipea el código
    let secrets = InviteSecrets::from_code(&inv.display_code).unwrap();
    let sealed = c.get_slot(&relay, &secrets.invite_id).await.unwrap().unwrap();
    let offer = secrets.open_offer(&sealed).unwrap();
    assert_eq!(offer.display_name, "Laura Ruiz");
    pat.accept_offer(&secrets, &offer, &relay).unwrap();
    flush(&c, &pat).await;

    let ev = receive(&c, &relay, &doc).await;
    let Incoming::Paired { contact, invite_id, delete_token } = &ev[0] else { panic!() };
    // Borrar con token incorrecto falla; con el correcto funciona
    assert!(matches!(c.delete_slot(&relay, invite_id, "malo").await, Err(ClientError::Status(403))));
    c.delete_slot(&relay, invite_id, delete_token).await.unwrap();
    assert!(c.get_slot(&relay, invite_id).await.unwrap().is_none());
    flush(&c, &doc).await;
    receive(&c, &relay, &pat).await;

    // Sesión compartida y transcripción en vivo
    let m = doc.create_meeting("Reunión semanal", "es", &[contact.id]).unwrap();
    doc.start_meeting(&m.id).unwrap();
    doc.append_transcript(
        &m.id,
        &[RawSegment {
            start_ms: 0,
            end_ms: 900,
            speaker: None,
            text: "¿Cómo seguiste con la propuesta?".into(),
        }],
    )
    .unwrap();
    flush(&c, &doc).await;
    receive(&c, &relay, &pat).await;
    assert_eq!(pat.segments(&m.id).unwrap()[0].text, "¿Cómo seguiste con la propuesta?");
    // Buzón vacío tras confirmar
    assert!(c.fetch(&relay, pat.identity()).await.unwrap().is_empty());
}

#[tokio::test]
async fn buzon_ajeno_no_se_puede_leer() {
    let relay = start_relay().await;
    let c = RelayClient::new();
    let a = vault("A");
    let b = vault("B");
    // Un buzón que nadie activó no acepta depósitos: nadie puede llenar el relay a ciegas
    assert!(matches!(
        c.send(&relay, &a.my_mailbox(), b"sobre".to_vec()).await,
        Err(ClientError::RecipientInactive)
    ));
    c.fetch(&relay, a.identity()).await.unwrap();
    c.send(&relay, &a.my_mailbox(), b"sobre".to_vec()).await.unwrap();
    // B firma correctamente pero para su propio buzón: la ruta de A le da 403
    let http = reqwest::Client::new();
    let ts = escriba_core::now_ms();
    let path = format!("/v1/mailboxes/{}", a.my_mailbox());
    let sig = b.identity().sign(&escriba_relay::auth_message("GET", &path, ts));
    let r = http
        .get(format!("{relay}{path}"))
        .header("x-escriba-key", data_encoding::HEXLOWER.encode(&b.identity().public().sign_pk))
        .header("x-escriba-ts", ts.to_string())
        .header("x-escriba-sig", data_encoding::HEXLOWER.encode(&sig))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // Firma vieja (replay fuera de ventana): 401
    let old = ts - 10 * 60 * 1000;
    let path = format!("/v1/mailboxes/{}", a.my_mailbox());
    let sig = a.identity().sign(&escriba_relay::auth_message("GET", &path, old));
    let r = http
        .get(format!("{relay}{path}"))
        .header("x-escriba-key", data_encoding::HEXLOWER.encode(&a.identity().public().sign_pk))
        .header("x-escriba-ts", old.to_string())
        .header("x-escriba-sig", data_encoding::HEXLOWER.encode(&sig))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // El dueño sí puede
    assert_eq!(c.fetch(&relay, a.identity()).await.unwrap().len(), 1);
}
