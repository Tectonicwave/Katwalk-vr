//! Local observation recording, with explicit hardware-evidence limits.
mod accumulator;
mod classifier;
pub mod journal;
pub mod outbox;
pub mod protocol;
mod validator;

#[allow(
    dead_code,
    reason = "Pure extension API is optional in the default offline application"
)]
pub mod record_mapper;

/// Supported in-crate extension interface. The producer, validator and
/// mutable ledger are intentionally not part of this interface.
#[allow(unused_imports, reason = "Extension facade; consumers choose a subset")]
pub mod api {
    pub use super::accumulator::CompletedSession;
    pub use super::journal::{ActivityView, FitnessJournal};
    /// Compatibility name for the generic completed-record delivery trait.
    pub use super::outbox::OutboxTransport as SessionSink;
    pub use super::outbox::{LocalOnly, OutboxTransport};
    pub use super::protocol::HardwareIdentity;
    pub use super::record_mapper;
    pub use crate::activity::Activity;
}
