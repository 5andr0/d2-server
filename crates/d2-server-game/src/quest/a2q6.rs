//! A2Q6 The Seven Tombs. Inserting the Horadric Staff into the Orifice opens Duriel's chamber.
//! After Duriel dies, Tyrael opens a portal home. Jerhyn sends the players to Meshif, who closes
//! the quest and sails to Act III.

use super::quests::handlers;
use super::request::unit;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, UnitRef, code, ev, gossip, guid_add, int, qs, real};

const LUT_GHOLEIN: i32 = 0x28;
const CANYON_OF_THE_MAGI: i32 = 0x2E;
const DURIELS_LAIR: i32 = 0x49;
/// First of Tal Rasha's seven tombs.
const TAL_RASHAS_TOMB_1: i32 = 0x42;
const TYRAEL: i32 = 0xFB;
const JERHYN: i32 = 0xC9;
const MESHIF: i32 = 0xD2;
const ATMA: i32 = 0xB0;
const WARRIV: i32 = 0xAF;
const DROGNAN: i32 = 0xB1;
const LYSANDER: i32 = 0xCA;
const CAIN: i32 = 0xF4;
const FARA: i32 = 0xB2;
/// Portal classes in tomb order.
const FALSE_TOMB_PORTALS: [u32; 7] = [0x139, 0x138, 0x134, 0x136, 0x137, 0x135, 0x133];
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 6] = [-1, 0, 1, 2, 3, 4];

/// Tomb selection, chamber access and Tyrael's portal state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub field_0: bool,
    pub tomb_entered: bool,
    pub portal_timer_armed: bool,
    pub orifice_present: bool,
    pub tyrael_present: bool,
    pub chamber_present: bool,
    pub jerhyn_spoke_flag: bool,
    pub tyrael_portal_flag: bool,
    pub dragoneye_spoken_flag: bool,
    pub portal_created: bool,
    pub state_resume_flag: bool,
    pub field_0d: bool,
    pub staff_inserted: bool,
    pub tyrael_portal_spawn_lock: bool,
    pub izual_location_set: bool,
    pub status_code: u8,
    pub duriel_state: u8,
    pub orifice: Option<Target>,
    pub chamber_guid: Option<u32>,
    /// Mode 1 frame count for the chamber seal.
    pub chamber_frames: u32,
    pub tyrael_guid: Option<u32>,
    /// Mode 1 frame count for Tyrael's door.
    pub tyrael_frames: u32,
    /// Staff tomb level, zero until read.
    pub staff_tomb_level: i32,
    pub false_tomb_ring_init: bool,
    pub false_tomb_ring_index: usize,
    pub false_tomb_portals: [u32; 6],
    pub portal_spawn_in_progress: bool,
    pub completed_player_joined: bool,
    pub duriel_kill_room: Option<u32>,
    pub tyrael_anchor: Option<u32>,
    pub tyrael_spot_occupied: bool,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[
        ev::LEVEL_CHANGE,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::PLAYER_LEFT,
        ev::NPC_DEACTIVATE,
        ev::STARTED_GAME,
        ev::JOINED_GAME,
        ev::MONSTER_KILLED,
    ]);
    quest.gossip = gossip::A2Q6;
    quest.active = true;
    quest.state = 0;
    quest.real = real::TOMBS;
    quest.status = StatusFilter::Quest;
    quest.init_no = 4;
    quest.seq = SeqFilter::Quest;
    quest.sp.a2q6 = Data::default();
    quest.kind = Kind::Tombs;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => {
            if let Some(player) = args.player {
                q.qunset(player, real::STAFF, qs::STEP9);
            }
        }
        _ => {}
    }
}

/// Broadcast the previous state with the completion notifier.
fn broadcast(q: &mut Quests, index: usize, prev: u8, execute: bool) {
    q.list[index].packet_flags = 0;
    q.set_prev_and_notify(index, prev, execute);
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if args.target.is_some() && class == TYRAEL {
        if q.list[index].sp.a2q6.duriel_state == 2 {
            q.add_gossip(index, TYRAEL, 2);
        }
        return;
    }
    if q.qget(player, real::TOMBS, qs::JUST_COMPLETED) {
        let step = match class {
            ATMA => Some(qs::STEP6),
            WARRIV => Some(qs::STEP7),
            DROGNAN => Some(qs::STEP8),
            LYSANDER => Some(qs::STEP9),
            CAIN => Some(qs::STEP10),
            FARA => Some(qs::STEP11),
            _ => None,
        };
        if let Some(step) = step
            && !q.qget(player, real::TOMBS, step)
        {
            q.add_gossip(index, class, 6);
            return;
        }
    }
    let line;
    if q.qget(player, real::TOMBS, qs::STEP3) {
        line = 3;
    } else {
        if q.qget(player, real::TOMBS, qs::STEP4) {
            q.add_gossip(index, class, if class == MESHIF { 5 } else { 4 });
            return;
        }
        if q.has_participated(index, player) {
            q.add_gossip(index, class, 4);
            return;
        }
        let state = q.list[index].state;
        if state == 0 {
            return;
        }
        let completed = q.qget(player, real::TOMBS, qs::COMPLETED);
        let just = q.qget(player, real::TOMBS, qs::JUST_COMPLETED);
        if (completed && !just) || (state >= 4 && !just) {
            return;
        }
        let Some(&message) = STATE_MESSAGES.get(state as usize) else {
            q.note("Quest14Callback00NpcActivate state beyond gdwQ12QuestStateMessages");
            return;
        };
        if message == 1 && class == DROGNAN {
            if q.game_flag(real::ARCANE, qs::JUST_COMPLETED) {
                return;
            }
        } else if !(0..8).contains(&message) {
            return;
        }
        line = message as usize;
    }
    q.add_gossip(index, class, line);
}

/// Send the Seven Tombs update to the player.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::TOMBS, int::TOMBS);
}

/// Synchronize the player's quest step.
fn update_record_step(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::TOMBS, qs::COMPLETED) {
        return;
    }
    if q.find(int::TOMBS).is_some_and(|tombs| q.list[tombs].state >= 2) {
        q.qset(player, real::TOMBS, qs::STEP2);
    }
}

/// Play the completion sound for eligible players.
pub fn play_completion_sound_all(q: &mut Quests) {
    for player in q.player_order() {
        if q.qget(player, real::TOMBS, qs::JUST_COMPLETED) {
            q.sound(player, 0x36);
        }
    }
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    let class = args.target.map_or(-1, |t| t.class) as i16 as i32;
    if class == TYRAEL {
        if q.list[index].sp.a2q6.tyrael_portal_flag {
            q.notify_with(index, 4, notify_player);
            q.list[index].sp.a2q6.tyrael_portal_flag = false;
            q.list[index].clear(ev::NPC_DEACTIVATE);
        }
    } else if class == JERHYN {
        if q.list[index].sp.a2q6.jerhyn_spoke_flag {
            q.notify_with(index, 1, notify_player);
            q.list[index].sp.a2q6.jerhyn_spoke_flag = false;
        } else {
            if !q.list[index].sp.a2q6.dragoneye_spoken_flag {
                return;
            }
            q.notify_with(index, 6, notify_player);
            q.list[index].sp.a2q6.dragoneye_spoken_flag = false;
        }
        q.list[index].clear(ev::NPC_DEACTIVATE);
        q.for_players(index, update_record_step);
    }
}

/// Grant credit for Duriel's death.
fn set_duriel_complete(q: &mut Quests, player: usize) {
    q.qset(player, real::TOMBS, qs::JUST_COMPLETED);
    q.qset(player, real::TOMBS, qs::STEP3);
    let client = q.players[player].client;
    q.request(Request::SetClientStatus { client, status: 2 });
}

/// Check the player's location for credit in Duriel's Lair.
fn check_duriel_lair_and_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.players[player].room.is_none() {
        return;
    }
    if q.qget(player, real::TOMBS, qs::JUST_COMPLETED) || q.qget(player, real::TOMBS, qs::STEP3) || q.qget(player, real::TOMBS, qs::STEP4) {
        return;
    }
    if q.players[player].level == Some(DURIELS_LAIR) {
        set_duriel_complete(q, player);
    }
}

/// Share Duriel credit only with Act II party members.
fn duriel_complete_member(q: &mut Quests, member: usize) {
    if q.qget(member, real::TOMBS, qs::COMPLETED) || q.qget(member, real::TOMBS, qs::STEP3) || q.qget(member, real::TOMBS, qs::STEP4) {
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(1) {
        return;
    }
    set_duriel_complete(q, member);
}

/// Share quest credit with eligible party members.
fn propagate(q: &mut Quests, _index: usize, player: usize) {
    let party = q.players[player].party;
    if !q.qget(player, real::TOMBS, qs::JUST_COMPLETED) || party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        duriel_complete_member(q, member);
    }
}

/// Mark players who can no longer finish in this game.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::TOMBS, qs::COMPLETED) || q.qget(player, real::TOMBS, qs::STEP3) || q.qget(player, real::TOMBS, qs::STEP4) {
        return;
    }
    q.qset(player, real::TOMBS, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::TOMBS, 0);
}

/// Always supply a Seven Tombs log state.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    let record = *q.rec(player);
    let get = |quest, state| super::get(&record, quest, state);
    if !get(real::ABLE_ACT2, qs::COMPLETED) {
        return Some(0);
    }
    let quest = &q.list[index];
    let data = &quest.sp.a2q6;
    if data.izual_location_set {
        return Some(data.status_code);
    }
    if get(real::TOMBS, qs::COMPLETED) {
        return Some(0);
    }
    if get(real::TOMBS, qs::STEP3) {
        return Some(5);
    }
    if get(real::TOMBS, qs::STEP4) {
        return Some(6);
    }
    if !quest.not_intro {
        return Some(0);
    }
    if get(real::TOMBS, qs::STEP5) || quest.state < 3 {
        return Some(quest.prev);
    }
    Some(0xC)
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let npc = args.old as i16 as i32;
    let message = args.new as u16 as i32;
    if npc == TYRAEL {
        let data = &q.list[index].sp.a2q6;
        if q.list[index].not_intro && message == 0x12E && !data.tyrael_portal_spawn_lock {
            q.list[index].sp.a2q6.portal_spawn_in_progress = true;
            let p = &q.players[player];
            let portal = Spawn::Portal { class: 0x3B, room: p.room, x: p.x, y: p.y, level: LUT_GHOLEIN, mode: 0 };
            if q.spawn_now(&portal, seeds).is_some() {
                q.list[index].state = 4;
                q.for_players(index, check_duriel_lair_and_complete);
                q.for_players(index, propagate);
                q.for_players(index, cannot_complete);
                let data = &mut q.list[index].sp.a2q6;
                data.tyrael_portal_spawn_lock = true;
                data.tyrael_portal_flag = true;
                q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
            }
            q.list[index].sp.a2q6.portal_spawn_in_progress = false;
        }
    } else if npc == JERHYN {
        if message == 0x1AE {
            q.send_npc_gossip(player, args.target, seeds);
            q.list[index].state = 2;
            q.list[index].sp.a2q6.jerhyn_spoke_flag = true;
            q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
            if let Some(sun) = q.find(int::TAINTED_SUN) {
                q.sequence_filter(sun);
            }
            return;
        }
        if message != 0x1BA || !q.qget(player, real::TOMBS, qs::STEP3) {
            return;
        }
        if q.qget(player, real::TOMBS, qs::JUST_COMPLETED) {
            q.list[index].state = 5;
        }
        q.list[index].sp.a2q6.dragoneye_spoken_flag = true;
        q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
        q.qset(player, real::TOMBS, qs::STEP4);
        q.qunset(player, real::TOMBS, qs::STEP3);
        q.send_npc_gossip(player, args.target, seeds);
        return;
    } else if npc == MESHIF {
        if message != 0x1C2 || !q.qget(player, real::TOMBS, qs::STEP4) {
            return;
        }
        if q.qget(player, real::STAFF, qs::COMPLETED) {
            remove_staff_pieces(q, player);
        }
        if q.qget(player, real::TOMBS, qs::JUST_COMPLETED) {
            q.set_game_flag(real::TOMBS, qs::JUST_COMPLETED);
            q.list[index].state = 5;
            q.notify_with(index, 0xD, notify_player);
        }
        q.qset(player, real::TOMBS, qs::COMPLETED);
        q.send_quest_info(player);
        q.qunset(player, real::TOMBS, qs::STEP4);
        let guid = q.players[player].guid;
        guid_add(&mut q.list[index].guids, guid);
        return;
    }
    let step = match message {
        0x1BD => qs::STEP6,
        0x1BE => qs::STEP7,
        0x1C1 => qs::STEP8,
        0x1BC => qs::STEP9,
        0x1C4 => qs::STEP10,
        0x1BF => qs::STEP11,
        _ => return,
    };
    q.qset(player, real::TOMBS, step);
}

/// Remove the assembled staff, amulet and shaft.
fn remove_staff_pieces(q: &mut Quests, player: usize) {
    q.remove_item(player, code(b"hst "));
    q.remove_item(player, code(b"vip "));
    q.remove_item(player, code(b"msf "));
}

/// Finish the quest update on timer tag 0.
fn end_timer(q: &mut Quests, index: usize) -> bool {
    let prev = q.list[index].prev;
    if prev != 5 && prev != 4 && prev != 3 {
        q.notify_with(index, 3, notify_player);
    }
    q.list[index].sp.a2q6.field_0 = false;
    true
}

/// Share tomb entry only with Act II party members.
fn tomb_entry_member(q: &mut Quests, member: usize) {
    if [qs::COMPLETED, qs::STEP3, qs::STEP4, qs::STEP5].iter().any(|&s| q.qget(member, real::TOMBS, s)) {
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(1) {
        return;
    }
    q.qset(member, real::TOMBS, qs::STEP5);
}

/// Apply the tomb entry step shared by visitors and Duriel's killer.
fn enter_tomb(q: &mut Quests, player: usize) {
    if [qs::COMPLETED, qs::STEP3, qs::STEP4, qs::STEP5].iter().any(|&s| q.qget(player, real::TOMBS, s)) {
        return;
    }
    q.qset(player, real::TOMBS, qs::STEP5);
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            tomb_entry_member(q, member);
        }
    }
}

/// Share tomb entry with eligible party members.
fn check_tomb_entry(q: &mut Quests, _index: usize, player: usize) {
    if q.players[player].room.is_some() && q.players[player].level == Some(DURIELS_LAIR) {
        enter_tomb(q, player);
    }
}

/// Process Duriel's death and award quest credit.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    if q.list[index].not_intro {
        q.list[index].state = 3;
        q.add_timer(int::TOMBS, TimerFn::Quest(0), 8);
        if let Some(player) = args.player {
            enter_tomb(q, player);
        }
    }
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.list[index].clear(ev::MONSTER_KILLED);
    q.list[index].sp.a2q6.tomb_entered = true;
    q.list[index].sp.a2q6.duriel_kill_room = args.target.and_then(|t| t.room);
    q.notify_players_about_event(8);
    q.for_players(index, check_tomb_entry);
    let data = &q.list[index].sp.a2q6;
    if data.tyrael_present
        && let Some(guid) = data.tyrael_guid
        && q.unit(unit::OBJECT, guid).is_some()
    {
        let door = UnitRef { unit_type: unit::OBJECT, guid };
        let delay = data.tyrael_frames >> 8;
        q.request(Request::SetMode { unit: door, mode: 1 });
        q.request(Request::SetEvent { unit: door, event: 1, delay });
    }
    q.list[index].sp.a2q6.duriel_state = 2;
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    let level = args.new;
    if (level as u32).wrapping_sub(0x28) > 0x22 {
        return;
    }
    if args.old == LUT_GHOLEIN {
        q.remove_player_from_quest(index, args);
    }
    if !q.list[index].not_intro {
        return;
    }
    let player = args.player;
    if !q.list[index].sp.a2q6.tomb_entered {
        if q.list[index].sp.a2q6.staff_tomb_level == 0 {
            q.list[index].sp.a2q6.staff_tomb_level = q.staff_tomb_level.unwrap_or(0);
        }
        let tomb = q.list[index].sp.a2q6.staff_tomb_level;
        if tomb == 0 {
            return;
        }
        if level == tomb {
            if q.list[index].state == 2 {
                return;
            }
            q.list[index].state = 2;
            if q.list[index].prev <= 1 {
                broadcast(q, index, 2, false);
            }
            if let Some(player) = player {
                update_record_step(q, index, player);
            }
            return;
        }
        if level == CANYON_OF_THE_MAGI {
            if q.list[index].state == 0 {
                q.list[index].state = 2;
                if let Some(player) = player {
                    update_record_step(q, index, player);
                }
            }
            if q.list[index].prev != 0 {
                return;
            }
            q.notify_with(index, 1, notify_player);
            return;
        }
    }
    if level != DURIELS_LAIR || q.list[index].state > 1 {
        return;
    }
    q.list[index].state = 2;
    if q.list[index].prev > 1 {
        return;
    }
    broadcast(q, index, 2, false);
    if let Some(player) = player {
        update_record_step(q, index, player);
    }
}

/// Check tomb progress for prompts from Jerhyn, Meshif and Tyrael.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let get = |state| q.qget(player, real::TOMBS, state);
    let quest = &q.list[index];
    match class {
        JERHYN => {
            if get(qs::COMPLETED) {
                return false;
            }
            (quest.state == 1 && !get(qs::STEP3) && !get(qs::STEP4)) || get(qs::STEP3)
        }
        MESHIF => get(qs::STEP4),
        TYRAEL => {
            let data = &quest.sp.a2q6;
            quest.not_intro && data.tomb_entered && !data.tyrael_portal_spawn_lock
        }
        _ => {
            if !get(qs::JUST_COMPLETED) {
                return false;
            }
            let step = match class {
                ATMA => qs::STEP6,
                WARRIV => qs::STEP7,
                DROGNAN => qs::STEP8,
                LYSANDER => qs::STEP9,
                CAIN => qs::STEP10,
                FARA => qs::STEP11,
                _ => return false,
            };
            !get(step)
        }
    }
}

/// Continue with The Tainted Sun and allow progress if it is absent.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state == 0 && quest.not_intro {
        quest.state = 1;
    }
    match q.find(int::TAINTED_SUN) {
        Some(sun) => q.sequence_filter(sun),
        None => true,
    }
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    q.qunset(player, real::STAFF, qs::STEP9);
    if q.qget(player, real::STAFF, qs::COMPLETED) {
        q.list[index].sp.a2q6.state_resume_flag = true;
        q.list[index].sp.a2q6.field_0d = true;
    }
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::FINISHED_PREVIOUS) {
        q.list[index].sp.a2q6.completed_player_joined = true;
        return;
    }
    let (prev, state) = if q.qget(player, real::TOMBS, qs::STEP2) {
        (1, 2)
    } else if q.qget(player, real::TOMBS, qs::STEP3) {
        (5, 5)
    } else if q.qget(player, real::TOMBS, qs::STEP4) {
        (6, 5)
    } else {
        return;
    };
    q.list[index].prev = prev;
    q.list[index].state = state;
}

/// Answer a `trs` request with 0x50 type 0xD. The tomb index is relative to the first tomb and
/// defaults to zero until selected.
pub fn send_tomb_level_info(q: &mut Quests, player: usize) {
    let mut slot = 0u16;
    if let Some(tomb) = q.staff_tomb_level.filter(|&level| level != 0) {
        slot = (tomb as i16).wrapping_sub(TAL_RASHAS_TOMB_1 as i16) as u16;
        if let Some(index) = q.find(int::TOMBS) {
            q.list[index].sp.a2q6.staff_tomb_level = tomb;
        } else {
            q.note("Quest14SendTombLevelInfo without the Seven Tombs quest (null dereference)");
        }
    }
    q.send_quest_special(player, 0xD, slot.to_le_bytes().to_vec());
}

/// Cycle through the six decoy portal classes, skipping the staff tomb. Use 0x133 if the quest or
/// tomb selection is missing.
pub fn next_false_tomb_portal_class(q: &mut Quests) -> u32 {
    let Some(index) = q.find(int::TOMBS) else { return 0x133 };
    let Some(tomb) = q.staff_tomb_level.filter(|&level| level != 0) else { return 0x133 };
    let data = &mut q.list[index].sp.a2q6;
    let real_tomb = tomb - TAL_RASHAS_TOMB_1;
    if !data.false_tomb_ring_init {
        data.false_tomb_ring_init = true;
        let (mut placed, mut tomb_index) = (0usize, 0i32);
        for _ in 0..7 {
            if tomb_index == real_tomb {
                tomb_index += 1;
            } else if tomb_index < 7 && placed < 6 {
                data.false_tomb_portals[placed] = FALSE_TOMB_PORTALS[tomb_index as usize];
                placed += 1;
                tomb_index += 1;
            }
        }
    }
    if data.false_tomb_ring_index == 6 {
        data.false_tomb_ring_index = 0;
    }
    let class = data.false_tomb_portals[data.false_tomb_ring_index];
    data.false_tomb_ring_index += 1;
    class
}

/// Timer tag 1 opens the chamber and places portal 100 beside the Orifice. Retry while both objects
/// are missing.
fn create_portal_timer(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) -> bool {
    let data = q.list[index].sp.a2q6.clone();
    if data.field_0d {
        let mut ready = 0;
        if data.chamber_present
            && let Some(guid) = data.chamber_guid
            && let Some(chamber) = q.unit(unit::OBJECT, guid)
        {
            ready = 1;
            if chamber.mode == 0 {
                let unit = chamber.unit();
                if data.state_resume_flag {
                    q.request(Request::SetMode { unit, mode: 2 });
                } else {
                    q.request(Request::SetMode { unit, mode: 1 });
                    q.request(Request::SetEvent { unit, event: 1, delay: data.chamber_frames >> 8 });
                }
            }
        }
        if data.orifice_present
            && let Some(orifice) = data.orifice
            && let Some(orifice) = q.unit(unit::OBJECT, orifice.guid)
            && let Some(from) = orifice.room
            && let Some(room) = seeds.nearby_room(from, orifice.x - 13, orifice.y + 3)
        {
            // The timer owns the retry. Only a successful placement can release the two rooms.
            let spawn = Spawn::Object { class: 100, room: Some(room), x: orifice.x - 13, y: orifice.y + 3, mode: 1 };
            if let Some(portal) = q.spawn_now(&spawn, seeds) {
                ready += 1;
                if data.state_resume_flag {
                    q.request(Request::SetMode { unit: portal.unit(), mode: 2 });
                } else {
                    q.request(Request::SetMode { unit: portal.unit(), mode: 1 });
                    q.request(Request::RoomPortalFlag { room: from, on: false });
                    q.request(Request::RoomPortalFlag { room, on: false });
                }
            }
        }
        if ready == 0 {
            return false;
        }
        let data = &mut q.list[index].sp.a2q6;
        data.portal_created = true;
        data.field_0d = false;
    }
    q.list[index].sp.a2q6.portal_timer_armed = false;
    true
}

pub fn timer(q: &mut Quests, index: usize, tag: u8, seeds: &mut dyn Seeds) -> bool {
    match tag {
        0 => end_timer(q, index),
        _ => create_portal_timer(q, index, seeds),
    }
}

/// Stairs in mode 2 work when the quest is absent, before introduction or after portal creation.
pub fn operate_stairs_to_tombs(q: &mut Quests, op: &ObjectOperate) -> u32 {
    let open = match q.find(int::TOMBS) {
        None => true,
        Some(index) => !q.list[index].not_intro || q.list[index].sp.a2q6.portal_created,
    };
    if !open || op.object.mode != 2 {
        return 0;
    }
    let client = q.players[op.player].client;
    // Try every warp in the stairs' room.
    q.request(Request::TakeRoomStairs { client, room: op.object.room });
    0
}

/// Initialize the seal on Duriel's chamber.
pub fn init_chamber(q: &mut Quests, chamber: Target, frame_count1: u32) {
    let unit = chamber.unit();
    let mode = match q.find(int::TOMBS) {
        None => 2,
        Some(index) => {
            let quest = &mut q.list[index];
            let data = &mut quest.sp.a2q6;
            data.chamber_present = true;
            data.chamber_guid = Some(chamber.guid);
            data.chamber_frames = frame_count1;
            if !quest.not_intro || data.portal_created || data.field_0d { 2 } else { 0 }
        }
    };
    q.request(Request::SetMode { unit, mode });
}

/// Initialize Tyrael's door.
pub fn init_tyrael_door(q: &mut Quests, door: Target, frame_count1: u32) {
    let Some(index) = q.find(int::TOMBS) else { return };
    let quest = &mut q.list[index];
    let data = &mut quest.sp.a2q6;
    data.tyrael_present = true;
    data.tyrael_guid = Some(door.guid);
    data.tyrael_frames = frame_count1;
    let mode = if quest.not_intro { data.duriel_state } else { 2 };
    q.request(Request::SetMode { unit: door.unit(), mode });
}

/// Check whether the portal is still missing.
pub fn is_portal_not_created(q: &Quests) -> bool {
    q.find(int::TOMBS).is_some_and(|index| q.list[index].not_intro && !q.list[index].sp.a2q6.portal_created)
}

/// Register the Horadric Orifice.
pub fn init_orifice(q: &mut Quests, orifice: Target) {
    let Some(index) = q.find(int::TOMBS) else { return };
    let data = &mut q.list[index].sp.a2q6;
    data.orifice_present = true;
    data.orifice = Some(orifice);
    if data.state_resume_flag && !data.portal_timer_armed && !data.portal_created {
        data.portal_timer_armed = true;
        q.add_timer(int::TOMBS, TimerFn::Quest(1), 1);
        q.request(Request::SetMode { unit: orifice.unit(), mode: 2 });
        return;
    }
    if q.list[index].sp.a2q6.portal_created {
        q.request(Request::SetMode { unit: orifice.unit(), mode: 2 });
    }
}

/// Complete the staff quest for Act II party members. Trading players keep their pieces.
fn complete_staff_member(q: &mut Quests, member: usize) {
    if q.qget(member, real::STAFF, qs::COMPLETED) {
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(1) {
        return;
    }
    q.qset(member, real::STAFF, qs::COMPLETED);
    q.qset(member, real::STAFF, qs::JUST_COMPLETED);
    if q.players[member].trading {
        return;
    }
    remove_staff_pieces(q, member);
}

/// Refuse the operation while trading or without the staff.
pub fn use_horadric_orifice(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if q.find(int::TOMBS).is_none() {
        return 0;
    }
    let player = op.player;
    let client = q.players[player].client;
    let orifice = op.object.unit();
    match op.object.mode {
        0 => {}
        1 => {
            if q.players[player].interacting == Some(orifice) {
                q.request(Request::Interact { client, unit: None });
                q.request(Request::SetMode { unit: orifice, mode: 2 });
            }
            return 0;
        }
        _ => return 0,
    }
    if q.players[player].trade_busy {
        return 1;
    }
    if !q.has_item(player, code(b"hst ")) {
        q.sound(player, 0x13);
        return 1;
    }
    q.request(Request::Interact { client, unit: Some(orifice) });
    q.request(Request::SetMode { unit: orifice, mode: 1 });
    q.request(Request::ItemAccepted { client, item: op.object.guid });
    0
}

/// Use missile 0x152's range to delay the portal by `(range - 75) / 20` quest ticks.
pub fn on_staff_used_in_orifice(q: &mut Quests, player: usize, orifice: Target, missile_range: i32) {
    q.qset(player, real::STAFF, qs::COMPLETED);
    q.qset(player, real::STAFF, qs::JUST_COMPLETED);
    remove_staff_pieces(q, player);
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            complete_staff_member(q, member);
        }
    }
    q.notify_players_about_event(3);
    let delay = (missile_range - 0x4B) / 0x14;
    let Some(index) = q.find(int::TOMBS) else {
        q.note("Quest14OnStaffUsedInOrifice without the Seven Tombs quest (null dereference)");
        return;
    };
    let data = &mut q.list[index].sp.a2q6;
    data.field_0d = true;
    data.staff_inserted = true;
    if !data.portal_timer_armed {
        data.portal_timer_armed = true;
        q.add_timer(int::TOMBS, TimerFn::Quest(1), delay);
    }
    q.request(Request::SetMode { unit: orifice.unit(), mode: 1 });
    if orifice.room.is_none() {
        q.note("Quest14OnStaffUsedInOrifice orifice without a room (halts)");
        return;
    }
    // Keep the Orifice and the future portal cell active while the staff effect runs.
    if let Some(room) = orifice.room {
        q.request(Request::RoomPortalFlag { room, on: true });
    }
    q.request(Request::RoomPortalFlagAt { near: orifice.room, x: orifice.x - 0xD, y: orifice.y + 3, on: true });
}

/// False only for an introduced quest below state 2.
pub fn not_started(q: &Quests) -> bool {
    !q.find(int::TOMBS).is_some_and(|i| q.list[i].not_intro && q.list[i].state < 2)
}

/// True for an introduced quest in state 1.
pub fn at_state1(q: &Quests) -> bool {
    q.find(int::TOMBS).is_some_and(|i| q.list[i].not_intro && q.list[i].state == 1)
}

/// False only for an introduced quest at state 0 or 1.
pub fn progressed(q: &Quests) -> bool {
    !q.find(int::TOMBS).is_some_and(|i| q.list[i].not_intro && q.list[i].state <= 1)
}

/// Treat an absent or unintroduced quest as having a portal.
pub fn portal_created_flag(q: &Quests) -> bool {
    match q.find(int::TOMBS) {
        Some(i) if q.list[i].not_intro => q.list[i].sp.a2q6.portal_created,
        _ => true,
    }
}

/// False only for an introduced quest below state 4.
pub fn less_than_state4(q: &Quests) -> bool {
    !q.find(int::TOMBS).is_some_and(|i| q.list[i].not_intro && q.list[i].state < 4)
}

/// Check whether Tyrael should stay in Lut Gholein. Use the smallest collision distance to any unit
/// to detect an occupied spot.
pub fn is_npc_stationary(q: &mut Quests, npc: Target, nearest: i32) -> bool {
    let Some(index) = q.find(int::TOMBS) else { return false };
    let data = &mut q.list[index].sp.a2q6;
    if data.completed_player_joined {
        return true;
    }
    if data.tyrael_portal_spawn_lock {
        data.tyrael_anchor = Some(npc.guid);
        data.tyrael_spot_occupied = nearest < 0xC;
        return !data.tyrael_spot_occupied;
    }
    false
}

/// While Tyrael's portal is pending, the world picks a free spot in Lut Gholein using size 3, mask
/// 0xBE11 and increment 7.
pub fn tyrael_spawn_pending(q: &Quests) -> bool {
    q.find(int::TOMBS).is_some_and(|i| q.list[i].sp.a2q6.portal_spawn_in_progress)
}

/// Update the location indicator before the staff is inserted.
pub fn set_tyrael_state(q: &mut Quests, clear: bool) {
    let single = q.single_player;
    let Some(index) = q.find(int::TOMBS) else { return };
    if !q.list[index].not_intro {
        return;
    }
    let data = &mut q.list[index].sp.a2q6;
    if data.staff_inserted {
        return;
    }
    if clear {
        data.izual_location_set = false;
        return;
    }
    data.izual_location_set = true;
    data.status_code = if single { 8 } else { 9 };
}
