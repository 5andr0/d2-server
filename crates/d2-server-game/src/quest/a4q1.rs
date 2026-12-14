//! A4Q1 The Fallen Angel. Tyrael (0x16F) sends the player to Izual. Izual's death credits nearby
//! players and their Act IV party members. His spirit (0x196) appears where he died. Tyrael grants
//! two skill points.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, Spawn, StatusFilter, TimerFn, ev, gossip, guid_add, guid_remove, int, qs, quest_state, real, unset_steps};

const TYRAEL: i32 = 0x16F;
const IZUAL_SPIRIT: i32 = 0x196;
/// The Pandemonium Fortress level.
const PANDEMONIUM_FORTRESS: i32 = 0x67;
/// First skill animation.
const MODE_SKILL1: u8 = 8;
/// Unspent skill points.
const NEWSKILLS: u16 = 5;
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 6] = [-1, 0, 1, 2, 3, 4];
const TIMER_SPAWN_IZUAL: u8 = 0;

/// Izual's death position and spirit interactions.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub izual_x: i32,
    pub izual_y: i32,
    pub has_step4: bool,
    pub spawn_timer_added: bool,
    pub izual_talked: bool,
    pub izual_location_set: bool,
    pub talked_to_tyrael: bool,
    pub talked_to_izual_npc: bool,
    /// Room where Izual died.
    pub izual_room: Option<u32>,
}

/// Use internal sequence ID 24 and no custom log filter.
pub fn init(quest: &mut QuestData) {
    quest.active = true;
    quest.state = 1;
    quest.gossip = gossip::A4Q1;
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME]);
    quest.real = real::FALLEN_ANGEL;
    quest.init_no = 4;
    quest.status = StatusFilter::None;
    quest.seq = SeqFilter::Generic(Some(real::SPOKE_TO_TYRAEL));
    quest.sp.a4q1 = Data::default();
    quest.kind = Kind::FallenAngel;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
        }
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            if args.target.map_or(true, |t| t.class as i16 as i32 != TYRAEL) || !q.list[index].sp.a4q1.talked_to_tyrael {
                return;
            }
            q.list[index].packet_flags = 0;
            q.set_prev_and_notify(index, 1, true);
            q.list[index].sp.a4q1.talked_to_tyrael = false;
            q.list[index].clear(ev::NPC_DEACTIVATE);
        }
        ev::NPC_MESSAGE => message(q, index, args, _seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Check Tyrael's offer or reward and whether the player still needs to speak to Izual's spirit.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let quest = &q.list[index];
    if !quest.not_intro || q.qget(player, real::FALLEN_ANGEL, qs::COMPLETED) {
        return false;
    }
    match class {
        TYRAEL => q.qget(player, real::FALLEN_ANGEL, qs::REWARD_AWAITS) || quest.state == 1,
        IZUAL_SPIRIT => !q.qget(player, real::FALLEN_ANGEL, qs::STEP5),
        _ => false,
    }
}

/// Synchronize the player's Fallen Angel progress.
fn update_state(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::FALLEN_ANGEL, qs::COMPLETED) {
        return;
    }
    let step = match q.list[index].state {
        2 => qs::STEP2,
        3 if q.list[index].sp.a4q1.has_step4 => qs::STEP4,
        3 => qs::STEP3,
        _ => return,
    };
    q.qset(player, real::FALLEN_ANGEL, step);
}

/// Send the current Izual update unless the player's record suppresses it.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::FALLEN_ANGEL, int::FALLEN_ANGEL);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let (npc, msg) = (args.old as i16 as i32, args.new as u16);
    if npc == TYRAEL {
        if msg == 0x29E {
            q.list[index].sp.a4q1.talked_to_tyrael = true;
            q.list[index].state = 2;
            q.for_players(index, update_state);
            q.send_npc_gossip(player, args.target, seeds);
            return;
        }
        if msg == 0x2A4 && q.qget(player, real::FALLEN_ANGEL, qs::REWARD_AWAITS) {
            if q.qget(player, real::FALLEN_ANGEL, qs::JUST_COMPLETED) {
                if q.list[index].state != 5 {
                    q.list[index].state = 5;
                    q.sequence_filter(index);
                    q.list[index].packet_flags = 0;
                    q.set_prev_and_notify(index, 0xD, false);
                }
                q.list[index].clear(ev::NPC_DEACTIVATE);
                q.set_game_flag(real::FALLEN_ANGEL, qs::JUST_COMPLETED);
            }
            q.qset(player, real::FALLEN_ANGEL, qs::COMPLETED);
            q.qunset(player, real::FALLEN_ANGEL, qs::REWARD_AWAITS);
            unset_steps(q.rec_mut(player), real::FALLEN_ANGEL);
            q.add_stat(player, NEWSKILLS, 2);
            q.send(player, quest_state(int::FALLEN_ANGEL, 2, 0, 0));
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
            q.send_npc_gossip(player, args.target, seeds);
        }
    } else if npc == IZUAL_SPIRIT && msg == 0x2A3 {
        let data = &mut q.list[index].sp.a4q1;
        data.talked_to_izual_npc = true;
        data.izual_talked = true;
        q.qset(player, real::FALLEN_ANGEL, qs::STEP5);
        if q.list[index].prev != 4 {
            q.list[index].packet_flags = 0;
            q.set_prev_and_notify(index, 4, true);
        }
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let completed = q.qget(player, real::FALLEN_ANGEL, qs::COMPLETED);
    let just_completed = q.qget(player, real::FALLEN_ANGEL, qs::JUST_COMPLETED);
    let class = args.target.map_or(-1, |t| t.class);
    if class == IZUAL_SPIRIT && !q.qget(player, real::FALLEN_ANGEL, qs::STEP5) {
        q.add_gossip(index, IZUAL_SPIRIT, 3);
        return;
    }
    if q.qget(player, real::FALLEN_ANGEL, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 3);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    let state = q.list[index].state;
    if completed || (state >= 4 && !just_completed) || !q.list[index].not_intro {
        return;
    }
    let Some(&line) = STATE_MESSAGES.get(state as usize) else { return };
    if (0..6).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Grant completion to an eligible party member.
fn party_member_set_completed(q: &mut Quests, member: usize) {
    if q.done(member, real::FALLEN_ANGEL) || q.players[member].room.is_none() || q.player_act(member) != Some(3) {
        return;
    }
    q.qset(member, real::FALLEN_ANGEL, qs::JUST_COMPLETED);
    q.qset(member, real::FALLEN_ANGEL, qs::REWARD_AWAITS);
    unset_steps(q.rec_mut(member), real::FALLEN_ANGEL);
}

/// Resolve Izual's death and schedule his spirit.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.list[index].state = 4;
    q.list[index].clear(ev::MONSTER_KILLED);
    let target = args.target;
    q.list[index].sp.a4q1.izual_room = target.and_then(|t| t.room);
    if q.list[index].not_intro {
        if let Some(player) = args.player {
            if !q.done(player, real::FALLEN_ANGEL) {
                q.qset(player, real::FALLEN_ANGEL, qs::JUST_COMPLETED);
                q.qset(player, real::FALLEN_ANGEL, qs::REWARD_AWAITS);
                unset_steps(q.rec_mut(player), real::FALLEN_ANGEL);
            }
        }
        let data = &mut q.list[index].sp.a4q1;
        data.izual_location_set = true;
        data.izual_x = target.map_or(0, |t| t.x);
        data.izual_y = target.map_or(0, |t| t.y);
        let room = data.izual_room;
        let order = q.player_order();
        for &player in &order {
            // Credit nearby players.
            if q.players[player].room.is_none() {
                continue;
            }
            let near = q.players[player].room == room || q.near_room(player, room);
            if near && !q.done(player, real::FALLEN_ANGEL) {
                q.qset(player, real::FALLEN_ANGEL, qs::JUST_COMPLETED);
                q.qset(player, real::FALLEN_ANGEL, qs::REWARD_AWAITS);
            }
        }
        for &player in &order {
            // Share completion with eligible party members.
            let party = q.players[player].party;
            if !q.qget(player, real::FALLEN_ANGEL, qs::JUST_COMPLETED) || party == u16::MAX {
                continue;
            }
            for member in q.party_members(party) {
                party_member_set_completed(q, member);
            }
        }
        for &player in &order {
            // Mark players who can no longer finish in this game.
            if !q.done(player, real::FALLEN_ANGEL) {
                q.qset(player, real::FALLEN_ANGEL, qs::CANNOT_COMPLETE);
                q.send_quest_state_packet(player, int::FALLEN_ANGEL, 0);
            }
        }
    }
    if q.list[index].sp.a4q1.spawn_timer_added {
        return;
    }
    q.list[index].sp.a4q1.spawn_timer_added = true;
    q.add_timer(int::FALLEN_ANGEL, TimerFn::Quest(TIMER_SPAWN_IZUAL), 3);
}

/// Find the Act IV room at the death position and try to spawn the spirit with radii -1, 3 and 5.
pub fn timer(q: &mut Quests, index: usize, _tag: u8, seeds: &mut dyn Seeds) -> bool {
    let (state, prev) = (q.list[index].state, q.list[index].prev);
    if state == 4 && prev != 4 && prev != 0xD {
        q.list[index].packet_flags = 0;
        q.set_prev_and_notify(index, 3, true);
    }
    let data = &mut q.list[index].sp.a4q1;
    if data.izual_location_set {
        data.izual_location_set = false;
        let (x, y) = (data.izual_x, data.izual_y);
        if let Some(room) = seeds.room_at(3, x, y) {
            for radius in [-1, 3, 5] {
                let spawn = Spawn::MonsterAt { class: IZUAL_SPIRIT, room: Some(room), x, y, mode: MODE_SKILL1, radius, flags: 0 };
                if q.spawn_now(&spawn, seeds).is_some() {
                    break;
                }
            }
        }
    }
    q.list[index].sp.a4q1.spawn_timer_added = false;
    true
}

/// Update progress on leaving the Pandemonium Fortress.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.old != PANDEMONIUM_FORTRESS {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    if q.qget(player, real::FALLEN_ANGEL, qs::COMPLETED) {
        return;
    }
    q.list[index].state = 3;
    q.for_players(index, update_state);
    if q.list[index].prev != 0 {
        return;
    }
    q.list[index].packet_flags = 0;
    q.set_prev_and_notify(index, 1, false);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::FALLEN_ANGEL, qs::COMPLETED) || q.qget(player, real::FALLEN_ANGEL, qs::FINISHED_PREVIOUS) {
        return;
    }
    let quest = &mut q.list[index];
    let record = &q.players[player].record;
    let step = |s| super::get(record, real::FALLEN_ANGEL, s);
    if step(qs::STEP4) {
        quest.sp.a4q1.has_step4 = true;
        quest.prev = 2;
        quest.state = 3;
    } else if step(qs::STEP3) {
        quest.state = 3;
        quest.prev = 1;
    } else if step(qs::STEP2) {
        quest.state = 2;
        quest.prev = 1;
    }
}

/// Broadcast state 2 on Izual's first combat decision.
pub fn notify_izual_killed(q: &mut Quests) {
    let Some(index) = q.find(int::FALLEN_ANGEL) else { return };
    if !(q.list[index].not_intro && q.list[index].prev < 2) {
        return;
    }
    q.list[index].packet_flags = 0;
    q.set_prev_and_notify(index, 2, true);
}

/// After the spirit speaks, return true when no unit is at a collision distance below five.
pub fn check_izual_near_player(q: &Quests, unit_near: bool) -> bool {
    let Some(index) = q.find(int::FALLEN_ANGEL) else { return false };
    q.list[index].sp.a4q1.talked_to_izual_npc && !unit_near
}

/// Play sound 0x4A for players with JustCompleted.
pub fn play_complete_sound_to_all(q: &mut Quests) {
    for player in q.player_order() {
        if q.qget(player, real::FALLEN_ANGEL, qs::JUST_COMPLETED) {
            q.sound(player, 0x4A);
        }
    }
}
