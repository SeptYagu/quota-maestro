//! In-memory journal encoding and monotonic phase checks.
//!
//! The checksum detects accidental corruption only. It is not authentication,
//! anti-replay protection, proof of durable storage, or proof that an absent
//! write marker means writes never occurred. No filesystem operations are
//! performed here, and this prototype is not connected to production.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SCHEMA_VERSION: u32 = 1;
const MAX_RECORD_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Discovered,
    LegacyAuthoritative,
    Staged,
    Prepared,
    Committed,
    WritePossible,
    Verified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    schema_version: u32,
    transaction_id: [u8; 16],
    user_binding: [u8; 32],
    sequence: u64,
    phase: Phase,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    journal: Journal,
    checksum: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalError {
    Invalid,
    WrongUser,
    Corrupt,
    InvalidTransition,
}

impl Journal {
    pub fn new(transaction_id: [u8; 16], user_binding: [u8; 32]) -> Result<Self, JournalError> {
        if transaction_id == [0; 16] || user_binding == [0; 32] {
            return Err(JournalError::Invalid);
        }
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            transaction_id,
            user_binding,
            sequence: 1,
            phase: Phase::Discovered,
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// This is only an in-memory transition. A caller must durably persist the
    /// result and hold all required barriers before taking any dependent action.
    pub fn advance(&self, next: Phase) -> Result<Self, JournalError> {
        let valid = matches!(
            (self.phase, next),
            (
                Phase::Discovered,
                Phase::LegacyAuthoritative | Phase::Staged
            ) | (Phase::LegacyAuthoritative, Phase::Staged)
                | (Phase::Staged, Phase::Prepared)
                | (Phase::Prepared, Phase::Committed)
                | (Phase::Committed, Phase::WritePossible)
                | (Phase::WritePossible, Phase::Verified)
        );
        if !valid {
            return Err(JournalError::InvalidTransition);
        }
        let sequence = self.sequence.checked_add(1).ok_or(JournalError::Invalid)?;
        Ok(Self {
            phase: next,
            sequence,
            ..self.clone()
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>, JournalError> {
        self.validate()?;
        let payload = serde_json::to_vec(self).map_err(|_| JournalError::Invalid)?;
        let checksum: [u8; 32] = Sha256::digest(&payload).into();
        serde_json::to_vec(&Envelope {
            journal: self.clone(),
            checksum,
        })
        .map_err(|_| JournalError::Invalid)
    }

    pub fn decode(bytes: &[u8], expected_user: [u8; 32]) -> Result<Self, JournalError> {
        if bytes.is_empty() || bytes.len() > MAX_RECORD_BYTES || expected_user == [0; 32] {
            return Err(JournalError::Invalid);
        }
        let envelope: Envelope =
            serde_json::from_slice(bytes).map_err(|_| JournalError::Corrupt)?;
        envelope.journal.validate()?;
        let payload = serde_json::to_vec(&envelope.journal).map_err(|_| JournalError::Corrupt)?;
        let checksum: [u8; 32] = Sha256::digest(&payload).into();
        if checksum != envelope.checksum {
            return Err(JournalError::Corrupt);
        }
        if envelope.journal.user_binding != expected_user {
            return Err(JournalError::WrongUser);
        }
        Ok(envelope.journal)
    }

    fn validate(&self) -> Result<(), JournalError> {
        if self.schema_version != SCHEMA_VERSION
            || self.transaction_id == [0; 16]
            || self.user_binding == [0; 32]
            || self.sequence == 0
        {
            return Err(JournalError::Invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_bound_to_the_expected_user() {
        let record = Journal::new([1; 16], [2; 32]).unwrap();
        let bytes = record.encode().unwrap();
        assert_eq!(Journal::decode(&bytes, [2; 32]).unwrap(), record);
        assert_eq!(
            Journal::decode(&bytes, [3; 32]),
            Err(JournalError::WrongUser)
        );
        assert_eq!(Journal::new([0; 16], [2; 32]), Err(JournalError::Invalid));
    }

    #[test]
    fn corruption_or_an_unsupported_record_is_not_accepted() {
        let record = Journal::new([1; 16], [2; 32]).unwrap();
        let encoded = String::from_utf8(record.encode().unwrap()).unwrap();
        let tampered = encoded.replace("\"sequence\":1", "\"sequence\":2");
        assert_ne!(tampered, encoded);
        assert_eq!(
            Journal::decode(tampered.as_bytes(), [2; 32]),
            Err(JournalError::Corrupt)
        );
        assert!(Journal::decode(&[b' '; MAX_RECORD_BYTES + 1], [2; 32]).is_err());
        assert!(Journal::decode(b"{", [2; 32]).is_err());
    }

    #[test]
    fn phases_cannot_skip_the_write_marker_or_return_to_legacy() {
        let record = Journal::new([1; 16], [2; 32]).unwrap();
        assert_eq!(
            record.advance(Phase::Committed),
            Err(JournalError::InvalidTransition)
        );
        let staged = record.advance(Phase::Staged).unwrap();
        let prepared = staged.advance(Phase::Prepared).unwrap();
        let committed = prepared.advance(Phase::Committed).unwrap();
        assert_eq!(
            committed.advance(Phase::Verified),
            Err(JournalError::InvalidTransition)
        );
        let written = committed.advance(Phase::WritePossible).unwrap();
        assert_eq!(
            written.advance(Phase::LegacyAuthoritative),
            Err(JournalError::InvalidTransition)
        );
        let verified = written.advance(Phase::Verified).unwrap();
        assert_eq!(verified.sequence(), 6);
        assert_eq!(verified.phase(), Phase::Verified);
        assert_eq!(
            verified.advance(Phase::Committed),
            Err(JournalError::InvalidTransition)
        );
    }

    #[test]
    fn an_old_valid_record_is_not_proof_against_replay() {
        let old = Journal::new([1; 16], [2; 32]).unwrap();
        let new = old.advance(Phase::Staged).unwrap();
        assert!(new.sequence() > old.sequence());
        // Detecting replacement by this older valid record needs separate,
        // durable evidence; the checksum cannot provide that guarantee.
        assert_eq!(
            Journal::decode(&old.encode().unwrap(), [2; 32]).unwrap(),
            old
        );
    }
}
