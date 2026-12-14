use super::*;
use crate::monster::ai::ModeChange;
use crate::path::{TargetRef, UnitKind};

fn target_area() -> Area {
    let game = Game { clients: vec![client(0, (110, 100))], ..Game::default() };
    let monsters = [32, 33].map(|guid| SpawnSpec {
        guid, x: 100, y: 100 + (guid as i32 - 32) * 5, seed: (1, 666), room: ROOM, class: None, creation_level: None,
    });
    Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0)], &monsters)
}

#[test]
fn equal_distance_targets_follow_player_room_reentry() {
    let game = Game { clients: vec![client(0, (105, 108)), client(1, (102, 109))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: ROOM_SEED, room: ROOM, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0), player_spec(1)], &[spawn]);
    let mut monster = monster_ai(&mut area, 2).clone();
    monster.id = ai_id(2);
    let mut scan = |area: &mut Area| {
        with_view(area, 2, |view| crate::monster::ai_scan::find_target_and_distance(view, &mut monster, false))
    };

    // Both players have weighted distance seven. The second player entered last.
    assert_eq!(scan(&mut area), (Some(ai_id(1)), 7, false));
    area.st.units[0].sync_player_room(None);
    area.st.units[0].sync_player_room(Some(ROOM));
    assert_eq!(scan(&mut area), (Some(ai_id(0)), 7, false));
    area.st.units[1].sync_player_room(Some(ROOM));
    assert_eq!(scan(&mut area), (Some(ai_id(0)), 7, false));
}

#[test]
fn current_target_hides_self_but_preserves_the_raw_path() {
    let mut area = target_area();
    with_view(&mut area, 1, |v| {
        let me = ai_id(1) as i32;
        v.call(B::SetTarget, &[me, me]);
        assert_eq!(v.call(B::GetTargetEx, &[me]), 0);
        assert_eq!(v.call(B::GetTargetUnit, &[me]), me);

        let change = ModeChange { mode: mode::NEUTRAL, target: Some(0), x: 0, y: 0, path_type: None };
        v.ctx.lifecycle_transition(1, change, true);
        assert_eq!(v.call(B::GetTargetEx, &[me]), ai_id(0) as i32);
        v.call(B::SetSP1, &[me, 101, 102]);
        assert_eq!(v.call(B::GetTargetEx, &[me]), 0);
    });
}

#[test]
fn owner_query_uses_the_players_attack_target_and_rechecks_identity() {
    let mut area = target_area();
    with_view(&mut area, 1, |v| {
        let owner = ai_id(0) as i32;
        v.ctx.um(0).target = Some(2);
        assert_eq!(v.call(B::GetTargetEx, &[owner]), ai_id(2) as i32);
        // A fresh lookup now finds the other monster, even though the cached slot exists.
        let guid = v.ctx.u(2).guid;
        v.ctx.um(1).guid = guid;
        assert_eq!(v.call(B::GetTargetEx, &[owner]), 0);
        assert_eq!(v.ctx.u(0).target, None);
    });
}

#[test]
fn stale_path_targets_clear_tracking_without_moving_the_aim_point() {
    let mut area = target_area();
    with_view(&mut area, 1, |v| {
        let me = ai_id(1) as i32;
        v.ctx.st.combat.summon.freed.insert(2);
        for target in [
            TargetRef { kind: UnitKind::Monster, id: 2 },
            TargetRef { kind: UnitKind::Monster, id: 0 },
            TargetRef { kind: UnitKind::Monster, id: 99 },
        ] {
            let unit = v.ctx.um(1);
            unit.target = Some(target.id);
            let path = unit.path.dynamic.as_mut().unwrap();
            path.set_sp1(105, 107);
            path.set_target(Some(target));
            assert_eq!(v.call(B::GetTargetUnit, &[me]), ai_id(target.id) as i32);
            assert_eq!(v.call(B::GetTargetEx, &[me]), 0);
            assert_eq!(v.call(B::GetTargetUnit, &[me]), 0);
            assert_eq!(v.ctx.u(1).target, None);
            assert_eq!(v.ctx.u(1).path.dynamic.as_ref().unwrap().target, [105, 107]);
        }
    });
}

#[test]
fn item_target_is_dropped_only_in_equipment_and_belt_modes() {
    use crate::item::generate::mode as item;

    let mut area = target_area();
    with_view(&mut area, 1, |v| {
        let me = ai_id(1) as i32;
        let target = ai_id(2) as i32;
        // Ground items normally live outside the area unit table. Model a cached item slot.
        v.ctx.um(2).kind = u32::from(crate::item::pickup::UNIT_ITEM);
        for (mode, expected) in [(item::GROUND, target), (item::EQUIPMENT, 0), (item::BELT, 0), (item::CONTAINER, target)] {
            v.ctx.um(2).mode = u32::from(mode);
            v.call(B::SetTarget, &[me, target]);
            assert_eq!(v.call(B::GetTargetEx, &[me]), expected);
            assert_eq!(v.call(B::GetTargetUnit, &[me]), expected);
        }
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_placement_follows_the_path_target_with_the_same_scatter() {
    let mut area = installed().area(Fixture::new(EXPANSION, &[(CLASS_BAAL, (95, 95))], &[(120, 115)]));
    let mut baal = monster_ai(&mut area, 1).clone();
    baal.id = ai_id(1);
    // Stop at the room probe so the two decisions start with identical state and seed.
    area.st.units[1].room = None;
    for target in [baal.id, ai_id(0)] {
        with_view(&mut area, 1, |v| {
            v.call(B::SetTarget, &[baal.id as i32, target as i32]);
            crate::monster::ai_baal::execute_action(v, &mut baal.clone(), None, 0xF, None);
        });
    }
    let probes = calls_of(&area, B::RoomFindBetterNearbyRoom);
    assert_eq!(probes.len(), 2);
    assert_eq!((probes[1][1] - probes[0][1], probes[1][2] - probes[0][2]), (25, 20));
}
