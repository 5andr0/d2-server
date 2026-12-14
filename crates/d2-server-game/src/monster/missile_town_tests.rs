use super::*;
use crate::path::CollisionMap;
use crate::quest::a1q5::MISSILE_TOWER_CHEST_SPAWNER;

const POISON_JAVELIN: usize = 38;
const FIRE_WALL: usize = 69;
const BLESSED_HAMMER: usize = 92;
const DIABLO_LIGHTNING: usize = 172;

/// The player stands in the field. The monster stands across the town boundary,
/// well clear of shots travelling east along y = 100.
fn border() -> Area {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 114, y: 112, seed: (1, 2), room: 1, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 16, 40, false));
    map.add_room(RoomGrid::new(106, 90, 24, 40, true));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    let mut area = Area::with_map(monster_rules(1, [8; 3]), vec![], &game, &[archer_spec()], &[monster], Default::default(), map);
    area.st.combat.rules = Some(shared().rules.clone());
    area
}

fn launch(area: &mut Area, owner: UnitId, id: usize, x: i32) -> u32 {
    let args = skill_sor::missile_args(id as i32, 0, 1, Some((x, 100)), (120, 100));
    area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap()
}

fn step(area: &mut Area, frame: u32) {
    area.st.frame = frame;
    area.dispatch_timer_families(frame as i32, &[TimerFamily::Missile]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn player_retreat_stops_the_next_step_before_trails_even_with_town_permission() {
    let mut area = border();
    let rows = &shared().rules.missiles;
    assert_eq!(rows[POISON_JAVELIN].srv_do_func, 2);
    assert!(rows[POISON_JAVELIN].sub_missile[0] >= 0);
    assert_eq!(rows[DIABLO_LIGHTNING].flags & 0xC00, 0x400);
    let poison = launch(&mut area, 0, POISON_JAVELIN, 100);
    let lightning = launch(&mut area, 0, DIABLO_LIGHTNING, 100);
    step(&mut area, 1);
    assert!(area.st.combat.flights[&poison].moved);
    assert_eq!(cell(area.st.combat.flights[&lightning].fixed), (101, 100));

    area.relocate_player_to_room(0, 110, 100, Some(1));
    area.st.combat.events.clear();
    step(&mut area, 2);
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(area.st.combat.events, [lightning, poison].map(|guid| MissileEvent::Retire {
        frame: 2, guid, cell: (101, 100), why: Retire::Town,
    }));
    area.timers.dispatch_families(3, &[TimerFamily::Missile], |_, _| panic!("retired missile timer")).unwrap();
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_in_town_only_stops_src_town_missiles() {
    let mut area = border();
    let rows = &shared().rules.missiles;
    assert_eq!(rows[missile::ARROW].flags & 0xC00, 0);
    assert_eq!(rows[BLESSED_HAMMER].flags & 0xC00, 0x800);
    let arrow = launch(&mut area, 1, missile::ARROW, 103);
    let hammer = launch(&mut area, 1, BLESSED_HAMMER, 103);
    step(&mut area, 1);
    assert_eq!(cell(area.st.combat.flights[&arrow].fixed), (104, 100));
    assert!(!area.st.combat.flights.contains_key(&hammer));
    assert!(area.st.combat.events.contains(&MissileEvent::Retire {
        frame: 1, guid: hammer, cell: (103, 100), why: Retire::Town,
    }));

    // A freed owner's old coordinates no longer count as a town room.
    let detached = launch(&mut area, 1, BLESSED_HAMMER, 103);
    area.free_server_unit(1);
    step(&mut area, 2);
    assert_eq!(cell(area.st.combat.flights[&detached].fixed), (104, 100));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn crossing_finishes_before_the_next_timer_checks_projectile_permission() {
    let mut area = border();
    let arrow = launch(&mut area, 0, missile::ARROW, 105);
    let lightning = launch(&mut area, 0, DIABLO_LIGHTNING, 105);
    step(&mut area, 1);
    for guid in [arrow, lightning] {
        let flight = &area.st.combat.flights[&guid];
        assert_eq!((flight.room, cell(flight.fixed)), (Some(1), (106, 100)));
        assert!(area.st.combat.events.contains(&MissileEvent::Room { frame: 1, guid, room: 1 }));
    }
    area.st.combat.events.clear();
    step(&mut area, 2);
    assert_eq!(area.st.combat.events, [MissileEvent::Retire {
        frame: 2, guid: arrow, cell: (106, 100), why: Retire::Town,
    }]);
    assert!(!area.st.combat.flights.contains_key(&arrow));
    assert_eq!(cell(area.st.combat.flights[&lightning].fixed), (107, 100));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn town_check_precedes_stationary_chest_effect_and_expiry() {
    let mut area = border();
    let mut chest = |x, object| {
        let at = (x, 100);
        let args = MissileArgs { frames: Some(1), ..skill_sor::missile_args(MISSILE_TOWER_CHEST_SPAWNER, 0, 1, Some(at), at) };
        let guid = area.with_ctx(|ctx| ctx.creating_missile(1, &args)).unwrap();
        area.st.combat.set_missile_target_x(guid, object);
        guid
    };
    let outside = chest(104, 7);
    let inside = chest(108, 8);
    area.st.combat.extra.portal_rooms.extend([0, 1]);
    let mut effects = Vec::new();
    area.st.frame = 1;
    area.dispatch_timer_families_with(1, &[TimerFamily::Missile], &mut |_, room, effect| effects.push((room, effect)));
    assert_eq!(effects, [(0, missile_extra::TowerChestEffect::Sound(7))]);
    // Hit 33 releases the room on ordinary expiry. Town removal skips it.
    assert!(!area.st.combat.extra.portal_rooms.contains(&0));
    assert!(area.st.combat.extra.portal_rooms.contains(&1));
    for (guid, x, why) in [(inside, 108, Retire::Town), (outside, 104, Retire::Expired)] {
        assert!(area.st.combat.events.contains(&MissileEvent::Retire { frame: 1, guid, cell: (x, 100), why }));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn retreat_clears_fire_wall_collision_and_preserves_a_marker_under_an_arrow() {
    let mut area = border();
    assert!(shared().rules.missiles[FIRE_WALL].collision);
    assert!(!shared().rules.missiles[missile::ARROW].collision);
    launch(&mut area, 0, FIRE_WALL, 104);
    launch(&mut area, 0, missile::ARROW, 100);
    step(&mut area, 1);
    assert_ne!(area.st.map.cell_at(104, 100).unwrap() & COLLIDE_MISSILE, 0);
    // An overlapping marker belongs to another effect.
    *area.st.map.cell_at_mut(101, 100).unwrap() |= COLLIDE_MISSILE;
    area.relocate_player_to_room(0, 110, 100, Some(1));
    step(&mut area, 2);
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(area.st.map.cell_at(104, 100).unwrap() & COLLIDE_MISSILE, 0);
    assert_ne!(area.st.map.cell_at(101, 100).unwrap() & COLLIDE_MISSILE, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn resident_acts_keep_owner_and_flight_rooms_independent() {
    let mut area = border();
    // The second act is open field over the first act's town and missile barrier.
    *area.st.map.cell_at_mut(111, 100).unwrap() |= 4;
    let mut field = CollisionMap::default();
    field.add_room(RoomGrid::new(90, 90, 40, 40, false));
    let room = area.st.map.append_act(1, field);
    area.warp_player_to_act(0, 110, 100, room as u32);
    let arrow = launch(&mut area, 0, missile::ARROW, 110);
    assert_eq!(area.st.combat.flights[&arrow].room, Some(room));
    area.warp_player_to_act(0, 100, 100, 0);
    step(&mut area, 1);
    assert_eq!(cell(area.st.combat.flights[&arrow].fixed), (111, 100));
    assert_eq!(area.st.map.active_act, None);

    area.relocate_player_to_room(0, 110, 100, Some(1));
    step(&mut area, 2);
    assert!(area.st.combat.events.contains(&MissileEvent::Retire {
        frame: 2, guid: arrow, cell: (111, 100), why: Retire::Town,
    }));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn room_cleanup_frees_only_resident_paths_without_an_impact() {
    let mut area = border();
    let mut field = CollisionMap::default();
    field.add_room(RoomGrid::new(90, 90, 40, 40, false));
    let room = area.st.map.append_act(1, field);
    let control = launch(&mut area, 0, missile::ARROW, 100);
    let crossing = launch(&mut area, 0, missile::ARROW, 105);
    area.warp_player_to_act(0, 96, 100, room as u32);
    let arrow = launch(&mut area, 0, missile::ARROW, 100);
    let wall = launch(&mut area, 0, FIRE_WALL, 104);
    let chest = launch(&mut area, 0, MISSILE_TOWER_CHEST_SPAWNER as usize, 112);
    area.warp_player_to_act(0, 96, 100, 0);
    step(&mut area, 1);
    assert_eq!(area.st.combat.flights[&crossing].room, Some(1));
    assert_ne!(area.st.map.cell(Some(room), 104, 100).unwrap() & COLLIDE_MISSILE, 0);
    // Neither the arrow's cell nor the same coordinates in the first act belong to the wall.
    area.st.map.add_width(Some(room), 101, 100, 1, COLLIDE_MISSILE);
    area.st.map.add_width(Some(0), 104, 100, 1, COLLIDE_MISSILE);
    area.st.combat.events.clear();
    area.st.combat.direct.clear();
    area.st.combat.extra.portal_rooms.insert(room);
    area.free_room_missiles(room, 1);
    for guid in [arrow, wall, chest] {
        assert!(!area.st.combat.flights.contains_key(&guid));
        assert!(area.st.combat.events.iter().any(|e| matches!(e,
            MissileEvent::Retire { guid: id, why: Retire::RoomRetired, .. } if *id == guid
        )));
    }
    assert_eq!(area.st.map.cell(Some(room), 104, 100).unwrap() & COLLIDE_MISSILE, 0);
    assert_ne!(area.st.map.cell(Some(room), 101, 100).unwrap() & COLLIDE_MISSILE, 0);
    assert_ne!(area.st.map.cell(Some(0), 104, 100).unwrap() & COLLIDE_MISSILE, 0);
    // Freeing the path without an impact doesn't run hit 33.
    assert!(area.st.combat.extra.portal_rooms.contains(&room));
    assert!(area.st.combat.direct.is_empty());
    assert!(area.st.combat.flights.contains_key(&control));
    area.free_room_missiles(0, 1);
    assert!(!area.st.combat.flights.contains_key(&control));
    assert!(area.st.combat.flights.contains_key(&crossing));
    let mut timers = Vec::new();
    area.timers.dispatch_families(2, &[TimerFamily::Missile], |_, timer| timers.push(timer.unit)).unwrap();
    assert_eq!(timers, [crossing]);
}
