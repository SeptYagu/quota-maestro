//! Ordering contract for a future new-root write gate.
//!
//! These interfaces do not implement durable storage or an OS barrier. A
//! caller must provide independently verified implementations and enforce the
//! barrier around every actual write. A failed marker operation is ambiguous:
//! it must not be interpreted as proof that no marker reached disk.

use crate::{
    decide,
    journal::{Journal, Origin, Phase},
    user_context::UserContext,
    Decision, Evidence, Record,
};

/// The implementation must bind the marker to this user and transaction,
/// persist it durably, and be idempotent for the same transaction.
pub trait DurableWriteMarker {
    type Error;
    fn persist_may_write_and_flush(
        &mut self,
        transaction_id: [u8; 16],
        user_binding: [u8; 32],
    ) -> Result<(), Self::Error>;
}

/// Implementations own or monitor the actual OS barrier and source baseline.
/// The generation must change after every barrier loss, even if reacquired.
pub trait BarrierEvidence {
    fn is_held(&self) -> bool;
    fn generation(&self) -> u64;
    /// For a fresh origin, revalidate that the old root is still absent.
    fn old_baseline_unchanged(&self) -> bool;
    /// Revalidate both the active identity and the intended interactive user.
    fn current_user_matches(&self, user_binding: [u8; 32]) -> bool;
}

#[derive(Debug, PartialEq, Eq)]
pub enum GateError<E> {
    Refused,
    MarkerUncertain(E),
    EvidenceChangedAfterMarker,
}

/// Evidence that the ordering checks passed; this is not an OS write lock.
pub struct GateEvidence<'a, B: BarrierEvidence> {
    barrier: &'a B,
    generation: u64,
    transaction_id: [u8; 16],
    user_binding: [u8; 32],
    origin: Origin,
}

impl<B: BarrierEvidence> GateEvidence<'_, B> {
    /// The caller must obtain `journal` from verified durable recovery state;
    /// this check alone does not establish durability or prevent replay.
    pub fn valid_for(&self, journal: &Journal, user: &UserContext) -> bool {
        self.transaction_id == journal.transaction_id()
            && self.origin == journal.origin()
            && matches!(journal.phase(), Phase::WritePossible | Phase::Verified)
            && self.user_binding == user.user_binding()
            && journal.belongs_to(user)
            && self.barrier.current_user_matches(self.user_binding)
            && self.barrier.is_held()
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
    journal: &Journal,
    user: &UserContext,
    marker: &mut M,
    barrier: &'a B,
) -> Result<GateEvidence<'a, B>, GateError<M::Error>> {
    let generation = barrier.generation();
    let phase_matches = matches!(
        (evidence.record, journal.phase()),
        (Record::NewCommittedBeforeWrite, Phase::Committed)
            | (
                Record::NewMayBeWritten,
                Phase::WritePossible | Phase::Verified
            )
    );
    if !phase_matches
        || evidence.origin != Some(journal.origin())
        || evidence.transaction_id != Some(journal.transaction_id())
        || !journal.belongs_to(user)
        || !recovery_complete
        || !matches!(
            decide(evidence),
            Decision::RecoverBeforeWrite | Decision::ResumeNew
        )
        || !barrier.is_held()
        || !barrier.current_user_matches(user.user_binding())
        || !barrier.old_baseline_unchanged()
        || generation != evidence.migration_barrier_generation
        || barrier.generation() != generation
    {
        return Err(GateError::Refused);
    }

    marker
        .persist_may_write_and_flush(journal.transaction_id(), user.user_binding())
        .map_err(GateError::MarkerUncertain)?;
    if !barrier.is_held()
        || !barrier.current_user_matches(user.user_binding())
        || barrier.generation() != generation
        || !barrier.old_baseline_unchanged()
    {
        return Err(GateError::EvidenceChangedAfterMarker);
    }
    Ok(GateEvidence {
        barrier,
        generation,
        transaction_id: journal.transaction_id(),
        user_binding: user.user_binding(),
        origin: journal.origin(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Barrier<'a> {
        held: &'a Cell<bool>,
        generation: &'a Cell<u64>,
        unchanged: &'a Cell<bool>,
        identity_valid: &'a Cell<bool>,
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
        fn current_user_matches(&self, _binding: [u8; 32]) -> bool {
            self.identity_valid.get()
        }
    }

    struct Marker<'a> {
        expected_transaction: [u8; 16],
        expected_user: [u8; 32],
        calls: usize,
        fail: bool,
        release_barrier: Option<&'a Cell<bool>>,
        change_generation: Option<&'a Cell<u64>>,
        invalidate_identity: Option<&'a Cell<bool>>,
    }

    impl DurableWriteMarker for Marker<'_> {
        type Error = &'static str;
        fn persist_may_write_and_flush(
            &mut self,
            transaction_id: [u8; 16],
            user_binding: [u8; 32],
        ) -> Result<(), Self::Error> {
            assert_eq!(transaction_id, self.expected_transaction);
            assert_eq!(user_binding, self.expected_user);
            self.calls += 1;
            if let Some(held) = self.release_barrier {
                held.set(false);
            }
            if let Some(generation) = self.change_generation {
                generation.set(generation.get() + 1);
            }
            if let Some(identity) = self.invalidate_identity {
                identity.set(false);
            }
            if self.fail {
                Err("flush failed")
            } else {
                Ok(())
            }
        }
    }

    fn committed(transaction_id: [u8; 16]) -> Evidence {
        Evidence {
            record: Record::NewCommittedBeforeWrite,
            origin: Some(Origin::Legacy),
            transaction_id: Some(transaction_id),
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

    fn journal_for(user: &UserContext) -> Journal {
        Journal::new_for_user(user, Origin::Legacy)
            .unwrap()
            .advance(Phase::Staged)
            .unwrap()
            .advance(Phase::Prepared)
            .unwrap()
            .advance(Phase::Committed)
            .unwrap()
    }

    #[test]
    fn fresh_write_gate_requires_matching_origin_and_confirmed_old_root_absence() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let identity_valid = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
            identity_valid: &identity_valid,
        };
        let user = UserContext::for_test([2; 32]);
        let journal = Journal::new_for_user(&user, Origin::Fresh)
            .unwrap()
            .advance(Phase::Staged)
            .unwrap()
            .advance(Phase::Prepared)
            .unwrap()
            .advance(Phase::Committed)
            .unwrap();
        let mut marker = Marker {
            expected_transaction: journal.transaction_id(),
            expected_user: user.user_binding(),
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
            invalidate_identity: None,
        };
        let fresh = Evidence {
            origin: Some(Origin::Fresh),
            old_root_exists: false,
            ..committed(journal.transaction_id())
        };
        let wrong_origin = Evidence {
            origin: Some(Origin::Legacy),
            old_root_exists: true,
            ..fresh
        };
        assert!(matches!(
            prepare_write_gate(wrong_origin, true, &journal, &user, &mut marker, &barrier),
            Err(GateError::Refused)
        ));
        assert_eq!(marker.calls, 0);
        let gate = prepare_write_gate(fresh, true, &journal, &user, &mut marker, &barrier).unwrap();
        let written = journal.advance(Phase::WritePossible).unwrap();
        assert!(gate.valid_for(&written, &user));
        unchanged.set(false);
        assert!(!gate.valid_for(&written, &user));
    }

    #[test]
    fn marker_is_flushed_before_gate_evidence_exists() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let identity_valid = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
            identity_valid: &identity_valid,
        };
        let user = UserContext::for_test([2; 32]);
        let journal = journal_for(&user);
        let mut marker = Marker {
            expected_transaction: journal.transaction_id(),
            expected_user: user.user_binding(),
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
            invalidate_identity: None,
        };
        let gate = prepare_write_gate(
            committed(journal.transaction_id()),
            true,
            &journal,
            &user,
            &mut marker,
            &barrier,
        )
        .unwrap();
        assert_eq!(marker.calls, 1);
        // A committed-only or otherwise stale record cannot validate the gate.
        assert!(!gate.valid_for(&journal, &user));
        let write_possible = journal.advance(Phase::WritePossible).unwrap();
        assert!(gate.valid_for(&write_possible, &user));
        let different_journal = journal_for(&user).advance(Phase::WritePossible).unwrap();
        assert!(!gate.valid_for(&different_journal, &user));
        identity_valid.set(false);
        assert!(!gate.valid_for(&write_possible, &user));
        identity_valid.set(true);
        generation.set(2); // Loss followed by reacquisition is still invalid.
        assert!(!gate.valid_for(&write_possible, &user));
    }

    #[test]
    fn unproven_recovery_or_failed_flush_never_returns_gate_evidence() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let identity_valid = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
            identity_valid: &identity_valid,
        };
        let user = UserContext::for_test([2; 32]);
        let journal = journal_for(&user);
        let mut marker = Marker {
            expected_transaction: journal.transaction_id(),
            expected_user: user.user_binding(),
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
            invalidate_identity: None,
        };
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                false,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::Refused)
        ));
        assert_eq!(marker.calls, 0);
        marker.fail = true;
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::MarkerUncertain("flush failed"))
        ));
    }

    #[test]
    fn barrier_loss_during_marker_write_is_conservatively_blocked() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(true);
        let identity_valid = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
            identity_valid: &identity_valid,
        };
        let user = UserContext::for_test([2; 32]);
        let journal = journal_for(&user);
        let mut marker = Marker {
            expected_transaction: journal.transaction_id(),
            expected_user: user.user_binding(),
            calls: 0,
            fail: false,
            release_barrier: Some(&held),
            change_generation: None,
            invalidate_identity: None,
        };
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::EvidenceChangedAfterMarker)
        ));
        assert_eq!(marker.calls, 1);
        held.set(true);
        marker.release_barrier = None;
        marker.change_generation = Some(&generation);
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::EvidenceChangedAfterMarker)
        ));
        marker.change_generation = None;
        marker.invalidate_identity = Some(&identity_valid);
        let mut current_evidence = committed(journal.transaction_id());
        current_evidence.migration_barrier_generation = generation.get();
        assert!(matches!(
            prepare_write_gate(
                current_evidence,
                true,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::EvidenceChangedAfterMarker)
        ));
    }

    #[test]
    fn changed_baseline_or_wrong_user_is_refused_before_marker() {
        let held = Cell::new(true);
        let generation = Cell::new(1);
        let unchanged = Cell::new(false);
        let identity_valid = Cell::new(true);
        let barrier = Barrier {
            held: &held,
            generation: &generation,
            unchanged: &unchanged,
            identity_valid: &identity_valid,
        };
        let user = UserContext::for_test([2; 32]);
        let journal = journal_for(&user);
        let mut marker = Marker {
            expected_transaction: journal.transaction_id(),
            expected_user: user.user_binding(),
            calls: 0,
            fail: false,
            release_barrier: None,
            change_generation: None,
            invalidate_identity: None,
        };
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::Refused)
        ));
        unchanged.set(true);
        let evidence = Evidence {
            record_matches_user: false,
            ..committed(journal.transaction_id())
        };
        assert!(matches!(
            prepare_write_gate(evidence, true, &journal, &user, &mut marker, &barrier),
            Err(GateError::Refused)
        ));
        let different_journal = journal_for(&user);
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &different_journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::Refused)
        ));
        let different_user = UserContext::for_test([3; 32]);
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &journal,
                &different_user,
                &mut marker,
                &barrier
            ),
            Err(GateError::Refused)
        ));
        let wrong_phase = Journal::new_for_user(&user, Origin::Legacy)
            .unwrap()
            .advance(Phase::Staged)
            .unwrap();
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &wrong_phase,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::Refused)
        ));
        generation.set(2);
        assert!(matches!(
            prepare_write_gate(
                committed(journal.transaction_id()),
                true,
                &journal,
                &user,
                &mut marker,
                &barrier
            ),
            Err(GateError::Refused)
        ));
        assert_eq!(marker.calls, 0);
    }
}
