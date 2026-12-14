//! A new admission resets a live Summit fight for the player still at the altar.

use super::*;
use d2_gs::skill_casts::CastPacket;
use d2_server::quest::{qs, real};

const HERO: &str = "Summit";
const GUEST: &str = "Guest";
const RED_PORTAL: u16 = 60;

fn hell_save(tables: &dyn SaveTables, name: &str, with_cube: bool) -> Vec<u8> {
    let mut save = character(tables, name, CLASS);
    save.head.header.progression = 14;
    save.head.header.town = vec![0, 0, 0x84];
    for quest in [real::ABLE_ACT2, real::ABLE_ACT3, real::ABLE_ACT4, real::ABLE_ACT5] {
        save.head.quests.records[2].words[usize::from(quest)] = 1 << qs::COMPLETED;
    }
    // Keep the unequipped player alive while the other socket joins.
    save.head.header.level = 90;
    for (id, value) in [(6, 4096 << 8), (7, 4096 << 8), (12, 90), (13, 1_650_000_000)] {
        save.stats.stats.iter_mut().find(|s| s.id == id).unwrap().value = Some(value);
    }
    if with_cube {
        let list = &mut save.items.player;
        list.items.clear();
        let mut add = |code, page, x, y| {
            // These are complete records without durability, including the cube itself.
            let mut item = saved_item(code, MODE_STORED, 0, x, y, Some(0));
            item.page = page;
            let ext = item.ext.as_mut().unwrap();
            ext.max_dur = None;
            ext.cur_dur = None;
            let item = d2r_from_item(&item, &D2rItemData::default(), 0, d2r::SAVE_VERSION, tables).unwrap();
            list.items.push(Record { item, socketed: Vec::new() });
        };
        add(b"box ", 1, 0, 0);
        for (i, code) in [b"ua1 ", b"ua2 ", b"ua3 ", b"ua4 ", b"ua5 "].into_iter().enumerate() {
            add(code, 4, i as u32 % 3, 2 * (i as u32 / 3));
        }
        list.count = list.items.len() as u16;
    }
    save.encode_native(tables).unwrap()
}

fn enter_harrogath(client: &mut Client) -> u32 {
    client.expect("Hell expansion game", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::GameFlags(f) if f.difficulty == 2 && f.expansion == 1)
    });
    client.expect("ready", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::LoadSuccessful(_)));
    client.set_pinging(true);
    client.join_act();
    client.expect("Harrogath", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::LoadAct(a) if a.act == 4 && a.town_area == 109)
    });
    client.expect_player(client.label)
}

fn interact(client: &mut Client, unit_id: u32) {
    client.send(ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id }));
}

fn object(client: &mut Client, class: u16) -> s2c::WorldObject {
    let message = client.expect(&format!("object {class}"), SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::WorldObject(o) if o.unit_type == 2 && o.object == class
            && (class != RED_PORTAL || o.interact_type == 137))
    });
    let ServerMessage::WorldObject(o) = message else { unreachable!() };
    o
}

fn expect_mode(client: &mut Client, id: u32, mode: u32, selectable: bool) {
    client.expect(&format!("object {id} mode {mode}, selectable {selectable}"), SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::Cast(CastPacket::ObjectState {
            unit_type: 2, unit_id, anim_mode, targetable, ..
        }) if (*unit_id, *anim_mode, *targetable) == (id, mode, selectable))
    });
}

fn enter_summit(client: &mut Client, owner: u32) {
    let placement = client.expect("town placement", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::Reassign(p) if p.unit_type == 0 && p.unit_id == owner)
    });
    let ServerMessage::Reassign(pos) = placement else { unreachable!() };
    let cube = client.expect("Horadric Cube in inventory", SOCKET_TIMEOUT, |m| {
        matches!(item_message(m), Some((_, _, Some(code), Some(ItemMode::Stored))) if code == *b"box ")
    });
    client.send(ClientMessage::UseItem(c2s::UseItem {
        item_id: item_message(&cube).unwrap().0, x: u32::from(pos.x), y: u32::from(pos.y),
    }));
    client.expect("open cube", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::TradeAction(a) if a.action == 0x15));
    let button = |button| ClientMessage::UiButton(c2s::UiButton { button, param_high: 0, param_low: 0 });
    client.send(button(0x18));
    let portal = object(client, RED_PORTAL);
    client.send(button(0x17));
    expect_mode(client, portal.unit_id, 2, true);
    interact(client, portal.unit_id);
    client.expect("Colossal Summit", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::RoomAdd(r) if r.area == 137));

    // The central ridge stops a straight run at y=10104. Pass it on the east
    // and turn back toward the altar only after the owner clears the ridge.
    for (x, y) in [(25060, 10106), (25060, 10093), (25048, 10082)] {
        let goal = Position { x, y };
        client.send(ClientMessage::Move(MoveCommand::Run(goal)));
        client.expect(&format!("approach to {goal:?}"), SOCKET_TIMEOUT, |m| {
            own_position(m, owner).is_some_and(|[x, y]| {
                (x - i32::from(goal.x)).abs() <= 3 && (y - i32::from(goal.y)).abs() <= 3
            })
        });
    }
}

fn wake(client: &mut Client, altar: u32, statues: [u32; 3]) -> [u32; 3] {
    interact(client, altar);
    expect_mode(client, altar, 1, false);
    for statue in statues {
        expect_mode(client, statue, 3, false);
        expect_mode(client, statue, 4, false);
    }
    let ids = [745, 746, 747].map(|class| {
        let message = client.expect(&format!("Ancient {class} assignment"), SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::AssignNpc(n) if n.class_id == class)
        });
        let ServerMessage::AssignNpc(npc) = message else { unreachable!() };
        npc.unit_id
    });
    assert!(ids[0] != ids[1] && ids[0] != ids[2] && ids[1] != ids[2], "Ancient IDs {ids:?}");
    ids
}

#[test]
#[ignore = "requires a full D2R extraction or installation in D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_d2r_colossal_summit_guest_resets_live_fight() {
    for path in native_paths() {
        let (profile, native) = native_tables(&path);
        let hero_save = hell_save(native.save_tables(), HERO, true);
        let guest_save = hell_save(native.save_tables(), GUEST, false);
        let (host, address) = Host::start(&path, &[]);
        let mut hero = Client::connect_with_profile(HERO, address, Some(profile));
        let mut game = native_game("Ancients", HERO, CLASS, false);
        game.difficulty = 2;
        hero.send(ClientMessage::NewGame(game));
        hero.upload(&hero_save);
        let owner = enter_harrogath(&mut hero);
        enter_summit(&mut hero, owner);
        let [altar, a, b, c] = [583, 584, 585, 586].map(|class| {
            let o = object(&mut hero, class);
            assert_eq!(o.object_param, 0);
            o.unit_id
        });
        let statues = [a, b, c];
        let first = wake(&mut hero, altar, statues);

        // Discard initial idle reports before looking for the join reset.
        hero.pending.clear();
        let mut guest = Client::connect_with_profile(GUEST, address, Some(profile));
        guest.join_with_upload(GUEST, CLASS, &guest_save);
        let guest_id = enter_harrogath(&mut guest);
        assert_eq!(hero.expect_player(GUEST), guest_id);
        for id in first {
            hero.expect(&format!("removal of Ancient {id}"), SOCKET_TIMEOUT, |m| {
                matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 1 && u.unit_id == id)
            });
        }
        for id in [altar, a, b, c] {
            expect_mode(&mut hero, id, 0, true);
        }
        let second = wake(&mut hero, altar, statues);
        assert!(second.iter().all(|id| !first.contains(id)), "reused Ancient IDs {first:?} -> {second:?}");

        guest.leave();
        guest.expect_save("guest leave save", SOCKET_TIMEOUT);
        guest.expect_closed("guest departure");
        hero.leave();
        let bytes = hero.expect_save("post-transmute save", SOCKET_TIMEOUT);
        hero.expect_closed("creator departure");
        host.finished();

        let saved = D2rSave::parse_native(&bytes, native.save_tables()).unwrap();
        assert_eq!(saved.items.player.items.len(), 1, "all five materials consumed");
        let cube = saved.items.player.items[0].item.complete.as_ref().unwrap();
        assert_eq!(cube.code.to_le_bytes(), *b"box ");
    }
}
