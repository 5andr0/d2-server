use std::{
    io,
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

use d2_save::item_save::{ItemInventoryFootprint, SavedCompactPlacement};
use d2_gs::d2gs_messages::{ServerMessage, s2c};

use crate::data_source::DataKind;
use super::{
    CharacterSlot, CharacterSnapshot, CharacterValidation, DepartureCause, InventorySnapshotAppend,
    InventorySnapshotEdits, LOCAL_SAVE_LIMIT, NORMAL_DIFFICULTY, Peer, PeerInput,
    PreparedOwnerRoom, RoomIdentity, character_slot_index, hotkeys,
    inventory::OwnerInventory,
    loot::AuthoredLoot,
    persistence::{self, prepare_inventory_draft},
    room_egress::{RoomEdge, RoomEgress},
    room_in_view,
    save_file,
    shared_frame::SharedFrame,
};

/// One authored item shared by the prepared game's current ready connections.
pub(super) struct PairedGroundItem {
    room: RoomIdentity,
    state: AuthoredLoot,
    footprint: ItemInventoryFootprint,
    published: [Option<Peer>; 2],
    snapshot: Option<PickupSnapshot>,
    clock: SharedFrame,
    pending: Option<(u64, Vec<PeerInput>)>,
}

struct PickupSnapshot {
    output: CharacterSnapshot,
    // The slot and its owner inventory are released before the retirement callback.
    acquisition: Option<PickupAcquisition>,
}

struct PickupAcquisition {
    owner: Peer,
    append: InventorySnapshotAppend,
    reply: s2c::ItemWorld,
    notify: Option<Sender<()>>,
    written: Receiver<()>,
}

impl PickupAcquisition {
    fn new(owner: Peer, append: InventorySnapshotAppend, reply: s2c::ItemWorld) -> Self {
        let (notify, written) = mpsc::channel();
        Self {
            owner,
            append,
            reply,
            notify: Some(notify),
            written,
        }
    }

    fn receipt_for(&mut self, peer: Peer, messages: &[ServerMessage]) -> Option<Sender<()>> {
        if self.owner == peer
            && messages.iter().any(
                |message| matches!(message, ServerMessage::ItemWorld(packet) if packet == &self.reply),
            )
        {
            return self.notify.take();
        }
        None
    }

    fn can_publish(&self, cause: DepartureCause) -> bool {
        cause == DepartureCause::Graceful && self.written.try_recv().is_ok()
    }
}

impl PairedGroundItem {
    pub(super) fn new(
        room: RoomIdentity,
        state: AuthoredLoot,
        footprint: ItemInventoryFootprint,
    ) -> Self {
        Self {
            room,
            state,
            footprint,
            published: [None; 2],
            snapshot: None,
            clock: SharedFrame::default(),
            pending: None,
        }
    }

    pub(super) fn item_id(&self) -> u32 {
        self.state.item_id()
    }

    pub(super) fn configure_snapshot(&mut self, output: &Path, kind: DataKind, inputs: [&Path; 2]) -> io::Result<()> {
        if self.snapshot.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "paired pickup snapshot must be configured once",
            ));
        }
        self.snapshot = Some(PickupSnapshot {
            output: CharacterSnapshot::open_paired(output, kind, inputs)?,
            acquisition: None,
        });
        Ok(())
    }

    pub(super) fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<Sender<()>> {
        self.snapshot
            .as_mut()?
            .acquisition
            .as_mut()?
            .receipt_for(peer, messages)
    }

    pub(super) fn begin_frame(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<()> {
        self.pending = self.clock.observe(frame)?.map(|now| {
            let pickups = inputs
                .iter()
                .filter(|input| self.state.matches_pickup(&input.message))
                .map(|input| PeerInput {
                    peer: input.peer,
                    message: input.message.clone(),
                    frame: input.frame.clone(),
                    load_complete_written: input.load_complete_written,
                })
                .collect();
            (now, pickups)
        });
        Ok(())
    }

    pub(super) fn retire(
        &mut self,
        peer: Peer,
        cause: DepartureCause,
        slots: &[CharacterSlot; 2],
        validation: &Arc<CharacterValidation>,
    ) -> io::Result<()> {
        for entry in &mut self.published {
            if *entry == Some(peer) {
                *entry = None;
            }
        }
        let Some(snapshot) = &mut self.snapshot else {
            return Ok(());
        };
        let Some(acquisition) = snapshot
            .acquisition
            .take_if(|acquisition| acquisition.owner == peer)
        else {
            return Ok(());
        };
        // The fixed host has joined the terminal writer. A missing receipt is final.
        if acquisition.can_publish(cause) {
            let seat = character_slot_index(peer.identity)?;
            let baseline = &slots[seat].save.bytes;
            let bindings = hotkeys::Hotkeys::read(baseline)?;
            // The paired host runs one local Normal game.
            snapshot
                .output
                .set_native_writer(persistence::NativeSaveWriter::new(
                    Arc::clone(validation),
                    save_file::GameSaveFacts {
                        expansion: slots[seat].save.is_expansion(),
                        ladder: false,
                        difficulty: NORMAL_DIFFICULTY,
                        init_seed: None,
                        new_character: false,
                        active_states: Default::default(),
                    },
                ));
            snapshot.output.write_with_inventory(
                baseline,
                &bindings,
                &validation.stat_schema,
                &validation.item_tables,
                InventorySnapshotEdits {
                    moves: &[],
                    append: Some(acquisition.append),
                    stat: None,
                },
                LOCAL_SAVE_LIMIT,
            )?;
        }
        Ok(())
    }

    pub(super) fn observe(
        &mut self,
        frame: u32,
        defeated: bool,
        ready: [Option<Peer>; 2],
        rooms: &mut [PreparedOwnerRoom; 2],
        slots: &[CharacterSlot; 2],
        validation: &CharacterValidation,
        egress: &mut [Option<RoomEgress>; 2],
    ) {
        let Some((now, pickups)) = self.pending.take().filter(|(now, _)| *now as u32 == frame)
        else {
            return;
        };
        let viewers = std::array::from_fn(|seat| {
            let peer = ready[seat]?;
            let room = &rooms[seat];
            room_in_view(&room.prepared.topology, room.active_room?, self.room).then_some(peer)
        });
        let dropped = defeated && self.state.publish_committed_defeat(now).is_some();
        let claimed = self
            .state
            .grounded_before(now)
            .then(|| self.claim(pickups, viewers, rooms, slots, validation))
            .flatten();
        // Preserve the scalar ordering: eligible inputs settle on the due frame,
        // then the timer rejects further pickups and withdraws on the next frame.
        let expired = self.state.finish_frame(now).is_some();
        for (seat, peer) in ready.into_iter().enumerate() {
            let previous = self.published[seat].take();
            let Some((peer, recipient)) = peer.zip(egress[seat].as_mut()) else {
                continue;
            };
            let visible = viewers[seat] == Some(peer);
            if previous == Some(peer) {
                if let Some((_, packet)) = claimed.as_ref().filter(|(winner, _)| *winner == peer) {
                    recipient.push(None, ServerMessage::ItemWorld(packet.clone()));
                } else if expired {
                    recipient.push_previous_room_delete(self.state.removal());
                } else if !visible || !self.state.retains_ground_publication() {
                    recipient.push(
                        (!visible).then_some(RoomEdge::Exit(self.room)),
                        ServerMessage::RemoveUnit(self.state.removal()),
                    );
                } else {
                    self.published[seat] = Some(peer);
                }
            } else if visible && let Some(message) = self.state.ground_publication() {
                let edge = (!dropped).then_some(RoomEdge::Enter(self.room));
                recipient.push(edge, message);
                self.published[seat] = Some(peer);
            }
        }
    }

    fn claim(
        &mut self,
        pickups: Vec<PeerInput>,
        viewers: [Option<Peer>; 2],
        rooms: &mut [PreparedOwnerRoom; 2],
        slots: &[CharacterSlot; 2],
        validation: &CharacterValidation,
    ) -> Option<(Peer, s2c::ItemWorld)> {
        for PeerInput { peer, message, .. } in pickups {
            let Ok(seat) = character_slot_index(peer.identity) else {
                continue;
            };
            if viewers[seat] != Some(peer) || self.published[seat] != Some(peer) {
                continue;
            }
            let owner = rooms[seat]
                .occupant
                .as_mut()
                .expect("ready room has an owner");
            // Admission retains validated roots even when no bag can be replayed.
            let Some(saved) = &owner.saved_items else {
                continue;
            };
            let mut unprojected = None;
            let inventory = owner.inventory.as_mut().unwrap_or_else(|| {
                unprojected.insert(OwnerInventory::with_unprojected_roots(saved))
            });
            let tables = &validation.item_tables;
            if inventory.has_cursor() {
                continue;
            }
            let slot = &slots[seat];
            let baseline = &slot.save.bytes;
            let save_pickup = self.snapshot.is_some();
            if let Some((append, packet)) =
                self.state
                    .try_pickup(&message, owner.placement.position, |append, _| {
                        let fits = match append.placement {
                            SavedCompactPlacement::Bag { x, y } => {
                                slot.backpack_grid.is_some_and(|grid| {
                                    inventory.authored_pickup_fits_grid(
                                        saved,
                                        tables,
                                        [x, y],
                                        self.footprint,
                                        grid,
                                    )
                                })
                            }
                            SavedCompactPlacement::Cursor { .. } => {
                                tables.item_component(append.item.code).is_some()
                            }
                        };
                        fits && (!save_pickup
                            || hotkeys::read_image(baseline).is_ok_and(|bindings| {
                                prepare_inventory_draft(
                                    baseline,
                                    bindings,
                                    &validation.stat_schema,
                                    tables,
                                    &[],
                                    Some(append),
                                    LOCAL_SAVE_LIMIT,
                                )
                                .is_ok()
                            }))
                    })
            {
                inventory.attach_pickup(append, &packet, self.footprint);
                if let Some(inventory) = unprojected {
                    owner.inventory = Some(inventory);
                }
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.acquisition =
                        Some(PickupAcquisition::new(peer, append, packet.clone()));
                }
                return Some((peer, packet));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use d2_save::item_save::StoredCompactItem;
    use crate::multi_peer::{ConnectionId, PeerIdentity};

    use super::*;

    #[test]
    fn pickup_snapshot_requires_a_completed_exact_owner_reply() {
        let owner = Peer {
            identity: PeerIdentity(1),
            connection: ConnectionId(41),
        };
        let rejoined = Peer {
            connection: ConnectionId(43),
            ..owner
        };
        let sibling = Peer {
            identity: PeerIdentity(2),
            connection: ConnectionId(42),
        };
        let reply = s2c::ItemWorld {
            action: 4,
            component: 16,
            item_id: 37,
            bits: vec![
                0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x24, 0x82, 0x17, 0xa7, 0x07, 0x02,
            ],
        };
        let other_reply = s2c::ItemWorld {
            action: 0,
            ..reply.clone()
        };
        let wrong = [ServerMessage::ItemWorld(other_reply)];
        let batch = [ServerMessage::ItemWorld(reply.clone())];
        let acquire = || {
            PickupAcquisition::new(
                owner,
                InventorySnapshotAppend {
                    item: StoredCompactItem {
                        code: *b"xqz ",
                        format: 101,
                        x: 2,
                        y: 1,
                    },
                    placement: SavedCompactPlacement::Bag { x: 2, y: 1 },
                },
                reply.clone(),
            )
        };
        let mut skipped = acquire();
        assert!(skipped.receipt_for(rejoined, &batch).is_none());
        assert!(skipped.receipt_for(sibling, &batch).is_none());
        assert!(skipped.receipt_for(owner, &wrong).is_none());
        assert!(!skipped.can_publish(DepartureCause::Graceful));

        let mut dropped = acquire();
        let receipt = dropped.receipt_for(owner, &batch).unwrap();
        assert!(!dropped.can_publish(DepartureCause::Graceful));
        drop(receipt);
        assert!(!dropped.can_publish(DepartureCause::Graceful));

        let mut completed = acquire();
        let receipt = completed.receipt_for(owner, &batch).unwrap();
        assert!(completed.receipt_for(owner, &batch).is_none());
        receipt.send(()).unwrap();
        assert!(!completed.can_publish(DepartureCause::Other));
        assert!(completed.can_publish(DepartureCause::Graceful));
        assert!(!completed.can_publish(DepartureCause::Graceful));
    }
}
