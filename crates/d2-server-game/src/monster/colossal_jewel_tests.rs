//! Native jewel rolls through the cursor, equipment graph, hit and cast queue.

use super::*;
use crate::item::{
    affix::mod_total, drop::quality, equip::equip_action,
    generate::{Item, PAGE_NONE, drop_context, flag, mode as item_mode, stat as item_stat},
    ground::Loot, item_save_replenish_tests::make_item, native, pickup::Status,
};
use crate::live_handoff::LiveGame;
use crate::monster::defense::apply_defensive_reduction;
use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};
use std::sync::Arc;

const SWORD: u32 = 100;
const HELM: u32 = 101;

fn jewel(loot: &mut Loot, index: i32) -> Item {
    let class = loot.data.tables.class_from_code(code(b"cjw")).unwrap();
    let roll = drop_context(class, quality::UNIQUE, index + 1, 0, 745, 110, (100, 100), true, 2);
    let mut item = loot.generate_ground_item(&roll).unwrap();
    assert_eq!((item.quality, item.file_index), (quality::UNIQUE, index));
    item.flags |= flag::IDENTIFIED;
    item.mode = item_mode::CURSOR;
    item
}

fn insert(cursor_item_id: u32, item_id: u32) -> Vec<u8> {
    ClientMessage::InsertSocket(c2s::InsertSocket { cursor_item_id, item_id }).encode()
}

fn gear(data: &Arc<LootData>) -> Loot {
    let mut loot = Loot::new(data.clone(), 42);
    loot.set_native_inventory_owner(0, 0, 3).unwrap();
    let inv = loot.inventory(0);
    inv.native = true;
    inv.primary_weapon = Some(SWORD);
    for (guid, code, loc) in [(SWORD, b"crs ", 4), (HELM, b"cap ", 1)] {
        let mut item = make_item(&data.tables, guid, code, item_mode::EQUIPMENT, PAGE_NONE, loc);
        item.flags |= flag::SOCKETED;
        item.set(item_stat::ITEM_NUMSOCKETS, 2);
        inv.items.push(item);
    }
    loot
}

fn eligibility(data: &Arc<LootData>, combat: &CombatRules) {
    let mut loot = gear(data);
    let mut first = jewel(&mut loot, 420);
    let command = insert(first.guid, SWORD);
    first.flags &= !flag::IDENTIFIED;
    loot.inventory(0).items.push(first);
    assert_eq!(loot.socket_item(0, &command, false), Status::Ok);
    assert!(loot.inventory(0).items[0].socketed.is_empty());
    loot.inventory(0).items[2].flags |= flag::IDENTIFIED;
    loot.set_native_inventory_owner(0, 0, 2).unwrap();
    assert_eq!(loot.socket_item(0, &command, false), Status::Ok);
    assert!(loot.inventory(0).items[0].socketed.is_empty());
    loot.set_native_inventory_owner(0, 0, 3).unwrap();
    assert_eq!(loot.socket_item(0, &command, false), Status::Ok);
    let second = jewel(&mut loot, 425);
    let id = second.guid;
    loot.inventory(0).items.push(second);
    for target in [SWORD, HELM] {
        assert_eq!(loot.socket_item(0, &insert(id, target), false), Status::Ok);
        assert_eq!(loot.inventory(0).items.len(), 3);
    }
    let helm = &mut loot.inventory(0).items[1];
    helm.mode = item_mode::CONTAINER;
    helm.body_loc = 0;
    helm.page = 0;
    assert_eq!(loot.socket_item(0, &insert(id, HELM), false), Status::Ok);
    let items = &loot.inventory(0).items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].socketed[0].file_index, 420);
    assert_eq!(items[1].socketed[0].file_index, 425);
    let mut wearer = crate::item::equip::Wearer {
        class_id: 0, level: 74, strength: 60, dexterity: 25, weapon_req_percent: 0, expansion: true,
    };
    assert_eq!(equip_action(&data.tables, 1, &items[1], &[], &wearer), 0);
    wearer.level = 75;
    assert_eq!(equip_action(&data.tables, 1, &items[1], &[], &wearer), 1);
    assert_eq!(equip_action(&data.tables, 1, &items[1], items, &wearer), 0);
    let mut previous = items[1].clone();
    previous.place_on_body(1);
    assert_eq!(equip_action(&data.tables, 1, &items[1], std::slice::from_ref(&previous), &wearer), 5);

    // On admission the roots are placed before their socket records arrive.
    let saved = [&items[0], &previous].map(|i| native::snapshot(&data.tables, i).unwrap());
    let mut restored = Loot::new(data.clone(), 9);
    restored.set_native_inventory_owner(0, 0, 3).unwrap();
    restored.inventory(0).native = true;
    restored.restore_loaded(0, &saved.each_ref().map(|record| record.tree()), 0, ARCHER_GUID);
    let items = &mut restored.inventory(0).items;
    assert_eq!(items[0].socketed[0].file_index, 420);
    assert!(items[1].socketed.is_empty());
    assert!(native::bind(&data.tables, items, &saved).is_err());

    // A hireling has a separate allowance. Its own second item is rejected.
    let merc = crate::item::hireling::merc_class::IRON_WOLF;
    let live = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    let rules = combat.summon.classes.as_ref().unwrap().rules(merc, live).unwrap();
    let game = Game { clients: vec![placed_archer()], ..Default::default() };
    let spawn = SpawnSpec { guid: 30, x: 104, y: 100, seed: (17, 666), room: 1, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &[archer_spec()], &[spawn]);
    area.st.combat.rules = Some(combat.clone());
    let worn = loot.restore_hireling_items(0, 30, &[saved[1].tree(), saved[0].tree()], None);
    assert_eq!(worn.len(), 1);
    area.st.loot = Some(loot);
    area.with_ctx(|ctx| {
        ctx.um(1).set(stat::STRENGTH, 60);
        ctx.um(1).set(stat::DEXTERITY, 25);
        for (level, count) in [(75, 2), (74, 0), (75, 2)] {
            ctx.um(1).set(stat::LEVEL, level);
            ctx.recalc_hireling_inventory(1).unwrap();
            let events = &ctx.st.combat.sorc.unit_events[&1];
            assert_eq!(events.iter().filter(|e| e.func == 21 && e.skill == (201 << 16 | 387 << 6 | 25)).count(), count);
        }
    });
}

fn check_jewel(data: &Arc<LootData>, combat: &CombatRules, arms: &Arms, index: i32) {
    let (skill, level, bonus, pierce, resistance, min, max) = match index {
        420 => (68, 25, 332, 336, 45, 975, 975),
        421 => (235, 25, 330, 334, 41, 1, 75),
        422 => (40, 25, 331, 335, 43, 10, 30),
        423 => (46, 25, 329, 333, 39, 20, 60),
        424 => (267, 15, 17, 366, 36, 10, 30),
        425 => (387, 25, 357, 358, 37, 15, 35),
        _ => unreachable!(),
    };
    let mut loot = gear(data);
    let filler = jewel(&mut loot, index);
    let command = insert(filler.guid, SWORD);
    let pct = mod_total(&filler, bonus);
    let penetration = mod_total(&filler, pierce);
    assert!((5..=10).contains(&penetration));
    loot.inventory(0).items.push(filler);
    let mut owner = placed_archer();
    owner.room = Some(0);
    owner.level = if index == 420 { 74 } else { 75 };
    let mut observer = observer_client(0xffff).client;
    observer.room = owner.room;
    let mut game = Game { clients: vec![owner, observer], ..Default::default() };
    let live = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    let rules = combat.summon.classes.as_ref().unwrap().rules(5, live).unwrap();
    let players = [PlayerSpec { strength: 60, ..archer_spec() }, observer_spec()];
    let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (17, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &players, &[zombie]);
    area.st.combat.rules = Some(combat.clone());
    area.st.combat.arms.insert(0, arms.clone());
    area.st.loot = Some(loot);
    item_bridge::sync_arms(&mut area.st, 0);
    assert_eq!(area.move_item(&mut game, 0, &command), Some(Status::Ok));
    if index == 420 {
        // The socket raises the requirement immediately, even on a worn sword.
        assert_eq!(area.st.units[0].stat(pierce), 0);
        assert!(item_bridge::sync_loaded_equipment(&mut area.st, 0, 0));
        assert_eq!(area.st.units[0].stat(pierce), 0);
        game.clients[0].level = 75;
        area.st.units[0].set(stat::LEVEL, 75);
        assert!(item_bridge::sync_loaded_equipment(&mut area.st, 0, 0));
        item_bridge::sync_arms(&mut area.st, 0);
    }
    let player = &area.st.units[0];
    assert_eq!(player.stat(pierce), penetration);
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stats[&pierce], penetration);
    for (id, range) in [(79, 25..=50), (80, 15..=35), (85, 3..=5)] {
        assert!(range.contains(&player.stat(id)));
    }
    let base = if index == 424 {
        // Enhanced damage modifies the weapon base before flat damage.
        assert!((30..=50).contains(&pct));
        let low = 5 + 5 * pct / 100 + min;
        assert_eq!((player.stat(21), player.stat(22)), (low, 15 + 15 * pct / 100 + max));
        assert_eq!((player.stat(17), player.stat(18)), (0, 0));
        (low << 8) * 160 / 100
    } else {
        assert!((5..=10).contains(&pct));
        assert_eq!(player.stat(bonus), pct);
        let id = [57, 50, 54, 48, 21, 52][(index - 420) as usize];
        assert_eq!((player.stat(id), player.stat(id + 1)), (min, max));
        let low = if index == 420 { min } else { min << 8 };
        low + low * pct / 100
    };
    let value = |d: &Damage| [d.pois, d.ltng, d.cold, d.fire, d.phys, d.mag][(index - 420) as usize];
    area.with_ctx(|ctx| {
        ctx.um(0).seed = Seed::from_words(0, 0);
        ctx.um(2).set(resistance, 50);
        let mut hit = Damage::default();
        damage::calculate_offensive_damage(ctx, 0, 2, &mut hit, 0, 128);
        assert_eq!(value(&hit), base, "unique {index}");
        apply_defensive_reduction(ctx, 0, 2, &mut hit);
        assert_eq!(value(&hit), base * (50 + penetration) / 100);
    });

    let packed = (201 << 16) | (skill << 6) | level;
    assert_eq!(area.st.units[0].item_stats[&(packed as u32)], 1);
    let events = &area.st.combat.sorc.unit_events[&0];
    for kind in [1, 2] {
        assert_eq!(events.iter().filter(|e| e.kind == kind && e.func == 21 && e.skill == packed).count(), 1);
    }
    let mana = area.st.units[0].stat(cstat::MANA);
    area.st.units[0].queue.clear();
    area.with_ctx(|ctx| {
        let mut hit = Damage { result_flags: 5, ..Damage::default() };
        ctx.um(0).seed = Seed::from_words(0, 1);
        ctx.dispatch_sorc_events(2, 0, skill_sor::Other::Unit(2), Some(&mut hit));
        assert!(ctx.u(0).queue.is_empty());
        ctx.um(0).seed = Seed::from_words(0, 100);
        ctx.dispatch_sorc_events(1, 0, skill_sor::Other::Unit(2), Some(&mut hit));
    });
    let owner = &area.st.units[0];
    assert_eq!(owner.stat(cstat::MANA), mana);
    assert!(owner.state(combat.skills[skill as usize].aurastate as u32));
    let expected = ServerMessage::Cast(CastPacket::OnUnit {
        queued: true, unit_type: 0, unit_id: ARCHER_GUID, skill: skill as u16, level: level as u8,
        target_type: 1, target_id: ZOMBIE_GUID, item_effect: 0,
    });
    for recipient in [0, 1] {
        let packets = player_parts(&area.st, &game, recipient, owner).queue;
        assert_eq!(packets.iter().filter(|p| ServerMessage::decode(p).ok().as_ref() == Some(&expected)).count(), 1);
    }
    let remove = ClientMessage::PickupBodyItem(c2s::PickupBodyItem { body_loc: 4 }).encode();
    assert_eq!(area.move_item(&mut game, 0, &remove), Some(Status::Ok));
    assert_eq!(area.st.units[0].stat(pierce), 0);
    assert!(!area.st.combat.sorc.unit_events[&0].iter().any(|e| e.skill == packed));
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_colossal_jewel_socket_damage_and_gethit() {
    let mut checked = false;
    for paths in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"].into_iter().filter_map(env::var_os) {
        for root in env::split_paths(&paths) {
            let mut source = crate::data_source::DataSource::open_native_d2r(&root).unwrap();
            let data = Arc::new(LootData::load(&mut source).unwrap());
            let (combat, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
            eligibility(&data, &combat);
            let bytes = source.read_gameplay(ANIMDATA_MEMBER).unwrap().unwrap().bytes;
            let anim = AnimData::parse_for(&bytes, crate::player_classes::PlayerClasses::RotW).unwrap();
            let arms = ctables::arms(&anim, 0, None, None);
            for index in 420..=425 {
                check_jewel(&data, &combat, &arms, index);
            }
            checked = true;
        }
    }
    assert!(checked, "set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
}
