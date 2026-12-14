//! Monster casts through the shared skill, aura and missile handlers.

use super::*;
use crate::monster::defense::stat::{COLDRESIST, FIRERESIST, LIGHTRESIST};

fn field(combat: &CombatRules) -> Area {
    let mut area = miasma::field(combat, &[(110, 100)]);
    area.st.frame = 1;
    area.st.units[0].set(stat::MAXHP, 1000 << 8);
    area.st.units[0].set(stat::HITPOINTS, 1000 << 8);
    area.st.units[1].path.dynamic.as_mut().unwrap().target = [110, 100];
    area
}

fn ground_cast(area: &mut Area, skill: i32) -> u32 {
    area.with_ctx(|ctx| {
        ctx.um(1).target = Some(0);
        assert!(ctx.colossal_cast(1, skill, 1));
        assert_eq!(ctx.u(1).target, Some(0));
    });
    area.st.combat.missile_counter
}

fn first_pulse(area: &mut Area) {
    let tick = area.timers.pending_frame(TimerFamily::Monster, &1, aura::EVENT_PERIODIC_SKILLS);
    assert!(tick > 1);
    area.st.frame = tick as u32;
    area.dispatch_timer_families(tick, &[TimerFamily::Monster]);
    assert!(area.timers.pending_frame(TimerFamily::Monster, &1, aura::EVENT_PERIODIC_SKILLS) > tick);
}

fn throwing_axe(combat: &CombatRules) {
    // The star finishes each ring with a spoke even after exhausting the requested pairs.
    for (level, bolts) in [(1, 12), (4, 20), (8, 32)] {
        let mut area = field(combat);
        area.with_ctx(|ctx| {
            ctx.um(1).target = Some(0);
            let axe = ctx.mon_creating_a_missile(1, 731, skill::ATTACK, level).unwrap();
            let impact = (105, 100);
            ctx.st.combat.flights.get_mut(&axe).unwrap().fixed = center(impact);
            assert_eq!(ctx.missile_hit_function(axe, Some(0)), Some(3));
            let children: Vec<_> = ctx.st.combat.flights.values().filter(|f| f.missile == 56).collect();
            assert_eq!(children.len(), bolts);
            assert!(children.iter().all(|f| (f.owner, f.skill, f.level, cell(f.fixed)) == (1, skill::ATTACK, level, impact)));
        });
    }

    let mut area = field(combat);
    area.with_ctx(|ctx| {
        ctx.um(1).target = Some(0);
        let axe = ctx.mon_creating_a_missile(1, 731, skill::ATTACK, 1).unwrap();
        ctx.st.rules.native_d2r = false;
        assert_eq!(ctx.missile_hit_function(axe, Some(0)), None);
        ctx.st.rules.native_d2r = true;
        ctx.st.combat.summon.freed.insert(1);
        assert_eq!(ctx.missile_hit_function(axe, None), Some(3));
        assert_eq!(ctx.st.combat.missile_counter, axe);
    });
}

fn cold_fissure(combat: &CombatRules) {
    let mut area = field(combat);
    let first = ground_cast(&mut area, 406);
    let second = ground_cast(&mut area, 406);
    assert_eq!(area.st.combat.flights[&first].missile, 725);
    area.with_ctx(|ctx| ctx.missile_step(first));
    let crack = area.st.combat.missile_counter;
    let f = &area.st.combat.flights[&crack];
    assert_eq!((f.owner, f.skill, f.missile), (1, 406, 726));
    assert_eq!((f.stat(cstat::COLDMINDAM), f.stat(cstat::COLDLENGTH)), (13 << 8, 75));
    let (x, y) = cell(f.fixed);
    let corner = |a: &Area| a.st.map.cell(Some(0), x + 1, y + 1).unwrap() & COLLIDE_MISSILE;
    assert_eq!(corner(&area), COLLIDE_MISSILE);
    // Both controllers scatter to the same point before the first crack ticks.
    area.with_ctx(|ctx| ctx.missile_step(second));
    assert_eq!(area.st.combat.missile_counter, crack);
    area.with_ctx(|ctx| ctx.retire(crack, (x, y), Retire::RoomRetired));
    assert_eq!(corner(&area), 0);
}

fn overlapping_missiles(combat: &CombatRules) {
    let mut area = field(combat);
    area.st.combat.current_skill.insert(1, 410);
    let center = ground_cast(&mut area, 406);
    area.with_ctx(|ctx| ctx.missile_step(center));
    let crack = area.st.combat.missile_counter;
    let volcano = ground_cast(&mut area, 413);
    assert_eq!(area.st.combat.flights[&volcano].missile, missile::VOLCANO);
    let last = ground_cast(&mut area, 412);
    assert_eq!(last - volcano, 3);
    for guid in volcano + 1..=last {
        let f = &area.st.combat.flights[&guid];
        assert_eq!((f.missile, f.skill, f.stat(cstat::FIREMINDAM)), (732, 412, 13 << 8));
        assert!(f.path.is_some());
    }
    // Resolve direct contacts in one frame. Only a second Twister is excluded.
    area.with_ctx(|ctx| {
        for guid in [crack, volcano, last] {
            assert!(ctx.hits(guid, Some(0), false).1);
            assert_eq!(ctx.st.combat.current_skill[&1], 410);
        }
        assert!(!ctx.hits(last - 1, Some(0), false).1);
        assert!(!ctx.u(0).state(STATE_JUSTHIT));
        assert!(ctx.u(0).stat(stat::HITPOINTS) < 1000 << 8);
    });
    for _ in 0..5 {
        miasma::step(&mut area, volcano);
    }
    let debris = area.st.combat.missile_counter;
    let f = &area.st.combat.flights[&debris];
    assert_eq!((f.missile, f.skill), (481, 413));
    area.with_ctx(|ctx| ctx.hits(debris, None, true));
    let pool = area.st.combat.missile_counter;
    let f = &area.st.combat.flights[&pool];
    assert_eq!((f.missile, f.skill), (483, 413));
    assert!(!area.with_ctx(|ctx| ctx.hits(pool, Some(0), false).1));
    area.st.frame += 6;
    assert!(area.with_ctx(|ctx| ctx.hits(pool, Some(0), false).1));
    assert!(!area.with_ctx(|ctx| ctx.hits(last - 1, Some(0), false).1));
}

// Keep the same missile IDs to isolate the edition switch from table selection.
fn legacy_collision_rules(combat: &CombatRules) {
    let mut area = field(combat);
    area.st.rules.native_d2r = false;
    area.with_ctx(|ctx| {
        assert!(!ctx.colossal_cast(1, 406, 1));
        ctx.spawn_missile_function_at(1, 414, 13);
        let states = &ctx.u(1).states;
        assert_eq!(states.lists[states.by_state(38).unwrap()].base(202), 0);
        let at = (105, 100);
        let launch = |ctx: &mut Ctx<'_>, missile, skill| {
            ctx.creating_missile(1, &skill_sor::missile_args(missile, skill, 1, Some(at), at)).unwrap()
        };
        let crack = launch(ctx, 726, 406);
        assert_eq!(ctx.st.map.cell(Some(0), at.0, at.1).unwrap() & COLLIDE_MISSILE, 0);
        let twister = launch(ctx, 732, 412);
        assert!(ctx.hits(crack, Some(0), false).1);
        assert!(ctx.u(0).state(STATE_JUSTHIT));
        assert!(!ctx.hits(twister, Some(0), false).1);
    });
}

fn monster_buffs(combat: &CombatRules) {
    for (skill, state, min, max) in [
        (408, 223, cstat::COLDMINDAM, cstat::COLDMAXDAM),
        (409, 222, cstat::LIGHTMINDAM, cstat::LIGHTMAXDAM),
    ] {
        let mut area = field(combat);
        area.st.units[1].target = Some(0);
        area.with_ctx(|ctx| ctx.spawn_missile_function_at(1, skill, 1));
        let caster = &area.st.units[1];
        assert!(caster.state(state));
        assert!(!area.st.units[0].state(state));
        assert_eq!((caster.stat(min), caster.stat(max)), (8, 10));
        assert_eq!(caster.stat(hit::stat::ITEM_TOHIT_PERCENT), 20);
    }

    let mut area = field(combat);
    let storm_id = |ctx: &Ctx<'_>| {
        let states = &ctx.u(1).states;
        states.lists[states.by_state(38).unwrap()].base(202)
    };
    let cast = area.with_ctx(|ctx| {
        mon_skill::add_skill(ctx.st, 1, 414, 13);
        ctx.st.combat.current_skill.insert(1, 414);
        ctx.um(1).target = Some(0);
        assert_eq!(ctx.mon_start_current_skill(1), 1);
        ctx.mon_process_skill_cast(1);
        assert!(ctx.u(1).state(38));
        assert!(ctx.st.combat.flights.is_empty());
        ctx.mon_clear_current_skill(1);
        storm_id(ctx)
    });
    assert_ne!(cast, 0);
    first_pulse(&mut area);
    assert!(area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { owner: 1, missile: 741, .. })));
    assert!(area.st.combat.flights.is_empty());
    assert!(area.st.units[0].stat(stat::HITPOINTS) < 1000 << 8);
    area.with_ctx(|ctx| {
        assert_eq!(storm_id(ctx), cast);
        assert!(!ctx.st.combat.current_skill.contains_key(&1));
        let row = ctx.skill_row(414);
        let guid = ctx.thunder_storm_bolt(1, 414, 13, &row, ctx.u(0).pos).unwrap();
        let bolt = &ctx.st.combat.flights[&guid];
        assert_eq!((bolt.skill, bolt.level, bolt.stat(202)), (414, 13, cast));
        ctx.st.combat.current_skill.insert(1, 414);
        assert_eq!(ctx.mon_start_current_skill(1), 1);
        ctx.mon_process_skill_cast(1);
        assert_ne!(storm_id(ctx), cast);
        assert_ne!(storm_id(ctx), 0);
    });
}

fn pierce_auras(combat: &CombatRules) {
    for (skill, state, resistance) in [(423, 224, FIRERESIST), (424, 225, LIGHTRESIST), (425, 226, COLDRESIST)] {
        let mut area = field(combat);
        area.with_ctx(|ctx| {
            mon_skill::add_skill(ctx.st, 1, skill, 20);
            ctx.st.combat.right_skill.insert(1, skill);
            ctx.select_right_aura(1, None, skill);
            assert!(ctx.u(1).state(state));
            assert!(!ctx.u(0).state(state));
        });
        first_pulse(&mut area);
        assert!(area.st.units[0].state(state));
        assert_eq!(area.st.units[0].stat(resistance), -100);
        assert_eq!(area.st.units[1].stat(resistance), 0);
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and native D2_SERVER_TEST_DATA_D2R"]
fn installed_colossal_auxiliary_skills() {
    let paths = env::var_os("D2_SERVER_TEST_DATA_D2R").expect("set D2_SERVER_TEST_DATA_D2R");
    for path in env::split_paths(&paths) {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 0).unwrap();
        throwing_axe(&combat);
        cold_fissure(&combat);
        overlapping_missiles(&combat);
        legacy_collision_rules(&combat);
        monster_buffs(&combat);
        pierce_auras(&combat);
    }
}
