//! A1Q3 Tools of the Trade. Charsi (0x9A) asks for the Horadric Malus. Players of level 8 or higher
//! can take it from object 0x6C. Returning it unlocks an imbue and shares completion with
//! party members who meet the level requirement.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, code, ev, get, gossip, guid_add, guid_remove, int, qs, real, unit};

const CHARSI: i32 = 0x9A;
const MALUS_OBJECT: i32 = 0x6C;
/// `'hdm '`.
pub const MALUS: u32 = code(b"hdm ");

/// Malus availability and Charsi's reward state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub guids: Vec<u32>,
    pub item_count: i32,
    pub malus_taken: u8,
    pub malus_mode: u8,
    pub malus_guid: u32,
    pub charsi_notified: bool,
    pub accepted: bool,
    pub sequence_ready: bool,
    pub party_has_malus: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[
        ev::LEVEL_CHANGE,
        ev::PLAYER_LEFT,
        ev::ITEM_DISCONNECT,
        ev::JOINED_GAME,
        ev::ITEM_PICKED_UP,
        ev::ITEM_EVENT,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::NPC_DEACTIVATE,
        ev::STARTED_GAME,
    ]);
    quest.seq = SeqFilter::Quest;
    quest.gossip = gossip::A1Q3;
    quest.active = true;
    quest.real = real::TOOLS;
    quest.state = 0;
    quest.status = StatusFilter::Quest;
    quest.init_no = 5;
    quest.kind = Kind::Tools;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::PLAYER_LEFT => {
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].sp.a1q3.guids, guid);
        }
        ev::ITEM_DISCONNECT => dropped_with_item(q, index),
        ev::JOINED_GAME => joined_game(q, index, args),
        ev::ITEM_PICKED_UP => picked_up(q, index, args),
        ev::ITEM_EVENT => item_event(q, index),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Copy the current step to the player's quest record.
fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::TOOLS) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::TOOLS, qs::STEP2),
        3 | 4 => q.qset(player, real::TOOLS, qs::STEP3),
        _ => {}
    }
}

fn sync_all(q: &mut Quests, index: usize) {
    for player in q.player_order() {
        sync(q, index, player);
    }
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if args.target.is_none_or(|t| t.class != CHARSI) {
        return;
    }
    if q.list[index].sp.a1q3.charsi_notified {
        sync_all(q, index);
        q.notify(index, 0, 1, true);
        q.list[index].sp.a1q3.charsi_notified = false;
        return;
    }
    if !q.list[index].sp.a1q3.accepted {
        return;
    }
    q.notify(index, 0, 0xD, true);
    q.list[index].sp.a1q3.accepted = false;
}

/// The level requirement applies to party members in any act.
fn auto_complete(q: &mut Quests, member: usize) {
    if q.done(member, real::TOOLS) || q.players[member].char_level < 8 {
        return;
    }
    q.qset(member, real::TOOLS, qs::JUST_COMPLETED);
    q.qset(member, real::TOOLS, qs::REWARD_AWAITS);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    if args.old != CHARSI {
        return;
    }
    let Some(player) = args.player else { return };
    let has_malus = q.has_item(player, MALUS);
    match args.new {
        0xA3 => {
            if q.qget(player, real::TOOLS, qs::COMPLETED) {
                return;
            }
            let guid = q.arg_guid(args);
            guid_add(&mut q.list[index].sp.a1q3.guids, guid);
            if has_malus {
                q.qset(player, real::TOOLS, qs::JUST_COMPLETED);
                q.qset(player, real::TOOLS, qs::REWARD_AWAITS);
                q.send_quest_info(player);
                q.remove_item(player, MALUS);
                q.list[index].sp.a1q3.item_count -= 1;
                let party = q.players[player].party;
                if party != u16::MAX {
                    for member in q.party_members(party) {
                        auto_complete(q, member);
                    }
                }
                if q.list[index].not_intro {
                    if q.list[index].state == 4 {
                        q.list[index].state = 5;
                        q.list[index].sp.a1q3.accepted = true;
                        q.set_game_flag(real::TOOLS, qs::JUST_COMPLETED);
                        q.sequence_filter(index);
                    } else if q.list[index].sp.a1q3.sequence_ready {
                        // Continue the sequence with Sisters to the Slaughter.
                        if let Some(next) = q.find(int::ANDARIEL) {
                            q.sequence_filter(next);
                        }
                    }
                }
            }
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x92 => {
            q.list[index].state = 2;
            q.list[index].sp.a1q3.charsi_notified = true;
            q.send_npc_gossip(player, args.target, seeds);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let just = q.qget(player, real::TOOLS, qs::JUST_COMPLETED);
    let completed = q.qget(player, real::TOOLS, qs::COMPLETED);
    if completed && !just {
        return;
    }
    if q.has_item(player, MALUS) {
        if q.players[player].char_level >= 8 && !q.qget(player, real::TOOLS, qs::COMPLETED) {
            q.add_gossip(index, class, 3);
        }
    } else if !completed {
        let state = q.list[index].state;
        const TABLE: [i32; 6] = [-1, 0, 1, 2, 3, 4];
        if state != 0 && state != 4 {
            match TABLE.get(state as usize) {
                Some(&table) if table != -1 => q.add_gossip(index, class, table as usize),
                Some(_) => {}
                None => q.note("A1Q3 activation table read past its six entries"),
            }
        }
    }
}

/// Consume Charsi's imbue reward.
pub fn deactivate(q: &mut Quests, player: usize) {
    q.qset(player, real::TOOLS, qs::COMPLETED);
    q.qunset(player, real::TOOLS, qs::REWARD_AWAITS);
    if q.qget(player, real::TOOLS, qs::FINISHED_PREVIOUS) {
        return;
    }
    if let Some(index) = q.find(int::TOOLS) {
        q.list[index].active = false;
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if !q.list[index].not_intro {
        q.list[index].clear(ev::LEVEL_CHANGE);
        return;
    }
    if !(args.old == 1 && q.list[index].state == 2) {
        return;
    }
    let Some(player) = args.player else { return };
    if q.done(player, q.list[index].real) {
        return;
    }
    if q.list[index].prev != 1 {
        q.notify(index, 0, 1, true);
    }
    q.list[index].state = 3;
    sync_all(q, index);
    q.list[index].clear(ev::LEVEL_CHANGE);
}

/// Reset the Malus stand when the last copy disappears.
fn malus_handler(q: &mut Quests, index: usize) -> bool {
    if !q.list[index].not_intro {
        return false;
    }
    q.list[index].sp.a1q3.malus_mode = 0;
    if q.list[index].sp.a1q3.malus_taken == 0 {
        return false;
    }
    q.list[index].state = 3;
    q.notify(index, 1, 1, true);
    if q.list[index].sp.a1q3.malus_taken != 1 {
        return true;
    }
    let guid = q.list[index].sp.a1q3.malus_guid;
    match q.unit(unit::OBJECT, guid) {
        Some(malus) if malus.class == MALUS_OBJECT => q.request(Request::SetMode { unit: malus.unit(), mode: 0 }),
        _ => q.list[index].sp.a1q3.malus_taken = 0,
    }
    true
}

/// Record the first pickup and play its sound only once.
fn picked_up(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if !q.qget(player, real::TOOLS, qs::STEP6) {
        q.qset(player, real::TOOLS, qs::STEP6);
        q.sound(player, 0x24);
    }
    q.notify(index, 0, 2, true);
}

/// Count a joining player's Malus and restore the display for the first copy.
fn joined_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if !(q.has_item(player, MALUS) && q.list[index].not_intro && q.list[index].state != 5) {
        return;
    }
    let data = &mut q.list[index].sp.a1q3;
    data.item_count += 1;
    if data.item_count == 1 && data.malus_taken != 0 && data.malus_mode == 2 {
        q.list[index].prev = 2;
    }
}

/// Signal the loss of the last carried Malus.
fn dropped_with_item(q: &mut Quests, index: usize) {
    if !(q.list[index].not_intro && q.list[index].state != 5) {
        return;
    }
    let data = &mut q.list[index].sp.a1q3;
    data.item_count -= 1;
    if data.item_count == 0 && data.malus_taken != 0 && data.malus_mode == 2 {
        q.notify(index, 0, 3, true);
    }
}

/// Reset the stand after removing the last copy from play.
fn item_event(q: &mut Quests, index: usize) {
    if !q.list[index].not_intro {
        return;
    }
    let data = &mut q.list[index].sp.a1q3;
    data.item_count -= 1;
    if data.item_count == 0 && data.malus_mode == 2 {
        malus_handler(q, index);
    }
}

/// Try to take the Malus. The operation returns false even after a drop.
pub fn use_malus(q: &mut Quests, player: usize, object: Target, seeds: &mut dyn Seeds) -> bool {
    let Some(index) = q.find(int::TOOLS) else { return false };
    if !q.list[index].not_intro {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
        q.sound(player, 0x13);
        return false;
    }
    if object.mode != 0 || q.done(player, real::TOOLS) {
        return false;
    }
    if q.players[player].char_level < 8 {
        q.sound(player, 0x13);
        return false;
    }
    // Drop the Malus at the stand.
    let drop = q.spawn(Spawn::ItemDrop { at: object.unit(), code: MALUS, level: -1, quality: 2 }, seeds);
    if drop.is_some() {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
        let data = &mut q.list[index].sp.a1q3;
        data.malus_taken = 1;
        data.malus_mode = 2;
        data.item_count += 1;
        data.malus_guid = object.guid;
        if q.list[index].state != 4 {
            q.list[index].state = 4;
            sync_all(q, index);
        }
        if q.list[index].prev != 1 {
            q.notify(index, 0, 1, false);
        }
    }
    false
}

/// Whether Charsi has quest dialogue for the player.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if class != CHARSI || q.qget(player, real::TOOLS, qs::COMPLETED) {
        return false;
    }
    if q.list[index].state == 1 && !q.qget(player, real::TOOLS, qs::REWARD_AWAITS) {
        return true;
    }
    q.players[player].char_level >= 8 && q.has_item(player, MALUS)
}

/// Check the party for a carried Malus.
fn party_has_malus(q: &mut Quests, index: usize, player: usize) -> bool {
    if q.has_item(player, MALUS) {
        return true;
    }
    let party = q.players[player].party;
    if party == u16::MAX {
        return false;
    }
    let any = q.party_members(party).into_iter().any(|member| q.has_item(member, MALUS));
    q.list[index].sp.a1q3.party_has_malus = any;
    any
}

/// Compute the quest log state for this player.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    let record = *q.rec(player);
    if get(&record, real::TOOLS, qs::REWARD_AWAITS) {
        return Some(0xA);
    }
    if party_has_malus(q, index, player) {
        if !get(&record, real::TOOLS, qs::COMPLETED) {
            return Some(2);
        }
        return Some(0);
    }
    let quest = &q.list[index];
    if !quest.not_intro {
        return Some(0);
    }
    if get(&record, real::TOOLS, qs::JUST_COMPLETED) {
        return Some(if get(&record, real::TOOLS, qs::REWARD_AWAITS) { 0xA } else { 0xD });
    }
    if get(&record, real::TOOLS, qs::CANNOT_COMPLETE) {
        return Some(0xC);
    }
    if quest.state < 5 {
        return Some(quest.prev);
    }
    if q.game_flag(real::TOOLS, qs::JUST_COMPLETED) {
        return Some(if q.players[player].char_level < 8 { 4 } else { 0xC });
    }
    Some(0)
}

/// Continue with Sisters to the Slaughter when appropriate.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state == 0 && quest.not_intro {
        quest.state = 1;
        return true;
    }
    if quest.state == 5 || !quest.not_intro {
        return q.chain(int::TOOLS, Some(int::ANDARIEL));
    }
    true
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.has_item(player, MALUS) {
        q.list[index].sp.a1q3.item_count += 1;
        q.list[index].sp.a1q3.sequence_ready = true;
    }
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::FINISHED_PREVIOUS) {
        return;
    }
    if q.qget(player, real::TOOLS, qs::STEP2) {
        q.list[index].prev = 1;
        q.list[index].state = 2;
    } else if q.qget(player, real::TOOLS, qs::STEP3) {
        q.list[index].state = 3;
        q.list[index].prev = 1;
    }
}
