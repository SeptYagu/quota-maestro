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
        shared::{PoolKind, Snapshot, WeeklyStatusLine, WEEKLY_PROOF_PATH_ENV},
        workspace::inspect_workspace,
    },
    codex::reader::unix_now,
    commands::ProviderRuntime,
    weekly_window::{ActivationWindow, Reading},
    workspace::workspace_key,
};

use super::{
    account_key, choose_model, effort_rank, normalized_efforts, valid_text, Delivery, Model,
    ResultState, Rule, Selection, Target, VerifiedTarget,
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
            return cli_idle(cli, target).await;
        }
    }
    Err(ResultState::TargetUnavailable)
}

async fn cli_idle(cli: &Path, target: &Target) -> Result<(), ResultState> {
    let mut command = live::local_cli_command(cli).map_err(|_| ResultState::Unavailable)?;
    let bytes = capture(
        command
            .current_dir(&target.workspace)
            .args(["conversations", "list", "--limit", "0"]),
        Duration::from_secs(15),
        &|| true,
    )
    .await
    .map_err(|_| ResultState::Unavailable)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ResultState::Unavailable)?;
    if text.lines().any(|line| {
        let mut columns = line.split_whitespace();
        columns.next() == Some(target.session.as_str()) && columns.nth(4) == Some("idle")
    }) {
        Ok(())
    } else {
        Err(ResultState::TargetUnavailable)
    }
}

struct ProofFile(PathBuf);

impl Drop for ProofFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn active_statusline(
    cli: &Path,
    bridge: &Path,
    runtime: &Path,
    target: &Target,
    live_quota: &Snapshot,
    pool: PoolKind,
) -> Option<Snapshot> {
    if !bridge.is_file() {
        return None;
    }
    let name = format!("agy-weekly-{}", uuid::Uuid::new_v4());
    std::fs::create_dir_all(runtime).ok()?;
    let proof = ProofFile(runtime.join(format!("{name}.json")));
    let mut process = live::local_cli_command(cli).ok()?;
    #[cfg(windows)]
    let (_script, command) = {
        let filename = format!("{name}.cmd");
        let script = ProofFile(runtime.join(&filename));
        std::fs::write(
            &script.0,
            b"@echo off\r\n\"%QUOTA_MAESTRO_AGY_PROBE_BRIDGE%\" weekly-sample\r\n",
        )
        .ok()?;
        let inherited_path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(runtime.to_path_buf()).chain(std::env::split_paths(&inherited_path)),
        )
        .ok()?;
        // A private filename lets agy's cmd runner find the script even when
        // the runtime directory contains spaces or non-ASCII characters.
        process
            .env("PATH", path)
            .env("NoDefaultCurrentDirectoryInExePath", "1");
        (script, filename)
    };
    #[cfg(not(windows))]
    let command = r#""$QUOTA_MAESTRO_AGY_PROBE_BRIDGE" weekly-sample"#;
    let settings = serde_json::json!({
        "statusLine": { "type": "command", "command": command, "enabled": true },
        "useG1Credits": false
    });
    // The interactive /usage command enables the documented status callback.
    // Keep its terminal streams private and never answer a prompt.
    let mut child = process
        .current_dir(&target.workspace)
        .args([
            "--conversation",
            &target.session,
            "--prompt-interactive",
            "/usage",
            "--settings",
        ])
        .arg(settings.to_string())
        .env("QUOTA_MAESTRO_AGY_PROBE_BRIDGE", bridge)
        .env(WEEKLY_PROOF_PATH_ENV, &proof.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    #[cfg(windows)]
    let _tree = live::ProcessTreeGuard::attach(&child);
    let qualified = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(sample) = agent_bridge::read_json(&proof.0)
                .and_then(|sample| matching_statusline(sample, live_quota, target, pool))
            {
                return Some(sample);
            }
            if child.try_wait().ok()?.is_some() {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .ok()
    .flatten();
    let _ = child.kill().await;
    qualified
}

fn effective_pool(quota: &Snapshot, pool: PoolKind) -> Option<PoolKind> {
    let selection = if pool == PoolKind::Auto {
        quota.detected_pool()?
    } else {
        pool
    };
    Some(quota.resolve_pool(selection))
}

fn matching_statusline(
    proof: WeeklyStatusLine,
    live: &Snapshot,
    target: &Target,
    pool: PoolKind,
) -> Option<Snapshot> {
    let workspace = workspace_key(&target.workspace)?;
    if proof.session != target.session
        || workspace_key(&proof.workspace).as_ref() != Some(&workspace)
        || !(0..=30).contains(&proof.quota.captured_at.saturating_sub(live.captured_at))
        || live
            .account_id
            .as_ref()
            .is_some_and(|account| proof.quota.account_id.as_ref() != Some(account))
    {
        return None;
    }
    let pool = effective_pool(&proof.quota, pool)?;
    if live.resolve_pool(pool) != pool {
        return None;
    }
    let current = live.windows_for(pool).weekly?;
    let verified = proof.quota.windows_for(pool).weekly?;
    let deadline = verified.resets_at?;
    // The CLI rounds the status callback's fraction to six decimals.
    (current.resets_at == Some(deadline)
        && deadline > proof.quota.captured_at
        && (current.used_percent - verified.used_percent).abs() <= 0.0001)
        .then_some(proof.quota)
}

async fn fresh_quota(
    cli: &Path,
    runtime: &Path,
    target: &Target,
    pool: PoolKind,
) -> Result<Snapshot, ResultState> {
    let quota = live::weekly_activation_quota(cli, &target.workspace, unix_now())
        .await
        .map_err(|_| ResultState::Unavailable)?;
    if quota.account_id.is_some() && effective_pool(&quota, pool).is_some() {
        return Ok(quota);
    }
    cli_idle(cli, target).await?;
    let bridge = crate::antigravity::install::bridge_path().ok_or(ResultState::Unavailable)?;
    active_statusline(cli, &bridge, runtime, target, &quota, pool)
        .await
        .ok_or(ResultState::Unavailable)
}

pub(super) async fn verify_target(
    source: &ProviderRuntime,
    target: &Target,
    model: &str,
) -> Result<(String, VerifiedTarget), String> {
    let pool = source.settings.lock().await.antigravity_pool;
    let cli = executable(source).await.map_err(|_| "cliUnavailable")?;
    cli_target(&cli, target)
        .await
        .map_err(|_| "targetUnavailable")?;
    let quota = fresh_quota(&cli, source.config_manager.runtime_dir(), target, pool)
        .await
        .map_err(|_| "accountUnavailable")?;
    let pool = effective_pool(&quota, pool).ok_or("accountUnavailable")?;
    if quota
        .windows_for(pool)
        .weekly
        .and_then(|window| window.resets_at)
        .is_none_or(|deadline| deadline <= quota.captured_at)
    {
        return Err("accountUnavailable".into());
    }
    let selection = selection(&cli, &quota, pool, model, &target.effort)
        .await
        .map_err(|_| "modelUnavailable")?;
    Ok((
        quota.account_id.ok_or("accountUnavailable")?,
        VerifiedTarget { pool, selection },
    ))
}

pub(super) async fn observe_target(
    source: &ProviderRuntime,
    target: &Target,
    pool: PoolKind,
) -> Option<(i64, Reading)> {
    let cli = executable(source).await.ok()?;
    let quota = fresh_quota(&cli, source.config_manager.runtime_dir(), target, pool)
        .await
        .ok()?;
    Some((quota.captured_at, Reading::antigravity(&quota, pool)?))
}

fn resolved_model_pool(snapshot: &Snapshot, model: &Model) -> Option<PoolKind> {
    let mut probe = snapshot.clone();
    probe.active_model_id = Some(model.id.clone());
    probe.active_model_name = None;
    Some(snapshot.resolve_pool(probe.detected_pool()?))
}

async fn selection(
    cli: &Path,
    quota: &Snapshot,
    pool: PoolKind,
    model: &str,
    effort: &str,
) -> Result<Selection, ResultState> {
    let mut models = read_models(cli).await?;
    models.retain(|model| resolved_model_pool(quota, model) == Some(pool));
    choose_model(&models, model, Some(effort))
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
    if rule.target_account.as_deref() != Some(account_hash.as_str())
        || rule
            .verified_target
            .as_ref()
            .is_none_or(|target| target.pool.key() != window.pool)
    {
        return Err(ResultState::TargetUnavailable);
    }
    let cli = executable(source).await?;
    let quota = fresh_quota(
        &cli,
        source.config_manager.runtime_dir(),
        target,
        selected_pool,
    )
    .await?;
    let effective = effective_pool(&quota, selected_pool).ok_or(ResultState::Unavailable)?;
    if quota.account_id.as_deref() != Some(window.account.as_str())
        || effective.key() != window.pool
        || quota
            .windows_for(effective)
            .weekly
            .and_then(|reading| reading.resets_at)
            != Some(window.ends_at)
    {
        return Err(ResultState::Unavailable);
    }
    cli_target(&cli, target).await?;
    let selection = selection(
        &cli,
        &quota,
        effective,
        &rule.preferences.model,
        &target.effort,
    )
    .await?;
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

    #[test]
    fn statusline_requires_the_original_session_and_a_matching_live_weekly_bucket() {
        let workspace = PathBuf::from(if cfg!(windows) {
            r"C:\quota\test"
        } else {
            "/quota/test"
        });
        let target = Target {
            workspace: workspace.clone(),
            session: "00000001-0000-0000-0000-000000000000".into(),
            message: "hi".into(),
            effort: String::new(),
        };
        let now = 1_796_568_064;
        let deadline = now + 500_000;
        let mut line = json!({
            "product": "antigravity",
            "email": "test@example.com",
            "cwd": workspace,
            "conversation_id": target.session,
            "model": {"id": "gemini-4-hydrogen-low"},
            "quota": {"gemini-weekly": {"remaining_fraction": 0.960876, "reset_time": deadline}}
        });
        let live = crate::antigravity::shared::parse_usage_command(
            &json!({"num_turns": 0, "command": {"name": "usage", "data": {"groups": [
                {"buckets": [{"id": "gemini-weekly", "remaining_fraction": 0.960875988, "reset_time": deadline}]}
            ]}}}),
            now,
        )
        .unwrap();
        let matching = |value: &Value, at| {
            WeeklyStatusLine::parse(value, at)
                .and_then(|sample| matching_statusline(sample, &live, &target, PoolKind::Auto))
        };
        let matched = matching(&line, now + 2).unwrap();
        assert_eq!(matched.account_id.as_deref(), Some("test@example.com"));
        assert!(matching(&line, now + 31).is_none());
        line["tool_confirmation_pending"] = true.into();
        assert!(matching(&line, now + 2).is_none());
        line["tool_confirmation_pending"] = false.into();
        line["conversation_id"] = "another-session".into();
        assert!(matching(&line, now + 2).is_none());
        line["conversation_id"] = target.session.clone().into();
        line["quota"]["gemini-weekly"]["reset_time"] = (deadline + 1).into();
        assert!(matching(&line, now + 2).is_none());
    }

    #[tokio::test]
    #[ignore = "reads the selected real Antigravity CLI conversation using the compiled bridge"]
    async fn real_statusline_verifies_the_account_and_original_session() {
        let env_path = |name| PathBuf::from(std::env::var_os(name).expect(name));
        let cli = env_path("QUOTA_MAESTRO_TEST_AGY");
        let bridge = env_path("QUOTA_MAESTRO_TEST_AGY_BRIDGE");
        let target = Target {
            workspace: env_path("QUOTA_MAESTRO_TEST_WORKSPACE"),
            session: std::env::var("QUOTA_MAESTRO_TEST_AGY_SESSION").unwrap(),
            message: "hi".into(),
            effort: String::new(),
        };
        cli_target(&cli, &target)
            .await
            .expect("idle original conversation");
        let live = live::weekly_activation_quota(&cli, &target.workspace, unix_now())
            .await
            .expect("live /usage");
        let proof = active_statusline(
            &cli,
            &bridge,
            &std::env::temp_dir(),
            &target,
            &live,
            PoolKind::Auto,
        )
        .await
        .expect("verified authenticated statusline and matching live weekly bucket");
        let pool = effective_pool(&proof, PoolKind::Auto).unwrap();
        let selected = selection(&cli, &proof, pool, "", "")
            .await
            .expect("available model and effort");
        assert!(proof.account_id.is_some());
        cli_target(&cli, &target)
            .await
            .expect("the same original conversation is still idle");
        println!("Original session and authenticated weekly bucket verified; pool={}, model={}, effort={}",
            pool.key(), selected.model, selected.effort);
    }
}
