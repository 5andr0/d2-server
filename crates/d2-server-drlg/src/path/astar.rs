//! Type 1 and the type 7 fallback use A* with a bounded node pool.
//! Types 0 and 16 use iterative deepening within a box around the rooms.
use super::collision::CollisionMap;
use super::direction::{path_direction, seed_roll, simple_distance, Point};
use super::dynamic::DynamicPath;
use super::tables::{GN_DRLG_LEVEL_SEED, GN_DRLG_MEMORY_MAX, GN_PATH_NODE_MAX, GN_PATH_SEARCH_MAX};
use super::PathArg;

const LOCAL_POOL_NODES: usize = 200;
const ROOM_POOL_NODES: usize = 900;
const MAX_EXTRACT: usize = 0x4e;

fn blocked(map: &CollisionMap, arg: &PathArg, x: u16, y: u16) -> bool {
    map.block_player_type(arg.room, i32::from(x), i32::from(y), arg.pattern, arg.mask)
}

/// Copies extracted waypoints (collected end to start) into the path in start to
/// end order and returns the count, or 0 outside `min..=0x4d`.
fn store_extracted(path: &mut DynamicPath, collected: &[Point], min: usize) -> i32 {
    let n = collected.len();
    if n < min || n > 0x4d {
        return 0;
    }
    for (i, p) in collected.iter().rev().enumerate() {
        path.path_points[i] = *p;
    }
    n as i32
}

#[derive(Clone, Copy, Default)]
struct PoolNode {
    x: u16,
    y: u16,
    f: i16,
    h: i16,
    g: i16,
    parent: Option<usize>,
    children: [Option<usize>; 8],
    hash_next: Option<usize>,
    sorted_next: Option<usize>,
}

struct PoolSearch {
    open: [Option<usize>; 128],
    closed: [Option<usize>; 128],
    sorted_head: Option<usize>,
    nodes: Vec<PoolNode>,
}

fn pool_hash(x: u16, y: u16) -> usize {
    ((GN_PATH_NODE_MAX[usize::from(y & 0x7f)] + GN_PATH_SEARCH_MAX[usize::from(x & 0x7f)]) & 0x7f) as usize
}

impl PoolSearch {
    fn new() -> Self {
        Self {
            open: [None; 128],
            closed: [None; 128],
            sorted_head: None,
            nodes: Vec::with_capacity(LOCAL_POOL_NODES),
        }
    }

    /// Reserve a node unless the pool is full.
    fn alloc(&mut self) -> Option<usize> {
        if self.nodes.len() == LOCAL_POOL_NODES {
            return None;
        }
        self.nodes.push(PoolNode::default());
        Some(self.nodes.len() - 1)
    }

    fn find(&self, head: Option<usize>, x: u16, y: u16) -> Option<usize> {
        let mut node = head;
        while let Some(i) = node {
            if self.nodes[i].x == x && self.nodes[i].y == y {
                return Some(i);
            }
            node = self.nodes[i].hash_next;
        }
        None
    }

    fn find_open(&self, x: u16, y: u16) -> Option<usize> {
        self.find(self.open[pool_hash(x, y)], x, y)
    }

    fn find_closed(&self, x: u16, y: u16) -> Option<usize> {
        self.find(self.closed[pool_hash(x, y)], x, y)
    }

    /// Insert into the open set ahead of other nodes with the same cost.
    fn insert_sorted(&mut self, node: usize) {
        let hash = pool_hash(self.nodes[node].x, self.nodes[node].y);
        self.nodes[node].hash_next = self.open[hash];
        self.open[hash] = Some(node);
        let f = self.nodes[node].f;
        let mut prev = None;
        let mut cur = self.sorted_head;
        while let Some(i) = cur {
            if self.nodes[i].f >= f {
                break;
            }
            prev = Some(i);
            cur = self.nodes[i].sorted_next;
        }
        match prev {
            Some(p) => {
                self.nodes[p].sorted_next = Some(node);
                self.nodes[node].sorted_next = cur;
            }
            None => {
                self.nodes[node].sorted_next = self.sorted_head;
                self.sorted_head = Some(node);
            }
        }
    }

    /// Move the cheapest open node to the closed set.
    fn pop_best(&mut self) -> Option<usize> {
        let node = self.sorted_head?;
        self.sorted_head = self.nodes[node].sorted_next;
        let hash = pool_hash(self.nodes[node].x, self.nodes[node].y);
        let mut prev = None;
        let mut cur = self.open[hash];
        while let Some(i) = cur {
            if i == node {
                break;
            }
            prev = Some(i);
            cur = self.nodes[i].hash_next;
        }
        let next = self.nodes[node].hash_next;
        match prev {
            Some(p) => self.nodes[p].hash_next = next,
            None => self.open[hash] = next,
        }
        self.nodes[node].hash_next = self.closed[hash];
        self.closed[hash] = Some(node);
        Some(node)
    }

    fn link_child(&mut self, parent: usize, child: usize) {
        if let Some(slot) = self.nodes[parent].children.iter_mut().find(|c| c.is_none()) {
            *slot = Some(child);
        }
    }

    /// Propagate a lower cost through the node's descendants.
    fn propagate(&mut self, start: usize) {
        let mut queue = vec![start];
        while let Some(cur) = queue.pop() {
            for k in 0..8 {
                let Some(n) = self.nodes[cur].children[k] else {
                    break;
                };
                let (c, nn) = (self.nodes[cur], self.nodes[n]);
                let step = if c.x == nn.x || c.y == nn.y { 2 } else { 3 };
                let g = c.g.wrapping_add(step);
                if g < nn.g {
                    let node = &mut self.nodes[n];
                    node.parent = Some(cur);
                    node.g = g;
                    node.f = node.h.wrapping_add(g);
                    queue.push(n);
                }
            }
        }
    }

    /// Try a neighbor. Only pool exhaustion returns false.
    fn try_expand(&mut self, x: u16, y: u16, target: Point, parent: usize) -> bool {
        let p = self.nodes[parent];
        let step = if p.x == x || p.y == y { 2 } else { 3 };
        let g = p.g.wrapping_add(step);
        if let Some(existing) = self.find_open(x, y) {
            self.link_child(parent, existing);
            let node = &mut self.nodes[existing];
            if g < node.g {
                node.parent = Some(parent);
                node.g = g;
                node.f = node.h.wrapping_add(g);
            }
            return true;
        }
        if let Some(closed) = self.find_closed(x, y) {
            self.link_child(parent, closed);
            let node = &mut self.nodes[closed];
            if g < node.g {
                node.f = node.h.wrapping_add(g);
                node.parent = Some(parent);
                node.g = g;
                self.propagate(closed);
            }
            return true;
        }
        let Some(new) = self.alloc() else {
            return false;
        };
        let h = simple_distance([x, y], target) as i16;
        self.nodes[new] = PoolNode {
            x,
            y,
            f: h.wrapping_add(g),
            h,
            g,
            parent: Some(parent),
            ..PoolNode::default()
        };
        self.insert_sorted(new);
        self.link_child(parent, new);
        true
    }

    /// Try free diagonals before the four axial neighbors.
    fn expand_all(&mut self, node: usize, target: Point, arg: &PathArg, map: &CollisionMap) -> bool {
        let PoolNode { x, y, .. } = self.nodes[node];
        for (dx, dy) in [(-1i16, -1i16), (-1, 1), (1, -1), (1, 1), (-1, 0), (0, -1), (1, 0), (0, 1)] {
            let nx = x.wrapping_add(dx as u16);
            let ny = y.wrapping_add(dy as u16);
            if !blocked(map, arg, nx, ny) && !self.try_expand(nx, ny, target, node) {
                return false;
            }
        }
        true
    }
}

/// A unit target needs at least one free approach two steps away.
fn check_surrounding_collisions(arg: &PathArg, path: &DynamicPath, map: &CollisionMap) -> bool {
    if path.target_unit.is_none() {
        return true;
    }
    let [x, y] = arg.target.map(i32::from);
    [(-2, -2), (-2, 2), (2, -2), (2, 2), (-2, 0), (0, -2), (2, 0), (0, 2)]
        .iter()
        .any(|(dx, dy)| !map.block_player_type(arg.room, x + dx, y + dy, arg.pattern, arg.mask))
}

/// Search with the bounded local node pool.
pub fn find_path_astar_local_pool(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    if !check_surrounding_collisions(arg, path, map) {
        return 0;
    }
    let target = arg.target;
    let mut search = PoolSearch::new();
    let Some(start) = search.alloc() else {
        return 0;
    };
    let h = simple_distance(arg.start, target) as i16;
    search.nodes[start] = PoolNode {
        x: arg.start[0],
        y: arg.start[1],
        f: h,
        h,
        g: 0,
        ..PoolNode::default()
    };
    search.insert_sorted(start);
    let mut closest: Option<usize> = None;
    let mut best = search.pop_best();
    while let Some(b) = best {
        let bn = search.nodes[b];
        let better = match closest {
            None => true,
            Some(c) => {
                let cn = search.nodes[c];
                bn.h < cn.h || (bn.h == cn.h && i32::from(bn.g) > i32::from(cn.g) + 5)
            }
        };
        if better {
            closest = Some(b);
        }
        if bn.h == 0 || !search.expand_all(b, target, arg, map) {
            break;
        }
        best = search.pop_best();
    }
    let Some(closest) = closest else {
        return 0;
    };
    // Walk back from the closest node, keeping only segment endpoints.
    let mut collected = Vec::new();
    let (mut prev_dx, mut prev_dy) = (-2, -2);
    let mut node = Some(closest);
    while let Some(n) = node {
        if collected.len() >= MAX_EXTRACT {
            break;
        }
        let cur = search.nodes[n];
        if let Some(p) = cur.parent {
            let pn = search.nodes[p];
            let dx = i32::from(cur.x) - i32::from(pn.x);
            let dy = i32::from(cur.y) - i32::from(pn.y);
            if dx != prev_dx || dy != prev_dy {
                collected.push([cur.x, cur.y]);
                prev_dx = dx;
                prev_dy = dy;
            }
        }
        node = cur.parent;
    }
    store_extracted(path, &collected, 1)
}

#[derive(Clone, Copy, Default)]
struct RoomNode {
    f: i16,
    h: i16,
    g: i16,
    flags: i16,
    x: u16,
    y: u16,
    /// Index into the sequence of direction changes for this node.
    seed_ptr: usize,
    dir: i32,
    parent: Option<usize>,
    next: Option<usize>,
}

struct RoomSearch<'a> {
    nodes: Vec<RoomNode>,
    min_x: u16,
    min_y: u16,
    max_x: u16,
    max_y: u16,
    stride: i32,
    off_x: i32,
    off_y: i32,
    grid: Vec<u32>,
    seed: Option<&'a mut [u32; 2]>,
}

fn level_seed(i: usize) -> i32 {
    GN_DRLG_LEVEL_SEED.get(i).copied().unwrap_or(0)
}

impl RoomSearch<'_> {
    fn roll(&mut self) -> Option<i32> {
        self.seed
            .as_deref_mut()
            .map(|s| GN_DRLG_MEMORY_MAX[(seed_roll(s) & 0x1f) as usize])
    }

    /// Turn by the next delta and apply any seeded perturbation.
    fn advance_direction(&mut self, node: usize) {
        let base = level_seed(self.nodes[node].seed_ptr) + self.nodes[node].dir;
        let perturb = self.roll().unwrap_or(0);
        self.nodes[node].dir = (perturb + base) & 7;
    }

    /// Backtrack past exhausted nodes to the next direction to try.
    fn advance_chain(&mut self, mut node: usize) -> Option<usize> {
        if self.nodes[node].flags < 4 {
            self.nodes[node].seed_ptr += 1;
            self.advance_direction(node);
        }
        self.nodes[node].flags += 1;
        while self.nodes[node].flags == 5 {
            if node == 0 {
                return None;
            }
            node = self.nodes[node].parent?;
            self.nodes[node].seed_ptr += 1;
            self.advance_direction(node);
            self.nodes[node].flags += 1;
        }
        Some(node)
    }

    /// Follow the node chain within the current cost limit.
    fn expand(&mut self, max_cost: i32, arg: &PathArg, map: &CollisionMap) -> Option<usize> {
        let target = arg.target;
        let ida = i32::from(arg.ida as u16 as i16);
        let mut cur = 0usize;
        let mut iter = 0;
        loop {
            let c = self.nodes[cur];
            if c.x == target[0] && c.y == target[1] {
                return Some(cur);
            }
            iter += 1;
            if iter > 10000 {
                return None;
            }
            if c.x < self.min_x || c.x > self.max_x || c.y < self.min_y || c.y > self.max_y {
                return Some(cur);
            }
            let d = (c.dir as usize & 7) * 2;
            let ny = c.y.wrapping_add(GN_DRLG_MEMORY_MAX[d + 0x21] as u16);
            let nx = c.x.wrapping_add(GN_DRLG_MEMORY_MAX[d + 0x20] as u16);
            let index = (self.off_y + i32::from(ny)) * self.stride + self.off_x + i32::from(nx);
            let Some(cell) = usize::try_from(index).ok().filter(|&i| i < self.grid.len()) else {
                // Treat cells outside the search grid as already visited.
                cur = self.advance_chain(cur)?;
                continue;
            };
            let mut skip = false;
            if self.grid[cell] == 0 && blocked(map, arg, nx, ny) {
                self.grid[cell] = 1;
                skip = true;
            } else {
                let step = if c.x == nx || c.y == ny { 2 } else { 3 };
                let g = c.g.wrapping_add(step);
                if self.grid[cell] != 0 && self.grid[cell] < i32::from(g) as u32 {
                    skip = true;
                } else {
                    self.grid[cell] = i32::from(g) as u32;
                    let ax = (i32::from(target[0]) - i32::from(nx)).abs();
                    let ay = (i32::from(target[1]) - i32::from(ny)).abs();
                    let h = (ax.min(ay) + ax.max(ay) * 2) as i16;
                    let f = h.wrapping_add(g);
                    if i32::from(f) > max_cost {
                        skip = true;
                    } else {
                        let child = match self.nodes[cur].next {
                            Some(n) => n,
                            None => {
                                if self.nodes.len() == ROOM_POOL_NODES {
                                    return None;
                                }
                                self.nodes.push(RoomNode {
                                    parent: Some(cur),
                                    ..RoomNode::default()
                                });
                                let n = self.nodes.len() - 1;
                                self.nodes[cur].next = Some(n);
                                n
                            }
                        };
                        cur = child;
                        let parent = self.nodes[cur].parent.unwrap_or(0);
                        let parent_dir = self.nodes[parent].dir;
                        let nd = path_direction([nx, ny], target);
                        let row = ((nd - parent_dir) & 7) as usize * 8;
                        let perturb = self.roll();
                        let node = &mut self.nodes[cur];
                        node.h = h;
                        node.g = g;
                        node.f = f;
                        node.flags = 0;
                        node.seed_ptr = row;
                        node.dir = match perturb {
                            Some(p) => (p + parent_dir + level_seed(row)) & 7,
                            None => (parent_dir + level_seed(row)) & 7,
                        };
                        node.x = nx;
                        node.y = ny;
                        if i32::from(h) < ida {
                            return Some(cur);
                        }
                    }
                }
            }
            if skip {
                cur = self.advance_chain(cur)?;
            }
        }
    }
}

/// Run iterative deepening over the subtile box `(x0, y0, width, height)`.
fn find_path_astar_box(
    arg: &PathArg,
    path: &mut DynamicPath,
    map: &CollisionMap,
    seed: Option<&mut [u32; 2]>,
    box_: [i32; 4],
) -> i32 {
    let [x0, y0, w, h] = box_;
    if w.wrapping_mul(h) > 50000 {
        return 0;
    }
    let width = w as u16;
    let height = h as u16;
    let min_x = x0 as u16;
    let min_y = y0 as u16;
    let cells = ((w + 6).max(0) * (h + 6).max(0)) as usize;
    let randomize = arg.path_type == 0x10;
    let mut search = RoomSearch {
        nodes: Vec::with_capacity(ROOM_POOL_NODES),
        min_x,
        min_y,
        max_x: width.wrapping_add(min_x),
        max_y: height.wrapping_add(min_y),
        stride: i32::from(width) + 6,
        off_x: 3 - i32::from(min_x),
        off_y: 3 - i32::from(min_y),
        grid: vec![0; cells],
        seed: if randomize { seed } else { None },
    };
    let target = arg.target;
    let ax = (i32::from(target[0]) - i32::from(arg.start[0])).abs();
    let ay = (i32::from(target[1]) - i32::from(arg.start[1])).abs();
    let initial_h = (ax.min(ay) + ax.max(ay) * 2) as i16;
    let start = RoomNode {
        f: initial_h,
        h: initial_h,
        g: 0,
        flags: -3,
        x: arg.start[0],
        y: arg.start[1],
        seed_ptr: 0,
        dir: path_direction(arg.start, target) & 7,
        parent: None,
        next: None,
    };
    search.nodes.push(start);
    let mut limit = i32::from(initial_h);
    let ida_init = i32::from(arg.ida_init as u8);
    let cost_max = match arg.path_type {
        0 => i32::from(limit.max(ida_init) as i16),
        0x10 => {
            limit = i32::from((initial_h / 2).wrapping_add(initial_h));
            i32::from(limit.max(ida_init) as i16)
        }
        _ => limit,
    };
    let found = loop {
        search.nodes[0] = start;
        let found = search.expand(limit, arg, map);
        limit += 5;
        if found.is_some() || limit >= cost_max {
            break found;
        }
    };
    let Some(found) = found else {
        return 0;
    };
    // Collect segment endpoints in reverse order along the parent chain.
    let mut collected = Vec::new();
    let (mut prev_dx, mut prev_dy) = (-2, -2);
    let mut node = Some(found);
    while let Some(n) = node {
        if collected.len() >= MAX_EXTRACT {
            break;
        }
        let cur = search.nodes[n];
        if let Some(p) = cur.parent {
            let pn = search.nodes[p];
            let dx = i32::from(cur.x) - i32::from(pn.x);
            let dy = i32::from(cur.y) - i32::from(pn.y);
            if dx != prev_dx || dy != prev_dy {
                collected.push([cur.x, cur.y]);
                prev_dx = dx;
                prev_dy = dy;
            }
        }
        node = cur.parent;
    }
    store_extracted(path, &collected, 2)
}

/// For types 0 and 16, merge the current and target rooms into a search box.
/// Pad each unmerged axis by 10 subtiles.
pub fn find_path_astar(
    arg: &mut PathArg,
    path: &mut DynamicPath,
    map: &CollisionMap,
    seed: Option<&mut [u32; 2]>,
) -> i32 {
    arg.ida = arg.ida.wrapping_mul(2);
    let Some(cur) = arg.room.and_then(|r| map.rooms.get(r)) else {
        return 0;
    };
    let snap = [cur.x0, cur.y0, cur.width, cur.height];
    let mut b = snap;
    let mut pad_x = true;
    if let Some(next) = arg.room_next.filter(|&n| Some(n) != arg.room).and_then(|n| map.rooms.get(n)) {
        if next.x0 < snap[0] {
            b[0] = next.x0;
            b[2] = snap[2] - next.x0 + snap[0];
        } else {
            b[0] = snap[0];
            b[2] = next.width - snap[0] + next.x0;
        }
        if next.y0 < snap[1] {
            b[1] = next.y0;
            b[3] = snap[3] - next.y0 + snap[1];
        } else {
            b[1] = snap[1];
            b[3] = next.height - snap[1] + next.y0;
        }
        pad_x = b[2] == snap[2];
    }
    if pad_x {
        b[0] -= 10;
        b[2] += 0x14;
    }
    if b[3] == snap[3] {
        b[1] -= 10;
        b[3] += 0x14;
    }
    find_path_astar_box(arg, path, map, seed, b)
}
