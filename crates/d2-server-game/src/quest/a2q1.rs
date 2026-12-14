//! A2Q1 Radament's Lair. Atma (0xB0) opens the quest with message 0x130 and closes it with 0x14E.
//! Radament's death gives step 5 to players in or next to his room and their Act II party members.
//! Each step 5 player without a Book of Skill gets a drop.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, Spawn, StatusFilter, TimerFn, code, ev, gossip, guid_add, int, qs, real};

const ATMA: i32 = 0xB0;
const LUT_GHOLEIN: i32 = 0x28;
/// `'ass '` (the Book of Skill).
pub const BOOK_OF_SKILL: u32 = code(b"ass ");

/// Kill credit, book drops and notification state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub spoke_to_atma: bool,
    pub reward_pending: bool,
    pub radament_killed: bool,
    pub radament_room: Option<u32>,
    pub book_drops: i32,
    pub end_scheduled: bool,
    /// Whether Radament's AI has sent the completion notice.
    pub complete_notified: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.active = true;
    quest.state = 1;
    quest.handlers = handlers(&[ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::PLAYER_LEFT, ev::NPC_DEACTIVATE, ev::STARTED_GAME]);
    quest.seq = SeqFilter::Quest;
    quest.gossip = gossip::A2Q1;
    quest.real = real::RADAMENT;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.kind = Kind::Radament;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        ev::NPC_DEACTIVATE => {
            if args.target.map(|t| t.class) == Some(ATMA) && q.list[index].sp.a2q1.spoke_to_atma {
                q.notify_with(index, 1, notify_player);
                q.list[index].sp.a2q1.spoke_to_atma = false;
                q.list[index].clear(ev::NPC_DEACTIVATE);
            }
        }
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Send the current Radament update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::RADAMENT, int::RADAMENT);
}

/// Prompt for Atma's offer or an outstanding reward.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if class != ATMA || q.qget(player, real::RADAMENT, qs::COMPLETED) {
        return false;
    }
    let quest = &q.list[index];
    (quest.not_intro && quest.state == 1 && !q.qget(player, real::RADAMENT, qs::FINISHED_PREVIOUS)) || q.qget(player, real::RADAMENT, qs::REWARD_AWAITS)
}

/// Copy the current step to the player's quest record.
fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::RADAMENT) {
        return;
    }
    let step = match (q.list[index].state, q.list[index].prev) {
        (2, _) => qs::STEP2,
        (3, 1) => qs::STEP3,
        (3, _) => qs::STEP4,
        _ => return,
    };
    q.qset(player, real::RADAMENT, step);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.old != ATMA {
        return;
    }
    match args.new {
        0x130 => {
            q.list[index].sp.a2q1.spoke_to_atma = true;
            q.list[index].state = 2;
            q.for_players(index, sync);
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x14E => {
            if !q.qget(player, real::RADAMENT, qs::REWARD_AWAITS) {
                return;
            }
            if q.qget(player, real::RADAMENT, qs::JUST_COMPLETED) {
                if q.list[index].state != 5 {
                    q.notify_with(index, 0xD, notify_player);
                    q.list[index].clear(ev::NPC_DEACTIVATE);
                    q.list[index].state = 5;
                    q.sequence_filter(index);
                }
                if !q.list[index].not_intro {
                    q.set_game_flag(real::RADAMENT, qs::JUST_COMPLETED);
                }
            } else if q.list[index].sp.a2q1.reward_pending {
                // Continue with The Summoner using internal ID 13.
                q.chain(int::RADAMENT, Some(int::TOMBS));
            }
            q.qset(player, real::RADAMENT, qs::COMPLETED);
            q.qunset(player, real::RADAMENT, qs::REWARD_AWAITS);
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
            q.send_npc_gossip(player, args.target, seeds);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let just = q.qget(player, real::RADAMENT, qs::JUST_COMPLETED);
    if q.qget(player, real::RADAMENT, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 3);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    if q.qget(player, real::RADAMENT, qs::COMPLETED) {
        return;
    }
    let state = q.list[index].state;
    if !(state != 0 && (state < 4 || just)) {
        return;
    }
    const TABLE: [i32; 7] = [-1, 0, 1, 2, 3, 4, 0];
    let Some(&line) = TABLE.get(state as usize) else { return };
    if (0..9).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Grant Radament credit to an eligible Act II party member.
fn reward_member(q: &mut Quests, member: usize) {
    if q.done(member, real::RADAMENT) || q.player_act(member) != Some(1) {
        return;
    }
    q.qset(member, real::RADAMENT, qs::JUST_COMPLETED);
    q.qset(member, real::RADAMENT, qs::REWARD_AWAITS);
    q.qset(member, real::RADAMENT, qs::STEP5);
    q.send_quest_info(member);
}

/// Mark players who can no longer finish in this game.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.done(player, real::RADAMENT) {
        return;
    }
    q.qset(player, real::RADAMENT, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::RADAMENT, 0);
}

/// Credit players in Radament's room or an adjacent room.
fn check_kill_and_reward(q: &mut Quests, index: usize, player: usize) {
    if q.players[player].room.is_none() {
        return;
    }
    let room = q.list[index].sp.a2q1.radament_room;
    let near = room.is_some() && q.near_room(player, room);
    if q.done(player, real::RADAMENT) || !near {
        return;
    }
    q.qset(player, real::RADAMENT, qs::JUST_COMPLETED);
    q.qset(player, real::RADAMENT, qs::REWARD_AWAITS);
    q.qset(player, real::RADAMENT, qs::STEP5);
    q.send_quest_info(player);
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            reward_member(q, member);
        }
    }
}

/// Send the state 4 update and clear the pending timer.
fn timer_end(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state == 4 {
        q.notify_with(index, 3, notify_player);
    }
    q.list[index].sp.a2q1.end_scheduled = false;
    true
}

/// Count missing books and play the sound for newly credited players.
fn count_books_and_sound(q: &mut Quests, index: usize, player: usize, seeds: &mut dyn Seeds) {
    if q.qget(player, real::RADAMENT, qs::STEP5) && !q.has_item(player, BOOK_OF_SKILL) {
        q.list[index].sp.a2q1.book_drops += 1;
    }
    if q.qget(player, real::RADAMENT, qs::JUST_COMPLETED) && !seeds.attach_sound_now(q.players[player].client, 0x32) {
        q.sound(player, 0x32);
    }
}

/// Resolve Radament's death and distribute Books of Skill.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    if !q.list[index].not_intro {
        return;
    }
    q.list[index].state = 4;
    let real = q.list[index].real;
    q.set_game_flag(real, qs::JUST_COMPLETED);
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.list[index].sp.a2q1.radament_killed = true;
    q.list[index].sp.a2q1.radament_room = args.target.and_then(|t| t.room);
    q.for_players(index, check_kill_and_reward);
    q.for_players(index, cannot_complete);
    q.list[index].sp.a2q1.book_drops = 0;
    // Link the players before placing the books. Newer links in the same room dispatch first.
    for player in q.player_order() {
        count_books_and_sound(q, index, player, seeds);
    }
    if !q.list[index].sp.a2q1.end_scheduled {
        q.list[index].sp.a2q1.end_scheduled = true;
        q.add_timer(int::RADAMENT, TimerFn::Quest(0), 0xC);
    }
    let Some(target) = args.target else { return };
    for _ in 0..q.list[index].sp.a2q1.book_drops {
        q.spawn(Spawn::ItemDrop { at: target.unit(), code: BOOK_OF_SKILL, level: -1, quality: 2 }, seeds);
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.old != LUT_GHOLEIN {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    if q.done(player, real::RADAMENT) {
        return;
    }
    q.list[index].state = 3;
    q.for_players(index, sync);
}

/// Look up The Summoner by internal ID 13.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state != 5 && q.list[index].not_intro {
        return true;
    }
    q.chain(int::RADAMENT, Some(int::TOMBS))
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::RADAMENT, qs::COMPLETED) {
        if q.qget(player, real::RADAMENT, qs::STEP5) && !q.has_item(player, BOOK_OF_SKILL) {
            for state in [qs::COMPLETED, qs::REWARD_AWAITS, qs::FINISHED_PREVIOUS, qs::STEP5] {
                q.qunset(player, real::RADAMENT, state);
            }
        }
        q.set_game_flag(real::RADAMENT, qs::JUST_COMPLETED);
        q.list[index].not_intro = false;
        q.list[index].state = 0;
        return;
    }
    if q.qget(player, real::RADAMENT, qs::FINISHED_PREVIOUS) {
        if q.qget(player, real::RADAMENT, qs::REWARD_AWAITS) {
            q.list[index].sp.a2q1.reward_pending = true;
        }
        q.list[index].state = 0;
        q.list[index].not_intro = false;
        return;
    }
    let (state, prev) = if q.qget(player, real::RADAMENT, qs::STEP4) {
        (3, 2)
    } else if q.qget(player, real::RADAMENT, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, real::RADAMENT, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Run Radament's completion timer.
pub fn timer(q: &mut Quests, index: usize, _tag: u8) -> bool {
    timer_end(q, index)
}

/// Third level of the Lut Gholein sewers.
const SEWERS_LEVEL_3: i32 = 0x31;

/// In the third sewer level, Radament's AI advances the quest to state 3 and the display to 2.
pub fn greater_mummy_ai(q: &mut Quests, level: Option<i32>) {
    let Some(index) = q.find(int::RADAMENT) else { return };
    let quest = &q.list[index];
    if !(quest.not_intro && (quest.state < 3 || quest.prev < 2)) || level != Some(SEWERS_LEVEL_3) {
        return;
    }
    q.list[index].clear(ev::NPC_DEACTIVATE);
    let mut advanced = false;
    if q.list[index].state < 3 {
        advanced = true;
        q.list[index].state = 3;
    }
    if q.list[index].prev < 2 {
        let now = !q.list[index].sp.a2q1.complete_notified;
        q.list[index].sp.a2q1.complete_notified = true;
        if now {
            q.notify_with(index, 2, notify_player);
        } else {
            q.list[index].packet_flags = 0;
            q.list[index].prev = 2;
        }
    } else if !advanced {
        return;
    }
    q.for_players(index, sync);
}

/// Require state 5 only when the quest is present and introduced.
pub fn radament_completed(q: &Quests) -> bool {
    match q.find(int::RADAMENT) {
        Some(index) if q.list[index].not_intro => q.list[index].state == 5,
        _ => true,
    }
}
