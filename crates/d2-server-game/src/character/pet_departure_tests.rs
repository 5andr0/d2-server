//! A witness sees the pet list change at departure, before the next room update.

use d2_gs::d2gs_messages::ServerMessage;
use d2_save::save_header::{SaveHeader, SavedHireling};

use super::super::super::quest_admission_tests::{load, save};
use super::{ASHEARA, IRON_WOLF, Peer, admit_pair, claim, greet, kurast, messages, player, step};
use crate::{
    egress::frame::STATE_IN_GAME,
    item::item_save_replenish_tests::installed,
    monster::live::{combat::{merc_load::{PETTYPE_GOLEM, SKILL_IRON_GOLEM}, summon::uflag}, stat},
    multi_peer::{ConnectionId, LiveDeparture},
    npc::rolls::hire_names,
    world::generated::COMMITTED_MAP_SEED,
};

fn check_removals(sent: &[ServerMessage], expected: &[u32]) {
    let mut removed = Vec::new();
    for msg in sent {
        match msg {
            ServerMessage::PetUpdate(p) if p.add == 0 => {
                assert_eq!((p.pet_type, p.monstats, p.owner_id), (0, 0, 0));
                removed.push(p.pet_id);
            }
            ServerMessage::MercReviveCost(_) => panic!("departure offered revival"),
            _ => {}
        }
    }
    assert_eq!(removed, expected);
}

fn room_deletes(sent: &[ServerMessage], guid: u32) -> usize {
    sent.iter().filter(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 1 && u.unit_id == guid)).count()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn ashearas_iron_wolf_leaves_once_and_rejoins_with_a_fresh_guid() {
    let (mut world, [hero, witness], npc) = kurast();
    let (name, seed) = greet(&mut world, hero, npc)[0];
    claim(&mut world, hero, npc);
    let (old, _, dead) = world.area.npc_hireling(0).unwrap();
    assert!(!dead);
    let room = world.area.npc_view(old).unwrap().room.unwrap();
    let owner = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let unit = world.area.with_ctx(|ctx| ctx.find_monster(old)).unwrap();
    let mode = world.area.st.units[unit as usize].mode;
    let first = hire_names(&world.npc.tables.as_ref().unwrap().hirelings, true, ASHEARA).unwrap().0;
    let expected = SavedHireling {
        seed,
        name_index: name - first,
        hireling_id: world.area.st.combat.merc.pet_data[&(owner, old)].kind as u16,
        experience: world.area.st.units[unit as usize].stat(stat::EXPERIENCE) as u32,
        dead: false,
    };
    assert!(messages(&mut world, witness).iter().any(|m| matches!(m, ServerMessage::AssignMerc(a) if a.pet_id == old)));

    world.depart(hero, LiveDeparture::Left);
    let sent = messages(&mut world, witness);
    check_removals(&sent, &[old]);
    let left = sent.iter().position(|m| matches!(m, ServerMessage::PlayerLeft(p) if p.unit_id == 1)).unwrap();
    assert!(sent[left + 1..].iter().any(|m| matches!(m, ServerMessage::PetUpdate(p) if p.pet_id == old)));
    assert_eq!(room_deletes(&sent, old), 0);
    let st = &world.area.st;
    assert!(st.loot.as_ref().unwrap().deleted.contains(&(Some(room), 1, old)));
    assert!(!st.combat.summon.pets.contains_key(&owner));
    assert!(!st.combat.merc.pet_data.contains_key(&(owner, old)));
    assert!(!st.combat.summon.merc_dying.contains(&unit));
    assert!(st.combat.summon.freed.contains(&unit));
    assert_eq!(st.units[unit as usize].mode, mode);
    assert!(world.area.npc_view(old).is_none());

    // Serialize the departure snapshot and load it before the witness gets a room update.
    let (_, tables) = installed();
    let (mut admission, _) = load(&tables, "Hero", &save(&tables, "Hero", b"JM\0\0"), 1);
    admission.set_live_save(world.save_state(hero));
    let bytes = admission.network_save().unwrap().unwrap();
    assert_eq!(SaveHeader::parse(&bytes).unwrap().hireling, Some(expected));
    let (_, restored) = load(&tables, "Hero", &bytes, 3);
    let back = Peer { identity: hero.identity, connection: ConnectionId(3) };
    world.admit(back, restored.client.clone(), &restored, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[2].connection_state = STATE_IN_GAME;
    let (new, _, dead) = world.area.npc_hireling(2).unwrap();
    assert!(!dead);
    assert_ne!(new, old);
    assert_eq!(world.area.npc_view(new).unwrap().class, IRON_WOLF);
    step(&mut world);
    let sent = messages(&mut world, witness);
    check_removals(&sent, &[]);
    assert_eq!(room_deletes(&sent, old), 1);
    assert!(!sent.iter().any(|m| matches!(m, ServerMessage::AssignMerc(a) if a.pet_id == old)));
    assert!(sent.iter().any(|m| matches!(m, ServerMessage::AssignMerc(a)
        if a.pet_id == new && a.owner_id == 3 && a.name_seed == seed && a.name_string == u32::from(name))));
    assert!(!messages(&mut world, back).iter().any(|m| matches!(m, ServerMessage::MercReviveCost(_))));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn departure_saves_the_iron_golem_then_kills_it_and_frees_the_unplaced_dead_rogue() {
    let mut necro = player(1, b"Guide", 0);
    necro.client.class = 2;
    necro.client.level = 99;
    necro.skills.push((SKILL_IRON_GOLEM, 1));
    necro.hireling = Some(SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: true });
    let (mut world, [hero, witness]) = admit_pair(necro, player(2, b"Camp", 0), COMMITTED_MAP_SEED);
    let (rogue, _, dead) = world.area.npc_hireling(0).unwrap();
    assert!(dead && world.area.npc_view(rogue).unwrap().room.is_none());
    let st = &mut world.area.st;
    let player = st.units.iter().find(|u| u.client == Some(0)).unwrap();
    let owner = player.id;
    let sword = st.loot.as_mut().unwrap().place(&mut st.map, *b"ssd ", player.pos, player.room.unwrap(), true, None).unwrap();
    st.combat.summon.item_target.insert(owner, sword);
    world.area.with_ctx(|ctx| {
        assert!(ctx.nec_start(owner, SKILL_IRON_GOLEM, 1));
        ctx.nec_do(owner, SKILL_IRON_GOLEM, 1);
    });
    let golem = world.area.st.combat.summon.pets[&owner][PETTYPE_GOLEM].pets[0];
    let unit = world.area.with_ctx(|ctx| ctx.find_monster(golem)).unwrap();
    let before = world.save_state(hero).pets.unwrap();
    assert!(before.golem.is_some() && before.merc.as_ref().unwrap().0.dead);
    world.depart(hero, LiveDeparture::Dropped);
    let saved = world.save_state(hero).pets.unwrap();
    assert_eq!(saved.golem, before.golem);
    assert_eq!(saved.merc, before.merc);
    assert!(world.area.st.units[unit as usize].dead());
    assert!(world.area.st.combat.summon.has_flag(unit, uflag::NOXP));
    assert!(!world.area.st.combat.summon.pets.contains_key(&owner));
    assert!(world.area.npc_view(rogue).is_none());
    assert!(!world.area.st.loot.as_ref().unwrap().deleted.iter().any(|&(_, kind, id)| kind == 1 && id == rogue));
    check_removals(&messages(&mut world, witness), &[golem, rogue]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn pet_cleanup_notifies_the_owner_and_a_distant_witness_without_offering_revival() {
    let mut druid = player(1, b"Corvus", 0);
    druid.client.class = 5;
    druid.client.level = 90;
    druid.strength = 200;
    druid.dexterity = 200;
    let rogue = SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: false };
    druid.hireling = Some(rogue);
    let mut distant = player(2, b"Desert", 0);
    distant.act = 1;
    distant.hireling = Some(SavedHireling { seed: 0x5678, ..rogue });
    let (mut world, [hero, witness]) = admit_pair(druid, distant, COMMITTED_MAP_SEED);
    let kept = world.area.npc_hireling(1).unwrap();
    let merc = world.area.npc_hireling(0).unwrap().0;
    let owner = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let axe = world.area.equip_cranebeak();
    let [first, second] = world.area.cast_cranebeak_ravens(owner, axe);
    world.area.npc_flush(&mut world.game);
    for peer in [hero, witness] {
        world.flush(peer, false);
    }

    // Inspect the owner's queue before the rest of departure discards the client.
    world.area.free_departing_pets(&mut world.game, 0);
    for peer in [hero, witness] {
        check_removals(&messages(&mut world, peer), &[merc, first, second]);
    }
    assert_eq!(world.area.npc_hireling(1), Some(kept));
}
