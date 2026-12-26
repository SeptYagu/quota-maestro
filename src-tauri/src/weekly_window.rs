//! Evidence of an account's weekly window changing in successive service reads.

use std::{fs, io, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{
    antigravity::shared::{PoolKind, Snapshot},
    codex::RawCodexUsage,
    config::{ConfigManager, Provider},
};

const WEEK_MINUTES: u32 = 7 * 24 * 60;
const WEEK_SECONDS: i64 = WEEK_MINUTES as i64 * 60;
const MAX_SAMPLE_AGE: i64 = 30;
const WINDOW_JITTER_SECS: i64 = 120;

fn same_deadline(left: i64, right: i64) -> bool {
    left.abs_diff(right) <= WINDOW_JITTER_SECS as u64
}

fn sample_is_fresh(at: i64, now: i64) -> bool {
    at > 0 && (0..=MAX_SAMPLE_AGE).contains(&now.saturating_sub(at))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    starts_at: i64,
    ends_at: i64,
}

impl Window {
    fn observed(ends_at: i64, observed_at: i64) -> Option<Self> {
        let starts_at = ends_at.checked_sub(WEEK_SECONDS)?;
        (starts_at > 0
            && starts_at <= observed_at.saturating_add(WINDOW_JITTER_SECS)
            && observed_at < ends_at)
            .then_some(Self { starts_at, ends_at })
    }

    fn rolls_over(self, previous: Self, at: i64) -> bool {
        // Reported boundaries can overlap slightly when the service rounds its time-to-reset.
        let boundary = previous.ends_at.saturating_sub(WINDOW_JITTER_SECS);
        self.starts_at >= boundary
            && at >= boundary
            && self.ends_at > previous.ends_at.saturating_add(WINDOW_JITTER_SECS)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    account: String,
    pool: String,
}

pub(crate) struct Reading {
    identity: Identity,
    window: Option<Window>,
}

impl Reading {
    pub(crate) fn codex(raw: &RawCodexUsage) -> Option<Self> {
        let weekly = &raw.weekly;
        Self::from_provider(
            raw.account_id.as_deref(),
            "codex",
            weekly.window_duration_mins == Some(WEEK_MINUTES),
            weekly.used_percent,
            weekly.resets_at,
            raw.fetched_at,
        )
    }

    pub(crate) fn antigravity(raw: &Snapshot, selection: PoolKind) -> Option<Self> {
        let selection = if selection == PoolKind::Auto {
            raw.detected_pool()?
        } else {
            selection
        };
        let pool = raw.resolve_pool(selection);
        let weekly = raw.windows_for(pool).weekly;
        Self::from_provider(
            raw.account_id.as_deref(),
            pool.key(),
            true,
            weekly.map(|reading| reading.used_percent),
            weekly.and_then(|reading| reading.resets_at),
            raw.captured_at,
        )
    }

    pub(crate) fn confirms_activation(&self, window: &ActivationWindow, at: i64, now: i64) -> bool {
        sample_is_fresh(at, now)
            && now < window.ends_at
            && self.identity.account == window.account
            && self.identity.pool == window.pool
            && self.window.is_some_and(|sample| {
                now < sample.ends_at && same_deadline(sample.ends_at, window.ends_at)
            })
    }

    pub(crate) fn account_and_pool(&self) -> (&str, &str) {
        (&self.identity.account, &self.identity.pool)
    }

    fn from_provider(
        account: Option<&str>,
        pool: &str,
        weekly: bool,
        usage: Option<f64>,
        ends_at: Option<i64>,
        at: i64,
    ) -> Option<Self> {
        let account = account.map(str::trim).filter(|id| !id.is_empty())?;
        let window = if weekly && usage.is_some_and(|used| (0.0..=100.0).contains(&used)) {
            ends_at.and_then(|end| Window::observed(end, at))
        } else {
            None
        };
        Some(Self {
            identity: Identity {
                account: account.into(),
                pool: pool.into(),
            },
            window,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Evidence {
    pool: String,
    prior_ended_at: i64,
    new_ends_at: i64,
    observed_at: i64,
    #[serde(default)]
    prior_observed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivationWindow {
    pub account: String,
    pub pool: String,
    pub ends_at: i64,
    pub prior_observed_at: i64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    observed_at: Option<i64>,
    identity: Option<Identity>,
    window: Option<Window>,
    #[serde(default)]
    window_observed_at: Option<i64>,
    rollover: Option<Evidence>,
}

#[derive(Default)]
pub(crate) struct Tracker {
    saved: Saved,
    checked_identity: bool,
    latest_activation: Option<(i64, ActivationWindow)>,
    pending_probe: Option<(uuid::Uuid, i64)>,
}

fn path(config: &ConfigManager, provider: Provider) -> PathBuf {
    config
        .runtime_dir()
        .join(format!("weekly-window-{}.json", provider.key()))
}

impl Tracker {
    pub(crate) fn load(config: &ConfigManager, provider: Provider) -> Self {
        Self {
            saved: agent_bridge::read_json(&path(config, provider)).unwrap_or_default(),
            ..Self::default()
        }
    }

    pub(crate) fn evidence(&self) -> Option<Evidence> {
        self.checked_identity
            .then(|| self.saved.rollover.clone())
            .flatten()
    }

    pub(crate) fn reset(&mut self, config: &ConfigManager, provider: Provider) -> io::Result<()> {
        *self = Self::default();
        match fs::remove_file(path(config, provider)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub(crate) fn record(
        &mut self,
        config: &ConfigManager,
        provider: Provider,
        reading: Option<Reading>,
        at: i64,
        now: i64,
    ) -> io::Result<Option<ActivationWindow>> {
        if sample_is_fresh(at, now) && self.saved.observed_at.is_none_or(|previous| at >= previous)
        {
            self.pending_probe = None;
        }
        self.record_inner(config, provider, reading, at, now, false)
    }

    pub(crate) fn withdraw_for_probe(
        &mut self,
        config: &ConfigManager,
        at: i64,
        now: i64,
    ) -> io::Result<Option<uuid::Uuid>> {
        if !sample_is_fresh(at, now) || self.saved.observed_at.is_some_and(|previous| at < previous)
        {
            return Ok(None);
        }
        // There can be two reads within one Unix second. An anonymous current
        // response still withdraws delivery, even if its timestamp ties the last read.
        self.latest_activation = None;
        self.checked_identity = false;
        self.record(config, Provider::Antigravity, None, at, now)?;
        let token = uuid::Uuid::new_v4();
        self.pending_probe = Some((token, at));
        Ok(Some(token))
    }

    pub(crate) fn finish_probe(
        &mut self,
        config: &ConfigManager,
        token: uuid::Uuid,
        reading: Reading,
        at: i64,
        now: i64,
    ) -> io::Result<Option<ActivationWindow>> {
        if !self
            .pending_probe
            .is_some_and(|(current, floor)| current == token && at >= floor)
        {
            return Ok(None);
        }
        self.pending_probe = None;
        self.record_inner(config, Provider::Antigravity, Some(reading), at, now, true)
    }

    fn record_inner(
        &mut self,
        config: &ConfigManager,
        provider: Provider,
        reading: Option<Reading>,
        at: i64,
        now: i64,
        accept_tie: bool,
    ) -> io::Result<Option<ActivationWindow>> {
        let previous_at = self.saved.observed_at;
        if !sample_is_fresh(at, now)
            || previous_at.is_some_and(|previous| {
                (!accept_tie && at == previous) || at < previous.saturating_sub(WINDOW_JITTER_SECS)
            })
        {
            return Ok(None);
        }
        let older = previous_at.is_some_and(|previous| at < previous);
        if older {
            // A small clock correction can explain a rollover for the same identity.
            // It must never replace newer identity or delivery evidence.
            let historical_rollover = self.checked_identity
                && self.latest_activation.is_none()
                && reading.as_ref().is_some_and(|reading| {
                    self.saved.identity.as_ref() == Some(&reading.identity)
                        && reading
                            .window
                            .zip(self.saved.window)
                            .is_some_and(|(window, previous)| window.rolls_over(previous, at))
                });
            if !historical_rollover {
                return Ok(None);
            }
        }
        let mut next = self.saved.clone();
        next.observed_at = Some(previous_at.map_or(at, |previous| previous.max(at)));
        let identity_seen = reading.is_some();
        let sample_window = reading.as_ref().and_then(|sample| sample.window);
        match reading {
            Some(reading) if next.identity.as_ref() == Some(&reading.identity) => {
                if let Some(window) = reading.window {
                    if let Some(previous) = next.window {
                        let crossed = window.rolls_over(previous, at);
                        if crossed {
                            next.rollover = Some(Evidence {
                                pool: reading.identity.pool,
                                prior_ended_at: previous.ends_at,
                                new_ends_at: window.ends_at,
                                observed_at: at,
                                prior_observed_at: next.window_observed_at,
                            });
                        }
                        if crossed || (at < previous.ends_at && window.ends_at >= previous.ends_at)
                        {
                            next.window = Some(window);
                            next.window_observed_at = Some(at);
                        } else if at < previous.ends_at
                            && same_deadline(window.ends_at, previous.ends_at)
                        {
                            next.window_observed_at = Some(at);
                        }
                    } else {
                        next.window = Some(window);
                        next.window_observed_at = Some(at);
                    }
                }
            }
            Some(reading) => {
                next.identity = Some(reading.identity);
                next.window = reading.window;
                next.window_observed_at = next.window.map(|_| at);
                next.rollover = None;
            }
            // Without an identity, hide history and withdraw delivery until the
            // next confirmed reading. The previous identity has not changed.
            None => {}
        }
        if let Err(error) = agent_bridge::write_json_atomic(&path(config, provider), &next) {
            *self = Self::default();
            return Err(error);
        }
        self.saved = next;
        self.checked_identity = identity_seen;
        // History tolerates small clock corrections. Delivery requires a new
        // observation so an older reply cannot restore a withdrawn window.
        self.latest_activation = if !older {
            self.activation_window(sample_window, at)
                .map(|window| (at, window))
        } else {
            None
        };
        Ok(self.current_activation(now))
    }

    pub(crate) fn confirm_codex_preflight(
        &mut self,
        window: &ActivationWindow,
        quota: Option<RawCodexUsage>,
        now: i64,
    ) -> bool {
        if !self.still_current(window, now) {
            return false;
        }
        let at = quota.as_ref().map_or(now, |raw| raw.fetched_at);
        if !sample_is_fresh(at, now) || self.saved.observed_at.is_some_and(|last| last > at) {
            return false;
        }
        if quota
            .as_ref()
            .and_then(Reading::codex)
            .is_some_and(|reading| reading.confirms_activation(window, at, now))
        {
            return true;
        }
        // Keep rollover history, but require a strictly newer poll after a conflicting
        // preflight. Eligibility is in-memory only and never restored on restart.
        self.latest_activation = None;
        self.saved.observed_at = Some(at);
        false
    }

    pub(crate) fn still_current(&self, window: &ActivationWindow, now: i64) -> bool {
        self.current_activation(now).as_ref() == Some(window)
    }

    pub(crate) fn current_activation(&self, now: i64) -> Option<ActivationWindow> {
        let (at, window) = self.latest_activation.as_ref()?;
        (sample_is_fresh(*at, now) && now < window.ends_at).then(|| window.clone())
    }

    fn activation_window(&self, sample: Option<Window>, at: i64) -> Option<ActivationWindow> {
        let sample = sample?;
        let rollover = self.saved.rollover.as_ref()?;
        let identity = self.saved.identity.as_ref()?;
        let prior_observed_at = rollover.prior_observed_at?;
        // A locally elapsed timer and a prematurely reported rollover never submit a prompt.
        (at >= rollover.prior_ended_at && same_deadline(sample.ends_at, rollover.new_ends_at)).then(
            || ActivationWindow {
                account: identity.account.clone(),
                pool: identity.pool.clone(),
                ends_at: rollover.new_ends_at,
                prior_observed_at,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::QuotaSnapshot;
    use serde_json::json;

    const END: i64 = 1_800_000_000;

    #[test]
    fn preflight_uses_observer_jitter_without_relaxing_identity_or_freshness() {
        let activation = ActivationWindow {
            account: "account-a".into(),
            pool: "gemini".into(),
            ends_at: END,
            prior_observed_at: END - WEEK_SECONDS - 1,
        };
        let at = END - 600;
        let reading = |account, pool, deadline| {
            Reading::from_provider(Some(account), pool, true, Some(30.0), Some(deadline), at)
                .unwrap()
        };
        for (offset, matches) in [
            (-121, false),
            (-120, true),
            (-1, true),
            (1, true),
            (120, true),
            (121, false),
        ] {
            assert_eq!(
                reading("account-a", "gemini", END + offset).confirms_activation(
                    &activation,
                    at,
                    at + 30
                ),
                matches,
                "offset {offset}"
            );
        }
        assert!(!reading("account-b", "gemini", END).confirms_activation(&activation, at, at));
        assert!(!reading("account-a", "argon", END).confirms_activation(&activation, at, at));
        assert!(!reading("account-a", "gemini", END).confirms_activation(&activation, at, at + 31));
        assert!(!reading("account-a", "gemini", END).confirms_activation(&activation, at, at - 1));
        let almost_elapsed = Reading::from_provider(
            Some("account-a"),
            "gemini",
            true,
            Some(30.0),
            Some(END - 1),
            END - 2,
        )
        .unwrap();
        assert!(!almost_elapsed.confirms_activation(&activation, END - 2, END - 1));
    }

    fn config() -> ConfigManager {
        ConfigManager::with_runtime_dir(
            std::env::temp_dir().join(format!("weekly-window-{}", uuid::Uuid::new_v4())),
        )
    }

    fn codex(account: Option<&str>, end: Option<i64>, at: i64) -> RawCodexUsage {
        RawCodexUsage {
            account_id: account.map(str::to_owned),
            five_hour: QuotaSnapshot::default(),
            weekly: QuotaSnapshot {
                used_percent: Some(30.0),
                resets_at: end,
                window_duration_mins: Some(WEEK_MINUTES),
            },
            credits_display: String::new(),
            credits_balance: None,
            has_credits: false,
            fetched_at: at,
            antigravity_weekly: None,
            quota_pool: None,
            notification_five_hour: None,
        }
    }

    fn use_codex(tracker: &mut Tracker, config: &ConfigManager, raw: RawCodexUsage, now: i64) {
        tracker
            .record(
                config,
                Provider::Codex,
                Reading::codex(&raw),
                raw.fetched_at,
                now,
            )
            .unwrap();
    }

    #[test]
    fn codex_preflight_requires_current_week_and_withdraws_conflicting_evidence() {
        let config = config();
        let end = END + WEEK_SECONDS;
        let at = END + 300;
        for (deadline, accepted) in [
            (None, false),
            (Some(END), false),
            (Some(end - 121), false),
            (Some(end - 120), true),
            (Some(end), true),
            (Some(end + 120), true),
            (Some(end + 121), false),
        ] {
            let mut tracker = Tracker::default();
            let sample = |deadline, at| codex(Some("a"), deadline, at);
            use_codex(&mut tracker, &config, sample(Some(END), END - 1), END - 1);
            use_codex(&mut tracker, &config, sample(Some(end), at), at);
            let window = tracker.current_activation(at).unwrap();
            assert_eq!(
                tracker.confirm_codex_preflight(&window, Some(sample(deadline, at + 1)), at + 1),
                accepted,
                "{deadline:?}"
            );
            if !accepted {
                assert!(!tracker.still_current(&window, at + 1));
                // Neither another queued attempt nor a tied poll can restore the claim.
                assert!(!tracker.confirm_codex_preflight(
                    &window,
                    Some(sample(Some(end), at + 1)),
                    at + 1
                ));
                use_codex(&mut tracker, &config, sample(Some(end), at + 1), at + 1);
                assert!(!tracker.still_current(&window, at + 1));
                use_codex(&mut tracker, &config, sample(Some(end), at + 2), at + 2);
                assert!(tracker.confirm_codex_preflight(
                    &window,
                    Some(sample(Some(end), at + 2)),
                    at + 2
                ));
            }
            // A different account in the same second also withdraws eligibility.
            assert!(!tracker.confirm_codex_preflight(
                &window,
                Some(codex(Some("b"), Some(end), at + 2)),
                at + 2
            ));
            assert!(!tracker.still_current(&window, at + 2));
        }
        fs::remove_dir_all(config.runtime_dir()).unwrap();
    }

    #[test]
    fn anonymous_sample_withdraws_immediately_and_only_its_current_probe_can_restore() {
        let config = config();
        let provider = Provider::Antigravity;
        let mut tracker = Tracker::load(&config, provider);
        let reading = |end, at| {
            Reading::from_provider(Some("account"), "gemini", true, Some(30.0), Some(end), at)
                .unwrap()
        };
        let next = END + WEEK_SECONDS;
        tracker
            .record(
                &config,
                provider,
                Some(reading(END, END - 1)),
                END - 1,
                END - 1,
            )
            .unwrap();
        let window = tracker
            .record(
                &config,
                provider,
                Some(reading(next, END + 1)),
                END + 1,
                END + 1,
            )
            .unwrap()
            .unwrap();
        let first = tracker
            .withdraw_for_probe(&config, END + 1, END + 1)
            .unwrap()
            .unwrap();
        assert!(!tracker.still_current(&window, END + 1));
        assert!(
            !tracker.still_current(&window, END + 2),
            "failed or unfinished probe must not leave eligibility"
        );
        assert!(tracker.evidence().is_none());
        let second = tracker
            .withdraw_for_probe(&config, END + 2, END + 2)
            .unwrap()
            .unwrap();
        assert!(tracker
            .finish_probe(&config, first, reading(next, END + 3), END + 3, END + 3)
            .unwrap()
            .is_none());
        assert!(tracker
            .finish_probe(&config, second, reading(next, END + 1), END + 1, END + 2)
            .unwrap()
            .is_none());
        let restored = tracker
            .finish_probe(&config, second, reading(next, END + 2), END + 2, END + 2)
            .unwrap();
        assert_eq!(restored, Some(window.clone()));
        let third = tracker
            .withdraw_for_probe(&config, END + 3, END + 3)
            .unwrap()
            .unwrap();
        tracker
            .record(&config, provider, None, END + 3, END + 3)
            .unwrap();
        assert!(tracker
            .finish_probe(&config, third, reading(next, END + 3), END + 3, END + 3)
            .unwrap()
            .is_none());
        assert!(!tracker.still_current(&window, END + 3));
        fs::remove_dir_all(config.runtime_dir()).unwrap();
    }

    #[test]
    fn verifies_a_rollover_once_across_restart_and_preserves_a_baseline_through_read_gaps() {
        let config = config();
        let mut tracker = Tracker::load(&config, Provider::Codex);
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(END), END - 2),
            END - 2,
        );
        assert_eq!(tracker.evidence(), None);
        let mut tracker = Tracker::load(&config, Provider::Codex);
        // Time passing and unusable readouts do not produce an event.
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(END), END + 30),
            END + 30,
        );
        let mut idle = codex(Some("account"), None, END + 31);
        idle.weekly.used_percent = Some(0.0);
        use_codex(&mut tracker, &config, idle, END + 31);
        assert_eq!(tracker.evidence(), None);
        let next = codex(Some("account"), Some(END + WEEK_SECONDS), END + 60);
        use_codex(&mut tracker, &config, next.clone(), END + 60);
        let event = tracker.evidence().unwrap();
        assert_eq!(event.prior_ended_at, END);
        assert_eq!(event.new_ends_at, END + WEEK_SECONDS);
        assert_eq!(event.observed_at, END + 60);
        use_codex(&mut tracker, &config, next, END + 61);
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(END + WEEK_SECONDS), END + 90),
            END + 90,
        );
        assert_eq!(tracker.evidence(), Some(event.clone()));
        let mut after_restart = Tracker::load(&config, Provider::Codex);
        assert_eq!(after_restart.evidence(), None);
        use_codex(
            &mut after_restart,
            &config,
            codex(Some("account"), Some(END + WEEK_SECONDS), END + 100),
            END + 100,
        );
        assert_eq!(after_restart.evidence(), Some(event));
        fs::remove_dir_all(config.runtime_dir()).unwrap();
    }

    #[test]
    fn rollover_accepts_small_reset_jitter_and_a_backward_clock_step() {
        for jitter in [-30, -1, 1, 30] {
            let config = config();
            let mut tracker = Tracker::load(&config, Provider::Codex);
            use_codex(
                &mut tracker,
                &config,
                codex(Some("account"), Some(END), END - 1),
                END - 1,
            );
            let at = END - 2;
            let next_end = END + WEEK_SECONDS + jitter;
            use_codex(
                &mut tracker,
                &config,
                codex(Some("account"), Some(next_end), at),
                at,
            );
            let evidence = tracker.evidence().expect("new weekly window");
            assert_eq!(evidence.prior_ended_at, END);
            assert_eq!(evidence.new_ends_at, next_end);
            fs::remove_dir_all(config.runtime_dir()).unwrap();
        }
    }

    #[test]
    fn excludes_stale_future_overlapping_and_wrong_account_readings() {
        let config = config();
        let mut tracker = Tracker::load(&config, Provider::Codex);
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(END), END - 2),
            END - 2,
        );
        let next_end = END + WEEK_SECONDS;
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(next_end), END + 1),
            END + 80,
        );
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(next_end), END + 81),
            END + 80,
        );
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(END + 100), END + 90),
            END + 90,
        );
        assert!(tracker.evidence().is_none());
        use_codex(
            &mut tracker,
            &config,
            codex(Some("account"), Some(next_end), END + 100),
            END + 100,
        );
        assert!(tracker.evidence().is_some());
        use_codex(
            &mut tracker,
            &config,
            codex(None, Some(next_end), END + 101),
            END + 101,
        );
        assert!(tracker.evidence().is_none());
        use_codex(
            &mut tracker,
            &config,
            codex(Some("other"), Some(next_end), END + 102),
            END + 102,
        );
        assert!(tracker.evidence().is_none());
        tracker.reset(&config, Provider::Codex).unwrap();
        assert!(!path(&config, Provider::Codex).exists());
        fs::remove_dir_all(config.runtime_dir()).unwrap();
    }

    #[test]
    fn antigravity_requires_reported_identity_and_rebaselines_on_pool_changes() {
        let config = config();
        let mut tracker = Tracker::load(&config, Provider::Antigravity);
        let raw = |at: i64, end: i64, model: &str, account: Option<&str>| -> Snapshot {
            serde_json::from_value(json!({
                "schemaVersion": 1,
                "activeModelId": model,
                "accountId": account,
                "capturedAt": at,
                "gemini": {"weekly": {"usedPercent": 26.0, "resetsAt": end}},
                "thirdParty": {"weekly": {"usedPercent": 32.0, "resetsAt": end}}
            }))
            .unwrap()
        };
        let mut observe = |sample: Snapshot| {
            tracker
                .record(
                    &config,
                    Provider::Antigravity,
                    Reading::antigravity(&sample, PoolKind::Auto),
                    sample.captured_at,
                    sample.captured_at,
                )
                .unwrap()
        };
        observe(raw(END - 5, END, "gemini", Some("a")));
        observe(raw(END + 60, END + WEEK_SECONDS, "gpt", Some("a")));
        observe(raw(END + 61, END + WEEK_SECONDS, "gemini", Some("a")));
        assert_eq!(tracker.evidence(), None);
        let unknown = raw(END + 62, END + WEEK_SECONDS, "unrecognized", Some("a"));
        assert!(Reading::antigravity(&unknown, PoolKind::Auto).is_none());
        let missing_account = raw(END + 63, END + WEEK_SECONDS, "gemini", None);
        assert!(Reading::antigravity(&missing_account, PoolKind::Gemini).is_none());
        assert_eq!(
            Tracker::load(&config, Provider::Codex).saved.observed_at,
            None
        );
        fs::remove_dir_all(config.runtime_dir()).unwrap();
    }
    #[test]
    fn activation_requires_a_current_new_window_and_never_uses_an_early_sample() {
        let mut tracker = Tracker::default();
        let config = config();
        let provider = Provider::Codex;
        let record = |tracker: &mut Tracker, sample_at, end| {
            tracker
                .record(
                    &config,
                    provider,
                    Reading::codex(&codex(Some("acct"), Some(end), sample_at)),
                    sample_at,
                    sample_at,
                )
                .unwrap()
        };
        assert!(record(&mut tracker, END - 60, END).is_none());
        assert!(record(&mut tracker, END - 3, END + WEEK_SECONDS).is_none());
        let delivered = record(&mut tracker, END + 1, END + WEEK_SECONDS).unwrap();
        assert_eq!(delivered.prior_observed_at, END - 60);
        assert!(tracker.still_current(&delivered, END + 1));
        assert!(!tracker.still_current(&delivered, END + MAX_SAMPLE_AGE + 2));
        assert!(tracker
            .record(
                &config,
                provider,
                Reading::codex(&codex(Some("different"), Some(END + WEEK_SECONDS), END + 3)),
                END + 3,
                END + 3
            )
            .unwrap()
            .is_none());
        assert!(!tracker.still_current(&delivered, END + 4));
    }

    #[test]
    fn a_newer_incomplete_or_conflicting_weekly_sample_withdraws_delivery() {
        let config = config();
        let provider = Provider::Dsh;
        let mut tracker = Tracker::load(&config, provider);
        let observe = |tracker: &mut Tracker, sample_at, end, now| {
            tracker
                .record(
                    &config,
                    provider,
                    Reading::codex(&codex(Some("same-account"), end, sample_at)),
                    sample_at,
                    now,
                )
                .unwrap()
        };
        let end = END + WEEK_SECONDS;
        assert!(observe(&mut tracker, END - 60, Some(END), END - 60).is_none());
        let ready = observe(&mut tracker, END + 1, Some(end), END + 1).unwrap();

        assert!(observe(&mut tracker, END + 3, None, END + 3).is_none());
        assert!(tracker.evidence().is_some());
        assert!(!tracker.still_current(&ready, END + 3));
        assert!(observe(&mut tracker, END + 2, Some(end), END + 3).is_none());
        assert!(tracker.current_activation(END + 3).is_none());
        assert_eq!(
            observe(&mut tracker, END + 4, Some(end), END + 4),
            Some(ready.clone())
        );

        assert!(observe(&mut tracker, END + 5, Some(end - 600), END + 5).is_none());
        assert!(!tracker.still_current(&ready, END + 5));
        let mut tracker = Tracker::load(&config, provider);
        assert!(tracker.current_activation(END + 6).is_none());
        assert_eq!(
            observe(&mut tracker, END + 6, Some(end), END + 6),
            Some(ready)
        );
        fs::remove_dir_all(config.runtime_dir()).unwrap();
    }

    #[test]
    fn late_identity_cannot_erase_a_rollover_and_anonymous_gaps_require_fresh_confirmation() {
        let config = config();
        let provider = Provider::Dsh;
        let mut tracker = Tracker::load(&config, provider);
        let observe = |tracker: &mut Tracker, account, at, end, now| {
            tracker
                .record(
                    &config,
                    provider,
                    Reading::codex(&codex(account, Some(end), at)),
                    at,
                    now,
                )
                .unwrap()
        };
        let end = END + WEEK_SECONDS;
        assert!(observe(&mut tracker, Some("account"), END - 10, END, END - 10).is_none());
        let ready = observe(&mut tracker, Some("account"), END + 4, end, END + 4).unwrap();
        assert!(observe(&mut tracker, Some("other"), END + 3, end, END + 5).is_none());
        assert!(tracker.still_current(&ready, END + 5));

        assert!(observe(&mut tracker, None, END + 6, end, END + 6).is_none());
        assert!(tracker.evidence().is_none());
        assert!(!tracker.still_current(&ready, END + 6));

        let mut tracker = Tracker::load(&config, provider);
        assert!(observe(&mut tracker, Some("account"), END + 5, end, END + 7).is_none());
        assert_eq!(
            observe(&mut tracker, Some("account"), END + 8, end, END + 8),
            Some(ready)
        );
        assert!(observe(&mut tracker, Some("other"), END + 9, end, END + 9).is_none());
        assert!(tracker.evidence().is_none());
        let resolved = config.runtime_dir().canonicalize().unwrap();
        assert_eq!(
            resolved.parent(),
            Some(std::env::temp_dir().canonicalize().unwrap().as_path())
        );
        fs::remove_dir_all(resolved).unwrap();
    }
}
