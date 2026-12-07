//! Vinculación asincrónica con un código de invitación de 20 símbolos (100 bits).
//!
//! 1. Quien invita genera el código y publica en el relay una *oferta* cifrada con una
//!    clave derivada del código (el relay no ve ni la identidad ni el nombre).
//! 2. Quien recibe el código baja la oferta, la descifra y envía al buzón de quien
//!    invitó una `PairRequest` con una prueba HMAC de que conoce el código.
//! 3. Quien invitó valida la prueba, agrega el contacto y responde `PairAccept`.
//!
//! El código es de un solo uso y nunca viaja al relay; el relay solo ve `invite_id`.

use serde::{Deserialize, Serialize};

use crate::{
    Result, codes,
    crypto::{self, SecretKey},
    identity::PublicIdentity,
};

pub const CODE_LEN: usize = 20;

pub struct InviteSecrets {
    code: String,
    pub invite_id: String,
    offer_key: SecretKey,
    proof_key: SecretKey,
    pub delete_token: String,
}

impl InviteSecrets {
    pub fn generate() -> Result<Self> {
        Ok(Self::from_normalized(codes::random_symbols(CODE_LEN)?))
    }

    /// Acepta el código como lo tipea una persona (con guiones, minúsculas, O/0...).
    pub fn from_code(input: &str) -> Result<Self> {
        Ok(Self::from_normalized(codes::normalize(input, CODE_LEN)?))
    }

    fn from_normalized(code: String) -> Self {
        let root = crypto::hkdf(Some(b"escriba/v1/invite"), code.as_bytes(), b"root");
        let id = root.derive(b"invite-id");
        let del = root.derive(b"delete-token");
        InviteSecrets {
            invite_id: hex(&id.expose()[..16]),
            offer_key: root.derive(b"offer-key"),
            proof_key: root.derive(b"proof-key"),
            delete_token: hex(&del.expose()[..]),
            code,
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    /// `ABCDE-FGHJK-MNPQR-STVWX`
    pub fn display_code(&self) -> String {
        codes::group(&self.code)
    }

    pub fn seal_offer(&self, offer: &InviteOffer) -> Result<Vec<u8>> {
        let plain = zeroize::Zeroizing::new(serde_json::to_vec(offer)?);
        crypto::seal(&self.offer_key, self.offer_aad().as_bytes(), &plain)
    }

    pub fn open_offer(&self, sealed: &[u8]) -> Result<InviteOffer> {
        let plain = crypto::open(&self.offer_key, self.offer_aad().as_bytes(), sealed)?;
        Ok(serde_json::from_slice(&plain)?)
    }

    /// Prueba de posesión del código, atada a la identidad de quien se une.
    pub fn proof_for(&self, joiner: &PublicIdentity) -> [u8; 32] {
        crypto::hmac_sha256(self.proof_key.expose(), &[b"escriba/v1/pair-proof", &joiner.fingerprint()])
    }

    fn offer_aad(&self) -> String {
        format!("escriba/v1/invite-offer/{}", self.invite_id)
    }
}

/// Lo que publica quien invita (cifrado con la clave derivada del código).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InviteOffer {
    pub identity: PublicIdentity,
    pub display_name: String,
    pub relay_url: String,
    pub created_at: i64,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 del token de borrado (lo único que guarda el relay).
pub fn delete_token_hash(token: &str) -> String {
    hex(&crypto::sha256(&[token.as_bytes()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    #[test]
    fn both_sides_derive_same_secrets() {
        let a = InviteSecrets::generate().unwrap();
        let typed = a.display_code().to_lowercase().replace('0', "o");
        let b = InviteSecrets::from_code(&typed).unwrap();
        assert_eq!(a.invite_id, b.invite_id);
        let id = Identity::generate().unwrap();
        let offer = InviteOffer {
            identity: id.public().clone(),
            display_name: "Dra. Pérez".into(),
            relay_url: "http://localhost".into(),
            created_at: 1,
        };
        let sealed = a.seal_offer(&offer).unwrap();
        assert_eq!(b.open_offer(&sealed).unwrap().display_name, "Dra. Pérez");
        assert_eq!(a.proof_for(id.public()), b.proof_for(id.public()));
        // Otro código no abre la oferta
        assert!(InviteSecrets::generate().unwrap().open_offer(&sealed).is_err());
    }
}
