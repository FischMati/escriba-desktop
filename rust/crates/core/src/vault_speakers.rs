use super::*;
use crate::speakers::{SegmentAssignment, SpeakerEdit, SpeakerNotes, VoiceProfile, nameable_group};

impl UnlockedVault {
    pub fn voice_profiles(&self, id: &Uuid) -> Result<Vec<VoiceProfile>> {
        if !self.is_mine(&self.meeting(id)?) {
            return Ok(Vec::new());
        }
        Ok(self.get("voice-profiles", &id.to_string())?.unwrap_or_default())
    }

    pub fn save_voice_profiles(&self, id: &Uuid, profiles: &[VoiceProfile]) -> Result<()> {
        if !self.is_mine(&self.meeting(id)?) {
            return Err(Error::Forbidden("solo quien graba guarda referencias de voz"));
        }
        let sid = id.to_string();
        if profiles.is_empty() {
            self.delete("voice-profiles", &sid)
        } else {
            self.put("voice-profiles", &sid, &profiles)
        }
    }

    pub fn speaker_notes(&self, id: &Uuid) -> Result<SpeakerNotes> {
        let body: Option<Vec<u8>> = self
            .conn
            .query_row(
                "SELECT body FROM speaker_notes WHERE meeting_id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        let mut notes = match body {
            None => SpeakerNotes::default(),
            Some(body) => {
                let plain = crypto::open(
                    &self.meeting_key(id)?,
                    &record_aad("speaker-notes", &id.to_string()),
                    &body,
                )?;
                serde_json::from_slice(&plain)?
            }
        };
        let mut stmt = self.conn.prepare("SELECT seq,body FROM call_names WHERE meeting_id = ?1")?;
        let mut rows = stmt.query([id.to_string()])?;
        if let Some(mut row) = rows.next()? {
            let key = self.meeting_key(id)?;
            loop {
                let seq: u32 = row.get(0)?;
                let body: Vec<u8> = row.get(1)?;
                let plain = crypto::open(&key, &record_aad("call-name", &format!("{id}/{seq}")), &body)?;
                let name = std::str::from_utf8(&plain).map_err(|_| Error::Format("Nombre de llamada inválido".into()))?;
                notes.call_names.insert(seq, name.to_owned());
                let Some(next) = rows.next()? else { break };
                row = next;
            }
        }
        Ok(notes)
    }

    pub fn edit_speakers(
        &self,
        id: &Uuid,
        revision: u64,
        edit: SpeakerEdit,
    ) -> Result<SpeakerNotes> {
        let tx = self.conn.unchecked_transaction()?;
        let key = self.meeting_key(id)?;
        let mut notes = self.speaker_notes(id)?;
        if notes.revision != revision {
            return Err(Error::Format(
                "Otra ventana cambió las voces. Volvé a abrir la sesión.".into(),
            ));
        }
        let meeting = self.meeting(id)?;
        meeting.division.verify_origins(id, &meeting.owner)?;
        let mut changed = false;
        let assignments = match edit {
            SpeakerEdit::Names { names, assignments } => {
                for (voice, name) in &names {
                    if !nameable_group(voice)
                        || name.chars().count() > 80
                        || name.chars().any(char::is_control)
                    {
                        return Err(Error::Format("Nombre de voz inválido".into()));
                    }
                }
                let names = names
                    .into_iter()
                    .filter_map(|(v, n)| {
                        let name = n.trim();
                        (!name.is_empty()).then(|| (v, name.to_owned()))
                    })
                    .collect();
                changed = notes.names != names;
                notes.names = names;
                assignments
            }
            SpeakerEdit::Turns { seq, turns } => vec![SegmentAssignment { seq, turns }],
        };
        for SegmentAssignment { seq, turns } in assignments {
            let segment = self.stored_segment(id, &key, seq)?;
            verify_segment(&meeting, &segment)?;
            if notes.turns.get(&seq).map(Vec::as_slice).unwrap_or_default() != turns {
                notes.assign(&segment, turns)?;
                changed = true;
            }
        }
        if !changed {
            return Ok(notes);
        }
        notes.revision += 1;
        notes.updated_at = now_ms();
        let call_names = std::mem::take(&mut notes.call_names);
        self.store_speaker_notes(id, &key, &notes)?;
        self.queue_speakers_update(&meeting, &notes)?;
        notes.call_names = call_names;
        tx.commit()?;
        Ok(notes)
    }

    /// Oculta localmente segmentos detectados como eco tardío en la pasada final (`echoIds`)
    /// sin modificar los segmentos firmados de la bóveda.
    pub fn hide_echo_segments(&self, id: &Uuid, seqs: &[u32]) -> Result<SpeakerNotes> {
        let tx = self.conn.unchecked_transaction()?;
        let key = self.meeting_key(id)?;
        let mut notes = self.speaker_notes(id)?;
        let mut changed = false;
        for &seq in seqs {
            if notes.hidden.insert(seq) {
                changed = true;
            }
        }
        if !changed {
            return Ok(notes);
        }
        notes.revision += 1;
        notes.updated_at = now_ms();
        let call_names = std::mem::take(&mut notes.call_names);
        self.store_speaker_notes(id, &key, &notes)?;
        notes.call_names = call_names;
        tx.commit()?;
        Ok(notes)
    }

    pub(super) fn queue_speakers_update(&self, meeting: &Meeting, notes: &SpeakerNotes) -> Result<()> {
        if meeting.shared_with.is_empty() {
            return Ok(());
        }
        let body = Body::SpeakersUpdate {
            meeting_id: meeting.id,
            revision: notes.revision,
            updated_at: notes.updated_at,
            names: notes.names.clone(),
            turns: notes.turns.iter().map(|(&seq, t)| (seq, t.clone())).collect(),
        };
        for cid in &meeting.shared_with {
            let Ok(contact) = self.contact(cid) else { continue };
            if contact.status == ContactStatus::Active {
                self.queue(&contact, body.clone())?;
            }
        }
        Ok(())
    }

    pub(super) fn receive_speakers_update(
        &self,
        contact: &Contact,
        sender: &identity::PublicIdentity,
        meeting_id: Uuid,
        revision: u64,
        updated_at: i64,
        names: std::collections::BTreeMap<String, String>,
        turns: Vec<(u32, Vec<crate::speakers::Turn>)>,
    ) -> Result<Incoming> {
        if self.is_deleted(&meeting_id)? {
            return Err(Error::Forbidden("sesión borrada en este equipo"));
        }
        let meeting: Meeting = self.get("meeting", &meeting_id.to_string())?.ok_or(Error::Deferred)?;
        if !meeting.shared_with.contains(&contact.id) {
            return Err(Error::Forbidden("no participa de esa sesión"));
        }
        meeting.division.verify_origins(&meeting_id, &meeting.owner)?;
        for (voice, name) in &names {
            if !nameable_group(voice)
                || name.chars().count() > 80
                || name.chars().any(char::is_control)
            {
                return Err(Error::Format("Nombre de voz inválido".into()));
            }
        }
        let cleaned_names: std::collections::BTreeMap<String, String> = names
            .into_iter()
            .filter_map(|(v, n)| {
                let name = n.trim();
                (!name.is_empty()).then(|| (v, name.to_owned()))
            })
            .collect();

        let current = self.speaker_notes(&meeting_id)?;
        if revision < current.revision {
            return Ok(Incoming::MeetingUpdated { meeting_id });
        }
        if revision == current.revision && current.revision > 0 {
            if updated_at < current.updated_at {
                return Ok(Incoming::MeetingUpdated { meeting_id });
            }
            if updated_at == current.updated_at && sender.sign_pk != meeting.owner {
                return Ok(Incoming::MeetingUpdated { meeting_id });
            }
        }

        let key = self.meeting_key(&meeting_id)?;
        let mut next = SpeakerNotes {
            revision,
            updated_at,
            names: cleaned_names,
            turns: std::collections::BTreeMap::new(),
            call_names: std::collections::BTreeMap::new(),
            hidden: current.hidden,
        };
        for (seq, seg_turns) in turns {
            if meeting.division.was_moved(seq) {
                continue;
            }
            let segment = match self.stored_segment(&meeting_id, &key, seq) {
                Ok(s) => s,
                Err(Error::Db(rusqlite::Error::QueryReturnedNoRows)) => return Err(Error::Deferred),
                Err(e) => return Err(e),
            };
            verify_segment(&meeting, &segment)?;
            next.assign(&segment, seg_turns)?;
        }
        self.store_speaker_notes(&meeting_id, &key, &next)?;
        Ok(Incoming::MeetingUpdated { meeting_id })
    }

    /// Reenvía las correcciones de voces ya guardadas en sesiones compartidas con este contacto
    /// cuando actualiza a una versión que soporta sincronización de voces.
    pub(super) fn resend_speaker_notes(&self, contact: &Contact) -> Result<()> {
        let mut stmt = self.conn.prepare("SELECT meeting_id FROM speaker_notes")?;
        let ids = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for id in ids {
            let sid = id?;
            let Some(meeting) = self.get::<Meeting>("meeting", &sid)? else { continue };
            if !meeting.shared_with.contains(&contact.id) {
                continue;
            }
            let notes = self.speaker_notes(&meeting.id)?;
            if notes.revision == 0 || (notes.names.is_empty() && notes.turns.is_empty()) {
                continue;
            }
            self.queue(
                contact,
                Body::SpeakersUpdate {
                    meeting_id: meeting.id,
                    revision: notes.revision,
                    updated_at: notes.updated_at,
                    names: notes.names,
                    turns: notes.turns.into_iter().collect(),
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn store_call_name(&self, id: &Uuid, key: &SecretKey, seq: u32, name: &str) -> Result<()> {
        let body = crypto::seal(key, &record_aad("call-name", &format!("{id}/{seq}")), name.as_bytes())?;
        self.conn.execute(
            "INSERT INTO call_names(meeting_id,seq,body) VALUES (?1,?2,?3) ON CONFLICT(meeting_id,seq) DO NOTHING",
            params![id.to_string(), seq, body],
        )?;
        Ok(())
    }

    pub(super) fn stored_segment(&self, id: &Uuid, key: &SecretKey, seq: u32) -> Result<Segment> {
        let body: Vec<u8> = self.conn.query_row(
            "SELECT body FROM segments WHERE meeting_id=?1 AND seq=?2", params![id.to_string(), seq], |row| row.get(0),
        )?;
        let plain = crypto::open(key, &segment_aad(id, seq), &body)?;
        Ok(serde_json::from_slice(&plain)?)
    }

    /// Un contacto puede haber recibido el texto con una versión que ignoraba los
    /// nombres de la reunión. Solo se reenvían fragmentos con un nombre de llamada.
    pub(super) fn resend_call_names(&self, contact: &Contact) -> Result<()> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT meeting_id FROM call_names")?;
        let ids = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for id in ids {
            let sid = id?;
            let meeting: Meeting = self.get("meeting", &sid)?.ok_or(Error::Deferred)?;
            if !self.is_mine(&meeting) || !meeting.shared_with.contains(&contact.id) {
                continue;
            }
            let key = self.meeting_key(&meeting.id)?;
            let names: Vec<_> = self.speaker_notes(&meeting.id)?.call_names.into_iter().collect();
            for batch in names.chunks(32) {
                let segments = batch.iter().map(|(seq, _)| self.stored_segment(&meeting.id, &key, *seq))
                    .collect::<Result<Vec<_>>>()?;
                self.queue(contact, Body::Segments {
                    meeting_id: meeting.id,
                    segments,
                    call_names: batch.to_vec(),
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn store_speaker_notes(&self, id: &Uuid, key: &SecretKey, notes: &SpeakerNotes) -> Result<()> {
        let plain = Zeroizing::new(serde_json::to_vec(notes)?);
        let body = crypto::seal(key, &record_aad("speaker-notes", &id.to_string()), &plain)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO speaker_notes(meeting_id,body) VALUES (?1,?2)",
            params![id.to_string(), body],
        )?;
        Ok(())
    }
}
