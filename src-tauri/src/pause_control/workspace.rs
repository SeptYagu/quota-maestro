//! Read-only checks of the workspace and session information a Codex bridge reports.

use std::collections::{btree_map::Entry, BTreeMap};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tauri::AppHandle;

use crate::workspace::{
    pick_directory, workspace_key, SessionStatus, WorkspaceReport, WorkspaceSession,
};

use super::transport::{
    build_candidates, default_transport, discover_bridge, looks_like_thread_id,
    parse_thread_listing, request_thread_listing, thread_groups, BridgeCandidate, BridgeError,
    BridgeTransport,
};
use super::DELIVERY_DEADLINE;

#[tauri::command]
pub(crate) async fn inspect_codex_workspace(
    app: AppHandle,
) -> Result<Option<WorkspaceReport>, String> {
    let Some(path) = pick_directory(app).await? else {
        return Ok(None);
    };
    inspect_workspace(&path).await.map(Some)
}

async fn inspect_workspace(path: &Path) -> Result<WorkspaceReport, String> {
    let workspace = workspace_key(path).ok_or("workspaceUnavailable")?;
    let display = path.to_str().ok_or("workspaceUnavailable")?.to_owned();

    let sessions = tokio::time::timeout(DELIVERY_DEADLINE, async {
        let discovery = discover_bridge().await;
        let candidates = build_candidates(
            discovery.explicit_pipe_path.as_deref(),
            &discovery.pipe_names,
            &discovery.caller_thread_ids,
        );
        inspect_candidates(default_transport().as_ref(), candidates, &workspace).await
    })
    .await
    .map_err(|_| "bridgeUnavailable")?
    .ok_or("bridgeUnavailable")?;

    Ok(WorkspaceReport {
        workspace: display,
        sessions,
    })
}

async fn inspect_candidates(
    transport: &dyn BridgeTransport,
    candidates: Vec<BridgeCandidate>,
    workspace: &Path,
) -> Option<Vec<WorkspaceSession>> {
    for candidate in candidates {
        let Ok(text) = request_thread_listing(transport, &candidate).await else {
            continue;
        };
        if let Ok(sessions) = match_workspace(&text, workspace) {
            return Some(sessions);
        }
    }
    None
}

fn field<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
}

fn observation(row: &Value, thread_id: &str, host_id: &str) -> Option<(PathBuf, WorkspaceSession)> {
    let status = match field(row, "status")? {
        "active" => SessionStatus::Active,
        "idle" => SessionStatus::Idle,
        _ => return None,
    };
    let workspace = workspace_key(Path::new(field(row, "cwd")?))?;
    let title = field(row, "title").map(|name| name.chars().take(160).collect());
    let session = WorkspaceSession {
        thread_id: thread_id.into(),
        host_id: Some(host_id.into()),
        title,
        status: Some(status),
    };
    Some((workspace, session))
}

fn match_workspace(text: &str, workspace: &Path) -> Result<Vec<WorkspaceSession>, BridgeError> {
    let listing = parse_thread_listing(text)?;
    let mut observations = BTreeMap::new();
    for row in thread_groups(&listing)?.into_iter().flatten() {
        if field(row, "kind") != Some("codex") {
            continue;
        }
        let Some(thread_id) = field(row, "id").filter(|id| looks_like_thread_id(id)) else {
            continue;
        };
        let Some(host_id) = field(row, "hostId") else {
            continue;
        };
        let thread_id = thread_id.to_ascii_lowercase();
        let observed = observation(row, &thread_id, host_id);
        match observations.entry((host_id, thread_id)) {
            Entry::Vacant(entry) => {
                entry.insert(observed);
            }
            Entry::Occupied(mut entry) => {
                let agrees = entry.get().as_ref().zip(observed.as_ref()).is_some_and(
                    |((previous_path, previous), (path, session))| {
                        previous_path == path && previous.status == session.status
                    },
                );
                if !agrees {
                    entry.insert(None);
                }
            }
        }
    }
    Ok(observations
        .into_values()
        .flatten()
        .filter_map(|(path, session)| (path == workspace).then_some(session))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pause_control::testing::ScriptedTransport;
    use crate::pause_control::ToolCallOutcome;
    use serde_json::json;

    const THREAD: &str = "4a55300d-ab0a-4651-a6d0-61f56a7d756b";
    const SECOND: &str = "0d2fe6aa-0128-4563-aa3a-eb124eff40a2";
    #[cfg(windows)]
    const WORKSPACE: &str = r"D:\source\project";
    #[cfg(windows)]
    const OTHER: &str = r"D:\other\project";
    #[cfg(not(windows))]
    const WORKSPACE: &str = "/source/project";
    #[cfg(not(windows))]
    const OTHER: &str = "/other/project";

    fn row(id: &str, host: &str, cwd: &str, status: &str) -> Value {
        json!({"kind": "codex", "id": id, "hostId": host, "cwd": cwd, "status": status, "title": "Same title"})
    }

    #[test]
    fn exact_workspace_preserves_distinct_hosts_and_ignores_other_sources() {
        let same = row(THREAD, "host-one", WORKSPACE, "idle");
        let mut other_kind = row(SECOND, "host-three", WORKSPACE, "active");
        other_kind["kind"] = json!("other");
        let listing = json!({
            "pinnedThreads": [same.clone()],
            "threads": [
                same, row(THREAD, "host-two", WORKSPACE, "active"),
                row(SECOND, "host-one", OTHER, "idle"), other_kind,
                row(SECOND, "", WORKSPACE, "idle"), row(SECOND, "host-two", "project", "idle"),
            ],
        });
        let workspace = workspace_key(Path::new(WORKSPACE)).unwrap();
        let sessions = match_workspace(&listing.to_string(), &workspace).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].host_id.as_deref(), Some("host-one"));
        assert_eq!(sessions[0].status, Some(SessionStatus::Idle));
        assert_eq!(sessions[1].host_id.as_deref(), Some("host-two"));
        assert_eq!(sessions[1].status, Some(SessionStatus::Active));
        assert!(sessions.iter().all(|session| session.thread_id == THREAD));
    }

    #[cfg(windows)]
    #[test]
    fn mixed_case_and_verbatim_paths_match_the_selected_workspace() {
        let listing = json!({
            "pinnedThreads": [row(THREAD, "host-one", r"\\?\D:\SOURCE\Project", "idle")],
            "threads": [row(THREAD, "host-one", r"d:\Source\project", "idle")],
        });
        let selected = workspace_key(Path::new(WORKSPACE)).unwrap();
        assert_eq!(match_workspace(&listing.to_string(), &selected).unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_first_pipe_leaves_time_for_a_live_second_pipe() {
        use crate::pause_control::transport::BridgeError;
        use std::{future::Future, pin::Pin, time::Duration};

        struct Transport(ScriptedTransport, String);
        impl BridgeTransport for Transport {
            fn call_tool<'a>(
                &'a self, pipe: &'a str, caller: &'a str, tool: &'a str, arguments: Value,
            ) -> Pin<Box<dyn Future<Output = Result<ToolCallOutcome, BridgeError>> + Send + 'a>> {
                if pipe == self.1 {
                    return Box::pin(async {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        Err(BridgeError::Unavailable("fixture pipe timed out".into()))
                    });
                }
                self.0.call_tool(pipe, caller, tool, arguments)
            }
        }

        let transport = ScriptedTransport::new();
        transport.set_list_threads(ToolCallOutcome {
            success: true,
            text: Some(json!({"threads": [row(THREAD, "host-one", WORKSPACE, "idle")]}).to_string()),
        });
        let first = "codex-app-tools-123e4567-e89b-12d3-a456-426614174000".to_owned();
        let second = "codex-app-tools-123e4567-e89b-12d3-a456-426614174001".to_owned();
        let candidates = build_candidates(None, &[first, second], &vec![THREAD.to_owned(); 32]);
        assert_eq!(candidates.len(), 64);
        let first = candidates[0].pipe.clone();
        let selected = workspace_key(Path::new(WORKSPACE)).unwrap();
        let sessions = tokio::time::timeout(
            DELIVERY_DEADLINE,
            inspect_candidates(&Transport(transport, first), candidates, &selected),
        ).await.unwrap().unwrap();
        assert_eq!(sessions.len(), 1);
    }

    #[test]
    fn contradictory_workspace_or_status_is_not_listed() {
        let listing = json!({
            "pinnedThreads": [
                row(THREAD, "host-one", WORKSPACE, "idle"),
                row(SECOND, "host-one", WORKSPACE, "idle"),
            ],
            "threads": [
                row(THREAD, "host-one", OTHER, "idle"),
                row(THREAD, "host-one", WORKSPACE, "idle"),
                row(SECOND, "host-one", WORKSPACE, "archived"),
            ],
        });
        let sessions = match_workspace(&listing.to_string(), &workspace_key(Path::new(WORKSPACE)).unwrap()).unwrap();
        assert!(sessions.is_empty());
        assert!(workspace_key(&Path::new(WORKSPACE).join("../project")).is_none());
    }

    #[tokio::test]
    async fn workspace_check_only_requests_a_read_only_listing() {
        let transport = ScriptedTransport::new();
        transport.set_list_threads(ToolCallOutcome {
            success: true,
            text: Some(
                json!({"threads": [row(THREAD, "host-one", WORKSPACE, "idle")]}).to_string(),
            ),
        });
        let candidates = vec![BridgeCandidate {
            pipe: "fixture".into(),
            caller_thread_id: THREAD.into(),
        }];
        let sessions = inspect_candidates(&transport, candidates, &workspace_key(Path::new(WORKSPACE)).unwrap())
            .await
            .unwrap();
        assert_eq!(sessions.len(), 1);
        let calls = transport.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].tool_name, "list_threads");
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires a live Codex desktop bridge and its current workspace"]
    async fn live_codex_workspace_reports_the_current_caller() {
        let workspace = std::env::var_os("QUOTA_MAESTRO_TEST_WORKSPACE")
            .expect("set QUOTA_MAESTRO_TEST_WORKSPACE to the current Codex workspace");
        let caller = std::env::var("CODEX_THREAD_ID").expect("requires a Codex caller identity");
        let report = inspect_workspace(Path::new(&workspace))
            .await
            .expect("the live desktop bridge should report workspace sessions");
        assert!(
            report
                .sessions
                .iter()
                .any(|session| session.thread_id.eq_ignore_ascii_case(&caller)),
            "the live report did not include the caller in the specified workspace"
        );
        println!(
            "Matched the current caller in a read-only workspace report with {} session(s).",
            report.sessions.len()
        );
    }
}
