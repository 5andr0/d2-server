//! One preplaced, empty, original weighted-floor generation shared by both seats.
//! Only the complete padded preset accepted by the seeded loader is eligible.
use std::{ops::Range, sync::OnceLock};

use super::{
    Arc, AuthoredPresetStartSeed, DataSource, Peer, PlacedOwner, PreparedOwnerRoom,
    PreparedPresetVariant, PreparedRoom, PreparedRoomSpec, PreparedRoomTopology,
    PresetCollisionGrid, RoomIdentity, StartingTown, UnplacedPlayer, ValidatedLevelPreset, io,
};
use crate::archive_admission;
use crate::{
    ds1_header::Ds1Plane,
    preset_resources::{
        archive_runtime::{ArchiveRoomRuntime, ArchiveRoomTopology, InstalledRoomSlab},
        load_seeded_collision_inputs,
        room_graph::{LogicalRoom, OpenBorderVis, RoomId, VisSlotResult},
        table_records,
    },
    tile_collision::{SUBTILES_PER_TILE, compose_weighted_tile_collision},
};
use crate::{
    admission_readiness::ControlledPlayer,
    room_population::{ActiveRoom, LoadedAct, populate_dirty_acts},
};

const DS1: &str = r"DATA\GLOBAL\TILES\generated\weighted-floor.ds1";
const DEFS: &str = r"data\global\excel\leveldefs.bin";

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

// Capture only the immutable adjacency needed after placement. The placement
// runtime borrows the generated collision cells during construction.
struct FloorNeighborhood {
    room: LogicalRoom,
    logical: Box<[RoomId]>,
    active: Box<[RoomId]>,
}

impl archive_admission::InstalledNeighborhoods for FloorNeighborhood {
    fn neighbors(&self, room: RoomId) -> Option<(&[RoomId], &[RoomId])> {
        (room == self.room.id).then_some((&self.logical, &self.active))
    }
}

struct GeneratedFloor {
    prepared: Arc<PreparedRoom>,
    act: u8,
    packet_room: RoomIdentity,
    neighborhood: FloorNeighborhood,
    populated: OnceLock<LoadedAct<u8, RoomId>>,
}

pub(super) struct GeneratedSeat {
    world: Arc<GeneratedFloor>,
    binding: Option<(ControlledPlayer, u8, RoomId)>,
}

fn read_collision(
    archives: &mut DataSource,
    expansion: bool,
    preset: ValidatedLevelPreset,
    seed: AuthoredPresetStartSeed,
    crop: [Range<usize>; 2],
    origin: [i32; 2],
) -> io::Result<(PresetCollisionGrid, [usize; 2])> {
    // This profile is a preplaced authored level. Read its winning level definition
    // from the same open archive set used for the preset, before constructing the graph.
    let defs = archives
        .read_gameplay_bounded(DEFS, 4 + 2 * 0x9c)
        .map_err(io::Error::other)?
        .ok_or_else(|| unsupported("generated-floor requires leveldefs.bin"))?;
    let (count, rows) = table_records(&defs.bytes, DEFS, 0x9c)?;
    if !defs.archive.eq_ignore_ascii_case("d2data.mpq")
        || count != 2
        || rows[0x9c + 0x48..0x9c + 0x88]
            .iter()
            .any(|&value| value != 0)
    {
        return Err(unsupported(
            "generated-floor requires the authored definition with no Vis or Warp links",
        ));
    }
    let (source, _) = load_seeded_collision_inputs(archives, expansion, preset, seed, crop, true)?;
    let (inputs, checked) = source.into_parts();
    let checked = checked
        .ok_or_else(|| unsupported("generated-floor requires a complete direct-tile preset"))?;
    let extent = checked.extent();
    if extent != [5, 3]
        || !inputs.ds1.name.eq_ignore_ascii_case(DS1)
        || !inputs.ds1.archive.eq_ignore_ascii_case("Patch_D2.mpq")
        || inputs.grid.source_version_and_act() != (7, 0)
        || inputs.grid.wall_layers() != 0
        || inputs.grid.floor_layers() != 1
    {
        return Err(unsupported(
            "generated-floor requires the authored weighted-floor DS1 winner",
        ));
    }
    // Verify the exact authored component layout. The loader already checked padding,
    // zero objects, dependencies, and the absence of scan/pop or animated preset work.
    for y in 0..extent[1] {
        for x in 0..extent[0] {
            let floor = match (x, y) {
                (1 | 3, 1) => 0x0050_0002,
                (2, 1) => 0x0090_0002,
                _ => 0,
            };
            if inputs.grid.cell(Ds1Plane::Floor(0), x, y) != Ok(floor)
                || inputs.grid.cell(Ds1Plane::Shadow, x, y) != Ok(0)
            {
                return Err(unsupported(
                    "generated-floor DS1 components differ from the authored room",
                ));
            }
        }
    }
    let sources = [
        (r"DATA\GLOBAL\TILES\generated\first.dt1", "Patch_D2.mpq"),
        (r"DATA\GLOBAL\TILES\generated\second.dt1", "d2data.mpq"),
        (r"DATA\GLOBAL\Tiles\Act1\Outdoors\Blank.dt1", "d2data.mpq"),
        (
            r"DATA\GLOBAL\Tiles\Act1\Barracks\InvisWal.dt1",
            "d2data.mpq",
        ),
        (r"DATA\GLOBAL\Tiles\Act1\Barracks\Warp.dt1", "d2data.mpq"),
    ];
    if inputs.dt1.len() != sources.len()
        || !inputs.dt1.iter().zip(sources).enumerate().all(
            |(i, ((member, records), (path, archive)))| {
                member.name.eq_ignore_ascii_case(path)
                    && member.archive.eq_ignore_ascii_case(archive)
                    && if i < 2 {
                        !records.is_empty() && records.iter().all(|record| record.flags == 0)
                    } else {
                        records.is_empty()
                    }
            },
        )
    {
        return Err(unsupported(
            "generated-floor requires direct unflagged DT1 descriptors",
        ));
    }
    let descriptors = inputs
        .dt1
        .iter()
        .flat_map(|(_, records)| records.iter().rev());
    let collision =
        compose_weighted_tile_collision(&inputs.grid, origin, extent, descriptors, || {
            checked.into_tile_seed()
        })
        .map_err(io::Error::other)?
        .ok_or_else(|| unsupported("generated-floor requires complete weighted DT1 collision"))?;
    Ok((collision, extent))
}

impl GeneratedSeat {
    pub(super) fn prepare(
        archives: &mut DataSource,
        expansion: bool,
        towns: [StartingTown; 2],
        spec: PreparedRoomSpec,
        peer_entry: [i64; 2],
    ) -> io::Result<[PreparedOwnerRoom; 2]> {
        let [town, other] = towns;
        let PreparedPresetVariant::Seeded(seed) = spec.variant else {
            return Err(unsupported("generated-floor requires a seeded preset"));
        };
        if town != other
            || town.act != 0
            || town.level_id != 1
            || town.waypoint.is_some()
            || !spec.single_room_neighborhood
            || spec.act.is_none()
            || spec.encounter.is_some()
        {
            return Err(unsupported(
                "generated-floor requires two owners of the same empty authored act",
            ));
        }
        let preset = town
            .preset
            .ok_or_else(|| unsupported("generated-floor requires a preset"))?;
        let (collision, extent) = read_collision(
            archives,
            expansion,
            preset,
            seed,
            spec.crop,
            spec.tile_origin,
        )?;
        let cells: Vec<u16> = collision.rows().flatten().copied().map(u16::from).collect();
        let topology = PreparedRoomTopology::new(&collision, town.level_id, None)?;
        let prepared = Arc::new(PreparedRoom {
            level_id: town.level_id,
            preset,
            collision,
            topology,
            blocking_mask: spec.blocking_mask,
            act: spec.act,
            single_room_neighborhood: true,
        });
        let id = RoomId {
            level: i32::from(town.level_id),
            room: 0,
        };
        // One area chunk with Populate=0, no outdoor flag and no Vis markers.
        let near = OpenBorderVis {
            near_rooms: vec![id],
            slots: std::array::from_fn(|_| VisSlotResult::Inactive),
        };
        let room = LogicalRoom {
            id,
            origin: spec.tile_origin,
            size: extent.map(|v| v as i32),
            flags: 0x800000,
        };
        let [Some(x), Some(y)] = room
            .origin
            .map(|tile| tile.checked_mul(SUBTILES_PER_TILE as i32))
        else {
            return Err(unsupported("generated-floor exceeds subtile coordinates"));
        };
        let graph = [ArchiveRoomTopology {
            room,
            near: Some(&near),
        }];
        let mut runtime = ArchiveRoomRuntime::project(&graph, &[])?;
        runtime.install(
            &graph,
            InstalledRoomSlab {
                id,
                origin: [x, y],
                size: room.size.map(|v| v * SUBTILES_PER_TILE as i32),
                cells: &cells,
            },
        )?;
        let place = |entry: [i64; 2]| -> io::Result<[i64; 2]> {
            let convert = |subtile: i64| {
                let value = i32::try_from(subtile).ok()?;
                (value.rem_euclid(SUBTILES_PER_TILE as i32) == 3)
                    .then(|| value.div_euclid(SUBTILES_PER_TILE as i32))
            };
            let [Some(x), Some(y)] = entry.map(convert) else {
                return Err(unsupported(
                    "generated-floor entries must be marker centers (5 * tile + 3)",
                ));
            };
            let placed = runtime.place(id, [x, y])?;
            if placed.room != id {
                return Err(unsupported(
                    "generated-floor placement escaped its generation",
                ));
            }
            Ok(placed.subtile.map(i64::from))
        };
        let entries = [place(spec.entry)?, place(peer_entry)?];
        if entries[0] == entries[1] {
            return Err(unsupported(
                "generated-floor collision resolved both owners to the same entry",
            ));
        }
        let packet_room = prepared
            .topology
            .room_at(entries[0])
            .ok_or_else(|| unsupported("generated-floor placement has no packet room"))?;
        let (logical, active) = runtime
            .neighbors(id)
            .ok_or_else(|| unsupported("generated-floor installation missing"))?;
        let world = Arc::new(GeneratedFloor {
            prepared: Arc::clone(&prepared),
            act: town.act,
            packet_room,
            neighborhood: FloorNeighborhood {
                room,
                logical: logical.into(),
                active: active.into(),
            },
            populated: OnceLock::new(),
        });
        let make_room = |entry| -> io::Result<PreparedOwnerRoom> {
            let mut seat = PreparedOwnerRoom::new(Arc::clone(&prepared), entry, &town, true)?;
            seat.generated_floor = Some(Self {
                world: Arc::clone(&world),
                binding: None,
            });
            Ok(seat)
        };
        Ok([make_room(entries[0])?, make_room(entries[1])?])
    }

    pub(super) fn commit(&mut self, owner: &PlacedOwner, town: &StartingTown) {
        let world = &self.world;
        self.binding = owner
            .peer
            .filter(|_| {
                town.act == world.act
                    && town.level_id == world.prepared.level_id
                    && town.preset == Some(world.prepared.preset)
                    && owner.placement.room == world.packet_room
            })
            .map(|peer| {
                (
                    ControlledPlayer {
                        owner: peer,
                        unit_id: owner.unit_id,
                    },
                    town.act,
                    world.neighborhood.room.id,
                )
            });
    }

    pub(super) fn release(&mut self) {
        self.binding = None;
    }

    pub(super) fn populate(&self) {
        let Some((_, act, room)) = self.binding else {
            return;
        };
        self.world.populated.get_or_init(|| {
            let mut act = LoadedAct {
                id: act,
                dirty: true,
                rooms: vec![ActiveRoom {
                    id: room,
                    initialized: false,
                    inactive_restore_processed: false,
                }],
            };
            // Source qualification excludes entrants, objects and actors. This
            // preplaced game has no inactive units to restore.
            populate_dirty_acts(std::slice::from_mut(&mut act), |_, _, _| {});
            act
        });
    }

    pub(super) fn ready(
        &self,
        seat: &PreparedOwnerRoom,
        player: &UnplacedPlayer,
        peer: Peer,
    ) -> bool {
        let world = &self.world;
        let (Some((expected, act, room)), Some(population), Some(owner)) =
            (self.binding, world.populated.get(), seat.placed_owner())
        else {
            return false;
        };
        if !Arc::ptr_eq(&world.prepared, &seat.prepared)
            || act != population.id
            || owner.placement.room != world.packet_room
        {
            return false;
        }
        archive_admission::owner_ready_for_load_complete(
            peer,
            expected,
            Some(room),
            &world.neighborhood,
            population,
            || {
                owner.belongs_to(player).then_some(ControlledPlayer {
                    owner: player.peer?,
                    unit_id: player.unit_id,
                })
            },
        )
    }
}
