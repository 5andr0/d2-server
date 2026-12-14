//! Multi-act town resolution and departed-target fallback checks.

use super::*;
use super::aura::AreaSource;
use super::skill_pal::PalEvent;
use super::summon::SummonEvent;
use super::summon_tests::class_area;
use crate::egress::frame::Game;
use crate::path::{CollisionMap, RoomGrid};

const HOLY_FIRE: i32 = 102;
const REDEMPTION: i32 = 124;
const CORPSE_EXPLOSION: i32 = 74;
const BONE_WALL: i32 = 78;
const BONE_PRISON: i32 = 88;
const LEAP_ATTACK: i32 = 143;
const CHARGED_BOLT_SENTRY: i32 = 261;

/// Build a multi-act map where Act 0 overlaps Act 1 with the opposite town flag.
/// Room 0 is Act 0 (`!act1_target_town`), room 1 is Act 1's caster room (`act1_caster_town`),
/// and room 2 is Act 1's neighbor room (`act1_target_town`) covering x = 104..120.
fn overlapping_act_map(act1_caster_town: bool, act1_target_town: bool) -> CollisionMap {
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, 40, 40, !act1_target_town));
    map.add_room(RoomGrid::new(80, 80, 24, 40, act1_caster_town));
    map.add_room(RoomGrid::new(104, 80, 16, 40, act1_target_town));
    map.room_acts = vec![0, 1, 1];
    map.adjacent = vec![vec![0], vec![1, 2], vec![1, 2]];
    map
}

fn place_in_overlapping_acts(area: &mut Area, act1_caster_town: bool, act1_target_town: bool) {
    area.st.map = overlapping_act_map(act1_caster_town, act1_target_town);
    area.st.map_rooms = true;
    area.relocate_player_to_room(0, 100, 100, Some(1));
    for unit in area.st.units.iter_mut().skip(1) {
        let room = if unit.pos.0 >= 104 { 2 } else { 1 };
        unit.room = Some(room);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn paladin_auras_follow_casters_act_room_not_overlapping_coordinates() {
    for caster_in_town in [false, true] {
        // Holy Fire (102): damages a living enemy in Act 1 iff Act 1 is wilderness.
        let (mut area, _) = class_area(3, &[(HOLY_FIRE, 10)], 200, &[(102, 100)]);
        place_in_overlapping_acts(&mut area, caster_in_town, caster_in_town);
        let hp_before = area.st.units[1].stat(stat::HITPOINTS);
        area.with_ctx(|ctx| {
            assert_eq!(ctx.in_town_at(ctx.u(0).pos), !caster_in_town);
            assert_eq!(ctx.unit_in_town(0), caster_in_town);
            assert!(ctx.pal_do(0, HOLY_FIRE, 10));
        });
        let hp_after = area.st.units[1].stat(stat::HITPOINTS);
        assert_eq!(
            hp_after < hp_before,
            !caster_in_town,
            "Holy Fire with caster_in_town={caster_in_town}: hp {hp_before} -> {hp_after}",
        );

        // Redemption (124): redeems a selectable corpse in Act 1 iff Act 1 is wilderness.
        let (mut area, _) = class_area(3, &[(REDEMPTION, 20)], 200, &[(102, 100)]);
        place_in_overlapping_acts(&mut area, caster_in_town, caster_in_town);
        area.st.units[0].set(stat::HITPOINTS, 10 << 8);
        area.st.units[1].mode = mode::DEAD;
        area.st.units[1].set(stat::HITPOINTS, 0);
        area.with_ctx(|ctx| {
            assert_eq!(ctx.in_town_at(ctx.u(0).pos), !caster_in_town);
            assert_eq!(ctx.unit_in_town(0), caster_in_town);
            // Force several pulses so Redemption's chance roll always triggers outside town.
            for _ in 0..8 {
                assert!(ctx.pal_do(0, REDEMPTION, 20));
            }
        });
        let redeemed = area.st.combat.pal.log.iter().any(|e| matches!(e, PalEvent::Redeem { caster: 0, corpse: 1, .. }));
        assert_eq!(redeemed, !caster_in_town, "Redemption with caster_in_town={caster_in_town}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn in_town_near_and_room_checks_follow_casters_act_across_overlapping_rooms() {
    let aim = (108, 100);
    for target_in_town in [false, true] {
        // Bone Wall (78): resolves aim in Act 1 room 2, ignoring Act 0 room 0's opposite town flag.
        let (mut area, _) = class_area(2, &[(BONE_WALL, 5)], 200, &[]);
        place_in_overlapping_acts(&mut area, false, target_in_town);
        area.st.combat.sorc.cursor.insert(0, aim);
        let ok = area.with_ctx(|ctx| {
            assert_eq!(ctx.in_town_at(aim), !target_in_town);
            assert_eq!(ctx.in_town_near(0, aim), target_in_town);
            ctx.nec_do_func(0, BONE_WALL, 5)
        });
        assert_eq!(ok, !target_in_town, "Bone Wall with target_in_town={target_in_town}");
        let walls = area.st.combat.summon.log.iter().filter(|e| matches!(e, SummonEvent::Spawn { owner: 0, .. })).count();
        assert_eq!(walls > 0, !target_in_town, "Bone Wall spawn with target_in_town={target_in_town}");

        // Bone Prison (88): places prison segments only when Act 1 target room is wilderness.
        let (mut area, _) = class_area(2, &[(BONE_PRISON, 5)], 200, &[]);
        place_in_overlapping_acts(&mut area, false, target_in_town);
        area.st.combat.sorc.cursor.insert(0, aim);
        area.with_ctx(|ctx| ctx.nec_do_func(0, BONE_PRISON, 5));
        let pieces = area.st.combat.summon.log.iter().filter(|e| matches!(e, SummonEvent::Spawn { owner: 0, .. })).count();
        assert_eq!(pieces > 0, !target_in_town, "Bone Prison pieces with target_in_town={target_in_town}");

        // Assassin sentry trap (261): ass_create_summon uses owner's act room, not act-blind room_at.
        let (mut area, _) = class_area(6, &[(CHARGED_BOLT_SENTRY, 5)], 200, &[]);
        place_in_overlapping_acts(&mut area, false, target_in_town);
        let row = shared().rules.skills[CHARGED_BOLT_SENTRY as usize];
        let sentry = area.with_ctx(|ctx| {
            assert_eq!(ctx.in_town_at(aim), !target_in_town);
            assert_eq!(ctx.in_town_near(0, aim), target_in_town);
            ctx.ass_create_summon(0, Some(aim), CHARGED_BOLT_SENTRY, 5, &row)
        });
        assert_eq!(sentry.is_some(), !target_in_town, "Sentry with target_in_town={target_in_town}");

        // Barbarian Leap Attack (143): find_teleport_position uses caster's act room for LOS and town.
        let (mut area, _) = class_area(4, &[(LEAP_ATTACK, 5)], 200, &[]);
        place_in_overlapping_acts(&mut area, false, target_in_town);
        area.st.combat.sorc.cursor.insert(0, aim);
        let leaped = area.with_ctx(|ctx| {
            assert_eq!(ctx.in_town_at(aim), !target_in_town);
            assert_eq!(ctx.in_town_near(0, aim), target_in_town);
            ctx.bar_start(0, LEAP_ATTACK, 5)
        });
        assert_eq!(leaped, !target_in_town, "Leap Attack with target_in_town={target_in_town}");

        // Necromancer units_in_range with 0x2000 town exclusion uses unit_in_town, not in_town_at.
        let (mut area, _) = class_area(2, &[(BONE_WALL, 1)], 200, &[(108, 100)]);
        place_in_overlapping_acts(&mut area, false, target_in_town);
        let found = area.with_ctx(|ctx| {
            assert_eq!(ctx.in_town_at(ctx.u(1).pos), !target_in_town);
            assert_eq!(ctx.unit_in_town(1), target_in_town);
            ctx.units_in_range(0, aim, 6, 0x2000 | 0x0583, Some(0))
        });
        assert_eq!(found.contains(&1), !target_in_town, "units_in_range with target_in_town={target_in_town}");

        // Guided missile town expiry checks flight.room rather than act-blind coordinates.
        let (mut area, _) = class_area(2, &[(BONE_WALL, 1)], 200, &[]);
        place_in_overlapping_acts(&mut area, false, target_in_town);
        let missile_row = shared().rules.missiles[86].clone();
        let guid = area.with_ctx(|ctx| {
            let args = super::skill_sor::missile_args(86, 22, 1, Some((100, 100)), aim);
            let guid = ctx.creating_missile(0, &args).expect("guided missile");
            let flight = ctx.st.combat.flights.get_mut(&guid).unwrap();
            flight.fixed = ((aim.0 as u32) << 16, (aim.1 as u32) << 16);
            flight.room = Some(2);
            ctx.guided_missile(guid, &missile_row);
            guid
        });
        assert_eq!(
            area.st.combat.flights.contains_key(&guid),
            !target_in_town,
            "guided_missile with target_in_town={target_in_town}",
        );
    }
}

#[test]
fn target_or_cursor_falls_back_for_departed_targets_and_preserves_registered_corpses() {
    let mut second = placed_archer();
    second.client_no = 1;
    second.guid = ARCHER_GUID + 1;
    let mut second_spec = archer_spec();
    second_spec.client = 1;
    let game = Game { clients: vec![placed_archer(), second], ..Game::default() };
    let spawns = [
        SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None },
        SpawnSpec { guid: ZOMBIE_GUID + 1, x: 106, y: 102, seed: (3, 4), room: 0, class: None, creation_level: None },
    ];
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec(), second_spec], &spawns);
    let (p0, p1, live_mon, corpse) = (0, 1, 2, 3);
    area.st.units[p1 as usize].pos = (108, 104);
    assert_eq!(area.st.units[p1 as usize].kind, UNIT_PLAYER);
    assert_eq!(area.st.units[live_mon as usize].pos, (104, 100));
    assert_eq!(area.st.units[corpse as usize].pos, (106, 102));

    let cursor = (112, 105);
    area.st.combat.sorc.cursor.insert(p0, cursor);
    area.st.units[corpse as usize].mode = mode::DEAD;
    area.st.units[corpse as usize].set(stat::HITPOINTS, 0);

    area.with_ctx(|ctx| {
        // Live monster target resolves to the monster's position.
        ctx.um(p0).target = Some(live_mon);
        assert_eq!(ctx.target_or_cursor(p0), (104, 100));

        // Self-target falls back to the saved cast point.
        ctx.um(p0).target = Some(p0);
        assert_eq!(ctx.target_or_cursor(p0), cursor);

        // Freed monster target falls back to the saved cast point.
        ctx.st.combat.summon.freed.insert(live_mon);
        ctx.um(p0).target = Some(live_mon);
        assert_eq!(ctx.target_or_cursor(p0), cursor);

        // Registered dead corpse target is still resolved to the corpse's position.
        ctx.um(p0).target = Some(corpse);
        assert_eq!(ctx.target_or_cursor(p0), (106, 102));

        // Freed corpse falls back to the saved cast point.
        ctx.st.combat.summon.freed.insert(corpse);
        assert_eq!(ctx.target_or_cursor(p0), cursor);

        // Live player target resolves to that player's position.
        ctx.um(p0).target = Some(p1);
        assert_eq!(ctx.target_or_cursor(p0), (108, 104));
    });

    // Departed player falls back to the saved cast point, including for AreaSource::TargetOrCursor.
    area.remove_player(1);
    let mut visited = Vec::new();
    area.with_ctx(|ctx| {
        assert_eq!(ctx.target_or_cursor(p0), cursor);
        // Move p0 near the cursor so an area effect centered at cursor hits a nearby unit there
        // rather than at the departed player's old cell.
        ctx.um(p0).pos = cursor;
        ctx.apply_area_effect_from(AreaSource::TargetOrCursor(p0), 2, 0x0081, false, |_, id| {
            visited.push(id);
            true
        });
    });
    assert!(visited.contains(&p0));
    assert!(!visited.contains(&p1));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departed_target_bone_wall_falls_back_to_cursor_while_corpse_explosion_keeps_registered_corpse() {
    // Bone Wall with a departed target unit places the wall at the saved cast point.
    let (mut area, _) = class_area(2, &[(BONE_WALL, 5)], 200, &[(104, 100)]);
    let cursor = (112, 100);
    area.st.combat.sorc.cursor.insert(0, cursor);
    area.st.units[0].target = Some(1);
    area.st.combat.summon.freed.insert(1);
    assert!(area.with_ctx(|ctx| ctx.nec_do_func(0, BONE_WALL, 5)));
    let wall_pos = area.st.combat.summon.log.iter().find_map(|e| match e {
        SummonEvent::Spawn { owner: 0, at, .. } => Some(*at),
        _ => None,
    });
    assert_eq!(wall_pos, Some(cursor));

    // Corpse Explosion still detonates a registered dead monster corpse.
    let (mut area, _) = class_area(
        2,
        &[(CORPSE_EXPLOSION, 5)],
        200,
        &[(104, 100), (105, 100)],
    );
    area.st.units[1].mode = mode::DEAD;
    area.st.units[1].set(stat::HITPOINTS, 0);
    area.st.units[0].target = Some(1);
    let bystander_hp = area.st.units[2].stat(stat::HITPOINTS);
    assert!(area.with_ctx(|ctx| {
        assert_eq!(ctx.target_or_cursor(0), (104, 100));
        ctx.nec_do_func(0, CORPSE_EXPLOSION, 5)
    }));
    assert!(area.st.units[1].state(super::skill_bar::STATE_CORPSE_NODRAW));
    assert!(area.st.units[2].stat(stat::HITPOINTS) < bystander_hp);
}
