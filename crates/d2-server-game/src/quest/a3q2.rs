//! A3Q2 Khalim's Will. Cain (0xF5) identifies progress on the relics and the assembled flail. The
//! quest also controls the relic chests, sewer lever and stairs.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, UnitRef, code, ev, gossip, int, open_quest_chest, qs, quest_state, real, unit};

const CAIN: i32 = 0xF5;
const TRAVINCAL: i32 = 0x4D;
const FLAIL: u32 = code(b"qf1 ");
const WILL: u32 = code(b"qf2 ");
const EYE: u32 = code(b"qey ");
const BRAIN: u32 = code(b"qbr ");
const HEART: u32 = code(b"qhr ");
const GOLD: u32 = code(b"gld ");
const QUALITY_NORMAL: u8 = 2;

/// Relic counts and access to the sewers.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub sewer_stairs_initialized: bool,
    pub quest_completed: bool,
    pub sewer_stairs_guid: u32,
    /// Mode 1 animation length for the stairs.
    pub sewer_stairs_frames: u32,
    pub sewer_stairs_update_mode: u8,
    pub eye_count: i32,
    pub flail_count: i32,
    pub heart_count: i32,
    pub brain_count: i32,
    pub will_count: i32,
    pub cubed_will_count: i32,
    pub flail_dropped: bool,
    pub heart_dropped: bool,
    pub brain_dropped: bool,
    pub orb_count_updated: bool,
}

/// Continue with Lam Esen's Tome using internal sequence ID 15.
pub fn init(quest: &mut QuestData) {
    quest.active = true;
    quest.prev = 1;
    quest.gossip = gossip::A3Q2;
    quest.state = 0;
    quest.real = real::KHALIM;
    quest.init_no = 0;
    quest.status = StatusFilter::Quest;
    quest.seq = SeqFilter::Quest;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::LEVEL_CHANGE, ev::STARTED_GAME, ev::PLAYER_LEFT, ev::ITEM_PICKED_UP]);
    quest.sp.a3q2 = Data::default();
    quest.kind = Kind::Khalim;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            if args.target.is_some_and(|t| t.class as i16 as i32 == CAIN) && q.list[index].sp.a3q2.quest_completed {
                q.notify_with(index, 1, notify_player);
                q.list[index].clear(ev::NPC_DEACTIVATE);
            }
        }
        ev::NPC_MESSAGE => message(q, index, args),
        ev::LEVEL_CHANGE => {
            if args.new == TRAVINCAL && q.list[index].not_intro && q.list[index].state < 3 {
                q.list[index].state = 1;
            }
        }
        ev::STARTED_GAME => started_game(q, index, args),
        ev::ITEM_PICKED_UP => picked_up(q, index, args),
        // A player leaving has no effect on this quest.
        _ => {}
    }
}

/// Notify the player of progress on Khalim's Will.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    if !q.qget(player, real::KHALIM, qs::COMPLETED) && !q.qget(player, real::KHALIM, qs::FINISHED_PREVIOUS) {
        q.send_quest_update(player, int::KHALIM);
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if args.old as i16 as i32 != CAIN {
        return;
    }
    let step = match args.new as u16 {
        0x21F => {
            q.list[index].state = 2;
            q.qset(player, real::KHALIM, qs::STEP2);
            q.list[index].sp.a3q2.quest_completed = true;
            q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
            return;
        }
        0x221 => qs::STEP3,
        0x220 => qs::STEP6,
        0x222 => qs::STEP4,
        0x223 => qs::STEP5,
        0x224 => qs::STEP7,
        _ => return,
    };
    q.qset(player, real::KHALIM, step);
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
    q.chain(int::KHALIM, Some(int::LAM_ESEN))
}

/// Send relic status in packet 0x5D for Khalim's Will.
fn send_state(q: &mut Quests, index: usize, player: usize, state: u8) {
    let flags = q.list[index].packet_flags;
    q.send(player, quest_state(int::KHALIM, flags, state, 0));
}

/// Update relic status after a pickup.
fn picked_up(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if !q.qget(player, real::ABLE_ACT3, qs::COMPLETED) || q.qget(player, real::KHALIM, qs::COMPLETED) {
        return;
    }
    let item = q.item_code(player, args.target);
    let step5 = q.qget(player, real::KHALIM, qs::STEP5);
    let step7 = q.qget(player, real::KHALIM, qs::STEP7);
    let has_flail = q.has_item(player, FLAIL);
    let has_eye = q.has_item(player, EYE);
    let no_brain = !q.has_item(player, BRAIN);
    let no_heart = !q.has_item(player, HEART);
    let state = if item == WILL {
        if q.list[index].prev != 0 {
            q.list[index].prev = 7;
        }
        // Act III access was checked above, so the assembled Will skips the remaining updates.
        if q.qget(player, real::ABLE_ACT3, qs::COMPLETED) {
            return;
        }
        if step7 { 6 } else { 5 }
    } else if item == FLAIL {
        if !has_eye {
            1
        } else if no_brain {
            2
        } else if no_heart {
            4
        } else if step5 {
            7
        } else {
            5
        }
    } else if item == EYE {
        if no_brain {
            2
        } else if has_flail {
            if no_heart { 4 } else { 7 }
        } else {
            3
        }
    } else if item == HEART {
        if no_brain {
            2
        } else if has_flail {
            if !has_eye { 1 } else { 7 }
        } else {
            3
        }
    } else if item == BRAIN {
        if no_heart {
            4
        } else if has_flail {
            if has_eye { 7 } else { 1 }
        } else {
            3
        }
    } else {
        return;
    };
    send_state(q, index, player, state);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::KHALIM, qs::COMPLETED) {
        return;
    }
    if !q.qget(player, real::KHALIM, qs::STEP7) {
        if q.qget(player, real::KHALIM, qs::STEP2) {
            q.list[index].state = 2;
            q.list[index].prev = 7;
        }
        let d = &q.list[index].sp.a3q2;
        if d.will_count + d.brain_count + d.heart_count + d.flail_count == 0 {
            return;
        }
    }
    q.list[index].prev = 7;
    q.list[index].state = 2;
}

/// In mode 2, try every warp in the stairs' room.
pub fn use_stair_direct(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if op.object.mode == 2 {
        let client = q.players[op.player].client;
        q.request(Request::TakeRoomStairs { client, room: op.object.room });
    }
    0
}

/// Whether the sewer stairs are still closed.
pub fn not_complete(q: &Quests) -> bool {
    q.find(int::KHALIM).is_some_and(|i| q.list[i].not_intro && q.list[i].sp.a3q2.sewer_stairs_update_mode != 2)
}

/// Operate the lever that opens the sewer stairs.
pub fn pull_sewer_lever(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if op.object.mode != 0 {
        return 0;
    }
    let Some(index) = q.find(int::KHALIM) else { return 0 };
    let data = &q.list[index].sp.a3q2;
    if !data.sewer_stairs_initialized || q.unit(unit::OBJECT, data.sewer_stairs_guid).is_none() {
        return 0;
    }
    let lever = op.object.unit();
    q.request(Request::SetMode { unit: lever, mode: 1 });
    q.request(Request::SetEvent { unit: lever, event: 1, delay: op.frame_count1 >> 8 });
    q.list[index].sp.a3q2.sewer_stairs_update_mode = 2;
    q.request(Request::SetEvent { unit: lever, event: 7, delay: 0x1E });
    q.notify_players_about_event(9);
    0
}

/// Apply the new mode to the sewer stairs.
pub fn update_sewer_stairs(q: &mut Quests) {
    let Some(index) = q.find(int::KHALIM) else { return };
    let data = &q.list[index].sp.a3q2;
    if !data.sewer_stairs_initialized {
        return;
    }
    let (guid, mode, frames) = (data.sewer_stairs_guid, data.sewer_stairs_update_mode, data.sewer_stairs_frames);
    if q.unit(unit::OBJECT, guid).is_none() {
        q.list[index].sp.a3q2.sewer_stairs_update_mode = 2;
        return;
    }
    let stairs = UnitRef { unit_type: unit::OBJECT, guid };
    q.request(Request::SetMode { unit: stairs, mode });
    if mode == 2 {
        return;
    }
    q.list[index].sp.a3q2.sewer_stairs_update_mode = 2;
    q.request(Request::SetEvent { unit: stairs, event: 1, delay: frames >> 8 });
}

/// Register the stairs and their animation length.
pub fn init_sewer_stairs(q: &mut Quests, stairs: Target, frame_count1: u32) {
    let Some(index) = q.find(int::KHALIM) else { return };
    let data = &mut q.list[index].sp.a3q2;
    data.sewer_stairs_initialized = true;
    data.sewer_stairs_guid = stairs.guid;
    data.sewer_stairs_frames = frame_count1;
    let mode = if q.list[index].not_intro { q.list[index].sp.a3q2.sewer_stairs_update_mode } else { 2 };
    q.request(Request::SetMode { unit: stairs.unit(), mode });
}

/// Set the initial lever mode.
pub fn init_sewer_lever(q: &mut Quests, lever: Target) {
    if q.find(int::KHALIM).is_some_and(|i| !q.list[i].not_intro) {
        q.request(Request::SetMode { unit: lever.unit(), mode: 2 });
    }
}

/// Update quest progress after assembling Khalim's Will.
pub fn on_cube_khalims_will(q: &mut Quests, _player: usize) {
    let Some(index) = q.find(int::KHALIM) else { return };
    let data = &mut q.list[index].sp.a3q2;
    data.flail_count -= 1;
    data.brain_count -= 1;
    data.heart_count -= 1;
    data.will_count -= 1;
    data.cubed_will_count += 1;
}

/// Count players lacking both the requested relic and the Will. All three relics use the same
/// counter.
fn count_needing(q: &mut Quests, index: usize, relic: u32) {
    for player in q.player_order() {
        if !q.has_item(player, relic) && !q.has_item(player, WILL) {
            q.list[index].sp.a3q2.eye_count += 1;
        }
    }
}

/// Drop gold, one relic per player still needing it, then magic chest loot.
pub fn open_relic_chest(q: &mut Quests, op: &ObjectOperate, relic: u32, seeds: &mut dyn Seeds) -> u32 {
    if !open_quest_chest(q, op) {
        return 0;
    }
    let chest = op.object.unit();
    // Each pile or relic gets one placement attempt. A deferred retry would bypass
    // the chest's success counters and run after the remaining placements.
    let item_drop = |code| Spawn::ItemDrop { at: chest, code, level: -1, quality: QUALITY_NORMAL };
    let gold = q.seed.draw() % 5 + 5;
    for _ in 0..gold {
        q.spawn_now(&item_drop(GOLD), seeds);
    }
    if let Some(index) = q.find(int::KHALIM) {
        q.list[index].sp.a3q2.eye_count = 0;
        count_needing(q, index, relic);
        let count = q.list[index].sp.a3q2.eye_count;
        for _ in 0..count {
            if q.spawn_now(&item_drop(relic), seeds).is_some() {
                let data = &mut q.list[index].sp.a3q2;
                match relic {
                    HEART => {
                        data.brain_count += 1;
                        data.brain_dropped = true;
                    }
                    EYE => {
                        data.flail_count += 1;
                        data.flail_dropped = true;
                    }
                    _ => {
                        data.heart_count += 1;
                        data.heart_dropped = true;
                    }
                }
            }
        }
    }
    let client = q.players[op.player].client;
    q.request(Request::ChestDrop { object: chest, client });
    0
}

/// Open the chest for Khalim's Heart.
pub fn open_heart_chest(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> u32 {
    open_relic_chest(q, op, HEART, seeds)
}

/// Open the chest for Khalim's Eye.
pub fn open_eye_chest(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> u32 {
    open_relic_chest(q, op, EYE, seeds)
}

/// Open the chest for Khalim's Brain.
pub fn open_brain_chest(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> u32 {
    open_relic_chest(q, op, BRAIN, seeds)
}

/// Adjust the number of assembled flails and record that the orb count changed.
pub fn update_orb_count(q: &mut Quests, delta: i32) {
    let Some(index) = q.find(int::KHALIM) else { return };
    q.list[index].sp.a3q2.will_count += delta;
    q.list[index].sp.a3q2.orb_count_updated = true;
}

/// Prompt when Cain can discuss the quest, a relic or the assembled Will.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if class != CAIN {
        return false;
    }
    let get = |state| q.qget(player, real::KHALIM, state);
    if q.list[index].state >= 1 && !get(qs::STEP2) {
        return true;
    }
    let mut count = 0;
    for (relic, step) in [(FLAIL, qs::STEP5), (EYE, qs::STEP3), (HEART, qs::STEP6), (BRAIN, qs::STEP4)] {
        if q.has_item(player, relic) {
            count += 1;
            if !get(step) {
                return true;
            }
        }
    }
    if q.has_item(player, WILL) && !get(qs::STEP7) && super::a3q6::temple_not_done(q) {
        return true;
    }
    count == 4 && !get(qs::STEP5)
}

/// Read the related Blackened Temple flag, defaulting to false when absent.
fn temple_ai_active(q: &Quests) -> bool {
    q.find(int::TEMPLE).is_some_and(|i| q.list[i].sp.a3q5.jerhyn_ai_active)
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if args.target.map_or(-1, |t| t.class) != CAIN {
        return;
    }
    let get = |q: &Quests, state| q.qget(player, real::KHALIM, state);
    if q.list[index].state >= 1 && !get(q, qs::STEP2) {
        q.add_gossip(index, CAIN, 0);
        return;
    }
    let has_will = q.has_item(player, WILL);
    if has_will && !get(q, qs::STEP7) && !temple_ai_active(q) {
        q.add_gossip(index, CAIN, 5);
        return;
    }
    let mut held = 0;
    let mut has = [false; 4];
    for (slot, (relic, step, line)) in [(FLAIL, qs::STEP5, 4), (EYE, qs::STEP3, 1), (HEART, qs::STEP6, 2), (BRAIN, qs::STEP4, 3)].into_iter().enumerate() {
        if q.has_item(player, relic) {
            held += 1;
            has[slot] = true;
            if !get(q, step) {
                q.add_gossip(index, CAIN, line);
                return;
            }
        }
    }
    let [flail, eye, heart, brain] = has;
    let line = if held > 0 {
        if flail {
            10
        } else if heart {
            8
        } else if eye {
            7
        } else if brain {
            9
        } else {
            6
        }
    } else if has_will {
        0xB
    } else if get(q, qs::STEP2) {
        6
    } else {
        return;
    };
    q.add_gossip(index, CAIN, line);
}

/// Always supply a log state for Khalim's Will.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    if !q.qget(player, real::ABLE_ACT3, qs::COMPLETED) {
        return Some(0);
    }
    let step2 = q.qget(player, real::KHALIM, qs::STEP2);
    if q.has_item(player, WILL) {
        return Some(if temple_ai_active(q) { 0xC } else { 6 });
    }
    let flail = q.has_item(player, FLAIL);
    let eye = q.has_item(player, EYE);
    let heart = q.has_item(player, HEART);
    let brain = q.has_item(player, BRAIN);
    let count = [flail, eye, heart, brain].iter().filter(|&&held| held).count();
    if count == 4 {
        return Some(if q.qget(player, real::KHALIM, qs::STEP5) { 5 } else { 7 });
    }
    if count != 0 {
        return Some(if !eye {
            1
        } else if !brain {
            2
        } else if !heart {
            4
        } else if flail {
            7
        } else {
            3
        });
    }
    if step2 {
        return Some(1);
    }
    Some((q.list[index].state > 1) as u8)
}
