//! Skill-bar item use follows the current inventory and interaction at the cast marker.

use super::{LiveWorld, Peer, admit_pair, area_pos, player, step, walk_pos};
use super::super::itemtail_tests::{carried, messages};
use crate::{
    item::{
        generate::{Item, PAGE_NONE, flag, mode, stat},
        pickup::{Inventory, PAGE_INVENTORY},
        skill_select::OWN,
    },
    monster::anim::{EVENT_END_ANIM, EVENT_MODE_CHANGE},
    unit_timers::TimerFamily,
    world::generated::COMMITTED_MAP_SEED,
};
use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, c2s},
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
};

fn pair() -> (LiveWorld, Peer) {
    let (world, [owner, _]) = pair_with_observer();
    (world, owner)
}

fn pair_with_observer() -> (LiveWorld, [Peer; 2]) {
    let mut hero = player(1, b"Caster", 0);
    hero.client.class = 1;
    hero.skills.extend((217..=220).map(|id| (id, 1)));
    let (mut world, peers) = admit_pair(hero, player(2, b"Viewer", 0), COMMITTED_MAP_SEED);
    let loot = world.area.st.loot.as_mut().unwrap();
    let data = std::sync::Arc::clone(&loot.data);
    for (x, scroll, tome) in [(0, *b"isc ", *b"ibk "), (1, *b"tsc ", *b"tbk ")] {
        let belt = carried(loot, scroll, mode::BELT, PAGE_NONE, (x, 0));
        let mut book = carried(loot, tome, mode::CONTAINER, PAGE_INVENTORY, (x, 0));
        book.set(stat::QUANTITY, 1);
        for item in [belt, book] {
            let inv = loot.inventory(0);
            inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &item, &mut Vec::new());
            inv.items.push(item);
        }
    }
    step(&mut world);
    world.flush(peers[0], false);
    (world, peers)
}

fn inventory(world: &LiveWorld) -> &Inventory {
    world.area.st.loot.as_ref().unwrap().inventories.iter().find(|i| i.client == 0).unwrap()
}

fn tool(world: &LiveWorld, skill: i32) -> &Item {
    let tables = &world.area.st.loot.as_ref().unwrap().data.tables;
    inventory(world).items.iter().find(|i| crate::item::stack::item_skill_id(tables, i) == skill).unwrap()
}

fn advance_to(world: &mut LiveWorld, frame: i32) {
    while (world.game.frame as i32) < frame {
        step(world);
    }
}

fn select(world: &mut LiveWorld, owner: Peer, skill: u16) {
    world.apply(owner, &ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0, source: OWN }).encode());
    assert_eq!(inventory(world).hands.right.skill, i32::from(skill));
}

fn cast(world: &mut LiveWorld, owner: Peer) -> i32 {
    let (x, y) = area_pos(world, 0);
    world.apply(owner, &ClientMessage::Cast(CastCommand {
        hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Point { x: x as u16, y: y as u16 },
    }).encode());
    let unit = world.player_unit_id(0).unwrap();
    world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_MODE_CHANGE)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn trade_request_blocks_identify_target_and_new_scroll_and_book_uses() {
    let (mut world, owner) = pair();
    let loot = world.area.st.loot.as_mut().unwrap();
    let mut axe = carried(loot, *b"hax ", mode::CONTAINER, PAGE_INVENTORY, (2, 0));
    axe.flags &= !flag::IDENTIFIED;
    let item_id = axe.guid;
    loot.inventory(0).items.push(axe);
    let belt = tool(&world, 217).guid;
    let tool_id = tool(&world, 218).guid;
    select(&mut world, owner, 218);
    let marker = cast(&mut world, owner);
    assert!(marker > world.game.frame as i32);
    advance_to(&mut world, marker);
    let targeting = |world: &LiveWorld| tool(world, 218).flags & flag::CURSOR != 0;
    assert!(targeting(&world));
    assert_eq!(tool(&world, 218).stat(stat::QUANTITY), 1);
    let unit = world.player_unit_id(0).unwrap();
    let end = world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM);
    advance_to(&mut world, end);
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: 2 }).encode());
    assert_eq!(inventory(&world).interact, Some((0, 2)));
    world.flush(owner, false);
    world.apply(owner, &ClientMessage::IdentifyItem(c2s::IdentifyItem { item_id, tool_id }).encode());
    assert!(targeting(&world));
    let target = inventory(&world).items.iter().find(|i| i.guid == item_id).unwrap();
    assert_eq!(target.flags & flag::IDENTIFIED, 0);
    assert_eq!(tool(&world, 218).stat(stat::QUANTITY), 1);

    // Both use commands clear any existing cursor before checking the trade.
    let (x, y) = walk_pos(&world, 0);
    world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id: tool_id, x, y }).encode());
    world.apply(owner, &ClientMessage::UseBeltItem(c2s::UseBeltItem { item_id: belt, on_merc: 0, zero_09: 0 }).encode());
    let icons: Vec<_> = messages(&mut world, owner).into_iter().filter_map(|m| match m {
        ServerMessage::UseStackableItem(icon) => Some((icon.item_id, icon.cursor)),
        _ => None,
    }).collect();
    assert_eq!(icons, [(tool_id, 0xff)]);
    select(&mut world, owner, 217);
    let marker = cast(&mut world, owner);
    assert!(marker > world.game.frame as i32);
    advance_to(&mut world, marker);
    assert_eq!(inventory(&world).interact, Some((0, 2)));
    assert!(inventory(&world).items.iter().all(|i| i.flags & flag::CURSOR == 0));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn town_portal_payment_follows_the_cast_skill_after_reassignment() {
    let (mut world, owner) = pair();
    let bind = |skill| ClientMessage::BindHotkey(c2s::BindHotkey { skill, hotkey: 0, left: false, item_id: OWN }).encode();
    world.apply(owner, &bind(220));
    assert_eq!(world.slots[0].as_ref().unwrap().hotkeys.slots[0].skill, 220);
    select(&mut world, owner, 220);
    assert_eq!(cast(&mut world, owner), 0);
    assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
    assert!(world.act_slot(0).world.own_portals(0).is_none());

    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    let marker = cast(&mut world, owner);
    assert!(marker > world.game.frame as i32);
    world.apply(owner, &bind(219));
    select(&mut world, owner, 219);
    advance_to(&mut world, marker - 1);
    assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
    step(&mut world);
    assert!(world.act_slot(0).world.own_portals(0).is_some());
    assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 0);
    assert!(inventory(&world).skills.contains(&(220, 0)));
    assert_eq!(inventory(&world).hands.right.skill, 219);
    let unit = world.player_unit_id(0).unwrap();
    let end = world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM);
    advance_to(&mut world, end);
    // Empty skills are still owned and selectable, but cannot start another cast.
    select(&mut world, owner, 220);
    assert_eq!(cast(&mut world, owner), 0);
    select(&mut world, owner, 219);
    let marker = cast(&mut world, owner);
    assert!(marker > world.game.frame as i32);
    world.flush(owner, false);
    advance_to(&mut world, marker);
    let reset: Vec<_> = messages(&mut world, owner).into_iter().filter_map(|m| match m {
        ServerMessage::SetSkill(hand) if hand.hand == 0 => Some((hand.skill, None)),
        ServerMessage::ItemSkill(skill) => Some((skill.skill, Some(skill.quantity))),
        _ => None,
    }).collect();
    assert_eq!(reset, [(0, None), (219, Some(0))]);
    assert_eq!(world.area.st.combat.right_skill[&unit], 0);
    let saved = world.save_state(owner);
    assert_eq!(saved.hands.unwrap().resolve(&[]).right_data.skill, 0);
    let keys = crate::character::hotkeys::Hotkeys::from_image(&saved.hotkeys.unwrap());
    assert_eq!(keys.assignments().next(), Some((219, false, 0)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn town_portal_sound_and_assignment_reach_both_players_on_the_payment_frame() {
    for skill in [219, 220] {
        let (mut world, peers) = pair_with_observer();
        for index in 0..2 {
            world.host_init_level(index, 3, 0).unwrap();
        }
        step(&mut world);
        select(&mut world, peers[0], skill);
        let marker = cast(&mut world, peers[0]);
        assert!(marker > world.game.frame as i32);
        advance_to(&mut world, marker - 1);
        assert!(world.act_slot(0).world.own_portals(0).is_none());
        for peer in peers {
            world.flush(peer, false);
        }
        step(&mut world);
        let (field, _) = world.act_slot(0).world.own_portals(0).unwrap();
        let events = |world: &mut LiveWorld, peer| messages(world, peer).into_iter().filter_map(|m| match m {
            ServerMessage::ItemSkill(s) if s.skill == skill && s.quantity == 0 => Some(0x22),
            ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == 1 && s.sound == 7 => Some(0x2c),
            ServerMessage::PortalOwner(p) if p.portal_id == field => Some(0x82),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(events(&mut world, peers[0]), [0x22, 0x2c, 0x82], "owner skill {skill}");
        assert_eq!(events(&mut world, peers[1]), [0x2c, 0x82], "viewer skill {skill}");
        step(&mut world);
        for peer in peers {
            assert!(events(&mut world, peer).is_empty());
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn direct_town_portal_and_potion_pickup_replace_sound_and_listener_in_both_orders() {
    for pickup_first in [true, false] {
        let (mut world, [owner, observer]) = super::two_players_at(false, 0);
        for seat in 0..2 {
            world.host_init_level(seat, 3, 0).unwrap();
        }
        step(&mut world);
        let (_, pos, room, _) = world.area.npc_player(0).unwrap();
        assert_eq!(room, world.area.npc_player(1).unwrap().2);
        let st = &mut world.area.st;
        let loot = st.loot.as_mut().unwrap();
        let scroll = carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        let item_id = scroll.guid;
        let data = std::sync::Arc::clone(&loot.data);
        let inv = loot.inventory(0);
        inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &scroll, &mut Vec::new());
        inv.items.push(scroll);
        let potion = loot.place(&mut st.map, *b"hp1 ", pos, room.unwrap(), false, None).unwrap();
        step(&mut world);
        for peer in [owner, observer] {
            world.flush(peer, false);
        }

        let (x, y) = walk_pos(&world, 0);
        let portal = ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode();
        let pickup = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: potion, to_cursor: 0 }).encode();
        for command in if pickup_first { [pickup, portal] } else { [portal, pickup] } {
            world.apply(owner, &command);
        }
        assert!(matches!(world.act_slot(0).world.own_portals(0), Some((_, Some(_)))));
        assert!(inventory(&world).items.iter().all(|i| i.guid != item_id));
        assert!(!super::on_ground(&world, potion));
        assert!(inventory(&world).items.iter().any(|i| i.guid == potion && i.mode == mode::BELT));

        // The last operation replaces both the sound and who can hear it.
        let sounds = |world: &mut LiveWorld, peer| messages(world, peer).into_iter().filter_map(|m| match m {
            ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == 1 => Some(s.sound),
            _ => None,
        }).collect::<Vec<_>>();
        step(&mut world);
        assert_eq!(sounds(&mut world, owner), [if pickup_first { 7 } else { 1 }]);
        assert_eq!(sounds(&mut world, observer), if pickup_first { vec![7] } else { vec![] });
        step(&mut world);
        for peer in [owner, observer] {
            assert!(sounds(&mut world, peer).is_empty());
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn portal_replacement_and_telekinesis_pickup_follow_same_frame_cast_order() {
    use crate::item::serialize::action;
    use d2_gs::item_commands::{ItemGuid, parse_item_stat};

    for pickup_first in [true, false] {
        let mut caster = player(1, b"Portal", 0);
        let mut picker = player(2, b"Picker", 0);
        for hero in [&mut caster, &mut picker] {
            hero.expansion = false;
            hero.client.class = 1;
            hero.client.level = 20;
            let vitals = hero.client.unit.as_mut().unwrap();
            vitals.mana = 100 << 8;
            vitals.max_mana = vitals.mana;
        }
        caster.skills.push((220, 1));
        picker.skills.push((43, 1));
        let (mut world, peers) = admit_pair(caster, picker, COMMITTED_MAP_SEED);
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let mut book = carried(loot, *b"tbk ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        book.set(stat::QUANTITY, 3);
        let tome = book.guid;
        let inv = loot.inventory(0);
        inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &book, &mut Vec::new());
        inv.items.push(book);
        for seat in 0..2 {
            world.host_init_level(seat, 3, 0).unwrap();
        }
        step(&mut world);
        select(&mut world, peers[0], 220);
        let marker = cast(&mut world, peers[0]);
        advance_to(&mut world, marker);
        let (old, Some(old_town)) = world.act_slot(0).world.own_portals(0).unwrap() else { panic!("missing return portal") };
        let unit = world.player_unit_id(0).unwrap();
        let end = world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM);
        advance_to(&mut world, end);

        // Keep the two deletions and both update links in the same room.
        let (_, pos, room, _) = world.area.npc_player(1).unwrap();
        assert_eq!(room, world.area.npc_player(0).unwrap().2);
        assert_eq!(room.unwrap() as usize, world.act_slot(0).world.object(old).unwrap().room);
        let st = &mut world.area.st;
        let loot = st.loot.as_mut().unwrap();
        let key = loot.place(&mut st.map, *b"key ", pos, room.unwrap(), false, None).unwrap();
        step(&mut world);
        world.apply(peers[1], &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
        let pickup = ClientMessage::Cast(CastCommand {
            hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
            target: CastTarget::Unit { unit_type: 4, unit_id: key },
        }).encode();
        let due = world.game.frame as i32 + 7;
        for seat in if pickup_first { [1, 0] } else { [0, 1] } {
            if seat == 0 {
                assert_eq!(cast(&mut world, peers[0]), due);
            } else {
                world.apply(peers[1], &pickup);
                let unit = world.player_unit_id(1).unwrap();
                assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_MODE_CHANGE), due);
            }
        }
        advance_to(&mut world, due - 1);
        assert!(super::on_ground(&world, key));
        assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 2);
        assert_eq!(world.act_slot(0).world.own_portals(0), Some((old, Some(old_town))));
        for peer in peers {
            world.flush(peer, false);
        }
        step(&mut world);
        assert!(!super::on_ground(&world, key));
        let inv = world.area.st.loot.as_mut().unwrap().inventory(1);
        assert!(inv.items.iter().any(|i| i.guid == key && i.mode == mode::CONTAINER && i.page == PAGE_INVENTORY));
        assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
        let map = &world.act_slot(0).world;
        let (field, Some(town)) = map.own_portals(0).unwrap() else { panic!("missing replacement pair") };
        assert!(map.object(old).is_none() && map.object(old_town).is_none());
        assert_eq!(map.object(field).unwrap().pair, Some(town));
        assert_eq!(map.object(town).unwrap().pair, Some(field));

        // Direct payment precedes the room pass. Both the deletion list and
        // the room update list visit the most recent change first.
        for (seat, peer) in peers.into_iter().enumerate() {
            let mut events = Vec::new();
            for m in messages(&mut world, peer) {
                match &m {
                    ServerMessage::ItemStats(_) => {
                        let update = parse_item_stat(&m.encode()).unwrap();
                        if update.item == ItemGuid(tome) && update.stat == stat::QUANTITY as u16 {
                            assert_eq!(update.value, 1);
                            events.push("debit");
                        }
                    }
                    ServerMessage::RemoveUnit(p) if p.unit_type == 2 && p.unit_id == old => events.push("remove portal"),
                    ServerMessage::RemoveUnit(p) if p.unit_type == 4 && p.unit_id == key => events.push("remove key"),
                    ServerMessage::WorldObject(p) if p.unit_id == field => events.push("assign"),
                    ServerMessage::PortalOwner(p) if p.portal_id == field => {
                        assert_eq!((p.owner_id, p.target_portal_id), (1, town));
                        events.push("owner");
                    }
                    ServerMessage::ItemWorld(p) if p.item_id == key => {
                        assert_eq!(p.action, action::PUT_IN_CONTAINER);
                        events.push("pickup");
                    }
                    ServerMessage::Relator1(p) if p.unit_type == 0 && p.unit_id == 2 => events.push("refresh"),
                    ServerMessage::Relator2(p) if p.unit_type == 0 && p.unit_id == 2 => events.push("requirements"),
                    _ => {}
                }
            }
            let mut expected = Vec::new();
            if seat == 0 {
                expected.push("debit");
            }
            let portal = ["assign", "owner"];
            let mut pickup = vec!["refresh", "requirements"];
            if seat == 1 {
                pickup.insert(0, "pickup");
            }
            if pickup_first {
                expected.extend(["remove portal", "remove key"]);
                expected.extend(portal);
                expected.extend(pickup);
            } else {
                expected.extend(["remove key", "remove portal"]);
                expected.extend(pickup);
                expected.extend(portal);
            }
            assert_eq!(events, expected, "pickup_first={pickup_first}, seat={seat}");
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn same_frame_telekinesis_backpack_keeps_the_second_target_valid() {
    contested_telekinesis(PickupCase::Backpack);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn same_frame_telekinesis_belt_rejects_the_second_cast() {
    contested_telekinesis(PickupCase::Belt);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn same_frame_telekinesis_key_merge_removes_the_second_target() {
    contested_telekinesis(PickupCase::KeyMerge);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn same_frame_telekinesis_partial_key_merge_leaves_remainder_for_second_caster() {
    contested_telekinesis(PickupCase::PartialKeyMerge);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickupCase {
    Backpack,
    Belt,
    KeyMerge,
    PartialKeyMerge,
}

fn telekinesis_fixture(
    case: PickupCase, first: usize, code: [u8; 4], source_quantity: i32,
) -> (LiveWorld, [Peer; 2], [u32; 2], u32) {
    let partial = case == PickupCase::PartialKeyMerge;
    let mut a = player(1, b"Amber", 0);
    let mut b = player(2, b"Blue", 0);
    for hero in [&mut a, &mut b] {
        hero.expansion = false;
        hero.client.class = 1;
        hero.client.level = 20;
        hero.skills.push((43, 1));
        let vitals = hero.client.unit.as_mut().unwrap();
        vitals.mana = 100 << 8;
        vitals.max_mana = vitals.mana;
    }
    let (mut world, peers) = admit_pair(a, b, COMMITTED_MAP_SEED);
    for seat in 0..2 {
        world.host_init_level(seat, 3, 0).unwrap();
    }
    step(&mut world);
    let (_, pos, room, _) = world.area.npc_player(0).unwrap();
    assert_eq!(room, world.area.npc_player(1).unwrap().2);
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let mut stacks = [0; 2];
    for seat in 0..2 {
        if case == PickupCase::KeyMerge || (partial && seat == first) {
            let mut stack = carried(loot, code, mode::CONTAINER, PAGE_INVENTORY, (0, 0));
            stack.set(stat::QUANTITY, if partial { 11 } else { 2 });
            stacks[seat] = stack.guid;
            loot.inventory(seat).items.push(stack);
            if partial {
                // Leave room for one more key in the stack but none in the grid.
                for y in 0..4 {
                    for x in 0..10 {
                        if (x, y) != (0, 0) {
                            let filler = carried(loot, *b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, (x, y));
                            loot.inventory(seat).items.push(filler);
                        }
                    }
                }
            }
        } else if case == PickupCase::Backpack {
            for slot in 0..4 {
                let potion = carried(loot, *b"hp1 ", mode::BELT, PAGE_NONE, (slot, 0));
                loot.inventory(seat).items.push(potion);
            }
        }
    }
    let guid = loot.place(&mut st.map, code, pos, room.unwrap(), false, None).unwrap();
    if code == *b"key " {
        let index = loot.find(guid).unwrap();
        loot.items[index].item.set(stat::QUANTITY, source_quantity);
    }
    step(&mut world);
    (world, peers, stacks, guid)
}

fn contested_telekinesis(case: PickupCase) {
    use crate::monster::live::combat::skill_sor::SorcEvent;

    let code = match case {
        PickupCase::Backpack => *b"vps ",
        PickupCase::Belt => *b"hp1 ",
        PickupCase::KeyMerge | PickupCase::PartialKeyMerge => *b"key ",
    };
    let partial = case == PickupCase::PartialKeyMerge;
    for [first, second] in [[0, 1], [1, 0]] {
        let (mut world, peers, stacks, guid) = telekinesis_fixture(case, first, code, if partial { 2 } else { 1 });
        let units = [0, 1].map(|seat| world.player_unit_id(seat).unwrap());
        let mana = |world: &LiveWorld| units.map(|unit| world.area.st.units[unit as usize].stat(super::super::STAT_MANA));
        let done = |world: &mut LiveWorld| world.area.with_ctx(|ctx| units.map(|unit| ctx.mon_sync_flag_out(unit, 0) != 0));
        let balance = mana(&world);
        let pickup = ClientMessage::Cast(CastCommand {
            hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
            target: CastTarget::Unit { unit_type: 4, unit_id: guid },
        }).encode();
        let due = world.game.frame as i32 + 7;
        for seat in [first, second] {
            world.apply(peers[seat], &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
            world.apply(peers[seat], &pickup);
            assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &units[seat], EVENT_MODE_CHANGE), due);
        }
        assert_eq!(mana(&world), balance.map(|value| value - (7 << 8)));
        advance_to(&mut world, due - 1);
        assert!(super::on_ground(&world, guid));
        if partial {
            let loot = world.area.st.loot.as_ref().unwrap();
            let ground = &loot.items[loot.find(guid).unwrap()].item;
            assert_ne!(guid, stacks[first]);
            assert_eq!(ground.stat(stat::QUANTITY), 2);
            let inv = loot.inventories.iter().find(|inv| inv.client == first).unwrap();
            let stack = inv.items.iter().find(|item| item.guid == stacks[first]).unwrap();
            assert_eq!(stack.stat(stat::QUANTITY), 11);
            assert_eq!(crate::item::stack::max_stack(&loot.data.tables, stack), 12);
        }
        for unit in units {
            assert_eq!(world.area.st.combat.summon.item_target.get(&unit), Some(&guid));
        }
        assert_eq!(done(&mut world), [false; 2]);
        let paid = mana(&world);
        let start = world.area.st.combat.sorc.log.len();
        for peer in peers {
            world.flush(peer, false);
        }
        step(&mut world);

        // A stored item and a ground remainder stay valid. Belt mode and a consumed stack
        // both stop the second callback before it sets the execution flag.
        let success = [0, 1].map(|seat| seat == first || case == PickupCase::Backpack || partial);
        let release = world.area.st.combat.sorc.log[start..].iter().filter_map(|event| match event {
            SorcEvent::Skill { frame, unit, skill: 43, level: 1, func: 21, ok } => Some((*frame, *unit, *ok)),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(release, [first, second].map(|seat| (due as u32, units[seat], success[seat])));
        assert_eq!(done(&mut world), success);
        assert!(!super::on_ground(&world, guid));
        if partial {
            assert!(!super::on_ground(&world, stacks[first]));
        }
        for seat in [first, second] {
            assert!((paid[seat]..balance[seat]).contains(&mana(&world)[seat]));
            let inv = world.area.st.loot.as_mut().unwrap().inventory(seat);
            let copies = inv.items.iter().filter(|item| item.guid == guid).map(|item| (item.mode, item.page)).collect::<Vec<_>>();
            if partial {
                let keys = inv.items.iter().filter(|item| item.code == u32::from_le_bytes(code))
                    .map(|item| (item.guid, item.stat(stat::QUANTITY), item.mode, item.page)).collect::<Vec<_>>();
                let (owned, quantity) = if seat == first { (stacks[first], 12) } else { (guid, 1) };
                assert_eq!(keys, [(owned, quantity, mode::CONTAINER, PAGE_INVENTORY)]);
            } else if case == PickupCase::KeyMerge {
                assert!(copies.is_empty());
                let stack = inv.items.iter().find(|item| item.guid == stacks[seat]).unwrap();
                assert_eq!(stack.stat(stat::QUANTITY), if seat == first { 3 } else { 2 });
            } else if seat == second {
                assert!(copies.is_empty());
            } else if case == PickupCase::Belt {
                assert_eq!(copies, [(mode::BELT, PAGE_NONE)]);
            } else {
                assert_eq!(copies, [(mode::CONTAINER, PAGE_INVENTORY)]);
            }
            assert!(!messages(&mut world, peers[seat]).iter().any(|message| {
                matches!(message, ServerMessage::PlaySound(p) if p.unit_type == 0 && p.sound == 0x13)
            }));
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn staggered_telekinesis_partial_key_merge_refreshes_remainder_before_second_pickup() {
    use crate::monster::live::combat::skill_sor::SorcEvent;
    use d2_gs::item_commands::{ItemGuid, parse_item_stat};
    use d2_items::items::ItemAction;

    for ([first, second], gap) in [([0, 1], 3), ([1, 0], 2)] {
        let (mut world, peers, stacks, guid) = telekinesis_fixture(PickupCase::PartialKeyMerge, first, *b"key ", 12);
        let units = [0, 1].map(|seat| world.player_unit_id(seat).unwrap());
        let pickup = ClientMessage::Cast(CastCommand {
            hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
            target: CastTarget::Unit { unit_type: 4, unit_id: guid },
        }).encode();
        let press = world.game.frame as i32;
        for (seat, at) in [(first, press), (second, press + gap)] {
            advance_to(&mut world, at);
            world.apply(peers[seat], &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
            world.apply(peers[seat], &pickup);
            assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &units[seat], EVENT_MODE_CHANGE), at + 7);
        }
        advance_to(&mut world, press + 6);
        for peer in peers {
            world.flush(peer, false);
        }

        // Drain each release separately so the later pickup cannot hide the ground refresh.
        for (caster, due) in [(first, press + 7), (second, press + gap + 7)] {
            let start = world.area.st.combat.sorc.log.len();
            advance_to(&mut world, due);
            let release = world.area.st.combat.sorc.log[start..].iter().filter_map(|event| match event {
                SorcEvent::Skill { frame, unit, skill: 43, level: 1, func: 21, ok } => Some((*frame, *unit, *ok)),
                _ => None,
            }).collect::<Vec<_>>();
            assert_eq!(release, [(due as u32, units[caster], true)]);
            assert_eq!(super::on_ground(&world, guid), caster == first);
            if caster == first {
                let loot = world.area.st.loot.as_ref().unwrap();
                assert_eq!(loot.items[loot.find(guid).unwrap()].item.stat(stat::QUANTITY), 11);
                assert_eq!(world.area.st.combat.summon.item_target.get(&units[second]), Some(&guid));
            }
            for seat in [first, second] {
                let inv = world.area.st.loot.as_mut().unwrap().inventory(seat);
                let keys = inv.items.iter().filter(|item| item.code == u32::from_le_bytes(*b"key "))
                    .map(|item| (item.guid, item.stat(stat::QUANTITY), item.mode, item.page)).collect::<Vec<_>>();
                if seat == first {
                    assert_eq!(keys, [(stacks[first], 12, mode::CONTAINER, PAGE_INVENTORY)]);
                } else if caster == first {
                    assert!(keys.is_empty());
                } else {
                    assert_eq!(keys, [(guid, 11, mode::CONTAINER, PAGE_INVENTORY)]);
                }

                let mut ground = Vec::new();
                let mut quantities = Vec::new();
                let mut sounds = Vec::new();
                for message in messages(&mut world, peers[seat]) {
                    match &message {
                        ServerMessage::RemoveUnit(p) if p.unit_type == 4 && p.unit_id == guid => ground.push("remove"),
                        ServerMessage::ItemWorld(p) if p.item_id == guid && p.action == ItemAction::DropToGround.raw() => {
                            ground.push("drop");
                        }
                        ServerMessage::ItemStats(_) => {
                            let update = parse_item_stat(&message.encode()).unwrap();
                            if update.stat == stat::QUANTITY as u16 {
                                quantities.push((update.item, update.value));
                            }
                        }
                        ServerMessage::PlaySound(p) if p.unit_type == 0 && matches!(p.sound, 1 | 23) => {
                            sounds.push((p.unit_id, p.sound));
                        }
                        _ => {}
                    }
                }
                if caster == first {
                    assert_eq!(ground, ["remove", "drop"]);
                } else {
                    assert_eq!(ground, ["remove"]);
                }
                if caster == first && seat == first {
                    assert_eq!(quantities, [(ItemGuid(stacks[first]), 12)]);
                } else {
                    assert!(quantities.is_empty());
                }
                if seat == caster {
                    assert_eq!(sounds, [(caster as u32 + 1, if caster == first { 23 } else { 1 })]);
                } else {
                    assert!(sounds.is_empty());
                }
            }
        }
    }
}

fn open_party_portal() -> (LiveWorld, [Peer; 2], u32, u32) {
    use crate::world::{generated::TOWN_LEVEL, portal::TOWN_PORTAL};

    let mut caster = player(1, b"Portal", 0);
    let mut traveler = player(2, b"Traveler", 0);
    for hero in [&mut caster, &mut traveler] {
        hero.expansion = false;
        hero.client.class = 1;
        hero.client.level = 20;
        let vitals = hero.client.unit.as_mut().unwrap();
        vitals.mana = 100 << 8;
        vitals.max_mana = vitals.mana;
    }
    caster.skills.push((220, 1));
    traveler.skills.push((43, 1));
    let (mut world, peers) = admit_pair(caster, traveler, COMMITTED_MAP_SEED);
    let loot = world.area.st.loot.as_mut().unwrap();
    let data = std::sync::Arc::clone(&loot.data);
    let mut book = carried(loot, *b"tbk ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    book.set(stat::QUANTITY, 3);
    let inv = loot.inventory(0);
    inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &book, &mut Vec::new());
    inv.items.push(book);
    for seat in 0..2 {
        world.host_init_level(seat, 3, 0).unwrap();
    }
    step(&mut world);
    select(&mut world, peers[0], 220);
    let marker = cast(&mut world, peers[0]);
    advance_to(&mut world, marker);
    let (old, Some(old_town)) = world.act_slot(0).world.own_portals(0).unwrap() else { panic!("missing return portal") };
    let unit = world.player_unit_id(0).unwrap();
    let end = world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM);
    let open = world.act_slot(0).world.object_events.iter()
        .find(|event| event.guid == old && event.kind == crate::object_timers::slot::OPEN).unwrap().at;
    advance_to(&mut world, end.max(open as i32));

    world.party_screen(0, 6, 2, 0);
    world.party_screen(1, 8, 1, 0);
    let clients = &world.game.clients;
    assert_ne!(clients[0].party_id, super::NO_PARTY);
    assert_eq!(clients[0].party_id, clients[1].party_id);
    for seat in 0..2 {
        assert!(!super::super::live_party::has_hostile_player(&world.game, seat));
        assert_eq!(clients[seat].hostile_delay_tick, 0);
    }
    let map = &world.act_slot(0).world;
    let portal = map.object(old).unwrap();
    assert_eq!((portal.class, portal.mode, portal.timer_owner), (TOWN_PORTAL, 2, Some(1)));
    assert_eq!(portal.pair, Some(old_town));
    assert_eq!(map.rooms[map.object(old_town).unwrap().room].level, TOWN_LEVEL);
    for seat in 0..2 {
        assert_eq!(world.area.npc_player(seat).unwrap().2, Some(map.global_room(portal.room) as u32));
    }

    world.apply(peers[1], &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(1).hands.right.skill, 43);
    (world, peers, old, old_town)
}

fn cast_portal_telekinesis(world: &mut LiveWorld, guest: Peer, portal: u32) {
    world.apply(guest, &ClientMessage::Cast(CastCommand {
        hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Unit { unit_type: 2, unit_id: portal },
    }).encode());
}

fn enter_town_through_portal(world: &mut LiveWorld, guest: Peer, field: u32) {
    world.apply(guest, &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: field }).encode());
    let traveler = world.player_unit_id(1).unwrap();
    // Complete the short walk away from the destination before casting again.
    assert!((0..100).any(|_| {
        step(world);
        let room = world.area.npc_player(1).unwrap().2.unwrap();
        world.room_level(room as usize) == Some(crate::world::generated::TOWN_LEVEL)
            && world.area.st.units[traveler as usize].mode == super::super::pmode::TOWN_NEUTRAL
    }));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn telekinesis_inventory_lift_blocks_ground_key_at_release() {
    lift_during_telekinesis(false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn telekinesis_inventory_lift_blocks_town_portal_at_release() {
    lift_during_telekinesis(true);
}

fn lift_during_telekinesis(portal: bool) {
    use crate::{item::serialize::action, monster::live::combat::skill_sor::SorcEvent};

    let (mut world, [observer, guest], field, town) = open_party_portal();
    let (unit_type, target) = if portal {
        enter_town_through_portal(&mut world, guest, field);
        (2, town)
    } else {
        let (_, pos, room, _) = world.area.npc_player(1).unwrap();
        let st = &mut world.area.st;
        let loot = st.loot.as_mut().unwrap();
        let key = loot.place(&mut st.map, *b"key ", pos, room.unwrap(), false, None).unwrap();
        let index = loot.find(key).unwrap();
        loot.items[index].item.set(stat::QUANTITY, 1);
        (4, key)
    };
    let loot = world.area.st.loot.as_mut().unwrap();
    let potion = carried(loot, *b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    let item_id = potion.guid;
    loot.inventory(1).items.push(potion);
    step(&mut world);

    let unit = world.player_unit_id(1).unwrap();
    let mana = |world: &LiveWorld| world.area.st.units[unit as usize].stat(super::super::STAT_MANA);
    let marker = |world: &LiveWorld| world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_MODE_CHANGE);
    let done = |world: &mut LiveWorld| world.area.with_ctx(|ctx| ctx.mon_sync_flag_out(unit, 0) != 0);
    let cursor = |world: &mut LiveWorld| {
        world.area.st.loot.as_mut().unwrap().inventory(1).items.iter()
            .filter(|item| item.mode == mode::CURSOR).map(|item| item.guid).collect::<Vec<_>>()
    };
    assert!(cursor(&mut world).is_empty());
    let balance = mana(&world);
    let due = world.game.frame as i32 + 7;
    world.apply(guest, &ClientMessage::Cast(CastCommand {
        hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Unit { unit_type, unit_id: target },
    }).encode());
    assert_eq!(marker(&world), due);
    assert_eq!(mana(&world), balance - (7 << 8));
    advance_to(&mut world, due - 1);
    for peer in [guest, observer] {
        world.flush(peer, false);
    }

    // Taking an item in hand leaves the cast running until its action frame.
    let lift = ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }).encode();
    assert_eq!(lift[0], 0x19);
    world.apply(guest, &lift);
    assert_eq!(cursor(&mut world), [item_id]);
    assert_eq!(world.area.st.units[unit as usize].mode, super::pmode::CAST);
    assert_eq!(marker(&world), due);
    assert!(!done(&mut world));
    let summon = &world.area.st.combat.summon;
    if portal {
        assert_eq!(summon.object_target.get(&unit), Some(&town));
        assert!(world.act_slot(0).world.object(town).unwrap().targetable);
    } else {
        assert_eq!(summon.item_target.get(&unit), Some(&target));
        assert!(super::on_ground(&world, target));
    }
    let before = world.area.npc_player(1).unwrap();
    let paid = mana(&world);
    assert!((balance - (7 << 8)..balance).contains(&paid));
    let start = world.area.st.combat.sorc.log.len();
    step(&mut world);
    let events = world.area.st.combat.sorc.log[start..].iter().filter(|event| match event {
        SorcEvent::Telekinesis { player, .. } => *player == unit,
        SorcEvent::Skill { unit: caster, func: 21, .. } => *caster == unit,
        _ => false,
    }).cloned().collect::<Vec<_>>();
    assert_eq!(events, [SorcEvent::Skill { frame: due as u32, unit, skill: 43, level: 1, func: 21, ok: false }]);
    assert!(!done(&mut world));
    assert_eq!(marker(&world), 0);
    assert!((paid..balance).contains(&mana(&world)));
    assert_eq!(cursor(&mut world), [item_id]);
    let after = world.area.npc_player(1).unwrap();
    assert_eq!((after.1, after.2), (before.1, before.2));
    if portal {
        assert_eq!(world.act_slot(0).world.own_portals(0), Some((field, Some(town))));
    } else {
        assert!(super::on_ground(&world, target));
        assert!(world.area.st.loot.as_ref().unwrap().inventories.iter()
            .all(|inv| inv.items.iter().all(|item| item.guid != target)));
    }
    let sent = messages(&mut world, guest);
    assert!(sent.iter().any(|message| matches!(message, ServerMessage::ItemOwned(item)
        if item.action == action::REMOVE_FROM_CONTAINER && item.item_id == item_id
            && item.owner_type == 0 && item.owner_id == 2)));
    assert!(!sent.iter().chain(messages(&mut world, observer).iter()).any(|message| {
        matches!(message, ServerMessage::PlaySound(p) if p.unit_type == 0 && matches!(p.sound, 1 | 8 | 0x13))
    }));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn telekinesis_akara_dialogue_blocks_potion_at_release() {
    talk_during_telekinesis(*b"vps ");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn telekinesis_akara_dialogue_blocks_sapphire_at_release() {
    talk_during_telekinesis(*b"gsb ");
}

fn talk_during_telekinesis(code: [u8; 4]) {
    use crate::monster::{ai::UNIT_MONSTER, live::combat::skill_sor::SorcEvent};

    let mut hero = player(1, b"IrisTalk", 0);
    hero.expansion = false;
    hero.client.class = 1;
    hero.client.level = 20;
    hero.skills.push((43, 1));
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    let mut viewer = player(2, b"Viewer", 0);
    viewer.expansion = false;
    let (mut world, [owner, observer]) = admit_pair(hero, viewer, COMMITTED_MAP_SEED);
    super::quest_timer_tests::populate(&mut world, 0, 1);
    let akara = world.area.st.units.iter()
        .find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x94 && u.room.is_some()).expect("Rogue Encampment Akara");
    let (npc, room, (x, y)) = (akara.guid, akara.room.unwrap() as usize, akara.pos);
    for seat in 0..2 {
        world.with_frame_state(|s, a, g| super::super::relocate(s, a, g, seat, room, [x, y])).unwrap().unwrap();
    }
    step(&mut world);
    let (_, pos, room, _) = world.area.npc_player(0).unwrap();
    let st = &mut world.area.st;
    let loot = st.loot.as_mut().unwrap();
    let guid = loot.place(&mut st.map, code, pos, room.unwrap(), false, None).unwrap();
    step(&mut world);
    select(&mut world, owner, 43);
    let unit = world.player_unit_id(0).unwrap();
    let mana = |world: &LiveWorld| world.area.st.units[unit as usize].stat(super::super::STAT_MANA);
    let done = |world: &mut LiveWorld| world.area.with_ctx(|ctx| ctx.mon_sync_flag_out(unit, 0) != 0);
    let cast = ClientMessage::Cast(CastCommand {
        hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Unit { unit_type: 4, unit_id: guid },
    }).encode();
    let potion = code == *b"vps ";
    for busy in [true, false] {
        let balance = mana(&world);
        let frame = world.game.frame as u32 + 7;
        world.apply(owner, &cast);
        assert_eq!(mana(&world), balance - (7 << 8));
        advance_to(&mut world, frame as i32 - 1);
        for peer in [owner, observer] {
            world.flush(peer, false);
        }
        let mut sent = Vec::new();
        if busy {
            // A nearby greeting opens immediately, without replacing the cast with an approach.
            let talk = ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id: npc }).encode();
            assert_eq!(talk[0], 0x13);
            world.apply(owner, &talk);
            sent = messages(&mut world, owner);
            assert!(sent.windows(3).any(|window| matches!(window,
                [ServerMessage::NpcInfo(menu), ServerMessage::GameQuestInfo(_), ServerMessage::QuestInfo(record)]
                    if menu.unit_id == npc && record.unit_id == npc
            )));
            assert_eq!(world.interaction_target(0), Some((1, npc)));
        }
        assert_eq!(world.area.st.units[unit as usize].mode, super::pmode::CAST);
        assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_MODE_CHANGE), frame as i32);
        assert_eq!(world.area.st.combat.summon.item_target.get(&unit), Some(&guid));
        assert!(super::on_ground(&world, guid));
        assert!(!done(&mut world));
        let paid = mana(&world);
        assert!((balance - (7 << 8)..balance).contains(&paid));
        let start = world.area.st.combat.sorc.log.len();
        step(&mut world);
        let events = world.area.st.combat.sorc.log[start..].iter().filter(|event| match event {
            SorcEvent::Telekinesis { player, .. } => *player == unit,
            SorcEvent::Skill { unit: caster, func: 21, .. } => *caster == unit,
            _ => false,
        }).cloned().collect::<Vec<_>>();
        let mut expected = Vec::new();
        if !busy {
            expected.push(SorcEvent::Telekinesis { frame, player: unit, unit_type: 4, guid, pick: potion });
        }
        expected.push(SorcEvent::Skill { frame, unit, skill: 43, level: 1, func: 21, ok: !busy });
        assert_eq!(events, expected);
        assert_eq!(done(&mut world), !busy);
        assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_MODE_CHANGE), 0);
        assert!((paid..balance).contains(&mana(&world)));
        let picked = !busy && potion;
        assert_eq!(super::on_ground(&world, guid), !picked);
        for inv in &world.area.st.loot.as_ref().unwrap().inventories {
            let copies = inv.items.iter().filter(|item| item.guid == guid).count();
            assert_eq!(copies, usize::from(picked && inv.client == 0));
        }

        // Include the next flush in case the sound is queued after the player's visit.
        step(&mut world);
        sent.extend(messages(&mut world, owner));
        let sounds = |packets: &[ServerMessage]| packets.iter().filter_map(|message| match message {
            ServerMessage::PlaySound(p) if p.unit_type == 0 && matches!(p.sound, 1 | 8 | 0x13) => Some(p.sound),
            _ => None,
        }).collect::<Vec<_>>();
        assert_eq!(sounds(&sent), if busy { vec![] } else if potion { vec![1] } else { vec![0x13] });
        assert!(sounds(&messages(&mut world, observer)).is_empty());
        if busy {
            assert_eq!(world.interaction_target(0), Some((1, npc)));
            world.apply(owner, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc }).encode());
            assert_eq!(world.interaction_target(0), None);
            let end = world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM);
            advance_to(&mut world, end);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn telekinesis_returns_through_party_portal_on_first_town_walk_frame() {
    use super::pmode;
    use crate::world::generated::TOWN_LEVEL;

    let (mut world, [_, guest], field, town) = open_party_portal();
    let traveler = world.player_unit_id(1).unwrap();
    let level = |world: &LiveWorld| world.room_level(world.area.npc_player(1).unwrap().2.unwrap() as usize);
    assert_eq!(level(&world), Some(3));
    world.apply(guest, &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: field }).encode());
    // Direct entry can land during the command itself. Only advance while still in the field.
    for _ in 0..100 {
        if level(&world) == Some(TOWN_LEVEL) {
            break;
        }
        step(&mut world);
    }
    assert_eq!(level(&world), Some(TOWN_LEVEL));
    let portal = world.act_slot(0).world.object(town).unwrap();
    assert!(portal.targetable);
    assert_eq!(portal.pair, Some(field));
    assert_eq!(world.area.st.units[traveler as usize].mode, pmode::TOWN_WALK);
    assert_eq!(super::moving(&world, 1), Some(pmode::TOWN_WALK));
    let landing = world.slots[1].as_ref().unwrap().walker.path.fixed;
    let mana = |world: &LiveWorld| world.area.st.units[traveler as usize].stat(super::super::STAT_MANA);
    let balance = mana(&world);
    let due = world.game.frame as i32 + 7;
    cast_portal_telekinesis(&mut world, guest, town);
    assert_eq!(world.area.st.units[traveler as usize].mode, pmode::CAST);
    assert_eq!(world.area.st.combat.summon.object_target.get(&traveler), Some(&town));
    assert_eq!(mana(&world), balance - (7 << 8));
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &traveler, EVENT_MODE_CHANGE), due);
    while (world.game.frame as i32) < due {
        assert_eq!(level(&world), Some(TOWN_LEVEL));
        assert_eq!(world.slots[1].as_ref().unwrap().walker.path.fixed, landing);
        step(&mut world);
    }
    assert_eq!(level(&world), Some(3));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn telekinesis_picks_up_ground_key_during_town_walk() {
    use super::{MoveCommand, Position, pmode};

    let mut picker = player(2, b"Picker", 0);
    picker.expansion = false;
    picker.client.class = 1;
    picker.client.level = 20;
    picker.skills.push((43, 1));
    let vitals = picker.client.unit.as_mut().unwrap();
    vitals.mana = 100 << 8;
    vitals.max_mana = vitals.mana;
    let mut viewer = player(1, b"Viewer", 0);
    viewer.expansion = false;
    let (mut world, [_, guest]) = admit_pair(viewer, picker, COMMITTED_MAP_SEED);
    let ([x, y], room, unit) = super::leave_start(&mut world, guest);
    let st = &mut world.area.st;
    let key = st.loot.as_mut().unwrap().place(&mut st.map, *b"key ", (x, y), room as u32, false, None).unwrap();
    step(&mut world);
    world.apply(guest, &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
    world.apply(guest, &MoveCommand::Walk(Position { x: x as u16, y: y as u16 }).encode());
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::TOWN_WALK);
    let due = world.game.frame as i32 + 7;
    world.apply(guest, &ClientMessage::Cast(CastCommand {
        hand: CastHand::Right, repeat: CastRepeat::Press, stand: false,
        target: CastTarget::Unit { unit_type: 4, unit_id: key },
    }).encode());
    assert_eq!(world.area.st.units[unit as usize].mode, pmode::CAST);
    assert_eq!(world.area.st.combat.summon.item_target.get(&unit), Some(&key));
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_MODE_CHANGE), due);
    advance_to(&mut world, due - 1);
    assert!(super::on_ground(&world, key));
    step(&mut world);
    assert!(!super::on_ground(&world, key));
    let inv = world.area.st.loot.as_mut().unwrap().inventory(1);
    assert!(inv.items.iter().any(|i| i.guid == key && i.mode == mode::CONTAINER && i.page == PAGE_INVENTORY));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn open_field_portal_refuses_telekinesis_but_allows_party_interaction() {
    let (mut world, [_, guest], field, _) = open_party_portal();
    let traveler = world.player_unit_id(1).unwrap();
    let mana = |world: &LiveWorld| world.area.st.units[traveler as usize].stat(super::super::STAT_MANA);
    let before = world.area.npc_player(1).unwrap();
    assert_eq!(world.room_level(before.2.unwrap() as usize), Some(3));
    let balance = mana(&world);
    assert!(balance > 0);

    // A previous target must not survive the refused object selection.
    let summon = &mut world.area.st.combat.summon;
    summon.item_target.insert(traveler, 1);
    summon.object_target.insert(traveler, field);
    // Completing the opening animation does not make the field end a Telekinesis target.
    cast_portal_telekinesis(&mut world, guest, field);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &traveler, EVENT_END_ANIM), 0);
    assert!(!world.area.st.combat.summon.item_target.contains_key(&traveler));
    assert!(!world.area.st.combat.summon.skill_objects[&field].targetable);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &traveler, EVENT_MODE_CHANGE), 0);
    assert!(!world.area.st.combat.summon.object_target.contains_key(&traveler));
    assert_eq!(mana(&world), balance);
    let release = world.game.frame as i32 + 7;
    advance_to(&mut world, release);
    assert_eq!(mana(&world), balance);
    let after = world.area.npc_player(1).unwrap();
    assert_eq!((after.1, after.2), (before.1, before.2));
    enter_town_through_portal(&mut world, guest, field);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn town_portal_telekinesis_orders_party_polls_and_exit_walk_on_release() {
    use super::super::CastPacket;
    use crate::{monster::live::combat::summon::EVENT_ALLY_INFO, world::portal::SOUND_ENTER};

    let (mut world, peers @ [owner, guest], field, town) = open_party_portal();
    enter_town_through_portal(&mut world, guest, field);

    // Both players were admitted together. Leave their polls ahead of the cast marker.
    let [host, traveler] = [0, 1].map(|seat| world.player_unit_id(seat).unwrap());
    let due = world.area.timers.pending_frame(TimerFamily::Player, &host, EVENT_ALLY_INFO);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &traveler, EVENT_ALLY_INFO), due);
    assert!(due >= world.game.frame as i32 + 7);
    advance_to(&mut world, due - 7);
    assert_eq!(world.area.st.units[traveler as usize].mode, super::super::pmode::TOWN_NEUTRAL);
    cast_portal_telekinesis(&mut world, guest, town);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &traveler, EVENT_MODE_CHANGE), due);
    advance_to(&mut world, due - 1);
    let before = [0, 1].map(|seat| area_pos(&world, seat));
    for peer in peers {
        world.flush(peer, false);
    }

    step(&mut world);
    let (x, y) = area_pos(&world, 1);
    let landing = [x as u16, y as u16];
    let target = landing.map(|v| v + 5);
    let movement = |m: &ServerMessage| match m {
        ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id: 2, hit_class: 1, x, y, .. }) => {
            assert_eq!([*x, *y], target);
            Some(0x0d)
        }
        ServerMessage::PlayerMove(p) if p.unit_type == 0 && p.unit_id == 2 => {
            assert_eq!((p.flags, [p.x, p.y], [p.target_x, p.target_y]), (1, landing, target));
            Some(0x0f)
        }
        _ => None,
    };
    for (peer, ally, pos) in [(guest, 1, before[0]), (owner, 2, before[1])] {
        let mut events = Vec::new();
        for m in messages(&mut world, peer) {
            match &m {
                ServerMessage::PartyAutomap(p) if p.unit_id == ally => {
                    assert_eq!((p.x, p.y), (pos.0 as u32, pos.1 as u32));
                    events.push(0x90);
                }
                // The destination reveal can be followed by other visible rooms.
                ServerMessage::RoomAdd(p) if peer == guest && p.area == 3 && !events.contains(&0x07) => events.push(0x07),
                ServerMessage::CreatePlayer(p) if p.unit_id == 2 => {
                    assert_eq!([p.x, p.y], landing);
                    events.push(0x59);
                }
                ServerMessage::Reassign(p) if peer == owner && p.unit_type == 0 && p.unit_id == 2 => {
                    assert_eq!((p.reassign, [p.x, p.y]), (1, landing));
                    events.push(0x15);
                }
                ServerMessage::PlaySound(p) if peer == owner && p.unit_type == 0 && p.unit_id == 2 && p.sound == SOUND_ENTER => events.push(0x2c),
                ServerMessage::DelayedState(p) if peer == owner && p.unit_type == 0 && p.unit_id == 2 => events.push(0xa7),
                _ => events.extend(movement(&m)),
            }
        }
        if peer == guest {
            assert_eq!(events, [0x90, 0x07, 0x0d]);
        } else {
            assert_eq!(events, [0x90, 0x59, 0x15, 0x0f, 0x2c, 0xa7]);
        }
    }
    step(&mut world);
    for peer in peers {
        assert!(messages(&mut world, peer).iter().all(|m| movement(m).is_none()));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn portal_replacement_and_telekinesis_travel_follow_same_frame_cast_order() {
    use crate::monster::live::combat::skill_sor::SorcEvent;
    use crate::world::generated::TOWN_LEVEL;

    for travel_first in [true, false] {
        let (mut world, peers, old, old_town) = open_party_portal();
        enter_town_through_portal(&mut world, peers[1], old);
        let owner_room = world.area.npc_player(0).unwrap().2.unwrap();
        assert_eq!(world.room_level(owner_room as usize), Some(3));
        let portal = world.act_slot(0).world.object(old_town).unwrap();
        assert_eq!((portal.mode, portal.pair), (2, Some(old)));
        let [x, y] = portal.position;
        let traveler = world.player_unit_id(1).unwrap();
        let mana = |world: &LiveWorld| world.area.st.units[traveler as usize].stat(super::super::STAT_MANA);
        let balance = mana(&world);
        let due = world.game.frame as i32 + 7;
        for seat in if travel_first { [1, 0] } else { [0, 1] } {
            if seat == 0 {
                assert_eq!(cast(&mut world, peers[0]), due);
            } else {
                cast_portal_telekinesis(&mut world, peers[1], old_town);
                assert_eq!(mana(&world), balance - (7 << 8));
                assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &traveler, EVENT_MODE_CHANGE), due);
            }
        }
        advance_to(&mut world, due - 1);
        let summon = &world.area.st.combat.summon;
        assert_eq!(summon.object_target.get(&traveler), Some(&old_town));
        assert_eq!(summon.skill_objects.get(&old_town).map(|o| (o.pos, o.targetable)), Some(((x, y), true)));
        assert_eq!(world.act_slot(0).world.own_portals(0), Some((old, Some(old_town))));
        assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 2);
        let before = world.area.npc_player(1).unwrap();
        assert_eq!(world.room_level(before.2.unwrap() as usize), Some(TOWN_LEVEL));

        // Only a release before replacement can use the original destination.
        // Either outcome retains the startup cost without paying it twice.
        let paid = mana(&world);
        let log_start = world.area.st.combat.sorc.log.len();
        let done = |world: &mut LiveWorld| world.area.with_ctx(|ctx| ctx.mon_sync_flag_out(traveler, 0) != 0);
        assert!(!done(&mut world));
        step(&mut world);
        assert!((paid..balance).contains(&mana(&world)));
        let release = world.area.st.combat.sorc.log[log_start..].iter().filter(|event| match event {
            SorcEvent::Telekinesis { player, .. } => *player == traveler,
            SorcEvent::Skill { unit, func: 21, .. } => *unit == traveler,
            _ => false,
        }).cloned().collect::<Vec<_>>();
        let frame = due as u32;
        let mut expected = Vec::new();
        if travel_first {
            expected.push(SorcEvent::Telekinesis { frame, player: traveler, unit_type: 2, guid: old_town, pick: false });
        } else {
            // A missing target fails before setting the marker. Travel can reset it on mode change.
            assert!(!done(&mut world));
        }
        expected.push(SorcEvent::Skill { frame, unit: traveler, skill: 43, level: 1, func: 21, ok: travel_first });
        assert_eq!(release, expected);
        assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
        let map = &world.act_slot(0).world;
        let (field, Some(town)) = map.own_portals(0).unwrap() else { panic!("missing replacement pair") };
        assert!(map.object(old).is_none() && map.object(old_town).is_none());
        assert_eq!(map.object(field).unwrap().pair, Some(town));
        assert_eq!(map.object(town).unwrap().pair, Some(field));
        let after = world.area.npc_player(1).unwrap();
        if travel_first {
            assert_eq!(world.room_level(after.2.unwrap() as usize), Some(3));
        } else {
            assert_eq!((after.1, after.2), (before.1, before.2));
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn scroll_and_book_town_portal_set_do_done_and_block_repeated_action_frames() {
    use crate::unit_timers::UnitTimer;

    let done = |world: &mut LiveWorld, unit| world.area.with_ctx(|ctx| ctx.mon_sync_flag_out(unit, 0) != 0);

    for skill in [219u16, 220u16] {
        let (mut world, owner) = pair();
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        if skill == 219 {
            let extra = carried(loot, *b"tsc ", mode::BELT, PAGE_NONE, (5, 0));
            let inv = loot.inventory(0);
            inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &extra, &mut Vec::new());
            inv.items.push(extra);
        } else {
            let inv = loot.inventory(0);
            let book = inv.items.iter_mut().find(|i| i.code == u32::from_le_bytes(*b"tbk ")).unwrap();
            book.set(stat::QUANTITY, 2);
            inv.skills.iter_mut().find(|s| s.0 == 220).unwrap().1 = 2;
        }
        world.host_init_level(0, 3, 0).unwrap();
        step(&mut world);
        let unit = world.player_unit_id(0).unwrap();
        select(&mut world, owner, skill);
        let marker = cast(&mut world, owner);
        assert!(marker > world.game.frame as i32);
        advance_to(&mut world, marker - 1);
        assert!(!done(&mut world, unit));
        // Queue a duplicate action marker on the same frame and a chained marker on the next frame.
        for frame in [marker, marker + 1] {
            let repeat = UnitTimer {
                family: TimerFamily::Player,
                unit,
                kind: EVENT_MODE_CHANGE,
                arg1: 1,
                arg2: 0,
                callback: None,
            };
            world.area.timers.schedule(marker - 1, frame, repeat).unwrap();
        }
        step(&mut world);
        assert!(done(&mut world, unit), "skill {skill} must set do_done on portal cast");
        let first_pair = world.act_slot(0).world.own_portals(0);
        assert!(matches!(first_pair, Some((_, Some(_)))), "skill {skill} must open a portal pair");
        let remaining = |world: &LiveWorld| {
            if skill == 219 {
                inventory(world).items.iter().filter(|i| i.code == u32::from_le_bytes(*b"tsc ")).count() as i32
            } else {
                tool(world, 220).stat(stat::QUANTITY)
            }
        };
        assert_eq!(remaining(&world), 1, "same-frame repeated marker must not double-fire skill {skill}");
        step(&mut world);
        assert_eq!(remaining(&world), 1, "chained next-frame marker must not double-fire skill {skill}");
        assert_eq!(world.act_slot(0).world.own_portals(0), first_pair);
    }

    // Town-blocked Town Portal scroll/book still marks do_done; Identify and trade-blocked casts do not.
    let (mut world, owner) = pair();
    let unit = world.player_unit_id(0).unwrap();
    select(&mut world, owner, 217);
    let marker = cast(&mut world, owner);
    advance_to(&mut world, marker);
    assert!(!done(&mut world, unit), "Identify scroll must not set do_done");
    let end = world.area.timers.pending_frame(TimerFamily::Player, &unit, EVENT_END_ANIM);
    advance_to(&mut world, end);

    let tome_id = tool(&world, 220).guid;
    let (x, y) = walk_pos(&world, 0);
    // Blocked by trade before reaching the Town Portal spell: do_done stays clear.
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: 2 }).encode());
    world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id: tome_id, x, y }).encode());
    assert!(!done(&mut world, unit), "trade-blocked Town Portal must not set do_done");
    world.area.st.loot.as_mut().unwrap().inventory(0).interact = None;

    // Blocked by town inside the Town Portal spell: do_done is set, no charge spent.
    world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id: tome_id, x, y }).encode());
    assert!(done(&mut world, unit), "town-blocked Town Portal must set do_done");
    assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
    assert!(world.act_slot(0).world.own_portals(0).is_none());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn same_frame_scroll_town_portal_and_unit_telekinesis_follow_timer_order() {
    use super::pmode;

    for portal_first in [true, false] {
        let mut caster = player(1, b"Portal", 0);
        let mut attacker = player(2, b"TkHit", 0);
        for hero in [&mut caster, &mut attacker] {
            hero.expansion = false;
            hero.client.class = 1;
            hero.client.level = 20;
            let vitals = hero.client.unit.as_mut().unwrap();
            vitals.mana = 100 << 8;
            vitals.max_mana = vitals.mana;
        }
        caster.client.unit.as_mut().unwrap().hitpoints = 1 << 8;
        caster.skills.push((220, 1));
        attacker.skills.push((43, 1));
        let (mut world, peers) = admit_pair(caster, attacker, COMMITTED_MAP_SEED);
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let mut book = carried(loot, *b"tbk ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        book.set(stat::QUANTITY, 2);
        let inv = loot.inventory(0);
        inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &book, &mut Vec::new());
        inv.items.push(book);

        // Declare hostility in town before moving both players into the Blood Moor.
        world.apply(peers[1], &ClientMessage::SquelchHostile(c2s::SquelchHostile {
            relation: 4,
            toggle: 1,
            player_id: 1,
        }).encode());
        for seat in 0..2 {
            world.host_init_level(seat, 3, 0).unwrap();
        }
        step(&mut world);
        let [caster_id, attacker_id] = [0, 1].map(|seat| world.player_unit_id(seat).unwrap());
        assert_eq!(world.area.npc_player(0).unwrap().2, world.area.npc_player(1).unwrap().2);
        select(&mut world, peers[0], 220);
        world.apply(peers[1], &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
        let strike = ClientMessage::Cast(CastCommand {
            hand: CastHand::Right,
            repeat: CastRepeat::Press,
            stand: false,
            target: CastTarget::Unit { unit_type: 0, unit_id: 1 },
        }).encode();
        let due = world.game.frame as i32 + 7;
        for seat in if portal_first { [0, 1] } else { [1, 0] } {
            if seat == 0 {
                assert_eq!(cast(&mut world, peers[0]), due);
            } else {
                world.apply(peers[1], &strike);
                assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &attacker_id, EVENT_MODE_CHANGE), due);
            }
        }
        advance_to(&mut world, due - 1);
        assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 2);
        assert!(world.act_slot(0).world.own_portals(0).is_none());
        step(&mut world);

        assert_eq!(world.area.st.units[caster_id as usize].mode, pmode::DEATH);
        let done = world.area.with_ctx(|ctx| ctx.mon_sync_flag_out(caster_id, 0) != 0);
        if portal_first {
            assert!(done, "portal cast ran before lethal Telekinesis");
            assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
            assert!(matches!(world.act_slot(0).world.own_portals(0), Some((_, Some(_)))));
        } else {
            assert!(!done, "lethal Telekinesis cancelled the later portal cast");
            assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 2);
            assert!(world.act_slot(0).world.own_portals(0).is_none());
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn same_frame_scroll_town_portal_and_monster_telekinesis_order_room_updates() {
    for portal_first in [true, false] {
        let mut caster = player(1, b"Portal", 0);
        let mut attacker = player(2, b"TkMon", 0);
        for hero in [&mut caster, &mut attacker] {
            hero.expansion = false;
            hero.client.class = 1;
            hero.client.level = 20;
            let vitals = hero.client.unit.as_mut().unwrap();
            vitals.mana = 100 << 8;
            vitals.max_mana = vitals.mana;
        }
        caster.skills.push((220, 1));
        attacker.skills.push((43, 1));
        let (mut world, peers) = admit_pair(caster, attacker, COMMITTED_MAP_SEED);
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        let mut book = carried(loot, *b"tbk ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        book.set(stat::QUANTITY, 2);
        let inv = loot.inventory(0);
        inv.update_item_skill(&data.tables, &data.skill_rules, 1, true, &book, &mut Vec::new());
        inv.items.push(book);

        for seat in 0..2 {
            world.host_init_level(seat, 3, 0).unwrap();
        }
        step(&mut world);
        let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
        assert_eq!(room, world.area.npc_player(1).unwrap().2);
        let monster_guid = world.spawn_quest_monster(5, room, x, y).unwrap();
        let monster = world.area.with_ctx(|ctx| ctx.find_monster(monster_guid)).unwrap();
        world.area.timers.remove_unit(TimerFamily::Monster, &monster);
        step(&mut world);

        let attacker_id = world.player_unit_id(1).unwrap();
        select(&mut world, peers[0], 220);
        world.apply(peers[1], &ClientMessage::SelectSkill(c2s::SelectSkill { skill: 43, hand: 0, source: OWN }).encode());
        let strike = ClientMessage::Cast(CastCommand {
            hand: CastHand::Right,
            repeat: CastRepeat::Press,
            stand: false,
            target: CastTarget::Unit { unit_type: 1, unit_id: monster_guid },
        }).encode();
        let due = world.game.frame as i32 + 7;
        for seat in if portal_first { [0, 1] } else { [1, 0] } {
            if seat == 0 {
                assert_eq!(cast(&mut world, peers[0]), due);
            } else {
                world.apply(peers[1], &strike);
                assert_eq!(world.area.timers.pending_frame(TimerFamily::Player, &attacker_id, EVENT_MODE_CHANGE), due);
            }
        }
        advance_to(&mut world, due - 1);
        for peer in peers {
            world.flush(peer, false);
        }
        step(&mut world);

        let (field, Some(_)) = world.act_slot(0).world.own_portals(0).expect("portal pair") else {
            panic!("missing town portal");
        };
        assert_eq!(tool(&world, 220).stat(stat::QUANTITY), 1);
        // The room update list visits the newest change first.
        for peer in peers {
            let order: Vec<_> = messages(&mut world, peer).into_iter().filter_map(|m| match m {
                ServerMessage::WorldObject(p) if p.unit_id == field => Some("portal"),
                ServerMessage::NpcAction(p) if p.unit_id == monster_guid => Some("monster"),
                ServerMessage::NpcState(p) if p.unit_id == monster_guid => Some("monster"),
                ServerMessage::NpcMove(p) if p.unit_id == monster_guid => Some("monster"),
                ServerMessage::NpcStop(p) if p.unit_id == monster_guid => Some("monster"),
                _ => None,
            }).collect();
            let first_portal = order.iter().position(|&e| e == "portal").expect("portal update");
            let first_monster = order.iter().position(|&e| e == "monster").expect("monster update");
            if portal_first {
                assert!(first_monster < first_portal, "portal_first=true: expected monster before portal, got {order:?}");
            } else {
                assert!(first_portal < first_monster, "portal_first=false: expected portal before monster, got {order:?}");
            }
        }
    }
}
