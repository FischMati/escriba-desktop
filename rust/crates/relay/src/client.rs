//! Cliente HTTP del relay (lo usa la app; corre en Rust, nunca en el WebView).

use std::time::Duration;

use data_encoding::HEXLOWER;
use escriba_core::{identity::Identity, invite, now_ms};
use reqwest::{Method, RequestBuilder, StatusCode};

use crate::*;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("no se pudo contactar al relay: {0}")]
    Network(String),
    #[error("el relay respondió {0}")]
    Status(u16),
    /// El destinatario todavía no activó su buzón en ese relay (no abrió la app allí).
    #[error("la otra persona todavía no se conectó a este relay")]
    RecipientInactive,
    #[error("respuesta inválida del relay")]
    Invalid,
    /// Ver `escriba_core::vault::valid_relay_url`.
    #[error("la URL del relay no es válida: tiene que empezar con https://")]
    BadUrl,
}

impl From<reqwest::Error> for ClientError {
    fn from(e: reqwest::Error) -> Self {
        ClientError::Network(e.without_url().to_string())
    }
}

#[derive(Clone)]
pub struct RelayClient {
    http: reqwest::Client,
}

impl Default for RelayClient {
    fn default() -> Self {
        Self::new()
    }
}

impl RelayClient {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .user_agent("escriba")
            .build()
            .expect("cliente HTTP");
        RelayClient { http }
    }

    /// Todas las URLs pasan por acá, también las guardadas antes de que existiera la validación
    /// actual y la que llega de otra persona al vincularse.
    fn url(base: &str, path: &str) -> Result<String, ClientError> {
        if !escriba_core::vault::valid_relay_url(base) {
            return Err(ClientError::BadUrl);
        }
        Ok(format!("{}{}", base.trim_end_matches('/'), path))
    }

    pub async fn health(&self, base: &str) -> Result<(), ClientError> {
        let r = self.http.get(Self::url(base, "/v1/health")?).send().await?;
        ok(r.status())
    }

    /// Publica la oferta de invitación. `Ok(false)` si el slot ya existía.
    pub async fn put_slot(&self, base: &str, id: &str, data: Vec<u8>, delete_token: &str) -> Result<bool, ClientError> {
        let r = self
            .http
            .put(Self::url(base, &format!("/v1/slots/{id}"))?)
            .header(HDR_DELETE_HASH, invite::delete_token_hash(delete_token))
            .body(data)
            .send()
            .await?;
        match r.status() {
            StatusCode::CREATED => Ok(true),
            StatusCode::CONFLICT => Ok(false),
            s => Err(ClientError::Status(s.as_u16())),
        }
    }

    pub async fn get_slot(&self, base: &str, id: &str) -> Result<Option<Vec<u8>>, ClientError> {
        let r = self.http.get(Self::url(base, &format!("/v1/slots/{id}"))?).send().await?;
        match r.status() {
            StatusCode::OK => Ok(Some(r.bytes().await?.to_vec())),
            StatusCode::NOT_FOUND => Ok(None),
            s => Err(ClientError::Status(s.as_u16())),
        }
    }

    pub async fn delete_slot(&self, base: &str, id: &str, delete_token: &str) -> Result<(), ClientError> {
        let r = self
            .http
            .delete(Self::url(base, &format!("/v1/slots/{id}"))?)
            .header(HDR_DELETE_TOKEN, delete_token)
            .send()
            .await?;
        match r.status() {
            StatusCode::NO_CONTENT | StatusCode::NOT_FOUND => Ok(()),
            s => Err(ClientError::Status(s.as_u16())),
        }
    }

    pub async fn send(&self, base: &str, mailbox: &str, envelope: Vec<u8>) -> Result<(), ClientError> {
        let r = self
            .http
            .post(Self::url(base, &format!("/v1/mailboxes/{mailbox}"))?)
            .body(envelope)
            .send()
            .await?;
        if r.status() == StatusCode::NOT_FOUND {
            return Err(ClientError::RecipientInactive);
        }
        ok(r.status())
    }

    pub async fn fetch(&self, base: &str, me: &Identity) -> Result<Vec<StoredMessage>, ClientError> {
        let path = format!("/v1/mailboxes/{}", me.public().mailbox_id());
        let r = self.signed(Method::GET, base, &path, me)?.send().await?;
        ok(r.status())?;
        let body = r.bytes().await?;
        serde_json::from_slice(&body).map_err(|_| ClientError::Invalid)
    }

    pub async fn ack(&self, base: &str, me: &Identity, msg_id: &str) -> Result<(), ClientError> {
        let path = format!("/v1/mailboxes/{}/{msg_id}", me.public().mailbox_id());
        let r = self.signed(Method::DELETE, base, &path, me)?.send().await?;
        ok(r.status())
    }

    fn signed(&self, method: Method, base: &str, path: &str, me: &Identity) -> Result<RequestBuilder, ClientError> {
        let url = Self::url(base, path)?;
        let ts = now_ms();
        let sig = me.sign(&auth_message(method.as_str(), path, ts));
        Ok(self
            .http
            .request(method, url)
            .header(HDR_KEY, HEXLOWER.encode(&me.public().sign_pk))
            .header(HDR_TS, ts.to_string())
            .header(HDR_SIG, HEXLOWER.encode(&sig)))
    }
}

fn ok(s: StatusCode) -> Result<(), ClientError> {
    if s.is_success() { Ok(()) } else { Err(ClientError::Status(s.as_u16())) }
}
