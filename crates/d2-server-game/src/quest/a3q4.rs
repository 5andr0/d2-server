//! A3Q4 The Golden Bird. A unique monster in Act III drops the Jade Figurine. Cain (0xF5) sends the
//! player to Meshif (0x108), who exchanges it for the Golden Bird. Alkor (0xFE) brews the Potion of
//! Life from the ashes.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, StatusFilter, code, ev, gossip, guid_add, int, qs, real, unset_steps};

const CAIN: i32 = 0xF5;
const ASHEARA: i32 = 0xFC;
const ALKOR: i32 = 0xFE;
const MESHIF: i32 = 0x108;
const BIRD: u32 = code(b"g34 ");
const JADE: u32 = code(b"j34 ");
/// The Potion of Life (`xyz `).
const POTION: u32 = code(b"xyz ");
const KURAST_DOCKS: i32 = 0x4B;
/// Normal item quality.
const QUALITY_NORMAL: u8 = 2;

/// Figurine drop tracking and party progress.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub bird_dropped: bool,
    pub can_drop_bird: bool,
    pub boss_kill_tracking: bool,
    pub bird_killer_guid: u32,
    pub reward_given_to_alchemist: bool,
    pub cain_told_about_tome: bool,
    pub alchemist_traded_bird: bool,
    pub jade_given_to_meshif: bool,
    pub bird_drop_enabled: bool,
    pub bird_item_count: i32,
    pub bird_item_given: bool,
    pub reshow_pending: bool,
    /// Step shared with party members.
    pub golden_bird_state: u8,
}

/// Continue with Khalim's Will using internal sequence ID 16.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A3Q4;
    quest.active = true;
    quest.state = 0;
    quest.real = real::GOLDEN_BIRD;
    quest.init_no = 0;
    quest.status = StatusFilter::Quest;
    quest.seq = SeqFilter::Quest;
    quest.handlers = handlers(&[
        ev::ITEM_PICKED_UP,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::LEVEL_CHANGE,
        ev::STARTED_GAME,
        ev::PLAYER_LEFT,
        ev::JOINED_GAME,
        ev::ITEM_DISCONNECT,
    ]);
    quest.guids.clear();
    quest.sp.a3q4 = Data { bird_drop_enabled: true, can_drop_bird: true, ..Data::default() };
    quest.kind = Kind::GoldenBird;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::LEVEL_CHANGE => {
            if args.old == KURAST_DOCKS {
                q.remove_player_from_quest(index, args);
            }
        }
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::ITEM_PICKED_UP => picked_up(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        ev::ITEM_DISCONNECT => {
            let (not_intro, state) = (q.list[index].not_intro, q.list[index].state);
            let data = &mut q.list[index].sp.a3q4;
            data.bird_item_count -= 1;
            if data.bird_item_count == 0 && not_intro && data.bird_item_given && state < 4 {
                data.reshow_pending = true;
                q.list[index].packet_flags = 0;
                q.notify_with(index, 6, notify_player);
            }
        }
        ev::JOINED_GAME => {
            let Some(player) = args.player else { return };
            let mut bird = false;
            if q.has_item(player, JADE) {
                q.list[index].sp.a3q4.bird_item_count += 1;
            }
            if q.has_item(player, BIRD) {
                q.list[index].sp.a3q4.bird_item_count += 1;
                bird = true;
            }
            let data = &q.list[index].sp.a3q4;
            if data.bird_item_count == 1 && q.list[index].not_intro && data.reshow_pending {
                q.list[index].sp.a3q4.reshow_pending = false;
                q.list[index].packet_flags = 0;
                q.notify_with(index, if bird { 3 } else { 1 }, notify_player);
            }
        }
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        _ => {}
    }
}

/// Check held items and prior dialogue for prompts from Cain, Meshif or Alkor.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    if q.qget(player, real::GOLDEN_BIRD, qs::COMPLETED) || q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
        return false;
    }
    match class {
        ALKOR => q.has_item(player, BIRD),
        MESHIF => q.has_item(player, JADE),
        CAIN => {
            (q.has_item(player, JADE) && !q.qget(player, real::GOLDEN_BIRD, qs::STEP2))
                || (q.has_item(player, BIRD) && !q.qget(player, real::GOLDEN_BIRD, qs::STEP4))
        }
        _ => false,
    }
}

/// Send the current bird update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::GOLDEN_BIRD, int::GOLDEN_BIRD);
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if q.qget(player, real::GOLDEN_BIRD, qs::COMPLETED) {
        if q.has_participated(index, player) {
            q.add_gossip(index, class, 6);
        }
        return;
    }
    if class == ALKOR && q.list[index].sp.a3q4.bird_dropped {
        return;
    }
    if q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 5);
        return;
    }
    if q.has_item(player, BIRD) {
        match class {
            CAIN => {
                if !q.qget(player, real::GOLDEN_BIRD, qs::STEP4) {
                    q.add_gossip(index, CAIN, 3);
                    return;
                }
            }
            ALKOR => {
                // RewardAwaits and Completed were excluded above.
                q.add_gossip(index, ALKOR, 2);
                return;
            }
            _ => {}
        }
        q.add_gossip(index, class, 2);
        return;
    }
    if q.has_item(player, JADE) {
        let cain_or_asheara = class == CAIN || class == ASHEARA;
        if cain_or_asheara {
            let line = if q.qget(player, real::GOLDEN_BIRD, qs::STEP2) { 7 } else { 0 };
            q.add_gossip(index, class, line);
            return;
        }
        q.add_gossip(index, class, 1);
    }
}

/// Apply pending updates after the NPC's message.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    let class = args.target.map_or(-1, |t| t.class) as i16 as i32;
    match class {
        ALKOR => {
            if q.list[index].sp.a3q4.reward_given_to_alchemist {
                q.list[index].packet_flags = 0;
                q.notify_with(index, 5, notify_player);
                q.list[index].sp.a3q4.reward_given_to_alchemist = false;
                q.list[index].sp.a3q4.bird_dropped = true;
            }
        }
        CAIN => {
            if q.list[index].sp.a3q4.cain_told_about_tome {
                q.list[index].packet_flags = 0;
                q.notify_with(index, 2, notify_player);
                q.list[index].sp.a3q4.cain_told_about_tome = false;
            }
            if q.list[index].sp.a3q4.alchemist_traded_bird {
                q.list[index].packet_flags = 0;
                q.notify_with(index, 4, notify_player);
                q.list[index].sp.a3q4.alchemist_traded_bird = false;
            }
        }
        MESHIF => {
            if q.list[index].sp.a3q4.jade_given_to_meshif {
                q.list[index].packet_flags = 0;
                q.notify_with(index, 3, notify_player);
                q.list[index].sp.a3q4.jade_given_to_meshif = false;
            }
        }
        _ => {}
    }
}

/// Compute the quest log state for this player.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    if !q.qget(player, real::ABLE_ACT3, qs::COMPLETED) {
        return Some(0);
    }
    if q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
        return Some(5);
    }
    if q.qget(player, real::GOLDEN_BIRD, qs::COMPLETED) {
        return Some(if q.qget(player, real::GOLDEN_BIRD, qs::JUST_COMPLETED) { 0xD } else { 0xB });
    }
    if q.has_item(player, BIRD) {
        return Some(if q.qget(player, real::GOLDEN_BIRD, qs::STEP4) { 4 } else { 3 });
    }
    if q.has_item(player, JADE) {
        return Some(if q.qget(player, real::GOLDEN_BIRD, qs::STEP2) { 2 } else { 1 });
    }
    let quest = &q.list[index];
    if !quest.not_intro {
        return Some(0);
    }
    if quest.prev >= 6 {
        return Some(if q.single_player { 6 } else { 7 });
    }
    Some(quest.prev)
}

/// Set the player's Golden Bird step.
fn set_member_state(q: &mut Quests, member: usize, state: u8) {
    if q.qget(member, real::GOLDEN_BIRD, qs::COMPLETED) || q.qget(member, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
        return;
    }
    q.qset(member, real::GOLDEN_BIRD, state);
}

/// Share the current step with party members.
fn party_set_state(q: &mut Quests, index: usize, player: usize) {
    let party = q.players[player].party;
    if party == u16::MAX {
        return;
    }
    let state = q.list[index].sp.a3q4.golden_bird_state;
    for member in q.party_members(party) {
        set_member_state(q, member, state);
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let npc = args.old as i16 as i32;
    let msg = args.new as u16;
    if q.qget(player, real::GOLDEN_BIRD, qs::COMPLETED) {
        return;
    }
    match (npc, msg) {
        (CAIN, 0x20F) => {
            q.qset(player, real::GOLDEN_BIRD, qs::STEP2);
            if q.list[index].state == 1 {
                q.list[index].state = 2;
                q.list[index].sp.a3q4.cain_told_about_tome = true;
                q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
            }
            q.send_npc_gossip(player, args.target, seeds);
            q.list[index].sp.a3q4.golden_bird_state = qs::STEP2;
            party_set_state(q, index, player);
        }
        (CAIN, 0x213) => {
            q.qset(player, real::GOLDEN_BIRD, qs::STEP4);
            q.list[index].sp.a3q4.alchemist_traded_bird = true;
            q.send_npc_gossip(player, args.target, seeds);
            q.list[index].sp.a3q4.golden_bird_state = qs::STEP4;
            party_set_state(q, index, player);
        }
        (ALKOR, 0x216) => {
            if !q.has_item(player, BIRD) || q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
                return;
            }
            q.remove_item(player, BIRD);
            q.list[index].sp.a3q4.bird_item_count -= 1;
            if q.list[index].not_intro && q.list[index].state != 4 {
                q.list[index].state = 4;
            }
            q.qset(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS);
            q.list[index].sp.a3q4.reward_given_to_alchemist = true;
            q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
            q.list[index].sp.a3q4.golden_bird_state = qs::REWARD_AWAITS;
            party_set_state(q, index, player);
        }
        (ALKOR, 0x21A) => {
            if q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
                q.qunset(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS);
                q.qset(player, real::GOLDEN_BIRD, qs::COMPLETED);
                q.qset(player, real::GOLDEN_BIRD, qs::JUST_COMPLETED);
                unset_steps(q.rec_mut(player), real::GOLDEN_BIRD);
                q.qset(player, real::GOLDEN_BIRD, qs::STEP5);
                if q.list[index].not_intro {
                    q.list[index].state = 5;
                }
                seeds.reward_item_now(q.players[player].client, POTION, 0, QUALITY_NORMAL, true);
                q.send_quest_info(player);
                let guid = q.players[player].guid;
                guid_add(&mut q.list[index].guids, guid);
            }
            if q.qget(player, real::GOLDEN_BIRD, qs::JUST_COMPLETED) {
                q.set_game_flag(real::GOLDEN_BIRD, qs::JUST_COMPLETED);
                q.sequence_filter(index);
            }
        }
        (MESHIF, 0x211) => {
            if !q.has_item(player, JADE) {
                return;
            }
            q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
            q.remove_item_now(player, JADE, seeds);
            q.list[index].sp.a3q4.bird_item_count -= 1;
            if seeds.reward_quest_item_guid(q.players[player].client, BIRD).is_none() {
                return;
            }
            q.list[index].sp.a3q4.bird_item_count += 1;
            q.list[index].state = 3;
            q.list[index].sp.a3q4.jade_given_to_meshif = true;
        }
        _ => {}
    }
}

/// Update progress after a quest item pickup.
fn picked_up(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::GOLDEN_BIRD, qs::COMPLETED) || q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
        return;
    }
    let item = q.item_code(player, args.target);
    if item == BIRD {
        q.list[index].state = 3;
        q.notify_with(index, 3, notify_player);
        return;
    }
    if item != JADE {
        return;
    }
    q.notify_with(index, 1, notify_player);
    q.list[index].state = 1;
    if !q.qget(player, real::GOLDEN_BIRD, qs::STEP6) {
        q.qset(player, real::GOLDEN_BIRD, qs::STEP6);
        q.sound(player, 0x48);
    }
}

/// Check this quest first, then Khalim's Will or The Blade of the Old Religion.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &q.list[index];
    if quest.state != 5 && quest.not_intro {
        return true;
    }
    let prereq = q.find(int::KHALIM).is_some_and(|next| q.sequence_filter(next));
    match q.find(int::BLADE) {
        Some(blade) => q.sequence_filter(blade) || prereq,
        None => prereq,
    }
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::GOLDEN_BIRD, qs::COMPLETED) || q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS) {
        q.list[index].not_intro = false;
        q.list[index].sp.a3q4.can_drop_bird = false;
        q.list[index].sp.a3q4.bird_drop_enabled = false;
        return;
    }
    let bird = q.has_item(player, BIRD);
    let jade = q.has_item(player, JADE);
    if bird {
        q.list[index].sp.a3q4.can_drop_bird = false;
        q.list[index].sp.a3q4.bird_drop_enabled = false;
        q.list[index].state = 3;
        q.list[index].prev = if q.qget(player, real::GOLDEN_BIRD, qs::STEP4) { 4 } else { 3 };
        return;
    }
    if !jade {
        return;
    }
    q.list[index].sp.a3q4.can_drop_bird = false;
    q.list[index].sp.a3q4.bird_drop_enabled = false;
    let state = if q.qget(player, real::GOLDEN_BIRD, qs::STEP2) { 2 } else { 1 };
    q.list[index].state = state;
    q.list[index].prev = state;
}

/// Drop the Jade Figurine when the selected unique dies.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let data = &q.list[index].sp.a3q4;
    if !(q.list[index].not_intro && data.boss_kill_tracking && data.bird_drop_enabled) {
        return;
    }
    if let Some(player) = args.player {
        let real = q.list[index].real;
        if q.qget(player, real, qs::COMPLETED) {
            return;
        }
    }
    let Some(target) = args.target else { return };
    if q.reward_drop(target.unit(), JADE, QUALITY_NORMAL, seeds) {
        q.list[index].clear(ev::MONSTER_KILLED);
        let data = &mut q.list[index].sp.a3q4;
        data.bird_item_count += 1;
        data.bird_drop_enabled = false;
        data.bird_item_given = true;
        if q.list[index].state < 1 {
            q.list[index].state = 1;
        }
        if q.list[index].prev == 0 {
            q.notify_with(index, 1, notify_player);
        }
    } else {
        q.list[index].sp.a3q4.can_drop_bird = true;
    }
    q.list[index].sp.a3q4.boss_kill_tracking = false;
}
