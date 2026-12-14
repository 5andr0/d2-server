//! Quest gems created on the ground during Andariel's death.

use super::*;
use crate::item::{drop::quality, ground::Loot};
use crate::quest::{Quests, int};

const ANDARIEL: i32 = 156;
const CATACOMBS_4: i32 = 37;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn andariel_completion_sound_uses_the_first_player_link_in_the_kill_frame() {
    use crate::egress::frame;
    use crate::quest::{Request, qs, real};

    let rules = mon_skill_tests::installed_rules(ANDARIEL);
    let data = inventory_moves::loot_data();
    for already_linked in [false, true] {
        let mut game = Game { clients: vec![placed_archer(), observer_client(u16::MAX).client], ..Default::default() };
        for client in &mut game.clients {
            client.room = Some(0);
        }
        let boss = SpawnSpec {
            guid: 77, x: 108, y: 100, seed: (7, 666), room: 0, class: Some(ANDARIEL),
            creation_level: Some(crate::monster::live::CreationLevel { id: CATACOMBS_4, ..Default::default() }),
        };
        let mut area = Area::new(rules.clone(), &game, &[archer_spec(), observer_spec()], &[]);
        area.st.combat.rules = Some(installed_combat_rules());
        area.add_spawns(&game, &[boss], 2);
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();
        let id = area.with_ctx(|ctx| ctx.find_monster(boss.guid)).unwrap();
        area.st.combat.summon.set_flag(id, summon::uflag::NOXP | summon::uflag::NOTC, true);
        area.st.loot = Some(Loot::new(data.clone(), inventory_moves::LOOT_SEED));
        let mut quests = Quests::new(0x2468_ACE1, true, 0);
        quests.room_levels.insert(0, CATACOMBS_4);
        quests.add_player(0, ARCHER_GUID, 0, u16::MAX, [0; 48]);
        let observer = quests.add_player(1, OBSERVER_GUID, 4, u16::MAX, [0; 48]);
        quests.qset(observer, real::ANDARIEL, qs::COMPLETED);
        assert!(quests.attach(boss.guid, int::ANDARIEL));
        area.set_quests(quests);

        if already_linked {
            area.attach_player_event_sound(&mut game, 0, 0x13, false);
        }
        area.with_game_ctx(Some(&mut game), |ctx| {
            ctx.um(id).set(stat::HITPOINTS, 0);
            ctx.kill_monster_by(id, Some(0), true);
        });
        let requests = &area.quests().unwrap().requests;
        assert!(requests.iter().any(|r| matches!(r, Request::SetClientStatus { client: 0, status: 1 })));
        assert!(!requests.iter().any(|r| matches!(r, Request::Sound { .. })));

        // The gems link before the completion sound. A prior player link keeps its
        // original position even when the completion replaces a broadcast sound.
        let mark = frame::link_mark(&game);
        area.link_dirty_units(&mut game);
        for viewer in 0..2 {
            area.send_unit_updates(&mut game, viewer, mark, &mut |_, _, _, _| Vec::new());
            let packets = split_packets(&game.clients[viewer].queue.chain().concat());
            let order: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x2C | 0x9C)).collect();
            if viewer == 0 {
                let expected = if already_linked { [0x9C, 0x9C, 0x9C, 0x2C] } else { [0x2C, 0x9C, 0x9C, 0x9C] };
                assert_eq!(order, expected);
                let sound = packets.iter().find(|p| p[0] == 0x2C).unwrap();
                assert_eq!(*sound, crate::world::portal::player_sound(ARCHER_GUID, 0x21));
            } else {
                assert_eq!(order, [0x9C; 3]);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn andariel_quest_gems_use_her_current_level_at_death() {
    let mut client = archer_client(u16::MAX, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let boss = SpawnSpec {
        guid: 77, x: 108, y: 100, seed: (7, 666), room: 0, class: Some(ANDARIEL),
        creation_level: Some(crate::monster::live::CreationLevel { id: CATACOMBS_4, ..Default::default() }),
    };
    let data = inventory_moves::loot_data();
    let gems = [b"gcw", b"gcv", b"sku"].map(|gem| data.tables.class_from_code(code(gem)).unwrap());
    let andariel = mon_skill_tests::installed_rules(ANDARIEL);
    let nightmare_area_level = shared().rules.sorc.level_mon_lvl[CATACOMBS_4 as usize][1][1];
    assert_ne!(andariel.class.level[1], nightmare_area_level);

    for (difficulty, changed_level) in [(0, None), (1, None), (2, None), (1, Some(56)), (1, Some(0))] {
        let rules = Rules { difficulty, ..andariel.clone() };
        let class_level = i32::from(andariel.class.level[usize::from(difficulty)]);
        let mut area = Area::new(rules, &game, &[archer_spec()], &[]);
        area.st.combat.rules = Some(installed_combat_rules());
        area.add_spawns(&game, &[boss], 1);
        let id = area.with_ctx(|ctx| ctx.find_monster(boss.guid)).unwrap();
        let monster = &mut area.st.units[id as usize];
        assert_eq!(monster.stat(stat::LEVEL), class_level);
        if let Some(level) = changed_level {
            monster.set(stat::LEVEL, level);
        }
        // Isolate the quest rewards from experience and ordinary treasure.
        area.st.combat.summon.set_flag(id, summon::uflag::NOXP | summon::uflag::NOTC, true);
        // Another system has already allocated an item outside the loot stream.
        let guids = crate::unit_guids::UnitGuids::default();
        let kind = crate::seed::streams::UnitType::Item;
        let first = guids.next(kind);
        let mut loot = Loot::new(data.clone(), inventory_moves::LOOT_SEED);
        loot.guids = Some(guids.clone());
        area.st.loot = Some(loot);
        let mut quests = Quests::new(0x2468_ACE1, true, difficulty);
        quests.add_player(0, ARCHER_GUID, 0, u16::MAX, [0; 48]);
        quests.room_levels.insert(0, CATACOMBS_4);
        assert!(quests.attach(boss.guid, int::ANDARIEL));
        area.set_quests(quests);

        assert!(area.kill_scripted(boss.guid, 0));
        let drops = &area.st.loot.as_ref().unwrap().items;
        let expected = changed_level.unwrap_or(class_level).max(1);
        assert_eq!(drops.len(), 3, "difficulty {difficulty}, expected level {expected}");
        assert_eq!(guids.last(kind), first + 3);
        for (offset, (drop, gem)) in drops.iter().zip(gems).enumerate() {
            assert_eq!(drop.item.guid, first + offset as u32 + 1);
            let actual = (drop.item.class_id, drop.item.quality, drop.item.item_level);
            assert_eq!(actual, (gem, quality::NORMAL, expected), "difficulty {difficulty}");
        }
        let (next, _, _) = area.st.loot.as_mut().unwrap().create_item_unit();
        assert_eq!(next, first + 4);
    }
}
