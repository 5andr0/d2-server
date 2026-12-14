//! World hooks for quest object events, act travel, NPC introductions, quest log refreshes and
//! level access checks. The world supplies the current monster or object from its unit tables.

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{Args, Quests, Request, Seeds, Spawn, StatusFilter, Target, encode, ev, int, qs, quest_state, real, spoken_bit, unit};
use super::{a1q3, a1q4, a1q5, a1q6, a2q4, a2q6, a3q1, a3q2, a3q5, a3q6, a4q2, a4q3, a5q1, a5q2, a5q3, a5q4, a5q5, a5q6};

/// Zero-based act indices.
pub const ACT_I: u8 = 0;
pub const ACT_II: u8 = 1;
pub const ACT_III: u8 = 2;
pub const ACT_IV: u8 = 3;
pub const ACT_V: u8 = 4;

/// NPC introduction lists for Acts I, II, III and V.
pub const NPCINTRO_ACT1: [i32; 6] = [0x94, 0x9a, 0x96, 0x93, 0x9b, 0x109];
pub const NPCINTRO_ACT2: [i32; 11] = [0xaf, 0xb0, 0xb1, 0xb2, 0xca, 0xc8, 0xd2, 0xc9, 0xc6, 0xc7, 0xf4];
pub const NPCINTRO_ACT3: [i32; 7] = [0xf5, 0xfc, 0xfd, 0xfe, 0xff, 0x108, 0x129];
pub const NPCINTRO_ACT5: [i32; 7] = [0x208, 0x209, 0x1ff, 0x200, 0x201, 0x202, 0x203];

const ROGUE_ENCAMPMENT: i32 = 1;
const LUT_GHOLEIN: i32 = 40;
const DURIELS_LAIR: i32 = 73;
const KURAST_DOCKTOWN: i32 = 75;
const SPIDER_FOREST: i32 = 76;
const DURANCE_OF_HATE_1: i32 = 100;
const DURANCE_OF_HATE_3: i32 = 102;
const CHAOS_SANCTUARY: i32 = 108;
const HARROGATH: i32 = 109;
const ANCIENTS_WAY: i32 = 118;
const ARREAT_SUMMIT: i32 = 120;
const WORLDSTONE_KEEP_1: i32 = 128;
const WORLDSTONE_CHAMBER: i32 = 132;

/// Act travel NPCs in order of appearance, Warriv, Meshif and Tyrael.
const WARRIV_ACT1: i32 = 155;
const MESHIF: i32 = 210;
const TYRAEL: i32 = 367;

/// Khalim's relics and both flails consumed when crossing the Hell Gate.
const KHALIM_PARTS: [u32; 5] = [0x2079_6571, 0x2072_6871, 0x2072_6271, 0x2031_6671, 0x2032_6671];
/// `msf ` (Staff of Kings) and `vip ` (Amulet of the Viper).
const STAFF_PARTS: [u32; 2] = [0x2066_736d, 0x2070_6976];

/// Dispatch event 7 for a quest object. Use its room level or `None` if it has no room.
pub fn object_event(q: &mut Quests, object: Target, level: Option<i32>, seeds: &mut dyn Seeds) {
    match object.class {
        0x1A => a1q4::gibbet_event(q, object, seeds),
        0x7A => a2q4::block_harem_room(q, object, seeds),
        0x83 => {
            let Some(level) = level.filter(|_| object.room.is_some()) else { return };
            if object.mode == 1 {
                q.request(Request::SetMode { unit: object.unit(), mode: 2 });
            }
            match level {
                SPIDER_FOREST => {
                    // A blocked afterglow spends its only attempt here.
                    q.spawn_now(&Spawn::MonsterAtUnit { at: object.unit(), class: 0x12D, mode: 1 }, seeds);
                }
                CHAOS_SANCTUARY => a4q2::spawn_seal_boss(q, object, seeds),
                _ => {}
            }
        }
        0xBD => {
            let level = level.unwrap_or(0);
            if super::act_of_level(level) == ACT_I {
                update_cain_portal_in_town(q, object, level);
            } else if level == HARROGATH || level >= 0x71 {
                a5q3::anya_timer(q, object);
            } else {
                a5q2::prisoner_timer(q, object);
            }
        }
        0x10C => a1q4::drop_shield_rewards(q, object, seeds),
        0x155 => {
            let near = seeds.player_near(object.unit(), 0x12);
            a3q6::mephisto_approach(q, object, near);
        }
        0x16F => {
            if q.find(int::KHALIM).is_some() {
                a3q2::update_sewer_stairs(q);
            }
        }
        0x178 => a4q3::drop_forge_runes(q, object, seeds),
        0x1DA..=0x1DC => a5q5::spawn_ancient_timer(q, object, seeds),
        0x1CD => a5q3::kill_anya_monster_timer(q),
        0x1CB => a5q4::spawn_portal_timer(q, object, seeds),
        0x1CC => a5q3::spawn_frozen_anya(q, object, seeds),
        0x173 => a1q5::trigger_death_effect(q, object, seeds),
        _ => {}
    }
}

/// Advance Cain's cage (0xBD) every 25 frames. In town the walking phase ends when Cain reaches the
/// portal or after six passes. Elsewhere it waits for Tristram initialization.
fn update_cain_portal_in_town(q: &mut Quests, object: Target, level: i32) {
    let Some(index) = q.find(int::CAIN) else { return };
    let unit = object.unit();
    match object.mode {
        // Neutral.
        1 => q.request(Request::SetMode { unit, mode: 2 }),
        // Walk.
        2 => {
            let data = &mut q.list[index].sp.a1q4;
            let open = if level == ROGUE_ENCAMPMENT {
                data.cain_town_walks = data.cain_town_walks.wrapping_add(1);
                if data.cain_town_walks > 5 {
                    data.cain_at_portal = true;
                }
                data.cain_at_portal
            } else {
                data.tristram_initialized
            };
            if open {
                q.request(Request::SetMode { unit, mode: 3 });
            }
        }
        // GetHit.
        3 => q.request(Request::SetMode { unit, mode: 4 }),
        _ => {}
    }
    q.request(Request::SetEvent { unit, event: 7, delay: 0x19 });
}

/// Record the Malus stand as taken and restore its saved mode, using mode 2 before introduction.
/// Without the quest, reapply mode 2 only if already in that mode.
pub fn init_malus(q: &mut Quests, object: Target) {
    let Some(index) = q.find(int::TOOLS) else {
        if object.mode == 2 {
            q.request(Request::SetMode { unit: object.unit(), mode: 2 });
        }
        return;
    };
    let not_intro = q.list[index].not_intro;
    let data: &mut a1q3::Data = &mut q.list[index].sp.a1q3;
    data.malus_taken = 1;
    data.malus_guid = object.guid;
    if !not_intro {
        data.malus_mode = 2;
    }
    let mode = data.malus_mode;
    q.request(Request::SetMode { unit: object.unit(), mode });
}

/// Register the gibbet or reapply mode 2 when the quest is absent and the gibbet is already open.
pub fn init_cain_gibbet(q: &mut Quests, object: Target) {
    if q.find(int::CAIN).is_some() {
        a1q4::init_cain_gibbet(q, object);
    } else if object.mode == 2 {
        q.request(Request::SetMode { unit: object.unit(), mode: 2 });
    }
}

/// Restore the tome shrine's mode or report a missing quest.
pub fn init_lam_esen_tome(q: &mut Quests, object: Target) {
    if q.find(int::LAM_ESEN).is_none() {
        q.note("Objects_InitFn23_LamEsenTome without Lam Esen's Tome (halt)");
        return;
    }
    a3q1::init_object_mode(q, object);
}

/// Read the introduction flag by internal ID, defaulting to true for missing quests.
pub fn check_introduction_flag(q: &Quests, internal: u8) -> bool {
    q.find(internal).is_none_or(|index| q.list[index].not_intro)
}

/// Return the Andariel kill flag for an introduced quest and one otherwise.
pub fn sisters_flag(q: &Quests) -> u32 {
    u32::from(a1q6::andariel_killed(q))
}

/// Check whether Jerhyn should block access.
pub fn should_block_jerhyn(q: &Quests) -> bool {
    a2q4::jerhyn_should_block(q)
}

/// Let the world place Tyrael's pending portal in Duriel's Lair.
pub fn portal_from_duriel(q: &Quests, level: i32) -> bool {
    level == DURIELS_LAIR && a2q6::tyrael_spawn_pending(q)
}

/// A nonzero result blocks the level change. Use the player's room level for `unit_level`.
pub fn special_level_condition(q: &Quests, unit_level: Option<i32>, source: i32, dest: i32) -> u32 {
    match dest {
        DURIELS_LAIR => u32::from(a2q6::is_portal_not_created(q)),
        DURANCE_OF_HATE_1 => a3q6::check_durance_level2(q, unit_level),
        ANCIENTS_WAY | WORLDSTONE_KEEP_1 if source == ARREAT_SUMMIT => u32::from(a5q5::check_quest_not_started(q)),
        WORLDSTONE_CHAMBER => u32::from(a5q6::is_baal_alive(q)),
        _ => 0,
    }
}

/// Track Council spawns only below level ID 0x6C.
pub fn on_unique_monster_spawned(q: &mut Quests, monster: Target, level: Option<i32>) {
    if level.unwrap_or(0) < 0x6C {
        a3q5::track_council(q, monster.guid);
    }
}

/// A preset object's path can arrive before or after its NPC spawns.
pub fn preset_object_load(q: &mut Quests, object: Target, positions: Vec<(i32, i32, i32)>) {
    if object.unit_type != unit::OBJECT || positions.is_empty() {
        return;
    }
    match object.class {
        0x1CB => a5q3::on_town_anya_preset_load(q, positions),
        0x1CD => a5q3::on_rescued_anya_preset_load(q, positions),
        0x21F => a5q1::on_preset_object_load(q, positions),
        _ => {}
    }
}

fn act_list(act: u8) -> &'static [i32] {
    match act {
        ACT_I => &NPCINTRO_ACT1,
        ACT_II => &NPCINTRO_ACT2,
        ACT_III => &NPCINTRO_ACT3,
        ACT_V => &NPCINTRO_ACT5,
        _ => &[],
    }
}

/// Set the second introduction bit for each NPC in the act. Act IV has no list.
pub fn set_act_npc_intro_flags(q: &mut Quests, player: usize, act: u8) {
    for &npc in act_list(act) {
        q.players[player].intro2 |= 1 << spoken_bit(npc);
    }
}

/// Send 0x91 only for a nonempty list of introduced NPCs. Pad the twelve slots with 0xFFFF.
pub fn intro_npc_packet(q: &mut Quests, player: usize, act: u8) {
    let intro2 = q.players[player].intro2;
    let flags: Vec<u16> = act_list(act).iter().filter(|&&npc| intro2 >> spoken_bit(npc) & 1 != 0).map(|&npc| npc as u16).collect();
    if flags.is_empty() {
        return;
    }
    q.send(player, encode(ServerMessage::ActNpcFlags(s2c::ActNpcFlags { act, flags })));
}

/// Update the client act, send the town's introduction list and force Cain's quest progress on
/// arrival in Lut Gholein.
pub fn on_town_entered(q: &mut Quests, player: usize, level: i32) {
    if level > 0 {
        let act = super::act_of_level(level);
        if let Some(slot) = q.acts_loaded.get_mut(usize::from(act)) {
            *slot = true;
        }
        if let Some(p) = q.players.get_mut(player) {
            p.client_act = act;
        }
    }
    match level {
        ROGUE_ENCAMPMENT => intro_npc_packet(q, player, ACT_I),
        LUT_GHOLEIN => {
            intro_npc_packet(q, player, ACT_II);
            a1q4::force_start_quest(q, player);
        }
        KURAST_DOCKTOWN => intro_npc_packet(q, player, ACT_III),
        HARROGATH => intro_npc_packet(q, player, ACT_V),
        _ => {}
    }
}

fn can_go_to_act(q: &mut Quests, player: usize, act: u8) -> bool {
    if q.players[player].cutscene_pending {
        return false;
    }
    q.players[player].cutscene_pending = true;
    q.send(player, vec![0x61, act]);
    true
}

/// Complete the act travel quest through Warriv in Act I, Meshif in Act II or Tyrael in Act IV.
pub fn process_act_transition(q: &mut Quests, player: usize, npc: Target, seeds: &mut dyn Seeds) {
    if npc.unit_type != unit::MONSTER {
        return;
    }
    match npc.class {
        WARRIV_ACT1 => {
            if !q.qget(player, real::ABLE_ACT2, qs::COMPLETED) {
                q.qset(player, real::ABLE_ACT2, qs::COMPLETED);
                q.qset(player, real::ABLE_ACT2, qs::JUST_COMPLETED);
                q.send_quest_info(player);
                can_go_to_act(q, player, 2);
                set_act_npc_intro_flags(q, player, ACT_I);
            }
            if q.qget(player, real::ANDARIEL, qs::JUST_COMPLETED) && q.qget(player, real::ANDARIEL, qs::COMPLETED) {
                let Some(index) = q.find(int::ANDARIEL) else {
                    a1q4::force_start_quest(q, player);
                    return;
                };
                if q.list[index].not_intro && q.list[index].has(ev::LEVEL_CHANGE) {
                    let args = Args { player: Some(player), old: 1, new: 0x28, ..Args::default() };
                    q.call(index, ev::LEVEL_CHANGE, &args, seeds);
                }
            }
            a1q4::force_start_quest(q, player);
        }
        MESHIF => {
            if q.qget(player, real::ABLE_ACT3, qs::COMPLETED) {
                return;
            }
            if !q.qget(player, real::STAFF, qs::COMPLETED) {
                q.qset(player, real::STAFF, qs::COMPLETED);
                q.qset(player, real::STAFF, qs::JUST_COMPLETED);
                let client = q.players[player].client;
                for code in STAFF_PARTS {
                    q.request(Request::RemoveItem { client, code });
                }
            }
            q.qset(player, real::ABLE_ACT3, qs::COMPLETED);
            q.qset(player, real::ABLE_ACT3, qs::JUST_COMPLETED);
            set_act_npc_intro_flags(q, player, ACT_II);
            q.send_quest_info(player);
            can_go_to_act(q, player, 3);
        }
        TYRAEL => {
            if q.qget(player, real::ABLE_ACT5, qs::COMPLETED) || !q.expansion {
                return;
            }
            q.qset(player, real::ABLE_ACT5, qs::COMPLETED);
            q.qset(player, real::ABLE_ACT5, qs::JUST_COMPLETED);
            // Tyrael uses the Act II introduction list. Act IV has no list.
            set_act_npc_intro_flags(q, player, ACT_II);
            q.send_quest_info(player);
            if !q.players[player].cutscene_pending {
                q.players[player].cutscene_pending = true;
                q.send(player, quest_state(0x17, 2, 0, 0));
                q.send(player, vec![0x61, 5]);
            }
        }
        _ => {}
    }
}

/// From Durance level 3, consume Khalim's relics and flails, complete Khalim's Will and grant Act
/// IV access. From other levels open the bridge and gate.
pub fn hell_portal_act_change(q: &mut Quests, player: usize, level: i32) {
    if level != DURANCE_OF_HATE_3 {
        a3q6::open_bridges(q);
        return;
    }
    if q.qget(player, real::ABLE_ACT4, qs::COMPLETED) {
        return;
    }
    if !q.qget(player, real::KHALIM, qs::COMPLETED) {
        q.qset(player, real::KHALIM, qs::COMPLETED);
        q.qset(player, real::KHALIM, qs::JUST_COMPLETED);
        let client = q.players[player].client;
        for code in KHALIM_PARTS {
            if q.players[player].has_item(code) {
                q.request(Request::RemoveItem { client, code });
            }
        }
    }
    q.qset(player, real::ABLE_ACT4, qs::COMPLETED);
    q.qset(player, real::ABLE_ACT4, qs::JUST_COMPLETED);
    set_act_npc_intro_flags(q, player, ACT_III);
    q.send_quest_info(player);
    can_go_to_act(q, player, 4);
}

/// Send record 0x28, optional 0x50 type 1 details (Den count, staff tomb offset or remaining
/// prisoners), then 0x52 for quests with a previous state.
pub fn refresh_quest_data(q: &mut Quests, player: usize) {
    q.send_quest_info(player);
    let mut log = [0u8; 41];
    for index in 0..q.list.len() {
        if q.list[index].prev == 0 {
            continue;
        }
        let real = usize::from(q.list[index].real);
        let state = match q.list[index].status {
            StatusFilter::None => Some(Quests::display_state(&q.list[index], &q.players[player].record)),
            StatusFilter::False => None,
            StatusFilter::Quest => q.quest_status(index, player),
        };
        // Only the first 41 quest IDs have log slots.
        if let (Some(state), Some(slot)) = (state, log.get_mut(real)) {
            *slot = state;
        }
    }
    let mut special = false;
    let mut words = [0u16; 6];
    if log[usize::from(real::DEN)] != 0 {
        if let Some(index) = q.find(int::DEN) {
            special = true;
            words[0] = q.list[index].sp.den_left as u16;
        }
    }
    if log[usize::from(real::RESCUE)] != 0 {
        if let Some(index) = q.find(int::RESCUE) {
            special = true;
            words[2] = a5q2::remaining_prisoners(&q.list[index].sp.a5q2);
        }
    }
    let arcane = q.qget(player, real::ARCANE, qs::COMPLETED) || q.qget(player, real::ARCANE, qs::JUST_COMPLETED);
    let tomb = q.staff_tomb_level.filter(|_| arcane);
    if let Some(tomb) = tomb {
        words[1] = (tomb as i16).wrapping_sub(0x42) as u16;
    }
    if special || tomb.is_some() {
        let payload = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        q.send_quest_special(player, 1, payload);
    }
    q.send(player, encode(ServerMessage::QuestLog(s2c::QuestLog { quests: log.to_vec() })));
}

/// Initialize Tristram, queue Cain for town and reapply his saved start marker. After rescue, place
/// the cage (0xBD, mode 1) at his position.
pub fn initialize_tristram_objects(q: &mut Quests, seeds: &mut dyn Seeds) {
    if begin_tristram_rescue(q) {
        place_town_cain_and_cage(q, seeds);
    }
}

/// Update the rescue flags immediately, even when the town marker is not loaded.
pub(crate) fn begin_tristram_rescue(q: &mut Quests) -> bool {
    let Some(index) = q.find(int::CAIN) else { return false };
    let data = &mut q.list[index].sp.a1q4;
    data.tristram_initialized = true;
    data.pending_cain = true;
    data.cain_spawn_object.is_some()
}

/// The town NPC and cage must be created with a world that can return both GUIDs.
pub(crate) fn place_town_cain_and_cage(q: &mut Quests, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::CAIN) else { return };
    let data = &q.list[index].sp.a1q4;
    let Some(saved) = data.cain_spawn_object else { return };
    let Some(object) = q.unit(unit::OBJECT, saved.guid) else { return };
    a1q4::init_cain_start(q, object, Some(&mut *seeds));
    let data = &q.list[index].sp.a1q4;
    if !data.cain_saved {
        return;
    }
    let cage = Spawn::TownCainCage { cain: data.cain_guid };
    let Some(cage) = q.spawn_now(&cage, seeds) else { return };
    let data = &mut q.list[index].sp.a1q4;
    data.cage_made = true;
    data.cage_guid = cage.guid;
}

/// Keep only the first cell recorded for the freed Cain. Return true when stored.
pub fn store_cain_position(q: &mut Quests, at: (i32, i32)) -> bool {
    let Some(index) = q.find(int::CAIN) else { return false };
    let data = &mut q.list[index].sp.a1q4;
    if data.cain_pos_stored {
        return false;
    }
    data.cain_pos = at;
    data.cain_pos_stored = true;
    true
}

/// Use Cain's own cell until the cage stands, then use the saved cell.
pub fn cain_position(q: &Quests, own: (i32, i32)) -> Option<(i32, i32)> {
    let index = q.find(int::CAIN)?;
    let data = &q.list[index].sp.a1q4;
    Some(if data.cage_spawned { data.cain_pos } else { own })
}

/// Return the target cell until the cage has been placed.
pub fn cain_cage_cell(q: &Quests) -> Option<(i32, i32)> {
    let index = q.find(int::CAIN)?;
    let data = &q.list[index].sp.a1q4;
    (!data.cage_spawned).then_some(data.cain_pos)
}

/// Place the cage (0xBD, mode 1) in the room found for [`cain_cage_cell`]. If no room is available,
/// shift both coordinates by three before retrying.
pub fn spawn_cain_cage(q: &mut Quests, room: Option<u32>, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::CAIN) else { return };
    let data = &mut q.list[index].sp.a1q4;
    if data.cage_spawned {
        return;
    }
    let Some(room) = room else {
        data.cain_pos.0 += 3;
        data.cain_pos.1 += 3;
        return;
    };
    let (x, y) = data.cain_pos;
    data.cage_spawned = true;
    q.spawn(Spawn::Object { class: 0xBD, room: Some(room), x, y, mode: 1 }, seeds);
}

/// Record that Cain reached his portal in town.
pub fn set_tristram_active_flag(q: &mut Quests) {
    if let Some(index) = q.find(int::CAIN) {
        q.list[index].sp.a1q4.cain_at_portal = true;
    }
}

/// Check whether a player has spoken to Cain in Tristram.
pub fn is_tristram_active(q: &Quests) -> bool {
    q.find(int::CAIN).is_some_and(|index| q.list[index].sp.a1q4.left_tristram)
}

/// Return the portal coordinates after cage creation and before Cain reaches the portal in an
/// introduced game. They remain zero because no update sets them.
pub fn cain_portal_coordinates(q: &Quests) -> Option<(i32, i32)> {
    let index = q.find(int::CAIN)?;
    let quest = &q.list[index];
    let data = &quest.sp.a1q4;
    (quest.not_intro && data.cage_made && !data.cain_at_portal).then_some((data.portal_x, data.portal_y))
}
