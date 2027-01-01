//! Unit checks and TCP encounters using the live area's frame loop.
//!
//! Decode packets independently with `d2_gs::monsters` so the tests do not share the server's packet
//! writers.
//!
//! Use a deterministic fixture class for scripted encounters and installed zombie rows for the
//! data-driven case.

use std::env;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use crate::egress::{frame::Client, host::HostClient, vitals::PlayerVitals};
use d2_gs::{d2gs_messages::{ClientMessage, FrameLen, c2s, s2c_frame_len}, monsters::{self, MonsterPacket, UnitRef}};

use super::ai::{MonStatsAi, mode};
use super::anim::{self, EVENT_END_ANIM, EVENT_MODE_CHANGE};
use super::damage::Damage;
use super::encounter::{Command, EncounterHost, EncounterReport, serve_encounter};
use super::hit::apply_percent;
use super::live::{self, Event, PlayerSpec, Rules, SpawnSpec, distance_between, level_scaled};
use super::monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER, MonStatsTable};
use super::msg::{self, MonsterView};
use super::states::{
    DIFFICULTYLEVELS_MEMBER, ITEMSTATCOST_MEMBER, STATES_MEMBER, StatSend, StateRules, monster_cold_divisor,
};
use super::tables::{
    ANIMDATA_MEMBER, AnimData, AnimRecord, EXPERIENCE_MEMBER, ExperienceTable, MONLVL_MEMBER,
    MonClass, MonClassTable, MonLvl, MonLvlTable,
};
use crate::seed::Seed;

const PLAYER_GUID: u32 = 1;
const ZOMBIE_GUID: u32 = 0x20;
const HP0: i32 = 0x400 << 8;

// Unit checks.

#[test]
fn neutral_population_uses_the_class_delay_until_the_first_room_wake() {
    use crate::egress::frame::Game;
    use crate::unit_timers::TimerFamily;

    let mut game = Game { frame: 37, ..Game::default() };
    let mut area = live::Area::new(fixture_rules(), &game, &[], &[]);
    let place = |area: &mut live::Area, game: &Game, guid, x| {
        let spawn = SpawnSpec { guid, x, y: 24, seed: (0x1357_9BDF, 666), room: 0, class: None, creation_level: None };
        area.add_spawns(game, &[spawn], 1);
        area.apply_monster_traits(&[live::MonsterTraits { guid, mode: Some(mode::NEUTRAL as i32), ..Default::default() }]);
        area.with_ctx(|ctx| ctx.find_monster(guid)).unwrap()
    };
    let due = |area: &live::Area, id| area.timers.pending_frame(TimerFamily::Monster, &id, live::EVENT_AI_THINK);
    let first = place(&mut area, &game, ZOMBIE_GUID, 24);
    assert_eq!(due(&area, first), 37 + 8);

    area.game_loop(&mut game).unwrap();
    game.clients.push(Client { adjacent_rooms: vec![0], ..Client::default() });
    assert_eq!(area.prepare_room_reveal(0, 0, 1).len(), 1);
    assert_eq!(due(&area, first), 38 + 2);
    let second = place(&mut area, &game, ZOMBIE_GUID + 1, 28);
    assert_eq!(due(&area, second), 38 + 2);
}

#[test]
fn room_change_spawns_only_assign_to_clients_still_awaiting_updates() {
    use crate::egress::frame::{Game, STATE_IN_GAME};

    let viewer = |guid| {
        let mut client = host_client().client;
        client.guid = guid;
        client.room = Some(0);
        client.adjacent_rooms = vec![0];
        client.level_act = Some(0);
        client.connection_state = STATE_IN_GAME;
        client
    };
    let mut game = Game {
        clients: vec![viewer(PLAYER_GUID), viewer(PLAYER_GUID + 1)],
        appended_clients: true,
        ..Default::default()
    };
    let players = [player_spec(), PlayerSpec { client: 1, ..player_spec() }];
    let mut area = live::Area::new(fixture_rules(), &game, &players, &[]);
    let spawn = SpawnSpec {
        guid: ZOMBIE_GUID, x: 108, y: 100, room: 0, seed: (101, 666), class: None, creation_level: None,
    };
    area.game_loop_with(&mut game, &mut |_, _| Ok(()), &mut |area, game, index| {
        // The newest client has already read its adjacent rooms when its quest runs.
        if index == 1 {
            area.add_spawns(game, std::slice::from_ref(&spawn), 2);
        }
        Ok(())
    }).unwrap();
    let assignments = |client: &mut Client| {
        let packets = split_packets(&std::mem::take(&mut client.queue).chain().concat());
        monster_packets(&packets).iter().filter(|p| matches!(p, MonsterPacket::Assign(_))).count()
    };
    assert_eq!(assignments(&mut game.clients[1]), 0);
    assert_eq!(assignments(&mut game.clients[0]), 1);
    area.game_loop(&mut game).unwrap();
    for client in &mut game.clients {
        assert_eq!(assignments(client), 0);
    }

    // The full room list still includes the monster for removal and a fresh reveal.
    area.clear_room(&mut game, 1, 0, false);
    let removed = split_packets(&std::mem::take(&mut game.clients[1].queue).chain().concat());
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0][0], 0x0A);
    area.reveal_room(&mut game, 1, 0);
    assert_eq!(assignments(&mut game.clients[1]), 1);
}

#[test]
fn occupied_room_spawns_after_updates_keep_their_placement_wake() {
    use crate::egress::frame::{Game, STATE_IN_GAME};
    use crate::unit_timers::TimerFamily;

    let mut client = host_client().client;
    client.room = Some(0);
    client.adjacent_rooms = vec![0];
    client.connection_state = STATE_IN_GAME;
    let mut game = Game { clients: vec![client], ..Default::default() };
    let mut rules = fixture_rules();
    rules.ai.ai = 1; // ThinkIdle keeps the first decision independent of target selection.
    let mut area = live::Area::new(rules, &game, &[player_spec()], &[]);
    area.game_loop(&mut game).unwrap();
    game.clients[0].queue = Default::default();

    // Quest timers place the pack after the room's update list has been cleared.
    let placed = game.frame;
    let spawns = [0, 1].map(|n| SpawnSpec {
        guid: ZOMBIE_GUID + n, x: 108 + 4 * n as i32, y: 100, room: 0, seed: (101 + n, 666),
        class: None, creation_level: None,
    });
    area.add_spawns(&game, &spawns, 1);
    area.apply_monster_traits(&spawns.map(|s| live::MonsterTraits {
        guid: s.guid, mode: Some(mode::NEUTRAL as i32), ..Default::default()
    }));
    area.game_loop(&mut game).unwrap();
    let packets = split_packets(&std::mem::take(&mut game.clients[0].queue).chain().concat());
    let assignments: Vec<_> = packets.iter().filter(|p| p[0] == 0xAC)
        .map(|p| monsters::decode(p).unwrap().unwrap().0.unit_id().0).collect();
    assert_eq!(assignments, [ZOMBIE_GUID + 1, ZOMBIE_GUID]);
    // The full state list already includes alignment.
    assert_eq!(state_packets(&packets).iter().map(|p| p[0]).collect::<Vec<_>>(), [0xAA]);
    for id in [1, 2] {
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &id, live::EVENT_AI_THINK), placed as i32 + 2);
    }

    area.game_loop(&mut game).unwrap();
    let thinks: Vec<_> = area.st.events.iter().filter_map(|event| match *event {
        Event::Think { frame, unit, .. } => Some((frame, unit)),
        _ => None,
    }).collect();
    assert_eq!(thinks, [(placed + 2, 1), (placed + 2, 2)]);
    let packets = split_packets(&game.clients[0].queue.chain().concat());
    assert!(!packets.iter().any(|p| p[0] == 0xAC));
}

#[test]
fn first_client_wakes_neutral_monsters_once_in_room_link_order() {
    use crate::egress::frame::Game;
    use crate::unit_timers::TimerFamily;

    let pending = |area: &live::Area| {
        area.timers
            .pending_delayed(TimerFamily::Monster)
            .filter(|(_, timer)| timer.kind == live::EVENT_AI_THINK)
            .map(|(frame, timer)| (frame, timer.unit))
            .collect::<Vec<_>>()
    };
    let spawn = |n: u32| SpawnSpec {
        guid: ZOMBIE_GUID + n, x: 24 + 4 * n as i32, y: 24, seed: (101 + n, 666), room: 0, class: None, creation_level: None,
    };
    for second_delay in [0, 1] {
        let mut game = Game { frame: 37, clients: vec![Client::default(); 2], ..Game::default() };
        let mut rules = fixture_rules();
        rules.ai.ai = 1; // ThinkIdle runs without a target and leaves the monster neutral.
        let spawns = [0, 1, 2].map(spawn);
        let mut area = live::Area::new(rules, &game, &[], &spawns);
        area.apply_monster_traits(&spawns.map(|s| live::MonsterTraits {
            guid: s.guid, mode: Some(mode::NEUTRAL as i32), ..Default::default()
        }));
        assert_eq!(pending(&area), [(45, 0), (45, 1), (45, 2)]);

        // Relink the oldest monster at the head so neither slot order nor its reverse works.
        area.st.units[0].room_link = crate::unit_guids::next_room_link();
        game.clients[0].room = Some(0);
        let first = area.prepare_room_reveal(0, 0, 1);
        assert_eq!(pending(&area), [(39, 0), (39, 2), (39, 1)]);
        for (_, id) in first {
            area.reveal_monster(&mut game, 0, id);
        }

        // Placement in the occupied room appends a think, but prepends the room link.
        // Even a same-frame second wake would move this timer to the front.
        area.add_spawns(&game, &[spawn(3)], 2);
        for _ in 0..second_delay {
            area.game_loop(&mut game).unwrap();
        }
        game.clients[1].room = Some(0);
        let second = area.prepare_room_reveal(1, 0, 2);
        assert_eq!(second.iter().map(|&(_, id)| id).collect::<Vec<_>>(), [3, 0, 2, 1]);
        for (_, id) in second {
            area.reveal_monster(&mut game, 1, id);
        }
        assert_eq!(pending(&area), [(39, 0), (39, 2), (39, 1), (39, 3)]);
        for _ in second_delay..2 {
            area.game_loop(&mut game).unwrap();
        }
        let thinks: Vec<_> = area.st.events.iter().filter_map(|event| match *event {
            Event::Think { frame, unit, .. } => Some((frame, unit)),
            _ => None,
        }).collect();
        assert_eq!(thinks, [(39, 0), (39, 2), (39, 1), (39, 3)]);

        game.clients[0].room = None;
        area.clear_room(&mut game, 0, 0, false);
        assert_eq!(pending(&area).len(), 4);
        game.clients[1].room = None;
        area.clear_room(&mut game, 1, 0, true);
        assert!(pending(&area).is_empty());

        // A monster already known to the returning client still wakes in its original slot.
        game.clients[0].room = Some(0);
        area.reveal_monster(&mut game, 0, 2);
        assert!(pending(&area).is_empty());
        let returning = area.prepare_room_reveal(0, 0, 1);
        assert_eq!(returning.iter().map(|&(_, id)| id).collect::<Vec<_>>(), [3, 0, 1]);
        for (_, id) in returning {
            area.reveal_monster(&mut game, 0, id);
        }
        assert_eq!(pending(&area), [(41, 3), (41, 0), (41, 2), (41, 1)]);
    }
}

#[test]
fn inactive_monster_records_only_death_modes_as_corpses() {
    use live::combat::summon::uflag;
    use live::inactive::{SaveRules, type_flag};

    let game = crate::egress::frame::Game::default();
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let rules = SaveRules { save_monsters: true, restore: 1 };
    // Separate the flag from the mode even though a saved-dead hireling normally has both.
    for (initial, flagged, corpse) in [(mode::NEUTRAL, true, false), (mode::DEATH, false, true), (mode::DEAD, false, true)] {
        let mut area = live::Area::new(fixture_rules(), &game, &[], &[spawn]);
        area.st.units[0].mode = initial;
        area.st.combat.summon.set_flag(0, uflag::ISDEAD, flagged);
        let mut rolls = 0;
        let mut roll = || {
            rolls += 1;
            0
        };
        let record = area.save_or_free_monster(0, &rules, &mut roll).expect("ordinary monster saved");
        assert_eq!(rolls, if initial == mode::DEAD { 1 } else { 0 });
        assert_eq!(record.dead, corpse, "mode {initial}");
        assert_eq!(record.type_flags & type_flag::DEAD != 0, corpse, "mode {initial}");

        area.add_spawns(&game, &[spawn], 1);
        area.restore_monster(&record, &|_| false);
        assert_eq!(area.st.units.last().unwrap().mode, if corpse { mode::DEAD } else { mode::NEUTRAL });
    }
}

#[test]
fn inactive_corpses_use_stat_alignment_for_saving_and_restore_live_alignment() {
    use live::inactive::{SaveRules, type_flag};

    let game = crate::egress::frame::Game::default();
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    // A successful corpse roll still excludes friendly units unless the class forces a save.
    for (class, current, restore, expected) in [
        (1, 1, 1, None),
        (2, 2, 1, Some(type_flag::ALIGN1)),
        (1, 1, 2, Some(type_flag::ALIGN2)),
        (0, 1, 1, None),
        (1, 2, 1, Some(type_flag::ALIGN1)),
        (1, 0, 1, Some(type_flag::ALIGN0)),
    ] {
        let mut rules = fixture_rules();
        rules.class.align = class;
        let mut area = live::Area::new(rules, &game, &[], &[spawn]);
        area.st.units[0].mode = mode::DEAD;
        area.st.units[0].resurrect = true;
        if current != i32::from(class) {
            area.st.combat.summon.alignment.insert(0, current);
        }
        let mut draws = 0;
        let save = SaveRules { save_monsters: false, restore };
        let record = area.save_or_free_monster(0, &save, &mut || {
            draws += 1;
            0
        });
        assert_eq!(draws, 1);
        let mask = type_flag::ALIGN0 | type_flag::ALIGN1 | type_flag::ALIGN2;
        assert_eq!(record.as_ref().map(|r| r.type_flags & mask), expected, "class {class}, current {current}, restore {restore}");
        if let Some(record) = record {
            area.add_spawns(&game, &[spawn], 1);
            area.restore_monster(&record, &|_| false);
            assert_eq!(area.unit_alignment(area.st.units.last().unwrap().id), current);
        }
    }
}

#[test]
fn pack_transfer_skips_inactive_members_but_can_promote_a_corpse() {
    use live::MonsterTraits;
    use live::inactive::{SaveRules, type_flag};

    let game = crate::egress::frame::Game::default();
    let spawns = [10, 11, 12, 13, 14].map(|guid| SpawnSpec {
        guid, x: 100 + (guid as i32 - 10) * 4, y: 100, seed: (guid, 666), room: 0, class: None, creation_level: None,
    });
    for corpse in [false, true] {
        let mut area = live::Area::new(fixture_rules(), &game, &[], &spawns);
        area.apply_monster_traits(&spawns.map(|spawn| MonsterTraits {
            guid: spawn.guid,
            owner: Some((10, spawn.guid == 10, spawn.guid == 10)),
            listed_by: (spawn.guid != 10).then_some(10),
            ..Default::default()
        }));
        let rules = SaveRules { save_monsters: true, restore: 1 };
        let away = area.save_or_free_monster(4, &rules, &mut || 0).unwrap();
        area.with_ctx(|ctx| {
            if corpse {
                ctx.kill_monster_by(3, None, false);
            }
            ctx.kill_monster_by(0, None, false);
            for id in 0..4 {
                assert_eq!(ctx.ai_owner(id), Some(3));
            }
        });
        assert_eq!(area.st.combat.summon.minions[&3], [11, 12, 10]);
        if corpse {
            let old = area.save_or_free_monster(0, &rules, &mut || 0).unwrap();
            assert_eq!(old.owner, Some(13));
            assert_eq!(old.minions, [14, 13, 12, 11]);
        } else {
            area.with_ctx(|ctx| ctx.free_unit(0));
        }
        assert!(!area.st.combat.summon.minions.contains_key(&0));
        let successor = area.save_or_free_monster(3, &rules, &mut || 0).unwrap();
        assert_eq!(successor.minions, [11, 12, 10]);
        let flags = type_flag::OWNER_FLAG1 | type_flag::OWNER_FLAG2;
        assert_eq!(successor.type_flags & flags, flags);
        assert_eq!(successor.dead, corpse);
        assert_eq!(away.owner, Some(10));
    }
}

#[test]
fn inactive_unique_save_gate_honors_the_live_death_flag() {
    use live::combat::summon::{montype, uflag};
    use live::inactive::SaveRules;

    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    let rules = SaveRules { save_monsters: true, restore: 1 };
    for flagged in [false, true] {
        let mut area = live::Area::new(fixture_rules(), &Default::default(), &[], &[spawn]);
        area.st.combat.summon.mon_type.insert(0, montype::UNIQUE);
        area.st.combat.summon.set_flag(0, uflag::ISDEAD, flagged);
        let record = area.save_or_free_monster(0, &rules, &mut || panic!("neutral monster drew a corpse roll"));
        assert_eq!(record.is_some(), !flagged);
    }
}

#[test]
fn distance_between_units_follows_the_collision_grid() {
    // Use the near-distance grid for axis gaps below eight and sizes below four. Adjust for unit
    // size and clamp negative entries.
    assert_eq!(distance_between(((0, 0), 2), ((0, 0), 2)), 0, "grid[0] = -1");
    assert_eq!(distance_between(((0, 0), 2), ((3, 0), 2)), 0, "grid[3] = 0");
    assert_eq!(distance_between(((0, 0), 2), ((4, 0), 2)), 2, "grid[4] = 2");
    assert_eq!(distance_between(((0, 0), 1), ((4, 0), 2)), 3, "size 1: +1");
    assert_eq!(distance_between(((0, 0), 3), ((4, 0), 2)), 1, "size 3: -1");
    assert_eq!(distance_between(((0, 0), 2), ((2, 3), 2)), 2, "grid[26] = 2");
    assert_eq!(distance_between(((0, 0), 2), ((7, 7), 2)), 11, "grid[63] = 11");
    assert_eq!(distance_between(((0, 0), 2), ((10, 2), 2)), 16, "edge: ex 8, ey 0 -> 0 + 8 * 2");
    assert_eq!(distance_between(((0, 0), 2), ((2, 9), 2)), 14, "edge: ex 0, ey 7 -> 0 + 7 * 2");
}

#[test]
fn elemental_hit_class_rotates_through_the_static_counter() {
    // Rotate through cold, fire, lightning and poison, advancing the counter on every call.
    let mut counter = 0u8;
    let both = Damage { fire: 5, cold: 5, ..Damage::default() };
    assert_eq!(live::elemental_damage_type_flags(&mut counter, 1, &both), 0x31, "start 0: cold");
    assert_eq!(live::elemental_damage_type_flags(&mut counter, 1, &both), 0x21, "start 1: fire");
    assert_eq!(live::elemental_damage_type_flags(&mut counter, 1, &both), 0x31, "start 2: ltng, pois, cold");
    assert_eq!(counter, 3);
    let plain = Damage::default();
    assert_eq!(live::elemental_damage_type_flags(&mut counter, 0, &plain), 0x0D, "zero hit class -> 0xD");
    let flagged = Damage { result_flags: 0x2000, ..Damage::default() };
    assert_eq!(live::elemental_damage_type_flags(&mut counter, 2, &flagged), 0x12, "0x2000 -> 0x10");
}

#[test]
fn hit_recovery_skip_follows_the_divisor_rules() {
    // Frozen victims, pure poison and damage below 0x100 skip recovery without a draw. Hit class 1
    // uses a divisor of 16.
    let mut seed = Seed::from_words(7, 666);
    let start = seed.clone();
    let max = 0x100 << 8;
    let small = Damage { dmg_total: 0xFF, hit_class: 1, ..Damage::default() };
    assert!(live::should_skip_hit_recovery(false, max, true, &small, &mut seed));
    let big = Damage { dmg_total: max / 4, hit_class: 1, ..Damage::default() };
    assert!(!live::should_skip_hit_recovery(false, max, true, &big, &mut seed));
    assert!(live::should_skip_hit_recovery(false, max, false, &big, &mut seed), "no mDT GetHit bit");
    assert!(live::should_skip_hit_recovery(true, max, true, &big, &mut seed), "frozen");
    assert_eq!(seed, start, "no draw on these paths");
    // Between max/16 and max/8 the first draw decides (`& 1`).
    let mid = Damage { dmg_total: max / 16, hit_class: 1, ..Damage::default() };
    let mut probe = start.clone();
    let first = probe.draw() & 1;
    let mut seed = start.clone();
    let skipped = live::should_skip_hit_recovery(false, max, true, &mid, &mut seed);
    if first == 0 {
        assert!(skipped, "first draw zero: skip");
    }
}

#[test]
fn a_new_player_unit_carries_the_alignment_state() {
    // Initial player alignment marks state 105 dirty with stat 172 set to 2 for the first update.
    let game = crate::egress::frame::Game { clients: vec![host_client().client], ..Default::default() };
    let area = live::Area::new(fixture_rules(), &game, &[player_spec()], &[]);
    let player = &area.st.units[0];
    assert!(player.states.get(105), "alignment state active");
    let list = player.states.by_state(105).expect("alignment stat list");
    assert_eq!(player.states.lists[list].base(172), 2, "SetAlignment value 2");
    assert!(player.states.has_changes(), "the change bit owes the first 0xA8");
}

#[test]
fn player_admission_sets_next_experience_from_class_and_saved_level() {
    let mut rules = fixture_rules();
    rules.experience = ExperienceTable::from_rows(vec![
        [3; 8],
        [0; 8],
        [500, 500, 500, 500, 600, 500, 500, 1024],
        [1500, 1500, 1500, 1500, 1800, 1500, 1500, 1024],
        [3000; 8],
    ]);
    // The Barbarian reached level two before the threshold rose from 500 to 600.
    let mut client = host_client().client;
    client.level = 2;
    client.unit.as_mut().unwrap().experience = 500;
    let game = crate::egress::frame::Game { clients: vec![client], ..Default::default() };
    let area = live::Area::new(rules, &game, &[player_spec()], &[]);
    let player = &area.st.units[0];
    assert_eq!(player.stat(live::stat::LEVEL), 2);
    assert_eq!(player.stat(live::stat::EXPERIENCE), 500);
    assert_eq!(player.stat(live::combat::cstat::NEXTEXP), 1800);
}

fn regenerating_player(hp: i32, regen: i32) -> (live::Area, crate::egress::frame::Game) {
    use crate::egress::frame::{Game, place_player};

    let mut game = Game { clients: vec![host_client().client], ..Default::default() };
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.hitpoints = hp;
    vitals.hpregen = regen;
    place_player(&mut game, 0, 0, vec![0]);
    let area = live::Area::new(fixture_rules(), &game, &[player_spec()], &[]);
    (area, game)
}

#[test]
fn player_stamina_uses_the_current_animation_during_actions_and_recovery() {
    use crate::egress::frame::dispatch_player_timers;
    use crate::egress::vitals::PlayerMode;
    use live::combat::pmode;

    let (mut area, mut game) = regenerating_player(HP0, 0);
    let mut tick = |mode: u32, stamina: i32, bonus: i32| {
        let vitals = game.clients[0].unit.as_mut().unwrap();
        vitals.stamina = stamina;
        vitals.max_stamina = 400 << 8;
        vitals.staminarecoverybonus = bonus;
        area.sync_players_in(&game);
        area.st.units[0].mode = mode;
        area.sync_players_out(&mut game);
        game.frame += 1;
        dispatch_player_timers(&mut game);
        let unit = game.clients[0].unit.unwrap();
        (unit.mode, unit.stamina)
    };

    let start = 350 << 8;
    for animation in [
        pmode::CAST, pmode::GETHIT, pmode::BLOCK, pmode::KNOCKBACK, pmode::ATTACK1, pmode::ATTACK2,
        pmode::RUN, pmode::THROW, pmode::KICK, pmode::SKILL1, pmode::SKILL2, pmode::SKILL3,
        pmode::SKILL4, pmode::SEQUENCE,
    ] {
        assert_eq!(tick(animation, start, 0), (PlayerMode::Other, start), "mode {animation}");
    }
    assert_eq!(tick(pmode::CAST, start, 999), (PlayerMode::Other, start));
    assert_eq!(tick(pmode::CAST, start, 1000), (PlayerMode::Other, start + 4400));
    assert_eq!(tick(pmode::NEUTRAL, start, 0), (PlayerMode::Neutral, start + 400));
    assert_eq!(tick(pmode::TOWN_NEUTRAL, start, 0), (PlayerMode::TownNeutral, start + 400));
    assert_eq!(tick(pmode::WALK, start, 0), (PlayerMode::Walk, start + 200));
    assert_eq!(tick(pmode::WALK, 0, 0), (PlayerMode::Walk, 0));
    assert_eq!(tick(pmode::TOWN_WALK, 0, 0), (PlayerMode::TownWalk, 200));
}

#[test]
fn player_stamina_recovery_waits_for_cast_and_hit_recovery_to_end() {
    use live::combat::pmode;

    let (mut area, mut game) = regenerating_player(10 << 8, 0);
    let vitals = game.clients[0].unit.as_mut().unwrap();
    vitals.stamina = 10 << 8;
    let mut stamina = vitals.stamina;
    let recovery = vitals.max_stamina >> 8;
    for (mode, gain) in [
        (pmode::RUN, 0),
        (pmode::CAST, 0),
        (pmode::CAST, 0),
        (pmode::GETHIT, 0),
        (pmode::NEUTRAL, recovery),
        (pmode::WALK, recovery / 2),
    ] {
        area.st.units[0].mode = mode;
        area.game_loop(&mut game).unwrap();
        stamina += gain;
        assert_eq!(game.clients[0].unit.unwrap().stamina, stamina, "mode {mode}");
    }
}

#[test]
fn player_stamina_recovery_follows_cast_completion_timer_order() {
    use crate::unit_timers::{TimerFamily, UnitTimer};
    use live::combat::{cstat, pmode};

    let end_cast = || UnitTimer {
        family: TimerFamily::Player, unit: 0, kind: EVENT_END_ANIM, arg1: 0, arg2: 0, callback: None,
    };
    for replace in [false, true] {
        let (mut area, mut game) = regenerating_player(HP0, 0);
        let vitals = game.clients[0].unit.as_mut().unwrap();
        let start = 10 << 8;
        vitals.stamina = start;
        let gain = vitals.max_stamina >> 8;
        area.st.units[0].mode = pmode::CAST;
        area.timers.schedule(0, 2, end_cast()).unwrap();
        area.game_loop(&mut game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().stamina, start);
        if replace {
            // A replacement for the same frame now runs after the rearmed recovery tick.
            area.timers.cancel(TimerFamily::Player, &0, EVENT_END_ANIM, 0);
            area.timers.schedule(1, 2, end_cast()).unwrap();
        }
        area.game_loop(&mut game).unwrap();
        let expected = if replace { start } else { start + gain };
        assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
        assert_eq!(area.st.units[0].stat(cstat::STAMINA), expected);
        assert_eq!(game.clients[0].unit.unwrap().stamina, expected);
        area.game_loop(&mut game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().stamina, expected + gain);
    }
}

#[test]
fn player_mana_recovery_combines_timed_drain_and_potion_until_each_expires() {
    use crate::egress::{frame::{PlayerTimer, set_event}, vitals::PotionList};
    use crate::monster::{hit::StateArgs, states::Expire};
    use crate::unit_timers::{TimerFamily, UnitTimer};
    use live::combat::{cstat, pmode};

    for cast_end in [None, Some(2), Some(3)] {
        let (mut area, mut game) = regenerating_player(HP0, 0);
        let vitals = game.clients[0].unit.as_mut().unwrap();
        vitals.charstats_mana_regen = Some(120);
        vitals.mana = 10 << 8;
        vitals.manarecovery = 32;
        vitals.mana_pot = Some(PotionList { regen: 32, expire_frame: 2, ..Default::default() });
        let mut mana = vitals.mana;
        let base = vitals.max_mana / (25 * 120);
        set_event(&mut game, 0, PlayerTimer::StatListExpiry, 2);
        area.with_ctx(|ctx| {
            let args = StateArgs {
                unit: 0, target: 0, skill: 196, skill_level: 2, duration_frames: 3,
                stat: cstat::MANARECOVERY, skill_calc: -48, state: 84,
            };
            ctx.set_state_with_expiry_list(args, Expire::Default).unwrap();
        });
        if let Some(frame) = cast_end {
            area.st.units[0].mode = pmode::CAST;
            area.timers.schedule(0, frame, UnitTimer {
                family: TimerFamily::Player, unit: 0, kind: EVENT_END_ANIM, arg1: 0, arg2: 0, callback: None,
            }).unwrap();
        }
        area.sync_players_out(&mut game);
        area.sync_players_out(&mut game);
        assert_eq!(game.clients[0].unit.unwrap().manarecovery, -16);
        for rate in [-16, -48, 0, 0] {
            area.game_loop(&mut game).unwrap();
            mana += base + rate;
            let vitals = game.clients[0].unit.unwrap();
            assert_eq!((vitals.mana, vitals.manarecovery), (mana, rate), "frame {}, cast end {cast_end:?}", game.frame);
            assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
        }
    }
}

#[test]
fn player_regen_combines_poison_burning_and_potion_until_each_expires() {
    use crate::egress::{frame::{PlayerTimer, set_event}, vitals::PotionList};
    use live::combat::{poison::STATE_POISON, skill_sor::STATE_BURNING};

    let (mut area, mut game) = regenerating_player(10 << 8, 16 + 32);
    game.clients[0].unit.as_mut().unwrap().health_pot = Some(PotionList { regen: 32, expire_frame: 2, ..Default::default() });
    set_event(&mut game, 0, PlayerTimer::StatListExpiry, 2);
    area.st.units[0].item_stats.insert(live::stat::HPREGEN << 16, 16);
    area.with_ctx(|ctx| {
        ctx.apply_poison(None, 96, 5, 0);
        ctx.apply_burning(0, 64, 3, 0);
    });
    area.sync_players_out(&mut game);
    area.sync_players_out(&mut game);
    assert_eq!(game.clients[0].unit.unwrap().hpregen, -96);

    let mut hp = 10 << 8;
    for rate in [-96, -128, -64, -64, 32, 32] {
        area.game_loop(&mut game).unwrap();
        hp += rate;
        let vitals = game.clients[0].unit.unwrap();
        let player = &area.st.units[0];
        assert_eq!((vitals.hitpoints, vitals.hpregen), (hp, rate), "frame {}", game.frame);
        assert_eq!(player.stat(live::stat::HITPOINTS), hp);
        assert_eq!(vitals.health_pot.is_some(), game.frame < 2);
        assert_eq!(player.state(STATE_BURNING), game.frame < 3);
        assert_eq!(player.state(STATE_POISON), game.frame < 5);
    }
}

#[test]
fn player_regen_uses_current_life_and_refreshed_poison_through_the_old_deadline() {
    let (mut area, mut game) = regenerating_player(10 << 8, 32);
    area.with_ctx(|ctx| ctx.apply_poison(None, 64, 3, 0));
    area.game_loop(&mut game).unwrap();
    assert_eq!(game.clients[0].unit.unwrap().hitpoints, (10 << 8) - 32);

    game.clients[0].unit.as_mut().unwrap().hitpoints = 2 << 8;
    area.with_ctx(|ctx| {
        ctx.apply_poison(None, 192, 3, 0);
        ctx.apply_poison(None, 64, 8, 0);
    });
    // Two ticks at -160 reach the one-life floor. Recovery starts on the new deadline.
    for hp in [(2 << 8) - 160, 0x100, 0x100 + 32] {
        area.game_loop(&mut game).unwrap();
        assert_eq!(game.clients[0].unit.unwrap().hitpoints, hp, "frame {}", game.frame);
    }
    assert_eq!(game.clients[0].unit.unwrap().hpregen, 32);
}

#[test]
fn player_regen_ticks_once_for_burning_applied_after_the_next_tick_was_armed() {
    let (mut area, mut game) = regenerating_player(3 << 8, 16);
    area.with_ctx(|ctx| ctx.apply_burning(0, 128, 1, 0));
    area.game_loop(&mut game).unwrap();
    let vitals = game.clients[0].unit.unwrap();
    assert_eq!((vitals.hitpoints, vitals.hpregen), ((3 << 8) - 112, 16));
    area.game_loop(&mut game).unwrap();
    assert_eq!(game.clients[0].unit.unwrap().hitpoints, (3 << 8) - 96);
}

#[test]
fn cold_walk_velocity_uses_current_stats_and_the_class_base() {
    use crate::item::walk::ClassMovement;

    let game = crate::egress::frame::Game { clients: vec![host_client().client], ..Default::default() };
    let mut area = live::Area::new(fixture_rules(), &game, &[player_spec()], &[]);
    let velocity = |area: &live::Area, base, run| {
        let movement = ClassMovement { walk_velocity: base, run_bonus: 50, run_drain: 20 };
        movement.velocity(run, area.st.combat.human_movement_percent(&area.st.units[0]).unwrap())
    };
    assert_eq!(velocity(&area, 6 << 8, false), 1536);
    assert_eq!(velocity(&area, 6 << 8, true), 2304);
    area.with_ctx(|ctx| ctx.apply_cold(0, 3, 0));
    assert_eq!(velocity(&area, 6 << 8, false), 768);
    assert_eq!(velocity(&area, 5 << 8, false), 640);
    assert_eq!(velocity(&area, 6 << 8, true), 1536);
    // Faster run/walk of 50 contributes 37 percentage points before scaling.
    area.st.units[0].item_stats.insert(96 << 16, 50);
    assert_eq!(velocity(&area, 6 << 8, false), 1336);
    assert_eq!(velocity(&area, 6 << 8, true), 2104);
    area.st.units[0].set(live::stat::VELOCITYPERCENT, 30);
    assert_eq!(velocity(&area, 6 << 8, false), 384, "the combined percentage has a floor of 25");
    assert_eq!(velocity(&area, 6 << 8, true), 1029, "apply the run bonus before the floor");
}

#[test]
fn anim_events_fire_on_their_flag_frames() {
    // At speed 0x100 each tick advances one frame. Schedule mode events at their flagged frame
    // offsets.
    let mut record = AnimRecord::default_record();
    record.frames = 8;
    record.speed = 0x100;
    record.flags[4] = 1;
    let mut state = anim::AnimState::init(record, 0x100);
    let mut armed = Vec::new();
    anim::setup_anim_timer_events(&mut state, 100, 0, |kind, frame, a1, a2| armed.push((kind, frame, a1, a2)));
    assert_eq!(armed, vec![(EVENT_MODE_CHANGE, 104, 1, 0), (EVENT_END_ANIM, 108, 0, 0)]);
}

#[test]
fn monster_playercount_snapshots_living_players_by_class_alignment() {
    use live::{combat::pmode, stat};

    let mut game = crate::egress::frame::Game::default();
    let players = [0, 1, 2, 3].map(|client| {
        let mut entry = host_client().client;
        entry.guid += client as u32;
        entry.unit.as_mut().unwrap().position.0 += 3 * client as u32;
        game.clients.push(entry);
        PlayerSpec { client, ..player_spec() }
    });
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 112, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    let rules = fixture_rules();
    let hostile = rules.class.id;
    let mut area = live::Area::new(rules, &game, &players, &[spawn]);
    area.st.units[2].mode = pmode::DEATH;
    area.remove_player(3);
    for align in [1, 2] {
        let mut rules = fixture_rules();
        rules.class.id += i32::from(align);
        rules.class.align = align;
        area.add_class(rules);
    }
    let spawns = [0, 1, 2].map(|offset| SpawnSpec {
        guid: ZOMBIE_GUID + 1 + offset as u32,
        x: 116 + offset * 3,
        class: Some(hostile + offset),
        ..spawn
    });
    area.add_spawns(&game, &spawns, players.len());
    // The first spawn keeps four players. Only the new hostile monster scales for two.
    for (index, (count, xp)) in [(4, 25), (2, 15), (1, 10), (1, 10)].into_iter().enumerate() {
        let unit = &area.st.units[players.len() + index];
        assert_eq!(unit.stat(100), count);
        assert_eq!(unit.stat(stat::EXPERIENCE), xp);
        assert!(!unit.base_stats().contains_key(&crate::item::generate::stat::ITEM_NUMSOCKETS));
    }

    area.st.units[0].mode = pmode::DEAD;
    area.st.combat.summon.set_flag(1, live::combat::summon::uflag::ISDEAD, true);
    area.add_spawns(&game, &[SpawnSpec { guid: 0x30, x: 128, ..spawn }], players.len());
    assert_eq!(area.st.units.last().unwrap().stat(stat::MONSTER_PLAYERCOUNT), 1);
}

#[test]
fn level_scaled_stats_apply_the_monlvl_percent() {
    // Apply the difficulty and champion level percentage unless the class uses unscaled values.
    let mut rules = fixture_rules();
    rules.monlvl[1].hp = [150, 0, 0, 200, 0, 0];
    rules.monlvl[1].xp = [300, 0, 0, 0, 0, 0];
    let solo = level_scaled(&rules, false, 1, 7);
    assert_eq!((solo.min_hp, solo.max_hp, solo.exp), (6, 12, 30));
    let champion = level_scaled(&rules, true, 1, 1);
    assert_eq!((champion.min_hp, champion.max_hp), (8, 16));
    rules.class.flags[0] |= 1 << 2;
    let raw = level_scaled(&rules, false, 1, 1);
    assert_eq!((raw.min_hp, raw.max_hp), (4, 8));
}

#[test]
fn monster_messages_match_the_mode_table_and_decode_independently() {
    // Plain monster packet 0xAC stores size at byte 12 and mode in the following nibble.
    let add = msg::add_plain_monster(ZOMBIE_GUID, 5, 100, 101, 0x80, mode::WALK);
    assert_eq!(add, vec![0xAC, 0x20, 0, 0, 0, 5, 0, 100, 0, 101, 0, 0x80, 14, 1]);
    let Some((MonsterPacket::Assign(assign), 14)) = monsters::decode(&add).unwrap() else { panic!("0xAC") };
    assert_eq!((assign.class.0, assign.mode(), assign.life.0), (5, mode::NEUTRAL as u8, 0x80));

    let view = MonsterView {
        guid: ZOMBIE_GUID,
        x: 100,
        y: 101,
        target: Some((0, PLAYER_GUID)),
        last_point: (110, 111),
        velocity_percent: 75,
        max_distance: 0x14,
        step: 1,
        hp128: 0x40,
        last_hit_class: 0x31,
        direction: 0x22,
        ..MonsterView::default()
    };
    // Running toward a target sends 0x68 with action 0x18.
    let run = msg::send_update_to_client(&MonsterView { mode: mode::RUN, ..view }).unwrap();
    let Some((MonsterPacket::MoveToTarget { action, target, position, velocity_percent, .. }, 21)) =
        monsters::decode(&run.packet).unwrap()
    else {
        panic!("0x68 {:02x?}", run.packet)
    };
    assert_eq!((action, target.unit_type, target.id.0, position.x, position.y), (0x18, 0, PLAYER_GUID, 100, 101));
    assert_eq!(velocity_percent, 75);
    // Attack1 row (1, 1, 0, 1, 0x0B, 0x0A): target and position -> 0x6C with 0x0A.
    let attack = msg::send_update_to_client(&MonsterView { mode: mode::ATTACK1, ..view }).unwrap();
    let decoded = monsters::decode(&attack.packet).unwrap().unwrap().0;
    assert!(matches!(decoded, MonsterPacket::TargetActionAt { action: 0x0A, .. }), "{decoded:?}");
    assert!(decoded.modes().contains(&(mode::ATTACK1 as u8)));
    // Neutral -> 0x6D at the position with the life byte.
    let neutral = msg::send_update_to_client(&MonsterView { mode: mode::NEUTRAL, ..view }).unwrap();
    assert!(neutral.neutral);
    assert_eq!(neutral.packet, vec![0x6D, 0x20, 0, 0, 0, 100, 0, 101, 0, 0x40]);
    // Death row (0, 1, 0, 0, 8, 8): no target, last point, direction and hit class -> 0x69.
    let death = msg::send_update_to_client(&MonsterView { mode: mode::DEATH, ..view }).unwrap();
    let decoded = monsters::decode(&death.packet).unwrap().unwrap().0;
    assert_eq!(decoded.direction(), Some(0x22));
    assert!(matches!(decoded, MonsterPacket::Action { action: 8, hit_class: 0x31, .. }), "{decoded:?}");
    // Hit recovery sends position, life minus one and hit class.
    let gethit = msg::send_update_to_client(&MonsterView { mode: 3, ..view }).unwrap();
    assert_eq!(gethit.packet, vec![0x69, 0x20, 0, 0, 0, 6, 100, 0, 101, 0, 0x3F, 0x31]);
    // The 0x0C health update occupies nine bytes.
    let health = msg::npc_health_update(ZOMBIE_GUID, 0x31, 0x40, false);
    assert_eq!(health, vec![0x0C, 1, 0x20, 0, 0, 0, 0x13, 0x31, 0x3F]);
    assert_eq!(s2c_frame_len(&health), FrameLen::Complete(9));
}

#[test]
fn knockback_uses_last_point_distance_hit_class_and_unadjusted_life() {
    let view = MonsterView {
        guid: ZOMBIE_GUID,
        mode: mode::KNOCKBACK,
        x: 100,
        y: 101,
        target: Some((0, PLAYER_GUID)),
        last_point: (103, 105),
        distance: 5,
        max_distance: 19,
        step: 2,
        hp128: 0x40,
        last_hit_class: 0x31,
        mon_type_0x100: true,
        ..MonsterView::default()
    };
    for (path_type, expected, velocity_percent, velocity) in [
        (8, 11, -40000, i16::MIN),
        (5, 1, 40000, i16::MAX),
        (6, 1, -75, -75),
        (7, 7, 100, 100),
    ] {
        let update = msg::send_update_to_client(&MonsterView { path_type, velocity_percent, ..view }).unwrap();
        assert!(!update.neutral);
        let Some((MonsterPacket::Move {
            id, action, position, steps_or_distance, hit_class, path_type, velocity_percent, max_distance_or_life,
        }, 16)) = monsters::decode(&update.packet).unwrap() else { panic!("expected 0x67") };
        assert_eq!((id.0, action, position.x, position.y), (ZOMBIE_GUID, 0x14, 103, 105));
        assert_eq!((steps_or_distance, hit_class, path_type, velocity_percent, max_distance_or_life), (5, 0x31, expected, velocity, 0x40));
    }
}

#[test]
fn loaded_body_reveal_uses_owner_party_and_body_stats_and_queue() {
    use super::unit_queue::QueuedMsg;
    use crate::egress::frame::{Game, PlayerListEntry};
    use d2_gs::{d2gs_messages::{ServerMessage, s2c}, movement::ServerMotion};

    let mut owner = host_client().client;
    owner.party_id = 12;
    owner.level = 17;
    owner.room = Some(1);
    let mut observer = host_client().client;
    observer.client_no = 2;
    observer.guid = 2;
    observer.char_name = b"Observer".to_vec();
    observer.room = Some(1);
    observer.player_list.push(PlayerListEntry { guid: PLAYER_GUID, relationship_flags: 4, is_partied: 1, ..Default::default() });
    let mut game = Game { clients: vec![owner, observer], ..Default::default() };
    let mut area = live::Area::new(fixture_rules(), &game, &[player_spec(), PlayerSpec { client: 1, ..player_spec() }], &[]);
    area.place_loaded_body(0, 3, (104, 104), Some(1));
    let body = &mut area.st.combat.corpses[0];
    assert!(body.states.get(7) && body.states.get(105));
    body.queue.push(QueuedMsg::Precache { class_id: 62 });
    body.queue.push(QueuedMsg::Health { unit_type: 0, guid: 3, hp128: 99 });
    for index in 0..2 {
        area.reveal_corpses(&mut game, index, &[2]);
        assert!(game.clients[index].queue.chain().is_empty());
        area.reveal_corpses(&mut game, index, &[1]);
        area.reveal_corpses(&mut game, index, &[1]);
        let all = split_packets(&game.clients[index].queue.chain().concat());
        let codes: Vec<_> = all.iter().map(|p| p[0]).collect();
        assert_eq!(codes, [0x59, 0x75, 0x20, 0x20, 0x20, 0x20, 0x20, 0x74, 0xAA, 0x0D, 0xA4, 0x76]);
        let ServerMessage::CreatePlayer(body) = ServerMessage::decode(&all[0]).unwrap() else { panic!("expected 0x59") };
        assert_eq!((body.unit_id, body.class_id, body.x, body.y), (3, 4, 104, 104));
        assert_eq!(&body.name[..9], b"Encounter");
        assert_eq!(ServerMessage::decode(&all[1]).unwrap(), ServerMessage::PartyInfo(s2c::PartyInfo {
            unit_id: 3, party_id: 12, level: 0, flags: 0, party_flags: 0,
        }));
        for (packet, stat) in all[2..7].iter().zip([67, 68, 12, 0, 2]) {
            assert_eq!(ServerMessage::decode(packet).unwrap(), ServerMessage::UnitStat(s2c::UnitStat { unit_id: 3, stat, value: 0 }));
        }
        assert_eq!(ServerMessage::decode(&all[7]).unwrap(), ServerMessage::Motion(ServerMotion::Corpse {
            player_message: true, assign: false, owner: PLAYER_GUID, corpse: 3,
        }));
        assert_eq!(ServerMessage::decode(&all[11]).unwrap(), ServerMessage::PlayerInProximity(s2c::PlayerInProximity { unit_type: 0, unit_id: 3 }));
    }
    area.clear_update_data();
    assert!(area.st.combat.corpses[0].queue.is_empty());
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { .. })));
}

#[test]
fn loaded_body_follows_later_room_population_and_precedes_older_objects() {
    use crate::egress::frame::{self, Game, STATE_IN_GAME};
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut owner = host_client().client;
    owner.room = Some(1);
    owner.adjacent_rooms = vec![1];
    owner.connection_state = STATE_IN_GAME;
    let mut game = Game { clients: vec![owner], ..Default::default() };
    let mut area = live::Area::new(fixture_rules(), &game, &[player_spec()], &[]);
    let object = |unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 2, unit_id }).encode();
    frame::link_object(&mut game, 1, vec![object(31)]);
    area.place_loaded_body(0, 2, (104, 104), Some(1));
    area.mark_body_placement(2, &game);
    area.game_loop_with(&mut game, &mut |_, game| {
        frame::link_object(game, 1, vec![object(32)]);
        Ok(())
    }, &mut |_, _, _| Ok(())).unwrap();
    let packets = split_packets(&game.clients[0].queue.chain().concat());
    let order: Vec<_> = packets.iter().filter_map(|p| match ServerMessage::decode(p).unwrap() {
        ServerMessage::RemoveUnit(u) if u.unit_type == 2 => Some(u.unit_id),
        ServerMessage::CreatePlayer(u) => Some(u.unit_id),
        _ => None,
    }).collect();
    assert_eq!(order, [32, 2, 31]);
    assert!(area.st.combat.corpses[0].placement_mark.is_none());
}

#[test]
fn loaded_body_updates_once_and_repeats_dead_only_on_room_reactivation() {
    use crate::egress::frame::{Game, STATE_IN_GAME};

    let mut owner = host_client().client;
    owner.room = Some(1);
    owner.adjacent_rooms = vec![1];
    owner.connection_state = STATE_IN_GAME;
    owner.act = Some(0);
    owner.level_act = Some(0);
    let mut game = Game { clients: vec![owner], ..Default::default() };
    let mut area = live::Area::new(fixture_rules(), &game, &[player_spec()], &[]);
    let body = 2u32;
    area.place_loaded_body(0, body, (104, 104), Some(1));
    let receive = |game: &mut Game| {
        let bytes = std::mem::take(&mut game.clients[0].queue).chain().concat();
        split_packets(&bytes).into_iter().filter_map(|p| {
            if matches!(p[0], 0x0D | 0x76 | 0xA7..=0xAA) && p[1] == 0 && p[2..6] == body.to_le_bytes() {
                if p[0] == 0x0D {
                    assert_eq!(p[6], 9);
                }
                Some(p[0])
            } else {
                None
            }
        }).collect::<Vec<_>>()
    };
    area.game_loop(&mut game).unwrap();
    assert_eq!(receive(&mut game), [0xAA, 0x0D, 0x76, 0x0D, 0xA7, 0xA8]);
    area.game_loop(&mut game).unwrap();
    assert!(receive(&mut game).is_empty());

    area.clear_corpses(&mut game, 0, 1);
    area.game_loop(&mut game).unwrap();
    assert_eq!(receive(&mut game), [0xAA, 0x0D, 0x76]);

    area.clear_corpses(&mut game, 0, 1);
    area.save_inactive_items(1, game.frame);
    area.game_loop(&mut game).unwrap();
    assert!(receive(&mut game).is_empty());
    area.restore_inactive_items(1, game.frame);
    area.game_loop(&mut game).unwrap();
    assert_eq!(receive(&mut game), [0xAA, 0x0D, 0x76, 0x0D]);
    area.game_loop(&mut game).unwrap();
    assert!(receive(&mut game).is_empty());
}

// ---- fixtures ----

fn record(frames: u32, action: Option<usize>) -> AnimRecord {
    let mut record = AnimRecord::default_record();
    record.frames = frames;
    record.speed = 0x100;
    if let Some(frame) = action {
        record.flags[frame] = 1;
    }
    record
}

/// Diminish rates with `base * value / (base + value)`. Movement uses 0x96 and the other four rates
/// use 0x78.
#[test]
fn diminished_stats_follow_the_source_formula() {
    assert_eq!(anim::diminished(0, 0), 0);
    assert_eq!(anim::diminished(0, 20), 2400 / 140);
    assert_eq!(anim::diminished(0, -20), -2400 / 100);
    assert_eq!(anim::diminished(4, 50), 7500 / 200);
    assert_eq!(anim::DIMINISHED_STATS.map(|(id, _)| id), [93, 99, 105, 102, 96]);
}

#[test]
fn monster_skill_rate_selection_preserves_movement_and_basic_attacks() {
    let record = record(14, None);
    let stats = anim::SpeedStats { attack_rate: 110, other_animrate: 50, faster: [60, 0, 0, 0, 0], ..Default::default() };
    let attack = anim::SpeedStats { skill_attack_rate: true, ..stats };
    for id in [338, 615] {
        let class = MonClass { id, walk_anim_speed: 200, ..Default::default() };
        let speed = |mode, stats| anim::monster_anim_speed(&class, mode, &record, stats).0;
        assert_eq!(speed(4, stats), 384);
        assert_eq!(speed(14, stats), 128);
        assert_eq!(speed(14, attack), 384);
        assert_eq!(speed(8, attack), if id == 338 { 150 } else { 384 });
        assert_eq!(speed(14, anim::SpeedStats { skill_flags: 1, ..attack }), 150);
        assert_eq!(speed(14, anim::SpeedStats { skill_flags: 0x1001, ..attack }), 384);
    }
}

/// The 0xAC component block starts with a presence bit. Each slot uses enough bits for its largest
/// index.
#[test]
fn add_monster_component_block_decodes_independently() {
    struct Counts([u8; 16]);
    impl monsters::AssignTables for Counts {
        fn comp_info(&self, _class: monsters::MonsterClassId, component: usize) -> Option<u32> {
            Some(u32::from(self.0[component]))
        }
        fn stat_send_bits(&self, _stat: u16) -> Option<(u8, u8)> {
            None
        }
    }
    let mut counts = [0u8; 16];
    counts[..4].copy_from_slice(&[2, 3, 1, 5]);
    let mut components = [0u8; 16];
    components[..4].copy_from_slice(&[1, 2, 0, 4]);
    let packet = msg::add_monster(ZOMBIE_GUID, 5, 100, 100, 0x80, mode::NEUTRAL, &components, &counts);
    // Hand-assembled LSB-first: mode 1 (4), set (1), 1 (1), 2 (2), 0 (1), 4 (3), twelve zero
    // slots (1 each), unique/owner/stats clear (3): 27 bits.
    assert_eq!(&packet[13..], &[0xB1, 0x08, 0x00, 0x00]);
    assert_eq!(usize::from(packet[12]), packet.len());
    let decoded = monsters::decode_assign_bits(monsters::MonsterClassId(5), &packet[13..], Some(&Counts(counts)));
    assert_eq!(decoded.components, Some(components));
    assert_eq!(decoded.mode, mode::NEUTRAL as u8);
}

#[test]
fn death_and_dead_use_the_base_weapon_only_for_composite_deaths() {
    let mut class = MonClass { base_weapon: *b"1HS", ..Default::default() };
    assert_eq!(class.animation_weapon(mode::ATTACK1), "1HS");
    for mode in [mode::DEATH, mode::DEAD] {
        assert_eq!(class.animation_weapon(mode), "HTH");
    }
    class.flags2 |= 1 << super::tables::flag::COMPOSITE_DEATH;
    for mode in [mode::DEATH, mode::DEAD] {
        assert_eq!(class.animation_weapon(mode), "1HS");
    }
}

#[test]
fn monster_walk_and_run_have_no_animation_deadline() {
    use crate::egress::frame::Game;
    use crate::unit_timers::TimerFamily;

    let game = Game { frame: 37, ..Game::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 100, y: 100, seed: (0x1357_9BDF, 666), room: 0, class: None, creation_level: None };
    for moving in [mode::WALK, mode::RUN] {
        let mut rules = fixture_rules();
        rules.class.walk_anim_speed = 0x100;
        rules.class.run_anim_speed = 0x100;
        let mut area = live::Area::new(rules, &game, &[], &[spawn]);
        area.st.units[0].mode = moving;
        area.with_ctx(|ctx| ctx.set_velocity_and_transition(0, 104, 100));
        assert_eq!(area.st.units[0].mode, moving, "movement must start on the open path");
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &0, EVENT_END_ANIM), 0);
    }
}

/// The fixture zombie always charges within 20 subtiles.
pub(crate) fn fixture_rules() -> Rules {
    let mut class = MonClass {
        id: 5,
        base_id: 5,
        velocity: 2,
        run: 4,
        align: 0,
        aidel: [8, 8, 8],
        level: [1, 1, 1],
        min_hp: [4, 4, 4],
        max_hp: [8, 8, 8],
        ac: [5, 5, 5],
        a1_th: [20, 20, 20],
        a2_th: [20, 20, 20],
        exp: [10, 10, 10],
        a1_min: [1, 1, 1],
        a1_max: [3, 3, 3],
        a2_min: [1, 1, 1],
        a2_max: [3, 3, 3],
        mdt: [0x08, 0],
        size_x: 2,
        melee_rng: 0,
        hit_class: 1,
        base_weapon: *b"HTH",
        // No MonStats missile (MissA1..MissSQ empty, as on the installed zombie rows).
        missiles: [-1; 8],
        ..MonClass::default()
    };
    // Killable (bit 15).
    class.flags[1] |= 0x80;
    let mut aip = [[0i16; 3]; 8];
    aip[0] = [100, 100, 100];
    aip[1] = [20, 20, 20];
    aip[3] = [50, 50, 50];
    let ai = MonStatsAi { ai: 3, flags: [0x02, 0, 0, 0], aidist: [0; 3], aip, mdt: [0x08, 0], ..Default::default() };
    let percent = MonLvl { ac: [100; 6], th: [100; 6], hp: [100; 6], dm: [100; 6], xp: [100; 6] };
    let mut monster_anims = vec![AnimRecord::default_record(); 16];
    monster_anims[0] = record(10, None);
    monster_anims[1] = record(8, None);
    monster_anims[2] = record(8, None);
    monster_anims[3] = record(6, None);
    monster_anims[4] = record(12, Some(6));
    monster_anims[5] = record(12, Some(6));
    monster_anims[12] = record(1, None);
    monster_anims[15] = record(8, None);
    let ratio = 1024;
    let experience = ExperienceTable::from_rows(vec![
        [3, 3, 3, 3, 3, 3, 3, ratio],
        [0, 0, 0, 0, 0, 0, 0, ratio],
        [0, 0, 0, 0, 0, 0, 0, ratio],
        [500, 500, 500, 500, 500, 500, 500, ratio],
        [1500, 1500, 1500, 1500, 1500, 1500, 1500, ratio],
    ]);
    Rules {
        difficulty: 0,
        expansion: true,
        multiplayer: true,
        class,
        ai,
        monlvl: vec![percent; 4],
        experience,
        monster_anims,
        player_attack: vec![record(14, Some(7)); 7],
        states: fixture_states(),
        native_d2r: false,
        cold_divisor: 2,
    }
}

/// The fixture has 120 unflagged states and 360 stats. Each cold rate stat (67–69) uses eight signed
/// bits.
fn fixture_states() -> StateRules {
    let mut stats = vec![StatSend::default(); 360];
    for id in [67, 68, 69] {
        stats[id] = StatSend { bits: 8, signed: true, ..Default::default() };
    }
    StateRules { flags: vec![0; 120], stats, ..Default::default() }
}

fn player_spec() -> PlayerSpec {
    // Fixture barbarian stats (class 4, CharStats ToHitFactor 20).
    PlayerSpec { client: 0, strength: 30, dexterity: 20, armor_class: 10, tohit: 0, tohit_factor: 20, seed: (0x0BAD_F00D, 666), vitality: 25, energy: 10, stats: &[] }
}

fn host_client() -> HostClient {
    let unit = PlayerVitals {
        hitpoints: HP0,
        max_life: HP0,
        mana: 0x20 << 8,
        max_mana: 0x20 << 8,
        stamina: 0x80 << 8,
        max_stamina: 0x80 << 8,
        experience: 0,
        hpregen: 0,
        last_sent_hp_pct: 0x80,
        position: (100, 100),
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    };
    let client = Client {
        client_no: 1,
        guid: PLAYER_GUID,
        class: 4,
        char_name: b"Encounter".to_vec(),
        account: b"qa-monster2".to_vec(),
        level: 1,
        party_id: 0xFFFF,
        // Nearby rooms are already loaded, so the first client update completes joining.
        near_rooms_active: true,
        unit: Some(unit),
        ..Client::default()
    };
    HostClient { client, prime: None, join_frame: 0, room: 1, adjacent_rooms: vec![1] }
}

/// Two level-two players and a level-one victim, with a threshold every 1000 experience.
pub(crate) fn kill_award_area() -> live::Area {
    let mut rules = fixture_rules();
    rules.experience = ExperienceTable::from_rows(vec![
        [4, 4, 4, 4, 4, 4, 4, 0], [0; 8], [1000; 8], [2000; 8], [3000; 8], [4000; 8],
    ]);
    two_players_and_zombie(rules)
}

fn two_players_and_zombie(rules: Rules) -> live::Area {
    let mut players = [player_spec(), player_spec()];
    let mut game = crate::egress::frame::Game::default();
    for (index, player) in players.iter_mut().enumerate() {
        player.client = index;
        let mut client = host_client().client;
        client.guid += index as u32;
        client.room = Some(1);
        client.level = 2;
        let vitals = client.unit.as_mut().unwrap();
        vitals.position.0 += 3 * index as u32;
        vitals.experience = 1000;
        game.clients.push(client);
    }
    let victim = SpawnSpec { guid: ZOMBIE_GUID, x: 106, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    live::Area::new(rules, &game, &players, &[victim])
}

fn monster_attack_stats(unit: &live::Unit) -> (i32, i32, i32) {
    use live::stat;
    (unit.stat(stat::MINDAMAGE), unit.stat(stat::MAXDAMAGE), unit.stat(stat::TOHIT))
}

#[test]
fn monster_combat_scales_each_mode_from_the_stored_count_without_a_draw() {
    use live::stat;

    let mut rules = fixture_rules();
    rules.difficulty = 2;
    rules.class.a1_min[2] = 17;
    rules.class.a1_max[2] = 47;
    rules.class.a1_th[2] = 143;
    rules.class.a2_min[2] = 32;
    rules.class.a2_max[2] = 64;
    rules.class.a2_th[2] = 96;
    rules.class.s1_min[2] = 33;
    rules.class.s1_max[2] = 65;
    rules.class.s1_th[2] = 97;
    let mut area = two_players_and_zombie(rules);
    area.with_ctx(|ctx| {
        let seed = ctx.u(2).seed.words();
        for (count, anim, expected) in [
            (-1, mode::ATTACK1, (17, 47, 143)),
            (1, mode::ATTACK1, (17, 47, 143)),
            (2, mode::ATTACK1, (18, 49, 151)),
            (8, mode::ATTACK2, (46, 92, 138)),
            (9, mode::ATTACK2, (46, 92, 138)),
            (8, mode::CAST, (47, 93, 139)),
            (10, mode::SKILL1, (49, 97, 145)),
        ] {
            ctx.um(2).set(stat::MONSTER_PLAYERCOUNT, count);
            ctx.recalculate_combat_stats(2, anim);
            assert_eq!(monster_attack_stats(ctx.u(2)), expected, "count {count}, mode {anim}");
            assert_eq!(ctx.u(2).seed.words(), seed);
        }
    });
}

#[test]
fn monster_combat_checks_current_alignment_and_keeps_classic_penalties() {
    let mut rules = fixture_rules();
    rules.class.a1_min = [24; 3];
    rules.class.a1_max = [48; 3];
    rules.class.a1_th = [96; 3];
    let mut area = two_players_and_zombie(rules);
    area.with_ctx(|ctx| {
        let attack = |ctx: &mut live::Ctx<'_>| {
            ctx.recalculate_combat_stats(2, mode::ATTACK1);
            monster_attack_stats(ctx.u(2))
        };
        assert_eq!(attack(ctx), (24, 48, 96));
        ctx.st.rules.difficulty = 1;
        assert_eq!(attack(ctx), (25, 51, 102));
        assert!(live::quest_hooks::set_alignment(ctx.st, 2, 2, false));
        assert_eq!(attack(ctx), (24, 48, 96));
        live::quest_hooks::set_conversion(ctx.st, 2, true, false);
        assert_eq!(attack(ctx), (24, 48, 96));
        live::quest_hooks::set_conversion(ctx.st, 2, false, false);
        assert_eq!(attack(ctx), (25, 51, 102));
        ctx.st.rules.expansion = false;
        assert_eq!(attack(ctx), (20, 40, 64));
        ctx.st.rules.class.align = 1;
        assert_eq!(attack(ctx), (24, 48, 96));
    });
}

fn logon() -> Vec<u8> {
    let mut out = ClientMessage::JoinGame(c2s::JoinGame {
        token: 0x1234,
        game_id: 1,
        class_id: 4,
        version: 0x0e,
        product_constant: 0xED5DCC50,
        join_constant: 0x91A519B6,
        locale: 0,
        client_name: b"Encounter".to_vec(),
    })
    .encode();
    out.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    out
}

/// Left skill on unit (0x06) carries target type and ID.
fn left_skill_on(unit_type: u32, guid: u32) -> Vec<u8> {
    let mut out = vec![0x06];
    out.extend(unit_type.to_le_bytes());
    out.extend(guid.to_le_bytes());
    out
}

fn encounter(rules: Rules, zombie_at: (i32, i32), frames: u32, attacks: &[u32]) -> EncounterHost {
    EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: vec![SpawnSpec { guid: ZOMBIE_GUID, x: zombie_at.0, y: zombie_at.1, seed: (0x1357_9BDF, 666), room: 1, class: None, creation_level: None }],
        rules,
        frames,
        huffman: false,
        commands: attacks.iter().map(|&frame| (frame, Command::LeftSkillOnUnit { client: 0 })).collect(),
        loot: None,
    }
}

/// Serve `config`, connect one client that writes `script` and reads to EOF.
fn serve(config: EncounterHost, script: Vec<u8>) -> (Vec<u8>, EncounterReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || serve_encounter(&listener, &config));
    let mut wire = TcpStream::connect(address).unwrap();
    wire.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    wire.write_all(&script).unwrap();
    let mut received = Vec::new();
    wire.read_to_end(&mut received).unwrap();
    let report = server.join().unwrap().unwrap();
    (received, report)
}

/// Split a raw stream into server packets using the packet length table.
fn packets(stream: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(&stream[..2], &[0xAF, 0x00], "raw handshake");
    split_packets(&stream[2..])
}

fn split_packets(mut rest: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else {
            panic!("unsplittable server packet {:02x?}", &rest[..rest.len().min(16)])
        };
        out.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    out
}

fn monster_packets(all: &[Vec<u8>]) -> Vec<MonsterPacket> {
    all.iter()
        .filter(|packet| matches!(packet[0], 0x67..=0x6D | 0xAB | 0xAC))
        .filter_map(|packet| {
            let (decoded, size) = monsters::decode(packet).unwrap().unwrap();
            assert_eq!(size, packet.len());
            (decoded.unit_id().0 == ZOMBIE_GUID && decoded.is_monster()).then_some(decoded)
        })
        .collect()
}

fn npc_health(all: &[Vec<u8>]) -> Vec<Vec<u8>> {
    all.iter().filter(|packet| packet[0] == 0x0C && packet[2..6] == ZOMBIE_GUID.to_le_bytes()).cloned().collect()
}

/// 0x95 life: 15 bits after the opcode (LSB first).
fn vitals_life(all: &[Vec<u8>]) -> Vec<u16> {
    all.iter().filter(|p| p[0] == 0x95).map(|p| u16::from_le_bytes([p[1], p[2]]) & 0x7FFF).collect()
}

fn hits(report: &EncounterReport, attacker: u32) -> Vec<(u16, i32)> {
    report
        .events
        .iter()
        .filter_map(|event| match *event {
            Event::Hit { attacker: a, result, damage, .. } if a == attacker => Some((result, damage)),
            _ => None,
        })
        .collect()
}

fn player_ref() -> UnitRef {
    UnitRef { unit_type: 0, id: monsters::ServerUnitId(PLAYER_GUID) }
}

// ---- TCP encounters ----

/// An idle client beside a zombie sees its reveal, AI wake two frames later and subsequent attack.
#[test]
fn idle_client_is_charged_and_attacked_by_a_fixture_zombie() {
    let (stream, report) = serve(encounter(fixture_rules(), (108, 100), 400, &[]), logon());
    let all = packets(&stream);
    let zombie = monster_packets(&all);
    let log = format!("{:#?}\n{:02x?}", report.events, zombie);
    let MonsterPacket::Assign(assign) = &zombie[0] else { panic!("first zombie packet is 0xAC\n{log}") };
    assert_eq!((assign.class.0, assign.position.x, assign.position.y, assign.life.0), (5, 108, 100, 0x80));
    assert!(
        zombie.iter().any(|p| matches!(p, MonsterPacket::MoveToTarget { action: 0x18, target, .. } if *target == player_ref())),
        "Run toward the player\n{log}"
    );
    let attacks: Vec<_> = zombie
        .iter()
        .filter(|p| matches!(p, MonsterPacket::TargetActionAt { target, .. } if *target == player_ref()))
        .collect();
    assert!(attacks.len() >= 3, "repeated attacks\n{log}");
    for attack in &attacks {
        let modes = attack.modes();
        assert!(modes.contains(&(mode::ATTACK1 as u8)) || modes.contains(&(mode::ATTACK2 as u8)), "{attack:?}");
    }
    // The player's life drops by the applied damage (hpregen 0 in the fixture).
    let zombie_hits = hits(&report, 1);
    assert!(!zombie_hits.is_empty(), "{log}");
    let applied: i32 = zombie_hits.iter().filter(|(result, _)| result & 1 != 0).map(|(_, damage)| damage).sum();
    assert!(applied > 0, "at least one landed hit\n{log}");
    assert_eq!(report.final_hitpoints[0], HP0 - applied);
    let lives = vitals_life(&all);
    assert!(lives.iter().any(|&life| i32::from(life) < HP0 >> 8), "a 0x95 shows the lower life");
    assert!(lives.iter().all(|&life| i32::from(life) >= report.final_hitpoints[0] >> 8));
    // Shutdown and the final broadcast close the stream.
    assert_eq!(&stream[stream.len() - 3..], &[0xB0, 0x06, 0xB0]);
}

/// Attack an adjacent zombie with 0x06 until death and check the hit, death and corpse messages.
#[test]
fn client_kills_a_fixture_zombie_and_receives_the_experience() {
    let attacks: Vec<u32> = (30..400).step_by(20).collect();
    let mut script = logon();
    for _ in &attacks {
        script.extend(left_skill_on(1, ZOMBIE_GUID));
    }
    let (stream, report) = serve(encounter(fixture_rules(), (103, 100), 440, &attacks), script);
    check_kill(&stream, &report, 10);
}

fn check_kill(stream: &[u8], report: &EncounterReport, expected_gain: u32) {
    let all = packets(stream);
    let zombie = monster_packets(&all);
    let log = format!("{:#?}\n{:02x?}", report.events, zombie);
    let kill = report.events.iter().position(|e| matches!(e, Event::Kill { victim: 1, killer: 0, .. }));
    assert!(kill.is_some(), "the zombie dies\n{log}");
    let gains: Vec<_> = report.events.iter().filter_map(|e| match *e {
        Event::Experience { unit: 0, gain, total, .. } => Some((gain, total)),
        _ => None,
    }).collect();
    assert_eq!(gains, vec![(expected_gain, expected_gain)], "{log}");
    assert_eq!(report.final_experience[0], expected_gain);
    let xp = all.iter().position(|p| p[0] == 0x1A && p[1] as u32 == expected_gain || p[0] == 0x1B || p[0] == 0x1C);
    assert!(xp.is_some(), "experience packet on the wire");
    // Death occurs below one whole life point (0x100 in fixed point). Check that only the final hit
    // crosses that threshold.
    let (_, _, hp, max) = report.monsters[0];
    assert_eq!(hp, 0);
    let landed: Vec<i32> = hits(report, 0).iter().filter(|(r, d)| r & 1 != 0 && *d > 0).map(|(_, d)| *d).collect();
    let total: i32 = landed.iter().sum();
    let before_last = total - landed.last().unwrap();
    assert!(max - total < 0x100 && max - before_last >= 0x100, "{landed:?} vs {max}\n{log}");
    // Each nonlethal damaging hit sends a recovery or health update.
    let gethits = zombie.iter().filter(|p| matches!(p, MonsterPacket::Action { action: 6, .. })).count();
    if landed.len() > 1 {
        assert!(gethits + npc_health(&all).len() > 0, "hit announcements\n{log}");
    }
    // Death then Dead, both 0x69 without a target; nothing after Dead.
    let death = zombie.iter().position(|p| matches!(p, MonsterPacket::Action { action: 8, .. })).expect("0x69 Death");
    let MonsterPacket::Action { hit_class, .. } = zombie[death] else { unreachable!() };
    assert_ne!(hit_class, 0, "the last hit class rides on the Death message");
    assert!(zombie[death].direction().is_some());
    let dead = zombie.iter().position(|p| matches!(p, MonsterPacket::Action { action: 9, .. })).expect("0x69 Dead");
    assert!(dead > death);
    assert_eq!(dead, zombie.len() - 1, "{log}");
    assert_eq!(report.monsters[0].1, mode::DEAD);
}

/// Configure the fixture's attack flag and cold effect for state changes.
fn state_rules() -> Rules {
    let mut rules = fixture_rules();
    rules.class.flags2 |= 1 << 9;
    rules.class.cold_effect = [-50; 3];
    rules.class.min_hp = [1000; 3];
    rules.class.max_hp = [1000; 3];
    rules
}

/// The packets of the zombie's unit messages and states (and its 0x76), with 0xA4 preloads.
fn state_packets(all: &[Vec<u8>]) -> Vec<Vec<u8>> {
    all.iter()
        .filter(|p| match p[0] {
            0x76 | 0x99 | 0x9A | 0xA7..=0xAA => p[1] == 1 && p[2..6] == ZOMBIE_GUID.to_le_bytes(),
            0xA4 => true,
            _ => false,
        })
        .cloned()
        .collect()
}

fn zombie_msg(opcode: u8, tail: &[u8]) -> Vec<u8> {
    let mut p = vec![opcode, 1];
    p.extend(ZOMBIE_GUID.to_le_bytes());
    p.extend_from_slice(tail);
    p
}

/// Keep the idle player beyond charge range and inject timed state changes.
///
/// Reveal sends 0xAC, alignment and the monster update. At frame 40 queued messages precede the
/// state update. Hover text clears at frame 45 and the state expires at frame 50.
#[test]
fn idle_client_sees_queued_casts_and_state_deltas_in_order() {
    use super::unit_queue::QueuedMsg;
    const STATE: u32 = 40;
    let mut config = encounter(state_rules(), (130, 100), 80, &[]);
    let zombie = 1;
    config.commands = vec![
        (40, Command::Queue {
            unit: zombie,
            message: QueuedMsg::CastOnUnit { skill: 0x1F4, level: 3, target_type: 0, target_guid: PLAYER_GUID, item_effect: 2 },
        }),
        (40, Command::Queue { unit: zombie, message: QueuedMsg::Precache { class_id: 62 } }),
        (40, Command::Queue { unit: zombie, message: QueuedMsg::Precache { class_id: 23 } }),
        (40, Command::TimedState { source: zombie, target: zombie, state: STATE, frames: 10 }),
        (40, Command::HoverText { unit: zombie, frames: 5 }),
    ];
    let (stream, report) = serve(config, logon());
    let all = packets(&stream);
    let log = format!("{:#?}", report.events);
    let is_zombie = |p: &Vec<u8>, op: u8| p[0] == op && p[1] == 1 && p[2..6] == ZOMBIE_GUID.to_le_bytes();
    let add = all.iter().position(|p| p[0] == 0xAC && p[1..5] == ZOMBIE_GUID.to_le_bytes()).expect("0xAC");
    let list = all.iter().position(|p| is_zombie(p, 0xAA)).expect("0xAA");
    let update = all.iter().position(|p| p[0] == 0x6D && p[1..5] == ZOMBIE_GUID.to_le_bytes()).expect("0x6D");
    assert!(add < list && list < update, "reveal order {add} {list} {update}");
    let s = STATE as u8;
    assert_eq!(
        state_packets(&all),
        vec![
            // Hostile alignment sends state 105 without a stat.
            zombie_msg(0xAA, &[10, 0x69, 0xFE, 0x01]),
            zombie_msg(0x99, &[0xF4, 0x01, 3, 0, 1, 0, 0, 0, 2, 0]),
            vec![0xA4, 62, 0],
            vec![0xA4, 23, 0],
            zombie_msg(0xA7, &[s]),
            zombie_msg(0x76, &[]),
            zombie_msg(0xA9, &[s]),
        ],
        "{log}"
    );
}

/// A client with fixture item stats (stun length 10, cold 4-8 with length 100, prevent heal)
/// hits an adjacent fixture zombie, then stops.
///
/// Stun sends state 21 without stats. Cold sends state 11 with rate modifiers after the life update.
#[test]
fn attacking_client_applies_stun_cold_and_prevent_heal_states() {
    let attacks: Vec<u32> = (30..120).step_by(20).collect();
    let mut script = logon();
    for _ in &attacks {
        script.extend(left_skill_on(1, ZOMBIE_GUID));
    }
    let mut config = encounter(state_rules(), (103, 100), 400, &attacks);
    config.players[0].stats = &[(66, 10), (54, 4), (55, 8), (56, 100), (117, 1)];
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let states = state_packets(&all);
    let log = format!("{:#?}\n{:02x?}", report.events, states);
    let landed = hits(&report, 0).iter().filter(|(r, _)| r & 1 != 0).count();
    assert!(landed > 0, "at least one landed hit\n{log}");
    let cold = zombie_msg(0xA8, &[16, 11, 0x43, 0x9C, 0x89, 0x38, 0x17, 0x71, 0xFE, 0x0F]);
    let first = states.iter().position(|p| *p == cold).unwrap_or_else(|| panic!("0xA8(11)\n{log}"));
    assert_eq!(states[first + 1], zombie_msg(0xA7, &[21]), "{log}");
    // Prevent heal follows the hit roll, before the block and evasion checks, so it can arrive
    // with an attack that lands no damage; otherwise it follows 21 in the same delta.
    let heal = states.iter().position(|p| *p == zombie_msg(0xA7, &[52])).unwrap_or_else(|| panic!("0xA7(52)
{log}"));
    assert!(heal < first || heal == first + 2, "{log}");
    let shatter_on = zombie_msg(0xA7, &[107]);
    let shatter_off = zombie_msg(0xA9, &[107]);
    // Shatter flips follow each other: never two ons or two offs in a row.
    let flips: Vec<bool> = states.iter().filter_map(|p| (*p == shatter_on).then_some(true).or((*p == shatter_off).then_some(false))).collect();
    assert!(flips.windows(2).all(|w| w[0] != w[1]) && flips.first() != Some(&false), "{flips:?}\n{log}");
    assert_eq!(states.iter().filter(|p| **p == zombie_msg(0xA7, &[52])).count(), 1, "prevent heal refreshes silently");
    // The stun can end between hits 20 frames apart and start again; the final changes are the
    // stun end, then the cold end, and neither state starts again.
    let last = |packet: Vec<u8>| states.iter().rposition(|p| *p == packet);
    let stun_end = last(zombie_msg(0xA9, &[21])).unwrap_or_else(|| panic!("0xA9(21)\n{log}"));
    let cold_end = last(zombie_msg(0xA9, &[11])).unwrap_or_else(|| panic!("0xA9(11)\n{log}"));
    assert!(stun_end < cold_end, "{log}");
    assert!(last(zombie_msg(0xA7, &[21])).unwrap() < stun_end && last(cold.clone()).unwrap() < cold_end, "{log}");
    assert_eq!(states.iter().filter(|p| **p == zombie_msg(0xA9, &[11])).count(), 1, "the cold list is refreshed, not replaced");
}

/// Give the adjacent zombie sand leaper behavior and enable hit recovery and knockback.
///
/// An unfrozen sand leaper converts hit recovery to knockback with path type 8 and distance 10.
/// Completion restores movement and restarts AI.
#[test]
fn sand_leaper_hits_knock_back_instead_of_get_hit() {
    let attacks: Vec<u32> = (30..200).step_by(20).collect();
    let mut script = logon();
    for _ in &attacks {
        script.extend(left_skill_on(1, ZOMBIE_GUID));
    }
    let mut rules = state_rules();
    rules.class.base_id = 0x4E;
    rules.class.mdt[1] |= 0x20;
    let (stream, report) = serve(encounter(rules, (103, 100), 260, &attacks), script);
    let log = format!("{:#?}", report.events);
    let get_hit_frames: Vec<u32> = report
        .events
        .iter()
        .filter_map(|e| match *e {
            Event::Hit { frame, attacker: 0, result, .. } if result & 4 != 0 => Some(frame),
            _ => None,
        })
        .collect();
    let modes: Vec<(u32, u32)> = report
        .events
        .iter()
        .filter_map(|e| match *e {
            Event::Mode { frame, unit: 1, mode } => Some((frame, mode)),
            _ => None,
        })
        .collect();
    assert!(!get_hit_frames.is_empty(), "a hit with the GetHit flag\n{log}");
    assert!(modes.iter().all(|&(_, m)| m != 3), "no GetHit mode\n{log}");
    let knockbacks: Vec<u32> = modes.iter().filter(|&&(_, m)| m == 13).map(|&(f, _)| f).collect();
    assert_eq!(knockbacks, get_hit_frames, "{log}");
    let updates = monster_packets(&packets(&stream));
    assert!(updates.iter().any(|p| matches!(p, MonsterPacket::Move {
        action: 0x14, steps_or_distance: 10, path_type: 11, ..
    })), "{updates:?}");
}

fn read_member(archives: &mut crate::data_source::DataSource, member: &str) -> Vec<u8> {
    archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes
}

/// Load class 5 for the Blood Moor zombie from the installed tables.
fn installed_rules() -> Rules {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let monstats = read_member(&mut archives, MONSTATS_MEMBER);
    let monstats2 = read_member(&mut archives, MONSTATS2_MEMBER);
    let anim = AnimData::parse(&read_member(&mut archives, ANIMDATA_MEMBER)).unwrap();
    let class = MonClassTable::parse(&monstats, &monstats2, &anim).unwrap().class(5).unwrap().clone();
    let ai = MonStatsTable::parse(&monstats, &monstats2).unwrap().ai(5).unwrap().clone();
    let monlvl_table = MonLvlTable::parse(&read_member(&mut archives, MONLVL_MEMBER)).unwrap();
    let monlvl = (0..monlvl_table.len()).map(|level| *monlvl_table.row(level).unwrap()).collect();
    let experience = ExperienceTable::parse(&read_member(&mut archives, EXPERIENCE_MEMBER)).unwrap();
    let monster_anims = anim.monster_records(&class);
    let player_attack = anim.roster.tokens().iter().map(|class| anim.record_or_default(&format!("{class}A1HTH"))).collect();
    let states = StateRules::parse(&read_member(&mut archives, STATES_MEMBER), &read_member(&mut archives, ITEMSTATCOST_MEMBER)).unwrap();
    let cold_divisor = monster_cold_divisor(&read_member(&mut archives, DIFFICULTYLEVELS_MEMBER), 0).unwrap();
    Rules {
        difficulty: 0,
        expansion: true,
        multiplayer: true,
        class,
        ai,
        monlvl,
        experience,
        monster_anims,
        player_attack,
        states,
        native_d2r: false,
        cold_divisor,
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_monster_knockback_uses_the_get_hit_animation() {
    let rules = installed_rules();
    let hit = &rules.monster_anims[mode::GET_HIT as usize];
    let knockback = &rules.monster_anims[mode::KNOCKBACK as usize];
    assert_eq!(&hit.name[2..4], b"GH");
    assert_eq!(knockback.name, hit.name);
    assert_eq!(knockback.frames, hit.frames);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_nightmare_zombie_keeps_spawn_scaling_after_a_player_leaves() {
    let mut rules = installed_rules();
    rules.difficulty = 1;
    let mut area = two_players_and_zombie(rules);
    area.remove_player(1);
    // Returning to Neutral rebuilds the first attack from the level-scaled values
    // (18, 43, 774), with one extra sixteenth for the second player at spawn.
    area.with_ctx(|ctx| ctx.end_of_frame_ai_dispatch(2));
    assert_eq!(monster_attack_stats(&area.st.units[2]), (19, 45, 822));
}

/// Scale zombie kill experience by the level's multiplayer experience column and the class
/// percentage.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_zombie_encounter_charges_dies_and_pays_experience() {
    let rules = installed_rules();
    assert_eq!(rules.class.token(), "ZM");
    assert_eq!(rules.ai.ai, 3, "ThinkZombie");
    let level = i32::from(rules.class.level[0]);
    let row = rules.monlvl[level as usize];
    let expected = apply_percent(row.xp[3], i32::from(rules.class.exp[0]), 100) as u32;
    let player_level = 1;
    assert_eq!(level, player_level, "zombie1 normal is level 1: no level penalty");

    // The idle client sees class 5 in 0xAC before the zombie approaches or wanders.
    let (stream, report) = serve(encounter(rules.clone(), (108, 100), 400, &[]), logon());
    let all = packets(&stream);
    let zombie = monster_packets(&all);
    let MonsterPacket::Assign(assign) = &zombie[0] else { panic!("0xAC first") };
    assert_eq!(assign.class.0, 5);
    // Hostile zombies start with alignment state 105 and no stat 172 because its value is zero.
    assert_eq!(state_packets(&all).first(), Some(&zombie_msg(0xAA, &[10, 0x69, 0xFE, 0x01])));
    assert!(zombie.len() > 1, "the zombie acts on its own\n{:#?}", report.events);

    let attacks: Vec<u32> = (30..1200).step_by(20).collect();
    let mut script = logon();
    for _ in &attacks {
        script.extend(left_skill_on(1, ZOMBIE_GUID));
    }
    let (stream, report) = serve(encounter(rules, (103, 100), 1240, &attacks), script);
    check_kill(&stream, &report, expected);
}

#[path = "../item/loot_tcp_tests.rs"]
mod loot_tcp;
