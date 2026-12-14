use super::*;
use crate::monster::ai::run_think;
use crate::path::{TargetRef, UnitKind};
use crate::quest::{Quests, Target, a5q2, int, qs, quest_state, real, unit};

const MAN: u32 = 0x8123_4567;
const PORTAL: Target = Target { guid: 0xF123_4567, class: 0xBD, unit_type: unit::OBJECT, room: Some(ROOM), mode: 1, x: 104, y: 100 };

fn prisoners() -> (Area, usize, Game) {
    let game = Game { clients: vec![client(0, (125, 100)), client(1, (100, 106))], ..Game::default() };
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = a5q2::PRISONER;
    rules.ai.ai = 131;
    let mut door = rules.clone();
    door.class.id = 0x1B2;
    let first = SpawnSpec { guid: MAN, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let second = SpawnSpec { guid: MAN + 1, x: 114, ..first };
    let barricade = SpawnSpec { guid: 0x21, y: 108, class: Some(door.class.id), ..first };
    let mut area = Area::with_classes(rules, vec![door], &game, &[player_spec(0), player_spec(1)], &[first, second, barricade], MonsterRegion::default());
    let mut q = Quests::new(1, true, 0);
    for client in 0..2 {
        let player = q.add_player(client, area.st.units[client].guid, 4, u16::MAX, [0; 48]);
        q.players[player].room = Some(ROOM);
        q.players[player].level = Some(0x6F);
    }
    let i = q.find(int::RESCUE).unwrap();
    let data = &mut q.list[i].sp.a5q2;
    data.group_spawned[1] = true;
    data.total_prisoners = 2;
    data.prisoner_guids[5] = Some(MAN);
    data.prisoner_guids[6] = Some(MAN + 1);
    area.set_quests(q);
    (area, i, game)
}

fn decide(area: &mut Area, man: UnitId, roll: u32) {
    let mut npc = monster_ai(area, man).clone();
    npc.id = ai_id(man);
    npc.seed = Seed::from_words(0, roll);
    with_view(area, man, |v| assert!(run_think(v, &mut npc, &Default::default(), "ThinkWussie")));
}

#[test]
fn rescue_update_precedes_the_selected_players_prompt_and_respects_failure() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, i, _) = prisoners();
    let q = area.quests_mut().unwrap();
    q.qset(0, real::RESCUE, qs::COMPLETED);
    q.list[i].packet_flags = 0x20;
    q.list[i].sp.a5q2.killed_by_monsters = 5;
    decide(&mut area, 2, 100);
    assert!(area.st.combat.direct.is_empty());
    area.quests_mut().unwrap().list[i].sp.a5q2.killed_by_monsters = 0;
    decide(&mut area, 2, 99);
    decide(&mut area, 2, 100);
    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: MAN });
    assert_eq!(area.st.combat.direct, [(1, quest_state(int::RESCUE, 0, 5, 12)), (1, prompt.encode())]);
    assert_eq!(area.quests().unwrap().list[i].prev, 5);
}

#[test]
fn dead_barricade_uses_the_selected_player_and_never_defers_failed_portal_attempts() {
    let (mut area, i, _) = prisoners();
    area.st.units[4].mode = mode::DEAD;
    think(&mut area, 2);
    assert_eq!(thinks(&area, 2), ["ThinkWussie"]);
    let man = area.st.quest_target(2);
    assert_eq!(area.st.ai.barricade_checks, [(area.st.units[1].guid, man)]);
    // The area can scan the door but cannot create objects without the world.
    area.st.with_quests(|q, st| {
        a5q2::on_barricade_destroyed(q, 1, man, st);
        assert!(q.list[i].sp.a5q2.group_complete[1]);
        assert!(!q.list[i].sp.a5q2.portal_spawned[1]);
        assert!(q.qget(1, real::RESCUE, qs::STEP4));
        assert!(!q.qget(0, real::RESCUE, qs::STEP4));
        assert!(q.requests.is_empty());
    });
}

#[test]
fn second_prisoner_sees_the_portal_in_the_same_timer_pass() {
    use crate::monster::live::EVENT_AI_THINK;
    use crate::unit_timers::TimerFamily::Monster;

    let (mut area, i, mut game) = prisoners();
    area.st.units[4].mode = mode::DEAD;
    area.with_ctx(|ctx| {
        for id in [2, 3] {
            ctx.remove_kind(id, EVENT_AI_THINK);
            ctx.set_event_kind(id, EVENT_AI_THINK, 1, 0, 0);
        }
    });
    // The second prisoner declines both walks and retries in ten frames.
    let mut expected = Seed::from_words(0, 99);
    area.st.units[3].seed = expected.clone();
    expected.draw();
    expected.draw();
    // The first prisoner finds the rescuing player through the live room viewers.
    game.frame = 1;
    area.st.frame = game.frame;
    let mut rescues = 0;
    area.dispatch_timers_with_recovery(1, &[Monster], Some(&mut game), &Default::default(), &mut |_, _, _, _| {}, &mut |area, _| {
        rescues += 1;
        assert_eq!(thinks(area, 2), ["ThinkWussie"]);
        assert!(thinks(area, 3).is_empty());
        let checks = std::mem::take(&mut area.st.ai.barricade_checks);
        assert_eq!(checks, [(area.st.units[1].guid, area.st.quest_target(2))]);
        let q = area.quests_mut().unwrap();
        let data = &mut q.list[i].sp.a5q2;
        data.group_complete[1] = true;
        data.portal_spawned[1] = true;
        data.portal_guid[1] = Some(PORTAL.guid);
        q.units.insert(PORTAL.unit(), PORTAL);
    });
    assert_eq!(rescues, 1);
    assert_eq!(thinks(&area, 3), ["ThinkWussie"]);
    assert_eq!(area.st.units[3].seed, expected);
    assert_eq!(area.timers.pending_frame(Monster, &2, EVENT_AI_THINK), 26);
    assert_eq!(area.timers.pending_frame(Monster, &3, EVENT_AI_THINK), 11);
}

#[test]
fn prisoners_walk_to_the_group_object_then_count_arrivals_only_in_that_group() {
    let (mut area, i, _) = prisoners();
    let q = area.quests_mut().unwrap();
    q.list[i].sp.a5q2.portal_guid[1] = Some(PORTAL.guid);
    q.list[i].sp.a5q2.portal_spawned[1] = true;
    let lookup = |area: &mut Area| with_view(area, 2, |v| v.quest_out(B::Quest32FindBarricadePortal, &[ai_id(2) as i32]));
    assert_eq!(lookup(&mut area), (0, [0, 0]), "a recorded GUID alone is insufficient");
    area.quests_mut().unwrap().units.insert(PORTAL.unit(), PORTAL);
    assert_eq!(lookup(&mut area), (1, [OBJECT_BASE as i32, 0]));
    decide(&mut area, 2, 1);
    assert_eq!(area.st.units[2].path.last_target.0, Some(TargetRef { kind: UnitKind::Object, id: PORTAL.guid }));
    assert_eq!(area.quests().unwrap().list[i].sp.a5q2.kill_count, [0; 3]);
    area.st.units[2].pos = (101, 100);
    decide(&mut area, 2, 1);
    assert_eq!(area.quests().unwrap().list[i].sp.a5q2.kill_count, [0, 1, 0]);
    // A previous arrival bypasses distance. The fifth marks the group for portal closure.
    area.quests_mut().unwrap().list[i].sp.a5q2.kill_count[1] = 4;
    decide(&mut area, 3, 1);
    let data = &area.quests().unwrap().list[i].sp.a5q2;
    assert_eq!(data.kill_count, [0, 5, 0]);
    assert_eq!(data.group_killed, [false, true, false]);
    assert_eq!(area.st.ai.objects.len(), 1);
    assert!(calls_of(&area, B::Quest32CheckNearbyPrisoners).is_empty());
}

#[test]
fn prisoner_walk_keeps_the_portal_guid_across_path_and_visibility_checks() {
    let (mut area, i, _) = prisoners();
    let portal = Target { x: 110, ..PORTAL };
    // A wall shortens the first approach, but the portal remains the destination.
    area.st.map.add_vector(Some(0), 107, 100, 1, 15, 1);
    let q = area.quests_mut().unwrap();
    q.list[i].sp.a5q2.portal_guid[1] = Some(portal.guid);
    q.list[i].sp.a5q2.portal_spawned[1] = true;
    q.units.insert(portal.unit(), portal);
    decide(&mut area, 2, 1);
    let man = &area.st.units[2];
    let path = man.path.dynamic.as_ref().unwrap();
    assert_eq!(path.target_unit, Some(TargetRef { kind: UnitKind::Object, id: portal.guid }));
    assert_eq!(path.target, [110, 100]);
    assert!(path.points > 0);
    assert_ne!(path.path_points[path.points as usize - 1], path.target);
    assert_eq!(man.target, None);

    let observer = client(0, (125, 100));
    let visible_target = |area: &mut Area| {
        let output = crate::monster::live::MonsterOutput { st: &mut area.st };
        output.view(&output.st.units[2], None, &observer).target
    };
    // Rebuilding a room's object list can move the portal to another slot.
    let other = LiveObject { guid: 2, ..area.st.ai.objects[0].clone() };
    area.st.ai.objects.insert(0, other);
    assert_eq!(visible_target(&mut area), Some((unit::OBJECT, portal.guid)));
    area.st.ai.objects[1].room = Some(ROOM + 1);
    assert_eq!(visible_target(&mut area), None);
    let target = |area: &mut Area, b| with_view(area, 2, |v| v.call(b, &[ai_id(2) as i32]));
    assert_eq!(target(&mut area, B::GetTargetEx), (OBJECT_BASE + 1) as i32);
    assert_eq!(target(&mut area, B::GetTargetUnit), (OBJECT_BASE + 1) as i32);
    area.st.ai.objects.remove(1);
    assert_eq!(target(&mut area, B::GetTargetEx), 0);
    assert_eq!(area.st.units[2].path.dynamic.as_ref().unwrap().target_unit, None);
}
