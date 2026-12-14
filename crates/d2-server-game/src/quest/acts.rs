//! The Tainted Sun, including the Viper Amulet altar, and Terror's End.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{Args, Kind, QuestData, Quests, Record, Request, SeqFilter, Seeds, StatusFilter, TimerFn, act_of_level, ev, get, gossip, guid_add, guid_remove, int, qs, quest_state, real, set, unset, unset_steps};

fn handlers(events: &[u8]) -> u16 {
    events.iter().fold(0, |mask, event| mask | 1 << event)
}

fn target_class(args: &Args) -> i32 {
    args.target.map_or(-1, |target| target.class)
}

const LUT_GHOLEIN: i32 = 40;
const DRYHILLS: [i32; 2] = [0x2C, 0x2D];
const DROGNAN: i32 = 0xB1;

/// Set up the quest handlers and initial state.
pub fn init_tainted_sun(quest: &mut QuestData) {
    quest.kind = Kind::TaintedSun;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::LEVEL_CHANGE, ev::PLAYER_LEFT, ev::STARTED_GAME]);
    quest.gossip = gossip::A2Q3;
    quest.active = true;
    quest.state = 0;
    quest.real = real::TAINTED_SUN;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    // Sequence ID 11 selects the Arcane Sanctuary by internal number.
    quest.seq = SeqFilter::Generic(Some(11));
}

/// Check Drognan's opening dialogue and the town NPCs that can close the quest.
pub fn tainted_sun_active(quest: &QuestData, class: i32, record: &Record) -> bool {
    if get(record, quest.real, qs::COMPLETED) {
        return false;
    }
    if get(record, quest.real, qs::REWARD_AWAITS) && matches!(class, 0xB0 | 0xAF | 0xC6 | 199 | 0xB1 | 0xCA | 0xF4 | 0xD2 | 200 | 0xC9) {
        return true;
    }
    class == DROGNAN && quest.state == 1
}

fn sun_broadcast(q: &mut Quests, index: usize, prev: u8, execute: bool) {
    q.list[index].packet_flags = 0;
    q.set_prev_and_notify(index, prev, execute);
}

/// Start the eclipse in Act II.
fn begin_tainted_sun(q: &mut Quests, index: usize) -> bool {
    sun_broadcast(q, index, 1, true);
    if q.list[index].state == 0 {
        q.list[index].state = 1;
    }
    if !q.acts_loaded[1] {
        q.list[index].sp.begin_pending = true;
        return false;
    }
    q.request(Request::TaintedSunBegin);
    // Notify every client in Act II of the darkness.
    for player in q.player_order() {
        if q.players[player].client_act != 1 {
            continue;
        }
        let timer = ServerMessage::ActTimer(s2c::ActTimer { index: 5, ticks: 0, eclipse: 1 }).encode();
        q.send(player, timer);
        q.send(player, quest_state(int::TAINTED_SUN, 0x10, 0, 0));
    }
    true
}

/// Copy the current step to the player's quest record.
fn sun_update_record(q: &mut Quests, player: usize) {
    let index = q.find(int::TAINTED_SUN).expect("allocated quest");
    let state = q.list[index].state;
    let record = &mut q.players[player].record;
    if get(record, real::TAINTED_SUN, qs::COMPLETED) || get(record, real::TAINTED_SUN, qs::REWARD_AWAITS) {
        return;
    }
    if state >= 1 {
        set(record, real::TAINTED_SUN, qs::STEP2);
    }
    if state == 2 {
        set(record, real::TAINTED_SUN, qs::STEP3);
        return;
    }
    if state == 3 {
        set(record, real::TAINTED_SUN, qs::STEP4);
    }
}

fn sun_update_all(q: &mut Quests) {
    for player in q.player_order() {
        sun_update_record(q, player);
    }
}

/// Check whether darkness can begin.
pub fn check_darkness(q: &mut Quests, index: usize) -> bool {
    q.list[index].sp.darkness_armed = false;
    if q.list[index].sp.sun_darkened {
        return true;
    }
    if !begin_tainted_sun(q, index) {
        q.list[index].sp.begin_pending = true;
        return true;
    }
    q.list[index].sp.sun_darkened = true;
    sun_update_all(q);
    true
}

/// Choose the delay from the quest seed using the range 15..17.
fn start_darkness_timer(q: &mut Quests, index: usize) {
    if q.list[index].state != 0 || q.list[index].sp.darkness_armed {
        return;
    }
    let timeout = q.seed.roll_range(0xF, 0x11);
    q.add_timer(int::TAINTED_SUN, TimerFn::CheckDarkness, timeout);
    q.list[index].sp.darkness_armed = true;
}

/// Apply the interaction that advances The Tainted Sun.
fn sun_on_player_interact(q: &mut Quests, index: usize, player: usize) {
    if !begin_tainted_sun(q, index) {
        q.list[index].sp.begin_pending = true;
        q.send(player, quest_state(int::TAINTED_SUN, 1, 0, 0));
        return;
    }
    q.list[index].sp.sun_darkened = true;
}

/// The Tainted Sun callbacks.
pub fn tainted_sun(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => sun_npc_activate(q, index, args),
        ev::NPC_MESSAGE => sun_message(q, index, args, seeds),
        ev::LEVEL_CHANGE => {
            // Update quest progress when the player changes areas.
            if DRYHILLS.contains(&args.new) && q.list[index].state == 0 && q.list[index].not_intro {
                start_darkness_timer(q, index);
            }
            if args.new == LUT_GHOLEIN && q.list[index].sp.begin_pending && begin_tainted_sun(q, index) {
                sun_update_all(q);
                q.list[index].sp.begin_pending = false;
            }
            if args.old != LUT_GHOLEIN {
                return;
            }
            q.remove_player_from_quest(index, args);
            if q.list[index].state == 2 {
                q.list[index].state = 3;
            }
        }
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let Some(player) = args.player else { return };
            q.set_reward_and_finish_flags(index, player);
            let guid = q.players[player].guid;
            guid_remove(&mut q.list[index].sp.guids, guid);
        }
        ev::STARTED_GAME => {
            // Restore quest progress from the starting player's record.
            let Some(player) = args.player else { return };
            let record = &q.players[player].record;
            if get(record, real::TAINTED_SUN, qs::COMPLETED) || get(record, real::TAINTED_SUN, qs::REWARD_AWAITS) {
                q.set_game_flag(real::TAINTED_SUN, qs::JUST_COMPLETED);
                return;
            }
            if !get(record, real::TAINTED_SUN, qs::STEP2) {
                return;
            }
            let (step4, step3) = (get(record, real::TAINTED_SUN, qs::STEP4), get(record, real::TAINTED_SUN, qs::STEP3));
            sun_on_player_interact(q, index, player);
            let (prev, state) = if step4 {
                (2, 3)
            } else if step3 {
                (2, 2)
            } else {
                (1, 1)
            };
            q.list[index].prev = prev;
            q.list[index].state = state;
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn sun_npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = target_class(args);
    let record = &q.players[player].record;
    if get(record, real::TAINTED_SUN, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 3);
        return;
    }
    if get(record, real::TAINTED_SUN, qs::CANNOT_COMPLETE) {
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    let quest = &q.list[index];
    if quest.state == 0 || !quest.not_intro || get(record, quest.real, qs::COMPLETED) || quest.state >= 4 {
        return;
    }
    const TABLE: [i32; 6] = [-1, 0, 1, 2, 3, 0];
    let table = TABLE[quest.state as usize];
    if !(0..6).contains(&table) {
        return;
    }
    q.add_gossip(index, class, table as usize);
}

/// Read the NPC class from the first argument slot.
fn sun_message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let message = args.new;
    if message == 0x15C {
        if !q.list[index].not_intro || args.old != DROGNAN {
            return;
        }
        if q.list[index].prev == 1 {
            sun_broadcast(q, index, 2, false);
        }
        if q.list[index].state == 1 {
            q.list[index].state = 2;
            sun_update_all(q);
        }
        return;
    }
    if !(0x16A..=0x174).contains(&message) {
        return;
    }
    let real = q.list[index].real;
    if q.list[index].state != 5 && q.list[index].not_intro && get(&q.players[player].record, real, qs::JUST_COMPLETED) {
        sun_broadcast(q, index, 0xD, false);
        q.list[index].state = 5;
        q.sequence_filter(index);
    }
    q.send_npc_gossip(player, args.target, seeds);
    if get(&q.players[player].record, real, qs::REWARD_AWAITS) {
        let record = &mut q.players[player].record;
        set(record, real::TAINTED_SUN, qs::COMPLETED);
        unset(record, real::TAINTED_SUN, qs::REWARD_AWAITS);
        let guid = q.players[player].guid;
        guid_add(&mut q.list[index].guids, guid);
        if !q.list[index].not_intro {
            q.set_game_flag(real::TAINTED_SUN, qs::JUST_COMPLETED);
        }
    }
}

const TYRAEL: i32 = 0x16F;
const HADRIEL: i32 = 0xF6;
const DIABLO: i32 = 0xF3;
const CHAOS_SANCTUARY: i32 = 0x6C;
const RIVER_OF_FLAME: i32 = 0x6B;
const PANDEMONIUM_FORTRESS: i32 = 0x67;

/// Set up the quest handlers and initial state.
pub fn init_terrors_end(quest: &mut QuestData) {
    quest.kind = Kind::TerrorsEnd;
    quest.handlers = handlers(&[
        ev::MONSTER_KILLED,
        ev::LEVEL_CHANGE,
        ev::NPC_ACTIVATE,
        ev::NPC_DEACTIVATE,
        ev::NPC_MESSAGE,
        ev::STARTED_GAME,
        ev::JOINED_GAME,
    ]);
    quest.gossip = gossip::A4Q2;
    quest.active = true;
    quest.state = 0;
    quest.real = real::TERRORS_END;
    quest.init_no = 4;
    quest.status = StatusFilter::None;
    quest.seq = SeqFilter::TerrorsEnd;
}

/// Check Tyrael and Hadriel for prompts based on progress and expansion mode.
pub fn terrors_end_active(expansion: bool, quest: &QuestData, class: i32, record: &Record) -> bool {
    let r = real::TERRORS_END;
    let completed = get(record, r, qs::COMPLETED);
    match class {
        TYRAEL => {
            (!completed && !get(record, r, qs::FINISHED_PREVIOUS) && quest.state == 1)
                || (!expansion && completed && get(record, r, qs::STEP7))
                || (expansion && completed && !get(record, r, qs::STEP9))
        }
        HADRIEL => (!expansion && completed && get(record, r, qs::STEP6)) || (expansion && completed && !get(record, r, qs::STEP8)),
        _ => false,
    }
}

/// Synchronize the player's Terror's End progress.
fn te_update_state(q: &mut Quests, player: usize) {
    let index = q.find(int::TERRORS_END).expect("allocated quest");
    let (state, prev) = (q.list[index].state, q.list[index].prev);
    let record = &mut q.players[player].record;
    if get(record, real::TERRORS_END, qs::COMPLETED) {
        return;
    }
    match (state, prev) {
        (2, _) => set(record, real::TERRORS_END, qs::STEP2),
        (3, 1) => set(record, real::TERRORS_END, qs::STEP3),
        (3, _) => set(record, real::TERRORS_END, qs::STEP4),
        _ => {}
    }
}

fn te_update_all(q: &mut Quests) {
    for player in q.player_order() {
        te_update_state(q, player);
    }
}

fn te_broadcast(q: &mut Quests, index: usize, prev: u8, execute: bool) {
    q.set_prev_and_notify(index, prev, execute);
}

/// Record completion of Terror's End.
fn te_set_completed(q: &mut Quests, player: usize) {
    let expansion = q.expansion;
    let record = &mut q.players[player].record;
    set(record, real::TERRORS_END, qs::JUST_COMPLETED);
    set(record, real::TERRORS_END, qs::COMPLETED);
    unset_steps(record, real::TERRORS_END);
    if !expansion {
        set(record, real::TERRORS_END, qs::STEP6);
        set(record, real::TERRORS_END, qs::STEP7);
        let client = q.players[player].client;
        q.request(Request::SetClientStatus { client, status: 4 });
    }
    let index = q.find(int::TERRORS_END).expect("allocated quest");
    q.list[index].sp.completion_count += 1;
}

/// Apply quest state as a player enters the game.
fn te_player_enter_game(q: &mut Quests, player: usize) {
    let client = q.players[player].client;
    let just_completed = get(&q.players[player].record, real::TERRORS_END, qs::JUST_COMPLETED);
    // Direct quest packets drain before world requests. Keep the notice in the same queue
    // as cancellation and travel, including when the destination act is still loading.
    q.request(Request::CancelInteraction { client });
    q.players[player].cutscene_pending = true;
    if just_completed {
        q.request(Request::InitLevel { client, level: PANDEMONIUM_FORTRESS });
    }
    q.request(Request::TerrorsEndNotice { client, just_completed });
}

/// Use [`Quests::tick_ms`] for the delay before leaving the game after Diablo.
pub fn quit_after_diablo(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) -> bool {
    let now = q.tick_ms;
    let expansion = q.expansion;
    let sp = &mut q.list[index].sp;
    if sp.waiting_spawn {
        return super::a4q2::wait_for_diablo(q, index, seeds);
    }
    if !sp.diablo_killed {
        return true;
    }
    if sp.need_leave && sp.kill_tick.wrapping_add(95_000) < now {
        sp.spawn_started = false;
        sp.diablo_killed = false;
        sp.need_leave = false;
        if expansion {
            return true;
        }
        q.request(Request::LeaveServer);
        return true;
    }
    if sp.kill_tick.wrapping_add(90_000) < now {
        if sp.death_notified {
            sp.death_notified = false;
            if !expansion {
                for player in q.player_order() {
                    te_player_enter_game(q, player);
                }
            }
        }
    } else if sp.kill_tick.wrapping_add(75_000) < now && !sp.save_sent {
        sp.save_sent = true;
        q.request(Request::SaveFile);
    }
    false
}

/// The Terror's End callbacks.
pub fn terrors_end(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::MONSTER_KILLED => te_kill(q, index, args),
        ev::LEVEL_CHANGE => te_level_change(q, index, args),
        ev::NPC_ACTIVATE => te_npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            if target_class(args) != TYRAEL {
                return;
            }
            if q.list[index].sp.tyrael_talked {
                q.list[index].packet_flags = 0;
                te_broadcast(q, index, 1, true);
                q.list[index].sp.tyrael_talked = false;
            }
            let sp = &q.list[index].sp;
            if q.expansion && sp.portal_check && !sp.portal_spawned {
                super::a4q2::spawn_diablo_portal(q, index, args.target, seeds);
            }
        }
        ev::NPC_MESSAGE => te_message(q, index, args, seeds),
        ev::JOINED_GAME => te_step9_cleanup(q, args),
        ev::STARTED_GAME => {
            te_step9_cleanup(q, args);
            let Some(player) = args.player else { return };
            let record = &q.players[player].record;
            if get(record, real::TERRORS_END, qs::COMPLETED) || get(record, real::TERRORS_END, qs::FINISHED_PREVIOUS) {
                return;
            }
            let (state, prev) = if get(record, real::TERRORS_END, qs::STEP4) {
                (3, 2)
            } else if get(record, real::TERRORS_END, qs::STEP3) {
                (3, 1)
            } else if get(record, real::TERRORS_END, qs::STEP2) {
                (2, 1)
            } else {
                return;
            };
            q.list[index].state = state;
            q.list[index].prev = prev;
        }
        _ => {}
    }
}

/// Apply the entry checks shared by starting and joining players.
fn te_step9_cleanup(q: &mut Quests, args: &Args) {
    let Some(player) = args.player else { return };
    if !q.expansion {
        return;
    }
    let record = &mut q.players[player].record;
    if get(record, real::TERRORS_END, qs::STEP9) && !get(record, real::ABLE_ACT5, qs::COMPLETED) {
        unset(record, real::TERRORS_END, qs::STEP9);
    }
}

/// Advance the quest for the selected dialogue message.
fn te_message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    match (args.old, args.new) {
        (TYRAEL, 0x2A9) => {
            q.list[index].sp.tyrael_talked = true;
            q.list[index].state = 2;
            te_update_all(q);
            q.send_npc_gossip(player, args.target, seeds);
        }
        (TYRAEL, 0x2AC) => unset(&mut q.players[player].record, real::TERRORS_END, qs::STEP7),
        (TYRAEL, 20_000) if q.expansion => {
            set(&mut q.players[player].record, real::TERRORS_END, qs::STEP9);
            if !q.list[index].sp.portal_spawned {
                super::a4q2::spawn_diablo_portal(q, index, args.target, seeds);
            }
        }
        (HADRIEL, 0x2AD) => unset(&mut q.players[player].record, real::TERRORS_END, qs::STEP6),
        (HADRIEL, 0x4E21) => set(&mut q.players[player].record, real::TERRORS_END, qs::STEP8),
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn te_npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = target_class(args);
    let record = &q.players[player].record;
    let r = real::TERRORS_END;
    let (completed, just) = (get(record, r, qs::COMPLETED), get(record, r, qs::JUST_COMPLETED));
    let (s7, s6, s9, s8) = (get(record, r, qs::STEP7), get(record, r, qs::STEP6), get(record, r, qs::STEP9), get(record, r, qs::STEP8));
    let expansion = q.expansion;
    if !expansion {
        if s7 && class == TYRAEL || s6 && class == HADRIEL {
            q.add_gossip(index, class, 2);
            return;
        }
        if s7 {
            if class == HADRIEL {
                q.add_gossip(index, class, 3);
            }
            return;
        }
        if s6 {
            if class == TYRAEL {
                q.add_gossip(index, class, 3);
            }
            return;
        }
    }
    if completed {
        if !expansion {
            return;
        }
        if !s9 {
            if class == TYRAEL {
                q.add_gossip(index, class, 4);
            } else if class == HADRIEL {
                q.add_gossip(index, class, 5);
            }
        }
        if !s8 {
            if class == HADRIEL {
                q.add_gossip(index, class, 4);
                return;
            }
            if class == TYRAEL {
                q.add_gossip(index, class, 5);
            }
        }
        return;
    }
    let quest = &q.list[index];
    let state = quest.state;
    if state >= 4 && !just || !quest.not_intro || state == 0 {
        return;
    }
    const TABLE: [i32; 5] = [-1, 0, 1, -1, -1];
    let Some(&table) = TABLE.get(state as usize) else {
        q.note("A4Q2 activation table read past its five entries");
        return;
    };
    if !(0..7).contains(&table) {
        return;
    }
    q.add_gossip(index, class, table as usize);
}

/// Update quest progress when the player changes areas.
fn te_level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.old == PANDEMONIUM_FORTRESS && q.list[index].state == 2 {
        let Some(player) = args.player else { return };
        if get(&q.players[player].record, q.list[index].real, qs::COMPLETED) {
            return;
        }
        if q.list[index].state < 3 {
            q.list[index].state = 3;
        }
        if q.list[index].prev < 1 {
            q.list[index].packet_flags = 0;
            te_broadcast(q, index, 1, false);
        }
        te_update_all(q);
    }
    if !(args.new == CHAOS_SANCTUARY && q.list[index].not_intro) {
        return;
    }
    if q.list[index].state < 3 {
        q.list[index].state = 3;
    }
    if q.list[index].prev < 1 {
        q.list[index].packet_flags = 0;
        te_broadcast(q, index, 1, true);
    }
    te_update_all(q);
}

/// Handle kills that affect Terror's End.
fn te_kill(q: &mut Quests, index: usize, args: &Args) {
    if target_class(args) != DIABLO {
        let sp = &mut q.list[index].sp;
        sp.seal_kills += 1;
        if sp.seal_kills == 3 {
            if !sp.seals.iter().all(|&seal| seal) {
                return;
            }
            super::a4q2::activate_all_seals_kill_chaos(q, index);
            super::a4q2::start_diablo_spawn(q, index);
        }
        return;
    }
    if !q.expansion {
        q.notify_players_about_event(0xD);
    }
    q.list[index].sp.killed_broadcast = true;
    let Some(room) = args.target.and_then(|target| target.room) else { return };
    q.list[index].sp.diablo_room = Some(room);
    if let Some(player) = args.player {
        let now = q.tick_ms;
        let sp = &mut q.list[index].sp;
        if !sp.spawn_started {
            sp.waiting_spawn = false;
            sp.diablo_killed = true;
            sp.need_leave = true;
            sp.death_notified = true;
            sp.save_sent = false;
            sp.spawn_started = true;
            sp.kill_tick = now;
            q.add_timer(int::TERRORS_END, TimerFn::QuitAfterDiablo, 1);
        }
        if !q.list[index].not_intro {
            return;
        }
        let _killer_not_completed = !get(&q.players[player].record, real::TERRORS_END, qs::COMPLETED);
    }
    if !q.list[index].not_intro {
        return;
    }
    q.list[index].sp.completion_count = 0;
    te_broadcast(q, index, 0xD, true);
    let order = q.player_order();
    for &player in &order {
        // Check which players are close enough to Diablo.
        let record = &q.players[player].record;
        if get(record, real::TERRORS_END, qs::COMPLETED) || get(record, real::TERRORS_END, qs::REWARD_AWAITS) {
            continue;
        }
        let Some(at) = q.players[player].room else { continue };
        let near = at == room || q.adjacent_rooms.get(&at).is_some_and(|rooms| rooms.contains(&room));
        if near {
            te_set_completed(q, player);
        }
    }
    for &player in &order {
        // Share completion with eligible party members.
        let party = q.players[player].party;
        if !get(&q.players[player].record, real::TERRORS_END, qs::JUST_COMPLETED) || party == 0xFFFF {
            continue;
        }
        for member in q.party_members(party) {
            if get(&q.players[member].record, real::TERRORS_END, qs::COMPLETED) || q.players[member].room.is_none() {
                continue;
            }
            if q.players[member].level.map(act_of_level) != Some(3) {
                continue;
            }
            te_set_completed(q, member);
        }
    }
    for &player in &order {
        // Mark players who can no longer finish in this game.
        if !get(&q.players[player].record, real::TERRORS_END, qs::COMPLETED) {
            set(&mut q.players[player].record, real::TERRORS_END, qs::CANNOT_COMPLETE);
            q.send_quest_state_packet(player, int::TERRORS_END, 0);
        }
    }
    for &player in &order {
        // Send completion status to eligible players.
        if get(&q.players[player].record, real::TERRORS_END, qs::JUST_COMPLETED) {
            q.send(player, quest_state(int::TERRORS_END, 2, 0, 0));
            q.sound(player, 0x4B);
        }
    }
    // No further action is taken for the completion count.
}

/// The River of Flame level (the Chaos Sanctuary entrance), for tests.
pub const LEVEL_RIVER_OF_FLAME: i32 = RIVER_OF_FLAME;
pub const LEVEL_CHAOS_SANCTUARY: i32 = CHAOS_SANCTUARY;
pub const LEVEL_LUT_GHOLEIN: i32 = LUT_GHOLEIN;

/// Altar state for The Tainted Sun.
#[derive(Clone, Debug, Default)]
pub struct Sun {
    /// The altar has already dropped the Viper Amulet.
    pub started_failed: bool,
    /// The altar has been initialized.
    pub viper_initialized: bool,
    /// Mode to apply when the altar loads.
    pub viper_mode: u8,
    /// Altar object ID.
    pub viper_guid: Option<u32>,
    /// Room and level containing the altar.
    pub altar_room: Option<u32>,
    pub altar_level: Option<i32>,
    /// Number of Viper Amulet drops.
    pub viper_drops: i32,
    /// Cleared by the completion timer.
    pub field_06: bool,
}

/// `'vip '`, `'hst '`.
const VIPER: u32 = super::code(b"vip ");
const HORADRIC_STAFF: u32 = super::code(b"hst ");

/// Restore sunlight when the altar is used.
fn end_tainted_sun(q: &mut Quests, index: usize) {
    if !q.acts_loaded[1] {
        return;
    }
    q.list[index].sp.sun_darkened = false;
    q.request(Request::TaintedSunEnd);
    // Notify every client in Act II that sunlight has returned.
    for player in q.player_order() {
        if q.players[player].client_act != 1 {
            continue;
        }
        let packet = ServerMessage::ActTimer(s2c::ActTimer { index: 2, ticks: 0, eclipse: 0 }).encode();
        q.send(player, packet);
    }
}

/// Initialize the Viper Amulet altar.
pub fn init_tainted_sun_altar(q: &mut Quests, altar: super::Target) {
    let Some(index) = q.find(int::TAINTED_SUN) else {
        // Without the quest, ensure the altar is in mode 2.
        if altar.mode != 2 {
            q.request(Request::SetMode { unit: altar.unit(), mode: 2 });
        }
        return;
    };
    q.list[index].sp.sun.viper_initialized = true;
    q.list[index].sp.sun.viper_guid = Some(altar.guid);
    on_tainted_sun_altar_initialized(q, index);
    let mode = q.list[index].sp.sun.viper_mode;
    q.request(Request::SetMode { unit: altar.unit(), mode });
}

/// Advance the quest and notify players independently of the altar's room update.
pub(crate) fn on_tainted_sun_altar_initialized(q: &mut Quests, index: usize) {
    if q.list[index].not_intro {
        if q.list[index].state <= 1 {
            if begin_tainted_sun(q, index) {
                q.list[index].sp.sun_darkened = true;
            } else {
                q.list[index].sp.begin_pending = true;
            }
            q.list[index].state = 3;
            q.list[index].packet_flags = 0;
        }
        if q.list[index].prev == 0 {
            sun_broadcast(q, index, 2, true);
        }
    }
}

/// Check whether The Tainted Sun is complete.
pub fn tainted_sun_complete(q: &Quests) -> bool {
    match q.find(int::TAINTED_SUN) {
        Some(index) if q.list[index].not_intro => q.list[index].state >= 4,
        _ => true,
    }
}

/// Apply pending darkness when Act II loads.
pub fn init_tainted_sun_for_act(q: &mut Quests, act: u8) {
    if act != 1 {
        return;
    }
    let Some(index) = q.find(int::TAINTED_SUN) else { return };
    if !q.list[index].sp.begin_pending {
        return;
    }
    q.request(Request::TaintedSunBegin);
    q.list[index].sp.begin_pending = false;
    q.list[index].sp.sun_darkened = true;
}

/// Read the eclipse flag.
pub fn tainted_sun_flag(q: &Quests) -> bool {
    q.find(int::TAINTED_SUN).is_some_and(|index| q.list[index].sp.sun.started_failed)
}

/// Complete The Tainted Sun on timer tag 0.
pub fn tainted_sun_timer(q: &mut Quests, index: usize, _tag: u8) -> bool {
    if q.list[index].state == 4 {
        sun_broadcast(q, index, 3, true);
    }
    q.list[index].sp.sun.field_06 = false;
    true
}

/// Mark players who can no longer finish in this game.
fn sun_set_cannot_complete(q: &mut Quests, player: usize) {
    if q.qget(player, real::TAINTED_SUN, qs::COMPLETED) || q.qget(player, real::TAINTED_SUN, qs::REWARD_AWAITS) {
        return;
    }
    q.qset(player, real::TAINTED_SUN, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::TAINTED_SUN, 0);
}

/// Share credit only with Act II party members.
fn sun_reward_member(q: &mut Quests, member: usize) {
    if q.qget(member, real::TAINTED_SUN, qs::COMPLETED) || q.qget(member, real::TAINTED_SUN, qs::REWARD_AWAITS) {
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(1) {
        return;
    }
    q.qset(member, real::TAINTED_SUN, qs::JUST_COMPLETED);
    q.qset(member, real::TAINTED_SUN, qs::REWARD_AWAITS);
}

/// Drop one identified unique amulet per eligible player and add the drops to the staff quest's
/// amulet count before rolling chest loot and gold.
fn altar_drops(q: &mut Quests, index: usize, op: &super::ObjectOperate, seeds: &mut dyn Seeds) {
    let mut made = 0;
    for _ in 0..q.list[index].sp.sun.viper_drops.max(0) {
        if q.reward_drop(op.object.unit(), VIPER, super::a2q2::QUALITY_UNIQUE, seeds) {
            made += 1;
        }
    }
    if let Some(staff) = q.find(int::STAFF) {
        q.list[staff].sp.a2q2.vip_count += made;
    }
    super::a2q2::chest_drops_and_gold(q, op, seeds);
}

/// Activate the altar and distribute rewards.
pub fn activate_tainted_sun_altar(q: &mut Quests, op: &super::ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    let Some(index) = q.find(int::TAINTED_SUN) else { return false };
    let player = op.player;
    let sun_done = q.qget(player, real::TAINTED_SUN, qs::REWARD_AWAITS) || q.qget(player, real::TAINTED_SUN, qs::COMPLETED);
    if sun_done && (q.qget(player, real::STAFF, qs::COMPLETED) || q.has_item(player, VIPER) || q.has_item(player, HORADRIC_STAFF)) {
        q.sound(player, 0x13);
        return false;
    }
    if op.object.mode != 0 {
        return false;
    }
    let altar = op.object;
    q.request(Request::SetMode { unit: altar.unit(), mode: 1 });
    q.list[index].sp.sun.viper_mode = 2;
    q.list[index].sp.sun.started_failed = true;
    if !q.list[index].not_intro {
        count_viper_needs(q, index);
        altar_drops(q, index, op, seeds);
        return false;
    }
    q.list[index].sp.sun.altar_room = altar.room;
    q.list[index].sp.sun.altar_level = q.room_level(altar.room);
    q.list[index].sp.sun.viper_initialized = true;
    q.list[index].sp.sun.viper_guid = Some(altar.guid);
    end_tainted_sun(q, index);
    q.list[index].state = 4;
    q.notify_players_about_event(6);
    count_viper_needs(q, index);
    if !q.qget(player, real::TAINTED_SUN, qs::COMPLETED) {
        q.qset(player, real::TAINTED_SUN, qs::REWARD_AWAITS);
        q.qset(player, real::TAINTED_SUN, qs::JUST_COMPLETED);
        q.qunset(player, real::TAINTED_SUN, qs::CANNOT_COMPLETE);
    }
    // Credit players on the altar level.
    let altar_level = q.list[index].sp.sun.altar_level;
    for other in q.player_order() {
        if q.players[other].room.is_none() || altar_level.is_none() || q.players[other].level != altar_level {
            continue;
        }
        if q.qget(other, real::TAINTED_SUN, qs::COMPLETED) || q.qget(other, real::TAINTED_SUN, qs::FINISHED_PREVIOUS) {
            continue;
        }
        q.qset(other, real::TAINTED_SUN, qs::JUST_COMPLETED);
        q.qset(other, real::TAINTED_SUN, qs::REWARD_AWAITS);
    }
    // Share quest credit with eligible party members.
    for other in q.player_order() {
        let party = q.players[other].party;
        if !q.qget(other, real::TAINTED_SUN, qs::JUST_COMPLETED) || party == u16::MAX {
            continue;
        }
        for member in q.party_members(party) {
            sun_reward_member(q, member);
        }
    }
    // Play the completion sound for eligible players.
    for other in q.player_order() {
        if q.qget(other, real::TAINTED_SUN, qs::JUST_COMPLETED) {
            q.sound(other, 0x34);
        }
    }
    q.set_game_flag(real::TAINTED_SUN, qs::JUST_COMPLETED);
    altar_drops(q, index, op, seeds);
    for other in q.player_order() {
        sun_set_cannot_complete(q, other);
    }
    q.add_timer(int::TAINTED_SUN, TimerFn::Quest(0), 10);
    false
}

/// Count players who still need the Viper Amulet.
fn count_viper_needs(q: &mut Quests, index: usize) {
    q.list[index].sp.sun.viper_drops = 0;
    for player in q.player_order() {
        if !q.has_item(player, VIPER) && !q.has_item(player, HORADRIC_STAFF) && !q.qget(player, real::STAFF, qs::COMPLETED) {
            q.list[index].sp.sun.viper_drops += 1;
        }
    }
}
