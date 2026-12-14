//! Quest framework tests for initialization, joins, NPC interactions, timers, log states and act
//! progress.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{
    EXTENDED, QuestData, QuestTimer, Quests, Request, Target, TimerFn, act1, acts, get, gossip, int, qs, real, set,
};
use crate::seed::Seed;

const AKARA: i32 = 0x94;
const WARRIV: i32 = 0x9B;
const FLAVIE: i32 = 0x10A;
const DIABLO: i32 = 0xF3;
const SEED_DRAW: u32 = 0x2468_ACE1;

fn game(players: usize, expansion: bool) -> (Quests, Vec<Seed>) {
    let mut q = Quests::new(SEED_DRAW, expansion, 0);
    for p in 0..players {
        q.add_player(p, p as u32 + 1, 4, 0xFFFF, [0; 48]);
    }
    let seeds = (0..players).map(|p| Seed::from_words(0x0BAD_F00D, 666 + p as u32)).collect();
    (q, seeds)
}

/// Join every player at experience frame zero, place them in `level` and discard the join packets.
fn joined(players: usize, expansion: bool, level: i32) -> (Quests, Vec<Seed>) {
    let (mut q, mut seeds) = game(players, expansion);
    for p in 0..players {
        q.on_player_join(p, 0, &mut seeds);
        q.players[p].level = Some(level);
        q.players[p].room = Some(1);
    }
    q.drain();
    (q, seeds)
}

fn npc(class: i32, guid: u32) -> Target {
    Target { guid, class, unit_type: 1, room: Some(1), ..Target::default() }
}

fn decode(out: &[(usize, Vec<u8>)]) -> Vec<(usize, ServerMessage)> {
    out.iter().map(|(client, packet)| (*client, ServerMessage::decode(packet).unwrap())).collect()
}

fn state(client: usize, quest: u8, flags: u8, state: u8, value: u16) -> (usize, ServerMessage) {
    (client, ServerMessage::QuestItemState(s2c::QuestItemState { quest, flags, state, value }))
}

fn opcodes(out: &[(usize, Vec<u8>)]) -> Vec<(usize, u8)> {
    out.iter().map(|(client, packet)| (*client, packet[0])).collect()
}

/// Expected 0x27 entries for the NPC class in table order.
fn rows(table: gossip::Gossip, index: usize, class: i32) -> Vec<(u8, u16)> {
    table[index].iter().filter(|row| i32::from(row.0) == class).map(|row| (if row.2 == 1 { 0 } else { row.2 }, row.1)).collect()
}

/// Each new entry goes first, so packet order reverses insertion order.
fn newest_first(adds: &[Vec<(u8, u16)>]) -> Vec<(u8, u16)> {
    let mut text = Vec::new();
    for add in adds {
        for &entry in add {
            text.insert(0, entry);
        }
    }
    text
}

fn npc_text(message: &ServerMessage) -> (u32, Vec<(u8, u16)>) {
    let ServerMessage::NpcInfo(info) = message else { panic!("expected 0x27, got {message:?}") };
    (info.unit_id, info.entries.iter().take(usize::from(info.count)).map(|e| (e.menu, e.string_id)).collect())
}

#[test]
fn the_walk_runs_simple_quests_40_to_37_then_the_extended_rows_from_36_down() {
    let (q, _) = game(0, false);
    let internals: Vec<u8> = q.list.iter().map(|quest| quest.internal).collect();
    let mut want = vec![40, 39, 38, 37];
    want.extend(EXTENDED.iter().rev().map(|row| row.internal));
    assert_eq!(internals, want);
    assert_eq!(q.quest(37).act, 0);
    assert_eq!(q.quest(40).act, 4);
    assert_eq!(q.find(int::DEN), Some(4 + 35));
}

#[test]
fn the_first_join_picks_the_set_and_every_join_sends_intro_flags_record_and_game_record() {
    let (mut q, mut seeds) = game(2, false);
    q.on_player_join(0, 0, &mut seeds);
    assert!(q.picked);
    let first = decode(&q.drain());
    assert_eq!(first.len(), 3);
    assert_eq!(first[0], (0, ServerMessage::QuestIntroFlags(s2c::QuestIntroFlags { flags: vec![1; 37] })));
    assert!(matches!(&first[1], (0, ServerMessage::QuestInfo(info)) if info.unit_type == 6 && info.unit_id == 0 && info.data == vec![0; 96]));
    assert!(matches!(&first[2], (0, ServerMessage::GameQuestInfo(info)) if info.data == vec![0; 96]));
    // A later join only runs the JoinedGame handlers and sends the same three packets.
    q.on_player_join(1, 0, &mut seeds);
    assert_eq!(opcodes(&q.drain()), vec![(1, 0x5E), (1, 0x28), (1, 0x29)]);
}

#[test]
fn reconnect_mode_retires_the_quests_the_first_player_finished() {
    let (mut q, mut seeds) = game(1, false);
    set(&mut q.players[0].record, real::DEN, qs::COMPLETED);
    q.on_player_join(0, 0, &mut seeds);
    let den = q.quest(int::DEN);
    assert!(!den.not_intro && !den.active);
    assert!(get(&q.flags, real::DEN, qs::FINISHED_PREVIOUS));
    let out = decode(&q.drain());
    let ServerMessage::QuestIntroFlags(flags) = &out[0].1 else { panic!() };
    let mut want = vec![1; 37];
    want[1] = 0;
    assert_eq!(flags.flags, want);
    // Warriv (field3 1) is never retired.
    assert!(q.quest(int::WARRIV).not_intro);
}

#[test]
fn npc_wants_interact_follows_the_active_filters_of_the_clients_act() {
    let (mut q, _) = joined(1, false, 1);
    let akara = npc(AKARA, 70);
    let wants = |q: &mut Quests, target: Target, flag: bool| {
        let result = q.npc_wants_interact(0, target, flag);
        let out = decode(&q.drain());
        if result {
            assert_eq!(out, vec![(0, ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: target.guid }))]);
        } else {
            assert!(out.is_empty());
        }
        result
    };
    // A monster without the interaction flag cannot offer a quest.
    assert!(!wants(&mut q, akara, false));
    // Check Akara's first greeting before the introduced Den quest in state 1.
    assert!(wants(&mut q, akara, true));
    q.players[0].spoken |= 1 << super::spoken_bit(AKARA);
    assert!(wants(&mut q, akara, true));
    set(&mut q.players[0].record, real::DEN, qs::COMPLETED);
    assert!(!wants(&mut q, akara, true));
    // Flavie offers dialogue until the Den is marked just completed.
    let (mut q, _) = joined(1, false, 1);
    assert!(wants(&mut q, npc(FLAVIE, 71), true));
    q.set_game_flag(real::DEN, qs::JUST_COMPLETED);
    assert!(!wants(&mut q, npc(FLAVIE, 71), true));
    // Warriv until the player spoke to him.
    assert!(wants(&mut q, npc(WARRIV, 72), true));
    set(&mut q.players[0].record, real::SPOKE_TO_WARRIV, qs::COMPLETED);
    assert!(!wants(&mut q, npc(WARRIV, 72), true));
    // Act II clients skip Act I filters.
    let (mut q, _) = joined(1, false, 1);
    q.players[0].client_act = 1;
    assert!(!wants(&mut q, akara, true));
}

#[test]
fn closing_rescued_cains_dialogue_blocks_new_conversations_only_in_tristram() {
    let (mut q, mut seeds) = joined(3, false, 38);
    let rescued = npc(super::a1q4::CAIN_TRISTRAM, 70);
    for player in [0, 1] {
        assert!(q.begin_npc_interaction(player, rescued, 0, &mut seeds));
        let out = decode(&q.drain());
        assert_eq!(npc_text(&out[0].1), (70, vec![(0, 0x7C)]));
    }

    q.end_npc_interaction(0, rescued, &mut seeds);
    assert!(!q.begin_npc_interaction(0, rescued, 0, &mut seeds));
    assert!(!q.begin_npc_interaction(2, rescued, 0, &mut seeds));
    assert!(q.drain().is_empty());
    assert_eq!(q.npc_session_state(70, 1), Some(0));
    q.end_npc_interaction(1, rescued, &mut seeds);
    assert!(!q.npc_busy(70, None));
    assert!(!q.begin_npc_interaction(2, rescued, 0, &mut seeds));

    q.players[2].level = Some(1);
    q.qset(2, real::CAIN, qs::REWARD_AWAITS);
    assert!(q.begin_npc_interaction(2, npc(super::a1q4::CAIN_TOWN, 71), 0, &mut seeds));
    let out = decode(&q.drain());
    assert!(npc_text(&out[0].1).1.contains(&(0, 0x7B)));
}

#[test]
fn akara_accepts_the_den_and_closing_her_menu_broadcasts_step_one() {
    let (mut q, mut seeds) = joined(2, false, 1);
    let akara = npc(AKARA, 70);
    assert!(q.begin_npc_interaction(0, akara, 0, &mut seeds));
    let out = decode(&q.drain());
    assert_eq!(out.len(), 3);
    // Introduction quest 37 adds its entry before the Den, so the Den appears first in the menu.
    let want = newest_first(&[rows(gossip::QUEST37, 0, AKARA), rows(gossip::A1Q1, 0, AKARA)]);
    assert!(!want.is_empty());
    assert_eq!(npc_text(&out[0].1), (70, want));
    assert!(matches!(&out[1], (0, ServerMessage::GameQuestInfo(_))));
    assert!(matches!(&out[2], (0, ServerMessage::QuestInfo(info)) if info.unit_type == 1 && info.unit_id == 70));
    assert!(q.npc_busy(70, Some(0)) && !q.npc_busy(70, Some(1)));
    // A second 0x13 while the menu is open does nothing.
    assert!(!q.begin_npc_interaction(0, akara, 0, &mut seeds));

    // Accepting message 0x40 sets state 2 and step 2 for every player and opens a new menu.
    q.on_npc_gossip(0, Some(akara), 0x40, &mut seeds);
    assert_eq!(opcodes(&q.drain()), vec![(0, 0x27), (0, 0x29)]);
    let den = q.quest(int::DEN);
    assert_eq!((den.state, den.prev), (2, 0));
    assert!(q.players.iter().all(|player| get(&player.record, real::DEN, qs::STEP2)));

    // Closing the menu broadcasts previous state 1 to eligible players.
    q.end_npc_interaction(0, akara, &mut seeds);
    assert_eq!(decode(&q.drain()), vec![state(0, 1, 0, 1, 0), state(1, 1, 0, 1, 0)]);
    assert!(!q.npc_busy(70, None));
    assert!(!q.quest(int::DEN).has(super::ev::NPC_DEACTIVATE));

    // Leaving town advances state 2 to 3 with step 3. Previous state 1 suppresses another packet.
    q.players[0].level = Some(act1::LEVEL_BLOOD_MOOR);
    q.on_player_entered_area(0, 1, act1::LEVEL_BLOOD_MOOR, &mut seeds);
    assert!(q.drain().is_empty());
    assert_eq!(q.quest(int::DEN).state, 3);
    assert!(get(&q.players[1].record, real::DEN, qs::STEP3));
    // Entering the Den sets previous state 2 and step 4 for every player.
    q.players[0].level = Some(act1::LEVEL_DEN);
    q.on_player_entered_area(0, act1::LEVEL_BLOOD_MOOR, act1::LEVEL_DEN, &mut seeds);
    assert_eq!(decode(&q.drain()), vec![state(0, 1, 0, 2, 0), state(1, 1, 0, 2, 0)]);
    assert!(q.players.iter().all(|player| get(&player.record, real::DEN, qs::STEP4)));
}

#[test]
fn the_den_reward_message_completes_the_quest_and_grants_a_skill_point() {
    let (mut q, mut seeds) = joined(1, false, 1);
    let akara = npc(AKARA, 70);
    let record = &mut q.players[0].record;
    set(record, real::DEN, qs::JUST_COMPLETED);
    set(record, real::DEN, qs::REWARD_AWAITS);
    set(record, real::DEN, qs::STEP4);
    let den = q.find(int::DEN).unwrap();
    q.list[den].state = 4;
    q.on_npc_gossip(0, Some(akara), 0x4C, &mut seeds);
    let record = &q.players[0].record;
    assert!(get(record, real::DEN, qs::COMPLETED) && !get(record, real::DEN, qs::REWARD_AWAITS) && !get(record, real::DEN, qs::STEP4));
    assert!(get(record, real::RESPEC, qs::JUST_COMPLETED) && get(record, real::RESPEC, qs::REWARD_AWAITS));
    assert_eq!(q.quest(int::DEN).state, 5);
    assert_eq!(q.requests, vec![Request::NewSkills { client: 0 }]);
    assert_eq!(opcodes(&q.drain()), vec![(0, 0x27), (0, 0x29)]);
}

#[test]
fn gidbinn_failed_drop_disarms_the_boss_without_retrying() {
    use super::{Seeds, Spawn, UnitRef, code, ev};

    struct NoSpace {
        leader: UnitRef,
        attempts: usize,
    }
    impl Seeds for NoSpace {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }
        fn is_boss(&mut self, unit: UnitRef) -> bool {
            unit == self.leader
        }
        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            assert_eq!(*spawn, Spawn::ItemDrop { at: self.leader, code: code(b"g33 "), level: 1, quality: 2 });
            self.attempts += 1;
            None
        }
    }

    let (mut q, _) = joined(1, true, 78);
    let index = q.find(int::BLADE).unwrap();
    let leader = npc(0x197, 50);
    let minion = npc(0x197, 51);
    let mut seeds = NoSpace { leader: leader.unit(), attempts: 0 };
    q.list[index].handlers |= 1 << ev::MONSTER_KILLED;
    q.list[index].sp.a3q3.can_drop_blade = true;
    q.list[index].sp.a3q3.serpent_guid = leader.guid;
    q.attach(leader.guid, int::BLADE);
    q.attach(minion.guid, int::BLADE);
    q.on_monster_killed(minion, Some(0), None, &mut seeds);
    assert!(q.list[index].sp.a3q3.can_drop_blade);
    assert_eq!(seeds.attempts, 0);
    q.on_monster_killed(leader, Some(0), None, &mut seeds);
    assert!(!q.list[index].sp.a3q3.can_drop_blade);
    assert!(!q.list[index].sp.a3q3.serpent_item_dropped);
    assert!(!q.qget(0, real::BLADE, qs::STEP4));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
    q.on_monster_killed(leader, Some(0), None, &mut seeds);
    assert_eq!(seeds.attempts, 1);
}

#[test]
fn gidbinn_hand_in_shares_act_three_credit_and_grants_both_rewards_once_in_either_order() {
    use super::{QuestItem, a3q3, code, unit};

    let (mut q, mut seeds) = joined(4, true, 75);
    let index = q.find(int::BLADE).unwrap();
    let ormus = npc(0xff, 70);
    let asheara = npc(0xfc, 71);
    for player in 0..3 {
        q.players[player].party = 1;
        q.qset(player, real::ABLE_ACT3, qs::COMPLETED);
    }
    q.players[2].level = Some(40);
    let blade = code(b"g33 ");
    let item = Target { unit_type: unit::ITEM, guid: 100, class: blade as i32, ..Target::default() };
    q.players[0].items.push(QuestItem { code: blade, guid: item.guid, quest: int::BLADE + 1 });
    q.attach_unit(item.unit(), int::BLADE);
    q.on_item_picked_up(0, item, &mut seeds);
    q.on_item_picked_up(0, item, &mut seeds);
    assert_eq!(q.requests.iter().filter(|r| matches!(r, Request::Sound { sound: 0x41, .. })).count(), 1);
    q.drain();
    q.requests.clear();
    assert!(q.begin_npc_interaction(0, ormus, 0, &mut seeds));
    let out = decode(&q.drain());
    assert!(npc_text(&out[0].1).1.contains(&(0, 0x24b)));
    q.on_npc_gossip(0, Some(ormus), 0x24b, &mut seeds);
    assert!(!q.has_item(0, blade));
    assert_eq!(q.requests, [Request::RemoveItem { client: 0, code: blade }]);
    assert!(q.game_flag(real::BLADE, qs::JUST_COMPLETED));
    assert_eq!(q.list[index].state, 5);
    q.end_npc_interaction(0, ormus, &mut seeds);
    assert!(q.list[index].sp.a3q3.altar_location_valid);
    for player in 0..4 {
        assert_eq!(q.qget(player, real::BLADE, qs::STEP6), player < 2);
        assert_eq!(q.qget(player, real::BLADE, qs::CANNOT_COMPLETE), player >= 2);
    }

    assert_eq!([0, 1, 2].map(a3q3::ring_level), [21, 35, 75]);
    for player in 0..2 {
        let hire = (asheara, 0x24d, qs::STEP7, Some(Request::HireMerc { client: player, npc: asheara.class }));
        let ring = (ormus, 0x251, qs::STEP8, None);
        let rewards = if player == 0 { [hire, ring] } else { [ring, hire] };
        assert_eq!(a3q3::status(&mut q, index, player), Some(5));
        for (i, (seller, message, step, request)) in rewards.into_iter().enumerate() {
            assert!(a3q3::active(&q, index, seller.class, player));
            q.drain();
            q.requests.clear();
            assert!(q.begin_npc_interaction(player, seller, 0, &mut seeds));
            let out = decode(&q.drain());
            assert!(npc_text(&out[0].1).1.contains(&(0, message)));
            q.on_npc_gossip(player, Some(seller), message, &mut seeds);
            q.on_npc_gossip(player, Some(seller), message, &mut seeds);
            q.end_npc_interaction(player, seller, &mut seeds);
            assert_eq!(q.requests, request.as_slice());
            assert!(q.qget(player, real::BLADE, step));
            assert!(!a3q3::active(&q, index, seller.class, player));
            assert_eq!(q.qget(player, real::BLADE, qs::JUST_COMPLETED), i == 1);
            assert_eq!(q.qget(player, real::BLADE, qs::COMPLETED), i == 1);
            assert_eq!(q.has_participated(index, player), i == 1);
            let status = if i == 1 { 13 } else if step == qs::STEP7 { 6 } else { 5 };
            assert_eq!(a3q3::status(&mut q, index, player), Some(status));
        }
    }
}

#[test]
fn only_the_first_restored_stone_can_arm_the_portal_during_step_four() {
    use super::{a1q4, unit};

    let (mut q, mut seeds) = game(1, true);
    q.qset(0, real::CAIN, qs::STEP4);
    q.on_player_join(0, 0, &mut seeds);
    // The active quest consumes restoration even if another stone initializes before 0x11.
    for class in [0x12, 0x11] {
        let stone = Target { unit_type: unit::OBJECT, class, guid: class as u32, ..Target::default() };
        a1q4::init_cairn_stone(&mut q, stone);
        assert!(q.requests.contains(&Request::SetMode { unit: stone.unit(), mode: 2 }));
        let data = &q.quest(int::CAIN).sp.a1q4;
        assert!(!data.stones_restore_pending && !data.portal_timer && q.timers.is_empty());
    }
}

#[test]
fn restored_cairn_portal_attempts_once_per_due_tick_without_deferred_spawns() {
    use super::{Seeds, Spawn, a1q4, unit};

    struct BlockedPortal(u32);
    impl Seeds for BlockedPortal {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            assert_eq!(*spawn, Spawn::Portal { class: 0x3C, room: Some(7), x: 104, y: 204, level: 0x26, mode: 0 });
            self.0 += 1;
            None
        }
    }

    for progress in [qs::COMPLETED, qs::FINISHED_PREVIOUS, qs::STEP4] {
        let (mut q, mut seeds) = game(1, true);
        q.qset(0, real::CAIN, progress);
        q.on_player_join(0, 0, &mut seeds);
        let cain = q.quest(int::CAIN);
        assert!(cain.sp.a1q4.stones_restore_pending && cain.sp.a1q4.stones_solved);
        assert_eq!(cain.not_intro, progress == qs::STEP4);
        let stone = Target { unit_type: unit::OBJECT, class: 0x11, guid: 77, room: Some(7), x: 100, y: 200, mode: 0 };
        if progress != qs::STEP4 {
            a1q4::init_cairn_stone(&mut q, Target { class: 0x12, guid: 76, ..stone });
            assert!(q.timers.is_empty());
        }
        q.units.insert(stone.unit(), stone);
        a1q4::init_cairn_stone(&mut q, stone);
        a1q4::init_cairn_stone(&mut q, stone);
        let timer = QuestTimer { quest: int::CAIN, callback: TimerFn::Quest(a1q4::TIMER_PORTAL), ticks: 1, timeout: 1 };
        assert_eq!(q.timers, [timer]);

        let mut blocked = BlockedPortal(0);
        for (attempts, deadline) in [(0, 1), (1, 3), (1, 3), (2, 5)] {
            q.process_timers(&mut blocked);
            assert_eq!(blocked.0, attempts);
            assert_eq!(q.timers, [QuestTimer { ticks: deadline, ..timer }]);
            assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(Spawn::Portal { .. }))));
            let data = &q.quest(int::CAIN).sp.a1q4;
            assert!(data.portal_timer && !data.portal_made);
        }
    }
}

#[test]
fn the_den_completion_timer_fires_on_the_ninth_quest_tick() {
    let (mut q, mut seeds) = joined(2, false, 1);
    let index = q.find(int::DEN).unwrap();
    q.list[index].state = 4;
    set(&mut q.players[0].record, real::DEN, qs::JUST_COMPLETED);
    q.add_timer(int::DEN, TimerFn::DenNotify, 8);
    assert_eq!(q.timers, vec![QuestTimer { quest: int::DEN, callback: TimerFn::DenNotify, ticks: 8, timeout: 8 }]);
    for _ in 0..8 {
        q.process_timers(&mut seeds);
    }
    assert!(q.drain().is_empty());
    q.process_timers(&mut seeds);
    // JustCompleted shows previous state 5. The other player sees 0xC.
    assert_eq!(decode(&q.drain()), vec![state(0, 1, 0, 5, 0), state(1, 1, 0, 0xC, 0)]);
    assert!(q.timers.is_empty());
}

#[test]
fn quest_timer_deadlines_are_mirrored_when_the_tick_reaches_minus_one() {
    let (mut q, mut seeds) = joined(1, false, 1);
    let den = q.find(int::DEN).unwrap();
    q.list[den].state = 4;
    // The deadline -2 (0xFFFFFFFE) is not below the ticks -9..=-2 in the unsigned compare.
    q.tick = -10;
    q.add_timer(int::DEN, TimerFn::DenNotify, 8);
    assert_eq!(q.timers[0].ticks, -2);
    for _ in 0..8 {
        q.process_timers(&mut seeds);
    }
    assert_eq!(q.timers.len(), 1);
    // At tick -1 the deadline becomes -1 - (-2) = 1, which is below 0xFFFFFFFF.
    q.process_timers(&mut seeds);
    assert!(q.timers.is_empty());
    // The same unsigned compare fires a small deadline at once while the tick is negative.
    q.tick = -3;
    q.add_timer(int::DEN, TimerFn::DenNotify, 8);
    assert_eq!(q.timers[0].ticks, 5);
    q.process_timers(&mut seeds);
    assert!(q.timers.is_empty());
}

#[test]
fn display_state_follows_quest_get_quest_log_display_state() {
    let (q, _) = game(0, false);
    let mut den: QuestData = q.quest(int::DEN).clone();
    let mut record = [0u16; 48];
    den.prev = 2;
    den.state = 3;
    assert_eq!(Quests::display_state(&den, &record), 2);
    set(&mut record, real::DEN, qs::CANNOT_COMPLETE);
    assert_eq!(Quests::display_state(&den, &record), 0xC);
    den.state = 4;
    den.prev = 5;
    assert_eq!(Quests::display_state(&den, &record), 0xC);
    set(&mut record, real::DEN, qs::JUST_COMPLETED);
    assert_eq!(Quests::display_state(&den, &record), 5);
    let mut sun = q.quest(int::TAINTED_SUN).clone();
    sun.state = 4;
    sun.prev = 4;
    assert_eq!(Quests::display_state(&sun, &[0; 48]), 4);
    sun.prev = 2;
    assert_eq!(Quests::display_state(&sun, &[0; 48]), 0xC);
}

#[test]
fn flavie_draws_her_gossip_table_from_the_player_seed() {
    let (mut q, mut seeds) = joined(1, false, 1);
    let mut want_seed = seeds[0].clone();
    assert!(q.begin_npc_interaction(0, npc(FLAVIE, 71), 0, &mut seeds));
    let out = decode(&q.drain());
    let first = want_seed.draw_below(2) as usize;
    let second = want_seed.draw_below(2) as usize;
    assert_eq!(npc_text(&out[0].1), (71, newest_first(&[rows(gossip::A1Q7, first, FLAVIE), rows(gossip::A1Q7, second, FLAVIE)])));
    // With the Den closed, choose one of three lines starting at index 2.
    let (mut q, mut seeds) = joined(1, false, 1);
    set(&mut q.players[0].record, real::DEN, qs::REWARD_AWAITS);
    let mut want_seed = seeds[0].clone();
    assert!(q.begin_npc_interaction(0, npc(FLAVIE, 71), 0, &mut seeds));
    let out = decode(&q.drain());
    let first = want_seed.draw_below(3) as usize + 2;
    let second = want_seed.draw_below(3) as usize + 2;
    assert_eq!(npc_text(&out[0].1), (71, newest_first(&[rows(gossip::A1Q7, first, FLAVIE), rows(gossip::A1Q7, second, FLAVIE)])));
}

/// The Dry Hills timer draws a delay in 15..17 from the quest seed. Begin the eclipse if Act II is
/// loaded, otherwise defer it until a player enters Lut Gholein.
#[test]
fn the_tainted_sun_darkens_after_the_dry_hills_timer_when_act_two_is_loaded() {
    for loaded in [true, false] {
        let (mut q, mut seeds) = joined(1, false, acts::LEVEL_LUT_GHOLEIN);
        q.players[0].client_act = 1;
        q.acts_loaded[1] = loaded;
        let mut quest_seed = q.seed.clone();
        let timeout = quest_seed.roll_range(0xF, 0x11);
        q.players[0].level = Some(0x2C);
        q.on_player_entered_area(0, acts::LEVEL_LUT_GHOLEIN, 0x2C, &mut seeds);
        assert_eq!(q.timers, vec![QuestTimer { quest: int::TAINTED_SUN, callback: TimerFn::CheckDarkness, ticks: timeout, timeout }]);
        for _ in 0..timeout {
            q.process_timers(&mut seeds);
        }
        assert!(q.drain().is_empty());
        q.process_timers(&mut seeds);
        let begin = |q: &Quests| q.requests.contains(&Request::TaintedSunBegin);
        let darkness = vec![
            (0, ServerMessage::ActTimer(s2c::ActTimer { index: 5, ticks: 0, eclipse: 1 })),
            state(0, int::TAINTED_SUN, 0x10, 0, 0),
        ];
        let mut want = vec![state(0, int::TAINTED_SUN, 0, 1, 0)];
        if loaded {
            want.extend(darkness.iter().cloned());
        }
        assert_eq!(decode(&q.drain()), want, "act two loaded {loaded}");
        assert_eq!(begin(&q), loaded);
        let sun = q.quest(int::TAINTED_SUN);
        assert_eq!((sun.state, sun.sp.sun_darkened, sun.sp.begin_pending), (1, loaded, !loaded));
        assert_eq!(get(&q.players[0].record, real::TAINTED_SUN, qs::STEP2), loaded);
        if !loaded {
            // Entering Lut Gholein with Act II loaded runs the pending begin.
            q.acts_loaded[1] = true;
            q.players[0].level = Some(acts::LEVEL_LUT_GHOLEIN);
            q.on_player_entered_area(0, 0x2C, acts::LEVEL_LUT_GHOLEIN, &mut seeds);
            let mut want = vec![state(0, int::TAINTED_SUN, 0, 1, 0)];
            want.extend(darkness.iter().cloned());
            assert_eq!(decode(&q.drain()), want);
            assert!(begin(&q));
            assert!(get(&q.players[0].record, real::TAINTED_SUN, qs::STEP2));
            assert!(!q.quest(int::TAINTED_SUN).sp.begin_pending);
        }
    }
}

/// After Diablo dies, save at 75 seconds. In classic games, return to the Pandemonium Fortress at
/// 90 seconds and leave at 95 seconds.
#[test]
fn diablos_kill_arms_the_save_return_and_leave_timer() {
    for expansion in [false, true] {
        let (mut q, mut seeds) = joined(1, expansion, acts::LEVEL_CHAOS_SANCTUARY);
        q.players[0].room = Some(7);
        let diablo = Target { guid: 500, class: DIABLO, unit_type: 1, room: Some(7), ..Target::default() };
        assert!(q.attach(500, int::TERRORS_END));
        q.tick_ms = 1_000;
        q.on_monster_killed(diablo, Some(0), None, &mut seeds);
        let mut want = Vec::new();
        if !expansion {
            want.push((0, 0x28));
            want.push((0, 0x89));
        }
        want.extend([(0, 0x5D), (0, 0x5D)]);
        let out = q.drain();
        assert_eq!(opcodes(&out), want, "expansion {expansion}");
        let out = decode(&out);
        assert_eq!(out[out.len() - 2], state(0, int::TERRORS_END, 0, 0xD, 0));
        assert_eq!(out[out.len() - 1], state(0, int::TERRORS_END, 2, 0, 0));
        let record = &q.players[0].record;
        assert!(get(record, real::TERRORS_END, qs::COMPLETED) && get(record, real::TERRORS_END, qs::JUST_COMPLETED));
        assert_eq!(get(record, real::TERRORS_END, qs::STEP7), !expansion);
        let mut requests = vec![Request::Sound { client: 0, sound: 0x4B, only_self: true }];
        if !expansion {
            requests.insert(0, Request::SetClientStatus { client: 0, status: 4 });
        }
        assert_eq!(q.requests, requests);
        q.requests.clear();
        assert_eq!(q.timers.len(), 1);

        // The timer (timeout 1) runs every second quest tick.
        let mut step = |q: &mut Quests, now: u32| {
            q.tick_ms = now;
            q.process_timers(&mut seeds);
            q.process_timers(&mut seeds);
            (std::mem::take(&mut q.requests), q.drain())
        };
        assert_eq!(step(&mut q, 1_000 + 75_000), (Vec::new(), Vec::new()));
        assert_eq!(step(&mut q, 1_000 + 75_001), (vec![Request::SaveFile], Vec::new()));
        assert_eq!(step(&mut q, 1_000 + 80_000), (Vec::new(), Vec::new()));
        let (requests, out) = step(&mut q, 1_000 + 90_001);
        if expansion {
            assert_eq!((requests, out), (Vec::new(), Vec::new()));
        } else {
            assert_eq!(requests, vec![
                Request::CancelInteraction { client: 0 },
                Request::InitLevel { client: 0, level: 0x67 },
                Request::TerrorsEndNotice { client: 0, just_completed: true },
            ]);
            assert!(out.is_empty());
        }
        assert_eq!(q.timers.len(), 1);
        let (requests, out) = step(&mut q, 1_000 + 95_001);
        assert_eq!(requests, if expansion { Vec::new() } else { vec![Request::LeaveServer] });
        assert!(out.is_empty());
        assert!(q.timers.is_empty(), "QuitGameAfterDia returns done after the leave");
        let sp = &q.quest(int::TERRORS_END).sp;
        assert!(!sp.spawn_started && !sp.diablo_killed && !sp.need_leave);
    }
}

#[test]
fn the_session_join_adds_the_saved_record_and_returns_the_joiners_packets_only() {
    use super::session::{JoiningPlayer, player_join_game, player_record};
    let mut q = Quests::new(SEED_DRAW, false, 0);
    // A packet already queued for another client stays queued and out of the join's result.
    q.out.push((7, vec![0x00]));
    let mut seed = Seed::from_words(0x0BAD_F00D, 666);
    let mut record = [0u16; 48];
    set(&mut record, real::DEN, qs::STEP3);
    let first = player_join_game(&mut q, JoiningPlayer { client: 2, guid: 41, class: 1, party: 0xFFFF, record, spoken: 0, intro2: 0 }, 0, &mut seed);
    assert_eq!(first.player, 0);
    assert_eq!(opcodes(&first.packets), vec![(2, 0x5E), (2, 0x28), (2, 0x29)]);
    // 0x28 type 6 carries the saved record (the Den word with its step bit).
    let ServerMessage::QuestInfo(info) = ServerMessage::decode(&first.packets[1].1).unwrap() else { panic!() };
    assert_eq!(u16::from_le_bytes([info.data[2], info.data[3]]), record[1]);
    assert!(first.requests.is_empty());
    assert_eq!(q.out, vec![(7, vec![0x00])]);
    assert_eq!(player_record(&q, first.player), Some(&record));
    // A later join with the Den introduced and at state 4 adds 0x89 {0} after the three packets.
    let den = q.find(int::DEN).unwrap();
    q.list[den].state = 4;
    q.out.clear();
    let second = player_join_game(&mut q, JoiningPlayer { client: 3, guid: 42, class: 4, party: 0xFFFF, record: [0; 48], spoken: 0, intro2: 0 }, 0, &mut seed);
    assert_eq!(second.player, 1);
    assert_eq!(opcodes(&second.packets), vec![(3, 0x5E), (3, 0x28), (3, 0x29), (3, 0x89)]);
}

#[test]
fn completed_betrayal_uses_only_the_first_players_halls_of_pain_waypoint() {
    use super::session::{JoiningPlayer, player_join_game_with_waypoints};

    for has_waypoint in [false, true] {
        let mut q = Quests::new(SEED_DRAW, true, 0);
        let mut seed = Seed::from_words(1, 666);
        let mut record = [0; 48];
        set(&mut record, real::BETRAYAL, qs::COMPLETED);
        let player = |client| JoiningPlayer { client, guid: client as u32 + 1, class: 0, party: 0xFFFF, record, spoken: 0, intro2: 0 };
        player_join_game_with_waypoints(&mut q, player(0), Vec::new(), &mut seed, |level| {
            assert_eq!(level, super::a5q4::HALLS_OF_PAIN);
            has_waypoint
        });
        player_join_game_with_waypoints(&mut q, player(1), Vec::new(), &mut seed, |_| !has_waypoint);
        let data = &q.quest(int::BETRAYAL).sp.a5q4;
        assert_eq!(data.halls_of_pain_waypoint, !has_waypoint);
        assert!(!data.notified_completion, "the object timer is independent");
    }
}

#[test]
fn a_created_character_runs_the_creation_join_then_the_load_join() {
    // The same new character joins at experience frame 1 during creation and frame 0 during
    // loading.
    use super::session::{JoiningPlayer, created_player_join_game};
    let mut q = Quests::new(SEED_DRAW, false, 0);
    let mut seed = Seed::from_words(0x0BAD_F00D, 666);
    let first = created_player_join_game(&mut q, JoiningPlayer { client: 0, guid: 7, class: 1, party: 0xFFFF, record: [0; 48], spoken: 0, intro2: 0 }, &mut seed);
    assert_eq!(first.player, 0);
    assert_eq!(q.players.len(), 1, "one quest player for both joins");
    assert!(q.picked, "the creation's join picks the game's quests");
    assert_eq!(opcodes(&first.packets), vec![(0, 0x5E), (0, 0x28), (0, 0x29), (0, 0x5E), (0, 0x28), (0, 0x29)]);
    // Both joins for a new character in a running game use the later join handlers.
    let second = created_player_join_game(&mut q, JoiningPlayer { client: 1, guid: 8, class: 2, party: 0xFFFF, record: [0; 48], spoken: 0, intro2: 0 }, &mut seed);
    assert_eq!(second.player, 1);
    assert_eq!(opcodes(&second.packets), vec![(1, 0x5E), (1, 0x28), (1, 0x29), (1, 0x5E), (1, 0x28), (1, 0x29)]);
}

#[test]
fn the_session_join_carries_the_saved_intro_banks_into_the_player() {
    // Restore both introduction banks before joining so the town entry lists the saved NPCs from
    // the second bank.
    use super::session::{JoiningPlayer, player_join_game};
    use super::{hooks, spoken_bit};
    let mut q = Quests::new(SEED_DRAW, false, 0);
    let mut seed = Seed::from_words(0x0BAD_F00D, 666);
    let spoken = 1 << spoken_bit(AKARA);
    let intro2 = 1 << spoken_bit(WARRIV);
    let joined = player_join_game(&mut q, JoiningPlayer { client: 0, guid: 7, class: 1, party: 0xFFFF, record: [0; 48], spoken, intro2 }, 0, &mut seed);
    assert_eq!((q.players[joined.player].spoken, q.players[joined.player].intro2), (spoken, intro2));
    hooks::on_town_entered(&mut q, joined.player, 1);
    let out = q.drain();
    assert_eq!(out.len(), 1);
    let ServerMessage::ActNpcFlags(flags) = ServerMessage::decode(&out[0].1).unwrap() else { panic!() };
    assert_eq!(flags.flags[0], WARRIV as u16);
}
