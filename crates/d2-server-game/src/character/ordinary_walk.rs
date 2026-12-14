//! Route coordinate and unit walk/run commands (0x01 through 0x04) through dynamic paths in the
//! empty generated town and installed walk rooms.
use std::sync::Mutex;

use super::{
    Arc, CharacterSlot, CharacterValidation, DataSource, NORMAL_DIFFICULTY, PLAYER_UNIT_TYPE,
    PresetCollisionGrid, ServerMessage, io, s2c,
};
use d2_gs::{d2gs::Position, skill_casts::CastPacket};

use crate::path::{
    CollisionMap, DynamicPath, Footprint, PathEnv, PathTarget, RoomGrid, TargetRef, UnitKind,
    COLLIDE_PLAYER, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK,
};

type Cell = [u16; 2];

fn unsupported(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, reason)
}

/// Player width in subtiles.
const PLAYER_SIZE: i32 = 2;
/// Small-unit collision footprint for a player.
const PLAYER_FOOTPRINT: Footprint = Footprint::Type {
    pattern: PATTERN_SMALL_UNIT,
    flag: COLLIDE_PLAYER,
};

/// Shared room subtile grids include both players' collision footprints.
pub(super) struct WalkCollision {
    map: CollisionMap,
    centers: [Option<Cell>; 2],
}

impl WalkCollision {
    fn with_rooms(rooms: impl IntoIterator<Item = RoomGrid>) -> Self {
        let mut map = CollisionMap::default();
        for room in rooms {
            map.add_room(room);
        }
        Self {
            map,
            centers: [None; 2],
        }
    }

    fn room(origin: [i64; 2], width: usize, cells: Vec<u16>) -> RoomGrid {
        let height = cells.len() / width;
        let mut grid = RoomGrid::new(origin[0] as i32, origin[1] as i32, width as i32, height as i32, true);
        grid.cells = cells;
        grid
    }

    pub(super) fn new(grid: &PresetCollisionGrid) -> Self {
        let origin = grid
            .tile_origin()
            .map(|v| i64::from(v) * crate::tile_collision::SUBTILES_PER_TILE as i64);
        let width = grid.rows().next().expect("installed grid").len();
        let cells = grid.rows().flatten().copied().map(u16::from).collect();
        Self::with_rooms([Self::room(origin, width, cells)])
    }

    pub(super) fn installed_strip(slabs: Vec<(Cell, Vec<u16>)>) -> Self {
        Self::with_rooms(
            slabs
                .into_iter()
                .map(|(tile, cells)| Self::room(tile.map(|v| i64::from(v) * 5), 40, cells)),
        )
    }

    #[cfg(test)]
    pub(super) fn terrain_mut(&mut self, cell: Cell) -> Option<&mut u16> {
        self.map.cell_at_mut(i32::from(cell[0]), i32::from(cell[1]))
    }

    #[cfg(test)]
    pub(super) fn mask(&self, cell: Cell) -> Option<u16> {
        self.map.cell_at(i32::from(cell[0]), i32::from(cell[1]))
    }

    /// Check the player footprint against movement blockers.
    fn clear(&self, [x, y]: Cell) -> bool {
        let (x, y) = (i32::from(x), i32::from(y));
        !self
            .map
            .block_player_type(self.map.room_at(x, y), x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
    }

    fn set_center(&mut self, seat: usize, position: Option<Cell>) {
        if let Some([x, y]) = self.centers[seat].take() {
            let (x, y) = (i32::from(x), i32::from(y));
            let room = self.map.room_at(x, y);
            PLAYER_FOOTPRINT.remove(&mut self.map, room, x, y);
        }
        if let Some([x, y]) = position {
            let (x, y) = (i32::from(x), i32::from(y));
            let room = self.map.room_at(x, y);
            PLAYER_FOOTPRINT.add(&mut self.map, room, x, y);
        }
        self.centers[seat] = position;
    }
}

pub(super) struct OrdinarySeat {
    pub(super) collision: Arc<Mutex<WalkCollision>>,
    seat: usize,
    life: u8,
    /// Movement speed for each walk and run mode.
    walk_velocity: i32,
    run_velocity: i32,
}

impl OrdinarySeat {
    pub(super) fn prepare(
        slot: &CharacterSlot,
        validation: &CharacterValidation,
        (velocity, run): (u8, u8),
        collision: Arc<Mutex<WalkCollision>>,
        seat: usize,
    ) -> io::Result<Self> {
        if velocity != 6 || !validation.neutral_vital_stats {
            return Err(unsupported(
                "ordinary Walk requires class WalkVelocity 6 and neutral saved vital definitions",
            ));
        }
        let load = slot
            .validate_load(validation, NORMAL_DIFFICULTY, None, true)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.detail))?;
        let skills = slot.bootstrap.base_skill_levels(load.sections.skill_ranks);
        let saved = load.items.as_ref().and_then(|items| {
            slot.plain_saved_vitals(
                &skills,
                &load.sections,
                items,
                &validation.stat_schema,
                None,
            )
        });
        let Some(saved) = saved
            .filter(|v| v.life_q8 >= 256 && v.life_q8 == v.max_life_q8 && v.life_q8 & 255 == 0)
        else {
            return Err(unsupported(
                "ordinary Walk requires an unmodified Classic player with full integral saved life",
            ));
        };
        let life = (u64::from(saved.life_q8 >> 8) * 100 / u64::from(saved.max_life_q8 >> 8)) as u8;
        // Scale fixed-point walk speed by the integer run percentage. This player has no movement
        // speed modifiers.
        let walk = i32::from(velocity) << 8;
        let run_percent = (i32::from(run) * 100 / i32::from(velocity)).max(0x19);
        Ok(Self {
            collision,
            seat,
            life,
            walk_velocity: walk,
            run_velocity: walk * run_percent / 100,
        })
    }

    pub(super) fn can_enter(&self, position: Cell) -> bool {
        self.collision.lock().unwrap().clear(position)
    }

    pub(super) fn place(&self, position: Option<Cell>) {
        self.collision.lock().unwrap().set_center(self.seat, position);
    }
}

/// Class `WalkVelocity` and `RunVelocity` (charstats 0x40 / 0x41).
pub(super) fn velocities(
    archives: &mut DataSource,
    classes: [u8; 2],
) -> io::Result<[(u8, u8); 2]> {
    // Same winning source as the character skill catalog. Mixed BIN/text was rejected at open.
    const ROW: usize = 0xc4;
    let class_count = crate::player_classes::PlayerClasses::for_source(archives).count();
    if classes.iter().any(|&id| usize::from(id) >= class_count) {
        return Err(unsupported("invalid ordinary Walk class"));
    }
    if let Some(member) = archives
        .read_gameplay_bounded(r"data\global\excel\charstats.bin", (4 + ROW * class_count) as u32)
        .map_err(io::Error::other)?
    {
        let (count, rows) =
            crate::preset_resources::table_records(&member.bytes, "charstats.bin", ROW)?;
        if count as usize != class_count {
            return Err(unsupported("invalid ordinary Walk class count"));
        }
        return Ok(classes.map(|id| {
            let row = usize::from(id) * ROW;
            (rows[row + 0x40], rows[row + 0x41])
        }));
    }
    let table = super::read_excel(archives, "charstats.txt")?;
    let rows = table.records();
    let get = |id| {
        let field = |name| {
            rows.get(usize::from(id))
                .and_then(|row| table.get(row, name).trim().parse::<u8>().ok())
                .ok_or_else(|| unsupported("ordinary Walk requires class Walk and Run velocities"))
        };
        Ok::<_, io::Error>((field("WalkVelocity")?, field("RunVelocity")?))
    };
    Ok([get(classes[0])?, get(classes[1])?])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WalkObservation {
    Quiet,
    /// Coordinate move 0x0F carries the destination and mode byte 1 for walking or 0x17 for
    /// running.
    Begin { flags: u8, target: Cell },
    /// Nearby unit move 0x10 carries target type and ID, with mode byte 0 for walking or 0x18 for
    /// running.
    BeginToUnit { flags: u8, target_type: u8, target_id: u32 },
    Stop(u8),
}

impl WalkObservation {
    pub(super) fn message(
        self,
        unit_id: u32,
        Position { x, y }: Position,
    ) -> Option<ServerMessage> {
        Some(match self {
            Self::Quiet => return None,
            Self::Begin {
                flags,
                target: [target_x, target_y],
            } => ServerMessage::PlayerMove(s2c::PlayerMove {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id,
                flags,
                target_x,
                target_y,
                hit_class: 0,
                x,
                y,
            }),
            Self::BeginToUnit {
                flags,
                target_type,
                target_id,
            } => ServerMessage::Cast(CastPacket::ToTarget {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id,
                flags,
                target_type,
                target_id,
                x,
                y,
            }),
            Self::Stop(life) => ServerMessage::Cast(CastPacket::PlayerHit {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id,
                hit_class: 7,
                x,
                y,
                hit_type: 0,
                life,
            }),
        })
    }
}

/// What C2S 0x01-0x04 asked for once the handler guards passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WalkGoal {
    /// Commands 0x01 and 0x03 set a coordinate destination.
    Point(Cell),
    /// Commands 0x02 and 0x04 target the other player.
    Player { unit_id: u32, position: Cell },
}

/// Resolve the other player's position for pathfinding and arrival checks.
fn player_target(map: &CollisionMap, position: Cell) -> PathTarget {
    let [x, y] = position.map(i32::from);
    PathTarget {
        kind: UnitKind::Player,
        pos: position,
        size_x: PLAYER_SIZE,
        door_orientation_1: None,
        room: map.room_at(x, y),
        removable: Some(PLAYER_FOOTPRINT),
    }
}

pub(super) struct WalkCursor {
    path: DynamicPath,
    /// Current path destination while walking or running.
    pub(super) destination: Option<Cell>,
    run: bool,
    target_unit: Option<u32>,
    last_tick: Option<u32>,
    dirty: Option<(u32, WalkObservation)>,
}

impl WalkCursor {
    pub(super) fn new(position: Cell) -> Self {
        Self {
            path: DynamicPath::new_player(position[0], position[1], None, PLAYER_SIZE),
            destination: None,
            run: false,
            target_unit: None,
            last_tick: None,
            dirty: None,
        }
    }

    #[cfg(test)]
    pub(super) fn precise(&self) -> [u32; 2] {
        self.path.fixed
    }

    fn cell(&self) -> Cell {
        self.path.subtile()
    }

    fn begin(&self) -> WalkObservation {
        match self.target_unit {
            Some(target_id) => WalkObservation::BeginToUnit {
                flags: if self.run { 0x18 } else { 0 },
                target_type: PLAYER_UNIT_TYPE,
                target_id,
            },
            None => WalkObservation::Begin {
                flags: if self.run { 0x17 } else { 1 },
                target: self.path.target,
            },
        }
    }

    /// Start walking (mode 2) or running (mode 3). Walking and neutral modes are interruptible.
    /// Return whether the player moves.
    pub(super) fn start(
        &mut self,
        frame: u32,
        goal: WalkGoal,
        run: bool,
        seat: &OrdinarySeat,
    ) -> bool {
        let mut collision = seat.collision.lock().unwrap();
        let cell = self.cell();
        if collision.centers[seat.seat] != Some(cell) {
            return false;
        }
        let [x, y] = cell.map(i32::from);
        self.path.room = collision.map.room_at(x, y);
        let target = match goal {
            WalkGoal::Point([x, y]) => {
                self.path.set_sp1(x, y);
                None
            }
            WalkGoal::Player { unit_id, position } => {
                self.path.set_target(Some(TargetRef {
                    kind: UnitKind::Player,
                    id: unit_id,
                }));
                Some(player_target(&collision.map, position))
            }
        };
        self.path.restore_velocity_and_path_type();
        let found = self.path.calculate_path(
            &mut PathEnv {
                map: &mut collision.map,
                target,
                owner_collision_removable: true,
                can_be_in_town: true,
                seed: None,
            },
            false,
        );
        collision.centers[seat.seat] = Some(self.cell());
        if found == 0 {
            // An accepted order with no path points republishes idle even from idle.
            self.destination = None;
            self.target_unit = None;
            self.dirty = Some((frame, WalkObservation::Stop(seat.life)));
            return false;
        }
        // Run keeps Run while stamina lasts (the seat's saved stamina is full); Walk
        // becomes TownWalk in town. The mode change sets the mode velocity.
        self.run = run;
        self.target_unit = target.map(|_| match goal {
            WalkGoal::Player { unit_id, .. } => unit_id,
            WalkGoal::Point(_) => unreachable!(),
        });
        self.path
            .set_velocities(if run { seat.run_velocity } else { seat.walk_velocity });
        self.destination = Some(self.path.target);
        self.dirty = Some((frame, self.begin()));
        true
    }

    /// Advance at most once per frame using the target player's current position. Return to idle
    /// when the path ends.
    pub(super) fn tick(
        &mut self,
        frame: u32,
        seat: &OrdinarySeat,
        collision: &mut WalkCollision,
        target: Option<Cell>,
    ) -> Cell {
        if self.destination.is_none() || self.last_tick == Some(frame) {
            return self.cell();
        }
        self.last_tick = Some(frame);
        if self.target_unit.is_some() && target.is_none() {
            self.path.set_target(None);
            self.target_unit = None;
        }
        let target = target
            .filter(|_| self.target_unit.is_some())
            .map(|position| player_target(&collision.map, position));
        let moving = self.path.advance_unit_along_path(
            &mut PathEnv {
                map: &mut collision.map,
                target,
                owner_collision_removable: true,
                can_be_in_town: true,
                seed: None,
            },
            0x400,
        );
        collision.centers[seat.seat] = Some(self.cell());
        let refresh = self.path.take_owner_update();
        if !moving {
            self.destination = None;
            self.target_unit = None;
            self.dirty = Some((frame, WalkObservation::Stop(seat.life)));
        } else if refresh {
            self.destination = Some(self.path.target);
            self.dirty = Some((frame, self.begin()));
        }
        self.cell()
    }

    pub(super) fn dirty_at(&self, frame: u32) -> bool {
        self.dirty.is_some_and(|(at, _)| at == frame)
    }

    pub(super) fn target_unit(&self) -> Option<u32> {
        self.target_unit
    }

    pub(super) fn current_mode(&self, seat: &OrdinarySeat) -> WalkObservation {
        if self.destination.is_some() {
            self.begin()
        } else {
            WalkObservation::Stop(seat.life)
        }
    }

    pub(super) fn observe(&mut self, frame: u32) -> WalkObservation {
        self.dirty
            .take()
            .filter(|(at, _)| *at == frame)
            .map_or(WalkObservation::Quiet, |(_, change)| change)
    }
}

#[cfg(test)]
#[path = "ordinary_walk_replan_tests.rs"]
mod replan_tests;
