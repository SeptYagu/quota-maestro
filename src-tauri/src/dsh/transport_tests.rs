//! Offline loopback protocol fixtures, not evidence of a real DSH session.
use super::*;
const AUTO_ACCOUNT: &str = "51e9468d-0841-448a-9145-0d46e6319422";
const AUTO_ACCOUNT_B: &str = "501509df-7561-441d-a98e-7a5c92680c93";
const AUTO_SESSION: &str = "session-f5409f91-ec39-462d-9964-596e18e2a36c";
const SECOND_SESSION: &str = "session-f5409f91-ec39-462d-9964-596e18e2a36d";
use std::sync::atomic::AtomicUsize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
    task::JoinSet,
};
use tokio_tungstenite::tungstenite::{handshake::derive_accept_key, protocol::Role};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Behavior {
    Good,
    ProStatus,
    SwitchAccount,
    Cached,
    BadRpcId,
    CrossOrigin,
    DeniedWebSocket,
    Bridge,
    AutoBridge,
}
struct Fixture {
    behavior: Behavior,
    active_b: AtomicBool,
    a_unreadable: AtomicBool,
    b_readable: AtomicBool,
    ws_alive: AtomicBool,
    pong_count: AtomicUsize,
    requests: Mutex<Vec<Value>>,
    close_ws: Notify,
    ws_closed: Notify,
    hold_status: AtomicBool,
    status_started: Notify,
    status_release: Notify,
    status_read: Notify,
    quota_http_status: AtomicUsize,
    fail_status: AtomicBool,
    fail_list: AtomicBool,
    hang_list: AtomicBool,
    list_started: Notify,
    list_count: AtomicUsize,
    idle_on_list: AtomicUsize,
    switch_on_list: AtomicBool,
    second_available: AtomicBool,
    prompt_reply: StdMutex<Value>,
    hang_prompt: AtomicBool,
    prompt_started: Notify,
    weekly_started: Notify,
    weekly_release: Notify,
}
struct Server {
    origin: String,
    fixture: Arc<Fixture>,
    task: JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Server {
    async fn start(behavior: Behavior) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let fixture = Arc::new(Fixture {
            behavior,
            active_b: AtomicBool::new(false),
            a_unreadable: AtomicBool::new(false),
            b_readable: AtomicBool::new(false),
            ws_alive: AtomicBool::new(false),
            pong_count: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            close_ws: Notify::new(),
            ws_closed: Notify::new(),
            hold_status: AtomicBool::new(false),
            status_started: Notify::new(),
            status_release: Notify::new(),
            status_read: Notify::new(),
            quota_http_status: AtomicUsize::new(0),
            fail_status: AtomicBool::new(false),
            fail_list: AtomicBool::new(false),
            hang_list: AtomicBool::new(false),
            list_started: Notify::new(),
            list_count: AtomicUsize::new(0),
            idle_on_list: AtomicUsize::new(0),
            switch_on_list: AtomicBool::new(false),
            second_available: AtomicBool::new(false),
            prompt_reply: StdMutex::new(json!({"accepted":true})),
            hang_prompt: AtomicBool::new(false),
            prompt_started: Notify::new(),
            weekly_started: Notify::new(),
            weekly_release: Notify::new(),
        });
        let shared = fixture.clone();
        let task = tokio::spawn(async move {
            let mut handlers = JoinSet::new();
            loop {
                tokio::select! {
                    accepted=listener.accept()=>{
                        let (stream,_)=accepted.unwrap(); let state=shared.clone();
                        handlers.spawn(async move { handle(stream,state).await; });
                    },
                    Some(result)=handlers.join_next(), if !handlers.is_empty()=> { result.unwrap(); }
                }
            }
        });
        Self {
            origin,
            fixture,
            task,
        }
    }
    fn link(&self) -> String {
        format!("{}/connect?token=SECRET&interactions=none", self.origin)
    }
}

async fn request(stream: &mut TcpStream) -> (String, Vec<(String, String)>, Value) {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut chunk = [0; 4096];
        let count = stream.read(&mut chunk).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&chunk[..count]);
        assert!(bytes.len() < 32768);
        if let Some(index) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let head = std::str::from_utf8(&bytes[..header_end]).unwrap();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let headers: Vec<_> = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(key, value)| (key.to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
    let length = headers
        .iter()
        .find(|(key, _)| key == "content-length")
        .map(|(_, value)| value.parse::<usize>().unwrap())
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let mut chunk = [0; 4096];
        let count = stream.read(&mut chunk).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    let body = if length == 0 {
        Value::Null
    } else {
        serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap()
    };
    (path, headers, body)
}
async fn respond(stream: &mut TcpStream, status: &str, extra: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}
async fn handle(mut stream: TcpStream, state: Arc<Fixture>) {
    let (path, headers, body) = request(&mut stream).await;
    if path.starts_with("/connect?") {
        let location = if state.behavior == Behavior::CrossOrigin {
            "http://example.org/api/remote.mux?token=SECRET"
        } else {
            "./api/remote.mux"
        };
        respond(
            &mut stream,
            "302 Found",
            &format!(
                "Location: {location}\r\nSet-Cookie: peer=fixture-secret; HttpOnly; Path=/\r\n"
            ),
            "",
        )
        .await;
        return;
    }
    let cookie = headers
        .iter()
        .find(|(key, _)| key == "cookie")
        .map(|(_, value)| value.as_str());
    if matches!(state.behavior, Behavior::Bridge | Behavior::AutoBridge) {
        assert!(cookie.is_none());
        assert_eq!(
            headers
                .iter()
                .find(|(key, _)| key == "authorization")
                .map(|(_, value)| value.as_str()),
            Some("Bearer 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
    } else {
        assert_eq!(cookie, Some("peer=fixture-secret"));
    }
    if path == "/api/remote.mux" {
        if state.behavior == Behavior::DeniedWebSocket {
            respond(&mut stream, "403 Forbidden", "", "").await;
            return;
        }
        let key = headers
            .iter()
            .find(|(key, _)| key == "sec-websocket-key")
            .unwrap()
            .1
            .clone();
        let response=format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",derive_accept_key(key.as_bytes()));
        state.ws_alive.store(true, Ordering::Release);
        stream.write_all(response.as_bytes()).await.unwrap();
        let mut ws =
            tokio_tungstenite::WebSocketStream::from_raw_socket(stream, Role::Server, None).await;
        ws.send(Message::Ping(vec![1, 2, 3].into())).await.unwrap();
        loop {
            tokio::select! {
                _=state.close_ws.notified()=>{let _=ws.close(None).await;break;},
                frame=ws.next()=>match frame {
                    Some(Ok(Message::Pong(_)))=>{state.pong_count.fetch_add(1,Ordering::AcqRel);},
                    Some(Ok(Message::Close(_)))|None|Some(Err(_))=>break,
                    Some(Ok(Message::Ping(_)))=>{let _=ws.flush().await;},
                    _=>{},
                }
            }
        }
        state.ws_alive.store(false, Ordering::Release);
        state.ws_closed.notify_one();
        return;
    }
    if !matches!(state.behavior, Behavior::Bridge | Behavior::AutoBridge)
        && !state.ws_alive.load(Ordering::Acquire)
    {
        respond(&mut stream, "401 Unauthorized", "", "").await;
        return;
    }
    let method = body["method"].as_str().unwrap();
    assert_eq!(path, format!("/api/{method}"));
    assert_eq!(body["type"], "client-request");
    assert!(Uuid::parse_str(body["rpcId"].as_str().unwrap()).is_ok());
    let value = match method {
        "codex-subscription/status" => {
            if state.hold_status.swap(false, Ordering::AcqRel) {
                state.status_started.notify_one();
                state.status_release.notified().await;
            }
            let active_b = state.active_b.load(Ordering::Acquire);
            let (a, b) = if state.behavior == Behavior::AutoBridge {
                (AUTO_ACCOUNT, AUTO_ACCOUNT_B)
            } else {
                ("a", "b")
            };
            let mut status = json!({"authenticated":true,"provider":"openai-codex","accounts":[{"id":a,"label":"A","active":!active_b},{"id":b,"label":"B","active":active_b}]});
            if state.behavior == Behavior::ProStatus {
                status["accounts"][0]["planDisplayName"] = json!("ChatGPT Pro");
            }
            status
        }
        "codex-subscription/usage/accounts" => {
            let status = state.quota_http_status.load(Ordering::Acquire);
            if status != 0 {
                respond(&mut stream, &format!("{status} Fixture"), "", "").await;
                return;
            }
            assert_eq!(body["payload"], json!({"force":true}));
            let fetched = now_ms()
                - if state.behavior == Behavior::Cached {
                    60_000
                } else {
                    0
                };
            if state.behavior == Behavior::SwitchAccount {
                state.active_b.store(true, Ordering::Release);
            }
            let (a, b) = if state.behavior == Behavior::AutoBridge {
                (AUTO_ACCOUNT, AUTO_ACCOUNT_B)
            } else {
                ("a", "b")
            };
            let mut usage = json!({"accounts":[{"id":a,"usage":{"fetchedAt":fetched,"rateLimits":[{"id":"codex","windows":[{"windowSeconds":18000,"usedPercent":90,"remainingPercent":10,"resetsAt":fetched/1000+10000},{"windowSeconds":604800,"usedPercent":60,"remainingPercent":40,"resetsAt":fetched/1000+600000}]}]}},{"id":b,"error":"Fixture account not signed in"}]});
            if state.behavior == Behavior::ProStatus {
                usage["accounts"][0]["usage"]["rateLimits"][0]["windows"][0] = json!({"windowSeconds":18000});
            }
            if state.a_unreadable.load(Ordering::Acquire) {
                usage["accounts"][0] = json!({"id":a,"error":"Fixture account not signed in"});
            }
            if state.b_readable.load(Ordering::Acquire) {
                usage["accounts"][1] = json!({"id":b,"usage":{"fetchedAt":fetched,"rateLimits":[{"id":"codex","windows":[{"windowSeconds":18000,"usedPercent":25,"remainingPercent":75,"resetsAt":fetched/1000+7200},{"windowSeconds":604800,"usedPercent":80,"remainingPercent":20,"resetsAt":fetched/1000+300000}]}]}});
            }
            usage
        }
        "session/list" => {
            assert_eq!(body["payload"], json!({"args":{"_request":{}}}));
            if state.hang_list.swap(false, Ordering::AcqRel) {
                state.list_started.notify_one();
                std::future::pending::<()>().await;
            }
            let ordinal = state.list_count.fetch_add(1, Ordering::AcqRel) + 1;
            if state.switch_on_list.swap(false, Ordering::AcqRel) {
                state.active_b.store(true, Ordering::Release);
            }
            let mut items = vec![json!({"sessionId":AUTO_SESSION,"agentAvailable":true,"running":true,"blank":false,"formatStatus":"current","projections":{"kind":"cached","asOfSeq":1,"values":{"title":"Fixture session","modelSelection":{"lastUsed":{"provider":"openai-codex"},"next":{"provider":"other"}}}}})];
            if state.idle_on_list.load(Ordering::Acquire) == ordinal {
                items[0]["running"] = json!(false);
            }
            if state.second_available.load(Ordering::Acquire) {
                let mut second = items[0].clone();
                second["sessionId"] = json!(SECOND_SESSION);
                items.push(second);
            }
            json!({"items":items})
        }
        "session/prompt" => {
            let request = &body["payload"]["args"]["request"];
            assert!(request["sessionId"] == AUTO_SESSION || request["sessionId"] == SECOND_SESSION);
            assert_eq!(request["mode"], "steer");
            assert_eq!(request["content"], json!([{"type":"text","text":"暂停"}]));
            assert!(Uuid::parse_str(request["requestId"].as_str().unwrap()).is_ok());
            if state.hang_prompt.swap(false, Ordering::AcqRel) {
                state.requests.lock().await.push(body.clone());
                state.prompt_started.notify_one();
                std::future::pending::<()>().await;
            }
            state.prompt_reply.lock().unwrap().clone()
        }
        WEEKLY_MODELS | WEEKLY_ACTIVATE => {
            state.weekly_started.notify_one();
            if state.behavior != Behavior::AutoBridge {
                state.weekly_release.notified().await;
            }
            if method == WEEKLY_ACTIVATE {
                json!({"status":"sent","sessionId":AUTO_SESSION,"profileId":"a".repeat(64)})
            } else {
                json!({"models":[{"id":"fixture","efforts":["high","low"]}],"profileId":"a".repeat(64)})
            }
        }
        _ => panic!("Unexpected fixture method"),
    };
    let rpc_id = if state.behavior == Behavior::BadRpcId {
        json!("wrong")
    } else {
        body["rpcId"].clone()
    };
    let failed = (method == "codex-subscription/status" && state.fail_status.swap(false, Ordering::AcqRel))
        || (method == "session/list" && state.fail_list.swap(false, Ordering::AcqRel));
    let response = json!({"type":"server-response","rpcId":rpc_id,"result":{"ok":!failed,"value":value}}).to_string();
    if method == "codex-subscription/status" {
        state.status_read.notify_one();
    }
    state.requests.lock().await.push(body);
    respond(
        &mut stream,
        "200 OK",
        "Content-Type: application/json\r\n",
        &response,
    )
    .await;
}

#[tokio::test]
async fn pairing_owns_websocket_and_sends_exact_namespaced_http_envelopes() {
    let server = Server::start(Behavior::Good).await;
    let manager = Manager::default();
    let status = manager.connect(&server.link()).await.unwrap();
    assert!(status.connected);
    assert!(status.error.is_none(), "{:?}", status.error);
    assert!(status.sessions.is_empty());
    assert_eq!(server.fixture.list_count.load(Ordering::Acquire), 0);
    assert_eq!(
        manager.origin().await.as_deref(),
        Some(server.origin.as_str())
    );
    let first_instance = status.instance_id.unwrap();
    let raw = manager.read_usage("a").await.unwrap();
    assert_eq!(raw.five_hour.used_percent, Some(90.0));
    let result = manager
        .pause(
            "a",
            &["session-f5409f91-ec39-462d-9964-596e18e2a36c".into()],
            "暂停",
            |_| true,
        )
        .await;
    assert!(result.accepted);
    assert!(!result.stopped);
    assert_eq!(result.sessions.len(), 1);
    assert!(server.fixture.pong_count.load(Ordering::Acquire) > 0);
    let requests = server.fixture.requests.lock().await.clone();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request["method"] == "session/prompt")
            .count(),
        1
    );
    manager.disconnect().await;
    assert!(!manager.status().await.connected);
    timeout(Duration::from_secs(2), server.fixture.ws_closed.notified())
        .await
        .unwrap();
    let status = manager.connect(&server.link()).await.unwrap();
    assert_ne!(status.instance_id.as_deref(), Some(first_instance.as_str()));
    manager.disconnect().await;
}
#[tokio::test]
async fn account_plan_visible_only_on_status_can_explain_an_empty_short_window() {
    let server = Server::start(Behavior::ProStatus).await;
    let manager = Manager::default();
    manager.connect(&server.link()).await.unwrap();
    let reading = manager.read_usage("a").await.unwrap();
    assert!(reading.weekly_only());
    assert_eq!(reading.weekly.used_percent, Some(60.0));
    manager.disconnect().await;
}

#[tokio::test]
async fn switched_account_and_earlier_flight_never_become_fresh_usage() {
    for behavior in [
        Behavior::SwitchAccount,
        Behavior::Cached,
        Behavior::BadRpcId,
    ] {
        let server = Server::start(behavior).await;
        let manager = Manager::default();
        manager.connect(&server.link()).await.unwrap();
        assert!(manager.read_usage("a").await.is_err());
        manager.disconnect().await;
    }
}
#[tokio::test]
async fn invalid_targets_are_not_prompted_and_partial_results_are_explicit() {
    let server = Server::start(Behavior::Good).await;
    let manager = Manager::default();
    manager.connect(&server.link()).await.unwrap();
    let result = manager
        .pause(
            "a",
            &[
                "missing".into(),
                "session-f5409f91-ec39-462d-9964-596e18e2a36c".into(),
            ],
            "暂停",
            |_| true,
        )
        .await;
    assert!(result.accepted);
    assert!(!result.stopped);
    assert!(!result.sessions[0].accepted);
    assert!(result.sessions[1].accepted);
    assert_eq!(result.sessions[0].outcome, PauseOutcome::Skipped);
    assert_eq!(result.sessions[1].outcome, PauseOutcome::Accepted);
    assert!(result.sessions[0].request_id.is_none());
    assert!(result.sessions[1].request_id.is_some());
    assert_eq!(
        server
            .fixture
            .requests
            .lock()
            .await
            .iter()
            .filter(|request| request["method"] == "session/prompt")
            .count(),
        1
    );
    manager.disconnect().await;
}
#[tokio::test]
async fn closed_mux_invalidates_native_connection() {
    let server = Server::start(Behavior::Good).await;
    let manager = Manager::default();
    manager.connect(&server.link()).await.unwrap();
    server.fixture.close_ws.notify_one();
    timeout(Duration::from_secs(2), server.fixture.ws_closed.notified())
        .await
        .unwrap();
    assert!(!manager.status().await.connected);
    assert!(manager.read_usage("a").await.is_err());
}
struct TempRecord {
    directory: std::path::PathBuf,
    path: std::path::PathBuf,
}
impl Drop for TempRecord {
    fn drop(&mut self) {
        // These exact absolute paths are created below under a new UUID-owned
        // directory. Never recurse or delete any caller-provided path.
        if self.path.parent() == Some(self.directory.as_path()) {
            let _ = std::fs::remove_file(&self.path);
            let _ = std::fs::remove_dir(&self.directory);
        }
    }
}
async fn fixture_record(origin: &str) -> TempRecord {
    let directory =
        std::env::temp_dir().join(format!("codex-overlay-dsh-fixture-{}", Uuid::new_v4()));
    tokio::fs::create_dir(&directory).await.unwrap();
    let directory = tokio::fs::canonicalize(directory).await.unwrap();
    let id = Uuid::new_v4().to_string();
    let path = directory.join(format!("{id}.json"));
    let value = json!({"schemaVersion":1,"instanceId":id,"origin":origin,"token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","profileLabel":"Offline fixture"});
    tokio::fs::write(&path, value.to_string()).await.unwrap();
    TempRecord { directory, path }
}
#[tokio::test]
async fn companion_uses_bearer_and_record_rotation_invalidates_the_binding() {
    let server = Server::start(Behavior::Bridge).await;
    let manager = Manager::default();
    let record = fixture_record(&server.origin).await;
    let prepared = manager
        .prepare_bridge_in_directory(&record.path, &record.directory)
        .await
        .unwrap();
    let status = {
        let mut installation = manager.installation().await;
        assert!(installation.accepts(&prepared));
        installation.install(prepared)
    };
    assert!(status.connected);
    assert!(status.error.is_none());
    assert!(manager.read_usage("a").await.is_ok());
    let pause = manager
        .pause(
            "a",
            &["session-f5409f91-ec39-462d-9964-596e18e2a36c".into()],
            "暂停",
            |_| true,
        )
        .await;
    assert!(pause.accepted);
    assert!(!pause.stopped);
    assert!(!server.fixture.ws_alive.load(Ordering::Acquire));
    let requests_before = server.fixture.requests.lock().await.len();
    let mut value: Value =
        serde_json::from_slice(&tokio::fs::read(&record.path).await.unwrap()).unwrap();
    value["token"] = json!("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210");
    tokio::fs::write(&record.path, value.to_string())
        .await
        .unwrap();
    assert_eq!(
        manager.weekly_rpc(status.instance_id.as_deref().unwrap(), WEEKLY_ACTIVATE, json!({}), &|| {
            panic!("discovery changed before submission")
        }).await,
        Err(WeeklyFailure::NotSent)
    );
    assert!(!manager.status().await.connected);
    assert!(manager.read_usage("a").await.is_err());
    assert_eq!(requests_before, server.fixture.requests.lock().await.len());
}
#[tokio::test]
async fn discovery_records_cannot_escape_the_selected_directory_or_filename_identity() {
    let one = fixture_record("http://127.0.0.1:1").await;
    let two = fixture_record("http://127.0.0.1:2").await;
    assert!(bridge::read_record_in_directory(&one.path, &two.directory)
        .await
        .is_err());
    let mut value: Value =
        serde_json::from_slice(&tokio::fs::read(&one.path).await.unwrap()).unwrap();
    value["instanceId"] = json!(Uuid::new_v4().to_string());
    tokio::fs::write(&one.path, value.to_string())
        .await
        .unwrap();
    assert!(bridge::read_record_in_directory(&one.path, &one.directory)
        .await
        .is_err());
}
#[tokio::test]
async fn ordinary_dsh_reads_keep_the_five_second_http_budget() {
    let server = Server::start(Behavior::Good).await;
    let manager = Manager::default();
    manager.connect(&server.link()).await.unwrap();
    server.fixture.hold_status.store(true, Ordering::Release);
    let reading = manager.read_usage("a");
    tokio::pin!(reading);
    tokio::select! {
        _ = server.fixture.status_started.notified() => {}
        _ = &mut reading => panic!("ordinary read did not reach the fixture"),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    assert!(timeout(Duration::from_millis(100), reading).await.unwrap().is_err());
    tokio::time::resume();
}

#[tokio::test(start_paused = true)]
async fn waiting_for_the_weekly_connection_times_out_before_submission() {
    let manager = Manager::default();
    let _held = manager.inner.lock().await;
    let started = tokio::time::Instant::now();
    let result = manager.weekly_rpc("fixture", WEEKLY_ACTIVATE, json!({}), &|| {
        panic!("still waiting for the connection")
    }).await;
    assert_eq!(started.elapsed(), Duration::from_secs(5));
    assert_eq!(result, Err(WeeklyFailure::NotSent));
}

#[tokio::test]
async fn weekly_operations_allow_bridge_replies_beyond_the_poll_budget_and_bound_late_replies() {
    let server = Server::start(Behavior::Bridge).await;
    let record = fixture_record(&server.origin).await;
    let manager = Manager::default();
    let prepared = manager.prepare_bridge_in_directory(&record.path, &record.directory).await.unwrap();
    let instance = manager.installation().await.install(prepared).instance_id.unwrap();
    let payload = || json!({"accountId":AUTO_ACCOUNT,"requestId":Uuid::new_v4(),
        "model":"fixture","effort":"low"});
    let start_count = server.fixture.requests.lock().await.len();
    assert_eq!(manager.weekly_rpc(&instance, WEEKLY_ACTIVATE, payload(), &|| false).await,
        Err(WeeklyFailure::NotSent));
    assert_eq!(server.fixture.requests.lock().await.len(), start_count);
    assert_eq!(HTTP_BUDGET, Duration::from_secs(5));
    for (method, seconds) in [(WEEKLY_ACTIVATE, 4), (WEEKLY_MODELS, 6), (WEEKLY_ACTIVATE, 6), (WEEKLY_ACTIVATE, 18)] {
        let body = if method == WEEKLY_ACTIVATE { payload() } else { json!({"accountId":AUTO_ACCOUNT}) };
        let rpc = manager.weekly_rpc(&instance, method, body, &|| true);
        tokio::pin!(rpc);
        tokio::select! {
            _ = server.fixture.weekly_started.notified() => {}
            result = &mut rpc => panic!("fixture did not receive the request: {result:?}"),
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        if seconds > 17 {
            assert_eq!(rpc.await, Err(WeeklyFailure::Unknown));
            tokio::time::resume();
        } else {
            assert!(timeout(Duration::from_millis(100), &mut rpc).await.is_err());
            tokio::time::resume();
            server.fixture.weekly_release.notify_one();
            let response = rpc.await.unwrap();
            if method == WEEKLY_ACTIVATE {
                assert_eq!(response["status"], "sent");
            } else {
                assert!(response["models"].is_array());
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn pause_total_budget_includes_waiting_for_another_operation() {
    let manager = Manager::default();
    let _held = manager.inner.lock().await;
    let started = tokio::time::Instant::now();
    let result = manager
        .pause(
            "a",
            &[AUTO_SESSION.into(), SECOND_SESSION.into()],
            "暂停",
            |_| panic!("the connection lock is still held"),
        )
        .await;
    assert_eq!(started.elapsed(), Duration::from_secs(10));
    assert_eq!(result.sessions.len(), 2);
    assert!(result.sessions.iter().all(|s| s.outcome == PauseOutcome::NotSent && s.request_id.is_none()));
}

#[tokio::test]
async fn a_timeout_after_submission_does_not_consume_the_remaining_targets() {
    let server = Server::start(Behavior::Good).await;
    server.fixture.second_available.store(true, Ordering::Release);
    server.fixture.hang_prompt.store(true, Ordering::Release);
    let manager = Manager::default();
    manager.connect(&server.link()).await.unwrap();
    let ids = [AUTO_SESSION.into(), SECOND_SESSION.into()];
    let pause = manager.pause("a", &ids, "暂停", |_| true);
    tokio::pin!(pause);
    tokio::select! {
        _ = server.fixture.prompt_started.notified() => {},
        _ = &mut pause => panic!("the fixture has not answered"),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    let result = pause.await;
    tokio::time::resume();
    assert_eq!(result.sessions[0].outcome, PauseOutcome::Unknown);
    assert!(result.sessions[0].request_id.is_some());
    assert_eq!(result.sessions[1].outcome, PauseOutcome::Skipped);
    assert!(result.sessions[1].request_id.is_none());
    assert_eq!(prompted(&server).await, [AUTO_SESSION]);
}

async fn prompted(server: &Server) -> Vec<String> {
    server.fixture.requests.lock().await.iter()
        .filter(|r| r["method"] == "session/prompt")
        .map(|r| r["payload"]["args"]["request"]["sessionId"].as_str().unwrap().to_owned())
        .collect()
}

async fn pause_fixture(server: &Server, ids: &[&str]) -> (Arc<crate::commands::ProviderRuntime>, RawCodexUsage) {
    use crate::config::{ConfigManager, OverlaySettings, Provider};
    let directory = std::env::temp_dir().join(format!("quota-dsh-pause-{}", Uuid::new_v4()));
    let mut settings = OverlaySettings {
        provider: Provider::Dsh,
        language: "zh-CN".into(),
        dsh_base_url: server.origin.clone(),
        dsh_session_ids: ids.iter().map(|s| s.to_string()).collect(),
        dsh_account_id: "a".into(),
        ..Default::default()
    };
    settings.preference_mut(Provider::Dsh).protection_enabled = true;
    let app = Arc::new(crate::commands::AppState::new(
        ConfigManager::with_runtime_dir(directory), settings.clone(),
    ));
    settings.dsh_instance_id = app.dsh.connect(&server.link()).await.unwrap().instance_id.unwrap();
    app.monitors.synchronize(&app, &settings).await;
    let state = app.monitors.get(Provider::Dsh);
    let mut raw = state.dsh.read_usage("a").await.unwrap();
    raw.five_hour.used_percent = Some(100.0);
    (state, raw)
}

async fn observe_pause(
    state: &Arc<crate::commands::ProviderRuntime>, sample: &RawCodexUsage,
) -> crate::pause_control::status::AutoPauseStatus {
    state.seed_usage(sample.to_ui(None, None));
    *state.tray_read_status.lock().await = crate::tray::TrayReadStatus::Success;
    let settings = state.settings.lock().await.clone();
    crate::dsh_control::schedule(state, settings, sample.clone(), state.source_generation.load(Ordering::Acquire));
    timeout(Duration::from_secs(5), async {
        while state.dsh_control.lock().unwrap().running {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }).await.expect("the fixture should settle");
    crate::pause_control::status::snapshot(state).await
}

#[tokio::test]
async fn new_activity_is_discovered_and_each_session_only_receives_one_prompt_per_cycle() {
    let server = Server::start(Behavior::Good).await;
    let (runtime, mut sample) = pause_fixture(&server, &[]).await;
    let partial = observe_pause(&runtime, &sample).await;
    assert_eq!(partial.accepted_request_count, 1);
    assert_eq!(partial.summary, "pauseRequested");
    assert_eq!(partial.targets.len(), 1);
    assert_eq!(prompted(&server).await, [AUTO_SESSION]);
    server.fixture.second_available.store(true, Ordering::Release);
    let complete = observe_pause(&runtime, &sample).await;
    assert_eq!(complete.accepted_request_count, 2);
    assert_eq!(complete.confirmed_interruption_count, 0);
    assert_eq!(complete.summary, "pauseRequested");
    assert_eq!(complete.targets.len(), 2);
    assert!(complete.targets.iter().all(|t| t.phase == "accepted" && t.active));
    sample.five_hour.used_percent = Some(90.0);
    let recovered = observe_pause(&runtime, &sample).await;
    assert_eq!(recovered.summary, "armed");
    assert_eq!(recovered.accepted_request_count, 2);
    assert!(recovered.targets.iter().all(|t| !t.active));
    sample.five_hour.used_percent = Some(100.0);
    assert_eq!(observe_pause(&runtime, &sample).await.summary, "armed");
    assert_eq!(prompted(&server).await, [AUTO_SESSION, SECOND_SESSION]);
    sample.five_hour.resets_at = Some(sample.fetched_at + 18_000);
    let new_cycle = observe_pause(&runtime, &sample).await;
    assert_eq!(new_cycle.accepted_request_count, 4);
    assert_eq!(prompted(&server).await, [AUTO_SESSION, SECOND_SESSION, AUTO_SESSION, SECOND_SESSION]);
    std::fs::remove_dir_all(runtime.config_manager.runtime_dir()).unwrap();
}

#[tokio::test]
async fn refused_and_unconfirmed_submissions_are_never_replayed_or_reported_after_recovery() {
    for (reply, phase, reason) in [
        (json!({"accepted":false}), "failed", "deliveryFailed"),
        (json!({}), "unknown", "submissionUnknown"),
    ] {
        let server = Server::start(Behavior::Good).await;
        *server.fixture.prompt_reply.lock().unwrap() = reply;
        let (runtime, mut sample) = pause_fixture(&server, &[AUTO_SESSION]).await;
        for _ in 0..2 {
            let status = observe_pause(&runtime, &sample).await;
            assert_eq!(status.reason.as_deref(), Some(reason));
            assert_eq!(status.targets[0].phase, phase);
            assert_eq!(status.accepted_request_count, 0);
            crate::commands::process_usage_error(&NoWindow, &runtime).await;
            let error = crate::pause_control::status::snapshot(&runtime).await;
            assert_eq!(error.summary, "needsAttention");
            assert!(!error.targets[0].active);
        }
        assert_eq!(prompted(&server).await, [AUTO_SESSION]);
        sample.five_hour.used_percent = Some(90.0);
        let status = observe_pause(&runtime, &sample).await;
        assert_eq!(status.summary, "armed");
        assert!(status.reason.is_none());
        assert!(!status.targets[0].active);
        std::fs::remove_dir_all(runtime.config_manager.runtime_dir()).unwrap();
    }
}

#[tokio::test]
async fn redirect_and_websocket_rejection_do_not_expose_secret_or_fallback() {
    for behavior in [Behavior::CrossOrigin, Behavior::DeniedWebSocket] {
        let server = Server::start(behavior).await;
        let manager = Manager::default();
        let error = manager.connect(&server.link()).await.unwrap_err();
        assert!(!error.contains("SECRET"));
        assert!(!manager.status().await.connected);
        assert!(server.fixture.requests.lock().await.is_empty());
    }
}

// These exercise the native startup entry directly: no Settings webview, no
// real DSH, no installation, no local Codex files or named-pipe transport.
struct NoWindow;
impl crate::tray::TrayPresentationSink for NoWindow {
    fn present(&self, _: crate::tray::TrayPresentation) {}
    fn app_handle(&self) -> Option<&tauri::AppHandle> {
        None
    }
}
impl crate::commands::UsageSource for NoWindow {
    async fn read_usage(&self, state: &crate::commands::ProviderRuntime) -> Result<RawCodexUsage, String> {
        let generation = state.source_generation.load(Ordering::Acquire);
        let settings = state.settings.lock().await.clone();
        crate::commands::read_dsh_usage(state, &settings, generation).await
    }
}
/// Like `NoWindow`, but remembers the text the tray shows.
#[derive(Default)]
struct Tray(std::sync::Mutex<String>);
impl Tray {
    fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
}
impl crate::tray::TrayPresentationSink for Tray {
    fn present(&self, frame: crate::tray::TrayPresentation) {
        *self.0.lock().unwrap() = frame.tooltip;
    }
    fn app_handle(&self) -> Option<&tauri::AppHandle> {
        None
    }
}
impl crate::commands::UsageSource for Tray {
    async fn read_usage(&self, state: &crate::commands::ProviderRuntime) -> Result<RawCodexUsage, String> {
        crate::commands::UsageSource::read_usage(&NoWindow, state).await
    }
}
struct AutoRuntime {
    directory: std::path::PathBuf,
    state: Arc<crate::commands::AppState>,
    record: std::path::PathBuf,
    id: String,
}
impl Drop for AutoRuntime {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}
impl AutoRuntime {
    async fn new(server: &Server) -> Self {
        Self::configured(server, false).await
    }
    async fn configured(server: &Server, protection_enabled: bool) -> Self {
        let directory =
            std::env::temp_dir().join(format!("overlay-auto-fixture-{}", Uuid::new_v4()));
        std::fs::create_dir_all(directory.join("dsh-bridges")).unwrap();
        let manager = crate::config::ConfigManager::with_runtime_dir(directory.clone());
        let mut settings = crate::config::OverlaySettings {
            provider: crate::config::Provider::Dsh,
            language: "zh-CN".into(),
            ..Default::default()
        };
        let dsh_pref = settings.preference_mut(crate::config::Provider::Dsh);
        dsh_pref.protection_enabled = protection_enabled;
        dsh_pref.five_hour_threshold_percent = 100;
        dsh_pref.weekly_threshold_percent = 100;
        manager.save_settings_checked(&settings).unwrap();
        let id = Uuid::new_v4().to_string();
        let record = directory.join("dsh-bridges").join(format!("{id}.json"));
        tokio::fs::write(
            &record,
            json!({"schemaVersion":1,"instanceId":id,"origin":server.origin,
            "token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "updatedAt":now_ms(),"profileId":"a".repeat(64)})
            .to_string(),
        )
        .await
        .unwrap();
        Self {
            directory,
            state: Arc::new(crate::commands::AppState::for_test(manager)),
            record,
            id,
        }
    }
}
async fn assert_no_pause(server: &Server) {
    assert!(!server
        .fixture
        .requests
        .lock()
        .await
        .iter()
        .any(|request| request["method"] == "session/prompt"));
}

async fn enable_provider_monitors(runtime: &AutoRuntime) {
    let settings = {
        let mut settings = runtime.state.settings.lock().await;
        settings.migrate();
        settings.provider = crate::config::Provider::Codex;
        runtime.state.config_manager.save_settings_checked(&settings).unwrap();
        settings.clone()
    };
    runtime.state.displayed_provider.store(settings.provider.index(), Ordering::Release);
    runtime.state.monitors.synchronize(&runtime.state, &settings).await;
}

#[tokio::test]
async fn automatic_dsh_connects_and_binds_in_background_without_resetting_other_providers() {
    use crate::config::Provider;
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    enable_provider_monitors(&runtime).await;
    let registry = &runtime.state.monitors;
    let codex = registry.get(Provider::Codex);
    let claude = registry.get(Provider::Claude);
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let settings = runtime.state.settings.lock().await.clone();
    assert_eq!(settings.provider, Provider::Codex);
    assert_eq!(settings.dsh_account_id, AUTO_ACCOUNT);
    assert!(Arc::ptr_eq(&codex, &registry.get(Provider::Codex)));
    assert!(Arc::ptr_eq(&claude, &registry.get(Provider::Claude)));
    let dsh = registry.get(Provider::Dsh);
    assert_eq!(dsh.polling.lock().unwrap().immediate_requests, 1);
    let usage = crate::commands::refresh_usage(&NoWindow, &dsh).await.unwrap();
    assert!(usage.five_hour_remaining_percent.is_some());
    assert!(codex.last_usage().is_none());
    assert!(dsh.config_manager.burn_rate_state_path().is_file());
    let status = runtime.state.dsh.cached_status();
    crate::commands::bind_dsh_targets(&NoWindow, &runtime.state, AUTO_ACCOUNT.into(),
        vec![], status.instance_id.clone().unwrap(), status.connection_revision).await.unwrap();
    assert_eq!(dsh.polling.lock().unwrap().immediate_requests, 2);
    crate::commands::bind_dsh_targets(&NoWindow, &runtime.state, AUTO_ACCOUNT.into(),
        vec![], status.instance_id.clone().unwrap(), status.connection_revision).await.unwrap();
    assert_eq!(dsh.polling.lock().unwrap().immediate_requests, 3);
    let generation = registry.get(Provider::Dsh).source_generation.load(Ordering::Acquire);
    crate::commands::apply_settings_patch(&NoWindow, &runtime.state, json!({"provider":"claude"}), false).await.unwrap();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert_eq!(runtime.state.settings.lock().await.provider, Provider::Claude);
    assert!(runtime.state.settings.lock().await.dsh_session_ids.is_empty());
    assert_eq!(runtime.state.dsh.cached_status().connection_revision, status.connection_revision);
    assert_eq!(registry.get(Provider::Dsh).source_generation.load(Ordering::Acquire), generation);
    crate::commands::apply_settings_patch(&NoWindow, &runtime.state,
        json!({"providerPreferences":{"dsh":{"monitorEnabled":false}}}), false).await.unwrap();
    let requests = server.fixture.requests.lock().await.len();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert_eq!(server.fixture.requests.lock().await.len(), requests);
    assert!(!runtime.state.dsh.cached_status().connected);
    assert!(crate::commands::refresh_usage(&NoWindow, &registry.get(Provider::Dsh)).await.is_err());
    crate::commands::apply_settings_patch(&NoWindow, &runtime.state,
        json!({"providerPreferences":{"dsh":{"monitorEnabled":true}}}), false).await.unwrap();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(runtime.state.dsh.cached_status().connected);
    assert!(runtime.state.settings.lock().await.dsh_session_ids.is_empty());
    assert_eq!(runtime.state.settings.lock().await.provider, Provider::Claude);
    assert_no_pause(&server).await;
    assert!(crate::commands::apply_settings_patch(&NoWindow, &runtime.state,
        json!({"dshAccountId":AUTO_ACCOUNT,"dshSessionIds":[AUTO_SESSION]}), false).await.is_err(),
        "a generic patch must not bypass the guarded connection revision");
    assert!(runtime.state.settings.lock().await.dsh_session_ids.is_empty());
}

#[tokio::test]
async fn disabling_background_dsh_cancels_an_automatic_handshake_before_installation() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    enable_provider_monitors(&runtime).await;
    server.fixture.hold_status.store(true, Ordering::Release);
    let state = runtime.state.clone();
    let attempt = tokio::spawn(async move { auto::reconcile(&NoWindow, &state, false).await; });
    timeout(Duration::from_secs(2), server.fixture.status_started.notified()).await.unwrap();
    crate::commands::apply_settings_patch(&NoWindow, &runtime.state,
        json!({"providerPreferences":{"dsh":{"monitorEnabled":false}}}), false).await.unwrap();
    timeout(Duration::from_secs(2), attempt).await.unwrap().unwrap();
    server.fixture.status_release.notify_one();
    assert!(!runtime.state.dsh.cached_status().connected);
    assert!(runtime.state.settings.lock().await.dsh_instance_id.is_empty());
    assert_eq!(runtime.state.settings.lock().await.provider, crate::config::Provider::Codex);
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn native_disconnect_clears_background_dsh_binding_and_stays_suspended() {
    use crate::config::Provider;
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    enable_provider_monitors(&runtime).await;
    let registry = &runtime.state.monitors;
    let codex = registry.get(Provider::Codex);
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let status = runtime.state.dsh.cached_status();
    crate::commands::bind_dsh_targets(&NoWindow, &runtime.state, AUTO_ACCOUNT.into(),
        vec![], status.instance_id.unwrap(), status.connection_revision).await.unwrap();
    let disconnected = crate::commands::disconnect_dsh(&NoWindow, &runtime.state).await.unwrap();
    assert!(!disconnected.connected);
    assert_eq!(disconnected.auto_phase, "suspended");
    let settings = runtime.state.config_manager.load_settings();
    assert_eq!(settings.provider, Provider::Codex);
    assert!(settings.dsh_instance_id.is_empty());
    assert!(settings.dsh_account_id.is_empty());
    assert!(settings.dsh_session_ids.is_empty());
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(!runtime.state.dsh.cached_status().connected);
    assert!(Arc::ptr_eq(&codex, &registry.get(Provider::Codex)));
    assert!(registry.get(Provider::Dsh).monitor_enabled.load(Ordering::Acquire));
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn native_startup_is_read_only_until_an_enabled_protection_gets_a_low_reading() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::configured(&server, true).await;
    let local = Arc::new(crate::pause_control::testing::ScriptedTransport::new());
    runtime
        .state
        .monitors
        .get(crate::config::Provider::Codex)
        .auto_pause
        .lock()
        .unwrap()
        .set_transport(local.clone());
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    dsh.auto_pause.lock().unwrap().set_transport(local.clone());
    let settings = runtime.state.settings.lock().await.clone();
    assert_eq!(settings.dsh_account_id, AUTO_ACCOUNT);
    assert_eq!(settings.dsh_instance_id, runtime.id);
    assert_eq!(settings.dsh_profile_id, "a".repeat(64));
    assert!(settings.dsh_session_ids.is_empty());
    assert!(settings.preference(crate::config::Provider::Dsh).protection_enabled);
    assert_eq!(
        runtime.state.dsh_auto.status(&runtime.state.dsh).auto_phase,
        "ready"
    );
    let revision = runtime.state.settings_revision.load(Ordering::Acquire);
    let generation = dsh.source_generation.load(Ordering::Acquire);
    let connection_revision = runtime.state.dsh.cached_status().connection_revision;
    let disk = tokio::fs::read(runtime.directory.join("settings.json"))
        .await
        .unwrap();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(Arc::ptr_eq(&dsh, &runtime.state.monitors.get(crate::config::Provider::Dsh)));
    assert_eq!(
        runtime.state.settings_revision.load(Ordering::Acquire),
        revision
    );
    assert_eq!(
        dsh.source_generation.load(Ordering::Acquire),
        generation
    );
    assert_eq!(
        runtime.state.dsh.cached_status().connection_revision,
        connection_revision
    );
    assert_eq!(
        tokio::fs::read(runtime.directory.join("settings.json"))
            .await
            .unwrap(),
        disk
    );
    assert_no_pause(&server).await;
    assert_eq!(server.fixture.list_count.load(Ordering::Acquire), 0);
    let usage = crate::commands::refresh_usage(&NoWindow, &dsh)
        .await
        .unwrap();
    assert!(
        usage.five_hour_remaining_percent.unwrap()
            <= settings
                .preference(crate::config::Provider::Dsh)
                .five_hour_threshold_percent
    );
    timeout(Duration::from_secs(3), async {
        while dsh.dsh_control.lock().unwrap().running {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }).await.unwrap();
    assert_eq!(prompted(&server).await, [AUTO_SESSION]);
    assert_eq!(server.fixture.list_count.load(Ordering::Acquire), 2);
    assert!(local.calls().is_empty());
    let text = String::from_utf8(disk).unwrap();
    assert!(!text.contains("0123456789abcdef"));
    assert!(!text.contains("token"));
}

#[tokio::test]
async fn late_automatic_handshake_cannot_commit_after_native_disconnect_and_retry_is_explicit() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    server.fixture.hold_status.store(true, Ordering::Release);
    let state = runtime.state.clone();
    let attempt = tokio::spawn(async move {
        auto::reconcile(&NoWindow, &state, false).await;
    });
    timeout(
        Duration::from_secs(2),
        server.fixture.status_started.notified(),
    )
    .await
    .unwrap();
    runtime.state.dsh_auto.suspend(&runtime.state.dsh);
    timeout(Duration::from_secs(2), attempt)
        .await
        .unwrap()
        .unwrap();
    server.fixture.status_release.notify_one();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    assert!(!runtime.state.dsh.cached_status().connected);
    assert!(runtime.state.settings.lock().await.dsh_base_url.is_empty());
    assert_eq!(dsh.source_generation.load(Ordering::Acquire), 0);
    runtime.state.dsh_auto.retry(&runtime.state.dsh);
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(runtime.state.dsh.cached_status().connected);
    assert!(runtime
        .state
        .settings
        .lock()
        .await
        .dsh_session_ids
        .is_empty());
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn prepared_connection_waiting_for_commit_cannot_override_provider_change() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    let gate = runtime.state.settings_patch.lock().await;
    let state = runtime.state.clone();
    let attempt = tokio::spawn(async move {
        auto::reconcile(&NoWindow, &state, false).await;
    });
    timeout(
        Duration::from_secs(2),
        server.fixture.status_read.notified(),
    )
    .await
    .unwrap();
    runtime
        .state
        .dsh_auto
        .provider_selected(&runtime.state.dsh, crate::config::Provider::Codex);
    drop(gate);
    timeout(Duration::from_secs(2), attempt)
        .await
        .unwrap()
        .unwrap();
    assert!(runtime
        .state
        .settings
        .lock()
        .await
        .dsh_instance_id
        .is_empty());
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    assert_eq!(runtime.state.settings_revision.load(Ordering::Acquire), 0);
    assert_eq!(dsh.source_generation.load(Ordering::Acquire), 0);
    assert!(!runtime.state.dsh.cached_status().connected);
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn automatic_reconnect_and_active_account_change_clear_targets_without_resetting_source_every_scan(
) {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let status = runtime.state.dsh.cached_status();
    crate::commands::bind_dsh_targets(
        &NoWindow,
        &runtime.state,
        AUTO_ACCOUNT.into(),
        vec![],
        status.instance_id.clone().unwrap(),
        status.connection_revision,
    )
    .await
    .unwrap();
    assert!(runtime.state.settings.lock().await.dsh_session_ids.is_empty());
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(runtime.state.settings.lock().await.dsh_session_ids.is_empty());
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    server.fixture.active_b.store(true, Ordering::Release);
    let generation = dsh.source_generation.load(Ordering::Acquire);
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let settings = runtime.state.settings.lock().await.clone();
    assert_eq!(settings.dsh_account_id, AUTO_ACCOUNT_B);
    assert!(settings.dsh_session_ids.is_empty());
    assert!(
        dsh.source_generation.load(Ordering::Acquire) > generation
    );
    let current = runtime.state.monitors.get(crate::config::Provider::Dsh);
    assert!(!Arc::ptr_eq(&dsh, &current));
    assert!(current.source_generation.load(Ordering::Acquire) > generation);
    assert!(crate::commands::bind_dsh_targets(
        &NoWindow,
        &runtime.state,
        AUTO_ACCOUNT.into(),
        vec![],
        status.instance_id.clone().unwrap(),
        status.connection_revision
    )
    .await
    .is_err());
    runtime.state.dsh_auto.retry(&runtime.state.dsh);
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(runtime
        .state
        .settings
        .lock()
        .await
        .dsh_session_ids
        .is_empty());
    assert!(crate::commands::bind_dsh_targets(
        &NoWindow,
        &runtime.state,
        AUTO_ACCOUNT_B.into(),
        vec![],
        status.instance_id.unwrap(),
        status.connection_revision
    )
    .await
    .is_err());
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn multiple_companions_are_ambiguous_and_discovery_never_changes_other_provider() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    let id2 = Uuid::new_v4().to_string();
    let mut record: Value =
        serde_json::from_slice(&tokio::fs::read(&runtime.record).await.unwrap()).unwrap();
    record["instanceId"] = json!(id2);
    record["profileId"] = json!("b".repeat(64));
    tokio::fs::write(
        runtime
            .directory
            .join("dsh-bridges")
            .join(format!("{id2}.json")),
        record.to_string(),
    )
    .await
    .unwrap();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert_eq!(
        runtime.state.dsh_auto.status(&runtime.state.dsh).auto_phase,
        "ambiguous"
    );
    assert!(runtime
        .state
        .settings
        .lock()
        .await
        .dsh_account_id
        .is_empty());
    let read_only_requests = server.fixture.requests.lock().await.len();
    assert_eq!(read_only_requests, 2);
    assert!(server.fixture.requests.lock().await.iter().all(|r| r["method"] == "codex-subscription/status"));
    assert_no_pause(&server).await;
    {
        let mut s = runtime.state.settings.lock().await;
        s.provider = crate::config::Provider::Codex;
        s.preference_mut(crate::config::Provider::Dsh).monitor_enabled = false;
    }
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert_eq!(
        server.fixture.requests.lock().await.len(),
        read_only_requests
    );
}

#[tokio::test]
async fn weekly_dsh_confirmed_reset_uses_the_matching_profile_and_submits_once() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let source = runtime.state.monitors.get(crate::config::Provider::Dsh);
    crate::weekly_activation::tests::exercise_dsh_rollover(&source).await;
    let requests = server.fixture.requests.lock().await;
    let activations: Vec<_> = requests.iter().filter(|r| r["method"] == WEEKLY_ACTIVATE).collect();
    assert_eq!(activations.len(), 1);
    let payload = &activations[0]["payload"];
    assert_eq!(payload["accountId"], AUTO_ACCOUNT);
    assert_eq!(payload["model"], "fixture");
    assert_eq!(payload["effort"], "low");
}

#[tokio::test]
async fn rotation_keeps_fresh_quota_only_while_the_dsh_binding_is_valid() {
    use crate::{commands::refresh_usage, config::Provider, display::tick};
    for code in [502, 401, 403] {
        let server = Server::start(Behavior::AutoBridge).await;
        let runtime = AutoRuntime::new(&server).await;
        auto::reconcile(&NoWindow, &runtime.state, false).await;
        let dsh = runtime.state.monitors.get(Provider::Dsh);
        refresh_usage(&NoWindow, &dsh).await.unwrap();
        let now = std::time::Instant::now();
        let eligible = |snapshot: crate::display::Snapshot| snapshot.candidates.iter().any(|c| c.provider == Provider::Dsh);
        assert!(eligible(tick(&NoWindow, &runtime.state, now, false).await));
        server.fixture.quota_http_status.store(code, Ordering::Release);
        assert!(refresh_usage(&NoWindow, &dsh).await.is_err());
        assert_eq!(eligible(tick(&NoWindow, &runtime.state, now, false).await), code == 502);
        assert_eq!(dsh.has_reading.load(Ordering::Acquire), code == 502);
        assert!(dsh.config_manager.burn_rate_state_path().is_file());
    }
}

#[tokio::test]
async fn quota_uses_one_bound_connection_without_session_discovery() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    server.fixture.requests.lock().await.clear();
    for (instance, origin) in [("other", server.origin.as_str()), (runtime.id.as_str(), "http://127.0.0.1:1")] {
        assert!(dsh.dsh.read_bound_usage(AUTO_ACCOUNT, instance, origin, &mut Vec::new()).await.is_err());
    }
    assert!(server.fixture.requests.lock().await.is_empty());
    crate::commands::refresh_usage(&NoWindow, &dsh).await.unwrap();
    let requests = server.fixture.requests.lock().await;
    assert_eq!(requests.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
        ["codex-subscription/status", "codex-subscription/usage/accounts", "codex-subscription/status"]);
}

#[tokio::test]
async fn every_account_is_published_beside_the_active_reading() {
    use crate::{commands::refresh_usage, config::Provider};
    let server = Server::start(Behavior::AutoBridge).await;
    server.fixture.b_readable.store(true, Ordering::Release);
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(Provider::Dsh);
    let published = || async {
        let snapshot = runtime.state.monitors.snapshot(Provider::Dsh).await.unwrap();
        serde_json::to_value(snapshot).unwrap()
    };
    refresh_usage(&NoWindow, &dsh).await.unwrap();
    let first = published().await;
    assert_eq!(first["usage"]["fiveHourRemainingPercent"], 10);
    assert_eq!(first["accounts"][0],
        json!({"id":AUTO_ACCOUNT,"label":"A","active":true,"usage":null}));
    let other = &first["accounts"][1];
    assert_eq!((&other["id"], &other["label"], &other["active"]),
        (&json!(AUTO_ACCOUNT_B), &json!("B"), &json!(false)));
    assert_eq!((&other["usage"]["fiveHourRemainingPercent"], &other["usage"]["weekRemainingPercent"]),
        (&json!(75), &json!(20)));

    // An account that cannot be read keeps its last reading.
    server.fixture.b_readable.store(false, Ordering::Release);
    refresh_usage(&NoWindow, &dsh).await.unwrap();
    assert!(dsh.dsh_accounts.lock().unwrap()[1].failed);
    assert_eq!(published().await["accounts"], first["accounts"]);
    // So does the whole list while DSH is briefly unavailable.
    server.fixture.quota_http_status.store(502, Ordering::Release);
    assert!(refresh_usage(&NoWindow, &dsh).await.is_err());
    assert_eq!(published().await["accounts"], first["accounts"]);
    // Nothing is shown once the subscription can no longer be verified.
    server.fixture.quota_http_status.store(401, Ordering::Release);
    assert!(refresh_usage(&NoWindow, &dsh).await.is_err());
    assert!(published().await.get("accounts").is_none());
}

#[tokio::test]
async fn accounts_take_turns_on_the_overlay_and_in_the_tray() {
    use crate::{
        commands::{apply_settings_patch, refresh_usage},
        config::Provider,
        display::{tick, Snapshot},
    };
    let server = Server::start(Behavior::AutoBridge).await;
    server.fixture.b_readable.store(true, Ordering::Release);
    let runtime = AutoRuntime::new(&server).await;
    let tray = Tray::default();
    auto::reconcile(&tray, &runtime.state, false).await;
    apply_settings_patch(&tray, &runtime.state, json!({"quotaCarouselEnabled":true}), false).await.unwrap();
    let dsh = runtime.state.monitors.get(Provider::Dsh);
    refresh_usage(&tray, &dsh).await.unwrap();
    let start = std::time::Instant::now();
    let at = |seconds| tick(&tray, &runtime.state, start + Duration::from_secs(seconds), false);
    let slides = |snapshot: &Snapshot| -> Vec<Option<u32>> {
        snapshot.candidates.iter().map(|slide| slide.account.as_ref().map(|account| account.number)).collect()
    };

    let first = at(0).await;
    assert_eq!(slides(&first), [Some(1), Some(2)]);
    assert_eq!(serde_json::to_value(&first).unwrap()["account"], json!({"id":AUTO_ACCOUNT,"number":1}));
    assert!(tray.text().starts_with("DSH A1 | 5H 10% | WK 40%"));
    let second = at(9).await;
    assert_eq!(serde_json::to_value(&second).unwrap()["account"], json!({"id":AUTO_ACCOUNT_B,"number":2}));
    assert_eq!((second.source_key, second.source_generation), (first.source_key, first.source_generation));
    assert!(tray.text().starts_with("DSH A2 | 5H 75% | WK 20%"));

    // A failed read keeps the last reading in the rotation while it is fresh.
    // The tray says so, whether this account failed or all of them.
    server.fixture.quota_http_status.store(502, Ordering::Release);
    assert!(refresh_usage(&tray, &dsh).await.is_err());
    assert!(tray.text().starts_with("DSH A2 | Codex "));
    server.fixture.quota_http_status.store(0, Ordering::Release);
    refresh_usage(&tray, &dsh).await.unwrap();
    assert!(tray.text().starts_with("DSH A2 | 5H 75% | WK 20%"));
    server.fixture.b_readable.store(false, Ordering::Release);
    refresh_usage(&tray, &dsh).await.unwrap();
    assert!(tray.text().starts_with("DSH A2 | Codex "));
    assert_eq!(slides(&at(10).await), [Some(1), Some(2)]);
    let age = |seconds: i64| dsh.dsh_accounts.lock().unwrap()[1].usage.as_mut().unwrap().fetched_at -= seconds;
    age(1000);
    let skipped = at(11).await;
    assert_eq!(slides(&skipped), [Some(1)]);
    assert_eq!(skipped.account.unwrap().id, AUTO_ACCOUNT);
    assert!(tray.text().starts_with("DSH A1 | 5H 10% | WK 40%"));
    age(-1000);
    // The active account may be the one that cannot be read.
    dsh.has_reading.store(false, Ordering::Release);
    assert_eq!(slides(&at(12).await), [Some(2)]);
    dsh.has_reading.store(true, Ordering::Release);

    apply_settings_patch(&tray, &runtime.state, json!({"dshShowAllAccounts":false}), false).await.unwrap();
    assert!(tray.text().starts_with("DSH | 5H 10% | WK 40%"));
    let single = at(40).await;
    assert_eq!(slides(&single), [None]);
    assert!(serde_json::to_value(&single).unwrap().get("account").is_none());
}

#[tokio::test]
async fn other_accounts_keep_their_turns_while_the_active_one_cannot_be_read() {
    use crate::{commands::{apply_settings_patch, refresh_usage}, config::Provider, display::tick};
    let server = Server::start(Behavior::AutoBridge).await;
    server.fixture.a_unreadable.store(true, Ordering::Release);
    server.fixture.b_readable.store(true, Ordering::Release);
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    apply_settings_patch(&NoWindow, &runtime.state, json!({"quotaCarouselEnabled":true}), false).await.unwrap();
    let dsh = runtime.state.monitors.get(Provider::Dsh);
    // The failures of the active account slow the polls down to five minutes.
    for _ in 0..4 {
        assert!(refresh_usage(&NoWindow, &dsh).await.is_err());
    }
    assert_eq!(dsh.polling.lock().unwrap().effective_interval_seconds, 300);
    dsh.dsh_accounts.lock().unwrap()[1].usage.as_mut().unwrap().fetched_at -= 299;
    let turns = || async {
        let snapshot = tick(&NoWindow, &runtime.state, std::time::Instant::now(), false).await;
        snapshot.candidates.into_iter().filter_map(|slide| slide.account.map(|account| account.number)).collect::<Vec<_>>()
    };
    assert_eq!(turns().await, [2]);
    // Its own failure lets the last reading expire as usual.
    server.fixture.b_readable.store(false, Ordering::Release);
    assert!(refresh_usage(&NoWindow, &dsh).await.is_err());
    assert!(turns().await.is_empty());
}

/// The safety boundary: only the active account is ever acted on or recorded.
#[tokio::test]
async fn a_low_quota_on_another_account_reaches_neither_protection_nor_history() {
    use crate::{commands::{apply_settings_patch, refresh_usage}, config::Provider};
    let server = Server::start(Behavior::AutoBridge).await;
    server.fixture.b_readable.store(true, Ordering::Release);
    let runtime = AutoRuntime::configured(&server, true).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    // The active account has 10% and 40% left. The other one is at 75% and
    // 20%, which would be low enough for the weekly limit.
    apply_settings_patch(&NoWindow, &runtime.state, json!({"providerPreferences":{"dsh":{
        "fiveHourThresholdPercent":5, "weeklyThresholdPercent":30}}}), false).await.unwrap();
    let dsh = runtime.state.monitors.get(Provider::Dsh);
    refresh_usage(&NoWindow, &dsh).await.unwrap();
    let other = dsh.dsh_accounts.lock().unwrap()[1].usage.clone().unwrap();
    assert_eq!(other.week_remaining_percent, Some(20));
    // Not even a search for running sessions has started.
    assert!(!dsh.dsh_control.lock().unwrap().running);
    assert_eq!(server.fixture.list_count.load(Ordering::Acquire), 0);
    assert_no_pause(&server).await;
    let history = &runtime.state.history;
    let series = history.series().unwrap();
    assert_eq!(series, [crate::history::series_key(Provider::Dsh, &*runtime.state.settings.lock().await)]);
    let rows = history.read(&series[0], now_ms() / 1000).rows;
    assert_eq!(rows.iter().map(|row| (row.fh.unwrap().u, row.wk.unwrap().u)).collect::<Vec<_>>(), [(90.0, 60.0)]);
}

#[tokio::test]
async fn attached_profile_skips_unrelated_hosts_and_still_rejects_live_twins() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let revision = runtime.state.dsh.cached_status().connection_revision;
    let mut record: Value =
        serde_json::from_slice(&tokio::fs::read(&runtime.record).await.unwrap()).unwrap();
    let id = Uuid::new_v4().to_string();
    let path = runtime.directory.join("dsh-bridges").join(format!("{id}.json"));
    record["instanceId"] = json!(id);
    for (profile, phase, methods) in [
        ("b", "ready", vec!["codex-subscription/status"]),
        ("a", "ambiguous", vec!["codex-subscription/status", "codex-subscription/status"]),
    ] {
        record["profileId"] = json!(profile.repeat(64));
        tokio::fs::write(&path, record.to_string()).await.unwrap();
        server.fixture.requests.lock().await.clear();
        auto::reconcile(&NoWindow, &runtime.state, false).await;
        let requests = server.fixture.requests.lock().await;
        assert_eq!(requests.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(), methods);
        let status = runtime.state.dsh_auto.status(&runtime.state.dsh);
        assert_eq!(status.auto_phase, phase);
        if phase == "ready" {
            assert_eq!(status.connection_revision, revision);
        } else {
            assert!(!status.connected);
            assert!(status.connection_revision > revision);
        }
    }
}

#[tokio::test]
async fn actual_quota_read_is_discarded_when_provider_changes_during_rpc() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    let local = Arc::new(crate::pause_control::testing::ScriptedTransport::new());
    dsh
        .auto_pause
        .lock()
        .unwrap()
        .set_transport(local.clone());
    server.fixture.hold_status.store(true, Ordering::Release);
    let dsh_task = dsh.clone();
    let reading =
        tokio::spawn(async move { crate::commands::refresh_usage(&NoWindow, &dsh_task).await });
    timeout(
        Duration::from_secs(2),
        server.fixture.status_started.notified(),
    )
    .await
    .unwrap();
    crate::commands::apply_settings_patch(
        &NoWindow,
        &runtime.state,
        json!({"provider":"codex","providerPreferences":{"dsh":{"monitorEnabled":false}}}),
        false,
    )
    .await
    .unwrap();
    server.fixture.status_release.notify_one();
    let error = timeout(Duration::from_secs(2), reading)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.contains("source changed"));
    assert!(dsh.last_usage().is_none());
    assert_no_pause(&server).await;
    assert!(local.calls().is_empty());
}

#[tokio::test]
async fn restarted_companion_selects_the_same_profile_but_never_inherits_target_authorization() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let old = runtime.state.dsh.cached_status();
    crate::commands::bind_dsh_targets(
        &NoWindow,
        &runtime.state,
        AUTO_ACCOUNT.into(),
        vec![],
        old.instance_id.clone().unwrap(),
        old.connection_revision,
    )
    .await
    .unwrap();
    let mut record: Value =
        serde_json::from_slice(&tokio::fs::read(&runtime.record).await.unwrap()).unwrap();
    let new_id = Uuid::new_v4().to_string();
    record["instanceId"] = json!(new_id);
    let new_path = runtime
        .directory
        .join("dsh-bridges")
        .join(format!("{new_id}.json"));
    tokio::fs::write(new_path, record.to_string())
        .await
        .unwrap();
    // A crashed Host may leave a same-profile discovery file behind. Keep that
    // file, but point it at a closed listener so only the replacement is live.
    let stopped = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stopped_origin = format!("http://{}", stopped.local_addr().unwrap());
    drop(stopped);
    record["instanceId"] = json!(runtime.id);
    record["origin"] = json!(stopped_origin);
    tokio::fs::write(&runtime.record, record.to_string())
        .await
        .unwrap();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let settings = runtime.state.settings.lock().await.clone();
    assert_eq!(settings.dsh_instance_id, new_id);
    assert_eq!(settings.dsh_profile_id, "a".repeat(64));
    assert!(settings.dsh_session_ids.is_empty());
    assert!(crate::commands::bind_dsh_targets(
        &NoWindow,
        &runtime.state,
        AUTO_ACCOUNT.into(),
        vec![],
        old.instance_id.unwrap(),
        old.connection_revision
    )
    .await
    .is_err());
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn discovery_is_low_quota_only_and_idle_preflights_do_not_exhaust_future_protection() {
    let server = Server::start(Behavior::Good).await;
    let (runtime, mut sample) = pause_fixture(&server, &[SECOND_SESSION]).await;
    sample.five_hour.used_percent = Some(80.0);
    assert_eq!(observe_pause(&runtime, &sample).await.summary, "armed");
    assert_eq!(server.fixture.list_count.load(Ordering::Acquire), 0);
    sample.five_hour.used_percent = Some(100.0);
    for preflight in [2, 4] {
        server.fixture.idle_on_list.store(preflight, Ordering::Release);
        let status = observe_pause(&runtime, &sample).await;
        assert!(status.targets.is_empty());
        assert!(status.reason.is_none());
        assert_no_pause(&server).await;
    }
    let status = observe_pause(&runtime, &sample).await;
    assert_eq!(status.summary, "pauseRequested");
    assert_eq!(prompted(&server).await, [AUTO_SESSION]);
    assert_eq!(server.fixture.list_count.load(Ordering::Acquire), 6);
    crate::commands::process_usage_error(&NoWindow, &runtime).await;
    assert_eq!(observe_pause(&runtime, &sample).await.summary, "pauseRequested");
    assert_eq!(prompted(&server).await, [AUTO_SESSION]);
    std::fs::remove_dir_all(runtime.config_manager.runtime_dir()).unwrap();
}

#[tokio::test]
async fn optional_session_failure_is_visible_and_never_substitutes_a_cached_list() {
    let server = Server::start(Behavior::Good).await;
    let (runtime, sample) = pause_fixture(&server, &[]).await;
    server.fixture.fail_list.store(true, Ordering::Release);
    let status = observe_pause(&runtime, &sample).await;
    assert_eq!(status.reason.as_deref(), Some("dshSessionsUnavailable"));
    assert!(runtime.dsh.cached_status().connected);
    assert_no_pause(&server).await;
    server.fixture.switch_on_list.store(true, Ordering::Release);
    assert_eq!(observe_pause(&runtime, &sample).await.summary, "needsAttention");
    assert_no_pause(&server).await;
    server.fixture.active_b.store(false, Ordering::Release);
    assert_eq!(observe_pause(&runtime, &sample).await.summary, "pauseRequested");
    assert_eq!(prompted(&server).await, [AUTO_SESSION]);
    std::fs::remove_dir_all(runtime.config_manager.runtime_dir()).unwrap();
}

#[tokio::test]
async fn a_slow_optional_session_service_cannot_disconnect_the_companion() {
    let server = Server::start(Behavior::Bridge).await;
    let manager = Manager::default();
    let record = fixture_record(&server.origin).await;
    let prepared = manager.prepare_bridge_in_directory(&record.path, &record.directory).await.unwrap();
    manager.installation().await.install(prepared);
    server.fixture.hang_list.store(true, Ordering::Release);
    let listing = manager.active_sessions("a");
    tokio::pin!(listing);
    tokio::select! {
        _ = server.fixture.list_started.notified() => {}
        _ = &mut listing => panic!("expected the optional session service"),
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    assert!(listing.await.is_err());
    tokio::time::resume();
    assert!(manager.cached_status().connected);
    assert!(manager.read_usage("a").await.is_ok());
    assert_eq!(manager.active_sessions("a").await.unwrap(), [AUTO_SESSION]);
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn transient_subscription_failure_keeps_stored_identity_until_positive_verification() {
    use crate::config::Provider;
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(Provider::Dsh);
    crate::commands::refresh_usage(&NoWindow, &dsh).await.unwrap();
    let before = runtime.state.config_manager.load_settings();
    assert_eq!(dsh.dsh_accounts.lock().unwrap().len(), 2);
    for changed in [false, true] {
        server.fixture.fail_status.store(true, Ordering::Release);
        auto::reconcile(&NoWindow, &runtime.state, false).await;
        assert!(!runtime.state.dsh.cached_status().connected);
        assert!(dsh.last_usage().is_none());
        assert!(dsh.dsh_accounts.lock().unwrap().is_empty());
        assert_eq!(runtime.state.config_manager.load_settings(), before);
        assert_eq!(runtime.state.settings.lock().await.dsh_account_id, AUTO_ACCOUNT);
        server.fixture.active_b.store(changed, Ordering::Release);
        auto::reconcile(&NoWindow, &runtime.state, false).await;
        let settings = runtime.state.config_manager.load_settings();
        assert_eq!(settings.dsh_account_id, if changed { AUTO_ACCOUNT_B } else { AUTO_ACCOUNT });
        assert!(!settings.preference(Provider::Dsh).protection_enabled);
        assert!(runtime.state.dsh.cached_status().connected);
        assert_no_pause(&server).await;
    }
}

#[tokio::test]
async fn verified_discovery_does_not_count_weekly_bindings_as_companions() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::new(&server).await;
    let root = runtime.directory.join("dsh-bridges");
    for index in 0..70 {
        tokio::fs::write(root.join(format!("weekly-{index}.json")), "{}").await.unwrap();
    }
    let choices = auto::available_instances(&root).await.unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].id, runtime.id);
    assert!(!serde_json::to_string(&choices).unwrap().contains("token"));
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(runtime.state.dsh.cached_status().connected);
    for _ in 0..64 {
        tokio::fs::write(root.join(format!("{}.json", Uuid::new_v4())), "{}").await.unwrap();
    }
    assert!(auto::available_instances(&root).await.is_err());
    assert_no_pause(&server).await;
}

#[tokio::test]
async fn failed_upgrade_keeps_authenticated_quota_reads_but_not_unsafe_writes() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::configured(&server, true).await;
    runtime.state.dsh_auto.failed_upgrade();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let status = runtime.state.dsh_auto.status(&runtime.state.dsh);
    assert_eq!(status.auto_phase, "upgrade-failed");
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    assert!(dsh.dsh.read_usage(AUTO_ACCOUNT).await.is_ok());
    assert!(dsh.dsh.active_sessions(AUTO_ACCOUNT).await.is_err());
    assert_eq!(dsh.dsh.weekly_rpc(&runtime.id, WEEKLY_ACTIVATE, json!({}), &|| {
        panic!("the old bridge is read-only")
    }).await, Err(WeeklyFailure::NotSent));
    assert_no_pause(&server).await;
    runtime.state.dsh_auto.retry(&runtime.state.dsh);
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    assert!(!runtime.state.dsh.cached_status().read_only);
}

#[tokio::test]
async fn checked_companion_receives_the_bound_account_but_never_consumes_a_skipped_target() {
    let server = Server::start(Behavior::AutoBridge).await;
    let runtime = AutoRuntime::configured(&server, true).await;
    let mut record: Value = serde_json::from_slice(&tokio::fs::read(&runtime.record).await.unwrap()).unwrap();
    record["checkedSteer"] = json!(true);
    tokio::fs::write(&runtime.record, record.to_string()).await.unwrap();
    auto::reconcile(&NoWindow, &runtime.state, false).await;
    let dsh = runtime.state.monitors.get(crate::config::Provider::Dsh);
    let sample = dsh.dsh.read_usage(AUTO_ACCOUNT).await.unwrap();
    *server.fixture.prompt_reply.lock().unwrap() = json!({"accepted":false,"skipped":true});
    assert!(observe_pause(&dsh, &sample).await.targets.is_empty());
    *server.fixture.prompt_reply.lock().unwrap() = json!({"accepted":true});
    assert_eq!(observe_pause(&dsh, &sample).await.accepted_request_count, 1);
    assert_eq!(observe_pause(&dsh, &sample).await.accepted_request_count, 1);
    let requests = server.fixture.requests.lock().await;
    let prompts: Vec<_> = requests.iter().filter(|r| r["method"] == "session/prompt").collect();
    assert_eq!(prompts.len(), 2);
    assert!(prompts.iter().all(|r| r["payload"]["expectedAccountId"] == AUTO_ACCOUNT));
}
