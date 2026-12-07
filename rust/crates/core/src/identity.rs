//! Identidad de un dispositivo: Ed25519 (firmas) + X-Wing (KEM híbrido poscuántico
//! X25519 + ML-KEM-768) para recibir sobres cifrados.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use hpke::{Deserializable, Kem as _, Serializable, kem::XWing};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, Result, codes, crypto};

pub type KemPublicKey = <XWing as hpke::Kem>::PublicKey;
pub type KemPrivateKey = <XWing as hpke::Kem>::PrivateKey;

/// Parte pública, se comparte al vincularse.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicIdentity {
    pub sign_pk: [u8; 32],
    #[serde(with = "crate::model::b64")]
    pub kem_pk: Vec<u8>,
}

impl PublicIdentity {
    pub fn fingerprint(&self) -> [u8; 32] {
        crypto::sha256(&[b"escriba/v1/fingerprint", &self.sign_pk, &self.kem_pk])
    }

    /// Huella corta para mostrar (no reemplaza al número de seguridad).
    pub fn short_fingerprint(&self) -> String {
        let fp = self.fingerprint();
        let s: String = fp[..10]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .concat();
        codes::group(&s[..10])
    }

    /// Buzón en el relay: derivado de la clave de firma, que es la que lo autentica.
    pub fn mailbox_id(&self) -> String {
        mailbox_id_for(&self.sign_pk)
    }

    pub fn verifying_key(&self) -> Result<VerifyingKey> {
        VerifyingKey::from_bytes(&self.sign_pk).map_err(|_| Error::Format("clave pública".into()))
    }

    pub fn kem_public(&self) -> Result<KemPublicKey> {
        KemPublicKey::from_bytes(&self.kem_pk).map_err(|_| Error::Format("clave KEM".into()))
    }

    pub fn verify(&self, msg: &[u8], sig: &[u8]) -> Result<()> {
        verify_with(&self.sign_pk, msg, sig)
    }
}

/// Verifica una firma conociendo solo la clave Ed25519 (p. ej. el autor de una sesión).
pub fn verify_with(sign_pk: &[u8; 32], msg: &[u8], sig: &[u8]) -> Result<()> {
    let sig: [u8; 64] = sig.try_into().map_err(|_| Error::BadSignature)?;
    VerifyingKey::from_bytes(sign_pk)
        .map_err(|_| Error::BadSignature)?
        .verify_strict(msg, &Signature::from_bytes(&sig))
        .map_err(|_| Error::BadSignature)
}

pub fn mailbox_id_for(sign_pk: &[u8; 32]) -> String {
    let h = crypto::sha256(&[b"escriba/v1/mailbox", sign_pk]);
    h[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// Identidad completa (con secretos). Las claves se borran de memoria al soltarse.
pub struct Identity {
    sign: SigningKey,
    kem_sk: KemPrivateKey,
    kem_seed: Zeroizing<[u8; 32]>,
    public: PublicIdentity,
}

impl Identity {
    pub fn generate() -> Result<Self> {
        let sign_seed = Zeroizing::new(crypto::random_array::<32>()?);
        let kem_seed = Zeroizing::new(crypto::random_array::<32>()?);
        Self::from_seeds(&sign_seed, &kem_seed)
    }

    fn from_seeds(sign_seed: &[u8; 32], kem_seed: &[u8; 32]) -> Result<Self> {
        let sign = SigningKey::from_bytes(sign_seed);
        let kem_sk = KemPrivateKey::from_bytes(kem_seed).map_err(|_| Error::Format("semilla KEM".into()))?;
        let kem_pk = XWing::sk_to_pk(&kem_sk);
        let public = PublicIdentity {
            sign_pk: sign.verifying_key().to_bytes(),
            kem_pk: kem_pk.to_bytes().to_vec(),
        };
        Ok(Identity {
            sign,
            kem_sk,
            kem_seed: Zeroizing::new(*kem_seed),
            public,
        })
    }

    /// Serialización de los secretos (64 bytes) para guardarlos cifrados en la bóveda.
    pub fn to_secret_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut v = Zeroizing::new(Vec::with_capacity(64));
        v.extend_from_slice(&self.sign.to_bytes());
        v.extend_from_slice(&self.kem_seed[..]);
        v
    }

    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != 64 {
            return Err(Error::Format("identidad".into()));
        }
        let mut s = Zeroizing::new([0u8; 32]);
        let mut k = Zeroizing::new([0u8; 32]);
        s.copy_from_slice(&bytes[..32]);
        k.copy_from_slice(&bytes[32..]);
        Self::from_seeds(&s, &k)
    }

    pub fn public(&self) -> &PublicIdentity {
        &self.public
    }

    pub fn kem_private(&self) -> &KemPrivateKey {
        &self.kem_sk
    }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.sign.sign(msg).to_bytes().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_roundtrip_and_signatures() {
        let id = Identity::generate().unwrap();
        let restored = Identity::from_secret_bytes(&id.to_secret_bytes()).unwrap();
        assert_eq!(id.public(), restored.public());
        assert_eq!(id.public().kem_pk.len(), 1216); // X-Wing
        let sig = id.sign(b"segmento");
        assert!(restored.public().verify(b"segmento", &sig).is_ok());
        assert!(restored.public().verify(b"otro", &sig).is_err());
    }
}
