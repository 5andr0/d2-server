//! A3Q1 Returning Lam Esen's Tome from the temple shrine to Alkor (0xFE) grants five stat points to
//! each eligible Act III player.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Seeds, SeqFilter, StatusFilter, Target, code, ev, gossip, guid_add, guid_remove, int, qs, quest_state, real};

const ALKOR: i32 = 0xFE;
const BOOK: u32 = code(b"bbb ");
const LOWER_KURAST: i32 = 0x4F;
const KURAST_DOCKS: i32 = 0x4B;
/// Unspent stat points.
const STATPTS: u16 = 4;
/// Normal item quality.
const QUALITY_NORMAL: u8 = 2;
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 6] = [-1, 0, 1, 2, 3, 4];

/// Tome shrine and hand-in progress.
#[derive(Clone, Debug, Default)]
pub struct Data {
    /// Players carrying the tome.
    pub guids: Vec<u32>,
    pub tome_picked_up: bool,
    pub picker_guid: u32,
    pub players_in_area: i32,
    pub notified_players: bool,
    pub check_party_for_tome: bool,
    pub tome_object_mode: u8,
    pub tome_object_guid: u32,
    pub all_players_left: bool,
    pub can_complete: bool,
    pub players_with_tome: bool,
}

/// Use internal sequence ID 19 to continue with The Blackened Temple.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A3Q1;
    quest.active = true;
    quest.state = 0;
    quest.real = real::LAM_ESEN;
    quest.init_no = 4;
    quest.status = StatusFilter::Quest;
    quest.seq = SeqFilter::Generic(Some(int::TEMPLE));
    quest.handlers = handlers(&[
        ev::ITEM_PICKED_UP,
        ev::ITEM_DROPPED,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::LEVEL_CHANGE,
        ev::STARTED_GAME,
        ev::JOINED_GAME,
        ev::PLAYER_LEFT,
        ev::ITEM_DISCONNECT,
    ]);
    quest.sp.a3q1 = Data { can_complete: true, ..Data::default() };
    quest.kind = Kind::LamEsen;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => play_tome_hand_in_sound(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::ITEM_PICKED_UP => {
            if !q.list[index].not_intro {
                return;
            }
            q.notify_with(index, 2, notify_player);
            q.list[index].state = 4;
            let guid = q.arg_guid(args);
            guid_add(&mut q.list[index].sp.a3q1.guids, guid);
        }
        ev::ITEM_DROPPED => {
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].sp.a3q1.guids, guid);
            if !q.list[index].not_intro {
                return;
            }
            q.list[index].state = 3;
            q.notify_with(index, 1, notify_player);
        }
        ev::ITEM_DISCONNECT => {
            let data = &mut q.list[index].sp.a3q1;
            data.players_in_area -= 1;
            if data.players_in_area != 0 || !q.list[index].not_intro || !q.list[index].sp.a3q1.notified_players || q.list[index].state > 3 {
                return;
            }
            q.list[index].sp.a3q1.all_players_left = true;
            q.notify_with(index, 8, notify_player);
        }
        ev::JOINED_GAME => {
            let Some(player) = args.player else { return };
            if !q.has_item(player, BOOK) {
                return;
            }
            let data = &mut q.list[index].sp.a3q1;
            data.players_in_area += 1;
            if data.players_in_area != 1 || !q.list[index].not_intro || !q.list[index].sp.a3q1.all_players_left {
                return;
            }
            q.list[index].sp.a3q1.all_players_left = false;
            q.notify_with(index, 2, notify_player);
        }
        ev::STARTED_GAME => started_game(q, index, args),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        _ => {}
    }
}

/// Prompt at Alkor for the initial offer or when carrying the tome.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if class != ALKOR {
        return false;
    }
    if q.list[index].state == 1 && !q.qget(player, real::LAM_ESEN, qs::COMPLETED) && !q.qget(player, real::LAM_ESEN, qs::FINISHED_PREVIOUS) {
        return true;
    }
    q.has_item(player, BOOK)
}

/// Restore the tome shrine's mode.
pub fn init_object_mode(q: &mut Quests, object: Target) {
    let Some(index) = q.find(int::LAM_ESEN) else { return };
    let mode = if q.list[index].not_intro { q.list[index].sp.a3q1.tome_object_mode } else { 2 };
    q.request(super::Request::SetMode { unit: object.unit(), mode });
}

/// Send the current tome update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::LAM_ESEN, int::LAM_ESEN);
}

/// Synchronize the player's tome progress.
fn update_tome_state(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) || q.qget(player, real::LAM_ESEN, qs::REWARD_AWAITS) {
        return;
    }
    if matches!(q.list[index].state, 2 | 3) {
        q.qset(player, real::LAM_ESEN, qs::STEP2);
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let completed = q.qget(player, real::LAM_ESEN, qs::COMPLETED);
    let just = q.qget(player, real::LAM_ESEN, qs::JUST_COMPLETED);
    let class = args.target.map_or(-1, |t| t.class);
    if completed && !just {
        return;
    }
    if q.has_item(player, BOOK) {
        q.add_gossip(index, class, 3);
        return;
    }
    if completed {
        if q.has_participated(index, player) {
            q.add_gossip(index, class, 4);
        }
        return;
    }
    let state = q.list[index].state;
    if !q.list[index].not_intro || state >= 4 {
        return;
    }
    let line = STATE_MESSAGES[state as usize];
    if line == -1 || line >= 6 {
        return;
    }
    q.add_gossip(index, class, line as usize);
}

/// Mark eligible Act III players for completion.
fn complete_quest_states(q: &mut Quests, _index: usize, player: usize) {
    if q.players[player].room.is_none() {
        return;
    }
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) || q.qget(player, real::LAM_ESEN, qs::REWARD_AWAITS) {
        return;
    }
    if q.player_act(player) == Some(2) {
        q.qset(player, real::LAM_ESEN, qs::JUST_COMPLETED);
        q.qset(player, real::LAM_ESEN, qs::COMPLETED);
        q.qset(player, real::LAM_ESEN, qs::REWARD_AWAITS);
        q.send_quest_info(player);
    }
}

/// Grant five stat points and send quest state 0xF.
fn reward_stat_points(q: &mut Quests, _index: usize, player: usize) {
    if !q.qget(player, real::LAM_ESEN, qs::REWARD_AWAITS) {
        return;
    }
    q.add_stat(player, STATPTS, 5);
    q.send(player, quest_state(int::LAM_ESEN, 2, 0, 0));
    q.qunset(player, real::LAM_ESEN, qs::REWARD_AWAITS);
}

/// Lock out players who neither completed the quest nor earned a reward.
fn lock_completing_quest(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) || q.qget(player, real::LAM_ESEN, qs::REWARD_AWAITS) {
        return;
    }
    q.qset(player, real::LAM_ESEN, qs::CANNOT_COMPLETE);
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.new == LOWER_KURAST && q.list[index].not_intro && q.list[index].state < 1 {
        q.list[index].state = 1;
    }
    if args.old != KURAST_DOCKS {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) {
        return;
    }
    if q.list[index].prev != 1 {
        q.notify_with(index, 1, notify_player);
    }
    q.list[index].state = 3;
    q.for_players(index, update_tome_state);
}

/// After hand-in, play sound 0x43 for the carrier unless the character is a Druid or Assassin.
fn play_tome_hand_in_sound(q: &mut Quests, index: usize, args: &Args) {
    if args.target.map_or(true, |t| t.class as i16 as i32 != ALKOR) {
        return;
    }
    if !q.list[index].sp.a3q1.tome_picked_up {
        return;
    }
    let Some(player) = args.player else { return };
    if q.players[player].guid != q.list[index].sp.a3q1.picker_guid {
        return;
    }
    if !matches!(q.players[player].class, 5 | 6) {
        q.sound(player, 0x43);
    }
    q.list[index].sp.a3q1.tome_picked_up = false;
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) || args.old as i16 as i32 != ALKOR {
        return;
    }
    let message = args.new as u16;
    if message == 0x225 {
        q.list[index].state = 2;
        q.notify_with(index, 1, notify_player);
        q.for_players(index, update_tome_state);
        q.send_npc_gossip(player, args.target, seeds);
        return;
    }
    if message != 0x234 {
        return;
    }
    q.send_npc_gossip(player, args.target, seeds);
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) {
        return;
    }
    if q.has_item(player, BOOK) {
        q.remove_item(player, BOOK);
        let guid = q.players[player].guid;
        let data = &mut q.list[index].sp.a3q1;
        data.tome_picked_up = true;
        data.picker_guid = guid;
        q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
    }
    if q.list[index].sp.a3q1.can_complete {
        q.for_players(index, complete_quest_states);
        q.list[index].sp.a3q1.can_complete = false;
        q.for_players(index, reward_stat_points);
        q.for_players(index, lock_completing_quest);
    }
    q.list[index].packet_flags = 0;
    q.set_prev_and_notify(index, 0xD, false);
    let guid = q.players[player].guid;
    guid_add(&mut q.list[index].guids, guid);
    if !q.qget(player, real::LAM_ESEN, qs::JUST_COMPLETED) || !q.list[index].not_intro {
        return;
    }
    q.set_game_flag(real::LAM_ESEN, qs::JUST_COMPLETED);
    if q.list[index].state == 5 {
        return;
    }
    q.list[index].state = 5;
    q.sequence_filter(index);
}

/// Drop the tome from the shrine only once.
pub fn activate_tome(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> u32 {
    let Some(index) = q.find(int::LAM_ESEN) else { return 0 };
    if !q.list[index].not_intro || op.object.mode != 0 {
        return 0;
    }
    let player = op.player;
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) {
        q.sound(player, 0x13);
        return 0;
    }
    let shrine = op.object.unit();
    if !q.reward_drop(shrine, BOOK, QUALITY_NORMAL, seeds) {
        return 0;
    }
    q.request(super::Request::SetMode { unit: shrine, mode: 2 });
    let data = &mut q.list[index].sp.a3q1;
    data.players_in_area += 1;
    data.notified_players = true;
    data.check_party_for_tome = true;
    data.tome_object_mode = 2;
    data.tome_object_guid = op.object.guid;
    q.list[index].handlers |= 1 << ev::NPC_ACTIVATE | 1 << ev::NPC_MESSAGE;
    if q.list[index].state != 3 {
        q.list[index].state = 3;
    }
    if q.list[index].prev != 1 {
        q.list[index].packet_flags = 0;
        q.set_prev_and_notify(index, 1, false);
    }
    0
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) {
        q.set_game_flag(real::LAM_ESEN, qs::JUST_COMPLETED);
        return;
    }
    if q.has_item(player, BOOK) {
        q.list[index].prev = 2;
        q.list[index].state = 4;
        let guid = q.players[player].guid;
        let data = &mut q.list[index].sp.a3q1;
        data.players_in_area += 1;
        data.tome_object_mode = 2;
        data.notified_players = true;
        guid_add(&mut data.guids, guid);
        return;
    }
    if q.qget(player, real::LAM_ESEN, qs::STEP3) {
        q.list[index].state = 3;
        q.list[index].prev = 1;
        return;
    }
    if q.qget(player, real::LAM_ESEN, qs::STEP2) {
        q.list[index].state = 2;
        q.list[index].prev = 1;
    }
}

/// Always supply a log state for the tome.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    if !q.qget(player, real::ABLE_ACT3, qs::COMPLETED) {
        return Some(0);
    }
    if q.qget(player, real::LAM_ESEN, qs::COMPLETED) {
        return Some(if q.qget(player, real::LAM_ESEN, qs::JUST_COMPLETED) { 0xD } else { 0xB });
    }
    if q.has_item(player, BOOK) {
        return Some(2);
    }
    let party = q.players[player].party;
    if party != u16::MAX {
        // Check the entire party for a tome.
        let with_tome = q.party_members(party).into_iter().any(|member| q.has_item(member, BOOK));
        q.list[index].sp.a3q1.players_with_tome = with_tome;
        if with_tome {
            return Some(2);
        }
    }
    let quest = &q.list[index];
    if !quest.not_intro {
        return Some(0);
    }
    let data = &quest.sp.a3q1;
    if quest.state < 4 {
        if data.notified_players && data.players_in_area == 0 {
            return Some(if q.single_player { 8 } else { 9 });
        }
        return Some(1);
    }
    if q.players[player].room.is_some() && q.player_act(player) == Some(2) && data.players_in_area != 0 {
        return Some(1);
    }
    Some(0xC)
}
