//! A1Q4 The Search for Cain. Akara (0x94) deciphers the Inifuss scroll (`bks` to `bkd`). Activating
//! the Cairn Stones (0x11..=0x15) in the rolled order opens Tristram. Opening the gibbet frees
//! Cain, and Akara rewards the rescue with a ring.
//!
//! The quest tracks the Tristram objects and requests world changes. It also handles the cow portal
//! recipe and the Cow King's death.

use super::quests::handlers;
use super::{
    Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, code, ev, gossip, guid_add,
    guid_remove, int, qs, quest_state, real, unit,
};

const AKARA: i32 = 0x94;
pub(crate) const CAIN_TOWN: i32 = crate::preset_resources::act1_town::moor_border::room_population::TownCain::CLASS;
pub(crate) const CAIN_TRISTRAM: i32 = 0x92;
const ROGUE_ENCAMPMENT: i32 = 1;
const TRISTRAM: i32 = 0x26;
const COW_LEVEL: i32 = 0x27;
const TREE: i32 = 0x1E;
const SCROLL_TREE: i32 = 0x1A;
/// `'bks '` (the Scroll of Inifuss).
pub const SCROLL: u32 = code(b"bks ");
/// `'bkd '` (the deciphered scroll).
pub const DECIPHERED: u32 = code(b"bkd ");
const RING: u32 = code(b"rin ");
pub const TIMER_PORTAL: u8 = 0;
const TIMER_REMOVE_CAIN: u8 = 1;

/// Rescue progress, stone order and portal state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub guids1: Vec<u32>,
    pub guids2: Vec<u32>,
    pub dialog_state2: bool,
    pub deciphered_pending: bool,
    pub scroll_guid_set: bool,
    pub scroll_deciphered: bool,
    pub scroll_guid: u32,
    pub reward_retry_count: i32,
    pub reward_ready: bool,
    pub stone_sequence_complete: bool,
    pub stone_order_rolled: bool,
    /// Stone classes in activation order.
    pub stones: [i16; 5],
    pub stone_guids: [u32; 5],
    pub stone_index: u8,
    pub no_scroll_clicks: u16,
    pub rescue_armed: bool,
    pub gibbet_guid: u32,
    pub tree_saved: bool,
    pub tree_guid: u32,
    pub stones_state: u8,
    pub cairn_anim: u8,
    pub objects_activated: bool,
    pub portal_spawn_pending: [bool; 5],
    pub cain_saved: bool,
    pub pending_cain: bool,
    pub portal_armed: bool,
    pub stones_rolled: bool,
    pub portal_spawned: bool,
    pub guard_timer_armed: bool,
    pub cain_guid: u32,
    pub cain_spawn_object: Option<Target>,
    pub player_guid: u32,
    pub found_scroll: bool,
    pub stones_restore_pending: bool,
    pub stones_solved: bool,
    pub portal_guid: u32,
    /// The portal timer can be armed before the portal exists.
    pub portal_timer: bool,
    pub portal_made: bool,
    pub gibbet_saved: bool,
    pub gibbet_object: u32,
    pub visitor: Option<usize>,
    pub tristram_initialized: bool,
    pub tristram_active: bool,
    /// Cage events counted while Cain walks in town. The sixth lets the cage advance.
    pub cain_town_walks: i32,
    /// Cain has reached the portal in town.
    pub cain_at_portal: bool,
    /// Tristram setup created the cage.
    pub cage_made: bool,
    /// Preserve the first cell recorded for the freed Cain.
    pub cain_pos_stored: bool,
    /// Cell where the freed Cain's cage belongs.
    pub cain_pos: (i32, i32),
    /// The cage has been placed at the saved cell.
    pub cage_spawned: bool,
    /// Object ID of Cain's cage.
    pub cage_guid: u32,
    /// Portal coordinates remain zero because no update sets them.
    pub portal_x: i32,
    pub portal_y: i32,
    pub left_tristram: bool,
    pub forced: bool,
    pub shield_drop_active: bool,
    pub shields_remaining: i32,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[
        ev::LEVEL_CHANGE,
        ev::ITEM_PICKED_UP,
        ev::ITEM_EVENT,
        ev::JOINED_GAME,
        ev::ITEM_DISCONNECT,
        ev::MONSTER_KILLED,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::PLAYER_LEFT,
        ev::NPC_DEACTIVATE,
        ev::STARTED_GAME,
    ]);
    quest.gossip = gossip::A1Q4;
    quest.real = real::CAIN;
    quest.prev = 0;
    quest.active = true;
    quest.status = StatusFilter::None;
    quest.init_no = 6;
    quest.seq = SeqFilter::Quest;
    quest.kind = Kind::Cain;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::LEVEL_CHANGE => level_change(q, index, args, seeds),
        ev::ITEM_PICKED_UP => {
            if q.list[index].not_intro {
                sync_all(q, index);
            }
        }
        ev::ITEM_EVENT => {
            if !q.list[index].sp.a1q4.stone_sequence_complete && q.list[index].state <= 5 {
                q.list[index].state = 3;
                deactivate_stones(q, index);
            }
        }
        ev::JOINED_GAME => {
            let Some(player) = args.player else { return };
            let count = i32::from(q.has_item(player, DECIPHERED)) + i32::from(q.has_item(player, SCROLL));
            q.list[index].sp.a1q4.reward_retry_count += count;
        }
        ev::ITEM_DISCONNECT => dropped_with_item(q, index, args),
        ev::MONSTER_KILLED => monster_killed(q, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].sp.a1q4.guids1, guid);
            guid_remove(&mut q.list[index].sp.a1q4.guids2, guid);
        }
        ev::NPC_DEACTIVATE => npc_deactivate(q, index, args),
        ev::STARTED_GAME => started_game(q, index, args),
        _ => {}
    }
}

/// Copy the current step to the player's quest record.
fn sync(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::CAIN) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::CAIN, qs::STEP2),
        3..=5 => q.qset(player, real::CAIN, qs::STEP3),
        _ => {}
    }
}

fn sync_all(q: &mut Quests, index: usize) {
    for player in q.player_order() {
        sync(q, index, player);
    }
}

/// Apply pending quest changes when the conversation ends.
fn npc_deactivate(q: &mut Quests, index: usize, args: &Args) {
    match args.target.map_or(-1, |t| t.class) {
        AKARA => {
            if q.list[index].sp.a1q4.dialog_state2 {
                q.notify(index, 0, 1, true);
                q.list[index].sp.a1q4.dialog_state2 = false;
                sync_all(q, index);
            }
            if q.list[index].sp.a1q4.deciphered_pending {
                q.notify(index, 0, 3, true);
                sync_all(q, index);
                q.list[index].sp.a1q4.deciphered_pending = false;
            }
        }
        CAIN_TRISTRAM => q.list[index].sp.a1q4.left_tristram = true,
        _ => {}
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let guid = q.players[player].guid;
    if args.old != AKARA {
        if args.old != CAIN_TOWN {
            return;
        }
        match args.new {
            0x7D => {
                guid_add(&mut q.list[index].guids, guid);
                guid_remove(&mut q.list[index].sp.a1q4.guids1, guid);
                q.send_npc_gossip(player, args.target, seeds);
            }
            0x7E | 0x7B => {
                guid_add(&mut q.list[index].sp.a1q4.guids2, guid);
                q.send_npc_gossip(player, args.target, seeds);
            }
            _ => {}
        }
        return;
    }
    match args.new {
        0x61 => {
            q.list[index].sp.a1q4.dialog_state2 = true;
            q.list[index].state = 2;
            q.send_npc_gossip(player, args.target, seeds);
        }
        0x70 => {
            if !q.has_item(player, SCROLL) {
                return;
            }
            q.remove_item_now(player, SCROLL, seeds);
            let Some(scroll) = seeds.reward_quest_item_guid(q.players[player].client, DECIPHERED) else {
                q.list[index].sp.a1q4.reward_retry_count -= 1;
                return;
            };
            let data = &mut q.list[index].sp.a1q4;
            data.deciphered_pending = true;
            data.scroll_guid_set = true;
            data.scroll_deciphered = true;
            data.scroll_guid = scroll;
            q.list[index].state = 5;
            q.notify(index, 0, 3, false);
        }
        0x76 => {
            if !q.qget(player, real::CAIN, qs::REWARD_AWAITS) {
                return;
            }
            q.qset(player, real::CAIN, qs::COMPLETED);
            q.qunset(player, real::CAIN, qs::REWARD_AWAITS);
            guid_add(&mut q.list[index].guids, guid);
            q.send_quest_info(player);
            let (level, quality) = match q.difficulty {
                1 => (0x1E, 6),
                2 => (0x3C, 6),
                _ => (7, 4),
            };
            seeds.reward_item_now(q.players[player].client, RING, level, quality, true);
            q.send(player, quest_state(4, 2, 0, 0));
            q.send_npc_gossip(player, args.target, seeds);
            if q.qget(player, real::CAIN, qs::JUST_COMPLETED) {
                q.list[index].prev = 0xD;
                q.list[index].state = 6;
                if !q.game_flag(real::CAIN, qs::JUST_COMPLETED) {
                    q.set_game_flag(real::CAIN, qs::JUST_COMPLETED);
                    q.sequence_filter(index);
                }
            }
            if q.list[index].sp.a1q4.reward_ready {
                q.set_game_flag(real::CAIN, qs::JUST_COMPLETED);
            }
        }
        _ => {}
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let guid = q.players[player].guid;
    let has_scroll = q.has_item(player, SCROLL);
    if class == CAIN_TRISTRAM {
        q.add_gossip(index, CAIN_TRISTRAM, 9);
    }
    if q.list[index].sp.a1q4.stone_sequence_complete && q.has_item(player, DECIPHERED) {
        q.remove_item(player, DECIPHERED);
        q.list[index].sp.a1q4.reward_retry_count -= 1;
    }
    let awaits = q.qget(player, real::CAIN, qs::REWARD_AWAITS);
    let just = q.qget(player, real::CAIN, qs::JUST_COMPLETED);
    let in2 = q.list[index].sp.a1q4.guids2.contains(&guid);
    if class == CAIN_TOWN && !in2 && just {
        q.add_gossip(index, CAIN_TOWN, 5);
        return;
    }
    if awaits {
        if class == CAIN_TOWN {
            q.add_gossip(index, CAIN_TOWN, if in2 { 7 } else { 5 });
        } else {
            q.add_gossip(index, class, 5);
        }
        return;
    }
    if q.list[index].sp.a1q4.guids1.contains(&guid) {
        q.add_gossip(index, class, 6);
        return;
    }
    let participated = q.has_participated(index, player);
    if participated && class == CAIN_TOWN && !in2 {
        q.add_gossip(index, class, 5);
        return;
    }
    if participated {
        if q.qget(player, real::CAIN, qs::CANNOT_COMPLETE) {
            q.add_gossip(index, class, 8);
        } else if q.qget(player, real::CAIN, qs::COMPLETED) {
            q.add_gossip(index, class, 7);
        }
        return;
    }
    let state = q.list[index].state;
    if q.qget(player, real::CAIN, qs::CANNOT_COMPLETE)
        || state == 0
        || q.qget(player, real::CAIN, qs::COMPLETED)
        || q.qget(player, real::CAIN, qs::FINISHED_PREVIOUS)
    {
        return;
    }
    if !has_scroll && state == 4 {
        q.add_gossip(index, class, 2);
        return;
    }
    if has_scroll {
        q.add_gossip(index, class, 3);
        return;
    }
    if state >= 6 {
        return;
    }
    const TABLE: [i32; 8] = [-1, 0, 1, 2, 3, 4, 5, 6];
    let table = TABLE[state as usize];
    if table != -1 {
        q.add_gossip(index, class, table as usize);
    }
}

/// A busy Cain stays alive. Stop each conversation before sending that speaker's quest alert.
pub fn remove_cain_from_tristram(q: &mut Quests, cain: Target, busy: bool) -> bool {
    if cain.class != CAIN_TRISTRAM {
        return false;
    }
    if busy {
        q.stop_npc_sessions(cain.unit(), |q, client| {
            if let Some(player) = q.player_by_client(client) {
                q.players[player].interacting = None;
            }
            q.request(Request::Interact { client, unit: None });
            q.out.push((client, quest_state(int::CAIN, 1, 0, 0)));
        });
    } else {
        q.request(Request::KillMonster { unit: cain.unit() });
        if let Some(index) = q.find(int::CAIN) {
            q.list[index].sp.a1q4.portal_armed = true;
        }
    }
    true
}

impl Data {
    pub(crate) fn record_town_cain(&mut self, guid: u32) {
        self.cain_saved = true;
        self.pending_cain = false;
        self.cain_guid = guid;
    }
}

/// A pending marker can also be encountered again on town entry before its request runs.
pub(crate) fn spawn_town_cain(q: &mut Quests, marker: u32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::CAIN) else { return };
    let data = &q.list[index].sp.a1q4;
    if !data.pending_cain || data.cain_saved || data.cain_spawn_object.map(|o| o.guid) != Some(marker) {
        return;
    }
    // The world exhausts the whole placement search. Failure must not queue another attempt.
    if let Some(cain) = q.spawn_now(&Spawn::TownCain { marker }, seeds) {
        q.list[index].sp.a1q4.record_town_cain(cain.guid);
    }
}

/// Mark players who missed the rescue.
fn mark_cannot_complete(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::CAIN) {
        return;
    }
    q.qset(player, real::CAIN, qs::CANNOT_COMPLETE);
    let guid = q.players[player].guid;
    guid_add(&mut q.list[index].sp.a1q4.guids1, guid);
}

/// Reset stone progress and restore the tree's neutral mode if its location is known.
fn deactivate_stones(q: &mut Quests, index: usize) {
    if q.list[index].sp.a1q4.tree_saved {
        let guid = q.list[index].sp.a1q4.tree_guid;
        if let Some(tree) = q.unit(unit::OBJECT, guid).filter(|t| t.class == TREE) {
            q.request(Request::SetMode { unit: tree.unit(), mode: 0 });
        }
        q.notify(index, 0, 1, true);
        q.list[index].state = 3;
        q.list[index].sp.a1q4.stones_state = 0;
        sync_all(q, index);
        return;
    }
    q.notify(index, 0, 1, true);
    q.list[index].state = 3;
    q.list[index].sp.a1q4.stones_state = 0;
}

/// Handle a player leaving with the scroll.
fn dropped_with_item(q: &mut Quests, index: usize, args: &Args) {
    if !(q.list[index].not_intro && q.list[index].state != 6) {
        return;
    }
    let Some(player) = args.player else { return };
    let item_code = args.target.and_then(|t| q.players[player].items.iter().find(|i| i.guid == t.guid)).map_or(0, |i| i.code);
    let data = &mut q.list[index].sp.a1q4;
    if item_code == DECIPHERED || item_code == SCROLL {
        data.reward_retry_count -= 1;
    }
    let ready = data.reward_retry_count == 0 && !data.stone_sequence_complete && data.tree_saved;
    if !(ready && q.list[index].state <= 5) {
        return;
    }
    q.list[index].state = 3;
    deactivate_stones(q, index);
}

/// Open the Tristram portal when the timer fires.
fn spawn_tristram_portal(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) -> bool {
    let guid = q.list[index].sp.a1q4.portal_guid;
    let Some(stone) = q.unit(unit::OBJECT, guid) else {
        q.list[index].sp.a1q4.portal_timer = false;
        return true;
    };
    let portal = Spawn::Portal { class: 0x3C, room: stone.room, x: stone.x + 4, y: stone.y + 4, level: TRISTRAM, mode: 0 };
    // The timer owns retries. A deferred spawn would run again before the next quest tick.
    if q.spawn_now(&portal, seeds).is_some() {
        q.list[index].sp.a1q4.portal_made = true;
        q.list[index].sp.a1q4.portal_timer = false;
        return true;
    }
    false
}

/// Place classes 0x11..=0x15 using five quest seed draws modulo five.
pub fn roll_stones_order(q: &mut Quests, index: usize) {
    let mut stones = [0i16; 5];
    let mut placed = 0;
    while placed < 5 {
        let slot = (q.seed.draw() % 5) as usize;
        if stones[slot] == 0 {
            stones[slot] = 0x11 + placed as i16;
            placed += 1;
        }
    }
    q.list[index].sp.a1q4.stones = stones;
    q.list[index].sp.a1q4.stone_index = 0;
}

/// Attach the gibbet (0x3D) to the rescue quest.
pub fn set_rescue_trigger(q: &mut Quests, gibbet: Target) {
    if let Some(index) = q.find(int::CAIN) {
        q.list[index].sp.a1q4.rescue_armed = true;
        q.list[index].sp.a1q4.gibbet_guid = gibbet.guid;
    }
}

/// Whether Akara or the town Cain has quest dialogue.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let just = q.qget(player, real::CAIN, qs::JUST_COMPLETED);
    let completed = q.qget(player, real::CAIN, qs::COMPLETED);
    let awaits = q.qget(player, real::CAIN, qs::REWARD_AWAITS);
    let state = q.list[index].state;
    let guid = q.players[player].guid;
    match class {
        AKARA => {
            if state == 4 && !completed && !awaits && q.has_item(player, SCROLL) {
                return true;
            }
            (state == 1 && !completed && !awaits) || (state == 6 && just && !completed) || awaits
        }
        CAIN_TOWN => {
            let data = &q.list[index].sp.a1q4;
            data.guids1.contains(&guid) || (!data.guids2.contains(&guid) && just)
        }
        _ => false,
    }
}

/// Grant rescue credit to eligible players in Act I.
fn auto_complete(q: &mut Quests, member: usize) {
    if q.done(member, real::CAIN) || q.players[member].room.is_none() || q.player_act(member) != Some(0) {
        return;
    }
    q.qset(member, real::CAIN, qs::JUST_COMPLETED);
    q.qset(member, real::CAIN, qs::REWARD_AWAITS);
    q.send_quest_info(member);
}

fn auto_complete_party(q: &mut Quests, player: usize) {
    let party = q.players[player].party;
    if party != u16::MAX {
        for member in q.party_members(party) {
            auto_complete(q, member);
        }
    }
}

/// Retry removal while Tristram's Cain appears in the list of busy NPCs.
fn timer_remove_cain(q: &mut Quests, index: usize) -> bool {
    let cains: Vec<Target> = q.units.values().filter(|t| t.unit_type == unit::MONSTER && t.class == CAIN_TRISTRAM).copied().collect();
    for cain in cains {
        let busy = q.npc_busy(cain.guid, None);
        remove_cain_from_tristram(q, cain, busy);
    }
    q.list[index].sp.a1q4.guard_timer_armed = false;
    true
}

/// A player's last known level can outlive their room during travel.
fn in_tristram(q: &Quests, player: usize) -> bool {
    q.players[player].room.is_some() && q.players[player].level == Some(TRISTRAM)
}

/// Event 7 on the gibbet (0x1A) frees Cain and credits players in Tristram.
pub fn gibbet_event(q: &mut Quests, gibbet: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::CAIN) else { return };
    if !q.list[index].not_intro || q.list[index].sp.a1q4.objects_activated {
        return;
    }
    q.list[index].sp.a1q4.cairn_anim = 3;
    q.request(Request::SetMode { unit: gibbet.unit(), mode: 3 });
    let (x, y) = (gibbet.x + 3, gibbet.y + 3);
    // Both attempts must finish here. A deferred spawn could create a second Cain or
    // leave him in Tristram after the rescue has already sent him to town.
    let exact = Spawn::MonsterAt { class: CAIN_TRISTRAM, room: gibbet.room, x, y, mode: 1, radius: -1, flags: 0 };
    let cain = q.spawn_now(&exact, seeds).or_else(|| {
        let nearby = Spawn::Found { size: 2, mask: 0x100, distance: 3, inner: Box::new(exact) };
        q.spawn_now(&nearby, seeds)
    });
    if let Some(cain) = cain {
        q.request(Request::InitFlags { unit: cain.unit() });
        let guid = q.list[index].sp.a1q4.player_guid;
        if let Some(player) = q.player_by_guid(guid) {
            q.nearby_sound(player, 0x30);
        }
    } else {
        // If Cain is missing, provide a town portal for the visitor.
        let visitor = q.player_order().into_iter().find(|&p| in_tristram(q, p));
        q.list[index].sp.a1q4.visitor = visitor;
        if visitor.is_some() && !q.list[index].sp.a1q4.portal_spawned {
            let portal = Spawn::Portal { class: 0x3B, room: gibbet.room, x: x + 3, y: y + 3, level: ROGUE_ENCAMPMENT, mode: 0 };
            if q.spawn_now(&portal, seeds).is_some() {
                q.list[index].sp.a1q4.portal_spawned = true;
            }
        }
        if !q.list[index].sp.a1q4.cain_saved {
            q.list[index].sp.a1q4.pending_cain = true;
        }
        q.list[index].sp.a1q4.stones_rolled = true;
    }
    // Credit the players in Tristram.
    for player in q.player_order() {
        if q.done(player, real::CAIN) || !in_tristram(q, player) {
            continue;
        }
        q.qset(player, real::CAIN, qs::JUST_COMPLETED);
        q.qset(player, real::CAIN, qs::REWARD_AWAITS);
        q.send_quest_info(player);
        auto_complete_party(q, player);
    }
    // Mark players who missed the rescue.
    for player in q.player_order() {
        if !q.done(player, real::CAIN) {
            q.qset(player, real::CAIN, qs::CANNOT_COMPLETE);
            q.send_quest_state_packet(player, int::CAIN, 0);
        }
    }
    q.notify(index, 0, 6, true);
}

/// Begin the rescue by opening Cain's gibbet.
pub fn open_cain_gibbet(q: &mut Quests, op: &ObjectOperate) -> bool {
    let Some(index) = q.find(int::CAIN) else { return false };
    let quest = &q.list[index];
    if !(quest.not_intro && !quest.sp.a1q4.objects_activated) || quest.state >= 6 {
        return false;
    }
    let player = op.player;
    if q.done(player, real::CAIN) {
        q.sound(player, 0x13);
        return false;
    }
    if op.object.mode != 0 {
        return false;
    }
    let unit = op.object.unit();
    q.request(Request::SetMode { unit, mode: 1 });
    q.request(Request::SetEvent { unit, event: 1, delay: op.frame_count1 >> 8 });
    q.list[index].sp.a1q4.cairn_anim = 3;
    q.list[index].sp.a1q4.player_guid = q.players[player].guid;
    q.request(Request::SetEvent { unit, event: 7, delay: 0x11 });
    if let Some(room) = op.object.room {
        q.request(Request::RoomPortalFlag { room, on: true });
    }
    q.qset(player, real::CAIN, qs::JUST_COMPLETED);
    q.qset(player, real::CAIN, qs::REWARD_AWAITS);
    q.send_quest_info(player);
    auto_complete_party(q, player);
    false
}

/// Restore the stone's mode and arm the portal timer on stone 0x11 if needed.
pub fn init_cairn_stone(q: &mut Quests, stone: Target) {
    let Some(index) = q.find(int::CAIN) else {
        if stone.mode != 2 {
            q.request(Request::SetMode { unit: stone.unit(), mode: 2 });
        }
        return;
    };
    let class = stone.class;
    if !q.list[index].not_intro || q.list[index].sp.a1q4.stones_restore_pending {
        let made = q.list[index].sp.a1q4.portal_made;
        q.list[index].sp.a1q4.stones_restore_pending = false;
        if !made && class == 0x11 {
            q.list[index].sp.a1q4.portal_guid = stone.guid;
            if !q.list[index].sp.a1q4.portal_timer {
                q.list[index].sp.a1q4.portal_timer = true;
                q.add_timer(int::CAIN, TimerFn::Quest(TIMER_PORTAL), 1);
            }
        }
        q.request(Request::SetMode { unit: stone.unit(), mode: 2 });
        return;
    }
    let data = &mut q.list[index].sp.a1q4;
    if !data.stones_solved && !data.objects_activated {
        let slot = (class - 0x11) as usize;
        if data.portal_spawn_pending.get(slot) == Some(&true) {
            data.portal_spawn_pending[slot] = false;
            q.request(Request::SetMode { unit: stone.unit(), mode: 0 });
        }
    } else {
        q.request(Request::SetMode { unit: stone.unit(), mode: 2 });
    }
}

/// Advance Act I party members to step 4.
fn party_step4(q: &mut Quests, member: usize) {
    if q.done(member, real::CAIN) || q.player_act(member) != Some(0) {
        return;
    }
    q.qset(member, real::CAIN, qs::STEP4);
}

/// Check the next stone against the rolled order.
pub fn activate_cairn_stone(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    let Some(index) = q.find(int::CAIN) else {
        q.note("OBJOP_A1Q4_ActivateCairnStone without the quest (halts)");
        return false;
    };
    if !q.list[index].sp.a1q4.stone_order_rolled {
        q.list[index].sp.a1q4.stone_order_rolled = true;
        roll_stones_order(q, index);
    }
    let player = op.player;
    if q.done(player, real::CAIN) {
        q.sound(player, 0x13);
        return false;
    }
    if !q.has_item(player, DECIPHERED) {
        let clicks = q.list[index].sp.a1q4.no_scroll_clicks;
        if clicks % 64 == 0 && !q.qget(player, real::CAIN, qs::STEP3) && !q.qget(player, real::CAIN, qs::STEP4) {
            q.sound(player, 0x27);
        }
        q.list[index].sp.a1q4.no_scroll_clicks = clicks.wrapping_add(1);
        return false;
    }
    if !q.list[index].not_intro || q.list[index].state >= 6 {
        return false;
    }
    let mut gibbet = None;
    if q.list[index].sp.a1q4.rescue_armed {
        gibbet = q.unit(unit::OBJECT, q.list[index].sp.a1q4.gibbet_guid);
        if !q.list[index].sp.a1q4.scroll_deciphered && gibbet.is_some_and(|g| g.class == 0x3D) {
            if q.list[index].state == 0 && q.list[index].not_intro {
                q.list[index].state = 1;
            }
            if !q.has_item(player, DECIPHERED) {
                return false;
            }
        }
    }
    if q.list[index].sp.a1q4.stone_sequence_complete {
        return false;
    }
    if q.list[index].state != 5 {
        if q.list[index].state == 0 && q.list[index].not_intro {
            q.list[index].state = 1;
        }
        if !q.has_item(player, DECIPHERED) {
            return false;
        }
        q.list[index].state = 5;
    }
    let data = &mut q.list[index].sp.a1q4;
    let slot = data.stone_index as usize;
    if slot >= 5 || op.object.class as i16 != data.stones[slot] {
        return false;
    }
    data.stone_guids[slot] = op.object.guid;
    data.stone_index += 1;
    let stone_index = data.stone_index;
    if op.object.mode != 0 {
        return false;
    }
    if stone_index < 5 {
        q.request(Request::SetMode { unit: op.object.unit(), mode: 1 });
        if let Some(gibbet) = gibbet {
            q.request(Request::SetMode { unit: gibbet.unit(), mode: stone_index + 1 });
        }
        return false;
    }
    if stone_index != 5 {
        return false;
    }
    q.request(Request::SetMode { unit: op.object.unit(), mode: 1 });
    if let Some(gibbet) = gibbet {
        q.request(Request::SetMode { unit: gibbet.unit(), mode: 6 });
    }
    q.list[index].sp.a1q4.stone_sequence_complete = true;
    q.remove_item_now(player, DECIPHERED, seeds);
    q.list[index].sp.a1q4.reward_retry_count -= 1;
    // The anchor is stone 0x15 regardless of the order. A zero X means its
    // position is missing, so search the clicked stone's rooms in order.
    let data = &q.list[index].sp.a1q4;
    let anchor = data.stones.iter().position(|&class| class == 0x15)
        .and_then(|slot| q.unit(unit::OBJECT, data.stone_guids[slot]))
        .filter(|stone| stone.class == 0x15 && stone.x != 0)
        .or_else(|| {
            let room = op.object.room?;
            let near = q.adjacent_rooms.get(&room).map(Vec::as_slice).unwrap_or_default();
            near.iter().copied().chain(std::iter::once(room)).find_map(|r| {
                q.units.values().find(|t| t.unit_type == unit::OBJECT && t.class == 0x15 && t.room == Some(r)).copied()
            })
        });
    if let Some(stone) = anchor.filter(|stone| stone.x != 0) {
        let spawn = Spawn::Missile {
            class: MISSILE_CAIRNSTONES,
            source: super::UnitRef { unit_type: unit::PLAYER, guid: q.players[player].guid },
            x: stone.x + 6,
            y: stone.y - 3,
        };
        // A rejected launch consumes the sequence too. There is no deferred retry.
        if let Some(room) = q.spawn_now(&spawn, seeds).and_then(|m| m.room) {
            q.request(Request::RoomPortalFlag { room, on: true });
        }
    }
    if q.list[index].prev < 4 {
        q.notify(index, 0, 4, true);
        let party = q.players[player].party;
        if party != u16::MAX {
            for member in q.party_members(party) {
                party_step4(q, member);
            }
        }
        q.qset(player, real::CAIN, qs::STEP4);
    }
    q.notify_players_about_event(1);
    false
}

/// Cairn Stones effect.
pub(crate) const MISSILE_CAIRNSTONES: i32 = 288;

/// Drop the Scroll of Inifuss from the tree.
pub fn activate_inifuss_tree(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    let Some(index) = q.find(int::CAIN) else {
        q.note("OBJOP_A1Q4_ActivateInifussTree without the quest (halts)");
        return false;
    };
    let tree = op.object.unit();
    if !q.list[index].not_intro {
        q.request(Request::SetMode { unit: tree, mode: 1 });
        return false;
    }
    if q.list[index].state >= 6 || op.object.mode != 0 {
        return false;
    }
    let player = op.player;
    if q.done(player, real::CAIN) {
        return false;
    }
    if q.has_item(player, DECIPHERED) || q.has_item(player, SCROLL) {
        q.sound(player, 0x13);
        return false;
    }
    q.nearby_sound(player, 0x2D);
    q.list[index].state = 4;
    if q.spawn(Spawn::ItemDrop { at: tree, code: SCROLL, level: -1, quality: 2 }, seeds).is_some() {
        q.list[index].handlers |= 1 << ev::ITEM_DISCONNECT;
        q.notify(index, 0, 2, true);
        let data = &mut q.list[index].sp.a1q4;
        data.scroll_guid_set = true;
        data.reward_retry_count += 1;
        data.stones_state = 1;
        data.found_scroll = true;
        q.request(Request::SetMode { unit: tree, mode: 1 });
    }
    q.list[index].sp.a1q4.tree_saved = true;
    q.list[index].sp.a1q4.tree_guid = op.object.guid;
    false
}

/// Reply to a deciphered scroll request with 0x50 type 4 and five slots numbered from class 0x11.
pub fn send_stones_order(q: &mut Quests, player: usize) {
    let Some(index) = q.find(int::CAIN) else { return };
    if !q.list[index].sp.a1q4.stone_order_rolled {
        q.list[index].sp.a1q4.stone_order_rolled = true;
        roll_stones_order(q, index);
    }
    let mut payload = Vec::new();
    for stone in q.list[index].sp.a1q4.stones {
        let slot = (stone - 0x11) as u16;
        if slot >= 5 {
            q.note("Quest04SendStonesOrderToClient stone outside 0x11..=0x15 (halts)");
            return;
        }
        payload.extend_from_slice(&slot.to_le_bytes());
    }
    q.send_quest_special(player, 4, payload);
}

/// Continue the sequence with Tools of the Trade.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state == 0 && quest.not_intro {
        quest.state = 1;
        return true;
    }
    if quest.state == 6 || !quest.not_intro {
        return q.chain(int::CAIN, Some(int::TOOLS));
    }
    true
}

/// Record Cain's rescue.
pub fn set_cain_rescued(q: &mut Quests) {
    if let Some(index) = q.find(int::CAIN) {
        q.list[index].sp.a1q4.reward_ready = true;
    }
}

/// After the final quest, mark the Cow King's killer with step 0x10. Update players in the cow
/// level and drop eight `vps` items.
fn monster_killed(q: &mut Quests, args: &Args, seeds: &mut dyn Seeds) {
    if let Some(player) = args.player {
        if q.qget(player, real::CAIN, qs::STEP10) {
            return;
        }
        let finished = if q.expansion { q.qget(player, real::EVE, qs::COMPLETED) } else { q.qget(player, real::TERRORS_END, qs::COMPLETED) };
        if !finished {
            return;
        }
        q.qset(player, real::CAIN, qs::STEP10);
    }
    for player in q.player_order() {
        if q.players[player].level == Some(COW_LEVEL) {
            q.qset(player, real::CAIN, qs::STEP10);
        }
    }
    let Some(target) = args.target else { return };
    for _ in 0..8 {
        q.spawn(Spawn::ItemDrop { at: target.unit(), code: code(b"vps "), level: -1, quality: 0 }, seeds);
    }
}

/// Record activation of the scroll.
pub fn set_scroll_activated(q: &mut Quests) {
    if let Some(index) = q.find(int::CAIN) {
        q.list[index].sp.a1q4.pending_cain = true;
    }
}

/// Open the cow portal in the Rogue Encampment after the final quest if game step 11 is clear and
/// the player has never killed the King.
pub fn cube_cow_portal(q: &mut Quests, player: usize, seeds: &mut dyn Seeds) -> bool {
    let done = if q.expansion { q.qget(player, real::EVE, qs::COMPLETED) } else { q.qget(player, real::TERRORS_END, qs::COMPLETED) };
    if !q.game_flag(real::CAIN, qs::STEP11) && !q.qget(player, real::CAIN, qs::STEP10) && done && q.players[player].level == Some(ROGUE_ENCAMPMENT) {
        let (x, y, room) = (q.players[player].x, q.players[player].y, q.players[player].room);
        let portal = Spawn::Portal { class: 0x3C, room, x, y, level: COW_LEVEL, mode: 0 };
        let spawn = Spawn::Found { size: 3, mask: 0x400, distance: 4, inner: Box::new(portal) };
        // A refused transmute keeps its ingredients, so the portal cannot be retried as a deferred spawn.
        if let Some(target) = seeds.spawn(&spawn) {
            q.units.insert(target.unit(), target);
            q.set_game_flag(real::CAIN, qs::STEP11);
            return true;
        }
    }
    q.sound(player, 0x14);
    false
}

/// Object event 0x10C drops gold every ten frames for 10..20 drops.
pub fn drop_shield_rewards(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::CAIN) else { return };
    if !q.list[index].sp.a1q4.shield_drop_active {
        q.list[index].sp.a1q4.shield_drop_active = true;
        let count = q.seed.roll_range(10, 0x14);
        q.list[index].sp.a1q4.shields_remaining = count;
    }
    if q.list[index].sp.a1q4.shields_remaining == 0 {
        return;
    }
    if q.spawn(Spawn::ItemDrop { at: object.unit(), code: code(b"gld "), level: -1, quality: 2 }, seeds).is_none() {
        return;
    }
    q.list[index].sp.a1q4.shields_remaining -= 1;
    if q.list[index].sp.a1q4.shields_remaining > 0 {
        q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 10 });
    }
}

/// Activate the stones and tree, optionally deferring guard removal or starting the quest.
fn activate_stones_and_tree(q: &mut Quests, index: usize, defer: bool, start: bool) {
    let data = q.list[index].sp.a1q4.clone();
    match q.unit(unit::OBJECT, data.gibbet_object).filter(|t| data.gibbet_saved && t.class == SCROLL_TREE) {
        Some(tree) => {
            if tree.mode != 3 {
                q.request(Request::SetMode { unit: tree.unit(), mode: 3 });
                q.list[index].sp.a1q4.cairn_anim = 3;
            }
        }
        None => q.list[index].sp.a1q4.cairn_anim = 3,
    }
    if data.tree_saved {
        if let Some(tree) = q.unit(unit::OBJECT, data.tree_guid) {
            q.request(Request::SetMode { unit: tree.unit(), mode: 1 });
        }
    }
    if defer {
        if !q.list[index].sp.a1q4.guard_timer_armed {
            q.list[index].sp.a1q4.guard_timer_armed = true;
            q.add_timer(int::CAIN, TimerFn::Quest(TIMER_REMOVE_CAIN), 1);
        }
    } else {
        if !start {
            q.list[index].sp.a1q4.objects_activated = true;
            return;
        }
        let cains: Vec<Target> = q.units.values().filter(|t| t.unit_type == unit::MONSTER && t.class == CAIN_TRISTRAM).copied().collect();
        for cain in cains {
            let busy = q.npc_busy(cain.guid, None);
            remove_cain_from_tristram(q, cain, busy);
        }
    }
    if start {
        if !q.list[index].sp.a1q4.portal_armed {
            q.request(Request::RemoveInactive { act: super::hooks::ACT_I, unit_type: unit::MONSTER, class: CAIN_TRISTRAM });
        }
        q.list[index].sp.a1q4.objects_activated = true;
        if !q.list[index].sp.a1q4.cain_saved {
            q.list[index].sp.a1q4.pending_cain = true;
        }
        return;
    }
    q.list[index].sp.a1q4.objects_activated = true;
}

/// Force rescue progress on the move to Act II.
pub fn force_start_progression(q: &mut Quests) {
    let Some(index) = q.find(int::CAIN) else { return };
    if q.list[index].sp.a1q4.forced {
        return;
    }
    activate_stones_and_tree(q, index, true, false);
    q.list[index].state = 6;
    q.list[index].sp.a1q4.forced = true;
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let (old, new) = (args.old, args.new);
    {
        let quest = &q.list[index];
        let data = &quest.sp.a1q4;
        if new == TRISTRAM && !data.cain_saved && !data.objects_activated && quest.state >= 6 {
            q.list[index].state = 5;
            q.notify(index, 0, 4, false);
            sync_all(q, index);
        }
    }
    if old == ROGUE_ENCAMPMENT {
        q.remove_player_from_quest(index, args);
        let guid = q.arg_guid(args);
        guid_remove(&mut q.list[index].sp.a1q4.guids1, guid);
        let Some(player) = args.player else { return };
        if q.done(player, q.list[index].real) {
            return;
        }
        if q.list[index].state == 2 {
            q.list[index].state = 3;
        }
    }
    if new == ROGUE_ENCAMPMENT {
        if let Some(object) = q.list[index].sp.a1q4.cain_spawn_object {
            spawn_town_cain(q, object.guid, seeds);
        }
    } else if new == 0x28 {
        let Some(player) = args.player else { return };
        if !q.done(player, q.list[index].real) && !q.list[index].sp.a1q4.objects_activated && q.list[index].state < 6 {
            start_from_act2(q, index);
        }
    }
}

/// Apply the rescue state shared by arrival in Lut Gholein and forced progression.
fn start_from_act2(q: &mut Quests, index: usize) {
    activate_stones_and_tree(q, index, false, true);
    q.list[index].state = 7;
    q.notify(index, 0, 5, true);
    q.set_game_flag(real::CAIN, qs::JUST_COMPLETED);
    for player in q.player_order() {
        mark_cannot_complete(q, index, player);
    }
    q.list[index].sp.a1q4.stones_state = 1;
}

/// Apply Warriv's move to Act II.
pub fn force_start_quest(q: &mut Quests, player: usize) {
    let Some(index) = q.find(int::CAIN) else { return };
    if q.done(player, q.list[index].real) || q.list[index].sp.a1q4.objects_activated || q.list[index].state >= 6 {
        return;
    }
    activate_stones_and_tree(q, index, false, true);
    q.list[index].state = 7;
    q.notify(index, 0, 5, true);
    q.set_game_flag(real::CAIN, qs::JUST_COMPLETED);
    for player in q.player_order() {
        mark_cannot_complete(q, index, player);
    }
}

/// A marker discovered without a placement context needs a deferred search.
/// During rescue the cage needs Cain's GUID immediately.
pub fn init_cain_start(q: &mut Quests, object: Target, seeds: Option<&mut dyn Seeds>) {
    let Some(index) = q.find(int::CAIN) else { return };
    let data = &mut q.list[index].sp.a1q4;
    data.cain_spawn_object = Some(object);
    if let Some(seeds) = seeds {
        spawn_town_cain(q, object.guid, seeds);
    } else if data.pending_cain && !data.cain_saved {
        q.request(Request::Spawn(Spawn::TownCain { marker: object.guid }));
    }
}

/// Set the tree's initial mode.
pub fn init_inifuss_tree(q: &mut Quests, tree: Target) {
    let Some(index) = q.find(int::CAIN) else {
        if tree.mode == 1 {
            q.request(Request::SetMode { unit: tree.unit(), mode: 2 });
        }
        return;
    };
    q.list[index].sp.a1q4.tree_saved = true;
    if !q.list[index].not_intro || q.list[index].sp.a1q4.objects_activated {
        q.list[index].sp.a1q4.stones_state = 1;
    }
    let mode = q.list[index].sp.a1q4.stones_state;
    q.request(Request::SetMode { unit: tree.unit(), mode });
}

/// Register Cain's gibbet.
pub fn init_cain_gibbet(q: &mut Quests, gibbet: Target) {
    let Some(index) = q.find(int::CAIN) else { return };
    let mode = q.list[index].sp.a1q4.cairn_anim;
    q.request(Request::SetMode { unit: gibbet.unit(), mode });
    q.list[index].sp.a1q4.gibbet_saved = true;
    q.list[index].sp.a1q4.gibbet_object = gibbet.guid;
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.qget(player, real::CAIN, qs::COMPLETED) {
        q.list[index].sp.a1q4.pending_cain = true;
        q.set_game_flag(real::CAIN, qs::JUST_COMPLETED);
        let data = &mut q.list[index].sp.a1q4;
        data.cairn_anim = 3;
        data.stones_restore_pending = true;
        data.stones_solved = true;
    } else if q.qget(player, real::CAIN, qs::FINISHED_PREVIOUS) {
        let data = &mut q.list[index].sp.a1q4;
        data.pending_cain = true;
        data.reward_ready = true;
        data.cairn_anim = 3;
        data.stones_restore_pending = true;
        data.stones_solved = true;
    } else if q.qget(player, real::CAIN, qs::STEP4) {
        q.list[index].prev = 4;
        q.list[index].state = 5;
        let data = &mut q.list[index].sp.a1q4;
        data.stones_restore_pending = true;
        data.scroll_deciphered = true;
        data.stones_solved = true;
        data.found_scroll = true;
        data.stones_state = 1;
    } else if q.qget(player, real::CAIN, qs::STEP3) {
        q.list[index].state = 3;
        q.list[index].prev = 1;
    } else if q.qget(player, real::CAIN, qs::STEP2) {
        q.list[index].state = 2;
        q.list[index].prev = 1;
    }
    let deciphered = q.has_item(player, DECIPHERED);
    let scroll = q.has_item(player, SCROLL);
    let data = &mut q.list[index].sp.a1q4;
    data.reward_retry_count += i32::from(deciphered) + i32::from(scroll);
    if deciphered {
        q.list[index].state = 5;
        q.list[index].prev = 3;
        let data = &mut q.list[index].sp.a1q4;
        data.scroll_deciphered = true;
        data.found_scroll = true;
        data.stones_state = 1;
        return;
    }
    if !scroll {
        return;
    }
    q.list[index].sp.a1q4.found_scroll = true;
    q.list[index].state = 4;
    q.list[index].prev = 2;
    q.list[index].sp.a1q4.stones_state = 1;
}

/// Open the portal or retry Cain's removal according to the timer tag.
pub fn timer(q: &mut Quests, index: usize, tag: u8, seeds: &mut dyn Seeds) -> bool {
    match tag {
        TIMER_PORTAL => spawn_tristram_portal(q, index, seeds),
        _ => timer_remove_cain(q, index),
    }
}
