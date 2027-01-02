//! Opt-in delivery after a verified rollover. The claim survives a crash between
//! submitting a prompt and receiving its reply.
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::{
    antigravity::shared::PoolKind,
    codex::reader::unix_now,
    commands::{AppState, ProviderRuntime},
    config::Provider,
    weekly_window::ActivationWindow,
};

mod antigravity;
mod codex;
mod dsh;

const KEEP_SECONDS: i64 = 8 * 24 * 60 * 60;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Preferences {
    enabled: bool,
    model: String,
    target: Option<Target>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Target {
    workspace: PathBuf,
    session: String,
    message: String,
    effort: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
struct Rule {
    preferences: Preferences,
    enabled_at: i64,
    target_account: Option<String>,
    #[serde(default)]
    verified_target: Option<VerifiedTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Binding {
    scope: String,
    host: String,
    session: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum ResultState {
    Submitted,
    Sent,
    Unknown,
    Unavailable,
    TargetUnavailable,
    ModelUnavailable,
}

impl ResultState {
    fn definitely_not_submitted(self) -> bool {
        matches!(self, Self::Unavailable | Self::ModelUnavailable)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Attempt {
    request_id: Uuid,
    ends_at: i64,
    #[serde(default)]
    recorded_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detected_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_hint: Option<String>,
    status: ResultState,
    model: String,
    effort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_proof: Option<RetryProof>,
}

/// Keep the original target and prompt out of receipts. The selected model and
/// effort already live on Attempt, but one CLI model can have several variants.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct RetryProof {
    rule_digest: String,
    variant: String,
}

impl Rule {
    fn message_key(&self) -> Option<String> {
        let target = self.preferences.target.as_ref()?;
        let data = serde_json::to_vec(&(&target.session, &target.message)).ok()?;
        Some(format!("{:x}", Sha256::digest(data)))
    }

    fn account_tag(&self) -> Option<String> {
        self.target_account.as_deref()?.get(..8).map(str::to_owned)
    }

    fn target_hint(&self) -> Option<String> {
        let session = &self.preferences.target.as_ref()?.session;
        let tail: String = session.chars().skip(session.chars().count().saturating_sub(8)).collect();
        Some(format!("#{} · …{tail}", self.account_tag()?))
    }

    fn auto_eligible(&self, provider: Provider, window: &ActivationWindow) -> bool {
        provider != Provider::Antigravity || window.message_key.as_ref()
            .is_some_and(|key| self.message_key().as_ref() == Some(key))
    }

    fn retry_digest(&self) -> Result<String, &'static str> {
        let payload = serde_json::to_vec(&(
            &self.preferences,
            &self.target_account,
            &self.verified_target,
        ))
        .map_err(|_| "retryChanged")?;
        Ok(format!("{:x}", Sha256::digest(payload)))
    }
}

impl Attempt {
    fn matches_rule(&self, rule: &Rule) -> bool {
        self.retry_proof.as_ref().is_some_and(|proof| {
            rule.retry_digest()
                .is_ok_and(|digest| digest == proof.rule_digest)
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Saved {
    rules: BTreeMap<String, Rule>,
    bindings: BTreeMap<String, Binding>,
    attempts: BTreeMap<String, Attempt>,
    last: BTreeMap<String, Attempt>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct View {
    preferences: Preferences,
    session: Option<String>,
    last: Option<Attempt>,
    retry_matches: bool,
    account_tag: Option<String>,
    verified_target: Option<VerifiedTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Model {
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    pub cost_rank: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum ModelAvailability {
    Available,
    OtherPool,
    Unverified,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogEntry {
    #[serde(flatten)]
    model: Model,
    availability: ModelAvailability,
    fixed_effort: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Selection {
    model: String,
    effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct VerifiedTarget {
    pool: PoolKind,
    #[serde(flatten)]
    selection: Selection,
}

fn choose_model(
    models: &[Model],
    preference: &str,
    effort: Option<&str>,
) -> Result<Selection, ResultState> {
    let model = if preference.is_empty() {
        models
            .iter()
            .min_by_key(|model| match model.cost_rank {
                Some(rank) => (0, rank),
                None if matches!(model.id.as_str(), "gpt-6-luna" | "gpt-5.6-luna") => (1, 0),
                None => (2, 0),
            })
    } else {
        models.iter().find(|model| model.id == preference)
    }
    .ok_or(ResultState::ModelUnavailable)?;
    let selected_effort = match effort.filter(|value| !value.is_empty()) {
        Some(value) => model.efforts.iter().find(|item| item.as_str() == value),
        None => model.efforts.first(),
    }
    .ok_or(ResultState::ModelUnavailable)?;
    Ok(Selection {
        model: model.id.clone(),
        effort: selected_effort.clone(),
    })
}

pub(crate) fn effort_rank(effort: &str) -> Option<u8> {
    Some(match effort {
        "none" => 0,
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        "ultra" => 7,
        _ => return None,
    })
}

fn normalized_efforts(mut efforts: Vec<String>) -> Vec<String> {
    efforts.retain(|effort| effort_rank(effort).is_some());
    efforts.sort_by_key(|effort| effort_rank(effort));
    efforts.dedup();
    efforts
}

fn valid_text(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

fn scope_key(provider: Provider, window: &ActivationWindow) -> String {
    let account_pool =
        Sha256::digest([window.account.as_bytes(), &[0], window.pool.as_bytes()].concat());
    format!("{}:{account_pool:x}", provider.key())
}

fn account_key(account: &str) -> String {
    format!("{:x}", Sha256::digest(account.as_bytes()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ConfigurationIntent {
    id: Uuid,
    enabled: bool,
}

struct ServiceState {
    saved: Option<Saved>,
    configuration: [Option<ConfigurationIntent>; Provider::ALL.len()],
}

pub(crate) struct Service {
    path: PathBuf,
    state: Mutex<ServiceState>,
    gates: [tokio::sync::Mutex<()>; Provider::ALL.len()],
}

fn competing_rule(provider: Provider) -> Option<Provider> {
    match provider {
        Provider::Codex => Some(Provider::Dsh),
        Provider::Dsh => Some(Provider::Codex),
        _ => None,
    }
}

impl Service {
    pub(crate) fn new(dir: &Path) -> Self {
        let path = dir.join("weekly-activation.json");
        let saved = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).ok(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Saved::default()),
            Err(_) => None,
        };
        Self {
            path,
            state: Mutex::new(ServiceState {
                saved,
                configuration: Default::default(),
            }),
            gates: Default::default(),
        }
    }

    fn update<T>(
        &self,
        change: impl FnOnce(&mut Saved) -> Result<Option<T>, &'static str>,
    ) -> Result<Option<T>, String> {
        self.update_checked(None, change)
    }

    fn update_checked<T>(
        &self,
        intent: Option<(Provider, ConfigurationIntent)>,
        change: impl FnOnce(&mut Saved) -> Result<Option<T>, &'static str>,
    ) -> Result<Option<T>, String> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((provider, expected)) = intent {
            if guard.configuration[provider.index() as usize] != Some(expected) {
                return Err("superseded".into());
            }
        }
        let mut next = guard.saved.as_ref().ok_or("storageUnavailable")?.clone();
        let Some(value) = change(&mut next)? else {
            return Ok(None);
        };
        agent_bridge::write_json_atomic(&self.path, &next).map_err(|_| "storageUnavailable")?;
        guard.saved = Some(next);
        Ok(Some(value))
    }

    fn begin_configuration(&self, provider: Provider, enabled: bool) -> Uuid {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let id = Uuid::new_v4();
        guard.configuration[provider.index() as usize] = Some(ConfigurationIntent { id, enabled });
        if let Some(other) = enabled.then(|| competing_rule(provider)).flatten() {
            let other = &mut guard.configuration[other.index() as usize];
            if other.is_some_and(|intent| intent.enabled) {
                *other = None;
            }
        }
        id
    }

    fn is_current_configuration(&self, provider: Provider, expected: ConfigurationIntent) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .configuration[provider.index() as usize]
            == Some(expected)
    }

    fn inspect<T>(&self, read: impl FnOnce(&Saved) -> T) -> Result<T, String> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .saved
            .as_ref()
            .map(read)
            .ok_or_else(|| "storageUnavailable".into())
    }

    fn view(&self, provider: Provider) -> Result<View, String> {
        let key = provider.key();
        self.inspect(|saved| View {
            preferences: saved
                .rules
                .get(key)
                .map(|rule| rule.preferences.clone())
                .unwrap_or_default(),
            session: saved
                .bindings
                .get(key)
                .map(|binding| binding.session.clone()),
            verified_target: saved
                .rules
                .get(key)
                .and_then(|rule| rule.verified_target.clone()),
            account_tag: saved.rules.get(key).and_then(Rule::account_tag),
            retry_matches: provider == Provider::Antigravity
                && saved
                    .last
                    .get(key)
                    .zip(saved.rules.get(key))
                    .is_some_and(|(attempt, rule)| attempt.matches_rule(rule)),
            last: saved.last.get(key).cloned().map(|mut attempt| {
                attempt.retry_proof = None;
                if attempt.status == ResultState::Submitted {
                    attempt.status = ResultState::Unknown;
                }
                attempt
            }),
        })
    }

    fn rule(&self, provider: Provider) -> Option<Rule> {
        self.inspect(|saved| saved.rules.get(provider.key()).cloned())
            .ok()
            .flatten()
    }

    pub(crate) fn antigravity_message_key(&self) -> Option<String> {
        self.rule(Provider::Antigravity).filter(|rule| rule.preferences.enabled)?.message_key()
    }

    /// Both paths run under the source commit gate. A confirmed switch cannot
    /// be undone by returning to the old source, even before the next poll.
    pub(crate) fn reconcile_antigravity(&self, account: &str, pool: &str) {
        self.invalidate_antigravity_if(|rule| {
            rule.target_account.as_deref() != Some(account_key(account).as_str())
                || rule.verified_target.as_ref().is_none_or(|target| target.pool.key() != pool)
        });
    }

    pub(crate) fn antigravity_source_changed(&self, selection: PoolKind, cli_changed: bool) {
        self.invalidate_antigravity_if(|rule| {
            cli_changed || rule.verified_target.as_ref().is_some_and(|target| match selection {
                // Resolve Auto and possibly shared Argon from the next trusted sample.
                PoolKind::Auto => false,
                PoolKind::Argon => target.pool == PoolKind::ThirdParty,
                pool => target.pool != pool,
            })
        });
    }

    fn invalidate_antigravity_if(&self, changed: impl FnOnce(&Rule) -> bool) {
        let provider = Provider::Antigravity;
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(saved) = state.saved.as_mut() else { return };
        let Some(rule) = saved.rules.get_mut(provider.key()) else { return };
        if !rule.preferences.enabled || !changed(rule) {
            return;
        }
        rule.preferences.enabled = false;
        if let Some(target) = rule.preferences.target.as_mut() {
            target.session.clear();
        }
        rule.target_account = None;
        rule.verified_target = None;
        if agent_bridge::write_json_atomic(&self.path, &*saved).is_err() {
            // Keep the in-memory rule disabled even when storage is unavailable.
            eprintln!("Could not persist the invalidated Antigravity binding");
        }
        state.configuration[provider.index() as usize] = None;
    }

    fn antigravity_probe_rule(&self) -> Option<(Rule, Option<ConfigurationIntent>)> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let provider = Provider::Antigravity;
        let rule = guard.saved.as_ref()?.rules.get(provider.key())?.clone();
        Some((rule, guard.configuration[provider.index() as usize]))
    }

    #[cfg(test)]
    fn set_rule(
        &self,
        provider: Provider,
        preferences: Preferences,
        target_binding: Option<(String, VerifiedTarget)>,
    ) -> Result<View, String> {
        let id = self.begin_configuration(provider, preferences.enabled);
        self.commit_configuration(provider, id, preferences, target_binding)
    }

    fn commit_configuration(
        &self,
        provider: Provider,
        id: Uuid,
        preferences: Preferences,
        target_binding: Option<(String, VerifiedTarget)>,
    ) -> Result<View, String> {
        let key = provider.key();
        let intent = ConfigurationIntent {
            id,
            enabled: preferences.enabled,
        };
        let (target_account, verified_target) = match target_binding {
            Some((account, verified)) => (Some(account), Some(verified)),
            None => (None, None),
        };
        self.update_checked(Some((provider, intent)), |saved| {
            let previous = saved.rules.get(key);
            if previous.is_some_and(|rule| {
                rule.preferences == preferences
                    && rule.target_account == target_account
                    && rule.verified_target == verified_target
            }) {
                return Ok(None);
            }
            let enabled_at = previous
                .filter(|rule| {
                    rule.preferences.enabled
                        && preferences.enabled
                        && rule.target_account == target_account
                        && rule.verified_target.as_ref().map(|target| target.pool)
                            == verified_target.as_ref().map(|target| target.pool)
                        && match (&rule.preferences.target, &preferences.target) {
                            (None, None) => true,
                            (Some(old), Some(new)) => {
                                old.session == new.session
                                    && crate::workspace::workspace_key(&old.workspace)
                                        == crate::workspace::workspace_key(&new.workspace)
                            }
                            _ => false,
                        }
                })
                .map_or_else(|| unix_now().saturating_add(1), |rule| rule.enabled_at);
            if preferences.enabled {
                if let Some(previous) =
                    competing_rule(provider).and_then(|other| saved.rules.get_mut(other.key()))
                {
                    previous.preferences.enabled = false;
                }
            }
            saved.rules.insert(
                key.into(),
                Rule {
                    preferences,
                    enabled_at,
                    target_account,
                    verified_target,
                },
            );
            Ok(Some(()))
        })?;
        self.view(provider)
    }

    fn set_local_model(&self, provider: Provider, model: String) -> Result<View, String> {
        if competing_rule(provider).is_none() {
            return Err("sourceUnsupported".into());
        }
        if !model.is_empty() && !valid_text(&model, 256) {
            return Err("modelUnavailable".into());
        }
        self.update(|saved| {
            let rule = saved.rules.entry(provider.key().into()).or_default();
            if rule.preferences.model == model {
                return Ok(None);
            }
            // Model picks never implicitly change the local/DSH switch.
            rule.preferences.model = model;
            Ok(Some(()))
        })?;
        self.view(provider)
    }

    fn claim(
        &self,
        provider: Provider,
        window: &ActivationWindow,
        rule: &Rule,
        selection: &Selection,
        variant: Option<&str>,
        repeat: Option<Uuid>,
    ) -> Result<Option<Uuid>, String> {
        self.update(|saved| {
            let key = provider.key();
            let scope = scope_key(provider, window);
            let previous = saved.attempts.get(&scope);
            if saved.rules.get(key) != Some(rule) || !can_claim(previous, window.cycle_id, repeat)
                || (repeat.is_none() && !rule.auto_eligible(provider, window))
            {
                return Ok(None);
            }
            let retry_proof = if provider == Provider::Antigravity {
                Some(RetryProof {
                    rule_digest: rule.retry_digest()?,
                    variant: variant.ok_or("retryChanged")?.to_owned(),
                })
            } else {
                None
            };
            if repeat.is_some()
                && !previous.is_some_and(|prior| {
                    prior.matches_rule(rule) &&
                        (prior.status.definitely_not_submitted() || (retry_proof.is_some()
                            && prior.retry_proof == retry_proof
                            && prior.model == selection.model
                            && prior.effort == selection.effort))
                })
            {
                return Err("retryChanged");
            }
            // The DSH bridge correlates pre-submission retries by cycle.
            let request_id = previous.filter(|prior| provider == Provider::Dsh
                && prior.ends_at == window.cycle_id && prior.status.definitely_not_submitted())
                .map_or_else(Uuid::new_v4, |prior| prior.request_id);
            let attempt = Attempt {
                detected_at: Some(window.detected_at),
                target_hint: rule.target_hint(),
                request_id,
                // Legacy receipts use endsAt as the cycle key, not the moving
                // deadline from the latest zero-usage poll.
                ends_at: window.cycle_id,
                recorded_at: unix_now(),
                status: ResultState::Submitted,
                model: selection.model.clone(),
                effort: selection.effort.clone(),
                retry_proof,
            };
            // An idle window's key can be older than its current deadline. A
            // claim on a different source must not evict that live receipt.
            let cutoff = unix_now().saturating_sub(KEEP_SECONDS);
            let prefix = format!("{key}:");
            saved
                .attempts
                .retain(|scope, attempt| !scope.starts_with(&prefix) || attempt.ends_at >= cutoff);
            saved.attempts.insert(scope, attempt.clone());
            saved.last.insert(key.into(), attempt);
            Ok(Some(request_id))
        })
    }

    fn finish(
        &self,
        provider: Provider,
        scope: &str,
        request_id: Uuid,
        delivery: Delivery,
    ) -> Result<(), String> {
        self.update(|saved| {
            let key = provider.key();
            let Some(attempt) = saved
                .attempts
                .get_mut(scope)
                .filter(|entry| entry.request_id == request_id)
            else {
                return Ok(None);
            };
            attempt.status = delivery.status;
            attempt.recorded_at = unix_now();
            saved.last.insert(key.into(), attempt.clone());
            if let Some((host, session)) = delivery.binding {
                saved.bindings.insert(
                    key.into(),
                    Binding {
                        scope: scope.into(),
                        host,
                        session,
                    },
                );
            }
            Ok(Some(()))
        })?;
        Ok(())
    }

    fn report(
        &self,
        provider: Provider,
        window: &ActivationWindow,
        rule: &Rule,
        status: ResultState,
    ) {
        let result = self.update(|saved| {
            let key = provider.key();
            if saved.rules.get(key) != Some(rule)
                || saved.last.get(key).is_some_and(|attempt| {
                    attempt.status == status && attempt.ends_at == window.cycle_id
                })
            {
                return Ok(None);
            }
            let retryable = provider == Provider::Antigravity && status.definitely_not_submitted();
            let attempt = Attempt {
                request_id: Uuid::new_v4(),
                ends_at: window.cycle_id,
                detected_at: Some(window.detected_at),
                target_hint: rule.target_hint(),
                recorded_at: unix_now(),
                status,
                model: rule.preferences.model.clone(),
                effort: String::new(),
                retry_proof: if retryable {
                    Some(RetryProof { rule_digest: rule.retry_digest()?, variant: String::new() })
                } else { None },
            };
            if retryable {
                let scope = scope_key(provider, window);
                if !can_claim(saved.attempts.get(&scope), window.cycle_id, None) {
                    return Ok(None);
                }
                saved.attempts.insert(scope, attempt.clone());
            }
            saved.last.insert(key.into(), attempt);
            Ok(Some(()))
        });
        if result.is_err() {
            eprintln!("Could not save weekly activation status");
        }
    }
}

struct Delivery {
    status: ResultState,
    binding: Option<(String, String)>,
}

impl Delivery {
    fn new(status: ResultState) -> Self {
        Self {
            status,
            binding: None,
        }
    }
}

fn supported(provider: Provider) -> Result<(), String> {
    match provider {
        Provider::Codex | Provider::Antigravity | Provider::Dsh => Ok(()),
        Provider::Claude | Provider::MiniMax => Err("sourceUnsupported".into()),
    }
}

#[tauri::command]
pub(crate) fn weekly_activation_status(
    state: tauri::State<'_, Arc<AppState>>,
    provider: Provider,
) -> Result<View, String> {
    supported(provider)?;
    state.services.weekly_activation.view(provider)
}

#[tauri::command]
pub(crate) async fn weekly_activation_models(
    state: tauri::State<'_, Arc<AppState>>,
    provider: Provider,
) -> Result<Vec<CatalogEntry>, String> {
    let state = state.inner().clone();
    supported(provider)?;
    let monitor = state.monitors.get(provider);
    let models = match provider {
        Provider::Codex => codex::models().await,
        Provider::Dsh => dsh::models(&monitor, None).await,
        Provider::Antigravity => return antigravity::models(&monitor).await,
        Provider::Claude | Provider::MiniMax => unreachable!(),
    };
    models
        .map(|models| {
            models
                .into_iter()
                .map(|model| CatalogEntry {
                    model,
                    availability: ModelAvailability::Available,
                    fixed_effort: false,
                })
                .collect()
        })
        .map_err(|_| "catalogUnavailable".into())
}

#[tauri::command]
pub(crate) fn begin_weekly_activation_edit<R: tauri::Runtime>(
    window: tauri::Window<R>,
    state: tauri::State<'_, Arc<AppState>>,
    provider: Provider,
    enabled: bool,
) -> Result<Uuid, String> {
    if window.label() != "settings" {
        return Err("sourceUnsupported".into());
    }
    supported(provider)?;
    Ok(state
        .services
        .weekly_activation
        .begin_configuration(provider, enabled))
}

#[tauri::command]
pub(crate) async fn set_local_weekly_model<R: tauri::Runtime>(
    window: tauri::Window<R>,
    state: tauri::State<'_, Arc<AppState>>,
    provider: Provider,
    model: String,
) -> Result<View, String> {
    if window.label() != "settings" {
        return Err("sourceUnsupported".into());
    }
    let source = state.monitors.get(provider);
    let _commit = source.source_commit.lock().await;
    state
        .services
        .weekly_activation
        .set_local_model(provider, model)
}

#[tauri::command]
pub(crate) async fn configure_weekly_activation<R: tauri::Runtime>(
    window: tauri::Window<R>,
    state: tauri::State<'_, Arc<AppState>>,
    provider: Provider,
    preferences: Preferences,
    intent: Uuid,
) -> Result<View, String> {
    if window.label() != "settings" {
        return Err("sourceUnsupported".into());
    }
    let state = state.inner().clone();
    supported(provider)?;
    let service = &state.services.weekly_activation;
    if !service.is_current_configuration(
        provider,
        ConfigurationIntent {
            id: intent,
            enabled: preferences.enabled,
        },
    ) {
        return Err("superseded".into());
    }
    if !preferences.model.is_empty() && !valid_text(&preferences.model, 256) {
        return Err("modelUnavailable".into());
    }
    let source = state.monitors.get(provider);
    if provider == Provider::Antigravity && preferences.enabled {
        return validate_and_commit_target(
            &source,
            service,
            intent,
            preferences,
            async |target, model| antigravity::verify_target(&source, target, model).await,
        )
        .await;
    }
    if competing_rule(provider).is_some() && preferences.target.is_some() {
        return Err("invalidTarget".into());
    }
    let _commit = source.source_commit.lock().await;
    service.commit_configuration(provider, intent, preferences, None)
}

async fn validate_and_commit_target(
    source: &ProviderRuntime,
    service: &Service,
    intent: Uuid,
    preferences: Preferences,
    verify: impl AsyncFnOnce(&Target, &str) -> Result<(String, VerifiedTarget), String>,
) -> Result<View, String> {
    let target = preferences.target.as_ref().ok_or("invalidTarget")?;
    if crate::workspace::workspace_key(&target.workspace).is_none()
        || !valid_text(&target.session, 256)
        || target.message.trim().is_empty()
        || target.message.encode_utf16().count() > 2000
        || target.message.contains('\0')
        || (!target.effort.is_empty() && effort_rank(&target.effort).is_none())
    {
        return Err("invalidTarget".into());
    }
    let generation = source.source_generation.load(Ordering::Acquire);
    let verified = verify(target, &preferences.model).await;
    let _commit = source.source_commit.lock().await;
    if !source.is_current() || source.source_generation.load(Ordering::Acquire) != generation {
        return Err("sourceChanged".into());
    }
    let (account, verified) = verified?;
    service.commit_configuration(
        Provider::Antigravity,
        intent,
        preferences,
        Some((account_key(&account), verified)),
    )
}

pub(crate) fn observe_antigravity_target(
    app: &AppHandle,
    source: &ProviderRuntime,
    generation: u64,
    pool: PoolKind,
    token: Uuid,
) {
    let Some((rule, intent)) = source.services.weekly_activation.antigravity_probe_rule() else {
        return;
    };
    let Some(target) = rule
        .preferences
        .target
        .as_ref()
        .filter(|_| rule.preferences.enabled)
    else {
        return;
    };
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let current = state.monitors.get(Provider::Antigravity);
    if !std::ptr::eq(source, current.as_ref()) {
        return;
    }
    let app = app.clone();
    let target = target.clone();
    tauri::async_runtime::spawn(async move {
        let Some((at, mut reading)) = antigravity::observe_target(&current, &target, pool).await else {
            return;
        };
        reading.message_key = rule.message_key();
        let _commit = current.source_commit.lock().await;
        let settings = current.settings.lock().await;
        if current.is_current()
            && current.source_generation.load(Ordering::Acquire) == generation
            && current.monitor_enabled.load(Ordering::Acquire)
            && settings.antigravity_live_polling
            && settings.antigravity_pool == pool
            && current.services.weekly_activation.antigravity_probe_rule() == Some((rule, intent))
        {
            let observed = current
                .weekly_window
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .finish_probe(&current.config_manager, token, reading, at, unix_now());
            current.queue_weekly_read(&app, observed);
        }
    });
}

#[tauri::command]
pub(crate) async fn retry_antigravity_weekly_activation(
    state: tauri::State<'_, Arc<AppState>>,
    request_id: Uuid,
) -> Result<View, String> {
    let state = state.inner().clone();
    let source = state.monitors.get(Provider::Antigravity);
    let window = source
        .weekly_window
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .current_activation(unix_now())
        .ok_or("unavailable")?;
    let generation = source.source_generation.load(Ordering::Acquire);
    run(&source, generation, window, Some(request_id)).await?;
    state.services.weekly_activation.view(Provider::Antigravity)
}

fn can_claim(previous: Option<&Attempt>, ends_at: i64, repeat: Option<Uuid>) -> bool {
    match repeat {
        None => previous.is_none_or(|attempt| {
            attempt.ends_at < ends_at
                || (attempt.ends_at == ends_at && attempt.status.definitely_not_submitted())
        }),
        Some(request) => previous.is_some_and(|attempt| {
            attempt.ends_at == ends_at
                && attempt.request_id == request
                && (attempt.status.definitely_not_submitted()
                    || matches!(attempt.status, ResultState::Unknown | ResultState::Submitted))
        }),
    }
}

pub(crate) fn queue(app: &AppHandle, source: &ProviderRuntime, window: ActivationWindow) {
    let Some(state) = app.try_state::<Arc<AppState>>() else {
        return;
    };
    let owner = state.inner().clone();
    let current = owner.monitors.get(source.provider);
    if !std::ptr::eq(source, current.as_ref()) {
        return;
    }
    let generation = source.source_generation.load(Ordering::Acquire);
    tauri::async_runtime::spawn(async move {
        let _ = run(&current, generation, window, None).await;
    });
}

async fn run(
    source: &ProviderRuntime,
    generation: u64,
    window: ActivationWindow,
    repeat: Option<Uuid>,
) -> Result<(), String> {
    let provider = source.provider;
    let service = &source.services.weekly_activation;
    let Ok(_gate) = service.gates[usize::from(provider.index())].try_lock() else {
        return Err("unavailable".into());
    };
    let Some(rule) = service
        .rule(provider)
        .filter(|rule| rule.preferences.enabled && rule.enabled_at <= window.prior_observed_at)
    else {
        return Err("unavailable".into());
    };
    if repeat.is_none() && !rule.auto_eligible(provider, &window) {
        return Err("retryChanged".into());
    }
    let may_submit = || {
        source.is_current()
            && source.source_generation.load(Ordering::Acquire) == generation
            && source.monitor_enabled.load(Ordering::Acquire)
            && service.rule(provider).as_ref() == Some(&rule)
            && unix_now() < window.ends_at
            && source
                .weekly_window
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .still_current(&window, unix_now())
    };
    if !may_submit() {
        return Err("unavailable".into());
    }
    let scope = scope_key(provider, &window);
    let (binding, previous) = service.inspect(|saved| {
        let binding = saved
            .bindings
            .get(provider.key())
            .filter(|value| provider == Provider::Codex && value.scope == scope)
            .cloned();
        (binding, saved.attempts.get(&scope).cloned())
    })?;
    if !can_claim(previous.as_ref(), window.cycle_id, repeat) {
        return Err("unavailable".into());
    }
    let uncertain_retry = repeat.is_some() && previous.as_ref()
        .is_some_and(|attempt| !attempt.status.definitely_not_submitted());
    if repeat.is_some() && !previous.is_some_and(|attempt| attempt.matches_rule(&rule)) {
        return Err("retryChanged".into());
    }

    let prepared = match provider {
        Provider::Codex => codex::prepare(&source.weekly_window, &window, &rule, binding.as_ref())
            .await
            .map(Prepared::Codex),
        Provider::Dsh => dsh::prepare(source, &window.account, &rule)
            .await
            .map(Prepared::Dsh),
        Provider::Antigravity => antigravity::prepare(source, &window, &rule)
            .await
            .map(Prepared::Antigravity),
        Provider::Claude | Provider::MiniMax => return Err("unavailable".into()),
    };
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(status) => {
            if repeat.is_none() && may_submit() {
                service.report(provider, &window, &rule, status);
            }
            return Err("unavailable".into());
        }
    };
    if !may_submit() {
        return Err("unavailable".into());
    }
    let (selection, variant) = match &prepared {
        Prepared::Codex(value) => (&value.selection, None),
        Prepared::Dsh(value) => (&value.selection, None),
        Prepared::Antigravity(value) => (&value.selection, Some(value.exact_id.as_str())),
    };
    let request_id = service
        .claim(provider, &window, &rule, selection, variant, repeat)?
        .ok_or("unavailable")?;
    let mut delivery = match prepared {
        Prepared::Codex(value) => value.deliver(&may_submit).await,
        Prepared::Dsh(value) => value.deliver(source, request_id, &may_submit).await,
        Prepared::Antigravity(value) => value.deliver(&may_submit).await,
    };
    if uncertain_retry && delivery.status.definitely_not_submitted() {
        // A failed manual retry cannot erase uncertainty about the first submission.
        delivery.status = ResultState::Unknown;
    }
    if service
        .finish(provider, &scope, request_id, delivery)
        .is_err()
    {
        eprintln!("Could not save weekly activation receipt");
        return Err("storageUnavailable".into());
    }
    Ok(())
}

enum Prepared {
    Codex(codex::Prepared),
    Dsh(dsh::Prepared),
    Antigravity(antigravity::Prepared),
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("quota-maestro-activation-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Called only by the in-process DSH loopback fixture. Exercise the actual
    /// preparation, claim, RPC and receipt paths without a desktop or account.
    pub(crate) async fn exercise_dsh_rollover(source: &ProviderRuntime) {
        use crate::weekly_window::Reading;
        let provider = Provider::Dsh;
        let service = &source.services.weekly_activation;
        let generation = source.source_generation.load(Ordering::Acquire);
        let settings = source.settings.lock().await.clone();
        let raw = source
            .dsh
            .read_bound_usage(
                &settings.dsh_account_id,
                &settings.dsh_instance_id,
                &settings.dsh_base_url,
                &mut Vec::new(),
            )
            .await
            .unwrap();
        let now = unix_now();
        let poll = |at, end, used| {
            let mut sample = raw.clone();
            sample.fetched_at = at;
            sample.weekly.used_percent = Some(used);
            sample.weekly.resets_at = Some(end);
            source
                .weekly_window
                .lock()
                .unwrap()
                .record(
                    &source.config_manager,
                    provider,
                    Reading::codex(&sample),
                    at,
                    at,
                )
                .unwrap()
        };
        service
            .set_rule(
                provider,
                Preferences {
                    enabled: true,
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        service
            .update(|saved| {
                saved.rules.get_mut(provider.key()).unwrap().enabled_at = now - 900;
                Ok(Some(()))
            })
            .unwrap();
        assert!(poll(now - 600, now + 3600, 90.0).is_none());
        assert!(poll(now - 180, now - 180 + 604800, 0.0).is_none());
        let confirmed = poll(now - 5, now - 5 + 604800, 0.0).unwrap();
        source.settings.lock().await.dsh_profile_id = "b".repeat(64);
        assert!(run(source, generation, confirmed.clone(), None)
            .await
            .is_err());
        assert_eq!(
            service.view(provider).unwrap().last.unwrap().status,
            ResultState::Unavailable
        );
        source.settings.lock().await.dsh_profile_id = settings.dsh_profile_id;
        run(source, generation, confirmed, None).await.unwrap();
        assert_eq!(
            service.view(provider).unwrap().last.unwrap().status,
            ResultState::Sent
        );
        let drifted = poll(now, now + 604800, 0.0).unwrap();
        assert!(run(source, generation, drifted, None).await.is_err());
    }

    #[tokio::test]
    async fn changing_the_antigravity_source_during_validation_never_saves_the_old_proof() {
        use crate::config::ConfigManager;
        use std::sync::atomic::Ordering;

        let dir = temp();
        let state = Arc::new(AppState::for_test(ConfigManager::with_runtime_dir(
            dir.clone(),
        )));
        let provider = Provider::Antigravity;
        let source = state.monitors.get(provider);
        let service = &state.services.weekly_activation;
        let intent = service.begin_configuration(provider, true);
        let preferences = Preferences {
            enabled: true,
            model: "test-model".into(),
            target: Some(Target {
                workspace: PathBuf::from("D:/fixture"),
                session: "fixture-session".into(),
                message: "test".into(),
                effort: "low".into(),
            }),
        };
        let result =
            validate_and_commit_target(&source, service, intent, preferences, async |_, _| {
                // Same generation fence used by a CLI-path or polling change.
                let _commit = source.source_commit.lock().await;
                source.source_generation.fetch_add(1, Ordering::AcqRel);
                Ok((
                    "fixture-account".into(),
                    VerifiedTarget {
                        pool: PoolKind::Gemini,
                        selection: Selection {
                            model: "test-model".into(),
                            effort: "low".into(),
                        },
                    },
                ))
            })
            .await;
        assert_eq!(result.err().as_deref(), Some("sourceChanged"));
        assert!(!service.view(provider).unwrap().preferences.enabled);
        assert!(
            !Service::new(&dir)
                .view(provider)
                .unwrap()
                .preferences
                .enabled
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_weekly_settings_round_trip_through_tauri_ipc() {
        use crate::config::ConfigManager;
        use serde_json::{json, Value};
        use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};

        let dir = temp();
        let window = ActivationWindow {
            detected_at: unix_now(),
            message_key: None,
            account: "fixture-account".into(),
            pool: "codex".into(),
            cycle_id: unix_now() + 86_400,
            ends_at: unix_now() + 86_400,
            prior_observed_at: unix_now() - 1,
        };
        let scope = scope_key(Provider::Codex, &window);
        let request_id = "e914d91b-aa31-45bc-ae9d-a9ba1c199a1e";
        let legacy_receipt = json!({
            "requestId": request_id, "endsAt": window.cycle_id, "status": "submitted",
            "recordedAt": window.prior_observed_at, "model": "before", "effort": "low"
        });
        // v1.12.4 on-disk field names, seeded independently of the current serializer.
        let legacy = json!({
            "rules": {"codex": {"preferences": {"enabled": true, "model": "before", "target": null},
                                 "enabled_at": 123, "target_account": null}},
            "bindings": {"codex": {"scope": scope, "host": "legacy-host", "session": "legacy-session"}},
            "attempts": {(&scope): legacy_receipt}, "last": {"codex": legacy_receipt}
        });
        std::fs::write(dir.join("weekly-activation.json"), legacy.to_string()).unwrap();

        {
            let app = mock_builder()
                .manage(Arc::new(AppState::for_test(
                    ConfigManager::with_runtime_dir(dir.clone()),
                )))
                .invoke_handler(tauri::generate_handler![
                    weekly_activation_status,
                    begin_weekly_activation_edit,
                    set_local_weekly_model,
                    configure_weekly_activation
                ])
                .build(mock_context(noop_assets()))
                .unwrap();
            let webview = tauri::WebviewWindowBuilder::new(&app, "settings", Default::default())
                .build()
                .unwrap();
            let invoke = |cmd: &str, body: Value| {
                get_ipc_response(
                    &webview,
                    tauri::webview::InvokeRequest {
                        cmd: cmd.into(),
                        callback: tauri::ipc::CallbackFn(0),
                        error: tauri::ipc::CallbackFn(1),
                        url: if cfg!(windows) {
                            "http://tauri.localhost"
                        } else {
                            "tauri://localhost"
                        }
                        .parse()
                        .unwrap(),
                        body: tauri::ipc::InvokeBody::Json(body),
                        headers: Default::default(),
                        invoke_key: INVOKE_KEY.into(),
                    },
                )
                .unwrap_or_else(|error| panic!("{cmd}: {error}"))
                .deserialize::<Value>()
                .unwrap()
            };
            let read =
                |provider: &str| invoke("weekly_activation_status", json!({"provider": provider}));
            let write = |provider: &str, enabled: bool, model: &str, target: Value| {
                let intent = invoke(
                    "begin_weekly_activation_edit",
                    json!({"provider": provider, "enabled": enabled}),
                );
                invoke(
                    "configure_weekly_activation",
                    json!({"provider": provider, "intent": intent,
                    "preferences": {"enabled": enabled, "model": model, "target": target}}),
                )
            };
            assert_eq!(read("codex")["last"]["status"], "unknown");
            assert_eq!(read("codex")["session"], "legacy-session");
            write("dsh", true, "dsh-model", Value::Null);
            assert_eq!(read("codex")["preferences"]["enabled"], false);
            let model = invoke(
                "set_local_weekly_model",
                json!({"provider": "codex", "model": "after"}),
            );
            assert_eq!(model["preferences"]["model"], "after");
            assert_eq!(model["preferences"]["enabled"], false);
            assert_eq!(read("dsh")["preferences"]["enabled"], true);
            write("codex", true, "after", Value::Null);
            assert_eq!(read("dsh")["preferences"]["enabled"], false);
            write(
                "antigravity",
                false,
                "",
                json!({"workspace": "D:/fixture", "session": "", "message": "继续", "effort": ""}),
            );
        }

        let service = Service::new(&dir);
        let rule = service.rule(Provider::Codex).unwrap();
        assert_eq!(rule.preferences.model, "after");
        assert!(rule.preferences.enabled);
        assert!(!service.rule(Provider::Dsh).unwrap().preferences.enabled);
        assert_eq!(
            service
                .rule(Provider::Antigravity)
                .unwrap()
                .preferences
                .target
                .unwrap()
                .message,
            "继续"
        );
        let view = service.view(Provider::Codex).unwrap();
        assert_eq!(view.session.as_deref(), Some("legacy-session"));
        assert_eq!(view.last.unwrap().request_id.to_string(), request_id);
        assert_eq!(
            service
                .inspect(|saved| saved.bindings["codex"].host.clone())
                .unwrap(),
            "legacy-host"
        );
        assert!(service
            .claim(
                Provider::Codex,
                &window,
                &rule,
                &Selection {
                    model: "after".into(),
                    effort: "low".into()
                },
                None,
                None
            )
            .unwrap()
            .is_none());
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn claim_survives_restart_and_only_explicit_non_delivery_can_retry() {
        let dir = temp();
        let selection = Selection {
            model: "test-model".into(),
            effort: "low".into(),
        };
        let enabled = Preferences {
            enabled: true,
            ..Preferences::default()
        };
        let service = Service::new(&dir);
        service.set_rule(Provider::Codex, enabled, None).unwrap();
        let rule = service.rule(Provider::Codex).unwrap();
        let mut window = ActivationWindow {
            detected_at: unix_now(),
            message_key: None,
            account: "acct".into(),
            pool: "codex".into(),
            cycle_id: unix_now() + 86400,
            ends_at: unix_now() + 86400,
            prior_observed_at: unix_now(),
        };
        let scope = scope_key(Provider::Codex, &window);
        let claim = service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .unwrap();
        drop(service);

        let service = Service::new(&dir);
        window.ends_at += 3600;
        assert_eq!(
            service.view(Provider::Codex).unwrap().last.unwrap().status,
            ResultState::Unknown
        );
        assert!(service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .is_none());
        service
            .finish(
                Provider::Codex,
                &scope,
                claim,
                Delivery::new(ResultState::Unavailable),
            )
            .unwrap();
        let retry = service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .unwrap();
        // Older versions kept this pre-submission result in the claim table.
        service
            .update(|saved| {
                saved.attempts.get_mut(&scope).unwrap().status = ResultState::ModelUnavailable;
                Ok(Some(()))
            })
            .unwrap();
        let legacy_retry = service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .unwrap();
        assert_ne!(legacy_retry, retry);
        service
            .finish(
                Provider::Codex,
                &scope,
                legacy_retry,
                Delivery::new(ResultState::ModelUnavailable),
            )
            .unwrap();
        let retry = service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .unwrap();
        service
            .finish(
                Provider::Codex,
                &scope,
                retry,
                Delivery::new(ResultState::Unknown),
            )
            .unwrap();
        assert!(service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .is_none());
    }

    #[test]
    fn weekly_other_provider_cannot_expire_a_still_floating_receipt() {
        let dir = temp();
        let service = Service::new(&dir);
        let now = unix_now();
        let mut window = ActivationWindow {
            detected_at: unix_now(),
            message_key: None,
            account: "acct".into(),
            pool: "codex".into(),
            cycle_id: now - KEEP_SECONDS - 1,
            ends_at: now + 604800,
            prior_observed_at: now - KEEP_SECONDS - 604801,
        };
        let selection = Selection {
            model: "fixture".into(),
            effort: "low".into(),
        };
        let enabled = Preferences {
            enabled: true,
            ..Default::default()
        };
        service
            .set_rule(Provider::Codex, enabled.clone(), None)
            .unwrap();
        let rule = service.rule(Provider::Codex).unwrap();
        assert!(service
            .claim(Provider::Codex, &window, &rule, &selection, None, None)
            .unwrap()
            .is_some());
        let original = window.clone();
        window.pool = "gemini".into();
        window.cycle_id = window.ends_at;
        let target = Target {
            workspace: dir.clone(),
            session: "confirmed-session".into(),
            message: "test".into(),
            effort: selection.effort.clone(),
        };
        let binding = VerifiedTarget { pool: PoolKind::Gemini, selection: selection.clone() };
        service.set_rule(
            Provider::Antigravity,
            Preferences { target: Some(target), ..enabled },
            Some((account_key(&window.account), binding)),
        ).unwrap();
        let other = service.rule(Provider::Antigravity).unwrap();
        // Legacy events carry no authorization to auto-send a newly edited message.
        assert!(service.claim(Provider::Antigravity, &window, &other, &selection, Some("fixture"), None)
            .unwrap().is_none());
        window.message_key = other.message_key();
        assert!(service
            .claim(
                Provider::Antigravity,
                &window,
                &other,
                &selection,
                Some("fixture"),
                None
            )
            .unwrap()
            .is_some());
        let restored = Service::new(&dir);
        assert!(restored
            .claim(Provider::Codex, &original, &rule, &selection, None, None)
            .unwrap()
            .is_none());
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_dsh_timeout_after_submission_blocks_automatic_retry_across_restart() {
        let dir = temp();
        let provider = Provider::Dsh;
        let window = ActivationWindow {
            detected_at: unix_now(),
            message_key: None,
            account: "account-a".into(),
            pool: "codex".into(),
            cycle_id: unix_now() + 86400,
            ends_at: unix_now() + 86400,
            prior_observed_at: unix_now(),
        };
        let selection = Selection {
            model: "fixture".into(),
            effort: "low".into(),
        };
        let service = Service::new(&dir);
        let preferences = Preferences {
            enabled: true,
            ..Default::default()
        };
        service.set_rule(provider, preferences, None).unwrap();
        let rule = service.rule(provider).unwrap();
        let scope = scope_key(provider, &window);
        for status in [ResultState::Unavailable, ResultState::Unknown] {
            let id = service
                .claim(provider, &window, &rule, &selection, None, None)
                .unwrap()
                .unwrap();
            service
                .finish(provider, &scope, id, Delivery::new(status))
                .unwrap();
        }
        drop(service);
        let restarted = Service::new(&dir);
        assert_eq!(
            restarted.view(provider).unwrap().last.unwrap().status,
            ResultState::Unknown
        );
        assert_eq!(
            restarted.claim(provider, &window, &rule, &selection, None, None),
            Ok(None)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn manual_retry_requires_the_original_target_message_and_resolved_variant_after_restart() {
        let dir = temp();
        let provider = Provider::Antigravity;
        let mut window = ActivationWindow {
            detected_at: unix_now(),
            message_key: None,
            account: "account-a".into(),
            pool: "gemini".into(),
            cycle_id: unix_now() + 86400,
            ends_at: unix_now() + 86400,
            prior_observed_at: unix_now() + 1,
        };
        let scope = scope_key(provider, &window);
        let selection = Selection {
            model: "gemini".into(),
            effort: "low".into(),
        };
        let variant = Some("gemini-low");
        let binding = Some((
            account_key(&window.account),
            VerifiedTarget {
                pool: PoolKind::Gemini,
                selection: selection.clone(),
            },
        ));
        let original = Preferences {
            enabled: true,
            model: String::new(),
            target: Some(Target {
                workspace: "D:/fixture".into(),
                session: "session-a".into(),
                message: "original prompt".into(),
                effort: String::new(),
            }),
        };
        let service = Service::new(&dir);
        service
            .set_rule(provider, original.clone(), binding.clone())
            .unwrap();
        let rule = service.rule(provider).unwrap();
        window.message_key = rule.message_key();
        let id = service
            .claim(provider, &window, &rule, &selection, variant, None)
            .unwrap()
            .unwrap();
        service
            .finish(provider, &scope, id, Delivery::new(ResultState::Unknown))
            .unwrap();
        drop(service);
        let service = Service::new(&dir);
        window.ends_at += 3600;
        let view = service.view(provider).unwrap();
        assert!(view.retry_matches);
        let receipt = serde_json::to_string(&view.last).unwrap();
        assert!(!receipt.contains("retryProof") && !receipt.contains("original prompt"));
        for field in ["message", "model", "effort", "workspace", "session"] {
            let mut changed = original.clone();
            let target = changed.target.as_mut().unwrap();
            match field {
                "message" => target.message.push('!'),
                "model" => changed.model = "gemini".into(),
                "effort" => target.effort = "low".into(),
                "workspace" => target.workspace.push("other"),
                "session" => target.session.push('b'),
                _ => unreachable!(),
            }
            let view = service
                .set_rule(provider, changed, binding.clone())
                .unwrap();
            let edited = service.rule(provider).unwrap();
            assert!(!view.retry_matches, "{field}");
            assert_eq!(
                service.claim(provider, &window, &edited, &selection, variant, Some(id)),
                Err("retryChanged".into()),
                "{field}"
            );
            assert_eq!(
                service.claim(provider, &window, &edited, &selection, variant, None),
                Ok(None)
            );
            assert_eq!(service.view(provider).unwrap().last.unwrap().request_id, id);
            service
                .set_rule(provider, original.clone(), binding.clone())
                .unwrap();
        }

        let rule = service.rule(provider).unwrap();
        for (model, effort, exact_id) in [
            ("other", "low", "other-low"),
            ("gemini", "high", "gemini-high"),
            ("gemini", "low", "renamed-variant"),
        ] {
            let resolved = Selection {
                model: model.into(),
                effort: effort.into(),
            };
            assert_eq!(
                service.claim(
                    provider,
                    &window,
                    &rule,
                    &resolved,
                    Some(exact_id),
                    Some(id)
                ),
                Err("retryChanged".into())
            );
        }
        let retry = service
            .claim(provider, &window, &rule, &selection, variant, Some(id))
            .unwrap()
            .unwrap();
        assert_ne!(retry, id);
        assert_eq!(
            service.claim(provider, &window, &rule, &selection, variant, Some(id)),
            Ok(None)
        );
        drop(service);

        // A pre-upgrade unknown receipt still blocks automatic delivery but cannot prove a replay.
        let path = dir.join("weekly-activation.json");
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        saved["attempts"][&scope]
            .as_object_mut()
            .unwrap()
            .remove("retryProof");
        saved["last"][provider.key()]
            .as_object_mut()
            .unwrap()
            .remove("retryProof");
        std::fs::write(path, saved.to_string()).unwrap();
        let legacy = Service::new(&dir);
        assert!(!legacy.view(provider).unwrap().retry_matches);
        assert_eq!(
            legacy.claim(provider, &window, &rule, &selection, variant, Some(retry)),
            Err("retryChanged".into())
        );
        assert_eq!(
            legacy.claim(provider, &window, &rule, &selection, variant, None),
            Ok(None)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dsh_reuses_the_request_id_only_for_definite_non_submission_in_the_same_cycle() {
        let dir = temp();
        let provider = Provider::Dsh;
        let service = Service::new(&dir);
        service.set_rule(provider, Preferences { enabled: true, ..Default::default() }, None).unwrap();
        let rule = service.rule(provider).unwrap();
        let mut window = ActivationWindow {
            detected_at: unix_now(), message_key: None,
            account: "fixture".into(), pool: "codex".into(),
            cycle_id: unix_now() + 86400, ends_at: unix_now() + 86400, prior_observed_at: unix_now(),
        };
        let selection = Selection { model: "model".into(), effort: "low".into() };
        let first = service.claim(provider, &window, &rule, &selection, None, None).unwrap().unwrap();
        let scope = scope_key(provider, &window);
        service.finish(provider, &scope, first, Delivery::new(ResultState::Unavailable)).unwrap();
        let restarted = Service::new(&dir);
        let next = restarted.claim(provider, &window, &rule, &selection, None, None).unwrap().unwrap();
        assert_eq!(first, next);
        restarted.finish(provider, &scope, next, Delivery::new(ResultState::Unknown)).unwrap();
        assert!(restarted.claim(provider, &window, &rule, &selection, None, None).unwrap().is_none());
        window.cycle_id += 604800;
        window.ends_at = window.cycle_id;
        assert_ne!(restarted.claim(provider, &window, &rule, &selection, None, None).unwrap(), Some(first));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changed_message_cannot_claim_a_confirmed_event_and_pool_changes_disarm() {
        let dir = temp();
        let provider = Provider::Antigravity;
        let service = Service::new(&dir);
        let mut prefs = Preferences { enabled: true, model: "gemini".into(),
            target: Some(Target { workspace: "D:/work".into(), session: "session-12345678".into(),
                message: "original".into(), effort: "low".into() }) };
        let selection = Selection { model: "gemini".into(), effort: "low".into() };
        let binding = Some((account_key("account-a"), VerifiedTarget { pool: PoolKind::Gemini, selection: selection.clone() }));
        service.set_rule(provider, prefs.clone(), binding.clone()).unwrap();
        let rule = service.rule(provider).unwrap();
        let mut window = ActivationWindow {
            detected_at: unix_now(), message_key: rule.message_key(),
            account: "account-a".into(), pool: "gemini".into(),
            cycle_id: unix_now() + 86400, ends_at: unix_now() + 86400, prior_observed_at: unix_now(),
        };
        service.report(provider, &window, &rule, ResultState::ModelUnavailable);
        let before = service.view(provider).unwrap();
        assert!(before.retry_matches);
        let old = before.last.unwrap();
        assert!(old.target_hint.as_deref().unwrap().ends_with("12345678"));
        assert_eq!(old.detected_at, Some(window.detected_at));
        assert!(!serde_json::to_string(&old).unwrap().contains("original"));
        prefs.target.as_mut().unwrap().message = "changed".into();
        service.set_rule(provider, prefs.clone(), binding.clone()).unwrap();
        let restarted = Service::new(&dir);
        let changed = restarted.rule(provider).unwrap();
        assert!(!restarted.view(provider).unwrap().retry_matches);
        assert_eq!(restarted.claim(provider, &window, &changed, &selection, Some("v"), None), Ok(None));
        assert_eq!(restarted.claim(provider, &window, &changed, &selection, Some("v"), Some(old.request_id)), Err("retryChanged".into()));
        window.cycle_id += 604800;
        window.ends_at = window.cycle_id;
        window.message_key = changed.message_key();
        restarted.report(provider, &window, &changed, ResultState::Unavailable);
        let retry = restarted.view(provider).unwrap().last.unwrap().request_id;
        let accepted = restarted.claim(provider, &window, &changed, &selection, Some("v"), Some(retry)).unwrap().unwrap();
        assert_eq!(restarted.claim(provider, &window, &changed, &selection, Some("v"), Some(retry)), Ok(None));
        restarted.finish(provider, &scope_key(provider, &window), accepted, Delivery::new(ResultState::Sent)).unwrap();
        assert_eq!(restarted.claim(provider, &window, &changed, &selection, Some("v"), None), Ok(None));
        restarted.reconcile_antigravity("account-a", "gemini");
        assert!(restarted.view(provider).unwrap().preferences.enabled);
        restarted.reconcile_antigravity("account-a", "3p");
        restarted.reconcile_antigravity("account-a", "gemini");
        let restored = Service::new(&dir);
        let view = restored.view(provider).unwrap();
        assert!(!view.preferences.enabled);
        let draft = view.preferences.target.unwrap();
        assert_eq!(draft.message, "changed");
        assert!(draft.session.is_empty());
        restored.set_rule(provider, prefs.clone(), binding.clone()).unwrap();
        for pool in [PoolKind::Auto, PoolKind::Argon, PoolKind::Gemini] {
            restored.antigravity_source_changed(pool, false);
            assert!(restored.view(provider).unwrap().preferences.enabled);
        }
        restored.antigravity_source_changed(PoolKind::ThirdParty, false);
        restored.antigravity_source_changed(PoolKind::Gemini, false);
        assert!(!Service::new(&dir).view(provider).unwrap().preferences.enabled);
        restored.set_rule(provider, prefs.clone(), binding.clone()).unwrap();
        restored.antigravity_source_changed(PoolKind::Gemini, true);
        assert!(!restored.view(provider).unwrap().preferences.enabled);
        restored.set_rule(provider, prefs, binding).unwrap();
        restored.reconcile_antigravity("account-b", "gemini");
        assert!(!restored.view(provider).unwrap().preferences.enabled);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn editing_an_enabled_rule_keeps_its_previous_week_eligibility() {
        let dir = temp();
        let service = Service::new(&dir);
        let enabled = Preferences {
            enabled: true,
            ..Preferences::default()
        };
        service
            .set_rule(Provider::Codex, enabled.clone(), None)
            .unwrap();
        let prior_observed_at = unix_now() - 60;
        service
            .update(|saved| {
                saved
                    .rules
                    .get_mut(Provider::Codex.key())
                    .unwrap()
                    .enabled_at = prior_observed_at - 1;
                Ok(Some(()))
            })
            .unwrap();
        let edited = Preferences {
            model: "edited-model".into(),
            ..enabled
        };
        service
            .set_rule(Provider::Codex, edited.clone(), None)
            .unwrap();
        let restarted = Service::new(&dir);
        let rule = restarted.rule(Provider::Codex).unwrap();
        assert_eq!(rule.preferences, edited);
        assert!(
            rule.enabled_at <= prior_observed_at,
            "editing an already enabled rule invalidated the last old-week observation"
        );

        restarted
            .set_rule(
                Provider::Codex,
                Preferences {
                    enabled: false,
                    ..edited.clone()
                },
                None,
            )
            .unwrap();
        restarted.set_rule(Provider::Codex, edited, None).unwrap();
        assert!(restarted.rule(Provider::Codex).unwrap().enabled_at > prior_observed_at);
    }

    #[test]
    fn a_late_antigravity_validation_cannot_overwrite_a_new_disable_on_disk() {
        let dir = temp();
        let service = Service::new(&dir);
        let old_intent = service.begin_configuration(Provider::Antigravity, true);
        let preferences = Preferences {
            enabled: false,
            model: "new-model".into(),
            target: Some(Target {
                workspace: PathBuf::from("C:/Project"),
                session: String::new(),
                message: "你好".into(),
                effort: String::new(),
            }),
        };
        service
            .set_rule(Provider::Antigravity, preferences.clone(), None)
            .unwrap();
        let older = Preferences {
            enabled: true,
            ..Preferences::default()
        };
        assert_eq!(
            service
                .commit_configuration(Provider::Antigravity, old_intent, older, None)
                .err()
                .as_deref(),
            Some("superseded")
        );
        assert_eq!(
            Service::new(&dir)
                .view(Provider::Antigravity)
                .unwrap()
                .preferences,
            preferences
        );
    }

    #[test]
    fn selecting_dsh_invalidates_an_outstanding_local_configuration() {
        let dir = temp();
        let service = Service::new(&dir);
        let prefs = Preferences {
            enabled: true,
            ..Preferences::default()
        };
        service
            .set_rule(Provider::Codex, prefs.clone(), None)
            .unwrap();
        let old_intent = service.begin_configuration(Provider::Codex, true);
        service
            .set_rule(Provider::Dsh, prefs.clone(), None)
            .unwrap();
        assert_eq!(
            service
                .commit_configuration(Provider::Codex, old_intent, prefs, None)
                .err()
                .as_deref(),
            Some("superseded")
        );
        let restarted = Service::new(&dir);
        assert!(restarted.rule(Provider::Dsh).unwrap().preferences.enabled);
        assert!(!restarted.rule(Provider::Codex).unwrap().preferences.enabled);
    }
}
