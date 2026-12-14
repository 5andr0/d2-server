use super::{Quests, Seed, UNIT_MONSTER, WorldSource, build_world_area_game, dispatch_event_slot, installed, qs, real, room_center, slot};
use crate::quest::{ObjectOperate, Request, Seeds, Spawn, Target, a1q4, hooks, int, quest_info, quest_state, unit};
use crate::world::{act45_live::spawn_world_unit, object_effects::dispatch_quest_operate};

const GIBBET: Target = Target { guid: 11, class: 0x1A, unit_type: unit::OBJECT, room: Some(7), mode: 0, x: 100, y: 200 };
const CAIN: Target = Target { guid: 21, class: 0x92, unit_type: unit::MONSTER, room: Some(7), mode: 1, x: 103, y: 203 };
const PORTAL: Target = Target { guid: 22, class: 0x3B, unit_type: unit::OBJECT, room: Some(7), mode: 1, x: 106, y: 206 };

struct Attempts<'a>(&'a [(Spawn, Option<Target>)]);

impl Seeds for Attempts<'_> {
    fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
        None
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        let ((expected, result), rest) = self.0.split_first().expect("unexpected spawn");
        assert_eq!(spawn, expected);
        self.0 = rest;
        *result
    }
}

fn exact() -> Spawn {
    Spawn::MonsterAt { class: 0x92, room: Some(7), x: 103, y: 203, mode: 1, radius: -1, flags: 0 }
}

fn nearby() -> Spawn {
    Spawn::Found { size: 2, mask: 0x100, distance: 3, inner: Box::new(exact()) }
}

fn portal() -> Spawn {
    Spawn::Portal { class: 0x3B, room: Some(7), x: 106, y: 206, level: 1, mode: 0 }
}

fn opened() -> Quests {
    let mut q = Quests::new(1, false, 0);
    q.picked = true;
    // The other visitor precedes the opener in unit order and has a separate party.
    let players = [(9, 1, 38), (2, 2, 38), (3, 1, 1), (4, 2, 1), (5, 2, 40), (6, u16::MAX, 1)];
    for (client, (guid, party, level)) in players.into_iter().enumerate() {
        let p = q.add_player(client, guid, 4, party, [0; 48]);
        q.players[p].level = Some(level);
        q.players[p].room = Some(if level == 38 { 7 } else { level as u32 });
    }
    let op = ObjectOperate { player: 0, object: GIBBET, has_mode1: true, frame_count1: 5 << 8 };
    a1q4::open_cain_gibbet(&mut q, &op);
    let unit = GIBBET.unit();
    assert_eq!(q.requests, [
        Request::SetMode { unit, mode: 1 },
        Request::SetEvent { unit, event: 1, delay: 5 },
        Request::SetEvent { unit, event: 7, delay: 17 },
        Request::RoomPortalFlag { room: 7, on: true },
    ]);
    assert_eq!(q.quest(int::CAIN).sp.a1q4.player_guid, 9);
    assert_eq!(q.drain(), [0, 2].map(|p| (p, quest_info(6, 0, &q.players[p].record, 0))));
    q.requests.clear();
    q
}

fn rescue(q: &mut Quests, steps: &[(Spawn, Option<Target>)]) {
    let mut attempts = Attempts(steps);
    hooks::object_event(q, Target { mode: 2, ..GIBBET }, Some(38), &mut attempts);
    assert!(attempts.0.is_empty());
    assert_eq!(q.quest(int::CAIN).prev, 6);
    assert_eq!(q.quest(int::CAIN).sp.a1q4.cairn_anim, 3);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
}

fn check_credit(q: &mut Quests) {
    for p in 0..6 {
        assert_eq!(q.qget(p, real::CAIN, qs::JUST_COMPLETED), p < 4);
        assert_eq!(q.qget(p, real::CAIN, qs::REWARD_AWAITS), p < 4);
        assert_eq!(q.qget(p, real::CAIN, qs::CANNOT_COMPLETE), p >= 4);
    }
    let packets = q.drain();
    assert_eq!(&packets[..4], &[
        (1, quest_info(6, 0, &q.players[1].record, 0)),
        (3, quest_info(6, 0, &q.players[3].record, 0)),
        (4, quest_state(int::CAIN, 0, 0xC, 0)),
        (5, quest_state(int::CAIN, 0, 0xC, 0)),
    ]);
    assert!(packets.contains(&(0, quest_state(int::CAIN, 0, 6, 0))));
}

#[test]
fn gibbet_initializes_the_exact_or_relocated_cain_and_sounds_the_opener() {
    let relocated = Target { guid: 31, room: Some(8), x: 102, y: 204, ..CAIN };
    for (result, steps) in [
        (CAIN, vec![(exact(), Some(CAIN))]),
        (relocated, vec![(exact(), None), (nearby(), Some(relocated))]),
    ] {
        let mut q = opened();
        rescue(&mut q, &steps);
        assert_eq!(q.unit(unit::MONSTER, result.guid), Some(result));
        assert_eq!(q.requests, [
            Request::SetMode { unit: GIBBET.unit(), mode: 3 },
            Request::InitFlags { unit: result.unit() },
            Request::Sound { client: 0, sound: 0x30, only_self: false },
        ]);
        let data = &q.quest(int::CAIN).sp.a1q4;
        assert!(!data.portal_spawned && !data.pending_cain && !data.stones_rolled && data.visitor.is_none());
        check_credit(&mut q);
    }
}

#[test]
fn gibbet_uses_the_first_visitor_only_after_both_failures_and_credits_even_if_the_portal_fails() {
    for result in [Some(PORTAL), None] {
        let mut q = opened();
        rescue(&mut q, &[(exact(), None), (nearby(), None), (portal(), result)]);
        assert_eq!(q.requests, [Request::SetMode { unit: GIBBET.unit(), mode: 3 }]);
        let data = &q.quest(int::CAIN).sp.a1q4;
        assert_eq!(data.visitor, Some(1));
        assert_eq!(data.portal_spawned, result.is_some());
        assert_eq!(q.unit(unit::OBJECT, PORTAL.guid), result);
        assert!(data.pending_cain && data.stones_rolled);
        check_credit(&mut q);
    }
}

#[test]
fn gibbet_ignores_stale_levels_and_does_not_replace_a_saved_cain_or_existing_portal() {
    for existing in [false, true] {
        let mut q = opened();
        q.players[0].left = true;
        q.players[3].room = None;
        if !existing {
            q.players[1].room = None;
        }
        let index = q.find(int::CAIN).unwrap();
        let data = &mut q.list[index].sp.a1q4;
        data.visitor = Some(0);
        data.portal_spawned = existing;
        data.cain_saved = existing;
        rescue(&mut q, &[(exact(), None), (nearby(), None)]);
        let data = &q.quest(int::CAIN).sp.a1q4;
        assert_eq!(data.visitor, existing.then_some(1));
        assert_eq!(data.portal_spawned, existing);
        assert_eq!(data.pending_cain, !existing);
        assert!(data.stones_rolled);
        assert_eq!(q.done(1, real::CAIN), existing);
        assert!(q.qget(3, real::CAIN, qs::CANNOT_COMPLETE));
    }
}

#[test]
fn travel_by_a_player_who_missed_the_rescue_stops_cains_speakers_newest_first() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut q = opened();
    rescue(&mut q, &[(exact(), Some(CAIN))]);
    check_credit(&mut q);
    let mut seeds = Vec::<Seed>::new();
    for player in [0, 1] {
        assert!(q.begin_npc_interaction(player, CAIN, 0, &mut seeds));
        assert!(q.npc_move_state_0_to_1(CAIN.guid, player));
        q.players[player].interacting = Some(CAIN.unit());
    }
    q.drain();
    q.requests.clear();
    // The rescue advances the displayed step, leaving the quest open for forced progression.
    hooks::on_town_entered(&mut q, 5, 40);
    let stop = ServerMessage::InteractionTarget(s2c::InteractionTarget { unit_type: unit::MONSTER, unit_id: CAIN.guid, pad_06: 0 }).encode();
    let alert = quest_state(int::CAIN, 1, 0, 0);
    assert_eq!(&q.drain()[..4], &[(1, stop.clone()), (1, alert.clone()), (0, stop), (0, alert)]);
    assert_eq!(&q.requests[..2], &[Request::Interact { client: 1, unit: None }, Request::Interact { client: 0, unit: None }]);
    assert!(q.players[..2].iter().all(|p| p.interacting.is_none()));
    assert!(!q.npc_busy(CAIN.guid, None));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::KillMonster { .. })));
    assert!(!hooks::is_tristram_active(&q));
    assert_eq!(q.quest(int::CAIN).state, 7);
}

#[test]
fn gibbet_keeps_the_rescue_silent_when_the_opener_has_left() {
    let mut q = opened();
    q.players[0].left = true;
    rescue(&mut q, &[(exact(), Some(CAIN))]);
    assert_eq!(q.requests, [
        Request::SetMode { unit: GIBBET.unit(), mode: 3 },
        Request::InitFlags { unit: CAIN.unit() },
    ]);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn gibbet_holds_the_room_and_marks_the_live_cain_for_inactive_storage() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let gibbet = world.objects.iter().find(|o| o.class == 0x1A && world.rooms[o.room].level == 38).unwrap();
    let (guid, room, operate) = (gibbet.guid, gibbet.room, gibbet.shape.operate);
    // Isolate the exact spawn from the generated scenery.
    let [x, y] = room_center(&world, room);
    world.object_mut(guid).unwrap().position = [x - 3, y - 3];
    game.clients[0].room = Some(room as u32);
    game.clients[0].unit.as_mut().unwrap().position = ((x - 4) as u32, (y - 4) as u32);
    world.portal_hold[room] = false;
    dispatch_quest_operate(&mut world, &mut area, &mut game, guid, 0, operate).unwrap();
    assert!(world.portal_hold[room]);
    crate::world::host::flush_object_updates(&mut world, &mut game);
    let (players, objects) = crate::egress::frame::link_mark(&game);
    area.st.init_mark = area.st.units.len();
    area.map_mut().rooms[room].cells.fill(0);
    dispatch_event_slot(&mut world, &mut area, &mut game, guid, slot::QUEST_ACTIVATION).unwrap();
    assert_eq!(world.object(guid).unwrap().mode, 3);
    let cain = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 0x92).unwrap();
    assert_eq!(cain.pos, (x, y));
    assert!(cain.resurrect);
    // Each observer sees the opener's sound, Cain and the gibbet in reverse link order.
    assert_eq!(game.object_updates[objects].object_guid, Some(guid));
    assert_eq!(area.st.link_marks[&(cain.id as usize)], (players, objects + 1));
    assert_eq!(&game.update_list[players..], &[0]);
    assert!(world.population.units.iter().any(|u| u.class == 0x92 && u.guid as u32 == cain.guid && u.resurrect));
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn gibbet_portal_does_not_leave_an_unlinked_field_end_when_town_is_blocked() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let room = world.objects.iter().find(|o| o.class == 0x1A && world.rooms[o.room].level == 38).unwrap().room;
    let [x, y] = room_center(&world, room);
    for grid in &mut area.map_mut().rooms {
        grid.cells.fill(1);
    }
    area.map_mut().rooms[room].cells.fill(0);
    let spawn = Spawn::Portal { class: 0x3B, room: Some(room as u32), x, y, level: 1, mode: 0 };
    let before = world.objects.len();
    let mut linked = Vec::new();
    assert!(spawn_world_unit(&mut world, &mut area, &mut game, &spawn, &mut linked, &mut Vec::new()).is_none());
    assert!(linked.is_empty());
    assert_eq!(world.objects.len(), before);
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn cain_links_the_cage_before_the_monster_timer_pass_ends() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let (mut world, mut area, mut game, _) = build_world_area_game(&source, stage, &mut archives);
    let room = world.objects.iter().find(|o| o.class == 0x1A && world.rooms[o.room].level == 38).unwrap().room;
    let [x, y] = room_center(&world, room);
    area.map_mut().rooms[room].cells.fill(0);
    let spawn = Spawn::MonsterAt {
        class: a1q4::CAIN_TRISTRAM, room: Some(room as u32), x, y, mode: 1, radius: -1, flags: 0,
    };
    let cain = spawn_world_unit(&mut world, &mut area, &mut game, &spawn, &mut Vec::new(), &mut Vec::new()).unwrap();
    let id = area.with_ctx(|ctx| ctx.find_monster(cain.guid)).unwrap();
    let quests = area.quests_mut().unwrap();
    assert!(hooks::store_cain_position(quests, (x - 3, y - 3)));
    let other = Request::InitLevel { client: 0, level: 40 };
    quests.request(other.clone());
    // Cain has reached the first destination of his escape.
    area.st.ai.new_cmd(id, [3, x, y, 1, 0]);
    area.with_ctx(|ctx| ctx.reschedule_think(id));
    game.frame = area.st.frame + 1;
    let mut linked = None;
    area.game_loop_with_inits(
        &mut game,
        &mut |_, _| Ok(()),
        &mut |_, _, _, _| {},
        &mut |_, _| Ok(Vec::new()),
        &mut |_, _| {},
        &mut |area, game| {
            area.resolve_cain_cage(&mut world, game);
            let update = game.object_updates.last().expect("cage linked during the decision");
            linked = update.object_guid;
            assert_eq!(update.packets.iter().map(|p| p[0]).collect::<Vec<_>>(), [0x51, 0x0E]);
        },
        &mut |_, _| Ok(()),
        &mut |_, _, _| Ok(()),
        &mut |_, _, _| Ok(()),
        &mut |_, _, _, _| Vec::new(),
        &mut |_, _, _| {},
    ).unwrap();
    let cage = world.object(linked.unwrap()).unwrap();
    assert_eq!((cage.class, cage.position), (0xBD, [x - 3, y - 3]));
    assert_eq!(area.quests().unwrap().requests, [other]);
}
