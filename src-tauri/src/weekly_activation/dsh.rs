use serde_json::{json, Value};
use uuid::Uuid;

use crate::commands::ProviderRuntime;
use crate::dsh::{WeeklyFailure, WEEKLY_ACTIVATE, WEEKLY_MODELS};

use super::{
    choose_model, normalized_efforts, valid_text, Binding, Delivery, Model, ResultState, Rule,
    Selection,
};

async fn catalog(
    source: &ProviderRuntime,
    account: Option<&str>,
) -> Result<(String, String, String, Vec<Model>), ResultState> {
    let settings = source.settings.lock().await;
    let bound_account = settings.dsh_account_id.clone();
    let instance = settings.dsh_instance_id.clone();
    let bound_profile = settings.dsh_profile_id.clone();
    drop(settings);
    if bound_account.is_empty() || account.is_some_and(|account| account != bound_account) {
        return Err(ResultState::Unavailable);
    }
    let value = source
        .dsh
        .weekly_rpc(
            &instance,
            WEEKLY_MODELS,
            json!({"accountId":bound_account}),
            &|| true,
        )
        .await
        .map_err(|_| ResultState::Unavailable)?;
    let profile = value["profileId"]
        .as_str()
        .filter(|profile| {
            profile.len() == 64 && profile.bytes().all(|byte| byte.is_ascii_hexdigit())
                && (bound_profile.is_empty() || *profile == bound_profile)
        })
        .ok_or(ResultState::Unavailable)?
        .to_owned();
    let models = value["models"]
        .as_array()
        .ok_or(ResultState::Unavailable)?
        .iter()
        .filter_map(|item| {
            let id = item["id"].as_str().filter(|id| valid_text(id, 200))?;
            let efforts = normalized_efforts(
                item["efforts"]
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            );
            if efforts.is_empty() {
                return None;
            }
            Some(Model {
                id: id.into(),
                label: item["label"]
                    .as_str()
                    .filter(|label| valid_text(label, 200))
                    .unwrap_or(id)
                    .into(),
                efforts,
                cost_rank: matches!(id, "gpt-6-luna" | "gpt-5.6-luna").then_some(0),
            })
        })
        .collect();
    Ok((bound_account, instance, profile, models))
}

pub(super) async fn models(
    source: &ProviderRuntime,
    account: Option<&str>,
) -> Result<Vec<Model>, ResultState> {
    catalog(source, account)
        .await
        .map(|(_, _, _, models)| models)
}

pub(super) struct Prepared {
    pub selection: Selection,
    account: String,
    instance: String,
    profile: String,
}

pub(super) async fn prepare(
    source: &ProviderRuntime,
    account: &str,
    rule: &Rule,
    _binding: Option<&Binding>,
) -> Result<Prepared, ResultState> {
    let (account, instance, profile, models) = catalog(source, Some(account)).await?;
    let selection = choose_model(&models, &rule.preferences.model, None)?;
    Ok(Prepared {
        selection,
        account,
        instance,
        profile,
    })
}

impl Prepared {
    pub async fn deliver(
        self,
        source: &ProviderRuntime,
        request_id: Uuid,
        may_submit: &(dyn Fn() -> bool + Send + Sync),
    ) -> Delivery {
        let result = source.dsh.weekly_rpc(&self.instance, WEEKLY_ACTIVATE, json!({
            "accountId": self.account, "requestId": request_id, "model": self.selection.model, "effort": self.selection.effort,
        }), may_submit).await;
        let result = match result {
            Ok(result) => result,
            Err(WeeklyFailure::NotSent) => return Delivery::new(ResultState::Unavailable),
            Err(WeeklyFailure::Unknown) => return Delivery::new(ResultState::Unknown),
        };
        match result["status"].as_str() {
            Some("unavailable") => Delivery::new(ResultState::Unavailable),
            Some("modelUnavailable") => Delivery::new(ResultState::ModelUnavailable),
            Some("sent") if result["profileId"].as_str() == Some(self.profile.as_str()) => {
                let binding = result["sessionId"]
                    .as_str()
                    .filter(|id| valid_text(id, 200))
                    .map(|id| (self.profile, id.to_owned()));
                Delivery {
                    status: if binding.is_some() {
                        ResultState::Sent
                    } else {
                        ResultState::Unknown
                    },
                    binding,
                }
            }
            _ => Delivery::new(ResultState::Unknown),
        }
    }
}
