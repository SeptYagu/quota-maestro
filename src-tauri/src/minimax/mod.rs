//! MiniMax Code desktop (China). Only the native reader sees the bearer token.
mod auth;
pub(crate) mod pause;
mod source;

use crate::codex::{
    reader::{self, FailureKind, ReadFailure, ReadStage},
    RawCodexUsage,
};
use crate::commands::ProviderRuntime;
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    sync::{atomic::Ordering, OnceLock},
    time::Duration,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Extras {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub five_hour_unlimited: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub week_unlimited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bonus_credits_display: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Error {
    Missing,
    Login,
    Expired,
    Network,
    Response,
    Changed,
}
type Result<T> = std::result::Result<T, Error>;

impl Error {
    fn code(self) -> &'static str {
        match self {
            Self::Missing => "minimaxMissing",
            Self::Login => "minimaxLogin",
            Self::Expired => "minimaxExpired",
            Self::Network => "minimaxNetwork",
            Self::Response => "minimaxResponse",
            Self::Changed => "minimaxChanged",
        }
    }
    fn failure(self) -> ReadFailure {
        ReadFailure::new(
            ReadStage::Quota,
            match self {
                Self::Login | Self::Expired => FailureKind::Authentication,
                Self::Missing => FailureKind::NotConnected,
                Self::Network => FailureKind::Transport,
                Self::Changed => FailureKind::Cancelled,
                Self::Response => FailureKind::InvalidResponse,
            },
        )
    }
}

fn client_builder() -> reqwest::ClientBuilder {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
}

fn client() -> Result<&'static Client> {
    static HTTP: OnceLock<Client> = OnceLock::new();
    if let Some(http) = HTTP.get() {
        return Ok(http);
    }
    let http = client_builder()
        .https_only(true)
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| Error::Network)?;
    let _ = HTTP.set(http);
    HTTP.get().ok_or(Error::Network)
}

// Only return allowlisted error codes. Never forward the URL, headers,
// response, or an auth-store parse error to a log or webview.
async fn request(builder: RequestBuilder) -> Result<Value> {
    let mut response = builder.send().await.map_err(|_| Error::Network)?;
    match response.status().as_u16() {
        200..=299 => (),
        401 | 403 => return Err(Error::Expired),
        429 | 500..=599 => return Err(Error::Network),
        _ => return Err(Error::Response),
    }
    let mut body = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| Error::Network)? {
        if body.len() + bytes.len() > 2 * 1024 * 1024 {
            return Err(Error::Response);
        }
        body.extend_from_slice(&bytes);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| Error::Response)?;
    if !value.is_object() || value["success"] == false {
        return Err(Error::Response);
    }
    for (base, code) in [("base_resp", "status_code"), ("baseResp", "statusCode")] {
        if let Some(meta) = value.get(base) {
            match meta[code].as_i64() {
                Some(0) => (),
                Some(1004) => return Err(Error::Expired),
                _ => return Err(Error::Response),
            }
        }
    }
    Ok(value)
}

async fn login() -> Result<auth::Login> {
    tokio::task::spawn_blocking(auth::load)
        .await
        .map_err(|_| Error::Login)?
}

async fn fetch(show_credits: bool) -> Result<RawCodexUsage> {
    let current = login().await?;
    let http = client()?;
    let data = request(
        http.get("https://www.minimaxi.com/backend/account/token_plan/remains_percent")
            .bearer_auth(&current.token),
    )
    .await?;
    let mut raw = source::quota(&data, &current.identity, reader::unix_now())?;
    // The optional ledger has its own deadline. A failed or incomplete
    // page cannot replace the balance with a partial total or mask quota.
    if show_credits {
        if let Ok(Ok(balance)) = tokio::time::timeout(
            Duration::from_secs(6),
            source::credits(http, &current.token),
        )
        .await
        {
            balance.apply(&mut raw);
        }
    }
    if login().await?.identity != current.identity {
        return Err(Error::Changed);
    }
    Ok(raw)
}

pub(crate) async fn read(
    state: &ProviderRuntime,
    generation: u64,
    show_credits: bool,
) -> std::result::Result<RawCodexUsage, String> {
    let result = fetch(show_credits).await;
    let _commit = state.source_commit.lock().await;
    if state.source_generation.load(Ordering::Acquire) != generation
        || !state.is_current()
        || !state.monitor_enabled.load(Ordering::Acquire)
    {
        return Err(Error::Changed.code().to_owned());
    }
    let mut status = state.reader.lock().unwrap_or_else(|e| e.into_inner());
    status.observation = None;
    status.phase = if result.is_ok() { "success" } else { "error" };
    status.failure = result.as_ref().err().map(|e| e.failure());
    result.map_err(|e| e.code().to_owned())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires an explicitly selected local MiniMax Code CN login"]
async fn desktop_read_only() {
    let raw = fetch(true).await.expect("read the current desktop quota");
    assert!(raw.account_id.is_some());
    assert!(raw.five_hour.used_percent.is_some() || raw.minimax.five_hour_unlimited);
    assert!(raw.weekly.used_percent.is_some() || raw.minimax.week_unlimited);
    assert!(
        raw.credits_balance.is_some() && raw.minimax.bonus_credits_display.is_some(),
        "verify the optional ledger"
    );
}
