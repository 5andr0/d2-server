//! Synchronize [`QuestObjectView`] with the live area's quest state. Before each room population
//! pass, [`pull`] copies the fields needed to initialize quest objects. Afterward [`push`] commits
//! changes and schedules any new timers or rescue triggers. Pending Countess chest effects
//! finish once the population pass has installed the live units.
//!
//! The tower tome checks quest introduction. Cairn stones track restoration, attempts and the
//! pending portal. The Inifuss tree records its state and the gibbet arms the rescue.

use crate::{
    egress::frame::Game,
    monster::live::Area,
    preset_resources::act1_town::moor_border::room_population::{QuestObjectView, TownCain},
    quest::{Quests, Request, Target, TimerFn, UnitRef, a1q4, a1q5, acts, int, qs, real, unit},
    world::{act45_live, generated::World, object_effects::QuestWorldSeeds},
};

/// Unit type for quest objects.
const UNIT_OBJECT: u8 = 2;
/// Initializing the gibbet arms the rescue trigger.
const GIBBET_TRIGGER: i32 = 0x3d;

/// The quest data the object init functions read, before a population pass.
pub(crate) fn pull(view: &mut QuestObjectView, quests: &Quests) {
    if let Some(index) = quests.find(int::TOOLS) {
        let quest = &quests.list[index];
        let data = &quest.sp.a1q3;
        view.tools_not_intro = quest.not_intro;
        view.malus_taken = data.malus_taken;
        view.malus_mode = data.malus_mode;
        view.malus_guid = data.malus_guid as i32;
    }
    if let Some(index) = quests.find(int::TOWER) {
        view.tower_not_intro = quests.list[index].not_intro;
    }
    view.town_cain = TownCain::Inactive;
    if let Some(index) = quests.find(int::CAIN) {
        let quest = &quests.list[index];
        let data = &quest.sp.a1q4;
        if data.pending_cain && !data.cain_saved {
            view.town_cain = TownCain::Pending;
        }
        view.cain_not_intro = quest.not_intro;
        view.stones_restore_pending = data.stones_restore_pending;
        view.portal_made = data.portal_made;
        view.portal_timer_armed = data.portal_timer;
        view.portal_guid = data.portal_guid as i32;
        view.stones_solved = data.stones_solved;
        view.objects_activated = data.objects_activated;
        view.portal_spawn_pending = data.portal_spawn_pending;
        view.tree_saved = data.tree_saved;
        view.tree_mode = i32::from(data.stones_state);
        view.gibbet_mode = data.cairn_anim;
        view.gibbet_saved = data.gibbet_saved;
        view.gibbet_guid = data.gibbet_object as i32;
    }
    view.portal_timer = false;
    view.rescue_trigger = None;

    // Act II and III quest object state for room initialization.
    let a = &mut view.act23;
    a.spoke_to_jerhyn_just_completed = quests.game_flag(real::SPOKE_TO_JERHYN, qs::JUST_COMPLETED);
    a.radament_just_completed = quests.game_flag(real::RADAMENT, qs::JUST_COMPLETED);
    a.arcane_just_completed = quests.game_flag(real::ARCANE, qs::JUST_COMPLETED);
    a.tombs_just_completed = quests.game_flag(real::TOMBS, qs::JUST_COMPLETED);
    a.spoke_to_hratli_just_completed = quests.game_flag(real::SPOKE_TO_HRATLI, qs::JUST_COMPLETED);
    a.guardian_just_completed = quests.game_flag(real::GUARDIAN, qs::JUST_COMPLETED);

    if let Some(index) = quests.find(int::TAINTED_SUN) {
        let quest = &quests.list[index];
        a.a2q3_not_intro = quest.not_intro;
        a.a2q3_state = quest.state;
        a.a2q3_prev = quest.prev;
        a.a2q3_altar_mode = quest.sp.sun.viper_mode;
        a.a2q3_altar_initialized = quest.sp.sun.viper_initialized;
        a.a2q3_altar_guid = quest.sp.sun.viper_guid.unwrap_or(0);
    }
    a.a2q3_altar_init_ran = false;

    if let Some(index) = quests.find(int::ARCANE) {
        let data = &quests.list[index].sp.a2q4;
        a.a2q4_should_spawn_jerhyn = data.should_spawn_jerhyn;
        a.a2q4_jerhyn_ai_active = data.jerhyn_ai_active;
        a.a2q4_jerhyn_monster_guid = data.jerhyn_monster_guid.unwrap_or(0);
        a.a2q4_busy_jerhyn = data.jerhyn_monster_guid.filter(|&guid| quests.npc_busy(guid, None));
        a.a2q4_jerhyn_coords_stored = data.jerhyn_coords_stored;
        a.a2q4_jerhyn_x = data.jerhyn_x;
        a.a2q4_jerhyn_y = data.jerhyn_y;
        a.a2q4_summoner_coords = [data.summoner_coords.0, data.summoner_coords.1];
        a.a2q4_portal_placed_state = data.portal_placed_state as u8;
        a.a2q4_blocker_guid = data.blocker_guid;
        a.a2q4_portal_state1 = data.operate_state1 as u16;
        a.a2q4_portal_state2 = data.operate_state2 as u16;
    }
    a.a2q4_clear_jerhyn = None;
    a.a2q4_retire_jerhyn = false;

    if let Some(index) = quests.find(int::TOMBS) {
        let quest = &quests.list[index];
        let data = &quest.sp.a2q6;
        a.a2q6_not_intro = quest.not_intro;
        a.a2q6_state = quest.state;
        a.a2q6_portal_created = data.portal_created;
        a.a2q6_chamber_open = data.field_0d;
        a.a2q6_chamber_present = data.chamber_present;
        a.a2q6_chamber_guid = data.chamber_guid;
        a.a2q6_chamber_frames = data.chamber_frames;
        a.a2q6_tyrael_present = data.tyrael_present;
        a.a2q6_tyrael_guid = data.tyrael_guid;
        a.a2q6_tyrael_frames = data.tyrael_frames;
        a.a2q6_duriel_state = data.duriel_state;
        a.a2q6_orifice_present = data.orifice_present;
        a.a2q6_orifice_guid = data.orifice.map(|t| t.guid);
        a.a2q6_state_resume_flag = data.state_resume_flag;
        a.a2q6_portal_timer_armed = data.portal_timer_armed;
    }
    a.a2q6_portal_timer = false;

    if let Some(index) = quests.find(int::SPOKE_TO_HRATLI) {
        let data = &quests.list[index].sp.a3q0;
        a.a3q0_hratli_spawned = data.hratli_spawned;
        a.a3q0_hratli_guid = data.hratli_guid;
        a.a3q0_hratli_alive = data.hratli_spawned && quests.unit(unit::MONSTER, data.hratli_guid).is_some();
        a.a3q0_hratli_coords_valid = data.hratli_coords_valid;
        a.a3q0_has_hratli_coords = data.has_hratli_coords;
        a.a3q0_hratli_pos = [data.hratli_x, data.hratli_y];
        a.a3q0_hratli_map_ai_set = data.hratli_map_ai_set;
        a.a3q0_map_ai_present = !data.map_ai.positions.is_empty();
        a.a3q0_map_ai_taken = data.map_ai.taken;
    }

    if let Some(index) = quests.find(int::LAM_ESEN) {
        let quest = &quests.list[index];
        a.a3q1_not_intro = quest.not_intro;
        a.a3q1_tome_mode = quest.sp.a3q1.tome_object_mode;
    }

    if let Some(index) = quests.find(int::KHALIM) {
        let quest = &quests.list[index];
        let data = &quest.sp.a3q2;
        a.a3q2_not_intro = quest.not_intro;
        a.a3q2_sewer_stairs_initialized = data.sewer_stairs_initialized;
        a.a3q2_sewer_stairs_guid = data.sewer_stairs_guid;
        a.a3q2_sewer_stairs_frames = data.sewer_stairs_frames;
        a.a3q2_sewer_stairs_mode = data.sewer_stairs_update_mode;
    }

    if let Some(index) = quests.find(int::BLADE) {
        let quest = &quests.list[index];
        let data = &quest.sp.a3q3;
        a.a3q3_not_intro = quest.not_intro;
        a.a3q3_serpent_location_valid = data.serpent_location_valid;
        a.a3q3_gidbinn_pos = [data.gidbinn_x, data.gidbinn_y];
        a.a3q3_serpent_arrived = data.serpent_arrived;
        a.a3q3_can_drop_blade = data.can_drop_blade;
        a.a3q3_serpent_guid = data.serpent_guid;
        a.a3q3_altar_guid = data.serpent_object_guid.unwrap_or(0);
        a.a3q3_altar_pos = [data.altar_x, data.altar_y];
        a.a3q3_altar_frames = data.serpent_object_frames;
        a.a3q3_quest_stage = data.quest_stage;
    }

    if let Some(index) = quests.find(int::TEMPLE) {
        let data = &quests.list[index].sp.a3q5;
        a.a3q5_orb_smashed = data.jerhyn_ai_active;
        a.a3q5_orb_monster_spawned = data.compelling_orb_spawned;
        a.a3q5_orb_monster_guid = data.compelling_orb_guid;
    }

    if let Some(index) = quests.find(int::GUARDIAN) {
        let data = &quests.list[index].sp.a3q6;
        a.a3q6_bridge_valid = data.bridge_valid;
        a.a3q6_bridge_guid = data.bridge_guid;
        a.a3q6_bridge_frames = data.bridge_frames;
        a.a3q6_mephisto_approach_mode = data.mephisto_approach_mode;
        a.a3q6_bridge2_valid = data.bridge2_valid;
        a.a3q6_bridge2_guid = data.bridge2_guid;
        a.a3q6_mephisto_anim_mode = data.mephisto_anim_mode;
        a.a3q6_natalya_state = u8::from(data.natalya_spawned);
        a.a3q6_natalya_guid = data.natalya_guid;
        a.a3q6_natalya_alive = data.natalya_spawned && quests.unit(unit::MONSTER, data.natalya_guid).is_some();
        a.a3q6_map_ai_present = !data.map_ai.positions.is_empty();
        a.a3q6_map_ai_taken = data.map_ai.taken;
    }

    if let Some(index) = quests.find(int::UNKNOWN_DUPLICATE1) {
        let data = &quests.list[index].sp.a3q7;
        a.a3q7_spawn_pending = data.spawn_pending;
        a.a3q7_has_spawn_coords = data.has_spawn_coords;
        a.a3q7_wanderer_pos = [data.x, data.y];
    }
    crate::world::act45_live::pull_act45_view(&mut view.act45, quests);
}

/// Commit Cain quest changes, schedule a one-tick portal timer if stone 0x11 armed it, then apply
/// the gibbet rescue trigger and the Act II and III object changes.
pub(crate) fn push(view: &mut QuestObjectView, quests: &mut Quests) {
    crate::world::act45_live::push_act45_view(&mut view.act45, quests);
    if let Some(index) = quests.find(int::TOOLS) {
        let data = &mut quests.list[index].sp.a1q3;
        data.malus_taken = view.malus_taken;
        data.malus_mode = view.malus_mode;
        data.malus_guid = view.malus_guid as u32;
    }
    if let Some(index) = quests.find(int::TOWER) {
        let data = &mut quests.list[index].sp.a1q5;
        // A pending effect must see each registration in turn once placement is available.
        if !data.reward_distributed || data.death_effect_played {
            for guid in view.countess_new_chests.drain(..) {
                data.register_chest(guid);
            }
        }
    } else {
        view.countess_new_chests.clear();
    }
    if let Some(index) = quests.find(int::CAIN) {
        let data = &mut quests.list[index].sp.a1q4;
        data.stones_restore_pending = view.stones_restore_pending;
        data.portal_guid = view.portal_guid as u32;
        data.portal_timer = view.portal_timer_armed;
        data.portal_spawn_pending = view.portal_spawn_pending;
        data.tree_saved = view.tree_saved;
        data.stones_state = view.tree_mode as u8;
        data.gibbet_saved = view.gibbet_saved;
        if view.gibbet_saved {
            data.gibbet_object = view.gibbet_guid as u32;
        }
        if std::mem::take(&mut view.portal_timer) {
            quests.add_timer(int::CAIN, TimerFn::Quest(a1q4::TIMER_PORTAL), 1);
        }
        if let Some(guid) = view.rescue_trigger.take() {
            let gibbet = Target { guid: guid as u32, class: GIBBET_TRIGGER, unit_type: UNIT_OBJECT, room: None, mode: 0, x: 0, y: 0 };
            a1q4::set_rescue_trigger(quests, gibbet);
        }
    } else {
        view.portal_timer = false;
        view.rescue_trigger = None;
    }

    let a = &mut view.act23;

    // A2Q3 updates the Tainted Sun altar when the Viper Amulet initializes.
    if let Some(index) = quests.find(int::TAINTED_SUN) {
        let sun = &mut quests.list[index].sp.sun;
        sun.viper_initialized = a.a2q3_altar_initialized;
        if a.a2q3_altar_guid != 0 {
            sun.viper_guid = Some(a.a2q3_altar_guid);
        }
        if std::mem::take(&mut a.a2q3_altar_init_ran) {
            // Population already restored the mode and flagged the altar for its first update.
            acts::on_tainted_sun_altar_initialized(quests, index);
        }
    } else {
        a.a2q3_altar_init_ran = false;
    }

    // A2Q4: Jerhyn, Palace Guard, Harem Blocker, Arcane Sanctuary Portal.
    if let Some(index) = quests.find(int::ARCANE) {
        let old_jerhyn = quests.list[index].sp.a2q4.jerhyn_monster_guid;
        let data = &mut quests.list[index].sp.a2q4;
        data.should_spawn_jerhyn = a.a2q4_should_spawn_jerhyn;
        data.jerhyn_ai_active = a.a2q4_jerhyn_ai_active;
        if a.a2q4_jerhyn_monster_guid != 0 {
            data.jerhyn_monster_guid = Some(a.a2q4_jerhyn_monster_guid);
        }
        data.jerhyn_coords_stored = a.a2q4_jerhyn_coords_stored;
        data.jerhyn_x = a.a2q4_jerhyn_x;
        data.jerhyn_y = a.a2q4_jerhyn_y;
        data.summoner_coords = (a.a2q4_summoner_coords[0], a.a2q4_summoner_coords[1]);
        data.blocker_guid = a.a2q4_blocker_guid;
        data.operate_state1 = a.a2q4_portal_state1 as i16;
        data.operate_state2 = a.a2q4_portal_state2 as i16;
        if let Some(guid) = a.a2q4_clear_jerhyn.take() {
            quests.clear_ai_sub(UnitRef { unit_type: unit::MONSTER, guid });
        }
        if std::mem::take(&mut a.a2q4_retire_jerhyn)
            && let Some(guid) = old_jerhyn
        {
            quests.request(Request::RemoveMonsterNow { guid });
        }
    } else {
        a.a2q4_clear_jerhyn = None;
        a.a2q4_retire_jerhyn = false;
    }

    // A2Q6: Horadric Orifice, Chamber, Tyrael's Door.
    if let Some(index) = quests.find(int::TOMBS) {
        let data = &mut quests.list[index].sp.a2q6;
        data.chamber_present = a.a2q6_chamber_present;
        data.chamber_guid = a.a2q6_chamber_guid;
        data.chamber_frames = a.a2q6_chamber_frames;
        data.tyrael_present = a.a2q6_tyrael_present;
        data.tyrael_guid = a.a2q6_tyrael_guid;
        data.tyrael_frames = a.a2q6_tyrael_frames;
        data.orifice_present = a.a2q6_orifice_present;
        if let Some(guid) = a.a2q6_orifice_guid {
            data.orifice = Some(Target { guid, unit_type: UNIT_OBJECT, ..Target::default() });
        }
        data.portal_timer_armed = a.a2q6_portal_timer_armed;
        if std::mem::take(&mut a.a2q6_portal_timer) {
            quests.add_timer(int::TOMBS, TimerFn::Quest(1), 1);
        }
    } else {
        a.a2q6_portal_timer = false;
    }

    // A3Q0: Hratli start/end.
    if let Some(index) = quests.find(int::SPOKE_TO_HRATLI) {
        let data = &mut quests.list[index].sp.a3q0;
        data.hratli_spawned = a.a3q0_hratli_spawned;
        data.hratli_guid = a.a3q0_hratli_guid;
        data.hratli_coords_valid = a.a3q0_hratli_coords_valid;
        data.has_hratli_coords = a.a3q0_has_hratli_coords;
        data.hratli_x = a.a3q0_hratli_pos[0];
        data.hratli_y = a.a3q0_hratli_pos[1];
        data.hratli_map_ai_set = a.a3q0_hratli_map_ai_set;
        data.map_ai.taken = a.a3q0_map_ai_taken;
    }

    // A3Q2: Sewer Stairs.
    if let Some(index) = quests.find(int::KHALIM) {
        let data = &mut quests.list[index].sp.a3q2;
        data.sewer_stairs_initialized = a.a3q2_sewer_stairs_initialized;
        data.sewer_stairs_guid = a.a3q2_sewer_stairs_guid;
        data.sewer_stairs_frames = a.a3q2_sewer_stairs_frames;
    }

    // A3Q3: Gidbinn & Altar.
    if let Some(index) = quests.find(int::BLADE) {
        let data = &mut quests.list[index].sp.a3q3;
        data.serpent_location_valid = a.a3q3_serpent_location_valid;
        data.gidbinn_x = a.a3q3_gidbinn_pos[0];
        data.gidbinn_y = a.a3q3_gidbinn_pos[1];
        data.serpent_arrived = a.a3q3_serpent_arrived;
        data.can_drop_blade = a.a3q3_can_drop_blade;
        data.serpent_guid = a.a3q3_serpent_guid;
        if a.a3q3_altar_guid != 0 {
            data.serpent_object_guid = Some(a.a3q3_altar_guid);
        }
        data.altar_x = a.a3q3_altar_pos[0];
        data.altar_y = a.a3q3_altar_pos[1];
        data.serpent_object_frames = a.a3q3_altar_frames;
    }

    // A3Q5: Compelling Orb monster.
    if let Some(index) = quests.find(int::TEMPLE) {
        let data = &mut quests.list[index].sp.a3q5;
        data.compelling_orb_spawned = a.a3q5_orb_monster_spawned;
        data.compelling_orb_guid = a.a3q5_orb_monster_guid;
    }

    // A3Q6: Hell Gate Portal, Mephisto Bridge, Natalya.
    if let Some(index) = quests.find(int::GUARDIAN) {
        let data = &mut quests.list[index].sp.a3q6;
        data.bridge_valid = a.a3q6_bridge_valid;
        data.bridge_guid = a.a3q6_bridge_guid;
        data.bridge_frames = a.a3q6_bridge_frames;
        data.bridge2_valid = a.a3q6_bridge2_valid;
        data.bridge2_guid = a.a3q6_bridge2_guid;
        data.natalya_spawned = a.a3q6_natalya_state != 0;
        data.natalya_guid = a.a3q6_natalya_guid;
        data.map_ai.taken = a.a3q6_map_ai_taken;
    }

    // A3Q7: Dark Wanderer.
    if let Some(index) = quests.find(int::UNKNOWN_DUPLICATE1) {
        let data = &mut quests.list[index].sp.a3q7;
        data.spawn_pending = a.a3q7_spawn_pending;
        data.has_spawn_coords = a.a3q7_has_spawn_coords;
        data.x = a.a3q7_wanderer_pos[0];
        data.y = a.a3q7_wanderer_pos[1];
    }
}

/// Finish pending chest initializers after restored units and their collision are live.
pub(super) fn finish_countess_chests(world: &mut World<'_>, area: &mut Area, game: &mut Game) {
    let chests = std::mem::take(&mut world.population.quest_view.countess_new_chests);
    if chests.is_empty() {
        return;
    }
    let Some(mut quests) = area.st.quests.take() else { return };
    act45_live::sync_live_quest_units(world, area, &mut quests);
    world.pull_room_seeds(area);
    // Apply just the initializer's effects before the first missile update.
    let start = quests.requests.len();
    let mut seeds = QuestWorldSeeds::new(world, area, game);
    for guid in chests {
        if let Some(chest) = quests.unit(unit::OBJECT, guid) {
            a1q5::init_countess_chest(&mut quests, chest, &mut seeds);
        }
    }
    let linked = seeds.finish(&mut quests);
    let requests = quests.requests.split_off(start);
    area.st.quests = Some(quests);
    world.push_rooms(area);
    act45_live::apply_world_effects(world, area, game, linked, requests);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After introduction, stone 0x11 claims the portal GUID and arms its timer once. Tree
    /// initialization records the tree state.
    #[test]
    fn population_writes_reach_the_quest_control() {
        let mut quests = Quests::new(1, false, 0);
        let cain = quests.find(int::CAIN).expect("A1Q4 allocated");
        quests.list[cain].not_intro = false;
        let mut view = QuestObjectView::default();
        pull(&mut view, &quests);
        assert!(!view.cain_not_intro);
        // What the population's init functions 6, 9 and 13 do on this view.
        view.portal_guid = 77;
        view.portal_timer_armed = true;
        view.portal_timer = true;
        view.tree_saved = true;
        view.tree_mode = 1;
        view.rescue_trigger = Some(91);
        let timers = quests.timers.len();
        push(&mut view, &mut quests);
        let data = &quests.list[cain].sp.a1q4;
        assert_eq!((data.portal_guid, data.portal_timer, data.tree_saved, data.stones_state), (77, true, true, 1));
        assert_eq!((data.rescue_armed, data.gibbet_guid), (true, 91));
        assert_eq!(quests.timers.len(), timers + 1);
        let timer = quests.timers.iter().find(|t| t.callback == TimerFn::Quest(a1q4::TIMER_PORTAL)).expect("portal timer");
        assert_eq!((timer.quest, timer.timeout), (int::CAIN, 1));
        // The next pass sees the armed timer and does not add it again.
        pull(&mut view, &quests);
        assert!(view.portal_timer_armed && !view.portal_timer && view.rescue_trigger.is_none());
        push(&mut view, &mut quests);
        assert_eq!(quests.timers.len(), timers + 1);
    }
}
