//! Follow the generated Chamber encounter through party credit, Tyrael and a new game.

use std::path::PathBuf;

use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, c2s},
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
};
use d2_save::{save_header::SaveHeader, save_sections::read_quests};

use super::super::{STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, itemtail_tests::messages, relocate};
use super::{
    ConnectionId, LiveWorld, NO_PARTY, Peer, PeerIdentity, STATE_IN_GAME, admit_pair,
    quest_timer_tests::populate, shenk_larzuk_tests::load, step,
};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    data_source::DataSource,
    monster::{ai::{UNIT_MONSTER, UnitId}, live::{Event, combat::MissileEvent, stat}},
    multi_peer::LiveDeparture,
    preset_resources::act1_town::moor_border::room_population::SpawnSource,
    quest::{UnitRef, a5q6, int, qs, real, unit},
    world::generated::{COMMITTED_MAP_SEED, HARROGATH},
};

const EVE: usize = real::EVE as usize;
const COMPLETED: u16 = 1 << qs::COMPLETED;
const CREDIT: u16 = COMPLETED | (1 << qs::JUST_COMPLETED);
const TOLD: u16 = 1 << qs::STEP7;
const RETURNED: u16 = 1 << qs::STEP10;
const MISSED: u16 = 1 << qs::CANNOT_COMPLETE;

fn approach(world: &mut LiveWorld, room: usize, at: [i32; 2]) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    step(world);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn opened_throne_portal_relocates_during_interaction_and_reassigns_next_frame() {
    use crate::quest::Request;

    let mut hero = super::player(1, b"Fighter", 0);
    hero.act = 4;
    hero.quest_record[usize::from(real::ABLE_ACT5)] = COMPLETED;
    let (mut world, [peer, _]) = admit_pair(hero, super::player(2, b"Member", 0), COMMITTED_MAP_SEED);
    populate(&mut world, 4, a5q6::THRONE_OF_DESTRUCTION);
    let map = &world.act_slot(4).world;
    let portal = map.objects.iter().find(|o| o.class == 563 && map.rooms[o.room].level == a5q6::THRONE_OF_DESTRUCTION).unwrap();
    let (guid, room, at) = (portal.guid, map.global_room(portal.room), portal.position);
    approach(&mut world, room, at);
    world.flush(peer, false);
    let enter = ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid }).encode();
    let level = |world: &LiveWorld| world.room_level(world.slots[0].as_ref().unwrap().walker.path.room.unwrap());
    world.apply(peer, &enter);
    assert_eq!(level(&world), Some(a5q6::THRONE_OF_DESTRUCTION));

    let quests = world.area.quests_mut().unwrap();
    a5q6::set_flag_to_opened_stairs(quests);
    // Older travel for the same player still belongs to the normal quest pass.
    let first = quests.requests.len();
    quests.request(Request::InitLevel { client: 0, level: HARROGATH });
    let pending = quests.requests.clone();
    let frame = world.game.frame;
    world.apply(peer, &enter);
    assert_eq!(world.game.frame, frame);
    assert_eq!(level(&world), Some(a5q6::WORLDSTONE_CHAMBER));
    assert_eq!(world.area.quests().unwrap().requests, pending);
    world.area.quests_mut().unwrap().requests.truncate(first);
    let reveal = |m: &ServerMessage| matches!(m, ServerMessage::RoomAdd(r) if i32::from(r.area) == a5q6::WORLDSTONE_CHAMBER);
    assert!(messages(&mut world, peer).iter().any(reveal));
    let landing = world.slots[0].as_ref().unwrap().walker.path.subtile();
    step(&mut world);
    let sent = messages(&mut world, peer);
    assert!(sent.iter().any(reveal));
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::Reassign(r)
        if r.unit_type == 0 && r.unit_id == 1 && [r.x, r.y] == landing && r.reassign == 1)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn throne_missile_expiry_places_the_super_unique_and_its_pack() {
    use crate::monster::live::combat::{MissileArgs, mon_skill, summon::montype};

    let mut hero = super::player(1, b"Fighter", 0);
    hero.act = 4;
    hero.quest_record[usize::from(real::ABLE_ACT5)] = COMPLETED;
    let (mut world, _) = admit_pair(hero, super::player(2, b"Member", 0), COMMITTED_MAP_SEED);
    populate(&mut world, 4, a5q6::THRONE_OF_DESTRUCTION);
    let throne = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 543).unwrap();
    let (owner, room, (x, y)) = (throne.id, throne.room.unwrap(), throne.pos);
    approach(&mut world, room as usize, [x, y]);

    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let uniques = archives.read_gameplay(r"data\global\excel\superuniques.bin").unwrap().unwrap().bytes;
    let row = uniques[4..].chunks_exact(0x34)
        .position(|r| i32::from_le_bytes(r[8..12].try_into().unwrap()) == 61).expect("first throne wave");
    let preset = world.act_slot(4).world.population.monstats_len() + row;
    mon_skill::add_skill(&mut world.area.st, owner, 286, 1);
    world.area.st.combat.monskill.param1.insert((owner, 286), preset as i32);
    // Expire at the destination with no active cast. Only the skill holds the preset.
    let at = (x, y + 13);
    let args = MissileArgs {
        id: 550, skill: 286, level: 1, origin: Some(at), aim: at, activate: None, flag2: false,
        quantity: -1, velocity: Some(0), frames: Some(1), sub_loop: None,
    };
    world.area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    let first = world.area.st.units.len();
    step(&mut world);
    let pack = &world.area.st.units[first..];
    let boss = pack.iter().find(|u| u.class_id == 62).expect("first wave leader");
    assert_ne!(world.area.monster_type_flags(boss.id) & montype::SUPERUNIQUE, 0);
    assert_eq!(world.room_level(boss.room.unwrap() as usize), Some(a5q6::THRONE_OF_DESTRUCTION));
    assert!(pack.iter().any(|u| u.class_id == 23 && world.area.monster_type_flags(u.id) & montype::MINION != 0));
}

fn enter_chamber(world: &mut LiveWorld, hero: Peer, ally: Peer) -> (UnitId, u32) {
    world.apply(hero, &ClientMessage::Party(c2s::Party { action: 6, player_id: 2 }).encode());
    world.apply(ally, &ClientMessage::Party(c2s::Party { action: 8, player_id: 1 }).encode());
    populate(world, 4, a5q6::WORLDSTONE_CHAMBER);
    let mut bosses = world.area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 544);
    let boss = bosses.next().expect("Baal in the generated Worldstone Chamber");
    assert!(bosses.next().is_none());
    let (victim, guid, room, (x, y)) = (boss.id, boss.guid, boss.room.unwrap(), boss.pos);
    let preset = world.act_slot(4).world.population.units.iter().filter(|u| u.guid as u32 == guid)
        .find_map(|u| u.monster.as_ref()).unwrap();
    assert_eq!(preset.source, SpawnSource::Preset);
    assert_eq!(world.room_level(room as usize), Some(a5q6::WORLDSTONE_CHAMBER));
    let target = UnitRef { unit_type: unit::MONSTER, guid };
    assert_eq!(world.area.quests().unwrap().attached[&target], [int::EVE]);
    approach(world, room as usize, [x, y]);
    let q = world.area.quests().unwrap();
    assert_eq!(q.players[0].level, Some(a5q6::WORLDSTONE_CHAMBER));
    assert_ne!(q.players[0].party, NO_PARTY);
    assert_eq!(q.players[1].party, q.players[0].party);
    assert_eq!(q.players[1].level, Some(HARROGATH));
    (victim, guid)
}

fn defeat_baal(world: &mut LiveWorld, [hero, ally, observer]: [Peer; 3]) {
    let (victim, guid) = enter_chamber(world, hero, ally);
    let q = world.area.quests().unwrap();
    assert_eq!(q.players[2].party, NO_PARTY);
    assert_eq!(q.players[2].level, Some(HARROGATH));
    assert_eq!([0, 1, 2].map(|p| q.rec(p)[EVE]), [0; 3]);
    assert!(world.area.st.units.iter().all(|u| u.kind != UNIT_MONSTER || u.class_id != a5q6::TYRAEL));

    // Keep the normal attack, hit roll and death dispatch, shortening the fight to one hit.
    let boss = &mut world.area.st.units[victim as usize];
    boss.set(stat::HITPOINTS, 1 << 8);
    boss.set(stat::HPREGEN, 0);
    boss.set(stat::TOBLOCK, 0);
    let fighter = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
    fighter.set(stat::TOHIT, 10_000);
    fighter.set(stat::MINDAMAGE, 1000);
    fighter.set(stat::MAXDAMAGE, 1000);
    let player = fighter.id;
    let attack = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Unit { unit_type: UNIT_MONSTER, unit_id: guid },
    }).encode();
    for frame in 0..120 {
        if frame % 20 == 0 {
            world.apply(hero, &attack);
        }
        step(world);
        if world.area.st.units[victim as usize].dead() {
            break;
        }
    }
    let st = &world.area.st;
    assert!(st.events.iter().any(|e| matches!(e, Event::Hit { attacker, victim: id, damage, result, .. }
        if *attacker == player && *id == victim && *damage > 0 && *result & 3 == 3)), "lethal melee hit on Baal");
    assert!(st.events.iter().any(|e| matches!(e, Event::Kill { killer, victim: id, .. } if *killer == player && *id == victim)));
    assert_eq!(st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { owner, missile: 625, .. }
        if *owner == victim)).count(), 1);
    let q = world.area.quests().unwrap();
    let eve = q.quest(int::EVE);
    assert_eq!((eve.state, eve.sp.a5q6.players_in_worldstone), (5, 1));
    assert_eq!(eve.sp.a5q6.kill_room, st.units[victim as usize].room);
    assert_eq!([0, 1, 2].map(|p| q.rec(p)[EVE]), [CREDIT, CREDIT, MISSED]);
    for peer in [hero, ally, observer] {
        let alerts = messages(world, peer).into_iter().filter(|m| matches!(m, ServerMessage::QuestItemState(s)
            if (s.quest, s.flags) == (int::EVE, 2))).count();
        assert_eq!(alerts, usize::from(peer != observer), "{peer:?}");
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn baal_drops_one_pile_per_chamber_finisher_before_the_death_effect() {
    use crate::{item::generate::stat::GOLD, monster::live::combat::summon::uflag, quest::{Request, code}};

    let mut fighter = super::player(1, b"Fighter", 0);
    let mut member = super::player(2, b"Member", 0);
    for player in [&mut fighter, &mut member] {
        player.act = 4;
        player.quest_record[usize::from(real::ABLE_ACT5)] = COMPLETED;
    }
    let (mut world, [hero, ally]) = admit_pair(fighter, member, COMMITTED_MAP_SEED);
    let (victim, _) = enter_chamber(&mut world, hero, ally);
    let killer = world.player_unit_id(0).unwrap();
    // Isolate the quest reward from ordinary treasure without skipping the lethal hit.
    world.area.st.combat.summon.set_flag(victim, uflag::NOTC, true);
    world.area.st.units[victim as usize].set(stat::HITPOINTS, 1 << 8);
    let before = world.area.st.loot.as_ref().unwrap().items.len();
    let mut game = world.rng.game();
    let mut quest = world.area.quests().unwrap().seed.clone();
    let amount = quest.roll_range(1500, 3000);
    world.area.hit_quest_monster(killer, victim, 10_000 << 8);

    let q = world.area.quests().unwrap();
    assert_eq!([0, 1].map(|p| q.rec(p)[EVE]), [CREDIT; 2]);
    assert_eq!(q.seed, quest);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::DropGold { .. })));
    let [pile] = &world.area.st.loot.as_ref().unwrap().items[before..] else { panic!("expected one Chamber pile") };
    assert_eq!((pile.item.code, pile.item.stat(GOLD)), (code(b"gld "), amount));
    assert_eq!((pile.item.init_seed, pile.item.mod_seed), (game.draw(), game.draw()));
    assert!(world.area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { owner, missile: 625, .. } if *owner == victim)));
    game.draw();
    assert_eq!(world.rng.game(), game);
}

fn open_exit(world: &mut LiveWorld, hero: Peer) -> u32 {
    use ServerMessage::{AddState, AssignNpc, NpcStop};
    use crate::monster::live::combat::missile_extra::ExtraMissileEvent;

    let row = world.act_slot(4).world.combat.missiles[625];
    let mut frames = 0..=(row.range + row.lev_range);
    assert!(frames.any(|_| {
        step(world);
        world.area.st.combat.extra.log.iter().any(|e| matches!(e,
            ExtraMissileEvent::SpawnTyrael { frame, eve_active: true, .. } if *frame == world.game.frame
        ))
    }));
    let updates = messages(world, hero);
    assert!(!updates.iter().any(|m| matches!(m, ServerMessage::Cinematic(_))));
    // Let the remaining effect run to catch a second arrival.
    for _ in frames {
        step(world);
    }
    let mut arrivals = world.area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == a5q6::TYRAEL);
    let npc = arrivals.next().expect("Tyrael after Baal's death effect");
    assert!(arrivals.next().is_none());
    let (unit_id, room, (x, y)) = (npc.guid, npc.room.unwrap() as usize, npc.pos);
    assert!(updates.windows(3).any(|w| matches!(w,
        [AssignNpc(npc), AddState(state), NpcStop(stop)]
            if [npc.unit_id, state.unit_id, stop.unit_id] == [unit_id; 3]
    )), "Tyrael must be assigned in the death effect's arrival frame");
    assert_eq!(world.room_level(room), Some(a5q6::WORLDSTONE_CHAMBER));
    approach(world, room, [x, y]);
    assert!(!messages(world, hero).iter().any(|m| matches!(m, ServerMessage::Cinematic(_))));
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert!(messages(world, hero).iter().any(|m| matches!(m, ServerMessage::NpcInfo(info)
        if info.unit_id == unit_id && info.entries.iter().any(|e| e.menu == 0 && e.string_id == 0x4ecf))));
    world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), Some(1));
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: unit_id, message: 0x4ecf }).encode());
    assert_eq!(world.area.quests().unwrap().rec(0)[EVE], CREDIT | TOLD);
    assert!(world.act_slot(4).world.objects.iter().all(|o| o.class != a5q6::LAST_PORTAL));
    world.apply(hero, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), None);
    let map = &world.act_slot(4).world;
    let mut exits = map.objects.iter().filter(|o| o.class == a5q6::LAST_PORTAL);
    let exit = exits.next().expect("Tyrael's exit on deactivation");
    assert!(exits.next().is_none());
    assert_eq!((exit.shape.init, exit.shape.operate, exit.mode), (77, 72, 1));
    assert_eq!(map.rooms[exit.room].level, a5q6::WORLDSTONE_CHAMBER);
    let (guid, room, at) = (exit.guid, map.global_room(exit.room), exit.position);
    approach(world, room, at);
    guid
}

fn checkpoint(world: &mut LiveWorld, peers: [Peer; 3], operator_word: u16) {
    let saves = world.take_save_file_request().expect("open game checkpoint");
    assert_eq!(saves.len(), 3);
    for (peer, word) in peers.into_iter().zip([operator_word, CREDIT, MISSED]) {
        let (_, save) = saves.iter().find(|(p, _)| *p == peer).unwrap();
        assert_eq!(save.progression, if peer == peers[2] { 0 } else { 5 });
        let (difficulty, bank) = save.quests.unwrap();
        assert_eq!((difficulty, bank[EVE]), (0, word), "{peer:?}");
    }
    assert!(world.take_save_file_request().is_none());
}

fn leave(world: &mut LiveWorld, peer: Peer, mut admission: CharacterAdmission, word: u16) -> Vec<u8> {
    world.depart(peer, LiveDeparture::Left);
    admission.set_live_save(world.save_state(peer));
    let bytes = admission.network_save().unwrap().unwrap();
    assert_eq!(SaveHeader::parse(&bytes).unwrap().progression, 5);
    assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[EVE]), [word, 0, 0]);
    bytes
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn generated_baal_credits_the_party_and_only_the_operator_returns_through_tyraels_exit() {
    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let prepare = |name, guid| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [(STAT_LEVEL, 40), (STAT_HITPOINTS, 1000 << 8), (STAT_MAXHP, 1000 << 8)];
        let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
        let (admission, mut player) = load(&tables, name, guid, &bytes, 0);
        player.act = 4;
        player.quest_record[usize::from(real::ABLE_ACT5)] = COMPLETED;
        (admission, player)
    };
    let (first, fighter) = prepare("Fighter", 1);
    let (second, member) = prepare("Member", 2);
    let (_, witness) = prepare("Observer", 3);
    let (mut world, [hero, ally]) = admit_pair(fighter, member, COMMITTED_MAP_SEED);
    let observer = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    world.admit(observer, witness.client.clone(), &witness, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    world.set_open_host(true);
    let peers = [hero, ally, observer];
    defeat_baal(&mut world, peers);
    checkpoint(&mut world, peers, CREDIT);
    let unit_id = open_exit(&mut world, hero);
    world.flush(hero, false);
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: u32::from(unit::OBJECT), unit_id }).encode());
    checkpoint(&mut world, peers, CREDIT | TOLD);
    let landing = world.slots[0].as_ref().unwrap().walker.path.subtile();
    let room = world.game.clients[0].current_unit_room().unwrap();
    assert_eq!(world.room_level(room as usize), Some(HARROGATH));
    step(&mut world);
    let q = world.area.quests().unwrap();
    assert_eq!([0, 1, 2].map(|p| q.rec(p)[EVE]), [CREDIT | TOLD | RETURNED, CREDIT, MISSED]);
    for (client, peer) in peers.into_iter().enumerate() {
        let sent = messages(&mut world, peer);
        if client == 0 {
            let movie = sent.iter().position(|m| matches!(m, ServerMessage::Cinematic(_))).unwrap();
            assert!(sent[..movie].iter().any(|m| matches!(m, ServerMessage::RoomAdd(r) if i32::from(r.area) == HARROGATH)));
            assert!(sent[movie + 1..].iter().any(|m| matches!(m, ServerMessage::Reassign(r)
                if r.unit_type == 0 && r.unit_id == 1 && [r.x, r.y] == landing && r.reassign == 1)));
        }
        let movies: Vec<_> = sent.into_iter().filter_map(|m| match m {
            ServerMessage::Cinematic(c) => Some(c.cinematic),
            _ => None,
        }).collect();
        assert_eq!(movies, if client == 0 { vec![7] } else { vec![] });
        assert_eq!(world.is_cutscene_pending(client), client == 0);
    }
    let ack = ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode();
    world.apply(ally, &ack);
    assert!(world.is_cutscene_pending(0) && world.is_trade_busy(0));
    world.apply(hero, &ack);
    assert!(!world.is_cutscene_pending(0) && !world.is_trade_busy(0));
    let hero_save = leave(&mut world, hero, first, CREDIT | TOLD | RETURNED);
    let ally_save = leave(&mut world, ally, second, CREDIT);
    drop(world);

    // The ally starts the next game without having used the portal. The fighter joins later.
    let (first, member) = load(&tables, "Member", 1, &ally_save, 0);
    let (second, fighter) = load(&tables, "Fighter", 2, &hero_save, 0);
    assert_eq!(member.quest_record[EVE], COMPLETED);
    assert_eq!(fighter.quest_record[EVE], COMPLETED | TOLD | RETURNED);
    let (mut world, [host, guest]) = admit_pair(member, fighter, COMMITTED_MAP_SEED);
    // Only the host gets a fresh status request. Both titles persist in the next saves.
    for (peer, mut admission, status, word) in [
        (host, first, 5, COMPLETED | RETURNED),
        (guest, second, 0, COMPLETED | TOLD | RETURNED),
    ] {
        let save = world.save_state(peer);
        assert_eq!(save.progression, status);
        admission.set_live_save(save);
        let bytes = admission.network_save().unwrap().unwrap();
        assert_eq!(SaveHeader::parse(&bytes).unwrap().progression, 5);
        assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[EVE]), [word, 0, 0]);
    }
}
