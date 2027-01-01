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
fn visible(present: bool, was_visible: bool, missing: &mut u8, new_observation: bool) -> bool {
    if present {
        *missing = 0;
        return true;
    }
    // A correction can restore a window, but only a new observation counts a miss.
    if new_observation {
        *missing = missing.saturating_add(1);
    }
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
        if !fresh || self.last_at.is_some_and(|at| usage.fetched_at < at) {
            return;
        }
        let five = usage.minimax.five_hour_unlimited || usage.five_hour_remaining_percent.is_some_and(|p| p <= 100);
        let week = usage.minimax.week_unlimited || usage.week_remaining_percent.is_some_and(|p| p <= 100);
        if !five && !week {
            return;
        }
        let previous = self.last_at.replace(usage.fetched_at);
        let observed = previous.is_some();
        let new_observation = previous != Some(usage.fetched_at);
        let show_five = visible(
            five,
            observed && self.layout != QuotaLayout::WeeklyOnly,
            &mut self.five_missing,
            new_observation,
        );
        let show_week = visible(
            week,
            observed && self.layout != QuotaLayout::FiveHourOnly,
            &mut self.week_missing,
            new_observation,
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
    fn same_second_correction_restores_a_hidden_window_in_either_direction() {
        for (five, week, initial) in [(None, Some(80), WeeklyOnly), (Some(43), None, FiveHourOnly)]
        {
            let mut state = Availability::default();
            state.observe(1, Some("a"), None, &sample(100, five, week), true);
            assert_eq!(state.layout, initial);

            // A stale or older reading cannot restore a window.
            for (at, fresh) in [(99, true), (100, false)] {
                state.observe(1, Some("a"), None, &sample(at, Some(43), Some(80)), fresh);
                assert_eq!(state.layout, initial);
            }
            state.observe(1, Some("a"), None, &sample(100, Some(43), Some(80)), true);
            assert_eq!(state.layout, Both);
            assert_eq!((state.five_missing, state.week_missing), (0, 0));
        }
    }

    #[test]
    fn same_second_correction_restarts_grace_without_counting_other_absences() {
        let mut state = Availability::default();
        for (at, five, week, expected_misses, layout) in [
            (100, Some(43), Some(80), (0, 0), Both),
            (101, None, Some(79), (1, 0), Both),
            (102, None, Some(78), (2, 0), Both),
            (102, None, Some(77), (2, 0), Both),
            (102, Some(0), None, (0, 0), Both),
            (103, None, Some(76), (1, 0), Both),
            (104, None, Some(75), (2, 0), Both),
            (105, None, Some(74), (3, 0), WeeklyOnly),
            (105, Some(100), Some(74), (0, 0), Both),
        ] {
            state.observe(1, Some("a"), None, &sample(at, five, week), true);
            assert_eq!(state.layout, layout, "at {at}");
            assert_eq!(
                (state.five_missing, state.week_missing),
                expected_misses,
                "at {at}"
            );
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
