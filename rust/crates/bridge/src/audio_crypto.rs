//! Cifrado de pistas de audio en disco por bloques AEAD de 64 KB (XChaCha20-Poly1305)
//! con búsqueda O(1) para streaming HTTP `Range` (`206 Partial Content`) en `AUDIO_SCHEME`.
//!
//! Formato binario en disco (`.enc`):
//!   [0..8]   MAGIC = b"ESCAUD01"
//!   [8..12]  chunk_size (u32 LE, default 65536)
//!   [12..20] plain_size (u64 LE, largo exacto en claro)
//!   [20..24] ext_len (u32 LE, <= 8)
//!   [24..32] ext ASCII padded con 0 ("m4a", "ogg", "wav")
//!   [32..48] file_salt ([u8; 16], único por archivo)
//!   [48..]   bloques secuenciales: cada bloque = nonce(24) || ct(chunk_len) || tag(16)
//!            con AAD = b"escriba/v2/audio-chunk\0" || file_salt || idx(u64 LE) || is_last(u8)

use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

use escriba_core::crypto::{self, SecretKey};
use zeroize::Zeroizing;

pub const MAGIC: &[u8; 8] = b"ESCAUD01";
pub const HEADER_LEN: u64 = 48;
pub const DEFAULT_CHUNK_SIZE: u32 = 65_536;
const AEAD_OVERHEAD: u64 = 24 + 16; // XChaCha20 nonce (24) + Poly1305 tag (16)

#[derive(Debug, Clone)]
pub struct AudioEncHeader {
    pub chunk_size: u32,
    pub plain_size: u64,
    pub ext: String,
    pub file_salt: [u8; 16],
}

fn file_key(master_audio_key: &SecretKey, file_salt: &[u8; 16]) -> SecretKey {
    crypto::hkdf(
        Some(file_salt),
        master_audio_key.expose(),
        b"escriba/v2/audio-file",
    )
}

fn chunk_aad(file_salt: &[u8; 16], index: u64, is_last: bool) -> [u8; 23 + 16 + 8 + 1] {
    let mut aad = [0u8; 23 + 16 + 8 + 1];
    aad[0..23].copy_from_slice(b"escriba/v2/audio-chunk\0");
    aad[23..39].copy_from_slice(file_salt);
    aad[39..47].copy_from_slice(&index.to_le_bytes());
    aad[47] = u8::from(is_last);
    aad
}

fn encode_header(h: &AudioEncHeader) -> Result<[u8; HEADER_LEN as usize], String> {
    let ext_bytes = h.ext.as_bytes();
    if ext_bytes.is_empty() || ext_bytes.len() > 8 {
        return Err("Extensión de audio inválida".into());
    }
    let mut buf = [0u8; HEADER_LEN as usize];
    buf[0..8].copy_from_slice(MAGIC);
    buf[8..12].copy_from_slice(&h.chunk_size.to_le_bytes());
    buf[12..20].copy_from_slice(&h.plain_size.to_le_bytes());
    buf[20..24].copy_from_slice(&(ext_bytes.len() as u32).to_le_bytes());
    buf[24..24 + ext_bytes.len()].copy_from_slice(ext_bytes);
    buf[32..48].copy_from_slice(&h.file_salt);
    Ok(buf)
}

pub fn read_header(enc_path: &Path) -> Result<AudioEncHeader, String> {
    let mut f = File::open(enc_path).map_err(|e| format!("No se pudo abrir audio cifrado: {e}"))?;
    let mut buf = [0u8; HEADER_LEN as usize];
    f.read_exact(&mut buf)
        .map_err(|e| format!("Cabecera de audio cifrado incompleta: {e}"))?;
    if &buf[0..8] != MAGIC {
        return Err("Archivo de audio cifrado con formato inválido".into());
    }
    let chunk_size = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    if chunk_size == 0 || chunk_size > 4 * 1024 * 1024 {
        return Err("Tamaño de bloque de audio inválido".into());
    }
    let plain_size = u64::from_le_bytes(buf[12..20].try_into().unwrap());
    let ext_len = u32::from_le_bytes(buf[20..24].try_into().unwrap()) as usize;
    if ext_len == 0 || ext_len > 8 {
        return Err("Extensión de audio inválida en cabecera".into());
    }
    let ext = std::str::from_utf8(&buf[24..24 + ext_len])
        .map_err(|_| "Extensión de audio corrupta".to_string())?
        .to_string();
    let mut file_salt = [0u8; 16];
    file_salt.copy_from_slice(&buf[32..48]);
    Ok(AudioEncHeader {
        chunk_size,
        plain_size,
        ext,
        file_salt,
    })
}

pub fn encrypt_bytes_to_file(
    master_audio_key: &SecretKey,
    plain: &[u8],
    ext: &str,
    enc_path: &Path,
) -> Result<u64, String> {
    if let Some(parent) = enc_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file_salt: [u8; 16] = crypto::random_array().map_err(|e| e.to_string())?;
    let fkey = file_key(master_audio_key, &file_salt);
    let plain_size = plain.len() as u64;
    let header = AudioEncHeader {
        chunk_size: DEFAULT_CHUNK_SIZE,
        plain_size,
        ext: ext.to_ascii_lowercase(),
        file_salt,
    };
    let tmp = enc_path.with_extension("enc.tmp");
    let res = (|| -> Result<(), String> {
        let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        out.write_all(&encode_header(&header)?)
            .map_err(|e| e.to_string())?;
        let step = DEFAULT_CHUNK_SIZE as usize;
        let total_chunks = if plain.is_empty() {
            0
        } else {
            plain.len().div_ceil(step)
        };
        for (idx, chunk) in plain.chunks(step).enumerate() {
            let is_last = idx + 1 == total_chunks;
            let aad = chunk_aad(&file_salt, idx as u64, is_last);
            let sealed = crypto::seal(&fkey, &aad, chunk).map_err(|e| e.to_string())?;
            out.write_all(&sealed).map_err(|e| e.to_string())?;
        }
        out.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, enc_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(plain_size)
}

/// Cifra `plain_path` a `enc_path` (atómico) y borra el archivo plano si `remove_plain` es `true`.
pub fn encrypt_file(
    master_audio_key: &SecretKey,
    plain_path: &Path,
    enc_path: &Path,
    ext: &str,
    remove_plain: bool,
) -> Result<u64, String> {
    if let Some(parent) = enc_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let meta = fs::metadata(plain_path).map_err(|e| format!("Audio plano inexistente: {e}"))?;
    let plain_size = meta.len();
    let file_salt: [u8; 16] = crypto::random_array().map_err(|e| e.to_string())?;
    let fkey = file_key(master_audio_key, &file_salt);
    let header = AudioEncHeader {
        chunk_size: DEFAULT_CHUNK_SIZE,
        plain_size,
        ext: ext.to_ascii_lowercase(),
        file_salt,
    };

    let tmp = enc_path.with_extension("enc.tmp");
    let res = (|| -> Result<(), String> {
        let mut src = File::open(plain_path).map_err(|e| e.to_string())?;
        let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        out.write_all(&encode_header(&header)?)
            .map_err(|e| e.to_string())?;
        let step = DEFAULT_CHUNK_SIZE as usize;
        let total_chunks = if plain_size == 0 {
            0
        } else {
            plain_size.div_ceil(step as u64)
        };
        let mut buf = Zeroizing::new(vec![0u8; step]);
        let mut idx: u64 = 0;
        let mut remaining = plain_size;
        while remaining > 0 {
            let want = (remaining as usize).min(step);
            src.read_exact(&mut buf[..want])
                .map_err(|e| format!("Error leyendo audio plano: {e}"))?;
            let is_last = idx + 1 == total_chunks;
            let aad = chunk_aad(&file_salt, idx, is_last);
            let sealed = crypto::seal(&fkey, &aad, &buf[..want]).map_err(|e| e.to_string())?;
            out.write_all(&sealed).map_err(|e| e.to_string())?;
            remaining -= want as u64;
            idx += 1;
        }
        out.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, enc_path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    if remove_plain {
        let _ = fs::remove_file(plain_path);
    }
    Ok(plain_size)
}

/// Descifra exactamente el rango inclusivo `[start..=end]` en O(1) seek leyendo solo los bloques necesarios.
pub fn decrypt_range(
    master_audio_key: &SecretKey,
    enc_path: &Path,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, String> {
    let header = read_header(enc_path)?;
    if header.plain_size == 0 {
        return Ok(Vec::new());
    }
    let clamped_end = end.min(header.plain_size - 1);
    if start > clamped_end {
        return Ok(Vec::new());
    }
    let fkey = file_key(master_audio_key, &header.file_salt);
    let step = u64::from(header.chunk_size);
    let total_chunks = header.plain_size.div_ceil(step);
    let first_chunk = start / step;
    let last_chunk = clamped_end / step;
    let enc_stride = step + AEAD_OVERHEAD;

    let mut f = File::open(enc_path).map_err(|e| e.to_string())?;
    let want_len = (clamped_end - start + 1) as usize;
    let mut out = Vec::with_capacity(want_len);

    for idx in first_chunk..=last_chunk {
        let chunk_plain_start = idx * step;
        let chunk_plain_len = (header.plain_size - chunk_plain_start).min(step);
        let chunk_enc_len = (chunk_plain_len + AEAD_OVERHEAD) as usize;
        let disk_offset = HEADER_LEN + idx * enc_stride;
        f.seek(SeekFrom::Start(disk_offset))
            .map_err(|e| e.to_string())?;
        let mut sealed = vec![0u8; chunk_enc_len];
        f.read_exact(&mut sealed)
            .map_err(|e| format!("Bloque de audio cifrado truncado: {e}"))?;
        let is_last = idx + 1 == total_chunks;
        let aad = chunk_aad(&header.file_salt, idx, is_last);
        let plain = crypto::open(&fkey, &aad, &sealed)
            .map_err(|_| "Error autenticando bloque de audio cifrado".to_string())?;
        let slice_start = start.saturating_sub(chunk_plain_start) as usize;
        let slice_end = (clamped_end - chunk_plain_start + 1).min(chunk_plain_len) as usize;
        out.extend_from_slice(&plain[slice_start..slice_end]);
    }
    Ok(out)
}

/// Descifra el archivo completo en streaming por bloques a `dest_path` (para re-transcripción o resume).
pub fn decrypt_to_file(
    master_audio_key: &SecretKey,
    enc_path: &Path,
    dest_path: &Path,
) -> Result<AudioEncHeader, String> {
    let header = read_header(enc_path)?;
    let fkey = file_key(master_audio_key, &header.file_salt);
    let step = u64::from(header.chunk_size);
    let total_chunks = if header.plain_size == 0 {
        0
    } else {
        header.plain_size.div_ceil(step)
    };
    let mut src = File::open(enc_path).map_err(|e| e.to_string())?;
    src.seek(SeekFrom::Start(HEADER_LEN))
        .map_err(|e| e.to_string())?;
    let mut out = File::create(dest_path).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dest_path, fs::Permissions::from_mode(0o600));
    }
    for idx in 0..total_chunks {
        let chunk_plain_start = idx * step;
        let chunk_plain_len = (header.plain_size - chunk_plain_start).min(step);
        let mut sealed = vec![0u8; (chunk_plain_len + AEAD_OVERHEAD) as usize];
        src.read_exact(&mut sealed).map_err(|e| e.to_string())?;
        let is_last = idx + 1 == total_chunks;
        let aad = chunk_aad(&header.file_salt, idx, is_last);
        let plain = crypto::open(&fkey, &aad, &sealed)
            .map_err(|_| "Error autenticando bloque de audio cifrado".to_string())?;
        out.write_all(&plain).map_err(|e| e.to_string())?;
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_audio_roundtrip_range_seek_and_tamper_detection() {
        let dir = std::env::temp_dir().join(format!("escriba-aud-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let plain_path = dir.join("me.wav");
        let enc_path = dir.join("me.wav.enc");
        let key = SecretKey::random().unwrap();

        // 150 KB (~2.3 chunks de 64 KB)
        let original: Vec<u8> = (0..(150 * 1024)).map(|i| (i % 251) as u8).collect();
        fs::write(&plain_path, &original).unwrap();

        let sz = encrypt_file(&key, &plain_path, &enc_path, "wav", true).unwrap();
        assert_eq!(sz, original.len() as u64);
        assert!(!plain_path.exists());

        let meta = read_header(&enc_path).unwrap();
        assert_eq!(meta.plain_size, original.len() as u64);
        assert_eq!(meta.ext, "wav");

        // Rango que cruza frontera de chunk 0 -> chunk 1 -> chunk 2
        let slice = decrypt_range(&key, &enc_path, 65_000, 132_000).unwrap();
        assert_eq!(slice, &original[65_000..=132_000]);

        // Rango de 1 byte al final
        let last = decrypt_range(&key, &enc_path, original.len() as u64 - 1, original.len() as u64 - 1).unwrap();
        assert_eq!(last, &[original[original.len() - 1]]);

        // Clave incorrecta rechaza
        let wrong = SecretKey::random().unwrap();
        assert!(decrypt_range(&wrong, &enc_path, 0, 100).is_err());

        // Alteración de 1 byte en disco rechaza
        let mut tampered = fs::read(&enc_path).unwrap();
        tampered[100] ^= 0xff;
        fs::write(&enc_path, &tampered).unwrap();
        assert!(decrypt_range(&key, &enc_path, 0, 100).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
