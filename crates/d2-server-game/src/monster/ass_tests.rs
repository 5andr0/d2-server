//! Assassin charge accumulation and release, kicks, traps, shadows and seeded missile paths.

use super::*;

use std::collections::{BTreeMap, BTreeSet};

use super::skill_ass::{self, AssEvent};
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::states::Expire;

#[path = "ass_native_tests.rs"]
mod native;

/// Inspect the installed Assassin skills (251..=280), charge states (flag bit 4) and associated
/// missiles.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_assassin_rows() {
    let rules = &shared().rules;
    let mut missiles = std::collections::BTreeSet::new();
    for id in 251..=280usize {
        let s = &rules.skills[id];
        println!(
            "skill {id} flags={:#x} anim={} seq={} st={} do={} prg={:?} prgcalc={:?} prgdam={} miss={:?} aurastate={} tgtstate={} aurastat={:?} passivestate={} passivestat={:?} summon={} pettype={} petmax={} summode={} sumumod={} range={} srcdam={} etype={} rflags={:#x} hflags={:#x} hclass={:#x} param={:?} calc={:?} auralen={} aurarange={} filter={:#x} delay={}",
            s.flags, s.anim, s.seqnum, s.srvstfunc, s.srvdofunc, s.srvprgfunc, s.prgcalc, s.prgdam, s.srvmissile, s.aurastate,
            s.auratargetstate, s.aurastat, s.passivestate, s.passivestat, s.summon, s.pettype, s.petmax, s.summode, s.sumumod, s.range,
            s.src_dam, s.etype, s.result_flags, s.hit_flags, s.hit_class, s.param, s.calc, s.auralencalc, s.aurarangecalc, s.aurafilter, s.delay
        );
        missiles.extend(s.srvmissile.iter().filter(|&&m| m >= 0).map(|&m| m as usize));
    }
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
    let states = crate::monster::states::StateRules::parse(&read(crate::item::tables::STATES_MEMBER), &read(r"data\global\excel\itemstatcost.bin")).unwrap();
    let charge: Vec<usize> = (0..states.flags.len()).filter(|&s| states.flag(s as u32, 4)).collect();
    println!("charge-up states {charge:?}");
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

// ---- CPU vectors ----

/// Reset the seed to (target x, 666). Draw x then y within the spread and keep points at squared
/// distance four or more.
#[test]
fn ass_scatter_vectors() {
    let (seed, points) = skill_ass::scatter_points((100, 100), (110, 105), 5, 4);
    assert_eq!(seed.words(), (3311865269, 1079186279));
    assert_eq!(points, vec![(106, 106), (109, 101), (110, 104), (109, 103), (111, 106)]);
    // Points within two cells of the caster are dropped.
    let (seed, points) = skill_ass::scatter_points((100, 100), (101, 100), 3, 6);
    assert_eq!(seed.words(), (2158077659, 751184985));
    assert_eq!(points, vec![(98, 95), (99, 94), (103, 105)]);
    // One missile or a spread below 2: the target alone, no draw.
    assert_eq!(skill_ass::scatter_points((0, 0), (7, 9), 1, 5).1, vec![(7, 9)]);
    assert_eq!(skill_ass::scatter_points((0, 0), (7, 9), 4, 1).1, vec![(7, 9)]);
}

/// For skill function 39, make `r * r` attempts with the seed copy (seedv, 666). Draw x then y as
/// `r - draw % (2 * r)` and keep points inside the circle.
#[test]
fn ass_circle_vectors() {
    assert_eq!(skill_ass::circle_points(12345, (50, 50), 3), vec![(48, 51), (52, 52), (49, 49), (51, 49), (51, 48), (51, 50), (50, 50), (51, 51), (50, 48)]);
}

/// Function 41 draws two offsets modulo 40 minus 20. Store the second low word in TargetX and pack
/// both offsets into TargetY.
#[test]
fn ass_burst_vectors() {
    assert_eq!(
        skill_ass::burst_missiles(777, 4),
        vec![((-13, 3), 849830183, 262131), ((7, 7), 621612827, 458759), ((-9, 1), 2626081541, 131063), ((-6, -19), 1452878601, 4293787642)]
    );
}

/// Draw once per stride below 64. A nonzero stride ensures the ring advances.
#[test]
fn ass_ring_vectors() {
    assert_eq!(
        skill_ass::ring_params(4242, 8),
        Some(vec![(0, 1313530612), (8, 4026657965), (16, 2534550859), (24, 4103340013), (32, 3358193055), (40, 3614470170), (48, 3559753051), (56, 239630397)])
    );
    assert_eq!(skill_ass::ring_params(1, 0), None);
}

/// The first low bit selects the turn. Draw a step of 2 to 4, reversing and redrawing every
/// fifteenth frame. Move two cells per frame along the chosen octant.
#[test]
fn ass_spiral_vectors() {
    let (points, seed) = skill_ass::spiral_path(999, (100, 100), 0, 20);
    assert_eq!(
        points,
        vec![
            (102, 102), (104, 102), (106, 102), (108, 100), (110, 98), (110, 96), (110, 94), (108, 92), (106, 90), (104, 90),
            (102, 90), (100, 92), (98, 94), (98, 96), (98, 98), (100, 100), (100, 102), (100, 104), (98, 106), (96, 108),
        ]
    );
    assert_eq!(seed.words(), (1383879554, 827474174));
    let (points, seed) = skill_ass::spiral_path(31337, (200, 150), 40, 31);
    assert_eq!(
        points,
        vec![
            (198, 148), (196, 146), (194, 144), (192, 142), (190, 142), (188, 142), (186, 142), (184, 142), (182, 144), (180, 146),
            (178, 148), (176, 150), (176, 152), (176, 154), (176, 156), (176, 158), (176, 160), (176, 162), (176, 164), (174, 166),
            (172, 168), (170, 170), (168, 172), (166, 172), (164, 172), (162, 172), (160, 172), (158, 170), (156, 168), (154, 166),
            (152, 164),
        ]
    );
    assert_eq!(seed.words(), (1373650409, 354164439));
}

/// Rotate packed offsets in TargetY using one draw from (TargetX, 666), then check both target
/// fields.
#[test]
fn ass_chaos_ice_vectors() {
    assert_eq!(skill_ass::chaos_ice_turn(5555, ((-7i32 as u32 & 0xFFFF) << 16) | 13), ((14, -3), 4072105305, 4294770702));
    assert_eq!(skill_ass::chaos_ice_turn(100, (3 << 16) | 0xFFFE), ((-1, 3), 3046150030, 262143));
}

/// Kick damage adds the kick stat to both bounds and again with boots. Strength, dexterity and
/// damage bonuses affect the percentage, floored at -90. Raise the maximum to the minimum if
/// needed.
#[test]
fn ass_kick_damage_vectors() {
    let boots = WeaponProfile { min_dam: 5, max_dam: 8, str_bonus: 10, dex_bonus: 20, ..WeaponProfile::default() };
    assert_eq!(skill_ass::kick_damage(3, Some(&boots), 50, 40, 15, 7), (11, 14, 35));
    let boots = WeaponProfile { min_dam: 9, max_dam: 4, ..WeaponProfile::default() };
    assert_eq!(skill_ass::kick_damage(0, Some(&boots), 50, 40, -200, 0), (9, 9, -90));
    assert_eq!(skill_ass::kick_damage(6, None, 50, 40, 100, 100), (6, 6, 0));
}

/// Range and skill parameter 4 use pairs 0/1 and 4/5 respectively. Scale the second term by levels
/// above one and return zero at level zero.
#[test]
fn ass_skill_param_vectors() {
    let mut row = SkillRow::default();
    row.param[..8].copy_from_slice(&[8, 6, 30, 15, 16, 10, 25, 0]);
    assert_eq!([skill_ass::skill_range(&row, 1), skill_ass::skill_range(&row, 5), skill_ass::skill_range(&row, 0)], [8, 32, 0]);
    assert_eq!([skill_ass::skill_param4(&row, 1), skill_ass::skill_param4(&row, 3), skill_ass::skill_param4(&row, 0)], [16, 36, 0]);
}

/// Claw strikes use event row 6 with up to one claw and rows 6 and 10 with two. Dragon Flight casts
/// on row 9 and kicks on row 14. Blade Fury repeats frame 9 before its event on row 12.
#[test]
fn ass_sequence_tables() {
    use crate::monster::sequences::player_table;
    let shape = |seq: i32, weapon: u32| {
        let t = player_table(seq, weapon).unwrap_or_else(|| panic!("seq {seq} weapon {weapon}"));
        assert_eq!((t.counter1, t.counter2), (t.rows.len() as i32, t.rows.len() as i32));
        let rows: Vec<(u8, u8)> = t.rows.iter().map(|r| (r.mode, r.frame)).collect();
        let events: Vec<usize> = (0..t.rows.len()).filter(|&i| t.rows[i].event != 0).collect();
        assert!(t.rows.iter().all(|r| r.dir == 0 && r.event <= 1));
        (rows, events)
    };
    let single: Vec<(u8, u8)> = (0..12).map(|f| (8, f)).collect();
    for weapon in [0u32, 12] {
        assert_eq!(shape(16, weapon), (single.clone(), vec![6]));
    }
    let dual: Vec<(u8, u8)> = (0..7).map(|f| (8, f)).chain((3..12).map(|f| (16, f))).collect();
    assert_eq!(shape(16, 13), (dual, vec![6, 10]));
    for weapon in 1u32..=11 {
        assert!(player_table(16, weapon).is_none(), "seq 16 weapon {weapon}");
    }
    let flight: Vec<(u8, u8)> = (0..10).map(|f| (10, f)).chain((0..13).map(|f| (12, f))).collect();
    let fury: Vec<(u8, u8)> = (0..10).chain([9, 9]).chain(10..17).map(|f| (10, f)).collect();
    for weapon in [0u32, 12, 13] {
        assert_eq!(shape(21, weapon), (flight.clone(), vec![9, 14]));
        assert_eq!(shape(23, weapon), (fury.clone(), vec![12]));
    }
}

// ---- installed tables and unit-level paths ----

/// Check charge states 122-127, skill and missile handlers, finishers and the two-katar HT2 kick
/// animation.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ass_installed_rows() {
    let rules = &shared().rules;
    let states = installed_states();
    let charge: Vec<u32> = (0..states.flags.len() as u32).filter(|&s| states.flag(s, 4)).collect();
    assert_eq!(charge, (122..=127).collect::<Vec<u32>>());
    let s = |id: usize| &rules.skills[id];
    for (skill, state, st, dof) in [(254, 122, 23, 34), (265, 123, 23, 34), (280, 124, 23, 34), (259, 125, 23, 35), (274, 126, 23, 35), (269, 127, 23, 35)] {
        assert_eq!((s(skill).aurastate, s(skill).srvstfunc, s(skill).srvdofunc), (state, st, dof), "skill {skill}");
        assert!(s(skill).progressive(), "skill {skill} progressive");
    }
    assert_eq!(s(259).srvprgfunc, [143, 38, 39]);
    assert!(s(259).prgstack());
    assert_eq!(s(269).srvprgfunc, [0, 36, 37]);
    assert_eq!(s(274).srvprgfunc, [0, 38, 39]);
    assert_eq!(s(280).srvprgfunc, [40, 143, 41]);
    assert_eq!(s(280).srvmissile, [-1, 564, 568, 569]);
    for (skill, st, dof) in [(253, 22, 33), (255, 24, 42), (256, 0, 43), (257, 0, 44), (260, 25, 46), (264, 0, 47), (266, 26, 48), (268, 0, 49), (270, 27, 50), (273, 0, 51), (275, 12, 52), (277, 28, 54), (279, 0, 49)] {
        assert_eq!((s(skill).srvstfunc, s(skill).srvdofunc), (st, dof), "skill {skill}");
    }
    for trap in [261, 262, 271, 272, 276] {
        assert_eq!(s(trap).srvdofunc, 45, "trap {trap}");
    }
    assert_eq!((s(264).aurastate, s(264).auratargetstate, s(277).aurastate), (153, 156, 158));
    assert_eq!((s(256).srvmissile[1], s(266).srvmissile[1], s(277).srvmissile[1]), (388, 506, 553));
    let m = |id: usize| &rules.missiles[id];
    assert_eq!((m(385).srv_hit_func, m(388).srv_hit_func, m(386).srv_hit_func), (36, 36, 3));
    assert_eq!((m(392).srv_do_func, m(392).srv_hit_func), (20, 37));
    assert_eq!((m(561).srv_dmg_func, m(569).srv_do_func, m(569).srv_dmg_func), (10, 35, 2));
    let i = shared();
    let arms = ctables::arms(&i.anim, 6, Some(item(i, b"ktr", WEAPON_GUID, &[])), Some(item(i, b"ktr", QUIVER_GUID, &[])));
    assert_eq!(WEAPON_CLASSES[arms.weapon_anim_class as usize], "HT2");
    assert!(arms.kick.name.starts_with(b"AIKKHT2"), "{:?}", String::from_utf8_lossy(&arms.kick.name));
    let one = ctables::arms(&i.anim, 6, Some(item(i, b"ktr", WEAPON_GUID, &[])), None);
    assert_ne!(WEAPON_CLASSES[one.weapon_anim_class as usize], "HT2");
}

/// The installed states.txt / itemstatcost.txt state rules (the fixture's are all zero).
fn installed_states() -> &'static StateRules {
    static STATES: OnceLock<StateRules> = OnceLock::new();
    STATES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
        let (states, cost) = (read(crate::monster::states::STATES_MEMBER), read(crate::monster::states::ITEMSTATCOST_MEMBER));
        StateRules::parse(&states, &cost).unwrap()
    })
}

/// The fixture area with the installed rules and states, the Assassin's skills, two katars,
/// mana and the zombie as the target (outside town, level 2).
fn ass_area(levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    let i = shared();
    area.st.combat.rules = Some(i.rules.clone());
    area.st.rules.states = installed_states().clone();
    // Timed states require the monster's MonStats2 isAtt flag.
    area.st.rules.class.flags2 |= 1 << 9;
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, 6, Some(item(i, b"ktr", WEAPON_GUID, &[])), Some(item(i, b"ktr", QUIVER_GUID, &[]))));
    area.st.combat.level_id = 2;
    area.st.units[0].set(cstat::MANA, 50_000);
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.st.units[0].room = area.st.units[z as usize].room;
    area.st.units[0].target = Some(z);
    (area, z)
}

fn ass_log(area: &Area, pick: impl Fn(&AssEvent) -> bool) -> usize {
    area.st.combat.ass.log.iter().filter(|e| pick(e)).count()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn tiger_strike_resends_changed_stacks_but_only_refreshes_time_at_the_cap() {
    use crate::monster::states::{delta_packets, send_width};
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let (mut area, monster) = ass_area(&[(254, 1)]);
    let tiger = shared().rules.skills[254];
    let (state, stat) = (tiger.aurastate as u32, tiger.aurastat[0] as u32);
    area.with_ctx(|ctx| {
        let duration = ctx.skill_calc_value(monster, tiger.auralencalc, 254, 1);
        for frame in 1..=4 {
            ctx.st.frame = frame;
            ctx.um(monster).states.clear_changes();
            ctx.add_charge_up_stack(monster, 254, 1, state, stat);
            let unit = ctx.u(monster);
            let list = &unit.states.lists[unit.states.by_state(state).unwrap()];
            assert_eq!(list.timeout, frame as i32 + duration);
            assert_eq!(list.base(stat), frame.min(3) as i32);
            let rules = &ctx.st.rules.states;
            let packets = delta_packets(UNIT_MONSTER as u8, unit.guid, &unit.states, rules);
            if frame == 4 {
                assert!(packets.is_empty());
                continue;
            }
            assert_eq!(packets.len(), 1);
            let (message, _) = decode_state_message(&packets[0], |id| send_width(rules, id)).unwrap();
            assert!(matches!(message, StateMessage::Set { unit_type: 1, unit_id, state: id, stats }
                if unit_id == unit.guid && u32::from(id) == state
                    && stats.iter().any(|s| u32::from(s.stat) == stat && s.value == frame as i32)));
        }
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_martial_arts_distinguish_death_animation_from_corpse_at_start() {
    for (skill, approach) in [(254, false), (255, false), (255, true), (260, false), (270, false), (275, false)] {
        for (mode, targetable, starts) in [(mode::DEATH, true, true), (mode::DEATH, false, false), (mode::DEAD, true, false)] {
            let (mut area, target) = ass_area(&[(skill, 1)]);
            area.st.units[0].class = 6;
            area.st.units[0].class_id = 6;
            area.st.units[0].target = None;
            area.st.units[0].seed = Seed::from_words(0, 1);
            area.select_skill(0, skill, true);
            let order = approach.then(|| {
                area.st.units[target as usize].pos = (110, 100);
                area.with_ctx(|ctx| ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID)).unwrap()
            });
            let monster = &mut area.st.units[target as usize];
            monster.pos = (102, 100);
            monster.mode = mode;
            monster.set(stat::HITPOINTS, 0);
            if !targetable {
                crate::monster::live::ai_view::clear_unit_flags(&mut area.st, target, 2);
            }
            if let Some(request) = order {
                let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
                area.retry_interact(&mut game, request);
            } else {
                area.with_ctx(|ctx| assert!(ctx.player_attack_hand(0, 0x07, UNIT_MONSTER, ZOMBIE_GUID).is_none()));
            }
            assert_eq!(area.st.combat.current_skill.get(&0).copied(), starts.then_some(skill), "skill {skill}, mode {mode}, approach {approach}");
            assert_eq!(area.st.units[0].target, starts.then_some(target));
            assert_eq!(!area.st.units[0].combat_queue.is_empty(), starts && matches!(skill, 255 | 270));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dual_claw_attack_keeps_a_dying_target_for_the_offhand() {
    use super::inventory_moves::{equipped, loot_area};

    let (mut area, _) = loot_area(&[(b"ktr ", |i| equipped(4)(i)), (b"ktr ", |i| equipped(5)(i))]);
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    item_bridge::sync_arms(&mut area.st, 0);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.st.units[1].mode = mode::DEATH;
    area.st.units[1].set(stat::HITPOINTS, 0);
    area.select_skill(0, skill::ATTACK, true);
    area.with_ctx(|ctx| {
        assert!(ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
        assert_eq!(ctx.st.combat.current_skill[&0], skill::LEFT_HAND_SWING);
        assert_eq!(ctx.u(0).mode, pmode::SKILL4);
        assert_eq!(ctx.u(0).target, Some(1));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dragon_talon_rejects_another_act_on_click_and_arrival() {
    for approach in [false, true] {
        let (mut area, target) = ass_area(&[(255, 1)]);
        area.st.units[0].target = None;
        area.select_skill(0, 255, true);
        area.st.map.add_room(RoomGrid::new(90, 90, 24, 24, false));
        area.st.map.room_acts = vec![0, 1];
        area.with_ctx(|ctx| {
            if approach {
                ctx.um(target).pos = (110, 100);
                let order = ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).unwrap();
                ctx.um(target).pos = (102, 100);
                ctx.um(target).room = Some(0);
                assert!(!ctx.finish_skill_approach(0, UNIT_MONSTER, order.guid, 255, true));
            } else {
                ctx.um(target).room = Some(0);
                assert!(ctx.player_attack_hand(0, 0x07, UNIT_MONSTER, ZOMBIE_GUID).is_none());
            }
            assert!(!ctx.st.combat.current_skill.contains_key(&0));
            assert!(ctx.u(0).combat_queue.is_empty());
        });
    }
}

/// Charges cap at three and select a missile by stack count. A melee hit releases in state order.
/// Phoenix Strike runs only its selected finisher, while stacked Fists of Fire runs all three. A
/// miss preserves charges.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ass_charge_stacks_and_release() {
    let (mut area, _) = ass_area(&[(259, 1), (280, 1)]);
    for _ in 0..4 {
        area.with_ctx(|ctx| ctx.add_charge_up_stack(0, 259, 1, 125, 321));
    }
    let charges: Vec<i32> = area.st.combat.ass.log.iter().filter_map(|e| if let AssEvent::Charge { state: 125, charges, .. } = e { Some(*charges) } else { None }).collect();
    assert_eq!(charges, [1, 2, 3, 3]);
    let index = area.st.units[0].states.by_state(125).unwrap();
    assert_eq!(area.st.units[0].states.lists[index].expire, Expire::ClearState);
    assert!(area.st.units[0].states.get(125));
    assert!(area.with_ctx(|ctx| ctx.has_charge_state(0)));
    assert_eq!(area.with_ctx(|ctx| ctx.ass_charge_up_missile(0, 280)), 564);
    for _ in 0..2 {
        area.with_ctx(|ctx| ctx.add_charge_up_stack(0, 280, 1, 124, 320));
    }
    assert_eq!(area.with_ctx(|ctx| ctx.ass_charge_up_missile(0, 280)), 568);
    let hit = Damage { result_flags: 1, ..Damage::default() };
    area.with_ctx(|ctx| ctx.release_charge_up_attack(0, skill::ATTACK, Some(&hit)));
    let releases: Vec<(i32, i32, Vec<i32>)> =
        area.st.combat.ass.log.iter().filter_map(|e| if let AssEvent::Release { skill, charges, funcs, .. } = e { Some((*skill, *charges, funcs.clone())) } else { None }).collect();
    assert_eq!(releases, vec![(280, 2, vec![143]), (259, 3, vec![143, 38, 39])]);
    assert!(!area.st.units[0].states.get(125) && !area.st.units[0].states.get(124));
    assert!(area.st.units[0].states.by_state(125).is_none());
    area.with_ctx(|ctx| ctx.add_charge_up_stack(0, 259, 1, 125, 321));
    area.with_ctx(|ctx| ctx.release_charge_up_attack(0, skill::ATTACK, Some(&Damage::default())));
    assert!(area.st.units[0].states.get(125));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn basic_melee_releases_tiger_strike_only_on_a_landed_marker() {
    let (mut area, target) = ass_area(&[(254, 1)]);
    let tiger = shared().rules.skills[254];
    area.with_ctx(|ctx| {
        ctx.add_charge_up_stack(0, 254, 1, tiger.aurastate as u32, tiger.aurastat[0] as u32);
        ctx.melee_attack1(0, target);
        assert!(ctx.u(0).combat_queue.is_empty());
        ctx.um(target).pos = (110, 100);
        ctx.player_mode_event(0, 1, 0);
        assert!(ctx.has_charge_state(0));
        ctx.player_end_anim(0);

        ctx.um(target).pos = (102, 100);
        ctx.um(0).seed = Seed::from_words(0, 1);
        ctx.melee_attack1(0, target);
        assert_eq!(ctx.u(0).seed, Seed::from_words(0, 1));
        assert!(ctx.has_charge_state(0));
        ctx.player_mode_event(0, 2, 0);
        assert!(!ctx.has_charge_state(0));
        assert!(ctx.u(0).combat_queue.is_empty());
    });
    assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Release { skill: 254, charges: 1, .. })), 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn martial_arts_recheck_a_departed_player_at_each_marker() {
    // Drop the target before the first strike, or between the two sequence events.
    for (skill, marker) in [(254, 0), (255, 0), (260, 0), (260, 1), (270, 0), (275, 0), (275, 1)] {
        let (mut area, _) = ass_area(&[(254, 1), (skill, 12)]);
        let mut caster = placed_archer();
        caster.class = 6;
        caster.unit.as_mut().unwrap().mana = 50_000;
        caster.unit.as_mut().unwrap().max_mana = 50_000;
        caster.player_list.push(PlayerListEntry {
            guid: OBSERVER_GUID,
            relationship_flags: crate::egress::frame::relation::HOSTILE,
            ..Default::default()
        });
        let mut peer = observer_client(0xFFFF).client;
        peer.room = caster.room;
        let vitals = peer.unit.as_mut().unwrap();
        vitals.position = if skill == 275 { (108, 100) } else { (100, 102) };
        vitals.hitpoints = 500 << 8;
        vitals.max_life = vitals.hitpoints;
        let game = Game { clients: vec![caster, peer], ..Default::default() };
        let target = area.add_player(&game, &observer_spec(), &[]);
        area.st.units[target as usize].mode = pmode::RUN;
        area.st.units[0].class = 6;
        area.st.units[0].class_id = 6;
        area.st.units[0].target = None;
        area.with_ctx(|ctx| ctx.add_charge_up_stack(0, 254, 1, 122, 318));
        area.select_skill(0, skill, true);
        assert!(area.player_attack_hand(&game, 0, 0x07, UNIT_PLAYER, OBSERVER_GUID).is_none());
        assert_eq!(area.st.combat.current_skill.get(&0), Some(&skill));
        assert_eq!(area.st.units[0].target, Some(target));
        if matches!(skill, 255 | 270) {
            assert_ne!(area.st.units[0].combat_queue[0].damage.result_flags & 1, 0);
        }
        if marker == 1 {
            area.with_ctx(|ctx| ctx.player_mode_event(0, 1, 0));
            assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Skill { func: 46 | 52, ok: true, .. })), 1);
        }
        area.remove_player(1);
        area.with_ctx(|ctx| {
            let charged = ctx.has_charge_state(0);
            if marker == 0 || skill == 275 {
                assert!(charged);
            }
            let seed = ctx.u(0).seed.clone();
            let pos = ctx.u(0).pos;
            let mana = ctx.u(0).stat(cstat::MANA);
            ctx.st.combat.ass.log.clear();
            ctx.player_mode_event(0, 1, marker);
            assert_eq!(ctx.u(0).target, None, "skill {skill}, marker {marker}");
            assert_eq!(ctx.u(0).seed, seed);
            assert_eq!(ctx.u(0).pos, pos);
            assert_eq!(ctx.u(0).stat(cstat::MANA), mana);
            assert_eq!(ctx.has_charge_state(0), charged);
            if marker == 0 {
                assert!(!ctx.u(0).state(STATE_SKILLDELAY));
            }
        });
        assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Skill { ok: false, .. })), 1);
        assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Release { .. } | AssEvent::Kick { .. } | AssEvent::Flight { .. })), 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dragon_talon_releases_on_registered_corpses_but_not_removed_or_distant_targets() {
    for (removed, distant) in [(false, false), (true, false), (false, true)] {
        let (mut area, target) = ass_area(&[(254, 1), (255, 1)]);
        area.select_skill(0, 255, true);
        area.with_ctx(|ctx| {
            ctx.um(0).seed = Seed::from_words(0, 1);
            ctx.add_charge_up_stack(0, 254, 1, 122, 318);
            assert!(ctx.player_attack_hand(0, 0x07, UNIT_MONSTER, ZOMBIE_GUID).is_none());
            assert_ne!(ctx.u(0).combat_queue[0].damage.result_flags & 1, 0);
            ctx.um(target).mode = mode::DEAD;
            ctx.um(target).set(stat::HITPOINTS, 0);
            if removed {
                ctx.free_unit(target);
            } else if distant {
                ctx.um(target).pos = (115, 100);
            }
            ctx.player_mode_event(0, 1, 0);
            assert_eq!(ctx.u(0).target, (!removed).then_some(target));
            assert_eq!(ctx.has_charge_state(0), removed || distant);
        });
        assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Release { skill: 254, .. })), usize::from(!removed && !distant));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn tiger_strike_overlay_links_the_target_before_charge_release() {
    let (mut area, ids) = super::summon_tests::class_area(6, &[], 100, &[(104, 100), (106, 100)]);
    let (attacker, target) = (ids[0], ids[1]);
    let tiger = shared().rules.skills[254];
    assert_eq!(tiger.tgtoverlay, 215);
    area.with_ctx(|ctx| {
        let tracked = ctx.u(target).path_target_ref();
        ctx.um(attacker).target = Some(target);
        ctx.um(attacker).path.dynamic.as_mut().unwrap().set_target(tracked);
        ctx.add_charge_up_stack(attacker, 254, 1, tiger.aurastate as u32, tiger.aurastat[0] as u32);
    });
    area.clear_update_data();
    area.with_ctx(|ctx| {
        ctx.apply_progressive_damage(attacker, &mut Damage::default());
        assert!(ctx.st.combat.overlays.is_empty());
        assert_eq!(ctx.u(target).update_link, 0);

        let mut hit = Damage { result_flags: 1, ..Damage::default() };
        ctx.apply_progressive_damage(attacker, &mut hit);
        assert_eq!(ctx.st.combat.overlays.get(&target), Some(&215));
        let first = ctx.u(target).update_link;
        assert_ne!(first, 0);
        ctx.release_charge_up_attack(attacker, skill::ATTACK, Some(&hit));
        assert!(ctx.u(attacker).update_link > first);
        // A subsequent hit reaction must keep the target's original place.
        ctx.um(target).request_mode_update();
        assert_eq!(ctx.u(target).update_link, first);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cloak_of_shadows_charges_mana_only_when_applied() {
    const CLOAK: i32 = 264;
    let (mut area, target) = ass_area(&[(CLOAK, 1)]);
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    area.with_ctx(|ctx| {
        let mana = ctx.u(0).stat(cstat::MANA);
        ctx.um(0).set(cstat::MAXMANA, mana);
        let cost = 13 << 8;
        assert!(ctx.srv_start_skill(0, CLOAK));
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana);
        ctx.spawn_missile_function(0, CLOAK);
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana - cost);
        let states = &ctx.u(0).states;
        let end = states.lists[states.by_state(153).unwrap()].timeout as u32;
        assert!(ctx.u(target).state(156));

        // The retry starts normally, but its effect cannot refresh either state.
        ctx.st.frame = end - 1;
        assert!(ctx.srv_start_skill(0, CLOAK));
        ctx.spawn_missile_function(0, CLOAK);
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana - cost);
        ctx.st.frame = end;
        ctx.remove_stat_lists_after_timeout(0);
        ctx.remove_stat_lists_after_timeout(target);
        assert!(!ctx.u(0).state(153));
        assert!(!ctx.u(target).state(156));

        assert!(ctx.srv_start_skill(0, CLOAK));
        ctx.spawn_missile_function(0, CLOAK);
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana - 2 * cost);
        assert!(ctx.u(0).state(153));
        assert!(ctx.u(target).state(156));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blade_fury_pays_only_on_firing_markers() {
    const FURY: i32 = 266;
    let (mut area, target) = ass_area(&[(FURY, 1)]);
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    let arms = area.st.combat.arms[&0].clone();
    area.with_ctx(|ctx| {
        let mana = ctx.u(0).stat(cstat::MANA);
        ctx.um(0).set(cstat::MAXMANA, mana);
        ctx.start_skill(0, Some(target), FURY, &arms);
        assert_eq!(ctx.u(0).mode, pmode::SEQUENCE);
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana);

        // A shot at 12 stores frame 16. Equality still waits, so the next shot is at 17.
        for (frame, shots) in [(12, 1), (13, 1), (16, 1), (17, 2), (18, 2)] {
            ctx.st.frame = frame;
            ctx.player_mode_event(0, 1, 0);
            assert!(!ctx.st.combat.do_done.contains(&0));
            assert_eq!(ctx.u(0).stat(cstat::MANA), mana - shots * 256, "frame {frame}");
            let launches = ctx.st.combat.events.iter().filter(|event| {
                matches!(event, MissileEvent::Launch { owner: 0, missile: 506, .. })
            }).count();
            assert_eq!(launches, shots as usize, "frame {frame}");
        }
    });
}

/// Cloak of Shadows prevents recasts while state 153 is active. Blade Fury waits for a positive
/// frame. Taking damage clears removable charges. Weapon Block uses the higher matching bonus.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ass_cloak_fury_remhit_and_weapon_block() {
    let (mut area, z) = ass_area(&[(264, 1), (266, 1)]);
    area.with_ctx(|ctx| ctx.ass_do(0, 264, 1));
    assert!(area.st.units[0].states.get(153));
    assert!(area.st.units[z as usize].states.get(156), "{:?}", area.st.combat.ass.log);
    area.with_ctx(|ctx| ctx.ass_do(0, 264, 1));
    assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Skill { skill: 264, ok: true, .. })), 1);

    assert!(area.with_ctx(|ctx| ctx.ass_start(0, 266, 1)));
    let index = area.st.units[0].states.by_state(12).expect("inferno list");
    assert_eq!(area.st.units[0].states.lists[index].expire, Expire::ClearStateSetFlag);
    // Blade Fury fires only after the frame exceeds Param1 (zero).
    assert!(!area.with_ctx(|ctx| ctx.ass_start(0, 266, 1)));
    area.st.frame = 1;
    assert!(area.with_ctx(|ctx| ctx.ass_start(0, 266, 1)));
    assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Missiles { func: 48, missile: 506, .. })), 1, "{:?}", area.st.combat.ass.log);

    let states = installed_states();
    let remhit: Vec<u32> = (0..states.flags.len() as u32).filter(|&s| states.flag(s, 6)).collect();
    assert!(!remhit.is_empty());
    let state = remhit[0];
    area.with_ctx(|ctx| ctx.set_state(z, state, true));
    area.with_ctx(|ctx| ctx.clear_rem_hit_states(z));
    assert!(!area.st.units[z as usize].states.get(state));
    assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::ClearRemHit { unit, states, .. } if *unit == z && states.contains(&state))), 1);

    area.st.units[0].set(0x15C, 40);
    area.st.units[0].set((45 << 16) | 0x15C, 60);
    assert_eq!(area.with_ctx(|ctx| ctx.ass_passive_weapon_block(0)), 60);
    area.st.combat.arms.remove(&0);
    assert_eq!(area.with_ctx(|ctx| ctx.ass_passive_weapon_block(0)), 40);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dual_claw_attack_rechecks_the_offhand_target_before_rolling() {
    use super::inventory_moves::{equipped, loot_area};

    let (mut area, _) = loot_area(&[(b"ktr ", |i| equipped(4)(i)), (b"ktr ", |i| equipped(5)(i))]);
    area.st.rules.states = installed_states().clone();
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    area.st.combat.set_player_skill(0, 265, 1);
    item_bridge::sync_arms(&mut area.st, 0);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.select_skill(0, skill::ATTACK, true);
    area.with_ctx(|ctx| {
        let cobra = ctx.skill_row(265);
        ctx.add_charge_up_stack(0, 265, 1, cobra.aurastate as u32, cobra.aurastat[0] as u32);
        assert!(ctx.player_attack_hand(0, 0x06, UNIT_MONSTER, ZOMBIE_GUID).is_none());
        assert_eq!(ctx.st.combat.current_skill[&0], skill::LEFT_HAND_SWING);
        assert_eq!(ctx.u(0).mode, pmode::SKILL4);
        let target = ctx.u(0).target.unwrap();
        ctx.free_unit(target);
        let seed = ctx.u(0).seed.clone();
        ctx.player_mode_event(0, 1, 0);
        assert!(ctx.st.combat.do_done.contains(&0));
        assert_eq!(ctx.u(0).target, None);
        assert_eq!(ctx.u(0).seed, seed);
        assert!(ctx.has_charge_state(0));
        assert!(ctx.u(0).combat_queue.is_empty());
    });
    assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Release { .. })), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn learned_weapon_block_rolls_only_with_two_claws() {
    let (mut area, attacker) = ass_area(&[(263, 1)]);
    area.st.units[0].class = 6;
    area.st.units[0].class_id = 6;
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    let row = &shared().rules.skills[263];
    let key = layer(row.passiveitype.max(0), 348);
    let defender = &area.st.units[0];
    assert!(!defender.base_stats().contains_key(&key));
    let chance = defender.states.stat(key);
    assert!((1..100).contains(&chance));

    area.with_ctx(|ctx| {
        assert_eq!(ctx.ass_passive_weapon_block(0), chance);
        for missile in [false, true] {
            for (roll, expected) in [(chance - 1, 0x10), (chance, 0)] {
                ctx.um(0).seed = Seed::from_words(0, roll as u32);
                assert_eq!(hit::check_block_and_evasion(ctx, attacker, 0, missile, false, 1), expected);
                assert_eq!(ctx.u(0).seed.words(), (roll as u32, 0));
            }
        }
    });

    let i = shared();
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, 6, Some(item(i, b"ktr", WEAPON_GUID, &[])), None));
    area.with_ctx(|ctx| {
        ctx.um(0).seed = Seed::from_words(0, 100);
        assert_eq!(hit::check_block_and_evasion(ctx, attacker, 0, false, false, 1), 0);
        assert_eq!(ctx.u(0).seed.words(), (0, 100));
    });
}

/// Traps, sentinels and shadows each queue one summon with the configured class and pet type.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ass_summon_requests() {
    let summons = [257, 261, 262, 271, 272, 276, 268, 279];
    let (mut area, _) = ass_area(&summons.map(|s| (s, 1)));
    for s in summons {
        area.with_ctx(|ctx| ctx.ass_do(0, s, 1));
    }
    let rules = &shared().rules;
    let got: Vec<(i32, i32, i32)> = area.st.combat.ass.summons.iter().map(|r| (r.skill, r.class, r.pettype)).collect();
    let want: Vec<(i32, i32, i32)> = summons.iter().map(|&s| (s, rules.skills[s as usize].summon, rules.skills[s as usize].pettype)).collect();
    assert_eq!(got, want, "{:?}", area.st.combat.ass.log);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blade_sentinel_refreshes_its_countdown_until_the_blade_is_gone() {
    for (level, total, remove) in [(1, 15, false), (20, 110, true)] {
        let (mut area, _) = summon_tests::class_area(6, &[(257, level)], 10, &[]);
        area.st.combat.sorc.cursor.insert(0, (110, 100));
        area.with_ctx(|ctx| ctx.ass_do(0, 257, level));
        let blade = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 413).expect("Blade Sentinel").id;
        area.st.frame = 1;
        area.with_ctx(|ctx| ctx.execute_ai(blade));
        let [MissileEvent::Launch { guid, owner: 0, missile: 392, .. }] = area.st.combat.events.as_slice() else {
            panic!("expected one Blade Sentinel launch at level {level}");
        };
        let guid = *guid;
        let flight = &area.st.combat.flights[&guid];
        assert_eq!((flight.owner, flight.total, flight.remaining), (blade, total, total));

        // Keep the blade alive past the missile's original range, moving it away from the caster.
        for step in 1..=total + 1 {
            let at = (104 + step % 2, 100);
            area.st.units[blade as usize].pos = at;
            area.st.frame += 1;
            area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Missile]);
            let flight = &area.st.combat.flights[&guid];
            assert_eq!((flight.owner, cell(flight.fixed)), (blade, at));
            assert_eq!((flight.total, flight.remaining), (total, 9), "level {level}, step {step}");
        }

        let at = area.st.units[blade as usize].pos;
        if remove {
            area.free_server_unit(blade);
        } else {
            area.st.units[blade as usize].mode = mode::DEAD;
        }
        area.st.frame += 1;
        area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Missile]);
        assert!(!area.st.combat.flights.contains_key(&guid));
        let expired = MissileEvent::Retire { frame: area.st.frame, guid, cell: at, why: Retire::Expired };
        assert_eq!(area.st.combat.events[1..], [expired]);
    }
}

/// Cold charge-up skills compute freeze length when EType is Cold (4): installed Blades of Ice
/// (prgdam 4) freezes at charge 3 via Param4, while prgdam 3 freezes at charges 2 and 3 via Param1.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blades_of_ice_charges_freeze_the_target() {
    const BLADES_OF_ICE: i32 = 274;
    const DRAGON_CLAW: i32 = 260;

    let row = shared().rules.skills[BLADES_OF_ICE as usize];
    assert_eq!((row.etype, row.prgdam), (4, 4));
    assert!(row.param[1] > 0 && row.param[4] > 0);
    let (state, stat) = (row.aurastate as u32, row.aurastat[0] as u32);

    // Installed Blades of Ice (prgdam == 4) freezes on charge 3 using Param4.
    for charges in 1..=3 {
        let (mut area, target) = ass_area(&[(BLADES_OF_ICE, 5), (DRAGON_CLAW, 1)]);
        area.st.rules.class.cold_effect = [-50; 3];
        area.st.units[target as usize].set(stat::HITPOINTS, 50_000 << 8);
        area.st.units[target as usize].pos = (102, 100);
        area.with_ctx(|ctx| {
            for _ in 0..charges {
                ctx.add_charge_up_stack(0, BLADES_OF_ICE, 5, state, stat);
            }
            let mut damage = Damage { result_flags: 1, phys: 100 << 8, ..Damage::default() };
            ctx.dispatch_charge_up_damage(0, &mut damage);
            assert!(damage.cold > 0 && damage.cold_len > 0, "prgdam=4 charges {charges}: {damage:?}");
            assert_ne!(damage.result_flags & 0x4000, 0);
            let want_frz = if charges == 3 { damage.cold_len / row.param[4] } else { 0 };
            assert_eq!(damage.frz_len, want_frz, "prgdam=4 charges {charges}");
            assert_eq!(damage.frz_len > 0, charges == 3, "prgdam=4 charges {charges}");

            ctx.um(0).seed = Seed::from_words(0, 1);
            ctx.st.combat.seq_data.insert(0, 1);
            assert!(ctx.ass_do(0, DRAGON_CLAW, 1));
            assert!(!ctx.has_charge_state(0));
            assert_eq!(ctx.u(target).state(skill_sor::STATE_FREEZE), charges == 3, "prgdam=4 charges {charges}");
        });
    }

    // Event-style cold charge damage (prgdam == 3) freezes at charges 2 and 3 via Param1.
    for charges in 1..=3 {
        let (mut area, target) = ass_area(&[(BLADES_OF_ICE, 5), (DRAGON_CLAW, 1)]);
        area.st.rules.class.cold_effect = [-50; 3];
        area.st.units[target as usize].set(stat::HITPOINTS, 50_000 << 8);
        area.st.units[target as usize].pos = (102, 100);
        std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[BLADES_OF_ICE as usize].prgdam = 3;
        area.with_ctx(|ctx| {
            for _ in 0..charges {
                ctx.add_charge_up_stack(0, BLADES_OF_ICE, 5, state, stat);
            }
            let mut damage = Damage { result_flags: 1, ..Damage::default() };
            ctx.dispatch_charge_up_damage(0, &mut damage);
            assert!(damage.cold > 0 && damage.cold_len > 0, "prgdam=3 charges {charges}: {damage:?}");
            let want_frz = if charges >= 2 { damage.cold_len / row.param[1] } else { 0 };
            assert_eq!(damage.frz_len, want_frz, "prgdam=3 charges {charges}");
            assert_eq!(damage.frz_len > 0, charges >= 2, "prgdam=3 charges {charges}");

            ctx.um(0).seed = Seed::from_words(0, 1);
            ctx.st.combat.seq_data.insert(0, 1);
            assert!(ctx.ass_do(0, DRAGON_CLAW, 1));
            assert!(!ctx.has_charge_state(0));
            assert_eq!(ctx.u(target).state(skill_sor::STATE_FREEZE), charges >= 2, "prgdam=3 charges {charges}");
        });
    }
}

/// Blade Shield spin excludes weapon melee reach from its hit check, leaves skill result flags
/// clear on a miss, and requires the caster to own the skill.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blade_shield_spin_reach_miss_flags_and_ownership() {
    const BLADE_SHIELD: i32 = 277;

    let (mut area, target) = ass_area(&[(BLADE_SHIELD, 1)]);
    let i = shared();
    let pike = item(i, b"pik", WEAPON_GUID, &[]);
    assert!(pike.profile.range_adder >= 3, "expected long-reach weapon, got {}", pike.profile.range_adder);
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, 6, Some(pike), None));
    area.st.units[0].set(crate::monster::hit::stat::TOHIT, 5000);
    area.st.units[target as usize].set(stat::HITPOINTS, 50_000 << 8);

    area.with_ctx(|ctx| {
        let row = ctx.skill_row(BLADE_SHIELD);
        assert_eq!(row.result_flags, 0x20);
        let radius = ctx.skill_calc_value(0, row.aurarangecalc, BLADE_SHIELD, 1);
        assert!(radius >= 4, "expected Blade Shield radius >= 4, got {radius}");

        // Four cells away is inside both the aura radius and Pike melee reach, but outside
        // Blade Shield's fixed spin reach (extra_range = 1).
        ctx.um(target).pos = (104, 100);
        ctx.um(0).seed = Seed::from_words(0, 1);
        let mut melee = Damage::default();
        assert_ne!(ctx.ass_missile_to_hit(0, target, 0x20, 0, &mut melee, 0) & 1, 0);
        assert_eq!(melee.result_flags & 0x20, 0x20);

        let mut spin_out = Damage::default();
        assert_eq!(ctx.ass_missile_to_hit(0, target, 0x20, 0, &mut spin_out, 1), 0);
        assert_eq!(spin_out.result_flags, 0);

        let hp_before = ctx.u(target).stat(stat::HITPOINTS);
        let hits_before = ctx.st.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, victim, .. } if *victim == target)).count();
        ctx.um(0).seed = Seed::from_words(0, 1);
        assert!(ctx.ass_do(0, BLADE_SHIELD, 1));
        assert_eq!(ctx.u(target).stat(stat::HITPOINTS), hp_before);
        let hits_after = ctx.st.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, victim, .. } if *victim == target)).count();
        assert_eq!(hits_after, hits_before);
        assert!(ctx.st.combat.ass.log.iter().any(|e| matches!(e, AssEvent::Area { func: 142, hits: 1, .. })));

        // Within fixed reach, an attack-rating miss must not OR in skill result flags, while a hit does.
        ctx.um(target).pos = (103, 100);
        ctx.um(0).seed = Seed::from_words(0, 99);
        let mut spin_miss = Damage::default();
        assert_eq!(ctx.ass_missile_to_hit(0, target, 0x20, 0, &mut spin_miss, 1), 0);
        assert_eq!(spin_miss.result_flags, 0);

        ctx.um(0).seed = Seed::from_words(0, 1);
        let mut spin_hit = Damage::default();
        assert_ne!(ctx.ass_missile_to_hit(0, target, 0x20, 0, &mut spin_hit, 1) & 1, 0);
        assert_eq!(spin_hit.result_flags & 0x20, 0x20);

        ctx.um(0).seed = Seed::from_words(0, 1);
        assert!(ctx.ass_do(0, BLADE_SHIELD, 1));
        assert!(ctx.u(target).stat(stat::HITPOINTS) < hp_before);

        // Removing Blade Shield ownership causes SrvDoFunc 54 to fail without pulsing.
        ctx.st.combat.ass.log.clear();
        let hp_owned = ctx.u(target).stat(stat::HITPOINTS);
        ctx.st.combat.skill_levels.get_mut(&0).unwrap().remove(&BLADE_SHIELD);
        ctx.um(0).seed = Seed::from_words(0, 1);
        assert!(!ctx.ass_do(0, BLADE_SHIELD, 1));
        assert_eq!(ctx.u(target).stat(stat::HITPOINTS), hp_owned);
        assert!(!ctx.st.combat.ass.log.iter().any(|e| matches!(e, AssEvent::Area { func: 142, .. })));
    });
}

// ---- TCP: a scripted Assassin, an observer and an idle client ----

const IDLE_GUID: u32 = 3;
/// The zombie's unit id: after the three players.
const RUN_ZOMBIE: UnitId = 3;

#[derive(Clone, Copy, Debug)]
enum Step {
    Left(u16),
    Zombie,
    At(i32, i32),
}

struct AssRun {
    assassin: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    idle: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// One Assassin encounter: class 6 at (100, 100) with life 300, mana 500 and two katars (HT2);
/// the barbarian observer at (96, 104) and the idle client (guid 3) at (104, 96), both
/// unpartied; the fixture zombie (life 2000) at `zombie_x`; the steps at their frames; the
/// installed states.txt send flags; level 2 (outside town).
fn ass_run(steps: &[(u32, Step)], zombie_x: i32, frames: u32) -> AssRun {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 2000, None);
    config.commands.clear();
    config.rules.states = installed_states().clone();
    config.frames = frames;
    config.spawns[0].x = zombie_x;
    // Timed states require the monster's MonStats2 isAtt flag.
    config.rules.class.flags2 |= 1 << 9;
    let client = &mut config.clients[0].client;
    client.class = 6;
    client.char_name = b"Assassin".to_vec();
    let unit = client.unit.as_mut().unwrap();
    (unit.hitpoints, unit.max_life, unit.mana, unit.max_mana) = (300 << 8, 300 << 8, 500 << 8, 500 << 8);
    config.players[0] = PlayerSpec { client: 0, strength: 40, dexterity: 60, armor_class: 0, tohit: 2000, tohit_factor: 5, seed: (0x5EED, 666), vitality: 30, energy: 30, stats: &[] };
    let mut idle = observer_client(0xFFFF);
    idle.client.client_no = 3;
    idle.client.guid = IDLE_GUID;
    idle.client.char_name = b"Idle".to_vec();
    idle.client.unit.as_mut().unwrap().position = (104, 96);
    config.clients.push(idle);
    config.players.push(PlayerSpec { client: 2, seed: (0x0DDB_A11, 666), ..observer_spec() });

    let mut script = logon(6, b"Assassin");
    for &(frame, step) in steps {
        let command = match step {
            Step::Left(skill) => {
                script.push(0x3C);
                script.extend(skill.to_le_bytes());
                script.extend(0x8000u16.to_le_bytes());
                script.extend(u32::MAX.to_le_bytes());
                Command::SelectSkill { client: 0 }
            }
            Step::Zombie => {
                script.push(0x06);
                script.extend(1u32.to_le_bytes());
                script.extend(ZOMBIE_GUID.to_le_bytes());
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
    let levels: BTreeMap<i32, i32> = steps.iter().filter_map(|(_, s)| if let Step::Left(k) = s { Some((i32::from(*k), 1)) } else { None }).collect();
    let (assassin, observer, idle, report) = serve_three(config, script, move |area| {
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        let (weapon, other) = (item(i, b"ktr", WEAPON_GUID, &[]), item(i, b"ktr", QUIVER_GUID, &[]));
        for arm in [&weapon, &other] {
            for (id, value) in weapon_damage_stats(&arm.profile) {
                area.st.units[0].set(id, value);
            }
        }
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, 6, Some(weapon), Some(other)));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, levels);
        area.st.combat.level_id = 2;
    });
    AssRun { assassin: packets(&assassin), observer: packets(&observer), idle: packets(&idle), report }
}

/// Serve an encounter with the Assassin's `script`, the observer's and the idle client's logons.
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
    let assassin = read(script);
    thread::sleep(Duration::from_millis(50));
    let observer = read(logon(4, b"Observer"));
    thread::sleep(Duration::from_millis(50));
    let idle = read(logon(4, b"Idle"));
    let report = server.join().unwrap().unwrap();
    (assassin.join().unwrap(), observer.join().unwrap(), idle.join().unwrap(), report)
}

fn sendable(state: i32) -> bool {
    state > 0 && installed_states().valid(state as u32) && !installed_states().flag(state as u32, crate::monster::states::flag::NOSEND)
}

/// The Assassin's 0x4C / 0x4D casts of the skill on a stream.
fn casts(stream: &[Vec<u8>], skill: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill.to_le_bytes()).count()
}

/// A 0xA7 / 0xA8 state set of the unit on a stream.
fn state_sent(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: i32) -> bool {
    let state = state as u8;
    stream.iter().any(|p| p.len() >= 7 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state)))
}

fn launched(run: &AssRun, missile: usize) -> usize {
    launches(&run.report).iter().filter(|l| l.1 == missile).count()
}

fn ass(run: &AssRun, pick: impl Fn(&AssEvent) -> bool) -> usize {
    run.report.ass.iter().filter(|e| pick(e)).count()
}

fn ran(run: &AssRun, skill: i32, func: i32) -> usize {
    ass(run, |e| matches!(e, AssEvent::Skill { skill: s, func: f, ok: true, .. } if *s == skill && *f == func))
}

/// The 0xA3 packets of one skill as (param, target type, target guid, value3, value4).
fn progressive(stream: &[Vec<u8>], skill_id: u16) -> Vec<(u8, u8, u32, u32, u32)> {
    let u32_at = |p: &[u8], i: usize| u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
    stream
        .iter()
        .filter(|p| p[0] == 0xA3 && p.len() == 0x18 && u16::from_le_bytes([p[2], p[3]]) == skill_id)
        .map(|p| (p[1], p[0x0B], u32_at(p, 0x0C), u32_at(p, 0x10), u32_at(p, 0x14)))
        .collect()
}

fn hits_on_zombie(run: &AssRun) -> usize {
    run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, victim: RUN_ZOMBIE, .. })).count()
}

/// The Assassin's server track (frame, cell).
fn track(run: &AssRun) -> Vec<(u32, (i32, i32))> {
    run.report.tracks.iter().filter(|t| t.1 == 0).map(|t| (t.0, (t.2.0 as i32, t.2.1 as i32))).collect()
}

/// No drift or teleport: no 0x15 for the Assassin on any stream and one cell in the track.
fn still(run: &AssRun) -> (bool, String) {
    let moved = [&run.assassin, &run.observer, &run.idle].iter().any(|s| s.iter().any(|p| p[0] == 0x15 && p.len() >= 6 && p[2..6] == ARCHER_GUID.to_le_bytes()));
    let cells: BTreeSet<(i32, i32)> = track(run).into_iter().map(|t| t.1).collect();
    let ok = !moved && cells.len() <= 1 && cells.iter().all(|c| *c == (100, 100));
    (ok, format!("the Assassin stays: 0x15 {moved}, track {cells:?}"))
}

/// Check every Assassin skill over TCP from two watching clients. Attack releases accumulated
/// charges, kicks and claws hit the zombie, and Dragon Flight alone changes position. Check missile
/// casts, buffs and summon requests in separate encounters.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn assassin_skills_on_a_live_zombie() {
    use Step::{At, Left, Zombie};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |what: String, ok: bool, run: &AssRun| {
        if !ok {
            let unported: BTreeSet<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            let modes: Vec<(u32, u32)> = run.report.events.iter().filter_map(|e| if let Event::Mode { frame, unit: 0, mode } = e { Some((*frame, *mode)) } else { None }).collect();
            fails.push(format!(
                "{what}\n  ass {:?}\n  unported {unported:?}\n  modes {modes:?}\n  launches {:?}",
                run.report.ass.iter().take(40).collect::<Vec<_>>(),
                launches(&run.report).iter().take(20).collect::<Vec<_>>()
            ));
        }
    };
    let watched = |run: &AssRun, skill: u16, n: usize| casts(&run.observer, skill) == n && casts(&run.idle, skill) == n;
    let both = |run: &AssRun, guid: u32, unit_type: u8, state: i32| !sendable(state) || (state_sent(&run.observer, unit_type, guid, state) && state_sent(&run.idle, unit_type, guid, state));

    // ---- the charge-ups and the Attack release ----
    for (skill, state) in [(254u16, 122), (265, 123), (280, 124), (259, 125), (269, 127), (274, 126)] {
        let row = rules.skills[skill as usize];
        let steps = [(90, Left(skill)), (93, Zombie), (123, Zombie), (153, Zombie), (183, Left(0)), (186, Zombie)];
        let run = ass_run(&steps, 102, 260);
        let n = casts(&run.idle, skill);
        check(format!("charge {skill}: 3 casts on both watching streams ({n})"), watched(&run, skill, 3), &run);
        let charges: Vec<i32> = run.report.ass.iter().filter_map(|e| if let AssEvent::Charge { state: s, charges, .. } = e { (*s == state as u32).then_some(*charges) } else { None }).collect();
        let want: Vec<i32> = (1..=charges.len() as i32).map(|k| k.min(3)).collect();
        check(format!("charge {skill}: stacks {charges:?}"), !charges.is_empty() && charges == want, &run);
        check(format!("charge {skill}: state {state} on both watching streams"), both(&run, ARCHER_GUID, 0, state), &run);
        let releases: Vec<(u32, i32, Vec<i32>)> = run
            .report
            .ass
            .iter()
            .filter_map(|e| if let AssEvent::Release { frame, skill: s, charges, funcs, .. } = e { (*s == i32::from(skill)).then(|| (*frame, *charges, funcs.clone())) } else { None })
            .collect();
        // Stacking finishers below the charge count run first.
        let last = charges.last().copied().unwrap_or(0);
        let valid = |f: i32| f > 0 && f < 0xBF;
        let want_funcs: Vec<i32> = if row.prgstack() {
            (0..last as usize).map(|j| row.srvprgfunc[j]).filter(|&f| valid(f)).collect()
        } else {
            [row.srvprgfunc[last.max(1) as usize - 1]].into_iter().filter(|&f| valid(f)).collect()
        };
        check(
            format!("charge {skill}: one release at {last} charges with {want_funcs:?}: {releases:?}"),
            releases.len() == 1 && releases[0].0 >= 183 && releases[0].1 == last && releases[0].2 == want_funcs,
            &run,
        );
        // After the finisher, every watching client receives the skill, level, roll and charge
        // count.
        let want: Vec<(u8, u8, u32, u32, u32)> = run
            .report
            .ass
            .iter()
            .filter_map(|e| if let AssEvent::Release { skill: s, charges, roll, .. } = e { (*s == i32::from(skill)).then_some((*charges as u8, 1, ZOMBIE_GUID, *roll, 0)) } else { None })
            .collect();
        let (own, seen) = (progressive(&run.assassin, skill), progressive(&run.observer, skill));
        check(format!("charge {skill}: 0xA3 {want:?} on both: {own:?} / {seen:?}"), want.len() == 1 && own == want && seen == want, &run);
        check(format!("charge {skill}: hits"), hits_on_zombie(&run) >= 3, &run);
        let (ok, what) = still(&run);
        check(format!("charge {skill}: {what}"), ok, &run);
    }

    // ---- kicks and Dragon Claw ----
    let z3 = |skill: u16| vec![(90, Left(skill)), (93, Zombie), (123, Zombie), (153, Zombie)];
    for (skill, func) in [(255u16, 24), (270, 50), (260, 46)] {
        let run = ass_run(&z3(skill), 102, 200);
        check(format!("skill {skill}: 3 casts on both watching streams"), watched(&run, skill, 3), &run);
        check(format!("skill {skill}: function {func}"), ran(&run, i32::from(skill), func) >= 1, &run);
        check(format!("skill {skill}: hits"), hits_on_zombie(&run) >= 1, &run);
        if skill == 255 {
            check("Dragon Talon: kicks".into(), ass(&run, |e| matches!(e, AssEvent::Kick { .. })) >= 1, &run);
        }
        let (ok, what) = still(&run);
        check(format!("skill {skill}: {what}"), ok, &run);
    }

    // ---- Dragon Flight to the far zombie ----
    let run = ass_run(&[(90, Left(275)), (93, Zombie)], 108, 160);
    check("Dragon Flight: 1 cast on both watching streams".into(), watched(&run, 275, 1), &run);
    let flights: Vec<(u32, (i32, i32))> = run.report.ass.iter().filter_map(|e| if let AssEvent::Flight { frame, to, .. } = e { Some((*frame, *to)) } else { None }).collect();
    check(format!("Dragon Flight: one hop next to the zombie {flights:?}"), flights.len() == 1 && (flights[0].1.0 - 108).abs() <= 3 && (flights[0].1.1 - 100).abs() <= 3, &run);
    if let Some(&(frame, to)) = flights.first() {
        let mut wire = vec![0x15, 0];
        wire.extend(ARCHER_GUID.to_le_bytes());
        wire.extend((to.0 as u16).to_le_bytes());
        wire.extend((to.1 as u16).to_le_bytes());
        check(format!("Dragon Flight: 0x15 to {to:?} on both watching streams"), run.observer.iter().any(|p| p.starts_with(&wire)) && run.idle.iter().any(|p| p.starts_with(&wire)), &run);
        let after: BTreeSet<(i32, i32)> = track(&run).into_iter().filter(|t| t.0 > frame).map(|t| t.1).collect();
        check(format!("Dragon Flight: the track keeps {to:?} after the hop: {after:?}"), after.iter().all(|c| *c == to), &run);
        let before: BTreeSet<(i32, i32)> = track(&run).into_iter().filter(|t| t.0 < frame).map(|t| t.1).collect();
        check(format!("Dragon Flight: no drift before the hop: {before:?}"), before.iter().all(|c| *c == (100, 100)), &run);
        let moves = run.idle.iter().filter(|p| p[0] == 0x15 && p.len() >= 6 && p[2..6] == ARCHER_GUID.to_le_bytes()).count();
        check(format!("Dragon Flight: one 0x15 ({moves})"), moves == 1, &run);
    }
    // Dragon Flight uses the sequence event index to choose between teleport and kick. Sequence 21
    // has events at Cast frame 9 and Kick frame 4, so one cast performs both.
    check("Dragon Flight: do 52 twice (the teleport, then the kick half)".into(), ran(&run, 275, 52) == 2, &run);
    let kick_hits: Vec<u32> = run.report.events.iter().filter_map(|e| if let Event::Hit { frame, attacker: 0, victim: RUN_ZOMBIE, .. } = e { Some(*frame) } else { None }).collect();
    let hop = flights.first().map_or(u32::MAX, |f| f.0);
    check(format!("Dragon Flight: the kick half hits the zombie after the hop ({kick_hits:?}, hop {hop})"), kick_hits.len() == 1 && kick_hits[0] > hop, &run);

    // ---- Psychic Hammer, Mind Blast, Fire Blast, Shock Web, Blade Fury ----
    let run = ass_run(&z3(253), 104, 200);
    check("Psychic Hammer: 3 casts".into(), watched(&run, 253, 3), &run);
    check("Psychic Hammer: do 33 thrice".into(), ran(&run, 253, 33) == 3, &run);
    check("Psychic Hammer: hits".into(), hits_on_zombie(&run) >= 1, &run);
    let (ok, what) = still(&run);
    check(format!("Psychic Hammer: {what}"), ok, &run);

    let run = ass_run(&[(90, Left(273)), (93, At(104, 100)), (123, At(104, 100))], 104, 180);
    check("Mind Blast: 2 casts".into(), watched(&run, 273, 2), &run);
    check("Mind Blast: do 51 and its area".into(), ran(&run, 273, 51) == 2 && ass(&run, |e| matches!(e, AssEvent::Area { func: 51, .. })) == 2, &run);
    let (ok, what) = still(&run);
    check(format!("Mind Blast: {what}"), ok, &run);

    for (skill, missile, aim) in [(251u16, 385usize, Zombie), (256, 388, At(104, 100)), (266, 506, Zombie)] {
        let run = ass_run(&[(90, Left(skill)), (93, aim), (123, aim), (153, aim)], 106, 220);
        check(format!("skill {skill}: casts"), casts(&run.idle, skill) >= 1 && casts(&run.observer, skill) == casts(&run.idle, skill), &run);
        check(format!("skill {skill}: missile {missile}"), launched(&run, missile) >= 1, &run);
        if skill == 256 {
            check("Shock Web: the scatter (do 43)".into(), ass(&run, |e| matches!(e, AssEvent::Missiles { func: 43, missile: 388, .. })) >= 1, &run);
        }
        let (ok, what) = still(&run);
        check(format!("skill {skill}: {what}"), ok, &run);
    }

    // ---- the buffs: Cloak, Blade Shield, Burst of Speed, Fade, Venom ----
    for (skill, state) in [(264u16, 153), (277, 158), (258, 157), (267, 159), (278, 31)] {
        let run = ass_run(&[(90, Left(skill)), (93, At(100, 100))], 104, 260);
        check(format!("skill {skill}: 1 cast"), watched(&run, skill, 1), &run);
        check(format!("skill {skill}: state {state} on both watching streams"), both(&run, ARCHER_GUID, 0, state), &run);
        if skill == 264 {
            check("Cloak: 156 on the zombie".into(), both(&run, ZOMBIE_GUID, 1, 156), &run);
        }
        if skill == 277 {
            check("Blade Shield: the periodic spin (do 54 / 142)".into(), ass(&run, |e| matches!(e, AssEvent::Area { func: 142, .. })) >= 1, &run);
        }
        let (ok, what) = still(&run);
        check(format!("skill {skill}: {what}"), ok, &run);
    }

    // ---- traps, Blade Sentinel, shadows ----
    for skill in [257u16, 261, 262, 271, 272, 276, 268, 279] {
        let run = ass_run(&[(90, Left(skill)), (93, At(102, 102))], 106, 140);
        check(format!("skill {skill}: 1 cast"), watched(&run, skill, 1), &run);
        let class = rules.skills[skill as usize].summon;
        check(format!("skill {skill}: a summon request of class {class}"), run.report.ass_summons.iter().any(|r| r.skill == i32::from(skill) && r.class == class), &run);
        let (ok, what) = still(&run);
        check(format!("skill {skill}: {what}"), ok, &run);
    }

    assert!(fails.is_empty(), "{} failing verdicts\n{}", fails.len(), fails.join("\n"));
}
