//! Shared throttling state machine for live provider usage polls.

use std::time::{Duration, Instant};

use crate::codex::reader::{FailureKind, ReadFailure, ReadStage};

/// Minimum interval between consecutive live usage requests.
pub const MIN_INTERVAL: Duration = Duration::from_secs(60);

/// Throttled outcome cached between live polling ticks.
#[derive(Debug)]
pub struct LiveState<T> {
    pub answer: Option<(Instant, T)>,
    pub failure: Option<ReadFailure>,
    next_request: Option<Instant>,
    server_limited: bool,
}

impl<T> Default for LiveState<T> {
    fn default() -> Self {
        Self {
            answer: None,
            failure: None,
            next_request: None,
            server_limited: false,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum LiveStep<T> {
    Answer(T),
    Failure(ReadFailure),
    Request,
}

impl<T: Clone> LiveState<T> {
    pub fn step(&self, now: Instant) -> LiveStep<T> {
        if self.next_request.is_none_or(|at| now >= at) {
            return LiveStep::Request;
        }
        match (&self.failure, &self.answer) {
            (Some(failure), _) => LiveStep::Failure(failure.clone()),
            (None, Some((_, snapshot))) => LiveStep::Answer(snapshot.clone()),
            // A mode or account change invalidated the old result, but it
            // must not grant a second request. Try the local bridge for now.
            (None, None) => LiveStep::Failure(ReadFailure::new(ReadStage::Discovery, FailureKind::NotConnected)),
        }
    }

    /// Explicit sign-in can bypass our local minimum, never Retry-After.
    pub fn retry_after_login(&mut self) {
        self.answer = None;
        self.failure = None;
        if !self.server_limited {
            self.next_request = None;
        }
    }

    /// Reserve before I/O. An interrupted request still consumed its slot.
    pub fn reserve(&mut self, now: Instant) {
        self.server_limited = false;
        self.next_request = now.checked_add(MIN_INTERVAL);
    }

    pub fn record(&mut self, now: Instant, result: &Result<T, ReadFailure>) {
        let wait = match result {
            Ok(snapshot) => {
                self.answer = Some((now, snapshot.clone()));
                self.failure = None;
                MIN_INTERVAL
            }
            Err(failure) => {
                self.failure = Some(failure.clone());
                failure
                    .retry_after_seconds
                    .map_or(MIN_INTERVAL, Duration::from_secs)
                    .max(MIN_INTERVAL)
            }
        };
        self.server_limited = result.as_ref().is_err_and(|failure| failure.retry_after_seconds.is_some());
        self.next_request = now.checked_add(wait).or_else(|| now.checked_add(MIN_INTERVAL));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unrepresentable_retry_after_preserves_the_minimum_interval() {
        let now = Instant::now();
        let mut state = LiveState::<()>::default();
        let mut limited = ReadFailure::new(ReadStage::Quota, FailureKind::Rpc);
        limited.retry_after_seconds = Some(u64::MAX);
        state.record(now, &Err(limited.clone()));
        assert_eq!(state.step(now + Duration::from_secs(59)), LiveStep::Failure(limited));
        assert_eq!(state.step(now + MIN_INTERVAL), LiveStep::Request);
    }

    #[test]
    fn live_polls_reuse_answers_and_wait_to_retry_failures() {
        let start = Instant::now();
        let mut state = LiveState::default();
        assert_eq!(state.step(start), LiveStep::Request);

        state.record(start, &Ok("first reading"));
        let due = start + MIN_INTERVAL;
        assert_eq!(state.step(due - Duration::from_secs(1)), LiveStep::Answer("first reading"));
        assert_eq!(state.step(due), LiveStep::Request);

        let denied = ReadFailure::new(ReadStage::Quota, FailureKind::Authentication);
        state.record(due, &Err(denied.clone()));
        assert_eq!(state.step(due + Duration::from_secs(10)), LiveStep::Failure(denied));
        let retry = due + MIN_INTERVAL;
        assert_eq!(state.step(retry), LiveStep::Request);

        let limited = ReadFailure {
            http_status: Some(429),
            retry_after_seconds: Some(300),
            ..ReadFailure::new(ReadStage::Quota, FailureKind::Rpc)
        };
        state.record(retry, &Err(limited.clone()));
        let due = retry + Duration::from_secs(300);
        assert_eq!(state.step(due - Duration::from_secs(1)), LiveStep::Failure(limited.clone()));
        assert_eq!(state.step(due), LiveStep::Request);
        assert_eq!(state.failure, Some(limited));

        state.record(due, &Ok("recovered reading"));
        assert_eq!(state.failure, None);
        assert_eq!(state.step(due), LiveStep::Answer("recovered reading"));
    }
}
