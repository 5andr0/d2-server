//! Isolate impact draws from the game seed spent on successful child launches.

use super::*;

const IMPACT: (i32, i32) = (100, 100);
const AIM: (i32, i32) = (116, 103);

fn launch(id: i32, owner: UnitId) -> (Area, u32) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.game_seed.set(Seed::from_initial(7));
    let skill = if id == 411 { 288 } else { 284 };
    let args = skill_sor::missile_args(id, skill, 1, Some(IMPACT), AIM);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    (area, guid)
}

fn check_hit(area: &mut Area, guid: u32, seed: Seed, aims: &[(i32, i32)]) {
    let mut game = area.st.combat.game_seed.read();
    assert_eq!(area.with_ctx(|ctx| ctx.missile_hit_function(guid, None)), Some(1));
    let combat = &area.st.combat;
    let parent = &combat.flights[&guid];
    assert_eq!(parent.seed, seed);
    assert_eq!(combat.missile_counter, guid + aims.len() as u32);
    for (i, &aim) in aims.iter().enumerate() {
        let child = &combat.flights[&(guid + 1 + i as u32)];
        assert_eq!(child.missile, if parent.missile == 411 { 412 } else { 547 });
        assert_eq!((child.owner, child.skill, child.level), (parent.owner, parent.skill, parent.level));
        assert_eq!((cell(child.fixed), child.sp1), (IMPACT, aim));
        assert_eq!(child.seed, game.fork());
    }
    assert_eq!(combat.game_seed.read(), game);
}

fn unchanged(area: &mut Area, guid: u32) {
    let seed = area.st.combat.flights[&guid].seed.clone();
    check_hit(area, guid, seed, &[]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departed_players_and_freed_monsters_leave_the_controller_seed_intact() {
    for id in [411, 654] {
        let (mut area, guid) = launch(id, 0);
        area.remove_player(0);
        unchanged(&mut area, guid);

        let (mut area, guid) = launch(id, 1);
        area.st.combat.summon.freed.insert(1);
        unchanged(&mut area, guid);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missing_children_and_missing_scatter_calc_return_before_reseeding() {
    for id in [411, 654] {
        let (mut area, guid) = launch(id, 1);
        area.st.combat.rules.as_mut().unwrap().missiles[id as usize].hit_sub_missile[0] = -1;
        unchanged(&mut area, guid);
    }
    let (mut area, guid) = launch(411, 1);
    area.st.combat.flights.get_mut(&guid).unwrap().skill = -1;
    unchanged(&mut area, guid);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn registered_dead_owners_keep_their_children_and_failed_launches_keep_the_draws() {
    // At level one Catapult Spike Ball uses the skill's twenty attempts, all far from impact.
    let mut scatter = Seed::from_initial(AIM.0 as u32);
    let spikes: Vec<_> = (0..20)
        .map(|_| (AIM.0 - 5 + scatter.draw_below(10) as i32, AIM.1 - 5 + scatter.draw_below(10) as i32))
        .collect();
    let mut offset = Seed::from_initial(IMPACT.0 as u32);
    let lightning = (IMPACT.0 - 10 + offset.draw_below(21) as i32, IMPACT.1 - 10 + offset.draw_below(21) as i32);
    for (id, seed, aims) in [(411, scatter, spikes), (654, offset, vec![lightning])] {
        let (mut area, guid) = launch(id, 1);
        area.st.units[1].mode = mode::DEAD;
        check_hit(&mut area, guid, seed.clone(), &aims);

        let (mut area, guid) = launch(id, 0);
        area.st.units[0].sync_player_room(None);
        check_hit(&mut area, guid, seed, &[]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn narrow_scatter_reseeds_without_drawing_and_attempts_one_child() {
    let (mut area, guid) = launch(411, 1);
    area.st.combat.rules.as_mut().unwrap().missiles[411].hit_par1 = 7;
    check_hit(&mut area, guid, Seed::from_initial(AIM.0 as u32), &[AIM]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn taunt_selection_precedes_the_missing_owner_check() {
    let (mut area, guid) = launch(546, 1);
    let row = &shared().rules.missiles[546];
    let mut seed = Seed::from_initial(IMPACT.0 as u32);
    assert_eq!(row.sub_missile[seed.draw_below(2) as usize], 654);
    let flight = area.st.combat.flights.get_mut(&guid).unwrap();
    flight.remaining = flight.total - 27;
    area.st.combat.summon.freed.insert(1);
    let game = area.st.combat.game_seed.read();
    area.with_ctx(|ctx| ctx.missile_do_before(guid, row));
    assert_eq!(area.st.combat.flights[&guid].seed, seed);
    assert_eq!(area.st.combat.missile_counter, guid);
    assert_eq!(area.st.combat.game_seed.read(), game);
}
