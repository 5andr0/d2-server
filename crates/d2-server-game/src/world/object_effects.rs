//! Apply object interactions and timers, including barrel chains, trap damage, loot, book
//! quantities and quest events. Cube recipes can update quests and open portals.

use std::io;
use std::sync::Arc;

use crate::egress::Halt;
use crate::egress::frame::{Game, STATE_IN_GAME};
use d2_gs::d2gs_messages::{ServerMessage, s2c};
use crate::object_timers::{
    self, ObjectControlStream, ObjectEffect, ObjectRow as TimerRow, ObjectUnit as TimerUnit,
    RoomOccupant, RedPortalStep, slot,
};

use super::{
    generated::World,
    object_ops::{BARREL_CHAIN_DISTANCE, BARREL_CLASS, ObjectRequest, collision_distance, operate},
    portal::{PLAYER_SIZE, RED_PORTAL, UNIT_OBJECT},
    shrines,
};
use crate::{
    item::{
        cube::{CubeQuestHook, SpecialOutput},
        drop::quality,
        generate,
        ground::GroundItem,
        tables::{ItemRow, ItemTables},
    },
    monster::{
        ai::{UNIT_MONSTER, UNIT_PLAYER, UnitId},
        damage::Damage,
        live::{Area, State, combat::{MissileArgs, missile_extra::{MissileObjectHit, TowerChestEffect}, summon::uflag}, stat},
    },
    quest::{
        ObjectOperate, PortalReturn, Quests, Request, Seeds, Spawn, Target, UnitRef, a1q3, a1q4, a1q5, a2q2,
        a2q4, a2q6, a3q1, a3q2, a3q3, a3q5, a4q2, a4q3, a5q3, a5q5, a5q6, acts, hooks as qhooks,
        int, session::take_requests, unit as qunit,
    },
    seed::Seed,
};

/// Dead players use mode 17. Mode 12 means Kick for players and Dead for monsters. State 54
/// prevents interruption.
const PLAYER_DEAD: u32 = 17;
const MONSTER_KICK: u32 = 12;
const STATE_UNINTERRUPTABLE: u32 = 54;
/// Secret Cow Level.
const COW_LEVEL: i32 = 39;

/// Adapter implementing `ObjectControlStream` over the game's `Seed`.
struct ControlSeed<'a>(&'a mut Seed);

impl ObjectControlStream for ControlSeed<'_> {
    fn draw(&mut self) -> u32 {
        self.0.draw()
    }
}

/// Compare squared Euclidean distance with the inclusive radius.
pub(crate) fn is_unit_in_range(unit_pos: (i32, i32), origin: (i32, i32), range: i32) -> bool {
    let dx = origin.0.wrapping_sub(unit_pos.0).abs();
    let dy = origin.1.wrapping_sub(unit_pos.1).abs();
    dy.wrapping_mul(dy).wrapping_add(dx.wrapping_mul(dx)) <= range.wrapping_mul(range)
}

/// Roll over max - min + 0x100, add min and scale by the unsigned damage percentage. Reversed
/// bounds and zero damage return errors 0x14 and 0x1b respectively.
pub(crate) fn calculate_trap_damage(
    seed: &mut Seed,
    min_dmg: u32,
    max_dmg: u32,
    object_damage_pct: u8,
) -> Result<u32, Halt> {
    if min_dmg > max_dmg {
        return Err(Halt("MonsterAiCalculateTrapDamage: min > max (0x14)"));
    }
    let span = max_dmg.wrapping_sub(min_dmg).wrapping_add(0x100) as i32;
    let rolled = (seed.draw_below(span) as u32).wrapping_add(min_dmg);
    if object_damage_pct == 0 {
        return Err(Halt("MonsterAiCalculateTrapDamage: object Damage is 0 (0x1b)"));
    }
    Ok(u32::from(object_damage_pct).wrapping_mul(rolled) / 100)
}

/// Derive damage bounds from life and roll to hit using level, dexterity and armor. Return
/// `Ok(None)` on a miss or zero damage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn roll_counter_attack(
    seed: &mut Seed,
    victim_hp: i32,
    victim_level: i32,
    victim_dex: i32,
    victim_ac: i32,
    object_damage_pct: u8,
    dmg_type: i32,
    uninterruptable: bool,
) -> Result<Option<Damage>, Halt> {
    let min_bound = (victim_hp >> 5).max(1);
    let mut max_bound = (victim_hp >> 3) as u32;
    if max_bound <= (min_bound + 1) as u32 {
        max_bound = (min_bound + 1) as u32;
    }

    let base_roll = (seed.draw_below(victim_level >> 2) as i32).wrapping_add(victim_level) as u8;
    let mut to_hit_chance = (i32::from(base_roll)
        .wrapping_sub((victim_dex >> 1).wrapping_mul(5))
        .wrapping_sub(victim_level))
        .wrapping_mul(2)
        .wrapping_sub(victim_ac)
        .wrapping_add(0x7d);
    if to_hit_chance < 0x41 {
        to_hit_chance = 0x41;
    }

    let hit_roll = seed.draw() % 100;
    if (hit_roll as i32) >= to_hit_chance {
        return Ok(None);
    }

    let dmg_val = calculate_trap_damage(seed, min_bound as u32, max_bound, object_damage_pct)?;
    if dmg_val == 0 {
        return Ok(None);
    }

    let mut damage = Damage::default();
    match dmg_type {
        1 => {
            damage.fire = dmg_val as i32;
            damage.hit_class = 0x20;
        }
        2 => {
            damage.ltng = dmg_val as i32;
            damage.hit_class = 0x40;
        }
        3 => {
            damage.cold = dmg_val as i32;
            damage.hit_class = 0x30;
        }
        _ => {
            damage.phys = dmg_val as i32;
        }
    }
    damage.result_flags = 1 | if uninterruptable { 0 } else { 4 };
    Ok(Some(damage))
}

/// Apply the object's counterattack to a victim in the live area.
pub(crate) fn apply_object_counter_attack_to_unit(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    object_guid: u32,
    victim: UnitId,
    dmg_type: i32,
) -> Result<bool, Halt> {
    let Some(object) = world.object(object_guid).cloned() else { return Ok(false) };
    let room = object.room;
    if world.rooms[room].level == world.town_level {
        return Ok(false);
    }
    // Callers filter modes. A dying monster (mode 0) still takes the collision test and seed rolls
    // here.
    let victim_unit = &area.st.units[victim as usize];
    let victim_room = victim_unit.room.map(|r| r as usize);
    if victim_room
        .and_then(|r| world.local_room(r))
        .is_some_and(|r| world.rooms[r].level == world.town_level)
    {
        return Ok(false);
    }
    let victim_size = if victim_unit.kind == UNIT_PLAYER {
        PLAYER_SIZE
    } else {
        i32::from(area.st.class_rules(victim).class.size_x)
    };
    let victim_pos = victim_unit.pos;
    if object.interaction_blocked(area.map_mut(), world.global_room(room), victim_room, victim_pos, victim_size) {
        return Ok(false);
    }

    let victim_unit = &area.st.units[victim as usize];
    let victim_hp = victim_unit.stat(stat::HITPOINTS);
    let victim_level = victim_unit.stat(stat::LEVEL);
    let victim_dex = victim_unit.stat(stat::DEXTERITY);
    let victim_ac = victim_unit.stat(stat::ARMORCLASS);
    let uninterruptable = victim_unit.state(STATE_UNINTERRUPTABLE);
    let damage_pct = object.shape.damage;

    let unit_idx = world
        .population
        .units
        .iter()
        .position(|u| u.kind == i32::from(UNIT_OBJECT) && u.guid as u32 == object_guid);
    let rolled = {
        let mut control;
        let seed = match unit_idx {
            Some(unit_idx) => &mut world.population.units[unit_idx].seed,
            None => {
                control = world.population.control_seed();
                &mut *control
            }
        };
        roll_counter_attack(seed, victim_hp, victim_level, victim_dex, victim_ac, damage_pct, dmg_type, uninterruptable)?
    };
    let Some(mut damage) = rolled else {
        return Ok(false);
    };

    // A barrel changes mode before attacking. Publish those links to the game so the
    // first player hit keeps its place even if later blasts hit the same player.
    let hit_game = if victim_unit.kind == UNIT_PLAYER && object.shape.operate == operate::DETONATE_BARREL {
        super::host::flush_object_updates(world, game);
        Some(&mut *game)
    } else {
        None
    };
    area.with_game_ctx(hit_game, |ctx| ctx.apply_object_counter_attack(object.class, victim, &mut damage));
    area.sync_players_out(game);
    Ok(true)
}

/// One unit in the barrel's room.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RoomListUnit {
    Unit(UnitId),
    Barrel(u32),
}

/// Each blast walks the room from its newest link. Keep only the identities so a nested blast
/// can change a later target's mode or life before the outer walk reaches it.
fn barrel_room_list(world: &World<'_>, area: &Area, room: usize) -> impl Iterator<Item = RoomListUnit> + use<> {
    let global_room = world.global_room(room) as u32;
    let mut list: Vec<_> = area
        .st
        .units
        .iter()
        .filter(|unit| unit.room == Some(global_room) && matches!(unit.kind, UNIT_PLAYER | UNIT_MONSTER))
        .map(|unit| (unit.room_link, RoomListUnit::Unit(unit.id)))
        .collect();
    list.extend(
        world.objects.iter()
            .filter(|object| object.room == room && object.class == BARREL_CLASS)
            .map(|object| (object.room_link, RoomListUnit::Barrel(object.guid))),
    );
    list.sort_by_key(|&(link, _)| std::cmp::Reverse(link));
    list.into_iter().map(|(_, target)| target)
}

/// Check each target when reached. Within radius 3, skip players in mode 17 and monsters in
/// mode 12. Dying units in mode 0 still qualify. Neutral barrels (0x0b) within collision distance
/// 2 detonate depth first. Return damaging hits from this barrel.
#[cfg(test)]
pub(crate) fn apply_barrel_blast(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    barrel_guid: u32,
) -> Result<usize, Halt> {
    area.sync_players_in(game);
    barrel_counter_attack(world, area, game, barrel_guid)
}

fn barrel_counter_attack(world: &mut World<'_>, area: &mut Area, game: &mut Game, barrel_guid: u32) -> Result<usize, Halt> {
    let Some(barrel) = world.object(barrel_guid).cloned() else { return Ok(0) };
    let origin = (barrel.position[0], barrel.position[1]);
    let mut hits = 0usize;
    for target in barrel_room_list(world, area, barrel.room) {
        match target {
            RoomListUnit::Unit(victim) => {
                let unit = &area.st.units[victim as usize];
                let eligible = match unit.kind {
                    UNIT_PLAYER => unit.mode != PLAYER_DEAD,
                    UNIT_MONSTER => unit.mode != MONSTER_KICK,
                    _ => false,
                };
                if eligible
                    && is_unit_in_range(unit.pos, origin, 3)
                    && apply_object_counter_attack_to_unit(world, area, game, barrel_guid, victim, 0)?
                {
                    hits += 1;
                }
            }
            RoomListUnit::Barrel(guid) if guid != barrel_guid => {
                let Some(other) = world.object(guid) else { continue };
                if other.mode == 0
                    && collision_distance(barrel.position, barrel.shape.size, other.position, other.shape.size)
                        <= BARREL_CHAIN_DISTANCE
                {
                    detonate_chained_barrel(world, area, game, guid)?;
                }
            }
            RoomListUnit::Barrel(_) => {}
        }
    }
    Ok(hits)
}

/// A chain reaction makes a neutral barrel untargetable and starts its detonation.
fn detonate_chained_barrel(world: &mut World<'_>, area: &mut Area, game: &mut Game, guid: u32) -> Result<(), Halt> {
    if world.object(guid).is_none_or(|object| object.mode != 0) {
        return Ok(());
    }
    world.change_object_mode(guid, 1);
    if let Some(object) = world.object_mut(guid) {
        object.targetable = false;
    }
    finish_barrel_detonation(world, area, game, guid)
}

/// Apply nearby attacks before clearing collision. Schedule event 1 one frame after the operating
/// animation ends.
fn finish_barrel_detonation(world: &mut World<'_>, area: &mut Area, game: &mut Game, guid: u32) -> Result<(), Halt> {
    barrel_counter_attack(world, area, game, guid)?;
    let Some(end) = world.object(guid).map(|object| object.shape.mode_end(1)) else { return Ok(()) };
    let (base, count) = (world.room_base, world.rooms.len());
    let act = crate::quest::act_of_level(world.town_level);
    area.map_mut().with_act_slice(base, count, act, |map| world.remove_object_collision(map, guid));
    world.set_object_event(guid, slot::OPEN, world.frame.wrapping_add(end));
    Ok(())
}

/// `ObjectRequest::BarrelBlast` of every barrel an operate detonated, leaving the other requests
/// in order (the scripted host reports them instead of draining).
pub(crate) fn run_barrel_blasts(world: &mut World<'_>, area: &mut Area, game: &mut Game) -> Result<(), Halt> {
    let (blasts, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut world.object_requests)
        .into_iter()
        .partition(|request| matches!(request, ObjectRequest::BarrelBlast { .. }));
    world.object_requests = rest;
    if blasts.is_empty() {
        return Ok(());
    }
    area.sync_players_in(game);
    for request in blasts {
        if let ObjectRequest::BarrelBlast { guid } = request {
            finish_barrel_detonation(world, area, game, guid)?;
        }
    }
    Ok(())
}

/// Drop the specified normal-quality reward near the object. Use the area's monster level for this
/// difficulty, with a minimum of 1.
pub(crate) fn drop_reward_item(
    world: &World<'_>,
    area: &mut Area,
    object_guid: u32,
    code: u32,
    item_quality: i32,
) -> Option<u32> {
    let object = world.object(object_guid)?;
    let level = world.rooms[object.room].level;
    let (difficulty, expansion) = (area.st.rules.difficulty, area.st.rules.expansion);
    let item_level = world.population.monster_level_for_difficulty(level, difficulty, expansion).max(1);
    let mut loot = area.st.loot.take()?;
    let Some(class_id) = loot.data.tables.class_from_code(code) else {
        area.st.loot = Some(loot);
        return None;
    };
    // Skip the drop if no nearby cell is free.
    let Some((room, pos)) = loot.find_best_spot(&area.st.map, Some(world.global_room(object.room) as u32), (object.position[0], object.position[1])) else {
        area.st.loot = Some(loot);
        return None;
    };
    let ctx = generate::drop_context(class_id, item_quality, -1, 0, object.class, item_level, pos, expansion, difficulty);
    let created = loot.generate_ground_item(&ctx);
    let guid = created.map(|item| {
        let g = item.guid;
        loot.put_treasure(&mut area.st.map, item, room);
        g
    });
    area.st.loot = Some(loot);
    guid
}

/// Check whether an item class can drop.
fn is_item_class_eligible(
    tables: &ItemTables,
    seed: &mut Seed,
    skip_rarity_roll: bool,
    mut item_level: i32,
    row: &ItemRow,
    type_filter: i32,
) -> bool {
    if item_level <= 0 {
        item_level = 1;
    }
    if !(row.spawnable() && !row.quest() && i32::from(row.level()) <= item_level) {
        return false;
    }
    if !skip_rarity_roll {
        let act = crate::quest::act_of_level(item_level) as i32;
        let delta = i32::from(tables.base_rarity(row)).wrapping_sub(act);
        if delta > 0 && seed.draw_below(delta) != 0 {
            return false;
        }
    }
    type_filter == -1 || row.item_type() == type_filter
}

/// Roll an eligible armor class.
pub(crate) fn roll_armor_item_class(
    tables: &ItemTables,
    expansion: bool,
    seed: &mut Seed,
    item_level: i32,
    type_filter: i32,
    skip_rarity_roll: bool,
) -> Option<i32> {
    let start = tables.weapons;
    let end = (start + tables.armor).min(tables.items.len());
    let mut candidates = Vec::new();
    for idx in start..end {
        let row = &tables.items[idx];
        if is_item_class_eligible(tables, seed, skip_rarity_roll, item_level, row, type_filter)
            && (expansion || row.version() < 100)
            && candidates.len() < 0x3ff
        {
            candidates.push(idx as i32);
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let pick = seed.draw_below(candidates.len() as i32) as usize;
    candidates.get(pick).copied()
}

/// Roll an eligible weapon class.
pub(crate) fn roll_weapon_item_class(
    tables: &ItemTables,
    expansion: bool,
    seed: &mut Seed,
    item_level: i32,
    type_filter: i32,
    skip_rarity_roll: bool,
) -> Option<i32> {
    let end = tables.weapons.min(tables.items.len());
    let mut candidates = Vec::new();
    for idx in 0..end {
        let row = &tables.items[idx];
        if is_item_class_eligible(tables, seed, skip_rarity_roll, item_level, row, type_filter)
            && (expansion || row.version() < 100)
            && candidates.len() < 0x3ff
        {
            candidates.push(idx as i32);
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let pick = seed.draw_below(candidates.len() as i32) as usize;
    candidates.get(pick).copied()
}

/// Roll an eligible miscellaneous item class.
pub(crate) fn roll_misc_item_class(
    tables: &ItemTables,
    expansion: bool,
    seed: &mut Seed,
    item_level: i32,
    type_filter: i32,
    skip_rarity_roll: bool,
    is_monster_drop: bool,
) -> Option<i32> {
    let start = (tables.weapons + tables.armor).min(tables.items.len());
    let mut candidates = Vec::new();
    for idx in start..tables.items.len() {
        let row = &tables.items[idx];
        if (is_monster_drop || row.item_type() != 0x28)
            && is_item_class_eligible(tables, seed, skip_rarity_roll, item_level, row, type_filter)
            && (expansion || row.version() < 100)
            && candidates.len() < 0x3ff
        {
            candidates.push(idx as i32);
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let pick = seed.draw_below(candidates.len() as i32) as usize;
    candidates.get(pick).copied()
}

/// Select an item class for the drop level.
pub(crate) fn roll_item_class_by_level(
    tables: &ItemTables,
    expansion: bool,
    seed: &mut Seed,
    type_filter: i32,
    skip_rarity_roll: bool,
    is_monster_drop: bool,
    item_level: i32,
) -> Option<i32> {
    if item_level > 0x41 {
        return None;
    }
    let half = item_level >> 1;
    let weapon_chance = half + if item_level % 2 != 0 { 0xb } else { 10 };
    let gold_cut = 0x41 - item_level;
    let armor_cut = half + 5 + gold_cut;
    let roll = seed.draw_below(100) as i32;
    if roll < gold_cut {
        tables.class_from_code(u32::from_le_bytes(*b"gld "))
    } else if roll < armor_cut {
        roll_armor_item_class(tables, expansion, seed, item_level, type_filter, skip_rarity_roll)
    } else if roll < armor_cut + weapon_chance {
        roll_weapon_item_class(tables, expansion, seed, item_level, type_filter, skip_rarity_roll)
    } else {
        roll_misc_item_class(tables, expansion, seed, item_level, type_filter, skip_rarity_roll, is_monster_drop)
    }
}

/// Create an armor stand drop.
pub(crate) fn drop_armor_stand_item(
    world: &mut World<'_>,
    area: &mut Area,
    object_guid: u32,
) -> Option<u32> {
    let (room, obj_class, obj_pos) = {
        let obj = world.object(object_guid)?;
        (obj.room, obj.class, obj.position)
    };
    let level = world.rooms.get(room)?.level;
    let (difficulty, expansion) = (area.st.rules.difficulty, area.st.rules.expansion);
    let mut item_level = world.population.monster_level_for_difficulty(level, difficulty, expansion);
    if item_level > 1 {
        item_level -= 1;
    }
    let mut loot = area.st.loot.take()?;
    let data = Arc::clone(&loot.data);
    let class_id = if let Some(active) = world.population.active_mut(room) {
        roll_armor_item_class(&data.tables, expansion, &mut active.seed, item_level, -1, false)
    } else {
        roll_armor_item_class(&data.tables, expansion, &mut world.population.control_seed(), item_level, -1, false)
    };
    let guid = class_id.and_then(|class_id| {
        // Find a free drop position near the stand.
        let (spot_room, pos) = loot.find_best_spot(&area.st.map, Some(world.global_room(room) as u32), (obj_pos[0], obj_pos[1]))?;
        // Mark the item as added (0x40) with quality unset (0).
        let ctx = generate::drop_context(class_id, quality::INVALID, -1, 0x40, obj_class, item_level, pos, expansion, difficulty);
        let item = loot.generate_ground_item(&ctx)?;
        let g = item.guid;
        loot.put_treasure(&mut area.st.map, item, spot_room);
        Some(g)
    });
    area.st.loot = Some(loot);
    guid
}

/// Create a weapon rack drop.
pub(crate) fn drop_weapon_rack_item(
    world: &mut World<'_>,
    area: &mut Area,
    object_guid: u32,
) -> Option<u32> {
    let (room, obj_class, obj_pos) = {
        let obj = world.object(object_guid)?;
        (obj.room, obj.class, obj.position)
    };
    let level = world.rooms.get(room)?.level;
    let (difficulty, expansion) = (area.st.rules.difficulty, area.st.rules.expansion);
    let mut item_level = world.population.monster_level_for_difficulty(level, difficulty, expansion);
    if item_level > 1 {
        item_level -= 1;
    }
    let mut loot = area.st.loot.take()?;
    let data = Arc::clone(&loot.data);
    let class_id = {
        let roll_with = |room_seed: &mut Seed| {
            let mut rolled = None;
            for _ in 0..6 {
                rolled = roll_weapon_item_class(&data.tables, expansion, room_seed, item_level, -1, false);
                if let Some(id) = rolled
                    && data.tables.item(id).is_some_and(|row| row.bitfield1() & 0x02 != 0)
                {
                    break;
                }
            }
            rolled
        };
        if let Some(active) = world.population.active_mut(room) {
            roll_with(&mut active.seed)
        } else {
            roll_with(&mut world.population.control_seed())
        }
    };
    let guid = class_id.and_then(|class_id| {
        // Find a free drop position near the rack.
        let (spot_room, pos) = loot.find_best_spot(&area.st.map, Some(world.global_room(room) as u32), (obj_pos[0], obj_pos[1]))?;
        // Mark the item as added (0x40) with quality unset (0).
        let ctx = generate::drop_context(class_id, quality::INVALID, -1, 0x40, obj_class, item_level, pos, expansion, difficulty);
        let item = loot.generate_ground_item(&ctx)?;
        let g = item.guid;
        loot.put_treasure(&mut area.st.map, item, spot_room);
        Some(g)
    });
    area.st.loot = Some(loot);
    guid
}

/// Place a random item from a room's item grid.
pub(crate) fn drop_random_item_in_room(
    world: &mut World<'_>,
    area: &mut Area,
    room: usize,
    pos: [i32; 2],
) -> Option<u32> {
    let level = world.rooms.get(room)?.level;
    let (difficulty, expansion) = (area.st.rules.difficulty, area.st.rules.expansion);
    let mut item_level = world.population.monster_level_for_difficulty(level, difficulty, expansion);
    if item_level > 1 {
        item_level -= 1;
    }
    if item_level >= 0x41 {
        item_level = 0x40;
    }
    let mut loot = area.st.loot.take()?;
    let data = Arc::clone(&loot.data);
    let class_id = if let Some(active) = world.population.active_mut(room) {
        roll_item_class_by_level(&data.tables, expansion, &mut active.seed, -1, false, false, item_level)
    } else {
        roll_item_class_by_level(&data.tables, expansion, &mut world.population.control_seed(), -1, false, false, item_level)
    };
    let guid = class_id.and_then(|class_id| {
        let ctx = generate::drop_context(class_id, quality::INVALID, -1, 0, 0, item_level, (pos[0], pos[1]), expansion, difficulty);
        let item = loot.generate_ground_item(&ctx)?;
        let g = item.guid;
        for step in &item.unported {
            loot.unported.push((item.guid, step));
        }
        loot.items.push(GroundItem::new(item, Some(world.global_room(room) as u32)));
        Some(g)
    });
    area.st.loot = Some(loot);
    guid
}

/// Reset book and scroll skill counts, then add quantities from the inventory page. Queue 0x22 for
/// each reset and addition on the owning client.
pub(crate) fn rebuild_book_quantities(area: &mut Area, game: &mut Game, client: usize) {
    let Some(player_guid) = game.clients.get(client).map(|c| c.guid) else { return };
    let Some(loot) = area.st.loot.as_mut() else { return };
    let data = Arc::clone(&loot.data);
    let mut unported = Vec::new();
    let packets: Vec<Vec<u8>> = {
        let inventory = loot.inventory(client);
        inventory.rebuild_book_scroll_skill_quantities(&data.tables, &data.skill_rules, player_guid, &mut unported);
        std::mem::take(&mut inventory.direct)
    };
    loot.unported.extend(unported);
    if let Some(c) = game.clients.get_mut(client) {
        for packet in packets {
            c.queue_packet(&packet);
        }
    }
}

/// Live `quest::Seeds` adapter backed by `World` + `Area` + `Game` so quest object operates,
/// event 7 callbacks, and the Cow Portal recipe can read player seeds/positions and spawn items,
/// objects, portals and missiles synchronously.
pub(crate) struct QuestWorldSeeds<'w, 'a, 's> {
    pub(crate) world: &'w mut World<'a>,
    pub(crate) area: &'w mut Area,
    #[allow(dead_code)]
    pub(crate) game: &'w mut Game,
    pub(crate) linked_objects: Vec<u32>,
    pub(crate) pending_attachments: Vec<(u32, i32)>,
    _marker: std::marker::PhantomData<&'s ()>,
}

impl<'w, 'a, 's> QuestWorldSeeds<'w, 'a, 's> {
    pub(crate) fn new(world: &'w mut World<'a>, area: &'w mut Area, game: &'w mut Game) -> Self {
        Self {
            world,
            area,
            game,
            linked_objects: Vec::new(),
            pending_attachments: Vec::new(),
            _marker: std::marker::PhantomData,
        }
    }

    /// Commit object initializers and quest attachments recorded while `area.st.quests` was
    /// taken out, and return any newly created objects to link onto clients.
    pub(crate) fn finish(self, quests: &mut Quests) -> Vec<u32> {
        // The exit displays the previous mode. Its initializer advances only the quest's
        // mode, and the rest of the population view may predate this callback.
        let view = &self.world.population.quest_view.act45;
        if view.a5q6_present
            && self.linked_objects.iter().any(|&guid| {
                self.world.object(guid).is_some_and(|o| o.class == a5q6::LAST_PORTAL && o.shape.init == 77)
            })
            && let Some(index) = quests.find(int::EVE)
        {
            quests.list[index].sp.a5q6.last_portal_mode = view.a5q6_last_portal_mode;
        }
        // The marker creates the ice between population passes. Apply only its initializer
        // against the current quest state before the next refresh replaces the view.
        let ice = view.a5q3_frozen_preset_guid;
        if self.linked_objects.contains(&ice)
            && self.world.object(ice).is_some_and(|o| o.shape.init == 74)
            && let Some(object) = quests.unit(qunit::OBJECT, ice)
        {
            self.world.population.quest_view.act45.a5q3_notify_prev2 = false;
            a5q3::init_frozen_anya(quests, object);
        }
        for (guid, quest_id) in self.pending_attachments {
            if let Ok(id) = u8::try_from(quest_id) {
                quests.attach(guid, id);
            }
        }
        self.linked_objects
    }
}

impl Seeds for QuestWorldSeeds<'_, '_, '_> {
    fn player_seed(&mut self, client: usize) -> Option<&mut Seed> {
        self.area
            .st
            .units
            .iter_mut()
            .find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))
            .map(|u| &mut u.seed)
    }

    fn has_waypoint(&mut self, client: usize, level: i32) -> bool {
        let Some(id) = self.world.waypoint_id(level) else { return false };
        self.world
            .waypoints(client)
            .is_some_and(|words| super::object_ops::check_waypoint(words, id))
    }

    fn portal_level(&mut self, client: usize) -> Option<i32> {
        self.world.player_portal_level(client)
    }

    fn player_alive(&mut self, client: usize) -> bool {
        self.area.st.player_alive(client)
    }

    fn player_near(&mut self, object: UnitRef, max_distance: i32) -> bool {
        if object.unit_type != UNIT_OBJECT {
            return false;
        }
        let Some(obj) = self.world.object(object.guid) else { return false };
        let origin = obj.position.map(|v| v as u16);
        let room = self.world.global_room(obj.room) as u32;
        self.area
            .st
            .units
            .iter()
            .filter(|u| u.kind == UNIT_PLAYER && u.room == Some(room))
            .any(|u| {
                let at = [u.pos.0 as u16, u.pos.1 as u16];
                crate::path::unit_distance(at, PLAYER_SIZE, origin, obj.shape.size[0]) < max_distance
            })
    }

    fn player_body_near_room(&mut self, room: u32) -> bool {
        let Some(local) = self.world.local_room(room as usize) else { return false };
        let adjacent = self.world.adjacent(local);
        self.area.st.combat.corpses.iter().any(|body| {
            body.room_link != 0
                && body.room.and_then(|r| self.world.local_room(r as usize)).is_some_and(|r| adjacent.contains(&r))
        })
    }

    fn nearby_room(&mut self, from: u32, x: i32, y: i32) -> Option<u32> {
        self.area.st.map.find_better_nearby_room(Some(from as usize), x, y).map(|r| r as u32)
    }

    fn room_at(&mut self, _act: u8, x: i32, y: i32) -> Option<u32> {
        self.world.room_at([x, y]).map(|r| self.world.global_room(r) as u32)
    }

    fn spawn_replacement_jerhyn(&mut self, room: u32, point: [i32; 2]) -> Option<(Target, [i32; 2])> {
        // Start in the blocker's room even when the offset crosses a room boundary.
        let (found, home) = super::act45_live::find_spawnable_location(self.area.map(), room as usize, point, 3, 0x100, 100)?;
        self.world.population.active(self.world.local_room(found)?)?;
        let jerhyn = a2q4::try_jerhyn_at(self, found as u32, home)?;
        self.area.init_quest_monster_flags(jerhyn.guid);
        Some((jerhyn, home))
    }

    fn is_boss(&mut self, unit: UnitRef) -> bool {
        self.area.st.is_boss(unit)
    }

    fn boss_drop_level(&mut self, unit: UnitRef) -> Option<i32> {
        self.area.st.boss_drop_level(unit)
    }

    fn remove_quest_item_now(&mut self, client: usize, code: u32) {
        self.area.remove_quest_item(self.game, client, code);
    }

    fn reward_quest_item_guid(&mut self, client: usize, code: u32) -> Option<u32> {
        self.area.reward_item_in_inventory(self.game, Some(self.world), client, code, 0, quality::NORMAL as u8, true)
            .map(|(_, guid)| guid)
    }

    fn reward_item_now(&mut self, client: usize, code: u32, level: i32, quality: u8, must_drop: bool) -> Option<u32> {
        self.area.reward_item_in_inventory(self.game, Some(self.world), client, code, level, quality, must_drop)
            .map(|(code, _)| code)
    }

    fn drop_sound(&mut self, code: u32) -> u16 {
        let Some(loot) = self.area.st.loot.as_ref() else { return 0 };
        let Some(class_id) = loot.data.tables.class_from_code(code) else { return 0 };
        loot.data.tables.item(class_id).map_or(0, |row| row.drop_sound())
    }

    fn collides(&mut self, unit: UnitRef, x: i32, y: i32, mask: u32) -> bool {
        let room = resolve_unit_pos_room(self.world, self.area, unit).map(|(_, r)| r as usize);
        self.area.map().check_vector(room, x, y, 2, 2, mask as u16) != 0
    }

    fn monsters_near(
        &mut self,
        rooms_of: UnitRef,
        class: i32,
        near: UnitRef,
        max_distance: i32,
        modes: crate::quest::ModeFilter,
    ) -> Vec<Target> {
        super::act45_live::monsters_near_in_world(self.world, self.area, rooms_of, class, near, max_distance, modes)
    }

    fn spawn_portal(&mut self, spawn: &Spawn, placement: PortalReturn) -> Option<Target> {
        super::act45_live::spawn_with_portal_return(
            self.world, self.area, self.game, spawn, placement, &mut self.linked_objects, &mut self.pending_attachments,
        )
    }

    fn roll_chest_now(&mut self, object: UnitRef, client: usize) -> bool {
        if self.world.object(object.guid).is_none() {
            return false;
        }
        // Only this chest can consume the next cells and game draws.
        let pending = std::mem::take(&mut self.world.object_requests);
        self.world.object_requests.push(ObjectRequest::ChestDrops {
            guid: object.guid,
            client: Some(client),
            count: 1,
            quality: quality::MAGIC,
            retry_magic: false,
        });
        crate::character::live_world::run_object_drops(self.world, &mut self.area.st, self.game);
        self.world.object_requests = pending;
        true
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        match spawn {
            // A deferred monster reward still takes its level from the monster.
            Spawn::ItemDrop { at, .. } if at.unit_type == qunit::MONSTER => self.area.st.spawn(spawn),
            Spawn::ItemDrop { at, code, level, quality: item_quality } => {
                let (pos, room) = resolve_unit_pos_room(self.world, self.area, *at)?;
                let expansion = self.area.st.rules.expansion;
                let difficulty = self.area.st.rules.difficulty;
                let ilvl = if *level <= 0 {
                    let lvl_id = self.world.local_room(room as usize).map_or(1, |r| self.world.rooms[r].level);
                    self.world.population.monster_level_for_difficulty(lvl_id, difficulty, expansion).max(1)
                } else {
                    *level
                };
                let mut loot = self.area.st.loot.take()?;
                let Some(class_id) = loot.data.tables.class_from_code(*code) else {
                    self.area.st.loot = Some(loot);
                    return None;
                };
                // Find a free drop cell before creating the item.
                let Some((room, drop_pos)) = loot.find_best_spot(&self.area.st.map, Some(room), pos) else {
                    self.area.st.loot = Some(loot);
                    return None;
                };
                let q = i32::from(*item_quality).max(quality::NORMAL);
                let ctx = generate::drop_context(class_id, q, -1, 0, -1, ilvl, drop_pos, expansion, difficulty);
                let item = loot.generate_ground_item(&ctx);
                let target = item.map(|item| {
                    let guid = item.guid;
                    loot.put_treasure(&mut self.area.st.map, item, room);
                    Target { guid, class: class_id, unit_type: qunit::ITEM, mode: 3, room: Some(room), x: drop_pos.0, y: drop_pos.1, ..Target::default() }
                });
                self.area.st.loot = Some(loot);
                target
            }
            Spawn::Object { class, room, x, y, mode } => {
                let r = self.world.local_room((*room)? as usize)?;
                let act = crate::quest::act_of_level(self.world.town_level);
                let (base, len) = (self.world.room_base, self.world.rooms.len());
                let guid = self
                    .area
                    .map_mut()
                    .with_act_slice(base, len, act, |local_map| self.world.create_object(local_map, *class, [*x, *y], r, i32::from(*mode)))
                    .ok()?;
                self.linked_objects.push(guid);
                Some(Target {
                    guid,
                    class: *class,
                    unit_type: qunit::OBJECT,
                    mode: *mode,
                    room: Some(self.world.global_room(r) as u32),
                    x: *x,
                    y: *y,
                    ..Target::default()
                })
            }
            Spawn::Missile { class, source, x, y } => {
                let owner = self
                    .area
                    .st
                    .units
                    .iter()
                    .find(|u| u.kind == u32::from(source.unit_type) && u.guid == source.guid)
                    .map(|u| u.id)?;
                if *class == a1q4::MISSILE_CAIRNSTONES {
                    let (guid, room) = self.area.with_ctx(|ctx| ctx.launch_cairn_stones(owner, (*x, *y)))?;
                    return Some(Target {
                        guid, class: *class, unit_type: qunit::MISSILE, room: Some(room as u32), x: *x, y: *y, ..Target::default()
                    });
                }
                // The Countess actor owns the effect, but the missile and its gold start at the chest.
                let room = if *class == a1q5::MISSILE_TOWER_CHEST_SPAWNER {
                    let from = self.area.st.units[owner as usize].room?;
                    Some(self.area.st.map.find_better_nearby_room(Some(from as usize), *x, *y)? as u32)
                } else {
                    None
                };
                let args = MissileArgs {
                    id: *class as usize,
                    skill: 0,
                    level: 1,
                    origin: room.map(|_| (*x, *y)),
                    aim: (*x, *y),
                    activate: None,
                    flag2: false,
                    quantity: 0,
                    velocity: None,
                    frames: None,
                    sub_loop: None,
                };
                let guid = self.area.with_ctx(|ctx| ctx.creating_missile(owner, &args))?;
                if let Some(room) = room {
                    self.area.st.combat.extra.portal_rooms.insert(room as usize);
                }
                Some(Target { guid, class: *class, unit_type: qunit::MISSILE, room, x: *x, y: *y, ..Target::default() })
            }
            other => super::act45_live::spawn_world_unit(
                self.world,
                self.area,
                self.game,
                other,
                &mut self.linked_objects,
                &mut self.pending_attachments,
            ),
        }
    }
}

fn resolve_unit_pos_room(world: &World<'_>, area: &Area, unit: UnitRef) -> Option<((i32, i32), u32)> {
    if unit.unit_type == qunit::OBJECT {
        let obj = world.object(unit.guid)?;
        return Some(((obj.position[0], obj.position[1]), world.global_room(obj.room) as u32));
    }
    let u = area.st.units.iter().find(|u| u.kind == u32::from(unit.unit_type) && u.guid == unit.guid)?;
    Some((u.pos, u.room?))
}

/// Sync live player room/level/position/quest-items into `quests` before running a quest object
/// operate or cube hook.
pub(crate) fn sync_quest_players(world: &World<'_>, area: &Area, quests: &mut Quests) {
    super::act45_live::sync_live_quest_state(world, area, quests);
    crate::monster::live::quest_hooks::sync_quest_trades(quests, area.st.loot.as_ref(), &area.st.units);
    for p in &mut quests.players {
        if p.left {
            continue;
        }
        if let Some(u) = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(p.client)) {
            p.x = u.pos.0;
            p.y = u.pos.1;
            p.room = u.room;
            if let Some(level) = u.room.and_then(|r| {
                world
                    .local_room(r as usize)
                    .map(|lr| world.rooms[lr].level)
                    .or_else(|| quests.room_levels.get(&r).copied())
            }) {
                p.level = Some(level);
                let act = crate::quest::act_of_level(level);
                p.client_act = act;
                if let Some(slot) = quests.acts_loaded.get_mut(usize::from(act)) {
                    *slot = true;
                }
            }
        }
    }
}

/// Sync live player state (including party membership and authoritative room from `Game`)
/// and room adjacency into `quests`.
pub(crate) fn sync_quest_state(world: &World<'_>, area: &Area, game: &Game, quests: &mut Quests) {
    sync_quest_players(world, area, quests);
    for p in &mut quests.players {
        if p.left {
            continue;
        }
        if let Some(client) = game.clients.get(p.client) {
            p.party = client.party_id;
            if let Some(room) = client.current_unit_room() {
                p.room = Some(room);
                let level = world
                    .local_room(room as usize)
                    .map(|lr| world.rooms[lr].level)
                    .or_else(|| quests.room_levels.get(&room).copied());
                if let Some(level) = level {
                    p.level = Some(level);
                    let act = crate::quest::act_of_level(level);
                    p.client_act = act;
                    if let Some(slot) = quests.acts_loaded.get_mut(usize::from(act)) {
                        *slot = true;
                    }
                }
            }
        }
    }
}

/// Synchronize party, room, inventory and act state before notifying quests of area entry. Send
/// quest and optional town introduction packets before room changes and apply resulting object
/// requests.
pub(crate) fn on_player_entered_area(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    index: usize,
    new_room: Option<usize>,
    old_level: i32,
    new_level: i32,
    include_town_intro: bool,
) -> io::Result<()> {
    let Some(mut quests) = area.st.quests.take() else { return Ok(()) };
    sync_quest_state(world, area, game, &mut quests);
    let Some(player) = quests.player_by_client(index) else {
        area.st.quests = Some(quests);
        return Ok(());
    };
    quests.players[player].level = Some(new_level);
    if let Some(r) = new_room {
        quests.players[player].room = Some(r as u32);
    }
    if new_level > 0 {
        quests.players[player].client_act = crate::quest::act_of_level(new_level);
    }
    let linked = if old_level != new_level {
        let mut seeds = QuestWorldSeeds::new(world, area, game);
        quests.on_player_entered_area(player, old_level, new_level, &mut seeds);
        if include_town_intro {
            crate::quest::hooks::on_town_entered(&mut quests, player, new_level);
        }
        seeds.linked_objects
    } else {
        Vec::new()
    };
    for (to, packet) in quests.drain() {
        if let Some(c) = game.clients.get_mut(to) {
            c.queue_packet(&packet);
        }
    }
    let requests = std::mem::take(&mut quests.requests);
    area.st.quests = Some(quests);
    if !linked.is_empty() {
        super::host::link_objects(world, game, &linked);
    }
    for req in requests {
        if !apply_quest_object_request(world, area, game, &req)?
            && let Some(q) = area.st.quests.as_mut()
        {
            q.requests.push(req);
        }
    }
    Ok(())
}

/// An active portal on Durance 3 lets players who completed The Guardian enter the Pandemonium
/// Fortress and unlock its waypoint.
pub(crate) fn portal_to_act4(quests: &mut Quests, player: usize, client: usize, level: i32) {
    use crate::quest::{qs, real};
    if !quests.qget(player, real::GUARDIAN, qs::JUST_COMPLETED) && !quests.qget(player, real::GUARDIAN, qs::COMPLETED) {
        return;
    }
    qhooks::hell_portal_act_change(quests, player, level);
    if level == LEVEL_DURANCE_OF_HATE_3 {
        quests.request(Request::EnableWaypoint { client, level: LEVEL_PANDEMONIUM_FORTRESS });
        quests.request(Request::InitLevel { client, level: LEVEL_PANDEMONIUM_FORTRESS });
    }
}

/// The level of the red portal to Act IV and its destination.
const LEVEL_DURANCE_OF_HATE_3: i32 = 102;
const LEVEL_PANDEMONIUM_FORTRESS: i32 = 103;

/// Travel needs the live player path. The Worldstone gate releases its room after travel.
pub(crate) struct RoomStairs {
    pub(crate) client: usize,
    pub(crate) room: u32,
    pub(crate) release_room: bool,
}

pub(crate) enum ObjectTravel {
    Stairs(RoomStairs),
    /// Reveal the town to the traveler before sending the ending cinematic.
    TyraelExit { client: usize, level: i32, packets: Vec<(usize, Vec<u8>)> },
}

/// Dispatch a quest object operate (`ObjectRequest::QuestOperate`) through `crate::quest::*`.
pub(crate) fn dispatch_quest_operate(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    guid: u32,
    client: usize,
    operate_fn: u8,
) -> io::Result<Option<ObjectTravel>> {
    area.sync_players_in(game);
    let Some(obj) = world.object(guid).cloned() else { return Ok(None) };
    let Some(mut quests) = area.st.quests.take() else { return Ok(None) };
    sync_quest_players(world, area, &mut quests);
    let Some(player) = quests.player_by_client(client) else {
        area.st.quests = Some(quests);
        return Ok(None);
    };
    let target = Target {
        guid: obj.guid,
        class: obj.class,
        unit_type: qunit::OBJECT,
        mode: obj.mode,
        room: Some(world.global_room(obj.room) as u32),
        x: obj.position[0],
        y: obj.position[1],
        ..Target::default()
    };
    let op = ObjectOperate {
        player,
        object: target,
        has_mode1: obj.shape.modes[1] != 0,
        frame_count1: obj.shape.frame_cnt[1],
    };
    let frame_cnt3 = obj.shape.frame_cnt[3];
    let level = world.rooms[obj.room].level;
    let first = quests.requests.len();
    let mut deferred_packets = Vec::new();
    let linked = {
        let mut seeds = QuestWorldSeeds::new(world, area, game);
        match operate_fn {
            operate::READ_TOWER_TOME => {
                a1q5::read_tower_tome(&mut quests, player, target, op.frame_count1);
            }
            operate::CAIRN_STONE => {
                a1q4::activate_cairn_stone(&mut quests, &op, &mut seeds);
            }
            operate::CAIN_GIBBET => {
                a1q4::open_cain_gibbet(&mut quests, &op);
            }
            operate::INIFUSS_TREE => {
                a1q4::activate_inifuss_tree(&mut quests, &op, &mut seeds);
            }
            operate::USE_MALUS => {
                a1q3::use_malus(&mut quests, player, target, &mut seeds);
            }
            operate::TAINTED_SUN_ALTAR => {
                acts::activate_tainted_sun_altar(&mut quests, &op, &mut seeds);
            }
            operate::HORADRIC_ORIFICE => {
                a2q6::use_horadric_orifice(&mut quests, &op);
            }
            operate::LAM_ESEN_TOME => {
                a3q1::activate_tome(&mut quests, &op, &mut seeds);
            }
            operate::GIDBINN => {
                a3q3::activate_gidbinn(&mut quests, &op);
            }
            operate::CUBE_CHEST => {
                a2q2::open_cube_chest(&mut quests, &op, &mut seeds);
            }
            operate::SCROLL_CHEST => {
                a2q2::open_scroll_chest(&mut quests, &op, &mut seeds);
            }
            operate::STAFF_CHEST => {
                a2q2::open_staff_chest(&mut quests, &op, &mut seeds);
            }
            operate::HORAZONS_JOURNAL => {
                a2q4::read_horazons_journal(&mut quests, &op);
            }
            operate::SEWER_STAIRS => {
                a3q2::use_stair_direct(&mut quests, &op);
            }
            operate::SEWER_LEVER => {
                a3q2::pull_sewer_lever(&mut quests, &op);
            }
            operate::HELLFORGE => {
                let first_packet = quests.out.len();
                a4q3::hellforge_smash(&mut quests, &op, frame_cnt3);
                // Striking the opened forge consumes the party's items before announcing
                // completion. Placement announces progress before consuming the stone.
                if op.object.mode == 2 {
                    deferred_packets = quests.out.split_off(first_packet);
                }
            }
            operate::DIABLO_SEAL_KILL_CHAOS => {
                a4q2::seal_activate(&mut quests, &op);
            }
            operate::COMPELLING_ORB => {
                a3q5::smash_compelling_orb(&mut quests, &op);
            }
            operate::DIABLO_SEAL_GLOW_1 => {
                a4q2::seal_create_glow(&mut quests, &op, 1, &mut seeds);
            }
            operate::DIABLO_SEAL_GLOW_2 => {
                a4q2::seal_create_glow(&mut quests, &op, 2, &mut seeds);
            }
            operate::DIABLO_SEAL_GLOW_3 => {
                a4q2::seal_create_glow(&mut quests, &op, 3, &mut seeds);
            }
            operate::KHALIM_HEART_CHEST => {
                a3q2::open_heart_chest(&mut quests, &op, &mut seeds);
            }
            operate::KHALIM_EYE_CHEST => {
                a3q2::open_eye_chest(&mut quests, &op, &mut seeds);
            }
            operate::KHALIM_BRAIN_CHEST => {
                a3q2::open_brain_chest(&mut quests, &op, &mut seeds);
            }
            operate::ANCIENTS_SOUND_1 | operate::ANCIENTS_SOUND_2 | operate::ANCIENTS_SOUND_3 => {
                a5q5::trigger_sound(&mut quests, &op);
            }
            operate::ANCIENTS_ALTAR => {
                a5q5::altar_activate(&mut quests, &op, &mut seeds);
            }
            operate::WORLDSTONE_PORTAL => {
                a5q5::worldstone_portal_activate(&mut quests, &op);
            }
            operate::RESCUE_ANYA => {
                a5q3::rescue_anya(&mut quests, &op, &mut seeds);
            }
            operate::ANCIENTS_STATE_QUERY => {
                a5q5::quest_state_query(&mut quests, &op);
            }
            operate::WORLDSTONE_LEVEL => {
                a5q6::worldstone_level_transition(&mut quests, &op);
            }
            operate::WORLDSTONE_STAIR => {
                a5q5::worldstone_stair_portal(&mut quests, &op);
            }
            operate::TYRAEL_END_PORTAL => {
                let first_packet = quests.out.len();
                a5q6::tyrael_portal_to_end(&mut quests, &op);
                deferred_packets = quests.out.split_off(first_packet);
            }
            operate::PANDEMONIUM_GATE => {
                a4q2::pandemonium_fortress_gate(&mut quests, &op);
            }
            operate::PORTAL_TO_ACT4 => {
                // Only this gate's quest record and cinematic follow the relic removals.
                let first_packet = quests.out.len();
                portal_to_act4(&mut quests, player, client, level);
                deferred_packets = quests.out.split_off(first_packet);
            }
            _ => {}
        }
        seeds.finish(&mut quests)
    };
    for (to, packet) in quests.drain() {
        if let Some(c) = game.clients.get_mut(to) {
            c.queue_packet(&packet);
        }
    }
    let requests = take_requests(&mut quests);
    area.st.quests = Some(quests);
    if !linked.is_empty() {
        super::host::link_objects(world, game, &linked);
    }
    // Only the current operation can move the player here. Older requests still belong
    // to the host's ordered quest pass, even when they concern the same player.
    let mut travel = None;
    for (i, req) in requests.into_iter().enumerate() {
        if i >= first && operate_fn == operate::TYRAEL_END_PORTAL
            && let Request::InitLevel { client, level } = req
            && level == world.town_level
        {
            travel = Some(ObjectTravel::TyraelExit { client, level, packets: std::mem::take(&mut deferred_packets) });
            continue;
        }
        if i >= first && let Request::TakeRoomStairs { client, room: Some(room) } = req {
            travel = Some(ObjectTravel::Stairs(RoomStairs { client, room, release_room: false }));
            continue;
        }
        if let Request::RoomPortalFlag { room, on: false } = req
            && let Some(ObjectTravel::Stairs(stairs)) = &mut travel
            && stairs.room == room
        {
            stairs.release_room = true;
            continue;
        }
        if !apply_quest_object_request(world, area, game, &req)? {
            // Re-queue unhandled requests so the host's `apply_quest_requests` processes them.
            if let Some(q) = area.st.quests.as_mut() {
                q.requests.push(req);
            }
        } else if i >= first && operate_fn == operate::TAINTED_SUN_ALTAR
            && matches!(req, Request::SetMode { unit, .. } if unit == target.unit())
        {
            // Opening the altar links it before the completion sounds link their players.
            super::host::flush_object_updates(world, game);
        }
    }
    for (to, packet) in deferred_packets {
        if let Some(c) = game.clients.get_mut(to) {
            c.queue_packet(&packet);
        }
    }
    Ok(travel)
}

/// Orb Mist starts the destination animation on impact, or immediately if creation failed.
fn open_orb_destination(world: &mut World<'_>, guid: u32, frame: u32) {
    let Some(object) = world.object(guid).filter(|o| o.mode == 0) else { return };
    let delay = object.shape.frame_cnt[1] >> 8;
    world.change_object_mode(guid, 1);
    world.set_object_event(guid, slot::OPEN, frame.wrapping_add(delay));
}

/// Apply hits in flight order in their own act before object timers and room retirement.
pub(super) fn apply_missile_object_hits(world: &mut World<'_>, area: &mut Area, frame: u32) {
    area.st.combat.extra.object_hits.retain(|&(room, hit)| {
        let Some(local) = world.local_room(room) else { return true };
        match hit {
            MissileObjectHit::ReleaseRoom => world.portal_hold[local] = false,
            MissileObjectHit::ActivateObject(guid) => {
                if let Some(destination) = world.object(guid).map(|o| o.room) {
                    world.portal_hold[destination] = false;
                    open_orb_destination(world, guid, frame);
                }
            }
        }
        false
    });
}

/// The missile scatters gold around its own cell. Potions use the level of the
/// chest, while gold takes its level from the room the drop search reached.
fn tower_drop(world: &World<'_>, st: &mut State, room: usize, at: (i32, i32), code: u32) {
    let Some(loot) = st.loot.as_mut() else { return };
    let Some(class) = loot.data.tables.class_from_code(code) else { return };
    let Some((found, pos)) = crate::item::drop_spot::find_best_spot_to_spawn_item(
        &st.map, loot.data.field.as_ref(), Some(room), at,
    ) else { return };
    let level_room = if code == u32::from_le_bytes(*b"gld ") { found } else { room };
    let Some(local) = world.local_room(level_room) else { return };
    let (difficulty, expansion) = (st.rules.difficulty, st.rules.expansion);
    let level = world.population.monster_level_for_difficulty(world.rooms[local].level, difficulty, expansion);
    let ctx = generate::drop_context(class, quality::NORMAL, 0, 0, -1, level, pos, expansion, difficulty);
    if let Some(item) = loot.generate_ground_item(&ctx) {
        loot.put_treasure(&mut st.map, item, found as u32);
    }
}

/// A missile opens a neutral chest without an attacker, a key check or a trap callback.
fn open_tower_chest(world: &mut World<'_>, st: &mut State, game: &Game, guid: u32) {
    let Some(object) = world.object(guid).filter(|o| o.mode == 0) else { return };
    let room = world.global_room(object.room);
    let at = (object.position[0], object.position[1]);
    let act = crate::quest::act_of_level(world.rooms[object.room].level);
    let delay = (object.shape.modes[1] != 0).then(|| object.shape.mode_end(1));
    // Resolve these rolls before the potions, leaving other object requests for their usual pass.
    let pending = std::mem::take(&mut world.object_requests);
    world.object_requests.push(ObjectRequest::ChestDrops {
        guid,
        client: None,
        count: 3,
        quality: quality::MAGIC,
        retry_magic: false,
    });
    crate::character::live_world::run_object_drops(world, st, game);
    world.object_requests = pending;

    let tier = b'1' + (act + if st.rules.difficulty > 0 { 2 } else { 0 }).min(3);
    for kind in [b'h', b'm'] {
        let code = u32::from_le_bytes([kind, b'p', tier, b' ']);
        world.object_mut(guid).expect("chest remains during loot rolls").drop_code = code;
        for _ in 0..2 {
            tower_drop(world, st, room, at, code);
        }
    }
    if let Some(delay) = delay {
        world.change_object_mode(guid, 1);
        world.set_object_event(guid, slot::OPEN, game.frame.wrapping_add(delay));
    } else {
        world.change_object_mode(guid, 2);
    }
    world.object_mut(guid).expect("opening preserves the chest").targetable = false;
}

/// Reserve drop cells and consume item seeds before this missile moves or another timer runs.
pub(crate) fn apply_tower_chest_effect(world: &mut World<'_>, st: &mut State, game: &Game, room: usize, effect: TowerChestEffect) {
    let first = st.loot.as_ref().map_or(0, |loot| loot.items.len());
    match effect {
        TowerChestEffect::Sound(guid) => world.attach_object_sound(guid, 0x5C),
        TowerChestEffect::Open(guid) => open_tower_chest(world, st, game, guid),
        TowerChestEffect::Gold(at) => tower_drop(world, st, room, at, u32::from_le_bytes(*b"gld ")),
    }
    if let Some(loot) = st.loot.as_mut() {
        loot.mark_treasure_since(first, crate::egress::frame::link_mark(game));
    }
}

/// The kill callback needs the world to place the actor. Finish missile kills before
/// movement and other combat kills before object timers, while room updates are still open.
pub(crate) fn resolve_countess_death(world: &mut World<'_>, area: &mut Area, game: &mut Game) {
    if crate::quest::act_of_level(world.town_level) != 0 {
        return;
    }
    let Some(quests) = area.quests_mut() else { return };
    let Some(Request::CountessDeathEffect { victim }) = quests.requests
        .extract_if(.., |r| matches!(r, Request::CountessDeathEffect { .. })).next()
    else { return };

    // Only the actor's missile targets, room holds or retry belong to this callback.
    let mut pending = take_requests(quests);
    world.pull_room_seeds(area);
    super::act45_live::run_with_world_seeds(world, area, game, |quests, seeds| {
        a1q5::trigger_death_effect(quests, victim, seeds);
    });
    world.push_rooms(area);
    if let Some(quests) = area.quests_mut() {
        pending.append(&mut quests.requests);
        quests.requests = pending;
    }
}

/// Duriel and Mephisto open their gates during the kill callback. Link the
/// animation before object timers and room updates, preserving other requests.
pub(super) fn apply_boss_gate(world: &mut World<'_>, area: &mut Area, act: u8) {
    let Some(q) = area.quests_mut() else { return };
    if q.requests.is_empty() {
        return;
    }
    let gate = match act {
        qhooks::ACT_II => {
            let Some(index) = q.find(int::TOMBS) else { return };
            let tombs = &q.list[index].sp.a2q6;
            tombs.tyrael_guid.filter(|_| tombs.tyrael_present && tombs.duriel_state == 2)
        }
        qhooks::ACT_III => {
            let Some(index) = q.find(int::GUARDIAN) else { return };
            let guardian = &q.list[index].sp.a3q6;
            guardian.bridge_valid.then_some(guardian.bridge_guid)
        }
        _ => None,
    };
    let Some(gate) = gate else { return };
    q.requests.retain(|request| match request {
        Request::SetMode { unit, .. } | Request::SetEvent { unit, .. } if unit.guid == gate => !apply_object_animation(world, request),
        _ => true,
    });
}

fn apply_object_animation(world: &mut World<'_>, request: &Request) -> bool {
    match request {
        Request::SetMode { unit, mode } if unit.unit_type == qunit::OBJECT && world.object(unit.guid).is_some() => {
            world.change_object_mode(unit.guid, *mode);
        }
        Request::SetEvent { unit, event, delay } if unit.unit_type == qunit::OBJECT && world.object(unit.guid).is_some() => {
            world.set_object_event(unit.guid, *event, world.frame.wrapping_add(*delay));
        }
        _ => return false,
    }
    true
}

/// Apply the object-side `crate::quest::Request` variants directly against `world`, `area`, and
/// `game`. Returns `true` if handled here, `false` if the caller should handle it.
pub(crate) fn apply_quest_object_request(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    request: &Request,
) -> io::Result<bool> {
    match request {
        Request::SetMode { unit, .. } | Request::SetEvent { unit, .. } if unit.unit_type == qunit::OBJECT => Ok(apply_object_animation(world, request)),
        Request::Untargetable { unit } if unit.unit_type == qunit::OBJECT => {
            let Some(obj) = world.object_mut(unit.guid) else {
                return Ok(false);
            };
            obj.targetable = false;
            Ok(true)
        }
        Request::RemoveCollision { unit } if unit.unit_type == qunit::OBJECT => {
            if world.object(unit.guid).is_none() {
                return Ok(false);
            }
            let act = crate::quest::act_of_level(world.town_level);
            let (base, len) = (world.room_base, world.rooms.len());
            area.map_mut()
                .with_act_slice(base, len, act, |local_map| world.remove_object_collision(local_map, unit.guid));
            Ok(true)
        }
        Request::Sound { client, sound, only_self } => {
            if game.clients.get(*client).is_some_and(|c| c.unit.is_some()) {
                area.attach_player_event_sound(game, *client, *sound, *only_self);
            }
            Ok(true)
        }
        Request::UnitSound { unit, sound } if unit.unit_type == qunit::OBJECT => {
            if world.object(unit.guid).is_none() {
                return Ok(false);
            }
            world.attach_object_sound(unit.guid, *sound as u8);
            Ok(true)
        }
        Request::RemoveUnitTimers { unit, event } if unit.unit_type == qunit::OBJECT => {
            if world.object(unit.guid).is_none() {
                return Ok(false);
            }
            world.object_events.retain(|e| !(e.guid == unit.guid && e.kind == *event));
            Ok(true)
        }
        Request::ChestDrop { object, client } => Ok(QuestWorldSeeds::new(world, area, game).roll_chest_now(*object, *client)),
        Request::DropGold { at, amount } => {
            if at.unit_type == qunit::OBJECT && world.object(at.guid).is_none() {
                return Ok(false);
            }
            if let Some((pos, room)) = resolve_unit_pos_room(world, area, *at) {
                let expansion = area.st.rules.expansion;
                // Split the Act V quest reward into ground piles.
                if let Some(loot) = area.st.loot.as_mut() {
                    loot.spawn_gold_piles(&mut area.st.map, pos, room, expansion, *amount);
                }
            }
            Ok(true)
        }
        // Leave waypoint requests to the host. A timer or object pass may drain travel requests
        // from the same frame. Updating only this act would lose the unlock when another act loads
        // from the game's difficulty record.
        Request::EnableWaypoint { .. } => Ok(false),
        Request::DestroyPortal { client } => {
            // Freeing each end already queues a removal for viewers of its room.
            // Cancel any updates still pending from a cast earlier this frame.
            for portal in world.destroy_player_portals(area, *client) {
                crate::egress::frame::unlink_object(game, portal.guid);
            }
            Ok(true)
        }
        Request::CountessDeathEffect { victim } => {
            if crate::quest::act_of_level(world.town_level) != 0 {
                return Ok(false);
            }
            // Set each chest ID before the first missile update.
            super::act45_live::run_with_world_seeds(world, area, game, |quests, seeds| {
                a1q5::trigger_death_effect(quests, *victim, seeds);
            });
            Ok(true)
        }
        Request::SpawnTyrael { at } => {
            if at.room.and_then(|room| world.local_room(room as usize)).is_none() {
                return Ok(false);
            }
            super::act45_live::run_with_world_seeds(world, area, game, |quests, seeds| {
                a5q6::spawn_tyrael(quests, *at, seeds);
            });
            Ok(true)
        }
        Request::LaunchOrb { unit } if unit.unit_type == qunit::MONSTER => {
            const ORB_TARGET: i32 = 0x182;
            let Some(owner) = area.with_ctx(|ctx| ctx.find_monster(unit.guid)) else { return Ok(true) };
            let Some(room) = area.st.units[owner as usize].room else { return Ok(true) };
            let Some(local) = world.local_room(room as usize) else { return Ok(false) };
            let target = world.adjacent(local).iter().find_map(|&near| {
                world.objects.iter().filter(|o| o.room == near && o.class == ORB_TARGET).max_by_key(|o| o.room_link)
            });
            // The mode command links the monster after the Will leaves the
            // player's hand and before the Orb object changes mode.
            area.st.link_marks.entry(owner as usize).or_insert_with(|| crate::egress::frame::link_mark(game));
            let launched = area.with_ctx(|ctx| ctx.launch_quest_orb(owner, target.map(|o| (o.guid, o.position))));
            if let Some(object) = target {
                if launched {
                    world.portal_hold[object.room] = true;
                } else {
                    let (guid, frame) = (object.guid, world.frame);
                    open_orb_destination(world, guid, frame);
                }
            }
            Ok(true)
        }
        Request::RoomPortalFlag { room, on } => {
            let Some(local) = world.local_room(*room as usize) else {
                return Ok(false);
            };
            if let Some(slot) = world.portal_hold.get_mut(local) {
                *slot = *on;
            }
            Ok(true)
        }
        Request::Spawn(Spawn::ItemDrop { at, code, level, quality: item_quality }) => {
            if at.unit_type == qunit::OBJECT && world.object(at.guid).is_none() {
                return Ok(false);
            }
            let mut seeds = QuestWorldSeeds::new(world, area, game);
            seeds.spawn(&Spawn::ItemDrop { at: *at, code: *code, level: *level, quality: *item_quality });
            Ok(true)
        }
        Request::RemoveItem { client, code } => {
            // The forge changes mode before the hammer leaves the player's hand.
            area.remove_quest_item_with(game, *client, *code, |game| super::host::flush_object_updates(world, game));
            Ok(true)
        }
        // The live host owns the Act II clock. The quest already queued its client notifications.
        Request::TaintedSunBegin | Request::TaintedSunEnd => Ok(false),
        Request::InitFlags { unit } => {
            if unit.unit_type == qunit::OBJECT {
                // Quest spawns are already live. Room retirement reads this copy of the flag.
                let Some(object) = world.object_mut(unit.guid) else { return Ok(false) };
                object.resurrect = true;
            }
            if let Some(pu) = world
                .population
                .units
                .iter_mut()
                .find(|u| u.kind == i32::from(unit.unit_type) && u.guid as u32 == unit.guid)
            {
                pu.resurrect = true;
                if unit.unit_type == qunit::MONSTER {
                    // Placement copies the population traits before the quest marks its spawn.
                    area.init_quest_monster_flags(unit.guid);
                }
            } else if unit.unit_type == qunit::MONSTER {
                // A different act may own the monster even though combat is shared.
                return Ok(false);
            }
            Ok(true)
        }
        // A Classic timer can run in a different act from the player's interaction.
        // The live host resolves that target and queues the notice in request order.
        Request::CancelInteraction { .. } | Request::TerrorsEndNotice { .. } => Ok(false),
        Request::ClearInteraction { client } => {
            world.clear_interact_info(*client);
            if let Some(loot) = area.st.loot.as_mut()
                && let Some(inv) = loot.inventories.iter_mut().find(|i| i.client == *client)
            {
                inv.interact = None;
                inv.cutscene_pending = true;
            }
            if let Some(q) = area.st.quests.as_mut()
                && let Some(player) = q.player_by_client(*client)
            {
                q.players[player].interacting = None;
            }
            Ok(true)
        }
        Request::ClearAiSub { unit, client } => {
            if let Some(loot) = area.st.loot.as_mut()
                && let Some(inv) = loot.inventories.iter_mut().find(|i| i.client == *client)
                && inv.interact == Some((unit.unit_type, unit.guid))
            {
                inv.interact = None;
            }
            Ok(true)
        }
        Request::ItemAccepted { client, item } => {
            // The staff panel opens during the interaction, before the next room update.
            if let Some(recipient) = game.clients.get_mut(*client) {
                let prompt = s2c::UnitActionResult { unit_id: *item as i32, action: 0, success: 0 };
                recipient.queue_packet(&ServerMessage::UnitActionResult(prompt).encode());
            }
            Ok(true)
        }
        Request::Interact { client, unit } => {
            if unit.is_none() {
                world.clear_interact_info(*client);
            }
            if let Some(loot) = area.st.loot.as_mut()
                && let Some(inv) = loot.inventories.iter_mut().find(|i| i.client == *client)
            {
                inv.interact = unit.map(|u| (u.unit_type, u.guid));
            }
            Ok(true)
        }
        Request::NoTreasureClass { unit } if unit.unit_type == qunit::MONSTER => {
            if let Some(id) = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == unit.guid).map(|u| u.id) {
                area.st.combat.summon.set_flag(id, uflag::NOTC, true);
            }
            Ok(true)
        }
        Request::SetMode { unit, mode } if unit.unit_type == qunit::MONSTER => {
            if let Some(u) = area.st.units.iter_mut().find(|u| u.kind == UNIT_MONSTER && u.guid == unit.guid) {
                u.mode = u32::from(*mode);
            }
            Ok(true)
        }
        Request::RemoveInactive { act, unit_type: qunit::MONSTER, class } => {
            if crate::quest::act_of_level(world.town_level) != *act {
                return Ok(false);
            }
            world.remove_inactive_monster(*class);
            Ok(true)
        }
        Request::RemoveMonsterNow { guid } => {
            if let Some(monster) = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == *guid) {
                // During travel the client can still hold its old rooms even though the
                // player has landed. Use the client's room list at the time of removal.
                if let Some(room) = monster.room {
                    let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: qunit::MONSTER, unit_id: *guid }).encode();
                    for c in &mut game.clients {
                        if c.connection_state == STATE_IN_GAME && (c.room == Some(room) || c.adjacent_rooms.contains(&room)) {
                            c.queue_packet(&remove);
                        }
                    }
                }
                area.free_server_unit(monster.id);
            }
            Ok(true)
        }
        Request::RemoveUnit { unit } => {
            if unit.unit_type == qunit::MONSTER {
                if let Some(id) = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == unit.guid).map(|u| u.id) {
                    let mon_act = area.st.units[id as usize].room.map(|r| area.st.map.room_act(r as usize));
                    let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 1, unit_id: unit.guid }).encode();
                    for c in &mut game.clients {
                        if mon_act.is_none() || c.act.is_none_or(|a| Some(a) == mon_act) {
                            c.queue_packet(&remove);
                        }
                    }
                    area.free_server_unit(id);
                }
                Ok(true)
            } else if unit.unit_type == qunit::OBJECT {
                let Some(room) = world.object(unit.guid).map(|object| object.room) else { return Ok(false) };
                let base = world.room_base;
                let count = world.rooms.len();
                let act = crate::quest::act_of_level(world.town_level);
                area.map_mut().with_act_slice(base, count, act, |map| {
                    world.remove_object_collision(map, unit.guid);
                });
                world.objects.retain(|o| o.guid != unit.guid);
                // The thaw timer runs after client updates. Only viewers of the ice's room
                // receive its removal on the next pass, before the new NPC is assigned.
                world.drlg_deletes.push((room, unit.unit_type, unit.guid));
                Ok(true)
            } else {
                Ok(false)
            }
        }
        other => super::act45_live::apply_act45_quest_request(world, area, game, other),
    }
}

/// Update quests when the cube assembles the staff or Khalim's Will.
pub(crate) fn handle_cube_quest_hooks(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    client: usize,
    hooks: &[CubeQuestHook],
) -> io::Result<()> {
    if hooks.is_empty() {
        return Ok(());
    }
    area.sync_players_in(game);
    let Some(mut quests) = area.st.quests.take() else { return Ok(()) };
    sync_quest_players(world, area, &mut quests);
    let Some(player) = quests.player_by_client(client) else {
        area.st.quests = Some(quests);
        return Ok(());
    };
    for &hook in hooks {
        match hook {
            CubeQuestHook::StaffAssembled => a2q2::staff_assembled(&mut quests, player),
            CubeQuestHook::KhalimsWill => a3q2::on_cube_khalims_will(&mut quests, player),
        }
    }
    for (to, packet) in quests.drain() {
        if let Some(c) = game.clients.get_mut(to) {
            c.queue_packet(&packet);
        }
    }
    let requests = take_requests(&mut quests);
    area.st.quests = Some(quests);
    for req in requests {
        if !apply_quest_object_request(world, area, game, &req)? {
            if let Some(q) = area.st.quests.as_mut() {
                q.requests.push(req);
            }
        }
    }
    Ok(())
}

/// Return true when the Cow Portal opens. On refusal, queue sound 0x14 and preserve the cube
/// inputs.
pub(crate) fn cube_cow_portal_output(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    client: usize,
) -> bool {
    area.sync_players_in(game);
    let Some(mut quests) = area.st.quests.take() else {
        return false;
    };
    sync_quest_players(world, area, &mut quests);
    let Some(player) = quests.player_by_client(client) else {
        area.st.quests = Some(quests);
        return false;
    };
    let (opened, linked) = {
        let mut seeds = QuestWorldSeeds::new(world, area, game);
        let opened = a1q4::cube_cow_portal(&mut quests, player, &mut seeds);
        (opened, seeds.finish(&mut quests))
    };
    for (to, packet) in quests.drain() {
        if let Some(c) = game.clients.get_mut(to) {
            c.queue_packet(&packet);
        }
    }
    let requests = take_requests(&mut quests);
    area.st.quests = Some(quests);
    if !linked.is_empty() {
        super::host::link_objects(world, game, &linked);
    }
    for req in requests {
        if !apply_quest_object_request(world, area, game, &req).unwrap_or(false)
            && let Some(q) = area.st.quests.as_mut()
        {
            q.requests.push(req);
        }
    }
    opened
}

/// Open a permanent pair and hand off newly populated rooms in global coordinates.
/// The native recipe checks town before its silent per-game limit.
pub(crate) fn cube_portal_output(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    client: usize,
    output: SpecialOutput,
    spawns: &mut Vec<crate::monster::live::SpawnSpec>,
) -> bool {
    const SOUND_REFUSED: u16 = 0x15;
    if output == SpecialOutput::Cow {
        return cube_cow_portal_output(world, area, game, client);
    }
    let queue_refusal = |game: &mut Game| {
        if let Some(c) = game.clients.get_mut(client) {
            let packet = super::portal::player_sound(c.guid, SOUND_REFUSED);
            c.queue_packet(&packet);
        }
    };
    let Some(player_index) = area.st.units.iter().position(|u| u.client == Some(client)) else {
        queue_refusal(game);
        return false;
    };
    let player = &area.st.units[player_index];
    let Some(global_room) = player.room else {
        queue_refusal(game);
        return false;
    };
    let Some(local_room) = world.local_room(global_room as usize) else {
        queue_refusal(game);
        return false;
    };
    if let SpecialOutput::RedPortal { recipe, limit, .. } = output {
        if world.rooms[local_room].level != world.town_level {
            queue_refusal(game);
            return false;
        }
        if limit != 0 && area.st.cube_portal_counts.get(&recipe).copied().unwrap_or(0) >= u32::from(limit) {
            return false;
        }
    }
    let owner = player.guid;
    let at = [player.pos.0, player.pos.1];
    let mut cuber_seed = player.seed.clone();
    let difficulty = area.st.rules.difficulty;
    let base = world.room_base;
    let len = world.rooms.len();
    let act = crate::quest::act_of_level(world.town_level);
    world.pull_room_seeds(area);
    let opened = area.map_mut().with_act_slice(base, len, act, |local_map| match output {
        SpecialOutput::Cow => unreachable!(),
        SpecialOutput::Pandemonium => world
            .open_pandemonium_portal(local_map, local_room, at, difficulty, &mut cuber_seed)
            .map(|res| res.map(|(_, town, dest, sp)| (town, dest, sp))),
        SpecialOutput::PandemoniumFinale => world.open_pandemonium_finale_portal(local_map, local_room, at, difficulty),
        SpecialOutput::RedPortal { level, .. } => world.open_cube_red_portal(local_map, local_room, at, owner, level),
    });
    area.st.units[player_index].seed = cuber_seed;
    world.push_rooms(area);
    match opened {
        Ok(Some((town_portal, dest_portal, mut portal_spawns))) => {
            if let SpecialOutput::RedPortal { recipe, .. } = output {
                *area.st.cube_portal_counts.entry(recipe).or_default() += 1;
            }
            for s in &mut portal_spawns {
                s.room += base as u32;
            }
            spawns.extend(portal_spawns);
            let mut linked = vec![town_portal];
            linked.extend(std::mem::take(&mut world.linked_objects));
            linked.push(dest_portal);
            super::host::link_objects(world, game, &linked);
            true
        }
        _ => {
            queue_refusal(game);
            false
        }
    }
}

/// Place newly spawned monsters after the object updates already requested by this event.
fn link_quest_monsters(world: &mut World<'_>, area: &mut Area, game: &mut Game, first: usize) {
    if world.population_monsters.len() > first {
        super::host::flush_object_updates(world, game);
        let (players, objects) = crate::egress::frame::link_mark(game);
        area.mark_population_units(&world.population_monsters[first..], &[], players, &[objects]);
        world.population_monsters.truncate(first);
    }
}

impl World<'_> {
    fn wake_colossal_statue(&mut self, area: &mut Area, game: &mut Game, statue: &super::portal::WorldObject) {
        let index = (statue.class - 584) as usize;
        if self.population.colossal.statues[index] != Some(statue.guid) || statue.mode == 4 {
            return;
        }
        // A negative radius probes only the statue tile. The Ancient's spawn
        // mask allows the statue to keep blocking until placement succeeds.
        let spawn = Spawn::MonsterAt {
            class: 745 + index as i32,
            room: Some(self.global_room(statue.room) as u32),
            x: statue.position[0],
            y: statue.position[1],
            mode: 1,
            radius: -1,
            flags: 0,
        };
        let first = self.population_monsters.len();
        self.pull_room_seeds(area);
        let ancient = super::act45_live::spawn_world_unit(self, area, game, &spawn, &mut Vec::new(), &mut Vec::new());
        self.push_rooms(area);
        if ancient.is_none() {
            let at = self.frame.wrapping_add(10);
            self.population.colossal.wake_at[index] = Some(at);
            self.set_object_event(statue.guid, slot::QUEST_ACTIVATION, at);
            return;
        }
        link_quest_monsters(self, area, game, first);
        self.population.colossal.modes[index] = 4;
        self.population.colossal.wake_at[index] = None;
        self.change_colossal_mode(statue.guid, 4);
        if statue.shape.has_collision[4] == 0 && statue.stamp.is_some() {
            let act = crate::quest::act_of_level(self.town_level);
            area.map_mut().with_act_slice(self.room_base, self.rooms.len(), act, |map| self.remove_object_collision(map, statue.guid));
        }
    }

    /// The caller checks for living Ancients and removes the encounter's units.
    /// A spent statue stays walkable until room initialization stamps it again.
    pub(crate) fn reset_colossal_objects(&mut self, area: &mut Area, game: &mut Game) {
        if !area.st.rules.native_d2r || self.population.colossal.altar.is_none() {
            return;
        }
        self.discard_inactive_colossal();
        let state = &mut self.population.colossal;
        state.modes = [0; 3];
        state.wake_at = [None; 3];
        state.used = false;
        let ids = state.statues.into_iter().chain([state.altar]).flatten();
        for id in ids {
            self.object_events.retain(|event| event.guid != id || !matches!(event.kind, slot::OPEN | slot::QUEST_ACTIVATION));
            self.object_requests.retain(|request| !matches!(request, ObjectRequest::Event { guid, kind: slot::QUEST_ACTIVATION } if *guid == id));
            self.change_colossal_mode(id, 0);
        }
        super::host::flush_object_updates(self, game);
    }
}

/// Dispatch one remaining object event slot (`0, 3, 7, 8, 9, 10, 11`) queued as
/// `ObjectRequest::Event { guid, kind }`.
pub(crate) fn dispatch_event_slot(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    guid: u32,
    kind: u8,
) -> Result<(), Halt> {
    let Some(object) = world.object(guid).cloned() else { return Ok(()) };
    let frame = world.frame;
    match kind {
        slot::TRAP => {
            area.sync_players_in(game);
            let occupants = room_player_occupants(area, world.global_room(object.room), object.position, object.shape.size);
            let mut unit = timer_unit(&object);
            let row = timer_row(&object);
            let effects = {
                let mut control = world.population.control_seed();
                let mut stream = ControlSeed(&mut control);
                object_timers::update_trap(&mut unit, &row, frame as i32, &occupants, &mut stream)
            };
            if let Some(obj) = world.object_mut(guid) {
                obj.mode = unit.mode as u8;
            }
            apply_timer_effects(world, area, game, guid, &effects)?;
        }
        slot::PROXIMITY => {
            area.sync_players_in(game);
            let occupants = room_player_occupants(area, world.global_room(object.room), object.position, object.shape.size);
            let mut unit = timer_unit(&object);
            let row = timer_row(&object);
            let effects = object_timers::update_proximity(&mut unit, &row, frame as i32, &occupants);
            if let Some(obj) = world.object_mut(guid) {
                obj.mode = unit.mode as u8;
                obj.shrine = unit.shrine_id;
            }
            apply_timer_effects(world, area, game, guid, &effects)?;
        }
        slot::QUEST_ACTIVATION if area.st.rules.native_d2r && (584..=586).contains(&object.class) && object.shape.init == 80 => {
            world.wake_colossal_statue(area, game, &object);
        }
        slot::QUEST_ACTIVATION => {
            let level = world.rooms[object.room].level;
            let Some(mut quests) = area.st.quests.take() else { return Ok(()) };
            sync_quest_players(world, area, &mut quests);
            let first_drop = area.st.loot.as_ref().map_or(0, |loot| loot.items.len());
            let first_monster = world.population_monsters.len();
            let target = Target {
                guid: object.guid,
                class: object.class,
                unit_type: qunit::OBJECT,
                mode: object.mode,
                room: Some(world.global_room(object.room) as u32),
                x: object.position[0],
                y: object.position[1],
                ..Target::default()
            };
            let linked = {
                let mut seeds = QuestWorldSeeds::new(world, area, game);
                qhooks::object_event(&mut quests, target, Some(level), &mut seeds);
                seeds.finish(&mut quests)
            };
            // Each statue spawns its Ancient before requesting its own mode change.
            // Include earlier statue updates in the spawn's position in the room list.
            if matches!(object.class, 0x1DA..=0x1DC) {
                link_quest_monsters(world, area, game, first_monster);
            }
            for (to, packet) in quests.drain() {
                if let Some(c) = game.clients.get_mut(to) {
                    c.queue_packet(&packet);
                }
            }
            let requests = take_requests(&mut quests);
            area.st.quests = Some(quests);
            if !linked.is_empty() {
                super::host::link_objects(world, game, &linked);
            }
            for req in requests {
                // Cain appears after the gibbet changes mode and before the opener's sound.
                if object.shape.operate == operate::CAIN_GIBBET && matches!(req, Request::InitFlags { .. }) {
                    link_quest_monsters(world, area, game, first_monster);
                }
                if !apply_quest_object_request(world, area, game, &req).unwrap_or(false)
                    && let Some(q) = area.st.quests.as_mut()
                {
                    q.requests.push(req);
                }
            }
            // The forge changes mode before creating its rewards. The callback places items
            // immediately but queues the mode request, so record their link position only
            // after applying that request and before the next timer can link another object.
            if object.shape.operate == operate::HELLFORGE
                && let Some(loot) = area.st.loot.as_mut()
                && loot.items.len() > first_drop
            {
                super::host::flush_object_updates(world, game);
                loot.mark_treasure_since(first_drop, crate::egress::frame::link_mark(game));
            }
        }
        slot::DAY_NIGHT => {
            let mut unit = timer_unit(&object);
            let row = timer_row(&object);
            let effects: Vec<ObjectEffect<UnitId>> = {
                let mut control = world.population.control_seed();
                let mut stream = ControlSeed(&mut control);
                object_timers::update_day_night(&mut unit, &row, frame as i32, world.act_one_period, &mut stream)
            };
            if let Some(obj) = world.object_mut(guid) {
                obj.mode = unit.mode as u8;
            }
            apply_timer_effects(world, area, game, guid, &effects)?;
        }
        slot::KILL => {
            // Advance the object's death sequence.
            match object.mode {
                1 => {
                    world.set_object_event(guid, slot::KILL, frame.wrapping_add(10));
                }
                2 => {
                    let hit_count = object.shrine.wrapping_add(1);
                    if let Some(obj) = world.object_mut(guid) {
                        obj.shrine = hit_count;
                    }
                    if hit_count > 1 {
                        let before = area.st.loot.as_ref().map_or(0, |l| l.items.len());
                        world.object_requests.push(ObjectRequest::ChestDrops {
                            guid,
                            client: None,
                            count: 1,
                            quality: -1,
                            retry_magic: false,
                        });
                        crate::character::live_world::run_object_drops(world, &mut area.st, game);
                        let after = area.st.loot.as_ref().map_or(0, |l| l.items.len());
                        if after > before {
                            let end3 = object.shape.mode_end(3);
                            world.change_object_mode(guid, 3);
                            world.set_object_event(guid, slot::KILL, frame.wrapping_add(end3));
                        }
                    } else {
                        area.sync_players_in(game);
                        let reach = object.shape.parm[0].wrapping_add(1);
                        let occupants = room_player_occupants(area, world.global_room(object.room), object.position, object.shape.size);
                        for occ in occupants {
                            if occ.player && occ.mode != PLAYER_DEAD as i32 && occ.collision_distance <= reach {
                                apply_object_counter_attack_to_unit(world, area, game, guid, occ.id, 1)?;
                            }
                        }
                        world.set_object_event(guid, slot::KILL, frame.wrapping_add(0x19));
                    }
                }
                3 => {
                    world.change_object_mode(guid, 4);
                }
                _ => {}
            }
        }
        slot::CHEST_LOOT => {
            // Roll delayed chest loot.
            let client = object.timer_owner.and_then(|owner_guid| {
                game.clients.iter().position(|c| c.guid == owner_guid)
            });
            world.object_requests.push(ObjectRequest::ChestDrops {
                guid,
                client,
                count: 1,
                quality: -1,
                retry_magic: false,
            });
            crate::character::live_world::run_object_drops(world, &mut area.st, game);
        }
        slot::RED_PORTAL => {
            // Handle the red portal timer.
            let source_level = world.rooms[object.room].level;
            let dest = object_timers::red_portal_destination(source_level);
            let dest_hosted = dest == world.town_level || world.rooms.iter().any(|r| r.level == dest);
            let act = crate::quest::act_of_level(world.town_level);
            let (base, len) = (world.room_base, world.rooms.len());
            let mut spawns = Vec::new();
            let linked = if dest_hosted {
                area.map_mut()
                    .with_act_slice(base, len, act, |local_map| world.link_portal(local_map, guid, dest, PortalReturn::Standard, &mut spawns))
                    .ok()
                    .flatten()
            } else {
                None
            };
            for spawn in &mut spawns {
                spawn.room += base as u32;
            }
            for step in object_timers::red_portal_steps(source_level, linked.is_some()) {
                match step {
                    RedPortalStep::LinkPortal { .. } => {}
                    RedPortalStep::OrPortalFlags(flags) => {
                        if let Some(portal_guid) = linked
                            && let Some(p) = world.object_mut(portal_guid)
                        {
                            p.portal_flags |= flags;
                        }
                    }
                    RedPortalStep::HoldObjectRoom => {
                        if world.object(guid).is_some() {
                            world.portal_hold[object.room] = true;
                        }
                    }
                    RedPortalStep::HoldPortalRoom => {
                        if let Some(portal_guid) = linked
                            && let Some(r) = world.object(portal_guid).map(|p| p.room)
                            && let Some(hold) = world.portal_hold.get_mut(r)
                        {
                            *hold = true;
                        }
                    }
                }
            }
            if !spawns.is_empty() {
                for class in spawns.iter().filter_map(|s| s.class) {
                    if let Ok(Some(rules)) = world.rules_for_new_class(class) {
                        area.add_class(rules);
                    }
                }
                area.add_spawns(game, &spawns, game.clients.len());
            }
            if let Some(portal_guid) = linked {
                let mut to_link = std::mem::take(&mut world.linked_objects);
                to_link.push(portal_guid);
                super::host::link_objects(world, game, &to_link);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Drain object effects. Only operations can return travel for the live player.
pub(crate) fn drain_object_requests(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
) -> Result<Vec<ObjectTravel>, Halt> {
    drain_object_requests_with_travel(world, area, game, None)
}

/// Between frames the host can start the gate trip as soon as the command releases the act.
/// During a frame the usual quest pass handles it.
pub(crate) fn drain_object_requests_with_travel(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    mut gate_travel: Option<&mut Vec<Request>>,
) -> Result<Vec<ObjectTravel>, Halt> {
    let mut trips = Vec::new();
    // Chest drops precede other effects.
    crate::character::live_world::run_object_drops(world, &mut area.st, game);
    let requests = std::mem::take(&mut world.object_requests);
    for request in requests {
        // The leg, armor and weapon are placed before their source changes mode.
        let before_open = matches!(
            request,
            ObjectRequest::SpawnRewardItem { .. } | ObjectRequest::ArmorDrop { .. } | ObjectRequest::WeaponDrop { .. }
        ).then(|| area.st.loot.as_ref().map_or(0, |loot| loot.items.len()));
        match request {
            ObjectRequest::ShrineEffect { guid, client, row, .. } => {
                shrines::apply_shrine_effect(world, area, game, guid, client, row);
            }
            ObjectRequest::BarrelBlast { guid } => {
                area.sync_players_in(game);
                finish_barrel_detonation(world, area, game, guid)?;
            }
            ObjectRequest::TrapCounterAttack { guid, client } => {
                area.sync_players_in(game);
                if let Some(victim) = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) {
                    apply_object_counter_attack_to_unit(world, area, game, guid, victim, 0)?;
                    apply_object_counter_attack_to_unit(world, area, game, guid, victim, 1)?;
                }
            }
            ObjectRequest::RewardItem { guid, code } => {
                drop_reward_item(world, area, guid, code, quality::NORMAL);
            }
            ObjectRequest::SpawnRewardItem { guid, code } => {
                if drop_reward_item(world, area, guid, code, quality::NORMAL).is_some()
                    && let Some(end) = world.object(guid).map(|o| o.shape.mode_end(1))
                {
                    let frame = world.frame;
                    world.change_object_mode(guid, 1);
                    world.set_object_event(guid, slot::OPEN, frame.wrapping_add(end));
                    world.set_object_event(guid, slot::QUEST_ACTIVATION, frame.wrapping_add(10));
                }
            }
            ObjectRequest::ArmorDrop { guid } => {
                drop_armor_stand_item(world, area, guid);
            }
            ObjectRequest::WeaponDrop { guid } => {
                drop_weapon_rack_item(world, area, guid);
            }
            ObjectRequest::GridItem { room, pos } => {
                drop_random_item_in_room(world, area, room, pos);
            }
            ObjectRequest::UnlockedChestDrop { guid, client } => {
                let before = area.st.loot.as_ref().map_or(0, |l| l.items.len());
                world.object_requests.push(ObjectRequest::ChestDrops {
                    guid,
                    client: Some(client),
                    count: 1,
                    quality: -1,
                    retry_magic: false,
                });
                crate::character::live_world::run_object_drops(world, &mut area.st, game);
                let after = area.st.loot.as_ref().map_or(0, |l| l.items.len());
                if after > before {
                    world.change_object_mode(guid, 5);
                }
            }
            ObjectRequest::MonsterChest { guid, client, boss } => {
                let before = area.st.loot.as_ref().map_or(0, |l| l.items.len());
                world.object_requests.push(ObjectRequest::ChestDrops { guid, client: Some(client), count: 1, quality: -1, retry_magic: false });
                crate::character::live_world::run_object_drops(world, &mut area.st, game);
                let after = area.st.loot.as_ref().map_or(0, |l| l.items.len());
                if after > before {
                    // The trap monster and the unique pack draw the room seeds the live AI shares.
                    world.pull_room_seeds(area);
                    let (base, count) = (world.room_base, world.rooms.len());
                    let act = crate::quest::act_of_level(world.town_level);
                    let finished = area.map_mut().with_act_slice(base, count, act, |map| world.finish_monster_chest(map, guid, boss));
                    world.push_rooms(area);
                    if let Err(error) = finished {
                        eprintln!("live world: operate of chest {guid}: {error}");
                    }
                }
            }
            ObjectRequest::RebuildBookQuantities { client } => {
                rebuild_book_quantities(area, game, client);
            }
            ObjectRequest::QuestOperate { guid, client, operate_fn } => {
                // Isolate this gate's requests even when older requests name the same traveler.
                let gate = matches!(operate_fn, operate::PORTAL_TO_ACT4 | operate::WORLDSTONE_LEVEL)
                    || (operate_fn == operate::TYRAEL_END_PORTAL && world.town_level == super::generated::HARROGATH);
                let pending = if gate && gate_travel.is_some() {
                    area.quests_mut().map(take_requests)
                } else {
                    None
                };
                if let Ok(Some(travel)) = dispatch_quest_operate(world, area, game, guid, client, operate_fn) {
                    trips.push(travel);
                }
                if let (Some(pending), Some(travel), Some(quests)) = (pending, gate_travel.as_deref_mut(), area.quests_mut()) {
                    travel.append(&mut quests.requests);
                    quests.requests = pending;
                }
            }
            ObjectRequest::Event { guid, kind } => {
                dispatch_event_slot(world, area, game, guid, kind)?;
            }
            // Chest drops already ran above; re-run if nested requests pushed any.
            other @ (ObjectRequest::ChestDrops { .. } | ObjectRequest::SparklyChestDrops { .. }) => {
                world.object_requests.push(other);
                crate::character::live_world::run_object_drops(world, &mut area.st, game);
            }
        }
        if let (Some(first), Some(loot)) = (before_open, area.st.loot.as_mut()) {
            loot.mark_treasure_since(first, crate::egress::frame::link_mark(game));
        }
    }
    hand_trap_spawns(world, area, game);
    // Keep unused RED_PORTAL constant documented for Cow/Red portal consumers.
    let _ = (RED_PORTAL, COW_LEVEL);
    Ok(trips)
}

/// Transfer monsters spawned by traps and object interactions to the live area with class rules and
/// traits.
pub(crate) fn hand_trap_spawns(world: &mut World<'_>, area: &mut Area, game: &Game) {
    let mut spawns = std::mem::take(&mut world.trap_spawns);
    if spawns.is_empty() {
        return;
    }
    let base = world.room_base;
    for spawn in &mut spawns {
        spawn.room += base as u32;
    }
    world.push_rooms(area);
    for class in spawns.iter().filter_map(|spawn| spawn.class) {
        if let Ok(Some(rules)) = world.rules_for_new_class(class) {
            area.add_class_if_missing(rules);
        }
    }
    area.add_spawns(game, &spawns, game.clients.len());
    area.apply_monster_traits(&std::mem::take(&mut world.spawn_traits));
}

/// Each counterattack advances the same object's seed. The most recent player
/// to enter the room gets the first roll, including after a return.
fn room_player_occupants(area: &mut Area, room: usize, obj_pos: [i32; 2], obj_size: [i32; 2]) -> Vec<RoomOccupant<UnitId>> {
    area.with_ctx(|ctx| ctx.room_players(room as u32))
        .into_iter()
        .map(|id| {
            let u = &area.st.units[id as usize];
            let dist = collision_distance(obj_pos, obj_size, [u.pos.0, u.pos.1], [PLAYER_SIZE; 2]);
            RoomOccupant { id, player: true, mode: u.mode as i32, collision_distance: dist }
        })
        .collect()
}

fn timer_unit(object: &super::portal::WorldObject) -> TimerUnit {
    TimerUnit {
        class_id: object.class,
        mode: i32::from(object.mode),
        shrine_id: object.shrine,
        activating_player_guid: object.activating,
    }
}

fn timer_row(object: &super::portal::WorldObject) -> TimerRow {
    TimerRow {
        operating_frame_count: object.shape.frame_cnt[1],
        has_opened_mode: object.shape.modes[2] != 0,
        opened_collision: object.shape.has_collision[2] != 0,
        parm0: object.shape.parm[0],
        shrine: object.shape.sub_class & 1 != 0,
    }
}

pub(super) fn apply_timer_effects(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    guid: u32,
    effects: &[ObjectEffect<UnitId>],
) -> Result<(), Halt> {
    for &effect in effects {
        match effect {
            ObjectEffect::SetEvent { kind, frame } => world.set_object_event(guid, kind, frame as u32),
            ObjectEffect::ChangeMode { mode, .. } => world.change_object_mode(guid, mode as u8),
            ObjectEffect::LinkUpdate { flag } => {
                if let Some(object) = world.object_mut(guid) {
                    if flag & object_timers::UNITFLAG_DOUPDATE != 0 {
                        object.do_update = true;
                    }
                    if flag & object_timers::UNITFLAG_HASTXTMSG != 0 {
                        object.has_text = true;
                    }
                }
                world.link_object_update(guid);
            }
            ObjectEffect::RemoveCollision => {
                // The object's room index is local to this act. Clear its collision stamp on the
                // act's slice of the shared map.
                let act = crate::quest::act_of_level(world.town_level);
                let (base, len) = (world.room_base, world.rooms.len());
                area.map_mut()
                    .with_act_slice(base, len, act, |local_map| world.remove_object_collision(local_map, guid));
            }
            ObjectEffect::FreeHoverText => {
                if let Some(object) = world.object_mut(guid) {
                    object.hover = None;
                }
            }
            ObjectEffect::AttachSound { event } => world.attach_object_sound(guid, event),
            ObjectEffect::CounterAttack { target, arg } => {
                apply_object_counter_attack_to_unit(world, area, game, guid, target, arg)?;
            }
        }
    }
    Ok(())
}
