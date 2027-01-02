//! Read the desktop client's active CN login. The client owns renewal.
use super::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

pub(super) struct Login {
    pub token: String,
    pub identity: String,
}

fn json(path: &Path) -> Result<Value> {
    let file = std::fs::File::open(path).map_err(|_| Error::Login)?;
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Login)?;
    if bytes.len() > 1024 * 1024 {
        return Err(Error::Login);
    }
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .map_err(|_| Error::Login)
}

fn roots() -> Vec<PathBuf> {
    if let Some(path) = std::env::var_os("MINIMAX_USAGE_DATA_DIR").filter(|s| !s.is_empty()) {
        return vec![path.into()];
    }
    let mut roots = Vec::new();
    if let Some(config) =
        dirs::config_dir().and_then(|p| json(&p.join("MiniMax/minimax-agent-cn-config.json")).ok())
    {
        let config = &config["config"];
        for path in std::iter::once(&config["localRuntimeDataParentDir"])
            .chain(
                config["localRuntimePreviousDataParentDirs"]
                    .as_array()
                    .into_iter()
                    .flatten(),
            )
            .filter_map(Value::as_str)
            .map(Path::new)
            .filter(|p| p.is_absolute())
        {
            roots.push(path.join(".minimax"));
        }
    }
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".minimax"));
    }
    roots
}

pub(super) fn load() -> Result<Login> {
    // Never fall through to another user's old store after logout.
    let root = roots()
        .into_iter()
        .find(|dir| dir.is_dir())
        .ok_or(Error::Missing)?;
    let dir = root.join("auth/prod/cn/mcode-public");
    select(
        &json(&dir.join("auth-state.json"))?,
        &json(&dir.join("auth.json"))?,
        chrono::Utc::now().timestamp_millis(),
    )
}

fn select(state: &Value, store: &Value, now: i64) -> Result<Login> {
    if state["status"] != "authenticated"
        || state["region"] != "cn"
        || state["buildEnv"] != "prod"
        || state["clientId"] != "mcode-public"
        || state["generation"].is_null()
    {
        return Err(Error::Login);
    }
    let records = store["records"].as_object().ok_or(Error::Login)?;
    let mut active = records.values().filter(|r| {
        r["generation"] == state["generation"]
            && r["expiresAtMs"] == state["expiresAtMs"]
            && r["clientId"] == "mcode-public"
            && r["audience"] == "agent-backend"
    });
    let record = active.next().ok_or(Error::Login)?;
    if active.next().is_some() {
        return Err(Error::Login);
    }
    if record["expiresAtMs"].as_i64().ok_or(Error::Login)? <= now {
        return Err(Error::Expired);
    }
    let epoch = record["loginEpoch"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(Error::Login)?;
    let token = record["accessToken"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(Error::Login)?;
    // Stable through token rotation, deliberately start new baselines after re-login.
    Ok(Login {
        token: token.to_owned(),
        identity: format!("minimax-{:x}", Sha256::digest(epoch.as_bytes())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_the_active_login_is_eligible_and_rotation_keeps_identity() {
        let mut state = json!({"clientId":"mcode-public","region":"cn","buildEnv":"prod","status":"authenticated","generation":1,"expiresAtMs":105});
        let mut store = json!({"records":{"a":{"clientId":"mcode-public","audience":"agent-backend","loginEpoch":"example","accessToken":"fixture","generation":1,"expiresAtMs":105},
        "b":{"generation":2,"expiresAtMs":999,"clientId":"mcode-public","audience":"agent-backend","loginEpoch":"other","accessToken":"other"}}});
        let first = select(&state, &store, 100).unwrap();
        assert_eq!(first.token, "fixture");
        assert!(!first.identity.contains("example"));
        assert!(matches!(select(&state, &store, 105), Err(Error::Expired)));
        store["records"]["a"]["accessToken"] = json!("replacement");
        assert_eq!(
            select(&state, &store, 100).unwrap().identity,
            first.identity
        );
        store["records"]["a"]["loginEpoch"] = json!("changed");
        assert_ne!(
            select(&state, &store, 100).unwrap().identity,
            first.identity
        );
        state["status"] = json!("signed_out");
        assert!(select(&state, &store, 100).is_err());
    }
}
