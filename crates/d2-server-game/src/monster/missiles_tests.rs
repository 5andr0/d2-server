//! Missile flight, impact, damage and AI integration tests.
//!
//! Check table coverage separately from behavior and TCP encounters.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use super::mon_skill_tests::installed_rules;
use super::*;
use crate::monster::ai::{AiHost, AiMonster, AiParam, run_think};
use crate::monster::damage::Damage;
use crate::monster::encounter::{EncounterHost, EncounterReport, serve_level_encounter};
use crate::monster::general_ai_table::{GENERAL_AI, SPECIAL_STATE_AI};
use crate::monster::live::ai_view::{AiView, LiveRoom, RoomWarps, SpawnRow};
use crate::monster::live::combat::{
    MissileArgs, MissileRow, cstat, missile_druid, missile_extra, missile_fns, mon_skill as ms, skill_ass, skill_cast,
    skill_nec, skills, summon,
};
use crate::monster::live::{Event, SpawnSpec, mode};

/// Check AI initializers and missile calculation parameters without installation data. Cover raw
/// fields, range, scaling and physical and elemental damage.
#[test]
fn missiles_ai_init_table_and_skill_missile_special_param_vectors() {
    // Build a synthetic area with a missile row at index 3 and skill bytecode invoking method 4.
    let mut rules = CombatRules::default();
    let mut mrow = MissileRow::default();
    mrow.param = [11, 22, 33, 44, 55];
    mrow.clt_param = [101, 102, 103, 104, 105];
    mrow.hit_par1 = 7;
    mrow.hit_par2 = 9;
    mrow.hit_par3 = 13;
    mrow.d_param = [15, 25];
    mrow.range = 40;
    mrow.lev_range = 3;
    mrow.min_damage = 10;
    mrow.max_damage = 20;
    mrow.hit_shift = 8;
    mrow.dmg_sym_per_calc = -1;
    mrow.e_dmg_sym_per_calc = -1;
    mrow.etype = 1;
    mrow.emin = 6;
    mrow.emax = 12;
    mrow.elen = 50;
    rules.missiles = vec![MissileRow::default(), MissileRow::default(), MissileRow::default(), mrow];
    rules.skills = vec![SkillRow::default(); 2].into();
    // Bytecode entries (8 bytes each): push missile_id=3, push param_id, call method 4, return.
    let test_cases: &[(u8, i32)] = &[
        (0, 11),                          // Param1
        (4, 55),                          // Param5
        (5, 101),                         // First client parameter.
        (10, 7),                          // sHitPar1
        (16, 15),                         // dParam1
        (18, 5),                          // level
        (0x13, 6),                        // Whole minimum elemental damage.
        (0x14, 12),                       // Whole maximum elemental damage.
        (0x15, 50),                       // Elemental duration.
        (0x18, 10),                       // Whole minimum physical damage.
        (0x19, 20),                       // Whole maximum physical damage.
        (0x1C, 40 + 3 * 5),               // Base range plus the per-level increment.
        (0x1D, 11 + 4 * 22),              // Param1 + (level - 1) * Param2
        (0x25, 7 + 4 * 9),                // sHitPar1 + (level - 1) * sHitPar2
    ];
    let mut skill_code = Vec::new();
    for &(param_id, _) in test_cases {
        skill_code.extend_from_slice(&[7, 3, 7, param_id as u8, 1, 4, 0, 0]);
    }
    rules.skill_code = skill_code.clone().into();

    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let mut area = Area::new(
        Rules {
            difficulty: 0,
            expansion: true,
            multiplayer: true,
            class: Default::default(),
            ai: Default::default(),
            monlvl: Vec::new(),
            experience: crate::monster::tables::ExperienceTable::from_rows(vec![[99; 8], [0; 8]]),
            monster_anims: Vec::new(),
            player_attack: Vec::new(),
            states: Default::default(),
            native_d2r: false,
            cold_divisor: 1,
        },
        &game,
        &[archer_spec()],
        &[],
    );
    area.st.combat.rules = Some(rules);

    // Exercise every general and special AI initializer through the live view.
    let mut missing_inits = Vec::new();
    area.with_ctx(|ctx| {
        let mut host = AiView { ctx, unit: 0 };
        for (table_name, entries) in [("GENERAL_AI", GENERAL_AI.as_slice()), ("SPECIAL_STATE_AI", SPECIAL_STATE_AI.as_slice())] {
            for (idx, entry) in entries.iter().enumerate() {
                if entry.init.is_empty() {
                    continue;
                }
                let mut m = AiMonster {
                    id: 1,
                    class_id: 0,
                    mode: 1,
                    act: 0,
                    seed: Seed::from_words(0x5555, 666),
                    ai: Default::default(),
                    stats: Default::default(),
                    vision: None,
                    flags: 0,
                };
                if !run_think(&mut host, &mut m, &AiParam::default(), entry.init) {
                    missing_inits.push(format!("{table_name}[{idx}]: {}", entry.init));
                }
            }
        }
    });
    assert!(missing_inits.is_empty(), "unported AI init functions: {missing_inits:?}");

    // Check missile special parameters through skill calculation method 4.
    let rows = area.st.combat.rules.as_ref().unwrap().skills.clone();
    let code = area.st.combat.rules.as_ref().unwrap().skill_code.clone();
    let mut view = skill_cast::UnitView::new(&mut area.st, 0);
    let mut calc = skills::SkillCalc::new(&rows, &code, &mut view);
    for (idx, &(param_id, want)) in test_cases.iter().enumerate() {
        let got = calc.calc((idx * 8) as i32, 0, 5);
        assert_eq!(got, want, "SkillsGetMissileSpecialParam(missile=3, param={param_id:#x}, lvl=5)");
    }
    assert!(calc.unported.is_empty(), "SkillsGetMissileSpecialParam must not log unported: {:?}", calc.unported);
}

/// Check every nonzero flight, hit and damage function in the installed missile table.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missiles_bin_full_coverage_all_do_hit_dmg_funcs() {
    let rules = &shared().rules;
    assert!(rules.missiles.len() > 500, "installed missiles.bin should have >500 rows, got {}", rules.missiles.len());

    let mut do_funcs = BTreeSet::new();
    let mut hit_funcs = BTreeSet::new();
    let mut dmg_funcs = BTreeSet::new();
    let mut sample_by_do: BTreeMap<i32, usize> = BTreeMap::new();
    let mut sample_by_hit: BTreeMap<i32, usize> = BTreeMap::new();
    let mut sample_by_dmg: BTreeMap<i32, usize> = BTreeMap::new();

    for (id, row) in rules.missiles.iter().enumerate() {
        if row.srv_do_func > 0 {
            do_funcs.insert(row.srv_do_func);
            sample_by_do.entry(row.srv_do_func).or_insert(id);
        }
        if row.srv_hit_func > 0 {
            hit_funcs.insert(row.srv_hit_func);
            sample_by_hit.entry(row.srv_hit_func).or_insert(id);
        }
        if row.srv_dmg_func > 0 {
            dmg_funcs.insert(row.srv_dmg_func);
            sample_by_dmg.entry(row.srv_dmg_func).or_insert(id);
        }
    }

    // Check that every configured flight function has a handler.
    let mut unported_do = Vec::new();
    for &d in &do_funcs {
        let covered = (0..=2).contains(&d)
            || missile_fns::PORTED_DO.contains(&d)
            || missile_druid::DRUID_PORTED_DO.contains(&d)
            || skill_ass::ASS_PORTED_DO.contains(&d)
            || skill_nec::NEC_PORTED_DO.contains(&d)
            || missile_extra::EXTRA_PORTED_DO.contains(&d);
        if !covered {
            unported_do.push(d);
        }
    }
    assert!(unported_do.is_empty(), "missiles.bin references unported srv_do_func: {unported_do:?}");

    // 2. Live dispatch check over every distinct srv_do_func, srv_hit_func, and srv_dmg_func.
    let zombie_rules = installed_rules(0);
    let game = crate::egress::frame::Game { clients: vec![placed_archer()], ..Default::default() };
    let spawns = [SpawnSpec { guid: 0x20, x: 104, y: 100, seed: (1, 666), room: 1, class: Some(0), creation_level: None }];
    let mut area = Area::with_classes(zombie_rules.clone(), vec![zombie_rules], &game, &[archer_spec()], &spawns, Default::default());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(rules.clone());
    let monster = 1u32;

    for (&func, &mid) in &sample_by_do {
        let before = area.st.events.len();
        let row = rules.missiles[mid];
        area.with_ctx(|ctx| ctx.missile_do_created(0, &row));
        let bad: Vec<&str> = area.st.events[before..]
            .iter()
            .filter_map(|e| if let Event::Unported { what, .. } = *e { Some(what) } else { None })
            .filter(|w| w.contains("do function"))
            .collect();
        assert!(bad.is_empty(), "srv_do_func {func} (missile {mid}) logged unported: {bad:?}");
    }

    for (&func, &mid) in &sample_by_hit {
        let args = MissileArgs {
            id: mid,
            skill: rules.missiles[mid].skill.max(1),
            level: 5,
            origin: Some((100, 100)),
            aim: (104, 100),
            activate: None,
            flag2: false,
            quantity: -1,
            velocity: None,
            frames: None,
            sub_loop: None,
        };
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).expect("missile created");
        let res = area.with_ctx(|ctx| ctx.missile_hit_function(guid, Some(monster)));
        assert!(res.is_some(), "srv_hit_func {func} (missile {mid}) returned None (unported!)");
    }

    for (&func, &mid) in &sample_by_dmg {
        let before = area.st.events.len();
        let args = MissileArgs {
            id: mid,
            skill: rules.missiles[mid].skill.max(1),
            level: 5,
            origin: Some((100, 100)),
            aim: (104, 100),
            activate: None,
            flag2: false,
            quantity: -1,
            velocity: None,
            frames: None,
            sub_loop: None,
        };
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).expect("missile created");
        let row = rules.missiles[mid];
        area.with_ctx(|ctx| {
            let mut flight = ctx.st.combat.flights.get(&guid).unwrap().clone();
            let mut dmg = Damage { phys: 1000, cold_len: 50, ..Damage::default() };
            ctx.missile_damage_function(&mut flight, &row, monster, &mut dmg);
        });
        let bad: Vec<&str> = area.st.events[before..]
            .iter()
            .filter_map(|e| if let Event::Unported { what, .. } = *e { Some(what) } else { None })
            .filter(|w| w.contains("damage function"))
            .collect();
        assert!(bad.is_empty(), "srv_dmg_func {func} (missile {mid}) logged unported: {bad:?}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missile_aura_attaches_empty_then_refreshes_stats_and_state_delta() {
    use crate::monster::states::delta_packets;

    let args = MissileArgs {
        id: 177, skill: 196, level: 2, origin: None, aim: (100, 100), activate: None,
        flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None,
    };
    let owner = SpawnSpec { guid: 0x20, x: 104, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
    // Finger Mage Spider has a duration formula but no fourth calculation.
    // Exercise both duration paths with the same nonzero aura stat.
    for (handler, result, duration) in [(19, 3, 40), (16, 0, 5)] {
        let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
        let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[owner]);
        area.st.rules.states = super::sorc::installed_states().clone();
        let mut rules = shared().rules.clone();
        assert_eq!(rules.missiles[args.id].srv_hit_func, 19);
        rules.missiles[args.id].srv_hit_func = handler;
        area.st.combat.rules = Some(rules);
        let guid = area.with_ctx(|ctx| ctx.creating_missile(1, &args)).unwrap();
        for (frame, opcode) in [(1, 0xA7), (2, 0xA8), (3, 0xA8)] {
            area.st.frame = frame;
            area.clear_update_data();
            let hit = area.with_game_ctx(Some(&mut game), |ctx| ctx.missile_hit_function(guid, Some(0)));
            assert_eq!(hit, Some(result));
            let player = &area.st.units[0];
            assert_ne!(player.update_link, 0);
            let list = &player.states.lists[player.states.by_state(84).unwrap()];
            assert_eq!(list.timeout, frame as i32 + duration);
            assert_eq!(list.base(26), if frame == 1 { 0 } else { -48 });
            let packets = delta_packets(0, player.guid, &player.states, &area.st.rules.states);
            assert_eq!(packets.len(), 1);
            assert_eq!(packets[0][0], opcode);
        }
    }
}

#[test]
fn baal_death_flight_and_untargeted_hit_share_one_quest_check() {
    use crate::quest::{Quests, Request, Target, int, session::take_requests, unit};

    let game = Game::default();
    let owner = SpawnSpec { guid: 20, x: 110, y: 105, seed: (3, 4), room: 0, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[], &[owner]);
    let mut rules = CombatRules::default();
    rules.missiles.resize(626, MissileRow::default());
    rules.missiles[625] = MissileRow { srv_do_func: 36, srv_hit_func: 57, range: 101, ..Default::default() };
    area.st.combat.rules = Some(rules);
    let baal = Target { guid: 20, class: 0x220, unit_type: unit::MONSTER, room: Some(0), x: 110, y: 105, mode: 0 };
    area.map_mut().add_width(Some(0), baal.x, baal.y, 1, 0x01);
    for (eligible, hit_first) in [(true, false), (true, true), (false, false), (false, true)] {
        let mut q = Quests::new(1, true, 0);
        let eve = q.find(int::EVE).unwrap();
        q.list[eve].not_intro = eligible;
        assert!(q.attach(baal.guid, int::EVE));
        area.with_ctx(|ctx| q.on_monster_killed(baal, None, None, ctx));
        assert_eq!(take_requests(&mut q), [Request::RoomPortalFlag { room: 0, on: true }]);
        assert!(area.st.combat.extra.portal_rooms.contains(&0));
        let missile = q.units.values().find(|t| t.unit_type == unit::MISSILE).copied().unwrap();
        assert_eq!((missile.class, missile.room, missile.x, missile.y), (625, Some(0), 110, 105));
        let guid = missile.guid;
        area.set_quests(q);
        area.with_ctx(|ctx| {
            assert_eq!(ctx.missile_hit_function(guid, Some(0)), Some(0));
            ctx.missile_step(guid);
        });
        assert_eq!(area.st.combat.missile_target_xy(guid), Some((0, 0)));
        assert!(area.quests().unwrap().requests.is_empty());
        area.with_ctx(|ctx| {
            if hit_first {
                assert_eq!(ctx.missile_hit_function(guid, None), Some(0));
            } else {
                ctx.missile_step(guid);
            }
        });
        assert_eq!(area.st.combat.missile_target_xy(guid), Some((1, 0)));
        area.quests_mut().unwrap().list[eve].not_intro = !eligible;
        area.with_ctx(|ctx| {
            ctx.missile_step(guid);
            assert_eq!(ctx.missile_hit_function(guid, None), Some(0));
        });
        let mut expected = Vec::new();
        if eligible {
            expected.push(Request::SpawnTyrael { at: missile });
        }
        expected.push(Request::RoomPortalFlag { room: 0, on: false });
        assert!(!area.st.combat.extra.portal_rooms.contains(&0));
        assert_eq!(take_requests(area.quests_mut().unwrap()), expected);
    }
}

/// Exercise flight, impact, damage and live AI callbacks together.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missiles_do_hit_dmg_and_live_ai_behaviors() {
    let base_rules = &shared().rules;
    let zombie_rules = installed_rules(0);
    let game = crate::egress::frame::Game { clients: vec![placed_archer()], ..Default::default() };
    let spawns = [
        SpawnSpec { guid: 0x20, x: 105, y: 100, seed: (1, 666), room: 1, class: Some(0), creation_level: None },
        SpawnSpec { guid: 0x21, x: 102, y: 100, seed: (2, 666), room: 1, class: Some(0), creation_level: None },
    ];
    let mut area = Area::with_classes(zombie_rules.clone(), vec![zombie_rules.clone()], &game, &[archer_spec()], &spawns, Default::default());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.rules = Some(base_rules.clone());
    area.st.units[0].set(stat::MAXHP, 400 << 8);
    area.st.units[0].set(stat::HITPOINTS, 100 << 8);
    area.st.units[0].set(cstat::MAXMANA, 400 << 8);
    area.st.units[0].set(cstat::MANA, 100 << 8);
    area.st.units[0].set(cstat::DAMAGEPERCENT, 50);
    area.st.units[0].set(stat::LEVEL, 30);
    // Give room 1 open map cells in 80..130.
    area.set_rooms([(1, LiveRoom { rect: [80, 80, 50, 50], near: vec![1], seed: Seed::from_words(0x1234, 666), town: false, los_draw: false, level: 2, populated: true })]);

    let hero = 0u32;
    let m1 = 1u32;
    let m2 = 2u32;
    let mut fails: Vec<String> = Vec::new();
    let mut check = |name: &str, ok: bool, detail: String| {
        if !ok {
            fails.push(format!("{name}: {detail}"));
        }
    };

    // Helper: push a synthetic missile row and return its missile ID.
    let push_row = |area: &mut Area, row: MissileRow| -> usize {
        let missiles = &mut area.st.combat.rules.as_mut().unwrap().missiles;
        let id = missiles.len();
        missiles.push(row);
        id
    };

    let spawn_m = |area: &mut Area, owner: UnitId, mid: usize, skill: i32, level: i32, origin: (i32, i32), aim: (i32, i32)| -> u32 {
        let a = MissileArgs {
            id: mid,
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
        };
        area.with_ctx(|ctx| ctx.creating_missile(owner, &a)).expect("spawn missile")
    };

    // Level 10 gives a step of 5, radius 8 and period 5.
    let sub_dummy = push_row(&mut area, MissileRow { srv_do_func: 1, range: 10, vel: 0, ..Default::default() });
    let do8_id = push_row(&mut area, MissileRow {
        srv_do_func: 8,
        sub_missile: [sub_dummy as i32, -1, -1],
        param: [3, 10, 2, 0, 0],
        range: 20,
        vel: 0,
        ..Default::default()
    });
    let g8 = spawn_m(&mut area, m1, do8_id, 0, 10, (100, 100), (100, 100));
    let launches_before = area.st.combat.events.len();
    // Run 6 steps: elapsed=0 (0%5==0) and elapsed=5 (5%5==0) spawn sub_dummy.
    for _ in 0..6 {
        area.with_ctx(|ctx| ctx.missile_step(g8));
    }
    let spawned8 = area.st.combat.events[launches_before..]
        .iter()
        .filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy))
        .count();
    check("Do 8 MonBlizzCenter", spawned8 == 2, format!("expected 2 spawns at elapsed 0 & 5, got {spawned8}"));

    // Check lightning, wall and trail effects after movement.
    for &(label, do_fn) in &[("Do 9 BatLightningBolt", 9), ("Do 12 DiabWallMaker", 12), ("Do 24 SubMissileTrail", 24)] {
        let mid = push_row(&mut area, MissileRow {
            srv_do_func: do_fn,
            sub_missile: [sub_dummy as i32, -1, -1],
            range: 20,
            vel: 16,
            max_vel: 16,
            ..Default::default()
        });
        let g = spawn_m(&mut area, m1, mid, 0, 1, (100, 100), (110, 100));
        let before = area.st.combat.events.len();
        for _ in 0..4 {
            area.with_ctx(|ctx| ctx.missile_step(g));
        }
        let spawned = area.st.combat.events[before..]
            .iter()
            .filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy))
            .count();
        check(label, spawned >= 1, format!("expected >=1 trail sub-missiles, got {spawned}"));
    }

    // Steer every two frames with maximum distance 20 and step 3.
    let do11_id = push_row(&mut area, MissileRow {
        srv_do_func: 11,
        param: [2, 20, 3, 0, 0],
        range: 20,
        vel: 8,
        max_vel: 8,
        size: 1,
        ..Default::default()
    });
    let g11 = spawn_m(&mut area, hero, do11_id, 0, 1, (100, 100), (100, 110));
    area.st.combat.flights.get_mut(&g11).unwrap().target = Some(m1); // m1 is at (105, 100)
    // remaining=20 (20%2==0): nudges sp1 toward (100+3, 100) = (103, 100).
    let row11 = area.st.combat.rules.as_ref().unwrap().missiles[do11_id];
    area.with_ctx(|ctx| ctx.missile_do_before(g11, &row11));
    let sp1_11 = area.st.combat.flights[&g11].sp1;
    check("Do 11 FingerMageSpider", sp1_11 == (103, 100), format!("expected sp1 (103, 100), got {sp1_11:?}"));

    // Check the Grim Ward totem's timed curse and nearby terror effect.
    let g14_curse = spawn_m(&mut area, hero, 250, 66 /* Amplify Damage */, 5, (100, 100), (100, 100));
    area.with_ctx(|ctx| ctx.missile_step(g14_curse));
    check(
        "Do 14 GrimWard CastCurseAoE",
        area.st.units[m2 as usize].state(9 /* Amplify Damage */),
        format!("expected m2 cursed at totem, state(9)={}", area.st.units[m2 as usize].state(9)),
    );
    // War Cry from the totem emits 64 missiles in a ring.
    let warcry_skill = area
        .st
        .combat
        .rules
        .as_ref()
        .unwrap()
        .skills
        .iter()
        .position(|r| r.srvdofunc == 68 && r.srvmissile[1] >= 0)
        .expect("installed WarCry skill with srvmissile[1]") as i32;
    let warcry_missile = area.st.combat.rules.as_ref().unwrap().skills[warcry_skill as usize].srvmissile[1];
    let do14_id = push_row(&mut area, MissileRow {
        srv_do_func: 14,
        param: [5, 68, 0, 0, 0],
        range: 20,
        vel: 0,
        ..Default::default()
    });
    let g14 = spawn_m(&mut area, hero, do14_id, warcry_skill, 5, (100, 100), (100, 100));
    let before14 = area.st.combat.events.len();
    area.with_ctx(|ctx| ctx.missile_step(g14));
    let scare_guids: Vec<u32> = area.st.combat.events[before14..]
        .iter()
        .filter_map(|e| if let MissileEvent::Launch { guid, missile, .. } = *e { (missile == warcry_missile as usize).then_some(guid) } else { None })
        .collect();
    check(
        "Do 14 GrimWard ring",
        scare_guids.len() == 64 && area.st.combat.flights[&scare_guids[0]].target_xy.0 == g14 as i32,
        format!("expected 64 ring missiles linked to totem, got {}", scare_guids.len()),
    );
    let hit28_id = push_row(&mut area, MissileRow { srv_hit_func: 28, range: 10, ..Default::default() });
    let gh28 = spawn_m(&mut area, hero, hit28_id, 150 /* Grim Ward */, 5, (100, 100), (102, 100));
    area.st.combat.flights.get_mut(&gh28).unwrap().target_xy.0 = g14 as i32;
    let r28 = area.with_ctx(|ctx| ctx.missile_hit_function(gh28, Some(m2)));
    check(
        "Hit 28 ApplyTerrorNearMinion",
        r28 == Some(1) && area.st.units[m2 as usize].state(56 /* Terror */),
        format!("res={r28:?} terror={}", area.st.units[m2 as usize].state(56)),
    );

    // Cairn Stones timing.
    let do17_id = push_row(&mut area, MissileRow {
        srv_do_func: 17,
        sub_missile: [sub_dummy as i32, -1, -1],
        param: [2, 2, 4, 38 /* Tristram */, 5],
        range: 12,
        vel: 0,
        ..Default::default()
    });
    let g17 = spawn_m(&mut area, hero, do17_id, 0, 1, (100, 100), (100, 100));
    let expected_room = area.st.map.room_at(100, 100).unwrap();
    area.st.combat.extra.portal_rooms.insert(expected_room);
    area.st.combat.extra.log.clear();
    for _ in 0..8 {
        area.with_ctx(|ctx| ctx.missile_step(g17));
    }
    let portal17 = area.st.combat.extra.log.iter().filter(|e| matches!(e, missile_extra::ExtraMissileEvent::SpawnPortal { level: 38, .. })).count();
    check(
        "Do 17 CairnStones portal",
        portal17 == 1 && !area.st.combat.extra.portal_rooms.contains(&expected_room),
        format!("portals={portal17} rooms={:?} expected={expected_room}", area.st.combat.extra.portal_rooms),
    );

    // A multiple of four before opening must not consume scatter draws. The opening
    // frame itself drops gold, even if the chest is no longer present.
    use missile_extra::TowerChestEffect::{Gold, Open, Sound};
    let do18_id = push_row(&mut area, MissileRow {
        srv_do_func: 18,
        param: [4, 1, 3, 0, 0],
        range: 12,
        vel: 0,
        ..Default::default()
    });
    let g18 = spawn_m(&mut area, hero, do18_id, 0, 1, (100, 100), (100, 100));
    area.st.combat.set_missile_target_x(g18, 0x70);
    let mut seed = area.st.combat.flights[&g18].seed.clone();
    let mut scatter = || Gold((97 + seed.draw_below(7) as i32, 97 + seed.draw_below(7) as i32));
    for cur in (1..=12).rev() {
        assert_eq!(area.st.combat.missile_target_xy(g18), Some((0x70, i32::from(cur < 8))));
        let mut effects = Vec::new();
        area.with_ctx(|ctx| ctx.missile_step_with(g18, &mut |st, _, room, effect| {
            let flight = &st.combat.flights[&g18];
            assert_eq!(flight.remaining, cur);
            assert_eq!(flight.target_xy.1, i32::from(!matches!(effect, Open(_))));
            effects.push((room, effect));
        }));
        let expected = match cur {
            8 => vec![(expected_room, Open(0x70)), (expected_room, scatter())],
            4 => vec![(expected_room, scatter())],
            1 => vec![(expected_room, Sound(0x70))],
            _ => Vec::new(),
        };
        assert_eq!(effects, expected, "frame {cur}");
    }
    assert_eq!(area.st.combat.missile_target_xy(g18), None);

    // Place a selectable corpse near Radament's death effect.
    area.st.units[m2 as usize].mode = mode::DEAD;
    area.st.classes[0].class.flags2 |= 1 << 7; // corpseSel
    area.st.rules.class.flags2 |= 1 << 7;
    let do19_id = push_row(&mut area, MissileRow { srv_do_func: 19, range: 2, vel: 0, ..Default::default() });
    let g19 = spawn_m(&mut area, hero, do19_id, 0, 1, (100, 100), (100, 100));
    area.st.combat.flights.get_mut(&g19).unwrap().remaining = 1; // The last frame guarantees redemption with mana.
    area.with_ctx(|ctx| ctx.missile_step(g19));
    check("Do 19 RadamentDeath", area.st.units[m2 as usize].state(99 /* Redeemed */), "corpse must gain STATE_redeemed on frame 1".into());

    // Check distraction, lightning trails, vines, twin waves and Tiger Fury.
    let do22_id = push_row(&mut area, MissileRow {
        srv_do_func: 22,
        sub_missile: [sub_dummy as i32, -1, -1],
        param: [2, 0, 0, 0, 0],
        range: 15,
        vel: 16,
        max_vel: 16,
        ..Default::default()
    });
    let g22 = spawn_m(&mut area, hero, do22_id, 0, 1, (100, 100), (106, 100));
    let before22 = area.st.combat.events.len();
    for _ in 0..3 {
        area.with_ctx(|ctx| ctx.missile_step(g22));
    }
    let perp22 = area.st.combat.flights[&g22].target_xy;
    let spawned22 = area.st.combat.events[before22..]
        .iter()
        .filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy))
        .count();
    check("Do 22 LightningTrailingJavelin", perp22.0 == 0 && perp22.1 > 0 && spawned22 >= 2, format!("perp={perp22:?} spawned={spawned22}"));

    let do26_id = push_row(&mut area, MissileRow { srv_do_func: 26, sub_missile: [sub_dummy as i32, -1, -1], param: [3, 0, 0, 0, 0], range: 10, vel: 0, ..Default::default() });
    let g26 = spawn_m(&mut area, hero, do26_id, 0, 1, (100, 100), (100, 100));
    let before26 = area.st.combat.events.len();
    for _ in 0..4 {
        area.with_ctx(|ctx| ctx.missile_step(g26));
    }
    let spawned26 = area.st.combat.events[before26..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Do 26 Vines", spawned26 == 2, format!("expected 2 spawns (elapsed 0 & 3), got {spawned26}"));

    let do31_id = push_row(&mut area, MissileRow { srv_do_func: 31, sub_missile: [sub_dummy as i32, -1, -1], range: 12, vel: 16, max_vel: 16, ..Default::default() });
    let g31 = spawn_m(&mut area, hero, do31_id, 0, 1, (100, 100), (110, 100));
    area.st.combat.flights.get_mut(&g31).unwrap().target_xy = (0, 4);
    let before31 = area.st.combat.events.len();
    for _ in 0..3 {
        area.with_ctx(|ctx| ctx.missile_step(g31));
    }
    let spawned31 = area.st.combat.events[before31..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Do 31 TwinWaveMaker", spawned31 >= 2 && spawned31 % 2 == 0, format!("expected even pair spawns, got {spawned31}"));

    let do32_id = push_row(&mut area, MissileRow { srv_do_func: 32, sub_missile: [sub_dummy as i32, -1, -1], param: [2, 0, 0, 0, 0], range: 12, vel: 16, max_vel: 16, ..Default::default() });
    let g32 = spawn_m(&mut area, hero, do32_id, 0, 1, (100, 100), (110, 100));
    let before32 = area.st.combat.events.len();
    for _ in 0..3 {
        area.with_ctx(|ctx| ctx.missile_step(g32));
    }
    let spawned32 = area.st.combat.events[before32..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Do 32 TigerFury", spawned32 >= 1, format!("expected trail spawns, got {spawned32}"));

    let do21_id = push_row(&mut area, MissileRow { srv_do_func: 21, sub_missile: [sub_dummy as i32, -1, -1], range: 20, vel: 0, ..Default::default() });
    let g21 = spawn_m(&mut area, hero, do21_id, 0, 1, (102, 100), (102, 100));
    area.st.combat.flights.get_mut(&g21).unwrap().moved = true;
    area.with_ctx(|ctx| ctx.missile_step(g21));
    check("Do 21 Distraction", area.st.combat.flights.contains_key(&g21), "Distraction follows live owner via BladeCreeper".into());

    // Carrion Vine restores life and Solar Creeper restores mana after a delay.
    let do29_id = push_row(&mut area, MissileRow { srv_do_func: 29, param: [2, 0, 0, 0, 0], range: 10, prog_overlay: 42, ..Default::default() });
    let g29 = spawn_m(&mut area, hero, do29_id, 231, 5, (100, 100), (100, 100));
    let hp_before = area.st.units[hero as usize].stat(stat::HITPOINTS);
    for _ in 0..3 {
        area.with_ctx(|ctx| ctx.missile_step(g29));
    }
    let hp_after = area.st.units[hero as usize].stat(stat::HITPOINTS);
    check("Do 29 RecyclerDelay", hp_after > hp_before && area.st.combat.overlays.get(&hero) == Some(&42), format!("hp {hp_before}->{hp_after}, overlay={:?}", area.st.combat.overlays.get(&hero)));

    let do33_id = push_row(&mut area, MissileRow { srv_do_func: 33, param: [2, 0, 0, 0, 0], range: 10, prog_overlay: 43, ..Default::default() });
    let g33 = spawn_m(&mut area, hero, do33_id, 241, 5, (100, 100), (100, 100));
    let mana_before = area.st.units[hero as usize].stat(cstat::MANA);
    for _ in 0..3 {
        area.with_ctx(|ctx| ctx.missile_step(g33));
    }
    let mana_after = area.st.units[hero as usize].stat(cstat::MANA);
    check("Do 33 VineRecyclerDelay", mana_after > mana_before && area.st.combat.overlays.get(&hero) == Some(&43), format!("mana {mana_before}->{mana_after}"));

    // Check Baal's taunts, portal effects and timed child slots.
    let do34_id = push_row(&mut area, MissileRow {
        srv_do_func: 34,
        sub_missile: [sub_dummy as i32, -1, -1],
        param: [2, 2, 0, 0, 0],
        range: 10,
        vel: 0,
        ..Default::default()
    });
    let g34 = spawn_m(&mut area, m1, do34_id, 0, 1, (100, 100), (100, 100));
    let before34 = area.st.combat.events.len();
    for _ in 0..4 {
        area.with_ctx(|ctx| ctx.missile_step(g34));
    }
    let spawned34 = area.st.combat.events[before34..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Do 34 BaalTauntControl", spawned34 == 1, format!("expected 1 spawn at elapsed=2, got {spawned34}"));

    let do36_id = push_row(&mut area, MissileRow { srv_do_func: 36, range: 0x64, vel: 0, ..Default::default() });
    let g36 = spawn_m(&mut area, m1, do36_id, 0, 1, (100, 100), (100, 100));
    area.st.combat.extra.log.clear();
    area.with_ctx(|ctx| ctx.missile_step(g36));
    area.with_ctx(|ctx| ctx.missile_step(g36));
    let tyrael36 = area.st.combat.extra.log.iter().filter(|e| matches!(e, missile_extra::ExtraMissileEvent::SpawnTyrael { .. })).count();
    check("Do 36 BaalFxControl", tyrael36 == 1, format!("expected exactly 1 Tyrael trigger, got {tyrael36}"));

    let do37_id = push_row(&mut area, MissileRow {
        srv_do_func: 37,
        sub_missile: [sub_dummy as i32, sub_dummy as i32, sub_dummy as i32],
        param: [1, 2, 3, 0, 0],
        range: 10,
        vel: 0,
        ..Default::default()
    });
    let g37 = spawn_m(&mut area, hero, do37_id, 0, 1, (100, 100), (100, 100));
    let before37 = area.st.combat.events.len();
    for _ in 0..5 {
        area.with_ctx(|ctx| ctx.missile_step(g37));
    }
    let spawned37 = area.st.combat.events[before37..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Do 37 SrvDoFn37_Unused", spawned37 == 3, format!("expected 3 spawns at elapsed 1,2,3, got {spawned37}"));

    // A stride of eight selects eight spread directions and returns 3.
    let hit5_id = push_row(&mut area, MissileRow { srv_hit_func: 5, hit_sub_missile: [sub_dummy as i32, -1, -1, -1], hit_par1: 8, range: 10, ..Default::default() });
    let gh5 = spawn_m(&mut area, hero, hit5_id, 0, 1, (100, 100), (105, 100));
    let before5 = area.st.combat.events.len();
    let r5 = area.with_ctx(|ctx| ctx.missile_hit_function(gh5, Some(m1)));
    let n5 = area.st.combat.events[before5..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Hit 5 SpawnSpreadSubMissiles", r5 == Some(3) && n5 == 8, format!("r={r5:?} n={n5}"));

    // Spawn a class-zero zombie on impact.
    let hit6_id = push_row(&mut area, MissileRow { srv_hit_func: 6, hit_par1: 0, hit_par2: 1, range: 10, ..Default::default() });
    let gh6 = spawn_m(&mut area, hero, hit6_id, 0, 1, (100, 100), (105, 100));
    let units_before = area.st.units.len();
    let r6 = area.with_ctx(|ctx| ctx.missile_hit_function(gh6, None));
    check("Hit 6 SpawnMonsterAtHit", r6 == Some(1) && area.st.units.len() == units_before + 1, format!("r={r6:?} units {}->{}", units_before, area.st.units.len()));

    // Block hits until 15 of 20 frames have elapsed.
    let hit50_id = push_row(&mut area, MissileRow { srv_hit_func: 50, hit_par1: 5, range: 20, ..Default::default() });
    let gh50 = spawn_m(&mut area, hero, hit50_id, 0, 1, (100, 100), (105, 100));
    area.st.combat.flights.get_mut(&gh50).unwrap().remaining = 10; // elapsed=10 < 15 -> 2
    let r50a = area.with_ctx(|ctx| ctx.missile_hit_function(gh50, Some(m1)));
    area.st.combat.flights.get_mut(&gh50).unwrap().remaining = 4; // elapsed=16 >= 15 -> 0
    let r50b = area.with_ctx(|ctx| ctx.missile_hit_function(gh50, Some(m1)));
    check("Hit 50 BlockHitUntilFrame", r50a == Some(2) && r50b == Some(0), format!("early={r50a:?} late={r50b:?}"));

    // Stride two picks four of eight directions.
    let hit52_id = push_row(&mut area, MissileRow { srv_hit_func: 52, hit_sub_missile: [sub_dummy as i32, -1, -1, -1], hit_par1: 2, range: 10, ..Default::default() });
    let gh52 = spawn_m(&mut area, hero, hit52_id, 0, 1, (100, 100), (105, 100));
    let before52 = area.st.combat.events.len();
    let r52 = area.with_ctx(|ctx| ctx.missile_hit_function(gh52, None));
    let n52 = area.st.combat.events[before52..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Hit 52 SpawnEightDirectionSubMissiles", r52 == Some(1) && n52 == 4, format!("r={r52:?} n={n52}"));

    // Drain 50 of the player's 200 mana. Monsters remain unaffected.
    area.st.units[hero as usize].set(cstat::MANA, 200 << 8);
    let hit55_id = push_row(&mut area, MissileRow { srv_hit_func: 55, hit_par1: 25, range: 10, ..Default::default() });
    let gh55 = spawn_m(&mut area, m1, hit55_id, 0, 1, (100, 100), (100, 100));
    let r55_mon = area.with_ctx(|ctx| ctx.missile_hit_function(gh55, Some(m1)));
    let r55_plr = area.with_ctx(|ctx| ctx.missile_hit_function(gh55, Some(hero)));
    check("Hit 55 DrainTargetManaPercent", r55_mon == Some(2) && r55_plr == Some(2) && area.st.units[hero as usize].stat(cstat::MANA) == (150 << 8), format!("mana={}", area.st.units[hero as usize].stat(cstat::MANA) >> 8));

    // Combine eight outer and five inner missiles.
    let hit59_id = push_row(&mut area, MissileRow { srv_hit_func: 59, hit_sub_missile: [sub_dummy as i32, -1, -1, -1], hit_par1: 3, range: 10, ..Default::default() });
    let gh59 = spawn_m(&mut area, hero, hit59_id, 0, 1, (100, 100), (105, 100));
    let before59 = area.st.combat.events.len();
    let r59 = area.with_ctx(|ctx| ctx.missile_hit_function(gh59, None));
    let n59 = area.st.combat.events[before59..].iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == sub_dummy)).count();
    check("Hit 59 SpawnDualRadialSubMissiles", r59 == Some(1) && n59 == 13, format!("r={r59:?} n={n59}"));

    // Only non-hireling owners suppress treasure drops.
    let dmg6_row = MissileRow { srv_dmg_func: 6, ..Default::default() };
    let mut dummy_flight = area.st.combat.flights[&gh5].clone();
    dummy_flight.owner = m1;
    let mut d = Damage { phys: 100, ..Damage::default() };
    area.with_ctx(|ctx| ctx.missile_damage_function(&mut dummy_flight, &dmg6_row, m2, &mut d));
    check("Dmg 6 SetTargetNotControlled", area.st.combat.summon.has_flag(m2, summon::uflag::NOTC), "target must get UNITFLAG_NOTC".into());

    // Apply the target overlay.
    let dmg8_row = MissileRow { srv_dmg_func: 8, prog_overlay: 77, ..Default::default() };
    area.with_ctx(|ctx| ctx.missile_damage_function(&mut dummy_flight, &dmg8_row, m1, &mut d));
    check("Dmg 8 ApplyProgOverlayToTarget", area.st.combat.overlays.get(&m1) == Some(&77), format!("overlay={:?}", area.st.combat.overlays.get(&m1)));

    // A 50% bonus raises physical damage against a monster from 100 to 150.
    let dmg13_row = MissileRow { srv_dmg_func: 13, etype: 1, ..Default::default() };
    dummy_flight.owner = hero;
    let mut d13 = Damage { phys: 100, ..Damage::default() };
    area.with_ctx(|ctx| ctx.missile_damage_function(&mut dummy_flight, &dmg13_row, m1, &mut d13));
    check("Dmg 13 ScaleByDamagePctThenElemBonus", d13.phys == 150, format!("expected phys 150, got {}", d13.phys));

    // Check floor placement, warp exclusions, external coordinate lists and AI assignment.
    let unported_before = area.st.events.iter().filter(|e| matches!(e, Event::Unported { .. })).count();
    // Register a spawn_col=1 class (e.g. class 200) and floor tiles for room 1.
    area.st.ai.floor_tiles.insert(1, vec![(2, 2, 0), (3, 3, 2), (4, 4, 2)]);
    let sc = super::summon_tests::summon_classes();
    let mon_table = crate::monster::monstats::MonStatsTable::parse(&sc.monstats, &sc.monstats2).unwrap();
    area.set_monstats(
        mon_table,
        [(0, SpawnRow { size_x: 2, spawn_col: 0 }), (200, SpawnRow { size_x: 2, spawn_col: 1 })].into(),
    );
    let diag = area.with_ctx(|ctx| crate::monster::live::ai_view::place_monster(ctx, hero, 1, (100, 100), 200, 2, 0));
    check("FindDiagonalNonCollisionCoords", diag.is_some(), format!("expected valid diagonal coord, got {diag:?}"));

    // Warp check (`flag != 0`): put a huge warp exclusion covering the whole room, then shrink it.
    area.st.ai.room_warps.insert(1, RoomWarps { warps: vec![(105, 105)], warp_dist_sq: 10_000, act_spawn: None });
    let blocked_by_warp = area.with_ctx(|ctx| {
        let mut v = AiView { ctx, unit: m1 };
        v.spawn_random_position(1, 0, 0, 1)
    });
    check("SpawnFindRandomPositionForMonster warp blocks", blocked_by_warp.is_none(), format!("expected None when warp covers room, got {blocked_by_warp:?}"));

    area.st.ai.room_warps.insert(1, RoomWarps { warps: vec![(80, 80)], warp_dist_sq: 4, act_spawn: Some((81, 81)) });
    let clear_of_warp = area.with_ctx(|ctx| {
        let mut v = AiView { ctx, unit: m1 };
        v.spawn_random_position(1, 0, 0, 1)
    });
    check("SpawnFindRandomPositionForMonster warp allows", clear_of_warp.is_some(), format!("expected Some outside warp dist, got {clear_of_warp:?}"));

    // Foreign coord list registered by handle.
    let foreign_handle = 0x7777;
    area.replace_coord_lists([(1, crate::monster::live::ai_view::LiveCoords { origin: [16, 16], entries: vec![(3, [80, 80, 130, 130])], cells: Vec::new(), stride: 0 })]);
    area.st.ai.foreign_coords.insert(foreign_handle, (3, [90, 90, 110, 110]));
    let foreign_ok = area.with_ctx(|ctx| {
        let mut v = AiView { ctx, unit: m1 };
        v.spawn_random_position(1, foreign_handle, 0, 0)
    });
    let in_foreign = foreign_ok.is_some_and(|(x, y)| (90..110).contains(&x) && (90..110).contains(&y));
    check("SpawnFindRandomPositionForMonster foreign coord", in_foreign, format!("expected point in [90..110]^2 with registered foreign coord, got {foreign_ok:?}"));

    // Assign special terror (0xB) and mounting (0x10) behavior.
    area.with_ctx(|ctx| {
        crate::monster::live::ai_view::attach_ai(ctx, m1, 0xB);
        crate::monster::live::ai_view::attach_ai(ctx, m1, 0x10);
    });
    let new_unported: Vec<&str> = area.st.events[unported_before..]
        .iter()
        .filter_map(|e| if let Event::Unported { what, .. } = *e { Some(what) } else { None })
        .collect();
    check("Zero unported across all callbacks", new_unported.is_empty(), format!("unexpected unported: {new_unported:?}"));

    assert!(fails.is_empty(), "failures:\n{}", fails.join("\n"));
}

/// Run wall, blizzard and homing missiles together in a TCP encounter.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn missiles_boss_and_monster_tcp_encounter() {
    let i = shared();
    let rules = &i.rules;
    // Find installed rows for flight handlers 12, 8 and 11.
    let diab_wall = rules.missiles.iter().position(|r| r.srv_do_func == 12 && r.sub_missile[0] >= 0).expect("installed DiabWallMaker missile");
    let mon_blizz = rules.missiles.iter().position(|r| r.srv_do_func == 8 && r.sub_missile[0] >= 0).expect("installed MonBlizzCenter missile");
    let finger_spider = rules.missiles.iter().position(|r| r.srv_do_func == 11).expect("installed FingerMageSpider missile");
    let diab_sub = rules.missiles[diab_wall].sub_missile[0] as usize;
    let blizz_sub = rules.missiles[mon_blizz].sub_missile[0] as usize;

    let zombie_rules = installed_rules(0);
    let mut config: EncounterHost = encounter(0xFFFF, 0xFFFF, 0, 500, None);
    config.rules.states = super::sorc::installed_states().clone();
    config.frames = 90;
    config.spawns = vec![
        SpawnSpec { guid: 0x60, x: 108, y: 100, seed: (0x60, 666), room: 1, class: Some(0), creation_level: None },
    ];
    let client = &mut config.clients[0].client;
    client.class = 4;
    client.char_name = b"Tank".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.hitpoints = 5000 << 8;
    unit.max_life = 5000 << 8;
    unit.mana = 500 << 8;
    unit.max_mana = 500 << 8;
    config.commands = Vec::new();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let classes = vec![zombie_rules];
    let server = thread::spawn(move || {
        serve_level_encounter(&listener, &config, classes, Default::default(), move |area| {
            let i = shared();
            area.st.combat.rules = Some(i.rules.clone());
            area.st.combat.arms.insert(0, ctables::arms(&i.anim, 4, None, None));
            area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
            ms::init_spawned_skills(&mut area.st);
            let boss = area.st.units.iter().find(|u| u.guid == 0x60).unwrap().id;
            area.st.units[boss as usize].target = Some(0);
            area.st.units[boss as usize].ai = None;
            let hero_pos = area.st.units[0].pos;
            let boss_pos = area.st.units[boss as usize].pos;
            // Aim wall and homing missiles at the player and center the blizzard there.
            let launch = |area: &mut Area, mid: usize, origin: (i32, i32), aim: (i32, i32)| {
                let a = MissileArgs {
                    id: mid,
                    skill: i.rules.missiles[mid].skill.max(0),
                    level: 5,
                    origin: Some(origin),
                    aim,
                    activate: None,
                    flag2: false,
                    quantity: -1,
                    velocity: None,
                    frames: None,
                    sub_loop: None,
                };
                area.with_ctx(|ctx| ctx.creating_missile(boss, &a))
            };
            launch(area, diab_wall, boss_pos, hero_pos);
            launch(area, mon_blizz, hero_pos, hero_pos);
            if let Some(g) = launch(area, finger_spider, boss_pos, (boss_pos.0, boss_pos.1 + 5))
                && let Some(f) = area.st.combat.flights.get_mut(&g)
            {
                f.target = Some(0);
            }
        })
    });

    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(addr).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    let hero_rx = read(logon(4, b"Tank"));
    let obs_rx = read(logon(4, b"Observer"));
    let report: EncounterReport = server.join().unwrap().unwrap();
    let own = packets(&hero_rx.join().unwrap());
    let _observer = packets(&obs_rx.join().unwrap());

    let diab_sub_count = report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == diab_sub)).count();
    let blizz_sub_count = report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == blizz_sub)).count();
    let spider_launched = report.missiles.iter().any(|e| matches!(e, MissileEvent::Launch { missile, .. } if *missile == finger_spider));
    let hero_hits = report.events.iter().filter(|e| matches!(e, Event::Hit { victim: 0, .. })).count();
    let has_vitals_packet = own.iter().any(|p| matches!(p.first(), Some(0x95 | 0x18 | 0x4E | 0x4D | 0x0C)));
    let missile_unported: Vec<&str> = report
        .events
        .iter()
        .filter_map(|e| if let Event::Unported { what, .. } = *e { Some(what) } else { None })
        .filter(|w| w.contains("missile") || w.contains("Missile"))
        .collect();

    assert!(diab_sub_count >= 1, "DiabWallMaker must spawn fire wall trail sub-missiles (id {diab_sub}), got {diab_sub_count}");
    assert!(blizz_sub_count >= 1, "MonBlizzCenter must spawn blizzard sub-missiles (id {blizz_sub}), got {blizz_sub_count}");
    assert!(spider_launched, "FingerMageSpider must launch cleanly");
    assert!(hero_hits >= 1 || has_vitals_packet, "boss missiles must interact with hero / emit TCP packets (hits={hero_hits}, vitals={has_vitals_packet})");
    assert!(missile_unported.is_empty(), "boss/monster missiles logged unported: {missile_unported:?}");
}

/// Spawn at the unit only when its room exposes a populated level. Room flag 0x800000 suppresses the
/// spawn.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn spawn_monster_base_spawns_nothing_from_an_unpopulated_room() {
    let zombie_rules = installed_rules(0);
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns = [SpawnSpec { guid: 0x20, x: 105, y: 100, seed: (1, 666), room: 1, class: Some(0), creation_level: None }];
    let mut got = Vec::new();
    for populated in [false, true] {
        let mut area = Area::with_classes(zombie_rules.clone(), vec![zombie_rules.clone()], &game, &[archer_spec()], &spawns, Default::default());
        area.st.combat.rules = Some(shared().rules.clone());
        area.set_rooms([(1, LiveRoom { rect: [80, 80, 50, 50], near: vec![1], seed: Seed::from_words(0x1234, 666), town: false, los_draw: false, level: 2, populated })]);
        let before = area.st.units.len();
        let spawned = area.with_ctx(|ctx| ctx.spawn_monster_base(1, 0, mode::NEUTRAL, 1, 0));
        got.push((populated, spawned.is_some(), area.st.units.len() - before));
    }
    assert_eq!(got, vec![(false, false, 0), (true, true, 1)]);
}
