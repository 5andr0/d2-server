//! A5Q1 Siege on Harrogath. Larzuk (0x1FF) sends players after Shenk the Overseer. Shenk's death
//! credits nearby players and their Act V party members. Larzuk sockets an item as the reward.

use super::quests::handlers;
use super::{Args, Kind, MapAi, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, UnitRef, ev, gossip, guid_add, guid_remove, int, qs, real, spoken_bit, unit, unset_steps};

const LARZUK: i32 = 0x1FF;
const MALAH: i32 = 0x201;
const HARROGATH: i32 = 0x6D;
/// Bloody Foothills, Frigid Highlands and Arreat Plateau levels.
const SIEGE_LEVELS: [i32; 3] = [0x6E, 0x6F, 0x70];
/// Shenk the Overseer's boss ID.
const SHENK_BOSS: i32 = 0x2A;
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 6] = [-1, 0, 1, 2, 3, 4];

/// Shenk kill credit and Larzuk's placement.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub larzuk_talked: bool,
    pub reward_accepted: bool,
    pub shenk_room: Option<u32>,
    /// Larzuk has spawned at the standard.
    pub larzuk_spawned: bool,
    pub larzuk_guid: u32,
    pub map_ai: MapAi,
}

/// Continue with internal quest ID 32.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME]);
    quest.gossip = gossip::A5Q1;
    quest.active = true;
    quest.state = 0;
    quest.real = real::SIEGE;
    quest.status = StatusFilter::Quest;
    quest.init_no = 4;
    quest.seq = SeqFilter::Generic(Some(real::UNKNOWN_DUPLICATE1));
    quest.sp.a5q1 = Data::default();
    quest.kind = Kind::Siege;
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
            if args.target.map_or(true, |t| t.class as i16 as i32 != LARZUK) {
                return;
            }
            if q.list[index].sp.a5q1.larzuk_talked {
                q.list[index].packet_flags = 0;
                q.notify_with(index, 1, notify_player);
                q.list[index].sp.a5q1.larzuk_talked = false;
            }
            if q.list[index].sp.a5q1.reward_accepted {
                q.notify_with(index, 4, notify_player);
                q.list[index].sp.a5q1.reward_accepted = false;
            }
        }
        ev::NPC_MESSAGE => message(q, index, args, _seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Notify players of the siege update.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::SIEGE, int::SIEGE);
}

/// Compute the quest log state for this player.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    if q.qget(player, real::SIEGE, qs::REWARD_AWAITS) || q.qget(player, real::SIEGE, qs::JUST_COMPLETED) {
        return Some(if q.qget(player, real::SIEGE, qs::STEP5) { 4 } else { 3 });
    }
    let quest = &q.list[index];
    if !quest.not_intro || q.qget(player, real::SIEGE, qs::COMPLETED) {
        return Some(0);
    }
    if q.qget(player, real::SIEGE, qs::CANNOT_COMPLETE) {
        return Some(0xC);
    }
    if quest.state >= 5 {
        return Some(0);
    }
    Some(quest.prev)
}

/// Prompt at Larzuk for his initial offer or the socket reward before step 5.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if class != LARZUK {
        return false;
    }
    if q.qget(player, real::SIEGE, qs::REWARD_AWAITS) && !q.qget(player, real::SIEGE, qs::STEP5) {
        return true;
    }
    q.list[index].not_intro && q.list[index].state == 1 && !q.done(player, real::SIEGE)
}

/// Copy the current step to the player's quest record.
fn sync_progress(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::SIEGE) {
        return;
    }
    let step = match (q.list[index].state, q.list[index].prev) {
        (2, _) => qs::STEP2,
        (3, 2) => qs::STEP4,
        (3, _) => qs::STEP3,
        _ => return,
    };
    q.qset(player, real::SIEGE, step);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.old != LARZUK {
        return;
    }
    match args.new as u16 {
        0x4E6D => {
            q.list[index].sp.a5q1.larzuk_talked = true;
            q.list[index].state = 2;
            q.for_players(index, sync_progress);
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x4E7A if q.qget(player, real::SIEGE, qs::REWARD_AWAITS) => {
            q.list[index].sp.a5q1.reward_accepted = true;
            unset_steps(q.rec_mut(player), real::SIEGE);
            q.qset(player, real::SIEGE, qs::STEP5);
            if q.qget(player, real::SIEGE, qs::JUST_COMPLETED) && q.list[index].state != 5 {
                q.list[index].state = 5;
                q.sequence_filter(index);
                q.notify_with(index, 0xD, notify_player);
            }
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if q.qget(player, real::SIEGE, qs::REWARD_AWAITS) {
        if !q.qget(player, real::SIEGE, qs::STEP5) {
            q.add_gossip(index, class, 3);
        }
        return;
    }
    let quest = &q.list[index];
    let just_completed = q.qget(player, real::SIEGE, qs::JUST_COMPLETED);
    if q.qget(player, real::SIEGE, qs::COMPLETED) || !(quest.state < 4 || just_completed) || !quest.not_intro {
        return;
    }
    let Some(&line) = STATE_MESSAGES.get(quest.state as usize) else { return };
    if (0..8).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Resolve Shenk's death.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    if !q.list[index].not_intro {
        return;
    }
    let Some(room) = args.target.and_then(|t| t.room) else { return };
    q.list[index].sp.a5q1.shenk_room = Some(room);
    let order = q.player_order();
    for &player in &order {
        let Some(own) = q.players[player].room else { continue };
        if q.qget(player, real::SIEGE, qs::COMPLETED) {
            continue;
        }
        // For witnesses in another room, check adjacency from the player's side.
        if own == room || q.adjacent_rooms.get(&own).is_some_and(|near| near.contains(&room)) {
            q.qset(player, real::SIEGE, qs::REWARD_AWAITS);
            q.qset(player, real::SIEGE, qs::JUST_COMPLETED);
        }
    }
    for &player in &order {
        // Share completion with eligible party members.
        let party = q.players[player].party;
        if !q.qget(player, real::SIEGE, qs::JUST_COMPLETED) || party == u16::MAX {
            continue;
        }
        for member in q.party_members(party) {
            if q.done(member, real::SIEGE) || q.qget(member, real::SIEGE, qs::JUST_COMPLETED) {
                continue;
            }
            if q.players[member].room.is_none() || q.player_act(member) != Some(4) {
                continue;
            }
            q.qset(member, real::SIEGE, qs::REWARD_AWAITS);
            q.qset(member, real::SIEGE, qs::JUST_COMPLETED);
        }
    }
    for &player in &order {
        // Mark players who can no longer finish in this game.
        if !q.done(player, real::SIEGE) && !q.qget(player, real::SIEGE, qs::JUST_COMPLETED) {
            q.qset(player, real::SIEGE, qs::CANNOT_COMPLETE);
            q.send_quest_state_packet(player, int::SIEGE, 0);
        }
    }
    for &player in &order {
        // Play the completion sound for eligible players.
        if q.qget(player, real::SIEGE, qs::JUST_COMPLETED) {
            q.sound(player, 0x50);
        }
    }
    q.set_game_flag(real::SIEGE, qs::JUST_COMPLETED);
    q.notify_players_about_event(0xF);
    if q.list[index].prev >= 3 {
        return;
    }
    q.notify_with(index, 3, notify_player);
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if SIEGE_LEVELS.contains(&args.new) {
        if q.list[index].not_intro && matches!(q.list[index].state, 1 | 2) {
            q.list[index].state = 3;
            q.for_players(index, sync_progress);
        }
        return;
    }
    if args.old != HARROGATH {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    if q.done(player, real::SIEGE) {
        return;
    }
    q.list[index].state = 3;
    if q.list[index].prev == 0 {
        q.notify_with(index, 1, notify_player);
    }
    q.for_players(index, sync_progress);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let r = real::SIEGE;
    if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS) || q.qget(player, r, qs::REWARD_AWAITS) {
        q.list[index].prev = 5;
        return;
    }
    let (state, prev) = if q.qget(player, r, qs::STEP4) {
        (3, 2)
    } else if q.qget(player, r, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, r, qs::STEP2) {
        (2, 1)
    } else {
        // Check whether the player already spoke with Malah.
        let spoken = q.players[player].spoken >> spoken_bit(MALAH) & 1 != 0;
        if spoken && q.list[index].state == 0 && q.list[index].not_intro {
            q.list[index].state = 1;
        }
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Mark the socket reward claimed and clear RewardAwaits.
pub fn claim_reward(q: &mut Quests, player: usize) {
    q.qset(player, real::SIEGE, qs::COMPLETED);
    q.qunset(player, real::SIEGE, qs::REWARD_AWAITS);
}

/// Notify players once when Shenk takes an AI turn. Kill credit is handled separately.
pub fn on_overseer_death(q: &mut Quests, boss_no: i32) {
    let Some(index) = q.find(int::SIEGE) else { return };
    if !(q.list[index].not_intro && q.list[index].prev < 2) || boss_no != SHENK_BOSS {
        return;
    }
    q.notify_with(index, 2, notify_player);
}

fn transfer_map_ai(q: &mut Quests, index: usize, unit: UnitRef) {
    q.list[index].sp.a5q1.map_ai.transfer(unit, &mut q.requests);
}

/// Place Larzuk by the standard with his preset map AI. Search with size 2, mask 0x100 and distance
/// 0x10, then spawn within radius 5.
pub fn init_larzuk_standard(q: &mut Quests, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::SIEGE) else { return };
    if q.list[index].sp.a5q1.larzuk_spawned {
        return;
    }
    let larzuk = Spawn::MonsterAt { class: LARZUK, room, x, y, mode: 1, radius: 5, flags: 0 };
    let Some(larzuk) = q.spawn(Spawn::Found { size: 2, mask: 0x100, distance: 0x10, inner: Box::new(larzuk) }, seeds) else { return };
    let data = &mut q.list[index].sp.a5q1;
    data.larzuk_spawned = true;
    data.larzuk_guid = larzuk.guid;
    q.request(Request::InitFlags { unit: larzuk.unit() });
    transfer_map_ai(q, index, larzuk.unit());
}

/// Register Larzuk's preset map AI when it includes a position.
pub fn on_preset_object_load(q: &mut Quests, positions: Vec<(i32, i32, i32)>) {
    let Some(index) = q.find(int::SIEGE) else { return };
    q.list[index].sp.a5q1.map_ai.load(positions);
    let data = &q.list[index].sp.a5q1;
    if !data.larzuk_spawned {
        return;
    }
    let guid = data.larzuk_guid;
    if q.unit(unit::MONSTER, guid).is_some() {
        transfer_map_ai(q, index, UnitRef { unit_type: unit::MONSTER, guid });
    }
}
