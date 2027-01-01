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
// Require independent polls, not two calls during one refresh. Allow one
// missed poll even at the longest supported (hourly) refresh interval.
const EARLY_CONFIRM_SECS: i64 = 15;
const EARLY_MAX_GAP_SECS: i64 = 2 * 3600;
const EARLY_MAX_USED_PERCENT: f64 = 5.0;
const EARLY_MIN_DROP_POINTS: f64 = 5.0;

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

    // Before the first use the service may return `now + 7 days` on every
    // request. Only a previously unused, rolling window can follow that clock.
    fn follows_idle(self, previous: Self, previous_at: i64) -> bool {
        same_deadline(previous.starts_at, previous_at)
            && self.ends_at > previous.ends_at
            && self.starts_at >= previous_at.saturating_sub(WINDOW_JITTER_SECS)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    account: String,
    pool: String,
}

pub(crate) struct Reading {
    /// Taken under the source commit gate, before the confirmed rollover is saved.
    pub(crate) message_key: Option<String>,
    identity: Identity,
    window: Option<Window>,
    used: Option<f64>,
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

    fn from_provider(
        account: Option<&str>,
        pool: &str,
        weekly: bool,
        usage: Option<f64>,
        ends_at: Option<i64>,
        at: i64,
    ) -> Option<Self> {
        let account = account.map(str::trim).filter(|id| !id.is_empty())?;
        let used = usage.filter(|used| weekly && (0.0..=100.0).contains(used));
        let window = used.and(ends_at).and_then(|end| Window::observed(end, at));
        Some(Self {
            message_key: None,
            identity: Identity {
                account: account.into(),
                pool: pool.into(),
            },
            window,
            used,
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
    /// For early replacements we know the first observation, not an exact reset time.
    #[serde(default)]
    early: bool,
    #[serde(default)]
    prior_observed_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActivationWindow {
    pub detected_at: i64,
    pub message_key: Option<String>,
    pub account: String,
    pub pool: String,
    /// First confirmed deadline, stable across idle drift and legacy receipts.
    pub cycle_id: i64,
    /// Actual deadline for this poll, including any idle drift, for preflight.
    pub ends_at: i64,
    pub prior_observed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EarlyWindow {
    window: Window,
    observed_at: i64,
    idle: bool,
}

impl EarlyWindow {
    fn first(previous: Option<Self>, window: Window, used: f64, at: i64) -> Self {
        previous.filter(|first| first.matches(window, at)).unwrap_or(Self {
            window,
            observed_at: at,
            idle: used == 0.0,
        })
    }

    fn waiting(&self, at: i64) -> bool {
        at.saturating_sub(self.observed_at) < EARLY_CONFIRM_SECS
    }

    /// Reminders keep their own reset semantics and timers. Only a large
    /// early shift to a low-usage week needs the same corroboration as activation.
    pub(crate) fn pending_reminder(
        previous: Option<Self>, old_end: i64, new_end: i64, used: f64, at: i64,
    ) -> Option<Self> {
        if at >= old_end || new_end <= old_end.saturating_add(WINDOW_JITTER_SECS)
            || !(0.0..=EARLY_MAX_USED_PERCENT).contains(&used)
        {
            return None;
        }
        let first = Self::first(previous, Window::observed(new_end, at)?, used, at);
        first.waiting(at).then_some(first)
    }

    fn matches(&self, window: Window, at: i64) -> bool {
        (0..=EARLY_MAX_GAP_SECS).contains(&at.saturating_sub(self.observed_at))
            && (same_deadline(window.ends_at, self.window.ends_at)
                || (self.idle && window.follows_idle(self.window, self.observed_at)))
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    observed_at: Option<i64>,
    identity: Option<Identity>,
    window: Option<Window>,
    #[serde(default)]
    window_observed_at: Option<i64>,
    #[serde(default)]
    window_used: Option<f64>,
    #[serde(default)]
    early: Option<EarlyWindow>,
    #[serde(default)]
    cycle_id: Option<i64>,
    rollover: Option<Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rollover_message_key: Option<String>,
}

impl Saved {
    fn baseline(&mut self, window: Window, used: f64, at: i64) {
        self.window = Some(window);
        self.window_observed_at = Some(at);
        self.window_used = Some(used);
        self.early = None;
    }

    fn observe(&mut self, reading: &Reading, at: i64, historical: bool) {
        let (Some(window), Some(used)) = (reading.window, reading.used) else {
            self.early = None;
            return;
        };
        let Some(previous) = self.window else {
            self.baseline(window, used, at);
            return;
        };
        let candidate = self.early.take();
        // Before cycle IDs, idle polls could advance `window` without advancing
        // `rollover`. Require the initial and last deadlines to look idle, plus
        // a new zero reading, before recovering that existing event.
        let legacy_idle = self.window_used.is_none()
            && self.cycle_id.is_none()
            && used == 0.0
            && self.rollover.as_ref().is_some_and(|event| {
                same_deadline(
                    event.new_ends_at.saturating_sub(WEEK_SECONDS),
                    event.observed_at,
                ) && previous.ends_at >= event.new_ends_at
                    && previous.starts_at < event.new_ends_at
            });
        let prior_ended_at =
            if window.rolls_over(previous, at) && (at >= previous.ends_at || historical) {
                previous.ends_at
            } else if at < previous.ends_at
                && (self.window_used == Some(0.0) || legacy_idle)
                && self
                    .window_observed_at
                    .is_some_and(|last| window.follows_idle(previous, last))
            {
                if let Some(event) = self.rollover.as_mut().filter(|event| {
                    legacy_idle || same_deadline(event.new_ends_at, previous.ends_at)
                }) {
                    self.cycle_id.get_or_insert(event.new_ends_at);
                    event.new_ends_at = window.ends_at;
                }
                self.baseline(window, used, at);
                return;
            } else if at < previous.ends_at && same_deadline(window.ends_at, previous.ends_at) {
                // Never turn an already used week back into a floating idle week.
                self.window_used = Some(self.window_used.unwrap_or(used).max(used));
                self.window_observed_at = Some(at);
                return;
            } else if self.is_early_drop(window, used, previous) {
                // An early replacement must agree with another low reading. A
                // flash back to the old window discards this candidate, not the
                // trusted baseline. Never wait for a superseded future deadline.
                let first = EarlyWindow::first(candidate, window, used, at);
                if first.waiting(at) {
                    self.early = Some(first);
                    return;
                }
                previous.ends_at.min(first.observed_at)
            } else {
                return;
            };
        self.rollover_message_key = reading.message_key.clone();
        self.rollover = Some(Evidence {
            pool: reading.identity.pool.clone(),
            early: prior_ended_at < previous.ends_at,
            prior_ended_at,
            new_ends_at: window.ends_at,
            observed_at: at,
            prior_observed_at: self.window_observed_at,
        });
        self.cycle_id = Some(window.ends_at);
        self.baseline(window, used, at);
    }

    fn is_early_drop(&self, window: Window, used: f64, previous: Window) -> bool {
        window.ends_at > previous.ends_at.saturating_add(WINDOW_JITTER_SECS)
            && used <= EARLY_MAX_USED_PERCENT
            && self
                .window_used
                .is_some_and(|old| old - used >= EARLY_MIN_DROP_POINTS)
            && self
                .window_observed_at
                .is_some_and(|last| window.starts_at >= last.saturating_sub(WINDOW_JITTER_SECS))
    }
}

#[derive(Default)]
pub(crate) struct Tracker {
    saved: Saved,
    checked_identity: bool,
    identity_updated: bool,
    latest_activation: Option<(i64, ActivationWindow)>,
    pending_probe: Option<(uuid::Uuid, i64)>,
}

fn path(config: &ConfigManager, provider: Provider) -> PathBuf {
    config
        .runtime_dir()
        .join(format!("weekly-window-{}.json", provider.key()))
}

impl Tracker {
    /// A verified reconnect can reuse observations but never the previous
    /// worker's live delivery eligibility, probe or checked identity.
    pub(crate) fn reconnected(&self) -> Self {
        Self {
            saved: self.saved.clone(),
            ..Self::default()
        }
    }

    pub(crate) fn load(config: &ConfigManager, provider: Provider) -> Self {
        Self {
            saved: agent_bridge::read_json(&path(config, provider)).unwrap_or_default(),
            ..Self::default()
        }
    }

    pub(crate) fn take_identity_update(&mut self) -> Option<(&str, &str)> {
        if !std::mem::take(&mut self.identity_updated) { return None; }
        let verified = self.saved.identity.as_ref()?;
        Some((&verified.account, &verified.pool))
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
            || previous_at.is_some_and(|previous| at < previous.saturating_sub(WINDOW_JITTER_SECS))
        {
            return Ok(None);
        }
        if !accept_tie && previous_at == Some(at) {
            // A second poll can invalidate, but cannot confirm or restore,
            // the first one within the same integer timestamp.
            if self.latest_activation.as_ref().is_some_and(|(_, window)| {
                !reading
                    .as_ref()
                    .is_some_and(|read| read.confirms_activation(window, at, now))
            }) {
                self.latest_activation = None;
            }
            if let Some(first) = &self.saved.early {
                // Do not count a disputed sample as the first half of a reset,
                // even if the application restarts before the next poll.
                let agrees = reading.as_ref().is_some_and(|sample| {
                    let (Some(window), Some(used), Some(previous)) =
                        (sample.window, sample.used, self.saved.window)
                    else {
                        return false;
                    };
                    self.saved.identity.as_ref() == Some(&sample.identity)
                        && first.matches(window, at)
                        && self.saved.is_early_drop(window, used, previous)
                });
                if !agrees {
                    let mut next = self.saved.clone();
                    next.early = None;
                    self.persist(config, provider, next)?;
                }
            }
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
        // Anonymous reads hide history and withdraw delivery but do not change
        // identity (an Antigravity target probe may still complete this read).
        if let Some(reading) = reading {
            if next.identity.as_ref() != Some(&reading.identity) {
                next = Saved {
                    observed_at: next.observed_at,
                    identity: Some(reading.identity.clone()),
                    ..Saved::default()
                };
            }
            next.observe(&reading, at, older);
        }
        self.persist(config, provider, next)?;
        self.checked_identity = identity_seen;
        self.identity_updated = identity_seen && !older;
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

    fn persist(
        &mut self,
        config: &ConfigManager,
        provider: Provider,
        next: Saved,
    ) -> io::Result<()> {
        if let Err(error) = agent_bridge::write_json_atomic(&path(config, provider), &next) {
            *self = Self::default();
            return Err(error);
        }
        self.saved = next;
        Ok(())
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
        // A locally elapsed timer or an unconfirmed early reading is not enough.
        (at >= rollover.prior_ended_at && same_deadline(sample.ends_at, rollover.new_ends_at)).then(
            || ActivationWindow {
                detected_at: rollover.observed_at,
                message_key: self.saved.rollover_message_key.clone(),
                account: identity.account.clone(),
                pool: identity.pool.clone(),
                cycle_id: self.saved.cycle_id.unwrap_or(rollover.new_ends_at),
                ends_at: sample.ends_at,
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
            detected_at: END - 800,
            message_key: None,
            account: "account-a".into(),
            pool: "gemini".into(),
            cycle_id: END,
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
            minimax: Default::default(),
            weekly_only: false,
            antigravity_weekly: None,
            quota_pool: None,
            notification_five_hour: None, captured_windows: None,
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

    fn poll(
        tracker: &mut Tracker,
        config: &ConfigManager,
        provider: Provider,
        at: i64,
        end: i64,
        used: f64,
    ) -> Option<ActivationWindow> {
        let reading = if provider == Provider::Antigravity {
            let snapshot: Snapshot = serde_json::from_value(json!({
                "schemaVersion": 1, "accountId": "acct", "capturedAt": at,
                "activeModelId": "gemini", "activeModelFromSample": true,
                "gemini": {"weekly": {"usedPercent": used, "resetsAt": end}}
            }))
            .unwrap();
            Reading::antigravity(&snapshot, PoolKind::Auto)
        } else {
            let mut raw = codex(Some("acct"), Some(end), at);
            raw.weekly.used_percent = Some(used);
            Reading::codex(&raw)
        };
        tracker.record(config, provider, reading, at, at).unwrap()
    }

    const SOURCES: [Provider; 3] = [Provider::Codex, Provider::Dsh, Provider::Antigravity];

    #[test]
    fn confirmed_rollover_keeps_the_original_message_key_even_after_restart() {
        let config = config();
        let provider = Provider::Antigravity;
        let mut tracker = Tracker::default();
        for (at, end, message) in [
            (END - 50, END, "before"),
            (END + 10, END + WEEK_SECONDS, "when-confirmed"),
            (END + 60, END + WEEK_SECONDS, "later"),
        ] {
            let mut reading = Reading::from_provider(Some("a"), "gemini", true, Some(30.0), Some(end), at).unwrap();
            reading.message_key = Some(message.into());
            let window = tracker.record(&config, provider, Some(reading), at, at).unwrap();
            assert_eq!(tracker.take_identity_update(), Some(("a", "gemini")));
            assert!(tracker.take_identity_update().is_none());
            if at > END {
                let window = window.unwrap();
                assert_eq!(window.detected_at, END + 10);
                assert_eq!(window.message_key.as_deref(), Some("when-confirmed"));
            }
            tracker = Tracker::load(&config, provider);
        }
        std::fs::remove_dir_all(config.runtime_dir()).unwrap();
    }

    #[test]
    fn weekly_flicker_cannot_erase_the_old_deadline_or_create_a_claim() {
        for provider in SOURCES {
            for lead in [121, 3600, 6 * 86400] {
                let config = config();
                let mut tracker = Tracker::default();
                let mut observe =
                    |at, end, used| poll(&mut tracker, &config, provider, at, end, used);
                let at = END - lead;
                assert!(observe(at - 60, END, 100.0).is_none());
                assert!(observe(at, at + WEEK_SECONDS, 0.0).is_none());
                assert!(observe(at + 60, END, 100.0).is_none());
                assert!(tracker.evidence().is_none());
                let mut tracker = Tracker::load(&config, provider);
                let event = poll(
                    &mut tracker,
                    &config,
                    provider,
                    END,
                    END + WEEK_SECONDS,
                    0.0,
                )
                .expect("normal expiry after a flicker");
                assert_eq!(event.prior_observed_at, at + 60);
                fs::remove_dir_all(config.runtime_dir()).unwrap();
            }
        }
    }

    #[test]
    fn weekly_early_reset_needs_two_consistent_low_readings_after_a_real_drop() {
        for provider in SOURCES {
            let config = config();
            let at = END - 144 * 3600;
            let end = at + WEEK_SECONDS;
            let mut tracker = Tracker::default();
            let mut observe = |at, end, used| poll(&mut tracker, &config, provider, at, end, used);
            assert!(observe(at - 600, END, 87.0).is_none());
            // Neither a changed boundary alone nor a lower percentage alone suffices.
            assert!(observe(at - 300, end - 300, 87.0).is_none());
            assert!(observe(at - 240, end - 300, 87.0).is_none());
            assert!(observe(at - 180, END, 0.0).is_none());
            assert!(observe(at - 120, END, 87.0).is_none());
            assert!(observe(at, end, 0.0).is_none());
            assert!(observe(at, end, 0.0).is_none());
            assert!(tracker.evidence().is_none());
            let mut tracker = Tracker::load(&config, provider);
            let event = poll(&mut tracker, &config, provider, at + 60, end + 60, 1.0)
                .expect("confirmed early reset");
            assert_eq!(event.prior_observed_at, at - 120);
            let evidence = tracker.evidence().unwrap();
            assert!(evidence.early);
            assert_eq!(evidence.prior_ended_at, at);
            assert_eq!(evidence.observed_at, at + 60);
            assert!(poll(&mut tracker, &config, provider, at + 120, END, 87.0).is_none());
            assert_eq!(
                poll(&mut tracker, &config, provider, at + 180, end + 60, 2.0),
                Some(event)
            );
            fs::remove_dir_all(config.runtime_dir()).unwrap();
        }
    }

    #[test]
    fn weekly_idle_drift_tracks_the_live_deadline_without_losing_retry_or_next_week() {
        for provider in SOURCES {
            let config = config();
            let mut tracker = Tracker::default();
            assert!(poll(&mut tracker, &config, provider, END - 60, END, 91.0).is_none());
            for offset in [0, 60, 120, 121, 180, 360, 3600] {
                let at = END + offset;
                let end = at + WEEK_SECONDS;
                let event = poll(&mut tracker, &config, provider, at, end, 0.0)
                    .unwrap_or_else(|| panic!("lost idle week at +{offset}s"));
                assert_eq!(event.prior_observed_at, END - 60);
                assert_eq!(event.cycle_id, END + WEEK_SECONDS);
                assert_eq!(event.ends_at, end);
                if provider == Provider::Codex {
                    let mut check = codex(Some("acct"), Some(end + 1), at + 1);
                    check.weekly.used_percent = Some(0.0);
                    assert!(tracker.confirm_codex_preflight(&event, Some(check), at + 1));
                }
                tracker = Tracker::load(&config, provider);
                assert!(tracker.current_activation(at).is_none());
            }
            let anchor = END + WEEK_SECONDS + 4200;
            let event = poll(&mut tracker, &config, provider, END + 4200, anchor, 1.0).unwrap();
            assert_eq!(event.prior_observed_at, END - 60);
            assert_eq!(event.cycle_id, END + WEEK_SECONDS);
            assert!(poll(
                &mut tracker,
                &config,
                provider,
                END + 4800,
                anchor + 600,
                1.0
            )
            .is_none());
            assert_eq!(
                poll(&mut tracker, &config, provider, END + 4900, anchor, 2.0),
                Some(event)
            );
            let next = poll(
                &mut tracker,
                &config,
                provider,
                anchor,
                anchor + WEEK_SECONDS,
                0.0,
            )
            .unwrap();
            assert_eq!(next.prior_observed_at, END + 4900);
            assert_eq!(next.cycle_id, anchor + WEEK_SECONDS);
            fs::remove_dir_all(config.runtime_dir()).unwrap();
        }
    }

    #[test]
    fn weekly_tied_conflicting_read_withdraws_the_queued_activation() {
        for provider in SOURCES {
            let config = config();
            let mut tracker = Tracker::default();
            assert!(poll(&mut tracker, &config, provider, END - 60, END, 86.0).is_none());
            let ready = poll(
                &mut tracker,
                &config,
                provider,
                END,
                END + WEEK_SECONDS,
                0.0,
            )
            .unwrap();
            assert!(poll(
                &mut tracker,
                &config,
                provider,
                END,
                END + WEEK_SECONDS,
                0.0
            )
            .is_none());
            assert!(tracker.still_current(&ready, END));
            assert!(poll(&mut tracker, &config, provider, END, END + 300, 86.0).is_none());
            assert!(!tracker.still_current(&ready, END));
            fs::remove_dir_all(config.runtime_dir()).unwrap();
        }
    }

    #[test]
    fn weekly_tied_flashback_cancels_the_pending_early_reset_across_restart() {
        for provider in SOURCES {
            let config = config();
            let mut tracker = Tracker::default();
            let at = END - 3600;
            let next = at + WEEK_SECONDS;
            assert!(poll(&mut tracker, &config, provider, at - 60, END, 95.0).is_none());
            assert!(poll(&mut tracker, &config, provider, at, next, 0.0).is_none());
            assert!(poll(&mut tracker, &config, provider, at, END, 95.0).is_none());
            let mut tracker = Tracker::load(&config, provider);
            assert!(poll(&mut tracker, &config, provider, at + 60, next, 0.0).is_none());
            assert!(poll(&mut tracker, &config, provider, at + 120, next, 1.0).is_some());
            fs::remove_dir_all(config.runtime_dir()).unwrap();
        }
    }

    #[test]
    fn weekly_old_saved_window_after_idle_drift_keeps_the_original_claim_key() {
        let config = config();
        let provider = Provider::Codex;
        let first_end = END + WEEK_SECONDS;
        // Old trackers moved window on each poll but kept the initial rollover intact.
        agent_bridge::write_json_atomic(
            &path(&config, provider),
            &json!({
                "identity": { "account": "acct", "pool": "codex" },
                "observedAt": END + 300, "windowObservedAt": END + 300,
                "window": {"startsAt": END + 300, "endsAt": first_end + 300},
                "rollover": {"pool": "codex", "priorEndedAt": END, "newEndsAt": first_end,
                             "observedAt": END, "priorObservedAt": END - 60}
            }),
        )
        .unwrap();
        let mut tracker = Tracker::load(&config, provider);
        assert!(tracker.current_activation(END + 300).is_none());
        let event = poll(
            &mut tracker,
            &config,
            provider,
            END + 360,
            first_end + 360,
            0.0,
        )
        .unwrap();
        assert_eq!(event.cycle_id, first_end);
        assert_eq!(event.ends_at, first_end + 360);
        fs::remove_dir_all(config.runtime_dir()).unwrap();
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
