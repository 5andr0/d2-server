//! Resolve skill selections from class defaults, learned levels, books, scrolls and equipment.
//! Player skills use owner -1. Item-granted skills start at level zero and become unavailable when
//! the bonus disappears. [`Hands`] tracks both selections for combat.

use std::collections::{BTreeMap, BTreeSet};

use super::pickup::{Inventory, Status, UNIT_PLAYER};
use crate::monster::ai::UnitId;
use crate::monster::live::State;

/// Basic attack.
pub(crate) const SKILL_ATTACK: i32 = 0;
/// Off-hand swing.
pub(crate) const SKILL_LEFT_HAND_SWING: i32 = 5;
/// State suppressing mana regeneration.
pub(crate) const STATE_NOMANAREGEN: u32 = 85;
/// Skill shrine state.
pub(crate) const STATE_SHRINE_SKILL: u32 = 134;
/// The owner id of a unit's own skill.
pub(crate) const OWN: u32 = u32::MAX;

pub(crate) const SKILLDESC_MEMBER: &str = r"data\global\excel\skilldesc.bin";
const SKILLS_STRIDE: usize = 0x23C;
const SKILLDESC_STRIDE: usize = 0x120;
const CHARSTATS_STRIDE: usize = 0xC4;

/// Stats that modify skill levels.
mod stat {
    pub(super) const ITEM_ADDCLASSSKILLS: u32 = 83;
    pub(super) const ITEM_NONCLASSSKILL: u32 = 97;
    pub(super) const ITEM_SINGLESKILL: u32 = 107;
    pub(super) const ITEM_ELEMSKILL: u32 = 126;
    pub(super) const ITEM_ALLSKILLS: u32 = 127;
    pub(super) const ITEM_ADDSKILL_TAB: u32 = 188;
}

/// Skill and description columns used for selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkillRule {
    /// `charclass` (0x0C).
    pub(crate) charclass: i8,
    /// Aura flag in bit 5 of the first flag byte.
    pub(crate) aura: bool,
    /// `aurastate` (0x80).
    pub(crate) aura_state: i16,
    /// Unsigned elemental type byte at 0x1DC used for level bonuses.
    pub(crate) etype: u8,
    /// Description index at 0x194 selects the skill page at offset 0x02. Missing descriptions use
    /// zero.
    pub(crate) skill_page: i8,
    /// Five skill eligibility flag bytes at 0x04..0x09.
    pub(crate) flags: [u8; 5],
    /// `range` (0x14).
    pub(crate) range: u8,
    /// `itypea1..3` (0x18), `itypeb1..3` (0x1E), `etypea1..2` (0x24), `etypeb1..2` (0x28).
    pub(crate) itypea: [i16; 3],
    pub(crate) itypeb: [i16; 3],
    pub(crate) etypea: [i16; 2],
    pub(crate) etypeb: [i16; 2],
}

/// `skills.bin` with `skilldesc.bin`.
pub(crate) fn parse_rules(skills: &[u8], skilldesc: &[u8]) -> std::io::Result<Vec<SkillRule>> {
    let (_, rows) = crate::preset_resources::table_records(skills, "skills.bin", SKILLS_STRIDE)?;
    let (_, desc) = crate::preset_resources::table_records(skilldesc, "skilldesc.bin", SKILLDESC_STRIDE)?;
    let i16_at = |r: &[u8], at: usize| i16::from_le_bytes([r[at], r[at + 1]]);
    Ok(rows
        .chunks_exact(SKILLS_STRIDE)
        .map(|r| {
            let page = usize::try_from(i16_at(r, 0x194))
                .ok()
                .and_then(|d| desc.get(d * SKILLDESC_STRIDE..(d + 1) * SKILLDESC_STRIDE))
                .map_or(0, |d| d[0x02] as i8);
            SkillRule {
                charclass: r[0x0C] as i8,
                aura: r[0x04] & 0x20 != 0,
                aura_state: i16_at(r, 0x80),
                etype: r[0x1DC],
                skill_page: page,
                flags: [r[0x04], r[0x05], r[0x06], r[0x07], r[0x08]],
                range: r[0x14],
                itypea: [i16_at(r, 0x18), i16_at(r, 0x1A), i16_at(r, 0x1C)],
                itypeb: [i16_at(r, 0x1E), i16_at(r, 0x20), i16_at(r, 0x22)],
                etypea: [i16_at(r, 0x24), i16_at(r, 0x26)],
                etypeb: [i16_at(r, 0x28), i16_at(r, 0x2A)],
            }
        })
        .collect())
}

/// Skill and owner selected for one hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hand {
    pub(crate) skill: i32,
    pub(crate) owner: u32,
}

impl Default for Hand {
    /// Default both hands to the player's Attack skill.
    fn default() -> Self {
        Self { skill: SKILL_ATTACK, owner: OWN }
    }
}

/// The player's selected skills and the unit-side work a selection leaves for the area.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hands {
    pub(crate) left: Hand,
    pub(crate) right: Hand,
    /// Remember each hand's skill and owner for fallback. Weapon swaps reset the saved pairs to
    /// Attack.
    pub(crate) left_data: Hand,
    pub(crate) right_data: Hand,
    /// Other weapon set's saved skills, defaulting to Attack.
    pub(crate) switch_left: Hand,
    pub(crate) switch_right: Hand,
    /// Whether the alternate weapon set is selected.
    pub(crate) weapon_swapped: bool,
    /// A right-hand selection restores mana regeneration.
    pub(crate) clear_no_mana_regen: bool,
    /// The previous right skill was an aura: its `aurastate` list and state go.
    pub(crate) aura_states_off: Vec<i16>,
    /// Save both switch selections before moving equipment and apply them after stats change.
    pub(crate) pending_switch: Option<(Hand, Hand)>,
}

/// Send 0x23 with unit type, ID, hand, 16-bit skill ID and owner.
pub(crate) fn set_skill_packet(unit_type: u8, guid: u32, left: bool, skill: i32, owner: u32) -> Vec<u8> {
    let mut p = vec![0x23, unit_type];
    p.extend_from_slice(&guid.to_le_bytes());
    p.push(u8::from(left));
    p.extend_from_slice(&(skill as u16).to_le_bytes());
    p.extend_from_slice(&owner.to_le_bytes());
    p
}

impl Inventory {
    /// Select a resolved skill and queue 0x23. The caller decides whether to remember the selection
    /// as the hand's fallback.
    pub(crate) fn server_select_skill(
        &mut self,
        rules: &[SkillRule],
        guid: u32,
        left: bool,
        skill: i32,
        owner: u32,
        packets: &mut Vec<Vec<u8>>,
        _unported: &mut Vec<(u32, &'static str)>,
    ) {
        if skill == SKILL_LEFT_HAND_SWING {
            return;
        }
        if !left {
            self.hands.clear_no_mana_regen = true;
        }
        let previous = self.hands.right;
        let hand = Hand { skill, owner };
        if left {
            self.hands.left = hand;
        } else {
            self.hands.right = hand;
        }
        packets.push(set_skill_packet(UNIT_PLAYER, guid, left, skill, owner));
        if left {
            return;
        }
        if let Some(row) = usize::try_from(previous.skill).ok().and_then(|s| rules.get(s)) {
            if row.aura {
                // Remove the old aura list and state. No periodic skill timers run here.
                self.hands.aura_states_off.push(row.aura_state);
            }
        }
        // The area initializes the new aura after selection.
    }

    /// Reset hands using a depleted item skill, left before right.
    pub(crate) fn reset_emptied_skill(&mut self, rules: &[SkillRule], guid: u32, skill: i32, packets: &mut Vec<Vec<u8>>, unported: &mut Vec<(u32, &'static str)>) {
        let own = Hand { skill, owner: OWN };
        if self.hands.left == own {
            self.server_select_skill(rules, guid, true, SKILL_ATTACK, OWN, packets, unported);
        }
        if self.hands.right == own {
            self.server_select_skill(rules, guid, false, SKILL_ATTACK, OWN, packets, unported);
        }
    }
}

/// Combine base layer zero, [`Inventory::item_stats`] and attached state lists.
fn current(unit: &crate::monster::live::Unit, items: &BTreeMap<u32, i32>, stat: u32, layer: u32) -> i32 {
    let key = (stat << 16) | (layer & 0xFFFF);
    let base = if layer == 0 { unit.base_stats().get(&stat).copied().unwrap_or(0) } else { 0 };
    let lists = unit
        .states
        .lists
        .iter()
        .filter_map(|l| l.stats.binary_search_by_key(&key, |(k, _)| *k).ok().map(|i| l.stats[i].1))
        .fold(0i32, i32::wrapping_add);
    base.wrapping_add(items.get(&key).copied().unwrap_or(0)).wrapping_add(lists)
}

/// The player's skills `(skill, base level)`, all with owner -1.
fn player_skills(st: &State, unit: &crate::monster::live::Unit, inventory: &Inventory) -> Vec<(i32, i32)> {
    let Some(loot) = st.loot.as_ref() else { return Vec::new() };
    let rules = &loot.data.skill_rules;
    let count = rules.len() as i32;
    let mut skills: Vec<(i32, i32)> = vec![(SKILL_ATTACK, 1)];
    let alloc = |skills: &mut Vec<(i32, i32)>, skill: i32, level: i32| {
        if !skills.iter().any(|s| s.0 == skill) {
            skills.push((skill, level));
        }
    };
    // Allocate valid default skills from the ten class slots starting at 0xAE.
    let at = usize::try_from(unit.class_id).ok().map(|c| c * CHARSTATS_STRIDE);
    if let Some(row) = at.and_then(|at| loot.data.charstats.get(at..at + CHARSTATS_STRIDE)) {
        for k in 0..10 {
            let skill = i32::from(i16::from_le_bytes([row[0xAE + 2 * k], row[0xAF + 2 * k]]));
            if (0..count).contains(&skill) {
                alloc(&mut skills, skill, 1);
            }
        }
    }
    if let Some(learned) = st.combat.skill_levels.get(&unit.id) {
        for (&skill, &level) in learned {
            match skills.iter_mut().find(|s| s.0 == skill) {
                Some(s) => s.1 = level,
                None => skills.push((skill, level)),
            }
        }
    }
    for (skill, level) in inventory_skills(rules, unit.class_id, inventory) {
        alloc(&mut skills, skill, level);
    }
    skills
}

/// Books, scrolls and skill bonuses add player-owned entries. Charges retain the granting item's ID.
fn inventory_skills<'a>(rules: &'a [SkillRule], class: i32, inventory: &'a Inventory) -> impl Iterator<Item = (i32, i32)> + 'a {
    let books = inventory.skills.iter().map(|&(skill, _)| (skill, 1));
    books.chain(equipment_skills(rules, class, &inventory.item_stats).map(|skill| (skill, 0)))
}

pub(super) fn equipment_skills<'a>(
    rules: &'a [SkillRule],
    class: i32,
    stats: &'a std::collections::BTreeMap<u32, i32>,
) -> impl Iterator<Item = i32> + 'a {
    stats.iter().filter_map(move |(&key, &value)| equipment_skill(rules, class, key, value))
}

fn equipment_skill(rules: &[SkillRule], class: i32, key: u32, value: i32) -> Option<i32> {
    let (id, skill) = (key >> 16, (key & 0xFFFF) as i32);
    let grants = id == stat::ITEM_NONCLASSSKILL
        || (id == stat::ITEM_SINGLESKILL && rules.get(skill as usize).is_some_and(|r| i32::from(r.charclass) == class));
    (value != 0 && skill != SKILL_ATTACK && grants).then_some(skill)
}

fn skill_modifier(key: u32) -> bool {
    matches!(key >> 16, stat::ITEM_ADDCLASSSKILLS | stat::ITEM_NONCLASSSKILL | stat::ITEM_SINGLESKILL
        | stat::ITEM_ELEMSKILL | stat::ITEM_ALLSKILLS | stat::ITEM_ADDSKILL_TAB)
}

/// A recipe completed on an attached item changes the wearer's stats one property at
/// a time. Keep these deltas only for the load that rolled them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RolledSkillStats(Vec<(u32, i32)>);

impl RolledSkillStats {
    fn total(&self, key: u32) -> i32 {
        self.0.iter().filter(|&&(k, _)| k == key).fold(0i32, |sum, &(_, delta)| sum.wrapping_add(delta))
    }

    pub(super) fn observe(&mut self, list: &super::affix::ModList) {
        for &(key, value) in &list.stats {
            if skill_modifier(key) {
                let delta = value.wrapping_sub(self.total(key));
                if delta != 0 {
                    self.0.push((key, delta));
                }
            }
        }
    }
}

/// A newly attached item allocates a player skill only once. Apply preexisting
/// modifiers in key order, then any properties rolled as the sockets were filled.
pub(crate) fn loaded_grant_updates(
    rules: &[SkillRule], class: i32, base: &[(i32, i32)], graph: &super::statlist::Graph, root: usize,
    restored: &[super::save::RestoredRecord],
) -> Vec<(u32, i32, i32)> {
    let mut owned: BTreeSet<_> = base.iter().map(|&(skill, _)| skill).collect();
    let mut stats = BTreeMap::<u32, i32>::new();
    let mut updates = Vec::new();
    let empty = RolledSkillStats::default();
    for list in graph.lists.iter().filter(|l| l.parent == Some(root)) {
        let entries = if list.ex() { &list.full } else { &list.base };
        let rolled = restored.iter().find(|r| r.guid == list.owner_guid).map_or(&empty, |r| &r.rolled_skills);
        let attached = entries.iter().filter_map(|(&key, &value)| {
            if !skill_modifier(key) {
                return None;
            }
            let initial = value.wrapping_sub(rolled.total(key));
            (initial != 0).then_some((key, initial))
        });
        for (key, value) in attached.chain(rolled.0.iter().copied()) {
            let amount = stats.entry(key).or_default();
            *amount = amount.wrapping_add(value);
            let Some(skill) = equipment_skill(rules, class, key, value) else { continue };
            if owned.insert(skill) {
                let bonus = skill_level_bonus(rules, class, skill, 0, |id, layer| {
                    stats.get(&super::statlist::key(id, layer)).copied().unwrap_or(0)
                });
                updates.push((list.owner_guid, skill, bonus));
            }
        }
    }
    updates
}

/// Equipment supplies player-owned skills with no hard points. Books and scrolls
/// have their own base level, and charged skills belong to the item.
pub(crate) fn granted_skills(st: &State, player: UnitId) -> impl Iterator<Item = i32> + '_ {
    let grants = st.loot.as_ref().and_then(|loot| {
        let unit = st.units.get(player as usize).filter(|u| u.kind == u32::from(UNIT_PLAYER))?;
        let client = unit.client?;
        let inventory = loot.inventories.iter().find(|i| i.client == client)?;
        Some(equipment_skills(&loot.data.skill_rules, unit.class_id, &inventory.item_stats))
    });
    grants.into_iter().flatten()
}

/// Removing a player skill resets active references directly. Saved hand pairs and item charges
/// refer to separate entries. Hide grants from the skill list until equipment is reapplied.
pub(crate) fn clear_class_skill(st: &mut State, player: UnitId, client: usize, skill: i32) {
    if st.combat.current_skill.get(&player) == Some(&skill)
        && crate::monster::live::combat::item_charges::current_item_owner(st, player, skill).is_none()
    {
        st.combat.current_skill.remove(&player);
    }
    let Some(loot) = st.loot.as_mut() else { return };
    let inventory = loot.inventory(client);
    for id in [stat::ITEM_NONCLASSSKILL, stat::ITEM_SINGLESKILL] {
        inventory.item_stats.remove(&((id << 16) | skill as u32));
    }
    let own = Hand { skill, owner: OWN };
    if inventory.hands.left == own {
        inventory.hands.left = Hand::default();
        st.combat.left_skill.insert(player, SKILL_ATTACK);
    }
    if inventory.hands.right == own {
        inventory.hands.right = Hand::default();
        st.combat.right_skill.insert(player, SKILL_ATTACK);
    }
}

/// During a respec each equipped item is detached and reattached in turn. The first change to
/// a missing skill creates a zero-base entry even on detach. A depleted layer removes it again.
/// Read the bonus at each creation, before later modifiers on the item have changed.
pub(crate) fn respec_grant_updates(st: &State, player: UnitId, grants: &BTreeSet<i32>) -> Vec<(i32, i32)> {
    let mut updates = Vec::new();
    if grants.is_empty() {
        return updates;
    }
    let Some(loot) = st.loot.as_ref() else { return updates };
    let unit = &st.units[player as usize];
    let Some(inventory) = loot.inventories.iter().find(|i| Some(i.client) == unit.client) else { return updates };
    let (graph, root) = super::stats::equipment_graph(&loot.data, inventory, unit, st.rules.expansion);
    let mut missing = grants.clone();
    let mut snapshot = unit.item_stats.clone();
    for list in graph.lists.iter().filter(|l| l.parent == Some(root) && l.ex()) {
        for sign in [-1i32, 1] {
            for (&key, &value) in &list.full {
                let amount = snapshot.entry(key).or_default();
                *amount = amount.wrapping_add(sign.wrapping_mul(value));
                let depleted = *amount <= 0;
                let skill = (key & 0xFFFF) as i32;
                if value == 0 || !matches!(key >> 16, stat::ITEM_NONCLASSSKILL | stat::ITEM_SINGLESKILL) || !grants.contains(&skill) {
                    continue;
                }
                if missing.remove(&skill) {
                    updates.push((skill, level_bonus(&loot.data.skill_rules, unit, skill, &snapshot)));
                }
                if depleted {
                    missing.insert(skill);
                }
            }
        }
    }
    updates
}

/// Save fixup looks for the exact skill and owner before placement. The base list already
/// includes class defaults and learned ranks. Only active hands are selected during loading.
pub(crate) fn saved_selections(
    data: &super::ground::LootData,
    inventory: &Inventory,
    class: i32,
    base: &[(i32, i32)],
) -> impl Iterator<Item = (u8, Hand)> {
    let hands = &inventory.hands;
    let active = [(1, hands.left_data), (0, hands.right_data)];
    let affix = &data.tables.affix;
    let mut charges = None;
    active.into_iter().filter(move |&(_, hand)| {
        if hand.skill <= SKILL_ATTACK || hand.skill == SKILL_LEFT_HAND_SWING {
            return false;
        }
        if hand.owner == OWN {
            return base.iter().copied().chain(inventory_skills(&data.skill_rules, class, inventory)).any(|(skill, _)| skill == hand.skill);
        }
        let nodes = charges.get_or_insert_with(|| {
            crate::monster::live::combat::item_charges::equipped_charges(&inventory.items, affix.charged_bits, affix.charged_mask)
        });
        nodes.iter().any(|node| node.owner == hand.owner && node.skill == hand.skill)
    })
}

/// Calculate the level bonus from zero.
fn level_bonus(rules: &[SkillRule], unit: &crate::monster::live::Unit, skill: i32, items: &BTreeMap<u32, i32>) -> i32 {
    let shrine = if unit.states.get(STATE_SHRINE_SKILL) { 2 } else { 0 };
    skill_level_bonus(rules, unit.class_id, skill, shrine, |stat, layer| current(unit, items, stat, layer))
}

/// Live equipment callbacks visit changed keys in order. Later keys still have their
/// previous values when the granting stat allocates the skill.
pub(super) fn allocation_bonus(st: &State, player: UnitId, key: u32, before: &BTreeMap<u32, i32>, after: &BTreeMap<u32, i32>) -> i32 {
    let unit = &st.units[player as usize];
    let rules = &st.loot.as_ref().expect("item callback").data.skill_rules;
    let shrine = if unit.states.get(STATE_SHRINE_SKILL) { 2 } else { 0 };
    skill_level_bonus(rules, unit.class_id, (key & 0xFFFF) as i32, shrine, |id, layer| {
        let items = if super::statlist::key(id, layer) <= key { after } else { before };
        current(unit, items, id, layer)
    })
}

fn skill_level_bonus(rules: &[SkillRule], class_id: i32, skill: i32, shrine: i32, stat_value: impl Fn(u32, u32) -> i32) -> i32 {
    let Some(row) = usize::try_from(skill).ok().and_then(|s| rules.get(s)) else { return 0 };
    let layer = skill as u32 & 0xFFFF;
    let mut bonus = shrine + stat_value(stat::ITEM_ALLSKILLS, 0);
    let nonclass = if i32::from(row.charclass) == class_id {
        let class = class_id as u32;
        bonus = bonus.wrapping_add(stat_value(stat::ITEM_ADDCLASSSKILLS, class & 0xFFFF));
        if row.skill_page != 0 {
            let tab = (i32::from(row.skill_page) - 1 + i32::from(class_id as i16) * 8) as u32;
            bonus = bonus.wrapping_add(stat_value(stat::ITEM_ADDSKILL_TAB, tab));
        }
        stat_value(stat::ITEM_NONCLASSSKILL, layer).min(3)
    } else {
        stat_value(stat::ITEM_NONCLASSSKILL, layer)
    };
    bonus = bonus.wrapping_add(nonclass);
    if row.etype > 0 {
        bonus = bonus.wrapping_add(stat_value(stat::ITEM_ELEMSKILL, u32::from(row.etype)));
    }
    bonus.wrapping_add(stat_value(stat::ITEM_SINGLESKILL, layer))
}

/// Return the effective level for the requested owner (-1 for the player, otherwise an item ID), or
/// `None` for a missing skill.
pub(crate) fn skill_level(st: &State, player: UnitId, skill: i32, owner: u32) -> Option<i32> {
    let loot = st.loot.as_ref()?;
    let unit = &st.units[player as usize];
    let inventory = loot.inventories.iter().find(|i| Some(i.client) == unit.client)?;
    if owner != OWN {
        // Charged skills use their own level without player bonuses.
        return crate::monster::live::combat::item_charges::charged_level(st, player, skill, owner);
    }
    let &(_, base) = player_skills(st, unit, inventory).iter().find(|s| s.0 == skill)?;
    let level = base.wrapping_add(level_bonus(&loot.data.skill_rules, unit, skill, &unit.item_stats)).max(0);
    Some(level.min(st.rules.experience.max_level(0)))
}

/// Return the level bonus for a player-owned skill or zero if absent.
pub(crate) fn skill_bonus(st: &State, player: UnitId, skill: i32) -> i32 {
    let Some(loot) = st.loot.as_ref() else { return 0 };
    if base_level(st, player, skill).is_none() {
        return 0;
    }
    let unit = &st.units[player as usize];
    level_bonus(&loot.data.skill_rules, unit, skill, &unit.item_stats)
}

/// Base level of a player-owned skill, or `None` if absent.
pub(crate) fn base_level(st: &State, player: UnitId, skill: i32) -> Option<i32> {
    let loot = st.loot.as_ref()?;
    let unit = &st.units[player as usize];
    let inventory = loot.inventories.iter().find(|i| Some(i.client) == unit.client)?;
    player_skills(st, unit, inventory).iter().find(|s| s.0 == skill).map(|s| s.1)
}

/// Handle a skill selection request (0x3C).
pub(crate) fn select_skill_command(st: &mut State, client: usize, packet: &[u8], packets: &mut Vec<Vec<u8>>) -> Status {
    if packet.len() != 9 {
        return Status::BadParams;
    }
    let with_hand = u32::from_le_bytes(packet[1..5].try_into().expect("9 bytes"));
    let owner = u32::from_le_bytes(packet[5..9].try_into().expect("9 bytes"));
    let left = with_hand >> 31 != 0;
    let skill = (with_hand & 0x7FFF_FFFF) as i32;
    let Some(loot) = st.loot.as_mut() else { return Status::BadParams };
    // The player's inventory record (its default item skills) exists from the first command.
    loot.inventory(client);
    if skill >= loot.data.skill_rules.len() as i32 {
        return Status::BadParams;
    }
    let Some(player) = st.units.iter().position(|u| u.client == Some(client)) else { return Status::BadParams };
    if skill_level(st, player as UnitId, skill, owner).unwrap_or(0) == 0 {
        return Status::BadParams;
    }
    let guid = st.units[player].guid;
    let loot = st.loot.as_mut().expect("loot");
    let data = std::sync::Arc::clone(&loot.data);
    let mut unported = Vec::new();
    let inventory = loot.inventory(client);
    inventory.server_select_skill(&data.skill_rules, guid, left, skill, owner, packets, &mut unported);
    // Remember the new hand selection.
    if left {
        inventory.hands.left_data = inventory.hands.left;
    } else {
        inventory.hands.right_data = inventory.hands.right;
    }
    loot.unported.extend(unported);
    Status::Ok
}

/// Apply pending selections to the unit and combat skills. Right-hand changes also clear mana
/// regeneration suppression in outgoing vitals.
pub(crate) fn apply_selection(st: &mut State, client: usize) -> bool {
    apply_selection_in_game(st, client, None)
}

fn apply_selection_in_game(st: &mut State, client: usize, game: Option<&crate::egress::frame::Game>) -> bool {
    let Some(player) = st.units.iter().position(|u| u.client == Some(client)) else { return false };
    let Some(loot) = st.loot.as_mut() else { return false };
    let Some(inventory) = loot.inventories.iter_mut().find(|i| i.client == client) else { return false };
    let hands = std::mem::replace(&mut inventory.hands.clear_no_mana_regen, false);
    let auras = std::mem::take(&mut inventory.hands.aura_states_off);
    let (left, right) = (inventory.hands.left.skill, inventory.hands.right.skill);
    let id = st.units[player].id;
    st.combat.left_skill.insert(id, left);
    st.combat.right_skill.insert(id, right);
    // Removing an old aura or restoring regeneration can link the player before
    // the new right-hand skill sets any state of its own.
    let clear_regen = hands && st.units[player].states.get(STATE_NOMANAREGEN);
    if let Some(game) = game
        && (clear_regen || auras.iter().any(|&state| st.rules.states.valid(state as u32)))
    {
        st.link_player_for_update(game, id);
    }
    let rules = &st.rules.states;
    let unit = &mut st.units[player];
    if clear_regen {
        unit.states.set(rules, STATE_NOMANAREGEN, false);
    }
    let mut detached = Vec::new();
    for state in auras {
        let state = state as i32 as u32;
        if let Some(index) = unit.states.by_state(state) {
            // Expiration clears the state when its list is removed.
            detached.push(unit.states.lists.remove(index));
        }
        unit.states.set(rules, state, false);
    }
    let ids = detached.iter().flat_map(|list| list.stat_ids());
    crate::monster::live::combat::item_events::sync_state_item_events(st, id, ids);
    hands
}

/// Queue the area's 0x23 reply before applying the selection and syncing mana regeneration.
pub(crate) fn select_in_area(st: &mut State, game: &mut crate::egress::frame::Game, client: usize, packet: &[u8]) -> Status {
    let mut packets = Vec::new();
    let status = select_skill_command(st, client, packet, &mut packets);
    for packet in &packets {
        game.clients[client].queue_packet(packet);
    }
    if let (Some(loot), Some(unit)) = (st.loot.as_mut(), st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id)) {
        let frame = game.frame;
        for (_, what) in loot.unported.drain(..) {
            st.events.push(crate::monster::live::Event::Unported { frame, unit, what });
        }
    }
    if status == Status::Ok && apply_selection_in_game(st, client, Some(game)) {
        if let Some(vitals) = game.clients[client].unit.as_mut() {
            vitals.no_mana_regen = false;
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loaded_grants_use_the_bonus_at_first_allocation() {
        use crate::item::statlist::{Graph, UnitRef, key, unit_type};

        let mut rules = vec![SkillRule::default(); 40];
        rules[36].charclass = 1;
        rules[39].charclass = 1;
        let mut graph = Graph::default();
        let root = graph.alloc_ex(UnitRef { kind: unit_type::PLAYER, guid: 1, class_id: 1 }, 0);
        let first = graph.alloc_ex(UnitRef { kind: unit_type::ITEM, guid: 8, class_id: 0 }, 0);
        graph.lists[first].parent = Some(root);
        graph.lists[first].full = BTreeMap::from([
            (key(stat::ITEM_ADDCLASSSKILLS, 1), 2),
            (key(stat::ITEM_SINGLESKILL, 6), 1), // Another class.
            (key(stat::ITEM_SINGLESKILL, 36), 1),
            (key(stat::ITEM_ALLSKILLS, 0), 1), // Applies after the first grant.
        ]);
        let second = graph.alloc_ex(UnitRef { kind: unit_type::ITEM, guid: 9, class_id: 0 }, 0);
        graph.lists[second].parent = Some(root);
        graph.lists[second].full = BTreeMap::from([
            (key(stat::ITEM_NONCLASSSKILL, 6), 2),
            (key(stat::ITEM_SINGLESKILL, 36), 1),
            (key(stat::ITEM_SINGLESKILL, 39), 1),
        ]);
        assert_eq!(loaded_grant_updates(&rules, 1, &[(39, 1)], &graph, root, &[]), [(8, 36, 3), (9, 6, 4)]);
    }

    #[test]
    fn all_ten_default_skill_slots_are_granted_on_join() {
        use crate::item::ground::{Loot, LootData};
        use crate::item::tables::ItemTables;

        const CLASS: i32 = 2;
        let mut rules = vec![SkillRule { charclass: CLASS as i8, ..SkillRule::default() }; 60];
        for skill in [42, 45, 49] {
            rules[skill].charclass = -1;
        }
        let granted = |slots: [i16; 10]| {
            let mut charstats = vec![0xFF; (CLASS as usize + 2) * CHARSTATS_STRIDE];
            for (k, skill) in slots.iter().enumerate() {
                let at = CLASS as usize * CHARSTATS_STRIDE + 0xAE + 2 * k;
                charstats[at..at + 2].copy_from_slice(&skill.to_le_bytes());
            }
            let mut data = LootData::new(ItemTables::synthetic(vec![], vec![], vec![]));
            data.charstats = charstats;
            data.skill_rules = rules.clone();
            let mut area = crate::monster::live_tests::kill_award_area();
            area.st.loot = Some(Loot::new(std::sync::Arc::new(data), 1));
            area.st.units[0].class_id = CLASS;
            player_skills(&area.st, &area.st.units[0], &Inventory::default())
        };
        let level_one = |skills: &[i32]| std::iter::once(SKILL_ATTACK).chain(skills.iter().copied()).map(|s| (s, 1)).collect::<Vec<_>>();

        assert_eq!(granted([40, 41, 42, 43, 44, 45, 46, 47, 48, 49]), level_one(&[40, 41, 42, 43, 44, 45, 46, 47, 48, 49]));
        assert_eq!(granted([40, -1, 42, 60, 40, -1, 45, -2, -1, 49]), level_one(&[40, 42, 45, 49]));
    }

    #[test]
    fn set_skill_packet_matches_the_13_byte_0x23() {
        // [0x23][unit type 0][guid][hand 1 = left][skill u16][owner -1].
        assert_eq!(
            set_skill_packet(0, 0x1122_3344, true, 220, OWN),
            [0x23, 0, 0x44, 0x33, 0x22, 0x11, 1, 220, 0, 0xFF, 0xFF, 0xFF, 0xFF]
        );
    }

    /// Ignore off-hand swing, clear mana suppression on right-hand selection and reset depleted
    /// skills to Attack left hand first.
    #[test]
    fn server_select_skill_follows_skills_server() {
        let mut rules = vec![SkillRule::default(); 120];
        rules[100] = SkillRule { aura: true, aura_state: 33, ..SkillRule::default() };
        let mut inv = Inventory::default();
        let (mut packets, mut unported) = (Vec::new(), Vec::new());
        inv.server_select_skill(&rules, 7, true, SKILL_LEFT_HAND_SWING, OWN, &mut packets, &mut unported);
        assert!(packets.is_empty() && inv.hands == Hands::default());
        inv.server_select_skill(&rules, 7, false, 100, OWN, &mut packets, &mut unported);
        assert!(unported.is_empty());
        assert!(inv.hands.clear_no_mana_regen);
        inv.server_select_skill(&rules, 7, false, 6, OWN, &mut packets, &mut unported);
        assert_eq!(inv.hands.aura_states_off, vec![33]);
        inv.server_select_skill(&rules, 7, true, 6, OWN, &mut packets, &mut unported);
        packets.clear();
        inv.reset_emptied_skill(&rules, 7, 6, &mut packets, &mut unported);
        assert_eq!(packets, vec![set_skill_packet(0, 7, true, 0, OWN), set_skill_packet(0, 7, false, 0, OWN)]);
        assert_eq!((inv.hands.left, inv.hands.right), (Hand::default(), Hand::default()));
        packets.clear();
        inv.reset_emptied_skill(&rules, 7, 6, &mut packets, &mut unported);
        assert!(packets.is_empty());
    }
}
