use std::collections::BTreeMap;
use std::time::Duration;

// COREWEBVIEW2_PROCESS_FAILED_KIND values. Helper processes recover themselves.
const BROWSER_PROCESS_EXITED: i32 = 0;
const RENDER_PROCESS_EXITED: i32 = 1;
const RENDER_PROCESS_UNRESPONSIVE: i32 = 2;
const RESTART_MIN_UPTIME: Duration = Duration::from_secs(60);
const RELOAD_INTERVAL: Duration = Duration::from_secs(30);
const RETRY_AFTER_ERROR: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Ignore,
    Restart { id: u64 },
    Reload { id: u64, delay: Duration },
    Ask { id: u64, delay: Duration },
}

#[derive(Default)]
struct Page {
    loading: bool,
    lost_browser: bool,
    last_reload: Option<Duration>,
    pending: Option<u64>,
    retried: bool,
}

/// One outstanding recovery per window. A browser exit supersedes all renderer
/// work. Each scheduled step has its own id so stale timers cannot reload a
/// recovered or recreated window.
#[derive(Default)]
pub(super) struct Policy {
    next: u64,
    pages: BTreeMap<String, Page>,
    browser: Option<u64>,
}

impl Policy {
    pub(super) fn watch(&mut self, label: &str) {
        let page = self.pages.entry(label.into()).or_default();
        page.pending = None;
        page.last_reload = None;
    }

    pub(super) fn started(&mut self, label: &str) {
        self.pages.entry(label.into()).or_default().loading = true;
    }

    pub(super) fn ready(&mut self, label: &str) {
        let Some(page) = self.pages.get_mut(label) else { return };
        // A late acknowledgement from the failed document cannot cancel work.
        if !page.loading {
            return;
        }
        page.loading = false;
        page.pending = None;
        page.lost_browser = false;
        if !self.pages.values().any(|p| p.lost_browser) {
            self.browser = None;
        }
    }

    pub(super) fn current(&self, label: &str, id: u64) -> bool {
        self.browser == Some(id) || self.pages.get(label).is_some_and(|p| p.pending == Some(id))
    }

    pub(super) fn can_release(&self, label: &str) -> bool {
        self.browser.is_none() && self.pages.get(label)
            .is_some_and(|page| !page.loading && !page.lost_browser && page.pending.is_none())
    }

    pub(super) fn cancel_all(&mut self) {
        self.browser = None;
        self.pages.clear();
    }

    pub(super) fn failed(&mut self, label: &str, kind: i32, now: Duration) -> Action {
        let page = self.pages.entry(label.into()).or_default();
        if kind == BROWSER_PROCESS_EXITED {
            page.loading = false;
            page.lost_browser = true;
            if self.browser.is_some() {
                return Action::Ignore;
            }
            for page in self.pages.values_mut() {
                page.pending = None;
            }
            self.next += 1;
            self.browser = Some(self.next);
            // A startup crash may repeat on every launch. Recheck once at
            // the threshold, then require an explicit restart decision.
            return if now < RESTART_MIN_UPTIME {
                Action::Ask { id: self.next, delay: RESTART_MIN_UPTIME - now }
            } else {
                Action::Restart { id: self.next }
            };
        }
        if self.browser.is_some() || !matches!(kind, RENDER_PROCESS_EXITED | RENDER_PROCESS_UNRESPONSIVE) {
            return Action::Ignore;
        }
        if kind == RENDER_PROCESS_EXITED {
            page.loading = false;
        }
        if page.pending.is_some() {
            return Action::Ignore;
        }
        let delay = page
            .last_reload
            .map_or(Duration::ZERO, |last| RELOAD_INTERVAL.saturating_sub(now.saturating_sub(last)));
        // WebView2 repeats hangs every few seconds. An exit is a one-shot
        // signal, so keep its delayed attempt even during the cooldown.
        if kind == RENDER_PROCESS_UNRESPONSIVE && !delay.is_zero() {
            return Action::Ignore;
        }
        self.next += 1;
        page.pending = Some(self.next);
        page.retried = false;
        Action::Reload { id: self.next, delay }
    }

    pub(super) fn attempted(&mut self, label: &str, id: u64, ok: bool, now: Duration) -> Action {
        let Some(page) = self.pages.get_mut(label) else { return Action::Ignore };
        if page.pending != Some(id) {
            return Action::Ignore;
        }
        if ok {
            page.last_reload = Some(now);
        }
        self.next += 1;
        page.pending = Some(self.next);
        if page.retried {
            Action::Ask { id: self.next, delay: if ok { RELOAD_INTERVAL } else { Duration::ZERO } }
        } else {
            page.retried = true;
            Action::Reload { id: self.next, delay: if ok { RELOAD_INTERVAL } else { RETRY_AFTER_ERROR } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn early_browser_failures_have_one_delayed_decision_for_all_affected_windows() {
        for at in [5, 59] {
            let mut p = Policy::default();
            p.watch("main");
            assert_eq!(p.failed("main", 0, seconds(at)), Action::Ask { id: 1, delay: seconds(60 - at) });
            assert_eq!(p.failed("settings", 0, seconds(61)), Action::Ignore);
            p.ready("main");
            assert!(p.current("main", 1));
            p.started("main");
            p.ready("main");
            assert!(p.current("main", 1));
            p.started("settings");
            p.ready("settings");
            assert!(!p.current("main", 1));
        }
        let mut p = Policy::default();
        assert_eq!(p.failed("main", 0, seconds(60)), Action::Restart { id: 1 });
        assert_eq!(p.failed("settings", 0, seconds(60)), Action::Ignore);
    }

    #[test]
    fn one_shot_exit_survives_cooldown_while_repeated_hang_signals_do_not_queue() {
        let mut p = Policy::default();
        assert_eq!(p.failed("main", 1, seconds(5)), Action::Reload { id: 1, delay: seconds(0) });
        assert_eq!(p.attempted("main", 1, true, seconds(5)), Action::Reload { id: 2, delay: seconds(30) });
        p.started("main");
        p.ready("main");
        assert!(!p.current("main", 2));
        assert_eq!(p.failed("main", 2, seconds(10)), Action::Ignore);
        assert_eq!(p.failed("main", 1, seconds(12)), Action::Reload { id: 3, delay: seconds(23) });
        p.ready("main");
        assert!(p.current("main", 3));
        assert_eq!(p.failed("main", 1, seconds(13)), Action::Ignore);
        assert_eq!(p.failed("main", 2, seconds(15)), Action::Ignore);
        assert_eq!(p.attempted("main", 2, false, seconds(35)), Action::Ignore);
        assert!(p.current("main", 3));
    }

    #[test]
    fn failed_reload_does_not_start_cooldown_and_only_one_retry_is_allowed() {
        let mut p = Policy::default();
        assert_eq!(p.failed("main", 2, seconds(0)), Action::Reload { id: 1, delay: seconds(0) });
        assert_eq!(p.attempted("main", 1, false, seconds(1)), Action::Reload { id: 2, delay: seconds(2) });
        assert_eq!(p.pages["main"].last_reload, None);
        assert_eq!(p.attempted("main", 2, false, seconds(3)), Action::Ask { id: 3, delay: seconds(0) });
        assert_eq!(p.failed("main", 2, seconds(55)), Action::Ignore);
        p.started("main");
        p.ready("main");
        assert!(!p.current("main", 3));
    }

    #[test]
    fn missing_ready_receipt_prompts_once_and_browser_failure_cancels_renderer_work() {
        let mut p = Policy::default();
        for kind in 3..=9 {
            assert_eq!(p.failed("main", kind, seconds(1)), Action::Ignore);
        }
        p.failed("main", 1, seconds(0));
        p.attempted("main", 1, true, seconds(0));
        p.started("main");
        assert_eq!(p.failed("main", 1, seconds(9)), Action::Ignore);
        p.ready("main");
        assert!(p.current("main", 2));
        assert_eq!(p.attempted("main", 2, true, seconds(30)), Action::Ask { id: 3, delay: seconds(30) });
        assert_eq!(p.failed("main", 1, seconds(31)), Action::Ignore);
        assert_eq!(p.failed("main", 0, seconds(32)), Action::Ask { id: 4, delay: seconds(28) });
        assert!(!p.current("main", 3));
        assert_eq!(p.attempted("main", 2, false, seconds(34)), Action::Ignore);
    }

    #[test]
    fn shutdown_cancels_browser_checks_renderer_timers_and_late_callbacks() {
        for kind in [0, 1, 2] {
            let mut p = Policy::default();
            p.failed("main", kind, seconds(5));
            assert!(p.current("main", 1));
            p.cancel_all();
            assert!(!p.current("main", 1));
            assert_eq!(p.attempted("main", 1, true, seconds(6)), Action::Ignore);
        }
    }

    #[test]
    fn loading_or_recovering_pages_cannot_be_retired() {
        let mut p = Policy::default();
        p.watch("tray-menu");
        p.started("tray-menu");
        assert!(!p.can_release("tray-menu"));
        p.ready("tray-menu");
        assert!(p.can_release("tray-menu"));
        p.failed("tray-menu", 1, seconds(8));
        assert!(!p.can_release("tray-menu"));
    }

    #[test]
    fn a_recreated_window_does_not_inherit_an_old_timer() {
        let mut p = Policy::default();
        p.failed("history", 1, seconds(0));
        p.watch("history");
        assert!(!p.current("history", 1));
    }
}
