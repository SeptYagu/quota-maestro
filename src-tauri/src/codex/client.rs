use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, Command};
#[cfg(test)]
use tokio::time::timeout;

use super::reader::{
    self, AttemptSource, FailureKind, ObservationTiming, ObservedUsage, ReadDiagnostic, ReadEvent,
    ReadFailure, ReadObserver, ReadStage, StderrSummary,
};
use tokio::time::{timeout_at, Instant};

const CREATE_NO_WINDOW: u32 = 0x08000000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct QuotaSnapshot {
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
    pub window_duration_mins: Option<u32>,
}

/// Original bridge observations, independent of display expiry and notification eligibility.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapturedWindows {
    pub five_hour: Option<agent_bridge::WindowSnapshot>,
    pub weekly: Option<agent_bridge::WindowSnapshot>,
    pub argon: Option<agent_bridge::WindowSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RawCodexUsage {
    pub account_id: Option<String>,
    /// The source returned exactly one weekly window. A malformed or
    /// temporarily unreadable five-hour row does not qualify.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub weekly_only: bool,
    #[serde(flatten, default)]
    pub minimax: crate::minimax::Extras,
    pub five_hour: QuotaSnapshot,
    pub weekly: QuotaSnapshot,
    pub credits_display: String,
    pub credits_balance: Option<String>,
    pub has_credits: bool,
    pub fetched_at: i64,
    /// Antigravity's extra weekly windows. Other providers leave it empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity_weekly: Option<AntigravityWeeklies>,
    #[serde(skip)]
    pub captured_windows: Option<CapturedWindows>,
    /// Claude and Antigravity's original 5h observation before display expiry.
    /// For Antigravity, None also excludes both notifications (unverified
    /// account/pool). Some(default) means verified, but no 5h reading.
    #[serde(skip)]
    pub notification_five_hour: Option<QuotaSnapshot>,
    /// The quota pool this reading was projected from (Antigravity only), so
    /// usage history can tell pools apart. Other providers leave it empty.
    #[serde(skip)]
    pub quota_pool: Option<&'static str>,
}

/// Legacy Antigravity snapshots can contain two weekly pools. History keeps
/// them separate. The projected weekly window drives the overlay and protection.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AntigravityWeeklies {
    /// Argon's weekly (WTU) window.
    #[serde(default)]
    pub argon: Option<QuotaSnapshot>,
    /// True when Argon is the projected pool, so `weekly` already is Argon's.
    #[serde(default)]
    pub weekly_is_argon: bool,
    /// Store Gemini's weekly history separately when Argon is projected.
    #[serde(default)]
    pub gemini: Option<QuotaSnapshot>,
}

/// The display-only Antigravity readings; every field is empty for other providers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AntigravityReadings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argon_week_remaining_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argon_week_resets_at: Option<i64>,
    /// True when the projected weekly limit belongs to the legacy Argon pool.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub weekly_is_argon: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_week_remaining_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_week_resets_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CodexUsage {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub weekly_only: bool,
    #[serde(flatten, default)]
    pub minimax: crate::minimax::Extras,
    pub five_hour_remaining_percent: Option<u32>,
    pub five_hour_burn_rate_per_hour: Option<f64>,
    pub week_remaining_percent: Option<u32>,
    pub week_burn_rate_per_hour: Option<f64>,
    pub credits_display: String,
    pub credits_balance: Option<String>,
    pub has_credits: bool,
    pub five_hour_resets_at: Option<i64>,
    pub week_resets_at: Option<i64>,
    pub fetched_at: i64,
    #[serde(flatten, default)]
    pub antigravity: AntigravityReadings,
}

impl CodexUsage {
    pub fn weekly_only(&self) -> bool {
        self.weekly_only && self.five_hour_remaining_percent.is_none()
            && self.five_hour_resets_at.is_none()
            && self.week_remaining_percent.is_some_and(|p| p <= 100)
            && self.week_resets_at.is_none_or(|end| end > self.fetched_at)
    }

    /// When it was read, if it has a quota or a balance that can be shown.
    pub(crate) fn displayable_at(&self) -> Option<i64> {
        (self.five_hour_remaining_percent.is_some()
            || self.week_remaining_percent.is_some()
            || self.minimax.five_hour_unlimited || self.minimax.week_unlimited
            || (self.has_credits && self.credits_balance.is_some()))
        .then_some(self.fetched_at)
    }
}

impl RawCodexUsage {
    pub fn weekly_only(&self) -> bool {
        self.weekly_only && self.five_hour.used_percent.is_none() && self.five_hour.resets_at.is_none()
            && self.weekly.used_percent.is_some_and(|p| (0.0..=100.0).contains(&p))
            && self.weekly.resets_at.is_none_or(|end| end > self.fetched_at)
    }

    pub fn to_ui(
        &self,
        five_hour_burn_rate_per_hour: Option<f64>,
        week_burn_rate_per_hour: Option<f64>,
    ) -> CodexUsage {
        CodexUsage {
            minimax: self.minimax.clone(),
            weekly_only: self.weekly_only(),
            five_hour_remaining_percent: remaining_percent(self.five_hour.used_percent),
            five_hour_burn_rate_per_hour,
            week_remaining_percent: remaining_percent(self.weekly.used_percent),
            week_burn_rate_per_hour,
            credits_display: self.credits_display.clone(),
            credits_balance: self.credits_balance.clone(),
            has_credits: self.has_credits,
            five_hour_resets_at: self.five_hour.resets_at,
            week_resets_at: self.weekly.resets_at,
            fetched_at: self.fetched_at,
            antigravity: self.antigravity_weekly.as_ref().map_or_else(AntigravityReadings::default, |extra| {
                AntigravityReadings {
                    argon_week_remaining_percent: extra.argon.as_ref().and_then(|w| remaining_percent(w.used_percent)),
                    argon_week_resets_at: extra.argon.as_ref().and_then(|w| w.resets_at),
                    weekly_is_argon: extra.weekly_is_argon,
                    gemini_week_remaining_percent: extra.gemini.as_ref().and_then(|w| remaining_percent(w.used_percent)),
                    gemini_week_resets_at: extra.gemini.as_ref().and_then(|w| w.resets_at),
                }
            }),
        }
    }
}

fn remaining_percent(used_percent: Option<f64>) -> Option<u32> {
    used_percent.map(|used| (100.0 - used).clamp(0.0, 100.0).round() as u32)
}

pub struct CodexClient {
    exe_path: Option<PathBuf>,
    version_attempt: Option<VersionAttempt>,
}

struct VersionAttempt {
    exe: PathBuf,
    modified: Option<u64>,
    at: Instant,
}

impl VersionAttempt {
    fn recent(&self, exe: &Path, modified: Option<u64>, now: Instant) -> bool {
        self.exe == exe && self.modified == modified
            && now.saturating_duration_since(self.at) < Duration::from_secs(300)
    }
}

impl CodexClient {
    pub fn new() -> Self {
        Self { exe_path: None, version_attempt: None }
    }

    pub async fn fetch_usage(
        &mut self,
        observer: &mut impl ReadObserver,
    ) -> std::result::Result<ObservedUsage, ReadFailure> {
        reader::read_with_policy(self, observer, reader::REFRESH_BUDGET).await
    }
}

impl AttemptSource for CodexClient {
    async fn attempt(
        &mut self,
        deadline: Instant,
        attempt: u8,
        observer: &mut impl ReadObserver,
    ) -> std::result::Result<ObservedUsage, ReadFailure> {
        let started = Instant::now();
        let mut report = ReadDiagnostic::new(attempt);
        let result = async {
            if !self.exe_path.as_ref().is_some_and(|p| p.is_file()) {
                self.exe_path =
                    super::finder::find_codex_executable(deadline - reader::CLEANUP_BUDGET).await?;
            }
            for spawn_attempt in 0..2 {
                let exe = self.exe_path.as_ref().ok_or_else(|| {
                    ReadFailure::new(ReadStage::Discovery, FailureKind::MissingExecutable)
                })?;
                report.executable_kind = Some(
                    if exe
                        .file_name()
                        .is_some_and(|name| name.eq_ignore_ascii_case("codex.exe"))
                    {
                        reader::ExecutableKind::Codex
                    } else {
                        reader::ExecutableKind::Custom
                    },
                );
                report.executable_modified_at = exe
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|at| at.as_secs());
                // Check the shared deadline after discovery, before launching anything.
                if Instant::now() >= deadline - reader::CLEANUP_BUDGET {
                    return Err(ReadFailure::timeout(ReadStage::Discovery));
                }
                match usage_command(exe).arg("app-server").spawn() {
                    Ok(child) => {
                        let modified = report.executable_modified_at;
                        report.cli_version = cached_cli_version(exe, modified);
                        // A slow/unsupported --version must not double process
                        // launches on every fast refresh or retry. A changed
                        // executable is eligible immediately.
                        let now = Instant::now();
                        let mut version_probe = if report.cli_version.is_none()
                            && !self.version_attempt.as_ref().is_some_and(|v| v.recent(exe, modified, now))
                        {
                            self.version_attempt = Some(VersionAttempt { exe: exe.clone(), modified, at: now });
                            Some(start_version_probe(exe, deadline))
                        } else {
                            None
                        };
                        let result = attempt_child(child, deadline, observer, &mut report).await;
                        // Version metadata never delays the quota result.
                        if let Some(probe) = &mut version_probe {
                            if probe.0.is_finished() {
                                if let Ok(Some(version)) = (&mut probe.0).await {
                                    *CLI_VERSION.lock().unwrap_or_else(|p| p.into_inner()) =
                                        Some((exe.clone(), modified, version.clone()));
                                    report.cli_version = Some(version);
                                }
                            }
                        }
                        return result;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound && spawn_attempt == 0 => {
                        self.exe_path =
                            super::finder::find_codex_executable(deadline - reader::CLEANUP_BUDGET)
                                .await?;
                    }
                    Err(error) => return Err(ReadFailure::io(ReadStage::Spawn, &error)),
                }
            }
            unreachable!()
        }
        .await;
        // Protocol failures are reported before cleanup; discovery/spawn failures
        // reach the observer here, before the recovery delay.
        if report.failure.is_none() {
            if let Err(error) = &result {
                observer.event(ReadEvent::Failed(error.clone())).await;
            }
        }
        report.success = result.is_ok();
        report.failure = result.as_ref().err().cloned();
        report.elapsed_ms = reader::millis(started.elapsed());
        observer.event(ReadEvent::Finished(report)).await;
        result
    }
}

fn usage_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .creation_flags(CREATE_NO_WINDOW)
        // Also covers cancellation and early errors before explicit cleanup.
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[cfg(test)]
async fn fetch_usage_from_child(child: Child, timeout_duration: Duration) -> Result<RawCodexUsage> {
    let mut observer = |_| async {};
    let mut report = ReadDiagnostic::new(1);
    attempt_child(
        child,
        Instant::now() + timeout_duration,
        &mut observer,
        &mut report,
    )
    .await
    .map(|value| value.usage)
    .map_err(Into::into)
}

async fn attempt_child(
    mut child: Child,
    deadline: Instant,
    observer: &mut impl ReadObserver,
    report: &mut ReadDiagnostic,
) -> std::result::Result<ObservedUsage, ReadFailure> {
    let stderr = std::sync::Arc::new(std::sync::Mutex::new(StderrSummary::default()));
    let mut drain = child.stderr.take().map(|stream| {
        let stderr = stderr.clone();
        DrainGuard(tokio::spawn(
            async move { drain_stderr(stream, stderr).await },
        ))
    });
    // For very short test budgets, still allow a request before Drop cleanup.
    let request_deadline = deadline
        .checked_sub(reader::CLEANUP_BUDGET)
        .filter(|d| *d > Instant::now())
        .unwrap_or(deadline);
    let request_future = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| ReadFailure::new(ReadStage::Spawn, FailureKind::InvalidResponse))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ReadFailure::new(ReadStage::Spawn, FailureKind::InvalidResponse))?;
        let mut reader = BufReader::new(stdout).lines();

        request_usage_observed(&mut reader, &mut stdin, request_deadline, observer, report).await
    };

    let usage_result = match timeout_at(request_deadline, request_future).await {
        Ok(res) => res,
        Err(_) => Err(ReadFailure::timeout(ReadStage::Quota)),
    };

    if let Err(error) = &usage_result {
        report.failure = Some(error.clone());
        observer.event(ReadEvent::Failed(error.clone())).await;
    }

    // Only terminate the child owned by this read. Bound cleanup so a stuck
    // process cannot hold the refresh guard indefinitely; Drop retries the kill.
    report.cleanup_failed = !matches!(
        timeout_at(
            deadline.min(Instant::now() + reader::CLEANUP_BUDGET),
            child.kill()
        )
        .await,
        Ok(Ok(()))
    );
    if let Some(drain) = &mut drain {
        let _ = timeout_at(
            deadline.min(Instant::now() + Duration::from_millis(50)),
            &mut drain.0,
        )
        .await;
    }
    report.stderr = stderr.lock().unwrap_or_else(|p| p.into_inner()).clone();
    usage_result
}

struct DrainGuard(tokio::task::JoinHandle<()>);
impl Drop for DrainGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type VersionIdentity = (PathBuf, Option<u64>, String);
static CLI_VERSION: std::sync::Mutex<Option<VersionIdentity>> = std::sync::Mutex::new(None);
fn cached_cli_version(exe: &Path, modified: Option<u64>) -> Option<String> {
    CLI_VERSION
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .filter(|(path, at, _)| path == exe && *at == modified)
        .map(|(_, _, version)| version.clone())
}
struct VersionProbe(tokio::task::JoinHandle<Option<String>>);
impl Drop for VersionProbe {
    fn drop(&mut self) {
        self.0.abort();
    }
}
fn start_version_probe(exe: &Path, deadline: Instant) -> VersionProbe {
    use tokio::io::AsyncReadExt;
    let exe = exe.to_owned();
    VersionProbe(tokio::spawn(async move {
        timeout_at(
            deadline.min(Instant::now() + Duration::from_secs(2)),
            async {
                let mut child = Command::new(exe)
                    .arg("--version")
                    .creation_flags(CREATE_NO_WINDOW)
                    .kill_on_drop(true)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()?;
                let stdout = child.stdout.take()?;
                let mut bytes = Vec::new();
                stdout.take(256).read_to_end(&mut bytes).await.ok()?;
                let _ = child.kill().await;
                let text = std::str::from_utf8(&bytes).ok()?.trim();
                let version = text.strip_prefix("codex-cli ")?;
                reader::safe_version(version).then(|| version.to_owned())
            },
        )
        .await
        .ok()
        .flatten()
    }))
}

async fn drain_stderr(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    summary: std::sync::Arc<std::sync::Mutex<StderrSummary>>,
) {
    use tokio::io::AsyncReadExt;
    let mut chunk = [0u8; 4096];
    let mut line = Vec::with_capacity(4096);
    let mut oversized = false;
    loop {
        let Ok(count) = stream.read(&mut chunk).await else {
            break;
        };
        if count == 0 {
            break;
        }
        for &byte in &chunk[..count] {
            if byte == b'\n' {
                let mut summary = summary.lock().unwrap_or_else(|p| p.into_inner());
                if oversized {
                    summary.oversized_lines = summary.oversized_lines.saturating_add(1);
                } else if let Ok(value) = serde_json::from_slice::<Value>(&line) {
                    match (
                        value.get("target").and_then(Value::as_str),
                        value.pointer("/fields/message").and_then(Value::as_str),
                    ) {
                        (
                            Some("codex_models_manager::manager"),
                            Some("failed to refresh available models: request timed out"),
                        ) => summary.model_timeouts = summary.model_timeouts.saturating_add(1),
                        (
                            Some("codex_core_plugins::manager"),
                            Some(
                                "failed to load recommended plugins"
                                | "failed to warm featured plugin ids cache",
                            ),
                        ) => summary.plugin_failures = summary.plugin_failures.saturating_add(1),
                        _ => summary.other_lines = summary.other_lines.saturating_add(1),
                    }
                } else {
                    summary.other_lines = summary.other_lines.saturating_add(1);
                }
                line.clear();
                oversized = false;
            } else if !oversized {
                if line.len() < 4096 {
                    line.push(byte);
                } else {
                    line.clear();
                    oversized = true;
                }
            }
        }
    }
    if oversized || !line.is_empty() {
        let mut summary = summary.lock().unwrap_or_else(|p| p.into_inner());
        if oversized {
            summary.oversized_lines = summary.oversized_lines.saturating_add(1);
        } else {
            summary.other_lines = summary.other_lines.saturating_add(1);
        }
    }
}

async fn send_message<W: AsyncWrite + Unpin>(writer: &mut W, message: Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&message).map_err(io::Error::other)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_response<R: AsyncBufRead + Unpin>(
    reader: &mut Lines<R>,
    id: i64,
    method: &str,
) -> std::result::Result<Value, ReadFailure> {
    let stage = if method == "initialize" {
        ReadStage::Initialize
    } else {
        ReadStage::Quota
    };
    while let Some(line) = reader
        .next_line()
        .await
        .map_err(|e| ReadFailure::io(stage, &e))?
    {
        let Ok(message) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        // Notifications and server requests are not responses to our request.
        if message.get("method").is_some() || message.get("id").and_then(Value::as_i64) != Some(id)
        {
            continue;
        }
        if let Some(error) = message.get("error").filter(|value| !value.is_null()) {
            return Err(ReadFailure::rpc(stage, error));
        }
        return message
            .get("result")
            .filter(|value| value.is_object())
            .cloned()
            .ok_or_else(|| ReadFailure::new(stage, FailureKind::InvalidResponse));
    }
    Err(ReadFailure::new(stage, FailureKind::Transport))
}

#[cfg(test)]
async fn request_usage<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut Lines<R>,
    writer: &mut W,
) -> std::result::Result<RawCodexUsage, ReadFailure> {
    let mut observer = |_| async {};
    let mut report = ReadDiagnostic::new(1);
    request_usage_observed(
        reader,
        writer,
        Instant::now() + reader::REFRESH_BUDGET,
        &mut observer,
        &mut report,
    )
    .await
    .map(|v| v.usage)
}

async fn request_usage_observed<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut Lines<R>,
    writer: &mut W,
    deadline: Instant,
    observer: &mut impl ReadObserver,
    report: &mut ReadDiagnostic,
) -> std::result::Result<ObservedUsage, ReadFailure> {
    observer.event(ReadEvent::Initializing).await;
    let initialize_started = Instant::now();
    let initialize = async {
        send_message(
            writer,
            serde_json::json!({
                "id": 1,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "codex-usage-overlay",
                        "title": "QuotaMaestro",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": { "experimentalApi": true }
                }
            }),
        )
        .await
        .map_err(|e| ReadFailure::io(ReadStage::Initialize, &e))?;
        read_response(reader, 1, "initialize").await
    };
    let initialize_result = timeout_at(
        deadline.min(initialize_started + reader::INITIALIZE_BUDGET),
        initialize,
    )
    .await;
    report.initialize_ms = Some(reader::millis(initialize_started.elapsed()));
    initialize_result.map_err(|_| ReadFailure::timeout(ReadStage::Initialize))??;
    send_message(
        writer,
        serde_json::json!({ "method": "initialized", "params": {} }),
    )
    .await
    .map_err(|e| ReadFailure::io(ReadStage::Initialize, &e))?;
    observer.event(ReadEvent::Quota).await;
    let quota_started = Instant::now();
    let quota = async {
        send_message(
        writer,
        serde_json::json!({
            "id": 2,
            "method": "account/rateLimits/read",
            "params": { "excludeResetCreditDetails": true, "supportsLunaReserveFallback": false }
        }),
    )
    .await.map_err(|e| ReadFailure::io(ReadStage::Quota, &e))?;
        read_response(reader, 2, "account/rateLimits/read").await
    };
    let result = timeout_at(deadline, quota)
        .await
        .map_err(|_| ReadFailure::timeout(ReadStage::Quota));
    report.quota_ms = Some(reader::millis(quota_started.elapsed()));
    let result = result??;
    let received = Instant::now();
    let usage = parse_usage_result(&result)
        .map_err(|_| ReadFailure::new(ReadStage::Parse, FailureKind::InvalidQuota))?;
    Ok(ObservedUsage {
        usage,
        timing: ObservationTiming {
            quota_started,
            received,
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WeeklyThreadMembership {
    Unarchived,
    Archived,
    Missing,
}

async fn weekly_thread_membership(
    writer: &mut (impl AsyncWrite + Unpin),
    reader: &mut Lines<impl AsyncBufRead + Unpin>,
    thread_id: &str,
) -> Result<WeeklyThreadMembership> {
    use serde_json::json;

    for (request_id, archived, membership) in [
        (13, false, WeeklyThreadMembership::Unarchived),
        (14, true, WeeklyThreadMembership::Archived),
    ] {
        send_message(writer, json!({
            "id": request_id,
            "method": "thread/list",
            "params": {
                "archived": archived,
                "currentAccountOnly": true,
                "includedThreadIds": [thread_id],
                "limit": 2
            }
        }))
        .await?;
        let result = read_response(reader, request_id, "thread/list").await?;
        let data = result["data"]
            .as_array()
            .ok_or_else(|| anyhow!("invalid thread list data"))?;
        if result.get("nextCursor").is_some_and(|cursor| !cursor.is_null()) {
            return Err(anyhow!("unexpected pagination for a single bound Codex thread"));
        }
        match data.as_slice() {
            [] => {}
            [thread] if thread["id"].as_str() == Some(thread_id) => return Ok(membership),
            _ => return Err(anyhow!("the Codex thread list did not match the bound thread")),
        }
    }
    Ok(WeeklyThreadMembership::Missing)
}

/// Read models and resolve the saved thread under the local login supplying quota.
pub(crate) async fn weekly_activation_catalog(
    preflight: Option<&(dyn Fn(Option<RawCodexUsage>) -> bool + Sync)>,
    target_thread: Option<&str>,
) -> Result<(Vec<Value>, Option<WeeklyThreadMembership>)> {
    use serde_json::json;
    let deadline = Instant::now() + Duration::from_secs(15);
    let exe = super::finder::find_codex_executable(deadline - reader::CLEANUP_BUDGET).await?
        .ok_or_else(|| anyhow!("Codex executable not found"))?;
    let mut child = usage_command(&exe).arg("app-server").stderr(Stdio::null()).spawn()?;
    let mut writer = child.stdin.take().ok_or_else(|| anyhow!("no App Server input"))?;
    let mut reader = BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no App Server output"))?).lines();
    timeout_at(deadline, async {
        send_message(&mut writer, json!({
            "id":1, "method":"initialize",
            "params":{"clientInfo":{"name":"codex-usage-overlay","version":env!("CARGO_PKG_VERSION")}}
        })).await?;
        read_response(&mut reader, 1, "initialize").await?;
        send_message(&mut writer, json!({"method":"initialized","params":{}})).await?;
        if let Some(preflight) = preflight {
            send_message(&mut writer, json!({
                "id":2, "method":"account/rateLimits/read",
                "params":{"excludeResetCreditDetails":true,"supportsLunaReserveFallback":false}
            })).await?;
            let quota = read_response(&mut reader, 2, "account/rateLimits/read").await?;
            if !preflight(parse_usage_result(&quota).ok()) {
                return Err(anyhow!("the Codex quota no longer confirms the weekly window"));
            }
        }
        let mut data = Vec::new();
        let mut cursor = None;
        let mut seen = std::collections::HashSet::new();
        for id in 3..=12 {
            send_message(&mut writer, json!({
                "id":id, "method":"model/list",
                "params":{"includeHidden":false,"limit":100,"cursor":cursor}
            })).await?;
            let response = read_response(&mut reader, id, "model/list").await?;
            data.extend(response["data"].as_array().ok_or_else(|| anyhow!("no model data"))?.iter().cloned());
            match response["nextCursor"].as_str() {
                Some(next) if seen.insert(next.to_owned()) => cursor = Some(next.to_owned()),
                None => {
                    let membership = match target_thread {
                        Some(thread) => {
                            Some(weekly_thread_membership(&mut writer, &mut reader, thread).await?)
                        }
                        None => None,
                    };
                    return Ok((data, membership));
                }
                _ => break,
            }
        }
        Err(anyhow!("the Codex model catalog did not terminate"))
    }).await?
}

fn parse_quota(value: Option<&Value>) -> QuotaSnapshot {
    let Some(value) = value else {
        return QuotaSnapshot::default();
    };
    let used_percent = value
        .get("usedPercent")
        .and_then(Value::as_f64)
        .filter(|used| used.is_finite() && (0.0..=100.0).contains(used));
    // Missing/null means no active deadline. Do not convert a malformed
    // deadline into an idle recovery or a pause without a cycle key.
    let resets_at = match value.get("resetsAt") {
        None | Some(Value::Null) => None,
        Some(field) => match field.as_i64().filter(|s| (1..100_000_000_000).contains(s)) {
            Some(seconds) => Some(seconds),
            None => return QuotaSnapshot::default(),
        },
    };
    let window_duration_mins = value
        .get("windowDurationMins")
        .and_then(Value::as_u64)
        .and_then(|mins| u32::try_from(mins).ok());
    QuotaSnapshot {
        used_percent,
        resets_at,
        window_duration_mins,
    }
}

fn extract_account_id(result: &Value, bucket: &Value) -> Result<Option<String>> {
    // account.id is a legacy fallback. Some hosts use it for a user rather
    // than a subscription, so never compare it to an explicit accountId.
    for fields in [&["/accountId", "/account/accountId"][..], &["/account/id"][..]] {
        let mut ids = [result, bucket].into_iter().flat_map(|scope| {
            fields.iter().filter_map(move |field| scope.pointer(field)?.as_str())
        }).map(str::trim).filter(|id| !id.is_empty());
        if let Some(first) = ids.next() {
            if ids.any(|id| id != first) {
                return Err(anyhow!("Conflicting Codex quota account identifiers"));
            }
            return Ok(Some(first.to_owned()));
        }
    }
    Ok(None)
}

// Only use explicit plan fields. A limit name, nickname or layout is not
// subscription data. None lets a verified account supply missing metadata.
pub(crate) fn pro_plan(scopes: &[&Value]) -> Option<bool> {
    let fields = [
        "planType", "plan_type", "planName", "plan_name",
        "planDisplayName", "plan_display_name", "plan",
    ];
    let mut found = None;
    for scope in scopes {
        let direct = fields.iter().filter_map(|key| scope.get(*key)?.as_str());
        let nested = ["name", "displayName", "display_name", "type"].into_iter()
            .filter_map(|key| scope.get("plan")?.get(key)?.as_str());
        for value in direct.chain(nested).map(str::trim).filter(|name| !name.is_empty()) {
            let name = value.to_ascii_lowercase().replace([' ', '_', '-'], "");
            let plan = name.strip_prefix("chatgpt")
                .or_else(|| name.strip_prefix("gpt"))
                .unwrap_or(&name);
            if matches!(plan, "pro" | "pro5x" | "pro20x" | "pro(5x)" | "pro(20x)") {
                return Some(true);
            }
            found = Some(false);
        }
    }
    found
}

fn weekly_only_response(result: &Value, bucket: &Value, weekly: &QuotaSnapshot) -> bool {
    if weekly.used_percent.is_none() {
        return false;
    }
    let five_slot = if bucket["primary"]["windowDurationMins"].as_u64() == Some(10080) {
        &bucket["secondary"]
    } else {
        &bucket["primary"]
    };
    // Some Pro responses retain a placeholder for the inactive short window.
    // A real reading or a malformed non-null value still needs normal handling.
    five_slot.is_null() || (five_slot.is_object()
        && pro_plan(&[bucket, &bucket["account"], result, &result["account"]]) == Some(true)
        && five_slot["usedPercent"].is_null() && five_slot["remainingPercent"].is_null()
        && five_slot["resetsAt"].is_null()
        && (five_slot["windowDurationMins"].is_null() || five_slot["windowDurationMins"] == 300))
}

fn parse_usage_result(result: &Value) -> Result<RawCodexUsage> {
    let bucket = result
        .get("rateLimitsByLimitId")
        .and_then(|by_limit| by_limit.get("codex"))
        .filter(|bucket| bucket.is_object())
        .or_else(|| {
            result.get("rateLimits").filter(|bucket| {
                bucket.is_object()
                    && bucket
                        .get("limitId")
                        .is_none_or(|id| id.is_null() || id.as_str() == Some("codex"))
            })
        });
    let bucket = bucket.ok_or_else(|| anyhow!("未在返回结果中找到 rateLimits 数据"))?;
    if bucket.get("limitId").is_some_and(|id| !id.is_null() && id != "codex") {
        return Err(anyhow!("Conflicting Codex quota pool identifier"));
    }
    let five_hour = quota_for_window(bucket, 300, "primary");
    let weekly = quota_for_window(bucket, 10080, "secondary");

    let mut credits_display = "—".to_string();
    let mut credits_balance = None;
    let mut has_credits = false;

    if let Some(credits) = bucket.get("credits") {
        has_credits = credits
            .get("hasCredits")
            .and_then(|h| h.as_bool())
            .unwrap_or(false);
        if credits.get("unlimited").and_then(|u| u.as_bool()) == Some(true) {
            credits_display = "∞".to_string();
        } else if let Some(bal) = credits.get("balance") {
            let bal_str = match bal {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if !bal_str.is_empty() {
                credits_balance = Some(bal_str.clone());
                credits_display = bal_str;
            }
        }
    }

    let fetched_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    Ok(RawCodexUsage {
        account_id: extract_account_id(result, bucket)?,
        minimax: Default::default(),
        weekly_only: weekly_only_response(result, bucket, &weekly),
        five_hour,
        weekly,
        credits_display,
        credits_balance,
        has_credits,
        fetched_at,
        antigravity_weekly: None,
        quota_pool: None, notification_five_hour: None, captured_windows: None,
    })
}

fn quota_for_window(bucket: &Value, duration_mins: u32, legacy_key: &str) -> QuotaSnapshot {
    let value = [bucket.get("primary"), bucket.get("secondary")]
        .into_iter()
        .flatten()
        .find(|value| {
            value.get("windowDurationMins").and_then(Value::as_u64) == Some(duration_mins as u64)
        })
        .or_else(|| {
            bucket
                .get(legacy_key)
                .filter(|value| value.get("windowDurationMins").is_none_or(Value::is_null))
        });
    parse_quota(value)
}

#[cfg(test)]
mod transport_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn weekly_thread_lookup_identifies_archived_exact_ids_and_rejects_unexpected_rows() {
        let replies = concat!(
            "{\"id\":13,\"result\":{\"data\":[],\"nextCursor\":null}}\n",
            "{\"id\":14,\"result\":{\"data\":[{\"id\":\"saved-thread\"}],\"nextCursor\":null}}\n",
        );
        let mut reader = BufReader::new(replies.as_bytes()).lines();
        let mut requests = Vec::new();
        let membership = weekly_thread_membership(&mut requests, &mut reader, "saved-thread")
            .await
            .unwrap();
        assert_eq!(membership, WeeklyThreadMembership::Archived);

        let requests: Vec<_> = serde_json::Deserializer::from_slice(&requests)
            .into_iter::<Value>()
            .map(|request| request.unwrap())
            .collect();
        assert_eq!(requests.len(), 2);
        for (request, archived) in requests.iter().zip([false, true]) {
            assert_eq!(request["method"], "thread/list");
            assert_eq!(request["params"], json!({
                "archived": archived,
                "currentAccountOnly": true,
                "includedThreadIds": ["saved-thread"],
                "limit": 2
            }));
        }

        let unrelated = b"{\"id\":13,\"result\":{\"data\":[{\"id\":\"other-thread\"}]}}\n";
        let mut reader = BufReader::new(unrelated.as_slice()).lines();
        assert!(weekly_thread_membership(&mut Vec::new(), &mut reader, "saved-thread")
            .await
            .is_err());
    }
    #[test]
    fn codex_and_hook_thresholds_use_whole_remaining_percent() {
        use crate::config::{OverlaySettings, Provider};
        let mut settings = OverlaySettings { provider: Provider::Codex, ..Default::default() };
        let pref = settings.preference_mut(Provider::Codex);
        pref.protection_enabled = true;
        pref.five_hour_threshold_percent = 5;
        let now = 1_794_700_800;
        for (used, remaining, triggers) in [(95.1, 5, true), (95.0, 5, true), (94.6, 5, true), (94.5, 6, false)] {
            let raw = parse_usage_result(&json!({
                "account": { "id": "synthetic" },
                "rateLimitsByLimitId": { "codex": { "primary": {
                    "usedPercent": used, "resetsAt": now + 300, "windowDurationMins": 300
                } } }
            })).unwrap();
            let ui = raw.to_ui(None, None);
            assert_eq!(ui.five_hour_remaining_percent, Some(remaining));
            let hook = agent_bridge::WindowSnapshot { used_percent: used, resets_at: Some(now + 300) };
            assert_eq!(hook.remaining_percent(), remaining);
            assert_eq!(!crate::pause_control::triggered_quotas(&settings, &ui, now).is_empty(), triggers);
        }
    }

    #[test]
    fn parsing_preserves_raw_precision_metadata_and_account_identity() {
        let mock_result = json!({
            "account": { "id": "acct-123" },
            "rateLimitsByLimitId": {
                "codex": {
                    "primary": {
                        "usedPercent": 35.25,
                        "resetsAt": 1790536584,
                        "windowDurationMins": 300
                    },
                    "secondary": {
                        "usedPercent": 80,
                        "resetsAt": 1791077732,
                        "windowDurationMins": 10080
                    },
                    "credits": {
                        "hasCredits": true,
                        "balance": "12.50",
                        "unlimited": false
                    }
                }
            }
        });

        let parsed = parse_usage_result(&mock_result).expect("Should parse successfully");
        assert_eq!(parsed.account_id.as_deref(), Some("acct-123"));
        assert_eq!(parsed.five_hour.used_percent, Some(35.25));
        assert_eq!(parsed.weekly.used_percent, Some(80.0));
        assert_eq!(parsed.five_hour.window_duration_mins, Some(300));
        assert_eq!(parsed.weekly.window_duration_mins, Some(10080));
        assert_eq!(parsed.five_hour.resets_at, Some(1790536584));
        assert_eq!(parsed.weekly.resets_at, Some(1791077732));
        let ui = parsed.to_ui(None, None);
        assert_eq!(ui.five_hour_remaining_percent, Some(65));
        assert_eq!(ui.week_remaining_percent, Some(20));
        assert_eq!(ui.credits_display, "12.50");
        assert_eq!(ui.credits_balance, Some("12.50".to_string()));
    }

    #[test]
    fn invalid_quota_values_are_rejected_independently_and_credits_survive() {
        let mock_result = json!({
            "rateLimits": {
                "primary": { "usedPercent": 101.0, "resetsAt": 1790536584 },
                "secondary": { "usedPercent": -1.0, "resetsAt": 1791077732 },
                "credits": { "hasCredits": true, "unlimited": true }
            }
        });

        let parsed = parse_usage_result(&mock_result).expect("Should parse successfully");
        assert_eq!(parsed.five_hour.used_percent, None);
        assert_eq!(parsed.weekly.used_percent, None);
        assert_eq!(parsed.credits_display, "∞");
        assert!(parsed.has_credits);
        let ui = parsed.to_ui(None, None);
        assert_eq!(ui.five_hour_remaining_percent, None);
        assert_eq!(ui.week_remaining_percent, None);
    }

    #[test]
    fn invalid_reset_cannot_look_like_a_recovered_idle_window() {
        for bad in [json!("bad"), json!(0), json!(1e35), json!(true)] {
            let sample = parse_usage_result(&json!({"rateLimits":{
                "primary":{"usedPercent":0, "resetsAt":bad}, "secondary":{"usedPercent":70}
            }})).unwrap();
            assert!(sample.five_hour.used_percent.is_none());
            assert_eq!(sample.weekly.used_percent, Some(70.0));
            assert!(!sample.weekly_only());
        }
        assert_eq!(parse_quota(Some(&json!({"usedPercent":0, "resetsAt":null}))).used_percent, Some(0.0));
    }

    #[test]
    fn missing_quota_and_account_fields_are_safe() {
        let parsed = parse_usage_result(&json!({
            "rateLimits": {
                "credits": { "hasCredits": false, "balance": "0" }
            }
        }))
        .unwrap();
        assert_eq!(parsed.account_id, None);
        assert_eq!(parsed.five_hour, QuotaSnapshot::default());
        assert_eq!(parsed.weekly, QuotaSnapshot::default());
        assert_eq!(parsed.credits_display, "0");
    }

    #[test]
    fn null_multi_bucket_entry_falls_back_to_valid_legacy_codex_bucket() {
        let parsed = parse_usage_result(&json!({
            "rateLimitsByLimitId": { "codex": null },
            "rateLimits": { "limitId": "codex", "primary": { "usedPercent": 97.5 } }
        }))
        .unwrap();
        assert_eq!(parsed.five_hour.used_percent, Some(97.5));
    }

    #[test]
    fn malformed_or_unrelated_buckets_are_not_successful_codex_reads() {
        for result in [
            json!({ "rateLimits": null }),
            json!({ "rateLimits": [] }),
            json!({ "rateLimitsByLimitId": { "codex": false } }),
            json!({ "rateLimitsByLimitId": { "codex_other": {} },
                "rateLimits": { "limitId": "codex_other", "primary": { "usedPercent": 1 } } }),
        ] {
            assert!(parse_usage_result(&result).is_err(), "{result}");
        }
    }

    #[test]
    fn explicit_codex_bucket_takes_priority_over_other_legacy_bucket() {
        let parsed = parse_usage_result(&json!({
            "rateLimitsByLimitId": { "codex": { "primary": { "usedPercent": 99 } } },
            "rateLimits": { "limitId": "codex_other", "primary": { "usedPercent": 1 } }
        }))
        .unwrap();
        assert_eq!(parsed.five_hour.used_percent, Some(99.0));
    }

    #[test]
    fn quota_windows_are_identified_by_duration_even_when_swapped() {
        let parsed = parse_usage_result(&json!({ "rateLimits": {
            "primary": { "usedPercent": 99.75, "windowDurationMins": 10080, "resetsAt": 2000 },
            "secondary": { "usedPercent": 95.25, "windowDurationMins": 300, "resetsAt": 1000 }
        }}))
        .unwrap();
        assert_eq!(parsed.five_hour.used_percent, Some(95.25));
        assert_eq!(parsed.five_hour.resets_at, Some(1000));
        assert_eq!(parsed.weekly.used_percent, Some(99.75));
        assert_eq!(parsed.weekly.resets_at, Some(2000));
    }

    #[test]
    fn unsupported_or_invalid_durations_do_not_masquerade_as_five_hour_quota() {
        for duration in [json!(15), json!(0), json!(-300), json!("300"), json!(300.5)] {
            let parsed = parse_usage_result(&json!({ "rateLimits": {
                "primary": { "usedPercent": 99, "windowDurationMins": duration, "resetsAt": 1000 },
                "secondary": { "usedPercent": 98, "windowDurationMins": 10080 },
                "credits": { "hasCredits": true, "balance": "12.50" }
            }}))
            .unwrap();
            assert_eq!(parsed.five_hour, QuotaSnapshot::default());
            assert_eq!(parsed.weekly.used_percent, Some(98.0));
            assert_eq!(parsed.credits_display, "12.50");
        }
    }

    #[test]
    fn only_a_single_valid_weekly_window_suppresses_the_five_hour_warning() {
        let week = json!({"usedPercent": 20, "windowDurationMins": 10080});
        for bucket in [
            json!({"primary": week, "secondary": null, "planType": "pro"}),
            json!({"primary": null, "secondary": week}),
            json!({"secondary": {"usedPercent": 20}}),
        ] {
            let raw = parse_usage_result(&json!({"accountId":"acct", "rateLimits":bucket})).unwrap();
            let ui = raw.to_ui(None, None);
            assert!(raw.weekly_only() && ui.weekly_only(), "{bucket}");
            assert_eq!(ui.week_remaining_percent, Some(80));
            assert!(ui.five_hour_remaining_percent.is_none());
            assert_eq!(serde_json::to_value(&ui).unwrap()["weeklyOnly"], true);
        }
        for primary in [json!({"usedPercent": "bad"}), json!({"remainingPercent": 0}), json!({"resetsAt": 2000000000}), json!({"usedPercent": -1}),
            json!({"usedPercent": 0, "windowDurationMins":300}), json!({"windowDurationMins":15})] {
            let raw = parse_usage_result(&json!({"rateLimits": {
                "planType":"pro", "primary":primary, "secondary":week
            }})).unwrap();
            assert!(!raw.to_ui(None, None).weekly_only(), "{primary}");
        }
        let raw = parse_usage_result(&json!({"rateLimits":{"secondary":{
            "usedPercent": 10, "resetsAt": 1, "windowDurationMins":10080
        }}})).unwrap();
        assert!(!raw.weekly_only());
    }

    #[test]
    fn explicit_pro_plan_recognizes_an_empty_short_window_placeholder() {
        let mut response = json!({
            "account":{"id":"acct", "planName":"ChatGPT Pro"},
            "rateLimits":{"primary":{"windowDurationMins":300, "usedPercent":null, "resetsAt":null},
                          "secondary":{"usedPercent":22, "windowDurationMins":10080}}
        });
        let weekly = |response: &Value| parse_usage_result(response).unwrap().to_ui(None, None).weekly_only();
        for name in ["ChatGPT Pro", "GPT PRO", "pro", "ChatGPT Pro 20x", "ChatGPT Pro (5x)"] {
            response["account"]["planName"] = json!(name);
            assert!(weekly(&response), "{name}");
        }
        for name in ["Product", "Plus", "Professional", "unknown"] {
            response["account"]["planName"] = json!(name);
            assert!(!weekly(&response), "{name}");
        }
        response["account"]["label"] = json!("GPT Pro");
        response["rateLimits"]["limitName"] = json!("GPT Pro");
        assert!(!weekly(&response));
        response["account"]["plan"] = json!({"displayName":"ChatGPT Pro 5x"});
        assert!(weekly(&response));
        response["account"]["plan"] = Value::Null;
        response["rateLimits"]["planType"] = json!("pro");
        assert!(weekly(&response));
        response["rateLimits"]["primary"]["usedPercent"] = json!(99);
        assert!(!weekly(&response));
        response["rateLimits"]["primary"]["usedPercent"] = json!(null);
        response["rateLimits"]["secondary"]["usedPercent"] = json!(null);
        assert!(!weekly(&response));
    }

    #[test]
    fn account_and_bucket_conflicts_cannot_supply_an_actionable_quota() {
        let mut response = json!({"accountId":"A", "account":{"id":"user"},
            "rateLimitsByLimitId":{"codex":{"accountId":"A", "limitId":"codex"}},
            "rateLimits":{"accountId":"other", "limitId":"other"}
        });
        assert_eq!(parse_usage_result(&response).unwrap().account_id.as_deref(), Some("A"));
        response["rateLimitsByLimitId"]["codex"]["accountId"] = json!("B");
        assert!(parse_usage_result(&response).is_err());
        response["rateLimitsByLimitId"]["codex"]["accountId"] = json!("A");
        response["rateLimitsByLimitId"]["codex"]["limitId"] = json!("unrelated");
        assert!(parse_usage_result(&response).is_err());
    }

    #[test]
    fn null_duration_keeps_backward_compatible_positional_mapping() {
        let parsed = parse_usage_result(&json!({ "rateLimits": {
            "primary": { "usedPercent": 99.5, "windowDurationMins": null },
            "secondary": { "usedPercent": 98.5 }
        }}))
        .unwrap();
        assert_eq!(parsed.five_hour.used_percent, Some(99.5));
        assert_eq!(parsed.weekly.used_percent, Some(98.5));
    }
}
