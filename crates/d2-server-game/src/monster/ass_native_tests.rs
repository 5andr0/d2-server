//! Installed finishing skills and live equipment, independent of recipe creation.

use super::*;
use crate::item::{generate::flag, ground::Loot, stats::sync_player};
use crate::monster::states::{delta_packets, send_width};
use d2_gs::unit_states::{StateMessage, decode_state_message};
use std::sync::Arc;

const TIGER: i32 = 254;
const TALON: i32 = 255;
const CLAW: i32 = 260;
const COBRA: i32 = 265;
const TAIL: i32 = 270;
const FLIGHT: i32 = 275;
const PRESERVE: u32 = 200;

fn charge(ctx: &mut Ctx<'_>, skill: i32, count: usize) {
    let row = ctx.skill_row(skill);
    for _ in 0..count {
        ctx.add_charge_up_stack(0, skill, 1, row.aurastate as u32, row.aurastat[0] as u32);
    }
}

fn stack(ctx: &Ctx<'_>, skill: i32) -> Option<(i32, i32)> {
    let row = ctx.skill_row(skill);
    let states = &ctx.u(0).states;
    let state = row.aurastate as u32;
    let index = states.by_state(state);
    assert_eq!(states.get(state), index.is_some());
    let list = &states.lists[index?];
    Some((list.base(row.aurastat[0] as u32), list.timeout))
}

fn equipment_rolls(mut area: Area, data: Arc<LootData>) {
    let mut loot = Loot::new(data, inventory_moves::LOOT_SEED);
    for slot in [4, 5, 11] {
        inventory_moves::carry(&mut loot, b"ktr ", |item| {
            inventory_moves::equipped(slot)(item);
            item.set(PRESERVE, 50);
        });
    }
    area.st.loot = Some(loot);
    // The alternate set never contributes. Test the exact boundary with either
    // one eligible claw or both, including an otherwise valid inactive weapon.
    for (flags, roll, chance, keep) in [
        (flag::BROKEN, 49, 50, true),
        (flag::DISABLED, 50, 50, false),
        (0, 99, 100, true),
    ] {
        let claw = &mut area.st.loot.as_mut().unwrap().inventory(0).items[1];
        claw.flags = (claw.flags & !(flag::BROKEN | flag::DISABLED)) | flags;
        sync_player(&mut area.st, 0, 0);
        area.with_ctx(|ctx| {
            assert_eq!(ctx.u(0).stat(PRESERVE), chance);
            ctx.st.frame = 10;
            charge(ctx, TIGER, 3);
            charge(ctx, COBRA, 1);
            ctx.um(0).states.clear_changes();
            ctx.st.frame = 30;
            ctx.um(0).seed = Seed::from_words(0, roll);
            let mut expected = ctx.u(0).seed.clone();
            assert_eq!(expected.draw_below(100), roll);
            let preview = expected.clone().draw();
            ctx.st.combat.ass.log.clear();
            let hit = Damage { result_flags: 1, ..Damage::default() };
            ctx.release_charge_up_attack(0, skill::ATTACK, Some(&hit));
            assert_eq!(ctx.u(0).seed, expected);
            let releases: Vec<_> = ctx.st.combat.ass.log.iter().filter_map(|e| match e {
                AssEvent::Release { skill, charges, roll, .. } => Some((*skill, *charges, *roll)),
                _ => None,
            }).collect();
            assert_eq!(releases, [(TIGER, 3, preview), (COBRA, 1, preview)]);
            let unit = ctx.u(0);
            let rules = &ctx.st.rules.states;
            let packets = delta_packets(0, unit.guid, &unit.states, rules);
            if keep {
                assert!(packets.is_empty());
                assert_eq!(stack(ctx, TIGER), Some((3, 405)));
                assert_eq!(stack(ctx, COBRA), Some((1, 405)));
                assert_eq!(unit.stat(skill_ass::STAT_PROGRESSIVE_TOHIT), 200);
            } else {
                assert_eq!(stack(ctx, TIGER), Some((2, 385)));
                assert_eq!(stack(ctx, COBRA), None);
                assert_eq!(unit.stat(skill_ass::STAT_PROGRESSIVE_TOHIT), 100);
                assert_eq!(packets.len(), 2);
                let decode = |packet: &[u8]| decode_state_message(packet, |id| send_width(rules, id)).unwrap().0;
                assert!(matches!(decode(&packets[0]), StateMessage::Set { state: 122, stats, .. }
                    if stats.iter().any(|s| s.stat == 318 && s.value == 2)));
                assert!(matches!(decode(&packets[1]), StateMessage::Off { state: 123, .. }));
            }
            ctx.st.frame = 385;
            ctx.remove_stat_lists_after_timeout(0);
            assert_eq!(ctx.has_charge_state(0), keep);
            ctx.st.frame = 405;
            ctx.remove_stat_lists_after_timeout(0);
            assert!(!ctx.has_charge_state(0));
            assert_eq!(ctx.u(0).stat(skill_ass::STAT_PROGRESSIVE_TOHIT), 0);
        });
    }
}

fn strike_markers(mut area: Area, finisher: i32, level: i32, hits: usize, chance: i32) {
    area.with_ctx(|ctx| {
        let target = ctx.u(0).target.unwrap();
        ctx.um(target).set(stat::HITPOINTS, 10_000 << 8);
        ctx.st.combat.current_skill.insert(0, finisher);
        ctx.um(0).mode = match finisher {
            CLAW | FLIGHT => pmode::SEQUENCE,
            TALON | TAIL => pmode::KICK,
            skill::LEFT_HAND_SWING => pmode::SKILL4,
            _ => pmode::ATTACK1,
        };
        ctx.um(0).item_stats.insert(PRESERVE << 16, chance);
        charge(ctx, TIGER, 3);
        ctx.um(0).seed = Seed::from_words(0, 99);
        match finisher {
            skill::ATTACK | skill::LEFT_HAND_SWING => {
                // Normal swings still roll for accuracy with charges.
                ctx.melee_attack_effect(0, finisher);
                assert_eq!(stack(ctx, TIGER).unwrap().0, 3);
                ctx.um(0).seed = Seed::from_words(0, 1);
            }
            FLIGHT => {
                ctx.st.combat.seq_data.insert(0, 0);
                ctx.ass_do(0, FLIGHT, level);
                assert_eq!(stack(ctx, TIGER).unwrap().0, 3);
                ctx.st.combat.seq_data.insert(0, 1);
            }
            _ => assert!(ctx.ass_start(0, finisher, level)),
        }
        if finisher == TALON {
            assert!(ctx.u(0).combat_queue.is_empty());
            assert_eq!(ctx.u(0).seed, Seed::from_words(0, 99));
        }
        for i in 0..hits {
            if matches!(finisher, skill::ATTACK | skill::LEFT_HAND_SWING) {
                ctx.melee_attack_effect(0, finisher);
            } else {
                ctx.ass_do(0, finisher, level);
            }
            let left = if chance == 100 { 3 } else { 2 - i as i32 };
            assert_eq!(stack(ctx, TIGER).map(|s| s.0).unwrap_or(0), left, "skill {finisher} strike {i}");
            assert!(ctx.u(0).combat_queue.is_empty());
            if matches!(finisher, TALON | CLAW) {
                assert_eq!(ctx.st.combat.do_done.contains(&0), i + 1 == hits);
            }
        }
    });
    assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Release { skill: TIGER, .. })), hits);
    if finisher == TALON {
        let kicks: Vec<_> = area.st.combat.ass.log.iter().filter_map(|e| match e {
            AssEvent::Kick { knock, .. } => Some(*knock),
            _ => None,
        }).collect();
        assert_eq!(kicks, [false, false, true]);
    } else if finisher == FLIGHT {
        assert_eq!(ass_log(&area, |e| matches!(e, AssEvent::Flight { .. })), 1);
    }
}

fn stacked_effects(mut area: Area) {
    area.with_ctx(|ctx| {
        let target = ctx.u(0).target.unwrap();
        ctx.um(target).set(stat::HITPOINTS, 10_000 << 8);
        charge(ctx, 259, 3);
        charge(ctx, 280, 2);
        let hit = Damage { result_flags: 1, ..Damage::default() };
        ctx.um(0).item_stats.insert(PRESERVE << 16, 100);
        ctx.release_charge_up_attack(0, TALON, Some(&hit));
        assert_eq!(stack(ctx, 259).unwrap().0, 3);
        assert_eq!(stack(ctx, 280).unwrap().0, 2);
        ctx.um(0).item_stats.remove(&(PRESERVE << 16));
        ctx.release_charge_up_attack(0, TALON, Some(&hit));
        assert_eq!(stack(ctx, 259).unwrap().0, 2);
        assert_eq!(stack(ctx, 280).unwrap().0, 1);
        ctx.release_charge_up_attack(0, TALON, Some(&hit));
    });
    let effects: Vec<_> = area.st.combat.ass.log.iter().filter_map(|e| match e {
        AssEvent::Release { skill, funcs, .. } => Some((*skill, funcs.clone())),
        _ => None,
    }).collect();
    assert_eq!(effects, [
        (280, vec![143]), (259, vec![143, 38, 39]),
        (280, vec![143]), (259, vec![143, 38, 39]),
        (280, vec![40]), (259, vec![143, 38]),
    ]);
}

fn classic_release(mut area: Area) {
    area.with_ctx(|ctx| {
        charge(ctx, TIGER, 3);
        ctx.um(0).item_stats.insert(PRESERVE << 16, 100);
        let before = ctx.u(0).seed.clone();
        ctx.release_charge_up_attack(0, skill::ATTACK, Some(&Damage { result_flags: 1, ..Damage::default() }));
        assert_eq!(ctx.u(0).seed, before);
        assert_eq!(stack(ctx, TIGER), None);
    });
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_assassin_finishers() {
    classic_release(ass_area(&[(TIGER, 1)]).0);
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        let data = Arc::new(LootData::load(&mut source).unwrap());
        let mut read = |member| source.read_gameplay(member).unwrap().unwrap().bytes;
        let states = StateRules::parse(
            &read(crate::monster::states::STATES_MEMBER),
            &read(crate::monster::states::ITEMSTATCOST_MEMBER),
        ).unwrap();
        let fixture = || {
            let (mut area, _) = ass_area(&[(TIGER, 1), (COBRA, 1)]);
            area.st.rules.native_d2r = true;
            area.st.rules.states = states.clone();
            area.st.combat.rules = Some(rules.clone());
            area.st.units[0].class = 6;
            area.st.units[0].class_id = 6;
            area
        };
        equipment_rolls(fixture(), data);
        stacked_effects(fixture());
        let mut unnegotiated = fixture();
        unnegotiated.st.rules.native_d2r = false;
        classic_release(unnegotiated);
        let mut converted = crate::data_source::DataSource::open_d2r(&path).unwrap();
        let (converted_rules, _) = crate::world::generated::installed_combat_rules(&mut converted, 0).unwrap();
        assert!(!converted_rules.skills[TALON as usize].native);
        let (mut classic, _) = ass_area(&[(TIGER, 1)]);
        classic.st.combat.rules = Some(converted_rules);
        classic_release(classic);
        for (id, level, hits) in [(skill::ATTACK, 1, 1), (skill::LEFT_HAND_SWING, 1, 1), (TALON, 12, 3), (CLAW, 1, 2), (TAIL, 1, 1), (FLIGHT, 1, 1)] {
            let row = rules.skills[id as usize];
            assert!(row.native && row.finishing());
            assert_eq!(row.prgchargesconsumed, 1);
            for chance in [0, 100] {
                strike_markers(fixture(), id, level, hits, chance);
            }
        }
        let mut area = fixture();
        Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[CLAW as usize].prgchargesconsumed = 2;
        area.with_ctx(|ctx| {
            let hit = Damage { result_flags: 1, ..Damage::default() };
            let before = ctx.u(0).seed.clone();
            ctx.release_charge_up_attack(0, CLAW, Some(&hit));
            assert_eq!(ctx.u(0).seed, before);
            charge(ctx, TIGER, 3);
            ctx.release_charge_up_attack(0, CLAW, Some(&Damage::default()));
            assert_eq!(ctx.u(0).seed, before);
            ctx.release_charge_up_attack(0, CLAW, Some(&hit));
            assert_eq!(stack(ctx, TIGER).unwrap().0, 1);
            ctx.release_charge_up_attack(0, CLAW, Some(&hit));
            assert_eq!(stack(ctx, TIGER), None);
            // Losing the last charge restores the normal attack rating check.
            let target = ctx.u(0).target.unwrap();
            let hp = ctx.u(target).stat(stat::HITPOINTS);
            ctx.um(0).seed = Seed::from_words(0, 99);
            assert!(ctx.ass_start(0, CLAW, 1));
            ctx.ass_do(0, CLAW, 1);
            assert_eq!(ctx.u(target).stat(stat::HITPOINTS), hp);
        });
    }
}
