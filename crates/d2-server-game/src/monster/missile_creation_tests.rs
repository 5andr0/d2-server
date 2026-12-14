use super::*;

fn field() -> (Area, Game) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[monster]);
    area.st.combat.rules = Some(CombatRules {
        missiles: vec![MissileRow { vel: 16, range: 20, size: 1, ..Default::default() }],
        ..Default::default()
    });
    area.st.combat.game_seed.set(Seed::from_initial(7));
    (area, game)
}

/// Exercise both stationary and moving launches before any successful creation.
fn rejected(area: &mut Area, owner: UnitId, origin: Option<(i32, i32)>) {
    let game_seed = area.st.combat.game_seed.read();
    let owner_seed = area.st.units.get(owner as usize).map(|u| u.seed.words());
    let counter = area.st.combat.missile_counter;
    let events = area.st.combat.events.len();
    for velocity in [Some(0), None] {
        let args = MissileArgs { velocity, ..skill_sor::missile_args(0, 0, 1, origin, (120, 100)) };
        let result = area.with_ctx(|ctx| ctx.creating_missile_with(owner, &args, |_, _| panic!("callback on failed launch")));
        assert_eq!(result, None);
        assert!(!area.st.combat.summon.defer_missile_umod);
        assert_eq!(area.st.combat.game_seed.read(), game_seed);
        assert_eq!(area.st.units.get(owner as usize).map(|u| u.seed.words()), owner_seed);
        assert_eq!(area.st.combat.missile_counter, counter);
        assert_eq!(area.st.combat.events.len(), events);
        assert!(area.st.combat.flights.is_empty());
        area.timers.dispatch_families(1, &[TimerFamily::Missile], |_, _| panic!("timer on failed launch")).unwrap();
    }
}

#[test]
fn spectral_hit_consumes_the_element_roll_even_when_unique_mods_are_disabled() {
    for (element, min, max, length) in [
        (0, cstat::FIREMINDAM, cstat::FIREMAXDAM, None),
        (3, cstat::COLDMINDAM, cstat::COLDMAXDAM, Some(cstat::COLDLENGTH)),
        (4, cstat::POISONMINDAM, cstat::POISONMAXDAM, Some(cstat::POISONLENGTH)),
    ] {
        for protected in [false, true] {
            let (mut area, _) = field();
            area.st.combat.summon.mon_type.insert(1, summon::montype::UNIQUE);
            area.st.combat.summon.umods.insert(1, vec![27]);
            let rules = area.st.combat.rules.as_mut().unwrap();
            rules.missiles[0].flags = if protected { 1 << 13 } else { 0 };
            rules.monskill.umod.constants = vec![100; 32];
            rules.monskill.umod.constants[31] = 150;
            let args = skill_sor::missile_args(0, 0, 1, None, (100, 100));
            let mut seed = Seed::from_words(0, 100 + element);
            let guid = area.with_ctx(|ctx| ctx.creating_missile_with(1, &args, |ctx, guid| {
                let flight = ctx.st.combat.flights.get_mut(&guid).unwrap();
                flight.seed = seed.clone();
                flight.stats.insert(min, 600);
                flight.stats.insert(max, 900);
                if let Some(id) = length {
                    flight.stats.insert(id, 12);
                }
            })).unwrap();
            let flight = &area.st.combat.flights[&guid];
            assert_eq!(seed.draw() % 5, element);
            assert_eq!(flight.seed, seed);
            assert_eq!((flight.stat(min), flight.stat(max)), if protected { (600, 900) } else { (100, 150) });
            if let Some(id) = length {
                assert_eq!(flight.stat(id), if protected { 12 } else { 52 });
            }
        }
    }
}

#[test]
fn readmission_does_not_restore_the_departed_owner() {
    let (mut area, mut game) = field();
    area.remove_player(0);
    rejected(&mut area, 0, None);
    game.clients[0].guid += 1;
    let replacement = area.add_player(&game, &archer_spec(), &[]);
    assert_ne!(replacement, 0);
    // Even a stale room link cannot register the old player again.
    area.st.units[0].room = Some(0);
    rejected(&mut area, 0, Some((100, 100)));
    let args = skill_sor::missile_args(0, 0, 1, None, (120, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(replacement, &args)).unwrap();
    assert_eq!(area.st.combat.flights[&guid].owner, replacement);
}

#[test]
fn missing_wrong_kind_and_freed_owners_cannot_launch() {
    let (mut area, _) = field();
    rejected(&mut area, u32::MAX, None);
    area.st.combat.summon.freed.insert(1);
    rejected(&mut area, 1, None);
    area.st.combat.summon.freed.remove(&1);
    area.st.units[1].kind = u32::from(skill_sor::UNIT_OBJECT);
    rejected(&mut area, 1, Some((102, 100)));
}

#[test]
fn registered_dead_units_and_traps_keep_their_own_launches() {
    let (mut area, _) = field();
    area.st.units[0].mode = pmode::DEAD;
    area.st.units[1].class_id = 411;
    area.with_ctx(|ctx| ctx.assign_minion_owner(1, Some(0), false, false));
    let mut game_seed = area.st.combat.game_seed.read();
    for (owner, dead_trap) in [(0, false), (1, false), (1, true)] {
        if dead_trap {
            area.st.units[1].mode = mode::DEAD;
        }
        let args = skill_sor::missile_args(0, 0, 1, None, (120, 100));
        let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
        let flight = &area.st.combat.flights[&guid];
        assert_eq!((flight.owner, cell(flight.fixed)), (owner, area.st.units[owner as usize].pos));
        assert_eq!(flight.seed, game_seed.fork());
        assert_eq!(area.st.combat.game_seed.read(), game_seed);
    }
}

#[test]
fn only_a_present_standalone_room_can_share_grid_zero() {
    let (mut area, _) = field();
    area.st.units[0].room = None;
    rejected(&mut area, 0, Some((100, 100)));
    area.st.units[0].room = Some(1);
    area.st.map_rooms = true;
    rejected(&mut area, 0, None);
    area.st.map_rooms = false;
    rejected(&mut area, 0, Some((170, 100)));
    let args = skill_sor::missile_args(0, 0, 1, None, (120, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    assert_eq!(area.st.combat.flights[&guid].room, Some(0));
}

#[test]
fn launch_origin_needs_the_owner_room_or_a_listed_neighbor() {
    let (mut area, _) = field();
    split_rooms(&mut area, 105);
    let at = (105, 100);
    rejected(&mut area, 0, Some(at));
    area.st.map.room_acts = vec![0, 0];
    area.st.map.adjacent = vec![vec![], vec![1, 0]];
    rejected(&mut area, 0, Some(at));
    area.st.map.adjacent[0] = vec![0];
    rejected(&mut area, 0, Some(at));
    area.st.units[0].pos = at;
    rejected(&mut area, 0, None);
    area.st.units[0].pos = (100, 100);

    // Room 2 overlaps both grids. Prefer the owner room, then adjacency order.
    area.st.map.add_room(RoomGrid::new(95, 90, 20, 20, false));
    area.st.map.room_acts.push(0);
    area.st.map.adjacent[0] = vec![2, 1, 0];
    for velocity in [Some(0), None] {
        for (origin, room) in [(None, 0), (Some(at), 2)] {
            // The aim need not lie on a reachable grid.
            let args = MissileArgs { velocity, ..skill_sor::missile_args(0, 0, 1, origin, (190, 100)) };
            let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
            let flight = &area.st.combat.flights[&guid];
            assert_eq!(flight.room, Some(room));
            assert_eq!(flight.velocity == 0, velocity == Some(0));
        }
    }
}
