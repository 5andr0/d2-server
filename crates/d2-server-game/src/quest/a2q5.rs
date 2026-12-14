//! A2Q5 The Summoner. His death credits players in or next to his room and their Act II party
//! members. Any Lut Gholein NPC can close the quest.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, TimerFn, ev, gossip, guid_add, int, qs, real};

const LUT_GHOLEIN: i32 = 0x28;
const ARCANE_SANCTUARY: i32 = 0x4A;
/// Lut Gholein NPCs with closing dialogue.
const TOWN_NPCS: [i32; 10] = [0xB0, 0xAF, 199, 0xB1, 0xCA, 0xF4, 0xD2, 0xC9, 200, 0xB2];
/// Messages that close the quest.
const CLOSING: [i32; 11] = [0x1AB, 0x1A8, 0x1A3, 0x1A7, 0x1A6, 0x1AA, 0x1AD, 0x1A9, 0x1A5, 0x1A4, 0x1AC];

/// Summoner progress and notification state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub summoner_killed: bool,
    pub summoner_ai_activated: bool,
    pub summoner_room: Option<u32>,
    pub end_scheduled: bool,
    pub sound_played: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A2Q5;
    quest.active = true;
    quest.state = 0;
    quest.status = StatusFilter::None;
    quest.real = real::SUMMONER;
    quest.init_no = 2;
    quest.seq = SeqFilter::None;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::LEVEL_CHANGE, ev::NPC_MESSAGE, ev::PLAYER_LEFT, ev::STARTED_GAME, ev::MONSTER_KILLED]);
    quest.sp.a2q5 = Data::default();
    quest.kind = Kind::Summoner;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::LEVEL_CHANGE => {
            if q.list[index].not_intro && args.new >= LUT_GHOLEIN && args.old == LUT_GHOLEIN {
                q.remove_player_from_quest(index, args);
            }
        }
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        ev::STARTED_GAME => {
            let Some(player) = args.player else { return };
            let real = q.list[index].real;
            if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::FINISHED_PREVIOUS) || !q.qget(player, real::SUMMONER, qs::STEP2) {
                return;
            }
            q.list[index].prev = 2;
            q.list[index].state = 1;
        }
        ev::MONSTER_KILLED => monster_killed(q, index, args),
        _ => {}
    }
}

/// Offer closing dialogue at town NPCs while a reward awaits.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    TOWN_NPCS.contains(&class) && q.qget(player, real::SUMMONER, qs::REWARD_AWAITS)
}

/// Send the current Summoner update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::SUMMONER, int::SUMMONER);
}

/// Copy the current step to the player's quest record.
pub fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::SUMMONER, qs::COMPLETED) || q.qget(player, real::SUMMONER, qs::REWARD_AWAITS) {
        return;
    }
    if q.list[index].state == 1 {
        q.qset(player, real::SUMMONER, qs::STEP2);
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if q.qget(player, real::SUMMONER, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 1);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 2);
        return;
    }
    let state = q.list[index].state;
    if !q.list[index].not_intro || state == 0 {
        return;
    }
    let just = q.qget(player, real::SUMMONER, qs::JUST_COMPLETED);
    if (q.qget(player, real::SUMMONER, qs::COMPLETED) && !just) || (state >= 2 && !just) {
        return;
    }
    // Select the message for this quest state.
    const TABLE: [i32; 4] = [-1, 0, 1, 2];
    let Some(&line) = TABLE.get(state as usize) else { return };
    if (0..4).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if !CLOSING.contains(&args.new) {
        return;
    }
    if q.qget(player, real::SUMMONER, qs::REWARD_AWAITS) {
        if q.qget(player, real::SUMMONER, qs::JUST_COMPLETED) {
            q.notify_with(index, 0xD, notify_player);
            q.set_game_flag(real::SUMMONER, qs::JUST_COMPLETED);
            q.list[index].state = 3;
        }
        let guid = q.players[player].guid;
        guid_add(&mut q.list[index].guids, guid);
        q.qset(player, real::SUMMONER, qs::COMPLETED);
        q.qunset(player, real::SUMMONER, qs::REWARD_AWAITS);
    }
    q.send_npc_gossip(player, args.target, seeds);
}

/// Share credit only with Act II party members.
fn reward_member(q: &mut Quests, member: usize) {
    if q.qget(member, real::SUMMONER, qs::COMPLETED) || q.qget(member, real::SUMMONER, qs::REWARD_AWAITS) {
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(1) {
        return;
    }
    q.qset(member, real::SUMMONER, qs::JUST_COMPLETED);
    q.qset(member, real::SUMMONER, qs::REWARD_AWAITS);
}

/// Credit players in or next to the Summoner's room.
fn check_kill_and_reward(q: &mut Quests, index: usize, player: usize) {
    if q.players[player].room.is_none() {
        return;
    }
    let room = q.list[index].sp.a2q5.summoner_room;
    let near = room.is_some() && (q.players[player].room == room || q.near_room(player, room));
    if !q.qget(player, real::SUMMONER, qs::COMPLETED) && !q.qget(player, real::SUMMONER, qs::REWARD_AWAITS) && near {
        q.qset(player, real::SUMMONER, qs::JUST_COMPLETED);
        q.qset(player, real::SUMMONER, qs::REWARD_AWAITS);
    }
}

/// Share quest credit with eligible party members.
fn propagate(q: &mut Quests, _index: usize, player: usize) {
    let party = q.players[player].party;
    if !q.qget(player, real::SUMMONER, qs::JUST_COMPLETED) || party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        reward_member(q, member);
    }
}

/// Mark players who can no longer finish in this game.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::SUMMONER, qs::COMPLETED) || q.qget(player, real::SUMMONER, qs::REWARD_AWAITS) {
        return;
    }
    q.qset(player, real::SUMMONER, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::SUMMONER, 0);
}

/// Distribute credit and start the completion timer.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    if q.list[index].not_intro {
        q.list[index].state = 2;
        if !q.list[index].sp.a2q5.end_scheduled {
            q.list[index].sp.a2q5.end_scheduled = true;
            q.add_timer(int::SUMMONER, TimerFn::Quest(0), 3);
        }
        let data = &mut q.list[index].sp.a2q5;
        data.sound_played = false;
        data.summoner_killed = true;
        data.summoner_room = args.target.and_then(|t| t.room);
        q.for_players(index, check_kill_and_reward);
        q.for_players(index, propagate);
        q.for_players(index, cannot_complete);
    }
    q.notify_players_about_event(7);
}

/// First play sound 0x33 for newly credited players in the sanctuary, then send the update on the
/// next timer tick.
pub fn timer(q: &mut Quests, index: usize, _tag: u8) -> bool {
    if !q.list[index].sp.a2q5.sound_played {
        q.list[index].sp.a2q5.sound_played = true;
        for player in q.player_order() {
            if q.qget(player, real::SUMMONER, qs::JUST_COMPLETED) && q.players[player].room.is_some() && q.players[player].level == Some(ARCANE_SANCTUARY) {
                q.sound(player, 0x33);
            }
        }
        return false;
    }
    q.notify_with(index, 4, notify_player);
    q.list[index].sp.a2q5.end_scheduled = false;
    true
}

/// Advance the quest when the Summoner spots a player.
pub fn summoner_ai(q: &mut Quests) {
    let Some(index) = q.find(int::SUMMONER) else { return };
    if !q.list[index].not_intro {
        return;
    }
    q.list[index].sp.a2q5.summoner_ai_activated = true;
    if q.list[index].state == 0 {
        q.list[index].state = 1;
    }
    if q.list[index].prev >= 2 {
        return;
    }
    q.notify_with(index, 2, notify_player);
    q.for_players(index, sync);
}
