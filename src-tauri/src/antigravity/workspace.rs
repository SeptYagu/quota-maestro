//! Workspace discovery through Antigravity's read-only ACP session list.

use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};

use crate::workspace::{pick_directory, workspace_key, WorkspaceReport, WorkspaceSession};

use super::live;

const MAX_FRAME_BYTES: usize = 1024 * 1024;
const UNAVAILABLE: &str = "acpUnavailable";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionPage {
    sessions: Vec<SessionInfo>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfo {
    session_id: String,
    cwd: PathBuf,
    title: Option<String>,
}

fn reported_workspace_key(path: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let text = path.to_str()?;
        // agy may report a Windows drive in the path form of a file URI.
        if matches!(text.as_bytes(), [b'/', drive, b':', b'/', ..] if drive.is_ascii_alphabetic()) {
            return workspace_key(Path::new(&text[1..]));
        }
    }
    workspace_key(path)
}

#[tauri::command]
pub(crate) async fn inspect_antigravity_workspace(
    app: AppHandle,
) -> Result<Option<WorkspaceReport>, String> {
    let Some(path) = pick_directory(app.clone()).await? else {
        return Ok(None);
    };
    let setting = {
        let state = app.state::<std::sync::Arc<crate::commands::AppState>>();
        let settings = state.settings.lock().await;
        settings.antigravity_cli_path.clone()
    };
    let cli = tokio::task::spawn_blocking(move || super::discovery::cli_path(&setting))
        .await
        .ok()
        .flatten()
        .ok_or("cliUnavailable")?;
    inspect_workspace(&cli, &path)
        .await
        .map(Some)
        .map_err(str::to_owned)
}

pub(crate) async fn inspect_workspace(cli: &Path, path: &Path) -> Result<WorkspaceReport, &'static str> {
    let workspace = workspace_key(path).ok_or("workspaceUnavailable")?;
    let display = path.to_str().ok_or("workspaceUnavailable")?;
    let mut child = live::local_cli_command(cli).map_err(|_| UNAVAILABLE)?
        .args(["acp", "--disable-telemetry"])
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| UNAVAILABLE)?;
    #[cfg(windows)]
    let _tree = live::ProcessTreeGuard::attach(&child);
    let mut reader = BufReader::new(child.stdout.take().ok_or(UNAVAILABLE)?);
    let mut writer = child.stdin.take().ok_or(UNAVAILABLE)?;
    let sessions = tokio::time::timeout(
        live::COMMAND_TIMEOUT,
        list_sessions(&mut reader, &mut writer, &workspace, display),
    )
    .await
    .map_err(|_| UNAVAILABLE)??;

    Ok(WorkspaceReport {
        workspace: display.to_owned(),
        sessions,
    })
}

async fn list_sessions(
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    workspace: &Path,
    cwd: &str,
) -> Result<Vec<WorkspaceSession>, &'static str> {
    let capabilities = request(reader, writer, 1, "initialize", json!({
        "protocolVersion": 1,
        "clientCapabilities": {},
        "clientInfo": {"name": "quota-maestro", "title": "QuotaMaestro", "version": env!("CARGO_PKG_VERSION")},
    }))
    .await?;
    if capabilities["protocolVersion"].as_u64() != Some(1)
        || !capabilities
            .pointer("/agentCapabilities/sessionCapabilities/list")
            .is_some_and(Value::is_object)
    {
        return Err("listingUnsupported");
    }

    let mut observed = BTreeMap::new();
    let mut cursors = BTreeSet::new();
    let mut params = json!({"cwd": cwd});
    let mut id = 2;
    loop {
        let page = request(reader, writer, id, "session/list", params).await?;
        let page: SessionPage = serde_json::from_value(page).map_err(|_| UNAVAILABLE)?;
        for session in page.sessions {
            if session.session_id.trim().is_empty()
                || session.session_id.chars().any(char::is_control)
            {
                continue;
            }
            let path = reported_workspace_key(&session.cwd);
            match observed.entry(session.session_id) {
                Entry::Vacant(entry) => {
                    entry.insert(path.map(|path| (path, session.title)));
                }
                Entry::Occupied(mut entry) => {
                    if entry.get().as_ref().map(|(previous, _)| previous) != path.as_ref() {
                        entry.insert(None);
                    }
                }
            }
        }
        let Some(cursor) = page.next_cursor else {
            break;
        };
        if !cursors.insert(cursor.clone()) {
            return Err(UNAVAILABLE);
        }
        id += 1;
        params = json!({"cwd": cwd, "cursor": cursor});
    }

    Ok(observed
        .into_iter()
        .filter_map(|(thread_id, session)| {
            let (path, title) = session?;
            if path != workspace {
                return None;
            }
            let title = title
                .as_deref()
                .map(str::trim)
                .filter(|title| !title.is_empty() && !title.chars().any(char::is_control))
                .map(|title| title.chars().take(160).collect());
            Some(WorkspaceSession {
                thread_id,
                title,
                host_id: None,
                status: None,
            })
        })
        .collect())
}

async fn request(
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    id: u64,
    method: &str,
    params: Value,
) -> Result<Value, &'static str> {
    let mut frame =
        serde_json::to_vec(&json!({"jsonrpc":"2.0", "id": id, "method": method, "params": params}))
            .map_err(|_| UNAVAILABLE)?;
    frame.push(b'\n');
    writer.write_all(&frame).await.map_err(|_| UNAVAILABLE)?;
    writer.flush().await.map_err(|_| UNAVAILABLE)?;
    loop {
        frame.clear();
        let bytes = (&mut *reader)
            .take(MAX_FRAME_BYTES as u64 + 1)
            .read_until(b'\n', &mut frame)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if bytes == 0 || bytes > MAX_FRAME_BYTES {
            return Err(UNAVAILABLE);
        }
        let mut reply: Value = serde_json::from_slice(&frame).map_err(|_| UNAVAILABLE)?;
        if reply.get("method").is_some() || reply["id"].as_u64() != Some(id) {
            continue;
        }
        if reply["jsonrpc"] != "2.0" {
            return Err(UNAVAILABLE);
        }
        if let Some(error) = reply.get("error").filter(|value| !value.is_null()) {
            let authentication = error["code"].as_i64() == Some(-32000)
                && error["message"].as_str().is_some_and(|message| {
                    message
                        .to_ascii_lowercase()
                        .starts_with("authentication required")
                });
            return Err(if authentication {
                "authenticationRequired"
            } else {
                UNAVAILABLE
            });
        }
        return reply
            .get_mut("result")
            .filter(|value| value.is_object())
            .map(Value::take)
            .ok_or(UNAVAILABLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    const WORKSPACE: &str = r"D:\source\project";
    #[cfg(windows)]
    const OTHER: &str = r"D:\other\project";
    #[cfg(not(windows))]
    const WORKSPACE: &str = "/source/project";
    #[cfg(not(windows))]
    const OTHER: &str = "/other/project";

    fn response(id: u64, result: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    }

    fn supported() -> Value {
        response(
            1,
            json!({"protocolVersion": 1, "agentCapabilities": {
                "sessionCapabilities": {"list": {}}
            }}),
        )
    }

    async fn replay(
        frames: Vec<Value>,
    ) -> (Result<Vec<WorkspaceSession>, &'static str>, Vec<Value>) {
        let incoming: String = frames
            .into_iter()
            .map(|frame| frame.to_string() + "\n")
            .collect();
        let mut reader = BufReader::new(incoming.as_bytes());
        let mut written = Vec::new();
        let workspace = workspace_key(Path::new(WORKSPACE)).unwrap();
        let sessions = list_sessions(&mut reader, &mut written, &workspace, WORKSPACE).await;
        let sent = serde_json::Deserializer::from_slice(&written)
            .into_iter::<Value>()
            .map(Result::unwrap)
            .collect();
        (sessions, sent)
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_drive_cwd_formats_match_the_selected_workspace() {
        let (result, _) = replay(vec![supported(), response(2, json!({"sessions": [{
            "sessionId": "mixed-case", "cwd": r"\\?\D:\SOURCE\Project"
        }, {
            "sessionId": "uri-path", "cwd": "/d:/Source/Project"
        }, {
            "sessionId": "unrelated", "cwd": "/d:/Different/Project"
        }]}))]).await;
        let rows = result.unwrap();
        assert_eq!(rows.iter().map(|row| row.thread_id.as_str()).collect::<Vec<_>>(),
            ["mixed-case", "uri-path"]);
    }

    #[tokio::test]
    async fn lists_existing_sessions_by_exact_workspace_across_pages() {
        let row = |id, cwd, title| json!({"sessionId": id, "cwd": cwd, "title": title});
        let (result, sent) = replay(vec![
            supported(),
            response(99, json!({"sessions": []})),
            response(
                2,
                json!({"sessions": [
                row("AbC", WORKSPACE, " Report "),
                row("same-name-other-workspace", OTHER, "Report"),
                row("conflicted", WORKSPACE, "Report"),
            ], "nextCursor": "opaque cursor"}),
            ),
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {}}),
            response(
                3,
                json!({"sessions": [
                    row("AbC", WORKSPACE, "Report"),
                    row("conflicted", OTHER, "Report"),
                    row("untitled", WORKSPACE, ""),
                ]}),
            ),
        ])
        .await;
        let sessions = result.unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].thread_id, "AbC");
        assert_eq!(sessions[0].title.as_deref(), Some("Report"));
        assert_eq!(sessions[0].host_id, None);
        assert_eq!(sessions[0].status, None);
        assert_eq!(sessions[1].thread_id, "untitled");
        assert_eq!(sessions[1].title, None);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[0]["method"], "initialize");
        assert_eq!(sent[0]["params"]["clientCapabilities"], json!({}));
        assert_eq!(sent[1]["method"], "session/list");
        assert_eq!(sent[1]["params"], json!({"cwd": WORKSPACE}));
        assert_eq!(sent[2]["method"], "session/list");
        assert_eq!(
            sent[2]["params"],
            json!({"cwd": WORKSPACE, "cursor": "opaque cursor"})
        );
    }

    #[tokio::test]
    async fn distinguishes_unsupported_authentication_and_empty_results() {
        let (result, sent) = replay(vec![response(1, json!({"protocolVersion": 1}))]).await;
        assert_eq!(result.unwrap_err(), "listingUnsupported");
        assert_eq!(sent.len(), 1);

        let (result, _) = replay(vec![supported(), json!({
            "jsonrpc": "2.0", "id": 2, "error": {"code": -32000, "message": "Authentication required"}
        })]).await;
        assert_eq!(result.unwrap_err(), "authenticationRequired");

        let (result, _) = replay(vec![supported(), response(2, json!({"sessions": []}))]).await;
        assert!(result.unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_repeated_cursor_without_returning_a_partial_report() {
        let (result, sent) = replay(vec![
            supported(),
            response(2, json!({"sessions": [], "nextCursor": "same"})),
            response(3, json!({"sessions": [], "nextCursor": "same"})),
        ])
        .await;
        assert_eq!(result.unwrap_err(), UNAVAILABLE);
        assert_eq!(sent.len(), 3);
    }

    #[tokio::test]
    #[ignore = "requires a verified Antigravity CLI binary"]
    async fn live_antigravity_workspace_reports_existing_sessions() {
        let cli = std::env::var_os("QUOTA_MAESTRO_TEST_AGY").expect("set QUOTA_MAESTRO_TEST_AGY");
        let workspace = std::env::var_os("QUOTA_MAESTRO_TEST_WORKSPACE")
            .expect("set QUOTA_MAESTRO_TEST_WORKSPACE");
        let report = inspect_workspace(Path::new(&cli), Path::new(&workspace))
            .await
            .unwrap();
        println!(
            "ACP reported {} saved session(s) for the specified folder.",
            report.sessions.len()
        );
    }
}
