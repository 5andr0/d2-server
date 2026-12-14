//! One negotiated owner's account storage. Record the result at the old
//! generation and enqueue it together with its complete successor, in order.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use d2_gs::stash::{Request, Snapshot};
use d2_save::stash::Stash;

use crate::{
    character::{live_world::LiveWorld, native_load::NativeTables},
    multi_peer::Peer,
};

pub(crate) const INTERVAL: u32 = 30 * 25;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Default)]
struct Confirmation {
    nonce: AtomicU32,
    failed: AtomicBool,
}

/// Immutable bytes captured at the same instant as a realm character. Only
/// the controller can advance the two durable revisions.
#[derive(Clone)]
pub(crate) struct StashImage {
    pub(crate) bytes: Arc<[u8]>,
    nonce: u32,
    confirmed: Arc<Confirmation>,
}

impl StashImage {
    pub(crate) fn confirm(&self) {
        self.confirmed.nonce.store(self.nonce, Ordering::Release);
    }

    pub(crate) fn fail(&self) {
        self.confirmed.failed.store(true, Ordering::Release);
    }

    fn check(&self) -> io::Result<()> {
        if self.confirmed.failed.load(Ordering::Acquire) {
            return Err(invalid("account storage must be reloaded"));
        }
        Ok(())
    }
}

pub(crate) struct SharedStash {
    pub(crate) value: Stash,
    image: StashImage,
    /// Taken once when the controller receives the attached seat.
    pub(crate) baseline: Option<(u64, Vec<u8>)>,
    generation: u64,
    result: Option<(Request, bool)>,
    due: bool,
    realm: bool,
    closed: bool,
}

impl SharedStash {
    pub(crate) fn load(tables: &NativeTables, bytes: Vec<u8>, revision: Option<u64>) -> io::Result<Self> {
        let realm = revision.is_some();
        let data = if bytes.is_empty() && revision == Some(0) {
            Stash::empty_bytes()
        } else {
            bytes.clone()
        };
        let value = Stash::parse_native(&data, tables.save_tables())?;
        if value.encode_native(tables.save_tables())? != data {
            return Err(invalid("stash cannot be restored losslessly"));
        }
        Ok(Self {
            value,
            image: StashImage { bytes: data.into(), nonce: 0, confirmed: Arc::default() },
            baseline: revision.map(|version| (version, bytes)),
            generation: 0,
            result: None,
            due: true,
            realm,
            closed: false,
        })
    }

    pub(crate) fn image(&self) -> StashImage {
        self.image.clone()
    }

    pub(crate) fn pending(&self) -> bool {
        self.realm && self.image.nonce != self.image.confirmed.nonce.load(Ordering::Acquire)
    }

    pub(crate) fn checkpoint(&mut self) {
        self.due = true;
    }

    pub(crate) fn apply(
        &mut self,
        world: &mut LiveWorld,
        tables: &NativeTables,
        peer: Peer,
        request: Request,
    ) -> io::Result<bool> {
        self.image.check()?;
        if self.closed || self.generation == 0 || self.result.is_some() || self.pending() {
            return Err(invalid("stash is not ready for an action"));
        }
        let accepted = request.generation == self.generation && !self.due
            && world.apply_shared_stash(peer, &mut self.value, request.action)?;
        if accepted {
            self.image.bytes = self.value.encode_native(tables.save_tables())?.into();
            self.image.nonce = request.nonce;
            self.due = true;
        }
        self.result = Some((request, accepted));
        Ok(accepted)
    }

    pub(crate) fn needs_snapshot(&self, terminal: bool) -> bool {
        self.due || terminal
    }

    /// The caller obtains the live character immediately before delivery.
    /// No pre-action character buffer may accompany a newer stash.
    pub(crate) fn output(&mut self, terminal: bool, character: Vec<u8>) -> io::Result<Vec<Vec<u8>>> {
        self.image.check()?;
        if self.closed {
            return Err(invalid("stash stream is closed"));
        }
        if self.pending() {
            return if terminal {
                Err(invalid("realm write still unconfirmed"))
            } else {
                Ok(Vec::new())
            };
        }
        let mut batch = Vec::new();
        if let Some((request, accepted)) = &self.result {
            batch.push(request.result(self.generation, *accepted)?);
        }
        if self.needs_snapshot(terminal) {
            if character.is_empty() != self.realm {
                return Err(invalid("invalid character for this stash session"));
            }
            let generation = self.generation.checked_add(1).ok_or_else(|| invalid("stash generation exhausted"))?;
            let snapshot = Snapshot {
                generation,
                final_save: terminal,
                character,
                stash: self.image.bytes.to_vec(),
            };
            batch.extend(snapshot.frames()?);
            self.generation = generation;
            self.due = false;
            self.closed = terminal;
        }
        self.result = None;
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_gs::stash::{Action, Inbox, Tab, Update};

    fn session() -> SharedStash {
        SharedStash {
            value: Stash::empty(),
            image: StashImage { bytes: Stash::empty_bytes().into(), nonce: 0, confirmed: Arc::default() },
            baseline: Some((0, Vec::new())),
            generation: 0,
            result: None,
            due: true,
            realm: true,
            closed: false,
        }
    }

    fn updates(inbox: &mut Inbox, frames: &[Vec<u8>]) -> Vec<Update> {
        frames.iter().filter_map(|part| inbox.push(part).unwrap()).collect()
    }

    fn queued(state: &mut SharedStash) {
        let request = Request { nonce: 1, generation: 1, action: Action::Gold { tab: Tab::Shared(0), amount: 17 } };
        state.image.nonce = request.nonce;
        state.result = Some((request, true));
        state.checkpoint();
    }

    #[test]
    fn shared_stash_result_waits_for_the_matching_write_across_a_periodic_checkpoint() {
        let mut state = session();
        let mut inbox = Inbox::realm();
        let initial = state.output(false, Vec::new()).unwrap();
        assert!(matches!(updates(&mut inbox, &initial).as_slice(),
            [Update::Snapshot(Snapshot { generation: 1, final_save: false, character, .. })] if character.is_empty()));
        let older = state.image();
        queued(&mut state);
        let write = state.image();
        state.checkpoint();
        older.confirm();
        assert!(state.pending());
        assert!(state.output(false, Vec::new()).unwrap().is_empty());
        assert!(state.output(true, Vec::new()).is_err());
        write.confirm();
        let batch = state.output(false, Vec::new()).unwrap();
        assert!(matches!(updates(&mut inbox, &batch).as_slice(), [
            Update::Result { nonce: 1, generation: 1, accepted: true },
            Update::Snapshot(Snapshot { generation: 2, final_save: false, character, .. })
        ] if character.is_empty()));
        assert!(state.output(false, Vec::new()).unwrap().is_empty());
        let last = state.output(true, Vec::new()).unwrap();
        assert!(matches!(updates(&mut inbox, &last).as_slice(),
            [Update::Snapshot(Snapshot { generation: 3, final_save: true, .. })]));
        assert!(state.output(true, Vec::new()).is_err());
    }

    #[test]
    fn shared_stash_failed_write_cannot_be_confirmed_by_a_later_cleanup() {
        let mut state = session();
        state.output(false, Vec::new()).unwrap();
        queued(&mut state);
        let write = state.image();
        write.fail();
        state.image().confirm();
        assert!(state.output(false, Vec::new()).is_err());
        assert!(state.output(true, Vec::new()).is_err());
        assert_eq!(state.generation, 1);
    }
}
