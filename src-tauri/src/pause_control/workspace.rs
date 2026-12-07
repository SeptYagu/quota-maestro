//! Read-only Codex workspace registry and paginated history on the desktop bridge.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::time::{timeout_at, Instant};

use crate::workspace::{
    clean, SessionStatus, WorkspaceCatalog, WorkspaceGroup, WorkspaceKind, WorkspaceSession,
};

use super::transport::{
    build_candidates, default_transport, discover_bridge, looks_like_thread_id,
    parse_thread_listing, request_thread_listing, request_workspace_listing, thread_groups,
    BridgeCandidate, BridgeTransport,
};

const BROWSE_TIMEOUT: Duration = Duration::from_secs(12);
const PAGE_LIMIT: usize = 40;

#[tauri::command]
pub(crate) async fn list_codex_workspaces() -> Result<WorkspaceCatalog, String> {
    let deadline = Instant::now() + BROWSE_TIMEOUT;
    let discovery = timeout_at(deadline, discover_bridge())
        .await
        .map_err(|_| "bridgeUnavailable")?;
    let candidates = build_candidates(
        discovery.explicit_pipe_path.as_deref(),
        &discovery.pipe_names,
        &discovery.caller_thread_ids,
    );
    for candidate in candidates {
        if let Some(catalog) =
            read_catalog(default_transport().as_ref(), &candidate, deadline).await
        {
            return Ok(catalog);
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    Err("bridgeUnavailable".into())
}

async fn read_catalog(
    transport: &dyn BridgeTransport,
    candidate: &BridgeCandidate,
    deadline: Instant,
) -> Option<WorkspaceCatalog> {
    // Anchor the registry and every cursor on the same connector/caller.
    let (recent, projects, first_page) = tokio::join!(
        timeout_at(deadline, request_thread_listing(transport, candidate)),
        timeout_at(
            deadline,
            request_workspace_listing(transport, candidate, "list_projects", json!({}))
        ),
        timeout_at(
            deadline,
            request_workspace_listing(transport, candidate, "list_threads", history_args(None))
        ),
    );
    let recent = recent
        .ok()
        .and_then(Result::ok)
        .and_then(|raw| parse_thread_listing(&raw).ok());
    let recent_groups = recent.as_ref().and_then(|value| thread_groups(value).ok());
    let projects = projects
        .ok()
        .and_then(Result::ok)
        .and_then(|raw| parse_thread_listing(&raw).ok());
    let project_rows = projects
        .as_ref()
        .and_then(|value| value["projects"].as_array());
    let first_page = first_page
        .ok()
        .and_then(Result::ok)
        .and_then(|raw| history_page(&raw));
    if recent_groups.is_none() && first_page.is_none() && project_rows.is_none() {
        return None;
    }

    let mut catalog = WorkspaceCatalog::default();
    let mut registered = BTreeMap::new();
    if let Some(rows) = project_rows {
        for row in rows {
            if let Some((key, group)) = project(row) {
                registered.insert(key, group);
            } else if !catalog.notices.contains(&"projectRegistryPartial") {
                catalog.notices.push("projectRegistryPartial");
            }
        }
    } else {
        catalog.notices.push("projectRegistryUnavailable");
    }
    let mut threads = BTreeMap::new();
    if let Some(groups) = recent_groups {
        for row in groups.into_iter().flatten() {
            insert_session(&mut threads, row, false);
        }
    }
    let mut limited = false;
    if let Some((mut page, mut cursor)) = first_page {
        let mut seen = BTreeSet::new();
        for index in 0..PAGE_LIMIT {
            limited |= sources_unavailable(&page);
            for row in page["threads"].as_array().expect("validated history shape") {
                insert_session(&mut threads, row, true);
            }
            let Some(next) = cursor.take() else {
                break;
            };
            if index + 1 == PAGE_LIMIT || !seen.insert(next.clone()) {
                limited = true;
                break;
            }
            let response = timeout_at(
                deadline,
                request_workspace_listing(
                    transport,
                    candidate,
                    "list_threads",
                    history_args(Some(&next)),
                ),
            )
            .await;
            let Some(result) = response
                .ok()
                .and_then(Result::ok)
                .and_then(|raw| history_page(&raw))
            else {
                limited = true;
                break;
            };
            (page, cursor) = result;
        }
    } else {
        catalog.notices.push(if recent.is_some() {
            "recentOnly"
        } else {
            "historyUnavailable"
        });
    }
    if limited || recent.as_ref().is_some_and(sources_unavailable) {
        catalog.notices.push("historyPartial");
    }
    let mut no_project = WorkspaceGroup::new("no-project".into(), WorkspaceKind::NoProject);
    let mut unresolved = WorkspaceGroup::new("unresolved".into(), WorkspaceKind::Unresolved);
    for (host, membership, session, _) in threads.into_values() {
        match membership {
            Membership::None => no_project.sessions.push(session),
            Membership::Project(id) if registered.contains_key(&(host.clone(), id.clone())) => {
                if let Some(group) = registered.get_mut(&(host, id)) {
                    group.sessions.push(session);
                }
            }
            _ => unresolved.sessions.push(session),
        }
    }
    catalog.groups = registered.into_values().collect();
    catalog.groups.sort_by(|a, b| {
        (&a.label, &a.host, &a.paths, &a.id).cmp(&(&b.label, &b.host, &b.paths, &b.id))
    });
    catalog.groups.extend(
        [no_project, unresolved]
            .into_iter()
            .filter(|group| !group.sessions.is_empty()),
    );
    Some(catalog)
}

fn history_args(cursor: Option<&str>) -> Value {
    let mut args = json!({"mode":"history", "source":"codex", "limit":50});
    if let Some(cursor) = cursor {
        args["cursor"] = json!(cursor);
    }
    args
}

fn history_page(raw: &str) -> Option<(Value, Option<String>)> {
    let value = parse_thread_listing(raw).ok()?;
    // Old connectors can ignore mode and return their recent sidebar list.
    if !value["threads"].is_array()
        || value.get("pinnedThreads").is_some()
        || value.get("sections").is_some()
    {
        return None;
    }
    let cursor = match value.get("nextCursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(next)) if !next.is_empty() && next.len() <= 16_384 => Some(next.clone()),
        _ => return None,
    };
    Some((value, cursor))
}

fn sources_unavailable(value: &Value) -> bool {
    ["unavailableHosts", "unavailableSources"]
        .iter()
        .any(|key| value[key].as_array().is_some_and(|rows| !rows.is_empty()))
}

fn field(row: &Value, key: &str, limit: usize) -> Option<String> {
    clean(row.get(key)?.as_str()?, limit)
}

fn identity(row: &Value, key: &str) -> Option<String> {
    let value = row.get(key)?.as_str()?;
    (value.len() <= 1024 && !value.trim().is_empty() && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn project(row: &Value) -> Option<((String, String), WorkspaceGroup)> {
    // The live registry also reports hostless, pathless projects. Keep them
    // visible without inferring a host or resolving ambiguous thread membership.
    let host = if row["hostId"].is_null() {
        None
    } else {
        Some(identity(row, "hostId")?)
    };
    let id = identity(row, "projectId")?;
    let mut group =
        WorkspaceGroup::new(json!([&host, &id]).to_string(), WorkspaceKind::CodexProject);
    group.label = field(row, "label", 200);
    group.host = field(row, "hostDisplayName", 200).or_else(|| host.clone());
    group.paths.extend(field(row, "path", 4096));
    Some(((host.unwrap_or_default(), id), group))
}

#[derive(PartialEq, Eq)]
enum Membership {
    None,
    Project(String),
    Unresolved,
}

type ThreadKey = (String, String);
type ThreadRow = (String, Membership, WorkspaceSession, bool);

fn insert_session(threads: &mut BTreeMap<ThreadKey, ThreadRow>, row: &Value, history: bool) {
    if row["kind"] != "codex" {
        return;
    }
    let Some(thread_id) = identity(row, "id").filter(|id| looks_like_thread_id(id)) else {
        return;
    };
    let thread_id = thread_id.to_ascii_lowercase();
    let host_id = identity(row, "hostId");
    let host = host_id.clone().unwrap_or_default();
    let membership = if host_id.is_none() {
        Membership::Unresolved
    } else {
        match row.get("projectId") {
            Some(Value::Null) => Membership::None,
            _ => identity(row, "projectId").map_or(Membership::Unresolved, Membership::Project),
        }
    };
    let session = WorkspaceSession {
        thread_id: thread_id.clone(),
        host_id,
        title: field(row, "title", 160),
        target_workspace: None,
        status: match row["status"].as_str() {
            Some("active") => Some(SessionStatus::Active),
            Some("idle") => Some(SessionStatus::Idle),
            _ => None,
        },
    };
    match threads.entry((host.clone(), thread_id)) {
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert((host, membership, session, history));
        }
        std::collections::btree_map::Entry::Occupied(mut entry) => {
            let previous = entry.get_mut();
            if history && !previous.3 {
                *previous = (host, membership, session, true);
            } else if history == previous.3 && previous.1 != membership {
                previous.1 = Membership::Unresolved;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pause_control::transport::{BridgeError, ToolCallOutcome};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    struct Fixture {
        calls: Mutex<Vec<(String, Value)>>,
        legacy: bool,
        repeats: bool,
    }
    impl BridgeTransport for Fixture {
        fn call_tool<'a>(
            &'a self,
            _pipe: &'a str,
            _caller: &'a str,
            method: &'a str,
            args: Value,
        ) -> Pin<Box<dyn Future<Output = Result<ToolCallOutcome, BridgeError>> + Send + 'a>>
        {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), args.clone()));
            let row = |index, project, host| json!({"kind":"codex","id":format!("4a55300d-ab0a-4651-a6d0-{index:012x}"),"hostId":host,"projectId":project,"title":"Same title"});
            let value = match method {
                "list_projects" if !self.legacy => json!({"projects":[
                    {"projectId":"one","label":"Same","hostId":"h1","path":"D:/one"},
                    {"projectId":"one","label":"Same","hostId":"h2","path":"D:/two"},
                    {"projectId":"empty","label":"Empty","hostId":"h1"},
                    {"projectId":"unassigned","label":"Unassigned","hostId":null,"path":null}
                ]}),
                "list_projects" => {
                    return Box::pin(async { Err(BridgeError::Unavailable("legacy".into())) })
                }
                "list_threads" if self.legacy || args.get("mode").is_none() => {
                    json!({"pinnedThreads":[row(1,json!("wrong-recent"),"h1")],"threads":[]})
                }
                "list_threads" if args.get("cursor").is_none() => {
                    json!({"threads":[row(1,json!("one"),"h1"),row(2,Value::Null,"h1")],"nextCursor":"two"})
                }
                "list_threads" if args["cursor"] == "two" => {
                    json!({"threads":[row(1,json!("one"),"h2"),row(3,json!("missing"),"h2")],"nextCursor":self.repeats.then_some("two")})
                }
                _ => panic!("unexpected request"),
            };
            Box::pin(async move {
                Ok(ToolCallOutcome {
                    success: true,
                    text: Some(value.to_string()),
                })
            })
        }
    }

    fn fixture(legacy: bool, repeats: bool) -> Fixture {
        Fixture {
            calls: Mutex::default(),
            legacy,
            repeats,
        }
    }

    async fn load(fixture: &Fixture) -> WorkspaceCatalog {
        read_catalog(
            fixture,
            &BridgeCandidate {
                pipe: "pipe".into(),
                caller_thread_id: "caller".into(),
            },
            Instant::now() + BROWSE_TIMEOUT,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn groups_paginated_history_by_explicit_host_and_project_and_retains_empty() {
        let fixture = fixture(false, false);
        let catalog = load(&fixture).await;
        assert!(catalog.notices.is_empty());
        assert_eq!(
            catalog
                .groups
                .iter()
                .map(|g| (&g.kind, g.sessions.len()))
                .collect::<Vec<_>>(),
            vec![
                (&WorkspaceKind::CodexProject, 0),
                (&WorkspaceKind::CodexProject, 1),
                (&WorkspaceKind::CodexProject, 1),
                (&WorkspaceKind::CodexProject, 0),
                (&WorkspaceKind::NoProject, 1),
                (&WorkspaceKind::Unresolved, 1),
            ]
        );
        assert_ne!(catalog.groups[1].id, catalog.groups[2].id);
        assert_eq!(
            catalog.groups[1].sessions[0].thread_id,
            catalog.groups[2].sessions[0].thread_id
        );
        let calls = fixture.calls.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert!(calls.iter().any(|(method, args)| method == "list_threads"
            && args["cursor"] == "two"
            && args["source"] == "codex"));
    }

    #[tokio::test]
    async fn labels_legacy_response_and_looped_cursor_without_losing_results() {
        let legacy = load(&fixture(true, false)).await;
        assert_eq!(legacy.notices, ["projectRegistryUnavailable", "recentOnly"]);
        assert_eq!(legacy.groups[0].sessions.len(), 1);
        let repeated = load(&fixture(false, true)).await;
        assert_eq!(repeated.notices, ["historyPartial"]);
        assert_eq!(repeated.groups.len(), 6);
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires a live Codex desktop bridge"]
    async fn live_codex_pipe_workspace_catalog() {
        let catalog = list_codex_workspaces().await.expect("live connector");
        let registered = catalog
            .groups
            .iter()
            .filter(|group| group.kind == WorkspaceKind::CodexProject)
            .count();
        let sessions: usize = catalog
            .groups
            .iter()
            .map(|group| group.sessions.len())
            .sum();
        println!(
            "{registered} registered projects, {sessions} sessions; notices: {:?}",
            catalog.notices
        );
        assert!(registered > 0 && sessions > 0);
        assert!(!catalog.notices.contains(&"recentOnly"));
    }
}
