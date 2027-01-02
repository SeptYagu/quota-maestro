use std::sync::{Arc, Mutex as StdMutex};
#[cfg(windows)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tokio::sync::Mutex;

use crate::codex::{BurnRateTracker, CodexClient, CodexUsage};
use crate::codex::reader::ReaderState;
use crate::config::{ConfigManager, OverlaySettings, Provider, ProviderConfig};
use crate::notify::{PendingResetFetches, ResetStateFile};
use crate::tray::{open_settings_window as show_settings_win, TrayReadStatus};

#[cfg(test)]
mod dsh_tests;
mod history;
mod providers;
mod settings;
mod updater;
mod usage;

pub(crate) use history::*;
pub(crate) use providers::*;
pub(crate) use settings::*;
pub(crate) use updater::*;
pub(crate) use usage::*;

/// Window/updater services are shared by every provider pipeline.
pub struct AppServices {
    pub tray_gate: StdMutex<()>,
    pub dsh: crate::dsh::Manager,
    pub dsh_auto: crate::dsh::auto::Controller,
    pub dock: crate::dock::DockManager,
    pub last_valid_settings_geometry: StdMutex<Option<crate::config::SettingsWindowGeometry>>,
    pub settings_open: Mutex<()>,
    pub tray_menu_focus: StdMutex<crate::tray::TrayMenuFocusState>,
    pub autostart_update: Mutex<()>,
    updates: updater::UpdateService,
    #[cfg(windows)]
    pub audio: OnceLock<crate::audio::AudioHandle>,
    pub displayed_provider: std::sync::atomic::AtomicU8,
    /// Changes together with the provider, under the tray gate.
    pub(crate) displayed_account: StdMutex<Option<crate::display::Account>>,
    pub display: StdMutex<crate::display::Controller>,
    pub display_wake: tokio::sync::Notify,
    pub status_wake: tokio::sync::Notify,
    pub carousel_enabled: AtomicBool,
    pub snapshot_revision: AtomicU64,
    pub snapshot_gate: Mutex<()>,
    /// Local quota usage history shared by every provider runtime.
    pub history: crate::history::Store,
    pub(crate) weekly_activation: crate::weekly_activation::Service,
}

/// One independent quota/protection pipeline owned by `monitor::Registry`.
pub struct ProviderRuntime {
    pub services: Arc<AppServices>,
    pub provider: Provider,
    pub revoked: AtomicBool,
    pub monitor_enabled: AtomicBool,
    pub has_reading: AtomicBool,
    pub client: Mutex<CodexClient>,
    pub codex_read_invalidated: tokio::sync::Notify,
    pub refresh_guard: Mutex<()>,
    pub source_generation: AtomicU64,
    pub dsh_control: StdMutex<crate::dsh_control::ControlState>,
    /// Display-only lines for every account of the bound DSH subscription.
    pub(crate) dsh_accounts: StdMutex<Vec<crate::dsh::AccountReading>>,
    pub(crate) minimax_control: StdMutex<crate::minimax::pause::Control>,
    pub(crate) minimax_worker: Mutex<()>,
    pub last_refresh_result: StdMutex<Option<Result<CodexUsage, String>>>,
    pub reader: StdMutex<ReaderState>,
    pub polling: StdMutex<crate::polling::PollState>,
    pub poll_wake: tokio::sync::Notify,
    pub protection_status: StdMutex<crate::pause_control::status::StatusCache>,
    pub burn_rate: Mutex<BurnRateTracker>,
    pub source_commit: Mutex<()>,
    pub config_manager: ProviderConfig,
    pub presentation: StdMutex<crate::presentation::Cache>,
    pub applied_settings_revision: AtomicU64,
    pub claude_live: StdMutex<crate::claude::live::LiveState>,
    pub antigravity_live: StdMutex<crate::antigravity::live::LiveState>,
    pub tray_read_status: Mutex<TrayReadStatus>,
    pub settings: Mutex<OverlaySettings>,
    pub settings_revision: AtomicU64,
    pub reset_state: Mutex<ResetStateFile>,
    pub(crate) weekly_window: StdMutex<crate::weekly_window::Tracker>,
    pub pending_reset_fetches: Mutex<PendingResetFetches>,
    pub auto_pause: StdMutex<crate::pause_control::AutoPauseController>,
}

impl std::ops::Deref for ProviderRuntime {
    type Target = AppServices;
    fn deref(&self) -> &Self::Target { &self.services }
}

impl ProviderRuntime {
    /// Claude's terminal-login alert. Only live reading uses that login, so
    /// there is none while live reading or monitoring is off.
    pub fn claude_sign_in(&self, live_polling: bool) -> Option<crate::claude::live::SignInAlert> {
        (self.provider == Provider::Claude && live_polling && self.monitor_enabled.load(Ordering::Acquire))
            .then(|| self.claude_live.lock().unwrap_or_else(|p| p.into_inner()).sign_in)
            .flatten()
    }

    pub(crate) fn new(
        services: Arc<AppServices>,
        config_manager: ConfigManager,
        mut settings: OverlaySettings,
        provider: Provider,
        generation: u64,
        applied_settings_revision: u64,
    ) -> Self {
        settings.provider = provider;
        let scoped_config = config_manager.for_source(&settings);
        let monitor_enabled = settings.preference(provider).monitor_enabled;
        let weekly_window = if generation == 0 && monitor_enabled
            && (matches!(provider, Provider::Codex | Provider::Dsh)
                || (provider == Provider::Antigravity && settings.antigravity_live_polling))
        {
            crate::weekly_window::Tracker::load(&scoped_config, provider)
        } else {
            crate::weekly_window::Tracker::default()
        };
        Self {
            services,
            provider,
            revoked: AtomicBool::new(false),
            monitor_enabled: AtomicBool::new(monitor_enabled),
            has_reading: AtomicBool::new(false),
            client: Mutex::new(CodexClient::new()),
            codex_read_invalidated: Default::default(),
            refresh_guard: Mutex::new(()),
            source_generation: AtomicU64::new(generation),
            dsh_control: StdMutex::new(Default::default()),
            dsh_accounts: StdMutex::new(Vec::new()),
            minimax_control: StdMutex::new(Default::default()),
            minimax_worker: Mutex::new(()),
            last_refresh_result: StdMutex::new(None),
            reader: StdMutex::new(ReaderState::load(&scoped_config)),
            polling: StdMutex::new(crate::polling::PollState::default()),
            poll_wake: tokio::sync::Notify::new(),
            protection_status: StdMutex::new(Default::default()),
            burn_rate: Mutex::new(BurnRateTracker::load(&scoped_config)),
            source_commit: Mutex::new(()),
            config_manager: scoped_config.clone(),
            presentation: StdMutex::new(Default::default()),
            applied_settings_revision: AtomicU64::new(applied_settings_revision),
            claude_live: StdMutex::new(Default::default()),
            antigravity_live: StdMutex::new(Default::default()),
            tray_read_status: Mutex::new(TrayReadStatus::Pending),
            settings: Mutex::new(settings),
            settings_revision: AtomicU64::new(0),
            reset_state: Mutex::new(crate::notify::load_reset_state(&scoped_config)),
            weekly_window: StdMutex::new(weekly_window),
            pending_reset_fetches: Mutex::new(PendingResetFetches::default()),
            auto_pause: StdMutex::new(crate::pause_control::AutoPauseController::new()),
        }
    }

    /// Copy just the timestamp, never the balance strings, on carousel ticks.
    pub(crate) fn displayable_reading_at(&self) -> Option<i64> {
        self.presentation.lock().unwrap_or_else(|p| p.into_inner())
            .published.as_ref().and_then(|p| p.usage.displayable_at())
    }

    /// Staleness applies to every published reading, even one with no
    /// displayable quota or balance. Do not use the carousel filter here.
    pub(crate) fn last_reading_at(&self) -> Option<i64> {
        self.presentation.lock().unwrap_or_else(|p| p.into_inner())
            .published.as_ref().map(|p| p.usage.fetched_at)
    }

    /// Most recent successful reading, even if a later refresh failed.
    pub(crate) fn last_usage(&self) -> Option<CodexUsage> {
        self.presentation.lock().unwrap_or_else(|p| p.into_inner())
            .published.as_ref().map(|p| p.usage.clone())
    }

    /// Withdraw the DSH display until an account is verified and read again.
    pub(crate) fn withdraw_dsh_reading(&self) {
        self.has_reading.store(false, Ordering::Release);
        *self.presentation.lock().unwrap_or_else(|p| p.into_inner()) = Default::default();
        self.dsh_accounts.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    #[cfg(test)]
    pub(crate) fn seed_usage(&self, usage: CodexUsage) {
        self.presentation.lock().unwrap().published = Some(crate::presentation::Published {
            usage,
            metadata: Default::default(),
        });
    }

    pub(crate) fn is_displayed(&self) -> bool {
        self.is_current() && self.displayed_provider.load(Ordering::Acquire) == self.provider.index()
    }

    /// The account of this source now on display while several take turns,
    /// and its number.
    pub(crate) fn displayed_account(&self) -> Option<(u32, crate::dsh::AccountReading)> {
        if self.provider != Provider::Dsh { return None; }
        let shown = self.services.displayed_account.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
        let line = self.dsh_accounts.lock().unwrap_or_else(|p| p.into_inner())
            .iter().find(|line| line.account.id == shown.id).cloned()?;
        Some((shown.number, line))
    }

    pub(crate) fn record_weekly_read(
        &self, app: &tauri::AppHandle, reading: Option<crate::weekly_window::Reading>, at: i64,
    ) {
        let mut reading = reading;
        if self.provider == Provider::Antigravity {
            if let Some(sample) = reading.as_mut() {
                sample.message_key = self.weekly_activation.antigravity_message_key();
            }
        }
        let observed = self.weekly_window.lock().unwrap_or_else(|p| p.into_inner())
            .record(&self.config_manager, self.provider, reading, at, crate::codex::reader::unix_now());
        self.queue_weekly_read(app, observed);
    }

    pub(crate) fn queue_weekly_read(
        &self,
        app: &tauri::AppHandle,
        observed: std::io::Result<Option<crate::weekly_window::ActivationWindow>>,
    ) {
        if self.provider == Provider::Antigravity && observed.is_ok() {
            let mut tracker = self.weekly_window.lock().unwrap_or_else(|p| p.into_inner());
            if let Some((account, pool)) = tracker.take_identity_update() {
                self.weekly_activation.reconcile_antigravity(account, pool);
            }
        }
        match observed {
            Ok(Some(window)) => crate::weekly_activation::queue(app, self, window),
            Ok(None) => {}
            Err(error) => eprintln!("Could not store weekly window evidence: {error}"),
        }
    }

    pub(crate) fn is_current(&self) -> bool {
        !self.revoked.load(Ordering::Acquire)
    }
}

/// Application state holding persisted display settings, shared window/updater services,
/// and the registry of independent provider pipelines.
pub struct AppState {
    pub services: Arc<AppServices>,
    pub monitors: crate::monitor::Registry,
    pub settings_patch: Mutex<()>,
    pub config_manager: ConfigManager,
    pub settings: Mutex<OverlaySettings>,
    pub settings_revision: AtomicU64,
}

impl std::ops::Deref for AppState {
    type Target = AppServices;
    fn deref(&self) -> &Self::Target { &self.services }
}

impl AppState {
    pub fn new(config_manager: ConfigManager, settings: OverlaySettings) -> Self {
        let history = crate::history::Store::with_retention(config_manager.runtime_dir().join("history"), settings.history_retention);
        if let Err(error) = history.set_retention(settings.history_retention, crate::codex::reader::unix_now()) {
            eprintln!("Could not apply usage history retention at startup: {error}");
        }
        let services = Arc::new(AppServices {
            weekly_activation: crate::weekly_activation::Service::new(config_manager.runtime_dir()),
            tray_gate: StdMutex::new(()),
            dsh: Default::default(),
            dsh_auto: Default::default(),
            dock: crate::dock::DockManager::new(config_manager.clone()),
            last_valid_settings_geometry: StdMutex::new(None),
            settings_open: Mutex::new(()),
            tray_menu_focus: StdMutex::new(crate::tray::TrayMenuFocusState::default()),
            autostart_update: Mutex::new(()),
            updates: Default::default(),
            #[cfg(windows)]
            audio: OnceLock::new(),
            displayed_provider: std::sync::atomic::AtomicU8::new(settings.provider.index()),
            displayed_account: Default::default(),
            display: StdMutex::new(crate::display::Controller::new(&settings)),
            display_wake: Default::default(),
            status_wake: Default::default(),
            carousel_enabled: AtomicBool::new(settings.quota_carousel_enabled),
            snapshot_revision: AtomicU64::new(0),
            snapshot_gate: Mutex::new(()),
            history,
        });
        let monitors = crate::monitor::Registry::new(&services, &config_manager, &settings, 0);
        Self {
            services,
            monitors,
            settings_patch: Mutex::new(()),
            config_manager,
            settings: Mutex::new(settings),
            settings_revision: AtomicU64::new(0),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(config_manager: ConfigManager) -> Self {
        let settings = config_manager.load_settings();
        Self::new(config_manager, settings)
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsEffects {
    pub display_recovered: bool,
    pub rolled_back: Vec<&'static str>,
    pub rollback_persistence_failed: bool,
    pub history_cleanup_incomplete: bool,
    pub guard_sync_failed: Vec<Provider>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsEnvelope {
    pub effects: SettingsEffects,
    pub revision: u64,
    pub settings: OverlaySettings,
    pub source_key: String,
    pub source_generation: u64,
}

impl SettingsEnvelope {
    pub(crate) fn new(state: &AppState, revision: u64, settings: OverlaySettings) -> Self {
        Self {
            effects: SettingsEffects {
                display_recovered: state.config_manager.display_recovered(),
                ..Default::default()
            },
            source_key: crate::config::source_key(&settings),
            source_generation: state.monitors.get(settings.provider).source_generation.load(Ordering::Acquire),
            revision,
            settings,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableUpdate {
    pub version: String,
    pub current_version: String,
    pub notes: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

pub fn match_supported_locale(system_locale: &str) -> &'static str {
    let normalized = system_locale.trim().to_ascii_lowercase().replace('_', "-");
    match normalized.as_str() {
        tag if tag == "ru" || tag.starts_with("ru-") => "ru-RU",
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" | "zh-hant-tw" | "zh-hant-hk" | "zh-hant-mo" => "zh-Hant",
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" | "zh-hans-cn" | "zh-hans-sg" => "zh-CN",
        _ => "en-US",
    }
}

pub(crate) fn settings_window_title(language: &str) -> &'static str {
    match resolve_locale(language) {
        "zh-CN" => "QuotaMaestro · 额度指挥家设置",
        "zh-Hant" => "QuotaMaestro · 額度指揮家設定",
        "ru-RU" => "Настройки QuotaMaestro",
        _ => "QuotaMaestro Settings",
    }
}

pub fn resolve_locale(language_setting: &str) -> &'static str {
    match language_setting {
        "zh-CN" => "zh-CN",
        "zh-Hant" => "zh-Hant",
        "en-US" => "en-US",
        "ru-RU" => "ru-RU",
        _ => {
            let sys = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_string());
            match_supported_locale(&sys)
        }
    }
}


pub(crate) fn set_main_mouse_passthrough(app: &AppHandle, enabled: bool) -> Result<(), String> {
    if enabled && app.tray_by_id(crate::tray::TRAY_ID).is_none() {
        return Err("System tray is unavailable; mouse passthrough needs a recovery control".into());
    }
    let window = app.get_webview_window("main").ok_or("Main overlay window unavailable")?;
    window.set_ignore_cursor_events(enabled).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn open_settings_window(app: AppHandle) -> Result<(), String> {
    show_settings_win(&app).await
}

#[tauri::command]
pub fn is_installed_version() -> bool {
    crate::config::is_installed_environment()
}

#[tauri::command]
pub fn get_tray_menu_generation() -> serde_json::Value {
    serde_json::json!({
        "generation": crate::tray::tray_menu_generation(),
        "page": crate::tray::tray_page(),
    })
}

#[tauri::command]
pub fn dismiss_tray_menu(window: tauri::WebviewWindow, generation: u64, page: u64) {
    if window.label() == crate::tray::TRAY_MENU_WINDOW_LABEL
        && generation == crate::tray::tray_menu_generation() && page == crate::tray::tray_page()
    {
        crate::tray::hide_tray_menu_window(window.app_handle());
    }
}

#[tauri::command]
pub fn layout_tray_menu(
    app: AppHandle,
    generation: u64,
    page: u64,
    revision: u64,
    height_logical: f64,
    width_logical: f64,
) -> Result<(), String> {
    crate::tray::layout_tray_menu(&app, generation, page, revision, height_logical, width_logical)
}

#[tauri::command]
pub async fn pick_sound_file(kind: crate::notify::QuotaKind, app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .add_filter("Audio files (MP3/AAC/WAV)", &["mp3", "aac", "m4a", "wav"])
            .blocking_pick_file()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        crate::audio::probe_audio(&path).map_err(|error| error.to_string())?;
        let _ = kind;
        Ok(Some(path.to_string_lossy().into_owned()))
    }
    #[cfg(not(windows))]
    {
        let _ = (kind, path);
        Err("sound_audio_busy".into())
    }
}

// The client names the expected selection, but only a saved path may play.
#[cfg(any(windows, test))]
fn checked_preview_path(saved: Option<String>, expected: Option<&str>) -> Result<String, String> {
    saved.filter(|path| expected.is_none_or(|expected| path == expected))
        .ok_or_else(|| "sound_path_missing".to_string())
}

#[test]
fn previews_require_the_selected_saved_path_and_allow_old_clients() {
    assert!(checked_preview_path(None, Some("a.wav")).is_err());
    assert!(checked_preview_path(Some("a.wav".into()), Some("b.wav")).is_err());
    assert_eq!(checked_preview_path(Some("a.wav".into()), Some("a.wav")).unwrap(), "a.wav");
    assert_eq!(checked_preview_path(Some("b.wav".into()), None).unwrap(), "b.wav");
}

#[tauri::command]
pub async fn preview_sound(
    kind: crate::notify::QuotaKind, provider: Option<Provider>, playback_id: Option<String>,
    expected_path: Option<String>, state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let provider = provider.unwrap_or_else(||crate::display::effective(&state));
        let pref = state.settings.lock().await.preference(provider);
        let path = checked_preview_path(match kind {
            crate::notify::QuotaKind::FiveHour => pref.five_hour_sound_path.clone(),
            crate::notify::QuotaKind::Week => pref.weekly_sound_path.clone(),
        }, expected_path.as_deref())?;
        let audio = state.audio.get().ok_or_else(|| "sound_audio_busy".to_string())?.clone();
        tauri::async_runtime::spawn_blocking(move || audio.preview(path.into(), kind, crate::audio::PlaybackContext { provider, playback_id: Some(playback_id.unwrap_or_default()) }))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = (kind, state, provider, playback_id, expected_path);
        Err("sound_audio_busy".into())
    }
}

#[tauri::command]
pub fn notification_sound_error(
    provider: Provider, kind: crate::notify::QuotaKind, expected_path: String,
    state: State<'_, Arc<AppState>>,
) -> Option<&'static str> {
    #[cfg(windows)]
    {
        let Some(audio) = state.audio.get() else { return Some("sound_audio_busy") };
        audio.notification_error(provider, kind, std::path::Path::new(&expected_path))
    }
    #[cfg(not(windows))]
    {
        let _ = (provider, kind, expected_path, state);
        None
    }
}

#[tauri::command]
pub fn stop_preview_sound(playback_id: Option<String>, state: State<'_, Arc<AppState>>) {
    #[cfg(windows)]
    if let Some(audio) = state.audio.get() {
        audio.stop_preview(playback_id);
    }
    #[cfg(not(windows))]
    let _ = (state, playback_id);
}

pub fn shutdown_audio(app: &AppHandle) {
    #[cfg(windows)]
    if let Some(state) = app.try_state::<Arc<AppState>>() {
        if let Some(audio) = state.audio.get() {
            audio.shutdown();
        }
    }
    #[cfg(not(windows))]
    let _ = app;
}

#[tauri::command]
pub async fn set_autostart(
    enable: bool,
    retry_base: Option<bool>,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if !crate::config::is_installed_environment() {
        return Err("Autostart is only supported in installer versions".to_string());
    }
    let _autostart_guard = state.autostart_update.lock().await;
    if let Some(expected) = retry_base {
        if state.settings.lock().await.auto_start != expected {
            return Err("Autostart changed before retry".into());
        }
    }
    use tauri_plugin_autostart::ManagerExt;
    let autostart_mgr = app.autolaunch();
    let previous = autostart_mgr.is_enabled().map_err(|e| e.to_string())?;
    update_autostart(previous, enable, |active| {
        let result = if active { autostart_mgr.enable() } else { autostart_mgr.disable() };
        result.map_err(|e| e.to_string())
    }, async {
        apply_settings_patch(&app, state.inner(), serde_json::json!({ "autoStart": enable }), true)
            .await.map(|_| ())
    }).await
}

async fn update_autostart(
    previous: bool,
    enable: bool,
    mut set_system: impl FnMut(bool) -> Result<(), String>,
    save: impl std::future::Future<Output = Result<(), String>>,
) -> Result<(), String> {
    // Windows may have been changed outside the app. Compensate only changes
    // this request actually made, never a stale preference in settings.json.
    if previous == enable {
        return save.await;
    }
    set_system(enable)?;
    if let Err(error) = save.await {
        if let Err(rollback_error) = set_system(previous) {
            return Err(format!("{error}; autostart rollback failed: {rollback_error}"));
        }
        return Err(error);
    }
    Ok(())
}

#[tauri::command]
pub fn start_dragging(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if window.label() != "main" { return Err("Only the overlay can be dragged".into()); }
    state.dock.start_observed_drag(
        || crate::dock::install_native_window_hook(&window, window.app_handle()),
        || window.start_dragging().map_err(|error| error.to_string()),
    )
}

#[tauri::command]
pub fn get_dock_state(state: State<'_, Arc<AppState>>) -> crate::dock::DockStateInfo {
    state.dock.info()
}

#[tauri::command]
pub fn dock_mouse_enter(app: AppHandle, state: State<'_, Arc<AppState>>) {
    crate::dock::mouse_enter(&app, state.inner());
}

#[tauri::command]
pub fn dock_mouse_leave(app: AppHandle, state: State<'_, Arc<AppState>>) {
    crate::dock::mouse_leave(&app, state.inner());
}

#[tauri::command]
pub fn dock_window_resized(app: AppHandle, state: State<'_, Arc<AppState>>) {
    crate::dock::window_resized(&app, state.inner());
}

#[tauri::command]
pub fn dock_pill_mismatch(app: AppHandle, state: State<'_, Arc<AppState>>) {
    crate::dock::pill_mismatch(&app, state.inner());
}

#[tauri::command]
pub fn exit_app(app: AppHandle) {
    crate::exit::request(&app);
}

#[tauri::command]
pub async fn show_overlay_menu(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<(), String> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    let current_settings = state.settings.lock().await.clone();
    let locale = resolve_locale(&current_settings.language);

    let (refresh_str, history_str, settings_str, hide_str, exit_str) = match locale {
        "zh-CN" => ("立即刷新用量", "用量历史…", "设置…", "隐藏悬浮窗", "退出悬浮窗"),
        "zh-Hant" => ("立即重新整理用量", "用量歷史…", "設定…", "隱藏懸浮窗", "結束懸浮窗"),
        "ru-RU" => ("Обновить лимиты", "История расхода…", "Настройки…", "Скрыть оверлей", "Закрыть оверлей"),
        _ => ("Refresh Now", "Usage History…", "Settings…", "Hide", "Exit"),
    };

    let refresh_i = MenuItem::with_id(&app, "refresh_usage", refresh_str, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let history_i = MenuItem::with_id(&app, "open_history", history_str, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let settings_i = MenuItem::with_id(&app, "open_settings", settings_str, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep1 = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
    let can_hide = app.tray_by_id(crate::tray::TRAY_ID).is_some();
    let hide_i = MenuItem::with_id(&app, "toggle_overlay", hide_str, can_hide, None::<&str>)
        .map_err(|e| e.to_string())?;
    let sep2 = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
    let exit_i = MenuItem::with_id(&app, "exit_app", exit_str, true, None::<&str>)
        .map_err(|e| e.to_string())?;

    let menu = Menu::with_items(
        &app,
        &[&refresh_i, &history_i, &settings_i, &sep1, &hide_i, &sep2, &exit_i],
    )
    .map_err(|e| e.to_string())?;

    state.dock.begin_menu();
    let result = window.popup_menu(&menu).map_err(|e: tauri::Error| e.to_string());
    crate::dock::menu_changed(&app, state.inner(), false);
    result?;
    Ok(())
}

#[tauri::command]
pub fn toggle_overlay_window(app: AppHandle, state: State<'_, Arc<AppState>>) {
    let state = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        crate::dock::toggle_overlay_window(&app, &state).await;
    });
}


#[tauri::command]
pub async fn show_overlay_window(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    crate::dock::show_overlay_window(&app, state.inner()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn autostart_restores_only_the_system_change_made_by_this_request() {
        for previous in [false, true] {
            for requested in [false, true] {
                let mut writes = vec![];
                let error = update_autostart(previous, requested, |value| {
                    writes.push(value);
                    Ok(())
                }, async { Err("disk busy".into()) }).await.unwrap_err();
                assert_eq!(error, "disk busy");
                if previous == requested {
                    assert!(writes.is_empty());
                } else {
                    assert_eq!(writes, [requested, previous]);
                }
            }
        }
        let error = update_autostart(false, true, |value| {
            if value { Ok(()) } else { Err("system busy".into()) }
        }, async { Err("disk busy".into()) }).await.unwrap_err();
        assert!(error.contains("disk busy") && error.contains("system busy"));
    }

    #[test]
    fn test_match_supported_locale() {
        // Traditional Chinese literals
        assert_eq!(match_supported_locale("zh-TW"), "zh-Hant");
        assert_eq!(match_supported_locale("zh_TW"), "zh-Hant");
        assert_eq!(match_supported_locale("zh-HK"), "zh-Hant");
        assert_eq!(match_supported_locale("zh-MO"), "zh-Hant");
        assert_eq!(match_supported_locale("zh-Hant"), "zh-Hant");
        assert_eq!(match_supported_locale("zh-Hant-TW"), "zh-Hant");
        assert_eq!(match_supported_locale("zh-Hant-HK"), "zh-Hant");
        assert_eq!(match_supported_locale("zh-Hant-MO"), "zh-Hant");

        // Simplified Chinese literals
        assert_eq!(match_supported_locale("zh"), "zh-CN");
        assert_eq!(match_supported_locale("zh-CN"), "zh-CN");
        assert_eq!(match_supported_locale("zh_CN"), "zh-CN");
        assert_eq!(match_supported_locale("zh-SG"), "zh-CN");
        assert_eq!(match_supported_locale("zh-Hans"), "zh-CN");
        assert_eq!(match_supported_locale("zh-Hans-CN"), "zh-CN");
        assert_eq!(match_supported_locale("zh-Hans-SG"), "zh-CN");

        assert_eq!(match_supported_locale("ru"), "ru-RU");
        assert_eq!(match_supported_locale("ru-RU"), "ru-RU");

        // Fallbacks
        assert_eq!(match_supported_locale("en-US"), "en-US");
        assert_eq!(match_supported_locale("en-GB"), "en-US");
        assert_eq!(match_supported_locale("ja-JP"), "en-US");
        assert_eq!(match_supported_locale("fr-FR"), "en-US");
        assert_eq!(match_supported_locale(""), "en-US");
    }

    #[test]
    fn test_resolve_locale_explicit() {
        assert_eq!(resolve_locale("zh-CN"), "zh-CN");
        assert_eq!(resolve_locale("zh-Hant"), "zh-Hant");
        assert_eq!(resolve_locale("en-US"), "en-US");
        assert_eq!(resolve_locale("ru-RU"), "ru-RU");
    }
}
