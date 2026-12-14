//! A party member in Harrogath can save Shenk's reward and spend it once in a later game.

use std::{num::NonZeroU32, path::PathBuf};

use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, c2s},
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
};
use d2_save::save_sections::read_quests;

use super::super::{LiveSave, STAT_HITPOINTS, STAT_LEVEL, STAT_MAXHP, itemtail_tests::messages, relocate};
use super::{LivePlayer, LiveWorld, NO_PARTY, Peer, admit_pair, quest_timer_tests::populate, step};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    data_source::DataSource,
    item::{
        generate::{PAGE_NONE, flag, mode, stat as item_stat},
        item_save_replenish_tests::make_item,
        pickup::PAGE_INVENTORY,
    },
    monster::{ai::UNIT_MONSTER, live::{Event, stat}},
    multi_peer::LiveDeparture,
    npc::store,
    preset_resources::{act1_town::moor_border::room_population::SpawnSource, act45::BLOODY_FOOTHILLS},
    quest::{UnitRef, code, int, qs, real, unit},
    save_transfer::UploadGameSpec,
    session::ApplicationLoad,
    world::generated::{COMMITTED_MAP_SEED, HARROGATH},
};

const SIEGE: usize = real::SIEGE as usize;
const EARNED: u16 = (1 << qs::REWARD_AWAITS) | (1 << qs::JUST_COMPLETED);
const SAVED_REWARD: u16 = (1 << qs::REWARD_AWAITS) | (1 << qs::FINISHED_PREVIOUS);
const CLAIMED: u16 = (1 << qs::COMPLETED) | (1 << qs::STEP5) | (1 << qs::FINISHED_PREVIOUS);

pub(super) fn load(tables: &PreparedCharacterTables, name: &str, guid: u32, bytes: &[u8], difficulty: u8) -> (CharacterAdmission, LivePlayer) {
    let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(bytes, &spec, tables).unwrap().unwrap();
    let id = NonZeroU32::new(guid).unwrap();
    if let ApplicationLoad::Refused(error) = admission.load_for_peer(id).unwrap() {
        panic!("{name} refused: {error:?}");
    }
    let player = admission.live_player(id).unwrap();
    (admission, player)
}

fn save(world: &mut LiveWorld, peer: Peer, mut admission: CharacterAdmission, word: u16) -> Vec<u8> {
    world.depart(peer, LiveDeparture::Left);
    admission.set_live_save(world.save_state(peer));
    let bytes = admission.network_save().unwrap().unwrap();
    assert_eq!(read_quests(&bytes).unwrap().map(|bank| bank[SIEGE]), [word, 0, 0]);
    bytes
}

fn approach(world: &mut LiveWorld, client: usize, room: u32, (x, y): (i32, i32)) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, client, room as usize, [x, y])).unwrap().unwrap();
    step(world);
}

fn defeat_shenk(world: &mut LiveWorld, [fighter, ally]: [Peer; 2]) {
    world.apply(fighter, &ClientMessage::Party(c2s::Party { action: 6, player_id: 2 }).encode());
    world.apply(ally, &ClientMessage::Party(c2s::Party { action: 8, player_id: 1 }).encode());
    populate(world, 4, BLOODY_FOOTHILLS);
    let st = &world.area.st;
    let mut bosses = st.units.iter().filter(|u| u.kind == UNIT_MONSTER && st.combat.monskill.boss_no.get(&u.id) == Some(&0x2a));
    let boss = bosses.next().expect("generated Shenk");
    assert!(bosses.next().is_none());
    let (victim, guid, room, pos) = (boss.id, boss.guid, boss.room.unwrap(), boss.pos);
    let preset = world.act_slot(4).world.population.units.iter().filter(|u| u.guid as u32 == guid)
        .find_map(|u| u.monster.as_ref()).unwrap();
    assert_eq!(preset.source, SpawnSource::Preset);
    assert_eq!(world.room_level(room as usize), Some(BLOODY_FOOTHILLS));
    assert_eq!(world.area.quests().unwrap().attached[&UnitRef { unit_type: unit::MONSTER, guid }], [int::SIEGE]);
    approach(world, 0, room, pos);

    // The ally is outside witness range and can only receive party credit.
    let q = world.area.quests().unwrap();
    assert_ne!(q.players[0].party, NO_PARTY);
    assert_eq!(q.players[0].party, q.players[1].party);
    assert_eq!(q.players[1].level, Some(HARROGATH));
    let town = q.players[1].room.unwrap();
    assert_eq!([0, 1].map(|p| q.rec(p)[SIEGE]), [0, 0]);

    // Give the unarmed fighter a decisive swing and let the normal attack resolve on its action frame.
    let unit = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
    unit.set(stat::TOHIT, 10_000);
    unit.set(stat::MINDAMAGE, 10_000);
    unit.set(stat::MAXDAMAGE, 10_000);
    let player = unit.id;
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
        if *attacker == player && *id == victim && *damage > 0 && *result & 3 == 3)), "lethal melee hit on Shenk");
    assert!(events.iter().any(|e| matches!(e, Event::Kill { killer, victim: id, .. } if *killer == player && *id == victim)));
    let q = world.area.quests().unwrap();
    let death_room = q.quest(int::SIEGE).sp.a5q1.shenk_room.unwrap();
    let witness = q.players[0].room.unwrap();
    assert!(witness == death_room || q.adjacent_rooms.get(&witness).is_some_and(|near| near.contains(&death_room)));
    assert_eq!(q.players[1].room, Some(town));
    assert_ne!(town, death_room);
    assert!(!q.adjacent_rooms.get(&town).is_some_and(|near| near.contains(&death_room)));
    assert_eq!([0, 1].map(|p| q.rec(p)[SIEGE]), [EARNED; 2]);
}

fn talk_to_larzuk(world: &mut LiveWorld, ally: Peer) -> u32 {
    populate(world, 4, HARROGATH);
    let siege = &world.area.quests().unwrap().quest(int::SIEGE).sp.a5q1;
    assert!(siege.larzuk_spawned);
    let unit_id = siege.larzuk_guid;
    let npc = world.area.npc_view(unit_id).unwrap();
    assert_eq!(npc.class, 0x1ff);
    approach(world, 1, npc.room.unwrap(), npc.pos);
    world.flush(ally, false);
    world.apply(ally, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert!(messages(world, ally).iter().any(|m| matches!(m, ServerMessage::NpcInfo(info)
        if info.unit_id == unit_id && info.entries.iter().any(|entry| entry.menu == 0 && entry.string_id == 0x4e7a))));
    world.apply(ally, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 1), Some(1));
    world.apply(ally, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: unit_id, message: 0x4e7a }).encode());
    step(world);
    let q = world.area.quests().unwrap();
    assert_eq!(q.rec(1)[SIEGE], SAVED_REWARD | (1 << qs::STEP5));
    assert_eq!(q.rec(0)[SIEGE], SAVED_REWARD);
    unit_id
}

fn offer_armor(world: &mut LiveWorld, ally: Peer, npc_id: u32, expected: u8) -> u32 {
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(loot.inventory(1).hand_item().is_none());
    let (item_id, _, _) = loot.create_item_unit();
    let armor = make_item(&loot.data.tables, item_id, b"qui ", mode::CURSOR, PAGE_NONE, 0);
    assert!(store::can_have_sockets(&loot.data.tables, &armor));
    loot.inventory(1).items.push(armor);
    world.flush(ally, false);
    world.apply(ally, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id }).encode());
    let replies: Vec<_> = messages(world, ally).into_iter().filter_map(|m| match m {
        ServerMessage::UnitActionResult(r) if r.unit_id == npc_id as i32 => Some(r.action),
        _ => None,
    }).collect();
    assert_eq!(replies, [expected]);
    assert_eq!(world.area.quests().unwrap().rec(1)[SIEGE], CLAIMED);
    item_id
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn shenk_party_reward_survives_rejoin_and_larzuk_sockets_only_once() {
    let data = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let prepare = |name, guid| {
        let empty = tables.empty_save(name, 0, true).unwrap();
        let stats = [(STAT_LEVEL, 32), (STAT_HITPOINTS, 1000 << 8), (STAT_MAXHP, 1000 << 8)];
        let bytes = tables.write_with_carried_and_stats(&empty, true, b"JM\0\0", &stats).unwrap();
        // Start in Harrogath with Nightmare unlocked and no Siege progress on either difficulty.
        let (mut admission, _) = load(&tables, name, guid, &bytes, 0);
        let mut record = [0; 48];
        record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
        admission.set_live_save(LiveSave { act: Some(4), progression: 5, quests: Some((0, record)), ..LiveSave::default() });
        load(&tables, name, guid, &admission.network_save().unwrap().unwrap(), 0)
    };
    let (first, fighter) = prepare("Fighter", 1);
    let (second, ally) = prepare("Ally", 2);
    let (mut world, peers) = admit_pair(fighter, ally, COMMITTED_MAP_SEED);
    defeat_shenk(&mut world, peers);
    let ally_bytes = save(&mut world, peers[1], second, EARNED);
    let fighter_bytes = save(&mut world, peers[0], first, EARNED);
    drop(world);

    let (_, nightmare) = load(&tables, "Ally", 2, &ally_bytes, 1);
    assert_eq!(nightmare.quest_record[SIEGE], 0);
    let (first, fighter) = load(&tables, "Fighter", 1, &fighter_bytes, 0);
    let (second, ally) = load(&tables, "Ally", 2, &ally_bytes, 0);
    for player in [&fighter, &ally] {
        assert_eq!(player.act, 4);
        assert_eq!(player.quest_record[SIEGE], SAVED_REWARD);
    }
    let (mut world, [fighter, ally]) = admit_pair(fighter, ally, COMMITTED_MAP_SEED);
    let larzuk = talk_to_larzuk(&mut world, ally);
    let original = offer_armor(&mut world, ally, larzuk, 6);
    let loot = world.area.st.loot.as_mut().unwrap();
    let [copy] = loot.inventory(1).items.as_slice() else { panic!("expected only the socketed copy") };
    assert_ne!(copy.guid, original);
    assert_eq!((copy.code, copy.mode, copy.page), (code(b"qui "), mode::CONTAINER, PAGE_INVENTORY));
    assert_ne!(copy.flags & flag::SOCKETED, 0);
    assert_eq!(copy.stat(item_stat::ITEM_NUMSOCKETS), 2);
    let reward = copy.guid;

    // A second eligible original distinguishes a spent reward from an invalid item.
    let retry = offer_armor(&mut world, ally, larzuk, 7);
    let loot = world.area.st.loot.as_mut().unwrap();
    let [kept] = loot.inventory(1).items.as_slice() else { panic!("retry changed the inventory") };
    assert_eq!(kept.guid, reward);
    let dropped = &loot.items.iter().find(|g| g.item.guid == retry).expect("refused armor returned to ground").item;
    assert_eq!(dropped.mode, mode::GROUND);
    assert!(store::can_have_sockets(&loot.data.tables, dropped));
    let consumed = save(&mut world, ally, second, CLAIMED);
    save(&mut world, fighter, first, SAVED_REWARD);
    let (_, items) = tables.player_items(&consumed).unwrap();
    let [armor] = items.as_slice() else { panic!("expected one saved reward") };
    assert_eq!(armor.code, *b"qui ");
    assert_eq!(armor.ext.as_ref().unwrap().sockets, Some(2));
    let (_, reloaded) = load(&tables, "Ally", 2, &consumed, 0);
    assert_eq!(reloaded.quest_record[SIEGE], CLAIMED);
}
