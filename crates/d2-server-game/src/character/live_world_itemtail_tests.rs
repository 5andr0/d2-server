//! Check starter items after a header-only join, transfer equipped items to the corpse on death and
//! test quest reward placement when inventory fills.

use std::{collections::BTreeMap, num::NonZeroU32, path::PathBuf};

use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};
use d2_save::save_header::{HEADER_LEN, MAGIC, VERSION, checksum};

use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    data_source::{DataRoot, DataSource},
    egress::frame::STATE_IN_GAME,
    item::{
        generate::{flag, mode},
        pickup::PAGE_INVENTORY,
    },
    monster::ai::UnitId,
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    quest::{Request, code},
    save_transfer::UploadGameSpec,
};

use super::LiveWorld;

#[path = "live_world_arm_save_tests.rs"]
mod arm_save;

#[path = "live_world_corpse_departure_tests.rs"]
mod corpse_departure;

const NAME: &str = "Fresh";
const AMAZON: u8 = 0;
/// The 0x9D action that equips an item on a player.
const ACTION_EQUIP_ON_BODY: u8 = 6;

fn check_private_body_inventory(sent: &[ServerMessage], body: u32) {
    for message in sent {
        match message {
            ServerMessage::ItemOwned(i) if i.owner_type == 0 => assert_ne!(i.owner_id, body),
            ServerMessage::Relator1(u) if u.unit_type == 0 => assert_ne!(u.unit_id, body),
            ServerMessage::Relator2(u) if u.unit_type == 0 => assert_ne!(u.unit_id, body),
            _ => {}
        }
    }
}

fn test_data() -> PathBuf {
    PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"))
}

/// The header-only save of a character created in the client's menu.
fn header_only(name: &str, class: u8) -> Vec<u8> {
    let mut bytes = vec![0; HEADER_LEN];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[0x14..0x14 + name.len()].copy_from_slice(name.as_bytes());
    bytes[0x24] = 0x21;
    bytes[0x28] = class;
    bytes[0x2b] = 1;
    bytes[0xa8] = 0x80;
    let size = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

pub(super) fn messages(world: &mut LiveWorld, peer: Peer) -> Vec<ServerMessage> {
    decode_messages(world.flush(peer, false))
}

impl LiveWorld {
    /// Include messages queued directly during restoration as well as the owner handshake.
    pub(in crate::character) fn queued_join_messages(&self, peer: Peer) -> Vec<ServerMessage> {
        let index = self.index(peer).unwrap();
        let native_zone = self.terror.is_some() && self.slots[index].as_ref().unwrap().native_items;
        decode_queue(self.game.clients[index].queue.chain(), native_zone)
    }
}

pub(super) fn decode_messages(nodes: impl IntoIterator<Item = Vec<u8>>) -> Vec<ServerMessage> {
    decode_queue(nodes, false)
}

fn decode_queue(nodes: impl IntoIterator<Item = Vec<u8>>, native_zone: bool) -> Vec<ServerMessage> {
    let mut out = Vec::new();
    let mut nodes = nodes.into_iter();
    while let Some(node) = nodes.next() {
        let mut rest = node.as_slice();
        while !rest.is_empty() {
            // Native placement ends with one zone selection, including when rotation is disabled.
            if native_zone && rest[0] == d2_gs::d2r::TERROR_ZONE {
                assert!(matches!(d2_gs::d2r::Event::decode(rest).unwrap(), d2_gs::d2r::Event::TerrorZone(_)));
                assert!(nodes.next().is_none());
                return out;
            }
            let FrameLen::Complete(n) = s2c_frame_len(rest) else {
                panic!("incomplete S2C frame {rest:02x?}");
            };
            out.push(ServerMessage::decode(&rest[..n]).unwrap_or_else(|error| panic!("{error:?}: {:02x?}", &rest[..n])));
            rest = &rest[n..];
        }
    }
    assert!(!native_zone, "missing zone selection after native placement");
    out
}

/// A live world with one created Amazon admitted and in game, and the messages its load sent.
fn created_amazon(data: &std::path::Path) -> (LiveWorld, Peer, Vec<ServerMessage>) {
    let (world, peer, load, _) = created_amazon_session(data);
    (world, peer, load)
}

fn created_amazon_session(data: &std::path::Path) -> (LiveWorld, Peer, Vec<ServerMessage>, CharacterAdmission) {
    created_session(data, AMAZON)
}

fn created_session(data: &std::path::Path, class: u8) -> (LiveWorld, Peer, Vec<ServerMessage>, CharacterAdmission) {
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(&header_only(NAME, class), &spec, &tables)
        .unwrap()
        .expect("the header-only save is accepted");
    let unit_id = NonZeroU32::new(1).unwrap();
    admission.load_for_peer(unit_id).unwrap();
    let player = admission.live_player(unit_id).unwrap();
    assert!(player.created, "the load created the character");

    let mut world = LiveWorld::create(&DataRoot::legacy(data), &player, 1).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let load = std::cell::RefCell::new(Vec::new());
    world
        .admit(peer, player.client.clone(), &player, &[], None, &|_, messages, _| {
            load.borrow_mut().extend_from_slice(messages);
            Ok(())
        })
        .unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    (world, peer, load.into_inner(), admission)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn token_removal_follows_the_reset_and_staff_grant() {
    use crate::item::item_save_replenish_tests::make_item;

    let (mut world, peer, _, _) = created_session(&test_data(), 1);
    let loot = world.area.st.loot.as_mut().unwrap();
    let token = make_item(&loot.data.tables, 500, b"toa ", mode::CONTAINER, PAGE_INVENTORY, 0);
    loot.inventory(0).items.push(token);
    let position = world.slots[0].as_ref().unwrap().walker.path.subtile().map(i32::from);
    world.flush(peer, false);
    world.use_stored_item(0, 500, position).unwrap();
    let updates: Vec<_> = messages(&mut world, peer).into_iter()
        .filter(|m| matches!(m, ServerMessage::ItemOskill(_) | ServerMessage::ItemOwned(_)))
        .collect();
    assert!(matches!(updates.as_slice(), [
        ServerMessage::ItemOskill(clear), ServerMessage::ItemOskill(_), ServerMessage::ItemOskill(grant),
        ServerMessage::ItemOwned(removal)
    ] if clear.remove == 1 && grant.skill == 36 && grant.bonus_level == 1
        && (removal.action, removal.item_id, removal.owner_id) == (5, 500, world.game.clients[0].guid)), "{updates:?}");
    assert!(!world.area.st.loot.as_mut().unwrap().inventory(0).items.iter().any(|i| i.guid == 500));
    world.use_stored_item(0, 500, position).unwrap();
    assert!(!messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::ItemOskill(_) | ServerMessage::ItemOwned(_))));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_staff_announces_fire_bolt_only_when_the_base_list_lacks_it() {
    use crate::session::{ApplicationLoad, egress_frames::queue_load_into};
    use d2_gs::d2gs_messages::s2c;

    let data = test_data();
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let open = |bytes: &[u8]| CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().expect("accepted");
    let id = NonZeroU32::new(1).unwrap();
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let mut fresh = open(&header_only(NAME, 1));
    fresh.load_for_peer(id).unwrap();
    let mut bytes = fresh.network_save().unwrap().unwrap();
    let fire_bolt = tables.player_items(&bytes).unwrap().0.start - d2_save::save_sections::SKILL_COUNT;
    for rank in [0, 1] {
        bytes[fire_bolt] = rank;
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        let mut admission = open(&bytes);
        let bootstrap = match admission.load_for_peer(id).unwrap() {
            ApplicationLoad::Ready(rows) | ApplicationLoad::ReadyGrouped(rows) | ApplicationLoad::ReadyQueued(rows) => rows,
            ApplicationLoad::Refused(_) => panic!("load refused"),
        };
        let player = admission.live_player(id).unwrap();
        let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();
        world.admit(peer, player.client.clone(), &player, &bootstrap, admission.load_priming_at(), &queue_load_into).unwrap();
        let sent = world.queued_join_messages(peer);
        let base = sent.iter().position(|m| matches!(m, ServerMessage::BaseSkillLevels(_))).unwrap();
        let ServerMessage::BaseSkillLevels(levels) = &sent[base] else { unreachable!() };
        assert_eq!(levels.skills.iter().find(|s| s.skill == 36).map(|s| s.level), (rank > 0).then_some(rank));
        let grants: Vec<_> = sent.iter().filter(|m| matches!(m, ServerMessage::ItemOskill(_))).collect();
        if rank == 0 {
            let grant = ServerMessage::ItemOskill(s2c::ItemOskill {
                unit_id: id.get(), skill: 36, bonus_level: 1, ..Default::default()
            });
            assert_eq!(grants, [&grant]);
            // The save writer puts the arm slot after both scrolls. Its grant precedes
            // selection of the saved right hand and the quest join.
            assert!(matches!(&sent[base + 1..], [
                ServerMessage::ItemSkill(_), ServerMessage::ItemSkill(_),
                update, ServerMessage::SetSkill(hand), ServerMessage::QuestIntroFlags(_), ..
            ] if update == &grant && hand.skill == 36));
        } else {
            assert!(grants.is_empty(), "trained Fire Bolt already belongs to the player");
        }
    }
}

fn staff_at_charsi() -> (LiveWorld, Peer, UnitId, u32, u32) {
    let (mut world, peer, _, _) = created_session(&test_data(), 1);
    let player = world.player_unit_id(0).unwrap();
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(0x9a, room, x + 3, y).unwrap();
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
    inventory.interact = Some((1, npc_id));
    inventory.gold = 9_000;
    let staff = inventory.items[inventory.at_body_loc(crate::item::equip::body::RIGHT_ARM).unwrap()].guid;
    world.flush(peer, false);
    (world, peer, player, npc_id, staff)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn vendor_staff_sale_resets_both_hands_and_buyback_announces_fire_bolt() {
    use crate::item::{pickup::Status, skill_select::{self, Hand, OWN}};
    use d2_gs::d2gs_messages::{ClientMessage, c2s, s2c};

    let (mut world, peer, player, npc_id, item_id) = staff_at_charsi();
    let unit_id = world.game.clients[0].guid;
    for hand in [0x8000, 0] {
        let packet = ClientMessage::SelectSkill(c2s::SelectSkill { skill: 36, hand, source: OWN }).encode();
        assert_eq!(world.area.select_skill_packet(&mut world.game, 0, &packet), Some(Status::Ok));
    }
    world.flush(peer, false);
    world.apply(peer, &ClientMessage::NpcSell(c2s::NpcSell {
        npc_id, item_id, item_mode: u16::from(mode::EQUIPMENT), ..Default::default()
    }).encode());
    let reset = |hand| ServerMessage::SetSkill(s2c::SetSkill { unit_type: 0, unit_id, hand, skill: 0, owner_id: OWN });
    let sold = messages(&mut world, peer);
    assert!(matches!(sold.as_slice(), [left, right, ServerMessage::NpcTransaction(t)]
        if *left == reset(1) && *right == reset(0) && t.result == 1 && t.unit_id == item_id), "{sold:?}");
    let st = &mut world.area.st;
    let hands = &st.loot.as_mut().unwrap().inventory(0).hands;
    assert_eq!((hands.left, hands.right), (Hand::default(), Hand::default()));
    assert_eq!((st.combat.left_skill[&player], st.combat.right_skill[&player]), (0, 0));
    assert_eq!(skill_select::base_level(st, player, 36), None);

    // Buy the resale copy before the next frame can refresh equipment.
    let resale = world.npc.control.npc(0x9a).unwrap().items.last().unwrap().guid;
    world.apply(peer, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: resale, ..Default::default() }).encode());
    let bought = messages(&mut world, peer);
    assert!(matches!(bought.as_slice(), [ServerMessage::ItemOskill(grant), ServerMessage::NpcTransaction(t)]
        if (grant.unit_id, grant.skill, grant.level, grant.bonus_level, grant.remove) == (unit_id, 36, 0, 1, 0)
            && t.result == 0), "{bought:?}");
    assert_eq!(skill_select::skill_level(&world.area.st, player, 36, OWN), Some(1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn vendor_staff_repair_announces_grant_and_sale_silently_clears_charged_hand() {
    use crate::item::{affix::ModList, pickup::Status, skill_select::{Hand, OWN}};
    use crate::monster::live::combat::item_charges::{self, STAT_ITEM_CHARGED_SKILL};
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    let (mut world, peer, player, npc_id, item_id) = staff_at_charsi();
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(loot.break_carried_item(0, item_id));
    let layer = (36 << loot.data.tables.affix.charged_bits) | 4;
    let staff = loot.inventory(0).items.iter_mut().find(|i| i.guid == item_id).unwrap();
    staff.mods.push(ModList { state: 0, flags: 0x40, stats: vec![((STAT_ITEM_CHARGED_SKILL << 16) | layer, (10 << 8) | 7)] });
    crate::item::stats::sync_player(&mut world.area.st, player, 0);
    world.apply(peer, &ClientMessage::Repair(c2s::Repair { npc_id, item_id, ..Default::default() }).encode());
    let repaired: Vec<_> = messages(&mut world, peer).into_iter()
        .filter(|m| matches!(m, ServerMessage::ItemStats(_) | ServerMessage::ItemOskill(_) | ServerMessage::SetSkill(_) | ServerMessage::NpcTransaction(_)))
        .collect();
    assert!(matches!(repaired.as_slice(), [
        ServerMessage::ItemStats(_), ServerMessage::ItemOskill(grant), ServerMessage::ItemStats(_), ServerMessage::NpcTransaction(t)
    ] if grant.skill == 36 && grant.bonus_level == 1 && t.result == 2), "{repaired:?}");
    let stat = |i: usize| d2_gs::item_commands::parse_item_stat(&repaired[i].encode()).unwrap();
    assert_eq!((stat(0).stat, stat(0).layer, stat(0).value), (STAT_ITEM_CHARGED_SKILL as u16, layer as u16, 0x0a0a));
    assert_eq!(stat(2).stat, crate::item::generate::stat::DURABILITY as u16);
    assert_eq!(item_charges::charged_node(&world.area.st, player, 36, item_id).unwrap().charges, 10);

    // With a learned rank, only the hand using the staff's charges should reset.
    world.area.st.combat.set_player_skill(player, 36, 1);
    for (hand, source) in [(0x8000, OWN), (0, item_id)] {
        let packet = ClientMessage::SelectSkill(c2s::SelectSkill { skill: 36, hand, source }).encode();
        assert_eq!(world.area.select_skill_packet(&mut world.game, 0, &packet), Some(Status::Ok));
    }
    world.flush(peer, false);
    world.apply(peer, &ClientMessage::NpcSell(c2s::NpcSell {
        npc_id, item_id, item_mode: u16::from(mode::EQUIPMENT), ..Default::default()
    }).encode());
    let sold = messages(&mut world, peer);
    assert!(matches!(sold.as_slice(), [ServerMessage::NpcTransaction(t)] if t.result == 1), "{sold:?}");
    let st = &mut world.area.st;
    let hands = &st.loot.as_mut().unwrap().inventory(0).hands;
    assert_eq!((hands.left, hands.right), (Hand { skill: 36, owner: OWN }, Hand::default()));
    assert_eq!((st.combat.left_skill[&player], st.combat.right_skill[&player]), (36, 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn respec_clears_player_owned_fire_bolt_before_reapplying_the_starter_staff() {
    use crate::item::{pickup::Status, skill_select::{self, Hand, OWN}};
    use d2_gs::d2gs_messages::{ClientMessage, c2s, s2c};

    const FIRE_BOLT: i32 = 36;
    let (mut world, peer, _, _) = created_session(&test_data(), 1);
    let player = world.player_unit_id(0).unwrap();
    let guid = world.game.clients[0].guid;
    let points = world.area.st.units[player as usize].stat(super::STAT_NEWSKILLS);
    assert_eq!(skill_select::base_level(&world.area.st, player, FIRE_BOLT), Some(0));
    for hand in [0x8000, 0] {
        let packet = ClientMessage::SelectSkill(c2s::SelectSkill { skill: FIRE_BOLT as u16, hand, source: OWN }).encode();
        assert_eq!(world.area.select_skill_packet(&mut world.game, 0, &packet), Some(Status::Ok));
    }
    let _ = world.flush(peer, false);
    world.area.st.combat.current_skill.insert(player, FIRE_BOLT);
    world.respec_player(0);
    let st = &mut world.area.st;
    let hands = &st.loot.as_mut().unwrap().inventory(0).hands;
    assert_eq!((hands.left, hands.right), (Hand::default(), Hand::default()));
    assert_eq!((st.combat.left_skill[&player], st.combat.right_skill[&player]), (0, 0));
    assert!(!st.combat.current_skill.contains_key(&player));
    assert_eq!(st.units[player as usize].stat(super::STAT_NEWSKILLS), points);
    assert_eq!(skill_select::skill_level(st, player, FIRE_BOLT, OWN), Some(1));
    let updates: Vec<_> = messages(&mut world, peer).into_iter()
        .filter(|m| matches!(m, ServerMessage::ItemOskill(_) | ServerMessage::SetSkill(_)))
        .collect();
    assert_eq!(updates, [(1, 0), (0, 0), (0, 1)].map(|(remove, bonus_level)| {
        ServerMessage::ItemOskill(s2c::ItemOskill {
            unit_type: 0, remove, unit_id: guid, skill: FIRE_BOLT as u16, level: 0, bonus_level, pad_0b: 0,
        })
    }));

    // A trained rank shares the staff's entry. A charged cast of the same ID has its own owner.
    let combat = &mut world.area.st.combat;
    combat.set_player_skill(player, FIRE_BOLT, 1);
    combat.current_skill.insert(player, FIRE_BOLT);
    combat.current_owner.insert(player, (FIRE_BOLT, 99));
    world.respec_player(0);
    let st = &world.area.st;
    assert_eq!(st.units[player as usize].stat(super::STAT_NEWSKILLS), points + 1);
    assert_eq!(st.combat.current_skill[&player], FIRE_BOLT);
    assert_eq!(st.combat.current_owner[&player], (FIRE_BOLT, 99));
    assert_eq!(skill_select::base_level(st, player, FIRE_BOLT), Some(0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn respec_reselects_the_charged_hand_after_reapplying_the_staff() {
    use crate::item::{affix::ModList, generate::PAGE_NONE, item_save_replenish_tests::make_item, pickup::Status, skill_select::{Hand, OWN}};
    use crate::monster::live::combat::item_charges::{self, STAT_ITEM_CHARGED_SKILL};
    use d2_gs::d2gs_messages::{ClientMessage, c2s, s2c};

    const FIRE_BOLT: i32 = 36;
    const RING: u32 = 500;
    let (mut world, peer, _, _) = created_session(&test_data(), 1);
    let player = world.player_unit_id(0).unwrap();
    let unit_id = world.game.clients[0].guid;
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut ring = make_item(&loot.data.tables, RING, b"rin ", mode::EQUIPMENT, PAGE_NONE, 6);
    let layer = ((FIRE_BOLT as u32) << loot.data.tables.affix.charged_bits) | 4;
    ring.mods.push(ModList { state: 0, flags: 0x40, stats: vec![((STAT_ITEM_CHARGED_SKILL << 16) | layer, (10 << 8) | 7)] });
    loot.inventory(0).items.push(ring);
    crate::item::stats::sync_player(&mut world.area.st, player, 0);

    // Both hands select the same skill ID. Only the item-owned entry survives the reset.
    for charged_left in [false, true] {
        world.area.st.combat.set_player_skill(player, FIRE_BOLT, 2);
        for left in [true, false] {
            let source = if left == charged_left { RING } else { OWN };
            let hand = if left { 0x8000 } else { 0 };
            let packet = ClientMessage::SelectSkill(c2s::SelectSkill { skill: FIRE_BOLT as u16, hand, source }).encode();
            assert_eq!(world.area.select_skill_packet(&mut world.game, 0, &packet), Some(Status::Ok));
        }
        world.flush(peer, false);
        world.respec_player(0);
        let updates: Vec<_> = messages(&mut world, peer).into_iter()
            .filter(|m| matches!(m, ServerMessage::ItemOskill(_) | ServerMessage::SetSkill(_)))
            .collect();
        let restored = ServerMessage::SetSkill(s2c::SetSkill {
            unit_type: 0, unit_id, hand: u8::from(charged_left), skill: FIRE_BOLT as u16, owner_id: RING,
        });
        assert!(matches!(updates.as_slice(), [
            ServerMessage::ItemOskill(remove), ServerMessage::ItemOskill(_), ServerMessage::ItemOskill(grant), hand
        ] if remove.remove == 1 && grant.bonus_level == 1 && hand == &restored), "{updates:?}");
        let st = &mut world.area.st;
        let charged = Hand { skill: FIRE_BOLT, owner: RING };
        let expected = if charged_left { (charged, Hand::default()) } else { (Hand::default(), charged) };
        let hands = &st.loot.as_mut().unwrap().inventory(0).hands;
        assert_eq!((hands.left, hands.right), expected);
        assert_eq!((st.combat.left_skill[&player], st.combat.right_skill[&player]), (expected.0.skill, expected.1.skill));
        assert_eq!(item_charges::charged_node(st, player, FIRE_BOLT, RING).unwrap().charges, 7);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn respec_refreshes_unchanged_equipment_for_owner_and_observer() {
    use crate::monster::live::stat::STRENGTH;
    use d2_gs::d2gs_messages::s2c;

    let (mut world, first, _, admission) = created_session(&test_data(), 1);
    let mut player = admission.live_player(NonZeroU32::new(2).unwrap()).unwrap();
    player.client.char_name = b"Second".to_vec();
    let second = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    world.admit(second, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[1].connection_state = STATE_IN_GAME;
    world.frame(1, BTreeMap::new()).unwrap();
    for peer in [first, second] {
        world.flush(peer, false);
    }

    // Exercise both client update orders. Each staff still grants Fire Bolt after the reset.
    for (index, owner, observer) in [(0, first, second), (1, second, first)] {
        let unit_id = world.game.clients[index].guid;
        let player = world.player_unit_id(index).unwrap();
        world.area.st.units[player as usize].set(STRENGTH, 11);
        world.respec_player(index);
        world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();

        let updates = |world: &mut LiveWorld, peer| {
            messages(world, peer).into_iter().filter(|m| match m {
                ServerMessage::ItemOskill(s) => s.unit_id == unit_id && s.bonus_level != 0,
                ServerMessage::Relator1(r) => r.unit_id == unit_id,
                ServerMessage::Relator2(r) => r.unit_id == unit_id,
                ServerMessage::PlaySound(s) => s.unit_id == unit_id && s.unit_type == 0,
                ServerMessage::UnitStat(s) => s.unit_id == unit_id && s.stat == STRENGTH as u8,
                _ => false,
            }).collect::<Vec<_>>()
        };
        let modifiers = ServerMessage::Relator1(s2c::Relator1 { unit_id, ..Default::default() });
        let requirements = ServerMessage::Relator2(s2c::Relator2 { unit_id, ..Default::default() });
        let grant = ServerMessage::ItemOskill(s2c::ItemOskill {
            unit_type: 0, remove: 0, unit_id, skill: 36, level: 0, bonus_level: 1, pad_0b: 0,
        });
        let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id, sound: 2 });
        let strength = ServerMessage::UnitStat(s2c::UnitStat { unit_id, stat: STRENGTH as u8, value: 10 });
        assert_eq!(updates(&mut world, owner), [grant, modifiers.clone(), requirements.clone(), sound]);
        assert_eq!(updates(&mut world, observer), [modifiers, requirements, strength]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_save_applies_and_clears_weapon_color_states_on_a_created_amazon() {
    use crate::multi_peer::LiveDeparture;

    let (mut world, peer, _, mut admission) = created_amazon_session(&test_data());
    let rules = world.area.st.rules.states.clone();
    let player = world.area.st.units.iter().position(|u| u.client == Some(0)).unwrap();
    let mut save = |world: &mut LiveWorld| {
        admission.set_live_save(world.save_state(peer));
        admission.network_save().unwrap().unwrap()
    };
    let plain = save(&mut world);
    assert_ne!(plain[0x88 + 5], 0xff, "starter javelin");
    assert_eq!(plain[0x98 + 5], 0xff);
    let mut expected = plain[0x88..0xa8].to_vec();
    expected[16 + 5] = 0;
    // Both Enchant and Venom apply to the javelin. Neither affects the buckler.
    for state in [16, 31] {
        world.area.st.units[player].states.set(&rules, state, true);
        assert_eq!(&save(&mut world)[0x88..0xa8], expected.as_slice());
        world.area.st.units[player].states.set(&rules, state, false);
        assert_eq!(&save(&mut world)[0x88..0xa8], &plain[0x88..0xa8]);
    }
    world.area.st.units[player].states.set(&rules, 16, true);
    world.depart(peer, LiveDeparture::Left);
    assert_eq!(&save(&mut world)[0x88..0xa8], expected.as_slice());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_sets_keep_both_hand_pairs_across_save_rejoin_and_swap_back() {
    use crate::{item::pickup::Status, multi_peer::LiveDeparture, session::{ApplicationLoad, egress_frames::queue_load_into}};
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    let data = test_data();
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let unit_id = NonZeroU32::new(1).unwrap();
    let open = |bytes: &[u8]| CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().expect("accepted");
    // Teach four Sorceress skills independently of the starter staff.
    let mut fresh = open(&header_only(NAME, 1));
    fresh.load_for_peer(unit_id).unwrap();
    let mut bytes = fresh.network_save().unwrap().unwrap();
    let ranks = tables.player_items(&bytes).unwrap().0.start - d2_save::save_sections::SKILL_COUNT;
    for offset in [0, 2, 3, 4] {
        bytes[ranks + offset] = 1;
    }
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());

    let join = |bytes: &[u8]| {
        let mut admission = open(bytes);
        let bootstrap = match admission.load_for_peer(unit_id).unwrap() {
            ApplicationLoad::Ready(rows) | ApplicationLoad::ReadyGrouped(rows) | ApplicationLoad::ReadyQueued(rows) => rows,
            ApplicationLoad::Refused(_) => panic!("load refused"),
        };
        let player = admission.live_player(unit_id).unwrap();
        let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();
        world.admit(peer, player.client.clone(), &player, &bootstrap, admission.load_priming_at(), &queue_load_into).unwrap();
        let sent = world.queued_join_messages(peer);
        world.game.clients[0].connection_state = STATE_IN_GAME;
        (world, admission, sent)
    };
    let select = |world: &mut LiveWorld, left, right| {
        for (hand, skill) in [(0x8000, left), (0, right)] {
            let packet = ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand, source: u32::MAX }).encode();
            assert_eq!(world.area.select_skill_packet(&mut world.game, 0, &packet), Some(Status::Ok));
        }
    };
    let check = |bytes: &[u8], swapped: bool, skills: [u16; 4]| {
        let header = d2_save::save_header::SaveHeader::parse(bytes).unwrap();
        assert_eq!(bytes[0x10], u8::from(swapped));
        assert_eq!(header.selected_skills.map(|s| (s.skill_word, s.item_index)), skills.map(|skill| (skill, 0)));
    };
    let (mut world, mut admission, initial) = join(&bytes);
    assert!(!initial.iter().any(|m| matches!(m, ServerMessage::WeaponSwitch(_))));
    select(&mut world, 36, 38);
    assert_eq!(world.area.move_item(&mut world.game, 0, &[0x60]), Some(Status::Ok));
    select(&mut world, 39, 40);
    admission.set_live_save(world.save_state(peer));
    let swapped = admission.network_save().unwrap().unwrap();
    check(&swapped, true, [39, 40, 36, 38]);
    drop(world);

    let (mut world, mut admission, sent) = join(&swapped);
    let order: Vec<_> = sent.iter().map(|m| m.encode()[0])
        .filter(|op| matches!(*op, 0x23 | 0x97 | 0x5e | 0x28 | 0x29 | 0x0b)).collect();
    assert_eq!(order, [0x23, 0x23, 0x97, 0x5e, 0x28, 0x29, 0x0b, 0x23, 0x23]);
    let skills: Vec<_> = sent.iter().filter_map(|m| match m {
        ServerMessage::SetSkill(s) => Some((s.hand, s.skill, s.owner_id)),
        _ => None,
    }).collect();
    assert_eq!(skills, [(1, 39, u32::MAX), (0, 40, u32::MAX)].repeat(2));
    let unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    assert_eq!(world.area.st.combat.left_skill[&unit], 39);
    assert_eq!(world.area.st.combat.right_skill[&unit], 40);
    assert_eq!(world.area.move_item(&mut world.game, 0, &[0x60]), Some(Status::Ok));
    world.depart(peer, LiveDeparture::Left);
    admission.set_live_save(world.save_state(peer));
    check(&admission.network_save().unwrap().unwrap(), false, [36, 38, 39, 40]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_created_character_carries_live_starters_into_its_dead_body() {
    let data = test_data();
    let (mut world, peer, load) = created_amazon(&data);

    // The starters are live and keep the creation's NEW flag.
    let inventory = &world.area.st.loot.as_ref().unwrap().inventories[0];
    assert_eq!(inventory.items.len(), 8, "the Amazon's starters");
    assert!(inventory.items.iter().all(|item| item.flags & flag::NEW != 0));
    let equipped: Vec<u32> = inventory.items.iter().filter(|item| item.body_loc != 0).map(|item| item.guid).collect();
    assert_eq!(equipped.len(), 2, "javelin and buckler");
    world.frame(1, BTreeMap::new()).unwrap();
    let mut joined = load;
    joined.extend(messages(&mut world, peer));
    let mut sent: Vec<u32> = joined
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) => Some(item.item_id),
            ServerMessage::ItemOwned(item) => Some(item.item_id),
            _ => None,
        })
        .collect();
    sent.sort_unstable();
    sent.dedup();
    assert_eq!(sent.len(), 8, "every starter reaches the owner: {sent:?}");

    // Death removes equipped items and puts copies in the matching corpse slots.
    let unit = world.area.st.units.iter().position(|u| u.client == Some(0)).unwrap() as UnitId;
    world.area.player_death(unit);
    world.frame(2, BTreeMap::new()).unwrap();
    let corpse = world.area.st.combat.corpses.iter().find(|body| body.owner == unit).map(|body| body.guid).expect("a dead body");
    let died = messages(&mut world, peer);
    assert!(died.iter().any(|m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == corpse)));
    check_private_body_inventory(&died, corpse);
    let loot = world.area.st.loot.as_ref().unwrap();
    let body = &loot.corpses.iter().find(|c| c.guid == corpse).unwrap().inventory;
    for loc in [4, 5] {
        let clone = &body.items[body.at_body_loc(loc).unwrap()];
        assert!(!equipped.contains(&clone.guid), "clones are new units");
    }
    let inventory = &loot.inventories[0];
    assert!(inventory.items.iter().all(|item| item.mode != mode::EQUIPMENT), "nothing stays equipped");
}

/// Only active gear appears between the other player's initial attributes and state list.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn another_players_init_carries_its_equipped_items() {
    use crate::{item::{equip::body, generate::PAGE_NONE, pickup::Status}, world::transition};
    use d2_save::item_save::read_item_list;

    let data = test_data();
    let (mut original, first_peer, _, admission) = created_amazon_session(&data);
    let mut player = admission.live_player(NonZeroU32::new(1).unwrap()).unwrap();
    let loot = original.area.st.loot.as_mut().unwrap();
    // Save the alternate shield before its weapon to distinguish inventory order from slot order.
    for (loc, code) in [(body::SWAP_LEFT, *b"buc "), (body::SWAP_RIGHT, *b"ssd ")] {
        let mut item = carried(loot, code, mode::EQUIPMENT, PAGE_NONE, (0, 0));
        item.place_on_body(loc);
        loot.inventory(0).items.push(item);
    }
    let list = loot.carried_item_list(0);
    let records = read_item_list(&list, &mut 0, loot.data.item_save.as_ref().unwrap()).unwrap();
    player.created = false;
    player.items = Some((records, list));
    drop(original);

    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();
    let owner = std::cell::RefCell::new(Vec::new());
    world.admit(first_peer, player.client.clone(), &player, &[], None, &|_, messages, _| {
        owner.borrow_mut().extend_from_slice(messages);
        Ok(())
    }).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.frame(1, BTreeMap::new()).unwrap();
    let owner = owner.into_inner();
    let inventory = &world.area.st.loot.as_ref().unwrap().inventories[0];
    for loc in [body::RIGHT_ARM, body::LEFT_ARM, body::SWAP_RIGHT, body::SWAP_LEFT] {
        let id = inventory.items[inventory.at_body_loc(loc).unwrap()].guid;
        assert!(owner.iter().any(|m| matches!(m, ServerMessage::ItemOwned(item)
            if item.owner_id == player.client.guid && item.action == ACTION_EQUIP_ON_BODY && item.item_id == id)),
            "owner missing equipped item {id} in slot {loc}");
    }
    let alternate: Vec<_> = inventory.items.iter()
        .filter(|item| matches!(item.body_loc, body::SWAP_RIGHT | body::SWAP_LEFT))
        .map(|item| item.guid)
        .collect();
    messages(&mut world, first_peer);

    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: "Second", expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(&header_only("Second", AMAZON), &spec, &tables)
        .unwrap()
        .expect("the header-only save is accepted");
    let unit_id = NonZeroU32::new(2).unwrap();
    admission.load_for_peer(unit_id).unwrap();
    let player = admission.live_player(unit_id).unwrap();
    let second_peer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    world.admit(second_peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();

    let (mut first, mut second) = (Vec::new(), Vec::new());
    for _ in 0..50 {
        let frame = world.game.frame + 1;
        world.frame(frame, BTreeMap::new()).unwrap();
        first.extend(messages(&mut world, first_peer));
        second.extend(messages(&mut world, second_peer));
        if world.game.clients[1].connection_state == STATE_IN_GAME {
            break;
        }
    }
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    first.extend(messages(&mut world, first_peer));
    second.extend(messages(&mut world, second_peer));

    let check_reveal = |world: &LiveWorld, stream: &[ServerMessage], seen: usize| {
        let guid = world.game.clients[seen].guid;
        let equipped: Vec<u32> = world.area.st.loot.as_ref().unwrap().inventories[seen]
            .items
            .iter()
            .filter(|item| item.mode == mode::EQUIPMENT && matches!(item.body_loc, body::RIGHT_ARM | body::LEFT_ARM))
            .map(|item| item.guid)
            .collect();
        assert_eq!(equipped.len(), 2, "active weapon and shield");
        let assigns: Vec<usize> = stream
            .iter()
            .enumerate()
            .filter(|(_, message)| matches!(message, ServerMessage::CreatePlayer(m) if m.unit_id == guid))
            .map(|(at, _)| at)
            .collect();
        assert_eq!(assigns.len(), 1, "one init of player {seen}: {stream:?}");
        // 0x59, its 0x75 roster update, the five init attributes, then the equipped items.
        let after: Vec<&ServerMessage> = stream[assigns[0] + 1..].iter().collect();
        let stats = after.iter().skip(1).take_while(|message| matches!(message, ServerMessage::UnitStat(m) if m.unit_id == guid)).count();
        assert_eq!(stats, 5, "the init attributes of player {seen}: {after:?}");
        let items: Vec<u32> = after[1 + stats..]
            .iter()
            .map_while(|message| match message {
                ServerMessage::ItemOwned(item) if item.action == ACTION_EQUIP_ON_BODY && item.owner_id == guid => Some(item.item_id),
                _ => None,
            })
            .collect();
        assert_eq!(items, equipped, "the equipped items of player {seen} in its init: {after:?}");
        assert_eq!(after[1 + stats + items.len()].opcode(), 0xAA, "state list follows active equipment");
        equipped
    };
    check_reveal(&world, &second, 0);
    check_reveal(&world, &first, 1);

    assert_eq!(world.area.move_item(&mut world.game, 0, &[0x60]), Some(Status::Ok));
    let players = super::players(&world.slots, &world.game, &world.area, &world.act_slot(0).world);
    let reveal = decode_messages(transition::player_init(&world.game, Some(&world.area), &players, 0, 1));
    assert_eq!(check_reveal(&world, &reveal, 0), alternate);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn allocation_and_respec_rescale_partly_depleted_resources_in_grant_order() {
    use super::{STAT_HITPOINTS, STAT_MANA, STAT_MAXHP, STAT_MAXMANA, STAT_MAXSTAMINA, STAT_STATPTS};
    const STAMINA: u32 = 10;
    let (mut world, _, _, _) = created_session(&test_data(), 1);
    let player = world.player_unit_id(0).unwrap() as usize;
    let unit = &mut world.area.st.units[player];
    unit.set(STAT_STATPTS, 2);
    unit.set(STAT_MAXMANA, 20 << 8);
    unit.set(STAT_MANA, 8 << 8);
    unit.set(STAT_MAXHP, 48 << 8);
    unit.set(STAT_HITPOINTS, 24 << 8);
    unit.set(STAT_MAXSTAMINA, 78 << 8);
    unit.set(STAMINA, 39 << 8);

    world.alloc_stat_point(0, &[0x3A, 1, 0]);
    world.alloc_stat_point(0, &[0x3A, 3, 0]);
    let unit = &mut world.area.st.units[player];
    // Mana scales 10/20 to 11/22. Life and stamina scale at half before the grant.
    assert_eq!((unit.stat(STAT_MANA), unit.stat(STAT_MAXMANA)), (11 << 8, 22 << 8));
    assert_eq!((unit.stat(STAT_HITPOINTS), unit.stat(STAT_MAXHP)), (27 << 8, 50 << 8));
    assert_eq!((unit.stat(STAMINA), unit.stat(STAT_MAXSTAMINA)), (81 << 7, 79 << 8));

    unit.set(STAT_HITPOINTS, 25 << 8);
    unit.set(STAMINA, 79 << 7);
    world.respec_player(0);
    let unit = &world.area.st.units[player];
    assert_eq!(unit.stat(STAT_STATPTS), 2);
    let vitals = world.game.clients[0].unit.as_ref().unwrap();
    assert_eq!((vitals.mana, vitals.hitpoints, vitals.stamina), (10 << 8, 24 << 8, 39 << 8));
    assert_eq!((unit.stat(STAT_MANA), unit.stat(STAT_HITPOINTS), unit.stat(STAMINA)), (vitals.mana, vitals.hitpoints, vitals.stamina));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn point_allocation_reports_base_attributes_and_keeps_current_values_in_vitals() {
    use super::{STAT_HITPOINTS, STAT_MANA, STAT_MAXHP, STAT_MAXMANA, STAT_MAXSTAMINA, STAT_STATPTS};
    const ENERGY: u32 = 1;
    const VITALITY: u32 = 3;
    const STAMINA: u32 = 10;

    let (mut world, _, _) = created_amazon(&test_data());
    let player = world.player_unit_id(0).unwrap() as usize;
    let unit = &mut world.area.st.units[player];
    unit.set(STAT_STATPTS, 2);
    let mut bonus = crate::monster::states::StatList::new(2, 1000, 0, unit.guid);
    bonus.set_stat(STAT_MAXMANA, 5 << 8, 0);
    unit.states.attach(bonus);

    for (attribute, expected) in [
        (ENERGY, &[ENERGY, STAT_STATPTS, STAT_MAXMANA][..]),
        (VITALITY, &[VITALITY, STAT_STATPTS, STAT_MAXHP, STAT_MAXSTAMINA][..]),
    ] {
        world.game.clients[0].changed_stats.clear();
        world.alloc_stat_point(0, &[0x3A, attribute as u8, 0]);
        let unit = &world.area.st.units[player];
        let base = |id| unit.base_stats().get(&id).copied().unwrap_or(0);
        let attributes: Vec<_> = expected.iter().map(|&id| (id as u16, base(id) as u32)).collect();
        assert_eq!(world.game.clients[0].changed_stats, attributes);
        let vitals = world.game.clients[0].unit.as_ref().unwrap();
        assert_eq!(vitals.max_mana, base(STAT_MAXMANA) + (5 << 8));
        assert_eq!(vitals.mana, unit.stat(STAT_MANA));
        assert_eq!(vitals.hitpoints, unit.stat(STAT_HITPOINTS));
        assert_eq!(vitals.stamina, unit.stat(STAMINA));
    }
}

/// Observers see base attributes including spent stat points, without item or chill modifiers. The
/// joiner's own initial attributes come from the save before the unit exists in the area.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn another_players_init_attributes_are_its_base_stats() {
    const STRENGTH: u32 = 0;
    const STATPTS: u32 = 4;
    const DEXTERITY: u32 = 2;
    const LEVEL: u32 = 12;
    const VELOCITYPERCENT: u32 = 67;
    const ATTACKRATE: u32 = 68;
    let data = test_data();
    let (mut world, first_peer, _) = created_amazon(&data);
    world.frame(1, BTreeMap::new()).unwrap();
    messages(&mut world, first_peer);

    let unit_of = |world: &LiveWorld, client: usize| {
        world.area.st.units.iter().position(|unit| unit.kind == 0 && unit.client == Some(client)).expect("the player's area unit")
    };
    let first = unit_of(&world, 0);
    let base = |world: &LiveWorld, unit: usize, stat: u32| world.area.st.units[unit].base_stats().get(&stat).copied().unwrap_or(0);
    let loaded_strength = base(&world, first, STRENGTH);
    // Allocate one point to strength.
    world.area.st.units[first].set(STATPTS, 1);
    world.alloc_stat_point(0, &[0x3A, STRENGTH as u8, 0]);
    assert_eq!(base(&world, first, STRENGTH), loaded_strength + 1, "the spent point raises the base strength");
    // A +25 strength item and a chill list of -50 velocitypercent and attackrate.
    let guid = world.area.st.units[first].guid;
    world.area.st.units[first].item_stats.insert(STRENGTH << 16, 25);
    let mut chill = crate::monster::states::StatList::new(2, 1000, 0, guid);
    chill.set_stat(VELOCITYPERCENT, -50, 0);
    chill.set_stat(ATTACKRATE, -50, 0);
    world.area.st.units[first].states.attach(chill);
    let unit = &world.area.st.units[first];
    assert_eq!(unit.stat(STRENGTH), loaded_strength + 1 + 25, "the item adds to the current strength");
    assert_eq!(unit.stat(VELOCITYPERCENT), 50, "the chill slows the player");
    let first_expected = [
        (VELOCITYPERCENT, 100),
        (ATTACKRATE, 100),
        (LEVEL, base(&world, first, LEVEL)),
        (STRENGTH, loaded_strength + 1),
        (DEXTERITY, base(&world, first, DEXTERITY)),
    ];
    messages(&mut world, first_peer);

    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: "Second", expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(&header_only("Second", AMAZON), &spec, &tables)
        .unwrap()
        .expect("the header-only save is accepted");
    let unit_id = NonZeroU32::new(2).unwrap();
    admission.load_for_peer(unit_id).unwrap();
    let player = admission.live_player(unit_id).unwrap();
    let second_expected = [
        (VELOCITYPERCENT, 100),
        (ATTACKRATE, 100),
        (LEVEL, i32::from(player.client.level)),
        (STRENGTH, player.strength),
        (DEXTERITY, player.dexterity),
    ];
    let second_peer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    world.admit(second_peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();

    let (mut first_stream, mut second_stream) = (Vec::new(), Vec::new());
    for _ in 0..50 {
        let frame = world.game.frame + 1;
        world.frame(frame, BTreeMap::new()).unwrap();
        first_stream.extend(messages(&mut world, first_peer));
        second_stream.extend(messages(&mut world, second_peer));
        if world.game.clients[1].connection_state == STATE_IN_GAME {
            break;
        }
    }
    let frame = world.game.frame + 1;
    world.frame(frame, BTreeMap::new()).unwrap();
    first_stream.extend(messages(&mut world, first_peer));
    second_stream.extend(messages(&mut world, second_peer));

    for (stream, seen, expected) in [(&second_stream, 0usize, first_expected), (&first_stream, 1usize, second_expected)] {
        let guid = world.game.clients[seen].guid;
        let at = stream
            .iter()
            .position(|message| matches!(message, ServerMessage::CreatePlayer(m) if m.unit_id == guid))
            .unwrap_or_else(|| panic!("the init of player {seen}: {stream:?}"));
        // 0x59, its 0x75 roster update, then the five init attributes.
        let stats: Vec<(u32, i32)> = stream[at + 2..]
            .iter()
            .map_while(|message| match message {
                ServerMessage::UnitStat(m) if m.unit_id == guid => Some((u32::from(m.stat), m.value as i32)),
                _ => None,
            })
            .collect();
        assert_eq!(stats, expected, "the init attributes of player {seen}: {:?}", &stream[at..]);
    }
}

/// Rewards fill inventory cells (0x9C action 4). Once the grid is full, required drops land on a
/// clear cell beside the player and optional rewards are discarded.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_rewards_fill_the_grid_then_drop_or_vanish() {
    use d2_gs::d2gs_messages::{ClientMessage, c2s, s2c};

    let data = test_data();
    let (mut world, peer, _) = created_amazon(&data);
    world.frame(1, BTreeMap::new()).unwrap();
    messages(&mut world, peer);
    let in_grid = |world: &LiveWorld| -> Vec<u32> {
        world.area.st.loot.as_ref().unwrap().inventories[0]
            .items
            .iter()
            .filter(|item| item.page == PAGE_INVENTORY && item.mode == mode::CONTAINER)
            .map(|item| item.guid)
            .collect()
    };
    let ground = |world: &LiveWorld| world.area.st.loot.as_ref().unwrap().items.len();
    let (grid_before, ground_before) = (in_grid(&world), ground(&world));
    const GRANTS: usize = 45;
    let reward = Request::RewardItem { client: 0, code: code(b"hp1 "), level: 0, quality: 2, must_drop: true };
    world.apply_quest_requests(vec![reward; GRANTS]).unwrap();
    let placed: Vec<u32> = in_grid(&world).into_iter().filter(|guid| !grid_before.contains(guid)).collect();
    let dropped = ground(&world) - ground_before;
    assert!(!placed.is_empty() && dropped > 0, "placed {} dropped {dropped}", placed.len());
    assert_eq!(placed.len() + dropped, GRANTS);
    let loot = world.area.st.loot.as_ref().unwrap();
    for item in loot.inventories[0].items.iter().filter(|item| placed.contains(&item.guid)) {
        assert_ne!(item.flags & flag::IDENTIFIED, 0);
        assert_eq!(item.code, code(b"hp1 "));
    }
    let player = world.area.st.units.iter().find(|unit| unit.client == Some(0)).unwrap().pos;
    for on_ground in &loot.items[ground_before..] {
        assert_eq!(on_ground.item.mode, mode::GROUND);
        let (dx, dy) = (on_ground.item.pos.0 - player.0, on_ground.item.pos.1 - player.1);
        assert!(dx.abs() < 100 && dy.abs() < 100, "dropped beside the player: {:?} {player:?}", on_ground.item.pos);
    }

    // The grid is full: a reward that need not drop is deleted.
    let (grid_full, ground_full) = (in_grid(&world).len(), ground(&world));
    world
        .apply_quest_requests(vec![Request::RewardItem { client: 0, code: code(b"hp1 "), level: 0, quality: 2, must_drop: false }])
        .unwrap();
    assert_eq!((in_grid(&world).len(), ground(&world)), (grid_full, ground_full));

    // Both the required reward and a subsequent gold pile are refresh drops. A
    // later link in each landing room must precede the drop in the update pass.
    let player = world.game.clients[0].guid;
    world.area.st.loot.as_mut().unwrap().inventory(0).gold = 100;
    world.apply(peer, &ClientMessage::DropGold(c2s::DropGold { unit_id: player, gold: 100 }).encode());
    assert_eq!(ground(&world), ground_full + 1);
    let markers = [ground_full - 1, ground_full].map(|i| {
        let drop = &world.area.st.loot.as_ref().unwrap().items[i];
        let sound = if i == ground_full { 0x0b } else { 0x0d };
        let marker = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 0, unit_id: player, sound });
        crate::egress::frame::link_object(&mut world.game, drop.room.unwrap(), vec![marker.encode()]);
        (drop.item.guid, sound)
    });
    world.frame(2, BTreeMap::new()).unwrap();
    let sent = messages(&mut world, peer);
    for (guid, sound) in markers {
        let at = sent.iter().position(|m| matches!(m, ServerMessage::PlaySound(s) if s.unit_id == player && s.sound == sound)).unwrap();
        let drops: Vec<_> = sent.iter().enumerate().filter_map(|(i, m)| match m {
            ServerMessage::ItemWorld(item) if item.item_id == guid => Some((i, item.action)),
            _ => None,
        }).collect();
        assert_eq!(drops.len(), 1);
        assert!(drops[0].0 > at);
        assert_eq!(drops[0].1, 2);
    }
    let put: Vec<u32> = sent
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) if item.action == 4 => Some(item.item_id),
            _ => None,
        })
        .collect();
    assert!(placed.iter().all(|guid| put.contains(guid)), "every placed reward goes out with action 4: {put:?}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_hire_uses_the_first_available_offer_without_a_purchase_or_replacement() {
    check_quest_hire(0x96);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gidbinn_asheara_hires_the_first_available_iron_wolf_without_charging_or_replacing() {
    check_quest_hire(0xfc);
}

fn check_quest_hire(npc: i32) {
    use crate::npc::rolls::{HireSlot, hireling_entry};

    let (mut world, peer, _) = created_amazon(&test_data());
    world.frame(1, BTreeMap::new()).unwrap();
    messages(&mut world, peer);
    let reward = Request::HireMerc { client: 0, npc };
    world.apply_quest_requests(vec![reward.clone()]).unwrap();
    assert!(world.area.npc_hireling(0).is_none(), "no hire list yet");

    let tables = world.npc.tables.as_ref().unwrap();
    let row = hireling_entry(&tables.hirelings, true, npc, 0).unwrap();
    let (first, class) = (row.name_first, row.class);
    let seller = world.npc.control.npc(npc).unwrap();
    seller.hirelings_ready = true;
    seller.hire = (0..4u16)
        .map(|i| HireSlot { name: first + i, seed: 11 + u32::from(i), offered: i != 0, active: i == 1 })
        .collect();
    let gold = world.area.st.loot.as_ref().unwrap().inventories[0].gold;
    world.apply_quest_requests(vec![reward.clone()]).unwrap();
    let (guid, _, dead) = world.area.npc_hireling(0).expect("free hireling");
    assert!(!dead);
    assert_eq!(world.area.npc_view(guid).unwrap().class, class);
    let inventory = &world.area.st.loot.as_ref().unwrap().inventories[0];
    assert_eq!((inventory.gold, inventory.hireling), (gold, Some(guid)));
    let sent = messages(&mut world, peer);
    let Some(ServerMessage::QuestSpecial(special)) = sent.first() else { panic!("missing hire announcement") };
    assert_eq!(special.quest, 2);
    assert_eq!(special.payload[..2], (first + 2).to_le_bytes());
    assert!(sent.iter().any(|message| matches!(message,
        ServerMessage::AssignMerc(merc) if merc.pet_id == guid && merc.name_seed == 13 && merc.name_string == u32::from(first + 2)
    )));
    assert!(!sent.iter().any(|message| matches!(message,
        ServerMessage::NpcTransaction(_) | ServerMessage::MercForHire(_) | ServerMessage::MercListStart(_)
    )));

    world.apply_quest_requests(vec![reward]).unwrap();
    assert_eq!(world.area.npc_hireling(0).unwrap().0, guid);
    let slots = &world.npc.control.npc(npc).unwrap().hire;
    assert!(slots[2].active && !slots[3].active);
    assert!(messages(&mut world, peer).is_empty());
}

/// One item made by the item area, set to a carried place as a save holds it.
pub(super) fn carried(loot: &mut crate::item::ground::Loot, code: [u8; 4], item_mode: u8, page: u8, pos: (i32, i32)) -> crate::item::generate::Item {
    let mut map = crate::path::CollisionMap::default();
    let guid = loot.place(&mut map, code, (100, 100), 1, true, None).unwrap();
    let index = loot.find(guid).unwrap();
    let mut item = loot.take_from_ground(&mut map, index);
    item.mode = item_mode;
    item.page = page;
    item.pos = pos;
    item.body_loc = 0;
    // The first update clears the new-item flag before saving.
    item.flags &= !flag::NEW;
    item
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_iron_golem_saves_equipment_across_recasts_and_removal() {
    use crate::item::generate::{PAGE_NONE, stat};
    use crate::monster::live::combat::merc_load::{PETTYPE_GOLEM, SKILL_IRON_GOLEM};

    let data = test_data();
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let load = |bytes: &[u8]| {
        let mut host = CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().unwrap();
        let id = NonZeroU32::new(1).unwrap();
        host.load_for_peer(id).unwrap();
        let player = host.live_player(id).unwrap();
        (host, player)
    };
    let join = |player: &super::LivePlayer| {
        let mut world = LiveWorld::create(&DataRoot::legacy(&data), player, 1).unwrap();
        world.admit(peer, player.client.clone(), player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        world
    };
    let cast = |world: &mut LiveWorld, code, socketed: bool| {
        let st = &mut world.area.st;
        let owner = st.units.iter().find(|u| u.client == Some(0)).unwrap();
        let loot = st.loot.as_mut().unwrap();
        let guid = loot.place(&mut st.map, code, owner.pos, owner.room.unwrap(), true, None).unwrap();
        if socketed {
            let ruby = carried(loot, *b"gcr ", mode::SOCKETED, PAGE_NONE, (0, 0));
            let index = loot.find(guid).unwrap();
            let sword = &mut loot.items[index].item;
            sword.flags |= flag::SOCKETED;
            sword.set(stat::ITEM_NUMSOCKETS, 1);
            sword.socketed.push(ruby);
        }
        let owner = owner.id;
        st.combat.summon.item_target.insert(owner, guid);
        world.area.with_ctx(|ctx| {
            assert!(ctx.nec_start(owner, SKILL_IRON_GOLEM, 1));
            ctx.nec_do(owner, SKILL_IRON_GOLEM, 1);
        });
        assert!(world.area.st.loot.as_ref().unwrap().find(guid).is_none());
        owner
    };
    let save = |host: &mut CharacterAdmission, world: &mut LiveWorld| {
        host.set_live_save(world.save_state(peer));
        host.network_save().unwrap().unwrap()
    };

    let (mut host, mut player) = load(&header_only(NAME, 2));
    player.skills.push((SKILL_IRON_GOLEM, 1));
    let mut world = join(&player);
    world.slots[0].as_mut().unwrap().skills_dirty = true;
    cast(&mut world, *b"ssd ", true);
    let first = save(&mut host, &mut world);
    drop(world);

    let (mut host, player) = load(&first);
    let item = player.golem.as_ref().expect("the consumed sword");
    assert_eq!((item.code, item.mode), (*b"ssd ", d2_items::item_codec::MODE_EQUIP));
    assert_eq!(item.socketed[0].code, *b"gcr ");
    let mut world = join(&player);
    let summon = &mut world.area.st.combat.summon;
    let (&golem, worn) = summon.equipment.iter()
        .find_map(|(id, items)| items.first().filter(|item| item.code == u32::from_le_bytes(*b"ssd ")).map(|item| (id, item)))
        .expect("the restored golem wears the sword");
    assert_eq!(worn.socketed[0].code, u32::from_le_bytes(*b"gcr "));
    let equipment = summon.equipment.remove(&golem).unwrap();
    assert!(world.area.golem_save_data(0).is_none(), "a summon request alone cannot restore the item");
    world.area.st.combat.summon.equipment.insert(golem, equipment);

    let owner = cast(&mut world, *b"lsd ", false);
    let second = save(&mut host, &mut world);
    let replacement = load(&second).1.golem.unwrap();
    assert_eq!(replacement.code, *b"lsd ");
    assert!(replacement.socketed.is_empty());

    // The loaded save still has the first sword. Neither losing the skill nor dismissing
    // the replacement should bring that sword back.
    world.area.st.combat.skill_levels.get_mut(&owner).unwrap().remove(&SKILL_IRON_GOLEM);
    assert!(load(&save(&mut host, &mut world)).1.golem.is_none());
    world.area.set_learned_skills(0, &[(SKILL_IRON_GOLEM, 1)]);
    let guid = world.area.st.combat.summon.pets[&owner][PETTYPE_GOLEM].pets[0];
    world.area.with_ctx(|ctx| ctx.remove_pet_by_guid(owner, guid, true));
    world.remove(peer);
    let cleared = save(&mut host, &mut world);
    assert!(cleared.ends_with(b"jfkf\0"));
    assert!(load(&cleared).1.golem.is_none());
}

/// Discard records on occupied cells and place stored records after their parent in the grid. A
/// second cursor item replaces the first even though both are announced. Save only surviving items.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_join_whose_load_frees_records_keeps_the_rest_live_and_saves_without_them() {
    use std::sync::Arc;

    use crate::item::{generate::PAGE_NONE, ground::Loot, serialize};

    let data = test_data();
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(&header_only(NAME, AMAZON), &spec, &tables).unwrap().expect("accepted");
    let unit_id = NonZeroU32::new(1).unwrap();
    admission.load_for_peer(unit_id).unwrap();
    let mut player = admission.live_player(unit_id).unwrap();
    player.created = false;
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();

    // The saved list: a buckler holding a stored key, a key, a second key on the same cell, a
    // potion in the belt, then two hand records.
    let loot_data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let mut probe = Loot::new(Arc::clone(&loot_data), 1);
    let mut buckler = carried(&mut probe, *b"buc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    buckler.socketed.push(carried(&mut probe, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (5, 0)));
    let records = [
        buckler,
        carried(&mut probe, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (3, 0)),
        carried(&mut probe, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (3, 0)),
        carried(&mut probe, *b"hp1 ", mode::BELT, PAGE_NONE, (0, 0)),
        carried(&mut probe, *b"key ", mode::CURSOR, PAGE_NONE, (0, 0)),
        carried(&mut probe, *b"tsc ", mode::CURSOR, PAGE_NONE, (0, 0)),
    ];
    let mut list = b"JM".to_vec();
    list.extend_from_slice(&(records.len() as u16).to_le_bytes());
    for record in &records {
        list.extend(serialize::serialize_item_save(&loot_data.tables, record).unwrap());
    }
    let saved = d2_save::item_save::read_item_list(&list, &mut 0, loot_data.item_save.as_ref().unwrap()).unwrap();
    assert_eq!(saved.len(), records.len());
    player.items = Some((saved, list.clone()));

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let load = std::cell::RefCell::new(Vec::new());
    world
        .admit(peer, player.client.clone(), &player, &[], None, &|_, messages, _| {
            load.borrow_mut().extend_from_slice(messages);
            Ok(())
        })
        .unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let code = |c: &[u8; 4]| u32::from_le_bytes(*c);
    let inventory = loot.inventory(0);
    let live: Vec<(u32, u8, (i32, i32))> = inventory.items.iter().map(|i| (i.code, i.mode, i.pos)).collect();
    assert_eq!(
        live,
        vec![
            (code(b"buc "), mode::CONTAINER, (0, 0)),
            (code(b"key "), mode::CONTAINER, (5, 0)),
            (code(b"key "), mode::CONTAINER, (3, 0)),
            (code(b"hp1 "), mode::BELT, (0, 0)),
            (code(b"tsc "), mode::CURSOR, (0, 0)),
        ],
        "the live player holds the kept items"
    );
    assert!(inventory.items[0].socketed.is_empty(), "the key saved after the buckler is in the grid");
    let kept: Vec<u32> = inventory.items.iter().map(|i| i.guid).collect();

    world.frame(1, BTreeMap::new()).unwrap();
    let mut joined = load.into_inner();
    joined.extend(messages(&mut world, peer));
    let sent: Vec<(u8, u32)> = joined
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) => Some((item.action, item.item_id)),
            _ => None,
        })
        .collect();
    let to_cursor: Vec<u32> = sent.iter().filter(|(action, _)| *action == crate::item::serialize::action::TO_CURSOR).map(|&(_, guid)| guid).collect();
    assert_eq!(to_cursor.len(), 2, "both hand records go to the cursor: {sent:?}");
    assert!(!kept.contains(&to_cursor[0]) && to_cursor[1] == kept[4], "the replaced one first: {sent:?}");
    let mut placed: Vec<u32> = sent.iter().map(|&(_, guid)| guid).filter(|guid| kept.contains(guid)).collect();
    placed.sort_unstable();
    placed.dedup();
    assert_eq!(placed.len(), kept.len(), "every kept item reaches the owner: {sent:?}");
    assert_eq!(sent.len(), kept.len() + 1, "nothing else: {sent:?}");

    // The next save writes the live items: the freed key and the replaced hand key are gone.
    let (saved_list, _) = world.save_state(peer).carried.expect("the items are live");
    let written = d2_save::item_save::read_item_list(&saved_list, &mut 0, loot_data.item_save.as_ref().unwrap()).unwrap();
    let written: Vec<([u8; 4], u32)> = written.iter().map(|r| (r.code, r.mode)).collect();
    assert_eq!(written, vec![(*b"buc ", 0), (*b"key ", 0), (*b"key ", 0), (*b"hp1 ", 2), (*b"tsc ", 4)]);
    assert_ne!(saved_list, list);
}

/// A tome's 0x22 names the corpse. Assign the body to the owner only at town placement, then
/// deliver it with the room's units. Saves preserve the most valuable body, break ties in favor of
/// the later one and clear the list when no items remain.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_join_loads_the_saved_dead_body_and_saves_the_most_valuable_body() {
    use std::sync::Arc;

    use crate::item::{generate::PAGE_NONE, ground::Loot, serialize};

    let data = test_data();
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(&header_only(NAME, AMAZON), &spec, &tables).unwrap().expect("accepted");
    let unit_id = NonZeroU32::new(1).unwrap();
    admission.load_for_peer(unit_id).unwrap();
    let mut player = admission.live_player(unit_id).unwrap();
    player.created = false;
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();

    let loot_data = Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let mut probe = Loot::new(Arc::clone(&loot_data), 1);
    let list_of = |records: &[crate::item::generate::Item]| {
        let mut list = b"JM".to_vec();
        list.extend_from_slice(&(records.len() as u16).to_le_bytes());
        for record in records {
            list.extend(serialize::serialize_item_save(&loot_data.tables, record).unwrap());
        }
        let saved = d2_save::item_save::read_item_list(&list, &mut 0, loot_data.item_save.as_ref().unwrap()).unwrap();
        (saved, list)
    };
    player.items = Some(list_of(&[carried(&mut probe, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (0, 0))]));
    // The body: a cap on the head (body location 1) and a tome in the grid.
    let mut cap = carried(&mut probe, *b"cap ", mode::EQUIPMENT, PAGE_NONE, (1, 0));
    cap.body_loc = 1;
    let tome = carried(&mut probe, *b"tbk ", mode::CONTAINER, PAGE_INVENTORY, (2, 0));
    player.corpse = Some(Some(list_of(&[cap.clone(), tome.clone()])));
    cap.flags |= flag::DISABLED;
    let (_, body_list) = list_of(&[cap, tome]);
    let owner = player.client.guid;

    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let load = std::cell::RefCell::new(Vec::new());
    world
        .admit(peer, player.client.clone(), &player, &[], None, &|_, messages, _| {
            load.borrow_mut().extend_from_slice(messages);
            Ok(())
        })
        .unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    let loot = world.area.st.loot.as_ref().unwrap();
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    assert_eq!(world.game.clients[0].corpses.len(), 1, "the owner's corpse list holds the body");
    let corpse = world.game.clients[0].corpses[0];
    assert_ne!(corpse, owner);
    let body = loot.corpses.iter().find(|body| body.guid == corpse).expect("the body holds its items");
    let held: Vec<(u32, u8)> = body.inventory.items.iter().map(|i| (i.code, i.mode)).collect();
    assert_eq!(held, vec![(u32::from_le_bytes(*b"cap "), mode::EQUIPMENT), (u32::from_le_bytes(*b"tbk "), mode::CONTAINER)]);
    let unit = world.area.st.combat.corpses.iter().find(|c| c.guid == corpse).expect("the body lies in the act");
    let at = unit.pos;
    assert!(world.area.st.map.room_contains(unit.room.map(|room| room as usize), at.0, at.1), "the body's room holds its point");

    world.frame(1, BTreeMap::new()).unwrap();
    let mut joined = load.into_inner();
    joined.extend(messages(&mut world, peer));
    check_private_body_inventory(&joined, corpse);
    let encoded: Vec<Vec<u8>> = joined.iter().map(ServerMessage::encode).collect();
    let assign = crate::egress::writers::corpse_assign(true, owner, corpse);
    let placement = joined.iter().position(|m| matches!(m, ServerMessage::LoadMonsterCofs(_))).expect("town placement");
    let assignments: Vec<_> = encoded.iter().enumerate().filter_map(|(i, m)| (*m == assign).then_some(i)).collect();
    assert_eq!(assignments, [placement + 1], "the owner first receives the assignment after placement");
    let skill = encoded.iter().find(|m| m[0] == 0x22 && m[3..7] == corpse.to_le_bytes()).expect("the tome's 0x22 for the body");
    assert_eq!(skill[11], 1, "the body's 0x22 marks a body");
    assert!(
        encoded.iter().any(|m| m[0] == 0x59 && m[1..5] == corpse.to_le_bytes()),
        "the owner sees the body in the town"
    );

    // The body's equipment check disables the cap. The stored tome is unchanged.
    let save = world.save_state(peer);
    assert_eq!(save.corpse, Some(Some((at.0 as u32, at.1 as u32, body_list.clone()))));

    // Two bodies of equal worth: the later one; a body worth more: that one.
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut second = loot.corpses[0].inventory.clone();
    second.player_guid = corpse + 1;
    loot.corpses.push(crate::item::corpse::CorpseInventory { guid: corpse + 1, owner_client: 0, room: None, inventory: second });
    let mut later = world.area.st.combat.corpses.iter().find(|c| c.guid == corpse).unwrap().clone();
    later.guid = corpse + 1;
    later.pos = (at.0 + 3, at.1);
    world.area.st.combat.corpses.push(later);
    let (_, _, list) = world.save_state(peer).corpse.unwrap().unwrap();
    assert_eq!(list, body_list);
    assert_eq!(world.save_state(peer).corpse.unwrap().unwrap().0, at.0 as u32 + 3, "a tie saves the later body");
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut extra = loot.corpses[0].inventory.items[1].clone();
    extra.pos = (4, 0);
    loot.corpses[0].inventory.items.push(extra);
    assert_eq!(world.save_state(peer).corpse.unwrap().unwrap().0, at.0 as u32, "the body worth more");

    // No body with items: an empty corpse list.
    for body in &mut world.area.st.loot.as_mut().unwrap().corpses {
        body.inventory.items.clear();
    }
    assert_eq!(world.save_state(peer).corpse, Some(None));
}

#[path = "live_world_corpse_recovery_tests.rs"]
mod corpse_recovery;
