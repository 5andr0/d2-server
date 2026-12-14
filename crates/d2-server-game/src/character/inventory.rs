use std::{cmp::Ordering, ops::Range};

use d2_items::{item_codec::{ F_COMPACT, F_IDENTIFIED, F_JUSTSAVED, Item, MODE_BELT, MODE_EQUIP, MODE_STORED, }};
use d2_save::{item_save::{ ItemInventoryFootprint, ItemSaveTables, SavedCompactPlacement, SavedCompactRootEdit, SavedItemRecord, SavedPlayerItems, StoredCompactItem, }};
use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, merchant_trade::ITEM_MODE_CURSOR};
use d2_items::{items::{ BodyLoc, CompactCursorPage, CompactItemPlacement, ItemAction, ItemCode, encode_compact_item_bits, }};

use super::{
    PLAYER_UNIT_TYPE,
    loot::{
        SCALAR_BAG_GRID, SavedItemIds, bag_destination_clear, bag_destination_fits, bag_rectangle,
    },
    persistence::InventorySnapshotAppend,
    v96_storage::{BACKPACK_TRANSIENT_FLAGS, place_backpack},
};

const FIRST_INVENTORY_PAGE: u32 = 1;
const COMPACT_GRID_RECORD_BYTES: usize = 14;
const PREPARED_EQUIPPED_ORDINAL: u16 = 1;

fn is_plain_compact_record(record: &SavedItemRecord, ignored_flags: u32) -> bool {
    let item = &record.item;
    // Serialization sets JUSTSAVED on both wire and disk.
    record.parent.is_none()
        && record.bytes.len() == COMPACT_GRID_RECORD_BYTES
        && (item.flags & !ignored_flags) == (F_COMPACT | F_IDENTIFIED)
        && item.ground.is_none()
        && item.ear.is_none()
        && item.gold.is_none()
        && item.quest_diff.is_none()
        && item.name.is_none()
        && item.realm.is_none()
        && item.ext.is_none()
        && item.socketed.is_empty()
}

/// Restore a belt item at saved X without auto-placement. Ignore Y. Allocate its GUID before
/// checking that the base is beltable, fits one cell and has an empty slot in `0..=15`. A failed
/// placement still spends the GUID.
///
/// Send successful placements as 0x9C action 0x0E. Belt roots stay outside bag movement and save
/// plans, preserving their original records.
fn belt_packet(
    item: &Item,
    tables: &ItemSaveTables,
    occupied: &mut [bool; 16],
    allocate: &mut impl FnMut() -> u32,
) -> Option<ServerMessage> {
    // An unresolved base never reaches the constructor.
    tables.item_component(item.code)?;
    let format = u16::try_from(item.format).ok()?;
    let item_id = allocate();
    let component = tables.compact_belt_component(item.code)?;
    let cell = u8::try_from(item.x).ok().filter(|&cell| cell <= 0x0f)?;
    let slot = &mut occupied[usize::from(cell)];
    if *slot {
        return None;
    }
    let bits =
        encode_compact_item_bits(ItemCode(item.code), format, CompactItemPlacement::Belt { cell })
            .ok()?;
    *slot = true;
    Some(ServerMessage::ItemWorld(s2c::ItemWorld {
        action: ItemAction::PutInBelt.raw(),
        component,
        item_id,
        bits,
    }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactLocation {
    Bag { x: u8, y: u8 },
    Cursor { x: u8, y: u8 },
}

impl CompactLocation {
    fn wire_placement(self) -> CompactItemPlacement {
        match self {
            Self::Bag { x, y } => CompactItemPlacement::Inventory { x, y },
            Self::Cursor { x, y } => CompactItemPlacement::Cursor {
                x,
                y,
                page: CompactCursorPage::None,
            },
        }
    }

    fn saved_placement(self) -> SavedCompactPlacement {
        match self {
            Self::Bag { x, y } => SavedCompactPlacement::Bag { x, y },
            Self::Cursor { x, y } => SavedCompactPlacement::Cursor { x, y },
        }
    }

    fn bag_position(self) -> Option<[u32; 2]> {
        match self {
            Self::Bag { x, y } => Some([u32::from(x), u32::from(y)]),
            Self::Cursor { .. } => None,
        }
    }
}

enum RootSource {
    Saved {
        record_index: usize,
        source_range: Range<usize>,
    },
    Acquired(StoredCompactItem),
}

struct OwnedRoot {
    source: RootSource,
    item_id: u32,
    code: ItemCode,
    format: u16,
    component: u8,
    footprint: ItemInventoryFootprint,
    original: CompactLocation,
    current: CompactLocation,
}

pub(super) struct EquippedRoot {
    carried_ordinal: u16,
    pub(super) record_index: usize,
    pub(super) source_range: Range<usize>,
    pub(super) item_id: u32,
}

/// The projected roots of one attached owner. Save records remain immutable source locators.
pub(super) struct OwnerInventory {
    roots: Vec<OwnedRoot>,
    // The prepared equipment identity is outside the bag/cursor movement and save plans.
    equipped_root: Option<EquippedRoot>,
    opaque_cursor: bool,
}

impl OwnedRoot {
    fn can_relocate(&self, tables: &ItemSaveTables) -> bool {
        // An explicitly authored component suffices for pickup. A transfer
        // needs a component the next admission can replay.
        !matches!(&self.source, RootSource::Acquired(_))
            || tables.item_component(self.code.0).is_some()
    }

    fn world_packet(&self, action: ItemAction, location: CompactLocation) -> Option<ServerMessage> {
        let bits =
            encode_compact_item_bits(self.code, self.format, location.wire_placement()).ok()?;
        Some(ServerMessage::ItemWorld(s2c::ItemWorld {
            action: action.raw(),
            component: self.component,
            item_id: self.item_id,
            bits,
        }))
    }
}

struct InventoryRootMove {
    root: usize,
    placement: CompactLocation,
    message: ServerMessage,
}

pub(super) struct InventoryMove {
    first: InventoryRootMove,
    second: Option<InventoryRootMove>,
}

impl InventoryMove {
    fn edits(&self) -> impl Iterator<Item = &InventoryRootMove> {
        std::iter::once(&self.first).chain(self.second.as_ref())
    }

    pub(super) fn is_exchange(&self) -> bool {
        self.second.is_some()
    }

    pub(super) fn messages(&self) -> impl Iterator<Item = &ServerMessage> {
        self.edits().map(|edit| &edit.message)
    }
}

pub(super) struct InventorySavePlan {
    pub(super) changes: Vec<InventoryRootChange>,
    pub(super) append: Option<InventorySnapshotAppend>,
}

pub(super) struct InventoryRootChange {
    record_index: usize,
    source_range: Range<usize>,
    placement: CompactLocation,
}

impl InventoryRootChange {
    pub(super) fn saved_edit<'a>(&self, baseline: &'a [u8]) -> SavedCompactRootEdit<'a> {
        SavedCompactRootEdit {
            record_index: self.record_index,
            source_range: self.source_range.clone(),
            source_record: &baseline[self.source_range.clone()],
            placement: self.placement.saved_placement(),
        }
    }
}

impl OwnerInventory {
    /// Track a live acquisition while the admitted save's roots remain unprojected.
    pub(super) fn with_unprojected_roots(saved: &SavedPlayerItems) -> Self {
        Self {
            roots: Vec::new(),
            equipped_root: None,
            opaque_cursor: Self::has_saved_cursor(saved),
        }
    }

    pub(super) fn prepare_equipped_root(
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        ids: &mut SavedItemIds,
        owner_id: u32,
    ) -> Option<(Self, ServerMessage)> {
        let [record] = saved.records.as_slice() else {
            return None;
        };
        let item = &record.item;
        if !is_plain_compact_record(record, F_JUSTSAVED)
            || item.mode != MODE_EQUIP
            || item.body_loc != u32::from(BodyLoc::Head.raw())
            || (item.x, item.y, item.page) != (0, 0, 0)
        {
            return None;
        }
        let component = tables.compact_head_component(item.code)?;
        let format = u16::try_from(item.format).ok()?;
        let bits = encode_compact_item_bits(
            ItemCode(item.code),
            format,
            CompactItemPlacement::EquippedHead,
        )
        .ok()?;
        let inventory = Self {
            roots: Vec::new(),
            equipped_root: Some(EquippedRoot {
                carried_ordinal: PREPARED_EQUIPPED_ORDINAL,
                record_index: 0,
                source_range: record.bytes.clone(),
                item_id: ids.allocate(|_| false),
            }),
            opaque_cursor: false,
        };
        let root = inventory.equipped_root(saved, PREPARED_EQUIPPED_ORDINAL)?;
        let packet = ServerMessage::ItemOwned(s2c::ItemOwned {
            action: ItemAction::Equip.raw(),
            component,
            item_id: root.item_id,
            owner_type: PLAYER_UNIT_TYPE,
            owner_id,
            bits,
        });
        Some((inventory, packet))
    }

    pub(super) fn equipped_root(
        &self,
        saved: &SavedPlayerItems,
        carried_ordinal: u16,
    ) -> Option<&EquippedRoot> {
        let root = self.equipped_root.as_ref()?;
        let record = saved.records.get(root.record_index)?;
        (root.carried_ordinal == carried_ordinal && root.source_range == record.bytes)
            .then_some(root)
    }

    fn has_saved_cursor(saved: &SavedPlayerItems) -> bool {
        saved.records.iter().any(|record| {
            record.parent.is_none() && record.item.mode == u32::from(ITEM_MODE_CURSOR)
        })
    }

    pub(super) fn prepare(
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        ids: &mut SavedItemIds,
        reserved_loot: Option<u32>,
    ) -> (Self, Vec<ServerMessage>) {
        let mut saved_cursors = saved.records.iter().enumerate().filter(|(_, record)| {
            record.parent.is_none() && record.item.mode == u32::from(ITEM_MODE_CURSOR)
        });
        let saved_cursor = saved_cursors.next().map(|(index, _)| index);
        let unique_cursor = saved_cursor.filter(|_| saved_cursors.next().is_none());
        let (mut inventory, packets) = Self::prepare_roots(
            saved.records.iter().enumerate(),
            tables,
            F_JUSTSAVED,
            true,
            |index, item, [x, y], footprint| {
                if item.mode == MODE_STORED
                    && item.page == FIRST_INVENTORY_PAGE
                    && bag_destination_fits([x, y], footprint, SCALAR_BAG_GRID)
                {
                    Some(CompactLocation::Bag { x, y })
                } else if unique_cursor == Some(index) && item.page == 0 {
                    Some(CompactLocation::Cursor { x, y })
                } else {
                    None
                }
            },
            || ids.allocate(|item_id| Some(item_id) == reserved_loot),
        );
        inventory.opaque_cursor = saved_cursor.is_some() && !inventory.has_cursor();
        (inventory, packets)
    }

    pub(super) fn prepare_backpack(
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        grid: [u8; 2],
        ids: &mut SavedItemIds,
        other: Option<&Self>,
        reserved_item: Option<u32>,
    ) -> Option<(Self, Vec<ServerMessage>)> {
        let placed = place_backpack(&saved.records, tables, grid)?;
        // Placement consumes the transient save flags before the owner update.
        // Keep the original record and index for the admitted owner.
        let (mut inventory, packets) = Self::prepare_roots(
            placed,
            tables,
            BACKPACK_TRANSIENT_FLAGS | F_JUSTSAVED,
            false,
            |_, _, [x, y], _| Some(CompactLocation::Bag { x, y }),
            || {
                ids.allocate(|item_id| {
                    Some(item_id) == reserved_item
                        || other.is_some_and(|owner| {
                            owner.roots.iter().any(|root| root.item_id == item_id)
                        })
                })
            },
        );
        // A cursor root remains occupied even though this replay emits bag roots only.
        inventory.opaque_cursor = Self::has_saved_cursor(saved);
        Some((inventory, packets))
    }

    fn prepare_roots<'a>(
        records: impl IntoIterator<Item = (usize, &'a SavedItemRecord)>,
        tables: &ItemSaveTables,
        ignored_flags: u32,
        restore_belt: bool,
        locate: impl Fn(usize, &Item, [u8; 2], ItemInventoryFootprint) -> Option<CompactLocation>,
        mut allocate: impl FnMut() -> u32,
    ) -> (Self, Vec<ServerMessage>) {
        let mut belt_cells = [false; 16];
        let mut inventory = Self {
            roots: Vec::new(),
            equipped_root: None,
            opaque_cursor: false,
        };
        let mut packets = Vec::new();
        for (index, record) in records {
            let item = &record.item;
            if !is_plain_compact_record(record, ignored_flags) || item.body_loc != 0 {
                continue;
            }
            if restore_belt && item.mode == MODE_BELT {
                if let Some(packet) = belt_packet(item, tables, &mut belt_cells, &mut allocate) {
                    packets.push(packet);
                }
                continue;
            }
            let (Ok(format), Ok(x), Ok(y)) = (
                u16::try_from(item.format),
                u8::try_from(item.x),
                u8::try_from(item.y),
            ) else {
                continue;
            };
            let Some(footprint) = tables.compact_pickup_footprint(item.code) else {
                continue;
            };
            let Some(component) = tables.item_component(item.code) else {
                continue;
            };
            let Some(original) = locate(index, item, [x, y], footprint) else {
                continue;
            };
            let action = match original {
                CompactLocation::Bag { .. } => ItemAction::PutInContainer,
                CompactLocation::Cursor { .. } => ItemAction::ToCursor,
            };
            let code = ItemCode(item.code);
            let Ok(bits) = encode_compact_item_bits(code, format, original.wire_placement()) else {
                continue;
            };
            let item_id = allocate();
            packets.push(ServerMessage::ItemWorld(s2c::ItemWorld {
                action: action.raw(),
                component,
                item_id,
                bits,
            }));
            inventory.roots.push(OwnedRoot {
                source: RootSource::Saved {
                    record_index: index,
                    source_range: record.bytes.clone(),
                },
                item_id,
                code,
                format,
                component,
                footprint,
                original,
                current: original,
            });
        }
        (inventory, packets)
    }

    pub(super) fn attach_pickup(
        &mut self,
        append: InventorySnapshotAppend,
        packet: &s2c::ItemWorld,
        footprint: ItemInventoryFootprint,
    ) {
        debug_assert!(self.acquired().is_none());
        debug_assert!(!self.roots.iter().any(|root| root.item_id == packet.item_id));
        let InventorySnapshotAppend { item, placement } = append;
        let original = match placement {
            SavedCompactPlacement::Bag { x, y } => CompactLocation::Bag { x, y },
            SavedCompactPlacement::Cursor { x, y } => CompactLocation::Cursor { x, y },
        };
        self.roots.push(OwnedRoot {
            source: RootSource::Acquired(item),
            item_id: packet.item_id,
            code: ItemCode(item.code),
            format: item.format,
            component: packet.component,
            footprint,
            original,
            current: original,
        });
    }

    fn acquired(&self) -> Option<&OwnedRoot> {
        self.roots
            .last()
            .filter(|root| matches!(&root.source, RootSource::Acquired(_)))
    }

    /// Detach the single authored acquisition only after the caller reserves its output.
    pub(super) fn detach_acquired_cursor(
        &mut self,
        item_id: u32,
        output_available: impl FnOnce() -> bool,
    ) -> bool {
        if !self.acquired().is_some_and(|root| {
            root.item_id == item_id && matches!(root.current, CompactLocation::Cursor { .. })
        }) || !output_available()
        {
            return false;
        }
        self.roots.pop();
        true
    }

    pub(super) fn has_cursor(&self) -> bool {
        self.opaque_cursor
            || self
                .roots
                .iter()
                .any(|root| matches!(root.current, CompactLocation::Cursor { .. }))
    }

    pub(super) fn authored_pickup_fits_grid(
        &self,
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        destination: [u8; 2],
        footprint: ItemInventoryFootprint,
        grid: [u8; 2],
    ) -> bool {
        self.bag_has_space_excluding(saved, tables, destination, footprint, grid, None)
    }

    pub(super) fn bag_has_space(
        &self,
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        destination: [u8; 2],
        footprint: ItemInventoryFootprint,
    ) -> bool {
        self.bag_has_space_excluding(saved, tables, destination, footprint, SCALAR_BAG_GRID, None)
    }

    fn bag_has_space_excluding(
        &self,
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        destination: [u8; 2],
        footprint: ItemInventoryFootprint,
        grid: [u8; 2],
        excluding: Option<&RootSource>,
    ) -> bool {
        let occupied = saved
            .records
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                if record.parent.is_some()
                    || matches!(excluding, Some(RootSource::Saved { record_index, .. }) if *record_index == index)
                {
                    return None;
                }
                let item = &record.item;
                self.bag_position(index, item).map(|position| {
                    tables
                        .inventory_footprint(item.code)
                        .and_then(|footprint| bag_rectangle(position, footprint, grid))
                })
            });
        let acquired = self
            .acquired()
            .filter(|_| !matches!(excluding, Some(RootSource::Acquired(_))))
            .and_then(|root| {
                root.current
                    .bag_position()
                    .map(|position| bag_rectangle(position, root.footprint, grid))
            });
        bag_destination_clear(destination, footprint, grid, occupied.chain(acquired))
    }

    fn bag_position(&self, index: usize, item: &Item) -> Option<[u32; 2]> {
        match self.roots.binary_search_by(|root| match &root.source {
            RootSource::Saved { record_index, .. } => record_index.cmp(&index),
            RootSource::Acquired(_) => Ordering::Greater,
        }) {
            Ok(index) => self.roots[index].current.bag_position(),
            Err(_) => (item.mode == MODE_STORED && item.page == FIRST_INVENTORY_PAGE)
                .then_some([item.x, item.y]),
        }
    }

    pub(super) fn plan_move(
        &self,
        command: &ClientMessage,
        owner_id: u32,
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
    ) -> Option<InventoryMove> {
        let (item_id, destination) = match command {
            ClientMessage::PickupBufferItem(request) if !self.has_cursor() => {
                (request.item_id, None)
            }
            ClientMessage::ItemToBuffer(request) if request.page == 0 => (
                request.item_id,
                Some([u8::try_from(request.x).ok()?, u8::try_from(request.y).ok()?]),
            ),
            ClientMessage::SwitchInventoryItem(request) => {
                return self.plan_swap(request, saved, tables);
            }
            _ => return None,
        };
        let index = self.roots.iter().position(|root| root.item_id == item_id)?;
        let root = &self.roots[index];
        if !root.can_relocate(tables) {
            return None;
        }
        let (placement, message) = match (root.current, destination) {
            (CompactLocation::Bag { x, y }, None) => {
                let bits = encode_compact_item_bits(
                    root.code,
                    root.format,
                    CompactItemPlacement::Cursor {
                        x,
                        y,
                        page: CompactCursorPage::PreviousInventory,
                    },
                )
                .ok()?;
                (
                    CompactLocation::Cursor { x, y },
                    ServerMessage::ItemOwned(s2c::ItemOwned {
                        action: ItemAction::RemoveFromContainer.raw(),
                        component: root.component,
                        item_id,
                        owner_type: PLAYER_UNIT_TYPE,
                        owner_id,
                        bits,
                    }),
                )
            }
            (CompactLocation::Cursor { .. }, Some([x, y]))
                if self.bag_has_space(saved, tables, [x, y], root.footprint) =>
            {
                let placement = CompactLocation::Bag { x, y };
                let message = root.world_packet(ItemAction::PutInContainer, placement)?;
                (placement, message)
            }
            _ => return None,
        };
        Some(InventoryMove {
            first: InventoryRootMove {
                root: index,
                placement,
                message,
            },
            second: None,
        })
    }

    fn plan_swap(
        &self,
        request: &c2s::SwitchInventoryItem,
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
    ) -> Option<InventoryMove> {
        if self.opaque_cursor || request.cursor_item_id == request.item_id {
            return None;
        }
        let unique_index = |id| {
            let mut matching = self
                .roots
                .iter()
                .enumerate()
                .filter(|(_, root)| root.item_id == id);
            let (index, _) = matching.next()?;
            matching.next().is_none().then_some(index)
        };
        let cursor = unique_index(request.cursor_item_id)?;
        let stored = unique_index(request.item_id)?;
        let held = &self.roots[cursor];
        let displaced = &self.roots[stored];
        let (CompactLocation::Cursor { .. }, CompactLocation::Bag { x, y }) =
            (held.current, displaced.current)
        else {
            return None;
        };
        if !held.can_relocate(tables) || !displaced.can_relocate(tables) {
            return None;
        }
        let destination = [u8::try_from(request.x).ok()?, u8::try_from(request.y).ok()?];
        if !self.bag_has_space_excluding(
            saved,
            tables,
            destination,
            held.footprint,
            SCALAR_BAG_GRID,
            Some(&displaced.source),
        ) {
            return None;
        }

        // Item updates queue the displaced root first. It has no current page
        // once held, and retains its previous stored coordinates.
        let displaced_location = CompactLocation::Cursor { x, y };
        let [x, y] = destination;
        let stored_location = CompactLocation::Bag { x, y };
        Some(InventoryMove {
            first: InventoryRootMove {
                root: stored,
                placement: displaced_location,
                message: displaced.world_packet(ItemAction::SwapInContainer, displaced_location)?,
            },
            second: Some(InventoryRootMove {
                root: cursor,
                placement: stored_location,
                message: held.world_packet(ItemAction::SwapInContainer, stored_location)?,
            }),
        })
    }

    pub(super) fn commit(&mut self, planned: InventoryMove, packets: &mut Vec<ServerMessage>) {
        for edit in planned.edits() {
            self.roots[edit.root].current = edit.placement;
        }
        packets.push(planned.first.message);
        if let Some(edit) = planned.second {
            packets.push(edit.message);
        }
    }

    pub(super) fn save_plan(
        &self,
        planned: Option<&InventoryMove>,
        pending_pickup: Option<InventorySnapshotAppend>,
    ) -> InventorySavePlan {
        debug_assert!(pending_pickup.is_none() || self.acquired().is_none());
        let appending = pending_pickup.is_some() || self.acquired().is_some();
        let mut append = pending_pickup;
        let mut changes = Vec::new();
        let mut cursor = None;
        for (index, root) in self.roots.iter().enumerate() {
            let placement = planned
                .and_then(|planned| planned.edits().find(|edit| edit.root == index))
                .map_or(root.current, |edit| edit.placement);
            let (record_index, source_range) = match &root.source {
                RootSource::Saved {
                    record_index,
                    source_range,
                } => (*record_index, source_range),
                RootSource::Acquired(item) => {
                    append = Some(InventorySnapshotAppend {
                        item: *item,
                        placement: placement.saved_placement(),
                    });
                    continue;
                }
            };
            if placement == root.original
                && !(appending && matches!(placement, CompactLocation::Cursor { .. }))
            {
                continue;
            }
            let edit = InventoryRootChange {
                record_index,
                source_range: source_range.clone(),
                placement,
            };
            match placement {
                CompactLocation::Bag { .. } => changes.push(edit),
                CompactLocation::Cursor { .. } => cursor = Some(edit),
            }
        }
        changes.extend(cursor);
        InventorySavePlan { changes, append }
    }
}
