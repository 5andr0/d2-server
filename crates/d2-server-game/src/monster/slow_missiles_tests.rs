use super::*;
use crate::monster::tables::flag;

#[test]
fn slow_missiles_requires_the_active_state_and_its_own_base_stat() {
    let rules = StateRules { flags: vec![0; 88], ..Default::default() };
    let row = MissileRow { flags: 8, vel: 24, max_vel: 24, ..Default::default() };
    let speed = |states: &UnitStates| missile_velocity(&row, 1, None, states);
    let mut states = UnitStates::default();
    let mut other = StatList::new(0, 0, UNIT_PLAYER, 1);
    other.set_stat(161, 50, 0);
    states.attach(other);
    states.set(&rules, 87, true);
    assert_eq!(speed(&states), (4608, 6144), "state bit without its list");

    states.set(&rules, 87, false);
    let mut slow = StatList::new(0, 0, UNIT_PLAYER, 1);
    slow.state = 87;
    slow.set_stat(161, 33, 0);
    slow.set_stat(161, 80, 1);
    states.attach(slow);
    assert_eq!(speed(&states), (4608, 6144), "list without its state bit");
    states.set(&rules, 87, true);
    assert_eq!(speed(&states), (1520, 6144));
    states.lists.last_mut().unwrap().set_stat(161, 0, 0);
    assert_eq!(speed(&states), (0, 6144), "missing layer zero on an attached list");
}

fn cast_slow_missiles(level: i32) -> Area {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = pal_tests::installed_states().clone();
    area.st.rules.class.flags2 |= 1 << flag::IS_ATT;
    area.st.frame = 10;
    let skill = &shared().rules.skills[17];
    assert_eq!((skill.srvdofunc, skill.auratargetstate, skill.aurastat0), (6, 87, 161));
    assert!(area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, 17, level, skill.srvdofunc)));
    assert!(area.st.units[1].state(87));
    area
}

fn launch(area: &mut Area, owner: UnitId, id: usize, velocity: Option<i32>) -> u32 {
    let args = MissileArgs { velocity, ..skill_sor::missile_args(id as i32, 0, 2, None, (110, 100)) };
    area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn slow_missiles_scales_flagged_rows_and_overrides_before_launch_scaling() {
    let mut area = cast_slow_missiles(1);
    let rows = &shared().rules.missiles;
    let (spike, nova) = (8, 90);
    assert_eq!((rows[spike].flags & 8, rows[spike].vel, rows[spike].vel_lev), (8, 13, 7));
    assert_eq!((rows[nova].flags & 8, rows[nova].vel), (0, 24));
    // Level 2 spike: 14 << 8 becomes 1182 at 33%, then 886 at 75%. Reversing gives 887.
    for (owner, id, velocity, expected) in [
        (1, spike, None, 886),
        (1, spike, Some(12 << 8), 759),
        (1, spike, Some(19 << 7), 601),
        (1, spike, Some(0), 0),
        (1, nova, None, 4608),
        (1, nova, Some(12 << 8), 2304),
        (0, spike, None, 2688),
    ] {
        let guid = launch(&mut area, owner, id, velocity);
        assert_eq!(area.st.combat.flights[&guid].velocity, expected, "{owner} {id} {velocity:?}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn slow_missiles_expiry_restores_only_new_launches() {
    for (level, expiry) in [(1, 310), (2, 460)] {
        let mut area = cast_slow_missiles(level);
        let states = &area.st.units[1].states;
        let list = &states.lists[states.by_state(87).unwrap()];
        assert_eq!((list.skill, list.skill_level, list.base(161), list.timeout), (17, level, 33, expiry));
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &1, EVENT_REMOVE_STATE), expiry);
        area.st.frame = (expiry - 1) as u32;
        area.dispatch_timer_families(expiry - 1, &[TimerFamily::Monster]);
        let slowed = launch(&mut area, 1, missile::ARROW, None);
        assert_eq!(area.st.combat.flights[&slowed].velocity, 1520);
        area.st.frame = expiry as u32;
        area.dispatch_timer_families(expiry, &[TimerFamily::Monster]);
        assert!(!area.st.units[1].state(87));
        assert!(area.st.units[1].states.by_state(87).is_none());
        let normal = launch(&mut area, 1, missile::ARROW, None);
        assert_eq!(area.st.combat.flights[&normal].velocity, 4608);
        area.with_ctx(|ctx| ctx.missile_step(slowed));
        let (x, y) = center((102, 100));
        assert_eq!(area.st.combat.flights[&slowed].fixed, (x + 1520 * 16, y));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn inner_sight_and_slow_missiles_respect_aura_filter_noaura_and_town() {
    use crate::path::CollisionMap;

    for (skill_id, state) in [(8, 17u32), (17, 87u32)] {
        let mut client = placed_archer();
        client.room = Some(0);
        let game = Game { clients: vec![client], ..Default::default() };

        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(90, 90, 16, 20, false));
        map.add_room(RoomGrid::new(106, 90, 14, 20, true));
        map.room_acts = vec![0, 0];
        map.adjacent = vec![vec![0, 1], vec![1, 0]];

        let mut normal_rules = monster_rules(1, [100; 3]);
        normal_rules.class.id = 5;
        normal_rules.states = pal_tests::installed_states().clone();
        let mut noaura_rules = normal_rules.clone();
        noaura_rules.class.id = 6;
        // MonStats bit 27 marks monsters that ignore aura effects.
        noaura_rules.class.flags[3] |= 1 << 3;

        let spawns = [
            SpawnSpec { guid: ZOMBIE_GUID, x: 100, y: 102, room: 0, class: Some(5), creation_level: None, seed: (1, 2) },
            SpawnSpec { guid: ZOMBIE_GUID + 1, x: 100, y: 98, room: 0, class: Some(6), creation_level: None, seed: (1, 3) },
            SpawnSpec { guid: ZOMBIE_GUID + 2, x: 98, y: 100, room: 0, class: Some(5), creation_level: None, seed: (1, 4) },
            SpawnSpec { guid: ZOMBIE_GUID + 3, x: 107, y: 100, room: 1, class: Some(5), creation_level: None, seed: (1, 5) },
        ];
        let mut area = Area::with_map(normal_rules.clone(), vec![normal_rules, noaura_rules], &game, &[archer_spec()], &spawns, Default::default(), map);
        area.st.map_rooms = true;
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.frame = 10;

        let (normal, noaura, unattackable, in_town) = (1, 2, 3, 4);
        area.with_ctx(|ctx| {
            crate::monster::live::ai_view::set_unit_flag(ctx, unattackable, skill_nec::UNITFLAG_CANBEATTACKED, false);
            let func = ctx.skill_row(skill_id).srvdofunc;
            assert!(ctx.dispatch_srvdofunc(0, skill_id, 1, func));
        });

        assert!(area.st.units[normal as usize].state(state), "skill {skill_id}: eligible monster receives state {state}");
        assert!(!area.st.units[noaura as usize].state(state), "skill {skill_id}: noaura monster skipped");
        assert!(!area.st.units[unattackable as usize].state(state), "skill {skill_id}: unattackable monster skipped");
        assert!(!area.st.units[in_town as usize].state(state), "skill {skill_id}: in-town monster skipped");
    }
}
