//! Initial placement using a fixed logical graph and the currently installed collision slabs.
//!
//! Used by the prepared paired admission and its tests; the live world builds its rooms from
//! the generated act and never reaches the pending-list refusals here.

use std::{collections::HashMap, io};

use super::{
    invalid_data,
    room_graph::{LogicalRoom, OpenBorderVis, RoomId, VisSlotResult},
};
use crate::tile_collision::{
    SUBTILES_PER_TILE,
    initial_spawn::{InitialSpawnCollision, SpawnPlacement, SpawnRoom},
};

pub struct ArchiveRoomTopology<'a> {
    pub room: LogicalRoom,
    /// Resolver output for this room and world generation. A dormant logical room
    /// can be referenced by ID before its own list is computed.
    pub near: Option<&'a OpenBorderVis>,
}

#[derive(Clone, Copy, Debug)]
pub struct InstalledRoomSlab<'a> {
    pub id: RoomId,
    /// The installed grid's signed world-subtile origin and dimensions.
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub cells: &'a [u16],
}

#[derive(Debug)]
pub struct ActiveRoom<'a> {
    room: LogicalRoom,
    slab: InstalledRoomSlab<'a>,
    logical: &'a [RoomId],
    active: Vec<RoomId>,
}

impl ActiveRoom<'_> {
    fn spawn_room(&self) -> io::Result<SpawnRoom<'_, RoomId>> {
        SpawnRoom::new(
            self.room.id,
            self.slab.origin,
            self.slab.size,
            Some(self.slab.cells),
            &self.active,
        )
        .ok_or_else(|| invalid_data("invalid installed collision bounds or cell count"))
    }

    fn refresh(&mut self, installed: &HashMap<RoomId, usize>) {
        self.active.clear();
        self.active.extend(
            self.logical
                .iter()
                .copied()
                .filter(|id| installed.contains_key(id)),
        );
    }
}

#[derive(Debug)]
struct CatalogRoom<'a> {
    room: LogicalRoom,
    /// First installed logical order, retained across removal.
    installed_near: Option<&'a [RoomId]>,
}

#[derive(Debug)]
pub struct ArchiveRoomRuntime<'a> {
    catalog: HashMap<RoomId, CatalogRoom<'a>>,
    indices: HashMap<RoomId, usize>,
    rooms: Vec<ActiveRoom<'a>>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum RemoveRoomError {
    NotInstalled(RoomId),
    WouldLeaveActiveReference {
        retiring: RoomId,
        neighbor: RoomId,
        remaining: usize,
    },
}

impl<'a> ArchiveRoomRuntime<'a> {
    /// Replay the complete installation prefix, oldest first, for a graph
    /// whose logical lists were fixed at each room's first installation.
    /// Slabs and resolver outputs must come from the same world generation.
    pub fn project(
        topology: &[ArchiveRoomTopology<'a>],
        installed: &[InstalledRoomSlab<'a>],
    ) -> io::Result<Self> {
        let descriptors = index_topology(topology)?;
        let mut runtime = Self {
            catalog: topology
                .iter()
                .map(|descriptor| {
                    let room = descriptor.room;
                    (
                        room.id,
                        CatalogRoom {
                            room,
                            installed_near: None,
                        },
                    )
                })
                .collect(),
            indices: HashMap::with_capacity(installed.len()),
            rooms: Vec::with_capacity(installed.len()),
        };
        for &slab in installed {
            runtime.install_room(&descriptors, slab)?;
        }
        Ok(runtime)
    }

    /// Append one actual installation to the current view. Catalog order may
    /// vary and dormant neighborhoods may become resolved. Geometry, identities
    /// and previously installed logical lists belong to the same fixed graph.
    ///
    /// After removal the owner may supply the same logical room and its current slab.
    /// Matching numeric IDs and bounds cannot establish generation or slab ownership.
    pub fn install(
        &mut self,
        topology: &[ArchiveRoomTopology<'a>],
        slab: InstalledRoomSlab<'a>,
    ) -> io::Result<()> {
        let descriptors = index_topology(topology)?;
        if descriptors.len() != self.catalog.len() {
            return Err(invalid_data("logical room catalog identities changed"));
        }
        for descriptor in topology {
            let known = self
                .catalog
                .get(&descriptor.room.id)
                .ok_or_else(|| invalid_data("logical room catalog identities changed"))?;
            if descriptor.room != known.room {
                return Err(invalid_data("logical room geometry or flags changed"));
            }
            if let Some(previous) = known.installed_near
                && resolved_near(descriptor)? != previous
            {
                return Err(invalid_data("installed logical near list changed"));
            }
        }
        self.install_room(&descriptors, slab)
    }

    fn install_room(
        &mut self,
        descriptors: &HashMap<RoomId, &ArchiveRoomTopology<'a>>,
        slab: InstalledRoomSlab<'a>,
    ) -> io::Result<()> {
        let descriptor = descriptors
            .get(&slab.id)
            .ok_or_else(|| invalid_data("installed slab has no logical room"))?;
        let room = descriptor.room;
        let logical = resolved_near(descriptor)?;
        if logical.iter().any(|id| !self.catalog.contains_key(id)) {
            return Err(invalid_data("logical near list refers to an unknown room"));
        }
        let to_subtile = |tile: i32| tile.checked_mul(SUBTILES_PER_TILE as i32);
        if room.origin.map(to_subtile) != slab.origin.map(Some)
            || room.size.map(to_subtile) != slab.size.map(Some)
        {
            return Err(invalid_data(
                "installed slab does not match logical room bounds",
            ));
        }

        let mut new_room = ActiveRoom {
            room,
            slab,
            logical,
            active: Vec::new(),
        };
        new_room.spawn_room()?;
        if self.indices.contains_key(&room.id) {
            return Err(invalid_data("duplicate installed room identity"));
        }

        // Register the active room before rebuilding its neighborhood.
        self.catalog
            .get_mut(&room.id)
            .ok_or_else(|| invalid_data("installed slab has no logical room"))?
            .installed_near = Some(logical);
        self.indices.insert(room.id, self.rooms.len());
        new_room.refresh(&self.indices);
        // Only the new room's non-self neighbors refresh their own lists.
        // An earlier room with a one-way link to this room can stay stale.
        for id in &new_room.active {
            if *id != room.id {
                self.rooms[self.indices[id]].refresh(&self.indices);
            }
        }
        self.rooms.push(new_room);
        Ok(())
    }

    /// Retire an installed room and return its original borrowed slab descriptor.
    /// Leave the view intact if unlinking would strand an active reference.
    pub fn remove(&mut self, id: RoomId) -> Result<InstalledRoomSlab<'a>, RemoveRoomError> {
        let &index = self
            .indices
            .get(&id)
            .ok_or(RemoveRoomError::NotInstalled(id))?;

        // Each non-self visit can remove one incoming occurrence. An asymmetric
        // survivor can refer to this room even when the retiring list omits it.
        let mut visits = vec![0usize; self.rooms.len()];
        for neighbor in &self.rooms[index].active {
            if *neighbor != id {
                visits[self.indices[neighbor]] += 1;
            }
        }
        for (room, visits) in self.rooms.iter().zip(visits) {
            if room.room.id != id {
                let incoming = room.active.iter().filter(|&&other| other == id).count();
                if incoming > visits {
                    return Err(RemoveRoomError::WouldLeaveActiveReference {
                        retiring: id,
                        neighbor: room.room.id,
                        remaining: incoming - visits,
                    });
                }
            }
        }

        let retired = self.rooms.remove(index);
        self.indices.remove(&id);
        for (offset, room) in self.rooms[index..].iter().enumerate() {
            self.indices.insert(room.room.id, index + offset);
        }
        // Walk the stored prefix, including repeated visits.
        // A swap changes which entry the next visit (or placement) sees first.
        for neighbor in retired.active {
            if neighbor != id {
                let active = &mut self.rooms[self.indices[&neighbor]].active;
                if let Some(first) = active.iter().position(|&other| other == id) {
                    active.swap_remove(first);
                }
            }
        }
        Ok(retired.slab)
    }

    /// Full ordered logical room IDs (expected count) followed by the compact
    /// prefix of installed rooms (active count).
    pub fn neighbors(&self, id: RoomId) -> Option<(&[RoomId], &[RoomId])> {
        let room = &self.rooms[*self.indices.get(&id)?];
        Some((room.logical, &room.active))
    }

    /// The caller supplies the selected marker and its original logical room.
    pub fn place(
        &self,
        marker_room: RoomId,
        marker_tile: [i32; 2],
    ) -> io::Result<SpawnPlacement<RoomId>> {
        let index = self
            .indices
            .get(&marker_room)
            .ok_or_else(|| invalid_data("original marker room has no installed slab"))?;
        let room = self.rooms[*index].room;
        if !(0..2).all(|axis| {
            (room.origin[axis]..room.origin[axis] + room.size[axis]).contains(&marker_tile[axis])
        }) {
            return Err(invalid_data("marker tile is outside its original room"));
        }
        let rooms = self
            .rooms
            .iter()
            .map(ActiveRoom::spawn_room)
            .collect::<io::Result<Vec<_>>>()?;
        let collision = InitialSpawnCollision::new(&rooms)
            .ok_or_else(|| invalid_data("invalid installed room identities"))?;
        collision.select(marker_room, marker_tile).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "marker has no valid player placement",
            )
        })
    }
}

fn index_topology<'t, 'a>(
    topology: &'t [ArchiveRoomTopology<'a>],
) -> io::Result<HashMap<RoomId, &'t ArchiveRoomTopology<'a>>> {
    let mut catalog = HashMap::with_capacity(topology.len());
    for descriptor in topology {
        if catalog.insert(descriptor.room.id, descriptor).is_some() {
            return Err(invalid_data("duplicate logical room identity"));
        }
    }
    Ok(catalog)
}

fn resolved_near<'a>(descriptor: &ArchiveRoomTopology<'a>) -> io::Result<&'a [RoomId]> {
    let near = descriptor.near.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "installed room near list is pending",
        )
    })?;
    for (index, slot) in near.slots.iter().enumerate() {
        let flagged = descriptor.room.flags & (0x10 << index) != 0;
        match slot {
            VisSlotResult::Inactive if !flagged => {}
            VisSlotResult::ResolvedEmpty { .. } | VisSlotResult::ResolvedMatches { .. }
                if flagged => {}
            _ if flagged => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!(
                        "room {:?} Vis slot {index} is unresolved",
                        descriptor.room.id
                    ),
                ));
            }
            _ => return Err(invalid_data("Vis result conflicts with logical room flags")),
        }
    }
    Ok(&near.near_rooms)
}
