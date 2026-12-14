//! Collect Warriv's reward between the portal and the last death timer callback.

use d2_gs::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};
use d2_save::{save_header::SaveHeader, save_sections::read_quests};

use super::super::super::{
    STAT_EXPERIENCE, STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, quest_admission_tests::{admit, load},
};
use super::{
    CATACOMBS, ClientMessage, LUT_GHOLEIN, LiveWorld, Peer, STATE_IN_GAME, ServerMessage, TOWN_LEVEL,
    TOWN_PORTAL, UNIT_MONSTER, WARRIV, admit_pair, approach_andariel, c2s, check_waypoint, claim_reward,
    enter, greet, int, level, messages, player, populate, qs, real, step, take_caravan, transition, word,
};
use crate::{
    item::item_save_replenish_tests::installed,
    monster::{ai::mode, anim::EVENT_END_ANIM, live::{Event, stat}},
    multi_peer::LiveDeparture,
    quest::ev,
    unit_timers::TimerFamily,
};

const SISTERS: usize = real::ANDARIEL as usize;
const ACCESS: usize = real::ABLE_ACT2 as usize;
const ENTERED: u16 = 1 << qs::STEP4;
const PENDING: u16 = ENTERED | (1 << qs::JUST_COMPLETED) | (1 << qs::REWARD_AWAITS);
const GRANTED: u16 = (1 << qs::JUST_COMPLETED) | (1 << qs::COMPLETED);
const FRAMES_PER_TICK: u32 = 20;

fn advance_to(world: &mut LiveWorld, frame: u32) {
    assert!(world.game.frame <= frame);
    for _ in world.game.frame..frame {
        step(world);
    }
}

fn defeat_andariel(world: &mut LiveWorld, peers: [Peer; 3]) -> u32 {
    let guid = approach_andariel(world);
    let victim = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
    assert!(world.area.monster_hitpoints(victim) > 0);
    assert_eq!(world.area.quests().unwrap().rec(0)[SISTERS], ENTERED);
    assert_eq!(world.save_state(peers[0]).progression, 0);

    // Boost the unarmed attack. The hit roll, action frame and death belong to combat.
    let fighter = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
    fighter.set(stat::TOHIT, 10_000);
    fighter.set(stat::MINDAMAGE, 10_000);
    fighter.set(stat::MAXDAMAGE, 10_000);
    let player = fighter.id;
    let attack = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit { unit_type: UNIT_MONSTER, unit_id: guid },
        stand: false,
    }).encode();
    for frame in 0..120 {
        if frame % 20 == 0 {
            world.apply(peers[0], &attack);
        }
        step(world);
        if world.area.st.units[victim as usize].dead() {
            break;
        }
    }
    let events = &world.area.st.events;
    assert!(events.iter().any(|e| matches!(e, Event::Hit { attacker, victim: id, damage, result, .. }
        if *attacker == player && *id == victim && *damage > 0 && *result & 3 == 3)));
    assert!(events.iter().any(|e| matches!(e, Event::Kill { killer, victim: id, .. } if *killer == player && *id == victim)));
    assert_eq!(world.area.st.units[victim as usize].mode, mode::DEATH);
    let end = world.area.timers.pending_frame(TimerFamily::Monster, &victim, EVENT_END_ANIM);
    assert!(end > world.game.frame as i32);

    // The kill runs before this frame's quest clock, even on a multiple of twenty.
    let start = (world.game.frame - 1) / FRAMES_PER_TICK;
    let q = world.area.quests().unwrap();
    let quest = q.quest(int::ANDARIEL);
    assert_eq!((quest.state, quest.sp.a1q6.andariel_guid, quest.sp.a1q6.death_counter), (4, guid, 1));
    assert!(!quest.has(ev::MONSTER_KILLED));
    assert!(q.timers.iter().any(|t| t.quest == int::ANDARIEL && t.ticks == start as i32 + 1));
    assert_eq!((q.rec(0)[SISTERS], q.rec(0)[ACCESS]), (PENDING, 0));
    for witness in [1, 2] {
        assert!(q.qget(witness, real::ANDARIEL, qs::CANNOT_COMPLETE));
        assert!(!q.qget(witness, real::ANDARIEL, qs::REWARD_AWAITS));
    }
    assert_eq!(peers.map(|peer| world.save_state(peer).progression), [1, 0, 0]);

    // A one-tick timeout fires strictly after its deadline. Nine callbacks take 18 ticks.
    let portal_frame = (start + 18) * FRAMES_PER_TICK;
    assert!((end as u32) < portal_frame);
    advance_to(world, end as u32);
    assert_eq!(world.area.st.units[victim as usize].mode, mode::DEAD);
    assert_eq!(world.area.quests().unwrap().rec(0)[SISTERS], PENDING);
    portal_frame
}

fn return_to_camp(world: &mut LiveWorld, peers: [Peer; 3], portal_frame: u32) {
    advance_to(world, portal_frame - 1);
    let counter = |w: &LiveWorld| w.area.quests().unwrap().quest(int::ANDARIEL).sp.a1q6.death_counter;
    assert_eq!(counter(world), 9);
    assert!(!world.act_slot(0).world.objects.iter().any(|o| o.class == TOWN_PORTAL));
    for peer in peers {
        world.flush(peer, false);
    }
    step(world);
    assert_eq!(counter(world), 10);
    let map = &world.act_slot(0).world;
    let portals: Vec<_> = map.objects.iter().filter(|o| o.class == TOWN_PORTAL).collect();
    assert_eq!(portals.len(), 2);
    let field = portals.iter().find(|p| map.rooms[p.room].level == CATACOMBS).unwrap();
    let town = map.object(field.pair.unwrap()).unwrap();
    assert_eq!((town.pair, map.rooms[town.room].level), (Some(field.guid), TOWN_LEVEL));
    assert_eq!((field.timer_owner, town.timer_owner), (None, None));
    let guid = field.guid;
    let reveal = |m: &ServerMessage| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == guid);
    assert!(!messages(world, peers[0]).iter().any(reveal));
    step(world);
    let [hero, camp, desert] = peers.map(|p| messages(world, p));
    assert!(hero.iter().any(reveal));
    assert!(!camp.iter().chain(&desert).any(reveal));
    assert!(hero.iter().any(|m| matches!(m, ServerMessage::TownPortalState(p)
        if p.unit_id == guid && i32::from(p.area) == TOWN_LEVEL && p.flags == 0)));
    enter(world, peers[0], guid, TOWN_LEVEL);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn andariel_melee_kill_to_early_warriv_reward_and_act_two_rejoin() {
    let (_, tables) = installed();
    let empty = tables.empty_save("Slayer", 0, true).unwrap();
    let stats = [
        (STAT_LEVEL, 40), (STAT_EXPERIENCE, 19_235_252),
        (STAT_HITPOINTS, 2000 << 8), (STAT_MAXHP, 2000 << 8),
    ];
    let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
    let (mut admission, fighter) = load(&tables, "Slayer", &bytes, 1);
    assert_eq!((fighter.quest_record[SISTERS], fighter.quest_record[ACCESS]), (0, 0));
    let (mut world, [hero, camp]) = admit_pair(fighter, player(2, b"Camp", 0), 0);
    let mut resident = player(3, b"Desert", 0);
    resident.act = 1;
    let desert = admit(&mut world, &resident);
    world.game.clients[2].connection_state = STATE_IN_GAME;
    step(&mut world);
    let peers = [hero, camp, desert];
    let portal_frame = defeat_andariel(&mut world, peers);
    return_to_camp(&mut world, peers, portal_frame);

    // A checkpoint before speaking to Warriv keeps the reward across a game boundary.
    let waypoint = world.act_slot(0).world.waypoint_id(LUT_GHOLEIN).unwrap();
    admission.set_live_save(world.save_state(hero));
    let pending = admission.network_save().unwrap().unwrap();
    assert_eq!(SaveHeader::parse(&pending).unwrap().progression, 1);
    assert_eq!(read_quests(&pending).unwrap().map(|r| (r[SISTERS], r[ACCESS])), [(PENDING, 0), (0, 0), (0, 0)]);
    let (_, waiting) = load(&tables, "Slayer", &pending, 4);
    assert_eq!((waiting.act, waiting.quest_record[ACCESS]), (0, 0));
    assert_eq!(waiting.quest_record[SISTERS], ENTERED | (1 << qs::REWARD_AWAITS) | (1 << qs::FINISHED_PREVIOUS));
    assert!(!check_waypoint(&waiting.waypoints, waypoint));

    populate(&mut world, 0, TOWN_LEVEL);
    let npc_id = greet(&mut world, hero, WARRIV);
    world.apply(hero, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: 0 }).encode());
    assert!(!world.travel_pending(0) && !world.is_cutscene_pending(0));
    assert!(!messages(&mut world, hero).iter().any(|m| transition(m) || matches!(m, ServerMessage::LoadAct(_))));
    assert_eq!(world.area.quests().unwrap().rec(0)[SISTERS], PENDING);
    claim_reward(&mut world, hero, npc_id);
    let q = world.area.quests().unwrap();
    assert_eq!((q.rec(0)[SISTERS], q.rec(0)[ACCESS]), (ENTERED | GRANTED, 0));
    let quest = q.quest(int::ANDARIEL);
    assert_eq!((quest.state, quest.prev, quest.sp.a1q6.death_counter), (5, 0xd, 10));

    // Counter twelve must leave the turn-in intact and suppress the usual state-three notice.
    advance_to(&mut world, portal_frame + 4 * FRAMES_PER_TICK);
    let q = world.area.quests().unwrap();
    let quest = q.quest(int::ANDARIEL);
    assert_eq!((quest.state, quest.prev, quest.sp.a1q6.death_counter), (5, 0xd, 12));
    assert!(!q.timers.iter().any(|t| t.quest == int::ANDARIEL));
    assert!(!messages(&mut world, hero).iter().any(|m| matches!(m, ServerMessage::QuestItemState(s)
        if s.quest == int::ANDARIEL && s.state == 3)));
    take_caravan(&mut world, peers, npc_id);
    let q = world.area.quests().unwrap();
    assert_eq!([0, 1, 2].map(|p| q.rec(p)[ACCESS]), [GRANTED, 0, 0]);
    world.apply(hero, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());
    assert!(!world.is_cutscene_pending(0) && !world.is_trade_busy(0));

    world.depart(hero, LiveDeparture::Left);
    admission.set_live_save(world.save_state(hero));
    let bytes = admission.network_save().unwrap().unwrap();
    assert_eq!(SaveHeader::parse(&bytes).unwrap().progression, 1);
    assert_eq!(read_quests(&bytes).unwrap().map(|r| (r[SISTERS], r[ACCESS])), [(ENTERED | GRANTED, GRANTED), (0, 0), (0, 0)]);
    let (_, returning) = load(&tables, "Slayer", &bytes, 4);
    assert_eq!(returning.act, 1);
    assert!(check_waypoint(&returning.waypoints, waypoint));
    let back = admit(&mut world, &returning);
    let seat = world.index(back).unwrap();
    world.game.clients[seat].connection_state = STATE_IN_GAME;
    step(&mut world);
    assert_eq!(level(&world, seat), LUT_GHOLEIN);
    let sent = messages(&mut world, back);
    let done = 1 << qs::COMPLETED;
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::QuestInfo(info) if info.unit_type == 6
        && word(info, real::ANDARIEL) == (ENTERED | done) && word(info, real::ABLE_ACT2) == done)));
    assert!(!world.is_cutscene_pending(seat));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::Cinematic(_))));
}
