//! A1Q2 Sisters' Burial Grounds. Kashya (0x96) offers the quest and hires a free rogue as the
//! reward. Entering the Burial Grounds (17) advances the quest. Blood Raven's death credits players
//! in her room or an adjacent room and their Act I party members.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, TimerFn, ev, gossip, guid_add, guid_remove, int, qs, real, unit};

const KASHYA: i32 = 0x96;
const BURIAL_GROUNDS: i32 = 0x11;
const ROGUE_ENCAMPMENT: i32 = 1;
const TIMER_NOTIFY: u8 = 0;

/// Shared progress and reward tracking for Blood Raven.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub accepted: bool,
    pub completed: bool,
    pub reward_given: bool,
    pub blood_raven: u32,
    pub blood_raven_killed: bool,
    pub notified_completion: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[
        ev::LEVEL_CHANGE,
        ev::MONSTER_KILLED,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::PLAYER_LEFT,
        ev::NPC_DEACTIVATE,
        ev::STARTED_GAME,
    ]);
    quest.seq = SeqFilter::Burial;
    quest.gossip = gossip::A1Q2;
    quest.real = real::BURIAL;
    quest.active = true;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.state = 0;
    quest.kind = Kind::Burial;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::PLAYER_LEFT => {
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
        }
        ev::MONSTER_KILLED => monster_killed(q, index, args),
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Copy the current step to the player's quest record.
fn sync_step(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::BURIAL) {
        return;
    }
    match (q.list[index].state, q.list[index].prev) {
        (2, _) => q.qset(player, real::BURIAL, qs::STEP2),
        (3, 1) => q.qset(player, real::BURIAL, qs::STEP3),
        (3, _) => q.qset(player, real::BURIAL, qs::STEP4),
        _ => {}
    }
}

fn sync_all(q: &mut Quests, index: usize) {
    for player in q.player_order() {
        sync_step(q, index, player);
    }
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if args.target.is_none_or(|t| t.class != KASHYA) || !q.list[index].sp.a1q2.accepted {
        return;
    }
    q.notify(index, 0, 1, true);
    q.list[index].sp.a1q2.accepted = false;
    q.list[index].clear(ev::NPC_DEACTIVATE);
    sync_all(q, index);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    if args.old != KASHYA {
        return;
    }
    let Some(player) = args.player else { return };
    match args.new {
        0x51 => {
            q.list[index].sp.a1q2.accepted = true;
            q.list[index].state = 2;
            sync_all(q, index);
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x5C => {
            let real = q.list[index].real;
            if !q.qget(player, real, qs::REWARD_AWAITS) {
                return;
            }
            if q.qget(player, real, qs::JUST_COMPLETED) && q.list[index].state != 5 {
                q.notify(index, 0, 0xD, false);
                q.list[index].state = 5;
                q.sequence_filter(index);
            }
            q.qset(player, real, qs::COMPLETED);
            q.qunset(player, real, qs::REWARD_AWAITS);
            q.send_quest_info(player);
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
            let client = q.players[player].client;
            q.request(super::Request::HireMerc { client, npc: KASHYA });
            q.send_npc_gossip(player, args.target, seeds);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let real = q.list[index].real;
    if q.qget(player, real, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 3);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    let state = q.list[index].state;
    if (1..=3).contains(&state) && !q.qget(player, real, qs::COMPLETED) {
        const TABLE: [i32; 6] = [-1, 0, 1, 2, 3, 4];
        q.add_gossip(index, class, TABLE[state as usize] as usize);
    }
}

/// Notify players of completion when the timer expires.
pub fn timer(q: &mut Quests, index: usize, tag: u8) -> bool {
    if tag == TIMER_NOTIFY {
        q.notify(index, 0, 3, true);
    }
    true
}

/// Award credit for Blood Raven and schedule the completion notice.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    if !q.list[index].not_intro {
        return;
    }
    q.list[index].state = 4;
    let guid = args.target.map_or(u32::MAX, |t| t.guid);
    {
        let data = &mut q.list[index].sp.a1q2;
        data.completed = true;
        data.reward_given = true;
        data.blood_raven = guid;
    }
    let raven_room = q.unit(unit::MONSTER, guid).and_then(|t| t.room);
    // Start with players in or next to Blood Raven's room.
    for player in q.player_order() {
        if q.players[player].room.is_none() {
            continue;
        }
        let near = q.players[player].room == raven_room || q.near_room(player, raven_room);
        if !q.done(player, real::BURIAL) && near {
            q.qset(player, real::BURIAL, qs::JUST_COMPLETED);
            q.qset(player, real::BURIAL, qs::REWARD_AWAITS);
        }
    }
    // Extend credit to their Act I party members.
    for player in q.player_order() {
        if q.qget(player, real::BURIAL, qs::JUST_COMPLETED) {
            q.reward_party(player, real::BURIAL, 0);
        }
    }
    // Mark players who can no longer finish in this game.
    for player in q.player_order() {
        if !q.done(player, real::BURIAL) {
            q.qset(player, real::BURIAL, qs::CANNOT_COMPLETE);
            q.send_quest_state_packet(player, int::BURIAL, 0);
        }
    }
    // Play the sound after distributing credit.
    for player in q.player_order() {
        if q.qget(player, real::BURIAL, qs::JUST_COMPLETED) {
            q.sound(player, 0x22);
        }
    }
    q.add_timer(int::BURIAL, TimerFn::Quest(TIMER_NOTIFY), 0xF);
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.list[index].sp.a1q2.blood_raven_killed = true;
    q.list[index].sp.a1q2.notified_completion = true;
    let real = q.list[index].real;
    q.set_game_flag(real, qs::JUST_COMPLETED);
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.new == BURIAL_GROUNDS && q.list[index].not_intro {
        let low = q.list[index].state < 3;
        if low {
            q.list[index].state = 3;
            q.list[index].packet_flags = 0;
        }
        if matches!(q.list[index].prev, 0 | 1) {
            q.set_prev_and_notify(index, 2, true);
            sync_all(q, index);
            return;
        }
        if low {
            sync_all(q, index);
            return;
        }
    }
    if args.old != ROGUE_ENCAMPMENT {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    if q.done(player, q.list[index].real) {
        return;
    }
    q.list[index].state = 3;
    sync_all(q, index);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::FINISHED_PREVIOUS) {
        return;
    }
    let (state, prev) = if q.qget(player, real, qs::STEP4) {
        (3, 2)
    } else if q.qget(player, real, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, real, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Whether Kashya has a quest offer or reward for the player.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let quest = &q.list[index];
    if class != KASHYA || q.qget(player, quest.real, qs::COMPLETED) {
        return false;
    }
    let awaits = q.qget(player, quest.real, qs::REWARD_AWAITS);
    (quest.state == 1 && !awaits) || awaits
}
