//! The Antigravity provider's quota read: a local snapshot file, no process
//! and no network credentials.
use std::path::Path;

use super::shared::{self, PoolKind};
use crate::codex::reader::{FailureKind, ReadFailure, ReadStage};
use crate::codex::{AntigravityWeeklies, QuotaSnapshot, RawCodexUsage};

const FIVE_HOUR_MINS: u32 = 5 * 60;
const SEVEN_DAY_MINS: u32 = 7 * 24 * 60;

#[derive(Debug, Clone)]
pub struct AntigravitySample {
    pub usage: RawCodexUsage,
    pub stale: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub effective_pool: PoolKind,
}

/// Reads the captured Antigravity snapshot and projects the requested quota
/// pool (`auto`, `gemini`, `argon`, or `3p`).
pub fn read_usage(dir: &Path, pool: PoolKind, now: i64) -> Result<AntigravitySample, ReadFailure> {
    if !dir.join(shared::SNAPSHOT_FILE).is_file() {
        return Err(ReadFailure::new(ReadStage::Discovery, FailureKind::NotConnected));
    }
    let snapshot = shared::read_snapshot(dir)
        .ok_or_else(|| ReadFailure::new(ReadStage::Parse, FailureKind::InvalidResponse))?;
    Ok(sample(&snapshot, pool, now))
}

pub fn describe(failure: &ReadFailure) -> String {
    match failure.kind {
        FailureKind::NotConnected => "尚未收到 Antigravity 额度 / No Antigravity limits received yet".into(),
        FailureKind::IncompatibleExecutable => "Antigravity CLI 版本过旧，无法实时读取 / Antigravity CLI is too old for live reading".into(),
        FailureKind::MissingExecutable => "未找到 Antigravity CLI (agy) / Antigravity CLI (agy) not found".into(),
        FailureKind::Authentication => "需要登录 Antigravity / Antigravity login required".into(),
        kind => format!(
            "读取 Antigravity 用量失败 / Antigravity usage read failed ({kind:?}, HTTP {:?})",
            failure.http_status
        ),
    }
}

pub fn sample(snapshot: &shared::Snapshot, pool: PoolKind, now: i64) -> AntigravitySample {
    let effective_pool = snapshot.resolve_pool(pool);
    let windows = snapshot.windows_for(effective_pool);
    // Notification decisions use the original reading, including an
    // explicit absence of a reset time. WindowSnapshot::at is display-only.
    let notification_five_hour = snapshot.account_id.as_deref()
        .filter(|account| !account.trim().is_empty())
        .filter(|_| {
            pool != PoolKind::Auto
                || (snapshot.active_model_from_sample && snapshot.detected_pool().is_some())
        })
        // As in the Claude adapter, distinguish a verified reading with
        // no 5h window (weekly-only) from an unverified display projection.
        .map(|_| windows.five_hour.map_or_else(QuotaSnapshot::default, |window| QuotaSnapshot {
            used_percent: Some(window.used_percent),
            resets_at: window.resets_at,
            window_duration_mins: Some(FIVE_HOUR_MINS),
        }));
    let map_window = |window: Option<shared::WindowSnapshot>, minutes: u32| {
        window.map(|w| w.at(now)).map_or_else(QuotaSnapshot::default, |w| QuotaSnapshot {
            used_percent: Some(w.used_percent),
            resets_at: w.resets_at,
            window_duration_mins: Some(minutes),
        })
    };
    // Check age again on every projection, including cache hits and file
    // fallback. The quota may be newer than the balance displayed alongside it.
    let has_credits = snapshot.credits_fresh(now);
    let credits_display = snapshot
        .credits_display
        .as_deref()
        .filter(|_| has_credits)
        .unwrap_or("—")
        .to_string();
    AntigravitySample {
        usage: RawCodexUsage {
            account_id: snapshot
                .account_id
                .clone()
                .or_else(|| Some(format!("antigravity:{}", effective_pool.key()))),
            five_hour: map_window(windows.five_hour, FIVE_HOUR_MINS),
            weekly: map_window(windows.weekly, SEVEN_DAY_MINS),
            credits_display,
            credits_balance: if has_credits {
                snapshot.credits_balance.clone()
            } else {
                None
            },
            has_credits,
            fetched_at: snapshot.captured_at,
            minimax: Default::default(),
            weekly_only: false,
            antigravity_weekly: antigravity_weeklies(snapshot, effective_pool, &map_window),
            captured_windows: Some(crate::codex::client::CapturedWindows {
                five_hour: windows.five_hour,
                weekly: if effective_pool == PoolKind::Argon { snapshot.gemini.weekly } else { windows.weekly },
                argon: snapshot.argon.weekly,
            }),
            quota_pool: Some(effective_pool.key()), notification_five_hour,
        },
        stale: snapshot.age(now) > shared::SNAPSHOT_FRESH_SECS,
        effective_pool,
    }
}

/// Retain separate legacy weekly data for history. Live displays and protection
/// always use the effective pool's projected weekly window.
fn antigravity_weeklies(
    snapshot: &shared::Snapshot,
    effective_pool: PoolKind,
    map_window: &impl Fn(Option<shared::WindowSnapshot>, u32) -> QuotaSnapshot,
) -> Option<AntigravityWeeklies> {
    let weekly_is_argon = effective_pool == PoolKind::Argon;
    let argon = snapshot.argon.weekly.map(|window| map_window(Some(window), SEVEN_DAY_MINS));
    (argon.is_some() || weekly_is_argon).then(|| AntigravityWeeklies {
        argon,
        weekly_is_argon,
        gemini: weekly_is_argon.then(|| map_window(snapshot.gemini.weekly, SEVEN_DAY_MINS)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_snapshot_is_not_connected_and_broken_is_invalid() {
        let dir = std::env::temp_dir().join(format!("antigravity-source-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read_usage(&dir, PoolKind::Auto, 0).err().unwrap().kind, FailureKind::NotConnected);
        std::fs::write(dir.join(shared::SNAPSHOT_FILE), "[]").unwrap();
        assert_eq!(read_usage(&dir, PoolKind::Auto, 0).err().unwrap().kind, FailureKind::InvalidResponse);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_pool_reprojects_without_new_statusline_event() {
        let dir = std::env::temp_dir().join(format!("antigravity-source-pool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = 1_793_000_000;
        let input = json!({
            "active_model_id": "gemini-3.1-pro",
            "rate_limits": {
                "gemini-5h": { "used_percentage": 20.0, "resets_at": now + 100 },
                "gemini-weekly": { "used_percentage": 45.0, "resets_at": now + 50_000 },
                "gemini-argon-wtu-weekly": { "used_percentage": 80.0, "resets_at": now + 60_000 },
                "3p-5h": { "used_percentage": 10.0, "resets_at": now + 200 },
                "3p-weekly": { "used_percentage": 30.0, "resets_at": now + 70_000 }
            }
        });
        let snapshot = shared::parse_statusline(&input, now).unwrap();
        shared::write_json_atomic(&dir.join(shared::SNAPSHOT_FILE), &snapshot).unwrap();

        let auto_sample = read_usage(&dir, PoolKind::Auto, now + 10).unwrap();
        assert_eq!(auto_sample.effective_pool, PoolKind::Gemini);
        assert_eq!(auto_sample.usage.weekly.used_percent, Some(45.0));

        let argon_sample = read_usage(&dir, PoolKind::Argon, now + 10).unwrap();
        assert_eq!(argon_sample.effective_pool, PoolKind::Argon);
        assert_eq!(argon_sample.usage.five_hour.used_percent, Some(20.0));
        assert_eq!(argon_sample.usage.weekly.used_percent, Some(80.0));
        // The projected limit drives the display. Legacy data remains available.
        let argon_ui = argon_sample.usage.to_ui(None, None);
        assert_eq!(argon_ui.week_remaining_percent, Some(20));
        assert!(argon_ui.antigravity.weekly_is_argon);
        assert_eq!(argon_ui.antigravity.gemini_week_remaining_percent, Some(55));
        assert_eq!(argon_ui.antigravity.gemini_week_resets_at, Some(now + 50_000));
        assert_eq!(argon_ui.antigravity.argon_week_remaining_percent, Some(20));

        let tp_sample = read_usage(&dir, PoolKind::ThirdParty, now + 10).unwrap();
        assert_eq!(tp_sample.effective_pool, PoolKind::ThirdParty);
        assert_eq!(tp_sample.usage.five_hour.used_percent, Some(10.0));
        assert_eq!(tp_sample.usage.weekly.used_percent, Some(30.0));

        // The other pools' own weekly window is the WK reading; Argon's rides along.
        for sample in [&auto_sample, &tp_sample] {
            let ui = sample.usage.to_ui(None, None);
            assert!(!ui.antigravity.weekly_is_argon);
            assert_eq!(ui.antigravity.gemini_week_remaining_percent, None);
            assert_eq!(ui.antigravity.argon_week_remaining_percent, Some(20));
            assert_eq!(ui.antigravity.argon_week_resets_at, Some(now + 60_000));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_projected_zero_is_never_an_idle_notification_sample() {
        let now = 1_793_000_000;
        let input = json!({
            "account_id": "verified-account",
            "active_model_id": "gemini-4-hydrogen-low",
            "rate_limits": {
                "gemini-5h": { "used_percentage": 20.0, "resets_at": now + 5 }
            }
        });
        let mut snapshot = shared::parse_statusline(&input, now).unwrap();
        let projected = sample(&snapshot, PoolKind::Auto, now + 6);
        assert_eq!(projected.usage.five_hour.used_percent, Some(0.0));
        let original = projected.usage.notification_five_hour.unwrap();
        assert_eq!(original.used_percent, Some(20.0));
        assert_eq!(original.resets_at, Some(now + 5));
        snapshot.account_id = None;
        assert!(sample(&snapshot, PoolKind::Auto, now + 6).usage.notification_five_hour.is_none());
    }

    #[test]
    fn the_automatic_notification_pool_uses_only_models_observed_with_quota() {
        let now = 1_793_000_000;
        let mut input = json!({
            "account_id": "current-account",
            "rate_limits": {"gemini-5h": {"used_percentage": 0.0}}
        });
        let mut live = shared::parse_statusline(&input, now).unwrap();
        input["active_model_id"] = json!("gemini-4-hydrogen-low");
        let original = shared::parse_statusline(&input, now).unwrap();
        assert!(sample(&original, PoolKind::Auto, now).usage.notification_five_hour.is_some());

        live.copy_display_model_from(&original);
        assert_eq!(sample(&live, PoolKind::Auto, now).usage.five_hour.used_percent, Some(0.0));
        let persisted = serde_json::to_value(&live).unwrap();
        let restored = serde_json::from_value(persisted.clone()).unwrap();
        assert!(sample(&restored, PoolKind::Auto, now).usage.notification_five_hour.is_none());
        assert!(sample(&restored, PoolKind::Gemini, now).usage.notification_five_hour.is_some());

        let mut legacy = persisted;
        legacy.as_object_mut().unwrap().remove("activeModelFromSample");
        let restored = serde_json::from_value(legacy).unwrap();
        assert!(sample(&restored, PoolKind::Auto, now).usage.notification_five_hour.is_none());
    }

    #[test]
    fn describe_uses_antigravity_specific_messages() {
        let not_connected = describe(&ReadFailure::new(ReadStage::Discovery, FailureKind::NotConnected));
        assert!(not_connected.contains("Antigravity") && !not_connected.contains("Claude"), "{not_connected}");
        let missing = describe(&ReadFailure::new(ReadStage::Discovery, FailureKind::MissingExecutable));
        assert!(missing.contains("agy"), "{missing}");
    }
}
