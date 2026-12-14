//! Keep the wandering path still while inspecting pulses independently of contact.

use super::*;
use crate::path::CollisionMap;

const TORNADO: usize = 478;
const SKILL: i32 = 245;
const AT: (i32, i32) = (110, 100);

fn launch() -> (Area, u32) {
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    let vitals = observer.unit.as_mut().unwrap();
    vitals.position = (110, 99);
    vitals.hitpoints = 200 << 8;
    vitals.max_life = vitals.hitpoints;
    let game = Game { clients: vec![placed_archer(), observer], ..Default::default() };
    // The first coordinate match is in another act. Only rooms 1 and 2 share the pulse.
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 50, 20, false));
    map.add_room(RoomGrid::new(90, 90, 21, 20, false));
    map.add_room(RoomGrid::new(111, 90, 29, 20, false));
    map.room_acts = vec![0, 1, 1];
    map.adjacent = vec![vec![0], vec![2, 1], vec![1, 2]];
    let zombies = [(1, 110), (2, 111), (0, 110)].into_iter().enumerate().map(|(i, (room, x))| SpawnSpec {
        guid: ZOMBIE_GUID + i as u32, x, y: 100, room, class: None, creation_level: None, seed: (1, 2),
    }).collect::<Vec<_>>();
    let mut rules = monster_rules(1, [500; 3]);
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec(), observer_spec()], &zombies, Default::default(), map);
    area.st.map_rooms = true;
    let rules = &shared().rules;
    assert_eq!(rules.missiles[TORNADO].srv_do_func, 27);
    assert_eq!(rules.skills[SKILL as usize].aurafilter, 0xA583);
    area.st.combat.rules = Some(rules.clone());
    sync_in(&mut area.st, &game);
    let args = skill_sor::missile_args(TORNADO as i32, SKILL, 1, Some(AT), (125, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile_with(0, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, 0))).unwrap();
    assert_eq!(area.st.combat.flights[&guid].room, Some(1));
    (area, guid)
}

fn pulse(area: &mut Area, guid: u32, elapsed: i32) {
    let flight = area.st.combat.flights.get_mut(&guid).unwrap();
    flight.remaining = flight.total - elapsed;
    area.with_ctx(|ctx| ctx.missile_do_before(guid, &shared().rules.missiles[TORNADO]));
}

fn hits(area: &Area) -> Vec<(UnitId, i32)> {
    area.st.events.iter().filter_map(|e| match *e {
        Event::Hit { attacker: 0, victim, damage, .. } => Some((victim, damage)),
        _ => None,
    }).collect()
}

fn roll(flight: &Flight, seed: &mut Seed) -> i32 {
    let (min, max) = (flight.stat(cstat::MINDAMAGE), flight.stat(cstat::MAXDAMAGE));
    assert!(max > min && min > 0);
    min + seed.draw_below(max - min) as i32
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn linked_room_and_missile_cell_control_pulses_after_the_owner_changes_act() {
    let (mut area, guid) = launch();
    area.st.units[0].sync_player_room(Some(0));
    let flight = area.st.combat.flights[&guid].clone();
    let mut seed = flight.seed.clone();
    let mut due = Vec::new();
    let mut expected = Vec::new();
    for elapsed in 0..flight.total {
        pulse(&mut area, guid, elapsed);
        if area.st.combat.flights[&guid].seed != seed {
            due.push(elapsed);
            let damage = roll(&flight, &mut seed);
            expected.extend([(3, damage), (2, damage)]);
        }
        assert_eq!(area.st.combat.flights[&guid].seed, seed, "elapsed {elapsed}");
        assert_eq!(hits(&area), expected, "elapsed {elapsed}");
    }
    assert_eq!(due, [0, 15, 30, 45, 60]);
    assert_eq!(area.st.units[4].last_attacker, None);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn registered_dead_owner_keeps_damage_but_missing_room_or_departure_only_spends_the_roll() {
    let (mut area, guid) = launch();
    let flight = area.st.combat.flights[&guid].clone();
    let mut seed = flight.seed.clone();
    area.st.units[0].mode = pmode::DEAD;
    area.st.units[0].sync_player_room(None);
    pulse(&mut area, guid, 0);
    let damage = roll(&flight, &mut seed);
    assert_eq!(hits(&area), [(3, damage), (2, damage)]);
    area.st.events.clear();
    area.st.combat.flights.get_mut(&guid).unwrap().room = None;
    pulse(&mut area, guid, 15);
    roll(&flight, &mut seed);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
    assert!(hits(&area).is_empty());
    area.st.combat.flights.get_mut(&guid).unwrap().room = flight.room;
    area.remove_player(0);
    pulse(&mut area, guid, 30);
    roll(&flight, &mut seed);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
    assert!(hits(&area).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missile_walk_excludes_no_actor_and_rechecks_registration_between_callbacks() {
    let (mut area, guid) = launch();
    let source = aura::AreaSource::Missile(guid);
    area.with_ctx(|ctx| {
        let count = ctx.apply_area_effect_from(source, 12, 1, false, |_, _| true);
        assert_eq!(count, 2, "the owner is a candidate until hostility is checked");
        let count = ctx.apply_area_effect_from(source, 12, 0xA583, false, |ctx, target| {
            assert_eq!(target, 3);
            ctx.um(0).client = None;
            true
        });
        assert_eq!(count, 1);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_filter_and_live_target_gates_apply_before_damage() {
    let (mut area, guid) = launch();
    area.with_ctx(|ctx| {
        use crate::monster::live::ai_view::set_unit_flag;
        set_unit_flag(ctx, 2, skill_nec::UNITFLAG_CANBEATTACKED, false);
        set_unit_flag(ctx, 3, skill_nec::UNITFLAG_ISVALIDTARGET, false);
    });
    pulse(&mut area, guid, 0);
    assert!(hits(&area).is_empty());

    let (mut area, guid) = launch();
    area.st.map.rooms[2].town = true;
    area.st.units[2].mode = mode::DEATH;
    pulse(&mut area, guid, 0);
    assert!(hits(&area).is_empty());
    area.st.map.rooms[2].town = false;
    area.with_ctx(|ctx| ctx.assign_minion_owner(3, Some(0), false, false));
    pulse(&mut area, guid, 15);
    assert!(hits(&area).is_empty());

    let (mut area, guid) = launch();
    let skills = &mut area.st.combat.rules.as_mut().unwrap().skills;
    std::sync::Arc::make_mut(skills)[SKILL as usize].aurafilter &= !2;
    pulse(&mut area, guid, 0);
    assert!(hits(&area).is_empty(), "the flight skill supplies the filter");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn avoidance_changes_only_one_damage_copy_and_the_pulse_needs_no_line_of_sight() {
    let (mut area, guid) = launch();
    area.st.map.add_width(Some(1), 105, 100, 1, 4);
    area.st.units[3].set(hit::stat::PASSIVE_AVOID, 100);
    let flight = area.st.combat.flights[&guid].clone();
    let mut seed = flight.seed.clone();
    pulse(&mut area, guid, 0);
    assert_eq!(hits(&area), [(3, 0), (2, roll(&flight, &mut seed))]);
    area.st.units[3].pos = (130, 100);
    pulse(&mut area, guid, 15);
    assert_eq!(hits(&area)[2..], [(2, roll(&flight, &mut seed))]);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hostile_player_scaling_leaves_the_monster_roll_and_kill_credit_with_the_owner() {
    let (mut area, guid) = launch();
    area.st.combat.player_lists.get_mut(&0).unwrap().push(ListEntry {
        guid: OBSERVER_GUID, is_partied: 0, relationship_flags: crate::egress::frame::relation::HOSTILE,
    });
    area.st.units[2].set(stat::HITPOINTS, 256);
    let xp = area.st.units[2].stat(stat::EXPERIENCE);
    assert!(xp > 0);
    let flight = &area.st.combat.flights[&guid];
    let damage = roll(flight, &mut flight.seed.clone());
    pulse(&mut area, guid, 0);
    assert_eq!(hits(&area), [(3, damage), (2, damage), (1, damage * 17 / 100)]);
    assert_eq!(area.st.units[1].last_attacker, Some(0));
    assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), xp);
    assert_eq!(area.st.units[1].stat(stat::EXPERIENCE), 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn contact_has_its_own_roll_and_repeat_protection_independent_of_pulses() {
    let (mut area, guid) = launch();
    let flight = area.st.combat.flights[&guid].clone();
    let mut seed = flight.seed.clone();
    pulse(&mut area, guid, 0);
    let first = roll(&flight, &mut seed);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
    assert_eq!(area.st.combat.flights[&guid].last_contact, Some(0));
    assert!(!area.st.units[2].state(STATE_JUSTHIT));

    assert_eq!(shared().rules.missiles[TORNADO].knockback, 1);
    assert!(!area.st.units[2].state(STATE_UNINTERRUPTABLE));
    assert!(area.with_ctx(|ctx| ctx.hits(guid, Some(2), false)).1);
    let contact = roll(&flight, &mut seed);
    // Contact spends a missile roll on knockback even when the chance fails.
    seed.draw_below(100);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
    assert_eq!(area.st.combat.flights[&guid].last_contact, Some(2));
    assert!(area.st.units[2].state(STATE_JUSTHIT));
    assert!(!area.with_ctx(|ctx| ctx.hits(guid, Some(2), false)).1);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);

    pulse(&mut area, guid, 15);
    let next = roll(&flight, &mut seed);
    assert_eq!(hits(&area), [(3, first), (2, first), (2, contact), (3, next), (2, next)]);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn uninterruptable_contact_rolls_damage_without_a_knockback_draw() {
    let (mut area, guid) = launch();
    area.with_ctx(|ctx| ctx.set_state(2, STATE_UNINTERRUPTABLE, true));
    let flight = &area.st.combat.flights[&guid];
    let mut seed = flight.seed.clone();
    let contact = roll(flight, &mut seed);
    assert!(area.with_ctx(|ctx| ctx.hits(guid, Some(2), false)).1);
    assert_eq!(hits(&area), [(2, contact)]);
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
}
