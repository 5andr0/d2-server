//! A5Q2 Rescue on Mount Arreat. Qual-Kehk (0x203) asks for his men (0x216) behind the barricades
//! (0x1B2) in the Frigid Highlands. Rescue at least twelve. Fifteen survivors earn three runes,
//! fourteen earn two and fewer earn one.

use super::quests::handlers;
use super::{Args, Kind, ModeFilter, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, UnitRef, ev, gossip, guid_add, guid_remove, int, qs, quest_state, real, unit, unset_steps};

const QUAL_KEHK: i32 = 0x203;
pub(crate) const PRISONER: i32 = 0x216;
const BARRICADE: i32 = 0x1B2;
/// The town portal object the freed men leave through.
const PORTAL: i32 = 0xBD;
const HARROGATH: i32 = 0x6D;
/// Frigid Highlands and Arreat Plateau level IDs.
const RESCUE_LEVELS: [i32; 2] = [0x6F, 0x70];
/// Dying (0) and dead (12) monster modes.
const MODE_DEATH: u8 = 0;
const MODE_DEAD: u8 = 12;
/// Reward runes in grant order, r07 through r09.
const REWARDS: [u32; 3] = [0x2037_3072, 0x2038_3072, 0x2039_3072];
const QUALITY_NORMAL: u8 = 2;

/// Three prisoner groups, their escape portals and rescue counts.
#[derive(Clone, Debug, Default)]
pub struct Data {
    /// Players tracked by the rescue quest.
    pub guids: Vec<u32>,
    /// Set on acceptance and cleared when the conversation ends.
    pub accepted: bool,
    pub group_spawned: [bool; 3],
    pub barricade_pos: [(i32, i32); 3],
    pub total_prisoners: i32,
    pub killed_by_monsters: i32,
    pub freed: i32,
    /// Five prisoners per group. Empty slots cannot match a zero ID.
    pub prisoner_guids: [Option<u32>; 15],
    pub portal_guid: [Option<u32>; 3],
    pub portal_spawned: [bool; 3],
    pub timer_count: [i32; 3],
    pub group_killed: [bool; 3],
    pub arrived: [bool; 3],
    pub group_complete: [bool; 3],
    pub kill_count: [i32; 3],
    pub wussie_guids: Vec<u32>,
}

/// Use internal sequence ID 33 and no custom log filter.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME, ev::JOINED_GAME]);
    quest.gossip = gossip::A5Q2;
    quest.active = true;
    quest.state = 0;
    quest.real = real::RESCUE;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.seq = SeqFilter::Quest;
    quest.sp.a5q2 = Data::default();
    quest.kind = Kind::Rescue;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
            guid_remove(&mut q.list[index].sp.a5q2.guids, guid);
        }
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            if args.target.map_or(true, |t| t.class as i16 as i32 != QUAL_KEHK) {
                return;
            }
            let data = &q.list[index].sp.a5q2;
            if !(data.accepted && data.killed_by_monsters < 5) {
                return;
            }
            q.notify_with(index, 1, notify_player);
            q.list[index].sp.a5q2.accepted = false;
            q.list[index].clear(ev::NPC_DEACTIVATE);
        }
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => {
            // Apply the joining player's quest state.
            if let Some(player) = args.player {
                q.qunset(player, real::RESCUE, qs::STEP4);
            }
        }
        _ => {}
    }
}

/// Send a quest update to the player.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::RESCUE, int::RESCUE);
}

/// Remaining prisoner count for packet 0x5D.
pub fn remaining_prisoners(data: &Data) -> u16 {
    let unspawned = data.group_spawned.iter().filter(|&&spawned| !spawned).count() as i32 * 5;
    (unspawned + data.total_prisoners - data.freed - data.killed_by_monsters).max(0) as u16
}

/// Check Qual-Kehk's offer or reward and whether the captives still need help.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    match class {
        QUAL_KEHK if q.list[index].state == 1 => !q.done(player, real::RESCUE),
        QUAL_KEHK => q.qget(player, real::RESCUE, qs::REWARD_AWAITS),
        PRISONER => !q.done(player, real::RESCUE),
        _ => false,
    }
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
    q.chain(int::RESCUE, Some(real::SPOKE_TO_MALACHAI))
}

/// Copy the current step to the player's quest record.
fn update_step(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::RESCUE) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::RESCUE, qs::STEP2),
        3 => q.qset(player, real::RESCUE, qs::STEP3),
        _ => {}
    }
}

/// Use step 5 for fifteen survivors, step 6 for fourteen and step 7 otherwise.
fn tier(freed: i32) -> u8 {
    match freed {
        0xF => qs::STEP5,
        0xE => qs::STEP6,
        _ => qs::STEP7,
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.old != QUAL_KEHK {
        return;
    }
    match args.new as u16 {
        0x4E80 => {
            q.list[index].sp.a5q2.accepted = true;
            q.list[index].state = 2;
            q.for_players(index, update_step);
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x4E8E if q.qget(player, real::RESCUE, qs::REWARD_AWAITS) => {
            if q.qget(player, real::RESCUE, qs::JUST_COMPLETED) {
                if q.list[index].state != 5 {
                    q.list[index].state = 5;
                    q.sequence_filter(index);
                    q.list[index].packet_flags = 0;
                    q.set_prev_and_notify(index, 0xD, false);
                }
                q.list[index].clear(ev::NPC_DEACTIVATE);
            }
            let count = if q.qget(player, real::RESCUE, qs::STEP6) {
                2
            } else if q.qget(player, real::RESCUE, qs::STEP7) {
                1
            } else {
                3
            };
            // Attempt the whole tier before spending the claim. A required ground drop counts
            // as a grant, and only a completely failed attempt can be retried.
            let client = q.players[player].client;
            let mut granted = false;
            for &code in &REWARDS[..count] {
                granted |= seeds.reward_item_now(client, code, 0, QUALITY_NORMAL, true).is_some();
            }
            if granted {
                q.qset(player, real::RESCUE, qs::COMPLETED);
                q.qunset(player, real::RESCUE, qs::REWARD_AWAITS);
                unset_steps(q.rec_mut(player), real::RESCUE);
                let guid = q.players[player].guid;
                guid_add(&mut q.list[index].guids, guid);
                q.send(player, quest_state(int::RESCUE, 2, 0, 0));
            }
            q.send_npc_gossip(player, args.target, seeds);
        }
        _ => {}
    }
}

/// States 0..=5 select lines -1 and 0..=4. Subsequent item codes exceed the dialogue limit of 0xC.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let line = if q.qget(player, real::RESCUE, qs::REWARD_AWAITS) {
        3
    } else {
        if q.has_participated(index, player) {
            q.add_gossip(index, class, 4);
            return;
        }
        let quest = &q.list[index];
        let just_completed = q.qget(player, real::RESCUE, qs::JUST_COMPLETED);
        if q.qget(player, real::RESCUE, qs::COMPLETED) || (quest.state >= 4 && !just_completed) || !quest.not_intro {
            return;
        }
        let line: i64 = match quest.state {
            0 => -1,
            state @ 1..=5 => i64::from(state) - 1,
            _ => return,
        };
        if line == 2 && class == QUAL_KEHK {
            if q.qget(player, real::RESCUE, qs::STEP4) {
                q.add_gossip(index, QUAL_KEHK, 5);
                return;
            }
        } else if !(0..0xC).contains(&line) {
            return;
        }
        line as usize
    };
    q.add_gossip(index, class, line);
}

/// Find the prisoner's barricade group.
pub fn find_group(data: &Data, guid: u32) -> Option<usize> {
    data.prisoner_guids.iter().position(|&slot| slot == Some(guid)).map(|slot| slot / 5)
}

fn count_group_kill(data: &mut Data, group: usize) {
    data.kill_count[group] += 1;
    if data.kill_count[group] >= 5 {
        data.group_killed[group] = true;
    }
}

/// Mark players who can no longer finish in this game.
fn set_cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.done(player, real::RESCUE) || q.qget(player, real::RESCUE, qs::JUST_COMPLETED) {
        return;
    }
    q.qset(player, real::RESCUE, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::RESCUE, 0);
}

/// A destroyed barricade frees living prisoners within collision distance 0xF. Count tracked deaths
/// by group and other kills as losses.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    if !q.list[index].not_intro {
        return;
    }
    let target = args.target;
    let guid = target.map(|t| t.guid);
    if target.map_or(true, |t| t.class != BARRICADE) {
        let data = &mut q.list[index].sp.a5q2;
        if guid.is_some_and(|guid| data.wussie_guids.contains(&guid)) {
            if let Some(group) = guid.and_then(|guid| find_group(data, guid)) {
                count_group_kill(data, group);
            }
            return;
        }
        data.killed_by_monsters += 1;
    } else if let Some(barricade) = target {
        if let Some(room) = barricade.room {
            q.request(Request::RoomPortalFlag { room, on: true });
            let at = barricade.unit();
            for man in seeds.monsters_near(at, PRISONER, at, 0xF, ModeFilter::Except(MODE_DEAD, MODE_DEATH)) {
                let data = &mut q.list[index].sp.a5q2;
                data.wussie_guids.push(man.guid);
                data.freed += 1;
            }
        }
    }
    if q.list[index].sp.a5q2.killed_by_monsters >= 5 && q.list[index].prev != 0xC {
        q.notify_with(index, 0xC, notify_player);
        q.list[index].sp.a5q2.accepted = false;
        q.for_players(index, set_cannot_complete);
    }
    let data = &mut q.list[index].sp.a5q2;
    if let Some(group) = guid.and_then(|guid| find_group(data, guid)) {
        count_group_kill(data, group);
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if RESCUE_LEVELS.contains(&args.new) && q.list[index].not_intro && q.list[index].sp.a5q2.killed_by_monsters < 5 {
        let advanced = matches!(q.list[index].state, 1 | 2);
        if advanced {
            q.list[index].state = 3;
        }
        if q.list[index].prev == 0 {
            q.notify_with(index, 1, notify_player);
            q.list[index].clear(ev::NPC_DEACTIVATE);
        } else if !advanced {
            return;
        }
        q.for_players(index, update_step);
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
    if q.done(player, real::RESCUE) {
        return;
    }
    q.list[index].state = 3;
    q.for_players(index, update_step);
    if !(q.list[index].prev == 0 && q.list[index].not_intro && q.list[index].sp.a5q2.killed_by_monsters < 5) {
        return;
    }
    q.notify_with(index, 1, notify_player);
    q.list[index].clear(ev::NPC_DEACTIVATE);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    q.qunset(player, real::RESCUE, qs::STEP4);
    let r = real::RESCUE;
    if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS) || q.qget(player, r, qs::REWARD_AWAITS) {
        return;
    }
    let (state, prev) = if q.qget(player, r, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, r, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Spawn five prisoners at each new cage position. Try up to 25 times at radius 5 and attach each
/// prisoner to the quest.
pub fn init_caged_wussie(q: &mut Quests, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::RESCUE) else { return };
    if !q.list[index].not_intro {
        return;
    }
    if q.list[index].state < 2 {
        q.list[index].state = 2;
    }
    if q.list[index].prev == 0 && q.list[index].sp.a5q2.killed_by_monsters < 5 {
        q.notify_with(index, 1, notify_player);
    }
    let data = &q.list[index].sp.a5q2;
    let Some(group) = data.group_spawned.iter().position(|&spawned| !spawned) else { return };
    if data.barricade_pos[..group].contains(&(x, y)) {
        return;
    }
    q.list[index].sp.a5q2.barricade_pos[group] = (x, y);
    let mut spawned = 0;
    for _ in 0..0x19 {
        let man = q.spawn(Spawn::MonsterAt { class: PRISONER, room, x, y, mode: 1, radius: 5, flags: 0 }, seeds);
        let Some(man) = man else { continue };
        q.request(Request::InitFlags { unit: man.unit() });
        q.list[index].sp.a5q2.prisoner_guids[group * 5 + spawned] = Some(man.guid);
        spawned += 1;
        q.attach_unit(man.unit(), int::RESCUE);
        if spawned >= 5 {
            break;
        }
    }
    let data = &mut q.list[index].sp.a5q2;
    data.total_prisoners += spawned as i32;
    data.group_spawned[group] = true;
    data.group_complete[group] = false;
}

/// Check for a recorded kill in the prisoner's group.
pub fn check_wussie_barricade(q: &Quests, man: u32) -> bool {
    let Some(index) = q.find(int::RESCUE).filter(|&index| q.list[index].not_intro) else { return false };
    let data = &q.list[index].sp.a5q2;
    find_group(data, man).is_some_and(|group| data.kill_count[group] != 0)
}

/// Count another kill in the prisoner's group.
pub fn increment_wussie_kill_count(q: &mut Quests, man: u32) {
    let Some(index) = q.find(int::RESCUE).filter(|&index| q.list[index].not_intro) else { return };
    let data = &mut q.list[index].sp.a5q2;
    if let Some(group) = find_group(data, man) {
        count_group_kill(data, group);
    }
}

/// Find the escape portal for this group.
pub fn find_barricade_portal(q: &Quests, man: u32) -> Option<Target> {
    let index = q.find(int::RESCUE)?;
    let data = &q.list[index].sp.a5q2;
    let group = find_group(data, man).filter(|&group| data.portal_spawned[group])?;
    q.unit(unit::OBJECT, data.portal_guid[group]?)
}

/// Send the final rescue update once if fewer than five prisoners died.
pub fn on_all_prisoners_freed(q: &mut Quests) {
    let Some(index) = q.find(int::RESCUE) else { return };
    let quest = &q.list[index];
    if !(quest.not_intro && quest.prev != 5 && quest.sp.a5q2.killed_by_monsters < 5) {
        return;
    }
    q.notify_with(index, 5, notify_player);
}

/// Look for a destroyed barricade (0x1B2) in rooms adjacent to the player within collision distance
/// 0xF of the prisoner. Open portal 0xBD two subtiles east of the barricade and check rescue and
/// loss totals.
pub fn on_barricade_destroyed(q: &mut Quests, player: usize, man: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::RESCUE) else { return };
    let Some(group) = find_group(&q.list[index].sp.a5q2, man.guid) else { return };
    if q.list[index].sp.a5q2.group_complete[group] {
        return;
    }
    let Some(guid) = Some(q.players[player].guid) else { return };
    if q.players[player].room.is_none() {
        return;
    }
    let me = UnitRef { unit_type: unit::PLAYER, guid };
    let Some(barricade) = seeds.monsters_near(me, BARRICADE, man.unit(), 0xF, ModeFilter::Only(MODE_DEAD)).into_iter().next() else { return };
    q.list[index].sp.a5q2.group_complete[group] = true;
    let (x, y, room) = (barricade.x + 2, barricade.y, barricade.room);
    let mut portal = None;
    for spawn in [
        Spawn::Object { class: PORTAL, room, x, y, mode: 1 },
        Spawn::Object { class: PORTAL, room, x: x - 2, y, mode: 1 },
        Spawn::Found { size: 2, mask: 0x8000, distance: 0x11, inner: Box::new(Spawn::Object { class: PORTAL, room, x, y, mode: 1 }) },
    ] {
        // Each attempt needs an immediate GUID. A deferred retry would create an extra portal.
        portal = q.spawn_now(&spawn, seeds);
        if portal.is_some() {
            break;
        }
    }
    if let Some(portal) = portal {
        let data = &mut q.list[index].sp.a5q2;
        data.portal_spawned[group] = true;
        data.portal_guid[group] = Some(portal.guid);
        q.request(Request::SetEvent { unit: portal.unit(), event: 7, delay: 0x19 });
        if let Some(room) = portal.room {
            q.request(Request::RoomPortalFlag { room, on: true });
        }
    }
    let data = &q.list[index].sp.a5q2;
    if data.total_prisoners == data.killed_by_monsters + data.freed && data.group_spawned.iter().all(|&spawned| spawned) {
        if data.freed > 0xB {
            let freed = data.freed;
            q.notify_with(index, 3, notify_player);
            if !q.done(player, real::RESCUE) {
                q.qset(player, real::RESCUE, qs::JUST_COMPLETED);
                q.qset(player, real::RESCUE, qs::REWARD_AWAITS);
                q.qset(player, real::RESCUE, tier(freed));
            }
            let order = q.player_order();
            for &p in &order {
                // Share completion with eligible party members.
                let party = q.players[p].party;
                if !q.qget(p, real::RESCUE, qs::JUST_COMPLETED) || party == u16::MAX {
                    continue;
                }
                for member in q.party_members(party) {
                    if q.done(member, real::RESCUE) || q.players[member].room.is_none() || q.player_act(member) != Some(4) {
                        continue;
                    }
                    q.qset(member, real::RESCUE, qs::JUST_COMPLETED);
                    q.qset(member, real::RESCUE, qs::REWARD_AWAITS);
                    q.qset(member, real::RESCUE, tier(freed));
                }
            }
            q.for_players(index, set_cannot_complete);
            for &p in &order {
                // Play the completion sound for eligible players.
                if q.qget(p, real::RESCUE, qs::JUST_COMPLETED) {
                    q.sound(p, 0x51);
                }
            }
            return;
        }
        q.for_players(index, set_cannot_complete);
        return;
    }
    q.qset(player, real::RESCUE, qs::STEP4);
    if q.list[index].sp.a5q2.killed_by_monsters < 5 {
        q.list[index].packet_flags = 0x20;
        q.set_prev_and_notify(index, 2, true);
    }
    q.list[index].sp.a5q2.accepted = false;
}

/// Portal event 7 advances mode 1 to 2, waits for the group's arrival or more than five runs after
/// all deaths, then advances through modes 3 and 4. Retry every 25 frames.
pub fn prisoner_timer(q: &mut Quests, portal: Target) {
    let Some(index) = q.find(int::RESCUE) else { return };
    let data = &mut q.list[index].sp.a5q2;
    let Some(group) = data.portal_guid.iter().position(|&guid| guid == Some(portal.guid)) else { return };
    let mode = match portal.mode {
        1 => Some(2),
        2 => {
            if data.group_killed[group] {
                data.timer_count[group] += 1;
            }
            if data.timer_count[group] > 5 {
                data.arrived[group] = true;
            }
            data.arrived[group].then_some(3)
        }
        3 => Some(4),
        _ => None,
    };
    let at = portal.unit();
    if let Some(mode) = mode {
        q.request(Request::SetMode { unit: at, mode });
    }
    q.request(Request::SetEvent { unit: at, event: 7, delay: 0x19 });
}
