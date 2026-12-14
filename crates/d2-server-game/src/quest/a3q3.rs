//! A3Q3 The Blade of the Old Religion. Hratli (0xFD) asks for the Gidbinn. Activating its shrine in
//! the Flayer Jungle summons the serpent pack whose boss drops it. Ormus (0xFF) trades it for a
//! rare ring and Asheara (0xFC) offers a free mercenary.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, UnitRef, code, ev, gossip, guid_add, int, qs, real, unit};

const HRATLI: i32 = 0xFD;
const ORMUS: i32 = 0xFF;
const ASHEARA: i32 = 0xFC;
const GIDBINN: u32 = code(b"g33 ");
const RING: u32 = code(b"rin ");
const FLAYER_JUNGLE: i32 = 0x4E;
const KURAST_DOCKS: i32 = 0x4B;
/// Monster class for the Gidbinn serpent pack.
const SERPENT: i32 = 0x197;
/// Normal and rare reward qualities.
const QUALITY_NORMAL: u8 = 2;
const QUALITY_RARE: u8 = 6;
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 6] = [-1, 0, 1, 2, 3, 4];
const TIMER_UPDATE: u8 = 0;

/// Shared shrine, serpent pack and hand-in state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub serpent_item_dropped: bool,
    pub accepted_quest: bool,
    pub can_drop_blade: bool,
    pub serpent_arrived: bool,
    pub blade_given: bool,
    /// The shrine update timer is armed.
    pub timer_armed: bool,
    /// The altar position is available.
    pub altar_location_valid: bool,
    /// Ormus received the Gidbinn. Ending the conversation makes the altar position available.
    pub given_to_ormus: bool,
    pub gidbinn_x: i32,
    pub gidbinn_y: i32,
    pub altar_x: i32,
    pub altar_y: i32,
    pub serpent_location_valid: bool,
    pub blade_item_count: i32,
    pub quest_item_lost: bool,
    pub serpent_guid: u32,
    pub serpent_object_guid: Option<u32>,
    pub serpent_object_frames: u32,
    pub quest_stage: u8,
}

/// Continue with Lam Esen's Tome using internal sequence ID 15.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A3Q3;
    quest.active = true;
    quest.state = 0;
    quest.real = real::BLADE;
    quest.init_no = 4;
    quest.status = StatusFilter::Quest;
    quest.seq = SeqFilter::Quest;
    quest.handlers = handlers(&[
        ev::ITEM_PICKED_UP,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::LEVEL_CHANGE,
        ev::NPC_DEACTIVATE,
        ev::STARTED_GAME,
        ev::JOINED_GAME,
        ev::ITEM_DISCONNECT,
    ]);
    quest.sp.a3q3 = Data::default();
    quest.kind = Kind::Blade;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::ITEM_PICKED_UP => picked_up(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => {
            let Some(player) = args.player else { return };
            let data = &mut q.list[index].sp.a3q3;
            if q.players[player].has_item(GIDBINN) {
                data.blade_item_count += 1;
            }
            if data.quest_item_lost && data.blade_item_count == 1 {
                data.quest_item_lost = false;
            }
        }
        ev::ITEM_DISCONNECT => {
            let Some(player) = args.player else { return };
            if q.item_code(player, args.target) != GIDBINN {
                return;
            }
            let (not_intro, state) = (q.list[index].not_intro, q.list[index].state);
            let data = &mut q.list[index].sp.a3q3;
            data.blade_item_count -= 1;
            if data.blade_item_count == 0 && data.serpent_item_dropped && not_intro && state < 5 {
                data.quest_item_lost = true;
            }
        }
        _ => {}
    }
}

/// Synchronize the player's Gidbinn progress.
fn update_state(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::BLADE, qs::COMPLETED) || q.qget(player, real::BLADE, qs::STEP6) {
        return;
    }
    if q.has_item(player, GIDBINN) {
        q.qset(player, real::BLADE, qs::STEP5);
        return;
    }
    if q.list[index].sp.a3q3.serpent_item_dropped {
        q.qset(player, real::BLADE, qs::STEP4);
        if !q.qget(player, real::BLADE, qs::STEP3) {
            q.qset(player, real::BLADE, qs::STEP2);
        }
    } else if q.list[index].state == 2 {
        q.qset(player, real::BLADE, qs::STEP3);
    }
}

/// Send the current blade update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::BLADE, int::BLADE);
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    let class = args.target.map_or(-1, |t| t.class) as i16 as i32;
    if class == HRATLI {
        if q.list[index].sp.a3q3.accepted_quest {
            q.list[index].packet_flags = 0;
            q.notify_with(index, 2, notify_player);
            q.list[index].sp.a3q3.accepted_quest = false;
            q.for_players(index, update_state);
        }
    } else if class == ORMUS && q.list[index].sp.a3q3.given_to_ormus {
        let data = &mut q.list[index].sp.a3q3;
        data.given_to_ormus = false;
        data.altar_location_valid = true;
    }
}

/// Compute the quest log state for this player.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    if !q.qget(player, real::ABLE_ACT3, qs::COMPLETED) {
        return Some(0);
    }
    if q.qget(player, real::BLADE, qs::COMPLETED) {
        return Some(if q.qget(player, real::BLADE, qs::JUST_COMPLETED) { 0xD } else { 0xB });
    }
    if q.has_item(player, GIDBINN) {
        return Some(4);
    }
    let data = &q.list[index].sp.a3q3;
    if data.quest_item_lost {
        return Some(if q.single_player { 8 } else { 7 });
    }
    let mut code = 0;
    if q.qget(player, real::BLADE, qs::STEP6) {
        if !q.qget(player, real::BLADE, qs::STEP8) {
            code = 6;
        }
        if !q.qget(player, real::BLADE, qs::STEP7) {
            return Some(5);
        }
    } else if q.qget(player, real::BLADE, qs::STEP4) {
        return Some(if data.serpent_item_dropped { 3 } else { 2 });
    } else if q.qget(player, real::BLADE, qs::STEP3) {
        return Some(2);
    } else if q.qget(player, real::BLADE, qs::STEP2) {
        code = 1;
    }
    Some(code)
}

/// Check the Gidbinn and hand-in steps for prompts from Hratli, Ormus and Asheara.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if q.qget(player, real::BLADE, qs::COMPLETED) {
        return false;
    }
    let step6 = q.qget(player, real::BLADE, qs::STEP6);
    match class {
        HRATLI => !q.has_item(player, GIDBINN) && q.list[index].state == 1,
        ORMUS => q.has_item(player, GIDBINN) || (step6 && !q.qget(player, real::BLADE, qs::STEP8)),
        ASHEARA => step6 && !q.qget(player, real::BLADE, qs::STEP7),
        _ => false,
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if q.qget(player, real::BLADE, qs::COMPLETED) {
        if q.has_participated(index, player) {
            q.add_gossip(index, class, 4);
        }
        return;
    }
    let item = q.has_item(player, GIDBINN);
    if item && q.qget(player, real::BLADE, qs::STEP5) && !q.qget(player, real::BLADE, qs::STEP8) {
        q.add_gossip(index, class, 3);
        return;
    }
    if q.qget(player, real::BLADE, qs::STEP6) {
        let not8 = !q.qget(player, real::BLADE, qs::STEP8);
        let not7 = !q.qget(player, real::BLADE, qs::STEP7);
        if class == ASHEARA {
            if not7 {
                q.add_gossip(index, class, 5);
                return;
            }
        } else {
            if class == ORMUS && not8 {
                q.add_gossip(index, class, 6);
                return;
            }
            if not7 {
                q.add_gossip(index, class, 5);
                return;
            }
        }
        if not8 {
            q.add_gossip(index, class, 6);
        }
        return;
    }
    if q.qget(player, real::BLADE, qs::STEP5) {
        q.add_gossip(index, class, 4);
        return;
    }
    let state = q.list[index].state;
    if state >= 4 || item {
        return;
    }
    let line = STATE_MESSAGES[state as usize];
    if (0..8).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.new == FLAYER_JUNGLE && q.list[index].not_intro && q.list[index].state == 0 {
        q.list[index].state = 1;
    }
    if args.old != KURAST_DOCKS {
        return;
    }
    q.remove_player_from_quest(index, args);
    match q.list[index].state {
        2 => {
            let Some(player) = args.player else { return };
            let real = q.list[index].real;
            if !q.qget(player, real, qs::COMPLETED) && !q.qget(player, real, qs::FINISHED_PREVIOUS) {
                q.list[index].state = 3;
                q.for_players(index, update_state);
            }
        }
        5 => q.list[index].active = false,
        _ => {}
    }
}

/// Check whether the player missed the Gidbinn quest.
fn check_cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    for step in [qs::COMPLETED, qs::STEP6, qs::STEP8, qs::STEP7] {
        if q.qget(player, real::BLADE, step) {
            return;
        }
    }
    if !q.has_item(player, GIDBINN) {
        q.qset(player, real::BLADE, qs::CANNOT_COMPLETE);
    }
}

/// Set step 6 for players in Act III.
fn set_step6_in_act3(q: &mut Quests, member: usize) {
    for step in [qs::COMPLETED, qs::STEP6, qs::STEP8, qs::STEP7] {
        if q.qget(member, real::BLADE, step) {
            return;
        }
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(2) {
        return;
    }
    q.qset(member, real::BLADE, qs::STEP6);
}

/// Item level for Ormus's ring by difficulty.
pub fn ring_level(difficulty: u8) -> i32 {
    match difficulty {
        1 => 0x23,
        2 => 0x4B,
        _ => 0x15,
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let npc = args.old as u16 as i32;
    let msg = args.new as u16;
    if q.qget(player, real::BLADE, qs::COMPLETED) {
        return;
    }
    match npc {
        ORMUS if msg == 0x24B => {
            if q.has_item(player, GIDBINN) && q.qget(player, real::BLADE, qs::STEP5) && !q.qget(player, real::BLADE, qs::STEP8) {
                q.list[index].sp.a3q3.given_to_ormus = true;
                q.remove_item(player, GIDBINN);
                q.list[index].sp.a3q3.blade_item_count -= 1;
                q.qset(player, real::BLADE, qs::STEP6);
                let party = q.players[player].party;
                if party != u16::MAX {
                    for member in q.party_members(party) {
                        set_step6_in_act3(q, member);
                    }
                }
                q.for_players(index, check_cannot_complete);
            }
            if q.list[index].not_intro {
                q.set_game_flag(real::BLADE, qs::JUST_COMPLETED);
            }
            q.list[index].packet_flags = 0;
            q.set_prev_and_notify(index, 0xD, false);
            if !q.list[index].not_intro || q.list[index].state == 5 {
                return;
            }
            q.list[index].state = 5;
            q.sequence_filter(index);
        }
        ORMUS => {
            if msg != 0x251 || !q.qget(player, real::BLADE, qs::STEP6) || q.qget(player, real::BLADE, qs::STEP8) {
                return;
            }
            // Ormus consumes the offer even if the ring cannot be created.
            q.qset(player, real::BLADE, qs::STEP8);
            let level = ring_level(q.difficulty);
            let _ = seeds.reward_item_now(q.players[player].client, RING, level, QUALITY_RARE, true);
            if !q.qget(player, real::BLADE, qs::STEP7) {
                return;
            }
            complete(q, index, player);
        }
        HRATLI => {
            if msg == 0x23B {
                q.list[index].state = 2;
                q.list[index].sp.a3q3.accepted_quest = true;
            }
        }
        ASHEARA => {
            if msg != 0x24D || q.qget(player, real::BLADE, qs::STEP7) {
                return;
            }
            q.qset(player, real::BLADE, qs::STEP7);
            let client = q.players[player].client;
            q.request(Request::HireMerc { client, npc: ASHEARA });
            if !q.qget(player, real::BLADE, qs::STEP8) {
                return;
            }
            complete(q, index, player);
        }
        _ => {}
    }
}

fn complete(q: &mut Quests, index: usize, player: usize) {
    q.qset(player, real::BLADE, qs::JUST_COMPLETED);
    q.qset(player, real::BLADE, qs::COMPLETED);
    let guid = q.players[player].guid;
    guid_add(&mut q.list[index].guids, guid);
}

/// Update progress when the player picks up the Gidbinn.
fn picked_up(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.list[index].not_intro && q.item_code(player, args.target) == GIDBINN {
        q.list[index].packet_flags = 0;
        q.notify_with(index, 4, notify_player);
        if !q.qget(player, real::BLADE, qs::STEP9) {
            q.qset(player, real::BLADE, qs::STEP9);
            q.sound(player, 0x41);
        }
        q.list[index].state = 4;
        q.list[index].packet_flags = 0;
        q.notify_with(index, 3, notify_player);
    }
    q.for_players(index, update_state);
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state != 5 && quest.not_intro {
        if quest.state == 0 {
            quest.state = 1;
        }
        return true;
    }
    q.chain(int::BLADE, Some(int::LAM_ESEN))
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let item = q.has_item(player, GIDBINN);
    if item {
        q.list[index].sp.a3q3.blade_item_count += 1;
    }
    if q.qget(player, real::BLADE, qs::COMPLETED) {
        q.list[index].sp.a3q3.quest_stage = 2;
        return;
    }
    if item {
        q.list[index].prev = 4;
        q.list[index].state = 4;
        q.for_players(index, update_state);
        return;
    }
    if q.qget(player, real::BLADE, qs::STEP6) {
        q.list[index].sp.a3q3.quest_stage = 2;
        q.list[index].state = 5;
        if !q.qget(player, real::BLADE, qs::STEP7) {
            q.list[index].prev = 5;
            return;
        }
        if !q.qget(player, real::BLADE, qs::STEP8) {
            q.list[index].prev = 6;
            return;
        }
        q.qset(player, real::BLADE, qs::COMPLETED);
        q.list[index].not_intro = false;
        return;
    }
    if q.qget(player, real::BLADE, qs::STEP5) {
        q.list[index].state = 3;
        q.list[index].prev = 2;
    }
    if q.qget(player, real::BLADE, qs::STEP4) || q.qget(player, real::BLADE, qs::STEP3) {
        q.list[index].state = 2;
        q.list[index].prev = 2;
        return;
    }
    if q.qget(player, real::BLADE, qs::STEP2) {
        q.list[index].state = 3;
        q.list[index].prev = 1;
    }
}

/// Spawn the unique serpent pack.
fn spawn_serpent(q: &mut Quests, index: usize, room: Option<u32>, seeds: &mut dyn Seeds) {
    q.list[index].sp.a3q3.blade_given = true;
    if let Some(serpent) = q.spawn(Spawn::UniquePack { class: SERPENT, room }, seeds) {
        let data = &mut q.list[index].sp.a3q3;
        data.serpent_arrived = false;
        data.can_drop_blade = true;
        data.serpent_guid = serpent.guid;
    }
    q.list[index].sp.a3q3.blade_given = false;
}

/// Check whether Ormus received the Gidbinn.
pub fn blade_given(q: &Quests) -> bool {
    q.find(int::BLADE).is_some_and(|index| q.list[index].sp.a3q3.blade_given)
}

/// Once the update timer has spawned the pack, its boss drops the Gidbinn on death.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    if !(q.list[index].sp.a3q3.can_drop_blade && q.list[index].not_intro) {
        return;
    }
    let Some(target) = args.target else { return };
    let Some(level) = seeds.boss_drop_level(target.unit()) else { return };
    // The drop and the quest flags must agree. A failed placement ends the attempt
    // without queuing a second item for a later frame.
    let drop = Spawn::ItemDrop { at: target.unit(), code: GIDBINN, level, quality: QUALITY_NORMAL };
    let Some(item) = seeds.spawn(&drop) else {
        q.list[index].sp.a3q3.can_drop_blade = false;
        return;
    };
    q.units.insert(item.unit(), item);
    q.list[index].sp.a3q3.serpent_item_dropped = true;
    q.for_players(index, update_state);
    q.list[index].clear(ev::MONSTER_KILLED);
}

/// When a player reaches the shrine room or an adjacent room, spawn the pack and enable kill
/// tracking.
pub fn timer(q: &mut Quests, index: usize, _tag: u8, seeds: &mut dyn Seeds) -> bool {
    q.list[index].sp.a3q3.timer_armed = false;
    let data = &q.list[index].sp.a3q3;
    if !(data.serpent_location_valid && data.serpent_arrived && !data.can_drop_blade) {
        return true;
    }
    let Some(room) = seeds.room_at(2, data.gidbinn_x, data.gidbinn_y) else { return true };
    let near = q.player_order().into_iter().any(|player| q.near_room(player, Some(room)));
    // The room scan includes player bodies even after their owners return to town.
    if near || seeds.player_body_near_room(room) {
        spawn_serpent(q, index, Some(room), seeds);
        q.list[index].handlers |= 1 << ev::MONSTER_KILLED;
    }
    true
}

/// Initialize the Gidbinn shrine.
pub fn init_gidbinn(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let introduced = q.find(int::BLADE).filter(|&index| q.list[index].not_intro);
    let Some(index) = introduced else {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
        return;
    };
    let data = &mut q.list[index].sp.a3q3;
    data.serpent_location_valid = true;
    data.gidbinn_x = object.x;
    data.gidbinn_y = object.y;
    if data.serpent_arrived && !data.can_drop_blade {
        spawn_serpent(q, index, object.room, seeds);
    }
}

/// Activate the shrine and start checking for nearby players.
pub fn activate_gidbinn(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if op.object.mode != 0 {
        return 0;
    }
    let player = op.player;
    let done = q.qget(player, real::BLADE, qs::COMPLETED) || q.qget(player, real::BLADE, qs::STEP7) || q.qget(player, real::BLADE, qs::STEP8);
    if done {
        q.sound(player, 0x13);
        return 0;
    }
    let Some(index) = q.find(int::BLADE).filter(|&index| q.list[index].not_intro) else { return 0 };
    if q.list[index].state == 0 {
        q.list[index].state = 1;
    }
    let unit = op.object.unit();
    q.request(Request::SetMode { unit, mode: 1 });
    q.request(Request::SetEvent { unit, event: 1, delay: op.frame_count1 >> 8 });
    q.list[index].sp.a3q3.serpent_arrived = true;
    if !q.list[index].sp.a3q3.timer_armed {
        q.list[index].sp.a3q3.timer_armed = true;
        q.add_timer(int::BLADE, TimerFn::Quest(TIMER_UPDATE), 7);
    }
    0
}

/// Return the tracked serpent ID while the blade can drop.
pub fn serpent_guid(q: &Quests) -> Option<u32> {
    let index = q.find(int::BLADE)?;
    let quest = &q.list[index];
    (quest.not_intro && quest.sp.a3q3.can_drop_blade).then_some(quest.sp.a3q3.serpent_guid)
}

/// Return the altar position once Ormus has the Gidbinn.
pub fn serpent_location(q: &Quests) -> Option<(i32, i32)> {
    let index = q.find(int::BLADE)?;
    let data = &q.list[index].sp.a3q3;
    data.altar_location_valid.then_some((data.altar_x, data.altar_y))
}

/// Start the altar animation and schedule its end.
pub fn activate_serpent_object(q: &mut Quests) {
    let Some(index) = q.find(int::BLADE) else { return };
    q.list[index].sp.a3q3.altar_location_valid = false;
    let data = &q.list[index].sp.a3q3;
    let Some(guid) = data.serpent_object_guid else { return };
    let delay = (data.serpent_object_frames >> 8) + 1;
    let unit = UnitRef { unit_type: unit::OBJECT, guid };
    q.request(Request::SetMode { unit, mode: 1 });
    q.request(Request::SetEvent { unit, event: 1, delay });
    q.list[index].sp.a3q3.quest_stage = 2;
}

/// Save the altar position and mode 1 frame count.
pub fn init_altar(q: &mut Quests, object: Target, frame_count1: u32) {
    let Some(index) = q.find(int::BLADE) else { return };
    let data = &mut q.list[index].sp.a3q3;
    data.serpent_object_guid = Some(object.guid);
    data.serpent_object_frames = frame_count1;
    data.altar_x = object.x;
    data.altar_y = object.y;
    let mode = data.quest_stage;
    q.request(Request::SetMode { unit: object.unit(), mode });
}
