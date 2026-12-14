//! Shrine effects, barrel chains, trap damage, object timers, reward drops, scroll quantities and
//! quest recipes with installed data.

mod gibbet_tests;
mod hellforge_tests;
mod khalim_chest_tests;
mod tyrael_portal_tests;

use std::sync::Arc;

use crate::{
    data_source::DataSource,
    egress::{
        frame::{Client, Game},
        vitals::PlayerVitals,
    },
    object_timers::{ObjectEffect, slot},
};

use super::{
    generated::{LUT_GHOLEIN, TOWN_LEVEL, World, WorldSource},
    object_effects::{
        apply_barrel_blast, apply_timer_effects, calculate_trap_damage, cube_cow_portal_output, dispatch_event_slot,
        drain_object_requests, drop_reward_item, handle_cube_quest_hooks, is_unit_in_range,
        rebuild_book_quantities, roll_counter_attack,
    },
    object_ops::{ObjectRequest, OperateContext, operate},
    object_ops_tests::populated_world,
    portal::{RED_PORTAL, TOWN_PORTAL},
    shrines::{
        CHIPPED_GEMS, EXPLODING_POISON_OFFSETS, ShrineHandler, apply_shrine_effect,
        attack_rate_for_shrine, check_room_if_in_range, distance_to_xy, gem_shrine_chipped_code,
        check_for_mode_zero_death, check_room_if_not_in_range, find_cull_range, health_exchange_deltas,
        is_ally_of, nearest_tested_unit, unit_is_alive,
        mana_exchange_deltas, modified_shrine_stat_value, reverse_char_name, shrine_handler,
        shrine_missile_level, shrine_potion_count, shrine_stat, shrine_state,
        storm_shrine_hp_delta, storm_shrine_missile_offsets,
    },
    tests::installed,
};
use crate::{
    item::{
        cube::CubeQuestHook,
        drop::quality,
        generate::{self, mode as item_mode, stat as item_stat},
        ground::{Loot, LootData},
        pickup::PAGE_INVENTORY,
    },
    monster::{
        ai::UNIT_MONSTER,
        live::{Area, PlayerSpec, SpawnSpec, combat::skill_level},
        states::Expire,
    },
    preset_resources::act1_town::moor_border::{
        room_population::ShrineRow,
        room_tiles::MoorTileStage,
    },
    quest::{Quests, qs, real},
    seed::Seed,
};

#[test]
fn shrine_dispatch_table_covers_shrine_effects() {
    // Check the shrine dispatch table, including the refill fallback for slot 0 and codes above 22.
    assert_eq!(shrine_handler(0), ShrineHandler::Refill);
    assert_eq!(shrine_handler(1), ShrineHandler::Refill);
    assert_eq!(shrine_handler(2), ShrineHandler::HealthBoost);
    assert_eq!(shrine_handler(3), ShrineHandler::ManaBoost);
    assert_eq!(shrine_handler(4), ShrineHandler::HealthExchange);
    assert_eq!(shrine_handler(5), ShrineHandler::ManaExchange);
    assert_eq!(
        shrine_handler(6),
        ShrineHandler::StatBoost { stat: shrine_stat::SKILL_ARMOR_PERCENT, state: shrine_state::ARMOR }
    );
    assert_eq!(shrine_handler(7), ShrineHandler::CombatBoost { state: shrine_state::COMBAT });
    assert_eq!(
        shrine_handler(8),
        ShrineHandler::StatBoost { stat: shrine_stat::FIRERESIST, state: shrine_state::RESIST_FIRE }
    );
    assert_eq!(
        shrine_handler(9),
        ShrineHandler::StatBoost { stat: shrine_stat::COLDRESIST, state: shrine_state::RESIST_COLD }
    );
    assert_eq!(
        shrine_handler(10),
        ShrineHandler::StatBoost {
            stat: shrine_stat::LIGHTRESIST,
            state: shrine_state::RESIST_LIGHTNING
        }
    );
    assert_eq!(
        shrine_handler(11),
        ShrineHandler::StatBoost {
            stat: shrine_stat::POISONRESIST,
            state: shrine_state::RESIST_POISON
        }
    );
    assert_eq!(shrine_handler(12), ShrineHandler::SkillBoost { state: shrine_state::SKILL });
    assert_eq!(
        shrine_handler(13),
        ShrineHandler::StatBoost {
            stat: shrine_stat::MANARECOVERYBONUS,
            state: shrine_state::MANA_REGEN
        }
    );
    assert_eq!(
        shrine_handler(14),
        ShrineHandler::StaminaBoost {
            stat: shrine_stat::SKILL_STAMINAPERCENT,
            state: shrine_state::STAMINA
        }
    );
    assert_eq!(
        shrine_handler(15),
        ShrineHandler::StatBoost {
            stat: shrine_stat::ITEM_ADDEXPERIENCE,
            state: shrine_state::EXPERIENCE
        }
    );
    assert_eq!(shrine_handler(16), ShrineHandler::Enirhs);
    assert_eq!(shrine_handler(17), ShrineHandler::Portal);
    assert_eq!(shrine_handler(18), ShrineHandler::Gem);
    assert_eq!(shrine_handler(19), ShrineHandler::Storm);
    assert_eq!(shrine_handler(20), ShrineHandler::Warping);
    assert_eq!(shrine_handler(21), ShrineHandler::Exploding);
    assert_eq!(shrine_handler(22), ShrineHandler::Poison);
    assert_eq!(shrine_handler(23), ShrineHandler::Refill);
    assert_eq!(shrine_handler(255), ShrineHandler::Refill);
}

#[test]
fn shrine_arithmetic_and_offset_vectors_match_expected_results() {
    // Trading half of 100 life at a 1:1 rate removes 12,800 Q8 life and adds as much mana.
    assert_eq!(health_exchange_deltas(100 << 8, 50, 100), (-(50 << 8), 50 << 8));
    // Sub-integer HP bits dropped by `>> 8` before multiply:
    assert_eq!(health_exchange_deltas((100 << 8) + 255, 50, 75), (-(50 << 8), 9600));

    // Mana exchange keeps fractional bits through multiplication. Half of 80 mana transfers 10,240
    // Q8 units at a 1:1 rate.
    assert_eq!(mana_exchange_deltas(80 << 8, 50, 100), (-10240, 10240));
    assert_eq!(mana_exchange_deltas((80 << 8) + 200, 50, 50), (-10340, 5170));

    // The class factor contributes twice. Base attack is 10 + 5 × (20 − 7) + 20 = 95. The 25% bonus
    // adds 23 and the final factor adds 20 for 138.
    assert_eq!(attack_rate_for_shrine(10, 20, 20, 25, 0, false), 138);
    // Missile potion zeroes base before adding final ToHitFactor:
    assert_eq!(attack_rate_for_shrine(10, 20, 20, 25, 0, true), 20);

    // Check shrine bonuses against the current stat.
    assert_eq!(modified_shrine_stat_value(shrine_stat::SKILL_ARMOR_PERCENT, 100, 50, 138), 100);
    assert_eq!(modified_shrine_stat_value(shrine_stat::FIRERESIST, 75, 10, 138), 75);
    assert_eq!(modified_shrine_stat_value(shrine_stat::ITEM_ADDEXPERIENCE, 50, 0, 138), 50);
    assert_eq!(modified_shrine_stat_value(shrine_stat::TOHIT, 200, 10, 138), 276);
    // Stamina percentage (162) uses the default percentage calculation.
    assert_eq!(modified_shrine_stat_value(shrine_stat::SKILL_STAMINAPERCENT, 100, 0, 138), 0);
    assert_eq!(modified_shrine_stat_value(shrine_stat::SKILL_STAMINAPERCENT, 50, 40, 138), 20);

    // Storm removes half of 100 life, a change of -12,800 in Q8.
    assert_eq!(storm_shrine_hp_delta(100 << 8, 50), -(50 << 8));
    // Signed division truncates toward zero, so half of one life rounds to zero.
    assert_eq!(storm_shrine_hp_delta(1 << 8, 50), 0);
    assert_eq!(storm_shrine_hp_delta(3 << 8, 50), -(1 << 8));

    // Storm Shrine 16 Fireball offsets (4x4 alternating sign grid):
    let offsets = storm_shrine_missile_offsets();
    assert_eq!(
        offsets,
        [
            (5, 5),
            (5, -10),
            (5, 15),
            (5, -20),
            (-10, 5),
            (-10, -10),
            (-10, 15),
            (-10, -20),
            (15, 5),
            (15, -10),
            (15, 15),
            (15, -20),
            (-20, 5),
            (-20, -10),
            (-20, 15),
            (-20, -20),
        ]
    );
    assert_eq!(EXPLODING_POISON_OFFSETS, [(-6, 6), (-6, -6), (0, 6), (0, -6), (6, 6), (6, -6)]);

    // Missile level clamping (attacker_level / 5 clamped to 1..=8):
    assert_eq!(shrine_missile_level(1), 1);
    assert_eq!(shrine_missile_level(9), 1);
    assert_eq!(shrine_missile_level(10), 2);
    assert_eq!(shrine_missile_level(40), 8);
    assert_eq!(shrine_missile_level(99), 8);

    // Gem Shrine chipped code & Exploding/Poison potion count RNG:
    let mut seed_a = Seed::from_words(0x1234_5678, 0x9abc_def0);
    let mut seed_b = Seed::from_words(0x1234_5678, 0x9abc_def0);
    let draw = seed_b.draw();
    assert_eq!(gem_shrine_chipped_code(&mut seed_a), CHIPPED_GEMS[(draw % 6) as usize]);

    let mut s1 = Seed::from_words(0x0042_0001, 0x0000_029a);
    let mut s2 = Seed::from_words(0x0042_0001, 0x0000_029a);
    let want_count = 5 + s2.draw_below(10 - 5) as i32;
    assert_eq!(shrine_potion_count(&mut s1, 5, 10), want_count);

    // Enirhs name reversal:
    assert_eq!(reverse_char_name("Sorceress"), "sserecroS");
}

/// Warping shrine target selection depends on room order, alignment and distance.
#[test]
fn warping_shrine_search_vectors_select_the_nearest_eligible_unit() {
    // Add half the smaller absolute delta to the larger, truncating fractions.
    for (pos, at, want) in [
        ((0, 0), (0, 0), 0),
        ((3, 4), (0, 0), 5),    // (3 + 8) / 2
        ((0, 0), (10, 0), 10),  // (0 + 20) / 2
        ((1, 1), (0, 0), 1),    // (1 + 2) / 2
        ((7, 2), (0, 0), 8),    // (2 + 14) / 2
        ((-6, -6), (0, 0), 9),  // (6 + 12) / 2
        ((0xffff, 0), (0, 0), 0xffff),
    ] {
        assert_eq!(distance_to_xy(pos, at.0, at.1), want, "GetDistanceToXY {pos:?} -> {at:?}");
    }

    // When x plus range falls short of the room, either vertical overlap bound can satisfy the y
    // test.
    assert!(check_room_if_in_range([100, 100, 50, 50], 10, 10, 5), "x+d < start: x-d <= end, y-d <= end");
    assert!(check_room_if_in_range([0, 0, 10, 10], 100, 100, 5), "x+d >= start, y+d >= start");
    assert!(check_room_if_in_range([0, 0, 10, 10], 5, 5, 0x10000), "the limit-0 search passes every room");
    assert!(!check_room_if_in_range([0, 0, 10, 10], 5, 5, -10), "x+d < start and x-d > end");
    assert!(!check_room_if_in_range([0, 20, 10, 10], 5, 5, -10), "x+d < start and x-d > end (y irrelevant)");

    // Check alliances across alignments.
    for (a, b, want) in [(2, 2, true), (2, 0, false), (2, 1, false), (1, 1, false), (1, 2, false), (0, 0, true), (0, 1, false), (0, 2, false), (0, 3, false), (3, 3, false)] {
        assert_eq!(is_ally_of(a, b), want, "IsAllyOf({a}, {b})");
    }

    let room = [0, 0, 100, 100];
    // Both (6, 0) and (4, 4) measure 6 in the octagonal metric. The first unit wins the tie.
    let units = vec![('B', (56, 50)), ('A', (54, 54))];
    assert_eq!(nearest_tested_unit([(room, units)], 50, 50, 0, |_| true), Some('B'));
    // A (5, 5) measures 7 and C (7, 0) measures 7: the first stays (Euclid: 50 > 49 picks C).
    let units = vec![('A', (55, 55)), ('C', (57, 50))];
    assert_eq!(nearest_tested_unit([(room, units)], 50, 50, 0, |_| true), Some('A'));

    // A later room replaces the current target only with a strictly nearer unit.
    let rooms = vec![(room, vec![('x', (53, 50))]), (room, vec![('y', (47, 50)), ('z', (50, 52))])];
    assert_eq!(nearest_tested_unit(rooms, 50, 50, 0, |_| true), Some('z'));
    let rooms = vec![(room, vec![('x', (53, 50))]), (room, vec![('y', (47, 50))])];
    assert_eq!(nearest_tested_unit(rooms, 50, 50, 0, |_| true), Some('x'));

    // Test eligibility only for candidates closer than the current best and within the limit.
    let mut calls = Vec::new();
    let units = vec![('f', (52, 50)), ('p', (55, 50)), ('q', (53, 50)), ('r', (56, 50)), ('s', (53, 50))];
    let found = nearest_tested_unit([(room, units)], 50, 50, 0, |u| {
        calls.push(u);
        u != 'f'
    });
    assert_eq!(found, Some('q'));
    assert_eq!(calls, vec!['f', 'p', 'q'], "r (6) and s (3) are not nearer than q (3)");

    // A zero limit maps to 0x10000, but the initial best of 0xffff excludes ties at that distance.
    let far = [(room, vec![('m', (0xffff, 0))])];
    assert_eq!(nearest_tested_unit(far, 0, 0, 0, |_| true), None);
    let far = [(room, vec![('m', (0xfffe, 0))])];
    assert_eq!(nearest_tested_unit(far, 0, 0, 0, |_| true), Some('m'));
    // An explicit limit is exclusive.
    let near = [(room, vec![('a', (55, 50)), ('b', (54, 50))])];
    assert_eq!(nearest_tested_unit(near, 50, 50, 5, |u| u == 'a'), None);
    let near = [(room, vec![('a', (55, 50)), ('b', (54, 50))])];
    assert_eq!(nearest_tested_unit(near, 50, 50, 5, |_| true), Some('b'));
}

/// Storm shrine victims depend on room bounds and unit life state.
#[test]
fn storm_shrine_cull_range_vectors_match_expected_results() {
    // Room [x0, y0, xs, ys] = [100, 200, 40, 40]: inside means strictly inside on all four sides.
    let room = [100, 200, 40, 40];
    assert!(!check_room_if_not_in_range(room, 120, 220, 5), "radius 5 at the centre stays inside");
    assert!(!check_room_if_not_in_range(room, 120, 220, 19), "115 - 19 = 101 > 100, 139 < 140");
    assert!(check_room_if_not_in_range(room, 120, 220, 20), "120 - 20 = 100 is not > 100");
    assert!(check_room_if_not_in_range(room, 105, 220, 5), "x - d = 100 touches the left edge");
    assert!(check_room_if_not_in_range(room, 120, 235, 5), "y + d = 240 is not < 240");
    assert!(check_room_if_not_in_range(room, 500, 500, 0), "outside the room");

    // The custom test skips unit distance, so even a unit 1,000 cells away in a listed room
    // qualifies in list order. Nonnegative distances admit every room. At distance -5 from (20,
    // 20), the first two rooms pass the vertical test. The third fails because 15 < 18 and 25 > 22.
    let rooms = vec![
        ([0, 0, 40, 40], vec![('a', (10, 10)), ('b', (1010, 1010)), ('c', (11, 11))]),
        ([5000, 0, 40, 40], vec![('d', (5010, 10))]),
        ([18, 18, 10, 4], vec![('e', (20, 20))]),
    ];
    assert!(!check_room_if_in_range([18, 18, 10, 4], 20, 20, -5));
    let found = find_cull_range(rooms, 20, 20, -5, |u| u != 'c');
    assert_eq!(found, vec!['a', 'b', 'd']);

    // Players in modes 0 and 17 and monsters in modes 0 and 12 count as dying or dead. Objects
    // never count as alive.
    for (kind, mode, alive, zero_death) in [
        (0u32, 0u32, false, true),
        (0, 1, true, false),
        (0, 12, true, false),
        (0, 17, false, true),
        (1, 0, false, true),
        (1, 1, true, false),
        (1, 12, false, true),
        (1, 17, true, false),
        (2, 1, false, true),
    ] {
        assert_eq!(unit_is_alive(kind, mode), alive, "UnitIsAlive({kind}, {mode})");
        assert_eq!(check_for_mode_zero_death(kind, mode), zero_death, "CheckForModeZeroDeath({kind}, {mode})");
    }
}

#[test]
fn barrel_and_trap_counter_attack_vectors_match_expected_results() {
    // Squared distance includes the radius boundary.
    assert!(is_unit_in_range((10, 10), (13, 10), 3));
    assert!(is_unit_in_range((10, 10), (12, 12), 3)); // 4 + 4 = 8 <= 9
    assert!(!is_unit_in_range((10, 10), (13, 11), 3)); // 9 + 1 = 10 > 9
    assert!(!is_unit_in_range((10, 10), (13, 13), 3)); // 9 + 9 = 18 > 9

    // Check trap damage bounds and scaling.
    let mut s_err = Seed::from_words(1, 2);
    assert!(calculate_trap_damage(&mut s_err, 50, 40, 100).is_err());
    assert!(calculate_trap_damage(&mut s_err, 10, 40, 0).is_err());

    let mut s1 = Seed::from_words(0x1111_2222, 0x3333_4444);
    let mut s2 = Seed::from_words(0x1111_2222, 0x3333_4444);
    let span = (1000u32 - 200u32 + 0x100) as i32;
    let rolled = (s2.draw_below(span) as u32) + 200;
    let want = 75u32 * rolled / 100;
    assert_eq!(calculate_trap_damage(&mut s1, 200, 1000, 75).unwrap(), want);

    // Check misses, the 0x41 damage floor, elemental hit classes and interruption flag 4.
    let mut hit_seen = false;
    let mut miss_seen = false;
    for seed_lo in 1..200u32 {
        let mut s = Seed::from_words(seed_lo, 0x29a);
        let mut ref_s = Seed::from_words(seed_lo, 0x29a);
        let victim_hp = 100 << 8;
        let victim_level = 20;
        let victim_dex = 100;
        let victim_ac = 500;
        let _base_roll = (ref_s.draw_below(victim_level >> 2) as i32).wrapping_add(victim_level) as u8;
        let hit_roll = (ref_s.draw() % 100) as i32;
        let res = roll_counter_attack(&mut s, victim_hp, victim_level, victim_dex, victim_ac, 80, 1, false).unwrap();
        if hit_roll >= 0x41 {
            assert!(res.is_none(), "expected miss at seed {seed_lo}");
            miss_seen = true;
        } else {
            let dmg = res.expect("expected hit");
            assert_eq!(dmg.hit_class, 0x20, "fire hit class");
            assert!(dmg.fire > 0);
            assert_eq!(dmg.result_flags, 1 | 4);
            hit_seen = true;
        }
    }
    assert!(hit_seen && miss_seen, "vector sweep should exercise both hits and misses");

    for (dmg_type, want_hc, unint) in [(0, 0, true), (2, 0x40, false), (3, 0x30, true)] {
        let mut found = false;
        for seed_lo in 1..50u32 {
            let mut s = Seed::from_words(seed_lo, 0x29a);
            if let Some(dmg) = roll_counter_attack(&mut s, 200 << 8, 12, 10, 0, 100, dmg_type, unint).unwrap() {
                assert_eq!(dmg.hit_class, want_hc);
                assert_eq!(dmg.result_flags, if unint { 1 } else { 5 });
                found = true;
                break;
            }
        }
        assert!(found, "expected a hit for dmg_type={dmg_type}");
    }
}

/// An Exploding Barrel (class 0x0b) created intact. `init_object`'s 1-in-14 pre-operate roll
/// creates some already broken, without a collision stamp; such a barrel is freed and the next
/// one created, so the test does not depend on the game seed the population left.
fn intact_barrel(world: &mut World<'_>, map: &mut crate::path::CollisionMap, at: [i32; 2], room: usize) -> u32 {
    for _ in 0..64 {
        let guid = world.create_object(map, 0x0b, at, room, 0).unwrap();
        if world.object(guid).unwrap().stamp.is_some() {
            return guid;
        }
        world.free_object(map, guid);
    }
    panic!("no intact barrel in 64 creations");
}

fn operate_barrel(world: &mut World<'_>, area: &mut Area, guid: u32) {
    let mut keys = || false;
    let mut heal = |_: super::object_ops::WellHealing| true;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 4,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: 10,
        has_gem: false,
        consume_key: &mut keys,
        apply_well_healing: &mut heal,
    };
    world.operate_object(area.map_mut(), guid, &mut ctx).unwrap();
}

fn room_center(world: &World<'_>, room: usize) -> [i32; 2] {
    let r = &world.rooms[room];
    [(r.origin[0] + r.size[0] / 2) * 5, (r.origin[1] + r.size[1] / 2) * 5]
}

pub(super) fn build_world_area_game<'a>(
    source: &'a WorldSource,
    stage: MoorTileStage,
    archives: &mut DataSource,
) -> (World<'a>, Area, Game, usize) {
    let (mut world, map) = populated_world(source, stage);
    let moor_room = world
        .rooms
        .iter()
        .position(|r| r.level == 2)
        .expect("Blood Moor room");
    let (area, game) = place_player(&mut world, map, moor_room, archives);
    (world, area, game, moor_room)
}

fn player_spec(client: usize) -> PlayerSpec {
    PlayerSpec {
        client,
        strength: 30,
        dexterity: 25,
        armor_class: 10,
        tohit: 10,
        tohit_factor: 20,
        seed: (11, 22),
        vitality: 25,
        energy: 15,
        stats: &[],
    }
}

fn place_player(world: &mut World<'_>, map: crate::path::CollisionMap, moor_room: usize, archives: &mut DataSource) -> (Area, Game) {
    let spawn = room_center(world, moor_room);
    let mut game = Game::default();
    let unit = PlayerVitals {
        hitpoints: 80 << 8,
        max_life: 200 << 8,
        mana: 40 << 8,
        max_mana: 100 << 8,
        stamina: 30 << 8,
        max_stamina: 100 << 8,
        position: (spawn[0] as u32, spawn[1] as u32),
        last_sent_hp_pct: 0x80,
        ..PlayerVitals::default()
    };
    let client = Client {
        client_no: 1,
        guid: 1,
        class: 4,
        char_name: b"ShrineHero".to_vec(),
        level: 25,
        party_id: 0xFFFF,
        unit: Some(unit),
        room: Some(moor_room as u32),
        ..Client::default()
    };
    game.clients.push(client);

    let (rules, classes) = world.roster_rules().unwrap();
    let mut area = Area::with_map(rules, classes, &game, &[player_spec(0)], &[], world.region(), map);
    area.st.combat.rules = Some((*world.combat).clone());
    let loot_data = Arc::new(LootData::load(archives).expect("installed loot data"));
    area.st.loot = Some(Loot::new(loot_data, 1));
    let mut quests = Quests::new(7, true, 0);
    for (r, entry) in world.rooms.iter().enumerate() {
        quests.room_levels.insert(r as u32, entry.level);
    }
    let qplayer = quests.add_player(0, 1, 4, 0, [0; 48]);
    quests.players[qplayer].level = Some(2);
    quests.players[qplayer].room = Some(moor_room as u32);
    quests.players[qplayer].x = spawn[0];
    quests.players[qplayer].y = spawn[1];
    area.set_quests(quests);

    area.st.units[0].room = Some(moor_room as u32);
    area.st.units[0].pos = (spawn[0], spawn[1]);
    area.st.units[0].set(shrine_stat::LEVEL, 25);
    area.st.units[0].set(shrine_stat::HITPOINTS, 80 << 8);
    area.st.units[0].set(shrine_stat::MAXHP, 200 << 8);
    area.st.units[0].set(shrine_stat::MANA, 40 << 8);
    area.st.units[0].set(shrine_stat::MAXMANA, 100 << 8);
    area.st.units[0].set(shrine_stat::STAMINA, 30 << 8);
    area.st.units[0].set(shrine_stat::MAXSTAMINA, 100 << 8);
    world.clients[moor_room] = 1;
    (area, game)
}

fn dummy_shrine_row(code: u8, arg0: i32, arg1: i32, duration: i32, reset: i32) -> ShrineRow {
    ShrineRow {
        code,
        arg0,
        arg1,
        duration,
        reset_minutes: reset as u8,
    }
}

fn queued_bytes(client: &Client) -> Vec<u8> {
    client.queue.chain().concat()
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn room_reveal_targets_only_monsters_already_visible_in_this_transition() {
    use d2_gs::{d2gs_messages::{FrameLen, s2c_frame_len}, monsters::{MonsterPacket, decode}};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    game.clients[0].room = None;
    game.clients[0].adjacent_rooms.clear();
    world.clients.fill(0);
    let adjacent = world.adjacent(room);
    let pair = [adjacent[0], adjacent[1]];
    let spawn = |room, guid| {
        let [x, y] = room_center(&world, room);
        SpawnSpec { guid, x, y, seed: (101, 202), room: world.global_room(room) as u32, class: None, creation_level: None }
    };
    area.add_spawns(&game, &[spawn(pair[0], 9001), spawn(pair[1], 9002)], 1);
    area.stage_mutual_attacks(1, 2);

    // The first actor cannot see forward into the next room. The second can target the first by ID.
    let change = super::transition::on_client_room_change(&mut world, Some(&mut area), &mut game, &[], 0, room).unwrap();
    assert_eq!(change.revealed[..2], pair);
    let bytes = queued_bytes(&game.clients[0]);
    let mut rest = bytes.as_slice();
    let mut actions = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("incomplete reveal packet") };
        if matches!(rest[0], 0x6B | 0x6C) {
            match decode(&rest[..size]).unwrap().unwrap().0 {
                MonsterPacket::ActionAt { id, .. } => actions.push((id.0, None)),
                MonsterPacket::TargetActionAt { id, target, .. } => actions.push((id.0, Some(target.id.0))),
                other => panic!("unexpected action {other:?}"),
            }
        }
        rest = &rest[size..];
    }
    assert_eq!(actions, [(9001, None), (9002, Some(9001))]);
    super::transition::clear_client_room(&mut world, Some(&mut area), &mut game, &[], 0).unwrap();
    assert!(game.clients[0].adjacent_rooms.is_empty());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn shrine_effects_and_recharge_on_installed_tables() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _moor_room) = build_world_area_game(&source, stage, &mut archives);
    let shrine_guid = world
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::ACTIVATE_SHRINE && world.rooms[o.room].level != TOWN_LEVEL)
        .map(|o| o.guid)
        .expect("a Blood Moor shrine");
    let shrine_pos = world.object(shrine_guid).unwrap().position;
    let shrine_room = world.object(shrine_guid).unwrap().room;
    area.st.units[0].pos = (shrine_pos[0], shrine_pos[1]);
    area.st.units[0].room = Some(shrine_room as u32);
    game.clients[0].unit.as_mut().unwrap().position = (shrine_pos[0] as u32, shrine_pos[1] as u32);
    game.clients[0].room = Some(shrine_room as u32);
    world.clients[shrine_room] = 1;

    // Refill (1) restores life and mana while leaving stamina unchanged.
    let res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(1, 0, 0, 0, 2));
    assert_eq!(res.handler, Some(ShrineHandler::Refill));
    assert_eq!(area.st.units[0].stat(shrine_stat::HITPOINTS), 200 << 8);
    assert_eq!(area.st.units[0].stat(shrine_stat::MANA), 100 << 8);
    assert_eq!(area.st.units[0].stat(shrine_stat::STAMINA), 30 << 8);

    // 2. Health (code 2) and Mana (code 3) boosts:
    game.clients[0].unit.as_mut().unwrap().hitpoints = 50 << 8;
    game.clients[0].unit.as_mut().unwrap().mana = 20 << 8;
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(2, 0, 0, 0, 2));
    assert_eq!(area.st.units[0].stat(shrine_stat::HITPOINTS), 200 << 8);
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(3, 0, 0, 0, 2));
    assert_eq!(area.st.units[0].stat(shrine_stat::MANA), 100 << 8);

    // 3. HealthExchange (code 4) and ManaExchange (code 5):
    game.clients[0].unit.as_mut().unwrap().hitpoints = 100 << 8;
    game.clients[0].unit.as_mut().unwrap().mana = 10 << 8;
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(4, 50, 100, 0, 0));
    assert_eq!(area.st.units[0].stat(shrine_stat::HITPOINTS), 50 << 8);
    assert_eq!(area.st.units[0].stat(shrine_stat::MANA), 60 << 8);
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(5, 50, 100, 0, 0));
    assert_eq!(area.st.units[0].stat(shrine_stat::MANA), 30 << 8);
    assert_eq!(area.st.units[0].stat(shrine_stat::HITPOINTS), 80 << 8);

    // 4. StatBoost shrines (Armor 6, Fire 8, Cold 9, Light 10, Poison 11, ManaRegen 13, Exp 15):
    for (code, expected_state) in [
        (6u8, shrine_state::ARMOR),
        (8, shrine_state::RESIST_FIRE),
        (9, shrine_state::RESIST_COLD),
        (10, shrine_state::RESIST_LIGHTNING),
        (11, shrine_state::RESIST_POISON),
        (13, shrine_state::MANA_REGEN),
        (15, shrine_state::EXPERIENCE),
    ] {
        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(code, 75, 0, 1200, 5));
        assert!(area.st.units[0].state(expected_state), "shrine code {code} should set state {expected_state}");
    }

    // 5. Combat (code 7): sets COMBAT state.
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(7, 200, 200, 1200, 5));
    assert!(area.st.units[0].state(shrine_state::COMBAT));

    // Skill (12) applies state 134 and adds two levels to a learned skill.
    area.st.combat.skill_levels.entry(0).or_default().insert(126, 1);
    let base_bash = skill_level(&area.st, &area.st.units[0], 126);
    assert_eq!(base_bash, 1);
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(12, 2, 0, 1200, 5));
    assert!(area.st.units[0].state(shrine_state::SKILL));
    let boosted_bash = skill_level(&area.st, &area.st.units[0], 126);
    assert_eq!(boosted_bash, base_bash + 2, "Skill shrine adds +2 via GetShrineBonus");

    // Stamina (14) applies state 136 and a recovery bonus of 1,000 until expiration.
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(14, 100, 0, 1200, 5));
    assert!(area.st.units[0].state(shrine_state::STAMINA));
    assert_eq!(area.st.units[0].stat(shrine_stat::STAMINARECOVERYBONUS), 1000);
    let stam_idx = area.st.units[0].states.by_state(shrine_state::STAMINA).expect("stamina stat list");
    assert_eq!(area.st.units[0].states.lists[stam_idx].expire, Expire::ShrineStamina);

    // 8. Enirhs (code 16): reverses client char_name.
    apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(16, 0, 0, 0, 0));
    assert_eq!(game.clients[0].char_name, b"oreHenirhS");

    // 9. Gem Shrine (code 18):
    // 9a. Empty inventory -> drops a chipped gem.
    let gem_empty = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(18, 0, 0, 0, 0));
    assert_eq!(gem_empty.items_dropped, 1);
    // 9b. With a chipped ruby ("gcr ") in inventory -> removes it (0x9D) and drops flawed ruby ("gfr ").
    let old_guid = {
        let loot = area.st.loot.as_mut().unwrap();
        let data = Arc::clone(&loot.data);
        let class_id = data.tables.class_from_code(u32::from_le_bytes(*b"gcr ")).unwrap();
        let ctx = generate::drop_context(class_id, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
        let mut ruby = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).unwrap();
        ruby.mode = item_mode::CONTAINER;
        ruby.page = PAGE_INVENTORY;
        ruby.previous_page = d2_gs::item_commands::StoragePage::Stash as u8;
        ruby.flags &= !generate::flag::NEW;
        ruby.pos = (0, 0);
        let g = ruby.guid;
        loot.inventory(0).items.push(ruby);
        g
    };
    let tx_before = queued_bytes(&game.clients[0]).len();
    let gem_upgrade = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(18, 0, 0, 0, 0));
    assert_eq!(gem_upgrade.items_dropped, 1);
    assert!(
        !area.st.loot.as_mut().unwrap().inventory(0).items.iter().any(|i| i.guid == old_guid),
        "original gem removed from inventory"
    );
    {
        use d2_items::items::{InvPage, ItemAction, ItemLocation, decode_item_packet};
        let bytes = queued_bytes(&game.clients[0]);
        let (removed, _) = decode_item_packet(&bytes[tx_before..]).unwrap().unwrap();
        assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, old_guid));
        assert_eq!(removed.owner.unwrap().unit_id, game.clients[0].guid);
        let flags = removed.item.flags.unwrap().0;
        assert_eq!(flags & (generate::flag::NEW | generate::flag::REMOVED), generate::flag::REMOVED);
        assert!(matches!(removed.item.location, Some(ItemLocation::Stored { page: Some(InvPage::Inventory), .. })));
    }

    // 10. Portal Shrine (code 17): spawns linked town portal pair.
    let portal_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(17, 0, 0, 0, 0));
    assert_eq!(portal_res.linked_portals.len(), 2, "Portal shrine creates field + town portals");
    for &pguid in &portal_res.linked_portals {
        assert_eq!(world.object(pguid).unwrap().class, TOWN_PORTAL);
    }

    // 11. Fire / Storm Shrine (code 19): halves HP and spawns 16 Fireballs.
    game.clients[0].unit.as_mut().unwrap().hitpoints = 100 << 8;
    let storm_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(19, 50, 20, 0, 0));
    assert_eq!(area.st.units[0].stat(shrine_stat::HITPOINTS), 50 << 8);
    assert_eq!(storm_res.missiles_spawned, 16);

    // 12. Exploding (code 21) & Poison (code 22) shrines: drop potions + 6 missiles each.
    let expl_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(21, 5, 10, 0, 0));
    assert!((5..10).contains(&expl_res.items_dropped));
    assert_eq!(expl_res.missiles_spawned, 6);
    let pois_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(22, 5, 10, 0, 0));
    assert!((5..10).contains(&pois_res.items_dropped));
    assert_eq!(pois_res.missiles_spawned, 6);

    // 13. Monster / Warping Shrine (code 20): promotes nearest eligible monster to unique.
    let mon_guid = 9001;
    area.add_spawns(
        &game,
        &[SpawnSpec {
            guid: mon_guid,
            x: shrine_pos[0] + 3,
            y: shrine_pos[1],
            seed: (101, 202),
            room: shrine_room as u32,
            class: None,
            creation_level: None,
        }],
        1,
    );
    // Finish the placement update so the shrine promotes an unlinked monster.
    area.clear_update_data();
    area.st.init_mark = area.st.units.len();
    let mon_id = area.st.units.iter().find(|u| u.guid == mon_guid).unwrap().id;
    // Only the new monster remains in a targetable mode (Neutral or Walk).
    for unit in area.st.units.iter_mut().filter(|u| u.kind == UNIT_MONSTER && u.guid != mon_guid) {
        unit.mode = 12;
    }
    area.st.units[mon_id as usize].mode = 1;
    let mon_level = world.rooms[world.local_room(shrine_room).unwrap()].level;
    let uniques_before = world.population.uniques_in_level(mon_level).expect("the shrine level's region");
    // Roll unique modifiers on a copy of the unit seed. The first enchantment then draws the name
    // seed.
    let mut expected_seed = area.st.units[mon_id as usize].seed.clone();
    let mut expected_umods = [0u8; 9];
    let expected_champion = world.population.tables().roll_and_assign_umods(
        &mut expected_seed,
        area.st.units[mon_id as usize].class_id,
        area.st.rules.difficulty,
        world.population.expansion,
        &mut expected_umods,
        true,
    );
    let expected_name_seed = expected_seed.draw() as u16;
    let expected_list: Vec<u8> = expected_umods.iter().copied().take_while(|&id| id != 0).collect();
    let warp_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(20, 0, 0, 0, 0));
    assert_eq!(warp_res.promoted_monster, Some(mon_guid));
    let flags = area.monster_type_flags(mon_id);
    assert_eq!(flags & 0x09, 0x09, "type |= 1, SetUniqueMonsterType |= 8 ({flags:#x})");
    assert_eq!(flags & 0x04 != 0, expected_champion, "the champion branch sets type 4 ({flags:#x})");
    assert_eq!(area.st.combat.summon.umods.get(&mon_id).cloned().unwrap_or_default(), expected_list);
    assert_eq!(area.st.combat.monskill.name_seed.get(&mon_id).copied(), Some(expected_name_seed));
    assert_eq!(
        world.population.uniques_in_level(mon_level),
        Some(uniques_before + 1),
        "SetUniqueMonsterType counts the level region's dwUniqueCount once"
    );
    // Promotion leaves the monster off the room update list. The flag survives this frame until the
    // next link sends 0x57 and clears it.
    assert!(area.st.units[mon_id as usize].send_enchants, "UNITFLAG_SUMMONER set by the promotion");
    area.clear_update_data();
    assert!(area.st.units[mon_id as usize].send_enchants, "an unlinked monster keeps UNITFLAG_SUMMONER");
    area.st.units[mon_id as usize].do_update = true;
    area.clear_update_data();
    assert!(!area.st.units[mon_id as usize].send_enchants, "the linked update's UnitsClearUpdateData clears it");
    // A second shrine excludes the promoted monster by type mask 0x1f. No other monster qualifies.
    let again = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(20, 0, 0, 0, 0));
    assert_eq!(again.promoted_monster, None, "CheckMonsterType(unit, 0x1f) excludes the promoted monster");

    // 14. Recharge timer (slot::DEACTIVATE_SHRINE): operating a rechargeable shrine schedules
    // event slot 14 and re-enables mode 0 when the timer fires.
    let mut keys = || false;
    let mut heal = |_: super::object_ops::WellHealing| true;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 4,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: 100,
        has_gem: false,
        consume_key: &mut keys,
        apply_well_healing: &mut heal,
    };
    world.object_mut(shrine_guid).unwrap().mode = 0;
    let outcome = world.operate_object(area.map_mut(), shrine_guid, &mut ctx).unwrap();
    assert_eq!(world.object(shrine_guid).unwrap().mode, 1);
    assert!(world.object_requests.iter().any(|r| matches!(r, ObjectRequest::ShrineEffect { .. })));
    let _ = outcome;
    if let Some(ev) = world.object_events.iter().find(|e| e.guid == shrine_guid && e.kind == slot::DEACTIVATE_SHRINE).copied() {
        world.dispatch_object_events(area.map_mut(), ev.at).unwrap();
        assert_eq!(world.object(shrine_guid).unwrap().mode, 0, "shrine recharged back to neutral mode 0");
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn barrel_click_and_blast_check_the_same_corner_from_the_player() {
    use super::{object_effects::apply_object_counter_attack_to_unit, portal::UNIT_OBJECT};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let at @ [x, y] = room_center(&world, room);
    let target = [x + 2, y + 1];
    area.map_mut().remove_vector(Some(room), x + 1, y + 1, 5, 5, 0x804);
    let barrel = intact_barrel(&mut world, area.map_mut(), target, room);
    assert_eq!(world.object(barrel).unwrap().shape.size[0], 1);
    let unit = world.population.units.iter()
        .position(|u| u.kind == i32::from(UNIT_OBJECT) && u.guid as u32 == barrel).unwrap();
    let before = world.population.units[unit].seed.clone();

    // The player trims two cells and the barrel trims one. The line starts at (x+2, y)
    // and ends at (x+1, y+1). A blocked blast must not even roll to hit.
    area.map_mut().add_vector(Some(room), x + 2, y, 1, 1, 4);
    assert_eq!(world.interact_or_walk(area.map_mut(), barrel, room, at), Ok(false));
    assert!(!apply_object_counter_attack_to_unit(&mut world, &mut area, &mut game, barrel, 0, 0).unwrap());
    assert_eq!(world.population.units[unit].seed, before);
    area.map_mut().remove_vector(Some(room), x + 2, y, 1, 1, 4);
    assert_eq!(world.interact_or_walk(area.map_mut(), barrel, room, at), Ok(true));
    operate_barrel(&mut world, &mut area, barrel);
    drain_object_requests(&mut world, &mut area, &mut game).unwrap();
    assert_ne!(world.population.units[unit].seed, before);

    // A closed courtyard door covers that same corner. Its own stamp must be back after
    // the interaction check, even when a separate obstruction blocks the far endpoint.
    let door = world.create_object(area.map_mut(), 23, target, room, 0).unwrap();
    let mask = world.object(door).unwrap().shape.collision_type;
    assert_ne!(mask & 0x804, 0);
    for blocked in [false, true] {
        if blocked {
            area.map_mut().add_vector(Some(room), x + 1, y + 1, 1, 1, 4);
        }
        assert_eq!(world.interact_or_walk(area.map_mut(), door, room, at), Ok(!blocked));
        assert_eq!(area.map().cell(Some(room), x + 2, y).unwrap() & mask, mask);
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn barrel_blast_and_chain_detonation_on_generated_world() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, moor_room) = build_world_area_game(&source, stage, &mut archives);
    let origin = room_center(&world, moor_room);
    area.st.units[0].pos = (origin[0] + 1, origin[1]);
    area.st.units[0].room = Some(moor_room as u32);
    area.st.units[0].set(shrine_stat::HITPOINTS, 200 << 8);
    area.st.units[0].set(shrine_stat::MAXHP, 200 << 8);
    game.clients[0].unit.as_mut().unwrap().hitpoints = 200 << 8;
    game.clients[0].unit.as_mut().unwrap().max_life = 200 << 8;

    // Class 0x0b = Exploding Barrel (operate_fn = 7, Damage > 0), both intact.
    let b1 = intact_barrel(&mut world, area.map_mut(), origin, moor_room);
    let b2 = intact_barrel(&mut world, area.map_mut(), [origin[0] + 2, origin[1]], moor_room);
    world.object_mut(b1).unwrap().shape.damage = 100;
    world.object_mut(b2).unwrap().shape.damage = 100;

    world.frame = 500;
    operate_barrel(&mut world, &mut area, b1);
    // Activation changes mode and targetability immediately. The room scan waits for the request to
    // drain.
    assert_eq!((world.object(b1).unwrap().mode, world.object(b1).unwrap().targetable), (1, false));
    assert_eq!(world.object(b2).unwrap().mode, 0, "the chain waits for the room-list walk");
    assert_eq!(world.object_requests, vec![ObjectRequest::BarrelBlast { guid: b1 }]);
    assert!(world.object(b1).unwrap().stamp.is_some() && world.object(b2).unwrap().stamp.is_some());
    area.sync_players_in(&game);
    assert!(
        area.room_unit_list(world.global_room(moor_room) as u32).contains(&0),
        "the player stands in the barrels' room list"
    );
    drain_object_requests(&mut world, &mut area, &mut game).unwrap();
    // The second intact barrel lies within collision distance 2. Its nested detonation clears
    // collision and schedules event 1 before the first barrel does.
    for barrel in [b1, b2] {
        let object = world.object(barrel).unwrap();
        assert_eq!((object.mode, object.targetable, object.stamp), (1, false, None), "barrel {barrel}");
    }
    let opens: Vec<(u32, u32)> =
        world.object_events.iter().filter(|e| e.kind == slot::OPEN && (e.guid == b1 || e.guid == b2)).map(|e| (e.guid, e.at)).collect();
    let end = world.object(b1).unwrap().shape.mode_end(1);
    assert_eq!(opens, vec![(b2, 500 + end), (b1, 500 + end)]);
    assert!(world.object_requests.is_empty());

    // Apply barrel blast: damages player within radius 3.
    let mut damaged_player = false;
    for _ in 0..10 {
        let hp_before = area.st.units[0].stat(shrine_stat::HITPOINTS);
        apply_barrel_blast(&mut world, &mut area, &mut game, b1).unwrap();
        if area.st.units[0].stat(shrine_stat::HITPOINTS) < hp_before {
            damaged_player = true;
            break;
        }
    }
    assert!(damaged_player, "barrel blast should damage player within radius 3");

    // Town guard: barrel in Rogue Encampment (TOWN_LEVEL) deals zero damage.
    let town_room = world.rooms.iter().position(|r| r.level == TOWN_LEVEL).unwrap();
    let town_pos = room_center(&world, town_room);
    area.st.units[0].pos = (town_pos[0] + 1, town_pos[1]);
    area.st.units[0].room = Some(town_room as u32);
    let hp_town = area.st.units[0].stat(shrine_stat::HITPOINTS);
    let tb = world.create_object(area.map_mut(), 0x0b, town_pos, town_room, 0).unwrap();
    world.object_mut(tb).unwrap().shape.damage = 100;
    apply_barrel_blast(&mut world, &mut area, &mut game, tb).unwrap();
    assert_eq!(area.st.units[0].stat(shrine_stat::HITPOINTS), hp_town, "town barrel deals no damage");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn barrel_rolls_before_checking_the_monsters_owner_alignment() {
    use super::{object_effects::apply_object_counter_attack_to_unit, portal::UNIT_OBJECT};
    use crate::monster::live::{MonsterTraits, stat};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let [x, y] = room_center(&world, room);
    let barrel = intact_barrel(&mut world, area.map_mut(), [x + 2, y], room);
    let unit = world.population.units.iter()
        .position(|u| u.kind == i32::from(UNIT_OBJECT) && u.guid as u32 == barrel).unwrap();
    if let Some(rules) = world.rules_for_new_class(5).unwrap() {
        area.add_class(rules);
    }
    let zombies = [(9001, x + 3), (9002, x - 3)].map(|(guid, x)| SpawnSpec {
        guid, x, y: y + 1,
        seed: (101, 202), room: room as u32, class: Some(5), creation_level: None,
    });
    area.add_spawns(&game, &zombies, 1);
    let [target, owner] = zombies.map(|s| area.st.units.iter().find(|u| u.guid == s.guid && u.kind == UNIT_MONSTER).unwrap().id);
    let hp = 200 << 8;
    let monster = &mut area.st.units[target as usize];
    monster.set(stat::HITPOINTS, hp);
    monster.set(stat::MAXHP, hp);
    monster.set(stat::ARMORCLASS, 0);
    monster.set(stat::DEXTERITY, 0);
    monster.set(stat::LEVEL, 8);
    assert_eq!(area.unit_alignment(target), 0);
    let mut expected = world.population.units[unit].seed.clone();
    assert!(roll_counter_attack(&mut expected, hp, 8, 0, 0, 100, 0, false).unwrap().is_some());
    assert!(apply_object_counter_attack_to_unit(&mut world, &mut area, &mut game, barrel, target, 0).unwrap());
    assert_eq!(world.population.units[unit].seed, expected);
    assert_eq!(area.monster_hitpoints(target), hp);

    // The minion keeps its original alignment. Its owner's side now permits damage.
    area.apply_monster_traits(&[MonsterTraits { guid: 9001, owner: Some((9002, false, false)), ..Default::default() }]);
    area.st.combat.summon.alignment.insert(owner, 1);
    assert_eq!(area.unit_alignment(target), 0);
    assert!(apply_object_counter_attack_to_unit(&mut world, &mut area, &mut game, barrel, target, 0).unwrap());
    assert!(area.monster_hitpoints(target) < hp);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn barrel_chain_resumes_in_room_link_order_after_nested_damage() {
    use super::object_ops::BARREL_CLASS;
    use super::portal::UNIT_OBJECT;
    use crate::monster::live::stat;

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let room = world.rooms.iter().position(|r| r.level == 2).unwrap();
    let [x, y] = room_center(&world, room);

    // At three corners of a square, the edge gaps are two and the diagonal gap is three.
    // The player joins after the middle barrel but before the last one.
    let offset = 1 + world.population.object_shape(BARREL_CLASS).unwrap().size[0] / 2;
    let first = intact_barrel(&mut world, &mut map, [x - offset, y - offset], room);
    let middle = intact_barrel(&mut world, &mut map, [x + offset, y - offset], room);
    let (mut area, mut game) = place_player(&mut world, map, room, &mut archives);
    let last = intact_barrel(&mut world, area.map_mut(), [x + offset, y + offset], room);
    let barrels = [first, middle, last];
    let stamps = barrels.map(|guid| world.object(guid).unwrap().stamp.unwrap());
    for (x, y, _, _, flag) in stamps {
        assert_ne!(area.map().cell(Some(room), x, y).unwrap() & flag, 0);
    }

    // Guarantee hits. Each roll uses current life, so the damage distinguishes the order.
    area.st.units[0].set(stat::DEXTERITY, 0);
    for guid in barrels {
        world.object_mut(guid).unwrap().shape.damage = 100;
    }
    let level = area.st.units[0].stat(stat::LEVEL);
    let armor = area.st.units[0].stat(stat::ARMORCLASS);
    let life_after = |order: [u32; 3]| {
        order.into_iter().fold(game.clients[0].unit.unwrap().hitpoints, |hp, guid| {
            let unit = world.population.units.iter()
                .find(|u| u.kind == i32::from(UNIT_OBJECT) && u.guid as u32 == guid)
                .unwrap();
            let damage = roll_counter_attack(&mut unit.seed.clone(), hp, level, 0, armor, 100, 0, false).unwrap().unwrap();
            hp - damage.phys
        })
    };
    // The first barrel reaches the player before the middle barrel. The middle barrel reaches
    // the last barrel first, so that blast finishes before the middle one hits the player.
    let expected = life_after([first, last, middle]);
    assert_ne!(expected, life_after([first, middle, last]));
    assert_ne!(expected, life_after([last, middle, first]));

    world.frame = 500;
    operate_barrel(&mut world, &mut area, first);
    assert_eq!(world.object_requests, [ObjectRequest::BarrelBlast { guid: first }]);
    super::object_effects::run_barrel_blasts(&mut world, &mut area, &mut game).unwrap();
    assert_eq!(game.clients[0].unit.unwrap().hitpoints, expected);
    assert!(world.object_requests.is_empty());
    let opens: Vec<_> = world.object_events.iter()
        .filter(|event| event.kind == slot::OPEN && barrels.contains(&event.guid))
        .map(|event| (event.guid, event.at))
        .collect();
    let at = world.frame + world.object(first).unwrap().shape.mode_end(1);
    assert_eq!(opens, [(last, at), (middle, at), (first, at)]);
    for (guid, (x, y, _, _, flag)) in barrels.into_iter().zip(stamps) {
        let object = world.object(guid).unwrap();
        assert_eq!((object.mode, object.targetable, object.stamp), (1, false, None));
        assert_eq!(area.map().cell(Some(room), x, y).unwrap() & flag, 0);
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn barrel_chain_sends_the_player_at_the_first_hit_in_room_order() {
    use crate::{egress::frame::STATE_IN_GAME, live_quest_tests::queued_frames, monster::live::stat};
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    #[derive(Debug, PartialEq)]
    enum Update {
        Barrel(u32),
        Hit(u32),
    }
    use Update::{Barrel, Hit};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = populated_world(&source, stage);
    let room = world.rooms.iter().position(|r| r.level == 2).unwrap();
    let [x, y] = room_center(&world, room);
    // Only the middle barrel can reach both others. All three can hit the player.
    let chain = |world: &mut World<'_>, map: &mut crate::path::CollisionMap| {
        [[x - 1, y - 1], [x + 1, y - 1], [x + 1, y + 1]].map(|at| {
            let guid = intact_barrel(world, map, at, room);
            world.object_mut(guid).unwrap().shape.damage = 100;
            guid
        })
    };
    let original = chain(&mut world, &mut map);
    let (mut area, mut game) = place_player(&mut world, map, room, &mut archives);
    game.clients[0].connection_state = STATE_IN_GAME;
    game.clients[0].adjacent_rooms = vec![room as u32];
    area.clear_update_data(); // The initial alignment update has already gone out.
    area.st.units[0].set(stat::DEXTERITY, 0);

    // On entry the player is visited first. Replacement barrels join ahead of the
    // player, so their recursion reaches the innermost blast before the first hit.
    for entering in [true, false] {
        let [first, middle, last] = if entering { original } else { chain(&mut world, area.map_mut()) };
        operate_barrel(&mut world, &mut area, first);
        drain_object_requests(&mut world, &mut area, &mut game).unwrap();
        super::host::flush_object_updates(&mut world, &mut game);
        area.game_loop(&mut game).unwrap();
        let order: Vec<_> = queued_frames(&game.clients[0]).iter().filter_map(|packet| {
            match ServerMessage::decode(packet).ok()? {
                ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) => Some(Barrel(unit_id)),
                ServerMessage::Cast(CastPacket::PlayerHit { unit_id, hit_class: 0x13, .. }) => Some(Hit(unit_id)),
                _ => None,
            }
        }).collect();
        let hit = Hit(game.clients[0].guid);
        if entering {
            assert_eq!(order, [Barrel(last), Barrel(middle), hit, Barrel(first)]);
        } else {
            assert_eq!(order, [hit, Barrel(last), Barrel(middle), Barrel(first)]);
        }
        game.clients[0].queue = Default::default();
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn lethal_barrel_chain_announces_one_object_death_and_charges_experience() {
    use crate::monster::live::{combat::{MissileEvent, death_message, pmode}, stat};
    use super::{object_ops::BARREL_CLASS, portal::UNIT_OBJECT};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let [x, y] = room_center(&world, room);
    let first = intact_barrel(&mut world, area.map_mut(), [x - 1, y - 1], room);
    let second = intact_barrel(&mut world, area.map_mut(), [x + 1, y - 1], room);

    // At one life either blast is lethal. The nested barrel hits before the outer
    // walk resumes. The player in Death mode must not pay a second penalty.
    area.st.combat.rules.as_mut().unwrap().death_exp_penalty = 5;
    area.st.units[0].set(stat::LEVEL, 3);
    area.st.units[0].set(stat::DEXTERITY, 0);
    area.st.units[0].set(stat::ARMORCLASS, 0);
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.hitpoints = 1 << 8;
    vitals.experience = 2000;
    operate_barrel(&mut world, &mut area, first);
    drain_object_requests(&mut world, &mut area, &mut game).unwrap();

    assert_eq!(world.object(second).unwrap().mode, 1);
    assert_eq!(area.st.units[0].mode, pmode::DEATH);
    assert_eq!(game.clients[0].unit.unwrap().experience, 1888);
    let penalties: Vec<_> = area.st.combat.events.iter().filter_map(|event| match event {
        MissileEvent::DeathPenalty { unit: 0, experience, .. } => Some(*experience),
        _ => None,
    }).collect();
    assert_eq!(penalties, [112]);
    assert!(area.st.combat.death.arena_kills.is_empty());
    assert_eq!(area.st.combat.direct, [(0, death_message(BARREL_CLASS, UNIT_OBJECT, b"ShrineHero", b""))]);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn countess_effect_falls_back_beside_the_chest_and_sets_the_live_missile_target() {
    use crate::monster::live::combat::MissileEvent;
    use crate::quest::{Request, Target, int, unit};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    // Use a controlled patch of floor and a death point outside the loaded rooms.
    let [x, y] = room_center(&world, room);
    area.map_mut().remove_vector(Some(room), x, y, 15, 15, 0x3F11);
    let chest = world.create_object(area.map_mut(), 0x173, [x - 2, y - 2], room, 0).unwrap();
    world.portal_hold[room] = false;
    let q = area.quests_mut().unwrap();
    let tower = q.find(int::TOWER).unwrap();
    q.list[tower].sp.a1q5.chests.push(chest);
    let victim = Target { guid: 0xFFFF, class: 0x2D, unit_type: unit::MONSTER, x: -1, y: -1, ..Target::default() };
    assert!(q.attach(victim.guid, int::TOWER));
    q.on_monster_killed(victim, Some(0), Some(6), &mut Vec::<Seed>::new());
    let requests = crate::quest::session::take_requests(q);
    let effect = requests.iter().find(|r| matches!(r, Request::CountessDeathEffect { .. })).unwrap();
    assert!(super::object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, effect).unwrap());
    assert!(area.quests().unwrap().list[tower].sp.a1q5.death_effect_played);
    let actor = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x146).unwrap();
    assert_eq!(actor.pos, (x + 3, y + 3));
    let missile = area.st.combat.events.iter().find_map(|e| match e {
        MissileEvent::Launch { owner, missile: 332, guid, aim, .. } if *owner == actor.id && *aim == (x - 2, y - 2) => Some(*guid),
        _ => None,
    }).expect("chest effect from the fallback position");
    assert_eq!(area.st.combat.missile_target_xy(missile), Some((chest as i32, 0)));
    assert!(world.portal_hold[room]);

    // Follow the installed controller through the object's own update and the last-frame sound.
    world.object_events.clear();
    game.clients[0].connection_state = crate::egress::frame::STATE_IN_GAME;
    game.clients[0].adjacent_rooms = vec![room as u32];
    let row = area.st.combat.rules.as_ref().unwrap().missiles[332];
    let trigger = row.range - row.param[0];
    let opening = world.object(chest).unwrap().shape.modes[1] != 0;
    let sound = d2_gs::d2gs_messages::ServerMessage::PlaySound(d2_gs::d2gs_messages::s2c::PlaySound {
        unit_type: super::portal::UNIT_OBJECT, unit_id: chest, sound: 0x5C,
    }).encode();
    let mut before = queued_bytes(&game.clients[0]).len();
    for cur in (1..=row.range + row.lev_range).rev() {
        let host = std::cell::RefCell::new(&mut world);
        area.game_loop_with_objects(
            &mut game,
            &mut |_, _| Ok(()),
            &mut |st, game, room, effect| {
                super::object_effects::apply_tower_chest_effect(&mut host.borrow_mut(), st, game, room, effect);
            },
            &mut |area, game| super::host::object_timers(&mut host.borrow_mut(), area, game),
            &mut |_, _| Ok(()),
            &mut |_, _, _| Ok(()),
        ).unwrap();
        let sent = queued_bytes(&game.clients[0]);
        let packets = &sent[before..];
        before = sent.len();
        assert_eq!(packets.windows(sound.len()).filter(|p| *p == sound.as_slice()).count(), usize::from(cur == 1));
        assert_eq!(world.portal_hold[room], cur > 1);
        let object = world.object(chest).unwrap();
        if cur > trigger {
            assert_eq!(object.mode, 0);
            assert!(area.st.loot.as_ref().unwrap().items.is_empty());
        } else if cur == trigger {
            assert_eq!(object.mode, if opening { 1 } else { 2 });
            assert!(!object.targetable);
            let update = &object.update_packets()[0];
            assert!(packets.windows(update.len()).any(|p| p == update.as_slice()));
            if opening {
                let end = game.frame + object.shape.mode_end(1);
                assert!(world.object_events.iter().any(|e| e.guid == chest && e.kind == slot::OPEN && e.at == end));
            }
            let drops: Vec<_> = area.st.loot.as_ref().unwrap().items.iter().map(|g| g.item.code).collect();
            let hp = u32::from_le_bytes(*b"hp1 ");
            let mp = u32::from_le_bytes(*b"mp1 ");
            assert!(drops.windows(4).any(|p| p == [hp, hp, mp, mp]));
            assert_eq!(object.drop_code, mp);
        }
    }
    assert_eq!(area.st.combat.missile_target_xy(missile), None);
    assert!(area.st.combat.events.iter().any(|e| matches!(e,
        MissileEvent::Retire { guid, cell, .. } if *guid == missile && *cell == (x - 2, y - 2)
    )));
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tower_chest_gold_precedes_the_next_missile_and_same_frame_corpse_gold() {
    use crate::monster::{anim::EVENT_END_ANIM, live::combat::{MissileArgs, MissileRow, missile_extra::TowerChestEffect, pmode}};
    use crate::seed::streams::UnitType;
    use crate::unit_guids::UnitGuids;
    use crate::unit_timers::{TimerFamily, UnitTimer};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let (x, y) = area.st.units[0].pos;
    *area.map_mut() = crate::item::drop_spot::open_area(room, (x - 20, y - 20), 40);
    let guids = UnitGuids::default();
    guids.set(UnitType::Item, 900);
    let loot = area.st.loot.as_mut().unwrap();
    loot.guids = Some(guids.clone());
    area.st.combat.game_seed = loot.rng.share_game();

    // Two stationary flights reach the opening frame together. Missing targets leave
    // just the gold allocation, and zero spread makes the first pile compete with the corpse.
    let rows = &mut area.st.combat.rules.as_mut().unwrap().missiles;
    let id = rows.len();
    rows.push(MissileRow { srv_do_func: 18, range: 4, param: [0, 1, 0, 0, 0], ..Default::default() });
    let [older, newer] = [(x - 8, y), (x, y)].map(|at| {
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &MissileArgs {
            id, skill: 0, level: 1, origin: Some(at), aim: at, activate: None, flag2: false,
            quantity: -1, velocity: None, frames: None, sub_loop: None,
        })).unwrap();
        area.st.combat.set_missile_target_x(guid, u32::MAX);
        guid
    });
    let mut seed = area.st.loot.as_ref().unwrap().rng.game();
    area.st.units[0].mode = pmode::DEATH;
    let player = game.clients[0].unit.as_mut().unwrap();
    player.hitpoints = 0;
    player.gold = 1234;
    area.timers.schedule(0, 1, UnitTimer {
        family: TimerFamily::Player, unit: 0, kind: EVENT_END_ANIM, arg1: 0, arg2: 0, callback: None,
    }).unwrap();

    area.game_loop_with_objects(
        &mut game,
        &mut |_, _| Ok(()),
        &mut |st, game, room, effect| {
            if effect == TowerChestEffect::Gold((x, y)) {
                assert_eq!(st.combat.missile_target_xy(newer), Some((-1, 1)));
                assert_eq!(st.combat.missile_target_xy(older), Some((-1, 0)));
            } else if effect == TowerChestEffect::Gold((x - 8, y)) {
                assert_eq!(st.loot.as_ref().unwrap().items.len(), 1);
            }
            super::object_effects::apply_tower_chest_effect(&mut world, st, game, room, effect);
        },
        &mut |_, _| Ok(()),
        &mut |_, _| Ok(()),
        &mut |_, _, _| Ok(()),
    ).unwrap();

    assert_eq!(area.st.units[0].mode, pmode::DEAD);
    let loot = area.st.loot.as_ref().unwrap();
    assert_eq!(loot.items.len(), 3);
    for (i, pos) in [(x + 2, y + 3), (x - 6, y + 3), (x + 1, y + 3)].into_iter().enumerate() {
        let item = &loot.items[i].item;
        assert_eq!(item.code, u32::from_le_bytes(*b"gld "));
        assert_eq!((item.guid, item.pos), (901 + i as u32, pos));
        assert_eq!((item.init_seed, item.mod_seed), (seed.draw(), seed.draw()));
    }
    assert_eq!(loot.items[2].item.stat(item_stat::GOLD), 1234);
    assert_eq!(guids.last(UnitType::Item), 903);
    assert_eq!(loot.rng.game(), seed);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn chest_nodrop_counts_living_players_at_operation_and_tower_impact() {
    use crate::item::tc::{ParsedTc, TcEntry};
    use crate::monster::live::combat::{missile_extra::TowerChestEffect, pmode};
    use crate::path::{CollisionMap, RoomGrid};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, _) = populated_world(&source, stage);
    let [x, y] = room_center(&world, 0);
    let mut map = CollisionMap::default();
    let room = map.add_room(RoomGrid::new(x - 24, y - 24, 48, 48, false));
    world.rooms[room].level = 25;
    let (mut area, mut game) = place_player(&mut world, map, room, &mut archives);
    for i in 1..=2 {
        let mut client = game.clients[0].clone();
        client.guid = i as u32 + 1;
        client.client_no = i as i32 + 1;
        client.unit.as_mut().unwrap().position.0 += 3 * i as u32;
        game.clients.push(client);
        area.add_player(&game, &player_spec(i), &[]);
    }

    // With no party, three players reduce NoDrop from 6 to 2. A roll of 2 drops
    // a greater healing potion only at that threshold. The Tower adds its own potions.
    area.st.rules.expansion = true;
    area.st.rules.difficulty = 0;
    let loot = area.st.loot.as_mut().unwrap();
    let data = Arc::get_mut(&mut loot.data).unwrap();
    let potion = data.tables.class_from_code(u32::from_le_bytes(*b"hp4 ")).unwrap();
    for name in ["Act 1 Chest A", "Act 1 Chest B", "Act 1 Chest C"] {
        let tc = data.tcs.find(name).unwrap();
        data.tcs.classes[tc] = ParsedTc {
            picks: 1,
            nodrop: 6,
            total_expansion: 6,
            entries: vec![TcEntry { item_class_id: potion as i16, ..Default::default() }],
            ..Default::default()
        };
    }
    let mut item_seed = loot.rng.game();
    let ordinary = world.population.units.len();
    let guid = world.create_object(area.map_mut(), 5, [x - 10, y - 10], room, 0).unwrap();
    let roll = |world: &mut World<'_>, area: &mut Area, game: &mut Game, draw, expected: usize| {
        let before = area.st.loot.as_ref().unwrap().items.len();
        world.population.units[ordinary].seed = Seed::from_words(0, draw);
        world.object_requests.push(ObjectRequest::ChestDrops {
            guid, client: Some(0), count: 1, quality: quality::NORMAL, retry_magic: false,
        });
        crate::character::live_world::run_object_drops(world, &mut area.st, game);
        assert_eq!(area.st.loot.as_ref().unwrap().items.len() - before, expected);
        assert_eq!(world.population.units[ordinary].seed.words(), (draw, 0));
    };
    roll(&mut world, &mut area, &mut game, 1, 0);
    roll(&mut world, &mut area, &mut game, 2, 1);
    area.st.units[2].mode = pmode::DEAD;
    roll(&mut world, &mut area, &mut game, 2, 0);
    area.st.units[2].mode = pmode::NEUTRAL;
    area.st.units[2].states.set(&area.st.rules.states, 7, true); // Player body
    roll(&mut world, &mut area, &mut game, 2, 0);
    area.st.units[2].states.set(&area.st.rules.states, 7, false);
    roll(&mut world, &mut area, &mut game, 2, 1);

    let tower = world.population.units.len();
    let chest = world.create_object(area.map_mut(), 0x173, [x + 10, y + 10], room, 0).unwrap();
    world.population.units[tower].seed = Seed::from_words(0, 2);
    let impact = TowerChestEffect::Open(chest);
    area.remove_player(2);
    super::object_effects::apply_tower_chest_effect(&mut world, &mut area.st, &game, room, impact);
    // The three draws modulo 12 are 2, 6 and 10. Only the last two succeed.
    assert_eq!(world.population.units[tower].seed.words(), (0xcd34_6f32, 0x5912_13ce));
    roll(&mut world, &mut area, &mut game, 2, 0);
    // Even when all remaining players die, the effective count stays at one.
    area.st.units[0].mode = pmode::DEAD;
    area.st.units[1].mode = pmode::DEAD;
    roll(&mut world, &mut area, &mut game, 5, 0);
    roll(&mut world, &mut area, &mut game, 6, 1);
    let loot = area.st.loot.as_ref().unwrap();
    let codes: Vec<_> = loot.items.iter().map(|drop| drop.item.code.to_le_bytes()).collect();
    assert_eq!(codes, [*b"hp4 ", *b"hp4 ", *b"hp4 ", *b"hp4 ", *b"hp1 ", *b"hp1 ", *b"mp1 ", *b"mp1 ", *b"hp4 "]);
    for drop in &loot.items {
        assert_eq!((drop.item.init_seed, drop.item.mod_seed), (item_seed.draw(), item_seed.draw()));
    }
    assert_eq!(loot.rng.game(), item_seed);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tower_chest_gold_uses_the_found_room_and_sound_reaches_only_observers() {
    use crate::egress::frame;
    use crate::monster::live::combat::missile_extra::TowerChestEffect;
    use crate::path::{CollisionMap, RoomGrid};
    use crate::seed::streams::UnitType;
    use crate::unit_guids::UnitGuids;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    // Place the shifted drop point across the boundary between two different level rows.
    let mut map = CollisionMap::default();
    let from = map.add_room(RoomGrid::new(0, 0, 20, 20, false));
    let to = map.add_room(RoomGrid::new(20, 0, 20, 20, false));
    world.rooms[from].level = 2;
    world.rooms[to].level = 25;
    let chest = world.create_object(&mut map, 0x173, [10, 10], from, 0).unwrap();
    world.object_mut(chest).unwrap().mode = 2;
    *area.map_mut() = map;
    let guids = UnitGuids::default();
    guids.set(UnitType::Item, 900);
    area.st.loot.as_mut().unwrap().guids = Some(guids.clone());
    let mut game_seed = area.st.loot.as_ref().unwrap().rng.game();
    let seeds = (game_seed.draw(), game_seed.draw());
    area.st.rules.difficulty = 1;
    area.st.rules.expansion = true;
    let expected = world.population.monster_level_for_difficulty(25, 1, true);
    assert_ne!(expected, world.population.monster_level_for_difficulty(2, 1, true));
    for effect in [TowerChestEffect::Open(chest), TowerChestEffect::Gold((19, 8)), TowerChestEffect::Sound(chest)] {
        super::object_effects::apply_tower_chest_effect(&mut world, &mut area.st, &game, from, effect);
    }
    let items = &area.st.loot.as_ref().unwrap().items;
    assert_eq!(items.len(), 1, "an opened chest does not repeat the chest rewards");
    let gold = &items[0];
    assert_eq!((gold.room, gold.item.pos), (Some(to as u32), (21, 11)));
    assert_eq!(gold.item.code, u32::from_le_bytes(*b"gld "));
    assert_eq!(gold.item.item_level, expected);
    assert_eq!((gold.item.guid, guids.last(UnitType::Item)), (901, 901));
    assert_eq!((gold.item.init_seed, gold.item.mod_seed), seeds);
    let amount = expected + Seed::from_initial(seeds.0).draw_below(5 * expected) as i32;
    assert_eq!(gold.item.stat(item_stat::GOLD), amount);

    let sound = ServerMessage::PlaySound(s2c::PlaySound {
        unit_type: super::portal::UNIT_OBJECT, unit_id: chest, sound: 0x5C,
    }).encode();
    let client = game.clients[0].clone();
    game.clients = vec![client; 3];
    for (i, rooms) in [vec![from], vec![to, from], vec![to]].into_iter().enumerate() {
        let client = &mut game.clients[i];
        client.guid = i as u32 + 1;
        client.room = Some(rooms[0] as u32);
        client.adjacent_rooms = rooms.into_iter().map(|r| r as u32).collect();
    }
    super::host::flush_object_updates(&mut world, &mut game);
    for i in 0..3 {
        frame::update_single_client(&mut game, i).unwrap();
        let bytes = queued_bytes(&game.clients[i]);
        assert_eq!(bytes.windows(sound.len()).filter(|p| *p == sound.as_slice()).count(), usize::from(i != 2));
    }
    assert!(world.object(chest).unwrap().sound.is_none());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn reward_item_bookshelf_wirt_and_quest_object_operates() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, moor_room) = build_world_area_game(&source, stage, &mut archives);
    let pos = room_center(&world, moor_room);
    area.st.units[0].pos = (pos[0], pos[1]);
    area.st.units[0].room = Some(moor_room as u32);

    // 1. drop_reward_item ("leg " - Wirt's Leg):
    let wirt_guid = world.create_object(area.map_mut(), 268, pos, moor_room, 0).unwrap();
    let dropped_guid = drop_reward_item(&world, &mut area, wirt_guid, u32::from_le_bytes(*b"leg "), quality::NORMAL)
        .expect("drop Wirt's Leg");
    assert!(
        area.st.loot.as_ref().unwrap().items.iter().any(|g| g.item.guid == dropped_guid && g.item.code == u32::from_le_bytes(*b"leg "))
    );

    // Check Wirt's body (class 268, operation 33) and bookshelf searches (26).
    world.object_mut(wirt_guid).unwrap().drop_code = u32::from_le_bytes(*b"leg ");
    world.object_mut(wirt_guid).unwrap().shape.operate = operate::SPAWN_REWARD_ITEM;
    let shelf_guid = world.create_object(area.map_mut(), 197, [pos[0] + 2, pos[1]], moor_room, 0).unwrap();
    world.object_mut(shelf_guid).unwrap().shape.operate = operate::SEARCH_BOOKSHELF;
    let mut keys = || false;
    let mut heal = |_: super::object_ops::WellHealing| true;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 4,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: 10,
        has_gem: false,
        consume_key: &mut keys,
        apply_well_healing: &mut heal,
    };
    world.operate_object(area.map_mut(), wirt_guid, &mut ctx).unwrap();
    world.operate_object(area.map_mut(), shelf_guid, &mut ctx).unwrap();
    assert!(world.object_requests.iter().any(|r| matches!(r, ObjectRequest::SpawnRewardItem { .. })));
    assert!(world.object_requests.iter().any(|r| matches!(r, ObjectRequest::RewardItem { .. })));
    let ground_before = area.st.loot.as_ref().unwrap().items.len();
    drain_object_requests(&mut world, &mut area, &mut game).unwrap();
    assert!(area.st.loot.as_ref().unwrap().items.len() >= ground_before + 2, "Wirt + bookshelf dropped items");

    // 3. Quest object operate wired through quest/ hooks (Tree of Inifuss fn 12):
    let tree_guid = world.create_object(area.map_mut(), 30, [pos[0] - 2, pos[1]], moor_room, 0).unwrap();
    world.object_mut(tree_guid).unwrap().shape.operate = operate::INIFUSS_TREE;
    world.operate_object(area.map_mut(), tree_guid, &mut ctx).unwrap();
    assert!(world.object_requests.iter().any(|r| matches!(r, ObjectRequest::QuestOperate { operate_fn: operate::INIFUSS_TREE, .. })));
    drain_object_requests(&mut world, &mut area, &mut game).unwrap();
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn floor_trap_assigns_damage_rolls_in_room_entry_order() {
    use super::portal::UNIT_OBJECT;
    use crate::monster::live::stat;

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let [x, y] = room_center(&world, room);
    let trap = world.create_object(area.map_mut(), 196, [x, y], room, 0).unwrap();
    world.object_mut(trap).unwrap().shape.damage = 100;
    let unit = world.population.units.iter()
        .position(|u| u.kind == i32::from(UNIT_OBJECT) && u.guid as u32 == trap).unwrap();
    let mut seed = world.population.units[unit].seed.clone();

    // Both footprints touch the trap from opposite corners. Give both players
    // the same defenses and guarantee a hit so only room order assigns the rolls.
    let mut second = game.clients[0].clone();
    second.guid = 2;
    second.client_no = 2;
    second.unit.as_mut().unwrap().position = ((x + 1) as u32, (y + 1) as u32);
    game.clients[0].unit.as_mut().unwrap().position = ((x - 1) as u32, (y - 1) as u32);
    game.clients.push(second);
    let peer = area.add_player(&game, &player_spec(1), &[]);
    for id in [0, peer] {
        area.st.units[id as usize].set(stat::DEXTERITY, 0);
    }

    let mut hp = [80 << 8; 2];
    for order in [[1, 0], [0, 1]] {
        if order[0] == 0 {
            // Re-entry prepends the older player without changing either slot.
            area.st.units[0].sync_player_room(None);
        }
        dispatch_event_slot(&mut world, &mut area, &mut game, trap, slot::PROXIMITY).unwrap();
        assert_eq!(world.object(trap).unwrap().shrine, 1);
        dispatch_event_slot(&mut world, &mut area, &mut game, trap, slot::PROXIMITY).unwrap();
        assert_eq!(world.object(trap).unwrap().shrine, 2);
        for i in order {
            let damage = roll_counter_attack(&mut seed, hp[i], 25, 0, 10, 100, 0, false).unwrap().unwrap();
            hp[i] -= damage.phys;
        }
        assert_eq!(world.population.units[unit].seed, seed);
        assert_eq!([0, 1].map(|i| game.clients[i].unit.unwrap().hitpoints), hp);
        dispatch_event_slot(&mut world, &mut area, &mut game, trap, slot::PROXIMITY).unwrap();
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn remaining_object_event_slots_and_book_quantity_rebuild() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, moor_room) = build_world_area_game(&source, stage, &mut archives);
    let pos = room_center(&world, moor_room);
    area.st.units[0].pos = (pos[0], pos[1]);
    area.st.units[0].room = Some(moor_room as u32);

    // 0. Event slot 0 (TRAP): Operating (1) trap transitions to Opened (2) and re-arms slot 0.
    let trap_guid = world.create_object(area.map_mut(), 120, pos, moor_room, 1).unwrap();
    world.object_mut(trap_guid).unwrap().shape.damage = 50;
    dispatch_event_slot(&mut world, &mut area, &mut game, trap_guid, slot::TRAP).unwrap();
    assert_eq!(world.object(trap_guid).unwrap().mode, 2);
    assert!(world.object_events.iter().any(|e| e.guid == trap_guid && e.kind == slot::TRAP));

    // 1. Event slot 3 (PROXIMITY): state 0 (idle) -> 1 (armed) -> 2 (fired, mode 1) when player stands on trap.
    let prox_guid = world.create_object(area.map_mut(), 120, pos, moor_room, 0).unwrap();
    world.object_mut(prox_guid).unwrap().shrine = 0;
    world.object_mut(prox_guid).unwrap().shape.damage = 50;
    world.object_mut(prox_guid).unwrap().shape.modes = [1, 1, 1, 1, 0, 0, 0, 0];
    world.object_mut(prox_guid).unwrap().shape.frame_cnt = [1, 5, 5, 5, 0, 0, 0, 0];
    dispatch_event_slot(&mut world, &mut area, &mut game, prox_guid, slot::PROXIMITY).unwrap();
    assert_eq!(world.object(prox_guid).unwrap().shrine, 1, "proximity trap armed");
    dispatch_event_slot(&mut world, &mut area, &mut game, prox_guid, slot::PROXIMITY).unwrap();
    assert_eq!(world.object(prox_guid).unwrap().shrine, 2, "proximity trap fired");
    assert_eq!(world.object(prox_guid).unwrap().mode, 1, "proximity trap enters operating mode");

    // Fissures ignore the period and draw once per activation, never while operating.
    let fissure = world.create_object(area.map_mut(), 399, [pos[0] + 1, pos[1]], moor_room, 0).unwrap();
    let mut control = world.population.control.read();
    let open = world.frame + world.object(fissure).unwrap().shape.mode_end(1);
    for (period, mode) in [(0, 0), (2, 2)] {
        world.act_one_period = period;
        world.object_mut(fissure).unwrap().mode = mode;
        let start = world.object_events.len();
        let next = world.frame + control.draw() % 250 + 25;
        dispatch_event_slot(&mut world, &mut area, &mut game, fissure, slot::DAY_NIGHT).unwrap();
        assert_eq!(world.object(fissure).unwrap().mode, 1);
        assert_eq!(world.population.control.read(), control);
        dispatch_event_slot(&mut world, &mut area, &mut game, fissure, slot::DAY_NIGHT).unwrap();
        assert_eq!(world.population.control.read(), control);
        let armed: Vec<_> = world.object_events[start..].iter().map(|e| (e.guid, e.kind, e.at)).collect();
        assert_eq!(armed, [(fissure, slot::DAY_NIGHT, next), (fissure, slot::OPEN, open)]);
    }

    // Event 9 retries mode 1 after ten frames and advances mode 3 to mode 4.
    let kill_guid = world.create_object(area.map_mut(), 100, [pos[0] + 2, pos[1]], moor_room, 1).unwrap();
    world.object_mut(kill_guid).unwrap().shape.modes = [1, 1, 1, 1, 1, 0, 0, 0];
    world.object_mut(kill_guid).unwrap().shape.frame_cnt = [1, 4, 4, 4, 4, 0, 0, 0];
    dispatch_event_slot(&mut world, &mut area, &mut game, kill_guid, slot::KILL).unwrap();
    assert!(world.object_events.iter().any(|e| e.guid == kill_guid && e.kind == slot::KILL));
    world.object_mut(kill_guid).unwrap().mode = 3;
    dispatch_event_slot(&mut world, &mut area, &mut game, kill_guid, slot::KILL).unwrap();
    assert_eq!(world.object(kill_guid).unwrap().mode, 4);

    // Event 10 rolls loot for a timed destructible object.
    let chest_guid = world.create_object(area.map_mut(), 58, [pos[0] + 3, pos[1]], moor_room, 1).unwrap();
    dispatch_event_slot(&mut world, &mut area, &mut game, chest_guid, slot::CHEST_LOOT).unwrap();
    assert!(world.object_requests.is_empty(), "CHEST_LOOT drained its chest drop request");

    // 5. Event slot 11 (RED_PORTAL): the source stays held without a linked destination.
    let rp_guid = world.create_object(area.map_mut(), RED_PORTAL, [pos[0] + 4, pos[1]], moor_room, 1).unwrap();
    world.object_mut(rp_guid).unwrap().shrine = 39;
    world.portal_hold[moor_room] = false;
    dispatch_event_slot(&mut world, &mut area, &mut game, rp_guid, slot::RED_PORTAL).unwrap();
    assert!(world.portal_hold[moor_room]);

    // Rebuild book and scroll quantities.
    {
        let loot = area.st.loot.as_mut().unwrap();
        let data = Arc::clone(&loot.data);
        let class_id = data.tables.class_from_code(u32::from_le_bytes(*b"tbk ")).unwrap();
        let ctx = generate::drop_context(class_id, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
        let mut tome = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).unwrap();
        tome.mode = item_mode::CONTAINER;
        tome.page = PAGE_INVENTORY;
        tome.pos = (0, 0);
        tome.stats.insert(item_stat::QUANTITY, 14);
        loot.inventory(0).items.push(tome);
    }
    let out_before = queued_bytes(&game.clients[0]).len();
    rebuild_book_quantities(&mut area, &mut game, 0);
    let all = queued_bytes(&game.clients[0]);
    let sent = &all[out_before..];
    // Each 0x22 frame is 12 bytes: [0x22, unit_type(1), guid(4), skill(2), qty(2), unknown(2)].
    assert!(sent.len() >= 24 && sent[0] == 0x22, "expected at least 2x 0x22 frames, got {sent:02x?}");
    let last_frame = &sent[sent.len() - 12..];
    assert_eq!(last_frame[0], 0x22);
    let qty = u16::from_le_bytes([last_frame[9], last_frame[10]]);
    assert_eq!(qty, 14, "rebuilt tome quantity should be 14");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn bridge_approach_checks_weighted_distance_in_the_object_room() {
    use super::object_effects::QuestWorldSeeds;
    use crate::quest::{Seeds, UnitRef, unit};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let obj = &mut world.objects[0];
    obj.shape.size[0] = 2;
    let target = UnitRef { unit_type: unit::OBJECT, guid: obj.guid };
    let [x, y] = obj.position;
    let room = obj.room;
    let global = world.global_room(room) as u32;
    let player = area.st.units.iter().position(|u| u.client == Some(0)).unwrap();
    let mut seeds = QuestWorldSeeds::new(&mut world, &mut area, &mut game);
    seeds.area.st.units[player].room = Some(global);
    // Both positions fit in the same square, but only the first has distance below 18.
    seeds.area.st.units[player].pos = (x + 10, y + 3);
    assert!(seeds.player_near(target, 18));
    seeds.area.st.units[player].pos = (x + 10, y + 4);
    assert!(!seeds.player_near(target, 18));
    seeds.area.st.units[player].pos = (x, y);
    seeds.area.st.units[player].room = None;
    assert!(!seeds.player_near(target, 18));
}

fn populate_cairn_stone(world: &mut World<'_>, area: &mut Area, room: usize, pos: [i32; 2]) -> u32 {
    use crate::character::live_world::live_quest_view;

    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    let guid = world.create_object(area.map_mut(), 0x11, pos, room, 0).unwrap();
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());
    assert_eq!(world.object(guid).unwrap().mode, 2);
    guid
}

/// Replay the Stony Field stone's initializer with the starting player's saved progress.
fn restore_cairn_stone(world: &mut World<'_>, area: &mut Area, progress: u8) -> (u32, usize, [i32; 2]) {
    use crate::quest::{QuestTimer, TimerFn, a1q4, int};

    let stone = world.objects.iter().find(|o| o.class == 0x11 && world.rooms[o.room].level == 4).unwrap();
    let (old, room, pos) = (stone.guid, stone.room, stone.position);
    world.free_object(area.map_mut(), old);
    let q = area.quests_mut().unwrap();
    q.qset(0, real::CAIN, progress);
    q.on_player_join(0, 0, &mut vec![Seed::from_words(11, 22)]);
    let guid = populate_cairn_stone(world, area, room, pos);
    let q = area.quests().unwrap();
    let data = &q.quest(int::CAIN).sp.a1q4;
    assert_eq!(data.portal_guid, guid);
    assert!(!data.stones_restore_pending && data.portal_timer && !data.portal_made);
    assert_eq!(q.timers, [QuestTimer { quest: int::CAIN, callback: TimerFn::Quest(a1q4::TIMER_PORTAL), ticks: 1, timeout: 1 }]);
    (guid, room, pos)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cain_timer_disarms_when_the_stone_leaves_and_repopulation_opens_only_one_pair() {
    use super::act45_live::process_quest_timers;
    use crate::quest::{int, unit};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let (guid, room, pos) = restore_cairn_stone(&mut world, &mut area, qs::FINISHED_PREVIOUS);
    // Population publishes the new object before the timer is due. Prime the lookup
    // explicitly so removing the stone really does leave a stale entry to reject.
    let mut quests = area.st.quests.take().unwrap();
    super::act45_live::sync_live_quest_units(&world, &area, &mut quests);
    area.st.quests = Some(quests);
    process_quest_timers(&mut world, &mut area, &mut game, 800);
    assert!(area.quests().unwrap().unit(unit::OBJECT, guid).is_some());
    world.free_object(area.map_mut(), guid);
    process_quest_timers(&mut world, &mut area, &mut game, 1600);
    let q = area.quests().unwrap();
    let state = &q.quest(int::CAIN).sp.a1q4;
    assert!(!state.portal_timer && !state.portal_made && q.timers.is_empty());
    assert!(!world.objects.iter().any(|o| o.class == RED_PORTAL && o.shrine == 0x26));

    let replacement = populate_cairn_stone(&mut world, &mut area, room, pos);
    process_quest_timers(&mut world, &mut area, &mut game, 2400);
    assert!(!world.objects.iter().any(|o| o.class == RED_PORTAL && o.shrine == 0x26));
    process_quest_timers(&mut world, &mut area, &mut game, 3200);
    populate_cairn_stone(&mut world, &mut area, room, pos);
    let q = area.quests().unwrap();
    let state = &q.quest(int::CAIN).sp.a1q4;
    assert_eq!(state.portal_guid, replacement);
    assert!(state.portal_made && !state.portal_timer && q.timers.is_empty());
    assert_eq!(world.objects.iter().filter(|o| o.class == RED_PORTAL && o.shrine == 0x26).count(), 1);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cain_timer_retries_an_invalid_room_and_keeps_the_blocked_stone_offset() {
    use crate::quest::int;

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let (guid, room, pos) = restore_cairn_stone(&mut world, &mut area, qs::STEP4);

    // The timer must stay armed while the offset lies outside the stone's nearby rooms.
    world.object_mut(guid).unwrap().position = [0, 0];
    for tick in [800, 1600] {
        super::act45_live::process_quest_timers(&mut world, &mut area, &mut game, tick);
    }
    let state = &area.quests().unwrap().quest(int::CAIN).sp.a1q4;
    assert!(state.portal_timer && !state.portal_made);
    assert!(!world.objects.iter().any(|o| o.class == RED_PORTAL && o.shrine == 0x26));

    world.object_mut(guid).unwrap().position = pos;
    let [x, y] = [pos[0] + 4, pos[1] + 4];
    let expected_room = area.map_mut().find_better_nearby_room(Some(room), x, y).unwrap();
    area.map_mut().add_vector(Some(expected_room), x, y, 1, 1, 0x400);
    super::act45_live::process_quest_timers(&mut world, &mut area, &mut game, 2400);
    assert!(!world.objects.iter().any(|o| o.class == RED_PORTAL && o.shrine == 0x26));
    super::act45_live::process_quest_timers(&mut world, &mut area, &mut game, 3200);
    let state = &area.quests().unwrap().quest(int::CAIN).sp.a1q4;
    assert!(!state.portal_timer && state.portal_made);
    let portal = world.objects.iter().find(|o| o.class == RED_PORTAL && o.shrine == 0x26).unwrap();
    assert_eq!((portal.room, portal.position), (expected_room, [x, y]));
    let far = world.object(portal.pair.unwrap()).unwrap();
    assert_eq!((world.rooms[far.room].level, far.pair), (0x26, Some(portal.guid)));
    assert!(world.portal_hold[portal.room] && world.portal_hold[far.room]);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn inactive_quest_removal_selects_one_spawn_in_the_requested_act() {
    use super::object_effects::apply_quest_object_request;
    use crate::preset_resources::act1_town::moor_border::room_population::InactiveSpawn;
    use crate::quest::{Request, hooks, unit};

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    // Two eastern rooms share X. The later room in the world array was saved first.
    world.rooms[0].origin = [10, 10];
    world.rooms[1].origin = [20, 10];
    world.rooms[2].origin = [20, 20];
    let spawn = |class, record| InactiveSpawn {
        class, position: [0; 2], guid: record as i32, dead: false, type_flags: 0, umods: [0; 9],
        name_seed: 0, boss_no: 0, deleted: false, record,
    };
    world.population.inactive[0] = vec![spawn(0x92, 0)];
    world.population.inactive[1] = vec![spawn(0x92, 4)];
    world.population.inactive[2] = vec![spawn(0x109, 3), spawn(0x92, 2), spawn(0x92, 1)];
    let remove = |act, class| Request::RemoveInactive { act, unit_type: unit::MONSTER, class };
    assert!(!apply_quest_object_request(&mut world, &mut area, &mut game, &remove(hooks::ACT_V, 0x92)).unwrap());
    assert!(apply_quest_object_request(&mut world, &mut area, &mut game, &remove(hooks::ACT_I, 0x92)).unwrap());
    assert!(apply_quest_object_request(&mut world, &mut area, &mut game, &remove(hooks::ACT_I, 0x20F)).unwrap());
    let records = |room: usize| world.population.inactive[room].iter().map(|spawn| spawn.record).collect::<Vec<_>>();
    assert_eq!(records(0), [0]);
    assert_eq!(records(1), [4]);
    assert_eq!(records(2), [3, 1]);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn quest_town_portal_searches_from_the_requested_cell_and_refuses_a_blocked_field() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, room) = build_world_area_game(&source, stage, &mut archives);
    let [x, y] = room_center(&world, room);
    // A preliminary search with mask 0x400 would pick the west side. The portal's
    // footprint also checks bit 1, so the first free cell on the same ring is east.
    let map = area.map_mut();
    map.remove_vector(Some(room), x, y, 11, 11, 0x3e01);
    map.add_vector(Some(room), x, y, 1, 1, 0x400);
    map.add_vector(Some(room), x - 2, y, 1, 1, 1);
    let spawn = crate::quest::Spawn::Portal { class: TOWN_PORTAL, room: Some(room as u32), x, y, level: TOWN_LEVEL, mode: 0 };
    let mut linked = Vec::new();
    let target = super::act45_live::spawn_world_unit(&mut world, &mut area, &mut game, &spawn, &mut linked, &mut Vec::new())
        .expect("town portal");
    assert_eq!([target.x, target.y], [x + 2, y]);
    let portal = world.object(target.guid).unwrap();
    assert_eq!(portal.position, [target.x, target.y]);
    assert_eq!(linked, [target.guid, portal.pair.unwrap()]);

    // No source cell means no portal, including through the return-portal fallback.
    for grid in &mut area.map_mut().rooms {
        grid.cells.fill(1);
    }
    linked.clear();
    let before = world.objects.len();
    assert!(super::act45_live::spawn_world_unit(&mut world, &mut area, &mut game, &spawn, &mut linked, &mut Vec::new()).is_none());
    // The Cow recipe's first search can succeed on this grid. The field search must still run.
    let town = world.rooms.iter().position(|r| r.level == TOWN_LEVEL).unwrap();
    let [x, y] = room_center(&world, town);
    assert!(super::act45_live::find_spawnable_location(area.map_mut(), town, [x, y], 3, 0x400, 100).is_some());
    let cow = crate::quest::Spawn::Found {
        size: 3,
        mask: 0x400,
        distance: 4,
        inner: Box::new(crate::quest::Spawn::Portal { class: RED_PORTAL, room: Some(town as u32), x, y, level: 39, mode: 0 }),
    };
    assert!(super::act45_live::spawn_world_unit(&mut world, &mut area, &mut game, &cow, &mut linked, &mut Vec::new()).is_none());
    assert!(linked.is_empty());
    assert_eq!(world.objects.len(), before);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cube_quest_hooks_and_cow_portal_gating() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, moor_room) = build_world_area_game(&source, stage, &mut archives);
    let town_room = world.rooms.iter().position(|r| r.level == TOWN_LEVEL && r.size[0] >= 3 && r.size[1] >= 3).unwrap();
    let town_pos = room_center(&world, town_room);
    let moor_pos = room_center(&world, moor_room);

    // 1. CubeQuestHook::StaffAssembled -> A2Q2 & KhalimsWill -> A3Q2.
    handle_cube_quest_hooks(
        &mut world,
        &mut area,
        &mut game,
        0,
        &[CubeQuestHook::StaffAssembled, CubeQuestHook::KhalimsWill],
    )
    .unwrap();
    {
        let q = area.st.quests.as_ref().unwrap();
        let p = q.player_by_client(0).unwrap();
        assert!(q.qget(p, real::STAFF, qs::STEP11), "StaffAssembled sets A2Q2 STEP11");
    }

    // Even a player who has completed Baal cannot open the portal in the Blood Moor.
    let player = area.quests().unwrap().player_by_client(0).unwrap();
    area.quests_mut().unwrap().qset(player, real::EVE, qs::COMPLETED);
    area.st.units[0].pos = (moor_pos[0], moor_pos[1]);
    area.st.units[0].room = Some(moor_room as u32);
    game.clients[0].room = Some(moor_room as u32);
    assert!(!cube_cow_portal_output(&mut world, &mut area, &mut game, 0), "refused outside Rogue Encampment");
    let refusal = super::portal::player_sound(game.clients[0].guid, 0x14);
    assert_eq!(game.clients[0].event_sound.take(), Some((refusal, Some(0))));

    // A town room's geometric center need not be open terrain. Give the quest a clear
    // first probe, then obstruct only the portal footprint at its result.
    let [x, y] = town_pos;
    area.map_mut().remove_vector(Some(town_room), x, y, 11, 11, 0x3e01);
    area.map_mut().add_vector(Some(town_room), x - 1, y + 1, 1, 1, 0x1000);
    area.quests_mut().unwrap().qunset(player, real::EVE, qs::COMPLETED);
    area.st.units[0].pos = (town_pos[0], town_pos[1]);
    area.st.units[0].room = Some(town_room as u32);
    game.clients[0].room = Some(town_room as u32);
    game.clients[0].unit.as_mut().unwrap().position = (town_pos[0] as u32, town_pos[1] as u32);
    let out_before = queued_bytes(&game.clients[0]).len();
    assert!(!cube_cow_portal_output(&mut world, &mut area, &mut game, 0), "refused without Baal completion");
    assert_eq!(queued_bytes(&game.clients[0]).len(), out_before);
    let client = &game.clients[0];
    assert_eq!(client.event_sound, Some((super::portal::player_sound(client.guid, 0x14), Some(0))));

    // The first probe returns [x - 1, y + 1]. The nearest free footprint is two cells west.
    area.quests_mut().unwrap().qset(player, real::EVE, qs::COMPLETED);
    assert!(!area.quests().unwrap().game_flag(real::CAIN, qs::STEP11));
    assert!(!world.objects.iter().any(|o| o.class == RED_PORTAL && o.shrine == 39));
    assert!(cube_cow_portal_output(&mut world, &mut area, &mut game, 0), "cow portal opens in Rogue Encampment");
    let cow_portals: Vec<_> = world.objects.iter().filter(|o| o.class == RED_PORTAL && o.shrine == 39).collect();
    assert_eq!(cow_portals.len(), 1);
    assert_eq!((cow_portals[0].room, cow_portals[0].position), (town_room, [x - 3, y + 1]));
    assert!(area.quests().unwrap().game_flag(real::CAIN, qs::STEP11));

    // The portal is limited to one per game.
    assert!(!cube_cow_portal_output(&mut world, &mut area, &mut game, 0), "second cow portal refused");
}

/// The cube queues the transmute sound after creating the portal. The owner receives the sound
/// (0x2C) before the portal (0x51).
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cow_recipe_sends_the_transmute_sound_before_the_red_portal() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let town_room = source.start.room;
    let town_pos = source.start.subtile;
    area.st.units[0].pos = (town_pos[0], town_pos[1]);
    area.st.units[0].room = Some(town_room as u32);
    game.clients[0].room = Some(town_room as u32);
    game.clients[0].unit.as_mut().unwrap().position = (town_pos[0] as u32, town_pos[1] as u32);
    game.clients[0].connection_state = crate::egress::frame::STATE_IN_GAME;
    {
        let q = area.st.quests.as_mut().unwrap();
        let p = q.player_by_client(0).unwrap();
        q.qset(p, real::EVE, qs::COMPLETED);
    }
    for (x, code) in [b"leg ", b"tbk "].into_iter().enumerate() {
        let loot = area.st.loot.as_mut().unwrap();
        let data = Arc::clone(&loot.data);
        let class_id = data.tables.class_from_code(u32::from_le_bytes(*code)).unwrap();
        let ctx = generate::drop_context(class_id, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
        let mut item = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).unwrap();
        item.mode = item_mode::CONTAINER;
        item.page = crate::item::cube::PAGE_CUBE;
        item.pos = (x as i32, 0);
        loot.inventory(0).items.push(item);
    }
    let sent_before = queued_bytes(&game.clients[0]).len();
    let result = area
        .cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
            kind == crate::item::cube::SpecialOutput::Cow && cube_cow_portal_output(&mut world, area, game, 0)
        })
        .unwrap();
    assert_eq!(result.special, vec![(1, true)], "the cow recipe opens the portal");
    area.game_loop(&mut game).unwrap();
    let all = queued_bytes(&game.clients[0]);
    let sent = &all[sent_before..];
    let sound = sent
        .windows(8)
        .position(|w| w[0] == 0x2C && u32::from_le_bytes([w[2], w[3], w[4], w[5]]) == 1 && u16::from_le_bytes([w[6], w[7]]) == 4)
        .unwrap_or_else(|| panic!("no transmute sound: {sent:02x?}"));
    let portal = sent
        .windows(8)
        .position(|w| w[0] == 0x51 && w[1] == 2 && u16::from_le_bytes([w[6], w[7]]) == RED_PORTAL as u16)
        .unwrap_or_else(|| panic!("no red portal 0x51: {sent:02x?}"));
    assert!(sound < portal, "0x2C at {sound} before 0x51 at {portal}: {sent:02x?}");
    assert_eq!(
        sent.windows(8).filter(|w| w[0] == 0x2C && u16::from_le_bytes([w[6], w[7]]) == 4).count(),
        1,
        "one transmute sound: {sent:02x?}"
    );
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cow_recipe_after_town_scroll_refuses_privately_and_keeps_inputs() {
    cow_recipe_after_town_scroll(false);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cow_recipe_after_town_scroll_shows_portal_before_private_transmute_sound() {
    cow_recipe_after_town_scroll(true);
}

fn cow_recipe_after_town_scroll(eligible: bool) {
    use crate::egress::frame;
    use crate::item::{cube::{PAGE_CUBE, SpecialOutput}, pickup::Status};
    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

    // Keep packet order and every sound, including an unexpected listener or unit.
    fn events(client: &Client, offset: usize) -> Vec<Vec<u8>> {
        let bytes = queued_bytes(client);
        let mut rest = &bytes[offset..];
        let mut events = Vec::new();
        while !rest.is_empty() {
            let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("invalid room output: {rest:02x?}") };
            let (packet, tail) = rest.split_at(size);
            if matches!(packet[0], 0x2C | 0x51) {
                match ServerMessage::decode(packet).unwrap() {
                    ServerMessage::PlaySound(_) => events.push(packet.to_vec()),
                    ServerMessage::WorldObject(o) if o.object == RED_PORTAL as u16 => events.push(packet.to_vec()),
                    _ => {}
                }
            }
            rest = tail;
        }
        events
    }

    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, map) = populated_world(&source, stage);
    let town = world.rooms.iter().position(|r| r.level == TOWN_LEVEL && r.size[0] >= 3 && r.size[1] >= 3).unwrap();
    let (mut area, mut game) = place_player(&mut world, map, town, &mut archives);
    let [x, y] = room_center(&world, town);
    area.map_mut().remove_vector(Some(town), x, y, 11, 11, 0x3e01);
    world.add_players(2);
    world.clients[town] = 2;
    game.clients[0].connection_state = frame::STATE_IN_GAME;
    game.clients[0].adjacent_rooms = vec![town as u32];
    let mut observer = game.clients[0].clone();
    observer.client_no = 2;
    observer.guid = 2;
    observer.char_name = b"Observer".to_vec();
    observer.unit.as_mut().unwrap().position = ((x + 4) as u32, y as u32);
    game.clients.push(observer);
    area.add_player(&game, &player_spec(1), &[]);
    let q = area.quests_mut().unwrap();
    let player = q.player_by_client(0).unwrap();
    q.players[player].level = Some(TOWN_LEVEL);
    if eligible {
        q.qset(player, real::EVE, qs::COMPLETED);
    }

    let loot = area.st.loot.as_mut().unwrap();
    let data = Arc::clone(&loot.data);
    for (guid, code, mode, page, column) in [
        (101, b"leg ", item_mode::CONTAINER, PAGE_CUBE, 0),
        (102, b"tbk ", item_mode::CONTAINER, PAGE_CUBE, 1),
        (103, b"tsc ", item_mode::BELT, generate::PAGE_NONE, 0),
    ] {
        let class = data.tables.class_from_code(u32::from_le_bytes(*code)).unwrap();
        let ctx = generate::drop_context(class, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
        let mut item = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).unwrap();
        item.guid = guid;
        item.mode = mode;
        item.page = page;
        item.pos = (column, 0);
        loot.inventory(0).items.push(item);
    }

    area.game_loop(&mut game).unwrap();
    assert!(!game.clients[0].linked && !area.player_sound_pending(&game, 0));
    let offsets = [0, 1].map(|i| queued_bytes(&game.clients[i]).len());
    assert_eq!(area.use_belt_at(&mut game, 0, 103, false, true, None), Some(Status::Ok));
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!((inventory.sound, inventory.sound_to_room), (Some(0x18), false));

    // The scroll owns the player's first room link. Replacing its sound must keep
    // that position, so a newly linked portal is visited before the player.
    let result = area.cube_transmute_with(&mut game, 0, &mut |kind, area, game| {
        kind == SpecialOutput::Cow && cube_cow_portal_output(&mut world, area, game, 0)
    }).unwrap();
    assert_eq!(result.special, [(1, eligible)]);
    let inventory = area.st.loot.as_mut().unwrap().inventory(0);
    for (guid, code) in [(101, b"leg "), (102, b"tbk ")] {
        let item = inventory.items.iter().find(|item| item.guid == guid);
        if eligible {
            assert!(item.is_none(), "ingredient {guid} was not consumed");
        } else {
            let item = item.expect("refused recipe keeps both ingredients");
            assert_eq!((item.code, item.mode, item.page), (u32::from_le_bytes(*code), item_mode::CONTAINER, PAGE_CUBE));
        }
    }
    let mut visible = Vec::new();
    if eligible {
        let portal = world.objects.iter().find(|o| o.class == RED_PORTAL && o.shrine == 39 && o.room == town).unwrap();
        visible.push(portal.init_packets(&game)[0].clone());
    }
    let mut private = visible.clone();
    private.push(super::portal::player_sound(game.clients[0].guid, if eligible { 4 } else { 0x14 }));
    area.game_loop(&mut game).unwrap();
    assert_eq!(events(&game.clients[0], offsets[0]), private);
    assert_eq!(events(&game.clients[1], offsets[1]), visible);

    // Visit the player again so a stale sound cannot hide behind an idle frame.
    let offsets = [0, 1].map(|i| queued_bytes(&game.clients[i]).len());
    frame::link_unit(&mut game, 0);
    area.game_loop(&mut game).unwrap();
    for (client, offset) in game.clients.iter().zip(offsets) {
        assert!(events(client, offset).is_empty());
    }
}

/// Chest timer 4 suppresses the default trap monster (0xea) only in Act I.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn object_event_slot4_dispatch_and_act_monster_trap_restriction() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, _game, moor_room) = build_world_area_game(&source, stage, &mut archives);
    let map = &mut area.st.map;
    let pos = room_center(&world, moor_room);

    // In the Blood Moor, callback 8 with trap class 0xea leaves slot 4 unarmed.
    let chest_a1 = world.create_object(map, 5, pos, moor_room, 0).unwrap();
    world.object_mut(chest_a1).unwrap().shrine = 8;
    world.trap_monsters.insert(world.rooms[moor_room].level, 0xea);
    let mut no_key = || false;
    let mut no_heal = |_| true;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 3,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: 1,
        has_gem: false,
        consume_key: &mut no_key,
        apply_well_healing: &mut no_heal,
    };
    let _ = world.operate_object(map, chest_a1, &mut ctx).unwrap();
    assert!(
        world.object_events.iter().all(|t| !(t.guid == chest_a1 && t.kind == slot::CHEST_TYPE)),
        "Act I suppresses 0xea monster trap dispatch"
    );

    // 2. When `trap_monster_class` is a valid non-0xea Act I skeleton/zombie class (e.g., 5),
    //    slot 4 (`CHEST_TYPE`) IS armed and fires cleanly on `dispatch_object_events`.
    let chest_ok = world.create_object(map, 5, [pos[0] + 2, pos[1]], moor_room, 0).unwrap();
    world.object_mut(chest_ok).unwrap().shrine = 8;
    world.trap_monsters.insert(world.rooms[moor_room].level, 5);
    let _ = world.operate_object(map, chest_ok, &mut ctx).unwrap();
    assert!(
        world.object_events.iter().any(|t| t.guid == chest_ok && t.kind == slot::CHEST_TYPE),
        "valid monster trap arms slot 4 CHEST_TYPE"
    );
    let next_frame = world.frame.wrapping_add(50);
    world.dispatch_object_events(map, next_frame).unwrap();
    assert!(
        world.object_events.iter().all(|t| !(t.guid == chest_ok && t.kind == slot::CHEST_TYPE)),
        "slot 4 CHEST_TYPE fired and cleared"
    );

    // 3. In Act II (level >= 40), `0xea` is NOT suppressed by the Act I restriction.
    let (source2, stage2) = WorldSource::generate_act2(&mut archives, super::generated::COMMITTED_MAP_SEED).unwrap();
    let mut world2 = World::new(&source2, stage2, super::tests::start(), super::tests::GAME).unwrap();
    let mut map2 = world2.map.take().unwrap();
    let town2 = source2.start.room;
    world2.swap_active(&mut map2, None, Some(town2)).unwrap();
    world2.init_new_rooms(&mut map2).unwrap();
    let pos2 = room_center(&world2, town2);
    let chest_a2 = world2.create_object(&mut map2, 5, pos2, town2, 0).unwrap();
    world2.object_mut(chest_a2).unwrap().shrine = 8;
    world2.trap_monsters.insert(world2.rooms[town2].level, 0xea);
    let _ = world2.operate_object(&mut map2, chest_a2, &mut ctx).unwrap();
    assert!(
        world2.object_events.iter().any(|t| t.guid == chest_a2 && t.kind == slot::CHEST_TYPE),
        "Act II+ allows 0xea monster trap slot 4"
    );
}

/// Timer effects must clear collision in the object's own act. Both act slices have identical
/// coordinates here, so using a local index on the full map would clear the Act I stamp instead of
/// Act II's.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn timer_remove_collision_clears_the_act_slice_room_not_the_local_index() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, moor_room) = build_world_area_game(&source, stage, &mut archives);
    let origin = room_center(&world, moor_room);
    let barrel = intact_barrel(&mut world, area.map_mut(), origin, moor_room);
    let (x, y, _, _, flag) = world.object(barrel).unwrap().stamp.expect("barrel stamps its collision");
    assert_ne!(flag, 0);

    let act_map = area.map().clone();
    let base = act_map.rooms.len();
    let mut full = act_map.clone();
    full.room_acts = vec![0; base];
    assert_eq!(full.append_act(1, act_map), base);
    *area.map_mut() = full;
    world.room_base = base;
    world.town_level = 40;
    let global = world.global_room(moor_room);
    assert_eq!(area.map().cell(Some(moor_room), x, y).unwrap() & flag, flag, "Act I copy stamped");
    assert_eq!(area.map().cell(Some(global), x, y).unwrap() & flag, flag, "Act II room stamped");

    apply_timer_effects(&mut world, &mut area, &mut game, barrel, &[ObjectEffect::RemoveCollision]).unwrap();
    assert_eq!(world.object(barrel).unwrap().stamp, None);
    assert_eq!(area.map().cell(Some(global), x, y).unwrap() & flag, 0, "Act II stamp cleared");
    assert_eq!(area.map().cell(Some(moor_room), x, y).unwrap() & flag, flag, "Act I room untouched");
    assert_eq!(area.map().room_act(global), 1);
}

/// Map global room IDs into the current act before applying shrine effects. The portal pair must
/// connect the Act II shrine level to Lut Gholein and leave Act I untouched. A warping shrine uses
/// the same mapping to reach a monster in a neighboring Act II room.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn portal_and_warping_shrines_outside_act1_use_the_act_slice_and_its_town() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (_act1, mut area, mut game, _moor_room) = build_world_area_game(&source, stage, &mut archives);
    let (source2, stage2) = WorldSource::generate_act2(&mut archives, 0).unwrap();
    let (mut world, act2_map) = populated_world(&source2, stage2);
    assert_eq!(world.town_level, LUT_GHOLEIN);

    let act1_map = area.map().clone();
    let base = act1_map.rooms.len();
    let mut full = act1_map.clone();
    full.room_acts = vec![0; base];
    assert_eq!(full.append_act(1, act2_map), base);
    *area.map_mut() = full;
    world.room_base = base;

    let (shrine_guid, local, shrine_pos, near) = world
        .objects
        .iter()
        .filter(|o| o.shape.operate == operate::ACTIVATE_SHRINE && world.rooms[o.room].level != LUT_GHOLEIN)
        .find_map(|o| {
            let near = world.near(o.room).iter().copied().find(|&n| n != o.room)?;
            Some((o.guid, o.room, o.position, near))
        })
        .expect("an Act II wilderness shrine with a near room");
    let shrine_level = world.rooms[local].level;
    let global = world.global_room(local);
    area.st.units[0].pos = (shrine_pos[0], shrine_pos[1]);
    area.st.units[0].room = Some(global as u32);
    game.clients[0].unit.as_mut().unwrap().position = (shrine_pos[0] as u32, shrine_pos[1] as u32);
    game.clients[0].room = Some(global as u32);
    world.clients[local] = 1;

    let portal_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(17, 0, 0, 0, 0));
    let [field, town] = portal_res.linked_portals[..] else {
        panic!("Portal shrine in Act II level {shrine_level:#x} opened no portal: {portal_res:?}")
    };
    let field_obj = world.object(field).unwrap().clone();
    let town_obj = world.object(town).unwrap().clone();
    assert_eq!(field_obj.class, TOWN_PORTAL);
    assert_eq!(town_obj.class, TOWN_PORTAL);
    assert_eq!(world.rooms[field_obj.room].level, shrine_level, "field portal in the shrine's level");
    assert_eq!(world.rooms[town_obj.room].level, LUT_GHOLEIN, "linked portal in the Act II town");
    assert_eq!(town_obj.shrine, shrine_level as u8, "LinkPortal records the source level");
    assert_eq!((field_obj.pair, town_obj.pair), (Some(town), Some(field)));
    assert_eq!((field_obj.timer_owner, town_obj.timer_owner), (Some(1), Some(1)));
    for object in [&field_obj, &town_obj] {
        let room = world.global_room(object.room);
        assert_eq!(area.map().room_act(room), 1);
        if let Some((x, y, _, _, flag)) = object.stamp {
            assert_eq!(area.map().cell(Some(room), x, y).unwrap() & flag, flag, "stamp in the Act II slice room");
        }
    }
    assert!(area.map().rooms[..base] == act1_map.rooms[..], "Act I rooms untouched");

    let mon_guid = 9002;
    area.add_spawns(
        &game,
        &[SpawnSpec {
            guid: mon_guid,
            x: shrine_pos[0] + 3,
            y: shrine_pos[1],
            seed: (101, 202),
            room: world.global_room(near) as u32,
            class: None,
            creation_level: None,
        }],
        1,
    );
    let warp_res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, dummy_shrine_row(20, 0, 0, 0, 0));
    assert_eq!(warp_res.promoted_monster, Some(mon_guid), "monster in a near Act II room promoted");
}
