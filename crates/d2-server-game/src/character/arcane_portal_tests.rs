//! Generated Palace Cellar and Sanctuary portals through the live interaction dispatcher.

use super::super::prepare;
use super::{
    LiveWorld, admit_pair,
    durance_stair_tests::{approach, check_room, click, position},
    player, quest_timer_tests::populate,
};
use crate::{
    quest::{int, qs, real},
    world::{generated::COMMITTED_MAP_SEED, host, portal::UNIT_OBJECT},
};

const ACT: u8 = 1;
const CELLAR: i32 = 54;
const SANCTUARY: i32 = 74;

fn portal(world: &LiveWorld, level: i32) -> u32 {
    let act = &world.act_slot(ACT).world;
    act.objects.iter().find(|o| o.class == 298 && act.rooms[o.room].level == level)
        .unwrap_or_else(|| panic!("missing portal on level {level}")).guid
}

fn finish_opening(world: &mut LiveWorld, guid: u32) {
    let act = &mut world.acts[usize::from(ACT)].as_mut().unwrap().world;
    let object = act.object(guid).unwrap();
    assert_eq!(object.mode, 1);
    world.game.frame += object.shape.mode_end(1);
    host::object_timers(act, &mut world.area, &mut world.game).unwrap();
    assert_eq!(act.object(guid).unwrap().mode, 2);
}

fn portal_states(world: &LiveWorld) -> (i16, i16) {
    let data = &world.area.quests().unwrap().quest(int::ARCANE).sp.a2q4;
    (data.operate_state1, data.operate_state2)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn arcane_portals_take_the_player_from_palace_cellar_three_and_back() {
    let mut hero = player(1, b"Walker", 0);
    hero.act = ACT;
    hero.quest_record[usize::from(real::ABLE_ACT2)] = 1 << qs::COMPLETED;
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    populate(&mut world, ACT, CELLAR);
    let cellar = portal(&world, CELLAR);
    approach(&mut world, CELLAR, UNIT_OBJECT, cellar);
    let start = position(&world);
    click(&mut world, peer, UNIT_OBJECT, cellar);
    assert_eq!(position(&world), start);
    assert_eq!(portal_states(&world), (0, 0));
    finish_opening(&mut world, cellar);

    click(&mut world, peer, UNIT_OBJECT, cellar);
    assert_eq!(portal_states(&world), (1, 2));
    check_room(&mut world, SANCTUARY);
    // The destination's first population opens its end without another activating click.
    world.with_frame_state(prepare).unwrap().unwrap();
    let sanctuary = portal(&world, SANCTUARY);
    assert_eq!(portal_states(&world), (2, 2));
    finish_opening(&mut world, sanctuary);
    approach(&mut world, SANCTUARY, UNIT_OBJECT, sanctuary);
    click(&mut world, peer, UNIT_OBJECT, sanctuary);
    check_room(&mut world, CELLAR);
    assert_eq!(portal_states(&world), (2, 2));
}
