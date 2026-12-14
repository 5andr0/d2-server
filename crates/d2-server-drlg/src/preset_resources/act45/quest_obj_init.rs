//! Initialize Act IV and V quest objects as rooms populate. Handlers restore
//! object modes, record spawn points and schedule quest events. The quest
//! snapshot carries these changes back to the live world after the pass.

use std::io;

use crate::{
    preset_resources::act1_town::moor_border::{
        quest_obj_init::find_spawnable_location,
        room_population::{MoorPopulation, ObjectRow, ObjectSpawn, PopulationHook},
    },
    quest_ids::int,
    seed::Seed,
};

/// Neutral animation mode for newly spawned quest monsters.
const MODE_NEUTRAL: i32 = 1;
/// Monster classes for Larzuk, Anya and Nihlathak in town, and captive barbarians.
const CLASS_LARZUK: i32 = 0x1ff;
const CLASS_ANYA_TOWN: i32 = 0x200;
const CLASS_NIHLATHAK_TOWN: i32 = 0x202;
const CLASS_CAGED_BARBARIAN: i32 = 0x216;
/// Superunique index for Nihlathak outside town.
const HC_IDX_NIHLATHAK: i32 = 0x3c;
/// Object classes for the three statues on Arreat Summit.
const STATUE_CLASS_1: i32 = 0x1da;
const STATUE_CLASS_2: i32 = 0x1db;
const STATUE_CLASS_3: i32 = 0x1dc;

/// Act IV and V quest state shared by preset monsters and object initializers 48, 55, 56 and 62 through 79.
/// Room population reads this snapshot before each pass and writes back the changes afterward.
#[derive(Clone, Debug)]
pub struct Act45QuestObjectView {
    // Terror's End (55, 78).
    pub a4q2_present: bool,
    pub a4q2_diablo_spawned: bool,
    pub a4q2_all_seals_activated: bool,
    pub a4q2_waiting_seal_spawn: bool,
    pub a4q2_seal_object: Option<u32>,
    pub a4q2_seals: [bool; 5],
    pub a4q2_seal_kills: i32,
    pub a4q2_last_portal_mode: i32,
    /// Request Diablo's spawn when the room loads with all five seals open and
    /// all three seal bosses dead. The quest update clears the sanctuary before spawning him.
    pub a4q2_trigger_diablo_spawn: bool,

    // Hell's Forge (48).
    pub a4q3_present: bool,
    pub a4q3_not_intro: bool,
    pub a4q3_forge_stage: u16,
    pub a4q3_prev: u8,
    /// Request a forge update unless the previous stage was 0xd, 2 or 3.
    pub a4q3_notify_prev2: bool,

    // Siege on Harrogath (70, 71 and Bloody Foothills catapults and spotters).
    pub a5q1_present: bool,
    pub a5q1_not_intro: bool,
    pub a5q1_larzuk_spawned: bool,
    pub a5q1_larzuk_guid: u32,

    // Rescue on Mount Arreat (62).
    pub a5q2_present: bool,
    pub a5q2_not_intro: bool,
    pub a5q2_state: u8,
    pub a5q2_prev: u8,
    pub a5q2_killed_by_monsters: i32,
    pub a5q2_group_spawned: [bool; 3],
    pub a5q2_barricade_pos: [(i32, i32); 3],
    pub a5q2_total_prisoners: i32,
    pub a5q2_prisoner_guids: [Option<u32>; 15],
    pub a5q2_group_complete: [bool; 3],
    /// Notify stage 1 if the previous stage is zero and monsters have killed fewer than five prisoners.
    pub a5q2_notify_prev1: bool,

    // Prison of Ice and Betrayal of Harrogath (66 through 69, 74).
    pub a5q3_present: bool,
    pub a5q3_not_intro: bool,
    pub a5q3_prev: u8,
    pub a5q3_anya_state: i32,
    pub a5q3_anya_state_extra: i32,
    pub a5q3_preset_guid: u32,
    pub a5q3_preset_loaded: bool,
    pub a5q3_preset_xy: (i32, i32),
    pub a5q3_town_anya_spawned: bool,
    pub a5q3_town_anya_guid: u32,
    pub a5q3_anya_start_object_guid: u32,
    pub a5q3_frozen_object_spawning: bool,
    pub a5q3_nihlathak_object_guid: u32,
    pub a5q3_rescued_anya_alive: bool,
    pub a5q3_rescued_anya_guid: u32,
    pub a5q3_nihlathak_spawned: bool,
    pub a5q3_nihlathak_guid: u32,
    pub a5q3_frozen_preset_guid: u32,
    pub a5q3_run_seq_filter: bool,
    pub a5q3_notify_prev2: bool,
    pub a5q4_present: bool,
    pub a5q4_notified_completion: bool,

    // Rite of Passage (63 through 65, 72, 73, 76).
    pub a5q5_present: bool,
    pub a5q5_statue_guid: [u32; 3],
    pub a5q5_statue_frames: [u32; 3],
    pub a5q5_statue_mode: [u8; 3],
    pub a5q5_altar_guid: u32,
    pub a5q5_altar_mode: u8,
    pub a5q5_quest_completed: bool,
    pub a5q5_ancients_defeated: bool,
    pub a5q5_summit_door_initialized: bool,
    pub a5q5_summit_door_guid: u32,
    pub a5q5_summit_door_mode: u8,

    // Eve of Destruction (75, 77, 79).
    pub a5q6_present: bool,
    pub a5q6_baals_portal_mode: u8,
    pub a5q6_last_portal_mode: u8,
    pub a5q6_zoo_rolled: bool,
    pub a5q6_quest_flags: i32,
    pub a5q6_quest_seed: Seed,
    pub a5q6_broadcast_zoo: bool,
}

impl Default for Act45QuestObjectView {
    /// Initial quest state for a new game.
    fn default() -> Self {
        Self {
            a4q2_present: true,
            a4q2_diablo_spawned: false,
            a4q2_all_seals_activated: false,
            a4q2_waiting_seal_spawn: false,
            a4q2_seal_object: None,
            a4q2_seals: [false; 5],
            a4q2_seal_kills: 0,
            a4q2_last_portal_mode: 0,
            a4q2_trigger_diablo_spawn: false,

            a4q3_present: true,
            a4q3_not_intro: true,
            a4q3_forge_stage: 0,
            a4q3_prev: 0,
            a4q3_notify_prev2: false,

            a5q1_present: true,
            a5q1_not_intro: true,
            a5q1_larzuk_spawned: false,
            a5q1_larzuk_guid: 0,

            a5q2_present: true,
            a5q2_not_intro: true,
            a5q2_state: 0,
            a5q2_prev: 0,
            a5q2_killed_by_monsters: 0,
            a5q2_group_spawned: [false; 3],
            a5q2_barricade_pos: [(0, 0); 3],
            a5q2_total_prisoners: 0,
            a5q2_prisoner_guids: [None; 15],
            a5q2_group_complete: [false; 3],
            a5q2_notify_prev1: false,

            a5q3_present: true,
            a5q3_not_intro: true,
            a5q3_prev: 0,
            a5q3_anya_state: 0,
            a5q3_anya_state_extra: 0,
            a5q3_preset_guid: 0,
            a5q3_preset_loaded: false,
            a5q3_preset_xy: (0, 0),
            a5q3_town_anya_spawned: false,
            a5q3_town_anya_guid: 0,
            a5q3_anya_start_object_guid: 0,
            a5q3_frozen_object_spawning: false,
            a5q3_nihlathak_object_guid: 0,
            a5q3_rescued_anya_alive: false,
            a5q3_rescued_anya_guid: 0,
            a5q3_nihlathak_spawned: false,
            a5q3_nihlathak_guid: 0,
            a5q3_frozen_preset_guid: 0,
            a5q3_run_seq_filter: false,
            a5q3_notify_prev2: false,
            a5q4_present: true,
            a5q4_notified_completion: false,

            a5q5_present: true,
            a5q5_statue_guid: [0; 3],
            a5q5_statue_frames: [0; 3],
            a5q5_statue_mode: [0; 3],
            a5q5_altar_guid: 0,
            a5q5_altar_mode: 0,
            a5q5_quest_completed: false,
            a5q5_ancients_defeated: false,
            a5q5_summit_door_initialized: false,
            a5q5_summit_door_guid: 0,
            a5q5_summit_door_mode: 0,

            a5q6_present: true,
            a5q6_baals_portal_mode: 1,
            a5q6_last_portal_mode: 1,
            a5q6_zoo_rolled: false,
            a5q6_quest_flags: 0,
            a5q6_quest_seed: Seed::from_words(1, 666),
            a5q6_broadcast_zoo: false,
        }
    }
}

/// Statue classes 0x1da through 0x1dc read mode slots 1, 0 and 2, respectively.
fn statue_anim_mode(class: i32, statue_modes: [u8; 3]) -> Option<i32> {
    let slot = match class {
        STATUE_CLASS_1 => 1,
        STATUE_CLASS_2 => 0,
        STATUE_CLASS_3 => 2,
        _ => return None,
    };
    Some(i32::from(statue_modes[slot]))
}

impl MoorPopulation<'_> {
    /// Dispatch quest object initialization by the object's function number.
    pub(crate) fn init_act45_quest_object(
        &mut self,
        unit: usize,
        init_fn: u8,
        row: &ObjectRow,
        mode: &mut i32,
        state: &mut ObjectSpawn,
    ) -> io::Result<()> {
        let u = &self.units[unit];
        let guid = u.guid as u32;
        let class = u.class;
        let room = u.room;
        let pos = u.position;
        let frame_cnt1 = row.frame_cnt[1];

        match init_fn {
            // Restore the forge stage or use mode 3 when the quest is inactive.
            48 => {
                // Both branches request a mode update, even when the forge stays neutral.
                state.do_update = true;
                let v = &mut self.quest_view.act45;
                if !v.a4q3_present || !v.a4q3_not_intro {
                    *mode = 3;
                } else {
                    *mode = i32::from(v.a4q3_forge_stage);
                    if !matches!(v.a4q3_prev, 0xd | 2 | 3) {
                        v.a4q3_notify_prev2 = true;
                    }
                }
            }
            // Register Diablo's spawn point and check for seals cleared before room load.
            55 => {
                let v = &mut self.quest_view.act45;
                if !v.a4q2_present || v.a4q2_diablo_spawned {
                    return Ok(());
                }
                v.a4q2_waiting_seal_spawn = true;
                v.a4q2_seal_object = Some(guid);
                if v.a4q2_seals.iter().all(|&s| s) && v.a4q2_seal_kills == 3 {
                    v.a4q2_all_seals_activated = true;
                    v.a4q2_trigger_diablo_spawn = true;
                }
            }
            // Seals need no initialization.
            56 => {}
            // Populate the next captive group.
            62 => {
                self.init_fn62_caged_wussie(room, pos)?;
            }
            // The initializer selects the registration slot. The statue class selects the
            // animation, which requests a state update even when it stays neutral.
            63..=65 => {
                let v = &mut self.quest_view.act45;
                if v.a5q5_present {
                    let slot = [1, 2, 0][usize::from(init_fn - 63)];
                    v.a5q5_statue_guid[slot] = guid;
                    v.a5q5_statue_frames[slot] = frame_cnt1;
                    if let Some(animation) = statue_anim_mode(class, v.a5q5_statue_mode) {
                        *mode = animation;
                        state.do_update = true;
                    }
                }
            }
            // Register Anya's town location.
            66 => {
                self.init_fn66_drehya_start_in_town(guid, room, pos, state)?;
            }
            // Schedule Anya's frozen object if it is not already spawning.
            67 => {
                let v = &mut self.quest_view.act45;
                if v.a5q3_present && v.a5q3_not_intro {
                    v.a5q3_anya_start_object_guid = guid;
                    if !v.a5q3_frozen_object_spawning {
                        state.events.push((7, 0x19));
                    }
                }
            }
            // Register Nihlathak's town location.
            68 => {
                self.init_fn68_nihlathak_start_in_town(guid, room, pos)?;
            }
            // Handle Nihlathak's spawn outside town.
            69 => {
                self.init_fn69_nihlathak_start_outside_town(room, pos)?;
            }
            // Object initializer 70 has no effect.
            70 => {}
            // Handle Larzuk's standard.
            71 => {
                self.init_fn71_larzuk_standard(room, pos)?;
            }
            // Restore the Ancients' altar mode.
            72 => {
                let v = &mut self.quest_view.act45;
                if v.a5q5_present {
                    v.a5q5_altar_guid = guid;
                    *mode = i32::from(v.a5q5_altar_mode);
                    state.do_update = true;
                }
            }
            // The Ancients' door opens on quest completion.
            73 => {
                let v = &mut self.quest_view.act45;
                if v.a5q5_present {
                    *mode = if v.a5q5_quest_completed { 2 } else { 0 };
                    state.do_update = true;
                }
            }
            // Record frozen Anya and request a stage update if needed.
            74 => {
                let v = &mut self.quest_view.act45;
                if v.a5q3_present {
                    v.a5q3_frozen_preset_guid = guid;
                    if v.a5q3_not_intro && v.a5q3_prev < 2 {
                        v.a5q3_notify_prev2 = true;
                    }
                }
            }
            // Apply Baal's portal mode before advancing it to 2.
            75 => {
                let v = &mut self.quest_view.act45;
                if v.a5q6_present {
                    *mode = i32::from(v.a5q6_baals_portal_mode);
                    v.a5q6_baals_portal_mode = 2;
                }
            }
            // Restore the summit door and handle its first opening.
            76 => {
                let v = &mut self.quest_view.act45;
                if v.a5q5_present {
                    v.a5q5_summit_door_initialized = true;
                    v.a5q5_summit_door_guid = guid;
                    *mode = i32::from(v.a5q5_summit_door_mode);
                    if !v.a5q5_ancients_defeated && v.a5q5_summit_door_mode != 2 {
                        v.a5q5_summit_door_mode = 2;
                        *mode = 1;
                    }
                }
            }
            // Apply the final portal mode before advancing it to 2.
            77 => {
                let v = &mut self.quest_view.act45;
                if v.a5q6_present {
                    *mode = i32::from(v.a5q6_last_portal_mode);
                    v.a5q6_last_portal_mode = 2;
                }
            }
            // The Act IV portal uses mode 1 on first opening and mode 2 afterward.
            78 => {
                let v = &mut self.quest_view.act45;
                if v.a4q2_present {
                    if v.a4q2_last_portal_mode != 2 {
                        v.a4q2_last_portal_mode = 2;
                        *mode = 1;
                    } else {
                        *mode = 2;
                    }
                }
            }
            // Choose the zoo monster for this quest.
            79 => {
                self.init_fn79_zoo();
            }
            _ => {}
        }
        Ok(())
    }

    /// Try up to 25 spawns for five captives at each distinct barricade.
    fn init_fn62_caged_wussie(&mut self, room: usize, pos: [i32; 2]) -> io::Result<()> {
        let group = {
            let v = &mut self.quest_view.act45;
            if !v.a5q2_present || !v.a5q2_not_intro {
                return Ok(());
            }
            if v.a5q2_state < 2 {
                v.a5q2_state = 2;
            }
            if v.a5q2_prev == 0 && v.a5q2_killed_by_monsters < 5 {
                v.a5q2_notify_prev1 = true;
            }
            let Some(group) = v.a5q2_group_spawned.iter().position(|&s| !s) else {
                return Ok(());
            };
            if v.a5q2_barricade_pos[..group].contains(&(pos[0], pos[1])) {
                return Ok(());
            }
            v.a5q2_barricade_pos[group] = (pos[0], pos[1]);
            group
        };

        let mut spawned = 0usize;
        for _ in 0..0x19 {
            let Some(unit) = self.spawn_quest_monster_at_room_pos(room, pos, CLASS_CAGED_BARBARIAN, MODE_NEUTRAL, 5, 0)? else {
                continue;
            };
            self.units[unit].resurrect = true;
            let guid = self.units[unit].guid as u32;
            self.hooks.push((guid, PopulationHook::QuestAttach(i32::from(int::RESCUE))));
            self.quest_view.act45.a5q2_prisoner_guids[group * 5 + spawned] = Some(guid);
            spawned += 1;
            if spawned >= 5 {
                break;
            }
        }
        let v = &mut self.quest_view.act45;
        v.a5q2_total_prisoners += spawned as i32;
        v.a5q2_group_spawned[group] = true;
        v.a5q2_group_complete[group] = false;
        Ok(())
    }

    /// Record the town marker and spawn Anya once when her state reaches 2.
    fn init_fn66_drehya_start_in_town(
        &mut self,
        guid: u32,
        room: usize,
        pos: [i32; 2],
        state: &mut ObjectSpawn,
    ) -> io::Result<()> {
        let should_spawn = {
            let v = &mut self.quest_view.act45;
            if v.a5q3_present {
                v.a5q3_preset_guid = guid;
                v.a5q3_preset_loaded = true;
                v.a5q3_preset_xy = (pos[0], pos[1]);
                if v.a5q3_anya_state == 2 {
                    v.a5q3_run_seq_filter = true;
                    !v.a5q3_town_anya_spawned
                } else {
                    false
                }
            } else {
                false
            }
        };
        if should_spawn
            && let Some(unit) = self.quest_spawn_monster_near_coords(room, pos, true, CLASS_ANYA_TOWN)?
        {
            let v = &mut self.quest_view.act45;
            v.a5q3_town_anya_guid = self.units[unit].guid as u32;
            v.a5q3_town_anya_spawned = true;
        }
        let v = &self.quest_view.act45;
        if v.a5q4_present && v.a5q4_notified_completion {
            state.events.push((7, 0xc));
        }
        Ok(())
    }

    /// Record the town marker and spawn Nihlathak if the quest state permits.
    fn init_fn68_nihlathak_start_in_town(&mut self, guid: u32, room: usize, pos: [i32; 2]) -> io::Result<()> {
        let should_spawn = {
            let v = &mut self.quest_view.act45;
            if !v.a5q3_present {
                return Ok(());
            }
            v.a5q3_nihlathak_object_guid = guid;
            v.a5q3_anya_state_extra == 0 && !v.a5q3_rescued_anya_alive
        };
        if should_spawn
            && let Some(unit) = self.quest_spawn_monster_near_coords(room, pos, true, CLASS_NIHLATHAK_TOWN)?
        {
            let v = &mut self.quest_view.act45;
            v.a5q3_rescued_anya_guid = self.units[unit].guid as u32;
            v.a5q3_rescued_anya_alive = true;
        }
        Ok(())
    }

    /// Spawn Nihlathak once as a superunique outside town.
    fn init_fn69_nihlathak_start_outside_town(&mut self, room: usize, pos: [i32; 2]) -> io::Result<()> {
        {
            let v = &self.quest_view.act45;
            if !v.a5q3_present || v.a5q3_anya_state_extra != 1 || v.a5q3_nihlathak_spawned {
                return Ok(());
            }
        }
        if let Some(unit) = self.spawn_super_unique_by_hc_idx(room, pos, HC_IDX_NIHLATHAK)? {
            let v = &mut self.quest_view.act45;
            v.a5q3_nihlathak_guid = self.units[unit].guid as u32;
            v.a5q3_nihlathak_spawned = true;
        }
        Ok(())
    }

    /// Find a free location near the standard and record Larzuk after a successful spawn.
    fn init_fn71_larzuk_standard(&mut self, room: usize, pos: [i32; 2]) -> io::Result<()> {
        {
            let v = &self.quest_view.act45;
            if !v.a5q1_present || v.a5q1_larzuk_spawned {
                return Ok(());
            }
        }
        let Some((spawn_room, spawn_pos)) = self.quest_npc_location(room, pos) else {
            return Ok(());
        };
        if let Some(unit) = self.spawn_quest_monster_at_room_pos(spawn_room, spawn_pos, CLASS_LARZUK, MODE_NEUTRAL, 5, 0)? {
            self.units[unit].resurrect = true;
            let v = &mut self.quest_view.act45;
            v.a5q1_larzuk_spawned = true;
            v.a5q1_larzuk_guid = self.units[unit].guid as u32;
        }
        Ok(())
    }

    /// Draw up to ten nonzero `MonStats` rows with the quest seed, looking for
    /// the zoo flag (byte 2, bit 6). Use row zero if none qualifies.
    fn init_fn79_zoo(&mut self) {
        if !self.quest_view.act45.a5q6_present || self.quest_view.act45.a5q6_zoo_rolled {
            return;
        }
        let monstats_size = self.monstats_len() as i32;
        if monstats_size <= 1 {
            let v = &mut self.quest_view.act45;
            v.a5q6_zoo_rolled = true;
            v.a5q6_quest_flags = 0;
            v.a5q6_broadcast_zoo = true;
            return;
        }
        let mut attempt = 0;
        let mut rolled_ok = false;
        let mut last_rolled = 0;
        while !rolled_ok && attempt < 10 {
            let rolled = self.quest_view.act45.a5q6_quest_seed.roll_range(1, monstats_size);
            attempt += 1;
            last_rolled = rolled;
            if self.monstats_is_zoo(rolled) {
                rolled_ok = true;
            }
        }
        let v = &mut self.quest_view.act45;
        v.a5q6_zoo_rolled = true;
        v.a5q6_quest_flags = if rolled_ok { last_rolled } else { 0 };
        v.a5q6_broadcast_zoo = true;
    }

    /// Scan from the supplied room for a clear 5-by-5 square. The spawn point
    /// is offset by (+1, +1) from the square's center.
    fn quest_npc_location(&mut self, room: usize, pos: [i32; 2]) -> Option<(usize, [i32; 2])> {
        find_spawnable_location(self, room, pos, 2, 0x100, 100)
    }

    /// Probe diagonally for a point inside the room before searching for a quest NPC site.
    /// Try radii -1 and 5, then up to 20 diagonal offsets with radius 10.
    /// The last attempt uses radius 15 at the original position.
    pub fn quest_spawn_monster_near_coords(
        &mut self,
        room: usize,
        pos: [i32; 2],
        set_resurrect: bool,
        class: i32,
    ) -> io::Result<Option<usize>> {
        let rect = self.room_subtile_rect(room);
        let mut nx = pos[0];
        let mut ny = pos[1];
        let mut placed = false;
        for _ in 0..=0x14 {
            if nx >= rect[0] && ny >= rect[1] && nx < rect[2] - 1 && ny < rect[3] - 1 {
                placed = true;
                break;
            }
            nx = nx.wrapping_add(1);
            ny = ny.wrapping_add(1);
        }
        let probe = if placed { [nx, ny] } else { [pos[1], ny] };
        let (mut cur_room, mut cur_pos) = self.quest_npc_location(room, probe).unwrap_or((room, pos));

        let mut spawned = self.spawn_quest_monster_at_room_pos(cur_room, cur_pos, class, MODE_NEUTRAL, -1, 0)?;
        if spawned.is_none() {
            spawned = self.spawn_quest_monster_at_room_pos(cur_room, cur_pos, class, MODE_NEUTRAL, 5, 0)?;
        }
        if spawned.is_none() {
            for _ in 0..0x14 {
                let next_pt = [cur_pos[0].wrapping_add(1), cur_pos[1].wrapping_add(1)];
                let (cand_room, cand_pt) = match self.better_room_at(cur_room, next_pt) {
                    Some(r) => (r, next_pt),
                    None => (room, pos),
                };
                let (r, p) = self.quest_npc_location(cand_room, cand_pt).unwrap_or((room, pos));
                cur_room = r;
                cur_pos = p;
                spawned = self.spawn_quest_monster_at_room_pos(cur_room, cur_pos, class, MODE_NEUTRAL, 10, 0)?;
                if spawned.is_some() {
                    break;
                }
            }
        }
        if spawned.is_none() {
            spawned = self.spawn_quest_monster_at_room_pos(room, pos, class, MODE_NEUTRAL, 0xf, 0)?;
        }
        if let Some(u) = spawned
            && set_resurrect
        {
            self.units[u].resurrect = true;
        }
        Ok(spawned)
    }
}
