//! Both throw skills use the same mouse button. The first equipped weapon is
//! the primary even when it occupies the physical left arm.

use super::*;
use d2_gs::{movement::PlayerMessage, skill_casts::CastPacket};
use d2_items::items::ItemAction;

const BARBARIAN: u8 = 4;
const THROW: u16 = 2;
const LEFT_HAND_THROW: u16 = 4;
const QUANTITY: u32 = 70;
const JAVELIN: [u8; 4] = *b"jav ";
const AXE: [u8; 4] = *b"tax ";
const GEM: [u8; 4] = *b"gcr ";

fn character(name: &str, items: &[u8]) -> Vec<u8> {
    // Keep the observer alive in the field while the thrower runs out twice.
    let mut stats = vitals(400, 0);
    stats.iter_mut().find(|s| s.id == STAT_MAX_LIFE).unwrap().value = 400 << 8;
    stats.insert(0, CharStat { id: 2, param: 0, value: 50 });
    stats.insert(0, CharStat { id: 0, param: 0, value: 40 });
    character_save_with(name, BARBARIAN, &stats, items)
}

fn run_to_moor(client: &mut Client, player: u32, past_border: usize) -> [u16; 2] {
    let placed = client.expect("placement in town", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::Reassign(u) if u.unit_type == 0 && u.unit_id == player)
    });
    let route: Vec<_> = LIVE_ROUTE[..=LIVE_ROUTE_MOOR_FROM + past_border].iter().map(|p| p.map(i32::from)).collect();
    let [x, y] = *route.last().unwrap();
    let (at, seen) = walk_until(client, player, own_position(&placed, player), &route, None, Duration::from_secs(60), |m| {
        own_position(m, player).filter(|[px, py]| px.abs_diff(x) <= 2 && py.abs_diff(y) <= 2)
    });
    assert!(!seen.iter().any(quantity_change), "quantity changed before the first throw");
    at.map(|v| v as u16)
}

fn quantity_change(m: &ServerMessage) -> bool {
    item_stat_update(m).is_some_and(|(_, stat, _)| stat == QUANTITY)
}

fn stack(client: &mut Client, player: u32, slot: BodyLoc, code: [u8; 4]) -> u32 {
    let msg = client.expect("equipped stack", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemOwned(i) if i.owner_type == 0 && i.owner_id == player
            && i.action == ItemAction::Equip.raw()
            && matches!(decode_item_bits(&i.bits).location, Some(ItemLocation::Stored { body_loc, .. }) if body_loc == slot))
    });
    let (id, _, base, mode) = item_message(&msg).unwrap();
    assert_eq!((base, mode), (Some(code), Some(ItemMode::Equip)));
    id
}

fn player_cast(m: &ServerMessage, player: u32) -> bool {
    matches!(m, ServerMessage::Cast(CastPacket::AtPoint { unit_type: 0, unit_id, .. }
        | CastPacket::OnUnit { unit_type: 0, unit_id, .. }) if *unit_id == player)
}

fn throw(owner: &mut Client, viewer: &mut Client, player: u32, skill: u16, [x, y]: [u16; 2], stack: u32, remaining: u32) {
    owner.send(ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0x8000, source: u32::MAX }));
    let selected = ServerMessage::SetSkill(s2c::SetSkill {
        unit_type: 0, unit_id: player, hand: 1, skill, owner_id: u32::MAX,
    });
    let next = owner.expect("skill selection before spending", SOCKET_TIMEOUT, |m| *m == selected || quantity_change(m));
    assert_eq!(next, selected);
    owner.send(ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Point { x, y },
    }));
    let cast = viewer.expect("the thrower's next cast", SOCKET_TIMEOUT, |m| player_cast(m, player));
    assert_eq!(cast, ServerMessage::Cast(CastPacket::AtPoint {
        queued: false, unit_type: 0, unit_id: player, skill: u32::from(skill), level: 1, x, y, item_effect: 0,
    }));
    let spent = owner.expect("owner quantity change", SOCKET_TIMEOUT, quantity_change);
    assert_eq!(item_stat_update(&spent), Some((stack, QUANTITY, remaining)), "skill {skill}");

    // A room reveal on the walk can repeat the public equipment. Keep all
    // private updates and every item message after the first cast for review.
    if skill == THROW {
        viewer.pending.retain(|m| !matches!(m, ServerMessage::ItemOwned(i)
            if i.owner_type == 0 && i.owner_id == player && i.action == ItemAction::Equip.raw()
            && matches!(item_message(m), Some((_, _, Some(JAVELIN | AXE), Some(ItemMode::Equip))))));
    }
    // Ignore earlier stops and wait for this animation to finish.
    let neutral = |m: &ServerMessage| matches!(m, ServerMessage::Cast(CastPacket::PlayerHit {
        unit_type: 0, unit_id, hit_class, ..
    }) if *unit_id == player && PlayerMessage::of(*hit_class) == PlayerMessage::Neutral);
    viewer.pending.retain(|m| !neutral(m));
    viewer.expect("the thrower returning to neutral", SOCKET_TIMEOUT, neutral);
}

fn leave_save(owner: &mut Client, player: u32) -> Vec<u8> {
    let before = owner.pending.len();
    owner.leave();
    let messages = owner.expect_closed("thrower departure");
    for m in &messages {
        assert!(!quantity_change(m) && !player_cast(m, player), "extra owner update: {m:?}");
    }
    // A periodic save may already be in flight. Use the last transfer that
    // starts after the throws and completes before connection termination.
    let end = messages.iter().position(|m| matches!(m, ServerMessage::Motion(ServerMotion::Terminated))).unwrap();
    let sent = &messages[before..end];
    let first = sent.iter().rposition(|m| matches!(m, ServerMessage::SavePart(p) if p.first_part != 0)).expect("leave save");
    let mut assembler = ReturnAssembler::new();
    let mut save = None;
    for m in &sent[first..] {
        if let ServerMessage::SavePart(part) = m {
            save = assembler.push(part).unwrap();
        }
    }
    save.expect("complete leave save")
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn throw_and_left_hand_throw_keep_separate_stacks_across_rejoin() {
    let tables = item_tables();
    let mut javelins = saved_item(&JAVELIN, MODE_EQUIP, 5, 0, 0, Some(2));
    javelins.ext.as_mut().unwrap().quantity = Some(17);
    let items = player_list(&[
        javelins,
        throwing_axes(4, 29, 0x2468_ace0),
        saved_item(&GEM, MODE_STORED, 0, 0, 0, None),
    ], &tables);
    let mut save = character("Thrower", &items);
    let server = Server::start_with(None, 2, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let mut viewer = Client::connect("observer", server.address);
    viewer.create("ThrowGame", "Watcher", BARBARIAN);
    viewer.expect_ready(EXPANSION_CLIENT_UPDATE);
    viewer.upload(&character("Watcher", &[]));
    viewer.join_act();
    let watcher = viewer.expect_player("Watcher");
    run_to_moor(&mut viewer, watcher, 2);

    for (jav_left, axes_left) in [(16, 28), (15, 27)] {
        let mut owner = Client::connect("thrower", server.address);
        owner.join_with_upload("Thrower", BARBARIAN, &save);
        owner.expect_ready(EXPANSION_CLIENT_UPDATE);
        owner.join_act();
        let player = owner.expect_player("Thrower");
        assert_eq!(viewer.expect_player("Thrower"), player);
        let primary = stack(&mut owner, player, BodyLoc::LeftArm, JAVELIN);
        let secondary = stack(&mut owner, player, BodyLoc::RightArm, AXE);
        assert_ne!(primary, secondary);
        let gem = owner.expect("private backpack gem", SOCKET_TIMEOUT, |m| {
            matches!(item_message(m), Some((_, _, Some(GEM), Some(ItemMode::Stored))))
        });
        let gem_id = item_message(&gem).unwrap().0;
        let [x, y] = run_to_moor(&mut owner, player, 1);
        assert_eq!(stack(&mut viewer, player, BodyLoc::LeftArm, JAVELIN), primary);
        assert_eq!(stack(&mut viewer, player, BodyLoc::RightArm, AXE), secondary);
        throw(&mut owner, &mut viewer, player, THROW, [x + 6, y], primary, jav_left);
        throw(&mut owner, &mut viewer, player, LEFT_HAND_THROW, [x + 6, y + 1], secondary, axes_left);

        save = leave_save(&mut owner, player);
        viewer.expect_departure(player, "Thrower", Some(3));
        for m in viewer.pending.drain(..) {
            assert!(!player_cast(&m, player), "extra cast: {m:?}");
            assert!(!matches!(m, ServerMessage::ItemStats(_)), "private stat: {m:?}");
            if let Some((id, _, code, _)) = item_message(&m) {
                assert!(id != gem_id && code != Some(GEM), "private gem: {m:?}");
                assert!(![primary, secondary].contains(&id), "unexpected stack update: {m:?}");
            }
        }
        assert_eq!(saved_name(&save), b"Thrower");
        let (items, corpses) = saved_items(&save, &tables);
        assert!(corpses.is_empty());
        assert_eq!(items.len(), 3);
        assert!(items.iter().any(|i| i.code == GEM && i.mode == MODE_STORED));
        let arms: Vec<_> = items.iter().filter(|i| i.mode == MODE_EQUIP)
            .map(|i| (i.body_loc, i.code, i.ext.as_ref().unwrap().quantity)).collect();
        assert_eq!(arms, [(5, JAVELIN, Some(jav_left)), (4, AXE, Some(axes_left))]);
    }
    viewer.leave();
    viewer.expect_closed("observer departure");
    server.finished();
}
