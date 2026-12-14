//! Paladin skills and aura behavior.

use super::*;

/// Prints the installed Paladin skill rows (96..=125) and their missiles.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_paladin_rows() {
    let rules = &shared().rules;
    let mut missiles = std::collections::BTreeSet::new();
    for id in 96..=125usize {
        let s = &rules.skills[id];
        println!("skill {id} {s:?}");
        missiles.extend(s.srvmissile.iter().filter(|&&m| m >= 0).map(|&m| m as usize));
    }
    let mut queue: Vec<usize> = missiles.iter().copied().collect();
    while let Some(m) = queue.pop() {
        let r = &rules.missiles[m];
        for n in r.sub_missile.iter().chain(&r.hit_sub_missile).filter(|&&n| n >= 0) {
            if missiles.insert(*n as usize) {
                queue.push(*n as usize);
            }
        }
    }
    for m in missiles {
        println!("missile {m} {:?}", rules.missiles[m]);
    }
}

use std::collections::BTreeMap;

use super::skill_pal::{self, PalEvent};
use crate::monster::live::PlayerSpec;

// ---- CPU vectors ----

/// Roll fixed-point damage with a minimum of one whole point and at least one point between the
/// bounds.
#[test]
fn pal_roll_random_damage_vectors() {
    let mut seed = Seed::from_words(0x1357_9BDF, 666);
    assert_eq!(skill_pal::roll_random_damage(2, 5, &mut seed), 565);
    assert_eq!(seed.words(), (244_475_189, 135_350_077));
    let mut seed = Seed::from_words(0x1357_9BDF, 666);
    assert_eq!(skill_pal::roll_random_damage(1, 1, &mut seed), 309);
    let mut seed = Seed::from_words(0, 50);
    assert_eq!(skill_pal::roll_random_damage(0, 0, &mut seed), 306);
}

/// Increase radius by 0x2580 and angle by 0x10 per step. Truncate sine products and append only
/// changed cells until 77 waypoints. Check starts at both cell origins and centers.
#[test]
fn pal_circular_path_vectors() {
    let p = skill_pal::build_circular_path((100 << 16, 100 << 16));
    assert_eq!(p.len(), 77);
    assert_eq!(&p[..6], &[(100, 101), (99, 101), (98, 101), (98, 100), (97, 100), (97, 99)]);
    assert_eq!(&p[74..], &[(105, 87), (107, 88), (109, 90)]);
    let q = skill_pal::build_circular_path(((100 << 16) | 0x8000, (200 << 16) | 0x8000));
    assert_eq!(&q[..4], &[(100, 201), (99, 201), (98, 201), (98, 200)]);
    assert_eq!(q[76], (113, 195));
}

/// Without a sequence or with an event on its first row, the attack frame is 7. A first row without
/// an event gives -1 because the loop rereads that row.
#[test]
fn pal_attack_frame_index_vectors() {
    assert_eq!(skill_pal::attack_frame_index(None), 7);
    let charge = crate::monster::sequences::player_table(4, 0).unwrap();
    assert_eq!(skill_pal::attack_frame_index(Some(charge.rows)), 7);
    let jab = crate::monster::sequences::player_table(1, 0).unwrap();
    assert_eq!(skill_pal::attack_frame_index(Some(jab.rows)), -1);
}

#[test]
fn charge_cannot_reacquire_a_departed_player_at_path_end() {
    let game = Game { clients: vec![placed_archer()], ..Game::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    for departed in [false, true] {
        let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[spawn]);
        let mut rows = vec![SkillRow::default(); 108];
        rows[107].srvdofunc = 67;
        area.st.combat.rules = Some(CombatRules { skills: rows.into(), ..Default::default() });
        area.st.combat.pal.skills.insert((1, 107), skill_pal::SkillVars {
            flags: 0x1003,
            params: [UNIT_PLAYER as i32, ARCHER_GUID as i32, 0, 7],
        });
        if departed {
            area.remove_player(0);
        } else {
            area.st.units[0].mode = pmode::DEATH;
        }
        area.with_ctx(|ctx| {
            assert!(HitHost::in_melee_range(ctx, 1, 0, 3));
            assert_eq!(ctx.find_next_unit_in_area(1, (0, 0), 3, ARCHER_GUID), (None, 0));
            ctx.pal_do(1, 107, 1);
        });
        assert_eq!(area.st.combat.pal.log.last(), Some(&PalEvent::Skill { frame: game.frame, unit: 1, skill: 107, func: 67, ok: !departed }));
    }
}

/// Conversion by a level-5 caster halves the life of a level-10 target from 30/40 to 15/20.
#[test]
fn pal_conversion_life_vectors() {
    assert_eq!(skill_pal::conversion_scaled_life(30 << 8, 40 << 8, 5, 10), (3840, 5120));
    assert_eq!(skill_pal::conversion_scaled_life(0, 40 << 8, 5, 10), (1, 5120));
    assert_eq!(skill_pal::conversion_scaled_life(40 << 8, 40 << 8, 10, 10), (40 << 8, 40 << 8));
}

#[test]
fn pal_shield_prefers_right_arm_and_ignores_broken_disabled_or_stale_flag() {
    let game = Game { clients: vec![placed_archer()], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
    let sword = |guid| Equipped { guid, profile: WeaponProfile { types: vec![45], ..Default::default() }, ..Default::default() };
    let shield = |guid, broken, disabled| Equipped {
        guid,
        profile: WeaponProfile { types: vec![crate::item::tables::item_type::ANY_SHIELD], ..Default::default() },
        broken,
        disabled,
        ..Default::default()
    };

    // Right arm shield alongside a left arm weapon.
    area.st.combat.arms.insert(0, Arms { weapon: Some(shield(10, false, false)), other: Some(sword(20)), ..Default::default() });
    assert_eq!(area.with_ctx(|ctx| ctx.pal_shield(0).map(|s| s.guid)), Some(10));

    // Left arm shield alongside a right arm weapon.
    area.st.combat.arms.insert(0, Arms { weapon: Some(sword(20)), other: Some(shield(11, false, false)), ..Default::default() });
    assert_eq!(area.with_ctx(|ctx| ctx.pal_shield(0).map(|s| s.guid)), Some(11));

    // Both arms holding shields: right arm takes precedence unless broken or disabled.
    area.st.combat.arms.insert(0, Arms { weapon: Some(shield(10, false, false)), other: Some(shield(11, false, false)), ..Default::default() });
    assert_eq!(area.with_ctx(|ctx| ctx.pal_shield(0).map(|s| s.guid)), Some(10));
    area.st.combat.arms.insert(0, Arms { weapon: Some(shield(10, true, false)), other: Some(shield(11, false, false)), ..Default::default() });
    assert_eq!(area.with_ctx(|ctx| ctx.pal_shield(0).map(|s| s.guid)), Some(11));
    area.st.combat.arms.insert(0, Arms { weapon: Some(shield(10, false, true)), other: Some(shield(11, false, false)), ..Default::default() });
    assert_eq!(area.with_ctx(|ctx| ctx.pal_shield(0).map(|s| s.guid)), Some(11));

    // A stale shields entry cannot turn a non-shield, broken shield or disabled shield into a valid shield.
    area.st.combat.shields.push(0);
    for arms in [
        Arms { weapon: Some(sword(20)), other: Some(sword(21)), ..Default::default() },
        Arms { weapon: Some(shield(10, true, false)), other: Some(sword(21)), ..Default::default() },
        Arms { weapon: Some(sword(20)), other: Some(shield(11, true, false)), ..Default::default() },
        Arms { weapon: Some(shield(10, false, true)), other: Some(sword(21)), ..Default::default() },
        Arms { weapon: Some(sword(20)), other: Some(shield(11, false, true)), ..Default::default() },
    ] {
        area.st.combat.arms.insert(0, arms);
        assert!(area.with_ctx(|ctx| ctx.pal_shield(0)).is_none());
    }
}

/// With run speed 9 and Charge parameter 150, the extra 50 gives twice the base velocity, or 0x1200
/// in fixed point.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn pal_installed_charge_columns() {
    let rules = &shared().rules;
    assert_eq!(rules.classes[3].run_velocity, 9);
    assert_eq!(rules.skills[107].param[0], 150);
    assert_eq!(apply_percent(rules.classes[3].run_velocity << 8, rules.skills[107].param[0] + 0x32, 100), 0x1200);
    assert_eq!((rules.skills[107].anim, rules.skills[107].seqnum), (18, 4));
}

// ---- Live player commands and action markers ----

fn melee_pair(skill: i32) -> (Area, Game, UnitId) {
    use inventory_moves::equipped;

    let (mut area, _) = inventory_moves::loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"buc ", |i| equipped(5)(i))]);
    let mut caster = placed_archer();
    caster.class = 3;
    let vitals = caster.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    caster.player_list.push(PlayerListEntry {
        guid: OBSERVER_GUID,
        relationship_flags: crate::egress::frame::relation::HOSTILE,
        ..Default::default()
    });
    let mut peer = observer_client(0xFFFF).client;
    peer.room = caster.room;
    peer.unit.as_mut().unwrap().position = (100, 102);
    let game = Game { clients: vec![caster, peer], ..Default::default() };
    let target = area.add_player(&game, &observer_spec(), &[]);
    area.st.units[0].class = 3;
    area.st.units[0].class_id = 3;
    item_bridge::sync_arms(&mut area.st, 0);
    area.st.combat.skill_levels.entry(0).or_default().insert(skill, 1);
    area.select_skill(0, skill, true);
    (area, game, target)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn paladin_strikes_recheck_departures_without_reversing_start_costs() {
    for (skill, cost) in [(96, 0), (97, 0), (111, 4), (116, 4)] {
        for player in [false, true] {
            let (mut area, mut game, peer) = melee_pair(skill);
            let (kind, guid, target) = if player {
                (UNIT_PLAYER, OBSERVER_GUID, peer)
            } else {
                // The hostile player's hireling is removed directly on departure.
                let mut lists = vec![summon::PetList::default(); merc_load::PETTYPE_HIREABLE + 1];
                lists[merc_load::PETTYPE_HIREABLE].pets.push(ZOMBIE_GUID);
                area.st.combat.summon.pets.insert(peer, lists);
                (UNIT_MONSTER, ZOMBIE_GUID, 1)
            };
            assert!(area.player_attack_hand(&game, 0, 0x06, kind, guid).is_none());
            assert_eq!(area.st.combat.current_skill[&0], skill);
            assert_eq!(area.st.units[0].target, Some(target));
            let mana = (100 - cost) << 8;
            assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
            if skill != 97 {
                assert_eq!(area.st.units[0].combat_queue[0].target, target);
            }
            area.free_departing_pets(&mut game, 1);
            area.remove_player(1);
            let seed = area.st.units[0].seed.clone();
            let life = area.st.units[0].stat(stat::HITPOINTS);
            area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
            assert_eq!(area.st.units[0].target, None, "skill {skill}");
            assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
            assert_eq!(area.st.units[0].stat(stat::HITPOINTS), life);
            assert_eq!(area.st.units[0].seed, seed);
            assert!(!area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, .. })));
            assert!(!area.st.combat.pal.log.iter().any(|e| matches!(e, PalEvent::Convert { .. })));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn smite_checks_corpse_at_start_and_reach_at_payment() {
    for approach in [false, true] {
        for mode in [mode::DEATH, mode::DEAD] {
            let (mut area, mut game, _) = melee_pair(97);
            let request = if approach {
                area.st.units[1].pos = (110, 100);
                Some(area.player_attack_hand(&game, 0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap())
            } else {
                None
            };
            area.st.units[1].pos = (102, 100);
            area.st.units[1].mode = mode;
            area.st.units[1].set(stat::HITPOINTS, 0);
            if let Some(request) = request {
                area.retry_interact(&mut game, request);
            } else {
                area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
            }
            assert_eq!(area.st.combat.current_skill[&0], 97);
            assert_eq!(area.st.units[0].target, (mode == mode::DEATH).then_some(1));
            assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
            // Once tracked, a registered victim can finish dying before impact.
            area.st.units[1].mode = mode::DEAD;
            area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
            let paid = if mode == mode::DEATH { 2 } else { 0 };
            assert_eq!(area.st.units[0].stat(cstat::MANA), (100 - paid) << 8);
        }
    }
    let (mut area, game, _) = melee_pair(97);
    area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    area.st.units[1].pos = (110, 100);
    area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
    assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn smite_and_holy_shield_follow_equipped_shield_arm_and_usability() {
    use crate::item::{body::FLAG_BROKEN, generate::flag::DISABLED};
    use inventory_moves::equipped;

    const SMITE: i32 = 97;
    const HOLY_SHIELD: i32 = 117;
    const STAT_SKILL_ARMOR_PERCENT: u32 = 171;
    const STAT_ITEM_ARMOR_PERCENT: u32 = 16;

    let setup = |shield_loc: u8, weapon_loc: u8| -> (Area, Game, u32) {
        let items: [(&[u8; 4], fn(&mut crate::item::generate::Item)); 2] = if shield_loc == 4 {
            [(b"buc ", |i| equipped(4)(i)), (b"ssd ", |i| equipped(5)(i))]
        } else {
            [(b"buc ", |i| equipped(5)(i)), (b"ssd ", |i| equipped(4)(i))]
        };
        assert_eq!(shield_loc + weapon_loc, 9);
        let (mut area, guids) = inventory_moves::loot_area(&items);
        let shield_guid = guids[0];
        let mut caster = placed_archer();
        caster.class = 3;
        let vitals = caster.unit.as_mut().unwrap();
        vitals.mana = 100 << 8;
        vitals.max_mana = vitals.mana;
        let game = Game { clients: vec![caster], ..Default::default() };
        {
            let u = &mut area.st.units[0];
            u.class = 3;
            u.class_id = 3;
            u.set(stat::ARMORCLASS, 100);
            u.set(stat::DEXTERITY, 40);
            u.set(STAT_SKILL_ARMOR_PERCENT, 10);
            u.set(STAT_ITEM_ARMOR_PERCENT, 5);
            u.set(stat::TOBLOCK, 20);
            u.set(stat::LEVEL, 30);
        }
        item_bridge::sync_arms(&mut area.st, 0);
        let levels = area.st.combat.skill_levels.entry(0).or_default();
        levels.insert(SMITE, 1);
        levels.insert(HOLY_SHIELD, 1);
        area.select_skill(0, SMITE, true);
        (area, game, shield_guid)
    };

    for (shield_loc, weapon_loc) in [(4u8, 5u8), (5u8, 4u8)] {
        // Valid shield in either arm enables Holy Shield start, defense bonus, block rate and Smite.
        let (mut area, game, shield_guid) = setup(shield_loc, weapon_loc);
        assert_eq!(area.with_ctx(|ctx| ctx.pal_shield(0).map(|s| s.guid)), Some(shield_guid), "arm {shield_loc}");
        assert!(area.with_ctx(|ctx| ctx.pal_start(0, HOLY_SHIELD, 1)), "arm {shield_loc}: Holy Shield start");
        area.with_ctx(|ctx| ctx.sorc_do(0, HOLY_SHIELD, 1));
        assert!(area.st.units[0].state(101), "arm {shield_loc}: STATE_holyshield");
        assert_eq!(area.with_ctx(|ctx| ctx.holy_shield_defense_percent(0)), 25, "arm {shield_loc}: Holy Shield bonus");
        assert_eq!(area.with_ctx(|ctx| HitHost::defense(ctx, 0)), 154, "arm {shield_loc}: Holy Shield defense");
        assert_eq!(area.with_ctx(|ctx| ctx.player_block_rate(0, 1)), 26, "arm {shield_loc}: block rate");

        let hp_before = area.st.units[1].stat(stat::HITPOINTS);
        area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
        assert_eq!(area.st.combat.current_skill.get(&0), Some(&SMITE), "arm {shield_loc}: Smite started");
        assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
        area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
        assert_eq!(area.st.units[0].stat(cstat::MANA), 98 << 8, "arm {shield_loc}: Smite pays 2 mana");
        assert!(area.st.units[1].stat(stat::HITPOINTS) < hp_before, "arm {shield_loc}: Smite deals damage");
        assert!(
            area.st.combat.pal.log.iter().any(|e| matches!(e, PalEvent::Skill { unit: 0, skill: SMITE, func: 150, ok: true, .. })),
            "arm {shield_loc}: Smite logged ok"
        );

        // Broken or disabled shield refuses Smite (0 mana spent, returns false) and drops Holy Shield defense.
        for bad_flag in [FLAG_BROKEN, DISABLED] {
            let (mut area, game, shield_guid) = setup(shield_loc, weapon_loc);
            area.with_ctx(|ctx| ctx.sorc_do(0, HOLY_SHIELD, 1));
            assert_eq!(area.with_ctx(|ctx| ctx.holy_shield_defense_percent(0)), 25);
            assert_eq!(area.with_ctx(|ctx| HitHost::defense(ctx, 0)), 154);

            // Start Smite while usable, then break or disable the shield before the action marker.
            area.player_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
            assert_eq!(area.st.combat.current_skill.get(&0), Some(&SMITE));
            {
                let inv = area.st.loot.as_mut().unwrap().inventory(0);
                let shield = inv.items.iter_mut().find(|i| i.guid == shield_guid).unwrap();
                shield.flags |= bad_flag;
            }
            crate::item::stats::sync_player(&mut area.st, 0, 0);
            item_bridge::sync_arms(&mut area.st, 0);
            // A stale shields entry must not bypass arm/usability checks.
            area.st.combat.shields.push(0);

            let copy = if shield_loc == 4 {
                area.st.combat.arms[&0].weapon.as_ref().unwrap()
            } else {
                area.st.combat.arms[&0].other.as_ref().unwrap()
            };
            assert_eq!(copy.broken, bad_flag == FLAG_BROKEN, "arm {shield_loc} flag {bad_flag:#x}");
            assert_eq!(copy.disabled, bad_flag == DISABLED, "arm {shield_loc} flag {bad_flag:#x}");
            assert!(area.with_ctx(|ctx| ctx.pal_shield(0)).is_none(), "arm {shield_loc} flag {bad_flag:#x}");
            assert!(!area.with_ctx(|ctx| ctx.pal_start(0, HOLY_SHIELD, 1)), "arm {shield_loc} flag {bad_flag:#x}");
            assert_eq!(area.with_ctx(|ctx| ctx.holy_shield_defense_percent(0)), 0, "arm {shield_loc} flag {bad_flag:#x}: no Holy Shield bonus");
            assert_eq!(area.with_ctx(|ctx| HitHost::defense(ctx, 0)), 126, "arm {shield_loc} flag {bad_flag:#x}: defense without shield");
            assert_eq!(area.with_ctx(|ctx| ctx.player_block_rate(0, 1)), 0, "arm {shield_loc} flag {bad_flag:#x}: block without shield");

            let hp_before = area.st.units[1].stat(stat::HITPOINTS);
            area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
            assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8, "arm {shield_loc} flag {bad_flag:#x}: 0 mana spent");
            assert_eq!(area.st.units[1].stat(stat::HITPOINTS), hp_before, "arm {shield_loc} flag {bad_flag:#x}: no damage");
            assert!(
                area.st.combat.pal.log.iter().any(|e| matches!(e, PalEvent::Skill { unit: 0, skill: SMITE, func: 150, ok: false, .. })),
                "arm {shield_loc} flag {bad_flag:#x}: Smite returned false"
            );
            assert!(
                !area.st.combat.pal.log.iter().any(|e| matches!(e, PalEvent::Strike { unit: 0, skill: SMITE, .. })),
                "arm {shield_loc} flag {bad_flag:#x}: no strike"
            );
            assert!(!area.with_ctx(|ctx| ctx.pal_do(0, SMITE, 1)), "arm {shield_loc} flag {bad_flag:#x}: direct pal_do false");
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn zeal_replaces_only_the_departed_victim() {
    for departed in [false, true] {
        let (mut area, game, peer) = melee_pair(106);
        area.player_attack(&game, 0, UNIT_PLAYER, OBSERVER_GUID);
        assert_eq!(area.st.combat.skill_params[&0][2], OBSERVER_GUID as i32);
        assert_eq!(area.st.units[0].stat(cstat::MANA), 98 << 8);
        if departed {
            area.remove_player(1);
        } else {
            area.st.units[peer as usize].mode = pmode::DEATH;
            area.st.units[peer as usize].set(stat::HITPOINTS, 0);
        }
        area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
        let expected = if departed { 1 } else { peer };
        assert!(area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, victim, .. } if *victim == expected)));
        assert_eq!(area.st.units[0].stat(cstat::MANA), 98 << 8);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charge_drops_a_departed_path_target_and_refuses_a_late_click() {
    for before_click in [false, true] {
        let (mut area, mut game, peer) = melee_pair(107);
        game.clients[1].unit.as_mut().unwrap().position = (100, 110);
        if before_click {
            area.remove_player(1);
        }
        area.player_attack(&game, 0, UNIT_PLAYER, OBSERVER_GUID);
        if before_click {
            assert!(!area.st.combat.current_skill.contains_key(&0));
            assert_eq!(area.st.units[0].stat(cstat::PIERCE_IDX), 0);
            assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
            continue;
        }
        assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().target_unit.unwrap().id, peer);
        assert_eq!(area.st.units[0].stat(cstat::MANA), 91 << 8);
        area.remove_player(1);
        area.with_ctx(|ctx| ctx.player_mode_event(0, 0, 0));
        assert_eq!(area.st.units[0].target, None);
        assert!(area.st.units[0].path.dynamic.as_ref().unwrap().target_unit.is_none());
        assert_eq!(area.st.units[0].stat(cstat::MANA), 91 << 8);
    }
}

// ---- TCP: a scripted Paladin, a partied ally and an idle observer ----

const ALLY_GUID: u32 = OBSERVER_GUID;
const IDLE_GUID: u32 = 3;
const PALADIN: UnitId = 0;
const ALLY: UnitId = 1;

#[derive(Clone, Copy, Debug)]
enum Step {
    /// 0x3C on the right hand.
    Right(u16),
    /// 0x3C on the left hand.
    Left(u16),
    /// 0x06 on the zombie.
    Zombie,
    /// 0x06 on the partied ally.
    Ally,
    /// 0x05 at a point.
    At(i32, i32),
}

#[derive(Clone)]
struct Setup {
    zombie_x: i32,
    zombie_hp: i16,
    undead: bool,
    corpse: bool,
    shield: bool,
    levels: Vec<(i32, i32)>,
    frames: u32,
}

impl Default for Setup {
    fn default() -> Self {
        Self { zombie_x: 102, zombie_hp: 2000, undead: false, corpse: false, shield: false, levels: Vec::new(), frames: 300 }
    }
}

struct PalRun {
    paladin: Vec<Vec<u8>>,
    ally: Vec<Vec<u8>>,
    idle: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// One Paladin encounter: class 3 at (100, 100) with life 300 and mana 200 (party 1); the
/// partied ally (the barbarian observer, party 1) at (96, 104) with life 10 of 100; the idle
/// unpartied observer (guid 3) at (104, 96); the fixture zombie (MonStats ColdEffect -50,
/// optionally undead and `corpseSel`) at `zombie_x`; the steps at their frames; the installed
/// states.txt send flags.
fn pal_run(steps: &[(u32, Step)], setup: &Setup) -> PalRun {
    let mut config = mobile_encounter(setup.zombie_hp);
    config.rules.states = installed_states().clone();
    config.frames = setup.frames;
    config.spawns[0].x = setup.zombie_x;
    config.rules.class.cold_effect = [-50; 3];
    // Give the zombie fixture attack and AI switching flags.
    apply_installed_zombie_flags(&mut config.rules.class);
    if setup.undead {
        // MonStats lUndead (flag bit 11).
        config.rules.class.flags[1] |= 0x08;
    }
    if setup.corpse {
        // MonStats2 corpseSel (bit 7).
        config.rules.class.flags2 |= 0x80;
    }
    let client = &mut config.clients[0].client;
    client.class = 3;
    client.char_name = b"Paladin".to_vec();
    let unit = client.unit.as_mut().unwrap();
    (unit.hitpoints, unit.max_life, unit.mana, unit.max_mana) = (300 << 8, 300 << 8, 200 << 8, 200 << 8);
    let ally = config.clients[1].client.unit.as_mut().unwrap();
    (ally.hitpoints, ally.max_life) = (10 << 8, 100 << 8);
    let mut idle = observer_client(0xFFFF);
    idle.client.client_no = 3;
    idle.client.guid = IDLE_GUID;
    idle.client.char_name = b"Idle".to_vec();
    idle.client.unit.as_mut().unwrap().position = (104, 96);
    config.clients.push(idle);
    config.players.push(PlayerSpec { client: 2, seed: (0x0DDB_A11, 666), ..observer_spec() });

    let mut script = logon(3, b"Paladin");
    for &(frame, step) in steps {
        let command = match step {
            Step::Right(skill) | Step::Left(skill) => {
                script.push(0x3C);
                script.extend(skill.to_le_bytes());
                script.extend((if matches!(step, Step::Left(_)) { 0x8000u16 } else { 0 }).to_le_bytes());
                script.extend(u32::MAX.to_le_bytes());
                Command::SelectSkill { client: 0 }
            }
            Step::Zombie | Step::Ally => {
                let (kind, guid) = if matches!(step, Step::Zombie) { (1u32, ZOMBIE_GUID) } else { (0, ALLY_GUID) };
                script.push(0x06);
                script.extend(kind.to_le_bytes());
                script.extend(guid.to_le_bytes());
                Command::LeftSkillOnUnit { client: 0 }
            }
            Step::At(x, y) => {
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                Command::LeftSkillOnLocation { client: 0 }
            }
        };
        config.commands.push((frame, command));
    }
    // Every selected skill at level 1 unless the setup names a level.
    let mut levels: BTreeMap<i32, i32> = steps.iter().filter_map(|(_, s)| if let Step::Right(k) | Step::Left(k) = s { Some((i32::from(*k), 1)) } else { None }).collect();
    levels.extend(setup.levels.iter().copied());
    let shield = setup.shield;
    let (paladin, ally, idle, report) = serve_three(config, script, move |area| {
        equip_mobile_player(area, if shield { &[b"ssd ", b"buc "] } else { &[] });
        area.st.combat.skill_levels.insert(PALADIN, levels);
    });
    PalRun { paladin: packets(&paladin), ally: packets(&ally), idle: packets(&idle), report }
}

/// Serve an encounter with the Paladin's `script`, the ally's and the idle observer's logons.
fn serve_three(config: EncounterHost, script: Vec<u8>, setup: impl FnOnce(&mut Area) + Send + 'static) -> (Vec<u8>, Vec<u8>, Vec<u8>, EncounterReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || serve_encounter_with(&listener, &config, setup));
    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(240))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    // The server accepts in connection order: connect one at a time.
    let paladin = read(script);
    thread::sleep(Duration::from_millis(50));
    let ally = read(logon(4, b"Observer"));
    thread::sleep(Duration::from_millis(50));
    let idle = read(logon(4, b"Idle"));
    let report = server.join().unwrap().unwrap();
    (paladin.join().unwrap(), ally.join().unwrap(), idle.join().unwrap(), report)
}

/// Load the zombie's class and animation records.
pub(super) fn installed_zombie_class() -> &'static crate::monster::tables::MonClass {
    static CLASS: OnceLock<crate::monster::tables::MonClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
        let monstats = read(crate::monster::monstats::MONSTATS_MEMBER);
        let monstats2 = read(crate::monster::monstats::MONSTATS2_MEMBER);
        let anim = crate::monster::tables::AnimData::parse(&read(crate::monster::tables::ANIMDATA_MEMBER)).unwrap();
        crate::monster::tables::MonClassTable::parse(&monstats, &monstats2, &anim).unwrap().class(5).unwrap().clone()
    })
}

/// The fixture zombie takes zombie1's flag columns (MonStats flags, MonStats2 flags and mDT).
pub(super) fn apply_installed_zombie_flags(class: &mut crate::monster::tables::MonClass) {
    let real = installed_zombie_class();
    assert!(real.code[..2].eq_ignore_ascii_case(b"ZM"), "MonStats row 5 is zombie1");
    (class.flags, class.flags2, class.mdt) = (real.flags, real.flags2, real.mdt);
}

/// The installed states.txt / itemstatcost.txt state rules (the fixture's are all zero).
pub(super) fn installed_states() -> &'static StateRules {
    static STATES: OnceLock<StateRules> = OnceLock::new();
    STATES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
        let (states, cost) = (read(crate::monster::states::STATES_MEMBER), read(crate::monster::states::ITEMSTATCOST_MEMBER));
        StateRules::parse(&states, &cost).unwrap()
    })
}

fn sendable(state: i32) -> bool {
    state > 0 && installed_states().valid(state as u32) && !installed_states().flag(state as u32, crate::monster::states::flag::NOSEND)
}

/// The Paladin's 0x4C / 0x4D casts of the skill on a stream.
fn casts(stream: &[Vec<u8>], skill: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill.to_le_bytes()).count()
}

/// A 0xA7 / 0xA8 state set of the unit on a stream.
fn state_sent(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: i32) -> bool {
    let state = state as u8;
    stream.iter().any(|p| {
        p.len() >= 7
            && p[1] == unit_type
            && p[2..6] == guid.to_le_bytes()
            && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state))
    })
}

fn launched(run: &PalRun, missile: usize) -> usize {
    launches(&run.report).iter().filter(|l| l.1 == missile).count()
}

fn pal(run: &PalRun, pick: impl Fn(&PalEvent) -> bool) -> usize {
    run.report.pal.iter().filter(|e| pick(e)).count()
}

/// Skill do/start events of the skill and function inside `[from, to)`.
fn ran(run: &PalRun, skill: i32, func: i32, from: u32, to: u32) -> usize {
    pal(run, |e| matches!(e, PalEvent::Skill { frame, skill: s, func: f, ok: true, .. } if *s == skill && *f == func && (from..to).contains(frame)))
}

fn hits_on_zombie(run: &PalRun, from: u32, to: u32) -> usize {
    let zombie = run_zombie();
    run.report
        .events
        .iter()
        .filter(|e| matches!(e, Event::Hit { frame, attacker: 0, victim, .. } if *victim == zombie && (from..to).contains(frame)))
        .count()
}

/// The zombie's unit id: after the three players.
fn run_zombie() -> UnitId {
    3
}

/// Exercise Paladin auras and skills over TCP. Check switching, party and enemy targeting, healing,
/// damage, movement, missile paths and corpse redemption in separate encounter groups.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn paladin_auras_and_skills_on_live_units() {
    use Step::{Ally, At, Left, Right, Zombie};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |what: String, ok: bool, run: &PalRun| {
        if !ok {
            let unported: BTreeSet<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            let pal: Vec<&PalEvent> = run.report.pal.iter().filter(|e| !matches!(e, PalEvent::ChargeStep { .. })).take(60).collect();
            fails.push(format!("{what}\n  pal {pal:?}\n  unported {unported:?}\n  launches {:?}", launches(&run.report).iter().take(20).collect::<Vec<_>>()));
        }
    };

    // ---- the auras ----
    const AURAS: [u16; 20] = [98, 99, 100, 102, 103, 104, 105, 108, 109, 110, 113, 114, 115, 118, 119, 120, 122, 123, 124, 125];
    // Each 50-frame window from frame 100 contains one aura pulse at offset one.
    const WINDOW: u32 = 50;
    let steps: Vec<(u32, Step)> = AURAS.iter().enumerate().map(|(k, &s)| (100 + WINDOW * k as u32, Right(s))).collect();
    let setup = Setup { zombie_x: 104, undead: true, frames: 100 + WINDOW * AURAS.len() as u32 + 20, ..Setup::default() };
    let run = pal_run(&steps, &setup);
    for (k, &skill) in AURAS.iter().enumerate() {
        let row = &rules.skills[skill as usize];
        let (from, to) = (100 + WINDOW * k as u32, 100 + WINDOW * (k as u32 + 1));
        let s = i32::from(skill);
        check(format!("aura {skill}: do {} in [{from}, {to})", row.srvdofunc), ran(&run, s, row.srvdofunc, from, to) > 0, &run);
        if k + 1 < AURAS.len() {
            check(format!("aura {skill}: no do after {to}"), ran(&run, s, row.srvdofunc, to + 1, u32::MAX) == 0, &run);
        }
        if sendable(row.aurastate) {
            check(format!("aura {skill}: own state {} to the ally and the idle client", row.aurastate), state_sent(&run.ally, 0, ARCHER_GUID, row.aurastate) && state_sent(&run.idle, 0, ARCHER_GUID, row.aurastate), &run);
        }
        let target = row.auratargetstate;
        if sendable(target) {
            let filter = row.aurafilter as u32;
            if filter & 0x10000 != 0 {
                check(format!("aura {skill}: ally state {target} (filter {filter:#x})"), state_sent(&run.ally, 0, ALLY_GUID, target), &run);
            }
            if filter & 0x8000 != 0 && skill != 119 {
                check(format!("aura {skill}: zombie state {target} (filter {filter:#x})"), state_sent(&run.idle, 1, ZOMBIE_GUID, target), &run);
            }
            check(format!("aura {skill}: no state {target} on the idle player"), ![&run.paladin, &run.ally, &run.idle].iter().any(|s| state_sent(s, 0, IDLE_GUID, target)), &run);
        }
        if matches!(skill, 102 | 114 | 118) {
            check(format!("aura {skill}: damage on the zombie in [{from}, {to})"), hits_on_zombie(&run, from, to) > 0, &run);
        }
        if skill == 114 {
            check("Holy Freeze: shatter rolls".into(), pal(&run, |e| matches!(e, PalEvent::Shatter { .. })) > 0, &run);
        }
    }
    let healed = vitals(&run.ally).iter().any(|v| v.0 > 10);
    check("Prayer heals the ally (0x95 life above 10)".into(), healed, &run);

    // ---- Sacrifice ----
    let z5: Vec<(u32, Step)> = (0..5).map(|k| (93 + 25 * k, Zombie)).collect();
    let with = |first: Step, rest: &[(u32, Step)]| -> Vec<(u32, Step)> { std::iter::once((90, first)).chain(rest.iter().copied()).collect() };
    let run = pal_run(&with(Left(96), &z5), &Setup::default());
    check("Sacrifice: 5 casts".into(), casts(&run.idle, 96) == 5, &run);
    check("Sacrifice: strikes".into(), pal(&run, |e| matches!(e, PalEvent::Strike { skill: 96, .. })) == 5, &run);
    check("Sacrifice: a hit and the do 64 self damage".into(), hits_on_zombie(&run, 0, u32::MAX) > 0 && ran(&run, 96, 64, 0, u32::MAX) > 0, &run);
    check("Sacrifice: the Paladin's life drops".into(), vitals(&run.paladin).iter().any(|v| v.0 < 300), &run);

    // ---- Smite with a buckler ----
    let run = pal_run(&with(Left(97), &z5), &Setup { shield: true, ..Setup::default() });
    check("Smite: 5 casts".into(), casts(&run.idle, 97) == 5, &run);
    // The Paladin approaches on the next click. Smite checks reach again at the strike.
    check("Smite: follows the zombie after knockback".into(), followed_knockback(&run.report, run_zombie()), &run);
    let strikes = pal(&run, |e| matches!(e, PalEvent::Strike { skill: 97, .. }));
    let hit_strikes = pal(&run, |e| matches!(e, PalEvent::Strike { skill: 97, result, .. } if result & 1 != 0));
    check("Smite: strikes, each a hit".into(), strikes >= 2 && hit_strikes == strikes, &run);
    check("Smite: hits".into(), hits_on_zombie(&run, 0, u32::MAX) == strikes, &run);
    let knocked = pal(&run, |e| matches!(e, PalEvent::Strike { skill: 97, result, .. } if result & 8 != 0)) > 0;
    let refused = pal(&run, |e| matches!(e, PalEvent::Skill { skill: 97, ok: false, .. }));
    check("Smite: out of reach only after a knockback".into(), refused + strikes == 5 && (refused == 0 || knocked), &run);

    // ---- Holy Bolt: the undead zombie, then the ally ----
    let steps = with(Left(101), &[(93, Zombie), (118, Zombie), (143, Zombie), (168, Ally), (193, Ally)]);
    let run = pal_run(&steps, &Setup { zombie_x: 106, undead: true, ..Setup::default() });
    check("Holy Bolt: 5 casts".into(), casts(&run.idle, 101) == 5, &run);
    check("Holy Bolt: 5 bolts (55)".into(), launched(&run, 55) == 5, &run);
    check("Holy Bolt: a hit on the undead zombie".into(), hits_on_zombie(&run, 0, u32::MAX) > 0, &run);
    check("Holy Bolt: the ally healed".into(), pal(&run, |e| matches!(e, PalEvent::Heal { target: ALLY, amount, .. } if *amount > 0)) > 0, &run);
    check("Holy Bolt: the ally's life on its stream".into(), vitals(&run.ally).iter().any(|v| v.0 > 10), &run);

    // ---- Zeal ----
    let run = pal_run(&with(Left(106), &z5), &Setup::default());
    check("Zeal: casts".into(), casts(&run.idle, 106) > 0, &run);
    check("Zeal: the st 37 start".into(), ran(&run, 106, 37, 0, u32::MAX) > 0, &run);
    let (zeal_hits, zeal_casts) = (hits_on_zombie(&run, 0, u32::MAX), casts(&run.idle, 106));
    check(format!("Zeal: more hits ({zeal_hits}) than casts ({zeal_casts})"), zeal_hits > zeal_casts, &run);

    // ---- Charge: a far zombie, then again in melee range ----
    let steps = with(Left(107), &[(93, Zombie), (160, Zombie)]);
    let run = pal_run(&steps, &Setup { zombie_x: 112, ..Setup::default() });
    let route: Vec<(u32, (i32, i32))> = run.report.pal.iter().filter_map(|e| if let PalEvent::ChargeStep { frame, unit: PALADIN, pos, .. } = e { Some((*frame, *pos)) } else { None }).collect();
    check(format!("Charge: steps {route:?}"), route.len() >= 3, &run);
    let smooth = route.windows(2).all(|w| (w[1].1.0 - w[0].1.0).abs() <= 2 && (w[1].1.1 - w[0].1.1).abs() <= 2);
    check(format!("Charge: no jump between steps {route:?}"), smooth, &run);
    let last = route.last().map(|r| r.1).unwrap_or((100, 100));
    check(format!("Charge: ends next to the zombie {last:?}"), (112 - last.0).abs() <= 3 && (100 - last.1).abs() <= 3, &run);
    check("Charge: the strike".into(), pal(&run, |e| matches!(e, PalEvent::Strike { skill: 107, .. })) > 0, &run);
    let tracks: Vec<(u32, (u32, u32))> = run.report.tracks.iter().filter(|t| t.1 == 0).map(|t| (t.0, t.2)).collect();
    let end = route.last().map_or(0, |r| r.0);
    let after: Vec<_> = tracks.iter().filter(|t| t.0 > end).collect();
    check(format!("Charge: the client position stays at {last:?} after the charge {after:?}"), after.iter().all(|t| (t.1.0 as i32, t.1.1 as i32) == last), &run);
    let final_track = tracks.iter().filter(|t| t.0 <= end).next_back().map(|t| (t.1.0 as i32, t.1.1 as i32));
    check(format!("Charge: the vitals follow the path {final_track:?} vs {last:?}"), final_track == Some(last), &run);
    check("Charge: the skill_move state on the wire".into(), state_sent(&run.idle, 0, ARCHER_GUID, 18) || !sendable(18), &run);

    // ---- Vengeance ----
    let run = pal_run(&with(Left(111), &z5[..4]), &Setup::default());
    let classes: Vec<i32> = run.report.pal.iter().filter_map(|e| if let PalEvent::Vengeance { hit_class, .. } = e { Some(*hit_class) } else { None }).collect();
    check(format!("Vengeance: hit classes cycle {classes:?}"), !classes.is_empty() && classes.iter().enumerate().all(|(k, c)| *c == [0x20, 0x30, 0x40][k % 3]), &run);
    check("Vengeance: the elements".into(), pal(&run, |e| matches!(e, PalEvent::Vengeance { fire, cold, ltng, .. } if *fire > 0 && *cold > 0 && *ltng > 0)) > 0, &run);

    // ---- Blessed Hammer ----
    let run = pal_run(&with(Left(112), &z5[..3]), &Setup { undead: true, ..Setup::default() });
    check("Blessed Hammer: 3 casts".into(), casts(&run.idle, 112) == 3, &run);
    check("Blessed Hammer: 3 hammers (92)".into(), launched(&run, 92) == 3, &run);
    check("Blessed Hammer: 77-point spirals".into(), pal(&run, |e| matches!(e, PalEvent::Spiral { points: 77, .. })) == 3, &run);

    // ---- Conversion at level 20 ----
    let run = pal_run(&with(Left(116), &z5), &Setup { levels: vec![(116, 20)], ..Setup::default() });
    check("Conversion: strikes".into(), pal(&run, |e| matches!(e, PalEvent::Strike { skill: 116, .. })) > 0, &run);
    check("Conversion: a converted zombie".into(), pal(&run, |e| matches!(e, PalEvent::Convert { converted: true, .. })) > 0, &run);
    let conv = rules.skills[116].auratargetstate;
    if sendable(conv) {
        check(format!("Conversion: state {conv} on the zombie"), state_sent(&run.idle, 1, ZOMBIE_GUID, conv), &run);
    }

    // ---- Holy Shield ----
    let run = pal_run(&with(Left(117), &[(93, At(100, 100))]), &Setup { shield: true, ..Setup::default() });
    check("Holy Shield: 1 cast".into(), casts(&run.idle, 117) == 1, &run);
    check("Holy Shield: state 101 on the wire".into(), state_sent(&run.idle, 0, ARCHER_GUID, 101), &run);

    // ---- Fist of the Heavens on the undead zombie ----
    let run = pal_run(&with(Left(121), &z5[..3]), &Setup { zombie_x: 106, undead: true, ..Setup::default() });
    // Fist of the Heavens rejects a second cast after 25 frames with code 8.
    let (n, delay_only) = delay_gated(&run.report, 121);
    check(format!("FotH: {n} casts"), n > 0 && delay_only && casts(&run.idle, 121) == n, &run);
    check(format!("FotH: {n} bolts (233)"), launched(&run, 233) == n, &run);
    check("FotH: sub-bolts (234)".into(), launched(&run, 234) > 0 && pal(&run, |e| matches!(e, PalEvent::SubMissiles { count, .. } if *count > 0)) > 0, &run);
    check("FotH: hits".into(), hits_on_zombie(&run, 0, u32::MAX) > 0, &run);

    // ---- Redemption: Sacrifice kills a weak zombie, then the aura takes the corpse ----
    let steps = vec![(90, Left(96)), (93, Zombie), (118, Zombie), (143, Zombie), (170, Right(124))];
    let run = pal_run(&steps, &Setup { zombie_hp: 1, corpse: true, levels: vec![(124, 20)], ..Setup::default() });
    check("Redemption: the corpse redeemed".into(), pal(&run, |e| matches!(e, PalEvent::Redeem { .. })) > 0, &run);
    if sendable(99) {
        check("Redemption: state 99 on the corpse".into(), state_sent(&run.idle, 1, ZOMBIE_GUID, 99), &run);
    }

    assert!(fails.is_empty(), "{} failing verdicts\n{}", fails.len(), fails.join("\n"));
}
