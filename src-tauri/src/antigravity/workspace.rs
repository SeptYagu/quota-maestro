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

use crate::workspace::{
    clean, workspace_key, WorkspaceCatalog, WorkspaceGroup, WorkspaceKind, WorkspaceSession,
};

use super::live;

const MAX_FRAME_BYTES: usize = 1024 * 1024;
const UNAVAILABLE: &str = "acpUnavailable";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionPage {
    sessions: Vec<SessionInfo>,
    next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionInfo {
    session_id: String,
    cwd: Option<PathBuf>,
    title: Option<String>,
    project_id: Option<String>,
}

struct Observation {
    cwd: Option<PathBuf>,
    project_id: Option<String>,
    session: WorkspaceSession,
}

fn local_cli_workspace(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    #[cfg(windows)]
    let text = if matches!(text.as_bytes(), [b'/', drive, b':', b'/', ..] if drive.is_ascii_alphabetic())
    {
        &text[1..]
    } else {
        text
    };
    if text.len() > 4096 || text.chars().any(char::is_control) {
        return None;
    }
    workspace_key(Path::new(text))?;
    Some(text.to_owned())
}

#[tauri::command]
pub(crate) async fn list_antigravity_workspaces(
    app: AppHandle,
) -> Result<WorkspaceCatalog, String> {
    let setting = {
        let state = app.state::<std::sync::Arc<crate::commands::AppState>>();
        let settings = state.settings.lock().await;
        settings.antigravity_cli_path.clone()
    };
    let (cli, registry) = tokio::task::spawn_blocking(move || {
        (
            super::discovery::direct_cli_path(&setting),
            read_default_desktop_registry(),
        )
    })
    .await
    .map_err(|_| "workspaceUnavailable")?;
    let sessions = match cli {
        Some(cli) => query_cli(&cli, None).await,
        None => Err("cliUnavailable"),
    };
    Ok(assemble_catalog(registry, sessions))
}

pub(crate) async fn inspect_workspace(
    cli: &Path,
    path: &Path,
) -> Result<Vec<WorkspaceSession>, &'static str> {
    let workspace = workspace_key(path).ok_or("workspaceUnavailable")?;
    let display = path.to_str().ok_or("workspaceUnavailable")?;
    let observed = query_cli(cli, Some(display)).await?;
    Ok(matching_sessions(observed, &workspace))
}

async fn query_cli(cli: &Path, cwd: Option<&str>) -> Result<Vec<Observation>, &'static str> {
    let mut child = live::local_cli_command(cli)
        .map_err(|_| UNAVAILABLE)?
        .args(["acp", "--disable-telemetry"])
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| UNAVAILABLE)?;
    #[cfg(windows)]
    let _tree = live::ProcessTreeGuard::attach(&child);
    let mut reader = BufReader::new(child.stdout.take().ok_or(UNAVAILABLE)?);
    let mut writer = child.stdin.take().ok_or(UNAVAILABLE)?;
    // Cold ACP startup plus the first history page can take over 30 seconds.
    tokio::time::timeout(
        std::time::Duration::from_secs(60),
        list_sessions(&mut reader, &mut writer, cwd),
    )
    .await
    .map_err(|_| UNAVAILABLE)?
}

fn matching_sessions(observed: Vec<Observation>, workspace: &Path) -> Vec<WorkspaceSession> {
    observed
        .into_iter()
        .filter_map(|row| (row.cwd.as_deref() == Some(workspace)).then_some(row.session))
        .collect()
}

async fn list_sessions(
    reader: &mut (impl AsyncBufRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
    cwd: Option<&str>,
) -> Result<Vec<Observation>, &'static str> {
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
    let mut params = json!({});
    if let Some(cwd) = cwd {
        params["cwd"] = json!(cwd);
    }
    for id in 2..=101 {
        let page = request(reader, writer, id, "session/list", params.clone()).await?;
        let page: SessionPage = serde_json::from_value(page).map_err(|_| UNAVAILABLE)?;
        for session in page.sessions {
            if session.session_id.len() > 1024 || clean(&session.session_id, 1024).is_none() {
                continue;
            }
            let target = session.cwd.as_deref().and_then(local_cli_workspace);
            let cwd = target
                .as_deref()
                .and_then(|path| workspace_key(Path::new(path)));
            let project_id = session
                .project_id
                .filter(|id| id.len() <= 1024 && clean(id, 1024).is_some());
            let row = Observation {
                cwd,
                project_id,
                session: WorkspaceSession {
                    thread_id: session.session_id.clone(),
                    title: session.title.as_deref().and_then(|title| clean(title, 160)),
                    host_id: None,
                    status: None,
                    target_workspace: target,
                },
            };
            match observed.entry(session.session_id) {
                Entry::Vacant(entry) => {
                    entry.insert((row, false));
                }
                Entry::Occupied(mut entry) => {
                    let (previous, conflict) = entry.get_mut();
                    if *conflict || previous.cwd != row.cwd || previous.project_id != row.project_id
                    {
                        *conflict = true;
                        previous.cwd = None;
                        previous.project_id = None;
                        previous.session.target_workspace = None;
                    }
                }
            }
        }
        let Some(cursor) = page.next_cursor else {
            return Ok(observed.into_values().map(|(row, _)| row).collect());
        };
        if cursor.is_empty() || cursor.len() > 16_384 || !cursors.insert(cursor.clone()) {
            return Err(UNAVAILABLE);
        }
        params["cursor"] = json!(cursor);
    }
    Err(UNAVAILABLE)
}
type DesktopProjects = BTreeMap<String, WorkspaceGroup>;

fn read_default_desktop_registry() -> Result<(DesktopProjects, bool), &'static str> {
    let root = match std::env::var_os("GEMINI_HOME") {
        Some(home) if Path::new(&home).is_absolute() => PathBuf::from(home),
        _ => dirs::home_dir()
            .ok_or("desktopRegistryUnavailable")?
            .join(".gemini"),
    };
    read_desktop_registry(&root.join("config").join("projects"))
}

fn read_desktop_registry(path: &Path) -> Result<(DesktopProjects, bool), &'static str> {
    use std::io::Read;
    let entries = std::fs::read_dir(path).map_err(|_| "desktopRegistryUnavailable")?;
    let mut projects = BTreeMap::new();
    let mut partial = false;
    for (index, entry) in entries.enumerate() {
        if index >= 4096 {
            partial = true;
            break;
        }
        let Ok(entry) = entry else {
            partial = true;
            continue;
        };
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            partial = true;
            continue;
        }
        let mut bytes = Vec::new();
        if std::fs::File::open(&path)
            .and_then(|file| file.take(262_145).read_to_end(&mut bytes))
            .is_err()
            || bytes.len() > 262_144
        {
            partial = true;
            continue;
        }
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(_) => {
                partial = true;
                continue;
            }
        };
        let Some(id) = value["id"]
            .as_str()
            .filter(|id| id.len() <= 1024 && clean(id, 1024).is_some())
        else {
            partial = true;
            continue;
        };
        // These are registrations, not sessions and not delivery destinations.
        let mut group = WorkspaceGroup::new(format!("desktop:{id}"), WorkspaceKind::DesktopProject);
        group.label = value["name"].as_str().and_then(|name| clean(name, 200));
        if let Some(resources) = value
            .pointer("/projectResources/resources")
            .and_then(Value::as_array)
        {
            for entry in resources {
                if let Some(uri) = entry
                    .get("folderUri")
                    .or_else(|| entry.pointer("/gitFolder/folderUri"))
                    .and_then(Value::as_str)
                    .and_then(|uri| clean(uri, 4096))
                {
                    let path = url::Url::parse(&uri)
                        .ok()
                        .and_then(|url| url.to_file_path().ok())
                        .and_then(|path| path.into_os_string().into_string().ok())
                        .unwrap_or(uri);
                    group.paths.push(path);
                }
            }
            group.paths.sort();
            group.paths.dedup();
        }
        if projects.insert(id.to_owned(), group).is_some() {
            partial = true;
        }
    }
    Ok((projects, partial))
}

fn assemble_catalog(
    registry: Result<(DesktopProjects, bool), &'static str>,
    sessions: Result<Vec<Observation>, &'static str>,
) -> WorkspaceCatalog {
    let mut catalog = WorkspaceCatalog {
        groups: Vec::new(),
        notices: vec!["desktopHistoryNotVerified"],
    };
    let mut projects = match registry {
        Ok((projects, partial)) => {
            if partial {
                catalog.notices.push("projectRegistryPartial");
            }
            projects
        }
        Err(error) => {
            catalog.notices.push(error);
            BTreeMap::new()
        }
    };
    let mut dirs = BTreeMap::new();
    let mut unresolved = WorkspaceGroup::new("cli-unresolved".into(), WorkspaceKind::Unresolved);
    match sessions {
        Ok(observations) => {
            catalog.notices.push(if observations.is_empty() {
                "cliEmpty"
            } else {
                "cliKnownSessions"
            });
            for mut observation in observations {
                let display = observation.session.target_workspace.clone();
                if !crate::pause_control::looks_like_thread_id(&observation.session.thread_id) {
                    observation.session.target_workspace = None;
                }
                if let Some(id) = observation.project_id.as_ref() {
                    if let Some(project) = projects.get_mut(id) {
                        project.sessions.push(observation.session);
                    } else {
                        unresolved.sessions.push(observation.session);
                    }
                } else if let (Some(path), Some(display)) = (observation.cwd, display.as_ref()) {
                    let group = dirs.entry(path.clone()).or_insert_with(|| {
                        let mut group = WorkspaceGroup::new(
                            format!("cli:{}", path.to_string_lossy()),
                            WorkspaceKind::CliDirectory,
                        );
                        group.label = Path::new(display)
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned());
                        group.paths.push(display.clone());
                        group
                    });
                    group.sessions.push(observation.session);
                } else {
                    unresolved.sessions.push(observation.session);
                }
            }
        }
        Err(error) => catalog.notices.push(error),
    }
    catalog.groups = projects.into_values().collect();
    catalog
        .groups
        .sort_by(|a, b| (&a.label, &a.paths, &a.id).cmp(&(&b.label, &b.paths, &b.id)));
    catalog.groups.extend(dirs.into_values());
    if !unresolved.sessions.is_empty() {
        catalog.groups.push(unresolved);
    }
    catalog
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
        let sessions = list_sessions(&mut reader, &mut written, Some(WORKSPACE))
            .await
            .map(|rows| matching_sessions(rows, &workspace));
        let sent = serde_json::Deserializer::from_slice(&written)
            .into_iter::<Value>()
            .map(Result::unwrap)
            .collect();
        (sessions, sent)
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_drive_cwd_formats_match_the_selected_workspace() {
        let (result, _) = replay(vec![
            supported(),
            response(
                2,
                json!({"sessions": [{
                    "sessionId": "mixed-case", "cwd": r"\\?\D:\SOURCE\Project"
                }, {
                    "sessionId": "uri-path", "cwd": "/d:/Source/Project"
                }, {
                    "sessionId": "unrelated", "cwd": "/d:/Different/Project"
                }]}),
            ),
        ])
        .await;
        let rows = result.unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.thread_id.as_str())
                .collect::<Vec<_>>(),
            ["mixed-case", "uri-path"]
        );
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
    async fn unfiltered_uses_project_registry_and_keeps_unknown_membership_separate() {
        let root =
            std::env::temp_dir().join(format!("qm-project-fixture-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        for (id, resources) in [
            (
                "verified",
                json!({"resources":[{"folderUri":"file:///D:/one"},{"gitFolder":{"folderUri":"file:///D:/two"}}]}),
            ),
            ("empty", json!({})),
        ] {
            std::fs::write(
                root.join(format!("{id}.json")),
                json!({"id":id,"name":"Same","projectResources":resources}).to_string(),
            )
            .unwrap();
        }
        let registered = read_desktop_registry(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let rows = [
            supported(),
            response(
                2,
                json!({"sessions":[
            {"sessionId":"00000000-0000-4000-8000-000000000001","cwd":WORKSPACE,"projectId":"verified"},
            {"sessionId":"no-routable-id","cwd":WORKSPACE},
        ],"nextCursor":"next"}),
            ),
            response(
                3,
                json!({"sessions":[
                    {"sessionId":"no-cwd","projectId":"unknown"},
                ]}),
            ),
        ];
        let incoming: String = rows.into_iter().map(|row| row.to_string() + "\n").collect();
        let mut requests = Vec::new();
        let listed = list_sessions(
            &mut BufReader::new(incoming.as_bytes()),
            &mut requests,
            None,
        )
        .await;
        let catalog = assemble_catalog(registered, listed);
        let sent: Vec<Value> = serde_json::Deserializer::from_slice(&requests)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(sent[1]["params"], json!({}));
        assert_eq!(sent[2]["params"], json!({"cursor":"next"}));
        assert_eq!(
            catalog.notices,
            ["desktopHistoryNotVerified", "cliKnownSessions"]
        );
        assert_eq!(catalog.groups.len(), 4);
        assert!(catalog.groups[0].sessions.is_empty());
        assert_eq!(catalog.groups[1].paths.len(), 2);
        assert_eq!(
            catalog.groups[1].sessions[0].target_workspace.as_deref(),
            Some(WORKSPACE)
        );
        assert_eq!(catalog.groups[2].kind, WorkspaceKind::CliDirectory);
        assert!(catalog.groups[2].sessions[0].target_workspace.is_none());
        assert_eq!(catalog.groups[3].kind, WorkspaceKind::Unresolved);
        assert!(catalog.groups[3].sessions[0].target_workspace.is_none());
    }

    #[tokio::test]
    #[ignore = "requires a verified Antigravity CLI binary and local Desktop project registry"]
    async fn live_antigravity_unfiltered_catalog() {
        let cli = std::env::var_os("QUOTA_MAESTRO_TEST_AGY").expect("set QUOTA_MAESTRO_TEST_AGY");
        let sessions = query_cli(Path::new(&cli), None)
            .await
            .expect("unfiltered ACP");
        let registry = read_default_desktop_registry().expect("Desktop project registry");
        let catalog = assemble_catalog(Ok(registry), Ok(sessions));
        let projects = catalog
            .groups
            .iter()
            .filter(|group| group.kind == WorkspaceKind::DesktopProject)
            .count();
        let sessions: usize = catalog
            .groups
            .iter()
            .map(|group| group.sessions.len())
            .sum();
        println!(
            "{projects} Desktop registrations, {sessions} CLI sessions; notices: {:?}",
            catalog.notices
        );
        assert!(projects > 0 && sessions > 0);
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
            report.len()
        );
    }
}
