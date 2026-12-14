//! Follow the first caravan trip with witnesses on opposite sides of the act boundary.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};
use d2_save::save_header::SavedHireling;

use super::super::{itemtail_tests::{carried, messages}, relocate};
use super::{
    ConnectionId, LiveWorld, Peer, PeerIdentity, STATE_IN_GAME, admit_pair, player,
    quest_timer_tests::populate, step, walk_pos,
};
use crate::{
    item::{drop::quality, generate::{PAGE_NONE, flag, mode}, pickup::PAGE_INVENTORY, tables::i16_at},
    monster::{ai::UNIT_MONSTER, live::{Unit, combat::merc_load::{PETTYPE_GOLEM, SKILL_IRON_GOLEM}}},
    quest::{int, qs, real, unit},
    world::{generated::{LUT_GHOLEIN, TOWN_LEVEL}, object_ops::check_waypoint, portal::{TOWN_PORTAL, UNIT_OBJECT}},
};

#[path = "andariel_warriv_tests.rs"]
mod andariel_warriv_tests;

const CATACOMBS: i32 = 37;
const DRY_HILLS: i32 = 42;
const KASHYA: i32 = 0x96;
const WARRIV: i32 = 0x9b;
const DISGUISE: u32 = 176;

fn traveler(world: &LiveWorld) -> &Unit {
    world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap()
}

fn level(world: &LiveWorld, seat: usize) -> i32 {
    world.room_level(world.game.clients[seat].room.unwrap() as usize).unwrap()
}

// Stage the approaches at generated units. Relocation still checks collision and moves pets.
fn approach(world: &mut LiveWorld, seat: usize, room: usize, at: [i32; 2]) {
    world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room, at)).unwrap().unwrap();
    step(world);
}

fn approach_portal(world: &mut LiveWorld, seat: usize, guid: u32) {
    let map = &world.act_slot(world.client_act(seat)).world;
    let portal = map.object(guid).unwrap();
    let (room, at) = (map.global_room(portal.room), portal.position);
    approach(world, seat, room, at);
}

fn enter(world: &mut LiveWorld, hero: Peer, unit_id: u32, destination: i32) {
    approach_portal(world, 0, unit_id);
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: u32::from(UNIT_OBJECT), unit_id }).encode());
    step(world);
    assert_eq!(level(world, 0), destination, "portal {unit_id}");
}

fn scroll(world: &mut LiveWorld, hero: Peer) -> [u32; 2] {
    let loot = world.area.st.loot.as_mut().unwrap();
    let scroll = carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    let item_id = scroll.guid;
    loot.inventory(0).items.push(scroll);
    let (x, y) = walk_pos(world, 0);
    world.apply(hero, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
    let map = &world.act_slot(world.client_act(0)).world;
    let (field, Some(town)) = map.own_portals(0).expect("scroll portal") else { panic!("missing town end") };
    for (guid, pair, source) in [(field, town, level(world, 0)), (town, field, map.town_level)] {
        let o = map.object(guid).unwrap();
        assert_eq!((map.rooms[o.room].level, o.pair, o.timer_owner), (source, Some(pair), Some(traveler(world).guid)));
    }
    [field, town]
}

fn approach_andariel(world: &mut LiveWorld) -> u32 {
    populate(world, 0, CATACOMBS);
    let q = world.area.quests().unwrap();
    let boss = *q.units.values().find(|u| u.unit_type == unit::MONSTER && u.class == 156
        && q.room_level(u.room) == Some(CATACOMBS)).expect("generated Andariel");
    assert!(q.attached[&boss.unit()].contains(&int::ANDARIEL));
    approach(world, 0, boss.room.unwrap() as usize, [boss.x, boss.y]);
    boss.guid
}

fn return_from_catacombs(world: &mut LiveWorld, hero: Peer, old: Peer) -> ([u32; 2], u32) {
    let boss = approach_andariel(world);
    let owned = scroll(world, hero);
    approach_portal(world, 1, owned[1]);
    assert!(messages(world, old).iter().any(|m| matches!(m, ServerMessage::PortalOwner(p)
        if p.portal_id == owned[1] && p.target_portal_id == owned[0] && p.owner_id == traveler(world).guid)));
    // Supply the killing blow, leaving credit, the delayed portal and gossip to the quest.
    assert!(world.area.kill_scripted(boss, 0));
    let q = world.area.quests().unwrap();
    assert!(q.qget(0, real::ANDARIEL, qs::REWARD_AWAITS));
    assert!(q.qget(0, real::ANDARIEL, qs::JUST_COMPLETED));
    assert!(!q.qget(0, real::ANDARIEL, qs::COMPLETED));
    // Advance the quest clock in 800 ms increments through the death notice.
    let start = world.game.frame / 20;
    for tick in start + 1..=start + 22 {
        world.frame(tick * 20, Default::default()).unwrap();
    }
    assert_eq!(world.area.quests().unwrap().quest(int::ANDARIEL).sp.a1q6.death_counter, 12);
    step(world);
    let map = &world.act_slot(0).world;
    let portal = map.objects.iter().find(|o| o.class == TOWN_PORTAL && o.timer_owner.is_none()
        && map.rooms[o.room].level == CATACOMBS).expect("Andariel's return portal");
    let (field, town) = (portal.guid, portal.pair.unwrap());
    assert_eq!(map.object(town).unwrap().timer_owner, None);
    let sent = messages(world, hero);
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::TownPortalState(p)
        if p.unit_id == field && i32::from(p.area) == TOWN_LEVEL)));
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::PortalOwner(p) if p.portal_id == field)));
    enter(world, hero, field, TOWN_LEVEL);
    assert_eq!(world.save_state(hero).progression, 1);
    assert_eq!(world.act_slot(0).world.own_portals(0), Some((owned[0], Some(owned[1]))));
    (owned, town)
}

fn greet(world: &mut LiveWorld, hero: Peer, class: i32) -> u32 {
    let npc = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class && u.room.is_some())
        .unwrap_or_else(|| panic!("missing town NPC {class}"));
    let (unit_id, room, (x, y)) = (npc.guid, npc.room.unwrap(), npc.pos);
    if class == WARRIV {
        approach(world, 1, room as usize, [x, y]);
    }
    approach(world, 0, room as usize, [x, y]);
    world.flush(hero, false);
    world.apply(hero, &ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id }).encode());
    let greeting = messages(world, hero);
    assert!(greeting.iter().any(|m| matches!(m, ServerMessage::NpcInfo(info) if info.unit_id == unit_id
        && (class != WARRIV || info.entries.iter().any(|e| e.menu == 0 && e.string_id == 0xb7)))));
    world.apply(hero, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(unit_id, 0), Some(1));
    unit_id
}

fn followers(world: &mut LiveWorld, hero: Peer) -> [u32; 2] {
    // Stage the Iron Golem skill at its action frame with an identified sword at the caster.
    let (owner, pos, room) = {
        let u = traveler(world);
        (u.id, u.pos, u.room.unwrap())
    };
    let st = &mut world.area.st;
    let sword = st.loot.as_mut().unwrap().place(&mut st.map, *b"ssd ", pos, room, true, None).unwrap();
    let loot = st.loot.as_ref().unwrap();
    assert_eq!(loot.items.iter().filter(|drop| drop.item.guid == sword).count(), 1);
    assert_eq!(loot.items[loot.find(sword).unwrap()].item.code, u32::from_le_bytes(*b"ssd "));
    st.combat.summon.item_target.insert(owner, sword);
    world.area.with_ctx(|ctx| {
        assert!(ctx.nec_start(owner, SKILL_IRON_GOLEM, 1));
        ctx.nec_do(owner, SKILL_IRON_GOLEM, 1);
    });
    let combat = &world.area.st.combat;
    let golem = combat.summon.pets[&owner][PETTYPE_GOLEM].pets[0];
    assert_ne!(combat.rules.as_ref().unwrap().summon.pet_types[PETTYPE_GOLEM].flags & 1, 0);

    let npc_id = greet(world, hero, KASHYA);
    let (merc, level, dead) = world.area.npc_hireling(0).unwrap();
    assert!(dead);
    let gold = world.area.st.loot.as_ref().unwrap().inventories[0].gold;
    world.apply(hero, &ClientMessage::ResurrectMerc(c2s::ResurrectMerc { npc_id }).encode());
    assert_eq!(world.area.npc_hireling(0), Some((merc, level, false)));
    let sent = messages(world, hero);
    let assigned = sent.iter().position(|m| matches!(m, ServerMessage::AssignMerc(a)
        if a.pet_id == merc && a.owner_id == traveler(world).guid)).unwrap();
    let cleared = sent.iter().position(|m| matches!(m, ServerMessage::MercReviveCost(c)
        if c.name_id == 0xffff && c.cost == 0)).unwrap();
    assert!(assigned < cleared);
    let cost = crate::npc::rolls::revive_cost(level);
    assert!(cost > 0);
    assert!(matches!(&sent[cleared + 1], ServerMessage::NpcTransaction(t)
        if t.result == 5 && t.unit_id == merc && t.gold == (gold - cost) as u32));
    world.apply(hero, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc_id }).encode());
    step(world);
    [golem, merc]
}

fn equip_trang_oul(world: &mut LiveWorld) {
    // Stage the five identified pieces in their body slots. The normal inventory rebuild
    // must supply the state from the installed full-set bonus and keep its stat after travel.
    let loot = world.area.st.loot.as_mut().unwrap();
    let data = loot.data.clone();
    let pieces = data.tables.sets.iter().enumerate().filter(|(_, row)| i16_at(&row.row, 0x2c) == 21);
    for ((index, row), slot) in pieces.zip([1, 3, 5, 10, 8]) {
        let mut item = carried(loot, row.code.to_le_bytes(), mode::EQUIPMENT, PAGE_NONE, (0, 0));
        item.body_loc = slot;
        item.quality = quality::SET;
        item.file_index = index as i32;
        item.flags |= flag::IDENTIFIED;
        loot.inventory(0).items.push(item);
    }
    step(world);
    assert_eq!(traveler(world).stat((DISGUISE << 16) | 98), 1);
    assert!(traveler(world).state(DISGUISE));
}

fn word(info: &s2c::QuestInfo, quest: u8) -> u16 {
    let at = usize::from(quest) * 2;
    u16::from_le_bytes([info.data[at], info.data[at + 1]])
}

fn transition(m: &ServerMessage) -> bool {
    matches!(m, ServerMessage::QuestInfo(info) if info.unit_type == 6) || matches!(m, ServerMessage::Cinematic(_))
}

fn disguise_end(m: &ServerMessage) -> bool {
    matches!(m, ServerMessage::EndState(s) if s.unit_type == 0 && s.unit_id == 1 && u32::from(s.state) == DISGUISE)
}

fn claim_reward(world: &mut LiveWorld, hero: Peer, npc_id: u32) {
    let waypoint = world.act_slot(0).world.waypoint_id(LUT_GHOLEIN).unwrap();
    world.apply(hero, &ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: 0xb7 }).encode());
    let gossip = messages(world, hero);
    let mut updates = gossip.iter().filter(|m| transition(m));
    let Some(ServerMessage::QuestInfo(reward)) = updates.next() else { panic!("missing reward record") };
    assert!(updates.next().is_none());
    assert_ne!(word(reward, real::ANDARIEL) & (1 << qs::COMPLETED), 0);
    assert_eq!(word(reward, real::ANDARIEL) & (1 << qs::REWARD_AWAITS), 0);
    assert_eq!(word(reward, real::ABLE_ACT2) & (1 << qs::COMPLETED), 0);
    assert!(!check_waypoint(&world.waypoints[0], waypoint));
    assert_eq!(level(world, 0), TOWN_LEVEL);
}

fn take_caravan(world: &mut LiveWorld, peers: [Peer; 3], npc_id: u32) -> (usize, [Vec<ServerMessage>; 3]) {
    use ServerMessage::{ActTimer, Cinematic, LoadAct, QuestInfo, RemoveUnit, UnloadComplete};
    let [hero, old, new] = peers;
    let waypoint = world.act_slot(0).world.waypoint_id(LUT_GHOLEIN).unwrap();
    world.flush(old, false);
    world.flush(new, false);

    // Choosing Go East closes the dialogue before requesting the caravan.
    world.apply(hero, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc_id }).encode());
    assert_eq!(world.interaction_target(0), None);
    world.apply(hero, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: 0 }).encode());
    assert!(world.is_cutscene_pending(0));
    assert!((0..100).any(|_| {
        step(world);
        world.client_act(0) == 1 && world.game.clients[0].connection_state == STATE_IN_GAME
    }), "caravan did not arrive");
    assert_eq!(level(world, 0), LUT_GHOLEIN);
    assert!(check_waypoint(&world.waypoints[0], waypoint));
    assert!(world.is_cutscene_pending(0) && world.is_trade_busy(0));
    assert!(!world.is_cutscene_pending(1) && !world.is_cutscene_pending(2));
    let [sent, left, arrived] = peers.map(|p| messages(world, p));
    let load = sent.iter().position(|m| matches!(m, LoadAct(_))).unwrap();
    assert!(matches!(&sent[load - 1..=load + 1], [UnloadComplete(_), LoadAct(a), ActTimer(_)]
        if a.act == 1 && i32::from(a.town_area) == LUT_GHOLEIN));
    assert!(!sent[..=load + 1].iter().any(transition));
    let mut updates = sent[load + 2..].iter().filter(|m| transition(m));
    let Some(QuestInfo(access)) = updates.next() else { panic!("missing first-entry record") };
    let flags = (1 << qs::COMPLETED) | (1 << qs::JUST_COMPLETED);
    assert_eq!(word(access, real::ABLE_ACT2) & flags, flags);
    assert!(matches!(updates.next(), Some(Cinematic(c)) if c.cinematic == 2));
    assert!(updates.next().is_none());
    assert!(!left.iter().chain(&arrived).any(|m| transition(m) || matches!(m, LoadAct(_))));
    let guid = traveler(world).guid;
    assert!(left.iter().any(|m| matches!(m, RemoveUnit(r) if r.unit_type == 0 && r.unit_id == guid)));
    assert!(arrived.iter().any(|m| matches!(m, ServerMessage::CreatePlayer(p) if p.unit_id == guid)));
    (load, [sent, left, arrived])
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn unclosed_warriv_dialogue_keeps_jerhyn_from_approaching_after_the_cinematic() {
    let mut hero = player(1, b"Traveler", 0);
    hero.quest_record[usize::from(real::ANDARIEL)] = (1 << qs::REWARD_AWAITS) | (1 << qs::JUST_COMPLETED);
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Camp", 0), crate::world::generated::COMMITTED_MAP_SEED);
    world.ensure_act(1).unwrap();
    populate(&mut world, 0, TOWN_LEVEL);
    let npc_id = greet(&mut world, peer, WARRIV);
    claim_reward(&mut world, peer, npc_id);

    // A menu request can arrive without a dialogue close. Acknowledging the
    // cinematic releases only the cinematic's busy flag.
    world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: 0 }).encode());
    assert!(world.is_cutscene_pending(0));
    assert!((0..100).any(|_| {
        step(&mut world);
        world.client_act(0) == 1 && world.game.clients[0].connection_state == STATE_IN_GAME
    }));
    world.apply(peer, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());
    // The other player keeps Warriv loaded. A late close from Lut Gholein cannot
    // end the Act I conversation or release the traveler's busy state.
    assert!(world.area.npc_view(npc_id).unwrap().has_ai);
    world.apply(peer, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: UNIT_MONSTER, unit_id: npc_id }).encode());
    assert!(!world.is_cutscene_pending(0) && world.is_trade_busy(0));
    assert_eq!(world.interaction_target(0), Some((unit::MONSTER, npc_id)));
    let quests = world.area.quests().unwrap();
    assert_eq!(quests.npc_session_state(npc_id, 0), Some(1));
    let jerhyn = quests.quest(int::ARCANE).sp.a2q4.jerhyn_monster_guid.expect("Jerhyn at the caravan");
    assert!((0..100).any(|_| {
        step(&mut world);
        let sent = messages(&mut world, peer);
        assert!(!sent.iter().any(|m| matches!(m, ServerMessage::NpcMove(p) if p.unit_id == jerhyn)));
        sent.iter().any(|m| matches!(m, ServerMessage::NpcWantsInteract(p) if p.unit_id == jerhyn))
    }));
    let npc = world.area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == jerhyn).unwrap();
    assert_eq!(world.area.npc_ai_args(npc.id), Some((-1, 0, 0)));
}

fn travel(world: &mut LiveWorld, peers: [Peer; 3], pets: [u32; 2]) {
    use ServerMessage::{AssignNpc, RemoveUnit};
    let hero = peers[0];
    let npc_id = greet(world, hero, WARRIV);
    claim_reward(world, hero, npc_id);
    assert!(traveler(world).state(DISGUISE));
    for pet in pets {
        let class = world.area.npc_view(pet).unwrap().class;
        assert_eq!(world.area.revealed_monster_of_class(1, class), Some(pet));
        assert_eq!(world.area.revealed_monster_of_class(2, class), None);
    }
    let (load, [sent, left, arrived]) = take_caravan(world, peers, npc_id);
    assert_eq!(sent.iter().filter(|m| disguise_end(m)).count(), 1);
    assert!(!traveler(world).state(DISGUISE));
    for pet in pets {
        let reveal = |m: &&ServerMessage| matches!(m, AssignNpc(n) if n.unit_id == pet);
        let gone = |m: &&ServerMessage| matches!(m, RemoveUnit(r) if r.unit_type == 1 && r.unit_id == pet);
        assert_eq!(left.iter().filter(gone).count(), 1, "old observer lost pet {pet}");
        assert_eq!(left.iter().filter(reveal).count(), 0);
        assert_eq!(sent[load + 2..].iter().filter(reveal).count(), 1, "owner regained pet {pet}");
        assert_eq!(arrived.iter().filter(reveal).count(), 1, "new observer saw pet {pet}");
        assert_eq!(arrived.iter().filter(gone).count(), 0);
    }
    world.apply(hero, &ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode());
    assert!(!world.is_cutscene_pending(0) && !world.is_trade_busy(0));
    let saved = world.save_state(hero).pets.unwrap();
    assert!(saved.golem.is_some());
    assert!(saved.merc.is_some_and(|(header, _)| !header.dead && header.seed == 0x1234));
}

fn removed(sent: &[ServerMessage], id: u32) -> usize {
    sent.iter().filter(|m| matches!(m, ServerMessage::RemoveUnit(r) if r.unit_type == UNIT_OBJECT && r.unit_id == id)).count()
}

fn replace_portal(world: &mut LiveWorld, peers: [Peer; 3], [field, town]: [u32; 2], quest_town: u32) {
    let [hero, old, new] = peers;
    // Leave the camp witness beside the old town end. Skip the desert trek for
    // both Act II players, then use the scroll and both portals by command.
    approach_portal(world, 1, town);
    for seat in [0, 2] {
        world.host_init_level(seat, DRY_HILLS, 0).unwrap();
    }
    step(world);
    assert_eq!([0, 1, 2].map(|i| level(world, i)), [DRY_HILLS, TOWN_LEVEL, DRY_HILLS]);
    let camp = &world.act_slot(0).world;
    assert_eq!(camp.own_portals(0), Some((field, Some(town))));
    let room = camp.global_room(camp.object(town).unwrap().room) as u32;
    assert!(world.game.clients[1].adjacent_rooms.contains(&room));
    world.flush(old, false);
    world.flush(new, false);

    let [out, back] = scroll(world, hero);
    step(world);
    let camp = &world.act_slot(0).world;
    assert_eq!(camp.own_portals(0), None);
    assert!(camp.object(field).is_none() && camp.object(town).is_none());
    let quest = camp.objects.iter().chain(&camp.inactive_portals).find(|o| o.guid == quest_town).unwrap();
    assert_eq!(quest.timer_owner, None);
    let left = messages(world, old);
    let arrived = messages(world, new);
    assert_eq!(removed(&left, town), 1);
    assert_eq!(removed(&left, quest_town), 0);
    assert_eq!(removed(&arrived, field) + removed(&arrived, town), 0);
    assert!(!left.iter().any(|m| matches!(m, ServerMessage::WorldObject(o) if o.unit_id == out || o.unit_id == back)));
    assert!(arrived.iter().any(|m| matches!(m, ServerMessage::PortalOwner(p)
        if p.owner_id == traveler(world).guid && p.portal_id == out && p.target_portal_id == back)));
    assert!(arrived.iter().any(|m| matches!(m, ServerMessage::TownPortalState(p)
        if p.unit_id == out && i32::from(p.area) == LUT_GHOLEIN && p.flags == 0)));

    enter(world, hero, out, LUT_GHOLEIN);
    enter(world, hero, back, DRY_HILLS);
    let map = &world.act_slot(1).world;
    assert!(map.object(out).is_none() && map.object(back).is_none());
    assert_eq!(removed(&messages(world, new), out), 1);
    let sent = messages(world, hero);
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::TownPortalState(p)
        if p.unit_id == back && i32::from(p.area) == DRY_HILLS && p.flags == 3)));
    assert!(!sent.iter().any(|m| disguise_end(m) || matches!(m, ServerMessage::Cinematic(_))));
    assert_eq!(traveler(world).stat((DISGUISE << 16) | 98), 1);
    assert!(!traveler(world).state(DISGUISE));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn andariel_to_warriv_moves_revived_followers_and_replaces_only_the_owned_portal() {
    // Start with a high-level Necromancer, an unclaimed Act I quest and a dead saved Rogue.
    // The second witness already lives in Lut Gholein, so the destination act is resident.
    let mut necro = player(1, b"Guide", 50_000);
    necro.client.class = 2;
    necro.client.level = 99;
    necro.strength = 250;
    necro.dexterity = 250;
    let vitals = necro.client.unit.as_mut().unwrap();
    // Combat derives the level from experience when it awards the kill.
    vitals.experience = 3_520_485_254;
    vitals.max_life = 2000 << 8;
    vitals.hitpoints = vitals.max_life;
    necro.skills.push((SKILL_IRON_GOLEM, 1));
    necro.hireling = Some(SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: true });
    let (mut world, [hero, old]) = admit_pair(necro, player(2, b"Camp", 0), 0);
    let new = Peer { identity: PeerIdentity(3), connection: ConnectionId(3) };
    let mut resident = player(3, b"Desert", 0);
    resident.act = 1;
    world.admit(new, resident.client.clone(), &resident, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    step(&mut world);

    let peers = [hero, old, new];
    let (owned, quest_town) = return_from_catacombs(&mut world, hero, old);
    populate(&mut world, 0, TOWN_LEVEL);
    assert_eq!(world.area.picker(&world.game, 0).unwrap().1.level, 99);
    let pets = followers(&mut world, hero);
    equip_trang_oul(&mut world);
    travel(&mut world, peers, pets);
    replace_portal(&mut world, peers, owned, quest_town);
}
