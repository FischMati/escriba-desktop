//! Adaptador SQLCipher (`rusqlite` + `bundled-sqlcipher-vendored-openssl`) compatible con
//! la interfaz de `node:sqlite::DatabaseSync` usada por Yogurt (`store.ts`, `library/store.ts`, `backup.ts`).
//!
//! - Soporta cifrado SQLCipher 4 con clave raw hex de 256 bits (`PRAGMA key = "x'...'"`).
//! - Migra automáticamente (y atómicamente) cualquier `yogurt.db` en texto plano previo a SQLCipher sin perder sesiones.
//! - Soporta `snapshot_to` en línea vía `rusqlite::backup::Backup` manteniendo siempre el cifrado en destino.
//! - Soporta `open_sibling` con fallback transparente a lectura de backups legacy en texto plano.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use napi::{
    Env, Error, JsValue, Result, Status, ValueType,
    bindgen_prelude::{BigInt, JsObjectValue, Object, Uint8Array, Unknown},
};
use napi_derive::napi;
use rusqlite::{
    Connection, OpenFlags,
    backup::Backup,
    types::{Value, ValueRef},
};
use zeroize::Zeroizing;

const SQLITE_PLAIN_HEADER: &[u8; 16] = b"SQLite format 3\0";
const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;

fn err(msg: impl ToString) -> Error {
    Error::new(Status::GenericFailure, msg.to_string())
}

fn validate_key_hex(hex: &str) -> std::result::Result<(), String> {
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("La clave SQLCipher debe ser 64 caracteres hexadecimales (256 bits)".into());
    }
    Ok(())
}

pub fn is_plaintext_sqlite(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 16];
    matches!(f.read_exact(&mut buf), Ok(())) && &buf == SQLITE_PLAIN_HEADER
}

fn sql_quote_path(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

fn apply_key(conn: &Connection, key_hex: &str) -> std::result::Result<(), String> {
    validate_key_hex(key_hex)?;
    let pragma = Zeroizing::new(format!("PRAGMA key = \"x'{key_hex}'\";"));
    conn.execute_batch(&pragma)
        .map_err(|e| format!("Error aplicando PRAGMA key de SQLCipher: {e}"))?;
    // Verificar inmediatamente que la clave abre la base.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
        .map_err(|e| format!("No se pudo abrir la base cifrada (clave incorrecta o archivo dañado): {e}"))?;
    Ok(())
}

/// Migra in-place y de forma atómica una DB SQLite en claro a SQLCipher 4 sin perder sesiones ni FTS5.
fn migrate_plaintext_to_sqlcipher(path: &Path, key_hex: &str) -> std::result::Result<(), String> {
    validate_key_hex(key_hex)?;
    let tmp = PathBuf::from(format!("{}.sqlcipher.tmp", path.display()));
    let _ = fs::remove_file(&tmp);
    {
        let plain = Connection::open(path)
            .map_err(|e| format!("Error abriendo base previa para migración: {e}"))?;
        let _ = plain.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        let user_version: i64 = plain
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0);
        let attach_sql = Zeroizing::new(format!(
            "ATTACH DATABASE '{}' AS encrypted KEY \"x'{key_hex}'\";",
            sql_quote_path(&tmp)
        ));
        plain
            .execute_batch(&attach_sql)
            .map_err(|e| format!("Error preparando destino SQLCipher: {e}"))?;
        plain
            .query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))
            .map_err(|e| format!("Error exportando base previa a SQLCipher: {e}"))?;
        if user_version != 0 {
            let _ = plain.execute_batch(&format!("PRAGMA encrypted.user_version = {user_version};"));
        }
        plain
            .execute_batch("DETACH DATABASE encrypted;")
            .map_err(|e| format!("Error cerrando destino SQLCipher: {e}"))?;
    }
    // Verificar que el archivo cifrado resultante abre correctamente antes de reemplazar.
    {
        let verify = Connection::open(&tmp)
            .map_err(|e| format!("Error verificando base migrada: {e}"))?;
        apply_key(&verify, key_hex)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    let _ = fs::remove_file(format!("{}-wal", path.display()));
    let _ = fs::remove_file(format!("{}-shm", path.display()));
    fs::rename(&tmp, path).map_err(|e| format!("Error reemplazando base migrada: {e}"))?;
    Ok(())
}

pub fn open_connection(
    path: &str,
    key_hex: Option<&str>,
    read_only: bool,
) -> std::result::Result<Connection, String> {
    if path == ":memory:" {
        let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
        if let Some(hex) = key_hex {
            apply_key(&conn, hex)?;
        }
        return Ok(conn);
    }

    let p = Path::new(path);
    if !read_only {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if let Some(hex) = key_hex
            && p.is_file()
            && is_plaintext_sqlite(p)
        {
            migrate_plaintext_to_sqlcipher(p, hex)?;
        }
    }

    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let conn = Connection::open_with_flags(p, flags).map_err(|e| e.to_string())?;
    if !read_only {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o600));
        }
    }
    if let Some(hex) = key_hex {
        apply_key(&conn, hex)?;
    } else if read_only {
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("No se pudo leer la base de datos: {e}"))?;
    }
    Ok(conn)
}

fn js_to_sqlite_value(val: Unknown<'_>) -> Result<Value> {
    match val.get_type()? {
        ValueType::Undefined | ValueType::Null => Ok(Value::Null),
        ValueType::Boolean => {
            let b: bool = unsafe { val.cast()? };
            Ok(Value::Integer(if b { 1 } else { 0 }))
        }
        ValueType::Number => {
            let n: f64 = unsafe { val.cast()? };
            if !n.is_finite() {
                Ok(Value::Null)
            } else if n.fract() == 0.0 && n >= (i64::MIN as f64) && n <= (i64::MAX as f64) {
                Ok(Value::Integer(n as i64))
            } else {
                Ok(Value::Real(n))
            }
        }
        ValueType::BigInt => {
            let bi: BigInt = unsafe { val.cast()? };
            let (v, _) = bi.get_i64();
            Ok(Value::Integer(v))
        }
        ValueType::String => {
            let s: String = unsafe { val.cast()? };
            Ok(Value::Text(s))
        }
        ValueType::Object => {
            if val.is_typedarray()? || val.is_buffer()? {
                let bytes: Uint8Array = unsafe { val.cast()? };
                Ok(Value::Blob(bytes.to_vec()))
            } else {
                Err(err("Tipo de parámetro SQLite no soportado"))
            }
        }
        other => Err(err(format!("Tipo JS no soportado en SQLite: {other:?}"))),
    }
}

fn row_to_js_object<'env>(
    env: &'env Env,
    col_names: &[String],
    row: &rusqlite::Row<'_>,
) -> Result<Object<'env>> {
    let mut obj = Object::new(env)?;
    for (idx, name) in col_names.iter().enumerate() {
        match row.get_ref(idx).map_err(err)? {
            ValueRef::Null => {
                obj.set_named_property(name, napi::bindgen_prelude::Null)?;
            }
            ValueRef::Integer(i) => {
                if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i) {
                    obj.set_named_property(name, i as f64)?;
                } else {
                    obj.set_named_property(name, BigInt::from(i))?;
                }
            }
            ValueRef::Real(f) => {
                obj.set_named_property(name, f)?;
            }
            ValueRef::Text(bytes) => {
                let s = String::from_utf8_lossy(bytes).into_owned();
                obj.set_named_property(name, s)?;
            }
            ValueRef::Blob(bytes) => {
                obj.set_named_property(name, Uint8Array::new(bytes.to_vec()))?;
            }
        }
    }
    Ok(obj)
}

#[napi(object)]
pub struct SqlRunResult {
    pub changes: f64,
    pub last_insert_rowid: f64,
}

#[napi]
pub struct SqlCipherDb {
    conn: Mutex<Option<Connection>>,
    key_hex: Zeroizing<Option<String>>,
}

impl SqlCipherDb {
    pub fn open_internal(
        path: String,
        key_hex: Option<Zeroizing<String>>,
        read_only: bool,
    ) -> std::result::Result<Self, String> {
        let conn = open_connection(&path, key_hex.as_deref().map(String::as_str), read_only)?;
        Ok(Self {
            conn: Mutex::new(Some(conn)),
            key_hex: Zeroizing::new(key_hex.map(|z| z.to_string())),
        })
    }
}

#[napi]
impl SqlCipherDb {
    #[napi(constructor)]
    pub fn new(path: String, key_hex: Option<String>, read_only: Option<bool>) -> Result<Self> {
        let key = key_hex.filter(|k| !k.is_empty()).map(Zeroizing::new);
        Self::open_internal(path, key, read_only.unwrap_or(false)).map_err(err)
    }

    #[napi]
    pub fn exec(&self, sql: String) -> Result<()> {
        let guard = self.conn.lock().map_err(|_| err("DB lock poisoned"))?;
        let conn = guard.as_ref().ok_or_else(|| err("database is not open"))?;
        conn.execute_batch(&sql).map_err(err)
    }

    #[napi]
    pub fn run_query(&self, sql: String, params: Vec<Unknown<'_>>) -> Result<SqlRunResult> {
        let values: Vec<Value> = params
            .into_iter()
            .map(js_to_sqlite_value)
            .collect::<Result<_>>()?;
        let guard = self.conn.lock().map_err(|_| err("DB lock poisoned"))?;
        let conn = guard.as_ref().ok_or_else(|| err("database is not open"))?;
        let mut stmt = conn.prepare_cached(&sql).map_err(err)?;
        if stmt.column_count() > 0 {
            let mut rows = stmt.query(rusqlite::params_from_iter(values.iter())).map_err(err)?;
            while rows.next().map_err(err)?.is_some() {}
            return Ok(SqlRunResult {
                changes: 0.0,
                last_insert_rowid: 0.0,
            });
        }
        let changes = stmt
            .execute(rusqlite::params_from_iter(values.iter()))
            .map_err(err)?;
        let last_id = conn.last_insert_rowid();
        Ok(SqlRunResult {
            changes: changes as f64,
            last_insert_rowid: last_id as f64,
        })
    }

    #[napi]
    pub fn get_query<'env>(
        &self,
        env: &'env Env,
        sql: String,
        params: Vec<Unknown<'_>>,
    ) -> Result<Option<Object<'env>>> {
        let values: Vec<Value> = params
            .into_iter()
            .map(js_to_sqlite_value)
            .collect::<Result<_>>()?;
        let guard = self.conn.lock().map_err(|_| err("DB lock poisoned"))?;
        let conn = guard.as_ref().ok_or_else(|| err("database is not open"))?;
        let mut stmt = conn.prepare_cached(&sql).map_err(err)?;
        let col_names: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
        let mut rows = stmt.query(rusqlite::params_from_iter(values.iter())).map_err(err)?;
        if let Some(row) = rows.next().map_err(err)? {
            Ok(Some(row_to_js_object(env, &col_names, row)?))
        } else {
            Ok(None)
        }
    }

    #[napi]
    pub fn all_query<'env>(
        &self,
        env: &'env Env,
        sql: String,
        params: Vec<Unknown<'_>>,
    ) -> Result<Vec<Object<'env>>> {
        let values: Vec<Value> = params
            .into_iter()
            .map(js_to_sqlite_value)
            .collect::<Result<_>>()?;
        let guard = self.conn.lock().map_err(|_| err("DB lock poisoned"))?;
        let conn = guard.as_ref().ok_or_else(|| err("database is not open"))?;
        let mut stmt = conn.prepare_cached(&sql).map_err(err)?;
        let col_names: Vec<String> = stmt.column_names().into_iter().map(str::to_owned).collect();
        let mut rows = stmt.query(rusqlite::params_from_iter(values.iter())).map_err(err)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(err)? {
            out.push(row_to_js_object(env, &col_names, row)?);
        }
        Ok(out)
    }

    /// Copia en línea la DB actual a `dest_path` preservando el cifrado SQLCipher (nunca escribe en claro).
    #[napi]
    pub fn snapshot_to(&self, dest_path: String) -> Result<()> {
        let guard = self.conn.lock().map_err(|_| err("DB lock poisoned"))?;
        let src = guard.as_ref().ok_or_else(|| err("database is not open"))?;
        let dst_path = Path::new(&dest_path);
        let _ = fs::remove_file(dst_path);
        let mut dst = open_connection(
            &dest_path,
            self.key_hex.as_deref(),
            false,
        )
        .map_err(err)?;
        {
            let backup = Backup::new(src, &mut dst).map_err(err)?;
            backup
                .run_to_completion(256, Duration::from_millis(5), None)
                .map_err(err)?;
        }
        Ok(())
    }

    /// Abre otra DB con la misma clave SQLCipher (p. ej. snapshot de backup).
    /// En modo `readOnly`, si el archivo de origen es SQLite en claro (backup legacy de Yogurt), lo abre también sin perder datos.
    /// Si el archivo fue cifrado con la clave de otra bóveda distinta, devuelve un error claro en español.
    #[napi]
    pub fn open_sibling(&self, sibling_path: String, read_only: Option<bool>) -> Result<SqlCipherDb> {
        let ro = read_only.unwrap_or(false);
        let p = Path::new(&sibling_path);
        let plain = is_plaintext_sqlite(p);
        let use_key = if ro && plain {
            None
        } else {
            self.key_hex.as_ref().map(|k| Zeroizing::new(k.clone()))
        };
        SqlCipherDb::open_internal(sibling_path, use_key, ro).map_err(|e| {
            if ro && !plain && self.key_hex.is_some() {
                err(
                    "Este respaldo pertenece a otra bóveda cifrada de Escriba (clave distinta). Para migrar sesiones entre bóvedas usá la sincronización E2EE o restaurá tu código de recuperación.",
                )
            } else {
                err(e)
            }
        })
    }

    #[napi]
    pub fn is_encrypted(&self) -> bool {
        self.key_hex.is_some()
    }

    #[napi]
    pub fn close(&self) -> Result<()> {
        let mut guard = self.conn.lock().map_err(|_| err("DB lock poisoned"))?;
        if let Some(conn) = guard.take() {
            conn.close().map_err(|(_, e)| err(e))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlcipher_encrypts_at_rest_and_rejects_wrong_key() {
        let dir = std::env::temp_dir().join(format!("escriba-sqlcipher-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");
        let key_a = "a1".repeat(32);
        let key_b = "b2".repeat(32);

        {
            let conn = open_connection(db_path.to_str().unwrap(), Some(&key_a), false).unwrap();
            conn.execute_batch(
                "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);
                 CREATE VIRTUAL TABLE notes_fts USING fts5(body);
                 INSERT INTO notes (body) VALUES ('clonazepam recetado por Farid');
                 INSERT INTO notes_fts (body) VALUES ('clonazepam recetado por Farid');",
            )
            .unwrap();
        }

        // En disco NO debe ser SQLite en claro ni contener el texto.
        assert!(!is_plaintext_sqlite(&db_path));
        let raw = fs::read(&db_path).unwrap();
        assert!(!raw.windows(10).any(|w| w == b"clonazepam"));

        // Con otra clave o sin clave debe fallar.
        assert!(open_connection(db_path.to_str().unwrap(), Some(&key_b), true).is_err());
        assert!(open_connection(db_path.to_str().unwrap(), None, true).is_err());

        // Con la clave correcta lee tanto tabla como FTS5.
        let conn = open_connection(db_path.to_str().unwrap(), Some(&key_a), true).unwrap();
        let body: String = conn
            .query_row("SELECT body FROM notes_fts WHERE notes_fts MATCH 'clonazepam'", [], |r| r.get(0))
            .unwrap();
        assert!(body.contains("Farid"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plaintext_sqlite_auto_migrates_to_sqlcipher_without_data_loss() {
        let dir = std::env::temp_dir().join(format!("escriba-migrate-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("yogurt.db");
        let key = "1f".repeat(32);

        {
            let plain = Connection::open(&db_path).unwrap();
            plain
                .execute_batch(
                    "PRAGMA journal_mode = WAL;
                     PRAGMA user_version = 7;
                     CREATE TABLE meetings (id TEXT PRIMARY KEY, title TEXT);
                     INSERT INTO meetings VALUES ('m1', 'Sesión previa importante');",
                )
                .unwrap();
        }
        assert!(is_plaintext_sqlite(&db_path));

        // Abrir con clave SQLCipher migra automáticamente sin perder la sesión previa.
        let conn = open_connection(db_path.to_str().unwrap(), Some(&key), false).unwrap();
        assert!(!is_plaintext_sqlite(&db_path));
        let title: String = conn
            .query_row("SELECT title FROM meetings WHERE id = 'm1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "Sesión previa importante");
        let uv: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(uv, 7);

        let _ = fs::remove_dir_all(&dir);
    }
}
