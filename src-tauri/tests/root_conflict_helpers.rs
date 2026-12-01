#![cfg(debug_assertions)]

use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
};

struct Fixture {
    base: PathBuf,
    legacy: PathBuf,
    new: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("qm-helper-roots-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        let legacy = base.join("CodexUsageOverlay");
        let new = base.join("QuotaMaestro");
        fs::create_dir(&legacy).unwrap();
        fs::create_dir(&new).unwrap();
        fs::write(legacy.join("keep"), b"legacy fixture").unwrap();
        fs::write(new.join("keep"), b"new fixture").unwrap();
        Self { base, legacy, new }
    }
    fn run(&self, binary: &str, args: &[&str], input: &[u8]) -> Output {
        let mut child = Command::new(binary)
            .args(args)
            .env("CODEX_OVERLAY_TEST_RUNTIME_DIR", &self.legacy)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }
    fn assert_preserved(&self) {
        assert_eq!(
            fs::read(self.legacy.join("keep")).unwrap(),
            b"legacy fixture"
        );
        assert_eq!(fs::read(self.new.join("keep")).unwrap(), b"new fixture");
        assert_eq!(fs::read_dir(&self.legacy).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&self.new).unwrap().count(), 1);
    }
    fn cleanup(self) {
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let resolved = fs::canonicalize(&self.base).unwrap();
        assert_eq!(resolved.parent(), Some(parent.as_path()));
        assert!(resolved
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("qm-helper-roots-"));
        fs::remove_file(self.legacy.join("keep")).unwrap();
        fs::remove_file(self.new.join("keep")).unwrap();
        fs::remove_dir(self.legacy).unwrap();
        fs::remove_dir(self.new).unwrap();
        fs::remove_dir(self.base).unwrap();
    }
}

#[test]
fn helpers_refuse_conflicting_roots_without_modifying_them() {
    let fixture = Fixture::new();
    let claude = env!("CARGO_BIN_EXE_claude-usage-bridge");
    let agy = env!("CARGO_BIN_EXE_antigravity-usage-bridge");
    let output = fixture.run(
        claude,
        &["statusline"],
        br#"{"rate_limits":{"five_hour":{"used_percentage":23}}}"#,
    );
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("recovery"));
    for args in [&["hook", "prompt"][..], &["hook", "tool"][..]] {
        let output = fixture.run(claude, args, b"{}");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(output.status.success());
        assert!(
            value["decision"] == "block"
                || value["hookSpecificOutput"]["permissionDecision"] == "deny"
        );
    }
    let output = fixture.run(
        agy,
        &["statusline"],
        br#"{"rate_limits":{"gemini-5h":{"used_percentage":24}}}"#,
    );
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("recovery"));
    let output = fixture.run(agy, &["hook", "invocation"], b"{}");
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["terminationBehavior"], "terminate");
    let output = fixture.run(claude, &["renew", "doctor", "nonexistent-fixture"], b"");
    assert!(!output.status.success());
    fixture.assert_preserved();
    fixture.cleanup();
}

#[test]
fn helpers_keep_normal_legacy_behavior_when_new_root_is_absent() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.new.join("keep")).unwrap();
    fs::remove_dir(&fixture.new).unwrap();
    // Empty Claude input does not read account metadata from the user's home.
    let claude = fixture.run(
        env!("CARGO_BIN_EXE_claude-usage-bridge"),
        &["statusline"],
        b"{}",
    );
    assert!(claude.status.success());
    assert!(!String::from_utf8_lossy(&claude.stdout).contains("recovery"));
    let antigravity = fixture.run(
        env!("CARGO_BIN_EXE_antigravity-usage-bridge"),
        &["statusline"],
        br#"{"rate_limits":{"gemini-5h":{"used_percentage":24}}}"#,
    );
    assert!(antigravity.status.success());
    let snapshot = fixture.legacy.join("antigravity-rate-limits.json");
    let value: serde_json::Value = serde_json::from_slice(&fs::read(&snapshot).unwrap()).unwrap();
    assert_eq!(value["gemini"]["fiveHour"]["usedPercent"], 24.0);
    fs::remove_file(snapshot).unwrap();
    fs::create_dir(&fixture.new).unwrap();
    fs::write(fixture.new.join("keep"), b"new fixture").unwrap();
    fixture.assert_preserved();
    fixture.cleanup();
}
