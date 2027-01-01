//! Opt-in cooperative DSH pause control. Never calls the local Codex bridge.
//! A receipt means accepted steering input, never a confirmed interruption.
use crate::{
    codex::{reader::unix_now, RawCodexUsage},
    commands::ProviderRuntime,
    config::{OverlaySettings, Provider},
    dsh::{PauseOutcome, PauseResult, SessionPauseResult},
    pause_control::status::TargetStatus,
};
use std::{collections::HashMap, sync::{Arc, atomic::Ordering}};

const MAX_ATTEMPTS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Cycle {
    name: &'static str,
    reset: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    source: String,
    session: String,
    cycle: Cycle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Attempt {
    RetryOnce,
    Final,
}

struct Plan {
    epoch: u64,
    keys: Vec<Key>,
    targets: Vec<String>,
}

#[derive(Clone)]
struct Receipt {
    source: String,
    result: SessionPauseResult,
    cycles: Vec<Cycle>,
    at: i64,
}

#[derive(Default, Clone)]
pub struct ControlState {
    epoch: u64,
    // Reconnecting a verified profile cannot authorize a second submission.
    attempted: HashMap<Key, Attempt>,
    // Keep receipts through transient failures. Only the matching verified
    // profile/instance and account can see them in a snapshot.
    recent: Vec<Receipt>,
    pub running: bool,
    pub accepted: u64,
    pub last_accepted_at: Option<i64>,
    pub ledger_full: bool,
    pub sessions_error: bool,
}

// Host restarts change the port and instance, but the same verified profile
// and account can still contain the same session and an ambiguous receipt.
fn ledger_source(settings: &OverlaySettings) -> String {
    crate::config::dsh_history_identity(settings)
        .map(|(profile, account)| format!("profile:{profile}:{account}"))
        .unwrap_or_else(|| crate::config::source_key_for(Provider::Dsh, settings))
}

impl ControlState {
    fn begin_scan(&mut self, settings: &OverlaySettings, cycles: &[Cycle], now: i64) -> Option<u64> {
        self.epoch = self.epoch.wrapping_add(1);
        self.running = !cycles.is_empty();
        self.ledger_full = false;
        if !self.running { self.sessions_error = false; }
        self.attempted.retain(|key, _| key.cycle.reset > now);
        let source = ledger_source(settings);
        let live: std::collections::HashSet<_> = self.attempted.keys()
            .map(|key| (&key.source, &key.session)).collect();
        self.recent.retain_mut(|receipt| {
            if receipt.source == source {
                receipt.cycles.retain(|cycle| cycles.contains(cycle));
            }
            live.contains(&(&receipt.source, &receipt.result.id))
        });
        self.running.then_some(self.epoch)
    }

    fn plan(&mut self, settings: &OverlaySettings, cycles: &[Cycle], sessions: &[String]) -> Option<Plan> {
        self.running = false;
        self.sessions_error = false;
        let source = ledger_source(settings);
        let mut targets = Vec::new();
        let mut keys = Vec::new();
        // Filter the ledger before applying the transport batch limit, so
        // subsequent reads can reach newly active sessions past the first 32.
        for session in sessions {
            if targets.len() == 32 { break; }
            let start = keys.len();
            for &cycle in cycles {
                let key = Key { source: source.clone(), session: session.clone(), cycle };
                if self.attempted.get(&key) != Some(&Attempt::Final) {
                    keys.push(key);
                }
            }
            if keys.len() != start { targets.push(session.clone()); }
        }
        if targets.is_empty() { return None; }
        let new_keys = keys.iter().filter(|key| !self.attempted.contains_key(*key)).count();
        if self.attempted.len() + new_keys > MAX_ATTEMPTS {
            self.ledger_full = true;
            return None;
        }
        self.running = true;
        Some(Plan { epoch: self.epoch, targets, keys })
    }

    // Called at the transport boundary. From this point a timeout, cancellation
    // or lost reply is ambiguous and can never authorize another submission.
    fn begin_attempt(&mut self, plan: &Plan, session: &str, now: i64) -> bool {
        if self.epoch != plan.epoch || !self.running { return false; }
        let mut allowed = false;
        for key in plan.keys.iter().filter(|k| k.session == session && k.cycle.reset > now) {
            if self.attempted.get(key) != Some(&Attempt::Final) {
                self.attempted.insert(key.clone(), Attempt::Final);
                allowed = true;
            }
        }
        allowed
    }

    fn finish(&mut self, plan: &Plan, batch: PauseResult, now: i64) {
        if self.epoch != plan.epoch || !self.running { return; }
        self.running = false;
        self.sessions_error = batch.sessions_error;
        for result in batch.sessions {
            if result.outcome == PauseOutcome::Skipped {
                // Ineligible, outside the budget or definitively declined at
                // the bridge before a Host prompt. No delivery was attempted.
                for key in plan.keys.iter().filter(|key| key.session == result.id) {
                    self.attempted.remove(key);
                }
                continue;
            }
            let mut cycles = Vec::new();
            for key in plan.keys.iter().filter(|k| k.session == result.id && k.cycle.reset > now) {
                cycles.push(key.cycle);
                if result.outcome == PauseOutcome::NotSent {
                    // No timer and no replay of the old sample. A second
                    // chance needs another qualifying read of this binding.
                    self.attempted.entry(key.clone())
                        .and_modify(|attempt| *attempt = Attempt::Final)
                        .or_insert(Attempt::RetryOnce);
                }
            }
            if result.outcome == PauseOutcome::Accepted {
                self.accepted = self.accepted.saturating_add(1);
                self.last_accepted_at = Some(now);
            }
            let source = plan.keys[0].source.clone();
            self.recent.retain(|previous| previous.source != source || previous.result.id != result.id);
            self.recent.push(Receipt { source, result, cycles, at: now });
        }
    }

    pub(crate) fn targets(&self, settings: &OverlaySettings, now: i64) -> Vec<TargetStatus> {
        let source = ledger_source(settings);
        self.recent.iter().filter(|receipt| receipt.source == source).map(|receipt| {
            let result = &receipt.result;
            let (phase, reason) = match result.outcome {
                PauseOutcome::Skipped => unreachable!("skipped targets have no receipt"),
                PauseOutcome::Accepted => ("accepted", None),
                PauseOutcome::Unknown => ("unknown", Some("submissionUnknown")),
                PauseOutcome::NotSent | PauseOutcome::Rejected => ("failed", Some("deliveryFailed")),
            };
            TargetStatus {
                thread_id: result.id.clone(),
                period_id: result.request_id.clone().unwrap_or_else(|| format!("unsent:{}", result.id)),
                host_id: None,
                turn_id: None,
                active: receipt.cycles.iter().any(|cycle| cycle.reset > now),
                phase: phase.into(),
                reason: reason.map(str::to_owned),
                requested_at: receipt.at,
                accepted_at: result.accepted.then_some(receipt.at),
                interrupted_at: None,
            }
        }).collect()
    }

    pub fn invalidate(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.running = false;
        self.sessions_error = false;
        // A failed read cancels work but cannot erase an ambiguous receipt.
        self.ledger_full = false;
    }
}

fn trigger_cycles(settings: &OverlaySettings, raw: &RawCodexUsage, now: i64) -> Vec<Cycle> {
    let pref = settings.preference(Provider::Dsh);
    if settings.provider != Provider::Dsh || !(pref.monitor_enabled && pref.protection_enabled)
        || settings.dsh_instance_id.is_empty() || settings.dsh_base_url.is_empty()
        || settings.dsh_account_id.is_empty()
        || raw.account_id.as_deref() != Some(settings.dsh_account_id.as_str())
        || raw.fetched_at > now.saturating_add(5) || now.saturating_sub(raw.fetched_at) > 60 {
        return Vec::new();
    }
    [(&raw.five_hour, pref.five_hour_threshold_percent, "five"),
        (&raw.weekly, pref.weekly_threshold_percent, "week")]
        .into_iter().filter_map(|(quota, threshold, name)| {
            let used = quota.used_percent?;
            let reset = quota.resets_at?;
            // Judge the raw floating-point reading, not its rounded UI. Thus
            // 99.6% used does not trigger an exhausted-only (0%) threshold.
            (used.is_finite() && (0.0..=100.0).contains(&used) && reset > now
                && 100.0 - used <= f64::from(threshold))
                .then_some(Cycle { name, reset })
        }).collect()
}

pub fn schedule(state: &Arc<ProviderRuntime>, settings: OverlaySettings, raw: RawCodexUsage, generation: u64) {
    let now = unix_now();
    let cycles = trigger_cycles(&settings, &raw, now);
    let revision = state.settings_revision.load(Ordering::Acquire);
    let epoch = state.dsh_control.lock().unwrap_or_else(|p| p.into_inner()).begin_scan(&settings, &cycles, now);
    let Some(epoch) = epoch else { return; };
    let state = state.clone();
    tauri::async_runtime::spawn(async move {
        let valid = || state.monitor_enabled.load(Ordering::Acquire) && state.is_current()
            && state.source_generation.load(Ordering::Acquire) == generation
            && state.settings_revision.load(Ordering::Acquire) == revision;
        let control = || state.dsh_control.lock().unwrap_or_else(|p| p.into_inner());
        let bound = || state.dsh.cached_status().permits_pause(&settings);
        // No network calls under the source commit gate for target discovery.
        // A concurrent disable, reconnect or new sample supersedes this scan.
        let discovered = if valid() && bound() && control().epoch == epoch {
            state.dsh.active_sessions(&settings.dsh_account_id).await
        } else { Err("DSH binding changed".into()) };
        let _commit = state.source_commit.lock().await;
        let current = state.settings.lock().await.clone();
        let cycles = trigger_cycles(&current, &raw, unix_now());
        let plan = {
            let mut c = control();
            if c.epoch != epoch { return; }
            if !valid() || !bound() || !crate::config::same_source(&settings, &current) || cycles.is_empty() {
                c.running = false;
                None
            } else if let Ok(sessions) = discovered {
                c.plan(&current, &cycles, &sessions)
            } else {
                c.running = false;
                c.sessions_error = true;
                None
            }
        };
        let Some(plan) = plan else {
            state.status_wake.notify_one();
            return;
        };
        let prompt = crate::pause_control::pause_message_for_language(&current.language);
        let result = state.dsh.pause(&current.dsh_account_id, &plan.targets, prompt, |id| {
            let now = unix_now();
            valid() && bound()
                && !trigger_cycles(&current, &raw, now).is_empty()
                && control().begin_attempt(&plan, id, now)
        }).await;
        control().finish(&plan, result, unix_now());
        state.status_wake.notify_one();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::QuotaSnapshot;
    // Exercise the planner with deterministic results from a simulated scan.
    fn fixture_plan(c: &mut ControlState, settings: &OverlaySettings, cycles: &[Cycle], now: i64) -> Option<Plan> {
        c.begin_scan(settings, cycles, now)?;
        c.plan(settings, cycles, &settings.dsh_session_ids)
    }
    fn setup() -> (OverlaySettings, RawCodexUsage) {
        let mut settings = OverlaySettings { provider: Provider::Dsh,
            dsh_base_url: "http://127.0.0.1:1".into(), dsh_instance_id: "instance".into(),
            dsh_account_id: "account".into(), dsh_session_ids: vec!["session".into()], ..Default::default() };
        settings.preference_mut(Provider::Dsh).protection_enabled = true;
        let raw = RawCodexUsage { account_id: Some("account".into()),
            five_hour: QuotaSnapshot { used_percent: Some(100.0), resets_at: Some(2000), ..Default::default() },
            weekly: QuotaSnapshot { used_percent: Some(60.0), resets_at: Some(9000), ..Default::default() },
            credits_display: "—".into(), credits_balance: None, has_credits: false, fetched_at: 1000, minimax: Default::default(), weekly_only: false, antigravity_weekly: None, quota_pool: None, notification_five_hour: None, captured_windows: None };
        (settings, raw)
    }
    #[tokio::test]
    async fn frozen_connection_cannot_dispatch_or_consume_a_pause_attempt() {
        let (mut settings, mut raw) = setup();
        settings.migrate();
        let dir = std::env::temp_dir().join(format!("overlay-dsh-freeze-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let owner = Arc::new(crate::commands::AppState::new(crate::config::ConfigManager::with_runtime_dir(dir.clone()), settings.clone()));
        let runtime = owner.monitors.get(Provider::Dsh);
        let frozen = crate::commands::freeze_dsh_connection(&runtime).await;
        raw.fetched_at = crate::codex::reader::unix_now();
        raw.five_hour.resets_at = Some(raw.fetched_at + 3600);
        raw.weekly.resets_at = Some(raw.fetched_at + 7200);
        let mut scoped = settings;
        scoped.provider = Provider::Dsh;
        schedule(&runtime, scoped, raw, runtime.source_generation.load(Ordering::Acquire));
        assert!(runtime.dsh_control.lock().unwrap().running);
        drop(frozen);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while runtime.dsh_control.lock().unwrap().running { tokio::task::yield_now().await; }
        }).await.expect("the queued worker should cancel without transport");
        let control = runtime.dsh_control.lock().unwrap();
        assert!(control.attempted.is_empty());
        assert!(control.recent.is_empty(), "a canceled request must not reach the disconnected transport");
        drop(control);
        drop(runtime);
        drop(owner);
        if dir.exists() { std::fs::remove_dir_all(dir).unwrap(); }
    }
    #[test] fn queued_cancellation_does_not_consume_attempt_and_switch_preserves_dispatches() {
        let mut control = ControlState::default();
        let (mut settings, raw) = setup();
        let cycles = trigger_cycles(&settings, &raw, 1000);
        let queued = fixture_plan(&mut control, &settings, &cycles, 1000).unwrap();
        control.invalidate();
        assert!(!control.begin_attempt(&queued, "session", 1000));
        assert!(control.attempted.is_empty());
        let dispatched = fixture_plan(&mut control, &settings, &cycles, 1000).unwrap();
        assert!(control.begin_attempt(&dispatched, "session", 1000));
        control.invalidate();
        settings.dsh_account_id = "b".into();
        assert!(fixture_plan(&mut control, &settings, &cycles, 1000).is_some());
        control.invalidate();
        settings.dsh_account_id = "account".into();
        assert!(fixture_plan(&mut control, &settings, &cycles, 1000).is_none());
        assert!(fixture_plan(&mut control, &settings, &[], 2001).is_none());
        assert!(control.attempted.is_empty(), "only expired cycles leave the ledger");
    }

    #[test]
    fn verified_profile_preserves_deduplication_across_reconnects_and_disabled_modes_do_not_scan() {
        let mut control = ControlState::default();
        let (mut settings, raw) = setup();
        settings.dsh_profile_id = "a".repeat(64);
        let cycles = trigger_cycles(&settings, &raw, 1000);
        let first = fixture_plan(&mut control, &settings, &cycles, 1000).unwrap();
        assert!(control.begin_attempt(&first, "session", 1000));
        control.invalidate();
        settings.dsh_instance_id = "new".into();
        settings.dsh_base_url = "http://127.0.0.1:42".into();
        assert!(fixture_plan(&mut control, &settings, &cycles, 1010).is_none());
        settings.dsh_account_id = "other".into();
        assert!(fixture_plan(&mut control, &settings, &cycles, 1010).is_some());
        settings.dsh_account_id = "account".into();
        settings.preference_mut(Provider::Dsh).protection_enabled = false;
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
        settings.preference_mut(Provider::Dsh).protection_enabled = true;
        settings.preference_mut(Provider::Dsh).monitor_enabled = false;
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
    }

    #[tokio::test]
    async fn a_wholly_unsent_batch_gets_only_one_more_qualifying_round() {
        let (mut settings, raw) = setup();
        settings.dsh_session_ids.push("second".into());
        let mut control = ControlState::default();
        let cycles = trigger_cycles(&settings, &raw, 1000);
        let disconnected = crate::dsh::Manager::default();
        for now in [1000, 1015] {
            let plan = fixture_plan(&mut control, &settings, &cycles, now).unwrap();
            assert_eq!(plan.targets, settings.dsh_session_ids);
            let result = disconnected.pause("account", &plan.targets, "stop", |_| {
                panic!("a disconnected manager cannot dispatch")
            }).await;
            control.finish(&plan, result, now);
        }
        assert!(fixture_plan(&mut control, &settings, &cycles, 1030).is_none());
        assert_eq!(control.targets(&settings, 1030).iter().filter(|t| t.active).count(), 2);
        assert!(control.targets(&settings, 2000).iter().all(|t| !t.active));
        let new_cycle = [Cycle { name: "five", reset: 3000 }];
        let plan = fixture_plan(&mut control, &settings, &new_cycle, 2001).unwrap();
        assert_eq!(plan.targets.len(), 2);
        assert!(!control.begin_attempt(&plan, "session", 3000));
        assert!(control.attempted.is_empty());
    }

    #[test]
    fn an_expired_cycle_cannot_use_a_second_targets_remaining_window() {
        let (mut settings, mut raw) = setup();
        let mut control = ControlState::default();
        let five = trigger_cycles(&settings, &raw, 1000);
        let first = fixture_plan(&mut control, &settings, &five, 1000).unwrap();
        assert!(control.begin_attempt(&first, "session", 1000));
        control.invalidate();
        settings.dsh_session_ids.push("second".into());
        raw.weekly.used_percent = Some(100.0);
        raw.weekly.resets_at = Some(1010);
        let both = trigger_cycles(&settings, &raw, 1005);
        let plan = fixture_plan(&mut control, &settings, &both, 1005).unwrap();
        assert!(!control.begin_attempt(&plan, "session", 1010));
        assert!(control.begin_attempt(&plan, "second", 1010));
        assert!(!control.begin_attempt(&plan, "second", 1010));
    }
    #[test] fn exhausted_means_raw_100_not_rounded_ui_zero() {
        let (settings, mut raw) = setup();
        assert_eq!(trigger_cycles(&settings, &raw, 1000), vec![Cycle { name: "five", reset: 2000 }]);
        raw.five_hour.used_percent = Some(99.6);
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
    }
    #[test] fn invalid_missing_stale_wrong_identity_and_other_providers_never_control() {
        let (mut settings, mut raw) = setup();
        settings.provider = Provider::Codex;
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
        settings.provider = Provider::Dsh;
        raw.account_id = Some("other".into());
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
        raw.account_id = Some("account".into());
        assert!(trigger_cycles(&settings, &raw, 1061).is_empty());
        raw.five_hour.used_percent = Some(f64::NAN);
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
        raw.five_hour.used_percent = Some(100.0); raw.five_hour.resets_at = None;
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
    }
    #[test]
    fn dsh_compares_unrounded_remaining_quota_including_the_zero_threshold() {
        let (mut settings, mut raw) = setup();
        for (threshold, used, triggers) in [
            (5, 95.1, true), (5, 95.0, true), (5, 94.6, false),
            (0, 100.0, true), (0, 99.6, false),
        ] {
            settings.preference_mut(Provider::Dsh).five_hour_threshold_percent = threshold;
            raw.five_hour.used_percent = Some(used);
            assert_eq!(!trigger_cycles(&settings, &raw, 1000).is_empty(), triggers);
        }
    }

    #[test] fn dsh_thresholds_are_independent_and_both_windows_can_trigger() {
        let (mut settings, mut raw) = setup();
        raw.five_hour.used_percent = Some(97.0);
        assert!(trigger_cycles(&settings, &raw, 1000).is_empty());
        settings.preference_mut(Provider::Dsh).five_hour_threshold_percent = 3;
        raw.weekly.used_percent = Some(100.0);
        assert_eq!(trigger_cycles(&settings, &raw, 1000), vec![
            Cycle { name: "five", reset: 2000 }, Cycle { name: "week", reset: 9000 }
        ]);
        assert_eq!(settings.preference(Provider::Codex).five_hour_threshold_percent, 5);
    }
}
