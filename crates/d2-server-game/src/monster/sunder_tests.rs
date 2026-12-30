//! Native resistance ordering and skill-selected summon bonuses.

use super::*;
use crate::monster::defense::{apply_defensive_reduction, calculate_resistance};
use crate::monster::states::flag;

fn native_area() -> Area {
    let mut area = hell_leech_area();
    area.st.rules.native_d2r = true;
    for state in [9, 56, 60] {
        area.st.rules.states.flags[state] = 1 << flag::SUNDER_FULL;
    }
    area.st.rules.states.flags[73] = 1 << flag::SUNDER_RES_REDUCE;
    area
}

fn state_stat(unit: &mut Unit, state: u32, stat: u32, value: i32) {
    let mut list = StatList::new(0, 0, unit.kind, unit.guid);
    list.state = state;
    list.set_stat(stat, value, 0);
    unit.states.attach(list);
}

#[test]
fn all_six_resistances_are_sundered_per_attacker_before_pierce() {
    let mut area = native_area();
    let rows = [
        (36, 192u32, 366, 1), (39, 189, 333, 2), (41, 190, 334, 3),
        (43, 187, 335, 4), (37, 193, 358, 5), (45, 191, 336, 6),
    ];
    for (resist, _, pierce, amount) in rows {
        area.st.units[2].set(resist, 180);
        area.st.units[0].item_stats.insert(pierce << 16, amount);
        area.st.units[1].set(pierce, 200);
    }
    let hit = |area: &mut Area, attacker| {
        let mut d = Damage {
            phys: 100, fire: 100, ltng: 100, cold: 100, mag: 100, pois: 100,
            cold_len: 100, frz_len: 100, ..Default::default()
        };
        area.with_ctx(|ctx| apply_defensive_reduction(ctx, attacker, 2, &mut d));
        d
    };
    for (_, sunder, _, amount) in rows {
        area.st.units[0].item_stats.insert(sunder << 16, 300);
        assert_eq!(hit(&mut area, 0).dmg_total, 5 + amount, "sunder stat {sunder}");
        area.st.units[0].item_stats.remove(&(sunder << 16));
    }
    for (_, sunder, _, _) in rows {
        area.st.units[0].item_stats.insert(sunder << 16, 300);
    }
    let d = hit(&mut area, 0);
    assert_eq!([d.phys, d.fire, d.ltng, d.cold, d.mag, d.pois], [6, 7, 8, 9, 10, 11]);
    assert_eq!((d.cold_len, d.frz_len, d.dmg_total), (9, 9, 51));
    assert_eq!(hit(&mut area, 1).dmg_total, 0);
    area.st.rules.native_d2r = false;
    assert_eq!(hit(&mut area, 0).dmg_total, 0);
}

#[test]
fn cold_mastery_and_item_pierce_split_after_conviction_and_lower_resist() {
    let mut area = native_area();
    area.st.units[2].set(43, 110);
    area.st.units[0].item_stats.insert(335 << 16, 15);
    state_stat(&mut area.st.units[0], 73, 335, 105);
    area.with_ctx(|ctx| {
        let resistance = |ctx: &Ctx<'_>| calculate_resistance(ctx, 0, 2, true, Some(43), Some(44), Some(335));
        assert_eq!(resistance(ctx), 110, "pierce cannot break immunity");
        for (state, penalty, expected) in [(28, -85, -17), (61, -55, -11)] {
            let value = ctx.clamp_resist_penalty(2, 43, penalty);
            assert_eq!(value, expected);
            state_stat(ctx.um(2), state, 43, value);
        }
        assert_eq!(resistance(ctx), 46); // 110 - 17 - 11 - 21 - 15
        ctx.um(0).set(187, 300);
        assert_eq!(resistance(ctx), 31); // 95 - 17 - 11 - 21 - 15
        assert_eq!(ctx.u(2).stat(43), 82);
        ctx.um(2).states.lists.clear();
        ctx.um(2).set(43, 99);
        assert_eq!(resistance(ctx), -25); // 95 - 105 - 15
        ctx.um(2).set(43, 80);
        assert_eq!(resistance(ctx), -40);
    });
}

#[test]
fn full_curses_restore_five_shares_only_on_sundered_immunities() {
    for (state, penalty) in [(9, -100), (60, -50)] {
        let mut area = native_area();
        area.st.units[2].set(36, 150);
        area.with_ctx(|ctx| {
            let resistance = |ctx: &Ctx<'_>| calculate_resistance(ctx, 0, 2, true, Some(36), None, None);
            let value = ctx.clamp_resist_penalty(2, 36, penalty);
            state_stat(ctx.um(2), state, 36, value);
            assert_eq!(resistance(ctx), 150 + penalty / 5);
            ctx.um(0).set(192, 300);
            assert_eq!(resistance(ctx), 95 + penalty);
            ctx.um(2).states.lists.clear();
            // Terror carries the flag but supplies no resistance stat of its own.
            state_stat(ctx.um(2), 56, 67, -10);
            assert_eq!(resistance(ctx), 95);
        });
    }
}

#[test]
fn partial_sunder_respects_immunity_and_excludes_players_and_hirelings() {
    let mut area = native_area();
    area.st.units[0].set(189, 10);
    area.st.units[0].set(333, 8);
    area.st.units[2].set(39, 110);
    area.st.units[1].set(39, 110);
    area.with_ctx(|ctx| {
        let resistance = |ctx: &Ctx<'_>, target, monster| {
            calculate_resistance(ctx, 0, target, monster, Some(39), Some(40), Some(333))
        };
        assert_eq!(resistance(ctx, 2, true), 100);
        ctx.um(0).set(189, 11);
        assert_eq!(resistance(ctx, 2, true), 91);
        ctx.um(0).set(189, 300);
        assert_eq!(resistance(ctx, 1, false), 2);
        ctx.um(2).class_id = 271;
        assert!(!crate::monster::defense::DefenseHost::is_plain_monster(ctx, 2));
        assert_eq!(resistance(ctx, 2, false), 2);
    });
}

#[test]
fn summon_formulas_select_owner_stats_once_including_the_last_slot() {
    let mut area = native_area();
    let row = SkillRow {
        passivestat: std::array::from_fn(|k| [192].get(k).copied().unwrap_or(-1)),
        passivecalc: std::array::from_fn(|k| [0].get(k).copied().unwrap_or(-1)),
        ..Default::default()
    };
    let rules = area.st.combat.rules.as_mut().unwrap();
    rules.skills = vec![SkillRow::default(), row].into();
    // stat(192), stat(189), stat(336)
    rules.skill_code = vec![
        8, 192, 0, 7, 0, 1, 5, 0,
        8, 189, 0, 7, 0, 1, 5, 0,
        8, 80, 1, 7, 0, 1, 5, 0,
    ].into();
    rules.summon.stat_events.resize(368, [0; 4]);
    rules.summon.native_passives = vec![[(-1, -1); 9]; 2];
    rules.summon.native_passives[1][1] = (189, 8);
    rules.summon.native_passives[1][8] = (336, 16);
    for (id, value) in [(192u32, 300), (189, 300), (187, 300), (336, 12)] {
        area.st.units[0].item_stats.insert(id << 16, value);
    }
    area.with_ctx(|ctx| {
        ctx.apply_summon_passives(0, 2, 1, 1, &row);
        ctx.um(0).item_stats.clear();
        let pet = ctx.u(2);
        assert_eq!([pet.stat(192), pet.stat(189), pet.stat(187), pet.stat(336)], [300, 300, 0, 12]);
    });
}

#[test]
#[ignore = "requires installed native tables via D2_SERVER_TEST_DATA_D2R"]
fn installed_summon_and_state_flags_follow_native_tables() {
    let paths = env::var_os("D2_SERVER_TEST_DATA_D2R").expect("set D2_SERVER_TEST_DATA_D2R");
    for root in env::split_paths(&paths) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&root).unwrap();
        let tables = LootData::load(&mut source).unwrap().tables;
        let mut read = |name: &str| source.read_gameplay(name).unwrap().unwrap().bytes;
        let states = StateRules::parse(
            &read(crate::monster::states::STATES_MEMBER),
            &read(crate::monster::states::ITEMSTATCOST_MEMBER),
        ).unwrap();
        for id in [9, 56, 60] {
            assert!(states.flag(id, flag::SUNDER_FULL));
        }
        assert!(states.flag(73, flag::SUNDER_RES_REDUCE));
        assert!(!states.flag(28, flag::SUNDER_FULL) && !states.flag(61, flag::SUNDER_FULL));
        let mut rules = CombatRules {
            skills: ctables::skill_rows(&read(SKILLS_MEMBER), &tables).unwrap().into(),
            skill_code: read(SKILLSCODE_MEMBER).into(),
            ..Default::default()
        };
        rules.summon.native_passives = summon::native_passives(&read(r"data\global\excel\skills_ext.bin")).unwrap();
        rules.summon.stat_events.resize(states.stats.len(), [0; 4]);
        let mut area = native_area();
        area.st.rules.states = states;
        area.st.combat.rules = Some(rules);
        for id in [187, 189, 190, 191, 192, 193] {
            area.st.units[0].set(id, 300);
        }
        // Hydra, Revive, Spirit Wolf and the Warlock's Tainted.
        for (skill, expected) in [
            (62, [0, 300, 0, 0, 0, 0]),
            (95, [300; 6]),
            (227, [300, 0, 0, 0, 0, 0]),
            (376, [0, 300, 0, 0, 300, 0]),
        ] {
            area.with_ctx(|ctx| {
                let ids = [187, 189, 190, 191, 192, 193];
                for id in ids {
                    ctx.um(2).set(id, 0);
                }
                let row = ctx.skill_row(skill);
                ctx.apply_summon_passives(0, 2, skill, 1, &row);
                assert_eq!(ids.map(|id| ctx.u(2).stat(id)), expected, "skill {skill}");
            });
        }
    }
}
