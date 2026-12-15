use super::*;
use crate::antigravity::{shared as agy, source};
use crate::claude::{live as claude, shared as bridge};
use crate::config::ConfigManager;
use serde_json::json;
use std::cell::Cell;
use tokio::sync::Notify;

fn owner() -> Arc<AppState> {
    let dir = std::env::temp_dir().join(format!("quota-live-{}", uuid::Uuid::new_v4()));
    let settings = OverlaySettings {
        claude_live_polling: true,
        ..Default::default()
    };
    Arc::new(AppState::new(
        ConfigManager::with_runtime_dir(dir),
        settings,
    ))
}

fn claude_sample(at: i64) -> bridge::Snapshot {
    claude::parse_usage(&json!({"five_hour": {"utilization": 35}}), at).unwrap()
}

fn login() -> Option<claude::StoredLogin> {
    Some(claude::StoredLogin {
        refresh_expires_at: Some(reader::unix_now() + 3600),
        ended: false,
    })
}

#[tokio::test]
async fn switching_claude_during_a_fetch_discards_success_and_failure_before_any_side_effect() {
    for reenable in [false, true] {
        for success in [false, true] {
            let app = owner();
            let state = app.monitors.get(Provider::Claude);
            let dir = state.config_manager.runtime_dir();
            let started = Notify::new();
            let finish = Notify::new();
            let renewals = Cell::new(0);
            let read = read_claude_live(
                &state,
                0,
                10,
                |_| async {
                    started.notify_one();
                    finish.notified().await;
                    if success {
                        Ok(claude_sample(10))
                    } else {
                        Err(ReadFailure::new(
                            ReadStage::Quota,
                            FailureKind::Authentication,
                        ))
                    }
                },
                login,
                || async {
                    renewals.set(renewals.get() + 1);
                    false
                },
            );
            tokio::pin!(read);
            tokio::select! {
                _ = started.notified() => {},
                _ = &mut read => panic!("the fake request should be waiting"),
            }
            assert!(state.source_commit.try_lock().is_ok());
            let mut settings = app.settings.lock().await.clone();
            settings.claude_live_polling = false;
            app.monitors.synchronize(&app, &settings).await;
            let newer = claude_sample(20);
            bridge::write_json_atomic(&dir.join(bridge::SNAPSHOT_FILE), &newer).unwrap();
            if reenable {
                settings.claude_live_polling = true;
                app.monitors.synchronize(&app, &settings).await;
                state
                    .claude_live
                    .lock()
                    .unwrap()
                    .record(std::time::Instant::now(), &Ok(newer.clone()));
            }
            finish.notify_one();
            assert_eq!(read.await.unwrap_err().kind, FailureKind::Cancelled);
            assert_eq!(bridge::read_snapshot(dir), Some(newer.clone()));
            assert_eq!(renewals.get(), 0);
            let cached = state.claude_live.lock().unwrap();
            assert_eq!(
                cached.answer.as_ref().map(|(_, s)| s),
                reenable.then_some(&newer)
            );
            assert!(cached.failure.is_none() && cached.sign_in.is_none());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[tokio::test]
async fn disabling_claude_during_renewal_skips_the_retry() {
    let app = owner();
    let state = app.monitors.get(Provider::Claude);
    let requests = Cell::new(0);
    let result = read_claude_live(
        &state,
        0,
        reader::unix_now(),
        |_| async {
            requests.set(requests.get() + 1);
            Err(ReadFailure::new(
                ReadStage::Quota,
                FailureKind::Authentication,
            ))
        },
        login,
        || async {
            assert!(state.source_commit.try_lock().is_ok());
            let mut settings = app.settings.lock().await.clone();
            settings.preference_mut(Provider::Claude).monitor_enabled = false;
            app.monitors.synchronize(&app, &settings).await;
            true
        },
    )
    .await;
    assert_eq!(result.unwrap_err().kind, FailureKind::Cancelled);
    assert_eq!(requests.get(), 1);
    assert!(state.claude_live.lock().unwrap().failure.is_none());
    std::fs::remove_dir_all(state.config_manager.runtime_dir()).unwrap();
}

#[tokio::test]
async fn valid_claude_renewal_retries_once_and_preserves_the_bridge_version() {
    let app = owner();
    let state = app.monitors.get(Provider::Claude);
    let dir = state.config_manager.runtime_dir();
    let mut old = claude_sample(10);
    old.claude_version = Some("1.2.3".into());
    bridge::write_json_atomic(&dir.join(bridge::SNAPSHOT_FILE), &old).unwrap();
    let first = Cell::new(true);
    let snapshot = read_claude_live(
        &state,
        0,
        20,
        |_| async {
            if first.replace(false) {
                Err(ReadFailure::new(
                    ReadStage::Quota,
                    FailureKind::Authentication,
                ))
            } else {
                Ok(claude_sample(21))
            }
        },
        login,
        || async { true },
    )
    .await
    .unwrap();
    assert_eq!(snapshot.captured_at, 21);
    let stored = bridge::read_snapshot(dir).unwrap();
    assert_eq!(stored.captured_at, 21);
    assert_eq!(stored.claude_version, old.claude_version);
    let cached = state.claude_live.lock().unwrap();
    assert_eq!(cached.answer.as_ref().unwrap().1, snapshot);
    assert_eq!(cached.sign_in.unwrap().kind, claude::SignInKind::Expiring);
    std::fs::remove_dir_all(dir).unwrap();
}

fn agy_sample(account: Option<&str>, at: i64, credits: Option<u32>) -> agy::Snapshot {
    agy::parse_statusline(
        &json!({
            "account_id": account,
            "ai_credits": credits,
            "rate_limits": {"gemini-5h": {"used_percentage": 25}},
        }),
        at,
    )
    .unwrap()
}

#[tokio::test]
async fn antigravity_live_cache_and_file_share_the_original_credit_expiry() {
    let app = owner();
    let state = app.monitors.get(Provider::Antigravity);
    let settings = state.settings.lock().await.clone();
    let dir = state.config_manager.runtime_dir();
    let now = reader::unix_now();
    let at = now - 300;
    let mut previous = agy_sample(Some("a"), at, Some(48));
    previous.active_model_id = Some("gemini".into());
    agy::write_json_atomic(&dir.join(agy::SNAPSHOT_FILE), &previous).unwrap();
    let read = read_antigravity_live(&state, &settings, 0, async {
        Ok(agy_sample(Some("a"), now, None))
    })
    .await
    .unwrap();
    // The previous model selects the display pool, never weekly evidence.
    assert!(matches!(read.weekly, Some((_, None))));
    let hit = read_antigravity_live(&state, &settings, 0, async {
        panic!("cache hit must not fetch")
    })
    .await
    .unwrap();
    assert!(hit.weekly.is_none());
    let stored = agy::read_snapshot(dir).unwrap();
    assert_eq!(stored, read.snapshot);
    assert_eq!(hit.snapshot, read.snapshot);
    assert_eq!(stored.credits_captured_at, Some(at));
    let expires = at + agy::SNAPSHOT_FRESH_SECS;
    for t in [now, expires, expires + 1] {
        let from_file = source::read_usage(dir, agy::PoolKind::Auto, t).unwrap();
        let cached = source::sample(&hit.snapshot, agy::PoolKind::Auto, t);
        for usage in [from_file.usage, cached.usage] {
            assert_eq!(usage.has_credits, t <= expires);
            assert_eq!(usage.credits_display, if t <= expires { "48" } else { "—" });
            assert_eq!(
                usage.credits_balance.as_deref(),
                (t <= expires).then_some("48")
            );
            assert_eq!(usage.fetched_at, now);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn antigravity_only_reuses_proven_fresh_same_account_credits_and_never_replaces_zero() {
    let now = 1_800_000_000;
    let previous = agy_sample(Some("a"), now - 100, Some(99));
    for account in [None, Some("b"), Some(" ")] {
        let mut next = agy_sample(account, now, None);
        next.reuse_credits_from(&previous, now);
        assert!(!next.has_credits);
    }
    let mut anonymous = agy_sample(None, now, None);
    anonymous.reuse_credits_from(&agy_sample(None, now - 5, Some(15)), now);
    assert!(!anonymous.has_credits);
    for at in [
        None,
        Some(now + 1),
        Some(now - agy::SNAPSHOT_FRESH_SECS - 1),
    ] {
        let mut old = previous.clone();
        old.credits_captured_at = at;
        let mut next = agy_sample(Some("a"), now, None);
        next.reuse_credits_from(&old, now);
        assert!(!next.has_credits);
    }
    let mut zero = agy_sample(Some("a"), now, Some(0));
    zero.reuse_credits_from(&previous, now);
    assert_eq!(zero.credits_display.as_deref(), Some("0"));
    assert_eq!(zero.credits_captured_at, Some(now));
    let mut next = agy_sample(Some("a"), now + 30, None);
    next.reuse_credits_from(&zero, now + 30);
    let mut later = agy_sample(Some("a"), now + 60, None);
    later.reuse_credits_from(&next, now + 60);
    assert_eq!(later.credits_display.as_deref(), Some("0"));
    assert_eq!(later.credits_captured_at, Some(now));
}
