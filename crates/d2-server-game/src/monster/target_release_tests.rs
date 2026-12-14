//! Target-dependent effects pay deferred costs only on a successful release.

use super::*;
use super::skill_bar::BarbEvent;
use super::skill_pal::PalEvent;

const MANA: i32 = 500 << 8;
const TAUNT: i32 = 137;
const HEAVENS: i32 = 121;

fn start_cast(skill: i32, zombie_x: i32, unit_command: bool) -> Area {
    let mut caster = placed_archer();
    caster.class = if skill == TAUNT { 4 } else { 3 };
    let class = i32::from(caster.class);
    let vitals = caster.unit.as_mut().unwrap();
    vitals.mana = MANA;
    vitals.max_mana = MANA;
    let game = Game { clients: vec![caster], ..Default::default() };
    let zombie = SpawnSpec {
        guid: ZOMBIE_GUID, x: zombie_x, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None,
    };
    let mut rules = monster_rules(1, [500; 3]);
    rules.states = pal_tests::installed_states().clone();
    pal_tests::apply_installed_zombie_flags(&mut rules.class);
    let mut area = Area::new(rules, &game, &[archer_spec()], &[zombie]);
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.level_id = 2;
    area.st.combat.arms.insert(0, ctables::arms(&shared().anim, class, None, None));
    area.st.combat.set_player_skill(0, skill, 1);
    area.select_skill(0, skill, false);
    if unit_command {
        area.player_right_attack(&game, 0, UNIT_MONSTER, ZOMBIE_GUID);
    } else {
        area.player_right_skill_at(&game, 0, 100, 106);
    }
    assert_eq!(area.st.combat.current_skill.get(&0), Some(&skill));
    assert_eq!(area.st.units[0].target, unit_command.then_some(1));
    assert_eq!(area.st.units[0].stat(cstat::MANA), MANA);
    assert!(!area.st.units[0].state(STATE_SKILLDELAY));
    area
}

fn release_marker(mut area: Area) -> Area {
    // Dispatch only the player's marker so the zombie cannot walk into range.
    let marker = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
    assert!(marker > area.st.frame as i32);
    area.st.frame = marker as u32;
    area.dispatch_timer_families(marker, &[TimerFamily::Player]);
    area
}

fn release(skill: i32, zombie_x: i32, unit_command: bool) -> Area {
    release_marker(start_cast(skill, zombie_x, unit_command))
}

fn check_cost(area: &Area, skill: i32, success: bool) {
    let row = &shared().rules.skills[skill as usize];
    assert!(row.srvmissile[0] < 0);
    let cost = skills::mana_cost(row, 1).max(i32::from(row.minmana) << 8);
    assert!(cost > 0);
    let player = &area.st.units[0];
    assert_eq!(
        (player.stat(cstat::MANA), player.state(STATE_SKILLDELAY)),
        (if success { MANA - cost } else { MANA }, success && skill == HEAVENS),
    );
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn taunt_outside_search_radius_skips_release_cost() {
    let area = release(TAUNT, 126, false);
    assert!(area.st.combat.barb.log.iter().any(|e| matches!(e,
        BarbEvent::Skill { unit: 0, skill: TAUNT, func: 71, ok: false, .. }
    )));
    assert_ne!(area.st.units[1].target, Some(0));
    check_cost(&area, TAUNT, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn taunt_finds_nearby_zombie_and_pays_once() {
    let area = release(TAUNT, 104, false);
    assert!(area.st.combat.barb.log.iter().any(|e| matches!(e,
        BarbEvent::Taunt { victim: 1, caster: 0, .. }
    )));
    assert_eq!(area.st.units[1].target, Some(0));
    check_cost(&area, TAUNT, true);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn heavens_point_without_target_skips_release_cost_and_delay() {
    // A nearby monster cannot substitute for a selected unit.
    let area = release(HEAVENS, 104, false);
    assert!(area.st.combat.pal.log.iter().any(|e| matches!(e,
        PalEvent::Skill { unit: 0, skill: HEAVENS, func: 80, ok: false, .. }
    )));
    assert!(area.st.combat.flights.is_empty());
    check_cost(&area, HEAVENS, false);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn heavens_unit_target_launches_pays_once_and_starts_delay() {
    let area = release(HEAVENS, 104, true);
    assert_eq!(area.st.combat.flights.len(), 1);
    let flight = &area.st.combat.flights[&area.st.combat.missile_counter];
    assert_eq!((flight.missile, flight.target_xy), (233, (UNIT_MONSTER as i32, ZOMBIE_GUID as i32)));
    assert_eq!(cell(flight.fixed), area.st.units[1].pos);
    assert_eq!(area.st.combat.overlays[&1] as i32, shared().rules.skills[HEAVENS as usize].srvoverlay);
    check_cost(&area, HEAVENS, true);
    let states = &area.st.units[0].states;
    assert_eq!(states.lists[states.by_state(STATE_SKILLDELAY).unwrap()].timeout, area.st.frame as i32 + 25);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn heavens_rejects_removed_or_replaced_target_at_release() {
    for replaced in [false, true] {
        let mut area = start_cast(HEAVENS, 104, true);
        assert_eq!(area.st.actor_by_guid(UNIT_MONSTER, ZOMBIE_GUID).unwrap().id, 1);
        area.st.combat.summon.freed.insert(1);
        if replaced {
            let replacement = SpawnSpec {
                guid: ZOMBIE_GUID, x: 106, y: 100, seed: (3, 4), room: 1, class: None, creation_level: None,
            };
            area.add_spawns(&Game::default(), &[replacement], 1);
        }
        assert_eq!(area.st.actor_by_guid(UNIT_MONSTER, ZOMBIE_GUID).map(|u| u.id), replaced.then_some(2));
        assert_eq!(area.st.units[1].guid, ZOMBIE_GUID);
        assert_eq!(area.st.units[0].target, Some(1));

        let area = release_marker(area);
        assert_eq!(area.st.units[0].target, None);
        assert!(area.st.combat.pal.log.iter().any(|e| matches!(e,
            PalEvent::Skill { unit: 0, skill: HEAVENS, func: 80, ok: false, .. }
        )));
        assert!(area.st.combat.flights.is_empty());
        assert!(area.st.combat.overlays.is_empty());
        check_cost(&area, HEAVENS, false);
    }
}
