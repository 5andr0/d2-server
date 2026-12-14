//! Barbarian skill mechanics and multiplayer encounters.

use super::*;
use skill_bar::{BarbEvent, POTION_CODES};

#[path = "live_ai/warcry_tests.rs"]
mod warcry_ai;

#[test]
fn skill_stop_reaches_only_room_observers_after_mode_before_state() {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut near = archer_client(0xFFFF, 0).client;
    near.room = Some(2);
    near.adjacent_rooms = vec![2, 1];
    let mut caster = observer_client(0xFFFF).client;
    caster.room = Some(1);
    let mut far = archer_client(0xFFFF, 0).client;
    far.client_no = 3;
    far.guid = 3;
    far.room = Some(3);
    let mut game = Game { clients: vec![near, caster, far], ..Game::default() };
    let players = [archer_spec(), observer_spec(), PlayerSpec { client: 2, ..archer_spec() }];
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &players, &[]);
    area.st.combat.rules = Some(CombatRules::default());
    area.with_ctx(|ctx| ctx.set_state(1, skill_bar::STATE_SKILL_MOVE, true));
    area.clear_update_data();
    area.st.units[1].do_update = true;
    area.with_ctx(|ctx| ctx.unit_queue_0xa5(1, 151));
    assert!(!area.st.units[1].state(skill_bar::STATE_SKILL_MOVE));
    assert!(area.st.combat.direct.is_empty());

    area.link_dirty_units(&mut game);
    for recipient in 0..game.clients.len() {
        area.send_unit_updates(&mut game, recipient, (0, 0), &mut |_, _, _, _| Vec::new());
    }
    let stop = ServerMessage::QueueSkillStop(s2c::QueueSkillStop { unit_type: 0, unit_id: OBSERVER_GUID, skill: 151 });
    let end = ServerMessage::EndState(s2c::EndState { unit_type: 0, unit_id: OBSERVER_GUID, state: skill_bar::STATE_SKILL_MOVE as u8 });
    let idle = player_mode_packet(OBSERVER_GUID, 7, (96, 104), 0, 4 << 8, 4 << 8);
    assert_eq!(game.clients[0].queue.chain().concat(), [idle, stop.encode(), end.encode()].concat());
    assert_eq!(game.clients[1].queue.chain().concat(), [stop.encode(), end.encode()].concat());
    assert!(game.clients[2].queue.chain().is_empty());
    area.clear_update_data();
    assert!(area.st.units[1].queue.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bash_resolves_the_queued_hit_only_while_the_victim_is_registered() {
    for removed in [false, true] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(installed_combat_rules());
        area.st.combat.set_player_skill(0, 126, 1);
        area.st.units[0].class = 4;
        area.st.units[0].class_id = 4;
        area.st.units[0].seed = Seed::from_words(0, 1);
        area.st.units[0].set(cstat::MANA, 6 << 8);
        let arms = Arms { attack: shared().anim.record_or_default("BAA11HS"), weapon_anim_class: 2, ..Arms::default() };
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), 126, &arms));
        assert_eq!(area.st.units[0].combat_queue[0].target, 1);
        assert_eq!(area.st.units[0].stat(cstat::MANA), 4 << 8);
        area.st.units[1].mode = mode::DEAD;
        if removed {
            area.with_ctx(|ctx| ctx.free_unit(1));
        }
        let marker = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
        assert!(marker > area.st.frame as i32);
        area.st.frame = marker as u32;
        area.dispatch_timer_families(marker, &[TimerFamily::Player]);
        assert!(area.st.combat.do_done.contains(&0));
        assert_eq!(area.st.units[0].target, (!removed).then_some(1));
        assert_eq!(area.st.units[0].combat_queue.len(), usize::from(removed));
        assert_eq!(area.st.units[0].stat(cstat::MANA), 4 << 8);
        assert_eq!(area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, victim: 1, .. })), !removed);
    }
}

fn leap_attack_landing(spawns: &[SpawnSpec]) -> Area {
    let game = Game { clients: vec![placed_archer()], ..Game::default() };
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    let mut area = Area::new(rules, &game, &[archer_spec()], spawns);
    let mut rows = vec![SkillRow::default(); 144];
    rows[143].srvdofunc = 78;
    area.st.combat.rules = Some(CombatRules { skills: rows.into(), ..Default::default() });
    let room = area.map().room_at(100, 100);
    area.st.units[0].path.dynamic = Some(Box::new(DynamicPath::new_player(100, 100, room, 2)));
    area.st.units[0].target = Some(1);
    area.st.combat.barb.skills.insert((0, 143), skill_bar::BarbSkill {
        params: [100, 100, UNIT_MONSTER as i32, ZOMBIE_GUID as i32],
        flags: skill_bar::sflag::LEAP_FLIGHT,
    });
    area
}

#[test]
fn point_leap_attack_advances_on_sequence_markers_and_returns_the_precise_path() {
    let mut game = Game { clients: vec![placed_archer()], ..Game::default() };
    game.clients[0].class = 4;
    game.clients[0].room = Some(0);
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
    let mut rows = vec![SkillRow::default(); 144];
    rows[143] = SkillRow {
        anim: 18, seqnum: 14, srvstfunc: 41, srvdofunc: 78,
        srvmissile: [-1; 4], delay: -1, ..Default::default()
    };
    let mut classes = vec![ClassLevel::default(); 5];
    classes[4].run_velocity = 9;
    area.st.combat.rules = Some(CombatRules { classes, skills: rows.into(), ..Default::default() });
    area.st.combat.set_player_skill(0, 143, 1);
    area.st.combat.sorc.cursor.insert(0, (106, 100));
    let mut walk = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    walk.fixed[0] -= 0x1000;
    walk.set_velocities(0x600);
    area.mirror_player_path(0, &walk);
    let arms = Arms { weapon_anim_class: 2, ..Arms::default() };
    area.with_ctx(|ctx| ctx.start_skill_hand(0, None, false, 143, &arms));

    // Row five launches without stepping. Row eleven repeats from row ten until
    // the player enters the destination cell, short of the waypoint's center.
    for frame in 1..=28 {
        area.st.frame = frame;
        area.move_units(&mut game, &mut Vec::new());
        area.dispatch_timer_families(frame as i32, &[TimerFamily::Player]);
        area.sync_players_out(&mut game);
        let path = area.take_player_combat_path(0);
        if (5..=24).contains(&frame) {
            let path = path.expect("transport or landing path");
            let steps = frame.saturating_sub(10);
            assert_eq!(path.fixed, [walk.fixed[0] + steps * 0x9000, walk.fixed[1]]);
            assert_eq!((path.target, path.points, path.point_index), ([108, 100], 1, 0));
            assert_eq!((path.velocity, path.velocity_xy), (0x900, [0x9000, 0]));
            assert_eq!(path.path_type, if frame == 24 { 7 } else { 9 });
            let vitals = game.clients[0].unit.unwrap();
            assert_eq!(vitals.position, (u32::from(path.subtile()[0]), 100));
            assert_eq!(vitals.path_sp1, Some((108, 100)));
        } else {
            assert!(path.is_none());
        }
        assert_eq!(area.st.units[0].mode, if frame < 28 { pmode::SEQUENCE } else { pmode::NEUTRAL });
    }
    let stops: Vec<_> = area.st.combat.barb.log.iter().filter_map(|event| match event {
        BarbEvent::Stop { frame, skill: 143, .. } => Some(*frame),
        _ => None,
    }).collect();
    assert_eq!(stops, [24]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leap_attack_rechecks_its_saved_victim_between_landing_and_the_strike() {
    for removed in [false, true] {
        let mut caster = placed_archer();
        caster.class = 4;
        let game = Game { clients: vec![caster], ..Game::default() };
        let spawns = [
            SpawnSpec { guid: ZOMBIE_GUID, x: 106, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None },
            SpawnSpec { guid: ZOMBIE_GUID + 1, x: 108, y: 103, seed: (3, 4), room: 1, class: None, creation_level: None },
        ];
        let mut area = Area::new(monster_rules(0, [500; 3]), &game, &[archer_spec()], &spawns);
        area.st.combat.rules = Some(installed_combat_rules());
        area.st.combat.set_player_skill(0, 143, 1);
        area.st.units[0].set(cstat::MANA, 20 << 8);
        let arms = Arms { weapon_anim_class: 2, ..Arms::default() };
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), 143, &arms));
        assert_eq!(area.st.units[0].target, Some(1));
        let marker = |area: &mut Area| {
            let due = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
            assert!(due > area.st.frame as i32);
            area.st.frame = due as u32;
            area.dispatch_timer_families(due, &[TimerFamily::Player]);
        };
        marker(&mut area);
        assert_eq!(area.st.units[0].target, None);
        assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().target_unit, None);
        for _ in 0..40 {
            if area.st.combat.barb.skills[&(0, 143)].flags & skill_bar::sflag::LEAP_LANDED != 0 {
                break;
            }
            marker(&mut area);
        }
        let landing = area.st.combat.barb.skills[&(0, 143)];
        assert_ne!(landing.flags & skill_bar::sflag::LEAP_LANDED, 0);
        assert_eq!(landing.params[3], ZOMBIE_GUID as i32);
        area.st.units[1].mode = mode::DEAD;
        if removed {
            area.with_ctx(|ctx| ctx.free_unit(1));
        }
        marker(&mut area);
        let expected = if removed { ZOMBIE_GUID + 1 } else { ZOMBIE_GUID };
        assert_eq!(area.st.combat.barb.skills[&(0, 143)].params[3], expected as i32);
        assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { func: 78, ok: true, .. })));
    }
}

#[test]
fn leap_attack_keeps_a_dying_target_until_removal() {
    for (removed, x, expected) in [(false, 109, ZOMBIE_GUID), (true, 102, ZOMBIE_GUID + 1)] {
        let spawns = [
            SpawnSpec { guid: ZOMBIE_GUID, x, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None },
            SpawnSpec { guid: ZOMBIE_GUID + 1, x: 100, y: 103, seed: (3, 4), room: 1, class: None, creation_level: None },
        ];
        let mut area = leap_attack_landing(&spawns);
        area.st.units[1].mode = mode::DEATH;
        area.with_ctx(|ctx| {
            if removed {
                ctx.free_unit(1);
            }
            ctx.bar_do(0, 143, 1);
        });
        let landing = area.st.combat.barb.skills[&(0, 143)];
        assert_ne!(landing.flags & skill_bar::sflag::LEAP_LANDED, 0);
        assert_eq!(landing.params, [100, 100, UNIT_MONSTER as i32, expected as i32]);
    }
}

#[test]
fn leap_attack_replacement_requires_melee_reach_and_a_clear_line() {
    // The first replacement is inside the search radius but beyond unarmed reach.
    // The second is close enough even when a barrier blocks the line to it.
    let spawns = [(97, 100), (104, 100), (100, 103), (100, 97)].into_iter().enumerate()
        .map(|(i, (x, y))| SpawnSpec {
            guid: ZOMBIE_GUID + i as u32, x, y, seed: (1, 2), room: 1, class: None, creation_level: None,
        }).collect::<Vec<_>>();
    for (blocked, count, expected) in [(false, 4, Some(2)), (true, 4, Some(3)), (true, 3, None)] {
        let mut area = leap_attack_landing(&spawns[..count]);
        if blocked {
            let room = area.map().room_at(100, 100);
            area.st.map.add_width(room, 100, 101, 1, crate::path::COLLIDE_MISSILE_BARRIER);
        }
        area.with_ctx(|ctx| {
            ctx.free_unit(1);
            ctx.bar_do(0, 143, 1);
        });
        let landing = area.st.combat.barb.skills[&(0, 143)];
        assert_ne!(landing.flags & skill_bar::sflag::LEAP_LANDED, 0);
        match expected {
            Some(offset) => assert_eq!(landing.params, [100, 100, UNIT_MONSTER as i32, (ZOMBIE_GUID + offset) as i32]),
            None => assert_eq!(landing.params[2], 6),
        }
    }
}

/// Prints the installed Barbarian skill rows (126..=155) and their missiles.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_barbarian_rows() {
    let rules = &shared().rules;
    let mut missiles = std::collections::BTreeSet::new();
    for id in 126..=155usize {
        let s = &rules.skills[id];
        println!("skill {id} {s:?}");
        missiles.extend(s.srvmissile.iter().filter(|&&m| m >= 0).map(|&m| m as usize));
    }
    for m in missiles {
        println!("missile {m} {:?}", rules.missiles[m]);
    }
    for (id, s) in rules.skills.iter().enumerate() {
        if s.anim == 18 {
            println!("sequence skill {id} seqnum {}", s.seqnum);
        }
    }
}

// CPU checks for skill formulas.

/// Potion rolls below Param[2] give mana, below Param[2] + Param[3] give rejuvenation and otherwise
/// give healing. Select row `act + difficulty * 5` for acts 0 through 4.
#[test]
fn barb_potion_code_vectors() {
    use skill_bar::{potion_code, potion_column};
    assert_eq!([0, 29, 30, 44, 45, 99].map(|r| potion_column(r, 30, 15)), [1, 1, 2, 2, 0, 0]);
    assert_eq!(potion_code(0, 0, 0), Some(*b"hp2 "));
    assert_eq!(potion_code(0, 0, 1), Some(*b"mp2 "));
    assert_eq!(potion_code(0, 0, 2), Some(*b"rvs "));
    assert_eq!(potion_code(1, 1, 1), Some(*b"mp5 "));
    assert_eq!(potion_code(3, 0, 2), Some(*b"rvl "));
    assert_eq!(potion_code(4, 2, 0), Some(*b"hp5 "));
    assert_eq!(potion_code(5, 0, 0), None);
    assert_eq!(potion_code(-1, 0, 0), None);
    assert_eq!(POTION_CODES.len(), 15);
}

/// Find Item uses the last matching tier in the four parameter bands, defaulting to tier 1.
#[test]
fn barb_find_item_tier_vectors() {
    use skill_bar::find_item_tier;
    let p = [5, 60, 30, 5];
    assert_eq!([0, 4, 5, 64, 65, 94, 95, 99, 100].map(|r| find_item_tier(r, &p)), [1, 1, 2, 2, 3, 3, 4, 4, 1]);
}

#[test]
fn native_whirlwind_uses_the_first_attack_marker_and_diminished_ias() {
    use skill_bar::native_whirlwind_interval as interval;

    let mut attack = AnimRecord::default_record();
    attack.frames = 13;
    attack.flags[7] = 4;
    attack.flags[9] = 1;
    assert_eq!(interval(None, 100, 0), 10);
    assert_eq!(interval(Some(&attack), 100, 0), 7);
    assert_eq!(interval(Some(&attack), 100, 60), 5);
    assert_eq!(interval(Some(&attack), 200, 0), 4);
    assert_eq!(interval(Some(&attack), 0, 0), 47);
    attack.frames = 5;
    assert_eq!(interval(Some(&attack), 100, 0), 5);
    attack.flags[0] = 1;
    assert_eq!(interval(Some(&attack), 100, 0), 0);
}

/// Classic attacks hit once. Expansion attacks start with a single swing and
/// a four-frame delay before the first possible pair.
#[test]
fn barb_whirlwind_interval_vectors() {
    use skill_bar::{weapon_attack_frames, whirlwind_hits, whirlwind_interval};
    assert_eq!(weapon_attack_frames(0, 256, 0, 0), 0x2D);
    assert_eq!(weapon_attack_frames(13, 256, 0, 0), (13 << 8) / 256);
    assert_eq!(weapon_attack_frames(16, 256, 20, 0), (16 << 8) / (120 * 256 / 100));
    let frames = [None, Some(0xB), Some(0xC), Some(0xF), Some(0x12), Some(0x14), Some(0x17), Some(0x19), Some(0x1A)];
    assert_eq!(frames.map(whirlwind_interval), [10, 4, 6, 8, 10, 12, 14, 14, 16]);
    assert_eq!(whirlwind_hits(false, 50, 0, 8, true), (1, None));
    assert_eq!(whirlwind_hits(true, 50, 0, 8, true), (1, Some(54)));
    assert_eq!(whirlwind_hits(true, 53, 54, 8, true), (0, None));
    assert_eq!(whirlwind_hits(true, 54, 54, 8, true), (2, Some(62)));
    assert_eq!(whirlwind_hits(true, 80, 54, 8, false), (1, Some(88)));
}

/// Leap clamps to range and tries adjacent cells. Teleport aims two cells beyond the target.
#[test]
fn barb_leap_point_vectors() {
    use skill_bar::{leap_attack_point, leap_candidates};
    assert_eq!(leap_candidates((100, 100), (110, 100), 20, 10), [(110, 100), (110, 98), (110, 102)]);
    assert_eq!(leap_candidates((100, 100), (130, 100), 10, 30), [(110, 100), (110, 98), (110, 102)]);
    assert_eq!(leap_candidates((100, 100), (100, 101), 10, 1), [(100, 101), (101, 101), (99, 101)]);
    assert_eq!(leap_attack_point((100, 100), (106, 100), 6), Some((108, 100)));
    assert_eq!(leap_attack_point((100, 100), (104, 104), 6), Some((105, 105)));
    assert_eq!(leap_attack_point((100, 100), (100, 100), 0), None);
}

/// Frenzy stacks cap at skill level. Damage function 7 falls back to range scaled by levels above
/// one, or zero at level zero.
#[test]
fn barb_frenzy_and_stun_vectors() {
    use skill_bar::frenzy_stacks;
    assert_eq!([(0, 3), (2, 3), (3, 3), (9, 1)].map(|(b, l)| frenzy_stacks(b, l)), [1, 3, 3, 1]);
    let mut row = SkillRow::default();
    row.param[0] = 10;
    row.param[1] = 2;
    assert_eq!([4, 1, 0].map(|l| missile_druid::skill_range(&row, l)), [16, 10, 0]);
}

/// Installed start, action, animation and sequence columns used for dispatch.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn barb_installed_dispatch_columns() {
    let rules = &shared().rules;
    let rows = [
        (126, 32, 2),
        (130, 0, 22),
        (131, 33, 69),
        (132, 40, 77),
        (133, 0, 70),
        (137, 0, 71),
        (138, 0, 68),
        (139, 32, 2),
        (140, 0, 74),
        (142, 34, 72),
        (143, 41, 78),
        (144, 32, 2),
        (146, 0, 68),
        (147, 0, 9),
        (149, 0, 68),
        (150, 33, 75),
        (151, 38, 76),
        (152, 39, 2),
        (154, 0, 68),
        (155, 0, 68),
    ];
    for (id, st, dof) in rows {
        let s = &rules.skills[id];
        assert_eq!((s.srvstfunc, s.srvdofunc), (st, dof), "skill {id}");
    }
    assert_eq!(rules.skills[142].param[..4], [5, 60, 30, 5]);
    for (id, seq) in [(133, 11), (147, 11), (132, 13), (143, 14), (140, 15), (151, 10)] {
        assert_eq!((rules.skills[id].anim, rules.skills[id].seqnum), (18, seq), "skill {id}");
    }
}

fn dual_swing_area(skill: i32) -> Area {
    swing_area_with_rules(skill, installed_combat_rules(), false)
}

fn swing_area_with_rules(skill: i32, combat: CombatRules, native: bool) -> Area {
    let mut caster = placed_archer();
    caster.class = 4;
    let game = Game { clients: vec![caster], ..Game::default() };
    // The next GUID is within extended reach but outside ordinary melee reach.
    let spawns = [(98, 100), (104, 100), (100, 102)].into_iter().enumerate()
        .map(|(i, (x, y))| SpawnSpec {
            guid: ZOMBIE_GUID + i as u32, x, y, seed: (1, 2), room: 1, class: None, creation_level: None,
        }).collect::<Vec<_>>();
    let mut rules = monster_rules(0, [500; 3]);
    rules.states = pal_tests::installed_states().clone();
    let mut area = Area::new(rules, &game, &[archer_spec()], &spawns);
    area.st.rules.native_d2r = native;
    area.st.combat.rules = Some(combat);
    area.st.combat.set_player_skill(0, skill, 1);
    area.st.units[0].set(cstat::MANA, 100 << 8);
    area.st.units[0].seed = Seed::from_words(0, 1);
    area.with_ctx(|ctx| ctx.start_skill(0, Some(1), skill, &Arms::default()));
    assert_eq!(area.st.combat.current_skill.get(&0), Some(&skill));
    area
}

fn next_swing(area: &mut Area, marker: i32) {
    let due = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
    assert!(due > area.st.frame as i32);
    area.st.frame = due as u32;
    area.dispatch_timer_families(due, &[TimerFamily::Player]);
    assert_eq!(area.st.combat.seq_data[&0], marker);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dual_swings_skip_removed_targets_before_either_marker() {
    for skill in [133, 147] {
        for marker in [0, 1] {
            let mut area = dual_swing_area(skill);
            if marker == 1 {
                next_swing(&mut area, 0);
                assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { ok: true, .. })));
            }
            area.with_ctx(|ctx| ctx.free_unit(1));
            let seed = area.st.units[0].seed.clone();
            let mana = area.st.units[0].stat(cstat::MANA);
            next_swing(&mut area, marker);
            assert_eq!(area.st.units[0].target, None);
            assert_eq!(area.st.units[0].seed, seed);
            assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
            assert!(!area.st.combat.do_done.contains(&0));
            assert!(!area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Frenzy { .. })));
            assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { ok: false, .. })));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dual_swings_cycle_from_a_registered_dead_target_at_the_second_marker() {
    for skill in [133, 147] {
        for replacement in [true, false] {
            let mut area = dual_swing_area(skill);
            next_swing(&mut area, 0);
            assert_eq!(area.st.units[0].target, Some(1));
            let mana = area.st.units[0].stat(cstat::MANA);
            area.st.units[1].mode = mode::DEAD;
            if !replacement {
                area.with_ctx(|ctx| ctx.free_unit(3));
            }
            next_swing(&mut area, 1);
            assert!(area.st.combat.do_done.contains(&0));
            assert_eq!(area.st.units[0].target, Some(if replacement { 3 } else { 1 }));
            assert_eq!(area.st.units[0].stat(cstat::MANA) < mana, replacement);
            assert_eq!(area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Frenzy { stacks: 1, .. })), skill == 147);
            assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { ok, .. }) if *ok == replacement));
        }
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_double_swing_retargets_on_the_second_timer_and_cleans_up() {
    const SWING: i32 = 133;
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        for (remove, expected) in [(0, Some(2)), (1, Some(2)), (2, Some(3)), (3, None)] {
            let mut area = swing_area_with_rules(SWING, rules.clone(), true);
            let rate = area.st.units[0].stat(stat::ATTACKRATE);
            next_swing(&mut area, 0);
            assert_eq!(area.st.units[0].target, Some(1));
            assert!(!area.st.combat.do_done.contains(&0));
            for id in 1..=remove {
                area.with_ctx(|ctx| ctx.free_unit(id));
            }
            next_swing(&mut area, 1);
            assert!(area.st.combat.do_done.contains(&0));
            assert_eq!(area.st.units[0].target, expected);
            assert!(matches!(area.st.combat.barb.log.last(), Some(BarbEvent::Skill { func: 70, ok, .. }) if *ok == expected.is_some()));
            assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), rate);
            let end = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM);
            assert!(end > area.st.frame as i32);
            area.st.frame = end as u32;
            area.dispatch_timer_families(end, &[TimerFamily::Player]);
            assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), rate - 50);
        }

        let mut lost = swing_area_with_rules(SWING, rules.clone(), true);
        lost.with_ctx(|ctx| ctx.free_unit(1));
        next_swing(&mut lost, 0);
        assert_eq!(lost.st.units[0].target, None);
        assert!(!lost.st.combat.do_done.contains(&0));
        next_swing(&mut lost, 1);
        assert_eq!(lost.st.units[0].target, Some(2));

        let mut wrap = swing_area_with_rules(SWING, rules.clone(), true);
        wrap.with_ctx(|ctx| ctx.start_skill(0, Some(3), SWING, &Arms::default()));
        next_swing(&mut wrap, 0);
        assert_eq!(wrap.st.units[0].target, Some(3));
        next_swing(&mut wrap, 1);
        assert_eq!(wrap.st.units[0].target, Some(1));

        let mut area = swing_area_with_rules(SWING, rules, true);
        let rate = area.st.units[0].stat(stat::ATTACKRATE);
        area.with_ctx(|ctx| {
            for id in [391, 392] {
                assert!(!ctx.native_double_swing(&ctx.skill_row(id)));
            }
            ctx.barb_idle(0);
            let mut foreign = StatList::new(4, 0, ctx.u(1).kind, ctx.u(1).guid);
            foreign.skill = SWING as u32;
            ctx.um(0).states.attach(foreign);
            assert!(ctx.bar_start(0, SWING, 1));
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), rate);
            ctx.um(0).room = Some(0);
            ctx.st.map.rooms[0].town = true;
            ctx.start_skill(0, Some(1), SWING, &Arms::default());
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), rate - 50);
        });
        assert!(!area.st.combat.current_skill.contains_key(&0));
        assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE), 0);
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_double_swing_applies_the_rate_once_before_the_first_marker() {
    const SWING: i32 = 133;
    let check = |rules: CombatRules, native: bool| {
        let mut area = area_with_zombie();
        area.st.rules.native_d2r = native;
        area.st.combat.rules = Some(rules);
        area.st.combat.set_player_skill(0, SWING, 1);
        area.st.units[0].set(cstat::MANA, 100 << 8);
        area.with_ctx(|ctx| {
            let arms = Arms::default();
            let row = ctx.skill_row(SWING);
            assert_eq!((row.srvstfunc, row.srvdofunc), (if native { 68 } else { 0 }, 70));
            let base = ctx.u(0).stat(stat::ATTACKRATE);
            let rate = ctx.skill_attack_rate(0, SWING, &arms);
            let bonus = if native { 50 } else { 0 };
            ctx.start_skill_hand(0, Some(1), true, SWING, &arms);
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), base + bonus);
            assert_eq!(ctx.u(0).anim.seq.as_ref().unwrap().speed, anim::player_attack_speed(&arms.sequence, rate + bonus - 30));
            ctx.player_mode_event(0, 1, 0);
            assert!(ctx.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Skill { func: 70, ok: true, .. })));
            if native {
                assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), base + bonus);
                assert!(ctx.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Skill { func: 68, ok: true, .. })));
            }
            ctx.barb_idle(0);
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), base);
        });
    };
    check(shared().rules.clone(), false);
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        check(rules, true);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn double_throw_releases_the_active_arms_missile_after_target_loss() {
    use super::inventory_moves::{equipped, loot_area};

    for primary in [0, 1] {
        let (mut area, ids) = loot_area(&[
            (b"jav ", |item| {
                equipped(4)(item);
                item.set(cstat::QUANTITY, 20);
            }),
            (b"tax ", |item| {
                equipped(5)(item);
                item.set(cstat::QUANTITY, 20);
            }),
        ]);
        let caster = &mut area.st.units[0];
        caster.class = 4;
        caster.class_id = 4;
        caster.set(stat::STRENGTH, 40);
        caster.set(stat::DEXTERITY, 50);
        caster.set(cstat::MANA, 6 << 8);
        caster.path.walk_target = [108, 97];
        area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = Some(ids[primary]);
        item_bridge::sync_arms(&mut area.st, 0);
        area.st.combat.set_player_skill(0, 140, 1);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), 140, &arms));
        for marker in 0..2 {
            if marker == 1 {
                area.with_ctx(|ctx| ctx.free_unit(1));
            }
            let due = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
            assert!(due > area.st.frame as i32);
            area.st.frame = due as u32;
            area.dispatch_timer_families(due, &[TimerFamily::Player]);
            let hand = primary ^ marker;
            let flight = area.st.combat.flights.values().nth(marker).unwrap();
            assert_eq!(flight.missile, [1, 35][hand]);
            assert_eq!(flight.sp1, [(102, 100), (108, 97)][marker]);
            let items = &area.st.loot.as_mut().unwrap().inventory(0).items;
            assert_eq!(items[hand].stat(cstat::QUANTITY), 19);
        }
    }
}

/// Each mastery and passive grants a nonzero stat at level 1. Weapon masteries use the item type as
/// their stat layer.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn barb_masteries_set_their_stats() {
    let passives = [127, 128, 129, 134, 135, 136, 141, 145, 148, 153];
    let mut area = area_with_zombie();
    let rules = shared().rules.clone();
    area.st.combat.rules = Some(rules.clone());
    area.st.combat.skill_levels.insert(0, passives.iter().map(|&s| (s, 1)).collect());
    let unported = skill_cast::apply_passive_skills(&mut area.st, 0);
    let mut fails = Vec::new();
    for id in passives {
        let row = &rules.skills[id as usize];
        let stats: Vec<i32> = row.passivestat.iter().copied().filter(|&s| s >= 0).collect();
        if stats.is_empty() {
            fails.push(format!("skill {id}: no passivestat"));
        }
        for s in stats {
            let key = if row.passiveitype > 0 { layer(row.passiveitype, s as u32) } else { s as u32 };
            let value = area.st.units[0].stat(key);
            println!("skill {id} passivestat {s} = {value}");
            if value == 0 {
                fails.push(format!("skill {id}: stat {s} is 0"));
            }
        }
    }
    assert!(fails.is_empty(), "{fails:?} unported {unported:?}");
}

// ---- TCP: a scripted Barbarian, a partied idle observer, the zombie ----

#[derive(Clone, Copy, Debug)]
enum Step {
    /// 0x3C: the skill on the left hand.
    Select(u16),
    /// 0x06 on the zombie.
    Unit,
    /// 0x05 at a point.
    At(i32, i32),
    /// Frames without a command.
    Wait(u32),
}

#[derive(Clone, Copy, Debug, Default)]
enum Gear {
    #[default]
    Hands,
    /// One hand axe.
    Axe,
    /// Hand axes in both hands.
    TwoAxes,
    /// Throwing axes in both hands.
    ThrowingAxes,
}

struct BarbRun {
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

const BARB: UnitId = 0;
const OBSERVER: UnitId = 1;
const ZOMBIE: UnitId = 2;

/// The Barbarian starts at (100, 100) with 500 mana and a party observer at (96, 104). Commands
/// start at frame 90. The zombie uses installed flags and mode data so corpse skills and fear can
/// apply.
fn barb_run(steps: &[Step], levels: &[(i32, i32)], zombie: (i32, i32), hp: i16, gear: Gear) -> BarbRun {
    let mut config = mobile_encounter(hp);
    config.rules.states = installed_states().clone();
    config.spawns[0].x = zombie.0;
    config.spawns[0].y = zombie.1;
    super::pal_tests::apply_installed_zombie_flags(&mut config.rules.class);
    let client = &mut config.clients[0].client;
    client.class = 4;
    client.char_name = b"Barb".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = 500 << 8;
    unit.max_mana = 500 << 8;
    let mut script = logon(4, b"Barb");
    let mut frame = 90;
    for step in steps {
        match *step {
            Step::Select(skill) => {
                config.commands.push((frame, Command::SelectSkill { client: 0 }));
                script.push(0x3C);
                script.extend(skill.to_le_bytes());
                script.extend(0x8000u16.to_le_bytes());
                script.extend(u32::MAX.to_le_bytes());
                frame += 3;
            }
            Step::Unit => {
                config.commands.push((frame, Command::LeftSkillOnUnit { client: 0 }));
                script.push(0x06);
                script.extend(1u32.to_le_bytes());
                script.extend(ZOMBIE_GUID.to_le_bytes());
                frame += 40;
            }
            Step::At(x, y) => {
                config.commands.push((frame, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
                frame += 40;
            }
            Step::Wait(n) => frame += n,
        }
    }
    config.frames = frame + 60;
    let levels: BTreeMap<i32, i32> = levels.iter().copied().collect();
    let (_, observer, report) = serve_script(config, script, move |area| {
        equip_mobile_player(area, match gear {
            Gear::Hands => &[],
            Gear::Axe => &[b"hax "],
            Gear::TwoAxes => &[b"hax ", b"hax "],
            Gear::ThrowingAxes => &[b"tax ", b"tax "],
        });
        area.st.combat.skill_levels.insert(0, levels);
        // The Blood Moor (act 1).
        area.st.combat.level_id = 2;
    });
    BarbRun { observer: packets(&observer), report }
}

fn installed_states() -> &'static StateRules {
    static STATES: std::sync::OnceLock<StateRules> = std::sync::OnceLock::new();
    STATES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
        let (states, cost) = (read(crate::monster::states::STATES_MEMBER), read(crate::monster::states::ITEMSTATCOST_MEMBER));
        StateRules::parse(&states, &cost).unwrap()
    })
}

/// A 0xA7 / 0xA8 state set of the unit on the observer's stream.
fn state_sent(run: &BarbRun, unit_type: u8, guid: u32, state: u32) -> bool {
    run.observer.iter().any(|p| {
        p.len() >= 7
            && p[1] == unit_type
            && p[2..6] == guid.to_le_bytes()
            && ((p[0] == 0xA7 && u32::from(p[6]) == state) || (p[0] == 0xA8 && p.len() > 7 && u32::from(p[7]) == state))
    })
}

fn barb(run: &BarbRun, pick: impl Fn(&BarbEvent) -> bool) -> usize {
    run.report.barb.iter().filter(|e| pick(e)).count()
}

fn func_ok(run: &BarbRun, func: i32) -> usize {
    barb(run, |e| matches!(e, BarbEvent::Skill { func: f, ok: true, .. } if *f == func))
}

/// The observer's 0xA5 for the Barbarian and skill.
fn stops(run: &BarbRun, skill: u16) -> usize {
    let mut wire = vec![0xA5, 0];
    wire.extend(ARCHER_GUID.to_le_bytes());
    wire.extend(skill.to_le_bytes());
    run.observer.iter().filter(|p| p.as_slice() == wire.as_slice()).count()
}

fn barb_hits(run: &BarbRun) -> usize {
    run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker: BARB, victim: ZOMBIE, .. })).count()
}

fn killed(run: &BarbRun) -> bool {
    run.report.events.iter().any(|e| matches!(e, Event::Kill { victim: ZOMBIE, .. }))
}

/// The Barbarian's skill path positions (`BarbEvent::Move`) and the client track: no step
/// larger than one cell per axis per frame (no teleport), and the client's last position is
/// the area's last (no drift).
fn path_check(run: &BarbRun) -> Result<(i32, i32), String> {
    let moves: Vec<(u32, (i32, i32))> = run.report.barb.iter().filter_map(|e| if let BarbEvent::Move { frame, unit: BARB, pos } = e { Some((*frame, *pos)) } else { None }).collect();
    if moves.is_empty() {
        return Err("no skill path movement".into());
    }
    let mut last = (100, 100);
    for &(frame, pos) in &moves {
        if (pos.0 - last.0).abs() > 1 || (pos.1 - last.1).abs() > 1 {
            return Err(format!("jump {last:?} -> {pos:?} at frame {frame}: {moves:?}"));
        }
        last = pos;
    }
    let track: Vec<(u32, (i32, i32))> = run.report.tracks.iter().filter(|t| t.1 == 0).map(|t| (t.0, (t.2.0 as i32, t.2.1 as i32))).collect();
    let mut prev = (100, 100);
    for &(frame, pos) in &track {
        if (pos.0 - prev.0).abs() > 2 || (pos.1 - prev.1).abs() > 2 {
            return Err(format!("client track jump {prev:?} -> {pos:?} at frame {frame}: {track:?}"));
        }
        prev = pos;
    }
    if prev != last {
        return Err(format!("client ends at {prev:?}, the area at {last:?}: {track:?}"));
    }
    Ok(last)
}

/// Check strikes, stacking and warcries on the Barbarian, party observer and zombie. Corpse skills
/// prevent reselection. Double Throw launches both axes. Whirlwind and leaps keep the client and
/// server positions synchronized and send 0xA5.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn barbarian_skills_on_a_live_zombie() {
    use Step::{At, Select, Unit, Wait};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |skill: u16, ok: bool, what: &str, run: &BarbRun| {
        if !ok {
            let unported: Vec<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            let modes: Vec<(u32, u32)> = run.report.events.iter().filter_map(|e| if let Event::Mode { frame, unit: 0, mode } = e { Some((*frame, *mode)) } else { None }).collect();
            fails.push(format!(
                "skill {skill}: {what}\n  barb {:?}\n  unported {unported:?}\n  modes {modes:?}\n  launches {:?}\n  states {:02x?}",
                run.report.barb.iter().take(60).collect::<Vec<_>>(),
                launches(&run.report).iter().map(|l| (l.0, l.1)).take(20).collect::<Vec<_>>(),
                run.observer.iter().filter(|p| matches!(p[0], 0xA7..=0xAA)).take(30).collect::<Vec<_>>(),
            ));
        }
    };
    let five = [Unit; 5];
    let with = |skill: u16, rest: &[Step]| -> Vec<Step> { std::iter::once(Select(skill)).chain(rest.iter().copied()).collect() };

    // The strikes on the live zombie (life 2000).
    for skill in [126u16, 139, 144, 152] {
        let row = &rules.skills[skill as usize];
        let run = barb_run(&with(skill, &five), &[(i32::from(skill), 1)], (102, 100), 2000, Gear::Axe);
        check(skill, func_ok(&run, row.srvstfunc) >= 5, "5 starts", &run);
        check(skill, barb_hits(&run) > 0, "a hit on the zombie", &run);
        if skill == 126 {
            check(skill, followed_knockback(&run.report, ZOMBIE), "Bash follows the zombie after knockback", &run);
        }
        if row.aurastate > 0 {
            check(skill, state_sent(&run, 0, ARCHER_GUID, row.aurastate as u32), &format!("aurastate {} on the wire", row.aurastate), &run);
        }
        if row.auratargetstate >= 0 {
            check(skill, state_sent(&run, 1, ZOMBIE_GUID, row.auratargetstate as u32), &format!("auratargetstate {} on the zombie", row.auratargetstate), &run);
        }
    }
    let run = barb_run(&with(133, &five), &[(133, 1)], (102, 100), 2000, Gear::TwoAxes);
    check(133, func_ok(&run, 70) >= 2, "Double Swing do 70", &run);
    check(133, barb_hits(&run) > 0, "a hit on the zombie", &run);
    let run = barb_run(&with(147, &five), &[(147, 3)], (102, 100), 2000, Gear::TwoAxes);
    check(147, func_ok(&run, 9) >= 2, "Frenzy do 9", &run);
    check(147, barb(&run, |e| matches!(e, BarbEvent::Frenzy { stacks, .. } if *stacks >= 1)) > 0, "a Frenzy stack", &run);
    check(147, state_sent(&run, 0, ARCHER_GUID, rules.skills[147].aurastate as u32), "the Frenzy state", &run);

    // The warcries at the Barbarian's cell.
    for skill in [138u16, 149, 155] {
        let state = rules.skills[skill as usize].aurastate as u32;
        let run = barb_run(&with(skill, &[At(100, 100)]), &[(i32::from(skill), 1)], (106, 100), 2000, Gear::Hands);
        check(skill, func_ok(&run, 68) == 1, "do 68", &run);
        check(skill, barb(&run, |e| matches!(e, BarbEvent::Buff { unit: BARB, state: s, .. } if *s == state)) > 0, "the caster's buff", &run);
        check(skill, barb(&run, |e| matches!(e, BarbEvent::Buff { unit: OBSERVER, caster: BARB, state: s, .. } if *s == state)) > 0, "the partied observer's buff", &run);
        check(skill, barb(&run, |e| matches!(e, BarbEvent::Buff { unit: ZOMBIE, .. })) == 0, "no buff on the zombie", &run);
        check(skill, state_sent(&run, 0, ARCHER_GUID, state), &format!("state {state} of the Barbarian on the wire"), &run);
        check(skill, state_sent(&run, 0, OBSERVER_GUID, state), &format!("state {state} of the observer on the wire"), &run);
    }
    let run = barb_run(&with(146, &[At(100, 100)]), &[(146, 1)], (104, 100), 2000, Gear::Hands);
    let cry = rules.skills[146].auratargetstate as u32;
    check(146, barb(&run, |e| matches!(e, BarbEvent::Buff { unit: ZOMBIE, state, .. } if *state == cry)) > 0, "Battle Cry on the zombie", &run);
    check(146, state_sent(&run, 1, ZOMBIE_GUID, cry), "Battle Cry state on the wire", &run);
    let run = barb_run(&with(154, &[At(100, 100)]), &[(154, 1)], (104, 100), 2000, Gear::Hands);
    check(154, func_ok(&run, 68) == 1, "do 68", &run);
    check(154, barb_hits(&run) > 0, "War Cry hits the zombie", &run);
    let run = barb_run(&with(130, &[At(100, 100)]), &[(130, 5)], (104, 100), 2000, Gear::Hands);
    check(130, barb(&run, |e| matches!(e, BarbEvent::Terror { victim: ZOMBIE, frames, .. } if *frames > 0)) > 0, "Howl terrorizes the zombie", &run);
    check(130, state_sent(&run, 1, ZOMBIE_GUID, skill_bar::STATE_TERROR), "the terror state on the wire", &run);
    let run = barb_run(&with(137, &[At(100, 100)]), &[(137, 1)], (104, 100), 2000, Gear::Hands);
    let taunt = rules.skills[137].auratargetstate as u32;
    check(137, barb(&run, |e| matches!(e, BarbEvent::Taunt { victim: ZOMBIE, caster: BARB, .. })) == 1, "Taunt on the zombie", &run);
    check(137, state_sent(&run, 1, ZOMBIE_GUID, taunt), "the taunt state on the wire", &run);

    // The corpse skills: Bash kills the zombie (life 1), then the skill on the corpse.
    let kill = [Select(126), Unit, Unit, Unit, Unit, Wait(40)];
    for (skill, func) in [(131u16, 69), (142, 72), (150, 75)] {
        let steps: Vec<Step> = kill.iter().copied().chain([Select(skill), Unit]).collect();
        let run = barb_run(&steps, &[(126, 1), (i32::from(skill), 20)], (102, 100), 1, Gear::Axe);
        check(skill, killed(&run), "Bash kills the zombie", &run);
        check(skill, barb(&run, |e| matches!(e, BarbEvent::Skill { func: f, .. } if *f == func)) == 1, &format!("do {func} on the corpse"), &run);
        check(skill, state_sent(&run, 1, ZOMBIE_GUID, skill_bar::STATE_CORPSE_NOSELECT), "corpse_noselect on the wire", &run);
        if skill == 150 {
            check(skill, barb(&run, |e| matches!(e, BarbEvent::GrimWard { corpse: ZOMBIE, .. })) == 1, "the totem", &run);
            check(skill, state_sent(&run, 1, ZOMBIE_GUID, skill_bar::STATE_CORPSE_NODRAW), "corpse_nodraw on the wire", &run);
        }
    }

    // Double Throw with throwing axes.
    let run = barb_run(&with(140, &[Unit, Unit, Unit]), &[(140, 1)], (106, 100), 2000, Gear::ThrowingAxes);
    check(140, func_ok(&run, 74) >= 2, "do 74", &run);
    check(140, !launches(&run.report).is_empty(), "the axes fly", &run);

    // Whirlwind past the zombie (off the line), Leap, Leap Attack.
    let run = barb_run(&with(151, &[At(112, 100)]), &[(151, 1)], (106, 102), 2000, Gear::TwoAxes);
    check(151, func_ok(&run, 38) == 1, "st 38", &run);
    match path_check(&run) {
        Ok(end) => check(151, (end.0 - 112).abs() <= 1 && (end.1 - 100).abs() <= 1, &format!("ends at {end:?}"), &run),
        Err(why) => check(151, false, &why, &run),
    }
    check(151, barb(&run, |e| matches!(e, BarbEvent::Whirl { victim: ZOMBIE, .. })) > 0, "a whirl on the zombie", &run);
    check(151, stops(&run, 151) >= 1, "0xA5", &run);
    let run = barb_run(&with(132, &[At(106, 104)]), &[(132, 1)], (110, 96), 2000, Gear::Hands);
    check(132, func_ok(&run, 40) == 1, "st 40", &run);
    let land = run.report.barb.iter().find_map(|e| if let BarbEvent::Land { pos, .. } = e { Some(*pos) } else { None });
    check(132, land.is_some(), "a landing", &run);
    match path_check(&run) {
        Ok(end) => check(132, Some(end) == land, &format!("ends at {end:?}, landed {land:?}"), &run),
        Err(why) => check(132, false, &why, &run),
    }
    check(132, stops(&run, 132) >= 1, "0xA5", &run);
    let run = barb_run(&with(143, &[Unit]), &[(143, 1)], (106, 100), 2000, Gear::Axe);
    check(143, func_ok(&run, 41) == 1, "st 41", &run);
    check(143, barb(&run, |e| matches!(e, BarbEvent::Land { .. })) == 1, "a landing", &run);
    if let Err(why) = path_check(&run) {
        check(143, false, &why, &run);
    }
    check(143, barb_hits(&run) > 0, "the strike after the landing", &run);
    check(143, stops(&run, 143) >= 1, "0xA5", &run);

    assert!(fails.is_empty(), "{} failing verdicts\n{}", fails.len(), fails.join("\n"));
}

fn spawn_test_missile(area: &mut Area, owner: UnitId, missile: usize, skill: i32, level: i32, origin: (i32, i32), aim: (i32, i32)) -> u32 {
    area.with_ctx(|ctx| {
        ctx.creating_missile(owner, &MissileArgs {
            id: missile,
            skill,
            level,
            origin: Some(origin),
            aim,
            activate: None,
            flag2: false,
            quantity: -1,
            velocity: None,
            frames: None,
            sub_loop: None,
        })
        .expect("spawn test missile")
    })
}

#[test]
fn war_cry_buffs_only_allies_and_refuses_unpartied_and_neutral_units() {
    let mut caster = archer_client(1, 0).client;
    caster.room = Some(0);
    let mut ally = observer_client(1).client;
    ally.room = Some(0);
    let mut unpartied = observer_client(NO_PARTY).client;
    unpartied.client_no = 3;
    unpartied.guid = 3;
    unpartied.room = Some(0);
    let mut other_party = observer_client(2).client;
    other_party.client_no = 4;
    other_party.guid = 4;
    other_party.room = Some(0);

    let game = Game { frame: 100, clients: vec![caster, ally, unpartied, other_party], ..Default::default() };
    let players = [
        archer_spec(),
        observer_spec(),
        PlayerSpec { client: 2, ..observer_spec() },
        PlayerSpec { client: 3, ..observer_spec() },
    ];
    // 4: caster's pet, 5: ally's pet, 6: unpartied player's pet, 7: neutral monster, 8: hostile monster.
    let spawns: Vec<_> = (0..5)
        .map(|i| SpawnSpec { guid: ZOMBIE_GUID + i, x: 102 + i as i32, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None })
        .collect();
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.states.flags = vec![0; 160];
    let mut area = Area::new(rules, &game, &players, &spawns);
    let mut skills = vec![SkillRow::default(); 156];
    for (skill_id, state_id) in [(138usize, 26i32), (149, 32), (155, 51)] {
        skills[skill_id] = SkillRow { aurastate: state_id, auralencalc: 0, aurastat: [-1; 6], ..Default::default() };
    }
    let missiles = vec![MissileRow { srv_hit_func: 18, range: 10, ..Default::default() }];
    area.st.combat.rules = Some(CombatRules {
        skills: skills.into(),
        missiles: missiles.into(),
        skill_code: vec![7, 25, 0].into(),
        ..Default::default()
    });
    area.st.combat.parties.insert(0, 1);
    area.st.combat.parties.insert(1, 1);
    area.st.combat.parties.insert(3, 2);
    // Wire pet owners and neutral alignment.
    for (unit, owner_guid) in [(4usize, ARCHER_GUID), (5, OBSERVER_GUID), (6, 3)] {
        let ai = &mut area.st.units[unit].ai.as_mut().unwrap().ai;
        ai.owner_ex_guid = owner_guid;
        ai.owner_ex_type = UNIT_PLAYER;
    }
    area.st.combat.pal.alignment.insert(7, 1);

    for (skill_id, state_id) in [(138i32, 26u32), (149, 32), (155, 51)] {
        let guid = spawn_test_missile(&mut area, 0, 0, skill_id, 1, (100, 100), (102, 100));
        for target in 0..9u32 {
            let res = area.with_ctx(|ctx| ctx.bar_hit_function(guid, Some(target)));
            assert_eq!(res, Some(0), "skill {skill_id} target {target}");
        }
        let expected = [true, true, false, false, true, true, false, false, false];
        for (unit, want) in expected.into_iter().enumerate() {
            assert_eq!(area.st.units[unit].state(state_id), want, "skill {skill_id} unit {unit}");
        }
    }

    // A departed missile owner returns 1 and applies no buff.
    let guid = spawn_test_missile(&mut area, 0, 0, 149, 1, (100, 100), (102, 100));
    area.st.units[0].client = None;
    area.st.units[0].room = None;
    area.st.units[1].states.lists.clear();
    area.with_ctx(|ctx| ctx.set_state(1, 32, false));
    let res = area.with_ctx(|ctx| ctx.bar_hit_function(guid, Some(1)));
    assert_eq!(res, Some(1));
    assert!(!area.st.units[1].state(32));
}

#[test]
fn grim_ward_hit_uses_param5_for_terror_duration() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags[2] |= 1;
    rules.class.flags2 |= 1 << 9;
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    rules.class.mdt[0] |= 4;
    rules.ai.mdt[0] |= 4;
    rules.states.flags = vec![0; 160];
    let mut caster = placed_archer();
    caster.room = Some(0);
    let game = Game { frame: 100, clients: vec![caster], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &[archer_spec()], &[spawn]);
    let mut skills = vec![SkillRow::default(); 151];
    // Param[0] = base radius, Param[4] = flee distance, Param[5] = terror duration in frames.
    skills[150].param[0] = 8;
    skills[150].param[4] = 17;
    skills[150].param[5] = 83;
    let missiles = vec![MissileRow { srv_hit_func: 28, range: 10, ..Default::default() }];
    area.st.combat.rules = Some(CombatRules { skills: skills.into(), missiles: missiles.into(), ..Default::default() });

    let totem_guid = spawn_test_missile(&mut area, 0, 0, 150, 1, (100, 100), (100, 100));
    let hit_guid = spawn_test_missile(&mut area, 0, 0, 150, 1, (100, 100), (102, 100));
    area.st.combat.set_missile_target_x(hit_guid, totem_guid);

    let res = area.with_ctx(|ctx| ctx.missile_hit_function(hit_guid, Some(1)));
    assert_eq!(res, Some(1));
    assert!(area.st.units[1].state(skill_bar::STATE_TERROR));
    let idx = area.st.units[1].states.by_state(skill_bar::STATE_TERROR).unwrap();
    assert_eq!(area.st.units[1].states.lists[idx].timeout, 183);
    assert!(area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::Terror { victim: 1, frames: 83, .. })));
}

#[test]
fn whirlwind_114d_uses_active_hand_speed_and_fallbacks() {
    use skill_bar::sflag;

    let mut caster = placed_archer();
    caster.class = 4;
    caster.room = Some(0);
    let game = Game { frame: 20, clients: vec![caster], ..Default::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
    let mut skills = vec![SkillRow::default(); 152];
    skills[151] = SkillRow { srvdofunc: 76, weapsel: 2, ..Default::default() };
    area.st.combat.rules = Some(CombatRules { skills: skills.into(), ..Default::default() });
    area.st.combat.current_skill.insert(0, 151);

    let weapon = |guid, wsm, ias, types: Vec<i32>| {
        let mut stats = BTreeMap::new();
        stats.insert(93, ias);
        Equipped {
            guid,
            profile: WeaponProfile { wclass: "1HS".into(), wsm, types, ..Default::default() },
            stats,
            quality: 2,
            broken: false,
            disabled: false,
        }
    };
    let mut attack = AnimRecord::default_record();
    attack.name = *b"BAA11HS\0";
    attack.frames = 16;
    attack.speed = 256;
    // Fast right weapon: rate +30, ias +40 -> (16<<8)/(170*256/100) = 9 frames -> interval 4.
    // Slow left weapon: rate -20, ias 0 -> (16<<8)/(80*256/100) = 20 frames -> interval 12.
    let fast_right = weapon(10, -30, 40, vec![45, 46]);
    let slow_left = weapon(11, 20, 0, vec![45, 46]);
    area.st.combat.arms.insert(0, Arms {
        weapon: Some(fast_right.clone()),
        other: Some(slow_left.clone()),
        attack: attack.clone(),
        ..Default::default()
    });

    let step = |area: &mut Area, frame: u32, flags: u32, param4: i32| -> i32 {
        area.st.frame = frame;
        area.st.combat.barb.skills.insert((0, 151), skill_bar::BarbSkill {
            params: [108, 100, -1, param4],
            flags: sflag::MOVE | flags,
        });
        assert!(area.with_ctx(|ctx| ctx.bar_do(0, 151, 1)));
        area.st.combat.barb.skills[&(0, 151)].params[3]
    };

    // WHIRL_TOGGLE clear selects right hand (interval 4).
    assert_eq!(step(&mut area, 20, 0, 20), 24);
    // WHIRL_TOGGLE set selects left hand (interval 12).
    assert_eq!(step(&mut area, 24, sflag::WHIRL_TOGGLE, 24), 36);

    // Non-dual-wield classes keep their primary equipped weapon even when WHIRL_TOGGLE is set.
    area.st.units[0].class_id = 3;
    assert_eq!(step(&mut area, 36, sflag::WHIRL_TOGGLE, 36), 40);
    area.st.units[0].class_id = 4;

    // A broken right-hand weapon falls back to the usable left-hand weapon.
    area.st.combat.arms.get_mut(&0).unwrap().weapon.as_mut().unwrap().broken = true;
    assert_eq!(step(&mut area, 40, 0, 40), 52);

    // A non-weapon in the right hand (e.g. a shield) also falls back to the left-hand weapon.
    area.st.combat.arms.get_mut(&0).unwrap().weapon = Some(weapon(12, 0, 0, vec![2]));
    assert_eq!(step(&mut area, 52, 0, 52), 64);

    // With no usable weapon in either hand, Whirlwind uses the unarmed 10-frame interval.
    area.st.combat.arms.get_mut(&0).unwrap().other.as_mut().unwrap().broken = true;
    assert_eq!(step(&mut area, 64, 0, 64), 74);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn whirlwind_114d_dual_wield_uses_active_hand_cof_and_speed_on_installed_data() {
    use super::inventory_moves::{equipped, loot_area};
    use skill_bar::{sflag, weapon_attack_frames, whirlwind_interval};

    let (mut area, ids) = loot_area(&[
        (b"dgr ", |item| {
            equipped(4)(item);
            item.set(93, 40);
        }),
        (b"whm ", |item| {
            equipped(5)(item);
        }),
    ]);
    let caster = &mut area.st.units[0];
    caster.class = 4;
    caster.class_id = 4;
    caster.set(stat::STRENGTH, 100);
    caster.set(stat::DEXTERITY, 100);
    area.st.loot.as_mut().unwrap().inventory(0).primary_weapon = Some(ids[0]);
    item_bridge::sync_arms(&mut area.st, 0);
    area.st.combat.set_player_skill(0, 151, 1);
    area.st.combat.current_skill.insert(0, 151);

    let anim = &area.st.combat.player_anim.as_ref().unwrap().0;
    let right_rec = anim.record("BAA11HT").expect("BAA11HT");
    let left_rec = anim.record("BAA11HS").expect("BAA11HS");
    let arms = &area.st.combat.arms[&0];
    let right = arms.weapon.as_ref().unwrap();
    let left = arms.other.as_ref().unwrap();
    let right_interval = whirlwind_interval(Some(weapon_attack_frames(
        right_rec.frames as i32,
        right_rec.speed,
        right.stat(93),
        right.stat(stat::ATTACKRATE),
    )));
    let left_interval = whirlwind_interval(Some(weapon_attack_frames(
        left_rec.frames as i32,
        left_rec.speed,
        left.stat(93),
        left.stat(stat::ATTACKRATE),
    )));
    assert_ne!(right_interval, left_interval, "right {right_interval} left {left_interval}");

    let step = |area: &mut Area, frame: u32, flags: u32, param4: i32| -> i32 {
        area.st.frame = frame;
        area.st.combat.barb.skills.insert((0, 151), skill_bar::BarbSkill {
            params: [108, 100, -1, param4],
            flags: sflag::MOVE | flags,
        });
        assert!(area.with_ctx(|ctx| ctx.bar_do(0, 151, 1)));
        area.st.combat.barb.skills[&(0, 151)].params[3]
    };

    assert_eq!(step(&mut area, 20, 0, 20), 20 + right_interval);
    assert_eq!(step(&mut area, 40, sflag::WHIRL_TOGGLE, 40), 40 + left_interval);
}

#[test]
fn battle_cry_state_hit_enforces_target_flags_and_refreshes_target_speed() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    rules.states.flags = vec![0; 160];
    let mut caster = placed_archer();
    caster.room = Some(0);
    let mut neutral_player = observer_client(NO_PARTY).client;
    neutral_player.room = Some(0);
    let game = Game { frame: 100, clients: vec![caster, neutral_player], ..Default::default() };
    let spawns = [
        // 2: valid monster with clear LOS outside town.
        SpawnSpec { guid: ZOMBIE_GUID, x: 103, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None },
        // 3: monster behind a missile-blocking wall.
        SpawnSpec { guid: ZOMBIE_GUID + 1, x: 100, y: 105, seed: (1, 2), room: 0, class: None, creation_level: None },
        // 4: unattackable/unselectable monster.
        SpawnSpec { guid: ZOMBIE_GUID + 2, x: 102, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None },
        // 5: dead monster.
        SpawnSpec { guid: ZOMBIE_GUID + 3, x: 101, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None },
    ];
    let mut area = Area::new(rules, &game, &[archer_spec(), observer_spec()], &spawns);
    let mut skills = vec![SkillRow::default(); 147];
    skills[146] = SkillRow {
        auratargetstate: 33,
        aurafilter: 0xA783,
        auralencalc: 0,
        aurastat: [stat::ATTACKRATE as i32, -1, -1, -1, -1, -1],
        aurastatcalc: [3, -1, -1, -1, -1, -1],
        ..Default::default()
    };
    let missiles = vec![MissileRow { srv_hit_func: 21, range: 10, ..Default::default() }];
    area.st.combat.rules = Some(CombatRules {
        skills: skills.into(),
        missiles: missiles.into(),
        // Offset 0: duration 25; offset 3: attack rate -40.
        skill_code: vec![7, 25, 0, 7, (-40i8) as u8, 0].into(),
        ..Default::default()
    });
    area.st.map.add_width(Some(0), 100, 102, 1, crate::path::COLLIDE_MISSILE_BARRIER);
    area.st.combat.pal.unselectable.insert(4);
    area.st.units[5].mode = mode::DEAD;

    let guid = spawn_test_missile(&mut area, 0, 0, 146, 1, (100, 100), (103, 100));

    // Rejects unpartied non-hostile player, walled-off monster, unattackable monster, and dead monster.
    for rejected in [1u32, 3, 4, 5] {
        assert_eq!(area.with_ctx(|ctx| ctx.bar_hit_function(guid, Some(rejected))), Some(1), "target {rejected}");
        assert!(!area.st.units[rejected as usize].state(33), "target {rejected}");
    }

    // Rejects a target in town.
    area.st.map.rooms[0].town = true;
    assert_eq!(area.with_ctx(|ctx| ctx.bar_hit_function(guid, Some(2))), Some(1));
    assert!(!area.st.units[2].state(33));
    area.st.map.rooms[0].town = false;

    // Rejects when aurafilter is zero.
    std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[146].aurafilter = 0;
    assert_eq!(area.with_ctx(|ctx| ctx.bar_hit_function(guid, Some(2))), Some(1));
    assert!(!area.st.units[2].state(33));
    std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[146].aurafilter = 0xA783;

    // Valid target outside town with clear LOS gets the state, aura stats, and target anim speed refresh.
    area.st.units[2].mode = mode::ATTACK1;
    area.st.units[2].anim.record = AnimRecord { frames: 12, speed: 256, ..AnimRecord::default_record() };
    area.st.units[2].anim.speed = 256;
    area.st.units[0].anim.speed = 256;
    assert_eq!(area.with_ctx(|ctx| ctx.bar_hit_function(guid, Some(2))), Some(0));
    assert!(area.st.units[2].state(33));
    assert_eq!(area.st.units[0].anim.speed, 256);
    assert_ne!(area.st.units[2].anim.speed, 256);
}

#[test]
fn taunt_and_leap_reject_departed_targets_and_leap_checks_nearby_rooms() {
    use crate::path::{CollisionMap, RoomGrid};

    // 1. Taunt rejects a departed selected target and falls back to a live monster.
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags[2] |= 1;
    rules.class.flags2 |= 1 << 9;
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    rules.class.mdt[0] |= 4;
    rules.ai.mdt[0] |= 4;
    rules.states.flags = vec![0; 160];
    rules.states.flags[skill_nec::STATE_TAUNT as usize] |= 1 << crate::monster::states::flag::CURSE;
    let mut caster = placed_archer();
    caster.class = 4;
    caster.room = Some(0);
    let game = Game { frame: 100, clients: vec![caster], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None },
        SpawnSpec { guid: ZOMBIE_GUID + 1, x: 105, y: 100, seed: (3, 4), room: 0, class: None, creation_level: None },
    ];
    let mut area = Area::new(rules, &game, &[archer_spec()], &spawns);
    let mut skills = vec![SkillRow::default(); 144];
    skills[137] = SkillRow {
        srvdofunc: 71,
        auratargetstate: skill_nec::STATE_TAUNT as i32,
        auralencalc: 0,
        aurastat: [-1; 6],
        ..Default::default()
    };
    skills[143] = SkillRow { srvstfunc: 41, srvdofunc: 78, ..Default::default() };
    area.st.combat.rules = Some(CombatRules {
        skills: skills.into(),
        skill_code: vec![7, 20, 0].into(),
        ..Default::default()
    });
    area.st.units[0].target = Some(1);
    area.with_ctx(|ctx| {
        ctx.free_unit(1);
        assert!(ctx.bar_do(0, 137, 1));
    });
    assert!(!area.st.units[1].state(skill_nec::STATE_TAUNT));
    assert!(area.st.units[2].state(skill_nec::STATE_TAUNT));

    // 2. Leap Attack start rejects a departed target in melee position without forcing an attack.
    area.st.units[0].target = Some(1);
    area.st.combat.sorc.cursor.remove(&0);
    let started = area.with_ctx(|ctx| ctx.bar_start(0, 143, 1));
    assert!(!started);
    assert_eq!(area.st.units[0].target, None);
    assert!(!area.st.combat.barb.log.iter().any(|e| matches!(e, BarbEvent::ForceAttack { .. })));

    // 3. acquire_next_target clears a departed cached target and picks a live replacement.
    area.st.units[2].pos = (101, 100);
    area.st.units[0].target = Some(1);
    area.st.combat.barb.skills.insert((0, 143), skill_bar::BarbSkill {
        params: [100, 100, 6, -1],
        flags: skill_bar::sflag::LEAP_LANDED,
    });
    assert!(area.with_ctx(|ctx| ctx.bar_do(0, 143, 1)));
    assert_eq!(area.st.units[0].target, None);
    assert_eq!(area.st.combat.barb.skills[&(0, 143)].params[3], (ZOMBIE_GUID + 1) as i32);

    // 4. Leap start resolves only the caster's room and its listed neighbors (not distant rooms).
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(0, 0, 20, 20, false));
    map.add_room(RoomGrid::new(20, 0, 20, 20, false));
    map.add_room(RoomGrid::new(40, 0, 20, 20, false));
    map.adjacent = vec![vec![0, 1], vec![0, 1], vec![2]];
    let mut caster = placed_archer();
    caster.class = 4;
    caster.room = Some(0);
    caster.unit.as_mut().unwrap().position = (10, 10);
    let game = Game { clients: vec![caster], ..Default::default() };
    let mut leap_area = Area::with_map(crate::monster::live_tests::fixture_rules(), vec![], &game, &[archer_spec()], &[], Default::default(), map);
    leap_area.st.map_rooms = true;
    let mut leap_skills = vec![SkillRow::default(); 133];
    leap_skills[132] = SkillRow { srvstfunc: 40, srvdofunc: 77, aurarangecalc: 0, ..Default::default() };
    leap_area.st.combat.rules = Some(CombatRules {
        skills: leap_skills.into(),
        skill_code: vec![7, 60, 0].into(),
        ..Default::default()
    });
    // Adjacent room 1 succeeds when not in town.
    leap_area.st.combat.sorc.cursor.insert(0, (25, 10));
    assert!(leap_area.with_ctx(|ctx| ctx.bar_start(0, 132, 1)));
    // Non-adjacent room 2 is rejected even though coordinates are valid and within leap range.
    leap_area.st.combat.sorc.cursor.insert(0, (45, 10));
    assert!(!leap_area.with_ctx(|ctx| ctx.bar_start(0, 132, 1)));
    // Adjacent town room is rejected when the skill's town bit (bit 8) is clear.
    leap_area.st.map.rooms[1].town = true;
    leap_area.st.combat.sorc.cursor.insert(0, (25, 10));
    assert!(!leap_area.with_ctx(|ctx| ctx.bar_start(0, 132, 1)));
}
