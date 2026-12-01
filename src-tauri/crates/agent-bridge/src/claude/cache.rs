//! Read-only observations from Claude Code's main conversation statusline.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs, io, path::Path};

use super::valid_uuid;
use crate::{read_json, write_json_atomic, write_json_atomic_guarded, LegacyWriteGuard};

const DIRECTORY: &str = "claude-cache-observations";
const RECENT_SECS: i64 = 2 * 60 * 60;
const RETAIN_SECS: u64 = 24 * 60 * 60;
const DISPLAY_LIMIT: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheTtl {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
}

impl CacheTtl {
    fn seconds(self) -> i64 {
        match self {
            Self::FiveMinutes => 300,
            Self::OneHour => 3600,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CacheState {
    Unknown,
    Cold,
    Warm,
    Expired,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheObservation {
    session_id: String,
    account_id: Option<String>,
    captured_at: i64,
    state: CacheState,
    ttl: Option<CacheTtl>,
    expires_at: Option<i64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheView {
    session_id: String,
    captured_at: i64,
    state: CacheState,
    ttl: Option<CacheTtl>,
    expires_at: Option<i64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

fn parse(input: &Value, account_id: Option<String>, now: i64) -> Option<CacheObservation> {
    let session_id = input["session_id"].as_str().filter(|id| valid_uuid(id))?;
    let cache = &input["prompt_cache"];
    let ttl = match cache["ttl"].as_str() {
        Some("5m") => Some(CacheTtl::FiveMinutes),
        Some("1h") => Some(CacheTtl::OneHour),
        _ => None,
    };
    // Claude Code reports whole Unix seconds for this field.
    let expires_at = cache["expires_at"].as_i64().filter(|expires| {
        *expires > 0 && ttl.is_some_and(|ttl| *expires <= now.saturating_add(ttl.seconds()))
    });
    let state = match (cache["caching_observed"].as_bool(), cache["warm"].as_bool()) {
        (Some(true), Some(true)) if expires_at.is_some() => CacheState::Warm,
        (Some(true), Some(false)) if expires_at.is_some_and(|expires| expires <= now) => {
            CacheState::Expired
        }
        (Some(true), Some(false)) => CacheState::Cold,
        _ => CacheState::Unknown,
    };
    let (ttl, expires_at) = if matches!(state, CacheState::Warm | CacheState::Expired) {
        (ttl, expires_at)
    } else {
        (None, None)
    };
    let usage = &input["context_window"]["current_usage"];
    Some(CacheObservation {
        session_id: session_id.to_ascii_lowercase(),
        account_id,
        captured_at: now,
        state,
        ttl,
        expires_at,
        cache_read_tokens: usage["cache_read_input_tokens"].as_u64(),
        cache_write_tokens: usage["cache_creation_input_tokens"].as_u64(),
    })
}

fn observation_file(entry: &fs::DirEntry) -> Option<String> {
    let name = entry.file_name().into_string().ok()?;
    let id = name.strip_suffix(".json")?.to_owned();
    (valid_uuid(&id) && entry.file_type().ok()?.is_file()).then_some(id)
}

pub fn record(
    runtime: &Path,
    input: &Value,
    account_id: Option<String>,
    now: i64,
) -> io::Result<()> {
    record_inner(runtime, input, account_id, now, None)
}

pub fn record_guarded(
    runtime: &Path,
    input: &Value,
    account_id: Option<String>,
    now: i64,
    guard: &LegacyWriteGuard,
) -> io::Result<()> {
    record_inner(runtime, input, account_id, now, Some(guard))
}

fn record_inner(
    runtime: &Path,
    input: &Value,
    account_id: Option<String>,
    now: i64,
    guard: Option<&LegacyWriteGuard>,
) -> io::Result<()> {
    let Some(sample) = parse(input, account_id, now) else {
        return Ok(());
    };
    let directory = runtime.join(DIRECTORY);
    let path = directory.join(format!("{}.json", sample.session_id));
    if let Some(guard) = guard {
        write_json_atomic_guarded(&path, &sample, guard)?;
    } else {
        write_json_atomic(&path, &sample)?;
    }
    retire_old_observations(&directory, guard)
}

fn retire_old_observations(directory: &Path, guard: Option<&LegacyWriteGuard>) -> io::Result<()> {
    // Retire old session files without touching any other bridge data.
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            if observation_file(&entry).is_some()
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|at| at.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > RETAIN_SECS)
            {
                if let Some(guard) = guard { guard.check_write()?; }
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}

pub fn recent(runtime: &Path, account_id: Option<&str>, now: i64) -> Vec<CacheView> {
    let Ok(entries) = fs::read_dir(runtime.join(DIRECTORY)) else {
        return Vec::new();
    };
    let mut observations: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let id = observation_file(&entry)?;
            if entry.metadata().ok()?.len() > 4096 {
                return None;
            }
            let sample: CacheObservation = read_json(&entry.path())?;
            if sample.session_id != id
                || sample.account_id.as_deref() != account_id
                || !(0..=RECENT_SECS).contains(&now.saturating_sub(sample.captured_at))
            {
                return None;
            }
            let state = if sample.state == CacheState::Warm {
                match (sample.ttl, sample.expires_at) {
                    (Some(ttl), Some(expires_at))
                        if expires_at > 0
                            && expires_at <= sample.captured_at.saturating_add(ttl.seconds()) =>
                    {
                        if expires_at > now {
                            CacheState::Warm
                        } else {
                            CacheState::Expired
                        }
                    }
                    _ => CacheState::Unknown,
                }
            } else {
                sample.state
            };
            Some(CacheView {
                session_id: sample.session_id,
                captured_at: sample.captured_at,
                state,
                ttl: sample.ttl,
                expires_at: sample.expires_at,
                cache_read_tokens: sample.cache_read_tokens,
                cache_write_tokens: sample.cache_write_tokens,
            })
        })
        .collect();
    observations.sort_unstable_by(|a, b| {
        b.captured_at
            .cmp(&a.captured_at)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    observations.truncate(DISPLAY_LIMIT);
    observations
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "00000000-0000-4000-8000-000000000001";
    const B: &str = "00000000-0000-4000-8000-000000000002";
    const NOW: i64 = 1_800_000_000;

    fn fixture(session: &str, ttl: &str, expires_at: i64) -> Value {
        json!({
            "session_id": session,
            "session_name": "Two sessions with the same name",
            "transcript_path": "unneeded path",
            "prompt_cache": {
                "warm": true, "caching_observed": true, "ttl": ttl, "expires_at": expires_at
            },
            "context_window": {
                "current_usage": { "cache_read_input_tokens": 2000, "cache_creation_input_tokens": 0 }
            }
        })
    }

    #[test]
    fn parses_old_missing_and_untrustworthy_cache_fields() {
        let mut input = fixture(A, "1h", NOW + 100);
        assert_eq!(parse(&input, None, NOW).unwrap().state, CacheState::Warm);
        input["prompt_cache"]["expires_at"] = Value::Null;
        assert_eq!(parse(&input, None, NOW).unwrap().state, CacheState::Unknown);
        input["prompt_cache"]["warm"] = json!(false);
        assert_eq!(parse(&input, None, NOW).unwrap().state, CacheState::Cold);
        input["prompt_cache"]["expires_at"] = json!(NOW - 1);
        let expired = parse(&input, None, NOW).unwrap();
        assert_eq!(expired.state, CacheState::Expired);
        assert_eq!(expired.expires_at, Some(NOW - 1));
        input["prompt_cache"]["caching_observed"] = json!(false);
        assert_eq!(parse(&input, None, NOW).unwrap().state, CacheState::Unknown);
        let old = json!({"session_id": A, "version": "2.1.152"});
        assert_eq!(parse(&old, None, NOW).unwrap().state, CacheState::Unknown);
        assert!(parse(&input, None, NOW).unwrap().cache_write_tokens == Some(0));
        assert!(parse(&old, None, NOW).unwrap().cache_write_tokens.is_none());
        assert!(parse(&json!({"session_id": "../invalid"}), None, NOW).is_none());
        assert_eq!(
            parse(&fixture(A, "5m", NOW + 3600), None, NOW)
                .unwrap()
                .state,
            CacheState::Unknown
        );
    }

    #[test]
    fn replays_separate_sessions_through_expiry_disappearance_and_account_switch() {
        let runtime = std::env::temp_dir().join(format!("claude-cache-replay-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&runtime).unwrap();
        record(
            &runtime,
            &fixture(A, "5m", NOW + 300),
            Some("first".into()),
            NOW,
        )
        .unwrap();
        record(
            &runtime,
            &fixture(B, "1h", NOW + 3600),
            Some("first".into()),
            NOW,
        )
        .unwrap();
        let first = recent(&runtime, Some("first"), NOW + 301);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].session_id, A);
        assert_eq!(first[0].state, CacheState::Expired);
        assert_eq!(first[1].session_id, B);
        assert_eq!(first[1].state, CacheState::Warm);
        assert_eq!(first[1].cache_read_tokens, Some(2000));
        assert!(recent(&runtime, Some("second"), NOW + 301).is_empty());
        let no_cache =
            json!({"session_id": B, "prompt_cache": {"caching_observed": true, "warm": false}});
        record(&runtime, &no_cache, Some("second".into()), NOW + 302).unwrap();
        let second = recent(&runtime, Some("second"), NOW + 302);
        assert_eq!(second[0].state, CacheState::Cold);
        assert_eq!(second[0].expires_at, None);
        assert_eq!(recent(&runtime, Some("first"), NOW + 302).len(), 1);
        assert!(recent(&runtime, Some("second"), NOW + 302 + RECENT_SECS + 1).is_empty());
        let raw = fs::read_to_string(runtime.join(DIRECTORY).join(format!("{A}.json"))).unwrap();
        assert!(!raw.contains("Two sessions") && !raw.contains("unneeded path"));
        fs::remove_file(runtime.join(DIRECTORY).join(format!("{A}.json"))).unwrap();
        fs::remove_file(runtime.join(DIRECTORY).join(format!("{B}.json"))).unwrap();
        fs::remove_dir(runtime.join(DIRECTORY)).unwrap();
        fs::remove_dir(runtime).unwrap();
    }

    #[test]
    fn guarded_record_keeps_old_observations_when_conflict_is_detected() {
        let base = std::env::temp_dir().join(format!("claude-cache-conflict-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&base).unwrap();
        let runtime = base.join("CodexUsageOverlay");
        let target = base.join("QuotaMaestro");
        fs::create_dir(&runtime).unwrap();
        fs::create_dir(runtime.join(DIRECTORY)).unwrap();
        let old = runtime.join(DIRECTORY).join(format!("{A}.json"));
        fs::write(&old, b"old observation").unwrap();
        let file = fs::OpenOptions::new().write(true).open(&old).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(RETAIN_SECS + 60))).unwrap();
        drop(file);
        let guard = LegacyWriteGuard::new(runtime.clone());
        assert!(guard.check().is_ok());
        fs::create_dir(&target).unwrap();
        assert!(record_guarded(&runtime, &fixture(B, "1h", NOW + 3600), None, NOW, &guard).is_err());
        assert!(retire_old_observations(&runtime.join(DIRECTORY), Some(&guard)).is_err());
        assert_eq!(fs::read(&old).unwrap(), b"old observation");
        assert!(!runtime.join(DIRECTORY).join(format!("{B}.json")).exists());
        fs::remove_dir(target).unwrap();
        assert!(guard.check().is_err());
        fs::remove_file(old).unwrap();
        fs::remove_dir(runtime.join(DIRECTORY)).unwrap();
        fs::remove_dir(runtime).unwrap();
        fs::remove_dir(base).unwrap();
    }
}
