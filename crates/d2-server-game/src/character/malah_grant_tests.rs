//! A leave can follow the gossip command before the next frame processes queued rewards.

use d2_gs::d2gs_messages::{ClientMessage, c2s};
use d2_save::item_save::read_item_list;

use super::{admit_pair, player, quest_timer_tests::populate};
use crate::{
    monster::ai::UNIT_MONSTER,
    multi_peer::LiveDeparture,
    quest::{Request, get, int, qs, real},
    world::generated::{COMMITTED_MAP_SEED, HARROGATH},
};

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn malah_grants_reach_the_same_frame_leave_save() {
    let mut rescuer = player(1, b"Rescuer", 0);
    let mut veteran = player(2, b"Veteran", 0);
    for hero in [&mut rescuer, &mut veteran] {
        hero.act = 4;
        hero.items = Some((Vec::new(), b"JM\0\0".to_vec()));
    }
    let (mut world, [first, second]) = admit_pair(rescuer, veteran, COMMITTED_MAP_SEED);
    populate(&mut world, 4, HARROGATH);
    let npc_id = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x201).unwrap().guid;
    let q = world.area.quests_mut().unwrap();
    let ice = q.find(int::PRISON_OF_ICE).unwrap();
    q.list[ice].state = 4;
    // The second player already claimed Anya's reward in a previous game.
    let r = real::PRISON_OF_ICE;
    q.qset(1, r, qs::REWARD_AWAITS);
    q.qset(1, r, qs::STEP9);
    let gossip = |message| ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message }).encode();
    world.apply(first, &gossip(0x4E9F));
    world.apply(second, &gossip(0x4EA4));
    let q = world.area.quests().unwrap();
    assert_eq!(q.list[ice].sp.a5q3.potions, 1);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::RewardItem { .. })));

    for (peer, expected) in [(first, *b"ice "), (second, *b"tr2 ")] {
        let save = world.save_state(peer);
        let data = &world.area.st.loot.as_ref().unwrap().data;
        let items = read_item_list(&save.carried.as_ref().unwrap().0, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
        assert_eq!(items.iter().map(|item| item.code).collect::<Vec<_>>(), [expected]);
        if peer == second {
            let record = &save.quests.unwrap().1;
            assert!(get(record, r, qs::STEP8) && get(record, r, qs::COMPLETED));
            assert!(!get(record, r, qs::REWARD_AWAITS) && !get(record, r, qs::STEP7));
        }
        world.depart(peer, LiveDeparture::Left);
        let departed = world.save_state(peer);
        assert_eq!(departed.carried, save.carried);
        assert_eq!(departed.quests, save.quests);
        assert_eq!(world.area.quests().unwrap().list[ice].sp.a5q3.potions, 0);
    }
}
