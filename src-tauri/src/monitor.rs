//! Independent provider pipelines; display selection never owns their lifetime.
#[cfg(test)]
mod tests;
use crate::{
    codex::CodexUsage,
    commands::{AppServices, AppState, ProviderRuntime},
    config::{ConfigManager, OverlaySettings, Provider},
};
use serde::Serialize;
use std::sync::{
    atomic::Ordering,
    Arc, RwLock,
};
use tauri::AppHandle;

/// Startup, settings commits and explicit retries all report the result of
/// writing the actual file read by the hook. A failed write keeps the last
/// successful process-local revision, even when the user turned protection off.
pub(crate) fn sync_guard(runtime: &ProviderRuntime, settings: &OverlaySettings, revision: u64) {
    let dir = runtime.config_manager.runtime_dir();
    let result = match runtime.provider {
        Provider::Claude => crate::claude::install::write_guard_config(dir, settings),
        Provider::Antigravity => crate::antigravity::install::write_guard_config(dir, settings),
        _ => return,
    };
    let mut cache = runtime.protection_status.lock().unwrap_or_else(|p| p.into_inner());
    let applied_revision = if result.is_ok() {
        Some(revision)
    } else {
        cache.guard_sync.as_ref().and_then(|last| last.applied_revision)
    };
    cache.guard_sync = Some(crate::pause_control::status::GuardSync {
        desired_revision: revision,
        applied_revision,
        error: result.err(),
    });
}

pub(crate) async fn retry_guard(
    owner: &Arc<AppState>,
    provider: Provider,
) -> Result<crate::pause_control::AutoPauseStatus, String> {
    if !matches!(provider, Provider::Claude | Provider::Antigravity) {
        return Err("Unsupported hook provider".into());
    }
    // Read after taking the same lock as settings saves. No UI snapshot
    // or earlier failed payload is eligible to overwrite a newer change.
    let _patch = owner.settings_patch.lock().await;
    let runtime = owner.monitors.get(provider);
    let settings = owner.settings.lock().await;
    sync_guard(&runtime, &settings, owner.settings_revision.load(Ordering::Acquire));
    drop(settings);
    // Snapshot before releasing settings_patch. A concurrent pool replacement
    // must inherit this revision before it can publish its own status.
    let status = crate::pause_control::status::snapshot(&runtime).await;
    owner.services.status_wake.notify_one();
    Ok(status)
}

pub struct Registry {
    runtimes: RwLock<Vec<Arc<ProviderRuntime>>>,
    tasks: std::sync::Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotUsage {
    #[serde(flatten)]
    pub usage: CodexUsage,
    pub source_key: String,
    pub source_generation: u64,
    #[serde(flatten)]
    pub presentation: crate::presentation::Metadata,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub provider: Provider,
    pub source_key: String,
    pub source_generation: u64,
    pub revision: u64,
    pub monitor_enabled: bool,
    pub available: bool,
    pub health: String,
    pub error: Option<String>,
    pub usage: Option<SnapshotUsage>,
    /// Every account of a DSH subscription, in DSH's order. Other providers
    /// have none. The active account's reading is `usage` above.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<crate::dsh::AccountReading>,
    /// Claude Code's terminal login needs the person (Claude live reading).
    pub sign_in: Option<crate::claude::live::SignInAlert>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) weekly_window_evidence: Option<crate::weekly_window::Evidence>,
}

fn runtime(
    services: &Arc<AppServices>,
    config_manager: &ConfigManager,
    settings: &OverlaySettings,
    provider: Provider,
    generation: u64,
    applied_settings_revision: u64,
) -> Arc<ProviderRuntime> {
    Arc::new(ProviderRuntime::new(
        services.clone(),
        config_manager.clone(),
        settings.clone(),
        provider,
        generation,
        applied_settings_revision,
    ))
}

impl Registry {
    pub fn new(
        services: &Arc<AppServices>,
        config_manager: &ConfigManager,
        settings: &OverlaySettings,
        applied_settings_revision: u64,
    ) -> Self {
        let runtimes = Provider::ALL
            .into_iter()
            .map(|provider| {
                runtime(
                    services,
                    config_manager,
                    settings,
                    provider,
                    0,
                    applied_settings_revision,
                )
            })
            .collect();
        Self {
            runtimes: RwLock::new(runtimes),
            tasks: Default::default(),
        }
    }

    pub fn get(&self, provider: Provider) -> Arc<ProviderRuntime> {
        self.runtimes.read().unwrap_or_else(|p| p.into_inner())[provider.index() as usize].clone()
    }
    pub fn all(&self) -> Vec<Arc<ProviderRuntime>> {
        self.runtimes
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub async fn synchronize(&self, owner: &Arc<AppState>, settings: &OverlaySettings) -> Vec<Provider> {
        let revision = owner.settings_revision.load(Ordering::Acquire);
        let mut changed_providers = Vec::new();
        for provider in Provider::ALL {
            let previous = self.get(provider);
            let _commit = previous.source_commit.lock().await;
            let mut next = settings.clone();
            next.provider = provider;
            let mut old = previous.settings.lock().await.clone();
            let old_pref = old.preference(provider);
            let next_pref = next.preference(provider);
            let enabled = next_pref.monitor_enabled;
            // Each runtime has its own baseline. Ignore unrelated providers'
            // preferences without depending on serialization or wire names.
            old.provider_preferences.clone_from(&next.provider_preferences);
            let changed = old != next
                || old_pref != next_pref
                || previous.monitor_enabled.load(Ordering::Acquire) != enabled;
            if !changed {
                sync_guard(&previous, &next, revision);
                continue;
            }
            changed_providers.push(provider);
            let binding_changed = (provider == Provider::Dsh && old.dsh_profile_id != next.dsh_profile_id) ||
                crate::config::source_key_for(provider, &old)
                    != crate::config::source_key_for(provider, &next);
            let message_changed = (provider == Provider::Codex && (old.auto_pause_five_hour_message != next.auto_pause_five_hour_message || old.auto_pause_weekly_message != next.auto_pause_weekly_message))
                || (provider == Provider::MiniMax && old.minimax_pause_message != next.minimax_pause_message);
            // Every runtime holds the full settings, so source-specific fields
            // only count for the provider that owns them.
            let claude_live_changed = provider == Provider::Claude
                && old.claude_live_polling != next.claude_live_polling;
            let antigravity_live_changed = provider == Provider::Antigravity
                && (old.antigravity_live_polling != next.antigravity_live_polling
                    || old.antigravity_cli_path != next.antigravity_cli_path);
            if provider == Provider::Antigravity && (binding_changed || old.antigravity_cli_path != next.antigravity_cli_path) {
                previous.weekly_activation.antigravity_source_changed(
                    next.antigravity_pool, old.antigravity_cli_path != next.antigravity_cli_path,
                );
            }
            // DSH assigns a fresh address and instance UUID on every Host start.
            // Only a verified profile + account can carry a baseline across that
            // transition. Never transfer a live authorization to the new worker.
            let dsh_reconnect = provider == Provider::Dsh && binding_changed && enabled
                && old_pref.monitor_enabled && crate::config::dsh_history_identity(&old)
                    .is_some_and(|prior| Some(prior) == crate::config::dsh_history_identity(&next));
            if provider != Provider::Claude && !dsh_reconnect
                && (binding_changed || antigravity_live_changed || old_pref.monitor_enabled != enabled)
            {
                if let Err(error) = previous.weekly_window.lock().unwrap_or_else(|p| p.into_inner())
                    .reset(&previous.config_manager, provider)
                {
                    eprintln!("Could not reset weekly window evidence: {error}");
                }
            }
            let dsh_sessions_changed =
                provider == Provider::Dsh && old.dsh_session_ids != next.dsh_session_ids;
            let urgent = (provider == Provider::MiniMax && next.show_credits && !old.show_credits)
                || message_changed || dsh_sessions_changed || old_pref.refresh_interval_seconds != next_pref.refresh_interval_seconds || binding_changed
                || previous.monitor_enabled.load(Ordering::Acquire) != enabled
                || claude_live_changed
                || antigravity_live_changed
                || old_pref.protection_enabled != next_pref.protection_enabled
                || old_pref.five_hour_threshold_percent
                    != next_pref.five_hour_threshold_percent
                || old_pref.weekly_threshold_percent
                    != next_pref.weekly_threshold_percent;
            if binding_changed {
                let generation = previous.source_generation.fetch_add(1, Ordering::AcqRel) + 1;
                previous.codex_read_invalidated.notify_waiters();
                revoke(&previous).await;
                previous.revoked.store(true, Ordering::Release);
                let replacement = runtime(
                    &owner.services,
                    &owner.config_manager,
                    settings,
                    provider,
                    generation,
                    owner.settings_revision.load(Ordering::Acquire),
                );
                if dsh_reconnect {
                    *replacement.weekly_window.lock().unwrap_or_else(|p| p.into_inner()) =
                        previous.weekly_window.lock().unwrap_or_else(|p| p.into_inner()).reconnected();
                }
                *replacement
                    .protection_status
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = previous
                    .protection_status
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone();
                sync_guard(&replacement, &next, revision);
                // Retain the process-wide per-account/cycle attempt ledger across
                // A -> B -> A. A reconnect must not replay an unknown delivery.
                if provider == Provider::Dsh {
                    // Set the new deadline before publishing the replacement.
                    // Only the previous worker can be waiting at this point.
                    replacement.polling.lock().unwrap_or_else(|p| p.into_inner())
                        .request_now(std::time::Instant::now());
                    *replacement
                        .dsh_control
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = previous
                        .dsh_control
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                }
                self.runtimes.write().unwrap_or_else(|p| p.into_inner())
                    [provider.index() as usize] = replacement;
            } else {
                let read_changed = previous.monitor_enabled.load(Ordering::Acquire) != enabled
                    || claude_live_changed
                    || antigravity_live_changed;
                if read_changed {
                    previous.source_generation.fetch_add(1, Ordering::AcqRel);
                    previous.presentation.lock().unwrap_or_else(|p| p.into_inner()).reset_availability();
                    previous.codex_read_invalidated.notify_waiters();
                    previous
                        .reader
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .writer_running = false;
                }
                {
                    let mut current = previous.settings.lock().await;
                    sync_guard(&previous, &next, revision);
                    *current = next.clone();
                }
                previous.monitor_enabled.store(enabled, Ordering::Release);
                previous.settings_revision.fetch_add(1, Ordering::AcqRel);
                previous.applied_settings_revision.store(owner.settings_revision.load(Ordering::Acquire), Ordering::Release);
                if message_changed || read_changed
                    || old_pref.protection_enabled != next_pref.protection_enabled
                    || dsh_sessions_changed
                    || old_pref.five_hour_threshold_percent
                        != next_pref.five_hour_threshold_percent
                    || old_pref.weekly_threshold_percent
                        != next_pref.weekly_threshold_percent
                {
                    revoke(&previous).await;
                }
                if provider == Provider::Claude && read_changed {
                    previous.claude_live.lock().unwrap_or_else(|p| p.into_inner()).clear_results();
                }
                if antigravity_live_changed
                    || (provider == Provider::Antigravity && old.show_credits != next.show_credits && next.show_credits)
                {
                    *previous
                        .antigravity_live
                        .lock()
                        .unwrap_or_else(|p| p.into_inner()) = Default::default();
                }
                if old_pref.protection_enabled != next_pref.protection_enabled
                    && provider == Provider::Codex
                    && next_pref.protection_enabled
                {
                    crate::pause_control::probe_bridge_status(&previous);
                }
                if urgent {
                    let now = std::time::Instant::now();
                    let mut polling = previous.polling.lock().unwrap_or_else(|p| p.into_inner());
                    polling.recalculate(&next_pref, now);
                    polling.request_now(now);
                }
            }
            // Wake the old worker even when its runtime was replaced.
            if urgent { previous.poll_wake.notify_one(); }
        }
        owner.services.status_wake.notify_one();
        owner.display_wake.notify_one();
        changed_providers
    }

    pub fn next(&self, current: Provider) -> Option<Provider> {
        let all = self.all();
        let count = Provider::ALL.len();
        (1..count)
            .map(|offset| Provider::ALL[(current.index() as usize + offset) % count])
            .find(|p| {
                *p != current
                    && all[p.index() as usize]
                        .monitor_enabled
                        .load(Ordering::Acquire)
                    && all[p.index() as usize].has_reading.load(Ordering::Acquire)
            })
    }

    pub async fn snapshot(&self, provider: Provider) -> Option<Snapshot> {
        let state = self.get(provider);
        snapshot_runtime(&state).await
    }
    pub async fn snapshots(&self) -> Vec<Snapshot> {
        let states = self.all();
        let Some(first) = states.first() else {
            return Vec::new();
        };
        let _snapshot = first.services.snapshot_gate.lock().await;
        let mut output = Vec::new();
        for state in &states {
            if let Some(snapshot) = build_snapshot_locked(state).await {
                output.push(snapshot);
            }
        }
        output
    }
    pub async fn publish_one<S: crate::tray::TrayPresentationSink>(&self, sink: &S, provider: Provider) {
        if let Some(snapshot) = self.snapshot(provider).await {
            sink.publish_snapshot(&snapshot);
        }
    }
    pub async fn publish<S: crate::tray::TrayPresentationSink>(&self, sink: &S) {
        for snapshot in self.snapshots().await {
            sink.publish_snapshot(&snapshot);
        }
    }
    async fn poll_once(&self, sink: &impl crate::commands::UsageSource, provider: Provider) -> bool {
        let state = self.get(provider);
        crate::polling::wait_until_due(&state).await;
        if !state.is_current() {
            // Synchronize holds the gate until the replacement is installed.
            // If the revoked runtime still owns the slot, we are shutting down.
            let _commit = state.source_commit.lock().await;
            return !Arc::ptr_eq(&state, &self.get(provider));
        }
        if state.monitor_enabled.load(Ordering::Acquire) {
            let _ = crate::commands::refresh_usage(sink, &state).await;
        }
        true
    }

    pub fn track_task(&self, task:tauri::async_runtime::JoinHandle<()>) {self.tasks.lock().unwrap_or_else(|p|p.into_inner()).push(task);}
    pub fn shutdown(&self) {
        for state in self.all() {
            state.revoked.store(true, Ordering::Release);
            state.minimax_control.lock().unwrap_or_else(|p| p.into_inner()).cancel();
            state.monitor_enabled.store(false, Ordering::Release);
            state.source_generation.fetch_add(1, Ordering::AcqRel);
            state.codex_read_invalidated.notify_waiters();
            state
                .auto_pause
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .invalidate_pending();
            state
                .dsh_control
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .invalidate();
        }
        for task in self
            .tasks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
        {
            task.abort();
        }
    }
}

async fn build_snapshot_locked(state: &ProviderRuntime) -> Option<Snapshot> {
    // A protection request may hold its commit gate through network I/O.
    // Immutable runtime identities let UI snapshots avoid that gate, so
    // one provider cannot hold up publication of every other provider.
    let generation = state.source_generation.load(Ordering::Acquire);
    if !state.is_current() {
        return None;
    }
    let (key, interval, live_polling) = {
        let settings = state.settings.lock().await;
        (
            crate::config::source_key_for(state.provider, &settings),
            settings.preference(state.provider).refresh_interval_seconds,
            settings.claude_live_polling,
        )
    };
    let published = state.presentation.lock().unwrap_or_else(|p| p.into_inner()).published.clone();
    let usage = published.map(|p| SnapshotUsage {
        usage: p.usage,
        source_key: key.clone(),
        source_generation: generation,
        presentation: p.metadata,
    });
    let accounts = state.dsh_accounts.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let enabled = state.monitor_enabled.load(Ordering::Acquire);
    let available = enabled && state.has_reading.load(Ordering::Acquire);
    let (phase, error) = {
        let reader = state.reader.lock().unwrap_or_else(|p| p.into_inner());
        (reader.phase, reader.failure.as_ref().map(|e| e.to_string()))
    };
    let last_error = state
        .last_refresh_result
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .and_then(|r| r.as_ref().err().cloned());
    let now = crate::codex::reader::unix_now();
    let stale = usage.as_ref().is_some_and(|u| {
        now.saturating_sub(u.usage.fetched_at)
            > (interval as i64 * 2).max(120)
    });
    let sign_in = state.claude_sign_in(live_polling);
    let health = if !enabled {
        "disabled"
    } else if sign_in.is_some_and(|alert| alert.kind == crate::claude::live::SignInKind::Expired) {
        // The stored reading still shows, but no new one comes until /login.
        "signInExpired"
    } else if !available && (phase == "error" || phase == "idle") {
        "needsSetup"
    } else if phase == "error" {
        "failed"
    } else if stale || phase == "stale" {
        "stale"
    } else if matches!(phase, "initializing" | "reading" | "retrying") {
        "checking"
    } else if usage.is_some() {
        "current"
    } else {
        "checking"
    };
    if !state.is_current() || state.source_generation.load(Ordering::Acquire) != generation {
        return None;
    }
    Some(Snapshot {
        provider: state.provider,
        source_key: key,
        source_generation: generation,
        revision: state.services.snapshot_revision.fetch_add(1, Ordering::AcqRel) + 1,
        monitor_enabled: enabled,
        available,
        health: health.into(),
        error: if state.provider == Provider::MiniMax { last_error } else { error.or(last_error) },
        usage,
        accounts,
        sign_in,
        weekly_window_evidence: enabled.then(|| {
            state.weekly_window.lock().unwrap_or_else(|p| p.into_inner()).evidence()
        }).flatten(),
    })
}

async fn snapshot_runtime(state: &ProviderRuntime) -> Option<Snapshot> {
    let _snapshot = state.services.snapshot_gate.lock().await;
    build_snapshot_locked(state).await
}

async fn revoke(state: &Arc<ProviderRuntime>) {
    state.minimax_control.lock().unwrap_or_else(|p| p.into_inner()).cancel();
    state.pending_reset_fetches.lock().await.cancel_all();
    crate::pause_control::clear_active_periods(state);
    state
        .dsh_control
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .invalidate();
}

pub async fn publish_runtime<S: crate::tray::TrayPresentationSink>(sink: &S, state: &ProviderRuntime) {
    if let Some(snapshot) = snapshot_runtime(state).await {
        sink.publish_snapshot(&snapshot);
    }
}

pub fn start(app: &AppHandle, owner: &Arc<AppState>) {
    for provider in Provider::ALL {
        let app = app.clone();
        let weak = Arc::downgrade(owner);
        let task = tauri::async_runtime::spawn(async move {
            loop {
                let Some(owner) = weak.upgrade() else {
                    return;
                };
                if !owner.monitors.poll_once(&app, provider).await {
                    return;
                }
            }
        });
        owner.monitors.track_task(task);
    }
}

#[tauri::command]
pub async fn get_monitor_snapshots(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<Snapshot>, String> {
    Ok(state.monitors.snapshots().await)
}

#[tauri::command]
pub async fn cycle_display_provider(
    app: AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<crate::commands::SettingsEnvelope, String> {
    crate::commands::apply_settings_patch(
        &app,
        state.inner(),
        serde_json::json!({"cycleProvider": true}),
        false,
    )
    .await
}
