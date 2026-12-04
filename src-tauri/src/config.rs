use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OverlayLayout {
    Stacks,
    #[default]
    #[serde(other)]
    Grouped,
}

/// Light or dark for every window: Windows' app mode, or a fixed choice.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    Light,
    Dark,
    /// Follows Windows' default app mode. An unknown saved value falls back here.
    #[default]
    #[serde(other)]
    System,
}

impl ThemePreference {
    /// The app-wide window theme; `None` follows Windows. Tauri passes it on to
    /// each window's title bar and WebView2 color scheme, which the CSS follows.
    pub fn window_theme(self) -> Option<tauri::Theme> {
        match self {
            ThemePreference::Light => Some(tauri::Theme::Light),
            ThemePreference::Dark => Some(tauri::Theme::Dark),
            ThemePreference::System => None,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SoundMode {
    Custom,
    #[default]
    #[serde(other)]
    Windows,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryRetention {
    #[serde(rename = "3m")]
    ThreeMonths,
    #[serde(rename = "6m")]
    SixMonths,
    #[serde(rename = "1y")]
    OneYear,
    #[default]
    #[serde(rename = "all")]
    All,
}

fn recover_history_retention<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<HistoryRetention, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    match serde_json::from_value(value) {
        Ok(retention) => Ok(retention),
        Err(error) => {
            eprintln!("Invalid history retention in settings; preserving all history: {error}");
            Ok(HistoryRetention::All)
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all="lowercase")]
pub enum FiveHourBurnRateAlgorithm { #[default] Legacy, Weighted, Personalized }
fn recover_algorithm<'de,D:serde::Deserializer<'de>>(d:D)->Result<FiveHourBurnRateAlgorithm,D::Error>{
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}
fn recover_message<'de,D:serde::Deserializer<'de>>(d:D)->Result<String,D::Error>{
    let v=serde_json::Value::deserialize(d)?;Ok(v.as_str().filter(|s|crate::pause_message::valid_message(s)).unwrap_or("").into())
}

pub use crate::antigravity::shared::PoolKind as AntigravityPool;

/// Whose limits the overlay reads. One provider is active at a time.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Dsh,
    Antigravity,
    #[default]
    Codex,
}

impl Provider {
    pub const ALL: [Self; 4] = [Self::Codex, Self::Claude, Self::Dsh, Self::Antigravity];
    pub fn index(self) -> u8 {
        match self {
            Self::Codex => 0,
            Self::Claude => 1,
            Self::Dsh => 2,
            Self::Antigravity => 3,
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Dsh => "dsh",
            Self::Antigravity => "antigravity",
        }
    }
}

pub const CURRENT_SCHEMA_VERSION: u32 = 5;

fn recover_refresh_interval<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_u64()
        .filter(|n| (15..=3600).contains(n))
        .map(|n| n as u32)
        .unwrap_or_else(default_refresh_interval))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPreference {
    #[serde(default = "default_true")]
    pub monitor_enabled: bool,
    #[serde(default = "default_true")]
    pub carousel_included: bool,
    #[serde(default, deserialize_with = "recover_algorithm")]
    pub five_hour_burn_rate_algorithm: FiveHourBurnRateAlgorithm,
    #[serde(default)]
    pub protection_enabled: bool,
    #[serde(default = "default_auto_pause_five_hour_threshold")]
    pub five_hour_threshold_percent: u32,
    #[serde(default = "default_auto_pause_weekly_threshold")]
    pub weekly_threshold_percent: u32,
    #[serde(
        default = "default_refresh_interval",
        deserialize_with = "recover_refresh_interval"
    )]
    pub refresh_interval_seconds: u32,
    #[serde(default = "default_true")]
    pub five_hour_reset_notification: bool,
    #[serde(default = "default_true")]
    pub weekly_reset_notification: bool,
    #[serde(default)]
    pub five_hour_sound_mode: SoundMode,
    #[serde(default)]
    pub weekly_sound_mode: SoundMode,
    #[serde(default)]
    pub five_hour_sound_path: Option<String>,
    #[serde(default)]
    pub weekly_sound_path: Option<String>,
}

impl ProviderPreference {
    pub fn default_for(provider: Provider) -> Self {
        Self {
            monitor_enabled: true,
            carousel_included: true,
            five_hour_burn_rate_algorithm: FiveHourBurnRateAlgorithm::Legacy,
            protection_enabled: false,
            five_hour_threshold_percent: if provider == Provider::Dsh {
                0
            } else {
                default_auto_pause_five_hour_threshold()
            },
            weekly_threshold_percent: if provider == Provider::Dsh {
                0
            } else {
                default_auto_pause_weekly_threshold()
            },
            refresh_interval_seconds: default_refresh_interval(),
            five_hour_reset_notification: true,
            weekly_reset_notification: true,
            five_hour_sound_mode: SoundMode::Windows,
            weekly_sound_mode: SoundMode::Windows,
            five_hour_sound_path: None,
            weekly_sound_path: None,
        }
    }
}

impl Default for ProviderPreference {
    fn default() -> Self {
        Self::default_for(Provider::Codex)
    }
}

/// A non-secret identity used by persistence and UI delivery. Never include a
/// launch URL/cookie in this key. The explicit provider prevents a DSH account
/// from aliasing a local Codex account with the same display name or id.
pub fn source_key_for(provider: Provider, settings: &OverlaySettings) -> String {
    match provider {
        Provider::Codex => "codex".into(),
        Provider::Claude => "claude".into(),
        Provider::Antigravity => format!("antigravity-{}", settings.antigravity_pool.key()),
        Provider::Dsh => {
            let identity = serde_json::to_string(&(
                settings.dsh_base_url.trim().trim_end_matches('/'),
                settings.dsh_instance_id.as_str(),
                settings.dsh_account_id.as_str(),
            ))
            .unwrap_or_default();
            // Stable FNV-1a, for namespace separation only, not authentication.
            let hash = identity.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
            format!("dsh-{hash:016x}")
        }
    }
}

pub fn source_key(settings: &OverlaySettings) -> String {
    source_key_for(settings.provider, settings)
}

/// A DSH transport address can change on reconnect without changing the
/// subscription account. Estimator history follows the verified instance and
/// account, while UI delivery keeps using the connection-specific source key.
pub fn estimator_source_key_for(provider: Provider, settings: &OverlaySettings) -> String {
    if provider != Provider::Dsh
        || settings.dsh_instance_id.is_empty()
        || settings.dsh_account_id.is_empty()
    {
        return source_key_for(provider, settings);
    }
    let identity = serde_json::to_string(&(
        settings.dsh_instance_id.as_str(),
        settings.dsh_account_id.as_str(),
    ))
    .unwrap_or_default();
    let hash = identity.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("dsh-burn-{hash:016x}")
}

pub fn same_source_for(
    provider: Provider,
    left: &OverlaySettings,
    right: &OverlaySettings,
) -> bool {
    match provider {
        Provider::Codex | Provider::Claude => true,
        Provider::Dsh => {
            left.dsh_base_url == right.dsh_base_url
                && left.dsh_instance_id == right.dsh_instance_id
                && left.dsh_account_id == right.dsh_account_id
                && left.dsh_session_ids == right.dsh_session_ids
        }
        Provider::Antigravity => left.antigravity_pool == right.antigravity_pool,
    }
}

pub fn same_source(left: &OverlaySettings, right: &OverlaySettings) -> bool {
    left.provider == right.provider && same_source_for(left.provider, left, right)
}

fn default_carousel_interval() -> u32 { 8 }
fn recover_carousel_interval<'de,D:serde::Deserializer<'de>>(d:D)->Result<u32,D::Error>{
    let v=serde_json::Value::deserialize(d)?;
    Ok(v.as_u64().filter(|v|(3..=30).contains(v)).map(|v|v as u32).unwrap_or(8))
}
fn recover_carousel_enabled<'de,D:serde::Deserializer<'de>>(d:D)->Result<bool,D::Error>{
    Ok(serde_json::Value::deserialize(d)?.as_bool().unwrap_or(false))
}

fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

fn default_provider_preferences() -> std::collections::BTreeMap<String, ProviderPreference> {
    Provider::ALL
        .into_iter()
        .map(|provider| (provider.key().into(), ProviderPreference::default_for(provider)))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySettings {
    #[serde(default, deserialize_with = "recover_carousel_enabled")]
    pub quota_carousel_enabled: bool,
    #[serde(default = "default_carousel_interval", deserialize_with = "recover_carousel_interval")]
    pub quota_carousel_interval_seconds: u32,
    #[serde(default, deserialize_with = "recover_message")]
    pub auto_pause_five_hour_message: String,
    #[serde(default, deserialize_with = "recover_message")]
    pub auto_pause_weekly_message: String,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_provider_preferences")]
    pub provider_preferences: std::collections::BTreeMap<String, ProviderPreference>,
    /// Codex by default, so an upgraded profile keeps reading Codex.
    #[serde(default)]
    pub provider: Provider,
    /// Public origin only. Launch tokens and API cookies are memory-only in the
    /// DSH manager, and never travel in settings or usage events.
    #[serde(default)]
    pub dsh_base_url: String,
    #[serde(default)]
    pub dsh_instance_id: String,
    /// Public companion profile fingerprint used only to prefer the same profile.
    #[serde(default)]
    pub dsh_profile_id: String,
    #[serde(default)]
    pub dsh_account_id: String,
    #[serde(default)]
    pub dsh_session_ids: Vec<String>,
    /// Whether the Claude provider reads limits from the usage endpoint with
    /// Claude Code's login token, instead of only from the statusline bridge.
    /// Off by default: it reads a credential, so it is never armed silently.
    #[serde(default)]
    pub claude_live_polling: bool,
    #[serde(default)]
    pub claude_cache_observation: bool,
    /// Whether the Antigravity provider queries `agy -p "/usage"` periodically
    /// (zero turns / zero tokens) so desktop and IDE sessions see live quotas.
    #[serde(default = "default_true")]
    pub antigravity_live_polling: bool,
    /// Which Antigravity quota pool (`auto`, `gemini`, `argon`, `3p`) to display and guard.
    #[serde(default)]
    pub antigravity_pool: AntigravityPool,
    /// A specific `agy` CLI to run; empty searches every installed copy and
    /// runs the newest that works.
    #[serde(default)]
    pub antigravity_cli_path: String,
    /// Whether the capsule shows the active provider's logo.
    #[serde(default = "default_true")]
    pub show_provider_logo: bool,
    #[serde(default)]
    pub overlay_layout: OverlayLayout,
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default = "default_scale")]
    pub scale_percent: u32,
    #[serde(default = "default_transparency")]
    pub background_transparency_percent: u32,
    #[serde(default = "default_true")]
    pub show_credits: bool,
    #[serde(default = "default_true")]
    pub show_five_hour_quota: bool,
    #[serde(default = "default_true")]
    pub show_burn_rate: bool,
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_true")]
    pub auto_start: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub auto_install_updates: bool,
    /// Whether update checks also offer preview releases. Off by default, so
    /// an upgraded profile stays on the stable channel.
    #[serde(default)]
    pub include_prerelease_updates: bool,
    #[serde(default)]
    pub auto_edge_hide: bool,
    #[serde(default)]
    pub mouse_passthrough: bool,
    /// Whether the docked pill draws the 10% grid on its quota bars. Off by
    /// default, so an upgraded profile keeps the plain bars.
    #[serde(default)]
    pub show_percentage_grid: bool,
    /// Whether successful reads are kept as local usage history for the
    /// History window. On by default; turning it off keeps existing files.
    #[serde(default = "default_true")]
    pub record_usage_history: bool,
    /// Local history files are kept until this calendar-month deadline; `all`
    /// is the safe default for existing settings without this field.
    #[serde(default, deserialize_with = "recover_history_retention")]
    pub history_retention: HistoryRetention,
    /// Whether the History window's timeline shows used percent instead of
    /// remaining percent. Off by default: remaining, like the overlay.
    #[serde(default)]
    pub history_show_used: bool,
}

fn default_scale() -> u32 {
    175
}
fn default_transparency() -> u32 {
    23
}
fn default_true() -> bool {
    true
}
fn default_refresh_interval() -> u32 {
    60
}
fn default_language() -> String {
    "auto".to_string()
}
fn default_auto_pause_five_hour_threshold() -> u32 {
    5
}
fn default_auto_pause_weekly_threshold() -> u32 {
    2
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            quota_carousel_enabled: false,
            quota_carousel_interval_seconds: 8,
            // Left empty so `migrate` fills them from the resolved language
            // setting, not from the OS locale at construction time.
            auto_pause_five_hour_message: String::new(),
            auto_pause_weekly_message: String::new(),
            schema_version: CURRENT_SCHEMA_VERSION,
            provider_preferences: default_provider_preferences(),
            provider: Provider::default(),
            dsh_base_url: String::new(),
            dsh_instance_id: String::new(),
            dsh_profile_id: String::new(),
            dsh_account_id: String::new(),
            dsh_session_ids: Vec::new(),
            claude_live_polling: false,
            claude_cache_observation: false,
            antigravity_live_polling: default_true(),
            antigravity_pool: AntigravityPool::default(),
            antigravity_cli_path: String::new(),
            show_provider_logo: default_true(),
            overlay_layout: OverlayLayout::default(),
            theme: ThemePreference::default(),
            scale_percent: default_scale(),
            background_transparency_percent: default_transparency(),
            show_credits: default_true(),
            show_five_hour_quota: default_true(),
            show_burn_rate: default_true(),
            language: default_language(),
            auto_start: default_true(),
            auto_check_updates: default_true(),
            auto_install_updates: false,
            include_prerelease_updates: false,
            auto_edge_hide: false,
            mouse_passthrough: false,
            show_percentage_grid: false,
            record_usage_history: true,
            history_retention: HistoryRetention::All,
            history_show_used: false,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LegacyTopLevelFields {
    #[serde(deserialize_with = "recover_algorithm")]
    five_hour_burn_rate_algorithm: FiveHourBurnRateAlgorithm,
    refresh_interval_seconds: Option<u64>,
    five_hour_reset_notification: Option<bool>,
    weekly_reset_notification: Option<bool>,
    five_hour_sound_mode: SoundMode,
    weekly_sound_mode: SoundMode,
    five_hour_sound_path: serde_json::Value,
    weekly_sound_path: serde_json::Value,
    auto_pause_on_low_quota: bool,
    auto_pause_five_hour_threshold_percent: Option<u32>,
    auto_pause_weekly_threshold_percent: Option<u32>,
    dsh_five_hour_threshold_percent: Option<u32>,
    dsh_weekly_threshold_percent: Option<u32>,
}

fn opt_string_field(value: &serde_json::Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty() && s.len() <= 4096).map(str::to_string)
}

/// Drops wrong-typed values inside `providerPreferences` so one bad field falls
/// back to its inherited or default value instead of failing the whole file.
fn sanitize_provider_preferences(raw: &serde_json::Value) -> serde_json::Value {
    let mut value = raw.clone();
    let Some(root) = value.as_object_mut() else {
        return value;
    };
    let Some(prefs) = root.get_mut("providerPreferences") else {
        return value;
    };
    let Some(entries) = prefs.as_object_mut() else {
        root.remove("providerPreferences");
        return value;
    };
    entries.retain(|_, entry| entry.is_object());
    for entry in entries.values_mut().filter_map(|entry| entry.as_object_mut()) {
        entry.retain(|field, value| match field.as_str() {
            "monitorEnabled" | "carouselIncluded" | "protectionEnabled"
            | "fiveHourResetNotification" | "weeklyResetNotification" => value.is_boolean(),
            "fiveHourThresholdPercent" | "weeklyThresholdPercent" => {
                value.as_u64().is_some_and(|n| u32::try_from(n).is_ok())
            }
            "fiveHourSoundMode" | "weeklySoundMode" => value.is_string(),
            "fiveHourSoundPath" | "weeklySoundPath" => value.is_null() || value.is_string(),
            _ => true,
        });
    }
    value
}

impl OverlaySettings {
    /// Parses a persisted `settings.json` JSON value, losslessly migrating schema v0..=v4
    /// settings into canonical v5 `providerPreferences`.
    pub fn from_json_migrated(raw: &serde_json::Value) -> Result<Self, String> {
        let raw_version = raw
            .get("schemaVersion")
            .and_then(|v| v.as_u64())
            .map(|v| v.min(u64::from(u32::MAX)) as u32)
            .unwrap_or(0);
        let sanitized = sanitize_provider_preferences(raw);
        let raw = &sanitized;
        let mut settings: Self =
            serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        if !settings.auto_check_updates {
            settings.auto_install_updates = false;
        }
        if raw_version > CURRENT_SCHEMA_VERSION {
            settings.schema_version = raw_version;
            for provider in Provider::ALL {
                settings
                    .provider_preferences
                    .entry(provider.key().into())
                    .or_insert_with(|| ProviderPreference::default_for(provider));
            }
            return Ok(settings);
        }

        let legacy: LegacyTopLevelFields =
            serde_json::from_value(raw.clone()).unwrap_or_default();
        let raw_prefs = raw.get("providerPreferences").and_then(|v| v.as_object());
        let empty_prefs = raw_prefs.is_none_or(|map| map.is_empty());
        let inherit = raw_version < 3 || empty_prefs;

        for provider in Provider::ALL {
            let key = provider.key();
            let raw_entry = raw_prefs
                .and_then(|map| map.get(key))
                .and_then(|v| v.as_object());
            let has_key = |field: &str| raw_entry.is_some_and(|m| m.contains_key(field));
            let has_valid_sound_mode = |field: &str| {
                raw_entry
                    .and_then(|m| m.get(field))
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| matches!(s, "windows" | "custom"))
            };
            let has_valid_refresh = raw_entry
                .and_then(|m| m.get("refreshIntervalSeconds"))
                .and_then(|v| v.as_u64())
                .is_some_and(|n| (15..=3600).contains(&n));

            let pref = settings
                .provider_preferences
                .entry(key.into())
                .or_insert_with(|| ProviderPreference::default_for(provider));

            // An explicit nested switch always wins over the legacy top-level one.
            if !has_key("protectionEnabled") && (raw_version < 4 || empty_prefs) {
                pref.protection_enabled =
                    provider == settings.provider && legacy.auto_pause_on_low_quota;
            }
            if !has_key("fiveHourThresholdPercent")
                && (raw_version < 4 || empty_prefs || raw_entry.is_none())
            {
                pref.five_hour_threshold_percent = if provider == Provider::Dsh {
                    legacy.dsh_five_hour_threshold_percent.unwrap_or(0)
                } else {
                    legacy
                        .auto_pause_five_hour_threshold_percent
                        .unwrap_or_else(default_auto_pause_five_hour_threshold)
                };
            }
            if !has_key("weeklyThresholdPercent")
                && (raw_version < 4 || empty_prefs || raw_entry.is_none())
            {
                pref.weekly_threshold_percent = if provider == Provider::Dsh {
                    legacy.dsh_weekly_threshold_percent.unwrap_or(0)
                } else {
                    legacy
                        .auto_pause_weekly_threshold_percent
                        .unwrap_or_else(default_auto_pause_weekly_threshold)
                };
            }
            if raw_version < 4
                && provider == Provider::Codex
                && !raw_entry.is_some_and(|m| m.contains_key("fiveHourBurnRateAlgorithm"))
            {
                pref.five_hour_burn_rate_algorithm = legacy.five_hour_burn_rate_algorithm;
            }
            if inherit {
                if !has_valid_refresh {
                    pref.refresh_interval_seconds = legacy
                        .refresh_interval_seconds
                        .filter(|n| (15..=3600).contains(n))
                        .map(|n| n as u32)
                        .unwrap_or_else(default_refresh_interval);
                }
                if !raw_entry.is_some_and(|m| m.contains_key("fiveHourResetNotification")) {
                    pref.five_hour_reset_notification =
                        legacy.five_hour_reset_notification.unwrap_or(true);
                }
                if !raw_entry.is_some_and(|m| m.contains_key("weeklyResetNotification")) {
                    pref.weekly_reset_notification =
                        legacy.weekly_reset_notification.unwrap_or(true);
                }
                if !has_valid_sound_mode("fiveHourSoundMode") {
                    pref.five_hour_sound_mode = legacy.five_hour_sound_mode;
                }
                if !has_valid_sound_mode("weeklySoundMode") {
                    pref.weekly_sound_mode = legacy.weekly_sound_mode;
                }
                if !raw_entry.is_some_and(|m| m.contains_key("fiveHourSoundPath")) {
                    pref.five_hour_sound_path = opt_string_field(&legacy.five_hour_sound_path);
                }
                if !raw_entry.is_some_and(|m| m.contains_key("weeklySoundPath")) {
                    pref.weekly_sound_path = opt_string_field(&legacy.weekly_sound_path);
                }
            }
        }
        settings.migrate();
        Ok(settings)
    }

    pub fn migrate(&mut self) {
        if self.schema_version > CURRENT_SCHEMA_VERSION {
            return;
        }
        if !(3..=30).contains(&self.quota_carousel_interval_seconds) {
            self.quota_carousel_interval_seconds = 8;
        }
        if !crate::pause_message::valid_message(&self.auto_pause_five_hour_message) {
            self.auto_pause_five_hour_message = crate::pause_message::default_pause(&self.language);
        }
        if !crate::pause_message::valid_message(&self.auto_pause_weekly_message) {
            self.auto_pause_weekly_message = crate::pause_message::default_pause(&self.language);
        }
        for provider in Provider::ALL {
            let preference = self
                .provider_preferences
                .entry(provider.key().into())
                .or_insert_with(|| ProviderPreference::default_for(provider));
            if !(15..=3600).contains(&preference.refresh_interval_seconds) {
                preference.refresh_interval_seconds = default_refresh_interval();
            }
            for path in [
                &mut preference.five_hour_sound_path,
                &mut preference.weekly_sound_path,
            ] {
                if path.as_ref().is_some_and(|s| s.is_empty() || s.len() > 4096) {
                    *path = None;
                }
            }
            if !preference.monitor_enabled {
                preference.protection_enabled = false;
            }
            preference.five_hour_threshold_percent = preference
                .five_hour_threshold_percent
                .clamp(if provider == Provider::Dsh { 0 } else { 1 }, 15);
            preference.weekly_threshold_percent = preference
                .weekly_threshold_percent
                .clamp(if provider == Provider::Dsh { 0 } else { 1 }, 10);
        }
        self.schema_version = CURRENT_SCHEMA_VERSION;
    }

    pub fn preference(&self, provider: Provider) -> ProviderPreference {
        self.provider_preferences
            .get(provider.key())
            .cloned()
            .unwrap_or_else(|| ProviderPreference::default_for(provider))
    }

    pub fn preference_mut(&mut self, provider: Provider) -> &mut ProviderPreference {
        self.provider_preferences
            .entry(provider.key().into())
            .or_insert_with(|| ProviderPreference::default_for(provider))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowPosition {
    pub left: f64,
    pub top: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsWindowGeometry {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Scale factor of the monitor the window was on when it was saved. It is the
    /// anchor that lets the restore path convert the logical rectangle back into
    /// the physical space it was measured in; records written by older versions
    /// have no such field (`None`).
    #[serde(default)]
    pub scale_factor: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockPersistence {
    #[serde(default)]
    pub hidden: bool,
    pub docked: bool,
    pub edge: Option<crate::dock::Edge>,
}

#[derive(Clone)]
pub struct ConfigManager {
    runtime_dir: PathBuf,
    root_guard: Arc<agent_bridge::LegacyWriteGuard>,
    /// Shared by every clone. DSH uses a source/connection/account namespace,
    /// never the original Codex files, even before it has been configured.
    namespace: Arc<Mutex<String>>,
    /// Provider runtimes bind this once; cloning or changing a legacy root
    /// manager cannot redirect an in-flight provider write.
    bound_namespace: Option<String>,
    bound_estimator_namespace: Option<String>,
}

pub(crate) fn report_root_conflict(guard: &agent_bridge::LegacyWriteGuard) {
    if !guard.claim_warning() { return; }
    eprintln!("Data location requires recovery; some writes are paused.");
    #[cfg(all(windows, not(test)))]
    {
        // Do not block the polling or history writer that detected the conflict.
        let _ = std::thread::Builder::new().name("data-root-warning".into()).spawn(|| unsafe {
            use windows::{core::w, Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK}};
            let _ = MessageBoxW(None,
                w!("QuotaMaestro detected a possible data-directory conflict. Some writes are paused; other processes may still write. Do not assume protection is active. Close known app copies and related hosts, preserve both data folders and backups, and seek recovery help.\n\n检测到可能的数据目录冲突。部分写入已暂停，其他进程仍可能写入；不要假定保护仍生效。请关闭已知程序副本和相关宿主，保留两个数据目录及备份并寻求恢复帮助。"),
                w!("QuotaMaestro data / 数据"), MB_OK | MB_ICONERROR);
        });
    }
}

impl ConfigManager {
    pub fn new(runtime_dir: PathBuf) -> Self {
        // The caller must perform the startup conflict check before creating
        // the directory. This alone does not authorize a data-root migration.
        let _ = fs::create_dir_all(&runtime_dir);
        let root_guard = Arc::new(agent_bridge::LegacyWriteGuard::new(runtime_dir.clone()));
        Self { runtime_dir, root_guard, namespace: Arc::default(), bound_namespace: None, bound_estimator_namespace: None }
    }

    #[cfg(test)]
    pub fn with_runtime_dir(runtime_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&runtime_dir);
        let root_guard = Arc::new(agent_bridge::LegacyWriteGuard::new(runtime_dir.clone()));
        Self { runtime_dir, root_guard, namespace: Arc::default(), bound_namespace: None, bound_estimator_namespace: None }
    }

    pub fn for_provider(&self, provider: Provider, settings: &OverlaySettings) -> Self {
        let key = if provider == Provider::Codex { String::new() } else { source_key_for(provider, settings) };
        let estimator_key = if provider == Provider::Codex { String::new() } else { estimator_source_key_for(provider, settings) };
        Self { runtime_dir: self.runtime_dir.clone(), root_guard: self.root_guard.clone(), namespace: Arc::default(), bound_namespace: Some(key), bound_estimator_namespace: Some(estimator_key) }
    }

    pub fn for_source(&self, settings: &OverlaySettings) -> Self {
        self.for_provider(settings.provider, settings)
    }

    pub fn is_local_codex(&self) -> bool {
        self.bound_namespace.clone().unwrap_or_else(||self.namespace.lock().unwrap_or_else(|p|p.into_inner()).clone()).is_empty()
    }
    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub(crate) fn root_guard(&self) -> Arc<agent_bridge::LegacyWriteGuard> {
        self.root_guard.clone()
    }

    pub(crate) fn check_root_for_write(&self) -> std::io::Result<()> {
        self.root_guard.check().map_err(|_| {
            report_root_conflict(&self.root_guard);
            std::io::Error::other("Data location requires recovery; writes are paused")
        })
    }

    pub fn set_source(&self, settings: &OverlaySettings) {
        let key = source_key(settings);
        if let Some(bound) = &self.bound_namespace {
            debug_assert_eq!(bound, &if settings.provider == Provider::Codex { String::new() } else { key });
            return;
        }
        *self.namespace.lock().unwrap_or_else(|p| p.into_inner()) =
            if settings.provider == Provider::Codex {
                String::new()
            } else {
                key
            };
    }

    /// Local Codex retains its original names for backwards compatibility.
    fn provider_path(&self, name: &str) -> PathBuf {
        let namespace = self.bound_namespace.clone().unwrap_or_else(|| self.namespace.lock().unwrap_or_else(|p| p.into_inner()).clone());
        if namespace.is_empty() { self.runtime_dir.join(name) }
        else { self.runtime_dir.join(format!("{namespace}-{name}")) }
    }

    fn estimator_path(&self, name: &str) -> PathBuf {
        match &self.bound_estimator_namespace {
            Some(namespace) if namespace.is_empty() => self.runtime_dir.join(name),
            Some(namespace) => self.runtime_dir.join(format!("{namespace}-{name}")),
            None => self.provider_path(name),
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.runtime_dir.join("settings.json")
    }

    pub fn position_path(&self) -> PathBuf {
        self.runtime_dir.join("window-position.json")
    }

    pub fn settings_geometry_path(&self) -> PathBuf {
        self.runtime_dir.join("settings-window-geometry.json")
    }

    pub fn dock_state_path(&self) -> PathBuf {
        self.runtime_dir.join("dock-state.json")
    }

    pub fn status_path(&self) -> PathBuf {
        self.provider_path("usage-status.json")
    }

    pub fn quota_history_path(&self) -> PathBuf {
        self.provider_path("quota-read-history.json")
    }

    pub fn reset_state_path(&self) -> PathBuf {
        self.provider_path("reset-state.json")
    }

    pub fn burn_rate_state_path(&self) -> PathBuf {
        self.estimator_path("burn-rate-state.json")
    }

    pub fn legacy_burn_rate_state_path(&self) -> PathBuf {
        self.provider_path("burn-rate-state.json")
    }

    /// A missing settings file is a fresh install; an existing but unreadable
    /// or invalid file must not be confused with one.
    pub fn load_settings_checked(&self) -> Result<OverlaySettings, String> {
        self.load_settings_document().map(|(settings, _)| settings)
    }

    /// Retain unknown top-level values when saving a settings document created
    /// by a compatible newer version. Keep these values out of the serialized
    /// settings returned to the UI. This is not a cross-process write barrier.
    fn load_settings_document(&self) -> Result<(OverlaySettings, Option<serde_json::Map<String, serde_json::Value>>), String> {
        // A failed or interrupted save may contain newer data even when the
        // main file is absent or valid. Never guess which version is current.
        let entries = fs::read_dir(&self.runtime_dir)
            .map_err(|_| "Could not inspect the settings directory")?;
        for entry in entries {
            let entry = entry.map_err(|_| "Could not inspect the settings directory")?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let pending = name == "settings.json.tmp" || name.strip_prefix(".settings-")
                .and_then(|name| name.strip_suffix(".tmp"))
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
            if pending {
                return Err("An interrupted settings save requires recovery".into());
            }
        }
        let path = self.settings_path();
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        }
        #[cfg(not(windows))]
        if fs::symlink_metadata(&path).is_ok_and(|info| info.file_type().is_symlink()) {
            return Err("The settings file is redirected".into());
        }
        match options.open(&path) {
            Ok(file) => {
                let info = file.metadata().map_err(|_| "Could not inspect the existing settings file")?;
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                    if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                        return Err("The settings file is redirected".into());
                    }
                }
                if !info.is_file() {
                    return Err("The settings path is not a regular file".into());
                }
                let value: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(file))
                    .map_err(|_| "The existing settings file is not valid JSON")?;
                let object = value.as_object().ok_or("The settings file is not a JSON object")?;
                if let Some(version) = object.get("schemaVersion") {
                    let version = version.as_u64().ok_or("The settings schema version is invalid")?;
                    if version > u64::from(CURRENT_SCHEMA_VERSION) {
                        return Err("Settings were created by a newer application".into());
                    }
                }
                let settings = OverlaySettings::from_json_migrated(&value)
                    .map_err(|_| "The existing settings cannot be safely loaded".to_string())?;
                Ok((settings, Some(object.clone())))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut settings = OverlaySettings::default();
                settings.migrate();
                Ok((settings, None))
            }
            Err(_) => Err("Could not inspect the existing settings file".into()),
        }
    }

    #[cfg(test)]
    pub fn load_settings(&self) -> OverlaySettings {
        self.load_settings_checked().expect("test settings must be valid")
    }

    pub fn save_settings_checked(&self, settings: &OverlaySettings) -> Result<(), String> {
        self.check_root_for_write().map_err(|error| error.to_string())?;
        let path = self.settings_path();
        if settings.schema_version > CURRENT_SCHEMA_VERSION {
            return Err("Settings were created by a newer application; refusing to overwrite them".into());
        }
        // Recheck before every save. This does not coordinate concurrent writers.
        let (_, existing) = self.load_settings_document()?;
        let mut document = existing.unwrap_or_default();
        let mut current = serde_json::to_value(settings).map_err(|e| e.to_string())?;
        let current = current.as_object_mut().ok_or("Settings did not serialize as an object")?;
        preserve_provider_extensions(&document, current);
        document.extend(current.clone());
        let json = serde_json::to_string_pretty(&document).map_err(|e| e.to_string())?;
        // Never overwrite a previous interrupted save: it may be recoverable data.
        let tmp = self.runtime_dir.join(format!(".settings-{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)
            .map_err(|e| e.to_string())?;
        use std::io::Write;
        file.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        self.check_root_for_write().map_err(|error| error.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    pub fn load_position(&self) -> Option<WindowPosition> {
        let path = self.position_path();
        if path.is_file() {
            if let Ok(content) = fs::read_to_string(&path) {
                if let Ok(pos) = serde_json::from_str::<WindowPosition>(&content) {
                    return Some(pos);
                }
            }
        }
        None
    }

    pub fn save_position(&self, pos: &WindowPosition) {
        if self.check_root_for_write().is_err() { return; }
        let path = self.position_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string(pos) {
            if fs::write(&tmp, json).is_ok() && self.check_root_for_write().is_ok() {
                let _ = fs::rename(tmp, path);
            }
        }
    }

    pub fn load_settings_geometry(&self) -> Option<SettingsWindowGeometry> {
        let path = self.settings_geometry_path();
        if path.is_file() {
            if let Ok(content) = fs::read_to_string(&path) {
                if let Ok(mut geometry) = serde_json::from_str::<SettingsWindowGeometry>(&content) {
                    if geometry.x.is_finite()
                        && geometry.y.is_finite()
                        && geometry.width.is_finite()
                        && geometry.height.is_finite()
                        && geometry.width > 0.0
                        && geometry.height > 0.0
                    {
                        // A corrupt scale factor is dropped rather than rejecting the
                        // whole record, so a bad field can never strand the window.
                        geometry.scale_factor = geometry
                            .scale_factor
                            .filter(|scale| scale.is_finite() && *scale > 0.0);
                        return Some(geometry);
                    }
                }
            }
        }
        None
    }

    pub fn save_settings_geometry(&self, geometry: &SettingsWindowGeometry) {
        if self.check_root_for_write().is_err() { return; }
        let path = self.settings_geometry_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string(geometry) {
            if fs::write(&tmp, json).is_ok() && self.check_root_for_write().is_ok() {
                let _ = fs::rename(tmp, path);
            }
        }
    }

    pub fn load_dock_state(&self) -> Option<DockPersistence> {
        let content = fs::read_to_string(self.dock_state_path()).ok()?;
        serde_json::from_str(&content).ok()
    }

    pub fn save_dock_state(&self, state: &DockPersistence) {
        if self.check_root_for_write().is_err() { return; }
        let path = self.dock_state_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_string_pretty(state) {
            if fs::write(&tmp, json).is_ok() && self.check_root_for_write().is_ok() {
                let _ = fs::rename(tmp, path);
            }
        }
    }

    pub fn write_status(&self, state: &str, error_msg: Option<&str>) {
        if self.check_root_for_write().is_err() { return; }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct StatusInfo<'a> {
            state: &'a str,
            updated_at: String,
            error: &'a str,
        }

        let info = StatusInfo {
            state,
            updated_at: chrono::Utc::now().to_rfc3339(),
            error: error_msg.unwrap_or(""),
        };

        if let Ok(json) = serde_json::to_string(&info) {
            let _ = fs::write(self.status_path(), json);
        }
    }
}

/// Preserve fields outside the known provider contract without recursively
/// merging arbitrary maps or reviving values the user explicitly cleared.
fn preserve_provider_extensions(
    existing: &serde_json::Map<String, serde_json::Value>,
    current: &mut serde_json::Map<String, serde_json::Value>,
) {
    let Some(before) = existing.get("providerPreferences").and_then(serde_json::Value::as_object) else { return; };
    let Some(after) = current.get_mut("providerPreferences").and_then(serde_json::Value::as_object_mut) else { return; };
    for (provider, previous) in before {
        if !Provider::ALL.iter().any(|known| known.key() == provider) {
            after.insert(provider.clone(), previous.clone());
            continue;
        }
        let Some(previous) = previous.as_object() else { continue; };
        let Some(next) = after.get_mut(provider).and_then(serde_json::Value::as_object_mut) else { continue; };
        for (name, value) in previous {
            if !next.contains_key(name) { next.insert(name.clone(), value.clone()); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn saving_settings_preserves_unknown_values_without_exposing_them_to_ui() {
        let dir = std::env::temp_dir().join(format!("quota-settings-extension-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let manager = ConfigManager::with_runtime_dir(dir.clone());
        let mut original = serde_json::to_value(OverlaySettings::default()).unwrap();
        original["antigravityCliPath"] = json!(r"C:\fixture\agy.exe");
        original["futureExtension"] = json!({"nested": [1, null, {"value": "synthetic"}]});
        original["providerPreferences"]["codex"]["futurePolicy"] = json!({"option": "synthetic"});
        original["providerPreferences"]["futureProvider"] = json!({"futureOnly": ["synthetic"]});
        original["providerPreferences"]["futureOpaque"] = json!("preserve without interpreting");
        fs::write(manager.settings_path(), serde_json::to_vec(&original).unwrap()).unwrap();

        let mut settings = manager.load_settings_checked().unwrap();
        let visible = serde_json::to_value(&settings).unwrap();
        assert!(visible.get("futureExtension").is_none());
        assert!(visible["providerPreferences"]["codex"].get("futurePolicy").is_none());
        assert!(visible["providerPreferences"]["futureProvider"].get("futureOnly").is_none());
        settings.scale_percent = 150;
        settings.preference_mut(Provider::Codex).monitor_enabled = false;
        manager.save_settings_checked(&settings).unwrap();
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(manager.settings_path()).unwrap()).unwrap();
        assert_eq!(saved["scalePercent"], 150);
        assert_eq!(saved["antigravityCliPath"], original["antigravityCliPath"]);
        assert_eq!(saved["futureExtension"], original["futureExtension"]);
        assert_eq!(saved["providerPreferences"]["codex"]["monitorEnabled"], false);
        assert_eq!(saved["providerPreferences"]["codex"]["futurePolicy"], original["providerPreferences"]["codex"]["futurePolicy"]);
        assert_eq!(saved["providerPreferences"]["futureProvider"], original["providerPreferences"]["futureProvider"]);
        assert_eq!(saved["providerPreferences"]["futureOpaque"], original["providerPreferences"]["futureOpaque"]);
        assert_eq!(manager.load_settings_checked().unwrap().scale_percent, 150);

        fs::remove_file(manager.settings_path()).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn detected_root_conflict_stops_settings_and_remains_latched_across_clones() {
        let base = std::env::temp_dir().join(format!("quota-config-guard-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        let legacy = base.join("CodexUsageOverlay");
        let target = base.join("QuotaMaestro");
        let manager = ConfigManager::with_runtime_dir(legacy.clone());
        let settings = OverlaySettings::default();
        manager.save_settings_checked(&settings).unwrap();
        let original = fs::read(manager.settings_path()).unwrap();
        manager.save_position(&WindowPosition { left: 10.0, top: 20.0 });
        manager.save_settings_geometry(&SettingsWindowGeometry { x: 1.0, y: 2.0, width: 300.0, height: 200.0, scale_factor: None });
        manager.save_dock_state(&DockPersistence::default());
        manager.write_status("original", None);
        let state_paths = [manager.position_path(), manager.settings_geometry_path(), manager.dock_state_path(), manager.status_path()];
        let state_bytes: Vec<_> = state_paths.iter().map(|path| fs::read(path).unwrap()).collect();
        let other = manager.for_provider(Provider::Claude, &settings);
        fs::create_dir(&target).unwrap();
        let mut changed = settings.clone();
        changed.scale_percent = 150;
        assert!(manager.save_settings_checked(&changed).is_err());
        assert!(other.check_root_for_write().is_err());
        manager.save_position(&WindowPosition { left: 99.0, top: 99.0 });
        manager.save_settings_geometry(&SettingsWindowGeometry { x: 9.0, y: 9.0, width: 400.0, height: 400.0, scale_factor: None });
        manager.save_dock_state(&DockPersistence { hidden: true, ..Default::default() });
        manager.write_status("changed", None);
        for (path, original_state) in state_paths.iter().zip(&state_bytes) {
            assert_eq!(&fs::read(path).unwrap(), original_state);
        }
        assert_eq!(fs::read(manager.settings_path()).unwrap(), original);
        fs::remove_dir(target).unwrap();
        assert!(manager.save_settings_checked(&changed).is_err());
        assert_eq!(fs::read(manager.settings_path()).unwrap(), original);
        fs::remove_file(manager.settings_path()).unwrap();
        for path in state_paths { fs::remove_file(path).unwrap(); }
        fs::remove_dir(legacy).unwrap();
        fs::remove_dir(base).unwrap();
    }

    #[cfg(debug_assertions)]
    #[test]
    fn runtime_root_child_fixture() {
        let Some(expected) = std::env::var_os("QUOTA_MAESTRO_RUNTIME_ROOT_TEST") else { return };
        let expected = PathBuf::from(expected);
        assert_eq!(std::env::var_os("CODEX_OVERLAY_TEST_RUNTIME_DIR").map(PathBuf::from), Some(expected.clone()));
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = fs::canonicalize(&expected).unwrap();
        let fixture_parent = resolved.parent().unwrap();
        assert_eq!(fixture_parent.parent(), Some(parent.as_path()));
        assert!(fixture_parent.file_name().unwrap().to_string_lossy().starts_with("quota root 测试-"));
        let manager = ConfigManager::new(agent_bridge::checked_runtime_dir().unwrap());
        assert_eq!(manager.runtime_dir(), expected);
        assert_eq!(agent_bridge::runtime_dir(), expected);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn main_and_bridges_share_the_isolated_runtime_root() {
        use std::process::{Command, Stdio};
        let base = std::env::temp_dir().join(format!("quota root 测试-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        let fixture = base.join("CodexUsageOverlay");
        fs::create_dir(&fixture).unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .arg("--exact").arg("config::tests::runtime_root_child_fixture")
            .env("QUOTA_MAESTRO_RUNTIME_ROOT_TEST", &fixture)
            .env("CODEX_OVERLAY_TEST_RUNTIME_DIR", &fixture)
            .stderr(Stdio::null()).output().unwrap();
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = fs::canonicalize(&base).unwrap();
        assert_eq!(resolved.parent(), Some(parent.as_path()));
        fs::remove_dir(fixture).unwrap();
        fs::remove_dir(resolved).unwrap();
        assert!(result.status.success());
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    }

    fn legacy_settings() -> serde_json::Value {
        json!({"scalePercent":220,"backgroundTransparencyPercent":50,
            "showCredits":false,"refreshIntervalSeconds":300,
            "language":"zh-CN","autoStart":false})
    }

    fn assert_preferences(settings: &OverlaySettings) {
        assert_eq!(settings.scale_percent, 220);
        assert_eq!(settings.background_transparency_percent, 50);
        assert!(!settings.show_credits);
        assert_eq!(
            settings.preference(Provider::Codex).refresh_interval_seconds,
            300
        );
        assert_eq!(settings.language, "zh-CN");
        assert!(!settings.auto_start);
        assert!(settings.auto_check_updates);
        assert!(!settings.auto_install_updates);
    }

    #[test]
    fn legacy_settings_default_to_grouped_without_resetting_preferences() {
        let settings = OverlaySettings::from_json_migrated(&legacy_settings()).unwrap();
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(settings.overlay_layout, OverlayLayout::Grouped);
        assert_preferences(&settings);
        assert!(settings.show_five_hour_quota);
        assert!(settings.show_burn_rate);
        assert!(OverlaySettings::default().show_five_hour_quota);
        assert!(OverlaySettings::default().show_burn_rate);
        assert_eq!(
            OverlaySettings::default().overlay_layout,
            OverlayLayout::Grouped
        );
        let codex = settings.preference(Provider::Codex);
        assert!(codex.five_hour_reset_notification);
        assert!(codex.weekly_reset_notification);
        assert_eq!(codex.five_hour_sound_mode, SoundMode::Windows);
        assert_eq!(codex.weekly_sound_mode, SoundMode::Windows);
        assert_eq!(codex.five_hour_sound_path, None);
        assert_eq!(codex.weekly_sound_path, None);
        assert!(!settings.auto_edge_hide);
        assert!(!settings.mouse_passthrough);
    }

    #[test]
    fn both_layouts_round_trip_with_existing_preferences() {
        for (wire, layout) in [
            ("grouped", OverlayLayout::Grouped),
            ("stacks", OverlayLayout::Stacks),
        ] {
            let mut value = legacy_settings();
            value["overlayLayout"] = json!(wire);
            value["autoCheckUpdates"] = json!(true);
            let settings = OverlaySettings::from_json_migrated(&value).unwrap();
            assert_eq!(settings.overlay_layout, layout);
            assert_preferences(&settings);
            let serialized = serde_json::to_value(&settings).unwrap();
            assert_eq!(serialized.get("overlayLayout"), Some(&json!(wire)));
            assert_eq!(serialized.get("autoCheckUpdates"), Some(&json!(true)));
            assert_eq!(serialized.get("refreshIntervalSeconds"), None);
            assert_eq!(
                serialized
                    .get("providerPreferences")
                    .and_then(|p| p.get("codex"))
                    .and_then(|c| c.get("refreshIntervalSeconds")),
                Some(&json!(300))
            );
            let restored: OverlaySettings =
                serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
            assert_eq!(restored.overlay_layout, layout);
            assert_preferences(&restored);
        }
    }

    #[test]
    fn unknown_layout_defaults_without_resetting_preferences() {
        let mut value = legacy_settings();
        value["overlayLayout"] = json!("future-layout");
        let settings = OverlaySettings::from_json_migrated(&value).unwrap();
        assert_eq!(settings.overlay_layout, OverlayLayout::Grouped);
        assert_preferences(&settings);
    }

    #[test]
    fn unknown_sound_mode_defaults_without_resetting_preferences() {
        let mut value = legacy_settings();
        value["fiveHourSoundMode"] = json!("alarm");
        value["weeklySoundMode"] = json!("future-mode");
        let settings = OverlaySettings::from_json_migrated(&value).unwrap();
        let codex = settings.preference(Provider::Codex);
        assert_eq!(codex.five_hour_sound_mode, SoundMode::Windows);
        assert_eq!(codex.weekly_sound_mode, SoundMode::Windows);
        assert_preferences(&settings);
    }

    #[test]
    fn independent_reset_settings_round_trip() {
        let mut settings = OverlaySettings::default();
        let codex = settings.preference_mut(Provider::Codex);
        codex.five_hour_reset_notification = false;
        codex.weekly_sound_mode = SoundMode::Custom;
        codex.weekly_sound_path = Some("C:\\sound.m4a".into());
        settings.auto_edge_hide = true;
        settings.mouse_passthrough = true;
        settings.auto_install_updates = true;
        let restored: OverlaySettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        let codex = restored.preference(Provider::Codex);
        assert!(!codex.five_hour_reset_notification);
        assert!(codex.weekly_reset_notification);
        assert_eq!(codex.five_hour_sound_mode, SoundMode::Windows);
        assert_eq!(codex.weekly_sound_mode, SoundMode::Custom);
        assert_eq!(codex.five_hour_sound_path, None);
        assert_eq!(codex.weekly_sound_path, Some("C:\\sound.m4a".into()));
        assert!(restored.auto_edge_hide);
        assert!(restored.mouse_passthrough);
        assert!(restored.auto_install_updates);
    }

    /// The `showPercentageGrid` contract: absent -> `false`, present -> the value
    /// given, and the wire key is the camelCase one the frontend patches with. The
    /// assertions check the *value* rather than merely "deserialization succeeded",
    /// so renaming the Rust field (without a matching `serde` rename) turns them red.
    #[test]
    fn show_percentage_grid_defaults_off_and_round_trips_when_present() {
        let absent = OverlaySettings::from_json_migrated(&legacy_settings()).unwrap();
        assert!(!absent.show_percentage_grid);
        assert!(!OverlaySettings::default().show_percentage_grid);

        let mut enabled = legacy_settings();
        enabled["showPercentageGrid"] = json!(true);
        assert!(
            OverlaySettings::from_json_migrated(&enabled)
                .unwrap()
                .show_percentage_grid
        );

        let mut disabled = legacy_settings();
        disabled["showPercentageGrid"] = json!(false);
        assert!(
            !OverlaySettings::from_json_migrated(&disabled)
                .unwrap()
                .show_percentage_grid
        );

        let mut settings = OverlaySettings::default();
        settings.show_percentage_grid = true;
        let wire = serde_json::to_value(&settings).unwrap();
        assert_eq!(wire.get("showPercentageGrid"), Some(&json!(true)));
        let restored: OverlaySettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(restored.show_percentage_grid);
    }

    /// The auto-pause contract: the protection switch is off by default, the two
    /// thresholds carry their own defaults, and an old profile that knows
    /// nothing about the feature is migrated without enabling it.
    #[test]
    fn auto_pause_defaults_to_off_with_its_own_thresholds() {
        let absent = OverlaySettings::from_json_migrated(&legacy_settings()).unwrap();
        let codex = absent.preference(Provider::Codex);
        assert!(!codex.protection_enabled);
        assert_eq!(codex.five_hour_threshold_percent, 5);
        assert_eq!(codex.weekly_threshold_percent, 2);
        let default_codex = OverlaySettings::default().preference(Provider::Codex);
        assert!(!default_codex.protection_enabled);
        assert_eq!(default_codex.five_hour_threshold_percent, 5);
        assert_eq!(default_codex.weekly_threshold_percent, 2);

        // A partially migrated profile keeps its explicit values.
        let mut partial = legacy_settings();
        partial["autoPauseOnLowQuota"] = json!(true);
        partial["autoPauseWeeklyThresholdPercent"] = json!(7);
        let migrated = OverlaySettings::from_json_migrated(&partial).unwrap();
        let migrated_codex = migrated.preference(Provider::Codex);
        assert!(migrated_codex.protection_enabled);
        assert_eq!(migrated_codex.weekly_threshold_percent, 7);
        // The field the old profile did not carry still gets its default.
        assert_eq!(migrated_codex.five_hour_threshold_percent, 5);

        let mut settings = OverlaySettings::default();
        let pref = settings.preference_mut(Provider::Codex);
        pref.protection_enabled = true;
        pref.five_hour_threshold_percent = 9;
        pref.weekly_threshold_percent = 4;
        let wire = serde_json::to_value(&settings).unwrap();
        assert_eq!(wire.get("autoPauseOnLowQuota"), None);
        assert_eq!(
            wire.get("providerPreferences")
                .and_then(|p| p.get("codex"))
                .and_then(|c| c.get("protectionEnabled")),
            Some(&json!(true))
        );

        let restored: OverlaySettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        let restored_codex = restored.preference(Provider::Codex);
        assert!(restored_codex.protection_enabled);
        assert_eq!(restored_codex.five_hour_threshold_percent, 9);
        assert_eq!(restored_codex.weekly_threshold_percent, 4);
    }

    #[test]
    fn settings_geometry_round_trips_and_falls_back_when_corrupt() {
        let dir = std::env::temp_dir().join(format!(
            "codex-usage-overlay-geometry-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let manager = ConfigManager::with_runtime_dir(dir.clone());

        assert!(manager.load_settings_geometry().is_none());

        let geometry = SettingsWindowGeometry {
            x: 120.0,
            y: 80.0,
            width: 480.0,
            height: 660.0,
            scale_factor: Some(1.5),
        };
        manager.save_settings_geometry(&geometry);
        let loaded = manager
            .load_settings_geometry()
            .expect("saved geometry should load");
        assert_eq!(
            (loaded.x, loaded.y, loaded.width, loaded.height),
            (120.0, 80.0, 480.0, 660.0)
        );
        assert_eq!(loaded.scale_factor, Some(1.5));

        let path = manager.settings_geometry_path();
        fs::write(&path, "{ not valid json").unwrap();
        assert!(manager.load_settings_geometry().is_none());

        fs::write(&path, r#"{"x":10.0,"y":20.0,"width":0.0,"height":660.0}"#).unwrap();
        assert!(manager.load_settings_geometry().is_none());

        fs::write(&path, r#"{"x":10.0,"y":20.0,"width":480.0}"#).unwrap();
        assert!(manager.load_settings_geometry().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_geometry_without_scale_factor_still_loads() {
        let dir = std::env::temp_dir().join(format!(
            "codex-usage-overlay-geometry-legacy-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let manager = ConfigManager::with_runtime_dir(dir.clone());

        let path = manager.settings_geometry_path();
        fs::write(&path, r#"{"x":10.0,"y":20.0,"width":480.0,"height":660.0}"#).unwrap();
        let loaded = manager
            .load_settings_geometry()
            .expect("legacy geometry should load");
        assert_eq!(loaded.scale_factor, None);

        // An unusable scale factor is discarded instead of poisoning the record.
        fs::write(
            &path,
            r#"{"x":10.0,"y":20.0,"width":480.0,"height":660.0,"scale_factor":0.0}"#,
        )
        .unwrap();
        assert_eq!(manager.load_settings_geometry().unwrap().scale_factor, None);

        fs::write(
            &path,
            r#"{"x":10.0,"y":20.0,"width":480.0,"height":660.0,"scale_factor":-2.0}"#,
        )
        .unwrap();
        assert_eq!(manager.load_settings_geometry().unwrap().scale_factor, None);

        let _ = fs::remove_dir_all(&dir);
    }
}

/// Detects whether the current executable is running from an installed environment
/// (e.g. NSIS or MSI installer) vs standalone portable executable.
pub fn is_installed_environment() -> bool {
    current_package_kind() != PackageKind::Portable
}

fn current_package_kind() -> PackageKind {
    // Tauri marks the executable separately for each native bundle. Its
    // unmarked build is also used to produce our portable archive.
    use tauri::utils::{config::BundleType, platform::bundle_type};
    match bundle_type() {
        Some(BundleType::Nsis) => return PackageKind::Nsis,
        Some(BundleType::Msi) => return PackageKind::Msi,
        _ => {}
    }

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return PackageKind::Portable,
    };

    let exe_dir = match exe.parent() {
        Some(d) => d,
        None => return PackageKind::Portable,
    };

    // 1. NSIS installer creates uninstall.exe next to the main binary
    if exe_dir.join("uninstall.exe").exists() {
        return PackageKind::Nsis;
    }

    // 2. Recognize both current and legacy MSI default program folders.
    let exe_lower = exe.to_string_lossy().to_lowercase();
    let standard_program_folder = ["quotamaestro", "codex-usage-overlay"].iter().any(|name| {
        exe_lower.contains(&format!(r"\program files\{name}\"))
            || exe_lower.contains(&format!(r"\program files (x86)\{name}\"))
            || exe_lower.contains(&format!(r"\appdata\local\programs\{name}\"))
    });
    if standard_program_folder { PackageKind::Msi } else { PackageKind::Portable }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    Portable,
    Nsis,
    Msi,
}

/// The `latest.json` platform entry for a package of this build's own
/// architecture. An x64 build stays on x64 even under emulation on ARM64
/// Windows; moving to the native build is a fresh install.
pub fn updater_target_for(arch: &str, package: PackageKind) -> &'static str {
    match (arch, package) {
        ("aarch64", PackageKind::Portable) => "windows-aarch64-portable",
        ("aarch64", PackageKind::Nsis) => "windows-aarch64-nsis",
        ("aarch64", PackageKind::Msi) => "windows-aarch64-msi",
        (_, PackageKind::Portable) => "windows-x86_64-portable",
        (_, PackageKind::Nsis) => "windows-x86_64-nsis",
        (_, PackageKind::Msi) => "windows-x86_64-msi",
    }
}

pub fn updater_target() -> &'static str {
    updater_target_for(std::env::consts::ARCH, current_package_kind())
}

#[cfg(test)]
mod updater_target_tests {
    use super::*;

    #[test]
    fn each_architecture_updates_from_its_own_packages() {
        assert_eq!(updater_target_for("x86_64", PackageKind::Nsis), "windows-x86_64-nsis");
        assert_eq!(updater_target_for("x86_64", PackageKind::Msi), "windows-x86_64-msi");
        assert_eq!(updater_target_for("x86_64", PackageKind::Portable), "windows-x86_64-portable");
        assert_eq!(updater_target_for("aarch64", PackageKind::Nsis), "windows-aarch64-nsis");
        assert_eq!(updater_target_for("aarch64", PackageKind::Msi), "windows-aarch64-msi");
        assert_eq!(updater_target_for("aarch64", PackageKind::Portable), "windows-aarch64-portable");
        // This build's own architecture always has an entry.
        assert!(updater_target_for(std::env::consts::ARCH, PackageKind::Nsis).starts_with("windows-"));
    }
}

#[cfg(test)]
mod independent_preferences_tests {
    use super::*;
    #[test]
    fn v2_migration_preserves_explicit_values_and_inherits_only_missing_fields() {
        let mut settings = OverlaySettings::from_json_migrated(&serde_json::json!({
            "schemaVersion":2,"refreshIntervalSeconds":300,"weeklyResetNotification":false,
            "fiveHourSoundPath":"C:/alert.wav", "providerPreferences":{
                "codex":{"refreshIntervalSeconds":47,"fiveHourSoundPath":null},
                "claude":{"weeklyResetNotification":true}
            }
        })).unwrap();
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(settings.preference(Provider::Codex).refresh_interval_seconds,47);
        assert_eq!(settings.preference(Provider::Codex).five_hour_sound_path,None);
        assert!(!settings.preference(Provider::Codex).weekly_reset_notification);
        assert!(settings.preference(Provider::Claude).weekly_reset_notification);
        assert_eq!(settings.preference(Provider::Dsh).refresh_interval_seconds,300);
        let once=serde_json::to_value(&settings).unwrap();
        settings.migrate();
        assert_eq!(serde_json::to_value(&settings).unwrap(),once);
    }
    #[test]
    fn independent_settings_project_without_leaking_other_sources() {
        let mut s=OverlaySettings::default(); s.migrate();
        s.preference_mut(Provider::Claude).refresh_interval_seconds=120;
        s.preference_mut(Provider::Dsh).weekly_reset_notification=false;
        assert_eq!(s.preference(Provider::Claude).refresh_interval_seconds,120);
        assert_eq!(s.preference(Provider::Codex).refresh_interval_seconds,60);
        assert!(s.preference(Provider::Claude).weekly_reset_notification);
        assert!(!s.preference(Provider::Dsh).weekly_reset_notification);
        let mut restored:OverlaySettings=serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        restored.migrate();assert_eq!(restored.preference(Provider::Claude).refresh_interval_seconds,120);
    }
    #[test]
    fn v3_codex_algorithm_migrates_and_each_provider_keeps_its_own_choice() {
        let mut settings = OverlaySettings::from_json_migrated(&serde_json::json!({
            "schemaVersion": 3, "fiveHourBurnRateAlgorithm": "weighted",
            "providerPreferences": {"codex": {}, "claude": {}, "dsh": {}}
        })).unwrap();
        assert_eq!(settings.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(settings.preference(Provider::Codex).five_hour_burn_rate_algorithm, FiveHourBurnRateAlgorithm::Weighted);
        assert_eq!(settings.preference(Provider::Claude).five_hour_burn_rate_algorithm, FiveHourBurnRateAlgorithm::Legacy);
        settings.preference_mut(Provider::Claude).five_hour_burn_rate_algorithm = FiveHourBurnRateAlgorithm::Personalized;
        settings.preference_mut(Provider::Dsh).five_hour_burn_rate_algorithm = FiveHourBurnRateAlgorithm::Weighted;
        let restored: OverlaySettings = serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(restored.preference(Provider::Codex).five_hour_burn_rate_algorithm, FiveHourBurnRateAlgorithm::Weighted);
        assert_eq!(restored.preference(Provider::Claude).five_hour_burn_rate_algorithm, FiveHourBurnRateAlgorithm::Personalized);
        assert_eq!(restored.preference(Provider::Dsh).five_hour_burn_rate_algorithm, FiveHourBurnRateAlgorithm::Weighted);
    }
    #[test]
    fn dsh_estimator_history_follows_account_across_transport_changes() {
        let root = ConfigManager::with_runtime_dir(std::env::temp_dir().join(format!("overlay-estimator-path-{}", std::process::id())));
        let mut settings = OverlaySettings::default();
        settings.provider = Provider::Dsh;
        settings.dsh_instance_id = "instance-a".into();
        settings.dsh_account_id = "account-a".into();
        settings.dsh_base_url = "http://127.0.0.1:8000".into();
        let first = root.for_provider(Provider::Dsh, &settings);
        settings.dsh_base_url = "http://127.0.0.1:9000".into();
        let reconnected = root.for_provider(Provider::Dsh, &settings);
        assert_eq!(first.burn_rate_state_path(), reconnected.burn_rate_state_path());
        settings.dsh_account_id = "account-b".into();
        assert_ne!(first.burn_rate_state_path(), root.for_provider(Provider::Dsh, &settings).burn_rate_state_path());
    }
    #[test]
    fn default_pause_messages_follow_the_language_setting_not_the_os_locale() {
        for (language, expected) in [("zh-CN", "\u{6682}\u{505C}"), ("en-US", "Pause")] {
            let mut s = OverlaySettings { language: language.into(), ..Default::default() };
            s.migrate();
            assert_eq!(s.auto_pause_five_hour_message, expected);
            assert_eq!(s.auto_pause_weekly_message, expected);
        }
        assert_eq!(crate::pause_message::effective_message("", "zh-CN"), "\u{6682}\u{505C}");
        assert_eq!(crate::pause_message::effective_message("Custom", "zh-CN"), "Custom");
    }
    #[test]
    fn future_schema_is_never_downgraded() {
        let dir = std::env::temp_dir().join(format!("overlay-future-schema-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let manager = ConfigManager::with_runtime_dir(dir.clone());
        fs::write(manager.settings_path(), r#"{"schemaVersion":99}"#).unwrap();
        assert!(manager.load_settings_checked().is_err());
        assert!(manager.save_settings_checked(&OverlaySettings::default()).is_err());
        assert_eq!(fs::read_to_string(manager.settings_path()).unwrap(), r#"{"schemaVersion":99}"#);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_existing_settings_are_never_replaced_by_defaults() {
        let dir = std::env::temp_dir().join(format!("quota-settings-recovery-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let manager = ConfigManager::with_runtime_dir(dir.clone());
        let initial = manager.load_settings_checked().unwrap();
        let interrupted = manager.settings_path().with_extension("json.tmp");
        fs::write(&interrupted, b"prior interrupted save").unwrap();
        assert!(manager.save_settings_checked(&initial).is_err());
        assert_eq!(fs::read(&interrupted).unwrap(), b"prior interrupted save");
        fs::remove_file(interrupted).unwrap();
        manager.save_settings_checked(&initial).unwrap();
        assert!(manager.load_settings_checked().is_ok());
        let pending = dir.join(format!(".settings-{}.tmp", uuid::Uuid::new_v4()));
        fs::write(&pending, b"pending settings").unwrap();
        assert!(manager.load_settings_checked().is_err());
        assert!(manager.save_settings_checked(&initial).is_err());
        assert_eq!(fs::read(&pending).unwrap(), b"pending settings");
        fs::remove_file(pending).unwrap();

        for invalid in [
            b"{broken".as_slice(),
            b"null".as_slice(),
            b"[]".as_slice(),
            b"{\"schemaVersion\":\"5\"}".as_slice(),
            b"{\"schemaVersion\":99}".as_slice(),
            b"{\"schemaVersion\":5,\"scalePercent\":{}}".as_slice(),
        ] {
            fs::write(manager.settings_path(), invalid).unwrap();
            assert!(manager.load_settings_checked().is_err());
            assert!(manager.save_settings_checked(&initial).is_err());
            assert_eq!(fs::read(manager.settings_path()).unwrap(), invalid);
            assert!(!manager.settings_path().with_extension("json.tmp").exists());
        }
        fs::write(manager.settings_path(), r#"{"schemaVersion":2,"scalePercent":150}"#).unwrap();
        let old = manager.load_settings_checked().unwrap();
        assert_eq!(old.scale_percent, 150);
        manager.save_settings_checked(&old).unwrap();
        assert_eq!(manager.load_settings_checked().unwrap().scale_percent, 150);
        fs::remove_file(manager.settings_path()).unwrap();
        fs::create_dir(manager.settings_path()).unwrap();
        assert!(manager.load_settings_checked().is_err());
        assert!(manager.save_settings_checked(&initial).is_err());
        fs::remove_dir(manager.settings_path()).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn redirected_settings_are_neither_loaded_nor_replaced() {
        let dir = std::env::temp_dir().join(format!("quota-settings-link-{}", uuid::Uuid::new_v4()));
        let manager = ConfigManager::with_runtime_dir(dir.clone());
        let source = dir.join("external.json");
        let content = br#"{"scalePercent":150}"#;
        fs::write(&source, content).unwrap();
        let settings = manager.settings_path();
        match std::os::windows::fs::symlink_file(&source, &settings) {
            Ok(()) => {
                assert!(manager.load_settings_checked().is_err());
                assert!(manager.save_settings_checked(&OverlaySettings::default()).is_err());
                assert_eq!(fs::read(&source).unwrap(), content);
                fs::remove_file(&source).unwrap();
                assert!(manager.load_settings_checked().is_err());
                assert!(manager.save_settings_checked(&OverlaySettings::default()).is_err());
                assert_eq!(fs::read_link(&settings).unwrap(), source);
                fs::remove_file(&settings).unwrap();
            }
            Err(error) if error.raw_os_error() == Some(1314) => {
                fs::remove_file(source).unwrap();
            }
            Err(error) => panic!("could not create settings fixture: {error}"),
        }
        fs::remove_dir(dir).unwrap();
    }
}

#[cfg(test)]
mod partial_migration_repair_tests {
    use super::*;
    #[test]
    fn wrong_typed_nested_values_fall_back_without_resetting_the_file() {
        let settings = OverlaySettings::from_json_migrated(&serde_json::json!({
            "schemaVersion": 5, "provider": "claude", "scalePercent": 150,
            "providerPreferences": {
                "claude": {"fiveHourSoundMode": null, "monitorEnabled": "yes", "weeklyThresholdPercent": -3,
                    "fiveHourSoundPath": 7, "protectionEnabled": true, "refreshIntervalSeconds": 120},
                "dsh": "broken"
            }
        })).unwrap();
        assert_eq!(settings.provider, Provider::Claude);
        assert_eq!(settings.scale_percent, 150);
        let claude = settings.preference(Provider::Claude);
        assert!(claude.monitor_enabled && claude.protection_enabled);
        assert_eq!(claude.five_hour_sound_mode, SoundMode::Windows);
        assert_eq!(claude.weekly_threshold_percent, 2);
        assert_eq!(claude.five_hour_sound_path, None);
        assert_eq!(claude.refresh_interval_seconds, 120);
        assert_eq!(settings.preference(Provider::Dsh), ProviderPreference::default_for(Provider::Dsh));
        let unusable = OverlaySettings::from_json_migrated(&serde_json::json!({"providerPreferences": 3})).unwrap();
        assert_eq!(unusable.preference(Provider::Codex), ProviderPreference::default_for(Provider::Codex));
    }
    #[test]
    fn early_schemas_keep_an_explicit_nested_protection_switch() {
        for schema in [0, 1, 2, 3] {
            let settings = OverlaySettings::from_json_migrated(&serde_json::json!({
                "schemaVersion": schema, "provider": "codex", "autoPauseOnLowQuota": true,
                "providerPreferences": {"claude": {"protectionEnabled": true}, "codex": {"protectionEnabled": false}, "dsh": {}}
            })).unwrap();
            assert!(settings.preference(Provider::Claude).protection_enabled, "schema {schema}");
            assert!(!settings.preference(Provider::Codex).protection_enabled, "schema {schema}");
            assert!(!settings.preference(Provider::Dsh).protection_enabled, "schema {schema}");
        }
    }
    #[test]
    fn earlier_partial_migrations_keep_nested_values_and_recover_bad_modes() {
        for schema in [0,1,2] {
            let settings=OverlaySettings::from_json_migrated(&serde_json::json!({
                "schemaVersion":schema,"fiveHourSoundMode":"custom","fiveHourSoundPath":"C:/sound.wav",
                "providerPreferences":{"claude":{"monitorEnabled":false,"weeklyThresholdPercent":8,"refreshIntervalSeconds":47,"fiveHourSoundMode":"bad","fiveHourSoundPath":null}}
            })).unwrap();
            let p=settings.preference(Provider::Claude);
            assert!(!p.monitor_enabled); assert_eq!(p.weekly_threshold_percent,8);
            assert_eq!(p.refresh_interval_seconds,47); assert_eq!(p.five_hour_sound_mode,SoundMode::Custom);
            assert_eq!(p.five_hour_sound_path,None);
        }
    }
}

#[cfg(test)]
mod carousel_settings_tests {
    use super::*;
    #[test]
    fn carousel_recovers_only_invalid_fields_and_preserves_every_integer_interval() {
        let s:OverlaySettings=serde_json::from_value(serde_json::json!({"quotaCarouselEnabled":"yes","quotaCarouselIntervalSeconds":2,"providerPreferences":{"claude":{"carouselIncluded":false,"refreshIntervalSeconds":47}}})).unwrap();
        assert!(!s.quota_carousel_enabled);assert_eq!(s.quota_carousel_interval_seconds,8);assert!(!s.preference(Provider::Claude).carousel_included);assert_eq!(s.preference(Provider::Claude).refresh_interval_seconds,47);
        for interval in 3..=30 {let s:OverlaySettings=serde_json::from_value(serde_json::json!({"quotaCarouselIntervalSeconds":interval})).unwrap();assert_eq!(s.quota_carousel_interval_seconds,interval);}
        for invalid in [serde_json::json!(3.5),serde_json::json!(31),serde_json::json!("8"),serde_json::Value::Null]{let s:OverlaySettings=serde_json::from_value(serde_json::json!({"quotaCarouselIntervalSeconds":invalid})).unwrap();assert_eq!(s.quota_carousel_interval_seconds,8);}
    }
}
