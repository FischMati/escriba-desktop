//! Licencias fuera de línea: un texto firmado con Ed25519 por la clave del emisor.
//!
//! `ESCRIBA-<datos>.<firma>` (base64url). La app lleva embebida la clave pública del emisor y
//! verifica sin conectarse a ningún servidor. La clave privada nunca viaja con la app.
//! Es una base simple para distribuir con protección; el modelo de negocio (planes, vencimiento,
//! cantidad de equipos) puede cambiar sin tocar el formato.

use data_encoding::{BASE64URL_NOPAD, HEXLOWER, HEXLOWER_PERMISSIVE};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const PREFIX: &str = "ESCRIBA-";
const CONTEXT: &[u8] = b"escriba/v1/license";

/// Clave pública de desarrollo (hex): firma las licencias de prueba de los builds de
/// desarrollo. Su clave privada vive en la carpeta de trabajo, así que **ningún build de
/// distribución la acepta**: la app exige ESCRIBA_LICENSE_PUBKEY al compilar en release (ver
/// app/src-tauri/src/licensing.rs y docs/LICENCIAS.md).
pub const DEV_ISSUER_PUBKEY_HEX: &str = "71f7e09a784e1d7d4bb7c3d72d5fad595455ac607d450be2fc5227dd5e1a13b1";

/// `true` si `hex` es una clave pública Ed25519 en hexadecimal (64 caracteres, sin espacios).
/// Es `const` para poder comprobar al compilar la clave que se embebe.
pub const fn is_pubkey_hex(hex: &str) -> bool {
    let b = hex.as_bytes();
    if b.len() != 64 {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_hexdigit() {
            return false;
        }
        i += 1;
    }
    true
}

/// `true` si `hex` es la clave pública de desarrollo (sin distinguir mayúsculas).
pub const fn is_dev_pubkey(hex: &str) -> bool {
    hex.eq_ignore_ascii_case(DEV_ISSUER_PUBKEY_HEX)
}

/// Con qué empieza el archivo de la clave privada del emisor (`escriba-dev license-keygen`).
/// Así la privada nunca tiene la forma de una pública: si se pega por error en
/// ESCRIBA_LICENSE_PUBKEY, CI y la compilación la rechazan en vez de embeberla en cada
/// instalador, donde cualquiera podría sacarla y emitir licencias.
pub const PRIVATE_KEY_PREFIX: &str = "ESCRIBA-EMISOR-PRIVADA-";

/// `true` si `text` es (o empieza como) el contenido de un archivo de clave privada del emisor.
pub const fn is_private_key_text(text: &str) -> bool {
    let (t, p) = (text.as_bytes(), PRIVATE_KEY_PREFIX.as_bytes());
    if t.len() < p.len() {
        return false;
    }
    let mut i = 0;
    while i < p.len() {
        if t[i] != p[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Contenido del archivo de la clave privada del emisor.
pub fn private_key_text(issuer: &SigningKey) -> String {
    format!("{PRIVATE_KEY_PREFIX}{}\n", HEXLOWER.encode(&issuer.to_bytes()))
}

/// Lee el archivo de la clave privada del emisor. Devuelve también si está en el formato
/// anterior (64 caracteres hex sin prefijo), que se sigue aceptando.
pub fn parse_private_key(text: &str) -> Result<(SigningKey, bool)> {
    let text = text.trim();
    let (hex, legacy) = match text.strip_prefix(PRIVATE_KEY_PREFIX) {
        Some(hex) => (hex, false),
        None => (text, true),
    };
    let bad = || Error::Format("clave privada del emisor".into());
    let seed: [u8; 32] = HEXLOWER_PERMISSIVE
        .decode(hex.as_bytes())
        .map_err(|_| bad())?
        .try_into()
        .map_err(|_| bad())?;
    Ok((SigningKey::from_bytes(&seed), legacy))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct License {
    pub id: String,
    /// A quién se emitió (nombre o correo).
    pub name: String,
    /// "personal" | "equipo" | ... (la app no restringe por plan todavía).
    pub plan: String,
    pub issued_at: i64,
    /// Sin vencimiento si es `None`.
    pub expires_at: Option<i64>,
}

impl License {
    pub fn is_expired(&self, now_ms: i64) -> bool {
        self.expires_at.is_some_and(|e| now_ms > e)
    }
}

fn signing_input(payload: &[u8]) -> Vec<u8> {
    [CONTEXT, payload].concat()
}

pub fn issue(issuer: &SigningKey, license: &License) -> Result<String> {
    let payload = postcard::to_stdvec(license)?;
    let sig = issuer.sign(&signing_input(&payload));
    Ok(format!(
        "{PREFIX}{}.{}",
        BASE64URL_NOPAD.encode(&payload),
        BASE64URL_NOPAD.encode(&sig.to_bytes())
    ))
}

pub fn issuer_pubkey(hex: &str) -> Result<VerifyingKey> {
    let bytes = HEXLOWER_PERMISSIVE.decode(hex.trim().as_bytes()).map_err(|_| Error::Format("clave del emisor".into()))?;
    let arr: [u8; 32] = bytes.try_into().map_err(|_| Error::Format("clave del emisor".into()))?;
    VerifyingKey::from_bytes(&arr).map_err(|_| Error::Format("clave del emisor".into()))
}

/// Verifica la firma y devuelve la licencia (vencida o no: eso lo decide quien llama).
pub fn verify(key: &str, issuer: &VerifyingKey) -> Result<License> {
    let key: String = key.chars().filter(|c| !c.is_whitespace()).collect();
    let rest = key.strip_prefix(PREFIX).ok_or(Error::InvalidCode)?;
    let (payload, sig) = rest.split_once('.').ok_or(Error::InvalidCode)?;
    let payload = BASE64URL_NOPAD.decode(payload.as_bytes()).map_err(|_| Error::InvalidCode)?;
    let sig = BASE64URL_NOPAD.decode(sig.as_bytes()).map_err(|_| Error::InvalidCode)?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| Error::InvalidCode)?;
    issuer
        .verify_strict(&signing_input(&payload), &ed25519_dalek::Signature::from_bytes(&sig))
        .map_err(|_| Error::BadSignature)?;
    Ok(postcard::from_bytes(&payload)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lic(expires_at: Option<i64>) -> License {
        License {
            id: "L-1".into(),
            name: "Laura Ruiz".into(),
            plan: "personal".into(),
            issued_at: 1,
            expires_at,
        }
    }

    #[test]
    fn issue_and_verify_roundtrip() {
        let issuer = SigningKey::from_bytes(&[7u8; 32]);
        let key = issue(&issuer, &lic(Some(10))).unwrap();
        assert!(key.starts_with("ESCRIBA-"));
        let got = verify(&key, &issuer.verifying_key()).unwrap();
        assert_eq!(got, lic(Some(10)));
        assert!(got.is_expired(11));
        assert!(!got.is_expired(10));
        // Espacios y saltos de línea al pegar no molestan
        let spaced = format!("{}\n{}", &key[..20], &key[20..]);
        assert!(verify(&spaced, &issuer.verifying_key()).is_ok());
    }

    #[test]
    fn tampering_and_other_issuers_are_rejected() {
        let issuer = SigningKey::from_bytes(&[7u8; 32]);
        let key = issue(&issuer, &lic(None)).unwrap();
        let other = SigningKey::from_bytes(&[8u8; 32]);
        assert!(matches!(verify(&key, &other.verifying_key()), Err(Error::BadSignature)));
        // Cambiar un byte de los datos
        let (head, tail) = key.split_at(12);
        let flipped = format!("{head}{}{}", if &tail[..1] == "A" { "B" } else { "A" }, &tail[1..]);
        assert!(verify(&flipped, &issuer.verifying_key()).is_err());
        assert!(matches!(verify("hola", &issuer.verifying_key()), Err(Error::InvalidCode)));
    }

    #[test]
    fn dev_key_is_recognized_and_other_keys_are_not() {
        assert!(is_pubkey_hex(DEV_ISSUER_PUBKEY_HEX));
        assert!(is_dev_pubkey(DEV_ISSUER_PUBKEY_HEX));
        assert!(is_dev_pubkey(&DEV_ISSUER_PUBKEY_HEX.to_uppercase()));
        assert!(issuer_pubkey(DEV_ISSUER_PUBKEY_HEX).is_ok());

        let other = data_encoding::HEXLOWER.encode(&SigningKey::from_bytes(&[7u8; 32]).verifying_key().to_bytes());
        assert!(is_pubkey_hex(&other));
        assert!(!is_dev_pubkey(&other));

        assert!(!is_pubkey_hex(""));
        assert!(!is_pubkey_hex(&format!(" {other}")));
        assert!(!is_pubkey_hex(&format!("{}g", &other[..63])));
        assert!(!is_dev_pubkey(&DEV_ISSUER_PUBKEY_HEX[..63]));
    }

    #[test]
    fn a_private_key_never_looks_like_a_public_one() {
        let issuer = SigningKey::from_bytes(&[7u8; 32]);
        let text = private_key_text(&issuer);
        assert!(is_private_key_text(&text));
        assert!(!is_pubkey_hex(text.trim()));
        assert!(!is_private_key_text(DEV_ISSUER_PUBKEY_HEX));
        let (back, legacy) = parse_private_key(&text).unwrap();
        assert_eq!(back.to_bytes(), issuer.to_bytes());
        assert!(!legacy);
        // El formato anterior (solo hex) se sigue leyendo.
        let (back, legacy) = parse_private_key(&format!("{}\n", HEXLOWER.encode(&[7u8; 32]))).unwrap();
        assert_eq!(back.to_bytes(), issuer.to_bytes());
        assert!(legacy);
        assert!(parse_private_key("ESCRIBA-EMISOR-PRIVADA-abc").is_err());
    }
}
