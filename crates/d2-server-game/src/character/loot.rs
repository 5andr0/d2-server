use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
    ops::Range,
};

use d2_save::item_save::{
    ItemInventoryFootprint, ItemSaveTables, SavedCompactPlacement, StoredCompactItem,
};
use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, s2c}};
use d2_items::{items::{ CompactCursorPage, CompactItemPlacement, ItemAction, ItemCode, encode_compact_item_bits, }};

use super::persistence::InventorySnapshotAppend;

const ITEM_UNIT_TYPE: u8 = 4;
pub(super) const SCALAR_BAG_GRID: [u8; 2] = [10, 4];

/// Live item IDs start anew when the host opens. The save has no live item IDs.
#[derive(Clone, Copy)]
pub(super) struct SavedItemIds {
    next: u32,
}

impl Default for SavedItemIds {
    fn default() -> Self {
        Self { next: 1 }
    }
}

impl SavedItemIds {
    pub(super) fn allocate(&mut self, mut occupied: impl FnMut(u32) -> bool) -> u32 {
        loop {
            let item_id = self.next;
            // Keep the zero and missing-item values outside the allocation cycle.
            self.next = if item_id == u32::MAX - 1 {
                1
            } else {
                item_id + 1
            };
            if !occupied(item_id) {
                return item_id;
            }
        }
    }
}

/// Require a fitting destination with no intersection with any known occupant.
pub(super) fn bag_destination_clear(
    destination: [u8; 2],
    footprint: ItemInventoryFootprint,
    grid: [u8; 2],
    mut occupied: impl Iterator<Item = Option<[Range<u32>; 2]>>,
) -> bool {
    let Some(destination) = bag_rectangle(destination.map(u32::from), footprint, grid) else {
        return false;
    };
    occupied.all(|area| {
        area.is_some_and(|area| {
            destination
                .iter()
                .zip(&area)
                .any(|(destination, occupied)| {
                    destination.end <= occupied.start || occupied.end <= destination.start
                })
        })
    })
}

pub(super) fn bag_destination_fits(
    destination: [u8; 2],
    footprint: ItemInventoryFootprint,
    grid: [u8; 2],
) -> bool {
    bag_rectangle(destination.map(u32::from), footprint, grid).is_some()
}

pub(super) fn bag_rectangle(
    [x, y]: [u32; 2],
    footprint: ItemInventoryFootprint,
    [width, height]: [u8; 2],
) -> Option<[Range<u32>; 2]> {
    if footprint.width == 0 || footprint.height == 0 {
        return None;
    }
    let right = x.checked_add(u32::from(footprint.width))?;
    let bottom = y.checked_add(u32::from(footprint.height))?;
    if right > u32::from(width) || bottom > u32::from(height) {
        return None;
    }
    Some([x..right, y..bottom])
}

/// One authored compact loot item and its fixed pickup destination.
/// The caller has established that the base needs no table-dependent wire fields.
#[derive(Clone, Copy, Debug)]
pub(super) struct AuthoredLootSpec {
    pub(super) item_id: NonZeroU32,
    pub(super) code: ItemCode,
    pub(super) format: u16,
    pub(super) component: u8,
    pub(super) drop_at: [u16; 2],
    pub(super) reach: u32,
    pub(super) bag_at: [u8; 2],
    pub(super) lifetime: Option<NonZeroU64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LootPhase {
    Dormant,
    Ground { dropped_at: u64 },
    Owned,
    AwaitingRemoval { expired_at: u64 },
    Expired,
}

#[derive(Clone, Copy, Debug)]
enum LootLifetime {
    PerFrame(NonZeroU64),
    Sweep(NonZeroU64),
}

/// Validated item projections from which each admission gets a fresh dormant item.
#[derive(Clone, Debug)]
pub(super) struct AuthoredLootTemplate {
    ground: s2c::ItemWorld,
    stored: s2c::ItemWorld,
    held: s2c::ItemWorld,
    drop_at: [u16; 2],
    stored_item: StoredCompactItem,
    reach: u32,
    lifetime: Option<LootLifetime>,
}

/// One item for the current admitted owner. The room drops this state on leave.
#[derive(Debug)]
pub(super) struct AuthoredLoot {
    template: AuthoredLootTemplate,
    phase: LootPhase,
    sweep_deadline: Option<u64>,
}

impl AuthoredLootTemplate {
    pub(super) fn new(spec: AuthoredLootSpec) -> io::Result<Self> {
        let item_id = spec.item_id.get();
        if item_id == u32::MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the loot item ID uses the missing-item wire value",
            ));
        }
        let world = |action: ItemAction, placement| -> io::Result<s2c::ItemWorld> {
            let bits = encode_compact_item_bits(spec.code, spec.format, placement)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            Ok(s2c::ItemWorld {
                action: action.raw(),
                component: spec.component,
                item_id,
                bits,
            })
        };
        let [x, y] = spec.drop_at;
        let ground = world(
            ItemAction::AddToGround,
            CompactItemPlacement::Ground { x, y },
        )?;
        let [x, y] = spec.bag_at;
        let stored = world(
            ItemAction::PutInContainer,
            CompactItemPlacement::Inventory { x, y },
        )?;
        let held = world(
            ItemAction::GroundToCursor,
            CompactItemPlacement::Cursor {
                x: 0,
                y: 0,
                page: CompactCursorPage::None,
            },
        )?;
        Ok(Self {
            ground,
            stored,
            held,
            drop_at: spec.drop_at,
            stored_item: StoredCompactItem {
                code: spec.code.0,
                format: spec.format,
                x,
                y,
            },
            reach: spec.reach,
            lifetime: spec.lifetime.map(LootLifetime::PerFrame),
        })
    }

    pub(super) fn prepare(
        spec: AuthoredLootSpec,
        tables: &ItemSaveTables,
        fixed_bag_grid: Option<[u8; 2]>,
    ) -> io::Result<(Self, ItemInventoryFootprint)> {
        let footprint = tables.compact_pickup_footprint(spec.code.0).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared target loot requires an eligible compact base with inventory dimensions",
            )
        })?;
        // The paired item's destination is checked against the claiming seat's grid.
        if fixed_bag_grid.is_some_and(|grid| !bag_destination_fits(spec.bag_at, footprint, grid)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared target loot does not fit its first-page inventory destination",
            ));
        }
        let template = Self::new(spec)?;
        if let Some(component) = tables.item_component(spec.code.0)
            && component != spec.component
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "prepared target loot component {} does not match item table component {component}",
                    spec.component,
                ),
            ));
        }
        Ok((template, footprint))
    }

    pub(super) fn item_id(&self) -> u32 {
        self.ground.item_id
    }

    pub(super) fn configure_sweep(&mut self, lifetime: NonZeroU64) -> io::Result<()> {
        if self.lifetime.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared loot already has a lifetime",
            ));
        }
        self.lifetime = Some(LootLifetime::Sweep(lifetime));
        Ok(())
    }

    pub(super) fn start(&self) -> AuthoredLoot {
        AuthoredLoot {
            template: self.clone(),
            phase: LootPhase::Dormant,
            sweep_deadline: None,
        }
    }
}

impl AuthoredLoot {
    /// The caller invokes this after committing the bound encounter's defeat.
    pub(super) fn publish_committed_defeat(&mut self, frame: u64) -> Option<ServerMessage> {
        if self.phase != LootPhase::Dormant {
            return None;
        }
        let message = ServerMessage::ItemWorld(self.template.ground.clone());
        self.commit_ground(frame);
        Some(message)
    }

    /// Advance the existing per-frame expiry after the owner's actions settle.
    pub(super) fn finish_frame(&mut self, frame: u64) -> Option<ServerMessage> {
        match self.phase {
            LootPhase::Ground { dropped_at }
                if matches!(
                    self.template.lifetime,
                    Some(LootLifetime::PerFrame(lifetime))
                        if frame.saturating_sub(dropped_at) >= lifetime.get()
                ) =>
            {
                self.phase = LootPhase::AwaitingRemoval { expired_at: frame };
                None
            }
            LootPhase::AwaitingRemoval { expired_at } if frame > expired_at => {
                self.phase = LootPhase::Expired;
                Some(ServerMessage::RemoveUnit(self.removal()))
            }
            _ => None,
        }
    }

    /// The action stamp of the current ground drop under a sweep lifetime.
    pub(super) fn sweep_deadline(&self) -> Option<u64> {
        matches!(self.phase, LootPhase::Ground { .. })
            .then_some(self.sweep_deadline)
            .flatten()
    }

    /// The ground sweep has freed the item; its removal belongs to the sweep's observer.
    pub(super) fn retire_swept(&mut self) {
        if matches!(self.phase, LootPhase::Ground { .. }) {
            self.phase = LootPhase::Expired;
        }
    }

    pub(super) fn ground_publication(&self) -> Option<ServerMessage> {
        matches!(self.phase, LootPhase::Ground { .. })
            .then(|| ServerMessage::ItemWorld(self.template.ground.clone()))
    }

    pub(super) fn retains_ground_publication(&self) -> bool {
        matches!(
            self.phase,
            LootPhase::Ground { .. } | LootPhase::AwaitingRemoval { .. }
        )
    }

    pub(super) fn item_id(&self) -> u32 {
        self.template.item_id()
    }

    pub(super) fn removal(&self) -> s2c::RemoveUnit {
        s2c::RemoveUnit {
            unit_type: ITEM_UNIT_TYPE,
            unit_id: self.item_id(),
        }
    }

    /// A publication is eligible for pickup only on a later owner frame.
    pub(super) fn grounded_before(&self, frame: u64) -> bool {
        matches!(self.phase, LootPhase::Ground { dropped_at } if dropped_at < frame)
    }

    /// Build the world record before either the cursor or the ground state changes.
    pub(super) fn plan_return(
        &self,
        item_id: u32,
        owner_position: [u16; 2],
    ) -> Option<ServerMessage> {
        if self.phase != LootPhase::Owned
            || item_id != self.template.item_id()
            || !self.owner_in_reach(owner_position)
        {
            return None;
        }
        let mut ground = self.template.ground.clone();
        ground.action = ItemAction::DropToGround.raw();
        Some(ServerMessage::ItemWorld(ground))
    }

    pub(super) fn commit_return(&mut self, frame: u64) {
        debug_assert_eq!(self.phase, LootPhase::Owned);
        self.commit_ground(frame);
    }

    fn commit_ground(&mut self, frame: u64) {
        self.phase = LootPhase::Ground { dropped_at: frame };
        if let Some(LootLifetime::Sweep(lifetime)) = self.template.lifetime {
            // An unrepresentable deadline cannot be reached by this frame clock.
            self.sweep_deadline = frame.checked_add(lifetime.get());
        }
    }

    fn owner_in_reach(&self, [x, y]: [u16; 2]) -> bool {
        // Two squared u16 distances and one squared u32 reach all fit in u64.
        let dx = u64::from(x.abs_diff(self.template.drop_at[0]));
        let dy = u64::from(y.abs_diff(self.template.drop_at[1]));
        let reach = u64::from(self.template.reach);
        dx * dx + dy * dy <= reach * reach
    }

    pub(super) fn matches_pickup(&self, command: &ClientMessage) -> bool {
        matches!(
            command,
            ClientMessage::PickupItem(pickup)
                if pickup.unit_type == u32::from(ITEM_UNIT_TYPE)
                    && pickup.unit_id == self.template.item_id()
        )
    }

    /// The caller fences this to the current owner and room and checks the
    /// actual proposed inventory and packet before the ground state changes.
    pub(super) fn try_pickup(
        &mut self,
        command: &ClientMessage,
        owner_position: [u16; 2],
        inventory_available: impl FnOnce(InventorySnapshotAppend, &s2c::ItemWorld) -> bool,
    ) -> Option<(InventorySnapshotAppend, s2c::ItemWorld)> {
        let ClientMessage::PickupItem(pickup) = command else {
            return None;
        };
        if !matches!(self.phase, LootPhase::Ground { .. })
            || !self.matches_pickup(command)
            || !self.owner_in_reach(owner_position)
        {
            return None;
        }
        let item = self.template.stored_item;
        let (placement, packet) = if pickup.to_cursor == 0 {
            (
                SavedCompactPlacement::Bag {
                    x: item.x,
                    y: item.y,
                },
                &self.template.stored,
            )
        } else {
            (
                SavedCompactPlacement::Cursor { x: 0, y: 0 },
                &self.template.held,
            )
        };
        let append = InventorySnapshotAppend { item, placement };
        if !inventory_available(append, packet) {
            return None;
        }
        self.phase = LootPhase::Owned;
        Some((append, packet.clone()))
    }
}

#[cfg(test)]
mod tests {
    use d2_items::{item_codec::{ F_COMPACT, F_IDENTIFIED, F_JUSTSAVED, Item, MODE_BELT, MODE_EQUIP, MODE_SOCKETED, MODE_STORED, }};
    use d2_save::{item_save::{ItemSaveTables, SavedItemRecord, SavedPlayerItems}};
    use d2_tables::table::Table;
    use d2_gs::{d2gs_messages::c2s, merchant_trade::ITEM_MODE_CURSOR};

    use super::super::inventory::{InventoryMove, OwnerInventory};
    use super::*;

    fn commit_one(owner: &mut OwnerInventory, move_plan: InventoryMove) -> ServerMessage {
        let mut packets = Vec::new();
        owner.commit(move_plan, &mut packets);
        let [packet] = packets.try_into().expect("one inventory update");
        packet
    }

    const FIRST_INVENTORY_PAGE: u32 = 1;

    fn bag_destination_available(
        saved: &SavedPlayerItems,
        tables: &ItemSaveTables,
        destination: [u8; 2],
        footprint: ItemInventoryFootprint,
    ) -> bool {
        let (owner, _) = OwnerInventory::prepare(saved, tables, &mut SavedItemIds::default(), None);
        !owner.has_cursor() && owner.bag_has_space(saved, tables, destination, footprint)
    }

    fn occupancy_tables() -> ItemSaveTables {
        ItemSaveTables::from_tables(
            &Table::parse("itemstatcost.txt", b"ID\tStat\tSave Bits\n"),
            &Table::parse("itemtypes.txt", b"Code\tEquiv1\tEquiv2\nxqt\t\t\n"),
            &Table::parse("weapons.txt", b"name\tcode\ttype\n"),
            &Table::parse("armor.txt", b"name\tcode\ttype\n"),
            &Table::parse(
                "misc.txt",
                b"name\tcode\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\tcomponent\n\
                  Loot\txqz\txqt\t1\t1\t1\t0\t0\t0\t16\n\
                  Wide loot\twld\txqt\t2\t2\t1\t0\t0\t0\t7\n\
                  Existing\tarm\txqt\t2\t3\t0\t0\t0\t0\t0\n\
                  Missing dimension\tbad\txqt\t2\t\t0\t0\t0\t0\t0\n\
                  Missing component\tmco\txqt\t1\t1\t1\t0\t0\t0\n",
            ),
        )
        .unwrap()
    }

    fn saved_records(records: Vec<SavedItemRecord>) -> SavedPlayerItems {
        SavedPlayerItems {
            records,
            inventory: 0..0,
            corpse: 0..0,
        }
    }

    fn record(
        code: [u8; 4],
        mode: u32,
        page: u32,
        [x, y]: [u32; 2],
        parent: Option<usize>,
    ) -> SavedItemRecord {
        SavedItemRecord {
            item: Item {
                flags: 0,
                format: 101,
                mode,
                ground: None,
                body_loc: 0,
                x,
                y,
                page,
                ear: None,
                code,
                gold: None,
                quest_diff: None,
                name: None,
                realm: None,
                ext: None,
                socketed: Vec::new(),
            },
            parent,
            bytes: 0..0,
        }
    }

    #[test]
    fn owner_moves_keep_live_identity_and_order_final_save_edits() {
        use d2_save::item_save::SavedCompactPlacement;

        let compact = |position, bytes| {
            let mut item = record(*b"xqz ", MODE_STORED, FIRST_INVENTORY_PAGE, position, None);
            item.item.flags = F_COMPACT | F_IDENTIFIED;
            item.bytes = bytes;
            item
        };
        let saved = saved_records(vec![compact([3, 0], 0..14), compact([2, 1], 14..28)]);
        let tables = occupancy_tables();
        let (mut owner, _) =
            OwnerInventory::prepare(&saved, &tables, &mut SavedItemIds::default(), None);
        let lift = |item_id| ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id });
        let put = |item_id, x, y, page| {
            ClientMessage::ItemToBuffer(c2s::ItemToBuffer {
                item_id,
                x,
                y,
                page,
            })
        };
        let plan = |owner: &OwnerInventory, command| owner.plan_move(&command, 7, &saved, &tables);

        assert!(plan(&owner, lift(11)).is_none());
        let take = plan(&owner, lift(2)).unwrap();
        assert!(!owner.has_cursor());
        assert!(matches!(
            commit_one(&mut owner, take),
            ServerMessage::ItemOwned(packet) if packet.action == 5 && packet.item_id == 2
                && packet.component == 16 && packet.owner_type == 0 && packet.owner_id == 7
        ));
        assert!(owner.has_cursor());
        assert!(plan(&owner, lift(1)).is_none());
        assert!(plan(&owner, put(2, 3, 0, 0)).is_none());
        assert!(plan(&owner, put(2, 3, 2, 1)).is_none());
        assert!(plan(&owner, put(1, 3, 2, 0)).is_none());
        let place = plan(&owner, put(2, 3, 2, 0)).unwrap();
        assert!(matches!(
            commit_one(&mut owner, place),
            ServerMessage::ItemWorld(packet) if packet.action == 4 && packet.item_id == 2
                && packet.component == 16
        ));
        assert!(!owner.has_cursor());

        let take = plan(&owner, lift(1)).unwrap();
        commit_one(&mut owner, take);
        let bytes = [0; 28];
        let changes = owner.save_plan(None, None).changes;
        let [first, second] = changes.as_slice() else {
            panic!("expected both changed roots");
        };
        let first = first.saved_edit(&bytes);
        let second = second.saved_edit(&bytes);
        assert_eq!(first.record_index, 1);
        assert_eq!(first.source_range, 14..28);
        assert_eq!(first.placement, SavedCompactPlacement::Bag { x: 3, y: 2 });
        assert_eq!(second.record_index, 0);
        assert_eq!(second.source_range, 0..14);
        assert_eq!(
            second.placement,
            SavedCompactPlacement::Cursor { x: 3, y: 0 }
        );
    }

    #[test]
    fn acquired_root_keeps_its_live_id_and_appends_once_at_final_location() {
        use d2_save::item_save::SavedCompactPlacement;

        let mut original = record(*b"xqz ", MODE_STORED, FIRST_INVENTORY_PAGE, [0, 0], None);
        original.item.flags = F_COMPACT | F_IDENTIFIED;
        original.bytes = 0..14;
        let saved = saved_records(vec![original]);
        let tables = occupancy_tables();
        let lift = ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: ID });
        let store = |x, y| {
            ClientMessage::ItemToBuffer(c2s::ItemToBuffer {
                item_id: ID,
                x,
                y,
                page: 0,
            })
        };
        let pickup = ClientMessage::PickupItem(c2s::PickupItem {
            unit_type: 4,
            unit_id: ID,
            to_cursor: 0,
        });

        for code in [*b"xqz ", *b"mco "] {
            let footprint = tables.compact_pickup_footprint(code).unwrap();
            let (mut owner, _) =
                OwnerInventory::prepare(&saved, &tables, &mut SavedItemIds::default(), Some(ID));
            let mut loot = AuthoredLootTemplate::new(AuthoredLootSpec {
                code: ItemCode(code),
                ..spec()
            })
            .unwrap()
            .start();
            loot.publish_committed_defeat(10).unwrap();
            let (pending, packet) = loot
                .try_pickup(&pickup, [100, 145], |pending, _| {
                    let SavedCompactPlacement::Bag { x, y } = pending.placement else {
                        panic!("expected bag pickup");
                    };
                    owner.bag_has_space(&saved, &tables, [x, y], footprint)
                })
                .unwrap();
            let item = pending.item;
            assert_eq!(packet.item_id, ID);
            assert_eq!(packet.action, 4);
            owner.attach_pickup(pending, &packet, footprint);
            assert!(!owner.bag_has_space(&saved, &tables, [2, 1], footprint));
            assert!(loot.try_pickup(&pickup, [100, 145], |_, _| true).is_none());
            let plan = owner.save_plan(None, None);
            assert!(plan.changes.is_empty());
            let append = plan.append.unwrap();
            assert_eq!(append.item, item);
            assert_eq!(append.placement, SavedCompactPlacement::Bag { x: 2, y: 1 });

            let take = owner.plan_move(&lift, 7, &saved, &tables);
            if code == *b"mco " {
                assert!(take.is_none(), "component missing for cold replay");
                continue;
            }
            assert!(matches!(
                commit_one(&mut owner, take.unwrap()),
                ServerMessage::ItemOwned(packet) if packet.action == 5 && packet.item_id == ID
                    && packet.component == 16 && packet.owner_id == 7
            ));
            assert!(owner.has_cursor());
            assert!(owner.bag_has_space(&saved, &tables, [2, 1], footprint));
            assert!(owner.plan_move(&store(0, 0), 7, &saved, &tables).is_none());
            let place = owner.plan_move(&store(3, 2), 7, &saved, &tables).unwrap();
            assert!(matches!(
                commit_one(&mut owner, place),
                ServerMessage::ItemWorld(packet) if packet.action == 4 && packet.item_id == ID
            ));
            assert!(!owner.bag_has_space(&saved, &tables, [3, 2], footprint));
            let take = owner.plan_move(&lift, 7, &saved, &tables).unwrap();
            let proposed = owner.save_plan(Some(&take), None).append.unwrap();
            assert_eq!(proposed.item, item);
            assert_eq!(
                proposed.placement,
                SavedCompactPlacement::Cursor { x: 3, y: 2 }
            );
            assert!(!owner.has_cursor());
            commit_one(&mut owner, take);
            let plan = owner.save_plan(None, None);
            assert!(plan.changes.is_empty());
            let append = plan.append.unwrap();
            assert_eq!(append.item, item);
            assert_eq!(append.placement, proposed.placement);
        }
    }

    #[test]
    fn replays_representable_saved_roots_in_order_with_new_item_ids() {
        let compact = |code, position, flags, parent| {
            let mut item = record(code, MODE_STORED, FIRST_INVENTORY_PAGE, position, parent);
            item.item.flags = flags;
            item.bytes = 0..14;
            item
        };
        let plain = F_COMPACT | F_IDENTIFIED;
        let mut malformed_position = compact(*b"xqz ", [1, 0], plain, None);
        malformed_position.item.body_loc = 1;
        let saved = saved_records(vec![
            compact(*b"xqz ", [0, 0], plain, None),
            compact(*b"xqz ", [1, 0], F_COMPACT, None),
            compact(*b"xqz ", [1, 0], plain, Some(0)),
            compact(*b"mco ", [1, 0], plain, None),
            compact(*b"wld ", [9, 3], plain, None),
            malformed_position,
            compact(*b"xqz ", [2, 1], plain | F_JUSTSAVED, None),
        ]);
        let tables = occupancy_tables();
        let mut ids = SavedItemIds { next: u32::MAX - 1 };
        let (_, packets) = OwnerInventory::prepare(&saved, &tables, &mut ids, Some(1));
        let [
            ServerMessage::ItemWorld(first),
            ServerMessage::ItemWorld(second),
        ] = packets.as_slice()
        else {
            panic!("expected exactly the two representable roots");
        };
        assert_eq!(
            (first.action, first.component, first.item_id),
            (4, 16, u32::MAX - 1)
        );
        assert_eq!(
            (second.action, second.component, second.item_id),
            (4, 16, 2)
        );
        assert_eq!(
            packets[0].encode(),
            [
                0x9c, 4, 20, 16, 0xfe, 0xff, 0xff, 0xff, 0x10, 0, 0xa0, 0, 101, 0, 0, 0x82, 0x17,
                0xa7, 0x07, 0x02
            ]
        );
        assert_eq!(
            packets[1].encode(),
            [
                0x9c, 4, 20, 16, 2, 0, 0, 0, 0x10, 0, 0xa0, 0, 101, 0, 0x24, 0x82, 0x17, 0xa7,
                0x07, 0x02
            ]
        );
        let (_, replayed) = OwnerInventory::prepare(&saved, &tables, &mut ids, Some(1));
        assert_eq!(
            replayed
                .iter()
                .map(|message| message.encode()[4])
                .collect::<Vec<_>>(),
            [3, 4]
        );
    }

    #[test]
    fn checks_main_bag_edges_and_whole_footprint_overlap() {
        let tables = occupancy_tables();
        let unit = tables.compact_pickup_footprint(*b"xqz ").unwrap();
        let wide = tables.compact_pickup_footprint(*b"wld ").unwrap();
        let saved = saved_records(vec![record(
            *b"arm ",
            MODE_STORED,
            FIRST_INVENTORY_PAGE,
            [2, 0],
            None,
        )]);
        for (destination, footprint) in [
            ([8, 2], wide),
            ([9, 3], unit),
            ([0, 0], wide),
            ([4, 0], wide),
            ([2, 3], unit),
        ] {
            assert!(bag_destination_available(
                &saved,
                &tables,
                destination,
                footprint
            ));
        }
        for (destination, footprint) in [
            ([9, 2], wide),
            ([8, 3], wide),
            ([10, 0], unit),
            ([0, 4], unit),
            ([1, 0], wide),
            ([3, 2], wide),
            ([2, 1], unit),
            (
                [0, 0],
                ItemInventoryFootprint {
                    width: 0,
                    height: 1,
                },
            ),
            (
                [0, 0],
                ItemInventoryFootprint {
                    width: 1,
                    height: 0,
                },
            ),
        ] {
            assert!(!bag_destination_available(
                &saved,
                &tables,
                destination,
                footprint
            ));
        }
    }

    #[test]
    fn refuses_cursor_roots_and_unverified_existing_main_bag_footprints() {
        let tables = occupancy_tables();
        let unit = tables.compact_pickup_footprint(*b"xqz ").unwrap();
        for entry in [
            record(*b"nil ", MODE_STORED, FIRST_INVENTORY_PAGE, [0, 0], None),
            record(*b"bad ", MODE_STORED, FIRST_INVENTORY_PAGE, [0, 0], None),
            record(*b"arm ", MODE_STORED, FIRST_INVENTORY_PAGE, [9, 0], None),
            record(*b"arm ", MODE_STORED, FIRST_INVENTORY_PAGE, [0, 2], None),
            record(
                *b"arm ",
                MODE_STORED,
                FIRST_INVENTORY_PAGE,
                [u32::MAX, 0],
                None,
            ),
            record(
                *b"arm ",
                MODE_STORED,
                FIRST_INVENTORY_PAGE,
                [0, u32::MAX],
                None,
            ),
            record(*b"nil ", u32::from(ITEM_MODE_CURSOR), 0, [0, 0], None),
        ] {
            assert!(!bag_destination_available(
                &saved_records(vec![entry]),
                &tables,
                [9, 3],
                unit
            ));
        }
    }

    #[test]
    fn ignores_non_main_stored_pages_and_socket_descendants() {
        let tables = occupancy_tables();
        let unit = tables.compact_pickup_footprint(*b"xqz ").unwrap();
        let saved = saved_records(vec![
            record(*b"nil ", MODE_STORED, 5, [9, 3], None),
            record(
                *b"nil ",
                MODE_SOCKETED,
                FIRST_INVENTORY_PAGE,
                [9, 3],
                Some(0),
            ),
            record(*b"xqz ", MODE_STORED, FIRST_INVENTORY_PAGE, [9, 3], Some(0)),
            record(*b"nil ", MODE_EQUIP, FIRST_INVENTORY_PAGE, [9, 3], None),
            record(*b"nil ", MODE_BELT, FIRST_INVENTORY_PAGE, [9, 3], None),
        ]);
        assert!(bag_destination_available(&saved, &tables, [9, 3], unit));
    }

    const ID: u32 = 0x5566_7788;
    const GROUND: [u8; 22] = [
        0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x8c, 0x0c,
        0x20, 0x12, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
    ];
    const STORED: [u8; 20] = [
        0x9c, 0x04, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x24,
        0x82, 0x17, 0xa7, 0x07, 0x02,
    ];

    fn spec() -> AuthoredLootSpec {
        AuthoredLootSpec {
            item_id: NonZeroU32::new(ID).unwrap(),
            code: ItemCode(*b"xqz "),
            format: 101,
            component: 0x10,
            drop_at: [100, 145],
            reach: 5,
            bag_at: [2, 1],
            lifetime: None,
        }
    }

    fn pickup_request() -> ClientMessage {
        ClientMessage::decode(&[0x16, 0x04, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0]).unwrap()
    }

    fn timed_loot() -> AuthoredLoot {
        AuthoredLootTemplate::new(AuthoredLootSpec {
            lifetime: NonZeroU64::new(3),
            ..spec()
        })
        .unwrap()
        .start()
    }

    #[test]
    fn commits_one_drop_and_one_valid_pickup_of_the_same_item() {
        let mut loot = AuthoredLootTemplate::new(spec()).unwrap().start();
        let pickup = pickup_request();
        let at_edge = [103, 149];
        let unchecked = |_: InventorySnapshotAppend, _: &s2c::ItemWorld| -> bool {
            panic!("ineligible pickup must leave inventory unchecked")
        };
        assert!(loot.try_pickup(&pickup, at_edge, unchecked).is_none());
        assert_eq!(loot.phase, LootPhase::Dormant);

        assert_eq!(loot.publish_committed_defeat(10).unwrap().encode(), GROUND);
        assert!(loot.publish_committed_defeat(11).is_none());
        assert!(loot.finish_frame(u64::MAX).is_none());

        for command in [
            ClientMessage::EndGame(c2s::EndGame {}),
            ClientMessage::PickupItem(c2s::PickupItem {
                unit_type: 1,
                unit_id: ID,
                to_cursor: 0,
            }),
            ClientMessage::PickupItem(c2s::PickupItem {
                unit_type: 4,
                unit_id: ID + 1,
                to_cursor: 0,
            }),
        ] {
            assert!(loot.try_pickup(&command, at_edge, unchecked).is_none());
            assert_eq!(loot.phase, LootPhase::Ground { dropped_at: 10 });
        }
        // Both components are under five but the diagonal is outside the radius.
        assert!(loot.try_pickup(&pickup, [104, 149], unchecked).is_none());
        assert!(loot.try_pickup(&pickup, [u16::MAX; 2], unchecked).is_none());

        for (bag_free, cursor_empty) in [(false, true), (true, false)] {
            let mut checked = false;
            let response = loot.try_pickup(&pickup, at_edge, |pending, _| {
                assert_eq!(pending.placement, SavedCompactPlacement::Bag { x: 2, y: 1 });
                checked = true;
                bag_free && cursor_empty
            });
            assert!(checked);
            assert!(response.is_none());
            assert_eq!(loot.phase, LootPhase::Ground { dropped_at: 10 });
        }
        // A three-by-four offset is exactly at the inclusive radius of five.
        let (pending, stored) = loot
            .try_pickup(&pickup, at_edge, |pending, _| {
                matches!(pending.placement, SavedCompactPlacement::Bag { x: 2, y: 1 })
            })
            .unwrap();
        assert_eq!(ServerMessage::ItemWorld(stored).encode(), STORED);
        assert_eq!(loot.phase, LootPhase::Owned);
        assert_eq!(
            pending.item,
            StoredCompactItem {
                code: *b"xqz ",
                format: 101,
                x: 2,
                y: 1
            }
        );
        assert!(loot.try_pickup(&pickup, at_edge, unchecked).is_none());
        assert!(loot.publish_committed_defeat(12).is_none());
    }

    #[test]
    fn direct_cursor_pickup_uses_empty_grid_and_commits_only_after_preflight() {
        let mut loot = timed_loot();
        let at_edge = [103, 149];
        let command = ClientMessage::PickupItem(c2s::PickupItem {
            unit_type: u32::from(ITEM_UNIT_TYPE),
            unit_id: ID,
            to_cursor: u32::MAX,
        });
        loot.publish_committed_defeat(10).unwrap();
        let expect_held = |pending: InventorySnapshotAppend| {
            assert_eq!(
                pending.placement,
                SavedCompactPlacement::Cursor { x: 0, y: 0 }
            );
        };
        assert!(
            loot.try_pickup(&command, at_edge, |pending, _| {
                expect_held(pending);
                false
            })
            .is_none()
        );
        assert_eq!(loot.phase, LootPhase::Ground { dropped_at: 10 });
        let (pending, packet) = loot
            .try_pickup(&command, at_edge, |pending, _| {
                expect_held(pending);
                true
            })
            .unwrap();
        expect_held(pending);
        assert_eq!(
            ServerMessage::ItemWorld(packet).encode(),
            [
                0x9c, 1, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0, 0xa0, 0, 0x65, 0x10, 0, 0x80,
                0x17, 0xa7, 7, 2
            ],
        );
        assert_eq!(loot.phase, LootPhase::Owned);
        assert!(
            loot.try_pickup(&command, at_edge, |_, _| unreachable!())
                .is_none()
        );
    }

    #[test]
    fn ground_loot_expiry_defers_removal_and_rejects_stale_pickup() {
        let mut loot = timed_loot();
        let pickup = pickup_request();
        let position = [100, 145];
        assert!(loot.finish_frame(98).is_none());
        assert_eq!(loot.publish_committed_defeat(100).unwrap().encode(), GROUND);
        assert!(loot.finish_frame(100).is_none());
        assert!(loot.finish_frame(102).is_none());
        assert_eq!(loot.phase, LootPhase::Ground { dropped_at: 100 });

        assert!(loot.try_pickup(&pickup, position, |_, _| false).is_none());
        assert!(loot.finish_frame(103).is_none());
        assert_eq!(loot.phase, LootPhase::AwaitingRemoval { expired_at: 103 });
        assert!(loot.finish_frame(103).is_none());
        assert!(loot.publish_committed_defeat(103).is_none());
        assert!(
            loot.try_pickup(&pickup, position, |_, _| unreachable!())
                .is_none()
        );

        let removal = loot.finish_frame(104).unwrap();
        assert_eq!(removal.encode(), [0x0a, 4, 0x88, 0x77, 0x66, 0x55]);
        assert_eq!(loot.phase, LootPhase::Expired);
        assert!(loot.finish_frame(104).is_none());
        assert!(loot.finish_frame(105).is_none());
        assert!(loot.publish_committed_defeat(105).is_none());
        assert!(
            loot.try_pickup(&pickup, position, |_, _| unreachable!())
                .is_none()
        );
    }

    #[test]
    fn ground_loot_expiry_keeps_a_pickup_committed_on_its_due_frame() {
        let mut loot = timed_loot();
        let pickup = pickup_request();
        loot.publish_committed_defeat(100).unwrap();
        assert!(loot.finish_frame(102).is_none());
        let (_, owned) = loot
            .try_pickup(&pickup, [100, 145], |pending, _| {
                matches!(pending.placement, SavedCompactPlacement::Bag { x: 2, y: 1 })
            })
            .unwrap();
        assert_eq!(ServerMessage::ItemWorld(owned).encode(), STORED);
        assert!(loot.finish_frame(103).is_none());
        assert!(loot.finish_frame(104).is_none());
        assert_eq!(loot.phase, LootPhase::Owned);
    }

    #[test]
    fn ground_loot_expiry_uses_actual_accepted_frame_across_gaps() {
        let mut loot = timed_loot();
        loot.publish_committed_defeat(u64::MAX - 8).unwrap();
        let first_due_sample = u64::MAX - 2;
        assert!(loot.finish_frame(first_due_sample).is_none());
        assert_eq!(
            loot.phase,
            LootPhase::AwaitingRemoval {
                expired_at: first_due_sample
            }
        );
        assert!(loot.finish_frame(first_due_sample).is_none());
        assert!(loot.finish_frame(u64::MAX).is_some());
        assert!(loot.finish_frame(u64::MAX).is_none());

        let mut late_drop = timed_loot();
        late_drop.publish_committed_defeat(u64::MAX - 2).unwrap();
        assert!(late_drop.finish_frame(u64::MAX).is_none());
        assert_eq!(
            late_drop.phase,
            LootPhase::Ground {
                dropped_at: u64::MAX - 2
            }
        );
    }

    #[test]
    fn refuses_invalid_loot_before_a_drop_can_be_published() {
        for invalid in [
            AuthoredLootSpec {
                item_id: NonZeroU32::new(u32::MAX).unwrap(),
                ..spec()
            },
            AuthoredLootSpec {
                code: ItemCode(*b"    "),
                ..spec()
            },
            AuthoredLootSpec {
                format: 0x0400,
                ..spec()
            },
            AuthoredLootSpec {
                bag_at: [16, 1],
                ..spec()
            },
        ] {
            assert_eq!(
                AuthoredLootTemplate::new(invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
            );
        }
    }
}
