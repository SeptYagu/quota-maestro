use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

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
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceReport {
    pub workspace: String,
    pub sessions: Vec<WorkspaceSession>,
}

pub(crate) async fn pick_directory(app: AppHandle) -> Result<Option<PathBuf>, String> {
    let picked =
        tauri::async_runtime::spawn_blocking(move || app.dialog().file().blocking_pick_folder())
            .await
            .map_err(|_| "workspaceUnavailable")?;
    picked
        .map(|directory| {
            directory
                .into_path()
                .map_err(|_| "workspaceUnavailable".into())
        })
        .transpose()
}

pub(crate) fn workspace_key(path: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    let normalized = {
        let path = path.to_str()?.replace('/', "\\");
        if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}").to_lowercase()
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(&path).to_lowercase()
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
