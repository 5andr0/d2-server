//! The last Ancient's death object and personal rewards.

use super::super::operate_world_object;
use super::{LiveWorld, admit_pair, area_pos, player, quest_timer_tests::populate, step, two_players};
use crate::{
    monster::{ai::{UNIT_MONSTER, UNIT_PLAYER}, live::stat},
    quest::{Request, Spawn, a5q5::ARREAT_SUMMIT, int, qs, real, session::take_requests, unit},
    world::{act45_live, generated::COMMITTED_MAP_SEED, host, object_effects::apply_quest_object_request, object_ops::operate},
};

const DEATH_OBJECT: i32 = 0x231;

fn completion_effect(request: &Request) -> bool {
    matches!(request, Request::Spawn(Spawn::Object { class: DEATH_OBJECT, .. }) | Request::AncientsExperience { .. })
}

fn awaken_ancients(world: &mut LiveWorld) -> [u32; 3] {
    populate(world, 4, ARREAT_SUMMIT);
    let altar = world.act_slot(4).world.objects.iter().find(|o| o.shape.operate == operate::ANCIENTS_ALTAR).unwrap().guid;
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, altar)).unwrap().unwrap();
    let summit = &mut world.acts[4].as_mut().unwrap().world;
    act45_live::npc_gossip_with_world(summit, &mut world.area, &mut world.game, 0, altar, 0x4E22);
    world.game.frame += 20;
    host::object_timers(summit, &mut world.area, &mut world.game).unwrap();
    let fight = &world.area.quests().unwrap().quest(int::RITE).sp.a5q5;
    assert_eq!(fight.alive, 3);
    fight.ancient_guid
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn last_ancient_places_one_object_in_its_summit_room_with_act_one_resident() {
    let mut hero = player(1, b"Climber", 0);
    hero.act = 4;
    hero.client.level = 20;
    let (mut world, _) = admit_pair(hero, player(2, b"Observer", 0), COMMITTED_MAP_SEED);
    assert_eq!((world.client_act(0), world.client_act(1)), (4, 0));
    let hero = world.area.st.units.iter().position(|u| u.kind == UNIT_PLAYER && u.client == Some(0)).unwrap();
    let class = world.area.st.units[hero].class;
    world.game.clients[0].unit.as_mut().unwrap().experience = world.area.st.rules.experience.line_level(class, 19);
    world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
    step(&mut world);
    assert_eq!(world.room_level(world.area.st.units[hero].room.unwrap() as usize), Some(ARREAT_SUMMIT));
    let [first, second, last] = awaken_ancients(&mut world);
    for guid in [first, second] {
        assert!(world.area.kill_scripted(guid, 0));
        assert!(!world.area.quests().unwrap().requests.iter().any(completion_effect));
    }

    let victim = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == last).unwrap();
    let (room, (x, y)) = (victim.room.unwrap(), victim.pos);
    assert_eq!(world.room_level(room as usize), Some(ARREAT_SUMMIT));
    assert!(world.area.kill_scripted(last, 0));
    let q = world.area.quests_mut().unwrap();
    let rite = q.quest(int::RITE);
    assert!(rite.sp.a5q5.ancients_defeated);
    assert_eq!((rite.sp.a5q5.alive, rite.state), (0, 5));
    let p = q.player_by_client(0).unwrap();
    assert!(q.qget(p, real::RITE, qs::COMPLETED) && q.qget(p, real::RITE, qs::JUST_COMPLETED));
    let requests = take_requests(q);
    let spawn = Request::Spawn(Spawn::Object { class: DEATH_OBJECT, room: Some(room), x, y, mode: 0 });
    let reward = Request::AncientsExperience { client: 0, amount: 1_400_000 };
    let effects: Vec<_> = requests.iter().filter(|r| completion_effect(r)).collect();
    assert_eq!(effects, [&reward, &spawn]);

    // Measure the quest reward separately from ordinary kill experience.
    let player = &world.area.st.units[hero];
    let xp = player.stat(stat::EXPERIENCE) as u32;
    let level = player.stat(stat::LEVEL);
    let table = &world.area.st.rules.experience;
    let cap = table.line_level(class, level + 1) - table.line_level(class, level);
    assert!(cap > 0);
    world.apply_quest_requests(requests).unwrap();
    assert!(!world.area.quests().unwrap().requests.iter().any(completion_effect));
    let expected = xp + cap.min(1_400_000);
    assert_eq!(world.area.st.units[hero].stat(stat::EXPERIENCE) as u32, expected);
    assert_eq!(world.game.clients[0].unit.unwrap().experience, expected);

    let mut objects = world.acts.iter().flatten().flat_map(|slot| {
        slot.world.objects.iter().filter(|o| o.class == DEATH_OBJECT).map(move |o| (slot, o))
    });
    let (slot, object) = objects.next().expect("final Ancient's death object");
    assert!(objects.next().is_none());
    assert_eq!((slot.act, slot.world.global_room(object.room), object.position, object.mode), (4, room as usize, [x, y], 0));
    let target = world.area.quests().unwrap().unit(unit::OBJECT, object.guid).unwrap();
    assert_eq!((target.class, target.room, target.x, target.y, target.mode), (DEATH_OBJECT, Some(room), x, y, 0));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn final_ancient_links_the_death_object_before_the_kill_frame_room_update() {
    use d2_gs::d2gs_messages::ServerMessage;

    let mut hero = player(1, b"Climber", 0);
    hero.act = 4;
    hero.client.level = 20;
    let (mut world, _) = admit_pair(hero, player(2, b"Observer", 0), COMMITTED_MAP_SEED);
    world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
    step(&mut world);
    for guid in awaken_ancients(&mut world) {
        assert!(world.area.kill_scripted_with_game(guid, 0, Some(&mut world.game)));
    }

    let is_object = |r: &Request| matches!(r, Request::Spawn(Spawn::Object { class: DEATH_OBJECT, .. }));
    let pending = &world.area.quests().unwrap().requests;
    assert_eq!(pending.iter().filter(|r| is_object(r)).count(), 1);
    let other: Vec<_> = pending.iter().filter(|r| !is_object(r)).cloned().collect();
    for act in [0, 4] {
        let map = &mut world.acts[act].as_mut().unwrap().world;
        host::object_timers(map, &mut world.area, &mut world.game).unwrap();
    }
    assert_eq!(world.area.quests().unwrap().requests, other);
    let map = &world.act_slot(4).world;
    let object = map.objects.iter().find(|o| o.class == DEATH_OBJECT).unwrap();
    let mut links = world.game.object_updates.iter().filter(|u| u.object_guid == Some(object.guid));
    let link = links.next().unwrap();
    assert!(links.next().is_none());
    assert_eq!(link.room, map.global_room(object.room) as u32);
    assert_eq!(link.packets.len(), 1);
    assert!(matches!(ServerMessage::decode(&link.packets[0]), Ok(ServerMessage::WorldObject(o)) if o.unit_id == object.guid));
}

// With no surviving attacker the Summit witness grants party credit. A credited
// killer would already be complete when the witness pass reaches them.
fn defeat_without_attacker(world: &mut LiveWorld, ancients: [u32; 3]) {
    for guid in ancients {
        let victim = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
        world.area.with_ctx(|ctx| {
            ctx.um(victim).set(stat::HITPOINTS, 0);
            ctx.kill_monster_by(victim, None, true);
        });
    }
    world.area.sync_players_out(&mut world.game);
    let requests = take_requests(world.area.quests_mut().unwrap());
    world.apply_quest_requests(requests).unwrap();
}

fn summit_party() -> (LiveWorld, super::Peer) {
    use super::{ClientMessage, c2s};

    let mut hero = player(1, b"Climber", 0);
    hero.act = 4;
    hero.client.level = 20;
    let mut ally = player(2, b"Scout", 0);
    ally.act = 4;
    ally.client.level = 19;
    let (mut world, [owner, scout]) = admit_pair(hero, ally, COMMITTED_MAP_SEED);
    world.apply(owner, &ClientMessage::Party(c2s::Party { action: 6, player_id: 2 }).encode());
    world.apply(scout, &ClientMessage::Party(c2s::Party { action: 8, player_id: 1 }).encode());
    (world, owner)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn worldstone_gate_checks_each_party_member_and_releases_only_its_room_on_crossing() {
    use super::{NO_PARTY, durance_stair_tests::{approach, check_room, click, take_warp}, summit_portals::read_scroll};
    use crate::world::portal::{UNIT_OBJECT, player_sound};

    let (mut world, owner) = summit_party();
    for client in 0..2 {
        world.host_init_level(client, ARREAT_SUMMIT, 0).unwrap();
    }
    step(&mut world);
    let ancients = awaken_ancients(&mut world);
    defeat_without_attacker(&mut world, ancients);
    let q = world.area.quests().unwrap();
    let [credited, refused] = [0, 1].map(|client| q.player_by_client(client).unwrap());
    assert_ne!(q.players[credited].party, NO_PARTY);
    assert_eq!(q.players[credited].party, q.players[refused].party);
    assert!(q.qget(credited, real::RITE, qs::COMPLETED));
    assert!(!q.qget(refused, real::RITE, qs::COMPLETED) && q.qget(refused, real::RITE, qs::CANNOT_COMPLETE));

    let map = &world.act_slot(4).world;
    let gate = map.objects.iter().find(|o| o.shape.operate == operate::WORLDSTONE_PORTAL).unwrap();
    let (guid, room, delay) = (gate.guid, gate.room, gate.shape.frame_cnt[1] >> 8);
    let statues = q.quest(int::RITE).sp.a5q5.statue_guid.map(|id| map.object(id).unwrap().room);
    assert!(statues.iter().all(|&r| r != room && map.portal_hold[r]));
    let stairs = q.quest(int::RITE).sp.a5q5.summit_door_guid;
    let try_gate = |world: &mut LiveWorld| {
        world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 1, guid)).unwrap().unwrap();
        let ally = &mut world.game.clients[1];
        assert_eq!(ally.event_sound.take(), Some((player_sound(ally.guid, 0x13), Some(1))));
        let at = world.slots[1].as_ref().unwrap().walker.path.room.unwrap();
        assert_eq!(world.room_level(at), Some(ARREAT_SUMMIT));
    };
    try_gate(&mut world);
    assert_eq!(world.act_slot(4).world.object(guid).unwrap().mode, 0);
    assert!(!world.act_slot(4).world.portal_hold[room]);
    approach(&mut world, ARREAT_SUMMIT, UNIT_OBJECT, guid);
    click(&mut world, owner, UNIT_OBJECT, guid);
    assert_eq!(world.act_slot(4).world.object(guid).unwrap().mode, 1);
    assert!(world.act_slot(4).world.portal_hold[room]);
    world.game.frame += delay;
    host::object_timers(&mut world.acts[4].as_mut().unwrap().world, &mut world.area, &mut world.game).unwrap();
    assert_eq!(world.act_slot(4).world.object(guid).unwrap().mode, 2);
    assert!(world.act_slot(4).world.portal_hold[room]);

    // The gate and a live town portal share one bit. A refused crossing leaves
    // it set, but a successful crossing clears it even with the portal present.
    read_scroll(&mut world, owner);
    let (field, _) = world.act_slot(4).world.own_portals(0).unwrap();
    assert_eq!(world.act_slot(4).world.object(field).unwrap().room, room);
    try_gate(&mut world);
    assert!(world.act_slot(4).world.portal_hold[room]);

    // The other exit checks the victory for the whole game. The scout can
    // return to the Ancients' Way without personal credit or releasing the gate.
    let use_stairs = |world: &mut LiveWorld| {
        world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 1, stairs)).unwrap().unwrap();
    };
    assert!(matches!(world.act_slot(4).world.object(stairs).unwrap().mode, 1 | 2));
    use_stairs(&mut world);
    assert_eq!(world.act_slot(4).world.object(stairs).unwrap().mode, 0);
    use_stairs(&mut world);
    let at = world.slots[1].as_ref().unwrap().walker.path.room.unwrap();
    assert_eq!(world.room_level(at), Some(118));
    assert!(world.act_slot(4).world.portal_hold[room]);
    click(&mut world, owner, UNIT_OBJECT, guid);
    check_room(&mut world, 128);
    assert!(!world.act_slot(4).world.portal_hold[room]);
    take_warp(&mut world, owner, 128, ARREAT_SUMMIT);
    let map = &world.act_slot(4).world;
    assert!(map.object(field).is_some() && !map.portal_hold[room]);
    assert!(statues.iter().all(|&r| map.portal_hold[r]));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn summit_witness_and_town_ally_keep_level_up_vitals_through_save_and_reload() {
    use super::{ClientMessage, NO_PARTY, c2s, shenk_larzuk_tests::load};
    use crate::{
        character::PreparedCharacterTables, data_source::DataSource, monster::live::combat::cstat,
        multi_peer::LiveDeparture, quest::get, world::generated::HARROGATH,
    };

    let data = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let prepare = |name, guid| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [
            (stat::LEVEL, 20), (stat::HITPOINTS, 40 << 8), (stat::MAXHP, 80 << 8),
            (cstat::MANA, 10 << 8), (cstat::MAXMANA, 40 << 8), (cstat::MAXSTAMINA, 60 << 8),
        ];
        let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
        let (admission, mut hero) = load(&tables, name, guid, &bytes, 0);
        hero.act = 4;
        hero.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
        (admission, hero)
    };
    let (first, witness) = prepare("Climber", 1);
    let (second, ally) = prepare("Guide", 2);
    let (mut world, peers) = admit_pair(witness, ally, COMMITTED_MAP_SEED);
    world.apply(peers[0], &ClientMessage::Party(c2s::Party { action: 6, player_id: 2 }).encode());
    world.apply(peers[1], &ClientMessage::Party(c2s::Party { action: 8, player_id: 1 }).encode());
    let table = &world.area.st.rules.experience;
    let start = table.line_level(0, 19);
    let reward = (table.line_level(0, 21) - table.line_level(0, 20)).min(1_400_000);
    let level = table.level_from_experience(0, start + reward);
    assert!(level > 20);
    for client in &mut world.game.clients {
        client.unit.as_mut().unwrap().experience = start;
    }
    world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
    step(&mut world);
    let ancients = awaken_ancients(&mut world);
    let q = world.area.quests().unwrap();
    assert_ne!(q.players[0].party, NO_PARTY);
    assert_eq!(q.players[0].party, q.players[1].party);
    assert_eq!([0, 1].map(|p| q.players[p].level), [Some(ARREAT_SUMMIT), Some(HARROGATH)]);

    defeat_without_attacker(&mut world, ancients);
    let class = world.area.st.combat.rules.as_ref().unwrap().classes[0];
    let grow = |base: i32, per_level: u8| (base << 8) + (((level - 20) * i32::from(per_level)) << 6);
    let life = grow(80, class.life_per_level);
    let mana = grow(40, class.mana_per_level);
    let stamina = grow(60, class.stamina_per_level);
    for client in &world.game.clients {
        let v = client.unit.unwrap();
        assert_eq!((client.level, v.experience), (level as u16, start + reward));
        assert_eq!([v.hitpoints, v.max_life, v.mana, v.max_mana, v.stamina, v.max_stamina], [life, life, mana, mana, stamina, stamina]);
    }

    // Import the client state again before saving both players.
    step(&mut world);
    for (seat, name, mut admission) in [(1, "Guide", second), (0, "Climber", first)] {
        world.depart(peers[seat], LiveDeparture::Left);
        let save = world.save_state(peers[seat]);
        assert!(get(&save.quests.unwrap().1, real::RITE, qs::JUST_COMPLETED));
        admission.set_live_save(save);
        let bytes = admission.network_save().unwrap().unwrap();
        let (_, restored) = load(&tables, name, seat as u32 + 1, &bytes, 0);
        assert!(get(&restored.quest_record, real::RITE, qs::COMPLETED));
        assert!(!get(&restored.quest_record, real::RITE, qs::JUST_COMPLETED));
        let v = restored.client.unit.unwrap();
        assert_eq!((restored.client.level, v.experience), (level as u16, start + reward));
        assert_eq!([v.max_life, v.max_mana, v.max_stamina], [life, mana, stamina]);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn object_spawn_uses_coordinates_only_without_a_room_and_consumes_local_failure() {
    let (mut world, _) = two_players();
    let (x, y) = area_pos(&world, 0);
    let room = world.game.clients[0].room.unwrap();
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let before = act.objects.len();
    let spawn = |class, room| Spawn::Object { class, room, x, y, mode: 0 };
    // A foreign room must win over coordinates that happen to be valid here.
    let foreign = spawn(DEATH_OBJECT, Some(u32::MAX));
    assert!(act45_live::spawn_world_unit(act, &mut world.area, &mut world.game, &foreign, &mut Vec::new(), &mut Vec::new()).is_none());
    assert!(!apply_quest_object_request(act, &mut world.area, &mut world.game, &Request::Spawn(foreign)).unwrap());
    let invalid = Request::Spawn(spawn(-1, Some(room)));
    assert!(apply_quest_object_request(act, &mut world.area, &mut world.game, &invalid).unwrap());
    assert_eq!(act.objects.len(), before);
    let local = Request::Spawn(spawn(DEATH_OBJECT, None));
    assert!(apply_quest_object_request(act, &mut world.area, &mut world.game, &local).unwrap());
    assert_eq!(act.objects.len(), before + 1);
    let object = act.objects.last().unwrap();
    assert_eq!((object.class, act.global_room(object.room), object.position), (DEATH_OBJECT, room as usize, [x, y]));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn summit_party_credit_sees_a_foothills_level_up_in_the_same_frame() {
    use super::NO_PARTY;
    use super::super::relocate;
    use crate::preset_resources::act45::BLOODY_FOOTHILLS;

    let (mut world, _) = summit_party();
    world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
    step(&mut world);
    populate(&mut world, 4, BLOODY_FOOTHILLS);
    let st = &world.area.st;
    let boss = st.units.iter().find(|u| u.kind == UNIT_MONSTER && st.combat.monskill.boss_no.get(&u.id) == Some(&0x2a)).unwrap();
    let (shenk, room, (x, y)) = (boss.guid, boss.room.unwrap(), boss.pos);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room as usize, [x, y])).unwrap().unwrap();
    world.game.clients[1].unit.as_mut().unwrap().experience = world.area.st.rules.experience.line_level(0, 19) - 1;
    world.area.sync_players_in(&world.game);
    populate(&mut world, 4, ARREAT_SUMMIT);
    let altar = world.act_slot(4).world.objects.iter().find(|o| o.shape.operate == operate::ANCIENTS_ALTAR).unwrap().guid;
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, altar)).unwrap().unwrap();
    let summit = &mut world.acts[4].as_mut().unwrap().world;
    act45_live::npc_gossip_with_world(summit, &mut world.area, &mut world.game, 0, altar, 0x4E22);
    world.game.frame += 20;
    host::object_timers(summit, &mut world.area, &mut world.game).unwrap();
    let q = world.area.quests().unwrap();
    let [a, b, last] = q.quest(int::RITE).sp.a5q5.ancient_guid;
    assert_ne!(q.players[0].party, NO_PARTY);
    assert_eq!(q.players[0].party, q.players[1].party);
    assert_eq!(q.players[1].level, Some(BLOODY_FOOTHILLS));
    assert_eq!(q.players[1].char_level, 19);

    // No player owns the final blow. The witness on the Summit can now share credit
    // with an Act V ally who gained level 20 since the last frame update.
    for guid in [a, b, last] {
        if guid == last {
            assert!(world.area.kill_scripted(shenk, 1));
            let scout = world.area.st.units.iter().find(|u| u.client == Some(1)).unwrap();
            assert_eq!(scout.stat(stat::LEVEL), 20);
        }
        let victim = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
        world.area.with_ctx(|ctx| {
            ctx.um(victim).set(stat::HITPOINTS, 0);
            ctx.kill_monster_by(victim, None, true);
        });
    }
    let q = world.area.quests().unwrap();
    for client in 0..2 {
        let p = q.player_by_client(client).unwrap();
        assert!(q.qget(p, real::RITE, qs::COMPLETED) && q.qget(p, real::RITE, qs::JUST_COMPLETED));
        assert!(!q.qget(p, real::RITE, qs::CANNOT_COMPLETE));
        let reward = Request::AncientsExperience { client, amount: 1_400_000 };
        assert_eq!(q.requests.iter().filter(|r| **r == reward).count(), 1);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn final_ancient_awards_live_experience_between_quest_record_and_status() {
    let mut hero = player(1, b"Climber", 0);
    hero.act = 4;
    hero.client.level = 20;
    let (mut world, _) = admit_pair(hero, player(2, b"Observer", 0), COMMITTED_MAP_SEED);
    let start = world.area.st.rules.experience.line_level(0, 19);
    world.game.clients[0].unit.as_mut().unwrap().experience = start;
    world.host_init_level(0, ARREAT_SUMMIT, 0).unwrap();
    step(&mut world);
    let [first, second, last] = awaken_ancients(&mut world);
    for guid in [first, second] {
        assert!(world.area.kill_scripted_with_game(guid, 0, Some(&mut world.game)));
    }

    let before = world.area.st.combat.direct.len();
    let pending = world.game.clients[0].changed_stats.clone();
    assert!(world.area.kill_scripted_with_game(last, 0, Some(&mut world.game)));
    let client = &world.game.clients[0];
    assert!(client.level > 20 && client.unit.unwrap().experience > start);
    assert!(!world.area.quests().unwrap().requests.iter().any(|r| matches!(r, Request::AncientsExperience { .. })));
    // Level-up already records the changed attributes for the frame. The quest
    // must not append a second set or disclose the next experience threshold.
    assert_eq!(client.changed_stats, pending);
    let sent: Vec<_> = world.area.st.combat.direct[before..].iter()
        .filter_map(|(to, packet)| (*to == 0).then_some(packet[0]))
        .collect();
    let record = sent.iter().rposition(|&id| id == 0x28).unwrap();
    let roster = sent.iter().position(|&id| id == 0x75).unwrap();
    let status = sent.iter().position(|&id| id == 0x5D).unwrap();
    assert!(record < roster && roster < status, "{sent:02x?}");
}
