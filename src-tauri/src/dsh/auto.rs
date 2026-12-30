//! One native lifecycle for automatic, read-only DSH attachment.
//! Discovery/authentication never runs in a webview or while holding the source
//! commit mutex. A short epoch gate protects persistence and connection install.
use super::{bridge, ConnectionStatus, Manager, PreparedConnection};
use crate::{
    commands::{AppState, SettingsEnvelope},
    config::{OverlaySettings, Provider},
    tray::TrayPresentationSink,
};
use futures_util::{stream, StreamExt};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::Emitter;
use tokio::sync::{watch, Notify};

const RESCAN: Duration = Duration::from_secs(5);

struct Control {
    epoch: u64,
    suspended: bool,
    setting_up: bool,
    setup_attempted: bool,
    setup_failed: bool,
    reload_deadline: Option<std::time::Instant>,
    phase: String,
    message: Option<String>,
    revision: u64,
}
impl Default for Control {
    fn default() -> Self {
        Self {
            epoch: 0,
            suspended: false,
            setting_up: false,
            setup_attempted: false,
            setup_failed: false,
            reload_deadline: None,
            phase: "inactive".into(),
            message: None,
            revision: 0,
        }
    }
}

pub(crate) struct Controller {
    control: Mutex<Control>,
    changed: watch::Sender<u64>,
    wake: Notify,
    started: AtomicBool,
}
impl Default for Controller {
    fn default() -> Self {
        Self {
            control: Mutex::new(Control::default()),
            changed: watch::channel(0).0,
            wake: Notify::new(),
            started: AtomicBool::new(false),
        }
    }
}
impl Controller {
    fn advance(&self, control: &mut Control) {
        control.epoch = control.epoch.wrapping_add(1);
        self.changed.send_replace(control.epoch);
        self.wake.notify_one();
    }
    pub(crate) fn suspend(&self, manager: &Manager) -> u64 {
        let mut control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        self.advance(&mut control);
        control.suspended = true;
        control.setting_up = false;
        control.phase = "suspended".into();
        control.message = None;
        control.revision += 1;
        manager.revoke();
        control.epoch
    }
    pub(crate) fn with_operation<T>(
        &self,
        epoch: u64,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        if control.epoch != epoch {
            return Err("DSH operation was cancelled".into());
        }
        operation()
    }
    pub(crate) fn manual_phase(&self, epoch: u64, phase: &str) {
        let mut control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        if control.epoch == epoch {
            control.phase = phase.into();
            control.message = None;
            control.revision += 1;
        }
    }
    pub(crate) fn provider_selected(&self, manager: &Manager, provider: Provider) {
        let mut control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        self.advance(&mut control);
        control.suspended = false;
        control.setting_up = false;
        control.phase = if provider == Provider::Dsh {
            "discovering"
        } else {
            "inactive"
        }
        .into();
        control.message = None;
        control.revision += 1;
        manager.revoke();
    }
    pub(crate) fn retry(&self, manager: &Manager) {
        let mut control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        self.advance(&mut control);
        control.suspended = false;
        control.setting_up = false;
        control.setup_attempted = false;
        control.setup_failed = false;
        control.reload_deadline = None;
        control.phase = "discovering".into();
        control.message = None;
        control.revision += 1;
        manager.revoke();
    }
    #[cfg(test)]
    pub(super) fn failed_upgrade(&self) {
        let mut control = self.control.lock().unwrap();
        control.setup_attempted = true;
        control.setup_failed = true;
    }
    pub(crate) fn manual_connection(&self) -> bool {
        let control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        control.suspended && matches!(control.phase.as_str(), "connected-unbound" | "ready")
    }
    pub(crate) fn source_changed(&self) {
        let mut control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        self.advance(&mut control);
    }
    fn ticket(&self) -> Option<u64> {
        let control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        (!control.suspended && !control.setting_up).then_some(control.epoch)
    }
    fn current(&self, epoch: u64) -> bool {
        let control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        control.epoch == epoch && !control.suspended && !control.setting_up
    }
    async fn cancelled(&self, epoch: u64) {
        let mut changed = self.changed.subscribe();
        loop {
            if *changed.borrow_and_update() != epoch {
                return;
            }
            if changed.changed().await.is_err() {
                return;
            }
        }
    }
    fn phase(&self, epoch: u64, phase: &str, message: Option<&str>) {
        let mut control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        if control.epoch != epoch || control.suspended {
            return;
        }
        let message = message.map(str::to_owned);
        if control.phase != phase || control.message != message {
            control.phase = phase.into();
            control.message = message;
            control.revision += 1;
        }
    }
    pub(crate) fn status(&self, manager: &Manager) -> ConnectionStatus {
        let mut status = manager.cached_status();
        let control = self.control.lock().unwrap_or_else(|p| p.into_inner());
        status.auto_phase = control.phase.clone();
        status.auto_message = control.message.clone();
        status.auto_revision = control.revision;
        status
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    origin: String,
    profile_id: Option<String>,
    label: String,
    path: PathBuf,
}

async fn discover(directory: &Path) -> Result<Vec<Candidate>, String> {
    tokio::time::timeout(Duration::from_secs(5), scan(directory)).await
        .map_err(|_| "DSH discovery timed out".to_string())?
}

async fn scan(directory: &Path) -> Result<Vec<Candidate>, String> {
    let mut entries = match tokio::fs::read_dir(directory).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Could not inspect DSH companion discovery".into()),
    };
    let mut candidates = Vec::new();
    let mut records = 0;
    for index in 0..=4096 {
        let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|_| "Could not inspect DSH companion discovery")?
        else {
            break;
        };
        if index == 4096 {
            return Err("DSH discovery exceeds the bounded candidate limit".into());
        }
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json")
            || !path.file_stem().and_then(|s| s.to_str()).is_some_and(|stem| uuid::Uuid::parse_str(stem).is_ok())
        {
            continue;
        }
        if !entry
            .file_type()
            .await
            .is_ok_and(|kind| kind.is_file() && !kind.is_symlink())
        {
            continue;
        }
        records += 1;
        if records > 64 {
            return Err("Too many DSH companion records to select an instance safely".into());
        }
        let Ok(record) = bridge::read_record_in_directory(&path, directory).await else {
            continue;
        };
        candidates.push(Candidate {
            id: record.instance_id,
            origin: record.origin.origin().ascii_serialization(),
            profile_id: record.profile_id,
            label: record.profile_label.unwrap_or_else(|| "DSH companion".into()),
            path,
        });
    }
    candidates.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(candidates)
}

enum Selection<'a> {
    Missing,
    One(&'a Candidate),
    Ambiguous,
}
fn select<'a>(candidates: &'a [Candidate], settings: &OverlaySettings) -> Selection<'a> {
    let matching: Vec<_> = candidates
        .iter()
        .filter(|candidate| {
            if !settings.dsh_profile_id.is_empty() {
                candidate.profile_id.as_deref() == Some(settings.dsh_profile_id.as_str())
            } else {
                candidate.id == settings.dsh_instance_id
                    && candidate.origin == settings.dsh_base_url
            }
        })
        .collect();
    if matching.len() == 1 {
        return Selection::One(matching[0]);
    }
    if matching.len() > 1 {
        return Selection::Ambiguous;
    }
    // Never jump from a known profile to a different profile because it is first.
    if !settings.dsh_profile_id.is_empty() {
        return Selection::Missing;
    }
    match candidates {
        [] => Selection::Missing,
        [one] => Selection::One(one),
        _ => Selection::Ambiguous,
    }
}

// Resolve ambiguity using the same bounded, authenticated discovery as the
// worker. Expose only public labels, origins and instance IDs to the webview.
pub(crate) async fn available_instances(directory: &Path) -> Result<Vec<crate::commands::DshBridgeInstance>, String> {
    let candidates = discover(directory).await?;
    let checks = stream::iter(candidates.into_iter().map(|candidate| probe_candidate(candidate, directory)))
        .buffer_unordered(4)
        .filter_map(|candidate| async move { candidate })
        .map(|candidate| crate::commands::DshBridgeInstance {
            id: candidate.id, label: candidate.label, origin: candidate.origin,
        }).collect::<Vec<_>>();
    let mut result = tokio::time::timeout(Duration::from_secs(20), checks).await
        .map_err(|_| "DSH instance verification timed out".to_string())?;
    result.sort_by(|a, b| a.label.cmp(&b.label).then(a.id.cmp(&b.id)));
    Ok(result)
}

pub(crate) fn start(app: tauri::AppHandle, state: Arc<AppState>) {
    if state.dsh_auto.started.swap(true, Ordering::AcqRel) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        loop {
            reconcile(&app, &state, true).await;
            tokio::select! { _ = tokio::time::sleep(RESCAN) => {}, _ = state.dsh_auto.wake.notified() => {} }
        }
    });
}

// Discovery and authentication must never enumerate prompt targets.
async fn probe_candidate(candidate: Candidate, directory: &Path) -> Option<Candidate> {
    let probe = async {
        let record = bridge::read_record_in_directory(&candidate.path, directory).await.ok()?;
        if record.instance_id != candidate.id || record.profile_id != candidate.profile_id
            || record.origin.origin().ascii_serialization() != candidate.origin
        {
            return None;
        }
        let connection = super::bridge_connection(record).ok()?;
        let value = connection.rpc("codex-subscription/status", serde_json::json!({})).await.ok()?;
        super::parser::accounts(&value).ok()?;
        Some(candidate)
    };
    tokio::time::timeout(Duration::from_secs(8), probe).await.ok().flatten()
}

/// Testable production entry point. Tests disable only installation of the real
/// companion; the actual discovery, preparation, commit and source gates run.
pub(crate) async fn reconcile<S: TrayPresentationSink>(
    sink: &S,
    state: &Arc<AppState>,
    allow_setup: bool,
) {
    let settings = state.settings.lock().await.clone();
    if !crate::commands::dsh_monitor_enabled(&settings) {
        return;
    }
    let Some(epoch) = state.dsh_auto.ticket() else {
        return;
    };
    let generation = state.monitors.get(Provider::Dsh).source_generation.load(Ordering::Acquire);
    let directory = state.config_manager.runtime_dir().join("dsh-bridges");
    let mut candidates = match discover(&directory).await {
        Ok(candidates) => candidates,
        Err(_) => {
            suspend_unverified(sink, state, epoch, generation).await;
            state
                .dsh_auto
                .phase(epoch, "error", Some("DSH discovery is unavailable"));
            return;
        }
    };
    // A known profile cannot fall back to another profile. Avoid contacting
    // unrelated companions, without treating a different profile as no install.
    let discovery_empty = candidates.is_empty();
    if !settings.dsh_profile_id.is_empty() {
        candidates.retain(|c| c.profile_id.as_deref() == Some(settings.dsh_profile_id.as_str()));
    }
    // Crash leftovers must not turn a unique live profile into permanent ambiguity.
    // Authentication is read-only and bounded; never delete another Host's record.
    if candidates.len() > 1 {
        let cached = state.dsh.cached_status();
        let current = candidates.iter().position(|c| cached.connected
            && cached.instance_id.as_ref() == Some(&c.id)
            && cached.origin.as_ref() == Some(&c.origin))
            .map(|index| candidates.swap_remove(index));
        let checks = async {
            let mut live = stream::iter(candidates.into_iter()
                .map(|candidate| probe_candidate(candidate, &directory)))
                .buffer_unordered(4)
                .filter_map(|candidate| async move { candidate })
                .collect::<Vec<_>>().await;
            if let Some(current) = current {
                // With no live alternatives the existing connection is checked
                // below under the manager lock. Never install a probe connection.
                if live.is_empty() {
                    live.push(current);
                } else if let Some(verified) = probe_candidate(current, &directory).await {
                    live.push(verified);
                }
            }
            live
        };
        let checked = tokio::select! { biased;
            _ = state.dsh_auto.cancelled(epoch) => return,
            result = tokio::time::timeout(Duration::from_secs(20), checks) => result,
        };
        match checked {
            Ok(results) => candidates = results,
            Err(_) => {
                suspend_unverified(sink, state, epoch, generation).await;
                state.dsh_auto.phase(
                    epoch,
                    "error",
                    Some("DSH discovery health checks timed out"),
                );
                return;
            }
        }
    }
    if !state.dsh_auto.current(epoch) {
        return;
    }
    let candidate = match select(&candidates, &settings) {
        Selection::One(candidate) => candidate.clone(),
        Selection::Ambiguous => {
            suspend_unverified(sink, state, epoch, generation).await;
            state.dsh_auto.phase(
                epoch,
                "ambiguous",
                Some("Multiple DSH profiles are available; select the intended instance"),
            );
            return;
        }
        Selection::Missing => {
            suspend_unverified(sink, state, epoch, generation).await;
            if allow_setup && (discovery_empty || (settings.dsh_profile_id.is_empty() && candidates.is_empty())) {
                setup(sink, state, false).await;
            } else {
                let control = state
                    .dsh_auto
                    .control
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let keep = matches!(
                    control.phase.as_str(),
                    "restart-required" | "setting-up" | "error"
                );
                drop(control);
                if !keep {
                    state.dsh_auto.phase(
                        epoch,
                        "discovering",
                        Some("Waiting for a running DSH companion"),
                    );
                }
            }
            return;
        }
    };
    // A live old companion can still answer quota requests. Upgrade only a
    // bridge previously staged by this overlay, using the existing setup gate.
    if allow_setup {
        match super::setup::managed_bridge_upgrade_needed(state.config_manager.runtime_dir()) {
            Ok(true) => {
                let attempted = state.dsh_auto.control.lock().unwrap_or_else(|p| p.into_inner()).setup_attempted;
                if !attempted {
                    setup(sink, state, false).await;
                    // A real CLI attempt advances the epoch and wakes the
                    // worker. An unavailable installer must not block reads.
                    if !state.dsh_auto.current(epoch) { return; }
                }
            }
            Ok(false) => {}
            Err(error) => {
                // The companion can still be used if optional setup is unavailable.
                eprintln!("Could not check the managed DSH companion: {error}");
            }
        }
    }
    let cached = state.dsh.cached_status();
    let existing = cached.connected
        && cached.instance_id.as_deref() == Some(candidate.id.as_str())
        && cached.origin.as_deref() == Some(candidate.origin.as_str());
    let result = if existing {
        let status = tokio::select! { biased; _ = state.dsh_auto.cancelled(epoch) => return, status = state.dsh.status() => status };
        if !status.connected || status.error.is_some() || status.active_account_id.is_none() {
            Err("DSH companion disconnected".to_owned())
        } else {
            commit(sink, state, epoch, generation, &candidate, status, None).await
        }
    } else {
        state.dsh_auto.phase(epoch, "connecting", None);
        let prepared = tokio::select! {
            biased; _ = state.dsh_auto.cancelled(epoch) => return,
            prepared = state.dsh.prepare_bridge_in_directory(&candidate.path, &directory) => prepared,
        };
        match prepared {
            Ok(prepared) if prepared.status().error.is_some() || prepared.status().active_account_id.is_none()
                || prepared.profile_id() != candidate.profile_id.as_deref()
                || prepared.status().instance_id.as_ref() != Some(&candidate.id)
                || prepared.status().origin.as_ref() != Some(&candidate.origin) => {
                Err("DSH subscription identity unavailable".to_owned())
            }
            Ok(prepared) => {
                let status = prepared.status().clone();
                commit(
                    sink,
                    state,
                    epoch,
                    generation,
                    &candidate,
                    status,
                    Some(prepared),
                )
                .await
            }
            Err(error) => Err(error),
        }
    };
    if result.is_err() && state.dsh_auto.current(epoch) {
        suspend_unverified(sink, state, epoch, generation).await;
        state.dsh_auto.phase(
            epoch,
            "error",
            Some("Could not connect to the selected DSH companion"),
        );
    }
}

// A temporary status failure is not evidence of a different account. Withdraw
// the live transport and presentation while retaining persisted identity and
// weekly evidence. The next authenticated connection must take a fresh sample.
async fn suspend_unverified<S: TrayPresentationSink>(
    sink: &S, state: &Arc<AppState>, epoch: u64, generation: u64,
) {
    let _patch = state.settings_patch.lock().await;
    let runtime = state.monitors.get(Provider::Dsh);
    let _commit = runtime.source_commit.lock().await;
    if !state.dsh_auto.current(epoch) || !runtime.is_current()
        || runtime.source_generation.load(Ordering::Acquire) != generation
        || state.dsh.cached_status().instance_id.is_none()
    { return; }
    if state.dsh_auto.with_operation(epoch, || {
        state.dsh.revoke();
        runtime.source_generation.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }).is_err() { return; }
    runtime.has_reading.store(false, Ordering::Release);
    *runtime.presentation.lock().unwrap_or_else(|p| p.into_inner()) = Default::default();
    *runtime.last_refresh_result.lock().unwrap_or_else(|p| p.into_inner()) = None;
    crate::commands::process_usage_error(sink, &runtime).await;
    runtime.status_wake.notify_one();
    runtime.display_wake.notify_one();
}

async fn commit<S: TrayPresentationSink>(
    sink: &S,
    state: &Arc<AppState>,
    epoch: u64,
    generation: u64,
    candidate: &Candidate,
    status: ConnectionStatus,
    prepared: Option<PreparedConnection>,
) -> Result<(), String> {
    let _commit = state.settings_patch.lock().await;
    let runtime = state.monitors.get(Provider::Dsh);
    let source_commit = runtime.source_commit.lock().await;
    let replacing_connection = prepared.is_some();
    let (next, source_changed) = {
        let mut settings = state.settings.lock().await;
        let mut installation = state.dsh.installation().await;
        // Nothing below this mutex guard awaits: cancel either precedes the
        // whole save/install or follows it, never slips between the two.
        let control = state
            .dsh_auto
            .control
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if control.epoch != epoch
            || control.suspended
            || control.setting_up
            || !crate::commands::dsh_monitor_enabled(&settings)
            || !runtime.is_current()
            || runtime.source_generation.load(Ordering::Acquire) != generation
        {
            return Err("DSH automatic connection was cancelled".into());
        }
        if let Some(prepared) = &prepared {
            if !installation.accepts(prepared) {
                return Err("DSH preparation was superseded".into());
            }
        } else {
            let current = state.dsh.cached_status();
            if !current.connected
                || current.connection_revision != status.connection_revision
                || current.instance_id != status.instance_id
                || current.origin != status.origin
            {
                return Err("DSH connection changed during discovery".into());
            }
        }
        let mut next = settings.clone();
        next.dsh_base_url = candidate.origin.clone();
        next.dsh_instance_id = candidate.id.clone();
        next.dsh_profile_id = candidate.profile_id.clone().unwrap_or_default();
        next.dsh_account_id = status.active_account_id.clone().ok_or("Cannot verify the active DSH account")?;
        // Legacy manual session selections are not target authority.
        if prepared.is_some() || next.dsh_account_id != settings.dsh_account_id
            || next.dsh_profile_id != settings.dsh_profile_id {
            next.dsh_session_ids.clear();
        }
        let source_changed = !crate::config::same_source_for(Provider::Dsh, &settings, &next);
        if source_changed {
            state.config_manager.save_settings_checked(&next)?;
        }
        if prepared.is_some() || source_changed { crate::commands::invalidate_dsh_runtime(&runtime); }
        if let Some(prepared) = prepared {
            installation.install(prepared);
        }
        installation.set_read_only(control.setup_failed && !status.checked_steer);
        if source_changed {
            *settings = next.clone();
        }
        (next, source_changed)
    };
    drop(source_commit);
    let revision = source_changed.then(|| state.settings_revision.fetch_add(1, Ordering::SeqCst) + 1);
    if source_changed || replacing_connection {
        state.monitors.synchronize(state, &next).await;
    }
    if let Some(revision) = revision {
        if let Some(app) = sink.app_handle() {
            let _ = app.emit(
                "settings_updated",
                SettingsEnvelope::new(state, revision, next.clone()),
            );
        }
    }
    if source_changed {
        crate::tray::repaint_tray(sink, state).await;
    }
    let (restart_required, upgrade_failed) = {
        let mut control = state.dsh_auto.control.lock().unwrap_or_else(|p| p.into_inner());
        let required = !status.checked_steer && (control.phase == "restart-required"
            || control.reload_deadline.is_some_and(|deadline| deadline <= std::time::Instant::now()));
        if required || status.checked_steer { control.reload_deadline = None; }
        (required, control.setup_failed && !status.checked_steer)
    };
    if upgrade_failed {
        state.dsh_auto.phase(epoch, "upgrade-failed", Some("DSH upgrade unavailable; using the authenticated bridge"));
    } else if restart_required {
        state.dsh_auto.phase(epoch, "restart-required", Some("Restart DSH safely to load the upgraded bridge"));
    } else {
        state.dsh_auto.phase(
            epoch,
            if next.dsh_account_id.is_empty() { "connected-unbound" } else { "ready" },
            None,
        );
    }
    Ok(())
}

/// Both the explicit command and the one-per-process background bootstrap use
/// this gate. Re-scanning alone never repeatedly invokes the official CLI.
pub(crate) async fn setup<S: TrayPresentationSink>(
    _sink: &S,
    state: &Arc<AppState>,
    explicit: bool,
) {
    let settings = state.settings.lock().await.clone();
    if !crate::commands::dsh_monitor_enabled(&settings) { return; }
    if explicit {
        let _commit = state.settings_patch.lock().await;
        let settings = state.settings.lock().await.clone();
        if !crate::commands::dsh_monitor_enabled(&settings) { return; }
        let runtime = state.monitors.get(Provider::Dsh);
        let frozen = crate::commands::freeze_dsh_connection(&runtime).await;
        state.dsh_auto.retry(&state.dsh);
        drop(frozen);
        state.monitors.synchronize(state, &settings).await;
    }
    let Some(before) = state.dsh_auto.ticket() else {
        return;
    };
    {
        let mut control = state
            .dsh_auto
            .control
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if control.setup_attempted {
            if control
                .reload_deadline
                .is_some_and(|deadline| deadline <= std::time::Instant::now())
            {
                control.phase = "restart-required".into();
                control.message =
                    Some("DSH companion installed; restart DSH safely to load its plugins".into());
                control.reload_deadline = None;
                control.revision += 1;
            }
            drop(control);
            return;
        }
    }
    // DSH may start after the overlay. Absence does not consume the one real
    // installation attempt or permanently disable discovery for this process.
    let available = tokio::select! { biased;
        _ = state.dsh_auto.cancelled(before) => return,
        result = super::setup::desktop_available() => result,
    };
    match available {
        Ok(true) => {}
        Ok(false) => {
            state.dsh_auto.phase(
                before,
                "discovering",
                Some("Waiting for DSH Desktop to start"),
            );
            return;
        }
        Err(_) => {
            state.dsh_auto.phase(
                before,
                "error",
                Some("Could not identify a supported running DSH Desktop"),
            );
            return;
        }
    }
    let epoch = {
        let mut control = state
            .dsh_auto
            .control
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if control.epoch != before
            || control.setting_up
            || control.suspended
            || control.setup_attempted
        {
            return;
        }
        state.dsh_auto.advance(&mut control);
        control.setting_up = true;
        control.setup_attempted = true;
        control.phase = "setting-up".into();
        control.message = None;
        control.revision += 1;
        control.epoch
    };
    let result = tokio::select! { biased;
        _ = state.dsh_auto.cancelled(epoch) => return,
        result = super::setup::install_bridge(state.config_manager.runtime_dir()) => result,
    };
    {
        let mut control = state
            .dsh_auto
            .control
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if control.epoch != epoch || control.suspended {
            return;
        }
        control.setting_up = false;
        control.setup_failed = result.is_err();
        match result {
            Ok(_) => {
                control.phase = "discovering".into();
                control.message =
                    Some("Waiting for the installed DSH companion to become healthy".into());
                control.reload_deadline = Some(std::time::Instant::now() + Duration::from_secs(30));
            }
            Err(error) => {
                control.phase = "error".into();
                control.message = Some(if error == super::setup::ROOT_MISMATCH {
                    error
                } else {
                    "Automatic DSH companion setup did not complete; retry to try again".into()
                });
            }
        }
        control.revision += 1;
    }
    state.dsh_auto.wake.notify_one();
}

#[cfg(test)]
mod tests {
    use super::*;
    fn candidate(id: &str, profile: Option<&str>) -> Candidate {
        Candidate {
            id: id.into(),
            origin: "http://127.0.0.1:1234".into(),
            profile_id: profile.map(str::to_owned),
            label: "Desktop".into(),
            path: PathBuf::new(),
        }
    }
    #[test]
    fn candidates_never_choose_an_arbitrary_or_different_known_profile() {
        let mut settings = OverlaySettings::default();
        let candidates = [
            candidate("one", Some("profile-a")),
            candidate("two", Some("profile-b")),
        ];
        assert!(matches!(
            select(&candidates, &settings),
            Selection::Ambiguous
        ));
        settings.dsh_profile_id = "profile-b".into();
        assert!(
            matches!(select(&candidates, &settings), Selection::One(candidate) if candidate.id == "two")
        );
        settings.dsh_profile_id = "missing".into();
        assert!(matches!(
            select(&candidates[..1], &settings),
            Selection::Missing
        ));
    }
    #[tokio::test]
    async fn suspend_cancels_old_tickets_and_only_explicit_retry_or_reselection_rearms() {
        let controller = Controller::default();
        let manager = Manager::default();
        let old = controller.ticket().unwrap();
        controller.suspend(&manager);
        controller.cancelled(old).await;
        assert!(!controller.current(old));
        assert!(controller.ticket().is_none());
        assert_eq!(controller.status(&manager).auto_phase, "suspended");
        controller.retry(&manager);
        assert!(controller.ticket().is_some());
        controller.suspend(&manager);
        controller.provider_selected(&manager, Provider::Dsh);
        assert!(controller.ticket().is_some());
    }
}
