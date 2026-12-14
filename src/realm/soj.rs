//! Games subscribe to the ordered ledger. The seller's inventory and contribution
//! travel through the same save FIFO and commit together before any broadcast.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    io,
    num::NonZeroU32,
    sync::{
        Arc, OnceLock, Weak,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::{Duration, Instant},
};

use super::{
    Lifecycle, LiveWorld, Peer, relay_lifecycle,
    store::{SojCursor, SojSale, SojScope, Store},
    wire::Create,
};

#[cfg(test)]
mod tests;

const IDLE_POLL: Duration = Duration::from_millis(250);
// Reserve bounded space for sale snapshots in addition to the ordinary lifecycle
// budget. Dropping each contribution releases its slot, even during final drain.
pub(super) const SALE_CAPACITY: usize = 64;
const HELL: u8 = 2;

pub(super) struct Contribution {
    pub(super) scope: SojScope,
    pub(super) sale: SojSale,
    _slot: Arc<()>,
}

type Page = Arc<[SojCursor]>;

pub(super) fn check_options(live: bool, write: bool) -> io::Result<()> {
    if !live || !write {
        return Err(super::invalid_input("--soj-threshold requires --live-world and --write-saves"));
    }
    Ok(())
}

pub(super) struct Relay {
    threshold: NonZeroU32,
    next_poll: Instant,
}

/// Control advances this cursor only when the game's mailbox accepts a whole page.
pub(super) struct Subscription {
    scope: SojScope,
    after: SojCursor,
    notices: SyncSender<Page>,
}

/// The frame thread never contacts the store or waits for the control thread.
pub(super) struct Participant {
    scope: SojScope,
    incarnation: u64,
    threshold: NonZeroU32,
    pending: Arc<()>,
    notices: Receiver<Page>,
    eligible: bool,
    epoch: u32,
    players: BTreeSet<Peer>,
    entry_epoch: Option<Arc<OnceLock<u32>>>,
}

/// Read the walk epoch before releasing the first player's load completion.
/// Skip the read if the last player left before control drained the request.
pub(super) struct Occupied {
    scope: SojScope,
    epoch: Weak<OnceLock<u32>>,
}

impl Occupied {
    pub(super) fn resolve(
        self,
        read: impl FnOnce(SojScope) -> io::Result<SojCursor>,
    ) -> io::Result<()> {
        if let Some(epoch) = self.epoch.upgrade() {
            let _ = epoch.set(read(self.scope)?.epoch);
        }
        Ok(())
    }
}

impl Relay {
    pub(super) fn new(threshold: NonZeroU32) -> Self {
        Self {
            threshold,
            next_poll: Instant::now(),
        }
    }

    pub(super) fn enroll(
        &self,
        store: &mut Store,
        create: &Create,
    ) -> io::Result<(Subscription, Participant)> {
        let scope = SojScope {
            expansion: create.expansion,
            ladder: create.ladder,
            hardcore: create.hardcore,
        };
        let incarnation = getrandom::u64()
            .map_err(|error| io::Error::other(format!("realm sale ID unavailable: {error}")))?;
        let head = retry(|| store.soj_enroll(scope))?;
        Ok(self.subscribe(scope, create.difficulty, incarnation, head))
    }

    fn subscribe(
        &self,
        scope: SojScope,
        difficulty: u8,
        incarnation: u64,
        head: SojCursor,
    ) -> (Subscription, Participant) {
        let (notices, inbox) = sync_channel(1);
        (
            Subscription {
                scope,
                after: head,
                notices,
            },
            Participant {
                scope,
                incarnation,
                threshold: self.threshold,
                pending: Arc::new(()),
                notices: inbox,
                eligible: scope.expansion && difficulty == HELL,
                epoch: head.epoch,
                players: BTreeSet::new(),
                entry_epoch: None,
            },
        )
    }

    pub(super) fn poll<'a>(
        &mut self,
        store: &mut Store,
        games: impl Iterator<Item = &'a mut Subscription>,
    ) -> io::Result<()> {
        if Instant::now() < self.next_poll {
            return Ok(());
        }
        let busy = fan_out(games, |scope, after| retry(|| store.soj_poll(scope, after)))?;
        self.next_poll = Instant::now() + if busy { Duration::ZERO } else { IDLE_POLL };
        Ok(())
    }
}

// A failed exchange drops the store connection. Only these reads and idempotent writes
// may be retried on a fresh one. Persistent errors follow the pool's normal exit path.
pub(super) fn retry<T>(mut exchange: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    exchange().or_else(|_| exchange())
}

/// Share a read between games at the same position. A full inbox leaves that game at
/// its old cursor without holding back peers or allocating a growing queue of notices.
fn fan_out<'a>(
    games: impl Iterator<Item = &'a mut Subscription>,
    mut read: impl FnMut(SojScope, SojCursor) -> io::Result<Vec<SojCursor>>,
) -> io::Result<bool> {
    let mut pages: BTreeMap<_, Page> = BTreeMap::new();
    let mut busy = false;
    for game in games {
        let after = game.after;
        let key = (game.scope, after.sold, after.epoch);
        let page: &Page = match pages.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(read(game.scope, after)?.into()),
        };
        if let Some(&last) = page.last() {
            busy = true;
            if game.notices.try_send(Arc::clone(page)).is_ok() {
                game.after = last;
            }
        }
    }
    Ok(busy)
}

impl Participant {
    /// State 4 can recur on act changes. Only the first player after a vacancy
    /// needs a fresh epoch, ordered ahead of this game's sales in the same FIFO.
    pub(super) fn entered(
        &mut self,
        peers: &[Peer],
        lifecycle: &SyncSender<Lifecycle>,
    ) -> io::Result<()> {
        if !self.eligible || peers.is_empty() {
            return Ok(());
        }
        if self.players.is_empty() {
            let epoch = Arc::new(OnceLock::new());
            relay_lifecycle(
                lifecycle,
                Lifecycle::SojOccupied(Occupied {
                    scope: self.scope,
                    epoch: Arc::downgrade(&epoch),
                }),
            )?;
            self.entry_epoch = Some(epoch);
        }
        self.players.extend(peers.iter().copied());
        Ok(())
    }

    pub(super) fn departed(&mut self, peer: Peer) {
        self.players.remove(&peer);
        if self.players.is_empty() {
            self.entry_epoch = None;
        }
    }

    pub(super) fn awaiting_entry(&self, peer: Peer) -> bool {
        self.entry_epoch.as_ref().is_some_and(|epoch| epoch.get().is_none())
            && self.players.contains(&peer)
    }

    pub(super) fn contribution(&self, sequence: u64) -> io::Result<Contribution> {
        // This frame thread is the only producer. The controller can only free slots.
        if Arc::strong_count(&self.pending) > SALE_CAPACITY {
            return Err(io::Error::other("too many uncommitted realm sales"));
        }
        Ok(Contribution {
            scope: self.scope,
            sale: SojSale {
                id: (u128::from(self.incarnation) << 64) | u128::from(sequence),
                weight: 1,
                threshold: self.threshold.get(),
            },
            _slot: Arc::clone(&self.pending),
        })
    }

    pub(super) fn deliver(&mut self, mut world: Option<&mut LiveWorld>) {
        self.receive(|sold, spawn| {
            if let Some(world) = &mut world {
                world.apply_realm_soj_notice(u64::from(sold), sold, spawn);
            }
        });
    }

    fn receive(&mut self, mut notice: impl FnMut(u32, bool)) {
        // A poll can lag entry by several pages. Keep counts in order, but never
        // let an older page lower the walk epoch observed at entry.
        if let Some(epoch) = &self.entry_epoch {
            let Some(&floor) = epoch.get() else { return };
            self.epoch = self.epoch.max(floor);
            self.entry_epoch = None;
        }
        if let Ok(page) = self.notices.try_recv() {
            for entry in page.iter() {
                notice(entry.sold, self.eligible && entry.epoch > self.epoch);
                self.epoch = self.epoch.max(entry.epoch);
            }
        }
    }
}
