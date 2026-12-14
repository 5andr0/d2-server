//! Follow the fifth stone from object operation through the host's deferred portal attempt.

use super::{
    act45_live::open_missile_portal,
    generated::{MOOR_LEVEL, World, WorldSource},
    object_effects::dispatch_quest_operate,
    object_effects_tests::build_world_area_game,
    object_ops::operate,
    portal::{Hostility, PortalOperate, RED_PORTAL, TOWN_PORTAL},
    tests::installed,
};
use crate::{
    egress::frame::Game,
    monster::live::{Area, combat::{MissileEvent, Retire, missile_extra::MissilePortal}},
    object_timers::slot,
    path::{CollisionMap, RoomGrid},
    quest::{ObjectOperate, QuestItem, Quests, Request, Seeds, Spawn, Target, a1q4::{DECIPHERED, activate_cairn_stone}, int, unit},
    seed::Seed,
};

const STONY_FIELD: i32 = 4;
const TRISTRAM: i32 = 38;

#[test]
fn rejected_fifth_stone_launch_consumes_the_sequence_without_a_retry_or_hold() {
    #[derive(Default)]
    struct Reject {
        removed: Vec<(usize, u32)>,
        attempts: Vec<(i32, i32)>,
    }
    impl Seeds for Reject {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn remove_quest_item_now(&mut self, client: usize, code: u32) {
            self.removed.push((client, code));
        }

        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            if let Spawn::Missile { class: 288, x, y, .. } = spawn {
                assert_eq!(self.removed, [(0, DECIPHERED)]);
                self.attempts.push((*x, *y));
            }
            None
        }
    }

    let mut q = Quests::new(7, true, 0);
    let player = q.add_player(0, 1, 4, u16::MAX, [0; 48]);
    q.players[player].items.push(QuestItem { guid: 700, code: DECIPHERED, quest: int::CAIN + 1 });
    let cain = q.find(int::CAIN).unwrap();
    let order = [0x11i16, 0x12, 0x13, 0x14, 0x15];
    q.list[cain].sp.a1q4.stone_order_rolled = true;
    q.list[cain].sp.a1q4.stones = order;
    let mut reject = Reject::default();
    for class in order {
        let object = Target {
            class: i32::from(class), guid: class as u32, unit_type: unit::OBJECT, x: 100, y: 200, room: Some(0), mode: 0,
        };
        q.units.insert(object.unit(), object);
        activate_cairn_stone(&mut q, &ObjectOperate { player, object, ..Default::default() }, &mut reject);
    }
    assert_eq!(reject.attempts, [(106, 197)]);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::RemoveItem { .. })));
    assert!(q.list[cain].sp.a1q4.stone_sequence_complete);
    assert!(!q.has_item(player, DECIPHERED));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(Spawn::Missile { .. }) | Request::RoomPortalFlag { .. })));
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn fifth_stone_opens_tristram_at_stone_15_and_releases_only_the_source() {
    run_stones(StoneRun::Open);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn fifth_stone_recovers_a_missing_guid_and_releases_the_room_on_portal_failure() {
    run_stones(StoneRun::Fail);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn idle_stony_field_frees_the_live_controller_only_when_the_room_retires() {
    run_stones(StoneRun::Leave { held: false });
    run_stones(StoneRun::Leave { held: true });
}

enum StoneRun {
    Open,
    Fail,
    Leave { held: bool },
}

fn run_stones(run: StoneRun) {
    let fail_portal = matches!(run, StoneRun::Fail);
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    // Click the anchor first so the final click and the player's cell differ from the launch.
    let order = [0x15i16, 0x13, 0x11, 0x14, 0x12];
    let stones = order.map(|class| {
        world.objects.iter().find(|o| o.class == i32::from(class) && world.rooms[o.room].level == STONY_FIELD)
            .map(|o| (o.guid, o.position, o.room)).expect("Stony Field stone")
    });
    let [x, y] = stones[0].1;
    let at = (x + 6, y - 3);
    let room = area.st.map.find_better_nearby_room(Some(stones[4].2), at.0, at.1).unwrap();
    if matches!(run, StoneRun::Leave { .. }) {
        let old = world.activation.rooms.iter().position(|r| r.refs[0] != 0);
        world.swap_active(area.map_mut(), old, Some(room)).unwrap();
        world.clients.fill(0);
        world.clients[room] = 1;
    }
    let mut holds = world.portal_hold.clone();
    assert!(!holds[room]);
    area.st.loot = None;
    let q = area.quests_mut().unwrap();
    let cain = q.find(int::CAIN).unwrap();
    q.list[cain].sp.a1q4.stone_order_rolled = true;
    q.list[cain].sp.a1q4.stones = order;
    q.players[0].items.push(QuestItem { guid: 700, code: DECIPHERED, quest: int::CAIN + 1 });
    for (i, (guid, [sx, sy], stone_room)) in stones.into_iter().enumerate() {
        if fail_portal && i == 4 {
            area.quests_mut().unwrap().list[cain].sp.a1q4.stone_guids[0] = u32::MAX;
        }
        world.change_object_mode(guid, 0);
        game.clients[0].room = Some(stone_room as u32);
        game.clients[0].unit.as_mut().unwrap().position = (sx as u32, sy as u32);
        dispatch_quest_operate(&mut world, &mut area, &mut game, guid, 0, operate::CAIRN_STONE).unwrap();
        assert_eq!(world.object(guid).unwrap().mode, 1);
        if i < 4 {
            assert!(area.st.combat.extra.portal_rooms.is_empty());
            assert_eq!(world.portal_hold, holds);
            assert!(!area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { missile: 288, .. })));
        }
    }
    let q = area.quests().unwrap();
    assert!(q.list[cain].sp.a1q4.stone_sequence_complete);
    assert!(!q.has_item(0, DECIPHERED));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(Spawn::Missile { .. }))));
    let launches: Vec<_> = area.st.combat.events.iter().filter_map(|e| match e {
        MissileEvent::Launch { missile: 288, guid, owner, aim, .. } => Some((*guid, *owner, *aim)),
        _ => None,
    }).collect();
    assert_eq!(launches.len(), 1);
    let (guid, owner, aim) = launches[0];
    assert_eq!((owner, aim), (0, at));
    let target = q.unit(unit::MISSILE, guid).unwrap();
    assert_eq!((target.class, target.x, target.y, target.room), (288, at.0, at.1, Some(room as u32)));
    holds[room] = true;
    assert_eq!(world.portal_hold, holds);
    assert!(area.st.combat.extra.portal_rooms.contains(&room));
    assert!(area.st.combat.extra.portals.is_empty());

    // A non-colliding controller survives a blocked cell. The portal skips the free-cell search.
    let row = area.st.combat.rules.as_ref().unwrap().missiles[288];
    assert_eq!((row.srv_do_func, row.collide_type), (17, 0));
    area.map_mut().add_width(Some(room), at.0, at.1, 1, 5);
    let trigger = row.param[4] + row.param[0];
    for cur in (1..=row.range + row.lev_range).rev() {
        area.game_loop(&mut game).unwrap();
        if cur > trigger {
            assert!(area.st.combat.extra.portals.is_empty());
            assert!(area.st.combat.extra.portal_rooms.contains(&room));
            assert!(world.portal_hold[room]);
            continue;
        }
        if cur == trigger {
            assert_eq!(area.st.combat.extra.portals.len(), 1);
            let pending = area.st.combat.extra.portals.pop().unwrap();
            assert_eq!((pending.room, pending.at, pending.level), (room, at, TRISTRAM));
            assert!(!area.st.combat.extra.portal_rooms.contains(&room));
            assert!(world.portal_hold[room]);
            let width = area.st.map.rooms[room].width;
            if fail_portal {
                // Invalidate the source between queuing and placement.
                area.map_mut().rooms[room].width = 0;
            }
            let result = open_missile_portal(&mut world, &mut area, &mut game, pending);
            area.map_mut().rooms[room].width = width;
            holds[room] = false;
            if fail_portal {
                assert!(result.is_none());
            } else {
                let (field, far) = result.expect("linked Tristram portal");
                let portal = world.object(field).unwrap();
                assert_eq!((portal.class, portal.room, portal.position), (RED_PORTAL, room, [at.0, at.1]));
                assert_eq!((portal.shrine, portal.pair), (TRISTRAM as u8, Some(far)));
                let pair = world.object(far).unwrap();
                assert_eq!((world.rooms[pair.room].level, pair.pair), (TRISTRAM, Some(field)));
                holds[pair.room] = true;
                if let StoneRun::Leave { held } = run {
                    assert_eq!(cur - 1, 139);
                    assert!(!world.portal_hold[room]);
                    return leave_field(&mut world, &mut area, &mut game, guid, field, far, held);
                }
            }
        }
        assert_eq!(world.portal_hold, holds);
        assert!(area.st.combat.extra.portals.is_empty());
    }
    assert!(!world.portal_hold[room]);
    assert!(area.st.combat.events.iter().any(|e| matches!(e,
        MissileEvent::Retire { guid: id, cell, .. } if *id == guid && *cell == at
    )));
}

fn leave_field(world: &mut World<'_>, area: &mut Area, game: &mut Game, guid: u32, field: u32, far: u32, held: bool) {
    let room = world.object(field).unwrap().room;
    let pair = world.object(far).unwrap();
    let (dest, [x, y]) = (pair.room, pair.position);
    world.swap_active(area.map_mut(), Some(room), Some(dest)).unwrap();
    world.clients[room] = 0;
    world.clients[dest] = 1;
    game.clients[0].room = Some(dest as u32);
    game.clients[0].unit.as_mut().unwrap().position = (x as u32, y as u32);
    // The control models another portal holding the same source after the stones release it.
    if held {
        world.portal_hold[room] = true;
    }
    let expiry = game.frame + 139;
    let eleventh = game.frame / 12 * 12 + 11 * 12;
    while game.frame < eleventh {
        area.game_loop(game).unwrap();
        assert!(area.st.combat.missile_target_xy(guid).is_some());
        world.cleanup_idle_rooms(area, game.frame).unwrap();
        if game.frame < eleventh || held {
            assert!(world.activation.is_allocated(room));
            assert!(area.st.combat.missile_target_xy(guid).is_some());
            assert!(area.quests().unwrap().unit(unit::MISSILE, guid).is_some());
        }
    }
    assert!(world.object(far).is_some());
    if !held {
        assert!(!world.activation.is_allocated(room));
        assert!(area.st.combat.missile_target_xy(guid).is_none());
        assert!(area.quests().unwrap().unit(unit::MISSILE, guid).is_none());
        world.init_room_ex(area.map_mut(), room).unwrap();
        world.init_new_rooms(area.map_mut()).unwrap();
        assert_eq!(world.object(field).unwrap().pair, Some(far));
        assert!(area.st.combat.missile_target_xy(guid).is_none());
    }
    while game.frame <= expiry {
        area.game_loop(game).unwrap();
    }
    assert!(area.st.combat.missile_target_xy(guid).is_none());
    assert!(area.st.combat.extra.portals.is_empty());
    let ends: Vec<_> = area.st.combat.events.iter().filter_map(|event| match event {
        MissileEvent::Retire { frame, guid: id, why, .. } if *id == guid => Some((*frame, *why)),
        _ => None,
    }).collect();
    assert_eq!(ends, [if held { (expiry, Retire::Expired) } else { (eleventh, Retire::RoomRetired) }]);
}

fn cast_in_blood_moor(world: &mut World<'_>, map: &mut CollisionMap, player: u32) -> (u32, u32) {
    let (moor, point) = world.rooms.iter().enumerate().filter(|(_, r)| r.level == MOOR_LEVEL).find_map(|(room, r)| {
        let [x, y] = r.origin.map(|v| v * 5);
        (y + 3..y + r.size[1] * 5 - 3)
            .flat_map(|cy| (x + 3..x + r.size[0] * 5 - 3).map(move |cx| [cx, cy]))
            .find(|&[cx, cy]| map.check_vector(Some(room), cx, cy, 4, 4, 0xffff) == 0)
            .map(|point| (room, point))
    }).unwrap();
    world.town_portal_scroll(map, 0, player, moor, point).unwrap().portals.unwrap()
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn removing_a_detached_town_portal_prevents_its_return_on_room_activation() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut map) = super::object_ops_tests::populated_world(&source, stage);
    let (field, town) = cast_in_blood_moor(&mut world, &mut map, 1);
    let room = world.object(field).unwrap().room;
    // The room flag is shared. A second portal releasing it can expose a scroll to retirement.
    world.portal_hold[room] = false;
    world.set_object_event(field, slot::OPEN, 200);
    world.set_object_event(field, slot::RED_PORTAL, 220);
    let saved = world.save_or_free_objects(&mut map, room, 132).unwrap();
    world.remove_room_from_act(&mut map, room, 132);
    assert!(saved.contains(&(field, true)));
    assert_eq!(world.own_portals(0), Some((field, Some(town))));
    assert!(world.object_events.iter().any(|e| e.guid == field && e.kind == slot::RED_PORTAL && e.at == 220));
    assert!(!world.object_events.iter().any(|e| e.guid == field && e.kind == slot::OPEN));
    let removed = world.destroy_portal_pair(&mut map, 0);
    assert_eq!(removed.iter().map(|p| p.guid).collect::<Vec<_>>(), [field, town]);
    assert!(!world.object_events.iter().any(|e| e.guid == field));
    assert!(!world.drlg_deletes.iter().any(|entry| entry.2 == field));
    world.init_room_ex(&mut map, room).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    assert!(world.object(field).is_none() && world.object(town).is_none());
    assert!(world.own_portals(0).is_none());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tristram_return_reactivates_the_idle_stony_field_portal_by_guid() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let player = game.clients[0].guid;
    // A normal scroll still protects its field room when all players leave the level.
    let (blue, town) = cast_in_blood_moor(&mut world, area.map_mut(), player);
    let blue_room = world.object(blue).unwrap().room;
    assert_eq!(world.object(blue).unwrap().class, TOWN_PORTAL);

    let anchor = world.objects.iter().find(|o| o.class == 0x15 && world.rooms[o.room].level == STONY_FIELD).unwrap();
    let at = (anchor.position[0] + 6, anchor.position[1] - 3);
    let room = area.map_mut().find_better_nearby_room(Some(anchor.room), at.0, at.1).unwrap();
    let old = world.activation.rooms.iter().position(|r| r.refs[0] != 0);
    world.swap_active(area.map_mut(), old, Some(room)).unwrap();
    world.clients.fill(0);
    world.clients[room] = 1;

    let missile = MissilePortal { owner: 0, room, at, level: TRISTRAM, release_room: true };
    let (field, far) = open_missile_portal(&mut world, &mut area, &mut game, missile).unwrap();
    let far_room = world.object(far).unwrap().room;
    let outbound = world.operate_portal(area.map_mut(), None, 0, player, room, field, 5000, Hostility::default(), &|_| None, &[], true, &mut Vec::new()).unwrap();
    assert!(matches!(outbound, PortalOperate::Destination { room: Some(r), .. } if r == far_room));
    world.close_after_entry(area.map_mut(), 0, field);
    let before = world.object(field).unwrap().clone();
    assert!(!world.portal_hold[room]);
    world.swap_active(area.map_mut(), Some(room), Some(far_room)).unwrap();
    world.clients[room] = 0;
    world.clients[far_room] = 1;
    game.clients[0].room = Some(far_room as u32);
    for sample in 1..=11 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert!(!world.activation.is_allocated(room));
    assert!(world.object(field).is_none());
    assert!(world.object(far).is_some_and(|p| p.pair == Some(field)));
    assert!(world.portal_hold[far_room]);
    assert!(world.activation.is_allocated(blue_room) && world.portal_hold[blue_room]);
    assert_eq!(world.object(blue).unwrap().pair, Some(town));
    assert!(world.object_events.iter().all(|e| e.guid != field || e.kind != slot::OPEN));
    let record = world.population.inactive_objects[room].iter().find(|r| r.class == RED_PORTAL && r.guid == field).unwrap();
    assert_eq!((record.position, record.shrine), ([at.0, at.1], TRISTRAM));
    let mode = record.mode;

    let inbound = world.operate_portal(area.map_mut(), None, 0, player, far_room, far, 5000, Hostility::default(), &|_| None, &[], true, &mut Vec::new()).unwrap();
    assert!(matches!(inbound, PortalOperate::Destination { room: Some(r), point, .. } if r == room && point == before.position));
    assert!(world.activation.is_allocated(room));
    assert!(!world.portal_hold[room]);
    let restored = world.object(field).unwrap();
    assert_eq!((restored.class, restored.mode, restored.shrine), (RED_PORTAL, mode as u8, TRISTRAM as u8));
    assert_eq!((restored.pair, restored.portal_flags), (Some(far), before.portal_flags));
    assert_ne!(restored.room_link, before.room_link);
    assert!(world.population.inactive_objects[room].is_empty());
    world.init_new_rooms(area.map_mut()).unwrap();
    assert_eq!(world.room_objects(room).iter().filter(|o| o.guid == field).count(), 1);
    assert_eq!(world.object_restores.iter().filter(|r| r.0 == field).count(), 1);

    // Let the source idle again, then approach on foot. Room initialization must reattach
    // the same unit in the same way, without an operation on the far portal.
    for sample in 12..=22 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert!(!world.activation.is_allocated(room));
    world.swap_active(area.map_mut(), Some(far_room), Some(room)).unwrap();
    world.clients[far_room] = 0;
    world.clients[room] = 1;
    world.init_new_rooms(area.map_mut()).unwrap();
    assert_eq!(world.object(field).unwrap().pair, Some(far));
    assert_eq!(world.linked_objects.iter().filter(|&&guid| guid == field).count(), 1);
    assert_eq!(world.object_restores.iter().filter(|r| r.0 == field).count(), 2);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cairn_launch_requires_a_nearby_room_and_accepts_100_but_rejects_101() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (_world, mut area, _game, _) = build_world_area_game(&source, stage, &mut archives);
    let mut map = CollisionMap::default();
    let from = map.add_room(RoomGrid::new(0, 0, 50, 50, false));
    let near = map.add_room(RoomGrid::new(50, 0, 70, 50, false));
    map.adjacent = vec![vec![from], vec![near]];
    *area.map_mut() = map;
    area.st.units[0].room = Some(from as u32);
    area.st.units[0].pos = (10, 10);
    let seed = area.st.combat.game_seed.read();
    let counter = area.st.combat.missile_counter;
    // The target exists but is outside the caster's room list.
    assert!(area.with_ctx(|ctx| ctx.launch_cairn_stones(0, (100, 31))).is_none());
    area.map_mut().adjacent[from].clear();
    assert!(area.with_ctx(|ctx| ctx.launch_cairn_stones(0, (100, 31))).is_none());
    area.map_mut().adjacent[from].push(near);
    // The longer delta is 90. The shorter contributes 11 or 10 after truncation.
    assert!(area.with_ctx(|ctx| ctx.launch_cairn_stones(0, (100, 32))).is_none());
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.missile_counter, counter);
    assert!(area.st.combat.extra.portal_rooms.is_empty());
    let (_, room) = area.with_ctx(|ctx| ctx.launch_cairn_stones(0, (100, 31))).unwrap();
    assert_eq!(room, near);
    assert!(area.st.combat.extra.portal_rooms.contains(&near));
    assert!(!area.st.combat.extra.portal_rooms.contains(&from));
}
