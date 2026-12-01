//! Ordering contract for a future new-root write gate.
//!
//! These interfaces do not implement durable storage or an OS barrier. A
//! caller must provide independently verified implementations and enforce the
//! barrier around every actual write. A failed marker operation is ambiguous:
//! it must not be interpreted as proof that no marker reached disk.

use crate::{decide, Decision, Evidence};

/// The implementation must bind the marker to this user and transaction,
/// persist it durably, and be idempotent for the same transaction.
pub trait DurableWriteMarker {
    type Error;
    fn persist_may_write_and_flush(&mut self) -> Result<(), Self::Error>;
}

/// Implementations own or monitor the actual OS barrier and source baseline.
/// The generation must change after every barrier loss, even if reacquired.
pub trait BarrierEvidence {
    fn is_held(&self) -> bool;
    fn generation(&self) -> u64;
    fn old_baseline_unchanged(&self) -> bool;
}

#[derive(Debug, PartialEq, Eq)]
pub enum GateError<E> {
    Refused,
    MarkerUncertain(E),
    BarrierLostAfterMarker,
}

/// Evidence that the ordering checks passed; this is not an OS write lock.
pub struct GateEvidence<'a, B: BarrierEvidence> {
    barrier: &'a B,
    generation: u64,
}

impl<B: BarrierEvidence> GateEvidence<'_, B> {
    pub fn is_still_valid(&self) -> bool {
        self.barrier.is_held()
            && self.barrier.generation() == self.generation
            && self.barrier.old_baseline_unchanged()
    }
}

/// Persist and flush the write-possible marker before returning gate evidence.
/// `recovery_complete` means the caller has already completed all required
/// read-only recovery checks; it does not substitute for any barrier.
pub fn prepare_write_gate<'a, M: DurableWriteMarker, B: BarrierEvidence>(
    evidence: Evidence,
    recovery_complete: bool,
    marker: &mut M,
    barrier: &'a B,
) -> Result<GateEvidence<'a, B>, GateError<M::Error>> {
    let generation = barrier.generation();
    if !recovery_complete
        || !matches!(
            decide(evidence),
            Decision::RecoverBeforeWrite | Decision::ResumeNew
        )
        || !barrier.is_held()
        || !barrier.old_baseline_unchanged()
        || generation != evidence.migration_barrier_generation
        || barrier.generation() != generation
    {
        return Err(GateError::Refused);
    }

    marker
        .persist_may_write_and_flush()
        .map_err(GateError::MarkerUncertain)?;
    if !barrier.is_held() || barrier.generation() != generation || !barrier.old_baseline_unchanged()
    {
        return Err(GateError::BarrierLostAfterMarker);
    }
    Ok(GateEvidence {
        barrier,
        generation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Record;
    use std::cell::Cell;

    struct Barrier<'a> {
        held: &'a Cell<bool>,
        generation: &'a Cell<u64>,
        unchanged: &'a Cell<bool>,
    }

    impl BarrierEvidence for Barrier<'_> {
        fn is_held(&self) -> bool {
            self.held.get()
        }
        fn generation(&self) -> u64 {
            self.generation.get()
        }
        fn old_baseline_unchanged(&self) -> bool {
            self.unchanged.get()
        }
    }

    struct Marker<'a> {
        calls: usize,
        fail: bool,
        release_barrier: Option<&'a Cell<bool>>,
        change_generation: Option<&'a Cell<u64>>,
    }

    impl DurableWriteMarker for Marker<'_> {
        type Error = &'static str;
        fn persist_may_write_and_flush(&mut self) -> Result<(), Self::Error> {
            self.calls += 1;
            if let Some(held) = self.release_barrier {
                held.set(false);
            }
            if let Some(generation) = self.change_generation {
                generation.set(generation.get() + 1);
            }
            if self.fail {
                Err("flush failed")
            } else {
                Ok(())
            }
        }
    }

    fn committed() -> Evidence {
        Evidence {
            record: Record::NewCommittedBeforeWrite,
            user_identity_verified: true,
            record_matches_user: true,
            record_absence_proven: false,
            roots_checked: true,
            old_root_exists: true,
            new_root_exists: true,
            staging_exists: false,
            staging_owned: false,
            old_root_unchanged_since_switch: true,
            migration_barrier_held: true,
            migration_barrier_generation: 1,
            legacy_writing_safe: false,
        }
    }

    #[test]
    fn marker_is_flushed_before_gate_evidence_exists() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
        };
        let mut marker = Marker {
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
        };
        let gate = prepare_write_gate(committed(), true, &mut marker, &barrier).unwrap();
        assert_eq!(marker.calls, 1);
        assert!(gate.is_still_valid());
        generation.set(2); // Loss followed by reacquisition is still invalid.
        assert!(!gate.is_still_valid());
    }

    #[test]
    fn unproven_recovery_or_failed_flush_never_returns_gate_evidence() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
        };
        let mut marker = Marker {
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
        };
        assert!(matches!(
            prepare_write_gate(committed(), false, &mut marker, &barrier),
            Err(GateError::Refused)
        ));
        assert_eq!(marker.calls, 0);
        marker.fail = true;
        assert!(matches!(
            prepare_write_gate(committed(), true, &mut marker, &barrier),
            Err(GateError::MarkerUncertain("flush failed"))
        ));
    }

    #[test]
    fn barrier_loss_during_marker_write_is_conservatively_blocked() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
        };
        let mut marker = Marker {
            calls: 0,
            fail: false,
            release_barrier: Some(&held),
            change_generation: None,
        };
        assert!(matches!(
            prepare_write_gate(committed(), true, &mut marker, &barrier),
            Err(GateError::BarrierLostAfterMarker)
        ));
        assert_eq!(marker.calls, 1);
        held.set(true);
        marker.release_barrier = None;
        marker.change_generation = Some(&generation);
        assert!(matches!(
            prepare_write_gate(committed(), true, &mut marker, &barrier),
            Err(GateError::BarrierLostAfterMarker)
        ));
    }

    #[test]
    fn changed_baseline_or_wrong_user_is_refused_before_marker() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(false);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
        };
        let mut marker = Marker {
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
        };
        assert!(matches!(
            prepare_write_gate(committed(), true, &mut marker, &barrier),
            Err(GateError::Refused)
        ));
        unchanged.set(true);
        let evidence = Evidence {
            record_matches_user: false,
            ..committed()
        };
        assert!(matches!(
            prepare_write_gate(evidence, true, &mut marker, &barrier),
            Err(GateError::Refused)
        ));
        generation.set(2);
        assert!(matches!(
            prepare_write_gate(committed(), true, &mut marker, &barrier),
            Err(GateError::Refused)
        ));
        assert_eq!(marker.calls, 0);
    }
}
