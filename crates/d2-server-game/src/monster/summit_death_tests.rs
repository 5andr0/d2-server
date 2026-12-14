use super::{CombatRules, Damage, pmode};
use crate::{
    monster::{live::Area, live_tests::kill_award_area},
    quest::{Quests, Request, Target, a5q5, int, unit},
    world::generated::HARROGATH,
};

fn battle() -> Area {
    let mut area = kill_award_area();
    area.st.combat.rules = Some(CombatRules::default());
    let mut q = Quests::new(1, true, 0);
    q.room_levels.insert(1, a5q5::ARREAT_SUMMIT);
    q.room_levels.insert(2, HARROGATH);
    for client in 0..2 {
        let player = q.add_player(client, area.st.units[client].guid, 0, 7, [0; 48]);
        q.players[player].room = Some(1);
        q.players[player].level = Some(a5q5::ARREAT_SUMMIT);
    }
    let altar = Target { unit_type: unit::OBJECT, guid: 90, room: Some(1), mode: 1, ..Target::default() };
    q.units.insert(altar.unit(), altar);
    let index = q.find(int::RITE).unwrap();
    q.list[index].sp.a5q5 = a5q5::Data {
        fight_started: true,
        ancients_active: true,
        altar_guid: altar.guid,
        altar_mode: 2,
        statue_mode: [4; 3],
        players_on_summit: 2,
        ..Default::default()
    };
    area.set_quests(q);
    area
}

fn rite(area: &Area) -> &a5q5::Data {
    &area.quests().unwrap().quest(int::RITE).sp.a5q5
}

fn assert_reset(area: &Area) {
    let data = rite(area);
    assert_eq!((data.players_on_summit, data.resurrections), (0, 0));
    assert!(!data.fight_started && !data.ancients_active);
    assert_eq!((data.statue_mode, data.altar_mode), ([0; 3], 0));
    let altar = area.quests().unwrap().unit(unit::OBJECT, data.altar_guid).unwrap();
    assert_eq!(area.quests().unwrap().requests, [Request::SetMode { unit: altar.unit(), mode: 0 }]);
}

#[test]
fn only_the_final_summit_death_resets_the_fight() {
    let mut area = battle();
    let lethal = Damage { result_flags: 2, ..Damage::default() };
    area.with_ctx(|ctx| ctx.player_get_hit(2, 0, &lethal));
    assert_eq!(area.st.units[0].mode, pmode::DEATH);
    assert_eq!(rite(&area).players_on_summit, 1);
    assert!(rite(&area).fight_started && rite(&area).ancients_active);
    assert!(area.quests().unwrap().requests.is_empty());
    area.with_ctx(|ctx| ctx.player_get_hit(2, 1, &lethal));
    assert_reset(&area);
    assert_eq!(area.st.combat.death.arena_kills, [(2, 0), (2, 1)]);
}

#[test]
fn a_dead_teammate_or_a_survivor_in_town_cannot_keep_the_fight_alive() {
    for (mode, room) in [(pmode::DEAD, Some(1)), (pmode::NEUTRAL, Some(2)), (pmode::NEUTRAL, None)] {
        let mut area = battle();
        area.st.units[1].mode = mode;
        // The quest view still has the teammate on the summit from the start of the frame.
        area.st.units[1].room = room;
        area.with_ctx(|ctx| ctx.player_death(0, None));
        assert_reset(&area);
        assert!(area.st.combat.death.arena_kills.is_empty());
        assert!(area.st.combat.direct.is_empty());
    }
}

#[test]
fn summit_recount_requires_an_accepted_death_during_an_unfinished_fight() {
    let check = |setup: fn(&mut Area)| {
        let mut area = battle();
        area.st.units[1].mode = pmode::DEAD;
        setup(&mut area);
        area.with_ctx(|ctx| ctx.player_death(0, None));
        assert_eq!(rite(&area).players_on_summit, 2);
        assert_eq!(rite(&area).statue_mode, [4; 3]);
        assert!(area.quests().unwrap().requests.is_empty());
    };
    fn quest(area: &mut Area) -> &mut crate::quest::QuestData {
        let q = area.quests_mut().unwrap();
        let index = q.find(int::RITE).unwrap();
        &mut q.list[index]
    }
    check(|area| area.st.units[0].mode = pmode::DEAD);
    check(|area| area.st.units[0].room = Some(2));
    check(|area| area.st.units[0].room = None);
    check(|area| quest(area).not_intro = false);
    check(|area| quest(area).sp.a5q5.fight_started = false);
    check(|area| quest(area).sp.a5q5.resurrections = 1);
    check(|area| quest(area).sp.a5q5.ancients_defeated = true);
}
