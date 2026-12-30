//! The previous statusline is executable user configuration. Never borrow it
//! from another CLAUDE_CONFIG_DIR, even when upgrading an old installation.

use super::{BridgeConfig, BRIDGE_FILE};
use crate::write_json_atomic;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub const BACKUP_SUFFIX: &str = "codex-overlay.bak";

pub fn settings_path() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))
        .map(|dir| dir.join("settings.json"))
}

pub struct BridgeProfile {
    settings_dir: String,
    file: PathBuf,
    legacy: PathBuf,
    backup: PathBuf,
}

fn read(path: &Path) -> Result<Option<Value>, String> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some)
            .map_err(|_| format!("Invalid Claude statusline record. Check {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

impl BridgeProfile {
    pub fn new(settings_path: &Path, runtime: &Path) -> Result<Self, String> {
        let dir = settings_path.parent().ok_or("Missing Claude settings directory")?;
        let settings_dir = fs::canonicalize(dir).map_err(|e| e.to_string())?
            .into_os_string().into_string().map_err(|_| "Invalid Claude directory name")?;
        // Stable FNV-1a for a short filename only. Always compare the full
        // canonical path in the record before reading, replacing or removing.
        let key = settings_dir.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        Ok(Self {
            settings_dir,
            file: runtime.join(format!("claude-bridge-{key:016x}.json")),
            legacy: runtime.join(BRIDGE_FILE),
            backup: settings_path.with_extension(format!("json.{BACKUP_SUFFIX}")),
        })
    }

    fn scoped(&self) -> Result<Option<BridgeConfig>, String> {
        let Some(record) = read(&self.file)? else { return Ok(None) };
        if record["settingsDir"] != self.settings_dir || record.get("chainedStatusLine").is_none() {
            return Err(format!("Check Claude statusline ownership in {}", self.file.display()));
        }
        let chained_status_line = match &record["chainedStatusLine"] {
            Value::Null => None,
            line if line.is_object() => Some(line.clone()),
            _ => return Err(format!("Invalid Claude statusline in {}", self.file.display())),
        };
        Ok(Some(BridgeConfig { chained_status_line }))
    }

    /// An unscoped legacy record can be chained only when corroborated by
    /// this directory's pre-connection backup. Old installs with no previous
    /// statusline wrote no record at all.
    pub fn load(&self) -> Result<BridgeConfig, String> {
        if let Some(config) = self.scoped()? {
            return Ok(config);
        }
        let legacy = read(&self.legacy)?;
        let original = read(&self.backup)?;
        let previous = original.as_ref().and_then(|doc| doc.get("statusLine"));
        match (legacy, previous) {
            (None, None | Some(Value::Null)) => Ok(BridgeConfig::default()),
            (Some(record), Some(line)) if line.is_object() && record.get("chainedStatusLine") == Some(line) => {
                Ok(BridgeConfig { chained_status_line: Some(line.clone()) })
            }
            _ => Err(format!("Cannot verify the original Claude statusline. Check {} against {}",
                self.legacy.display(), self.backup.display())),
        }
    }

    pub fn save(&self, config: &BridgeConfig) -> Result<(), String> {
        self.scoped()?;
        if config.chained_status_line.as_ref().is_some_and(|line| !line.is_object() && !line.is_null()) {
            return Err("Invalid Claude statusLine. Check settings.json before connecting".into());
        }
        write_json_atomic(&self.file, &json!({
            "settingsDir": self.settings_dir,
            "chainedStatusLine": config.chained_status_line,
        })).map_err(|e| e.to_string())
    }

    pub fn remove(&self) -> Result<(), String> {
        if self.scoped()?.is_some() {
            fs::remove_file(&self.file).map_err(|e| e.to_string())?;
        }
        // A legacy record may still be in use by another profile.
        Ok(())
    }
}
