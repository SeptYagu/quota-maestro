use std::sync::Arc;

use tauri::{AppHandle, Emitter, State};

use super::AppState;
use crate::codex::reader::unix_now;
use crate::history::{query, valid_series, Store, RETENTION_SECS};

/// Shortest range the History window asks for.
const MIN_RANGE_SECS: i64 = 60 * 60;

// Only the revision is a synchronous, in-memory read. File access stays
// on the async runtime, off the main thread driving all windows.

#[tauri::command]
pub fn get_usage_history_revision(state: State<'_, Arc<AppState>>) -> u64 {
    state.history.revision()
}

// Any store access can trigger retention cleanup. Publish after releasing
// the store lock, including when only some of the requested files were removed.
pub(super) fn track_history_changes<T>(app: Option<&AppHandle>, store: &Store, run: impl FnOnce() -> T) -> T {
    let before = store.revision();
    let result = run();
    let revision = store.revision();
    if revision != before {
        if let Some(app) = app {
            let _ = app.emit("usage_history_changed", revision);
        }
    }
    result
}

fn list_series(store: &Store, now: i64) -> Result<Vec<query::SeriesInfo>, String> {
    let (names, incomplete) = match store.series() {
        Ok(names) => (names, false),
        Err(error) => {
            let cached = store.cached_series();
            if cached.is_empty() { return Err(format!("Could not list usage history: {error}")); }
            (cached.into_iter().collect(), true)
        }
    };
    Ok(names.into_iter().filter_map(|series| {
        let mut info = store.series_info(&series, now)?;
        info.partial |= incomplete;
        (info.records > 0 || info.partial).then_some(info)
    }).collect())
}

#[tauri::command]
pub async fn get_usage_history_series(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    retry: Option<bool>,
) -> Result<Vec<query::SeriesInfo>, String> {
    track_history_changes(Some(&app), &state.history, || {
        if retry == Some(true) { state.history.retry_damaged(); }
        list_series(&state.history, unix_now())
    })
}

pub(crate) fn maintain_usage_history(app: &AppHandle, state: &Arc<AppState>) {
    if !state.history.maintenance_due(unix_now()) { return; }
    // Coalesce wakeups while the blocking pool is busy. Leave a concurrent
    // retention change to the settings transaction and try again next tick.
    static PENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(permit) = PENDING.try_lock() else { return };
    let owner = state.clone();
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let Ok(_patch) = owner.settings_patch.try_lock() else { return };
        track_history_changes(Some(&app), &owner.history, || owner.history.maintain(unix_now()));
    });
}

#[tauri::command]
pub async fn get_usage_history(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    series: String,
    range_seconds: i64,
) -> Result<query::HistoryView, String> {
    if !valid_series(&series) {
        return Err("Unknown usage history series".into());
    }
    let now = unix_now();
    let range = range_seconds.clamp(MIN_RANGE_SECS, RETENTION_SECS);
    let read = track_history_changes(Some(&app), &state.history, || state.history.read(&series, now));
    let mut view = query::view(&series, read.rows, now - range, now, now, &chrono::Local)
        .ok_or_else(|| "Unknown usage history series".to_string())?;
    view.partial = read.partial;
    Ok(view)
}

#[tauri::command]
pub async fn clear_usage_history(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<usize, String> {
    track_history_changes(Some(&app), &state.history, || state.history.clear())
        .map_err(|error| format!("Could not clear usage history: {error}"))
}

/// Never replay an old retention selection or write settings on a cleanup retry.
#[tauri::command]
pub async fn retry_history_cleanup(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    retry_cleanup(Some(&app), state.inner()).await
}

pub(super) async fn retry_cleanup(app: Option<&AppHandle>, state: &Arc<AppState>) -> Result<(), String> {
    let _patch = state.settings_patch.lock().await;
    let retention = state.settings.lock().await.history_retention;
    track_history_changes(app, &state.history, || state.history.set_retention(retention, unix_now()))
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn preview_usage_history_retention(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    retention: crate::config::HistoryRetention,
) -> Result<crate::history::store::StorageInfo, String> {
    // Only one disk scan at a time, even when a selector change overlaps
    // the initial preview. Avoid filling the blocking pool with queued scans.
    static SCAN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let permit = tokio::time::timeout(std::time::Duration::from_secs(15), SCAN.lock())
        .await.map_err(|_| "History preview is busy".to_string())?;
    let owner = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        track_history_changes(Some(&app), &owner.history, || owner.history.storage_info(retention, unix_now()))
            .map_err(|error| format!("Could not inspect usage history: {error}"))
    }).await.map_err(|error| format!("History preview task failed: {error}"))?
}

/// Async, so it never runs on the main thread; the window itself is built on
/// a worker thread by `tray::open_history_window`.
#[tauri::command]
pub async fn open_history_window(app: AppHandle) -> Result<(), String> {
    crate::tray::open_history_window(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn list_distinguishes_empty_directory_errors_and_an_inaccessible_month() {
        let dir = std::env::temp_dir().join(format!("quota-history-list-{}", uuid::Uuid::new_v4()));
        let now = 1_794_700_800;
        let store = Store::new(dir.clone());
        assert!(list_series(&store, now).unwrap().is_empty());
        fs::write(&dir, "blocked").unwrap();
        assert!(list_series(&store, now).is_err());
        fs::remove_file(&dir).unwrap();
        fs::create_dir(&dir).unwrap();
        let month = dir.join("codex-2026-11.jsonl");
        fs::create_dir(&month).unwrap();
        let pending = list_series(&store, now).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].partial && pending[0].records == 0);
        fs::remove_dir(&month).unwrap();
        fs::write(&month, r#"{"t":1794700800,"fh":{"u":5}}"#).unwrap();
        let recovered = list_series(&store, now).unwrap();
        assert!(!recovered[0].partial && recovered[0].records == 1);
        fs::remove_file(month).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
