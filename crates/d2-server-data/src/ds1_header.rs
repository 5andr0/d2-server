use std::{borrow::Cow, fmt, ops::Range};

const CELL_BYTES: usize = std::mem::size_of::<u32>();

#[derive(Debug)]
pub struct Ds1Header {
    version: i32,
    width: i32,
    height: i32,
    act: Option<i32>,
    tag: Option<i32>,
    dependency_count: usize,
}

impl Ds1Header {
    pub fn parse(mut bytes: &[u8]) -> Result<Self, &'static str> {
        Self::read(&mut bytes)
    }

    fn read(bytes: &mut &[u8]) -> Result<Self, &'static str> {
        let version = read_i32(bytes)?;
        if version < 0 {
            return Err("negative DS1 version");
        }
        let width = read_dimension(bytes)?;
        let height = read_dimension(bytes)?;
        let act = (version >= 8).then(|| read_i32(bytes)).transpose()?;
        let tag = (version >= 10).then(|| read_i32(bytes)).transpose()?;
        let mut dependency_count = 0;
        if version >= 3 {
            dependency_count =
                usize::try_from(read_i32(bytes)?).map_err(|_| "negative DS1 dependency count")?;
            for _ in 0..dependency_count {
                let end = bytes
                    .iter()
                    .position(|&byte| byte == 0)
                    .ok_or("unterminated DS1 dependency name")?;
                *bytes = &(*bytes)[end + 1..];
            }
        }
        Ok(Self {
            version,
            width,
            height,
            act,
            tag,
            dependency_count,
        })
    }
}

impl fmt::Display for Ds1Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "version={}\twidth={}\theight={}\tact=",
            self.version, self.width, self.height
        )?;
        match self.act {
            Some(act) => write!(f, "{act}")?,
            None => f.write_str("-")?,
        }
        f.write_str("\ttag=")?;
        match self.tag {
            Some(tag) => write!(f, "{tag}")?,
            None => f.write_str("-")?,
        }
        write!(f, "\tdependencies={}", self.dependency_count)
    }
}

#[derive(Debug)]
pub struct Ds1Layout {
    header: Ds1Header,
    walls: usize,
    floors: usize,
    tags: usize,
    plane_bytes: usize,
    grid: Range<usize>,
    objects: Option<ObjectTable>,
}

#[derive(Debug, PartialEq, Eq)]
struct ObjectTable {
    count: usize,
    records: Range<usize>,
    record_bytes: usize,
}

impl Ds1Layout {
    pub fn parse(file: &[u8]) -> Result<Self, &'static str> {
        let mut rest = file;
        let header = Ds1Header::read(&mut rest)?;
        let version = header.version;
        if version > 18 {
            return Err("unsupported DS1 layout version");
        }
        if (9..=13).contains(&version) {
            rest = rest.get(8..).ok_or("truncated DS1 grid prelude")?;
        }

        let (walls, floors, tags, planes) = if version < 4 {
            (1, 1, 1, 5)
        } else {
            let walls = read_layout_count(&mut rest)?;
            let floors = if version >= 16 {
                read_layout_count(&mut rest)?
            } else {
                1
            };
            let tags = usize::from(matches!(header.tag, Some(1 | 2)));
            let planes = walls
                .checked_mul(2)
                .and_then(|planes| planes.checked_add(floors))
                .and_then(|planes| planes.checked_add(1 + tags))
                .ok_or("DS1 layer count overflow")?;
            (walls, floors, tags, planes)
        };
        let plane_bytes = (header.width as usize)
            .checked_mul(header.height as usize)
            .and_then(|cells| cells.checked_mul(CELL_BYTES))
            .ok_or("DS1 grid size overflow")?;
        let grid_start = file.len() - rest.len();
        let grid_bytes = plane_bytes
            .checked_mul(planes)
            .ok_or("DS1 grid size overflow")?;
        rest = rest.get(grid_bytes..).ok_or("truncated DS1 grid")?;
        let grid_end = file.len() - rest.len();

        let objects = if version >= 2 {
            let count = read_layout_count(&mut rest)?;
            let start = file.len() - rest.len();
            let record_bytes = if version >= 6 { 20 } else { 16 };
            let size = count
                .checked_mul(record_bytes)
                .ok_or("DS1 object table size overflow")?;
            rest = rest.get(size..).ok_or("truncated DS1 object table")?;
            Some(ObjectTable {
                count,
                records: start..(file.len() - rest.len()),
                record_bytes,
            })
        } else {
            None
        };
        Ok(Self {
            header,
            walls,
            floors,
            tags,
            plane_bytes,
            grid: grid_start..grid_end,
            objects,
        })
    }

    fn layer_order(&self) -> &'static str {
        if self.header.version < 4 {
            "wall,floor,orientation,tag,shadow"
        } else if self.tags != 0 {
            "wall+orientation,floor,shadow,tag"
        } else {
            "wall+orientation,floor,shadow"
        }
    }
}

impl fmt::Display for Ds1Layout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}\twall_layers={}\tfloor_layers={}\tshadow_layers=1\ttag_layers={}\tlayer_order={}\tplane_bytes={}\tgrid_offset={}\tgrid_end={}",
            self.header,
            self.walls,
            self.floors,
            self.tags,
            self.layer_order(),
            self.plane_bytes,
            self.grid.start,
            self.grid.end,
        )?;
        match &self.objects {
            Some(table) => write!(
                f,
                "\tobjects={}\tobjects_offset={}\tobjects_end={}",
                table.count, table.records.start, table.records.end,
            ),
            None => f.write_str("\tobjects=-\tobjects_offset=-\tobjects_end=-"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Ds1Plane {
    Wall(usize),
    Orientation(usize),
    Floor(usize),
    Shadow,
}

/// A stored object record before ID resolution or coordinate conversion.
#[derive(Debug, PartialEq, Eq)]
pub struct Ds1ObjectRecord {
    pub kind: i32,
    pub id: i32,
    pub x: i32,
    pub y: i32,
    pub flags: Option<i32>,
}

/// A v17 substitution template rectangle, followed horizontally by its variants.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ds1SubstitutionGroup {
    pub origin: [usize; 2],
    pub size: [usize; 2],
    pub variants: usize,
}

/// A checked grid with coordinates relative to the DS1 member.
#[derive(Debug)]
pub struct Ds1Grid<'a> {
    layout: Ds1Layout,
    bytes: Cow<'a, [u8]>,
    x: Range<usize>,
    y: Range<usize>,
}

impl Ds1Grid<'static> {
    pub fn parse_owned(file: Vec<u8>) -> Result<Self, &'static str> {
        Self::parse_file(Cow::Owned(file))
    }
}

impl<'a> Ds1Grid<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, &'static str> {
        Self::parse_file(Cow::Borrowed(file))
    }

    fn parse_file(bytes: Cow<'a, [u8]>) -> Result<Self, &'static str> {
        let layout = Ds1Layout::parse(&bytes)?;
        Ok(Self {
            bytes,
            x: 0..layout.header.width as usize,
            y: 0..layout.header.height as usize,
            layout,
        })
    }

    /// Restricts reads to a nonempty rectangle described by half-open source ranges.
    pub fn crop(mut self, x: Range<usize>, y: Range<usize>) -> Result<Self, &'static str> {
        if x.is_empty()
            || y.is_empty()
            || x.start < self.x.start
            || x.end > self.x.end
            || y.start < self.y.start
            || y.end > self.y.end
        {
            return Err("DS1 crop out of range");
        }
        self.x = x;
        self.y = y;
        Ok(self)
    }

    pub fn bounds(&self) -> [Range<usize>; 2] {
        [self.x.clone(), self.y.clone()]
    }

    pub fn wall_layers(&self) -> usize {
        self.layout.walls
    }

    pub fn floor_layers(&self) -> usize {
        self.layout.floors
    }

    /// Validates the full stored grid for an authored room with direct tiles.
    /// The room extent excludes the final padding row and column.
    pub fn is_padded_direct_tile_room(&self, extent: [usize; 2]) -> bool {
        let [width, height] = extent;
        let [Some(stored_width), Some(stored_height)] =
            extent.map(|size| size.checked_add(1).filter(|_| (3..=8).contains(&size)))
        else {
            return false;
        };
        let header = &self.layout.header;
        let walls = self.wall_layers();
        let floors = self.floor_layers();
        if [header.width as usize, header.height as usize] != [stored_width, stored_height]
            || self.bounds() != [0..stored_width, 0..stored_height]
            || walls > 4
            || !(1..=2).contains(&floors)
            || self.layout.tags != 0
            || header.tag.unwrap_or_default() != 0
            || header.dependency_count != 0
        {
            return false;
        }
        let Some(objects) = &self.layout.objects else {
            return false;
        };
        // Stored versions 14 and later append an NPC path count after the object table.
        let tail: &[u8] = if header.version >= 14 { &[0; 4] } else { &[] };
        if objects.count != 0 || &self.bytes[objects.records.end..] != tail {
            return false;
        }

        let is_direct_component = |packed: u32, component: u32| {
            const TILE_KEY: u32 = 0x03f0_ff00;
            packed & component != 0 && packed & !(component | TILE_KEY) == 0
        };
        let floor_and_shadow = (0..floors)
            .map(|layer| (Ds1Plane::Floor(layer), 0x2))
            .chain([(Ds1Plane::Shadow, 0x0800_0000)]);
        for y in 0..stored_height {
            for x in 0..stored_width {
                let interior = x != 0 && y != 0 && x < width && y < height;
                for (plane, component) in floor_and_shadow.clone() {
                    let Ok(packed) = self.cell(plane, x, y) else {
                        return false;
                    };
                    // Both scans enter the dispatcher with type zero before emitting a face.
                    let (main, sub) = ((packed >> 20) & 0x3f, (packed >> 8) as u8);
                    if packed != 0
                        && (!interior
                            || !is_direct_component(packed, component)
                            || (main == 30 && sub <= 1))
                    {
                        return false;
                    }
                }
                for layer in 0..walls {
                    let (Ok(packed), Ok(orientation)) = (
                        self.cell(Ds1Plane::Wall(layer), x, y),
                        self.orientation(layer, x, y),
                    ) else {
                        return false;
                    };
                    let valid = if packed == 0 {
                        orientation == 0
                    } else {
                        interior && is_direct_component(packed, 0x1) && matches!(orientation, 1 | 2)
                    };
                    if !valid {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// File metadata used to interpret preset records, independent of any crop.
    pub fn source_version_and_act(&self) -> (i32, i32) {
        (
            self.layout.header.version,
            self.layout.header.act.unwrap_or(0),
        )
    }

    pub fn source_tag_and_dependency_count(&self) -> (Option<i32>, usize) {
        (self.layout.header.tag, self.layout.header.dependency_count)
    }

    /// Read NPC paths in file order from version 14 onward. Paths follow the object
    /// table and any substitution groups. Tags 1 and 2 have five words per group
    /// in these versions, with an extra word before the group count from v18.
    ///
    /// Each path stores a point count, the preset unit's position and its points
    /// in DS1 subtiles. Return each point as `(action, x, y)`. Version 14 implies
    /// action 1, while later versions store the action after the coordinates.
    pub fn npc_paths(&self) -> Result<Vec<([i32; 2], Vec<(i32, i32, i32)>)>, &'static str> {
        let header = &self.layout.header;
        let Some(objects) = self.layout.objects.as_ref() else {
            return Ok(Vec::new());
        };
        if header.version < 14 {
            return Ok(Vec::new());
        }
        let mut tail = &self.bytes[objects.records.end..];
        if header.version >= 12 && matches!(header.tag, Some(1 | 2)) {
            if header.version >= 18 {
                read_i32(&mut tail)?;
            }
            let count = read_layout_count(&mut tail)?;
            let words = if header.version >= 13 { 5 } else { 4 };
            let bytes = count.checked_mul(words * CELL_BYTES).ok_or("DS1 group table size overflow")?;
            tail = tail.get(bytes..).ok_or("truncated DS1 group table")?;
        }
        let count = read_i32(&mut tail)?;
        let mut paths = Vec::new();
        for _ in 0..count.max(0) {
            let points = read_i32(&mut tail)?;
            let x = read_i32(&mut tail)?;
            let y = read_i32(&mut tail)?;
            let mut list = Vec::new();
            for _ in 0..points.max(0) {
                let px = read_i32(&mut tail)?;
                let py = read_i32(&mut tail)?;
                let action = if header.version >= 15 { read_i32(&mut tail)? } else { 1 };
                list.push((action, px, py));
            }
            paths.push(([x, y], list));
        }
        Ok(paths)
    }

    /// V17 group records follow the complete object table without v18's extra word.
    /// The supported tail has a zero NPC path count. Coordinates use the full
    /// padded plane dimensions, independently of any crop of this view.
    pub fn v17_substitution_groups(
        &self,
    ) -> Result<Vec<Ds1SubstitutionGroup>, &'static str> {
        let header = &self.layout.header;
        if !matches!(header.version, 17 | 18) || !matches!(header.tag, Some(1 | 2)) {
            return Err("DS1 requires a tagged v17/v18 substitution member");
        }
        let objects = self
            .layout
            .objects
            .as_ref()
            .ok_or("missing DS1 object table")?;
        let mut tail = &self.bytes[objects.records.end..];
        if header.version >= 18 {
            let _ = read_layout_count(&mut tail)?;
        }
        let count = read_layout_count(&mut tail)?;
        let bytes = count
            .checked_mul(5 * CELL_BYTES)
            .ok_or("DS1 group table size overflow")?;
        let (records, paths) = tail
            .split_at_checked(bytes)
            .ok_or("truncated DS1 group table")?;
        if paths != &[0; CELL_BYTES] {
            return Err("DS1 requires a complete zero path count after its group table");
        }
        let mut groups = Vec::with_capacity(count);
        for mut record in records.chunks_exact(5 * CELL_BYTES) {
            let origin = [
                read_layout_count(&mut record)?,
                read_layout_count(&mut record)?,
            ];
            let size = [
                read_layout_count(&mut record)?,
                read_layout_count(&mut record)?,
            ];
            let variants = read_layout_count(&mut record)?;
            if size.contains(&0) || variants == 0 {
                return Err("DS1 substitution group requires positive dimensions and variants");
            }
            // The last variant starts at `(width + 1) * variants`.
            let right = size[0]
                .checked_add(1)
                .and_then(|stride| stride.checked_mul(variants))
                .and_then(|dx| origin[0].checked_add(dx))
                .and_then(|x| x.checked_add(size[0]));
            let bottom = origin[1].checked_add(size[1]);
            if !right.is_some_and(|x| x <= header.width as usize)
                || !bottom.is_some_and(|y| y <= header.height as usize)
            {
                return Err("DS1 substitution group or variant extends beyond its plane");
            }
            groups.push(Ds1SubstitutionGroup {
                origin,
                size,
                variants,
            });
        }
        Ok(groups)
    }

    /// Returns the member's object count independently of a grid crop.
    /// Versions before 2 omit the object table.
    pub fn source_object_count(&self) -> Option<usize> {
        self.layout.objects.as_ref().map(|table| table.count)
    }

    /// Reads one zero-based object record in member order, regardless of the grid crop.
    /// Versions before 6 omit the flags word.
    pub fn source_object(&self, index: usize) -> Result<Ds1ObjectRecord, &'static str> {
        let table = self
            .layout
            .objects
            .as_ref()
            .ok_or("DS1 object table absent")?;
        if index >= table.count {
            return Err("DS1 object index out of range");
        }

        // The layout validated the extent of all declared records.
        let start = table.records.start + index * table.record_bytes;
        let mut record = &self.bytes[start..start + table.record_bytes];
        let kind = read_i32(&mut record)?;
        let id = read_i32(&mut record)?;
        let x = read_i32(&mut record)?;
        let y = read_i32(&mut record)?;
        let flags = (!record.is_empty())
            .then(|| read_i32(&mut record))
            .transpose()?;
        Ok(Ds1ObjectRecord {
            kind,
            id,
            x,
            y,
            flags,
        })
    }

    /// Reads the stored little-endian word, including all bits of an orientation word.
    pub fn cell(&self, plane: Ds1Plane, x: usize, y: usize) -> Result<u32, &'static str> {
        let plane = if self.layout.header.version < 4 {
            match plane {
                Ds1Plane::Wall(0) => Some(0),
                Ds1Plane::Floor(0) => Some(1),
                Ds1Plane::Orientation(0) => Some(2),
                Ds1Plane::Shadow => Some(4),
                _ => None,
            }
        } else {
            let floor_start = self.wall_layers() * 2;
            match plane {
                Ds1Plane::Wall(layer) if layer < self.wall_layers() => Some(layer * 2),
                Ds1Plane::Orientation(layer) if layer < self.wall_layers() => Some(layer * 2 + 1),
                Ds1Plane::Floor(layer) if layer < self.floor_layers() => Some(floor_start + layer),
                Ds1Plane::Shadow => Some(floor_start + self.floor_layers()),
                _ => None,
            }
        }
        .ok_or("DS1 layer index out of range")?;
        self.raw_cell(plane, x, y).map(|(_, value)| value)
    }

    /// Applies the classic pre-v7 tile type lookup to the stored orientation.
    pub fn orientation(&self, wall: usize, x: usize, y: usize) -> Result<i32, &'static str> {
        // Several legacy orientations map to the same tile type. See NOTICE.md for licensing.
        const LEGACY_TILE_TYPES: [i32; 42] = [
            0, 1, 2, 1, 2, 3, 3, 5, 5, 6, 6, 7, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 20, 0,
            0, 1, 2, 5, 5, 7, 9, 11, 13, 14, 15, 16, 17, 18, 19, 20,
        ];
        let raw = self.cell(Ds1Plane::Orientation(wall), x, y)?;
        if self.layout.header.version < 7 {
            return LEGACY_TILE_TYPES
                .get(raw as usize)
                .copied()
                .ok_or("DS1 legacy orientation out of range");
        }
        Ok(raw as i32)
    }

    fn raw_cell(&self, plane: usize, x: usize, y: usize) -> Result<(usize, u32), &'static str> {
        let grid = &self.bytes[self.layout.grid.clone()];
        if plane >= grid.len() / self.layout.plane_bytes {
            return Err("DS1 plane index out of range");
        }
        if !self.x.contains(&x) || !self.y.contains(&y) {
            return Err("DS1 cell coordinates out of range");
        }

        // The validated plane and grid extents bound each term and the complete cell.
        let width = self.layout.header.width as usize;
        let offset = plane * self.layout.plane_bytes + (y * width + x) * CELL_BYTES;
        let bytes = grid[offset..]
            .first_chunk::<CELL_BYTES>()
            .expect("DS1 cell lies within the checked grid");
        Ok((self.layout.grid.start + offset, u32::from_le_bytes(*bytes)))
    }
}

#[derive(Debug)]
pub struct Ds1Cell {
    plane: usize,
    x: usize,
    y: usize,
    offset: usize,
    value: u32,
}

impl Ds1Cell {
    /// Reads one raw cell from a zero-based physical plane and stored grid position.
    /// The offset is relative to the start of the DS1 member.
    pub fn parse(
        file: &[u8],
        plane: usize,
        x: usize,
        y: usize,
    ) -> Result<Self, &'static str> {
        let (offset, value) = Ds1Grid::parse(file)?.raw_cell(plane, x, y)?;
        Ok(Self {
            plane,
            x,
            y,
            offset,
            value,
        })
    }
}

impl fmt::Display for Ds1Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "plane={}\tx={}\ty={}\toffset={}\tvalue=0x{:08x}",
            self.plane, self.x, self.y, self.offset, self.value
        )
    }
}

fn read_layout_count(bytes: &mut &[u8]) -> Result<usize, &'static str> {
    let count = read_i32(bytes).map_err(|_| "truncated DS1 layout count")?;
    usize::try_from(count).map_err(|_| "negative DS1 layout count")
}

fn read_i32(bytes: &mut &[u8]) -> Result<i32, &'static str> {
    let (word, rest) = (*bytes)
        .split_first_chunk::<4>()
        .ok_or("truncated DS1 header")?;
    *bytes = rest;
    Ok(i32::from_le_bytes(*word))
}

fn read_dimension(bytes: &mut &[u8]) -> Result<i32, &'static str> {
    read_i32(bytes)?
        .checked_add(1)
        .filter(|&dimension| dimension > 0)
        .ok_or("invalid DS1 dimension")
}

#[cfg(test)]
mod tests {
    use super::{
        Ds1Cell, Ds1Grid, Ds1Header, Ds1Layout, Ds1ObjectRecord, Ds1Plane, ObjectTable, Range,
    };

    fn words(values: &[i32]) -> Vec<u8> {
        values.iter().flat_map(|word| word.to_le_bytes()).collect()
    }

    fn padded_room_fixture(header: &[i32], planes: usize, tail: &[i32]) -> Vec<u8> {
        // The 3×4 room is backed by 4×5 stored cells per plane.
        let mut file = words(header);
        file.resize(file.len() + planes * 4 * 5 * 4, 0);
        file.extend(words(tail));
        file
    }

    #[test]
    fn padded_direct_room_checks_backing_bounds_layers_and_versioned_tail() {
        let legacy = &[7, 3, 4, 0, 0];
        let modern = &[18, 3, 4, 0, 0, 0, 0, 1];
        for (header, end) in [
            (&[4, 3, 4, 0, 0][..], &[0][..]),
            (&legacy[..], &[0]),
            (&[13, 3, 4, 0, 0, 0, 17, -42, 0], &[0]),
            (&[14, 3, 4, 0, 0, 0, 0], &[0, 0]),
            (&modern[..], &[0, 0]),
        ] {
            let file = padded_room_fixture(header, 2, end);
            assert!(
                Ds1Grid::parse(&file)
                    .unwrap()
                    .is_padded_direct_tile_room([3, 4])
            );
        }

        let file = padded_room_fixture(legacy, 2, &[0]);
        let cropped = Ds1Grid::parse(&file).unwrap().crop(0..4, 0..4).unwrap();
        assert!(!cropped.is_padded_direct_tile_room([3, 3]));
        assert!(
            !Ds1Grid::parse(&file)
                .unwrap()
                .is_padded_direct_tile_room([usize::MAX, 4])
        );

        let mut dependencies = file.clone();
        dependencies[12..16].copy_from_slice(&1_i32.to_le_bytes());
        drop(dependencies.splice(16..16, b"synthetic.dt1\0".iter().copied()));
        let mut short_tail = padded_room_fixture(modern, 2, &[0, 0]);
        short_tail.truncate(short_tail.len() - 1);
        for file in [
            dependencies,
            short_tail,
            padded_room_fixture(legacy, 2, &[0, 0]),
            padded_room_fixture(legacy, 2, &[1, 0, 0, 0, 0, 0]),
            padded_room_fixture(modern, 2, &[0]),
            padded_room_fixture(modern, 2, &[0, 1]),
            // Before v4 the file has a tag plane without a tag field in the header.
            padded_room_fixture(&[2, 3, 4], 5, &[0]),
            padded_room_fixture(&[3, 3, 4, 0], 5, &[0]),
            padded_room_fixture(&[18, 3, 4, 0, 0, 0, 5, 1], 12, &[0, 0]),
            padded_room_fixture(&[18, 3, 4, 0, 0, 0, 0, 3], 4, &[0, 0]),
            padded_room_fixture(&[18, 3, 4, 0, 0, 0, 0, 0], 1, &[0, 0]),
            padded_room_fixture(&[18, 3, 4, 0, 1, 0, 0, 1], 3, &[0, 0]),
            padded_room_fixture(&[18, 3, 4, 0, 3, 0, 0, 1], 2, &[0, 0]),
        ] {
            assert!(
                !Ds1Grid::parse(&file)
                    .unwrap()
                    .is_padded_direct_tile_room([3, 4])
            );
        }
    }

    #[test]
    fn padded_direct_room_accepts_only_ordinary_interior_components() {
        let write_grid_cell = |grid: &mut [u8], plane: usize, x: usize, y: usize, packed: u32| {
            let start = (plane * 20 + y * 4 + x) * 4;
            grid[start..start + 4].copy_from_slice(&packed.to_le_bytes());
        };
        let write_cell = |file: &mut [u8], plane, x, y, packed| {
            write_grid_cell(&mut file[5 * 4..], plane, x, y, packed);
        };
        let eligible = |file: &[u8]| {
            Ds1Grid::parse(file)
                .unwrap()
                .is_padded_direct_tile_room([3, 4])
        };
        let mut file = padded_room_fixture(&[7, 3, 4, 0, 0], 2, &[0]);
        write_cell(&mut file, 0, 1, 1, 0x0010_0102);
        write_cell(&mut file, 0, 2, 3, 0x01e0_0202);
        assert!(eligible(&file));
        write_cell(&mut file, 1, 1, 1, 0x0810_0100);
        assert!(eligible(&file));

        for (plane, x, y, packed) in [
            (0, 0, 1, 2),
            (0, 3, 1, 2),
            (0, 1, 0, 2),
            (0, 1, 4, 2),
            (0, 2, 2, 0x0010_0100),
            (0, 2, 2, 0x0010_0103),
            (0, 2, 2, 0x0010_0106),
            (0, 2, 2, 0x1010_0102),
            (0, 2, 2, 0x8010_0102),
            (0, 2, 2, 0x01e0_0002),
            (0, 2, 2, 0x01e0_0102),
            (1, 2, 2, 0x0800_0002),
            (1, 2, 2, 0x0800_0004),
            (1, 2, 2, 0x8800_0000),
            (1, 2, 2, 0x09e0_0000),
            (1, 2, 2, 0x09e0_0100),
            (1, 0, 1, 0x0800_0000),
            (1, 3, 1, 0x0800_0000),
            (1, 3, 4, 1),
        ] {
            let mut invalid = file.clone();
            write_cell(&mut invalid, plane, x, y, packed);
            assert!(!eligible(&invalid), "plane {plane}, ({x},{y}), {packed:#x}");
        }

        for (version, [left, right], blank, corner) in [
            (6, [3, 4], 25, 5), // The legacy map resolves to types 1, 2, 0 and 3.
            (7, [1, 2], 0, 3),
        ] {
            let mut file = padded_room_fixture(&[version, 3, 4, 0, 1], 4, &[0]);
            // Version 4+ stores the interleaved wall and orientation before floor and shadow.
            write_cell(&mut file, 0, 1, 1, 0x0010_0101);
            write_cell(&mut file, 1, 1, 1, left);
            write_cell(&mut file, 2, 1, 1, 0x0010_0102);
            write_cell(&mut file, 3, 1, 1, 0x0810_0100);
            write_cell(&mut file, 0, 2, 3, 0x0020_0201);
            write_cell(&mut file, 1, 2, 3, right);
            write_cell(&mut file, 1, 0, 1, blank);
            write_cell(&mut file, 1, 3, 4, blank);
            assert!(eligible(&file), "DS1 version {version}");

            for (plane, x, y, packed) in [
                (0, 1, 1, 0x0010_0102),
                (0, 1, 1, 0x0010_0103),
                (0, 1, 1, 0x0010_0105),
                (0, 1, 1, 0x1010_0101),
                (1, 1, 1, 0),
                (1, 1, 1, corner),
                (1, 1, 1, 0x8000_0001),
                (1, 2, 2, left),
                (1, 3, 4, left),
                (1, 3, 4, 42),
            ] {
                let mut invalid = file.clone();
                write_cell(&mut invalid, plane, x, y, packed);
                assert!(
                    !eligible(&invalid),
                    "DS1 version {version}, plane {plane}, ({x},{y}), {packed:#x}"
                );
            }
            write_cell(&mut file, 0, 0, 1, 1);
            write_cell(&mut file, 1, 0, 1, left);
            assert!(
                !eligible(&file),
                "DS1 version {version} with a perimeter wall"
            );
        }

        let mut file = padded_room_fixture(&[16, 3, 4, 0, 0, 0, 4, 2], 11, &[0, 0]);
        let write_cell = |file: &mut [u8], plane, x, y, packed| {
            write_grid_cell(&mut file[8 * 4..], plane, x, y, packed);
        };
        for (layer, x, y, orientation) in [(0, 1, 1, 1), (1, 2, 1, 2), (2, 1, 2, 1), (3, 2, 3, 2)] {
            write_cell(&mut file, layer * 2, x, y, 0x0010_0101);
            write_cell(&mut file, layer * 2 + 1, x, y, orientation);
        }
        write_cell(&mut file, 8, 1, 1, 0x0010_0102);
        write_cell(&mut file, 9, 2, 3, 0x0010_0102);
        write_cell(&mut file, 10, 2, 3, 0x0810_0100);
        assert!(eligible(&file));

        for (plane, x, y, packed) in [
            (2, 2, 1, 0x0010_0105), // Link flags on a later wall.
            (7, 2, 3, 3),           // An unsupported orientation on wall 3.
            (7, 3, 4, 1),           // An orientation on empty wall padding.
            (9, 2, 3, 0x0010_0103), // Two components in the second floor plane.
            (9, 2, 3, 0x01e0_0102), // A hidden tile in the second floor plane.
            (9, 0, 1, 0x0010_0102), // An active tile on the second floor perimeter.
        ] {
            let mut invalid = file.clone();
            write_cell(&mut invalid, plane, x, y, packed);
            assert!(!eligible(&invalid), "plane {plane}, ({x},{y}), {packed:#x}");
        }

        write_cell(&mut file, 6, 0, 1, 0x0010_0101);
        write_cell(&mut file, 7, 0, 1, 2);
        assert!(
            !eligible(&file),
            "an active wall on the perimeter of wall plane 3"
        );
    }

    fn grid_fixture_4x3(header: &[i32], planes: u32) -> Vec<u8> {
        let mut file = words(header);
        for plane in 0..planes {
            for cell in 0..12 {
                file.extend((0x1234_0000 + plane * 0x100 + cell).to_le_bytes());
            }
        }
        if header[0] >= 2 {
            file.extend(words(&[0]));
        }
        file
    }

    #[test]
    fn reads_signed_ds1_object_records_at_each_stride() {
        let mut unaligned_legacy = words(&[5, 3, 2, 1]);
        unaligned_legacy.extend_from_slice(b"test\0");
        unaligned_legacy.extend(words(&[0]));
        unaligned_legacy.resize(125, 0); // Two 48-byte planes and the initial count.

        let fields = [
            [i32::MIN, 0x0123_4567, -18, 19],
            [23, -29, i32::MAX, i32::MIN],
        ];
        for (mut file, flags) in [
            (grid_fixture_4x3(&[2, 3, 2], 5), [None, None]),
            (unaligned_legacy, [None, None]),
            (grid_fixture_4x3(&[6, 3, 2, 0, 0], 2), [Some(0), Some(-4)]),
        ] {
            file.truncate(file.len() - 4);
            file.extend(words(&[2]));
            for (record, flags) in fields.into_iter().zip(flags) {
                file.extend(words(&record));
                file.extend(flags.into_iter().flat_map(i32::to_le_bytes));
            }
            file.extend_from_slice(b"opaque trailer");

            let grid = Ds1Grid::parse_owned(file)
                .unwrap()
                .crop(1..2, 1..2)
                .unwrap();
            assert_eq!(grid.source_object_count(), Some(2));
            for (index, ([kind, id, x, y], flags)) in fields.into_iter().zip(flags).enumerate() {
                assert_eq!(
                    grid.source_object(index),
                    Ok(Ds1ObjectRecord {
                        kind,
                        id,
                        x,
                        y,
                        flags
                    })
                );
            }
            for index in [2, usize::MAX] {
                assert_eq!(
                    grid.source_object(index),
                    Err("DS1 object index out of range")
                );
            }
        }
    }

    #[test]
    fn distinguishes_omitted_empty_and_truncated_ds1_object_tables() {
        let absent = grid_fixture_4x3(&[1, 3, 2], 5);
        let grid = Ds1Grid::parse(&absent).unwrap();
        assert_eq!(grid.source_object_count(), None);
        assert_eq!(grid.source_object(0), Err("DS1 object table absent"));

        let mut empty = grid_fixture_4x3(&[2, 3, 2], 5);
        empty.extend(words(&[1, 2, 3, 4]));
        let grid = Ds1Grid::parse(&empty).unwrap();
        assert_eq!(grid.source_object_count(), Some(0));
        assert_eq!(grid.source_object(0), Err("DS1 object index out of range"));

        let mut file = grid_fixture_4x3(&[6, 3, 2, 0, 0], 2);
        let count_offset = file.len() - 4;
        file.truncate(count_offset);
        file.extend(words(&[-1]));
        assert_eq!(
            Ds1Grid::parse(&file).unwrap_err(),
            "negative DS1 layout count"
        );
        file.truncate(count_offset);
        file.extend(words(&[2, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]));
        assert_eq!(
            Ds1Grid::parse(&file).unwrap().source_object_count(),
            Some(2)
        );
        for (end, error) in [
            (count_offset + 3, "truncated DS1 layout count"),
            (file.len() - 1, "truncated DS1 object table"),
        ] {
            assert_eq!(Ds1Grid::parse(&file[..end]).unwrap_err(), error);
        }
    }

    #[test]
    fn reads_typed_ds1_planes_from_their_physical_order() {
        use Ds1Plane::{Floor, Orientation, Shadow, Wall};

        let legacy = grid_fixture_4x3(&[1, 3, 2], 5);
        let modern = grid_fixture_4x3(&[18, 3, 2, 0, 2, 0, 2, 2], 8);
        let shadow_only = grid_fixture_4x3(&[18, 3, 2, 0, 0, 0, 0, 0], 1);
        let cases: &[(&[u8], [usize; 2], &[(Ds1Plane, u32)])] = &[
            (
                &legacy,
                [1, 1],
                &[
                    (Wall(0), 0),
                    (Floor(0), 1),
                    (Orientation(0), 2),
                    (Shadow, 4),
                ],
            ),
            (
                &modern,
                [2, 2],
                &[
                    (Wall(0), 0),
                    (Orientation(0), 1),
                    (Wall(1), 2),
                    (Orientation(1), 3),
                    (Floor(0), 4),
                    (Floor(1), 5),
                    (Shadow, 6),
                ],
            ),
            (&shadow_only, [0, 0], &[(Shadow, 0)]),
        ];
        for &(file, [walls, floors], planes) in cases {
            let grid = Ds1Grid::parse(file).unwrap();
            assert_eq!([grid.wall_layers(), grid.floor_layers()], [walls, floors]);
            for &(plane, index) in planes {
                assert_eq!(grid.cell(plane, 3, 2).unwrap(), 0x1234_000b + index * 0x100);
            }
            for layer in [
                Wall(walls),
                Orientation(walls),
                Floor(floors),
                Wall(usize::MAX),
            ] {
                assert_eq!(grid.cell(layer, 0, 0), Err("DS1 layer index out of range"));
            }
        }
    }

    #[test]
    fn bounds_ds1_crops_in_source_coordinates() {
        let file = grid_fixture_4x3(&[18, 3, 2, 0, 0, 0, 1, 1], 4);
        let grid = Ds1Grid::parse(&file).unwrap();
        assert_eq!(grid.bounds(), [0..4, 0..3]);
        let crop = grid.crop(1..4, 1..3).unwrap();
        assert_eq!(crop.bounds(), [1..4, 1..3]);
        assert_eq!(crop.cell(Ds1Plane::Floor(0), 1, 1), Ok(0x1234_0205));
        assert_eq!(crop.cell(Ds1Plane::Floor(0), 3, 2), Ok(0x1234_020b));
        for (x, y) in [(0, 1), (1, 0), (4, 1), (1, 3), (usize::MAX, 2)] {
            assert_eq!(
                crop.cell(Ds1Plane::Floor(0), x, y),
                Err("DS1 cell coordinates out of range")
            );
        }
        assert_eq!(crop.crop(2..3, 2..3).unwrap().bounds(), [2..3, 2..3]);

        for (x, y) in [
            (0..2, 1..2),
            (1..2, 0..2),
            (2..2, 1..2),
            (1..2, Range { start: 2, end: 1 }),
            (1..5, 1..2),
            (1..2, 1..usize::MAX),
        ] {
            let crop = Ds1Grid::parse(&file).unwrap().crop(1..4, 1..3).unwrap();
            assert_eq!(crop.crop(x, y).unwrap_err(), "DS1 crop out of range");
        }
        assert_eq!(
            Ds1Grid::parse(&file[..file.len() - 5]).unwrap_err(),
            "truncated DS1 grid"
        );
    }

    #[test]
    fn preserves_raw_orientation_and_checks_the_classic_lookup() {
        let cases: &[(&[i32], usize, usize, bool)] = &[
            (&[3, 3, 2, 0], 5, 2, true),
            (&[6, 3, 2, 0, 1], 4, 1, true),
            (&[7, 3, 2, 0, 1], 4, 1, false),
        ];
        let stored = [3_u32, 41, 42, 0x8000_0003];
        let mapped = [
            Ok(1),
            Ok(20),
            Err("DS1 legacy orientation out of range"),
            Err("DS1 legacy orientation out of range"),
        ];
        for &(header, planes, orientation_plane, legacy) in cases {
            let mut file = grid_fixture_4x3(header, planes as u32);
            let first = (header.len() + orientation_plane * 12 + 4) * 4;
            for (chunk, value) in file[first..first + 16].chunks_exact_mut(4).zip(stored) {
                chunk.copy_from_slice(&value.to_le_bytes());
            }
            let grid = Ds1Grid::parse(&file).unwrap().crop(0..4, 1..2).unwrap();
            for (x, raw) in stored.into_iter().enumerate() {
                assert_eq!(grid.cell(Ds1Plane::Orientation(0), x, 1), Ok(raw));
                let expected = if legacy { mapped[x] } else { Ok(raw as i32) };
                assert_eq!(grid.orientation(0, x, 1), expected);
            }
        }
    }

    #[test]
    fn reads_addressed_ds1_cells_at_version_specific_offsets() {
        let mut legacy = words(&[3, 1, 2, 1]);
        legacy.extend_from_slice(b"synthetic\0");
        legacy.resize(146, 0);
        legacy[26..30].copy_from_slice(&[1, 0x23, 0x45, 0x67]);
        legacy[86] = 3; // Legacy orientation is the stored code, before translation.
        legacy[142..146].copy_from_slice(&[0x10, 0x32, 0x54, 0x76]);
        legacy.extend(words(&[0]));

        let mut tagged = words(&[13, 1, 2, 0, 2, 0, -1, -1, 1]);
        tagged.resize(156, 0);
        tagged[148..152].copy_from_slice(&[0xef, 0xcd, 0xab, 0x89]);
        tagged.extend(words(&[0]));

        let mut modern = words(&[18, 1, 2, 0, 1, 0, 2, 2]);
        modern.resize(224, 0);
        modern[160..164].copy_from_slice(&[0x98, 0xba, 0xdc, 0xfe]);
        modern[220..224].copy_from_slice(&[0x78, 0x56, 0x34, 0x12]);
        modern.extend(words(&[0]));
        modern.extend_from_slice(b"opaque trailer");

        for (file, plane, x, y, offset, value) in [
            (&legacy, 0, 0, 0, 26, 0x67452301),
            (&legacy, 2, 1, 1, 86, 3),
            (&legacy, 4, 1, 2, 142, 0x76543210),
            (&tagged, 4, 0, 2, 148, 0x89abcdef),
            (&modern, 5, 0, 1, 160, 0xfedcba98),
            (&modern, 7, 1, 2, 220, 0x12345678),
        ] {
            let cell = Ds1Cell::parse(file, plane, x, y).unwrap();
            assert_eq!(cell.offset, offset);
            assert_eq!(cell.value, value);
        }
        assert_eq!(
            Ds1Cell::parse(&legacy, 2, 1, 1).unwrap().to_string(),
            "plane=2\tx=1\ty=1\toffset=86\tvalue=0x00000003"
        );
    }

    #[test]
    fn rejects_ds1_cell_addresses_outside_the_validated_grid() {
        let mut file = words(&[18, 1, 2, 0, 0, 0, 0, 0]);
        file.resize(56, 0);
        file.extend(words(&[1]));
        file.resize(80, 0xff);
        assert_eq!(Ds1Cell::parse(&file, 0, 1, 2).unwrap().offset, 52);
        for plane in [1, usize::MAX] {
            assert_eq!(
                Ds1Cell::parse(&file, plane, 0, 0).unwrap_err(),
                "DS1 plane index out of range"
            );
        }
        for (x, y) in [(2, 0), (0, 3), (usize::MAX, 0), (0, usize::MAX)] {
            assert_eq!(
                Ds1Cell::parse(&file, 0, x, y).unwrap_err(),
                "DS1 cell coordinates out of range"
            );
        }
        for (end, error) in [
            (55, "truncated DS1 grid"),
            (59, "truncated DS1 layout count"),
            (79, "truncated DS1 object table"),
        ] {
            assert_eq!(Ds1Cell::parse(&file[..end], 0, 0, 0).unwrap_err(), error);
        }
        file[0] = 19;
        assert_eq!(
            Ds1Cell::parse(&file, 0, 0, 0).unwrap_err(),
            "unsupported DS1 layout version"
        );
    }

    #[test]
    fn reads_ds1_grid_and_object_layout_across_version_gates() {
        struct Case<'a> {
            header: &'a [i32],
            dependencies: &'a [u8],
            counts: &'a [i32],
            layers: [usize; 3],
            order: &'a str,
            grid: Range<usize>,
            object_stride: Option<usize>,
        }
        let old_order = "wall,floor,orientation,tag,shadow";
        let modern_order = "wall+orientation,floor,shadow";
        let tagged_order = "wall+orientation,floor,shadow,tag";
        let cases = [
            Case {
                header: &[1, 1, 2],
                dependencies: b"",
                counts: &[],
                layers: [1, 1, 1],
                order: old_order,
                grid: 12..132,
                object_stride: None,
            },
            Case {
                header: &[3, 1, 2, 1],
                dependencies: b"x\0",
                counts: &[],
                layers: [1, 1, 1],
                order: old_order,
                grid: 18..138,
                object_stride: Some(16),
            },
            Case {
                header: &[5, 1, 2, 0],
                dependencies: b"",
                counts: &[0],
                layers: [0, 1, 0],
                order: modern_order,
                grid: 20..68,
                object_stride: Some(16),
            },
            Case {
                header: &[6, 1, 2, 0],
                dependencies: b"",
                counts: &[0],
                layers: [0, 1, 0],
                order: modern_order,
                grid: 20..68,
                object_stride: Some(20),
            },
            Case {
                header: &[8, 1, 2, 2, 0],
                dependencies: b"",
                counts: &[1],
                layers: [1, 1, 0],
                order: modern_order,
                grid: 24..120,
                object_stride: Some(20),
            },
            Case {
                header: &[9, 1, 2, 2, 0],
                dependencies: b"",
                counts: &[-1, -1, 1],
                layers: [1, 1, 0],
                order: modern_order,
                grid: 32..128,
                object_stride: Some(20),
            },
            Case {
                header: &[13, 1, 2, 0, 2, 0],
                dependencies: b"",
                counts: &[-1, -1, 1],
                layers: [1, 1, 1],
                order: tagged_order,
                grid: 36..156,
                object_stride: Some(20),
            },
            Case {
                header: &[14, 1, 2, 2, 0, 0],
                dependencies: b"",
                counts: &[1],
                layers: [1, 1, 0],
                order: modern_order,
                grid: 28..124,
                object_stride: Some(20),
            },
            Case {
                header: &[16, 1, 2, 0, 1, 0],
                dependencies: b"",
                counts: &[2, 2],
                layers: [2, 2, 1],
                order: tagged_order,
                grid: 32..224,
                object_stride: Some(20),
            },
        ];
        for case in cases {
            let mut file = words(case.header);
            file.extend_from_slice(case.dependencies);
            file.extend(words(case.counts));
            assert_eq!(file.len(), case.grid.start, "fixture grid offset");
            file.resize(case.grid.end, 0);
            let objects = case.object_stride.map(|stride| {
                file.extend(words(&[1]));
                let start = file.len();
                file.resize(start + stride, 0xff);
                ObjectTable {
                    count: 1,
                    records: start..file.len(),
                    record_bytes: stride,
                }
            });
            let end = file.len();
            file.extend_from_slice(b"opaque trailer");

            let parsed = Ds1Layout::parse(&file).unwrap();
            assert_eq!([parsed.walls, parsed.floors, parsed.tags], case.layers);
            assert_eq!(parsed.layer_order(), case.order);
            assert_eq!(parsed.plane_bytes, 24);
            assert_eq!(parsed.grid, case.grid);
            assert_eq!(parsed.objects, objects);
            assert!(Ds1Layout::parse(&file[..end - 1]).is_err());
        }
    }

    #[test]
    fn bounds_ds1_layout_counts_and_retains_header_only_version_policy() {
        for (fixture, error) in [
            (words(&[9, 0, 0, 0, 0, 1]), "truncated DS1 grid prelude"),
            (words(&[4, 0, 0, 0]), "truncated DS1 layout count"),
            (words(&[4, 0, 0, 0, -1]), "negative DS1 layout count"),
            (
                words(&[16, 0, 0, 0, 0, 0, 0, -1]),
                "negative DS1 layout count",
            ),
            (
                words(&[1, i32::MAX - 1, i32::MAX - 1]),
                "DS1 grid size overflow",
            ),
            (
                words(&[4, 0, 0, 0, 0, 0, 0, -1]),
                "negative DS1 layout count",
            ),
            (
                words(&[4, 0, 0, 0, 0, 0, 0, 1]),
                "truncated DS1 object table",
            ),
        ] {
            assert_eq!(Ds1Layout::parse(&fixture).unwrap_err(), error);
        }
        let empty = words(&[16, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let empty = Ds1Layout::parse(&empty).unwrap();
        assert_eq!(empty.grid, 32..36);
        assert_eq!(
            empty.objects,
            Some(ObjectTable {
                count: 0,
                records: 40..40,
                record_bytes: 20,
            })
        );
        let future = words(&[19, 0, 0, 0, 0, 0]);
        assert!(Ds1Header::parse(&future).is_ok());
        assert_eq!(
            Ds1Layout::parse(&future).unwrap_err(),
            "unsupported DS1 layout version",
        );
    }

    #[test]
    fn reads_legacy_ds1_preambles_without_parsing_the_body() {
        let cases: &[(&[i32], &[u8], &str)] = &[
            (
                &[2, 0, 1],
                b"",
                "version=2\twidth=1\theight=2\tact=-\ttag=-\tdependencies=0",
            ),
            (
                &[3, 7, 1, 1],
                b"first.dt1\0",
                "version=3\twidth=8\theight=2\tact=-\ttag=-\tdependencies=1",
            ),
            (
                &[8, 1, 6, 0, 2],
                b"first.dt1\0second.dt1\0",
                "version=8\twidth=2\theight=7\tact=0\ttag=-\tdependencies=2",
            ),
            (
                &[10, 9, 8, 2, 1, 0],
                b"",
                "version=10\twidth=10\theight=9\tact=2\ttag=1\tdependencies=0",
            ),
            (
                &[18, 11, 2, 4, 0, 1],
                b"last.dt1\0",
                "version=18\twidth=12\theight=3\tact=4\ttag=0\tdependencies=1",
            ),
        ];
        for &(words, names, expected) in cases {
            let mut bytes: Vec<_> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            bytes.extend_from_slice(names);
            bytes.extend_from_slice(b"unexamined bytes");
            assert_eq!(Ds1Header::parse(&bytes).unwrap().to_string(), expected);
        }
    }
}
