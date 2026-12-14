//! A single Soulstone placement, from first population through the next room reveal.

use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, skill_casts::CastPacket};

use super::super::{itemtail_tests::messages, quest_admission_tests::{admit, load_at, save}, relocate, room_change};
use super::{LiveWorld, Peer, STATE_IN_GAME, step, walk_pos};
use crate::{
    data_source::DataRoot,
    item::{generate::mode, ground::Loot, item_save_replenish_tests::{installed, make_item}, pickup::PAGE_INVENTORY},
    object_timers::slot,
    preset_resources::act45::RIVER_OF_FLAME,
    quest::{code, int},
    world::generated::COMMITTED_MAP_SEED,
};

const ACT: u8 = 3;
const FORGE: i32 = 0x178;

fn traveler() -> (LiveWorld, Peer) {
    let (data, tables) = installed();
    let mut loot = Loot::new(data.clone(), 1);
    loot.inventory(0).items.push(make_item(&data.tables, 500, b"mss ", mode::CONTAINER, PAGE_INVENTORY, 0));
    let bytes = save(&tables, "Smith", &loot.carried_item_list(0));
    let (_, mut player) = load_at(&tables, "Smith", &bytes, 1, 0);
    player.act = ACT;
    let root = std::env::var_os("D2_SERVER_TEST_DATA").unwrap();
    let mut world = LiveWorld::create(&DataRoot::legacy(&root), &player, COMMITTED_MAP_SEED).unwrap();
    let peer = admit(&mut world, &player);
    world.game.clients[0].connection_state = STATE_IN_GAME;
    step(&mut world);
    world.flush(peer, false);
    (world, peer)
}

fn visit(world: &mut LiveWorld, room: usize, at: [i32; 2]) {
    world.with_frame_state(|state, area, game| {
        relocate(state, area, game, 0, room, at)?;
        room_change(state, area, game, 0)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
}

fn packets(world: &mut LiveWorld, peer: Peer, guid: u32) -> Vec<ServerMessage> {
    messages(world, peer).into_iter().filter(|message| match message {
        ServerMessage::WorldObject(o) => o.unit_id == guid,
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) => *unit_id == guid,
        _ => false,
    }).collect()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn hellforge_first_click_places_the_stone_and_opens_without_a_second_state_update() {
    let (mut world, peer) = traveler();
    let town = world.game.clients[0].room.unwrap() as usize;
    let (tx, ty) = walk_pos(&world, 0);
    // Stage at the end of the River waypoint route. Only allocate the landing room so the
    // player holds the forge neighborhood before the first population pass.
    let landing = [7666, 6016];
    let act = &mut world.acts[usize::from(ACT)].as_mut().unwrap().world;
    let entry = act.room_at(landing).expect("River of Flame approach");
    assert_eq!(act.rooms[entry].level, RIVER_OF_FLAME);
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), ACT, |map| act.init_room_ex(map, entry)).unwrap();
    let entry = act.global_room(entry);
    visit(&mut world, entry, landing);
    let act = &world.act_slot(ACT).world;
    assert!(!act.objects.iter().any(|o| o.class == FORGE));
    step(&mut world);
    let act = &world.act_slot(ACT).world;
    let forge = act.objects.iter().find(|o| o.class == FORGE).expect("generated Hellforge");
    let local = forge.room;
    let room = act.global_room(local);
    let [x, y] = forge.position;
    assert_eq!((act.rooms[local].level, act.clients[local]), (RIVER_OF_FLAME, 1));
    assert_eq!((forge.shape.init, forge.shape.operate, forge.mode), (48, 49, 0));
    let guid = forge.guid;
    let duration = forge.shape.frame_cnt[1] >> 8;
    let assign = |mode| ServerMessage::WorldObject(s2c::WorldObject {
        unit_type: 2, unit_id: guid, object: FORGE as u16, x: x as u16, y: y as u16,
        object_param: mode, interact_type: 0,
    });
    let state = |anim_mode| ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: 2, unit_id: guid, message: 3, targetable: true, anim_mode,
    });
    assert_eq!(packets(&mut world, peer, guid), [assign(0), state(0)]);
    let quest = world.area.quests().unwrap().quest(int::FORGE);
    assert_eq!((quest.prev, quest.sp.a4q3.forge_stage), (2, 0));

    // Approach the placed object's footprint. A deferred interaction would leave the stone
    // in the inventory until a later frame, so check both stores before advancing the clock.
    visit(&mut world, room, [x, y]);
    assert!(packets(&mut world, peer, guid).is_empty());
    let has_stone = |world: &LiveWorld| world.area.st.loot.as_ref().unwrap().inventories[0]
        .items.iter().any(|item| item.code == code(b"mss "));
    assert!(has_stone(&world));
    assert!(world.area.quests().unwrap().has_item(0, code(b"mss ")));
    let clicked = world.game.frame;
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid }).encode());
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    assert!(!has_stone(&world));
    let quests = world.area.quests().unwrap();
    assert!(!quests.has_item(0, code(b"mss ")));
    let quest = quests.quest(int::FORGE);
    assert_eq!((quest.prev, quest.sp.a4q3.forge_stage), (3, 2));
    let act = &world.act_slot(ACT).world;
    assert_eq!(act.object(guid).unwrap().mode, 1);
    let timers = |world: &LiveWorld| world.act_slot(ACT).world.object_events.iter()
        .filter(|e| e.guid == guid).map(|e| (e.kind, e.at)).collect::<Vec<_>>();
    assert_eq!(timers(&world), [(slot::OPEN, clicked + duration)]);
    assert!(packets(&mut world, peer, guid).is_empty());

    // Event 1 writes the opened mode directly. Only the click requested a state packet.
    for elapsed in 1..=duration + 1 {
        step(&mut world);
        let expected = if elapsed == 1 { vec![state(1)] } else { Vec::new() };
        assert_eq!(packets(&mut world, peer, guid), expected, "frame +{elapsed}");
        let mode = if elapsed < duration { 1 } else { 2 };
        assert_eq!(world.act_slot(ACT).world.object(guid).unwrap().mode, mode, "frame +{elapsed}");
    }
    assert!(timers(&world).is_empty());
    visit(&mut world, town, [tx as i32, ty as i32]);
    assert_eq!(world.act_slot(ACT).world.clients[local], 0);
    assert!(packets(&mut world, peer, guid).is_empty());
    visit(&mut world, room, [x, y]);
    step(&mut world);
    assert_eq!(packets(&mut world, peer, guid), [assign(2)]);
}
