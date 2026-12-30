use std::sync::Arc;
use std::time::Duration;
use portable_update_archive::{PORTABLE_APP, PORTABLE_HELPER};
use tauri::{AppHandle, Emitter, State};

use super::{AppState, AvailableUpdate, UpdateProgress};
use tauri_plugin_updater::Update;

mod state;
#[cfg(test)]
mod tests;
use state::{Offer, UpdateSnapshot};
pub(super) use state::UpdateService;

// A version alone does not identify a downloaded package: different channels
// or installation kinds may publish that version with different assets.
#[derive(Clone, Copy, PartialEq, Eq)]
struct UpdateIdentity<'a> {
    version: &'a str,
    current_version: &'a str,
    target: &'a str,
    url: &'a str,
    signature: &'a str,
}

fn update_identity(update: &tauri_plugin_updater::Update) -> UpdateIdentity<'_> {
    UpdateIdentity {
        version: &update.version,
        current_version: &update.current_version,
        target: &update.target,
        url: update.download_url.as_str(),
        signature: &update.signature,
    }
}

fn ensure_target_matches(checked: &str, current: &str) -> Result<(), String> {
    if checked != current {
        return Err("Installation type changed since the update check; check again before updating".into());
    }
    Ok(())
}

fn ensure_current_target(update: &tauri_plugin_updater::Update) -> Result<(), String> {
    ensure_target_matches(&update.target, crate::config::updater_target())
}

const MSI_DETECTED: &str = "update-msi-detected";
const MSI_CHECK_UNAVAILABLE: &str = "update-msi-check-unavailable";
const UPDATE_OPERATION_WAIT: Duration = Duration::from_secs(5);
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_IDLE: Duration = Duration::from_secs(60);
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(30 * 60);

async fn wait_for_update_operation(
    lock: &tokio::sync::Mutex<()>,
    wait: Duration,
) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
    tokio::time::timeout(wait, lock.lock()).await
        .map_err(|_| "Another update operation is still running; try checking again".to_string())
}

fn msi_issue_code(risk: legacy_msi_owner::PortableUpdateRisk) -> &'static str {
    match risk {
        legacy_msi_owner::PortableUpdateRisk::DetectedMsi => MSI_DETECTED,
        _ => MSI_CHECK_UNAVAILABLE,
    }
}

pub(super) fn is_msi_issue(code: &str) -> bool {
    code == MSI_DETECTED || code == MSI_CHECK_UNAVAILABLE
}

fn should_notify_msi_block(previous: Option<&str>, code: &str, automatic: bool) -> bool {
    automatic && is_msi_issue(code) && previous != Some(code)
}

fn is_portable_target(target: &str) -> bool {
    target == crate::config::updater_target_for(std::env::consts::ARCH, crate::config::PackageKind::Portable)
}

fn reject_detected_msi_portable_target(target: &str) -> Result<(), legacy_msi_owner::PortableUpdateRisk> {
    if !is_portable_target(target) {
        return Ok(());
    }
    let executable = std::env::current_exe().map_err(|_| legacy_msi_owner::PortableUpdateRisk::Unavailable)?;
    legacy_msi_owner::reject_detected_msi_for_portable_update(&executable)
}

impl UpdateSnapshot {
    fn publish(&self, app: &AppHandle) {
        let _ = app.emit("update_snapshot", self);
    }

    pub(super) fn publish_preferences(&self, app: &AppHandle, channel_changed: bool) {
        self.publish(app);
        // Legacy tray windows do not understand snapshots.
        if channel_changed {
            let _ = app.emit("update_channel_changed", ());
        } else if !self.installing && self.error.is_none() {
            if let Some(info) = &self.available {
                let _ = app.emit("update_available", info);
            }
        }
    }

    fn publish_failure(&self, app: &AppHandle) {
        self.publish(app);
        if let Some(error) = &self.error {
            if is_msi_issue(error) {
                let _ = app.emit("update_check_blocked", error);
            } else if let Some(info) = &self.available {
                let _ = app.emit("update_install_failed", info);
            } else {
                let _ = app.emit("update_check_failed", error);
            }
        }
    }
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<AvailableUpdate>, String> {
    let Some(offer) = check_and_store_update(&app, &state, false).await? else {
        return Ok(None);
    };
    let info = offer.info.clone();
    if state.settings.lock().await.auto_install_updates {
        let owner = state.inner().clone();
        tauri::async_runtime::spawn(async move {
            let _ = prepare_update(&app, &owner, &offer).await;
        });
    }
    Ok(Some(info))
}

#[tauri::command]
pub fn get_update_snapshot(state: State<'_, Arc<AppState>>) -> UpdateSnapshot {
    state.services.updates.snapshot()
}

// Keep the old IPC commands as projections for pre-snapshot clients.
#[tauri::command]
pub async fn get_available_update(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<AvailableUpdate>, String> {
    Ok(state.services.updates.snapshot().available)
}

#[tauri::command]
pub async fn get_update_error(state: State<'_, Arc<AppState>>) -> Result<Option<String>, String> {
    Ok(state.services.updates.snapshot().error)
}

#[tauri::command]
pub fn get_update_installing(state: State<'_, Arc<AppState>>) -> bool {
    state.services.updates.snapshot().installing
}

pub(crate) fn update_busy(state: &AppState) -> bool {
    state.updates.operation.try_lock().is_err() || state.updates.snapshot().installing
}

#[tauri::command]
pub fn get_update_ready(state: State<'_, Arc<AppState>>) -> bool {
    state.services.updates.snapshot().ready
}

async fn check_and_store_update(
    app: &AppHandle,
    state: &AppState,
    notify_block: bool,
) -> Result<Option<Arc<Offer<Update>>>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let updates = &state.services.updates;
    let _operation = wait_for_update_operation(&updates.operation, UPDATE_OPERATION_WAIT).await?;
    let (include_prereleases, channel) = {
        let settings = state.settings.lock().await;
        (settings.include_prerelease_updates, updates.lock().check_epoch()?)
    };
    let target = crate::config::updater_target();
    let ownership_check = tokio::task::spawn_blocking(move || reject_detected_msi_portable_target(target))
        .await.unwrap_or(Err(legacy_msi_owner::PortableUpdateRisk::Unavailable));
    if let Err(risk) = ownership_check {
        let code = msi_issue_code(risk);
        let (snapshot, notify) = {
            let mut store = updates.lock();
            let notify = should_notify_msi_block(store.error.as_deref(), code, notify_block);
            (store.block(code), notify)
        };
        snapshot.publish_failure(app);
        if notify {
            let language = state.settings.lock().await.language.clone();
            crate::notify::show_update_blocked_notification(app, &language);
        }
        return Err(code.into());
    }
    ensure_target_matches(target, crate::config::updater_target())?;
    let update = tokio::time::timeout(UPDATE_CHECK_TIMEOUT, async {
        let mut builder = app.updater_builder().target(target);
        if include_prereleases {
            let endpoint = crate::update_channel::prerelease_endpoint().await?;
            builder = builder.endpoints(vec![endpoint]).map_err(|error| error.to_string())?;
        } else {
            let endpoint = crate::update_channel::stable_endpoint()?;
            builder = builder.endpoints(vec![endpoint]).map_err(|error| error.to_string())?;
        }
        let updater = builder.build().map_err(|error| error.to_string())?;
        updater.check().await.map_err(|error| error.to_string())
    }).await.unwrap_or_else(|_| Err("Update check timed out; try again".into()));
    let update = match update {
        Ok(update) => update,
        Err(error) => {
            // A periodic offline check must not hide a package that is
            // already available. Manual failures should survive a tray reopen.
            if !notify_block {
                let failed = updates.lock().check_failed(channel, &error);
                if let Some(snapshot) = failed {
                    snapshot.publish(app);
                    let _ = app.emit("update_check_failed", &error);
                }
            }
            return Err(error);
        }
    };
    ensure_target_matches(target, crate::config::updater_target())?;

    let (snapshot, offer, unblocked) = {
        let mut store = updates.lock();
        let same = store.pending.as_ref().zip(update.as_ref())
            .is_some_and(|(old, next)| update_identity(&old.package) == update_identity(next));
        let unblocked = store.error.as_deref().is_some_and(is_msi_issue);
        let result = update.map(|package| {
            let info = AvailableUpdate {
                version: package.version.clone(),
                current_version: package.current_version.clone(),
                notes: package.body.clone(),
            };
            (package, info)
        });
        let snapshot = store.checked(channel, result, same)?;
        (snapshot, store.pending.clone(), unblocked)
    };
    snapshot.publish(app);
    if unblocked {
        let _ = app.emit("update_check_unblocked", ());
    }
    Ok(offer)
}

/// The regular automatic check, plus quick retries after a failed one (for
/// example a launch-time check made before the network is up after sign-in).
pub(crate) const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
const UPDATE_CHECK_RETRY_DELAYS: [Duration; 3] =
    [Duration::from_secs(30), Duration::from_secs(2 * 60), Duration::from_secs(10 * 60)];

/// `failures` counts consecutive failed checks, including this one.
pub(crate) fn next_update_check_delay(checked: bool, failures: usize) -> Duration {
    if checked || failures == 0 {
        return UPDATE_CHECK_INTERVAL;
    }
    UPDATE_CHECK_RETRY_DELAYS.get(failures - 1).copied().unwrap_or(UPDATE_CHECK_INTERVAL)
}

/// One notification per version and state: "available" and later "ready"
/// (downloaded, installs on quit) are announced once each.
pub(crate) fn claim_update_notice(last: &mut Option<String>, version: &str, ready: bool) -> bool {
    let key = format!("{}:{version}", if ready { "ready" } else { "available" });
    if last.as_deref() == Some(key.as_str()) {
        return false;
    }
    *last = Some(key);
    true
}

/// Returns whether the check itself succeeded (finding no update counts).
pub(crate) async fn check_and_notify_auto_update(app: &AppHandle, state: &AppState) -> bool {
    let offer = match check_and_store_update(app, state, true).await {
        Ok(Some(offer)) => offer,
        Ok(None) => return true,
        Err(error) => {
            eprintln!("Automatic update check failed: {error}");
            return false;
        }
    };
    let auto_install = state.settings.lock().await.auto_install_updates;
    if auto_install {
        let _ = prepare_update(app, state, &offer).await;
    }
    let language = state.settings.lock().await.language.clone();
    let (ready, notify) = {
        let mut store = state.services.updates.lock();
        if !store.current(&offer) || store.check_epoch().is_err() {
            return false;
        }
        let ready = store.snapshot().ready;
        (ready, claim_update_notice(&mut store.last_notice, &offer.info.version, ready))
    };
    if notify {
        if !auto_install {
            let _ = app.emit("update_available", &offer.info);
        }
        crate::notify::show_update_notification(app, &language, &offer.info.version, ready);
    }
    true
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    expected_revision: Option<u64>,
) -> Result<(), String> {
    let updates = &state.services.updates;
    let _operation = wait_for_update_operation(&updates.operation, UPDATE_OPERATION_WAIT).await?;
    let (attempt, mut bytes, snapshot) = updates.lock().begin(expected_revision, false)?;
    snapshot.publish(&app);
    let _ = app.emit("update_install_started", ());

    // Both paths claim the exact same checked offer immediately before
    // dispatch. Only a pre-downloaded package may be cached again on failure.
    let result: Result<Option<()>, InstallFailure> = async {
        let package = &attempt.offer.package;
        ensure_current_target(package).map_err(|message| InstallFailure { message, retryable: false })?;
        let payload = match bytes.take() {
            Some(cached) => cached,
            None => {
                let attempt = &attempt;
                let app = &app;
                updates.download(&attempt.offer, None, |tick| async move {
                    let mut downloaded = 0_u64;
                    package.download(|chunk, total| {
                        if chunk > 0 { tick.notify_one(); }
                        downloaded += chunk as u64;
                        let next = updates.lock().progress(attempt, UpdateProgress { downloaded, total });
                        if let Some(next) = next {
                            next.publish(app);
                            let _ = app.emit("update_progress", &next.progress);
                        }
                    }, || {}).await.map_err(|error| error.to_string())
                }).await?
            }
        };
        let Some(permit) = crate::exit::before_manual_install(&app).await else {
            bytes = Some(payload);
            return Ok(None);
        };
        let installer = app.clone();
        let offer = attempt.offer.clone();
        let Some(task) = permit.schedule(|| updates.handoff(&attempt, || {
            tokio::task::spawn_blocking(move || {
                let result = install_verified_bytes(&installer, &offer.package, &payload, false);
                (payload, result)
            })
        })) else { return Ok(None); };
        let (payload, outcome) = task?.await.map_err(|error| error.to_string())?;
        bytes = Some(payload);
        outcome?;
        permit.finish();
        Ok(Some(()))
    }.await;
    if matches!(result, Ok(None)) {
        let cancelled = updates.lock().cancelled(&attempt, bytes);
        if let Some(snapshot) = cancelled {
            snapshot.publish(&app);
        }
        return Ok(());
    }
    if let Err(error) = result {
        let message = error.message.clone();
        let failure = updates.lock().failed(&attempt, bytes, error);
        if let Some(snapshot) = failure {
            snapshot.publish_failure(&app);
        }
        eprintln!("Update installation failed: {message}");
        return Err(message);
    }
    Ok(())
}

struct InstallFailure {
    message: String,
    retryable: bool,
}

impl From<String> for InstallFailure {
    fn from(message: String) -> Self {
        Self { message, retryable: true }
    }
}

fn install_verified_bytes(
    app: &AppHandle,
    update: &tauri_plugin_updater::Update,
    bytes: &[u8],
    exiting: bool,
) -> Result<(), InstallFailure> {
    let incompatible = |message| InstallFailure { message, retryable: false };
    ensure_current_target(update).map_err(incompatible)?;
    reject_detected_msi_portable_target(&update.target).map_err(|risk| InstallFailure {
        message: msi_issue_code(risk).to_string(),
        retryable: risk != legacy_msi_owner::PortableUpdateRisk::DetectedMsi,
    })?;
    ensure_current_target(update).map_err(incompatible)?;
    if !is_portable_target(&update.target) {
        let update = update.clone().restart_after_install(!exiting);
        return update.install(bytes).map_err(|error| InstallFailure::from(error.to_string()));
    }

    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let lock = crate::portable_update::acquire_update_lock(&current_exe)
        .map_err(|error| format!("Could not lock the portable app directory for updating: {error}"))?;
    ensure_no_existing_portable_backup(&current_exe)?;
    let expected_base = portable_update_archive::executable_digest(&current_exe)
        .map_err(|error| format!("Could not fingerprint the current program: {error}"))?;
    let directory = current_exe
        .parent()
        .ok_or_else(|| "Could not locate the portable application directory".to_string())?;
    let staging = directory.join(format!(".quota-maestro-update-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir(&staging).map_err(|error| error.to_string())?;
    if let Err(error) = start_portable_update(bytes, &current_exe, directory, &staging, exiting, expected_base) {
        // Keep the uniquely named staging directory for diagnosis. It may
        // contain a partial archive; never launch it after a staging failure.
        return Err(format!("{error}; update staging was retained for recovery").into());
    }
    drop(lock);
    if !exiting {
        app.exit(0);
    }
    Ok(())
}

fn ensure_no_existing_portable_backup(current_exe: &std::path::Path) -> Result<(), String> {
    match std::fs::symlink_metadata(current_exe.with_extension("exe.previous")) {
        Ok(_) => Err("A previous portable update backup exists; resolve it before updating".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Could not check the portable update backup: {error}")),
    }
}

fn start_portable_update(
    bytes: &[u8],
    current_exe: &std::path::Path,
    directory: &std::path::Path,
    staging: &std::path::Path,
    exiting: bool,
    expected_base: [u8; 32],
) -> Result<(), String> {
    portable_update_archive::stage(bytes, staging)?;
    // The helper stays inside this update's unique staging directory. A fixed
    // shared .next.exe could be replaced by another process before it starts.
    let staged_helper = staging.join(PORTABLE_HELPER);

    let mut command = std::process::Command::new(&staged_helper);
    command
        .arg(std::process::id().to_string())
        .arg(current_exe)
        .arg(staging.join(PORTABLE_APP))
        .arg(directory.join(PORTABLE_HELPER))
        .arg(if exiting { "--no-restart-staged-bound" } else { "--restart-staged-bound" })
        .arg(portable_update_archive::encode_digest(expected_base))
        .args(std::env::args_os().skip(1))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.spawn().map_err(|error| error.to_string())?;
    Ok(())
}

async fn prepare_update(
    app: &AppHandle,
    state: &AppState,
    offer: &Arc<Offer<Update>>,
) -> Result<(), String> {
    let updates = &state.services.updates;
    let _operation = wait_for_update_operation(&updates.operation, UPDATE_OPERATION_WAIT).await?;
    let cache_epoch = {
        let settings = state.settings.lock().await;
        let store = updates.lock();
        if !settings.auto_install_updates || !store.current(offer) || store.snapshot().ready {
            return Ok(());
        }
        store.check_epoch()?;
        store.cache_epoch
    };
    let package = &offer.package;
    ensure_current_target(package)?;
    let result = updates.download(offer, Some(cache_epoch), |tick| async move {
        package.download(|chunk, _| {
            if chunk > 0 { tick.notify_one(); }
        }, || {}).await.map_err(|error| error.to_string())
    }).await;
    ensure_current_target(package)?;
    let next = updates.lock().prepared(offer, cache_epoch, result);
    if let Some(snapshot) = next {
        if let Some(error) = &snapshot.error {
            snapshot.publish_failure(app);
            eprintln!("Automatic update download failed: {error}");
            return Err(error.clone());
        }
        snapshot.publish(app);
        let _ = app.emit("update_ready", &offer.info);
    }
    Ok(())
}

pub(crate) fn install_prepared_update_on_exit(app: &AppHandle, state: &AppState) {
    let updates = &state.services.updates;
    let Ok(_operation) = updates.operation.try_lock() else {
        eprintln!("An update operation is still running; exit-time installation skipped");
        return;
    };
    let Ok(settings) = state.settings.try_lock() else { return; };
    if !settings.auto_install_updates {
        return;
    }
    let Ok((attempt, Some(bytes), snapshot)) = updates.lock().begin(None, true) else {
        return;
    };
    drop(settings);
    snapshot.publish(app);
    let result = updates.handoff(&attempt, || {
        install_verified_bytes(app, &attempt.offer.package, &bytes, true)
    });
    if let Ok(Err(error)) = result {
        eprintln!("Could not install prepared update on exit: {}", error.message);
        let failed = updates.lock().failed(&attempt, Some(bytes), error);
        if let Some(snapshot) = failed {
            snapshot.publish_failure(app);
        }
    }
}

#[cfg(test)]
mod portable_archive_contract_tests {
    #[tokio::test]
    async fn a_busy_update_operation_times_out_and_can_be_checked_after_release() {
        let lock = tokio::sync::Mutex::new(());
        let running = lock.lock().await;
        let result = super::wait_for_update_operation(&lock, std::time::Duration::from_millis(20)).await;
        assert!(result.is_err());
        assert!(lock.try_lock().is_err());
        drop(running);
        assert!(super::wait_for_update_operation(&lock, std::time::Duration::from_secs(1)).await.is_ok());
    }

    #[test]
    fn msi_guard_issues_have_stable_redacted_codes() {
        use legacy_msi_owner::PortableUpdateRisk;
        assert_eq!(super::msi_issue_code(PortableUpdateRisk::DetectedMsi), "update-msi-detected");
        for risk in [PortableUpdateRisk::Unavailable, PortableUpdateRisk::Busy, PortableUpdateRisk::Timeout] {
            assert_eq!(super::msi_issue_code(risk), "update-msi-check-unavailable");
        }
        assert!(super::is_msi_issue("update-msi-detected"));
        assert!(super::is_msi_issue("update-msi-check-unavailable"));
        assert!(!super::is_msi_issue("unrelated error"));
        assert!(super::should_notify_msi_block(None, "update-msi-detected", true));
        assert!(!super::should_notify_msi_block(Some("update-msi-detected"), "update-msi-detected", true));
        assert!(!super::should_notify_msi_block(None, "update-msi-detected", false));
    }

    #[test]
    fn update_cache_requires_the_same_target_url_and_signature() {
        let original = super::UpdateIdentity {
            version: "2.0.0", current_version: "1.0.0", target: "windows-x86_64-msi",
            url: "https://example.invalid/one.msi", signature: "signature-one",
        };
        let different = [
            super::UpdateIdentity { version: "2.0.1", ..original },
            super::UpdateIdentity { current_version: "1.0.1", ..original },
            super::UpdateIdentity { target: "windows-x86_64-portable", ..original },
            super::UpdateIdentity { url: "https://example.invalid/two.msi", ..original },
            super::UpdateIdentity { signature: "signature-two", ..original },
        ];
        assert!(different.iter().all(|candidate| *candidate != original));
        assert!(super::ensure_target_matches("windows-x86_64-msi", "windows-x86_64-msi").is_ok());
        assert!(super::ensure_target_matches("windows-x86_64-msi", "windows-x86_64-portable").is_err());
        assert!(super::ensure_target_matches("windows-aarch64-msi", "windows-x86_64-msi").is_err());
    }

    #[test]
    fn staged_bridge_names_match_application_installers() {
        assert_eq!(portable_update_archive::BRIDGES, [
            crate::claude::install::BRIDGE_EXE,
            crate::antigravity::install::BRIDGE_EXE,
        ]);
    }

    #[test]
    fn preexisting_backup_refuses_a_portable_update() {
        let root = std::env::temp_dir().join(format!("quota-backup-preflight-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&root).unwrap();
        let app = root.join("app.exe");
        assert!(super::ensure_no_existing_portable_backup(&app).is_ok());
        let retained = app.with_extension("exe.previous-12345678901234567890123456789012");
        std::fs::write(&retained, b"retained earlier backup").unwrap();
        assert!(super::ensure_no_existing_portable_backup(&app).is_ok());
        let backup = app.with_extension("exe.previous");
        std::fs::write(&backup, b"retained backup").unwrap();
        assert!(super::ensure_no_existing_portable_backup(&app).is_err());
        assert_eq!(std::fs::read(&backup).unwrap(), b"retained backup");
        std::fs::remove_file(backup).unwrap();
        std::fs::remove_file(retained).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}

