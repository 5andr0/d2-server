//! Build Rogue Encampment terrain for a committed town direction, which selects the north, east,
//! south or west DS1 slot. If the marker's neighborhood reaches the Blood Moor, collision also
//! requires generated outdoor rooms.

use std::sync::Arc;

use super::{
    RealizedRoomTiles, RoomCollisionGrid, RoomTileActivation, RoomTileProjects, SameLevelNearRooms,
    Seed, TownRooms, invalid_data, io, unsupported,
};
use crate::{
    preset_resources::{
        DataSource,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER, Rect, TownLevel, TownMap, load_map,
            rooms::entry::StartMarker,
        },
        compiled_rows, read_table, word,
    },
    tile_collision::initial_spawn::{InitialSpawnCollision, SpawnPlacement, SpawnRoom},
};

#[derive(Clone, Copy, Debug)]
pub struct CommittedTownStart {
    /// Physical direction selected during placement.
    pub(crate) direction: usize,
    pub(crate) town_origin: [i32; 2],
    /// Committed level 2 position, in world tiles.
    pub moor_origin: Option<[i32; 2]>,
    /// Saved act start seed. Both town selection phases restart here.
    pub(crate) drlg_start_seed: u32,
}

#[derive(Debug)]
pub(crate) struct ColdTownRoom {
    /// Map plan and original DS1, including the map's preset records and source indices.
    pub(crate) plan: Arc<TownRooms>,
    pub(crate) projects: Arc<RoomTileProjects>,
    pub(crate) marker: StartMarker,
    pub(crate) level_seed: Seed,
    pub(crate) tiles: RealizedRoomTiles,
    pub(crate) room_seed: Seed,
    pub(crate) active_seed: Seed,
    pub(crate) logical_near: Vec<usize>,
    pub(crate) active_near: [usize; 1],
    pub(crate) collision: RoomCollisionGrid,
    /// Size-two player probe against empty terrain, before occupancy.
    pub(crate) placement: SpawnPlacement<usize>,
}

/// The town plan of a committed placement, its tile projects and the mode-zero start marker.
#[derive(Debug)]
pub struct TownPlan {
    pub plan: Arc<TownRooms>,
    pub projects: Arc<RoomTileProjects>,
    pub marker: StartMarker,
    /// The live level stream after the marker selection.
    pub(crate) level_seed: Seed,
}

/// The start room activated alone against the town level: its tiles, seeds and collision.
pub struct ColdActivation {
    pub(crate) tiles: RealizedRoomTiles,
    pub(crate) room_seed: Seed,
    pub(crate) active_seed: Seed,
    pub(crate) logical_near: Vec<usize>,
    pub(crate) active_near: [usize; 1],
    pub(crate) collision: RoomCollisionGrid,
    pub placement: SpawnPlacement<usize>,
}

pub(crate) fn load(
    archives: &mut DataSource,
    start: CommittedTownStart,
    moor_size: [i32; 2],
) -> io::Result<ColdTownRoom> {
    let moor = start
        .moor_origin
        .ok_or_else(|| unsupported("missing committed Blood Moor origin"))?;
    let town = plan(archives, start)?;
    let cold = town.activate_cold(moor, moor_size)?;
    let TownPlan { plan, projects, marker, level_seed } = town;
    Ok(ColdTownRoom {
        plan,
        projects,
        marker,
        level_seed,
        tiles: cold.tiles,
        room_seed: cold.room_seed,
        active_seed: cold.active_seed,
        logical_near: cold.logical_near,
        active_near: cold.active_near,
        collision: cold.collision,
        placement: cold.placement,
    })
}

/// Build the town preset and choose its mode-zero start marker.
pub fn plan(archives: &mut DataSource, start: CommittedTownStart) -> io::Result<TownPlan> {
    if start.moor_origin.is_none() {
        return Err(unsupported("missing committed Blood Moor origin"));
    }
    if start.direction > 3 {
        return Err(unsupported("Act I town direction outside OutPlace's four sides"));
    }
    let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
    let moor_row = rows
        .get(2)
        .ok_or_else(|| unsupported("missing Blood Moor level definition"))?;
    if i32::from_le_bytes(word(moor_row, 0x30)) != 3
        || i32::from_le_bytes(word(moor_row, 0x34)) != 2
    {
        return Err(unsupported(
            "Blood Moor requires the Act I wilderness emitter",
        ));
    }

    // Ordinary Normal level dimensions. Checked level 2 above also establishes row 1.
    let size = [0x0c, 0x18].map(|offset| i32::from_le_bytes(word(&rows[1], offset)));
    if size != [56, 40] {
        return Err(unsupported("unqualified Rogue Encampment extent"));
    }
    let map = load_map(
        archives,
        false,
        &definitions.archive,
        rows,
        Rect {
            origin: start.town_origin,
            size,
        },
        start.direction,
        start.drlg_start_seed,
        TownLevel::ROGUE_ENCAMPMENT,
    )?;
    qualify_map(&map)?;

    let plan = map.build_rooms(archives)?;
    if plan.post_scan_seed != plan.town.post_map_seed {
        return Err(unsupported("unqualified Act I preset inclusion stream"));
    }
    let mut level_seed = plan.post_room_seed.clone();
    let marker = plan.select_mode_zero_start(&mut level_seed)?;
    let projects = RoomTileProjects::load(&plan, archives)?;
    Ok(TownPlan { plan: Arc::new(plan), projects: Arc::new(projects), marker, level_seed })
}

/// Prepare Lut Gholein's map, rooms, mode-zero start marker and tile projects from the placed
/// rectangle and file slot.
pub(crate) fn plan_town(
    archives: &mut DataSource,
    level: TownLevel,
    origin: [i32; 2],
    size: [i32; 2],
    file_slot: usize,
    drlg_start_seed: u32,
) -> io::Result<TownPlan> {
    let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
    let map = load_map(
        archives,
        level.id >= 0x6d,
        &definitions.archive,
        rows,
        Rect { origin, size },
        file_slot,
        drlg_start_seed,
        level,
    )?;
    // Conditional preset units (`units::Inclusion`) consume level draws before room seeds are
    // assigned.
    let plan = map.build_rooms(archives)?;
    let mut level_seed = plan.post_room_seed.clone();
    let marker = plan.select_mode_zero_start(&mut level_seed)?;
    let projects = RoomTileProjects::load(&plan, archives)?;
    Ok(TownPlan { plan: Arc::new(plan), projects: Arc::new(projects), marker, level_seed })
}

impl TownPlan {
    /// Whether any Blood Moor room can fall within the marker's neighbor range.
    pub fn marker_reaches_moor(&self, moor_origin: [i32; 2], moor_size: [i32; 2]) -> io::Result<bool> {
        let near = self.plan.same_level_near_rooms(self.marker.room_index)?;
        let moor = Rect { origin: moor_origin, size: moor_size };
        Ok(near.room_indices.iter().any(|&index| reaches(&self.plan.rooms[index], moor)))
    }

    /// The start room activated against the town level alone, as when no Blood Moor room can
    /// reach the marker's neighborhood; otherwise refused.
    pub fn activate_cold(&self, moor_origin: [i32; 2], moor_size: [i32; 2]) -> io::Result<ColdActivation> {
        let (plan, marker) = (&self.plan, &self.marker);
        let owner = marker.room_index;
        let near = cold_marker_near(plan, marker, Rect { origin: moor_origin, size: moor_size })?;
        // This local generation starts with zero active rooms and zero prior map-link owners.
        let mut activation = RoomTileActivation::new(plan, &self.projects);
        activation.activate_near(owner, &near)?;
        let active_seed = activation
            .allocate_room_seed(owner)
            .ok_or_else(|| unsupported("cold marker has no floor or wall for active allocation"))?;
        let collision = plan.stamp_room_collision(owner, &near, |index| Ok(activation.room(index)))?;
        let active_near = [owner];
        let (tiles, room_seed) = activation
            .into_room(owner)
            .ok_or_else(|| invalid_data("allocated cold marker lost its tiles"))?;
        let size = plan.rooms[owner]
            .size
            .map(|tiles| tiles * super::SUBTILES_PER_TILE as i32);
        let placement = start_placement(owner, collision.origin, size, &collision.cells, marker.tile)?;
        Ok(ColdActivation {
            tiles,
            room_seed,
            active_seed,
            logical_near: near.room_indices,
            active_near,
            collision,
            placement,
        })
    }
}

/// The size-two player probe in the start room alone, against empty terrain.
pub fn start_placement(
    owner: usize,
    origin: [i32; 2],
    size: [i32; 2],
    cells: &[u16],
    marker_tile: [i32; 2],
) -> io::Result<SpawnPlacement<usize>> {
    let active_near = [owner];
    let room = SpawnRoom::new(owner, origin, size, Some(cells), &active_near)
        .ok_or_else(|| invalid_data("start room collision bounds disagree with its RoomEx"))?;
    let rooms = [room];
    InitialSpawnCollision::new(&rooms)
        .and_then(|world| world.select(owner, marker_tile))
        .ok_or_else(|| unsupported("start room has no size-two player placement"))
}

fn qualify_map(map: &TownMap) -> io::Result<()> {
    let def = &map.preset_definition;
    if map.preset.def != 1
        || map.preset.level_type != 1
        || def.room_def != 1
        || map.map_size != map.size
        || map.preliminary_file_slot.is_some()
        || def.files != 0
        || map.map_file_candidate != 0
        || map.post_map_seed != map.level_reset_seed
        || !def.scan
        || !def.outdoors
        || !def.populate
        || !def.fill_blanks
        || def.animate
        || def.kill_edge
        || def.pops != 0
        || def.dt1_mask != 0x3bf
        || map.grid.source_version_and_act().1 != 0
    {
        return Err(unsupported("unqualified installed town preset"));
    }
    Ok(())
}

/// Test the entire Blood Moor rectangle for a gap below six tiles on both axes.
fn reaches(room: &crate::preset_resources::act1_town::rooms::RoomPlan, moor: Rect) -> bool {
    (0..2).all(|axis| {
        let (a, b) = (i64::from(room.origin[axis]), i64::from(moor.origin[axis]));
        let gap = if a < b { b - a - i64::from(room.size[axis]) } else { a - b - i64::from(moor.size[axis]) };
        gap < 6
    })
}

fn cold_marker_near(
    plan: &TownRooms,
    marker: &StartMarker,
    moor: Rect,
) -> io::Result<SameLevelNearRooms> {
    let mut near = plan.same_level_near_rooms(marker.room_index)?;
    if marker.spawn_type != 0
        || plan.vis != [2, 0, 0, 0, 0, 0, 0, 0]
        || plan.warp != [-1; 8]
        || near.cross_level_vis_mask & !1 != 0
    {
        return Err(unsupported("unqualified Act I marker neighborhood"));
    }
    // Every Blood Moor room lies inside its level rectangle. Reject the boundary if even an
    // immediate neighbor can reach it.
    if near.room_indices.iter().any(|&index| reaches(&plan.rooms[index], moor)) {
        return Err(unsupported(
            "marker neighborhood requires generated Blood Moor rooms",
        ));
    }
    // Resolve only the verified open-border slot for terrain. TownRooms retains the flag for the
    // remaining level initialization steps.
    near.cross_level_vis_mask &= !1;
    Ok(near)
}
