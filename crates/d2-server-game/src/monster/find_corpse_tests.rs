//! Corpse consumption and competing skills between the start and effect frames.

use super::*;
use crate::item::ground::Loot;
use crate::seed::streams::UnitType;
use crate::unit_guids::UnitGuids;
use skill_bar::{BarbEvent, STATE_CORPSE_NOSELECT};

const NECRO: UnitId = 0;
const BARB: UnitId = 1;
const CORPSE: UnitId = 2;
const FIND_POTION: i32 = 131;
const FIND_ITEM: i32 = 142;
const GRIM_WARD: i32 = 150;
const RAISE_SKELETON: i32 = 70;

fn corpse_game() -> Game {
    let mut necro = archer_client(u16::MAX, 0).client;
    necro.class = 2;
    necro.room = Some(0);
    let mut barb = observer_client(u16::MAX).client;
    barb.room = Some(0);
    Game { clients: vec![necro, barb], ..Default::default() }
}

fn corpse_area() -> Area {
    let game = corpse_game();
    let mut rules = monster_rules(0, [4; 3]);
    rules.states = pal_tests::installed_states().clone();
    pal_tests::apply_installed_zombie_flags(&mut rules.class);
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (7, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &[archer_spec(), observer_spec()], &[spawn]);
    area.st.combat.rules = Some(installed_combat_rules());
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.skill_levels.insert(NECRO, BTreeMap::from([(RAISE_SKELETON, 1)]));
    area.with_ctx(|ctx| ctx.kill_monster_by(CORPSE, Some(NECRO), false));
    area.st.units[CORPSE as usize].mode = mode::DEAD;
    area.st.units[BARB as usize].target = Some(CORPSE);
    area.st.units[BARB as usize].seed = Seed::from_words(0, 1);
    area.st.loot = Some(Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED));
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn both_viewers_see_raised_corpse_removal_between_pet_add_and_assignment() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    for skill in [RAISE_SKELETON, 80] {
        let mut game = corpse_game();
        game.clients[1].room = Some(1);
        game.clients[1].adjacent_rooms = vec![1, 0];
        let mut area = corpse_area();
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();
        area.st.combat.direct.clear();
        area.st.combat.skill_levels.insert(NECRO, BTreeMap::from([(skill, 1)]));
        area.st.units[CORPSE as usize].revealed.extend([0, 1]);
        area.with_ctx(|ctx| {
            ctx.um(NECRO).target = Some(CORPSE);
            assert!(ctx.nec_start(NECRO, skill, 1));
            ctx.nec_do(NECRO, skill, 1);
        });

        let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_MONSTER as u8, unit_id: ZOMBIE_GUID }).encode();
        let mark = crate::egress::frame::link_mark(&game);
        flush_direct(&mut area.st, &mut game);
        area.link_dirty_units(&mut game);
        for index in 0..2 {
            area.send_unit_updates(&mut game, index, mark, &mut |_, _, _, _| Vec::new());
            let packets = split_packets(&game.clients[index].queue.chain().concat());
            let order: Vec<_> = packets.iter().map(|p| p[0]).filter(|op| matches!(*op, 0x7A | 0x0A | 0xAC)).collect();
            assert_eq!(order, [0x7A, 0x0A, 0xAC], "skill {skill}, viewer {index}");
            assert_eq!(count(&packets, &removal), 1);
        }
        let loot = area.st.loot.as_mut().unwrap();
        assert!(loot.remove_packets(&[1]).is_empty());
        loot.end_frame();
        assert!(loot.remove_packets(&[0]).is_empty());
    }
}

fn fill_inventories(area: &mut Area) -> [(u32, Vec<u8>); 2] {
    let loot = area.st.loot.as_mut().unwrap();
    let first = inventory_moves::carry(loot, b"hp1 ", inventory_moves::stored(0, 0, None));
    let second = inventory_moves::carry(loot, b"mp1 ", inventory_moves::stored(1, 0, None));
    let mana = loot.inventory(0).items.pop().unwrap();
    loot.inventory(1).items.push(mana);
    [(0, first), (1, second)].map(|(client, guid)| {
        let saved = loot.carried_item_list(client);
        assert_eq!(&saved[..4], b"JM\x01\x00");
        (guid, saved)
    })
}

fn check_inventories(area: &mut Area, before: [(u32, Vec<u8>); 2], ground_count: usize) {
    let loot = area.st.loot.as_mut().expect("the area retains its loot");
    assert_eq!(loot.items.len(), ground_count);
    assert_eq!(loot.inventories.len(), 2);
    for (client, (guid, saved)) in before.into_iter().enumerate() {
        assert_eq!(loot.inventory(client).items[0].guid, guid);
        assert_eq!(loot.carried_item_list(client), saved);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn corpse_casts_replace_the_knockback_target_and_recheck_at_release() {
    for skill in [FIND_POTION, FIND_ITEM, GRIM_WARD] {
        for removed in [false, true] {
            let mut area = corpse_area();
            area.st.combat.set_player_skill(BARB, skill, 1);
            let arms = Arms { cast: shared().anim.record_or_default("BASCHTH"), ..Arms::default() };
            area.with_ctx(|ctx| {
                ctx.um(BARB).set(cstat::MANA, 20 << 8);
                // A cast can replace knockback while the path still points at the attacker.
                let mut path = DynamicPath::new_player(96, 104, ctx.st.map.room_at(96, 104), 2);
                path.set_target(ctx.u(NECRO).path_target_ref());
                ctx.um(BARB).path.dynamic = Some(Box::new(path));
                ctx.st.combat.knockback.insert(BARB);
                ctx.um(BARB).mode = pmode::KNOCKBACK;
                ctx.start_skill(BARB, Some(CORPSE), skill, &arms);
                assert_eq!(ctx.u(BARB).mode, pmode::CAST);
                assert_eq!(ctx.u(BARB).path.dynamic.as_ref().unwrap().target_unit.map(|t| t.id), Some(CORPSE));
                if removed {
                    ctx.um(NECRO).target = Some(CORPSE);
                    assert!(ctx.nec_start(NECRO, RAISE_SKELETON, 1));
                    ctx.nec_do(NECRO, RAISE_SKELETON, 1);
                    assert!(ctx.st.combat.summon.freed.contains(&CORPSE));
                } else {
                    ctx.set_state(CORPSE, STATE_CORPSE_NOSELECT, true);
                }
            });
            let mana = area.st.units[BARB as usize].stat(cstat::MANA);
            let seed = area.st.units[BARB as usize].seed.clone();
            let due = area.timers.pending_frame(TimerFamily::Player, &BARB, EVENT_MODE_CHANGE);
            assert!(due > area.st.frame as i32);
            area.st.frame = due as u32;
            area.dispatch_timer_families(due, &[TimerFamily::Player]);
            let caster = &area.st.units[BARB as usize];
            assert_eq!(caster.target, (!removed).then_some(CORPSE));
            assert_eq!(caster.path.dynamic.as_ref().unwrap().target_unit.map(|t| t.id), caster.target);
            assert_eq!(caster.seed, seed);
            assert_eq!(caster.stat(cstat::MANA), mana);
            assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { ok: false, .. })));
            assert!(!area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::GrimWard { .. })));
            assert!(area.st.loot.as_ref().unwrap().items.is_empty());
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn find_skills_reject_a_corpse_raised_by_another_player_after_start() {
    for skill in [FIND_POTION, FIND_ITEM] {
        let mut area = corpse_area();
        let before = fill_inventories(&mut area);
        assert!(area.with_ctx(|ctx| ctx.bar_start(BARB, skill, 20)));
        area.with_ctx(|ctx| {
            ctx.um(NECRO).target = Some(CORPSE);
            assert!(ctx.nec_start(NECRO, RAISE_SKELETON, 1));
            ctx.nec_do(NECRO, RAISE_SKELETON, 1);
        });
        assert!(area.st.combat.summon.freed.contains(&CORPSE));
        assert!(area.st.combat.summon.log.iter().any(|e| matches!(e, summon::SummonEvent::Spawn { owner: NECRO, class: 363, .. })));
        assert_eq!(area.st.units[BARB as usize].target, Some(CORPSE));
        let seed = area.st.units[BARB as usize].seed.clone();
        area.with_ctx(|ctx| ctx.bar_do(BARB, skill, 20));
        assert_eq!(area.st.units[BARB as usize].target, None);
        assert_eq!(area.st.units[BARB as usize].seed, seed);
        assert!(!area.st.units[CORPSE as usize].state(STATE_CORPSE_NOSELECT));
        assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { ok: false, .. })));
        check_inventories(&mut area, before, 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn find_potion_keeps_inventories_when_a_registered_corpse_loses_its_room() {
    let mut area = corpse_area();
    let before = fill_inventories(&mut area);
    assert!(area.with_ctx(|ctx| ctx.bar_start(BARB, FIND_POTION, 20)));
    area.st.units[CORPSE as usize].room = None;
    area.with_ctx(|ctx| ctx.bar_do(BARB, FIND_POTION, 20));
    assert!(area.st.units[CORPSE as usize].state(STATE_CORPSE_NOSELECT));
    assert!(area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Potion { .. })));
    check_inventories(&mut area, before, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn find_potion_uses_caster_act_corpse_level_and_shared_item_guids() {
    use crate::item::drop::quality;
    use crate::monster::live::ai_view::LiveRoom;

    // The second roll is 85 (healing) or 3 (mana). The corpse stays in the Blood Moor.
    for (level, difficulty, seed, ilvl, expected) in [
        (2, 0, 1, 0, b"hp2 "),
        (41, 0, 1, 18, b"hp3 "),
        (104, 0, 1, 32, b"hp4 "),
        (41, 1, 7, 51, b"mp5 "),
        (110, 2, 1, 84, b"hp5 "),
    ] {
        let mut area = corpse_area();
        area.st.rules.difficulty = difficulty;
        area.st.combat.level_id = 2;
        split_rooms(&mut area, 102);
        let room = |id, x, level| LiveRoom {
            rect: [x, 80, 22, 50], near: vec![id], seed: Seed::from_words(id, 0), town: false, los_draw: false, level, populated: true,
        };
        area.set_rooms([(0, room(0, 80, level)), (1, room(1, 102, 2))]);
        area.st.units[CORPSE as usize].room = Some(1);
        area.st.units[BARB as usize].seed = Seed::from_words(0, seed);
        let guids = UnitGuids::default();
        let previous = guids.next(UnitType::Item);
        area.st.loot.as_mut().unwrap().guids = Some(guids.clone());
        assert!(area.with_ctx(|ctx| ctx.bar_start(BARB, FIND_POTION, 20)));
        area.st.units[CORPSE as usize].set(stat::LEVEL, ilvl);
        area.with_ctx(|ctx| ctx.bar_do(BARB, FIND_POTION, 20));
        let loot = area.st.loot.as_mut().unwrap();
        assert_eq!(loot.items.len(), 1);
        let drop = &loot.items[0];
        assert_eq!(drop.room, Some(1));
        assert_eq!(&drop.item.code.to_le_bytes(), expected);
        assert_eq!((drop.item.quality, drop.item.item_level), (quality::NORMAL, ilvl.max(1)));
        assert_eq!(drop.item.guid, previous + 1);
        assert_eq!(guids.next(UnitType::Item), previous + 2);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn find_potion_without_a_caster_room_skips_the_code_roll() {
    let mut area = corpse_area();
    let before = fill_inventories(&mut area);
    assert!(area.with_ctx(|ctx| ctx.bar_start(BARB, FIND_POTION, 20)));
    let caster = &mut area.st.units[BARB as usize];
    caster.room = None;
    let mut expected = caster.seed.clone();
    expected.draw();
    area.with_ctx(|ctx| ctx.bar_do(BARB, FIND_POTION, 20));
    assert_eq!(area.st.units[BARB as usize].seed, expected);
    assert!(area.st.units[CORPSE as usize].state(STATE_CORPSE_NOSELECT));
    check_inventories(&mut area, before, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn find_potion_on_blocked_ground_keeps_inventories_and_uses_the_shifted_cell() {
    let mut area = corpse_area();
    let guids = UnitGuids::default();
    area.st.loot.as_mut().unwrap().guids = Some(guids.clone());
    let before = fill_inventories(&mut area);
    let last = guids.last(UnitType::Item);
    assert!(area.with_ctx(|ctx| ctx.bar_start(BARB, FIND_POTION, 20)));
    area.st.map.rooms[0].cells.fill(u16::MAX);
    area.with_ctx(|ctx| ctx.bar_do(BARB, FIND_POTION, 20));
    assert!(area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Potion { .. })));
    // A failed search keeps the starting cell when it still resolves to a room.
    assert_eq!(guids.last(UnitType::Item), last + 1);
    assert!(area.st.units[CORPSE as usize].state(STATE_CORPSE_NOSELECT));
    check_inventories(&mut area, before, 1);
    let drop = &area.st.loot.as_ref().unwrap().items[0];
    assert_eq!((drop.room, drop.item.pos), (Some(0), (106, 103)));
    assert_eq!(drop.item.guid, last + 1);
    assert_eq!(&drop.item.code.to_le_bytes(), b"hp2 ");
}
