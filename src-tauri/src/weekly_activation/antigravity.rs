use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::{
    antigravity::{
        discovery, live,
        shared::{PoolKind, Snapshot},
        workspace::inspect_workspace,
    },
    codex::reader::unix_now,
    commands::ProviderRuntime,
    weekly_window::ActivationWindow,
    workspace::workspace_key,
};

use super::{
    account_key, choose_model, effort_rank, normalized_efforts, valid_text, Delivery, Model,
    ResultState, Rule, Selection, Target,
};

async fn executable(source: &ProviderRuntime) -> Result<PathBuf, ResultState> {
    let settings = source.settings.lock().await.antigravity_cli_path.clone();
    let cli = tokio::task::spawn_blocking(move || discovery::cli_path(&settings))
        .await
        .ok()
        .flatten()
        .ok_or(ResultState::Unavailable)?;
    // Direct argument passing is required for arbitrary user messages on Windows.
    if cfg!(windows)
        && !cli
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(ResultState::Unavailable);
    }
    Ok(cli)
}

async fn capture(
    command: &mut tokio::process::Command,
    budget: Duration,
    before_spawn: &(dyn Fn() -> bool + Send + Sync),
) -> Result<Vec<u8>, bool> {
    if !before_spawn() {
        return Err(false);
    }
    let mut child = command.stderr(Stdio::null()).spawn().map_err(|_| false)?;
    #[cfg(windows)]
    let mut tree = live::ProcessTreeGuard::attach(&child);
    let stdout = child.stdout.take().ok_or(true)?;
    const CAP: u64 = 2 * 1024 * 1024;
    let ready = tokio::time::timeout(budget, async {
        let mut bytes = Vec::new();
        stdout
            .take(CAP + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| true)?;
        if bytes.len() as u64 > CAP || !child.wait().await.map_err(|_| true)?.success() {
            return Err(true);
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| true)?;
    #[cfg(windows)]
    if ready.is_ok() {
        if let Some(tree) = tree.as_mut() {
            tree.disarm();
        }
    }
    ready
}

async fn read_models(cli: &Path) -> Result<Vec<Model>, ResultState> {
    let mut command = live::local_cli_command(cli).map_err(|_| ResultState::Unavailable)?;
    let bytes = capture(command.arg("models"), Duration::from_secs(15), &|| true)
        .await
        .map_err(|_| ResultState::Unavailable)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ResultState::Unavailable)?;
    Ok(parse_models(text))
}

fn parse_models(text: &str) -> Vec<Model> {
    let mut models: Vec<Model> = Vec::new();
    // agy's catalog names the exact effort-bound model variants. Only offer
    // variants we can verify independently in the headless init receipt.
    for (id, label) in text.lines().filter_map(|line| line.split_once('\t')) {
        let (base, effort) = match id.trim().rsplit_once('-') {
            Some((base, effort))
                if effort_rank(effort).is_some_and(|rank| (2..=6).contains(&rank)) =>
            {
                (base, effort)
            }
            _ => continue,
        };
        if !base
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || !valid_text(base, 128)
        {
            continue;
        }
        if let Some(existing) = models.iter_mut().find(|model| model.id == base) {
            existing.efforts.push(effort.into());
        } else {
            let label = label
                .trim()
                .rsplit_once(" (")
                .map_or(label.trim(), |(name, _)| name);
            models.push(Model {
                id: base.into(),
                label: if valid_text(label, 160) { label } else { base }.into(),
                efforts: vec![effort.into()],
                cost_rank: if base.contains("flash-lite") {
                    Some(0)
                } else if base.contains("flash") {
                    Some(1)
                } else {
                    None
                },
            });
        }
    }
    for model in &mut models {
        model.efforts = normalized_efforts(std::mem::take(&mut model.efforts));
    }
    models
}

pub(super) async fn models(source: &ProviderRuntime) -> Result<Vec<Model>, ResultState> {
    read_models(&executable(source).await?).await
}

async fn cli_target(cli: &Path, target: &Target) -> Result<(), ResultState> {
    // Check the exact absolute workspace over ACP, then verify the same ID is
    // an idle CLI conversation. Imported clones have their own separate ID.
    if crate::pause_control::looks_like_thread_id(&target.session) {
        let report = inspect_workspace(cli, &target.workspace)
            .await
            .map_err(|_| ResultState::Unavailable)?;
        if report
            .sessions
            .iter()
            .any(|row| row.thread_id == target.session)
        {
            let mut command = live::local_cli_command(cli).map_err(|_| ResultState::Unavailable)?;
            let args = ["conversations", "list", "--limit", "0"];
            let bytes = capture(
                command.current_dir(&target.workspace).args(args),
                Duration::from_secs(15),
                &|| true,
            )
            .await
            .map_err(|_| ResultState::Unavailable)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| ResultState::Unavailable)?;
            if text.lines().any(|line| {
                let columns = line.split_whitespace().collect::<Vec<_>>();
                columns.first().copied() == Some(target.session.as_str())
                    && columns.get(5).copied() == Some("idle")
            }) {
                return Ok(());
            }
        }
    }
    Err(ResultState::TargetUnavailable)
}

async fn fresh_quota(cli: &Path) -> Result<Snapshot, ResultState> {
    live::weekly_activation_quota(cli, unix_now())
        .await
        .map_err(|_| ResultState::Unavailable)
}

pub(super) async fn verify_target(
    source: &ProviderRuntime,
    target: &Target,
) -> Result<String, String> {
    let cli = executable(source).await.map_err(|_| "cliUnavailable")?;
    cli_target(&cli, target)
        .await
        .map_err(|_| "targetUnavailable")?;
    let quota = fresh_quota(&cli).await.map_err(|_| "accountUnavailable")?;
    quota.account_id.ok_or_else(|| "accountUnavailable".into())
}

fn resolved_model_pool(snapshot: &Snapshot, model: &Model) -> Option<PoolKind> {
    let mut probe = snapshot.clone();
    probe.active_model_id = Some(model.id.clone());
    probe.active_model_name = None;
    Some(snapshot.resolve_pool(probe.detected_pool()?))
}

pub(super) struct Prepared {
    pub selection: Selection,
    cli: PathBuf,
    target: Target,
}

pub(super) async fn prepare(
    source: &ProviderRuntime,
    window: &ActivationWindow,
    rule: &Rule,
) -> Result<Prepared, ResultState> {
    let settings = source.settings.lock().await;
    if !settings.antigravity_live_polling {
        return Err(ResultState::Unavailable);
    }
    let selected_pool = settings.antigravity_pool;
    drop(settings);

    let target = rule
        .preferences
        .target
        .as_ref()
        .ok_or(ResultState::TargetUnavailable)?;
    let account_hash = account_key(&window.account);
    if rule.target_account.as_deref() != Some(account_hash.as_str()) {
        return Err(ResultState::TargetUnavailable);
    }
    let cli = executable(source).await?;
    let quota = fresh_quota(&cli).await?;
    let pool = if selected_pool == PoolKind::Auto {
        quota.detected_pool().ok_or(ResultState::Unavailable)?
    } else {
        selected_pool
    };
    let effective = quota.resolve_pool(pool);
    if quota.account_id.as_deref() != Some(window.account.as_str())
        || effective.key() != window.pool
    {
        return Err(ResultState::Unavailable);
    }
    cli_target(&cli, target).await?;
    let mut models = read_models(&cli).await?;
    models.retain(|model| resolved_model_pool(&quota, model) == Some(effective));
    let selection = choose_model(&models, &rule.preferences.model, Some(&target.effort))?;
    Ok(Prepared {
        selection,
        cli,
        target: target.clone(),
    })
}

impl Prepared {
    pub async fn deliver(self, may_submit: &(dyn Fn() -> bool + Send + Sync)) -> Delivery {
        let mut command = match live::local_cli_command(&self.cli) {
            Ok(command) => command,
            Err(_) => return Delivery::new(ResultState::Unavailable),
        };
        let variant = format!("{}-{}", self.selection.model, self.selection.effort);
        command.current_dir(&self.target.workspace).args([
            "--conversation",
            &self.target.session,
            "--model",
            &variant,
            "--effort",
            &self.selection.effort,
            "--disable-slash-commands",
            "--settings",
            r#"{"useG1Credits":false}"#,
            "--output-format",
            "stream-json",
            "--print-timeout",
            "50s",
            "--print",
            &self.target.message,
        ]);
        match capture(&mut command, Duration::from_secs(55), may_submit).await {
            Ok(bytes) if accepted(&bytes, &self.target, &variant) => {
                Delivery::new(ResultState::Sent)
            }
            Err(false) => Delivery::new(ResultState::Unavailable),
            _ => Delivery::new(ResultState::Unknown),
        }
    }
}

fn accepted(stdout: &[u8], target: &Target, variant: &str) -> bool {
    let Ok(text) = std::str::from_utf8(stdout) else {
        return false;
    };
    let mut init = false;
    let mut result = false;
    for row in text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        match row["event"].as_str() {
            Some("init") => {
                if init
                    || row["conversation_id"] != target.session
                    || row["init"]["model"] != variant
                    || row["init"]["cwd"]
                        .as_str()
                        .and_then(|cwd| workspace_key(Path::new(cwd)))
                        != workspace_key(&target.workspace)
                {
                    return false;
                }
                init = true;
            }
            Some("result") => {
                if result
                    || !init
                    || row["result"]["conversation_id"] != target.session
                    || row["result"]["status"] != "SUCCESS"
                {
                    return false;
                }
                result = true;
            }
            _ => {}
        }
    }
    init && result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_variant_and_original_session_are_required() {
        let workspace = if cfg!(windows) {
            r"C:\quota\test"
        } else {
            "/quota/test"
        };
        let target = Target {
            workspace: PathBuf::from(workspace),
            session: "00000001-0000-0000-0000-000000000000".into(),
            message: "hi".into(),
            effort: "low".into(),
        };
        let variant = "gemini-4-hydrogen-low";
        let init = json!({"event":"init","conversation_id":target.session,"init":{"model":variant,"cwd":workspace}});
        let result = json!({"event":"result","result":{"conversation_id":target.session,"status":"SUCCESS"}});
        assert!(accepted(
            format!("{init}\n{result}").as_bytes(),
            &target,
            variant
        ));
        assert!(!accepted(
            format!("{init}\n{result}").as_bytes(),
            &target,
            "gemini-4-hydrogen-high"
        ));
        let bad = json!({"event":"result","result":{"conversation_id":"clone","status":"SUCCESS"}});
        assert!(!accepted(
            format!("{init}\n{bad}").as_bytes(),
            &target,
            variant
        ));
    }

    #[test]
    fn catalog_supports_only_explicit_effort_variants_and_sorts_their_efforts() {
        let models = parse_models(
            "gemini-4-hydrogen-high\tGemini 4 Hydrogen (High)\n\
             gemini-4-hydrogen-low\tGemini 4 Hydrogen (Low)\n\
             model-without-an-effort\tUnknown",
        );
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gemini-4-hydrogen");
        assert_eq!(models[0].efforts, ["low", "high"]);
    }
}
