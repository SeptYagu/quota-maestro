use crate::{codex::CodexUsage, config::QuotaDisplayMode};
use serde::Serialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaLayout {
    #[default]
    Both,
    FiveHourOnly,
    WeeklyOnly,
}

impl QuotaLayout {
    pub fn resolve(self, mode: QuotaDisplayMode) -> Self {
        match mode {
            QuotaDisplayMode::Auto => self,
            QuotaDisplayMode::Both => Self::Both,
            QuotaDisplayMode::FiveHourOnly => Self::FiveHourOnly,
            QuotaDisplayMode::WeeklyOnly => Self::WeeklyOnly,
        }
    }
}

#[derive(Default)]
pub(super) struct Availability {
    generation: u64,
    account: Option<String>,
    pool: Option<&'static str>,
    last_at: Option<i64>,
    five_missing: u8,
    week_missing: u8,
    pub(super) layout: QuotaLayout,
}

// The initial placeholders do not count as previously observed windows.
fn visible(present: bool, was_visible: bool, missing: &mut u8) -> bool {
    if present {
        *missing = 0;
        return true;
    }
    *missing = missing.saturating_add(1);
    was_visible && *missing <= 2
}

impl Availability {
    pub(super) fn observe(
        &mut self,
        generation: u64,
        account: Option<&str>,
        pool: Option<&'static str>,
        usage: &CodexUsage,
        fresh: bool,
    ) {
        let account = account.filter(|id| !id.trim().is_empty());
        if self.generation != generation
            || self.pool != pool
            || account.is_some_and(|id| self.account.as_deref() != Some(id))
        {
            *self = Self {
                generation,
                account: account.map(str::to_owned),
                pool,
                ..Self::default()
            };
        }
        if !fresh || self.last_at.is_some_and(|at| usage.fetched_at <= at) {
            return;
        }
        let five = usage.five_hour_remaining_percent.is_some_and(|p| p <= 100);
        let week = usage.week_remaining_percent.is_some_and(|p| p <= 100);
        if !five && !week {
            return;
        }
        let observed = self.last_at.replace(usage.fetched_at).is_some();
        let show_five = visible(
            five,
            observed && self.layout != QuotaLayout::WeeklyOnly,
            &mut self.five_missing,
        );
        let show_week = visible(
            week,
            observed && self.layout != QuotaLayout::FiveHourOnly,
            &mut self.week_missing,
        );
        self.layout = match (show_five, show_week) {
            (true, false) => QuotaLayout::FiveHourOnly,
            (false, true) => QuotaLayout::WeeklyOnly,
            _ => QuotaLayout::Both,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use QuotaLayout::*;

    fn sample(at: i64, five: Option<u32>, week: Option<u32>) -> CodexUsage {
        serde_json::from_value(serde_json::json!({
            "fetchedAt":at, "fiveHourRemainingPercent":five, "weekRemainingPercent":week,
            "creditsDisplay":"0", "hasCredits":true
        }))
        .unwrap()
    }

    #[test]
    fn two_missing_observations_before_collapsing_in_either_direction() {
        for reverse in [false, true] {
            let mut state = Availability::default();
            let one = if reverse { FiveHourOnly } else { WeeklyOnly };
            for (at, a, b, fresh, expected) in [
                (0, None, None, true, Both),
                (1, Some(80), Some(62), true, Both),
                (2, None, Some(61), true, Both),
                (2, None, Some(61), true, Both),
                (3, None, Some(61), false, Both),
                (4, None, Some(60), true, Both),
                (5, None, None, true, Both),
                (6, None, Some(59), true, one),
                (7, None, None, true, one),
                (8, Some(100), Some(58), true, Both),
                (9, Some(0), Some(57), true, Both),
                (10, None, Some(56), true, Both),
            ] {
                let usage = if reverse {
                    sample(at, b, a)
                } else {
                    sample(at, a, b)
                };
                state.observe(1, Some("a"), None, &usage, fresh);
                assert_eq!(state.layout, expected, "at {at}");
                assert_eq!(state.layout.resolve(QuotaDisplayMode::Both), Both);
            }
        }
    }

    #[test]
    fn source_account_and_pool_changes_start_with_the_first_available_window() {
        let mut state = Availability::default();
        for (generation, account, pool, five, week, expected) in [
            (1, "a", "gemini", Some(0), None, FiveHourOnly),
            (1, "b", "gemini", None, Some(100), WeeklyOnly),
            (1, "b", "3p", Some(20), None, FiveHourOnly),
            (2, "b", "3p", None, Some(0), WeeklyOnly),
        ] {
            state.observe(
                generation,
                Some(account),
                Some(pool),
                &sample(10, five, week),
                true,
            );
            assert_eq!(state.layout, expected);
        }
    }
}
