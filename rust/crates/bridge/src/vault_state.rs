//! Estado unificado de la bóveda Escriba (`crates/core::UnlockedVault`) en memoria Rust:
//! - Compuerta de arranque (`create`, `unlock`, `recover`, `lock`, `change_passphrase`).
//! - Compatibilidad 100% retrocompatible con bóvedas Tauri previas (`com.fischmati.escriba/vault.db`):
//!   copia segura no destructiva + resolución del `device_secret` en el llavero original + exportación
//!   de sesiones, segmentos, hablantes, resúmenes y audio a `yogurt.db` cifrado con SQLCipher.
//! - Derivación HKDF en Rust de la clave SQLCipher y la clave de audio chunked (las claves nunca cruzan a JS).

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use escriba_core::{
    crypto::{KdfParams, SecretKey},
    model::Profile,
    now_ms,
    vault::{UnlockedVault, Vault},
};
use serde::Serialize;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{audio_crypto, keystore, sqlcipher::SqlCipherDb};

const SQLCIPHER_INFO: &[u8] = b"escriba/v2/yogurt-sqlcipher";
const AUDIO_CHUNKS_INFO: &[u8] = b"escriba/v2/audio-chunks";
const LEGACY_ORIGIN_FILE: &str = "legacy-vault-origin.txt";

pub struct VaultSession {
    pub vault: UnlockedVault,
    pub data_dir: PathBuf,
    pub legacy_vault_path: Option<PathBuf>,
}

fn slot() -> &'static Mutex<Option<VaultSession>> {
    static SLOT: OnceLock<Mutex<Option<VaultSession>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub fn with_vault<T>(f: impl FnOnce(&VaultSession) -> Result<T, String>) -> Result<T, String> {
    let guard = slot().lock().map_err(|_| "Estado de bóveda corrupto".to_string())?;
    let session = guard.as_ref().ok_or_else(|| "La bóveda está bloqueada".to_string())?;
    f(session)
}

pub fn with_vault_mut<T>(f: impl FnOnce(&mut VaultSession) -> Result<T, String>) -> Result<T, String> {
    let mut guard = slot().lock().map_err(|_| "Estado de bóveda corrupto".to_string())?;
    let session = guard.as_mut().ok_or_else(|| "La bóveda está bloqueada".to_string())?;
    f(session)
}

fn vault_file(data_dir: &Path) -> PathBuf {
    data_dir.join("vault.db")
}

fn legacy_origin_file(data_dir: &Path) -> PathBuf {
    data_dir.join(LEGACY_ORIGIN_FILE)
}

fn kdf_params() -> KdfParams {
    if std::env::var_os("ESCRIBA_FAST_KDF_FOR_TESTS").is_some() {
        KdfParams::INSECURE_FOR_TESTS
    } else {
        KdfParams::RECOMMENDED
    }
}

/// Si todavía no existe `<data_dir>/vault.db` pero existe una bóveda previa de Escriba Tauri
/// (`<legacy_dir>/vault.db`), la copia de forma segura y atómica SIN modificar ni borrar la original,
/// y guarda su ruta de origen para poder leer su `device_secret` en el llavero del SO.
pub fn adopt_legacy_vault_if_needed(
    data_dir: &Path,
    legacy_dir: Option<&Path>,
) -> Result<(bool, Option<PathBuf>), String> {
    let target = vault_file(data_dir);
    let origin_marker = legacy_origin_file(data_dir);

    if target.exists() {
        let recorded = fs::read_to_string(&origin_marker)
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty());
        let fallback = legacy_dir.map(|d| d.join("vault.db")).filter(|p| p.exists());
        return Ok((false, recorded.or(fallback)));
    }

    let Some(ldir) = legacy_dir else {
        return Ok((false, None));
    };
    let legacy_vault = ldir.join("vault.db");
    if !legacy_vault.is_file() {
        return Ok((false, None));
    }

    fs::create_dir_all(data_dir).map_err(|e| format!("No se pudo crear carpeta de Escriba: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(data_dir, fs::Permissions::from_mode(0o700));
    }

    // Copia atómica de `vault.db` (nunca borra ni modifica `com.fischmati.escriba/vault.db`).
    let tmp = target.with_extension("db.migrate.tmp");
    fs::copy(&legacy_vault, &tmp)
        .map_err(|e| format!("No se pudo copiar la bóveda anterior: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &target)
        .map_err(|e| format!("No se pudo instalar la bóveda anterior: {e}"))?;
    let _ = fs::write(&origin_marker, legacy_vault.to_string_lossy().as_bytes());

    // Preservar también licencia y registro de prueba si existen en la carpeta anterior.
    for extra in ["prueba.json", "licencia.txt"] {
        let src = ldir.join(extra);
        let dst = data_dir.join(extra);
        if src.is_file() && !dst.exists() {
            let _ = fs::copy(&src, &dst);
        }
    }

    Ok((true, Some(legacy_vault)))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatusInfo {
    pub exists: bool,
    pub unlocked: bool,
    pub has_legacy: bool,
    pub legacy_path: Option<String>,
    pub display_name: Option<String>,
    pub identity_fingerprint: Option<String>,
}

pub fn status(data_dir: &Path, legacy_dir: Option<&Path>) -> VaultStatusInfo {
    let target = vault_file(data_dir);
    let legacy_vault = legacy_dir.map(|d| d.join("vault.db")).filter(|p| p.is_file());
    let has_legacy = !target.exists() && legacy_vault.is_some();
    let exists = target.exists() || has_legacy;

    let guard = slot().lock().ok();
    let active = guard.as_ref().and_then(|g| g.as_ref());
    VaultStatusInfo {
        exists,
        unlocked: active.is_some(),
        has_legacy,
        legacy_path: legacy_vault.map(|p| p.to_string_lossy().into_owned()),
        display_name: active.map(|s| s.vault.profile().display_name.clone()),
        identity_fingerprint: active.map(|s| data_encoding::HEXLOWER.encode(&s.vault.identity().public().fingerprint())),
    }
}

pub fn create(
    data_dir: &Path,
    display_name: String,
    passphrase: String,
) -> Result<(String, Profile), String> {
    let target = vault_file(data_dir);
    Vault::check_passphrase(&passphrase).map_err(|e| e.to_string())?;
    if target.exists() {
        return Err("Ya existe una bóveda en este equipo".into());
    }
    fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let secret = keystore::create(&target)?;
    let profile = Profile {
        display_name: display_name.trim().to_string(),
        created_at: now_ms(),
    };
    let (vault, recovery) = Vault::create(&target, &passphrase, &secret, profile.clone(), kdf_params())
        .map_err(|e| e.to_string())?;
    let mut guard = slot().lock().map_err(|_| "Estado de bóveda corrupto".to_string())?;
    *guard = Some(VaultSession {
        vault,
        data_dir: data_dir.to_path_buf(),
        legacy_vault_path: None,
    });
    Ok((recovery, profile))
}

pub fn unlock(
    data_dir: &Path,
    passphrase: String,
    legacy_dir: Option<&Path>,
) -> Result<(Profile, bool), String> {
    let (adopted_legacy, legacy_vault) = adopt_legacy_vault_if_needed(data_dir, legacy_dir)?;
    let target = vault_file(data_dir);
    if !target.exists() {
        return Err("No se encontró ninguna bóveda".into());
    }

    // 1) Intentar con el secreto del llavero de la ruta actual.
    let mut last_err: Option<String> = None;
    let unlocked = match keystore::get(&target) {
        Ok(secret) => match Vault::unlock(&target, &passphrase, &secret) {
            Ok(v) => Some(v),
            Err(e) => {
                last_err = Some(e.to_string());
                None
            }
        },
        Err(e) => {
            last_err = Some(e);
            None
        }
    };

    // 2) Fallback retrocompatible: si la bóveda vino de `com.fischmati.escriba/vault.db`,
    //    leer el secreto del llavero bajo la ruta original y espejarlo en la ruta nueva.
    let vault = if let Some(v) = unlocked {
        v
    } else if let Some(ref legacy_path) = legacy_vault {
        match keystore::get(legacy_path) {
            Ok(legacy_secret) => {
                let v = Vault::unlock(&target, &passphrase, &legacy_secret)
                    .map_err(|e| e.to_string())?;
                // Espejar secreto al nuevo path para que próximos desbloqueos sean directos.
                let _ = keystore::set(&target, &legacy_secret);
                v
            }
            Err(_) => {
                return Err(last_err.unwrap_or_else(|| "Contraseña incorrecta".into()));
            }
        }
    } else {
        return Err(last_err.unwrap_or_else(|| "Contraseña incorrecta".into()));
    };

    let profile = vault.profile().clone();
    let mut guard = slot().lock().map_err(|_| "Estado de bóveda corrupto".to_string())?;
    *guard = Some(VaultSession {
        vault,
        data_dir: data_dir.to_path_buf(),
        legacy_vault_path: legacy_vault,
    });
    Ok((profile, adopted_legacy))
}

pub fn recover(
    data_dir: &Path,
    recovery_code: String,
    new_passphrase: String,
    legacy_dir: Option<&Path>,
) -> Result<Profile, String> {
    let (_, legacy_vault) = adopt_legacy_vault_if_needed(data_dir, legacy_dir)?;
    let target = vault_file(data_dir);
    Vault::check_passphrase(&new_passphrase).map_err(|e| e.to_string())?;
    Vault::check_recovery(&target, &recovery_code).map_err(|e| e.to_string())?;
    let secret = keystore::create(&target)?;
    let vault = Vault::recover(&target, &recovery_code, &new_passphrase, &secret)
        .map_err(|e| e.to_string())?;
    let profile = vault.profile().clone();
    let mut guard = slot().lock().map_err(|_| "Estado de bóveda corrupto".to_string())?;
    *guard = Some(VaultSession {
        vault,
        data_dir: data_dir.to_path_buf(),
        legacy_vault_path: legacy_vault,
    });
    Ok(profile)
}

pub fn change_passphrase(current_passphrase: String, new_passphrase: String) -> Result<(), String> {
    with_vault(|s| {
        let target = vault_file(&s.data_dir);
        let secret = keystore::get(&target)
            .or_else(|_| {
                s.legacy_vault_path
                    .as_deref()
                    .ok_or_else(|| "Falta secreto del dispositivo".to_string())
                    .and_then(keystore::get)
            })?;
        // Verificar contraseña actual antes de cambiarla.
        let _ = Vault::unlock(&target, &current_passphrase, &secret).map_err(|e| e.to_string())?;
        s.vault
            .change_passphrase(&new_passphrase, &secret)
            .map_err(|e| e.to_string())?;
        let _ = keystore::set(&target, &secret);
        Ok(())
    })
}

/// Bloquea la bóveda y libera `UnlockedVault`, disparando `SecretKey::Drop` (`zeroize` + `munlock`).
pub fn lock() -> bool {
    let Ok(mut guard) = slot().lock() else {
        return false;
    };
    guard.take().is_some()
}

pub fn sqlcipher_key_hex() -> Result<Zeroizing<String>, String> {
    with_vault(|s| {
        let sub = s.vault.derive_subkey(SQLCIPHER_INFO);
        Ok(Zeroizing::new(data_encoding::HEXLOWER.encode(sub.expose())))
    })
}

pub fn audio_master_key() -> Result<SecretKey, String> {
    with_vault(|s| Ok(s.vault.derive_subkey(AUDIO_CHUNKS_INFO)))
}

pub fn open_vault_store_db(db_path: String, read_only: bool) -> Result<SqlCipherDb, String> {
    let key = sqlcipher_key_hex()?;
    SqlCipherDb::open_internal(db_path, Some(key), read_only)
}

/// Representación plana (en memoria durante la migración) de una sesión guardada en `vault.db`
/// para poblar idempotentemente `yogurt.db` cifrado sin perder ninguna sesión previa.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacySegmentExport {
    pub seq: u32,
    pub track: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub speaker: Option<String>,
    pub hidden: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyMeetingExport {
    pub id: String,
    pub title: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub language: String,
    pub summary: Option<String>,
    pub summary_edited: bool,
    pub has_audio: bool,
    pub segments: Vec<LegacySegmentExport>,
}

pub fn export_legacy_sessions() -> Result<Vec<LegacyMeetingExport>, String> {
    with_vault(|s| {
        let v = &s.vault;
        let meetings = v.meetings().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(meetings.len());
        for m in meetings {
            let raw_segs = v.segments(&m.id).map_err(|e| e.to_string())?;
            let notes = v.speaker_notes(&m.id).unwrap_or_default();
            let aliases = escriba_core::speakers::voice_aliases(
                raw_segs.iter().filter_map(|seg| seg.speaker.as_deref()),
            );
            let mut segments = Vec::with_capacity(raw_segs.len());
            for seg in &raw_segs {
                let hidden = notes.hidden.contains(&seg.seq);
                let is_me = seg.speaker.as_deref().is_some_and(|sp| {
                    sp.eq_ignore_ascii_case("me")
                        || sp.eq_ignore_ascii_case("yo")
                        || sp.eq_ignore_ascii_case("mic")
                });
                let track = if is_me { "me" } else { "them" }.to_string();
                let label = notes
                    .call_names
                    .get(&seg.seq)
                    .cloned()
                    .or_else(|| {
                        seg.speaker.as_deref().and_then(|raw| {
                            let resolved = notes
                                .names
                                .get(raw)
                                .cloned()
                                .or_else(|| aliases.get(raw).cloned())
                                .unwrap_or_else(|| raw.to_string());
                            (!resolved.trim().is_empty()).then_some(resolved)
                        })
                    });
                let speaker = if is_me { Some("me".to_string()) } else { label };
                segments.push(LegacySegmentExport {
                    seq: seg.seq,
                    track,
                    start_ms: seg.start_ms,
                    end_ms: seg.end_ms,
                    text: seg.text.clone(),
                    speaker,
                    hidden,
                });
            }
            let summaries = v.summaries(&m.id).unwrap_or_default();
            let latest_summary = summaries.into_iter().max_by_key(|sum| sum.created_at);
            let has_audio = v
                .meeting_audio_info(&m.id)
                .map(|info| !info.clips.is_empty())
                .unwrap_or(false);
            out.push(LegacyMeetingExport {
                id: m.id.to_string(),
                title: m.title,
                started_at: m.started_at.unwrap_or(m.created_at),
                ended_at: m.ended_at,
                language: m.language,
                summary: latest_summary.as_ref().map(|x| x.text.clone()),
                summary_edited: latest_summary.as_ref().is_some_and(|x| x.edited),
                has_audio,
                segments,
            });
        }
        Ok(out)
    })
}

/// Exporta el audio cifrado de una sesión legacy en `vault.db` directamente a un archivo `.wav.enc` cifrado por bloques.
pub fn export_legacy_audio_encrypted(meeting_id: &str, dest_enc_path: &Path) -> Result<bool, String> {
    let id = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    let (wav_opt, audio_key) = with_vault(|s| {
        let wav = s
            .vault
            .export_meeting_audio_wav(&id)
            .map_err(|e| e.to_string())?;
        let key = s.vault.derive_subkey(AUDIO_CHUNKS_INFO);
        Ok((wav, key))
    })?;
    let Some(wav) = wav_opt else {
        return Ok(false);
    };
    audio_crypto::encrypt_bytes_to_file(&audio_key, &wav, "wav", dest_enc_path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use escriba_core::model::RawSegment;

    #[test]
    fn legacy_vault_adoption_preserves_sessions_and_derives_stable_sqlcipher_key() {
        let root = std::env::temp_dir().join(format!("escriba-legacy-test-{}", Uuid::new_v4()));
        let legacy_dir = root.join("com.fischmati.escriba");
        let new_dir = root.join("Escriba");
        fs::create_dir_all(&legacy_dir).unwrap();

        let legacy_vault_path = legacy_dir.join("vault.db");
        let secret = [42u8; 32];
        let meeting_id: Uuid;
        {
            let (vault, _rec) = Vault::create(
                &legacy_vault_path,
                "mi-frase-secreta-muy-larga",
                &secret,
                Profile { display_name: "Farid".into(), created_at: 1000 },
                KdfParams::INSECURE_FOR_TESTS,
            )
            .unwrap();
            let m = vault.create_meeting("Sesión clínica previa", "es", &[]).unwrap();
            meeting_id = m.id;
            vault
                .append_transcript(
                    &m.id,
                    &[RawSegment {
                        start_ms: 1000,
                        end_ms: 4000,
                        speaker: Some("me".into()),
                        text: "Esta sesión no se debe perder jamás.".into(),
                    }],
                )
                .unwrap();
            vault
                .save_summary(&m.id, "general", "## Evolución\n- Todo conservado.", "gemma-4")
                .unwrap();
        }

        // Adoptar sin borrar ni alterar el archivo legacy.
        let (adopted, origin) = adopt_legacy_vault_if_needed(&new_dir, Some(&legacy_dir)).unwrap();
        assert!(adopted);
        assert_eq!(origin, Some(legacy_vault_path.clone()));
        assert!(legacy_vault_path.exists());
        assert!(new_dir.join("vault.db").exists());

        // Abrir bóveda adoptada con la misma contraseña + secreto original y verificar sesión + estabilidad de clave.
        let v1 = Vault::unlock(&new_dir.join("vault.db"), "mi-frase-secreta-muy-larga", &secret).unwrap();
        let k1 = data_encoding::HEXLOWER.encode(v1.derive_subkey(SQLCIPHER_INFO).expose());
        assert_eq!(v1.meetings().unwrap().len(), 1);
        assert_eq!(v1.meetings().unwrap()[0].id, meeting_id);
        assert_eq!(v1.segments(&meeting_id).unwrap()[0].text, "Esta sesión no se debe perder jamás.");

        // Cambiar contraseña NO cambia la subclave SQLCipher derivada de la MK.
        v1.change_passphrase("otra-frase-secreta-distinta", &secret).unwrap();
        drop(v1);
        let v2 = Vault::unlock(&new_dir.join("vault.db"), "otra-frase-secreta-distinta", &secret).unwrap();
        let k2 = data_encoding::HEXLOWER.encode(v2.derive_subkey(SQLCIPHER_INFO).expose());
        assert_eq!(k1, k2);

        let _ = fs::remove_dir_all(&root);
    }
}
