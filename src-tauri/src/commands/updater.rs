use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use portable_update_archive::{PORTABLE_APP, PORTABLE_HELPER};
use tauri::{AppHandle, Emitter, State};

use super::{AppState, AvailableUpdate, PreparedUpdate, UpdateProgress};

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
    state.prepared_update.lock().is_ok_and(|prepared| prepared.is_some())
}

pub(crate) async fn check_and_store_update(
    app: &AppHandle,
    state: &AppState,
) -> Result<Option<AvailableUpdate>, String> {
    use tauri_plugin_updater::UpdaterExt;

    let _check_guard = state.update_check.lock().await;
    let include_prereleases = state.settings.lock().await.include_prerelease_updates;
    let mut builder = app.updater_builder().target(crate::config::updater_target());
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
    *state.pending_update.lock().await = update;
    *state.available_update.lock().await = info.clone();
    *state.update_error.lock().await = None;
    if let Ok(mut prepared) = state.prepared_update.lock() {
        if prepared.as_ref().map(|package| package.update.version.as_str())
            != info.as_ref().map(|available| available.version.as_str())
        {
            *prepared = None;
        }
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
    let ready = auto_install
        && prepare_update(app, state).await.is_ok()
        && state.prepared_update.lock().is_ok_and(|prepared| {
            prepared.as_ref().is_some_and(|package| package.update.version == update.version)
        });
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
        }
        eprintln!("Update installation failed: {error}");
    }
    result
}

async fn install_pending_update(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let _install_guard = state.update_install.lock().await;
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    let prepared = state.prepared_update.lock().map_err(|error| error.to_string())?.take();
    if let Some(package) = prepared {
        let result = install_verified_bytes(app, state, &package.update, &package.bytes, false);
        if result.is_err() {
            *state.prepared_update.lock().map_err(|error| error.to_string())? = Some(package);
        }
        return result;
    }
    let update = state
        .pending_update
        .lock()
        .await
        .as_ref()
        .cloned()
        .ok_or_else(|| "No checked update is available".to_string())?;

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
    if crate::config::is_installed_environment() {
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
    let _install_guard = state.update_install.lock().await;
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    if !state.settings.lock().await.auto_install_updates {
        return Ok(());
    }
    let update = state.pending_update.lock().await.as_ref().cloned()
        .ok_or_else(|| "No checked update is available".to_string())?;
    if state.prepared_update.lock().map_err(|error| error.to_string())?
        .as_ref().is_some_and(|package| package.update.version == update.version)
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
    state.config_manager.check_root_for_write().map_err(|error| error.to_string())?;
    if !state.settings.lock().await.auto_install_updates
        || state.pending_update.lock().await.as_ref().is_none_or(|pending| pending.version != update.version)
    {
        return Ok(());
    }
    *state.prepared_update.lock().map_err(|error| error.to_string())? = Some(PreparedUpdate { update, bytes });
    *state.update_error.lock().await = None;
    if let Some(info) = state.available_update.lock().await.clone() {
        let _ = app.emit("update_ready", info);
    }
    Ok(())
}

pub(crate) fn install_prepared_update_on_exit(app: &AppHandle, state: &AppState) {
    if let Ok(mut prepared) = state.prepared_update.lock() {
        if prepared.is_none() {
            return;
        }
        if let Err(error) = state.config_manager.check_root_for_write() {
            eprintln!("Could not install prepared update on exit: {error}");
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

