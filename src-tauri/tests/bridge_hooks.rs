#![cfg(debug_assertions)]

use agent_bridge::{antigravity as agy, claude, read_json, unix_now, write_json_atomic, GuardState};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::fs;

const ACCOUNT: &str = "12345678-1234-1234-1234-123456789abc";
const OTHER: &str = "12345678-1234-1234-1234-123456789def";
const ORG: &str = "abcdefab-cdef-abcd-efab-cdefabcdefab";
const CLAUDE: &str = env!("CARGO_BIN_EXE_claude-usage-bridge");
const AGY: &str = env!("CARGO_BIN_EXE_antigravity-usage-bridge");

struct Fixture {
    runtime: PathBuf,
    profile: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("qm-bridge-hooks-{}", uuid::Uuid::new_v4()));
        let fixture = Self { runtime: base.join("CodexUsageOverlay"), profile: base.join(".claude") };
        fs::create_dir_all(&fixture.runtime).unwrap();
        fixture.sign_in(ACCOUNT, ORG);
        let now = unix_now();
        let low = json!({"used_percentage": 99, "resets_at": now + 3600});
        let mut snapshot = claude::parse_statusline(&json!({"rate_limits":{"five_hour": low}}), now).unwrap();
        snapshot.account_id = Some(format!("{ACCOUNT}:{ORG}"));
        write_json_atomic(&fixture.runtime.join(claude::SNAPSHOT_FILE), &snapshot).unwrap();
        let snap = agy::parse_statusline(&json!({
            "active_model_id":"sonnet", "active_model_name":"Claude Sonnet",
            "rate_limits":{"3p-weekly":low,"gemini-weekly":{"used_percentage":40,"resets_at":now+3600}}
        }), now).unwrap();
        write_json_atomic(&fixture.runtime.join(agy::SNAPSHOT_FILE), &snap).unwrap();
        fixture.set_enabled(true);
        fixture
    }

    fn sign_in(&self, account: &str, org: &str) {
        write_json_atomic(&self.profile.join(".claude.json"), &json!({
            "oauthAccount":{"accountUuid":account, "organizationUuid":org}
        })).unwrap();
    }

    fn set_enabled(&self, enabled: bool) {
        write_json_atomic(&self.runtime.join(claude::GUARD_FILE), &claude::GuardConfig {
            enabled, observe_cache: false, locale: "en-US".into(),
            five_hour_threshold_percent: 5, weekly_threshold_percent: 2,
        }).unwrap();
        write_json_atomic(&self.runtime.join(agy::GUARD_FILE), &agy::GuardConfig {
            enabled, pool: agy::PoolKind::Auto, locale: "en-US".into(),
            five_hour_threshold_percent: 5, weekly_threshold_percent: 2,
        }).unwrap();
    }

    fn run(&self, binary: &str, args: &[&str], stdin: &Value) -> String {
        let mut child = Command::new(binary).args(args)
            .env("CODEX_OVERLAY_TEST_RUNTIME_DIR", &self.runtime)
            .env("CLAUDE_CONFIG_DIR", &self.profile)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().unwrap();
        write!(child.stdin.take().unwrap(), "{stdin}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    }

    fn hook(&self, event: &str, input: &Value, blocked: bool) {
        let binary = if event == "invocation" { AGY } else { CLAUDE };
        let output = self.run(binary, &["hook",event], input);
        if blocked {
            let value: Value = serde_json::from_str(&output).unwrap();
            match event {
                "prompt" => assert_eq!(value["decision"], "block"),
                "tool" => assert_eq!(value["hookSpecificOutput"]["permissionDecision"], "deny"),
                "invocation" => assert_eq!(value["terminationBehavior"], "terminate"),
                _ => unreachable!(),
            }
        } else {
            assert_eq!(output, if event == "invocation" { "{}" } else { "" });
        }
    }

    fn verify_counts(&self, claude_count: u64, agy_count: u64) {
        for (file, expected) in [(claude::GUARD_STATE_FILE,claude_count), (agy::GUARD_STATE_FILE,agy_count)] {
            let path = self.runtime.join(file);
            if expected == 0 { assert!(!path.exists()); }
            else { assert_eq!(read_json::<GuardState>(&path).unwrap().blocked_count, expected); }
        }
    }

    fn base(&self) -> &Path {
        self.runtime.parent().unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.base());
    }
}

#[test]
fn disabled_hooks_allow_invocations_alongside_an_unrelated_directory() {
    let fixture = Fixture::new();
    let other = fixture.base().join("QuotaMaestro");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("keep"), b"unrelated data").unwrap();
    for enabled in [true, false] {
        fixture.set_enabled(enabled);
        for event in ["prompt", "tool", "invocation"] {
            fixture.hook(event, &json!({}), enabled);
        }
        fixture.verify_counts(2, 1);
    }
    assert_eq!(fs::read(other.join("keep")).unwrap(), b"unrelated data");
}

#[test]
fn malformed_configs_fail_open_even_with_low_quota() {
    let fixture = Fixture::new();
    for file in [claude::GUARD_FILE, agy::GUARD_FILE] {
        fs::write(fixture.runtime.join(file), br#"{"enabled":true}"#).unwrap();
    }
    for event in ["prompt", "tool", "invocation"] {
        fixture.hook(event, &json!({}), false);
    }
    fixture.verify_counts(0, 0);
}

#[test]
fn claude_requires_current_account_organization_and_an_unexpired_window() {
    let fixture = Fixture::new();
    let path = fixture.runtime.join(claude::SNAPSHOT_FILE);
    let snapshot: Value = read_json(&path).unwrap();
    let check = |block| {
        for event in ["prompt", "tool"] {
            fixture.hook(event, &json!({}), block);
        }
    };
    check(true);
    for (account, org) in [(OTHER, ORG), (ACCOUNT, OTHER), ("invalid", ORG)] {
        fixture.sign_in(account, org);
        check(false);
        assert!(fixture.run(CLAUDE, &["statusline"], &json!({})).is_empty());
    }
    fixture.sign_in(ACCOUNT, ORG);
    let mut legacy = snapshot.clone();
    legacy.as_object_mut().unwrap().remove("accountId");
    write_json_atomic(&path, &legacy).unwrap();
    check(false);
    fs::remove_file(fixture.profile.join(".claude.json")).unwrap();
    check(false);
    fixture.sign_in(ACCOUNT, ORG);
    let mut expired = snapshot;
    expired["fiveHour"]["resetsAt"] = json!(unix_now() - 1);
    write_json_atomic(&path, &expired).unwrap();
    check(false);
    fixture.verify_counts(2, 0);
}

#[test]
fn antigravity_model_changes_affect_both_the_hook_and_persisted_pool() {
    let fixture = Fixture::new();
    fixture.hook("invocation", &json!({"modelId":"gemini-3.1-pro"}), false);
    let snapshot = agy::read_snapshot(&fixture.runtime).unwrap();
    assert_eq!(snapshot.active_model_name, None);
    assert_eq!(snapshot.resolve_pool(agy::PoolKind::Auto), agy::PoolKind::Gemini);
    fixture.hook("invocation", &json!({"modelId":"sonnet"}), true);
    fixture.verify_counts(0, 1);
}

#[test]
fn separate_claude_terminals_run_only_their_own_chained_command() {
    let mut fixture = Fixture::new();
    let first = fixture.profile.clone();
    let second = fixture.base().join("other config");
    for (dir, marker) in [(&first, "first"), (&second, "second")] {
        fs::create_dir_all(dir).unwrap();
        let profile = claude::profile::BridgeProfile::new(&dir.join("settings.json"), &fixture.runtime).unwrap();
        profile.save(&claude::BridgeConfig {
            chained_status_line: Some(json!({"command":format!("echo {marker}")})),
        }).unwrap();
    }
    for (dir, marker) in [(&second, "second"), (&first, "first")] {
        fixture.profile = dir.clone();
        assert_eq!(fixture.run(CLAUDE, &["statusline"], &json!({})), marker);
    }
}
