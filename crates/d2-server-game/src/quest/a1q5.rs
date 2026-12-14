//! A1Q5 The Forgotten Tower. Reading the Moldy Tome in the Black Marsh starts the quest. The tower
//! (0x14) and Cellar Level 5 (0x19) advance it. The Countess's death credits players in the cellar
//! and triggers an effect at her chests.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, ev, gossip, guid_add, guid_remove, int, npc_info, qs, real, unit};

const FORGOTTEN_TOWER: i32 = 0x14;
const TOWER_CELLAR_5: i32 = 0x19;
const ROGUE_ENCAMPMENT: i32 = 1;
const TIMER_NOTIFY: u8 = 0;
/// Tower chest effect.
pub(crate) const MISSILE_TOWER_CHEST_SPAWNER: i32 = 332;
/// The Countess death actor (monster class 0x146).
const DEATH_ACTOR: i32 = 0x146;
/// Dead monster animation mode.
const MODE_DEAD: u8 = 12;
/// Capacity of each player tracking list.
const TRACK_CAP: usize = 0xC;

/// Tower visits, reward recipients and Countess chest locations.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub guids: Vec<u32>,
    pub talked_to_npc: bool,
    pub quest_completed: bool,
    pub players_for_reward: Vec<u32>,
    pub players_in_tower: Vec<u32>,
    pub reward_distributed: bool,
    pub death_effect_played: bool,
    /// Position of the Countess's death.
    pub countess_death: (i32, i32),
    /// Up to eight Countess chest IDs.
    pub chests: Vec<u32>,
    pub timer_armed: bool,
}

/// Fill the removed slot with the last entry.
fn untrack(list: &mut Vec<u32>, guid: u32) -> bool {
    guid_remove(list, guid)
}

fn track(list: &mut Vec<u32>, guid: u32) {
    if list.len() < TRACK_CAP {
        list.push(guid);
    }
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::LEVEL_CHANGE, ev::NPC_MESSAGE, ev::NPC_ACTIVATE, ev::PLAYER_LEFT, ev::MONSTER_KILLED, ev::STARTED_GAME]);
    quest.real = real::TOWER;
    quest.gossip = gossip::A1Q5;
    quest.prev = 0;
    quest.active = true;
    quest.state = 0;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.seq = SeqFilter::Quest;
    quest.kind = Kind::Tower;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    match event {
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::PLAYER_LEFT => player_left(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Send a quest update to the player.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::TOWER, qs::COMPLETED) && !q.qget(player, real::TOWER, qs::JUST_COMPLETED) && !q.qget(player, real::TOWER, qs::CANNOT_COMPLETE) {
        return;
    }
    q.send_quest_update(player, int::TOWER);
}

/// Copy the current step to the player's quest record.
fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::TOWER) {
        return;
    }
    let quest = &q.list[index];
    let step = match (quest.state, quest.prev) {
        (2, _) => qs::STEP2,
        (3, 1) => qs::STEP3,
        (3, 2) => qs::STEP4,
        (3, 3) => qs::STEP5,
        (3, 4) => qs::STEP6,
        _ => return,
    };
    q.qset(player, real::TOWER, step);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args) {
    let (npc, msg) = (args.old, args.new);
    if msg == 0x7F && q.list[index].not_intro {
        let mut changed = false;
        if q.list[index].sp.a1q5.talked_to_npc {
            if q.list[index].prev < 1 {
                changed = true;
                q.notify_with(index, 1, notify_player);
            }
            if q.list[index].prev == 3 {
                changed = true;
                q.notify_with(index, 2, notify_player);
                if q.list[index].state < 3 {
                    q.list[index].state = 3;
                }
            }
        }
        if q.list[index].state < 2 {
            q.list[index].state = 2;
            q.for_players(index, sync);
        } else if changed {
            q.for_players(index, sync);
        }
    }
    let town_npc = matches!(npc, 0x9A | 0x96 | 0x109 | 0x9B | 0x94 | 0x93);
    let reward_msg = matches!(msg, 0x90 | 0x8C | 0x91 | 0x8D | 0x8F | 0x8E);
    if !(town_npc && reward_msg) {
        return;
    }
    let Some(player) = args.player else { return };
    if q.qget(player, real::TOWER, qs::JUST_COMPLETED) && q.list[index].sp.a1q5.quest_completed {
        q.list[index].sp.a1q5.quest_completed = false;
        q.list[index].state = 5;
        q.sequence_filter(index);
    }
    let guid = q.players[player].guid;
    let data = &mut q.list[index].sp.a1q5;
    if untrack(&mut data.players_for_reward, guid) {
        track(&mut data.players_in_tower, guid);
    }
}

/// Remove the departing player from quest tracking.
fn player_left(q: &mut Quests, index: usize, args: &Args) {
    let guid = q.arg_guid(args);
    let data = &mut q.list[index].sp.a1q5;
    guid_remove(&mut data.guids, guid);
    untrack(&mut data.players_for_reward, guid);
    untrack(&mut data.players_in_tower, guid);
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    if !q.list[index].not_intro {
        return;
    }
    let Some(player) = args.player else { return };
    let completed = q.qget(player, real::TOWER, qs::COMPLETED);
    let just = q.qget(player, real::TOWER, qs::JUST_COMPLETED);
    if completed && !just {
        return;
    }
    let class = args.target.map_or(-1, |t| t.class);
    let guid = q.players[player].guid;
    let data = &q.list[index].sp.a1q5;
    let for_reward = data.players_for_reward.contains(&guid);
    let in_tower = data.players_in_tower.contains(&guid);
    if q.list[index].state >= 4 && !for_reward && !in_tower {
        return;
    }
    if for_reward {
        q.add_gossip(index, class, 2);
        return;
    }
    if completed && just {
        if in_tower {
            q.add_gossip(index, class, 3);
        }
        return;
    }
    const TABLE: [i32; 6] = [-1, -1, 0, 1, 2, 3];
    let Some(&line) = TABLE.get(q.list[index].state as usize) else { return };
    if (0..5).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Credit eligible players inside the tower.
fn reward_in_tower(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::TOWER) || q.players[player].level != Some(TOWER_CELLAR_5) {
        return;
    }
    let guid = q.players[player].guid;
    guid_add(&mut q.list[index].sp.a1q5.guids, guid);
    q.qset(player, real::TOWER, qs::COMPLETED);
    q.qset(player, real::TOWER, qs::JUST_COMPLETED);
}

/// Read the tome in mode 0 (`dead`) using its mode 1 animation length.
pub fn read_tower_tome(q: &mut Quests, player: usize, tome: Target, frame_count1: u32) -> bool {
    if tome.mode == 0 {
        q.request(Request::SetMode { unit: tome.unit(), mode: 1 });
        q.request(Request::SetEvent { unit: tome.unit(), event: 1, delay: frame_count1 >> 8 });
    }
    let Some(index) = q.find(int::TOWER) else { return false };
    if !q.list[index].not_intro {
        return false;
    }
    // Send object packet 0x27 with one hidden message (0x7F).
    q.send(player, npc_info(unit::OBJECT, tome.guid, &[(0, 0x7F)]));
    if q.list[index].state <= 1 {
        q.list[index].state = 2;
        if q.list[index].prev < 1 {
            q.list[index].sp.a1q5.talked_to_npc = true;
        }
    }
    false
}

/// Complete the quest for players still in the tower.
fn mark_complete_in_tower(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::TOWER, qs::COMPLETED) || q.players[player].room.is_none() {
        return;
    }
    if q.players[player].level == Some(TOWER_CELLAR_5) {
        q.qset(player, real::TOWER, qs::JUST_COMPLETED);
        q.qset(player, real::TOWER, qs::COMPLETED);
        q.qunset(player, real::TOWER, qs::REWARD_AWAITS);
        q.sound(player, 0x25);
        let guid = q.players[player].guid;
        track(&mut q.list[index].sp.a1q5.players_for_reward, guid);
    } else {
        q.qset(player, real::TOWER, qs::CANNOT_COMPLETE);
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    let (old, new) = (args.old, args.new);
    if q.list[index].not_intro {
        if new == FORGOTTEN_TOWER {
            let prev = if q.list[index].state == 0 {
                q.list[index].state = 2;
                3
            } else {
                if q.list[index].state > 3 || q.list[index].prev != 1 {
                    return;
                }
                4
            };
            q.notify_with(index, prev, notify_player);
            q.for_players(index, sync);
            return;
        }
        if new == TOWER_CELLAR_5 {
            if q.list[index].state >= 4 || q.list[index].prev == 2 {
                return;
            }
            if q.list[index].state != 3 {
                q.list[index].state = 3;
            }
            q.notify_with(index, 2, notify_player);
            q.for_players(index, sync);
            return;
        }
    }
    if old != ROGUE_ENCAMPMENT {
        return;
    }
    let Some(player) = args.player else { return };
    if q.list[index].state == 2 {
        if !q.qget(player, q.list[index].real, qs::COMPLETED) {
            q.list[index].state = 3;
        }
    } else if q.list[index].state == 5 && q.list[index].not_intro {
        let guid = q.players[player].guid;
        let data = &mut q.list[index].sp.a1q5;
        if untrack(&mut data.players_in_tower, guid) && data.players_in_tower.is_empty() && data.players_for_reward.is_empty() {
            q.list[index].active = false;
        }
    }
}

/// Update the tower tracking lists on area entry.
pub fn check_area_entry(q: &mut Quests, player: usize, area_flag: bool) {
    let Some(index) = q.find(int::TOWER) else { return };
    if !(q.list[index].not_intro && q.list[index].state < 4) {
        return;
    }
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) {
        return;
    }
    if area_flag {
        if matches!(q.list[index].state, 2 | 3) {
            q.qset(player, real, qs::REWARD_AWAITS);
        }
    } else if q.qget(player, real, qs::REWARD_AWAITS) && q.list[index].state != 3 {
        q.list[index].state = 3;
        q.notify_with(index, 1, notify_player);
        q.for_players(index, sync);
    }
}

/// Interpret sequence ID 3 as an internal quest number.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &q.list[index];
    if quest.state < 2 && quest.not_intro {
        return true;
    }
    if quest.state != 5 && quest.not_intro {
        return true;
    }
    q.chain(int::TOWER, Some(int::TOOLS))
}

/// Show reward dialogue to tracked players except at NPCs 0x9B and 0x93.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let guid = q.players[player].guid;
    q.list[index].sp.a1q5.players_for_reward.contains(&guid) && class != 0x9B && class != 0x93
}

/// Mark players who can no longer finish in this game.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if !q.qget(player, real::TOWER, qs::COMPLETED) {
        q.qset(player, real::TOWER, qs::CANNOT_COMPLETE);
        q.send_quest_state_packet(player, int::TOWER, 0);
    }
}

/// Share tower credit with eligible party members.
fn propagate_to_party(q: &mut Quests, _index: usize, player: usize) {
    if !q.qget(player, real::TOWER, qs::JUST_COMPLETED) {
        return;
    }
    let party = q.players[player].party;
    if party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        if q.qget(member, real::TOWER, qs::COMPLETED) || q.player_act(member) != Some(0) {
            continue;
        }
        q.qset(member, real::TOWER, qs::JUST_COMPLETED);
        q.qset(member, real::TOWER, qs::COMPLETED);
    }
}

/// Apply completion and optional sound to tracked players.
fn complete_tracked(q: &mut Quests, guids: &[u32], quest: u8, sound: u16) {
    for &guid in guids {
        let Some(player) = q.player_by_guid(guid) else { continue };
        if q.qget(player, quest, qs::COMPLETED) {
            continue;
        }
        q.qset(player, quest, qs::JUST_COMPLETED);
        q.qset(player, quest, qs::COMPLETED);
        if sound != 0 {
            q.sound(player, sound);
        }
    }
}

/// Notify players of completion when the timer expires.
fn timer_notify(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state == 5 {
        q.notify_with(index, 0xD, notify_player);
    }
    q.list[index].sp.a1q5.timer_armed = false;
    true
}

/// Spawn the death actor near the Countess or beside a chest. Each effect uses the chest ID as its
/// target X coordinate.
fn spawn_death_effect(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) {
    let data = &q.list[index].sp.a1q5;
    if !(data.reward_distributed && !data.death_effect_played) {
        return;
    }
    let death = data.countess_death;
    let mut actor = None;
    for guid in data.chests.clone() {
        let Some(chest) = q.unit(unit::OBJECT, guid) else { continue };
        if actor.is_none() {
            // Both attempts need an immediate result. Queuing a failed placement would
            // create a second, untracked actor after a successful fallback.
            let Some(base) = chest.room else { continue };
            for (x, y) in [death, (chest.x + 5, chest.y + 5)] {
                let Some(room) = seeds.room_at(0, x, y) else { continue };
                if room != base && !q.adjacent_rooms.get(&base).is_some_and(|near| near.contains(&room)) {
                    continue;
                }
                let spawn = Spawn::MonsterAt { class: DEATH_ACTOR, room: Some(room), x, y, mode: MODE_DEAD, radius: -1, flags: 8 };
                if let Some(unit) = seeds.spawn(&spawn) {
                    q.units.insert(unit.unit(), unit);
                    actor = Some(unit);
                    break;
                }
            }
        }
        let Some(owner) = actor else { continue };
        q.list[index].sp.a1q5.death_effect_played = true;
        if super::distance_to_coords(owner.x, owner.y, chest.x, chest.y) > 100 {
            continue;
        }
        let spawn = Spawn::Missile { class: MISSILE_TOWER_CHEST_SPAWNER, source: owner.unit(), x: chest.x, y: chest.y };
        let Some(missile) = seeds.spawn(&spawn) else { continue };
        q.units.insert(missile.unit(), missile);
        q.request(Request::MissileTargetX { unit: missile.unit(), value: guid });
        if let Some(room) = missile.room.or(owner.room) {
            // Keep the chest and its controller alive even if everyone leaves the cellar.
            q.request(Request::RoomPortalFlag { room, on: true });
        }
    }
}

/// Retry on the triggering unit while the reward has no death actor.
pub fn trigger_death_effect(q: &mut Quests, source: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::TOWER) else { return };
    spawn_death_effect(q, index, seeds);
    let data = &q.list[index].sp.a1q5;
    if data.reward_distributed && !data.death_effect_played {
        q.request(Request::SetEvent { unit: source.unit(), event: 7, delay: 10 });
    }
}

impl Data {
    /// A duplicate skips the whole initializer. A new chest beyond the limit still triggers it.
    pub(crate) fn register_chest(&mut self, guid: u32) -> bool {
        if self.chests.contains(&guid) {
            return false;
        }
        if self.chests.len() < 8 {
            self.chests.push(guid);
        }
        true
    }
}

/// Register up to eight chests and attempt the pending effect for each new chest.
pub fn init_countess_chest(q: &mut Quests, chest: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::TOWER) else { return };
    if q.list[index].sp.a1q5.register_chest(chest.guid) {
        trigger_death_effect(q, chest, seeds);
    }
}

/// Resolve the Countess kill and trigger chest effects.
fn monster_killed(q: &mut Quests, index: usize, args: &Args) {
    let Some(target) = args.target else { return };
    q.list[index].sp.a1q5.countess_death = (target.x, target.y);
    if q.list[index].not_intro {
        q.list[index].clear(ev::NPC_DEACTIVATE);
        q.list[index].state = 5;
        q.list[index].sp.a1q5.quest_completed = true;
        q.for_players(index, mark_complete_in_tower);
        q.set_game_flag(real::TOWER, qs::JUST_COMPLETED);
        if q.list[index].sp.a1q5.players_for_reward.is_empty() {
            q.list[index].active = false;
        } else {
            q.list[index].handlers |= 1 << ev::PLAYER_LEFT;
        }
        q.list[index].sp.a1q5.reward_distributed = true;
        q.list[index].clear(ev::MONSTER_KILLED);
        let real = q.list[index].real;
        q.set_game_flag(real, qs::JUST_COMPLETED);
        q.for_players(index, reward_in_tower);
        let guids = q.list[index].sp.a1q5.guids.clone();
        complete_tracked(q, &guids, real, 0x25);
        q.for_players(index, propagate_to_party);
        q.for_players(index, cannot_complete);
        q.add_timer(int::TOWER, TimerFn::Quest(TIMER_NOTIFY), 7);
    }
    let data = &q.list[index].sp.a1q5;
    if data.death_effect_played {
        return;
    }
    if data.reward_distributed && !data.chests.is_empty() {
        // The kill callback has no population access. The world must resolve the actor
        // before any chest missile can be created with that actor as its owner.
        q.request(Request::CountessDeathEffect { victim: target });
    } else {
        q.request(Request::SetEvent { unit: target.unit(), event: 7, delay: 10 });
    }
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::FINISHED_PREVIOUS) {
        return;
    }
    let (state, prev) = if q.qget(player, real::TOWER, qs::STEP4) {
        (3, 1)
    } else if q.qget(player, real::TOWER, qs::STEP6) {
        (3, 4)
    } else if q.qget(player, real::TOWER, qs::STEP5) {
        (2, 3)
    } else if q.qget(player, real::TOWER, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, real::TOWER, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Use mode 3 for the tome when the quest is no longer introduced.
pub fn init_tower_tome(q: &mut Quests, tome: Target) {
    match q.find(int::TOWER) {
        Some(index) if !q.list[index].not_intro => q.request(Request::SetMode { unit: tome.unit(), mode: 3 }),
        Some(_) => {}
        None => q.note("Objects_InitFn04_TowerTome without the quest (halts)"),
    }
}

/// Run the delayed tower completion notice.
pub fn timer(q: &mut Quests, index: usize, _tag: u8) -> bool {
    timer_notify(q, index)
}
