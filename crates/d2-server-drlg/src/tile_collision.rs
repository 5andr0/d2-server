use std::{collections::HashMap, fmt, io, ops::Range, slice};

use super::ds1_header::{Ds1Grid, Ds1ObjectRecord, Ds1Plane};
use super::dt1_record::Dt1CollisionRecord;
use super::preset_resources::SeededPreparedCollision;
use super::seed::Seed;

// Staged for the archive-driven town room realizer.
#[allow(dead_code)]
pub mod initial_spawn;

pub const SUBTILES_PER_TILE: usize = 5;
const MASKS_PER_TILE: usize = SUBTILES_PER_TILE * SUBTILES_PER_TILE;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileCollisionKey {
    orientation: i32,
    main: i32,
    sub: i32,
}

impl TileCollisionKey {
    fn from_source_cell(packed: u32, orientation: i32) -> Self {
        Self {
            orientation,
            main: ((packed >> 20) & 0x3f) as i32,
            sub: i32::from((packed >> 8) as u8),
        }
    }

    fn from_descriptor(descriptor: &Dt1CollisionRecord) -> Self {
        Self {
            orientation: descriptor.orientation,
            main: descriptor.main,
            sub: descriptor.sub,
        }
    }
}

impl fmt::Display for TileCollisionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "orientation={}, main={}, sub={}",
            self.orientation, self.main, self.sub
        )
    }
}

#[derive(Debug)]
pub enum PresetCollisionError {
    GridExtent,
    Allocation(&'static str),
    SourceCell {
        cell: [usize; 2],
        reason: &'static str,
    },
    MissingDescriptor {
        cell: [usize; 2],
        key: TileCollisionKey,
    },
    AmbiguousDescriptor {
        cell: [usize; 2],
        key: TileCollisionKey,
    },
}

impl fmt::Display for PresetCollisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GridExtent => f.write_str("invalid preset collision grid extent"),
            Self::Allocation(storage) => write!(f, "unable to allocate preset collision {storage}"),
            Self::SourceCell {
                cell: [x, y],
                reason,
            } => write!(f, "DS1 cell ({x},{y}): {reason}"),
            Self::MissingDescriptor { cell: [x, y], key } => {
                write!(
                    f,
                    "no DT1 collision descriptor for tile ({x},{y}) with {key}"
                )
            }
            Self::AmbiguousDescriptor { cell: [x, y], key } => {
                write!(
                    f,
                    "ambiguous DT1 collision descriptors for tile ({x},{y}) with {key}"
                )
            }
        }
    }
}

impl std::error::Error for PresetCollisionError {}

pub struct PresetCollisionGrid {
    tile_origin: [i32; 2],
    stride: usize,
    masks: Vec<u8>,
}

#[derive(Debug)]
pub struct PresetObjectAnchor {
    pub position: [u16; 2],
    pub record: Ds1ObjectRecord,
}

impl PresetCollisionGrid {
    /// Immutable low-byte terrain for prepared room topology and starting placement.
    /// The ordinary path owns each installed u16 slab independently.
    pub fn from_installed_strip(slabs: &[([u16; 2], Vec<u16>)]) -> Self {
        let stride = slabs.len() * 40;
        let mut masks = Vec::with_capacity(stride * 40);
        for y in 0..40 {
            for (_, cells) in slabs {
                masks.extend(cells[y * 40..(y + 1) * 40].iter().map(|&v| v as u8));
            }
        }
        Self {
            tile_origin: slabs[0].0.map(i32::from),
            stride,
            masks,
        }
    }

    /// Signed world tile coordinates of the crop's first tile.
    pub fn tile_origin(&self) -> [i32; 2] {
        self.tile_origin
    }

    /// Raw subtile masks in increasing Y, with X increasing within each row.
    pub fn rows(&self) -> slice::ChunksExact<'_, u8> {
        self.masks.chunks_exact(self.stride)
    }

    /// Fetches the raw mask at a world subtile coordinate within this crop.
    /// The origin is inclusive and each upper edge is exclusive.
    pub fn mask_at_world_subtile(&self, [x, y]: [i64; 2]) -> Option<u8> {
        let [origin_x, origin_y] = self
            .tile_origin()
            .map(|coordinate| i64::from(coordinate) * SUBTILES_PER_TILE as i64);
        let x = usize::try_from(x.checked_sub(origin_x)?).ok()?;
        let y = usize::try_from(y.checked_sub(origin_y)?).ok()?;
        self.rows().nth(y)?.get(x).copied()
    }

    /// Resolves one stored object using the DS1 crop used to compose this grid.
    pub fn resolve_preset_object_anchor(
        &self,
        grid: &Ds1Grid<'_>,
        ordinal: usize,
        blocking_mask: u8,
    ) -> io::Result<PresetObjectAnchor> {
        let invalid = |reason| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("DS1 object {ordinal}: {reason}"),
            )
        };
        let record = grid.source_object(ordinal).map_err(invalid)?;
        let source = [record.x, record.y];
        if source.iter().any(|&coordinate| coordinate < 0) {
            return Err(invalid("negative source subtile coordinates"));
        }
        let [tile_x, tile_y] = source.map(|coordinate| coordinate as usize / SUBTILES_PER_TILE);
        let [crop_x, crop_y] = grid.bounds();
        if !crop_x.contains(&tile_x) || !crop_y.contains(&tile_y) {
            return Err(invalid("source subtile is outside the crop"));
        }

        let coordinate = |source: i32, crop_start: usize, tile_origin: i32| {
            let tile_offset = i64::from(tile_origin) - crop_start as i64;
            let world = i64::from(source) + tile_offset * SUBTILES_PER_TILE as i64;
            u16::try_from(world)
                .map_err(|_| invalid("world subtile does not fit the world packet coordinates"))
        };
        let position = [
            coordinate(record.x, crop_x.start, self.tile_origin[0])?,
            coordinate(record.y, crop_y.start, self.tile_origin[1])?,
        ];
        let mask = self
            .mask_at_world_subtile(position.map(i64::from))
            .ok_or_else(|| invalid("world subtile is outside the collision grid"))?;
        if mask & blocking_mask != 0 {
            return Err(invalid("world subtile is blocked"));
        }
        Ok(PresetObjectAnchor { position, record })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RoomIdentity {
    pub area: u8,
    pub tile: [u16; 2],
}

impl RoomIdentity {
    pub fn reveal(self) -> d2_gs::d2gs_messages::ServerMessage {
        let [x, y] = self.tile;
        d2_gs::d2gs_messages::ServerMessage::RoomAdd(d2_gs::d2gs_messages::s2c::RoomAdd {
            x,
            y,
            area: self.area,
        })
    }

    pub fn hide(self) -> d2_gs::d2gs_messages::ServerMessage {
        let [x, y] = self.tile;
        d2_gs::d2gs_messages::ServerMessage::RoomRemove(d2_gs::d2gs_messages::s2c::RoomRemove {
            x,
            y,
            area: self.area,
        })
    }
}

/// A checked, complete authored partition, in declaration order.
#[derive(Debug)]
pub struct PreparedRoomTopology {
    area: u8,
    rooms: Vec<RoomRectangle>,
}

#[derive(Debug)]
struct RoomRectangle {
    tile: [u16; 2],
    end: [i64; 2],
}

impl RoomRectangle {
    fn contains_tile(&self, point: [i64; 2]) -> bool {
        (0..2).all(|axis| (i64::from(self.tile[axis])..self.end[axis]).contains(&point[axis]))
    }

    fn overlaps_on(&self, other: &Self, axis: usize) -> bool {
        i64::from(self.tile[axis]) < other.end[axis] && i64::from(other.tile[axis]) < self.end[axis]
    }

    fn near(&self, other: &Self) -> bool {
        self.tile == other.tile
            || (0..2).any(|axis| {
                (self.end[axis] == i64::from(other.tile[axis])
                    || other.end[axis] == i64::from(self.tile[axis]))
                    && self.overlaps_on(other, 1 - axis)
            })
    }

    fn identity(&self, area: u8) -> RoomIdentity {
        RoomIdentity {
            area,
            tile: self.tile,
        }
    }
}

impl PreparedRoomTopology {
    /// Rectangles are half-open tile coordinates relative to the loaded crop.
    /// Without an explicit partition the whole loaded crop defines one room.
    pub fn new(
        collision: &PresetCollisionGrid,
        level_id: u16,
        partition: Option<&[[Range<usize>; 2]]>,
    ) -> io::Result<Self> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let invalid_extent = || invalid("invalid prepared room crop extent".to_owned());
        let invalid_origin =
            || io::Error::other("prepared room does not fit the world packet coordinates");
        let area = u8::try_from(level_id)
            .map_err(|_| io::Error::other("selected town does not fit the room packet area"))?;
        let width = collision.stride / SUBTILES_PER_TILE;
        let height = collision
            .masks
            .len()
            .checked_div(collision.stride)
            .unwrap_or(0)
            / SUBTILES_PER_TILE;
        let mut uncovered = width
            .checked_mul(height)
            .filter(|&size| size != 0)
            .ok_or_else(invalid_extent)?;
        let whole = [0..width, 0..height];
        let partitions = partition.unwrap_or_else(|| slice::from_ref(&whole));
        let origin = collision.tile_origin();
        let world_tile = |axis: usize, offset: usize| {
            i64::try_from(offset)
                .ok()
                .and_then(|offset| i64::from(origin[axis]).checked_add(offset))
                .ok_or_else(invalid_origin)
        };

        let mut rooms: Vec<RoomRectangle> = Vec::new();
        rooms
            .try_reserve_exact(partitions.len())
            .map_err(io::Error::other)?;
        for (index, [x, y]) in partitions.iter().enumerate() {
            if x.is_empty() || y.is_empty() || x.end > width || y.end > height {
                return Err(invalid(format!(
                    "prepared room rectangle {index} is empty or outside the loaded crop"
                )));
            }
            let tile_x = u16::try_from(world_tile(0, x.start)?).map_err(|_| invalid_origin())?;
            let tile_y = u16::try_from(world_tile(1, y.start)?).map_err(|_| invalid_origin())?;
            let room = RoomRectangle {
                tile: [tile_x, tile_y],
                end: [world_tile(0, x.end)?, world_tile(1, y.end)?],
            };
            // Nonempty same-origin rectangles overlap, so this also enforces unique identities.
            if let Some(other) = rooms
                .iter()
                .position(|other| room.overlaps_on(other, 0) && room.overlaps_on(other, 1))
            {
                return Err(invalid(format!(
                    "prepared room rectangles {other} and {index} overlap"
                )));
            }
            let room_area = x.len().checked_mul(y.len()).ok_or_else(invalid_extent)?;
            uncovered = uncovered
                .checked_sub(room_area)
                .ok_or_else(invalid_extent)?;
            rooms.push(room);
        }
        if uncovered != 0 {
            return Err(invalid(
                "prepared room rectangles do not cover the loaded crop".to_owned(),
            ));
        }
        Ok(Self { area, rooms })
    }

    /// Checks the largest packet count for an owner crossing any shared room edge.
    pub fn validate_visibility_delta_limit(&self, max_records: usize) -> io::Result<()> {
        if self.rooms.len() <= max_records {
            return Ok(());
        }

        // Each list contains the distinct adjacent rooms in increasing index order.
        let mut neighbors = Vec::<Vec<usize>>::new();
        neighbors
            .try_reserve_exact(self.rooms.len())
            .map_err(io::Error::other)?;
        neighbors.resize_with(self.rooms.len(), Vec::new);
        for (left, room) in self.rooms.iter().enumerate() {
            for (right, neighbor) in self.rooms.iter().enumerate().skip(left + 1) {
                if room.near(neighbor) {
                    neighbors[left].try_reserve(1).map_err(io::Error::other)?;
                    neighbors[right].try_reserve(1).map_err(io::Error::other)?;
                    neighbors[left].push(right);
                    neighbors[right].push(left);
                }
            }
        }

        for (left, left_neighbors) in neighbors.iter().enumerate() {
            for &right in left_neighbors.iter().skip_while(|&&right| right <= left) {
                let right_neighbors = &neighbors[right];
                // Both endpoints are visible from either room, so omit them.
                let upper_bound = (left_neighbors.len() - 1) + (right_neighbors.len() - 1);
                if upper_bound <= max_records {
                    continue;
                }
                let (smaller, larger) = if left_neighbors.len() <= right_neighbors.len() {
                    (left_neighbors, right_neighbors)
                } else {
                    (right_neighbors, left_neighbors)
                };
                let shared = smaller
                    .iter()
                    .filter(|&room| larger.binary_search(room).is_ok())
                    .count();
                let records = upper_bound - 2 * shared;
                if records > max_records {
                    let from = self.rooms[left].tile;
                    let to = self.rooms[right].tile;
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "prepared room crossing from {from:?} to {to:?} requires {records} visibility records, limit is {max_records}"
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn room_at(&self, world_subtile: [i64; 2]) -> Option<RoomIdentity> {
        let tile = world_subtile.map(|point| point.div_euclid(SUBTILES_PER_TILE as i64));
        self.rooms
            .iter()
            .find(|room| room.contains_tile(tile))
            .map(|room| room.identity(self.area))
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.rooms.iter().any(|room| {
            other
                .rooms
                .iter()
                .any(|candidate| room.overlaps_on(candidate, 0) && room.overlaps_on(candidate, 1))
        })
    }

    /// The center and its positive-length shared-edge neighbors, in declaration order.
    /// An excluded center removes that room's entire neighborhood from the result.
    pub fn visible(
        &self,
        center: RoomIdentity,
        excluding_center: Option<RoomIdentity>,
    ) -> Option<impl Iterator<Item = RoomIdentity> + '_> {
        let room_for = |identity: RoomIdentity| {
            self.rooms
                .iter()
                .find(|room| room.identity(self.area) == identity)
        };
        let center = room_for(center)?;
        let excluded = match excluding_center {
            Some(identity) => Some(room_for(identity)?),
            None => None,
        };
        Some(
            self.rooms
                .iter()
                .filter(move |room| {
                    center.near(room) && !excluded.is_some_and(|excluded| excluded.near(room))
                })
                .map(|room| room.identity(self.area)),
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
pub fn authored_adjacent_room_archives() -> tempfile::TempDir {
    const WIDTH: usize = 24;
    // Version zero order is wall, floor, orientation, tag, shadow.
    let mut ds1 = vec![0; 12 + 5 * WIDTH * 4];
    ds1[4..8].copy_from_slice(&((WIDTH - 1) as u32).to_le_bytes());
    for cell in ds1[12 + WIDTH * 4..12 + 2 * WIDTH * 4].chunks_exact_mut(4) {
        cell.copy_from_slice(&0x0050_0002_u32.to_le_bytes());
    }
    crate::preset_resources::fixtures::authored_character_archives_with_ds1(&ds1)
}

struct TileCollisionStamp<'a> {
    offset: usize,
    masks: &'a [u8; MASKS_PER_TILE],
}

/// Projects source floor, wall and shadow components within a caller-selected
/// DS1 crop. `tile_origin` places the first cell of the crop, while errors use
/// absolute source coordinates. The caller supplies DT1 records with normalized
/// mask rows. This projection uses the declared layer component bits and exact
/// descriptor keys. Every referenced key must resolve to a single descriptor.
pub fn compose_preset_collision(
    grid: &Ds1Grid<'_>,
    tile_origin: [i32; 2],
    descriptors: impl IntoIterator<Item = Dt1CollisionRecord>,
) -> Result<PresetCollisionGrid, PresetCollisionError> {
    let [x_range, y_range] = grid.bounds();
    let (stride, mask_count) = collision_extent(tile_origin, [x_range.len(), y_range.len()])?;

    let mut masks_by_key = HashMap::new();
    for descriptor in descriptors {
        let key = TileCollisionKey::from_descriptor(&descriptor);
        if let Some(existing) = masks_by_key.get_mut(&key) {
            *existing = None;
        } else {
            masks_by_key
                .try_reserve(1)
                .map_err(|_| PresetCollisionError::Allocation("descriptor index"))?;
            masks_by_key.insert(key, Some(descriptor.collision));
        }
    }

    let mut stamps = Vec::new();
    for (local_y, y) in y_range.enumerate() {
        for (local_x, x) in x_range.clone().enumerate() {
            let cell = [x, y];
            let offset = (local_y * SUBTILES_PER_TILE) * stride + local_x * SUBTILES_PER_TILE;
            let read_error = |reason| PresetCollisionError::SourceCell { cell, reason };
            let read = |plane| grid.cell(plane, x, y).map_err(read_error);
            let mut append = |packed: u32, orientation| {
                let key = TileCollisionKey::from_source_cell(packed, orientation);
                let masks = match masks_by_key.get(&key) {
                    Some(Some(masks)) => masks,
                    Some(None) => {
                        return Err(PresetCollisionError::AmbiguousDescriptor { cell, key });
                    }
                    None => return Err(PresetCollisionError::MissingDescriptor { cell, key }),
                };
                stamps
                    .try_reserve(1)
                    .map_err(|_| PresetCollisionError::Allocation("stamps"))?;
                stamps.push(TileCollisionStamp { offset, masks });
                Ok(())
            };

            for floor in 0..grid.floor_layers() {
                let packed = read(Ds1Plane::Floor(floor))?;
                if packed & 0x2 != 0 {
                    append(packed, 0)?;
                }
            }
            for wall in 0..grid.wall_layers() {
                let packed = read(Ds1Plane::Wall(wall))?;
                if packed & 0x1 != 0 {
                    let orientation = grid.orientation(wall, x, y).map_err(read_error)?;
                    append(packed, orientation)?;
                }
            }
            let packed = read(Ds1Plane::Shadow)?;
            if packed & 0x0800_0000 != 0 {
                append(packed, 13)?;
            }
        }
    }

    stamp_collision(tile_origin, stride, mask_count, stamps)
}

/// A checked authored singleton can use the room stream for direct tile components.
pub fn compose_seeded_preset_collision(
    prepared: SeededPreparedCollision,
    tile_origin: [i32; 2],
) -> Result<PresetCollisionGrid, PresetCollisionError> {
    let (inputs, room) = prepared.into_parts();
    if let Some(room) = room {
        // The loader retains declaration order and ascending physical indices.
        let descriptors = inputs
            .dt1
            .iter()
            .flat_map(|(_, records)| records.iter().rev());
        if let Some(collision) = compose_weighted_tile_collision(
            &inputs.grid,
            tile_origin,
            room.extent(),
            descriptors,
            || room.into_tile_seed(),
        )? {
            return Ok(collision);
        }
    }

    compose_preset_collision(
        &inputs.grid,
        tile_origin,
        inputs.dt1.into_iter().flat_map(|(_, records)| records),
    )
}

struct WeightedTileMask<'a> {
    end: i32,
    masks: &'a [u8; MASKS_PER_TILE],
}

pub fn compose_weighted_tile_collision<'a>(
    grid: &Ds1Grid<'_>,
    tile_origin: [i32; 2],
    extent: [usize; 2],
    descriptors: impl Iterator<Item = &'a Dt1CollisionRecord>,
    tile_seed: impl FnOnce() -> Seed,
) -> Result<Option<PresetCollisionGrid>, PresetCollisionError> {
    const MAX_CANDIDATES: usize = 40;
    const ANIMATED: u16 = 0x0100;
    const FALLBACK: TileCollisionKey = TileCollisionKey {
        orientation: 10,
        main: 0,
        sub: 0,
    };

    let [width, height] = extent;
    let (stride, mask_count) = collision_extent(tile_origin, extent)?;
    let mut components = Vec::new();
    let mut masks_by_key: HashMap<_, Vec<WeightedTileMask<'_>>> = HashMap::new();

    // The checked room ends before the terminal padding. Each source plane
    // consumes its entire row-major pass before the next plane starts.
    let planes = (0..grid.floor_layers())
        .map(Ds1Plane::Floor)
        .chain((0..grid.wall_layers()).map(Ds1Plane::Wall))
        .chain([Ds1Plane::Shadow]);
    for plane in planes {
        for y in 0..height {
            for x in 0..width {
                let read_error = |reason| PresetCollisionError::SourceCell {
                    cell: [x, y],
                    reason,
                };
                let packed = grid.cell(plane, x, y).map_err(read_error)?;
                let orientation = match plane {
                    Ds1Plane::Floor(_) if packed & 0x2 != 0 => 0,
                    Ds1Plane::Wall(layer) if packed & 0x1 != 0 => {
                        grid.orientation(layer, x, y).map_err(read_error)?
                    }
                    Ds1Plane::Shadow if packed & 0x0800_0000 != 0 => 13,
                    _ => continue,
                };

                let key = TileCollisionKey::from_source_cell(packed, orientation);
                if !masks_by_key.contains_key(&key) {
                    masks_by_key
                        .try_reserve(1)
                        .map_err(|_| PresetCollisionError::Allocation("descriptor index"))?;
                    masks_by_key.insert(key, Vec::new());
                }
                components
                    .try_reserve(1)
                    .map_err(|_| PresetCollisionError::Allocation("stamps"))?;
                let offset = (y * SUBTILES_PER_TILE) * stride + x * SUBTILES_PER_TILE;
                components.push((key, offset));
            }
        }
    }

    let mut fallback = None;
    for descriptor in descriptors {
        let key = TileCollisionKey::from_descriptor(descriptor);
        if key == FALLBACK && fallback.is_none() {
            fallback = Some(descriptor);
        }
        let Some(masks) = masks_by_key.get_mut(&key) else {
            continue;
        };
        if masks.len() == MAX_CANDIDATES {
            continue;
        }
        let total = masks.last().map_or(0, |mask| mask.end);
        let Some(end) = total.checked_add(descriptor.rarity) else {
            return Ok(None);
        };
        if descriptor.rarity < 0 || descriptor.flags & ANIMATED != 0 {
            return Ok(None);
        }
        masks
            .try_reserve(1)
            .map_err(|_| PresetCollisionError::Allocation("weighted descriptors"))?;
        masks.push(WeightedTileMask {
            end,
            masks: &descriptor.collision,
        });
    }
    // A missing key uses the first fallback in project lookup order. Its
    // rarity never participates in selection or advances the room stream.
    for masks in masks_by_key.values_mut().filter(|masks| masks.is_empty()) {
        let Some(record) = fallback else {
            return Ok(None);
        };
        if record.flags & ANIMATED != 0 || record.rarity < 0 {
            return Ok(None);
        }
        masks
            .try_reserve(1)
            .map_err(|_| PresetCollisionError::Allocation("weighted descriptors"))?;
        masks.push(WeightedTileMask {
            end: 0,
            masks: &record.collision,
        });
    }

    let mut stamps = Vec::new();
    stamps
        .try_reserve_exact(components.len())
        .map_err(|_| PresetCollisionError::Allocation("stamps"))?;

    // Only the checked set above can consume the room stream. Positive totals
    // take one draw even when only one candidate has weight.
    let mut seed = tile_seed();
    for (key, offset) in components {
        let masks = &masks_by_key[&key];
        let total = masks.last().expect("checked nonempty candidate list").end;
        let rank = seed.draw_below(total) as i32;
        let index = if total == 0 {
            0
        } else {
            masks.partition_point(|mask| mask.end <= rank)
        };
        stamps.push(TileCollisionStamp {
            offset,
            masks: masks[index].masks,
        });
    }
    stamp_collision(tile_origin, stride, mask_count, stamps).map(Some)
}

fn collision_extent(
    tile_origin: [i32; 2],
    [width, height]: [usize; 2],
) -> Result<(usize, usize), PresetCollisionError> {
    let stride = subtile_extent(tile_origin[0], width)?;
    let rows = subtile_extent(tile_origin[1], height)?;
    let mask_count = stride
        .checked_mul(rows)
        .ok_or(PresetCollisionError::GridExtent)?;
    Ok((stride, mask_count))
}

fn stamp_collision<'a>(
    tile_origin: [i32; 2],
    stride: usize,
    mask_count: usize,
    stamps: impl IntoIterator<Item = TileCollisionStamp<'a>>,
) -> Result<PresetCollisionGrid, PresetCollisionError> {
    // All candidate sets and destinations have been checked. A destination cell
    // always fits fully in its five-subtile footprint.
    let mut masks = Vec::new();
    masks
        .try_reserve_exact(mask_count)
        .map_err(|_| PresetCollisionError::Allocation("mask grid"))?;
    masks.resize(mask_count, 0);
    for stamp in stamps {
        for (y, row) in stamp.masks.chunks_exact(SUBTILES_PER_TILE).enumerate() {
            let start = stamp.offset + y * stride;
            for (cell, mask) in masks[start..start + SUBTILES_PER_TILE].iter_mut().zip(row) {
                *cell |= mask;
            }
        }
    }
    Ok(PresetCollisionGrid {
        tile_origin,
        stride,
        masks,
    })
}

fn subtile_extent(origin: i32, size: usize) -> Result<usize, PresetCollisionError> {
    let extent = size
        .checked_sub(1)
        .and_then(|last| i64::try_from(last).ok());
    let available = i64::from(i32::MAX) - i64::from(origin);
    if !extent.is_some_and(|last| last <= available) {
        return Err(PresetCollisionError::GridExtent);
    }
    size.checked_mul(SUBTILES_PER_TILE)
        .ok_or(PresetCollisionError::GridExtent)
}

#[cfg(test)]
mod tests {
    use super::super::dt1_record::Dt1CollisionTable;
    use super::*;

    fn generated_collision(
        width: usize,
        height: usize,
        tile_origin: [i32; 2],
    ) -> PresetCollisionGrid {
        PresetCollisionGrid {
            tile_origin,
            stride: width * 5,
            masks: vec![0; width * height * 25],
        }
    }

    #[test]
    fn visibility_limit_checks_one_to_many_crossings_in_both_directions() {
        let grid = generated_collision(2, 5, [0, 0]);
        let mut partition = [
            [0..1, 0..1],
            [0..1, 1..2],
            [0..1, 2..3],
            [0..1, 3..4],
            [0..1, 4..5],
            [1..2, 0..5],
        ];
        for (from, to) in [([0, 0], [1, 0]), ([1, 0], [0, 0])] {
            let topology = PreparedRoomTopology::new(&grid, 1, Some(&partition)).unwrap();
            assert!(topology.validate_visibility_delta_limit(3).is_ok());
            let error = topology.validate_visibility_delta_limit(2).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                error.to_string(),
                format!(
                    "prepared room crossing from {from:?} to {to:?} requires 3 visibility records, limit is 2"
                )
            );
            partition.rotate_right(1);
        }
    }

    #[test]
    fn visibility_limit_accepts_long_strips_with_small_edge_deltas() {
        let grid = generated_collision(12, 1, [0, 0]);
        let mut partition: Vec<_> = (0..12).map(|x| [x..x + 1, 0..1]).collect();
        for (from, to) in [([1, 0], [2, 0]), ([10, 0], [9, 0])] {
            let topology = PreparedRoomTopology::new(&grid, 1, Some(&partition)).unwrap();
            assert!(topology.validate_visibility_delta_limit(2).is_ok());
            assert_eq!(
                topology
                    .validate_visibility_delta_limit(1)
                    .unwrap_err()
                    .to_string(),
                format!(
                    "prepared room crossing from {from:?} to {to:?} requires 2 visibility records, limit is 1"
                )
            );
            partition.reverse();
        }
    }

    #[test]
    fn four_room_crossing_changes_only_the_new_and_departed_neighbor() {
        use d2_gs::d2gs_messages::{ServerMessage, s2c};

        let grid = generated_collision(24, 1, [17, 23]);
        let partition = [[0..6, 0..1], [6..12, 0..1], [12..18, 0..1], [18..24, 0..1]];
        let topology = PreparedRoomTopology::new(&grid, 1, Some(&partition)).unwrap();
        let identity = |x| RoomIdentity {
            area: 1,
            tile: [x, 23],
        };
        let [a, b, c, d] = [17, 23, 29, 35].map(identity);
        assert_eq!(topology.room_at([144, 117]), Some(b));
        assert_eq!(topology.room_at([145, 117]), Some(c));
        assert_eq!(topology.room_at([204, 119]), Some(d));
        for point in [[84, 117], [205, 117], [145, 114], [145, 120]] {
            assert_eq!(topology.room_at(point), None);
        }
        assert_eq!(
            topology.visible(b, None).unwrap().collect::<Vec<_>>(),
            [a, b, c]
        );
        assert_eq!(
            topology.visible(c, None).unwrap().collect::<Vec<_>>(),
            [b, c, d]
        );

        let crossing = |from, to| {
            let added = topology.visible(to, Some(from)).unwrap().map(|room| {
                let [x, y] = room.tile;
                ServerMessage::RoomAdd(s2c::RoomAdd {
                    x,
                    y,
                    area: room.area,
                })
                .encode()
            });
            let removed = topology.visible(from, Some(to)).unwrap().map(|room| {
                let [x, y] = room.tile;
                ServerMessage::RoomRemove(s2c::RoomRemove {
                    x,
                    y,
                    area: room.area,
                })
                .encode()
            });
            added.chain(removed).collect::<Vec<_>>()
        };
        assert_eq!(
            crossing(b, c),
            [
                vec![0x07, 0x23, 0, 0x17, 0, 1],
                vec![0x08, 0x11, 0, 0x17, 0, 1]
            ]
        );
        assert_eq!(
            crossing(c, b),
            [
                vec![0x07, 0x11, 0, 0x17, 0, 1],
                vec![0x08, 0x23, 0, 0x17, 0, 1]
            ]
        );
        assert!(crossing(b, b).is_empty());
    }

    #[test]
    fn rejects_empty_overlapping_gapped_and_outside_room_partitions() {
        let grid = generated_collision(24, 1, [17, 23]);
        let error = |partition: &[[Range<usize>; 2]]| {
            PreparedRoomTopology::new(&grid, 1, Some(partition))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error(&[]),
            "prepared room rectangles do not cover the loaded crop"
        );
        assert_eq!(
            error(&[[0..6, 0..1], [7..24, 0..1]]),
            "prepared room rectangles do not cover the loaded crop"
        );
        // Areas sum to the grid area, but one tile is covered twice and another is missing.
        assert_eq!(
            error(&[[0..13, 0..1], [12..23, 0..1]]),
            "prepared room rectangles 0 and 1 overlap"
        );
        assert_eq!(
            error(&[[0..24, 0..1], [0..24, 0..1]]),
            "prepared room rectangles 0 and 1 overlap"
        );
        for room in [[0..0, 0..1], [0..25, 0..1], [0..24, 0..2]] {
            assert_eq!(
                error(&[room]),
                "prepared room rectangle 0 is empty or outside the loaded crop"
            );
        }
    }

    #[test]
    fn derives_wire_safe_identities_and_keeps_singleton_coverage() {
        let grid = generated_collision(2, 1, [17, 23]);
        let scope = PreparedRoomTopology::new(&grid, 1, None).unwrap();
        let room = scope.room_at([94, 119]).unwrap();
        assert_eq!(
            room,
            RoomIdentity {
                area: 1,
                tile: [17, 23]
            }
        );
        assert_eq!(
            scope.visible(room, None).unwrap().collect::<Vec<_>>(),
            [room]
        );
        let wrong_area = RoomIdentity { area: 2, ..room };
        let unknown_room = RoomIdentity {
            tile: [18, 23],
            ..room
        };
        assert!(scope.visible(wrong_area, None).is_none());
        assert!(scope.visible(room, Some(unknown_room)).is_none());
        assert_eq!(
            PreparedRoomTopology::new(&grid, 256, None)
                .unwrap_err()
                .to_string(),
            "selected town does not fit the room packet area"
        );
        for (grid, partition) in [
            (generated_collision(2, 1, [-1, 23]), None),
            (
                generated_collision(2, 1, [65_535, 23]),
                Some([[0..1, 0..1], [1..2, 0..1]]),
            ),
        ] {
            assert_eq!(
                PreparedRoomTopology::new(&grid, 1, partition.as_ref().map(|p| p.as_slice()))
                    .unwrap_err()
                    .to_string(),
                "prepared room does not fit the world packet coordinates"
            );
        }
    }

    #[test]
    fn visible_rooms_keep_declaration_order_and_exclude_corner_contact() {
        let grid = generated_collision(2, 2, [17, 23]);
        let partition = [[0..1, 1..2], [1..2, 1..2], [1..2, 0..1], [0..1, 0..1]];
        let topology = PreparedRoomTopology::new(&grid, 1, Some(&partition)).unwrap();
        let center = topology.room_at([85, 115]).unwrap();
        assert_eq!(
            topology
                .visible(center, None)
                .unwrap()
                .map(|room| room.tile)
                .collect::<Vec<_>>(),
            [[17, 24], [18, 23], [17, 23]]
        );
    }

    const GRID_WIDTH: usize = 3;
    const GRID_HEIGHT: usize = 2;
    const CELLS: usize = GRID_WIDTH * GRID_HEIGHT;

    fn ds1_fixture() -> Vec<u8> {
        let mut wall = [0; CELLS];
        wall[1] = 0x0720_c501;
        let mut orientation = [0; CELLS];
        orientation[1] = 2;
        let mut floor = [0; CELLS];
        floor[0] = 0x03f0_ff02;
        floor[1] = 0x0320_c502;
        let mut shadow = [0; CELLS];
        shadow[5] = 0x0850_0000;
        // v18, stored maximum X and Y, act, tag, dependencies, walls, floors.
        [18_u32, 2, 1, 0, 0, 0, 1, 1]
            .into_iter()
            .chain(wall)
            .chain(orientation)
            .chain(floor)
            .chain(shadow)
            .chain([0]) // no objects
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    fn dt1_fixture(tiles: &[([i32; 3], [u8; MASKS_PER_TILE])]) -> Vec<u8> {
        let mut bytes = vec![0; 276 + tiles.len() * 96];
        for (at, value) in [(0, 7), (4, 6), (268, tiles.len() as i32), (272, 276)] {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (record, (key, disk_masks)) in bytes[276..].chunks_exact_mut(96).zip(tiles) {
            for (word, value) in record[20..32].chunks_exact_mut(4).zip(key) {
                word.copy_from_slice(&value.to_le_bytes());
            }
            record[40..65].copy_from_slice(disk_masks);
        }
        bytes
    }

    fn weighted_floor_source() -> Vec<u8> {
        const CELLS: usize = 9;
        // A 2x2 logical room in a v18 backing grid with terminal padding.
        [18_u32, 2, 2, 0, 0, 0, 1, 2]
            .into_iter()
            .chain([0; CELLS]) // wall
            .chain([0; CELLS]) // orientation
            .chain([0x0050_e102, 0x0050_e202, 0, 0x0050_e302, 0, 0, 0, 0, 0])
            .chain([0x0050_e302, 0, 0, 0, 0, 0, 0, 0, 0])
            .chain([0; CELLS]) // shadow
            .chain([0]) // no objects
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    fn weighted_dt1_project(tiles: &[(i32, u16, i32, u8)]) -> Vec<Dt1CollisionRecord> {
        let records: Vec<_> = tiles
            .iter()
            .map(|&(sub, flags, rarity, mask)| ([0, 5, sub], flags, rarity, [mask; MASKS_PER_TILE]))
            .collect();
        weighted_dt1_records(&records)
    }

    fn weighted_dt1_records(
        tiles: &[([i32; 3], u16, i32, [u8; MASKS_PER_TILE])],
    ) -> Vec<Dt1CollisionRecord> {
        let masks: Vec<_> = tiles
            .iter()
            .map(|&(key, _, _, masks)| (key, masks))
            .collect();
        let mut bytes = dt1_fixture(&masks);
        for (record, &(_, flags, rarity, _)) in bytes[276..].chunks_exact_mut(96).zip(tiles) {
            record[6..8].copy_from_slice(&flags.to_le_bytes());
            record[32..36].copy_from_slice(&rarity.to_le_bytes());
        }
        Dt1CollisionTable::parse(&bytes).unwrap().iter().collect()
    }

    #[test]
    fn weighted_floors_clip_project_order_and_preserve_layer_draws() {
        let source = weighted_floor_source();
        let grid = Ds1Grid::parse(&source).unwrap().crop(0..2, 0..2).unwrap();

        let mut first = vec![(0xe1, 0, 0, 0x80); 39];
        first[38].3 = 0x01;
        first.extend([
            (0xe2, 0, 1, 0x02),
            (0xe3, 0, 2, 0x08),
            (0xe3, 0, 0, 0x10),
            (0xe3, 0, 3, 0x04),
        ]);
        let projects = [
            weighted_dt1_project(&first),
            // Lookup fills the last slot with physical record 1. The
            // unsupported traits at physical record 0 are beyond the cap.
            weighted_dt1_project(&[(0xe1, 0x0100, -1, 0xff), (0xe1, 0, 0, 0x40)]),
        ];
        let descriptors = || projects.iter().flat_map(|records| records.iter().rev());
        let collision =
            compose_weighted_tile_collision(&grid, [-2, 3], [2, 2], descriptors(), || {
                Seed::from_words(4, 666)
            })
            .unwrap()
            .unwrap();

        // The zero total draws nothing. The singleton consumes ab1a45ae.
        // The two weighted draws then have ranks 3 and 4 (bound 5).
        assert_eq!(collision.mask_at_world_subtile([-10, 15]), Some(0x09));
        assert_eq!(collision.mask_at_world_subtile([-5, 15]), Some(0x02));
        assert_eq!(collision.mask_at_world_subtile([-10, 20]), Some(0x08));
        assert_eq!(collision.mask_at_world_subtile([-5, 20]), Some(0));
        assert_eq!(collision.mask_at_world_subtile([0, 15]), None);

        assert!(matches!(
            compose_preset_collision(&grid, [-2, 3], projects.into_iter().flatten()),
            Err(PresetCollisionError::AmbiguousDescriptor { cell: [0, 0], .. }),
        ));
    }

    #[test]
    fn weighted_floor_uses_first_fallback_without_a_rarity_draw() {
        // A missing floor precedes two ordinary weighted choices.
        let mut floor = [0_u32; 20];
        floor[6..9].copy_from_slice(&[0x0060_0002, 0x0050_0002, 0x0050_0002]);
        let source: Vec<_> = [7_u32, 4, 3, 0, 0]
            .into_iter()
            .chain(floor)
            .chain([0; 20]) // shadow
            .chain([0]) // no objects
            .flat_map(u32::to_le_bytes)
            .collect();
        let grid = Ds1Grid::parse(&source).unwrap();
        assert!(grid.is_padded_direct_tile_room([4, 3]));
        let grid = grid.crop(0..4, 0..3).unwrap();
        let mut projects = [
            weighted_dt1_records(&[
                ([10, 0, 0], 0, 1, [0x01; MASKS_PER_TILE]),
                ([10, 0, 0], 0, 7, [0x02; MASKS_PER_TILE]),
            ]),
            weighted_dt1_records(&[
                ([0, 5, 0], 0, 2, [0x04; MASKS_PER_TILE]),
                ([0, 5, 0], 0, 3, [0x08; MASKS_PER_TILE]),
                ([10, 0, 0], 0, 1, [0x10; MASKS_PER_TILE]),
            ]),
        ];
        let descriptors = projects.iter().flat_map(|records| records.iter().rev());
        let collision = compose_weighted_tile_collision(&grid, [0, 0], [4, 3], descriptors, || {
            Seed::from_words(4, 666)
        })
        .unwrap()
        .unwrap();
        // The first project's last physical fallback wins. The two exact
        // matches still receive the first and second ranks, 0 and 3 of 5.
        assert_eq!(collision.mask_at_world_subtile([5, 5]), Some(0x02));
        assert_eq!(collision.mask_at_world_subtile([10, 5]), Some(0x08));
        assert_eq!(collision.mask_at_world_subtile([15, 5]), Some(0x04));

        // An unsupported first fallback cannot be skipped for a later one.
        projects[0][1].flags = 0x0100;
        let descriptors = projects.iter().flat_map(|records| records.iter().rev());
        assert!(
            compose_weighted_tile_collision(&grid, [0, 0], [4, 3], descriptors, || {
                panic!("an animated fallback must leave the room stream unconsumed")
            })
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            compose_preset_collision(&grid, [0, 0], projects.into_iter().flatten()),
            Err(PresetCollisionError::MissingDescriptor { cell: [1, 1], .. }),
        ));
    }

    #[test]
    fn rejects_missing_or_unsupported_weighted_candidates_before_taking_seed() {
        let source = weighted_floor_source();
        let grid = Ds1Grid::parse(&source).unwrap().crop(0..2, 0..2).unwrap();
        let initial = [(0xe1, 0, 0, 1), (0xe2, 0, 1, 2)];
        for extra in [
            vec![],
            vec![(0xe3, 0x0100, 0, 4)],
            vec![(0xe3, 0, -1, 4)],
            vec![(0xe3, 0, i32::MAX, 4), (0xe3, 0, 1, 8)],
        ] {
            let tiles: Vec<_> = initial.into_iter().chain(extra).collect();
            let project = weighted_dt1_project(&tiles);
            let result = compose_weighted_tile_collision(
                &grid,
                [0, 0],
                [2, 2],
                project.iter().rev(),
                || panic!("unsupported candidates must leave the room stream unconsumed"),
            )
            .unwrap();
            assert!(result.is_none());
        }
    }

    #[test]
    fn weighted_direct_planes_select_in_source_order_before_combining_masks() {
        const STORED_WIDTH: usize = 6;
        const CELLS: usize = STORED_WIDTH * 5;
        let mut wall = [0; CELLS];
        let mut orientation = [0; CELLS];
        let mut floor = [0; CELLS];
        let mut shadow = [0; CELLS];
        let cell = |x: usize, y: usize| y * STORED_WIDTH + x;
        let key = |main: u32, sub: u32| (main << 20) | (sub << 8);
        for (x, y, main, tile_type) in [(1, 1, 5, 1), (3, 1, 5, 2), (2, 2, 5, 1)] {
            wall[cell(x, y)] = key(main, 9) | 0x1;
            orientation[cell(x, y)] = tile_type;
        }
        for (x, y, main) in [(3, 1, 5), (2, 2, 7), (1, 3, 9)] {
            floor[cell(x, y)] = key(main, 9) | 0x2;
        }
        shadow[cell(3, 1)] = key(5, 9) | 0x0800_0000;
        let source: Vec<_> = [7_u32, 5, 4, 0, 1]
            .into_iter()
            .chain(wall)
            .chain(orientation)
            .chain(floor)
            .chain(shadow)
            .chain([0]) // no objects
            .flat_map(u32::to_le_bytes)
            .collect();
        let grid = Ds1Grid::parse(&source).unwrap().crop(0..5, 0..4).unwrap();

        let project = |tiles: &[([i32; 3], i32, u8)]| {
            let records: Vec<_> = tiles
                .iter()
                .map(|&(key, rarity, marker)| {
                    let mut masks = [0; MASKS_PER_TILE];
                    masks[6] = marker; // Disk row 1 is normalized to row 3.
                    (key, 0, rarity, masks)
                })
                .collect();
            weighted_dt1_records(&records)
        };
        let projects = [
            project(&[
                ([0, 5, 9], 2, 0x02),
                ([0, 5, 9], 1, 0x01),
                ([0, 7, 9], 0, 0x40),
                ([0, 7, 9], 0, 0x04),
                ([0, 9, 9], 1, 0x08),
                ([1, 5, 9], 2, 0x10),
                ([2, 5, 9], 1, 0x40),
                ([13, 5, 9], 2, 0x80),
                ([13, 5, 9], 1, 0x08),
            ]),
            project(&[([1, 5, 9], 3, 0x20)]),
        ];
        let descriptors = || projects.iter().flat_map(|records| records.iter().rev());
        let origin = [17, 23];

        // Full planes consume F, zero, floor singleton, W, wall singleton,
        // repeated W, S. The independent room traces give F/W/W/S ranks
        // 2/0/4/1 and 0/4/1/0, respectively.
        for (low, expected) in [
            (0xfc63_49e7, [0xc2, 0x24, 0x10, 0x08]),
            (0x82d5_c1a0, [0x49, 0x14, 0x20, 0x08]),
        ] {
            let collision =
                compose_weighted_tile_collision(&grid, origin, [5, 4], descriptors(), || {
                    Seed::from_words(low, 666)
                })
                .unwrap()
                .unwrap();
            for (point, mask) in [[101, 123], [96, 128], [91, 123], [91, 133]]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(collision.mask_at_world_subtile(point), Some(mask));
            }
            assert_eq!(collision.mask_at_world_subtile([101, 121]), Some(0));
            assert_eq!(collision.mask_at_world_subtile([110, 115]), None);
        }

        let without_shadow = descriptors().filter(|record| record.orientation != 13);
        assert!(
            compose_weighted_tile_collision(&grid, origin, [5, 4], without_shadow, || {
                panic!("a missing shadow must leave the room stream unconsumed")
            })
            .unwrap()
            .is_none()
        );
        assert!(matches!(
            compose_preset_collision(&grid, origin, projects.into_iter().flatten()),
            Err(PresetCollisionError::AmbiguousDescriptor { cell: [1, 1], .. }),
        ));
    }

    #[test]
    fn weighted_direct_planes_consume_every_declared_plane_in_order() {
        const STORED_WIDTH: usize = 4;
        // v16 stores four wall/orientation pairs, two floors, then shadow.
        let mut planes = [[0_u32; STORED_WIDTH * STORED_WIDTH]; 11];
        for (plane, x, y, packed) in [
            (0, 2, 1, 0x0050_0901), // W0
            (1, 2, 1, 1),
            (2, 1, 1, 0x0050_0901), // W1
            (3, 1, 1, 2),
            (4, 2, 2, 0x0050_0901), // W2
            (5, 2, 2, 1),
            (6, 1, 2, 0x0060_0901), // W3
            (7, 1, 2, 2),
            (8, 2, 1, 0x0050_0902),  // F0
            (9, 1, 1, 0x0050_0902),  // F1
            (10, 1, 1, 0x0850_0900), // Shadow
        ] {
            planes[plane][y * STORED_WIDTH + x] = packed;
        }
        let source: Vec<_> = [16_u32, 3, 3, 0, 0, 0, 4, 2]
            .into_iter()
            .chain(planes.into_iter().flatten())
            .chain([0, 0]) // no objects or paths
            .flat_map(u32::to_le_bytes)
            .collect();
        let grid = Ds1Grid::parse(&source).unwrap();
        assert!(grid.is_padded_direct_tile_room([3, 3]));
        let grid = grid.crop(0..3, 0..3).unwrap();

        // Records are stored opposite the exact-key lookup order.
        let records = [
            ([0, 5, 9], 2, 0x02),
            ([0, 5, 9], 1, 0x01),
            ([1, 5, 9], 3, 0x08),
            ([1, 5, 9], 2, 0x04),
            ([2, 5, 9], 1, 0x10),
            ([2, 6, 9], 2, 0x40),
            ([2, 6, 9], 1, 0x20),
            ([13, 5, 9], 1, 0x20),
            ([13, 5, 9], 4, 0x80),
        ]
        .map(|(key, rarity, marker)| {
            let mut masks = [0; MASKS_PER_TILE];
            masks[6] = marker; // Disk (1, 1) becomes (1, 3).
            (key, 0, rarity, masks)
        });
        let project = weighted_dt1_records(&records);
        let points = [[96, 123], [91, 123], [96, 128], [91, 128]];
        // F0, F1, W0, W1, W2, W3, shadow. Each plane contributes to
        // the checked bytes, and the W1 singleton advances the stream.
        // Across these three seeds, any swap of two plane positions changes
        // at least one expected byte.
        for (low, expected) in [
            (0xfc63_49e7, [0x06_u8, 0x92, 0x08, 0x40]),
            (0x82d5_c1a0, [0x09, 0x32, 0x04, 0x20]),
            (7, [0x06, 0x91, 0x04, 0x20]),
        ] {
            let collision = compose_weighted_tile_collision(
                &grid,
                [17, 23],
                [3, 3],
                project.iter().rev(),
                || Seed::from_words(low, 666),
            )
            .unwrap()
            .unwrap();
            assert_eq!(
                points.map(|point| collision.mask_at_world_subtile(point)),
                expected.map(Some),
                "room seed {low:08x}",
            );
            assert_eq!(collision.mask_at_world_subtile([91, 121]), Some(0));
            assert_eq!(collision.mask_at_world_subtile([100, 115]), None);
        }
    }

    #[test]
    fn resolves_selected_ds1_object_anchors_in_an_off_origin_crop() {
        let records = [
            [6, -12, 12, 6, -2],
            [1, 21, 5, 5, 0],
            [2, 22, 14, 9, 0],
            [3, 23, 15, 9, 0],
            [4, 24, 14, 10, 0],
            [5, 25, 4, 5, 0],
            [6, 26, 5, 4, 0],
            [7, 27, -1, 5, 0],
            [8, 28, 5, i32::MIN, 0],
            [9, 29, i32::MAX, 5, 0],
        ];
        let mut source = ds1_fixture();
        source.truncate(source.len() - 4);
        source.extend((records.len() as i32).to_le_bytes());
        source.extend(records.into_iter().flatten().flat_map(i32::to_le_bytes));
        let grid = Ds1Grid::parse(&source).unwrap().crop(1..3, 1..2).unwrap();

        // DT1 stores rows bottom first. Source (12,6) lands at column 2, row 1 of its tile.
        let mut disk_masks = [0; MASKS_PER_TILE];
        disk_masks[17] = 0x20;
        let dt1 = dt1_fixture(&[([13, 5, 0], disk_masks)]);
        let descriptors = Dt1CollisionTable::parse(&dt1).unwrap();
        let compose = |origin| compose_preset_collision(&grid, origin, descriptors.iter()).unwrap();
        let collision = compose([17, 23]);

        let anchor = collision
            .resolve_preset_object_anchor(&grid, 0, 0x40)
            .unwrap();
        assert_eq!(anchor.position, [92, 116]);
        assert_eq!(
            anchor.record,
            Ds1ObjectRecord {
                kind: 6,
                id: -12,
                x: 12,
                y: 6,
                flags: Some(-2)
            }
        );
        for (ordinal, expected) in [(1, [85, 115]), (2, [94, 119])] {
            let anchor = collision
                .resolve_preset_object_anchor(&grid, ordinal, 0)
                .unwrap();
            assert_eq!(anchor.position, expected);
        }
        for (ordinal, mask, cause) in [
            (0, 0x20, "world subtile is blocked"),
            (3, 0, "source subtile is outside the crop"),
            (4, 0, "source subtile is outside the crop"),
            (5, 0, "source subtile is outside the crop"),
            (6, 0, "source subtile is outside the crop"),
            (7, 0, "negative source subtile coordinates"),
            (8, 0, "negative source subtile coordinates"),
            (9, 0, "source subtile is outside the crop"),
            (10, 0, "DS1 object index out of range"),
        ] {
            let error = collision
                .resolve_preset_object_anchor(&grid, ordinal, mask)
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(error.to_string(), format!("DS1 object {ordinal}: {cause}"));
        }

        let high_x = compose([13_107, 23]);
        let limit = high_x.resolve_preset_object_anchor(&grid, 1, 0).unwrap();
        assert_eq!(limit.position, [u16::MAX, 115]);
        for (collision, ordinal) in [
            (high_x, 0),
            (compose([17, 13_107]), 0),
            (compose([-1, 23]), 1),
        ] {
            let error = collision
                .resolve_preset_object_anchor(&grid, ordinal, 0)
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "DS1 object {ordinal}: world subtile does not fit the world packet coordinates"
                )
            );
        }

        let short = generated_collision(1, 1, [17, 23]);
        assert_eq!(
            short
                .resolve_preset_object_anchor(&grid, 0, 0)
                .unwrap_err()
                .to_string(),
            "DS1 object 0: world subtile is outside the collision grid"
        );
    }

    #[test]
    fn keeps_legacy_object_record_diagnostics_at_the_anchor_boundary() {
        let bytes = |words: &[i32]| {
            words
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect::<Vec<_>>()
        };
        let legacy = bytes(&[5, 0, 0, 0, 0, 0, 0, 1, -3, 600, 4, 0]);
        let grid = Ds1Grid::parse(&legacy).unwrap();
        let collision = compose_preset_collision(&grid, [17, 23], []).unwrap();
        let anchor = collision.resolve_preset_object_anchor(&grid, 0, 0).unwrap();
        assert_eq!(anchor.position, [89, 115]);
        assert_eq!(
            anchor.record,
            Ds1ObjectRecord {
                kind: -3,
                id: 600,
                x: 4,
                y: 0,
                flags: None
            }
        );
        let index = usize::MAX;
        assert_eq!(
            collision
                .resolve_preset_object_anchor(&grid, index, 0)
                .unwrap_err()
                .to_string(),
            format!("DS1 object {index}: DS1 object index out of range")
        );

        let absent = bytes(&[1, 0, 0, 0, 0, 0, 0, 0]);
        let grid = Ds1Grid::parse(&absent).unwrap();
        let collision = compose_preset_collision(&grid, [17, 23], []).unwrap();
        assert_eq!(
            collision
                .resolve_preset_object_anchor(&grid, 0, 0)
                .unwrap_err()
                .to_string(),
            "DS1 object 0: DS1 object table absent"
        );
        assert_eq!(
            Ds1Grid::parse(&legacy[..legacy.len() - 1]).unwrap_err(),
            "truncated DS1 object table"
        );
        assert_eq!(
            Ds1Grid::parse(&bytes(&[19, 0, 0, 0, 0, 0])).unwrap_err(),
            "unsupported DS1 layout version"
        );
    }

    #[test]
    fn projects_exact_descriptors_in_a_cropped_source_grid() {
        let source = ds1_fixture();
        let grid = Ds1Grid::parse(&source).unwrap().crop(1..3, 0..2).unwrap();
        let mut floor = [0; MASKS_PER_TILE];
        floor[20] = 0x01;
        floor[24] = 0x02;
        floor[11] = 0x08;
        floor[0] = 0x04;
        floor[4] = 0x08;
        let mut wall = [0; MASKS_PER_TILE];
        wall[20] = 0x80;
        wall[24] = 0x40;
        wall[11] = 0x08;
        wall[0] = 0x20;
        wall[4] = 0x10;
        let mut shadow = [0; MASKS_PER_TILE];
        shadow[22] = 0x10;
        let decoy = [0xff; MASKS_PER_TILE];
        let records = dt1_fixture(&[
            ([2, 50, 5], decoy),
            ([2, 114, 197], decoy),
            ([258, 50, 197], decoy),
            ([2, 50, 453], decoy),
            ([2, 50, 5], decoy), // unreferenced duplicate
            ([0, 50, 197], floor),
            ([2, 50, 197], wall),
            ([13, 5, 0], shadow),
        ]);
        let table = Dt1CollisionTable::parse(&records).unwrap();
        let collision = compose_preset_collision(&grid, [-3, 7], table.iter()).unwrap();
        assert_eq!(collision.tile_origin(), [-3, 7]);
        assert_eq!(collision.rows().len(), 10);
        assert_eq!(collision.rows().next().unwrap().len(), 10);
        let masks: Vec<_> = collision.rows().flatten().copied().collect();
        let mut expected = [0; 100];
        for (index, mask) in [
            (0, 0x81),
            (4, 0x42),
            (21, 0x08),
            (40, 0x24),
            (44, 0x18),
            (57, 0x10),
        ] {
            expected[index] = mask;
        }
        assert_eq!(masks, expected);

        for (position, mask) in [
            ([-15, 35], Some(0x81)),
            ([-11, 35], Some(0x42)),
            ([-14, 37], Some(0x08)),
            ([-8, 40], Some(0x10)),
            ([-10, 35], Some(0)),
            ([-6, 44], Some(0)),
            ([-16, 36], None),
            ([-5, 35], None),
            ([-15, 34], None),
            ([-15, 45], None),
            ([i64::MAX, 35], None),
            ([i64::MIN, 35], None),
            ([-15, i64::MAX], None),
            ([-15, i64::MIN], None),
        ] {
            assert_eq!(
                collision.mask_at_world_subtile(position),
                mask,
                "{position:?}"
            );
        }
    }

    #[test]
    fn reports_referenced_missing_and_duplicate_keys_at_source_coordinates() {
        let source = ds1_fixture();
        let grid = Ds1Grid::parse(&source).unwrap().crop(1..2, 0..1).unwrap();
        let records = dt1_fixture(&[([0, 50, 197], [0; MASKS_PER_TILE])]);
        let floor = Dt1CollisionTable::parse(&records).unwrap();
        let missing = compose_preset_collision(&grid, [i32::MAX, i32::MIN], floor.iter());
        assert!(matches!(
            missing,
            Err(PresetCollisionError::MissingDescriptor {
                cell: [1, 0],
                key: TileCollisionKey {
                    orientation: 2,
                    main: 50,
                    sub: 197
                }
            })
        ));

        let records = dt1_fixture(&[([2, 50, 197], [0; MASKS_PER_TILE])]);
        let wall = Dt1CollisionTable::parse(&records).unwrap();
        let ambiguous = compose_preset_collision(
            &grid,
            [0, 0],
            floor.iter().chain(wall.iter()).chain(wall.iter()),
        );
        assert!(matches!(
            ambiguous,
            Err(PresetCollisionError::AmbiguousDescriptor {
                cell: [1, 0],
                key: TileCollisionKey {
                    orientation: 2,
                    main: 50,
                    sub: 197
                }
            })
        ));
    }

    #[test]
    fn checks_destination_extent_before_resolving_descriptors() {
        let source = ds1_fixture();
        let grid = Ds1Grid::parse(&source).unwrap().crop(1..3, 0..1).unwrap();
        assert!(matches!(
            compose_preset_collision(&grid, [i32::MAX, i32::MIN], []),
            Err(PresetCollisionError::GridExtent)
        ));
    }

    #[test]
    fn queries_a_one_tile_crop_at_signed_tile_limits() {
        let source = ds1_fixture();
        let grid = Ds1Grid::parse(&source).unwrap().crop(2..3, 0..1).unwrap();
        let collision = compose_preset_collision(&grid, [i32::MIN, i32::MAX], []).unwrap();
        assert_eq!(collision.tile_origin(), [i32::MIN, i32::MAX]);
        let x = -10_737_418_240;
        let y = 10_737_418_235;
        assert_eq!(collision.mask_at_world_subtile([x, y]), Some(0));
        assert_eq!(collision.mask_at_world_subtile([x + 4, y + 4]), Some(0));
        assert_eq!(collision.mask_at_world_subtile([x + 5, y]), None);
        assert_eq!(collision.mask_at_world_subtile([x, y + 5]), None);
    }
}
