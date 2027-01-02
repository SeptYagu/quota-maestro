use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};

use crate::codex::reader::{self, FailureKind, ReadDiagnostic, ReadEvent, ReadFailure, ReadStage};
use crate::codex::{CodexUsage, RawCodexUsage};
use crate::config::{OverlaySettings, Provider};
use crate::tray::{TrayPresentationSink, TrayReadStatus};

use super::{AppState, ProviderRuntime};

#[cfg(test)]
mod live_tests;

/// Inject only the usage fetch at the production refresh boundary. The guard,
/// acceptance, persistence, error and success paths remain the real pipeline.
pub(crate) trait UsageSource: TrayPresentationSink {
    fn read_usage(&self, state: &ProviderRuntime) -> impl std::future::Future<Output = Result<RawCodexUsage, String>> + Send;
}

impl UsageSource for AppHandle {
    async fn read_usage(&self, state: &ProviderRuntime) -> Result<RawCodexUsage, String> {
        let generation = state.source_generation.load(Ordering::Acquire);
        let settings = state.settings.lock().await.clone();
        match state.provider {
            Provider::MiniMax => return crate::minimax::read(state, generation, settings.show_credits).await,
            Provider::Claude => {
                let result = read_claude_usage(state, generation, settings.claude_live_polling).await;
                if let Ok(_commit) = claude_live_commit(state, generation).await {
                    crate::notify::announce_claude_sign_in(self, state).await;
                }
                return result;
            }
            Provider::Antigravity => return read_antigravity_usage(self, state, &settings, generation).await,
            Provider::Dsh => {
                let result = read_dsh_usage(state, &settings, generation).await;
                if let Ok(usage) = &result {
                    let _commit = state.source_commit.lock().await;
                    if state.source_generation.load(Ordering::Acquire) == generation
                        && state.is_current() && state.monitor_enabled.load(Ordering::Acquire)
                    {
                        state.record_weekly_read(self, crate::weekly_window::Reading::codex(usage), usage.fetched_at);
                    }
                }
                return result;
            }
            Provider::Codex => {}
        }
        let mut client = state.client.lock().await;
        let started_at = reader::unix_now();
        let server_wait = state.polling.lock().unwrap_or_else(|p| p.into_inner()).server_wait(std::time::Instant::now());
        if let Some(wait) = server_wait {
            let mut failure = ReadFailure::new(ReadStage::Quota, FailureKind::Rpc);
            failure.http_status = Some(429);
            failure.retry_after_seconds = Some(wait.as_secs().saturating_add(1));
            let mut reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
            reader.failure = Some(failure.clone());
            reader.phase = "error";
            return Err(failure.to_string());
        }
        let mut observer = |event| async move {
            let finished = matches!(&event, ReadEvent::Finished(_));
            let _source_commit = state.source_commit.lock().await;
            if state.source_generation.load(Ordering::Acquire) != generation { return; }
            observe_read_event(self, state, event).await;
            if finished { queue_reader_history(self, state); }
        };
        let result = client.fetch_usage(&mut observer).await;
        let _source_commit = state.source_commit.lock().await;
        if state.source_generation.load(Ordering::Acquire) != generation { return Err("Usage source changed during the read".into()); }
        if let Ok(value) = &result {
            if value.timing.action_eligible() && state.is_current()
                && state.monitor_enabled.load(Ordering::Acquire)
            {
                state.record_weekly_read(self, crate::weekly_window::Reading::codex(&value.usage), value.usage.fetched_at);
            }
        }
        let mut status = state.reader.lock().unwrap_or_else(|p| p.into_inner());
        match result {
            Ok(value) => {
                status.observation = Some(value.timing);
                status.failure = None;
                status.phase = if status.display_only() { "stale" } else { "success" };
                Ok(value.usage)
            }
            Err(error) => {
                status.phase = "error";
                status.failure = Some(error.clone());
                if error.stage == ReadStage::Refresh {
                    let mut diagnostic = ReadDiagnostic::new(status.attempt.max(1));
                    diagnostic.started_at = started_at;
                    diagnostic.failure = Some(error.clone());
                    diagnostic.elapsed_ms = reader::REFRESH_BUDGET.as_millis() as u64;
                    status.record(diagnostic);
                    drop(status);
                    queue_reader_history(self, state);
                }
                Err(error.to_string())
            }
        }
    }
}

/// The Claude read has no attempts, retries or process diagnostics; the Codex
/// read history stays Codex-only. Without live reading it is the local file
/// the statusline bridge writes. With live reading the endpoint answers, and
/// the answer is also stored in that file so the guard hooks see it. While the
/// endpoint fails or asks to wait, that file still holds the last reading; it
/// is shown with its age and Settings reports the live failure.
async fn read_claude_usage(state: &ProviderRuntime, generation: u64, live_enabled: bool) -> Result<RawCodexUsage, String> {
    use crate::claude::live;
    let now = reader::unix_now();
    let dir = state.config_manager.runtime_dir();
    let result = if live_enabled {
        let login = || live::credentials_path().as_deref().and_then(live::stored_login);
        let renew = || live::renew_login(move || claude_read_current(state, generation));
        match read_claude_live(state, generation, now, crate::claude::shared::account_identity, live::fetch, login, renew).await {
            Ok(snapshot) => Ok(crate::claude::source::sample(&snapshot, now)),
            Err(failure) if failure.kind == FailureKind::Cancelled => {
                return Err("Usage source changed during the read".into());
            }
            Err(failure) => crate::claude::source::read_usage(dir, now).map_err(|_| failure),
        }
    } else {
        crate::claude::source::read_usage(dir, now)
    };
    let _source_commit = state.source_commit.lock().await;
    if !claude_read_current(state, generation) { return Err("Usage source changed during the read".into()); }
    let current = crate::claude::shared::account_identity();
    bind_claude_account(state, current.as_deref());
    let result = result.and_then(|sample| {
        if sample.usage.account_id != current {
            return Err(ReadFailure::new(ReadStage::Parse, FailureKind::InvalidResponse));
        }
        Ok(sample)
    });
    let mut status = state.reader.lock().unwrap_or_else(|p| p.into_inner());
    status.observation = None;
    match result {
        Ok(sample) => {
            status.failure = None;
            status.phase = if sample.stale { "stale" } else { "success" };
            Ok(sample.usage)
        }
        Err(error) => {
            status.phase = "error";
            status.failure = Some(error.clone());
            Err(crate::claude::source::describe(&error))
        }
    }
}

async fn read_antigravity_usage(app: &AppHandle, state: &ProviderRuntime, settings: &OverlaySettings, generation: u64) -> Result<RawCodexUsage, String> {
    let now = reader::unix_now();
    let dir = state.config_manager.runtime_dir();
    let mut fresh_weekly = None;
    let result = if settings.antigravity_live_polling {
        let fetch = crate::antigravity::live::fetch(now, settings.show_credits, &settings.antigravity_cli_path);
        match read_antigravity_live(state, settings, generation, fetch).await {
            Ok(live) => {
                fresh_weekly = live.weekly;
                Ok(crate::antigravity::source::sample(&live.snapshot, settings.antigravity_pool, reader::unix_now()))
            }
            Err(failure) => crate::antigravity::source::read_usage(dir, settings.antigravity_pool, reader::unix_now()).map_err(|_| failure),
        }
    } else {
        crate::antigravity::source::read_usage(dir, settings.antigravity_pool, now)
    };
    let _source_commit = state.source_commit.lock().await;
    if state.source_generation.load(Ordering::Acquire) != generation {
        return Err("Usage source changed during the read".into());
    }
    if let Some((at, reading)) = fresh_weekly {
        let current = state.settings.lock().await;
        if current.antigravity_live_polling && current.antigravity_pool == settings.antigravity_pool
            && state.is_current() && state.monitor_enabled.load(Ordering::Acquire)
        {
            if let Some(reading) = reading {
                state.record_weekly_read(app, Some(reading), at);
            } else {
                // Anonymous samples withdraw delivery before a target probe can start.
                let probe = state.weekly_window.lock().unwrap_or_else(|p| p.into_inner())
                    .withdraw_for_probe(&state.config_manager, at, reader::unix_now());
                match probe {
                    Ok(Some(token)) => crate::weekly_activation::observe_antigravity_target(
                        app, state, generation, settings.antigravity_pool, token,
                    ),
                    Ok(None) => {}
                    Err(error) => eprintln!("Could not store weekly window evidence: {error}"),
                }
            }
        }
    }
    let mut status = state.reader.lock().unwrap_or_else(|p| p.into_inner());
    status.observation = None;
    match result {
        Ok(sample) => {
            status.failure = None;
            status.phase = if sample.stale { "stale" } else { "success" };
            Ok(sample.usage)
        }
        Err(error) => {
            status.phase = "error";
            status.failure = Some(error.clone());
            Err(crate::antigravity::source::describe(&error))
        }
    }
}

struct AntigravityLiveRead {
    snapshot: crate::antigravity::shared::Snapshot,
    weekly: Option<(i64, Option<crate::weekly_window::Reading>)>,
}

async fn read_antigravity_live(
    state: &ProviderRuntime,
    settings: &OverlaySettings,
    generation: u64,
    fetch: impl std::future::Future<Output = Result<crate::antigravity::shared::Snapshot, ReadFailure>>,
) -> Result<AntigravityLiveRead, ReadFailure> {
    use crate::antigravity::live::LiveStep;
    use crate::antigravity::shared;
    let dir = state.config_manager.runtime_dir();
    let cancelled = || ReadFailure::new(ReadStage::Quota, FailureKind::Cancelled);
    let step = {
        let _commit = state.source_commit.lock().await;
        if state.source_generation.load(Ordering::Acquire) != generation {
            return Err(cancelled());
        }
        state.antigravity_live.lock().unwrap_or_else(|p| p.into_inner())
            .step(std::time::Instant::now())
    };
    match step {
        LiveStep::Answer(mut snapshot) => {
            // Merge active model updates written by PreInvocation hooks between 60s polls
            // so `Auto` quota pool switches immediately when changing desktop models.
            if let Some(stored) = shared::read_snapshot(dir) {
                if stored.active_model_id.is_some() || stored.active_model_name.is_some() {
                    snapshot.copy_display_model_from(&stored);
                }
                if snapshot.cli_version.is_none() {
                    snapshot.cli_version = stored.cli_version;
                }
            }
            return Ok(AntigravityLiveRead { snapshot, weekly: None });
        }
        LiveStep::Failure(failure) => return Err(failure),
        LiveStep::Request => {}
    }
    let mut result = fetch.await;
    let _commit = state.source_commit.lock().await;
    if state.source_generation.load(Ordering::Acquire) != generation {
        return Err(cancelled());
    }
    // Determine weekly evidence on the raw response, before adding any
    // display-only fields from the bridge. Publish the same enriched reading
    // to the throttle cache, the file and the first caller.
    let weekly = result.as_mut().ok().map(|snapshot| {
        let reading = crate::weekly_window::Reading::antigravity(snapshot, settings.antigravity_pool);
        if let Some(previous) = shared::read_snapshot(dir) {
            if snapshot.active_model_id.is_none() && snapshot.active_model_name.is_none() {
                snapshot.copy_display_model_from(&previous);
            }
            snapshot.reuse_credits_from(&previous, reader::unix_now());
            if snapshot.cli_version.is_none() {
                snapshot.cli_version = previous.cli_version;
            }
        }
        (snapshot.captured_at, reading)
    });
    state
        .antigravity_live
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .record(std::time::Instant::now(), &result);
    let stored = result?;
    if let Err(error) = shared::write_json_atomic(&dir.join(shared::SNAPSHOT_FILE), &stored) {
        eprintln!("Could not store the live Antigravity limits: {error}");
    }
    Ok(AntigravityLiveRead { weekly, snapshot: stored })
}

pub(crate) async fn read_dsh_usage(state: &ProviderRuntime, settings: &OverlaySettings, generation: u64) -> Result<RawCodexUsage, String> {
    let mut accounts = Vec::new();
    let result = state.dsh.read_bound_usage(
        &settings.dsh_account_id, &settings.dsh_instance_id, &settings.dsh_base_url, &mut accounts,
    ).await;
    let _source_commit = state.source_commit.lock().await;
    if state.source_generation.load(Ordering::Acquire) != generation
        || !state.is_current() || !state.monitor_enabled.load(Ordering::Acquire) {
        return Err("Usage source changed during the read".into());
    }
    if matches!(result, Err(crate::dsh::UsageError::Binding(_))) {
        // Keep historical observations but withdraw the current display until
        // a successful read publishes freshly verified account data.
        state.withdraw_dsh_reading();
        state.display_wake.notify_one();
    } else {
        let mut shown = state.dsh_accounts.lock().unwrap_or_else(|p| p.into_inner());
        if accounts.is_empty() {
            // No confirmed account list: this poll could not read any of them.
            shown.iter_mut().for_each(|line| line.failed = true);
        } else {
            crate::dsh::AccountReading::keep_last(&mut accounts, &shown);
            *shown = accounts;
        }
    }
    let mut reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
    reader.observation = None;
    reader.failure = None;
    reader.phase = if result.is_ok() { "success" } else { "error" };
    result.map_err(crate::dsh::UsageError::message)
}

// A mode change increments source_generation even if the user switches back.
fn claude_read_current(state: &ProviderRuntime, generation: u64) -> bool {
    state.is_current()
        && state.monitor_enabled.load(Ordering::Acquire)
        && state.source_generation.load(Ordering::Acquire) == generation
}

/// Serialize login completion with both live publication and the outer poll
/// deadline. A request started before this point cannot consume the wakeup.
pub(super) async fn request_claude_login_refresh(state: &ProviderRuntime) -> Option<u64> {
    let _commit = state.source_commit.lock().await;
    if !state.is_current() || !state.monitor_enabled.load(Ordering::Acquire)
        || !state.settings.lock().await.claude_live_polling
    {
        return None;
    }
    let generation = state.source_generation.fetch_add(1, Ordering::AcqRel) + 1;
    state.codex_read_invalidated.notify_waiters();
    state.claude_live.lock().unwrap_or_else(|p| p.into_inner()).retry_now();
    state.polling.lock().unwrap_or_else(|p| p.into_inner()).request_now(std::time::Instant::now());
    state.poll_wake.notify_one();
    Some(generation)
}

async fn claude_live_commit(
    state: &ProviderRuntime,
    generation: u64,
) -> Result<tokio::sync::MutexGuard<'_, ()>, ReadFailure> {
    let commit = state.source_commit.lock().await;
    if !claude_read_current(state, generation) || !state.settings.lock().await.claude_live_polling {
        return Err(ReadFailure::new(ReadStage::Quota, FailureKind::Cancelled));
    }
    Ok(commit)
}

// Caller holds source_commit. A last-known reading is safe to retain across
// network errors, but it must not follow a different account into the UI.
fn bind_claude_account(state: &ProviderRuntime, account: Option<&str>) {
    let changed = state.claude_live.lock().unwrap_or_else(|p| p.into_inner()).bind_account(account);
    if changed {
        *state.presentation.lock().unwrap_or_else(|p| p.into_inner()) = Default::default();
        state.has_reading.store(false, Ordering::Release);
        *state.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

// Only the I/O is injectable. The real generation checks protect both the
// renewal reservation and the final live state / bridge-file publication.
async fn read_claude_live<F, R>(
    state: &ProviderRuntime,
    generation: u64,
    now: i64,
    identity: impl Fn() -> Option<String>,
    mut fetch: impl FnMut(i64) -> F,
    login: impl Fn() -> Option<crate::claude::live::StoredLogin>,
    renew: impl FnOnce() -> R,
) -> Result<crate::claude::shared::Snapshot, ReadFailure>
where
    F: std::future::Future<Output = Result<crate::claude::shared::Snapshot, ReadFailure>>,
    R: std::future::Future<Output = bool>,
{
    use crate::claude::live::{self, LiveStep};
    use crate::claude::shared;
    let account = {
        let _commit = claude_live_commit(state, generation).await?;
        let account = identity();
        bind_claude_account(state, account.as_deref());
        let mut poll = state.claude_live.lock().unwrap_or_else(|p| p.into_inner());
        let at = std::time::Instant::now();
        match poll.step(at) {
            LiveStep::Answer(snapshot) => return Ok(snapshot),
            LiveStep::Failure(failure) => return Err(failure),
            LiveStep::Request => poll.reserve(at),
        }
        account
    };
    let verify_account = || {
        let current = identity();
        if current != account {
            bind_claude_account(state, current.as_deref());
            return Err(ReadFailure::new(ReadStage::Parse, FailureKind::InvalidResponse));
        }
        Ok(())
    };
    let mut result = fetch(now).await;
    let mut commit = claude_live_commit(state, generation).await?;
    verify_account()?;
    let mut renewal_failed = false;
    if let Err(failure) = &result {
        // Past the login's renewal end date only `/login` helps, so Claude
        // Code is not started every ten minutes for nothing.
        let can_renew = live::renewable(login(), reader::unix_now()) && state.claude_live.lock().unwrap_or_else(|p| p.into_inner())
            .take_renewal(std::time::Instant::now(), failure);
        if can_renew {
            drop(commit);
            let renewed = renew().await;
            commit = claude_live_commit(state, generation).await?;
            verify_account()?;
            if renewed {
                state.claude_live.lock().unwrap_or_else(|p| p.into_inner()).reserve(std::time::Instant::now());
                drop(commit);
                result = fetch(reader::unix_now()).await;
                commit = claude_live_commit(state, generation).await?;
                verify_account()?;
            }
            renewal_failed = result.is_err();
        }
    }
    if let Ok(snapshot) = &mut result {
        if snapshot.account_id.is_some() && !snapshot.matches_account(account.as_deref()) {
            return Err(ReadFailure::new(ReadStage::Parse, FailureKind::InvalidResponse));
        }
        snapshot.account_id.clone_from(&account);
        match shared::publish_snapshot(state.config_manager.runtime_dir(), snapshot, true, &identity) {
            Ok(Some(winner)) => *snapshot = winner,
            Ok(None) => {
                bind_claude_account(state, identity().as_deref());
                return Err(ReadFailure::new(ReadStage::Parse, FailureKind::InvalidResponse));
            }
            Err(error) => eprintln!("Could not store the live Claude limits: {error}"),
        }
    }
    verify_account()?;
    {
        let mut live_state = state.claude_live.lock().unwrap_or_else(|p| p.into_inner());
        live_state.sign_in = live::sign_in_alert(live_state.sign_in, result.as_ref().err(), login(), renewal_failed, reader::unix_now());
        live_state.record(std::time::Instant::now(), &result);
    }
    drop(commit);
    result
}

pub(crate) async fn observe_read_event<S: TrayPresentationSink>(sink: &S, state: &ProviderRuntime, event: ReadEvent) {
    match event {
        ReadEvent::Failed(error) => {
            {
                let mut reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
                reader.phase = "error";
                reader.failure = Some(error);
            }
            // Invalidate immediately, before any cleanup or recovery wait.
            process_usage_error(sink, state).await;
            state.status_wake.notify_one();
        }
        event => {
            let mut reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
            match event {
                ReadEvent::Started(attempt) => { reader.attempt = attempt; reader.phase = "initializing"; }
                ReadEvent::Initializing => reader.phase = "initializing",
                ReadEvent::Quota => reader.phase = "reading",
                ReadEvent::Retrying => reader.phase = "retrying",
                ReadEvent::Finished(report) => reader.record(report),
                ReadEvent::Failed(_) => unreachable!(),
            }
            drop(reader);
            state.status_wake.notify_one();
        }
    }
}

// Coalesce persistence work: one writer per app, snapshots taken after acquiring
// ownership, and at most one latest revision waiting behind a slow disk write.
fn queue_reader_history(app: &AppHandle, context: &ProviderRuntime) {
    let state = app.state::<Arc<AppState>>().monitors.get(context.provider);
    if !std::ptr::eq(state.as_ref(), context) || !state.is_current() {
        return;
    }
    let generation = state.source_generation.load(Ordering::Acquire);
    {
        let mut reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
        if reader.writer_running { return; }
        reader.writer_running = true;
    }
    tauri::async_runtime::spawn(async move {
        loop {
            // Keep the commit gate through the bounded disk write. Otherwise
            // A -> B -> A may reload A and start a second writer while A's old
            // spawn_blocking still writes the same path and temporary file.
            let _source_commit = state.source_commit.lock().await;
            if state.source_generation.load(Ordering::Acquire) != generation || !state.is_current() { return; }
            let (history, revision, path) = {
                let reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
                (reader.history.clone(), reader.revision, state.config_manager.quota_history_path())
            };
            let saved = tokio::task::spawn_blocking(move || history.save(&path)).await;
            if state.source_generation.load(Ordering::Acquire) != generation || !state.is_current() { return; }
            let mut reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
            if !matches!(saved, Ok(Ok(()))) || reader.revision == revision {
                reader.writer_running = false;
                break;
            }
        }
    });
}

pub(crate) struct RefreshCompletion<'a> { pub(crate) state: &'a ProviderRuntime, pub(crate) generation: u64, pub(crate) completed: bool }
impl Drop for RefreshCompletion<'_> {
    fn drop(&mut self) {
        if !self.completed && self.state.source_generation.load(Ordering::Acquire) == self.generation {
            let failure = ReadFailure::new(ReadStage::Refresh, FailureKind::Cancelled);
            *self.state.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()) = Some(Err(failure.to_string()));
            let mut reader = self.state.reader.lock().unwrap_or_else(|p| p.into_inner());
            reader.phase = "error"; reader.failure = Some(failure);
            drop(reader);
            self.state.auto_pause.lock().unwrap_or_else(|p| p.into_inner()).invalidate_pending();
            self.state.dsh_control.lock().unwrap_or_else(|p| p.into_inner()).invalidate();
        }
    }
}

pub(crate) async fn refresh_usage<S: UsageSource>(sink: &S, state: &Arc<ProviderRuntime>) -> Result<CodexUsage, String> {
    if !state.monitor_enabled.load(Ordering::Acquire) { return Err("Monitoring is disabled for this provider".into()); }
    let _refresh_guard = match state.refresh_guard.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            let guard = state.refresh_guard.lock().await;
            let result = state.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()).clone()
                .unwrap_or_else(|| Err("Usage refresh completed without a result".into()));
            drop(guard);
            return result;
        }
    };

    let generation = {
        let _source_commit = state.source_commit.lock().await;
        if !state.monitor_enabled.load(Ordering::Acquire) || !state.is_current() {
            return Err("Usage source is disabled or no longer current".into());
        }
        if state.provider == Provider::MiniMax {
            // A new read supersedes the previous scan, even when this read fails.
            state.minimax_control.lock().unwrap_or_else(|p| p.into_inner()).cancel();
        }
        state.source_generation.load(Ordering::Acquire)
    };
    *state.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()) = None;
    let mut completion = RefreshCompletion { state, generation, completed: false };

    state.polling.lock().unwrap_or_else(|p| p.into_inner()).started(std::time::Instant::now());
    state.config_manager.write_status("reading", None);
    let raw_result = if matches!(state.provider, Provider::Codex | Provider::Claude | Provider::MiniMax) {
        // Subscribe before rechecking the generation. Dropping the read also
        // drops its kill-on-drop CLI child, stderr drain and pending retries.
        let invalidated = state.codex_read_invalidated.notified();
        tokio::pin!(invalidated);
        invalidated.as_mut().enable();
        if generation != state.source_generation.load(Ordering::Acquire) || !state.is_current() {
            Err("Usage source changed before the read".into())
        } else {
            tokio::select! {
                biased;
                _ = &mut invalidated => Err("Usage source changed during the read".into()),
                result = sink.read_usage(state) => result,
            }
        }
    } else {
        sink.read_usage(state).await
    };

    // Source changes may proceed while network I/O is in flight, but no old
    // result may commit to a new namespace, train its learner or send control.
    let _source_commit = state.source_commit.lock().await;
    if state.source_generation.load(Ordering::Acquire) != generation
        || !state.monitor_enabled.load(Ordering::Acquire) || !state.is_current() {
        completion.completed = true;
        return Err("Usage source changed during the read; discarded the previous source result".into());
    }
    let source_settings = state.settings.lock().await.clone();
    let result = match raw_result {
        Ok(raw) => {
            let estimate = {
                let mut tracker = state.burn_rate.lock().await;
                let estimate = tracker.accept_usage(&raw);
                if estimate.state_changed || tracker.is_dirty() {
                    if let Err(error) = tracker.save(&state.config_manager) {
                        eprintln!("Could not persist burn-rate state: {error}");
                    }
                }
                let candidates=tracker.candidates(&estimate);
                (estimate,candidates)
            };
            super::history::track_history_changes(sink.app_handle(), &state.history, || {
                crate::history::record_reading(&state.history, state.provider, &source_settings, &raw, reader::unix_now());
            });
            let (estimate,candidates)=estimate;
            let usage = raw.to_ui(estimate.five_hour_per_hour, estimate.weekly_per_hour);
            // Cooperative session requests use the source-specific transports
            // below. Hook-based guards run in their own clients.
            let pref = source_settings.preference(state.provider);
            let (display_only, stale) = {
                let reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
                (reader.display_only(), reader.phase == "stale")
            };
            {
                state.polling.lock().unwrap_or_else(|p| p.into_inner())
                    .completed_with_recovery(&pref, Some(&usage), std::time::Instant::now(), crate::polling::ReadRecovery { display_only, ..Default::default() });
            }
            state.poll_wake.notify_one();
            let slow = state.polling.lock().unwrap_or_else(|p| p.into_inner()).healthy_interval_seconds(&pref) > 90;
            let usage = {
                let mut cache = state.presentation.lock().unwrap_or_else(|p| p.into_inner());
                let fresh = !stale && !display_only && crate::display::fresh_reading(
                    raw.fetched_at, reader::unix_now(), i64::from(pref.refresh_interval_seconds));
                cache.accept(crate::presentation::Sample { usage, candidates }, &raw, generation, fresh);
                cache.project(pref.five_hour_burn_rate_algorithm,
                    state.applied_settings_revision.load(Ordering::Acquire), slow)
                    .expect("sample was just stored")
            };
            state.config_manager.write_status("ok", None);
            *state.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()) = Some(Ok(usage.clone()));
            crate::notify::process_usage_success(sink, state, &usage, &raw).await;
            // The account identity is read from the raw sample, because the UI
            // model does not carry it. The auto-pause path needs it to build
            // an unambiguous de-duplication key, and a sample without one
            // never triggers a delivery.
            let account_id = raw.account_id.clone();
            let settings = state.settings.lock().await.clone();
            if state.provider == Provider::Codex {
                crate::pause_control::schedule(state, settings, usage.clone(), account_id);
            } else if state.provider == Provider::Dsh {
                crate::dsh_control::schedule(state, source_settings.clone(), raw.clone(), generation);
            } else if state.provider == Provider::MiniMax {
                crate::minimax::pause::schedule(state, &source_settings, &raw, generation);
            }
            Ok(usage)
        }
        Err(error) => {
            let error = error.to_string();
            {
                let pref = source_settings.preference(state.provider);
                let failure = state.reader.lock().unwrap_or_else(|p| p.into_inner()).failure.clone();
                state.polling.lock().unwrap_or_else(|p| p.into_inner())
                    .completed_with_recovery(&pref, None, std::time::Instant::now(), crate::polling::ReadRecovery {
                        transient: failure.as_ref().is_some_and(ReadFailure::transient),
                        retry_after_seconds: failure.as_ref().and_then(|f| f.retry_after_seconds),
                        display_only: false,
                    });
            }
            state.poll_wake.notify_one();
            state.config_manager.write_status("error", Some(&error));
            *state.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()) = Some(Err(error.clone()));
            process_usage_error(sink, state).await;
            Err(error)
        }
    };
    completion.completed = true;
    state.display_wake.notify_one();
    state.status_wake.notify_one();
    result
}

/// Failure preserves cached usage and cancels unsent pause work from an older read.
pub(crate) async fn process_usage_error<S: TrayPresentationSink>(sink: &S, state: &ProviderRuntime) {
    state.auto_pause.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        .invalidate_pending();
    state.dsh_control.lock().unwrap_or_else(|p| p.into_inner()).invalidate();
    let settings = state.settings.lock().await;
    let mut status = state.tray_read_status.lock().await;
    *status = TrayReadStatus::Error;
    {
        let _tray = state.tray_gate.lock().unwrap_or_else(|p| p.into_inner());
        if state.is_displayed() { sink.present(crate::tray::runtime_presentation(state, &settings, *status)); }
    }
    drop(status);
    drop(settings);
    crate::monitor::publish_runtime(sink, state).await;
}


#[tauri::command]
pub async fn fetch_usage(state: State<'_, Arc<AppState>>, app: AppHandle) -> Result<Option<crate::monitor::Snapshot>, String> {
    let provider = crate::display::effective(&state);
    let runtime = state.monitors.get(provider);
    if !runtime.monitor_enabled.load(Ordering::Acquire) { return Err("Monitoring is disabled for this provider".into()); }
    let generation = runtime.source_generation.load(Ordering::Acquire);
    refresh_usage(&app, &runtime).await?;
    let _source_commit = runtime.source_commit.lock().await;
    if runtime.source_generation.load(Ordering::Acquire) != generation { return Err("Usage source changed".into()); }
    Ok(state.monitors.snapshot(provider).await)
}


#[cfg(test)]
mod refresh_coalescing_tests {
    use super::*;
    use crate::config::ConfigManager;
    use std::sync::atomic::AtomicU64;
    use std::{future::{poll_fn, Future}, task::Poll};
    struct WaitingSource { release: tokio::sync::Notify, reads: AtomicU64, result: Result<RawCodexUsage, String> }
    impl TrayPresentationSink for WaitingSource {
        fn present(&self, _: crate::tray::TrayPresentation) {}
        fn app_handle(&self) -> Option<&AppHandle> { None }
    }
    impl UsageSource for WaitingSource {
        async fn read_usage(&self, _: &ProviderRuntime) -> Result<RawCodexUsage, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.release.notified().await;
            self.result.clone()
        }
    }
    fn sample() -> RawCodexUsage {
        RawCodexUsage { account_id: Some("test".into()), five_hour: Default::default(), weekly: Default::default(), credits_display: "—".into(), credits_balance: None, has_credits: false, fetched_at: reader::unix_now(), minimax: Default::default(), weekly_only: false, antigravity_weekly: None, quota_pool: None, notification_five_hour: None, captured_windows: None }
    }
    #[tokio::test]
    async fn disabled_codex_releases_the_read_without_waiting_for_a_cli_timeout() {
        let dir = std::env::temp_dir().join(format!("quota-cancel-{}", uuid::Uuid::new_v4()));
        let owner = Arc::new(AppState::for_test(ConfigManager::with_runtime_dir(dir.clone())));
        let state = owner.monitors.get(Provider::Codex);
        let source = WaitingSource { release: Default::default(), reads: AtomicU64::new(0), result: Ok(sample()) };
        let mut read = Box::pin(refresh_usage(&source, &state));
        poll_fn(|cx| { assert!(read.as_mut().poll(cx).is_pending()); Poll::Ready(()) }).await;
        assert_eq!(source.reads.load(Ordering::SeqCst), 1);
        let mut settings = owner.settings.lock().await.clone();
        settings.preference_mut(Provider::Codex).monitor_enabled = false;
        owner.monitors.synchronize(&owner, &settings).await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), read).await.unwrap();
        assert!(result.unwrap_err().contains("source changed"));
        assert!(state.refresh_guard.try_lock().is_ok());
        assert!(state.last_usage().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[tokio::test]
    async fn concurrent_callers_share_success_or_failure_even_with_cached_usage() {
        for failed in [false, true] {
            let dir = std::env::temp_dir().join(format!("quota-coalescing-{}-{failed}", std::process::id()));
            let owner = AppState::for_test(ConfigManager::with_runtime_dir(dir.clone()));
            let state = owner.monitors.get(Provider::Codex);
            state.seed_usage(sample().to_ui(None, None));
            let source = WaitingSource { release: Default::default(), reads: AtomicU64::new(0), result: if failed { Err("shared failure".into()) } else { Ok(sample()) } };
            let mut leader = Box::pin(refresh_usage(&source, &state));
            poll_fn(|cx| { assert!(leader.as_mut().poll(cx).is_pending()); Poll::Ready(()) }).await;
            let mut follower = Box::pin(refresh_usage(&source, &state));
            poll_fn(|cx| { assert!(follower.as_mut().poll(cx).is_pending()); Poll::Ready(()) }).await;
            source.release.notify_one();
            let (a, b) = tokio::join!(leader, follower);
            assert_eq!(a, b);
            assert_eq!(a.is_err(), failed);
            assert_eq!(source.reads.load(Ordering::SeqCst), 1);
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    #[tokio::test]
    async fn cancelling_the_leader_does_not_return_old_cached_success_to_a_waiter() {
        let dir = std::env::temp_dir().join(format!("quota-cancel-leader-{}", std::process::id()));
        let owner = AppState::for_test(ConfigManager::with_runtime_dir(dir.clone()));
        let state = owner.monitors.get(Provider::Codex);
        state.seed_usage(sample().to_ui(None, None));
        let source = WaitingSource { release: Default::default(), reads: AtomicU64::new(0), result: Ok(sample()) };
        let mut leader = Box::pin(refresh_usage(&source, &state));
        poll_fn(|cx| { assert!(leader.as_mut().poll(cx).is_pending()); Poll::Ready(()) }).await;
        let mut follower = Box::pin(refresh_usage(&source, &state));
        poll_fn(|cx| { assert!(follower.as_mut().poll(cx).is_pending()); Poll::Ready(()) }).await;
        drop(leader);
        assert!(follower.await.unwrap_err().contains("Cancelled"));
        assert_eq!(state.reader.lock().unwrap().phase, "error");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The shadow refresh tests.
///
/// They drive the *production* refresh path — `refresh_usage` — with a
/// scripted usage source, so the order of the flush, the acceptance and the
/// persistence is the order the application performs. The assertions read the
/// persisted state file and the local evidence log, because the durable copy
/// is the contract between two runs.
#[cfg(test)]
mod shadow_refresh_tests {
    use super::*;
    use crate::codex::{QuotaSnapshot, RawCodexUsage};
    use crate::config::ConfigManager;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex as StdMutex};

    const RESET_AT: i64 = 1_000_000;

    /// A usage source that replays a scripted sequence of outcomes.
    struct ScriptedSource {
        outcomes: StdMutex<VecDeque<Result<RawCodexUsage, String>>>,
    }

    impl ScriptedSource {
        fn new(outcomes: Vec<Result<RawCodexUsage, String>>) -> Self {
            Self {
                outcomes: StdMutex::new(outcomes.into()),
            }
        }
    }

    impl TrayPresentationSink for ScriptedSource {
        fn present(&self, _presentation: crate::tray::TrayPresentation) {}
        fn app_handle(&self) -> Option<&AppHandle> {
            None
        }
    }

    impl UsageSource for ScriptedSource {
        async fn read_usage(&self, _: &ProviderRuntime) -> Result<RawCodexUsage, String> {
            let mut outcomes = self.outcomes.lock().unwrap();
            outcomes
                .pop_front()
                .expect("the scripted outcome must be present")
        }
    }

    fn sample(at: i64, five: f64, week: f64) -> RawCodexUsage {
        RawCodexUsage {
            account_id: Some("acct-a".into()),
            five_hour: QuotaSnapshot {
                used_percent: Some(five),
                resets_at: Some(RESET_AT),
                window_duration_mins: None,
            },
            weekly: QuotaSnapshot {
                used_percent: Some(week),
                resets_at: Some(RESET_AT),
                window_duration_mins: None,
            },
            credits_display: "-".into(),
            credits_balance: None,
            has_credits: false,
            fetched_at: at,
            minimax: Default::default(),
            weekly_only: false,
            antigravity_weekly: None,
            quota_pool: None, notification_five_hour: None, captured_windows: None,
        }
    }

    /// A series that burns exactly one quota point per minute, so the Fixed
    /// Weighted estimator settles at sixty points per hour and a five-minute
    /// interval matures.
    fn burning_series(count: usize) -> Vec<Result<RawCodexUsage, String>> {
        (0..count)
            .map(|minute| Ok(sample(1000 + minute as i64 * 60, 10.0 + minute as f64, 10.0)))
            .collect()
    }

    fn temp_state(tag: &str) -> (Arc<ProviderRuntime>, crate::config::ProviderConfig, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "codex-usage-overlay-shadow-refresh-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let config = ConfigManager::with_runtime_dir(dir.clone());
        let owner = AppState::for_test(config);
        let runtime = owner.monitors.get(Provider::Codex);
        let scoped = runtime.config_manager.clone();
        (runtime, scoped, dir)
    }

    fn shadow_state(config: &crate::config::ProviderConfig) -> serde_json::Value {
        let raw = std::fs::read_to_string(config.burn_rate_state_path()).unwrap();
        let state: serde_json::Value =
            serde_json::from_str(&raw).expect("the state must be JSON");
        state
            .get("fiveHourShadow")
            .cloned()
            .expect("the state must carry the fiveHourShadow subtree")
    }

    #[tokio::test]
    async fn a_failed_usage_read_does_not_fabricate_feedback_or_erase_the_learner_state() {
        let (state, config, dir) = temp_state("failed-read");
        let mut outcomes = burning_series(9);
        outcomes.push(Err("usage read failed".to_string()));
        let sink = ScriptedSource::new(outcomes);

        for _ in 0..9 {
            refresh_usage(&sink, &state)
                .await
                .expect("the refresh must succeed");
        }

        let before = shadow_state(&config);
        assert_eq!(before["affine"]["feedbacks"], 1);
        let before_raw = std::fs::read_to_string(config.burn_rate_state_path()).unwrap();

        let error = refresh_usage(&sink, &state)
            .await
            .expect_err("the read must fail");
        assert_eq!(error, "usage read failed");

        let after_raw = std::fs::read_to_string(config.burn_rate_state_path()).unwrap();
        assert_eq!(before_raw, after_raw, "a failed read must not change the state");
        let after = shadow_state(&config);
        assert_eq!(after["affine"], before["affine"]);
        assert_eq!(after["pending"], before["pending"]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

