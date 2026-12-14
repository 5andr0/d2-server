//! Connect Act IV and V quest callbacks to live rooms, units and clients. [`Act45QuestObjectView`]
//! carries state through room population. Dialogue and timers use the live world for immediate
//! spawns.
//!
//! Act IV covers Izual's spirit, the five seals and three bosses that precede Diablo, the timed
//! exit after his defeat, Hellforge drops and travel to Harrogath.
//!
//! Act V covers Shenk and Larzuk, prison barricades (0x1B2) and captives (0x216), Anya's rescue and
//! temple portal, the Ancients' statues (63..=65), altar (72) and doors (73 and 76), and Baal's
//! rewards and portals. Command 0x40 refreshes quest data for either act.

use std::io;

use crate::egress::frame::Game;

use crate::{
    item::{pickup::Inventory, stats::equipped_weapon, tables::ItemTables, trade::quest_item_candidates},
    monster::{
        ai::{UNIT_MONSTER, UNIT_PLAYER},
        live::{Area, combat::missile_extra::MissilePortal, stat},
    },
    path::{CollisionMap, RoomId},
    preset_resources::act45::{NIHILATHAKS_TEMPLE, quest_obj_init::Act45QuestObjectView},
    quest::{
        ModeFilter, PortalReturn, QuestItem, Quests, Request, Spawn, Target, UnitRef, a1q4, a4q2, a4q3, a5q2, a5q3,
        act_of_level, hooks as qhooks, int, session::take_requests, unit as qunit,
    },
    world::{
        free_coords,
        generated::World,
        host,
        object_effects::{QuestWorldSeeds, apply_quest_object_request},
        object_ops::collision_distance,
        portal::{PLAYER_SIZE, RED_PORTAL, TOWN_PORTAL, WorldObject},
    },
};

const HARROGATH: i32 = 0x6d;

/// Copy quest state into [`Act45QuestObjectView`] before populating new rooms.
pub(crate) fn pull_act45_view(view: &mut Act45QuestObjectView, quests: &Quests) {
    // A4Q2 Terror's End
    view.a4q2_all_seals_activated = a4q2::all_seals_activated(quests);
    if let Some(i) = quests.find(int::TERRORS_END) {
        let sp = &quests.list[i].sp;
        view.a4q2_present = true;
        view.a4q2_diablo_spawned = sp.a4q2.diablo_spawned;
        view.a4q2_waiting_seal_spawn = sp.waiting_seal_spawn;
        view.a4q2_seal_object = sp.a4q2.seal_object;
        view.a4q2_seals = sp.seals;
        view.a4q2_seal_kills = sp.seal_kills;
        view.a4q2_last_portal_mode = sp.a4q2.last_portal_mode;
    } else {
        view.a4q2_present = false;
    }
    view.a4q2_trigger_diablo_spawn = false;

    // A4Q3 Hell's Forge
    if let Some(i) = quests.find(int::FORGE) {
        let q = &quests.list[i];
        view.a4q3_present = true;
        view.a4q3_not_intro = q.not_intro;
        view.a4q3_forge_stage = q.sp.a4q3.forge_stage;
        view.a4q3_prev = q.prev;
    } else {
        view.a4q3_present = false;
    }
    view.a4q3_notify_prev2 = false;

    // A5Q1 Siege on Harrogath
    view.a5q1_not_intro = qhooks::check_introduction_flag(quests, int::SIEGE);
    if let Some(i) = quests.find(int::SIEGE) {
        let d = &quests.list[i].sp.a5q1;
        view.a5q1_present = true;
        view.a5q1_larzuk_spawned = d.larzuk_spawned;
        view.a5q1_larzuk_guid = d.larzuk_guid;
    } else {
        view.a5q1_present = false;
    }

    // A5Q2 Rescue on Mount Arreat
    view.a5q2_not_intro = qhooks::check_introduction_flag(quests, int::RESCUE);
    if let Some(i) = quests.find(int::RESCUE) {
        let q = &quests.list[i];
        let d = &q.sp.a5q2;
        view.a5q2_present = true;
        view.a5q2_state = q.state;
        view.a5q2_prev = q.prev;
        view.a5q2_killed_by_monsters = d.killed_by_monsters;
        view.a5q2_group_spawned = d.group_spawned;
        view.a5q2_barricade_pos = d.barricade_pos;
        view.a5q2_total_prisoners = d.total_prisoners;
        view.a5q2_prisoner_guids = d.prisoner_guids;
        view.a5q2_group_complete = d.group_complete;
    } else {
        view.a5q2_present = false;
    }
    view.a5q2_notify_prev1 = false;

    // A5Q3 Prison of Ice & A5Q4 Betrayal of Harrogath
    if let Some(i) = quests.find(int::PRISON_OF_ICE) {
        let q = &quests.list[i];
        let d = &q.sp.a5q3;
        view.a5q3_present = true;
        view.a5q3_not_intro = q.not_intro;
        view.a5q3_prev = q.prev;
        view.a5q3_anya_state = d.anya_state;
        view.a5q3_anya_state_extra = d.anya_state_extra;
        view.a5q3_preset_guid = d.preset_guid;
        view.a5q3_preset_loaded = d.preset_loaded;
        view.a5q3_preset_xy = d.preset_xy;
        view.a5q3_town_anya_spawned = d.town_anya_spawned;
        view.a5q3_town_anya_guid = d.town_anya_guid;
        view.a5q3_anya_start_object_guid = d.anya_start_object_guid;
        view.a5q3_frozen_object_spawning = d.frozen_object_spawning;
        view.a5q3_nihlathak_object_guid = d.nihlathak_object_guid;
        view.a5q3_rescued_anya_alive = d.rescued_anya_alive;
        view.a5q3_rescued_anya_guid = d.rescued_anya_guid;
        view.a5q3_nihlathak_spawned = d.nihlathak_spawned;
        view.a5q3_nihlathak_guid = d.nihlathak_guid;
        view.a5q3_frozen_preset_guid = d.frozen_preset_guid;
    } else {
        view.a5q3_present = false;
    }
    view.a5q3_run_seq_filter = false;
    view.a5q3_notify_prev2 = false;

    if let Some(i) = quests.find(int::BETRAYAL) {
        view.a5q4_present = true;
        view.a5q4_notified_completion = quests.list[i].sp.a5q4.notified_completion;
    } else {
        view.a5q4_present = false;
    }

    // A5Q5 Rite of Passage
    if let Some(i) = quests.find(int::RITE) {
        let d = &quests.list[i].sp.a5q5;
        view.a5q5_present = true;
        view.a5q5_statue_guid = d.statue_guid;
        view.a5q5_statue_frames = d.statue_frames;
        view.a5q5_statue_mode = d.statue_mode;
        view.a5q5_altar_guid = d.altar_guid;
        view.a5q5_altar_mode = d.altar_mode;
        view.a5q5_quest_completed = d.quest_completed;
        view.a5q5_ancients_defeated = d.ancients_defeated;
        view.a5q5_summit_door_initialized = d.summit_door_initialized;
        view.a5q5_summit_door_guid = d.summit_door_guid;
        view.a5q5_summit_door_mode = d.summit_door_mode;
    } else {
        view.a5q5_present = false;
    }

    // A5Q6 Eve of Destruction
    if let Some(i) = quests.find(int::EVE) {
        let d = &quests.list[i].sp.a5q6;
        view.a5q6_present = true;
        view.a5q6_baals_portal_mode = d.baals_portal_mode;
        view.a5q6_last_portal_mode = d.last_portal_mode;
        view.a5q6_zoo_rolled = d.zoo_rolled;
        view.a5q6_quest_flags = d.quest_flags;
        view.a5q6_quest_seed = quests.seed.clone();
    } else {
        view.a5q6_present = false;
    }
    view.a5q6_broadcast_zoo = false;
}

/// Apply changes from [`Act45QuestObjectView`] after room population, including deferred timers and
/// notifications.
pub(crate) fn push_act45_view(view: &mut Act45QuestObjectView, quests: &mut Quests) {
    // A4Q2 Terror's End
    if let Some(i) = quests.find(int::TERRORS_END) {
        let sp = &mut quests.list[i].sp;
        sp.waiting_seal_spawn = view.a4q2_waiting_seal_spawn;
        sp.a4q2.seal_object = view.a4q2_seal_object;
        sp.a4q2.last_portal_mode = view.a4q2_last_portal_mode;
        if std::mem::take(&mut view.a4q2_trigger_diablo_spawn) {
            a4q2::activate_all_seals_kill_chaos(quests, i);
            a4q2::start_diablo_spawn(quests, i);
        }
    }

    // A4Q3 Hell's Forge
    if let Some(i) = quests.find(int::FORGE)
        && std::mem::take(&mut view.a4q3_notify_prev2)
    {
        quests.list[i].packet_flags = 0;
        quests.notify_with(i, 2, a4q3::notify_player);
    }

    // A5Q1 Siege on Harrogath
    if let Some(i) = quests.find(int::SIEGE) {
        let d = &mut quests.list[i].sp.a5q1;
        if view.a5q1_larzuk_spawned && !d.larzuk_spawned {
            let unit = UnitRef { unit_type: qunit::MONSTER, guid: view.a5q1_larzuk_guid };
            d.map_ai.transfer(unit, &mut quests.requests);
        }
        d.larzuk_spawned = view.a5q1_larzuk_spawned;
        d.larzuk_guid = view.a5q1_larzuk_guid;
    }

    // A5Q2 Rescue on Mount Arreat
    if let Some(i) = quests.find(int::RESCUE) {
        quests.list[i].state = view.a5q2_state;
        // The opening update precedes the first spawn attempt. Only later updates
        // should reflect a cage where fewer than five prisoners could be placed.
        if std::mem::take(&mut view.a5q2_notify_prev1) {
            quests.notify_with(i, 1, a5q2::notify_player);
        }
        let d = &mut quests.list[i].sp.a5q2;
        d.group_spawned = view.a5q2_group_spawned;
        d.barricade_pos = view.a5q2_barricade_pos;
        d.total_prisoners = view.a5q2_total_prisoners;
        d.prisoner_guids = view.a5q2_prisoner_guids;
        d.group_complete = view.a5q2_group_complete;
    }

    // A5Q3 Prison of Ice
    if let Some(i) = quests.find(int::PRISON_OF_ICE) {
        let d = &mut quests.list[i].sp.a5q3;
        d.preset_guid = view.a5q3_preset_guid;
        d.preset_loaded = view.a5q3_preset_loaded;
        d.preset_xy = view.a5q3_preset_xy;
        if view.a5q3_town_anya_spawned && !d.town_anya_spawned {
            let unit = UnitRef { unit_type: qunit::MONSTER, guid: view.a5q3_town_anya_guid };
            d.map_ai.transfer(unit, &mut quests.requests);
        }
        if view.a5q3_rescued_anya_alive && !d.rescued_anya_alive {
            let unit = UnitRef { unit_type: qunit::MONSTER, guid: view.a5q3_rescued_anya_guid };
            d.rescued_map_ai.transfer(unit, &mut quests.requests);
        }
        d.town_anya_spawned = view.a5q3_town_anya_spawned;
        d.town_anya_guid = view.a5q3_town_anya_guid;
        d.anya_start_object_guid = view.a5q3_anya_start_object_guid;
        d.nihlathak_object_guid = view.a5q3_nihlathak_object_guid;
        d.rescued_anya_alive = view.a5q3_rescued_anya_alive;
        d.rescued_anya_guid = view.a5q3_rescued_anya_guid;
        d.nihlathak_spawned = view.a5q3_nihlathak_spawned;
        d.nihlathak_guid = view.a5q3_nihlathak_guid;
        d.frozen_preset_guid = view.a5q3_frozen_preset_guid;
        if std::mem::take(&mut view.a5q3_run_seq_filter) {
            quests.sequence_filter(i);
        }
        if std::mem::take(&mut view.a5q3_notify_prev2) {
            quests.notify_with(i, 2, a5q3::notify_player);
        }
    }

    // A5Q5 Rite of Passage
    if let Some(i) = quests.find(int::RITE) {
        let d = &mut quests.list[i].sp.a5q5;
        d.statue_guid = view.a5q5_statue_guid;
        d.statue_frames = view.a5q5_statue_frames;
        d.altar_guid = view.a5q5_altar_guid;
        d.summit_door_initialized = view.a5q5_summit_door_initialized;
        d.summit_door_guid = view.a5q5_summit_door_guid;
        d.summit_door_mode = view.a5q5_summit_door_mode;
    }

    // A5Q6 Eve of Destruction
    if let Some(i) = quests.find(int::EVE) {
        let d = &mut quests.list[i].sp.a5q6;
        d.baals_portal_mode = view.a5q6_baals_portal_mode;
        d.last_portal_mode = view.a5q6_last_portal_mode;
        d.zoo_rolled = view.a5q6_zoo_rolled;
        d.quest_flags = view.a5q6_quest_flags;
        if std::mem::take(&mut view.a5q6_broadcast_zoo) {
            quests.seed = view.a5q6_quest_seed.clone();
            let flags = (view.a5q6_quest_flags as u16).to_le_bytes().to_vec();
            for player in quests.player_order() {
                quests.send_quest_special(player, u16::from(int::EVE), flags.clone());
            }
        }
    }
}

/// Synchronize loaded act rooms (`room_levels`, `adjacent_rooms`) and live world objects/monsters
/// (`quests.units`) into `Quests` without touching `quests.players` (safe to call in `prepare`
/// before `sync_players_in` runs).
pub(crate) fn sync_live_quest_units(world: &World<'_>, area: &Area, quests: &mut Quests) {
    let act = act_of_level(world.town_level) as usize;
    if act < quests.acts_loaded.len() {
        quests.acts_loaded[act] = true;
    }
    let first_global = world.global_room(0) as u32;
    let needs_rooms = world.rooms.first().is_some_and(|r| {
        quests.room_levels.get(&first_global).copied() != Some(r.level)
            || !quests.adjacent_rooms.contains_key(&first_global)
    });
    if needs_rooms {
        for (room, entry) in world.rooms.iter().enumerate() {
            let r = world.global_room(room) as u32;
            quests.room_levels.insert(r, entry.level);
            let near: Vec<u32> = world.near(room).iter().map(|&n| world.global_room(n) as u32).collect();
            quests.adjacent_rooms.insert(r, near);
        }
    }
    // A stone can leave the live unit table between timer ticks. Only the current Act I
    // objects below may supply the armed timer's stone.
    if act == usize::from(qhooks::ACT_I)
        && let Some(index) = quests.find(int::CAIN)
        && quests.list[index].sp.a1q4.portal_timer
    {
        let guid = quests.list[index].sp.a1q4.portal_guid;
        quests.units.remove(&UnitRef { unit_type: qunit::OBJECT, guid });
    }
    for obj in &world.objects {
        let target = Target {
            guid: obj.guid,
            class: obj.class,
            unit_type: qunit::OBJECT,
            room: Some(world.global_room(obj.room) as u32),
            mode: obj.mode,
            x: obj.position[0],
            y: obj.position[1],
        };
        quests.units.insert(target.unit(), target);
    }
    for u in &area.st.units {
        if u.kind == UNIT_MONSTER {
            let target = Target {
                guid: u.guid,
                class: u.class_id,
                unit_type: qunit::MONSTER,
                room: u.room,
                mode: u.mode as u8,
                x: u.pos.0,
                y: u.pos.1,
            };
            quests.units.insert(target.unit(), target);
        }
    }
}

/// Run preset hooks after the new objects and the NPCs created by their initializers
/// are visible in the quest unit table.
pub(crate) fn load_preset_map_ai(world: &mut World<'_>, quests: &mut Quests) {
    for (guid, positions) in world.population.object_map_ai.drain(..) {
        if let Some(object) = quests.unit(qunit::OBJECT, guid) {
            qhooks::preset_object_load(quests, object, positions);
        }
    }
}

/// Quest items visible to live callbacks, including the final player-left broadcast.
pub(crate) fn live_quest_items(tables: &ItemTables, inventory: &Inventory, difficulty: u8) -> Vec<QuestItem> {
    quest_item_candidates(tables, inventory, difficulty)
        .filter_map(|(_, item)| {
            let row = tables.item(item.class_id)?;
            row.quest().then_some(QuestItem { guid: item.guid, code: row.code(), quest: row.quest_id() })
        })
        .collect()
}

/// Refresh world units, room adjacency, inventory and player levels before running callbacks,
/// timers or object interactions.
pub(crate) fn sync_live_quest_state(world: &World<'_>, area: &Area, quests: &mut Quests) {
    let act = act_of_level(world.town_level) as usize;
    sync_live_quest_units(world, area, quests);

    // Refresh player positions, levels, acts and equipped weapon codes.
    for p in &mut quests.players {
        if p.left {
            continue;
        }
        if let Some(u) = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(p.client)) {
            p.x = u.pos.0;
            p.y = u.pos.1;
            p.room = u.room;
            if let Some(local) = u.room.and_then(|r| world.local_room(r as usize))
                && let Some(entry) = world.rooms.get(local)
            {
                p.level = Some(entry.level);
                p.client_act = act as u8;
            }
            let lvl = u.stat(stat::LEVEL);
            if lvl > 0 {
                p.char_level = lvl;
            }
        }
        // Dialogue and quest log commands can arrive between inventory changes and the next frame.
        if let Some(loot) = area.st.loot.as_ref()
            && let Some(inv) = loot.inventories.iter().find(|inv| inv.client == p.client)
        {
            p.weapon = equipped_weapon(&loot.data.tables, &inv.items, inv.primary_weapon).map_or(0, |item| item.code);
            p.items = live_quest_items(&loot.data.tables, inv, area.st.rules.difficulty);
        } else {
            p.weapon = 0;
        }
    }
}

/// Register freshly spawned population monsters & their `MonsterTraits` (including UMods,
/// `boss_no`, and `PopulationHook::QuestAttach`) into `area` and `quests`.
fn register_world_spawns(
    world: &mut World<'_>,
    area: &mut Area,
    game: &Game,
    spawns: &mut [crate::monster::live::SpawnSpec],
    pending_attachments: &mut Vec<(u32, i32)>,
) {
    let base = world.room_base as u32;
    for spawn in spawns.iter_mut() {
        spawn.room += base;
        if let Some(class) = spawn.class
            && let Ok(Some(rules)) = world.rules_for_new_class(class)
        {
            area.add_class_if_missing(rules);
        }
    }
    let player_count = game.clients.len().max(1);
    area.add_spawns(game, spawns, player_count);
    let traits = std::mem::take(&mut world.spawn_traits);
    if area.st.quests.is_none() {
        for t in &traits {
            for hook in &t.hooks {
                if let crate::preset_resources::act1_town::moor_border::room_population::PopulationHook::QuestAttach(q) = *hook {
                    pending_attachments.push((t.guid, q));
                }
            }
        }
    }
    area.apply_monster_traits(&traits);
}

/// Create a red portal at the missile's cell, link it to `level` and update the room's portal flag.
/// Return both ends.
pub(crate) fn open_missile_portal(world: &mut World<'_>, area: &mut Area, game: &mut Game, missile: MissilePortal) -> Option<(u32, u32)> {
    let local = world.local_room(missile.room)?;
    let at = [missile.at.0, missile.at.1];
    let (base, count) = (world.room_base, world.rooms.len());
    let act = act_of_level(world.town_level);
    let mut spawns = Vec::new();
    let paired = area
        .map_mut()
        .with_act_slice(base, count, act, |map| world.spawn_portal_from(map, local, at, missile.level, RED_PORTAL, false, &mut spawns))
        .ok()
        .flatten();
    // A linked pair holds both ends. The stones clear the source even if linking failed.
    if missile.release_room || paired.is_some() {
        world.portal_hold[local] = !missile.release_room;
    }
    let mut pending = Vec::new();
    if !spawns.is_empty() {
        register_world_spawns(world, area, game, &mut spawns, &mut pending);
    }
    if let Some(q) = area.quests_mut() {
        for (guid, quest_id) in pending {
            if let Ok(id) = u8::try_from(quest_id) {
                q.attach(guid, id);
            }
        }
    }
    let (portal, pair) = paired?;
    host::link_objects(world, game, &[portal, pair]);
    Some((portal, pair))
}

/// Spawn monsters, objects and portals synchronously, including requests that first search for
/// a clear location.
pub(crate) fn spawn_world_unit(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    spawn: &Spawn,
    linked_objects: &mut Vec<u32>,
    pending_attachments: &mut Vec<(u32, i32)>,
) -> Option<Target> {
    spawn_with_portal_return(world, area, game, spawn, PortalReturn::Standard, linked_objects, pending_attachments)
}

pub(super) fn spawn_with_portal_return(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    spawn: &Spawn,
    placement: PortalReturn,
    linked_objects: &mut Vec<u32>,
    pending_attachments: &mut Vec<(u32, i32)>,
) -> Option<Target> {
    let base = world.room_base;
    let count = world.rooms.len();
    let act = act_of_level(world.town_level);
    match spawn {
        Spawn::TownCain { marker } => {
            let object = world.object(*marker)?;
            let (room, at) = (object.room, object.position);
            world.pull_room_seeds(area);
            let (guid, mut spawns) = area
                .map_mut()
                .with_act_slice(base, count, act, |map| world.spawn_town_cain(map, room, at))
                .ok()?;
            // Even unsuccessful monster placement consumes room seed draws.
            world.push_rooms(area);
            let guid = guid?;
            register_world_spawns(world, area, game, &mut spawns, pending_attachments);
            area.initialize_town_cain(guid)
        }
        Spawn::TownCainCage { cain } => {
            let id = area.with_ctx(|ctx| ctx.find_monster(*cain))?;
            let u = &area.st.units[id as usize];
            let (x, y) = u.pos;
            let room = area.st.map.find_better_nearby_room(Some(u.room? as usize), x, y)?;
            let cage = Spawn::Object { class: 0xBD, room: Some(room as u32), x, y, mode: 1 };
            spawn_world_unit(world, area, game, &cage, linked_objects, pending_attachments)
        }
        Spawn::Found { size, mask, distance: _, inner } => {
            let resolved = resolve_found_spawn(world, area, *size, *mask as u16, inner)?;
            spawn_world_unit(world, area, game, &resolved, linked_objects, pending_attachments)
        }
        Spawn::UniquePack { class, room } => {
            let r = world.local_room((*room)? as usize)?;
            world.pull_room_seeds(area);
            let placement = area
                .map_mut()
                .with_act_slice(base, count, act, |map| world.spawn_room_unique_pack(map, r, *class));
            // Failed probes also advance the room seed that AI and cleanup read next.
            world.push_rooms(area);
            let (leader, mut spawns) = placement.ok()?;
            register_world_spawns(world, area, game, &mut spawns, pending_attachments);
            let guid = leader?;
            let u = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid)?;
            Some(Target { guid, class: u.class_id, unit_type: qunit::MONSTER, room: u.room, mode: u.mode as u8, x: u.pos.0, y: u.pos.1 })
        }
        Spawn::SuperUnique { super_unique, room, x, y } => {
            let r = room
                .and_then(|r| world.local_room(r as usize))
                .or_else(|| world.room_at([*x, *y]))?;
            world.pull_room_seeds(area);
            let placement = area
                .map_mut()
                .with_act_slice(base, count, act, |map| world.spawn_quest_super_unique(map, r, [*x, *y], *super_unique));
            // A seal retry must continue past the positions rejected by this search.
            world.push_rooms(area);
            let (boss_guid, mut spawns) = placement.ok()?;
            // Register all spawns first. A Diablo Clone replacing a superunique is ineligible for
            // quest boss credit.
            register_world_spawns(world, area, game, &mut spawns, pending_attachments);
            let boss_guid = boss_guid?;
            let u = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == boss_guid)?;
            Some(Target {
                guid: u.guid,
                class: u.class_id,
                unit_type: qunit::MONSTER,
                room: u.room,
                mode: u.mode as u8,
                x: u.pos.0,
                y: u.pos.1,
            })
        }
        Spawn::MonsterAt { class, room, x, y, mode, radius, flags } => {
            let r = room
                .and_then(|r| world.local_room(r as usize))
                .or_else(|| world.room_at([*x, *y]))?;
            let (guid, mut spawns) = area
                .map_mut()
                .with_act_slice(base, count, act, |map| {
                    world.spawn_quest_monster_at(map, r, [*x, *y], *class, i32::from(*mode), *radius, *flags as u32)
                })
                .ok()?;
            let guid = guid?;
            register_world_spawns(world, area, game, &mut spawns, pending_attachments);
            let u = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid)?;
            Some(Target {
                guid: u.guid,
                class: u.class_id,
                unit_type: qunit::MONSTER,
                room: u.room,
                mode: u.mode as u8,
                x: u.pos.0,
                y: u.pos.1,
            })
        }
        Spawn::MonsterNear { class, room, x, y, resurrect } => {
            let r = room
                .and_then(|r| world.local_room(r as usize))
                .or_else(|| world.room_at([*x, *y]))?;
            let (guid, mut spawns) = area
                .map_mut()
                .with_act_slice(base, count, act, |map| world.spawn_quest_monster_near(map, r, [*x, *y], *resurrect, *class))
                .ok()?;
            let guid = guid?;
            register_world_spawns(world, area, game, &mut spawns, pending_attachments);
            let u = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid)?;
            Some(Target {
                guid: u.guid,
                class: u.class_id,
                unit_type: qunit::MONSTER,
                room: u.room,
                mode: u.mode as u8,
                x: u.pos.0,
                y: u.pos.1,
            })
        }
        Spawn::MonsterAtUnit { at, class, mode } => {
            let (pos, room) = resolve_unit_pos_room(world, area, *at)?;
            let local = world.local_room(room as usize)?;
            let inner = Spawn::MonsterAt {
                class: *class,
                room: Some(room),
                x: pos.0,
                y: pos.1,
                mode: *mode,
                radius: -1,
                flags: 0,
            };
            let spawned = spawn_world_unit(world, area, game, &inner, linked_objects, pending_attachments);
            // Object timers pull the live seeds before dispatch. Keep the placement draws
            // in this room even when collision prevented the spawn.
            if let (Some(active), Some(live)) = (world.population.active(local), area.st.ai.rooms.get_mut(&room)) {
                live.seed = active.seed.clone();
            }
            spawned
        }
        Spawn::Object { class, room, x, y, mode } => {
            let r = match room {
                Some(room) => world.local_room(*room as usize)?,
                None => world.room_at([*x, *y])?,
            };
            let guid = area
                .map_mut()
                .with_act_slice(base, count, act, |map| world.create_object(map, *class, [*x, *y], r, i32::from(*mode)))
                .ok()?;
            linked_objects.push(guid);
            Some(Target {
                guid,
                class: *class,
                unit_type: qunit::OBJECT,
                mode: *mode,
                room: Some(world.global_room(r) as u32),
                x: *x,
                y: *y,
            })
        }
        Spawn::Portal { class, room, x, y, level, mode } => {
            let r = room
                .and_then(|r| world.local_room(r as usize))
                .or_else(|| world.room_at([*x, *y]))?;
            // Cain's timer and Anya specify fixed offsets. Town portals search from the
            // caller's coordinates. The Cow and Canyon portals search from the point chosen
            // by Spawn::Found. Resolve the source before trying either return-portal path.
            const TRISTRAM: i32 = 0x26;
            let fixed = *class == RED_PORTAL && matches!(*level, TRISTRAM | NIHILATHAKS_TEMPLE);
            let mut pt = [*x, *y];
            let spawn_room = area.map_mut().with_act_slice(base, count, act, |map| {
                if !fixed {
                    free_coords::with_field(map, Some(r), &mut pt, world.field.as_deref()?, [*x, *y], 3, 0x3e01, 0xc01, false)?;
                }
                map.find_better_nearby_room(Some(r), pt[0], pt[1])
            })?;
            let dest_hosted = *level == world.town_level || world.rooms.iter().any(|rm| rm.level == *level);
            let source_was_held = world.portal_hold[spawn_room];
            if dest_hosted {
                let objs_before = world.objects.len();
                let mut spawns = Vec::new();
                let paired = area
                    .map_mut()
                    .with_act_slice(base, count, act, |map| world.spawn_portal_at(map, spawn_room, pt, *level, *class, placement, &mut spawns));
                if let Ok(Some((field, dest))) = paired {
                    if !spawns.is_empty() {
                        register_world_spawns(world, area, game, &mut spawns, pending_attachments);
                    }
                    linked_objects.push(field);
                    linked_objects.push(dest);
                    return Some(Target {
                        guid: field,
                        class: *class,
                        unit_type: qunit::OBJECT,
                        mode: 1,
                        room: Some(world.global_room(spawn_room) as u32),
                        x: pt[0],
                        y: pt[1],
                    });
                }
                // Remove the source portal if linking fails, including on preset levels with a
                // nonzero position.
                area.map_mut().with_act_slice(base, count, act, |map| {
                    while world.objects.len() > objs_before {
                        let orphan = world.objects[world.objects.len() - 1].guid;
                        world.free_object(map, orphan);
                    }
                });
            }
            // Tyrael can retry a failed link. Keep any earlier portal's hold on the room.
            if placement == PortalReturn::Tyrael {
                world.portal_hold[spawn_room] = source_was_held;
                return None;
            }
            // The gibbet rescue only succeeds with a linked return portal.
            if *class == TOWN_PORTAL && world.rooms[r].level == TRISTRAM && *level == world.town_level {
                return None;
            }
            let init_mode = if *mode == 0 { 1 } else { *mode };
            let guid = area
                .map_mut()
                .with_act_slice(base, count, act, |map| world.create_object(map, *class, pt, spawn_room, i32::from(init_mode)))
                .ok()?;
            let source_level = world.rooms[spawn_room].level;
            if let Some(obj) = world.object_mut(guid) {
                obj.shrine = *level as u8;
                obj.portal_flags |= 3;
            }
            let mut return_portal = None;
            // If normal placement failed, look for a complete landing in the destination level.
            if dest_hosted && *level != world.town_level {
                let dest_rooms: Vec<usize> = (0..world.rooms.len())
                    .filter(|&rm| world.rooms[rm].level == *level)
                    .collect();
                for dest_room in dest_rooms {
                    let ok = area
                        .map_mut()
                        .with_act_slice(base, count, act, |map| world.init_room_ex(map, dest_room).is_ok());
                    if !ok {
                        continue;
                    }
                    let origin = world.rooms[dest_room].origin;
                    let size = world.rooms[dest_room].size;
                    let mut dpt = [origin[0] * 5 + (size[0] * 5) / 2, origin[1] * 5 + (size[1] * 5) / 2];
                    // An exhausted search can still return the original room when fallback is
                    // enabled. A single clear cell there need not fit a portal or its traveler.
                    let placed_room = area.map_mut().with_act_slice(base, count, act, |map| {
                        free_coords::with_neighbour_rooms(map, Some(dest_room), &mut dpt, 3, 0x1c09, false)
                            .filter(|&room| world.rooms[room].level == *level)
                    });
                    let Some(placed_room) = placed_room else { continue };
                    let created = area
                        .map_mut()
                        .with_act_slice(base, count, act, |map| world.create_object(map, *class, dpt, placed_room, 2));
                    if let Ok(dest_guid) = created {
                        if let Some(dobj) = world.object_mut(dest_guid) {
                            dobj.shrine = source_level as u8;
                            dobj.portal_flags |= 3;
                            dobj.pair = Some(guid);
                        }
                        if let Some(sobj) = world.object_mut(guid) {
                            sobj.pair = Some(dest_guid);
                        }
                        if placed_room < world.portal_hold.len() {
                            world.portal_hold[placed_room] = true;
                        }
                        return_portal = Some(dest_guid);
                        break;
                    }
                }
            }
            // Anya retries until both ends exist. A failed link must not release
            // a room that was already held before this attempt.
            if *class == RED_PORTAL && *level == NIHILATHAKS_TEMPLE && return_portal.is_none() {
                area.map_mut().with_act_slice(base, count, act, |map| world.free_object(map, guid));
                world.portal_hold[spawn_room] = source_was_held;
                return None;
            }
            world.portal_hold[spawn_room] = true;
            linked_objects.push(guid);
            linked_objects.extend(return_portal);
            Some(Target {
                guid,
                class: *class,
                unit_type: qunit::OBJECT,
                mode: init_mode,
                room: Some(world.global_room(spawn_room) as u32),
                x: pt[0],
                y: pt[1],
            })
        }
        _ => None,
    }
}

/// Resolve the inner spawn of `Spawn::Found` at a clear position or return `None` if the search
/// fails.
fn resolve_found_spawn(
    world: &World<'_>,
    area: &mut Area,
    size: i32,
    mask: u16,
    inner: &Spawn,
) -> Option<Spawn> {
    let base = world.room_base;
    let count = world.rooms.len();
    let act = act_of_level(world.town_level);
    let find = |area: &mut Area, room: Option<u32>, x: i32, y: i32| -> Option<(Option<u32>, i32, i32)> {
        let local = room.and_then(|r| world.local_room(r as usize));
        let base_room = match inner {
            // The seal already resolved its offset against its allocated neighbors.
            Spawn::Object { class: a4q2::SEAL_GLOW, .. } => local?,
            // These searches start in the triggering unit's room even if the offset crosses a boundary.
            Spawn::MonsterAt { class: crate::quest::a5q6::TYRAEL | crate::quest::a1q4::CAIN_TRISTRAM, .. } => local?,
            _ => world.room_at([x, y]).or(local)?,
        };
        let (found_room, [nx, ny]) = area
            .map_mut()
            .with_act_slice(base, count, act, |map| find_spawnable_location(map, base_room, [x, y], size, mask, 100))?;
        Some((Some(world.global_room(found_room) as u32), nx, ny))
    };
    Some(match inner {
        Spawn::Object { class, room, x, y, mode } => {
            let (r, nx, ny) = find(area, *room, *x, *y)?;
            Spawn::Object { class: *class, room: r, x: nx, y: ny, mode: *mode }
        }
        Spawn::MonsterAt { class, room, x, y, mode, radius, flags } => {
            let (r, nx, ny) = find(area, *room, *x, *y)?;
            Spawn::MonsterAt { class: *class, room: r, x: nx, y: ny, mode: *mode, radius: *radius, flags: *flags }
        }
        Spawn::MonsterNear { class, room, x, y, resurrect } => {
            let (r, nx, ny) = find(area, *room, *x, *y)?;
            Spawn::MonsterNear { class: *class, room: r, x: nx, y: ny, resurrect: *resurrect }
        }
        Spawn::Portal { class, room, x, y, level, mode } => {
            let (r, nx, ny) = find(area, *room, *x, *y)?;
            Spawn::Portal { class: *class, room: r, x: nx, y: ny, level: *level, mode: *mode }
        }
        other => other.clone(),
    })
}

/// Each attempt starts from the previous search result. Losing the room resets the search
/// to the marker. Only the last attempt skips the collision search altogether.
pub(super) fn town_cain_attempts(
    mut map: &CollisionMap,
    room: RoomId,
    marker: [i32; 2],
) -> impl Iterator<Item = (RoomId, [i32; 2], i32)> + '_ {
    use crate::preset_resources::act1_town::moor_border::room_population::TownCainSearch;
    let mut search = TownCainSearch::new(room, marker, |x, y| map.rooms[room].contains(x, y));
    std::iter::from_fn(move || {
        search.next_attempt(
            &mut map,
            |map, room, [x, y]| map.find_better_nearby_room(Some(room), x, y),
            |map, room, at| find_spawnable_location(map, room, at, 2, 0x100, 100),
        )
    })
}

/// Search expanding rings around `point - scan / 2` with stride 2. Visit rows in descending y and
/// columns in ascending x. The first in-room cell with a clear `2 * scan + 1` square yields `cell +
/// scan / 2` and the nearby room containing it.
pub(crate) fn find_spawnable_location(
    map: &CollisionMap,
    room: RoomId,
    point: [i32; 2],
    scan: i32,
    mask: u16,
    iterations: i32,
) -> Option<(RoomId, [i32; 2])> {
    let bounds = |room: RoomId| map.rooms.get(room).map(|g| (g.x0, g.y0, g.width, g.height));
    let half = scan >> 1;
    let center = [point[0] - half, point[1] - half];
    let side = (2 * scan + 1) as u32;
    let mut x = center[0];
    let (_, mut y0, _, mut height) = bounds(room)?;
    for radius in 1..iterations {
        let mut y_step = radius;
        while y_step > -radius {
            let y = y_step + center[1];
            // The row room is looked up with the last column's x.
            let row_room = if y < y0 || y >= y0 + height { map.find_better_nearby_room(Some(room), x, y) } else { Some(room) };
            if let Some(row_room) = row_room {
                let mut x_step = -radius;
                while x_step < radius {
                    let (x0, row_y0, width, row_height) = bounds(row_room)?;
                    (y0, height) = (row_y0, row_height);
                    x = x_step + center[0];
                    // The column test compares y with the x extent of the room.
                    let candidate = if x < x0 || y >= x0 + width {
                        map.find_better_nearby_room(Some(row_room), x, y)
                    } else {
                        Some(row_room)
                    };
                    if let Some(candidate) = candidate
                        && map.check_vector(Some(candidate), x, y, side, side, mask) == 0
                        && (x as u32) >= (x0 as u32)
                        && (x as u32) < ((x0 + width) as u32)
                        && (y as u32) >= (y0 as u32)
                        && (y as u32) < ((y0 + height) as u32)
                    {
                        let out = [x + half, y + half];
                        return map.find_better_nearby_room(Some(room), out[0], out[1]).map(|r| (r, out));
                    }
                    x_step += 2;
                }
            }
            y_step -= 2;
        }
    }
    None
}

fn resolve_unit_pos_room(world: &World<'_>, area: &Area, unit: UnitRef) -> Option<((i32, i32), u32)> {
    if unit.unit_type == qunit::OBJECT {
        let obj = world.object(unit.guid)?;
        return Some(((obj.position[0], obj.position[1]), world.global_room(obj.room) as u32));
    }
    let u = area.st.units.iter().find(|u| u.kind == u32::from(unit.unit_type) && u.guid == unit.guid)?;
    Some((u.pos, u.room?))
}

/// `Seeds::monsters_near`: scan `world.near(rooms_of.room)` for monsters of `class` whose mode
/// passes `modes` and whose collision distance to `near` is below `max_distance` (`A5Q2`
/// barricade `0x1b2` and caged barbarian `0x216` scans).
pub(crate) fn monsters_near_in_world(
    world: &World<'_>,
    area: &Area,
    rooms_of: UnitRef,
    class: i32,
    near: UnitRef,
    max_distance: i32,
    modes: ModeFilter,
) -> Vec<Target> {
    let Some((_, base_room)) = resolve_unit_pos_room(world, area, rooms_of) else {
        return Vec::new();
    };
    let Some(local_base) = world.local_room(base_room as usize) else {
        return Vec::new();
    };
    let Some((near_pos, _)) = resolve_unit_pos_room(world, area, near) else {
        return Vec::new();
    };
    let near_size = if near.unit_type == qunit::PLAYER {
        [PLAYER_SIZE, PLAYER_SIZE]
    } else if near.unit_type == qunit::OBJECT {
        world.object(near.guid).map_or([2, 2], |o| o.shape.size)
    } else {
        [2, 2]
    };
    let adjacent = world.near(local_base);
    let mut out = Vec::new();
    for u in &area.st.units {
        if u.kind != UNIT_MONSTER || u.class_id != class {
            continue;
        }
        let Some(r) = u.room.and_then(|r| world.local_room(r as usize)) else { continue };
        if !adjacent.contains(&r) {
            continue;
        }
        let m = u.mode as u8;
        let mode_ok = match modes {
            ModeFilter::Only(want) => m == want,
            ModeFilter::Except(a, b) => m != a && m != b,
        };
        if !mode_ok {
            continue;
        }
        let dist = collision_distance([u.pos.0, u.pos.1], [2, 2], [near_pos.0, near_pos.1], near_size);
        if dist < max_distance {
            out.push(Target {
                guid: u.guid,
                class: u.class_id,
                unit_type: qunit::MONSTER,
                room: u.room,
                mode: m,
                x: u.pos.0,
                y: u.pos.1,
            });
        }
    }
    out
}

/// Apply live-world Act IV & Act V `quest::Request` variants beyond the base object-side ones.
/// Returns `Ok(true)` if handled.
pub(crate) fn apply_act45_quest_request(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    request: &Request,
) -> io::Result<bool> {
    match request {
        Request::KillLevelMonsters { level, except_class } => {
            // The host stops at the first act that handles the request. The owning act
            // consumes it even when the level has no living hostiles left.
            if act_of_level(world.town_level) != act_of_level(*level) {
                return Ok(false);
            }
            let rooms = world.act.iter().copied().filter(|&r| world.rooms[r].level == *level).map(|r| world.global_room(r) as u32);
            area.with_ctx(|ctx| ctx.kill_level_monsters(rooms, *except_class));
            Ok(true)
        }
        // Apply the level cap before granting experience for the Ancients.
        Request::AncientsExperience { client, amount } => {
            apply_ancients_experience(area, game, *client, *amount);
            Ok(true)
        }
        Request::MissileTargetX { unit, value } => {
            if unit.unit_type == qunit::MISSILE {
                area.st.combat.set_missile_target_x(unit.guid, *value);
            }
            Ok(true)
        }
        Request::KillMonster { unit } if unit.unit_type == qunit::MONSTER => {
            area.kill_quest_monster(unit.guid, false);
            Ok(true)
        }
        Request::KillMonsterInstantly { unit } if unit.unit_type == qunit::MONSTER => {
            area.kill_quest_monster(unit.guid, true);
            Ok(true)
        }
        Request::ResetAncient { guid } => {
            area.with_ctx(|ctx| ctx.reset_ancient(*guid));
            Ok(true)
        }
        Request::RemoveUnit { unit } => {
            if unit.unit_type == qunit::OBJECT {
                let base = world.room_base;
                let count = world.rooms.len();
                let act = act_of_level(world.town_level);
                area.map_mut().with_act_slice(base, count, act, |map| {
                    world.free_object(map, unit.guid);
                });
                let pkt = WorldObject::remove_packet(unit.guid);
                for c in &mut game.clients {
                    c.queue_packet(&pkt);
                }
            } else if unit.unit_type == qunit::MONSTER {
                area.kill_quest_monster(unit.guid, true);
            }
            Ok(true)
        }
        Request::SetMode { unit, mode } if unit.unit_type == qunit::MONSTER => {
            area.set_quest_monster_mode(unit.guid, u32::from(*mode));
            Ok(true)
        }
        Request::SetEvent { unit, event, delay } if unit.unit_type == qunit::MONSTER => {
            area.set_quest_monster_event(unit.guid, *event, *delay);
            Ok(true)
        }
        Request::Spawn(Spawn::TownCain { marker }) => {
            if act_of_level(world.town_level) != 0 {
                return Ok(false);
            }
            let Some(mut quests) = area.st.quests.take() else { return Ok(true) };
            let mut seeds = QuestWorldSeeds::new(world, area, game);
            a1q4::spawn_town_cain(&mut quests, *marker, &mut seeds);
            let _ = seeds.finish(&mut quests);
            area.st.quests = Some(quests);
            Ok(true)
        }
        // The host offers deferred spawns to each resident act. Only the room's owner
        // gets a placement attempt, and even a failed attempt consumes the request.
        Request::Spawn(Spawn::UniquePack { room: Some(room), .. } | Spawn::Object { room: Some(room), .. })
            if world.local_room(*room as usize).is_none() => Ok(false),
        Request::Spawn(spawn) => {
            let mut linked = Vec::new();
            let mut pending = Vec::new();
            let spawned = spawn_world_unit(world, area, game, spawn, &mut linked, &mut pending);
            if let Some(q) = area.quests_mut() {
                for (guid, quest_id) in pending {
                    if let Ok(id) = u8::try_from(quest_id) {
                        q.attach(guid, id);
                    }
                }
                if let Some(target) = spawned {
                    q.units.insert(target.unit(), target);
                }
            }
            if !linked.is_empty() {
                host::link_objects(world, game, &linked);
            }
            Ok(true)
        }
        Request::TransferMapAi { unit, positions } if unit.unit_type == qunit::MONSTER && !positions.is_empty() => {
            let Some(npc) = area.st.units.iter().find(|u| {
                u.kind == UNIT_MONSTER && u.guid == unit.guid && !area.st.combat.summon.freed.contains(&u.id)
            }) else {
                return Ok(false);
            };
            area.set_map_ai(npc.id, positions.clone());
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Apply a deferred reward when the kill had no live game.
pub(crate) fn apply_ancients_experience(area: &mut Area, game: &mut Game, client: usize, amount: u32) {
    area.with_game_ctx(Some(game), |ctx| ctx.apply_ancients_experience(client, amount));
}

/// Run a closure on `Quests` with a live [`QuestWorldSeeds`], draining packets to `game`,
/// linking any newly created objects, and re-queueing any remaining `Request`s for the host.
pub(crate) fn run_with_world_seeds<R>(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    f: impl FnOnce(&mut Quests, &mut QuestWorldSeeds<'_, '_, '_>) -> R,
) -> Option<R> {
    let mut quests = area.st.quests.take()?;
    sync_live_quest_state(world, area, &mut quests);
    let (result, linked) = {
        let mut seeds = QuestWorldSeeds::new(world, area, game);
        let r = f(&mut quests, &mut seeds);
        (r, seeds.finish(&mut quests))
    };
    let requests = take_requests(&mut quests);
    area.st.quests = Some(quests);
    flush_population_quest_packets(area, game);
    apply_world_effects(world, area, game, linked, requests);
    Some(result)
}

pub(crate) fn apply_world_effects(world: &mut World<'_>, area: &mut Area, game: &mut Game, linked: Vec<u32>, mut requests: Vec<Request>) {
    if !linked.is_empty() {
        // A newly placed object is already on the room update list. Its assignment
        // and state both use the mode selected before the callback returned.
        requests.retain(|request| {
            if let Request::SetMode { unit, mode } = request
                && unit.unit_type == qunit::OBJECT
                && linked.contains(&unit.guid)
                && let Some(object) = world.object_mut(unit.guid)
            {
                object.mode = *mode;
                world.quiet_objects.retain(|&guid| guid != unit.guid);
                return false;
            }
            true
        });
        host::link_objects(world, game, &linked);
    }
    for req in requests {
        if !apply_quest_object_request(world, area, game, &req).unwrap_or(false)
            && let Some(q) = area.st.quests.as_mut()
        {
            q.requests.push(req);
        }
    }
}

/// Run one game-wide pass. Only requests made by a timer belong to its act. Earlier
/// commands stay in the host queue, and deferred effects run after the pass in timer order.
pub(crate) fn process_quest_timers_in_acts(
    mut worlds: [Option<&mut World<'_>>; 5],
    area: &mut Area,
    game: &mut Game,
    tick_ms: u32,
) {
    let Some(mut quests) = area.st.quests.take() else { return };
    quests.tick_ms = tick_ms;
    let mut synced = [false; 5];
    let mut effects = Vec::new();
    quests.process_timers_with(|q, index, callback| {
        let act = usize::from(q.list[index].act);
        let start = q.requests.len();
        let (done, linked) = if let Some(world) = worlds.get_mut(act).and_then(Option::as_deref_mut) {
            if !synced[act] {
                sync_live_quest_state(world, area, q);
                synced[act] = true;
            }
            let mut seeds = QuestWorldSeeds::new(world, area, game);
            let done = q.fire_timer(index, callback, &mut seeds);
            (done, seeds.finish(q))
        } else {
            // Still run the callback's own guard and completion logic without a room lookup.
            (q.fire_timer(index, callback, &mut area.st), Vec::new())
        };
        if !linked.is_empty() || q.requests.len() > start {
            effects.push((act, linked, q.requests.split_off(start)));
        }
        done
    });
    area.st.quests = Some(quests);
    flush_population_quest_packets(area, game);
    for (act, linked, requests) in effects {
        if let Some(world) = worlds.get_mut(act).and_then(Option::as_deref_mut) {
            apply_world_effects(world, area, game, linked, requests);
        } else if let Some(q) = area.quests_mut() {
            q.requests.extend(requests);
        }
    }
}

/// Single-act test harnesses use the same pass as a live game.
#[cfg(test)]
pub(crate) fn process_quest_timers(world: &mut World<'_>, area: &mut Area, game: &mut Game, tick_ms: u32) {
    let act = usize::from(act_of_level(world.town_level));
    let mut worlds = std::array::from_fn(|_| None);
    worlds[act] = Some(world);
    process_quest_timers_in_acts(worlds, area, game, tick_ms);
}

/// Close dialogue on command 0x30 with immediate portal creation for Anya's temple (0x3C to 0x79),
/// Tyrael's Act V gate (0x236) and the Worldstone exit (0x235).
pub(crate) fn npc_cancel_with_world(world: &mut World<'_>, area: &mut Area, game: &mut Game, client: usize, guid: u32) {
    let Some(target) = area.npc_cancel_target(client, guid) else { return };
    let session = area.quests().and_then(|q| q.npc_session_state(guid, client)).is_some();
    run_with_world_seeds(world, area, game, |quests, seeds| {
        if let Some(p) = quests.player_by_client(client) {
            quests.end_npc_interaction(p, target, seeds);
        }
    });
    if session
        && let Some(inv) = area.st.loot.as_mut().and_then(|l| l.inventories.iter_mut().find(|i| i.client == client))
        && inv.interact.is_some_and(|(kind, _)| u32::from(kind) == UNIT_MONSTER)
    {
        inv.interact = None;
    }
}

/// Handle quest dialogue (0x31) with live unit lookups and immediate spawns for the Ancients' altar
/// (0x4E22), Malah (0x4EA4), Tyrael (20000) and Anya (0x4EA9).
pub(crate) fn npc_gossip_with_world(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    client: usize,
    guid: u32,
    index: u16,
) {
    // Journal and altar replies still dispatch by message index without a speaker.
    let target = area.npc_gossip_target(guid);
    run_with_world_seeds(world, area, game, |quests, seeds| {
        if let Some(p) = quests.player_by_client(client) {
            quests.on_npc_gossip(p, target, index, seeds);
        }
    });
}

/// Answer command 0x40 with the record (0x28), optional 0x50 type 1 details (Den count, tomb or
/// remaining prisoners) and the 41-byte log (0x52).
pub(crate) fn refresh_quest_data(world: &mut World<'_>, area: &mut Area, game: &mut Game, client: usize) {
    run_with_world_seeds(world, area, game, |quests, _| {
        if let Some(p) = quests.player_by_client(client) {
            qhooks::refresh_quest_data(quests, p);
        }
    });
}

/// The kill counts freed prisoners. Only a prisoner's AI selects a player for rescue credit.
/// Resolve those decisions in think order once the host has the Act V world for portal placement.
pub(crate) fn tick_barricade_prisoners(world: &mut World<'_>, area: &mut Area, game: &mut Game) {
    if world.town_level != HARROGATH || area.st.ai.barricade_checks.is_empty() {
        return;
    }
    let checks = std::mem::take(&mut area.st.ai.barricade_checks);
    // Keep requests from other acts out of the Act V object dispatcher.
    let Some(mut earlier) = area.quests_mut().map(take_requests) else { return };
    run_with_world_seeds(world, area, game, |quests, seeds| {
        for (guid, man) in checks {
            if let Some(player) = quests.player_by_guid(guid) {
                a5q2::on_barricade_destroyed(quests, player, man, seeds);
            }
        }
    });
    if let Some(q) = area.quests_mut() {
        earlier.append(&mut q.requests);
        q.requests = earlier;
    }
}

/// Kill and missile callbacks change room eligibility before idle cleanup. Keep Tyrael's
/// placement ahead of the chamber release, with unrelated requests out of the spawn hook.
pub(crate) fn apply_room_holds(world: &mut World<'_>, area: &mut Area, game: &mut Game) -> io::Result<()> {
    let Some(mut pending) = area.quests_mut().map(take_requests) else { return Ok(()) };
    let rooms = world.room_base..world.room_base + world.rooms.len();
    for request in pending.extract_if(.., |request| match request {
        Request::RoomPortalFlag { room, .. } | Request::SpawnTyrael { at: Target { room: Some(room), .. } } => {
            rooms.contains(&(*room as usize))
        }
        _ => false,
    }) {
        apply_quest_object_request(world, area, game, &request)?;
    }
    if let Some(q) = area.quests_mut() {
        pending.append(&mut q.requests);
        q.requests = pending;
    }
    Ok(())
}

/// Flush quest packets queued during room population for the Hellforge, prisoners, frozen Anya and
/// zoo.
pub(crate) fn flush_population_quest_packets(area: &mut Area, game: &mut Game) {
    let Some(quests) = area.quests_mut() else { return };
    for (to, packet) in quests.drain() {
        if let Some(c) = game.clients.get_mut(to) {
            c.queue_packet(&packet);
        }
    }
}
