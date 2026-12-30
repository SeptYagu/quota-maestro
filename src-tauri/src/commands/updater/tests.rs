use super::*;
use std::cell::Cell;

fn checked(updates: &UpdateService<&'static str>, package: &'static str, ready: bool) {
    let mut state = updates.lock();
    let epoch = state.channel;
    let info = AvailableUpdate { version: "2.0.0".into(), current_version: "1.0.0".into(), notes: None };
    state.checked(epoch, Some((package, info)), false).unwrap();
    if ready {
        let offer = state.pending.clone().unwrap();
        let cache = state.cache_epoch;
        state.prepared(&offer, cache, Ok(vec![1, 2])).unwrap();
    }
}

#[test]
fn channel_change_and_install_handoff_have_one_winner_for_both_download_paths() {
    for prepared in [true, false] {
        for change_first in [true, false] {
            let updates = UpdateService::default();
            checked(&updates, "preview-msi", prepared);
            let (attempt, bytes, _) = updates.lock().begin(None, false).unwrap();
            assert_eq!(bytes.is_some(), prepared);
            let installed = Cell::new(0);
            let changed = Cell::new(false);
            let switch = || updates.save_preferences(true, false, || {
                changed.set(true);
                Ok(())
            });

            if change_first {
                switch().unwrap();
            }
            let result = updates.handoff(&attempt, || {
                assert_eq!(attempt.offer.package, "preview-msi");
                installed.set(installed.get() + 1);
                // The fake installer runs outside the update lock.
                assert!(switch().unwrap_err().contains("installation"));
                assert!(updates.lock().begin(None, true).is_err());
            });
            assert_eq!(result.is_ok(), !change_first);
            assert_eq!(changed.get(), change_first);
            assert_eq!(installed.get(), if change_first { 0 } else { 1 });
            assert!(updates.handoff(&attempt, || panic!("duplicate handoff")).is_err());
            assert_eq!(updates.snapshot().available.is_none(), change_first);
            assert_eq!(updates.snapshot().installing, !change_first);
        }
    }
}

#[test]
fn disabled_auto_install_invalidates_ready_clicks_downloads_and_exit_installs() {
    let updates = UpdateService::default();
    checked(&updates, "package", true);
    let ready = updates.snapshot();
    assert!(ready.ready);
    let (offer, cache) = {
        let state = updates.lock();
        (state.pending.clone().unwrap(), state.cache_epoch)
    };
    let cleared = updates.save_preferences(false, true, || Ok(())).unwrap().unwrap();
    assert!(cleared.revision > ready.revision && !cleared.ready && cleared.available.is_some());
    assert!(updates.lock().begin(Some(ready.revision), false).is_err());
    assert!(updates.lock().begin(None, true).is_err());
    assert!(updates.lock().prepared(&offer, cache, Ok(vec![42])).is_none());
    assert!(updates.lock().prepared(&offer, cache, Err("offline".into())).is_none());
    assert!(!updates.snapshot().ready);
    let epoch = updates.lock().channel;
    let empty = updates.lock().checked(epoch, None, false).unwrap();
    assert!(empty.checked && empty.available.is_none() && !empty.ready);
}

#[test]
fn stale_installer_failure_or_check_cannot_clear_a_new_offer_even_after_switching_back() {
    let updates = UpdateService::default();
    checked(&updates, "old", true);
    let epoch = updates.lock().channel;
    let (attempt, bytes, _) = updates.lock().begin(None, false).unwrap();
    for _ in 0..2 {
        updates.save_preferences(true, false, || Ok(())).unwrap();
    }
    checked(&updates, "new", true);
    let mut state = updates.lock();
    assert!(state.checked(epoch, None, false).is_err());
    assert!(state.failed(&attempt, bytes, InstallFailure { message: "late".into(), retryable: false }).is_none());
    assert_eq!(state.pending.as_ref().unwrap().package, "new");
    assert!(state.snapshot().ready);
    assert!(state.snapshot().error.is_none());
}

#[test]
fn check_failures_do_not_override_ownership_or_a_new_channel() {
    let updates = UpdateService::default();
    checked(&updates, "offer", false);
    let epoch = updates.lock().channel;
    let failed = updates.lock().check_failed(epoch, "offline").unwrap();
    assert!(!failed.checked);
    assert_eq!(failed.error.as_deref(), Some("offline"));
    updates.save_preferences(true, false, || Ok(())).unwrap();
    assert!(updates.lock().check_failed(epoch, "late").is_none());
    let mut state = updates.lock();
    let channel = state.channel;
    state.block(MSI_DETECTED);
    assert!(state.check_failed(channel, "offline").is_none());
    assert_eq!(state.snapshot().error.as_deref(), Some(MSI_DETECTED));
}

#[test]
fn retryable_exit_failure_preserves_only_the_same_prepared_package() {
    let updates = UpdateService::default();
    checked(&updates, "package", true);
    assert!(updates.save_preferences(true, false, || Err("disk".into())).is_err());
    assert!(updates.snapshot().ready);
    let (attempt, bytes, _) = updates.lock().begin(None, true).unwrap();
    updates.handoff(&attempt, || {
        assert!(updates.lock().begin(None, false).is_err());
    }).unwrap();
    let failed = updates.lock().failed(&attempt, bytes, InstallFailure::from("busy".to_string())).unwrap();
    assert!(failed.ready && !failed.installing);
    assert_eq!(failed.error.as_deref(), Some("busy"));
    assert!(updates.save_preferences(true, false, || Ok(())).is_ok());
}

#[tokio::test]
async fn changing_update_channel_does_not_wait_for_network_check_or_clear_msi_warning() {
    use crate::commands::apply_settings_patch;
    use crate::config::{ConfigManager, OverlaySettings};
    struct NoWindow;
    impl crate::tray::TrayPresentationSink for NoWindow {
        fn present(&self, _: crate::tray::TrayPresentation) {}
        fn app_handle(&self) -> Option<&AppHandle> { None }
    }
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let dir = temp.join(format!("quota-channel-change-{}", uuid::Uuid::new_v4()));
    let state = Arc::new(AppState::new(ConfigManager::with_runtime_dir(dir.clone()), OverlaySettings::default()));
    let updates = &state.services.updates;
    updates.lock().block(MSI_DETECTED);
    let in_flight = updates.operation.lock().await;
    let result = tokio::time::timeout(Duration::from_secs(2), apply_settings_patch(
        &NoWindow, &state, serde_json::json!({"includePrereleaseUpdates": true}), false,
    )).await.expect("must not wait for the network check").unwrap();
    assert!(result.settings.include_prerelease_updates);
    assert!(updates.snapshot().available.is_none());
    assert_eq!(updates.snapshot().error.as_deref(), Some(MSI_DETECTED));
    drop(in_flight);
    drop(state);
    let resolved = dir.canonicalize().unwrap();
    assert_eq!(resolved.parent(), Some(temp.as_path()));
    std::fs::remove_dir_all(resolved).unwrap();
}

#[test]
fn cancelled_exit_never_dispatches_or_caches_a_manual_only_download() {
    for prepared in [true, false] {
        let updates = UpdateService::default();
        checked(&updates, "package", prepared);
        let (attempt, bytes, _) = updates.lock().begin(None, false).unwrap();
        let cancelled = updates.lock().cancelled(&attempt, bytes.or(Some(vec![3]))).unwrap();
        assert_eq!(cancelled.ready, prepared);
        assert!(!cancelled.installing && cancelled.error.is_none());
        assert!(updates.handoff(&attempt, || panic!("cancelled action started")).is_err());
        assert!(updates.lock().begin(Some(cancelled.revision), false).is_ok());
    }
}

#[tokio::test(start_paused = true)]
async fn download_deadlines_bound_stalls_but_allow_regular_progress() {
    let updates = UpdateService::default();
    checked(&updates, "package", false);
    let offer = updates.lock().pending.clone().unwrap();
    let start = tokio::time::Instant::now();
    let result = updates.download(&offer, None, |tick| async move {
        tick.notify_one();
        std::future::pending().await
    }).await;
    assert!(result.unwrap_err().contains("stalled"));
    assert_eq!(start.elapsed(), DOWNLOAD_IDLE);
    let download = |count| updates.download(&offer, None, move |tick| async move {
        for _ in 0..count {
            tokio::time::sleep(DOWNLOAD_IDLE / 2).await;
            tick.notify_one();
        }
        Ok(vec![42])
    });
    assert_eq!(download(4).await.unwrap(), vec![42]);
    let start = tokio::time::Instant::now();
    assert!(download(10_000).await.unwrap_err().contains("timed out"));
    assert_eq!(start.elapsed(), DOWNLOAD_LIMIT);
}

#[tokio::test(start_paused = true)]
async fn changed_preferences_abort_only_the_affected_download_and_release_the_operation() {
    for (automatic, channel_changed) in [(true, true), (false, true), (true, false), (false, false)] {
        let updates = UpdateService::default();
        checked(&updates, "package", false);
        let offer = updates.lock().pending.clone().unwrap();
        let epoch = automatic.then_some(updates.lock().cache_epoch);
        let (result, _) = tokio::join!(async {
            let _operation = updates.operation.lock().await;
            updates.download(&offer, epoch, |_| async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                Ok(vec![42])
            }).await
        }, async {
            tokio::task::yield_now().await;
            updates.save_preferences(channel_changed, true, || Ok(())).unwrap();
        });
        assert_eq!(result.is_err(), automatic || channel_changed);
        assert!(updates.operation.try_lock().is_ok());
    }
}
