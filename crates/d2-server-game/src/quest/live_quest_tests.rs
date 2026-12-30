//! Unit and installed-data tests for live quest hooks. Cover area changes in ongoing games across
//! Acts I through III, object initialization in Acts II and III, and boss kill credit.

use std::collections::BTreeMap;
use std::path::Path;

use crate::{
    data_source::DataSource,
    egress::{
        frame::{Client, Game},
        vitals::PlayerVitals,
    },
};
use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

use crate::live_handoff::LiveGame;
use crate::{
    monster::{
        ai::MonStatsAi,
        live::{Area, MonsterTraits, PlayerSpec, Rules, SpawnSpec, combat::summon::montype},
        states::{StatSend, StateRules},
        tables::{AnimRecord, ExperienceTable, MonClass, MonLvl},
    },
    preset_resources::act1_town::moor_border::{
        quest_obj_init::{goo_pile_shrine, init_fn46_spawn_target},
        room_population::{MONSTER, PopulationHook, PopulationStart, QuestObjectView},
    },
    quest::{Quests, Request, Target, TimerFn, acts, hooks, int, qs, real, unit},
    seed::Seed,
    world::{
        generated::{ACT2_WILD_LEVELS, ACT3_WILD_LEVELS, KURAST_DOCKTOWN, LUT_GHOLEIN, World, WorldSource},
        object_ops::operate,
    },
};

const GAME: LiveGame = LiveGame { difficulty: 0, expansion: true, multiplayer: true };

fn installed() -> DataSource {
    let dir = std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA to the Diablo II install");
    DataSource::open_legacy(Path::new(&dir), true).expect("open installed MPQs")
}

fn fixture_rules() -> Rules {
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
        missiles: [-1; 8],
        ..MonClass::default()
    };
    // Killable (bit 15).
    class.flags[1] |= 0x80;
    let ai = MonStatsAi { ai: 3, flags: [0x02, 0, 0, 0], mdt: [0x08, 0], ..Default::default() };
    let percent = MonLvl { ac: [100; 6], th: [100; 6], hp: [100; 6], dm: [100; 6], xp: [100; 6] };
    let mut rec = AnimRecord::default_record();
    rec.frames = 8;
    rec.speed = 0x100;
    let experience = ExperienceTable::from_rows(vec![[3, 3, 3, 3, 3, 3, 3, 1024]; 5]);
    Rules {
        difficulty: 0,
        expansion: true,
        multiplayer: true,
        class,
        ai,
        monlvl: vec![percent; 4],
        experience,
        monster_anims: vec![rec.clone(); 16],
        player_attack: vec![rec; 7],
        states: StateRules { flags: vec![0; 120], stats: vec![StatSend::default(); 360], ..Default::default() },
        native_d2r: false,
        cold_divisor: 2,
    }
}

pub(crate) fn queued_frames(client: &Client) -> Vec<Vec<u8>> {
    let mut raw = Vec::new();
    for chunk in client.queue.chain() {
        raw.extend_from_slice(&chunk);
    }
    let mut frames = Vec::new();
    let mut at = 0;
    while at < raw.len() {
        match s2c_frame_len(&raw[at..]) {
            FrameLen::Complete(n) if n > 0 => {
                frames.push(raw[at..at + n].to_vec());
                at += n;
            }
            _ => break,
        }
    }
    frames
}

fn pop_start() -> PopulationStart {
    PopulationStart {
        game_seed: Seed::from_words(0x1122_3344, 0x5566_7788),
        region_seed: 0x0102_0304,
        control_draw: 0x0506_0708,
        guids: [1, 1, 1],
    }
}

/// Check 32-bit goo pile and jungle swarm calculations and round-trip Act II and III fields through
/// the quest object view.
#[test]
fn act2_and_act3_object_init_pure_math_and_view_sync_match_expected_results() {
    // A draw modulo 1000 below 333 selects shrine 3. This seed (0x2468ACE1, 666) selects shrine 0.
    //   product1 = 0x2468ACE1 * 0x6AC690C5 + 666 = 0x0F37_79B9_C5D1_9BBF
    //   low1 = 0xC5D1_9BBF = 3318848447 -> % 1000 = 447 (>= 333) -> shrine 0.
    let mut seed = Seed::from_words(0x2468_ACE1, 666);
    let draw1 = seed.draw();
    assert_eq!(draw1, ((0x2468_ACE1u64 * 0x6AC6_90C5u64) + 666) as u32);
    assert_eq!(draw1, 0xC5D1_9BBF);
    assert_eq!(goo_pile_shrine(draw1), 0);
    assert_eq!(goo_pile_shrine(0), 3);
    assert_eq!(goo_pile_shrine(332), 3);
    assert_eq!(goo_pile_shrine(333), 0);
    assert_eq!(goo_pile_shrine(999), 0);

    // Scale the room area with truncation at each shift, `((width * height) >> 7) * 30 >> 8`.
    assert_eq!(init_fn46_spawn_target(32, 32), 0); // (1024 >> 7) * 30 >> 8 = 240 >> 8 = 0
    assert_eq!(init_fn46_spawn_target(40, 40), 1); // (1600 >> 7) * 30 >> 8 = 360 >> 8 = 1
    assert_eq!(init_fn46_spawn_target(64, 64), 3); // (4096 >> 7) * 30 >> 8 = 960 >> 8 = 3
    assert_eq!(init_fn46_spawn_target(80, 80), 5); // (6400 >> 7) * 30 >> 8 = 1500 >> 8 = 5

    // Match the Act II and III view defaults to freshly initialized quests.
    let view = QuestObjectView::default();
    assert!(view.act23.a2q3_not_intro);
    assert!(view.act23.a2q6_not_intro);
    assert!(view.act23.a3q1_not_intro);
    assert!(view.act23.a3q2_not_intro);
    assert!(view.act23.a3q3_not_intro);
    assert!(view.act23.a3q7_spawn_pending);

    // Check the Orifice timer, altar initialization and Act III quest fields.
    let mut quests = Quests::new(1, true, 0);
    quests.add_player(0, 1, 0, u16::MAX, [0; 48]);
    let tombs = quests.find(int::TOMBS).expect("A2Q6 allocated");
    quests.list[tombs].sp.a2q6.state_resume_flag = true;
    let sun = quests.find(int::TAINTED_SUN).expect("A2Q3 allocated");
    quests.list[sun].state = 1;
    quests.list[sun].prev = 0;

    // Initializing the Orifice arms quest timer tag 1 with a one-tick delay.
    let orifice = Target { guid: 44, class: 0x98, unit_type: unit::OBJECT, mode: 0, room: Some(1), x: 10, y: 10 };
    crate::quest::a2q6::init_orifice(&mut quests, orifice);
    assert!(quests.list[tombs].sp.a2q6.portal_timer_armed);
    assert!(quests.timers.iter().any(|t| t.quest == int::TOMBS && t.callback == TimerFn::Quest(1) && t.timeout == 1));

    // The altar advances the quest to state 3 with previous state 1, marks darkness pending and
    // records initialization.
    let altar = Target { guid: 55, class: 0x95, unit_type: unit::OBJECT, mode: 0, room: Some(2), x: 20, y: 20 };
    acts::init_tainted_sun_altar(&mut quests, altar);
    assert_eq!(quests.list[sun].state, 3);
    assert_eq!(quests.list[sun].prev, 1);
    assert!(quests.list[sun].sp.begin_pending);
    assert!(quests.list[sun].sp.sun.viper_initialized);
}

/// Check area changes in an ongoing game across Acts I through III. Verify records, 0x5D updates,
/// the current act, town introductions (0x91), forced Cain progress in Lut Gholein and the 0x52
/// log.
#[test]
fn non_fresh_player_entered_area_transitions_across_acts_1_to_3() {
    let mut quests = Quests::new(0x1234_5678, true, 0);
    let mut seeds = vec![Seed::from_words(0x1111_2222, 0x3333_4444)];
    let p = quests.add_player(0, 100, 4, u16::MAX, [0; 48]);
    quests.players[p].intro2 = 1 << crate::quest::spoken_bit(0x94); // Akara introduced
    quests.on_player_join(p, 0, &mut seeds);
    let _ = quests.drain();
    quests.requests.clear();

    let has_quest_state = |packets: &[(usize, Vec<u8>)], quest_id: u8, state: u8| -> bool {
        packets.iter().any(|&(c, ref pkt)| {
            c == 0
                && matches!(
                    ServerMessage::decode(pkt),
                    Ok(ServerMessage::QuestItemState(m)) if m.quest == quest_id && m.state == state
                )
        })
    };

    let enter = |quests: &mut Quests, seeds: &mut Vec<Seed>, old: i32, new: i32| -> Vec<(usize, Vec<u8>)> {
        quests.players[p].level = Some(new);
        quests.players[p].client_act = crate::quest::act_of_level(new);
        quests.on_player_entered_area(p, old, new, seeds);
        quests.drain()
    };

    // --- Act I ---
    // Leaving town after accepting the Den advances state 2 to 3 with previous state 1 and sends
    // 0x5D(1, 1).
    let den = quests.find(int::DEN).unwrap();
    quests.list[den].state = 2;
    quests.list[den].prev = 0;
    let pkts = enter(&mut quests, &mut seeds, 1, 2);
    assert_eq!((quests.list[den].state, quests.list[den].prev), (3, 1));
    assert!(has_quest_state(&pkts, int::DEN, 1), "A1Q1 leave town must send 0x5D(1, 1)");

    // Entering Den of Evil (2 -> 8) advances prev -> 2 and sends 0x5D(1, 2).
    let pkts = enter(&mut quests, &mut seeds, 2, 8);
    assert_eq!(quests.list[den].prev, 2);
    assert!(quests.list[den].sp.entered_den);
    assert!(has_quest_state(&pkts, int::DEN, 2), "A1Q1 enter Den must send 0x5D(1, 2)");

    // Entering the Burial Grounds (17) advances to state 3 with previous state 2 and sends 0x5D(2,
    // 2).
    let burial = quests.find(int::BURIAL).unwrap();
    quests.list[burial].state = 1;
    quests.list[burial].prev = 0;
    let pkts = enter(&mut quests, &mut seeds, 3, 17);
    assert_eq!((quests.list[burial].state, quests.list[burial].prev), (3, 2));
    assert!(has_quest_state(&pkts, int::BURIAL, 2), "A1Q2 enter Burial Grounds must send 0x5D(2, 2)");

    // Leaving town after accepting Tools of the Trade advances to state 3 with previous state 1 and
    // sends 0x5D(3, 1).
    let tools = quests.find(int::TOOLS).unwrap();
    quests.list[tools].state = 2;
    quests.list[tools].prev = 0;
    let pkts = enter(&mut quests, &mut seeds, 1, 2);
    assert_eq!((quests.list[tools].state, quests.list[tools].prev), (3, 1));
    assert!(has_quest_state(&pkts, int::TOOLS, 1), "A1Q3 leave town must send 0x5D(3, 1)");

    // Entering the tower sets state 2 with previous state 3. Cellar level 5 sets state 3 with
    // previous state 2.
    let tower = quests.find(int::TOWER).unwrap();
    let pkts = enter(&mut quests, &mut seeds, 6, 0x14);
    assert_eq!((quests.list[tower].state, quests.list[tower].prev), (2, 3));
    assert!(has_quest_state(&pkts, int::TOWER, 3));
    let pkts = enter(&mut quests, &mut seeds, 0x18, 0x19);
    assert_eq!((quests.list[tower].state, quests.list[tower].prev), (3, 2));
    assert!(has_quest_state(&pkts, int::TOWER, 2));

    // Catacombs level 1 sets state 3 with previous state 1. Level 4 changes the previous state to 2
    // and sends 0x5D.
    let andy = quests.find(int::ANDARIEL).unwrap();
    let _ = enter(&mut quests, &mut seeds, 0x21, 0x22);
    assert_eq!((quests.list[andy].state, quests.list[andy].prev), (3, 1));
    let pkts = enter(&mut quests, &mut seeds, 0x24, 0x25);
    assert_eq!(quests.list[andy].prev, 2);
    assert!(has_quest_state(&pkts, int::ANDARIEL, 2));

    // --- Act II ---
    // Mark Act II accessible (matching Warriv's act transition) so A2Q6 status filter emits state.
    quests.qset(p, real::ABLE_ACT2, qs::COMPLETED);
    // Entering Lut Gholein selects and loads Act II (index 1) and forces Cain's quest progress.
    hooks::on_town_entered(&mut quests, p, LUT_GHOLEIN);
    assert_eq!(quests.players[p].client_act, hooks::ACT_II);
    assert!(quests.acts_loaded[1]);
    let cain = quests.find(int::CAIN).unwrap();
    assert_eq!(quests.list[cain].state, 7);
    assert!(quests.requests.contains(&Request::RemoveInactive { act: hooks::ACT_I, unit_type: unit::MONSTER, class: 0x92 }));
    let _ = quests.drain();

    // Leaving Lut Gholein advances Radament's quest from state 2 to 3.
    let rad = quests.find(int::RADAMENT).unwrap();
    quests.list[rad].state = 2;
    let _ = enter(&mut quests, &mut seeds, LUT_GHOLEIN, 0x29);
    assert_eq!(quests.list[rad].state, 3);

    // The Lost City (0x2C) arms the darkness timer. Returning to Lut Gholein with `begin_pending`
    // requests the eclipse.
    let sun = quests.find(int::TAINTED_SUN).unwrap();
    quests.list[sun].state = 0;
    let _ = enter(&mut quests, &mut seeds, LUT_GHOLEIN, 0x2c);
    assert!(quests.list[sun].sp.darkness_armed);
    quests.list[sun].sp.begin_pending = true;
    quests.requests.clear();
    let _ = enter(&mut quests, &mut seeds, 0x2c, LUT_GHOLEIN);
    assert!(!quests.list[sun].sp.begin_pending);
    assert!(quests.requests.iter().any(|r| matches!(r, Request::TaintedSunBegin)));

    // Harem level 1 sets steps 7 and 8. The Arcane Sanctuary sets both states to 4 and sends 0x5D.
    let arcane = quests.find(int::ARCANE).unwrap();
    let _ = enter(&mut quests, &mut seeds, LUT_GHOLEIN, 0x32);
    assert!(quests.qget(p, real::ARCANE, qs::STEP7) && quests.qget(p, real::ARCANE, qs::STEP8));
    let pkts = enter(&mut quests, &mut seeds, 0x36, 0x4a);
    assert_eq!((quests.list[arcane].state, quests.list[arcane].prev), (4, 4));
    assert!(has_quest_state(&pkts, int::ARCANE, 4));

    // Entering the Canyon from state 0 sets state 2 with previous state 1 and sends 0x5D. Entering
    // the true tomb from state 1 sets both states to 2.
    quests.staff_tomb_level = Some(0x45);
    let tombs = quests.find(int::TOMBS).unwrap();
    let pkts = enter(&mut quests, &mut seeds, 0x4a, 0x2e);
    assert_eq!((quests.list[tombs].state, quests.list[tombs].prev), (2, 1));
    assert!(has_quest_state(&pkts, int::TOMBS, 1));
    quests.list[tombs].state = 1;
    let _ = enter(&mut quests, &mut seeds, 0x2e, 0x45);
    assert_eq!((quests.list[tombs].state, quests.list[tombs].prev), (2, 2));

    // --- Act III ---
    quests.qset(p, real::ABLE_ACT3, qs::COMPLETED);
    hooks::on_town_entered(&mut quests, p, KURAST_DOCKTOWN);
    assert_eq!(quests.players[p].client_act, hooks::ACT_III);
    assert!(quests.acts_loaded[2]);
    let _ = quests.drain();

    // Lower Kurast starts the tome quest. Leaving the docks from state 2 sets state 3 with previous
    // state 1.
    let lam = quests.find(int::LAM_ESEN).unwrap();
    let _ = enter(&mut quests, &mut seeds, 0x4e, 0x4f);
    assert_eq!(quests.list[lam].state, 1);
    quests.list[lam].state = 2;
    quests.list[lam].prev = 0;
    let pkts = enter(&mut quests, &mut seeds, KURAST_DOCKTOWN, 0x4c);
    assert_eq!((quests.list[lam].state, quests.list[lam].prev), (3, 1));
    assert!(has_quest_state(&pkts, int::LAM_ESEN, 1));

    // The Flayer Jungle starts the blade quest. Leaving town advances state 2 to 3.
    let blade = quests.find(int::BLADE).unwrap();
    let _ = enter(&mut quests, &mut seeds, 0x4c, 0x4e);
    assert_eq!(quests.list[blade].state, 1);
    quests.list[blade].state = 2;
    let _ = enter(&mut quests, &mut seeds, KURAST_DOCKTOWN, 0x4c);
    assert_eq!(quests.list[blade].state, 3);

    // Kurast Causeway starts the temple quest. Leaving town from state 2 sets state 5 with previous
    // state 2.
    let temple = quests.find(int::TEMPLE).unwrap();
    let _ = enter(&mut quests, &mut seeds, 0x51, 0x52);
    assert_eq!(quests.list[temple].state, 1);
    quests.list[temple].state = 2;
    quests.list[temple].prev = 0;
    let _ = enter(&mut quests, &mut seeds, KURAST_DOCKTOWN, 0x4c);
    assert_eq!((quests.list[temple].state, quests.list[temple].prev), (5, 2));

    // Durance levels 1 and 3 set previous states 3 and 4 respectively and each sends 0x5D.
    let guard = quests.find(int::GUARDIAN).unwrap();
    let pkts = enter(&mut quests, &mut seeds, 0x53, 0x64);
    assert_eq!(quests.list[guard].prev, 3);
    assert!(has_quest_state(&pkts, int::GUARDIAN, 3));
    let pkts = enter(&mut quests, &mut seeds, 0x65, 0x66);
    assert_eq!(quests.list[guard].prev, 4);
    assert!(has_quest_state(&pkts, int::GUARDIAN, 4));

    // Refresh command 0x40 sends record 0x28, details 0x50 and log 0x52.
    hooks::refresh_quest_data(&mut quests, p);
    let pkts = quests.drain();
    let has_0x28 = pkts.iter().any(|(_, pkt)| pkt.first() == Some(&0x28));
    let log = pkts.iter().find_map(|(_, pkt)| match ServerMessage::decode(pkt) {
        Ok(ServerMessage::QuestLog(l)) => Some(l.quests),
        _ => None,
    });
    assert!(has_0x28, "RefreshQuestDataForUnit must send 0x28");
    let log = log.expect("RefreshQuestDataForUnit must send 0x52 QuestLog");
    assert_eq!(log.len(), 41);
    assert_ne!(log[usize::from(real::DEN)], 0);
    assert_ne!(log[usize::from(real::BURIAL)], 0);
    assert_ne!(log[usize::from(real::GUARDIAN)], 0);
}

#[test]
fn summit_reset_targets_an_unloaded_ancient_by_class() {
    use crate::{monster::live::inactive::SaveRules, quest::a5q5};

    let mut rules = fixture_rules();
    rules.class.id = 0x21D;
    rules.class.base_id = 0x21D;
    let spawn = SpawnSpec { guid: 77, x: 50, y: 50, seed: (7, 8), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    let mut quests = Quests::new(1, true, 0);
    let player = quests.add_player(0, 10, 4, u16::MAX, [0; 48]);
    quests.players[player].level = Some(a5q5::ARREAT_SUMMIT);
    let index = quests.find(int::RITE).unwrap();
    quests.list[index].sp.a5q5.ancient_spawned[1] = true;
    quests.list[index].sp.a5q5.ancient_guid[1] = 77;
    let ancient = Target { guid: 77, unit_type: unit::MONSTER, class: 0x21D, room: Some(0), ..Target::default() };
    quests.units.insert(ancient.unit(), ancient);
    area.set_quests(quests);

    let saved = area.save_or_free_monster(0, &SaveRules { save_monsters: true, restore: 1 }, &mut || 0).unwrap();
    let quests = area.quests_mut().unwrap();
    a5q5::on_player_death(quests, player);
    assert_eq!(quests.requests, [Request::RemoveInactive { act: hooks::ACT_V, unit_type: unit::MONSTER, class: saved.class_id }]);
}

#[test]
fn mephisto_shares_credit_only_with_party_members_still_in_act_three_at_death() {
    let mut game = Game::default();
    let mut q = Quests::new(0x2468_ACE1, true, 0);
    q.room_levels.extend([(0, 102), (1, KURAST_DOCKTOWN), (2, LUT_GHOLEIN)]);
    // At the last quest update everyone was in Durance. Only the killer remains there.
    let players = [0, 1, 2, 3, 4].map(|client| {
        let guid = 10 + client as u32;
        let party = if client == 4 { u16::MAX } else { 1 };
        game.clients.push(Client {
            guid,
            party_id: party,
            room: Some(0),
            unit: Some(PlayerVitals { position: (50, 50), ..PlayerVitals::default() }),
            ..Client::default()
        });
        let p = q.add_player(client, guid, 0, party, [0; 48]);
        q.players[p].room = Some(0);
        q.players[p].level = Some(102);
        q.players[p].client_act = 2;
        PlayerSpec { client, strength: 30, dexterity: 20, armor_class: 5, tohit: 0, tohit_factor: 0, seed: (guid, 1), vitality: 20, energy: 10, stats: &[] }
    });
    q.on_player_join(0, 0, &mut vec![Seed::from_words(1, 2); players.len()]);
    let mut rules = fixture_rules();
    rules.class.id = 0xf2;
    rules.class.base_id = 0xf2;
    let boss = SpawnSpec { guid: 500, x: 54, y: 50, seed: (7, 8), room: 0, class: Some(0xf2), creation_level: None };
    let mut area = Area::new(rules, &game, &players, &[boss]);
    assert!(q.attach(boss.guid, int::GUARDIAN));
    area.set_quests(q);

    game.clients[1].unit_room = Some(1);
    game.clients[2].unit_room = Some(2);
    game.clients[3].room = None;
    game.clients[4].unit_room = Some(1);
    area.sync_players_in(&game);
    assert!(area.kill_scripted(boss.guid, 0));
    let q = area.quests().unwrap();
    assert_eq!(q.players[2].level, Some(LUT_GHOLEIN));
    assert_eq!((q.players[3].room, q.players[3].level), (None, None));
    assert_eq!(q.quest(int::GUARDIAN).sp.a3q6.player_count, 2);
    for (p, earned) in [true, true, false, false, false].into_iter().enumerate() {
        assert_eq!(q.qget(p, real::GUARDIAN, qs::COMPLETED), earned, "player {p}");
        assert_eq!(q.qget(p, real::GUARDIAN, qs::CANNOT_COMPLETE), !earned, "player {p}");
        assert_eq!(q.requests.iter().any(|r| matches!(r, Request::SetClientStatus { client, status: 3 } if *client == p)), earned);
    }
}

mod lethal_quest_dispatch {
    use super::*;
    use crate::monster::{
        ai::{UnitId, mode},
        live::{Event, combat::{poison::PoisonEvent, summon::uflag}, stat},
    };
    use crate::quest::{Spawn, ev};

    const BOSS: UnitId = 2;
    const GUID: u32 = 500;

    // The first client is in town. Only the second is on the boss's level, and neither is in a party.
    fn boss_area(quest: u8) -> Area {
        let (class, level) = match quest {
            int::TOWER => (0x2d, 0x19),
            int::ANDARIEL => (0x9c, 0x25),
            _ => unreachable!(),
        };
        let mut game = Game::default();
        let mut q = Quests::new(0x2468_ACE1, true, 0);
        q.room_levels.insert(1, level);
        q.room_levels.insert(2, 1);
        let players = [0, 1].map(|client| {
            let guid = if client == 0 { 10 } else { 20 };
            let room = Some(if client == 0 { 2 } else { 1 });
            game.clients.push(Client {
                guid,
                room,
                unit_room: room,
                party_id: u16::MAX,
                unit: Some(PlayerVitals { position: (45, 50), ..PlayerVitals::default() }),
                ..Client::default()
            });
            q.add_player(client, guid, 0, u16::MAX, [0; 48]);
            PlayerSpec { client, strength: 30, dexterity: 20, armor_class: 5, tohit: 0, tohit_factor: 0, seed: (1, 2), vitality: 20, energy: 10, stats: &[] }
        });
        let mut rules = fixture_rules();
        rules.class.id = class;
        rules.class.base_id = class;
        let spawn = SpawnSpec { guid: GUID, x: 50, y: 51, seed: (7, 8), room: 1, class: Some(class), creation_level: None };
        let mut area = Area::new(rules, &game, &players, &[spawn]);
        assert!(q.attach(GUID, quest));
        area.set_quests(q);
        area
    }

    #[test]
    fn prison_door_frees_only_living_neighbors_below_collision_distance_fifteen() {
        use crate::monster::live::ai_view::LiveRoom;
        use crate::quest::a5q2;

        let client = Client {
            guid: 10, room: Some(1), unit_room: Some(1), level: 1,
            unit: Some(PlayerVitals { position: (98, 100), hitpoints: 100 << 8, ..Default::default() }),
            ..Default::default()
        };
        let game = Game { clients: vec![client], ..Default::default() };
        let player = PlayerSpec {
            client: 0, strength: 30, dexterity: 20, armor_class: 5, tohit: 0, tohit_factor: 0,
            seed: (1, 2), vitality: 20, energy: 10, stats: &[],
        };
        // After subtracting the two half-widths the gaps are (13, 3) and (4, 13).
        // Each odd width must be halved separately, on both axes.
        for (door_size, prisoner_size, offset) in [(2, 2, 2), (3, 1, 1), (1, 3, 1)] {
            let mut door = fixture_rules();
            door.class.id = 0x1B2;
            door.class.base_id = door.class.id;
            door.class.size_x = door_size;
            let mut man = fixture_rules();
            man.class.id = a5q2::PRISONER;
            man.class.base_id = man.class.id;
            man.class.size_x = prisoner_size;
            let gate = SpawnSpec { guid: 20, x: 100, y: 100, seed: (1, 666), room: 1, class: None, creation_level: None };
            let prisoner = |guid, x, y, room| SpawnSpec { guid, x, y, room, class: Some(man.class.id), ..gate };
            let spawns = [
                gate,
                prisoner(21, 113 + offset, 103 + offset, 2),
                prisoner(22, 96 - offset, 113 + offset, 1),
                prisoner(23, 105, 100, 1),
                prisoner(24, 100, 105, 1),
                prisoner(25, 106, 106, 3),
            ];
            let mut area = Area::with_classes(door, vec![man], &game, &[player], &spawns, Default::default());
            area.set_rooms([(1, LiveRoom {
                rect: [80, 80, 30, 40], near: vec![1, 2], seed: Seed::initial_default(),
                town: false, los_draw: false, level: 0x6F, populated: true,
            })]);
            area.set_quest_monster_mode(23, mode::DEATH);
            area.set_quest_monster_mode(24, mode::DEAD);
            let mut q = Quests::new(7, true, 0);
            q.add_player(0, 10, 0, u16::MAX, [0; 48]);
            assert!(q.attach(gate.guid, int::RESCUE));
            area.set_quests(q);
            assert!(area.monster_hitpoints(1) > 0);
            area.hit_quest_monster(0, 1, 100 << 8);
            assert_eq!(area.monster_hitpoints(1), 0);
            let data = &area.quests().unwrap().quest(int::RESCUE).sp.a5q2;
            assert_eq!(data.wussie_guids, [21], "door width {door_size}, prisoner width {prisoner_size}");
            assert_eq!(data.freed, 1);
        }
    }

    fn kill_boss(area: &mut Area, credited: bool) {
        if credited {
            assert!(area.kill_scripted(GUID, 0));
            assert_eq!(area.st.combat.death.arena_kills, [(0, BOSS)]);
        } else {
            area.with_ctx(|ctx| {
                ctx.um(BOSS).set(stat::HITPOINTS, 0);
                ctx.kill_monster_by(BOSS, None, true);
            });
            assert!(area.st.combat.death.arena_kills.is_empty());
        }
        assert_eq!(area.st.units[BOSS as usize].mode, mode::DEATH);
        assert_eq!(area.st.events.iter().filter(|e| matches!(e, Event::Experience { unit: 0, .. })).count(), usize::from(credited));
    }

    #[test]
    fn quest_cleanup_changes_mode_without_running_the_attached_kill_handler() {
        for (instant, expected) in [(false, mode::DEATH), (true, mode::DEAD)] {
            let mut area = boss_area(int::TOWER);
            assert!(area.kill_quest_monster(GUID, instant));
            assert_eq!(area.st.units[BOSS as usize].mode, expected);
            let q = area.quests().unwrap();
            assert!(q.unit(unit::MONSTER, GUID).is_none());
            assert!(q.quest(int::TOWER).has(ev::MONSTER_KILLED));
            assert!(!q.qget(1, real::TOWER, qs::COMPLETED));
            assert!(q.requests.is_empty());
            assert!(q.timers.is_empty());
            assert!(area.st.combat.death.arena_kills.is_empty());
        }
    }

    #[test]
    fn ownerless_poison_credits_the_countess_cellar_once() {
        let mut area = boss_area(int::TOWER);
        let q = area.quests_mut().unwrap();
        let tower = q.find(int::TOWER).unwrap();
        q.list[tower].sp.a1q5.chests.push(71);
        area.with_ctx(|ctx| {
            ctx.um(BOSS).set(stat::HITPOINTS, 256);
            ctx.um(BOSS).set(stat::HPREGEN, 0);
            ctx.apply_poison(None, 256, 10, BOSS);
            ctx.regen_and_poison_decreaser(BOSS);
            ctx.regen_and_poison_decreaser(BOSS);
        });
        assert!(matches!(area.st.combat.summon.poison_log.last(), Some(PoisonEvent::Kill { victim: BOSS, killer: None, .. })));
        assert!(area.st.combat.death.arena_kills.is_empty());
        assert!(!area.st.events.iter().any(|e| matches!(e, Event::Kill { .. } | Event::Experience { .. })));
        let q = area.quests().unwrap();
        let victim = q.unit(unit::MONSTER, GUID).unwrap();
        assert_eq!(victim.mode, mode::DEATH as u8);
        let tower = q.quest(int::TOWER);
        assert_eq!(tower.state, 5);
        assert!(!tower.has(ev::MONSTER_KILLED));
        assert_eq!(tower.sp.a1q5.countess_death, (50, 51));
        assert_eq!(tower.sp.a1q5.players_for_reward, [20]);
        assert!(q.qget(1, real::TOWER, qs::COMPLETED));
        assert!(q.qget(0, real::TOWER, qs::CANNOT_COMPLETE));
        assert!(!q.qget(0, real::TOWER, qs::COMPLETED));
        assert_eq!(q.timers.iter().filter(|t| t.quest == int::TOWER).count(), 1);
        assert_eq!(q.requests, [
            Request::Sound { client: 1, sound: 0x25, only_self: true },
            Request::CountessDeathEffect { victim },
        ]);
    }

    #[test]
    fn andariel_without_a_killer_credits_the_catacombs_but_skips_killer_drops() {
        for credited in [false, true] {
            let mut area = boss_area(int::ANDARIEL);
            let mut expected_seed = area.quests().unwrap().seed.clone();
            let drop_count = if credited { 3 } else { 0 };
            for _ in 0..drop_count {
                expected_seed.draw();
            }
            kill_boss(&mut area, credited);
            let q = area.quests().unwrap();
            assert!(q.quest(int::ANDARIEL).sp.a1q6.andariel_killed);
            assert!(q.qget(1, real::ANDARIEL, qs::REWARD_AWAITS));
            assert_eq!(q.qget(0, real::ANDARIEL, qs::REWARD_AWAITS), credited);
            assert_eq!(q.qget(0, real::ANDARIEL, qs::CANNOT_COMPLETE), !credited);
            assert_eq!(q.seed, expected_seed);
            let victim = q.unit(unit::MONSTER, GUID).unwrap().unit();
            let drops: Vec<_> = q.requests.iter().filter_map(|r| match r {
                Request::Spawn(Spawn::ItemDrop { at, .. }) => Some(*at),
                _ => None,
            }).collect();
            assert_eq!(drops, vec![victim; drop_count]);
        }
    }

    #[test]
    fn countess_death_respects_attachment_activity_and_revive_guards() {
        for (attached, active, revived) in [(false, true, false), (true, false, false), (true, true, true)] {
            for credited in [false, true] {
                let mut area = boss_area(int::TOWER);
                let q = area.quests_mut().unwrap();
                if !attached {
                    q.attached.clear();
                }
                let tower = q.find(int::TOWER).unwrap();
                q.list[tower].active = active;
                area.st.combat.summon.set_flag(BOSS, uflag::ISREVIVE, revived);
                kill_boss(&mut area, credited);
                let q = area.quests().unwrap();
                assert_eq!(q.quest(int::TOWER).sp.a1q5.countess_death, (0, 0));
                assert!(!q.qget(1, real::TOWER, qs::COMPLETED));
                assert!(q.requests.is_empty());
            }
        }
    }

    #[test]
    fn countess_intro_callback_runs_once_even_when_it_stays_registered() {
        for credited in [false, true] {
            let mut area = boss_area(int::TOWER);
            let q = area.quests_mut().unwrap();
            let tower = q.find(int::TOWER).unwrap();
            q.list[tower].not_intro = false;
            kill_boss(&mut area, credited);
            assert!(!area.kill_quest_monster(GUID, false));
            let q = area.quests().unwrap();
            assert!(q.quest(int::TOWER).has(ev::MONSTER_KILLED));
            assert!(!q.qget(1, real::TOWER, qs::COMPLETED));
            let unit = q.unit(unit::MONSTER, GUID).unwrap().unit();
            assert_eq!(q.requests, [Request::SetEvent { unit, event: 7, delay: 10 }]);
        }
    }
}

/// Check Act I through III boss credit through live area callbacks, including forced Council
/// dispatch by `boss_hc_idx`, player credit for minion kills and the quest refresh reply.
#[test]
fn live_area_quest_boss_kills_update_quests_and_notify_clients_across_acts_1_to_3() {
    let mut game = Game::default();
    for (i, guid) in [10u32, 20, 30].into_iter().enumerate() {
        game.clients.push(Client {
            guid,
            party_id: if i < 2 { 1 } else { u16::MAX },
            room: Some(if i == 0 { 1 } else if i == 1 { 2 } else { 3 }),
            unit_room: Some(if i == 0 { 1 } else if i == 1 { 2 } else { 3 }),
            unit: Some(PlayerVitals { position: (50, 50), ..PlayerVitals::default() }),
            ..Client::default()
        });
    }
    let players = [
        PlayerSpec { client: 0, strength: 30, dexterity: 20, armor_class: 5, tohit: 0, tohit_factor: 0, seed: (1, 2), vitality: 20, energy: 10, stats: &[] },
        PlayerSpec { client: 1, strength: 30, dexterity: 20, armor_class: 5, tohit: 0, tohit_factor: 0, seed: (3, 4), vitality: 20, energy: 10, stats: &[] },
        PlayerSpec { client: 2, strength: 30, dexterity: 20, armor_class: 5, tohit: 0, tohit_factor: 0, seed: (5, 6), vitality: 20, energy: 10, stats: &[] },
    ];
    let mut area = Area::new(fixture_rules(), &game, &players, &[]);
    // Register class rules for every quest boss + pet class so `push_monster` keeps exact `class_id`.
    for boss_class in [0x10b, 0x2d, 0x9c, 0xe5, 0xfa, 0xd3, 0x159, 0x15a, 0x15b, 0xf2, 0x10f] {
        let mut r = fixture_rules();
        r.class.id = boss_class;
        r.class.base_id = boss_class;
        area.st.classes.push(r);
    }
    // Build a synthetic superuniques.bin with rows mapping to Countess (hcIdx 6) and the three
    // Travincal Council members (hcIdx 0x1a, 0x1b, 0x1d).
    let su_rows: [(i32, i32); 4] = [(0x2d, 6), (0x159, 0x1a), (0x15a, 0x1b), (0x15b, 0x1d)];
    let mut su_bin = Vec::new();
    su_bin.extend_from_slice(&(su_rows.len() as u32).to_le_bytes());
    for (class, hc) in su_rows {
        let mut rec = [0u8; 0x34];
        rec[4..8].copy_from_slice(&class.to_le_bytes());
        rec[8..12].copy_from_slice(&hc.to_le_bytes());
        su_bin.extend_from_slice(&rec);
    }
    area.set_super_uniques(&su_bin);

    let mut quests = Quests::new(0x2468_ACE1, true, 0);
    quests.add_player(0, 10, 4, 1, [0; 48]);
    quests.add_player(1, 20, 1, 1, [0; 48]);
    quests.add_player(2, 30, 0, u16::MAX, [0; 48]);
    // Room 1 holds the boss, adjacent room 2 a party member and distant room 3 an unpartied player.
    quests.adjacent_rooms.insert(1, vec![2]);
    quests.adjacent_rooms.insert(2, vec![1]);
    let mut join_seeds = vec![Seed::from_words(1, 2), Seed::from_words(3, 4), Seed::from_words(5, 6)];
    quests.on_player_join(0, 0, &mut join_seeds);
    let _ = quests.drain();
    area.set_quests(quests);

    let place_all = |area: &mut Area, level: i32| {
        if let Some(q) = area.quests_mut() {
            q.room_levels.insert(1, level);
            q.room_levels.insert(2, level);
            // Room 3 (unpartied player 2) stays in Act town so level-wide rewards (like A1Q5
            // `reward_in_tower`) exclude player 2 and set `CANNOT_COMPLETE`.
            let town = match crate::quest::act_of_level(level) {
                0 => 1,
                1 => LUT_GHOLEIN,
                _ => KURAST_DOCKTOWN,
            };
            q.room_levels.insert(3, town);
            for p in 0..3 {
                let lv = if p == 2 { town } else { level };
                q.players[p].room = Some((p + 1) as u32);
                q.players[p].level = Some(lv);
                q.players[p].client_act = crate::quest::act_of_level(lv);
            }
        }
        for u in &mut area.st.units {
            if let Some(c) = u.client {
                u.room = Some((c + 1) as u32);
            }
        }
    };

    let mut next_guid = 500u32;
    let spawn_boss = |area: &mut Area, guid: u32, class: i32, boss_no: Option<i16>, hooks: Vec<PopulationHook>| {
        area.add_spawns(&crate::egress::frame::Game::default(), &[SpawnSpec { guid, x: 50, y: 50, seed: (7, 8), room: 1, class: Some(class), creation_level: None }], 3);
        let id = (area.st.units.len() - 1) as u32;
        let mon_type = if boss_no.is_some() { montype::SUPERUNIQUE | montype::UNIQUE } else { montype::UNIQUE };
        area.apply_monster_traits(&[MonsterTraits {
            guid,
            monster_type: mon_type,
            boss_no,
            hooks,
            ..MonsterTraits::default()
        }]);
        id
    };

    // 1. Blood Raven (0x10b, Act I Burial Grounds 17)
    place_all(&mut area, 17);
    let br_guid = next_guid;
    next_guid += 1;
    spawn_boss(&mut area, br_guid, 0x10b, None, vec![PopulationHook::QuestAttach(i32::from(int::BURIAL))]);
    assert!(area.kill_scripted(br_guid, 0));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::BURIAL, qs::JUST_COMPLETED) && q.qget(0, real::BURIAL, qs::REWARD_AWAITS));
        assert!(q.qget(1, real::BURIAL, qs::JUST_COMPLETED) && q.qget(1, real::BURIAL, qs::REWARD_AWAITS));
        assert!(q.qget(2, real::BURIAL, qs::CANNOT_COMPLETE));
    }

    // 2. Countess (SuperUnique row 0 -> hcIdx 6, Act I Tower Cellar 5 = 0x19)
    place_all(&mut area, 0x19);
    let cnt_guid = next_guid;
    next_guid += 1;
    spawn_boss(&mut area, cnt_guid, 0x2d, Some(0), vec![PopulationHook::QuestAttach(i32::from(int::TOWER))]);
    assert!(area.kill_scripted(cnt_guid, 0));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::TOWER, qs::COMPLETED));
        assert!(q.qget(1, real::TOWER, qs::COMPLETED));
        assert!(q.qget(2, real::TOWER, qs::CANNOT_COMPLETE));
    }

    // 3. Andariel (0x9c, Act I Catacombs 4 = 0x25)
    place_all(&mut area, 0x25);
    let andy_guid = next_guid;
    next_guid += 1;
    spawn_boss(&mut area, andy_guid, 0x9c, None, vec![PopulationHook::QuestAttach(i32::from(int::ANDARIEL))]);
    assert!(area.kill_scripted(andy_guid, 0));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::ANDARIEL, qs::REWARD_AWAITS) && q.qget(0, real::ANDARIEL, qs::JUST_COMPLETED));
        assert!(q.qget(1, real::ANDARIEL, qs::REWARD_AWAITS) && q.qget(1, real::ANDARIEL, qs::JUST_COMPLETED));
        assert!(q.requests.iter().any(|r| matches!(r, Request::SetClientStatus { client: 0, status: 1 })));
    }

    // 4. Radament (0xe5, Act II Sewers 3 = 0x31)
    place_all(&mut area, 0x31);
    let rad_guid = next_guid;
    next_guid += 1;
    spawn_boss(&mut area, rad_guid, 0xe5, None, vec![PopulationHook::QuestAttach(i32::from(int::RADAMENT))]);
    assert!(area.kill_scripted(rad_guid, 0));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::RADAMENT, qs::JUST_COMPLETED) && q.qget(0, real::RADAMENT, qs::STEP5));
        assert!(q.qget(1, real::RADAMENT, qs::JUST_COMPLETED));
        assert!(q.qget(2, real::RADAMENT, qs::CANNOT_COMPLETE));
    }

    // 5. Summoner (0xfa, Act II Arcane Sanctuary = 0x4a)
    place_all(&mut area, 0x4a);
    let sum_guid = next_guid;
    next_guid += 1;
    spawn_boss(&mut area, sum_guid, 0xfa, None, vec![PopulationHook::QuestAttach(i32::from(int::SUMMONER))]);
    assert!(area.kill_scripted(sum_guid, 0));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::SUMMONER, qs::JUST_COMPLETED) && q.qget(0, real::SUMMONER, qs::REWARD_AWAITS));
        assert!(q.qget(1, real::SUMMONER, qs::JUST_COMPLETED));
        assert!(q.qget(2, real::SUMMONER, qs::CANNOT_COMPLETE));
    }

    // 6. Duriel (0xd3, Act II Duriel's Lair = 0x49)
    place_all(&mut area, 0x49);
    let dur_guid = next_guid;
    next_guid += 1;
    spawn_boss(
        &mut area,
        dur_guid,
        0xd3,
        None,
        vec![PopulationHook::QuestAttach(i32::from(int::TOMBS)), PopulationHook::QuestAttach(i32::from(int::STAFF))],
    );
    assert!(area.kill_scripted(dur_guid, 0));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::TOMBS, qs::STEP5));
        assert!(q.qget(1, real::TOMBS, qs::STEP5));
    }

    // Use Council rows 1, 2 and 3 (indices 0x1A, 0x1B and 0x1D) to verify forced dispatch by
    // `boss_hc_idx` with `active = false`.
    place_all(&mut area, 0x53);
    if let Some(q) = area.quests_mut() {
        let temple = q.find(int::TEMPLE).unwrap();
        q.list[temple].active = false;
    }
    let mut council_guids = Vec::new();
    for (row, class) in [(1i16, 0x159), (2, 0x15a), (3, 0x15b)] {
        let g = next_guid;
        next_guid += 1;
        spawn_boss(
            &mut area,
            g,
            class,
            Some(row),
            vec![PopulationHook::QuestAttach(i32::from(int::TEMPLE)), PopulationHook::UniqueSpawned],
        );
        council_guids.push(g);
    }
    for g in council_guids {
        assert!(area.kill_scripted(g, 0));
    }
    {
        let q = area.quests().unwrap();
        let temple = q.find(int::TEMPLE).unwrap();
        assert_eq!(q.list[temple].sp.a3q5.council_kills_remaining, 0);
        assert!(q.game_flag(real::TEMPLE, qs::JUST_COMPLETED));
        assert!(q.qget(0, real::TEMPLE, qs::STEP4));
    }

    // A minion kills Mephisto (0xF2) on Durance level 3 (0x66). Check forced dispatch by class and
    // credit for its owner.
    place_all(&mut area, 0x66);
    if let Some(q) = area.quests_mut() {
        let guard = q.find(int::GUARDIAN).unwrap();
        q.list[guard].active = false;
    }
    let meph_guid = next_guid;
    next_guid += 1;
    let meph_id = spawn_boss(&mut area, meph_guid, 0xf2, None, vec![PopulationHook::QuestAttach(i32::from(int::GUARDIAN))]);
    let pet_guid = next_guid;
    area.add_spawns(&crate::egress::frame::Game::default(), &[SpawnSpec { guid: pet_guid, x: 50, y: 50, seed: (9, 10), room: 1, class: Some(0x10f), creation_level: None }], 3);
    let pet_id = (area.st.units.len() - 1) as u32;
    area.set_pet_owner(pet_id, 0, 10); // Player ID for client 0.
    area.st.units[meph_id as usize].set(crate::monster::live::stat::HITPOINTS, 0);
    area.with_ctx(|ctx| ctx.kill_monster_by(meph_id, Some(pet_id), true));
    {
        let q = area.quests().unwrap();
        assert!(q.qget(0, real::GUARDIAN, qs::COMPLETED) && q.qget(0, real::GUARDIAN, qs::JUST_COMPLETED));
        assert!(q.requests.iter().any(|r| matches!(r, Request::SetClientStatus { client: 0, status: 3 })));
    }

    // Refresh command 0x40 queues 0x28 and 0x52 for client 0.
    let before = queued_frames(&game.clients[0]).len();
    area.refresh_quest_data(&mut game, 0);
    let after = queued_frames(&game.clients[0]);
    let added = &after[before..];
    assert!(added.iter().any(|p| p.first() == Some(&0x28)), "refresh_quest_data must queue 0x28");
    assert!(added.iter().any(|p| p.first() == Some(&0x52)), "refresh_quest_data must queue 0x52 QuestLog");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn palace_guard_initialization_stops_a_busy_jerhyn_before_a_later_retirement() {
    use crate::character::live_world::live_quest_view;

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, pop_start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    world.swap_active(&mut map, None, Some(0)).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    let pos = world.rooms[0].origin.map(|v| v * 5 + 10);
    let guard_marker = (0..600).find(|&class| world.population.object_shape(class).is_ok_and(|s| s.init == 19)).unwrap();
    let mut q = Quests::new(1, true, 0);
    let player = q.add_player(0, 1, 0, u16::MAX, [0; 48]);
    q.players[player].level = Some(LUT_GHOLEIN);
    let index = q.find(int::ARCANE).unwrap();
    let npc = Target { guid: 1234, class: 0xc9, unit_type: unit::MONSTER, ..Target::default() };
    q.units.insert(npc.unit(), npc);
    q.list[index].sp.a2q4.jerhyn_ai_active = true;
    q.list[index].sp.a2q4.jerhyn_monster_guid = Some(npc.guid);
    q.set_game_flag(real::SPOKE_TO_JERHYN, qs::JUST_COMPLETED);
    assert!(q.begin_npc_interaction(player, npc, 0, &mut Vec::<Seed>::new()));
    q.drain();

    let mut initialize = |q: &mut Quests| {
        live_quest_view::pull(&mut world.population.quest_view, q);
        world.population.create_live_object(guard_marker, pos, 0, 0).unwrap();
        live_quest_view::push(&mut world.population.quest_view, q);
    };
    initialize(&mut q);
    assert!(q.list[index].sp.a2q4.jerhyn_ai_active);
    assert!(!q.list[index].sp.a2q4.should_spawn_jerhyn);
    assert!(!q.npc_busy(npc.guid, None));
    assert_eq!(q.requests, [Request::ClearAiSub { unit: npc.unit(), client: 0 }]);
    let out = q.drain();
    assert_eq!(out.len(), 1);
    assert!(matches!(ServerMessage::decode(&out[0].1), Ok(ServerMessage::InteractionTarget(m)) if m.unit_id == npc.guid));
    q.requests.clear();
    initialize(&mut q);
    assert!(!q.list[index].sp.a2q4.jerhyn_ai_active);
    assert_eq!(q.requests, [Request::RemoveMonsterNow { guid: npc.guid }]);
    assert!(q.drain().is_empty());
}

/// Populate Lut Gholein and levels 0x29..=0x2E with seeds 0..4. Check for Jerhyn (0xC9), the Palace
/// Guard (0x14B) and unsupported initializers. Exercise the eleven Act II initialization slots
/// against the installed object table where available.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act2_object_inits_populate_without_unported_records_and_cover_all_11_fns() {
    let mut data = installed();
    for seed in 0..4 {
        let (source, stage) = WorldSource::generate_act2(&mut data, seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        let levels: Vec<i32> = source.wild_levels.iter().map(|l| l.id).collect();
        for id in ACT2_WILD_LEVELS {
            assert!(levels.contains(&id), "seed {seed}: missing Act II wild level {id} in {levels:?}");
        }
        let mut world = World::new(&source, stage, pop_start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        for room in 0..world.rooms.len() {
            world.swap_active(&mut map, prev, Some(room)).unwrap();
            world.init_new_rooms(&mut map).unwrap();
            prev = Some(room);
        }
        assert!(
            world.population.unported.is_empty(),
            "seed {seed}: unexpected unported Act II inits: {:?}",
            world.population.unported
        );
        let jerhyns = world.population.units.iter().filter(|u| u.kind == MONSTER && u.class == 0xc9).count();
        let guards = world.population.units.iter().filter(|u| u.kind == MONSTER && u.class == 0x14b).count();
        assert!(jerhyns >= 1, "seed {seed}: InitFn18 must spawn Jerhyn (0xc9) in Lut Gholein");
        assert!(guards >= 1, "seed {seed}: InitFn19 must spawn Palace Guard (0x14b) in Lut Gholein");
        assert!(world.population.quest_view.act23.a2q4_jerhyn_ai_active, "seed {seed}");
        world.map = Some(map);
    }

    // After Jerhyn's introduction, slot 18 skips placement and slot 19 respawns him (0xC9) with
    // resurrection enabled and sets the quest spawn flag.
    let (source_nf, stage_nf) = WorldSource::generate_act2(&mut data, 0).unwrap();
    let mut world_nf = World::new(&source_nf, stage_nf, pop_start(), GAME).unwrap();
    world_nf.population.quest_view.act23.spoke_to_jerhyn_just_completed = true;
    let mut map_nf = world_nf.map.take().unwrap();
    let mut prev_nf = None;
    for room in 0..world_nf.town_count {
        world_nf.swap_active(&mut map_nf, prev_nf, Some(room)).unwrap();
        world_nf.init_new_rooms(&mut map_nf).unwrap();
        prev_nf = Some(room);
    }
    assert!(world_nf.population.quest_view.act23.a2q4_should_spawn_jerhyn);
    assert!(world_nf.population.units.iter().any(|u| u.kind == MONSTER && u.class == 0xc9 && u.resurrect));
    assert!(world_nf.population.unported.is_empty());

    // Exercise Act II quest object initialization in a populated Lut Gholein room.
    let (source, stage) = WorldSource::generate_act2(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, pop_start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    world.swap_active(&mut map, None, Some(0)).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    let pos = world.rooms[0].origin.map(|v| v * 5 + 10);

    // Find an object class for each initialization slot in the installed table.
    let mut by_init = BTreeMap::<u8, i32>::new();
    for class in 0..600 {
        if let Ok(shape) = world.population.object_shape(class) {
            by_init.entry(shape.init).or_insert(class);
        }
    }

    // Slot 19 schedules event 7 one frame later.
    let c19 = by_init[&19];
    let u19 = world.population.create_live_object(c19, pos, 0, 0).unwrap();
    assert!(world.population.units[u19].object.as_ref().unwrap().events.contains(&(7, 1)));

    // Applying the altar mode is independent of starting the Tainted Sun quest.
    for (active, initial, saved) in [(true, 0, 0), (true, 0, 2), (false, 2, 2)] {
        let q = &mut world.population.quest_view.act23;
        q.a2q3_not_intro = active;
        q.a2q3_altar_init_ran = false;
        q.a2q3_altar_mode = saved;
        let index = world.population.create_live_object(by_init[&20], pos, 0, initial).unwrap();
        let unit = &world.population.units[index];
        assert_eq!(unit.mode, i32::from(saved));
        assert!(unit.object.as_ref().unwrap().do_update, "altar mode {initial} to {saved}");
        let q = &world.population.quest_view.act23;
        assert!(q.a2q3_altar_initialized);
        assert_eq!(q.a2q3_altar_guid, unit.guid as u32);
        assert_eq!(q.a2q3_altar_init_ran, active);
    }

    // Resuming the Orifice arms its timer and sets mode 2.
    world.population.quest_view.act23.a2q6_state_resume_flag = true;
    world.population.quest_view.act23.a2q6_portal_timer_armed = false;
    world.population.quest_view.act23.a2q6_portal_created = false;
    let u21 = world.population.create_live_object(by_init[&21], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[u21].mode, 2);
    assert!(world.population.quest_view.act23.a2q6_portal_timer);
    assert!(world.population.quest_view.act23.a2q6_portal_timer_armed);

    // Each end applies its own mode. Only an opening portal advances the saved state.
    use crate::quest::a2q4::{ARCANE_SANCTUARY, PALACE_CELLAR_3};
    let portal = by_init[&29];
    let delay = (world.population.object_shape(portal).unwrap().frame_cnt[1] >> 8) + 1;
    for (level, before, mode, after) in [
        (ARCANE_SANCTUARY, [0, 0], 0, [0, 0]),
        (PALACE_CELLAR_3, [0, 0], 0, [0, 0]),
        (ARCANE_SANCTUARY, [1, 2], 1, [2, 2]),
        (PALACE_CELLAR_3, [2, 1], 1, [2, 2]),
        (ARCANE_SANCTUARY, [2, 1], 2, [2, 1]),
        (PALACE_CELLAR_3, [1, 2], 2, [1, 2]),
        (LUT_GHOLEIN, [1, 2], 0, [1, 2]),
    ] {
        let room = world.rooms.iter().position(|r| r.level == level).unwrap();
        let at = world.rooms[room].origin.map(|v| v * 5 + 10);
        let q = &mut world.population.quest_view.act23;
        [q.a2q4_portal_state1, q.a2q4_portal_state2] = before;
        let index = world.population.create_live_object(portal, at, room, mode).unwrap();
        let unit = &world.population.units[index];
        let state = unit.object.as_ref().unwrap();
        assert_eq!(unit.mode, mode);
        assert_eq!(state.do_update, level != LUT_GHOLEIN, "level {level}, portal mode {mode}");
        if mode == 1 {
            assert_eq!(state.events, [(1, delay)]);
        } else {
            assert!(state.events.is_empty());
        }
        let q = &world.population.quest_view.act23;
        assert_eq!([q.a2q4_portal_state1, q.a2q4_portal_state2], after);
    }

    // The blocker always updates, but loses collision only when open.
    for (initial, saved) in [(0, 0), (0, 2), (2, 2)] {
        world.population.quest_view.act23.a2q4_portal_placed_state = saved;
        let index = world.population.create_live_object(by_init[&30], pos, 0, initial).unwrap();
        let unit = &world.population.units[index];
        let state = unit.object.as_ref().unwrap();
        assert_eq!(unit.mode, i32::from(saved));
        assert!(state.do_update, "blocker mode {initial} to {saved}");
        assert_eq!(state.remove_collision, saved == 2);
        assert_eq!(world.population.quest_view.act23.a2q4_blocker_guid, Some(unit.guid as u32));
    }

    // Staff chest slots 31 through 33 require no initialization.
    for init in [31u8, 32, 33] {
        let u = world.population.create_live_object(by_init[&init], pos, 0, 0).unwrap();
        assert_eq!(world.population.units[u].mode, 0);
    }

    // The chamber seal starts in mode 0 for an introduced quest and mode 2 with a portal. Some
    // object tables have no row for slot 37, so exercise it only when present.
    if let Some(&c37) = by_init.get(&37) {
        world.population.quest_view.act23.a2q6_not_intro = true;
        world.population.quest_view.act23.a2q6_portal_created = false;
        world.population.quest_view.act23.a2q6_chamber_open = false;
        let u37a = world.population.create_live_object(c37, pos, 0, 0).unwrap();
        assert_eq!(world.population.units[u37a].mode, 0);
        world.population.quest_view.act23.a2q6_portal_created = true;
        let u37b = world.population.create_live_object(c37, pos, 0, 0).unwrap();
        assert_eq!(world.population.units[u37b].mode, 2);
    }

    // Tyrael's door updates for both Duriel's saved mode and the forced open mode.
    let door = by_init[&38];
    let shape = world.population.object_shape(door).unwrap();
    for (active, initial, saved, expected) in [(true, 0, 0, 0), (true, 0, 1, 1), (false, 0, 1, 2), (false, 2, 0, 2)] {
        world.population.quest_view.act23.a2q6_not_intro = active;
        world.population.quest_view.act23.a2q6_duriel_state = saved;
        let index = world.population.create_live_object(door, pos, 0, initial).unwrap();
        let unit = &world.population.units[index];
        assert_eq!(unit.mode, expected);
        assert!(unit.object.as_ref().unwrap().do_update, "door mode {initial} to {expected}");
        let q = &world.population.quest_view.act23;
        assert!(q.a2q6_tyrael_present);
        assert_eq!(q.a2q6_tyrael_guid, Some(unit.guid as u32));
        assert_eq!(q.a2q6_tyrael_frames, shape.frame_cnt[1]);
    }

    assert!(world.population.unported.is_empty(), "unported: {:?}", world.population.unported);
}

/// Populate Kurast Docks and levels 0x4C..=0x53 with seeds 0..4. Check for Hratli (0xFD), Natalya
/// (0x129), the Dark Wanderer (0x170), the Compelling Orb (0x16E) and unsupported initializers.
/// Exercise the fifteen Act III quest and ambient object slots against the installed object table.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act3_object_inits_populate_without_unported_records_and_cover_all_15_fns() {
    let mut data = installed();
    for seed in 0..4 {
        let (source, stage) = WorldSource::generate_act3(&mut data, seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        let levels: Vec<i32> = source.wild_levels.iter().map(|l| l.id).collect();
        for id in ACT3_WILD_LEVELS {
            assert!(levels.contains(&id), "seed {seed}: missing Act III wild level {id} in {levels:?}");
        }
        let mut world = World::new(&source, stage, pop_start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        for room in 0..world.rooms.len() {
            world.swap_active(&mut map, prev, Some(room)).unwrap();
            world.init_new_rooms(&mut map).unwrap();
            prev = Some(room);
        }
        assert!(
            world.population.unported.is_empty(),
            "seed {seed}: unexpected unported Act III inits: {:?}",
            world.population.unported
        );
        let hratli = world.population.units.iter().filter(|u| u.kind == MONSTER && u.class == 0xfd).count();
        let natalya = world.population.units.iter().filter(|u| u.kind == MONSTER && u.class == 0x129).count();
        let orb = world.population.units.iter().filter(|u| u.kind == MONSTER && u.class == 0x16e).count();
        assert_eq!(hratli, 1, "seed {seed}: InitFn49 must spawn Hratli (0xfd) once");
        assert_eq!(natalya, 1, "seed {seed}: InitFn52 must spawn Natalya (0x129) once");
        assert_eq!(orb, 1, "seed {seed}: InitFn60 must spawn Compelling Orb monster (0x16e) once");
        assert!(world.population.quest_view.act23.a3q7_has_spawn_coords, "seed {seed}: InitFn43 must run");
        let waypoints: BTreeMap<i32, usize> = world
            .objects
            .iter()
            .filter(|o| o.shape.operate == operate::WAYPOINT)
            .fold(BTreeMap::new(), |mut acc, o| {
                *acc.entry(world.rooms[o.room].level).or_default() += 1;
                acc
            });
        assert_eq!(waypoints.get(&KURAST_DOCKTOWN), Some(&1), "seed {seed}");
        world.map = Some(map);
    }

    // Exercise Act III object initialization directly in Kurast Docks room 0.
    let (source, stage) = WorldSource::generate_act3(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, pop_start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    world.swap_active(&mut map, None, Some(0)).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    let pos = world.rooms[0].origin.map(|v| v * 5 + 10);

    let mut by_init = BTreeMap::<u8, i32>::new();
    for class in 0..573 {
        if let Ok(shape) = world.population.object_shape(class) {
            by_init.entry(shape.init).or_insert(class);
        }
    }

    // Both branches apply a mode even when the tome already has that mode.
    let tome = by_init[&23];
    let shape = world.population.object_shape(tome).unwrap();
    for (active, initial, saved, expected) in [(true, 0, 0, 0), (true, 0, 1, 1), (false, 0, 0, 2), (false, 2, 0, 2)] {
        world.population.quest_view.act23.a3q1_not_intro = active;
        world.population.quest_view.act23.a3q1_tome_mode = saved;
        let index = world.population.create_live_object(tome, pos, 0, initial).unwrap();
        let unit = &world.population.units[index];
        let state = unit.object.as_ref().unwrap();
        assert_eq!(unit.mode, expected);
        assert!(state.do_update, "tome mode {initial} to {expected}");
        assert_eq!(state.selectable, i32::from(shape.selectable[initial as usize]));
    }

    // The Gidbinn uses mode 2 before introduction and records its position after introduction.
    world.population.quest_view.act23.a3q3_not_intro = false;
    let u25a = world.population.create_live_object(by_init[&25], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[u25a].mode, 2);
    world.population.quest_view.act23.a3q3_not_intro = true;
    let u25b = world.population.create_live_object(by_init[&25], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[u25b].mode, 0);
    assert!(!world.population.units[u25b].object.as_ref().unwrap().do_update);
    assert!(world.population.quest_view.act23.a3q3_serpent_location_valid);
    assert_eq!(world.population.quest_view.act23.a3q3_gidbinn_pos, pos);

    // Initialize a goo pile.
    let u27 = world.population.create_live_object(by_init[&27], pos, 0, 0).unwrap();
    assert!(matches!(world.population.units[u27].object.as_ref().unwrap().shrine, 0 | 3));

    // The altar always applies the quest stage. Targetability uses the original mode.
    let altar = by_init[&39];
    let shape = world.population.object_shape(altar).unwrap();
    for (initial, stage) in [(0, 0), (0, 2), (2, 2)] {
        world.population.quest_view.act23.a3q3_quest_stage = stage;
        let u39 = world.population.create_live_object(altar, pos, 0, initial).unwrap();
        let unit = &world.population.units[u39];
        let state = unit.object.as_ref().unwrap();
        assert_eq!(unit.mode, i32::from(stage));
        assert!(state.do_update, "altar mode {initial} to {stage}");
        assert_eq!(state.selectable, i32::from(shape.selectable[initial as usize]));
        let q = &world.population.quest_view.act23;
        assert_eq!(q.a3q3_altar_guid, unit.guid as u32);
        assert_eq!(q.a3q3_altar_pos, pos);
        assert_eq!(q.a3q3_altar_frames, shape.frame_cnt[1]);
        assert_eq!(q.a3q3_quest_stage, stage);
    }

    // The stairs always apply a mode. The lever stays quiet on an active quest.
    let stairs = by_init[&41];
    let shape = world.population.object_shape(stairs).unwrap();
    for (active, initial, saved, expected) in [(true, 0, 0, 0), (true, 0, 1, 1), (true, 2, 2, 2), (false, 2, 0, 2)] {
        world.population.quest_view.act23.a3q2_not_intro = active;
        world.population.quest_view.act23.a3q2_sewer_stairs_mode = saved;
        let index = world.population.create_live_object(stairs, pos, 0, initial).unwrap();
        let unit = &world.population.units[index];
        let state = unit.object.as_ref().unwrap();
        assert_eq!(unit.mode, expected);
        assert!(state.do_update, "stairs mode {initial} to {expected}");
        assert_eq!(state.selectable, i32::from(shape.selectable[initial as usize]));
        let q = &world.population.quest_view.act23;
        assert!(q.a3q2_sewer_stairs_initialized);
        assert_eq!(q.a3q2_sewer_stairs_guid, unit.guid as u32);
        assert_eq!(q.a3q2_sewer_stairs_frames, shape.frame_cnt[1]);
    }
    world.population.quest_view.act23.a3q2_not_intro = true;
    let lever = world.population.create_live_object(by_init[&42], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[lever].mode, 0);
    assert!(!world.population.units[lever].object.as_ref().unwrap().do_update);
    world.population.quest_view.act23.a3q2_not_intro = false;
    let u42 = world.population.create_live_object(by_init[&42], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[u42].mode, 2);

    // Check the Hell Gate and Mephisto's bridge together.
    world.population.quest_view.act23.a3q6_mephisto_approach_mode = 1;
    let u44 = world.population.create_live_object(by_init[&44], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[u44].mode, 1);
    assert!(world.population.quest_view.act23.a3q6_bridge_valid);
    world.population.quest_view.act23.a3q6_mephisto_anim_mode = 0;
    let u45 = world.population.create_live_object(by_init[&45], pos, 0, 0).unwrap();
    assert!(world.population.units[u45].object.as_ref().unwrap().events.contains(&(7, 0x14)));
    assert!(world.population.quest_view.act23.a3q6_bridge2_valid);

    // The ambient jungle swarm should initialize without reporting an unsupported operation.
    let _u46 = world.population.create_live_object(by_init[&46], pos, 0, 0).unwrap();

    // After Hratli's introduction, slot 49 skips the dock spawn. Slot 50 spawns him (0xFD) at the
    // forge with resurrection enabled and records valid coordinates and map AI.
    let (source_nf, stage_nf) = WorldSource::generate_act3(&mut data, 0).unwrap();
    let mut world_nf = World::new(&source_nf, stage_nf, pop_start(), GAME).unwrap();
    world_nf.population.quest_view.act23.spoke_to_hratli_just_completed = true;
    let mut map_nf = world_nf.map.take().unwrap();
    let mut prev_nf = None;
    for room in 0..world_nf.town_count {
        world_nf.swap_active(&mut map_nf, prev_nf, Some(room)).unwrap();
        world_nf.init_new_rooms(&mut map_nf).unwrap();
        prev_nf = Some(room);
    }
    assert!(world_nf.population.quest_view.act23.a3q0_hratli_coords_valid);
    assert!(world_nf.population.quest_view.act23.a3q0_hratli_map_ai_set);
    assert!(world_nf.population.units.iter().any(|u| u.kind == MONSTER && u.class == 0xfd && u.resurrect));
    assert!(world_nf.population.unported.is_empty());

    // Mephisto's door opens in mode 2 once the orb is smashed.
    world.population.quest_view.act23.a3q5_orb_smashed = true;
    let u53 = world.population.create_live_object(by_init[&53], pos, 0, 0).unwrap();
    assert_eq!(world.population.units[u53].mode, 2);

    assert!(world.population.unported.is_empty(), "unported: {:?}", world.population.unported);
}
