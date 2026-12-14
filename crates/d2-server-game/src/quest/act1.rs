//! Warriv, the Den of Evil, both Flavie gossip entries, town introductions and the Sisters' Burial
//! Grounds sequence filter.

use super::{Args, Kind, QuestData, Quests, Record, SeqFilter, Seeds, StatusFilter, Target, TimerFn, ev, get, gossip, guid_add, guid_remove, int, qs, real, set, spoken_bit, unset, unset_steps};

const WARRIV: i32 = 0x9B;
const AKARA: i32 = 0x94;
const FLAVIE: i32 = 0x10A;
const DEN_LEVEL: i32 = 8;
const BLOOD_MOOR: i32 = 2;
const ROGUE_ENCAMPMENT: i32 = 1;

fn handlers(events: &[u8]) -> u16 {
    events.iter().fold(0, |mask, event| mask | 1 << event)
}

fn target_class(args: &Args) -> i32 {
    args.target.map_or(-1, |target: Target| target.class)
}

/// Set up the quest handlers and initial state.
pub fn init_warriv(quest: &mut QuestData) {
    quest.kind = Kind::Warriv;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE]);
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::SPOKE_TO_WARRIV;
    quest.gossip = gossip::A1Q0;
    quest.active = true;
    quest.status = StatusFilter::False;
}

/// Prompt at Warriv until the introduction is complete.
pub fn warriv_active(class: i32, record: &Record) -> bool {
    class == WARRIV && !get(record, real::SPOKE_TO_WARRIV, qs::COMPLETED)
}

/// Select Warriv's greeting and record the introduction.
pub fn warriv(q: &mut Quests, index: usize, event: u8, args: &Args) {
    let Some(player) = args.player else { return };
    match event {
        ev::NPC_ACTIVATE => {
            if target_class(args) != WARRIV || get(&q.players[player].record, real::SPOKE_TO_WARRIV, qs::COMPLETED) {
                return;
            }
            let table = if q.players[player].class == 3 { 1 } else { 0 };
            q.add_gossip(index, WARRIV, table);
        }
        ev::NPC_MESSAGE => {
            if args.old == WARRIV && (args.new == 0 || args.new == 1) {
                set(&mut q.players[player].record, real::SPOKE_TO_WARRIV, qs::COMPLETED);
            }
        }
        _ => {}
    }
}

/// Initialize the Act I introduction quest (37).
pub fn init_simple37(quest: &mut QuestData) {
    quest.kind = Kind::Simple37;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE]);
    quest.gossip = gossip::QUEST37;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::ACT_INTRODUCED;
    quest.status = StatusFilter::False;
}

fn spoken(bits: u64, npc: i32) -> bool {
    bits >> spoken_bit(npc) & 1 != 0
}

/// Prompt for Akara's first greeting while the Den is unfinished.
pub fn simple37_active(class: i32, record: &Record, spoken_bits: u64) -> bool {
    !get(record, real::DEN, qs::COMPLETED) && class == AKARA && !spoken(spoken_bits, AKARA)
}

/// Handle first greetings and mark NPCs as spoken to.
pub fn simple37(q: &mut Quests, index: usize, event: u8, args: &Args) {
    let Some(player) = args.player else { return };
    match event {
        ev::NPC_ACTIVATE => {
            let npc = target_class(args);
            let class = match npc {
                0x96 => 0,
                0x93 => 2,
                0x9A => 4,
                AKARA => 1,
                _ => return,
            };
            if spoken(q.players[player].spoken, npc) {
                return;
            }
            let table = if i32::from(q.players[player].class) == class { 1 } else { 0 };
            q.add_gossip(index, npc, table);
        }
        ev::NPC_MESSAGE => {
            let message = args.new;
            let matched = match args.old {
                AKARA => message == 0xB || message == 0xC,
                0x93 => message == 0x2D || message == 0x2E,
                0x9A => message == 0x24 || message == 0x25,
                0x96 => message == 0x18 || message == 0x19,
                _ => false,
            };
            if matched {
                // Remember the NPC for this difficulty.
                q.players[player].spoken |= 1 << spoken_bit(args.old);
            }
        }
        _ => {}
    }
}

/// Register Flavie's gossip for internal quests 30 and 25.
pub fn init_flavie(quest: &mut QuestData) {
    quest.kind = Kind::Flavie;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::MONSTER_KILLED]);
    quest.gossip = gossip::A1Q7;
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.real = real::UNKNOWN_DUPLICATE2;
    quest.status = StatusFilter::False;
}

fn den_open(record: &Record) -> bool {
    !get(record, real::DEN, qs::COMPLETED) && !get(record, real::DEN, qs::JUST_COMPLETED) && !get(record, real::DEN, qs::REWARD_AWAITS)
}

/// Prompt at Flavie while the Den is open and the game has yet to record completion.
pub fn flavie_active(q: &Quests, class: i32, record: &Record) -> bool {
    class == FLAVIE && q.quest(int::DEN).not_intro && !q.game_flag(real::DEN, qs::JUST_COMPLETED) && den_open(record)
}

/// Select Flavie's dialogue. Monster kills have no effect.
pub fn flavie(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    if event != ev::NPC_ACTIVATE || target_class(args) != FLAVIE {
        return;
    }
    let Some(player) = args.player else { return };
    let client = q.players[player].client;
    let open = !q.game_flag(real::DEN, qs::JUST_COMPLETED) && q.quest(int::DEN).not_intro && den_open(&q.players[player].record);
    let Some(seed) = seeds.player_seed(client) else {
        q.note("A1Q7 gossip without the player's unit seed");
        return;
    };
    // Choose from lines 0 and 1 while the Den is open, otherwise from lines 2 through 4.
    let table = if open { seed.draw_below(2) } else { seed.draw_below(3) + 2 };
    q.add_gossip(index, FLAVIE, table as usize);
}

/// Initialize only the filters needed by the join sequence and linked quests.
pub fn init_sequence_only(quest: &mut QuestData) {
    quest.seq = match quest.internal {
        int::BURIAL => SeqFilter::Burial,
        int::RADAMENT | int::GOLDEN_BIRD | int::FALLEN_ANGEL | int::SIEGE => SeqFilter::Generic(None),
        _ => SeqFilter::None,
    };
}

/// Set up the quest handlers and initial state.
pub fn init_den(quest: &mut QuestData) {
    quest.kind = Kind::Den;
    quest.handlers = handlers(&[
        ev::PLAYER_LEFT,
        ev::LEVEL_CHANGE,
        ev::MONSTER_KILLED,
        ev::NPC_ACTIVATE,
        ev::NPC_DEACTIVATE,
        ev::NPC_MESSAGE,
        ev::STARTED_GAME,
    ]);
    quest.gossip = gossip::A1Q1;
    quest.active = true;
    quest.state = 1;
    quest.real = real::DEN;
    quest.sub = real::RESPEC;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.seq = SeqFilter::Generic(Some(int::BURIAL));
}

/// Prompt at Akara for the Den offer or an outstanding reward.
pub fn den_active(quest: &QuestData, class: i32, record: &Record) -> bool {
    if class != AKARA || get(record, quest.real, qs::COMPLETED) {
        return false;
    }
    let awaits = get(record, quest.real, qs::REWARD_AWAITS);
    (quest.not_intro && quest.state == 1 && !awaits) || awaits
}

/// Copy the current step to the player's quest record.
fn den_sync_step(q: &mut Quests, player: usize) {
    let index = q.find(int::DEN).expect("allocated quest");
    let (state, prev) = (q.list[index].state, q.list[index].prev);
    let record = &mut q.players[player].record;
    if get(record, real::DEN, qs::COMPLETED) || get(record, real::DEN, qs::REWARD_AWAITS) {
        return;
    }
    match (state, prev) {
        (2, _) => set(record, real::DEN, qs::STEP2),
        (3, 1) => set(record, real::DEN, qs::STEP3),
        (3, _) => set(record, real::DEN, qs::STEP4),
        _ => {}
    }
}

fn den_sync_all(q: &mut Quests) {
    for player in q.player_order() {
        den_sync_step(q, player);
    }
}

/// Set packet flags and broadcast the Den update.
fn den_broadcast(q: &mut Quests, index: usize, flags: u8, prev: u8, execute: bool) {
    q.list[index].packet_flags = flags;
    q.set_prev_and_notify(index, prev, execute);
}

/// Share Den credit with eligible party members.
fn den_propagate(q: &mut Quests, player: usize) {
    let party = q.players[player].party;
    if !get(&q.players[player].record, real::DEN, qs::JUST_COMPLETED) || party == 0xFFFF {
        return;
    }
    for member in q.party_members(party) {
        let level = q.players[member].level;
        let record = &mut q.players[member].record;
        if get(record, real::DEN, qs::COMPLETED) || get(record, real::DEN, qs::REWARD_AWAITS) {
            continue;
        }
        let Some(level) = level.filter(|&level| level != 0) else { continue };
        if super::act_of_level(level) != 0 {
            continue;
        }
        set(record, real::DEN, qs::JUST_COMPLETED);
        set(record, real::DEN, qs::REWARD_AWAITS);
    }
}

/// Mark players who can no longer finish in this game.
fn den_cannot_complete(q: &mut Quests, player: usize) {
    let record = &mut q.players[player].record;
    if get(record, real::DEN, qs::COMPLETED) || get(record, real::DEN, qs::REWARD_AWAITS) {
        return;
    }
    set(record, real::DEN, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::DEN, 0);
    q.send_quest_info(player);
}

/// Play the completion sound for eligible players.
fn den_sound(q: &mut Quests, player: usize) {
    if get(&q.players[player].record, real::DEN, qs::JUST_COMPLETED) {
        q.sound(player, 0x23);
    }
}

/// The Den of Evil callbacks.
pub fn den(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_DEACTIVATE => den_npc_deactivate(q, index, args),
        ev::NPC_MESSAGE => den_message(q, index, args, seeds),
        ev::NPC_ACTIVATE => den_npc_activate(q, index, args),
        ev::PLAYER_LEFT => {
            let guid = args.player.map_or(u32::MAX, |p| q.players[p].guid);
            guid_remove(&mut q.list[index].guids, guid);
            guid_remove(&mut q.list[index].sp.guids, guid);
        }
        ev::MONSTER_KILLED => den_monster_killed(q, index, args),
        ev::LEVEL_CHANGE => den_level_change(q, index, args),
        ev::STARTED_GAME => den_started_game(q, index, args),
        _ => {}
    }
}

/// Apply pending quest changes when the conversation ends.
fn den_npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if target_class(args) != AKARA || !q.list[index].sp.accepted {
        return;
    }
    den_broadcast(q, index, 0, 1, true);
    q.list[index].sp.accepted = false;
    q.list[index].clear(ev::NPC_DEACTIVATE);
}

/// Advance the quest for the selected dialogue message.
fn den_message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    if args.old != AKARA {
        return;
    }
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    match args.new {
        0x40 => {
            q.list[index].sp.accepted = true;
            q.list[index].state = 2;
            den_sync_all(q);
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x4C => {
            if !get(&q.players[player].record, real, qs::REWARD_AWAITS) {
                return;
            }
            if get(&q.players[player].record, real, qs::JUST_COMPLETED) {
                if q.list[index].state != 5 {
                    q.list[index].state = 5;
                    q.sequence_filter(index);
                    den_broadcast(q, index, 0, 0xD, false);
                }
                q.list[index].clear(ev::NPC_DEACTIVATE);
            }
            let sub = q.list[index].sub;
            let record = &mut q.players[player].record;
            set(record, real, qs::COMPLETED);
            unset(record, real, qs::REWARD_AWAITS);
            set(record, sub, qs::JUST_COMPLETED);
            set(record, sub, qs::REWARD_AWAITS);
            unset_steps(record, real);
            q.players[player].new_skills += 1;
            let client = q.players[player].client;
            q.request(super::Request::NewSkills { client });
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
            q.send_npc_gossip(player, args.target, seeds);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn den_npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let quest = &q.list[index];
    let record = &q.players[player].record;
    let class = target_class(args);
    if get(record, quest.real, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 3);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    if get(record, quest.real, qs::COMPLETED) {
        return;
    }
    if quest.state >= 4 && !get(record, quest.real, qs::JUST_COMPLETED) {
        return;
    }
    if !quest.not_intro {
        return;
    }
    const TABLE: [i32; 6] = [-1, 0, 1, 2, 3, 4];
    let Some(&table) = TABLE.get(quest.state as usize) else {
        q.note("A1Q1 activation table read past its six entries");
        return;
    };
    if !(0..8).contains(&table) {
        return;
    }
    q.add_gossip(index, class, table as usize);
}

/// Notify players of completion when the timer expires.
pub fn den_timer(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state == 4 {
        den_broadcast(q, index, 0, 5, true);
    }
    q.list[index].sp.notified_completion = false;
    true
}

/// Update the remaining monster count and resolve the final kill.
fn den_monster_killed(q: &mut Quests, index: usize, args: &Args) {
    if !q.list[index].not_intro {
        return;
    }
    let region = q.regions.get(&DEN_LEVEL).copied().unwrap_or_default();
    let left = region.spawn.wrapping_sub(region.kill);
    q.list[index].sp.den_left = left;
    if let Some(player) = args.player {
        let guid = q.players[player].guid;
        if !q.list[index].sp.guids.contains(&guid) {
            guid_add(&mut q.list[index].sp.guids, guid);
        }
    }
    let populated = region.level_rooms;
    if populated <= region.rooms_count && region.kill == region.spawn {
        let quest = &mut q.list[index];
        quest.sp.den_completed = true;
        quest.clear(ev::NPC_DEACTIVATE);
        quest.state = 4;
        quest.clear(ev::MONSTER_KILLED);
        let real = quest.real;
        q.set_game_flag(real, qs::JUST_COMPLETED);
        let guids = q.list[index].sp.guids.clone();
        q.set_success_finish_states(&guids, real, 0);
        for player in q.player_order() {
            den_propagate(q, player);
        }
        for player in q.player_order() {
            den_cannot_complete(q, player);
        }
        for player in q.player_order() {
            den_sound(q, player);
        }
        q.notify_players_about_event(0);
        if q.list[index].sp.notified_completion {
            return;
        }
        q.list[index].sp.notified_completion = true;
        q.add_timer(int::DEN, TimerFn::DenNotify, 8);
        return;
    }
    if populated <= region.rooms_count && left <= 5 {
        den_broadcast(q, index, 0x20, 4, true);
        q.list[index].clear(ev::NPC_DEACTIVATE);
        return;
    }
    if q.list[index].prev == 4 && left > 5 {
        den_broadcast(q, index, 0x20, 4, true);
    }
}

/// Update quest progress when the player changes areas.
fn den_level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.new == DEN_LEVEL {
        if !q.list[index].not_intro {
            return;
        }
        let mut did_set = false;
        if matches!(q.list[index].state, 1 | 2) {
            q.list[index].state = 3;
            did_set = true;
        }
        q.list[index].sp.entered_den = true;
        if q.list[index].prev < 2 {
            den_broadcast(q, index, 0, 2, true);
            q.list[index].clear(ev::NPC_DEACTIVATE);
        } else if !did_set {
            return;
        }
        den_sync_all(q);
        return;
    }
    if args.old != ROGUE_ENCAMPMENT {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    let record = &q.players[player].record;
    if get(record, real, qs::COMPLETED) || get(record, real, qs::REWARD_AWAITS) {
        return;
    }
    q.list[index].state = 3;
    den_sync_all(q);
    if q.list[index].prev != 1 {
        den_broadcast(q, index, 0, 1, true);
        q.list[index].clear(ev::NPC_DEACTIVATE);
    }
}

/// Restore quest progress from the starting player's record.
fn den_started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let record = &q.players[player].record;
    let real = q.list[index].real;
    if get(record, real, qs::COMPLETED) || get(record, real, qs::FINISHED_PREVIOUS) {
        return;
    }
    let (state, prev) = if get(record, real::DEN, qs::STEP4) {
        (3, 2)
    } else if get(record, real::DEN, qs::STEP3) {
        (3, 1)
    } else if get(record, real::DEN, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Mark the respec complete and clear RewardAwaits. Deactivate the in-memory quest unless
/// FinishedInPreviousGame is set.
pub fn deactivate_respec(q: &mut Quests, player: usize) {
    q.qset(player, real::RESPEC, qs::COMPLETED);
    q.qunset(player, real::RESPEC, qs::REWARD_AWAITS);
    if q.qget(player, real::RESPEC, qs::FINISHED_PREVIOUS) {
        return;
    }
    if let Some(index) = q.find(int::RESPEC) {
        q.list[index].active = false;
    }
}

/// The Blood Moor level number (the Den's entrance area), for tests.
pub const LEVEL_BLOOD_MOOR: i32 = BLOOD_MOOR;
/// The Den of Evil level number.
pub const LEVEL_DEN: i32 = DEN_LEVEL;
