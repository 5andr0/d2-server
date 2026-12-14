//! Native table casts on the shared stationary-monster fixture.

use super::*;
use super::miasma::step;

const AIM: (i32, i32) = (110, 100);
const LETHARGY: i32 = 393;
const RANCOR: i32 = 396;
const DEATH: i32 = 400;
const ABYSS: i32 = 402;

fn field(combat: &CombatRules, targets: &[(i32, i32)]) -> Area {
    let mut area = miasma::field(combat, targets);
    area.st.rules.class.mdt[0] |= 4;
    area.st.rules.ai.mdt[0] |= 4;
    area.st.rules.class.flags[2] |= 1;
    area
}

fn cast(area: &mut Area, skill: i32, level: i32, cost: i32) -> u32 {
    area.st.combat.skill_levels.entry(0).or_default().insert(skill, level);
    let mana = area.st.units[0].stat(cstat::MANA);
    area.with_ctx(|ctx| {
        assert!(ctx.srv_start_skill(0, skill));
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana);
        ctx.spawn_missile_function(0, skill);
        assert_eq!(ctx.u(0).stat(cstat::MANA), mana - cost);
    });
    let guid = area.st.combat.missile_counter;
    let f = &area.st.combat.flights[&guid];
    assert_eq!((f.skill, f.level, cell(f.fixed)), (skill, level, AIM));
    guid
}

fn variants(combat: &CombatRules) {
    for (skill, ids, filter) in [
        (LETHARGY, [699, 686, 702], 3),
        (RANCOR, [700, 687, 703], 2),
        (DEATH, [701, 688, 704], 0x44002),
    ] {
        let row = combat.skills[skill as usize];
        assert_eq!(row.aurafilter, filter);
        let mut area = field(combat, &[]);
        for (level, slot, radius) in [(1, 0, 4), (9, 0, 4), (10, 1, 6), (19, 1, 6), (20, 2, 8), (25, 2, 8)] {
            let cost = match skill {
                LETHARGY => 4 << 8,
                RANCOR => 12 << 8,
                _ => (19 + level) << 7,
            };
            area.st.units[0].set(cstat::MANA, 100 << 8);
            let guid = cast(&mut area, skill, level, cost);
            assert_eq!(area.st.combat.flights.len(), 1);
            let f = &area.st.combat.flights[&guid];
            assert_eq!((f.missile, f.radius, f.total), (ids[slot], radius, 100 + 25 * level));
        }
        area.st.combat.sorc.cursor.insert(0, (0, 0));
        let before = area.st.combat.missile_counter;
        let mana = area.st.units[0].stat(cstat::MANA);
        area.with_ctx(|ctx| ctx.spawn_missile_function(0, skill));
        assert_eq!(area.st.combat.missile_counter, before);
        assert!(area.st.combat.flights.contains_key(&before));
        assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
    }
}

fn pulses(combat: &CombatRules) {
    let mut area = field(combat, &[(114, 100), (115, 100)]);
    let guid = cast(&mut area, LETHARGY, 1, 4 << 8);
    area.st.combat.sorc.cursor.insert(0, (130, 100));
    let state = combat.skills[LETHARGY as usize].auratargetstate as u32;
    let stats = combat.skills[LETHARGY as usize].aurastat;
    for elapsed in 0..125 {
        step(&mut area, guid);
        let unit = &area.st.units[1];
        let list = &unit.states.lists[unit.states.by_state(state).unwrap()];
        assert_eq!(list.timeout, area.st.frame as i32 - elapsed % 6 + 12);
        assert_eq!([0, 1, 2].map(|i| list.base(stats[i] as u32)), [-50, -33, -50]);
        assert!(!area.st.units[2].state(state));
    }
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(area.st.units[0].stat(cstat::MANA), 96 << 8);
    area.st.frame += 8;
    area.with_ctx(|ctx| ctx.remove_stat_lists_after_timeout(1));
    assert!(!area.st.units[1].state(state));
}

fn rancor(combat: &CombatRules) {
    let mut area = field(combat, &[AIM]);
    let guid = cast(&mut area, RANCOR, 10, 12 << 8);
    let mut seed = area.st.combat.flights[&guid].seed.clone();
    let confused = seed.draw() % 100 < 75;
    for _ in 0..7 {
        step(&mut area, guid);
    }
    let row = &combat.skills[RANCOR as usize];
    let unit = &area.st.units[1];
    let list = &unit.states.lists[unit.states.by_state(row.auratargetstate as u32).unwrap()];
    assert_eq!([0, 1].map(|i| list.base(row.aurastat[i] as u32)), [95, 14]);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
    assert_eq!(area.st.combat.summon.switch_ai.contains_key(&1), confused);
    area.remove_player(0);
    step(&mut area, guid);
    assert!(!area.st.combat.flights.contains_key(&guid));
}

fn death(combat: &CombatRules) {
    let row = &combat.skills[DEATH as usize];
    assert_eq!((row.auraevent4, row.sumskill[0]), (Some((14, 34)), 403));
    let state = row.auratargetstate as u32;
    for mask in [1 << 6, 1 << 7] {
        let mut area = field(combat, &[AIM]);
        area.st.rules.class.flags[0] |= mask;
        let guid = cast(&mut area, DEATH, 1, 10 << 8);
        step(&mut area, guid);
        assert!(!area.st.units[1].state(state));
    }
    for elite in [0, summon::montype::CHAMPION, summon::montype::UNIQUE, summon::montype::SUPERUNIQUE] {
        let mut area = field(combat, &[AIM, (113, 100), (115, 100)]);
        area.st.combat.summon.mon_type.insert(1, elite);
        let max = area.st.units[1].stat(stat::MAXHP);
        area.st.units[1].set(stat::HITPOINTS, max * 12 / 100);
        let guid = cast(&mut area, DEATH, 1, 10 << 8);
        step(&mut area, guid);
        if elite != 0 {
            assert!(area.st.units[1].state(state));
            assert_eq!(area.st.units[1].stat(stat::HITPOINTS), max * 12 / 100);
            let missile = elite == summon::montype::UNIQUE;
            let mut hit = Damage { result_flags: 1, dmg_total: max * 3 / 100, ..Damage::default() };
            if missile {
                hit.hit_flags = 0x20;
                hit.mag = hit.dmg_total;
            }
            area.with_ctx(|ctx| {
                ctx.apply_damage_to_unit(0, 1, &mut hit, missile);
                ctx.get_hit_calculation(0, 1, &mut hit);
            });
        }
        assert_eq!(area.st.units[1].stat(stat::HITPOINTS), 0);
        assert!(area.st.units[2].stat(stat::HITPOINTS) < max);
        assert_eq!(area.st.units[3].stat(stat::HITPOINTS), max);
        let explosions = area.st.combat.nec_log.iter()
            .filter(|e| matches!(e, skill_nec::NecEvent::CorpseExplosion { corpse: 1, .. }));
        assert_eq!(explosions.count(), 1);
    }

    let mut area = field(combat, &[AIM]);
    let guid = cast(&mut area, DEATH, 1, 10 << 8);
    step(&mut area, guid);
    assert_eq!(area.st.combat.sorc.unit_events[&1].len(), 3);
    area.st.frame += 12;
    area.with_ctx(|ctx| ctx.remove_stat_lists_after_timeout(1));
    assert!(!area.st.units[1].state(state));
    assert!(area.st.combat.sorc.unit_events[&1].is_empty());
}

fn abyss(combat: &CombatRules) {
    let mut area = field(combat, &[AIM, (118, 100), (119, 100), (112, 100)]);
    area.st.combat.pal.unselectable.insert(4);
    area.st.combat.skill_levels.insert(0, [(397, 5), (395, 2), (399, 3)].into());
    let guid = cast(&mut area, ABYSS, 1, 23 << 8);
    let f = &area.st.combat.flights[&guid];
    assert_eq!((f.missile, f.radius, f.total), (709, 8, 50));
    assert_eq!((f.stat(cstat::MAGICMINDAM), f.stat(cstat::MAGICMAXDAM)), (30 << 8, 60 << 8));
    assert_eq!(area.st.units[0].stat(layer(ABYSS, STAT_SKILL_COOLDOWN)), area.st.frame as i32 + 30);
    let mut seed = f.seed.clone();
    let hp = |a: &Area| [1usize, 2, 3, 4].map(|i| a.st.units[i].stat(stat::HITPOINTS));
    for unit in &mut area.st.units[1..] {
        unit.set(stat::MAXHP, 500 << 8);
        unit.set(stat::HITPOINTS, 500 << 8);
    }
    let mut expected = hp(&area);
    for elapsed in 0..50 {
        if elapsed % 12 == 0 {
            let damage = (30 << 8) + seed.draw_below(30 << 8) as i32;
            expected[0] -= damage;
            expected[1] -= damage;
        }
        step(&mut area, guid);
        assert_eq!(hp(&area), expected);
    }
    assert!(!area.st.combat.flights.contains_key(&guid));
    let collapse = area.st.combat.missile_counter;
    let f = &area.st.combat.flights[&collapse];
    assert_eq!((f.missile, f.total, f.radius), (715, 1, 8));
    step(&mut area, collapse);
    let after = hp(&area);
    assert!(after[0] < expected[0] && after[1] == after[0]);
    assert_eq!(&after[2..], &expected[2..]);
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(area.st.units[0].stat(cstat::MANA), 77 << 8);
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and native D2_SERVER_TEST_DATA_D2R"]
fn installed_warlock_sigils_and_abyss() {
    let paths = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(env::var_os)
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>());
    let mut checked = false;
    for path in paths {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 0).unwrap();
        let mut area = field(&combat, &[AIM]);
        for skill in [LETHARGY, RANCOR, DEATH, ABYSS] {
            area.st.combat.skill_levels.insert(0, [(skill, 1)].into());
            area.st.units[0].set(cstat::MANA, 0);
            assert!(!area.with_ctx(|ctx| ctx.srv_start_skill(0, skill)));
            area.st.units[0].set(cstat::MANA, 100 << 8);
            area.st.rules.native_d2r = false;
            area.with_ctx(|ctx| ctx.spawn_missile_function(0, skill));
            assert!(area.st.combat.flights.is_empty());
            assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
            area.st.rules.native_d2r = true;
        }
        variants(&combat);
        pulses(&combat);
        rancor(&combat);
        death(&combat);
        abyss(&combat);
        checked = true;
    }
    assert!(checked, "set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
}
