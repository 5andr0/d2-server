//! A3Q6 The Guardian. Ormus (0xFF) sends players into the Durance of Hate. Mephisto's death credits
//! players on level 3 and their Act III party members, drops soulstones and opens the bridge and
//! Hell Gate.

use super::quests::handlers;
use super::{Args, Kind, MapAi, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, UnitRef, code, ev, gossip, guid_add, int, qs, real, unit};

const ORMUS: i32 = 0xFF;
const KURAST_DOCKS: i32 = 0x4B;
/// Durance levels and the Outer Steppes.
const DURANCE1: i32 = 100;
const DURANCE2: i32 = 101;
const DURANCE3: i32 = 102;
const OUTER_STEPPES: i32 = 104;
/// First level ID that introduces the quest.
const INTRO_LEVEL: i32 = 0x62;
/// Natalya's monster class.
const NATALYA: i32 = 0x129;
const SOULSTONE: u32 = code(b"mss ");
/// Normal item quality.
const QUALITY_NORMAL: u8 = 2;
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 8] = [-1, 0, 1, 2, 3, 4, 5, 6];
const TIMER_UPDATE: u8 = 0;

/// Soulstone, bridge and Hell Gate progress.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub quest_timer_active: bool,
    pub bridge_valid: bool,
    pub bridge2_valid: bool,
    pub accepted_quest: bool,
    /// Hell Gate object and mode 1 frame count.
    pub bridge_guid: u32,
    pub bridge_frames: u32,
    /// Bridge to Mephisto.
    pub bridge2_guid: u32,
    pub mephisto_approach_mode: u8,
    pub mephisto_anim_mode: u8,
    pub soulstone_count: i32,
    pub soulstone_dropped: bool,
    pub player_count: i32,
    /// Natalya has spawned.
    pub natalya_spawned: bool,
    pub map_ai: MapAi,
    pub prev_state_prev: u8,
    pub natalya_guid: u32,
}

/// Initialize the quest without a custom log filter.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A3Q6;
    quest.active = true;
    quest.handlers = handlers(&[ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::LEVEL_CHANGE, ev::STARTED_GAME, ev::PLAYER_LEFT]);
    quest.seq = SeqFilter::Quest;
    quest.state = 0;
    quest.real = real::GUARDIAN;
    quest.init_no = 6;
    quest.status = StatusFilter::None;
    quest.sp.a3q6 = Data::default();
    quest.kind = Kind::Guardian;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            if args.target.map_or(true, |t| t.class as i16 as i32 != ORMUS) || !q.list[index].sp.a3q6.accepted_quest {
                return;
            }
            q.list[index].packet_flags = 0;
            q.notify_with(index, 2, notify_player);
            q.list[index].sp.a3q6.accepted_quest = false;
            q.list[index].clear(ev::NPC_DEACTIVATE);
        }
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        _ => {}
    }
}

/// Check whether the Compelling Orb is still intact.
pub fn temple_not_done(q: &Quests) -> bool {
    q.find(int::TEMPLE).map_or(true, |index| !q.list[index].sp.a3q5.jerhyn_ai_active)
}

/// Block entry to Durance level 1 while the orb is intact. Use the level of the unit's room.
pub fn check_durance_level2(q: &Quests, level: Option<i32>) -> u32 {
    if level == Some(DURANCE2) {
        return 0;
    }
    q.find(int::TEMPLE).map_or(0, |index| u32::from(!q.list[index].sp.a3q5.jerhyn_ai_active))
}

/// Prompt for Ormus's initial offer or whenever step 11 is set.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if !q.qget(player, real::GUARDIAN, qs::COMPLETED) && class == ORMUS && q.list[index].state == 1 {
        return true;
    }
    q.qget(player, real::GUARDIAN, qs::STEP11)
}

/// Synchronize the player's Guardian progress.
fn update_steps(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::GUARDIAN, qs::COMPLETED) || q.qget(player, real::GUARDIAN, qs::STEP11) {
        return;
    }
    let prev = q.list[index].prev;
    let step = match (q.list[index].state, prev) {
        (2, _) => qs::STEP2,
        (3, _) => qs::STEP3,
        (4, 2) => qs::STEP4,
        (4, 3) => qs::STEP5,
        (4, 4) => qs::STEP6,
        (5, 2) => qs::STEP7,
        (5, 3) => qs::STEP8,
        (5, 4) => qs::STEP9,
        _ => return,
    };
    q.qset(player, real::GUARDIAN, step);
}

/// Mark The Guardian complete.
fn set_complete(q: &mut Quests, player: usize) {
    q.qset(player, real::GUARDIAN, qs::JUST_COMPLETED);
    q.qset(player, real::GUARDIAN, qs::COMPLETED);
    q.qset(player, real::GUARDIAN, qs::STEP11);
    let client = q.players[player].client;
    q.request(Request::SetClientStatus { client, status: 3 });
}

/// Grant completion on Durance level 3.
fn check_durance3(q: &mut Quests, index: usize, player: usize) {
    if q.players[player].room.is_none() || q.qget(player, real::GUARDIAN, qs::COMPLETED) {
        return;
    }
    if q.players[player].level != Some(DURANCE3) || q.qget(player, real::GUARDIAN, qs::STEP11) {
        return;
    }
    set_complete(q, player);
    q.list[index].sp.a3q6.player_count += 1;
}

/// Send the current Guardian update unless the player's record suppresses it.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::GUARDIAN, int::GUARDIAN);
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if q.qget(player, real::GUARDIAN, qs::STEP11) {
        q.add_gossip(index, class, 5);
        return;
    }
    if q.qget(player, real::GUARDIAN, qs::COMPLETED) {
        if q.has_participated(index, player) {
            q.add_gossip(index, class, 6);
        }
        return;
    }
    let state = q.list[index].state;
    if state >= 6 {
        if q.qget(player, real::GUARDIAN, qs::JUST_COMPLETED) {
            q.add_gossip(index, class, 6);
        }
        return;
    }
    let line = STATE_MESSAGES[state as usize];
    if (0..8).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

fn lam_state(q: &Quests) -> u8 {
    if q.game_flag(real::LAM_ESEN, qs::JUST_COMPLETED) { 4 } else { 5 }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.old == KURAST_DOCKS {
        q.remove_player_from_quest(index, args);
        if matches!(q.list[index].state, 2 | 3) {
            let Some(player) = args.player else { return };
            let real = q.list[index].real;
            if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::STEP11) {
                return;
            }
            if q.list[index].prev < 3 {
                q.list[index].packet_flags = 0;
                q.set_prev_and_notify(index, 2, false);
            }
            q.list[index].state = lam_state(q);
            q.for_players(index, update_steps);
        }
    }
    let new = args.new;
    if new >= INTRO_LEVEL && q.list[index].not_intro && q.list[index].state == 0 {
        q.list[index].state = 1;
        q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
    }
    if new == DURANCE1 {
        let mut broadcast3 = false;
        let prev = q.list[index].prev;
        if prev == 2 || prev == 0 {
            q.list[index].packet_flags = 0;
            q.notify_with(index, 3, notify_player);
            broadcast3 = true;
        }
        if q.list[index].state != 1 {
            if broadcast3 {
                q.for_players(index, update_steps);
            }
            return;
        }
    } else {
        if new != DURANCE3 {
            return;
        }
        if q.list[index].prev != 4 {
            q.list[index].packet_flags = 0;
            q.notify_with(index, 4, notify_player);
        }
        if matches!(q.list[index].state, 4 | 5) {
            q.for_players(index, update_steps);
            return;
        }
    }
    q.list[index].state = lam_state(q);
    q.for_players(index, update_steps);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let npc = args.old as i16 as i32;
    let msg = args.new as i16 as i32;
    if !q.qget(player, real::GUARDIAN, qs::STEP11) && q.qget(player, real::GUARDIAN, qs::COMPLETED) {
        return;
    }
    if npc == ORMUS && msg == 0x274 {
        q.list[index].state = if q.game_flag(real::LAM_ESEN, qs::JUST_COMPLETED) { 2 } else { 3 };
        q.list[index].sp.a3q6.accepted_quest = true;
        q.send_npc_gossip(player, args.target, seeds);
        return;
    }
    if !(0x291..=0x297).contains(&msg) {
        return;
    }
    if q.qget(player, real::GUARDIAN, qs::STEP11) {
        if q.qget(player, real::GUARDIAN, qs::JUST_COMPLETED) {
            q.list[index].packet_flags = 0;
            q.set_prev_and_notify(index, 0xD, false);
            q.list[index].state = 7;
        }
        q.qunset(player, real::GUARDIAN, qs::STEP11);
        let guid = q.players[player].guid;
        guid_add(&mut q.list[index].guids, guid);
    }
    q.send_npc_gossip(player, args.target, seeds);
}

/// Send the state 4 update once and clear the timer flag.
pub fn timer(q: &mut Quests, index: usize, _tag: u8) -> bool {
    if q.list[index].prev != 4 {
        q.list[index].packet_flags = 0;
        q.notify_with(index, 4, notify_player);
    }
    q.list[index].sp.a3q6.quest_timer_active = false;
    true
}

/// Grant completion to an eligible party member.
fn member_set_completed(q: &mut Quests, index: usize, member: usize) {
    if q.qget(member, real::GUARDIAN, qs::COMPLETED) || q.players[member].room.is_none() || q.player_act(member) != Some(2) {
        return;
    }
    set_complete(q, member);
    q.list[index].sp.a3q6.player_count += 1;
}

/// Share completion with eligible party members.
fn propagate(q: &mut Quests, index: usize, player: usize) {
    let party = q.players[player].party;
    if !q.qget(player, real::GUARDIAN, qs::JUST_COMPLETED) || party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        member_set_completed(q, index, member);
    }
}

/// Check every player for missed completion.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::GUARDIAN, qs::COMPLETED) || q.qget(player, real::GUARDIAN, qs::STEP11) {
        return;
    }
    q.qset(player, real::GUARDIAN, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::GUARDIAN, 0);
}

/// Award credit for Mephisto and open the route to Act IV.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    q.list[index].state = 6;
    q.list[index].handlers |= 1 << ev::PLAYER_LEFT;
    if q.list[index].not_intro {
        if let Some(player) = args.player {
            if !q.qget(player, real::GUARDIAN, qs::COMPLETED) {
                if !q.qget(player, real::GUARDIAN, qs::STEP11) {
                    q.list[index].sp.a3q6.player_count += 1;
                }
                set_complete(q, player);
            }
        }
        q.for_players(index, check_durance3);
        q.for_players(index, propagate);
        q.for_players(index, cannot_complete);
        // The player links after ordinary treasure and before the Soulstones.
        for player in q.player_order() {
            if q.qget(player, real::GUARDIAN, qs::JUST_COMPLETED)
                && !seeds.attach_sound_now(q.players[player].client, 0x42)
            {
                q.sound(player, 0x42);
            }
        }
        if !q.list[index].sp.a3q6.quest_timer_active {
            q.add_timer(int::GUARDIAN, TimerFn::Quest(TIMER_UPDATE), 0xC);
            q.list[index].sp.a3q6.quest_timer_active = true;
        }
    }
    q.set_game_flag(real::GUARDIAN, qs::JUST_COMPLETED);
    let data = &q.list[index].sp.a3q6;
    if data.bridge_valid && q.unit(unit::OBJECT, data.bridge_guid).is_some() {
        let bridge = UnitRef { unit_type: unit::OBJECT, guid: data.bridge_guid };
        let delay = data.bridge_frames >> 8;
        q.request(Request::SetMode { unit: bridge, mode: 1 });
        q.request(Request::SetEvent { unit: bridge, event: 1, delay });
    }
    q.list[index].sp.a3q6.mephisto_approach_mode = 2;
    if let Some(target) = args.target {
        for _ in 0..q.list[index].sp.a3q6.player_count {
            if q.reward_drop(target.unit(), SOULSTONE, QUALITY_NORMAL, seeds) {
                q.list[index].sp.a3q6.soulstone_count += 1;
                q.list[index].sp.a3q6.soulstone_dropped = true;
            }
        }
    }
    q.notify_players_about_event(0xB);
}

/// Bridge event 7 checks for a player in the same room at a distance below 0x12.
pub fn mephisto_approach(q: &mut Quests, object: Target, player_near: bool) {
    let Some(index) = q.find(int::GUARDIAN) else { return };
    let unit = object.unit();
    if q.list[index].sp.a3q6.mephisto_approach_mode == 2 {
        if object.mode == 2 {
            return;
        }
        if player_near {
            match object.mode {
                0 => {
                    q.list[index].sp.a3q6.mephisto_anim_mode = 2;
                    q.request(Request::SetMode { unit, mode: 1 });
                }
                1 => {
                    q.list[index].sp.a3q6.mephisto_anim_mode = 2;
                    q.request(Request::SetMode { unit, mode: 2 });
                    q.request(Request::RemoveCollision { unit });
                }
                _ => {}
            }
        }
    }
    q.request(Request::SetEvent { unit, event: 7, delay: 0x18 });
}

/// Restore the bridge's mode.
pub fn init_mephisto_bridge(q: &mut Quests, object: Target) {
    let Some(index) = q.find(int::GUARDIAN) else { return };
    let data = &mut q.list[index].sp.a3q6;
    data.bridge2_valid = true;
    data.bridge2_guid = object.guid;
    let mode = data.mephisto_anim_mode;
    q.request(Request::SetMode { unit: object.unit(), mode });
    if mode != 2 {
        q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 0x14 });
    }
}

/// Register the Hell Gate using its room level and mode 1 animation length.
pub fn init_hell_gate(q: &mut Quests, object: Target, level: Option<i32>, frame_count1: u32) {
    if level == Some(OUTER_STEPPES) {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
        return;
    }
    let Some(index) = q.find(int::GUARDIAN) else { return };
    let data = &mut q.list[index].sp.a3q6;
    data.bridge_valid = true;
    data.bridge_guid = object.guid;
    data.bridge_frames = frame_count1;
    let mode = data.mephisto_approach_mode;
    q.request(Request::SetMode { unit: object.unit(), mode });
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state == 0 && quest.not_intro {
        quest.state = 1;
        quest.handlers |= 1 << ev::NPC_DEACTIVATE;
    }
    true
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::GUARDIAN, qs::COMPLETED) || q.qget(player, real::GUARDIAN, qs::STEP11) || q.qget(player, real::ABLE_ACT4, qs::COMPLETED) {
        q.set_game_flag(real::GUARDIAN, qs::JUST_COMPLETED);
        q.list[index].sp.a3q6.mephisto_approach_mode = 2;
        return;
    }
    const STEPS: [(u8, u8, u8); 8] = [
        (qs::STEP9, 5, 4),
        (qs::STEP8, 5, 3),
        (qs::STEP7, 5, 2),
        (qs::STEP6, 4, 4),
        (qs::STEP5, 4, 3),
        (qs::STEP4, 4, 2),
        (qs::STEP3, 2, 2),
        (qs::STEP2, 3, 2),
    ];
    for (step, state, prev) in STEPS {
        if q.qget(player, real::GUARDIAN, step) {
            q.list[index].state = state;
            q.list[index].prev = prev;
            return;
        }
    }
}

/// Place Natalya near the Durance until Mephisto dies, using her preset map AI.
pub fn init_natalya_start(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    if q.game_flag(real::GUARDIAN, qs::JUST_COMPLETED) {
        return;
    }
    let Some(index) = q.find(int::GUARDIAN) else { return };
    let data = &q.list[index].sp.a3q6;
    let alive = q.unit(unit::MONSTER, data.natalya_guid).is_some_and(|natalya| natalya.class == NATALYA);
    if data.natalya_spawned && alive {
        return;
    }
    let at = |radius| Spawn::MonsterAt { class: NATALYA, room: object.room, x: object.x, y: object.y, mode: 1, radius, flags: 0 };
    let natalya = match q.spawn(at(-1), seeds) {
        Some(natalya) => natalya,
        None => match q.spawn(at(3), seeds) {
            Some(natalya) => natalya,
            None => {
                q.list[index].sp.a3q6.natalya_spawned = false;
                return;
            }
        },
    };
    let data = &mut q.list[index].sp.a3q6;
    data.natalya_spawned = true;
    data.natalya_guid = natalya.guid;
    transfer_map_ai(q, index, natalya.unit());
}

fn transfer_map_ai(q: &mut Quests, index: usize, natalya: UnitRef) {
    q.list[index].sp.a3q6.map_ai.transfer(natalya, &mut q.requests);
}

/// Register Natalya's preset map AI when it includes a position.
pub fn setup_natalya_map_ai(q: &mut Quests, positions: Vec<(i32, i32, i32)>) {
    let Some(index) = q.find(int::GUARDIAN) else { return };
    q.list[index].sp.a3q6.map_ai.load(positions);
    let data = &q.list[index].sp.a3q6;
    if !data.natalya_spawned || q.unit(unit::MONSTER, data.natalya_guid).is_none() {
        return;
    }
    let natalya = UnitRef { unit_type: unit::MONSTER, guid: data.natalya_guid };
    transfer_map_ai(q, index, natalya);
}

/// Show the lost quest item state while a soulstone carrier is away and restore it on return.
pub fn notify_guardian_state(q: &mut Quests, restore: bool) {
    let Some(index) = q.find(int::GUARDIAN) else { return };
    if !(q.list[index].not_intro && q.list[index].state < 6) {
        return;
    }
    let state = if restore {
        q.list[index].sp.a3q6.prev_state_prev
    } else {
        q.list[index].sp.a3q6.prev_state_prev = q.list[index].prev;
        if q.single_player { 6 } else { 7 }
    };
    if q.list[index].state > 0 {
        q.notify_with(index, state, notify_player);
    } else {
        q.list[index].prev = state;
    }
}

/// Open the bridge and Hell Gate when the player travels to Act IV from another level.
pub fn open_bridges(q: &mut Quests) {
    let Some(index) = q.find(int::GUARDIAN) else { return };
    let data = &mut q.list[index].sp.a3q6;
    data.mephisto_approach_mode = 2;
    data.mephisto_anim_mode = 2;
    let data = q.list[index].sp.a3q6.clone();
    if data.bridge_valid && q.unit(unit::OBJECT, data.bridge_guid).is_some() {
        q.request(Request::SetMode { unit: UnitRef { unit_type: unit::OBJECT, guid: data.bridge_guid }, mode: 1 });
    }
    if data.bridge2_valid && q.unit(unit::OBJECT, data.bridge2_guid).is_some() {
        q.request(Request::SetMode { unit: UnitRef { unit_type: unit::OBJECT, guid: data.bridge2_guid }, mode: 2 });
    }
}
