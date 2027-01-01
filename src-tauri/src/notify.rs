use std::fs;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{async_runtime::JoinHandle, AppHandle, Emitter, Manager};

use crate::codex::{CodexUsage, RawCodexUsage};
use crate::commands::{AppState, ProviderRuntime};
use crate::config::{Provider, ProviderConfig, SoundMode};
#[cfg(test)]
use crate::config::ConfigManager;
use crate::tray::{TrayPresentationSink, TrayReadStatus};

const POST_RESET_GRACE_SECS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaKind {
    FiveHour,
    Week,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaCycleState {
    pub last_seen_resets_at: Option<i64>,
    pub last_handled_boundary: Option<i64>,
    /// A sudden early shift may be a single zero-usage glitch. Keep the
    /// original timer until a second independent sample agrees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_week: Option<crate::weekly_window::EarlyWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_observed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub had_usage: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota_pool: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct ResetStateFile {
    pub five_hour: QuotaCycleState,
    pub weekly: QuotaCycleState,
    pub last_notify_error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotificationStatus {
    Enabled,
    Disabled,
    Unavailable,
}

struct PendingFetch {
    boundary: i64,
    task: JoinHandle<()>,
}

#[derive(Default)]
pub struct PendingResetFetches {
    five_hour: Option<PendingFetch>,
    weekly: Option<PendingFetch>,
}

impl PendingResetFetches {
    pub fn cancel_all(&mut self) {
        for pending in [&mut self.five_hour, &mut self.weekly] {
            if let Some(fetch) = pending.take() { fetch.task.abort(); }
        }
    }
    fn cancel_kind(&mut self, kind: QuotaKind) {
        if let Some(fetch) = self.slot_mut(kind).take() { fetch.task.abort(); }
    }
    fn slot_mut(&mut self, kind: QuotaKind) -> &mut Option<PendingFetch> {
        match kind {
            QuotaKind::FiveHour => &mut self.five_hour,
            QuotaKind::Week => &mut self.weekly,
        }
    }
}

pub fn load_reset_state(config: &ProviderConfig) -> ResetStateFile {
    fs::read_to_string(config.reset_state_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_reset_state(config: &ProviderConfig, state: &ResetStateFile) -> Result<(), String> {
    agent_bridge::write_json_atomic(&config.reset_state_path(), state)
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct CycleTransition {
    changed: bool,
    notify_boundary: Option<i64>,
    cancel_timer: bool,
}

fn advance_cycle(
    cycle: &mut QuotaCycleState,
    new_resets_at: Option<i64>,
    now: i64,
) -> CycleTransition {
    let Some(new_resets_at) = new_resets_at.filter(|timestamp| *timestamp > 0) else {
        return CycleTransition::default();
    };

    let Some(old_resets_at) = cycle.last_seen_resets_at else {
        cycle.last_seen_resets_at = Some(new_resets_at);
        return CycleTransition { changed: true, ..Default::default() };
    };

    // Ignore timestamp regressions. A later valid response can still advance from
    // the last trustworthy boundary without turning clock/server drift into a reset.
    if new_resets_at <= old_resets_at {
        return CycleTransition::default();
    }

    cycle.last_seen_resets_at = Some(new_resets_at);
    let crossed = old_resets_at <= now;
    let already_handled = cycle.last_handled_boundary == Some(old_resets_at);
    if crossed {
        cycle.last_handled_boundary = Some(old_resets_at);
    }

    CycleTransition {
        changed: true,
        notify_boundary: (crossed && !already_handled).then_some(old_resets_at),
        cancel_timer: false,
    }
}

// Both windows must agree on which observations can replace an identity.
// Keep their actual reset rules separate (idle recovery vs. weekly rollover).
fn verified_identity<'a>(
    cycle: &QuotaCycleState,
    raw: &'a RawCodexUsage,
    now: i64,
    max_age: i64,
    display_only: bool,
) -> Option<(&'a str, bool)> {
    // Only Antigravity projects a quota pool. Its display account can be
    // synthetic and Auto may borrow a model from a different observation.
    if raw.quota_pool.is_some() && raw.notification_five_hour.is_none() {
        return None;
    }
    let account = raw.account_id.as_deref().filter(|id| !id.trim().is_empty())?;
    let at = raw.fetched_at;
    let pool_missing = cycle.quota_pool.is_some() && raw.quota_pool.is_none();
    let superseded = cycle.last_observed_at.is_some_and(|previous| at <= previous);
    if display_only || at <= 0 || at > now.saturating_add(5) || now.saturating_sub(at) > max_age
        || pool_missing || superseded {
        return None;
    }
    let changed = cycle.account_id.as_deref()
        .map_or(cycle.last_seen_resets_at.is_some(), |old| old != account)
        || raw.quota_pool != cycle.quota_pool.as_deref();
    Some((account, changed))
}

// Explicit unlimited is an observation, unlike an absent or malformed row.
// A finite limit returning later must establish a new baseline first.
fn retire_unlimited(cycle: &mut QuotaCycleState, account: &str, at: i64) -> CycleTransition {
    *cycle = QuotaCycleState {
        account_id: Some(account.into()), last_observed_at: Some(at), ..Default::default()
    };
    CycleTransition { changed: true, cancel_timer: true, notify_boundary: None }
}

fn advance_weekly(
    cycle: &mut QuotaCycleState,
    raw: &RawCodexUsage,
    now: i64,
    max_age: i64,
    display_only: bool,
) -> CycleTransition {
    let Some((account, changed)) = verified_identity(cycle, raw, now, max_age, display_only) else {
        return CycleTransition::default();
    };
    if raw.minimax.week_unlimited {
        return retire_unlimited(cycle, account, raw.fetched_at);
    }
    let boundary = raw.weekly.resets_at.filter(|at| *at > 0);
    if changed {
        // A verified switch retires the old timer even if the new account
        // does not yet report a weekly window.
        *cycle = QuotaCycleState::default();
    } else if boundary.is_none() {
        return CycleTransition::default();
    }
    cycle.account_id = Some(account.into());
    cycle.quota_pool = raw.quota_pool.map(str::to_owned);
    cycle.last_observed_at = Some(raw.fetched_at);
    let at = now.min(raw.fetched_at);
    let previous = cycle.pending_week.take();
    let used = raw.weekly.used_percent;
    if let (Some(old), Some(new), Some(used)) = (cycle.last_seen_resets_at, boundary, used) {
        if cycle.had_usage != Some(false) {
            cycle.pending_week = crate::weekly_window::EarlyWindow::pending_reminder(previous, old, new, used, at);
            if cycle.pending_week.is_some() {
                return CycleTransition { changed: true, ..Default::default() };
            }
        }
    }
    let transition = advance_cycle(cycle, boundary, at);
    if transition.changed {
        cycle.had_usage = used.map(|v| v > 0.0);
    } else if boundary == cycle.last_seen_resets_at && used.is_some_and(|v| v > 0.0) {
        cycle.had_usage = Some(true);
    }
    CycleTransition {
        changed: true, // Persist the observation time even within the same week.
        notify_boundary: transition.notify_boundary,
        cancel_timer: changed,
    }
}

fn advance_five_hour(
    cycle: &mut QuotaCycleState,
    raw: &RawCodexUsage,
    now: i64,
    max_age: i64,
    display_only: bool,
) -> CycleTransition {
    let skipped = CycleTransition::default();
    let Some((account, identity_changed)) = verified_identity(cycle, raw, now, max_age, display_only) else {
        return skipped;
    };
    if raw.minimax.five_hour_unlimited {
        return retire_unlimited(cycle, account, raw.fetched_at);
    }
    let window = raw.notification_five_hour.as_ref().unwrap_or(&raw.five_hour);
    let at = raw.fetched_at;
    if window.resets_at.is_some_and(|boundary| boundary <= 0) {
        return skipped;
    }
    let Some(used) = window.used_percent.filter(|used| used.is_finite() && (0.0..=100.0).contains(used)) else {
        if identity_changed {
            *cycle = QuotaCycleState {
                account_id: Some(account.into()),
                quota_pool: raw.quota_pool.map(str::to_owned),
                last_observed_at: Some(at),
                ..Default::default()
            };
            return CycleTransition { changed: true, notify_boundary: None, cancel_timer: true };
        }
        return skipped;
    };

    if identity_changed {
        *cycle = QuotaCycleState::default();
    }
    cycle.account_id = Some(account.into());
    if let Some(pool) = raw.quota_pool {
        cycle.quota_pool = Some(pool.into());
    }
    cycle.last_observed_at = Some(at);

    let new_boundary = window.resets_at.filter(|boundary| *boundary > 0);
    let old_boundary = cycle.last_seen_resets_at;
    let mut notify_boundary = None;
    match (old_boundary, new_boundary) {
        (None, Some(new)) => {
            cycle.last_seen_resets_at = Some(new);
            cycle.had_usage = Some(used > 0.0);
        }
        (Some(old), Some(new)) if new > old => {
            // A later deadline can be the first message in a new window. It
            // does not establish that the old window recovered while idle.
            if old <= at { cycle.last_handled_boundary = Some(old); }
            cycle.last_seen_resets_at = Some(new);
            cycle.had_usage = Some(used > 0.0);
        }
        (Some(old), Some(new)) if new == old => {
            if used > 0.0 { cycle.had_usage = Some(true); }
        }
        (Some(old), None) if used == 0.0 && old <= at => {
            // Only a fresh, explicit zero-usage reading with no active reset
            // time confirms recovery. Missing percentages do not reach here.
            if cycle.had_usage == Some(true) && cycle.last_handled_boundary != Some(old) {
                notify_boundary = Some(old);
            }
            cycle.last_handled_boundary = Some(old);
            cycle.had_usage = Some(false);
        }
        _ => {}
    }
    CycleTransition { changed: true, notify_boundary, cancel_timer: identity_changed }
}

pub async fn process_usage_success<S: TrayPresentationSink>(sink: &S, state: &Arc<ProviderRuntime>, usage: &CodexUsage, raw: &RawCodexUsage) {
    let settings = {
        let settings = state.settings.lock().await;
        let mut status = state.tray_read_status.lock().await;
        if usage.five_hour_remaining_percent.is_some() || usage.week_remaining_percent.is_some()
            || usage.minimax.five_hour_unlimited || usage.minimax.week_unlimited || usage.has_credits {
            state.has_reading.store(true, std::sync::atomic::Ordering::Release);
        }
        *status = TrayReadStatus::Success;
        {
            let _tray = state.tray_gate.lock().unwrap_or_else(|p| p.into_inner());
            if state.is_displayed() { sink.present(crate::tray::runtime_presentation(state, &settings, *status)); }
        }
        settings.clone()
    };
    crate::monitor::publish_runtime(sink, state).await;
    if let Some(app) = sink.app_handle() {
        if state.is_displayed() {
            if let Some(owner) = app.try_state::<Arc<AppState>>() {
                crate::dock::keep_in_work_area(app, owner.inner()).await;
            }
        }

        maybe_notify_cycles(app, state, raw, settings.preference(state.provider), &settings.language).await;
    }
}

async fn maybe_notify_cycles(
    app: &AppHandle,
    state: &Arc<ProviderRuntime>,
    raw: &RawCodexUsage,
    pref: crate::config::ProviderPreference,
    language: &str,
) {
    let now = unix_now();
    let mut current = state.reset_state.lock().await;
    let mut next = current.clone();
    let display_only = state.provider == Provider::Codex
        && state.reader.lock().unwrap_or_else(|p| p.into_inner()).display_only();
    let max_age = match state.provider {
        Provider::Claude => agent_bridge::SNAPSHOT_FRESH_SECS,
        Provider::Dsh => 300,
        Provider::Codex | Provider::Antigravity | Provider::MiniMax => 30,
    };
    let five = advance_five_hour(&mut next.five_hour, raw, now, max_age, display_only);
    let week = advance_weekly(&mut next.weekly, raw, now, max_age, display_only);
    if !five.changed && !week.changed {
        return;
    }

    // Both windows share one file. Commit the two observation times together
    // before scheduling a timer or emitting a notification for either window.
    if let Err(error) = save_reset_state(&state.config_manager, &next) {
        drop(current);
        for (kind, transition) in [(QuotaKind::FiveHour, five), (QuotaKind::Week, week)] {
            if transition.changed {
                record_notify_error(app, state, kind, error.clone()).await;
            }
        }
        return;
    }
    let five_boundary = next.five_hour.last_seen_resets_at;
    let week_boundary = next.weekly.last_seen_resets_at;
    *current = next;
    drop(current);

    for (kind, transition, accepted) in [
        (QuotaKind::FiveHour, five, five_boundary),
        (QuotaKind::Week, week, week_boundary),
    ] {
        if !transition.changed {
            continue;
        }
        if transition.cancel_timer {
            state.pending_reset_fetches.lock().await.cancel_kind(kind);
        }
        // Never arm a timer from a raw, potentially regressed timestamp.
        schedule_post_reset_fetch(app, state, kind, accepted).await;
        let Some(boundary) = transition.notify_boundary else { continue };
        let (enabled, mode, path) = match kind {
            QuotaKind::FiveHour => (pref.five_hour_reset_notification, pref.five_hour_sound_mode, pref.five_hour_sound_path.clone()),
            QuotaKind::Week => (pref.weekly_reset_notification, pref.weekly_sound_mode, pref.weekly_sound_path.clone()),
        };
        if !enabled {
            continue;
        }
        if let Err(error) = show_quota_reset(app, state, kind, mode, path, language) {
            record_notify_error(app, state, kind, error).await;
            continue;
        }
        let mut reset_state = state.reset_state.lock().await;
        if reset_state.last_notify_error.take().is_some() {
            let _ = save_reset_state(&state.config_manager, &reset_state);
        }
        drop(reset_state);
        let _ = app.emit("quota_reset", QuotaResetEvent { kind, boundary });
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct QuotaResetEvent {
    kind: QuotaKind,
    boundary: i64,
}

async fn record_notify_error(
    app: &AppHandle,
    state: &Arc<ProviderRuntime>,
    kind: QuotaKind,
    error: String,
) {
    eprintln!("Could not notify for {kind:?} quota reset: {error}");
    let mut reset_state = state.reset_state.lock().await;
    reset_state.last_notify_error = Some(error.clone());
    let _ = save_reset_state(&state.config_manager, &reset_state);
    let _ = app.emit(
        "quota_reset_error",
        serde_json::json!({ "kind": kind, "error": error }),
    );
}

fn show_quota_reset(
    app: &AppHandle,
    state: &Arc<ProviderRuntime>,
    kind: QuotaKind,
    sound_mode: SoundMode,
    sound_path: Option<String>,
    language: &str,
) -> Result<(), String> {
    let (base_title, body) = notification_copy(kind, language);
    let provider = match state.provider {
        Provider::Claude => "Claude",
        Provider::MiniMax => "MiniMax Code",
        Provider::Dsh => "DSH",
        Provider::Antigravity => "Antigravity",
        Provider::Codex => "Codex",
    };
    let title = format!("{provider} — {base_title}");
    let title = title.as_str();
    // notify-rust treats an omitted Windows sound as an explicitly silent toast.
    let system_sound = cfg!(windows).then_some("Default");
    match sound_mode {
        SoundMode::Windows => show_notification(app, title, body, system_sound),
        SoundMode::Custom => {
            #[cfg(windows)]
            if let (Some(path), Some(audio)) = (sound_path.filter(|path| !path.is_empty()), state.audio.get()) {
                let toast_result = show_toast(title, body, None, &app.config().identifier);
                audio.enqueue_notification(path.into(), kind, state.provider);
                return toast_result;
            }
            #[cfg(not(windows))]
            let _ = (state, sound_path);
            // No selected file or an unavailable worker: keep an audible Windows
            // notification instead of silently suppressing every sound.
            show_notification(app, title, body, system_sound)
        }
    }
}

fn show_default_notification(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    show_notification(app, title, body, None)
}

fn show_notification(
    app: &AppHandle,
    title: &str,
    body: &str,
    sound: Option<&str>,
) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    let mut notification = app.notification().builder().title(title).body(body);
    if let Some(sound) = sound {
        notification = notification.sound(sound);
    }
    notification.show().map_err(|error| error.to_string())
}

/// Which Claude sign-in alerts were already announced, kept across restarts so
/// each sign-in is announced once, not on every read or start.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct SignInNotices {
    /// The current expired login was announced; cleared once a read succeeds.
    expired: bool,
    /// The renewal end date whose advance warning was shown.
    expiring_for: Option<i64>,
}

const SIGN_IN_NOTICES_FILE: &str = "claude-sign-in-notices.json";

/// The alert to announce now, if any, recording it in `sent`.
pub(crate) fn sign_in_notice(sent: &mut SignInNotices, alert: Option<crate::claude::live::SignInAlert>) -> Option<crate::claude::live::SignInAlert> {
    use crate::claude::live::SignInKind;
    match alert {
        Some(alert) if alert.kind == SignInKind::Expired => (!std::mem::replace(&mut sent.expired, true)).then_some(alert),
        Some(alert) => {
            sent.expired = false;
            (sent.expiring_for != alert.expires_at).then(|| { sent.expiring_for = alert.expires_at; alert })
        }
        None => {
            sent.expired = false;
            None
        }
    }
}

/// Shows a Windows notification when Claude Code's terminal login has expired
/// or stops renewing within three days. Each is shown once per sign-in.
pub async fn announce_claude_sign_in(app: &AppHandle, state: &ProviderRuntime) {
    let language = {
        let settings = state.settings.lock().await;
        if !settings.claude_live_polling { return; }
        settings.language.clone()
    };
    let alert = state.claude_sign_in(true);
    let path = state.config_manager.runtime_dir().join(SIGN_IN_NOTICES_FILE);
    let before: SignInNotices = agent_bridge::read_json(&path).unwrap_or_default();
    let mut sent = before.clone();
    let notice = sign_in_notice(&mut sent, alert);
    if sent == before { return; }
    // Record first: a notice that cannot be recorded would repeat every read.
    if let Err(error) = agent_bridge::write_json_atomic(&path, &sent) {
        eprintln!("Could not record the Claude sign-in notice: {error}");
        return;
    }
    if let Some(alert) = notice {
        let (title, body) = sign_in_notification_copy(alert, &language, |at| {
            chrono::DateTime::from_timestamp(at, 0)
                .map(|time| time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_default()
        });
        if let Err(error) = show_default_notification(app, title, &body) {
            eprintln!("Could not show the Claude sign-in notification: {error}");
        }
    }
}

pub(crate) fn sign_in_notification_copy(
    alert: crate::claude::live::SignInAlert,
    language: &str,
    format_time: impl Fn(i64) -> String,
) -> (&'static str, String) {
    use crate::claude::live::SignInKind;
    let locale = crate::commands::resolve_locale(language);
    if alert.kind == SignInKind::Expired {
        return match locale {
            "zh-CN" => ("Claude — 登录已过期", "Claude Code 终端登录已过期。请在设置的“Claude Code 连接”中点“打开登录窗口”，或在终端运行 claude 并输入 /login。在此之前，悬浮窗显示上次读数。".into()),
            "zh-Hant" => ("Claude — 登入已過期", "Claude Code 終端登入已過期。請在設定的「Claude Code 連線」中點「開啟登入視窗」，或在終端機執行 claude 並輸入 /login。在此之前，懸浮窗顯示上次讀數。".into()),
            "ru-RU" => ("Claude — вход истёк", "Вход Claude Code в терминале истёк. Нажмите «Открыть окно входа» в разделе «Подключение Claude Code» настроек или запустите claude в терминале и введите /login. До этого оверлей показывает последние данные.".into()),
            _ => ("Claude — sign-in expired", "Claude Code's terminal sign-in has expired. Click Open sign-in window under Claude Code connection in Settings, or run claude in a terminal and type /login. Until then the overlay shows the last reading.".into()),
        };
    }
    let time = alert.expires_at.map(format_time).unwrap_or_default();
    match locale {
        "zh-CN" => ("Claude — 登录即将过期", format!("Claude Code 终端登录将于 {time} 停止续期。请在此之前在设置中点“打开登录窗口”，或在终端运行 /login，以保持实时读数。")),
        "zh-Hant" => ("Claude — 登入即將過期", format!("Claude Code 終端登入將於 {time} 停止續期。請在此之前於設定中點「開啟登入視窗」，或在終端機執行 /login，以保持即時讀數。")),
        "ru-RU" => ("Claude — вход скоро истечёт", format!("Вход Claude Code в терминале перестанет продлеваться {time}. Заранее нажмите «Открыть окно входа» в настройках или выполните /login в терминале, чтобы данные обновлялись.")),
        _ => ("Claude — sign-in expires soon", format!("Claude Code's terminal sign-in stops renewing at {time}. Before then, click Open sign-in window in Settings or run /login in a terminal to keep live readings.")),
    }
}

/// Announces a found update from the backend, so a check that finishes right
/// at launch never depends on the overlay page having registered a listener.
pub fn show_update_notification(app: &AppHandle, language: &str, version: &str, ready: bool) {
    let (title, body) = update_notification_copy(language, version, ready);
    if let Err(error) = show_default_notification(app, title, &body) {
        eprintln!("Could not show update notification: {error}");
    }
}

pub fn show_update_blocked_notification(app: &AppHandle, language: &str) {
    let (title, body) = update_blocked_notification_copy(language);
    if let Err(error) = show_default_notification(app, title, body) {
        eprintln!("Could not show update warning: {error}");
    }
}

pub(crate) fn update_blocked_notification_copy(language: &str) -> (&'static str, &'static str) {
    match crate::commands::resolve_locale(language) {
        "zh-CN" => ("QuotaMaestro 更新已暂停", "无法安全选择更新包。请打开托盘菜单查看恢复提示。"),
        "zh-Hant" => ("QuotaMaestro 更新已暫停", "無法安全選擇更新套件。請開啟系統匣選單查看復原提示。"),
        "ru-RU" => ("Обновление QuotaMaestro приостановлено", "Не удалось безопасно выбрать пакет. Откройте меню в системном трее для дальнейших действий."),
        _ => ("QuotaMaestro update paused", "The update package could not be selected safely. Open the tray menu for recovery guidance."),
    }
}

/// `ready` means the update was downloaded and installs when the app quits.
pub(crate) fn update_notification_copy(language: &str, version: &str, ready: bool) -> (&'static str, String) {
    match crate::commands::resolve_locale(language) {
        "zh-CN" => ("QuotaMaestro（额度指挥家）更新", if ready {
            format!("{version} 版已下载，将在退出时安装。")
        } else {
            format!("发现新版本 {version}。")
        }),
        "zh-Hant" => ("QuotaMaestro（額度指揮家）更新", if ready {
            format!("{version} 版已下載，將在退出時安裝。")
        } else {
            format!("發現新版本 {version}。")
        }),
        "ru-RU" => ("Обновление QuotaMaestro", if ready {
            format!("Версия {version} загружена и будет установлена при выходе.")
        } else {
            format!("Доступна версия {version}.")
        }),
        _ => ("QuotaMaestro update", if ready {
            format!("Version {version} has been downloaded and installs when you quit.")
        } else {
            format!("Version {version} is available.")
        }),
    }
}

fn notification_copy(kind: QuotaKind, language: &str) -> (&'static str, &'static str) {
    let locale = crate::commands::resolve_locale(language);
    match (kind, locale) {
        (_, "zh-CN") => (
            "额度已重置",
            if kind == QuotaKind::FiveHour {
                "5 小时额度已完成重置。"
            } else {
                "每周额度已完成重置。"
            },
        ),
        (_, "zh-Hant") => (
            "額度已重置",
            if kind == QuotaKind::FiveHour {
                "5 小時額度已完成重置。"
            } else {
                "每週額度已完成重置。"
            },
        ),
        (QuotaKind::FiveHour, "ru-RU") => ("Лимит обновлён", "Пятичасовой лимит обновлён."),
        (QuotaKind::Week, "ru-RU") => ("Лимит обновлён", "Недельный лимит обновлён."),
        (QuotaKind::FiveHour, _) => ("Quota reset", "Your 5-hour quota has reset."),
        (QuotaKind::Week, _) => ("Quota reset", "Your weekly quota has reset."),
    }
}

#[cfg(windows)]
fn show_toast(
    title: &str,
    body: &str,
    sound: Option<tauri_winrt_notification::Sound>,
    app_id: &str,
) -> Result<(), String> {
    let title = title.to_string();
    let body = body.to_string();
    let app_id = app_id.to_string();
    std::thread::Builder::new()
        .name("quota-toast".into())
        .spawn(move || {
            use windows::Win32::System::WinRT::{
                RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED,
            };
            let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
                .map_err(|error| error.to_string())?;
            let result = tauri_winrt_notification::Toast::new(&app_id)
                .title(&title)
                .text1(&body)
                .sound(sound)
                .show()
                .map_err(|error| error.to_string());
            unsafe { RoUninitialize() };
            let _ = initialized;
            result
        })
        .map_err(|error| error.to_string())?
        .join()
        .map_err(|_| "Notification thread failed".to_string())?
}

#[cfg(not(windows))]
fn show_toast(_title: &str, _body: &str, _sound: Option<()>, _app_id: &str) -> Result<(), String> {
    Err("Windows notifications are unavailable on this platform".into())
}

fn notification_status_impl(app_id: &str) -> NotificationStatus {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
        use windows::UI::Notifications::{NotificationSetting, ToastNotificationManager};
        let app_id = app_id.to_string();

        return std::thread::Builder::new()
            .name("notification-status".into())
            .spawn(move || {
                if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
                    return NotificationStatus::Unavailable;
                }
                let status =
                    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))
                        .and_then(|notifier| notifier.Setting())
                        .map(|setting| {
                            if setting == NotificationSetting::Enabled {
                                NotificationStatus::Enabled
                            } else {
                                NotificationStatus::Disabled
                            }
                        })
                        .unwrap_or(NotificationStatus::Unavailable);
                unsafe { RoUninitialize() };
                status
            })
            .ok()
            .and_then(|task| task.join().ok())
            .unwrap_or(NotificationStatus::Unavailable);
    }
    #[cfg(not(windows))]
    {
        let _ = app_id;
        NotificationStatus::Unavailable
    }
}

/// Boundary the post-reset timer should be armed for: `Some(boundary)` to
/// (re)schedule, `None` to leave any existing timer untouched. `accepted` must
/// be a boundary already validated and stored by `advance_cycle`; a stale or
/// clock-regressed response never reaches this point, so it can no longer abort
/// the timer of the current cycle.
fn post_reset_fetch_target(existing: Option<i64>, accepted: Option<i64>, now: i64) -> Option<i64> {
    let boundary = accepted?;
    if boundary.saturating_add(POST_RESET_GRACE_SECS) <= now {
        return None;
    }
    if existing == Some(boundary) {
        return None;
    }
    Some(boundary)
}

async fn schedule_post_reset_fetch(
    _app: &AppHandle,
    state: &Arc<ProviderRuntime>,
    kind: QuotaKind,
    accepted_boundary: Option<i64>,
) {
    let now = unix_now();
    let mut pending = state.pending_reset_fetches.lock().await;
    let slot = pending.slot_mut(kind);
    let existing = slot.as_ref().map(|current| current.boundary);
    let Some(boundary) = post_reset_fetch_target(existing, accepted_boundary, now) else {
        return;
    };
    if let Some(previous) = slot.take() {
        previous.task.abort();
    }

    let state = state.clone();
    let deadline = boundary.saturating_add(POST_RESET_GRACE_SECS);
    let wait = Duration::from_secs((deadline - now) as u64);
    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(wait).await;
        {
            let mut pending = state.pending_reset_fetches.lock().await;
            let slot = pending.slot_mut(kind);
            if !slot
                .as_ref()
                .is_some_and(|current| current.boundary == boundary)
            {
                return;
            }
            *slot = None;
        }
        if state.monitor_enabled.load(std::sync::atomic::Ordering::Acquire) {
            // This boundary belongs to this provider, even when another is shown.
            state.polling.lock().unwrap_or_else(|p| p.into_inner()).request_now(std::time::Instant::now());
            state.poll_wake.notify_one();
        }
    });
    *slot = Some(PendingFetch { boundary, task });
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[tauri::command]
pub fn get_notification_status(app: AppHandle) -> NotificationStatus {
    notification_status_impl(&app.config().identifier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::QuotaSnapshot;

    #[test]
    fn update_blocked_notification_points_to_the_tray_in_all_languages() {
        for language in ["en-US", "zh-CN", "zh-Hant", "ru-RU"] {
            let (title, body) = update_blocked_notification_copy(language);
            assert!(!title.is_empty() && !body.is_empty());
            assert!(!body.contains('%') && !body.contains("http"));
        }
    }

    #[test]
    fn minimax_unlimited_retires_finite_timers_without_false_recovery() {
        let mut raw = five_hour_sample(100, Some(45.), Some(110), "active");
        raw.weekly = raw.five_hour.clone();
        let mut state = ResetStateFile::default();
        advance_five_hour(&mut state.five_hour, &raw, 100, 30, false);
        advance_weekly(&mut state.weekly, &raw, 100, 30, false);
        let mut unlimited = raw.clone();
        unlimited.fetched_at = 101;
        unlimited.five_hour = QuotaSnapshot::default();
        unlimited.weekly = QuotaSnapshot::default();
        unlimited.minimax.five_hour_unlimited = true;
        unlimited.minimax.week_unlimited = true;
        assert!(!advance_weekly(&mut state.weekly, &unlimited, 140, 30, false).changed);
        assert_eq!(state.weekly.last_seen_resets_at, Some(110));
        assert!(advance_five_hour(&mut state.five_hour, &unlimited, 101, 30, false).cancel_timer);
        assert!(advance_weekly(&mut state.weekly, &unlimited, 101, 30, false).cancel_timer);
        assert_eq!(state.five_hour.last_seen_resets_at, None);
        assert_eq!(state.weekly.last_seen_resets_at, None);
        raw.fetched_at = 120;
        raw.five_hour.resets_at = Some(200);
        raw.weekly.resets_at = Some(200);
        assert_eq!(advance_five_hour(&mut state.five_hour, &raw, 120, 30, false).notify_boundary, None);
        assert_eq!(advance_weekly(&mut state.weekly, &raw, 120, 30, false).notify_boundary, None);
    }

    fn five_hour_sample(at: i64, used: Option<f64>, boundary: Option<i64>, account: &str) -> RawCodexUsage {
        RawCodexUsage {
            account_id: Some(account.into()),
            five_hour: QuotaSnapshot { used_percent: used, resets_at: boundary, window_duration_mins: Some(300) },
            weekly: QuotaSnapshot::default(),
            credits_display: "—".into(), credits_balance: None, has_credits: false,
            fetched_at: at, minimax: Default::default(), weekly_only: false, antigravity_weekly: None, quota_pool: None, notification_five_hour: None, captured_windows: None,
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "uses the Windows notification plugin with isolated offline readings"]
    async fn native_five_hour_replay_persists_and_emits_only_confirmed_recovery() {
        use crate::config::OverlaySettings;
        use serde_json::{json, Value};
        use std::sync::Mutex;
        use tauri::Listener;

        async fn replay(app: &AppHandle, runtime: &Arc<ProviderRuntime>, sample: &RawCodexUsage) {
            let usage = sample.to_ui(None, None);
            runtime.seed_usage(usage.clone());
            process_usage_success(app, runtime, &usage, sample).await;
        }

        let temp = std::env::temp_dir().canonicalize().unwrap();
        let dir = temp.join(format!("quota-native-reset-{}", uuid::Uuid::new_v4()));
        let config = ConfigManager::with_runtime_dir(dir.clone());
        let mut settings = OverlaySettings::default();
        for provider in Provider::ALL {
            settings.preference_mut(provider).monitor_enabled = false;
        }
        let pref = settings.preference_mut(Provider::Dsh);
        pref.five_hour_reset_notification = true;
        pref.five_hour_sound_mode = SoundMode::Windows;
        pref.weekly_reset_notification = false;
        config.save_settings_checked(&settings).unwrap();
        let state = AppState::for_test(config.clone());
        let runtime = state.monitors.get(Provider::Dsh);

        let mut context = tauri::generate_context!();
        context.config_mut().app.windows.clear();
        context.config_mut().identifier = "com.quotamaestro.native-reset-test".into();
        let app = tauri::Builder::default()
            .any_thread()
            .plugin(tauri_plugin_notification::init())
            .build(context)
            .unwrap();
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured = events.clone();
        app.listen("quota_reset", move |event| {
            captured
                .lock()
                .unwrap()
                .push(serde_json::from_str(event.payload()).unwrap());
        });

        let now = unix_now();
        let old_end = now - 10;
        let first_at = now - 8;
        let new_end = first_at + 5 * 60 * 60;
        let weekly = |resets_at| QuotaSnapshot {
            used_percent: Some(12.0),
            resets_at: Some(resets_at),
            window_duration_mins: Some(7 * 24 * 60),
        };
        let mut old = five_hour_sample(now - 15, Some(25.0), Some(old_end), "fixture-account");
        old.weekly = weekly(old_end);
        let mut first = five_hour_sample(first_at, Some(4.0), Some(new_end), "fixture-account");
        first.weekly = weekly(first_at + 7 * 24 * 60 * 60);

        replay(app.handle(), &runtime, &old).await;
        replay(app.handle(), &runtime, &first).await;
        assert!(events.lock().unwrap().is_empty(), "the first message must stay silent");
        let saved = load_reset_state(&runtime.config_manager);
        assert_eq!(saved.five_hour.last_seen_resets_at, Some(new_end));
        assert_eq!(saved.five_hour.last_handled_boundary, Some(old_end));
        assert_eq!(saved.weekly.last_handled_boundary, Some(old_end));
        assert!(saved.last_notify_error.is_none());

        let recovery_end = now - 5;
        let used = five_hour_sample(
            now - 7,
            Some(32.0),
            Some(recovery_end),
            "fixture-recovery-account",
        );
        replay(app.handle(), &runtime, &used).await;
        assert!(events.lock().unwrap().is_empty(), "an account switch must stay silent");
        let idle = five_hour_sample(now - 3, Some(0.0), None, "fixture-recovery-account");
        replay(app.handle(), &runtime, &idle).await;
        let expected = json!({"kind": "fiveHour", "boundary": recovery_end});
        assert_eq!(*events.lock().unwrap(), vec![expected.clone()]);
        let saved = load_reset_state(&runtime.config_manager);
        assert_eq!(saved.five_hour.last_handled_boundary, Some(recovery_end));
        assert_eq!(saved.weekly.account_id.as_deref(), Some("fixture-recovery-account"));
        assert_eq!(saved.weekly.last_handled_boundary, None);
        assert_eq!(saved.weekly.last_seen_resets_at, None);
        assert!(runtime.pending_reset_fetches.lock().await.weekly.is_none());
        assert!(saved.last_notify_error.is_none());
        runtime.pending_reset_fetches.lock().await.cancel_all();
        drop(runtime);
        drop(state);

        let restarted = AppState::for_test(config);
        let runtime = restarted.monitors.get(Provider::Dsh);
        replay(app.handle(), &runtime, &idle).await;
        let still_idle = five_hour_sample(now - 2, Some(0.0), None, "fixture-recovery-account");
        replay(app.handle(), &runtime, &still_idle).await;
        assert_eq!(*events.lock().unwrap(), vec![expected]);
        assert_eq!(
            load_reset_state(&runtime.config_manager).five_hour.last_handled_boundary,
            Some(recovery_end)
        );
        runtime.pending_reset_fetches.lock().await.cancel_all();

        drop(app);
        let resolved = dir.canonicalize().unwrap();
        assert_eq!(resolved.parent(), Some(temp.as_path()));
        fs::remove_dir_all(resolved).unwrap();
    }

    #[test]
    fn each_sign_in_alert_is_announced_once_per_sign_in() {
        use crate::claude::live::{SignInAlert, SignInKind};
        let expired = Some(SignInAlert { kind: SignInKind::Expired, expires_at: None });
        let expiring = |at| Some(SignInAlert { kind: SignInKind::Expiring, expires_at: Some(at) });
        let mut sent = SignInNotices::default();
        assert_eq!(sign_in_notice(&mut sent, expired), expired);
        // Restarts and repeated failures stay silent until a read succeeds.
        sent = serde_json::from_slice(&serde_json::to_vec(&sent).unwrap()).unwrap();
        assert_eq!(sign_in_notice(&mut sent, expired), None);
        assert_eq!(sign_in_notice(&mut sent, None), None);
        assert!(!sent.expired);
        assert_eq!(sign_in_notice(&mut sent, expired), expired);
        // The advance warning is shown once per renewal end date.
        assert_eq!(sign_in_notice(&mut sent, expiring(5_000)), expiring(5_000));
        assert_eq!(sign_in_notice(&mut sent, expiring(5_000)), None);
        assert_eq!(sign_in_notice(&mut sent, None), None);
        assert_eq!(sign_in_notice(&mut sent, expiring(5_000)), None);
        assert_eq!(sign_in_notice(&mut sent, expiring(9_000)), expiring(9_000));
    }

    #[test]
    fn sign_in_notifications_say_what_to_run_in_every_language() {
        use crate::claude::live::{SignInAlert, SignInKind};
        let expired = SignInAlert { kind: SignInKind::Expired, expires_at: None };
        let expiring = SignInAlert { kind: SignInKind::Expiring, expires_at: Some(7) };
        // The Settings button label, as `claudeLogin.open` spells it.
        let button = |language: &str| match language {
            "zh-CN" => "打开登录窗口",
            "zh-Hant" => "開啟登入視窗",
            "ru-RU" => "Открыть окно входа",
            _ => "Open sign-in window",
        };
        for language in ["en-US", "zh-CN", "zh-Hant", "ru-RU"] {
            let (title, body) = sign_in_notification_copy(expired, language, |_| unreachable!());
            assert!(title.starts_with("Claude — ") && body.contains("/login") && body.contains(button(language)), "{language}");
            let (title, body) = sign_in_notification_copy(expiring, language, |at| format!("<{at}>"));
            assert!(title.starts_with("Claude — ") && body.contains("/login") && body.contains("<7>") && body.contains(button(language)), "{language}");
        }
        assert_eq!(sign_in_notification_copy(expired, "en-US", |_| String::new()).0, "Claude — sign-in expired");
    }

    #[test]
    fn an_idle_recovery_notifies_once_but_starting_the_next_window_does_not() {
        for first_new_usage in [0.0, 5.0] {
            let mut cycle = QuotaCycleState::default();
            assert_eq!(advance_five_hour(&mut cycle, &five_hour_sample(900, Some(20.0), Some(1_000), "a"), 900, 30, false).notify_boundary, None);
            assert_eq!(advance_five_hour(&mut cycle, &five_hour_sample(1_031, Some(0.0), None, "a"), 1_031, 30, false).notify_boundary, Some(1_000));
            cycle = serde_json::from_slice(&serde_json::to_vec(&cycle).unwrap()).unwrap();
            assert_eq!(advance_five_hour(&mut cycle, &five_hour_sample(1_032, Some(0.0), None, "a"), 1_032, 30, false).notify_boundary, None);
            assert_eq!(advance_five_hour(&mut cycle, &five_hour_sample(1_040, Some(first_new_usage), Some(2_840), "a"), 1_040, 30, false).notify_boundary, None);
            assert_eq!(cycle.last_handled_boundary, Some(1_000));
            assert_eq!(cycle.had_usage, Some(first_new_usage > 0.0));
        }
    }

    #[test]
    fn first_message_after_an_expired_window_is_silent_for_all_three_providers() {
        for provider in [Provider::Codex, Provider::Claude, Provider::Dsh] {
            for new_usage in [0.0, 7.0] {
                let mut cycle = QuotaCycleState::default();
                let max_age = if provider == Provider::Claude { 900 } else if provider == Provider::Dsh { 300 } else { 30 };
                advance_five_hour(&mut cycle, &five_hour_sample(900, Some(20.0), Some(1_000), "a"), 900, max_age, false);
                let next = five_hour_sample(1_200, Some(new_usage), Some(3_000), "a");
                assert_eq!(advance_five_hour(&mut cycle, &next, 1_200, max_age, false).notify_boundary, None, "{provider:?}");
                assert_eq!(cycle.last_seen_resets_at, Some(3_000));
            }
        }
    }

    #[test]
    fn an_antigravity_pool_change_builds_a_fresh_baseline_without_a_reset_alert() {
        let mut cycle = QuotaCycleState::default();
        let mut prior = five_hour_sample(905, Some(28.0), Some(1_000), "a");
        prior.notification_five_hour = Some(prior.five_hour.clone());
        prior.quota_pool = Some("gemini");
        advance_five_hour(&mut cycle, &prior, 905, 30, false);
        let mut idle = five_hour_sample(1_030, Some(0.0), None, "a");
        idle.notification_five_hour = Some(idle.five_hour.clone());
        idle.quota_pool = Some("argon");
        let switched = advance_five_hour(&mut cycle, &idle, 1_030, 30, false);
        assert_eq!(switched.notify_boundary, None);
        assert!(switched.cancel_timer);
        assert_eq!(cycle.quota_pool.as_deref(), Some("argon"));
    }

    #[test]
    fn stale_missing_and_projected_claude_readings_cannot_confirm_recovery() {
        let mut cycle = QuotaCycleState::default();
        advance_five_hour(&mut cycle, &five_hour_sample(900, Some(20.0), Some(1_000), "a"), 900, 900, false);
        let baseline = cycle.clone();
        assert!(!advance_five_hour(&mut cycle, &five_hour_sample(901, Some(0.0), None, "a"), 1_901, 900, false).changed);
        assert!(!advance_five_hour(&mut cycle, &five_hour_sample(901, None, None, "a"), 901, 900, false).changed);
        assert_eq!(cycle, baseline);
        let mut projected = five_hour_sample(902, Some(0.0), None, "a");
        projected.notification_five_hour = Some(QuotaSnapshot { used_percent: Some(20.0), resets_at: Some(1_000), window_duration_mins: Some(300) });
        assert_eq!(advance_five_hour(&mut cycle, &projected, 1_001, 900, false).notify_boundary, None);
        assert_eq!(cycle.last_seen_resets_at, Some(1_000));
    }

    #[test]
    fn older_samples_cannot_replace_the_current_window_or_its_fetch_target() {
        let mut cycle = QuotaCycleState::default();
        advance_five_hour(&mut cycle, &five_hour_sample(1_000, Some(10.0), Some(1_100), "a"), 1_000, 30, false);
        advance_five_hour(&mut cycle, &five_hour_sample(1_200, Some(4.0), Some(3_000), "a"), 1_200, 30, false);
        let before = cycle.clone();
        assert!(!advance_five_hour(&mut cycle, &five_hour_sample(1_100, Some(0.0), None, "a"), 1_200, 300, false).changed);
        assert_eq!(cycle, before);
        assert_eq!(post_reset_fetch_target(None, cycle.last_seen_resets_at, 1_200), Some(3_000));
    }

    #[test]
    fn late_or_anonymous_five_hour_samples_keep_the_verified_identity_and_timer() {
        let mut cycle = QuotaCycleState::default();
        let mut current = five_hour_sample(1_200, Some(12.0), Some(3_000), "active");
        current.notification_five_hour = Some(current.five_hour.clone());
        current.quota_pool = Some("argon");
        advance_five_hour(&mut cycle, &current, 1_200, 30, false);
        let before = cycle.clone();

        for (at, account, pool) in [
            (1_197, Some("previous"), Some("argon")),
            (1_198, Some("active"), Some("gemini")),
            (1_200, Some("previous"), Some("gemini")),
            (1_201, None, Some("argon")),
            (1_202, Some("active"), None),
        ] {
            let mut sample = five_hour_sample(at, Some(0.0), None, "active");
            sample.account_id = account.map(str::to_owned);
            sample.notification_five_hour = Some(sample.five_hour.clone());
            sample.quota_pool = pool;
            let transition = advance_five_hour(&mut cycle, &sample, 1_202, 30, false);
            assert!(!transition.changed);
            assert!(!transition.cancel_timer);
            assert_eq!(transition.notify_boundary, None);
            assert_eq!(cycle, before);
        }
        assert_eq!(post_reset_fetch_target(None, cycle.last_seen_resets_at, 1_202), Some(3_000));

        let mut recovered = five_hour_sample(3_001, Some(0.0), None, "active");
        recovered.notification_five_hour = Some(recovered.five_hour.clone());
        recovered.quota_pool = Some("argon");
        assert_eq!(
            advance_five_hour(&mut cycle, &recovered, 3_001, 30, false).notify_boundary,
            Some(3_000)
        );
    }

    #[test]
    fn anonymous_five_hour_readings_cannot_establish_or_recover_a_window() {
        for account in [None, Some("   ".to_owned())] {
            let mut cycle = QuotaCycleState::default();
            let mut active = five_hour_sample(900, Some(20.0), Some(1_000), "verified");
            active.account_id = account.clone();
            let mut idle = five_hour_sample(1_031, Some(0.0), None, "verified");
            idle.account_id = account;

            for sample in [active, idle] {
                let transition = advance_five_hour(&mut cycle, &sample, sample.fetched_at, 30, false);
                assert!(!transition.changed);
                assert!(!transition.cancel_timer);
                assert_eq!(transition.notify_boundary, None);
                assert_eq!(cycle, QuotaCycleState::default());
            }
        }

        let mut legacy: QuotaCycleState = serde_json::from_str(
            r#"{"lastSeenResetsAt":1000,"hadUsage":true,"lastObservedAt":900}"#,
        )
        .unwrap();
        let verified_idle = five_hour_sample(1_031, Some(0.0), None, "verified");
        let transition = advance_five_hour(&mut legacy, &verified_idle, 1_031, 30, false);
        assert!(transition.cancel_timer);
        assert_eq!(transition.notify_boundary, None);
        assert_eq!(legacy.account_id.as_deref(), Some("verified"));
        assert_eq!(legacy.last_seen_resets_at, None);
    }

    #[test]
    fn legacy_state_and_account_switch_rebuild_the_baseline_without_an_alert() {
        let mut cycle: QuotaCycleState = serde_json::from_str(r#"{"lastSeenResetsAt":1000}"#).unwrap();
        assert_eq!(advance_five_hour(&mut cycle, &five_hour_sample(1_031, Some(0.0), None, "a"), 1_031, 30, false).notify_boundary, None);
        assert_eq!(cycle.last_handled_boundary, None);
        assert_eq!(cycle.last_seen_resets_at, None);
        let next = five_hour_sample(1_050, Some(40.0), Some(2_850), "a");
        assert_eq!(advance_five_hour(&mut cycle, &next, 1_050, 30, false).notify_boundary, None);
        let switch = advance_five_hour(&mut cycle, &five_hour_sample(1_060, Some(0.0), None, "b"), 1_060, 30, false);
        assert!(switch.cancel_timer);
        assert_eq!(switch.notify_boundary, None);
        assert_eq!(cycle.account_id.as_deref(), Some("b"));
        assert_eq!(cycle.last_seen_resets_at, None);
    }

    #[test]
    fn weekly_auto_requires_the_sample_account_and_pool_even_without_a_five_hour_window() {
        use crate::antigravity::{shared::{parse_statusline, PoolKind}, source::sample};

        let now = 1_793_000_000;
        let input = serde_json::json!({
            "account_id": "real", "active_model_id": "gemini-4",
            "rate_limits": {"gemini-weekly": {"used_percentage": 28, "resets_at": now + 500}}
        });
        let mut quota = parse_statusline(&input, now).unwrap();
        let mut cycle = QuotaCycleState::default();
        let verified = sample(&quota, PoolKind::Auto, now).usage;
        assert!(advance_weekly(&mut cycle, &verified, now, 30, false).changed);
        assert_eq!(cycle.last_seen_resets_at, Some(now + 500));
        let original = cycle.clone();
        quota.captured_at += 1;
        quota.active_model_from_sample = false;
        let borrowed = sample(&quota, PoolKind::Auto, now + 1).usage;
        assert!(!advance_weekly(&mut cycle, &borrowed, now + 1, 30, false).changed);
        quota.active_model_from_sample = true;
        quota.account_id = None;
        let anonymous = sample(&quota, PoolKind::Gemini, now + 1).usage;
        assert!(!advance_weekly(&mut cycle, &anonymous, now + 1, 30, false).changed);
        assert_eq!(cycle, original);
    }

    fn week_sample(at: i64, account: &str, boundary: Option<i64>) -> RawCodexUsage {
        let mut raw = five_hour_sample(at, None, None, account);
        raw.notification_five_hour = Some(QuotaSnapshot::default());
        raw.weekly.resets_at = boundary;
        raw
    }

    #[test]
    fn weekly_flash_does_not_replace_the_timer_or_swallow_the_actual_reset() {
        let end = 1_800_000_000;
        let week = 604_800;
        let mut cycle = QuotaCycleState::default();
        for (at, used, reported, expected) in [
            (end - 300, 87.0, end, None),
            (end - 240, 0.0, end - 240 + week, None),
            (end - 180, 87.0, end, None),
            (end + 30, 0.0, end + week, Some(end)),
            (end + 60, 0.0, end + week, None),
        ] {
            let mut fresh = week_sample(at, "a", Some(reported));
            fresh.weekly.used_percent = Some(used);
            let action = advance_weekly(&mut cycle, &fresh, at, 30, false);
            assert_eq!(action.notify_boundary, expected);
            if at < end {
                assert_eq!(cycle.last_seen_resets_at, Some(end));
                assert!(!action.cancel_timer);
            }
            cycle = serde_json::from_slice(&serde_json::to_vec(&cycle).unwrap()).unwrap();
        }
    }

    #[test]
    fn weekly_confirmed_early_change_replaces_the_timer_without_replaying_the_old_boundary() {
        let end = 1_800_000_000;
        let mut cycle = QuotaCycleState::default();
        for (at, used, reported) in [
            (end - 300, 80.0, end),
            (end - 240, 0.0, end - 240 + 604_800),
            (end - 180, 0.0, end - 180 + 604_800),
            (end + 30, 0.0, end + 30 + 604_800),
        ] {
            let mut fresh = week_sample(at, "a", Some(reported));
            fresh.weekly.used_percent = Some(used);
            assert_eq!(advance_weekly(&mut cycle, &fresh, at, 30, false).notify_boundary, None);
            if at == end - 180 { assert_eq!(cycle.last_seen_resets_at, Some(reported)); }
        }
    }

    #[test]
    fn weekly_account_pool_and_legacy_changes_silently_replace_the_baseline() {
        for boundary in [Some(1_500), Some(3_000), None] {
            for (account, pool) in [("b", "gemini"), ("a", "argon")] {
                let mut cycle = QuotaCycleState::default();
                let mut first = week_sample(1_900, "a", Some(2_000));
                first.quota_pool = Some("gemini");
                advance_weekly(&mut cycle, &first, 1_900, 30, false);
                let mut next = week_sample(2_001, account, boundary);
                next.quota_pool = Some(pool);
                let switched = advance_weekly(&mut cycle, &next, 2_001, 30, false);
                assert_eq!(switched.notify_boundary, None);
                assert!(switched.cancel_timer);
                assert_eq!(cycle.last_seen_resets_at, boundary);
                assert_eq!(cycle.last_handled_boundary, None);
                assert_eq!(cycle.account_id.as_deref(), Some(account));
                assert_eq!(cycle.quota_pool.as_deref(), Some(pool));
            }
        }

        let mut legacy = QuotaCycleState {
            last_seen_resets_at: Some(1_000),
            ..Default::default()
        };
        let restored = week_sample(1_001, "a", Some(2_000));
        let transition = advance_weekly(&mut legacy, &restored, 1_001, 30, false);
        assert_eq!(transition.notify_boundary, None);
        assert!(transition.cancel_timer);
        assert_eq!(legacy.last_seen_resets_at, Some(2_000));
    }

    #[test]
    fn weekly_requires_fresh_ordered_identified_readings_and_notifies_once() {
        let mut cycle = QuotaCycleState::default();
        let mut first = week_sample(990, "a", Some(1_000));
        first.quota_pool = Some("gemini");
        advance_weekly(&mut cycle, &first, 990, 30, false);
        let before = cycle.clone();
        for (at, account, pool, display_only) in [
            (1_001, "b", Some("argon"), true),
            (989, "b", Some("argon"), false),
            (990, "b", Some("argon"), false),
            (970, "b", Some("argon"), false),
            (1_010, "b", Some("argon"), false),
            (1_001, " ", Some("gemini"), false),
            (1_001, "a", None, false),
        ] {
            let mut invalid = week_sample(at, account, Some(2_000));
            invalid.quota_pool = pool;
            let rejected = advance_weekly(&mut cycle, &invalid, 1_001, 30, display_only);
            assert!(!rejected.changed && !rejected.cancel_timer);
            assert_eq!(rejected.notify_boundary, None);
            assert_eq!(cycle, before);
        }
        let mut next = week_sample(1_001, "a", Some(2_000));
        next.quota_pool = Some("gemini");
        assert_eq!(advance_weekly(&mut cycle, &next, 1_001, 30, false).notify_boundary, Some(1_000));
        assert_eq!(cycle.last_handled_boundary, Some(1_000));
        next.fetched_at += 1;
        assert_eq!(advance_weekly(&mut cycle, &next, 1_002, 30, false).notify_boundary, None);
        assert_eq!(cycle.last_seen_resets_at, Some(2_000));
    }

    #[test]
    fn weekly_persists_the_latest_observation_even_when_the_boundary_does_not_move() {
        let mut cycle = QuotaCycleState::default();
        for at in [900, 980] {
            let same = week_sample(at, "a", Some(1_000));
            assert!(advance_weekly(&mut cycle, &same, at, 30, false).changed);
        }
        let mut restored: QuotaCycleState = serde_json::from_slice(&serde_json::to_vec(&cycle).unwrap()).unwrap();
        let late = week_sample(975, "b", Some(2_000));
        assert!(!advance_weekly(&mut restored, &late, 990, 30, false).changed);
        let stale = week_sample(981, "b", Some(2_000));
        assert!(!advance_weekly(&mut restored, &stale, 1_012, 30, false).changed);
        assert_eq!(restored, cycle);
    }

    #[test]
    fn initial_observation_only_establishes_baseline() {
        let mut cycle = QuotaCycleState::default();
        let transition = advance_cycle(&mut cycle, Some(1_000), 2_000);
        assert_eq!(
            transition,
            CycleTransition {
                changed: true,
                notify_boundary: None,
                cancel_timer: false,
            }
        );
        assert_eq!(cycle.last_seen_resets_at, Some(1_000));
        assert_eq!(cycle.last_handled_boundary, None);
    }

    #[test]
    fn crossing_an_expired_boundary_notifies_and_marks_it_once() {
        let mut cycle = QuotaCycleState {
            last_seen_resets_at: Some(1_000),
            last_handled_boundary: None,
            ..Default::default()
        };
        let first = advance_cycle(&mut cycle, Some(2_000), 1_000);
        let repeated = advance_cycle(&mut cycle, Some(2_000), 2_100);
        assert_eq!(first.notify_boundary, Some(1_000));
        assert_eq!(cycle.last_handled_boundary, Some(1_000));
        assert_eq!(repeated.notify_boundary, None);
    }

    #[test]
    fn missing_future_and_regressed_timestamps_do_not_notify() {
        let mut cycle = QuotaCycleState {
            last_seen_resets_at: Some(2_000),
            last_handled_boundary: None,
            ..Default::default()
        };
        assert_eq!(advance_cycle(&mut cycle, None, 3_000).notify_boundary, None);
        assert_eq!(
            advance_cycle(&mut cycle, Some(0), 3_000).notify_boundary,
            None
        );
        let regressed = advance_cycle(&mut cycle, Some(1_000), 3_000);
        assert!(!regressed.changed);
        assert_eq!(cycle.last_seen_resets_at, Some(2_000));
    }

    #[test]
    fn a_future_boundary_shift_does_not_count_as_a_reset() {
        let mut cycle = QuotaCycleState {
            last_seen_resets_at: Some(3_000),
            last_handled_boundary: None,
            ..Default::default()
        };
        let transition = advance_cycle(&mut cycle, Some(4_000), 2_000);
        assert_eq!(transition.notify_boundary, None);
        assert_eq!(cycle.last_seen_resets_at, Some(4_000));
    }

    #[test]
    fn a_stale_regressed_response_does_not_abort_the_scheduled_future_fetch() {
        let now = 1_000_000;
        let future = now + 600;
        let mut cycle = QuotaCycleState::default();

        // A valid observation arms the post-reset timer for the future boundary.
        assert!(advance_cycle(&mut cycle, Some(future), now).changed);
        assert_eq!(
            post_reset_fetch_target(None, cycle.last_seen_resets_at, now),
            Some(future)
        );

        // A stale response regresses the timestamp; advance_cycle rejects it and
        // the accepted boundary (and therefore the pending timer) is preserved.
        let regressed = now - 600;
        let transition = advance_cycle(&mut cycle, Some(regressed), now);
        assert!(!transition.changed);
        assert_eq!(cycle.last_seen_resets_at, Some(future));
        assert_eq!(
            post_reset_fetch_target(Some(future), cycle.last_seen_resets_at, now),
            None
        );

        // Feeding the raw expired value would have cleared the timer under the
        // old logic; the planner now leaves the armed timer untouched instead.
        assert_eq!(
            post_reset_fetch_target(Some(future), Some(regressed), now),
            None
        );

        // A genuinely newer accepted boundary replaces the armed timer.
        assert_eq!(
            post_reset_fetch_target(Some(future), Some(future + 600), now),
            Some(future + 600)
        );
    }

    #[test]
    fn update_notifications_are_localized_and_say_when_a_download_installs() {
        let (title, body) = update_notification_copy("en-US", "1.8.6", true);
        assert_eq!(title, "QuotaMaestro update");
        assert_eq!(body, "Version 1.8.6 has been downloaded and installs when you quit.");
        assert_eq!(update_notification_copy("en-US", "1.8.6", false).1, "Version 1.8.6 is available.");
        assert_eq!(update_notification_copy("zh-CN", "1.8.6", false),
            ("QuotaMaestro（额度指挥家）更新", "发现新版本 1.8.6。".into()));
        assert_eq!(update_notification_copy("zh-Hant", "1.8.6", true),
            ("QuotaMaestro（額度指揮家）更新", "1.8.6 版已下載，將在退出時安裝。".into()));
        assert_eq!(update_notification_copy("ru-RU", "1.8.6", false),
            ("Обновление QuotaMaestro", "Доступна версия 1.8.6.".into()));
    }

    #[test]
    fn persisted_state_keeps_quota_slots_separate() {
        let mut state = ResetStateFile::default();
        state.five_hour.last_seen_resets_at = Some(1_000);
        state.weekly.last_seen_resets_at = Some(8_000);
        let dir = std::env::temp_dir().join(format!("quota-reset-state-{}", uuid::Uuid::new_v4()));
        let config = ConfigManager::with_runtime_dir(dir.clone()).for_source(&Default::default());
        save_reset_state(&config, &state).unwrap();

        let wire: serde_json::Value =
            serde_json::from_slice(&fs::read(config.reset_state_path()).unwrap()).unwrap();
        assert_eq!(wire["fiveHour"]["lastSeenResetsAt"], 1_000);
        assert_eq!(wire["weekly"]["lastSeenResetsAt"], 8_000);
        assert_eq!(load_reset_state(&config), state);

        fs::remove_file(config.reset_state_path()).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
