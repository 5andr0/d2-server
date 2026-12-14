//! A2Q4 The Arcane Sanctuary. Drognan (0xB1, message 0x175) and Jerhyn (0xC9, message 0x179) open
//! the palace. The harem guard (0x14B) hints at the Summoner. Horazon's journal (message 0x18C)
//! credits players in the sanctuary and opens the portal to the Canyon of the Magi.

use super::quests::handlers;
use super::request::unit;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Seeds, SeqFilter, Spawn, StatusFilter, Target, ev, gossip, guid_add, int, npc_info, qs, real, unset_steps};
use crate::quest::request::Request;

const HAREM_GUARD: i32 = 0x14B;
const DROGNAN: i32 = 0xB1;
const JERHYN: i32 = 0xC9;
const LUT_GHOLEIN: i32 = 0x28;
/// Levels along the route from the harem to the canyon.
const HAREM_1: i32 = 0x32;
pub const PALACE_CELLAR_3: i32 = 0x36;
pub const ARCANE_SANCTUARY: i32 = 0x4A;
const CANYON_OF_THE_MAGI: i32 = 0x2E;
/// Object blocking access to the harem.
const HAREM_BLOCKER: i32 = 0x13E;
/// Portal to the Canyon of the Magi.
const CANYON_PORTAL: i32 = 0x3C;

/// Palace access, Jerhyn's position and portal progress.
#[derive(Clone, Debug, Default)]
pub struct Data {
    /// Set by Drognan's message 0x175.
    pub spoke_flag: bool,
    pub portal_spawn_room: Option<u32>,
    pub jerhyn_ai_active: bool,
    pub should_spawn_jerhyn: bool,
    pub drognan_summoner_hint: bool,
    pub jerhyn_walk_pending: bool,
    pub jerhyn_walk_issued: bool,
    pub jerhyn_relocated: bool,
    pub jerhyn_initial: bool,
    pub jerhyn_gate_opened: bool,
    /// The harem blocker exists.
    pub blocker_spawned: bool,
    pub jerhyn_coords_stored: bool,
    pub portal_spawned: bool,
    pub summoner_killed: bool,
    pub summoner_coords_fallback: bool,
    pub player_near_blocker: bool,
    pub player_near_blocker_guid: Option<u32>,
    pub blocker_x: i32,
    pub blocker_y: i32,
    pub jerhyn_x: i32,
    pub jerhyn_y: i32,
    pub summoner_coords: (i32, i32),
    /// ID of the harem blocker.
    pub blocker_guid: Option<u32>,
    pub jerhyn_monster_guid: Option<u32>,
    /// State 2 means the portal has been placed.
    pub portal_placed_state: u16,
    pub operate_state1: i16,
    pub operate_state2: i16,
    pub blocker_neutral: bool,
}

/// Initialize palace access and quest handlers.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A2Q4;
    quest.handlers = handlers(&[ev::NPC_ACTIVATE, ev::NPC_MESSAGE, ev::LEVEL_CHANGE, ev::PLAYER_LEFT, ev::NPC_DEACTIVATE, ev::STARTED_GAME]);
    quest.active = true;
    quest.state = 0;
    quest.real = real::ARCANE;
    quest.status = StatusFilter::None;
    quest.init_no = 5;
    quest.seq = SeqFilter::Quest;
    quest.sp.a2q4 = Data::default();
    quest.kind = Kind::Arcane;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::LEVEL_CHANGE => level_change(q, index, args, seeds),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Choose palace access prompts from the quest steps and blocker state.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let step = |state| q.qget(player, real::ARCANE, state);
    if step(qs::COMPLETED) {
        return false;
    }
    let quest = &q.list[index];
    let data = &quest.sp.a2q4;
    match class {
        HAREM_GUARD if !step(qs::REWARD_AWAITS) => match data.portal_placed_state {
            2 => data.blocker_neutral && !step(qs::STEP8),
            0 => !step(qs::STEP7),
            _ => false,
        },
        DROGNAN => quest.state == 1 && !step(qs::REWARD_AWAITS),
        JERHYN => quest.state == 2 && !step(qs::REWARD_AWAITS),
        _ => false,
    }
}

/// Send the current sanctuary update unless the player's record suppresses it.
fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::ARCANE, int::ARCANE);
}

/// Copy the current step to the player's quest record.
fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::ARCANE, qs::COMPLETED) || q.qget(player, real::ARCANE, qs::REWARD_AWAITS) {
        return;
    }
    let step = match (q.list[index].state, q.list[index].prev) {
        (2, _) => qs::STEP2,
        (3, _) => qs::STEP3,
        (4, 2 | 3) => qs::STEP4,
        (4, 4) => qs::STEP5,
        _ => return,
    };
    q.qset(player, real::ARCANE, step);
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    if args.target.map(|t| t.class as i16) != Some(DROGNAN as i16) || !q.list[index].sp.a2q4.spoke_flag {
        return;
    }
    q.notify_with(index, 2, notify_player);
    q.list[index].sp.a2q4.spoke_flag = false;
    q.list[index].clear(ev::NPC_DEACTIVATE);
    q.for_players(index, sync);
}

/// Check whether portal placement has reached state 2.
pub fn journal_state(q: &Quests) -> bool {
    q.find(int::ARCANE).is_some_and(|index| q.list[index].sp.a2q4.portal_placed_state == 2)
}

/// Open access through the harem blocker and update quest progress.
fn on_journal_activate(q: &mut Quests, index: usize) {
    let data = &mut q.list[index].sp.a2q4;
    data.drognan_summoner_hint = true;
    if data.portal_placed_state == 0 {
        data.blocker_neutral = true;
    }
    data.portal_placed_state = 2;
    q.for_players(index, sync);
    let data = &q.list[index].sp.a2q4;
    if !data.blocker_spawned {
        return;
    }
    let Some(blocker) = data.blocker_guid.and_then(|guid| q.unit(unit::OBJECT, guid)) else { return };
    q.request(Request::SetMode { unit: blocker.unit(), mode: 2 });
    q.request(Request::RemoveCollision { unit: blocker.unit() });
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let (npc, message) = (args.old, args.new);
    if npc == HAREM_GUARD {
        match message {
            0xBA => q.qset(player, real::ARCANE, qs::STEP7),
            0xBB..=0xBD => q.qset(player, real::ARCANE, qs::STEP8),
            _ => {}
        }
        return;
    }
    if (0x18D..=0x197).contains(&message) {
        q.send_npc_gossip(player, args.target, seeds);
        if q.qget(player, real::ARCANE, qs::REWARD_AWAITS) {
            q.qunset(player, real::ARCANE, qs::REWARD_AWAITS);
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
        }
    }
    if message == 0x18C {
        if q.list[index].not_intro && q.list[index].prev < 5 {
            q.list[index].packet_flags = 0;
            q.list[index].prev = 5;
        }
        let room = q.list[index].sp.a2q4.portal_spawn_room;
        if !q.list[index].sp.a2q4.portal_spawned && room.is_some() && q.players[player].room == room {
            let (x, y) = (q.players[player].x, q.players[player].y);
            let portal = Spawn::Portal { class: CANYON_PORTAL, room, x, y, level: CANYON_OF_THE_MAGI, mode: 0 };
            let found = Spawn::Found { size: 2, mask: 0xBE11, distance: 8, inner: Box::new(portal) };
            if q.spawn_now(&found, seeds).is_some() {
                q.list[index].sp.a2q4.portal_spawned = true;
                q.set_game_flag(real::ARCANE, qs::JUST_COMPLETED);
            }
        }
    }
    if npc == DROGNAN {
        if message == 0x175 {
            q.list[index].state = 2;
            q.list[index].sp.a2q4.spoke_flag = true;
            on_journal_activate(q, index);
            q.send_npc_gossip(player, args.target, seeds);
        }
    } else if npc == JERHYN && message == 0x179 {
        q.list[index].state = 3;
        q.send_npc_gossip(player, args.target, seeds);
        q.notify_with(index, 3, notify_player);
        q.for_players(index, sync);
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    if class == HAREM_GUARD {
        let line = if q.list[index].sp.a2q4.drognan_summoner_hint { q.seed.draw() % 3 + 8 } else { 7 };
        q.add_gossip(index, HAREM_GUARD, line as usize);
        return;
    }
    if q.qget(player, real::ARCANE, qs::REWARD_AWAITS) {
        q.add_gossip(index, class, 4);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 5);
        return;
    }
    let quest = &q.list[index];
    if quest.state == 0 || !quest.not_intro || q.qget(player, real::ARCANE, qs::COMPLETED) {
        return;
    }
    if quest.state >= 5 && !q.qget(player, real::ARCANE, qs::JUST_COMPLETED) {
        return;
    }
    // Select the message for this quest state.
    const TABLE: [i32; 7] = [-1, 0, 1, 2, 3, 4, 0];
    let Some(&line) = TABLE.get(quest.state as usize) else { return };
    if (0..0xC).contains(&line) {
        q.add_gossip(index, class, line as usize);
    }
}

/// Apply completion to a player or eligible party member.
fn set_arcane_complete(q: &mut Quests, player: usize) {
    for state in [qs::JUST_COMPLETED, qs::REWARD_AWAITS, qs::COMPLETED] {
        q.qset(player, real::ARCANE, state);
    }
    unset_steps(q.rec_mut(player), real::ARCANE);
    q.qset(player, real::ARCANE, qs::STEP8);
    q.qset(player, real::ARCANE, qs::STEP7);
}

/// Credit players in the Arcane Sanctuary and their Act II party members.
fn check_arcane_and_reward(q: &mut Quests, _index: usize, player: usize) {
    let open = |q: &Quests, p: usize| !q.qget(p, real::ARCANE, qs::COMPLETED) && !q.qget(p, real::ARCANE, qs::REWARD_AWAITS);
    if !open(q, player) || q.players[player].room.is_none() || q.players[player].level != Some(ARCANE_SANCTUARY) {
        return;
    }
    set_arcane_complete(q, player);
    let party = q.players[player].party;
    if party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        if open(q, member) && q.players[member].room.is_some() && q.player_act(member) == Some(1) {
            set_arcane_complete(q, member);
        }
    }
}

/// Mark players who can no longer finish in this game.
fn cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if !q.qget(player, real::ARCANE, qs::COMPLETED) && !q.qget(player, real::ARCANE, qs::REWARD_AWAITS) {
        q.qset(player, real::ARCANE, qs::CANNOT_COMPLETE);
    }
}

/// Look up The Summoner by internal ID 13.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    if q.list[index].state == 0 && q.list[index].not_intro {
        q.list[index].state = 1;
        q.chain(int::ARCANE, Some(int::TOMBS));
    }
    true
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let placed = |q: &mut Quests| {
        let data = &mut q.list[index].sp.a2q4;
        data.drognan_summoner_hint = true;
        data.portal_placed_state = 2;
    };
    if q.qget(player, real::TAINTED_SUN, qs::COMPLETED) {
        placed(q);
    }
    if q.qget(player, real::ARCANE, qs::COMPLETED) || q.qget(player, real::ARCANE, qs::REWARD_AWAITS) {
        q.set_game_flag(real::ARCANE, qs::JUST_COMPLETED);
        placed(q);
        return;
    }
    if q.has_item(player, super::a2q2::STAFF) {
        q.list[index].prev = 1;
        q.list[index].state = 1;
    }
    let resume = [(qs::STEP5, 4, 4), (qs::STEP4, 3, 4), (qs::STEP3, 3, 3), (qs::STEP2, 2, 2)];
    if let Some(&(_, prev, state)) = resume.iter().find(|(step, _, _)| q.qget(player, real::ARCANE, *step)) {
        q.list[index].prev = prev;
        q.list[index].state = state;
        placed(q);
    }
    if q.qget(player, real::STAFF, qs::COMPLETED) {
        placed(q);
    }
}

/// Update palace access after the staff is assembled.
pub fn staff_assembled(q: &mut Quests) {
    let Some(index) = q.find(int::ARCANE) else { return };
    if !q.list[index].not_intro {
        on_journal_activate(q, index);
        return;
    }
    if q.list[index].state == 0 {
        q.list[index].state = 1;
    }
    if q.list[index].prev == 0 {
        q.notify_with(index, 1, notify_player);
    }
}

/// Check whether Jerhyn's gate is open.
pub fn check_jerhyn_gate_open(q: &mut Quests) -> bool {
    let Some(index) = q.find(int::ARCANE) else { return false };
    let data = &mut q.list[index].sp.a2q4;
    if data.jerhyn_initial && !data.jerhyn_gate_opened {
        data.jerhyn_gate_opened = true;
        return true;
    }
    false
}

/// For object event 0x7A, place the blocker two subtiles left and one above the unit. Retry at the
/// unit's height if needed.
pub fn block_harem_room(q: &mut Quests, unit: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::ARCANE) else { return };
    let (px, py, room) = (unit.x, unit.y, unit.room);
    let data = &mut q.list[index].sp.a2q4;
    if data.drognan_summoner_hint || data.blocker_spawned {
        return;
    }
    data.portal_placed_state = 0;
    data.blocker_x = px - 2;
    data.blocker_y = py - 1;
    let x = data.blocker_x;
    let mut blocker = q.spawn(Spawn::Object { class: HAREM_BLOCKER, room, x, y: py - 1, mode: 0 }, seeds);
    if blocker.is_none() {
        q.list[index].sp.a2q4.blocker_y = py;
        blocker = q.spawn(Spawn::Object { class: HAREM_BLOCKER, room, x, y: py, mode: 0 }, seeds);
    }
    let Some(blocker) = blocker else { return };
    q.request(Request::InitFlags { unit: blocker.unit() });
    let data = &mut q.list[index].sp.a2q4;
    data.blocker_spawned = true;
    data.blocker_guid = Some(blocker.guid);
}

/// Restore the blocker's mode and remove collision once open.
pub fn init_harem_blocker(q: &mut Quests, blocker: Target) {
    let Some(index) = q.find(int::ARCANE) else { return };
    let state = q.list[index].sp.a2q4.portal_placed_state;
    q.request(Request::SetMode { unit: blocker.unit(), mode: state as u8 });
    q.list[index].sp.a2q4.blocker_guid = Some(blocker.guid);
    if state == 2 {
        q.request(Request::RemoveCollision { unit: blocker.unit() });
    }
}

/// Stop at the first eligible player within 30 units of the blocker.
pub fn check_distance_to_harem_blocker(q: &mut Quests, player: usize) -> bool {
    let pos = (q.players[player].x, q.players[player].y);
    check_player_at_blocker(q, player, pos)
}

fn check_player_at_blocker(q: &mut Quests, player: usize, (x, y): (i32, i32)) -> bool {
    if q.qget(player, real::TOMBS, qs::COMPLETED) || q.qget(player, real::TOMBS, qs::REWARD_AWAITS) {
        return false;
    }
    let Some(index) = q.find(int::ARCANE) else { return false };
    let (bx, by) = (q.list[index].sp.a2q4.blocker_x, q.list[index].sp.a2q4.blocker_y);
    let distance = super::distance_to_coords(x, y, bx, by);
    if distance <= 0x1E {
        let guid = q.players[player].guid;
        let data = &mut q.list[index].sp.a2q4;
        data.player_near_blocker = true;
        data.player_near_blocker_guid = Some(guid);
        return true;
    }
    false
}

pub(crate) enum JerhynAction {
    Default,
    Wait,
    Walk,
    Relocate(Target),
}

/// State one re-arms the walk on each decision. Only the first leg waits for a player.
pub(crate) fn jerhyn_action(q: &mut Quests, (x, y): (i32, i32), player_pos: impl Fn(u32) -> Option<(i32, i32)>) -> JerhynAction {
    let Some(index) = q.find(int::ARCANE) else { return JerhynAction::Default };
    let quest = &q.list[index];
    if !quest.not_intro || !quest.sp.a2q4.should_spawn_jerhyn
        || q.game_flag(real::ARCANE, qs::JUST_COMPLETED) || q.game_flag(real::TOMBS, qs::JUST_COMPLETED)
        || super::a2q6::not_started(q) || quest.sp.a2q4.jerhyn_relocated
    {
        return JerhynAction::Default;
    }

    let at_state1 = super::a2q6::at_state1(q);
    let data = &mut q.list[index].sp.a2q4;
    data.jerhyn_walk_pending |= at_state1;
    if !data.jerhyn_walk_pending {
        return JerhynAction::Default;
    }
    if !data.jerhyn_walk_issued || data.jerhyn_initial {
        data.player_near_blocker = false;
        data.player_near_blocker_guid = None;
        for player in q.player_order() {
            if let Some(pos) = player_pos(q.players[player].guid)
                && check_player_at_blocker(q, player, pos)
            {
                let data = &mut q.list[index].sp.a2q4;
                data.jerhyn_walk_issued = true;
                data.jerhyn_walk_pending = false;
                return JerhynAction::Walk;
            }
        }
        return JerhynAction::Wait;
    }
    if !data.blocker_spawned {
        return JerhynAction::Wait;
    }
    if super::distance_to_coords(x, y, data.blocker_x, data.blocker_y) > 2 {
        data.summoner_coords_fallback = true;
        data.summoner_killed = false;
        return JerhynAction::Walk;
    }
    let guid = data.blocker_guid;
    guid.and_then(|id| q.unit(unit::OBJECT, id)).map_or(JerhynAction::Wait, JerhynAction::Relocate)
}

/// Check for a placed portal before the Summoner dies or fallback coordinates take effect.
pub fn sanctuary_complete(q: &Quests) -> bool {
    let Some(index) = q.find(int::ARCANE) else { return true };
    let data = &q.list[index].sp.a2q4;
    !data.summoner_killed && !data.summoner_coords_fallback && data.portal_placed_state == 2
}

/// Use the kill position or shift the fallback position four subtiles north.
pub fn summoner_coords(q: &Quests) -> Option<(i32, i32)> {
    let index = q.find(int::ARCANE)?;
    let data = &q.list[index].sp.a2q4;
    let (x, y) = data.summoner_coords;
    if data.summoner_killed {
        return Some((x, y));
    }
    data.summoner_coords_fallback.then_some((x, y - 4))
}

/// Read Horazon's journal and open the canyon portal.
pub fn read_horazons_journal(q: &mut Quests, op: &ObjectOperate) -> bool {
    let journal = op.object;
    if journal.mode == 0 {
        q.request(Request::SetMode { unit: journal.unit(), mode: 1 });
        q.request(Request::SetEvent { unit: journal.unit(), event: 1, delay: op.frame_count1 >> 8 });
    }
    let Some(index) = q.find(int::ARCANE) else { return false };
    q.send(op.player, npc_info(unit::OBJECT, journal.guid, &[(0, 0x18C)]));
    q.list[index].sp.a2q4.portal_spawn_room = journal.room;
    if q.list[index].not_intro && q.list[index].state != 5 {
        q.list[index].state = 5;
        q.for_players(index, check_arcane_and_reward);
        q.for_players(index, cannot_complete);
        // Reading JustCompleted here has no effect on the result.
    }
    false
}

/// Initialize the paired portals in the Arcane Sanctuary and Palace Cellar Level 3.
pub fn init_sanctuary_portal(q: &mut Quests, portal: Target, frame_count1: u32) {
    let Some(index) = q.find(int::ARCANE) else { return };
    let level = q.room_level(portal.room);
    let data = &mut q.list[index].sp.a2q4;
    let state = match level {
        Some(ARCANE_SANCTUARY) => &mut data.operate_state1,
        Some(PALACE_CELLAR_3) => &mut data.operate_state2,
        _ => return,
    };
    let mode = *state as u16 as u8;
    let fire = *state == 1;
    if fire {
        *state = 2;
    }
    q.request(Request::SetMode { unit: portal.unit(), mode });
    if fire {
        q.request(Request::SetEvent { unit: portal.unit(), event: 1, delay: (frame_count1 >> 8) + 1 });
    }
}

/// Update the portal mode for the level of origin.
pub fn set_object_operate_state(q: &mut Quests, from_level: i32) {
    let Some(index) = q.find(int::ARCANE) else { return };
    let data = &mut q.list[index].sp.a2q4;
    if from_level == ARCANE_SANCTUARY {
        if data.operate_state2 == 0 {
            data.operate_state2 = 1;
            data.operate_state1 = 2;
        }
    } else if from_level == PALACE_CELLAR_3 && data.operate_state1 == 0 {
        data.operate_state1 = 1;
        data.operate_state2 = 2;
    }
}

/// Return `None` if Jerhyn is gone, `Some(true)` if an interaction was cleared, or `Some(false)` if
/// he was removed.
fn retire_jerhyn_monster(q: &mut Quests, index: usize) -> Option<bool> {
    let guid = q.list[index].sp.a2q4.jerhyn_monster_guid?;
    let jerhyn = q.unit(unit::MONSTER, guid)?.unit();
    if q.npc_busy(guid, None) {
        q.clear_ai_sub(jerhyn);
        return Some(true);
    }
    q.request(Request::RemoveMonsterNow { guid });
    q.units.remove(&jerhyn);
    q.list[index].sp.a2q4.jerhyn_ai_active = false;
    Some(false)
}

/// Both attempts use the same search result. Only the monster placement can widen.
pub(crate) fn try_jerhyn_at<S: Seeds + ?Sized>(seeds: &mut S, room: u32, [x, y]: [i32; 2]) -> Option<Target> {
    [-1, 2].into_iter().find_map(|radius| {
        seeds.spawn(&Spawn::MonsterAt { class: JERHYN, room: Some(room), x, y, mode: 1, radius, flags: 0 })
    })
}

/// Move Jerhyn to the replacement position.
fn replace_jerhyn(q: &mut Quests, index: usize, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) {
    if q.list[index].sp.a2q4.jerhyn_ai_active && retire_jerhyn_monster(q, index) == Some(true) {
        return;
    }
    if q.list[index].sp.a2q4.should_spawn_jerhyn {
        return;
    }
    let Some(room) = room else { return };
    let dx = if super::a2q6::not_started(q) { 0xF } else { -10 };
    let Some((jerhyn, [home_x, home_y])) = seeds.spawn_replacement_jerhyn(room, [x + dx, y - 3]) else { return };
    q.units.insert(jerhyn.unit(), jerhyn);
    q.request(Request::InitFlags { unit: jerhyn.unit() });
    let data = &mut q.list[index].sp.a2q4;
    data.should_spawn_jerhyn = true;
    if !data.jerhyn_coords_stored {
        data.jerhyn_coords_stored = true;
        data.jerhyn_x = home_x;
        data.jerhyn_y = home_y;
    }
}

/// Update palace access and Jerhyn's placement on level changes.
fn level_change(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.new == ARCANE_SANCTUARY {
        let mut advanced = false;
        if q.list[index].state < 4 {
            advanced = true;
            q.list[index].state = 4;
        }
        if q.list[index].prev < 4 {
            q.notify_with(index, 4, notify_player);
        } else if !advanced {
            return;
        }
        q.for_players(index, sync);
        return;
    }
    if args.new == HAREM_1 {
        q.qset(player, real::ARCANE, qs::STEP8);
        q.qset(player, real::ARCANE, qs::STEP7);
    }
    if args.old != LUT_GHOLEIN {
        return;
    }
    if q.list[index].sp.a2q4.jerhyn_ai_active && retire_jerhyn_monster(q, index).is_none() {
        q.list[index].sp.a2q4.jerhyn_ai_active = false;
    }
    let data = &q.list[index].sp.a2q4;
    if !data.should_spawn_jerhyn && data.blocker_spawned {
        if let Some(blocker) = data.blocker_guid.and_then(|guid| q.unit(unit::OBJECT, guid)) {
            replace_jerhyn(q, index, blocker.room, blocker.x, blocker.y, seeds);
        }
    }
    q.remove_player_from_quest(index, args);
    if q.qget(player, real::ARCANE, qs::COMPLETED) || q.qget(player, real::ARCANE, qs::REWARD_AWAITS) || q.list[index].state != 3 {
        return;
    }
    q.list[index].state = 4;
    q.for_players(index, sync);
}

/// Place Jerhyn at his preset position.
pub fn place_jerhyn(q: &mut Quests, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::ARCANE) else { return };
    if q.list[index].sp.a2q4.should_spawn_jerhyn || q.game_flag(real::SPOKE_TO_JERHYN, qs::JUST_COMPLETED) || q.game_flag(real::ARCANE, qs::JUST_COMPLETED) {
        return;
    }
    if !q.find(int::TOMBS).is_some_and(|tombs| q.list[tombs].not_intro && q.list[tombs].state < 2) {
        return;
    }
    let monster = Spawn::MonsterAt { class: JERHYN, room, x, y, mode: 1, radius: -1, flags: 0 };
    let Some(jerhyn) = q.spawn(Spawn::Found { size: 2, mask: 0x100, distance: 10, inner: Box::new(monster) }, seeds) else { return };
    let data = &mut q.list[index].sp.a2q4;
    data.jerhyn_ai_active = true;
    data.jerhyn_monster_guid = Some(jerhyn.guid);
}

/// Place the guard in front of Jerhyn.
pub fn place_guard_in_front_of_jerhyn(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::ARCANE) else { return };
    if !q.game_flag(real::TOMBS, qs::JUST_COMPLETED) {
        let (x, y) = (object.x + 1, object.y);
        q.list[index].sp.a2q4.summoner_coords = (x, y);
        q.spawn(Spawn::MonsterAt { class: HAREM_GUARD, room: object.room, x, y, mode: 1, radius: 0, flags: 0 }, seeds);
    }
    q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 1 });
    if q.list[index].sp.a2q4.should_spawn_jerhyn {
        return;
    }
    if !q.game_flag(real::SPOKE_TO_JERHYN, qs::JUST_COMPLETED) && !q.game_flag(real::RADAMENT, qs::JUST_COMPLETED) && q.find(int::TOMBS).is_some_and(|tombs| q.list[tombs].not_intro && q.list[tombs].state < 2) {
        return;
    }
    replace_jerhyn(q, index, object.room, object.x, object.y, seeds);
}

/// Decide whether Jerhyn should block access.
pub fn jerhyn_should_block(q: &Quests) -> bool {
    let Some(index) = q.find(int::ARCANE) else { return true };
    if !q.list[index].sp.a2q4.should_spawn_jerhyn {
        return true;
    }
    let Some(radament) = q.find(int::RADAMENT) else { return true };
    if !(q.list[radament].not_intro && q.list[radament].state != 5) {
        return true;
    }
    let tombs_below_4 = super::a2q6::less_than_state4(q);
    !(!tombs_below_4 && q.list[index].not_intro && q.list[index].state < 2)
}
