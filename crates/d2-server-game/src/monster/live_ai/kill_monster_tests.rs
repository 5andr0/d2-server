use super::*;
use crate::monster::ai::UNIT_PLAYER;
use crate::monster::anim::EVENT_END_ANIM;
use crate::monster::live::combat::summon::PetList;
use crate::monster::live::{EVENT_AI_THINK, EVENT_STAT_REGEN};
use crate::unit_timers::TimerFamily;

const PLAYER: UnitId = 0;
const ACTOR: UnitId = 1;

fn encounter(ai: i16) -> Area {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.ai.ai = ai;
    let game = Game { clients: vec![client(0, (106, 100))], frame: 30, ..Game::default() };
    let actor = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let other = SpawnSpec { guid: 33, x: 110, ..actor };
    let mut area = Area::new(rules, &game, &[player_spec(0)], &[actor, other]);
    area.with_ctx(|ctx| {
        ctx.set_event_kind(ACTOR, EVENT_AI_THINK, 35, 0, 0);
        ctx.set_event_kind(ACTOR, EVENT_STAT_REGEN, 36, 0, 0);
    });
    area
}

fn deadlines(area: &Area, kind: u8) -> Vec<i32> {
    area.timers
        .pending_delayed(TimerFamily::Monster)
        .filter_map(|(frame, timer)| (timer.unit == ACTOR && timer.kind == kind).then_some(frame))
        .collect()
}

#[test]
fn fallen_flees_a_neighboring_kill_only_during_death() {
    for dying in [true, false] {
        let mut area = encounter(AI_FALLEN);
        let room = LiveRoom {
            rect: [80, 80, 28, 50], near: vec![ROOM, 2], seed: Seed::initial_default(),
            town: false, los_draw: false, level: 2, populated: true,
        };
        let rooms = [(ROOM, room.clone()), (2, LiveRoom { rect: [108, 80, 22, 50], ..room })];
        area.set_rooms(rooms.clone());
        area.st.units[2].room = Some(2);
        area.with_ctx(|ctx| ctx.kill_monster(2, PLAYER));
        assert_eq!(area.st.units[2].mode, mode::DEATH);
        if !dying {
            area.with_ctx(|ctx| ctx.handle_special_end_death(2));
        }

        // Refresh the act between the kill and the next decision.
        area.replace_rooms_in_range(ROOM, 3, rooms);
        assert_eq!(area.st.ai.room_last_dead(ROOM), [0; 4]);
        assert_eq!(area.st.ai.room_last_dead(2), [33, 0, 0, 0]);
        let mut seed = area.st.units[1].seed.clone();
        think(&mut area, ACTOR);
        let actor = &area.st.units[1];
        assert_eq!(actor.mode, mode::WALK);
        if dying {
            assert_eq!(actor.target, None);
            assert_eq!(actor.path.dynamic.as_ref().unwrap().target, [88, 100]);
            assert_eq!(actor.path.velocity, 50);
            assert_eq!(actor.ai.as_ref().unwrap().ai.arg0, 1);
            seed.draw();
            assert_eq!(actor.seed, seed);
        } else {
            assert_eq!(actor.target, Some(PLAYER));
            assert_eq!(actor.ai.as_ref().unwrap().ai.arg0, 0);
        }
    }
}

#[test]
fn room_deaths_wrap_independently_and_expire_on_retirement() {
    let mut area = encounter(AI_FALLEN);
    for guid in 10..=14 {
        area.st.ai.record_death(ROOM, guid);
    }
    area.st.ai.record_death(2, 20);
    assert_eq!(area.st.ai.room_last_dead(ROOM), [14, 11, 12, 13]);
    area.replace_rooms_in_range(ROOM, 2, []);
    assert_eq!(area.st.ai.room_last_dead(ROOM), [0; 4]);
    assert_eq!(area.st.ai.room_last_dead(2), [20, 0, 0, 0]);
    area.replace_rooms([]);
    assert_eq!(area.st.ai.room_last_dead(2), [0; 4]);
}

#[test]
fn dying_tentacle_keeps_both_the_owner_roll_and_the_death_roll() {
    let mut area = encounter(56);
    area.st.units[2].mode = mode::DEAD;
    let owner = area.st.units[2].guid;
    monster_ai(&mut area, ACTOR).ai.owner_ex_guid = owner;
    let mut seed = Seed::from_words(0, 1);
    area.st.units[1].seed = seed.clone();
    assert!(seed.draw() % 100 < 40);
    // A revival modifier rolls once during death, even at zero chance.
    area.st.combat.summon.umods.insert(ACTOR, vec![34]);
    seed.draw();

    think(&mut area, ACTOR);

    assert_eq!(thinks(&area, ACTOR), ["ThinkTentacle"]);
    assert_eq!(calls_of(&area, B::GetTargetEx), [vec![ai_id(2) as i32]]);
    assert_eq!(calls_of(&area, B::ServerKillMonster), [vec![ai_id(ACTOR) as i32, 0, 1]]);
    let unit = &area.st.units[1];
    let ai = unit.ai.as_ref().unwrap();
    assert_eq!((unit.mode, ai.mode, ai.id, unit.target), (mode::DEATH, mode::DEATH, ACTOR, None));
    assert_eq!(unit.seed, seed);
    assert_eq!(ai.seed, seed);
    assert!(area.st.combat.death.arena_kills.is_empty());
    assert!(deadlines(&area, EVENT_AI_THINK).is_empty());
    assert!(deadlines(&area, EVENT_STAT_REGEN).is_empty());
    assert_eq!(deadlines(&area, EVENT_END_ANIM).len(), 1);
}

#[test]
fn elemental_beast_credits_the_first_player_only_once() {
    let mut area = encounter(46);
    monster_ai(&mut area, ACTOR).ai.arg0 = 2;
    think(&mut area, ACTOR);
    assert_eq!(thinks(&area, ACTOR), ["ThinkElementalBeast"]);
    assert_eq!(area.st.units[1].target, Some(PLAYER));
    assert_eq!(area.st.units[1].mode, mode::DEATH);
    let xp = area.st.units[0].stat(stat::EXPERIENCE);
    assert!(xp > 0);
    with_view(&mut area, ACTOR, |view| {
        view.call(B::ServerKillMonster, &[ai_id(ACTOR) as i32, ai_id(PLAYER) as i32, 1]);
    });
    assert_eq!(area.st.combat.death.arena_kills, [(PLAYER, ACTOR)]);
    assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), xp);
    assert_eq!(modes(&area, ACTOR), [mode::DEATH]);
}

fn check_spent_raven(mut area: Area) {
    let owner = area.st.units[0].guid;
    let ai = &mut monster_ai(&mut area, ACTOR).ai;
    ai.owner_ex_type = UNIT_PLAYER;
    ai.owner_ex_guid = owner;
    ai.arg0 = 0;
    let mut lists = vec![PetList::default(); 11];
    lists[10].pets.push(area.st.units[1].guid);
    area.st.combat.summon.pets.insert(PLAYER, lists);

    think(&mut area, ACTOR);

    assert_eq!(thinks(&area, ACTOR), ["ThinkRaven"]);
    assert_eq!(area.st.combat.death.arena_kills, [(ACTOR, ACTOR)]);
    assert_eq!(area.st.units[1].target, Some(ACTOR));
    assert!(area.st.combat.summon.pets[&PLAYER][10].pets.is_empty());
    assert!(deadlines(&area, EVENT_AI_THINK).is_empty());
}

#[test]
fn spent_raven_kills_itself_and_leaves_the_pet_list() {
    check_spent_raven(encounter(107));
}

#[test]
fn baal_tentacle_expires_only_after_its_deadline_with_a_living_owner() {
    let mut area = encounter(139);
    area.with_ctx(|ctx| ctx.store_owner(ACTOR, Some(2)));
    monster_ai(&mut area, ACTOR).ai.arg2 = 30;
    think(&mut area, ACTOR);
    assert!(calls_of(&area, B::ServerKillMonster).is_empty());
    assert_eq!(deadlines(&area, EVENT_AI_THINK), [50]);
    area.st.frame = 50;
    area.dispatch_timer_families(50, &[TimerFamily::Monster]);
    assert_eq!(thinks(&area, ACTOR), ["ThinkBaalTentacle", "ThinkBaalTentacle"]);
    assert_eq!(modes(&area, ACTOR), [mode::DEATH]);
    assert!(area.st.combat.death.arena_kills.is_empty());
    assert!(deadlines(&area, EVENT_AI_THINK).is_empty());
}

#[test]
fn surviving_egg_plans_again_after_death() {
    let mut area = encounter(40);
    monster_ai(&mut area, ACTOR).ai.arg0 = 1;
    think(&mut area, ACTOR);
    assert_eq!(thinks(&area, ACTOR), ["ThinkMaggotEgg"]);
    assert_eq!(modes(&area, ACTOR), [mode::DEATH, mode::NEUTRAL]);
    assert_eq!(area.st.units[1].target, Some(ACTOR));
    assert_eq!(monster_ai(&mut area, ACTOR).mode, mode::NEUTRAL);
    assert_eq!(deadlines(&area, EVENT_AI_THINK), [130]);
    assert!(deadlines(&area, EVENT_STAT_REGEN).is_empty());
    assert!(deadlines(&area, EVENT_END_ANIM).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_egg_raven_tentacles_and_clone_run_their_kill_decisions() {
    let data = installed();
    let mut egg = data.area(Fixture::new(CLASSIC, &[(190, (100, 100))], &[(106, 100)]));
    // Let the hatch roll succeed without resolving the skill's separate suicide effect.
    egg.st.units[1].seed = Seed::from_words(0, 1);
    think(&mut egg, ACTOR);
    assert_eq!(monster_ai(&mut egg, ACTOR).ai.arg0, 1);
    assert!(calls_of(&egg, B::ServerKillMonster).is_empty());
    let delay = i32::from(egg.st.rules.ai.aip[0][0]);
    assert_eq!(deadlines(&egg, EVENT_AI_THINK), [egg.st.frame as i32 + delay]);
    egg.st.frame += delay as u32;
    egg.dispatch_timer_families(egg.st.frame as i32, &[TimerFamily::Monster]);
    assert_eq!(calls_of(&egg, B::ServerKillMonster).len(), 1);
    assert_eq!(thinks(&egg, ACTOR), ["ThinkMaggotEgg", "ThinkMaggotEgg"]);
    assert!(modes(&egg, ACTOR).ends_with(&[mode::DEATH, mode::NEUTRAL]));
    assert_eq!(deadlines(&egg, EVENT_AI_THINK), [egg.st.frame as i32 + delay]);

    check_spent_raven(data.area(Fixture::new(EXPANSION, &[(419, (100, 100))], &[(106, 100)])));
    for (game, class, name) in [
        (CLASSIC, 258, "ThinkTentacle"),
        (EXPANSION, 562, "ThinkBaalTentacle"),
        (EXPANSION, 570, "ThinkBaalCrabClone"),
    ] {
        let mut area = data.area(Fixture::new(game, &[(class, (100, 100))], &[(106, 100)]));
        think(&mut area, ACTOR);
        assert_eq!(thinks(&area, ACTOR), [name]);
        assert_eq!(calls_of(&area, B::ServerKillMonster), [vec![ai_id(ACTOR) as i32, 0, 1]]);
        assert_eq!(modes(&area, ACTOR), [mode::DEATH]);
        assert!(deadlines(&area, EVENT_AI_THINK).is_empty());
    }
}
