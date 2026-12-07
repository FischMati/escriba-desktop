use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, Path as UrlPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use data_encoding::{HEXLOWER, HEXLOWER_PERMISSIVE};
use escriba_core::{crypto, identity, invite, now_ms};
use rusqlite::{Connection, OptionalExtension, params};

use crate::*;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS mailboxes (mailbox TEXT PRIMARY KEY, bytes INTEGER NOT NULL DEFAULT 0, count INTEGER NOT NULL DEFAULT 0, last_seen INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS envelopes (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, mailbox TEXT NOT NULL, data BLOB NOT NULL, created_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS envelopes_by_mailbox ON envelopes (mailbox, seq);
CREATE TABLE IF NOT EXISTS slots (id TEXT PRIMARY KEY, data BLOB NOT NULL, delete_hash TEXT NOT NULL, created_at INTEGER NOT NULL);
";

pub struct Config {
    pub max_body: usize,
    pub max_slot: usize,
    pub message_ttl_ms: i64,
    pub slot_ttl_ms: i64,
    /// Un buzón que nadie lee en este tiempo se borra con todo lo que tenga.
    pub mailbox_ttl_ms: i64,
    pub max_mailbox_messages: i64,
    pub max_mailbox_bytes: i64,
    pub max_fetch_bytes: usize,
    pub writes_per_minute: u32,
    /// Tomar la IP del cliente de `X-Forwarded-For` (solo detrás de un proxy de confianza).
    pub trust_proxy: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            max_body: MAX_MESSAGE_BYTES,
            max_slot: MAX_SLOT_BYTES,
            message_ttl_ms: 30 * 24 * 3600 * 1000,
            slot_ttl_ms: 7 * 24 * 3600 * 1000,
            mailbox_ttl_ms: 90 * 24 * 3600 * 1000,
            max_mailbox_messages: MAX_MAILBOX_MESSAGES,
            max_mailbox_bytes: MAX_MAILBOX_BYTES,
            max_fetch_bytes: MAX_FETCH_BYTES,
            writes_per_minute: 600,
            trust_proxy: false,
        }
    }
}

pub struct Relay {
    db: Mutex<Connection>,
    cfg: Config,
    buckets: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

impl Relay {
    pub fn open(db_path: Option<&Path>, cfg: Config) -> rusqlite::Result<Arc<Self>> {
        let conn = match db_path {
            Some(p) => Connection::open(p)?,
            None => Connection::open_in_memory()?,
        };
        conn.pragma_update(None, "secure_delete", "ON")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Arc::new(Relay {
            db: Mutex::new(conn),
            cfg,
            buckets: Mutex::new(HashMap::new()),
        }))
    }

    pub fn purge_expired(&self) {
        let now = now_ms();
        let db = self.db.lock().unwrap();
        let _ = db.execute("DELETE FROM envelopes WHERE created_at < ?1", params![now - self.cfg.message_ttl_ms]);
        let _ = db.execute("DELETE FROM slots WHERE created_at < ?1", params![now - self.cfg.slot_ttl_ms]);
        let _ = db.execute("DELETE FROM mailboxes WHERE last_seen < ?1", params![now - self.cfg.mailbox_ttl_ms]);
        let _ = db.execute("DELETE FROM envelopes WHERE mailbox NOT IN (SELECT mailbox FROM mailboxes)", []);
        let _ = db.execute(
            "UPDATE mailboxes SET bytes = (SELECT COALESCE(SUM(LENGTH(data)), 0) FROM envelopes e WHERE e.mailbox = mailboxes.mailbox),
                                  count = (SELECT COUNT(*) FROM envelopes e WHERE e.mailbox = mailboxes.mailbox)",
            [],
        );
        self.buckets.lock().unwrap().retain(|_, (t, _)| t.elapsed() < Duration::from_secs(60));
    }

    fn client_ip(&self, addr: SocketAddr, headers: &HeaderMap) -> IpAddr {
        if self.cfg.trust_proxy
            && let Some(v) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok())
            && let Some(ip) = v.split(',').next().and_then(|s| s.trim().parse().ok())
        {
            return ip;
        }
        addr.ip()
    }

    fn allow_write(&self, ip: IpAddr) -> bool {
        let mut b = self.buckets.lock().unwrap();
        let e = b.entry(ip).or_insert((Instant::now(), 0));
        if e.0.elapsed() > Duration::from_secs(60) {
            *e = (Instant::now(), 0);
        }
        e.1 += 1;
        e.1 <= self.cfg.writes_per_minute
    }

    fn touch_mailbox(db: &Connection, mailbox: &str) -> rusqlite::Result<()> {
        db.execute(
            "INSERT INTO mailboxes (mailbox, bytes, count, last_seen) VALUES (?1, 0, 0, ?2)
             ON CONFLICT (mailbox) DO UPDATE SET last_seen = excluded.last_seen",
            params![mailbox, now_ms()],
        )?;
        Ok(())
    }
}

pub fn router(relay: Arc<Relay>) -> Router {
    let limit = relay.cfg.max_body;
    Router::new()
        .route("/v1/health", get(|| async { "ok" }))
        .route("/v1/slots/{id}", put(put_slot).get(get_slot).delete(delete_slot))
        .route("/v1/mailboxes/{mailbox}", post(post_message).get(list_messages))
        .route("/v1/mailboxes/{mailbox}/{msg_id}", delete(delete_message))
        .layer(DefaultBodyLimit::max(limit))
        .with_state(relay)
}

/// Sirve el relay y purga lo vencido cada 10 minutos.
pub async fn serve(listener: tokio::net::TcpListener, relay: Arc<Relay>) -> std::io::Result<()> {
    let r = relay.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(600)).await;
            r.purge_expired();
        }
    });
    axum::serve(listener, router(relay).into_make_service_with_connect_info::<SocketAddr>()).await
}

type R = Arc<Relay>;

async fn put_slot(
    State(r): State<R>,
    UrlPath(id): UrlPath<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    if !valid_id(&id) {
        return StatusCode::BAD_REQUEST;
    }
    if !r.allow_write(r.client_ip(addr, &headers)) {
        return StatusCode::TOO_MANY_REQUESTS;
    }
    if body.is_empty() || body.len() > r.cfg.max_slot {
        return StatusCode::PAYLOAD_TOO_LARGE;
    }
    let Some(hash) = header(&headers, HDR_DELETE_HASH).filter(|h| h.len() == 64) else {
        return StatusCode::BAD_REQUEST;
    };
    let db = r.db.lock().unwrap();
    match db.execute(
        "INSERT OR IGNORE INTO slots (id, data, delete_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![id, body.as_ref(), hash.to_ascii_lowercase(), now_ms()],
    ) {
        Ok(1) => StatusCode::CREATED,
        Ok(_) => StatusCode::CONFLICT,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

async fn get_slot(State(r): State<R>, UrlPath(id): UrlPath<String>) -> Response {
    if !valid_id(&id) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let db = r.db.lock().unwrap();
    match db
        .query_row("SELECT data FROM slots WHERE id = ?1", params![id], |row| row.get::<_, Vec<u8>>(0))
        .optional()
    {
        Ok(Some(d)) => d.into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn delete_slot(State(r): State<R>, UrlPath(id): UrlPath<String>, headers: HeaderMap) -> StatusCode {
    let Some(token) = header(&headers, HDR_DELETE_TOKEN) else {
        return StatusCode::UNAUTHORIZED;
    };
    let db = r.db.lock().unwrap();
    let stored: Option<String> = db
        .query_row("SELECT delete_hash FROM slots WHERE id = ?1", params![id], |row| row.get(0))
        .optional()
        .unwrap_or(None);
    match stored {
        None => StatusCode::NOT_FOUND,
        Some(h) if crypto::ct_eq(h.as_bytes(), invite::delete_token_hash(&token).as_bytes()) => {
            let _ = db.execute("DELETE FROM slots WHERE id = ?1", params![id]);
            StatusCode::NO_CONTENT
        }
        Some(_) => StatusCode::FORBIDDEN,
    }
}

/// Depositar: solo en buzones activos (su dueño los leyó al menos una vez) y dentro del cupo.
async fn post_message(
    State(r): State<R>,
    UrlPath(mailbox): UrlPath<String>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !valid_id(&mailbox) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if !r.allow_write(r.client_ip(addr, &headers)) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    if body.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let len = body.len() as i64;
    let mut db = r.db.lock().unwrap();
    let Ok(tx) = db.transaction() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let usage: Option<(i64, i64)> = tx
        .query_row("SELECT bytes, count FROM mailboxes WHERE mailbox = ?1", params![mailbox], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()
        .unwrap_or(None);
    let Some((bytes, count)) = usage else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if count >= r.cfg.max_mailbox_messages || bytes + len > r.cfg.max_mailbox_bytes {
        return StatusCode::INSUFFICIENT_STORAGE.into_response();
    }
    let id = random_id();
    let ok = tx
        .execute(
            "INSERT INTO envelopes (id, mailbox, data, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, mailbox, body.as_ref(), now_ms()],
        )
        .and_then(|_| {
            tx.execute(
                "UPDATE mailboxes SET bytes = bytes + ?2, count = count + 1 WHERE mailbox = ?1",
                params![mailbox, len],
            )
        })
        .and_then(|_| tx.commit());
    match ok {
        Ok(()) => (StatusCode::CREATED, Json(serde_json::json!({ "id": id }))).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn list_messages(State(r): State<R>, UrlPath(mailbox): UrlPath<String>, headers: HeaderMap) -> Response {
    let path = format!("/v1/mailboxes/{mailbox}");
    if let Err(code) = check_auth(&headers, "GET", &path, &mailbox) {
        return code.into_response();
    }
    let rows: Vec<StoredMessage> = {
        let db = r.db.lock().unwrap();
        if Relay::touch_mailbox(&db, &mailbox).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        let mut stmt = match db.prepare("SELECT id, data FROM envelopes WHERE mailbox = ?1 ORDER BY seq LIMIT ?2") {
            Ok(s) => s,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        let it = match stmt.query_map(params![mailbox, MAX_FETCH_MESSAGES], |row| {
            Ok(StoredMessage {
                id: row.get(0)?,
                data: row.get(1)?,
            })
        }) {
            Ok(it) => it,
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
        // Página acotada por bytes (siempre al menos un mensaje).
        let mut total = 0usize;
        let mut out = Vec::new();
        for m in it.filter_map(|x| x.ok()) {
            if !out.is_empty() && total + m.data.len() > r.cfg.max_fetch_bytes {
                break;
            }
            total += m.data.len();
            out.push(m);
        }
        out
    };
    Json(rows).into_response()
}

async fn delete_message(
    State(r): State<R>,
    UrlPath((mailbox, msg_id)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> StatusCode {
    let path = format!("/v1/mailboxes/{mailbox}/{msg_id}");
    if let Err(code) = check_auth(&headers, "DELETE", &path, &mailbox) {
        return code;
    }
    let mut db = r.db.lock().unwrap();
    let Ok(tx) = db.transaction() else {
        return StatusCode::INTERNAL_SERVER_ERROR;
    };
    let _ = Relay::touch_mailbox(&tx, &mailbox);
    let len: Option<i64> = tx
        .query_row(
            "SELECT LENGTH(data) FROM envelopes WHERE mailbox = ?1 AND id = ?2",
            params![mailbox, msg_id],
            |row| row.get(0),
        )
        .optional()
        .unwrap_or(None);
    if let Some(len) = len {
        let _ = tx.execute("DELETE FROM envelopes WHERE mailbox = ?1 AND id = ?2", params![mailbox, msg_id]);
        let _ = tx.execute(
            "UPDATE mailboxes SET bytes = MAX(0, bytes - ?2), count = MAX(0, count - 1) WHERE mailbox = ?1",
            params![mailbox, len],
        );
    }
    let _ = tx.commit();
    StatusCode::NO_CONTENT
}

fn random_id() -> String {
    HEXLOWER.encode(&crypto::random_array::<16>().unwrap_or([0u8; 16]))
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

fn check_auth(h: &HeaderMap, method: &str, path: &str, mailbox: &str) -> Result<(), StatusCode> {
    if !valid_id(mailbox) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let key = header(h, HDR_KEY)
        .and_then(|k| HEXLOWER_PERMISSIVE.decode(k.as_bytes()).ok())
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let ts: i64 = header(h, HDR_TS).and_then(|t| t.parse().ok()).ok_or(StatusCode::UNAUTHORIZED)?;
    let sig = header(h, HDR_SIG)
        .and_then(|s| HEXLOWER_PERMISSIVE.decode(s.as_bytes()).ok())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    if identity::mailbox_id_for(&key) != mailbox {
        return Err(StatusCode::FORBIDDEN);
    }
    if (now_ms() - ts).abs() > AUTH_WINDOW_MS {
        return Err(StatusCode::UNAUTHORIZED);
    }
    identity::verify_with(&key, &auth_message(method, path, ts), &sig).map_err(|_| StatusCode::UNAUTHORIZED)
}
