//! Point casts through the Warlock's animation marker and the live room update pass.

use super::*;
use crate::egress::frame::STATE_IN_GAME;
use crate::live_handoff::LiveGame;
use crate::path::CollisionMap;
use d2_gs::d2gs_messages::ServerMessage;
use d2_gs::d2r::{Event as NativeEvent, WarlockMinion, WarlockState};

const AIM: (i32, i32) = (110, 100);
const FAR: usize = 2;

fn messages(game: &mut Game, index: usize) -> Vec<ServerMessage> {
    amazon_summons::take_packets(game, index).iter().map(|p| ServerMessage::decode(p).unwrap()).collect()
}

fn cast(combat: &CombatRules, arms: &Arms, skill: i32, level: i32) -> (Area, Game, [Vec<ServerMessage>; 3]) {
    let mut game = Game::default();
    let players = [0, 1, FAR].map(|client| {
        let mut peer = placed_archer();
        peer.client_no = (client + 1) as i32;
        peer.guid = ARCHER_GUID + client as u32;
        peer.class = if client == 0 { 7 } else { 4 };
        peer.level = 40;
        peer.connection_state = STATE_IN_GAME;
        peer.room = Some(u32::from(client == FAR));
        let vitals = peer.unit.as_mut().unwrap();
        vitals.position = [(100, 100), (96, 104), (210, 100)][client];
        vitals.mana = 500 << 8;
        vitals.max_mana = vitals.mana;
        game.clients.push(peer);
        PlayerSpec { client, ..archer_spec() }
    });
    let mut map = CollisionMap::default();
    for x in [80, 190] {
        map.add_room(RoomGrid::new(x, 80, 60, 60, false));
    }
    map.adjacent = vec![vec![0], vec![1]];
    let live = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    let rules = combat.summon.classes.as_ref().unwrap().rules(5, live).unwrap();
    let mut area = Area::with_map(rules, vec![], &game, &players, &[], Default::default(), map);
    area.st.combat.rules = Some(combat.clone());
    area.st.combat.arms.insert(0, arms.clone());
    area.st.combat.set_player_skill(0, skill, level);
    area.select_skill(0, skill, false);
    area.player_right_skill_at(&game, 0, AIM.0, AIM.1);
    area.write_back_command_costs(&mut game, 0);
    assert_eq!(area.st.units[0].mode, pmode::CAST, "skill {skill}");
    assert_eq!(area.st.combat.current_skill[&0], skill);
    let expected = CastPacket::AtPoint {
        queued: false, unit_type: 0, unit_id: ARCHER_GUID, skill: skill as u32, level: level as u8,
        x: AIM.0 as u16, y: AIM.1 as u16, item_effect: 0,
    };
    // A player entering during the windup still sees the cast after the dirty flag clears.
    area.game_loop(&mut game).unwrap();
    let caster = &area.st.units[0];
    assert!(!caster.do_update);
    game.clients[FAR].adjacent_rooms.push(0);
    let reveal = player_init_messages(&area.st, &game, FAR, caster, None);
    assert!(reveal.contains(&expected.encode()));
    game.clients[FAR].adjacent_rooms.clear();

    // Stop on the effect frame so a later AI decision cannot mask the spawn mode.
    while area.st.units.len() == players.len() && area.st.combat.flights.is_empty() {
        assert_eq!(area.st.units[0].mode, pmode::CAST, "skill {skill} ended without an effect");
        assert!(game.frame < 100, "skill {skill} never reached its marker");
        area.game_loop(&mut game).unwrap();
    }
    let packets = [0, 1, FAR].map(|index| messages(&mut game, index));
    for (index, stream) in packets.iter().enumerate() {
        let mut casts = stream.iter().filter_map(|m| match m {
            ServerMessage::Cast(cast) => Some(cast),
            _ => None,
        });
        assert_eq!(casts.next(), (index == 1).then_some(&expected), "skill {skill} client {index}");
        assert!(casts.next().is_none());
        assert!(!stream.iter().any(|m| matches!(m, ServerMessage::Missile(_))));
    }
    (area, game, packets)
}

fn demon_reveal(stream: &[ServerMessage], guid: u32, class: u16, mode: u32) {
    let mut reveal = stream.iter();
    let npc = reveal.find_map(|m| match m {
        ServerMessage::AssignNpc(npc) if npc.unit_id == guid => Some(npc),
        _ => None,
    }).unwrap();
    assert_eq!((npc.class_id, npc.x, npc.y), (class, AIM.0 as u16, AIM.1 as u16));
    // The assignment preserves S1 but normalizes S3. The action carries the live mode.
    let bits = monsters::decode_assign_bits(monsters::MonsterClassId(class), &npc.bits, None);
    let (initial, action) = if mode == mode::SKILL1 { (8, 0x0C) } else { (1, 0x1A) };
    assert_eq!(bits.mode, initial);
    assert!(reveal.any(|m| matches!(m, ServerMessage::AddState(s) if s.unit_type == 1 && s.unit_id == guid)));
    assert!(reveal.any(|m| matches!(m, ServerMessage::NpcAction(a) if a.unit_id == guid && a.message == action)));
}

fn demons(combat: &CombatRules, arms: &Arms) {
    for (skill, class, mode) in [(373, 742, mode::SKILL1), (376, 743, mode::SKILL1), (377, 744, mode::SKILL3)] {
        let (mut area, mut game, packets) = cast(combat, arms, skill, 1);
        assert_eq!(area.st.units.len(), 4);
        let pet = &area.st.units[3];
        assert_eq!((pet.class_id, pet.mode), (class, mode));
        let guid = pet.guid;
        for (index, stream) in packets.iter().enumerate() {
            assert!(stream.contains(&ServerMessage::PetUpdate(s2c::PetUpdate {
                add: 1, pet_type: 20, monstats: class as u16, owner_id: ARCHER_GUID, pet_id: guid,
            })));
            let ally = stream.iter().any(|m| matches!(m, ServerMessage::AllyPartyInfo(a) if a.is_player == 0 && a.unit_id == guid as i32));
            assert_eq!(ally, index == 0);
            if index == FAR {
                assert!(!stream.iter().any(|m| matches!(m, ServerMessage::AssignNpc(_) | ServerMessage::NpcAction(_))));
            } else {
                demon_reveal(stream, guid, class as u16, mode);
            }
        }
        area.sync_warlock_states(&mut game, &[STATE_IN_GAME; 3]).unwrap();
        let roster = NativeEvent::WarlockState(WarlockState {
            owner_id: ARCHER_GUID,
            minions: vec![WarlockMinion { unit_id: guid, class_id: class as u16, skill_id: skill as u16, skill_level: 1, bound: false }],
        });
        for peer in &mut game.clients {
            let bytes = std::mem::take(&mut peer.queue).chain().concat();
            assert_eq!(NativeEvent::decode(&bytes).unwrap(), roster);
        }
        game.clients[FAR].adjacent_rooms.push(0);
        for (_, id) in area.prepare_room_reveal(FAR, 0, 3) {
            area.reveal_monster(&mut game, FAR, id);
        }
        demon_reveal(&messages(&mut game, FAR), guid, class as u16, mode);
        assert!(area.prepare_room_reveal(FAR, 0, 3).is_empty());
    }
}

fn sigils(combat: &CombatRules, arms: &Arms) {
    for (skill, ids) in [(393, [699, 686, 702]), (396, [700, 687, 703]), (400, [701, 688, 704])] {
        for (level, id) in [1, 10, 20].into_iter().zip(ids) {
            let (mut area, mut game, _) = cast(combat, arms, skill, level);
            assert_eq!(area.st.combat.flights.len(), 1);
            assert_eq!(area.st.combat.flights.values().next().unwrap().velocity, 0);
            area.game_loop(&mut game).unwrap();
            assert!(room_missiles(&area.st, 1).next().is_none());
            let mut assignments = room_missiles(&area.st, 0);
            let (_, packet) = assignments.next().unwrap();
            assert!(assignments.next().is_none());
            assert_eq!((packet.missile, packet.level), (id, level as u8));
            assert_eq!((packet.unit_type, packet.unit_id), (0, ARCHER_GUID as i32));
            assert_eq!((packet.x, packet.y), AIM);
            assert_eq!((packet.first_x, packet.first_y), (0, 0));
            assert_eq!(i32::from(packet.current_frame), 100 + 25 * level - 1);
        }
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_warlock_cast_visibility() {
    let mut checked = false;
    for paths in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"].into_iter().filter_map(env::var_os) {
        for root in env::split_paths(&paths) {
            let mut data = crate::data_source::DataSource::open_native_d2r(&root).unwrap();
            let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 0).unwrap();
            let bytes = data.read_gameplay(ANIMDATA_MEMBER).unwrap().unwrap().bytes;
            let anim = AnimData::parse_for(&bytes, crate::player_classes::PlayerClasses::RotW).unwrap();
            let arms = ctables::arms(&anim, 7, None, None);
            demons(&combat, &arms);
            sigils(&combat, &arms);
            checked = true;
        }
    }
    assert!(checked, "set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
}
