//! Connects the `claude-usage-bridge` helper to Claude Code and mirrors the
//! guard preferences it reads.
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

use super::shared::{self, BridgeConfig, GuardConfig, GuardState};
use crate::config::OverlaySettings;

pub use shared::BRIDGE_EXE;
use shared::profile::{BridgeProfile, BACKUP_SUFFIX};
pub use shared::profile::settings_path as claude_settings_path;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeConnectionStatus {
    pub status_line: bool,
    pub hooks: bool,
    pub bridge_available: bool,
    pub settings_path: Option<String>,
    pub snapshot_captured_at: Option<i64>,
    pub claude_version: Option<String>,
    pub cache_observations: Vec<shared::cache::CacheView>,
    pub blocked_count: u64,
    pub last_blocked_at: Option<i64>,
    pub error: Option<String>,
    /// The last failed Claude read while Claude is the active provider.
    pub read_failure: Option<crate::codex::reader::FailureKind>,
    pub read_http_status: Option<u16>,
    /// Claude Code's terminal login needs the person (live reading only).
    pub sign_in: Option<super::live::SignInAlert>,
}

/// The helper ships next to the overlay executable, in the installed and the
/// portable layout alike.
pub fn bridge_path() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|dir| dir.join(BRIDGE_EXE))
}

use agent_bridge::{backup_once, read_json_doc};

fn read_settings(path: &Path) -> Result<Value, String> {
    read_json_doc(path, "Claude Code settings")
}

pub fn status(settings_path: Option<&Path>, runtime_dir: &Path, bridge: Option<&Path>) -> ClaudeConnectionStatus {
    let (connection, error) = match settings_path.map(read_settings) {
        Some(Ok(settings)) => (shared::connection(&settings), None),
        Some(Err(error)) => (Default::default(), Some(error)),
        None => (Default::default(), Some("Could not locate the Claude Code settings folder".into())),
    };
    let error = error.or_else(|| {
        let path = settings_path.filter(|_| connection.status_line)?;
        BridgeProfile::new(path, runtime_dir).and_then(|profile| profile.load()).err()
    });
    let snapshot = shared::read_snapshot(runtime_dir)
        .filter(|s| s.matches_account(shared::account_identity().as_deref()));
    let guard: GuardState = agent_bridge::read_json(&runtime_dir.join(shared::GUARD_STATE_FILE)).unwrap_or_default();
    ClaudeConnectionStatus {
        status_line: connection.status_line,
        hooks: connection.hooks,
        bridge_available: bridge.is_some_and(Path::is_file),
        settings_path: settings_path.map(|p| p.display().to_string()),
        snapshot_captured_at: snapshot.as_ref().map(|s| s.captured_at),
        claude_version: snapshot.and_then(|s| s.claude_version),
        cache_observations: Vec::new(),
        blocked_count: guard.blocked_count,
        last_blocked_at: guard.last_blocked_at,
        error,
        read_failure: None,
        sign_in: None,
        read_http_status: None,
    }
}

/// Registers the helper as statusline and guard hooks. The user's previous
/// statusline is kept in the helper's config and keeps rendering through it,
/// and the original settings file is backed up once before the first change.
pub fn connect(settings_path: &Path, runtime_dir: &Path, bridge: &Path) -> Result<(), String> {
    if !bridge.is_file() {
        return Err(format!("{BRIDGE_EXE} is missing next to the overlay executable"));
    }
    let mut settings = read_settings(settings_path)?;
    let connected = shared::connection(&settings).status_line;
    let previous = shared::connect(&mut settings, bridge)?;
    if let Some(dir) = settings_path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let profile = BridgeProfile::new(settings_path, runtime_dir)?;
    let config = if connected {
        profile.load()?
    } else {
        backup_once(settings_path, BACKUP_SUFFIX)?;
        BridgeConfig { chained_status_line: previous }
    };
    profile.save(&config)?;
    shared::write_json_atomic(settings_path, &settings).map_err(|error| format!("Could not write {}: {error}", settings_path.display()))
}

/// Removes the helper's statusline and hooks and restores the statusline it
/// replaced. Everything else in the file stays as it is.
pub fn disconnect(settings_path: &Path, runtime_dir: &Path) -> Result<(), String> {
    let mut settings = read_settings(settings_path)?;
    if settings.is_null() {
        return Ok(());
    }
    let profile = BridgeProfile::new(settings_path, runtime_dir)?;
    let previous = if shared::connection(&settings).status_line {
        profile.load()?.chained_status_line
    } else {
        None
    };
    shared::disconnect(&mut settings, previous);
    shared::write_json_atomic(settings_path, &settings).map_err(|error| format!("Could not write {}: {error}", settings_path.display()))?;
    profile.remove()
}

/// Mirrors the Claude guard switch and thresholds for the hook.
pub fn write_guard_config(runtime_dir: &Path, settings: &OverlaySettings) -> Result<(), String> {
    let claude = settings.preference(crate::config::Provider::Claude);
    let config = GuardConfig {
        observe_cache: settings.claude_cache_observation,
        enabled: claude.monitor_enabled && claude.protection_enabled,
        five_hour_threshold_percent: claude.five_hour_threshold_percent,
        weekly_threshold_percent: claude.weekly_threshold_percent,
        locale: crate::commands::resolve_locale(&settings.language).to_string(),
    };
    agent_bridge::write_json_if_changed(&runtime_dir.join(shared::GUARD_FILE), &config)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dirs(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("claude-install-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let claude = root.join(".claude");
        let runtime = root.join("runtime");
        fs::create_dir_all(&claude).unwrap();
        fs::create_dir_all(&runtime).unwrap();
        let bridge = root.join(BRIDGE_EXE);
        fs::write(&bridge, b"").unwrap();
        (claude.join("settings.json"), runtime, bridge)
    }

    #[test]
    fn connect_backs_up_chains_the_statusline_and_disconnect_restores_it() {
        let (settings_path, runtime, bridge) = dirs("roundtrip");
        let original = json!({
            "permissions": { "allow": ["Bash(npm test)"] },
            "statusLine": { "type": "command", "command": "bash ~/.claude/line.sh" }
        });
        fs::write(&settings_path, serde_json::to_string_pretty(&original).unwrap()).unwrap();

        connect(&settings_path, &runtime, &bridge).unwrap();
        let current = status(Some(&settings_path), &runtime, Some(&bridge));
        assert!(current.status_line && current.hooks && current.bridge_available && current.error.is_none());
        assert_eq!(BridgeProfile::new(&settings_path, &runtime).unwrap().load().unwrap().chained_command(), Some("bash ~/.claude/line.sh"));
        let backup = settings_path.with_extension("json.codex-overlay.bak");
        assert_eq!(serde_json::from_str::<Value>(&fs::read_to_string(&backup).unwrap()).unwrap(), original);

        // A second connect keeps the chained statusline instead of chaining the helper.
        connect(&settings_path, &runtime, &bridge).unwrap();
        assert_eq!(BridgeProfile::new(&settings_path, &runtime).unwrap().load().unwrap().chained_command(), Some("bash ~/.claude/line.sh"));

        disconnect(&settings_path, &runtime).unwrap();
        let restored: Value = serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(restored, original);
        // Key order of the user's file survives the round trip.
        assert!(fs::read_to_string(&settings_path).unwrap().find("permissions") < fs::read_to_string(&settings_path).unwrap().find("statusLine"));
        assert_eq!(fs::read_dir(&runtime).unwrap().count(), 0);
        let _ = fs::remove_dir_all(settings_path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn independent_profiles_chain_their_own_command_and_restore_in_reverse_order() {
        let (first, runtime, bridge) = dirs("profiles");
        let second = first.parent().unwrap().join("alt").join("settings.json");
        let settings = |command| json!({"statusLine":{"type":"command","command":command},"other":1});
        let cases = [(&first, "echo first"), (&second, "echo second")];
        for (path, command) in cases {
            shared::write_json_atomic(path, &settings(command)).unwrap();
            connect(path, &runtime, &bridge).unwrap();
        }
        for (path, command) in cases {
            let alias = path.parent().unwrap().join(".").join("settings.json");
            connect(&alias, &runtime, &bridge).unwrap();
            let profile = BridgeProfile::new(path, &runtime).unwrap();
            assert_eq!(profile.load().unwrap().chained_command(), Some(command));
            assert_eq!(read_settings(&path.with_extension("json.codex-overlay.bak")).unwrap(), settings(command));
        }
        for (path, command) in cases.into_iter().rev() {
            disconnect(path, &runtime).unwrap();
            assert_eq!(read_settings(path).unwrap(), settings(command));
        }
        assert_eq!(fs::read_dir(&runtime).unwrap().count(), 0);
        fs::remove_dir_all(runtime.parent().unwrap()).unwrap();
    }

    #[test]
    fn damaged_or_unverified_statusline_records_do_not_remove_the_registered_helper() {
        let (path, runtime, bridge) = dirs("legacy");
        let original = json!({"statusLine":{"type":"command","command":"echo here"}});
        shared::write_json_atomic(&path, &original).unwrap();
        connect(&path, &runtime, &bridge).unwrap();
        let connected = fs::read(&path).unwrap();
        let record = fs::read_dir(&runtime).unwrap().next().unwrap().unwrap().path();
        for invalid in ["{", "{}", r#"{"settingsDir":"wrong","chainedStatusLine":null}"#] {
            fs::write(&record, invalid).unwrap();
            assert!(disconnect(&path, &runtime).is_err());
            assert!(connect(&path, &runtime, &bridge).is_err());
            assert_eq!(fs::read(&path).unwrap(), connected);
            assert_eq!(fs::read_to_string(&record).unwrap(), invalid);
        }
        fs::remove_file(&record).unwrap();
        let legacy = runtime.join(shared::BRIDGE_FILE);
        shared::write_json_atomic(&legacy, &json!({"chainedStatusLine":{"command":"echo elsewhere"}})).unwrap();
        assert!(status(Some(&path), &runtime, Some(&bridge)).error.is_some());
        assert!(disconnect(&path, &runtime).is_err());
        assert_eq!(fs::read(&path).unwrap(), connected);

        shared::write_json_atomic(&legacy, &json!({"chainedStatusLine":original["statusLine"]})).unwrap();
        connect(&path, &runtime, &bridge).unwrap();
        assert!(record.is_file());
        fs::remove_file(&legacy).unwrap();
        disconnect(&path, &runtime).unwrap();
        assert_eq!(read_settings(&path).unwrap(), original);
        fs::remove_dir_all(runtime.parent().unwrap()).unwrap();
    }

    #[test]
    fn invalid_settings_or_a_missing_helper_are_never_overwritten() {
        let (settings_path, runtime, bridge) = dirs("invalid");
        fs::write(&settings_path, "{ not json").unwrap();
        assert!(connect(&settings_path, &runtime, &bridge).unwrap_err().contains("not valid JSON"));
        assert_eq!(fs::read_to_string(&settings_path).unwrap(), "{ not json");
        assert!(status(Some(&settings_path), &runtime, Some(&bridge)).error.is_some());

        fs::remove_file(&settings_path).unwrap();
        assert!(connect(&settings_path, &runtime, &runtime.join("missing.exe")).is_err());
        assert!(!settings_path.exists());
        // Without a previous file there is nothing to back up, and disconnecting
        // a missing file changes nothing.
        connect(&settings_path, &runtime, &bridge).unwrap();
        assert!(!settings_path.with_extension("json.codex-overlay.bak").exists());
        disconnect(&settings_path, &runtime).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&fs::read_to_string(&settings_path).unwrap()).unwrap(), json!({}));
        let _ = fs::remove_dir_all(settings_path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn the_guard_is_only_armed_for_the_claude_provider() {
        let (_, runtime, _) = dirs("guard");
        let mut settings = OverlaySettings { language: "zh-CN".into(), ..Default::default() };
        settings.preference_mut(crate::config::Provider::Codex).protection_enabled = true;
        write_guard_config(&runtime, &settings).unwrap();
        let read = || serde_json::from_str::<GuardConfig>(&fs::read_to_string(runtime.join(shared::GUARD_FILE)).unwrap()).unwrap();
        assert!(!read().enabled);
        settings.preference_mut(crate::config::Provider::Claude).protection_enabled = true;
        write_guard_config(&runtime, &settings).unwrap();
        assert_eq!(read(), GuardConfig { observe_cache: false, enabled: true, five_hour_threshold_percent: 5, weekly_threshold_percent: 2, locale: "zh-CN".into() });
        settings.preference_mut(crate::config::Provider::Claude).monitor_enabled = false;
        settings.claude_cache_observation = true;
        write_guard_config(&runtime, &settings).unwrap();
        assert!(!read().enabled);
        assert!(read().observe_cache);
        let _ = fs::remove_dir_all(runtime.parent().unwrap());
    }
}
