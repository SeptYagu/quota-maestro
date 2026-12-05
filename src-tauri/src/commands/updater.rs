use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use portable_update_archive::{PORTABLE_APP, PORTABLE_HELPER};
use legacy_msi_owner::PortableUpdateRisk;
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

fn reject_detected_msi_portable_target(target: &str) -> Result<(), PortableUpdateRisk> {
    if target != crate::config::updater_target_for(std::env::consts::ARCH, crate::config::PackageKind::Portable) {
        return Ok(());
    }
    let executable = std::env::current_exe().map_err(|_| PortableUpdateRisk::Unavailable)?;
    legacy_msi_owner::reject_detected_msi_for_portable_update(&executable)
}

#[tauri::command]
pub async fn check_for_updates(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<Option<AvailableUpdate>, String> {
    let found = check_and_store_update(&app, &state).await?;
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
    state.prepared_update.lock().is_ok_and(|prepared| {
        prepared.as_ref().zip(pending.as_ref())
            .is_some_and(|(package, checked)| update_identity(&package.update) == update_identity(checked))
    })
}

pub(crate) async fn check_and_store_update(
    app: &AppHandle,
    state: &AppState,
) -> Result<Option<AvailableUpdate>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let _check_guard = state.update_check.lock().await;
    let include_prereleases = state.settings.lock().await.include_prerelease_updates;
    let target = crate::config::updater_target();
    let ownership = tokio::task::spawn_blocking(move || reject_detected_msi_portable_target(target))
        .await.map_err(|_| "Could not complete MSI ownership checking".to_string())?;
    if let Err(error) = ownership {
        let message = error.to_string();
        *state.update_error.lock().await = Some(message.clone());
        if error == PortableUpdateRisk::DetectedMsi {
            let _install_guard = state.update_install.lock().await;
            *state.pending_update.lock().await = None;
            if let Ok(mut prepared) = state.prepared_update.lock() {
                *prepared = None;
            }
            *state.available_update.lock().await = None;
        }
        let _ = app.emit("update_check_failed", &message);
        return Err(message);
    }
    ensure_target_matches(target, crate::config::updater_target())?;
    let mut builder = app.updater_builder().target(target);
    if include_prereleases {
        let endpoint = crate::update_channel::prerelease_endpoint().await?;
        builder = builder.endpoints(vec![endpoint]).map_err(|error| error.to_string())?;
    }
    let updater = builder.build().map_err(|error| error.to_string())?;
    let update = updater.check().await.map_err(|error| error.to_string())?;
    let info = update.as_ref().map(|update| AvailableUpdate {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
        notes: update.body.clone(),
    });
    // Serialize replacing the checked package with an install that has
    // already validated its identity and moved blocking work off-thread.
    let _install_guard = state.update_install.lock().await;
    let mut pending = state.pending_update.lock().await;
    if let Ok(mut prepared) = state.prepared_update.lock() {
        if prepared.as_ref().zip(update.as_ref())
            .is_none_or(|(package, next)| update_identity(&package.update) != update_identity(next))
        {
            *prepared = None;
        }
    }
    *pending = update;
    drop(pending);
    *state.available_update.lock().await = info.clone();
    *state.update_error.lock().await = None;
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
    let update = match check_and_store_update(app, state).await {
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
    let mut ready = false;
    if auto_install {
        match prepare_update(app, state).await {
            Ok(()) => {
                let pending = state.pending_update.lock().await;
                ready = state.prepared_update.lock().is_ok_and(|prepared| {
                    prepared.as_ref().zip(pending.as_ref()).is_some_and(|(package, checked)| {
                        checked.version == update.version && update_identity(&package.update) == update_identity(checked)
                    })
                });
            }
            Err(error) => {
                // `prepare_update` already recorded `update_error` and emitted
                // `update_install_failed` on download failure; only emit
                // `update_check_failed` if no available update remains.
                *state.update_error.lock().await = Some(error.clone());
                if state.available_update.lock().await.is_none() {
                    let _ = app.emit("update_check_failed", &error);
                }
            }
        }
    }
    let should_notify = claim_update_notice(&mut *state.last_auto_notified_version.lock().await, &update.version, ready);
    if should_notify {
        if !auto_install {
            let _ = app.emit("update_available", &update);
        }
        let language = state.settings.lock().await.language.clone();
        crate::notify::show_update_notification(app, &language, &update.version, ready);
    }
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
    if state.update_installing.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Ok(());
    }
    *state.update_error.lock().await = None;
    let _ = app.emit("update_install_started", ());
    let result = install_pending_update(app, state).await;
    state.update_installing.store(false, Ordering::SeqCst);
    if let Err(error) = &result {
        *state.update_error.lock().await = Some(error.clone());
        if let Some(update) = state.available_update.lock().await.clone() {
            let _ = app.emit("update_install_failed", update);
        } else {
            let _ = app.emit("update_check_failed", error);
        }
        eprintln!("Update installation failed: {error}");
    }
    result
}

async fn install_pending_update(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _install_guard = state.update_install.lock().await;
    let prepared = state.prepared_update.lock().map_err(|error| error.to_string())?.take();
    if let Some(package) = prepared {
        verify_pending(state, &package.update).await?;
        let app = app.clone();
        let (package, result) = tokio::task::spawn_blocking(move || {
            let result = install_verified_bytes(&app, &package.update, &package.bytes, false);
            (package, result)
        }).await.map_err(|error| error.to_string())?;
        if let Err(error) = result {
            if error.retryable {
                let pending = state.pending_update.lock().await;
                if pending.as_ref().is_some_and(|current| update_identity(current) == update_identity(&package.update)) {
                    *state.prepared_update.lock().map_err(|error| error.to_string())? = Some(package);
                }
            } else {
                *state.pending_update.lock().await = None;
                *state.available_update.lock().await = None;
            }
            return Err(error.message);
        }
        return Ok(());
    }

    let update = state.pending_update.lock().await.as_ref().cloned()
        .ok_or_else(|| "No pending update available".to_string())?;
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

    verify_pending(state, &update).await?;
    let app = app.clone();
    match tokio::task::spawn_blocking(move || install_verified_bytes(&app, &update, &bytes, false))
        .await.map_err(|error| error.to_string())?
    {
        Ok(()) => Ok(()),
        Err(error) => {
            if !error.retryable {
                *state.pending_update.lock().await = None;
                if let Ok(mut prepared) = state.prepared_update.lock() {
                    *prepared = None;
                }
                *state.available_update.lock().await = None;
            }
            Err(error.message)
        }
    }
}

async fn verify_pending(state: &AppState, update: &tauri_plugin_updater::Update) -> Result<(), String> {
    let pending = state.pending_update.lock().await;
    if pending.as_ref().is_none_or(|current| update_identity(current) != update_identity(update)) {
        return Err("The checked update changed; check again before installing".into());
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
    reject_detected_msi_portable_target(&update.target).map_err(|error| InstallFailure {
        message: error.to_string(),
        retryable: error != PortableUpdateRisk::DetectedMsi,
    })?;
    ensure_current_target(update).map_err(incompatible)?;
    if crate::config::is_installed_environment() {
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

async fn prepare_update(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _install_guard = state.update_install.lock().await;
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
            *state.update_error.lock().await = Some(error.to_string());
            if let Some(info) = state.available_update.lock().await.clone() {
                let _ = app.emit("update_install_failed", info);
            }
            eprintln!("Automatic update download failed: {error}");
            return Err(error.to_string());
        }
    };
    if !state.settings.lock().await.auto_install_updates {
        return Ok(());
    }
    let pending = state.pending_update.lock().await;
    if pending.as_ref().is_none_or(|current| update_identity(current) != update_identity(&update)) {
        return Ok(());
    }
    ensure_current_target(&update)?;
    *state.prepared_update.lock().map_err(|error| error.to_string())? = Some(PreparedUpdate { update, bytes });
    drop(pending);
    *state.update_error.lock().await = None;
    if let Some(info) = state.available_update.lock().await.clone() {
        let _ = app.emit("update_ready", info);
    }
    Ok(())
}

pub(crate) fn install_prepared_update_on_exit(app: &AppHandle, state: &AppState) {
    let package = {
        let Ok(pending) = state.pending_update.try_lock() else { return; };
        let Ok(mut prepared) = state.prepared_update.lock() else { return; };
        if prepared.as_ref().zip(pending.as_ref())
            .is_none_or(|(package, checked)| update_identity(&package.update) != update_identity(checked))
        {
            return;
        }
        prepared.take()
    };
    if let Some(package) = package {
        if let Err(error) = install_verified_bytes(app, &package.update, &package.bytes, true) {
            eprintln!("Could not install prepared update on exit: {}", error.message);
        }
    }
}

#[cfg(test)]
mod portable_archive_contract_tests {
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

