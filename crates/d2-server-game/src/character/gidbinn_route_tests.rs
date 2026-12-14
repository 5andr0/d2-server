//! Follow the generated Gidbinn from the shrine through both rewards and a new game.

use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, c2s},
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
};

use super::super::{itemtail_tests::messages, quest_admission_tests::{load, save}, relocate};
use super::{
    LiveWorld, Peer, admit_pair,
    asheara_menu_tests::{greet, menu},
    gidbinn_rejoin_tests::{FINISHED, check_rewards, reload},
    player, quest_timer_tests::populate, step,
};
use crate::{
    item::item_save_replenish_tests::installed,
    monster::{ai::UNIT_MONSTER, live::{Event, stat}},
    quest::{a3q3, code, ev, int, qs, real, unit},
};

const GIDBINN: u32 = code(b"g33 ");
const ORMUS: i32 = 0xff;
const ASHEARA: i32 = 0xfc;

fn approach(world: &mut LiveWorld, room: usize, at: [i32; 2]) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    step(world);
}

fn summon(world: &mut LiveWorld, peers: [Peer; 2]) -> u32 {
    populate(world, 2, 78);
    let act = &world.act_slot(2).world;
    let shrine = act.objects.iter().find(|o| o.shape.init == 25).expect("Gidbinn shrine");
    let (guid, room, at) = (shrine.guid, act.global_room(shrine.room), shrine.position);
    approach(world, room, at);
    world.apply(peers[0], &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid }).encode());
    let q = world.area.quests().unwrap();
    assert!(q.quest(int::BLADE).sp.a3q3.timer_armed);
    assert!(q.timers.iter().any(|t| t.quest == int::BLADE && t.ticks == 7));

    // The timer is due strictly after tick seven. Its unit misses this frame's visibility pass.
    for _ in world.game.frame..(8 * 20 - 1) {
        step(world);
    }
    let q = world.area.quests().unwrap();
    assert_eq!((q.tick, a3q3::serpent_guid(q)), (7, None));
    for peer in peers {
        world.flush(peer, false);
    }
    step(world);
    let q = world.area.quests().unwrap();
    assert_eq!(q.tick, 8);
    let leader = a3q3::serpent_guid(q).expect("leader on tick eight");
    let target = q.unit(unit::MONSTER, leader).unwrap();
    assert_eq!((target.class, q.room_level(target.room)), (0x197, Some(78)));
    assert!(q.attached[&target.unit()].contains(&int::BLADE));
    assert!(q.quest(int::BLADE).has(ev::MONSTER_KILLED));
    assert!(!q.quest(int::BLADE).sp.a3q3.timer_armed);
    let revealed = |world: &mut LiveWorld, peer| messages(world, peer).iter()
        .any(|m| matches!(m, ServerMessage::AssignNpc(n) if n.unit_id == leader && n.class_id == 0x197));
    assert_eq!(peers.map(|p| revealed(world, p)), [false, false]);
    step(world);
    assert_eq!(peers.map(|p| revealed(world, p)), [true, false]);
    leader
}

fn defeat_leader(world: &mut LiveWorld, hero: Peer, leader: u32) -> i32 {
    let boss = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == leader).unwrap();
    let (victim, level, room, (x, y)) = (boss.id, boss.stat(stat::LEVEL), boss.room.unwrap(), boss.pos);
    assert!(boss.stat(stat::HITPOINTS) > 0);
    approach(world, room as usize, [x, y]);

    // Give the unarmed hero a decisive hit. Attack still rolls to hit and resolves on its action frame.
    let fighter = world.area.st.units.iter_mut().find(|u| u.client == Some(0)).unwrap();
    assert!(fighter.stat(stat::HITPOINTS) > 0, "the hero must survive the wait at the shrine");
    fighter.set(stat::TOHIT, 10_000);
    fighter.set(stat::MINDAMAGE, 5_000);
    fighter.set(stat::MAXDAMAGE, 5_000);
    let player = fighter.id;
    let attack = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit { unit_type: UNIT_MONSTER, unit_id: leader },
        stand: false,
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
    let events = &world.area.st.events;
    assert!(events.iter().any(|e| matches!(e, Event::Hit { attacker, victim: id, damage, result, .. }
        if *attacker == player && *id == victim && *damage > 0 && *result & 3 == 3)), "lethal melee hit on the shrine leader");
    assert!(events.iter().any(|e| matches!(e, Event::Kill { killer, victim: id, .. } if *killer == player && *id == victim)));
    assert_eq!(world.area.monster_hitpoints(victim), 0);
    let blade = world.area.quests().unwrap().quest(int::BLADE);
    assert!(blade.sp.a3q3.serpent_item_dropped);
    assert!(!blade.has(ev::MONSTER_KILLED));
    level
}

fn pick_up(world: &mut LiveWorld, hero: Peer, level: i32) {
    let mut drops = world.area.st.loot.as_ref().unwrap().items.iter().filter(|g| g.item.code == GIDBINN);
    let drop = drops.next().expect("Gidbinn on the ground");
    assert!(drops.next().is_none());
    assert_eq!(drop.item.item_level, level.max(1));
    let (unit_id, room, (x, y)) = (drop.item.guid, drop.room.unwrap(), drop.item.pos);
    approach(world, room as usize, [x, y]);
    let pickup = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id, to_cursor: 0 });
    world.apply(hero, &pickup.encode());
    step(world);
    let loot = world.area.st.loot.as_ref().unwrap();
    assert!(!loot.items.iter().any(|g| g.item.guid == unit_id));
    assert!(loot.inventories[0].items.iter().any(|i| i.guid == unit_id && i.code == GIDBINN));
    let q = world.area.quests().unwrap();
    assert!(q.has_item(0, GIDBINN));
    assert!(q.qget(0, real::BLADE, qs::STEP5) && q.qget(0, real::BLADE, qs::STEP9));
}

fn visit(world: &mut LiveWorld, hero: Peer, class: i32) -> u32 {
    let npc = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class && u.room.is_some())
        .unwrap_or_else(|| panic!("missing generated Kurast NPC {class}"));
    let (guid, room, (x, y)) = (npc.guid, npc.room.unwrap(), npc.pos);
    assert_eq!(world.room_level(room as usize), Some(75));
    approach(world, room as usize, [x, y]);
    world.flush(hero, false);
    guid
}

fn select(world: &mut LiveWorld, hero: Peer, npc_id: u32, message: u16) {
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: u32::from(message) }).encode());
    step(world);
}

fn leave(world: &mut LiveWorld, hero: Peer, unit_id: u32) {
    world.apply(hero, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), None);
}

fn talk_to_ormus(world: &mut LiveWorld, hero: Peer, line: u16) {
    let unit_id = visit(world, hero, ORMUS);
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id }).encode());
    assert!(messages(world, hero).iter().any(|m| matches!(m, ServerMessage::NpcInfo(info)
        if info.unit_id == unit_id && info.entries.iter().any(|entry| entry.menu == 0 && entry.string_id == line))),
        "Ormus must offer line {line:#x}");
    world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), Some(1));
    select(world, hero, unit_id, line);
    leave(world, hero, unit_id);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn gidbinn_shrine_to_iron_wolf_and_rare_ring_through_live_combat() {
    let (_, tables) = installed();
    let empty = save(&tables, "Blade", b"JM\0\0");
    let (admission, mut fighter) = load(&tables, "Blade", &empty, 1);
    fighter.act = 2;
    fighter.client.level = 24;
    fighter.quest_record[usize::from(real::ABLE_ACT3)] = 1 << qs::COMPLETED;
    let vitals = fighter.client.unit.as_mut().unwrap();
    // The hero stands among the native packs for all eight quest ticks.
    vitals.hitpoints = 5000 << 8;
    vitals.max_life = vitals.hitpoints;
    let (mut world, peers) = admit_pair(fighter, player(2, b"Witness", 0), 0);
    let [hero, witness] = peers;
    let leader = summon(&mut world, peers);
    let level = defeat_leader(&mut world, hero, leader);
    pick_up(&mut world, hero, level);

    populate(&mut world, 2, 75);
    talk_to_ormus(&mut world, hero, 0x24b);
    let q = world.area.quests().unwrap();
    assert!(q.qget(0, real::BLADE, qs::STEP6) && !q.has_item(0, GIDBINN));
    assert!(!world.area.st.loot.as_ref().unwrap().inventories[0].items.iter().any(|i| i.code == GIDBINN));

    let asheara = visit(&mut world, hero, ASHEARA);
    let rows = greet(&mut world, hero, asheara);
    assert_eq!(menu(&mut world, hero, asheara), rows);
    let (name, seed) = rows[0];
    select(&mut world, hero, asheara, 0x24d);
    let (merc, _, dead) = world.area.npc_hireling(0).expect("free Iron Wolf");
    assert!(!dead);
    assert_eq!(world.area.npc_view(merc).unwrap().class, 359);
    // The offers are private. Both players receive the hired pet's identity.
    let assigned = |m: &ServerMessage| matches!(m, ServerMessage::AssignMerc(a)
        if a.pet_id == merc && a.name_string == u32::from(name) && a.name_seed == seed);
    assert!(messages(&mut world, hero).iter().any(assigned));
    let remote = messages(&mut world, witness);
    assert!(remote.iter().any(assigned));
    assert!(!remote.iter().any(|m| matches!(m, ServerMessage::MercListStart(_) | ServerMessage::MercForHire(_))));
    assert_eq!(menu(&mut world, hero, asheara), rows[1..]);
    leave(&mut world, hero, asheara);
    let q = world.area.quests().unwrap();
    assert!(q.qget(0, real::BLADE, qs::STEP7));
    assert!(!q.qget(0, real::BLADE, qs::STEP8) && !q.qget(0, real::BLADE, qs::COMPLETED));

    talk_to_ormus(&mut world, hero, 0x251);
    let q = world.area.quests().unwrap();
    for flag in [qs::STEP8, qs::JUST_COMPLETED, qs::COMPLETED] {
        assert!(q.qget(0, real::BLADE, flag));
        assert!(!q.qget(1, real::BLADE, flag));
    }
    // Killing the leader without first speaking to Hratli sets steps 2 and 4.
    // The pickup adds steps 5 and 9, which survive the hand-in and the new game.
    let word = FINISHED | (1 << qs::STEP2) | (1 << qs::STEP4) | (1 << qs::STEP5) | (1 << qs::STEP9);
    check_rewards(&world, hero, word);
    let (_, returning) = reload(&mut world, hero, admission, &tables, "Blade", 1, word);
    drop(world);

    let (world, [hero, _]) = admit_pair(returning, player(2, b"Witness", 0), 0);
    check_rewards(&world, hero, word & !(1 << qs::JUST_COMPLETED));
    assert_eq!(world.area.merc_save_data(0).unwrap().seed, seed);
}
