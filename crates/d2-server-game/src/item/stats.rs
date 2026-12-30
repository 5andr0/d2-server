//! Build player and monster item bonuses from active equipment, socket fillers, charms and set
//! pieces. Track the primary weapon and enable partial or full set bonuses as equipment changes.

use std::collections::BTreeMap;

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::affix::ModList;
use super::equip::{Wearer, check_equip_requirements};
use super::generate::{Item, flag, mode};
use super::pickup::{Inventory, PAGE_INVENTORY};
use super::skill_select::{OWN, equipment_skills};
use super::statlist::{Env, Graph, StatCost, UnitRef, is_formula_base, unit_type};
use super::tables::{ItemTables, Property, i16_at, item_type};
use crate::monster::ai::UnitId;
use crate::monster::live::combat::{CombatState, cstat, item_charges, layer, skill_cast, skill_hex};
use crate::monster::live::{Event, State, stat};
use crate::monster::states::StateRules;

/// Set quality.
const QUALITY_SET: i32 = 5;

/// Broken item flag.
const FLAG_BROKEN: u32 = 0x100;
/// Primary and alternate arm slots.
const RIGHT_ARM: u8 = 4;
const LEFT_ARM: u8 = 5;
const SWAP_RIGHT: u8 = 11;
const SWAP_LEFT: u8 = 12;
/// Weapon and missile potion types.
const WEAPON: i32 = 45;
/// Barbarian and Assassin class IDs.
const BARBARIAN: i32 = 4;
const ASSASSIN: i32 = 6;
/// Secondary weapon component for dual wielding.
pub(crate) const COMPONENT_DUAL_WIELD: u8 = 6;

/// Only intact, enabled items are usable.
pub(crate) fn usable(item: &Item) -> bool {
    item.flags & (FLAG_BROKEN | flag::DISABLED) == 0
}

/// Check whether the player's class allows dual wielding.
pub(crate) fn can_dual_wield(class_id: i32) -> bool {
    matches!(class_id, BARBARIAN | ASSASSIN)
}

fn arm(items: &[Item], loc: u8) -> Option<&Item> {
    items.iter().find(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc)
}

/// Match the primary weapon ID against the left arm, then the right.
pub(crate) fn equipped_weapon<'a>(tables: &ItemTables, items: &'a [Item], primary: Option<u32>) -> Option<&'a Item> {
    let primary = primary?;
    [LEFT_ARM, RIGHT_ARM]
        .into_iter()
        .filter_map(|loc| arm(items, loc))
        .find(|i| tables.is_a(i.class_id, WEAPON) && i.guid == primary)
}

/// Update primary weapon selection after an arm change.
pub(crate) fn update_primary_weapon(tables: &ItemTables, inventory: &mut Inventory, item: &Item) {
    inventory.primary_weapon = primary_after_equip(tables, &inventory.items, inventory.primary_weapon, item);
}

/// Summon equipment is stored in placement order, without a separate inventory header.
pub(crate) fn monster_primary_weapon(tables: &ItemTables, items: &[Item]) -> Option<u32> {
    items.iter().filter(|item| item.mode == mode::EQUIPMENT)
        .fold(None, |primary, item| primary_after_equip(tables, items, primary, item))
}

fn primary_after_equip(tables: &ItemTables, items: &[Item], primary: Option<u32>, item: &Item) -> Option<u32> {
    if !tables.is_a(item.class_id, WEAPON) || !matches!(item.body_loc, RIGHT_ARM | LEFT_ARM) {
        return primary;
    }
    if !usable(item) {
        return primary.filter(|&guid| guid != item.guid);
    }
    match equipped_weapon(tables, items, primary) {
        Some(e) if tables.is_a(e.class_id, WEAPON) && !tables.is_a(e.class_id, item_type::MISSILE_POTION) => {
            primary.filter(|&guid| guid != item.guid)
        }
        _ => Some(item.guid),
    }
}

/// Resolve the item's equipment component.
pub(crate) fn item_component(tables: &ItemTables, items: &[Item], primary: Option<u32>, dual: bool, item: &Item) -> Option<u8> {
    let default = tables.item(item.class_id)?.component();
    if !matches!(item.body_loc, RIGHT_ARM | LEFT_ARM) || item.mode != mode::EQUIPMENT {
        return Some(default);
    }
    let right = arm(items, RIGHT_ARM).filter(|i| usable(i));
    let left = arm(items, LEFT_ARM).filter(|i| usable(i));
    let two_handed = |i: &Item| tables.item(i.class_id).is_some_and(|r| r.two_handed());
    if let (Some(r), Some(l)) = (right, left)
        && !two_handed(r)
        && !two_handed(l)
        && dual
        && equipped_weapon(tables, items, primary).map(|w| w.guid) != Some(item.guid)
    {
        return Some(COMPONENT_DUAL_WIELD);
    }
    Some(default)
}

/// Stat holding the set ID on a set bonus list.
const STAT_VALUE: u32 = 71;
/// States reserved for set bonuses.
const SET_BONUS_STATES: [u16; 6] = [0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA];

fn item_unit(item: &Item) -> UnitRef {
    UnitRef { kind: unit_type::ITEM, guid: item.guid, class_id: item.class_id }
}

/// Build an extended item list with base stats. Attach each modifier list before adding its values.
fn build_item_list(g: &mut Graph, costs: &[StatCost], item: &Item) -> usize {
    let unit = item_unit(item);
    let list = g.alloc_ex(unit, 0);
    for (&id, &value) in &item.stats {
        g.set_stat(costs, list, id, value, 0);
    }
    for m in &item.mods {
        let child = g.alloc(m.flags, unit_type::ITEM, item.guid);
        g.lists[child].state = m.state;
        g.attach(costs, unit, child, true);
        for &(k, value) in &m.stats {
            g.add_stat(costs, child, k >> 16, value, k & 0xFFFF);
        }
    }
    list
}

/// Set one bit per usable equipped piece from the same set.
fn equipped_set_mask(tables: &ItemTables, items: &[Item], item: &Item) -> u32 {
    let set_of = |i: &Item| -> Option<(i16, i16)> {
        if i.quality != QUALITY_SET {
            return None;
        }
        let row = &usize::try_from(i.file_index).ok().and_then(|f| tables.sets.get(f))?.row;
        let set = i16_at(row, 0x2C);
        usize::try_from(set).ok().filter(|&s| s < tables.set_defs.len())?;
        Some((set, i16_at(row, 0x2E)))
    };
    let Some((set, _)) = set_of(item) else { return 0 };
    let mut mask = 0;
    for other in items.iter().filter(|i| i.mode == mode::EQUIPMENT && usable(i)) {
        if let Some((s, index)) = set_of(other)
            && s == set
        {
            mask |= 1u32.wrapping_shl(index as u32);
        }
    }
    mask
}

/// Toggle partial bonuses for the number of equipped pieces.
fn update_set_item_states(g: &mut Graph, tables: &ItemTables, item: &Item, mask: u32) {
    let costs = &tables.stat_costs;
    let Some(row) = usize::try_from(item.file_index).ok().and_then(|f| tables.sets.get(f)).map(|s| &s.row) else { return };
    let unit = item_unit(item);
    match row[0x87] {
        1 => {
            let index = i32::from(i16_at(row, 0x2E));
            for i in 0..6i32 {
                if i == index {
                    continue;
                }
                let state_idx = if i > index { i - 1 } else { i };
                g.toggle_state_disabled(costs, unit, SET_BONUS_STATES[state_idx as usize], mask & (1 << i) == 0);
            }
        }
        2 => {
            let count = if mask >= 0x40 { 0 } else { mask.count_ones() as i32 } - 1;
            // At least one piece is equipped here, so the state index cannot be negative.
            if count < 0 {
                return;
            }
            for i in 0..count.min(6) {
                g.toggle_state_disabled(costs, unit, SET_BONUS_STATES[i as usize], false);
            }
            for i in count..5 {
                g.toggle_state_disabled(costs, unit, SET_BONUS_STATES[i as usize], true);
            }
        }
        _ => {}
    }
}

/// Refill the player's bonus list for this set ID with the earned partial bonuses and any full-set
/// bonus.
fn manage_set_bonus(g: &mut Graph, tables: &ItemTables, items: &[Item], player: UnitRef, item: &Item) {
    let costs = &tables.stat_costs;
    if item.quality != QUALITY_SET {
        return;
    }
    let Some(row) = usize::try_from(item.file_index).ok().and_then(|f| tables.sets.get(f)).map(|s| &s.row) else { return };
    let set = i16_at(row, 0x2C);
    let Some(def) = usize::try_from(set).ok().and_then(|s| tables.set_defs.get(s)) else { return };
    let mut found = None;
    let mut free = None;
    for (slot, &state) in SET_BONUS_STATES.iter().enumerate() {
        match g.by_state(player, state) {
            Some(list) => {
                if g.base_stat(costs, list, STAT_VALUE, 0) == i32::from(set) {
                    g.remove_all_stats(costs, list);
                    found = Some((list, state));
                    break;
                }
            }
            None => {
                if free.is_none() {
                    free = Some(slot);
                }
            }
        }
    }
    let (list, state) = match (found, free) {
        (Some(f), _) => f,
        (None, Some(slot)) => {
            let state = SET_BONUS_STATES[slot];
            let list = g.alloc(0, unit_type::ITEM, item.guid);
            g.attach(costs, player, list, true);
            g.lists[list].state = state;
            (list, state)
        }
        (None, None) => return,
    };
    g.add_stat(costs, list, STAT_VALUE, i32::from(set), 0);
    // Roll set properties on a copy of the item so they can mutate it while filling the selected
    // list.
    let mask = equipped_set_mask(tables, items, item);
    let pieces = if mask >= 0x40 { 0 } else { mask.count_ones() as i32 };
    let partial = (pieces.min(def.items_count - 1)) * 2 - 2;
    let mut props: Vec<Property> = def.partial.iter().take(partial.max(0) as usize).copied().filter(|p| p.code >= 0).collect();
    if pieces >= def.items_count {
        props.extend(def.full.iter().copied().take_while(|p| p.code >= 0));
    }
    if props.is_empty() {
        return;
    }
    let before: Vec<(u32, i32)> = g.lists[list].base.iter().map(|(&k, &v)| (k, v)).collect();
    let mut copy = item.clone();
    copy.mods = vec![ModList { state, flags: 0, stats: before.clone() }];
    for prop in props {
        super::affix::apply_property(tables, &mut copy, 4, prop, state, 0);
    }
    let Some(after) = copy.mods.iter().find(|m| m.state == state) else { return };
    let mut keys: Vec<u32> = before.iter().map(|e| e.0).chain(after.stats.iter().map(|e| e.0)).collect();
    keys.sort_unstable();
    keys.dedup();
    for k in keys {
        g.set_stat(costs, list, k >> 16, after.get(k >> 16, k & 0xFFFF), k & 0xFFFF);
    }
}

/// Attach socket fillers before processing set bonuses and activating the parent item's stats.
fn add_stats_list(g: &mut Graph, tables: &ItemTables, items: &[Item], player: UnitRef, item: &Item, active: bool) {
    let costs = &tables.stat_costs;
    build_item_list(g, costs, item);
    let gem_type = tables.item(item.class_id).map_or(0, |r| r.gem_apply_type());
    for filler in &item.socketed {
        let mut filler = filler.clone();
        // Compact save records omit gem and rune modifiers. Live socketing already populated them.
        if filler.mods.is_empty() {
            super::affix::apply_gem_stats(tables, &mut filler, gem_type);
        }
        build_item_list(g, costs, &filler);
        // An item cannot dual wield, so its filler is active.
        g.set_item_stat_active(costs, item_unit(item), item_unit(&filler), true, false);
    }
    if item.quality == QUALITY_SET {
        let mask = if item.mode == mode::EQUIPMENT { equipped_set_mask(tables, items, item) } else { 0 };
        update_set_item_states(g, tables, item, mask);
        manage_set_bonus(g, tables, items, player, item);
    }
    let swap = item.mode == mode::EQUIPMENT && matches!(item.body_loc, SWAP_RIGHT | SWAP_LEFT);
    g.set_item_stat_active(costs, player, item_unit(item), active, swap);
}

/// Only usable backpack charms meeting the wearer's requirements grant bonuses.
pub(crate) fn active_charm(tables: &ItemTables, item: &Item, wearer: &Wearer) -> bool {
    item.mode == mode::CONTAINER
        && item.page == PAGE_INVENTORY
        && usable(item)
        && tables.is_charm(item.class_id)
        && check_equip_requirements(tables, item, &item.socketed, wearer, false)
}

/// The player's stat graph: its extended list seeded with `base` (`stat -> value`, layer 0)
/// and the attached item lists.
pub(crate) fn player_graph(tables: &ItemTables, items: &[Item], primary: Option<u32>, wearer: &Wearer, player: UnitRef, base: &BTreeMap<u32, i32>, env: Env) -> (Graph, usize) {
    let costs = &tables.stat_costs;
    let mut g = Graph::new(env);
    let root = g.alloc_ex(player, 0);
    for (&id, &value) in base {
        g.set_stat(costs, root, id, value, 0);
    }
    let equipped = equipped_weapon(tables, items, primary).map(|w| w.guid);
    for item in items {
        let attached = match item.mode {
            mode::EQUIPMENT => usable(item) && !matches!(item.body_loc, SWAP_RIGHT | SWAP_LEFT),
            _ => active_charm(tables, item, wearer),
        };
        if !attached {
            continue;
        }
        let active = !(can_dual_wield(wearer.class_id) && Some(item.guid) != equipped && tables.is_a(item.class_id, WEAPON));
        add_stats_list(&mut g, tables, items, player, item, active);
    }
    (g, root)
}

/// Return the player's nonzero item bonuses by packed stat key as full minus base.
pub(crate) fn player_item_stats(tables: &ItemTables, items: &[Item], primary: Option<u32>, wearer: &Wearer) -> BTreeMap<u32, i32> {
    let player = UnitRef { kind: unit_type::PLAYER, guid: 0, class_id: wearer.class_id };
    let base = BTreeMap::from([(LEVEL, wearer.level), (STRENGTH, wearer.strength), (DEXTERITY, wearer.dexterity)]);
    let (g, root) = player_graph(tables, items, primary, wearer, player, &base, Env::default());
    g.bonuses(&tables.stat_costs, root)
}

/// Shadow Warrior and Master (0x1A1 and 0x1A2) can dual wield.
pub(crate) fn monster_can_dual_wield(class_id: i32) -> bool {
    (0x1A1..=0x1A2).contains(&class_id)
}

/// Include usable monster equipment outside swap slots. Only players consult their primary
/// weapon during attachment, so both Shadow weapons initially attach inactive.
pub(crate) fn monster_item_stats(tables: &ItemTables, items: &[Item], monster: UnitRef, base: &BTreeMap<u32, i32>) -> BTreeMap<u32, i32> {
    let (graph, root) = monster_graph(tables, items, monster, base);
    graph.bonuses(&tables.stat_costs, root)
}

/// Return both combined monster item bonuses and direct flat vital bonuses
/// `[maxhp, maxmana, maxstamina]` that participate in percentage vital formulas.
pub(crate) fn monster_item_stats_and_flats(
    tables: &ItemTables,
    items: &[Item],
    monster: UnitRef,
    base: &BTreeMap<u32, i32>,
) -> (BTreeMap<u32, i32>, [i32; 3]) {
    let (graph, root) = monster_graph(tables, items, monster, base);
    let stats = graph.bonuses(&tables.stat_costs, root);
    let flats = [
        graph.flat_bonus(&tables.stat_costs, root, stat::MAXHP),
        graph.flat_bonus(&tables.stat_costs, root, cstat::MAXMANA),
        graph.flat_bonus(&tables.stat_costs, root, cstat::MAXSTAMINA),
    ];
    (stats, flats)
}

pub(crate) fn monster_graph(tables: &ItemTables, items: &[Item], monster: UnitRef, base: &BTreeMap<u32, i32>) -> (Graph, usize) {
    let costs = &tables.stat_costs;
    let mut g = Graph::new(Env::default());
    let root = g.alloc_ex(monster, 0);
    for (&id, &value) in base {
        g.set_stat(costs, root, id, value, 0);
    }
    let dual = monster_can_dual_wield(monster.class_id);
    for item in items {
        if item.mode != mode::EQUIPMENT || !usable(item) || matches!(item.body_loc, SWAP_RIGHT | SWAP_LEFT) {
            continue;
        }
        let active = !(dual && tables.is_a(item.class_id, WEAPON));
        add_stats_list(&mut g, tables, items, monster, item, active);
    }
    (g, root)
}

/// Current vitals, level, experience and gold are tracked separately for outgoing updates. Maximum
/// life, mana and stamina include item bonuses.
fn excluded_vital_stat(stat: u32) -> bool {
    matches!(stat, 6 | 8 | 10 | 12..=15)
}

/// Class row offsets for life per vitality (0x46), stamina per vitality (0x47) and mana per energy
/// (0x48).
pub(crate) fn charstats_env(charstats: &[u8]) -> Vec<(u8, u8, u8)> {
    charstats.chunks_exact(0xC4).map(|r| (r[0x46], r[0x47], r[0x48])).collect()
}

/// Refreshes each player's item stats (`Inventory::item_stats`) and hands them to the area
/// unit (`Unit::item_stats`, read by `Unit::stat`): the player's stat graph is rebuilt from the
/// unit's base stats and the carried items, and the bonus of every key is its full value minus
/// its base value. The wearer's requirement inputs are the unit's current stats.
pub(crate) fn sync_players(st: &mut crate::monster::live::State, game: &crate::egress::frame::Game) {
    let players: Vec<(usize, Option<usize>)> = st
        .units
        .iter()
        .enumerate()
        .filter(|(_, u)| u.kind == 0)
        .map(|(at, u)| (at, game.clients.iter().position(|c| c.guid == u.guid)))
        .collect();
    for (at, client) in players {
        if let Some(client) = client {
            sync_player_at(st, at, client);
        }
    }
}

/// [`sync_players`] for the area unit `unit` of `client` alone (the combat's item changes).
pub(crate) fn sync_player(st: &mut crate::monster::live::State, unit: crate::monster::ai::UnitId, client: usize) {
    if let Some(at) = st.units.iter().position(|u| u.id == unit && u.kind == 0) {
        sync_player_at(st, at, client);
    }
}

fn sync_player_at(st: &mut crate::monster::live::State, at: usize, client: usize) {
    let unit = &mut st.units[at];
    unit.weapon_graph = None;
    let Some(loot) = st.loot.as_mut() else { return };
    if let Some(&rates) = usize::try_from(unit.class_id).ok().and_then(|class| charstats_env(&loot.data.charstats).get(class).copied()).as_ref() {
        unit.vital_rates = rates;
    }
    let Some(inventory) = loot.inventories.iter_mut().find(|i| i.client == client) else {
        sync_item_states(&loot.data, &st.rules.states, unit, &BTreeMap::new());
        unit.item_stats.clear();
        unit.flat_item_life = 0;
        unit.flat_item_mana = 0;
        unit.flat_item_stamina = 0;
        unit.flat_item_ops.clear();
        st.combat.sync_pet_skills(unit.id, std::iter::empty());
        return;
    };
    sync_inventory(&loot.data, inventory, unit, st.rules.expansion, &st.rules.states, &mut st.combat);
}

/// The inventory may already contain the joining player's bonuses. Compare with the live
/// unit so the first attachment fires once and ordinary rebuilds leave cleared disguises off.
fn sync_item_states(data: &super::ground::LootData, rules: &StateRules, unit: &mut crate::monster::live::Unit, after: &BTreeMap<u32, i32>) {
    const STATE: u32 = 98;
    const CALLBACK: u32 = 1 << 11;
    if !data.tables.stat_costs.get(STATE as usize).is_some_and(|cost| cost.flags & CALLBACK != 0) {
        return;
    }
    let before = &unit.item_stats;
    let layers = (STATE << 16)..((STATE + 1) << 16);
    // Both maps omit zero bonuses. Withdraw lost grants before applying changed nonzero ones.
    let lost = before.range(layers.clone()).filter(|(key, _)| !after.contains_key(*key)).map(|(&key, _)| (key, false));
    let gained = after.range(layers).filter(|(key, value)| before.get(*key) != Some(*value)).map(|(&key, _)| (key, true));
    for (key, on) in lost.chain(gained) {
        let state = key & 0xFFFF;
        if !rules.valid(state) || unit.states.get(state) == on {
            continue;
        }
        super::belt_use::update_state(&data.state_groups, rules, &mut unit.states, state, !on);
        unit.states.set(rules, state, on);
    }
}

fn sync_inventory(
    data: &super::ground::LootData,
    inventory: &mut Inventory,
    unit: &mut crate::monster::live::Unit,
    expansion: bool,
    rules: &StateRules,
    combat: &mut CombatState,
) {
    let (g, root) = equipment_graph(data, inventory, unit, expansion);
    inventory.item_stats = g.bonuses(&data.tables.stat_costs, root);
    sync_item_states(data, rules, unit, &inventory.item_stats);
    // On load several items can introduce skills together. Walk their attached lists in
    // application order, with individual skill bonuses before charge layers on the same item.
    let affix = &data.tables.affix;
    let charges = item_charges::equipped_charges(&inventory.items, affix.charged_bits, affix.charged_mask);
    let class = unit.class_id;
    let entries = g.lists.iter().filter(|l| l.parent == Some(root)).flat_map(|list| {
        let stats = if list.ex() { &list.full } else { &list.base };
        let grants = equipment_skills(&data.skill_rules, class, stats).map(|skill| (skill, OWN));
        let charged = charges.iter().filter(move |n| n.owner == list.owner_guid).map(|n| (n.skill, n.owner));
        grants.chain(charged)
    });
    combat.sync_pet_skills(unit.id, entries);
    unit.item_stats = inventory.item_stats.iter().filter(|(k, _)| !excluded_vital_stat(*k >> 16)).map(|(&k, &v)| (k, v)).collect();
    unit.flat_item_life = g.flat_bonus(&data.tables.stat_costs, root, stat::MAXHP);
    unit.flat_item_mana = g.flat_bonus(&data.tables.stat_costs, root, cstat::MAXMANA);
    unit.flat_item_stamina = g.flat_bonus(&data.tables.stat_costs, root, cstat::MAXSTAMINA);
    unit.flat_item_ops = state_percent_flats(&data.tables.stat_costs, rules, &g, root);
    unit.weapon_graph = can_dual_wield(unit.class_id).then(|| Box::new(g));
}

fn state_percent_flats(costs: &[StatCost], rules: &StateRules, graph: &Graph, root: usize) -> BTreeMap<u32, i32> {
    rules.ops.percent_targets().map(|stat| (stat, graph.flat_bonus(costs, root, stat))).collect()
}

/// Only the native third edition has Levitation Mastery. Read the weapon type
/// from the active item tables, even when both hands are currently empty.
pub(crate) fn levitation_layer(st: &State, player: UnitId) -> Option<u32> {
    const MASTERY_ITEM_REQ_PERCENT: u32 = 203;
    if !st.rules.native_d2r {
        return None;
    }
    let client = st.units[player as usize].client?;
    let loot = st.loot.as_ref()?;
    let tables = &loot.data.tables;
    if !tables.is_native() || !loot.inventories.iter().any(|inv| inv.client == client && inv.rotw) {
        return None;
    }
    let weapon = tables.type_from_code(b"weap")?;
    (weapon > 0).then(|| layer(weapon, MASTERY_ITEM_REQ_PERCENT))
}

/// Recompute the passive after item skill bonuses have been attached or removed.
/// A lost grant also needs a refresh when the skill is no longer in the owned list.
pub(crate) fn refresh_levitation(st: &mut State, player: UnitId) -> bool {
    let Some(key) = levitation_layer(st, player) else { return false };
    let before = st.units[player as usize].stat(key);
    let mut missing = Vec::new();
    skill_cast::update_passive_skill_stats(st, player, skill_hex::LEVITATE, &mut missing);
    for what in missing {
        st.events.push(Event::Unported { frame: st.frame, unit: player, what });
    }
    before != st.units[player as usize].stat(key)
}

pub(crate) fn equipment_wearer(unit: &crate::monster::live::Unit, expansion: bool, weapon_req_percent: i32) -> Wearer {
    Wearer {
        class_id: unit.class_id,
        level: unit.stat(LEVEL),
        strength: unit.stat(STRENGTH),
        dexterity: unit.stat(DEXTERITY),
        weapon_req_percent,
        expansion,
    }
}

/// A Warlock may gain or lose eligibility even when no mastery rank remains.
pub(crate) fn warlock_equipment(st: &State, player: UnitId) -> bool {
    st.units[player as usize].class_id == 7 && levitation_layer(st, player).is_some()
}

/// A socket filler can raise a claw's required level. Both usable arms
/// contribute skill bonuses even when only one supplies attack damage.
pub(crate) fn native_assassin_claws(st: &State, player: UnitId) -> bool {
    let unit = &st.units[player as usize];
    if !st.rules.native_d2r || !st.rules.expansion || unit.class_id != ASSASSIN {
        return false;
    }
    let Some(loot) = &st.loot else { return false };
    let tables = &loot.data.tables;
    tables.is_native() && loot.inventories.iter().any(|inv| {
        Some(inv.client) == unit.client && inv.items.iter().any(|item| {
            item.mode == mode::EQUIPMENT && matches!(item.body_loc, RIGHT_ARM | LEFT_ARM) && tables.is_hand_to_hand(item.class_id)
        })
    })
}

/// Whether an enabled worn item no longer meets the player's current totals.
pub(crate) fn unmet_equipment(st: &State, player: UnitId, client: usize) -> bool {
    let Some(loot) = &st.loot else { return false };
    let Some(inv) = loot.inventories.iter().find(|inv| inv.client == client) else { return false };
    let tables = &loot.data.tables;
    let wearer = live_wearer(tables, inv, &base_wearer(st, player));
    inv.items.iter().any(|item| {
        item.mode == mode::EQUIPMENT && (1..=10).contains(&item.body_loc) && usable(item)
            && !check_equip_requirements(tables, item, &item.socketed, &wearer, false)
    })
}

/// The player's level and unmodified attributes.
fn base_wearer(st: &State, player: UnitId) -> Wearer {
    let unit = &st.units[player as usize];
    let base = |id| unit.base_stats().get(&id).copied().unwrap_or(0);
    let percent = levitation_layer(st, player).map_or(0, |key| unit.stat(key));
    Wearer { strength: base(STRENGTH), dexterity: base(DEXTERITY), ..equipment_wearer(unit, st.rules.expansion, percent) }
}

/// Native placement checks slot fit before the owner's skills and all socket
/// fillers are known. Check requirements before selecting arms and resource caps.
pub(crate) fn recheck_loaded_equipment(st: &mut State, player: UnitId, client: usize) -> bool {
    let restricted = st.rules.native_d2r && st.loot.as_ref().is_some_and(|loot| {
        loot.inventories.iter().any(|inv| inv.client == client && inv.rotw && inv.items.iter().any(|item| {
            item.mode == mode::EQUIPMENT && super::socket::has_restricted_filler(&loot.data.tables, item)
        }))
    });
    if !restricted && !native_assassin_claws(st, player) && !warlock_equipment(st, player) && !unmet_equipment(st, player, client) {
        return false;
    }
    recalc_equipment(st, player, client, None);
    true
}

/// Toggle a body slot only on the matching pass. A disabled weapon stays in its
/// slot but no longer determines which arm is primary.
fn update_equipment_slot(tables: &ItemTables, inv: &mut Inventory, loc: u8, wearer: &Wearer, enabling: bool) -> bool {
    let Some(index) = inv.at_body_loc(loc) else { return false };
    let item = &inv.items[index];
    let disabled = item.flags & flag::DISABLED != 0;
    if item.flags & flag::BROKEN != 0 || disabled != enabling {
        return false;
    }
    let quiver = tables.item_type_row(item.item_type).map_or(0, |row| i32::from(row.quiver()));
    let paired = if loc == RIGHT_ARM { LEFT_ARM } else { RIGHT_ARM };
    let meets = check_equip_requirements(tables, item, &item.socketed, wearer, false)
        && (quiver == 0 || arm(&inv.items, paired).is_some_and(|other| tables.is_a(other.class_id, quiver)));
    if meets != enabling {
        return false;
    }
    if enabling {
        inv.items[index].flags &= !flag::DISABLED;
        let placed = inv.items[index].clone();
        update_primary_weapon(tables, inv, &placed);
    } else {
        inv.items[index].flags |= flag::DISABLED;
        let removed = inv.items[index].clone();
        inv.swap_primary_weapon_on_removal(tables, &removed);
    }
    true
}

/// The owner's 0x7D for a worn item whose bonuses were switched off or on.
fn no_equip_notice(owner: u32, item: &Item) -> Vec<u8> {
    let state = s2c::SetItemState { unit_type: unit_type::PLAYER, unit_id: owner, item_id: item.guid, flag: flag::DISABLED, set: item.flags & flag::DISABLED };
    ServerMessage::SetItemState(state).encode()
}

/// During admission the player has no area unit yet. Rebuild the attributes
/// after each transition so the next slot sees the remaining bonuses.
pub(crate) fn recheck_saved_equipment(loot: &mut super::ground::Loot, client: usize, base: &Wearer) {
    let Some(inv) = loot.inventories.iter_mut().find(|inv| inv.client == client) else { return };
    if !inv.items.iter().any(|item| item.mode == mode::EQUIPMENT) {
        return;
    }
    let tables = &loot.data.tables;
    let mut wearer = live_wearer(tables, inv, base);
    let mut enabling = false;
    loop {
        let mut changed = false;
        for loc in 1..=10 {
            if update_equipment_slot(tables, inv, loc, &wearer, enabling) {
                wearer = live_wearer(tables, inv, base);
                changed = true;
            }
        }
        if !changed {
            break;
        }
        enabling = true;
    }
}

/// The supplied attributes exclude equipment and active charms.
pub(super) fn live_wearer(tables: &ItemTables, inventory: &Inventory, other: &Wearer) -> Wearer {
    let stats = player_item_stats(tables, &inventory.items, inventory.primary_weapon, other);
    Wearer {
        strength: other.strength + stats.get(&(STRENGTH << 16)).copied().unwrap_or(0),
        dexterity: other.dexterity + stats.get(&(DEXTERITY << 16)).copied().unwrap_or(0),
        ..*other
    }
}

/// After a break or a body-slot change, check remaining gear in body order. Removing a
/// bonus can disable a later slot. Newly enabled bonuses can qualify an earlier slot on
/// the next pass. Ordinary frame synchronization must not repeat these transitions.
pub(crate) fn recalc_equipment(st: &mut State, player: UnitId, client: usize, broken: Option<u32>) {
    let Some(loot) = st.loot.as_mut() else { return };
    let Some(slot) = loot.inventories.iter().position(|i| i.client == client) else { return };
    let inv = &mut loot.inventories[slot];
    let unit = &mut st.units[player as usize];
    let tables = &loot.data.tables;
    let expansion = st.rules.expansion;
    inv.refresh = true;
    inv.removed_set_bonus = broken
        .and_then(|guid| inv.items.iter().find(|i| i.guid == guid && i.quality == QUALITY_SET))
        .and_then(|item| tables.sets.get(usize::try_from(item.file_index).ok()?))
        .map(|s| i16_at(&s.row, 0x2C));
    sync_inventory(&loot.data, inv, unit, expansion, &st.rules.states, &mut st.combat);
    refresh_levitation(st, player);
    let mastery = levitation_layer(st, player);
    let mut enabling = false;
    loop {
        let mut changed = false;
        let mut mastery_changed = false;
        for loc in 1..=10 {
            let loot = st.loot.as_mut().expect("checking carried equipment");
            let inv = &mut loot.inventories[slot];
            let tables = &loot.data.tables;
            let unit = &mut st.units[player as usize];
            let wearer = equipment_wearer(unit, expansion, mastery.map_or(0, |key| unit.stat(key)));
            if !update_equipment_slot(tables, inv, loc, &wearer, enabling) {
                continue;
            }
            if let Some(item) = inv.at_body_loc(loc).map(|at| &inv.items[at]) {
                let notice = no_equip_notice(unit.guid, item);
                inv.direct.push(notice);
            }
            sync_inventory(&loot.data, inv, unit, expansion, &st.rules.states, &mut st.combat);
            mastery_changed |= refresh_levitation(st, player);
            changed = true;
        }
        // A later slot may have supplied the rank that qualified an earlier arm.
        if !enabling && mastery_changed {
            continue;
        }
        if enabling && !changed {
            break;
        }
        enabling = true;
    }
}

pub(super) fn equipment_graph(
    data: &super::ground::LootData,
    inventory: &Inventory,
    unit: &crate::monster::live::Unit,
    expansion: bool,
) -> (Graph, usize) {
    // Only charms check requirements when attaching the stat lists.
    let wearer = equipment_wearer(unit, expansion, 0);
    let player = UnitRef { kind: unit_type::PLAYER, guid: unit.guid, class_id: unit.class_id };
    let costs = &data.tables.stat_costs;
    let charstats = charstats_env(&data.charstats);
    let build = |state_base: BTreeMap<u32, i32>| {
        // No environment clock in the area: the time-of-day ops (6, 7) add nothing.
        let env = Env { charstats: charstats.clone(), time: None, state_base };
        let (mut graph, root) = player_graph(&data.tables, &inventory.items, inventory.primary_weapon, &wearer, player, unit.base_stats(), env);
        // The final removal affects the player's set list, not the remaining pieces' own states.
        if let Some(set) = inventory.removed_set_bonus {
            let list = SET_BONUS_STATES.iter().filter_map(|&state| graph.by_state(player, state))
                .find(|&list| graph.base_stat(costs, list, STAT_VALUE, 0) == i32::from(set));
            if let Some(list) = list {
                graph.detach(costs, list);
            }
        }
        (graph, root)
    };
    let (graph, root) = build(BTreeMap::new());
    if unit.states.lists.is_empty() {
        return (graph, root);
    }
    let cur_bonuses = graph.bonuses(costs, root);
    let mut flat_ops = BTreeMap::new();
    if let Some(ops) = unit.states.ops.as_deref() {
        for id in ops.percent_targets() {
            flat_ops.insert(id, graph.flat_bonus(costs, root, id));
        }
    }
    let flat_vitals = [
        graph.flat_bonus(costs, root, stat::MAXHP),
        graph.flat_bonus(costs, root, cstat::MAXMANA),
        graph.flat_bonus(costs, root, cstat::MAXSTAMINA),
    ];
    let mut state_base = BTreeMap::new();
    for id in 0..costs.len() {
        if is_formula_base(costs, id) {
            let state_val = unit.state_formula_base_with(id as u32, &cur_bonuses, &flat_ops, flat_vitals);
            if state_val != 0 {
                state_base.insert(id as u32, state_val);
            }
        }
    }
    if state_base.is_empty() { (graph, root) } else { build(state_base) }
}

pub(crate) enum WeaponStats {
    Damage { selected: Option<u32>, reset: bool },
    Equipped,
}

/// The speed adjustment uses physical arm slots even when the skill activates the left weapon.
pub(crate) fn dual_wield_rate_adjustment(tables: &ItemTables, items: &[Item], graph: &Graph) -> i32 {
    let rate = |loc| {
        let weapon = arm(items, loc).filter(|i| usable(i) && tables.is_a(i.class_id, WEAPON))?;
        Some(graph.current_stat(&tables.stat_costs, item_unit(weapon), super::generate::stat::ATTACKRATE))
    };
    match (rate(RIGHT_ARM), rate(LEFT_ARM)) {
        (Some(right), Some(left)) => (right.wrapping_add(left) / 2).wrapping_sub(right),
        _ => 0,
    }
}

/// Switch only the damage-related contributions on attached weapon lists. The inventory's
/// primary GUID and equipment bonuses remain the baseline for the next equipment update.
pub(crate) fn update_weapon_stats(st: &mut crate::monster::live::State, id: crate::monster::ai::UnitId, pass: WeaponStats) {
    let unit = &mut st.units[id as usize];
    let Some(loot) = st.loot.as_ref() else { return };
    let tables = &loot.data.tables;
    let owner = UnitRef { kind: unit.kind as u8, guid: unit.guid, class_id: unit.class_id };
    let (items, equipped, dual, mut graph) = if owner.kind == unit_type::MONSTER {
        let Some(items) = st.combat.summon.equipment.get(&id) else { return };
        let Some(graph) = unit.weapon_graph.take() else { return };
        // Restore the first equipped claw even when the right arm is the skill fallback.
        let equipped = equipped_weapon(tables, items, monster_primary_weapon(tables, items));
        (items, equipped, monster_can_dual_wield(owner.class_id), graph)
    } else {
        let Some(client) = unit.client else { return };
        let Some(inventory) = loot.inventories.iter().find(|i| i.client == client) else { return };
        let equipped = equipped_weapon(tables, &inventory.items, inventory.primary_weapon);
        let graph = unit.weapon_graph.take()
            .unwrap_or_else(|| Box::new(equipment_graph(&loot.data, inventory, unit, st.rules.expansion).0));
        (&inventory.items, equipped, can_dual_wield(owner.class_id), graph)
    };
    let other = equipped
        .and_then(|w| arm(items, if w.body_loc == RIGHT_ARM { LEFT_ARM } else { RIGHT_ARM }))
        .filter(|w| tables.is_a(w.class_id, WEAPON));
    let Some(root) = graph.root(owner) else { return };
    let mut set = |weapon: Option<&Item>, active| {
        if let Some(weapon) = weapon {
            graph.set_item_stat_active(&tables.stat_costs, owner, item_unit(weapon), active, false);
        }
    };
    if matches!(pass, WeaponStats::Damage { reset: true, .. }) {
        set(equipped, false);
        set(other, false);
    }
    match pass {
        WeaponStats::Damage { .. } if !dual => {}
        // A weaponless skill leaves the other list alone after the optional reset.
        WeaponStats::Damage { selected: None, .. } => set(equipped, true),
        WeaponStats::Damage { selected: Some(guid), .. } if equipped.is_none_or(|w| w.guid != guid) => {
            set(items.iter().find(|w| w.guid == guid), true);
            set(equipped, false);
        }
        WeaponStats::Damage { .. } | WeaponStats::Equipped => {
            set(equipped, true);
            set(other, false);
        }
    }
    unit.item_stats = graph.bonuses(&tables.stat_costs, root);
    unit.flat_item_life = graph.flat_bonus(&tables.stat_costs, root, stat::MAXHP);
    unit.flat_item_mana = graph.flat_bonus(&tables.stat_costs, root, cstat::MAXMANA);
    unit.flat_item_stamina = graph.flat_bonus(&tables.stat_costs, root, cstat::MAXSTAMINA);
    unit.flat_item_ops = state_percent_flats(&tables.stat_costs, &st.rules.states, &graph, root);
    if owner.kind == unit_type::PLAYER {
        unit.item_stats.retain(|k, _| !excluded_vital_stat(*k >> 16));
    }
    unit.weapon_graph = Some(graph);
}

/// Strength, dexterity and level.
const STRENGTH: u32 = 0;
const DEXTERITY: u32 = 2;
const LEVEL: u32 = 12;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::pickup::Inventory;

    fn installed() -> std::sync::Arc<crate::item::ground::LootData> {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        std::sync::Arc::new(crate::item::ground::LootData::load(&mut archives).unwrap())
    }

    fn wearer(class_id: i32) -> Wearer {
        Wearer { class_id, level: 99, strength: 500, dexterity: 500, weapon_req_percent: 0, expansion: true }
    }

    /// Check that a dual-wielding Barbarian's secondary weapon stays inactive. Stored equipment
    /// contributes nothing, but an active inventory charm does.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn installed_dual_wield_component_and_attached_item_stats() {
        let data = installed();
        let tables = &data.tables;
        let items = crate::item::affix_tests::generated_items(&data);
        let one_handed: Vec<&Item> = items
            .iter()
            .filter(|i| tables.is_a(i.class_id, WEAPON) && tables.item(i.class_id).is_some_and(|r| !r.two_handed()) && usable(i))
            .collect();
        assert!(one_handed.len() >= 2, "two one-handed weapons among the generated items");
        let mut right = one_handed[0].clone();
        right.mode = mode::EQUIPMENT;
        right.body_loc = RIGHT_ARM;
        let mut left = one_handed[1].clone();
        left.mode = mode::EQUIPMENT;
        left.body_loc = LEFT_ARM;
        left.guid = right.guid.wrapping_add(1000);
        let mut inventory = Inventory::default();
        for item in [right.clone(), left.clone()] {
            inventory.items.push(item.clone());
            update_primary_weapon(tables, &mut inventory, &item);
        }
        assert_eq!(inventory.primary_weapon, Some(right.guid), "the first arm weapon becomes the primary weapon");
        let component = |class_id: i32, item: &Item| item_component(tables, &inventory.items, inventory.primary_weapon, can_dual_wield(class_id), item).unwrap();
        assert_eq!(component(BARBARIAN, &left), COMPONENT_DUAL_WIELD);
        assert_eq!(component(BARBARIAN, &right), tables.item(right.class_id).unwrap().component());
        assert_eq!(component(1, &left), tables.item(left.class_id).unwrap().component());

        let barbarian = player_item_stats(tables, &inventory.items, inventory.primary_weapon, &wearer(BARBARIAN));
        let sorceress = player_item_stats(tables, &inventory.items, inventory.primary_weapon, &wearer(1));
        let alone = |item: &Item| player_item_stats(tables, std::slice::from_ref(item), None, &wearer(1));
        let left_only = alone(&left);
        assert!(!left_only.is_empty());
        let mut checked_damage = false;
        for (&k, &v) in &left_only {
            let damage = tables.stat_save[(k >> 16) as usize].flags & 4 != 0;
            let diff = sorceress.get(&k).copied().unwrap_or(0).wrapping_sub(barbarian.get(&k).copied().unwrap_or(0));
            assert_eq!(diff, if damage { v } else { 0 }, "stat {:#x}", k >> 16);
            checked_damage |= damage && v != 0;
        }
        assert!(checked_damage, "the secondary weapon has a damage-related stat");

        // Swap slots detach their stat lists.
        let mut swapped = inventory.items.clone();
        swapped[1].body_loc = SWAP_LEFT;
        let with_swap = player_item_stats(tables, &swapped, inventory.primary_weapon, &wearer(1));
        let right_only = alone(&right);
        assert_eq!(with_swap, right_only);

        // A charm with stats: on the inventory page it attaches, on the stash page it does not.
        let charm = items.iter().find(|i| tables.is_charm(i.class_id) && !i.mods.is_empty()).map(|c| {
            let mut c = c.clone();
            c.mode = mode::CONTAINER;
            c.page = PAGE_INVENTORY;
            c
        });
        if let Some(mut charm) = charm {
            // An unidentified charm fails requirements and stays detached.
            charm.flags &= !flag::IDENTIFIED;
            assert!(player_item_stats(tables, std::slice::from_ref(&charm), None, &wearer(1)).is_empty());
            charm.flags |= flag::IDENTIFIED;
            let mut own = charm.clone();
            own.mode = mode::EQUIPMENT;
            own.body_loc = RIGHT_ARM;
            let own = alone(&own);
            assert_eq!(player_item_stats(tables, std::slice::from_ref(&charm), None, &wearer(1)), own);
            let mut stashed = charm.clone();
            stashed.page = 4;
            assert!(player_item_stats(tables, std::slice::from_ref(&stashed), None, &wearer(1)).is_empty());
        }
    }

    /// A bare item of `class_id`: no base stats and no modifier lists, so the player's bonus is
    /// only what the filler or the set bonus list adds.
    fn bare(template: &Item, tables: &ItemTables, class_id: i32, guid: u32) -> Item {
        let row = tables.item(class_id).unwrap();
        let mut item = template.clone();
        item.guid = guid;
        item.class_id = class_id;
        item.code = row.code();
        item.item_type = row.item_type();
        item.quality = 2;
        item.file_index = -1;
        item.flags = flag::IDENTIFIED;
        item.mods.clear();
        item.stats.clear();
        item.socketed.clear();
        item.mode = mode::EQUIPMENT;
        item.page = 0xFF;
        item.body_loc = 1;
        item
    }

    /// Return the packed stat key and shifted value for constant function-1 properties only.
    fn constant(tables: &ItemTables, prop: Property) -> Option<(u32, i32)> {
        let row = tables.affix.properties.get(usize::try_from(prop.code).ok()?)?;
        let stat = u32::from(row.stat(0));
        let cost = tables.stat_costs.get(stat as usize)?;
        let plain = row.func(0) == 1 && row.func(1) == 0 && prop.min == prop.max && cost.op == 0;
        plain.then_some((stat << 16, prop.min << cost.val_shift))
    }

    /// A chipped amethyst contributes the weapon (0x30), helm (0x60) or shield (0x90) block through
    /// its parent. Check partial set slots once per set and full bonuses up to the first negative
    /// code.
    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn installed_gem_fillers_and_set_bonuses_reach_the_player() {
        let data = installed();
        let tables = &data.tables;
        let template = crate::item::affix_tests::generated_items(&data).into_iter().next().unwrap();
        let class_of = |code: &[u8; 4]| (0..tables.items.len() as i32).find(|&c| tables.item(c).is_some_and(|r| r.code_bytes() == *code)).unwrap();
        let gem = class_of(b"gcv ");
        let gem_row = &tables.gems[tables.gem_offsets[&gem]];
        let mut seen = 0;
        for apply_type in 0..3u8 {
            let Some(parent_class) = (0..tables.items.len() as i32).find(|&c| {
                tables.item(c).is_some_and(|r| r.gem_apply_type() == apply_type) && (apply_type != 0 || tables.is_a(c, WEAPON))
            }) else {
                continue;
            };
            let mut expected: BTreeMap<u32, i32> = BTreeMap::new();
            let block = 0x30 + 0x30 * usize::from(apply_type);
            for k in 0..3 {
                let prop = Property::at(gem_row, block + 16 * k);
                if prop.code < 0 {
                    break;
                }
                let (key, value) = constant(tables, prop).expect("a constant gem property");
                *expected.entry(key).or_default() += value;
            }
            assert!(!expected.is_empty(), "gem block {apply_type}");
            let mut parent = bare(&template, tables, parent_class, 0x100);
            parent.body_loc = if apply_type == 0 { RIGHT_ARM } else if apply_type == 1 { 1 } else { LEFT_ARM };
            let mut filler = bare(&template, tables, gem, 0x101);
            filler.mode = mode::SOCKETED;
            parent.socketed.push(filler);
            let got = player_item_stats(tables, std::slice::from_ref(&parent), None, &wearer(1));
            for (key, value) in &expected {
                assert_eq!(got.get(key), Some(value), "gem block {apply_type} stat {:#x}", key >> 16);
            }
            seen += 1;
        }
        assert_eq!(seen, 3, "a weapon, a helm and a shield parent");

        // A set whose bonus properties are all constant func-1 properties.
        let slots = |def: &crate::item::tables::SetDef, pieces: i32| -> Option<BTreeMap<u32, i32>> {
            let partial = 2 * pieces.min(def.items_count - 1) - 2;
            let mut props: Vec<Property> = def.partial.iter().take(partial.max(0) as usize).copied().filter(|p| p.code >= 0).collect();
            if pieces >= def.items_count {
                props.extend(def.full.iter().copied().take_while(|p| p.code >= 0));
            }
            let mut out = BTreeMap::new();
            for prop in props {
                let (key, value) = constant(tables, prop)?;
                *out.entry(key).or_default() += value;
            }
            (!out.is_empty()).then_some(out)
        };
        let mut checked = 0;
        for (set, def) in tables.set_defs.iter().enumerate() {
            if def.items_count < 3 {
                continue;
            }
            let (Some(two), Some(all)) = (slots(def, 2), slots(def, def.items_count)) else { continue };
            let pieces: Vec<Item> = tables
                .sets
                .iter()
                .enumerate()
                .filter(|(_, s)| i16_at(&s.row, 0x2C) as usize == set)
                .filter_map(|(f, s)| {
                    let class = (0..tables.items.len() as i32).find(|&c| tables.item(c).is_some_and(|r| r.code() == s.code))?;
                    let mut item = bare(&template, tables, class, 0x200 + f as u32);
                    item.quality = QUALITY_SET;
                    item.file_index = f as i32;
                    Some(item)
                })
                .collect();
            if pieces.len() as i32 != def.items_count {
                continue;
            }
            // The set bonus list holds the set's bonuses; each piece adds nothing of its own here.
            let only = |items: &[Item]| -> BTreeMap<u32, i32> { player_item_stats(tables, items, None, &wearer(1)) };
            for (items, expected) in [(&pieces[..2], &two), (&pieces[..], &all)] {
                let got = only(items);
                for (key, value) in expected {
                    assert_eq!(got.get(key), Some(value), "set {set} with {} pieces stat {:#x}", items.len(), key >> 16);
                }
            }
            // With one piece the list contains only the set ID marker.
            let marker: BTreeMap<u32, i32> = [(STAT_VALUE << 16, set as i32)].into_iter().filter(|e| e.1 != 0).collect();
            assert_eq!(only(&pieces[..1]), marker, "set {set}: one piece adds no partial bonus");
            checked += 1;
        }
        assert!(checked > 0, "a set with constant bonus properties");
    }
}

#[cfg(test)]
mod state_formula_tests {
    use super::*;
    use crate::item::{
        drop::quality,
        item_save_replenish_tests::make_item,
        statlist::build_stat_costs,
        tables::{ITEMS_STRIDE, ITEMTYPES_STRIDE, ItemRow, ItemTypeRow},
    };

    const STAT: u32 = 20;
    const CHARM: &[u8; 4] = b"cm1 ";

    fn tables() -> ItemTables {
        let mut row = vec![0; ITEMS_STRIDE];
        row[0x80..0x84].copy_from_slice(CHARM);
        row[0x10f..=0x110].copy_from_slice(&[1, 1]);
        row[0x11e..0x120].copy_from_slice(&13i16.to_le_bytes());
        ItemTables::synthetic(vec![ItemRow(row)], vec![ItemTypeRow(vec![0; ITEMTYPES_STRIDE]); 14], vec![])
    }

    fn copy(tables: &ItemTables, guid: u32, page: u8, pos: (i32, i32), value: i32) -> Item {
        let mut item = make_item(tables, guid, CHARM, mode::CONTAINER, page, 0);
        item.quality = quality::UNIQUE;
        item.pos = pos;
        item.stats.insert(STAT, value);
        item
    }

    #[test]
    fn item_op2_reads_a_state_stat_base_without_counting_it_twice() {
        const BASE: usize = 25;
        const PER: u32 = STAT + 1;
        const TARGET: u32 = STAT;
        let mut row = vec![0; ITEMS_STRIDE];
        row[0x80..0x84].copy_from_slice(CHARM);
        row[0x10f..=0x110].copy_from_slice(&[1, 1]);
        row[0x11e..0x120].copy_from_slice(&13i16.to_le_bytes());
        let mut tables = ItemTables::synthetic(vec![ItemRow(row)], vec![ItemTypeRow(vec![0; ITEMTYPES_STRIDE]); 14], vec![]);
        let mut rows = vec![vec![0u8; 0x144]; 32];
        for r in &mut rows {
            r[0x56..0x5E].fill(0xFF);
        }
        rows[PER as usize][0x54] = 2;
        rows[PER as usize][0x56..0x58].copy_from_slice(&(BASE as u16).to_le_bytes());
        rows[PER as usize][0x58..0x5A].copy_from_slice(&(TARGET as u16).to_le_bytes());
        tables.stat_costs = build_stat_costs(&rows);
        let mut charm = make_item(&tables, 1, CHARM, mode::CONTAINER, PAGE_INVENTORY, 0);
        charm.quality = quality::UNIQUE;
        charm.pos = (0, 0);
        charm.stats.clear();
        charm.stats.insert(PER, 2);
        let data = crate::item::ground::LootData::new(tables);
        let mut game = crate::egress::frame::Game::default();
        let vitals = crate::egress::vitals::PlayerVitals { hitpoints: 100 << 8, max_life: 100 << 8, position: (100, 100), ..Default::default() };
        game.clients.push(crate::egress::frame::Client { guid: 10, room: Some(1), unit: Some(vitals), ..Default::default() });
        let spec = crate::monster::live::PlayerSpec {
            client: 0, strength: 20, dexterity: 20, armor_class: 0, tohit: 0, tohit_factor: 5,
            seed: (1, 2), vitality: 20, energy: 15, stats: &[],
        };
        let mut area = crate::monster::live::Area::new(crate::monster::live_tests::fixture_rules(), &game, &[spec], &[]);
        let inventory = Inventory { items: vec![charm], ..Default::default() };
        let bonuses = |unit: &crate::monster::live::Unit| {
            let (g, root) = equipment_graph(&data, &inventory, unit, true);
            g.bonuses(&data.tables.stat_costs, root)
        };
        assert_eq!(bonuses(&area.st.units[0]).get(&(TARGET << 16)), None);
        let mut list = crate::monster::states::StatList::new(0, 0, 0, 10);
        list.set_stat(BASE as u32, 10, 0);
        area.st.units[0].states.attach(list);
        let after = bonuses(&area.st.units[0]);
        assert_eq!(after.get(&(TARGET << 16)), Some(&20));
        assert_eq!(after.get(&((BASE as u32) << 16)), None);
    }

    #[test]
    fn item_op2_covers_state_only_and_attribute_op_bases() {
        // Item stats scaled by a state-only counter (into strength, vitality, or both attributes) and by strength itself.
        const STRENGTH: usize = 0;
        const DEXTERITY: usize = 2;
        const VITALITY: usize = 3;
        const DAMAGE_PERCENT: usize = 25;
        const COUNTER_A: usize = 20;
        const COUNTER_B: usize = 21;
        const COUNTER_C: usize = 22;
        let per: [(u32, usize, usize, i32); 5] = [
            (26, COUNTER_A, STRENGTH, 1),
            (27, COUNTER_B, VITALITY, 2),
            (28, COUNTER_C, STRENGTH, 3),
            (29, COUNTER_C, DEXTERITY, 4),
            (30, STRENGTH, DAMAGE_PERCENT, 1),
        ];
        let mut tables = tables();
        let mut rows = vec![vec![0u8; 0x144]; 32];
        for row in &mut rows {
            row[0x56..0x5E].fill(0xFF);
        }
        for (stat, base, target, _) in per {
            rows[stat as usize][0x54] = 2;
            rows[stat as usize][0x56..0x58].copy_from_slice(&(base as u16).to_le_bytes());
            rows[stat as usize][0x58..0x5A].copy_from_slice(&(target as u16).to_le_bytes());
        }
        tables.stat_costs = build_stat_costs(&rows);
        let mut charm = copy(&tables, 1, PAGE_INVENTORY, (0, 0), 0);
        charm.stats.clear();
        for (stat, _, _, rate) in per {
            charm.stats.insert(stat, rate);
        }
        let data = crate::item::ground::LootData::new(tables);
        let mut game = crate::egress::frame::Game::default();
        let vitals = crate::egress::vitals::PlayerVitals { hitpoints: 100 << 8, max_life: 100 << 8, position: (100, 100), ..Default::default() };
        game.clients.push(crate::egress::frame::Client { guid: 10, room: Some(1), unit: Some(vitals), ..Default::default() });
        let spec = crate::monster::live::PlayerSpec {
            client: 0, strength: 20, dexterity: 20, armor_class: 0, tohit: 0, tohit_factor: 5,
            seed: (1, 2), vitality: 20, energy: 15, stats: &[],
        };
        let mut area = crate::monster::live::Area::new(crate::monster::live_tests::fixture_rules(), &game, &[spec], &[]);
        let inventory = Inventory { items: vec![charm], ..Default::default() };
        let mut list = crate::monster::states::StatList::new(0, 0, 0, 10);
        for (stat, value) in [(COUNTER_A, 5), (COUNTER_B, 6), (COUNTER_C, 7), (STRENGTH, 10)] {
            list.set_stat(stat as u32, value, 0);
        }
        area.st.units[0].states.attach(list);
        for pass in 0..2 {
            let (g, root) = equipment_graph(&data, &inventory, &area.st.units[0], true);
            let bonuses = g.bonuses(&data.tables.stat_costs, root);
            let at = |stat: usize| bonuses.get(&((stat as u32) << 16)).copied().unwrap_or(0);
            let strength = 5 + 3 * 7;
            assert_eq!([at(STRENGTH), at(VITALITY), at(DEXTERITY)], [strength, 2 * 6, 4 * 7], "pass {pass}");
            assert_eq!(at(DAMAGE_PERCENT), 20 + strength + 10, "pass {pass}: base, equipment and state strength");
            assert_eq!([COUNTER_A, COUNTER_B, COUNTER_C].map(at), [0; 3], "pass {pass}");
            area.st.units[0].item_stats = bonuses;
        }
    }

    #[test]
    fn item_op2_reads_derived_state_base_without_double_counting() {
        const VITALITY: usize = 3;
        const VIT_PCT: u32 = 25;
        const PER_VIT: u32 = STAT + 1;
        const TARGET: u32 = STAT;
        let mut tables = tables();
        let mut rows = vec![vec![0u8; 0x144]; 32];
        for row in &mut rows {
            row[0x56..0x5E].fill(0xFF);
        }
        rows[VIT_PCT as usize][0x54] = 11;
        rows[VIT_PCT as usize][0x58..0x5A].copy_from_slice(&(VITALITY as u16).to_le_bytes());
        rows[PER_VIT as usize][0x54] = 2;
        rows[PER_VIT as usize][0x56..0x58].copy_from_slice(&(VITALITY as u16).to_le_bytes());
        rows[PER_VIT as usize][0x58..0x5A].copy_from_slice(&(TARGET as u16).to_le_bytes());
        tables.stat_costs = build_stat_costs(&rows);
        let ops = std::sync::Arc::new(crate::item::statlist::StateOps::new(&tables.stat_costs));
        let mut charm_only_op2 = copy(&tables, 1, PAGE_INVENTORY, (0, 0), 0);
        charm_only_op2.stats.clear();
        charm_only_op2.stats.insert(PER_VIT, 2);
        let mut charm_with_pct = charm_only_op2.clone();
        charm_with_pct.stats.insert(VIT_PCT, 50);
        let data = crate::item::ground::LootData::new(tables);
        let mut game = crate::egress::frame::Game::default();
        let vitals = crate::egress::vitals::PlayerVitals { hitpoints: 100 << 8, max_life: 100 << 8, position: (100, 100), ..Default::default() };
        game.clients.push(crate::egress::frame::Client { guid: 10, room: Some(1), unit: Some(vitals), ..Default::default() });
        let spec = crate::monster::live::PlayerSpec {
            client: 0, strength: 20, dexterity: 20, armor_class: 0, tohit: 0, tohit_factor: 5,
            seed: (1, 2), vitality: 20, energy: 15, stats: &[],
        };
        let mut area = crate::monster::live::Area::new(crate::monster::live_tests::fixture_rules(), &game, &[spec], &[]);
        area.st.units[0].states.ops = Some(ops);
        // With base vitality 20 and +100% vitality state, derived vitality is +20 (total 40).
        let mut list = crate::monster::states::StatList::new(0, 0, 0, 10);
        list.set_stat(VIT_PCT, 100, 0);
        area.st.units[0].states.attach(list);

        // Case 1: item op 2 only — reads base 20 + state-derived 20 = 40 -> +80 TARGET, no VITALITY bonus in item_stats.
        let inv_plain = Inventory { items: vec![charm_only_op2], ..Default::default() };
        let (g, root) = equipment_graph(&data, &inv_plain, &area.st.units[0], true);
        let bonuses = g.bonuses(&data.tables.stat_costs, root);
        assert_eq!(bonuses.get(&(TARGET << 16)), Some(&80));
        assert_eq!(bonuses.get(&((VITALITY as u32) << 16)), None);
        area.st.units[0].item_stats = bonuses;
        assert_eq!(area.st.units[0].stat(VITALITY as u32), 40);

        // Case 2: item adds both op 2 and +50% VITALITY_PERCENT — equipment % applies once to base 20 (+10),
        // op 2 sees 20 + 10 + 20 = 50 (+100 TARGET), and total unit vitality is 20 + (50% + 100%) = 50.
        area.st.units[0].item_stats.clear();
        let inv_pct = Inventory { items: vec![charm_with_pct], ..Default::default() };
        let (g, root) = equipment_graph(&data, &inv_pct, &area.st.units[0], true);
        let bonuses = g.bonuses(&data.tables.stat_costs, root);
        assert_eq!(bonuses.get(&((VITALITY as u32) << 16)), Some(&10));
        assert_eq!(bonuses.get(&(TARGET << 16)), Some(&100));
        area.st.units[0].flat_item_ops.insert(VITALITY as u32, g.flat_bonus(&data.tables.stat_costs, root, VITALITY as u32));
        area.st.units[0].item_stats = bonuses;
        assert_eq!(area.st.units[0].stat(VITALITY as u32), 50);

        // Case 3: newly equipped +10 flat vitality alongside +100% vitality state and op 2 multiplier 2.
        // First sync (stale unit.item_stats/flat_item_ops) and second sync must both yield 60 vitality / +120 TARGET.
        let mut charm_flat = copy(&data.tables, 1, PAGE_INVENTORY, (0, 0), 0);
        charm_flat.stats.clear();
        charm_flat.stats.insert(PER_VIT, 2);
        charm_flat.stats.insert(VITALITY as u32, 10);
        area.st.units[0].item_stats.clear();
        area.st.units[0].flat_item_ops.clear();
        let inv_flat = Inventory { items: vec![charm_flat], ..Default::default() };
        for pass in 0..2 {
            let (g, root) = equipment_graph(&data, &inv_flat, &area.st.units[0], true);
            let bonuses = g.bonuses(&data.tables.stat_costs, root);
            assert_eq!(bonuses.get(&((VITALITY as u32) << 16)), Some(&10), "pass {pass}");
            assert_eq!(bonuses.get(&(TARGET << 16)), Some(&120), "pass {pass}");
            area.st.units[0].flat_item_ops.insert(VITALITY as u32, g.flat_bonus(&data.tables.stat_costs, root, VITALITY as u32));
            area.st.units[0].item_stats = bonuses;
            assert_eq!(area.st.units[0].stat(VITALITY as u32), 60, "pass {pass}");
        }

        // Case 4: +10 flat state vitality + +50% equipped vitality + op 2 multiplier 2.
        // Graph and Unit::stat both see 20 + 10 + 50% of 30 = 45 vitality (+90 TARGET), idempotent across syncs.
        area.st.units[0].states.lists.clear();
        let mut flat_state = crate::monster::states::StatList::new(0, 0, 0, 10);
        flat_state.set_stat(VITALITY as u32, 10, 0);
        area.st.units[0].states.attach(flat_state);
        area.st.units[0].item_stats.clear();
        area.st.units[0].flat_item_ops.clear();
        for pass in 0..2 {
            let (g, root) = equipment_graph(&data, &inv_pct, &area.st.units[0], true);
            let bonuses = g.bonuses(&data.tables.stat_costs, root);
            assert_eq!(bonuses.get(&((VITALITY as u32) << 16)), Some(&10), "pass {pass}");
            assert_eq!(bonuses.get(&(TARGET << 16)), Some(&90), "pass {pass}");
            area.st.units[0].flat_item_ops.insert(VITALITY as u32, g.flat_bonus(&data.tables.stat_costs, root, VITALITY as u32));
            area.st.units[0].item_stats = bonuses;
            assert_eq!(area.st.units[0].stat(VITALITY as u32), 45, "pass {pass}");
        }
    }
}
