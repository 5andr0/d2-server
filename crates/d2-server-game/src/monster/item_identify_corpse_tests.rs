//! Walking to a corpse, recovering experience, NPC interaction state, broken equipment and
//! identification.

use std::sync::Arc;

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::items::ItemAction;

use super::inventory_moves::{LOOT_SEED, carry, equipped, install_arms, item_packets, loot_area, loot_data, move_packet, of, stored};
use super::*;
use crate::item::body::{FLAG_BROKEN, FLAG_RESTORED};
use crate::item::generate::{Item, flag};
use crate::item::ground::Loot;
use crate::item::pickup::{Status, Update};
use crate::item::serialize::action;
use crate::monster::encounter::LootConfig;
use crate::quest::Quests;

/// Event sound IDs for periodic stats and hover removal.
const SOUND_BREAK: u16 = 9;
const SOUND_IDENTIFY: u16 = 6;
/// Quantity stat.
const QUANTITY: u32 = 70;

fn inventory(area: &Area) -> &crate::item::pickup::Inventory {
    area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap()
}

fn item(area: &Area, guid: u32) -> Option<&Item> {
    inventory(area).items.iter().find(|i| i.guid == guid)
}

fn item_mut(area: &mut Area, guid: u32) -> &mut Item {
    area.st.loot.as_mut().unwrap().inventory(0).items.iter_mut().find(|i| i.guid == guid).unwrap()
}

fn strong(area: &mut Area) {
    let u = &mut area.st.units[0];
    u.set(stat::STRENGTH, 100);
    u.set(stat::DEXTERITY, 100);
    u.set(stat::LEVEL, 30);
}

fn game() -> crate::egress::frame::Game {
    crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() }
}

/// The packets queued to client 0 since the last call.
fn take_queued(game: &mut crate::egress::frame::Game) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = game.clients[0].queue.chain().concat();
    game.clients[0].queue = Default::default();
    // The queue holds frames only (the handshake goes out with the first flush).
    let mut rest = &bytes[..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(mut size) = s2c_frame_len(rest) else {
            panic!("unsplittable server packet {:02x?}", &rest[..rest.len().min(16)])
        };
        // Packet 0x3E always sends 34 bytes with zero padding after the bit payload.
        if rest[0] == 0x3E {
            size = 34;
        }
        out.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    out
}

fn icon_cleared(guid: u32) -> Vec<u8> {
    let mut p = vec![0x3F, 0xFF];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(&0xFFFFu16.to_le_bytes());
    p
}

fn use_done(guid: u32) -> Vec<u8> {
    let mut p = vec![0x7C, 4];
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

fn item_state(item_id: u32, flag: u32) -> Vec<u8> {
    ServerMessage::SetItemState(s2c::SetItemState { unit_type: 0, unit_id: ARCHER_GUID, item_id, flag, set: flag }).encode()
}

/// A broken equipped sword has no item command. Send 0x7D to the owner and observers and sound 9 to
/// the owner. Only the owner sees a stored item break or recover.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn broken_weapon_sends_set_item_broken() {
    let (mut area, g) = loot_area(&[(b"ssd ", |i| equipped(4)(i)), (b"hax ", |i| stored(0, 0, None)(i))]);
    let (sword, axe) = (g[0], g[1]);
    strong(&mut area);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    area.st.loot.as_mut().unwrap().end_frame();
    area.with_ctx(|ctx| ctx.break_item(0, false));
    assert_eq!(item(&area, sword).unwrap().flags & FLAG_BROKEN, FLAG_BROKEN);
    assert_eq!(inventory(&area).sound, Some(SOUND_BREAK));
    let loot = area.st.loot.as_mut().unwrap();
    let owner = loot.updated_item_packets(0, ARCHER_GUID);
    assert_eq!(owner, vec![item_state(sword, 0x100)]);
    let seen = loot.observer_packets(0, ARCHER_GUID, true);
    assert_eq!(seen, vec![item_state(sword, 0x100)]);
    // The broken flag survives the update pass.
    loot.end_frame();
    assert_eq!(item(&area, sword).unwrap().flags & FLAG_BROKEN, FLAG_BROKEN);
    let loot = area.st.loot.as_mut().unwrap();
    // A break takes precedence if the axe breaks again before its restore notice goes out.
    for (flags, expected) in [(FLAG_BROKEN, 0x100), (FLAG_RESTORED, 0x200), (FLAG_RESTORED | FLAG_BROKEN, 0x100)] {
        let inv = loot.inventory(0);
        let item = inv.items.iter_mut().find(|i| i.guid == axe).unwrap();
        item.flags = (item.flags & !(FLAG_BROKEN | FLAG_RESTORED)) | flags;
        inv.upsert(axe, Update::UnitEx(action::UPDATE_STATS));
        assert_eq!(loot.updated_item_packets(0, ARCHER_GUID), vec![item_state(axe, expected)]);
        assert!(loot.observer_packets(0, ARCHER_GUID, true).is_empty());
        loot.end_frame();
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn invalid_stored_item_targets_preserve_the_identify_cursor() {
    let (mut area, g) = loot_area(&[
        (b"isc ", |i| stored(0, 0, None)(i)),
        (b"ssd ", |i| equipped(4)(i)),
        (b"hax ", |i| stored(1, 0, None)(i)),
        (b"isc ", |i| stored(3, 0, None)(i)),
    ]);
    let (scroll, sword, axe) = (g[0], g[1], g[2]);
    let loot = area.st.loot.as_mut().unwrap();
    let other_scroll = loot.inventory(0).items.pop().unwrap();
    let foreign = other_scroll.guid;
    loot.inventory(1).items.push(other_scroll);
    loot.end_frame();
    let mut game = game();
    assert_eq!(area.use_stored_item(&mut game, 0, scroll, false, None), Some(Status::Ok));
    assert_ne!(item(&area, scroll).unwrap().flags & flag::CURSOR, 0);
    take_queued(&mut game);

    for target in [0xDEAD, foreign, sword] {
        assert_eq!(area.use_stored_item(&mut game, 0, target, false, None), Some(Status::BadTarget), "target {target}");
        assert_ne!(item(&area, scroll).unwrap().flags & flag::CURSOR, 0);
        assert!(take_queued(&mut game).is_empty());
    }

    // The stored axe passes the target check. Its usability is checked after clearing the cursor.
    assert_eq!(area.use_stored_item(&mut game, 0, axe, false, None), Some(Status::BadParams));
    assert_eq!(item(&area, scroll).unwrap().flags & flag::CURSOR, 0);
    assert_eq!(take_queued(&mut game), vec![icon_cleared(scroll)]);
}

fn check_identify_update(area: &mut Area, guid: u32) {
    let loot = area.st.loot.as_mut().unwrap();
    let packets = item_packets(&loot.updated_item_packets(0, ARCHER_GUID));
    let updates = of(&packets, guid);
    assert_eq!(updates.len(), 1, "{packets:?}");
    let update = updates[0];
    assert_eq!((update.opcode, update.action, update.owner), (0x9D, ItemAction::UpdateStats, Some(ARCHER_GUID)));
    let mask = flag::IDENTIFIED | flag::RELOAD;
    assert_eq!(update.flags & mask, mask);
    loot.end_frame();
    assert_eq!(item(area, guid).unwrap().flags & mask, flag::IDENTIFIED);
}

/// Identification consumes a scroll or one tome charge. Reusing the tome on an identified item
/// clears the cursor without spending a charge. Check packet size and ownership errors.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn identify_scroll_and_tome_on_carried_items() {
    let (mut area, g) = loot_area(&[
        (b"isc ", |i| stored(0, 0, None)(i)),
        (b"ibk ", |i| stored(1, 0, Some(5))(i)),
        (b"ssd ", |i| stored(3, 0, None)(i)),
        (b"hax ", |i| stored(5, 0, None)(i)),
    ]);
    let (scroll, tome, sword, axe) = (g[0], g[1], g[2], g[3]);
    strong(&mut area);
    for guid in [sword, axe] {
        item_mut(&mut area, guid).flags &= !flag::IDENTIFIED;
    }
    let mut game = game();
    area.st.loot.as_mut().unwrap().end_frame();

    // The scroll: init, then the spell on the sword.
    assert_eq!(area.use_stored_item(&mut game, 0, scroll, false, None), Some(Status::Ok));
    let init = take_queued(&mut game);
    assert!(init.iter().any(|p| p[0] == 0x3F && p[1] != 0xFF && p[2..6] == scroll.to_le_bytes()), "{init:02x?}");
    assert_ne!(item(&area, scroll).unwrap().flags & flag::CURSOR, 0);
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x27, &[sword, scroll])), Some(Status::Ok), "{:#?}", area.st.events);
    let used = take_queued(&mut game);
    assert_ne!(item(&area, sword).unwrap().flags & flag::IDENTIFIED, 0);
    assert!(item(&area, scroll).is_none(), "the scroll is consumed");
    let removal = of(&item_packets(&used), scroll).into_iter().map(|w| (w.opcode, w.flags & 0x20)).collect::<Vec<_>>();
    assert_eq!(removal, vec![(0x9D, 0x20)], "{used:02x?}");
    assert_eq!(inventory(&area).sound, Some(SOUND_IDENTIFY));
    assert!(inventory(&area).updates.contains(&(sword, Update::UnitEx(action::UPDATE_STATS))));
    check_identify_update(&mut area, sword);

    // The tome: one charge less, the tome stays.
    assert_eq!(area.use_stored_item(&mut game, 0, tome, false, None), Some(Status::Ok));
    take_queued(&mut game);
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x27, &[axe, tome])), Some(Status::Ok));
    let used = take_queued(&mut game);
    assert_ne!(item(&area, axe).unwrap().flags & flag::IDENTIFIED, 0);
    assert_eq!(crate::item::stack::current(item(&area, tome).unwrap(), QUANTITY), 4);
    let charge = crate::item::stack::update_item_stats(tome, true, QUANTITY, 4, 0);
    let at = |p: &Vec<u8>| used.iter().position(|q| q == p);
    let (charge_at, done_at) = (at(&charge), at(&use_done(tome)));
    assert!(charge_at.is_some() && done_at.is_some() && charge_at < done_at, "{used:02x?}");
    assert!(used.iter().any(|p| *p == icon_cleared(tome)), "{used:02x?}");
    check_identify_update(&mut area, axe);

    // The tome on the identified axe: the spell fails.
    assert_eq!(area.use_stored_item(&mut game, 0, tome, false, None), Some(Status::Ok));
    take_queued(&mut game);
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x27, &[axe, tome])), Some(Status::Ok));
    let failed = take_queued(&mut game);
    assert_eq!(crate::item::stack::current(item(&area, tome).unwrap(), QUANTITY), 4);
    assert_eq!(failed, vec![icon_cleared(tome), use_done(tome)]);
    assert_eq!(item(&area, axe).unwrap().flags & flag::RELOAD, 0);

    // The handler's answers.
    assert_eq!(area.move_item(&mut game, 0, &[0x27, 0, 0, 0, 0]), Some(Status::BadParams));
    assert_eq!(area.move_item(&mut game, 0, &move_packet(0x27, &[0xDEAD, tome])), Some(Status::BadTarget));
}

/// An NPC with AI accepts item interaction without a player record. A new state-0 record blocks it
/// until 0x2F advances it to 1. Reject missing or distant targets and invalid packet sizes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn npc_state_isnt_zero_follows_the_sub_ai_state() {
    use crate::item::pickup::InteractTarget;
    use crate::monster::live::quest_hooks::npc_state_isnt_zero;
    let (mut area, _) = loot_area(&[]);
    let mut game = game();
    let npc = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER).unwrap().id;
    let guid = area.st.units[npc as usize].guid;
    assert!(area.st.units[npc as usize].ai.is_some());
    assert!(npc_state_isnt_zero(&area.st, Some(npc), 0));
    assert!(!npc_state_isnt_zero(&area.st, None, 0));
    area.st.loot.as_mut().unwrap().inventory(0).interact = Some((1, guid));
    let target = |area: &mut Area, game: &mut crate::egress::frame::Game| {
        area.move_item(game, 0, &[0x1C]);
        inventory(area).interact_target
    };
    assert_eq!(target(&mut area, &mut game), InteractTarget::Monster { npc_state: true });

    let mut quests = Quests::new(1, true, 0);
    quests.sessions.push((guid, 0));
    area.set_quests(quests);
    assert!(!npc_state_isnt_zero(&area.st, Some(npc), 0));
    assert!(npc_state_isnt_zero(&area.st, Some(npc), 1), "another player's record");
    assert_eq!(target(&mut area, &mut game), InteractTarget::Monster { npc_state: false });

    let packet = |guid: u32| {
        let mut p = vec![0x2F, 1, 0, 0, 0];
        p.extend_from_slice(&guid.to_le_bytes());
        p
    };
    assert_eq!(area.npc_state_interact(&mut game, 0, &packet(guid)[..5]), Status::BadParams);
    assert_eq!(area.npc_state_interact(&mut game, 0, &packet(0xDEAD)), Status::BadTarget);
    let home = area.st.units[0].pos;
    area.st.units[0].pos = (area.st.units[npc as usize].pos.0 + 11, home.1);
    assert_eq!(area.npc_state_interact(&mut game, 0, &packet(guid)), Status::BadTarget);
    assert!(!npc_state_isnt_zero(&area.st, Some(npc), 0));
    area.st.units[0].pos = home;
    assert_eq!(area.npc_state_interact(&mut game, 0, &packet(guid)), Status::Ok);
    assert!(npc_state_isnt_zero(&area.st, Some(npc), 0));
    assert_eq!(target(&mut area, &mut game), InteractTarget::Monster { npc_state: true });
    // A new interaction starts in state 0 again.
    let quests = area.quests_mut().unwrap();
    quests.sessions.clear();
    quests.sessions.push((guid, 0));
    assert!(npc_state_isnt_zero(&area.st, Some(npc), 0), "the moved record of the old session stays until a begin");
}

/// After resurrection, walk 14 subtiles to the sword and back to the corpse. The observer sees the
/// targeted walk. Arrival retries pickup, unassigns the body for both clients and awards the stored
/// share of 400 lost experience.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_walks_to_her_body_and_takes_her_experience_back() {
    const CORPSE: u32 = 3;
    let data = loot_data();
    let mut probe = Loot::new(Arc::clone(&data), LOOT_SEED);
    let spare = probe.place(&mut crate::path::CollisionMap::default(), *b"ssd ", (100, 114), 1, true, None).unwrap();
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 200, None);
    config.spawns.clear();
    config.frames = 240;
    config.loot = Some(LootConfig { data: Arc::clone(&data), forced_seed: LOOT_SEED, ground: vec![(*b"ssd ", 100, 114, 1, None)], carried: Vec::new() });
    let mut script = logon(0, b"Archer");
    let mut commands = Vec::new();
    let mut step = |frame: u32, command: Command, packet: Vec<u8>| {
        script.extend(packet);
        commands.push((frame, command));
    };
    step(20, Command::PlayerDeath { unit: 0 }, Vec::new());
    step(30, Command::Resurrect { client: 0 }, vec![0x41]);
    step(35, Command::Interact { client: 0 }, move_packet(0x16, &[4, spare, 0]));
    step(110, Command::Interact { client: 0 }, move_packet(0x16, &[0, CORPSE, 0]));
    config.commands = commands;
    let (archer, observer, report) = serve_script(config, script, move |area| {
        carry(area.st.loot.as_mut().unwrap(), b"qui ", equipped(3));
        install_arms(area);
        area.st.combat.exp_loss.insert(0, 400);
        strong(area);
    });
    let (archer, observer) = (packets(&archer), packets(&observer));
    let log = format!("{:#?}\n{:#?}\n{:?}", report.interactions, unported(&report), report.tracks.iter().filter(|t| t.1 == 0).collect::<Vec<_>>());

    assert_eq!(report.interactions.iter().map(|i| (i.0, i.2)).collect::<Vec<_>>(), vec![(35, Status::Ok), (110, Status::Ok)], "{log}");
    // The walk messages to the observer: toward the sword (type 4), then the body (type 0).
    let walks: Vec<(u8, u32)> = observer
        .iter()
        .filter(|p| p[0] == 0x10 && p[2..6] == ARCHER_GUID.to_le_bytes())
        .map(|p| (p[7], u32::from_le_bytes(p[8..12].try_into().unwrap())))
        .collect();
    assert!(walks.contains(&(4, spare)), "{walks:?}\n{log}");
    assert!(walks.contains(&(0, CORPSE)), "{walks:?}\n{log}");
    // The sword reached the inventory, the body is gone and its experience came back.
    assert!(report.ground_items.iter().all(|g| g.0 != spare), "{log}");
    assert!(report.corpses.is_empty(), "{log}");
    let unassign = crate::egress::writers::corpse_assign(false, ARCHER_GUID, CORPSE);
    assert_eq!((count(&archer, &unassign), count(&observer, &unassign)), (1, 1), "{log}");
    let body_xp = crate::monster::live::combat::death_tail::corpse_experience(400) as u32;
    assert_ne!(body_xp, 0);
    let gains: Vec<u32> = report.events.iter().filter_map(|e| match e { Event::Experience { unit: 0, gain, .. } => Some(*gain), _ => None }).collect();
    assert_eq!(gains, vec![body_xp], "{log}");
    // The egress unit carries the gain (the save and the 0x1A-0x1C stream read it).
    assert_eq!(report.final_experience[0], body_xp, "{log}");
    assert!(!unported(&report).iter().any(|u| u.contains("walk start") || u.contains("experience")), "{log}");
}
