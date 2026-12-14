//! A door kill frees the captives. Their next sighting of a player determines who earns the runes.

use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, c2s},
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
};
use d2_save::save_sections::read_quests;

use super::super::{STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, itemtail_tests::messages, relocate};
use super::{
    ConnectionId, LiveWorld, NO_PARTY, Peer, PeerIdentity, STATE_IN_GAME, admit_pair, area_pos, player,
    quest_timer_tests::populate, shenk_larzuk_tests::load, step,
};
use crate::{
    item::item_save_replenish_tests::installed,
    monster::{ai::{UNIT_MONSTER, UnitId, mode}, live::{Event, stat}},
    multi_peer::LiveDeparture,
    preset_resources::{
        act1_town::moor_border::room_population::{MONSTER, OBJECT, PRISON_DOOR, SpawnSource},
        act45::FRIGID_HIGHLANDS,
    },
    quest::{UnitRef, a5q2, code, int, qs, real, unit},
    world::generated::{COMMITTED_MAP_SEED, HARROGATH},
};

const RESCUE: u8 = real::RESCUE;
const CLAIM: u16 = 0x4e8e;
const RUNES: [u32; 3] = [code(b"r07 "), code(b"r08 "), code(b"r09 ")];

fn rescue(world: &LiveWorld) -> &a5q2::Data {
    &world.area.quests().unwrap().quest(int::RESCUE).sp.a5q2
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn barricade_presets_place_and_release_their_collision_objects() {
    let mut hero = player(1, b"Hero", 0);
    hero.act = 4;
    hero.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    let (mut world, _) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    populate(&mut world, 4, FRIGID_HIGHLANDS);

    for (class, blocker, size) in [(432, 571, [5, 2]), (433, 572, [2, 5])] {
        let act = &world.act_slot(4).world;
        let units = &act.population.units;
        let index = units.iter().position(|u| {
            u.kind == MONSTER && u.class == class && act.rooms[u.room].level == FRIGID_HIGHLANDS
        }).expect("generated barricade");
        let door = &units[index];
        let object = &units[index + 1];
        assert_eq!((object.kind, object.class, object.mode), (OBJECT, blocker, 0));
        assert_eq!((object.room, object.position), (door.room, door.position));
        assert!(door.resurrect && !object.resurrect);
        let guid = object.guid as u32;
        let live = act.object(guid).unwrap();
        assert_eq!(live.shape.size, size);
        let (x, y, sx, sy, mask) = live.stamp.unwrap();
        let room = Some(act.global_room(live.room));
        let victim = door.guid as u32;
        assert_ne!(world.area.map().cell(room, x, y).unwrap() & mask, 0);
        assert!(world.area.kill_scripted(victim, 0));
        assert_eq!(world.area.map().check_vector(room, x, y, sx, sy, mask), 0);
        step(&mut world);
        let broken = world.act_slot(4).world.object(guid).unwrap();
        assert_eq!((broken.mode, broken.stamp), (2, None));
    }
}

struct Pen {
    door: UnitId,
    room: usize,
    marker: [i32; 2],
    prisoners: Vec<u32>,
}

fn generated_pens(world: &LiveWorld) -> [Pen; 3] {
    let act = &world.act_slot(4).world;
    let q = world.area.quests().unwrap();
    let data = rescue(world);
    assert_eq!(data.group_spawned, [true; 3]);
    assert_eq!(data.group_complete, [false; 3]);
    let mut doors: Vec<_> = world.area.st.units.iter().filter(|u| {
        u.kind == UNIT_MONSTER && u.class_id == PRISON_DOOR
            && u.room.is_some_and(|r| world.room_level(r as usize) == Some(FRIGID_HIGHLANDS))
    }).collect();
    assert_eq!(doors.len(), 3);
    std::array::from_fn(|group| {
        let (x, y) = data.barricade_pos[group];
        let marker = act.objects.iter().find(|o| o.shape.init == 62 && o.position == [x, y]
            && act.rooms[o.room].level == FRIGID_HIGHLANDS).expect("generated prisoner marker");
        // Tile and object population need not visit the pens in the same order.
        let nearest = (0..doors.len()).min_by_key(|&i| {
            let (dx, dy) = doors[i].pos;
            (dx - x).abs() + (dy - y).abs()
        }).unwrap();
        let door = doors.swap_remove(nearest);
        let preset = act.population.units.iter().find(|u| u.kind == MONSTER && u.guid as u32 == door.guid).unwrap();
        assert_eq!(preset.monster.as_ref().unwrap().source, SpawnSource::Preset);
        assert_eq!(door.mode, mode::NEUTRAL);
        let prisoners: Vec<_> = data.prisoner_guids[group * 5..group * 5 + 5].iter().flatten().copied().collect();
        assert!(!prisoners.is_empty());
        for &guid in &prisoners {
            let man = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
            assert_eq!(man.class_id, a5q2::PRISONER);
            assert_eq!(world.area.st.class_rules(man.id).ai.ai, 131);
        }
        for guid in std::iter::once(door.guid).chain(prisoners.iter().copied()) {
            assert!(q.attached[&UnitRef { unit_type: unit::MONSTER, guid }].contains(&int::RESCUE));
        }
        Pen { door: door.id, room: act.global_room(marker.room), marker: marker.position, prisoners }
    })
}

fn place(world: &mut LiveWorld, client: usize, room: usize, at: [i32; 2]) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, client, room, at)).unwrap().unwrap();
}

fn break_door(world: &mut LiveWorld, fighter: Peer, victim: UnitId) {
    let door = &world.area.st.units[victim as usize];
    let (guid, room, (x, y)) = (door.guid, door.room.unwrap(), door.pos);
    place(world, 0, room as usize, [x + 2, y]);
    step(world);
    let attacker = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
    attacker.set(stat::TOHIT, 10_000);
    attacker.set(stat::MINDAMAGE, 10_000);
    attacker.set(stat::MAXDAMAGE, 10_000);
    let player = attacker.id;
    let attack = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit { unit_type: UNIT_MONSTER, unit_id: guid },
        stand: false,
    }).encode();
    for frame in 0..120 {
        if frame % 20 == 0 {
            world.apply(fighter, &attack);
        }
        step(world);
        if world.area.st.units[victim as usize].dead() {
            break;
        }
    }
    let events = &world.area.st.events;
    assert!(events.iter().any(|e| matches!(e, Event::Hit { attacker, victim: id, damage, result, .. }
        if *attacker == player && *id == victim && *damage > 0 && *result & 3 == 3)), "lethal hit on door {guid} at ({x}, {y})");
    assert!(events.iter().any(|e| matches!(e, Event::Kill { killer, victim: id, .. } if *killer == player && *id == victim)));
}

fn rescue_updates(world: &mut LiveWorld, peer: Peer) -> Vec<(u8, u8, u16)> {
    messages(world, peer).into_iter().filter_map(|m| match m {
        ServerMessage::QuestItemState(s) if s.quest == int::RESCUE => Some((s.flags, s.state, s.value)),
        _ => None,
    }).collect()
}

fn check_log(world: &mut LiveWorld, peer: Peer, state: u8, remaining: u16) {
    world.apply(peer, &ClientMessage::QuestLog(c2s::QuestLog {}).encode());
    let sent = messages(world, peer);
    let [ServerMessage::QuestInfo(_), ServerMessage::QuestSpecial(special), ServerMessage::QuestLog(log)] = sent.as_slice()
        else { panic!("expected quest record, counter and log, got {sent:?}") };
    assert_eq!(special.quest, 1);
    assert_eq!(special.payload[4..6], remaining.to_le_bytes());
    assert_eq!(log.quests[usize::from(RESCUE)], state);
}

// Inject a loss through the live monster death path without giving a player kill credit.
fn lose_prisoner(world: &mut LiveWorld, guid: u32) {
    let man = world.area.st.units.iter_mut().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
    assert!(!man.dead());
    man.set(stat::HITPOINTS, 0);
    let id = man.id;
    world.area.with_ctx(|ctx| ctx.kill_monster_by(id, None, true));
    assert!(world.area.st.units[id as usize].dead());
}

fn rescue_groups(world: &mut LiveWorld, fighter: Peer, observer: Peer, losses: usize) -> usize {
    let town = world.game.clients[0].room.unwrap() as usize;
    let (x, y) = area_pos(world, 0);
    populate(world, 4, FRIGID_HIGHLANDS);
    let mut pens = generated_pens(world);
    let total = pens.iter().map(|p| p.prisoners.len()).sum::<usize>();
    assert_eq!(rescue(world).total_prisoners, total as i32);
    assert_eq!(rescue_updates(world, observer), [(0, 1, 15)]);
    check_log(world, observer, 1, total as u16);
    // Keep at least one living prisoner at each door to trigger all three AI decisions.
    let mut left = losses;
    for pen in &mut pens {
        let count = left.min(pen.prisoners.len() - 1);
        for guid in pen.prisoners.drain(..count) {
            lose_prisoner(world, guid);
        }
        left -= count;
    }
    assert_eq!(left, 0);
    assert_eq!(rescue(world).killed_by_monsters, losses as i32);
    let mut freed = Vec::new();
    for (group, pen) in pens.into_iter().enumerate() {
        break_door(world, fighter, pen.door);
        freed.extend(pen.prisoners);
        freed.sort_unstable();
        let data = rescue(world);
        let mut counted = data.wussie_guids.clone();
        counted.sort_unstable();
        let door = &world.area.st.units[pen.door as usize];
        assert_eq!(counted, freed, "group {group} at {:?}, door at {:?}", pen.marker, door.pos);
        assert_eq!(data.freed, freed.len() as i32);
        assert!(!data.group_complete[group] && data.portal_guid[group].is_none());
        let q = world.area.quests().unwrap();
        assert!((0..3).all(|p| !q.qget(p, RESCUE, qs::REWARD_AWAITS)));
        assert!((0..3).all(|p| !q.qget(p, RESCUE, qs::CANNOT_COMPLETE)));
        world.flush(observer, false);

        // Exchange the two players during the death animation. Only the rescuer will be
        // within the prisoners' scan when the door reaches its final broken mode.
        place(world, 1, pen.room, pen.marker);
        place(world, 0, town, [x, y]);
        for _ in 0..100 {
            step(world);
            if rescue(world).group_complete[group] {
                break;
            }
        }
        let door = &world.area.st.units[pen.door as usize];
        assert_eq!(door.mode, mode::DEAD, "group {group} door at {:?}", door.pos);
        let data = rescue(world);
        assert!(data.group_complete[group], "prisoners at {:?} did not respond to door at {:?}", pen.marker, door.pos);
        let act = &world.act_slot(4).world;
        let portal = act.object(data.portal_guid[group].expect("prisoner escape portal")).unwrap();
        assert_eq!((portal.class, portal.position), (0xbd, [door.pos.0 + 2, door.pos.1]));
        assert_eq!(act.room_at(portal.position), Some(portal.room));
        // The portal initializer and the rescue callback each arm the same timer once.
        let deadlines: Vec<_> = act.object_events.iter()
            .filter(|e| e.guid == portal.guid && e.kind == 7)
            .map(|e| e.at)
            .collect();
        assert_eq!(portal.shape.init, 61);
        assert_eq!(deadlines, [act.frame + 25; 2]);
        let q = world.area.quests().unwrap();
        assert_eq!([0, 1, 2].map(|p| q.players[p].level), [Some(HARROGATH), Some(FRIGID_HIGHLANDS), Some(HARROGATH)]);
        assert_eq!([0, 1, 2].map(|p| q.qget(p, RESCUE, qs::STEP4)), [false, true, false]);
        let remaining = (total - losses - freed.len()) as u16;
        let (flags, state) = match group {
            0 | 1 => (0x20, 2),
            _ if freed.len() >= 12 => (0, 3),
            _ => (0, 0xc),
        };
        // A prisoner who thinks during the death animation can still prompt for help.
        let updates = rescue_updates(world, observer);
        let progress = updates.strip_prefix(&[(0, 5, remaining)]).unwrap_or(&updates);
        assert_eq!(progress, [(flags, state, remaining)]);
        check_log(world, observer, state, remaining);
    }
    assert_eq!(total, freed.len() + losses);
    if losses == 4 {
        // Below twelve survivors the last door locks everyone out without the fifth-loss broadcast.
        let q = world.area.quests().unwrap();
        for p in 0..3 {
            assert!(q.qget(p, RESCUE, qs::CANNOT_COMPLETE));
            assert!(!q.qget(p, RESCUE, qs::JUST_COMPLETED) && !q.done(p, RESCUE));
        }
        return 0;
    }
    let (tier, count) = match freed.len() {
        15 => (qs::STEP5, 3),
        14 => (qs::STEP6, 2),
        12 | 13 => (qs::STEP7, 1),
        n => panic!("expected a rescuable population, got {n}"),
    };
    let q = world.area.quests().unwrap();
    assert_eq!(q.players[0].party, NO_PARTY);
    assert_ne!(q.players[1].party, NO_PARTY);
    assert_eq!(q.players[1].party, q.players[2].party);
    for p in 0..3 {
        assert_eq!(q.qget(p, RESCUE, qs::JUST_COMPLETED), p != 0);
        assert_eq!(q.qget(p, RESCUE, qs::REWARD_AWAITS), p != 0);
        assert_eq!(q.qget(p, RESCUE, qs::CANNOT_COMPLETE), p == 0);
        for flag in [qs::STEP5, qs::STEP6, qs::STEP7] {
            assert_eq!(q.qget(p, RESCUE, flag), p != 0 && flag == tier);
        }
    }
    count
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn generated_highlands_rescue_credits_the_selected_party_and_saves_qual_kehk_runes() {
    rescue_route(0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn four_losses_fail_at_the_last_highlands_door_without_a_rune_claim() {
    rescue_route(4);
}

fn rescue_route(losses: usize) {
    let (_, tables) = installed();
    let empty = tables.empty_save("Rescuer", 0, true).unwrap();
    let stats = [(STAT_LEVEL, 32), (STAT_HITPOINTS, 5000 << 8), (STAT_MAXHP, 5000 << 8)];
    let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
    let (mut admission, mut rescuer) = load(&tables, "Rescuer", 2, &bytes, 0);
    let mut fighter = player(1, b"Fighter", 0);
    let mut ally = player(3, b"Town", 0);
    for p in [&mut fighter, &mut rescuer, &mut ally] {
        p.act = 4;
        p.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    }
    fighter.client.level = 32;
    let vitals = fighter.client.unit.as_mut().unwrap();
    vitals.hitpoints = 5000 << 8;
    vitals.max_life = vitals.hitpoints;
    let (mut world, [fighter, hero]) = admit_pair(fighter, rescuer, COMMITTED_MAP_SEED);
    let town = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(town, ally.client.clone(), &ally, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    step(&mut world);
    world.apply(hero, &ClientMessage::Party(c2s::Party { action: 6, player_id: 3 }).encode());
    world.apply(town, &ClientMessage::Party(c2s::Party { action: 8, player_id: 2 }).encode());
    populate(&mut world, 4, HARROGATH);
    let count = rescue_groups(&mut world, fighter, town, losses);

    let npc = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x203).expect("Qual-Kehk");
    let (unit_id, room, (x, y)) = (npc.guid, npc.room.unwrap(), npc.pos);
    place(&mut world, 1, room as usize, [x, y]);
    step(&mut world);
    world.flush(hero, false);
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    let greeting = messages(&mut world, hero);
    let info = greeting.iter().find_map(|m| match m {
        ServerMessage::NpcInfo(info) if info.unit_id == unit_id => Some(info),
        _ => None,
    }).expect("Qual-Kehk greeting");
    assert_eq!(info.entries.iter().any(|e| e.menu == 0 && e.string_id == CLAIM), count > 0);
    let frame = world.game.frame;
    let word = if count == 0 {
        let word = world.area.quests().unwrap().rec(1)[usize::from(RESCUE)];
        assert_ne!(word & (1 << qs::STEP4), 0);
        assert_ne!(word & (1 << qs::CANNOT_COMPLETE), 0);
        word
    } else {
        world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
        assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 1), Some(1));
        assert!(world.area.st.loot.as_mut().unwrap().inventory(1).items.is_empty());
        world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: unit_id, message: u32::from(CLAIM) }).encode());
        assert_eq!(rescue_updates(&mut world, hero), [(2, 0, 0)]);
        let q = world.area.quests().unwrap();
        let claimed = (1 << qs::COMPLETED) | (1 << qs::JUST_COMPLETED);
        assert_eq!(q.rec(1)[RESCUE as usize], claimed);
        assert!(q.qget(2, RESCUE, qs::REWARD_AWAITS) && !q.qget(2, RESCUE, qs::COMPLETED));
        claimed
    };
    let loot = world.area.st.loot.as_mut().unwrap();
    assert_eq!(loot.inventory(1).items.iter().map(|i| i.code).collect::<Vec<_>>(), RUNES[..count]);
    assert!(loot.inventory(2).items.is_empty());
    world.depart(hero, LiveDeparture::Left);
    assert_eq!(world.game.frame, frame);
    admission.set_live_save(world.save_state(hero));
    let bytes = admission.network_save().unwrap().unwrap();
    assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[RESCUE as usize]), [word, 0, 0]);
    let (_, items) = tables.player_items(&bytes).unwrap();
    assert_eq!(items.iter().map(|i| code(&i.code)).collect::<Vec<_>>(), RUNES[..count]);

    // Save loading clears game-local outcomes. The join callback also clears the rescue step.
    let (_, returning) = load(&tables, "Rescuer", 4, &bytes, 0);
    let restored = word & !((1 << qs::CANNOT_COMPLETE) | (1 << qs::JUST_COMPLETED));
    assert_eq!(returning.quest_record[RESCUE as usize], restored);
    let guest = Peer { identity: PeerIdentity(4), connection: ConnectionId(4) };
    world.admit(guest, returning.client.clone(), &returning, &[], None, &|_, _, _| Ok(())).unwrap();
    let client = world.index(guest).unwrap();
    let q = world.area.quests().unwrap();
    let p = q.player_by_client(client).unwrap();
    assert_eq!(q.rec(p)[RESCUE as usize], restored & !(1 << qs::STEP4));
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(client);
    assert_eq!(inventory.items.iter().map(|i| i.code).collect::<Vec<_>>(), RUNES[..count]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn fifth_highlands_loss_broadcasts_remaining_then_locks_out_once() {
    let mut host = player(1, b"Host", 0);
    let mut ally = player(2, b"Town", 0);
    for p in [&mut host, &mut ally] {
        p.act = 4;
        p.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    }
    let (mut world, peers) = admit_pair(host, ally, COMMITTED_MAP_SEED);
    populate(&mut world, 4, FRIGID_HIGHLANDS);
    let men: Vec<_> = generated_pens(&world).into_iter().flat_map(|pen| pen.prisoners).collect();
    for peer in peers {
        assert_eq!(rescue_updates(&mut world, peer), [(0, 1, 15)]);
    }
    for &guid in &men[..4] {
        lose_prisoner(&mut world, guid);
    }
    step(&mut world);
    let total = men.len() as u16;
    for peer in peers {
        assert!(rescue_updates(&mut world, peer).is_empty());
        check_log(&mut world, peer, 1, total - 4);
    }
    lose_prisoner(&mut world, men[4]);
    step(&mut world);
    let q = world.area.quests().unwrap();
    assert_eq!(q.quest(int::RESCUE).prev, 0xc);
    for p in 0..2 {
        assert!(q.qget(p, RESCUE, qs::CANNOT_COMPLETE));
        assert!(!q.qget(p, RESCUE, qs::JUST_COMPLETED) && !q.done(p, RESCUE));
    }
    for peer in peers {
        assert_eq!(rescue_updates(&mut world, peer), [(0, 0xc, total - 5), (0, 0xc, 0)]);
        check_log(&mut world, peer, 0xc, total - 5);
    }
    lose_prisoner(&mut world, men[5]);
    step(&mut world);
    for peer in peers {
        assert!(rescue_updates(&mut world, peer).is_empty());
        check_log(&mut world, peer, 0xc, total - 6);
    }
}
