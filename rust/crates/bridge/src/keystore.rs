//! Secreto del dispositivo en el llavero del SO (`keyring` 4.2), 100% compatible con
//! las entradas creadas por la app Tauri previa de Escriba (`service = "escriba"`,
//! `account = "device-secret-<sha256(vault_path)[..8]>"`).
//!
//! Además permite modo determinístico para tests (`ESCRIBA_TEST_DEVICE_SECRET` o
//! `ESCRIBA_INSECURE_DEV_SECRET`) sin disparar diálogos del Llavero de macOS.

use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

const SERVICE: &str = "escriba";

pub fn account_for(vault: &Path) -> String {
    let h = escriba_core::crypto::sha256(&[vault.to_string_lossy().as_bytes()]);
    format!("device-secret-{}", data_encoding::HEXLOWER.encode(&h[..8]))
}

fn dev_file(vault: &Path) -> PathBuf {
    vault.with_extension("device-secret.dev")
}

fn use_file_secret() -> bool {
    std::env::var_os("ESCRIBA_INSECURE_DEV_SECRET").is_some()
        || std::env::var_os("ESCRIBA_TEST_DEVICE_SECRET").is_some()
}

fn test_secret_override() -> Option<Zeroizing<Vec<u8>>> {
    let raw = std::env::var("ESCRIBA_TEST_DEVICE_SECRET").ok()?;
    let h = escriba_core::crypto::sha256(&[b"escriba/test-device-secret", raw.as_bytes()]);
    Some(Zeroizing::new(h.to_vec()))
}

pub fn get(vault: &Path) -> Result<Zeroizing<Vec<u8>>, String> {
    if let Some(secret) = test_secret_override() {
        return Ok(secret);
    }
    if use_file_secret() {
        return std::fs::read(dev_file(vault))
            .map(Zeroizing::new)
            .map_err(|_| "Falta el secreto de desarrollo del dispositivo".into());
    }
    let entry = keyring::Entry::new(SERVICE, &account_for(vault))
        .map_err(|e| format!("Llavero no disponible: {e}"))?;
    match entry.get_secret() {
        Ok(s) if s.len() == 32 => Ok(Zeroizing::new(s)),
        Ok(_) => Err("La llave de este equipo guardada en el llavero está dañada".into()),
        Err(keyring::Error::NoEntry) => Err(
            "Falta la llave de este equipo en el llavero. Si cambiaste de equipo o se borró el llavero, usá tu código de recuperación."
                .into(),
        ),
        Err(e) => Err(format!("No se pudo leer el llavero: {e}")),
    }
}

pub fn set(vault: &Path, secret: &[u8]) -> Result<(), String> {
    if test_secret_override().is_some() {
        return Ok(());
    }
    if use_file_secret() {
        let path = dev_file(vault);
        std::fs::write(&path, secret).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        return Ok(());
    }
    let entry = keyring::Entry::new(SERVICE, &account_for(vault))
        .map_err(|e| format!("Llavero no disponible: {e}"))?;
    entry
        .set_secret(secret)
        .map_err(|e| format!("No se pudo guardar en el llavero: {e}"))?;
    Ok(())
}

pub fn create(vault: &Path) -> Result<Zeroizing<Vec<u8>>, String> {
    if let Some(secret) = test_secret_override() {
        return Ok(secret);
    }
    let secret = Zeroizing::new(
        escriba_core::crypto::random_array::<32>()
            .map_err(|e| e.to_string())?
            .to_vec(),
    );
    set(vault, &secret)?;
    Ok(secret)
}
