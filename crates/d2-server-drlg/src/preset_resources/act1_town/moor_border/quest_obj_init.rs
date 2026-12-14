//! Initialize Act II and III quest objects and ambient spawns. Record quest changes for the live
//! world and schedule object events relative to the current frame.

use std::io;

use super::room_population::{MONSTER, MoorPopulation, ObjectRow, ObjectSpawn, PopulationHook};

/// Direction offsets for the spawn walk.
const DIRECTION_X: [i32; 8] = [-1, 0, 1, -1, 1, -1, 0, 1];
const DIRECTION_Y: [i32; 8] = [-1, -1, -1, 0, 0, 1, 1, 1];

/// Neutral monster animation mode.
const MODE_NEUTRAL: i32 = 1;

const LEVEL_PALACE_CELLAR_3: u32 = 0x36;
const LEVEL_ARCANE_SANCTUARY: u32 = 0x4a;
const LEVEL_OUTER_STEPPES: u32 = 0x68;

/// Monster class ids spawned by Act II and Act III object init functions.
const CLASS_JERHYN: i32 = 0xc9;
const CLASS_PALACE_GUARD: i32 = 0x14b;
const CLASS_HRATLI: i32 = 0xfd;
const CLASS_NATALYA: i32 = 0x129;
const CLASS_COMPELLING_ORB_MONSTER: i32 = 0x16e;
const CLASS_DARK_WANDERER: i32 = 0x170;
const CLASS_TRAPPED_SOUL_1: i32 = 0x193;
const CLASS_TRAPPED_SOUL_2: i32 = 0x194;
const CLASS_GIDBINN_SERPENT: i32 = 0x197;

/// Quest state shared by population and live quests through `live_quest_view::pull` and `push`. New
/// games start with `not_intro` and `a3q7_spawn_pending` set and other flags and counters cleared.
#[derive(Clone, Debug)]
pub struct Act23QuestView {
    // --- Act II shared game flags ---
    /// Just spoke to Jerhyn.
    pub spoke_to_jerhyn_just_completed: bool,
    /// Just completed Radament's Lair.
    pub radament_just_completed: bool,
    /// Just completed the Arcane Sanctuary.
    pub arcane_just_completed: bool,
    /// Just completed the Seven Tombs.
    pub tombs_just_completed: bool,

    // --- A2Q3 (The Tainted Sun) ---
    pub a2q3_not_intro: bool,
    pub a2q3_state: u8,
    pub a2q3_prev: u8,
    pub a2q3_altar_mode: u8,
    pub a2q3_altar_initialized: bool,
    pub a2q3_altar_guid: u32,
    /// The altar initialized on an active quest. On push, darken the sky and notify the live quest.
    pub a2q3_altar_init_ran: bool,

    // --- A2Q4 (The Arcane Sanctuary / Jerhyn / Harem Blocker) ---
    pub a2q4_should_spawn_jerhyn: bool,
    pub a2q4_jerhyn_ai_active: bool,
    pub a2q4_jerhyn_monster_guid: u32,
    pub a2q4_jerhyn_coords_stored: bool,
    pub a2q4_jerhyn_x: i32,
    pub a2q4_jerhyn_y: i32,
    pub a2q4_summoner_coords: [i32; 2],
    pub a2q4_portal_placed_state: u8,
    pub a2q4_blocker_guid: Option<u32>,
    pub a2q4_portal_state1: u16,
    pub a2q4_portal_state2: u16,
    /// The original Jerhyn may have open conversations when the guard marker loads.
    pub a2q4_busy_jerhyn: Option<u32>,
    pub a2q4_clear_jerhyn: Option<u32>,
    /// Retire the previous Jerhyn unit if it is still live.
    pub a2q4_retire_jerhyn: bool,

    // --- A2Q6 (The Seven Tombs) ---
    pub a2q6_not_intro: bool,
    pub a2q6_state: u8,
    pub a2q6_portal_created: bool,
    pub a2q6_chamber_open: bool,
    pub a2q6_chamber_present: bool,
    pub a2q6_chamber_guid: Option<u32>,
    pub a2q6_chamber_frames: u32,
    pub a2q6_tyrael_present: bool,
    pub a2q6_tyrael_guid: Option<u32>,
    pub a2q6_tyrael_frames: u32,
    pub a2q6_duriel_state: u8,
    pub a2q6_orifice_present: bool,
    pub a2q6_orifice_guid: Option<u32>,
    pub a2q6_state_resume_flag: bool,
    pub a2q6_portal_timer_armed: bool,
    /// The Horadric Orifice armed the one-tick portal timer.
    pub a2q6_portal_timer: bool,

    // --- Act III shared game flags ---
    /// Just spoke to Hratli.
    pub spoke_to_hratli_just_completed: bool,
    /// Just completed The Guardian.
    pub guardian_just_completed: bool,

    // --- A3Q0 (Hratli) ---
    pub a3q0_hratli_spawned: bool,
    pub a3q0_hratli_guid: u32,
    pub a3q0_hratli_alive: bool,
    pub a3q0_hratli_coords_valid: bool,
    pub a3q0_has_hratli_coords: bool,
    pub a3q0_hratli_pos: [i32; 2],
    pub a3q0_hratli_map_ai_set: bool,
    pub a3q0_map_ai_present: bool,
    pub a3q0_map_ai_taken: bool,

    // --- A3Q1 (Lam Esen's Tome) ---
    pub a3q1_not_intro: bool,
    pub a3q1_tome_mode: u8,

    // --- A3Q2 (Khalim's Will: Sewer Stairs & Lever) ---
    pub a3q2_not_intro: bool,
    pub a3q2_sewer_stairs_initialized: bool,
    pub a3q2_sewer_stairs_guid: u32,
    pub a3q2_sewer_stairs_frames: u32,
    pub a3q2_sewer_stairs_mode: u8,

    // --- A3Q3 (Blade of the Old Religion: Gidbinn & Altar) ---
    pub a3q3_not_intro: bool,
    pub a3q3_serpent_location_valid: bool,
    pub a3q3_gidbinn_pos: [i32; 2],
    pub a3q3_serpent_arrived: bool,
    pub a3q3_can_drop_blade: bool,
    pub a3q3_serpent_guid: u32,
    pub a3q3_altar_guid: u32,
    pub a3q3_altar_pos: [i32; 2],
    pub a3q3_altar_frames: u32,
    pub a3q3_quest_stage: u8,

    // --- A3Q5 (Blackened Temple: Mephisto Door & Compelling Orb) ---
    pub a3q5_orb_smashed: bool,
    pub a3q5_orb_monster_spawned: bool,
    pub a3q5_orb_monster_guid: u32,

    // --- A3Q6 (The Guardian: Hell Gate Portal, Mephisto Bridge, Natalya) ---
    pub a3q6_bridge_valid: bool,
    pub a3q6_bridge_guid: u32,
    pub a3q6_bridge_frames: u32,
    pub a3q6_mephisto_approach_mode: u8,
    pub a3q6_bridge2_valid: bool,
    pub a3q6_bridge2_guid: u32,
    pub a3q6_mephisto_anim_mode: u8,
    pub a3q6_natalya_state: u8,
    pub a3q6_natalya_guid: u32,
    pub a3q6_natalya_alive: bool,
    pub a3q6_map_ai_present: bool,
    pub a3q6_map_ai_taken: bool,

    // --- A3Q7 (Dark Wanderer) ---
    pub a3q7_spawn_pending: bool,
    pub a3q7_has_spawn_coords: bool,
    pub a3q7_wanderer_pos: [i32; 2],
}

impl Default for Act23QuestView {
    fn default() -> Self {
        Self {
            spoke_to_jerhyn_just_completed: false,
            radament_just_completed: false,
            arcane_just_completed: false,
            tombs_just_completed: false,
            a2q3_not_intro: true,
            a2q3_state: 0,
            a2q3_prev: 0,
            a2q3_altar_mode: 0,
            a2q3_altar_initialized: false,
            a2q3_altar_guid: 0,
            a2q3_altar_init_ran: false,
            a2q4_should_spawn_jerhyn: false,
            a2q4_jerhyn_ai_active: false,
            a2q4_jerhyn_monster_guid: 0,
            a2q4_jerhyn_coords_stored: false,
            a2q4_jerhyn_x: 0,
            a2q4_jerhyn_y: 0,
            a2q4_summoner_coords: [0, 0],
            a2q4_portal_placed_state: 0,
            a2q4_blocker_guid: None,
            a2q4_portal_state1: 0,
            a2q4_portal_state2: 0,
            a2q4_busy_jerhyn: None,
            a2q4_clear_jerhyn: None,
            a2q4_retire_jerhyn: false,
            a2q6_not_intro: true,
            a2q6_state: 0,
            a2q6_portal_created: false,
            a2q6_chamber_open: false,
            a2q6_chamber_present: false,
            a2q6_chamber_guid: None,
            a2q6_chamber_frames: 0,
            a2q6_tyrael_present: false,
            a2q6_tyrael_guid: None,
            a2q6_tyrael_frames: 0,
            a2q6_duriel_state: 0,
            a2q6_orifice_present: false,
            a2q6_orifice_guid: None,
            a2q6_state_resume_flag: false,
            a2q6_portal_timer_armed: false,
            a2q6_portal_timer: false,
            spoke_to_hratli_just_completed: false,
            guardian_just_completed: false,
            a3q0_hratli_spawned: false,
            a3q0_hratli_guid: 0,
            a3q0_hratli_alive: false,
            a3q0_hratli_coords_valid: false,
            a3q0_has_hratli_coords: false,
            a3q0_hratli_pos: [0, 0],
            a3q0_hratli_map_ai_set: false,
            a3q0_map_ai_present: false,
            a3q0_map_ai_taken: false,
            a3q1_not_intro: true,
            a3q1_tome_mode: 0,
            a3q2_not_intro: true,
            a3q2_sewer_stairs_initialized: false,
            a3q2_sewer_stairs_guid: 0,
            a3q2_sewer_stairs_frames: 0,
            a3q2_sewer_stairs_mode: 0,
            a3q3_not_intro: true,
            a3q3_serpent_location_valid: false,
            a3q3_gidbinn_pos: [0, 0],
            a3q3_serpent_arrived: false,
            a3q3_can_drop_blade: false,
            a3q3_serpent_guid: 0,
            a3q3_altar_guid: 0,
            a3q3_altar_pos: [0, 0],
            a3q3_altar_frames: 0,
            a3q3_quest_stage: 0,
            a3q5_orb_smashed: false,
            a3q5_orb_monster_spawned: false,
            a3q5_orb_monster_guid: 0,
            a3q6_bridge_valid: false,
            a3q6_bridge_guid: 0,
            a3q6_bridge_frames: 0,
            a3q6_mephisto_approach_mode: 0,
            a3q6_bridge2_valid: false,
            a3q6_bridge2_guid: 0,
            a3q6_mephisto_anim_mode: 0,
            a3q6_natalya_state: 0,
            a3q6_natalya_guid: 0,
            a3q6_natalya_alive: false,
            a3q6_map_ai_present: false,
            a3q6_map_ai_taken: false,
            a3q7_spawn_pending: true,
            a3q7_has_spawn_coords: false,
            a3q7_wanderer_pos: [0, 0],
        }
    }
}

/// Convert room origin and size to subtiles at five subtiles per tile.
fn room_subtile_coords(pop: &MoorPopulation<'_>, room: usize) -> ([i32; 2], [i32; 2]) {
    let (origin, size, _) = pop.geometry(room);
    ([origin[0].wrapping_mul(5), origin[1].wrapping_mul(5)], [size[0].wrapping_mul(5), size[1].wrapping_mul(5)])
}

/// Search expanding rings in steps of two for a clear square of side `scan_radius * 2 + 1`. Return
/// the containing room and position, or `None` after the search limit.
pub(crate) fn find_spawnable_location(
    pop: &mut MoorPopulation<'_>,
    room: usize,
    point: [i32; 2],
    scan_radius: u32,
    collision_mask: u16,
    search_iterations: i32,
) -> Option<(usize, [i32; 2])> {
    let half = (scan_radius >> 1) as i32;
    let origin_x = point[0].wrapping_sub(half);
    let origin_y = point[1].wrapping_sub(half);
    let mut cur_x = origin_x;
    let orig_room = room;
    let (mut r_origin, mut r_size) = room_subtile_coords(pop, room);
    let mut radius = 1i32;
    if 1 < search_iterations {
        let mut neg_radius = -1i32;
        let mut room_y_start = r_origin[1];
        let mut cur_room = room;
        loop {
            let mut y_step = neg_radius;
            let mut y_inner = radius;
            if radius > neg_radius {
                loop {
                    let y = y_inner.wrapping_add(origin_y);
                    let mut row_room = Some(cur_room);
                    if y < room_y_start || y >= r_size[1].wrapping_add(room_y_start) {
                        row_room = pop.better(cur_room, [cur_x, y]);
                        y_step = neg_radius;
                        room_y_start = r_origin[1];
                    }
                    if let Some(rr) = row_room {
                        let mut x_step = y_step;
                        if y_step < radius {
                            let mut x = y_step.wrapping_add(origin_x);
                            loop {
                                let (ro, rs) = room_subtile_coords(pop, rr);
                                r_origin = ro;
                                r_size = rs;
                                cur_x = x;
                                // The upper bound deliberately compares y against the right edge.
                                let cand_room = if x < r_origin[0] || y >= r_size[0].wrapping_add(r_origin[0]) {
                                    pop.better(rr, [x, y])
                                } else {
                                    Some(rr)
                                };
                                if let Some(cr) = cand_room {
                                    let vec_size = (scan_radius * 2 + 1) as i32;
                                    let col = pop.check_vector(cr, [x, y], [vec_size, vec_size], collision_mask);
                                    let ux = x as u32;
                                    let uy = y as u32;
                                    let x_lo = r_origin[0] as u32;
                                    let x_hi = r_origin[0].wrapping_add(r_size[0]) as u32;
                                    let y_lo = r_origin[1] as u32;
                                    let y_hi = r_origin[1].wrapping_add(r_size[1]) as u32;
                                    if col == 0 && ux >= x_lo && ux < x_hi && uy >= y_lo && uy < y_hi {
                                        let out = [x.wrapping_add(half), y.wrapping_add(half)];
                                        let final_room = pop.better(orig_room, out);
                                        return final_room.map(|r| (r, out));
                                    }
                                }
                                x_step += 2;
                                x = x.wrapping_add(2);
                                y_step = neg_radius;
                                room_y_start = r_origin[1];
                                cur_room = orig_room;
                                if x_step >= radius {
                                    break;
                                }
                            }
                        }
                    }
                    y_inner -= 2;
                    if y_inner <= y_step {
                        break;
                    }
                }
            }
            radius += 1;
            neg_radius = y_step - 1;
            if radius >= search_iterations {
                break;
            }
        }
    }
    None
}

/// Require a margin of size plus two, then check mask 0xc01 with seven extra cells and 0x3f11 over
/// the footprint.
pub(crate) fn room_check_spawn_collision(
    pop: &mut MoorPopulation<'_>,
    room: usize,
    size_x: i32,
    size_y: i32,
    at: [i32; 2],
) -> bool {
    let (origin, size) = room_subtile_coords(pop, room);
    if size[0] < size_x + 2 || size[1] < size_y + 2 {
        return false;
    }
    let sx = i32::from(at[0] as u16);
    let sy = i32::from(at[1] as u16);
    if sx <= origin[0] + 1
        || sy <= origin[1] + 1
        || sx >= origin[0] - size_x - 2 + size[0]
        || sy >= origin[1] - size_y - 2 + size[1]
    {
        return false;
    }
    if pop.check_vector(room, at, [size_x + 7, size_y + 7], 0xc01) != 0 {
        return false;
    }
    pop.check_vector(room, at, [size_x, size_y], 0x3f11) == 0
}

/// A goo pile gets shrine ID 3 for residues below 333 modulo 1000, otherwise 0.
pub fn goo_pile_shrine(draw: u32) -> i32 {
    if (draw % 1000) < 0x14d { 3 } else { 0 }
}

/// Scale the room area by 30, discarding the low seven bits before multiplication and eight after.
pub fn init_fn46_spawn_target(size_x: i32, size_y: i32) -> i32 {
    ((size_y.wrapping_mul(size_x) >> 7).wrapping_mul(0x1e)) >> 8
}

/// Replace Jerhyn when the palace guard marker initializes.
fn replace_jerhyn(pop: &mut MoorPopulation<'_>, room: usize, mut point: [i32; 2]) -> io::Result<()> {
    let q = &mut pop.quest_view.act23;
    if q.a2q4_jerhyn_ai_active {
        // This attempt only ends the conversations. A later attempt can retire the idle NPC.
        if q.a2q4_busy_jerhyn == Some(q.a2q4_jerhyn_monster_guid) {
            q.a2q4_clear_jerhyn = q.a2q4_busy_jerhyn.take();
            return Ok(());
        }
        q.a2q4_retire_jerhyn = true;
        q.a2q4_jerhyn_ai_active = false;
    }
    if q.a2q4_should_spawn_jerhyn {
        return Ok(());
    }
    let dx = if !q.a2q6_not_intro || q.a2q6_state >= 2 { 0xf } else { -10 };
    point[0] = point[0].wrapping_add(dx);
    point[1] = point[1].wrapping_sub(3);
    let _nearby = pop.better(room, point);
    let found = find_spawnable_location(pop, room, point, 3, 0x100, 100);
    let Some((spawn_room, spawn_pt)) = found else {
        return Ok(());
    };
    let mut spawned = pop.create_monster(spawn_room, None, spawn_pt, CLASS_JERHYN, MODE_NEUTRAL, -1, 0, None)?;
    if spawned.is_none() {
        spawned = pop.create_monster(spawn_room, None, spawn_pt, CLASS_JERHYN, MODE_NEUTRAL, 2, 0, None)?;
    }
    let Some(mon) = spawned else {
        return Ok(());
    };
    pop.units[mon].resurrect = true;
    let q = &mut pop.quest_view.act23;
    q.a2q4_should_spawn_jerhyn = true;
    if !q.a2q4_jerhyn_coords_stored {
        q.a2q4_jerhyn_coords_stored = true;
        q.a2q4_jerhyn_x = spawn_pt[0];
        q.a2q4_jerhyn_y = spawn_pt[1];
    }
    Ok(())
}

/// Checks whether a monster with `guid` (and optional `class`) already exists in this population.
fn has_population_monster(pop: &MoorPopulation<'_>, guid: u32, class: Option<i32>) -> bool {
    guid != 0
        && pop
            .units
            .iter()
            .any(|u| u.kind == MONSTER && u.guid as u32 == guid && class.is_none_or(|c| u.class == c))
}

/// Handle Act II and III object initialization. Return `Ok(false)` for IDs handled elsewhere.
pub(super) fn init_act2_act3_object(
    pop: &mut MoorPopulation<'_>,
    unit: usize,
    row: &ObjectRow,
    created_mode: i32,
    level_id: u32,
    mode: &mut i32,
    state: &mut ObjectSpawn,
) -> io::Result<bool> {
    let room = pop.units[unit].room;
    let pos = pop.units[unit].position;
    let guid = pop.units[unit].guid as u32;

    match row.init {
        // Place Jerhyn near his Act II marker while the quest state permits it.
        18 => {
            let q = &pop.quest_view.act23;
            let eligible = !q.a2q4_should_spawn_jerhyn
                && !q.spoke_to_jerhyn_just_completed
                && !q.arcane_just_completed
                && q.a2q6_not_intro
                && q.a2q6_state < 2;
            if eligible {
                if let Some((spawn_room, spawn_pt)) = find_spawnable_location(pop, room, pos, 2, 0x100, 100) {
                    if let Some(mon) = pop.create_monster(spawn_room, None, spawn_pt, CLASS_JERHYN, MODE_NEUTRAL, -1, 0, None)? {
                        let mon_guid = pop.units[mon].guid as u32;
                        let q = &mut pop.quest_view.act23;
                        q.a2q4_jerhyn_ai_active = true;
                        q.a2q4_jerhyn_monster_guid = mon_guid;
                    }
                }
            }
        }
        // Place the palace guard and check whether Jerhyn needs to move.
        19 => {
            if !pop.quest_view.act23.tombs_just_completed {
                let guard_pos = [pos[0].wrapping_add(1), pos[1]];
                pop.quest_view.act23.a2q4_summoner_coords = guard_pos;
                // The guard stands one subtile east of the marker.
                let _ = pop.create_monster(room, None, guard_pos, CLASS_PALACE_GUARD, MODE_NEUTRAL, -1, 0, None)?;
            }
            // Schedule the next-frame event even when the guard is absent.
            state.events.push((7, 1));
            let q = &pop.quest_view.act23;
            let should_replace = !q.a2q4_should_spawn_jerhyn
                && (q.spoke_to_jerhyn_just_completed
                    || q.radament_just_completed
                    || !q.a2q6_not_intro
                    || q.a2q6_state >= 2);
            if should_replace {
                replace_jerhyn(pop, room, pos)?;
            }
        }
        // Register the Tainted Sun altar and restore its quest mode.
        20 => {
            let q = &mut pop.quest_view.act23;
            q.a2q3_altar_initialized = true;
            q.a2q3_altar_guid = guid;
            if q.a2q3_not_intro {
                q.a2q3_altar_init_ran = true;
            }
            *mode = i32::from(q.a2q3_altar_mode);
            state.do_update = true;
        }
        // Resume the Horadric Orifice without arming a second portal timer.
        21 => {
            let q = &mut pop.quest_view.act23;
            q.a2q6_orifice_present = true;
            q.a2q6_orifice_guid = Some(guid);
            if !q.a2q6_state_resume_flag || q.a2q6_portal_timer_armed {
                if q.a2q6_portal_created {
                    *mode = 2;
                }
            } else if !q.a2q6_portal_created {
                q.a2q6_portal_timer = true;
                q.a2q6_portal_timer_armed = true;
                *mode = 2;
            } else {
                *mode = 2;
            }
        }
        // Track the two ends of the Arcane Sanctuary portal independently.
        29 => {
            let q = &mut pop.quest_view.act23;
            let delay = (row.frame_cnt[1] >> 8).wrapping_add(1);
            if level_id == LEVEL_ARCANE_SANCTUARY {
                *mode = i32::from(q.a2q4_portal_state1);
                state.do_update = true;
                if q.a2q4_portal_state1 == 1 {
                    q.a2q4_portal_state1 = 2;
                    state.events.push((1, delay));
                }
            } else if level_id == LEVEL_PALACE_CELLAR_3 {
                *mode = i32::from(q.a2q4_portal_state2);
                state.do_update = true;
                if q.a2q4_portal_state2 == 1 {
                    q.a2q4_portal_state2 = 2;
                    state.events.push((1, delay));
                }
            }
        }
        // Remove collision once the harem passage opens.
        30 => {
            let q = &mut pop.quest_view.act23;
            *mode = i32::from(q.a2q4_portal_placed_state);
            state.do_update = true;
            q.a2q4_blocker_guid = Some(guid);
            if q.a2q4_portal_placed_state == 2 {
                state.remove_collision = true;
            }
        }
        // These three quest markers require no initialization.
        31 | 32 | 33 => {}
        // Save the chamber's opening animation length and restore its open state.
        37 => {
            let q = &mut pop.quest_view.act23;
            q.a2q6_chamber_present = true;
            q.a2q6_chamber_guid = Some(guid);
            q.a2q6_chamber_frames = row.frame_cnt[1];
            *mode = if !q.a2q6_not_intro || q.a2q6_portal_created || q.a2q6_chamber_open { 2 } else { 0 };
        }
        // Restore Tyrael's door from the Duriel encounter state.
        38 => {
            let q = &mut pop.quest_view.act23;
            q.a2q6_tyrael_present = true;
            q.a2q6_tyrael_guid = Some(guid);
            q.a2q6_tyrael_frames = row.frame_cnt[1];
            *mode = if !q.a2q6_not_intro { 2 } else { i32::from(q.a2q6_duriel_state) };
            state.do_update = true;
        }

        // Restore the mode of Lam Esen's Tome in Act III.
        23 => {
            let q = &pop.quest_view.act23;
            *mode = if !q.a3q1_not_intro { 2 } else { i32::from(q.a3q1_tome_mode) };
            state.do_update = true;
        }
        // Remember the Gidbinn site until the serpent can drop the blade.
        25 => {
            if !pop.quest_view.act23.a3q3_not_intro {
                *mode = 2;
            } else {
                let spawn_serpent = {
                    let q = &mut pop.quest_view.act23;
                    q.a3q3_serpent_location_valid = true;
                    q.a3q3_gidbinn_pos = pos;
                    q.a3q3_serpent_arrived && !q.a3q3_can_drop_blade
                };
                if spawn_serpent {
                    // Enable the drop only after the unique pack spawns.
                    if let Some(serpent) = pop.spawn_unique_pack(room, None, CLASS_GIDBINN_SERPENT, true)? {
                        let serpent_guid = pop.units[serpent].guid as u32;
                        let q = &mut pop.quest_view.act23;
                        q.a3q3_serpent_arrived = false;
                        q.a3q3_can_drop_blade = true;
                        q.a3q3_serpent_guid = serpent_guid;
                    }
                }
            }
        }
        // Draw the goo pile's shrine ID from the control stream.
        27 => {
            let draw = pop.control.draw();
            state.shrine = goo_pile_shrine(draw);
        }
        // Register the Gidbinn altar at the current quest stage.
        39 => {
            let q = &mut pop.quest_view.act23;
            q.a3q3_altar_guid = guid;
            q.a3q3_altar_pos = pos;
            q.a3q3_altar_frames = row.frame_cnt[1];
            *mode = i32::from(q.a3q3_quest_stage);
            // Applying the quest stage requests an update even if the preset already matches.
            state.do_update = true;
        }
        // Restore the sewer stairs and retain their animation length.
        41 => {
            let q = &mut pop.quest_view.act23;
            q.a3q2_sewer_stairs_initialized = true;
            q.a3q2_sewer_stairs_guid = guid;
            q.a3q2_sewer_stairs_frames = row.frame_cnt[1];
            *mode = if !q.a3q2_not_intro { 2 } else { i32::from(q.a3q2_sewer_stairs_mode) };
            state.do_update = true;
        }
        // Set the sewer lever to its used mode outside the active quest.
        42 => {
            if !pop.quest_view.act23.a3q2_not_intro {
                *mode = 2;
            }
        }
        // Keep the Dark Wanderer pending until he spawns seven subtiles east.
        43 => {
            if pop.quest_view.act23.a3q7_spawn_pending {
                let target = [pos[0].wrapping_add(7), pos[1]];
                pop.quest_view.act23.a3q7_wanderer_pos = target;
                if let Some(better) = pop.better(room, target) {
                    if pop.create_monster(better, None, target, CLASS_DARK_WANDERER, MODE_NEUTRAL, -1, 0, None)?.is_some() {
                        pop.quest_view.act23.a3q7_spawn_pending = false;
                    }
                }
            }
            pop.quest_view.act23.a3q7_has_spawn_coords = true;
        }
        // Both Guardian objects request a state update even when they stay neutral.
        // The Hell Gate is already open in the Outer Steppes.
        44 => {
            state.do_update = true;
            if level_id == LEVEL_OUTER_STEPPES {
                *mode = 2;
            } else {
                let q = &mut pop.quest_view.act23;
                q.a3q6_bridge_valid = true;
                q.a3q6_bridge_guid = guid;
                q.a3q6_bridge_frames = row.frame_cnt[1];
                *mode = i32::from(q.a3q6_mephisto_approach_mode);
            }
        }
        // Schedule a bridge update unless the animation has finished.
        45 => {
            state.do_update = true;
            let q = &mut pop.quest_view.act23;
            q.a3q6_bridge2_valid = true;
            q.a3q6_bridge2_guid = guid;
            *mode = i32::from(q.a3q6_mephisto_anim_mode);
            if q.a3q6_mephisto_anim_mode != 2 {
                state.events.push((7, 0x14));
            }
        }
        // Spawn trapped souls around the object. Each step draws a direction and separate x and y
        // distances.
        46 => {
            if created_mode == 0 {
                let (origin, size) = room_subtile_coords(pop, room);
                let mut remaining = init_fn46_spawn_target(size[0], size[1]);
                let mut max_retries = 0xci32;
                while remaining > 0 && max_retries > 0 {
                    max_retries -= 1;
                    let mut cur_x = pop.control.draw_below(size[0].wrapping_sub(4)) as i32 + origin[0];
                    let mut cur_y = pop.control.draw_below(size[1].wrapping_sub(4)) as i32 + origin[1];
                    if !room_check_spawn_collision(pop, room, 3, 3, [cur_x, cur_y]) {
                        continue;
                    }
                    let class = if pop.control.draw() & 1 != 0 { CLASS_TRAPPED_SOUL_2 } else { CLASS_TRAPPED_SOUL_1 };
                    if pop.create_monster(room, None, pos, class, MODE_NEUTRAL, -1, 0, None)?.is_some() {
                        *mode = 2;
                        remaining -= 1;
                    }
                    let mut chain_length = 1i32;
                    let mut spawn_count = 1i32;
                    loop {
                        let half = chain_length >> 1;
                        if half > 0 && pop.control.draw_below(half) != 0 {
                            break;
                        }
                        if spawn_count == 0 {
                            break;
                        }
                        spawn_count = 0;
                        let mut walk_iter = 0i32;
                        let walk_base = remaining.max(4);
                        while walk_iter < walk_base * 3 {
                            let dir = pop.control.draw_below(8) as usize;
                            cur_x = cur_x.wrapping_add((pop.control.draw_below(5) as i32 + 5) * DIRECTION_X[dir] * 2);
                            cur_y = cur_y.wrapping_add((pop.control.draw_below(5) as i32 + 5) * DIRECTION_Y[dir] * 2);
                            if room_check_spawn_collision(pop, room, 3, 3, [cur_x, cur_y]) {
                                spawn_count = 1;
                                break;
                            }
                            walk_iter += 1;
                        }
                        if spawn_count == 0 {
                            // Exhausting the walk retries still consumes one continuation roll
                            // before testing the spawn count.
                            continue;
                        }
                        let class = if pop.control.draw() & 1 != 0 { CLASS_TRAPPED_SOUL_2 } else { CLASS_TRAPPED_SOUL_1 };
                        chain_length += 1;
                        if pop.create_monster(room, None, [cur_x, cur_y], class, MODE_NEUTRAL, -1, 0, None)?.is_some() {
                            *mode = 2;
                            remaining -= 1;
                        }
                    }
                }
            }
        }
        // Skip Hratli's starting position after the conversation or while he is alive.
        49 => {
            let q = &pop.quest_view.act23;
            let already = q.spoke_to_hratli_just_completed
                || (q.a3q0_hratli_spawned && (q.a3q0_hratli_alive || has_population_monster(pop, q.a3q0_hratli_guid, None)));
            if !already {
                if let Some(mon) = pop.create_monster(room, None, pos, CLASS_HRATLI, MODE_NEUTRAL, -1, 0, None)? {
                    let mon_guid = pop.units[mon].guid as u32;
                    let q = &mut pop.quest_view.act23;
                    q.a3q0_hratli_guid = mon_guid;
                    q.a3q0_hratli_spawned = true;
                    q.a3q0_hratli_alive = true;
                }
            }
        }
        // Remember Hratli's destination and reuse a living Hratli when possible.
        50 => {
            pop.quest_view.act23.a3q0_hratli_coords_valid = true;
            pop.quest_view.act23.a3q0_hratli_pos = pos;
            let q = &pop.quest_view.act23;
            if q.spoke_to_hratli_just_completed && !q.a3q0_hratli_map_ai_set {
                let alive = q.a3q0_hratli_spawned && (q.a3q0_hratli_alive || has_population_monster(pop, q.a3q0_hratli_guid, None));
                if alive {
                    pop.quest_view.act23.a3q0_has_hratli_coords = true;
                } else if let Some(mon) = pop.create_monster(room, None, pos, CLASS_HRATLI, MODE_NEUTRAL, -1, 0, None)? {
                    pop.units[mon].resurrect = true;
                    let mon_guid = pop.units[mon].guid as u32;
                    let q = &mut pop.quest_view.act23;
                    q.a3q0_hratli_guid = mon_guid;
                    q.a3q0_hratli_map_ai_set = true;
                    q.a3q0_hratli_alive = true;
                    if q.a3q0_map_ai_present && !q.a3q0_map_ai_taken {
                        q.a3q0_map_ai_taken = true;
                    }
                }
            }
        }
        // Retry Natalya's placement at radius three before giving up.
        52 => {
            let q = &pop.quest_view.act23;
            let skip = q.guardian_just_completed
                || (q.a3q6_natalya_state != 0
                    && (q.a3q6_natalya_alive || has_population_monster(pop, q.a3q6_natalya_guid, Some(CLASS_NATALYA))));
            if !skip {
                let mut mon = pop.create_monster(room, None, pos, CLASS_NATALYA, MODE_NEUTRAL, -1, 0, None)?;
                if mon.is_none() {
                    mon = pop.create_monster(room, None, pos, CLASS_NATALYA, MODE_NEUTRAL, 3, 0, None)?;
                }
                match mon {
                    None => pop.quest_view.act23.a3q6_natalya_state = 0,
                    Some(mon) => {
                        let mon_guid = pop.units[mon].guid as u32;
                        let q = &mut pop.quest_view.act23;
                        q.a3q6_natalya_state = 1;
                        q.a3q6_natalya_guid = mon_guid;
                        q.a3q6_natalya_alive = true;
                        if q.a3q6_map_ai_present && !q.a3q6_map_ai_taken {
                            q.a3q6_map_ai_taken = true;
                        }
                    }
                }
            }
        }
        // Open Mephisto's door when the orb is smashed.
        53 => {
            if pop.quest_view.act23.a3q5_orb_smashed {
                *mode = 2;
            }
        }
        // Restore the Compelling Orb and spawn its monster once.
        60 => {
            if pop.quest_view.act23.a3q5_orb_smashed {
                *mode = 2;
            }
            if !pop.quest_view.act23.a3q5_orb_monster_spawned {
                // The orb monster starts at the object's position and drops no treasure.
                if let Some(mon) = pop.create_monster(room, None, pos, CLASS_COMPELLING_ORB_MONSTER, MODE_NEUTRAL, -1, 0, None)? {
                    let mon_guid = pop.units[mon].guid as u32;
                    pop.hooks.push((mon_guid, PopulationHook::NoTreasure));
                    let q = &mut pop.quest_view.act23;
                    q.a3q5_orb_monster_guid = mon_guid;
                    q.a3q5_orb_monster_spawned = true;
                }
            }
        }
        _ => return Ok(false),
    }

    Ok(true)
}
