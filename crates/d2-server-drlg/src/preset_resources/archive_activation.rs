//! Cold room activation after collision has selected the player's room.
//!
//! Used by its tests only; the live world activates its rooms through the generated act.

use std::{collections::HashMap, io};

use super::{
    archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
    invalid_data,
    room_graph::{OpenBorderVis, RoomId, VisSlotResult},
};
use crate::tile_collision::initial_spawn::SpawnPlacement;

/// Caller-owned logical room state. Mutable flags stay separate from the
/// collision installer's fixed catalog snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActivationState {
    pub status: u8,
    pub refs: [u16; 4],
    pub preset_type: i32,
    /// Tile data is ready (room flag 0x01000000).
    pub tile_data: bool,
    /// Monster presets are ready (room flag 0x02000000).
    pub monster_presets: bool,
    /// Initialization flag 0x00100000 is independent of collision slab membership.
    pub initialized: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActivationStep {
    NeedNear(RoomId),
    PrepareTiles(RoomId),
    PreparePresets(RoomId),
    Realize(RoomId),
    /// Move the completed entry to the end of the destination list only when
    /// status changes. Equal status preserves its position even if the handler
    /// performed other work.
    Visit {
        room: RoomId,
        depth: u8,
        dispatched: bool,
        before: u8,
        after: u8,
    },
    Complete,
}

/// Result of the caller's priority-1 grid/tile initialization and allocation
/// gate. EmptyTiles means both wall and floor counts were zero. Otherwise the
/// caller performed the room-seed draw and supplies the actual allocated slab.
#[derive(Clone, Copy, Debug)]
pub enum Realization<'a> {
    EmptyTiles,
    Allocated(InstalledRoomSlab<'a>),
}

struct Frame<'a> {
    room: RoomId,
    depth: u8,
    /// None until this occurrence enters its own ordered list.
    remaining: Option<&'a [RoomId]>,
}

/// Keep this cursor through pending inputs or errors. A completed prefix is
/// already reflected in the borrowed runtime and states. Creating another
/// walk starts another activation and acquires another set of references.
#[must_use]
pub struct ActivationWalk<'w, 'a> {
    runtime: &'w mut ArchiveRoomRuntime<'a>,
    states: &'w mut HashMap<RoomId, ActivationState>,
    topology: Vec<ArchiveRoomTopology<'a>>,
    indices: HashMap<RoomId, usize>,
    frames: Vec<Frame<'a>>,
    pending: Option<ActivationStep>,
}

impl<'w, 'a> ActivationWalk<'w, 'a> {
    /// Supply the placement returned by this runtime and its same-generation
    /// catalog, including resolver outputs needed by earlier installations.
    /// Numeric IDs alone cannot establish that both belong to the same generation.
    pub fn new(
        runtime: &'w mut ArchiveRoomRuntime<'a>,
        placement: SpawnPlacement<RoomId>,
        topology: &[ArchiveRoomTopology<'a>],
        states: &'w mut HashMap<RoomId, ActivationState>,
    ) -> io::Result<Self> {
        let mut indices = HashMap::with_capacity(topology.len());
        for (index, descriptor) in topology.iter().enumerate() {
            let id = descriptor.room.id;
            if indices.insert(id, index).is_some() || !states.contains_key(&id) {
                return Err(invalid_data("duplicate activation room or missing state"));
            }
        }
        if states.len() != indices.len() {
            return Err(invalid_data("activation state outside the room catalog"));
        }
        if !indices.contains_key(&placement.room) || runtime.neighbors(placement.room).is_none() {
            return Err(invalid_data(
                "collision owner is absent from the catalog or runtime",
            ));
        }
        Ok(Self {
            runtime,
            states,
            topology: topology
                .iter()
                .map(|d| ArchiveRoomTopology {
                    room: d.room,
                    near: d.near,
                })
                .collect(),
            indices,
            frames: vec![Frame {
                room: placement.room,
                depth: 0,
                remaining: None,
            }],
            pending: None,
        })
    }

    /// Each call returns one committed visit or an outstanding input request.
    /// Polling an outstanding request performs no work. Keep its result until
    /// acknowledgment succeeds, including the slab if installation is rejected.
    pub fn step(&mut self) -> io::Result<ActivationStep> {
        if let Some(request) = self.pending {
            return Ok(request);
        }
        while let Some(frame) = self.frames.last_mut() {
            let room = frame.room;
            let depth = frame.depth;
            if depth < 3 {
                if frame.remaining.is_none() {
                    let descriptor = &self.topology[self.indices[&room]];
                    let Some(near) = effective_near(descriptor)? else {
                        return Ok(self.request(ActivationStep::NeedNear(room)));
                    };
                    check_links(self.runtime, &self.indices, room, near)?;
                    frame.remaining = Some(near);
                }
                if let Some((child, rest)) = frame.remaining.and_then(|list| list.split_first()) {
                    frame.remaining = Some(rest);
                    self.frames.push(Frame {
                        room: *child,
                        depth: depth + 1,
                        remaining: None,
                    });
                    continue;
                }
            }

            let state = self
                .states
                .get_mut(&room)
                .expect("catalog and states agree");
            let slot = usize::from(depth);
            let before = state.status;
            let dispatched = before >= depth && state.refs[..=slot].iter().all(|&count| count == 0);
            if dispatched {
                match depth {
                    3 if !state.tile_data => {
                        return Ok(self.request(ActivationStep::PrepareTiles(room)));
                    }
                    3 if state.preset_type == 2 && !state.monster_presets => {
                        return Ok(self.request(ActivationStep::PreparePresets(room)));
                    }
                    1 if !state.initialized && self.runtime.neighbors(room).is_none() => {
                        return Ok(self.request(ActivationStep::Realize(room)));
                    }
                    _ => {}
                }
                // Check both flags before demotion. Dispatch already ruled out
                // the activation case where `refs[1] != 0`.
                let prepared = state.tile_data && (state.preset_type != 2 || state.monster_presets);
                if before > depth && (depth != 2 || prepared) {
                    state.status = depth;
                }
            }
            state.refs[slot] = state.refs[slot].wrapping_add(1);
            let after = state.status;
            self.frames.pop();
            return Ok(ActivationStep::Visit {
                room,
                depth,
                dispatched,
                before,
                after,
            });
        }
        Ok(ActivationStep::Complete)
    }

    fn request(&mut self, step: ActivationStep) -> ActivationStep {
        self.pending = Some(step);
        step
    }

    /// Fill a pending catalog entry with its effective ordered list. An already
    /// resolved list is fixed for this walk. This can also provide an earlier
    /// installation's list if the installer requires it when checking history.
    pub fn supply_near(&mut self, id: RoomId, near: &'a OpenBorderVis) -> io::Result<()> {
        let index = *self
            .indices
            .get(&id)
            .ok_or_else(|| invalid_data("unknown activation room"))?;
        let descriptor = &self.topology[index];
        let replacement = ArchiveRoomTopology {
            room: descriptor.room,
            near: Some(near),
        };
        let list = effective_near(&replacement)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "activation near list is still unresolved",
            )
        })?;
        check_links(self.runtime, &self.indices, id, list)?;
        if let Some(previous) = effective_near(descriptor)?
            && previous != list
        {
            return Err(invalid_data("resolved activation near list changed"));
        }
        self.topology[index] = replacement;
        if self.pending == Some(ActivationStep::NeedNear(id)) {
            self.pending = None;
        }
        Ok(())
    }

    /// Acknowledge one preparation step. Tile preparation commits independently
    /// before a type-2 room can request its monster presets.
    pub fn prepared(&mut self, step: ActivationStep) -> io::Result<()> {
        if self.pending != Some(step) {
            return Err(invalid_data(
                "preparation does not match the outstanding request",
            ));
        }
        match step {
            ActivationStep::PrepareTiles(room) => {
                self.states.get_mut(&room).unwrap().tile_data = true
            }
            ActivationStep::PreparePresets(room) => {
                self.states.get_mut(&room).unwrap().monster_presets = true
            }
            _ => return Err(invalid_data("expected a tile or preset preparation")),
        }
        self.pending = None;
        Ok(())
    }

    /// Both outcomes complete initialization. The producer owns grid and tile
    /// generation, RNG, the batch/generation counters and the server countdown
    /// reset to 7. A failed submission retries the staged result on this cursor.
    pub fn realized(&mut self, room: RoomId, outcome: Realization<'a>) -> io::Result<()> {
        if self.pending != Some(ActivationStep::Realize(room)) {
            return Err(invalid_data(
                "realization does not match the outstanding request",
            ));
        }
        if let Realization::Allocated(slab) = outcome {
            if slab.id != room {
                return Err(invalid_data(
                    "realized collision slab belongs to a different room",
                ));
            }
            self.runtime.install(&self.topology, slab)?;
        }
        self.states.get_mut(&room).unwrap().initialized = true;
        self.pending = None;
        Ok(())
    }
}

/// The installer's fixed-catalog contract admits completed flagged slots only.
/// A pending list on a depth-3 leaf is immaterial until another path enters it.
fn effective_near<'a>(descriptor: &ArchiveRoomTopology<'a>) -> io::Result<Option<&'a [RoomId]>> {
    let Some(near) = descriptor.near else {
        return Ok(None);
    };
    for (index, slot) in near.slots.iter().enumerate() {
        let flagged = descriptor.room.flags & (0x10 << index) != 0;
        match slot {
            VisSlotResult::Inactive if !flagged => {}
            VisSlotResult::ResolvedEmpty { .. } | VisSlotResult::ResolvedMatches { .. }
                if flagged => {}
            _ if flagged => return Ok(None),
            _ => {
                return Err(invalid_data(
                    "Vis result conflicts with activation room flags",
                ));
            }
        }
    }
    Ok(Some(&near.near_rooms))
}

fn check_links(
    runtime: &ArchiveRoomRuntime<'_>,
    indices: &HashMap<RoomId, usize>,
    room: RoomId,
    near: &[RoomId],
) -> io::Result<()> {
    if near.iter().any(|id| !indices.contains_key(id)) {
        return Err(invalid_data(
            "activation near list refers to an unknown room",
        ));
    }
    if runtime
        .neighbors(room)
        .is_some_and(|(installed, _)| installed != near)
    {
        return Err(invalid_data(
            "activation near list differs from the installed room",
        ));
    }
    Ok(())
}
