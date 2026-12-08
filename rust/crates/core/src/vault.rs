//! Bóveda local cifrada sobre SQLite.
//!
//! Jerarquía de claves:
//!   contraseña --Argon2id--> + secreto del llavero del SO --HKDF--> KEK
//!   KEK envuelve la clave maestra (MK, aleatoria). Un código de recuperación también la envuelve.
//!   MK --HKDF--> clave de registros / clave de envoltura de claves de sesión
//!   Cada sesión tiene su propia clave aleatoria (compartible con la otra persona).
//!
//! En disco solo hay: ids aleatorios, tipo de registro y blobs AEAD atados (AAD) a su
//! tipo+id, para que no se puedan intercambiar entre filas. Borrar una sesión borra su
//! clave: los restos que queden en el SSD son irrecuperables (crypto-shredding).

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    Error, Result, codes,
    crypto::{self, KdfParams, SecretKey},
    identity::{self, Identity},
    invite::{InviteOffer, InviteSecrets},
    model::*,
    now_ms,
    protocol::{self, Body, Message},
};

#[path = "vault_audio.rs"]
mod audio_storage;
pub use audio_storage::{AudioInfo, AUDIO_RATE, MAX_AUDIO_FRAMES};

#[path = "vault_speakers.rs"]
mod speaker_storage;
#[path = "vault_division.rs"]
mod division_storage;
#[path = "vault_split_requests.rs"]
mod split_requests;
#[path = "vault_division_delivery.rs"]
mod division_delivery;

const VAULT_VERSION: u32 = 1;
const RECOVERY_LEN: usize = 30;
const MIN_PASSPHRASE_CHARS: usize = 10;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS header (id INTEGER PRIMARY KEY CHECK (id = 1), data BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS records (kind TEXT NOT NULL, id TEXT NOT NULL, body BLOB NOT NULL, PRIMARY KEY (kind, id));
CREATE TABLE IF NOT EXISTS meeting_keys (meeting_id TEXT PRIMARY KEY, wrapped BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS audio_clips (meeting_id TEXT NOT NULL, idx INTEGER NOT NULL, header BLOB NOT NULL, body BLOB NOT NULL, PRIMARY KEY (meeting_id, idx));
CREATE TABLE IF NOT EXISTS segments (meeting_id TEXT NOT NULL, seq INTEGER NOT NULL, body BLOB NOT NULL, PRIMARY KEY (meeting_id, seq));
CREATE TABLE IF NOT EXISTS call_names (meeting_id TEXT NOT NULL, seq INTEGER NOT NULL, body BLOB NOT NULL, PRIMARY KEY (meeting_id, seq));
CREATE TABLE IF NOT EXISTS speaker_notes (meeting_id TEXT PRIMARY KEY, body BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS seen (msg_id TEXT PRIMARY KEY, at INTEGER NOT NULL);
";

#[derive(Serialize, Deserialize)]
struct Header {
    version: u32,
    kdf: KdfParams,
    salt: [u8; 16],
    #[serde(with = "b64")]
    wrapped_mk: Vec<u8>,
    #[serde(with = "b64")]
    wrapped_mk_recovery: Vec<u8>,
    created_at: i64,
}

/// Resultado de procesar un sobre entrante (para notificar a la UI).
#[derive(Debug)]
pub enum Incoming {
    DeliveryConfirmed,
    /// Alguien usó una invitación nuestra: contacto agregado. Borrar la oferta del relay.
    Paired { contact: Contact, invite_id: String, delete_token: String },
    PairConfirmed { contact: Contact },
    MeetingShared { meeting: Meeting, from: Contact },
    MeetingUpdated { meeting_id: Uuid },
    Segments { meeting_id: Uuid, count: usize },
    SummaryShared { meeting_id: Uuid, from: Contact },
}

pub struct CreatedInvite {
    pub invite_id: String,
    pub display_code: String,
    pub sealed_offer: Vec<u8>,
    pub delete_token: String,
}

pub struct Vault;

impl Vault {
    pub fn exists(path: &Path) -> bool {
        path.exists()
    }

    /// Crea la bóveda. Devuelve el código de recuperación (mostrar una sola vez).
    pub fn create(
        path: &Path,
        passphrase: &str,
        device_secret: &[u8],
        profile: Profile,
        kdf: KdfParams,
    ) -> Result<(UnlockedVault, String)> {
        check_passphrase(passphrase)?;
        if path.exists() {
            return Err(Error::AlreadyExists);
        }
        create_private_file(path)?;
        let conn = open_db(path)?;

        let mk = SecretKey::random()?;
        let salt: [u8; 16] = crypto::random_array()?;
        let kek = derive_kek(passphrase, device_secret, &salt, kdf)?;
        let recovery_code = codes::random_symbols(RECOVERY_LEN)?;
        let header = Header {
            version: VAULT_VERSION,
            kdf,
            salt,
            wrapped_mk: crypto::seal(&kek, b"escriba/v1/mk", mk.expose())?,
            wrapped_mk_recovery: crypto::seal(&recovery_kek(&recovery_code), b"escriba/v1/mk-recovery", mk.expose())?,
            created_at: now_ms(),
        };
        conn.execute("INSERT INTO header (id, data) VALUES (1, ?1)", params![serde_json::to_vec(&header)?])?;

        let identity = Identity::generate()?;
        let vault = UnlockedVault::new(conn, mk, identity, profile, path)?;
        vault.put_raw("identity", "self", &vault.identity.to_secret_bytes())?;
        vault.put("profile", "self", &vault.profile)?;
        Ok((vault, codes::group(&recovery_code)))
    }

    pub fn unlock(path: &Path, passphrase: &str, device_secret: &[u8]) -> Result<UnlockedVault> {
        if !path.exists() {
            return Err(Error::NotFound("bóveda"));
        }
        let conn = open_db(path)?;
        let header = read_header(&conn)?;
        let kek = derive_kek(passphrase, device_secret, &header.salt, header.kdf)?;
        let mk_bytes = crypto::open(&kek, b"escriba/v1/mk", &header.wrapped_mk).map_err(|_| Error::BadPassphrase)?;
        UnlockedVault::load(conn, SecretKey::from_slice(&mk_bytes)?, path)
    }

    /// Comprueba que una contraseña cumpla el largo mínimo antes de tocar el llavero o el disco.
    pub fn check_passphrase(passphrase: &str) -> Result<()> {
        check_passphrase(passphrase)
    }

    /// Comprueba un código de recuperación sin modificar nada (ni el disco ni el llavero).
    pub fn check_recovery(path: &Path, recovery_code: &str) -> Result<()> {
        if !path.exists() {
            return Err(Error::NotFound("bóveda"));
        }
        let code = codes::normalize(recovery_code, RECOVERY_LEN)?;
        let conn = open_db(path)?;
        let header = read_header(&conn)?;
        crypto::open(&recovery_kek(&code), b"escriba/v1/mk-recovery", &header.wrapped_mk_recovery)
            .map(|_| ())
            .map_err(|_| Error::InvalidCode)
    }

    /// Recupera con el código impreso (p. ej. si se perdió el llavero) y fija una nueva contraseña.
    pub fn recover(path: &Path, recovery_code: &str, new_passphrase: &str, device_secret: &[u8]) -> Result<UnlockedVault> {
        check_passphrase(new_passphrase)?;
        if !path.exists() {
            return Err(Error::NotFound("bóveda"));
        }
        let code = codes::normalize(recovery_code, RECOVERY_LEN)?;
        let conn = open_db(path)?;
        let header = read_header(&conn)?;
        let mk_bytes = crypto::open(&recovery_kek(&code), b"escriba/v1/mk-recovery", &header.wrapped_mk_recovery)
            .map_err(|_| Error::InvalidCode)?;
        let vault = UnlockedVault::load(conn, SecretKey::from_slice(&mk_bytes)?, path)?;
        vault.change_passphrase(new_passphrase, device_secret)?;
        Ok(vault)
    }
}

fn check_passphrase(p: &str) -> Result<()> {
    if p.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(Error::WeakPassphrase);
    }
    Ok(())
}

fn derive_kek(passphrase: &str, device_secret: &[u8], salt: &[u8], kdf: KdfParams) -> Result<SecretKey> {
    let normalized = Zeroizing::new(passphrase.nfkc().collect::<String>());
    let pw = crypto::argon2id(normalized.as_bytes(), salt, kdf)?;
    let mut ikm = Zeroizing::new(Vec::with_capacity(32 + device_secret.len()));
    ikm.extend_from_slice(pw.expose());
    ikm.extend_from_slice(device_secret);
    Ok(crypto::hkdf(Some(b"escriba/v1/kek"), &ikm, b"kek"))
}

fn recovery_kek(code: &str) -> SecretKey {
    crypto::hkdf(Some(b"escriba/v1/recovery"), code.as_bytes(), b"recovery-kek")
}

fn create_private_file(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Error::Format(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path).map_err(|e| Error::Format(e.to_string()))?;
    Ok(())
}

fn open_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    // Sobrescribir con ceros lo borrado, nada de archivos temporales, journal clásico.
    conn.pragma_update(None, "secure_delete", "ON")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "journal_mode", "DELETE")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

fn read_header(conn: &Connection) -> Result<Header> {
    let data: Vec<u8> = conn
        .query_row("SELECT data FROM header WHERE id = 1", [], |r| r.get(0))
        .optional()?
        .ok_or(Error::NotFound("cabecera de la bóveda"))?;
    let header: Header = serde_json::from_slice(&data)?;
    if header.version != VAULT_VERSION {
        return Err(Error::Format(format!("versión de bóveda {}", header.version)));
    }
    Ok(header)
}

fn record_aad(kind: &str, id: &str) -> Vec<u8> {
    format!("escriba/v1/record\0{kind}\0{id}").into_bytes()
}

fn segment_aad(meeting_id: &Uuid, seq: u32) -> Vec<u8> {
    format!("escriba/v1/segment\0{meeting_id}\0{seq}").into_bytes()
}

fn meeting_key_aad(meeting_id: &Uuid) -> Vec<u8> {
    format!("escriba/v1/meeting-key\0{meeting_id}").into_bytes()
}

fn clean_name(s: &str) -> String {
    s.trim().chars().filter(|c| !c.is_control()).take(80).collect()
}

/// URL de un relay: `https://` con host, sin usuario, consulta ni fragmento (la app le agrega las
/// rutas). `http://` solo en builds de desarrollo y solo hacia este equipo (`localhost`,
/// `127.0.0.1`, `[::1]`): en una versión distribuida, la URL que manda otra persona al
/// vincularse nunca hace viajar los sobres sin cifrar ni los apunta a un puerto de este equipo.
/// Se interpreta con el mismo parser que usa el cliente HTTP, así que `http://localhost.otro`
/// o `http://localhost@otro` se ven como lo que son: otro host.
pub fn valid_relay_url(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    if !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return false;
    }
    match (u.scheme(), u.host()) {
        ("https", Some(_)) => true,
        ("http", Some(host)) => cfg!(debug_assertions) && is_loopback(&host),
        _ => false,
    }
}

fn is_loopback(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// Bóveda abierta. Al soltarse (bloqueo) las claves se borran de memoria.
pub struct UnlockedVault {
    conn: Connection,
    mk: SecretKey,
    k_records: SecretKey,
    k_meeting_keys: SecretKey,
    identity: Identity,
    profile: Profile,
    path: PathBuf,
}

impl UnlockedVault {
    fn new(conn: Connection, mk: SecretKey, identity: Identity, profile: Profile, path: &Path) -> Result<Self> {
        Ok(UnlockedVault {
            k_records: mk.derive(b"escriba/v1/records"),
            k_meeting_keys: mk.derive(b"escriba/v1/meeting-keys"),
            mk,
            conn,
            identity,
            profile,
            path: path.to_path_buf(),
        })
    }

    fn load(conn: Connection, mk: SecretKey, path: &Path) -> Result<Self> {
        let k_records = mk.derive(b"escriba/v1/records");
        let id_bytes = get_raw(&conn, &k_records, "identity", "self")?.ok_or(Error::NotFound("identidad"))?;
        let identity = Identity::from_secret_bytes(&id_bytes)?;
        let profile: Profile = serde_json::from_slice(
            &get_raw(&conn, &k_records, "profile", "self")?.ok_or(Error::NotFound("perfil"))?,
        )?;
        drop(k_records);
        Self::new(conn, mk, identity, profile, path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Deriva una subclave determinística desde la clave maestra (MK).
    /// Se mantiene estable frente a cambios de contraseña o recuperación con código.
    pub fn derive_subkey(&self, info: &[u8]) -> SecretKey {
        self.mk.derive(info)
    }

    pub fn update_profile_name(&mut self, name: &str) -> Result<()> {
        self.profile.display_name = clean_name(name);
        self.put("profile", "self", &self.profile)
    }

    /// Re-envuelve la clave maestra con una nueva contraseña (la MK no cambia).
    pub fn change_passphrase(&self, new_passphrase: &str, device_secret: &[u8]) -> Result<()> {
        check_passphrase(new_passphrase)?;
        let mut header = read_header(&self.conn)?;
        header.salt = crypto::random_array()?;
        let kek = derive_kek(new_passphrase, device_secret, &header.salt, header.kdf)?;
        header.wrapped_mk = crypto::seal(&kek, b"escriba/v1/mk", self.mk.expose())?;
        self.conn.execute("UPDATE header SET data = ?1 WHERE id = 1", params![serde_json::to_vec(&header)?])?;
        Ok(())
    }

    // ---------- registros genéricos ----------

    fn put_raw(&self, kind: &str, id: &str, plain: &[u8]) -> Result<()> {
        let body = crypto::seal(&self.k_records, &record_aad(kind, id), plain)?;
        self.conn.execute(
            "INSERT INTO records (kind, id, body) VALUES (?1, ?2, ?3)
             ON CONFLICT (kind, id) DO UPDATE SET body = excluded.body",
            params![kind, id, body],
        )?;
        Ok(())
    }

    fn put<T: Serialize>(&self, kind: &str, id: &str, value: &T) -> Result<()> {
        let plain = Zeroizing::new(serde_json::to_vec(value)?);
        self.put_raw(kind, id, &plain)
    }

    fn get<T: DeserializeOwned>(&self, kind: &str, id: &str) -> Result<Option<T>> {
        match get_raw(&self.conn, &self.k_records, kind, id)? {
            Some(plain) => Ok(Some(serde_json::from_slice(&plain)?)),
            None => Ok(None),
        }
    }

    fn list<T: DeserializeOwned>(&self, kind: &str) -> Result<Vec<T>> {
        // rowid = orden de inserción (la bandeja de salida depende de esto).
        let mut stmt = self.conn.prepare("SELECT id, body FROM records WHERE kind = ?1 ORDER BY rowid")?;
        let rows = stmt.query_map(params![kind], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (id, body) = row?;
            let plain = crypto::open(&self.k_records, &record_aad(kind, &id), &body)?;
            out.push(serde_json::from_slice(&plain)?);
        }
        Ok(out)
    }

    fn delete(&self, kind: &str, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM records WHERE kind = ?1 AND id = ?2", params![kind, id])?;
        Ok(())
    }

    // ---------- ajustes de la app (estructura definida por la app) ----------

    pub fn settings<T: DeserializeOwned + Default>(&self) -> Result<T> {
        Ok(self.get("settings", "app")?.unwrap_or_default())
    }

    pub fn save_settings<T: Serialize>(&self, s: &T) -> Result<()> {
        self.put("settings", "app", s)
    }

    // ---------- contactos ----------

    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let mut v: Vec<Contact> = self.list("contact")?;
        v.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
        Ok(v)
    }

    pub fn contact(&self, id: &Uuid) -> Result<Contact> {
        self.get("contact", &id.to_string())?.ok_or(Error::NotFound("contacto"))
    }

    fn contact_by_sign_pk(&self, pk: &[u8; 32]) -> Result<Option<Contact>> {
        Ok(self.list::<Contact>("contact")?.into_iter().find(|c| &c.identity.sign_pk == pk))
    }

    fn save_contact(&self, c: &Contact) -> Result<()> {
        self.put("contact", &c.id.to_string(), c)
    }

    pub fn set_contact_verified(&self, id: &Uuid, verified: bool) -> Result<Contact> {
        let mut c = self.contact(id)?;
        c.verified = verified;
        self.save_contact(&c)?;
        Ok(c)
    }

    pub fn rename_contact(&self, id: &Uuid, name: &str) -> Result<Contact> {
        let mut c = self.contact(id)?;
        c.display_name = clean_name(name);
        self.save_contact(&c)?;
        Ok(c)
    }

    /// Elimina el contacto, lo quita de las sesiones propias y descarta lo que tenía pendiente de envío.
    pub fn delete_contact(&self, id: &Uuid) -> Result<()> {
        let mailbox = self.contact(id).ok().map(|c| c.identity.mailbox_id());
        for mut m in self.meetings()? {
            if self.is_mine(&m) && m.shared_with.contains(id) {
                m.shared_with.retain(|x| x != id);
                self.put("meeting", &m.id.to_string(), &m)?;
            }
        }
        if let Some(mb) = mailbox {
            for item in self.outbox()? {
                if item.mailbox == mb {
                    self.outbox_done(&item.id)?;
                }
            }
        }
        self.forget_requests_from(*id)?;
        self.forget_split_deliveries(*id)?;
        self.delete("contact", &id.to_string())
    }

    pub fn safety_number(&self, contact: &Contact) -> String {
        codes::safety_number(&self.identity.public().fingerprint(), &contact.identity.fingerprint())
    }

    // ---------- invitaciones ----------

    pub fn create_invite(&self, relay_url: &str, label: Option<String>) -> Result<CreatedInvite> {
        if !valid_relay_url(relay_url) {
            return Err(Error::Format("URL de relay inválida (se requiere https)".into()));
        }
        let secrets = InviteSecrets::generate()?;
        let offer = InviteOffer {
            identity: self.identity.public().clone(),
            display_name: self.profile.display_name.clone(),
            relay_url: relay_url.to_string(),
            created_at: now_ms(),
        };
        let rec = InviteRecord {
            invite_id: secrets.invite_id.clone(),
            code: secrets.code().to_string(),
            label: label.map(|l| clean_name(&l)),
            relay_url: relay_url.to_string(),
            created_at: now_ms(),
        };
        self.put("invite", &rec.invite_id, &rec)?;
        Ok(CreatedInvite {
            invite_id: secrets.invite_id.clone(),
            display_code: secrets.display_code(),
            sealed_offer: secrets.seal_offer(&offer)?,
            delete_token: secrets.delete_token.clone(),
        })
    }

    pub fn invite_code(&self, invite_id: &str) -> Result<Option<String>> {
        let record: Option<InviteRecord> = self.get("invite", invite_id)?;
        Ok(record.map(|invite| crate::codes::group(&invite.code)))
    }

    pub fn invites(&self) -> Result<Vec<InviteRecord>> {
        let mut v: Vec<InviteRecord> = self.list("invite")?;
        v.sort_by_key(|i| std::cmp::Reverse(i.created_at));
        Ok(v)
    }

    /// Cancela una invitación. Devuelve el token para borrar la oferta del relay.
    pub fn cancel_invite(&self, invite_id: &str) -> Result<Option<String>> {
        let rec: Option<InviteRecord> = self.get("invite", invite_id)?;
        self.delete("invite", invite_id)?;
        Ok(match rec {
            Some(r) => Some(InviteSecrets::from_code(&r.code)?.delete_token.clone()),
            None => None,
        })
    }

    /// Lado de quien recibe el código: con la oferta ya descifrada, agrega el contacto
    /// (pendiente) y encola la solicitud de vinculación.
    pub fn accept_offer(&self, secrets: &InviteSecrets, offer: &InviteOffer, my_relay_url: &str) -> Result<Contact> {
        if offer.identity == *self.identity.public() {
            return Err(Error::Forbidden("es tu propia invitación"));
        }
        if !valid_relay_url(&offer.relay_url) || !valid_relay_url(my_relay_url) {
            return Err(Error::Format("URL de relay inválida".into()));
        }
        let contact = match self.contact_by_sign_pk(&offer.identity.sign_pk)? {
            Some(c) => c,
            None => {
                let c = Contact {
                    id: Uuid::new_v4(),
                    display_name: clean_name(&offer.display_name),
                    identity: offer.identity.clone(),
                    relay_url: offer.relay_url.clone(),
                    status: ContactStatus::Pending,
                    verified: false,
                    paired_at: now_ms(),
                };
                self.save_contact(&c)?;
                c
            }
        };
        self.queue(
            &contact,
            Body::PairRequest {
                invite_id: secrets.invite_id.clone(),
                proof: secrets.proof_for(self.identity.public()).to_vec(),
                display_name: self.profile.display_name.clone(),
                relay_url: my_relay_url.to_string(),
            },
        )?;
        Ok(contact)
    }

    // ---------- sesiones ----------

    pub fn create_meeting(&self, title: &str, language: &str, share_with: &[Uuid]) -> Result<Meeting> {
        let mut contacts = Vec::new();
        for id in share_with {
            let c = self.contact(id)?;
            if c.status != ContactStatus::Active {
                return Err(Error::Forbidden("el contacto todavía no confirmó la vinculación"));
            }
            contacts.push(c);
        }
        let meeting = Meeting {
            id: Uuid::new_v4(),
            title: clean_name(title),
            created_at: now_ms(),
            started_at: None,
            ended_at: None,
            owner: self.identity.public().sign_pk,
            shared_with: share_with.to_vec(),
            language: language.to_string(),
            status: MeetingStatus::Draft,
            partial_transcript: false,
            input_gaps: Vec::new(),
            division: Default::default(),
            revision: 0,
        };
        let key = SecretKey::random()?;
        self.store_meeting_key(&meeting.id, &key)?;
        self.put("meeting", &meeting.id.to_string(), &meeting)?;
        for c in &contacts {
            let mut key_copy = key.expose().to_vec();
            let r = self.queue(
                c,
                Body::MeetingShare {
                    meeting: shared_view(&meeting),
                    meeting_key: key_copy.clone(),
                },
            );
            key_copy.zeroize();
            r?;
        }
        Ok(meeting)
    }

    /// Crea (o recupera si ya existe) una sesión local en `vault.db` usando un UUID específico
    /// proveniente de `yogurt.db`, manteniendo intacto el schema de `yogurt.db`.
    pub fn ensure_local_meeting_with_id(
        &self,
        id: Uuid,
        title: &str,
        language: &str,
        started_at: i64,
        ended_at: Option<i64>,
    ) -> Result<Meeting> {
        if let Ok(existing) = self.meeting(&id) {
            return Ok(existing);
        }
        let meeting = Meeting {
            id,
            title: clean_name(title),
            created_at: started_at,
            started_at: Some(started_at),
            ended_at,
            owner: self.identity.public().sign_pk,
            shared_with: Vec::new(),
            language: language.to_string(),
            status: MeetingStatus::Ended,
            partial_transcript: false,
            input_gaps: Vec::new(),
            division: Default::default(),
            revision: 0,
        };
        let key = SecretKey::random()?;
        self.store_meeting_key(&meeting.id, &key)?;
        self.put("meeting", &meeting.id.to_string(), &meeting)?;
        Ok(meeting)
    }

    /// Comparte una sesión existente con contactos activos nuevos, enviando la clave de sesión
    /// envuelta por HPKE + metadatos + segmentos firmados Ed25519 ya guardados.
    pub fn share_existing_meeting(&self, meeting_id: &Uuid, contact_ids: &[Uuid]) -> Result<Meeting> {
        let mut meeting = self.meeting(meeting_id)?;
        if !self.is_mine(&meeting) {
            return Err(Error::Forbidden("solo quien grabó puede compartir la sesión"));
        }
        let key = self.meeting_key(meeting_id)?;
        let segs = self.segments(meeting_id)?;
        let notes = self.speaker_notes(meeting_id).unwrap_or_default();
        let call_names: Vec<(u32, String)> = notes.call_names.into_iter().collect();

        let mut added = Vec::new();
        for cid in contact_ids {
            if meeting.shared_with.contains(cid) {
                continue;
            }
            let c = self.contact(cid)?;
            if c.status != ContactStatus::Active {
                return Err(Error::Forbidden("el contacto todavía no confirmó la vinculación"));
            }
            added.push(c);
        }
        for c in &added {
            meeting.shared_with.push(c.id);
        }
        self.put("meeting", &meeting.id.to_string(), &meeting)?;

        for c in &added {
            let mut key_copy = key.expose().to_vec();
            let r = self.queue(
                c,
                Body::MeetingShare {
                    meeting: shared_view(&meeting),
                    meeting_key: key_copy.clone(),
                },
            );
            key_copy.zeroize();
            r?;
            if !segs.is_empty() {
                self.queue(
                    c,
                    Body::Segments {
                        meeting_id: *meeting_id,
                        segments: segs.clone(),
                        call_names: call_names.clone(),
                    },
                )?;
            }
            if let Ok(Some(sel_id)) = self.selected_summary(meeting_id)
                && let Ok(sum) = self.summary(&sel_id)
                && sum.shared
                && sum.author == self.identity.public().sign_pk
            {
                let outgoing = Summary { speaker_revision: None, ..sum };
                self.queue(c, Body::SummaryShare { summary: outgoing })?;
            }
        }
        Ok(meeting)
    }

    pub fn meetings(&self) -> Result<Vec<Meeting>> {
        let mut v: Vec<Meeting> = self.list("meeting")?;
        v.sort_by_key(|m| std::cmp::Reverse(m.created_at));
        Ok(v)
    }

    pub fn meeting(&self, id: &Uuid) -> Result<Meeting> {
        self.get("meeting", &id.to_string())?.ok_or(Error::NotFound("sesión"))
    }

    pub fn is_mine(&self, m: &Meeting) -> bool {
        m.owner == self.identity.public().sign_pk
    }

    fn save_meeting_and_notify(&self, m: &mut Meeting) -> Result<()> {
        m.revision += 1;
        self.put("meeting", &m.id.to_string(), m)?;
        if self.is_mine(m) {
            for id in &m.shared_with {
                self.queue(
                    &self.contact(id)?,
                    Body::MeetingUpdate {
                        revision: m.revision,
                        meeting_id: m.id,
                        title: m.title.clone(),
                        started_at: m.started_at,
                        ended_at: m.ended_at,
                        status: m.status,
                        long_resumes: m.division.resumes.iter()
                            .filter(|(_, r)| r.pause_ms() >= crate::division::LONG_PAUSE_MS)
                            .map(|(&seq, r)| (seq, r.clone())).collect(),
                    },
                )?;
            }
        }
        Ok(())
    }

    pub fn rename_meeting(&self, id: &Uuid, title: &str) -> Result<Meeting> {
        let tx = self.conn.unchecked_transaction()?;
        let mut m = self.meeting(id)?;
        if !self.is_mine(&m) {
            return Err(Error::Forbidden("solo quien transcribe puede renombrar la sesión"));
        }
        m.title = clean_name(title);
        self.save_meeting_and_notify(&mut m)?;
        tx.commit()?;
        Ok(m)
    }

    pub fn start_meeting(&self, id: &Uuid) -> Result<Meeting> {
        let tx = self.conn.unchecked_transaction()?;
        let mut m = self.meeting(id)?;
        if !self.is_mine(&m) {
            return Err(Error::Forbidden("solo quien creó la sesión puede grabarla"));
        }
        let now = now_ms();
        if m.status == MeetingStatus::Ended {
            let seq = self.next_seq(&m)?;
            if seq > 0 {
                m.division.record_resume(seq, m.ended_at, now);
            }
        }
        m.status = MeetingStatus::Recording;
        m.started_at.get_or_insert(now);
        self.save_meeting_and_notify(&mut m)?;
        tx.commit()?;
        Ok(m)
    }

    pub fn end_meeting(&self, id: &Uuid) -> Result<Meeting> {
        self.finish_recording(id, false)
    }

    pub fn finish_recording(&self, id: &Uuid, partial: bool) -> Result<Meeting> {
        self.finish_with_input_gaps(id, partial, Vec::new())
    }

    pub fn finish_with_input_gaps(&self, id: &Uuid, partial: bool, gaps: Vec<InputGap>) -> Result<Meeting> {
        self.finish_recording_at(id, partial, gaps, now_ms())
    }

    pub fn finish_recording_at(&self, id: &Uuid, partial: bool, gaps: Vec<InputGap>, stopped_at: i64) -> Result<Meeting> {
        let tx = self.conn.unchecked_transaction()?;
        let mut m = self.meeting(id)?;
        if !self.is_mine(&m) {
            return Err(Error::Forbidden("solo quien creó la sesión puede terminarla"));
        }
        m.partial_transcript |= partial || !gaps.is_empty();
        m.input_gaps.extend(gaps);
        m.status = MeetingStatus::Ended;
        m.ended_at = Some(stopped_at);
        self.save_meeting_and_notify(&mut m)?;
        tx.commit()?;
        Ok(m)
    }

    /// Borra la sesión de ESTE dispositivo: clave, segmentos, resúmenes y chat.
    /// La copia de la otra persona es suya y no se puede borrar a distancia.
    pub fn delete_meeting(&self, id: &Uuid) -> Result<()> {
        self.meeting(id)?;
        let sid = id.to_string();
        let tx = self.conn.unchecked_transaction()?;
        self.forget_meeting_requests(*id)?;
        self.delete("summary-selection", &sid)?;
        self.delete("voice-profiles", &sid)?;
        for s in self.summaries(id)? {
            self.delete("summary", &s.id.to_string())?;
        }
        for t in self.chat(id)? {
            self.delete("chat", &t.id.to_string())?;
        }
        tx.execute("DELETE FROM audio_clips WHERE meeting_id = ?1", params![sid])?;
        tx.execute("DELETE FROM meeting_keys WHERE meeting_id = ?1", params![sid])?;
        tx.execute("DELETE FROM call_names WHERE meeting_id = ?1", params![sid])?;
        tx.execute("DELETE FROM speaker_notes WHERE meeting_id = ?1", params![sid])?;
        tx.execute("DELETE FROM segments WHERE meeting_id = ?1", params![sid])?;
        tx.execute("DELETE FROM records WHERE kind = 'meeting' AND id = ?1", params![sid])?;
        tx.commit()?;
        // Lo que llegue después para esta sesión se descarta en vez de quedar esperando.
        self.put_raw("tombstone", &sid, b"1")?;
        self.conn.execute_batch("VACUUM")?;
        Ok(())
    }

    fn is_deleted(&self, meeting_id: &Uuid) -> Result<bool> {
        Ok(get_raw(&self.conn, &self.k_records, "tombstone", &meeting_id.to_string())?.is_some())
    }

    fn store_meeting_key(&self, meeting_id: &Uuid, key: &SecretKey) -> Result<()> {
        let wrapped = crypto::seal(&self.k_meeting_keys, &meeting_key_aad(meeting_id), key.expose())?;
        self.conn.execute(
            "INSERT OR REPLACE INTO meeting_keys (meeting_id, wrapped) VALUES (?1, ?2)",
            params![meeting_id.to_string(), wrapped],
        )?;
        Ok(())
    }

    fn meeting_key(&self, meeting_id: &Uuid) -> Result<SecretKey> {
        let wrapped: Vec<u8> = self
            .conn
            .query_row(
                "SELECT wrapped FROM meeting_keys WHERE meeting_id = ?1",
                params![meeting_id.to_string()],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound("clave de la sesión"))?;
        let k = crypto::open(&self.k_meeting_keys, &meeting_key_aad(meeting_id), &wrapped)?;
        SecretKey::from_slice(&k)
    }

    // ---------- transcripción ----------

    /// Numera, firma, cifra y guarda segmentos nuevos; los encola para quienes comparten la sesión.
    pub fn append_transcript(&self, meeting_id: &Uuid, raw: &[RawSegment]) -> Result<Vec<Segment>> {
        self.append_recording(meeting_id, raw, &[]).map(|(saved, _)| saved)
    }

    /// Los nombres observados son anotaciones locales por fragmento. Se guardan en la
    /// misma transacción que el texto y se incluyen en el sobre firmado de la sesión.
    pub fn append_recording(&self, meeting_id: &Uuid, raw: &[RawSegment], names: &[Option<String>]) -> Result<(Vec<Segment>, std::collections::BTreeMap<u32, String>)> {
        if !names.is_empty() && names.len() != raw.len() {
            return Err(Error::Format("Faltan atribuciones de la llamada".into()));
        }
        let tx = self.conn.unchecked_transaction()?;
        let m = self.meeting(meeting_id)?;
        if !self.is_mine(&m) {
            return Err(Error::Forbidden("solo quien transcribe puede agregar texto"));
        }
        let key = self.meeting_key(meeting_id)?;
        let mut seq = self.next_seq(&m)?;
        let mut out = Vec::with_capacity(raw.len());
        let mut call_names = std::collections::BTreeMap::new();
        for (index, r) in raw.iter().enumerate() {
            let text = r.text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            let sig = self.identity.sign(&Segment::signing_bytes(
                meeting_id,
                seq,
                r.start_ms,
                r.end_ms,
                r.speaker.as_deref(),
                &text,
            ));
            let seg = Segment {
                seq,
                start_ms: r.start_ms,
                end_ms: r.end_ms,
                speaker: r.speaker.clone(),
                text,
                author: m.owner,
                sig,
            };
            self.store_segment(meeting_id, &key, &seg)?;
            if let Some(Some(name)) = names.get(index) {
                self.store_call_name(meeting_id, &key, seq, name)?;
                call_names.insert(seq, name.clone());
            }
            out.push(seg);
            seq += 1;
        }
        if !out.is_empty() {
            for id in &m.shared_with {
                self.queue(
                    &self.contact(id)?,
                    Body::Segments { meeting_id: *meeting_id, segments: out.clone(), call_names: call_names.iter().map(|(&seq, name)| (seq, name.clone())).collect() },
                )?;
            }
        }
        tx.commit()?;
        Ok((out, call_names))
    }

    fn next_seq(&self, m: &Meeting) -> Result<u32> {
        let next: u32 = self.conn.query_row(
            "SELECT COALESCE(MAX(seq) + 1, 0) FROM segments WHERE meeting_id = ?1",
            params![m.id.to_string()],
            |r| r.get(0),
        )?;
        Ok(next.max(m.division.next_after_cuts()))
    }

    fn store_segment(&self, meeting_id: &Uuid, key: &SecretKey, seg: &Segment) -> Result<bool> {
        let plain = Zeroizing::new(serde_json::to_vec(seg)?);
        let body = crypto::seal(key, &segment_aad(meeting_id, seg.seq), &plain)?;
        let n = self.conn.execute(
            "INSERT OR IGNORE INTO segments (meeting_id, seq, body) VALUES (?1, ?2, ?3)",
            params![meeting_id.to_string(), seg.seq, body],
        )?;
        Ok(n > 0)
    }

    pub fn segments(&self, meeting_id: &Uuid) -> Result<Vec<Segment>> {
        let key = self.meeting_key(meeting_id)?;
        let mut stmt = self
            .conn
            .prepare("SELECT seq, body FROM segments WHERE meeting_id = ?1 ORDER BY seq")?;
        let rows = stmt.query_map(params![meeting_id.to_string()], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, body) = row?;
            let plain = crypto::open(&key, &segment_aad(meeting_id, seq), &body)?;
            out.push(serde_json::from_slice(&plain)?);
        }
        Ok(out)
    }

    /// Verifica que cada segmento esté firmado por quien transcribió la sesión.
    pub fn verify_transcript(&self, meeting_id: &Uuid) -> Result<usize> {
        let m = self.meeting(meeting_id)?;
        m.division.verify_origins(&m.id, &m.owner)?;
        let segs = self.segments(meeting_id)?;
        for s in &segs {
            verify_segment(&m, s)?;
        }
        Ok(segs.len())
    }

    // ---------- resúmenes y consultas ----------

    pub fn save_summary(&self, meeting_id: &Uuid, template: &str, text: &str, model: &str) -> Result<Summary> {
        self.save_summary_with_citations(meeting_id, template, text, model, None)
    }

    pub fn save_summary_with_citations(
        &self, meeting_id: &Uuid, template: &str, text: &str, model: &str, citations: Option<Vec<NoteCitation>>,
    ) -> Result<Summary> {
        self.save_generated_summary(meeting_id, template, text, model, citations, self.speaker_notes(meeting_id)?.revision)
    }

    pub fn save_generated_summary(&self, meeting_id: &Uuid, template: &str, text: &str, model: &str, citations: Option<Vec<NoteCitation>>, speaker_revision: u64) -> Result<Summary> {
        let tx = self.conn.unchecked_transaction()?;
        self.meeting(meeting_id)?;
        let s = Summary {
            citations,
            id: Uuid::new_v4(),
            meeting_id: *meeting_id,
            template: template.to_string(),
            text: text.to_string(),
            model: model.to_string(),
            created_at: now_ms(),
            author: self.identity.public().sign_pk,
            shared: false,
            edited: false,
            speaker_revision: Some(speaker_revision),
        };
        self.put("summary", &s.id.to_string(), &s)?;
        self.put("summary-selection", &meeting_id.to_string(), &s.id)?;
        tx.commit()?;
        Ok(s)
    }

    pub fn summaries(&self, meeting_id: &Uuid) -> Result<Vec<Summary>> {
        let mut v: Vec<Summary> = self
            .list::<Summary>("summary")?
            .into_iter()
            .filter(|s| &s.meeting_id == meeting_id)
            .collect();
        v.sort_by_key(|s| (s.created_at, s.id));
        Ok(v)
    }

    fn summary(&self, id: &Uuid) -> Result<Summary> {
        self.get("summary", &id.to_string())?.ok_or(Error::NotFound("resumen"))
    }

    pub fn selected_summary(&self, meeting_id: &Uuid) -> Result<Option<Uuid>> {
        self.get("summary-selection", &meeting_id.to_string())
    }

    pub fn select_summary(&self, id: &Uuid) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let s = self.summary(id)?;
        self.put("summary-selection", &s.meeting_id.to_string(), id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn edit_summary(&self, id: &Uuid, text: &str) -> Result<Summary> {
        let tx = self.conn.unchecked_transaction()?;
        let source = self.summary(id)?;
        if source.author != self.identity.public().sign_pk {
            return Err(Error::Forbidden("solo se pueden editar resúmenes propios"));
        }
        if text.trim().is_empty() || text == source.text {
            return Err(Error::Format("Escribí una corrección antes de guardar".into()));
        }
        let citations = source.citations_after_edit(text);
        let edited = Summary {
            citations,
            id: Uuid::new_v4(),
            text: text.into(),
            created_at: now_ms(),
            edited: true,
            shared: false,
            meeting_id: source.meeting_id,
            template: source.template,
            model: source.model,
            author: source.author,
            speaker_revision: source.speaker_revision,
        };
        self.put("summary", &edited.id.to_string(), &edited)?;
        self.put("summary-selection", &edited.meeting_id.to_string(), &edited.id)?;
        tx.commit()?;
        Ok(edited)
    }

    pub fn delete_summary(&self, id: &Uuid) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        if let Some(s) = self.get::<Summary>("summary", &id.to_string())?
            && self.selected_summary(&s.meeting_id)? == Some(*id)
        {
            self.delete("summary-selection", &s.meeting_id.to_string())?;
        }
        self.delete("summary", &id.to_string())?;
        tx.commit()?;
        Ok(())
    }

    /// Comparte un resumen propio con las personas de la sesión (decisión explícita).
    pub fn share_summary(&self, id: &Uuid) -> Result<Summary> {
        let tx = self.conn.unchecked_transaction()?;
        let mut s = self.summary(id)?;
        if s.author != self.identity.public().sign_pk {
            return Err(Error::Forbidden("solo se pueden compartir resúmenes propios"));
        }
        let m = self.meeting(&s.meeting_id)?;
        if m.shared_with.is_empty() {
            return Err(Error::Forbidden("la sesión no tiene destinatarios"));
        }
        s.shared = true;
        self.put("summary", &s.id.to_string(), &s)?;
        let outgoing = Summary { speaker_revision: None, ..s.clone() };
        for cid in &m.shared_with {
            self.queue(&self.contact(cid)?, Body::SummaryShare { summary: outgoing.clone() })?;
        }
        tx.commit()?;
        Ok(s)
    }

    pub fn add_chat_turn(&self, meeting_id: &Uuid, question: &str, answer: &str) -> Result<ChatTurn> {
        let t = ChatTurn {
            id: Uuid::new_v4(),
            meeting_id: *meeting_id,
            question: question.to_string(),
            answer: answer.to_string(),
            at: now_ms(),
        };
        self.put("chat", &t.id.to_string(), &t)?;
        Ok(t)
    }

    pub fn chat(&self, meeting_id: &Uuid) -> Result<Vec<ChatTurn>> {
        let mut v: Vec<ChatTurn> = self
            .list::<ChatTurn>("chat")?
            .into_iter()
            .filter(|t| &t.meeting_id == meeting_id)
            .collect();
        v.sort_by_key(|t| t.at);
        Ok(v)
    }

    // ---------- sincronización ----------

    fn queue(&self, to: &Contact, body: Body) -> Result<()> {
        self.queue_item(to, body).map(|_| ())
    }

    fn queue_item(&self, to: &Contact, body: Body) -> Result<Uuid> {
        let after_split = self.split_dependency(to.id, &body);
        let msg = Message::new(body);
        let item = OutboxItem {
            after_split,
            id: Uuid::new_v4(),
            relay_url: to.relay_url.clone(),
            mailbox: to.identity.mailbox_id(),
            envelope: protocol::seal(&self.identity, &to.identity, &msg)?,
            created_at: now_ms(),
        };
        self.put("outbox", &item.id.to_string(), &item)?;
        Ok(item.id)
    }

    /// En el orden en que se encolaron (la sesión antes que sus segmentos).
    pub fn outbox(&self) -> Result<Vec<OutboxItem>> {
        self.list("outbox")
    }

    pub fn outbox_done(&self, id: &Uuid) -> Result<()> {
        self.delete("outbox", &id.to_string())
    }

    pub fn my_mailbox(&self) -> String {
        self.identity.public().mailbox_id()
    }

    fn seen(&self, id: &Uuid) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM seen WHERE msg_id = ?1", params![id.to_string()], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn prune_seen(&self, older_than_ms: i64) -> Result<()> {
        self.conn.execute("DELETE FROM seen WHERE at < ?1", params![older_than_ms])?;
        Ok(())
    }

    /// Abre, autentica y aplica un sobre recibido del relay.
    /// Con un error transitorio (`Error::is_transient`) no queda nada aplicado ni el sobre
    /// marcado como visto: hay que dejarlo en el relay y reintentarlo más tarde.
    pub fn process_incoming(&self, envelope: &[u8]) -> Result<Incoming> {
        self.process_incoming_with_capture_state(envelope, false)
    }

    /// Mientras el micrófono arranca, puede haber leído el final de la transcripción
    /// sin haber guardado aún el estado Recording. Sólo el pedido de corte espera.
    pub fn process_incoming_with_capture_state(&self, envelope: &[u8], capture_starting: bool) -> Result<Incoming> {
        let (sender, msg) = protocol::open(&self.identity, envelope)?;
        if capture_starting && matches!(msg.body, Body::RequestMeetingSplit { .. }) {
            return Err(Error::SplitPending);
        }
        if self.seen(&msg.id)? {
            return Err(Error::Replay);
        }
        let mark_seen = |conn: &Connection| {
            conn.execute(
                "INSERT OR IGNORE INTO seen (msg_id, at) VALUES (?1, ?2)",
                params![msg.id.to_string(), now_ms()],
            )
        };
        // Aplicar el sobre y marcarlo como visto van juntos: si algo falla a mitad de camino (por
        // ejemplo después de guardar el contacto y borrar la invitación de un PairRequest), se
        // deshace todo y el reintento encuentra la bóveda como estaba.
        let tx = self.conn.unchecked_transaction()?;
        match self.apply(sender, msg.body) {
            Ok(incoming) => {
                mark_seen(&tx)?;
                tx.commit()?;
                Ok(incoming)
            }
            Err(e) => {
                drop(tx); // rollback
                if !e.is_transient() {
                    // Inválido o rechazado: no se vuelve a procesar aunque el relay lo repita.
                    mark_seen(&self.conn)?;
                }
                Err(e)
            }
        }
    }

    fn apply(&self, sender: identity::PublicIdentity, body: Body) -> Result<Incoming> {
        if let Body::PairRequest {
            invite_id,
            proof,
            display_name,
            relay_url,
        } = body
        {
            let inv: InviteRecord = self
                .get("invite", &invite_id)?
                .ok_or(Error::Forbidden("invitación inexistente o ya usada"))?;
            let secrets = InviteSecrets::from_code(&inv.code)?;
            if !crypto::ct_eq(&secrets.proof_for(&sender), &proof) {
                return Err(Error::Forbidden("prueba de invitación inválida"));
            }
            if !valid_relay_url(&relay_url) {
                return Err(Error::Format("URL de relay inválida".into()));
            }
            let contact = match self.contact_by_sign_pk(&sender.sign_pk)? {
                Some(mut c) => {
                    c.status = ContactStatus::Active;
                    c.relay_url = relay_url;
                    c
                }
                None => Contact {
                    id: Uuid::new_v4(),
                    display_name: inv.label.clone().unwrap_or_else(|| clean_name(&display_name)),
                    identity: sender,
                    relay_url,
                    status: ContactStatus::Active,
                    verified: false,
                    paired_at: now_ms(),
                },
            };
            self.save_contact(&contact)?;
            self.delete("invite", &invite_id)?;
            self.queue(
                &contact,
                Body::PairAccept {
                    display_name: self.profile.display_name.clone(),
                },
            )?;
            return Ok(Incoming::Paired {
                contact,
                invite_id,
                delete_token: secrets.delete_token.clone(),
            });
        }

        let mut contact = self.contact_by_sign_pk(&sender.sign_pk)?.ok_or(Error::UnknownSender)?;
        if contact.identity != sender {
            return Err(Error::UnknownSender);
        }

        match body {
            Body::PairRequest { .. } => unreachable!(),
            Body::PairAccept { .. } => {
                contact.status = ContactStatus::Active;
                self.save_contact(&contact)?;
                Ok(Incoming::PairConfirmed { contact })
            }
            Body::MeetingShare { meeting, mut meeting_key } => {
                if self.is_deleted(&meeting.id)? {
                    meeting_key.zeroize();
                    return Err(Error::Forbidden("sesión borrada en este equipo"));
                }
                if self.get::<Meeting>("meeting", &meeting.id.to_string())?.is_some() {
                    meeting_key.zeroize();
                    return Ok(Incoming::MeetingUpdated { meeting_id: meeting.id });
                }
                let key = SecretKey::from_slice(&meeting_key);
                meeting_key.zeroize();
                self.store_meeting_key(&meeting.id, &key?)?;
                let m = Meeting {
                    id: meeting.id,
                    title: clean_name(&meeting.title),
                    created_at: meeting.created_at,
                    started_at: meeting.started_at,
                    ended_at: meeting.ended_at,
                    owner: sender.sign_pk,
                    shared_with: vec![contact.id],
                    language: meeting.language,
                    status: meeting.status,
                    partial_transcript: false,
                    input_gaps: Vec::new(),
                    division: Default::default(),
                    revision: 0,
                };
                self.put("meeting", &m.id.to_string(), &m)?;
                Ok(Incoming::MeetingShared { meeting: m, from: contact })
            }
            Body::RequestPendingSplits { include_call_names, include_speakers } => {
                self.resend_pending_splits(&contact)?;
                self.retry_split_requests(now_ms(), Some(contact.id))?;
                if include_call_names {
                    self.resend_call_names(&contact)?;
                }
                if include_speakers {
                    self.resend_speaker_notes(&contact)?;
                }
                Ok(Incoming::DeliveryConfirmed)
            }
            Body::RequestMeetingSplit { request } => self.handle_split_request(&contact, &request),
            Body::SplitRequestStatus { source, request_id, status } => {
                self.receive_request_status(&contact, source, request_id, status)
            }
            Body::MeetingSplitApplied { child } => {
                self.confirm_split(contact.id, child)?;
                Ok(Incoming::DeliveryConfirmed)
            }
            Body::MeetingSplit { split } => {
                let id = split.source;
                let child = split.child;
                if self.is_deleted(&id)? || self.is_deleted(&child)? {
                    self.queue(&contact, Body::MeetingSplitApplied { child })?;
                    return Ok(Incoming::DeliveryConfirmed);
                }
                let (generation, first) = (split.prior_cuts, split.first);
                self.receive_split(&contact, split)?;
                self.reconcile_split_request(id, contact.id, generation, first)?;
                self.queue(&contact, Body::MeetingSplitApplied { child })?;
                Ok(Incoming::MeetingUpdated { meeting_id: id })
            }
            Body::MeetingUpdate {
                revision,
                meeting_id,
                title,
                started_at,
                ended_at,
                status,
                long_resumes,
            } => {
                if self.is_deleted(&meeting_id)? {
                    return Err(Error::Forbidden("sesión borrada en este equipo"));
                }
                let mut m: Meeting = self.get("meeting", &meeting_id.to_string())?.ok_or(Error::Deferred)?;
                if m.owner != sender.sign_pk {
                    return Err(Error::Forbidden("solo el autor actualiza la sesión"));
                }
                if revision < m.revision {
                    return Ok(Incoming::MeetingUpdated { meeting_id });
                }
                m.revision = revision;
                m.title = clean_name(&title);
                m.started_at = started_at;
                m.ended_at = ended_at;
                m.status = status;
                for (seq, resume) in long_resumes {
                    if !m.division.was_moved(seq) && resume.pause_ms() >= crate::division::LONG_PAUSE_MS {
                        m.division.resumes.insert(seq, resume);
                    }
                }
                self.put("meeting", &m.id.to_string(), &m)?;
                Ok(Incoming::MeetingUpdated { meeting_id })
            }
            Body::Segments { meeting_id, segments, call_names } => {
                let call_names: std::collections::BTreeMap<_, _> = call_names.into_iter().collect();
                if self.is_deleted(&meeting_id)? {
                    return Err(Error::Forbidden("sesión borrada en este equipo"));
                }
                let m: Meeting = self.get("meeting", &meeting_id.to_string())?.ok_or(Error::Deferred)?;
                if m.owner != sender.sign_pk {
                    return Err(Error::Forbidden("solo el autor envía segmentos"));
                }
                let key = self.meeting_key(&meeting_id)?;
                m.division.verify_origins(&meeting_id, &m.owner)?;
                let mut count = 0;
                for s in &segments {
                    verify_segment(&m, s)?;
                }
                for s in &segments {
                    if m.division.was_moved(s.seq) {
                        continue;
                    }
                    let inserted = self.store_segment(&meeting_id, &key, s)?;
                    if inserted {
                        count += 1;
                    }
                    if let Some(name) = call_names.get(&s.seq)
                        && !name.trim().is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control)
                        && (inserted || self.stored_segment(&meeting_id, &key, s.seq)? == *s)
                    {
                        self.store_call_name(&meeting_id, &key, s.seq, name)?;
                    }
                }
                Ok(Incoming::Segments { meeting_id, count })
            }
            Body::SpeakersUpdate {
                meeting_id,
                revision,
                updated_at,
                names,
                turns,
            } => self.receive_speakers_update(&contact, &sender, meeting_id, revision, updated_at, names, turns),
            Body::SummaryShare { mut summary } => {
                if self.is_deleted(&summary.meeting_id)? {
                    return Err(Error::Forbidden("sesión borrada en este equipo"));
                }
                let m: Meeting = self
                    .get("meeting", &summary.meeting_id.to_string())?
                    .ok_or(Error::Deferred)?;
                if !m.shared_with.contains(&contact.id) {
                    return Err(Error::Forbidden("no participa de esa sesión"));
                }
                if let Some(existing) = self.get::<Summary>("summary", &summary.id.to_string())?
                    && existing.author != sender.sign_pk
                {
                    return Err(Error::Forbidden("id de resumen en uso"));
                }
                summary.speaker_revision = None;
                summary.author = sender.sign_pk;
                summary.shared = true;
                self.put("summary", &summary.id.to_string(), &summary)?;
                Ok(Incoming::SummaryShared {
                    meeting_id: summary.meeting_id,
                    from: contact,
                })
            }
        }
    }
}

fn get_raw(conn: &Connection, key: &SecretKey, kind: &str, id: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let body: Option<Vec<u8>> = conn
        .query_row("SELECT body FROM records WHERE kind = ?1 AND id = ?2", params![kind, id], |r| r.get(0))
        .optional()?;
    match body {
        Some(b) => Ok(Some(crypto::open(key, &record_aad(kind, id), &b)?)),
        None => Ok(None),
    }
}

fn verify_segment(m: &Meeting, s: &Segment) -> Result<()> {
    if s.author != m.owner {
        return Err(Error::BadSignature);
    }
    let (signed_id, offset) = m.division.signed_coordinates(m.id, s.seq);
    let start = s.start_ms.checked_add(offset).ok_or(Error::BadSignature)?;
    let end = s.end_ms.checked_add(offset).ok_or(Error::BadSignature)?;
    identity::verify_with(
        &m.owner,
        &Segment::signing_bytes(&signed_id, s.seq, start, end, s.speaker.as_deref(), &s.text),
        &s.sig,
    )
}

fn shared_view(m: &Meeting) -> SharedMeeting {
    SharedMeeting {
        id: m.id,
        title: m.title.clone(),
        created_at: m.created_at,
        started_at: m.started_at,
        ended_at: m.ended_at,
        language: m.language.clone(),
        status: m.status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_urls_are_https_or_local_http_in_development() {
        for ok in [
            "https://escriba-relay.example.workers.dev",
            "https://relay.example.com:8443/",
            "https://relay.example.com/escriba",
        ] {
            assert!(valid_relay_url(ok), "rechazó {ok}");
        }
        // HTTP sin cifrar: solo hacia este equipo y solo en builds de desarrollo.
        for local in [
            "http://localhost",
            "http://localhost:8787",
            "http://localhost:8787/",
            "HTTP://LOCALHOST:8787",
            "http://127.0.0.1:8787",
            "http://127.0.0.1/v1",
            "http://[::1]:8787",
        ] {
            assert_eq!(valid_relay_url(local), cfg!(debug_assertions), "{local}");
        }
        for bad in [
            "",
            "relay.example.com",
            "https://",
            "ftp://localhost",
            "file:///etc/passwd",
            "http://relay.example.com",
            "http://localhost.evil.example",
            "http://localhost@evil.example",
            "http://localhost:8787@evil.example",
            "http://127.0.0.1.evil.example",
            "http://127.0.0.1:80@evil.example:443",
            "http://localhost:80a",
            "http://localhost:99999",
            "https://a b",
            "https://usuario:clave@relay.example.com",
            "https://relay.example.com/?x=1",
            "https://relay.example.com/#x",
        ] {
            assert!(!valid_relay_url(bad), "aceptó {bad}");
        }
    }

    fn new_vault(name: &str) -> UnlockedVault {
        let dir = std::env::temp_dir().join(format!("escriba-vault-{name}-{}", Uuid::new_v4()));
        let profile = Profile {
            display_name: name.into(),
            created_at: 0,
        };
        Vault::create(&dir.join("vault.db"), "una contraseña larga", &[7u8; 32], profile, KdfParams::INSECURE_FOR_TESTS)
            .unwrap()
            .0
    }

    #[test]
    fn an_old_summary_can_be_reopened_edited_and_selected() {
        let v = new_vault("legacy");
        let path = v.path().to_owned();
        let m = v.create_meeting("Archivo", "es", &[]).unwrap();
        let id = Uuid::new_v4();
        // Formato exacto de la versión anterior, dentro de un registro cifrado.
        v.put("summary", &id.to_string(), &serde_json::json!({
            "id": id, "meeting_id": m.id, "template": "general", "text": "Diego lleva el catálogo.",
            "model": "gemma", "created_at": 1, "author": v.identity.public().sign_pk, "shared": true
        })).unwrap();
        drop(v);
        let v = Vault::unlock(&path, "una contraseña larga", &[7; 32]).unwrap();
        let old = v.summary(&id).unwrap();
        assert_eq!(old.speaker_revision, None);
        assert!(!old.edited);
        assert_eq!(v.selected_summary(&m.id).unwrap(), None);

        let edited = v.edit_summary(&id, "Clara lleva el catálogo.").unwrap();
        assert!(!edited.shared);
        assert_eq!(edited.speaker_revision, None);
        assert!(v.edit_summary(&edited.id, "   ").is_err());
        assert!(v.edit_summary(&edited.id, &edited.text).is_err());
        let fresh = v.save_summary(&m.id, "general", "Otra generación", "gemma").unwrap();
        assert_eq!(fresh.speaker_revision, Some(0));
        assert_eq!(v.selected_summary(&m.id).unwrap(), Some(fresh.id));
        assert_eq!(v.summary(&edited.id).unwrap().text, edited.text);
        assert_eq!(v.summary(&id).unwrap().text, old.text);
        assert!(v.summary(&id).unwrap().shared);

        v.select_summary(&id).unwrap();
        drop(v);
        let v = Vault::unlock(&path, "una contraseña larga", &[7; 32]).unwrap();
        assert_eq!(v.selected_summary(&m.id).unwrap(), Some(id));
        assert_eq!(v.summaries(&m.id).unwrap().len(), 3);
        v.delete_summary(&id).unwrap();
        assert_eq!(v.selected_summary(&m.id).unwrap(), None);
        assert_eq!(v.summaries(&m.id).unwrap().len(), 2);
        v.select_summary(&edited.id).unwrap();
        v.delete_meeting(&m.id).unwrap();
        assert_eq!(v.selected_summary(&m.id).unwrap(), None);
        assert!(v.summaries(&m.id).unwrap().is_empty());
    }

    #[test]
    fn a_failed_edit_keeps_the_selected_version_and_leaves_no_partial_record() {
        let v = new_vault("full-disk");
        let m = v.create_meeting("Informe", "es", &[]).unwrap();
        let original = v.save_summary(&m.id, "general", "El jueves", "gemma").unwrap();
        v.conn.execute_batch(
            "CREATE TRIGGER fail_choice BEFORE INSERT ON records WHEN NEW.kind = 'summary-selection'
             BEGIN SELECT RAISE(ABORT, 'disco lleno'); END;"
        ).unwrap();
        assert!(v.edit_summary(&original.id, "El viernes").is_err());
        assert_eq!(v.summaries(&m.id).unwrap().len(), 1);
        assert_eq!(v.selected_summary(&m.id).unwrap(), Some(original.id));
        v.conn.execute_batch("DROP TRIGGER fail_choice").unwrap();
        let edited = v.edit_summary(&original.id, "El viernes").unwrap();
        assert_eq!(v.selected_summary(&m.id).unwrap(), Some(edited.id));
    }

    #[test]
    fn a_local_failure_midway_leaves_nothing_applied_and_the_envelope_is_retried() {
        let relay = "https://relay.example.com";
        let (ana, bruno) = (new_vault("ana"), new_vault("bruno"));
        let inv = ana.create_invite(relay, None).unwrap();
        let secrets = InviteSecrets::from_code(&inv.display_code).unwrap();
        let offer = secrets.open_offer(&inv.sealed_offer).unwrap();
        bruno.accept_offer(&secrets, &offer, relay).unwrap();
        let request = bruno.outbox().unwrap().remove(0);

        // Ana guarda el contacto y borra la invitación, pero falla al encolar la respuesta (por
        // ejemplo, se llenó el disco justo ahí).
        ana.conn
            .execute_batch(
                "CREATE TRIGGER falla_outbox BEFORE INSERT ON records WHEN NEW.kind = 'outbox'
                 BEGIN SELECT RAISE(ABORT, 'disco lleno'); END;",
            )
            .unwrap();
        let err = ana.process_incoming(&request.envelope).unwrap_err();
        assert!(err.is_transient(), "{err:?}");
        assert!(ana.contacts().unwrap().is_empty(), "quedó un contacto a medias");
        assert_eq!(ana.invites().unwrap().len(), 1, "se perdió la invitación");

        // El reintento encuentra todo como estaba y vincula.
        ana.conn.execute_batch("DROP TRIGGER falla_outbox").unwrap();
        assert!(matches!(ana.process_incoming(&request.envelope), Ok(Incoming::Paired { .. })));
        assert_eq!(ana.contacts().unwrap().len(), 1);
        assert_eq!(ana.outbox().unwrap().len(), 1, "falta la respuesta para Bruno");
        assert!(matches!(ana.process_incoming(&request.envelope), Err(Error::Replay)));
    }

    #[test]
    fn check_passphrase_and_missing_vault_recovery() {
        assert!(matches!(Vault::check_passphrase("corta"), Err(Error::WeakPassphrase)));
        assert!(Vault::check_passphrase("contraseña válida").is_ok());

        let missing = std::env::temp_dir()
            .join(format!("escriba-missing-{}", Uuid::new_v4()))
            .join("vault.db");
        assert!(matches!(
            Vault::check_recovery(&missing, "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF"),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            Vault::recover(&missing, "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF", "contraseña válida", &[1; 32]),
            Err(Error::NotFound(_))
        ));
        assert!(!missing.exists(), "no debe crear un archivo vacío");
    }

    #[test]
    fn voice_profiles_and_audio_window_roundtrip_and_cleanup() {
        let v = new_vault("voices-and-audio");
        let m = v.create_meeting("Sesión", "es", &[]).unwrap();
        assert!(v.voice_profiles(&m.id).unwrap().is_empty());

        let saved = vec![crate::speakers::VoiceProfile {
            number: 1,
            center: vec![1.0, 0.0],
            anchor: vec![1.0, 0.0],
            hits: 4,
            weight: 4,
        }];
        v.save_voice_profiles(&m.id, &saved).unwrap();
        assert_eq!(v.voice_profiles(&m.id).unwrap(), saved);

        v.start_meeting(&m.id).unwrap();
        let clip_a: Vec<u8> = (0..16_000i16).flat_map(|_| 16_384i16.to_le_bytes()).collect();
        let clip_b: Vec<u8> = (0..16_000i16).flat_map(|_| (-16_384i16).to_le_bytes()).collect();
        v.append_audio(&m.id, 0, &clip_a).unwrap(); // 0..1000 ms
        v.append_audio(&m.id, 32_000, &clip_b).unwrap(); // 2000..3000 ms (gap 1000..2000 ms)

        let (start_ms, pcm) = v.meeting_audio_window_f32(&m.id, 500, 2500).unwrap().unwrap();
        assert_eq!(start_ms, 500);
        assert_eq!(pcm.len(), 32_000); // 2000 ms at 16 kHz
        assert!((pcm[0] - 0.5).abs() < 1e-4);
        assert_eq!(pcm[12_000], 0.0); // inside gap
        assert!((pcm[28_000] + 0.5).abs() < 1e-4);

        v.end_meeting(&m.id).unwrap();
        v.delete_meeting(&m.id).unwrap();
        assert!(v.get::<Vec<crate::speakers::VoiceProfile>>("voice-profiles", &m.id.to_string()).unwrap().is_none());
    }
}
