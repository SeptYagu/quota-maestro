#[cfg(windows)]
mod history_timing;
use super::*;
use crate::{
    codex::{QuotaSnapshot, RawCodexUsage},
    commands::{refresh_usage, UsageSource},
    config::ConfigManager,
    tray::{TrayPresentation, TrayPresentationSink},
};
use std::sync::{atomic::AtomicUsize, Mutex as StdMutex};

static ORDINAL: AtomicUsize = AtomicUsize::new(0);
fn owner() -> (Arc<AppState>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "overlay-monitors-{}-{}",
        std::process::id(),
        ORDINAL.fetch_add(1, Ordering::SeqCst)
    ));
    let config = ConfigManager::with_runtime_dir(dir.clone());
    let mut settings = OverlaySettings::default();
    settings.preference_mut(Provider::MiniMax).monitor_enabled = true;
    settings.migrate();
    config.save_settings_checked(&settings).unwrap();
    let owner = Arc::new(AppState::new(config, settings.clone()));
    (owner, dir)
}

#[derive(Default)]
struct Source {
    fail: std::sync::atomic::AtomicBool,
    display_events:StdMutex<Vec<crate::display::Snapshot>>,
    snapshot_events:StdMutex<Vec<crate::monitor::Snapshot>>,
    frames: StdMutex<Vec<Frame>>,
    reads: AtomicUsize,
}
#[derive(Clone)]
struct Frame {
    tooltip: String,
    pixels: Vec<u8>,
}
impl TrayPresentationSink for Source {
    fn publish_display(&self,snapshot:&crate::display::Snapshot){self.display_events.lock().unwrap().push(snapshot.clone());}
    fn publish_snapshot(&self,snapshot:&crate::monitor::Snapshot){self.snapshot_events.lock().unwrap().push(snapshot.clone());}
    fn present(&self, frame: TrayPresentation) {
        self.frames.lock().unwrap().push(Frame {
            tooltip: frame.tooltip,
            pixels: frame.icon.rgba().to_vec(),
        });
    }
    fn app_handle(&self) -> Option<&AppHandle> {
        None
    }
}
fn sample(provider: Provider) -> RawCodexUsage {
    let used = 10.0 + provider.index() as f64 * 20.0;
    RawCodexUsage {
        account_id: Some(provider.key().into()),
        five_hour: QuotaSnapshot {
            used_percent: Some(used),
            resets_at: Some(2_000_000_000),
            window_duration_mins: Some(300),
        },
        weekly: QuotaSnapshot {
            used_percent: Some(used + 5.0),
            resets_at: Some(2_000_600_000),
            window_duration_mins: Some(10080),
        },
        credits_display: "1.00".into(),
        credits_balance: Some("1.00".into()),
        has_credits: provider != Provider::Claude,
        fetched_at: crate::codex::reader::unix_now(),
        minimax: Default::default(),
        weekly_only: false,
        antigravity_weekly: None,
        quota_pool: None, notification_five_hour: None, captured_windows: None,
    }
}
impl UsageSource for Source {
    async fn read_usage(&self, state: &ProviderRuntime) -> Result<RawCodexUsage, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) { return Err("offline".into()); }
        Ok(sample(state.provider))
    }
}

#[tokio::test]
async fn background_reads_have_separate_caches_files_and_do_not_repaint_the_selected_tray() {
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let source = Source::default();
    let runtimes = registry.all();
    let (a, b, c, d, e) = tokio::join!(
        refresh_usage(&source, &runtimes[0]),
        refresh_usage(&source, &runtimes[1]),
        refresh_usage(&source, &runtimes[2]),
        refresh_usage(&source, &runtimes[3]),
        refresh_usage(&source, &runtimes[4])
    );
    assert_eq!(
        [
            a.unwrap().five_hour_remaining_percent,
            b.unwrap().five_hour_remaining_percent,
            c.unwrap().five_hour_remaining_percent,
            d.unwrap().five_hour_remaining_percent,
            e.unwrap().five_hour_remaining_percent
        ],
        [Some(90), Some(70), Some(50), Some(30), Some(10)]
    );
    assert_eq!(source.reads.load(Ordering::SeqCst), Provider::ALL.len());
    assert_eq!(
        source.frames.lock().unwrap().len(),
        1,
        "background providers cannot repaint the selected tray"
    );
    let paths: std::collections::HashSet<_> = runtimes
        .iter()
        .map(|r| r.config_manager.burn_rate_state_path())
        .collect();
    assert_eq!(paths.len(), Provider::ALL.len());
    assert!(paths.iter().all(|p| p.is_file()));
    assert_eq!(registry.next(Provider::Codex), Some(Provider::Claude));
    let before: Vec<_> = runtimes
        .iter()
        .map(|r| {
            (
                r.source_generation.load(Ordering::Acquire),
                std::fs::read(r.config_manager.burn_rate_state_path()).unwrap(),
            )
        })
        .collect();
    crate::commands::apply_settings_patch(&source, &owner, serde_json::json!({
        "providerPreferences": {
            "claude": {"quotaDisplayMode":"weeklyOnly"},
            "dsh": {"quotaDisplayMode":"fiveHourOnly"},
            "antigravity": {"quotaDisplayMode":"both"}
        }
    }), false).await.unwrap();
    for provider in [Provider::Claude, Provider::Dsh, Provider::Antigravity, Provider::MiniMax, Provider::Codex] {
        let previous_frames = source.frames.lock().unwrap().len();
        crate::commands::apply_settings_patch(
            &source,
            &owner,
            serde_json::json!({"provider": provider}),
            false,
        )
        .await
        .unwrap();
        assert_eq!(source.frames.lock().unwrap().len(), previous_frames + 1);
        let frame = source.frames.lock().unwrap().last().cloned().unwrap();
        assert!(frame.tooltip.contains(match provider {
            Provider::Codex => "90%",
            Provider::Claude => "65%",
            Provider::Dsh => "50%",
            Provider::Antigravity => "30%",
            Provider::MiniMax => "10%",
        }));
        let remaining = 90.0 - provider.index() as f64 * 20.0;
        assert_eq!(
            frame.pixels,
            crate::tray::generate_quota_icon(
                match provider {
                    Provider::Claude => crate::tray::QuotaLayout::WeeklyOnly,
                    Provider::Dsh => crate::tray::QuotaLayout::FiveHourOnly,
                    _ => crate::tray::QuotaLayout::Both,
                },
                Some(remaining),
                Some(remaining - 5.0)
            )
            .rgba()
        );
        for (runtime, (generation, bytes)) in runtimes.iter().zip(&before) {
            assert_eq!(
                runtime.source_generation.load(Ordering::Acquire),
                *generation
            );
            assert_eq!(
                std::fs::read(runtime.config_manager.burn_rate_state_path()).unwrap(),
                *bytes
            );
        }
    }
    assert_eq!(
        source.reads.load(Ordering::SeqCst),
        Provider::ALL.len(),
        "display selection must not fetch"
    );
    let (one, two, three, four) = tokio::join!(
        crate::commands::apply_settings_patch(
            &source,
            &owner,
            serde_json::json!({"cycleProvider":true}),
            false
        ),
        crate::commands::apply_settings_patch(
            &source,
            &owner,
            serde_json::json!({"cycleProvider":true}),
            false
        ),
        crate::commands::apply_settings_patch(
            &source,
            &owner,
            serde_json::json!({"cycleProvider":true}),
            false
        ),
        crate::commands::apply_settings_patch(
            &source,
            &owner,
            serde_json::json!({"cycleProvider":true}),
            false
        )
    );
    assert_eq!(
        [
            one.unwrap().settings.provider,
            two.unwrap().settings.provider,
            three.unwrap().settings.provider,
            four.unwrap().settings.provider
        ],
        [Provider::Claude, Provider::Dsh, Provider::Antigravity, Provider::MiniMax]
    );
    assert_eq!(source.reads.load(Ordering::SeqCst), Provider::ALL.len());
    registry.shutdown();
    drop(runtimes);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn protection_preferences_are_independent_and_disabling_a_monitor_revokes_only_its_runtime() {
    let (owner, dir) = owner();
    let source = Source::default();
    let registry = &owner.monitors;
    crate::commands::apply_settings_patch(
        &source,
        &owner,
        serde_json::json!({"providerPreferences":{"claude":{"protectionEnabled":true}}}),
        false,
    )
    .await
    .unwrap();
    assert!(
        registry
            .get(Provider::Claude)
            .settings
            .lock()
            .await
            .preference(Provider::Claude)
            .protection_enabled
    );
    assert!(
        !registry
            .get(Provider::Codex)
            .settings
            .lock()
            .await
            .preference(Provider::Codex)
            .protection_enabled
    );
    crate::commands::apply_settings_patch(
        &source,
        &owner,
        serde_json::json!({"provider":"dsh"}),
        false,
    )
    .await
    .unwrap();
    assert!(
        registry
            .get(Provider::Claude)
            .settings
            .lock()
            .await
            .preference(Provider::Claude)
            .protection_enabled
    );
    let guard: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("claude-guard.json")).unwrap()).unwrap();
    assert_eq!(
        guard["enabled"], true,
        "Claude protection must stay armed when DSH is displayed"
    );
    let codex_generation = registry
        .get(Provider::Codex)
        .source_generation
        .load(Ordering::Acquire);
    crate::commands::apply_settings_patch(
        &source,
        &owner,
        serde_json::json!({"providerPreferences":{"claude":{"monitorEnabled":false}}}),
        false,
    )
    .await
    .unwrap();
    let claude = registry.get(Provider::Claude);
    assert!(!claude.settings.lock().await.preference(Provider::Claude).monitor_enabled);
    assert!(refresh_usage(&source, &claude).await.is_err());
    assert_eq!(
        registry
            .get(Provider::Codex)
            .source_generation
            .load(Ordering::Acquire),
        codex_generation
    );
    assert!(
        !owner
            .config_manager
            .load_settings()
            .preference(Provider::Claude)
            .protection_enabled
    );
    let guard: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("claude-guard.json")).unwrap()).unwrap();
    assert_eq!(guard["enabled"], false);
    registry.shutdown();
    drop(claude);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn reconnect_freezes_old_context_before_transport_changes_and_cancels_queued_reads() {
    use std::{
        future::{poll_fn, Future},
        task::Poll,
    };
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let dsh = registry.get(Provider::Dsh);
    let source = Source::default();
    let generation = dsh.source_generation.load(Ordering::Acquire);
    dsh.dsh_control.lock().unwrap().running = true;
    // An already dispatched action owns this gate until its transport finishes.
    let active_action = dsh.source_commit.lock().await;
    let mut freeze = Box::pin(crate::commands::freeze_dsh_connection(&dsh));
    poll_fn(|cx| {
        assert!(freeze.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    assert!(dsh.monitor_enabled.load(Ordering::Acquire));
    // This read passed the entry check before the reconnect obtained its gate.
    let mut queued_read = Box::pin(refresh_usage(&source, &dsh));
    poll_fn(|cx| {
        assert!(queued_read.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(active_action);
    let frozen = freeze.await;
    assert!(!dsh.monitor_enabled.load(Ordering::Acquire));
    assert!(dsh.source_generation.load(Ordering::Acquire) > generation);
    assert!(!dsh.dsh_control.lock().unwrap().running);
    // The transport swap completes before synchronization installs the binding.
    drop(frozen);
    assert!(queued_read.await.is_err());
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
    assert!(dsh.last_usage().is_none());
    assert!(!dsh.config_manager.burn_rate_state_path().exists());
    // Even reconnecting to the same instance restores the user's preference.
    let settings = owner.settings.lock().await.clone();
    registry.synchronize(&owner, &settings).await;
    assert!(dsh.monitor_enabled.load(Ordering::Acquire));
    refresh_usage(&source, &dsh).await.unwrap();
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    registry.shutdown();
    drop(dsh);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn account_rebinding_replaces_only_its_source_and_keeps_control_status_revisions_monotonic() {
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let codex = registry.get(Provider::Codex);
    let old = registry.get(Provider::Dsh);
    {
        let _pending_action = old.source_commit.lock().await;
        let snapshots =
            tokio::time::timeout(std::time::Duration::from_secs(2), registry.snapshots())
                .await
                .expect("a pending DSH action must not block other providers' snapshots");
        assert_eq!(snapshots.len(), Provider::ALL.len());
    }
    old.dsh_control.lock().unwrap().accepted = 9;
    let before = crate::pause_control::status::snapshot(&old).await;
    let mut settings = owner.settings.lock().await.clone();
    settings.dsh_base_url = "http://127.0.0.1:12345".into();
    settings.dsh_instance_id = "instance-one".into();
    settings.dsh_account_id = "account-one".into();
    *owner.settings.lock().await = settings.clone();
    registry.synchronize(&owner, &settings).await;
    let replacement = registry.get(Provider::Dsh);
    assert!(!Arc::ptr_eq(&old, &replacement));
    assert!(Arc::ptr_eq(&codex, &registry.get(Provider::Codex)));
    assert!(!old.is_current());
    assert!(!old.is_displayed());
    assert_eq!(replacement.source_generation.load(Ordering::Acquire), 1);
    assert_eq!(replacement.dsh_control.lock().unwrap().accepted, 9);
    assert!(
        crate::pause_control::status::snapshot(&replacement)
            .await
            .revision
            >= before.revision
    );
    assert_ne!(
        old.config_manager.burn_rate_state_path(),
        replacement.config_manager.burn_rate_state_path()
    );
    registry.shutdown();
    drop(codex);
    drop(old);
    drop(replacement);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

struct SlowSource {
    started: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
}
impl TrayPresentationSink for SlowSource {
    fn present(&self, _: TrayPresentation) {}
    fn app_handle(&self) -> Option<&AppHandle> {
        None
    }
}
impl UsageSource for SlowSource {
    async fn read_usage(&self, state: &ProviderRuntime) -> Result<RawCodexUsage, String> {
        let provider = state.provider;
        if provider == Provider::Codex {
            self.started.add_permits(1);
            self.release.acquire().await.unwrap().forget();
        }
        Ok(sample(provider))
    }
}

#[tokio::test]
async fn slow_reads_do_not_block_other_providers_and_display_changes_do_not_cancel_them() {
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let source = Arc::new(SlowSource {
        started: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
    });
    let codex = registry.get(Provider::Codex);
    let pending = {
        let source = source.clone();
        let codex = codex.clone();
        tokio::spawn(async move { refresh_usage(source.as_ref(), &codex).await })
    };
    source.started.acquire().await.unwrap().forget();
    let claude = registry.get(Provider::Claude);
    assert_eq!(
        refresh_usage(source.as_ref(), &claude)
            .await
            .unwrap()
            .five_hour_remaining_percent,
        Some(70)
    );
    crate::commands::apply_settings_patch(
        source.as_ref(),
        &owner,
        serde_json::json!({"provider":"claude"}),
        false,
    )
    .await
    .unwrap();
    source.release.add_permits(1);
    assert_eq!(
        pending.await.unwrap().unwrap().five_hour_remaining_percent,
        Some(90)
    );
    assert_eq!(owner.settings.lock().await.provider, Provider::Claude);
    registry.shutdown();
    drop(codex);
    drop(claude);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn disabling_during_a_read_discards_the_result_and_does_not_train_or_repaint() {
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let codex = registry.get(Provider::Codex);
    let source = Arc::new(SlowSource {
        started: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
    });
    let pending = {
        let source = source.clone();
        let codex = codex.clone();
        tokio::spawn(async move { refresh_usage(source.as_ref(), &codex).await })
    };
    source.started.acquire().await.unwrap().forget();
    crate::commands::apply_settings_patch(
        source.as_ref(),
        &owner,
        serde_json::json!({"providerPreferences":{"codex":{"monitorEnabled":false}}}),
        false,
    )
    .await
    .unwrap();
    source.release.add_permits(1);
    assert!(pending.await.unwrap().is_err());
    assert!(codex.last_usage().is_none());
    assert!(!codex.config_manager.burn_rate_state_path().exists());
    registry.shutdown();
    drop(codex);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn provider_runtimes_use_separate_stores_and_do_not_retain_the_owner() {
    let (owner, dir) = owner();
    let weak = Arc::downgrade(&owner);
    let registry = &owner.monitors;
    assert_eq!(
        registry
            .get(Provider::Codex)
            .config_manager
            .burn_rate_state_path(),
        dir.join("burn-rate-state.json")
    );
    assert_eq!(
        registry
            .get(Provider::Claude)
            .config_manager
            .burn_rate_state_path(),
        dir.join("claude-burn-rate-state.json")
    );
    drop(owner);
    assert!(
        weak.upgrade().is_none(),
        "provider runtimes must not retain the application owner"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn provider_preference_patch_is_persisted_and_only_reconfigures_its_runtime() {
    let (owner, dir)=owner(); let registry=&owner.monitors; let source=Source::default();
    let codex=registry.get(Provider::Codex); let claude=registry.get(Provider::Claude); let dsh=registry.get(Provider::Dsh);
    let codex_revision=codex.settings_revision.load(Ordering::Acquire);
    let dsh_revision=dsh.settings_revision.load(Ordering::Acquire);
    crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"providerPreferences":{"claude":{
        "refreshIntervalSeconds":120,"weeklyResetNotification":false,"fiveHourSoundPath":null
    }}}),false).await.unwrap();
    assert_eq!(claude.settings.lock().await.preference(Provider::Claude).refresh_interval_seconds,120);
    assert!(!claude.settings.lock().await.preference(Provider::Claude).weekly_reset_notification);
    assert_eq!(codex.settings_revision.load(Ordering::Acquire),codex_revision);
    assert_eq!(dsh.settings_revision.load(Ordering::Acquire),dsh_revision);
    assert_eq!(source.reads.load(Ordering::SeqCst),0);
    assert_eq!(owner.config_manager.load_settings().preference(Provider::Claude).refresh_interval_seconds,120);
    assert!(owner.config_manager.load_settings().preference(Provider::Codex).weekly_reset_notification);
    registry.shutdown();drop(codex);drop(claude);drop(dsh);drop(owner);std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn algorithm_changes_during_a_refresh_publish_the_matching_value_and_revision() {
    use crate::config::FiveHourBurnRateAlgorithm as Algorithm;
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let codex = registry.get(Provider::Codex);
    let source = Source::default();
    refresh_usage(&source, &codex).await.unwrap();
    let before = registry.snapshot(Provider::Codex).await.unwrap().usage.unwrap();
    let memory = codex.burn_rate.lock().await.test_snapshot();
    let slow = Arc::new(SlowSource {
        started: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
    });
    let pending = {
        let slow = slow.clone();
        let codex = codex.clone();
        tokio::spawn(async move { refresh_usage(slow.as_ref(), &codex).await })
    };
    slow.started.acquire().await.unwrap().forget();
    crate::commands::apply_settings_patch(
        &source, &owner,
        serde_json::json!({"providerPreferences":{"codex":{"fiveHourBurnRateAlgorithm":"weighted"}}}), false,
    ).await.unwrap();
    let interim = registry.snapshot(Provider::Codex).await.unwrap().usage.unwrap();
    assert_eq!(codex.last_usage().unwrap(), interim.usage);
    assert_eq!(interim.usage.fetched_at, before.usage.fetched_at);
    assert_eq!(interim.presentation.presentation_revision, before.presentation.presentation_revision + 1);
    assert_eq!(interim.presentation.requested_algorithm, Some(Algorithm::Weighted));
    assert_eq!(interim.presentation.settings_revision, owner.settings_revision.load(Ordering::Acquire));
    assert_eq!(codex.burn_rate.lock().await.test_snapshot(), memory);
    assert!(codex.last_refresh_result.lock().unwrap().is_none());

    slow.release.add_permits(1);
    let refreshed = pending.await.unwrap().unwrap();
    let after = registry.snapshot(Provider::Codex).await.unwrap().usage.unwrap();
    assert_eq!(codex.last_usage().unwrap(), refreshed);
    assert_eq!(after.usage, refreshed);
    assert_eq!(after.presentation.presentation_revision, interim.presentation.presentation_revision + 1);
    assert_eq!(after.presentation.requested_algorithm, Some(Algorithm::Weighted));
    assert_eq!(after.presentation.settings_revision, interim.presentation.settings_revision);
    registry.shutdown();
    drop(codex);
    drop(owner);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn algorithm_selection_reprojects_cache_without_reading_training_or_clearing_an_error() {
    use crate::config::FiveHourBurnRateAlgorithm as Algorithm;
    let (owner,dir)=owner();let registry=&owner.monitors;let codex=registry.get(Provider::Codex);let source=Source::default();
    let last = refresh_usage(&source,&codex).await.unwrap();
    let before = registry.snapshot(Provider::Codex).await.unwrap().usage.unwrap();
    source.fail.store(true, Ordering::SeqCst);
    assert_eq!(refresh_usage(&source, &codex).await, Err("offline".into()));
    let failed = registry.snapshot(Provider::Codex).await.unwrap();
    assert_eq!(failed.error.as_deref(), Some("offline"));
    let retained = failed.usage.unwrap();
    assert_eq!(retained.usage, last);
    assert_eq!(retained.presentation.presentation_revision, before.presentation.presentation_revision);
    assert_eq!(codex.last_usage(), Some(last.clone()));
    let memory=codex.burn_rate.lock().await.test_snapshot();
    let file=std::fs::read(codex.config_manager.burn_rate_state_path()).unwrap();
    let revision = before.presentation.presentation_revision;
    let count=source.snapshot_events.lock().unwrap().len();
    crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"providerPreferences":{"codex":{"fiveHourBurnRateAlgorithm":"weighted"}}}),false).await.unwrap();
    assert_eq!(source.reads.load(Ordering::SeqCst),2);
    assert_eq!(*codex.last_refresh_result.lock().unwrap(), Some(Err("offline".into())));
    assert_eq!(codex.burn_rate.lock().await.test_snapshot(),memory);
    assert_eq!(std::fs::read(codex.config_manager.burn_rate_state_path()).unwrap(),file);
    assert_eq!(codex.last_usage().unwrap().fetched_at,last.fetched_at);
    assert!(matches!(*codex.tray_read_status.lock().await,crate::tray::TrayReadStatus::Error));
    let events=source.snapshot_events.lock().unwrap();assert_eq!(events.len(),count+1);
    let event=events.last().unwrap().usage.as_ref().unwrap();assert_eq!(event.presentation.presentation_revision,revision+1);
    assert_eq!(codex.last_usage().unwrap(), event.usage);
    assert_eq!(event.presentation.requested_algorithm,Some(Algorithm::Weighted));
    assert_eq!(event.presentation.settings_revision,owner.settings_revision.load(Ordering::Acquire));drop(events);
    registry.shutdown();drop(codex);drop(owner);std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn reprojection_keeps_the_codex_tray_label_while_the_carousel_is_on() {
    let (owner,dir)=owner();let registry=&owner.monitors;let codex=registry.get(Provider::Codex);let source=Source::default();
    refresh_usage(&source,&codex).await.unwrap();
    owner.carousel_enabled.store(true,Ordering::Release);
    {let _commit=codex.source_commit.lock().await;crate::presentation::reproject_locked(&source,&codex).await;}
    let tooltip=source.frames.lock().unwrap().last().expect("the reprojection must repaint the tray").tooltip.clone();
    assert!(tooltip.contains("Codex"),"tooltip lost the provider label: {tooltip}");
    registry.shutdown();drop(codex);drop(owner);std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn fast_protection_cadence_does_not_report_learning_paused_from_the_normal_interval() {
    let (owner,dir)=owner();let registry=&owner.monitors;let codex=registry.get(Provider::Codex);let source=Source::default();
    refresh_usage(&source,&codex).await.unwrap();
    {let _commit=codex.source_commit.lock().await;
        let settings={let mut s=codex.settings.lock().await;let p=s.preference_mut(Provider::Codex);p.refresh_interval_seconds=120;p.protection_enabled=true;p.five_hour_burn_rate_algorithm=crate::config::FiveHourBurnRateAlgorithm::Personalized;s.clone()};
        let mut usage=codex.last_usage().unwrap();usage.five_hour_remaining_percent=Some(5);
        let pref = settings.preference(Provider::Codex);
        codex.polling.lock().unwrap().completed(&pref,Some(&usage),std::time::Instant::now());
        codex.presentation.lock().unwrap().source.as_mut().unwrap().candidates.learning="active";
        crate::presentation::reproject_locked(&source,&codex).await;
        assert_eq!(codex.presentation.lock().unwrap().published.as_ref().unwrap().metadata.personal_learning_status,Some("active"));
        codex.presentation.lock().unwrap().source.as_mut().unwrap().candidates.learning="observationGap";
        crate::presentation::reproject_locked(&source,&codex).await;
        assert_eq!(codex.presentation.lock().unwrap().published.as_ref().unwrap().metadata.personal_learning_status,Some("observationGap"));
    }
    assert_eq!(source.reads.load(Ordering::SeqCst),1);
    registry.shutdown();drop(codex);drop(owner);std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn staleness_clock_includes_samples_with_nothing_to_display() {
    let (owner, dir) = owner();
    let runtime = owner.monitors.get(Provider::Codex);
    assert_eq!(runtime.last_reading_at(), None);
    let mut empty = sample(Provider::Codex).to_ui(None, None);
    empty.five_hour_remaining_percent = None;
    empty.week_remaining_percent = None;
    empty.has_credits = false;
    let at = empty.fetched_at;
    runtime.seed_usage(empty);
    assert_eq!(runtime.last_reading_at(), Some(at));
    assert_eq!(runtime.displayable_reading_at(), None);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn display_reuses_settings_but_observes_rebinding_and_live_generations() {
    let (owner, dir) = owner();
    let source = Source::default();
    let runtime = owner.monitors.get(Provider::Dsh);
    refresh_usage(&source, &runtime).await.unwrap();
    let now = std::time::Instant::now();
    let first = crate::display::tick(&source, &owner, now, false).await;
    let dsh = |s: &crate::display::Snapshot| {
        s.candidates.iter().find(|c| c.provider == Provider::Dsh).unwrap().clone()
    };
    let initial = dsh(&first);

    // A steady tick must not queue behind readers of the full settings.
    let held = owner.settings.lock().await;
    let unchanged = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        crate::display::tick(&source, &owner, now, false),
    ).await.unwrap();
    drop(held);
    assert_eq!(unchanged, first);

    // DSH can advance the app revision outside the normal settings command.
    let expected_key = {
        let _gate = owner.settings_patch.lock().await;
        let mut settings = owner.settings.lock().await;
        settings.dsh_account_id = "another-account".into();
        owner.settings_revision.fetch_add(1, Ordering::SeqCst);
        crate::config::source_key_for(Provider::Dsh, &settings)
    };
    let rebound = crate::display::tick(&source, &owner, now, false).await;
    assert_ne!(initial.source_key, expected_key);
    assert_eq!(dsh(&rebound).source_key, expected_key);
    assert_eq!(rebound.settings_revision, first.settings_revision + 1);

    runtime.source_generation.fetch_add(1, Ordering::SeqCst);
    let newer = crate::display::tick(&source, &owner, now, false).await;
    assert_eq!(newer.settings_revision, rebound.settings_revision);
    assert_eq!(dsh(&newer).source_generation, initial.source_generation + 1);
    assert_eq!(source.reads.load(Ordering::Acquire), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn carousel_ticks_publish_effective_cache_selection_without_writes_reads_or_runtime_changes() {
    let (owner,dir)=owner();let source=Source::default();let registry=&owner.monitors;
    for state in registry.all(){refresh_usage(&source,&state).await.unwrap();}
    crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"quotaCarouselEnabled":true}),false).await.unwrap();
    let saved=std::fs::read(owner.config_manager.runtime_dir().join("settings.json")).unwrap();
    let baseline:Vec<_>=registry.all().into_iter().map(|s|(s.settings_revision.load(Ordering::Acquire),s.source_generation.load(Ordering::Acquire),std::fs::read(s.config_manager.burn_rate_state_path()).unwrap())).collect();
    let now=std::time::Instant::now();let revision=owner.settings_revision.load(Ordering::Acquire);
    for (offset,provider) in [(9,Provider::Claude),(18,Provider::Dsh),(27,Provider::Antigravity),(36,Provider::MiniMax),(45,Provider::Codex)] {
        let snapshot=crate::display::tick(&source,&owner,now+std::time::Duration::from_secs(offset),false).await;
        assert_eq!(snapshot.effective_provider,provider);assert_eq!(crate::display::effective(&owner),provider);
        assert_eq!(snapshot.manual_provider,Provider::Codex);assert_eq!(snapshot.candidates.len(),Provider::ALL.len());
        assert!(registry.get(provider).is_displayed());
        assert!(source.frames.lock().unwrap().last().unwrap().tooltip.contains(match provider{Provider::Claude=>"Claude",Provider::Dsh=>"DSH",Provider::Antigravity=>"Antigravity",Provider::MiniMax=>"MiniMax",_=>"Codex"}));
    }
    assert_eq!(owner.settings_revision.load(Ordering::Acquire),revision);assert_eq!(source.reads.load(Ordering::Acquire),Provider::ALL.len());
    assert_eq!(std::fs::read(owner.config_manager.runtime_dir().join("settings.json")).unwrap(),saved);
    for (s,before) in registry.all().iter().zip(baseline){assert_eq!(s.settings_revision.load(Ordering::Acquire),before.0);assert_eq!(s.source_generation.load(Ordering::Acquire),before.1);assert_eq!(std::fs::read(s.config_manager.burn_rate_state_path()).unwrap(),before.2);}
    assert_eq!(source.display_events.lock().unwrap().last().unwrap().effective_provider,Provider::Codex);
    let events=source.display_events.lock().unwrap().len();crate::display::tick(&source,&owner,now+std::time::Duration::from_secs(37),false).await;assert_eq!(source.display_events.lock().unwrap().len(),events);
    let _=std::fs::remove_dir_all(dir);
}
#[tokio::test]
async fn carousel_filters_selected_fresh_identity_bound_sources_and_retains_transient_cached_readings() {
    let (owner,dir)=owner();let source=Source::default();let registry=&owner.monitors;
    for state in registry.all(){refresh_usage(&source,&state).await.unwrap();}
    crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"quotaCarouselEnabled":true,"providerPreferences":{"dsh":{"carouselIncluded":false},"antigravity":{"carouselIncluded":false},"minimax":{"carouselIncluded":false}}}),false).await.unwrap();
    let claude=registry.get(Provider::Claude);claude.reader.lock().unwrap().failure=Some(crate::codex::reader::ReadFailure::timeout(crate::codex::reader::ReadStage::Quota));
    let now=std::time::Instant::now();let snapshot=crate::display::tick(&source,&owner,now,false).await;assert_eq!(snapshot.candidates.len(),2);
    claude.reader.lock().unwrap().failure=Some(crate::codex::reader::ReadFailure::new(crate::codex::reader::ReadStage::Quota,crate::codex::reader::FailureKind::Authentication));
    assert_eq!(crate::display::tick(&source,&owner,now,false).await.candidates.len(),1);
    claude.reader.lock().unwrap().failure=None;claude.presentation.lock().unwrap().published.as_mut().unwrap().usage.fetched_at-=121;
    assert_eq!(crate::display::tick(&source,&owner,now,false).await.candidates.len(),1);
    let codex=registry.get(Provider::Codex);codex.presentation.lock().unwrap().published.as_mut().unwrap().usage.fetched_at-=121;
    let snapshot=crate::display::tick(&source,&owner,now,false).await;assert!(snapshot.candidates.is_empty());assert_eq!(snapshot.effective_provider,Provider::Codex);assert_eq!(snapshot.status,"waiting");
    assert_eq!(source.reads.load(Ordering::Acquire),Provider::ALL.len());let _=std::fs::remove_dir_all(dir);
}
#[tokio::test]
async fn manual_next_starts_from_effective_page_and_disabling_freezes_it_in_one_save() {
    let (owner,dir)=owner();let source=Source::default();let registry=&owner.monitors;
    for state in registry.all(){refresh_usage(&source,&state).await.unwrap();}
    crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"quotaCarouselEnabled":true}),false).await.unwrap();
    let now=std::time::Instant::now();crate::display::tick(&source,&owner,now+std::time::Duration::from_secs(9),false).await;
    assert_eq!(crate::display::effective(&owner),Provider::Claude);
    let before_manual_selection = std::time::Instant::now();
    let saved = crate::commands::apply_settings_patch(
        &source, &owner, serde_json::json!({"cycleProvider": true}), false,
    ).await.unwrap();
    let after_manual_selection = std::time::Instant::now();
    assert_eq!(saved.settings.provider, Provider::Dsh);
    let held = crate::display::tick(
        &source, &owner, before_manual_selection + std::time::Duration::from_secs(29), false,
    ).await;
    assert_eq!(held.effective_provider, Provider::Dsh);
    assert_eq!(held.status, "manualHold");
    let resumed = crate::display::tick(
        &source, &owner, after_manual_selection + std::time::Duration::from_secs(31), false,
    ).await;
    assert_eq!(resumed.effective_provider, Provider::Antigravity);
    let before=owner.settings_revision.load(Ordering::Acquire);
    let frozen=crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"quotaCarouselEnabled":false}),false).await.unwrap();assert_eq!(frozen.settings.provider,Provider::Antigravity);assert_eq!(frozen.revision,before+1);
    assert_eq!(owner.config_manager.load_settings().provider,Provider::Antigravity);
    let stopped = crate::display::tick(
        &source, &owner, after_manual_selection + std::time::Duration::from_secs(60), false,
    ).await;
    assert_eq!(stopped.effective_provider, Provider::Antigravity);
    let unchanged=std::fs::read(owner.config_manager.runtime_dir().join("settings.json")).unwrap();
    assert!(crate::commands::apply_settings_patch(&source,&owner,serde_json::json!({"quotaCarouselIntervalSeconds":2}),false).await.is_err());assert_eq!(std::fs::read(owner.config_manager.runtime_dir().join("settings.json")).unwrap(),unchanged);
    let _=std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn source_specific_settings_only_reset_the_provider_that_owns_them() {
    let (owner, dir) = owner();
    let generation = |provider| owner.monitors.get(provider).source_generation.load(Ordering::Acquire);
    let before: Vec<u64> = Provider::ALL.into_iter().map(generation).collect();
    let mut settings = owner.settings.lock().await.clone();
    settings.claude_live_polling = !settings.claude_live_polling;
    settings.antigravity_live_polling = !settings.antigravity_live_polling;
    settings.dsh_session_ids = vec!["session-a".into()];
    owner.monitors.synchronize(&owner, &settings).await;
    assert_eq!(generation(Provider::Codex), before[Provider::Codex.index() as usize]);
    assert!(generation(Provider::Claude) > before[Provider::Claude.index() as usize]);
    assert!(generation(Provider::Antigravity) > before[Provider::Antigravity.index() as usize]);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(start_paused = true)]
async fn disabled_polling_waits_for_reenable_even_with_an_overdue_retry() {
    use crate::polling::ReadRecovery;
    use std::time::{Duration, Instant};

    let (owner, dir) = owner();
    let state = owner.monitors.get(Provider::Codex);
    let mut settings = owner.settings.lock().await.clone();
    for recovery in [
        ReadRecovery::default(),
        ReadRecovery { transient: true, ..Default::default() },
        ReadRecovery { display_only: true, ..Default::default() },
    ] {
        let pref = settings.preference(Provider::Codex);
        let reading = recovery.display_only.then(|| sample(Provider::Codex).to_ui(None, None));
        {
            let mut poll = state.polling.lock().unwrap();
            let now = Instant::now();
            poll.started(now);
            poll.completed_with_recovery(&pref, reading.as_ref(), now, recovery);
        }
        settings.preference_mut(Provider::Codex).monitor_enabled = false;
        owner.monitors.synchronize(&owner, &settings).await;
        assert_eq!(crate::pause_control::status::snapshot(&state).await.next_poll_at, None);
        let source = Source::default();
        let waiter = owner.monitors.poll_once(&source, Provider::Codex);
        tokio::pin!(waiter);
        // Advance only the Tokio timer. Even a wake with a due deadline must
        // keep the same waiter parked until the runtime can actually read.
        assert!(tokio::time::timeout(Duration::from_secs(600), &mut waiter).await.is_err());
        state.poll_wake.notify_one();
        assert!(tokio::time::timeout(Duration::from_secs(600), &mut waiter).await.is_err());
        assert_eq!(source.reads.load(Ordering::SeqCst), 0);
        assert!(source.snapshot_events.lock().unwrap().is_empty());
        settings.preference_mut(Provider::Codex).monitor_enabled = true;
        owner.monitors.synchronize(&owner, &settings).await;
        assert!(tokio::time::timeout(Duration::from_secs(1), waiter).await.unwrap());
        assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    }
    owner.monitors.shutdown();
    assert!(!owner.monitors.poll_once(&Source::default(), Provider::Codex).await);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(start_paused = true)]
async fn reenable_does_not_shorten_a_server_retry_delay() {
    use std::time::{Duration, Instant};
    use tokio::time::timeout;

    let (owner, dir) = owner();
    let state = owner.monitors.get(Provider::Codex);
    let mut settings = owner.settings.lock().await.clone();
    state.polling.lock().unwrap().completed_with_recovery(
        &settings.preference(Provider::Codex),
        None,
        Instant::now(),
        crate::polling::ReadRecovery { transient: true, retry_after_seconds: Some(30), display_only: false },
    );
    let source = Source::default();
    settings.preference_mut(Provider::Codex).monitor_enabled = false;
    owner.monitors.synchronize(&owner, &settings).await;
    let waiter = owner.monitors.poll_once(&source, Provider::Codex);
    tokio::pin!(waiter);
    assert!(timeout(Duration::from_secs(1), &mut waiter).await.is_err());
    settings.preference_mut(Provider::Codex).monitor_enabled = true;
    owner.monitors.synchronize(&owner, &settings).await;
    assert!(timeout(Duration::from_secs(27), &mut waiter).await.is_err());
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
    assert!(timeout(Duration::from_secs(4), waiter).await.unwrap());
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    owner.monitors.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(start_paused = true)]
async fn replacing_a_disabled_runtime_interrupts_its_wait_despite_server_backoff() {
    use std::time::{Duration, Instant};

    let (owner, dir) = owner();
    let mut settings = owner.settings.lock().await.clone();
    settings.preference_mut(Provider::Dsh).monitor_enabled = false;
    owner.monitors.synchronize(&owner, &settings).await;
    let old = owner.monitors.get(Provider::Dsh);
    old.polling.lock().unwrap().completed_with_recovery(
        &settings.preference(Provider::Dsh),
        None,
        Instant::now(),
        crate::polling::ReadRecovery { retry_after_seconds: Some(300), ..Default::default() },
    );
    let source = Source::default();
    let waiter = owner.monitors.poll_once(&source, Provider::Dsh);
    tokio::pin!(waiter);
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut waiter).await.is_err());
    settings.dsh_instance_id = "replaced".into();
    settings.dsh_account_id = "another".into();
    owner.monitors.synchronize(&owner, &settings).await;
    assert!(!old.is_current());
    assert!(tokio::time::timeout(Duration::from_secs(1), waiter).await.unwrap());
    assert_eq!(source.reads.load(Ordering::SeqCst), 0);
    owner.monitors.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn changing_the_antigravity_cli_path_drops_cached_failure_and_wakes_polling() {
    let dir = std::env::temp_dir().join(format!("agy-path-refresh-{}", uuid::Uuid::new_v4()));
    let state = Arc::new(AppState::for_test(crate::config::ConfigManager::with_runtime_dir(dir.clone())));
    let runtime = state.monitors.get(Provider::Antigravity);
    let now = std::time::Instant::now();
    {
        let mut live = runtime.antigravity_live.lock().unwrap();
        live.record(now, &Err(crate::codex::reader::ReadFailure::new(
            crate::codex::reader::ReadStage::Discovery, crate::codex::reader::FailureKind::MissingExecutable,
        )));
        assert!(matches!(live.step(now), crate::antigravity::live::LiveStep::Failure(_)));
    }
    let mut next = state.settings.lock().await.clone();
    next.antigravity_cli_path = "C:/fixture/agy.exe".into();
    state.monitors.synchronize(&state, &next).await;

    assert!(matches!(runtime.antigravity_live.lock().unwrap().step(now), crate::antigravity::live::LiveStep::Request));
    tokio::time::timeout(std::time::Duration::from_secs(1), runtime.poll_wake.notified()).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn failed_guard_writes_report_the_last_applied_revision_and_retry_only_the_latest() {
    use crate::pause_control::status::snapshot;
    use std::fs;
    for (provider, other, file) in [
        (Provider::Claude, Provider::Antigravity, crate::claude::shared::GUARD_FILE),
        (Provider::Antigravity, Provider::Claude, crate::antigravity::shared::GUARD_FILE),
    ] {
        let (owner, dir) = owner();
        let path = dir.join(file);
        let runtime = owner.monitors.get(provider);
        let mut settings = owner.settings.lock().await.clone();
        fs::create_dir(&path).unwrap();
        sync_guard(&runtime, &settings, 0);
        let initial = snapshot(&runtime).await;
        assert!(initial.guard_sync_failed());
        assert_eq!(initial.guard_sync.unwrap().applied_revision, None);
        fs::remove_dir(&path).unwrap();
        retry_guard(&owner, provider).await.unwrap();
        assert_eq!(snapshot(&runtime).await.guard_sync.unwrap().applied_revision, Some(0));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();

        for (revision, enabled) in [(1, true), (2, false), (3, true), (4, false)] {
            let pref = settings.preference_mut(provider);
            pref.monitor_enabled = true;
            pref.protection_enabled = enabled;
            pref.five_hour_threshold_percent = revision as u32;
            *owner.settings.lock().await = settings.clone();
            owner.settings_revision.store(revision, Ordering::Release);
            owner.monitors.synchronize(&owner, &settings).await;

            let status = snapshot(&runtime).await;
            assert_eq!(status.enabled, enabled);
            assert_eq!(status.summary, "needsAttention");
            assert_eq!(status.reason.as_deref(), Some("guardConfigWriteFailed"));
            assert!(status.tooltip("en-US").contains("Retry"));
            let sync = status.guard_sync.unwrap();
            assert_eq!(sync.desired_revision, revision);
            assert_eq!(sync.applied_revision, Some(0));
            assert!(sync.error.is_some());
            let sibling = snapshot(&owner.monitors.get(other)).await.guard_sync.unwrap();
            assert_eq!(sibling.applied_revision, Some(revision));
            assert!(sibling.error.is_none());
        }

        fs::remove_dir(&path).unwrap();
        retry_guard(&owner, provider).await.unwrap();
        let status = snapshot(&runtime).await;
        assert_eq!(status.summary, "off");
        let sync = status.guard_sync.unwrap();
        assert_eq!(sync.applied_revision, Some(4));
        assert!(sync.error.is_none());
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["enabled"], false);
        assert_eq!(saved["fiveHourThresholdPercent"], 4);
        assert!(retry_guard(&owner, Provider::Codex).await.is_err());
        owner.monitors.shutdown();
        let _ = fs::remove_dir_all(dir);
    }
}

#[tokio::test]
async fn guard_retry_waits_for_the_latest_pool_and_replacement_inherits_its_revision() {
    let (owner, dir) = owner();
    let provider = Provider::Antigravity;
    let patch = owner.settings_patch.lock().await;
    let mut retry = std::pin::pin!(retry_guard(&owner, provider));
    assert!(futures_util::poll!(&mut retry).is_pending());
    let mut next = owner.settings.lock().await.clone();
    next.antigravity_pool = crate::config::AntigravityPool::Gemini;
    *owner.settings.lock().await = next.clone();
    owner.settings_revision.store(1, Ordering::Release);
    owner.monitors.synchronize(&owner, &next).await;
    drop(patch);
    let status = retry.await.unwrap();
    assert_eq!(status.guard_sync.unwrap().applied_revision, Some(1));
    let saved: crate::antigravity::shared::GuardConfig = serde_json::from_slice(
        &std::fs::read(dir.join(crate::antigravity::shared::GUARD_FILE)).unwrap()
    ).unwrap();
    assert_eq!(saved.pool, next.antigravity_pool);
    next.antigravity_pool = crate::config::AntigravityPool::Argon;
    owner.settings_revision.store(2, Ordering::Release);
    owner.monitors.synchronize(&owner, &next).await;
    let latest = crate::pause_control::status::snapshot(&owner.monitors.get(provider)).await;
    assert!(latest.revision > status.revision);
    assert_eq!(latest.guard_sync.unwrap().applied_revision, Some(2));
    owner.monitors.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn synchronization_distinguishes_global_scoped_display_and_frozen_changes() {
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let mut next = owner.settings.lock().await.clone();
    let requests = || registry.all().into_iter().map(|s| s.polling.lock().unwrap().immediate_requests).sum::<usize>();
    let initial = requests();
    assert!(registry.synchronize(&owner, &next).await.is_empty());
    next.provider = Provider::Claude;
    assert!(registry.synchronize(&owner, &next).await.is_empty());
    next.language = if next.language == "en-US" { "zh-CN" } else { "en-US" }.into();
    assert_eq!(registry.synchronize(&owner, &next).await, Provider::ALL);
    assert_eq!(requests(), initial);
    next.preference_mut(Provider::Claude).refresh_interval_seconds = 83;
    assert_eq!(registry.synchronize(&owner, &next).await, [Provider::Claude]);
    assert_eq!(requests(), initial + 1);
    assert!(registry.synchronize(&owner, &next).await.is_empty());
    let dsh = registry.get(Provider::Dsh);
    drop(crate::commands::freeze_dsh_connection(&dsh).await);
    assert_eq!(registry.synchronize(&owner, &next).await, [Provider::Dsh]);
    assert_eq!(requests(), initial + 2);
    assert!(dsh.monitor_enabled.load(Ordering::Acquire));
    owner.monitors.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn weekly_dsh_reconnect_compares_fresh_reads_only_with_the_same_profile_and_account() {
    use crate::weekly_window::Reading;
    for change in ["address", "profile", "account", "pause"] {
        let (owner, dir) = owner();
        let registry = &owner.monitors;
        let mut settings = owner.settings.lock().await.clone();
        let provider = Provider::Dsh;
        settings.dsh_profile_id = "a".repeat(64);
        settings.dsh_instance_id = "old-instance".into();
        settings.dsh_account_id = "account".into();
        settings.dsh_base_url = "http://127.0.0.1:1234".into();
        settings.preference_mut(provider).monitor_enabled = true;
        registry.synchronize(&owner, &settings).await;
        let observe = |account: &str, at, end| {
            let current = registry.get(provider);
            let mut raw = sample(provider);
            raw.account_id = Some(account.into());
            raw.fetched_at = at;
            raw.weekly.resets_at = Some(end);
            let mut tracker = current.weekly_window.lock().unwrap();
            tracker.record(&current.config_manager, provider, Reading::codex(&raw), at, at).unwrap()
        };
        let end = 1_800_000_000;
        assert!(observe("account", end - 60, end).is_none());
        match change {
            "address" => {
                settings.dsh_base_url = "http://127.0.0.1:5678".into();
                settings.dsh_instance_id = "new-instance".into();
            }
            "profile" => settings.dsh_profile_id = "b".repeat(64),
            "account" => settings.dsh_account_id = "other".into(),
            _ => {
                settings.preference_mut(provider).monitor_enabled = false;
                registry.synchronize(&owner, &settings).await;
                settings.preference_mut(provider).monitor_enabled = true;
            }
        }
        registry.synchronize(&owner, &settings).await;
        assert_eq!(observe(&settings.dsh_account_id, end, end + 604800).is_some(), change == "address", "{change}");
        owner.monitors.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[tokio::test(start_paused = true)]
async fn dsh_replacement_and_target_changes_schedule_once_and_preserve_same_key_backoff() {
    use std::time::{Duration, Instant};
    use tokio::time::timeout;
    let (owner, dir) = owner();
    let registry = &owner.monitors;
    let mut next = owner.settings.lock().await.clone();
    let source = Source::default();
    let old = registry.get(Provider::Dsh);
    next.dsh_instance_id = "current-instance".into();
    next.dsh_account_id = "current-account".into();
    registry.synchronize(&owner, &next).await;
    let current = registry.get(Provider::Dsh);
    assert!(!old.is_current());
    assert_eq!(old.polling.lock().unwrap().immediate_requests, 0);
    assert_eq!(current.polling.lock().unwrap().immediate_requests, 1);
    assert!(timeout(Duration::from_secs(1), registry.poll_once(&source, Provider::Dsh)).await.unwrap());
    assert_eq!(source.reads.load(Ordering::Acquire), 1);

    current.polling.lock().unwrap().completed_with_recovery(
        &next.preference(Provider::Dsh), None, Instant::now(),
        crate::polling::ReadRecovery { retry_after_seconds: Some(30), ..Default::default() },
    );
    next.dsh_session_ids = vec!["target".into()];
    registry.synchronize(&owner, &next).await;
    assert!(Arc::ptr_eq(&current, &registry.get(Provider::Dsh)));
    assert_eq!(current.polling.lock().unwrap().immediate_requests, 2);
    let waiter = registry.poll_once(&source, Provider::Dsh);
    tokio::pin!(waiter);
    assert!(timeout(Duration::from_secs(25), &mut waiter).await.is_err());
    assert_eq!(source.reads.load(Ordering::Acquire), 1);
    assert!(timeout(Duration::from_secs(7), waiter).await.unwrap());
    assert_eq!(source.reads.load(Ordering::Acquire), 2);

    // Same-key reconnect thaws the existing pipeline without replacing its
    // ledger. Simulate a completed read with no outstanding server floor.
    current.polling.lock().unwrap().completed(&next.preference(Provider::Dsh), None, Instant::now());
    drop(crate::commands::freeze_dsh_connection(&current).await);
    registry.synchronize(&owner, &next).await;
    assert!(Arc::ptr_eq(&current, &registry.get(Provider::Dsh)));
    assert_eq!(current.polling.lock().unwrap().immediate_requests, 3);
    assert!(timeout(Duration::from_secs(1), registry.poll_once(&source, Provider::Dsh)).await.unwrap());
    assert_eq!(source.reads.load(Ordering::Acquire), 3);
    owner.monitors.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}
