//! Local quota usage history: what each provider's limits read over time.
//!
//! Every successful read passes through [`record_reading`], which keeps a line
//! only when a reading changed or a heartbeat is due. Lines are appended to
//! one JSONL file per series and calendar month. Disk retention is configured
//! independently of the History window's 90-day viewing range.
//! [`query`] turns a series into the timeline, daily consumption and window
//! summaries the History window draws.

pub mod query;
pub mod store;

use serde::{Deserialize, Serialize};

use crate::codex::{QuotaSnapshot, RawCodexUsage};
use crate::config::{OverlaySettings, Provider};

pub use store::Store;

/// The widest range a History window query covers.
pub const RETENTION_SECS: i64 = 90 * 24 * 60 * 60;
/// An unchanged reading is still written this often, so the charts can tell
/// an idle stretch from one where the app was off or reads were failing.
pub const HEARTBEAT_SECS: i64 = 30 * 60;
/// A reading captured longer ago than this is a stale snapshot (an idle
/// statusline or bridge file), not a fresh observation, and is not recorded.
pub const MAX_READING_AGE_SECS: i64 = 10 * 60;
/// Allow the same small clock skew as reset notifications.
const FUTURE_SKEW_SECS: i64 = 5;

/// One quota window as recorded: used percent and, when known, its reset time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowReading {
    pub u: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r: Option<i64>,
}

/// One line of a history file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// When the provider reported the reading (`fetched_at`), Unix seconds.
    pub t: i64,
    /// A short hash of the account identity, so an account switch starts a
    /// new series segment without storing the identifier itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acct: Option<String>,
    /// Antigravity's effective quota pool for this reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
    /// Five-hour window.
    #[serde(default)]
    pub fh: Option<WindowReading>,
    /// Historical weekly series. Separate legacy Argon samples stay in `ar`.
    #[serde(default)]
    pub wk: Option<WindowReading>,
    /// Antigravity's Argon weekly (WTU) window, while agy still reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ar: Option<WindowReading>,
}

/// Reset times this close are one reset time read twice.
const RESET_JITTER_SECS: i64 = 60;

impl WindowReading {
    fn same_as(self, other: WindowReading) -> bool {
        self.u == other.u
            && match (self.r, other.r) {
                (Some(a), Some(b)) => (a - b).abs() <= RESET_JITTER_SECS,
                (a, b) => a == b,
            }
    }

    /// The reading as the history compares it. A 0% window has no reset: no
    /// window is in use, and the reset providers report for it means
    /// nothing. Codex reports one a full window from every read, so it
    /// slides forward each poll; agy reports one, then none, after a reset.
    /// Claude publishes whole-minute resets but reads them back a second
    /// early now and then.
    fn normalized(self, provider: Provider) -> WindowReading {
        let r = self.r.filter(|_| self.u > 0.0);
        let r = r.map(|r| if provider == Provider::Claude { (r + 30).div_euclid(60) * 60 } else { r });
        WindowReading { u: self.u, r }
    }
}

impl Record {
    /// True when nothing a chart would draw differs from `other`.
    pub fn same_reading(&self, other: &Record) -> bool {
        let same = |a: Option<WindowReading>, b: Option<WindowReading>| match (a, b) {
            (Some(a), Some(b)) => a.same_as(b),
            (a, b) => a.is_none() && b.is_none(),
        };
        self.acct == other.acct
            && self.pool == other.pool
            && same(self.fh, other.fh)
            && same(self.wk, other.wk)
            && same(self.ar, other.ar)
    }

    /// Normalize old and new readings alike without copying account or pool strings.
    fn normalize(&mut self, provider: Provider) {
        self.fh = self.fh.map(|w| w.normalized(provider));
        self.wk = self.wk.map(|w| w.normalized(provider));
        self.ar = self.ar.map(|w| w.normalized(provider));
    }

    pub fn window(&self, kind: WindowKind) -> Option<WindowReading> {
        match kind {
            WindowKind::FiveHour => self.fh,
            WindowKind::Weekly => self.wk,
            WindowKind::Argon => self.ar,
        }
    }

    pub fn window_mut(&mut self, kind: WindowKind) -> &mut Option<WindowReading> {
        match kind {
            WindowKind::FiveHour => &mut self.fh,
            WindowKind::Weekly => &mut self.wk,
            WindowKind::Argon => &mut self.ar,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowKind {
    FiveHour,
    Weekly,
    Argon,
}

impl WindowKind {
    pub const ALL: [Self; 3] = [Self::FiveHour, Self::Weekly, Self::Argon];

    pub fn duration_secs(self) -> i64 {
        match self {
            Self::FiveHour => 5 * 60 * 60,
            Self::Weekly | Self::Argon => 7 * 24 * 60 * 60,
        }
    }

    /// Providers move `resets_at` by a few seconds between reads. A new window
    /// starts at the first message after the old one ended, so its reset is
    /// at least a full window later; anything closer is the same window.
    pub fn reset_tolerance_secs(self) -> i64 {
        match self {
            Self::FiveHour => 30 * 60,
            Self::Weekly | Self::Argon => 6 * 60 * 60,
        }
    }
}

/// History is not a transport binding. DSH Host UUIDs rotate on restart, so
/// group verified subscriptions by profile and account. Legacy files lack a
/// profile: leave them readable but never guess which profile they belong to.
pub fn series_key(provider: Provider, settings: &OverlaySettings) -> String {
    match provider {
        Provider::Codex => "codex".into(),
        Provider::Claude => "claude".into(),
        Provider::MiniMax => "minimax".into(),
        Provider::Antigravity => "antigravity".into(),
        Provider::Dsh => match crate::config::dsh_history_identity(settings) {
            Some((profile, account)) => format!("dsh-profile-{}", account_key(&format!("{profile}:{account}"))),
            None => crate::config::estimator_source_key_for(provider, settings),
        },
    }
}

/// The provider a series key belongs to.
pub fn provider_of(series: &str) -> Option<Provider> {
    match series {
        "codex" => Some(Provider::Codex),
        "claude" => Some(Provider::Claude),
        "minimax" => Some(Provider::MiniMax),
        "antigravity" => Some(Provider::Antigravity),
        s if s.starts_with("dsh-") => Some(Provider::Dsh),
        _ => None,
    }
}

/// A series key is used in file names, so only a plain token is accepted.
pub fn valid_series(series: &str) -> bool {
    !series.is_empty()
        && series.len() <= 64
        && series.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && provider_of(series).is_some()
}

fn account_key(account_id: &str) -> String {
    // Stable FNV-1a: tells accounts apart without keeping the identifier.
    let hash = account_id.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

fn window_reading(used: f64, reset: Option<i64>) -> Option<WindowReading> {
    used.is_finite().then(|| WindowReading {
        u: (used.clamp(0.0, 100.0) * 100.0).round() / 100.0,
        r: reset,
    })
}

/// Builds the line a successful read would record, or `None` when the reading
/// is too old to count as an observation or carries no window at all.
pub fn record_for(provider: Provider, raw: &RawCodexUsage, now: i64) -> Option<Record> {
    if raw.fetched_at <= 0 || raw.fetched_at > now.saturating_add(FUTURE_SKEW_SECS)
        || now.saturating_sub(raw.fetched_at) > MAX_READING_AGE_SECS {
        return None;
    }
    // Projected bridge windows can be zero even though the sample predates the reset.
    let (fh, wk, ar) = if let Some(captured) = raw.captured_windows {
        let read = |w: agent_bridge::WindowSnapshot| window_reading(w.used_percent, w.resets_at);
        (captured.five_hour.and_then(read), captured.weekly.and_then(read), captured.argon.and_then(read))
    } else {
        let read = |w: &QuotaSnapshot| window_reading(w.used_percent?, w.resets_at);
        let five = match provider {
            Provider::Claude => raw.notification_five_hour.as_ref().unwrap_or(&raw.five_hour),
            _ => &raw.five_hour,
        };
        let (weekly, argon) = match raw.antigravity_weekly.as_ref() {
            Some(extra) if extra.weekly_is_argon => (extra.gemini.as_ref(), Some(&raw.weekly)),
            Some(extra) => (Some(&raw.weekly), extra.argon.as_ref()),
            None => (Some(&raw.weekly), None),
        };
        (read(five), weekly.and_then(read), argon.and_then(read))
    };
    let mut record = Record {
        t: raw.fetched_at,
        acct: raw.account_id.as_deref().filter(|id| !id.is_empty()).map(account_key),
        pool: raw.quota_pool.map(str::to_string),
        fh, wk, ar,
    };
    record.normalize(provider);
    (record.fh.is_some() || record.wk.is_some() || record.ar.is_some()).then_some(record)
}

/// Whether `next` should be written after `last`, the series' latest line.
/// Readings that are not newer are dropped: repeated reads of one snapshot,
/// and clock changes that would put a line out of order.
pub fn should_record(last: Option<&Record>, next: &Record) -> bool {
    match last {
        None => true,
        Some(last) if next.t <= last.t => false,
        Some(last) => !next.same_reading(last) || next.t - last.t >= HEARTBEAT_SECS,
    }
}

/// Records a successful read when history is on. Failures are logged and never
/// affect the read itself.
pub fn record_reading(store: &Store, provider: Provider, settings: &OverlaySettings, raw: &RawCodexUsage, now: i64) {
    if !settings.record_usage_history {
        return;
    }
    let Some(record) = record_for(provider, raw, now) else { return };
    let series = series_key(provider, settings);
    if let Err(error) = store.append(&series, record, now) {
        eprintln!("Could not record usage history for {series}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::AntigravityWeeklies;

    const NOW: i64 = 1_795_000_000;

    fn snapshot(used: f64, resets_at: i64) -> QuotaSnapshot {
        QuotaSnapshot { used_percent: Some(used), resets_at: Some(resets_at), window_duration_mins: None }
    }

    pub(crate) fn raw(fetched_at: i64, five: f64, week: f64) -> RawCodexUsage {
        RawCodexUsage {
            account_id: Some("account-1".into()),
            five_hour: snapshot(five, NOW + 3_600),
            weekly: snapshot(week, NOW + 86_400),
            credits_display: "—".into(),
            credits_balance: None,
            has_credits: false,
            fetched_at,
            minimax: Default::default(),
            weekly_only: false,
            antigravity_weekly: None,
            notification_five_hour: None, captured_windows: None,
            quota_pool: None,
        }
    }

    #[test]
    fn a_fresh_reading_becomes_a_record_and_a_stale_one_does_not() {
        let record = record_for(Provider::Codex, &raw(NOW - 5, 12.345, 40.0), NOW).unwrap();
        assert_eq!(record.t, NOW - 5);
        assert_eq!(record.fh, Some(WindowReading { u: 12.35, r: Some(NOW + 3_600) }));
        assert_eq!(record.wk, Some(WindowReading { u: 40.0, r: Some(NOW + 86_400) }));
        assert_eq!(record.ar, None);
        let acct = record.acct.unwrap();
        assert_eq!(acct.len(), 16);
        assert!(!acct.contains("account"));
        assert!(record_for(Provider::Codex, &raw(NOW - MAX_READING_AGE_SECS - 1, 1.0, 1.0), NOW).is_none());
        assert!(record_for(Provider::Codex, &raw(NOW + 5, 1.0, 1.0), NOW).is_some());
        assert!(record_for(Provider::Codex, &raw(NOW + 6, 1.0, 1.0), NOW).is_none());
    }

    #[test]
    fn a_reading_without_any_window_is_not_recorded() {
        let mut empty = raw(NOW, 0.0, 0.0);
        empty.five_hour = QuotaSnapshot::default();
        empty.weekly = QuotaSnapshot::default();
        assert!(record_for(Provider::Codex, &empty, NOW).is_none());
    }

    #[test]
    fn claude_records_its_captured_window_not_the_projection() {
        let mut claude = raw(NOW, 0.0, 10.0);
        claude.five_hour = QuotaSnapshot { used_percent: Some(0.0), resets_at: None, window_duration_mins: None };
        // NOW is 40 s past a minute; Claude's whole-minute reset is read as
        // a second early, and recorded as the minute.
        claude.notification_five_hour = Some(snapshot(73.0, NOW + 19));
        let record = record_for(Provider::Claude, &claude, NOW).unwrap();
        assert_eq!(record.fh, Some(WindowReading { u: 73.0, r: Some(NOW + 20) }));
        // Other providers never read the Claude-only field.
        assert_eq!(record_for(Provider::Codex, &claude, NOW).unwrap().fh, Some(WindowReading { u: 0.0, r: None }));
    }

    #[test]
    fn antigravity_keeps_wk_as_the_gemini_limit_and_argon_apart() {
        let mut argon_pool = raw(NOW, 20.0, 80.0);
        argon_pool.quota_pool = Some("argon");
        argon_pool.antigravity_weekly = Some(AntigravityWeeklies {
            argon: Some(snapshot(80.0, NOW + 86_400)),
            weekly_is_argon: true,
            gemini: Some(snapshot(45.0, NOW + 50_000)),
        });
        let record = record_for(Provider::Antigravity, &argon_pool, NOW).unwrap();
        assert_eq!(record.pool.as_deref(), Some("argon"));
        assert_eq!(record.wk.unwrap().u, 45.0);
        assert_eq!(record.ar.unwrap().u, 80.0);

        let mut gemini_pool = raw(NOW, 20.0, 45.0);
        gemini_pool.quota_pool = Some("gemini");
        gemini_pool.antigravity_weekly = Some(AntigravityWeeklies {
            argon: Some(snapshot(80.0, NOW + 86_400)),
            weekly_is_argon: false,
            gemini: None,
        });
        let record = record_for(Provider::Antigravity, &gemini_pool, NOW).unwrap();
        assert_eq!(record.wk.unwrap().u, 45.0);
        assert_eq!(record.ar.unwrap().u, 80.0);
    }

    #[test]
    fn only_changes_and_heartbeats_are_written() {
        let first = record_for(Provider::Codex, &raw(NOW, 10.0, 40.0), NOW).unwrap();
        assert!(should_record(None, &first));
        let same = Record { t: NOW + 60, ..first.clone() };
        assert!(!should_record(Some(&first), &same));
        let heartbeat = Record { t: NOW + HEARTBEAT_SECS, ..first.clone() };
        assert!(should_record(Some(&first), &heartbeat));
        let changed = Record { t: NOW + 60, fh: Some(WindowReading { u: 11.0, r: Some(NOW + 3_600) }), ..first.clone() };
        assert!(should_record(Some(&first), &changed));
        let other_account = Record { t: NOW + 60, acct: Some("other".into()), ..first.clone() };
        assert!(should_record(Some(&first), &other_account));
        // A repeated snapshot or a clock step backwards is never written.
        assert!(!should_record(Some(&changed), &Record { t: NOW + 60, ..changed.clone() }));
        assert!(!should_record(Some(&changed), &Record { t: NOW, fh: None, ..changed.clone() }));
    }

    #[test]
    fn an_unused_window_records_no_reset_and_jitter_is_no_change() {
        // Codex projects an unused window's reset from every read.
        let mut idle = raw(NOW, 0.0, 40.0);
        idle.five_hour = snapshot(0.0, NOW + 5 * 3_600 - 30);
        let first = record_for(Provider::Codex, &idle, NOW).unwrap();
        assert_eq!(first.fh, Some(WindowReading { u: 0.0, r: None }));
        idle.fetched_at = NOW + 60;
        idle.five_hour = snapshot(0.0, NOW + 60 + 5 * 3_600 - 30);
        assert!(!should_record(Some(&first), &record_for(Provider::Codex, &idle, NOW + 60).unwrap()));
        // A used window keeps its reset, and a second's jitter is not a change.
        let used = record_for(Provider::Codex, &raw(NOW, 10.0, 40.0), NOW).unwrap();
        let jitter = Record { t: NOW + 60, fh: Some(WindowReading { u: 10.0, r: Some(NOW + 3_599) }), ..used.clone() };
        assert!(!should_record(Some(&used), &jitter));
    }

    #[test]
    fn dsh_history_follows_the_verified_profile_and_account_not_the_host_process() {
        let provider = Provider::Dsh;
        let mut settings = OverlaySettings {
            dsh_profile_id: "a".repeat(64), dsh_account_id: "subscription-1".into(),
            dsh_instance_id: "host-1".into(), ..Default::default()
        };
        let original = series_key(provider, &settings);
        assert!(valid_series(&original) && !original.contains("subscription"));
        let old_transport = crate::config::source_key_for(provider, &settings);
        settings.dsh_instance_id = "host-2".into();
        settings.dsh_base_url = "http://127.0.0.1:4321".into();
        assert_ne!(old_transport, crate::config::source_key_for(provider, &settings));
        assert_eq!(original, series_key(provider, &settings));
        settings.dsh_account_id = "subscription-2".into();
        assert_ne!(original, series_key(provider, &settings));
        settings.dsh_account_id = "subscription-1".into();
        settings.dsh_profile_id = "b".repeat(64);
        assert_ne!(original, series_key(provider, &settings));
        settings.dsh_profile_id.clear();
        let manual = series_key(provider, &settings);
        assert_ne!(original, manual);
        settings.dsh_instance_id = "host-3".into();
        assert_ne!(manual, series_key(provider, &settings));
    }

    #[test]
    fn minimax_records_only_finite_windows_and_separates_logins() {
        let mut usage = raw(NOW, 12.345, 0.0);
        usage.weekly = QuotaSnapshot::default();
        usage.minimax.week_unlimited = true;
        let a = record_for(Provider::MiniMax, &usage, NOW).unwrap();
        assert_eq!(a.fh.unwrap().u, 12.35);
        assert_eq!(a.wk, None);
        usage.account_id = Some("new-login".into());
        let b = record_for(Provider::MiniMax, &usage, NOW).unwrap();
        assert_ne!(a.acct, b.acct);
        usage.five_hour = QuotaSnapshot::default();
        usage.minimax.five_hour_unlimited = true;
        assert!(record_for(Provider::MiniMax, &usage, NOW).is_none());
    }

    #[test]
    fn series_keys_are_safe_file_tokens() {
        let settings = OverlaySettings::default();
        for provider in Provider::ALL {
            let key = series_key(provider, &settings);
            assert!(valid_series(&key), "{key}");
            assert_eq!(provider_of(&key), Some(provider));
        }
        assert!(!valid_series("../codex"));
        assert!(!valid_series("codex.jsonl"));
        assert!(!valid_series("unknown"));
    }

    #[test]
    fn cached_bridge_history_uses_capture_time_windows_even_without_notification_authority() {
        use crate::antigravity::{self, shared::PoolKind};
        use crate::claude;
        let source = serde_json::json!({"rate_limits": {
            "gemini-5h": {"used_percentage": 20.0, "resets_at": NOW + 5},
            "gemini-weekly": {"used_percentage": 45.0, "resets_at": NOW + 5},
            "gemini-argon-wtu-weekly": {"used_percentage": 80.0, "resets_at": NOW + 5}
        }});
        let snapshot = antigravity::shared::parse_statusline(&source, NOW).unwrap();
        for pool in [PoolKind::Gemini, PoolKind::Argon] {
            let usage = antigravity::source::sample(&snapshot, pool, NOW + 6).usage;
            assert_eq!(usage.five_hour.used_percent, Some(0.0));
            assert_eq!(usage.weekly.used_percent, Some(0.0));
            assert!(usage.notification_five_hour.is_none());
            let record = record_for(Provider::Antigravity, &usage, NOW + 6).unwrap();
            assert_eq!(record.t, NOW);
            assert_eq!(record.fh, Some(WindowReading { u: 20.0, r: Some(NOW + 5) }));
            assert_eq!(record.wk.unwrap().u, 45.0);
            assert_eq!(record.ar.unwrap().u, 80.0);
            assert!(!should_record(Some(&record), &record));
            assert!(record_for(Provider::Antigravity, &usage, NOW + MAX_READING_AGE_SECS + 1).is_none());
        }

        let source = serde_json::json!({"rate_limits": {
            "seven_day": {"used_percentage": 57.5, "resets_at": NOW + 20}
        }});
        let snapshot = claude::shared::parse_statusline(&source, NOW).unwrap();
        let usage = claude::source::sample(&snapshot, NOW + 21).usage;
        assert_eq!(usage.weekly.used_percent, Some(0.0));
        let record = record_for(Provider::Claude, &usage, NOW + 21).unwrap();
        assert_eq!(record.wk, Some(WindowReading { u: 57.5, r: Some(NOW + 20) }));
        assert!(record.fh.is_none());
    }
}
