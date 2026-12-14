//! A4Q3 Hell's Forge. Cain (0xF6) provides Mephisto's soulstone and Hephasto drops the Hellforge
//! Hammer. The third strike shatters the stone and credits the player and Act IV party members. The
//! forge drops gems and, in expansion games, a rune.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, UnitRef, code, ev, gossip, guid_add, guid_remove, int, qs, real, unset_steps};

const CAIN: i32 = 0xF6;
const PANDEMONIUM_FORTRESS: i32 = 0x67;
const SOULSTONE: u32 = code(b"mss ");
const HAMMER: u32 = code(b"hfh ");
const QUALITY_NORMAL: u8 = 2;
const QUALITY_UNIQUE: u8 = 7;
/// Gem tables for quality 4, qualities 3 and 2, and quality 1.
const GEMS_ACT1: [u32; 7] = [0x2076_7067, 0x2072_7067, 0x2062_7067, 0x2079_7067, 0x2067_7067, 0x2077_7067, 0x207a_6b73];
const GEMS_ACT2: [u32; 7] = [0x2076_7a67, 0x2072_6c67, 0x2062_6c67, 0x2079_6c67, 0x2067_6c67, 0x2077_6c67, 0x206c_6b73];
const GEMS_ACT3: [u32; 7] = [0x2076_7367, 0x2072_7367, 0x2062_7367, 0x2079_7367, 0x2067_7367, 0x2077_7367, 0x2075_6b73];
/// Rune ranges by difficulty are r01..r11, r12..r22 and r15..r25.
const RUNES: [[u32; 11]; 3] = [
    [0x2031_3072, 0x2032_3072, 0x2033_3072, 0x2034_3072, 0x2035_3072, 0x2036_3072, 0x2037_3072, 0x2038_3072, 0x2039_3072, 0x2030_3172, 0x2031_3172],
    [0x2032_3172, 0x2033_3172, 0x2034_3172, 0x2035_3172, 0x2036_3172, 0x2037_3172, 0x2038_3172, 0x2039_3172, 0x2030_3272, 0x2031_3272, 0x2032_3272],
    [0x2035_3172, 0x2036_3172, 0x2037_3172, 0x2038_3172, 0x2039_3172, 0x2030_3272, 0x2031_3272, 0x2032_3272, 0x2033_3272, 0x2034_3272, 0x2035_3272],
];

/// Hammer tracking, forge animation and reward drops.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub forge_stage: u16,
    pub accepted: bool,
    pub drop_active: bool,
    pub setup_update: bool,
    pub gem_quality: i32,
    pub hammer_strikes: i32,
    pub hammer_drops: i32,
    pub items_to_drop: i32,
    /// Set when Cain hands over the soulstone.
    pub got_hammer: bool,
}

/// Use internal sequence ID 23 and no custom log filter.
pub fn init(quest: &mut QuestData) {
    quest.state = 0;
    quest.prev = 0;
    quest.gossip = gossip::A4Q3;
    quest.active = true;
    quest.seq = SeqFilter::Quest;
    quest.real = real::FORGE;
    quest.init_no = 4;
    quest.status = StatusFilter::None;
    quest.handlers = handlers(&[
        ev::PLAYER_LEFT,
        ev::LEVEL_CHANGE,
        ev::NPC_ACTIVATE,
        ev::NPC_DEACTIVATE,
        ev::NPC_MESSAGE,
        ev::STARTED_GAME,
        ev::JOINED_GAME,
        ev::ITEM_DISCONNECT,
        ev::MONSTER_KILLED,
        ev::ITEM_PICKED_UP,
    ]);
    quest.sp.a4q3 = Data::default();
    quest.kind = Kind::Forge;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
        }
        ev::LEVEL_CHANGE => level_change(q, index, args),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => {
            // Count a joining player's hammer.
            if args.player.is_some_and(|player| q.has_item(player, HAMMER)) {
                q.list[index].sp.a4q3.hammer_drops += 1;
            }
        }
        ev::ITEM_DISCONNECT => {
            // Remove a carried hammer from the count.
            let Some(player) = args.player else { return };
            if q.item_code(player, args.target) == HAMMER {
                q.list[index].sp.a4q3.hammer_drops -= 1;
            }
        }
        ev::MONSTER_KILLED => {
            // Drop the hammer at the victim's position.
            if !q.list[index].not_intro {
                return;
            }
            let Some(target) = args.target else { return };
            // The hammer takes Hephasto's level at death. A failed placement ends
            // the attempt so a later drop cannot bypass the hammer count.
            let at = target.unit();
            let level = seeds.boss_drop_level(at).unwrap_or(-1);
            let hammer = Spawn::ItemDrop { at, code: HAMMER, level, quality: QUALITY_UNIQUE };
            if q.spawn_now(&hammer, seeds).is_some() {
                q.list[index].sp.a4q3.hammer_drops += 1;
            }
        }
        ev::ITEM_PICKED_UP => {
            // Track hammer pickup.
            let Some(player) = args.player else { return };
            if q.qget(player, real::FORGE, qs::COMPLETED) || q.qget(player, real::FORGE, qs::JUST_COMPLETED) || q.qget(player, real::FORGE, qs::REWARD_AWAITS) {
                return;
            }
            let quest = &mut q.list[index];
            if quest.not_intro && quest.prev != 0xD && quest.state == 0 {
                quest.state = 1;
            }
        }
        _ => {}
    }
}

/// Prompt at Cain in state 1 before he hands over the soulstone.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let quest = &q.list[index];
    class == CAIN && !q.done(player, real::FORGE) && quest.not_intro && quest.state == 1 && !quest.sp.a4q3.got_hammer
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state == 0 && quest.not_intro {
        quest.state = 1;
        return true;
    }
    if quest.state == 5 || !quest.not_intro {
        return q.chain(int::FORGE, Some(real::ABLE_ACT4));
    }
    true
}

/// Send the forge completion notice.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::FORGE, int::FORGE);
}

/// Synchronize the player's forge progress.
fn update_state(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::FORGE) {
        return;
    }
    let step = match q.list[index].state {
        2 if q.list[index].sp.a4q3.got_hammer => qs::STEP5,
        2 => qs::STEP2,
        3 => qs::STEP3,
        _ => return,
    };
    q.qset(player, real::FORGE, step);
}

/// Update progress on leaving the Pandemonium Fortress.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.old != PANDEMONIUM_FORTRESS {
        return;
    }
    q.remove_player_from_quest(index, args);
    if q.list[index].state != 2 {
        return;
    }
    let Some(player) = args.player else { return };
    if q.done(player, real::FORGE) {
        return;
    }
    q.list[index].state = 3;
    q.for_players(index, update_state);
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.old as i16 as i32 != CAIN {
        return;
    }
    match args.new as u16 {
        0x2A6 => {
            q.list[index].sp.a4q3.accepted = true;
            q.list[index].state = 2;
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x2A7 => {
            if seeds.reward_item_now(q.players[player].client, SOULSTONE, 0, QUALITY_NORMAL, true).is_none() {
                return;
            }
            q.list[index].sp.a4q3.accepted = true;
            if q.list[index].state < 2 {
                q.list[index].state = 2;
            }
            q.list[index].sp.a4q3.got_hammer = true;
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x2A8 if q.qget(player, real::FORGE, qs::REWARD_AWAITS) => {
            if q.qget(player, real::FORGE, qs::JUST_COMPLETED) && q.list[index].state != 5 {
                q.list[index].packet_flags = 0;
                q.set_prev_and_notify(index, 0xD, false);
                q.list[index].state = 5;
                q.sequence_filter(index);
            }
            q.qset(player, real::FORGE, qs::COMPLETED);
            q.qunset(player, real::FORGE, qs::REWARD_AWAITS);
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
            q.send_npc_gossip(player, args.target, seeds);
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let completed = q.qget(player, real::FORGE, qs::COMPLETED);
    let just_completed = q.qget(player, real::FORGE, qs::JUST_COMPLETED);
    if q.qget(player, real::FORGE, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 2);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 3);
        return;
    }
    let (state, prev) = (q.list[index].state, q.list[index].prev);
    if state == 0 || completed || (state >= 4 && !just_completed) || !q.list[index].not_intro {
        return;
    }
    let got_hammer = q.list[index].sp.a4q3.got_hammer;
    let soulstone = q.has_item(player, SOULSTONE);
    if state == 1 {
        if soulstone {
            q.add_gossip(index, class, 0);
            return;
        }
        if got_hammer || prev >= 3 {
            return;
        }
        q.add_gossip(index, class, 1);
        return;
    }
    if soulstone || prev >= 3 || got_hammer {
        return;
    }
    q.add_gossip(index, class, 1);
}

/// Clear packet flags after the broadcast.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if args.target.map_or(true, |t| t.class as i16 as i32 != CAIN) || !q.list[index].sp.a4q3.accepted {
        return;
    }
    let prev = if q.list[index].sp.a4q3.got_hammer { 4 } else { 1 };
    q.set_prev_and_notify(index, prev, true);
    q.list[index].packet_flags = 0;
    q.list[index].sp.a4q3.accepted = false;
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.for_players(index, update_state);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.has_item(player, HAMMER) {
        q.list[index].sp.a4q3.hammer_drops += 1;
    }
    if q.qget(player, real::FORGE, qs::COMPLETED) || q.qget(player, real::FORGE, qs::FINISHED_PREVIOUS) {
        return;
    }
    if !q.has_item(player, SOULSTONE) {
        q.list[index].state = 1;
        return;
    }
    let (state, prev) = if q.qget(player, real::FORGE, qs::STEP5) {
        q.list[index].sp.a4q3.got_hammer = true;
        (2, 4)
    } else if q.qget(player, real::FORGE, qs::STEP3) {
        (3, 1)
    } else if q.qget(player, real::FORGE, qs::STEP2) {
        (2, 1)
    } else {
        return;
    };
    q.list[index].state = state;
    q.list[index].prev = prev;
}

/// Restore the forge's mode.
pub fn init_hell_forge(q: &mut Quests, object: UnitRef) {
    let index = q.find(int::FORGE).filter(|&index| q.list[index].not_intro);
    let Some(index) = index else {
        q.request(Request::SetMode { unit: object, mode: 3 });
        return;
    };
    let mode = q.list[index].sp.a4q3.forge_stage as u8;
    q.request(Request::SetMode { unit: object, mode });
    if !matches!(q.list[index].prev, 0xD | 2 | 3) {
        q.list[index].packet_flags = 0;
        q.set_prev_and_notify(index, 2, true);
    }
}

/// Complete the quest for an eligible Act IV player.
fn member_complete(q: &mut Quests, index: usize, member: usize) {
    if q.done(member, real::FORGE) || q.players[member].room.is_none() || q.player_act(member) != Some(3) {
        return;
    }
    q.remove_item(member, HAMMER);
    q.remove_item(member, SOULSTONE);
    q.qset(member, real::FORGE, qs::JUST_COMPLETED);
    q.qset(member, real::FORGE, qs::REWARD_AWAITS);
    unset_steps(q.rec_mut(member), real::FORGE);
    q.list[index].sp.a4q3.items_to_drop += 1;
}

/// Place the soulstone on the neutral forge, then strike the opened forge three times with the
/// equipped hammer. Use the mode 3 frame count for the animation.
pub fn hellforge_smash(q: &mut Quests, op: &ObjectOperate, frame_count3: u32) -> u32 {
    let Some(index) = q.find(int::FORGE) else { return 0 };
    let player = op.player;
    let forge = op.object.unit();
    if !q.done(player, real::FORGE) {
        match op.object.mode {
            0 => {
                if q.has_item(player, SOULSTONE) {
                    q.request(Request::SetMode { unit: forge, mode: 1 });
                    q.request(Request::SetEvent { unit: forge, event: 1, delay: op.frame_count1 >> 8 });
                    q.list[index].sp.a4q3.forge_stage = 2;
                    q.list[index].packet_flags = 0;
                    q.set_prev_and_notify(index, 3, true);
                    q.remove_item(player, SOULSTONE);
                    return 0;
                }
                q.sound(player, 0x13);
                if q.list[index].not_intro && q.list[index].state == 0 {
                    q.list[index].state = 1;
                }
                return 0;
            }
            2 => {
                if q.has_item(player, HAMMER) && q.players[player].weapon == HAMMER {
                    let data = &mut q.list[index].sp.a4q3;
                    data.hammer_strikes += 1;
                    if data.hammer_strikes <= 2 {
                        return 0;
                    }
                    smash(q, index, player, forge, frame_count3);
                    return 0;
                }
            }
            _ => return 0,
        }
    }
    q.sound(player, 0x13);
    0
}

/// Resolve the third hammer strike.
fn smash(q: &mut Quests, index: usize, player: usize, forge: UnitRef, frame_count3: u32) {
    q.request(Request::SetMode { unit: forge, mode: 3 });
    q.list[index].sp.a4q3.forge_stage = 3;
    q.remove_item(player, HAMMER);
    q.qset(player, real::FORGE, qs::JUST_COMPLETED);
    q.qset(player, real::FORGE, qs::REWARD_AWAITS);
    unset_steps(q.rec_mut(player), real::FORGE);
    let data = &mut q.list[index].sp.a4q3;
    data.setup_update = true;
    data.drop_active = true;
    data.gem_quality = 4;
    data.items_to_drop = 1;
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            member_complete(q, index, member);
        }
    }
    q.list[index].state = 4;
    q.list[index].packet_flags = 0;
    q.set_prev_and_notify(index, 0xD, true);
    q.request(Request::SetEvent { unit: forge, event: 7, delay: frame_count3 >> 8 });
    for member in q.player_order() {
        // Mark players who can no longer finish in this game.
        if !q.done(member, real::FORGE) {
            q.qset(member, real::FORGE, qs::CANNOT_COMPLETE);
            q.send_quest_state_packet(member, int::FORGE, 0);
        }
    }
    q.notify_players_about_event(0xE);
}

/// Forge event 7 rolls one gem per pending drop using the quest seed modulo seven. Process four
/// qualities 20 frames apart, then roll one of eleven difficulty-specific runes in expansion games.
pub fn drop_forge_runes(q: &mut Quests, forge: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::FORGE) else { return };
    let at = forge.unit();
    if q.list[index].sp.a4q3.setup_update {
        q.request(Request::SetMode { unit: at, mode: 4 });
    }
    let data = &q.list[index].sp.a4q3;
    if !data.drop_active || data.items_to_drop <= 0 {
        return;
    }
    let mut dropped = 0;
    let mut pass = 0;
    while pass < q.list[index].sp.a4q3.items_to_drop {
        let table = match q.list[index].sp.a4q3.gem_quality {
            4 => &GEMS_ACT1,
            2 | 3 => &GEMS_ACT2,
            1 => &GEMS_ACT3,
            _ => return,
        };
        let gem = table[(q.seed.draw() % 7) as usize];
        if q.reward_drop(at, gem, QUALITY_NORMAL, seeds) {
            dropped += 1;
        }
        pass += 1;
    }
    if dropped == 0 {
        return;
    }
    let data = &mut q.list[index].sp.a4q3;
    data.gem_quality -= 1;
    if data.gem_quality > 0 {
        q.request(Request::SetEvent { unit: at, event: 7, delay: 0x14 });
        return;
    }
    data.drop_active = false;
    if q.expansion {
        let table = &RUNES[usize::from(q.difficulty.min(2))];
        let rune = table[q.seed.draw_below(11) as usize];
        q.reward_drop(at, rune, QUALITY_NORMAL, seeds);
    }
}
