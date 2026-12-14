//! Area callbacks follow the caster's linked rooms even across overlapping acts.

use super::*;
use crate::path::CollisionMap;

fn scene() -> Area {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut map = CollisionMap::default();
    for (x, town) in [(90, false), (103, false), (90, true), (113, false)] {
        map.add_room(RoomGrid::new(x, 90, if x == 90 { 13 } else { 10 }, 20, town));
    }
    map.room_acts = vec![0, 0, 1, 0];
    map.adjacent = vec![vec![1, 0], vec![0, 1, 3], vec![2], vec![1, 3]];
    let spawns = [(0, 101), (1, 103), (1, 104), (0, 102), (2, 101), (3, 113)]
        .into_iter().enumerate().map(|(i, (room, x))| SpawnSpec {
            guid: ZOMBIE_GUID + i as u32, x, y: 100, room, class: None, creation_level: None, seed: (1, 2),
        }).collect::<Vec<_>>();
    let mut area = Area::with_map(monster_rules(1, [100; 3]), vec![], &game, &[archer_spec()], &spawns, Default::default(), map);
    area.st.map_rooms = true;
    area
}

fn visit(area: &mut Area, at: (i32, i32), radius: i32, flags: u32) -> Vec<UnitId> {
    let mut seen = Vec::new();
    let hits = area.with_ctx(|ctx| ctx.apply_area_effect(0, at, radius, flags, false, |_, id| {
        seen.push(id);
        id % 2 == 0
    }));
    assert_eq!(hits, seen.iter().filter(|&&id| id % 2 == 0).count() as i32);
    seen
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nearby_room_order_precedes_link_order_and_radius_includes_the_edge() {
    let mut area = scene();
    assert_eq!(visit(&mut area, (100, 100), 20, 2), [3, 2, 4, 1]);
    assert_eq!(visit(&mut area, (0, 500), 3, 2), [2, 4, 1]);
    assert_eq!(visit(&mut area, (500, 0), 2, 2), [4, 1]);
    assert!(visit(&mut area, (113, 100), 1, 2).is_empty());
    area.st.units[2].room_link = crate::unit_guids::next_room_link();
    assert_eq!(visit(&mut area, (100, 100), 20, 2), [2, 3, 4, 1]);
    area.st.map.adjacent[0].reverse();
    assert_eq!(visit(&mut area, (100, 100), 20, 2), [4, 1, 2, 3]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn town_checks_use_the_linked_room_even_with_overlapping_coordinates() {
    let mut area = scene();
    area.st.units[0].sync_player_room(Some(2));
    assert_eq!(visit(&mut area, (0, 0), 5, 2), [5]);
    assert!(visit(&mut area, (0, 0), 5, 0x2002).is_empty());
    assert!(visit(&mut area, (0, 0), 5, 0x102).is_empty());
    area.st.map.rooms[2].town = false;
    assert_eq!(visit(&mut area, (0, 0), 5, 0x2102), [5]);
    area.st.units[0].sync_player_room(None);
    assert!(visit(&mut area, (100, 100), 20, 2).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn callbacks_recheck_targets_and_empty_damage_dispatch_still_succeeds() {
    let mut area = scene();
    let mut seen = Vec::new();
    area.with_ctx(|ctx| {
        let hits = ctx.apply_area_effect(0, (0, 0), 10, 2, false, |ctx, id| {
            seen.push(id);
            if id == 3 {
                ctx.um(2).mode = mode::DEAD;
                ctx.st.combat.summon.freed.insert(4);
            }
            true
        });
        assert_eq!(hits, 2);
        assert!(ctx.apply_area_damage(0, (0, 0), 0, &Damage::default()));
        assert!(ctx.apply_area_damage(0, (150, 100), 1, &Damage::default()));
        ctx.um(0).sync_player_room(None);
        assert!(ctx.apply_area_damage(0, (100, 100), 5, &Damage::default()));
    });
    assert_eq!(seen, [3, 1]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn default_target_mask_uses_the_class_attackability_and_live_overrides() {
    let mut area = scene();
    area.st.rules.class.flags2 &= !(1 << crate::monster::tables::flag::IS_ATT);
    assert!(visit(&mut area, (100, 100), 5, 0).is_empty());
    area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    assert_eq!(visit(&mut area, (100, 100), 5, 0), [3, 2, 4, 1]);
    area.with_ctx(|ctx| crate::monster::live::ai_view::set_unit_flag(ctx, 3, skill_nec::UNITFLAG_CANBEATTACKED, false));
    assert_eq!(visit(&mut area, (100, 100), 5, 0), [2, 4, 1]);
}

fn lightning_scene() -> Area {
    let mut area = scene();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = super::sorc::installed_states().clone();
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn chain_lightning_skips_recent_hits_before_picking_the_next_guid() {
    let mut area = lightning_scene();
    area.with_ctx(|ctx| {
        let at = ctx.u(1).pos;
        let args = skill_sor::missile_args(93, 53, 10, Some(at), (110, 100));
        let guid = ctx.creating_missile(0, &args).unwrap();
        ctx.st.combat.flights.get_mut(&guid).unwrap().target_xy.0 = 3;
        ctx.set_state(1, STATE_JUSTHIT, true);
        ctx.set_state(2, STATE_JUSTHIT, true);
        assert_eq!(ctx.sorc_hit_function(guid, Some(1)), Some(3));
        let bounce = ctx.st.combat.missile_counter;
        assert_ne!(bounce, guid);
        assert_eq!(ctx.st.combat.flights[&bounce].target_xy.0, 2);
        assert!(matches!(ctx.st.combat.events.last(), Some(MissileEvent::Launch { aim, .. }) if *aim == ctx.u(3).pos));

        // A monster from another act shares the impact cell. It cannot take a bounce.
        ctx.set_state(3, STATE_JUSTHIT, true);
        ctx.set_state(4, STATE_JUSTHIT, true);
        assert_eq!(ctx.sorc_hit_function(guid, Some(1)), Some(3));
        assert_eq!(ctx.st.combat.missile_counter, bounce);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn thunder_storm_wraps_within_linked_rooms_and_can_select_a_recent_hit() {
    let mut area = lightning_scene();
    area.with_ctx(|ctx| {
        ctx.set_state(0, 38, true);
        ctx.set_state(1, STATE_JUSTHIT, true);
        ctx.set_param(0, 57, 0, ctx.u(4).guid as i32);
        ctx.sorc_do(0, 57, 1);
        assert_eq!(ctx.param(0, 57), [ZOMBIE_GUID as i32, 0]);
        assert!(ctx.st.combat.sorc.log.iter().any(|e| matches!(e, skill_sor::SorcEvent::ThunderStrike { target: Some(1), .. })));
    });
}
