//! Static room tiles and collision for the checked same-level preset path.

use std::io;

use crate::shared::Shared;

use crate::{ds1_header::Ds1Plane, seed::Seed};

use super::{
    RoomPlan, TownRooms,
    entry::SameLevelNearRooms,
    invalid_data,
    super::moor_border::room_tiles::{WARP_CACHE_OFFSETS, WarpRow, direction, find_warp_row},
};

mod activation;
pub mod cold_room;
mod projects;

pub(crate) use projects::{RoomTileProjects, TileDescriptor};

const SUBTILES_PER_TILE: usize = 5;
const WALL: u32 = 0x1;
const FLOOR: u32 = 0x2;
const LINK: u32 = 0x4;
const SHADOW: u32 = 0x0800_0000;
const SPECIAL: u32 = 0x8000_0000;
const DIRECTION_BOTH: i32 = 0x62;
/// Level IDs with tile-triggered preset entries.
const PRESET_TYPE_LEVELS: [i32; 37] = [
    0x1c, 0x1d, 0x1e, 0x1f, 0x1a, 0x1b, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x33, 0x34, 0x35, 0x36,
    0x37, 0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x3e, 0x3f,
    0x40, 0x6d, 0x6f, 0x70, 0x75,
];

#[derive(Clone, Debug)]
pub(crate) struct RealizedTile {
    pub(crate) world_tile: [i32; 2],
    pub(crate) orientation: i32,
    pub(crate) descriptor: TileDescriptor,
    pub(crate) whole_tile_mask: u16,
    /// DT1 bytes in world Y/X order, before applying the tile-wide flag bits.
    pub(crate) subtile_masks: [u8; 25],
}

#[derive(Clone, Debug)]
pub struct RealizedRoomTiles {
    pub(crate) room_index: usize,
    pub(crate) floors: Vec<RealizedTile>,
    pub(crate) walls: Vec<RealizedTile>,
    pub(crate) roofs: Vec<RealizedTile>,
    /// Room seed after tile selection and before active room allocation.
    pub(crate) post_tile_seed: Seed,
    /// Warp presets in reverse creation order as (type 5, LvlWarp ID, mode 0, room subtile x, y).
    pub units: Vec<[i32; 5]>,
    /// Warp rows resolved by tile direction.
    pub warp_nodes: Vec<WarpRow>,
    origin: [i32; 2],
    size: [i32; 2],
    map_links: MapLinks,
}

impl RealizedRoomTiles {
    /// World tile positions on the room's map-link chains (floors, then walls and roofs).
    pub fn linked_positions(&self) -> Vec<[i32; 2]> {
        [true, false]
            .into_iter()
            .flat_map(|floor| self.map_links.group(floor))
            .map(|node| self.tile(node.tile).world_tile)
            .collect()
    }

    fn has_active_room(&self) -> bool {
        !self.floors.is_empty() || !self.walls.is_empty()
    }

    /// Neighbor collision inputs for floors, walls and roofs include the subtile origin, DT1 bytes
    /// and tile-wide mask. A roof-only room has no active grid and contributes nothing.
    pub fn collision_tiles(&self) -> Vec<([i32; 2], [u8; 25], u16)> {
        if !self.has_active_room() {
            return Vec::new();
        }
        self.floors
            .iter()
            .chain(&self.walls)
            .chain(&self.roofs)
            .map(|tile| (tile.world_tile.map(|axis| axis * SUBTILES_PER_TILE as i32), tile.subtile_masks, tile.whole_tile_mask))
            .collect()
    }
}

/// Collision change for an existing room. Resolve the active grid that owns this world tile before
/// applying it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkedTileCollisionUpdate {
    pub tile_owner: usize,
    pub world_tile: [i32; 2],
    pub removed_masks: [u8; 25],
    pub added_masks: [u8; 25],
}

/// Ordered same-level tile activation for one checked Act I room plan.
pub struct RoomTileActivation<'a> {
    town: Shared<'a, TownRooms>,
    projects: Shared<'a, RoomTileProjects>,
    realized: Vec<Option<activation::ActivatedRoom>>,
    collision_updates: Vec<LinkedTileCollisionUpdate>,
}

#[derive(Debug)]
pub struct RoomCollisionGrid {
    pub(crate) room_index: usize,
    /// World subtile origin and dimensions. Cells use Y/X order.
    pub origin: [i32; 2],
    pub extent: [usize; 2],
    pub cells: Vec<u16>,
    pub(crate) cross_level_vis_mask: u8,
}

impl RoomCollisionGrid {
    /// Gate consumers that need collision from the complete neighborhood.
    pub(crate) fn require_complete(self) -> io::Result<Self> {
        if self.cross_level_vis_mask != 0 {
            return Err(unsupported(
                "Act I collision with pending cross-level Vis links",
            ));
        }
        Ok(self)
    }
}

impl TownRooms {
    /// Realizes a room independently when its map links need no neighbor activation state.
    pub(crate) fn realize_room_tiles(
        &self,
        projects: &RoomTileProjects,
        room_index: usize,
    ) -> io::Result<RealizedRoomTiles> {
        let near = self.same_level_near_rooms(room_index)?;
        self.realize_room_tiles_with_activation(projects, room_index, &near, None)
    }

    fn realize_room_tiles_with_activation(
        &self,
        projects: &RoomTileProjects,
        room_index: usize,
        near: &SameLevelNearRooms,
        activation: Option<&mut activation::ActivationStep<'_>>,
    ) -> io::Result<RealizedRoomTiles> {
        if activation.is_some() && near.cross_level_vis_mask != 0 {
            return Err(unsupported(
                "Act I tile activation needs cross-level Vis links",
            ));
        }
        let room = &self.rooms[room_index];
        let preset = &self.town.preset_definition;
        if preset.animate {
            return Err(unsupported("animated Act I preset rooms"));
        }
        if room.dt1_mask != preset.dt1_mask || !projects.matches(&self.town.dt1) {
            return Err(invalid_data(
                "Act I room DT1 projects do not match its declarations",
            ));
        }

        if self.town.map_size.iter().any(|&size| size <= 0) {
            return Err(invalid_data("Act I room requires positive DS1 dimensions"));
        }
        let grid = &self.town.grid;
        let [map_width, map_height] = self.town.map_size.map(|size| size as usize);
        if grid.bounds() != [0..map_width + 1, 0..map_height + 1]
            || grid.wall_layers() > 4
            || grid.floor_layers() > 2
        {
            return Err(invalid_data(
                "Act I room requires the checked padded DS1 layers",
            ));
        }

        let mut start = [0; 2];
        let mut end = [0; 2];
        for axis in 0..2 {
            let begin = i64::from(room.origin[axis]) - i64::from(self.town.origin[axis]);
            let edge = begin + i64::from(room.size[axis]);
            if begin < 0 || room.size[axis] <= 0 || edge > i64::from(self.town.map_size[axis]) {
                return Err(invalid_data("Act I RoomEx extent is outside the DS1"));
            }
            start[axis] = begin as usize;
            // KillEdge truncates a padded axis only at that axis's outer map edge.
            end[axis] = edge as usize
                + usize::from(!preset.kill_edge || edge != i64::from(self.town.map_size[axis]));
        }

        let mut output = RealizedRoomTiles {
            room_index,
            floors: Vec::new(),
            walls: Vec::new(),
            roofs: Vec::new(),
            post_tile_seed: Seed::from_words(room.initial_seed, 666),
            units: Vec::new(),
            warp_nodes: Vec::new(),
            origin: room.origin,
            size: room.size,
            map_links: MapLinks::default(),
        };
        // Vis slots with a warp prepend a node linking the destination level's rooms.
        let mut warp_nodes = Vec::new();
        for (slot, &id) in self.warp.iter().enumerate() {
            if room.flags & (0x10 << slot) != 0 && id != -1 {
                let row = find_warp_row(&self.warp_rows, id, DIRECTION_BOTH)
                    .ok_or_else(|| unsupported("town Vis warp has no LvlWarp row"))?;
                warp_nodes.insert(0, row);
            }
        }
        let mut tile_pass = RoomTilePass {
            output: &mut output,
            projects,
            neighborhood: near,
            rooms: &self.rooms,
            activation,
            level: i32::from(self.town.town_level.id),
            level_warps: self.warp,
            warp_rows: &self.warp_rows,
            warp_nodes,
        };
        let planes = (0..grid.floor_layers())
            .map(Ds1Plane::Floor)
            .chain((0..grid.wall_layers()).map(Ds1Plane::Wall))
            .chain([Ds1Plane::Shadow]);
        for plane in planes {
            for y in start[1]..end[1] {
                for x in start[0]..end[0] {
                    let local = [x - start[0], y - start[1]];
                    let world_tile = [
                        room.origin[0] + local[0] as i32,
                        room.origin[1] + local[1] as i32,
                    ];
                    let error = |reason| {
                        invalid_data(format!(
                            "{} DS1 cell ({x},{y}): {reason}",
                            self.town.member.name
                        ))
                    };
                    let mut flags = grid.cell(plane, x, y).map_err(error)?;
                    let orientation = if let Ds1Plane::Wall(layer) = plane {
                        grid.orientation(layer, x, y).map_err(error)?
                    } else {
                        0
                    };
                    if let Ds1Plane::Floor(layer) | Ds1Plane::Wall(layer) = plane {
                        flags |= (layer as u32) << 18;
                    }
                    // Border flags use the original padded cuts even when KillEdge truncates iteration.
                    let border = local[0] == 0
                        || local[1] == 0
                        || local[0] == room.size[0] as usize
                        || local[1] == room.size[1] as usize;
                    if border && !matches!(plane, Ds1Plane::Wall(1..)) {
                        flags |= 0x84;
                    }
                    let fill = preset.fill_blanks
                        && matches!(plane, Ds1Plane::Floor(0))
                        && (0..2).all(|axis| local[axis] < room.size[axis] as usize);
                    tile_pass.process(world_tile, flags, orientation, fill)?;
                }
            }
        }
        let warp_nodes = tile_pass.warp_nodes;
        output.warp_nodes = warp_nodes;
        // Defs 1 and 0x6c use zeroed tile and orientation grids with FillBlanks off. These produce
        // no tiles and consume no draws.
        Ok(output)
    }

    /// Stamp same-level rooms in the previously computed neighbor order.
    pub(crate) fn compose_same_level_collision(
        &self,
        room_index: usize,
        realized: &[RealizedRoomTiles],
    ) -> io::Result<RoomCollisionGrid> {
        let near = self.same_level_near_rooms(room_index)?;
        let mut by_index = vec![None; self.rooms.len()];
        for tiles in realized {
            let planned = self.rooms.get(tiles.room_index).ok_or_else(|| {
                invalid_data("Act I realized room index is outside the current plan")
            })?;
            if tiles.origin != planned.origin || tiles.size != planned.size {
                return Err(invalid_data(
                    "Act I realized room rectangle does not match the plan",
                ));
            }
            if by_index[tiles.room_index].replace(tiles).is_some() {
                return Err(invalid_data(
                    "Act I collision has duplicate realized room tiles",
                ));
            }
        }

        self.stamp_room_collision(room_index, &near, |index| {
            by_index[index].map(Some).ok_or_else(|| {
                invalid_data(format!("Act I collision lacks realized near room {index}"))
            })
        })
    }

    fn stamp_room_collision<'a>(
        &self,
        room_index: usize,
        near: &SameLevelNearRooms,
        realized: impl Fn(usize) -> io::Result<Option<&'a RealizedRoomTiles>>,
    ) -> io::Result<RoomCollisionGrid> {
        let room = &self.rooms[room_index];
        if !realized(room_index)?.is_some_and(RealizedRoomTiles::has_active_room) {
            return Err(invalid_data(
                "Act I collision anchor has no realized floor or wall",
            ));
        }
        let mut grid = RoomCollisionGrid {
            room_index,
            origin: [0; 2],
            extent: [0; 2],
            cells: Vec::new(),
            cross_level_vis_mask: near.cross_level_vis_mask,
        };
        for axis in 0..2 {
            let origin = i64::from(room.origin[axis]) * SUBTILES_PER_TILE as i64;
            let extent = i64::from(room.size[axis]) * SUBTILES_PER_TILE as i64;
            let checked = || invalid_data("Act I collision subtile extent is outside i32");
            grid.origin[axis] = i32::try_from(origin).map_err(|_| checked())?;
            grid.extent[axis] = usize::try_from(extent).map_err(|_| checked())?;
            i32::try_from(origin + extent).map_err(|_| checked())?;
        }
        let cell_count = grid.extent[0]
            .checked_mul(grid.extent[1])
            .ok_or_else(|| invalid_data("Act I collision cell count overflows"))?;
        grid.cells
            .try_reserve_exact(cell_count)
            .map_err(io::Error::other)?;
        grid.cells.resize(cell_count, 0);
        for &index in &near.room_indices {
            // Roof-only rooms receive no active room allocation.
            if let Some(tiles) = realized(index)?.filter(|tiles| tiles.has_active_room()) {
                for tile in tiles.floors.iter().chain(&tiles.walls).chain(&tiles.roofs) {
                    grid.stamp(tile);
                }
            }
        }
        Ok(grid)
    }
}

impl RoomCollisionGrid {
    fn stamp(&mut self, tile: &RealizedTile) {
        let [x, y] = std::array::from_fn(|axis| {
            i64::from(tile.world_tile[axis]) * SUBTILES_PER_TILE as i64
                - i64::from(self.origin[axis])
        });
        if x < 0 || y < 0 || x >= self.extent[0] as i64 || y >= self.extent[1] as i64 {
            return;
        }
        // Both origins and extents are tile-aligned. An in-room tile fits all five rows.
        for (dy, masks) in tile
            .subtile_masks
            .chunks_exact(SUBTILES_PER_TILE)
            .enumerate()
        {
            let start = (y as usize + dy) * self.extent[0] + x as usize;
            for (cell, &mask) in self.cells[start..start + SUBTILES_PER_TILE]
                .iter_mut()
                .zip(masks)
            {
                *cell |= u16::from(mask) | tile.whole_tile_mask;
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum TileArray {
    Floor,
    Wall,
    Roof,
}

#[derive(Clone, Copy, Debug)]
struct TileRef {
    array: TileArray,
    index: usize,
}

#[derive(Clone, Copy, Debug)]
struct MapLinkNode {
    tile: TileRef,
    flags: u32,
}

#[derive(Clone, Debug, Default)]
struct MapLinks {
    floors: Vec<MapLinkNode>,
    others: Vec<MapLinkNode>,
}

impl MapLinks {
    fn group(&self, floor: bool) -> &[MapLinkNode] {
        if floor { &self.floors } else { &self.others }
    }

    fn group_mut(&mut self, floor: bool) -> &mut Vec<MapLinkNode> {
        if floor {
            &mut self.floors
        } else {
            &mut self.others
        }
    }
}

impl RealizedRoomTiles {
    fn tile(&self, reference: TileRef) -> &RealizedTile {
        match reference.array {
            TileArray::Floor => &self.floors[reference.index],
            TileArray::Wall => &self.walls[reference.index],
            TileArray::Roof => &self.roofs[reference.index],
        }
    }

    fn tile_mut(&mut self, reference: TileRef) -> &mut RealizedTile {
        match reference.array {
            TileArray::Floor => &mut self.floors[reference.index],
            TileArray::Wall => &mut self.walls[reference.index],
            TileArray::Roof => &mut self.roofs[reference.index],
        }
    }
}

struct RoomTilePass<'a, 'state> {
    output: &'a mut RealizedRoomTiles,
    projects: &'a RoomTileProjects,
    neighborhood: &'a SameLevelNearRooms,
    rooms: &'a [RoomPlan],
    activation: Option<&'a mut activation::ActivationStep<'state>>,
    level: i32,
    /// Warp IDs for this level.
    level_warps: [i32; 8],
    warp_rows: &'a [WarpRow],
    /// Warp rows cached by this room.
    warp_nodes: Vec<WarpRow>,
}

impl RoomTilePass<'_, '_> {
    fn process(
        &mut self,
        world: [i32; 2],
        mut flags: u32,
        orientation: i32,
        fill: bool,
    ) -> io::Result<()> {
        let main = (flags >> 20) & 0x3f;
        let sub = (flags >> 8) & 0xff;
        let warp = matches!(orientation, 10 | 11);
        let blank_floor = main == 30 && sub <= 1;
        if warp && main >= 8 {
            return Ok(());
        }
        if orientation == 0 && blank_floor {
            flags |= SPECIAL;
        }
        // Types 8 and 9 add units from the level's preset table.
        if matches!(orientation, 8 | 9) && PRESET_TYPE_LEVELS.contains(&self.level) {
            if self.level == 0x6d {
                self.create_dynamic_preset(world, flags, orientation);
            } else {
                return Err(unsupported(format!("town dynamic preset tile at {world:?}")));
            }
        }
        if flags & SPECIAL != 0 {
            if warp {
                self.create_exit_warp(world, orientation, flags);
                return self.init_warp_cache(world, orientation, flags);
            }
            if matches!(orientation, 8 | 9) {
                return Ok(());
            }
        }

        if flags & LINK != 0 {
            let link_type = if flags & FLOOR != 0 {
                if blank_floor {
                    flags &= !0x80;
                }
                Some(0)
            } else if flags & WALL != 0 {
                Some(orientation)
            } else if flags & SHADOW != 0 && flags & SPECIAL == 0 {
                Some(13)
            } else {
                None
            };
            if let Some(link_type) = link_type {
                return self.add_or_update_link(world, flags, link_type);
            }
        }

        if flags & FLOOR != 0 {
            self.add(world, flags, flags, 0, TileArray::Floor)?;
        } else if fill {
            let fill_flags = (flags & !0x80) | SPECIAL;
            self.add(world, fill_flags, 30 << 20, 0, TileArray::Floor)?;
        }
        if flags & WALL != 0 {
            self.add_wall(world, flags, orientation, false)?;
            // The level-0x85 exception is past the towns.
            if warp {
                self.setup_warp_tile(world, flags, orientation)?;
            }
        }
        if flags & SHADOW != 0 {
            self.add(world, flags, flags, 13, TileArray::Roof)?;
        }
        Ok(())
    }

    fn create_dynamic_preset(&mut self, world: [i32; 2], flags: u32, orientation: i32) {
        let Some((unit_type, unit_id, mode, offset)) =
            crate::preset_resources::act45::find_act5_preset_type_entry(
                self.level,
                flags,
                orientation == 9,
            )
        else {
            return;
        };
        let x = (world[0] - self.output.origin[0]) * 5 + offset[0];
        let y = (world[1] - self.output.origin[1]) * 5 + offset[1];
        if x >= 0 && y >= 0 && x < self.output.size[0] * 5 && y < self.output.size[1] * 5 {
            self.output.units.insert(0, [unit_type, unit_id, mode, x, y]);
        }
    }

    /// Create an exit preset unless the warp row is missing or the tile lies on the room's far
    /// edge.
    fn create_exit_warp(&mut self, world: [i32; 2], tile_type: i32, flags: u32) -> bool {
        let id = self.level_warps[((flags >> 20) & 0x3f) as usize];
        let Some(warp) = find_warp_row(self.warp_rows, id, direction(tile_type)) else {
            return false;
        };
        let local = [world[0] - self.output.origin[0], world[1] - self.output.origin[1]];
        if local[0] == self.output.size[0] || local[1] == self.output.size[1] {
            return false;
        }
        self.output.units.insert(0, [5, warp.id, 0, local[0] * 5 + warp.offset[0], local[1] * 5 + warp.offset[1]]);
        true
    }

    /// Warp walls (10 and 11) require a cache entry. For orientation 0 or 4, stop if the exit
    /// cannot be created. Resolve direction and add a lit wall for LitVersion rows using `Tiles <<
    /// 8 | flags`. Tile flag 8 adds no collision. Selection lists affect client drawing only.
    fn setup_warp_tile(&mut self, world: [i32; 2], flags: u32, tile_type: i32) -> io::Result<()> {
        let id = self.level_warps[((flags >> 20) & 0x3f) as usize];
        let node = self
            .warp_nodes
            .iter()
            .position(|row| row.id == id)
            .ok_or_else(|| unsupported("town warp wall tile without a warp cache entry (the reference halts)"))?;
        let sub = (flags >> 8) & 0xff;
        if (sub == 0 || sub == 4) && !self.create_exit_warp(world, tile_type, flags) {
            return Ok(());
        }
        self.set_warp_tile_direction(node, tile_type)?;
        let row = self.warp_nodes[node];
        if row.lit_version != 0 {
            let lit = ((row.tiles as u32) << 8) | flags;
            self.add(world, lit, lit, tile_type, TileArray::Wall)?;
        }
        Ok(())
    }

    /// Resolve a one-way warp row using the tile's direction.
    fn set_warp_tile_direction(&mut self, node: usize, tile_type: i32) -> io::Result<()> {
        let want = direction(tile_type);
        let current = self.warp_nodes[node];
        if current.direction != DIRECTION_BOTH && current.direction != want {
            self.warp_nodes[node] = find_warp_row(self.warp_rows, current.id, want)
                .ok_or_else(|| unsupported("town warp cache entry has no LvlWarp row"))?;
        }
        Ok(())
    }

    /// LitVersion rows place four floor tiles relative to the upper-left neighbor. Encode each as
    /// `(sub << 12 | k | 4) << 8`.
    fn init_warp_cache(&mut self, world: [i32; 2], tile_type: i32, flags: u32) -> io::Result<()> {
        let id = self.level_warps[((flags >> 20) & 0x3f) as usize];
        let Some(node) = self.warp_nodes.iter().position(|row| row.id == id) else {
            return Ok(());
        };
        self.set_warp_tile_direction(node, tile_type)?;
        if self.warp_nodes[node].lit_version == 0 {
            return Ok(());
        }
        let sub = (flags >> 8) & 0xff;
        for (k, [dx, dy]) in WARP_CACHE_OFFSETS.into_iter().enumerate() {
            let grid = ((sub << 12) | k as u32 | 4) << 8;
            self.add([world[0] - 1 + dx, world[1] - 1 + dy], grid, grid, 0, TileArray::Floor)?;
        }
        Ok(())
    }

    fn add_or_update_link(&mut self, world: [i32; 2], flags: u32, kind: i32) -> io::Result<()> {
        if let Some(activation) = self.activation.as_deref_mut() {
            if activation.merge(
                &self.neighborhood.room_indices,
                self.output.room_index,
                self.projects,
                world,
                flags,
                kind,
            )? {
                return Ok(());
            }
        } else {
            // Without activation state a geometrically possible match cannot be resolved.
            let may_stitch = self.neighborhood.room_indices.iter().any(|&index| {
                index != self.output.room_index
                    && contains_padded(self.rooms[index].origin, self.rooms[index].size, world)
            });
            if may_stitch || self.neighborhood.cross_level_vis_mask != 0 {
                return Err(unsupported(format!(
                    "Act I shared tile-link transition at {world:?}"
                )));
            }
        }

        let (array, floor) = match kind {
            0 => (TileArray::Floor, true),
            13 => (TileArray::Roof, false),
            _ => return self.add_wall(world, flags, kind, true),
        };
        let node = self.add(world, flags, flags, kind, array)?;
        self.output.map_links.group_mut(floor).push(node);
        Ok(())
    }

    fn add_wall(
        &mut self,
        world: [i32; 2],
        flags: u32,
        orientation: i32,
        linked: bool,
    ) -> io::Result<()> {
        if orientation < 0 {
            return Err(unsupported(format!(
                "Act I wall orientation {orientation} at {world:?}"
            )));
        }
        let wall = self.add(world, flags, flags, orientation, TileArray::Wall)?;
        if linked {
            self.output.map_links.others.push(wall);
        }
        if orientation == 3 {
            let companion = self.add(world, flags, flags, 4, TileArray::Wall)?;
            if linked {
                self.output.map_links.others.push(companion);
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        world_tile: [i32; 2],
        grid_flags: u32,
        lookup_flags: u32,
        orientation: i32,
        array: TileArray,
    ) -> io::Result<MapLinkNode> {
        let (descriptor, record) =
            self.projects
                .pick(orientation, lookup_flags, &mut self.output.post_tile_seed)?;
        let flags = apply_tile_flags(0, grid_flags, orientation, record.flags);
        let tile = RealizedTile {
            world_tile,
            orientation,
            descriptor,
            whole_tile_mask: collision_mask(flags),
            subtile_masks: record.collision,
        };
        let list = match array {
            TileArray::Floor => &mut self.output.floors,
            TileArray::Wall => &mut self.output.walls,
            TileArray::Roof => &mut self.output.roofs,
        };
        let index = list.len();
        list.push(tile);
        Ok(MapLinkNode {
            tile: TileRef { array, index },
            flags,
        })
    }
}

/// Linked tile searches include the padded right and bottom coordinates.
fn contains_padded(origin: [i32; 2], size: [i32; 2], world: [i32; 2]) -> bool {
    (0..2).all(|axis| {
        let coord = i64::from(world[axis]);
        let lo = i64::from(origin[axis]);
        lo <= coord && coord <= lo + i64::from(size[axis])
    })
}

fn apply_tile_flags(mut flags: u32, grid: u32, orientation: i32, library: u16) -> u32 {
    if orientation != 13 {
        flags |= (((grid >> 18) & 3) << 14) + 0x4000;
    }
    match orientation {
        14 => flags |= 4,
        8..=11 => flags |= 2,
        _ => {}
    }
    for (input, output) in [
        (0x80, 1),
        (0x1000_0000, 0x102),
        (0x0002_0000, 0x40),
        (0x0001_0000, 0x80),
        (8, 4),
    ] {
        if grid & input != 0 {
            flags |= output;
        }
    }
    if grid & SPECIAL != 0 {
        flags |= 8;
    } else {
        flags &= !8;
    }
    for (input, output) in [(0x0400_0000, 0x20c), (0x2000_0000, 0x800), (LINK, 0x2000)] {
        if grid & input != 0 {
            flags |= output;
        }
    }
    if library & 1 != 0 {
        flags |= 4;
    }
    if library & 4 != 0 {
        flags |= 0x800;
    }
    flags
}

fn collision_mask(flags: u32) -> u16 {
    (if flags & 2 != 0 { 0x10 } else { 0 })
        | (if flags & 0x40 != 0 { 1 } else { 0 })
        | (if flags & 0x80 != 0 { 4 } else { 0 })
}

fn unsupported(detail: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, detail.into())
}
