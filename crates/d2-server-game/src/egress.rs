//! Outbound packet queues, direct sends and frame updates.
//!
//! - [`queue`] stores each client's packets in a chain of 512-byte nodes.
//! - [`direct`] frames unicast packets in modes 0–2 and broadcasts shutdown.
//! - [`control`] handles direct replies (0xB0, 0x06, 0xB4, 0xB2), game shutdown, mode-2 system
//! control and incoming packet classification.
//! - [`flush`] gates dispatch and drains client queues.
//! - [`nearby`]: the optional 0x16 nearby-position bundle written into the dispatch head.
//! - [`writers`]: the queued packet writers used by the background producers.
//! - [`vitals`]: player vitals (0x18/0x95/0x96, gold, experience) and periodic regeneration.
//! - [`frame`] orders player timers, room and client updates, arena scores and party setup.
//! - [`overhead`]: player hover text (incoming 0x14, event 6, 0x26/0x76 delivery).
//! - [`npc`]: the quest NPC interaction prompt (0x8A).
//! - [`host`]: a multi-client TCP host that runs these paths (`d2-server serve-egress`).

pub mod control;
pub mod direct;
pub mod flush;
pub mod frame;
pub mod host;
pub mod nearby;
pub mod npc;
pub mod overhead;
pub mod queue;
pub mod quests;
pub mod vitals;
pub mod writers;

#[cfg(test)]
mod backlog_tests;
#[cfg(test)]
mod tests;

/// An unrecoverable server error and the operation that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Halt(pub &'static str);

impl std::fmt::Display for Halt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unrecoverable server halt: {}", self.0)
    }
}

impl std::error::Error for Halt {}

impl From<Halt> for std::io::Error {
    fn from(halt: Halt) -> Self {
        std::io::Error::other(halt)
    }
}
