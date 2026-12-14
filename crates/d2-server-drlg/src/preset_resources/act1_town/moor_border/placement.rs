//! Committed geometry and open orths for the cold Blood Moor in Normal Act I.

use super::{CommittedTownStart, Rect, unsupported};
use crate::preset_resources::{
    act1_town::{CAMP, LEVEL_DEF_RECORD_SIZE, LEVELS, MOOR, PARENT, PlacementList},
    word,
};
use crate::seed::Seed;
use std::io;

/// The second Act I list starts with fixed placements for Moo Moo Farm and the Monastery Gate.
/// Tamoe Highland follows the gate, then Black Marsh and Dark Wood. No node has a next link.
pub(super) const LIST2_LEVELS: [usize; 5] = [39, 26, 7, 6, 5];
const LIST2_PREV: [Option<usize>; 5] = [None, None, Some(1), Some(2), Some(3)];

/// Second-list rectangles and directions. Fixed nodes and entries past the end use -1.
#[derive(Debug)]
pub(super) struct SecondList {
    rects: [Rect; 5],
    current: [i32; 6],
}

impl SecondList {
    /// Both lists start with separate copies of the act seed after one draw from `(map_seed, 666)`.
    /// Exhausting a node's choices resets it and backs up one node. Failed validation retries the
    /// current node.
    pub fn place(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], difficulty: u8, map_seed: u32) -> io::Result<Self> {
        let d = 4 * usize::from(difficulty);
        let field = |id: usize, offset| -> io::Result<i32> {
            let row = rows.get(id).ok_or_else(|| unsupported(format!("levels.bin has no row {id}")))?;
            Ok(i32::from_le_bytes(word(row, offset)))
        };
        let mut rects = [Rect::default(); 5];
        for (rect, &id) in rects.iter_mut().zip(&LIST2_LEVELS) {
            rect.size = [field(id, 0x0c + d)?, field(id, 0x18 + d)?];
        }
        let mut seed = Seed::from_words(map_seed, 666);
        seed.draw();
        let mut initial = [-1i32; 5];
        let mut current = [-1i32; 6];
        let mut node = 0usize;
        for _ in 0..100_000 {
            if node == LIST2_LEVELS.len() {
                return Ok(Self { rects, current });
            }
            let Some(prev) = LIST2_PREV[node] else {
                // Use the fixed LevelDefs offsets.
                let id = LIST2_LEVELS[node];
                rects[node].origin = [field(id, 0x24)?, field(id, 0x28)?];
                if Self::valid(&rects, node) {
                    node += 1;
                    continue;
                }
                return Err(unsupported("the fixed second-list node overlaps"));
            };
            let p = rects[prev];
            let [w, h] = rects[node].size;
            let dir = if node == 2 {
                // Direction 0 always places the highland below the gate.
                initial[node] = 0;
                0
            } else if initial[node] == -1 {
                initial[node] = (seed.draw() & 3) as i32;
                initial[node]
            } else {
                let next = (current[node] + 1) % 4;
                if next == initial[node] {
                    initial[node] = -1;
                    current[node] = -1;
                    node -= 1;
                    continue;
                }
                next
            };
            current[node] = dir;
            let ([px, py], [pw, ph]) = (p.origin, p.size);
            rects[node].origin = if node == 2 {
                [px, py + ph]
            } else {
                match dir {
                    0 => [px - 0x10, py + ph],
                    1 => [px - w, py - 0x10],
                    2 => [px + pw - w + 0x10, py - h],
                    _ => [px + pw, py + ph - h + 0x10],
                }
            };
            if Self::valid(&rects, node) {
                node += 1;
            } else if node == 2 {
                return Err(unsupported("the Tamoe Highland placement fails"));
            }
        }
        Err(unsupported("the second Act I list does not settle"))
    }

    /// Reject overlap with earlier nodes except the predecessor. Also reserve 200 tiles north of
    /// node 0.
    fn valid(rects: &[Rect; 5], node: usize) -> bool {
        let separate = |a: Rect, b: Rect| !a.overlaps(b);
        if !(0..node).all(|j| Some(j) == LIST2_PREV[node] || separate(rects[node], rects[j])) {
            return false;
        }
        if node == 0 {
            return true;
        }
        let mut farm = rects[0];
        farm.origin[1] -= 200;
        farm.size[1] += 200;
        separate(farm, rects[node])
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Orth {
    pub level: i32,
    pub rect: Rect,
    pub direction: u8,
    pub preset: bool,
}

#[derive(Debug)]
pub(crate) struct Placement {
    /// The generated level (2 Blood Moor, 3 Cold Plains).
    pub level: i32,
    /// The generated level's rectangle (the Blood Moor's for level 2).
    pub moor: Rect,
    /// Town rectangle used to measure transition and cave positions.
    pub town: Rect,
    pub orths: Vec<Orth>,
    pub vis: [i32; 8],
    pub warp: [i32; 8],
    pub start_seed: u32,
    pub wilderness_flags: u32,
}

impl Placement {
    pub fn read(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        start: CommittedTownStart,
        resolved_act_seed: u32,
        difficulty: u8,
    ) -> io::Result<Self> {
        if difficulty != 0 {
            return Err(unsupported(
                "Blood Moor primary border requires Normal difficulty",
            ));
        }
        let (list, start_seed) = PlacementList::from_act(rows, difficulty, resolved_act_seed)?;
        let town = list.rects[CAMP];
        let moor = list.rects[MOOR];
        let plains = list.rects[PARENT[MOOR]];
        if start_seed != start.drlg_start_seed
            || start_seed != 0x4053_b4e9
            || list.sides[CAMP].dir != start.direction
            || start.direction != 1
            || town.origin != start.town_origin
            || Some(moor.origin) != start.moor_origin
            || (town.origin, town.size) != ([864, 912], [56, 40])
            || (moor.origin, moor.size) != ([920, 904], [96, 56])
            || (plains.origin, plains.size) != ([1016, 920], [80, 80])
        {
            return Err(unsupported(
                "unqualified committed Act I placement for Blood Moor",
            ));
        }

        // PlacementList::from_act checked all five level ordinals.
        let field = |id: usize, offset| i32::from_le_bytes(word(&rows[id], offset));
        if (field(1, 0x30), field(1, 0x34)) != (2, 1)
            || (field(2, 0x30), field(2, 0x34)) != (3, 2)
            || (field(3, 0x30), field(3, 0x34)) != (3, 2)
            || (field(2, 0x0c), field(2, 0x18)) != (80, 80)
        {
            return Err(unsupported(
                "unqualified town, Moor or Cold Plains level definition",
            ));
        }
        // On this town the first reciprocal commit opens slot zero to level 2.
        // Another source topology can reach a different destination or use a warp.
        if (0..8).any(|i| field(1, 0x48 + i * 4) != 0 || field(1, 0x68 + i * 4) != -1) {
            return Err(unsupported(
                "unqualified Rogue Encampment Vis/Warp topology",
            ));
        }
        let mut vis: [i32; 8] = std::array::from_fn(|i| field(2, 0x48 + i * 4));
        let warp = std::array::from_fn(|i| field(2, 0x68 + i * 4));
        if vis != [0, 0, 0, 8, 8, 8, 8, 0] || warp != [-1, -1, -1, 0, 1, 2, 3, -1] {
            return Err(unsupported("unqualified Blood Moor Vis/Warp topology"));
        }
        // The placement list connects the Plains first and town second. The
        // installed rows have neither connection yet. Each takes the first free slot.
        for (node, &parent) in PARENT.iter().enumerate().skip(1) {
            let other = if node == MOOR {
                parent
            } else if parent == MOOR {
                node
            } else {
                continue;
            };
            let slot = vis
                .iter()
                .zip(&warp)
                .position(|(&id, &warp)| id == 0 && warp == -1)
                .ok_or_else(|| unsupported("Blood Moor has no free Vis slot"))?;
            vis[slot] = LEVELS[other] as i32;
        }
        let mut orths = Vec::new();
        for (&level, &warp_id) in vis.iter().zip(&warp) {
            if level == 0 || warp_id != -1 {
                continue;
            }
            let rect = match level {
                1 => town,
                3 => plains,
                _ => return Err(unsupported("unqualified open Blood Moor neighbor")),
            };
            let direction = if rect.origin[0] + rect.size[0] == moor.origin[0] {
                0
            } else if rect.origin[0] == moor.origin[0] + moor.size[0] {
                2
            } else {
                return Err(unsupported(
                    "Blood Moor open border requires east and west orths",
                ));
            };
            orths.push(Orth {
                level,
                direction,
                rect,
                preset: field(level as usize, 0x30) == 2,
            });
        }
        orths.sort_by_key(|orth| orth.direction);
        if orths.len() != 2 {
            return Err(unsupported("Blood Moor needs both open orths"));
        }
        Ok(Self {
            level: LEVELS[MOOR] as i32,
            moor,
            town,
            orths,
            vis,
            warp,
            start_seed,
            wilderness_flags: act1_wilderness_flags(
                LEVELS[MOOR],
                list.sides[MOOR].dir,
                list.sides[CAMP].dir,
            ),
        })
    }

    /// Build the Blood Moor from any accepted Act I placement. Link the Plains first and town
    /// second for every seed. Derive sides from the rectangles of unwarped Vis neighbors and sort
    /// by direction and position.
    pub(super) fn general(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], list: &PlacementList, start_seed: u32) -> io::Result<Self> {
        effective_vis(rows)?;
        Self::general_level(rows, list, start_seed, MOOR)
    }

    /// First-list wilderness node (1 Cold Plains, 2 Blood Moor). Apply reciprocal links to the
    /// Levels.txt row in node order, starting with the predecessor and then each successor.
    pub(super) fn general_level(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        list: &PlacementList,
        start_seed: u32,
        node: usize,
    ) -> io::Result<Self> {
        let parents: [Option<usize>; 5] = std::array::from_fn(|i| (i != 0).then_some(PARENT[i]));
        let dirs = (list.sides[node].dir, list.sides.get(node + 1).map_or(usize::MAX, |s| s.dir));
        Self::linked(rows, (&LEVELS, &parents, &list.rects), list.rects[CAMP], start_seed, node, dirs)
    }

    /// Any node of the second Act I list (`node` indexes [`LIST2_LEVELS`]: 3 Black Marsh,
    /// 4 Dark Wood); the town rectangle comes from the first list.
    pub(super) fn second_level(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        list: &PlacementList,
        second: &SecondList,
        start_seed: u32,
        node: usize,
    ) -> io::Result<Self> {
        // Fixed nodes and entries beyond the list use -1, which matches no rule.
        let dir = |i: usize| usize::try_from(second.current[i]).unwrap_or(usize::MAX);
        let dirs = (dir(node), dir(node + 1));
        Self::linked(rows, (&LIST2_LEVELS, &LIST2_PREV, &second.rects), list.rects[CAMP], start_seed, node, dirs)
    }

    /// Apply reciprocal links in node order, predecessor first. The current and following
    /// directions determine wilderness flags.
    fn linked(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        (ids, parents, rects): (&[usize; 5], &[Option<usize>; 5], &[Rect; 5]),
        town: Rect,
        start_seed: u32,
        node: usize,
        (direction, next_direction): (usize, usize),
    ) -> io::Result<Self> {
        let moor = rects[node];
        let (vis, warp) = linked_vis(rows, ids, parents, node)?;
        let field = |id: usize, offset| i32::from_le_bytes(word(&rows[id], offset));
        let mut orths: Vec<Orth> = Vec::new();
        for (&level, &warp_id) in vis.iter().zip(&warp) {
            if level == 0 || warp_id != -1 {
                continue;
            }
            let rect = ids
                .iter()
                .position(|&id| id as i32 == level)
                .map(|other| rects[other])
                .ok_or_else(|| unsupported(format!("open neighbor {level} is outside its Act I list")))?;
            let direction = direction_between(moor, rect)
                .ok_or_else(|| unsupported("open wilderness neighbor does not share an edge"))?;
            let orth = Orth { level, rect, direction, preset: field(level as usize, 0x30) == 2 };
            // Compare with the head only in a single-node list. For longer lists, start at the
            // second node.
            let at = match orths.len() {
                0 => 0,
                1 => usize::from(!insert_before(&orth, &orths[0])),
                n => (1..n).find(|&i| insert_before(&orth, &orths[i])).unwrap_or(n),
            };
            orths.insert(at, orth);
        }
        Ok(Self {
            level: ids[node] as i32,
            moor,
            town,
            orths,
            vis,
            warp,
            start_seed,
            wilderness_flags: act1_wilderness_flags(ids[node], direction, next_direction),
        })
    }

    /// Clip the two open vertical sides of the clockwise ring in inclusive world tiles, then
    /// normalize and simplify to eight-tile cells.
    pub fn vertices(&self) -> Vec<[u32; 3]> {
        let [w, h] = self.moor.size;
        let mut ring: Vec<[u32; 3]> = Vec::new();
        let mut push = |x: i32, y: i32, flags| {
            let cell = [(x / 8) as u32, (y / 8) as u32, flags];
            if let Some(last) = ring.last_mut()
                && last[..2] == cell[..2]
            {
                last[2] |= flags;
            } else {
                ring.push(cell);
            }
        };
        for &orth in &self.orths {
            let low = (orth.rect.origin[1] - self.moor.origin[1]).max(0);
            let high =
                (orth.rect.origin[1] + orth.rect.size[1] - 1 - self.moor.origin[1]).min(h - 1);
            let flags = 1 | (u32::from(orth.preset) << 1);
            if orth.direction == 0 {
                push(0, h - 1, 0);
                push(0, high, flags);
                push(0, low, 0);
                push(0, 0, 0);
            } else {
                push(w - 1, 0, 0);
                push(w - 1, low, flags);
                push(w - 1, high, 0);
                push(w - 1, h - 1, 0);
            }
        }
        ring
    }

    pub fn link_mask(&self, x: u32, y: u32) -> io::Result<u32> {
        // Probe the neighbor four tiles beyond the edge and four tiles down from the start of this
        // cell.
        let (direction, offset) = if x == 0 { (0, -4) } else { (2, 12) };
        let probe = [
            self.moor.origin[0] + x as i32 * 8 + offset,
            self.moor.origin[1] + y as i32 * 8 + 4,
        ];
        let orth = self
            .orths
            .iter()
            .find(|o| {
                o.direction == direction
                    && (0..2).all(|a| {
                        (o.rect.origin[a]..o.rect.origin[a] + o.rect.size[a]).contains(&probe[a])
                    })
            })
            .ok_or_else(|| unsupported("open edge probe missed its committed orth"))?;
        let slot = self
            .vis
            .iter()
            .position(|&level| level == orth.level)
            .ok_or_else(|| unsupported("open orth has no effective Vis slot"))?;
        Ok(0x10 << slot)
    }
}

/// The Blood Moor Vis/Warp after both reciprocal commits (see [`Placement::read`]).
fn effective_vis(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]]) -> io::Result<([i32; 8], [i32; 8])> {
    let field = |id: usize, offset| i32::from_le_bytes(word(&rows[id], offset));
    if (0..8).any(|i| field(1, 0x48 + i * 4) != 0 || field(1, 0x68 + i * 4) != -1) {
        return Err(unsupported("unqualified Rogue Encampment Vis/Warp topology"));
    }
    let mut vis: [i32; 8] = std::array::from_fn(|i| field(2, 0x48 + i * 4));
    let warp = std::array::from_fn(|i| field(2, 0x68 + i * 4));
    if vis != [0, 0, 0, 8, 8, 8, 8, 0] || warp != [-1, -1, -1, 0, 1, 2, 3, -1] {
        return Err(unsupported("unqualified Blood Moor Vis/Warp topology"));
    }
    for (node, &parent) in PARENT.iter().enumerate().skip(1) {
        let other = if node == MOOR {
            parent
        } else if parent == MOOR {
            node
        } else {
            continue;
        };
        let slot = vis
            .iter()
            .zip(&warp)
            .position(|(&id, &warp)| id == 0 && warp == -1)
            .ok_or_else(|| unsupported("Blood Moor has no free Vis slot"))?;
        vis[slot] = LEVELS[other] as i32;
    }
    Ok((vis, warp))
}

/// Update Vis/Warp for this node's links. Clear the Warp of an existing target or take the first
/// slot with neither Vis nor Warp.
fn linked_vis(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    ids: &[usize; 5],
    parents: &[Option<usize>; 5],
    node: usize,
) -> io::Result<([i32; 8], [i32; 8])> {
    let id = ids[node];
    let row = rows.get(id).ok_or_else(|| unsupported(format!("levels.bin has no row {id}")))?;
    let field = |offset| i32::from_le_bytes(word(row, offset));
    let mut vis: [i32; 8] = std::array::from_fn(|i| field(0x48 + i * 4));
    let mut warp: [i32; 8] = std::array::from_fn(|i| field(0x68 + i * 4));
    for (other, &parent) in parents.iter().enumerate() {
        let Some(parent) = parent else { continue };
        let target = if other == node {
            parent
        } else if parent == node {
            other
        } else {
            continue;
        };
        let target = ids[target] as i32;
        if let Some(slot) = vis.iter().position(|&v| v == target) {
            warp[slot] = -1;
            continue;
        }
        let slot = vis
            .iter()
            .zip(&warp)
            .position(|(&v, &w)| v == 0 && w == -1)
            .ok_or_else(|| unsupported(format!("level {id} has no free Vis slot")))?;
        vis[slot] = target;
    }
    Ok((vis, warp))
}

/// Direction of the other rectangle (west 0, east 2, north 1, south 3), or `None` if no side
/// applies.
pub(crate) fn direction_between(level: Rect, other: Rect) -> Option<u8> {
    let ([x, y], [w, h]) = (level.origin, level.size);
    let ([ox, oy], [ow, oh]) = (other.origin, other.size);
    if x > ox {
        if x == ox + ow {
            return Some(0);
        }
    } else if ox == x + w {
        return Some(2);
    }
    if y > oy {
        if y == oy + oh {
            return Some(1);
        }
    } else if oy == y + h {
        return Some(3);
    }
    None
}

/// Order by direction, then by position along that side.
pub(crate) fn insert_before(new: &Orth, existing: &Orth) -> bool {
    if existing.direction > new.direction {
        return true;
    }
    if existing.direction != new.direction {
        return false;
    }
    let (a, b) = (new.rect.origin, existing.rect.origin);
    match new.direction {
        0 => b[1] > a[1],
        1 => b[0] < a[0],
        2 => b[1] < a[1],
        _ => b[0] > a[0],
    }
}

// Each wilderness rule selects a level (0 matches any), excludes two levels and contributes a mask
// when both adjacent directions match.
fn act1_wilderness_flags(level: usize, direction: usize, next_direction: usize) -> u32 {
    const RULES: [[usize; 6]; 15] = [
        [0, 2, 3, 1, 0, 4],
        [0, 2, 3, 2, 3, 4],
        [0, 3, 17, 2, 1, 8],
        [0, 3, 17, 3, 0, 8],
        [0, 3, 17, 1, 1, 16],
        [0, 3, 17, 3, 3, 16],
        [2, 0, 0, 0, 0, 8],
        [2, 0, 0, 2, 2, 8],
        [2, 0, 0, 3, 0, 8],
        [2, 0, 0, 3, 2, 8],
        [2, 0, 0, 0, 1, 0x400],
        [2, 0, 0, 1, 1, 0x400],
        [2, 0, 0, 2, 1, 0x200],
        [2, 0, 0, 2, 2, 0x80],
        [2, 0, 0, 3, 2, 0x100],
    ];
    let mut flags = 0;
    for [only, skip_a, skip_b, current, next, bits] in RULES {
        if (only == 0 || only == level)
            && level != skip_a
            && level != skip_b
            && (direction, next_direction) == (current, next)
        {
            flags |= bits as u32;
        }
    }
    flags
}
