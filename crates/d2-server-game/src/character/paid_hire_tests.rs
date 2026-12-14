//! Paid hires from a greeting, the hire menu and the list after a purchase.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};

use super::super::{STAT_GOLDBANK, itemtail_tests::messages, relocate};
use super::{LiveWorld, Peer, admit_pair, asheara_menu_tests::menu, player, step};
use crate::{
    npc::{HIRE_CLASSES, act_of, rolls},
    path::COLLIDE_WALL,
    quest::{qs, real},
    seed::{Seed, streams::UnitType},
    world::generated::COMMITTED_MAP_SEED,
};

type Offer = (u16, u32);

fn offers(sent: &[ServerMessage]) -> Vec<Offer> {
    sent.iter().filter_map(|m| match m {
        ServerMessage::MercForHire(row) => Some((row.name_id, row.seed)),
        _ => None,
    }).collect()
}

fn seller(class: i32, expansion: bool) -> (LiveWorld, [Peer; 2], u32, Vec<Offer>) {
    seller_with_hero(class, expansion, player(1, b"Hero", 100_000))
}

fn seller_with_hero(class: i32, expansion: bool, mut hero: super::LivePlayer) -> (LiveWorld, [Peer; 2], u32, Vec<Offer>) {
    let act = act_of(class).unwrap();
    let mut witness = player(2, b"Witness", 0);
    hero.client.level = 32;
    for p in [&mut hero, &mut witness] {
        p.act = act;
        p.expansion = expansion;
        for &quest in [real::ABLE_ACT2, real::ABLE_ACT3, real::ABLE_ACT4, real::ABLE_ACT5].iter().take(usize::from(act)) {
            p.quest_record[usize::from(quest)] = 1 << qs::COMPLETED;
        }
    }
    if act == 4 {
        hero.quest_record[usize::from(real::RESCUE)] = 1 << qs::COMPLETED;
    }
    let (mut world, peers) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    let room = world.area.npc_player(0).unwrap().2.unwrap();
    let [left, top, width, height] = world.area.st.ai.rooms[&room].rect;
    let (x, y) = (left + width / 2, top + height / 2);
    world.area.map_mut().remove_vector(Some(room as usize), x, y, 17, 9, u16::MAX);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room as usize, [x, y])).unwrap().unwrap();
    assert_eq!(world.area.npc_player(0).unwrap().1, (x, y));
    let npc = world.spawn_quest_monster(class, Some(room), x + 4, y).unwrap();
    assert_eq!(world.area.npc_view(npc).unwrap().pos, (x + 4, y));
    world.flush(peers[0], false);
    world.apply(peers[0], &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc }).encode());
    let rows = offers(&messages(&mut world, peers[0]));
    assert!(rows.len() >= 2, "seller {class}");
    world.apply(peers[0], &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc }).encode());
    for peer in peers {
        world.flush(peer, false);
    }
    (world, peers, npc, rows)
}

fn hire(world: &mut LiveWorld, hero: Peer, npc_id: u32, name: u16) -> Vec<ServerMessage> {
    world.apply(hero, &ClientMessage::Hire(c2s::Hire { npc_id, hireling_id: u32::from(name) }).encode());
    messages(world, hero)
}

fn room_seed(rings: usize) -> Seed {
    let mut seed = Seed::initial_default();
    for _ in 0..4 * rings {
        seed.draw();
    }
    seed
}

fn check_failure(world: &mut LiveWorld, peers: [Peer; 2], npc: u32, name: u16, result: u8, gold: i32) {
    let seller = world.area.npc_view(npc).unwrap();
    let room = seller.room.unwrap();
    let slots = world.npc.control.npc(seller.class).unwrap().hire.clone();
    let pet = world.area.npc_hireling(0);
    let saved = world.area.merc_save_data(0);
    let last = world.shared_guids.last(UnitType::Monster);
    let game = world.rng.game();
    let control = world.rng.npc_control().clone();
    world.area.st.ai.rooms.get_mut(&room).unwrap().seed = Seed::initial_default();
    let sent = hire(world, peers[0], npc, name);
    assert!(matches!(sent.as_slice(), [ServerMessage::NpcTransaction(t)] if t.transaction_type == 0
        && t.result == result && t.unit_id == u32::MAX && t.gold == gold as u32), "seller {}: {sent:?}", seller.class);
    assert!(messages(world, peers[1]).is_empty());
    assert_eq!(world.area.st.ai.rooms[&room].seed, room_seed(if result == 0x0f { 8 } else { 0 }));
    assert_eq!(world.shared_guids.last(UnitType::Monster), last);
    assert_eq!(world.rng.game(), game);
    assert_eq!(*world.rng.npc_control(), control);
    assert_eq!(world.npc.control.npc(seller.class).unwrap().hire, slots);
    assert_eq!(world.area.npc_hireling(0), pet);
    assert_eq!(world.area.merc_save_data(0), saved);
    let inventory = &world.area.st.loot.as_ref().unwrap().inventories[0];
    assert_eq!(inventory.hireling, pet.map(|p| p.0));
    assert_eq!(inventory.gold, gold);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn paid_hire_keeps_the_offer_and_companion_after_exhausting_both_searches() {
    for class in HIRE_CLASSES {
        let (mut world, peers, npc, rows) = seller(class, true);
        let [hero, witness] = peers;
        let (_, (x, y), room, level) = world.area.npc_player(0).unwrap();
        let room = room.unwrap();
        let tables = &world.npc.tables.as_ref().unwrap().hirelings;
        let act = i32::from(act_of(class).unwrap());
        let merc_class = rolls::hireling_entry(tables, true, class, 0).unwrap().class;
        let cost = rolls::roll_merc_stats(tables, true, level, rows[0].1, act, 0).unwrap().cost;
        let replacement = rolls::roll_merc_stats(tables, true, level, rows[1].1, act, 0).unwrap().cost;
        assert!(cost > 0 && replacement > 1);
        for cell in &mut world.area.map_mut().rooms[room as usize].cells {
            *cell |= COLLIDE_WALL;
        }
        let (name, seed) = rows[0];
        check_failure(&mut world, peers, npc, name, 0x0f, 100_000 - cost);
        assert!(world.area.npc_hireling(0).is_none());
        assert_eq!(menu(&mut world, hero, npc), rows);

        // Seven subtiles from the seller, this opening is on the player's first ring only.
        let st = &world.area.st;
        let rules = std::iter::once(&st.rules).chain(&st.classes).find(|r| r.class.id == merc_class).unwrap();
        let size = i32::from(rules.class.size_x);
        world.area.map_mut().remove_width(Some(room as usize), x - 3, y, size, u16::MAX);
        world.area.st.ai.rooms.get_mut(&room).unwrap().seed = Seed::initial_default();
        let last = world.shared_guids.last(UnitType::Monster);
        let sent = hire(&mut world, hero, npc, name);
        let (merc, _, dead) = world.area.npc_hireling(0).expect("retry on the player's ring");
        assert!(!dead);
        assert_eq!(merc, last + 1);
        let hired = world.area.npc_view(merc).unwrap();
        assert_eq!((hired.class, hired.room, hired.pos), (merc_class, Some(room), (x - 3, y)));
        assert_eq!(world.area.st.ai.rooms[&room].seed, room_seed(5));
        let assigned = |m: &ServerMessage| matches!(m, ServerMessage::AssignMerc(a)
            if a.pet_id == merc && a.name_string == u32::from(name) && a.name_seed == seed);
        let list = sent.iter().position(|m| matches!(m, ServerMessage::MercListStart(_))).unwrap();
        assert!(sent.iter().position(assigned).unwrap() < list);
        assert!(messages(&mut world, witness).iter().any(assigned));
        assert_eq!(offers(&sent[list..]), rows[1..]);
        let balance = 100_000 - 2 * cost;
        assert!(matches!(sent.last(), Some(ServerMessage::NpcTransaction(t))
            if t.result == 5 && t.unit_id == merc && t.gold == balance as u32));

        // An active name or inadequate funds stops before either search. A funded replacement
        // spends carried gold first and leaves the original companion in place on failure.
        check_failure(&mut world, peers, npc, name, 9, balance);
        world.area.st.loot.as_mut().unwrap().inventory(0).gold = 1;
        check_failure(&mut world, peers, npc, rows[1].0, 0x0c, 1);
        world.add_unit_stat(0, STAT_GOLDBANK, replacement + 20);
        world.area.map_mut().add_width(Some(room as usize), x - 3, y, size, COLLIDE_WALL);
        check_failure(&mut world, peers, npc, rows[1].0, 0x0f, 0);
        let owner = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap();
        assert_eq!(owner.stat(STAT_GOLDBANK), 21);
        assert_eq!(menu(&mut world, hero, npc), rows[1..]);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn paid_replacement_removes_the_visible_hireling_once_on_the_next_room_update() {
    let (mut world, peers, npc, rows) = seller(0x96, true);
    let [hero, witness] = peers;
    hire(&mut world, hero, npc, rows[0].0);
    let (old, _, _) = world.area.npc_hireling(0).unwrap();
    step(&mut world);
    for peer in peers {
        assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::AssignNpc(a) if a.unit_id == old)));
    }

    let owner = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let sent = hire(&mut world, hero, npc, rows[1].0);
    let (new, _, _) = world.area.npc_hireling(0).unwrap();
    assert_ne!(new, old);
    assert!(world.area.npc_view(old).is_none());
    assert!(!world.area.st.combat.merc.pet_data.contains_key(&(owner, old)));
    assert!(matches!(sent.last(), Some(ServerMessage::NpcTransaction(t)) if t.result == 5 && t.unit_id == new));
    let observed = messages(&mut world, witness);
    assert!(matches!(sent.first(), Some(ServerMessage::MercReviveCost(c)) if c.name_id == 0xffff && c.cost == 0));
    assert!(!observed.iter().any(|m| matches!(m, ServerMessage::MercReviveCost(_))));

    // Both pet list notifications precede the new assignment. The room still owes one removal.
    let removed = |m: &&ServerMessage| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 1 && u.unit_id == old);
    for replies in [sent, observed] {
        let assigned = replies.iter().position(|m| matches!(m, ServerMessage::AssignMerc(a) if a.pet_id == new && a.owner_id == 1)).unwrap();
        let dismissed = |m: &&ServerMessage| matches!(m, ServerMessage::PetUpdate(p) if p.add == 0 && p.pet_id == old);
        assert_eq!(replies[..assigned].iter().filter(dismissed).count(), 2);
        assert_eq!(replies.iter().filter(removed).count(), 0);
    }

    step(&mut world);
    for peer in peers {
        assert_eq!(messages(&mut world, peer).iter().filter(removed).count(), 1);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn saved_dead_hireling_reveals_before_the_receipt_and_updates_both_viewers_once() {
    use crate::item::generate::flag;
    use d2_items::{
        item_codec::{Extended, Item, MODE_EQUIP, NormalData, Quality},
        items::{BodyLoc, ItemAction, ItemLocation, decode_item_packet},
    };
    use d2_save::save_header::SavedHireling;
    use ServerMessage::*;

    let mut hero = player(1, b"Keeper", 100_000);
    hero.hireling = Some(SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 5000, dead: true });
    hero.hireling_items.push(Item {
        flags: flag::IDENTIFIED, format: 101, mode: MODE_EQUIP, ground: None, body_loc: 4, x: 0, y: 0, page: 0,
        ear: None, code: *b"sbw ", gold: None, quest_diff: None, name: None, realm: None, socketed: Vec::new(),
        ext: Some(Extended {
            n_socketed: 0, seed: 7, ilvl: 1, quality: Quality::Normal(NormalData::default()), gfx: None, auto_affix: None,
            runeword: None, defense: None, max_dur: Some(0), cur_dur: None, gold: None, quantity: None, sockets: None,
            set_mask: None, lists: vec![Vec::new()],
        }),
    });
    let (mut world, peers, npc_id, _) = seller_with_hero(0x96, true, hero);
    let (merc, _, dead) = world.area.npc_hireling(0).unwrap();
    assert!(dead);
    world.apply(peers[0], &ClientMessage::ResurrectMerc(c2s::ResurrectMerc { npc_id }).encode());
    for peer in peers {
        let sent = messages(&mut world, peer);
        assert!(matches!(sent.as_slice(), [AssignMerc(a), AssignNpc(n), AddState(s), MercStatWord(xp), NpcStop(stop), ..]
            if [a.pet_id, n.unit_id, s.unit_id, xp.unit_id, stop.unit_id] == [merc; 5]
                && n.life == 128 && xp.stat == 13 && xp.value == 5000), "{sent:?}");
        if peer == peers[0] {
            assert!(matches!(&sent[5..], [MercReviveCost(cost), NpcTransaction(t)]
                if cost.cost == 0 && t.unit_id == merc && t.result == 5));
        } else {
            assert_eq!(sent.len(), 5);
        }
    }

    step(&mut world);
    for peer in peers {
        let sent: Vec<_> = messages(&mut world, peer).into_iter().filter(|m| match m {
            AssignMerc(a) => a.pet_id == merc,
            AssignNpc(n) => n.unit_id == merc,
            Reassign(r) => r.unit_type == 1 && r.unit_id == merc,
            NpcStop(n) => n.unit_id == merc,
            MercStatByte(s) => s.unit_id == merc,
            MercStatWord(s) => s.unit_id == merc,
            MercStatDword(s) => s.unit_id == merc,
            ItemOwned(i) => i.owner_type == 1 && i.owner_id == merc,
            Relator2(r) => r.unit_type == 1 && r.unit_id == merc,
            SetState(s) => s.unit_type == 1 && s.unit_id == merc,
            _ => false,
        }).collect();
        assert!(matches!(sent.as_slice(), [Reassign(_), NpcStop(_), .., SetState(s)] if s.state == 105), "{sent:?}");
        let stats: Vec<_> = sent.iter().filter_map(|m| match m {
            MercStatByte(s) => Some(s.stat),
            MercStatWord(s) => Some(s.stat),
            MercStatDword(s) => Some(s.stat),
            _ => None,
        }).collect();
        assert_eq!(stats, [13, 12, 0, 2, 7, 6, 31, 13, 30, 21, 22, 39, 41, 43, 45]);
        let gear = &sent[2 + stats.len()..sent.len() - 1];
        if peer == peers[0] {
            assert!(matches!(gear, [ItemOwned(_), Relator2(_)]));
            let (bow, _) = decode_item_packet(&gear[0].encode()).unwrap().unwrap();
            assert_eq!(bow.action, ItemAction::Equip);
            assert_eq!(bow.item.location, Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, x: 4, y: 0, page: None }));
            assert_ne!(bow.item.flags.unwrap().0 & flag::RELOAD, 0);
        } else {
            assert!(gear.is_empty());
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn paid_revival_of_a_living_hireling_dismisses_it_without_reassignment() {
    let (mut world, peers, npc_id, rows) = seller(0x96, true);
    let [hero, witness] = peers;
    hire(&mut world, hero, npc_id, rows[0].0);
    let (merc, level, dead) = world.area.npc_hireling(0).unwrap();
    assert!(!dead);
    step(&mut world);
    for peer in peers {
        assert!(messages(&mut world, peer).iter().any(|m| matches!(m, ServerMessage::AssignNpc(a) if a.unit_id == merc)));
    }

    let before = world.area.st.loot.as_ref().unwrap().inventories[0].gold;
    let balance = before - rolls::revive_cost(level);
    world.apply(hero, &ClientMessage::ResurrectMerc(c2s::ResurrectMerc { npc_id }).encode());
    let sent = messages(&mut world, hero);
    let observed = messages(&mut world, witness);
    for replies in [&sent, &observed] {
        assert!(matches!(replies.as_slice(), [ServerMessage::PetUpdate(a), ServerMessage::PetUpdate(b), ..]
            if a.add == 0 && b.add == 0 && a.pet_id == merc && b.pet_id == merc));
    }
    assert_eq!(observed.len(), 2);
    assert!(matches!(&sent[2..], [ServerMessage::MercReviveCost(c), ServerMessage::NpcTransaction(t)]
        if c.name_id == 0xffff && c.cost == 0 && t.result == 5 && t.unit_id == u32::MAX && t.gold == balance as u32));
    assert!(world.area.npc_hireling(0).is_none());
    assert!(world.area.npc_view(merc).is_none());
    assert!(world.area.merc_save_data(0).is_none());
    assert!(world.area.st.loot.as_ref().unwrap().inventories[0].hireling.is_none());

    step(&mut world);
    for peer in peers {
        let replies = messages(&mut world, peer);
        assert!(!replies.iter().any(|m| matches!(m, ServerMessage::AssignMerc(a) if a.pet_id == merc)));
        assert_eq!(replies.iter().filter(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 1 && u.unit_id == merc)).count(), 1);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn paid_hire_prefers_kashyas_first_ring_when_both_searches_have_space() {
    let (mut world, [hero, _], npc, rows) = seller(0x96, false);
    let seller = world.area.npc_view(npc).unwrap();
    let room = seller.room.unwrap();
    world.area.st.ai.rooms.get_mut(&room).unwrap().seed = Seed::initial_default();
    let sent = hire(&mut world, hero, npc, rows[0].0);
    let (merc, _, _) = world.area.npc_hireling(0).unwrap();
    let at = world.area.npc_view(merc).unwrap().pos;
    assert_eq!(at, (seller.pos.0 + 3, seller.pos.1 + 1));
    assert_eq!(world.area.st.ai.rooms[&room].seed, room_seed(1));
    assert_eq!(offers(&sent), rows[1..]);
}
