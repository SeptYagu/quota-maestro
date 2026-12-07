use std::path::{Component, Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SessionStatus {
    Active,
    Idle,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceSession {
    pub thread_id: String,
    pub host_id: Option<String>,
    pub title: Option<String>,
    pub status: Option<SessionStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_workspace: Option<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceCatalog {
    pub groups: Vec<WorkspaceGroup>,
    pub notices: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceGroup {
    pub id: String,
    pub kind: WorkspaceKind,
    pub label: Option<String>,
    pub paths: Vec<String>,
    pub host: Option<String>,
    pub sessions: Vec<WorkspaceSession>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WorkspaceKind {
    CodexProject,
    DesktopProject,
    CliDirectory,
    NoProject,
    Unresolved,
}

impl WorkspaceGroup {
    pub(crate) fn new(id: String, kind: WorkspaceKind) -> Self {
        Self {
            id,
            kind,
            label: None,
            paths: Vec::new(),
            host: None,
            sessions: Vec::new(),
        }
    }
}

pub(crate) fn clean(value: &str, limit: usize) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && !value.chars().any(char::is_control))
        .then(|| value.chars().take(limit).collect())
}

pub(crate) fn workspace_key(path: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let normalized = {
        let path = path.to_str()?.replace('/', "\\").to_lowercase();
        if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
            format!(r"\\{unc}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(&path).to_string()
        }
    };
    #[cfg(windows)]
    let path = Path::new(&normalized);
    if !path.is_absolute() {
        return None;
    }
    let components = path.components();
    // Compare the reported namespace without opening paths in a provider reply.
    if components.clone().any(|part| part == Component::ParentDir) {
        return None;
    }
    Some(components.collect())
}
