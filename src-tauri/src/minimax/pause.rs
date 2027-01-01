//! Cooperative pause for explicitly enabled MiniMax desktop sessions.
//! Never opens the diagnostic port, approves prompts, or restarts the client.
use super::{login, request};
use crate::{
    codex::{reader::unix_now, RawCodexUsage},
    commands::ProviderRuntime,
    config::{OverlaySettings, Provider},
    pause_control::{AutoPauseStatus, BridgeConnection},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use uuid::Uuid;

const MAX_AGE: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Issue {
    Unavailable,
    Invalid,
    Unknown,
    Storage,
    Changed,
}
type Result<T> = std::result::Result<T, Issue>;

impl Issue {
    fn reason(self) -> &'static str {
        match self {
            Self::Unavailable => "minimaxUnavailable",
            Self::Unknown => "submissionUnknown",
            Self::Storage => "minimaxStorage",
            Self::Invalid => "minimaxInvalid",
            Self::Changed => "minimaxChanged",
        }
    }
}

#[derive(Debug, PartialEq, Clone)]
struct Plan {
    account: String,
    at: i64,
    cycles: Vec<(String, i64)>,
}
impl Plan {
    fn new(raw: &RawCodexUsage, settings: &OverlaySettings, now: i64) -> Result<Self> {
        let pref = settings.preference(Provider::MiniMax);
        if settings.provider != Provider::MiniMax
            || !pref.monitor_enabled
            || !pref.protection_enabled
        {
            return Err(Issue::Changed);
        }
        let account = raw
            .account_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or(Issue::Invalid)?;
        let mut cycles = vec![];
        for (name, window, unlimited, threshold) in [
            (
                "5h",
                &raw.five_hour,
                raw.minimax.five_hour_unlimited,
                pref.five_hour_threshold_percent,
            ),
            (
                "week",
                &raw.weekly,
                raw.minimax.week_unlimited,
                pref.weekly_threshold_percent,
            ),
        ] {
            if unlimited {
                continue;
            }
            let used = window
                .used_percent
                .filter(|u| (0.0..=100.0).contains(u))
                .ok_or(Issue::Invalid)?;
            if window.resets_at.is_some_and(|t| t <= now) {
                return Err(Issue::Invalid);
            }
            if used >= 100.0 - f64::from(threshold) {
                let end = window.resets_at.ok_or(Issue::Invalid)?;
                let duration = if name == "5h" { 18000 } else { 604800 };
                if end > now + duration + 300 {
                    return Err(Issue::Invalid);
                }
                cycles.push((name.to_string(), end));
            }
        }
        let plan = Self {
            account: account.to_owned(),
            at: raw.fetched_at,
            cycles,
        };
        if !plan.fresh(now) {
            return Err(Issue::Invalid);
        }
        Ok(plan)
    }
    fn fresh(&self, now: i64) -> bool {
        self.at > 0
            && self.at <= now + 5
            && now.saturating_sub(self.at) <= MAX_AGE
            && self.cycles.iter().all(|(_, end)| *end > now)
    }
    fn text(&self, template: &str) -> Result<String> {
        let end = self
            .cycles
            .iter()
            .map(|(_, end)| *end)
            .max()
            .ok_or(Issue::Invalid)?;
        let time = chrono::DateTime::from_timestamp(end.checked_add(60).ok_or(Issue::Invalid)?, 0)
            .ok_or(Issue::Invalid)?;
        let resume = time.format("%Y-%m-%d %H:%M:%S UTC").to_string();
        Ok(template
            .replace("{resumeAt}", &resume)
            .replace("{resume_at}", &resume))
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
enum Outcome {
    Attempted,
    Sent,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    version: u32,
    account: String,
    cycles: Vec<(String, i64)>,
    deliveries: BTreeMap<String, Outcome>,
}

impl Ledger {
    fn open(path: &Path, plan: &Plan) -> Result<Self> {
        let mut ledger = match std::fs::read(path) {
            Ok(bytes) => {
                let saved: Self = serde_json::from_slice(&bytes).map_err(|_| Issue::Storage)?;
                if saved.version != 1
                    || saved.account.is_empty()
                    || saved.cycles.len() > 2
                    || saved
                        .cycles
                        .iter()
                        .any(|(window, end)| !matches!(window.as_str(), "5h" | "week") || *end <= 0)
                    || (saved.cycles.is_empty() && !saved.deliveries.is_empty())
                    || saved.deliveries.len() > 4096
                    || saved.deliveries.keys().any(|hash| {
                        hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                {
                    return Err(Issue::Storage);
                }
                saved
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self {
                version: 1,
                account: plan.account.clone(),
                cycles: vec![],
                deliveries: Default::default(),
            },
            Err(_) => return Err(Issue::Storage),
        };
        if ledger.cycles != plan.cycles || ledger.account != plan.account {
            if ledger.account != plan.account
                || !ledger.cycles.iter().any(|c| plan.cycles.contains(c))
            {
                ledger.deliveries.clear();
            }
            ledger.account.clone_from(&plan.account);
            ledger.cycles.clone_from(&plan.cycles);
            ledger.save(path)?;
        }
        Ok(ledger)
    }
    fn save(&self, path: &Path) -> Result<()> {
        agent_bridge::write_json_atomic(path, self).map_err(|_| Issue::Storage)
    }
}

fn running(session: &Value) -> bool {
    if [
        "archived",
        "isArchived",
        "is_archived",
        "hidden",
        "isHidden",
        "is_hidden",
    ]
    .iter()
    .any(|key| session[*key] == true || session[*key] == 1)
        || session["visibility"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("hidden"))
    {
        return false;
    }
    let status = &session["status"];
    let status = status
        .get("status_type")
        .or_else(|| status.get("statusType"))
        .or_else(|| status.get("type"))
        .unwrap_or(status);
    status == 1 || matches!(status.as_str(), Some("1" | "started" | "running"))
}

fn session_id(value: &Value) -> Option<&str> {
    value["session_id"]
        .as_str()
        .or_else(|| value["sessionId"].as_str())
        .filter(|s| !s.is_empty() && s.len() <= 512)
}

struct Sidecar {
    client: reqwest::Client,
    base: url::Url,
}

impl Sidecar {
    fn new(port: u16) -> Result<Self> {
        let base = url::Url::parse(&format!("http://127.0.0.1:{port}/minimax-desktop/api/v1/"))
            .map_err(|_| Issue::Invalid)?;
        let client = super::client_builder()
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()
            .map_err(|_| Issue::Unavailable)?;
        Ok(Self { client, base })
    }
    fn url(&self, path: &[&str]) -> Result<url::Url> {
        if path
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == ".." || s.len() > 512)
        {
            return Err(Issue::Invalid);
        }
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Issue::Invalid)?
            .pop_if_empty()
            .extend(path.iter().copied());
        Ok(url)
    }
    async fn get(&self, path: &[&str]) -> Result<Value> {
        request(self.client.get(self.url(path)?))
            .await
            .map_err(|_| Issue::Unavailable)
    }
    async fn discover(&self, low: bool) -> Result<Vec<String>> {
        let agents = self.get(&["agent"]).await?;
        let agents = agents["agents"].as_array().ok_or(Issue::Unavailable)?;
        if !low {
            return Ok(vec![]);
        }
        let mut ids = vec![];
        let mut seen = HashSet::new();
        for agent in agents {
            let name = agent["name"].as_str().ok_or(Issue::Unavailable)?;
            let mut cursor = String::new();
            let mut cursors = HashSet::new();
            loop {
                let mut url = self.url(&["agent", name, "session"])?;
                url.query_pairs_mut().append_pair("limit", "100");
                if !cursor.is_empty() {
                    url.query_pairs_mut().append_pair("cursor", &cursor);
                }
                let page = request(self.client.get(url))
                    .await
                    .map_err(|_| Issue::Unavailable)?;
                for session in page["sessions"].as_array().ok_or(Issue::Unavailable)? {
                    if let Some(id) = session_id(session).filter(|_| running(session)) {
                        if seen.insert(id.to_string()) {
                            ids.push(id.to_string());
                        }
                    }
                }
                if page["has_more"] != true && page["hasMore"] != true {
                    break;
                }
                cursor = page["next_cursor"]
                    .as_str()
                    .or_else(|| page["nextCursor"].as_str())
                    .filter(|s| !s.is_empty() && s.len() <= 2048)
                    .ok_or(Issue::Unavailable)?
                    .to_owned();
                if !cursors.insert(cursor.clone()) || cursors.len() > 100 {
                    return Err(Issue::Unavailable);
                }
            }
        }
        Ok(ids)
    }
}

#[derive(Default)]
pub(crate) struct Control {
    task: Option<tauri::async_runtime::JoinHandle<()>>,
    epoch: u64,
    report: Option<Result<Report>>,
}
#[derive(Debug, Clone, Copy, Default)]
struct Report {
    low: bool,
    sent: u64,
    uncertain: bool,
}

impl Control {
    pub(crate) fn cancel(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        self.report = None;
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(crate) fn project(&self, status: &mut AutoPauseStatus) {
        status.reader = None;
        status.targets.clear();
        status.paused_threads.clear();
        status.mode = "cooperative".into();
        status.reason = None;
        status.connection = BridgeConnection::Unknown;
        if !status.enabled {
            status.summary = "off".into();
            return;
        }
        let issue = match status.quota_health.as_str() {
            "error" => Some("quotaReadFailed"),
            "stale" => Some("quotaStale"),
            _ => None,
        };
        if let Some(reason) = issue {
            status.summary = "needsAttention".into();
            status.reason = Some(reason.into());
            return;
        }
        match self.report {
            None => status.summary = "checking".into(),
            Some(Err(error)) => {
                if error == Issue::Unavailable {
                    status.connection = BridgeConnection::Unavailable;
                }
                status.summary = "needsAttention".into();
                status.reason = Some(error.reason().into());
            }
            Some(Ok(report)) => {
                status.connection = BridgeConnection::Available;
                status.accepted_request_count = report.sent;
                status.confirmed_count = report.sent;
                status.summary = if report.uncertain {
                    status.reason = Some(Issue::Unknown.reason().into());
                    "needsAttention"
                } else if report.sent > 0 {
                    "pauseRequested"
                } else if report.low {
                    "quotaLow"
                } else {
                    "armed"
                }
                .into();
            }
        }
    }
}

pub(crate) fn default_template(language: &str) -> &'static str {
    match crate::commands::resolve_locale(language) {
        "zh-CN" => "额度即将耗尽，请暂停当前工作。设置一次性定时任务，在 {resumeAt} 继续当前任务。",
        "zh-Hant" => "額度即將用盡，請暫停目前工作。設定一次性排程，在 {resumeAt} 繼續目前任務。",
        "ru-RU" => "Лимит почти исчерпан. Приостанови работу и запланируй однократное продолжение этой задачи на {resumeAt}.",
        _ => "Quota is running low. Pause work and schedule a one-time continuation of this task for {resumeAt}.",
    }
}

fn eligible(session: &Value, plan: &Plan) -> bool {
    if !running(session) {
        return false;
    }
    // An explicit external model provider has a different quota.
    let mut model = None;
    for row in [
        &session["effective_model"],
        &session["effectiveModel"],
        &session["model"],
        session,
    ] {
        let provider = row["provider_id"]
            .as_str()
            .or_else(|| row["providerId"].as_str())
            .unwrap_or("");
        if !provider.is_empty() && !provider.eq_ignore_ascii_case("minimax") {
            return false;
        }
        model = model.or_else(|| {
            row.as_str()
                .or_else(|| {
                    ["model_id", "modelId", "model_name", "modelName"]
                        .iter()
                        .find_map(|key| row[*key].as_str())
                })
                .filter(|id| !id.is_empty())
        });
    }
    if plan.cycles.iter().any(|(name, _)| name == "week") {
        return true;
    }
    // Models that do not draw from the five-hour quota remain usable.
    let name = model
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .replace([' ', '_', '-', '.'], "");
    !matches!(
        name.as_str(),
        "m4" | "minimaxm4" | "deepseekflash" | "deepseekv41flash" | "deepseek41flash"
    )
}

async fn deliver<F, Fut>(
    api: &Sidecar,
    path: &Path,
    plan: &Plan,
    template: &str,
    authorized: F,
) -> Result<Report>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    if !plan.fresh(unix_now()) || !authorized().await {
        return Err(Issue::Changed);
    }
    let mut ledger = Ledger::open(path, plan)?;
    let low = !plan.cycles.is_empty();
    let ids = api.discover(low).await?;
    let mut failed = false;
    for id in ids {
        let key = format!("{:x}", Sha256::digest(id.as_bytes()));
        if ledger.deliveries.contains_key(&key) {
            continue;
        }
        if ledger.deliveries.len() >= 4096 {
            return Err(Issue::Storage);
        }
        let Ok(current) = api.get(&["session", &id]).await else {
            failed = true;
            continue;
        };
        let session = &current["session"];
        if session_id(session) != Some(id.as_str()) || !eligible(session, plan) {
            continue;
        }
        let text = plan.text(template)?;
        let url = api.url(&["session", &id, "queue"])?;
        if !authorized().await || !plan.fresh(unix_now()) {
            return Err(Issue::Changed);
        }
        // Persist *before* admission. A timeout may mean the queue already
        // owns the message. Never automatically retry an uncertain delivery.
        ledger.deliveries.insert(key.clone(), Outcome::Attempted);
        ledger.save(path)?;
        let end = plan
            .cycles
            .iter()
            .map(|(_, end)| *end)
            .min()
            .ok_or(Issue::Invalid)?;
        let expires_at = (unix_now() + 60).min(end) * 1000;
        let body = json!({
            "content": text,
            "client_request_id": Uuid::new_v4().simple().to_string(),
            "expires_at": expires_at,
        });
        let queued = request(api.client.post(url).json(&body)).await;
        let Ok(queued) = queued else {
            continue;
        };
        let Some(item) = queued["item_id"]
            .as_str()
            .or_else(|| queued["itemId"].as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !authorized().await || !plan.fresh(unix_now()) {
            return Err(Issue::Changed);
        }
        // Target only our own queue entry, never a queued user prompt.
        if request(
            api.client
                .post(api.url(&["session", &id, "steer"])?)
                .json(&json!({"queue_item_id":item})),
        )
        .await
        .is_ok_and(|reply| {
            reply["success"] == true
                || reply["base_resp"]["status_code"] == 0
                || reply["baseResp"]["statusCode"] == 0
        }) {
            ledger.deliveries.insert(key, Outcome::Sent);
            ledger.save(path)?;
        }
    }
    if failed {
        return Err(Issue::Unavailable);
    }
    Ok(Report {
        low,
        sent: ledger
            .deliveries
            .values()
            .filter(|o| **o == Outcome::Sent)
            .count() as u64,
        uncertain: ledger.deliveries.values().any(|o| *o == Outcome::Attempted),
    })
}

fn port() -> u16 {
    std::env::var("MAVIS_ELECTRON_DIAGNOSTIC_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| *v != 0)
        .unwrap_or(18492)
}

pub(crate) fn schedule(
    state: &Arc<ProviderRuntime>,
    settings: &OverlaySettings,
    raw: &RawCodexUsage,
    generation: u64,
) {
    let mut control = state
        .minimax_control
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    control.cancel();
    if !settings.preference(Provider::MiniMax).protection_enabled {
        return;
    }
    let plan = match Plan::new(raw, settings, unix_now()) {
        Ok(plan) => plan,
        Err(err) => {
            control.report = Some(Err(err));
            state.services.status_wake.notify_one();
            return;
        }
    };
    let template = if crate::pause_message::valid_message(&settings.minimax_pause_message) {
        settings.minimax_pause_message.clone()
    } else {
        default_template(&settings.language).to_owned()
    };
    let path = state
        .config_manager
        .runtime_dir()
        .join("minimax-pause-state.json");
    let epoch = control.epoch;
    let state = state.clone();
    control.task = Some(tauri::async_runtime::spawn(async move {
        let _worker = state.minimax_worker.lock().await;
        let authorize = || async {
            let Ok(current) = login().await else {
                return false;
            };
            current.identity == plan.account
                && state.is_current()
                && state.monitor_enabled.load(Ordering::Acquire)
                && state.source_generation.load(Ordering::Acquire) == generation
                && state
                    .minimax_control
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .epoch
                    == epoch
        };
        let result = tokio::time::timeout(Duration::from_secs(25), async {
            let api = Sidecar::new(port())?;
            deliver(&api, &path, &plan, &template, authorize).await
        })
        .await
        .unwrap_or(Err(Issue::Unknown));
        let mut control = state
            .minimax_control
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if control.epoch == epoch {
            control.report = Some(result);
            state.services.status_wake.notify_one();
        }
    }));
}

#[cfg(test)]
mod tests;
