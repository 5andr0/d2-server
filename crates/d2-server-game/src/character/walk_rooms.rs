//! Accepted Walk in a prepared strip of independently installed collision rooms.
use super::ordinary_walk::{OrdinarySeat, WalkCollision, WalkObservation};
use super::peer_visibility::PeerSnapshot;
use super::*;
use crate::archive_admission;
use crate::preset_resources::{
    archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, VisSlotResult},
};
use crate::admission_readiness::ControlledPlayer;
use crate::room_population::{ActiveRoom, LoadedAct, populate_dirty_acts};
use crate::room_visibility::{
    Neighborhood, Observer, RoomView, VisibilityEffect, update_live_visibility,
};
use d2_gs::monsters::{ServerUnitId, UnitRef};
use std::sync::Mutex;

type Cell = [u16; 2];
fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

pub(super) fn player(id: NonZeroU32) -> UnitRef {
    UnitRef {
        unit_type: PLAYER_UNIT_TYPE,
        id: ServerUnitId(id.get()),
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WalkUpdateEvent {
    Visit {
        viewer: Peer,
        room: RoomIdentity,
        unit: UnitRef,
        mode_dirty: bool,
    },
    Link {
        viewer: Peer,
        room: RoomIdentity,
        unit: UnitRef,
        inserted: bool,
    },
    Swept,
}

pub(super) struct WalkRoom {
    key: RoomIdentity,
    id: RoomId,
    installed: Vec<RoomId>,
    near: Vec<RoomIdentity>,
    pub(super) residents: Vec<UnitRef>,
    pub(super) dirty: Vec<UnitRef>,
    pub(super) updates_locked: bool,
    pub(super) deletes: Vec<UnitRef>,
    pub(super) subscribers: Vec<Peer>,
}

impl WalkRoom {
    #[cfg(test)]
    pub(super) fn allied_count(&self) -> usize {
        self.residents
            .iter()
            .filter(|u| u.unit_type == PLAYER_UNIT_TYPE)
            .count()
    }

    fn link_update(&mut self, unit: UnitRef) -> bool {
        if self.updates_locked || self.dirty.contains(&unit) {
            return false;
        }
        self.dirty.insert(0, unit);
        true
    }
}

pub(super) struct Transfer {
    pub(super) viewer: Peer,
    pub(super) subject: Peer,
    pub(super) unit: UnitRef,
    pub(super) entered: bool,
    pub(super) position: Position,
    pub(super) mode: WalkObservation,
}

pub(super) struct WalkRooms {
    rooms: Vec<WalkRoom>,
    population: LoadedAct<u8, RoomId>,
    bindings: [Option<(Peer, UnitRef)>; 2],
    updates: Vec<UnitRef>,
    pub(super) transfers: Vec<Transfer>,
    // Optional bounded, nonblocking observation of one actual client pass loop.
    #[cfg(test)]
    pub(super) update_probe: Option<std::sync::mpsc::SyncSender<WalkUpdateEvent>>,
}

impl PairedCharacterAdmission {
    pub(crate) fn open_with_ordinary_walk_rooms(
        paths: [&Path; 2],
        game_hash: u32,
        game_token: u16,
        archives: &mut DataSource,
        act: PreparedActSpec,
        entries: [Cell; 2],
        slabs: Vec<(Cell, Vec<u16>)>,
    ) -> io::Result<([AuthorizedPeer; 2], Self)> {
        act.validate()?;
        let (authorized, mut app) = Self::open(paths, game_hash, game_token, archives)?;
        let town = |slot: &CharacterSlot| {
            app.validation
                .levels
                .starting_town(&slot.save.bytes, NORMAL_DIFFICULTY)
        };
        let towns = [town(&app.slots[0])?, town(&app.slots[1])?];
        if towns[0] != towns[1]
            || towns[0].act != 0
            || towns[0].level_id != 1
            || towns[0].waypoint.is_some()
        {
            return Err(invalid(
                "adjoining Walk rooms require the same empty Act I town without a waypoint",
            ));
        }
        let preset = towns[0]
            .preset
            .ok_or_else(|| invalid("missing town preset"))?;
        if !(2..=4).contains(&slabs.len())
            || slabs.iter().any(|(tile, cells)| {
                cells.len() != 1600
                    || tile
                        .iter()
                        .any(|&v| (u32::from(v) + 8) * 5 > i16::MAX as u32)
            })
            || slabs
                .windows(2)
                .any(|p| p[0].0[1] != p[1].0[1] || p[0].0[0] + 8 != p[1].0[0])
        {
            return Err(invalid(
                "expected two to four adjacent 8x8 tile rooms in west-to-east order with complete u16 slabs",
            ));
        }
        let level = towns[0].level_id;
        let logical: Vec<_> = slabs
            .iter()
            .map(|(tile, _)| LogicalRoom {
                id: RoomId {
                    level: i32::from(level),
                    room: usize::from(tile[0] / 8),
                },
                origin: tile.map(i32::from),
                size: [8, 8],
                flags: 0x800000,
            })
            .collect();
        let near: Vec<_> = logical
            .iter()
            .map(|room| OpenBorderVis {
                near_rooms: logical
                    .iter()
                    .filter(|r| r.origin[0].abs_diff(room.origin[0]) <= 8)
                    .map(|r| r.id)
                    .collect(),
                slots: std::array::from_fn(|_| VisSlotResult::Inactive),
            })
            .collect();
        let graph: Vec<_> = logical
            .iter()
            .zip(&near)
            .map(|(&room, near)| ArchiveRoomTopology {
                room,
                near: Some(near),
            })
            .collect();
        let installed: Vec<_> = logical
            .iter()
            .zip(&slabs)
            .map(|(r, (_, cells))| InstalledRoomSlab {
                id: r.id,
                origin: r.origin.map(|v| v * 5),
                size: [40, 40],
                cells,
            })
            .collect();
        let runtime = ArchiveRoomRuntime::project(&graph, &installed)?;
        let collision = PresetCollisionGrid::from_installed_strip(&slabs);
        let rects: Vec<_> = (0..slabs.len())
            .map(|i| [i * 8..(i + 1) * 8, 0..8])
            .collect();
        let topology = PreparedRoomTopology::new(&collision, level, Some(&rects))?;
        let keys: Vec<_> = slabs
            .iter()
            .map(|(tile, _)| RoomIdentity {
                area: level as u8,
                tile: *tile,
            })
            .collect();
        let rooms = logical
            .iter()
            .zip(&keys)
            .map(|(room, &key)| {
                let (declared, active) = runtime
                    .neighbors(room.id)
                    .ok_or_else(|| invalid("uninstalled Walk room"))?;
                let neighbors = active
                    .iter()
                    .map(|id| {
                        keys[logical
                            .iter()
                            .position(|r| r.id == *id)
                            .expect("installed room")]
                    })
                    .collect::<Vec<_>>();
                if declared != active
                    || !topology
                        .visible(key, None)
                        .is_some_and(|n| n.eq(neighbors.iter().copied()))
                {
                    return Err(invalid(
                        "installed Walk room adjacency disagrees with placement topology",
                    ));
                }
                Ok(WalkRoom {
                    key,
                    id: room.id,
                    installed: active.to_vec(),
                    near: neighbors,
                    residents: vec![],
                    dirty: vec![],
                    updates_locked: false,
                    deletes: vec![],
                    subscribers: vec![],
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let place = |entry: Cell| -> io::Result<[i64; 2]> {
            if entry.iter().any(|v| v % 5 != 3) {
                return Err(invalid("Walk owner entry must be a marker center"));
            }
            let key = topology
                .room_at(entry.map(i64::from))
                .ok_or_else(|| invalid("marker outside installed rooms"))?;
            let i = keys
                .iter()
                .position(|&k| k == key)
                .expect("installed marker");
            let placed = runtime.place(logical[i].id, entry.map(|x| i32::from(x) / 5))?;
            Ok(placed.subtile.map(i64::from))
        };
        let entries = [place(entries[0])?, place(entries[1])?];
        if entries[0] == entries[1] {
            return Err(invalid("Walk room owners require distinct placements"));
        }
        let prepared = Arc::new(PreparedRoom {
            level_id: level,
            preset,
            collision,
            topology,
            blocking_mask: 0,
            act: Some(act),
            single_room_neighborhood: false,
        });
        let floor = Arc::new(Mutex::new(WalkCollision::installed_strip(slabs)));
        let velocities =
            ordinary_walk::velocities(archives, app.slots.each_ref().map(|s| s.save.class_id))?;
        let seat = |i: usize| -> io::Result<PreparedOwnerRoom> {
            let mut r = PreparedOwnerRoom::new(Arc::clone(&prepared), entries[i], &towns[i], true)?;
            r.ordinary_walk = Some(OrdinarySeat::prepare(
                &app.slots[i],
                &app.validation,
                velocities[i],
                Arc::clone(&floor),
                i,
            )?);
            Ok(r)
        };
        app.owner_rooms = Some([seat(0)?, seat(1)?]);
        let population = LoadedAct {
            id: towns[0].act,
            dirty: true,
            rooms: logical
                .iter()
                .map(|r| ActiveRoom {
                    id: r.id,
                    initialized: false,
                    inactive_restore_processed: false,
                })
                .collect(),
        };
        app.walk_rooms = Some(WalkRooms {
            rooms,
            population,
            bindings: [None; 2],
            updates: vec![],
            transfers: vec![],
            #[cfg(test)]
            update_probe: None,
        });
        Ok((authorized, app))
    }
}

impl archive_admission::InstalledNeighborhoods for WalkRooms {
    fn neighbors(&self, id: RoomId) -> Option<(&[RoomId], &[RoomId])> {
        let r = self.rooms.iter().find(|r| r.id == id)?;
        Some((&r.installed, &r.installed))
    }
}

impl WalkRooms {
    pub(super) fn populate(&mut self) {
        if self.bindings.iter().any(Option::is_some) {
            populate_dirty_acts(std::slice::from_mut(&mut self.population), |_, _, _| {});
        }
    }

    pub(super) fn ready(
        &self,
        i: usize,
        peer: Peer,
        player_unit: &UnplacedPlayer,
        seat: &PreparedOwnerRoom,
    ) -> bool {
        let (Some((bound, unit)), Some(owner)) = (self.bindings[i], seat.placed_owner()) else {
            return false;
        };
        let room = self.room(owner.placement.room);
        if unit != player(owner.unit_id) || !room.residents.contains(&unit) {
            return false;
        }
        let expected = ControlledPlayer {
            owner: bound,
            unit_id: owner.unit_id,
        };
        archive_admission::owner_ready_for_load_complete(
            peer,
            expected,
            Some(room.id),
            self,
            &self.population,
            || {
                owner.belongs_to(player_unit).then_some(ControlledPlayer {
                    owner: player_unit.peer?,
                    unit_id: player_unit.unit_id,
                })
            },
        )
    }

    pub(super) fn reachable(&self, current: RoomIdentity, target: Option<RoomIdentity>) -> bool {
        target.is_some_and(|target| self.room(current).near.contains(&target))
    }

    pub(super) fn room(&self, key: RoomIdentity) -> &WalkRoom {
        self.rooms
            .iter()
            .find(|r| r.key == key)
            .expect("installed room")
    }
    pub(super) fn room_mut(&mut self, key: RoomIdentity) -> &mut WalkRoom {
        self.rooms
            .iter_mut()
            .find(|r| r.key == key)
            .expect("installed room")
    }
    pub(super) fn place(&mut self, i: usize, peer: Peer, unit: UnitRef, key: RoomIdentity) {
        self.bindings[i] = Some((peer, unit));
        self.room_mut(key).residents.insert(0, unit);
        for neighbor in self.room(key).near.clone() {
            self.room_mut(neighbor).subscribers.push(peer);
        }
    }
    pub(super) fn release(&mut self, i: usize, peer: Peer) {
        if let Some((owner, unit)) = self.bindings[i]
            && owner == peer
        {
            self.bindings[i] = None;
            self.updates.retain(|&u| u != unit);
            self.transfers
                .retain(|t| t.viewer != peer && t.subject != peer);
            for r in &mut self.rooms {
                r.subscribers.retain(|&p| p != peer);
                r.residents.retain(|&u| u != unit);
                r.dirty.retain(|&u| u != unit);
            }
        }
    }
    pub(super) fn mark_mode_dirty(&mut self, room: RoomIdentity, unit: UnitRef) {
        if self.room(room).residents.contains(&unit) {
            self.room_mut(room).link_update(unit);
            if !self.updates.contains(&unit) {
                self.updates.push(unit);
            }
        }
    }
    pub(super) fn transfer(
        &mut self,
        peer: Peer,
        unit: UnitRef,
        old: RoomIdentity,
        new: RoomIdentity,
        position: Position,
        mode: WalkObservation,
    ) {
        let prior = self.room(old).subscribers.clone();
        let next = self.room(new).subscribers.clone();
        let r = self.room_mut(old);
        r.residents.retain(|&u| u != unit);
        r.dirty.retain(|&u| u != unit);
        let r = self.room_mut(new);
        r.residents.insert(0, unit);
        r.link_update(unit);
        for (audience, other, entered) in [(&prior, &next, false), (&next, &prior, true)] {
            for &viewer in audience {
                if viewer != peer && !other.contains(&viewer) {
                    self.transfers.push(Transfer {
                        viewer,
                        subject: peer,
                        unit,
                        entered,
                        position,
                        mode,
                    });
                }
            }
        }
    }
    fn views(&self, key: RoomIdentity) -> Vec<RoomView<'_, RoomIdentity, UnitRef>> {
        self.room(key)
            .near
            .iter()
            .map(|&id| {
                let r = self.room(id);
                RoomView {
                    room: id,
                    deletes: &r.deletes,
                    dirty: &r.dirty,
                    residents: &r.residents,
                }
            })
            .collect()
    }
}

struct ClientPass<'a> {
    viewer: PeerSnapshot<'a>,
    other: Option<PeerSnapshot<'a>>,
    known: Option<(Peer, NonZeroU32)>,
    other_mode: Option<WalkObservation>,
    party: &'a party::Party,
    replies: &'a mut Vec<RoomReply>,
}

impl ClientPass<'_> {
    fn send(&mut self, message: ServerMessage) {
        self.replies.push(RoomReply {
            reply: PeerReply {
                to: self.viewer.peer.connection,
                message,
            },
            edge: None,
            // This pass writes its own per-client order.
            previous_room_update: false,
        });
    }
    fn delete(&mut self, u: UnitRef) {
        self.send(ServerMessage::RemoveUnit(s2c::RemoveUnit {
            unit_type: u.unit_type,
            unit_id: u.id.0,
        }));
    }
    fn remove(&mut self, u: UnitRef) {
        if u.unit_type != PLAYER_UNIT_TYPE {
            self.delete(u);
        } else if self.known.is_some_and(|(_, id)| player(id) == u) {
            self.delete(u);
            self.known = None;
        }
    }
    fn init(&mut self, u: UnitRef, sample: Option<(Position, WalkObservation)>) {
        let Some(mut other) = self.other.filter(|s| player(s.unit_id) == u) else {
            return;
        };
        if self.known == Some((other.peer, other.unit_id)) {
            return;
        }
        if let Some((_, id)) = self.known {
            self.remove(player(id));
        }
        let (position, mode) = sample.unwrap_or((
            other.position,
            self.other_mode.expect("qualified Walk owner"),
        ));
        other.position = position;
        for message in other.assignment_messages(self.viewer, self.party) {
            self.send(message);
        }
        if let Some(message) = mode.message(u.id.0, position) {
            self.send(message);
        }
        self.known = Some((other.peer, other.unit_id));
    }
    fn dispatch_dirty(&mut self, u: UnitRef, mode_dirty: bool) {
        if mode_dirty
            && let Some(other) = self.other
            && self.known == Some((other.peer, other.unit_id))
            && player(other.unit_id) == u
            && let Some(message) = self
                .other_mode
                .and_then(|m| m.message(u.id.0, other.position))
        {
            self.send(message);
        }
    }
}

impl WalkRooms {
    fn controlled_update_room(
        &mut self,
        index: usize,
        viewer: PeerSnapshot<'_>,
        seat: &PreparedOwnerRoom,
    ) -> Option<&mut WalkRoom> {
        let owner = seat.placed_owner()?;
        let unit = player(owner.unit_id);
        if owner.peer != Some(viewer.peer)
            || owner.unit_id != viewer.unit_id
            || self.bindings[index] != Some((viewer.peer, unit))
        {
            return None;
        }
        self.rooms.iter_mut().find(|room| {
            room.key == owner.placement.room && room.residents.contains(&unit)
        })
    }

    pub(super) fn observe(
        &mut self,
        slots: [Option<PeerSnapshot<'_>>; 2],
        old: [Option<RoomIdentity>; 2],
        new: [Option<RoomIdentity>; 2],
        modes: [Option<WalkObservation>; 2],
        previous: [Option<(Peer, NonZeroU32)>; 2],
        party: &party::Party,
        seats: &mut [PreparedOwnerRoom; 2],
    ) -> Vec<RoomReply> {
        use VisibilityEffect::*;
        #[cfg(test)]
        let probe = self.update_probe.take();
        let transfers = std::mem::take(&mut self.transfers);
        let mut replies = Vec::new();
        for i in 0..2 {
            let (Some(viewer), Some(before), Some(after)) = (slots[i], old[i], new[i]) else {
                continue;
            };
            let mut pass = ClientPass {
                viewer,
                other: slots[1 - i],
                known: previous[i],
                other_mode: modes[1 - i],
                party,
                replies: &mut replies,
            };
            // Unit-room transfer compares actual subscriber lists during the timer.
            // Those records precede this recipient's entire live client pass.
            for transfer in transfers.iter().filter(|t| t.viewer == viewer.peer) {
                if transfer.entered {
                    if pass.other.is_some_and(|s| s.peer == transfer.subject) {
                        pass.init(transfer.unit, Some((transfer.position, transfer.mode)));
                    }
                } else {
                    pass.remove(transfer.unit);
                }
            }
            let mut effects = Vec::new();
            update_live_visibility(
                Observer {
                    peer: viewer.peer,
                    controlled: player(viewer.unit_id),
                    controlled_id: player(viewer.unit_id),
                    act_has_first_level: true,
                },
                Neighborhood {
                    center: before,
                    adjacent: &self.views(before),
                },
                Neighborhood {
                    center: after,
                    adjacent: &self.views(after),
                },
                |_, effect| effects.push(effect),
            );
            for effect in effects {
                match effect {
                    PreviousDelete(_, u) => pass.delete(u),
                    DispatchDirty(_room, unit) => {
                        let mode_dirty = self.updates.contains(&unit);
                        pass.dispatch_dirty(unit, mode_dirty);
                        #[cfg(test)]
                        if let Some(probe) = &probe {
                            let _ = probe.try_send(WalkUpdateEvent::Visit {
                                viewer: viewer.peer,
                                room: _room,
                                unit,
                                mode_dirty,
                            });
                        }
                    }
                    Reveal(room) => pass.send(room.reveal()),
                    AddClient(room) => self.room_mut(room).subscribers.push(viewer.peer),
                    InitResident(_, u) => pass.init(u, None),
                    RemoveResident(_, u) => pass.remove(u),
                    RemoveClient(room) => self
                        .room_mut(room)
                        .subscribers
                        .retain(|&p| p != viewer.peer),
                    Hide(room) => pass.send(room.hide()),
                    // No status mutation or hidden former center on this direct adjoining edge.
                    SetClientRoom(center) => {
                        seats[i].occupant.as_mut().expect("observed owner").revealed_center = center;
                    }
                    AfterPreviousUpdates => {}
                    UpdateControlledPosition(_) => unreachable!("previous center is adjacent"),
                }
            }
            // Initial publication, disconnect, or replacement of a ready peer.
            let visible = pass
                .other
                .filter(|_| new[1 - i].is_some_and(|room| self.room(after).near.contains(&room)));
            if pass.known != visible.map(|s| (s.peer, s.unit_id)) {
                if let Some((_, id)) = pass.known {
                    pass.remove(player(id));
                }
                if let Some(s) = visible {
                    pass.init(player(s.unit_id), None);
                }
            }

            // Resolve the controlled unit again at the end of each client update. The next
            // recipient sees a quiet link before the act sweep.
            if let Some(room) = self.controlled_update_room(i, viewer, &seats[i]) {
                let unit = player(viewer.unit_id);
                let _inserted = room.link_update(unit);
                #[cfg(test)]
                if let Some(probe) = &probe {
                    let _ = probe.try_send(WalkUpdateEvent::Link {
                        viewer: viewer.peer,
                        room: room.key,
                        unit,
                        inserted: _inserted,
                    });
                }
            }
        }
        // Clear unit flags and room lists after the final recipient.
        self.updates.clear();
        for r in &mut self.rooms {
            r.dirty.clear();
            r.deletes.clear();
        }
        #[cfg(test)]
        if let Some(probe) = &probe {
            let _ = probe.try_send(WalkUpdateEvent::Swept);
        }
        replies
    }
}
