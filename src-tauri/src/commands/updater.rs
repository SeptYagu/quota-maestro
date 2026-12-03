use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use portable_update_archive::{PORTABLE_APP, PORTABLE_HELPER};
use tauri::{AppHandle, Emitter, State};

use super::{AppState, AvailableUpdate, PreparedUpdate, UpdateProgress};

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

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<AvailableUpdate>, String> {
    let found = check_and_store_update(&app, &state, false).await?;
    if found.is_some() && state.settings.lock().await.auto_install_updates {
        let app_for_prepare = app.clone();
        let state_for_prepare = state.inner().clone();
        tauri::async_runtime::spawn(async move {
            let _ = prepare_update(&app_for_prepare, &state_for_prepare).await;
        });
    }
    Ok(found)
}

#[tauri::command]
pub async fn get_available_update(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<AvailableUpdate>, String> {
    Ok(state.available_update.lock().await.clone())
}

#[tauri::command]
pub async fn get_update_error(state: State<'_, Arc<AppState>>) -> Result<Option<String>, String> {
    Ok(state.update_error.lock().await.clone())
}

#[tauri::command]
pub fn get_update_installing(state: State<'_, Arc<AppState>>) -> bool {
    state.update_installing.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn get_update_ready(state: State<'_, Arc<AppState>>) -> bool {
    let Ok(pending) = state.pending_update.try_lock() else { return false; };
    let Ok(error) = state.update_error.try_lock() else { return false; };
    if error.as_deref().is_some_and(is_msi_issue) { return false; }
    state.prepared_update.lock().is_ok_and(|prepared| {
        prepared.as_ref().zip(pending.as_ref())
            .is_some_and(|(package, checked)| update_identity(&package.update) == update_identity(checked))
    })
}

pub(crate) async fn check_and_store_update(
    app: &AppHandle,
    state: &AppState,
    notify_block: bool,
) -> Result<Option<AvailableUpdate>, String> {
    use tauri_plugin_updater::UpdaterExt;

    // A check may clear a safety warning only after any earlier preparation or
    // installation attempt has finished. Exit-time installs use try_lock and
    // skip rather than racing a check or blocking shutdown.
    let _operation = wait_for_update_operation(&state.update_operation, UPDATE_OPERATION_WAIT).await?;
    let include_prereleases = state.settings.lock().await.include_prerelease_updates;
    let target = crate::config::updater_target();
    let ownership_check = tauri::async_runtime::spawn_blocking(move || reject_detected_msi_portable_target(target))
        .await.unwrap_or(Err(legacy_msi_owner::PortableUpdateRisk::Unavailable));
    if let Err(risk) = ownership_check {
        let code = msi_issue_code(risk);
        let mut pending = state.pending_update.lock().await;
        *pending = None;
        if let Ok(mut prepared) = state.prepared_update.lock() { *prepared = None; }
        drop(pending);
        *state.available_update.lock().await = None;
        let previous = state.update_error.lock().await.replace(code.into());
        let _ = app.emit("update_check_blocked", code);
        if should_notify_msi_block(previous.as_deref(), code, notify_block) {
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
    }).await.map_err(|_| "Update check timed out; try again".to_string())??;
    ensure_target_matches(target, crate::config::updater_target())?;
    let info = update.as_ref().map(|update| AvailableUpdate {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
        notes: update.body.clone(),
    });
    // Do not publish a result fetched for a channel that was changed while
    // the network request was in flight. Keep this setting stable while the
    // pending and visible state is replaced.
    let settings = state.settings.lock().await;
    if settings.include_prerelease_updates != include_prereleases {
        return Err("The update channel changed during checking; check again".into());
    }
    let mut pending = state.pending_update.lock().await;
    if let Ok(mut prepared) = state.prepared_update.lock() {
        if prepared.as_ref().zip(update.as_ref())
            .is_none_or(|(package, next)| update_identity(&package.update) != update_identity(next))
        {
            *prepared = None;
        }
    }
    *pending = update;
    *state.available_update.lock().await = info.clone();
    let previous_error = state.update_error.lock().await.take();
    if previous_error.as_deref().is_some_and(is_msi_issue) {
        let _ = app.emit("update_check_unblocked", ());
    }
    Ok(info)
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
    let update = match check_and_store_update(app, state, true).await {
        Ok(Some(update)) => update,
        Ok(None) => return true,
        Err(error) => {
            eprintln!("Automatic update check failed: {error}");
            return false;
        }
    };
    let auto_install = state.settings.lock().await.auto_install_updates;
    // Automatic installation downloads now and installs on quit; the
    // notification then says so instead of the download staying silent.
    let ready = if auto_install && prepare_update(app, state).await.is_ok() {
        let pending = state.pending_update.lock().await;
        state.prepared_update.lock().is_ok_and(|prepared| {
            prepared.as_ref().zip(pending.as_ref()).is_some_and(|(package, checked)| {
                checked.version == update.version && update_identity(&package.update) == update_identity(checked)
            })
        })
    } else {
        false
    };
    // A newer check may have blocked or replaced the pending package while
    // this task prepared it. Keep the check result stable through the event;
    // otherwise a stale availability event can hide a later safety warning.
    let language = state.settings.lock().await.language.clone();
    let pending = state.pending_update.lock().await;
    if pending.as_ref().is_none_or(|checked| checked.version != update.version) {
        return false;
    }
    if state.update_error.lock().await.as_deref().is_some_and(is_msi_issue) {
        return false;
    }
    let should_notify = claim_update_notice(&mut *state.last_auto_notified_version.lock().await, &update.version, ready);
    if should_notify {
        if !auto_install {
            let _ = app.emit("update_available", &update);
        }
        crate::notify::show_update_notification(app, &language, &update.version, ready);
    }
    drop(pending);
    true
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    attempt_install_update(&app, state.inner()).await
}

async fn attempt_install_update(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _operation = wait_for_update_operation(&state.update_operation, UPDATE_OPERATION_WAIT).await?;
    if state.update_installing.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Ok(());
    }
    {
        let mut error = state.update_error.lock().await;
        if let Some(issue) = error.as_ref().filter(|code| is_msi_issue(code)).cloned() {
            state.update_installing.store(false, Ordering::SeqCst);
            return Err(issue);
        }
        *error = None;
    }
    let _ = app.emit("update_install_started", ());
    let result = install_pending_update(app, state).await;
    state.update_installing.store(false, Ordering::SeqCst);
    if let Err(error) = result {
        let pending = state.pending_update.lock().await;
        if pending.is_none() && !is_msi_issue(&error) {
            return Err(error);
        }
        let mut stored = state.update_error.lock().await;
        let effective = stored.as_ref().filter(|code| is_msi_issue(code)).cloned().unwrap_or(error);
        *stored = Some(effective.clone());
        drop(stored);
        if is_msi_issue(&effective) {
            let _ = app.emit("update_check_blocked", &effective);
        } else if let Some(update) = state.available_update.lock().await.clone() {
            let _ = app.emit("update_install_failed", update);
        }
        eprintln!("Update installation failed: {effective}");
        return Err(effective);
    }
    Ok(())
}

async fn install_pending_update(app: &AppHandle, state: &AppState) -> Result<(), String> {
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    let update = {
        let pending = state.pending_update.lock().await;
        let update = pending.as_ref().ok_or("No checked update is available")?;
        let mut prepared = state.prepared_update.lock().map_err(|error| error.to_string())?;
        if let Some(package) = prepared.as_ref() {
            if update_identity(&package.update) == update_identity(update) {
                install_verified_bytes(app, state, update, &package.bytes, false)?;
                *prepared = None;
                return Ok(());
            }
            *prepared = None;
        }
        update.clone()
    };
    ensure_current_target(&update)?;

    let progress_app = app.clone();
    let mut downloaded = 0_u64;
    let bytes = update
        .download(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ = progress_app.emit(
                    "update_progress",
                    UpdateProgress { downloaded, total },
                );
            },
            || {},
        )
        .await
        .map_err(|error| error.to_string())?;

    let pending = state.pending_update.lock().await;
    if pending.as_ref().is_none_or(|current| update_identity(current) != update_identity(&update)) {
        return Err("The checked update changed during download; check again".into());
    }
    install_verified_bytes(app, state, &update, &bytes, false)
}

fn install_verified_bytes(
    app: &AppHandle,
    state: &AppState,
    update: &tauri_plugin_updater::Update,
    bytes: &[u8],
    exiting: bool,
) -> Result<(), String> {
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    ensure_current_target(update)?;
    reject_detected_msi_portable_target(&update.target).map_err(|risk| msi_issue_code(risk).to_string())?;
    ensure_current_target(update)?;
    if !is_portable_target(&update.target) {
        let update = update.clone().restart_after_install(!exiting);
        return update.install(bytes).map_err(|error| error.to_string());
    }

    let current_exe = std::env::current_exe().map_err(|error| error.to_string())?;
    ensure_no_existing_portable_backup(&current_exe)?;
    let expected_base = portable_update_archive::executable_digest(&current_exe)
        .map_err(|error| format!("Could not fingerprint the current program: {error}"))?;
    let directory = current_exe
        .parent()
        .ok_or_else(|| "Could not locate the portable application directory".to_string())?;
    let staging = directory.join(format!(".quota-maestro-update-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir(&staging).map_err(|error| error.to_string())?;
    if let Err(error) = start_portable_update(bytes, &current_exe, directory, &staging, exiting, expected_base, &state.config_manager) {
        // Keep the uniquely named staging directory for diagnosis. It may
        // contain a partial archive; never launch it after a staging failure.
        return Err(format!("{error}; update staging was retained for recovery"));
    }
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
    config: &crate::config::ConfigManager,
) -> Result<(), String> {
    config.check_root_for_write().map_err(|error| error.to_string())?;
    portable_update_archive::stage(bytes, staging)?;
    config.check_root_for_write().map_err(|error| error.to_string())?;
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

async fn prepare_update(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _operation = wait_for_update_operation(&state.update_operation, UPDATE_OPERATION_WAIT).await?;
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    if !state.settings.lock().await.auto_install_updates {
        return Ok(());
    }
    let update = state.pending_update.lock().await.as_ref().cloned()
        .ok_or_else(|| "No checked update is available".to_string())?;
    ensure_current_target(&update)?;
    if state.prepared_update.lock().map_err(|error| error.to_string())?
        .as_ref().is_some_and(|package| update_identity(&package.update) == update_identity(&update))
    {
        return Ok(());
    }
    let bytes = match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => bytes,
        Err(error) => {
            let pending = state.pending_update.lock().await;
            if pending.as_ref().is_some_and(|current| update_identity(current) == update_identity(&update)) {
                let mut stored = state.update_error.lock().await;
                if !stored.as_deref().is_some_and(is_msi_issue) {
                    *stored = Some(error.to_string());
                    drop(stored);
                    if let Some(info) = state.available_update.lock().await.clone() {
                        let _ = app.emit("update_install_failed", info);
                    }
                }
            }
            eprintln!("Automatic update download failed: {error}");
            return Err(error.to_string());
        }
    };
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    let settings = state.settings.lock().await;
    if !settings.auto_install_updates {
        return Ok(());
    }
    let pending = state.pending_update.lock().await;
    if pending.as_ref().is_none_or(|current| update_identity(current) != update_identity(&update)) {
        return Ok(());
    }
    ensure_current_target(&update)?;
    let mut stored = state.update_error.lock().await;
    if let Some(issue) = stored.as_ref().filter(|code| is_msi_issue(code)).cloned() {
        return Err(issue);
    }
    *state.prepared_update.lock().map_err(|error| error.to_string())? = Some(PreparedUpdate { update, bytes });
    *stored = None;
    drop(stored);
    if let Some(info) = state.available_update.lock().await.clone() {
        let _ = app.emit("update_ready", info);
    }
    drop(pending);
    Ok(())
}

pub(crate) fn install_prepared_update_on_exit(app: &AppHandle, state: &AppState) {
    let Ok(_operation) = state.update_operation.try_lock() else {
        eprintln!("An update operation is still running; exit-time installation skipped");
        return;
    };
    let Ok(settings) = state.settings.try_lock() else { return; };
    if !settings.auto_install_updates {
        return;
    }
    let Ok(pending) = state.pending_update.try_lock() else { return; };
    if state.update_error.try_lock().map_or(true, |error| error.as_deref().is_some_and(is_msi_issue)) {
        return;
    }
    if let Ok(mut prepared) = state.prepared_update.lock() {
        if prepared.is_none() {
            return;
        }
        if let Err(error) = state.config_manager.check_root_for_write() {
            eprintln!("Could not install prepared update on exit: {error}");
            return;
        }
        if prepared.as_ref().zip(pending.as_ref())
            .is_none_or(|(package, checked)| update_identity(&package.update) != update_identity(checked))
        {
            eprintln!("The prepared update no longer matches the checked update; installation skipped");
            return;
        }
        if let Some(package) = prepared.take() {
            if let Err(error) = install_verified_bytes(app, state, &package.update, &package.bytes, true) {
                eprintln!("Could not install prepared update on exit: {error}");
            }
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
    fn conflict_stops_portable_staging_and_stays_latched() {
        let root = std::env::temp_dir().join(format!("quota-update-conflict-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&root).unwrap();
        let legacy = root.join("codex-usage-overlay");
        let target = root.join("QuotaMaestro");
        let staging = root.join("stage");
        std::fs::create_dir(&legacy).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::create_dir(&staging).unwrap();
        let app = root.join("app.exe");
        std::fs::write(&app, b"existing app").unwrap();
        let config = crate::config::ConfigManager::with_runtime_dir(legacy.clone());
        assert!(super::start_portable_update(b"invalid archive", &app, &root, &staging, false, [0; 32], &config).unwrap_err().contains("Data location requires recovery"));
        std::fs::remove_dir(&target).unwrap();
        assert!(super::start_portable_update(b"invalid archive", &app, &root, &staging, false, [0; 32], &config).unwrap_err().contains("Data location requires recovery"));
        assert_eq!(std::fs::read(&app).unwrap(), b"existing app");
        assert_eq!(std::fs::read_dir(&staging).unwrap().count(), 0);
        std::fs::remove_file(app).unwrap();
        std::fs::remove_dir(staging).unwrap();
        std::fs::remove_dir(legacy).unwrap();
        std::fs::remove_dir(root).unwrap();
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

