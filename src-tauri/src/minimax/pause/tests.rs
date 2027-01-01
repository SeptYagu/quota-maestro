use super::*;
use std::{path::PathBuf, sync::Mutex};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn setup() -> (RawCodexUsage, OverlaySettings) {
    let mut settings = OverlaySettings {
        provider: Provider::MiniMax,
        ..Default::default()
    };
    let pref = settings.preference_mut(Provider::MiniMax);
    pref.monitor_enabled = true;
    pref.protection_enabled = true;
    let at = unix_now();
    let quota = json!({"model_remains":[{"model_name":"general",
        "current_interval_used_percent":"95.2%","current_interval_status":1,"end_time":(at+3600)*1000,
        "current_weekly_used_percent":98.0,"current_weekly_status":1,"weekly_end_time":(at+7200)*1000}]});
    (
        super::super::source::quota(&quota, "test", at).unwrap(),
        settings,
    )
}

#[test]
fn only_fresh_known_measurements_can_trigger_and_later_reset_wins() {
    let (mut raw, mut settings) = setup();
    let at = raw.fetched_at;
    let plan = Plan::new(&raw, &settings, at).unwrap();
    assert_eq!(plan.cycles.len(), 2);
    let target = chrono::DateTime::from_timestamp(at + 7260, 0).unwrap();
    let text = target.format("%Y-%m-%d %H:%M:%S UTC").to_string();
    assert_eq!(
        plan.text("resume {resumeAt}").unwrap(),
        format!("resume {text}")
    );
    assert_eq!(plan.text("stop").unwrap(), "stop");
    assert!(Plan::new(&raw, &settings, at + 31).is_err());
    assert!(Plan::new(&raw, &settings, at - 6).is_err());
    raw.weekly.resets_at = None;
    assert!(Plan::new(&raw, &settings, at).is_err());
    raw.weekly = Default::default();
    assert!(Plan::new(&raw, &settings, at).is_err());
    raw.minimax.week_unlimited = true;
    assert_eq!(Plan::new(&raw, &settings, at).unwrap().cycles.len(), 1);
    raw.five_hour.used_percent = Some(94.99);
    assert!(Plan::new(&raw, &settings, at).unwrap().cycles.is_empty());
    raw.minimax.five_hour_unlimited = true;
    raw.five_hour = Default::default();
    assert!(Plan::new(&raw, &settings, at).unwrap().cycles.is_empty());
    settings
        .preference_mut(Provider::MiniMax)
        .protection_enabled = false;
    assert!(Plan::new(&raw, &settings, at).is_err());
    assert!(!running(&json!({"archived":true,"status":1})));
    assert!(!running(&json!({"visibility":"hidden","status":1})));
    assert!(!running(&json!({"status":"completed"})));
    assert!(!running(&json!({"status":1,"is_archived":true})));
    assert!(!running(&json!({"status":1,"is_hidden":1})));
}

#[test]
fn respects_model_specific_and_external_quotas() {
    let (raw, settings) = setup();
    let mut plan = Plan::new(&raw, &settings, unix_now()).unwrap();
    let session = json!({"status":{"status_type":1},"model":{"provider_id":"minimax","model_id":"MiniMax-M4"}});
    assert!(eligible(&session, &plan));
    assert!(!eligible(
        &json!({"status":1,"model":{"provider_id":"other"}}),
        &plan
    ));
    assert!(!eligible(
        &json!({"status":1, "effective_model":"M3", "model":{"provider_id":"other"}}),
        &plan
    ));
    plan.cycles.pop();
    assert!(!eligible(&session, &plan));
    assert!(!eligible(
        &json!({"status":"running","effective_model":{"model_id":"deepseek-v4.1-flash"}}),
        &plan
    ));
    assert!(eligible(
        &json!({"status":"running","model":{"model_id":"MiniMax-M3.1-Flash"}}),
        &plan
    ));
}

#[test]
fn independent_message_settings_and_cooperative_status() {
    use crate::commands::merge_settings_patch;
    let mut settings = OverlaySettings::default();
    let other = settings.auto_pause_weekly_message.clone();
    for invalid in [json!(" "), json!("x".repeat(2001)), Value::Null] {
        assert!(
            merge_settings_patch(&mut settings, &json!({"minimaxPauseMessage":invalid})).is_err()
        );
    }
    merge_settings_patch(
        &mut settings,
        &json!({"minimaxPauseMessage": "pause {resumeAt}"}),
    )
    .unwrap();
    assert_eq!(settings.minimax_pause_message, "pause {resumeAt}");
    assert_eq!(other, settings.auto_pause_weekly_message);
    assert!(!settings.preference(Provider::MiniMax).protection_enabled);

    let controller = crate::pause_control::AutoPauseController::new();
    let mut control = Control::default();
    let project = |control: &Control, enabled, health: &str| {
        let mut status = controller.status(enabled);
        status.quota_health = health.into();
        control.project(&mut status);
        status
    };
    control.report = Some(Ok(Report {
        low: true,
        sent: 2,
        uncertain: false,
    }));
    let accepted = project(&control, true, "success");
    assert_eq!(accepted.summary, "pauseRequested");
    assert_eq!(accepted.accepted_request_count, 2);
    assert_eq!(accepted.confirmed_interruption_count, 0);
    assert!(accepted.paused_threads.is_empty());
    assert_eq!(project(&control, false, "success").summary, "off");
    assert_eq!(
        project(&control, true, "error").reason.as_deref(),
        Some("quotaReadFailed")
    );
    control.report = Some(Err(Issue::Unavailable));
    assert_eq!(
        project(&control, true, "success").connection,
        BridgeConnection::Unavailable
    );
    control.cancel();
    assert_eq!(project(&control, true, "success").summary, "checking");
}

struct Mock {
    api: Sidecar,
    posts: Arc<Mutex<Vec<(String, Value)>>>,
    task: tokio::task::JoinHandle<()>,
    path: PathBuf,
}
impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn mock(failure: &'static str) -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = Sidecar::new(listener.local_addr().unwrap().port()).unwrap();
    let posts = Arc::new(Mutex::new(vec![]));
    let captured = posts.clone();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut bytes = vec![];
            let (path, body) = loop {
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
                let Some(i) = bytes.windows(4).position(|v| v == b"\r\n\r\n") else {
                    continue;
                };
                let head = std::str::from_utf8(&bytes[..i]).unwrap();
                assert!(!head.to_ascii_lowercase().contains("authorization:"));
                let size = head
                    .lines()
                    .find_map(|line| {
                        line.to_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or_default();
                if bytes.len() < i + 4 + size {
                    continue;
                }
                let path = head
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .strip_prefix("/minimax-desktop/api/v1/")
                    .unwrap()
                    .to_string();
                break (path, bytes[i + 4..].to_vec());
            };
            let active =
                json!({"session_id":"active","status":{"status_type":1},"visibility":"visible"});
            let response = match path.as_str() {
                "agent" => json!({"agents":[{"name":"desktop"}]}),
                "agent/desktop/session?limit=100" => json!({
                    "sessions":[{"session_id":"hidden","status":1,"visibility":"hidden"}],
                    "has_more":true, "next_cursor":"page 2"
                }),
                "agent/desktop/session?limit=100&cursor=page+2" => json!({
                    "sessions":[active.clone(), active.clone(), {"session_id":"idle","status":0}]
                }),
                "session/active" if failure == "finished" => {
                    json!({"session":{"sessionId":"active","status":0}})
                }
                "session/active" => json!({"session":active}),
                "session/active/queue" | "session/active/steer" => {
                    let msg: Value = serde_json::from_slice(&body).unwrap();
                    captured.lock().unwrap().push((path.clone(), msg));
                    match (path.ends_with("/queue"), failure) {
                        (true, "queue") => json!({"success":false}),
                        (true, _) => json!({"item_id":"only-ours"}),
                        (false, "empty") => json!({}),
                        (false, _) => json!({"success":failure!="steer"}),
                    }
                }
                _ => panic!("unexpected request: {path}"),
            }
            .to_string();
            let message=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response);
            socket.write_all(message.as_bytes()).await.unwrap();
        }
    });
    Mock {
        api,
        posts,
        task,
        path: std::env::temp_dir().join(format!("qm-mm-{}.json", Uuid::new_v4())),
    }
}
async fn yes() -> bool {
    true
}

#[tokio::test]
async fn admission_is_persistent_and_running_session_is_rechecked() {
    let (raw, settings) = setup();
    let plan = Plan::new(&raw, &settings, unix_now()).unwrap();
    let m = mock("").await;
    let send = |plan: Plan| {
        let m = &m;
        async move {
            deliver(&m.api, &m.path, &plan, "暂停 {resumeAt}", yes)
                .await
                .unwrap()
        }
    };
    assert_eq!(send(plan.clone()).await.sent, 1);
    assert_eq!(send(plan.clone()).await.sent, 1);
    {
        let posts = m.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0, "session/active/queue");
        assert_eq!(posts[0].1["content"], plan.text("暂停 {resumeAt}").unwrap());
        assert_eq!(posts[1].1, json!({"queue_item_id":"only-ours"}));
    }
    let saved = std::fs::read_to_string(&m.path).unwrap();
    assert!(!saved.contains("active") && !saved.contains("暂停"));
    let mut overlap = plan.clone();
    overlap.cycles.pop();
    send(overlap).await;
    assert_eq!(m.posts.lock().unwrap().len(), 2);
    let mut healthy = plan.clone();
    healthy.cycles.clear();
    send(healthy).await;
    send(plan.clone()).await;
    assert_eq!(m.posts.lock().unwrap().len(), 4);
    std::fs::write(&m.path, b"{}").unwrap();
    assert!(matches!(
        deliver(&m.api, &m.path, &plan, "stop", yes).await,
        Err(Issue::Storage)
    ));
    assert_eq!(m.posts.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn no_resend_after_uncertain_queue_or_steer_and_no_send_after_finish_or_revocation() {
    let (raw, settings) = setup();
    let plan = Plan::new(&raw, &settings, unix_now()).unwrap();
    for (failure, count) in [("queue", 1), ("steer", 2), ("empty", 2), ("finished", 0)] {
        let m = mock(failure).await;
        for _ in 0..2 {
            let report = deliver(&m.api, &m.path, &plan, "stop", yes).await.unwrap();
            assert_eq!(report.uncertain, count > 0);
        }
        assert_eq!(m.posts.lock().unwrap().len(), count);
    }
    let m = mock("").await;
    let attempts = std::sync::atomic::AtomicUsize::new(0);
    let current = || std::future::ready(attempts.fetch_add(1, Ordering::SeqCst) == 0);
    assert!(matches!(
        deliver(&m.api, &m.path, &plan, "stop", current).await,
        Err(Issue::Changed)
    ));
    assert!(m.posts.lock().unwrap().is_empty());
}
