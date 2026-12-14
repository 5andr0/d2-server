//! Equipment wear: the durability a melee hit takes from the attacker's weapon and from one
//! armour piece of the victim, the quantity a worn-out throwing stack loses, and the break of
//! equipped weapons whose durability ran out.
//!
//! The wear works on the player's carried items (`crate::item::pickup::Inventory`): the item
//! stats, the replenish timers and the packets live there. The combat's arm copies ([`Arms`])
//! take the same values, so the reload and depleted-stack checks see them.

use super::item_bridge::carried_client;
use super::*;
use crate::item::body::FLAG_BROKEN;
use crate::item::generate::{Item, mode, stat as istat};
use crate::item::replenish::{item_has_durability_full, item_max_stack_full, item_stat_total};
use crate::item::tables::{ItemTables, item_type};

/// The armour body locations one hit can wear, with their weights: head, torso, right arm,
/// left arm, belt, feet and gloves.
pub(crate) const ARMOR_WEAR_WEIGHTS: [(u8, i32); 7] = [(1, 3), (3, 5), (4, 4), (5, 4), (8, 2), (9, 2), (10, 2)];

/// The wear chance in percent of an armour piece and of a throwing weapon (expansion only).
pub(crate) const ARMOR_WEAR_CHANCE: i32 = 10;
/// The wear chance in percent of any other weapon.
pub(crate) const WEAPON_WEAR_CHANCE: i32 = 4;

/// What the skill wear of [`Ctx::use_quantity_and_durability`] reads from a weapon.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SkillWear {
    weapon: bool,
    stackable: bool,
    quantity: i32,
    pub(crate) durable: bool,
    durability: i32,
}

/// What a durability loss reads from a carried item.
#[derive(Clone, Copy, Debug)]
struct Wear {
    armor: bool,
    weapon: bool,
    durable: bool,
    throwable: bool,
    durability: i32,
    max_durability: i32,
    quantity: i32,
    version: u16,
    broken: bool,
    max_stack: i32,
}

impl Wear {
    fn of(tables: &ItemTables, item: &Item) -> Self {
        Self {
            armor: tables.is_a(item.class_id, item_type::ANY_ARMOR),
            weapon: tables.is_a(item.class_id, item_type::WEAPON),
            durable: item_has_durability_full(tables, item),
            throwable: tables.item_type_row(item.item_type).is_some_and(|row| row.throwable()),
            durability: item_stat_total(item, istat::DURABILITY),
            max_durability: crate::item::affix::max_durability(tables, item),
            quantity: item_stat_total(item, istat::QUANTITY),
            version: item.version,
            broken: item.flags & FLAG_BROKEN != 0,
            max_stack: item_max_stack_full(tables, item),
        }
    }
}

impl Ctx<'_> {
    /// The carried items of `player` and the item tables, or `None` without carried items.
    fn carried_items(&self, player: UnitId) -> Option<(usize, &ItemTables, &crate::item::pickup::Inventory)> {
        let client = carried_client(self.st, player)?;
        let loot = self.st.loot.as_ref()?;
        let inventory = loot.inventories.iter().find(|i| i.client == client)?;
        Some((client, &loot.data.tables, inventory))
    }

    /// The weapon a player's hit wears: the active weapon of its current skill (the arm the
    /// skill's `weapsel` picks for a dual wielder). Only carried items wear.
    fn equipped_weapon_for_wear(&self, player: UnitId) -> Option<u32> {
        self.carried_items(player)?;
        self.active_weapon_guid(player)
    }

    /// The equipment wear of a landed melee hit: the attacker's weapon when the attacker is a
    /// player, then, when the victim is a player, one equipped armour piece picked by weight
    /// on the victim's seed (a random start slot, then a weighted roll walked from it).
    pub(crate) fn reduce_equipment_durability(&mut self, victim: UnitId, attacker: UnitId) {
        if self.u(attacker).kind == UNIT_PLAYER
            && let Some(weapon) = self.equipped_weapon_for_wear(attacker)
        {
            self.reduce_durability(attacker, weapon);
        }
        if self.u(victim).kind != UNIT_PLAYER {
            return;
        }
        let Some((_, tables, inventory)) = self.carried_items(victim) else { return };
        let mut slots = [None; ARMOR_WEAR_WEIGHTS.len()];
        let mut total = 0_i32;
        for (k, &(loc, weight)) in ARMOR_WEAR_WEIGHTS.iter().enumerate() {
            let Some(item) = inventory.items.iter().find(|i| i.mode == mode::EQUIPMENT && i.body_loc == loc) else { continue };
            if tables.is_a(item.class_id, item_type::ANY_ARMOR) {
                total += weight;
                slots[k] = Some(item.guid);
            }
        }
        if total <= 0 {
            return;
        }
        let count = ARMOR_WEAR_WEIGHTS.len();
        let seed = &mut self.um(victim).seed;
        let mut slot = seed.draw_below(count as i32) as usize;
        let mut roll = seed.draw_below(total) as i32;
        loop {
            if let Some(guid) = slots[slot] {
                let weight = ARMOR_WEAR_WEIGHTS[slot].1;
                if roll < weight {
                    self.reduce_durability(victim, guid);
                    return;
                }
                roll -= weight;
            }
            slot = (slot + 1) % count;
            if roll < 0 {
                return;
            }
        }
    }

    /// The durability loss of carried item `guid` of `owner`: armour and weapons with
    /// durability lose one point at a roll of the owner's seed below the wear chance (10 for
    /// armour and, in the expansion only, throwing weapons; 4 for other weapons). A value still
    /// above zero is kept (at most the maximum) and sent. At zero an unbroken armour piece
    /// breaks; a stack with more than one left gives one up and returns to full durability; a
    /// last item or plain weapon keeps durability 0 and quantity 0 and runs the depleted-arm
    /// check. Each change goes to the owner as an item stat update.
    pub(crate) fn reduce_durability(&mut self, owner: UnitId, guid: u32) {
        let Some((client, tables, inventory)) = self.carried_items(owner) else { return };
        let Some(item) = inventory.items.iter().find(|i| i.guid == guid) else { return };
        let wear = Wear::of(tables, item);
        if !wear.armor && !wear.weapon {
            return;
        }
        if !wear.durable {
            return;
        }
        let chance = if wear.armor || wear.throwable {
            if !wear.armor && !self.st.rules.expansion {
                return;
            }
            ARMOR_WEAR_CHANCE
        } else {
            WEAPON_WEAR_CHANCE
        };
        if (self.um(owner).seed.draw() % 100) as i32 >= chance {
            return;
        }
        let left = wear.durability - 1;
        if left > 0 {
            let value = if left >= wear.max_durability { wear.max_durability } else { left };
            self.refresh_wear_durability(client, guid);
            self.set_worn_stat(owner, client, guid, istat::DURABILITY, value);
            self.send_item_stat(owner, guid, istat::DURABILITY, value);
            return;
        }
        if !wear.weapon && !wear.broken {
            self.break_item_guid(owner, guid);
            return;
        }
        if wear.version >= 1 {
            if wear.quantity > 1 {
                let quantity = wear.quantity - 1;
                self.set_worn_stat(owner, client, guid, istat::QUANTITY, quantity);
                self.send_item_stat(owner, guid, istat::QUANTITY, quantity);
                self.set_worn_stat(owner, client, guid, istat::DURABILITY, wear.max_durability);
                self.send_item_stat(owner, guid, istat::DURABILITY, wear.max_durability);
            } else {
                self.set_worn_stat(owner, client, guid, istat::DURABILITY, 0);
                self.send_item_stat(owner, guid, istat::DURABILITY, 0);
                self.set_worn_stat(owner, client, guid, istat::QUANTITY, 0);
                // The update carries the quantity read before the change.
                self.send_item_stat(owner, guid, istat::QUANTITY, wear.quantity);
                self.check_weapon_quantity(owner);
            }
            if wear.max_stack <= 0 {
                return;
            }
            self.refresh_wear_durability(client, guid);
            return;
        }
        self.set_worn_stat(owner, client, guid, istat::DURABILITY, 0);
        self.send_item_stat(owner, guid, istat::DURABILITY, 0);
    }

    /// The skill wear view of weapon `guid` of `player`: its carried item, or its combat arm
    /// copy when the player has no carried items.
    pub(crate) fn skill_wear(&self, player: UnitId, guid: u32) -> Option<SkillWear> {
        if let Some((_, tables, inventory)) = self.carried_items(player) {
            let item = inventory.items.iter().find(|i| i.guid == guid)?;
            return Some(SkillWear {
                weapon: tables.is_a(item.class_id, item_type::WEAPON),
                stackable: tables.item(item.class_id).is_some_and(|row| row.stackable()),
                quantity: item_stat_total(item, istat::QUANTITY),
                durable: item_has_durability_full(tables, item),
                durability: item_stat_total(item, istat::DURABILITY),
            });
        }
        let arms = self.st.combat.arms.get(&player)?;
        let copy = [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten().find(|w| w.guid == guid)?;
        Some(SkillWear {
            weapon: copy.profile.is_a(ITYPE_WEAPON),
            stackable: copy.profile.stackable,
            quantity: copy.stat(cstat::QUANTITY),
            durable: !copy.broken && copy.stat(cstat::MAXDURABILITY) > 0,
            durability: copy.stat(cstat::DURABILITY),
        })
    }

    /// The weapon wear of a skill hit (Impale): a stackable weapon with a quantity left spends
    /// one ([`Self::remove_quantity_on_use`]) at a roll of the player's seed (`% 100`) below
    /// `chance`; any other weapon with durability loses `loss` at that roll. Durability still
    /// above zero is kept on the item and its arm copies and sent to the owner (0x3E), otherwise
    /// the weapon breaks.
    pub(crate) fn use_quantity_and_durability(&mut self, player: UnitId, guid: u32, chance: i32, loss: i32) {
        let Some(wear) = self.skill_wear(player, guid) else { return };
        if !wear.weapon {
            return;
        }
        if wear.stackable {
            if wear.quantity > 0 && ((self.um(player).seed.draw() % 100) as i32) < chance {
                self.remove_quantity_on_use(player);
            }
            return;
        }
        if !wear.durable || ((self.um(player).seed.draw() % 100) as i32) >= chance {
            return;
        }
        let left = wear.durability.wrapping_sub(loss);
        if left > 0 {
            match carried_client(self.st, player) {
                Some(client) => self.set_worn_stat(player, client, guid, istat::DURABILITY, left),
                None => self.set_arm_stat(player, guid, istat::DURABILITY, left),
            }
            self.send_item_stat(player, guid, istat::DURABILITY, left);
            return;
        }
        self.break_item_guid(player, guid);
    }

    /// Arms the durability replenish timer of carried item `guid` when it replenishes and has none.
    fn refresh_wear_durability(&mut self, client: usize, guid: u32) {
        let frame = self.now();
        if let Some(loot) = self.st.loot.as_mut() {
            loot.refresh_durability_by_guid(client, guid, frame);
        }
    }

    /// `stat` of carried item `guid` and of its arm copy becomes `value`.
    fn set_worn_stat(&mut self, owner: UnitId, client: usize, guid: u32, stat_id: u32, value: i32) {
        if let Some(loot) = self.st.loot.as_mut() {
            loot.set_carried_stat(client, guid, stat_id, value);
        }
        self.set_arm_stat(owner, guid, stat_id, value);
    }

    /// `stat` of the arm copies of item `guid` becomes `value`.
    fn set_arm_stat(&mut self, owner: UnitId, guid: u32, stat_id: u32, value: i32) {
        if let Some(arms) = self.st.combat.arms.get_mut(&owner) {
            let copies = [arms.weapon.as_mut(), arms.other.as_mut(), arms.boots.as_mut()].into_iter().flatten().chain(arms.reserve.iter_mut());
            for copy in copies.filter(|e| e.guid == guid) {
                copy.stats.insert(stat_id, value);
            }
        }
    }

    /// The item stat update (0x3E, equipped) of `guid` to the owner's client.
    fn send_item_stat(&mut self, owner: UnitId, guid: u32, stat_id: u32, value: i32) {
        if let Some(client) = self.u(owner).client {
            self.st.combat.direct.push((client, update_item_stats(guid, true, stat_id, value as u32, 0)));
        }
    }

    /// The break of every equipped weapon of `player` whose durability ran out: a weapon with
    /// durability, at durability 0 or below and not yet broken, breaks; the first break puts
    /// the player into Neutral. The search restarts from the first item after each break.
    pub(crate) fn break_zero_durability_weapons(&mut self, player: UnitId) {
        if self.u(player).kind != UNIT_PLAYER {
            return;
        }
        let mut changed = false;
        loop {
            let Some((_, tables, inventory)) = self.carried_items(player) else { return };
            let found = inventory
                .items
                .iter()
                .filter(|i| i.mode == mode::EQUIPMENT)
                .find(|i| {
                    tables.is_a(i.class_id, item_type::WEAPON)
                        && item_has_durability_full(tables, i)
                        && item_stat_total(i, istat::DURABILITY) <= 0
                        && i.flags & FLAG_BROKEN == 0
                })
                .map(|i| i.guid);
            let Some(guid) = found else { return };
            if !changed {
                self.change_anim_mode_neutral(player);
                changed = true;
            }
            self.break_item_guid(player, guid);
        }
    }

    /// The depleted-arm check followed by the break of worn-out weapons:
    /// the weapon upkeep after an attack, a throw or a skill that wears the weapon.
    pub(crate) fn weapon_upkeep(&mut self, player: UnitId) {
        self.check_weapon_quantity(player);
        self.break_zero_durability_weapons(player);
    }

    /// Whether `player`'s current skill wears its weapon (skills.txt `durability`).
    pub(crate) fn current_skill_wears_weapon(&self, player: UnitId) -> bool {
        let Some(&skill_id) = self.st.combat.current_skill.get(&player) else { return false };
        skill_id >= 0 && self.combat_rules().and_then(|r| r.skills.get(skill_id as usize)).is_some_and(|row| row.durability())
    }
}
