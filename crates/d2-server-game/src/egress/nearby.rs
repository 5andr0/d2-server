//! The optional 0x16 nearby-position bundle.
//!
//! Collect nearby players during a queue flush only when position updates are enabled. The
//! option defaults to off.

use super::{Halt, queue::PacketQueue};

/// Player unit type for proximity filtering.
pub const UNIT_PLAYER: u8 = 0;

/// A unit and its position in an adjacent room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NearUnit {
    pub unit_type: u8,
    pub guid: u32,
    pub x: i32,
    pub y: i32,
}

/// Node 0 serves as both the list head and the nearest entry.
#[derive(Clone, Copy, Debug, Default)]
struct ProximityNode {
    unit: Option<NearUnit>,
    distance: u32,
    next: u32,
}

/// One packed 9-byte position entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibilityEntry {
    pub unit_type: u8,
    pub guid: u32,
    pub x: u16,
    pub y: u16,
}

struct Collector {
    nodes: [ProximityNode; 55],
    count: u32,
    max_dist: u32,
}

impl Collector {
    /// Insert a player in Manhattan distance order, keeping at most `max_slots` entries.
    fn add(&mut self, x: i32, y: i32, unit: NearUnit, max_slots: u32) {
        if unit.unit_type != UNIT_PLAYER {
            return;
        }
        let dist = (x - unit.x).unsigned_abs() + (y - unit.y).unsigned_abs();
        if !(self.count < max_slots || dist < self.max_dist) {
            return;
        }
        let nodes = &mut self.nodes;
        let mut free = nodes[0].next;
        let mut prev = 0u32;
        let mut prev_node = 0usize;
        loop {
            if free == 0 {
                break;
            }
            let slot = nodes[prev_node].next as usize;
            if dist <= nodes[slot].distance {
                break;
            }
            free = nodes[slot].next;
            prev_node = slot;
            prev = slot as u32;
        }
        free = self.count;
        if free == max_slots {
            let mut link_owner = 0usize;
            let mut slot = 0usize;
            free = nodes[nodes[0].next as usize].next;
            while free != 0 {
                slot = nodes[link_owner].next as usize;
                link_owner = slot;
                free = nodes[nodes[link_owner].next as usize].next;
            }
            free = nodes[slot].next;
            if self.count != 0 && dist >= nodes[free as usize].distance {
                return;
            }
            if self.count == 1 {
                self.max_dist = dist;
            } else {
                self.max_dist = nodes[slot].distance;
            }
            nodes[slot].next = 0;
        } else {
            self.count = free + 1;
        }
        let free_index = free as usize;
        if prev == 0 && dist < nodes[0].distance {
            if self.count != 1 {
                nodes[free_index] = nodes[0];
            }
            nodes[0].next = free;
            free = 0;
        } else {
            nodes[free_index].next = nodes[prev as usize].next;
            nodes[prev as usize].next = free;
        }
        nodes[free as usize].distance = dist;
        nodes[free as usize].unit = Some(unit);
        if dist > self.max_dist {
            self.max_dist = dist;
        }
    }

    /// The loop tests the next node's link, so lists with at least two nodes omit the farthest
    /// unit. The player normally guarantees a nonempty list. Return no entries for an empty
    /// list.
    fn populate(&self) -> Vec<VisibilityEntry> {
        let mut out = Vec::new();
        let mut cursor = 0usize;
        loop {
            let Some(unit) = self.nodes[cursor].unit else {
                break;
            };
            out.push(VisibilityEntry {
                unit_type: unit.unit_type,
                guid: unit.guid,
                x: unit.x as u16,
                y: unit.y as u16,
            });
            cursor = self.nodes[cursor].next as usize;
            if self.nodes[cursor].next == 0 {
                break;
            }
        }
        out
    }
}

/// Collect units in adjacent-room order, then in each room's list order.
pub fn collect(
    player: (i32, i32),
    adjacent_units: &[NearUnit],
    limit: u32,
) -> Vec<VisibilityEntry> {
    let mut collector = Collector {
        nodes: [ProximityNode::default(); 55],
        count: 0,
        max_dist: 0,
    };
    for &unit in adjacent_units {
        collector.add(player.0, player.1, unit, limit);
    }
    collector.populate()
}

/// Require a dispatch head and a ticker of at least 10. The count limit is `(499 - head size) /
/// 9`. Halt if it exceeds 0x37.
pub fn send_nearby_unit_positions(
    queue: &mut PacketQueue,
    room_ticker: i32,
    player: Option<(i32, i32)>,
    adjacent_units: &[NearUnit],
) -> Result<(), Halt> {
    let Some(head_size) = queue.head_size() else {
        return Ok(());
    };
    let Some(player) = player else { return Ok(()) };
    if room_ticker < 10 {
        return Ok(());
    }
    let limit = (499 - head_size as i32) / 9;
    if limit <= 0 {
        return Ok(());
    }
    if limit > 0x37 {
        return Err(Halt("GameSendNearbyUnitPositions limit > 0x37"));
    }
    let entries = collect(player, adjacent_units, limit as u32);
    write_nearby_packet(queue, &entries);
    Ok(())
}

/// Append `16 size:u16 count:u8` and 9-byte entries to the dispatch head. Increase its size by
/// `9n + 13`, nine bytes more than the bytes written.
pub fn write_nearby_packet(queue: &mut PacketQueue, entries: &[VisibilityEntry]) {
    if entries.is_empty() {
        return;
    }
    let count = entries.len();
    let size = (count as u16).wrapping_mul(9).wrapping_add(0xD);
    let mut bytes = vec![0x16];
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.push(count as u8);
    for entry in entries {
        bytes.push(entry.unit_type);
        bytes.extend_from_slice(&entry.guid.to_le_bytes());
        bytes.extend_from_slice(&entry.x.to_le_bytes());
        bytes.extend_from_slice(&entry.y.to_le_bytes());
    }
    queue.write_into_head(&bytes, usize::from(size));
}
