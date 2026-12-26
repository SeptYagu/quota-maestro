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
    result: SessionPauseResult,
    cycles: Vec<Cycle>,
    at: i64,
}

#[derive(Default, Clone)]
pub struct ControlState {
    epoch: u64,
    // The ledger survives source replacement. Only explicit pairing resets it.
    attempted: HashMap<Key, Attempt>,
    // The latest receipts are scoped to the current binding, never copied
    // as active work into a different account.
    recent: Vec<Receipt>,
    pub running: bool,
    pub accepted: u64,
    pub last_accepted_at: Option<i64>,
    pub ledger_full: bool,
}

impl ControlState {
    fn plan(&mut self, settings: &OverlaySettings, cycles: &[Cycle], now: i64) -> Option<Plan> {
        // A newer reading can supersede a queued worker. Once a worker has
        // the commit gate, a new reading cannot be committed until it ends.
        if self.running {
            self.epoch = self.epoch.wrapping_add(1);
            self.running = false;
        }
        self.ledger_full = false;
        self.attempted.retain(|key, _| key.cycle.reset > now);
        for receipt in &mut self.recent {
            receipt.cycles.retain(|cycle| cycles.contains(cycle));
        }
        if cycles.is_empty() { return None; }

        let source = crate::config::source_key_for(Provider::Dsh, settings);
        let mut targets = Vec::new();
        let mut keys = Vec::new();
        for session in &settings.dsh_session_ids {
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
        for result in batch.sessions {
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
            self.recent.retain(|previous| previous.result.id != result.id);
            self.recent.push(Receipt { result, cycles, at: now });
        }
    }

    pub(crate) fn targets(&self, now: i64) -> Vec<TargetStatus> {
        self.recent.iter().map(|receipt| {
            let result = &receipt.result;
            let (phase, reason) = match result.outcome {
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
        self.recent.clear();
        self.ledger_full = false;
    }

    pub fn reset(&mut self) {
        let epoch = self.epoch.wrapping_add(1);
        *self = Self { epoch, ..Self::default() };
    }
}

fn trigger_cycles(settings: &OverlaySettings, raw: &RawCodexUsage, now: i64) -> Vec<Cycle> {
    let pref = settings.preference(Provider::Dsh);
    if settings.provider != Provider::Dsh || !(pref.monitor_enabled && pref.protection_enabled)
        || settings.dsh_instance_id.is_empty() || settings.dsh_base_url.is_empty()
        || settings.dsh_account_id.is_empty() || settings.dsh_session_ids.is_empty()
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
    let plan = state.dsh_control.lock().unwrap_or_else(|p| p.into_inner()).plan(&settings, &cycles, now);
    let Some(plan) = plan else { return; };
    let state = state.clone();
    tauri::async_runtime::spawn(async move {
        // Serialize actual dispatch with source replacement. A queued job can
        // still be retired without consuming any of its planned targets.
        let _commit = state.source_commit.lock().await;
        let current = state.settings.lock().await.clone();
        let valid = || state.monitor_enabled.load(Ordering::Acquire) && state.is_current()
            && state.source_generation.load(Ordering::Acquire) == generation
            && state.settings_revision.load(Ordering::Acquire) == revision;
        let control = || state.dsh_control.lock().unwrap_or_else(|p| p.into_inner());
        if !valid() || !crate::config::same_source(&settings, &current)
            || trigger_cycles(&current, &raw, unix_now()).is_empty()
            || control().epoch != plan.epoch
        {
            let mut previous = control();
            if previous.epoch == plan.epoch { previous.running = false; }
            return;
        }
        let prompt = crate::pause_control::pause_message_for_language(&current.language);
        let result = state.dsh.pause(&current.dsh_account_id, &plan.targets, prompt, |id| {
            let now = unix_now();
            let connection = state.dsh.cached_status();
            valid() && connection.connected
                && connection.instance_id.as_deref() == Some(current.dsh_instance_id.as_str())
                && connection.origin.as_deref() == Some(current.dsh_base_url.as_str())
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
    fn setup() -> (OverlaySettings, RawCodexUsage) {
        let mut settings = OverlaySettings { provider: Provider::Dsh,
            dsh_base_url: "http://127.0.0.1:1".into(), dsh_instance_id: "instance".into(),
            dsh_account_id: "account".into(), dsh_session_ids: vec!["session".into()], ..Default::default() };
        settings.preference_mut(Provider::Dsh).protection_enabled = true;
        let raw = RawCodexUsage { account_id: Some("account".into()),
            five_hour: QuotaSnapshot { used_percent: Some(100.0), resets_at: Some(2000), ..Default::default() },
            weekly: QuotaSnapshot { used_percent: Some(60.0), resets_at: Some(9000), ..Default::default() },
            credits_display: "—".into(), credits_balance: None, has_credits: false, fetched_at: 1000, antigravity_weekly: None, quota_pool: None, notification_five_hour: None };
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
        let queued = control.plan(&settings, &cycles, 1000).unwrap();
        control.invalidate();
        assert!(!control.begin_attempt(&queued, "session", 1000));
        assert!(control.attempted.is_empty());
        let dispatched = control.plan(&settings, &cycles, 1000).unwrap();
        assert!(control.begin_attempt(&dispatched, "session", 1000));
        control.invalidate();
        settings.dsh_account_id = "b".into();
        assert!(control.plan(&settings, &cycles, 1000).is_some());
        control.invalidate();
        settings.dsh_account_id = "account".into();
        assert!(control.plan(&settings, &cycles, 1000).is_none());
        control.reset();
        assert!(control.attempted.is_empty(), "only explicit re-pair clears the ledger");
    }

    #[tokio::test]
    async fn a_wholly_unsent_batch_gets_only_one_more_qualifying_round() {
        let (mut settings, raw) = setup();
        settings.dsh_session_ids.push("second".into());
        let mut control = ControlState::default();
        let cycles = trigger_cycles(&settings, &raw, 1000);
        let disconnected = crate::dsh::Manager::default();
        for now in [1000, 1015] {
            let plan = control.plan(&settings, &cycles, now).unwrap();
            assert_eq!(plan.targets, settings.dsh_session_ids);
            let result = disconnected.pause("account", &plan.targets, "stop", |_| {
                panic!("a disconnected manager cannot dispatch")
            }).await;
            control.finish(&plan, result, now);
        }
        assert!(control.plan(&settings, &cycles, 1030).is_none());
        assert_eq!(control.targets(1030).iter().filter(|t| t.active).count(), 2);
        assert!(control.targets(2000).iter().all(|t| !t.active));
        let new_cycle = [Cycle { name: "five", reset: 3000 }];
        let plan = control.plan(&settings, &new_cycle, 2001).unwrap();
        assert_eq!(plan.targets.len(), 2);
        assert!(!control.begin_attempt(&plan, "session", 3000));
        assert!(control.attempted.is_empty());
    }

    #[test]
    fn an_expired_cycle_cannot_use_a_second_targets_remaining_window() {
        let (mut settings, mut raw) = setup();
        let mut control = ControlState::default();
        let five = trigger_cycles(&settings, &raw, 1000);
        let first = control.plan(&settings, &five, 1000).unwrap();
        assert!(control.begin_attempt(&first, "session", 1000));
        control.invalidate();
        settings.dsh_session_ids.push("second".into());
        raw.weekly.used_percent = Some(100.0);
        raw.weekly.resets_at = Some(1010);
        let both = trigger_cycles(&settings, &raw, 1005);
        let plan = control.plan(&settings, &both, 1005).unwrap();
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
