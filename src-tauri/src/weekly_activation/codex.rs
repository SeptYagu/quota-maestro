use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use serde_json::{json, Value};

use crate::codex::client::{weekly_activation_catalog, WeeklyThreadMembership};
use crate::codex::reader::unix_now;
use crate::pause_control::transport::{
    build_candidates, default_transport, discover_bridge, looks_like_thread_id,
    parse_thread_listing, request_thread_listing, thread_groups, BridgeCandidate, BridgeTransport,
};
use crate::weekly_window::{ActivationWindow, Tracker};

use super::{
    choose_model, normalized_efforts, valid_text, Binding, Delivery, Model, ResultState, Rule,
    Selection,
};

const LOCAL_HOST: &str = "local";
const TITLE: &str = "Codex 周额度激活";

pub(super) async fn models() -> Result<Vec<Model>, ResultState> {
    let (values, _) = weekly_activation_catalog(None, None)
        .await
        .map_err(|_| ResultState::Unavailable)?;
    Ok(parse_models(&values))
}

fn parse_models(values: &[Value]) -> Vec<Model> {
    values
        .iter()
        .filter_map(|item| {
            let id = item.get("model")?.as_str()?;
            if !valid_text(id, 200) || item["hidden"].as_bool() == Some(true) {
                return None;
            }
            let efforts = normalized_efforts(
                item.get("supportedReasoningEfforts")?
                    .as_array()?
                    .iter()
                    .filter_map(|value| Some(value["reasoningEffort"].as_str()?.to_owned()))
                    .collect(),
            );
            if efforts.is_empty() {
                return None;
            }
            Some(Model {
                id: id.to_owned(),
                label: item["displayName"]
                    .as_str()
                    .filter(|label| valid_text(label, 200))
                    .unwrap_or(id)
                    .into(),
                efforts,
                cost_rank: item["costRank"]
                    .as_u64()
                    .and_then(|rank| rank.try_into().ok()),
            })
        })
        .collect()
}

pub(super) struct Prepared {
    pub selection: Selection,
    transport: Arc<dyn BridgeTransport>,
    bridge: BridgeCandidate,
    session: Option<String>,
}

pub(super) async fn prepare(
    tracker: &std::sync::Mutex<Tracker>,
    window: &ActivationWindow,
    rule: &Rule,
    binding: Option<&Binding>,
) -> Result<Prepared, ResultState> {
    if binding.is_some_and(|binding| {
        binding.host != LOCAL_HOST || !looks_like_thread_id(&binding.session)
    }) {
        return Err(ResultState::TargetUnavailable);
    }
    let preflight = |raw| {
        tracker
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .confirm_codex_preflight(window, raw, unix_now())
    };
    let (values, membership) = weekly_activation_catalog(
        Some(&preflight),
        binding.map(|binding| binding.session.as_str()),
    )
    .await
    .map_err(|_| ResultState::Unavailable)?;
    let models = parse_models(&values);
    let selection = choose_model(&models, &rule.preferences.model, None)?;
    let discovery = discover_bridge().await;
    let transport = default_transport();
    let candidates = build_candidates(
        discovery.explicit_pipe_path.as_deref(),
        &discovery.pipe_names,
        &discovery.caller_thread_ids,
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        for bridge in candidates {
            let Ok(text) = request_thread_listing(transport.as_ref(), &bridge).await else {
                continue;
            };
            let Ok(listing) = parse_thread_listing(&text) else {
                continue;
            };
            let Ok(groups) = thread_groups(&listing) else {
                continue;
            };
            let mut local = false;
            let mut observed = None;
            for item in groups.into_iter().flatten() {
                if item["kind"] != "codex" {
                    continue;
                }
                local |= item["id"].as_str() == Some(bridge.caller_thread_id.as_str())
                    && item["hostId"] == LOCAL_HOST;
                if let Some(binding) = binding {
                    if item["id"].as_str() == Some(binding.session.as_str())
                        && item["hostId"] == LOCAL_HOST
                    {
                        observed = Some(item);
                    }
                }
            }
            if !local {
                continue;
            }
            let session = if let Some(binding) = binding {
                let membership = membership.ok_or(ResultState::Unavailable)?;
                let desktop_state = match observed {
                    Some(item) => Some(thread_state(item)),
                    None if membership == WeeklyThreadMembership::Archived => None,
                    None => Some(detail(transport.as_ref(), &bridge, &binding.session).await),
                };
                match reuse_bound_thread(membership, desktop_state) {
                    Some(true) => Some(binding.session.clone()),
                    Some(false) => None,
                    None if observed.is_none() => continue,
                    None => return Err(ResultState::Unavailable),
                }
            } else {
                None
            };
            return Ok(Prepared {
                selection,
                transport,
                bridge,
                session,
            });
        }
        Err(ResultState::Unavailable)
    })
    .await
    .unwrap_or(Err(ResultState::Unavailable))
}

#[derive(Debug, PartialEq, Eq)]
enum ThreadState {
    Idle,
    Gone,
    Unavailable,
}

fn thread_state(value: &Value) -> ThreadState {
    // The sidebar lists string statuses. The detail RPC wraps status in an object.
    let status = value["status"]
        .as_str()
        .or_else(|| value["status"]["type"].as_str());
    if value["isArchived"].as_bool() == Some(true) || matches!(status, Some("archived" | "deleted"))
    {
        ThreadState::Gone
    } else if matches!(status, Some("idle" | "notLoaded")) {
        ThreadState::Idle
    } else {
        ThreadState::Unavailable
    }
}

fn reuse_bound_thread(
    membership: WeeklyThreadMembership,
    desktop: Option<ThreadState>,
) -> Option<bool> {
    match (membership, desktop) {
        (WeeklyThreadMembership::Unarchived, Some(ThreadState::Idle)) => Some(true),
        (WeeklyThreadMembership::Archived, None) | (_, Some(ThreadState::Gone)) => Some(false),
        // A missing account-scoped entry could still exist under another login.
        _ => None,
    }
}

async fn detail(
    transport: &dyn BridgeTransport,
    bridge: &BridgeCandidate,
    session: &str,
) -> ThreadState {
    let started = AtomicBool::new(false);
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        transport.call_tool_observed(
            &bridge.pipe,
            &bridge.caller_thread_id,
            "read_thread",
            json!({"threadId":session,"hostId":LOCAL_HOST,"includeTurns":false}),
            &started,
            &|| true,
        ),
    )
    .await;
    let Ok(Ok(outcome)) = result else {
        return ThreadState::Unavailable;
    };
    let Some(text) = outcome.text else {
        return ThreadState::Unavailable;
    };
    if !outcome.success {
        let lower = text.trim().to_ascii_lowercase();
        return if lower == "thread not found"
            || lower == format!("thread {session} not found")
            || lower.starts_with(&format!("no codex thread found for threadid: {session}."))
        {
            ThreadState::Gone
        } else {
            ThreadState::Unavailable
        };
    }
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return ThreadState::Unavailable;
    };
    let thread = &value["thread"];
    if thread["id"].as_str() != Some(session)
        || thread["kind"] != "codex"
        || thread["hostId"] != LOCAL_HOST
    {
        return ThreadState::Unavailable;
    }
    thread_state(thread)
}

impl Prepared {
    pub async fn deliver(self, may_submit: &(dyn Fn() -> bool + Send + Sync)) -> Delivery {
        let (tool, args) = match self.session.as_deref() {
            Some(id) => (
                "send_message_to_thread",
                json!({
                    "threadId": id, "hostId": LOCAL_HOST, "prompt": "hi",
                    "model": self.selection.model, "thinking": self.selection.effort,
                }),
            ),
            None => (
                "create_thread",
                json!({
                    "target": {"type":"projectless","directoryName":"quota-maestro-weekly-activation"},
                    "title": TITLE, "prompt":"hi", "model":self.selection.model, "thinking":self.selection.effort,
                }),
            ),
        };
        let started = AtomicBool::new(false);
        let outcome = tokio::time::timeout(
            Duration::from_secs(15),
            self.transport.call_tool_observed(
                &self.bridge.pipe,
                &self.bridge.caller_thread_id,
                tool,
                args,
                &started,
                may_submit,
            ),
        )
        .await;
        let Ok(Ok(outcome)) = outcome else {
            return Delivery::new(if started.load(Ordering::Acquire) {
                ResultState::Unknown
            } else {
                ResultState::Unavailable
            });
        };
        if !outcome.success {
            return Delivery::new(ResultState::Unknown);
        }
        let session = self
            .session
            .or_else(|| parse_creation(outcome.text.as_deref()?));
        Delivery {
            status: if session.is_some() {
                ResultState::Sent
            } else {
                ResultState::Unknown
            },
            binding: session.map(|session| (LOCAL_HOST.into(), session)),
        }
    }
}

fn parse_creation(text: &str) -> Option<String> {
    let value = serde_json::from_str::<Value>(text).ok()?;
    let id = value
        .get("threadId")
        .or_else(|| value.pointer("/thread/id"))?
        .as_str()?;
    let host = value
        .get("hostId")
        .or_else(|| value.pointer("/thread/hostId"))?
        .as_str()?;
    (host == LOCAL_HOST && looks_like_thread_id(id)).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_cost_beats_fallback_names_and_manual_selection_still_wins() {
        let mut data = vec![
            json!({"model":"standard","supportedReasoningEfforts":[{"reasoningEffort":"low"}]}),
            json!({"model":"gpt-6-luna","supportedReasoningEfforts":[{"reasoningEffort":"minimal"}]}),
        ];
        assert_eq!(choose_model(&parse_models(&data), "", None).unwrap().model, "gpt-6-luna");
        data[0]["costRank"] = json!(1);
        let models = parse_models(&data);
        assert_eq!(choose_model(&models, "", None).unwrap().model, "standard");
        assert_eq!(choose_model(&models, "gpt-6-luna", None).unwrap().effort, "minimal");
    }

    #[test]
    fn an_unloaded_thread_requires_an_unarchived_record_for_the_current_account() {
        let detail = json!({"status":{"type":"notLoaded"}});
        assert_eq!(thread_state(&detail), ThreadState::Idle);
        assert_eq!(
            reuse_bound_thread(
                WeeklyThreadMembership::Unarchived,
                Some(thread_state(&detail))
            ),
            Some(true)
        );
        assert_eq!(
            reuse_bound_thread(WeeklyThreadMembership::Archived, None),
            Some(false)
        );
        assert_eq!(
            reuse_bound_thread(
                WeeklyThreadMembership::Archived,
                Some(thread_state(&detail))
            ),
            None
        );
        assert_eq!(
            reuse_bound_thread(WeeklyThreadMembership::Missing, Some(thread_state(&detail))),
            None
        );
        assert_eq!(
            reuse_bound_thread(WeeklyThreadMembership::Missing, Some(ThreadState::Gone)),
            Some(false)
        );
        assert_eq!(
            thread_state(&json!({"status":{"type":"active","activeFlags":["waitingOnApproval"]}})),
            ThreadState::Unavailable
        );
    }
}
