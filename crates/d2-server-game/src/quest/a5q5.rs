//! A5Q5 Rite of Passage. Qual-Kehk (0x203) sends players to the Arreat Summit. The altar awakens
//! three Ancients. Defeating them grants quest credit and experience to eligible players on the
//! summit and their Act V party members.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, ev, gossip, guid_remove, int, npc_info, qs, real, unit};

const LARZUK: i32 = 0x1FF;
const ANYA_TOWN: i32 = 0x200;
const MALAH: i32 = 0x201;
const QUAL_KEHK: i32 = 0x203;
const CAIN: i32 = 0x208;
const HARROGATH: i32 = 0x6D;
/// Arreat Summit level.
pub const ARREAT_SUMMIT: i32 = 0x78;
/// The three statue classes.
const STATUE_1: i32 = 0x1DA;
const STATUE_2: i32 = 0x1DB;
const STATUE_3: i32 = 0x1DC;
/// Ancient monster classes 0x21C..=0x21E map to death slots 2, 0 and 1.
const ANCIENT_FIRST: i32 = 0x21C;
/// Central effect for an Ancient's death.
pub(crate) const MISSILE_ANCIENT_DEATH_CENTER: i32 = 541;
/// Object placed where the last Ancient died.
pub(crate) const ANCIENTS_DEATH_OBJECT: i32 = 0x231;
/// [`TimerFn::Quest`] tag for resetting the statues.
pub const TIMER_RESET_STATUES: u8 = 0;
/// The spawn timer rejects statues in this hit recovery mode.
const GET_HIT: u8 = 4;
/// Sound attached to the attacker.
const SOUND_REFUSE: u16 = 0x13;

/// Summit battle, statue and resurrection state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub ancients_defeated: bool,
    pub qual_kehk_talked: bool,
    pub reset_timer_added: bool,
    /// Outstanding summit resets, including open player portals.
    pub resurrections: i32,
    pub ancients_active: bool,
    pub fight_started: bool,
    pub statue_guid: [u32; 3],
    /// Mode 1 frame count for each statue.
    pub statue_frames: [u32; 3],
    pub ancient_guid: [u32; 3],
    pub ancient_spawned: [bool; 3],
    pub statue_mode: [u8; 3],
    pub ancient_dead: [bool; 3],
    pub spawned_count: i32,
    pub alive: i32,
    pub ancients_spawned: bool,
    pub quest_completed: bool,
    pub altar_mode: u8,
    pub altar_guid: u32,
    pub players_on_summit: i32,
    pub summit_door_initialized: bool,
    pub summit_door_guid: u32,
    pub summit_door_mode: u8,
}

/// Continue with Eve of Destruction using internal ID 36.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME]);
    quest.gossip = gossip::A5Q5;
    quest.active = true;
    quest.state = 0;
    quest.real = real::RITE;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.seq = SeqFilter::Quest;
    quest.sp.a5q5 = Data::default();
    quest.kind = Kind::Rite;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
        }
        ev::LEVEL_CHANGE => changed_level(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            if args.target.is_none_or(|t| t.class as i16 as i32 != QUAL_KEHK) {
                return;
            }
            if !q.list[index].sp.a5q5.qual_kehk_talked {
                return;
            }
            q.notify_with(index, 1, notify_player);
            q.list[index].sp.a5q5.qual_kehk_talked = false;
        }
        ev::NPC_MESSAGE => message(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Send a quest update to the player.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::RITE, int::RITE);
}

/// Prompt at Qual-Kehk in state 1 until the player finishes the quest.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    class == QUAL_KEHK && q.list[index].state == 1 && !q.qget(player, real::RITE, qs::COMPLETED)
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
    q.chain(int::RITE, Some(real::RESCUE))
}

/// Progress and completion require level 20, 40 or 60 by difficulty.
fn level_needed(q: &Quests) -> i32 {
    (i32::from(q.difficulty) + 1) * 0x14
}

/// Copy the current step to the player's quest record.
fn update_step(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::RITE, qs::COMPLETED) || q.players[player].char_level < level_needed(q) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::RITE, qs::STEP2),
        3 => q.qset(player, real::RITE, qs::STEP3),
        _ => {}
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args) {
    let npc = args.old;
    let message = args.new as u16;
    match message {
        0x4EB9 if npc == QUAL_KEHK => {
            let quest = &q.list[index];
            if !quest.not_intro || quest.state != 1 {
                return;
            }
            q.list[index].state = 2;
            if q.list[index].prev != 1 {
                q.notify_with(index, 1, notify_player);
            }
            q.for_players(index, update_step);
            q.list[index].sp.a5q5.qual_kehk_talked = true;
            return;
        }
        0x4EB9 => {}
        0x4E22 => {
            let quest = &q.list[index];
            if quest.not_intro && quest.state < 4 && quest.prev != 3 {
                q.notify_with(index, 3, notify_player);
            }
            let data = &q.list[index].sp.a5q5;
            if data.resurrections > 0 || data.statue_mode.iter().any(|&mode| mode != 0) {
                return;
            }
            if prepare_ancients(q, index) {
                let data = &mut q.list[index].sp.a5q5;
                data.ancients_active = true;
                data.fight_started = true;
            }
            return;
        }
        0x4EC9 => {
            if let Some(player) = args.player {
                q.qset(player, real::RITE, qs::STEP4);
            }
            return;
        }
        _ => {}
    }
    let step = match (npc, message) {
        (LARZUK, 0x4EC7) => qs::STEP5,
        (CAIN, 0x4EC5) => qs::STEP6,
        (ANYA_TOWN, 0x4EC6) => qs::STEP7,
        (MALAH, 0x4EC8) => qs::STEP8,
        (QUAL_KEHK, 0x4EC4) => qs::STEP9,
        _ => return,
    };
    if let Some(player) = args.player {
        q.qset(player, real::RITE, step);
    }
}

/// Dialogue lines by state are -1, 0, 1, 2, 3, 4 and 0.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    const LINES: [i32; 7] = [-1, 0, 1, 2, 3, 4, 0];
    let Some(player) = args.player else { return };
    let r = real::RITE;
    let class = args.target.map_or(-1, |t| t.class);
    if !q.list[index].not_intro {
        return;
    }
    if q.qget(player, r, qs::COMPLETED) {
        let just_completed = q.qget(player, r, qs::JUST_COMPLETED);
        let step = match class {
            LARZUK => qs::STEP5,
            CAIN => qs::STEP6,
            ANYA_TOWN => qs::STEP7,
            MALAH => qs::STEP8,
            QUAL_KEHK => qs::STEP9,
            _ => return,
        };
        if !q.qget(player, r, step) {
            q.add_gossip(index, class, 5);
        } else if just_completed {
            q.add_gossip(index, class, 3);
        }
        return;
    }
    if (0x219..=0x21B).contains(&class) && !q.list[index].sp.a5q5.ancients_active {
        q.add_gossip(index, class, 4);
    }
    let Some(&line) = LINES.get(q.list[index].state as usize) else { return };
    if (0..9).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// The player's quest record precedes the award and any resulting party notices.
fn reward_experience(q: &mut Quests, player: usize, seeds: &mut dyn Seeds) {
    q.send_quest_info(player);
    let amount = match q.difficulty {
        1 => 20_000_000,
        2 => 40_000_000,
        _ => 1_400_000,
    };
    let client = q.players[player].client;
    if let Some(notices) = seeds.ancients_experience_now(client, amount) {
        q.out.extend(notices);
    } else {
        q.request(Request::AncientsExperience { client, amount });
    }
}

/// Grant completion to an eligible party member.
fn set_complete_for_party_member(q: &mut Quests, player: usize, seeds: &mut dyn Seeds) {
    let r = real::RITE;
    if q.qget(player, r, qs::COMPLETED) || q.players[player].char_level < level_needed(q) {
        return;
    }
    if q.players[player].room.is_none() || q.player_act(player) != Some(4) {
        return;
    }
    q.qset(player, r, qs::COMPLETED);
    q.qset(player, r, qs::JUST_COMPLETED);
    reward_experience(q, player, seeds);
}

/// Mark players who can no longer finish in this game.
fn set_cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    let r = real::RITE;
    if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::JUST_COMPLETED) {
        return;
    }
    q.qset(player, r, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::RITE, 0);
}

/// Credit level-qualified summit players and eligible party members.
fn on_ancients_defeated(q: &mut Quests, player: usize, seeds: &mut dyn Seeds) {
    if q.players[player].room.is_none() || q.players[player].char_level < level_needed(q) {
        return;
    }
    if q.players[player].level != Some(ARREAT_SUMMIT) {
        return;
    }
    let r = real::RITE;
    if q.qget(player, r, qs::COMPLETED) {
        return;
    }
    q.qset(player, r, qs::JUST_COMPLETED);
    q.qset(player, r, qs::COMPLETED);
    reward_experience(q, player, seeds);
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            set_complete_for_party_member(q, member, seeds);
        }
    }
}

/// Aim the fallen Ancient's death effect at its statue. The effect also needs the statue ID,
/// so a failed launch cannot be retried later as an ordinary missile.
fn fire_death_missile(q: &mut Quests, ancient: Target, statue_guid: u32, seeds: &mut dyn Seeds) {
    let Some(statue) = q.unit(unit::OBJECT, statue_guid) else { return };
    let spawn = Spawn::Missile { class: MISSILE_ANCIENT_DEATH_CENTER, source: ancient.unit(), x: statue.x, y: statue.y };
    if let Some(missile) = seeds.spawn(&spawn) {
        q.units.insert(missile.unit(), missile);
        q.request(Request::MissileTargetX { unit: missile.unit(), value: statue_guid });
    }
}

/// Update the battle and reward players after the last Ancient falls.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let data = &q.list[index].sp.a5q5;
    if !(data.fight_started && data.ancients_active && data.resurrections == 0) {
        return;
    }
    if !data.reset_timer_added {
        q.list[index].sp.a5q5.reset_timer_added = true;
        q.add_timer(int::RITE, TimerFn::Quest(TIMER_RESET_STATUES), 2);
    }
    let Some(target) = args.target else { return };
    let slot = match target.class {
        0x21C => 2,
        0x21D => 0,
        0x21E => 1,
        _ => return,
    };
    let data = &mut q.list[index].sp.a5q5;
    data.ancient_dead[slot] = true;
    let statue_guid = data.statue_guid[slot];
    fire_death_missile(q, target, statue_guid, seeds);
    q.notify_players_about_event(0x12);
    let data = &mut q.list[index].sp.a5q5;
    data.alive -= 1;
    if data.alive != 0 {
        return;
    }
    data.ancients_defeated = true;
    if !q.list[index].not_intro {
        return;
    }
    let r = real::RITE;
    if let Some(player) = args.player {
        if !q.qget(player, r, qs::COMPLETED) && q.players[player].char_level >= level_needed(q) {
            q.qset(player, r, qs::COMPLETED);
            q.qset(player, r, qs::JUST_COMPLETED);
            reward_experience(q, player, seeds);
        }
    }
    for player in q.player_order() {
        on_ancients_defeated(q, player, seeds);
    }
    q.for_players(index, set_cannot_complete);
    q.list[index].state = 5;
    let spawn = Spawn::Object { class: ANCIENTS_DEATH_OBJECT, room: target.room, x: target.x, y: target.y, mode: 0 };
    q.spawn(spawn, seeds);
    q.chain(int::RITE, Some(real::RESCUE));
    if q.list[index].prev != 0xD {
        q.notify_with(index, 0xD, notify_player);
    }
}

/// Update quest progress when the player changes areas.
fn changed_level(q: &mut Quests, index: usize, args: &Args) {
    if args.old == HARROGATH {
        q.remove_player_from_quest(index, args);
        if !q.list[index].not_intro {
            return;
        }
        if q.list[index].state == 2 {
            let Some(player) = args.player else { return };
            if q.qget(player, real::RITE, qs::COMPLETED) {
                return;
            }
            q.list[index].state = 3;
            if q.list[index].prev != 1 {
                q.notify_with(index, 1, notify_player);
            }
            q.for_players(index, update_step);
        }
    }
    if args.new != ARREAT_SUMMIT {
        return;
    }
    let mut broadcast = false;
    if q.list[index].prev < 2 && q.list[index].state > 2 {
        q.notify_with(index, 2, notify_player);
        broadcast = true;
    }
    if q.list[index].state < 3 {
        q.list[index].state = 3;
        q.for_players(index, update_step);
    } else if broadcast {
        q.for_players(index, update_step);
    }
    let data = &q.list[index].sp.a5q5;
    if data.ancients_defeated || !data.summit_door_initialized || data.summit_door_mode != 0 {
        return;
    }
    if let Some(door) = q.unit(unit::OBJECT, data.summit_door_guid) {
        q.list[index].sp.a5q5.summit_door_mode = 2;
        q.request(Request::SetMode { unit: door.unit(), mode: 1 });
    }
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let r = real::RITE;
    if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS) {
        q.list[index].sp.a5q5.quest_completed = true;
        return;
    }
    let state = if q.qget(player, r, qs::STEP3) {
        3
    } else if q.qget(player, r, qs::STEP2) {
        2
    } else {
        return;
    };
    let quest = &mut q.list[index];
    quest.prev = 1;
    quest.state = state;
}

/// Every two ticks, restore fallen Ancients' statues to mode 1 and schedule event 1 after
/// `FrameCnt[1] >> 8` frames. Retry while a statue is missing.
pub fn timer(q: &mut Quests, index: usize, _tag: u8, _seeds: &mut dyn Seeds) -> bool {
    let data = &q.list[index].sp.a5q5;
    if data.resurrections == 0 && data.fight_started {
        let mut missing = false;
        for slot in 0..3 {
            let data = &q.list[index].sp.a5q5;
            if !data.ancient_dead[slot] {
                continue;
            }
            let Some(statue) = q.unit(unit::OBJECT, data.statue_guid[slot]) else {
                missing = true;
                continue;
            };
            let delay = data.statue_frames[slot] >> 8;
            q.request(Request::SetMode { unit: statue.unit(), mode: 1 });
            q.request(Request::SetEvent { unit: statue.unit(), event: 1, delay });
            let data = &mut q.list[index].sp.a5q5;
            data.ancient_dead[slot] = false;
            data.statue_mode[slot] = 2;
        }
        if missing {
            return false;
        }
    }
    q.list[index].sp.a5q5.reset_timer_added = false;
    true
}

/// Return false if the Ancient has already left the unit table.
fn kill_and_remove_ancient(q: &mut Quests, guid: u32) -> bool {
    let Some(mut ancient) = q.unit(unit::MONSTER, guid) else { return false };
    q.request(Request::ResetAncient { guid });
    if ancient.room.take().is_some() {
        ancient.mode = crate::monster::ai::mode::DEAD as u8;
        q.units.insert(ancient.unit(), ancient);
    }
    true
}

/// Require all three statues before starting the battle.
fn prepare_ancients(q: &mut Quests, index: usize) -> bool {
    let mut statues = [Target::default(); 3];
    for slot in 0..3 {
        let Some(statue) = q.unit(unit::OBJECT, q.list[index].sp.a5q5.statue_guid[slot]) else { return false };
        statues[slot] = statue;
        if let Some(room) = statue.room {
            q.request(Request::RoomPortalFlag { room, on: true });
        }
    }
    for (slot, statue) in statues.iter().enumerate() {
        q.request(Request::SetMode { unit: statue.unit(), mode: 3 });
        q.request(Request::RemoveCollision { unit: statue.unit() });
        q.request(Request::SetEvent { unit: statue.unit(), event: 7, delay: 0x14 });
        q.list[index].sp.a5q5.statue_mode[slot] = 3;
    }
    let data = &mut q.list[index].sp.a5q5;
    data.spawned_count = 0;
    data.alive = 0;
    true
}

/// Reset the summit arena and restore the statues.
fn reset_arena(q: &mut Quests, index: usize) {
    for slot in 0..3 {
        if !q.list[index].sp.a5q5.ancient_spawned[slot] {
            continue;
        }
        let guid = q.list[index].sp.a5q5.ancient_guid[slot];
        if kill_and_remove_ancient(q, guid) {
            let data = &mut q.list[index].sp.a5q5;
            data.spawned_count -= 1;
            data.alive -= 1;
        } else {
            q.request(Request::RemoveInactive { act: super::hooks::ACT_V, unit_type: unit::MONSTER, class: ANCIENT_FIRST + slot as i32 });
        }
        q.list[index].sp.a5q5.ancient_spawned[slot] = false;
    }
    q.list[index].sp.a5q5.ancients_spawned = false;
    for slot in 0..3 {
        q.list[index].sp.a5q5.ancient_dead[slot] = false;
        if let Some(statue) = q.unit(unit::OBJECT, q.list[index].sp.a5q5.statue_guid[slot]) {
            q.request(Request::SetMode { unit: statue.unit(), mode: 0 });
        }
        q.list[index].sp.a5q5.statue_mode[slot] = 0;
    }
    q.list[index].sp.a5q5.altar_mode = 0;
    if let Some(altar) = q.unit(unit::OBJECT, q.list[index].sp.a5q5.altar_guid) {
        q.request(Request::SetMode { unit: altar.unit(), mode: 0 });
    }
}

/// Statue event 7 spawns its Ancient (superunique index 0x2B..=0x2D) at the statue. Retry every ten
/// frames.
pub fn spawn_ancient_timer(q: &mut Quests, statue: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::RITE) else { return };
    if statue.mode == GET_HIT || q.list[index].sp.a5q5.spawned_count >= 3 {
        return;
    }
    let (super_unique, slot) = match statue.class {
        STATUE_1 => (0x2D, 1),
        STATUE_2 => (0x2B, 0),
        STATUE_3 => (0x2C, 2),
        _ => return,
    };
    if q.list[index].sp.a5q5.resurrections > 0 {
        reset_arena(q, index);
        return;
    }
    let spawn = Spawn::SuperUnique { super_unique, room: statue.room, x: statue.x, y: statue.y };
    let Some(ancient) = q.spawn_now(&spawn, seeds) else {
        q.request(Request::SetEvent { unit: statue.unit(), event: 7, delay: 10 });
        return;
    };
    q.request(Request::SetMode { unit: statue.unit(), mode: 4 });
    let data = &mut q.list[index].sp.a5q5;
    data.statue_mode[slot] = 4;
    let at = data.spawned_count as usize;
    if at < 3 {
        data.ancient_spawned[at] = true;
        data.ancient_guid[at] = ancient.guid;
    }
    data.spawned_count += 1;
    data.alive += 1;
    data.ancients_spawned = true;
}

/// Reset the arena when a player dies on the summit and track the death until departure.
pub fn on_player_death(q: &mut Quests, player: usize) {
    if q.players[player].level == Some(ARREAT_SUMMIT) {
        reset_for_summit_unit(q);
    }
}

/// Opening a player portal on the summit has the same effect as a death there.
pub(crate) fn reset_for_summit_unit(q: &mut Quests) {
    let Some(index) = q.find(int::RITE) else { return };
    let data = &mut q.list[index].sp.a5q5;
    if data.ancients_defeated {
        return;
    }
    data.resurrections += 1;
    data.fight_started = false;
    data.ancients_active = false;
    reset_arena(q, index);
}

/// Decrement the resurrection count and resume an active battle once it reaches zero.
pub fn on_player_leave_arreat_summit(q: &mut Quests, player: usize) {
    if q.players[player].level == Some(ARREAT_SUMMIT) {
        leave_summit(q);
    }
}

/// A portal closing after victory still decrements the count.
pub(crate) fn leave_summit(q: &mut Quests) {
    let Some(index) = q.find(int::RITE) else { return };
    let data = &mut q.list[index].sp.a5q5;
    data.resurrections -= 1;
    if data.resurrections == 0 && data.ancients_active {
        data.fight_started = true;
    }
}

/// Check for a quest whose battle has yet to begin.
pub fn fight_not_started(q: &Quests) -> bool {
    q.find(int::RITE).is_some_and(|index| !q.list[index].sp.a5q5.fight_started)
}

/// Return the number of outstanding resurrections.
pub fn ancients_state(q: &Quests) -> i32 {
    q.find(int::RITE).map_or(0, |index| q.list[index].sp.a5q5.resurrections)
}

/// Read the fight started flag.
pub fn is_ancients_active(q: &Quests) -> bool {
    q.find(int::RITE).is_some_and(|index| q.list[index].sp.a5q5.fight_started)
}

/// True after the Ancients have spawned and none remain alive.
pub fn are_ancients_ready_to_fight(q: &Quests) -> bool {
    q.find(int::RITE).is_some_and(|index| {
        let data = &q.list[index].sp.a5q5;
        data.ancients_spawned && data.alive == 0
    })
}

/// Search the spawned Ancients by class.
pub fn find_ancient_by_class(q: &Quests, class: i32) -> Option<Target> {
    let index = q.find(int::RITE)?;
    let data = &q.list[index].sp.a5q5;
    let count = data.spawned_count.clamp(0, 3) as usize;
    data.ancient_guid[..count].iter().filter_map(|&guid| q.unit(unit::MONSTER, guid)).find(|ancient| ancient.class == class)
}

/// The quest is introduced and the Ancients are undefeated.
pub fn check_quest_not_started(q: &Quests) -> bool {
    q.find(int::RITE).is_some_and(|index| q.list[index].not_intro && !q.list[index].sp.a5q5.ancients_defeated)
}

/// Map statues 2, 3 and 1 to slots 0, 1 and 2. Store the mode 1 frame count and apply the statue's
/// animation mode.
pub fn init_statue(q: &mut Quests, slot: usize, statue: Target, frame_count1: u32) {
    let Some(index) = q.find(int::RITE) else { return };
    let data = &mut q.list[index].sp.a5q5;
    data.statue_guid[slot] = statue.guid;
    data.statue_frames[slot] = frame_count1;
    let mode_slot = match statue.class {
        STATUE_1 => 1,
        STATUE_2 => 0,
        STATUE_3 => 2,
        _ => return,
    };
    let mode = data.statue_mode[mode_slot];
    q.request(Request::SetMode { unit: statue.unit(), mode });
}

/// Play the statue interaction sound.
pub fn trigger_sound(q: &mut Quests, op: &ObjectOperate) -> i32 {
    q.sound(op.player, SOUND_REFUSE);
    0
}

/// Initialize the Ancients' altar.
pub fn init_altar(q: &mut Quests, altar: Target) {
    let Some(index) = q.find(int::RITE) else { return };
    let data = &mut q.list[index].sp.a5q5;
    data.altar_guid = altar.guid;
    let mode = data.altar_mode;
    q.request(Request::SetMode { unit: altar.unit(), mode });
}

/// Restore the Ancients' door mode.
pub fn init_ancients_door(q: &mut Quests, door: Target) {
    let Some(index) = q.find(int::RITE) else { return };
    let mode = if q.list[index].sp.a5q5.quest_completed { 2 } else { 0 };
    q.request(Request::SetMode { unit: door.unit(), mode });
}

/// Remove the player's portal pair if the portal is on the summit.
fn boot_player_from_summit(q: &mut Quests, player: usize, seeds: &mut dyn Seeds) {
    let client = q.players[player].client;
    if seeds.portal_level(client) == Some(ARREAT_SUMMIT) {
        q.request(Request::DestroyPortal { client });
    }
}

/// Check every player for summit portals.
pub fn boot_all_players_from_summit(q: &mut Quests, seeds: &mut dyn Seeds) {
    for player in q.player_order() {
        boot_player_from_summit(q, player, seeds);
    }
}

/// Activate a neutral altar (mode 0) to summon the Ancients.
pub fn altar_activate(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> i32 {
    let Some(index) = q.find(int::RITE) else { return 0 };
    if op.object.mode != 0 {
        return 0;
    }
    let info = npc_info(op.object.unit_type, op.object.guid, &[(0, 0x4E22)]);
    if !q.list[index].not_intro {
        if q.list[index].sp.a5q5.resurrections > 0 {
            boot_all_players_from_summit(q, seeds);
        }
        q.send(op.player, info);
    } else if q.list[index].state < 4 {
        if q.list[index].sp.a5q5.resurrections > 0 {
            boot_all_players_from_summit(q, seeds);
        }
        q.send(op.player, info);
        if q.list[index].state < 2 {
            q.list[index].state = 2;
        }
        if q.list[index].prev != 3 {
            // Preserve the packet flags for this broadcast.
            q.set_prev_and_notify(index, 3, true);
        }
    }
    q.request(Request::SetMode { unit: op.object.unit(), mode: 1 });
    q.list[index].sp.a5q5.altar_mode = 2;
    0
}

/// Activate the Worldstone portal.
pub fn worldstone_portal_activate(q: &mut Quests, op: &ObjectOperate) -> i32 {
    let Some(index) = q.find(int::RITE) else { return 0 };
    let r = real::RITE;
    if !q.qget(op.player, r, qs::COMPLETED) && !q.qget(op.player, r, qs::REWARD_AWAITS) {
        q.sound(op.player, SOUND_REFUSE);
        return 0;
    }
    let data = &q.list[index].sp.a5q5;
    if (q.list[index].not_intro && !data.ancients_defeated) || (data.ancients_spawned && !data.ancients_defeated) {
        q.sound(op.player, SOUND_REFUSE);
        return 0;
    }
    match op.object.mode {
        0 => {
            q.request(Request::SetMode { unit: op.object.unit(), mode: 1 });
            if let Some(room) = op.object.room {
                q.request(Request::RoomPortalFlag { room, on: true });
            }
            q.request(Request::SetEvent { unit: op.object.unit(), event: 1, delay: op.frame_count1 >> 8 });
        }
        2 => {
            let client = q.players[op.player].client;
            q.request(Request::TakeRoomStairs { client, room: op.object.room });
            if let Some(room) = op.object.room {
                q.request(Request::RoomPortalFlag { room, on: false });
            }
        }
        _ => {}
    }
    0
}

/// Reset an ongoing battle if no living player remains on the summit.
pub fn on_player_leaves_summit(q: &mut Quests, player: usize, seeds: &mut dyn Seeds) {
    if q.players[player].room.is_none() || q.players[player].level != Some(ARREAT_SUMMIT) {
        return;
    }
    let Some(index) = q.find(int::RITE) else { return };
    if !q.list[index].not_intro {
        return;
    }
    let data = &q.list[index].sp.a5q5;
    if !(data.resurrections == 0 && !data.ancients_defeated && data.fight_started) {
        return;
    }
    // Include the departing player in the count of living summit players.
    let mut count = 0;
    for p in q.player_order() {
        let client = q.players[p].client;
        if q.players[p].room.is_some() && q.players[p].level == Some(ARREAT_SUMMIT) && seeds.player_alive(client) {
            count += 1;
        }
    }
    let data = &mut q.list[index].sp.a5q5;
    data.players_on_summit = count;
    if count != 0 {
        return;
    }
    data.fight_started = false;
    data.ancients_active = false;
    reset_arena(q, index);
}

/// Show message 0x4EC9 once to players who completed the quest.
pub fn quest_state_query(q: &mut Quests, op: &ObjectOperate) -> i32 {
    let r = real::RITE;
    if q.qget(op.player, r, qs::COMPLETED) && !q.qget(op.player, r, qs::STEP4) {
        q.send(op.player, npc_info(op.object.unit_type, op.object.guid, &[(0, 0x4EC9)]));
    }
    0
}

/// Initialize the summit door.
pub fn init_summit_door(q: &mut Quests, door: Target) {
    let Some(index) = q.find(int::RITE) else { return };
    let data = &mut q.list[index].sp.a5q5;
    data.summit_door_initialized = true;
    data.summit_door_guid = door.guid;
    let mode = data.summit_door_mode;
    q.request(Request::SetMode { unit: door.unit(), mode });
    let data = &mut q.list[index].sp.a5q5;
    if data.ancients_defeated || data.summit_door_mode == 2 {
        return;
    }
    data.summit_door_mode = 2;
    q.request(Request::SetMode { unit: door.unit(), mode: 1 });
}

/// Open stairs (mode 2) also run the operating logic (mode 1).
pub fn worldstone_stair_portal(q: &mut Quests, op: &ObjectOperate) -> i32 {
    let Some(index) = q.find(int::RITE) else { return 0 };
    let door = op.object.unit();
    let defeated = q.list[index].sp.a5q5.ancients_defeated;
    match op.object.mode {
        mode @ (1 | 2) => {
            if mode == 2 {
                if !defeated {
                    q.sound(op.player, SOUND_REFUSE);
                } else if q.list[index].sp.a5q5.ancients_spawned {
                    q.request(Request::SetMode { unit: door, mode: 0 });
                    q.list[index].sp.a5q5.summit_door_mode = 0;
                }
            }
            if !defeated {
                q.sound(op.player, SOUND_REFUSE);
                q.request(Request::SetMode { unit: door, mode: 2 });
                return 0;
            }
            q.list[index].sp.a5q5.summit_door_mode = 0;
            q.request(Request::SetMode { unit: door, mode: 0 });
        }
        0 => {
            if !defeated {
                q.request(Request::SetMode { unit: door, mode: 1 });
                q.list[index].sp.a5q5.summit_door_mode = 2;
                return 0;
            }
            let client = q.players[op.player].client;
            q.request(Request::TakeRoomStairs { client, room: op.object.room });
        }
        _ => {}
    }
    0
}
