#![cfg(debug_assertions)]

use std::{fs, process::{Command, Stdio}};

#[test]
fn disabled_hooks_allow_invocations_alongside_an_unrelated_directory() {
    let base = std::env::temp_dir().join(format!("qm-bridge-hooks-{}", uuid::Uuid::new_v4()));
    let runtime = base.join("CodexUsageOverlay");
    let other = base.join("QuotaMaestro");
    fs::create_dir_all(&runtime).unwrap();
    fs::create_dir(&other).unwrap();
    fs::write(other.join("keep"), b"unrelated data").unwrap();
    for file in [agent_bridge::claude::GUARD_FILE, agent_bridge::antigravity::GUARD_FILE] {
        fs::write(runtime.join(file), br#"{"enabled":false}"#).unwrap();
    }
    for (binary, event, expected) in [
        (env!("CARGO_BIN_EXE_claude-usage-bridge"), "prompt", ""),
        (env!("CARGO_BIN_EXE_claude-usage-bridge"), "tool", ""),
        (env!("CARGO_BIN_EXE_antigravity-usage-bridge"), "invocation", "{}"),
    ] {
        let output = Command::new(binary)
            .args(["hook", event])
            .env("CODEX_OVERLAY_TEST_RUNTIME_DIR", &runtime)
            .stdin(Stdio::null())
            .output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
        assert!(output.stderr.is_empty());
    }
    assert_eq!(fs::read(other.join("keep")).unwrap(), b"unrelated data");
    fs::remove_dir_all(base).unwrap();
}
