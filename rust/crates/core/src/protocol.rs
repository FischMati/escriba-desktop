//! Sobres E2E entre pares.
//!
//! sobre = HPKE(X-Wing, HKDF-SHA256, ChaCha20-Poly1305) modo base hacia la clave del
//! destinatario. Adentro: identidad del remitente + mensaje + firma Ed25519 sobre
//! (huella del destinatario || mensaje). El relay no ve quién envía (sealed sender) y el
//! destinatario no puede reenviar el mensaje firmado haciéndolo pasar como dirigido a otro.

use hpke::{
    Deserializable, OpModeR, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
    kem::XWing,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    Error, Result,
    identity::{Identity, PublicIdentity},
    model::{MeetingStatus, SharedMeeting, Segment, Summary, b64},
};

pub const PROTOCOL_VERSION: u8 = 1;
const ENVELOPE_INFO: &[u8] = b"escriba/v1/envelope";
const SIG_CONTEXT: &[u8] = b"escriba/v1/message";
/// El texto cifrado se rellena a múltiplos de este tamaño para ocultar largos exactos.
const PAD_BLOCK: usize = 512;

type EncappedKey = <XWing as hpke::Kem>::EncappedKey;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Body {
    PairRequest {
        invite_id: String,
        #[serde(with = "b64")]
        proof: Vec<u8>,
        display_name: String,
        relay_url: String,
    },
    PairAccept {
        display_name: String,
    },
    MeetingShare {
        meeting: SharedMeeting,
        #[serde(with = "b64")]
        meeting_key: Vec<u8>,
    },
    MeetingSplit { split: crate::division::SharedSplit },
    MeetingSplitApplied { child: Uuid },
    RequestMeetingSplit { request: crate::division::SplitRequest },
    SplitRequestStatus { source: Uuid, request_id: Uuid, status: crate::division::RequestStatus },
    RequestPendingSplits {
        #[serde(default)]
        include_call_names: bool,
        #[serde(default)]
        include_speakers: bool,
    },
    MeetingUpdate {
        #[serde(default)]
        revision: u64,
        meeting_id: Uuid,
        title: String,
        started_at: Option<i64>,
        ended_at: Option<i64>,
        status: MeetingStatus,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        long_resumes: Vec<(u32, crate::division::Resume)>,
    },
    Segments {
        meeting_id: Uuid,
        segments: Vec<Segment>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        call_names: Vec<(u32, String)>,
    },
    SpeakersUpdate {
        meeting_id: Uuid,
        revision: u64,
        #[serde(default)]
        updated_at: i64,
        #[serde(default)]
        names: std::collections::BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        turns: Vec<(u32, Vec<crate::speakers::Turn>)>,
    },
    SummaryShare {
        summary: Summary,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub id: Uuid,
    pub sent_at: i64,
    pub body: Body,
}

impl Message {
    pub fn new(body: Body) -> Self {
        Message {
            id: Uuid::new_v4(),
            sent_at: crate::now_ms(),
            body,
        }
    }
}

/// Formato en el cable (lo único que ve el relay).
#[derive(Serialize, Deserialize)]
struct Envelope {
    v: u8,
    enc: Vec<u8>,
    ct: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Signed {
    sender: PublicIdentity,
    msg: Vec<u8>,
    sig: Vec<u8>,
    pad: Vec<u8>,
}

fn signing_input(recipient: &PublicIdentity, msg: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(SIG_CONTEXT.len() + 32 + msg.len());
    v.extend_from_slice(SIG_CONTEXT);
    v.extend_from_slice(&recipient.fingerprint());
    v.extend_from_slice(msg);
    v
}

pub fn seal(sender: &Identity, recipient: &PublicIdentity, msg: &Message) -> Result<Vec<u8>> {
    let msg_bytes = Zeroizing::new(serde_json::to_vec(msg)?);
    let sig = sender.sign(&signing_input(recipient, &msg_bytes));
    let mut signed = Signed {
        sender: sender.public().clone(),
        msg: msg_bytes.to_vec(),
        sig,
        pad: Vec::new(),
    };
    // El prefijo de largo del relleno es varint: se ajusta hasta quedar alineado.
    for _ in 0..3 {
        let rem = postcard::to_stdvec(&signed)?.len() % PAD_BLOCK;
        if rem == 0 {
            break;
        }
        let new_len = signed.pad.len() + PAD_BLOCK - rem;
        signed.pad = vec![0u8; new_len];
    }
    let inner = Zeroizing::new(postcard::to_stdvec(&signed)?);
    zeroize::Zeroize::zeroize(&mut signed.msg);

    let (enc, ct) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, XWing>(
        &OpModeS::Base,
        &recipient.kem_public()?,
        ENVELOPE_INFO,
        &inner,
        &[PROTOCOL_VERSION],
    )
    .map_err(|_| Error::Format("HPKE seal".into()))?;
    Ok(postcard::to_stdvec(&Envelope {
        v: PROTOCOL_VERSION,
        enc: enc.to_bytes().to_vec(),
        ct,
    })?)
}

/// Abre un sobre dirigido a `recipient`. Devuelve la identidad (verificada) del remitente.
pub fn open(recipient: &Identity, envelope: &[u8]) -> Result<(PublicIdentity, Message)> {
    let env: Envelope = postcard::from_bytes(envelope)?;
    if env.v != PROTOCOL_VERSION {
        return Err(Error::Format(format!("versión de protocolo {}", env.v)));
    }
    let enc = EncappedKey::from_bytes(&env.enc).map_err(|_| Error::Decrypt)?;
    let inner = Zeroizing::new(
        hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, XWing>(
            &OpModeR::Base,
            recipient.kem_private(),
            &enc,
            ENVELOPE_INFO,
            &env.ct,
            &[env.v],
        )
        .map_err(|_| Error::Decrypt)?,
    );
    let signed: Signed = postcard::from_bytes(&inner)?;
    let msg_bytes = Zeroizing::new(signed.msg);
    signed
        .sender
        .verify(&signing_input(recipient.public(), &msg_bytes), &signed.sig)?;
    let msg: Message = serde_json::from_slice(&msg_bytes)?;
    Ok((signed.sender, msg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg() -> Message {
        Message::new(Body::PairAccept {
            display_name: "Lic. Gómez".into(),
        })
    }

    #[test]
    fn roundtrip_authenticates_sender() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let env = seal(&a, b.public(), &msg()).unwrap();
        let (sender, m) = open(&b, &env).unwrap();
        assert_eq!(&sender, a.public());
        assert!(matches!(m.body, Body::PairAccept { .. }));
    }

    #[test]
    fn wrong_recipient_cannot_open() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let c = Identity::generate().unwrap();
        let env = seal(&a, b.public(), &msg()).unwrap();
        assert!(open(&c, &env).is_err());
    }

    #[test]
    fn tampering_is_detected() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let mut env = seal(&a, b.public(), &msg()).unwrap();
        let n = env.len();
        env[n - 5] ^= 0x40;
        assert!(open(&b, &env).is_err());
    }

    #[test]
    fn ciphertext_length_is_padded() {
        let a = Identity::generate().unwrap();
        let b = Identity::generate().unwrap();
        let short = seal(&a, b.public(), &msg()).unwrap();
        let longer = seal(
            &a,
            b.public(),
            &Message::new(Body::PairAccept {
                display_name: "Lic. Gómez con un nombre bastante más largo".into(),
            }),
        )
        .unwrap();
        assert_eq!(short.len(), longer.len());
    }
}
