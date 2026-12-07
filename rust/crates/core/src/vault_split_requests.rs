//! Un participante pide un límite. Sólo el autor mueve los segmentos y firma el
//! certificado. La solicitud sobrevive al ACK del relay y al cierre de la app.
use super::*;
use crate::division::{RequestStatus, SplitRequest, SplitRequestView};

const OUTGOING: &str = "outgoing-split-request";
const WAITING: &str = "waiting-split-request";

#[derive(Serialize, Deserialize)]
struct Outgoing {
    author: Uuid,
    request: SplitRequest,
    status: RequestStatus,
    item: Uuid,
    attempts: u8,
    retry_at: i64,
}

#[derive(Serialize, Deserialize)]
struct Waiting {
    contact: Uuid,
    request: SplitRequest,
}

impl Waiting {
    fn key(&self) -> String {
        format!("{}/{}", self.contact, self.request.source)
    }
}

impl UnlockedVault {
    pub fn split_request_view(&self, source: &Uuid) -> Result<Option<SplitRequestView>> {
        Ok(self
            .get::<Outgoing>(OUTGOING, &source.to_string())?
            .map(|p| SplitRequestView {
                first: p.request.first,
                status: p.status,
            }))
    }

    pub fn request_meeting_split(&self, source: &Uuid, first: u32) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let meeting = self.meeting(source)?;
        if self.is_mine(&meeting) {
            return Err(Error::Forbidden(
                "la sesión ya está en la bóveda de quien grabó",
            ));
        }
        let author = self
            .contact_by_sign_pk(&meeting.owner)?
            .filter(|c| c.status == ContactStatus::Active && meeting.shared_with.contains(&c.id))
            .ok_or(Error::Forbidden(
                "el contacto que grabó ya no comparte esta sesión",
            ))?;
        if meeting.division.cuts.iter().any(|cut| cut.first == first) {
            return Ok(());
        }
        let key = source.to_string();
        if let Some(p) = self.get::<Outgoing>(OUTGOING, &key)? {
            if p.status != RequestStatus::Unavailable {
                return if p.request.first == first {
                    Ok(())
                } else {
                    Err(Error::Forbidden(
                        "ya hay una división pendiente para esta sesión",
                    ))
                };
            }
            self.outbox_done(&p.item)?;
        }
        let segments = self.segments(source)?;
        let pair = segments
            .windows(2)
            .find(|pair| pair[1].seq == first)
            .ok_or(Error::Format(
                "Elegí un límite que deje texto en ambas sesiones.".into(),
            ))?;
        meeting.division.verify_origins(source, &meeting.owner)?;
        for s in pair {
            verify_segment(&meeting, s)?;
        }
        let request = SplitRequest {
            id: Uuid::new_v4(),
            source: *source,
            first,
            prior_cuts: meeting.division.cuts.len(),
            left_signature: pair[0].sig.clone(),
            right_signature: pair[1].sig.clone(),
        };
        let item = self.queue_item(
            &author,
            Body::RequestMeetingSplit {
                request: request.clone(),
            },
        )?;
        self.put(
            OUTGOING,
            &key,
            &Outgoing {
                author: author.id,
                request,
                status: RequestStatus::Queued,
                item,
                attempts: 0,
                retry_at: now_ms() + 60_000,
            },
        )?;
        tx.commit()?;
        Ok(())
    }

    // El sobre entrante ya autenticó al contacto. Tanto la primera entrega como
    // el procesamiento diferido pasan por estas comprobaciones en una transacción.
    pub(super) fn handle_split_request(
        &self,
        contact: &Contact,
        request: &SplitRequest,
    ) -> Result<Incoming> {
        let reply = |status| {
            self.queue(
                contact,
                Body::SplitRequestStatus {
                    source: request.source,
                    request_id: request.id,
                    status,
                },
            )?;
            Ok(Incoming::DeliveryConfirmed)
        };
        let Some(source) = self
            .get::<Meeting>("meeting", &request.source.to_string())?
            .filter(|m| {
                self.is_mine(m)
                    && m.shared_with.contains(&contact.id)
                    && contact.status == ContactStatus::Active
            })
        else {
            return reply(RequestStatus::Unavailable);
        };

        if let Some(cut) = source.division.cuts.get(request.prior_cuts)
            && cut.first == request.first
        {
            self.resend_one_split(contact, cut.child)?;
            return Ok(Incoming::DeliveryConfirmed);
        }
        if source.division.cuts.len() != request.prior_cuts {
            return reply(RequestStatus::Unavailable);
        }
        let segments = self.segments(&source.id)?;
        let Some(pair) = segments.windows(2).find(|p| {
            p[1].seq == request.first
                && p[0].sig == request.left_signature
                && p[1].sig == request.right_signature
        }) else {
            return reply(RequestStatus::Unavailable);
        };
        source.division.verify_origins(&source.id, &source.owner)?;
        for s in pair {
            verify_segment(&source, s)?;
        }
        if source.status == MeetingStatus::Recording {
            let waiting = Waiting {
                contact: contact.id,
                request: request.clone(),
            };
            if let Some(previous) = self.get::<Waiting>(WAITING, &waiting.key())?
                && previous.request.id != request.id
            {
                return reply(RequestStatus::Unavailable);
            }
            self.put(WAITING, &waiting.key(), &waiting)?;
            return reply(RequestStatus::Recording);
        }
        self.split_at_boundary(source, request.first, segments)?;
        Ok(Incoming::MeetingUpdated {
            meeting_id: request.source,
        })
    }

    pub fn apply_waiting_split_requests(&self) -> Result<Vec<Uuid>> {
        let mut updated = Vec::new();
        for waiting in self.list::<Waiting>(WAITING)? {
            let tx = self.conn.unchecked_transaction()?;
            let source = waiting.request.source;
            if self
                .get::<Meeting>("meeting", &source.to_string())?
                .is_some_and(|m| m.status == MeetingStatus::Recording)
            {
                continue;
            }
            if let Some(c) = self.get::<Contact>("contact", &waiting.contact.to_string())?
                && let Incoming::MeetingUpdated { meeting_id } =
                    self.handle_split_request(&c, &waiting.request)?
            {
                updated.push(meeting_id);
            }
            self.delete(WAITING, &waiting.key())?;
            tx.commit()?;
        }
        Ok(updated)
    }

    pub(super) fn receive_request_status(
        &self,
        contact: &Contact,
        source: Uuid,
        request_id: Uuid,
        status: RequestStatus,
    ) -> Result<Incoming> {
        let key = source.to_string();
        if let Some(mut p) = self.get::<Outgoing>(OUTGOING, &key)?
            && p.author == contact.id
            && p.request.id == request_id
            && p.status != RequestStatus::Unavailable
            && status != p.status
            && status != RequestStatus::Queued
        {
            if status == RequestStatus::Unavailable {
                self.outbox_done(&p.item)?;
            }
            p.status = status;
            self.put(OUTGOING, &key, &p)?;
            return Ok(Incoming::MeetingUpdated { meeting_id: source });
        }
        Ok(Incoming::DeliveryConfirmed)
    }

    pub(super) fn reconcile_split_request(
        &self,
        source: Uuid,
        author: Uuid,
        generation: usize,
        first: u32,
    ) -> Result<()> {
        let key = source.to_string();
        if let Some(mut p) = self.get::<Outgoing>(OUTGOING, &key)?
            && p.author == author
            && p.request.prior_cuts == generation
        {
            self.outbox_done(&p.item)?;
            if first == p.request.first {
                self.delete(OUTGOING, &key)?;
            } else {
                p.status = RequestStatus::Unavailable;
                self.put(OUTGOING, &key, &p)?;
            }
        }
        Ok(())
    }

    pub(super) fn retry_split_requests(
        &self,
        now: i64,
        immediately_for: Option<Uuid>,
    ) -> Result<()> {
        for mut p in self.list::<Outgoing>(OUTGOING)? {
            let due = immediately_for.map_or(now >= p.retry_at, |id| p.author == id);
            if p.status == RequestStatus::Unavailable || !due {
                continue;
            }
            if self
                .get::<OutboxItem>("outbox", &p.item.to_string())?
                .is_none()
            {
                p.item = self.queue_item(
                    &self.contact(&p.author)?,
                    Body::RequestMeetingSplit {
                        request: p.request.clone(),
                    },
                )?;
                p.attempts = p.attempts.saturating_add(1);
            }
            p.retry_at = super::division_delivery::next_retry(now, p.attempts);
            self.put(OUTGOING, &p.request.source.to_string(), &p)?;
        }
        Ok(())
    }

    pub(super) fn forget_requests_from(&self, id: Uuid) -> Result<()> {
        self.forget_split_requests(|contact, _| contact == id)
    }

    pub(super) fn forget_meeting_requests(&self, id: Uuid) -> Result<()> {
        self.forget_split_requests(|_, source| source == id)
    }

    fn forget_split_requests(&self, matches: impl Fn(Uuid, Uuid) -> bool) -> Result<()> {
        for p in self.list::<Outgoing>(OUTGOING)? {
            if matches(p.author, p.request.source) {
                self.outbox_done(&p.item)?;
                self.delete(OUTGOING, &p.request.source.to_string())?;
            }
        }
        for w in self.list::<Waiting>(WAITING)? {
            if matches(w.contact, w.request.source) {
                self.delete(WAITING, &w.key())?;
            }
        }
        Ok(())
    }
}
