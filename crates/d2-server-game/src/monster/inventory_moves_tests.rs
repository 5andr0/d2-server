//! Inventory reloads, cursor and equipment moves, and corpse items. Decode item packets with
//! `d2_items::items`.

use std::sync::{Arc, OnceLock};

use d2_items::items::{self as wire, BodyLoc, ItemAction, ItemMode};

use super::*;
use crate::item::generate::{Item, flag, mode as imode};
use crate::item::ground::Loot;
use crate::item::pickup::{PAGE_INVENTORY, Status};
use crate::monster::encounter::LootConfig;
use crate::monster::live::combat::item_bridge::{self, PlayerAnim};

pub(super) const LOOT_SEED: u32 = 0x00C0_FFEE;
const POISON_JAVELIN: u16 = 15;
/// Item flags for removal, addition, pickup and server ownership.
pub(super) const REMOVED: u32 = 0x20;
pub(super) const ADDED: u32 = 0x40;
pub(super) const TAKEN: u32 = 0x80;
pub(super) const SERVER: u32 = 0x8_0000;

pub(super) fn loot_data() -> Arc<LootData> {
    static DATA: OnceLock<Arc<LootData>> = OnceLock::new();
    Arc::clone(DATA.get_or_init(|| {
        let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        Arc::new(LootData::load(&mut archives).unwrap())
    }))
}

pub(super) fn player_anim() -> PlayerAnim {
    static ANIM: OnceLock<Arc<AnimData>> = OnceLock::new();
    PlayerAnim(Arc::clone(ANIM.get_or_init(|| {
        let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        Arc::new(AnimData::parse(&archives.read(ANIMDATA_MEMBER).unwrap().unwrap().bytes).unwrap())
    })))
}

/// A normal `code` item generated on the area's item stream and handed to client 0's player
/// (no ground packet): `place` sets mode, page, body location and position.
pub(super) fn carry(loot: &mut Loot, code: &[u8; 4], place: impl FnOnce(&mut Item)) -> u32 {
    let guid = loot.place(&mut crate::path::CollisionMap::default(), *code, (100, 100), 1, true, None).unwrap();
    let index = loot.find(guid).unwrap();
    let mut item = loot.items.remove(index).item;
    item.flags &= !flag::NEW;
    place(&mut item);
    // Set the primary weapon when loading an equipped arm.
    let data = Arc::clone(&loot.data);
    let inventory = loot.inventory(0);
    let placed = item.clone();
    inventory.items.push(item);
    if placed.mode == imode::EQUIPMENT {
        crate::item::stats::update_primary_weapon(&data.tables, inventory, &placed);
    }
    guid
}

pub(super) fn equipped(loc: u8) -> impl FnOnce(&mut Item) {
    move |item| {
        item.mode = imode::EQUIPMENT;
        item.body_loc = loc;
        item.pos = (0, 0);
    }
}

pub(super) fn stored(x: i32, y: i32, quantity: Option<i32>) -> impl FnOnce(&mut Item) {
    move |item| {
        item.mode = imode::CONTAINER;
        item.page = PAGE_INVENTORY;
        item.pos = (x, y);
        if let Some(q) = quantity {
            item.set(cstat::QUANTITY, q);
        }
    }
}

pub(super) fn on_cursor(quantity: Option<i32>) -> impl FnOnce(&mut Item) {
    move |item| {
        item.mode = imode::CURSOR;
        if let Some(q) = quantity {
            item.set(cstat::QUANTITY, q);
        }
    }
}

/// The combat rows, the game seed (0, 7), the Amazon's arms rebuilt from the carried items and
/// the AnimData records for the arm changes (no unit damage stats: they follow the items).
pub(super) fn install_arms(area: &mut Area) {
    let i = shared();
    area.st.combat.rules = Some(i.rules.clone());
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.player_anim = Some(player_anim());
    area.st.combat.arms.insert(0, ctables::arms(&player_anim().0, 0, None, None));
    item_bridge::sync_arms(&mut area.st, 0);
}

/// One decoded 0x9C/0x9D: (opcode, action, item, owner guid, mode, body location, flags).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Wire {
    pub(super) opcode: u8,
    pub(super) action: ItemAction,
    pub(super) item: u32,
    pub(super) owner: Option<u32>,
    pub(super) mode: Option<ItemMode>,
    pub(super) body_loc: Option<BodyLoc>,
    pub(super) flags: u32,
}

pub(super) fn item_packets(stream: &[Vec<u8>]) -> Vec<Wire> {
    stream
        .iter()
        .filter(|p| p[0] == 0x9C || p[0] == 0x9D)
        .map(|p| {
            let (decoded, len) = wire::decode_item_packet(p).unwrap().expect("whole item packet");
            assert_eq!(len, p.len(), "{p:02x?}");
            let body_loc = match decoded.item.location {
                Some(wire::ItemLocation::Stored { body_loc, .. }) => Some(body_loc),
                _ => None,
            };
            Wire {
                opcode: decoded.opcode,
                action: decoded.action,
                item: decoded.item_id,
                owner: decoded.owner.map(|o| o.unit_id),
                mode: decoded.item.mode,
                body_loc,
                flags: decoded.item.flags.map_or(0, |f| f.0),
            }
        })
        .collect()
}

pub(super) fn of(stream: &[Wire], guid: u32) -> Vec<&Wire> {
    stream.iter().filter(|w| w.item == guid).collect()
}

pub(super) fn move_packet(opcode: u8, words: &[u32]) -> Vec<u8> {
    let mut p = vec![opcode];
    for w in words {
        p.extend(w.to_le_bytes());
    }
    p
}

struct Guids {
    sword: u32,
    armor: u32,
    first: u32,
    second: u32,
}

pub(super) fn check_body_reveal(packets: &[Vec<u8>], corpse: u32, fresh: bool) {
    use d2_gs::{d2gs_messages::ServerMessage, movement::ServerMotion};

    let mut flags = Vec::new();
    for packet in packets {
        match ServerMessage::decode(packet) {
            Ok(ServerMessage::Motion(ServerMotion::Corpse { player_message: true, owner, corpse: id, assign })) if id == corpse => {
                assert_eq!(owner, ARCHER_GUID);
                flags.push(assign);
            }
            Ok(ServerMessage::ItemOwned(i)) if i.owner_type == 0 => assert_ne!(i.owner_id, corpse),
            Ok(ServerMessage::Relator1(u)) if u.unit_type == 0 => assert_ne!(u.unit_id, corpse),
            Ok(ServerMessage::Relator2(u)) if u.unit_type == 0 => assert_ne!(u.unit_id, corpse),
            _ => {}
        }
    }
    assert_eq!(flags, [fresh]);
}

/// An Amazon swaps her sword for javelins and stores the sword. Four throws exhaust both stacks,
/// first reloading from inventory and then re-equipping the sword. Check the owner's and observer's
/// updates after moving armor to the cursor and dying. The corpse wears the sword clone and stores
/// the armor clone in its private grid.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_reloads_reequips_and_leaves_her_items_in_the_body() {
    let data = loot_data();
    // The guids the setup draws on the item stream (the same draws on a probe).
    let mut probe = Loot::new(Arc::clone(&data), LOOT_SEED);
    let g = Guids {
        sword: carry(&mut probe, b"ssd ", |_| {}),
        armor: carry(&mut probe, b"qui ", |_| {}),
        first: carry(&mut probe, b"jav ", |_| {}),
        second: carry(&mut probe, b"jav ", |_| {}),
    };
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 200, None);
    config.frames = 230;
    let unit = config.clients[0].client.unit.as_mut().unwrap();
    unit.mana = 60 << 8;
    unit.max_mana = 60 << 8;
    config.loot = Some(LootConfig { data: Arc::clone(&data), forced_seed: LOOT_SEED, ground: Vec::new(), carried: Vec::new() });
    let mut script = logon(0, b"Archer");
    let mut commands = Vec::new();
    let mut step = |frame: u32, command: Command, packet: Vec<u8>| {
        script.extend(packet);
        commands.push((frame, command));
    };
    let mv = |opcode: u8| Command::MoveItem { client: 0, opcode };
    step(5, mv(0x1D), move_packet(0x1D, &[g.first, 4]));
    step(8, mv(0x18), move_packet(0x18, &[g.sword, 5, 0, 0]));
    let mut select = vec![0x3C];
    select.extend(POISON_JAVELIN.to_le_bytes());
    select.extend(0x8000u16.to_le_bytes());
    select.extend(u32::MAX.to_le_bytes());
    step(90, Command::SelectSkill { client: 0 }, select);
    for &frame in &ATTACKS[..4] {
        step(frame, Command::LeftSkillOnUnit { client: 0 }, move_packet(0x06, &[1, ZOMBIE_GUID]));
    }
    step(180, mv(0x1C), vec![0x1C, 3, 0]);
    step(185, mv(0x1A), move_packet(0x1A, &[g.armor, 3]));
    step(190, mv(0x1C), vec![0x1C, 3, 0]);
    commands.push((200, Command::PlayerDeath { unit: 0 }));
    config.commands = commands;
    let (sword, armor, first, second) = (g.sword, g.armor, g.first, g.second);
    let (archer, observer, report) = serve_script(config, script, move |area| {
        let loot = area.st.loot.as_mut().unwrap();
        assert_eq!(carry(loot, b"ssd ", equipped(4)), sword);
        assert_eq!(carry(loot, b"qui ", equipped(3)), armor);
        assert_eq!(carry(loot, b"jav ", on_cursor(Some(2))), first);
        assert_eq!(carry(loot, b"jav ", stored(0, 0, Some(2))), second);
        install_arms(area);
        area.st.combat.skill_levels.insert(0, [(i32::from(POISON_JAVELIN), 1)].into());
    });
    let (archer, observer) = (packets(&archer), packets(&observer));
    let (mine, seen) = (item_packets(&archer), item_packets(&observer));
    let log = format!("{:#?}\n{:#?}\n{:#?}\n{mine:#?}", report.item_moves, report.reloads, unported(&report));

    // Every move succeeded.
    assert_eq!(report.item_moves.iter().map(|m| (m.2, m.3)).collect::<Vec<_>>(), vec![
        (0x1D, Status::Ok),
        (0x18, Status::Ok),
        (0x1C, Status::Ok),
        (0x1A, Status::Ok),
        (0x1C, Status::Ok),
    ], "{log}");

    // Send changes in insertion order, with the old item before its replacement.
    let swap: Vec<_> = mine.iter().filter(|w| w.action == ItemAction::SwapBodyItem).collect();
    assert_eq!(swap.iter().map(|w| w.item).collect::<Vec<_>>(), vec![sword, first], "{log}");
    assert_eq!((swap[1].mode, swap[1].body_loc, swap[1].owner), (Some(ItemMode::Equip), Some(BodyLoc::RightArm), Some(ARCHER_GUID)), "{log}");
    assert_ne!(swap[1].flags & ADDED, 0, "{log}");
    assert_eq!(swap[0].mode, Some(ItemMode::OnCursor), "{log}");
    assert_ne!(swap[0].flags & TAKEN, 0, "{log}");
    let seen_swap: Vec<_> = seen.iter().filter(|w| w.action == ItemAction::SwapBodyItem).map(|w| w.item).collect();
    assert_eq!(seen_swap, vec![sword, first], "{seen:#?}");

    // 0x18: 0x9C action 4 to the owner only.
    let put: Vec<_> = mine.iter().filter(|w| w.opcode == 0x9C && w.action == ItemAction::PutInContainer).map(|w| w.item).collect();
    assert_eq!(put, vec![sword], "{log}");
    assert!(!seen.iter().any(|w| w.opcode == 0x9C), "{seen:#?}");

    // Each throw consumes one javelin. Track quantity separately from durability updates (stat 72).
    let durability = |p: &Vec<u8>| {
        [first, second].iter().any(|&g| (0..=255u32).any(|v| {
            let d = update_item_stats(g, true, cstat::DURABILITY, v, 0);
            p[..] == d[..usize::from(d[1])]
        }))
    };
    let (other, quantity): (Vec<_>, Vec<_>) = quantities(&archer).into_iter().partition(|p| durability(p));
    assert_eq!(quantity, [quantity_updates(first, &[1, 0]), quantity_updates(second, &[1, 0])].concat(), "{log}
{other:?}");
    assert_eq!(
        report.reloads.iter().map(|r| (r.removed, r.equipped, r.reequipped)).collect::<Vec<_>>(),
        vec![(first, Some(second), None), (second, None, Some(sword))],
        "{log}"
    );
    for stream in [&mine, &seen] {
        let body: Vec<(ItemAction, u32)> = stream
            .iter()
            .filter(|w| matches!(w.action, ItemAction::Unknown14 | ItemAction::Unequip) && w.item != armor && w.owner == Some(ARCHER_GUID))
            .map(|w| (w.action, w.item))
            .collect();
        // Each reload removes the depleted stack before equipping the replacement.
        assert_eq!(
            body,
            vec![
                (ItemAction::Unequip, first),
                (ItemAction::Unknown14, second),
                (ItemAction::Unequip, second),
                (ItemAction::Unknown14, sword),
                (ItemAction::Unequip, sword),
            ],
            "{log}\n{stream:#?}"
        );
    }
    let taken = of(&mine, first).into_iter().find(|w| w.action == ItemAction::Unequip).unwrap();
    assert_eq!((taken.mode, taken.body_loc), (Some(ItemMode::OnCursor), Some(BodyLoc::RightArm)), "{log}");
    assert_ne!(taken.flags & REMOVED, 0, "{log}");
    let reload = of(&mine, second).into_iter().find(|w| w.action == ItemAction::Unknown14).unwrap();
    assert_eq!((reload.mode, reload.body_loc), (Some(ItemMode::Equip), Some(BodyLoc::RightArm)), "{log}");
    // Each depleted stack returns the player to Neutral before the next throw.
    let neutral: Vec<u32> = report.events.iter().filter_map(|e| match *e {
        Event::Mode { frame, unit: 0, mode } if mode == pmode::NEUTRAL => Some(frame),
        _ => None,
    }).collect();
    for r in &report.reloads {
        assert!(neutral.contains(&r.frame), "neutral at {} {neutral:?}\n{log}", r.frame);
    }

    // The armor: 0x9D 8, 0x9D 6, 0x9D 8 on both streams.
    for stream in [&mine, &seen] {
        let moves: Vec<_> = of(stream, armor).iter().map(|w| (w.action, w.mode, w.body_loc)).collect();
        assert_eq!(moves, vec![
            (ItemAction::Unequip, Some(ItemMode::OnCursor), Some(BodyLoc::Torso)),
            (ItemAction::Equip, Some(ItemMode::Equip), Some(BodyLoc::Torso)),
            (ItemAction::Unequip, Some(ItemMode::OnCursor), Some(BodyLoc::Torso)),
        ], "{log}\n{stream:#?}");
    }

    // Only the owner sees the cursor clear. Both see the original sword removed.
    let destroy = {
        let mut p = vec![0x42, 0];
        p.extend(ARCHER_GUID.to_le_bytes());
        p
    };
    assert_eq!(archer.iter().filter(|p| **p == destroy).count(), 1, "{log}");
    assert!(!observer.iter().any(|p| p[0] == 0x42), "{log}");
    let corpse = report.corpses.last().expect("a body");
    for (stream, all) in [(&mine, &archer), (&seen, &observer)] {
        let last_take = stream.iter().rposition(|w| w.item == sword && w.action == ItemAction::Unequip).unwrap();
        assert_ne!(stream[last_take].flags & REMOVED, 0, "{log}");
        check_body_reveal(all, corpse.guid, true);
        let assign = all.iter().position(|p| p[0] == 0x8E).expect("0x8E");
        let init = all.iter().position(|p| p[0] == 0x59 && p[1..5] == corpse.guid.to_le_bytes()).expect("0x59 body");
        assert!(assign < init, "{log}");
    }
    // The armor's clone is in the body grid but sent to nobody.
    assert!(!mine.iter().chain(&seen).any(|w| w.opcode == 0x9C && w.action == ItemAction::PutInContainer && w.item != sword), "{log}");
    assert!(report.carried.iter().all(|c| ![sword, armor].contains(&c.1)), "{:?}", report.carried);
    assert!(report.death.drop_all.is_empty());
}

/// An area with the zombie, client 0's carried items from `items` and the arms installed.
pub(super) fn loot_area(items: &[(&[u8; 4], fn(&mut Item))]) -> (Area, Vec<u32>) {
    let mut area = area_with_zombie();
    area.st.loot = Some(Loot::new(loot_data(), LOOT_SEED));
    let loot = area.st.loot.as_mut().unwrap();
    let guids = items.iter().map(|(code, place)| carry(loot, code, place)).collect();
    install_arms(&mut area);
    (area, guids)
}

pub(super) fn run(area: &mut Area, packet: Vec<u8>) -> Status {
    let mut game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    area.move_item(&mut game, 0, &packet).unwrap()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equip_links_the_player_before_a_later_monster_walk_in_the_same_room() {
    let (mut area, ids) = loot_area(&[(b"cap ", |i| on_cursor(None)(i))]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();

    let equip = |slot| move_packet(0x1A, &[ids[0], slot]);
    assert_eq!(area.move_item(&mut game, 0, &equip(11)), Some(Status::BadData));
    assert!(game.update_list.is_empty());
    assert_eq!(area.move_item(&mut game, 0, &equip(1)), Some(Status::Ok));
    check_walk_before_inventory(area, game);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_pickup_links_the_player_before_a_later_monster_walk() {
    use crate::item::pickup::UNIT_ITEM;

    let (mut area, _) = loot_area(&[]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    let loot = area.st.loot.as_mut().unwrap();
    let guid = loot.place(&mut area.st.map, *b"cap ", (100, 101), 1, true, None).unwrap();
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
    let packets = check_walk_before_inventory(area, game);
    assert_eq!(item_packets(&packets)[0].item, guid);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_pickup_rescales_mana_only_when_socketed_cap_auto_equips() {
    use crate::item::generate::stat::ITEM_NUMSOCKETS;
    use crate::item::pickup::UNIT_ITEM;
    use d2_gs::item_commands::BodyLoc::Head;

    let partial = (9 << 8) + 1;
    for (occupied, mana) in [(false, 22 << 8), (false, partial), (true, partial)] {
        let (mut area, _) = loot_area(&[]);
        area.st.rules.expansion = false;
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        let loot = area.st.loot.as_mut().unwrap();
        if occupied {
            carry(loot, b"cap ", equipped(Head as u8));
        }
        let mut fillers = Vec::new();
        for code in [b"gcv ", b"gcb "] {
            carry(loot, code, |gem| gem.mode = imode::SOCKETED);
            fillers.push(loot.inventory(0).items.pop().unwrap());
        }
        let guid = loot.place(&mut area.st.map, *b"cap ", (100, 101), 1, false, None).unwrap();
        let index = loot.find(guid).unwrap();
        let cap = &mut loot.items[index].item;
        cap.flags |= flag::SOCKETED;
        cap.set(ITEM_NUMSOCKETS, 2);
        cap.socketed = fillers;
        loot.clear_update_data();

        let vitals = game.clients[0].unit.as_mut().unwrap();
        vitals.max_mana = 22 << 8;
        vitals.mana = mana;
        area.sync_players_in(&game);
        assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
        let inventory = area.st.loot.as_mut().unwrap().inventory(0);
        let cap = inventory.items.iter().find(|item| item.guid == guid).unwrap();
        if occupied {
            assert_eq!((cap.mode, cap.page), (imode::CONTAINER, PAGE_INVENTORY));
        } else {
            assert_eq!((cap.mode, cap.body_loc), (imode::EQUIPMENT, Head as u8));
        }

        // Keep the fractional mana through multiplication, then truncate in fixed-point units.
        let maximum = if occupied { 22 } else { 32 };
        let expected = (mana * maximum / 22, maximum << 8);
        let vitals = game.clients[0].unit.unwrap();
        assert_eq!((vitals.mana, vitals.max_mana), expected);
        assert_eq!((vitals.hitpoints, vitals.max_life), (4 << 8, 4 << 8));
        area.sync_players_in(&game);
        let player = &area.st.units[0];
        assert_eq!((player.stat(cstat::MANA), player.stat(cstat::MAXMANA)), expected);
        assert_eq!(player.base_stats()[&cstat::MAXMANA], 22 << 8);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_charm_pickup_reactivates_dependent_plate_and_rescales_mana_once() {
    use crate::item::pickup::UNIT_ITEM;

    for bonus in [1, 2] {
        let (mut area, ids) = loot_area(&[
            (b"jav ", |item| {
                equipped(4)(item);
                item.quality = 4;
                item.flags |= flag::IDENTIFIED;
                item.set(cstat::QUANTITY, 1);
                item.set(cstat::ITEM_REPLENISH_QUANTITY, 50);
                item.set(stat::STRENGTH, 2);
            }),
            (b"gth ", |item| {
                equipped(3)(item);
                item.set(cstat::MAXMANA, 25 << 8);
            }),
        ]);
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        let loot = area.st.loot.as_mut().unwrap();
        let plate_class = loot.inventory(0).items[1].class_id;
        let required = i32::from(loot.data.tables.item(plate_class).unwrap().req_str());
        let player = &mut area.st.units[0];
        player.set(stat::LEVEL, 30);
        player.set(stat::DEXTERITY, 100);
        player.set(stat::STRENGTH, required - 2);
        player.set(cstat::MAXMANA, 75 << 8);
        player.set(cstat::MANA, (50 << 8) + 1);
        crate::item::stats::sync_player(&mut area.st, 0, 0);
        area.sync_players_out(&mut game);

        let check_plate = |area: &mut Area, active: bool| {
            let inv = area.st.loot.as_mut().unwrap().inventory(0);
            let plate = &inv.items[inv.at_body_loc(3).unwrap()];
            assert_eq!(plate.guid, ids[1]);
            assert_eq!(plate.flags & flag::DISABLED == 0, active);
        };
        check_plate(&mut area, true);
        assert_eq!(area.st.units[0].stat(stat::STRENGTH), required);
        assert_eq!(game.clients[0].unit.unwrap().max_mana, 100 << 8);

        // The last throw removes the stack's strength and truncates the partial mana.
        area.with_game_ctx(Some(&mut game), |ctx| ctx.bow_decrease_quantity(0, false));
        check_plate(&mut area, false);
        assert_eq!(area.st.units[0].stat(stat::STRENGTH), required - 2);
        let vitals = game.clients[0].unit.unwrap();
        assert_eq!((vitals.mana, vitals.max_mana), (9600, 75 << 8));

        let loot = area.st.loot.as_mut().unwrap();
        let guid = loot.place(&mut area.st.map, *b"cm1 ", (100, 101), 1, true, None).unwrap();
        let index = loot.find(guid).unwrap();
        let charm = &mut loot.items[index].item;
        charm.flags |= flag::IDENTIFIED;
        charm.mods.clear();
        charm.set(stat::STRENGTH, bonus);
        loot.clear_update_data();
        assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        let charm = inv.items.iter().find(|item| item.guid == guid).unwrap();
        assert_eq!((charm.mode, charm.page), (imode::CONTAINER, PAGE_INVENTORY));
        assert_eq!(area.st.units[0].stat(stat::STRENGTH), required - 2 + bonus);
        check_plate(&mut area, bonus == 2);

        // Restoring the plate scales the remaining mana, without recovering the lost fraction.
        let expected = if bonus == 2 { (50 << 8, 100 << 8) } else { (9600, 75 << 8) };
        let vitals = game.clients[0].unit.unwrap();
        assert_eq!((vitals.mana, vitals.max_mana), expected);
        area.sync_players_in(&game);
        let player = &area.st.units[0];
        assert_eq!((player.stat(cstat::MANA), player.stat(cstat::MAXMANA)), expected);
        assert_eq!(player.base_stats()[&cstat::MAXMANA], 75 << 8);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_auto_equip_leaves_dependent_plate_disabled_until_charm_pickup() {
    use crate::item::generate::stat::ITEM_NUMSOCKETS;
    use crate::item::pickup::UNIT_ITEM;
    use d2_gs::item_commands::BodyLoc::Head;

    let (mut area, ids) = loot_area(&[(b"gth ", |item| {
        equipped(3)(item);
        item.flags |= flag::DISABLED;
        item.set(cstat::MAXMANA, 25 << 8);
    })]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    let loot = area.st.loot.as_mut().unwrap();
    let plate_class = loot.inventory(0).items[0].class_id;
    let required = i32::from(loot.data.tables.item(plate_class).unwrap().req_str());
    let player = &mut area.st.units[0];
    player.set(stat::LEVEL, 30);
    player.set(stat::DEXTERITY, 100);
    player.set(stat::STRENGTH, required - 3);
    player.set(cstat::MAXMANA, 75 << 8);
    player.set(cstat::MANA, 9600);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.sync_players_out(&mut game);

    let check_plate = |area: &mut Area, game: &Game, active: bool| {
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        let plate = &inv.items[inv.at_body_loc(3).unwrap()];
        assert_eq!(plate.guid, ids[0]);
        assert_eq!(plate.flags & flag::DISABLED == 0, active);
        let expected = if active { (50 << 8, 100 << 8) } else { (9600, 75 << 8) };
        let vitals = game.clients[0].unit.unwrap();
        assert_eq!((vitals.mana, vitals.max_mana), expected);
    };
    check_plate(&mut area, &game, false);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), required - 3);

    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.inventory(0).at_body_loc(Head as u8).is_none());
    carry(loot, b"gcv ", |gem| gem.mode = imode::SOCKETED);
    let gem = loot.inventory(0).items.pop().unwrap();
    let guid = loot.place(&mut area.st.map, *b"cap ", (100, 101), 1, true, None).unwrap();
    let index = loot.find(guid).unwrap();
    let cap = &mut loot.items[index].item;
    cap.quality = crate::item::drop::quality::NORMAL;
    cap.flags |= flag::IDENTIFIED | flag::SOCKETED;
    cap.set(ITEM_NUMSOCKETS, 1);
    cap.socketed = vec![gem];
    loot.clear_update_data();
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inv.items[inv.at_body_loc(Head as u8).unwrap()].guid, guid);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), required);
    check_plate(&mut area, &game, false);

    // The charm triggers the equipment recheck without supplying any more strength.
    let loot = area.st.loot.as_mut().unwrap();
    let guid = loot.place(&mut area.st.map, *b"cm1 ", (100, 101), 1, true, None).unwrap();
    let index = loot.find(guid).unwrap();
    let charm = &mut loot.items[index].item;
    charm.flags |= flag::IDENTIFIED;
    charm.mods.clear();
    charm.set(stat::DEXTERITY, 1);
    loot.clear_update_data();
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
    assert_eq!(area.st.units[0].stat(stat::DEXTERITY), 101);
    assert_eq!(area.st.units[0].stat(stat::STRENGTH), required);
    check_plate(&mut area, &game, true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equipped_quest_removal_links_the_player_before_a_later_monster_walk() {
    use crate::quest::code;

    let (mut area, ids) = loot_area(&[(b"hfh ", |i| equipped(4)(i)), (b"mss ", |i| on_cursor(None)(i))]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();

    // A held item blocks the unequip. Clearing the cursor sends only a direct update.
    area.remove_quest_item(&mut game, 0, code(b"hfh "));
    assert!(game.update_list.is_empty());
    area.remove_quest_item(&mut game, 0, code(b"mss "));
    assert!(game.update_list.is_empty());
    area.remove_quest_item(&mut game, 0, code(b"hfh "));
    let packets = check_walk_before_inventory(area, game);
    let items = item_packets(&packets);
    assert_eq!(items.len(), 1);
    assert_eq!((items[0].item, items[0].action), (ids[0], ItemAction::Unequip));
    assert_ne!(items[0].flags & REMOVED, 0);
}

fn check_walk_before_inventory(mut area: Area, mut game: Game) -> Vec<Vec<u8>> {
    use crate::egress::frame;

    assert_eq!(game.update_list, [0]);

    area.with_ctx(|ctx| {
        ctx.um(1).target = None;
        ctx.set_anim_mode(1, mode::WALK);
    });
    let mark = frame::link_mark(&game);
    area.link_dirty_units(&mut game);
    assert_eq!(game.update_list, [0]);
    area.send_unit_updates(&mut game, 0, mark, &mut |_, _, _, _| Vec::new());
    let packets = split_packets(&game.clients[0].queue.chain().concat());
    let order: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x67 | 0x9D | 0x47 | 0x48)).collect();
    assert_eq!(order, [0x67, 0x9D, 0x47, 0x48]);
    packets
}

/// The departing stack's dexterity must be gone when the spare's requirements are checked.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn depleted_stack_cannot_qualify_its_replacement() {
    let (mut area, ids) = loot_area(&[
        (b"tsp ", |i| {
            equipped(4)(i);
            i.set(cstat::QUANTITY, 0);
            i.set(stat::DEXTERITY, 80);
        }),
        (b"tsp ", |i| stored(0, 0, Some(10))(i)),
    ]);
    let unit = &mut area.st.units[0];
    unit.set(stat::LEVEL, 30);
    unit.set(stat::STRENGTH, 100);
    unit.set(stat::DEXTERITY, 25);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert_eq!(area.st.units[0].stat(stat::DEXTERITY), 105);
    assert!(area.st.combat.arms[&0].weapon.as_ref().unwrap().profile.reload);
    area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
    assert_eq!(area.st.units[0].stat(stat::DEXTERITY), 25);
    assert!(area.st.combat.arms[&0].weapon.is_none());
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inv.removed[0].guid, ids[0]);
    assert_eq!((inv.items[0].guid, inv.items[0].mode), (ids[1], imode::CONTAINER));
    assert!(!inv.validate_skills);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn throwable_stat_holder_zeroes_the_carried_quantity_without_removal() {
    let (mut area, ids) = loot_area(&[(b"jav ", |i| {
        equipped(4)(i);
        i.set(cstat::ITEM_THROWABLE, 1);
        i.set(cstat::QUANTITY, -1);
    })]);
    area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 0);
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!((inv.items[0].guid, inv.items[0].stat(cstat::QUANTITY)), (ids[0], 0));
    assert!(inv.removed.is_empty());
    assert!(area.st.combat.direct.is_empty());
}

/// Removing the quiver temporarily invalidates both Multiple Shot selections. Only a
/// successful reload allows the player and item versions to be selected again.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quiver_reload_restores_eligible_hands_in_order() {
    use crate::item::skill_select::{self, Hand, OWN};
    const MULTIPLE_SHOT: i32 = 12;
    const FIRE_BOLT: i32 = 36;
    let fallback = Hand { skill: FIRE_BOLT, owner: OWN };
    let selected = Hand { skill: MULTIPLE_SHOT, owner: OWN };
    let packet = |left, hand: Hand| (0usize, skill_select::set_skill_packet(0, ARCHER_GUID, left, hand.skill, hand.owner));
    for (spare, level, grant) in [(true, 1, true), (false, 1, true), (true, 0, true), (true, 1, false)] {
        let (mut area, ids) = loot_area(&[
            (b"sbw ", |i| equipped(4)(i)),
            (b"aqv ", |i| {
                equipped(5)(i);
                i.set(cstat::QUANTITY, 0);
            }),
        ]);
        let charged = Hand { skill: MULTIPLE_SHOT, owner: ids[0] };
        let loot = area.st.loot.as_mut().unwrap();
        if spare {
            carry(loot, b"aqv ", stored(0, 0, Some(10)));
        }
        let inv = loot.inventory(0);
        if grant {
            let layer = ((MULTIPLE_SHOT as u32) << 6) | 1;
            let key = (item_charges::STAT_ITEM_CHARGED_SKILL << 16) | layer;
            inv.items[0].mods.push(crate::item::affix::ModList { state: 0, flags: 0x40, stats: vec![(key, (5 << 8) | 2)] });
        }
        inv.hands.left_data = fallback;
        inv.hands.right_data = fallback;
        inv.hands.left = selected;
        inv.hands.right = charged;
        area.st.combat.skill_levels.insert(0, [(MULTIPLE_SHOT, level), (FIRE_BOLT, 1)].into());
        area.st.units[0].set(cstat::MANA, 0);
        skill_select::apply_selection(&mut area.st, 0);
        area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
        let mut expected = vec![packet(true, fallback), packet(false, fallback)];
        let left = if spare && level > 0 { selected } else { fallback };
        let right = if spare && grant { charged } else { fallback };
        if left == selected {
            expected.push(packet(true, selected));
        }
        if right == charged {
            expected.push(packet(false, charged));
        }
        assert_eq!(area.st.combat.direct, expected, "spare={spare}, level={level}, grant={grant}");
        assert_eq!((area.st.combat.left_skill[&0], area.st.combat.right_skill[&0]), (left.skill, right.skill));
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        assert_eq!((inv.hands.left, inv.hands.right), (left, right));
        assert_eq!((inv.hands.left_data, inv.hands.right_data), (fallback, fallback));
        assert!(!inv.validate_skills);
        area.st.combat.direct.clear();
        area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
        assert!(area.st.combat.direct.is_empty());
    }
}

/// Check size, target, slot and storage errors. Equipping a two-handed staff in the right arm moves
/// the shield to the cursor without a separate update. No weapon was equipped, so there is no
/// remembered weapon. Reject non-arm swap slots.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn body_moves_answer_like_the_handlers() {
    let (mut area, g) = loot_area(&[(b"sst ", |i| on_cursor(None)(i)), (b"buc ", |i| equipped(5)(i)), (b"jav ", |i| stored(0, 0, Some(5))(i))]);
    let (staff, buckler, _) = (g[0], g[1], g[2]);
    assert_eq!(run(&mut area, move_packet(0x1A, &[staff])), Status::BadParams, "size");
    assert_eq!(run(&mut area, move_packet(0x1A, &[0x7777, 4])), Status::BadTarget);
    assert_eq!(run(&mut area, move_packet(0x1A, &[staff, 11])), Status::BadData);
    assert_eq!(run(&mut area, move_packet(0x1D, &[staff, 4])), Status::BadTarget, "empty right arm");
    assert_eq!(run(&mut area, vec![0x1C, 0, 0]), Status::BadData);
    // With an item on the cursor, stash access outside town is invalid and buffer 1 is unused.
    assert_eq!(run(&mut area, move_packet(0x18, &[staff, 0, 0, 4])), Status::BadParams, "stash buffer outside town");
    assert_eq!(run(&mut area, move_packet(0x18, &[staff, 0, 0, 1])), Status::BadData, "buffer 1");
    assert_eq!(run(&mut area, move_packet(0x18, &[staff, 0, 0, 0])), Status::BadParams, "occupied cell");
    assert_eq!(run(&mut area, move_packet(0x1B, &[staff, 3])), Status::BadParams, "not an arm");
    let loot = area.st.loot.as_mut().unwrap();
    loot.end_frame();
    assert_eq!(run(&mut area, move_packet(0x1B, &[staff, 4])), Status::Ok);
    let loot = area.st.loot.as_ref().unwrap();
    let inventory = loot.inventories.iter().find(|i| i.client == 0).unwrap();
    assert_eq!(inventory.updates, vec![(staff, crate::item::body::UPDATE_EXCHANGE_OPPOSITE)]);
    let hand = inventory.items.iter().find(|i| i.mode == imode::CURSOR).unwrap();
    assert_eq!(hand.guid, buckler);
    let arms = &area.st.combat.arms[&0];
    assert_eq!(arms.weapon.as_ref().map(|w| w.guid), Some(staff));
    assert!(arms.other.is_none());
    assert_eq!(inventory.weapon_guid, None);

    // Clone the buckler into the corpse grid before equipping the staff. Both clones
    // start with SERVER and without pending removal or creation flags.
    let loot = area.st.loot.as_mut().unwrap();
    loot.end_frame();
    let out = loot.create_corpse_items(&mut crate::path::CollisionMap::default(), 0, ARCHER_GUID, 0, 0x55, (100, 100), None, 0);
    assert_eq!(out.in_body.iter().map(|&(o, _, loc)| (o, loc)).collect::<Vec<_>>(), vec![(buckler, 0), (staff, 4)]);
    assert!(out.dropped.is_empty());
    let body = &loot.corpses.last().unwrap().inventory;
    for &(_, clone, loc) in &out.in_body {
        let item = body.items.iter().find(|i| i.guid == clone).unwrap();
        assert_eq!(item.flags & (SERVER | REMOVED | flag::NEW), SERVER);
        let update = if loc == 0 { crate::item::pickup::UPDATE_PUT_IN_CONTAINER } else { crate::item::pickup::UPDATE_EQUIPPED };
        assert!(body.updates.contains(&(clone, update)));
    }
    let inventory = loot.inventories.iter().find(|i| i.client == 0).unwrap();
    assert_eq!(inventory.updates, vec![(staff, crate::item::body::UPDATE_TAKEN)]);
    assert!(inventory.items.iter().all(|i| i.mode == imode::CONTAINER), "only the stored javelins stay");
    assert_eq!(inventory.direct, vec![[vec![0x42, 0], ARCHER_GUID.to_le_bytes().to_vec()].concat()]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ground_scroll_auto_belt_sends_skill_update_and_belt_refresh() {
    use crate::egress::frame;
    use crate::item::generate::PAGE_NONE;
    use crate::item::pickup::UNIT_ITEM;
    use crate::item::stack;

    let (mut area, ids) = loot_area(&[
        (b"lbl ", |i| equipped(8)(i)),
        (b"tsc ", |i| {
            i.mode = imode::BELT;
            i.page = PAGE_NONE;
            i.pos = (0, 0);
        }),
    ]);
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    area.st.init_mark = area.st.units.len();
    {
        let loot = area.st.loot.as_mut().unwrap();
        let data = Arc::clone(&loot.data);
        let first = loot.inventory(0).items.iter().find(|i| i.guid == ids[1]).unwrap().clone();
        let mut unported = Vec::new();
        loot.inventory(0).update_item_skill(&data.tables, &data.skill_rules, ARCHER_GUID, true, &first, &mut unported);
        assert!(unported.is_empty(), "{unported:?}");
        loot.inventory(0).direct.clear();
        loot.clear_update_data();
    }

    let ground_tp = area.st.loot.as_mut().unwrap().place(&mut area.st.map, *b"tsc ", (100, 101), 1, true, None).unwrap();
    area.clear_update_data();
    let mark = frame::link_mark(&game);
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), ground_tp, false), Some(Status::Ok));
    area.send_unit_updates(&mut game, 0, mark, &mut |_, _, _, _| Vec::new());

    let packets = split_packets(&game.clients[0].queue.chain().concat());
    let expected_skill = stack::update_item_skill(0, ARCHER_GUID, 219, 2);
    let skill_pos = packets.iter().position(|p| p == &expected_skill).expect("immediate 0x22 scroll skill update");
    let belt_pos = packets
        .iter()
        .position(|p| {
            p.first() == Some(&0x9C)
                && wire::decode_item_packet(p).ok().flatten().is_some_and(|(m, _)| {
                    m.item_id == ground_tp
                        && m.action == ItemAction::PutInBelt
                        && m.item.mode == Some(ItemMode::InBelt)
                        && matches!(m.item.location, Some(wire::ItemLocation::Stored { x: 4, y: 0, page: None, .. }))
                })
        })
        .expect("0x9C PutInBelt at slot 4");
    let rel1_pos = packets.iter().position(|p| p.first() == Some(&0x47)).expect("0x47 inventory refresh");
    let rel2_pos = packets.iter().position(|p| p.first() == Some(&0x48)).expect("0x48 inventory refresh");
    assert!(skill_pos < belt_pos && belt_pos < rel1_pos && rel1_pos < rel2_pos, "{packets:02x?}");
    let inv = area.st.loot.as_mut().unwrap().inventory(0);
    assert!(inv.skills.contains(&(219, 2)), "{:?}", inv.skills);
}
