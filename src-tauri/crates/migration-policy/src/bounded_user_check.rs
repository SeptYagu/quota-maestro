//! Bounded-process prototype for the potentially blocking account lookup.
//!
//! This is not connected to production. The caller must establish that the
//! worker executable and every relevant path component are trusted and cannot
//! be replaced during launch. This module does not yet provide that proof or a
//! job-object process-tree boundary. The timer starts after process creation
//! and the small stdin handshake; launch and subsequent parent context lookup
//! are not bounded by this prototype.

use crate::user_context::{current_user_context, UserContext};
use std::{
    io::Write,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerError {
    InvalidWorker,
    SpawnFailed,
    HandshakeFailed,
    Unverified,
    Timeout,
    WaitFailed,
    TerminationUncertain,
    IdentityChanged,
}

fn terminate_owned_child(child: &mut Child) -> Result<(), WorkerError> {
    if child.try_wait().ok().flatten().is_some() {
        return Ok(());
    }
    if child.kill().is_err() {
        return if child.try_wait().ok().flatten().is_some() {
            Ok(())
        } else {
            Err(WorkerError::TerminationUncertain)
        };
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) if started.elapsed() < Duration::from_secs(2) => {
                thread::sleep(Duration::from_millis(10))
            }
            _ => return Err(WorkerError::TerminationUncertain),
        }
    }
}

fn run_worker(
    mut command: Command,
    binding: [u8; 32],
    timeout: Duration,
) -> Result<(), WorkerError> {
    if timeout.is_zero() || timeout > Duration::from_secs(30) {
        return Err(WorkerError::InvalidWorker);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|_| WorkerError::SpawnFailed)?;
    let handshake = child
        .stdin
        .take()
        .ok_or(WorkerError::HandshakeFailed)
        .and_then(|mut input| {
            input
                .write_all(&binding)
                .map_err(|_| WorkerError::HandshakeFailed)
        });
    if handshake.is_err() {
        terminate_owned_child(&mut child)?;
        return Err(WorkerError::HandshakeFailed);
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(WorkerError::Unverified)
                }
            }
            Ok(None) if started.elapsed() < timeout => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                terminate_owned_child(&mut child)?;
                return Err(WorkerError::Timeout);
            }
            Err(_) => {
                terminate_owned_child(&mut child)?;
                return Err(WorkerError::WaitFailed);
            }
        }
    }
}

/// Run only a separately verified, trusted local worker. This remains private
/// to the prototype until executable identity and path integrity are proven.
/// The expected binding is sent through stdin, never command line or logs.
#[allow(dead_code)]
pub(crate) fn verify_interactive_bounded(
    worker: &Path,
    user: &UserContext,
    timeout: Duration,
) -> Result<(), WorkerError> {
    if !worker.is_absolute()
        || !worker
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("migration-user-worker.exe"))
        || !worker.is_file()
    {
        return Err(WorkerError::InvalidWorker);
    }
    let mut command = Command::new(worker);
    command.arg("--verify-interactive");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    run_worker(command, user.user_binding(), timeout)?;
    let current = current_user_context().map_err(|_| WorkerError::IdentityChanged)?;
    if current.user_binding() != user.user_binding() {
        return Err(WorkerError::IdentityChanged);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_timeout_fixture() {
        if std::env::var_os("QM_IDENTITY_TIMEOUT_FIXTURE").is_some() {
            thread::sleep(Duration::from_secs(5));
        }
    }

    #[test]
    fn stalled_owned_worker_is_bounded_and_cannot_authorize() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "bounded_user_check::tests::child_timeout_fixture",
            ])
            .env("QM_IDENTITY_TIMEOUT_FIXTURE", "1");
        let started = Instant::now();
        assert_eq!(
            run_worker(command, [7; 32], Duration::from_millis(200)),
            Err(WorkerError::Timeout)
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn zero_timeout_and_relative_worker_are_refused() {
        let user = UserContext::for_test([3; 32]);
        assert_eq!(
            verify_interactive_bounded(Path::new("relative.exe"), &user, Duration::from_secs(1)),
            Err(WorkerError::InvalidWorker)
        );
        let overlay = std::env::current_exe()
            .unwrap()
            .with_file_name("codex-usage-overlay.exe");
        assert_eq!(
            verify_interactive_bounded(&overlay, &user, Duration::from_secs(1)),
            Err(WorkerError::InvalidWorker)
        );
        assert_eq!(
            run_worker(Command::new("unused"), [7; 32], Duration::ZERO),
            Err(WorkerError::InvalidWorker)
        );
    }
}
