//! A5Q3 Prison of Ice. Malah (0x201) gives the Potion of Thawing (`ice `) to free Anya in the
//! Frozen River. The thawed Anya (0x20F) replaces the ice. Malah rewards the rescue with the Scroll
//! of Resistance (`tr2 `) and Anya (0x200) offers a rare class item in town.

use super::quests::handlers;
use super::{Args, Kind, MapAi, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, TimerFn, UnitRef, code, ev, gossip, guid_remove, int, npc_info, qs, quest_state, real, unit};

/// Anya's town monster class.
const ANYA_TOWN: i32 = 0x200;
const MALAH: i32 = 0x201;
/// The rescued-Anya placeholder in town (spawned on object 68 while the quest is open).
const ANYA_RESCUED: i32 = 0x202;
/// The thawed Anya in the Frozen River.
const ANYA_THAWED: i32 = 0x20F;
/// Ice block surrounding Anya.
const FROZEN_ANYA_OBJECT: i32 = 0x22E;
const PORTAL: i32 = 0xBD;
const HARROGATH: i32 = 0x6D;
/// `'ice '` (Malah's Potion of Thawing).
const POTION: u32 = code(b"ice ");
/// `'tr2 '` (the Scroll of Resistance).
const SCROLL: u32 = code(b"tr2 ");
const QUALITY_NORMAL: u8 = 2;
const QUALITY_RARE: u8 = 6;
/// Monster animation modes.
const MODE_NEUTRAL: u8 = 1;
const MODE_WALK: u8 = 2;
const MODE_GETHIT: u8 = 3;
const MODE_ATTACK1: u8 = 4;
/// The object mode `Opened`.
const OBJECT_OPENED: u8 = 2;
/// [`TimerFn::Quest`] tag for thawing Anya.
pub const TIMER_TRANSFORM: u8 = 0;
/// Superunique row for Nihlathak outside town.
pub const NIHLATHAK_HARDCODED: u8 = 0x3C;

/// Rescue progress, placement and reward tracking.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub guids: Vec<u32>,
    /// 0 frozen, 1 thawed, 2 rescued.
    pub anya_state: i32,
    pub anya_state_extra: i32,
    pub transform_step: i32,
    pub anya_transformed: bool,
    /// Anya (0x200) has spawned in town.
    pub town_anya_spawned: bool,
    pub nihlathak_spawned: bool,
    pub rescued_anya_alive: bool,
    pub town_anya_guid: u32,
    pub thawed_anya_guid: u32,
    pub rescued_anya_guid: u32,
    pub nihlathak_guid: u32,
    pub frozen_object_spawning: bool,
    pub frozen_object_guid: u32,
    pub malah_talked: bool,
    pub anya_reachable: bool,
    pub anya_can_run: bool,
    /// No update sets this flag, so [`is_anya_in_town`] stays false.
    pub anya_in_town: bool,
    pub anya_portal_created: bool,
    pub portal_spawned: bool,
    pub portal_guid: u32,
    /// Portal coordinates remain at (0, 0) because no update sets them.
    pub portal_spawn: (i32, i32),
    pub anya_portal_guid: u32,
    pub anya_position: (i32, i32),
    pub potions: i32,
    pub walk_ticks: i32,
    pub anya_position_valid: bool,
    pub preset_loaded: bool,
    pub thawed_despawned: bool,
    /// Anya's town marker (object 66) and its position.
    pub preset_guid: u32,
    pub preset_xy: (i32, i32),
    pub transform_xy: (i32, i32),
    pub anya_start_object_guid: u32,
    /// Frozen Anya preset (object 74).
    pub frozen_preset_guid: u32,
    pub transform_complete: bool,
    pub potion_collected: bool,
    pub scroll_given: bool,
    /// Preset map AI for Anya in town and after rescue.
    pub map_ai: MapAi,
    pub rescued_map_ai: MapAi,
    pub nihlathak_object_guid: u32,
}

fn monster(guid: u32) -> UnitRef {
    UnitRef { unit_type: unit::MONSTER, guid }
}

/// Continue with Betrayal of Harrogath using internal ID 34.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME, ev::JOINED_GAME]);
    quest.gossip = gossip::A5Q3;
    quest.active = true;
    quest.state = 0;
    quest.real = real::PRISON_OF_ICE;
    quest.status = StatusFilter::Quest;
    quest.init_no = 5;
    quest.seq = SeqFilter::Quest;
    quest.sp.a5q3 = Data::default();
    quest.kind = Kind::PrisonOfIce;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
            guid_remove(&mut q.list[index].sp.a5q3.guids, guid);
            if args.player.is_some_and(|player| q.has_item(player, POTION)) {
                q.list[index].sp.a5q3.potions -= 1;
            }
        }
        ev::LEVEL_CHANGE => level_change(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            if args.target.map_or(true, |t| t.class as i16 as i32 != MALAH) {
                return;
            }
            if q.list[index].sp.a5q3.malah_talked {
                q.notify_with(index, 1, notify_player);
                q.list[index].sp.a5q3.malah_talked = false;
            }
            let quest = &q.list[index];
            if !(quest.not_intro && quest.sp.a5q3.potion_collected && quest.prev < 4) {
                return;
            }
            q.notify_with(index, 4, notify_player);
            q.list[index].sp.a5q3.potion_collected = false;
        }
        ev::NPC_MESSAGE => message(q, index, args, seeds),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => joined_game(q, index, args),
        _ => {}
    }
}

/// Send a quest update to the player.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    let r = real::PRISON_OF_ICE;
    let finished = q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS);
    if finished && !q.qget(player, r, qs::JUST_COMPLETED) && !q.qget(player, r, qs::CANNOT_COMPLETE) {
        return;
    }
    q.send_quest_update(player, int::PRISON_OF_ICE);
}

/// Copy the current step to the player's quest record.
fn update_step(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::PRISON_OF_ICE) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::PRISON_OF_ICE, qs::STEP2),
        3 => q.qset(player, real::PRISON_OF_ICE, qs::STEP3),
        _ => {}
    }
}

/// Mark players who can no longer finish in this game.
fn set_cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.done(player, real::PRISON_OF_ICE) || q.qget(player, real::PRISON_OF_ICE, qs::JUST_COMPLETED) {
        return;
    }
    q.qset(player, real::PRISON_OF_ICE, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::PRISON_OF_ICE, 0);
}

/// Check whether the quest sequence can advance.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.state < 5 && quest.not_intro {
        if quest.state == 0 {
            quest.state = 1;
        }
        return true;
    }
    q.chain(int::PRISON_OF_ICE, Some(real::ACT4_TRAVERSED))
}

/// Always supply a log state. The party search writes its result to Tools of the Trade, so only the
/// player's own potion affects this check.
pub fn status(q: &mut Quests, index: usize, player: usize) -> Option<u8> {
    let r = real::PRISON_OF_ICE;
    if q.qget(player, r, qs::COMPLETED) {
        return Some(0);
    }
    if !q.qget(player, r, qs::REWARD_AWAITS) && !q.qget(player, r, qs::JUST_COMPLETED) {
        if !q.list[index].not_intro {
            return Some(0);
        }
        if q.has_item(player, POTION) {
            return Some(4);
        }
        if q.qget(player, r, qs::CANNOT_COMPLETE) {
            return Some(0xC);
        }
        let quest = &q.list[index];
        return Some(if quest.state >= 5 { 0 } else { quest.prev });
    }
    let step8 = q.qget(player, r, qs::STEP8);
    if step8 && !q.qget(player, r, qs::STEP9) {
        return Some(6);
    }
    Some(if step8 { 0xD } else { 5 })
}

/// Check Malah and Anya for dialogue based on rescue progress and potion availability.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let r = real::PRISON_OF_ICE;
    match class {
        MALAH => {
            if q.qget(player, r, qs::REWARD_AWAITS) && !q.qget(player, r, qs::STEP8) {
                return true;
            }
            if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::REWARD_AWAITS) {
                return false;
            }
            match q.list[index].state {
                1 => true,
                4 => q.list[index].sp.a5q3.potions == 0,
                _ => false,
            }
        }
        ANYA_THAWED => {
            let quest = &q.list[index];
            quest.not_intro && quest.state < 5 && !q.has_item(player, POTION)
        }
        ANYA_TOWN => q.qget(player, r, qs::REWARD_AWAITS) && !q.qget(player, r, qs::STEP9),
        _ => false,
    }
}

/// States 0..=6 select dialogue lines -1 and 0..=5.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let r = real::PRISON_OF_ICE;
    let completed = q.qget(player, r, qs::COMPLETED);
    let just_completed = q.qget(player, r, qs::JUST_COMPLETED);
    let class = args.target.map_or(-1, |t| t.class);
    if class == ANYA_THAWED {
        if q.list[index].state == 6 {
            if let Some(target) = args.target {
                q.request(Request::KillMonsterInstantly { unit: target.unit() });
            }
        }
        return;
    }
    if class == MALAH && q.list[index].state == 4 {
        if q.has_item(player, POTION) || q.list[index].sp.a5q3.potions != 0 {
            return;
        }
        q.add_gossip(index, MALAH, 3);
        return;
    }
    // Malah's scroll line (gossip 5) never appears because it requires step 8 both set and clear.
    if q.qget(player, r, qs::REWARD_AWAITS) {
        let given = match class {
            ANYA_TOWN => q.qget(player, r, qs::STEP9),
            MALAH => q.qget(player, r, qs::STEP8),
            _ => false,
        };
        if !given {
            q.add_gossip(index, class, 5);
        }
        return;
    }
    if q.has_participated(index, player) {
        q.add_gossip(index, class, 6);
        return;
    }
    let quest = &q.list[index];
    if completed || (quest.state >= 5 && !just_completed) || !quest.not_intro {
        return;
    }
    let line: i64 = match quest.state {
        0 => -1,
        state @ 1..=6 => i64::from(state) - 1,
        _ => return,
    };
    if !(0..10).contains(&line) {
        return;
    }
    q.add_gossip(index, class, line as usize);
}

type Row = &'static [&'static [u8; 4]];

/// Select rare class rewards by difficulty. Only a native game admits the eighth
/// class, whose class items are the five grimoires of the selected tier.
pub fn class_rewards(table: usize, class: u8) -> Row {
    const NORMAL: [Row; 8] = [
        &[b"am1 ", b"am2 ", b"am3 ", b"am4 ", b"am5 "],
        &[b"ob1 ", b"ob2 ", b"ob3 ", b"ob4 ", b"ob5 "],
        &[b"ne1 ", b"ne2 ", b"ne3 ", b"ne4 ", b"ne5 "],
        &[b"pa1 ", b"pa2 ", b"pa3 ", b"pa4 ", b"pa5 "],
        &[b"ba1 ", b"ba2 ", b"ba3 ", b"ba4 ", b"ba5 "],
        &[b"dr1 ", b"dr2 ", b"dr3 ", b"dr4 ", b"dr5 "],
        &[b"ktr ", b"wrb ", b"axf ", b"ces ", b"clw ", b"btl ", b"skr "],
        &[b"wa1 ", b"wa2 ", b"wa3 ", b"wa4 ", b"wa5 "],
    ];
    const NIGHTMARE: [Row; 8] = [
        &[b"am6 ", b"am7 ", b"am8 ", b"am9 ", b"ama "],
        &[b"ob6 ", b"ob7 ", b"ob8 ", b"ob9 ", b"oba "],
        &[b"ne6 ", b"ne7 ", b"ne8 ", b"ne9 ", b"nea "],
        &[b"pa6 ", b"pa7 ", b"pa8 ", b"pa9 ", b"paa "],
        &[b"ba6 ", b"ba7 ", b"ba8 ", b"ba9 ", b"baa "],
        &[b"dr6 ", b"dr7 ", b"dr8 ", b"dr9 ", b"dra "],
        &[b"9ar ", b"9wb ", b"9xf ", b"9cs ", b"9lw ", b"9tw ", b"9qr "],
        &[b"wa6 ", b"wa7 ", b"wa8 ", b"wa9 ", b"waa "],
    ];
    const HELL: [Row; 8] = [
        &[b"amb ", b"amc ", b"amd ", b"ame ", b"amf "],
        &[b"obb ", b"obc ", b"obd ", b"obe ", b"obf "],
        &[b"neb ", b"nec ", b"ned ", b"nee ", b"nef "],
        &[b"pab ", b"pac ", b"pad ", b"pae ", b"paf "],
        &[b"bab ", b"bac ", b"bad ", b"bae ", b"baf "],
        &[b"drb ", b"drc ", b"drd ", b"dre ", b"drf "],
        &[b"7ar ", b"7wb ", b"7xf ", b"7cs ", b"7lw ", b"7tw ", b"7qr "],
        &[b"wab ", b"wac ", b"wad ", b"wae ", b"waf "],
    ];
    [NORMAL, NIGHTMARE, HELL][table].get(usize::from(class)).copied().unwrap_or_default()
}

/// Use Nightmare rewards in single player or above level 45 and Hell rewards in single player or
/// above level 65. Otherwise use Normal.
pub fn reward_table(difficulty: u8, single_player: bool, char_level: i32) -> usize {
    match difficulty {
        1 if single_player || char_level > 0x2D => 1,
        2 if single_player || char_level > 0x41 => 2,
        _ => 0,
    }
}

/// Create each reward before advancing the dialogue. A failed grant leaves the attempt available.
fn message(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(player) = args.player else { return };
    let r = real::PRISON_OF_ICE;
    let message = args.new as u16;
    match (args.old as u16 as i32, message) {
        (MALAH, 0x4E94) => {
            q.list[index].sp.a5q3.malah_talked = true;
            q.list[index].state = 2;
            q.for_players(index, update_step);
            q.send_npc_gossip(player, args.target, seeds);
            return;
        }
        (MALAH, 0x4E9F) => {
            if q.has_item(player, POTION) || q.list[index].sp.a5q3.potions != 0 {
                return;
            }
            if seeds.reward_item_now(q.players[player].client, POTION, 0, QUALITY_NORMAL, true).is_none() {
                return;
            }
            q.list[index].sp.a5q3.potions += 1;
            q.send(player, quest_state(int::PRISON_OF_ICE, 1, 0, 0));
            q.list[index].sp.a5q3.potion_collected = true;
            return;
        }
        (MALAH, 0x4EA4) => {
            let client = q.players[player].client;
            if q.qget(player, r, qs::REWARD_AWAITS) && !q.qget(player, r, qs::COMPLETED) {
                if seeds.reward_item_now(client, SCROLL, 0, QUALITY_NORMAL, true).is_none() {
                    return;
                }
                q.qset(player, r, qs::STEP8);
                q.send(player, quest_state(int::PRISON_OF_ICE, 2, 0, 0));
                if q.qget(player, r, qs::STEP9) {
                    q.qunset(player, r, qs::REWARD_AWAITS);
                    q.qset(player, r, qs::COMPLETED);
                } else if q.list[index].not_intro && q.list[index].prev < 6 {
                    q.notify_with(index, 6, notify_player);
                }
                if q.list[index].sp.a5q3.anya_state == 1 {
                    q.list[index].sp.a5q3.thawed_despawned = false;
                    despawn_thawed_anya(q, index);
                    if !q.list[index].sp.a5q3.thawed_despawned {
                        q.request(Request::RemoveInactive { act: super::hooks::ACT_V, unit_type: unit::MONSTER, class: ANYA_THAWED });
                    }
                    let data = &mut q.list[index].sp.a5q3;
                    data.anya_reachable = true;
                    data.anya_state = 2;
                    spawn_town_anya_and_portal(q, index, seeds);
                }
                q.send_quest_info(player);
                return;
            }
            if !(q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS)) || q.list[index].sp.a5q3.scroll_given {
                return;
            }
            if !q.qget(player, r, qs::STEP8) || q.qget(player, r, qs::STEP7) || q.has_item(player, SCROLL) {
                return;
            }
            if seeds.reward_item_now(client, SCROLL, 0, QUALITY_NORMAL, true).is_some() {
                q.list[index].sp.a5q3.scroll_given = true;
            }
            return;
        }
        (ANYA_TOWN, 0x4EA8) => {
            if !q.qget(player, r, qs::REWARD_AWAITS) || q.qget(player, r, qs::COMPLETED) {
                return;
            }
            let char_level = q.players[player].char_level;
            let table = reward_table(q.difficulty, q.single_player, char_level);
            if q.qget(player, r, qs::STEP10) {
                return;
            }
            let codes = class_rewards(table, q.players[player].class);
            if codes.is_empty() {
                return;
            }
            let pick = q.seed.draw_below(codes.len() as i32) as usize;
            // A failed roll consumes the draw but leaves the player eligible to ask again.
            let client = q.players[player].client;
            let Some(item) = seeds.reward_item_now(client, code(codes[pick]), char_level.max(1), QUALITY_RARE, true) else { return };
            let sound = seeds.drop_sound(item);
            q.send(player, quest_state(int::PRISON_OF_ICE, 0x10, 0, sound));
            q.qset(player, r, qs::STEP9);
            if q.qget(player, r, qs::STEP8) {
                q.qunset(player, r, qs::REWARD_AWAITS);
                q.qset(player, r, qs::COMPLETED);
            }
            q.qset(player, r, qs::STEP10);
            return;
        }
        _ => {}
    }
    if message != 0x4EA3 || !q.list[index].not_intro {
        return;
    }
    if q.list[index].state < 4 {
        q.list[index].state = 4;
        cleanup_quest_monsters(q, index, seeds);
    }
    if q.list[index].prev >= 3 {
        return;
    }
    q.notify_with(index, 3, notify_player);
}

/// Stop at the first thawed Anya (0x20F).
fn despawn_thawed_anya(q: &mut Quests, index: usize) {
    let Some(anya) = q.units.values().filter(|t| t.unit_type == unit::MONSTER && t.class == ANYA_THAWED).map(Target::unit).next() else { return };
    if q.npc_busy(anya.guid, None) {
        // A busy Anya stays alive. Each speaker loses their current target unconditionally.
        q.stop_npc_sessions(anya, |q, client| {
            if let Some(player) = q.player_by_client(client) {
                q.players[player].interacting = None;
            }
            q.request(Request::Interact { client, unit: None });
            q.out.push((client, quest_state(int::PRISON_OF_ICE, 0x20, 0, 0)));
        });
    } else {
        q.request(Request::KillMonsterInstantly { unit: anya });
        q.list[index].sp.a5q3.thawed_despawned = true;
    }
}

fn transfer_map_ai(q: &mut Quests, index: usize, unit: UnitRef, rescued: bool) {
    let data = &mut q.list[index].sp.a5q3;
    let map = if rescued { &mut data.rescued_map_ai } else { &mut data.map_ai };
    map.transfer(unit, &mut q.requests);
}

/// Spawn Anya (0x200) beside town marker 66 and place portal 0xBD on her.
fn spawn_town_anya_and_portal(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) {
    let data = &q.list[index].sp.a5q3;
    if !data.preset_loaded {
        return;
    }
    let Some(object) = q.unit(unit::OBJECT, data.preset_guid) else { return };
    if data.town_anya_spawned {
        return;
    }
    let spawn = Spawn::MonsterNear { class: ANYA_TOWN, room: object.room, x: object.x, y: object.y, resurrect: true };
    let Some(anya) = q.spawn_now(&spawn, seeds) else { return };
    let data = &mut q.list[index].sp.a5q3;
    data.town_anya_guid = anya.guid;
    data.town_anya_spawned = true;
    transfer_map_ai(q, index, anya.unit(), false);
    // The world chooses the room near Anya.
    if let Some(portal) = q.spawn_now(&Spawn::Object { class: PORTAL, room: anya.room, x: anya.x, y: anya.y, mode: 1 }, seeds) {
        let data = &mut q.list[index].sp.a5q3;
        data.portal_spawned = true;
        data.portal_guid = portal.guid;
    }
    q.sequence_filter(index);
}

/// Remove quest monsters left over from earlier rescue stages.
fn cleanup_quest_monsters(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) {
    let data = &q.list[index].sp.a5q3;
    if data.town_anya_spawned && data.anya_state != 2 {
        let guid = data.town_anya_guid;
        if q.unit(unit::MONSTER, guid).is_some() {
            let anya = monster(guid);
            if seeds.has_ai_sub(anya) {
                q.clear_ai_sub(anya);
            }
            q.request(Request::KillMonsterInstantly { unit: anya });
            q.request(Request::RemoveCollision { unit: anya });
            q.request(Request::RemoveUnit { unit: anya });
        } else {
            q.request(Request::RemoveInactive { act: super::hooks::ACT_V, unit_type: unit::MONSTER, class: ANYA_TOWN });
        }
        q.list[index].sp.a5q3.town_anya_spawned = false;
    }
    let data = &q.list[index].sp.a5q3;
    if data.rescued_anya_alive {
        let (guid, object) = (data.rescued_anya_guid, data.nihlathak_object_guid);
        if q.unit(unit::MONSTER, guid).is_some() {
            q.request(Request::KillMonsterInstantly { unit: monster(guid) });
            if let Some(object) = q.unit(unit::OBJECT, object) {
                q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 1 });
            }
        } else {
            q.request(Request::RemoveInactive { act: super::hooks::ACT_V, unit_type: unit::MONSTER, class: ANYA_RESCUED });
        }
        q.list[index].sp.a5q3.rescued_anya_alive = false;
    }
    let data = &mut q.list[index].sp.a5q3;
    if data.anya_state_extra == 0 {
        data.anya_state_extra = 1;
    }
}

/// Run the cleanup timer for event 7 on object 68.
pub fn kill_anya_monster_timer(q: &mut Quests) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    let guid = q.list[index].sp.a5q3.rescued_anya_guid;
    if q.unit(unit::MONSTER, guid).is_some() {
        q.request(Request::KillMonsterInstantly { unit: monster(guid) });
    }
}

/// Update quest progress when the player changes areas.
fn level_change(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let (new, old) = (args.new, args.old);
    let not_intro = q.list[index].not_intro;
    let mut cleanup = false;
    if new == 0x70 {
        // The first visit to the Frigid Highlands starts the quest.
        if not_intro && q.list[index].state == 0 {
            q.list[index].state = 1;
            cleanup = true;
        }
    } else if (new == 0x71 || new == 0x72) && not_intro {
        // Arreat Plateau and Crystalline Passage.
        let past2 = q.list[index].state > 2;
        if !past2 {
            q.list[index].state = 3;
        }
        if q.list[index].prev == 0 {
            q.notify_with(index, 1, notify_player);
            q.for_players(index, update_step);
        } else if !past2 {
            q.for_players(index, update_step);
        }
        cleanup = true;
    }
    if cleanup {
        cleanup_quest_monsters(q, index, seeds);
    }
    if old == HARROGATH {
        q.remove_player_from_quest(index, args);
        if q.list[index].state == 2 {
            if let Some(player) = args.player {
                if q.done(player, real::PRISON_OF_ICE) {
                    return;
                }
                q.list[index].state = 3;
                if q.list[index].prev == 0 {
                    q.notify_with(index, 1, notify_player);
                }
                q.for_players(index, update_step);
            }
        }
    }
    // Nihlathak's Temple through the Halls of Vaught.
    if !((0x79..=0x7C).contains(&new) && q.list[index].not_intro && q.list[index].state < 5) {
        return;
    }
    q.for_players(index, set_cannot_complete);
    q.list[index].state = 6;
    let data = &mut q.list[index].sp.a5q3;
    data.anya_state = 2;
    if data.anya_state_extra == 0 {
        data.anya_state_extra = 1;
    }
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.has_item(player, POTION) {
        q.list[index].sp.a5q3.potions = 1;
    }
    let r = real::PRISON_OF_ICE;
    if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS) {
        let data = &mut q.list[index].sp.a5q3;
        data.anya_state = 2;
        data.anya_state_extra = 1;
        return;
    }
    if !q.list[index].not_intro {
        return;
    }
    if q.qget(player, r, qs::STEP3) {
        (q.list[index].state, q.list[index].prev) = (3, 1);
    } else if q.qget(player, r, qs::STEP2) {
        (q.list[index].state, q.list[index].prev) = (2, 1);
    }
    if q.list[index].sp.a5q3.potions != 0 {
        (q.list[index].state, q.list[index].prev) = (3, 4);
    }
}

/// When this quest is unintroduced or past state 4, a joining player who has yet to free Anya
/// cannot finish Betrayal of Harrogath.
fn joined_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    if q.has_item(player, POTION) {
        q.list[index].sp.a5q3.potions += 1;
    }
    if q.list[index].not_intro && q.list[index].state < 5 {
        return;
    }
    if !q.find(int::BETRAYAL).is_some_and(|betrayal| q.list[betrayal].not_intro) {
        return;
    }
    let r = real::PRISON_OF_ICE;
    if q.qget(player, r, qs::REWARD_AWAITS) || q.qget(player, r, qs::STEP6) || q.qget(player, r, qs::COMPLETED) {
        return;
    }
    q.qset(player, real::BETRAYAL, qs::CANNOT_COMPLETE);
}

pub(crate) const RESISTANCE_PER_SCROLL: u8 = 10;

/// Each difficulty with step 7 set for the scroll adds 10 to fire, lightning, cold and poison
/// resistance (attributes 0x27, 0x29, 0x2B and 0x2D). Return `None` without a bonus.
pub fn bonus_resistances(records: [&super::Record; 3]) -> Option<u32> {
    let used = records.iter().filter(|record| super::get(record, real::PRISON_OF_ICE, qs::STEP7)).count();
    let total = used as u32 * u32::from(RESISTANCE_PER_SCROLL);
    (total != 0).then_some(total)
}

/// The outside marker's event 7 owns the 25-frame retry. A deferred spawn would leave
/// an untracked ice block alongside the next attempt.
pub fn spawn_frozen_anya(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::PRISON_OF_ICE).filter(|&index| q.list[index].not_intro) else { return };
    if q.list[index].sp.a5q3.frozen_object_spawning {
        return;
    }
    let spawn = Spawn::Object { class: FROZEN_ANYA_OBJECT, room: object.room, x: object.x, y: object.y, mode: 0 };
    match q.spawn_now(&spawn, seeds) {
        Some(ice) => {
            q.request(Request::InitFlags { unit: ice.unit() });
            let data = &mut q.list[index].sp.a5q3;
            data.frozen_object_spawning = true;
            data.frozen_object_guid = ice.guid;
        }
        None => q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 0x19 }),
    }
}

/// Record the town marker and return rescued Anya (state 2) beside it. Schedule event 7 after 12
/// frames if Betrayal of Harrogath sent its completion notice.
pub fn init_drehya_start_in_town(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    if let Some(index) = q.find(int::PRISON_OF_ICE) {
        let data = &mut q.list[index].sp.a5q3;
        data.preset_guid = object.guid;
        data.preset_loaded = true;
        data.preset_xy = (object.x, object.y);
        if data.anya_state == 2 {
            q.sequence_filter(index);
            if !q.list[index].sp.a5q3.town_anya_spawned {
                let spawn = Spawn::MonsterNear { class: ANYA_TOWN, room: object.room, x: object.x, y: object.y, resurrect: true };
                if let Some(anya) = q.spawn(spawn, seeds) {
                    let data = &mut q.list[index].sp.a5q3;
                    data.town_anya_guid = anya.guid;
                    data.town_anya_spawned = true;
                    transfer_map_ai(q, index, anya.unit(), false);
                }
            }
        }
    }
    if q.find(int::BETRAYAL).is_some_and(|betrayal| q.list[betrayal].sp.a5q4.notified_completion) {
        q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 0xC });
    }
}

/// Register Anya's marker outside town.
pub fn init_drehya_start_outside_town(q: &mut Quests, object: Target) {
    let Some(index) = q.find(int::PRISON_OF_ICE).filter(|&index| q.list[index].not_intro) else { return };
    q.list[index].sp.a5q3.anya_start_object_guid = object.guid;
    if q.list[index].sp.a5q3.frozen_object_spawning {
        return;
    }
    q.request(Request::SetEvent { unit: object.unit(), event: 7, delay: 0x19 });
}

/// Place the placeholder (0x202) on the town marker while Anya is frozen.
pub fn init_nihlathak_start_in_town(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    let data = &mut q.list[index].sp.a5q3;
    data.nihlathak_object_guid = object.guid;
    if data.anya_state_extra != 0 || data.rescued_anya_alive {
        return;
    }
    let spawn = Spawn::MonsterNear { class: ANYA_RESCUED, room: object.room, x: object.x, y: object.y, resurrect: true };
    let Some(anya) = q.spawn(spawn, seeds) else { return };
    let data = &mut q.list[index].sp.a5q3;
    data.rescued_anya_guid = anya.guid;
    data.rescued_anya_alive = true;
    transfer_map_ai(q, index, anya.unit(), true);
}

/// After the rescue, spawn Nihlathak on the marker in mode 1. The world resolves his class from
/// superunique index 0x3C.
pub fn init_nihlathak_start_outside_town(q: &mut Quests, object: Target, class: i32, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    let data = &q.list[index].sp.a5q3;
    if !(data.anya_state_extra == 1 && !data.nihlathak_spawned) {
        return;
    }
    let spawn = Spawn::MonsterAt { class, room: object.room, x: object.x, y: object.y, mode: 1, radius: 0, flags: 0 };
    let Some(nihlathak) = q.spawn(spawn, seeds) else { return };
    let data = &mut q.list[index].sp.a5q3;
    data.nihlathak_guid = nihlathak.guid;
    data.nihlathak_spawned = true;
}

/// Event 7 moves Anya's portal from Neutral to Walk. Switch to GetHit after more than five passes in
/// Harrogath or once reachable outside town, then to Attack1. Repeat every 25 frames.
pub fn anya_timer(q: &mut Quests, anya: Target) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    let mode = match anya.mode {
        MODE_NEUTRAL => Some(MODE_WALK),
        MODE_WALK => {
            let in_town = q.room_level(anya.room) == Some(HARROGATH);
            let data = &mut q.list[index].sp.a5q3;
            if in_town {
                data.walk_ticks += 1;
                if data.walk_ticks > 5 {
                    data.anya_can_run = true;
                }
                data.anya_can_run.then_some(MODE_GETHIT)
            } else {
                data.anya_reachable.then_some(MODE_GETHIT)
            }
        }
        MODE_GETHIT => Some(MODE_ATTACK1),
        _ => None,
    };
    if let Some(mode) = mode {
        q.request(Request::SetMode { unit: anya.unit(), mode });
    }
    q.request(Request::SetEvent { unit: anya.unit(), event: 7, delay: 0x19 });
}

/// Read Anya's coordinates.
pub fn anya_coordinates(q: &Quests) -> Option<(i32, i32)> {
    let index = q.find(int::PRISON_OF_ICE).filter(|&index| q.list[index].not_intro)?;
    let data = &q.list[index].sp.a5q3;
    (data.portal_spawned && !data.anya_can_run).then_some(data.portal_spawn)
}

/// After thawing Anya, place the portal at the stored position. If the world finds no nearby room,
/// shift both coordinates by three for the next try.
pub fn spawn_portal_near_anya(q: &mut Quests, near: Target, seeds: &mut dyn Seeds) -> bool {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return false };
    let data = &q.list[index].sp.a5q3;
    if data.anya_portal_created {
        return true;
    }
    if data.anya_state == 0 {
        return false;
    }
    let (x, y) = data.anya_position;
    let Some(room) = near.room else {
        q.list[index].sp.a5q3.anya_position = (x + 3, y + 3);
        return false;
    };
    let Some(portal) = q.spawn_now(&Spawn::Object { class: PORTAL, room: Some(room), x, y, mode: 1 }, seeds) else { return false };
    let data = &mut q.list[index].sp.a5q3;
    data.anya_portal_created = true;
    data.anya_portal_guid = portal.guid;
    true
}

/// After thawing, use the unit's position until the portal exists, then use the saved position.
pub fn anya_or_portal_coords(q: &Quests, unit: Target) -> Option<(i32, i32)> {
    let index = q.find(int::PRISON_OF_ICE)?;
    let data = &q.list[index].sp.a5q3;
    if data.anya_state == 0 {
        return None;
    }
    Some(if data.anya_portal_created { data.anya_position } else { (unit.x, unit.y) })
}

/// Save the unit's position for Anya.
pub fn store_anya_position(q: &mut Quests, unit: Target) -> bool {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return false };
    let data = &mut q.list[index].sp.a5q3;
    data.anya_position = (unit.x, unit.y);
    data.anya_position_valid = true;
    true
}

/// Mark Anya rescued and spawn her and the portal in town.
pub fn start_anya_rescue_phase(q: &mut Quests, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    let data = &mut q.list[index].sp.a5q3;
    data.anya_reachable = true;
    data.anya_state = 2;
    spawn_town_anya_and_portal(q, index, seeds);
}

/// Allow Anya to run.
pub fn set_anya_can_run(q: &mut Quests) {
    if let Some(index) = q.find(int::PRISON_OF_ICE) {
        q.list[index].sp.a5q3.anya_can_run = true;
    }
}

/// Read the separate town flag.
pub fn is_anya_in_town(q: &Quests) -> bool {
    q.find(int::PRISON_OF_ICE).is_some_and(|index| q.list[index].sp.a5q3.anya_in_town)
}

/// Check whether Anya is still frozen.
pub fn is_frozen_anya_alive(q: &Quests) -> bool {
    q.find(int::PRISON_OF_ICE).is_some_and(|index| q.list[index].sp.a5q3.anya_state == 0)
}

/// Send the state 2 update when frozen Anya alerts nearby players.
pub fn on_npc_notify_players(q: &mut Quests) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    if q.list[index].not_intro && q.list[index].prev < 2 {
        q.notify_with(index, 2, notify_player);
    }
}

/// Register the frozen Anya preset.
pub fn init_frozen_anya(q: &mut Quests, object: Target) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    q.list[index].sp.a5q3.frozen_preset_guid = object.guid;
    if q.list[index].not_intro && q.list[index].prev < 2 {
        q.notify_with(index, 2, notify_player);
    }
}

/// Open the ice and replace it with Anya (0x20F) on a one-tick timer. True removes the timer. If
/// the ice is missing at step 1, the timer stays at step 2 without further effect.
pub fn timer(q: &mut Quests, index: usize, _tag: u8, seeds: &mut dyn Seeds) -> bool {
    let data = &q.list[index].sp.a5q3;
    if data.anya_transformed {
        return false;
    }
    let ice = q.unit(unit::OBJECT, data.frozen_preset_guid);
    match data.transform_step {
        0 => {
            if let Some(ice) = ice {
                q.request(Request::SetMode { unit: ice.unit(), mode: OBJECT_OPENED });
                q.request(Request::RemoveCollision { unit: ice.unit() });
            }
            q.list[index].sp.a5q3.transform_step = 1;
            false
        }
        1 => {
            q.list[index].sp.a5q3.transform_step = 2;
            let Some(ice) = ice else { return false };
            let (x, y) = q.list[index].sp.a5q3.transform_xy;
            let spawn = Spawn::MonsterNear { class: ANYA_THAWED, room: ice.room, x, y, resurrect: true };
            let Some(anya) = q.spawn_now(&spawn, seeds) else { return false };
            q.request(Request::RemoveUnit { unit: ice.unit() });
            transfer_map_ai(q, index, anya.unit(), false);
            let data = &mut q.list[index].sp.a5q3;
            data.thawed_anya_guid = anya.guid;
            data.anya_transformed = true;
            q.sequence_filter(index);
            q.list[index].sp.a5q3.transform_complete = false;
            true
        }
        _ => false,
    }
}

/// Without the potion, send message 0x4EA3. Otherwise consume it, thaw Anya and credit eligible Act
/// V party members.
pub fn rescue_anya(q: &mut Quests, op: &ObjectOperate, seeds: &mut dyn Seeds) -> bool {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return false };
    let player = op.player;
    if !q.has_item(player, POTION) {
        // Show the missing potion message for this object.
        q.send(player, npc_info(op.object.unit_type, op.object.guid, &[(0, 0x4EA3)]));
        if q.list[index].prev == 1 {
            q.notify_with(index, 3, notify_player);
        }
        return false;
    }
    let r = real::PRISON_OF_ICE;
    if q.done(player, r) {
        return false;
    }
    q.list[index].sp.a5q3.potions -= 1;
    q.remove_item_now(player, POTION, seeds);
    q.list[index].state = 5;
    q.list[index].sp.a5q3.anya_state = 1;
    q.qset(player, r, qs::JUST_COMPLETED);
    q.qset(player, r, qs::REWARD_AWAITS);
    q.notify_with(index, 5, notify_player);
    q.notify_players_about_event(0x10);
    for p in q.player_order() {
        // Share completion with Act V party members.
        let party = q.players[p].party;
        if !q.qget(p, r, qs::JUST_COMPLETED) || party == u16::MAX {
            continue;
        }
        for member in q.party_members(party) {
            if q.done(member, r) || q.player_act(member) != Some(4) {
                continue;
            }
            q.qset(member, r, qs::JUST_COMPLETED);
            q.qset(member, r, qs::REWARD_AWAITS);
        }
    }
    q.for_players(index, set_cannot_complete);
    let data = &mut q.list[index].sp.a5q3;
    if !data.transform_complete {
        data.transform_complete = true;
        data.transform_xy = (op.object.x, op.object.y);
        q.add_timer(int::PRISON_OF_ICE, TimerFn::Quest(TIMER_TRANSFORM), 1);
        if let Some(room) = op.object.room {
            q.request(Request::RoomPortalFlag { room, on: true });
        }
    }
    false
}

/// Register the town preset map AI when it includes a position.
pub fn on_town_anya_preset_load(q: &mut Quests, positions: Vec<(i32, i32, i32)>) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    q.list[index].sp.a5q3.map_ai.load(positions);
    let data = &q.list[index].sp.a5q3;
    if !data.town_anya_spawned {
        return;
    }
    let guid = data.town_anya_guid;
    if q.unit(unit::MONSTER, guid).is_some() {
        transfer_map_ai(q, index, monster(guid), false);
    }
}

/// Register the rescued Anya's preset map AI.
pub fn on_rescued_anya_preset_load(q: &mut Quests, positions: Vec<(i32, i32, i32)>) {
    let Some(index) = q.find(int::PRISON_OF_ICE) else { return };
    q.list[index].sp.a5q3.rescued_map_ai.load(positions);
    let data = &q.list[index].sp.a5q3;
    if !data.rescued_anya_alive {
        return;
    }
    let guid = data.rescued_anya_guid;
    if q.unit(unit::MONSTER, guid).is_some() {
        transfer_map_ai(q, index, monster(guid), true);
    }
}
