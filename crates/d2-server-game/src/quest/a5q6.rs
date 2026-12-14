//! A5Q6 Eve of Destruction. After the Ancients, players descend through the Worldstone Keep to the
//! Throne of Destruction. Baal's death credits players in the Worldstone Chamber and their Act V
//! party members. Tyrael's portal ends the act.

use super::quests::handlers;
use super::{Args, Kind, ObjectOperate, QuestData, Quests, Request, Seeds, SeqFilter, Spawn, StatusFilter, Target, ev, gossip, guid_remove, int, qs, quest_state, real};

const LARZUK: i32 = 0x1FF;
const DREHYA: i32 = 0x200;
const MALAH: i32 = 0x201;
const QUAL_KEHK: i32 = 0x203;
const CAIN: i32 = 0x208;
/// Tyrael in the Worldstone Chamber.
pub(crate) const TYRAEL: i32 = 0x209;
/// The three Ancient statue monster classes.
const ANCIENT_STATUES: std::ops::RangeInclusive<i32> = 0x219..=0x21B;
const HARROGATH: i32 = 0x6D;
/// Throne of Destruction level.
pub const THRONE_OF_DESTRUCTION: i32 = 0x83;
/// Worldstone Chamber level.
pub const WORLDSTONE_CHAMBER: i32 = 0x84;
/// Tyrael's exit beside the first player in the chamber.
pub(crate) const LAST_PORTAL: i32 = 0x235;
/// Baal's death effect.
pub(crate) const MISSILE_BAALFX_CONTROL: i32 = 625;
/// Act V completion status for the current difficulty.
const CLIENT_STATUS_ACT5: u32 = 5;
const SOUND_REFUSE: u16 = 0x13;

/// Chamber access, portal modes and zoo selection.
#[derive(Clone, Debug)]
pub struct Data {
    pub guids: Vec<u32>,
    /// The Throne stairs have opened.
    pub accepted: bool,
    pub players_in_worldstone: i32,
    /// Room where Baal died.
    pub kill_room: Option<u32>,
    pub anya_transformed: bool,
    /// Next mode for Baal's portal, first 1 and then 2.
    pub baals_portal_mode: u8,
    pub created_tentacle: bool,
    /// Next mode for the last portal, first 1 and then 2.
    pub last_portal_mode: u8,
    /// The zoo monster has been selected.
    pub zoo_rolled: bool,
    /// Zoo monster row carried by packet 0x50.
    pub quest_flags: i32,
}

impl Default for Data {
    fn default() -> Self {
        Data { guids: Vec::new(), accepted: false, players_in_worldstone: 0, kill_room: None, anya_transformed: false, baals_portal_mode: 1, created_tentacle: false, last_portal_mode: 1, zoo_rolled: false, quest_flags: 0 }
    }
}

/// Initialize the final quest. Its sequence filter never chains.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::PLAYER_LEFT, ev::LEVEL_CHANGE, ev::MONSTER_KILLED, ev::NPC_ACTIVATE, ev::NPC_DEACTIVATE, ev::NPC_MESSAGE, ev::STARTED_GAME, ev::JOINED_GAME]);
    quest.gossip = gossip::A5Q6;
    quest.active = true;
    quest.state = 0;
    quest.real = real::EVE;
    quest.status = StatusFilter::None;
    quest.init_no = 4;
    quest.seq = SeqFilter::Quest;
    quest.sp.a5q6 = Data::default();
    quest.kind = Kind::Eve;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, seeds: &mut dyn Seeds) {
    match event {
        ev::PLAYER_LEFT => {
            // Remove the departing player from quest tracking.
            let guid = q.arg_guid(args);
            guid_remove(&mut q.list[index].guids, guid);
            guid_remove(&mut q.list[index].sp.a5q6.guids, guid);
        }
        ev::LEVEL_CHANGE => changed_level(q, index, args),
        ev::MONSTER_KILLED => complete_quest(q, index, args, seeds),
        ev::NPC_ACTIVATE => npc_activate(q, index, args),
        ev::NPC_DEACTIVATE => {
            // Apply pending quest changes when the conversation ends.
            if args.target.is_none_or(|t| t.class as i16 as i32 != TYRAEL) || q.list[index].sp.a5q6.created_tentacle {
                return;
            }
            spawn_last_portal(q, seeds);
            q.list[index].sp.a5q6.created_tentacle = true;
        }
        ev::NPC_MESSAGE => message(q, args),
        ev::STARTED_GAME => started_game(q, index, args),
        ev::JOINED_GAME => {
            // Apply the joining player's quest state.
            let Some(player) = args.player else { return };
            if q.qget(player, real::EVE, qs::COMPLETED) {
                q.qset(player, real::EVE, qs::STEP10);
            }
        }
        _ => {}
    }
}

/// Send quest bits when required.
pub fn notify_player(q: &mut Quests, _index: usize, player: usize) {
    q.notify_update(player, real::EVE, int::EVE);
}

fn ancients_ready(q: &Quests) -> bool {
    q.find(int::RITE).is_some_and(|rite| {
        let data = &q.list[rite].sp.a5q5;
        data.ancients_spawned && data.alive == 0
    })
}

/// Check the statues before the battle and remaining town conversations after completion.
pub fn active(q: &Quests, index: usize, class: i32, player: usize) -> bool {
    let quest = &q.list[index];
    if ANCIENT_STATUES.contains(&class) && ancients_ready(q) && quest.state == 1 && !quest.sp.a5q6.anya_transformed {
        return true;
    }
    let r = real::EVE;
    if !q.qget(player, r, qs::COMPLETED) {
        return false;
    }
    match class {
        LARZUK => !q.qget(player, r, qs::STEP4),
        CAIN => !q.qget(player, r, qs::STEP10) && !q.qget(player, r, qs::STEP5),
        MALAH => !q.qget(player, r, qs::STEP6),
        TYRAEL => !q.qget(player, r, qs::STEP7),
        QUAL_KEHK => !q.qget(player, r, qs::STEP8),
        DREHYA => !q.qget(player, r, qs::STEP9),
        _ => false,
    }
}

/// Open the quest at state 2 on the first call in an introduced game.
pub fn seq(q: &mut Quests, index: usize) -> bool {
    let quest = &mut q.list[index];
    if quest.not_intro && quest.state == 0 {
        quest.sp.a5q6.anya_transformed = true;
        quest.state = 2;
        q.notify_with(index, 1, notify_player);
        q.for_players(index, set_steps);
    }
    true
}

/// Record the current step for Act V players with an unfinished quest.
fn set_steps(q: &mut Quests, index: usize, player: usize) {
    if q.done(player, real::EVE) || q.players[player].room.is_none() || q.player_act(player) != Some(4) {
        return;
    }
    match q.list[index].state {
        2 => q.qset(player, real::EVE, qs::STEP2),
        3 => q.qset(player, real::EVE, qs::STEP3),
        _ => {}
    }
}

/// Advance the quest for the selected dialogue message.
fn message(q: &mut Quests, args: &Args) {
    let step = match args.new as u16 {
        0x4ED2 => qs::STEP4,
        0x4ED1 => qs::STEP5,
        0x4ED3 => qs::STEP6,
        0x4ECF => qs::STEP7,
        0x4ED4 => qs::STEP8,
        0x4ED0 => qs::STEP9,
        _ => return,
    };
    if let Some(player) = args.player {
        q.qset(player, real::EVE, step);
    }
}

/// Dialogue lines by state are -1, -1, -1, 0, 1 and 2.
fn npc_activate(q: &mut Quests, index: usize, args: &Args) {
    const LINES: [i32; 6] = [-1, -1, -1, 0, 1, 2];
    let Some(player) = args.player else { return };
    let class = args.target.map_or(-1, |t| t.class);
    let r = real::EVE;
    if ANCIENT_STATUES.contains(&class) {
        if q.find(int::RITE).is_none() || !ancients_ready(q) {
            return;
        }
        let quest = &q.list[index];
        let transformed = quest.sp.a5q6.anya_transformed;
        if (quest.state == 1 && !transformed) || (quest.state == 2 && transformed) {
            q.add_gossip(index, class, 3);
        }
        return;
    }
    let line = if q.qget(player, r, qs::COMPLETED) {
        let just_completed = q.qget(player, r, qs::JUST_COMPLETED);
        // The "told" step of each NPC, then the line once told and just completed.
        let told = |q: &Quests, step: u8| q.qget(player, r, step);
        match class {
            LARZUK => {
                if !told(q, qs::STEP4) {
                    2
                } else if just_completed {
                    3
                } else {
                    return;
                }
            }
            CAIN => {
                if told(q, qs::STEP10) {
                    return;
                }
                if !told(q, qs::STEP5) {
                    4
                } else if just_completed {
                    5
                } else {
                    return;
                }
            }
            MALAH | QUAL_KEHK => {
                let step = if class == MALAH { qs::STEP6 } else { qs::STEP8 };
                if !told(q, step) {
                    2
                } else if just_completed {
                    3
                } else {
                    return;
                }
            }
            TYRAEL => {
                if !just_completed {
                    return;
                }
                2
            }
            DREHYA => {
                if !told(q, qs::STEP9) {
                    2
                } else if just_completed {
                    3
                } else {
                    return;
                }
            }
            _ => return,
        }
    } else {
        let state = q.list[index].state;
        if state >= 4 {
            return;
        }
        let line = LINES[state as usize];
        if !(0..9).contains(&line) {
            return;
        }
        line as usize
    };
    q.add_gossip(index, class, line);
}

/// Place object 0x235 five subtiles east of the first player in the chamber. Search with size 5,
/// mask 0x400 and distance 0x12.
fn spawn_last_portal(q: &mut Quests, seeds: &mut dyn Seeds) {
    for player in q.player_order() {
        let p = &q.players[player];
        if p.room.is_none() || p.level != Some(WORLDSTONE_CHAMBER) {
            continue;
        }
        let object = Spawn::Object { class: LAST_PORTAL, room: p.room, x: p.x + 5, y: p.y, mode: 1 };
        // Deactivation spends the only attempt even if placement fails.
        q.spawn_now(&Spawn::Found { size: 5, mask: 0x400, distance: 0x12, inner: Box::new(object) }, seeds);
        return;
    }
}

/// Grant completion to an eligible party member.
fn set_complete_for_party_member(q: &mut Quests, player: usize) {
    if q.done(player, real::EVE) || q.players[player].room.is_none() || q.player_act(player) != Some(4) {
        return;
    }
    q.qset(player, real::EVE, qs::COMPLETED);
    q.qset(player, real::EVE, qs::JUST_COMPLETED);
    let client = q.players[player].client;
    q.request(Request::SetClientStatus { client, status: CLIENT_STATUS_ACT5 });
}

/// Complete the quest and update status for eligible players in the chamber.
fn check_worldstone_chamber(q: &mut Quests, index: usize, player: usize) {
    if q.qget(player, real::EVE, qs::COMPLETED) || q.players[player].room.is_none() {
        return;
    }
    if q.players[player].level != Some(WORLDSTONE_CHAMBER) || q.done(player, real::EVE) {
        return;
    }
    q.qset(player, real::EVE, qs::JUST_COMPLETED);
    q.qset(player, real::EVE, qs::COMPLETED);
    let client = q.players[player].client;
    q.request(Request::SetClientStatus { client, status: CLIENT_STATUS_ACT5 });
    q.list[index].sp.a5q6.players_in_worldstone += 1;
}

/// Share completion with eligible party members.
fn propagate_complete_to_party(q: &mut Quests, _index: usize, player: usize) {
    let party = q.players[player].party;
    if !q.qget(player, real::EVE, qs::JUST_COMPLETED) || party == u16::MAX {
        return;
    }
    for member in q.party_members(party) {
        set_complete_for_party_member(q, member);
    }
}

/// Mark players who missed Baal's defeat.
fn set_cannot_complete(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::EVE, qs::COMPLETED) {
        return;
    }
    q.qset(player, real::EVE, qs::CANNOT_COMPLETE);
    q.send_quest_state_packet(player, int::EVE, 0);
}

/// Resolve Baal's death and award completion.
fn complete_quest(q: &mut Quests, index: usize, args: &Args, seeds: &mut dyn Seeds) {
    let Some(baal) = args.target else { return };
    q.notify_players_about_event(0x13);
    if q.list[index].not_intro {
        q.list[index].sp.a5q6.kill_room = baal.room;
        if baal.room.is_none() {
            return;
        }
        // Preserve the packet flags for this broadcast.
        q.set_prev_and_notify(index, 4, true);
        if let Some(player) = args.player {
            let not_yet_complete = !q.qget(player, real::EVE, qs::COMPLETED);
            q.list[index].sp.a5q6.players_in_worldstone = 0;
            q.for_players(index, check_worldstone_chamber);
            q.for_players(index, propagate_complete_to_party);
            q.for_players(index, set_cannot_complete);
            // Link each recipient now so the newer gold piles in the same room
            // are delivered before the player's completion sound.
            for player in q.player_order() {
                if q.qget(player, real::EVE, qs::JUST_COMPLETED) {
                    q.send(player, quest_state(int::EVE, 2, 0, 0));
                    if !seeds.attach_sound_now(q.players[player].client, 0x53) {
                        q.sound(player, 0x53);
                    }
                }
            }
            if not_yet_complete {
                let base = i32::from(q.difficulty) * 6000;
                let min = base + 0x5DC;
                let cap = (base + 3000).min(0xFFFF);
                // Each pile takes its two game seed draws before the death effect takes its own.
                for _ in 0..q.list[index].sp.a5q6.players_in_worldstone {
                    let amount = q.seed.roll_range(min, cap);
                    if !seeds.drop_gold_now(baal, amount) {
                        q.request(Request::DropGold { at: baal.unit(), amount });
                    }
                }
            }
            request_save(q, None);
        }
        q.list[index].state = 5;
    }
    // Create Baal's death effect at his position and hold its room until arrival.
    let spawn = Spawn::Missile { class: MISSILE_BAALFX_CONTROL, source: baal.unit(), x: baal.x, y: baal.y };
    let Some(missile) = seeds.spawn(&spawn) else { return };
    q.units.insert(missile.unit(), missile);
    if let Some(room) = missile.room {
        q.request(Request::RoomPortalFlag { room, on: true });
    }
}

/// Send the zoo row as the only payload word in 0x50 type 0x24.
fn send_quest_special(q: &mut Quests, index: usize, player: usize) {
    let flags = q.list[index].sp.a5q6.quest_flags as u16;
    q.send_quest_special(player, u16::from(int::EVE), flags.to_le_bytes().to_vec());
}

/// Update quest progress when the player changes areas.
fn changed_level(q: &mut Quests, index: usize, args: &Args) {
    if args.new == HARROGATH {
        if let Some(player) = args.player {
            send_quest_special(q, index, player);
        }
    }
    if args.old == HARROGATH {
        q.remove_player_from_quest(index, args);
        if q.list[index].state == 2 {
            let Some(player) = args.player else { return };
            if q.done(player, real::EVE) {
                return;
            }
            q.list[index].state = 3;
            if q.list[index].prev != 1 {
                q.notify_with(index, 1, notify_player);
            }
            q.for_players(index, set_steps);
        }
    }
    if args.new < THRONE_OF_DESTRUCTION {
        return;
    }
    if q.list[index].not_intro && q.list[index].prev < 2 {
        q.notify_with(index, 2, notify_player);
    }
    q.for_players(index, set_steps);
}

/// Restore quest progress from the starting player's record.
fn started_game(q: &mut Quests, index: usize, args: &Args) {
    let Some(player) = args.player else { return };
    let r = real::EVE;
    if q.qget(player, r, qs::COMPLETED) || q.qget(player, r, qs::FINISHED_PREVIOUS) {
        q.qset(player, r, qs::STEP10);
        let client = q.players[player].client;
        q.request(Request::SetClientStatus { client, status: CLIENT_STATUS_ACT5 });
        return;
    }
    if q.qget(player, r, qs::REWARD_AWAITS) {
        return;
    }
    if !q.qget(player, r, qs::STEP3) {
        if !q.qget(player, r, qs::STEP2) {
            return;
        }
        q.list[index].sp.a5q6.anya_transformed = true;
    }
    q.list[index].prev = 1;
    q.list[index].state = 3;
}

/// Record that the Throne stairs opened.
pub fn set_flag_to_opened_stairs(q: &mut Quests) {
    let Some(index) = q.find(int::EVE) else { return };
    q.list[index].sp.a5q6.accepted = true;
    if q.list[index].not_intro && q.list[index].prev < 3 {
        q.notify_with(index, 3, notify_player);
    }
}

/// True until the Throne stairs open.
pub fn is_baal_alive(q: &Quests) -> bool {
    !q.find(int::EVE).is_some_and(|index| q.list[index].sp.a5q6.accepted)
}

/// Use mode 1 on first load and 2 afterwards.
pub fn init_baals_portal(q: &mut Quests, portal: Target) {
    let Some(index) = q.find(int::EVE) else { return };
    let mode = q.list[index].sp.a5q6.baals_portal_mode;
    q.request(Request::SetMode { unit: portal.unit(), mode });
    q.list[index].sp.a5q6.baals_portal_mode = 2;
}

/// From the Throne, use warp tile 0xB to reach the Chamber once the stairs open. Otherwise travel
/// to the Throne.
pub fn worldstone_level_transition(q: &mut Quests, op: &ObjectOperate) -> i32 {
    let Some(index) = q.find(int::EVE) else { return 0 };
    let player = op.player;
    if q.players[player].room.is_none() {
        return 0;
    }
    let client = q.players[player].client;
    if q.players[player].level == Some(THRONE_OF_DESTRUCTION) {
        if q.list[index].sp.a5q6.accepted {
            q.request(Request::InitLevelTile { client, level: WORLDSTONE_CHAMBER, tile: 0xB });
        }
    } else {
        q.request(Request::InitLevel { client, level: THRONE_OF_DESTRUCTION });
    }
    0
}

/// The host processes travel and saves after the callbacks. Keep each player's word as it
/// stood at this call, before this or any later portal use in the same frame sets Step10.
fn request_save(q: &mut Quests, operator: Option<usize>) {
    if !q.open_host {
        q.request(Request::SaveFile);
        return;
    }
    let words = q.players.iter().filter(|p| !p.left).map(|p| (p.client, p.record[usize::from(real::EVE)])).collect();
    q.request(Request::SaveBaal { operator, words });
}

/// Use mode 1 on first load and 2 afterwards.
pub fn init_last_portal(q: &mut Quests, portal: Target) {
    let Some(index) = q.find(int::EVE) else { return };
    let mode = q.list[index].sp.a5q6.last_portal_mode;
    q.request(Request::SetMode { unit: portal.unit(), mode });
    q.list[index].sp.a5q6.last_portal_mode = 2;
}

/// Return newly credited players to Harrogath and save. Players outside trade also get the end
/// cutscene (act 7) and step 0x10.
pub fn tyrael_portal_to_end(q: &mut Quests, op: &ObjectOperate) -> i32 {
    let Some(index) = q.find(int::EVE) else { return 0 };
    if q.list[index].sp.a5q6.last_portal_mode != 2 {
        return 0;
    }
    let player = op.player;
    if !q.qget(player, real::EVE, qs::JUST_COMPLETED) {
        q.sound(player, SOUND_REFUSE);
        return 0;
    }
    let client = q.players[player].client;
    q.request(Request::InitLevel { client, level: HARROGATH });
    request_save(q, Some(client));
    if !q.players[player].trade_busy {
        q.request(Request::ClearInteraction { client });
        q.players[player].cutscene_pending = true;
        q.send(player, super::ServerMessage::Cinematic(super::s2c::Cinematic { cinematic: 7 }).encode());
        q.qset(player, real::EVE, qs::STEP10);
    }
    0
}

/// Make up to ten quest seed draws for a monster with the zoo flag (byte 2, bit 6). Use row zero on
/// failure and send 0x50 to every player.
pub fn init_zoo(q: &mut Quests, monstats: i32, is_zoo: &dyn Fn(i32) -> bool) {
    let Some(index) = q.find(int::EVE) else { return };
    if q.list[index].sp.a5q6.zoo_rolled {
        return;
    }
    let mut attempt = 0;
    while !q.list[index].sp.a5q6.zoo_rolled && attempt < 10 {
        let row = q.seed.roll_range(1, monstats);
        attempt += 1;
        let data = &mut q.list[index].sp.a5q6;
        data.quest_flags = row;
        if row >= 0 && row < monstats && is_zoo(row) {
            data.zoo_rolled = true;
        }
    }
    let data = &mut q.list[index].sp.a5q6;
    if !data.zoo_rolled {
        data.zoo_rolled = true;
        data.quest_flags = 0;
    }
    for player in q.player_order() {
        send_quest_special(q, index, player);
    }
}

/// Place Tyrael (0x209) in neutral mode five subtiles northwest of the unit. Search with size 5,
/// mask 0x400 and distance 0x13, then spawn with radius 4 and flags 0x42.
pub fn spawn_tyrael(q: &mut Quests, at: Target, seeds: &mut dyn Seeds) {
    let monster = Spawn::MonsterAt { class: TYRAEL, room: at.room, x: at.x - 5, y: at.y - 5, mode: 1, radius: 4, flags: 0x42 };
    let spawn = Spawn::Found { size: 5, mask: 0x400, distance: 0x13, inner: Box::new(monster) };
    // The effect is spent even if the search or the subsequent placement fails.
    if let Some(tyrael) = seeds.spawn(&spawn) {
        q.units.insert(tyrael.unit(), tyrael);
    }
}
