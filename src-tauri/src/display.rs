//! One app-owned display coordinator. Rotation consumes caches, never readers.
use crate::{
    commands::AppState,
    config::{OverlaySettings, Provider},
    dock::DockStateInfo,
    tray::TrayPresentationSink,
};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};
use tauri::Manager;

/// One account of a source whose accounts take turns on the overlay. The
/// overlay and the tray call it "A1", "A2"… after its number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub number: u32,
    /// The account the source itself is using. A manual choice shows this one.
    #[serde(skip)]
    pub active: bool,
}
/// One slide of the rotation: a source, or one account of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub provider: Provider,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
    pub source_key: String,
    pub source_generation: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub revision: u64,
    pub settings_revision: u64,
    pub effective_provider: Provider,
    /// The account on display while several of the source take turns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
    pub manual_provider: Provider,
    pub source_key: String,
    pub source_generation: u64,
    pub carousel_enabled: bool,
    pub interval_seconds: u32,
    pub candidates: Vec<Candidate>,
    pub pause_reasons: BTreeSet<String>,
    pub status: String,
}
// Only settings-derived values can outlive a tick. In particular, source
// generation, failures and reading freshness must still come from the runtime.
struct DisplaySettings {
    revision: u64,
    mouse_passthrough: bool,
    dsh_accounts: bool,
    sources: [SourceSettings; Provider::ALL.len()],
}

struct SourceSettings {
    key: String,
    interval: Option<u32>,
}

impl DisplaySettings {
    fn new(settings: &OverlaySettings, revision: u64) -> Self {
        let sources = Provider::ALL.map(|provider| {
            let pref = settings.preference(provider);
            SourceSettings {
                key: crate::config::source_key_for(provider, settings),
                interval: pref.carousel_included.then_some(pref.refresh_interval_seconds),
            }
        });
        Self {
            revision,
            mouse_passthrough: settings.mouse_passthrough,
            dsh_accounts: settings.dsh_show_all_accounts,
            sources,
        }
    }

    fn source(&self, provider: Provider) -> &SourceSettings {
        &self.sources[provider.index() as usize]
    }
}

pub struct Controller {
    settings: Option<Arc<DisplaySettings>>,
    snapshot: Snapshot,
    interactions: BTreeSet<String>,
    deadline: Option<Instant>,
    manual_until: Option<Instant>,
    resume_until: Option<Instant>,
}
impl Controller {
    pub fn new(s: &OverlaySettings) -> Self {
        Self {
            settings: None,
            snapshot: Snapshot {
                revision: 0,
                settings_revision: 0,
                effective_provider: s.provider,
                account: None,
                manual_provider: s.provider,
                source_key: crate::config::source_key(s),
                source_generation: 0,
                carousel_enabled: s.quota_carousel_enabled,
                interval_seconds: s.quota_carousel_interval_seconds,
                candidates: vec![],
                pause_reasons: BTreeSet::new(),
                status: "off".into(),
            },
            interactions: BTreeSet::new(),
            deadline: None,
            manual_until: None,
            resume_until: None,
        }
    }
    pub(crate) fn disable_startup_passthrough(&mut self, settings: &mut OverlaySettings) {
        // The startup safety fallback runs before ordinary revisioned saves.
        // A webview may already have requested its first display snapshot.
        settings.mouse_passthrough = false;
        self.settings = None;
    }

    fn next_check(&self, now: Instant) -> Instant {
        // Keep native reconciliation for dropped blur/leave events. In the
        // steady case it can share the one-second topmost watchdog.
        if !self.interactions.is_empty() {
            return now + Duration::from_millis(250);
        }
        let fallback = now + Duration::from_secs(1);
        if !self.snapshot.carousel_enabled || !self.snapshot.pause_reasons.is_empty() {
            return fallback;
        }
        if let Some(hold) = self.manual_until.filter(|until| *until > now) {
            return hold.min(fallback);
        }
        self.deadline.filter(|at| *at > now && self.snapshot.candidates.len() >= 2)
            .map_or(fallback, |deadline| deadline.min(fallback))
    }

    fn restart(&mut self, now: Instant) {
        self.deadline = Some(
            (now + Duration::from_secs(self.snapshot.interval_seconds as u64))
                .max(self.manual_until.unwrap_or(now)),
        );
    }
    fn configure(&mut self, s: &OverlaySettings, manual: bool, now: Instant) {
        let was_enabled = self.snapshot.carousel_enabled;
        let recovering = self.resume_until.is_some_and(|until| now < until);
        if !was_enabled {
            self.manual_until = None;
            self.resume_until = None;
            self.deadline = None;
        }
        let changed = self.snapshot.carousel_enabled != s.quota_carousel_enabled
            || self.snapshot.interval_seconds != s.quota_carousel_interval_seconds;
        self.snapshot.manual_provider = s.provider;
        self.snapshot.carousel_enabled = s.quota_carousel_enabled;
        self.snapshot.interval_seconds = s.quota_carousel_interval_seconds;
        if manual || !s.quota_carousel_enabled {
            self.snapshot.effective_provider = s.provider;
            self.snapshot.account = None;
        }
        if manual {
            self.resume_until = None;
            self.manual_until = Some(now + Duration::from_secs(30));
            self.deadline = self.manual_until;
        } else if changed {
            self.resume_until = None;
            self.restart(now);
            if recovering && was_enabled {
                self.resume_until = self.deadline;
            }
        }
        if !s.quota_carousel_enabled {
            self.deadline = None;
            self.manual_until = None;
            self.resume_until = None;
        }
    }
    fn tray_visibility(&mut self, visible: bool, now: Instant) {
        if visible {
            self.interactions.insert("interaction".into());
        } else if self.interactions.remove("interaction") {
            // A quick open and close can coalesce into a single wakeup.
            self.restart(now);
            self.resume_until = self.deadline;
        }
    }
    fn reconcile_native(
        &mut self,
        hovered: Option<bool>,
        focused: Option<bool>,
        visible: Option<bool>,
    ) {
        let hovered = if visible == Some(false) {
            Some(false)
        } else {
            hovered
        };
        if let Some(hovered) = hovered {
            if hovered {
                self.interactions.insert("hover".into());
            } else {
                self.interactions.remove("hover");
            }
        }
        if focused == Some(false) || visible == Some(false) {
            self.interactions.remove("focus");
        }
    }
    fn dock_pauses(
        &mut self,
        dock: &DockStateInfo,
        interacting: bool,
        native_hidden: bool,
    ) -> BTreeSet<String> {
        // The visible pill has no focusable controls. Removing the expanded
        // logo button can skip DOM blur while the native window retains focus.
        if dock.docked && !dock.expanded {
            self.interactions.remove("focus");
        }
        let mut reasons = BTreeSet::new();
        if dock.hidden || native_hidden {
            reasons.insert("hidden".into());
        }
        if interacting {
            reasons.insert("interaction".into());
        }
        reasons
    }

    /// Where the slide on display is in the rotation. Without a named account
    /// (at startup and after a manual choice) the source's active one is meant.
    fn position(&self) -> Option<usize> {
        self.snapshot.candidates.iter().position(|slide| {
            slide.provider == self.snapshot.effective_provider
                && match (&slide.account, &self.snapshot.account) {
                    (Some(account), Some(shown)) => account.id == shown.id,
                    (Some(account), None) => account.active,
                    (None, _) => true,
                }
        })
    }

    fn show(&mut self, index: usize) {
        let slide = &self.snapshot.candidates[index];
        self.snapshot.effective_provider = slide.provider;
        self.snapshot.account.clone_from(&slide.account);
    }

    fn advance(
        &mut self,
        candidates: Vec<Candidate>,
        mut pauses: BTreeSet<String>,
        now: Instant,
        tick: bool,
        resumed: bool,
    ) {
        pauses.extend(self.interactions.iter().cloned());
        let was_paused = !self.snapshot.pause_reasons.is_empty();
        let was_waiting = self.snapshot.candidates.len() < 2;
        let pause_changed = self.snapshot.pause_reasons != pauses;
        self.snapshot.candidates = candidates;
        self.snapshot.pause_reasons = pauses;
        let held = self.manual_until.is_some_and(|at| now < at);
        if self.snapshot.carousel_enabled {
            if held {
                // A manual choice means the active account, even if DSH changes it now.
                self.snapshot.account = None;
            }
            // Name the account as soon as it is known. Its number can change too.
            if let Some(index) = self.position() {
                self.show(index);
            }
        }
        let paused = !self.snapshot.pause_reasons.is_empty();
        let restarted = (was_paused && !paused)
            || resumed
            || (was_waiting && self.snapshot.candidates.len() >= 2);
        if restarted {
            self.restart(now);
        }
        if (was_paused && !paused) || resumed {
            self.resume_until = self.deadline;
        }
        if self.snapshot.carousel_enabled
            && tick
            && !paused
            && !held
            && !restarted
            && !self.resume_until.is_some_and(|until| now < until)
        {
            match self.position() {
                None if !self.snapshot.candidates.is_empty() => {
                    self.show(0);
                    self.restart(now);
                }
                // Without a slide, a source shows its active account.
                None => self.snapshot.account = None,
                Some(index) if self.snapshot.candidates.len() >= 2 => {
                    if self.deadline.is_some_and(|at| now >= at) {
                        self.show((index + 1) % self.snapshot.candidates.len());
                        self.restart(now);
                    } else if self.deadline.is_none() {
                        self.restart(now);
                    }
                }
                _ => {}
            }
        }
        if paused && pause_changed {
            self.deadline = None;
        }
        self.snapshot.status = if !self.snapshot.carousel_enabled {
            "off"
        } else if paused {
            "paused"
        } else if held {
            "manualHold"
        } else if self.snapshot.candidates.len() < 2 {
            "waiting"
        } else {
            "rotating"
        }
        .into();
    }
}
pub(crate) fn tray_menu_changed(app: &tauri::AppHandle, visible: bool) {
    if let Some(owner) = app.try_state::<Arc<AppState>>() {
        owner.display.lock().unwrap_or_else(|p| p.into_inner()).tray_visibility(visible, Instant::now());
        owner.display_wake.notify_one();
    }
}

pub fn effective(state: &AppState) -> Provider {
    Provider::ALL[state.displayed_provider.load(Ordering::Acquire) as usize]
}

pub(crate) fn fresh_reading(fetched_at: i64, now: i64, interval: i64) -> bool {
    fetched_at <= now + 5 && now.saturating_sub(fetched_at) <= (interval * 2).max(120)
}

fn inputs(owner: &Arc<AppState>, settings: &DisplaySettings, now: i64) -> Vec<Candidate> {
    let mut result = vec![];
    for state in owner.monitors.all() {
        let provider = state.provider;
        let source = settings.source(provider);
        let Some(interval) = source.interval else { continue };
        if !state.monitor_enabled.load(Ordering::Acquire) || !state.is_current() {
            continue;
        }
        let blocked = state
            .reader
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .failure
            .as_ref()
            .is_some_and(|f| {
                matches!(
                    f.kind,
                    crate::codex::reader::FailureKind::Authentication
                        | crate::codex::reader::FailureKind::Permission
                        | crate::codex::reader::FailureKind::NotConnected
                        | crate::codex::reader::FailureKind::MissingExecutable
                        | crate::codex::reader::FailureKind::IncompatibleExecutable
                )
            });
        if blocked {
            continue;
        }
        let interval = u64::from(interval);
        let fresh = |at: Option<i64>, interval: u64| {
            at.is_some_and(|at| fresh_reading(at, now, interval as i64))
        };
        // The source's own reading. For DSH it belongs to the active account.
        let own = fresh(state.displayable_reading_at(), interval) && state.has_reading.load(Ordering::Acquire);
        // While the active account fails, polls slow down. Each of them still
        // reads the other accounts, whose readings then have to last longer.
        let pace = state.polling.lock().unwrap_or_else(|p| p.into_inner()).effective_interval_seconds.max(interval);
        let slides: Vec<Option<Account>> = {
            let accounts = state.dsh_accounts.lock().unwrap_or_else(|p| p.into_inner());
            if settings.dsh_accounts && accounts.len() > 1 {
                accounts
                    .iter()
                    .zip(crate::dsh::AccountReading::numbers(&accounts))
                    .filter(|(line, _)| {
                        if line.account.active {
                            own
                        } else {
                            fresh(
                                line.usage.as_ref().and_then(|usage| usage.displayable_at()),
                                if line.failed { interval } else { pace },
                            )
                        }
                    })
                    .map(|(line, number)| {
                        Some(Account { id: line.account.id.clone(), number, active: line.account.active })
                    })
                    .collect()
            } else {
                own.then_some(None).into_iter().collect()
            }
        };
        if !state.is_current() {
            continue;
        }
        result.extend(slides.into_iter().map(|account| Candidate {
            provider,
            account,
            source_key: source.key.clone(),
            source_generation: state.source_generation.load(Ordering::Acquire),
        }));
    }
    result
}
// Keep unknown distinct from hidden: failed native reads must not clear DOM interaction tokens.
pub(crate) fn native_visibility(visible: Option<bool>, minimized: Option<bool>) -> Option<bool> {
    match (visible, minimized) {
        (Some(false), _) | (_, Some(true)) => Some(false),
        (Some(true), Some(false)) => Some(true),
        _ => None,
    }
}

/// Caller owns the app settings operation gate. The display mutex itself is
/// never held over I/O; its versioned result is published after committing.
async fn update_locked<S: TrayPresentationSink>(
    sink: &S,
    owner: &Arc<AppState>,
    commit: Option<(&OverlaySettings, bool)>,
    tick: bool,
    resumed: bool,
    now: Instant,
) -> Snapshot {
    let revision = owner.settings_revision.load(Ordering::Acquire);
    let settings = if let Some((saved, _)) = commit {
        Arc::new(DisplaySettings::new(saved, revision))
    } else {
        let cached = owner.display.lock().unwrap_or_else(|p| p.into_inner()).settings.clone();
        if let Some(cached) = cached.filter(|s| s.revision == revision) {
            cached
        } else {
            // DSH pairing and automatic reconnect also advance the revision,
            // without going through settings_committed. The patch gate keeps
            // the revision and these fields consistent across the await.
            let saved = owner.settings.lock().await;
            Arc::new(DisplaySettings::new(&saved, revision))
        }
    };
    let candidates = inputs(owner, &settings, crate::codex::reader::unix_now());
    let app = sink.app_handle();
    let window = app.and_then(|app| app.get_webview_window("main"));
    let visible = window.as_ref().and_then(|window| {
        native_visibility(window.is_visible().ok(), window.is_minimized().ok())
    });
    let native_hidden = (app.is_some() && window.is_none()) || visible == Some(false);
    let dock = owner.dock.info();
    let interacting = owner.dock.is_interacting();
    let native = window.map(|window| {
        let hovered = if visible == Some(false) || settings.mouse_passthrough {
            Some(false)
        } else {
            window
                .cursor_position()
                .ok()
                .zip(window.outer_position().ok())
                .zip(window.outer_size().ok())
                .map(|((cursor, pos), size)| {
                    cursor.x >= pos.x as f64
                        && cursor.y >= pos.y as f64
                        && cursor.x < (pos.x as f64 + size.width as f64)
                        && cursor.y < (pos.y as f64 + size.height as f64)
                })
        };
        (hovered, window.is_focused().ok(), visible)
    });
    let (snapshot, changed, selection_changed) = {
        let mut display = owner.display.lock().unwrap_or_else(|p| p.into_inner());
        let before = display.snapshot.clone();
        // Reconcile against native geometry so lost DOM leave/capture events
        // cannot freeze rotation after a drag or a hidden WebView.
        if let Some((hovered, focused, visible)) = native {
            display.reconcile_native(hovered, focused, visible);
        }
        if let Some((saved, manual)) = commit {
            display.configure(saved, manual, now);
        }
        let reasons = display.dock_pauses(&dock, interacting, native_hidden);
        display.advance(candidates, reasons, now, tick, resumed);
        let provider = display.snapshot.effective_provider;
        let selected = owner.monitors.get(provider);
        display.snapshot.source_key.clone_from(&settings.source(provider).key);
        display.snapshot.source_generation = selected.source_generation.load(Ordering::Acquire);
        display.snapshot.settings_revision = revision;
        display.settings = Some(settings);
        let changed = display.snapshot != before;
        if changed {
            display.snapshot.revision += 1;
        }
        let selection_changed = before.effective_provider != provider
            || before.account != display.snapshot.account
            || before.source_key != display.snapshot.source_key
            || before.source_generation != display.snapshot.source_generation;
        let _tray = owner.tray_gate.lock().unwrap_or_else(|p| p.into_inner());
        owner
            .displayed_provider
            .store(provider.index(), Ordering::Release);
        owner
            .displayed_account
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone_from(&display.snapshot.account);
        owner
            .carousel_enabled
            .store(display.snapshot.carousel_enabled, Ordering::Release);
        (display.snapshot.clone(), changed, selection_changed)
    };
    // A settings commit repaints once after reprojecting all updated caches.
    if selection_changed && commit.is_none() {
        crate::tray::repaint_tray(sink, owner).await;
    }
    if changed {
        sink.publish_display(&snapshot);
    }
    snapshot
}
pub async fn settings_committed<S: TrayPresentationSink>(
    sink: &S,
    owner: &Arc<AppState>,
    settings: &OverlaySettings,
    manual: bool,
) {
    update_locked(
        sink,
        owner,
        Some((settings, manual)),
        false,
        false,
        Instant::now(),
    )
    .await;
    owner.display_wake.notify_one();
}
pub async fn tick<S: TrayPresentationSink>(
    sink: &S,
    owner: &Arc<AppState>,
    now: Instant,
    resumed: bool,
) -> Snapshot {
    let _gate = owner.settings_patch.lock().await;
    update_locked(sink, owner, None, true, resumed, now).await
}
pub fn start(app: &tauri::AppHandle, owner: &Arc<AppState>) {
    let weak = Arc::downgrade(owner);
    let app = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        let mut previous = Instant::now();
        let mut next_topmost_check = previous;
        loop {
            let Some(owner) = weak.upgrade() else {
                return;
            };
            let check = owner.display.lock().unwrap_or_else(|p| p.into_inner())
                .next_check(previous).min(next_topmost_check);
            tokio::select! {
                _ = tokio::time::sleep_until(check.into()) => {},
                _ = owner.display_wake.notified() => {},
            }
            let now = Instant::now();
            let resumed = now.saturating_duration_since(previous) > Duration::from_secs(2);
            previous = now;
            if now >= next_topmost_check {
                next_topmost_check = now + Duration::from_secs(1);
                #[cfg(windows)]
                crate::overlay_topmost::check(&app, &owner);
            }
            tick(&app, &owner, now, resumed).await;
        }
    });
    owner.monitors.track_task(task);
}
#[tauri::command]
pub async fn get_display_state(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Snapshot, String> {
    let _gate = state.settings_patch.lock().await;
    Ok(update_locked(
        &app,
        state.inner(),
        None,
        false,
        false,
        Instant::now(),
    )
    .await)
}
#[tauri::command]
pub async fn set_display_interaction(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, Arc<AppState>>,
    reason: String,
    active: bool,
) -> Result<(), String> {
    if window.label() != "main" || !matches!(reason.as_str(), "hover" | "focus") {
        return Err("Only the overlay can pause its own interactions".into());
    }
    let _gate = state.settings_patch.lock().await;
    {
        let mut display = state.display.lock().unwrap_or_else(|p| p.into_inner());
        if active {
            display.interactions.insert(reason);
        } else {
            display.interactions.remove(&reason);
        }
    }
    update_locked(
        window.app_handle(),
        state.inner(),
        None,
        false,
        false,
        Instant::now(),
    )
    .await;
    state.display_wake.notify_one();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn candidates() -> Vec<Candidate> {
        Provider::ALL
            .into_iter()
            .map(|provider| Candidate {
                provider,
                account: None,
                source_key: provider.key().into(),
                source_generation: 0,
            })
            .collect()
    }
    fn controller(interval: u32) -> (Controller, Instant) {
        let now = Instant::now();
        let s = OverlaySettings {
            quota_carousel_enabled: true,
            quota_carousel_interval_seconds: interval,
            ..Default::default()
        };
        let mut c = Controller::new(&s);
        c.advance(candidates(), BTreeSet::new(), now, true, false);
        (c, now)
    }
    fn advance(c: &mut Controller, now: Instant) {
        c.advance(candidates(), BTreeSet::new(), now, true, false);
    }
    #[test]
    fn startup_fallback_discards_an_early_passthrough_snapshot_at_revision_zero() {
        let mut settings = OverlaySettings { mouse_passthrough: true, ..Default::default() };
        let mut c = Controller::new(&settings);
        c.settings = Some(Arc::new(DisplaySettings::new(&settings, 0)));
        c.disable_startup_passthrough(&mut settings);
        assert!(c.settings.is_none());
        assert!(!DisplaySettings::new(&settings, 0).mouse_passthrough);
        c.reconcile_native(Some(true), Some(false), Some(true));
        assert!(c.interactions.contains("hover"));
        c.reconcile_native(Some(false), Some(false), Some(true));
        assert!(!c.interactions.contains("hover"));
    }
    #[test]
    fn idle_checks_share_watchdog_without_skipping_dwell_or_manual_deadlines() {
        let (mut c, now) = controller(4);
        let second = Duration::from_secs(1);
        assert_eq!(c.next_check(now), now + second);
        let before = now + Duration::from_millis(3920);
        assert_eq!(c.next_check(before), now + second * 4);
        c.interactions.insert("hover".into());
        assert_eq!(c.next_check(now), now + Duration::from_millis(250));
        c.interactions.clear();
        c.manual_until = Some(now + second * 30);
        assert_eq!(c.next_check(now + second * 5), now + second * 6);
        assert_eq!(c.next_check(now + Duration::from_millis(29700)), now + second * 30);
        c.manual_until = None;
        c.snapshot.candidates.clear();
        assert_eq!(c.next_check(now + second * 5), now + second * 6);
    }
    #[test]
    fn each_interval_rotates_in_order_only_after_a_complete_dwell() {
        for interval in [3, 8, 30] {
            let (mut c, now) = controller(interval);
            let seconds = Duration::from_secs(interval as u64);
            advance(&mut c, now + seconds - Duration::from_millis(1));
            assert_eq!(c.snapshot.effective_provider, Provider::Codex);
            for (i, p) in [Provider::Claude, Provider::Dsh, Provider::Antigravity, Provider::MiniMax, Provider::Codex]
                .into_iter()
                .enumerate()
            {
                advance(&mut c, now + seconds * (i as u32 + 1));
                assert_eq!(c.snapshot.effective_provider, p);
            }
        }
    }
    #[test]
    fn visible_pill_rotates_and_refolding_preserves_the_post_hover_deadline() {
        for interval in 3..=30 {
            let (mut c, start) = controller(interval);
            let dwell = Duration::from_secs(interval as u64);
            let mut dock = DockStateInfo {
                docked: true, expanded: false, edge: Some(crate::dock::Edge::Right), hidden: false,
            };
            let mut tick = |at, expanded, hover| {
                dock.expanded = expanded;
                c.reconcile_native(Some(hover), Some(true), Some(true));
                let pauses = c.dock_pauses(&dock, false, false);
                c.advance(candidates(), pauses, at, true, false);
                c.snapshot.clone()
            };
            let pill = tick(start + dwell, false, false);
            assert_eq!(pill.status, "rotating");
            assert_eq!(pill.effective_provider, Provider::Claude);
            let hover = tick(start + dwell * 2, true, true);
            assert!(hover.pause_reasons.contains("hover"));
            let left = start + dwell * 3;
            assert_eq!(tick(left, true, false).effective_provider, Provider::Claude);
            tick(left + Duration::from_millis(400), false, false);
            assert_eq!(tick(left + dwell - Duration::from_millis(1), false, false).effective_provider, Provider::Claude);
            assert_eq!(tick(left + dwell, false, false).effective_provider, Provider::Dsh);
        }
    }

    #[test]
    fn folding_clears_only_stale_focus_and_preserves_manual_hold_and_real_pauses() {
        let (mut c, now) = controller(4);
        let mut dock = DockStateInfo {
            docked: true, expanded: true, edge: Some(crate::dock::Edge::Top), hidden: false,
        };
        c.configure(&OverlaySettings {
            provider: Provider::Claude, quota_carousel_enabled: true,
            quota_carousel_interval_seconds: 4, ..Default::default()
        }, true, now);
        c.interactions.insert("focus".into());
        c.reconcile_native(Some(false), Some(true), Some(true));
        let pauses = c.dock_pauses(&dock, false, false);
        c.advance(candidates(), pauses, now, true, false);
        assert!(c.snapshot.pause_reasons.contains("focus"));
        dock.expanded = false;
        let pauses = c.dock_pauses(&dock, false, false);
        c.advance(candidates(), pauses, now + Duration::from_millis(400), true, false);
        assert_eq!(c.snapshot.status, "manualHold");
        advance(&mut c, now + Duration::from_secs(29));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        advance(&mut c, now + Duration::from_secs(30));
        assert_eq!(c.snapshot.effective_provider, Provider::Dsh);
        assert!(c.dock_pauses(&dock, true, false).contains("interaction"));
        assert!(c.dock_pauses(&dock, false, true).contains("hidden"));
        dock.hidden = true;
        assert!(c.dock_pauses(&dock, false, false).contains("hidden"));
    }

    #[test]
    fn manual_selection_holds_exactly_thirty_seconds_without_an_extra_interval() {
        let (mut c, now) = controller(8);
        let s = OverlaySettings {
            provider: Provider::Dsh,
            quota_carousel_enabled: true,
            ..Default::default()
        };
        c.configure(&s, true, now);
        advance(&mut c, now + Duration::from_secs(29));
        assert_eq!(c.snapshot.effective_provider, Provider::Dsh);
        advance(&mut c, now + Duration::from_secs(30));
        assert_eq!(c.snapshot.effective_provider, Provider::Antigravity);
    }
    #[test]
    fn tray_menu_holds_selection_and_restarts_a_full_interval_even_between_ticks() {
        let (mut c, start) = controller(3);
        let at = |seconds| start + Duration::from_secs(seconds);
        c.tray_visibility(true, at(2));
        advance(&mut c, at(8));
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        assert!(c.snapshot.pause_reasons.contains("interaction"));
        c.tray_visibility(false, at(9));
        advance(&mut c, at(9));
        advance(&mut c, at(11));
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        advance(&mut c, at(12));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        c.tray_visibility(true, at(13));
        c.tray_visibility(false, at(14));
        advance(&mut c, at(15));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        advance(&mut c, at(17));
        assert_eq!(c.snapshot.effective_provider, Provider::Dsh);
    }

    #[test]
    fn overlapping_pause_reasons_and_resume_restart_the_full_interval() {
        let (mut c, now) = controller(8);
        c.interactions.insert("hover".into());
        c.interactions.insert("focus".into());
        advance(&mut c, now + Duration::from_secs(10));
        c.interactions.remove("hover");
        advance(&mut c, now + Duration::from_secs(20));
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        assert_eq!(c.snapshot.pause_reasons.len(), 1);
        c.interactions.clear();
        advance(&mut c, now + Duration::from_secs(30));
        advance(&mut c, now + Duration::from_secs(37));
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        advance(&mut c, now + Duration::from_secs(38));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        c.advance(
            candidates(),
            BTreeSet::new(),
            now + Duration::from_secs(900),
            true,
            true,
        );
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        advance(&mut c, now + Duration::from_secs(908));
        assert_eq!(c.snapshot.effective_provider, Provider::Dsh);
    }
    #[test]
    fn candidate_changes_preserve_current_dwell_and_zero_one_candidates_do_not_loop() {
        let (mut c, now) = controller(8);
        let only = vec![candidates()[1].clone()];
        c.interactions.insert("hover".into());
        c.advance(only.clone(), BTreeSet::new(), now, true, false);
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        c.interactions.clear();
        c.advance(only.clone(), BTreeSet::new(), now, true, false);
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        c.advance(
            only.clone(),
            BTreeSet::new(),
            now + Duration::from_secs(8),
            true,
            false,
        );
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        c.advance(
            vec![],
            BTreeSet::new(),
            now + Duration::from_secs(40),
            true,
            false,
        );
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        c.advance(
            only,
            BTreeSet::new(),
            now + Duration::from_secs(50),
            true,
            false,
        );
        assert_eq!(c.snapshot.status, "waiting");
    }
    /// Codex, a DSH that is using the second of its two accounts, and MiniMax.
    fn with_accounts() -> Vec<Candidate> {
        let all = candidates();
        let dsh = |id: &str, number, active| Candidate {
            account: Some(Account { id: id.into(), number, active }),
            ..all[2].clone()
        };
        vec![all[0].clone(), dsh("a", 1, false), dsh("b", 2, true), all[4].clone()]
    }
    fn show_at(c: &mut Controller, now: Instant, slides: Vec<Candidate>) -> (Provider, Option<u32>) {
        c.advance(slides, BTreeSet::new(), now, true, false);
        (c.snapshot.effective_provider, c.snapshot.account.as_ref().map(|account| account.number))
    }
    #[test]
    fn accounts_take_turns_at_the_place_of_their_source() {
        let (mut c, now) = controller(8);
        let turns: Vec<_> = (1..=5)
            .map(|turn| show_at(&mut c, now + Duration::from_secs(8 * turn), with_accounts()))
            .collect();
        assert_eq!(turns, [
            (Provider::Dsh, Some(1)),
            (Provider::Dsh, Some(2)),
            (Provider::MiniMax, None),
            (Provider::Codex, None),
            (Provider::Dsh, Some(1)),
        ]);
    }
    #[test]
    fn a_manual_choice_shows_the_active_account_and_no_rotation_names_none() {
        let (mut c, start) = controller(8);
        let at = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(show_at(&mut c, at(8), with_accounts()), (Provider::Dsh, Some(1)));
        let mut s = OverlaySettings {
            provider: Provider::Dsh,
            quota_carousel_enabled: true,
            ..Default::default()
        };
        c.configure(&s, true, at(9));
        let mut switched = with_accounts();
        for (slide, active) in [(1, true), (2, false)] {
            switched[slide].account.as_mut().unwrap().active = active;
        }
        // The choice also follows a switch of the active account in DSH.
        for (held, slides, number) in [(9, with_accounts(), 2), (20, switched, 1), (38, with_accounts(), 2)] {
            assert_eq!(show_at(&mut c, at(held), slides), (Provider::Dsh, Some(number)));
            assert_eq!(c.snapshot.status, "manualHold");
        }
        assert_eq!(show_at(&mut c, at(39), with_accounts()), (Provider::MiniMax, None));
        s.quota_carousel_enabled = false;
        c.configure(&s, false, at(40));
        assert_eq!(show_at(&mut c, at(40), with_accounts()), (Provider::Dsh, None));
    }
    #[test]
    fn an_account_that_drops_out_gives_way_like_a_source_and_a_last_one_loses_its_name() {
        let (mut c, start) = controller(8);
        let at = |seconds| start + Duration::from_secs(seconds);
        let without_second = || {
            let mut slides = with_accounts();
            slides.remove(2);
            slides
        };
        show_at(&mut c, at(8), with_accounts());
        assert_eq!(show_at(&mut c, at(16), with_accounts()), (Provider::Dsh, Some(2)));
        // Someone is pointing at it: nothing moves until they leave.
        c.interactions.insert("hover".into());
        assert_eq!(show_at(&mut c, at(17), without_second()), (Provider::Dsh, Some(2)));
        c.interactions.clear();
        assert_eq!(show_at(&mut c, at(18), without_second()), (Provider::Dsh, Some(2)));
        assert_eq!(show_at(&mut c, at(26), without_second()), (Provider::Codex, None));
        assert_eq!(show_at(&mut c, at(34), with_accounts()), (Provider::Dsh, Some(1)));
        // With one account left there is nothing to name, until DSH has a
        // second one again. The dwell goes on through both changes.
        assert_eq!(show_at(&mut c, at(35), candidates()), (Provider::Dsh, None));
        assert_eq!(show_at(&mut c, at(36), with_accounts()), (Provider::Dsh, Some(2)));
        assert_eq!(show_at(&mut c, at(42), with_accounts()), (Provider::MiniMax, None));
    }
    #[test]
    fn without_any_slide_the_source_goes_back_to_its_active_account() {
        let (mut c, now) = controller(8);
        assert_eq!(show_at(&mut c, now + Duration::from_secs(8), with_accounts()), (Provider::Dsh, Some(1)));
        // DSH left the rotation, or its readings are too old, and so are all others.
        assert_eq!(show_at(&mut c, now + Duration::from_secs(9), vec![]), (Provider::Dsh, None));
    }
    #[test]
    fn committed_interval_resets_deadline_without_changing_page() {
        let (mut c, now) = controller(8);
        let s = OverlaySettings {
            quota_carousel_enabled: true,
            quota_carousel_interval_seconds: 3,
            ..Default::default()
        };
        c.configure(&s, false, now + Duration::from_secs(7));
        advance(&mut c, now + Duration::from_secs(9));
        assert_eq!(c.snapshot.effective_provider, Provider::Codex);
        advance(&mut c, now + Duration::from_secs(10));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
    }
    #[test]
    fn candidate_freshness_retains_inclusive_time_boundaries() {
        assert!(fresh_reading(1005, 1000, 30));
        assert!(!fresh_reading(1006, 1000, 30));
        assert!(fresh_reading(880, 1000, 30));
        assert!(!fresh_reading(879, 1000, 30));
        assert!(fresh_reading(400, 1000, 300));
        assert!(!fresh_reading(399, 1000, 300));
    }

    #[test]
    fn native_visibility_matches_the_pause_and_interaction_rules() {
        for visible in [None, Some(false), Some(true)] {
            for minimized in [None, Some(false), Some(true)] {
                let result = native_visibility(visible, minimized);
                assert_eq!(result == Some(false), minimized.unwrap_or(false) || !visible.unwrap_or(true));
                assert_eq!(result == Some(true), visible == Some(true) && minimized == Some(false));
            }
        }
    }

    #[test]
    fn failed_native_queries_preserve_dom_tokens_and_explicit_visibility_clears_them() {
        let (mut c, _) = controller(8);
        c.interactions.extend(["hover".into(), "focus".into()]);
        c.reconcile_native(None, None, None);
        assert_eq!(c.interactions.len(), 2);
        c.reconcile_native(Some(false), None, Some(true));
        assert!(!c.interactions.contains("hover"));
        assert!(c.interactions.contains("focus"));
        c.reconcile_native(Some(true), Some(true), Some(true));
        assert_eq!(c.interactions.len(), 2);
        c.reconcile_native(None, None, Some(false));
        assert!(c.interactions.is_empty());
    }
    #[test]
    fn reopening_and_interval_changes_discard_obsolete_recovery_deadlines() {
        let (mut c, now) = controller(30);
        c.interactions.insert("hover".into());
        advance(&mut c, now);
        c.interactions.clear();
        advance(&mut c, now + Duration::from_secs(1));
        let mut settings = OverlaySettings {
            quota_carousel_enabled: false,
            ..Default::default()
        };
        c.configure(&settings, false, now + Duration::from_secs(2));
        assert!(c.resume_until.is_none());
        settings.quota_carousel_enabled = true;
        settings.quota_carousel_interval_seconds = 3;
        c.configure(&settings, false, now + Duration::from_secs(3));
        advance(&mut c, now + Duration::from_secs(6));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        c.interactions.insert("hover".into());
        advance(&mut c, now + Duration::from_secs(7));
        c.interactions.clear();
        advance(&mut c, now + Duration::from_secs(8));
        settings.quota_carousel_interval_seconds = 4;
        c.configure(&settings, false, now + Duration::from_secs(9));
        advance(&mut c, now + Duration::from_secs(12));
        assert_eq!(c.snapshot.effective_provider, Provider::Claude);
        advance(&mut c, now + Duration::from_secs(13));
        assert_eq!(c.snapshot.effective_provider, Provider::Dsh);
    }
}
