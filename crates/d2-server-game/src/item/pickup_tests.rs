//! Check pickup, equipment, gold sharing and consumable effects directly against installed tables.

use std::env;
use std::path::PathBuf;
use std::sync::Arc;

use crate::egress::vitals::{self, PlayerVitals};

use super::belt_use::Drinker;
use super::generate::{PAGE_NONE, flag, mode, stat};
use super::ground::{Loot, LootData};
use super::pickable::quest;
use super::pickup::{NO_PARTY, PAGE_INVENTORY, PartyMember, Picker, Status, UPDATE_EQUIPPED};
use super::stack;
use crate::path::CollisionMap;
use crate::seed::Seed;

const SEED: u32 = 0x00C0_FFEE;
const ROOM: u32 = 1;
const PLAYER: u32 = 1;

fn installed() -> Arc<LootData> {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    Arc::new(LootData::load(&mut archives).unwrap())
}

pub(super) fn picker() -> Picker {
    Picker {
        guid: PLAYER,
        pos: (100, 100),
        room: Some(ROOM),
        level: 1,
        class_id: 4,
        expansion: true,
        strength: 30,
        dexterity: 20,
        weapon_req_percent: 0,
        quest_record: vec![0; 41],
        world_busy: false,
        alive: true,
        party_id: NO_PARTY,
        party: Vec::new(),
    }
}

/// An open room around the picker leaves room for nearby drops.
fn area() -> CollisionMap {
    super::drop_spot::open_area(ROOM as usize, (0, 0), 1000)
}

fn open(_: &CollisionMap, _: (i32, i32), _: (i32, i32)) -> bool {
    false
}

/// Move ground item `guid` into `client`'s inventory at `page` / `pos`.
fn carry(loot: &mut Loot, client: usize, guid: u32, page: u8, pos: (i32, i32)) {
    let index = loot.find(guid).unwrap();
    let mut item = loot.take_from_ground(&mut CollisionMap::default(), index);
    item.mode = mode::CONTAINER;
    item.page = page;
    item.pos = pos;
    loot.inventory(client).items.push(item);
    loot.deleted.clear();
}

/// The Book of Skill requires Radament's Lair bit 5. A second Jade Figurine is a duplicate. Refused
/// items stay on the ground and trigger sound 0x13.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_quest_items_follow_the_pickup_rules() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let book = loot.place(&mut map, *b"ass ", (101, 100), ROOM, true, None).unwrap();
    let mut p = picker();
    assert_eq!(loot.interact(&mut map, 0, &p, 4, book, false, &open), Status::Ok);
    let index = loot.find(book).expect("the refused book stays on the ground");
    assert!(loot.items[index].refresh, "UNITFLAG_SENDREFRESHMSG");
    assert_eq!(loot.inventory(0).sound, Some(0x13));
    loot.end_frame();
    // Radament's Lair bit 5 is at 9 * 16 + 5.
    p.quest_record[quest::RADAMENTS_LAIR] = 1 << 5;
    assert_eq!(loot.interact(&mut map, 0, &p, 4, book, false, &open), Status::Ok);
    assert!(loot.find(book).is_none());
    assert_eq!(loot.inventory(0).items.iter().filter(|i| i.guid == book).count(), 1);

    let first = loot.place(&mut map, *b"j34 ", (99, 100), ROOM, true, None).unwrap();
    let second = loot.place(&mut map, *b"j34 ", (100, 99), ROOM, true, None).unwrap();
    carry(&mut loot, 0, first, PAGE_INVENTORY, (8, 0));
    loot.end_frame();
    assert_eq!(loot.interact(&mut map, 0, &p, 4, second, false, &open), Status::Ok);
    assert!(loot.find(second).is_some(), "the duplicate figurine stays");
    assert_eq!(loot.inventory(0).sound, Some(0x13));
}

/// A matching scroll increments the carried tome and arrows merge into the carried quiver.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_scrolls_and_quivers_stack_on_pickup() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let p = picker();
    let tome = loot.place(&mut map, *b"tbk ", (99, 100), ROOM, true, None).unwrap();
    carry(&mut loot, 0, tome, PAGE_INVENTORY, (0, 0));
    loot.inventory(0).items[0].set(stat::QUANTITY, 5);
    let scroll = loot.place(&mut map, *b"tsc ", (101, 100), ROOM, true, None).unwrap();
    assert_eq!(loot.interact(&mut map, 0, &p, 4, scroll, false, &open), Status::Ok);
    assert!(loot.find(scroll).is_none());
    assert!(loot.deleted.iter().any(|d| d.2 == scroll));
    let inventory = loot.inventory(0);
    assert_eq!(inventory.items.len(), 1, "the scroll is not carried on its own");
    assert_eq!(inventory.items[0].stat(stat::QUANTITY), 6);
    assert!(inventory.direct.contains(&stack::update_item_stats(tome, true, stat::QUANTITY, 6, 0)), "{:02x?}", inventory.direct);
    loot.end_frame();
    loot.inventory(0).direct.clear();

    let quiver = loot.place(&mut map, *b"aqv ", (99, 101), ROOM, true, None).unwrap();
    carry(&mut loot, 0, quiver, PAGE_INVENTORY, (4, 0));
    let carried = loot.inventory(0).items.iter().position(|i| i.guid == quiver).unwrap();
    loot.inventory(0).items[carried].set(stat::QUANTITY, 100);
    let other = loot.place(&mut map, *b"aqv ", (101, 101), ROOM, true, None).unwrap();
    let index = loot.find(other).unwrap();
    loot.items[index].item.set(stat::QUANTITY, 90);
    assert_eq!(loot.interact(&mut map, 0, &p, 4, other, false, &open), Status::Ok);
    assert!(loot.find(other).is_none());
    let inventory = loot.inventory(0);
    assert!(inventory.items.iter().all(|i| i.guid != other), "the full merge frees the source");
    let merged = inventory.items.iter().find(|i| i.guid == quiver).unwrap();
    assert_eq!(merged.stat(stat::QUANTITY), 190);
    assert!(inventory.direct.contains(&stack::update_item_stats(quiver, true, stat::QUANTITY, 190, 0)), "{:02x?}", inventory.direct);
}

/// With empty hands the short sword equips in the right arm (0x9D action 6, player owner).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_weapon_is_equipped_on_pickup() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let sword = loot.place(&mut map, *b"ssd ", (101, 100), ROOM, true, None).unwrap();
    assert_eq!(loot.interact(&mut map, 0, &picker(), 4, sword, false, &open), Status::Ok);
    let inventory = loot.inventory(0);
    let item = inventory.items.iter().find(|i| i.guid == sword).expect("carried");
    assert_eq!((item.mode, item.body_loc, item.pos, item.page), (mode::EQUIPMENT, 4, (4, 0), PAGE_NONE));
    assert_eq!(inventory.updates, vec![(sword, UPDATE_EQUIPPED)]);
    // The sword becomes the primary weapon.
    assert_eq!(inventory.primary_weapon, Some(sword));
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_body_updates_distinguish_cursor_corpse_and_overflow() {
    use d2_gs::d2gs_messages::{ClientMessage, c2s};
    use d2_items::items::{BodyLoc, InvPage, ItemAction, ItemLocation, ItemMode, decode_item_packet};

    let mut loot = Loot::new(installed(), SEED);
    let mut map = area();
    let player = Picker { expansion: false, ..picker() };
    let check = |loot: &mut Loot, guid, action, mode, page| {
        let packets = loot.updated_item_packets(0, PLAYER);
        let [packet] = packets.as_slice() else { panic!("expected one body update") };
        let (msg, _) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!((msg.opcode, msg.item_id, msg.action, msg.item.mode), (0x9D, guid, action, Some(mode)));
        assert_eq!(msg.item.location, Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, x: 4, y: 0, page }));
        loot.end_frame();
    };

    let sword = loot.place(&mut map, *b"ssd ", (101, 100), ROOM, false, None).unwrap();
    assert_eq!(loot.interact(&mut map, 0, &player, 4, sword, false, &open), Status::Ok);
    check(&mut loot, sword, ItemAction::Equip, ItemMode::Equip, None);
    let take = ClientMessage::PickupBodyItem(c2s::PickupBodyItem { body_loc: 4 }).encode();
    assert_eq!(loot.unequip_to_cursor(0, &take), Status::Ok);
    check(&mut loot, sword, ItemAction::Unequip, ItemMode::OnCursor, None);
    assert_eq!(loot.inventory(0).items[0].body_loc, 0);
    let equip = |item_id| ClientMessage::ItemToBody(c2s::ItemToBody { item_id, body_loc: 4 }).encode();
    assert_eq!(loot.equip_item(0, &player.wearer(), &equip(sword)), Status::Ok);
    check(&mut loot, sword, ItemAction::Equip, ItemMode::Equip, None);

    let death = loot.create_corpse_items(&mut map, 0, PLAYER, player.class_id, 2, player.pos, player.room, 10);
    let clone = &loot.corpses[0].inventory.items[0];
    assert_eq!(death.in_body, [(sword, clone.guid, 4)]);
    assert_eq!((clone.body_loc, clone.pos, clone.page), (4, (4, 0), PAGE_NONE));
    let clone_guid = clone.guid;
    check(&mut loot, sword, ItemAction::Unequip, ItemMode::Equip, Some(InvPage::Inventory));

    // Equipping a spare from the cursor replaces its zero coordinates with the body cell.
    let spare = loot.place(&mut map, *b"hax ", (101, 100), ROOM, false, None).unwrap();
    assert_eq!(loot.interact(&mut map, 0, &player, 4, spare, true, &open), Status::Ok);
    assert_eq!(loot.inventory(0).items[0].pos, (101, 100));
    let packets = loot.updated_item_packets(0, PLAYER);
    let [packet] = packets.as_slice() else { panic!("expected one cursor update") };
    let (msg, _) = decode_item_packet(packet).unwrap().unwrap();
    assert_eq!((msg.item_id, msg.action), (spare, ItemAction::GroundToCursor));
    assert!(matches!(msg.item.location, Some(ItemLocation::Stored { x: 0, y: 0, .. })));
    assert_eq!(loot.inventory(0).items[0].pos, (0, 0));
    loot.end_frame();
    assert_eq!(loot.equip_item(0, &player.wearer(), &equip(spare)), Status::Ok);
    check(&mut loot, spare, ItemAction::Equip, ItemMode::Equip, None);
    let overflow = loot.drop_all_items(&mut map, 0, PLAYER, player.pos, player.room, 20);
    assert_eq!(overflow.dropped.len(), 1);
    check(&mut loot, spare, ItemAction::Unequip, ItemMode::Equip, None);
    assert!(loot.equip_corpse_items(0, &player, &player.wearer(), 2));
    check(&mut loot, clone_guid, ItemAction::Equip, ItemMode::Equip, None);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// Two living members share the pile evenly. Overflow returns to the ground with sound 0x17 and
/// appears on the next update.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_gold_is_shared_and_overflows_back_to_the_ground() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let pile = loot.place(&mut map, *b"gld ", (101, 100), ROOM, true, Some(1001)).unwrap();
    let mut p = picker();
    p.party_id = 0;
    p.party = vec![PartyMember { client: 1, level: 1, alive: true }];
    assert_eq!(loot.interact(&mut map, 0, &p, 4, pile, false, &open), Status::Ok);
    // 1001 / 2 = 500 to the member; the picker keeps 1001 - 500.
    assert_eq!(loot.inventory(1).gold, 500);
    assert_eq!(loot.inventory(0).gold, 501);
    loot.end_frame();

    let mut loot = Loot::new(Arc::clone(&data), SEED);
    // Overflow can reuse the original pile's cell because pickup releases it before placement.
    let mut map = area();
    let pile = loot.place(&mut map, *b"gld ", (102, 103), ROOM, true, Some(1000)).unwrap();
    assert_eq!(map.cell_mask_or_blocked(Some(ROOM as usize), 102, 103, 0xFFFF), 0x200);
    loot.inventory(0).gold = 9_500;
    assert_eq!(loot.interact(&mut map, 0, &picker(), 4, pile, false, &open), Status::Ok);
    assert_eq!(loot.inventory(0).gold, 10_000);
    assert_eq!(loot.inventory(0).sound, Some(0x17));
    let piles: Vec<_> = loot.items.iter().filter(|g| g.item.guid != pile && g.item.stat(stat::GOLD) > 0).collect();
    assert_eq!(piles.len(), 1);
    assert_eq!(piles[0].item.stat(stat::GOLD), 500);
    assert_eq!(piles[0].item.pos, (102, 103));
    assert_eq!(map.cell_mask_or_blocked(Some(ROOM as usize), 102, 103, 0xFFFF), 0x200);
    assert!(piles[0].refresh);
}

/// A claim before dispatch removes the pending pile for every observer. The
/// remaining pile keeps its original link when its storage index changes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gold_claim_before_dispatch_keeps_only_the_surviving_pile_link() {
    let mut loot = Loot::new(installed(), SEED);
    let mut map = area();
    for amount in [50, 75] {
        assert_eq!(loot.spawn_gold_piles(&mut map, picker().pos, ROOM, true, amount), [amount]);
    }
    let claimed = loot.items[0].item.guid;
    let survivor = loot.items[1].item.guid;
    let mut stamps = Vec::new();
    assert!(loot.init_packets_with(0, &[ROOM], |_, _, link| {
        stamps.push(link.stamp);
        true
    }).is_empty());
    assert_eq!(stamps.len(), 2);
    assert!(stamps[0] > stamps[1]);
    loot.link_treasure(survivor, None);
    assert_eq!(loot.interact(&mut map, 0, &picker(), 4, claimed, false, &open), Status::Ok);
    let other = Picker { guid: 2, ..picker() };
    assert_eq!(loot.interact(&mut map, 1, &other, 4, claimed, false, &open), Status::BadTarget);
    assert_eq!(loot.inventory(0).gold, 50);
    assert_eq!(loot.inventory(1).gold, 0);
    assert_eq!(loot.find(survivor), Some(0));
    for viewer in 0..2 {
        let mut pending = Vec::new();
        assert!(loot.init_packets_with(viewer, &[ROOM], |room, at, link| {
            pending.push((room, at, link.stamp));
            true
        }).is_empty());
        assert_eq!(pending, [(ROOM, 0, stamps[0])]);
        assert_eq!(loot.init_packets(viewer, &[ROOM])[0][1], super::serialize::action::DROPPED_TO_GROUND);
        assert!(loot.init_packets(viewer, &[ROOM]).is_empty());
    }
    loot.clear_update_data();
    loot.end_frame();
    assert_eq!(loot.init_packets_with(2, &[ROOM], |_, _, _| true)[0][1], super::serialize::action::ON_GROUND);
}

/// Distance above four or intervening collision requests a walk and leaves the item in place.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_far_or_blocked_items_start_the_walk() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let near = loot.place(&mut map, *b"gcv ", (101, 100), ROOM, true, None).unwrap();
    let far = loot.place(&mut map, *b"gcv ", (110, 100), ROOM, true, None).unwrap();
    let p = picker();
    let wall = |_: &CollisionMap, _: (i32, i32), _: (i32, i32)| true;
    assert_eq!(loot.interact(&mut map, 0, &p, 4, near, false, &wall), Status::Ok);
    assert_eq!(loot.interact(&mut map, 0, &p, 4, far, false, &open), Status::Ok);
    assert!(loot.find(near).is_some() && loot.find(far).is_some());
    assert_eq!(
        loot.walk_requests,
        vec![
            super::walk::WalkRequest::interact(0, super::pickup::UNIT_ITEM, near, false),
            super::walk::WalkRequest::interact(0, super::pickup::UNIT_ITEM, far, false)
        ]
    );
    assert_eq!(loot.interact(&mut map, 0, &p, 4, near, false, &open), Status::Ok);
    assert!(loot.find(near).is_none());
}

fn drink(loot: &mut Loot, guid: u32, vitals: &mut PlayerVitals, in_town: bool) -> super::belt_use::BeltUse {
    let mut seed = Seed::from_words(0x0BAD_F00D, 666);
    let mut states = crate::monster::states::UnitStates::default();
    let rules = crate::monster::states::StateRules::default();
    let mut drinker = Drinker {
        guid: PLAYER,
        class_id: 4,
        stats: std::collections::BTreeMap::from([(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)]),
        base_stats: std::collections::BTreeMap::from([(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)]),
        experience_cap: 0,
        expansion: true,
        seed: &mut seed,
        vitals,
        frame: 100,
        in_town,
        trade_blocks_use: false,
        states: &mut states,
        state_rules: &rules,
        merc: None,
        blood_golem: None,
        quest_record: &[],
        other_scroll_bonus: 0,
        town_portal: None,
    };
    loot.use_belt_item(0, &mut drinker, guid, false)
}

fn belt(loot: &mut Loot, code: [u8; 4], slot: i32) -> u32 {
    let guid = loot.place(&mut CollisionMap::default(), code, (100, 100), ROOM, true, None).unwrap();
    let index = loot.find(guid).unwrap();
    let mut item = loot.take_from_ground(&mut CollisionMap::default(), index);
    item.mode = mode::BELT;
    item.page = PAGE_NONE;
    item.pos = (slot, 0);
    loot.inventory(0).items.push(item);
    guid
}

/// Identify selects skill 218 and keeps the scroll while targeting. A blocked portal cast clears
/// the cursor and reports failure. Rejuvenation potions restore 100% or 35% of life and mana and
/// leave the belt.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_belt_scrolls_and_rejuvenation_follow_the_item_spells() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut v = PlayerVitals { hitpoints: 50 << 8, max_life: 200 << 8, mana: 10 << 8, max_mana: 100 << 8, ..PlayerVitals::default() };

    // Read the spell icon at offset 2 of each 0x20-byte book row after the count.
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let books = archives.read(super::tables::BOOKS_MEMBER).unwrap().expect("books.bin").bytes;
    let identify = belt(&mut loot, *b"isc ", 0);
    let row = usize::from(loot.inventory(0).items.iter().find(|i| i.guid == identify).unwrap().suffixes[0]);
    let line = &books[4 + row * 0x20..4 + (row + 1) * 0x20];
    assert_eq!(&line[0x18..0x1C], b"isc ", "the scroll's books line (scrollspellcode at 0x18)");
    assert_eq!(i32::from_le_bytes(line[0x0C..0x10].try_into().unwrap()), 218, "bookskill Book of Identify");
    let spell_icon = line[0x02];
    eprintln!("books.txt Identify line {row}: spellicon {spell_icon}");
    let out = drink(&mut loot, identify, &mut v, false);
    assert_eq!(out.status, Some(Status::Ok));
    let mut icon = vec![0x3F, spell_icon];
    icon.extend(identify.to_le_bytes());
    icon.extend(218u16.to_le_bytes());
    assert_eq!(out.packets, vec![icon]);
    let kept = loot.inventory(0).items.iter().find(|i| i.guid == identify).expect("the scroll stays");
    assert_ne!(kept.flags & flag::CURSOR, 0);

    let portal = belt(&mut loot, *b"tsc ", 1);
    let failed = |guid: u32, cleared: &[u32]| {
        let mut packets: Vec<Vec<u8>> = cleared.iter().map(|&g| stack::clear_spell_icon(g)).collect();
        packets.push(stack::clear_spell_icon(guid));
        let mut p = vec![0x7C, 4];
        p.extend(guid.to_le_bytes());
        packets.push(p);
        packets
    };
    let out = drink(&mut loot, portal, &mut v, true);
    assert_eq!(out.status, Some(Status::Ok));
    // Clear the previous identify cursor before dispatching another spell.
    assert_eq!(out.packets, failed(portal, &[identify]));
    assert_eq!(loot.inventory(0).sound, Some(0x18));
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let out = drink(&mut loot, portal, &mut v, false);
    assert_eq!(out.packets, failed(portal, &[]));
    assert_eq!(loot.unported.len(), 1);
    assert!(loot.inventory(0).items.iter().any(|i| i.guid == portal));
    loot.unported.clear();

    let small = belt(&mut loot, *b"rvs ", 2);
    let out = drink(&mut loot, small, &mut v, false);
    assert_eq!(out.status, Some(Status::Ok));
    assert_eq!(v.hitpoints, (50 << 8) + (200 << 8) * 35 / 100);
    assert_eq!(v.mana, (10 << 8) + (100 << 8) * 35 / 100);
    assert_eq!(out.staged_health, Some(vitals::hp_percent128(&v)));
    assert!(loot.inventory(0).items.iter().all(|i| i.guid != small), "consumed");
    let full = belt(&mut loot, *b"rvl ", 3);
    let out = drink(&mut loot, full, &mut v, false);
    assert_eq!(out.status, Some(Status::Ok));
    assert_eq!((v.hitpoints, v.mana), (200 << 8, 100 << 8));
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

fn installed_state_rules() -> crate::monster::states::StateRules {
    use crate::monster::states::{ITEMSTATCOST_MEMBER, STATES_MEMBER, StateRules};
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |name: &str| archives.read(name).unwrap().expect(name).bytes;
    StateRules::parse(&read(STATES_MEMBER), &read(ITEMSTATCOST_MEMBER)).unwrap()
}

/// [`drink`] with the player's area states kept between drinks and the game frame given.
fn drink_at(
    loot: &mut Loot,
    guid: u32,
    vitals: &mut PlayerVitals,
    states: &mut crate::monster::states::UnitStates,
    rules: &crate::monster::states::StateRules,
    frame: u32,
) -> super::belt_use::BeltUse {
    let mut seed = Seed::from_words(0x0BAD_F00D, 666);
    let mut drinker = Drinker {
        guid: PLAYER,
        class_id: 4,
        stats: std::collections::BTreeMap::from([(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)]),
        base_stats: std::collections::BTreeMap::from([(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)]),
        experience_cap: 0,
        expansion: true,
        seed: &mut seed,
        vitals,
        frame,
        in_town: false,
        trade_blocks_use: false,
        states,
        state_rules: rules,
        merc: None,
        blood_golem: None,
        quest_record: &[],
        other_scroll_bonus: 0,
        town_portal: None,
    };
    loot.use_belt_item(0, &mut drinker, guid, false)
}

fn list_stats(states: &crate::monster::states::UnitStates, state: u32) -> (i32, Vec<(u32, i32)>) {
    let list = &states.lists[states.by_state(state).expect("state list")];
    (list.timeout, list.stats.iter().map(|&(k, v)| (k >> 16, v)).collect())
}

/// Timed potions last 750 frames. Stamina grants 5000 recovery and a second dose extends expiry to
/// frame 1600. Antidote and thawing clear their ailments before granting 50 resistance and 10
/// maximum resistance. Each sends belt removal without 0x7C.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_buff_potions_set_their_timed_state_lists() {
    use crate::monster::states::{StatList, UnitStates};
    let data = installed();
    let rules = installed_state_rules();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut v = PlayerVitals { hitpoints: 50 << 8, max_life: 200 << 8, stamina: 20 << 8, max_stamina: 100 << 8, ..PlayerVitals::default() };
    let mut states = UnitStates::default();
    let consumed = |out: &super::belt_use::BeltUse, guid: u32| {
        assert_eq!(out.status, Some(Status::Ok));
        assert!(!out.packets.iter().any(|p| p[0] == 0x7C), "{:02x?}", out.packets);
        assert!(out.packets.iter().any(|p| p[0] == 0x9C && p[4..8] == guid.to_le_bytes()), "{:02x?}", out.packets);
    };

    let stamina = belt(&mut loot, *b"vps ", 0);
    let out = drink_at(&mut loot, stamina, &mut v, &mut states, &rules, 100);
    consumed(&out, stamina);
    assert!(states.get(180));
    assert_eq!(list_stats(&states, 180), (850, vec![(28, 5000)]));
    assert_eq!(out.state_event, Some(850));
    assert_eq!(v.stamina, (100 << 8) + 0x100, "StatListSetUnitStat(stamina, maxstamina + 0x100)");
    let again = belt(&mut loot, *b"vps ", 0);
    let out = drink_at(&mut loot, again, &mut v, &mut states, &rules, 200);
    consumed(&out, again);
    assert_eq!(list_stats(&states, 180), (1600, vec![(28, 5000)]));
    assert_eq!(out.state_event, Some(1600));
    assert_eq!(states.lists.len(), 1);

    // A poison list from a monster (state 2) and a cold list (state 11).
    for state in [2, 11] {
        let mut list = StatList::new(2, 400, 1, 0x30);
        list.state = state;
        states.set(&rules, state, true);
        states.attach(list);
    }
    states.clear_changes();
    let antidote = belt(&mut loot, *b"yps ", 1);
    let out = drink_at(&mut loot, antidote, &mut v, &mut states, &rules, 210);
    consumed(&out, antidote);
    assert!(!states.get(2) && states.by_state(2).is_none(), "poison removed");
    assert_eq!(list_stats(&states, 178), (960, vec![(45, 50), (46, 10)]));
    let thawing = belt(&mut loot, *b"wms ", 2);
    let out = drink_at(&mut loot, thawing, &mut v, &mut states, &rules, 220);
    consumed(&out, thawing);
    assert!(!states.get(11) && states.by_state(11).is_none(), "cold removed");
    assert!(!states.get(1));
    assert_eq!(list_stats(&states, 179), (970, vec![(43, 50), (44, 10)]));
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// Opening the cube sends 0x77 0x15, clears the cursor and keeps the cube. An elixir adds its value
/// to the stat named by its file index. Zero fails with 0x7C.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_cube_and_elixir_follow_spells_7_and_8() {
    use crate::monster::states::UnitStates;
    let data = installed();
    let rules = installed_state_rules();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut v = PlayerVitals { hitpoints: 50 << 8, max_life: 200 << 8, ..PlayerVitals::default() };
    let mut states = UnitStates::default();
    let failed = |guid: u32| {
        let mut p = vec![0x7C, 4];
        p.extend(guid.to_le_bytes());
        vec![stack::clear_spell_icon(guid), p]
    };

    let cube = belt(&mut loot, *b"box ", 0);
    let out = drink_at(&mut loot, cube, &mut v, &mut states, &rules, 100);
    let mut expected = vec![vec![0x77, 0x15]];
    expected.extend(failed(cube));
    assert_eq!(out.packets, expected);
    assert_eq!(loot.inventory(0).interact, Some((4, cube)));
    assert!(loot.inventory(0).items.iter().any(|i| i.guid == cube), "the cube stays");
    assert!(loot.unported.is_empty(), "ItemModeRebuildBookScrollSkillQuantities is ported");

    let elixir = belt(&mut loot, *b"elx ", 1);
    // Elixir generation is independent of spell use.
    loot.unported.clear();
    let out = drink_at(&mut loot, elixir, &mut v, &mut states, &rules, 110);
    assert_eq!(out.packets, failed(elixir), "value 0");
    assert!(out.base_stat_adds.is_empty());
    let item = loot.inventory(0).items.iter_mut().find(|i| i.guid == elixir).unwrap();
    item.file_index = 0;
    item.set(71, 5);
    let out = drink_at(&mut loot, elixir, &mut v, &mut states, &rules, 120);
    assert_eq!(out.base_stat_adds, vec![(0, 5)]);
    assert!(loot.inventory(0).items.iter().all(|i| i.guid != elixir), "consumed");
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// At zero quantity send 0x22 before resetting matching left and right skills to Attack.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_emptied_scroll_skill_resets_both_hands() {
    use super::skill_select::{Hand, OWN, set_skill_packet};
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let portal = belt(&mut loot, *b"tsc ", 0);
    let item = loot.inventory(0).items.iter().find(|i| i.guid == portal).unwrap().clone();
    let skill = stack::item_skill_id(&data.tables, &item);
    assert_eq!(skill, 219, "books.txt scrollskill of the town portal line");
    let inventory = loot.inventory(0);
    inventory.skills.retain(|s| s.0 != skill);
    inventory.skills.push((skill, 1));
    inventory.hands.left = Hand { skill, owner: OWN };
    inventory.hands.right = Hand { skill, owner: OWN };
    let mut unported = Vec::new();
    inventory.update_item_skill(&data.tables, &data.skill_rules, PLAYER, false, &item, &mut unported);
    assert!(unported.is_empty(), "{unported:?}");
    assert_eq!(
        inventory.direct,
        vec![
            stack::update_item_skill(0, PLAYER, skill, 0),
            set_skill_packet(0, PLAYER, true, 0, OWN),
            set_skill_packet(0, PLAYER, false, 0, OWN),
        ]
    );
    assert_eq!((inventory.hands.left, inventory.hands.right), (Hand::default(), Hand::default()));
    assert!(inventory.hands.clear_no_mana_regen);
}

/// Casting from a tome consumes a charge but keeps the tome. In town the cast fails with sound 0x18
/// and preserves the charge.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_tome_of_town_portal_spends_a_charge_per_cast() {
    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let tome = loot.place(&mut map, *b"tbk ", (99, 100), ROOM, true, None).unwrap();
    carry(&mut loot, 0, tome, PAGE_INVENTORY, (0, 0));
    loot.inventory(0).items[0].set(stat::QUANTITY, 2);
    let item = loot.inventory(0).items[0].clone();
    let skill = stack::item_skill_id(&data.tables, &item);
    assert_ne!(skill, -1, "books.txt bookskill of the town portal line");
    loot.inventory(0).skills.retain(|s| s.0 != skill);
    loot.inventory(0).skills.push((skill, 2));
    let mut v = PlayerVitals { hitpoints: 50 << 8, max_life: 200 << 8, ..PlayerVitals::default() };
    let rules = crate::monster::states::StateRules::default();
    let mut cast = |loot: &mut Loot, in_town: bool| {
        let mut seed = Seed::from_words(0x0BAD_F00D, 666);
        let mut states = crate::monster::states::UnitStates::default();
        let mut spawns = 0;
        let mut spawn = || {
            spawns += 1;
            true
        };
        let mut drinker = Drinker {
            guid: PLAYER,
            class_id: 4,
            stats: std::collections::BTreeMap::from([(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)]),
            base_stats: std::collections::BTreeMap::from([(0, 30), (1, 10), (2, 20), (3, 25), (12, 1)]),
            experience_cap: 0,
            expansion: true,
            seed: &mut seed,
            vitals: &mut v,
            frame: 100,
            in_town,
            trade_blocks_use: false,
            states: &mut states,
            state_rules: &rules,
            merc: None,
            blood_golem: None,
            quest_record: &[],
            other_scroll_bonus: 0,
            town_portal: Some(&mut spawn),
        };
        let out = loot.use_stored_item(0, &mut drinker, tome);
        drop(drinker);
        (out, spawns)
    };
    let item_cast = {
        let mut p = vec![0x7C, 4];
        p.extend(tome.to_le_bytes());
        p
    };
    let quantity = |loot: &mut Loot| loot.inventory(0).items.iter().find(|i| i.guid == tome).map(|i| i.stat(stat::QUANTITY));

    let (out, spawns) = cast(&mut loot, false);
    assert_eq!((out.status, spawns), (Some(Status::Ok), 1));
    assert_eq!(
        out.packets,
        vec![
            item_cast.clone(),
            stack::update_item_stats(tome, true, stat::QUANTITY, 1, 0),
            item_cast.clone(),
            stack::update_item_skill(0, PLAYER, skill, 1),
        ]
    );
    assert_eq!(quantity(&mut loot), Some(1), "the tome stays with one charge less");

    // In town: the spell's failure sound, no charge spent.
    let (out, spawns) = cast(&mut loot, true);
    assert_eq!((out.status, spawns), (Some(Status::Ok), 0));
    assert_eq!(loot.inventory(0).sound, Some(0x18));
    assert!(!out.packets.iter().any(|p| p[0] == 0x3E), "{:02x?}", out.packets);
    assert_eq!(quantity(&mut loot), Some(1));

    let (_, spawns) = cast(&mut loot, false);
    assert_eq!((spawns, quantity(&mut loot)), (1, Some(0)));
    // An empty tome only clears the previous cursor with icon 0xFF.
    let (out, spawns) = cast(&mut loot, false);
    assert_eq!((out.status, spawns), (Some(Status::Ok), 0));
    let mut cleared = vec![0x3F, 0xFF];
    cleared.extend(tome.to_le_bytes());
    cleared.extend([0xFF, 0xFF]);
    assert_eq!(out.packets, vec![cleared], "{:02x?}", out.packets);
    assert_eq!(quantity(&mut loot), Some(0));
}

/// After 0x77, reset book and scroll skills with 0x22 even for stashed tomes. Then rebuild counts
/// from inventory only. Town Portal uses skill 220 and Identify 218.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_cube_rebuilds_book_skill_quantities() {
    use crate::monster::states::UnitStates;
    let data = installed();
    let rules = installed_state_rules();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let mut v = PlayerVitals { hitpoints: 50 << 8, max_life: 200 << 8, ..PlayerVitals::default() };
    let mut states = UnitStates::default();
    let portal = loot.place(&mut map, *b"tbk ", (99, 100), ROOM, true, None).unwrap();
    carry(&mut loot, 0, portal, PAGE_INVENTORY, (0, 0));
    let identify = loot.place(&mut map, *b"ibk ", (99, 101), ROOM, true, None).unwrap();
    carry(&mut loot, 0, identify, 4, (0, 0));
    for item in &mut loot.inventory(0).items {
        item.set(stat::QUANTITY, if item.guid == portal { 5 } else { 9 });
    }
    let skill_of = |loot: &mut Loot, guid: u32| {
        let item = loot.inventory(0).items.iter().find(|i| i.guid == guid).unwrap().clone();
        stack::item_skill_id(&data.tables, &item)
    };
    assert_eq!((skill_of(&mut loot, portal), skill_of(&mut loot, identify)), (220, 218));
    let inventory = loot.inventory(0);
    inventory.skills.retain(|s| s.0 != 220 && s.0 != 218);
    inventory.skills.extend([(220, 3), (218, 7)]);
    inventory.direct.clear();

    let cube = belt(&mut loot, *b"box ", 0);
    let out = drink_at(&mut loot, cube, &mut v, &mut states, &rules, 100);
    let mut p = vec![0x7C, 4];
    p.extend(cube.to_le_bytes());
    let expected = vec![
        vec![0x77, 0x15],
        stack::update_item_skill(0, PLAYER, 220, 0),
        stack::update_item_skill(0, PLAYER, 218, 0),
        stack::update_item_skill(0, PLAYER, 220, 5),
        stack::clear_spell_icon(cube),
        p,
    ];
    assert_eq!(out.packets, expected);
    let skills = &loot.inventory(0).skills;
    assert!(skills.contains(&(220, 5)) && skills.contains(&(218, 0)), "{skills:?}");
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// Picking up a ground scroll whose type already occupies a first-row belt cell stacks it into
/// that belt column, marks the inventory for refresh, and sends the 0x22 item skill update.
/// Without a matching column it falls through to the inventory grid, and a non-full matching tome
/// still takes priority.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_ground_scroll_auto_belts_into_matching_column_and_updates_skill() {
    use super::equip::body;
    use super::pickup::UPDATE_PUT_IN_BELT;

    let data = installed();
    let mut loot = Loot::new(Arc::clone(&data), SEED);
    let mut map = area();
    let p = picker();

    // Equip a Sash (8 belt slots) so columns 0..3 have a second row at slots 4..7.
    let sash = loot.place(&mut map, *b"lbl ", (100, 100), ROOM, true, None).unwrap();
    let idx = loot.find(sash).unwrap();
    let mut sash_item = loot.take_from_ground(&mut map, idx);
    sash_item.place_on_body(body::BELT);
    loot.inventory(0).items.push(sash_item);
    loot.deleted.clear();

    // Seed belt slot 0 with a Town Portal scroll (skill 219) and slot 1 with an Identify scroll (skill 217).
    let tp0 = belt(&mut loot, *b"tsc ", 0);
    let id0 = belt(&mut loot, *b"isc ", 1);
    for guid in [tp0, id0] {
        let item = loot.inventory(0).items.iter().find(|i| i.guid == guid).unwrap().clone();
        let mut unported = Vec::new();
        loot.inventory(0).update_item_skill(&data.tables, &data.skill_rules, PLAYER, true, &item, &mut unported);
        assert!(unported.is_empty(), "{unported:?}");
    }
    loot.inventory(0).direct.clear();
    loot.end_frame();

    // Ground Town Portal scroll stacks into belt slot 4 and sends 0x22 for skill 219 quantity 2.
    let tp1 = loot.place(&mut map, *b"tsc ", (101, 100), ROOM, true, None).unwrap();
    assert_eq!(loot.interact(&mut map, 0, &p, 4, tp1, false, &open), Status::Ok);
    assert!(loot.find(tp1).is_none());
    {
        let inv = loot.inventory(0);
        let item = inv.items.iter().find(|i| i.guid == tp1).expect("auto-belted tp scroll");
        assert_eq!((item.mode, item.page, item.pos), (mode::BELT, PAGE_NONE, (4, 0)));
        assert_eq!(inv.updates, vec![(tp1, UPDATE_PUT_IN_BELT)]);
        assert!(inv.refresh);
        assert!(inv.skills.contains(&(219, 2)), "{:?}", inv.skills);
        assert_eq!(inv.direct, vec![stack::update_item_skill(0, PLAYER, 219, 2)]);
    }
    loot.inventory(0).direct.clear();
    loot.end_frame();

    // Ground Identify scroll stacks into belt slot 5 and sends 0x22 for skill 217 quantity 2.
    let id1 = loot.place(&mut map, *b"isc ", (101, 100), ROOM, true, None).unwrap();
    assert_eq!(loot.interact(&mut map, 0, &p, 4, id1, false, &open), Status::Ok);
    {
        let inv = loot.inventory(0);
        let item = inv.items.iter().find(|i| i.guid == id1).expect("auto-belted id scroll");
        assert_eq!((item.mode, item.page, item.pos), (mode::BELT, PAGE_NONE, (5, 0)));
        assert_eq!(inv.updates, vec![(id1, UPDATE_PUT_IN_BELT)]);
        assert!(inv.refresh);
        assert!(inv.skills.contains(&(217, 2)), "{:?}", inv.skills);
        assert_eq!(inv.direct, vec![stack::update_item_skill(0, PLAYER, 217, 2)]);
    }
    loot.inventory(0).direct.clear();
    loot.end_frame();

    // Without a matching first-row belt column, a ground scroll goes to the inventory grid instead.
    let mut loot2 = Loot::new(Arc::clone(&data), SEED);
    let mut map2 = area();
    let tp_alone = loot2.place(&mut map2, *b"tsc ", (101, 100), ROOM, true, None).unwrap();
    assert_eq!(loot2.interact(&mut map2, 0, &p, 4, tp_alone, false, &open), Status::Ok);
    {
        let inv = loot2.inventory(0);
        let item = inv.items.iter().find(|i| i.guid == tp_alone).expect("stored tp scroll");
        assert_eq!((item.mode, item.page), (mode::CONTAINER, PAGE_INVENTORY));
        assert!(inv.skills.contains(&(219, 1)), "{:?}", inv.skills);
        assert_eq!(inv.direct, vec![stack::update_item_skill(0, PLAYER, 219, 1)]);
    }

    // With a non-full matching tome in inventory, a ground scroll still fills the tome before the belt.
    let mut loot3 = Loot::new(Arc::clone(&data), SEED);
    let mut map3 = area();
    let sash3 = loot3.place(&mut map3, *b"lbl ", (100, 100), ROOM, true, None).unwrap();
    let idx = loot3.find(sash3).unwrap();
    let mut sash3_item = loot3.take_from_ground(&mut map3, idx);
    sash3_item.place_on_body(body::BELT);
    loot3.inventory(0).items.push(sash3_item);
    let _belt_tp = belt(&mut loot3, *b"tsc ", 0);
    let tome = loot3.place(&mut map3, *b"tbk ", (99, 100), ROOM, true, None).unwrap();
    carry(&mut loot3, 0, tome, PAGE_INVENTORY, (0, 0));
    loot3.inventory(0).items.iter_mut().find(|i| i.guid == tome).unwrap().set(stat::QUANTITY, 3);
    loot3.inventory(0).direct.clear();
    loot3.end_frame();

    let tp_tome = loot3.place(&mut map3, *b"tsc ", (101, 100), ROOM, true, None).unwrap();
    assert_eq!(loot3.interact(&mut map3, 0, &p, 4, tp_tome, false, &open), Status::Ok);
    assert!(loot3.inventory(0).belt_cell(4).is_none());
    assert_eq!(loot3.inventory(0).items.iter().find(|i| i.guid == tome).unwrap().stat(stat::QUANTITY), 4);
    assert!(loot3.inventory(0).direct.contains(&stack::update_item_stats(tome, true, stat::QUANTITY, 4, 0)));
    assert!(loot.unported.is_empty() && loot2.unported.is_empty() && loot3.unported.is_empty());
}
