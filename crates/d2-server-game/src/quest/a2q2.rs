//! A2Q2 The Horadric Staff. Cain (0xF4) reads the scroll and comments on the Cube, the Amulet of
//! the Viper, the Staff of Kings and the assembled staff. Each quest chest drops one copy per
//! player who needs it. Carried pieces affect access to The Seven Tombs.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Seeds, SeqFilter, Spawn, StatusFilter, code, ev, gossip, guid_add, int, open_quest_chest, qs, real, a2q4};
use crate::quest::request::Request;

const CAIN: i32 = 0xF4;
const LUT_GHOLEIN: i32 = 0x28;
/// `'tr1 '` (the Horadric scroll).
pub const SCROLL: u32 = code(b"tr1 ");
/// `'box '` (the Horadric Cube).
pub const CUBE: u32 = code(b"box ");
/// `'vip '` (the Amulet of the Viper).
pub const VIPER: u32 = code(b"vip ");
/// `'msf '` (the Staff of Kings).
pub const SHAFT: u32 = code(b"msf ");
/// `'hst '` (the Horadric Staff).
pub const STAFF: u32 = code(b"hst ");
/// `'gld '`.
pub const GOLD: u32 = code(b"gld ");
/// Item quality IDs for chest drops.
pub const QUALITY_NORMAL: u8 = 2;
pub const QUALITY_MAGIC: u8 = 4;
pub const QUALITY_UNIQUE: u8 = 7;

/// Counts of carried staff components and quest dialogue state.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub item_drop_count: i32,
    pub msf_count: i32,
    pub hst_count: i32,
    pub box_count: i32,
    pub vip_count: i32,
    pub has_viper_amulet: bool,
    pub has_cube: bool,
    pub staff_assembled: bool,
    pub all_items_accounted_for: bool,
    pub assembled_by: u32,
}

/// Set up the quest handlers and initial state.
pub fn init(quest: &mut QuestData) {
    quest.gossip = gossip::A2Q2;
    quest.active = true;
    quest.real = real::STAFF;
    quest.status = StatusFilter::Quest;
    quest.init_no = 0;
    quest.seq = SeqFilter::None;
    quest.handlers = handlers(&[
        ev::LEVEL_CHANGE,
        ev::NPC_ACTIVATE,
        ev::NPC_MESSAGE,
        ev::PLAYER_LEFT,
        ev::ITEM_PICKED_UP,
        ev::ITEM_DROPPED,
        ev::MONSTER_KILLED,
        ev::STARTED_GAME,
        ev::JOINED_GAME,
        ev::ITEM_DISCONNECT,
    ]);
    quest.sp.a2q2 = Data::default();
    quest.prev = 0xD;
    quest.kind = Kind::Staff;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::LEVEL_CHANGE => {
            if args.old == LUT_GHOLEIN {
                q.remove_player_from_quest(index, args);
            }
        }
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::PLAYER_LEFT => {
            if let Some(player) = args.player {
                q.set_reward_and_finish_flags(index, player);
            }
        }
        ev::ITEM_PICKED_UP => picked_up(q, index, args),
        ev::ITEM_DROPPED => dropped(q, args),
        // Monster kills have no effect on this quest.
        ev::MONSTER_KILLED => {}
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => joined_game(q, index, args),
        ev::ITEM_DISCONNECT => dropped_with_item(q, index, args),
        _ => {}
    }
}

/// Completed or previously finished records stay active only with JustCompleted or CannotComplete.
fn live(q: &Quests, player: usize) -> bool {
    if !q.qget(player, real::STAFF, qs::COMPLETED) && !q.qget(player, real::STAFF, qs::FINISHED_PREVIOUS) {
        return true;
    }
    q.qget(player, real::STAFF, qs::JUST_COMPLETED) || q.qget(player, real::STAFF, qs::CANNOT_COMPLETE)
}

/// Notify the player that the staff quest is active.
fn notify_active(q: &mut Quests, player: usize) {
    if live(q, player) {
        q.send_quest_update(player, int::STAFF);
    }
}

/// Return whether Cain has a new piece to discuss and the gossip line (0xFF for none).
pub fn check_items_for_dialog(q: &Quests, player: usize) -> (bool, u8) {
    let step = |state| q.qget(player, real::STAFF, state);
    if q.has_item(player, STAFF) {
        return if step(qs::STEP10) { (false, 5) } else { (true, 4) };
    }
    let mut line = 0xFF;
    if q.has_item(player, CUBE) {
        if !step(qs::STEP6) {
            return (true, 3);
        }
        line = 9;
    }
    if q.has_item(player, SCROLL) {
        if !step(qs::STEP3) {
            return (true, 0);
        }
        line = 6;
    }
    if q.has_item(player, VIPER) {
        if !step(qs::STEP4) {
            return (true, 1);
        }
        line = 7;
    }
    if !q.has_item(player, SHAFT) {
        return (false, line);
    }
    if !step(qs::STEP5) {
        return (true, 2);
    }
    (false, 8)
}

/// Prompt at Cain for a pending reward or an item he has yet to discuss.
pub fn active(q: &Quests, _index: usize, class: i32, player: usize) -> bool {
    class == CAIN && (q.qget(player, real::STAFF, qs::REWARD_AWAITS) || check_items_for_dialog(q, player).0)
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    if args.old != CAIN {
        return;
    }
    let steps: &[u8] = match args.new {
        0x14F => {
            q.remove_item(player, SCROLL);
            q.qset(player, real::STAFF, qs::STEP3);
            return;
        }
        0x150 => &[qs::STEP4, qs::STEP3],
        0x151 => &[qs::STEP5, qs::STEP3],
        0x152 => &[qs::STEP6, qs::STEP3],
        0x153 => {
            q.qunset(player, real::STAFF, qs::REWARD_AWAITS);
            q.qset(player, real::STAFF, qs::STEP3);
            let guid = q.players[player].guid;
            guid_add(&mut q.list[index].guids, guid);
            for state in [qs::STEP10, qs::STEP4, qs::STEP6, qs::STEP5] {
                q.qset(player, real::STAFF, state);
            }
            q.send_npc_gossip(player, args.target, seeds);
            return;
        }
        _ => return,
    };
    q.list[index].packet_flags = 0;
    for &state in steps {
        q.qset(player, real::STAFF, state);
    }
}

/// Choose dialogue for the current NPC and quest state.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let completed = q.qget(player, real::STAFF, qs::COMPLETED);
    if args.target.map_or(-1, |t| t.class) != CAIN {
        return;
    }
    if q.qget(player, real::STAFF, qs::REWARD_AWAITS) {
        q.add_gossip(index, CAIN, 4);
        return;
    }
    let (new_piece, mut line) = check_items_for_dialog(q, player);
    if new_piece && line != 0xFF {
        q.add_gossip(index, CAIN, line as usize);
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, CAIN, 5);
        return;
    }
    if completed {
        return;
    }
    if line > 9 {
        if !q.qget(player, real::STAFF, qs::STEP3) {
            return;
        }
        line = 6;
    }
    q.add_gossip(index, CAIN, line as usize);
}

/// Update the display for the piece just picked up.
fn picked_up(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let item = q.item_code(player, args.target);
    let step3 = q.qget(player, real::STAFF, qs::STEP3);
    q.list[index].packet_flags = 0;
    let step = |done: u8, open: u8| if step3 { done } else { open };
    match item {
        SCROLL if !step3 => q.list[index].prev = 1,
        VIPER | CUBE => q.list[index].prev = step(2, 6),
        SHAFT => {
            q.list[index].prev = step(2, 6);
            notify_active(q, player);
            return;
        }
        _ => return,
    }
    notify_active(q, player);
}

/// Clear the step associated with the dropped piece.
fn dropped(q: &mut Quests, args: &Args) {
    let Some(player) = args.player else { return };
    let state = match q.item_code(player, args.target) {
        VIPER => qs::STEP4,
        CUBE => qs::STEP6,
        SHAFT => qs::STEP5,
        _ => return,
    };
    q.qunset(player, real::STAFF, state);
}

/// Adjust the count of Viper Amulets.
pub fn adjust_staff_piece_count(q: &mut Quests, delta: i32) {
    if let Some(index) = q.find(int::STAFF) {
        q.list[index].sp.a2q2.vip_count += delta;
    }
}

/// Drop the chest's quest item once per counted player and return the number of drops.
fn drop_for_players(q: &mut Quests, op: &ObjectOperate, item: u32, quality: u8, count: i32, seeds: &mut dyn Seeds) -> i32 {
    let mut made = 0;
    for _ in 0..count.max(0) {
        if q.reward_drop(op.object.unit(), item, quality, seeds) {
            made += 1;
        }
    }
    made
}

/// Roll magic chest loot and add 5 to 9 gold drops using the quest seed modulo five.
pub fn chest_drops_and_gold(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) {
    let client = q.players[op.player].client;
    if !seeds.roll_chest_now(op.object.unit(), client) {
        q.request(Request::ChestDrop { object: op.object.unit(), client });
    }
    let gold = q.seed.draw() % 5 + 5;
    for _ in 0..gold {
        q.spawn(Spawn::ItemDrop { at: op.object.unit(), code: GOLD, level: -1, quality: QUALITY_NORMAL }, seeds);
    }
}

/// Open the Horadric scroll chest.
pub fn open_scroll_chest(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    if !open_quest_chest(q, op) {
        return false;
    }
    if let Some(index) = q.find(int::STAFF) {
        q.list[index].sp.a2q2.item_drop_count = 0;
        for player in q.player_order() {
            // Count players who still need the scroll.
            if !q.qget(player, real::STAFF, qs::COMPLETED) && !q.qget(player, real::STAFF, qs::STEP3) {
                q.list[index].sp.a2q2.item_drop_count += 1;
            }
        }
        let count = q.list[index].sp.a2q2.item_drop_count;
        drop_for_players(q, op, SCROLL, QUALITY_UNIQUE, count, seeds);
    }
    chest_drops_and_gold(q, op, seeds);
    false
}

/// Open the Staff of Kings chest.
pub fn open_staff_chest(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    if !open_quest_chest(q, op) {
        return false;
    }
    if let Some(index) = q.find(int::STAFF) {
        q.list[index].sp.a2q2.item_drop_count = 0;
        for player in q.player_order() {
            // Count players who still need the shaft.
            if !q.qget(player, real::STAFF, qs::COMPLETED) && !q.has_item(player, SHAFT) && !q.has_item(player, STAFF) {
                q.list[index].sp.a2q2.item_drop_count += 1;
            }
        }
        let count = q.list[index].sp.a2q2.item_drop_count;
        // The world marks the dropped shafts as identified.
        let made = drop_for_players(q, op, SHAFT, QUALITY_UNIQUE, count, seeds);
        let data = &mut q.list[index].sp.a2q2;
        data.msf_count += made;
        if made > 0 {
            data.has_viper_amulet = true;
        }
    }
    chest_drops_and_gold(q, op, seeds);
    false
}

/// Open the Horadric Cube chest.
pub fn open_cube_chest(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    if !open_quest_chest(q, op) {
        return false;
    }
    if let Some(index) = q.find(int::STAFF) {
        q.list[index].sp.a2q2.item_drop_count = 0;
        for player in q.player_order() {
            // Count players who still need the Cube.
            if !q.has_item(player, CUBE) {
                q.list[index].sp.a2q2.item_drop_count += 1;
            }
        }
        let count = q.list[index].sp.a2q2.item_drop_count;
        let made = drop_for_players(q, op, CUBE, QUALITY_NORMAL, count, seeds);
        let data = &mut q.list[index].sp.a2q2;
        data.box_count += made;
        if made > 0 {
            data.has_cube = true;
        }
    }
    chest_drops_and_gold(q, op, seeds);
    false
}

/// Always report an available quest with zero Cubes, regardless of inventory.
pub fn quest_info(_q: &Quests) -> (u32, bool) {
    (0, true)
}

/// Update the component counts after assembling the staff in the Cube.
pub fn staff_assembled(q: &mut Quests, player: usize) {
    if let Some(index) = q.find(int::STAFF) {
        let guid = q.players[player].guid;
        let data = &mut q.list[index].sp.a2q2;
        data.staff_assembled = true;
        data.msf_count -= 1;
        data.vip_count -= 1;
        data.hst_count += 1;
        data.assembled_by = guid;
    }
    q.send_quest_info(player);
    q.qset(player, real::STAFF, qs::STEP11);
    a2q4::staff_assembled(q);
}

/// Compute the quest log state for this player.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    let step = |state| q.qget(player, real::STAFF, state);
    if !q.qget(player, real::ABLE_ACT2, qs::COMPLETED) {
        return Some(0);
    }
    if step(qs::COMPLETED) || step(qs::REWARD_AWAITS) {
        if !q.qget(player, real::TOMBS, qs::COMPLETED) {
            return Some(if step(qs::STEP10) { 5 } else { 6 });
        }
        return Some(if step(qs::JUST_COMPLETED) { 0xD } else { 0xB });
    }
    let (scroll, shaft, cube, viper, staff) = (
        q.has_item(player, SCROLL),
        q.has_item(player, SHAFT),
        q.has_item(player, CUBE),
        q.has_item(player, VIPER),
        q.has_item(player, STAFF),
    );
    let step3 = step(qs::STEP3);
    if shaft && cube && viper {
        if step(qs::STEP6) {
            return Some(3);
        }
        return Some(if step3 { 2 } else { 4 });
    }
    if staff {
        return Some(if step(qs::STEP10) { 5 } else { 6 });
    }
    if scroll && !step3 {
        return Some(1);
    }
    let mut status = 0;
    let data = &q.list[index].sp.a2q2;
    let sun_failed = q.find(int::TAINTED_SUN).is_some_and(|sun| q.list[sun].sp.sun.started_failed);
    if (data.has_cube && data.box_count == 0) || (data.vip_count == 0 && sun_failed) || (data.has_viper_amulet && data.msf_count == 0) {
        status = 9;
    }
    if step3 {
        return Some(2);
    }
    if viper || shaft || cube {
        return Some(4);
    }
    Some(status)
}

/// Count a player's carried pieces on game start or join.
fn count_pieces(q: &mut Quests, index: usize, player: usize) -> (bool, bool, bool, bool) {
    let (shaft, viper, cube, staff) = (q.has_item(player, SHAFT), q.has_item(player, VIPER), q.has_item(player, CUBE), q.has_item(player, STAFF));
    let data = &mut q.list[index].sp.a2q2;
    data.msf_count += i32::from(shaft);
    data.vip_count += i32::from(viper);
    data.box_count += i32::from(cube);
    data.hst_count += i32::from(staff);
    (shaft, viper, cube, staff)
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let (shaft, viper, cube, staff) = count_pieces(q, index, player);
    if q.qget(player, real::STAFF, qs::COMPLETED) {
        return;
    }
    let Some(tombs) = q.find(int::TOMBS) else { return };
    if !q.list[tombs].not_intro || q.list[tombs].sp.a2q6.portal_created {
        return;
    }
    if staff {
        return;
    }
    if !shaft {
        q.qunset(player, real::STAFF, qs::STEP5);
    }
    if !cube {
        q.qunset(player, real::STAFF, qs::STEP6);
    }
    if !viper {
        q.qunset(player, real::STAFF, qs::STEP4);
    }
}

/// Apply the joining player's quest state.
fn joined_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    count_pieces(q, index, player);
    let data = &q.list[index].sp.a2q2;
    if !(data.all_items_accounted_for && (data.hst_count > 0 || (data.box_count != 0 && data.vip_count != 0 && data.msf_count != 0))) {
        return;
    }
    let Some(tombs) = q.find(int::TOMBS) else { return };
    if q.list[tombs].not_intro && !q.list[tombs].sp.a2q6.staff_inserted {
        q.list[tombs].sp.a2q6.izual_location_set = false;
    }
}

/// Account for pieces taken out of the game.
fn dropped_with_item(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let item = q.item_code(player, args.target);
    let data = &mut q.list[index].sp.a2q2;
    match item {
        STAFF => data.hst_count -= 1,
        SHAFT => data.msf_count -= 1,
        VIPER => data.vip_count -= 1,
        CUBE => data.box_count -= 1,
        _ => {}
    }
    if data.all_items_accounted_for || data.hst_count != 0 {
        return;
    }
    let data = data.clone();
    let sun_failed = q.find(int::TAINTED_SUN).is_some_and(|sun| q.list[sun].sp.sun.started_failed);
    let pieces_left = (!data.has_cube || data.box_count != 0) && (data.vip_count != 0 || !sun_failed);
    if pieces_left && (!data.has_viper_amulet || data.msf_count != 0) {
        return;
    }
    if let Some(tombs) = q.find(int::TOMBS) {
        if q.list[tombs].not_intro && !q.list[tombs].sp.a2q6.staff_inserted {
            let single = q.single_player;
            let tomb = &mut q.list[tombs].sp.a2q6;
            tomb.izual_location_set = true;
            tomb.status_code = if single { 8 } else { 9 };
        }
    }
    q.list[index].sp.a2q2.all_items_accounted_for = true;
}
