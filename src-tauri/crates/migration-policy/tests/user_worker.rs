#![cfg(windows)]

use std::{
    io::Write,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn worker_rejects_a_different_user_binding_without_exposing_identity() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_migration-user-worker"))
        .arg("--verify-interactive")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&[0; 32]).unwrap();
    let started = Instant::now();
    loop {
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(!status.success());
                break;
            }
            None if started.elapsed() < Duration::from_secs(3) => {
                thread::sleep(Duration::from_millis(10))
            }
            None => {
                let _ = child.kill(); // This test owns only this worker process.
                panic!("Identity worker did not reject the mismatched binding in time");
            }
        }
    }
}
