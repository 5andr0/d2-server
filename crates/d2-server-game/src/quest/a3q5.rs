//! A3Q5 The Blackened Temple. Ormus (0xFF) sends the player to Travincal. Early Council kills drop
//! Khalim's Flail and the Horadric Cube. Defeating the High Council completes the quest. Smashing
//! the Compelling Orb with Khalim's Will opens the Durance of Hate. These hooks also select the
//! Jade Figurine carrier for The Golden Bird.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, UnitRef, code, ev, gossip, guid_add, int, qs, real, unit};

const CAIN: i32 = 0xF5;
const ORMUS: i32 = 0xFF;
const TRAVINCAL: i32 = 0x52;
const KURAST_DOCKS: i32 = 0x4B;
/// Monster representing the Compelling Orb.
const ORB_MONSTER: i32 = 0x16E;
/// The unique serpent pack of A3Q3, excluded from the Golden Bird drop.
const SERPENT: i32 = 0x197;
const EYE: u32 = code(b"qey ");
const HEART: u32 = code(b"qhr ");
const BRAIN: u32 = code(b"qbr ");
const FLAIL: u32 = code(b"qf1 ");
const WILL: u32 = code(b"qf2 ");
const BOX: u32 = code(b"box ");
/// Normal and unique drop qualities.
const QUALITY_NORMAL: u8 = 2;
const QUALITY_UNIQUE: u8 = 7;
/// Dialogue lines by quest state.
const STATE_MESSAGES: [i32; 8] = [-1, 0, 1, 2, 3, 4, 5, 6];

/// Council kills, drop eligibility and Compelling Orb state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub last_killed_council_guid: u32,
    /// Room of the last tracked Council member.
    pub last_killed_council_room: Option<u32>,
    /// Notify players when the conversation with Ormus ends.
    pub ormus_told: bool,
    pub council_tracking_active: bool,
    pub lam_esen_complete: bool,
    pub jerhyn_ai_active: bool,
    pub first_flail_dropped: bool,
    pub box_dropped: bool,
    pub council_killer_guids: [u32; 6],
    pub compelling_orb_spawned: bool,
    pub compelling_orb_guid: u32,
    pub council_kill_count: i32,
    pub council_kills_remaining: i32,
    pub compelling_orb_use_count: i32,
    pub flail_drop_player_count: i32,
    pub box_drop_player_count: i32,
}

/// Continue with The Guardian using internal ID 20 and no custom log filter.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A3Q5;
    quest.active = true;
    quest.handlers = handlers(&[ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::LEVEL_CHANGE, ev::STARTED_GAME, ev::PLAYER_LEFT]);
    quest.seq = SeqFilter::Quest;
    quest.state = 0;
    quest.real = real::TEMPLE;
    quest.init_no = 6;
    quest.status = StatusFilter::None;
    quest.sp.a3q5 = Data::default();
    quest.kind = Kind::Temple;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::MONSTER_KILLED => monster_killed(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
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

/// Select an eligible unique to carry the Jade Figurine.
fn check_golden_bird_drop_conditions(q: &mut Quests, bird: usize, monster: UnitRef) -> bool {
    let data = &q.list[bird].sp.a3q4;
    if !(q.list[bird].not_intro && data.bird_drop_enabled && data.can_drop_bird) {
        return false;
    }
    if super::a3q3::blade_given(q) {
        return false;
    }
    q.attach_unit(monster, int::GOLDEN_BIRD);
    q.list[bird].handlers |= 1 << ev::MONSTER_KILLED;
    let data = &mut q.list[bird].sp.a3q4;
    data.can_drop_bird = false;
    data.boss_kill_tracking = true;
    data.bird_killer_guid = monster.guid;
    true
}

/// Check a newly spawned unique. Its room determines `act3`, and bit 6 of the second `MonStats`
/// flag byte determines `monstats_excluded`.
pub fn check_golden_bird_drop(q: &mut Quests, monster: Target, act3: bool, monstats_excluded: bool) {
    if !act3 {
        return;
    }
    let Some(bird) = q.find(int::GOLDEN_BIRD) else { return };
    if monster.class < 0 || !q.list[bird].not_intro || monster.class == SERPENT || monstats_excluded {
        return;
    }
    check_golden_bird_drop_conditions(q, bird, monster.unit());
}

/// Allow another unique to carry the figurine if the previous carrier died without dropping it.
pub fn on_golden_bird_carrier_removed(q: &mut Quests, monster: UnitRef, act3: bool) {
    if !act3 {
        return;
    }
    let head = q.attached.get(&monster).and_then(|list| list.first().copied());
    let Some(bird) = head.and_then(|internal| q.find(internal)) else { return };
    if q.list[bird].real != real::GOLDEN_BIRD || !q.list[bird].active {
        return;
    }
    let data = &mut q.list[bird].sp.a3q4;
    if !data.boss_kill_tracking || data.bird_killer_guid != monster.guid {
        return;
    }
    data.boss_kill_tracking = false;
    data.can_drop_bird = true;
}

/// Check whether the figurine has already dropped.
pub fn golden_bird_dropped(q: &Quests) -> bool {
    q.find(int::GOLDEN_BIRD).is_some_and(|index| q.list[index].sp.a3q4.bird_dropped)
}

/// Clear the figurine drop marker.
pub fn clear_golden_bird_dropped(q: &mut Quests) {
    if let Some(index) = q.find(int::GOLDEN_BIRD) {
        q.list[index].sp.a3q4.bird_dropped = false;
    }
}

/// Check Ormus's initial offer and Cain's step 4 dialogue.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    if q.qget(player, real::TEMPLE, qs::COMPLETED) {
        return false;
    }
    match class {
        ORMUS => q.list[index].state == 1,
        CAIN => q.qget(player, real::TEMPLE, qs::STEP4) && !q.list[index].sp.a3q5.jerhyn_ai_active,
        _ => false,
    }
}

/// Synchronize the player's temple progress.
fn update_state(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::TEMPLE, qs::COMPLETED) {
        return;
    }
    if matches!(q.list[index].state, 2 | 3) {
        q.qset(player, real::TEMPLE, qs::STEP2);
    }
    if q.list[index].sp.a3q5.council_tracking_active {
        q.qset(player, real::TEMPLE, qs::STEP3);
    }
}

/// Check the player's proximity to Travincal.
fn check_near_travincal(q: &mut Quests, index: usize, player: usize) {
    if q.players[player].room.is_none() {
        return;
    }
    if q.qget(player, real::TEMPLE, qs::COMPLETED) || q.qget(player, real::TEMPLE, qs::STEP4) {
        return;
    }
    if q.player_act(player) != Some(2) {
        return;
    }
    let room = q.list[index].sp.a3q5.last_killed_council_room;
    if room.is_none() || !q.near_room(player, room) {
        return;
    }
    let step = if q.qget(player, real::KHALIM, qs::COMPLETED) { qs::COMPLETED } else { qs::STEP4 };
    q.qset(player, real::TEMPLE, step);
    q.qset(player, real::TEMPLE, qs::JUST_COMPLETED);
}

/// Send the current temple update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::TEMPLE, int::TEMPLE);
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let completed = q.qget(player, real::TEMPLE, qs::COMPLETED);
    let just = q.qget(player, real::TEMPLE, qs::JUST_COMPLETED);
    if q.qget(player, real::TEMPLE, qs::STEP4) {
        if !q.list[index].sp.a3q5.jerhyn_ai_active {
            q.add_gossip(index, class, 5);
        }
        return;
    }
    if completed && !q.has_participated(index, player) {
        return;
    }
    let state = q.list[index].state;
    if state >= 6 {
        if just {
            q.add_gossip(index, class, 6);
        }
        return;
    }
    if !q.list[index].not_intro {
        return;
    }
    let line = STATE_MESSAGES[state as usize];
    if (0..8).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Apply the pending update after entering Travincal.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if args.target.map_or(true, |t| t.class as i16 as i32 != ORMUS) {
        return;
    }
    if !q.list[index].sp.a3q5.ormus_told {
        return;
    }
    q.list[index].packet_flags = 0;
    q.notify_with(index, 2, notify_player);
    q.list[index].sp.a3q5.ormus_told = false;
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.for_players(index, update_state);
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args) {
    if args.new == TRAVINCAL && q.list[index].not_intro && q.list[index].state == 0 {
        q.list[index].state = 1;
        q.list[index].handlers |= 1 << ev::NPC_DEACTIVATE;
    }
    if args.old != KURAST_DOCKS {
        return;
    }
    q.remove_player_from_quest(index, args);
    if !matches!(q.list[index].state, 2 | 3) {
        return;
    }
    let Some(player) = args.player else { return };
    let real = q.list[index].real;
    if q.qget(player, real, qs::COMPLETED) || q.qget(player, real, qs::STEP4) {
        return;
    }
    if q.list[index].prev < 3 {
        q.list[index].packet_flags = 0;
        q.set_prev_and_notify(index, 2, false);
    }
    q.list[index].state = if q.game_flag(real::LAM_ESEN, qs::JUST_COMPLETED) { 4 } else { 5 };
    q.for_players(index, update_state);
}

/// Remove all five Khalim quest items.
fn remove_khalim_parts(q: &mut Quests, player: usize) {
    for item in [EYE, HEART, BRAIN, FLAIL, WILL] {
        q.remove_item(player, item);
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let npc = args.old as i16 as i32;
    let msg = args.new as u16;
    if q.qget(player, real::TEMPLE, qs::COMPLETED) {
        return;
    }
    if npc == ORMUS {
        if msg != 0x252 {
            return;
        }
        q.list[index].state = if q.game_flag(real::LAM_ESEN, qs::JUST_COMPLETED) { 2 } else { 3 };
        q.list[index].sp.a3q5.ormus_told = true;
        q.send_npc_gossip(player, args.target, seeds);
        return;
    }
    if npc != CAIN || msg != 0x272 || !q.qget(player, real::TEMPLE, qs::STEP4) {
        return;
    }
    if q.qget(player, real::KHALIM, qs::COMPLETED) {
        remove_khalim_parts(q, player);
    }
    if q.qget(player, real::TEMPLE, qs::JUST_COMPLETED) && q.list[index].state != 7 {
        q.set_game_flag(real::TEMPLE, qs::JUST_COMPLETED);
        q.list[index].packet_flags = 0;
        q.set_prev_and_notify(index, 0xD, false);
        q.list[index].state = 7;
    }
    q.sequence_filter(index);
    q.qset(player, real::TEMPLE, qs::COMPLETED);
    q.qunset(player, real::TEMPLE, qs::STEP4);
    let guid = q.players[player].guid;
    guid_add(&mut q.list[index].guids, guid);
    q.send_npc_gossip(player, args.target, seeds);
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &q.list[index];
    if quest.state != 7 && quest.not_intro {
        return true;
    }
    q.chain(int::TEMPLE, Some(int::GUARDIAN))
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::KHALIM, qs::COMPLETED) {
        q.list[index].sp.a3q5.jerhyn_ai_active = true;
    }
    if q.qget(player, real::TEMPLE, qs::COMPLETED) || q.qget(player, real::TEMPLE, qs::STEP4) {
        q.set_game_flag(real::TEMPLE, qs::JUST_COMPLETED);
        q.list[index].not_intro = false;
        return;
    }
    let lam = q.qget(player, real::LAM_ESEN, qs::COMPLETED);
    q.list[index].sp.a3q5.lam_esen_complete = lam;
    let step3 = q.qget(player, real::TEMPLE, qs::STEP3);
    if q.qget(player, real::TEMPLE, qs::STEP2) {
        if !step3 {
            q.list[index].prev = 2;
            q.list[index].state = if lam { 2 } else { 3 };
            return;
        }
    } else if !step3 {
        return;
    }
    q.list[index].prev = 3;
    q.list[index].state = if lam { 4 } else { 5 };
}

/// Track a newly spawned Council member below level ID 0x6C.
pub fn track_council(q: &mut Quests, council: u32) {
    let Some(index) = q.find(int::TEMPLE) else { return };
    if !q.list[index].not_intro {
        return;
    }
    let count = q.list[index].sp.a3q5.council_kill_count;
    q.list[index].sp.a3q5.council_tracking_active = true;
    if count > 5 {
        return;
    }
    let data = &mut q.list[index].sp.a3q5;
    if data.council_killer_guids[..count as usize].contains(&council) {
        return;
    }
    data.council_killer_guids[count as usize] = council;
    data.council_kill_count += 1;
    data.council_kills_remaining = data.council_kill_count;
    let (state, prev) = (q.list[index].state, q.list[index].prev);
    let broadcast = if state <= 1 { (prev != 1).then_some(1) } else { (prev != 3).then_some(3) };
    if let Some(broadcast) = broadcast {
        q.list[index].packet_flags = 0;
        q.notify_with(index, broadcast, notify_player);
    }
    q.list[index].state = if q.game_flag(real::LAM_ESEN, qs::JUST_COMPLETED) { 4 } else { 5 };
    q.for_players(index, update_state);
}

/// Grant completion to an eligible party member.
fn member_set_completed(q: &mut Quests, member: usize) {
    if q.qget(member, real::TEMPLE, qs::COMPLETED) || q.qget(member, real::TEMPLE, qs::STEP4) {
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(2) {
        return;
    }
    let step = if q.qget(member, real::KHALIM, qs::COMPLETED) { qs::COMPLETED } else { qs::STEP4 };
    q.qset(member, real::TEMPLE, step);
    q.qset(member, real::TEMPLE, qs::JUST_COMPLETED);
}

/// Share completion with eligible party members.
fn propagate(q: &mut Quests, _index: usize, player: usize) {
    let party = q.players[player].party;
    if !q.qget(player, real::TEMPLE, qs::JUST_COMPLETED) || party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        member_set_completed(q, member);
    }
}

/// Check every player for missed completion.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::TEMPLE, qs::COMPLETED) || q.qget(player, real::TEMPLE, qs::STEP4) {
        return;
    }
    q.qset(player, real::TEMPLE, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::TEMPLE, 0);
}

/// Check every player for the completion sound.
fn complete_sound(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::TEMPLE, qs::JUST_COMPLETED) {
        q.sound(player, 0x40);
    }
}

/// Count Act III players who need the flail or the Cube.
fn count_item_needs(q: &mut Quests, index: usize, player: usize) {
    if q.players[player].room.is_none() || q.player_act(player) != Some(2) {
        return;
    }
    if !q.qget(player, real::KHALIM, qs::COMPLETED) && !q.has_item(player, FLAIL) && !q.has_item(player, WILL) {
        q.list[index].sp.a3q5.flail_drop_player_count += 1;
    }
    if !q.has_item(player, BOX) {
        q.list[index].sp.a3q5.box_drop_player_count += 1;
    }
}

/// Handle the death of a Council member or the monster representing the orb.
fn monster_killed(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(target) = args.target else { return };
    if target.class == ORB_MONSTER {
        q.request(Request::NoTreasureClass { unit: target.unit() });
        return;
    }
    let data = &q.list[index].sp.a3q5;
    if !data.first_flail_dropped || !data.box_dropped {
        q.list[index].sp.a3q5.flail_drop_player_count = 0;
        q.list[index].sp.a3q5.box_drop_player_count = 0;
        q.for_players(index, count_item_needs);
    }
    let at = target.unit();
    if !q.list[index].sp.a3q5.first_flail_dropped {
        let needed = q.list[index].sp.a3q5.flail_drop_player_count;
        let mut dropped = 0;
        for _ in 0..needed {
            if q.reward_drop(at, FLAIL, QUALITY_UNIQUE, seeds) {
                dropped += 1;
            }
        }
        if dropped != 0 {
            q.list[index].sp.a3q5.first_flail_dropped = true;
            if let Some(khalim) = q.find(int::KHALIM) {
                q.list[khalim].sp.a3q2.will_count += dropped;
                q.list[khalim].sp.a3q2.orb_count_updated = true;
            }
        }
    } else if !q.list[index].sp.a3q5.box_dropped {
        q.list[index].sp.a3q5.box_dropped = true;
        for _ in 0..q.list[index].sp.a3q5.box_drop_player_count {
            q.reward_drop(at, BOX, QUALITY_NORMAL, seeds);
        }
    }
    if !q.list[index].not_intro || q.list[index].sp.a3q5.council_kills_remaining <= 0 {
        return;
    }
    q.list[index].sp.a3q5.council_kills_remaining -= 1;
    if q.list[index].sp.a3q5.council_kills_remaining != 0 {
        return;
    }
    q.list[index].sp.a3q5.last_killed_council_guid = target.guid;
    q.list[index].sp.a3q5.last_killed_council_room = target.room;
    q.list[index].packet_flags = 0;
    let broadcast = if q.list[index].sp.a3q5.jerhyn_ai_active {
        q.list[index].state = 7;
        0xD
    } else {
        q.list[index].state = 6;
        4
    };
    q.notify_with(index, broadcast, notify_player);
    q.for_players(index, check_near_travincal);
    q.for_players(index, propagate);
    q.for_players(index, cannot_complete);
    q.for_players(index, complete_sound);
    q.set_game_flag(real::TEMPLE, qs::JUST_COMPLETED);
}

/// Complete Khalim's Will for eligible party members of the orb smasher.
fn member_complete_khalims_will(q: &mut Quests, member: usize) {
    if q.qget(member, real::KHALIM, qs::COMPLETED) {
        remove_khalim_parts(q, member);
        return;
    }
    if q.players[member].room.is_none() || q.player_act(member) != Some(2) {
        return;
    }
    q.qset(member, real::KHALIM, qs::COMPLETED);
    q.qset(member, real::KHALIM, qs::JUST_COMPLETED);
    if !q.players[member].trading {
        remove_khalim_parts(q, member);
    }
    if q.qget(member, real::TEMPLE, qs::STEP4) && !q.qget(member, real::TEMPLE, qs::COMPLETED) {
        q.qset(member, real::TEMPLE, qs::COMPLETED);
    }
}

/// Launch the orb on the second strike with Khalim's Will equipped.
pub fn smash_compelling_orb(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if op.object.mode != 0 {
        return 0;
    }
    let player = op.player;
    if q.players[player].weapon != WILL {
        q.sound(player, 0x13);
        return 0;
    }
    let Some(index) = q.find(int::TEMPLE) else { return 0 };
    q.list[index].sp.a3q5.compelling_orb_use_count += 1;
    if q.list[index].sp.a3q5.compelling_orb_use_count < 2 {
        return 0;
    }
    q.qset(player, real::KHALIM, qs::COMPLETED);
    q.qset(player, real::KHALIM, qs::JUST_COMPLETED);
    q.remove_item(player, WILL);
    if q.qget(player, real::TEMPLE, qs::STEP4) && !q.qget(player, real::TEMPLE, qs::COMPLETED) {
        q.qset(player, real::TEMPLE, qs::COMPLETED);
    }
    if q.list[index].sp.a3q5.compelling_orb_spawned {
        let guid = q.list[index].sp.a3q5.compelling_orb_guid;
        q.request(Request::LaunchOrb { unit: UnitRef { unit_type: unit::MONSTER, guid } });
    }
    let object = op.object.unit();
    q.request(Request::SetMode { unit: object, mode: 1 });
    q.request(Request::SetEvent { unit: object, event: 1, delay: op.frame_count1 >> 8 });
    q.list[index].sp.a3q5.jerhyn_ai_active = true;
    q.notify_players_about_event(10);
    q.sequence_filter(index);
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            member_complete_khalims_will(q, member);
        }
    }
    0
}

/// Initialize the door to Mephisto.
pub fn init_mephisto_door(q: &mut Quests, object: Target) {
    let Some(index) = q.find(int::TEMPLE) else { return };
    if q.list[index].sp.a3q5.jerhyn_ai_active {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
    }
}

/// Restore the opened mode after use and spawn the orb's monster once.
pub fn init_compelling_orb(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::TEMPLE) else { return };
    if q.list[index].sp.a3q5.jerhyn_ai_active {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
    }
    if q.list[index].sp.a3q5.compelling_orb_spawned {
        return;
    }
    let spawn = Spawn::MonsterAt { class: ORB_MONSTER, room: object.room, x: object.x, y: object.y, mode: 1, radius: 0, flags: 0 };
    let Some(monster) = q.spawn(spawn, seeds) else { return };
    q.request(Request::NoTreasureClass { unit: monster.unit() });
    q.list[index].sp.a3q5.compelling_orb_guid = monster.guid;
    q.list[index].sp.a3q5.compelling_orb_spawned = true;
}
