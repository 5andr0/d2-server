use super::*;
use crate::monster::{live::Area, live_tests::kill_award_area};

// Two players and a monster. Use a short synthetic aura and emit on every other tick.
const AURA: u32 = 110;

fn infect(caster: UnitId, victim: UnitId) -> (Area, u32) {
    let mut area = kill_award_area();
    let mut skills = vec![SkillRow::default(); 239];
    skills[238] = SkillRow {
        srvmissile: [-1, 515, -1, -1],
        auratargetstate: AURA as i32,
        aurastat: [-1; 6],
        elen: 40,
        e_len_sym_per_calc: -1,
        ..Default::default()
    };
    let mut missiles = vec![MissileRow::default(); 517];
    missiles[515] = MissileRow {
        srv_do_func: 30,
        sub_missile: [516, -1, -1],
        param: [2, 3, 0, 0, 0],
        size: 1,
        ..Default::default()
    };
    missiles[516] = MissileRow { srv_hit_func: 53, vel: 16, range: 8, size: 1, ..Default::default() };
    area.st.combat.rules = Some(CombatRules { skills: skills.into(), missiles, ..Default::default() });
    area.st.combat.game_seed.set(Seed::from_initial(7));
    assert!(area.with_ctx(|ctx| ctx.apply_aura_with_missile(caster, victim, 30, 238, 1)));
    let guid = area.st.combat.missile_counter;
    let controller = &area.st.combat.flights[&guid];
    let unit = &area.st.units[caster as usize];
    assert_eq!((controller.missile, controller.owner), (515, victim));
    assert_eq!(controller.target_xy, (unit.kind as i32, unit.guid as i32));
    (area, guid)
}

fn assert_forced_end(area: &mut Area, guid: u32, caster: UnitId) {
    let flight = &area.st.combat.flights[&guid];
    let (room, at) = (flight.room, cell(flight.fixed));
    let seed = area.st.units[caster as usize].seed.words();
    let game_seed = area.st.combat.game_seed.read();
    let counter = area.st.combat.missile_counter;
    // A forced hit clears even a shared marker at the old cell, before following the victim.
    area.st.map.add_width(room, at.0, at.1, 1, COLLIDE_MISSILE);
    assert_ne!(area.st.map.cell(room, at.0, at.1).unwrap() & COLLIDE_MISSILE, 0);
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert_eq!(area.st.map.cell(room, at.0, at.1).unwrap() & COLLIDE_MISSILE, 0);
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert_eq!(area.st.combat.events.last(), Some(&MissileEvent::Retire { frame: 0, guid, cell: at, why: Retire::Expired }));
    assert_eq!(area.st.units[caster as usize].seed.words(), seed);
    assert_eq!(area.st.combat.game_seed.read(), game_seed);
    assert_eq!(area.st.combat.missile_counter, counter);
}

#[test]
fn departure_before_tick_stops_the_controller_before_following_or_drawing() {
    for departed in [0, 1] {
        let (mut area, guid) = infect(0, 1);
        area.remove_player(departed);
        area.st.units[1].pos.0 += 1;
        assert_forced_end(&mut area, guid, 0);
    }

    let (mut area, guid) = infect(2, 1);
    area.with_ctx(|ctx| ctx.free_unit(2));
    assert_forced_end(&mut area, guid, 2);
}

#[test]
fn missing_caster_ends_the_controller_even_between_emissions() {
    let (mut area, guid) = infect(0, 1);
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert_eq!(area.st.combat.flights[&(guid + 1)].missile, 516);
    // The caster GUID still exists, but only in the player table.
    area.st.combat.flights.get_mut(&guid).unwrap().target_xy.0 = UNIT_MONSTER as i32;
    assert_forced_end(&mut area, guid, 0);
}

#[test]
fn victim_death_ends_the_controller() {
    for (victim, death) in [(1, pmode::DEATH), (2, mode::DEAD)] {
        let (mut area, guid) = infect(0, victim);
        area.st.units[victim as usize].mode = death;
        assert_forced_end(&mut area, guid, 0);
    }
}

#[test]
fn departure_after_emission_prevents_contagion() {
    for (caster, target) in [(0, 2), (2, 0)] {
        let (mut area, guid) = infect(caster, 1);
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let child = guid + 1;
        assert_eq!(area.st.combat.flights[&child].target_xy.0, 30);
        if caster == 0 {
            area.remove_player(0);
        } else {
            area.with_ctx(|ctx| ctx.free_unit(caster));
        }
        let seed = area.st.units[caster as usize].seed.words();
        let game_seed = area.st.combat.game_seed.read();
        assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(child, Some(target))), Some(1));
        let states = &area.st.units[target as usize].states;
        assert!(states.by_state(AURA).is_none());
        assert!(!states.get(AURA));
        assert_eq!(area.st.combat.missile_counter, child);
        assert_eq!(area.st.combat.game_seed.read(), game_seed);
        assert_eq!(area.st.units[caster as usize].seed.words(), seed);
    }
}

#[test]
fn registered_dead_caster_still_spreads_through_a_live_victim() {
    let (mut area, guid) = infect(0, 1);
    area.st.units[0].mode = pmode::DEAD;
    let mut expected = area.st.units[0].seed.clone();
    expected.draw_below(7);
    expected.draw_below(7);
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert_eq!(area.st.units[0].seed, expected);
    let child = &area.st.combat.flights[&(guid + 1)];
    assert_eq!((child.missile, child.owner, child.target_xy.0), (516, 0, 30));
    assert_eq!(cell(child.fixed), area.st.units[1].pos);
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid + 1, Some(2))), Some(2));
    let states = &area.st.units[2].states;
    assert_eq!(states.lists[states.by_state(AURA).unwrap()].timeout, 30);
    let next = &area.st.combat.flights[&(guid + 2)];
    assert_eq!((next.missile, next.owner, next.remaining), (515, 2, 30));
    assert_eq!(next.target_xy, area.st.combat.flights[&guid].target_xy);
}
