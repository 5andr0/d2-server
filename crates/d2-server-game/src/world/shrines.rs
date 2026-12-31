//! Shrine effects on players, monsters and the surrounding room. Each effect selects its own seed,
//! target search and expiration behavior.

use std::sync::Arc;

use crate::egress::frame::Game;

use super::{
    free_coords,
    generated::World,
    portal::{TOWN_PORTAL, UNIT_OBJECT},
};
use crate::{
    item::{
        drop::quality,
        equip::body,
        generate::{self, flag as item_flag, mode as item_mode, stat as item_stat},
        pickup::PAGE_INVENTORY,
        serialize,
        stats::equipped_weapon,
    },
    monster::{
        ai::{UNIT_MONSTER, UNIT_PLAYER, UnitId},
        hit::StateArgs,
        live::{
            Area, Unit,
            combat::{ITYPE_WEAPON, MissileArgs, WeaponProfile, cstat, death_tail, layer, skill},
            stat,
        },
        states::Expire,
        tables::flag,
    },
    preset_resources::act1_town::moor_border::room_population::ShrineRow,
    seed::Seed,
};

/// Player state IDs for shrine bonuses.
pub(crate) mod shrine_state {
    pub(crate) const ARMOR: u32 = 128;
    pub(crate) const COMBAT: u32 = 129;
    pub(crate) const RESIST_LIGHTNING: u32 = 130;
    pub(crate) const RESIST_FIRE: u32 = 131;
    pub(crate) const RESIST_COLD: u32 = 132;
    pub(crate) const RESIST_POISON: u32 = 133;
    pub(crate) const SKILL: u32 = 134;
    pub(crate) const MANA_REGEN: u32 = 135;
    pub(crate) const STAMINA: u32 = 136;
    pub(crate) const EXPERIENCE: u32 = 137;
}

/// Stat IDs used by shrine effects.
pub(crate) mod shrine_stat {
    pub(crate) const NONE: u32 = u32::MAX;
    pub(crate) const HITPOINTS: u32 = 6;
    pub(crate) const MAXHP: u32 = 7;
    pub(crate) const MANA: u32 = 8;
    pub(crate) const MAXMANA: u32 = 9;
    pub(crate) const STAMINA: u32 = 10;
    pub(crate) const MAXSTAMINA: u32 = 11;
    pub(crate) const LEVEL: u32 = 12;
    pub(crate) const DAMAGEPERCENT: u32 = 18;
    pub(crate) const TOHIT: u32 = 19;
    pub(crate) const MINDAMAGE: u32 = 21;
    pub(crate) const SECONDARY_MINDAMAGE: u32 = 23;
    pub(crate) const MANARECOVERYBONUS: u32 = 27;
    pub(crate) const STAMINARECOVERYBONUS: u32 = 28;
    pub(crate) const FIRERESIST: u32 = 39;
    pub(crate) const LIGHTRESIST: u32 = 41;
    pub(crate) const COLDRESIST: u32 = 43;
    pub(crate) const POISONRESIST: u32 = 45;
    pub(crate) const ITEM_ADDEXPERIENCE: u32 = 85;
    pub(crate) const ITEM_TOHIT_PERCENT: u32 = 119;
    pub(crate) const SKILL_STAMINAPERCENT: u32 = 162;
    pub(crate) const SKILL_ARMOR_PERCENT: u32 = 171;
}

/// Missile IDs for shrine attacks.
pub(crate) const MISSILE_EXPLOSIVE_POTION: i32 = 45;
pub(crate) const MISSILE_CHOKING_GAS_POTION: i32 = 48;
pub(crate) const MISSILE_FIREBALL: i32 = 62;

/// Gem and potion item codes.
pub(crate) const ITEM_TYPE_GEM: i32 = 0x14;
const BETTER_GEM_NONE: u32 = 0x206e_6f6e; // "non "
pub(crate) const CHIPPED_GEMS: [u32; 6] = [
    0x2077_6367, // "gcw " Chipped Diamond
    0x2072_6367, // "gcr " Chipped Ruby
    0x2067_6367, // "gcg " Chipped Emerald
    0x2062_6367, // "gcb " Chipped Sapphire
    0x2079_6367, // "gcy " Chipped Topaz
    0x2076_6367, // "gcv " Chipped Amethyst
];
pub(crate) const CODE_FULMINATING_POTION: u32 = 0x206d_706f; // "opm "
pub(crate) const CODE_STRANGLING_GAS_POTION: u32 = 0x206d_7067; // "gpm "

/// Character stat record size (0xC4) and ToHitFactor offset (0x3C).
const CHARSTATS_ROW: usize = 0xC4;
const CHARSTATS_TOHIT_FACTOR: usize = 0x3C;

/// Shrine effects selected by table code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ShrineHandler {
    Refill,
    HealthBoost,
    ManaBoost,
    HealthExchange,
    ManaExchange,
    StatBoost { stat: u32, state: u32 },
    CombatBoost { state: u32 },
    SkillBoost { state: u32 },
    StaminaBoost { stat: u32, state: u32 },
    Enirhs,
    Portal,
    Gem,
    Storm,
    Warping,
    Exploding,
    Poison,
}

/// Unassigned slots and codes outside the 24-entry table default to refill.
pub(crate) fn shrine_handler(code: u8) -> ShrineHandler {
    match code {
        0 | 1 | 23 => ShrineHandler::Refill,
        2 => ShrineHandler::HealthBoost,
        3 => ShrineHandler::ManaBoost,
        4 => ShrineHandler::HealthExchange,
        5 => ShrineHandler::ManaExchange,
        6 => ShrineHandler::StatBoost { stat: shrine_stat::SKILL_ARMOR_PERCENT, state: shrine_state::ARMOR },
        7 => ShrineHandler::CombatBoost { state: shrine_state::COMBAT },
        8 => ShrineHandler::StatBoost { stat: shrine_stat::FIRERESIST, state: shrine_state::RESIST_FIRE },
        9 => ShrineHandler::StatBoost { stat: shrine_stat::COLDRESIST, state: shrine_state::RESIST_COLD },
        10 => ShrineHandler::StatBoost { stat: shrine_stat::LIGHTRESIST, state: shrine_state::RESIST_LIGHTNING },
        11 => ShrineHandler::StatBoost { stat: shrine_stat::POISONRESIST, state: shrine_state::RESIST_POISON },
        12 => ShrineHandler::SkillBoost { state: shrine_state::SKILL },
        13 => ShrineHandler::StatBoost { stat: shrine_stat::MANARECOVERYBONUS, state: shrine_state::MANA_REGEN },
        14 => ShrineHandler::StaminaBoost { stat: shrine_stat::SKILL_STAMINAPERCENT, state: shrine_state::STAMINA },
        15 => ShrineHandler::StatBoost { stat: shrine_stat::ITEM_ADDEXPERIENCE, state: shrine_state::EXPERIENCE },
        16 => ShrineHandler::Enirhs,
        17 => ShrineHandler::Portal,
        18 => ShrineHandler::Gem,
        19 => ShrineHandler::Storm,
        20 => ShrineHandler::Warping,
        21 => ShrineHandler::Exploding,
        22 => ShrineHandler::Poison,
        _ => ShrineHandler::Refill,
    }
}

/// Return life and mana changes. Multiply whole life by the percentage using unsigned 32-bit
/// arithmetic before dividing by 100.
pub(crate) fn health_exchange_deltas(current_hp: i32, arg0: i32, arg1: i32) -> (i32, i32) {
    let hp_shifted = current_hp >> 8;
    let u_hp_delta = ((arg0 as u32).wrapping_mul(hp_shifted as u32) / 100) << 8;
    let mana_delta = (arg1 as u32).wrapping_mul(u_hp_delta) / 100;
    (u_hp_delta.wrapping_neg() as i32, mana_delta as i32)
}

/// Return mana and life changes, preserving fractional mana during multiplication.
pub(crate) fn mana_exchange_deltas(current_mana: i32, arg0: i32, arg1: i32) -> (i32, i32) {
    let u_mana_delta = (arg0 as u32).wrapping_mul(current_mana as u32) / 100;
    let hp_delta = (arg1 as u32).wrapping_mul(u_mana_delta) / 100;
    (u_mana_delta.wrapping_neg() as i32, hp_delta as i32)
}

/// Attack rating for a level-one basic attack with zero skill bonuses to hit.
pub(crate) fn attack_rate_for_shrine(
    tohit: i32,
    dexterity: i32,
    tohit_factor: i32,
    item_tohit_percent: i32,
    item_bonus_tohit: i32,
    is_missile_potion: bool,
) -> i32 {
    let mut rate = if is_missile_potion {
        0
    } else {
        tohit.wrapping_add(5i32.wrapping_mul(dexterity.wrapping_sub(7))).wrapping_add(tohit_factor)
    };
    let bonus = item_bonus_tohit.wrapping_add(item_tohit_percent);
    rate = rate.wrapping_add(bonus.wrapping_mul(rate) / 100);
    rate.wrapping_add(tohit_factor)
}

/// Compute the bonus for one stat.
pub(crate) fn modified_shrine_stat_value(
    stat_id: u32,
    boost_value: i32,
    current_stat: i32,
    attack_rate: i32,
) -> i32 {
    match stat_id {
        shrine_stat::MAXSTAMINA
        | shrine_stat::MANARECOVERYBONUS
        | shrine_stat::FIRERESIST
        | shrine_stat::LIGHTRESIST
        | shrine_stat::COLDRESIST
        | shrine_stat::POISONRESIST
        | shrine_stat::ITEM_ADDEXPERIENCE
        | shrine_stat::SKILL_ARMOR_PERCENT => boost_value,
        shrine_stat::TOHIT => attack_rate.wrapping_mul(boost_value) / 100,
        _ => current_stat.wrapping_mul(boost_value) / 100,
    }
}

/// First phase of a fire shrine. Compute the life change for each living player or monster.
pub(crate) fn storm_shrine_hp_delta(current_hp: i32, arg0: i32) -> i32 {
    let hp_shifted = current_hp >> 8;
    ((arg0 as u32).wrapping_mul(hp_shifted as u32) as i32 / -100).wrapping_mul(0x100)
}

/// Fireball offsets in creation order across a 4×4 grid.
pub(crate) fn storm_shrine_missile_offsets() -> [(i32, i32); 16] {
    let mut out = [(0, 0); 16];
    let mut idx = 0;
    let mut ring_row = 1u32;
    let mut neg_ring = -5i32;
    let mut pos_ring = 5i32;
    while pos_ring < 0x19 {
        let row_x = if ring_row & 1 != 0 { pos_ring } else { neg_ring };
        let mut col = 1u32;
        let mut neg_col = -5i32;
        let mut pos_col = 5i32;
        while pos_col < 0x19 {
            let col_y = if col & 1 != 0 { pos_col } else { neg_col };
            out[idx] = (row_x, col_y);
            idx += 1;
            neg_col -= 5;
            pos_col += 5;
            col += 1;
        }
        ring_row += 1;
        neg_ring -= 5;
        pos_ring += 5;
    }
    out
}

/// Six missile offsets in creation order for exploding and poison shrines.
pub(crate) const EXPLODING_POISON_OFFSETS: [(i32, i32); 6] = [
    (-6, 6),
    (-6, -6),
    (0, 6),
    (0, -6),
    (6, 6),
    (6, -6),
];

/// Clamp the shrine missile skill level to 1..=8.
pub(crate) fn shrine_missile_level(attacker_level: i32) -> i32 {
    (attacker_level / 5).clamp(1, 8)
}

/// Roll a chipped gem on the activating player's seed.
pub(crate) fn gem_shrine_chipped_code(player_seed: &mut Seed) -> u32 {
    CHIPPED_GEMS[(player_seed.draw() % 6) as usize]
}

/// Roll the potion count on the shrine's seed.
pub(crate) fn shrine_potion_count(shrine_seed: &mut Seed, arg0: i32, arg1: i32) -> i32 {
    let range = arg1.wrapping_sub(arg0);
    arg0.wrapping_add(shrine_seed.draw_below(range) as i32)
}

/// Enirhs reverses the character name.
pub(crate) fn reverse_char_name(name: &str) -> String {
    name.chars().rev().collect()
}

/// Outcome of applying one `ObjectRequest::ShrineEffect`, returned for tests and callers.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct ShrineApplied {
    pub(crate) handler: Option<ShrineHandler>,
    /// Newly created portal GUIDs `(field, town)` from a Portal Shrine (to link to room updates).
    pub(crate) linked_portals: Vec<u32>,
    /// Number of missiles spawned (Fire, Exploding, Poison shrines).
    pub(crate) missiles_spawned: usize,
    /// Number of items dropped on ground (Gem, Exploding, Poison shrines).
    pub(crate) items_dropped: usize,
    /// GUID of a monster promoted to unique (Monster / Warping shrine).
    pub(crate) promoted_monster: Option<u32>,
}

/// Apply the selected shrine effect to the activating player, defaulting to refill.
pub(crate) fn apply_shrine_effect(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    shrine_guid: u32,
    client: usize,
    row: ShrineRow,
) -> ShrineApplied {
    let mut applied = ShrineApplied::default();
    area.sync_players_in(game);
    let Some(player_unit) = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
        return applied;
    };
    let handler = shrine_handler(row.code);
    applied.handler = Some(handler);
    let owner = (u32::from(UNIT_OBJECT), shrine_guid);

    match handler {
        ShrineHandler::Refill => {
            refill_stat(area, player_unit, shrine_stat::HITPOINTS, shrine_stat::MAXHP);
            refill_stat(area, player_unit, shrine_stat::MANA, shrine_stat::MAXMANA);
        }
        ShrineHandler::HealthBoost => {
            refill_stat(area, player_unit, shrine_stat::HITPOINTS, shrine_stat::MAXHP);
        }
        ShrineHandler::ManaBoost => {
            refill_stat(area, player_unit, shrine_stat::MANA, shrine_stat::MAXMANA);
        }
        ShrineHandler::HealthExchange => {
            let hp = area.st.units[player_unit as usize].stat(shrine_stat::HITPOINTS);
            let (dhp, dmana) = health_exchange_deltas(hp, row.arg0, row.arg1);
            if !(dhp < 0 && area.st.units[player_unit as usize].god_mode) {
                add_base_stat(area, player_unit, shrine_stat::HITPOINTS, dhp);
            }
            add_base_stat(area, player_unit, shrine_stat::MANA, dmana);
        }
        ShrineHandler::ManaExchange => {
            let mana = area.st.units[player_unit as usize].stat(shrine_stat::MANA);
            let (dmana, dhp) = mana_exchange_deltas(mana, row.arg0, row.arg1);
            add_base_stat(area, player_unit, shrine_stat::MANA, dmana);
            add_base_stat(area, player_unit, shrine_stat::HITPOINTS, dhp);
        }
        ShrineHandler::StatBoost { stat: stat_id, state } => {
            let val = if stat_id != shrine_stat::NONE {
                compute_modified_stat(area, player_unit, stat_id, row.arg0)
            } else {
                0
            };
            apply_shrine_state(area, player_unit, owner, row.duration, stat_id, val, state, Expire::Default);
        }
        ShrineHandler::CombatBoost { state } => {
            let tohit_bonus = compute_modified_stat(area, player_unit, shrine_stat::TOHIT, row.arg0);
            area.with_ctx(|ctx| {
                let args = StateArgs {
                    unit: player_unit,
                    target: player_unit,
                    skill: skill::ATTACK as u32,
                    skill_level: 0,
                    duration_frames: row.duration,
                    stat: shrine_stat::DAMAGEPERCENT,
                    skill_calc: row.arg1,
                    state,
                };
                if let Some(index) = ctx.set_state_with_expiry_owner(args, owner, Expire::Default) {
                    ctx.um(player_unit).states.lists[index].set_stat(shrine_stat::TOHIT, tohit_bonus, 0);
                }
            });
        }
        ShrineHandler::StaminaBoost { stat: stat_id, state } => {
            let max_stamina = area.st.units[player_unit as usize].stat(shrine_stat::MAXSTAMINA);
            area.st.units[player_unit as usize].set(shrine_stat::STAMINA, max_stamina);
            let val = compute_modified_stat(area, player_unit, stat_id, row.arg0);
            area.with_ctx(|ctx| {
                let args = StateArgs {
                    unit: player_unit,
                    target: player_unit,
                    skill: skill::ATTACK as u32,
                    skill_level: 0,
                    duration_frames: row.duration,
                    stat: stat_id,
                    skill_calc: val,
                    state,
                };
                if let Some(index) = ctx.set_state_with_expiry_owner(args, owner, Expire::ShrineStamina) {
                    ctx.um(player_unit).states.lists[index].set_stat(shrine_stat::STAMINA, val.wrapping_mul(2), 0);
                    ctx.um(player_unit).states.lists[index].set_stat(shrine_stat::STAMINARECOVERYBONUS, 1000, 0);
                }
            });
        }
        ShrineHandler::SkillBoost { state } => {
            area.with_ctx(|ctx| {
                let args = StateArgs {
                    unit: player_unit,
                    target: player_unit,
                    skill: skill::ATTACK as u32,
                    skill_level: 0,
                    duration_frames: row.duration,
                    stat: shrine_stat::MAXSTAMINA,
                    skill_calc: 0,
                    state,
                };
                ctx.set_state_with_expiry_owner(args, owner, Expire::Default);
                ctx.update_passives_and_pets(player_unit);
            });
        }
        ShrineHandler::Enirhs => {
            if let Some(c) = game.clients.get_mut(client) {
                let rev: String = reverse_char_name(&String::from_utf8_lossy(&c.char_name));
                c.char_name = rev.into_bytes();
            }
        }
        ShrineHandler::Portal => {
            apply_portal_shrine(world, area, game, client, player_unit, &mut applied);
        }
        ShrineHandler::Gem => {
            applied.items_dropped = apply_gem_shrine(area, game, client, player_unit);
        }
        ShrineHandler::Storm => {
            applied.missiles_spawned = apply_storm_shrine(world, area, shrine_guid, player_unit, row);
        }
        ShrineHandler::Warping => {
            applied.promoted_monster = apply_warping_shrine(world, area, player_unit);
        }
        ShrineHandler::Exploding => {
            let (items, missiles) = apply_exploding_or_poison_shrine(
                world,
                area,
                shrine_guid,
                player_unit,
                row,
                CODE_FULMINATING_POTION,
                MISSILE_EXPLOSIVE_POTION,
            );
            applied.items_dropped = items;
            applied.missiles_spawned = missiles;
        }
        ShrineHandler::Poison => {
            let (items, missiles) = apply_exploding_or_poison_shrine(
                world,
                area,
                shrine_guid,
                player_unit,
                row,
                CODE_STRANGLING_GAS_POTION,
                MISSILE_CHOKING_GAS_POTION,
            );
            applied.items_dropped = items;
            applied.missiles_spawned = missiles;
        }
    }

    area.sync_players_out(game);
    applied
}

fn refill_stat(area: &mut Area, unit: UnitId, current_id: u32, max_id: u32) {
    let cur = area.st.units[unit as usize].stat(current_id);
    let max = area.st.units[unit as usize].stat(max_id);
    if max.wrapping_sub(cur) != 0 {
        add_base_stat(area, unit, current_id, max.wrapping_sub(cur));
    }
}

fn add_base_stat(area: &mut Area, unit: UnitId, stat_id: u32, delta: i32) {
    if delta == 0 {
        return;
    }
    let u = &mut area.st.units[unit as usize];
    let cur = u.base_stats().get(&stat_id).copied().unwrap_or_else(|| u.stat(stat_id));
    u.set(stat_id, cur.wrapping_add(delta));
}

fn apply_shrine_state(
    area: &mut Area,
    player_unit: UnitId,
    owner: (u32, u32),
    duration: i32,
    stat_id: u32,
    value: i32,
    state: u32,
    expire: Expire,
) {
    area.with_ctx(|ctx| {
        let args = StateArgs {
            unit: player_unit,
            target: player_unit,
            skill: skill::ATTACK as u32,
            skill_level: 0,
            duration_frames: duration,
            stat: stat_id,
            skill_calc: value,
            state,
        };
        ctx.set_state_with_expiry_owner(args, owner, expire);
    });
}

/// Resolve the player's equipped primary weapon profile, preferring the inventory's primary weapon
/// slot and falling back to combat arms when no arm item is recorded in inventory.
fn shrine_equipped_weapon(area: &Area, player_unit: UnitId) -> Option<WeaponProfile> {
    let unit = &area.st.units[player_unit as usize];
    if let (Some(client), Some(loot)) = (unit.client, area.st.loot.as_ref())
        && let Some(inventory) = loot.inventories.iter().find(|i| i.client == client)
    {
        if let Some(item) = equipped_weapon(&loot.data.tables, &inventory.items, inventory.primary_weapon) {
            return WeaponProfile::from_tables(&loot.data.tables, item.class_id);
        }
        let has_arm_in_inv = inventory
            .items
            .iter()
            .any(|i| i.mode == item_mode::EQUIPMENT && matches!(i.body_loc, body::RIGHT_ARM | body::LEFT_ARM));
        if has_arm_in_inv {
            return None;
        }
    }
    let arms = area.st.combat.arms.get(&player_unit)?;
    [arms.weapon.as_ref(), arms.other.as_ref()]
        .into_iter()
        .flatten()
        .find(|w| !w.broken && (w.profile.is_a(ITYPE_WEAPON) || w.profile.is_a(38)))
        .map(|w| w.profile.clone())
}

/// Passive weapon-class attack rating percentage bonus for a basic attack with `weapon`.
fn shrine_item_bonus_tohit(unit: &Unit, weapon: &WeaponProfile) -> i32 {
    weapon
        .types
        .iter()
        .map(|&t| unit.stat(layer(t, cstat::ITEM_BONUS)))
        .fold(0, i32::max)
}

/// Compute the bonus from the player's live stats.
fn compute_modified_stat(area: &Area, player_unit: UnitId, stat_id: u32, boost_value: i32) -> i32 {
    let unit = &area.st.units[player_unit as usize];
    match stat_id {
        shrine_stat::TOHIT => {
            let tohit = unit.stat(shrine_stat::TOHIT);
            let dex = unit.stat(stat::DEXTERITY);
            let tohit_factor = charstats_tohit_factor(area, unit.class);
            let item_tohit_pct = unit.stat(shrine_stat::ITEM_TOHIT_PERCENT);
            let weapon = shrine_equipped_weapon(area, player_unit);
            let is_missile_potion = weapon.as_ref().is_some_and(|w| w.is_a(38)); // Missile potion
            let item_bonus_tohit = weapon.as_ref().map_or(0, |w| shrine_item_bonus_tohit(unit, w));
            let rate = attack_rate_for_shrine(tohit, dex, tohit_factor, item_tohit_pct, item_bonus_tohit, is_missile_potion);
            modified_shrine_stat_value(stat_id, boost_value, 0, rate)
        }
        shrine_stat::MINDAMAGE => {
            let dual = area
                .st
                .combat
                .arms
                .get(&player_unit)
                .is_some_and(|a| a.weapon.is_some() && a.other.is_some());
            let raw = if dual {
                unit.stat(shrine_stat::SECONDARY_MINDAMAGE)
            } else {
                unit.stat(shrine_stat::MINDAMAGE)
            };
            modified_shrine_stat_value(stat_id, boost_value, raw, 0)
        }
        other => modified_shrine_stat_value(other, boost_value, unit.stat(other), 0),
    }
}

fn charstats_tohit_factor(area: &Area, class: i32) -> i32 {
    let Some(loot) = area.st.loot.as_ref() else { return 0 };
    let Ok(idx) = usize::try_from(class) else { return 0 };
    let base = idx * CHARSTATS_ROW + CHARSTATS_TOHIT_FACTOR;
    loot.data
        .charstats
        .get(base..base + 4)
        .map_or(0, |b| i32::from_le_bytes(b.try_into().expect("4 bytes")))
}

/// Open a portal to the town of the player's current act. Convert the global player room to a local
/// index and search only that room for a size-three footprint with mask 0x1c09. Offset the result
/// by (5, 5) and keep collision checks on the act's map slice.
fn apply_portal_shrine(
    world: &mut World<'_>,
    area: &mut Area,
    game: &mut Game,
    client: usize,
    player_unit: UnitId,
    applied: &mut ShrineApplied,
) {
    let unit = &area.st.units[player_unit as usize];
    let Some(room) = unit.room.and_then(|r| world.local_room(r as usize)) else { return };
    let mut pt = [unit.pos.0, unit.pos.1];
    let from = pt;
    let town_level = death_tail::town_level(death_tail::act_of_level(world.rooms[room].level));
    let (base, count) = (world.room_base, world.rooms.len());
    let act = crate::quest::act_of_level(world.town_level);
    let free = area
        .map_mut()
        .with_act_slice(base, count, act, |map| free_coords::with_neighbour_rooms(map, Some(room), &mut pt, 3, 0x1c09, false));
    if free.is_none() {
        eprintln!("live world: Portal shrine: no free 3x3 cell near the player at {from:?}; no portal");
        return;
    }
    let at = [pt[0].wrapping_add(5), pt[1].wrapping_add(5)];
    let player_guid = game.clients[client].guid;
    world.pull_room_seeds(area);
    let mut spawns = Vec::new();
    let spawned = area
        .map_mut()
        .with_act_slice(base, count, act, |map| world.spawn_portal(map, room, at, town_level, TOWN_PORTAL, &mut spawns));
    let portals = match spawned {
        Ok(portals) => portals,
        Err(error) => {
            eprintln!("live world: Portal shrine: the portal spawn at {at:?} failed: {error}");
            return;
        }
    };
    if portals.is_none() {
        eprintln!("live world: Portal shrine: no free cell for the portal near {at:?}; no portal");
    }
    if let Some((field, town)) = portals {
        for guid in [field, town] {
            if let Some(obj) = world.object_mut(guid) {
                obj.timer_owner = Some(player_guid);
            }
        }
    }
    world.push_rooms(area);
    if !spawns.is_empty() {
        // Population returns local room indices. The live area uses global indices.
        for spawn in &mut spawns {
            spawn.room += base as u32;
        }
        for class in spawns.iter().filter_map(|s| s.class) {
            if let Ok(Some(rules)) = world.rules_for_new_class(class) {
                area.add_class(rules);
            }
        }
        area.add_spawns(game, &spawns, game.clients.len());
    }
    let populated = std::mem::take(&mut world.linked_objects);
    if let Some((field, town)) = portals {
        let mut linked = vec![field];
        linked.extend(populated);
        linked.push(town);
        super::host::link_objects(world, game, &linked);
        applied.linked_portals = vec![field, town];
    }
}

/// Upgrade the first eligible inventory gem (type 0x14), removing it with action 5 of 0x9D before
/// dropping its replacement. If none can improve, roll a chipped gem on the player's seed.
fn apply_gem_shrine(area: &mut Area, game: &mut Game, client: usize, player_unit: UnitId) -> usize {
    let (pos, room, level) = {
        let u = &area.st.units[player_unit as usize];
        (u.pos, u.room, u.stat(shrine_stat::LEVEL).max(1))
    };
    let expansion = area.st.rules.expansion;
    let difficulty = area.st.rules.difficulty;
    let Some(mut loot) = area.st.loot.take() else { return 0 };
    let data = Arc::clone(&loot.data);
    let tables = &data.tables;

    let mut upgraded = false;
    let mut dropped = 0usize;
    let inv_items_len = loot.inventory(client).items.len();
    for i in 0..inv_items_len {
        let item = &loot.inventory(client).items[i];
        if item.mode != item_mode::CONTAINER || item.page != PAGE_INVENTORY {
            continue;
        }
        if !tables.is_a(item.class_id, ITEM_TYPE_GEM) {
            continue;
        }
        let Some(row) = tables.item(item.class_id) else { continue };
        let better = row.better_gem();
        if better == BETTER_GEM_NONE || better == 0 {
            continue;
        }
        let Some(better_class) = tables.class_from_code(better) else { continue };
        if spawn_shrine_ground_item(&mut loot, &mut area.st.map, better_class, quality::NORMAL, level, pos, room, expansion, difficulty) {
            dropped += 1;
            let old = loot.inventory(client).items.remove(i);
            let owner_guid = game.clients[client].guid;
            // The shrine removes the gem from its current backpack cell.
            if let Some(packet) = serialize::item_unit_packet(
                tables, &old, serialize::action::REMOVE_FROM_CONTAINER, item_flag::REMOVED, (UNIT_PLAYER as u8, owner_guid),
            ) {
                game.clients[client].queue_packet(&packet);
            }
            upgraded = true;
            break;
        }
    }

    if !upgraded {
        let code = gem_shrine_chipped_code(&mut area.st.units[player_unit as usize].seed);
        if let Some(class_id) = tables.class_from_code(code) {
            if spawn_shrine_ground_item(&mut loot, &mut area.st.map, class_id, quality::NORMAL, level, pos, room, expansion, difficulty) {
                dropped += 1;
            }
        }
    }

    area.st.loot = Some(loot);
    dropped
}

/// Drain living players and monsters, then launch 16 fireballs. The radius selects rooms only. When
/// the search extends beyond the shrine room, scan adjacent rooms as well. The life check replaces
/// per-unit distance filtering. Map local rooms to global IDs to keep the search inside this act.
fn apply_storm_shrine(
    world: &World<'_>,
    area: &mut Area,
    shrine_guid: u32,
    player_unit: UnitId,
    row: ShrineRow,
) -> usize {
    let Some(shrine) = world.object(shrine_guid) else { return 0 };
    let origin = (shrine.position[0], shrine.position[1]);
    let local = shrine.room;
    let coords = |room: usize| {
        let r = &world.rooms[room];
        [r.origin[0] * 5, r.origin[1] * 5, r.size[0] * 5, r.size[1] * 5]
    };
    let room_units = |room: usize| -> ([i32; 4], Vec<(UnitId, (i32, i32))>) {
        let units = area
            .room_unit_list(world.global_room(room) as u32)
            .into_iter()
            .map(|id| (id, area.st.units[id as usize].pos))
            .collect();
        (coords(room), units)
    };
    let rooms: Vec<usize> = if check_room_if_not_in_range(coords(local), origin.0, origin.1, row.arg1) {
        world.adjacent(local).to_vec()
    } else {
        vec![local]
    };
    let found = find_cull_range(rooms.into_iter().map(room_units), origin.0, origin.1, row.arg1, |id| {
        let u = &area.st.units[id as usize];
        unit_is_alive(u.kind, u.mode)
    });

    // Phase 1: HP drain of the found monsters and players not in a death mode.
    for victim in found {
        let u = &area.st.units[victim as usize];
        if !(u.kind == UNIT_MONSTER || u.kind == UNIT_PLAYER)
            || check_for_mode_zero_death(u.kind, u.mode)
            || (u.kind == UNIT_PLAYER && u.god_mode)
        {
            continue;
        }
        let hp = area.st.units[victim as usize].stat(shrine_stat::HITPOINTS);
        let delta = storm_shrine_hp_delta(hp, row.arg0);
        add_base_stat(area, victim, shrine_stat::HITPOINTS, delta);
        if area.st.units[victim as usize].kind == UNIT_PLAYER {
            area.st.units[victim as usize].upgrade_life = true;
        }
    }

    // Phase 2: 16 Fireball missiles at the 4x4 grid offsets.
    let level = shrine_missile_level(area.st.units[player_unit as usize].stat(shrine_stat::LEVEL));
    let mut spawned = 0usize;
    area.with_ctx(|ctx| {
        for (dx, dy) in storm_shrine_missile_offsets() {
            let args = MissileArgs {
                id: MISSILE_FIREBALL as usize,
                skill: 0,
                level,
                origin: Some(origin),
                aim: (origin.0.wrapping_add(dx), origin.1.wrapping_add(dy)),
                activate: None,
                flag2: false,
                quantity: 0,
                velocity: None,
                frames: None,
                sub_loop: None,
            };
            if ctx.creating_missile(player_unit, &args).is_some() {
                spawned += 1;
            }
        }
    });
    spawned
}

/// Either vertical bound suffices. Check the far x edge only if the near edge is out of range.
pub(crate) fn check_room_if_in_range(room: [i32; 4], x: i32, y: i32, distance: i32) -> bool {
    let [x_start, y_start, x_size, y_size] = room;
    let y_in = y.wrapping_add(distance) >= y_start || y.wrapping_sub(distance) <= y_size.wrapping_add(y_start);
    if x.wrapping_add(distance) >= x_start {
        y_in
    } else {
        x.wrapping_sub(distance) <= x_size.wrapping_add(x_start) && y_in
    }
}

/// Return false only if the entire search square lies strictly inside the room.
pub(crate) fn check_room_if_not_in_range(room: [i32; 4], x: i32, y: i32, distance: i32) -> bool {
    let [x_start, y_start, x_size, y_size] = room;
    !(x - distance > x_start && y - distance > y_start && x + distance < x_size + x_start && y + distance < y_size + y_start)
}

/// Scan the selected rooms and their units in list order. The custom test replaces per-unit
/// distance filtering. The caller decides whether to skip town rooms.
pub(crate) fn find_cull_range<U: Copy>(
    rooms: impl IntoIterator<Item = ([i32; 4], Vec<(U, (i32, i32))>)>,
    x: i32,
    y: i32,
    distance: i32,
    mut test: impl FnMut(U) -> bool,
) -> Vec<U> {
    let mut found = Vec::new();
    for (coords, units) in rooms {
        if !check_room_if_in_range(coords, x, y, distance) {
            continue;
        }
        found.extend(units.into_iter().map(|(unit, _)| unit).filter(|&unit| test(unit)));
    }
    found
}

/// Only players and monsters outside their death and dead modes qualify.
pub(crate) fn unit_is_alive(kind: u32, mode: u32) -> bool {
    match kind {
        UNIT_MONSTER => !matches!(mode, 0 | 12),
        UNIT_PLAYER => !matches!(mode, 0 | 17),
        _ => false,
    }
}

/// Treat other unit types as dead. Players use death modes 0 and 17, monsters 0 and 12.
pub(crate) fn check_for_mode_zero_death(kind: u32, mode: u32) -> bool {
    match kind {
        UNIT_PLAYER => matches!(mode, 0 | 17),
        UNIT_MONSTER => matches!(mode, 0 | 12),
        _ => true,
    }
}

/// Add half the shorter axis distance to the longer one using integer division.
pub(crate) fn distance_to_xy(pos: (i32, i32), x: i32, y: i32) -> i32 {
    let dx = x.wrapping_sub(pos.0).wrapping_abs().max(0);
    let dy = y.wrapping_sub(pos.1).wrapping_abs().max(0);
    if dx > dy { (dy + dx * 2) / 2 } else { (dx + dy * 2) / 2 }
}

/// Search adjacent rooms and units in list order without drawing a seed. Test only candidates
/// strictly closer than both the limit and the current best, preserving the first tie. Zero means a
/// limit of 0x10000, with an initial best of 0xffff.
pub(crate) fn nearest_tested_unit<U: Copy>(
    rooms: impl IntoIterator<Item = ([i32; 4], Vec<(U, (i32, i32))>)>,
    x: i32,
    y: i32,
    limit: i32,
    mut test: impl FnMut(U) -> bool,
) -> Option<U> {
    let limit = if limit == 0 { 0x10000 } else { limit };
    let mut best = None;
    let mut best_dist = 0xffff;
    for (coords, units) in rooms {
        if !check_room_if_in_range(coords, x, y, limit) {
            continue;
        }
        for (unit, pos) in units {
            let dist = distance_to_xy(pos, x, y);
            if dist < limit && dist < best_dist && test(unit) {
                best = Some(unit);
                best_dist = dist;
            }
        }
    }
    best
}

/// Determine alliances from the two alignment values.
pub(crate) fn is_ally_of(unit_alignment: i32, roster_alignment: i32) -> bool {
    if unit_alignment != 0 {
        unit_alignment == 2 && roster_alignment == 2
    } else {
        roster_alignment == 0
    }
}

/// Players start with alignment 2.
const PLAYER_ALIGNMENT: i32 = 2;

/// Target living, non-allied monsters of alignment 0 in Neutral or Walk. Require nonzero height and
/// MonStats2 mDT bit 2. Exclude the attacker, bosses, classes with flag bit 7 and monsters matching
/// type mask 0x1f.
pub(crate) fn can_target_monster(area: &Area, unit: UnitId, attacker: UnitId) -> bool {
    let u = &area.st.units[unit as usize];
    if unit == attacker || u.kind != UNIT_MONSTER {
        return false;
    }
    let alignment = area.unit_alignment(unit);
    if is_ally_of(PLAYER_ALIGNMENT, alignment) || alignment != 0 || u.dead() || !matches!(u.mode, 1 | 2) {
        return false;
    }
    let class = &area.st.class_rules(unit).class;
    if !class.mdt_flag(2) || class.height == 0 || class.flag(flag::BOSS) || class.flag(flag::PRIME_EVIL) {
        return false;
    }
    area.monster_type_flags(unit) & 0x1f == 0
}

/// Promote the nearest eligible monster to unique and update its level's unique count. Search from
/// the player, converting the act's local neighbors to global room IDs before reading live units.
/// Roll modifiers from the installed MonUMod rows.
fn apply_warping_shrine(world: &mut World<'_>, area: &mut Area, player_unit: UnitId) -> Option<u32> {
    let (x, y) = area.st.units[player_unit as usize].pos;
    let room = area.st.units[player_unit as usize].room?;
    let local = world.local_room(room as usize)?;
    let rooms: Vec<([i32; 4], Vec<(UnitId, (i32, i32))>)> = world
        .adjacent(local)
        .iter()
        .map(|&near| {
            let r = &world.rooms[near];
            let coords = [r.origin[0] * 5, r.origin[1] * 5, r.size[0] * 5, r.size[1] * 5];
            let units = area
                .room_unit_list(world.global_room(near) as u32)
                .into_iter()
                .map(|id| (id, area.st.units[id as usize].pos))
                .collect();
            (coords, units)
        })
        .collect();
    let Some(target) = nearest_tested_unit(rooms, x, y, 0, |id| can_target_monster(area, id, player_unit)) else {
        eprintln!("live world: Monster shrine at ({x}, {y}) finds no monster (GetNearestTestedUnit)");
        return None;
    };
    let guid = area.st.units[target as usize].guid;
    eprintln!(
        "live world: Monster shrine at ({x}, {y}) promotes monster {guid} (class {}, mode {}, at {:?})",
        area.st.units[target as usize].class_id,
        area.st.units[target as usize].mode,
        area.st.units[target as usize].pos
    );
    let level = area.st.units[target as usize]
        .room
        .and_then(|r| world.local_room(r as usize))
        .map_or(world.town_level, |r| world.rooms[r].level);
    let class = area.st.units[target as usize].class_id;
    let (difficulty, expansion) = (area.st.rules.difficulty, world.population.expansion);
    let tables = world.population.shared_tables();
    let population = &mut world.population;
    area.promote_monster_to_unique(
        target,
        |already_unique| population.count_unique_in_level(level, already_unique),
        |seed, umods| tables.roll_and_assign_umods(seed, class, difficulty, expansion, umods, true),
    );
    Some(guid)
}

/// Drop potions and launch missiles for exploding and poison shrines.
fn apply_exploding_or_poison_shrine(
    world: &mut World<'_>,
    area: &mut Area,
    shrine_guid: u32,
    player_unit: UnitId,
    row: ShrineRow,
    potion_code: u32,
    missile_id: i32,
) -> (usize, usize) {
    let Some(shrine) = world.object(shrine_guid).cloned() else { return (0, 0) };
    let origin = (shrine.position[0], shrine.position[1]);
    let (player_pos, player_room, player_level) = {
        let u = &area.st.units[player_unit as usize];
        (u.pos, u.room, u.stat(shrine_stat::LEVEL).max(1))
    };
    // Draw the potion count from the shrine's seed.
    let count = if let Some(unit_idx) = world
        .population
        .units
        .iter()
        .position(|u| u.kind == i32::from(UNIT_OBJECT) && u.guid as u32 == shrine_guid)
    {
        shrine_potion_count(&mut world.population.units[unit_idx].seed, row.arg0, row.arg1)
    } else {
        shrine_potion_count(&mut world.population.control_seed(), row.arg0, row.arg1)
    };

    let expansion = area.st.rules.expansion;
    let difficulty = area.st.rules.difficulty;
    let mut dropped = 0usize;
    if let Some(mut loot) = area.st.loot.take() {
        let class_id = loot.data.tables.class_from_code(potion_code);
        if let Some(class_id) = class_id {
            for _ in 0..count.max(0) {
                if spawn_shrine_ground_item(&mut loot, &mut area.st.map, class_id, quality::INVALID, player_level, player_pos, player_room, expansion, difficulty) {
                    dropped += 1;
                }
            }
        }
        area.st.loot = Some(loot);
    }

    let level = shrine_missile_level(player_level);
    let mut spawned = 0usize;
    area.with_ctx(|ctx| {
        for &(dx, dy) in &EXPLODING_POISON_OFFSETS {
            let aim = (origin.0.wrapping_add(dx), origin.1.wrapping_add(dy));
            let args = MissileArgs {
                id: missile_id as usize,
                skill: 0,
                level,
                origin: Some(origin),
                aim,
                activate: None,
                flag2: false,
                quantity: 0,
                velocity: None,
                frames: None,
                sub_loop: None,
            };
            // Size each potion's countdown to the distance from the shrine to its target offset so
            // it detonates at that ring point rather than traveling the full table range.
            if ctx
                .creating_missile_with(player_unit, &args, |ctx, guid| {
                    ctx.set_missile_distance_frames(guid, origin, aim);
                })
                .is_some()
            {
                spawned += 1;
            }
        }
    });
    (dropped, spawned)
}

/// Drop one item at the best free spot, stamp its collision and set quantity to one. Skip the drop
/// if no spot is available.
#[allow(clippy::too_many_arguments)]
fn spawn_shrine_ground_item(
    loot: &mut crate::item::ground::Loot,
    map: &mut crate::path::CollisionMap,
    class_id: i32,
    item_quality: i32,
    item_level: i32,
    around: (i32, i32),
    room: Option<u32>,
    expansion: bool,
    difficulty: u8,
) -> bool {
    let Some((room, pos)) = loot.find_best_spot(map, room, around) else {
        return false;
    };
    let ctx = generate::drop_context(class_id, item_quality, -1, 0, -1, item_level.max(1), pos, expansion, difficulty);
    let Some(mut item) = loot.generate_ground_item(&ctx) else {
        return false;
    };
    item.set(item_stat::QUANTITY, 1);
    loot.put_treasure(map, item, room);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        egress::{frame::Client, vitals::PlayerVitals},
        item::stats::update_primary_weapon,
        monster::{
            ai::MonStatsAi,
            live::{
                PlayerSpec, Rules,
                combat::{Arms, Equipped, skill_cast},
            },
            states::StateRules,
            tables::{AnimRecord, ExperienceTable, MonClass},
        },
        world::{
            generated::{TOWN_LEVEL, WorldSource},
            object_effects_tests::build_world_area_game,
            object_ops::operate,
            tests::installed,
        },
    };

    fn test_shrine_row(code: u8, arg0: i32, arg1: i32, duration: i32) -> ShrineRow {
        ShrineRow { code, arg0, arg1, duration, reset_minutes: 5 }
    }

    fn minimal_rules() -> Rules {
        Rules {
            native_d2r: false,
            difficulty: 0,
            expansion: true,
            multiplayer: false,
            class: MonClass::default(),
            ai: MonStatsAi::default(),
            monlvl: Vec::new(),
            experience: ExperienceTable::from_rows(Vec::new()),
            monster_anims: vec![AnimRecord::default_record(); 16],
            player_attack: vec![AnimRecord::default_record(); 7],
            states: StateRules::default(),
            cold_divisor: 2,
        }
    }

    #[test]
    fn combat_shrine_uses_weapon_mastery_ar_bonus_for_basic_attack() {
        let mut game = Game::default();
        game.clients.push(Client {
            client_no: 1,
            guid: 1,
            class: 4,
            level: 20,
            unit: Some(PlayerVitals::default()),
            ..Client::default()
        });
        let spec = PlayerSpec {
            client: 0,
            strength: 30,
            dexterity: 20,
            armor_class: 10,
            tohit: 10,
            tohit_factor: 0,
            seed: (1, 2),
            vitality: 20,
            energy: 10,
            stats: &[],
        };
        let mut area = Area::new(minimal_rules(), &game, &[spec], &[]);
        area.st.units[0].set(shrine_stat::ITEM_TOHIT_PERCENT, 25);

        // Unarmed: no weapon-class mastery bonus applies.
        let unarmed = compute_modified_stat(&area, 0, shrine_stat::TOHIT, 200);
        let base_rate = attack_rate_for_shrine(10, 20, 0, 25, 0, false);
        assert_eq!(unarmed, modified_shrine_stat_value(shrine_stat::TOHIT, 200, 0, base_rate));

        // Equipped throwable axe with both weapon-type mastery (stat 342) and throwing mastery
        // (stat 345): Combat Shrine evaluates Attack, so it reads stat 342 even while Throw is the
        // player's current skill, and takes the highest matching item-type layer.
        const TYPE_AXE: i32 = 28;
        const TYPE_THROWN: i32 = 48;
        let profile = WeaponProfile {
            throwable: true,
            types: vec![ITYPE_WEAPON, TYPE_AXE, TYPE_THROWN],
            ..WeaponProfile::default()
        };
        area.st.combat.arms.insert(
            0,
            Arms {
                weapon: Some(Equipped { guid: 100, profile, ..Equipped::default() }),
                ..Arms::default()
            },
        );
        area.st.units[0].set(layer(ITYPE_WEAPON, cstat::ITEM_BONUS), 20);
        area.st.units[0].set(layer(TYPE_AXE, cstat::ITEM_BONUS), 60);
        area.st.units[0].set(layer(TYPE_THROWN, cstat::ITEM_THROWN_BONUS), 110);
        area.st.combat.current_skill.insert(0, skill::THROW);

        let with_mastery = compute_modified_stat(&area, 0, shrine_stat::TOHIT, 200);
        let boosted_rate = attack_rate_for_shrine(10, 20, 0, 25, 60, false);
        assert_eq!(with_mastery, modified_shrine_stat_value(shrine_stat::TOHIT, 200, 0, boosted_rate));
        assert!(with_mastery > unarmed);

        // Missile potions still zero the base rate regardless of mastery stats.
        let potion = WeaponProfile { types: vec![ITYPE_WEAPON, 38], ..WeaponProfile::default() };
        area.st.combat.arms.get_mut(&0).unwrap().weapon =
            Some(Equipped { guid: 101, profile: potion, ..Equipped::default() });
        assert_eq!(compute_modified_stat(&area, 0, shrine_stat::TOHIT, 200), 0);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn exploding_and_poison_shrines_set_distance_detonation_frames() {
        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, mut area, mut game, _moor_room) = build_world_area_game(&source, stage, &mut archives);
        let shrine_guid = world
            .objects
            .iter()
            .find(|o| o.shape.operate == operate::ACTIVATE_SHRINE && world.rooms[o.room].level != TOWN_LEVEL)
            .map(|o| o.guid)
            .expect("a Blood Moor shrine");
        let shrine_pos = world.object(shrine_guid).unwrap().position;
        let shrine_room = world.object(shrine_guid).unwrap().room;
        area.st.units[0].pos = (shrine_pos[0], shrine_pos[1]);
        area.st.units[0].room = Some(shrine_room as u32);
        game.clients[0].unit.as_mut().unwrap().position = (shrine_pos[0] as u32, shrine_pos[1] as u32);
        game.clients[0].room = Some(shrine_room as u32);
        world.clients[shrine_room] = 1;

        let origin = (shrine_pos[0], shrine_pos[1]);
        let expected_level = shrine_missile_level(area.st.units[0].stat(shrine_stat::LEVEL).max(1));

        for (code, missile_id) in [(21u8, MISSILE_EXPLOSIVE_POTION), (22u8, MISSILE_CHOKING_GAS_POTION)] {
            let before_counter = area.st.combat.missile_counter;
            let res = apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, test_shrine_row(code, 5, 10, 0));
            assert_eq!(res.missiles_spawned, 6, "shrine code {code} should launch 6 missiles");

            let row = area.st.combat.rules.as_ref().unwrap().missiles[missile_id as usize];
            let expected_vel = (((row.vel_lev * expected_level) / 8 + row.vel) << 8).wrapping_mul(75) / 100;
            let expected_total = row.range + expected_level * row.lev_range;
            let expected_activation = expected_total - row.activate;
            let step = (expected_vel as u32) << 4;
            assert!(step > 0, "missile {missile_id} should have nonzero speed");

            let launched: Vec<_> = area
                .st
                .combat
                .flight_snapshots()
                .into_iter()
                .filter(|f| f.guid > before_counter)
                .collect();
            assert_eq!(launched.len(), 6, "shrine code {code} should record 6 active flights");

            let mut diag_frames = Vec::new();
            let mut cardinal_frames = Vec::new();
            for (flight, &(dx, dy)) in launched.into_iter().zip(&EXPLODING_POISON_OFFSETS) {
                let aim = (origin.0 + dx, origin.1 + dy);
                let dist = distance_to_xy(origin, aim.0, aim.1).max(1) as u32;
                let expected_remaining = ((dist << 16) / step) as i32;
                assert_eq!(flight.missile, missile_id as usize);
                assert_eq!(flight.level, expected_level);
                assert_eq!(flight.origin, origin);
                assert_eq!(flight.sp1, aim);
                assert_eq!(flight.velocity, expected_vel);
                assert_eq!(flight.total, expected_total, "distance countdown must preserve total frames");
                assert_eq!(flight.activation, expected_activation, "distance countdown must preserve activation frame");
                assert_eq!(
                    flight.remaining, expected_remaining,
                    "shrine code {code} offset ({dx}, {dy}) should detonate at exact distance frames"
                );
                assert!(
                    flight.remaining < flight.total,
                    "shrine code {code} offset ({dx}, {dy}) must detonate well before full table range"
                );
                if dx != 0 && dy != 0 {
                    diag_frames.push(flight.remaining);
                } else {
                    cardinal_frames.push(flight.remaining);
                }
            }
            assert_eq!(diag_frames.len(), 4);
            assert_eq!(cardinal_frames.len(), 2);
            assert!(
                diag_frames[0] > cardinal_frames[0],
                "diagonal offsets (distance 9) should fly longer than cardinal offsets (distance 6)"
            );
        }
    }

    fn equip_inv_item(area: &mut Area, code: &[u8; 4], loc: u8) -> u32 {
        let loot = area.st.loot.as_mut().unwrap();
        let data = Arc::clone(&loot.data);
        let class_id = data.tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
        let ctx = generate::drop_context(class_id, quality::NORMAL, -1, 0, -1, 1, (0, 0), true, 0);
        let mut item = generate::create_item_instance(&data.tables, &mut loot.rng, &ctx).unwrap();
        item.mode = item_mode::EQUIPMENT;
        item.body_loc = loc;
        item.flags &= !item_flag::NEW;
        let guid = item.guid;
        let inv = loot.inventory(0);
        inv.items.retain(|i| !(i.mode == item_mode::EQUIPMENT && i.body_loc == loc));
        let item_clone = item.clone();
        inv.items.push(item);
        update_primary_weapon(&data.tables, inv, &item_clone);
        guid
    }

    fn clear_shrine_and_passives(area: &mut Area) {
        area.st.units[0].states = Default::default();
        area.st.combat.skill_levels.remove(&0);
        if let Some(loot) = area.st.loot.as_mut() {
            let inv = loot.inventory(0);
            inv.items.clear();
            inv.primary_weapon = None;
        }
        area.st.combat.arms.remove(&0);
    }

    fn combat_shrine_tohit_stat(area: &Area) -> i32 {
        let idx = area.st.units[0]
            .states
            .by_state(shrine_state::COMBAT)
            .expect("Combat Shrine stat list");
        area.st.units[0].states.lists[idx].base(shrine_stat::TOHIT)
    }

    fn remove_combat_state(area: &mut Area) {
        if let Some(idx) = area.st.units[0].states.by_state(shrine_state::COMBAT) {
            area.st.units[0].states.lists.remove(idx);
        }
        area.st.units[0].states.set(&area.st.rules.states, shrine_state::COMBAT, false);
    }

    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn combat_shrine_includes_passive_mastery_and_penetrate_ar_bonus() {
        let mut archives = installed();
        let (source, stage) = WorldSource::load(&mut archives).unwrap();
        let (mut world, mut area, mut game, _moor_room) = build_world_area_game(&source, stage, &mut archives);
        let shrine_guid = world
            .objects
            .iter()
            .find(|o| o.shape.operate == operate::ACTIVATE_SHRINE && world.rooms[o.room].level != TOWN_LEVEL)
            .map(|o| o.guid)
            .expect("a Blood Moor shrine");
        let shrine_pos = world.object(shrine_guid).unwrap().position;
        let shrine_room = world.object(shrine_guid).unwrap().room;
        area.st.units[0].pos = (shrine_pos[0], shrine_pos[1]);
        area.st.units[0].room = Some(shrine_room as u32);
        game.clients[0].unit.as_mut().unwrap().position = (shrine_pos[0] as u32, shrine_pos[1] as u32);
        game.clients[0].room = Some(shrine_room as u32);
        world.clients[shrine_room] = 1;

        let combat_row = test_shrine_row(7, 200, 200, 1200);

        // 1. Barbarian (class 4) with buckler in right arm and short sword in left arm (primary):
        //    Sword Mastery (skill 127) must boost the Combat Shrine AR bonus.
        clear_shrine_and_passives(&mut area);
        game.clients[0].class = 4;
        area.st.units[0].class = 4;
        equip_inv_item(&mut area, b"buc ", body::RIGHT_ARM);
        equip_inv_item(&mut area, b"ssd ", body::LEFT_ARM);

        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let barb_without = combat_shrine_tohit_stat(&area);
        remove_combat_state(&mut area);

        area.st.combat.skill_levels.entry(0).or_default().insert(127, 10);
        skill_cast::apply_passive_skills(&mut area.st, 0);
        let sword_type = area.st.combat.rules.as_ref().unwrap().skills[127].passiveitype;
        let sword_mastery_ar = area.st.units[0].stat(layer(sword_type, cstat::ITEM_BONUS));
        assert!(sword_mastery_ar > 0, "Sword Mastery at rank 10 should grant AR%");

        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let barb_with = combat_shrine_tohit_stat(&area);
        let factor = charstats_tohit_factor(&area, 4);
        let tohit = area.st.units[0].base_stats().get(&shrine_stat::TOHIT).copied().unwrap_or(0);
        let dex = area.st.units[0].stat(stat::DEXTERITY);
        assert_eq!(
            barb_without,
            modified_shrine_stat_value(shrine_stat::TOHIT, 200, 0, attack_rate_for_shrine(tohit, dex, factor, 0, 0, false))
        );
        assert_eq!(
            barb_with,
            modified_shrine_stat_value(
                shrine_stat::TOHIT,
                200,
                0,
                attack_rate_for_shrine(tohit, dex, factor, 0, sword_mastery_ar, false),
            )
        );
        assert!(barb_with > barb_without);

        // 2. Barbarian with Throwing Axe + Axe Mastery (128) + Throwing Mastery (135) while Throw
        //    is the active skill: Combat Shrine uses Attack, so Axe Mastery (stat 342) applies
        //    rather than Throwing Mastery (stat 345).
        clear_shrine_and_passives(&mut area);
        equip_inv_item(&mut area, b"tax ", body::RIGHT_ARM);
        area.st.combat.skill_levels.entry(0).or_default().insert(128, 12);
        area.st.combat.skill_levels.entry(0).or_default().insert(135, 1);
        skill_cast::apply_passive_skills(&mut area.st, 0);
        area.st.combat.current_skill.insert(0, skill::THROW);
        let axe_type = area.st.combat.rules.as_ref().unwrap().skills[128].passiveitype;
        let thrown_type = area.st.combat.rules.as_ref().unwrap().skills[135].passiveitype;
        let axe_ar = area.st.units[0].stat(layer(axe_type, cstat::ITEM_BONUS));
        let thrown_ar = area.st.units[0].stat(layer(thrown_type, cstat::ITEM_THROWN_BONUS));
        assert!(axe_ar > 0 && thrown_ar > 0 && axe_ar != thrown_ar);
        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let tax_bonus = combat_shrine_tohit_stat(&area);
        assert_eq!(
            tax_bonus,
            modified_shrine_stat_value(
                shrine_stat::TOHIT,
                200,
                0,
                attack_rate_for_shrine(tohit, dex, factor, 0, axe_ar, false),
            )
        );

        // 3. Assassin (class 6) with Katar and Claw Mastery (skill 252).
        clear_shrine_and_passives(&mut area);
        game.clients[0].class = 6;
        area.st.units[0].class = 6;
        equip_inv_item(&mut area, b"ktr ", body::RIGHT_ARM);
        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let ass_without = combat_shrine_tohit_stat(&area);
        remove_combat_state(&mut area);

        area.st.combat.skill_levels.entry(0).or_default().insert(252, 10);
        skill_cast::apply_passive_skills(&mut area.st, 0);
        let claw_type = area.st.combat.rules.as_ref().unwrap().skills[252].passiveitype;
        let claw_ar = area.st.units[0].stat(layer(claw_type, cstat::ITEM_BONUS));
        assert!(claw_ar > 0, "Claw Mastery at rank 10 should grant AR%");
        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let ass_with = combat_shrine_tohit_stat(&area);
        let ass_factor = charstats_tohit_factor(&area, 6);
        assert_eq!(
            ass_with,
            modified_shrine_stat_value(
                shrine_stat::TOHIT,
                200,
                0,
                attack_rate_for_shrine(tohit, dex, ass_factor, 0, claw_ar, false),
            )
        );
        assert!(ass_with > ass_without);

        // 4. Amazon (class 0) with Short Bow and Penetrate (skill 23).
        clear_shrine_and_passives(&mut area);
        game.clients[0].class = 0;
        area.st.units[0].class = 0;
        equip_inv_item(&mut area, b"sbw ", body::RIGHT_ARM);
        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let ama_without = combat_shrine_tohit_stat(&area);
        remove_combat_state(&mut area);

        area.st.combat.skill_levels.entry(0).or_default().insert(23, 10);
        skill_cast::apply_passive_skills(&mut area.st, 0);
        let pen_pct = area.st.units[0].stat(shrine_stat::ITEM_TOHIT_PERCENT);
        assert!(pen_pct > 0, "Penetrate at rank 10 should grant AR%");
        apply_shrine_effect(&mut world, &mut area, &mut game, shrine_guid, 0, combat_row);
        let ama_with = combat_shrine_tohit_stat(&area);
        let ama_factor = charstats_tohit_factor(&area, 0);
        assert_eq!(
            ama_with,
            modified_shrine_stat_value(
                shrine_stat::TOHIT,
                200,
                0,
                attack_rate_for_shrine(tohit, dex, ama_factor, pen_pct, 0, false),
            )
        );
        assert!(ama_with > ama_without);
    }
}
