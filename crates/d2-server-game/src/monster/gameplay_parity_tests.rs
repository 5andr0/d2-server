//! Regression tests for 1.14d resistance clamping, Paladin aura passives, hireling combat damage,
//! Fire Golem death explosions and Clay Golem slow caps.

use super::*;
use crate::egress::frame::Game;
use crate::monster::ai::mode;
use crate::monster::defense::stat as dstat;
use crate::monster::live::combat::skill_sor::{Other, UnitEvent};
use crate::monster::live::combat::summon::{
    CLASS_FIRE_GOLEM, EVENT_UMOD, UMOD_CORPSE_EXPLODE_FIXED, montype,
};
use crate::monster::live::combat::umod::UmodPhase;
use crate::monster::live::{MonsterTraits, SpawnSpec};
use crate::unit_timers::TimerFamily;

fn attach_state_stat(unit: &mut Unit, state: u32, stat: u32, value: i32) {
    let mut list = StatList::new(0, 0, unit.kind, unit.guid);
    list.state = state;
    list.set_stat(stat, value, 0);
    unit.states.attach(list);
}

#[test]
fn classic_clamp_resist_penalty_uses_base_resistance_across_pulses_and_curses() {
    let mut area = hell_leech_area();
    area.st.rules.native_d2r = false;
    let monster = 2;
    area.st.units[monster as usize].set(dstat::FIRERESIST, 110);
    area.st.units[monster as usize].set(dstat::DAMAGERESIST, 100);
    area.st.units[monster as usize].set(dstat::LIGHTRESIST, 50);
    // Non-base resistance bonuses do not count toward the base immunity check.
    attach_state_stat(&mut area.st.units[monster as usize], 47, dstat::LIGHTRESIST, 60);

    area.with_ctx(|ctx| {
        // First Conviction pulse breaks immunity at one fifth.
        let p1 = ctx.clamp_resist_penalty(monster, dstat::FIRERESIST as i32, -85);
        assert_eq!(p1, -17);
        attach_state_stat(ctx.um(monster), 28, dstat::FIRERESIST, p1);
        assert_eq!(ctx.u(monster).stat(dstat::FIRERESIST), 93);

        // Second Conviction pulse and overlapping Lower Resist must still see base 110 >= 100.
        let p2 = ctx.clamp_resist_penalty(monster, dstat::FIRERESIST as i32, -85);
        assert_eq!(p2, -17);
        let lr = ctx.clamp_resist_penalty(monster, dstat::FIRERESIST as i32, -55);
        assert_eq!(lr, -11);
        attach_state_stat(ctx.um(monster), 61, dstat::FIRERESIST, lr);
        assert_eq!(ctx.u(monster).stat(dstat::FIRERESIST), 82);

        // Amplify Damage recast and overlapping Decrepify on a 100% physical immune monster.
        let amp1 = ctx.clamp_resist_penalty(monster, dstat::DAMAGERESIST as i32, -100);
        assert_eq!(amp1, -20);
        attach_state_stat(ctx.um(monster), 9, dstat::DAMAGERESIST, amp1);
        assert_eq!(ctx.u(monster).stat(dstat::DAMAGERESIST), 80);
        assert_eq!(ctx.clamp_resist_penalty(monster, dstat::DAMAGERESIST as i32, -100), -20);
        assert_eq!(ctx.clamp_resist_penalty(monster, dstat::DAMAGERESIST as i32, -50), -10);

        // Base 50 + state 60 = 110 total, but base < 100 so full penalty applies.
        assert_eq!(ctx.clamp_resist_penalty(monster, dstat::LIGHTRESIST as i32, -85), -85);

        // Players and hirelings are never clamped to one fifth.
        ctx.um(0).set(dstat::FIRERESIST, 110);
        assert_eq!(ctx.clamp_resist_penalty(0, dstat::FIRERESIST as i32, -85), -85);
        ctx.um(monster).class_id = 271;
        assert_eq!(ctx.clamp_resist_penalty(monster, dstat::FIRERESIST as i32, -85), -85);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_conviction_second_pulse_and_curses_keep_one_fifth_penalty() {
    const CONVICTION: i32 = 123;
    const LOWER_RESIST: i32 = 91;
    const AMPLIFY_DAMAGE: i32 = 66;
    const DECREPIFY: i32 = 87;
    const STATE_CONVICTION: u32 = 28;
    const STATE_LOWER_RESIST: u32 = 61;
    const STATE_AMPLIFY: u32 = 9;
    const STATE_DECREPIFY: u32 = 60;

    let (mut area, zombies) = summon_tests::class_area(
        3,
        &[(CONVICTION, 20), (LOWER_RESIST, 10), (AMPLIFY_DAMAGE, 1), (DECREPIFY, 1)],
        500,
        &[(103, 100)],
    );
    area.st.rules.native_d2r = false;
    let zombie = zombies[0];
    area.st.units[zombie as usize].set(dstat::FIRERESIST, 110);
    area.st.units[zombie as usize].set(dstat::DAMAGERESIST, 100);
    area.st.combat.sorc.cursor.insert(0, (103, 100));

    area.with_ctx(|ctx| {
        let conv_row = ctx.skill_row(CONVICTION);
        let full_conv = ctx.skill_calc_value(0, conv_row.aurastatcalc[1], CONVICTION, 20);
        assert!(full_conv <= -100, "level 20 Conviction fire penalty {full_conv}");

        // Pulse 1 and Pulse 2 of Conviction must both apply one fifth, never the full penalty.
        assert!(ctx.pal_do(0, CONVICTION, 20));
        let after_p1 = ctx.u(zombie).stat(dstat::FIRERESIST);
        assert_eq!(after_p1, 110 + full_conv / 5);
        assert!(after_p1 < 100, "immunity should be broken after pulse 1");
        assert!(ctx.u(zombie).state(STATE_CONVICTION));

        assert!(ctx.pal_do(0, CONVICTION, 20));
        let after_p2 = ctx.u(zombie).stat(dstat::FIRERESIST);
        assert_eq!(after_p2, after_p1, "second Conviction pulse must keep one-fifth penalty");

        // Lower Resist on top of broken-immunity Conviction must also apply one fifth.
        let lr_row = ctx.skill_row(LOWER_RESIST);
        let full_lr = ctx.skill_calc_value(0, lr_row.aurastatcalc[0], LOWER_RESIST, 10);
        assert!(full_lr < 0);
        ctx.nec_do(0, LOWER_RESIST, 10);
        assert!(ctx.u(zombie).state(STATE_LOWER_RESIST));
        assert_eq!(ctx.u(zombie).stat(dstat::FIRERESIST), after_p2 + full_lr / 5);

        // Amplify Damage recast and Decrepify on a 100% physical-immune monster.
        ctx.nec_do(0, AMPLIFY_DAMAGE, 1);
        assert!(ctx.u(zombie).state(STATE_AMPLIFY));
        assert_eq!(ctx.u(zombie).stat(dstat::DAMAGERESIST), 80);
        ctx.nec_do(0, AMPLIFY_DAMAGE, 1);
        assert_eq!(ctx.u(zombie).stat(dstat::DAMAGERESIST), 80);

        ctx.nec_do(0, DECREPIFY, 1);
        assert!(ctx.u(zombie).state(STATE_DECREPIFY));
        assert_eq!(ctx.u(zombie).stat(dstat::DAMAGERESIST), 90);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_fanaticism_overwrites_caster_ed_across_pulses() {
    const FANATICISM: i32 = 122;
    const STATE_FANATICISM: u32 = 49;

    let mut ally_client = observer_client(0xFFFF).client;
    ally_client.room = Some(1);
    let game = Game { clients: vec![archer_client(0xFFFF, 0).client, ally_client], ..Default::default() };
    let (mut area, _) = summon_tests::class_area(3, &[(FANATICISM, 20)], 500, &[]);
    let ally = area.add_player(&game, &observer_spec(), &[]);
    area.st.units[ally as usize].room = Some(1);
    area.st.units[ally as usize].pos = (103, 100);
    area.st.combat.parties.insert(0, 1);
    area.st.combat.parties.insert(ally, 1);

    area.with_ctx(|ctx| {
        let row = ctx.skill_row(FANATICISM);
        let ed_stat = cstat::DAMAGEPERCENT;
        let aura_idx = row.aurastat.iter().position(|&s| s == ed_stat as i32).expect("Fanaticism aura ED slot");
        let passive_idx = row.passivestat.iter().position(|&s| s == ed_stat as i32).expect("Fanaticism passive ED slot");
        let party_ed = ctx.skill_calc_value(0, row.aurastatcalc[aura_idx], FANATICISM, 20);
        let caster_ed = ctx.skill_calc_value(0, row.passivecalc[passive_idx], FANATICISM, 20);
        assert!(party_ed > 0 && caster_ed > party_ed, "party {party_ed} caster {caster_ed}");

        for pulse in 1..=2 {
            assert!(ctx.pal_do(0, FANATICISM, 20), "pulse {pulse}");
            assert!(ctx.u(0).state(STATE_FANATICISM));
            assert!(ctx.u(ally).state(STATE_FANATICISM));
            assert_eq!(
                ctx.u(0).stat(ed_stat),
                caster_ed,
                "pulse {pulse}: caster ED should equal passive ED, not passive + party",
            );
            assert_eq!(ctx.u(ally).stat(ed_stat), party_ed, "pulse {pulse}: ally ED");
        }
    });
}

#[test]
fn umod_merc_overwrites_combat_damage_without_double_counting() {
    const UMOD_MERC: u8 = 19;
    const ACT2_GUARD: i32 = 338;
    const ACT5_BARB: i32 = 561;
    const ACT1_ROGUE: i32 = 0x10F;

    for class_id in [ACT2_GUARD, ACT5_BARB] {
        let mut area = hell_leech_area();
        let merc = 2;
        let u = &mut area.st.units[merc as usize];
        u.class_id = class_id;
        // Base hireling stats + equipped weapon stats.
        u.set(stat::MINDAMAGE, 10);
        u.set(stat::MAXDAMAGE, 20);
        u.item_stats.insert(stat::MINDAMAGE << 16, 5);
        u.item_stats.insert(stat::MAXDAMAGE << 16, 12);
        u.item_stats.insert(cstat::SECONDARY_MINDAMAGE << 16, 8);
        u.item_stats.insert(cstat::SECONDARY_MAXDAMAGE << 16, 16);
        area.st.combat.summon.umods.insert(merc, vec![UMOD_MERC]);

        area.with_ctx(|ctx| {
            // Simulate recalculate_combat_stats setting A1MinD=4, A1MaxD=9 on the flag-1 list.
            for swing in 1..=2 {
                ctx.um(merc).set_combat(stat::MINDAMAGE, 4);
                ctx.um(merc).set_combat(stat::MAXDAMAGE, 9);
                ctx.umod_dispatch(merc, UmodPhase::ModeStart);

                // Expected flag-1 values: stat(MIN) + stat(SEC_MIN) - 1 = (10 + 4 + 5) + 8 - 1 = 26,
                // stat(MAX) + stat(SEC_MAX) - 1 = (20 + 9 + 12) + 16 - 1 = 56 (overwriting 4 and 9).
                assert_eq!(
                    ctx.u(merc).combat.get(&stat::MINDAMAGE).copied(),
                    Some(26),
                    "class {class_id} swing {swing}: A1MinD must not be double-counted",
                );
                assert_eq!(
                    ctx.u(merc).combat.get(&stat::MAXDAMAGE).copied(),
                    Some(56),
                    "class {class_id} swing {swing}: A1MaxD must not be double-counted",
                );
            }
        });
    }

    // Class 0x10F (Act 1 Rogue) skips the melee bonus.
    let mut area = hell_leech_area();
    let rogue = 2;
    area.st.units[rogue as usize].class_id = ACT1_ROGUE;
    area.st.units[rogue as usize].set(stat::MINDAMAGE, 10);
    area.st.units[rogue as usize].set(stat::MAXDAMAGE, 20);
    area.st.combat.summon.umods.insert(rogue, vec![UMOD_MERC]);
    area.with_ctx(|ctx| {
        ctx.um(rogue).set_combat(stat::MINDAMAGE, 4);
        ctx.um(rogue).set_combat(stat::MAXDAMAGE, 9);
        ctx.umod_dispatch(rogue, UmodPhase::ModeStart);
        assert_eq!(ctx.u(rogue).combat.get(&stat::MINDAMAGE).copied(), Some(4));
        assert_eq!(ctx.u(rogue).combat.get(&stat::MAXDAMAGE).copied(), Some(9));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_summoned_fire_golem_attaches_umod_and_explodes_on_death() {
    const FIRE_GOLEM: i32 = 94;
    const MONSTER_CORPSE_EXPLODE: usize = 117;

    let (mut area, zombies) = summon_tests::class_area(2, &[(FIRE_GOLEM, 5)], 500, &[(104, 100)]);
    let zombie = zombies[0];
    area.st.combat.sorc.cursor.insert(0, (102, 100));

    area.with_ctx(|ctx| {
        ctx.nec_do(0, FIRE_GOLEM, 5);
    });
    let golem = area
        .st
        .units
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == CLASS_FIRE_GOLEM)
        .expect("summoned Fire Golem")
        .id;
    assert_eq!(
        area.st.combat.summon.umods.get(&golem).map(Vec::as_slice),
        Some(&[UMOD_CORPSE_EXPLODE_FIXED][..]),
        "summoned Fire Golem must receive umod 0x1F once",
    );

    let hp_before = area.st.units[zombie as usize].stat(stat::HITPOINTS);
    let death_frame = area.st.frame;
    area.with_ctx(|ctx| ctx.kill_monster_by(golem, Some(zombie), false));
    assert_eq!(area.st.units[golem as usize].mode, mode::DEATH);
    assert_eq!(
        area.timers.pending_frame(TimerFamily::Monster, &golem, EVENT_UMOD),
        (death_frame + 4) as i32,
        "umod 0x1F must schedule death explosion four frames after death",
    );

    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    for _ in 0..5 {
        area.game_loop(&mut game).unwrap();
    }
    let exploded = area
        .st
        .combat
        .flights
        .values()
        .any(|f| f.owner == golem && f.missile == MONSTER_CORPSE_EXPLODE);
    assert!(exploded, "Fire Golem death must launch the corpse explosion missile");
    assert!(
        area.st.units[zombie as usize].stat(stat::HITPOINTS) < hp_before,
        "nearby hostile monster must take Fire Golem death explosion damage",
    );

    // Room-populated Fire Golems carry umod 0x1F via MonsterTraits without double-attaching.
    let guid = area.with_ctx(|ctx| ctx.next_monster_guid());
    let spec = SpawnSpec {
        guid,
        x: 106,
        y: 100,
        seed: (11, 22),
        room: 1,
        class: Some(CLASS_FIRE_GOLEM),
        creation_level: Some(crate::monster::live::CreationLevel { id: 2, ..Default::default() }),
    };
    area.add_spawns(&game, &[spec], 1);
    let populated = area
        .st
        .units
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && u.guid == guid)
        .expect("populated Fire Golem")
        .id;
    assert!(
        area.st.combat.summon.umods.get(&populated).is_none_or(Vec::is_empty),
        "room-populated spawn waits for MonsterTraits before attaching umod 0x1F",
    );
    area.apply_monster_traits(&[MonsterTraits {
        guid,
        umods: vec![UMOD_CORPSE_EXPLODE_FIXED],
        ..Default::default()
    }]);
    assert_eq!(
        area.st.combat.summon.umods.get(&populated).map(Vec::as_slice),
        Some(&[UMOD_CORPSE_EXPLODE_FIXED][..]),
    );
}

#[test]
fn clay_golem_slow_caps_at_50_for_champions_uniques_and_players() {
    const STAT_ITEM_SLOW: u32 = 150;
    const STAT_VELOCITYPERCENT: u32 = 67;
    const STAT_OTHER_ANIMRATE: u32 = 69;
    const STATE_SLOWED: u32 = 24;

    let run = |target: UnitId, mon_flags: u16, slow_stat: i32| -> (i32, i32, i32) {
        let mut area = hell_leech_area();
        area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
        let golem = 0;
        area.st.units[golem as usize].set(STAT_ITEM_SLOW, slow_stat);
        if mon_flags != 0 {
            area.st.combat.summon.mon_type.insert(target, mon_flags);
        }
        let event = UnitEvent { kind: 4, skill: 0, level: 1, func: 27, queue: 2, owner: 0 };
        area.with_ctx(|ctx| {
            assert_eq!(ctx.nec_event(golem, Other::Unit(target), None, event), Some(1));
        });
        let u = &area.st.units[target as usize];
        assert!(u.state(STATE_SLOWED));
        let idx = u.states.by_state(STATE_SLOWED).expect("slowed stat list");
        let list = &u.states.lists[idx];
        (list.base(STAT_VELOCITYPERCENT), list.base(stat::ATTACKRATE), list.base(STAT_OTHER_ANIMRATE))
    };

    // Normal monster: full slow up to 90% (0x5A).
    assert_eq!(run(2, 0, 65), (-65, -65, -65));
    assert_eq!(run(2, 0, 100), (-90, -90, -90));
    // Champion (0x4) and Unique (0x8): capped at 50% (0x32).
    assert_eq!(run(2, montype::CHAMPION, 65), (-50, -50, -50));
    assert_eq!(run(2, montype::UNIQUE, 65), (-50, -50, -50));
    assert_eq!(run(2, montype::CHAMPION | montype::UNIQUE, 100), (-50, -50, -50));
    // Player: capped at 50% (0x32).
    assert_eq!(run(1, 0, 65), (-50, -50, -50));
}
