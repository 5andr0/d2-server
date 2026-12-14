//! Deferred costs and delay on the first player animation marker.

use super::*;
use super::summon::SummonEvent;
use super::summon_tests::class_area;
use crate::egress::frame::Game;
use crate::monster::live::ai_view::LiveRoom;
use crate::path::{COLLIDE_WALL, CollisionMap, RoomGrid};

const MANA: i32 = 500 << 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placement {
    Clear,
    TownTarget,
    TownCaster,
    Blocked,
}

fn check_release(class: i32, skill: i32, placement: Placement) {
    let (mut area, _) = class_area(class, &[(skill, 1)], 200, &[]);
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = class as u8;
    client.room = Some(1);
    client.adjacent_rooms = vec![0, 1];
    let vitals = client.unit.as_mut().unwrap();
    vitals.mana = MANA;
    vitals.max_mana = MANA;
    let game = Game { clients: vec![client], ..Default::default() };

    // The caster stands in the field at (100, 100). Both rooms are visible.
    let mut map = CollisionMap::default();
    for (id, x, town) in [(0, 56, true), (1, 96, false)] {
        map.add_room(RoomGrid::new(x, 80, 40, 40, town));
        area.set_rooms([(id, LiveRoom {
            rect: [x, 80, 40, 40], near: vec![0, 1], seed: Seed::from_initial(7),
            town, los_draw: false, level: if town { 1 } else { 2 }, populated: true,
        })]);
    }
    map.adjacent = vec![vec![0, 1], vec![0, 1]];
    area.st.map = map;
    area.relocate_player_to_room(0, 100, 100, Some(1));
    area.st.frame = 200;
    let aim = if placement == Placement::TownTarget { (92, 100) } else { (116, 100) };
    let row = &shared().rules.skills[skill as usize];
    assert!(row.srvmissile[0] < 0);
    let cost = skills::mana_cost(row, 1).max(i32::from(row.minmana) << 8);
    assert!(cost > 0);
    area.select_skill(0, skill, false);
    area.player_right_skill_at(&game, 0, aim.0, aim.1);
    assert_eq!(area.st.combat.current_skill.get(&0), Some(&skill), "{placement:?}");
    assert_eq!(area.st.combat.sorc.cursor.get(&0), Some(&aim));
    assert!(!area.st.combat.do_done.contains(&0));
    assert_eq!(area.st.units[0].stat(cstat::MANA), MANA, "skill {skill} at start");
    assert!(!area.st.units[0].state(STATE_SKILLDELAY));

    let seed = area.st.ai.rooms[&1].seed.words();
    match placement {
        // Blade Sentinel uses the caster's cell even with a valid field target.
        Placement::TownCaster => area.relocate_player_to_room(0, 92, 100, Some(0)),
        Placement::Blocked => {
            // Close the center and every retry ring through radius twelve after windup.
            for y in aim.1 - 12..=aim.1 + 12 {
                for x in aim.0 - 12..=aim.0 + 12 {
                    area.st.map.add_width(Some(1), x, y, 1, COLLIDE_WALL);
                }
            }
        }
        _ => {}
    }
    let delay = area.with_ctx(|ctx| {
        assert_eq!(ctx.in_town_at(aim), placement == Placement::TownTarget);
        assert_eq!(ctx.in_town_at(ctx.u(0).pos), placement == Placement::TownCaster);
        let delay = if row.delay < 0 { 0 } else { ctx.skill_calc_value(0, row.delay, skill, 1) };
        ctx.player_mode_event(0, 1, 0);
        assert!(ctx.st.combat.do_done.contains(&0), "skill {skill}, {placement:?}");
        ctx.player_mode_event(0, 2, 0);
        delay
    });
    if placement == Placement::Blocked {
        assert_ne!(area.st.ai.rooms[&1].seed.words(), seed, "skill {skill} must attempt placement");
    }
    let spawns: Vec<_> = area.st.combat.summon.log.iter().filter_map(|event| match event {
        SummonEvent::Spawn { owner, class, .. } => Some((*owner, *class)),
        _ => None,
    }).collect();
    let success = placement == Placement::Clear;
    let expected = if success { vec![(0, row.summon)] } else { vec![] };
    assert_eq!(spawns, expected, "skill {skill}, {placement:?}");
    let caster = &area.st.units[0];
    assert_eq!(caster.stat(cstat::MANA), if success { MANA - cost } else { MANA }, "skill {skill}, {placement:?}");
    let states = &caster.states;
    let expiry = states.by_state(STATE_SKILLDELAY).map(|i| states.lists[i].timeout);
    assert_eq!(expiry, (success && delay > 0).then_some(200 + delay), "skill {skill}, {placement:?}");
    assert_eq!(caster.state(STATE_SKILLDELAY), expiry.is_some());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sentry_release_across_visible_town_border() {
    for placement in [Placement::Clear, Placement::TownTarget] {
        check_release(6, 261, placement);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blade_sentinel_release_uses_caster_room() {
    for placement in [Placement::Clear, Placement::TownCaster] {
        check_release(6, 257, placement);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_release_requires_free_placement() {
    for skill in [268, 279] {
        for placement in [Placement::Clear, Placement::Blocked] {
            check_release(6, skill, placement);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn decoy_and_valkyrie_release_require_free_placement() {
    for skill in [28, 32] {
        for placement in [Placement::Clear, Placement::Blocked] {
            check_release(0, skill, placement);
        }
    }
}
