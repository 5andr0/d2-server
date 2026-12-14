//! Queued egress: the per-client flush and the dispatch gate.
//!
//! The host processes incoming packets and advances games before checking the dispatch gate.

use std::sync::mpsc::Sender;

use super::queue::PacketQueue;
use crate::save_transfer::SaveTransfer;

/// Consecutive send failures that trigger disconnection.
pub const MAX_FAILED_SENDS: u32 = 3;
/// Minimum interval between ordinary dispatches in milliseconds.
pub const DISPATCH_INTERVAL_MS: u32 = 0x28;
/// Empty-game lifetime in milliseconds.
pub const EMPTY_GAME_MS: u32 = 300_000;

/// Only a reported send changes the streak. Return whether the client must disconnect.
pub(crate) fn record_send(failures: &mut u32, sent: bool) -> bool {
    if sent {
        *failures = 0;
    } else {
        *failures += 1;
    }
    *failures >= MAX_FAILED_SENDS
}

/// Host type determines whether to limit sends and transfer saves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GameType {
    /// Closed realm / standalone game server.
    #[default]
    Closed,
    /// Open Battle.net or LAN host.
    OpenHost,
}

/// Outcome of one client queue flush.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlushOutcome {
    /// Nodes sent successfully.
    pub sent: usize,
    /// A successfully dispatched node contains the load-complete command.
    pub load_complete: bool,
    /// The status updates ran (connection state 4).
    pub status_updates: bool,
    /// An open host requested a 0xB3 save transfer. The chunk itself is omitted here.
    pub save_file: bool,
    /// The third consecutive failure disconnected the client.
    pub disconnect: bool,
}

/// Flush one client's queue. When status updates are enabled for a state-4 client, `status`
/// sends nearby positions if requested and updates vitals. The mode-1 `send` callback returns
/// the framed byte count or zero on failure.
///
/// A zero-size node ends the flush without being released or restored. A failed send restores
/// the failed node and stops the loop. Open hosts stop after three successful nodes.
pub fn flush_client(
    queue: &mut PacketQueue,
    game_type: GameType,
    send_status_updates: bool,
    connection_state: u32,
    status: &mut dyn FnMut(&mut PacketQueue),
    send: &mut dyn FnMut(&[u8]) -> usize,
) -> FlushOutcome {
    flush_client_with_save(
        queue, game_type, send_status_updates, connection_state, status, send, None,
    )
}

/// An open client's transfer keeps the streak across both kinds of send, including
/// immediate save drains outside the queue flush. Other clients keep it on the queue.
pub(crate) fn flush_client_with_save(
    queue: &mut PacketQueue,
    game_type: GameType,
    send_status_updates: bool,
    connection_state: u32,
    status: &mut dyn FnMut(&mut PacketQueue),
    send: &mut dyn FnMut(&[u8]) -> usize,
    transfer: Option<&mut SaveTransfer>,
) -> FlushOutcome {
    flush_client_with_receipts(
        queue, game_type, send_status_updates, connection_state, status, send, transfer,
    )
    .0
}

/// Dispatch transfers the reached receipts to the writer. Only a completed write can signal them.
pub(crate) fn flush_client_with_receipts(
    queue: &mut PacketQueue,
    game_type: GameType,
    send_status_updates: bool,
    connection_state: u32,
    status: &mut dyn FnMut(&mut PacketQueue),
    send: &mut dyn FnMut(&[u8]) -> usize,
    mut transfer: Option<&mut SaveTransfer>,
) -> (FlushOutcome, Vec<Sender<()>>) {
    let mut outcome = FlushOutcome::default();
    let mut receipts = Vec::new();
    if send_status_updates && connection_state == 4 {
        status(queue);
        outcome.status_updates = true;
    }
    if game_type == GameType::OpenHost {
        outcome.save_file = true;
    }
    while let Some(node) = queue.pop_dispatch() {
        if queue.node_size(node) == 0 {
            queue.finish_batches(node, drop);
            break;
        }
        let sent = send(queue.node_bytes(node)) > 0;
        outcome.disconnect = match transfer.as_deref_mut() {
            Some(save) => save.record_send(sent),
            None => record_send(&mut queue.packets_in_list, sent),
        };
        if !sent {
            queue.restore_failed(node);
            break;
        }
        outcome.sent += 1;
        outcome.load_complete |= queue.node_has_load_complete(node);
        queue.release_with(node, |receipt| receipts.push(receipt));
        if game_type == GameType::OpenHost && outcome.sent >= 3 {
            break;
        }
    }
    (outcome, receipts)
}

/// Gate dispatch and cleanup by the last dispatch tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct DispatchGate {
    pub last_tick: u32,
}

impl DispatchGate {
    /// Whether this call dispatches. Without a token cursor or force flag the call returns early
    /// until 40 ms passed since the last dispatching call, and records the tick when it runs.
    pub fn should_dispatch(&mut self, tick: u32, cursor_or_force: bool) -> bool {
        if cursor_or_force {
            return true;
        }
        if tick.wrapping_sub(self.last_tick) < DISPATCH_INTERVAL_MS {
            return false;
        }
        self.last_tick = tick;
        true
    }
}

/// After flushing, use the game's last update tick to decide whether to destroy an empty game.
pub fn after_dispatch(
    client_count: usize,
    last_update_tick: &mut u32,
    tick: u32,
    game_frame: u32,
) -> bool {
    if client_count != 0 {
        *last_update_tick = 0;
        return false;
    }
    if *last_update_tick == 0 {
        *last_update_tick = tick;
    }
    tick.wrapping_sub(*last_update_tick) > EMPTY_GAME_MS
        || (game_frame > 0x5DC && game_frame < 0x1D4C)
}
