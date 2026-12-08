//! Puente de sincronización E2EE, contactos, invitaciones y división de sesiones sobre
//! `crates/core::UnlockedVault` + `crates/relay::client::RelayClient`.
//!
//! Mantiene todo el estado de protocolo/identidad/contactos/división aislado en `vault.db`
//! sin alterar el schema de `yogurt.db`.

use std::{
    collections::{BTreeMap, HashSet},
    sync::OnceLock,
};

use escriba_core::{
    division::LONG_PAUSE_MS,
    identity::Identity,
    invite::InviteSecrets,
    model::{Contact, ContactStatus, RawSegment},
    now_ms,
    vault::Incoming,
};
use escriba_relay::client::{ClientError, RelayClient};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::vault_state::with_vault;

pub const DEFAULT_RELAY_URL: &str = match option_env!("ESCRIBA_DEFAULT_RELAY") {
    Some(url) if !url.is_empty() => url,
    _ => "https://escriba-relay.escriba-relay-cf.workers.dev",
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSettings {
    #[serde(default = "default_sync_enabled")]
    pub sync_enabled: bool,
    #[serde(default = "default_relay_url")]
    pub relay_url: String,
}

fn default_sync_enabled() -> bool {
    true
}

fn default_relay_url() -> String {
    std::env::var("ESCRIBA_RELAY_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_URL.to_string())
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            sync_enabled: default_sync_enabled(),
            relay_url: default_relay_url(),
        }
    }
}

fn relay_client() -> &'static RelayClient {
    static CLIENT: OnceLock<RelayClient> = OnceLock::new();
    CLIENT.get_or_init(RelayClient::new)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactDto {
    pub id: String,
    pub display_name: String,
    pub relay_url: String,
    pub status: String,
    pub verified: bool,
    pub paired_at: i64,
    pub safety_number: String,
}

fn to_contact_dto(v: &escriba_core::vault::UnlockedVault, c: &Contact) -> ContactDto {
    ContactDto {
        id: c.id.to_string(),
        display_name: c.display_name.clone(),
        relay_url: c.relay_url.clone(),
        status: match c.status {
            ContactStatus::Pending => "pending",
            ContactStatus::Active => "active",
        }
        .into(),
        verified: c.verified,
        paired_at: c.paired_at,
        safety_number: v.safety_number(c),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteDto {
    pub invite_id: String,
    pub label: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusDto {
    pub online: bool,
    pub disabled: bool,
    pub pending: usize,
    pub error: Option<String>,
    pub at: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "kind")]
pub enum SyncEventDto {
    Paired { name: String, contact_id: String },
    PairConfirmed { name: String, contact_id: String },
    MeetingShared { meeting_id: String, title: String, from: String },
    MeetingUpdated { meeting_id: String },
    Segments { meeting_id: String, count: usize },
    SummaryShared { meeting_id: String, from: String },
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncTickResult {
    pub status: SyncStatusDto,
    pub events: Vec<SyncEventDto>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorSegmentInput {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DivisionInfoDto {
    pub meeting_id: String,
    pub mine: bool,
    pub participants: Vec<ParticipantDto>,
    pub threshold_ms: u64,
    pub dismissed: Vec<u32>,
    pub resumes: BTreeMap<u32, u64>,
    pub pending_split_request: Option<PendingSplitDto>,
    pub segments: Vec<DivisionSegmentDto>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParticipantDto {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingSplitDto {
    pub seq: u32,
    pub status: String,
    pub author: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DivisionSegmentDto {
    pub seq: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitResultDto {
    pub child_id: String,
    pub child_title: String,
    pub child_started_at: i64,
    pub parent_segments: Vec<DivisionSegmentDto>,
    pub child_segments: Vec<DivisionSegmentDto>,
}

pub fn get_settings() -> Result<SyncSettings, String> {
    with_vault(|s| {
        let mut st: SyncSettings = s.vault.settings().map_err(|e| e.to_string())?;
        if st.relay_url.trim().is_empty() {
            st.relay_url = default_relay_url();
        }
        Ok(st)
    })
}

pub fn save_settings(sync_enabled: Option<bool>, relay_url: Option<String>) -> Result<SyncSettings, String> {
    with_vault(|s| {
        let mut st: SyncSettings = s.vault.settings().map_err(|e| e.to_string())?;
        if let Some(en) = sync_enabled {
            st.sync_enabled = en;
        }
        if let Some(url) = relay_url {
            let trimmed = url.trim().trim_end_matches('/').to_string();
            if !escriba_core::vault::valid_relay_url(&trimmed) {
                return Err("La URL del relay debe empezar con https://".into());
            }
            st.relay_url = trimmed;
        } else if st.relay_url.trim().is_empty() {
            st.relay_url = default_relay_url();
        }
        s.vault.save_settings(&st).map_err(|e| e.to_string())?;
        Ok(st)
    })
}

pub fn contacts_list() -> Result<Vec<ContactDto>, String> {
    with_vault(|s| {
        let list = s.vault.contacts().map_err(|e| e.to_string())?;
        Ok(list.iter().map(|c| to_contact_dto(&s.vault, c)).collect())
    })
}

pub fn invites_list() -> Result<Vec<InviteDto>, String> {
    with_vault(|s| {
        let list = s.vault.invites().map_err(|e| e.to_string())?;
        Ok(list
            .into_iter()
            .map(|i| InviteDto {
                invite_id: i.invite_id,
                label: i.label,
                created_at: i.created_at,
                expires_at: i.created_at + 7 * 86_400_000,
            })
            .collect())
    })
}

pub async fn invite_create(label: Option<String>) -> Result<(String, String), String> {
    let settings = get_settings()?;
    let created = with_vault(|s| {
        s.vault
            .create_invite(&settings.relay_url, label)
            .map_err(|e| e.to_string())
    })?;
    let published = relay_client()
        .put_slot(
            &settings.relay_url,
            &created.invite_id,
            created.sealed_offer,
            &created.delete_token,
        )
        .await;
    if let Err(e) = published {
        let _ = with_vault(|s| {
            let _ = s.vault.cancel_invite(&created.invite_id);
            Ok(())
        });
        return Err(e.to_string());
    }
    Ok((created.invite_id, created.display_code))
}

pub fn invite_code(invite_id: &str) -> Result<String, String> {
    with_vault(|s| {
        s.vault
            .invite_code(invite_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "La invitación ya no está disponible".to_string())
    })
}

pub async fn invite_cancel(invite_id: String) -> Result<bool, String> {
    let settings = get_settings()?;
    let token = with_vault(|s| s.vault.cancel_invite(&invite_id).map_err(|e| e.to_string()))?;
    if let Some(delete_token) = token {
        let _ = relay_client()
            .delete_slot(&settings.relay_url, &invite_id, &delete_token)
            .await;
        return Ok(true);
    }
    Ok(false)
}

pub async fn invite_join(code: String) -> Result<ContactDto, String> {
    let settings = get_settings()?;
    let secrets = InviteSecrets::from_code(&code).map_err(|e| e.to_string())?;
    let sealed = relay_client()
        .get_slot(&settings.relay_url, &secrets.invite_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Ese código no existe, ya fue usado o venció".to_string())?;
    let offer = secrets.open_offer(&sealed).map_err(|e| e.to_string())?;
    let dto = with_vault(|s| {
        let c = s
            .vault
            .accept_offer(&secrets, &offer, &settings.relay_url)
            .map_err(|e| e.to_string())?;
        Ok(to_contact_dto(&s.vault, &c))
    })?;
    Ok(dto)
}

pub fn contact_verify(id: &str, verified: bool) -> Result<ContactDto, String> {
    let uid = Uuid::parse_str(id).map_err(|_| "ID de contacto inválido".to_string())?;
    with_vault(|s| {
        let c = s
            .vault
            .set_contact_verified(&uid, verified)
            .map_err(|e| e.to_string())?;
        Ok(to_contact_dto(&s.vault, &c))
    })
}

pub fn contact_delete(id: &str) -> Result<bool, String> {
    let uid = Uuid::parse_str(id).map_err(|_| "ID de contacto inválido".to_string())?;
    with_vault(|s| {
        s.vault.delete_contact(&uid).map_err(|e| e.to_string())?;
        Ok(true)
    })
}

fn sync_summary_into_vault(
    vault: &escriba_core::vault::UnlockedVault,
    uid: &Uuid,
    summary: Option<&str>,
    summary_edited: bool,
    share_to_participants: bool,
) -> Result<bool, String> {
    let Some(raw_text) = summary else {
        return Ok(false);
    };
    let text = raw_text.trim();
    if text.is_empty() {
        return Ok(false);
    }
    let summaries = vault.summaries(uid).map_err(|e| e.to_string())?;
    let selected_id = vault.selected_summary(uid).map_err(|e| e.to_string())?;
    let current = selected_id
        .and_then(|sid| summaries.iter().find(|sum| sum.id == sid))
        .or_else(|| summaries.iter().max_by_key(|sum| sum.created_at));

    let same_text = current.is_some_and(|c| c.text.trim() == text);
    let already_shared = current.is_some_and(|c| c.shared);
    if same_text && (!share_to_participants || already_shared) {
        return Ok(false);
    }

    let saved = if same_text {
        current.unwrap().clone()
    } else if summary_edited
        && let Some(cur) = current
        && cur.author == vault.identity().public().sign_pk
    {
        vault.edit_summary(&cur.id, text).map_err(|e| e.to_string())?
    } else {
        vault
            .save_summary(uid, "escriba", text, "local")
            .map_err(|e| e.to_string())?
    };

    if share_to_participants {
        let m = vault.meeting(uid).map_err(|e| e.to_string())?;
        if !m.shared_with.is_empty() {
            vault.share_summary(&saved.id).map_err(|e| e.to_string())?;
        }
    }
    Ok(true)
}

/// Espeja una sesión de `yogurt.db` en `vault.db` (mismo UUID, firma Ed25519 en segmentos)
/// y opcionalmente la comparte con los contactos activos indicados (incluyendo resumen si existe).
pub fn mirror_and_share_meeting(
    meeting_id: &str,
    title: &str,
    language: &str,
    started_at: i64,
    ended_at: Option<i64>,
    segments: &[MirrorSegmentInput],
    share_with_ids: &[String],
    summary: Option<&str>,
    summary_edited: bool,
) -> Result<usize, String> {
    let uid = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    let contact_uuids: Vec<Uuid> = share_with_ids
        .iter()
        .map(|s| Uuid::parse_str(s).map_err(|_| "ID de contacto inválido".to_string()))
        .collect::<Result<_, _>>()?;

    with_vault(|s| {
        let m = s
            .vault
            .ensure_local_meeting_with_id(uid, title, language, started_at, ended_at)
            .map_err(|e| e.to_string())?;
        if s.vault.is_mine(&m) {
            if !title.trim().is_empty() && m.title != title.trim() && !m.shared_with.is_empty() {
                let _ = s.vault.rename_meeting(&uid, title);
            }
            let existing = s.vault.segments(&uid).map_err(|e| e.to_string())?;
            if existing.len() < segments.len() {
                let raw: Vec<RawSegment> = segments[existing.len()..]
                    .iter()
                    .map(|seg| RawSegment {
                        start_ms: seg.start_ms,
                        end_ms: seg.end_ms,
                        speaker: seg.speaker.clone(),
                        text: seg.text.clone(),
                    })
                    .collect();
                s.vault
                    .append_transcript(&uid, &raw)
                    .map_err(|e| e.to_string())?;
            }
            if !contact_uuids.is_empty() {
                s.vault
                    .share_existing_meeting(&uid, &contact_uuids)
                    .map_err(|e| e.to_string())?;
            }
            let updated_m = s.vault.meeting(&uid).map_err(|e| e.to_string())?;
            sync_summary_into_vault(
                &s.vault,
                &uid,
                summary,
                summary_edited,
                !updated_m.shared_with.is_empty(),
            )?;
        }
        let verified_count = s.vault.verify_transcript(&uid).map_err(|e| e.to_string())?;
        Ok(verified_count)
    })
}

/// Si una sesión YA fue compartida con contactos en `vault.db` y pertenece a esta bóveda,
/// propaga automáticamente cambios locales (renombrado, segmentos nuevos tras reanudar,
/// y resúmenes generados/editados) hacia la bandeja de salida E2EE. No crea registros nuevos
/// para sesiones privadas no compartidas.
pub fn sync_update_shared_meeting(
    meeting_id: &str,
    title: &str,
    segments: &[MirrorSegmentInput],
    summary: Option<&str>,
    summary_edited: bool,
) -> Result<bool, String> {
    let uid = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    with_vault(|s| {
        let Ok(m) = s.vault.meeting(&uid) else {
            return Ok(false);
        };
        if !s.vault.is_mine(&m) || m.shared_with.is_empty() {
            return Ok(false);
        }
        let mut changed = false;
        if !title.trim().is_empty() && m.title != title.trim() {
            s.vault.rename_meeting(&uid, title).map_err(|e| e.to_string())?;
            changed = true;
        }
        let existing = s.vault.segments(&uid).map_err(|e| e.to_string())?;
        if existing.len() < segments.len() {
            let raw: Vec<RawSegment> = segments[existing.len()..]
                .iter()
                .map(|seg| RawSegment {
                    start_ms: seg.start_ms,
                    end_ms: seg.end_ms,
                    speaker: seg.speaker.clone(),
                    text: seg.text.clone(),
                })
                .collect();
            let saved = s.vault.append_transcript(&uid, &raw).map_err(|e| e.to_string())?;
            if !saved.is_empty() {
                changed = true;
            }
        }
        if sync_summary_into_vault(&s.vault, &uid, summary, summary_edited, true)? {
            changed = true;
        }
        Ok(changed)
    })
}

pub fn division_info(meeting_id: &str) -> Result<Option<DivisionInfoDto>, String> {
    let uid = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    with_vault(|s| {
        let Ok(m) = s.vault.meeting(&uid) else {
            return Ok(None);
        };
        let mine = s.vault.is_mine(&m);
        let segs = s.vault.segments(&uid).map_err(|e| e.to_string())?;
        let participants: Vec<ParticipantDto> = m
            .shared_with
            .iter()
            .filter_map(|cid| {
                s.vault.contact(cid).ok().map(|c| ParticipantDto {
                    id: c.id.to_string(),
                    name: c.display_name,
                })
            })
            .collect();
        let author_name = if mine {
            None
        } else {
            participants.first().map(|p| p.name.clone())
        };
        let pending_split_request = s
            .vault
            .split_request_view(&uid)
            .map_err(|e| e.to_string())?
            .map(|req| PendingSplitDto {
                seq: req.first,
                status: serde_json::to_value(req.status)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "queued".into()),
                author: author_name.clone(),
            });
        let resumes = m
            .division
            .resumes
            .iter()
            .map(|(&seq, r)| (seq, r.pause_ms()))
            .collect();
        Ok(Some(DivisionInfoDto {
            meeting_id: m.id.to_string(),
            mine,
            participants,
            threshold_ms: LONG_PAUSE_MS,
            dismissed: m.division.dismissed.iter().copied().collect(),
            resumes,
            pending_split_request,
            segments: segs
                .into_iter()
                .map(|seg| DivisionSegmentDto {
                    seq: seg.seq,
                    start_ms: seg.start_ms,
                    end_ms: seg.end_ms,
                    speaker: seg.speaker,
                    text: seg.text,
                })
                .collect(),
        }))
    })
}

pub fn division_split(meeting_id: &str, seq: u32) -> Result<SplitResultDto, String> {
    let uid = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    with_vault(|s| {
        let child_id = s.vault.split_meeting(&uid, seq).map_err(|e| e.to_string())?;
        let child = s.vault.meeting(&child_id).map_err(|e| e.to_string())?;
        let parent_segs = s.vault.segments(&uid).map_err(|e| e.to_string())?;
        let child_segs = s.vault.segments(&child_id).map_err(|e| e.to_string())?;
        Ok(SplitResultDto {
            child_id: child_id.to_string(),
            child_title: child.title,
            child_started_at: child.started_at.unwrap_or(child.created_at),
            parent_segments: parent_segs
                .into_iter()
                .map(|seg| DivisionSegmentDto {
                    seq: seg.seq,
                    start_ms: seg.start_ms,
                    end_ms: seg.end_ms,
                    speaker: seg.speaker,
                    text: seg.text,
                })
                .collect(),
            child_segments: child_segs
                .into_iter()
                .map(|seg| DivisionSegmentDto {
                    seq: seg.seq,
                    start_ms: seg.start_ms,
                    end_ms: seg.end_ms,
                    speaker: seg.speaker,
                    text: seg.text,
                })
                .collect(),
        })
    })
}

pub fn division_request_split(meeting_id: &str, seq: u32) -> Result<bool, String> {
    let uid = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    with_vault(|s| {
        s.vault
            .request_meeting_split(&uid, seq)
            .map_err(|e| e.to_string())?;
        Ok(true)
    })
}

pub fn division_dismiss_split(meeting_id: &str, seq: u32) -> Result<bool, String> {
    let uid = Uuid::parse_str(meeting_id).map_err(|_| "ID de sesión inválido".to_string())?;
    with_vault(|s| {
        s.vault.dismiss_split(&uid, seq).map_err(|e| e.to_string())?;
        Ok(true)
    })
}

/// Un ciclo completo de sincronización E2EE contra el relay:
/// 1) Aplica solicitudes de división pendientes en bóveda.
/// 2) Envía sobres cifrados de la bandeja de salida (respetando orden por destino).
/// 3) Descarga, verifica firmas Ed25519, descifra HPKE y aplica sobres entrantes + ACK.
pub async fn sync_tick() -> Result<SyncTickResult, String> {
    let (outbox, identity, settings, split_events) = with_vault(|s| {
        let mut st: SyncSettings = s.vault.settings().map_err(|e| e.to_string())?;
        if st.relay_url.trim().is_empty() {
            st.relay_url = default_relay_url();
        }
        if !st.sync_enabled {
            return Ok((Vec::new(), None, st, Vec::new()));
        }
        let changed = s
            .vault
            .apply_waiting_split_requests()
            .map_err(|e| e.to_string())?;
        let split_evs: Vec<SyncEventDto> = changed
            .into_iter()
            .map(|id| SyncEventDto::MeetingUpdated {
                meeting_id: id.to_string(),
            })
            .collect();
        let id = Identity::from_secret_bytes(&s.vault.identity().to_secret_bytes())
            .map_err(|e| e.to_string())?;
        let ob = s.vault.outbox().map_err(|e| e.to_string())?;
        Ok((ob, Some(id), st, split_evs))
    })?;

    if !settings.sync_enabled {
        return Ok(SyncTickResult {
            status: SyncStatusDto {
                online: false,
                disabled: true,
                pending: 0,
                error: None,
                at: now_ms(),
            },
            events: Vec::new(),
        });
    }
    let identity = identity.ok_or_else(|| "Bóveda bloqueada".to_string())?;
    let client = relay_client();

    let mut pending = outbox.len();
    let mut failed_dest: HashSet<(String, String)> = HashSet::new();
    let mut send_error: Option<String> = None;

    for item in outbox {
        let dest = (item.relay_url.clone(), item.mailbox.clone());
        if failed_dest.contains(&dest) {
            continue;
        }
        match client
            .send(&item.relay_url, &item.mailbox, item.envelope.clone())
            .await
        {
            Ok(()) => {
                pending = pending.saturating_sub(1);
                let _ = with_vault(|s| {
                    let _ = s.vault.outbox_done(&item.id);
                    Ok(())
                });
            }
            Err(e) => {
                if !matches!(e, ClientError::RecipientInactive) {
                    send_error.get_or_insert_with(|| e.to_string());
                }
                failed_dest.insert(dest);
            }
        }
    }

    let messages = match client.fetch(&settings.relay_url, &identity).await {
        Ok(msgs) => msgs,
        Err(e) => {
            return Ok(SyncTickResult {
                status: SyncStatusDto {
                    online: false,
                    disabled: false,
                    pending,
                    error: Some(e.to_string()),
                    at: now_ms(),
                },
                events: split_events,
            });
        }
    };

    let mut events = split_events;
    let mut slots_to_delete: Vec<(String, String)> = Vec::new();
    for m in messages {
        let processed = with_vault(|s| {
            s.vault
                .process_incoming(&m.data)
                .map_err(|e| e.to_string())
        });
        match processed {
            Ok(ev) => {
                let _ = client.ack(&settings.relay_url, &identity, &m.id).await;
                match ev {
                    Incoming::DeliveryConfirmed => {}
                    Incoming::Paired {
                        contact,
                        invite_id,
                        delete_token,
                    } => {
                        slots_to_delete.push((invite_id, delete_token));
                        events.push(SyncEventDto::Paired {
                            name: contact.display_name,
                            contact_id: contact.id.to_string(),
                        });
                    }
                    Incoming::PairConfirmed { contact } => {
                        events.push(SyncEventDto::PairConfirmed {
                            name: contact.display_name,
                            contact_id: contact.id.to_string(),
                        });
                    }
                    Incoming::MeetingShared { meeting, from } => {
                        events.push(SyncEventDto::MeetingShared {
                            meeting_id: meeting.id.to_string(),
                            title: meeting.title,
                            from: from.display_name,
                        });
                    }
                    Incoming::MeetingUpdated { meeting_id } => {
                        events.push(SyncEventDto::MeetingUpdated {
                            meeting_id: meeting_id.to_string(),
                        });
                    }
                    Incoming::Segments { meeting_id, count } => {
                        events.push(SyncEventDto::Segments {
                            meeting_id: meeting_id.to_string(),
                            count,
                        });
                    }
                    Incoming::SummaryShared { meeting_id, from } => {
                        events.push(SyncEventDto::SummaryShared {
                            meeting_id: meeting_id.to_string(),
                            from: from.display_name,
                        });
                    }
                }
            }
            Err(_) => {
                // Sobre diferido o inválido; se reintentará en el próximo tick si corresponde.
            }
        }
    }

    for (invite_id, delete_token) in slots_to_delete {
        let _ = client
            .delete_slot(&settings.relay_url, &invite_id, &delete_token)
            .await;
    }

    Ok(SyncTickResult {
        status: SyncStatusDto {
            online: send_error.is_none(),
            disabled: false,
            pending,
            error: send_error,
            at: now_ms(),
        },
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use escriba_core::{
        crypto::KdfParams,
        model::Profile,
        vault::{Incoming, Vault},
    };

    #[test]
    fn shared_meeting_propagates_resumed_segments_renamed_title_and_edited_summary_e2ee() {
        let dir = std::env::temp_dir().join(format!("escriba-sync-update-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dev = [9u8; 32];
        let (va, _) = Vault::create(
            &dir.join("a.db"),
            "clave-alicia-1234",
            &dev,
            Profile { display_name: "Alicia".into(), created_at: 1 },
            KdfParams::INSECURE_FOR_TESTS,
        )
        .unwrap();
        let (vb, _) = Vault::create(
            &dir.join("b.db"),
            "clave-bruno-1234",
            &dev,
            Profile { display_name: "Bruno".into(), created_at: 1 },
            KdfParams::INSECURE_FOR_TESTS,
        )
        .unwrap();

        // Emparejar Alicia <-> Bruno
        let created = va.create_invite("https://relay.example", Some("Bruno".into())).unwrap();
        let secrets = InviteSecrets::from_code(&created.display_code).unwrap();
        let offer = secrets.open_offer(&created.sealed_offer).unwrap();
        let c_alicia_en_bruno = vb.accept_offer(&secrets, &offer, "https://relay.example").unwrap();
        assert_eq!(c_alicia_en_bruno.display_name, "Alicia");
        for item in vb.outbox().unwrap() {
            va.process_incoming(&item.envelope).unwrap();
            vb.outbox_done(&item.id).unwrap();
        }
        for item in va.outbox().unwrap() {
            vb.process_incoming(&item.envelope).unwrap();
            va.outbox_done(&item.id).unwrap();
        }
        let bruno_id = va.contacts().unwrap()[0].id;

        // 1) Alicia crea sesión por UUID, agrega 2 segmentos + resumen v1 y comparte con Bruno.
        let mid = Uuid::new_v4();
        va.ensure_local_meeting_with_id(mid, "Sesión 1", "es", 1_000, Some(5_000)).unwrap();
        va.append_transcript(
            &mid,
            &[
                RawSegment { start_ms: 0, end_ms: 1000, speaker: Some("me".into()), text: "Hola Bruno".into() },
                RawSegment { start_ms: 1500, end_ms: 3000, speaker: Some("Bruno".into()), text: "Todo bien".into() },
            ],
        )
        .unwrap();
        va.share_existing_meeting(&mid, &[bruno_id]).unwrap();
        assert!(sync_summary_into_vault(&va, &mid, Some("## Resumen v1"), false, true).unwrap());
        // Llamar de nuevo sin cambios no duplica ni re-encola.
        assert!(!sync_summary_into_vault(&va, &mid, Some("## Resumen v1"), false, true).unwrap());

        for item in va.outbox().unwrap() {
            vb.process_incoming(&item.envelope).unwrap();
            va.outbox_done(&item.id).unwrap();
        }
        assert_eq!(vb.segments(&mid).unwrap().len(), 2);
        assert_eq!(vb.summaries(&mid).unwrap().last().unwrap().text, "## Resumen v1");

        // 2) Alicia reanuda sesión (agrega segmento 3), renombra y edita el resumen a v2.
        va.rename_meeting(&mid, "Sesión 1 (actualizada)").unwrap();
        va.append_transcript(
            &mid,
            &[RawSegment { start_ms: 4000, end_ms: 6000, speaker: Some("me".into()), text: "Seguimiento final".into() }],
        )
        .unwrap();
        assert!(sync_summary_into_vault(&va, &mid, Some("## Resumen v2 editado"), true, true).unwrap());

        let mut saw_update = false;
        let mut saw_segs = false;
        let mut saw_summary = false;
        for item in va.outbox().unwrap() {
            match vb.process_incoming(&item.envelope).unwrap() {
                Incoming::MeetingUpdated { .. } => saw_update = true,
                Incoming::Segments { count, .. } => saw_segs = count == 1,
                Incoming::SummaryShared { .. } => saw_summary = true,
                _ => {}
            }
            va.outbox_done(&item.id).unwrap();
        }
        assert!(saw_update && saw_segs && saw_summary);
        assert_eq!(vb.meeting(&mid).unwrap().title, "Sesión 1 (actualizada)");
        assert_eq!(vb.segments(&mid).unwrap().len(), 3);
        assert_eq!(vb.summaries(&mid).unwrap().last().unwrap().text, "## Resumen v2 editado");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
