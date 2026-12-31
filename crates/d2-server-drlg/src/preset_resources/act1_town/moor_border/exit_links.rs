//! Link Blood Moor exits to river crossings or a shared fallback target. Each successful bounded
//! search marks the path cells with 0x80 and produces jittered world vertices.

use super::{PrimaryBorder, unsupported};
use std::io;

const MAX_EXITS: usize = 6;
const PATH_POOL: usize = 900;
const PATH_FLAG: u32 = 0x80;
const PRESET_ANCHOR: u32 = 0x200;
const TOWN_LEVEL: i32 = 1;
const MONASTERY_GATE_LEVEL: i32 = 0x1a;

/// World coordinates and exit type (4 means no exit).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ExitPoint {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) kind: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExitPath {
    /// Grid cells from the target to the exit, or None when the bounded search failed.
    pub(crate) cells: Option<Vec<[i32; 2]>>,
    /// Jittered world vertices, target side first.
    pub(crate) vertices: Vec<[i32; 2]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExitLinks {
    /// Exit positions before and after snapping.
    pub(crate) exits: Vec<ExitPoint>,
    pub(crate) snapped_exits: Vec<ExitPoint>,
    /// Target positions before and after snapping.
    pub(crate) targets: Vec<ExitPoint>,
    pub(crate) snapped_targets: Vec<ExitPoint>,
    pub(crate) left_exit: [i32; 2],
    pub(crate) paths: Vec<ExitPath>,
}

impl PrimaryBorder {
    pub(crate) fn exit_links(&self) -> Option<&ExitLinks> {
        self.exit_links.as_ref()
    }

    pub fn link_outdoor_room_exits(&mut self) -> io::Result<&ExitLinks> {
        if self.exit_links.is_none() {
            if self.border_border.is_none() && !self.general {
                return Err(unsupported(
                    "exit linking requires the committed BorderBorder pass",
                ));
            }
            // Only Act I levels 2 through 7 link exits.
            if !(2..=7).contains(&self.placement.level) {
                self.exit_links = Some(ExitLinks {
                    exits: Vec::new(),
                    snapped_exits: Vec::new(),
                    targets: Vec::new(),
                    snapped_targets: Vec::new(),
                    left_exit: [0, 0],
                    paths: Vec::new(),
                });
                return Ok(self.exit_links.as_ref().expect("exit links committed"));
            }
            let exits = self.build_exit_points()?;
            let snapped_exits: Vec<_> = exits.iter().map(|&e| self.snap(e)).collect();
            let (targets, left_exit) = self.exit_targets(&exits)?;
            let snapped_targets: Vec<_> = targets.iter().map(|&e| self.snap(e)).collect();
            let mut paths = Vec::with_capacity(exits.len());
            for i in 0..exits.len() {
                let cells = self.find_path(snapped_exits[i], snapped_targets[i])?;
                let mut vertices = Vec::new();
                if let Some(cells) = &cells {
                    for &[x, y] in cells {
                        if let Some(cell) = self.checked_index(x, y) {
                            self.outdoor[cell] |= PATH_FLAG;
                        }
                    }
                    vertices = self.jitter(
                        cells,
                        [exits[i], snapped_exits[i], snapped_targets[i], targets[i]],
                    );
                }
                paths.push(ExitPath { cells, vertices });
            }
            self.exit_links = Some(ExitLinks {
                exits,
                snapped_exits,
                targets,
                snapped_targets,
                left_exit,
                paths,
            });
        }
        Ok(self.exit_links.as_ref().expect("exit links committed"))
    }

    fn origin(&self) -> [i32; 2] {
        self.placement.moor.origin
    }

    fn grid_size(&self) -> [i32; 2] {
        self.dimensions.map(|v| v as i32)
    }

    fn checked_index(&self, x: i32, y: i32) -> Option<usize> {
        let [w, h] = self.grid_size();
        ((0..w).contains(&x) && (0..h).contains(&y)).then(|| self.index(x as u32, y as u32))
    }

    fn build_exit_points(&self) -> io::Result<Vec<ExitPoint>> {
        let mut exits = Vec::new();
        // Orths to the town and to the Monastery Gate contribute an orth exit, in orth order.
        for orth in &self.placement.orths {
            let [tx, ty] = orth.rect.origin;
            if orth.level == TOWN_LEVEL {
                let [dx, dy] = match orth.direction {
                    0 => [0x3b, 0x13],
                    1 => [0x1d, 0x23],
                    2 => [4, 0x16],
                    3 => [0x1d, 3],
                    _ => return Err(unsupported("unqualified Blood Moor orth direction")),
                };
                exits.push(ExitPoint {
                    x: tx + dx,
                    y: ty + dy,
                    kind: orth.direction,
                });
            } else if orth.level == MONASTERY_GATE_LEVEL {
                exits.push(ExitPoint {
                    x: tx + 27,
                    y: ty + 13,
                    kind: 1,
                });
            }
        }
        let [w, h] = self.grid_size();
        let [ox, oy] = self.origin();
        for gx in 0..w {
            for gy in 0..h {
                let cell = self.index(gx as u32, gy as u32);
                let preset = self.preset[cell];
                let slot = (self.outdoor[cell] >> 16) & 0xf;
                let kind = match preset {
                    4 if slot == 3 => 3,
                    5 if slot == 3 => 0,
                    0x19 => 0,
                    6 if slot == 3 => 1,
                    0x18 => 1,
                    7 if slot == 3 => 2,
                    0x33 | 0x34 => u8::from(slot != 0),
                    0x1c if slot == 1 && gx == w - 2 => 2,
                    _ => 4,
                };
                if kind != 4 {
                    exits.push(ExitPoint {
                        x: ox + 3 + gx * 8,
                        y: oy + 3 + gy * 8,
                        kind,
                    });
                }
            }
        }
        if exits.len() > MAX_EXITS {
            return Err(unsupported("Blood Moor exceeds the six-exit array"));
        }
        Ok(exits)
    }

    /// Snap to the grid by truncating the relative coordinates.
    fn snap(&self, e: ExitPoint) -> ExitPoint {
        let [ox, oy] = self.origin();
        let (mut x, mut y) = (e.x - ox, e.y - oy);
        match e.kind {
            0 => x = x / 8 * 8 + 0xb,
            1 => y = y / 8 * 8 + 0xb,
            2 => x = x / 8 * 8 - 5,
            3 => y = y / 8 * 8 - 5,
            _ => {}
        }
        ExitPoint {
            x: x + ox,
            y: y + oy,
            kind: e.kind,
        }
    }

    /// With flag 0x10, look for crossing 0x1c in file slot 1 of the middle column. Otherwise, or if
    /// no crossing exists, spiral from the average exit position (grid center for a single exit).
    /// All exits share the first empty cell.
    fn exit_targets(&self, exits: &[ExitPoint]) -> io::Result<(Vec<ExitPoint>, [i32; 2])> {
        let [w, h] = self.grid_size();
        let [ox, oy] = self.origin();
        let mut found = None;
        if self.wilderness_flags & 0x10 != 0 {
            let column = w / 2 - 1;
            // The grid width bounds the row scan.
            for row in 1..w - 1 {
                if row >= h {
                    return Err(unsupported(
                        "Blood Moor left exit scan passes the grid height",
                    ));
                }
                let cell = self.index(column as u32, row as u32);
                if self.preset[cell] == 0x1c && (self.outdoor[cell] >> 16) & 0xf == 1 {
                    found = Some([column, row]);
                    break;
                }
            }
        }
        let Some(left) = found else {
            return Ok((self.spiral_targets(exits), [-1, -1]));
        };
        let x = ox + 3 + left[0] * 8;
        let y = oy + 3 + left[1] * 8;
        let targets = exits
            .iter()
            .map(|e| {
                if e.x > x {
                    ExitPoint {
                        x: x + 8,
                        y,
                        kind: 0,
                    }
                } else {
                    ExitPoint { x, y, kind: 2 }
                }
            })
            .collect();
        Ok((targets, left))
    }

    /// If the spiral finds no empty cell, keep its last probe at radius 7 and offset (1, 0).
    fn spiral_targets(&self, exits: &[ExitPoint]) -> Vec<ExitPoint> {
        const SPIRAL_X: [i32; 4] = [-1, 0, 0, 1];
        const SPIRAL_Y: [i32; 4] = [0, 1, -1, 0];
        let [w, h] = self.grid_size();
        let [ox, oy] = self.origin();
        let Some(_) = exits.first() else {
            return Vec::new();
        };
        let [cx, cy] = if exits.len() == 1 {
            [w / 2, h / 2]
        } else {
            let n = exits.len() as i32 * 8;
            let sx: i32 = exits.iter().map(|e| e.x - ox).sum();
            let sy: i32 = exits.iter().map(|e| e.y - oy).sum();
            [sx / n, sy / n]
        };
        let (mut x, mut y) = (-1, -1);
        'rings: for radius in 0..8 {
            for k in 0..4 {
                x = SPIRAL_X[k] * radius + cx;
                y = SPIRAL_Y[k] * radius + cy;
                if let Some(cell) = self.checked_index(x, y)
                    && self.outdoor[cell] & 0x1b81 == 0
                {
                    break 'rings;
                }
            }
        }
        let target = ExitPoint { x: ox + 3 + x * 8, y: oy + 3 + y * 8, kind: 4 };
        vec![target; exits.len()]
    }

    /// Search for a route between the snapped endpoints within the node budget.
    fn find_path(&self, start: ExitPoint, target: ExitPoint) -> io::Result<Option<Vec<[i32; 2]>>> {
        let [ox, oy] = self.origin();
        let s = [(start.x - ox) / 8, (start.y - oy) / 8];
        let t = [(target.x - ox) / 8, (target.y - oy) / 8];
        if (s[0] - t[0]).abs() + (s[1] - t[1]).abs() < 2 {
            return Ok(Some(vec![s, t]));
        }
        let first = path_direction(s, t);
        let h0 = weighted_distance(s, t);
        let mut max_f = h0 / 2 + h0;
        let limit = max_f + 0x23;
        let mut search = PathSearch {
            border: self,
            nodes: Vec::with_capacity(PATH_POOL),
            target: t,
        };
        loop {
            search.nodes.clear();
            search.nodes.push(PathNode {
                g: 0,
                x: s[0],
                y: s[1],
                step: -1,
                delta: 0,
                direction: ((first / 2) & 3) as u8,
                parent: None,
                child: None,
            });
            let found = search.run(max_f);
            max_f += 5;
            if search.nodes.len() >= PATH_POOL {
                return Ok(None);
            }
            if let Some(mut node) = found {
                let mut cells = Vec::new();
                loop {
                    let n = &search.nodes[node];
                    cells.push([n.x, n.y]);
                    match n.parent {
                        Some(parent) => node = parent,
                        None => break,
                    }
                }
                return Ok(Some(cells));
            }
            if max_f >= limit {
                return Ok(None);
            }
        }
    }

    /// Jitter the path between the four points in exit, snapped exit, snapped target and target
    /// order.
    fn jitter(&mut self, cells: &[[i32; 2]], points: [ExitPoint; 4]) -> Vec<[i32; 2]> {
        const DX: [i32; 4] = [1, 0, -1, 0];
        const DY: [i32; 4] = [0, 1, 0, -1];
        let [exit, snapped_exit, snapped_target, target] = points;
        let mut direction = (self.level_seed.draw() & 3) as usize;
        let mut vertices = Vec::with_capacity(cells.len() + 2);
        if target.kind != 4 {
            vertices.push([target.x, target.y]);
        }
        vertices.push([snapped_target.x, snapped_target.y]);
        let [ox, oy] = self.origin();
        let rest = &cells[1..];
        for (i, &[x, y]) in rest.iter().enumerate() {
            if i + 1 == rest.len() {
                vertices.push([snapped_exit.x, snapped_exit.y]);
                vertices.push([exit.x, exit.y]);
                break;
            }
            let jx = ((self.level_seed.draw() & 1) as i32 + 2) * DX[direction];
            let jy = ((self.level_seed.draw() & 1) as i32 + 2) * DY[direction];
            direction = (direction + 1) % 4;
            vertices.push([ox + x * 8 + jx + 3, oy + y * 8 + jy + 3]);
        }
        vertices
    }
}

// Four rows of turn deltas followed by Y and X steps.
const DELTA: [u8; 24] = [
    0, 1, 2, 3, 0, 1, 1, 1, 3, 2, 1, 2, 0, 3, 2, 1, 0, 1, 0, 0xff, 1, 0, 0xff, 0,
];

// Three entries per direction index.
const PATH_DIRECTION: [i32; 76] = [
    5, 4, 6, 4, 5, 6, 4, 3, 5, 4, 3, 2, 3, 4, 2, 6, 5, 4, 5, 4, 6, 4, 3, 5, 3, 4, 2, 2, 3, 4, 6, 7,
    5, 6, 7, 5, 6, 7, 5, 2, 1, 3, 2, 1, 3, 6, 7, 0, 7, 0, 6, 0, 1, 7, 1, 0, 2, 2, 1, 0, 7, 0, 6, 0,
    7, 6, 0, 1, 7, 0, 1, 2, 1, 0, 2, 0,
];

/// A positive minor delta contributes only its low bit.
fn direction_index([x1, y1]: [i32; 2], [x2, y2]: [i32; 2]) -> usize {
    let (mut dx, mut dy) = (x2 - x1, y2 - y1);
    let (ax, ay) = (dx.abs(), dy.abs());
    let mut clamp_x = true;
    if ax >= ay * 2 {
        dy = if dy < 0 { -1 } else { dy & 1 };
    } else if ay >= ax * 2 {
        if dx < 0 {
            dx = -1;
            clamp_x = false;
        } else {
            dx &= 1;
        }
    }
    if clamp_x {
        dx = dx.clamp(-2, 2);
    }
    dy = dy.clamp(-2, 2);
    (dx * 5 + 0xc + dy) as usize
}

fn path_direction(from: [i32; 2], to: [i32; 2]) -> i32 {
    PATH_DIRECTION[direction_index(from, to) * 3]
}

fn weighted_distance(a: [i32; 2], b: [i32; 2]) -> i32 {
    let dx = (a[0] - b[0]).abs();
    let dy = (a[1] - b[1]).abs();
    dx.min(dy) + dx.max(dy) * 2
}

struct PathNode {
    g: i32,
    x: i32,
    y: i32,
    step: i32,
    delta: usize,
    direction: u8,
    parent: Option<usize>,
    child: Option<usize>,
}

struct PathSearch<'a> {
    border: &'a PrimaryBorder,
    /// The 900-node pool. Each slot's only child is the next slot, as a stack.
    nodes: Vec<PathNode>,
    target: [i32; 2],
}

impl PathSearch<'_> {
    fn run(&mut self, max_f: i32) -> Option<usize> {
        let mut node = 0;
        loop {
            let n = &self.nodes[node];
            if [n.x, n.y] == self.target {
                return Some(node);
            }
            let d = usize::from(n.direction);
            let next = [
                n.x + i32::from(DELTA[d + 0x14] as i8),
                n.y + i32::from(DELTA[d + 0x10] as i8),
            ];
            if self.valid(next, node) {
                let n = &self.nodes[node];
                let g = n.g + if n.x == next[0] || n.y == next[1] { 2 } else { 3 };
                let h = weighted_distance(next, self.target);
                if h + g <= max_f {
                    let child = match self.nodes[node].child {
                        Some(child) => child,
                        None => {
                            if self.nodes.len() == PATH_POOL {
                                return None;
                            }
                            let child = self.nodes.len();
                            self.nodes.push(PathNode {
                                g: 0,
                                x: 0,
                                y: 0,
                                step: 0,
                                delta: 0,
                                direction: 0,
                                parent: Some(node),
                                child: None,
                            });
                            self.nodes[node].child = Some(child);
                            child
                        }
                    };
                    let parent_direction = self.nodes[node].direction;
                    let half = (path_direction(next, self.target) / 2) as u8;
                    let row = usize::from(parent_direction.wrapping_sub(half) & 3) * 4;
                    let c = &mut self.nodes[child];
                    c.g = g;
                    c.step = 0;
                    c.delta = row;
                    c.direction = DELTA[row].wrapping_add(half) & 3;
                    [c.x, c.y] = next;
                    node = child;
                    continue;
                }
            }
            node = self.advance(node)?;
        }
    }

    /// Accept the target immediately. Other steps must stay inside the grid and avoid preset
    /// anchors and ancestors.
    fn valid(&self, [x, y]: [i32; 2], from: usize) -> bool {
        if [x, y] == self.target {
            return true;
        }
        let Some(cell) = self.border.checked_index(x, y) else {
            return false;
        };
        if self.border.outdoor[cell] & PRESET_ANCHOR != 0 {
            return false;
        }
        let mut p = Some(from);
        while let Some(i) = p {
            let n = &self.nodes[i];
            if [n.x, n.y] == [x, y] {
                return false;
            }
            p = n.parent;
        }
        true
    }

    /// Try the next turn, backing up past nodes that have exhausted their three choices.
    fn advance(&mut self, mut node: usize) -> Option<usize> {
        let turn = |n: &mut PathNode| {
            n.delta += 1;
            n.direction = DELTA[n.delta].wrapping_add(n.direction) & 3;
        };
        let n = &mut self.nodes[node];
        if n.step < 4 {
            turn(n);
        }
        n.step += 1;
        if n.step != 3 {
            return Some(node);
        }
        while node != 0 {
            node = self.nodes[node].parent.expect("non-head path node has a parent");
            let n = &mut self.nodes[node];
            turn(n);
            n.step += 1;
            if n.step != 3 {
                return Some(node);
            }
        }
        None
    }
}

#[cfg(test)]
pub(super) fn direction_index_for_test(from: [i32; 2], to: [i32; 2]) -> usize {
    direction_index(from, to)
}
