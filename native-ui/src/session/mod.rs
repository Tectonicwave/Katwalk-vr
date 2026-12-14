//! Local observation recording, with explicit hardware-evidence limits.
mod accumulator;
mod classifier;
pub(crate) mod journal;
pub(crate) mod outbox;
pub(crate) mod protocol;
mod validator;

#[allow(
    dead_code,
    reason = "Pure extension API is optional in the default offline application"
)]
pub(crate) mod record_mapper;

/// Supported in-crate extension interface. The producer, validator and
/// mutable ledger are intentionally not part of this interface.
#[allow(unused_imports, reason = "Extension facade; consumers choose a subset")]
pub(crate) mod api {
    pub(crate) use super::accumulator::CompletedSession;
    pub(crate) use super::journal::{ActivityView, FitnessJournal};
    /// Compatibility name for the generic completed-record delivery trait.
    pub(crate) use super::outbox::OutboxTransport as SessionSink;
    pub(crate) use super::outbox::{LocalOnly, OutboxTransport};
    pub(crate) use super::protocol::HardwareIdentity;
    pub(crate) use super::record_mapper;
    pub(crate) use crate::activity::Activity;
}
