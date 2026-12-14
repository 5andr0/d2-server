//! A5Q4 Betrayal of Harrogath. Anya (0x200) sends players after Nihlathak and opens a portal to his
//! temple. His death credits nearby players and their Act V party members.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, ev, gossip, guid_remove, int, qs, real};

const ANYA_TOWN: i32 = 0x200;
const HARROGATH: i32 = 0x6D;
const NIHLATHAKS_TEMPLE: i32 = 0x79;
/// Level used to look up the Halls of Pain waypoint.
pub const HALLS_OF_PAIN: i32 = 0x7B;
/// Red portal object.
const PORTAL_CLASS: i32 = 0x3C;
/// [`TimerFn::Quest`] tag for Nihlathak's speech.
pub const TIMER_SPEAK: u8 = 0;

/// Temple portal access and Nihlathak kill credit.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub guids: Vec<u32>,
    pub speak_timer_added: bool,
    pub accepted: bool,
    pub notified_completion: bool,
    pub portal_spawned: bool,
    /// The quest is unintroduced and the Halls of Pain waypoint is missing.
    pub halls_of_pain_waypoint: bool,
    /// Room where Nihlathak died.
    pub kill_room: Option<u32>,
}

/// Continue with Rite of Passage using internal ID 35.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME]);
    quest.gossip = gossip::A5Q4;
    quest.active = true;
    quest.state = 0;
    quest.real = real::BETRAYAL;
    quest.status = StatusFilter::Quest;
    quest.init_no = 4;
    quest.seq = SeqFilter::Quest;
    quest.sp.a5q4 = Data::default();
    quest.kind = Kind::Betrayal;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
            guid_remove(&mut q.list[index].sp.a5q4.guids, guid);
        }
        ev::LEVEL_CHANGE => {
            // Update quest progress when the player changes areas.
            if args.old == HARROGATH && q.list[index].state == 2 {
                q.list[index].state = 3;
                q.for_players(index, update_step);
            }
            if args.new == NIHLATHAKS_TEMPLE && q.list[index].prev == 1 {
                q.notify_with(index, 2, notify_player);
                q.list[index].sp.a5q4.accepted = false;
            }
        }
        ev::MONSTER_KILLED => monster_killed(q, index, args),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            let Some(anya) = args.target.filter(|t| t.class as i16 as i32 == ANYA_TOWN) else { return };
            if q.list[index].sp.a5q4.accepted {
                q.notify_with(index, 1, notify_player);
                q.list[index].sp.a5q4.accepted = false;
            }
            let data = &q.list[index].sp.a5q4;
            if data.notified_completion && !data.portal_spawned {
                spawn_temple_portal(q, index, anya, seeds);
            }
        }
        ev::NPC_MESSAGE => message(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args, seeds),
        _ => {}
    }
}

/// Send a quest update to the player.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::BETRAYAL, int::BETRAYAL);
}

/// Compute the quest log state for this player.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    let r = real::BETRAYAL;
    if q.qget(player, r, qs::COMPLETED) {
        return Some(0);
    }
    if !q.qget(player, r, qs::REWARD_AWAITS) && !q.qget(player, r, qs::JUST_COMPLETED) {
        let quest = &q.list[index];
        if !quest.not_intro {
            return Some(0);
        }
        if q.qget(player, r, qs::CANNOT_COMPLETE) {
            return Some(0xC);
        }
        return Some(if quest.state >= 4 { 0 } else { quest.prev });
    }
    Some(if q.qget(player, r, qs::STEP4) { 5 } else { 4 })
}

/// Prompt at Anya after her rescue or after Nihlathak's death before step 4.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if class != ANYA_TOWN {
        return false;
    }
    let r = real::BETRAYAL;
    if q.list[index].state == 1 {
        let freed = q.qget(player, real::PRISON_OF_ICE, qs::COMPLETED) || q.qget(player, real::PRISON_OF_ICE, qs::REWARD_AWAITS);
        freed && !q.qget(player, r, qs::COMPLETED) && !q.qget(player, r, qs::REWARD_AWAITS)
    } else {
        q.qget(player, r, qs::JUST_COMPLETED) && !q.qget(player, r, qs::STEP4)
    }
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state < 4 && quest.not_intro {
        if quest.state == 0 {
            quest.state = 1;
        }
        return true;
    }
    q.chain(int::BETRAYAL, Some(real::SIEGE))
}

fn anya_freed(q: &Quests, player: usize) -> bool {
    q.qget(player, real::PRISON_OF_ICE, qs::COMPLETED) || q.qget(player, real::PRISON_OF_ICE, qs::REWARD_AWAITS)
}

/// Copy the current step to the player's quest record.
fn update_step(q: &mut Quests, index: usize, player: usize) {
    if !anya_freed(q, player) || q.done(player, real::BETRAYAL) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::BETRAYAL, qs::STEP2),
        3 => q.qset(player, real::BETRAYAL, qs::STEP3),
        _ => {}
    }
}

/// Place the red portal (0x3C) to Nihlathak's Temple ten subtiles east and five south of the unit.
fn spawn_temple_portal(q: &mut Quests, index: usize, unit: Target, seeds: &mut dyn Seeds) -> bool {
    if q.list[index].sp.a5q4.portal_spawned {
        return false;
    }
    let spawn = Spawn::Portal { class: PORTAL_CLASS, room: unit.room, x: unit.x + 10, y: unit.y + 5, level: NIHLATHAKS_TEMPLE, mode: 0 };
    if q.spawn_now(&spawn, seeds).is_none() {
        return false;
    }
    let data = &mut q.list[index].sp.a5q4;
    data.portal_spawned = true;
    data.notified_completion = false;
    true
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if args.old != ANYA_TOWN {
        return;
    }
    match args.new as u16 {
        0x4EA9 => {
            if q.list[index].not_intro {
                q.list[index].state = 2;
                let data = &mut q.list[index].sp.a5q4;
                data.accepted = true;
                data.notified_completion = true;
                q.for_players(index, update_step);
            }
        }
        0x4EB4 => {
            let prev = q.list[index].prev;
            q.notify_with(index, prev, notify_player);
            q.qset(player, real::BETRAYAL, qs::STEP4);
            let finish = q.qget(player, real::BETRAYAL, qs::JUST_COMPLETED) || (!q.list[index].not_intro && q.qget(player, real::BETRAYAL, qs::REWARD_AWAITS));
            if finish {
                q.list[index].state = 5;
                q.sequence_filter(index);
            }
        }
        _ => {}
    }
}

/// States 0..=5 select dialogue lines -1 and 0..=4.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let r = real::BETRAYAL;
    let completed = q.qget(player, r, qs::COMPLETED);
    let just_completed = q.qget(player, r, qs::JUST_COMPLETED);
    let class = args.target.map_or(-1, |t| t.class);
    if !anya_freed(q, player) {
        return;
    }
    if class == ANYA_TOWN && q.list[index].state == 1 {
        if !q.qget(player, r, qs::REWARD_AWAITS) && !q.qget(player, r, qs::COMPLETED) {
            q.add_gossip(index, ANYA_TOWN, 0);
        }
        return;
    }
    if q.qget(player, r, qs::REWARD_AWAITS) {
        let line = if q.qget(player, r, qs::STEP4) { 4 } else { 3 };
        q.add_gossip(index, class, line);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 4);
        return;
    }
    let quest = &q.list[index];
    if completed || !(quest.state < 4 || just_completed) || !quest.not_intro {
        return;
    }
    let line: i64 = match quest.state {
        0 => -1,
        state @ 1..=5 => i64::from(state) - 1,
        _ => return,
    };
    if (0..8).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Mark players who can no longer finish in this game.
fn set_cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.done(player, real::BETRAYAL) || q.qget(player, real::BETRAYAL, qs::JUST_COMPLETED) {
        return;
    }
    q.qset(player, real::BETRAYAL, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::BETRAYAL, 0);
}

/// Credit players who freed Anya and are in or next to the kill room.
fn check_near_nihlathak(q: &mut Quests, index: usize, player: usize) {
    let Some(own) = q.players[player].room else { return };
    let r = real::BETRAYAL;
    if q.qget(player, r, qs::CANNOT_COMPLETE) || q.qget(player, r, qs::COMPLETED) {
        return;
    }
    let Some(room) = q.list[index].sp.a5q4.kill_room else { return };
    // Room links can be directional. Check the rooms visible from the witness.
    if own != room && !q.adjacent_rooms.get(&own).is_some_and(|near| near.contains(&room)) {
        return;
    }
    if !anya_freed(q, player) || q.qget(player, r, qs::REWARD_AWAITS) {
        return;
    }
    q.qset(player, r, qs::REWARD_AWAITS);
    q.qset(player, r, qs::JUST_COMPLETED);
}

/// Resolve the death of the tracked Nihlathak.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    if !q.list[index].not_intro {
        return;
    }
    let Some(room) = args.target.and_then(|t| t.room) else { return };
    q.list[index].sp.a5q4.kill_room = Some(room);
    q.for_players(index, check_near_nihlathak);
    let r = real::BETRAYAL;
    for p in q.player_order() {
        // Share completion with eligible party members.
        let party = q.players[p].party;
        if !q.qget(p, r, qs::JUST_COMPLETED) || party == u16::MAX {
            continue;
        }
        for member in q.party_members(party) {
            if q.qget(member, r, qs::COMPLETED) || q.qget(member, r, qs::CANNOT_COMPLETE) || q.qget(member, r, qs::REWARD_AWAITS) || q.qget(member, r, qs::JUST_COMPLETED) {
                continue;
            }
            if q.player_act(member) != Some(4) || !anya_freed(q, member) {
                continue;
            }
            q.qset(member, r, qs::REWARD_AWAITS);
            q.qset(member, r, qs::JUST_COMPLETED);
        }
    }
    q.for_players(index, set_cannot_complete);
    for p in q.player_order() {
        // Play the completion sound for eligible players.
        if q.qget(p, r, qs::JUST_COMPLETED) {
            q.sound(p, 0x52);
        }
    }
    q.set_game_flag(r, qs::JUST_COMPLETED);
    q.notify_players_about_event(0x11);
    q.list[index].state = 4;
    if q.list[index].sp.a5q4.speak_timer_added {
        return;
    }
    q.list[index].sp.a5q4.speak_timer_added = true;
    q.add_timer(int::BETRAYAL, TimerFn::Quest(TIMER_SPEAK), 8);
}

/// Run the speech update once after eight quest ticks.
pub fn timer(q: &mut Quests, index: usize, _tag: u8, _seeds: &mut dyn Seeds) -> bool {
    if q.list[index].prev != 4 {
        q.notify_with(index, 4, notify_player);
    }
    q.list[index].sp.a5q4.speak_timer_added = false;
    true
}

/// Restore progress using the Halls of Pain waypoint for this difficulty.
fn started_game(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if !q.list[index].not_intro {
        q.list[index].state = 5;
        let client = q.players[player].client;
        if !seeds.has_waypoint(client, HALLS_OF_PAIN) {
            q.list[index].sp.a5q4.halls_of_pain_waypoint = true;
        }
        return;
    }
    let r = real::BETRAYAL;
    if q.qget(player, r, qs::REWARD_AWAITS) {
        return;
    }
    // Preserve the packet flags for this broadcast.
    if q.qget(player, r, qs::STEP3) {
        q.list[index].sp.a5q4.notified_completion = true;
        q.set_prev_and_notify(index, 2, true);
        q.list[index].state = 3;
    } else if q.qget(player, r, qs::STEP2) {
        q.list[index].sp.a5q4.notified_completion = true;
        q.set_prev_and_notify(index, 1, true);
        q.list[index].state = 2;
    }
}

/// Claim the reward through the quest item menu.
pub fn claim_reward(q: &mut Quests, player: usize) {
    q.qset(player, real::BETRAYAL, qs::COMPLETED);
    q.qunset(player, real::BETRAYAL, qs::REWARD_AWAITS);
}

/// Schedule event 7 after 12 frames once Anya sends the player on the quest.
pub fn set_anya_timer_event(q: &mut Quests, unit: Target) {
    let Some(index) = q.find(int::BETRAYAL) else { return };
    if q.list[index].sp.a5q4.notified_completion {
        q.request(super::Request::SetEvent { unit: unit.unit(), event: 7, delay: 0xC });
    }
}

/// Retry the temple portal every 12 frames on Anya's event 7.
pub fn spawn_portal_timer(q: &mut Quests, unit: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::BETRAYAL) else { return };
    if !q.list[index].sp.a5q4.notified_completion {
        return;
    }
    if spawn_temple_portal(q, index, unit, seeds) {
        return;
    }
    q.request(super::Request::SetEvent { unit: unit.unit(), event: 7, delay: 0xC });
}

/// Process Nihlathak's AI update.
pub fn on_nihlathak_ai(q: &mut Quests) {
    let Some(index) = q.find(int::BETRAYAL) else { return };
    if q.list[index].not_intro && q.list[index].prev < 3 {
        q.notify_with(index, 3, notify_player);
    }
}

/// Before introduction, Anya opens the temple portal once in Act V for players without the Halls of
/// Pain waypoint.
pub fn npc_spawn_portal_in_act5(q: &mut Quests, unit: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::BETRAYAL) else { return };
    if !q.list[index].sp.a5q4.halls_of_pain_waypoint {
        return;
    }
    if q.room_level(unit.room).map(super::act_of_level) != Some(4) {
        return;
    }
    let spawn = Spawn::Portal { class: PORTAL_CLASS, room: unit.room, x: unit.x + 10, y: unit.y + 5, level: NIHLATHAKS_TEMPLE, mode: 0 };
    if q.spawn_now(&spawn, seeds).is_some() {
        q.list[index].sp.a5q4.halls_of_pain_waypoint = false;
    }
}
