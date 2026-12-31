//! Keep combat arms and carried items in sync.
//!
//! Combat reads copies of the equipped weapons. Inventory owns item stats and packets. Copy
//! quantity, durability and breakage back to inventory, handle depletion and reloading there, then
//! rebuild [`Arms`] after item moves.

use super::*;
use crate::monster::live::{Area, PLAYER_FOOTPRINT};
use crate::item::body::{Depleted, FLAG_BROKEN};
use crate::item::equip::{Wearer, body};
use crate::item::generate::{Item, mode};
use crate::item::pickup::{InteractTarget, Inventory, PAGE_INVENTORY};
use crate::item::tables::ItemTables;

/// The AnimData records [`sync_arms`] rebuilds the class records from.
#[derive(Clone)]
pub(crate) struct PlayerAnim(pub(crate) std::sync::Arc<crate::monster::tables::AnimData>);

impl std::fmt::Debug for PlayerAnim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlayerAnim")
    }
}

/// The client of `player` when the area's loot carries an inventory for it.
pub(super) fn carried_client(st: &State, player: UnitId) -> Option<usize> {
    let client = st.units.get(player as usize)?.client?;
    st.loot.as_ref()?.inventories.iter().any(|i| i.client == client).then_some(client)
}

/// A charged skill belongs to one item even when another item grants the same skill.
pub(crate) struct EquipmentSkills {
    stats: std::collections::BTreeMap<u32, i32>,
    charges: Vec<(i32, u32)>,
}

impl EquipmentSkills {
    pub(crate) fn capture(inventory: &Inventory, tables: &ItemTables) -> Self {
        let affix = &tables.affix;
        let charges = super::item_charges::equipped_charges(&inventory.items, affix.charged_bits, affix.charged_mask)
            .into_iter().map(|c| (c.skill, c.owner)).collect();
        Self { stats: inventory.item_stats.clone(), charges }
    }
}

/// Effective limits before a change to the player's equipment, including dependent gear.
#[derive(PartialEq)]
pub(crate) struct EquipmentMaxima {
    life: i32,
    mana: i32,
    stamina: i32,
}

impl EquipmentMaxima {
    pub(crate) fn capture(player: &Unit) -> Self {
        Self { life: player.stat(stat::MAXHP), mana: player.stat(cstat::MAXMANA), stamina: player.stat(cstat::MAXSTAMINA) }
    }

    /// Preserve the remaining fractions after equipment settles. Publish the new limits
    /// and bonuses together before another command can import the owner's vitals.
    pub(crate) fn rescale(self, player: &mut Unit, game: Option<&mut Game>) {
        if self == Self::capture(player) {
            return;
        }
        player.rescale_resource(stat::HITPOINTS, stat::MAXHP, self.life);
        player.rescale_resource(cstat::MANA, cstat::MAXMANA, self.mana);
        player.rescale_resource(cstat::STAMINA, cstat::MAXSTAMINA, self.stamina);
        if let (Some(game), Some(client)) = (game, player.client)
            && let Some(vitals) = game.clients.get_mut(client).and_then(|c| c.unit.as_mut())
        {
            sync_resource_vitals(player, vitals);
            vitals.hitpoints = player.stat(stat::HITPOINTS);
        }
    }
}

/// Attach the saved equipment and register its events before the first kill.
/// Return whether restored skills required a fresh equipment check.
pub(crate) fn sync_loaded_equipment(st: &mut State, player: UnitId, client: usize) -> bool {
    let rechecked = crate::item::stats::recheck_loaded_equipment(st, player, client);
    if !rechecked {
        crate::item::stats::sync_player(st, player, client);
    }
    super::item_events::sync_player_item_events(st, player);
    rechecked
}

/// Player stats used to check equipment requirements.
pub(crate) fn wearer(st: &State, player: UnitId) -> Wearer {
    let u = &st.units[player as usize];
    let percent = crate::item::stats::levitation_layer(st, player).map_or(0, |key| u.stat(key));
    crate::item::stats::equipment_wearer(u, st.rules.expansion, percent)
}

/// The combat copy of a carried item: its Items.txt profile, the base stats and the
/// modifier stats without a parameter.
pub(super) fn equipped_of(tables: &ItemTables, item: &Item) -> Option<Equipped> {
    let profile = WeaponProfile::from_tables(tables, item.class_id)?;
    let mut stats = item.stats.clone();
    for m in item.mods.iter().chain(item.socketed.iter().flat_map(|f| f.mods.iter())) {
        for &(k, value) in &m.stats {
            if k & 0xFFFF == 0 {
                *stats.entry(k >> 16).or_insert(0) += value;
            }
        }
    }
    Some(Equipped {
        guid: item.guid,
        profile,
        stats,
        quality: item.quality,
        broken: item.flags & FLAG_BROKEN != 0,
        disabled: item.flags & crate::item::generate::flag::DISABLED != 0,
    })
}

/// Kicks read the feet slot even when the item's bonuses are disabled.
fn equipped_boots(tables: &ItemTables, inventory: &Inventory, previous: Option<Equipped>) -> Option<Equipped> {
    let item = &inventory.items[inventory.at_body_loc(body::FEET)?];
    let broken = item.flags & FLAG_BROKEN != 0;
    let disabled = item.flags & crate::item::generate::flag::DISABLED != 0;
    previous
        .filter(|b| b.guid == item.guid && b.profile.class == item.class_id && b.broken == broken && b.disabled == disabled)
        .or_else(|| equipped_of(tables, item))
}

/// Ground pickups and vendor transactions can change the feet slot outside a normal
/// equipment move. Keep the current throw and weapon animations intact in those paths.
pub(crate) fn sync_boots(st: &mut State, player: UnitId) {
    let Some(arms) = st.combat.arms.get_mut(&player) else { return };
    let Some(client) = st.units[player as usize].client else { return };
    let Some(loot) = st.loot.as_ref() else { return };
    let Some(inventory) = loot.inventories.iter().find(|i| i.client == client) else { return };
    arms.boots = equipped_boots(&loot.data.tables, inventory, arms.boots.take());
}

/// Rebuild the hands and boots from their body slots and the reload reserve in inventory
/// order. Keep the combat stats of an ongoing throw. When AnimData is installed, the
/// animation records follow the new weapon class.
pub(crate) fn sync_arms(st: &mut State, player: UnitId) {
    let Some(client) = carried_client(st, player) else { return };
    let Some(old) = st.combat.arms.get(&player).cloned() else { return };
    let Some(loot) = st.loot.as_ref() else { return };
    let tables = &loot.data.tables;
    let Some(inventory) = loot.inventories.iter().find(|i| i.client == client) else { return };
    let known = |item: &Item| -> Option<Equipped> {
        // Socket insertion keeps the weapon GUID but changes its combat copy.
        if item.flags & crate::item::generate::flag::RELOAD != 0 && !item.socketed.is_empty() {
            return None;
        }
        let mut copy = old.weapon.iter().chain(&old.other).chain(&old.reserve).find(|e| e.guid == item.guid)?.clone();
        // A merge keeps the destination GUID and can transfer wear as well as quantity.
        // The next shot must spend the carried stack, including a reloaded spare.
        if copy.profile.stackable {
            for id in [cstat::QUANTITY, cstat::DURABILITY] {
                copy.stats.insert(id, crate::item::stack::current(item, id));
            }
        }
        Some(copy)
    };
    let arm = |loc: u8| {
        let Some(index) = inventory.at_body_loc(loc) else { return (None, false) };
        let item = &inventory.items[index];
        let broken = item.flags & FLAG_BROKEN != 0;
        let disabled = item.flags & crate::item::generate::flag::DISABLED != 0;
        let copy = known(item)
            .filter(|e| e.broken == broken && e.disabled == disabled)
            .or_else(|| equipped_of(tables, item));
        (copy, !disabled)
    };
    let (weapon, right_enabled) = arm(body::RIGHT_ARM);
    let (other, left_enabled) = arm(body::LEFT_ARM);
    let class = st.units[player as usize].class_id;
    let wclass = tables::equipped_class(class, weapon.as_ref(), other.as_ref(), [right_enabled, left_enabled], inventory.primary_weapon);
    let reserve: Vec<Equipped> = inventory
        .items
        .iter()
        .filter(|i| i.mode == mode::CONTAINER && i.page == PAGE_INVENTORY && i.flags & FLAG_BROKEN == 0)
        .filter_map(|i| known(i).or_else(|| equipped_of(tables, i)))
        .collect();
    let mut arms = match st.combat.player_anim.as_ref() {
        Some(anim) => tables::arms_with_class(&anim.0, class, weapon, other, &wclass),
        None => Arms {
            weapon,
            other,
            weapon_anim_class: WEAPON_CLASSES.iter().position(|c| *c == wclass).unwrap_or(0) as u32,
            ..old.clone()
        },
    };
    arms.boots = equipped_boots(tables, inventory, old.boots);
    arms.reserve = reserve;
    st.combat.arms.insert(player, arms);
}

impl Ctx<'_> {
    /// Mirror a combat stat change to the carried item with the same GUID.
    pub(super) fn mirror_item_stat(&mut self, player: UnitId, guid: u32, stat_id: u32, value: i32) {
        let Some(client) = carried_client(self.st, player) else { return };
        let frame = self.now();
        if let Some(loot) = self.st.loot.as_mut() {
            loot.set_carried_stat(client, guid, stat_id, value);
            if stat_id == crate::item::generate::stat::DURABILITY {
                loot.refresh_durability_by_guid(client, guid, frame);
            }
        }
    }

    /// Break the carried item and recalculate equipment stats and skills. Send selection resets to
    /// the owner and mirror them into combat. Return false without carried items.
    pub(super) fn break_carried_item(&mut self, player: UnitId, guid: u32) -> bool {
        let Some(client) = carried_client(self.st, player) else { return false };
        self.change_carried_equipment(player, client, Some(guid), |loot| loot.break_carried_item(client, guid))
    }

    /// Recheck equipment in place. This can restore a set bonus detached by a break.
    /// Leave the inventory refresh for the ordinary player update.
    pub(crate) fn refresh_carried_equipment(&mut self, player: UnitId) {
        if let Some(client) = carried_client(self.st, player) {
            self.change_carried_equipment(player, client, None, |_| true);
        }
    }

    /// Keep charges, passive skills and item events in step with each equipment change.
    /// Taking and equipping validate weapon skills separately. A break leaves the item in place.
    fn change_carried_equipment(
        &mut self,
        player: UnitId,
        client: usize,
        broken: Option<u32>,
        change: impl FnOnce(&mut crate::item::ground::Loot) -> bool,
    ) -> bool {
        let before_charges: Vec<(i32, u32)> =
            super::item_charges::charged_skills(self.st, player).into_iter().map(|c| (c.skill, c.owner)).collect();
        let old_max = broken.map(|_| EquipmentMaxima::capture(&self.st.units[player as usize]));
        let Some(loot) = self.st.loot.as_mut() else { return false };
        let before = loot.inventory(client).item_stats.clone();
        if !change(loot) {
            return false;
        }
        let mut packets = Vec::new();
        if broken.is_none() && std::mem::take(&mut loot.inventory(client).validate_skills) {
            crate::item::stats::sync_player(self.st, player, client);
            crate::item::skill_use::validate_weapon_skills(self.st, player, &mut packets);
        }
        crate::item::stats::recalc_equipment(self.st, player, client, broken);
        if let Some(old_max) = old_max {
            old_max.rescale(&mut self.st.units[player as usize], self.game.as_deref_mut());
        }
        let frame = self.now();
        let effects = crate::item::skill_use::item_stat_callback(self, player, &before, &mut packets);
        for what in effects.unported {
            self.st.events.push(Event::Unported { frame, unit: player, what });
        }
        let after_charges: Vec<(i32, u32)> =
            super::item_charges::charged_skills(self.st, player).into_iter().map(|c| (c.skill, c.owner)).collect();
        for (skill_id, owner) in before_charges.into_iter().filter(|pair| !after_charges.contains(pair)) {
            self.remove_item_skill(player, skill_id, owner);
        }
        for skill_id in effects.pet_max {
            self.update_pet_max(player, skill_id);
        }
        if !packets.is_empty() {
            crate::item::skill_select::apply_selection(self.st, client);
        }
        for packet in packets {
            self.st.combat.direct.push((client, packet));
        }
        sync_arms(self.st, player);
        super::item_events::sync_player_item_events(self.st, player);
        true
    }

    /// Always queue a unit update on depletion. Entering Neutral resets the action frame and
    /// sequence and recalculates animation speed and length. Use the default record at rate 100
    /// because the area has no Neutral record. Only the two attack modes get a frame bonus.
    pub(super) fn change_anim_mode_neutral(&mut self, player: UnitId) {
        let frame = self.now();
        let u = self.um(player);
        u.do_update = true;
        if u.mode != pmode::NEUTRAL {
            u.mode = pmode::NEUTRAL;
            let record = AnimRecord::default_record();
            let speed = record.speed;
            u.anim = AnimState::init(record, speed);
            self.log(Event::Mode { frame, unit: player, mode: pmode::NEUTRAL });
        }
    }

    /// Return to Neutral and remove the empty stack (0x9D action 8). Equip a spare stack if
    /// available (action 0x14), otherwise re-equip the remembered weapon. Return `None` without
    /// carried items.
    pub(super) fn depleted_carried_item(&mut self, player: UnitId, other: bool, reload: bool, reequip: bool) -> Option<Depleted> {
        let client = carried_client(self.st, player)?;
        let loc = if other { body::LEFT_ARM } else { body::RIGHT_ARM };
        self.change_anim_mode_neutral(player);
        let inv = self.st.loot.as_mut()?.inventory(client);
        let mut out = Depleted::default();
        let Some(index) = inv.at_body_loc(loc) else { return Some(out) };
        let (class_id, item_type) = (inv.items[index].class_id, inv.items[index].item_type);
        let taken = self.change_carried_equipment(player, client, None, |loot| loot.take_item_from_body_loc(client, loc, true).0);
        if taken && (reload || reequip) {
            // The removed stack's bonuses cannot qualify the replacement.
            let wearer = wearer(self.st, player);
            self.change_carried_equipment(player, client, None, |loot| {
                if reload {
                    out.reloaded = loot.reload_stack(client, loc, class_id, item_type, &wearer);
                }
                if reequip && out.reloaded.is_none() {
                    out.reequipped = loot.reequip_weapon_after_throw(client, &wearer);
                }
                out.reloaded.is_some() || out.reequipped.is_some()
            });
        }
        let frame = self.now();
        for (_, what) in self.st.loot.as_mut()?.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit: player, what });
        }
        Some(out)
    }
}

/// Bit 0 marks a player whose inventory updates need sending this frame.
pub(crate) fn items_refresh(st: &State, unit: &Unit) -> bool {
    let (Some(loot), Some(client)) = (st.loot.as_ref(), unit.client) else { return false };
    loot.inventories.iter().any(|i| i.client == client && i.refresh)
}

/// Send observers the player's body-slot changes, followed by 0x47 and 0x48 on refresh unless combat
/// already sends them.
pub(crate) fn observer_item_packets(st: &State, unit: &Unit, visit_refresh: bool) -> Vec<Vec<u8>> {
    let (Some(loot), Some(owner)) = (st.loot.as_ref(), unit.client) else { return Vec::new() };
    loot.observer_packets(owner, unit.guid, visit_refresh)
}

/// Resolve the current interaction for item movement. Missing players and monsters count as
/// `Missing`, while items, objects and missiles count as `Other`. For monsters, check the player's
/// NPC interaction state.
fn interact_target(st: &State, client: usize) -> InteractTarget {
    let Some(loot) = st.loot.as_ref() else { return InteractTarget::None };
    let Some(inventory) = loot.inventories.iter().find(|i| i.client == client) else { return InteractTarget::None };
    let Some((kind, guid)) = inventory.interact else { return InteractTarget::None };
    let kind = u32::from(kind);
    match st.units.iter().find(|u| u.kind == kind && u.guid == guid) {
        Some(_) if kind == UNIT_PLAYER => InteractTarget::Player,
        Some(npc) if kind == UNIT_MONSTER => InteractTarget::Monster { npc_state: crate::monster::live::quest_hooks::npc_state_isnt_zero(st, Some(npc.id), client) },
        Some(_) => InteractTarget::Other,
        None if kind == UNIT_PLAYER || kind == UNIT_MONSTER => InteractTarget::Missing,
        None => InteractTarget::Other,
    }
}

/// Player width used for corpse interaction distance.
const PLAYER_SIZE: i32 = 2;
/// Maximum player targeting distance and immediate interaction range, in subtiles.
const PLAYER_RANGE: i32 = 0x32;
const INTERACT_RANGE: i32 = 8;
/// Corpse pickup sounds for an empty body and a body with items left.
const SOUND_CORPSE_TAKEN: u16 = 0x5D;
const SOUND_CORPSE_REFUSED: u16 = 0x17;
/// State marking a player corpse.
const STATE_PLAYERBODY: u32 = 7;

impl Area {
    /// Sync player and inventory inputs, resolve the interaction and snapshot item stats for change
    /// callbacks. Return `None` without loot, inventory or a player.
    pub(super) fn begin_item_op(
        &mut self,
        game: &Game,
        client: usize,
    ) -> Option<(UnitId, std::collections::BTreeMap<u32, i32>, Vec<(i32, u32)>)> {
        self.sync_players_in(game);
        let unit = self.st.units.iter().find(|u| u.client == Some(client))?.id;
        carried_client(&self.st, unit)?;
        let (guid, class_id) = (self.st.units[unit as usize].guid, self.st.units[unit as usize].class_id);
        let expansion = self.st.rules.expansion;
        let target = interact_target(&self.st, client);
        let before_charges: Vec<(i32, u32)> =
            super::item_charges::charged_skills(&self.st, unit).into_iter().map(|c| (c.skill, c.owner)).collect();
        let loot = self.st.loot.as_mut()?;
        loot.current_frame = game.frame;
        let inventory = loot.inventory(client);
        inventory.player_guid = guid;
        inventory.class_id = Some(class_id);
        inventory.expansion = expansion;
        inventory.interact_target = target;
        Some((unit, inventory.item_stats.clone(), before_charges))
    }

    /// Process due replenishment timers, mirror durability and quantity into combat, queue owner
    /// updates (0x3E) and restore the stats of repaired items.
    pub(crate) fn tick_loot_replenish(&mut self, game: &mut Game) {
        let frame = game.frame;
        let ticks = {
            let Some(loot) = self.st.loot.as_mut() else { return };
            loot.tick_replenish_with_summons(frame, &mut self.st.combat.summon.equipment)
        };
        if ticks.is_empty() {
            return;
        }
        let mut restored_clients = Vec::new();
        for tick in &ticks {
            if let Some(unit) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(tick.client)).map(|u| u.id) {
                if let Some(arms) = self.st.combat.arms.get_mut(&unit) {
                    for eq in [arms.weapon.as_mut(), arms.other.as_mut()].into_iter().flatten().chain(arms.reserve.iter_mut()) {
                        if eq.guid == tick.guid {
                            eq.stats.insert(tick.stat_id, tick.value);
                            if let Some(max_dur) = tick.max_durability {
                                eq.stats.insert(crate::item::generate::stat::DURABILITY, max_dur);
                            }
                            if tick.restored {
                                eq.broken = false;
                            }
                        }
                    }
                }
            }
            if tick.restored && !restored_clients.contains(&tick.client) {
                restored_clients.push(tick.client);
            }
        }
        // A throw can spend quantity and restore durability on the very frame the
        // stack refills. Send pending combat updates before the inventory's 0x3E.
        super::flush_direct(&mut self.st, game);
        let mut touched_clients: Vec<usize> = ticks.iter().map(|t| t.client).collect();
        touched_clients.sort_unstable();
        touched_clients.dedup();
        if let Some(loot) = self.st.loot.as_mut() {
            for &client in &touched_clients {
                let direct = std::mem::take(&mut loot.inventory(client).direct);
                if let Some(c) = game.clients.get_mut(client) {
                    for packet in direct {
                        c.queue_packet(&packet);
                    }
                }
            }
        }
        // Reapply equipment stats when a broken item recovers.
        for client in restored_clients {
            let Some(unit) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
                continue;
            };
            let before = self.st.loot.as_ref().and_then(|l| l.inventories.iter().find(|i| i.client == client)).map(|i| i.item_stats.clone()).unwrap_or_default();
            let old_max = EquipmentMaxima::capture(&self.st.units[unit as usize]);
            crate::item::stats::recalc_equipment(&mut self.st, unit, client, None);
            old_max.rescale(&mut self.st.units[unit as usize], Some(game));
            super::item_events::sync_player_item_events(&mut self.st, unit);
            let mut packets = Vec::new();
            let validate = self.st.loot.as_mut().is_some_and(|l| std::mem::take(&mut l.inventory(client).validate_skills));
            if validate {
                crate::item::skill_use::validate_weapon_skills(&mut self.st, unit, &mut packets);
            }
            let effects = self.with_game_ctx(Some(game), |ctx| crate::item::skill_use::item_stat_callback(ctx, unit, &before, &mut packets));
            for what in effects.unported {
                self.st.events.push(Event::Unported { frame, unit, what });
            }
            if !effects.pet_max.is_empty() {
                self.with_ctx(|ctx| {
                    for skill_id in effects.pet_max {
                        ctx.update_pet_max(unit, skill_id);
                    }
                });
            }
            if let Some(c) = game.clients.get_mut(client) {
                for p in &packets {
                    c.queue_packet(p);
                }
            }
            if packets.iter().any(|p| p.first() == Some(&0x23)) {
                crate::item::skill_select::apply_selection(&mut self.st, client);
            }
            sync_arms(&mut self.st, unit);
        }
    }

    /// Remove the first matching quest item. Stored items send owner-only 0x9D action 5, equipped
    /// items leave their slot and cursor items send 0x42. Leave items in other locations alone.
    pub(crate) fn remove_quest_item(&mut self, game: &mut Game, client: usize, code: u32) {
        self.remove_quest_item_with(game, client, code, |_| {});
    }

    /// Let the caller publish earlier room updates before a successful unequip links the player.
    pub(crate) fn remove_quest_item_with(
        &mut self,
        game: &mut Game,
        client: usize,
        code: u32,
        before_link: impl FnOnce(&mut Game),
    ) {
        let Some(player_guid) = game.clients.get(client).map(|c| c.guid) else { return };
        let Some(loot) = self.st.loot.as_mut() else { return };
        let data = std::sync::Arc::clone(&loot.data);
        let inventory = loot.inventory(client);
        let Some(index) = crate::item::trade::quest_item_index(&data.tables, inventory, code, self.st.rules.difficulty) else { return };
        let packet = match inventory.items[index].mode {
            mode::EQUIPMENT => {
                let loc = inventory.items[index].body_loc;
                let Some((unit, before, before_charges)) = self.begin_item_op(game, client) else { return };
                if self.st.loot.as_mut().is_some_and(|loot| loot.take_item_from_body_loc(client, loc, true).0) {
                    before_link(game);
                    crate::egress::frame::link_unit(game, client);
                }
                self.end_item_op(game, client, unit, &before, &before_charges);
                return;
            }
            mode::CURSOR => {
                let item = inventory.items.remove(index);
                inventory.updates.retain(|&(guid, _)| guid != item.guid);
                loot.cancel_item_replenish(&item);
                let mut clear = vec![0x42, crate::item::pickup::UNIT_PLAYER];
                clear.extend_from_slice(&player_guid.to_le_bytes());
                Some(clear)
            }
            mode::CONTAINER => {
                let item = inventory.items.remove(index);
                inventory.updates.retain(|&(guid, _)| guid != item.guid);
                loot.cancel_item_replenish(&item);
                crate::item::serialize::item_unit_packet(
                    &data.tables,
                    &item,
                    5,
                    crate::item::generate::flag::REMOVED,
                    (crate::item::pickup::UNIT_PLAYER, player_guid),
                )
            }
            _ => None,
        };
        if let Some(packet) = packet {
            game.clients[client].queue_packet(&packet);
        }
    }

    /// Send owner packets and apply item stat changes before updating skills, pets and auras. Mirror
    /// selections into combat, drop belt overflow at the player and rebuild the combat arms.
    pub(super) fn end_item_op(
        &mut self,
        game: &mut Game,
        client: usize,
        unit: UnitId,
        before: &std::collections::BTreeMap<u32, i32>,
        before_charges: &[(i32, u32)],
    ) {
        let old_max = EquipmentMaxima::capture(&self.st.units[unit as usize]);
        self.end_item_op_with_maxima(game, client, unit, before, before_charges, old_max);
    }

    fn end_item_op_with_maxima(
        &mut self,
        game: &mut Game,
        client: usize,
        unit: UnitId,
        before: &std::collections::BTreeMap<u32, i32>,
        before_charges: &[(i32, u32)],
        old_max: EquipmentMaxima,
    ) {
        crate::item::stats::sync_players(&mut self.st, game);
        // Losing a skill or attribute bonus can disqualify an enabled weapon too.
        let mastery_changed = crate::item::stats::refresh_levitation(&mut self.st, unit);
        if mastery_changed || self.st.loot.as_ref().is_some_and(|loot| {
            let Some(inv) = loot.inventories.iter().find(|i| i.client == client) else { return false };
            let claws = crate::item::stats::native_assassin_claws(&self.st, unit);
            let off = |i: &crate::item::generate::Item| i.mode == mode::EQUIPMENT && i.flags & crate::item::generate::flag::DISABLED != 0;
            let attributes_changed = [STAT_KEY_STRENGTH, STAT_KEY_DEXTERITY].iter().any(|key| before.get(key) != inv.item_stats.get(key))
                && (claws || crate::item::stats::warlock_equipment(&self.st, unit)
                    || inv.items.iter().any(off) || crate::item::stats::unmet_equipment(&self.st, unit, client));
            // A socketed filler can change requirements or attributes on already worn equipment.
            let recheck_disabled = inv.validate_skills
                && (inv.removed_set_bonus.is_some() || inv.items.iter().any(|i| {
                    i.flags & crate::item::generate::flag::DISABLED != 0
                        || (i.mode == mode::EQUIPMENT && i.flags & crate::item::generate::flag::RELOAD != 0
                            && !i.socketed.is_empty())
                }));
            // Switching arms can disqualify currently active gear before the saved hands are restored.
            inv.hands.pending_switch.is_some() || attributes_changed || recheck_disabled || (claws && inv.validate_skills)
        }) {
            crate::item::stats::recalc_equipment(&mut self.st, unit, client, None);
        }
        old_max.rescale(&mut self.st.units[unit as usize], Some(game));
        self.apply_item_changes(game, client, unit, before, before_charges);
    }

    /// Run callbacks and rebuild combat arms once the final equipment bonuses are known.
    fn apply_item_changes(
        &mut self,
        game: &mut Game,
        client: usize,
        unit: UnitId,
        before: &std::collections::BTreeMap<u32, i32>,
        before_charges: &[(i32, u32)],
    ) {
        let frame = game.frame;
        super::item_events::sync_player_item_events(&mut self.st, unit);
        let mut packets = Vec::new();
        let (validate, switching) = self.st.loot.as_mut().map_or((false, false), |loot| {
            let inventory = loot.inventory(client);
            (std::mem::take(&mut inventory.validate_skills), inventory.hands.pending_switch.is_some())
        });
        let validate_first = validate && self.st.rules.native_d2r;
        if validate_first {
            crate::item::skill_use::validate_weapon_skills(&mut self.st, unit, &mut packets);
        }
        let previous_right = self.st.combat.right_skill.get(&unit).copied();
        let before_callbacks = self.st.combat.direct.len();
        self.item_skill_callbacks(Some(game), frame, unit, before, before_charges, &mut packets);
        // Classic removes a lost grant before a throwing potion remembers
        // the current left hand. The remembered fallback must still exist.
        if validate && !validate_first {
            crate::item::skill_use::validate_weapon_skills(&mut self.st, unit, &mut packets);
        }
        // Removing the outgoing weapon can dismiss pets before the owner sees
        // the switch confirmation and the restored hand selections.
        if switching && self.st.combat.direct.len() > before_callbacks {
            super::flush_direct(&mut self.st, game);
        }
        let queued = crate::item::swap::weapon_swap_skills(&mut self.st, unit);
        self.st.units[unit as usize].queue.extend(queued);
        let Some(loot) = self.st.loot.as_mut() else { return };
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        let direct = std::mem::take(&mut loot.inventory(client).direct);
        // The switch confirmation and saved hands follow the grants and
        // deselections caused by removing and attaching the two sets.
        let (first, second) = if switching && !self.st.rules.native_d2r {
            (&packets, &direct)
        } else {
            (&direct, &packets)
        };
        self.send_item_skill_packets(game, client, unit, previous_right, first.iter().chain(second));
        let (pos, room) = (self.st.units[unit as usize].pos, self.st.units[unit as usize].room);
        if let Some(loot) = self.st.loot.as_mut() {
            loot.drop_ground_drops(&mut self.st.map, client, pos, room, frame);
        }
        crate::monster::live::quest_hooks::flush_quest_item_events(&mut self.st, game);
        crate::monster::live::combat::flush_direct(&mut self.st, game);
        sync_arms(&mut self.st, unit);
    }

    /// Automatic equip and vendor changes run stat callbacks before weapon validation.
    /// A repair reports restored durability between the two, after any recharge updates.
    pub(crate) fn apply_equipment_skills(
        &mut self,
        game: &mut Game,
        client: usize,
        unit: UnitId,
        before: EquipmentSkills,
        durability: Option<Vec<u8>>,
    ) {
        let previous_right = self.st.combat.right_skill.get(&unit).copied();
        let mut packets = Vec::new();
        let frame = game.frame;
        self.item_skill_callbacks(Some(game), frame, unit, &before.stats, &before.charges, &mut packets);
        packets.extend(durability);
        crate::item::skill_use::validate_weapon_skills(&mut self.st, unit, &mut packets);
        self.send_item_skill_packets(game, client, unit, previous_right, &packets);
    }

    /// A replacement can withdraw the last copy of an item skill, even if the new
    /// item grants that same skill. Apply the loss before validating or attaching it.
    fn withdraw_equipment_skills(&mut self, game: &mut Game, client: usize, unit: UnitId, before: &mut std::collections::BTreeMap<u32, i32>) {
        crate::item::stats::sync_player(&mut self.st, unit, client);
        let previous_right = self.st.combat.right_skill.get(&unit).copied();
        let mut packets = Vec::new();
        // Charged skill owners are compared only once, after the exchange has settled.
        let before_callbacks = self.st.combat.direct.len();
        let frame = game.frame;
        self.item_skill_callbacks(Some(game), frame, unit, before, &[], &mut packets);
        self.send_item_skill_packets(game, client, unit, previous_right, &packets);
        // A reduced pet limit dismisses excess summons before the next item attaches.
        if self.st.combat.direct.len() > before_callbacks {
            super::flush_direct(&mut self.st, game);
        }
        before.clone_from(&self.st.loot.as_mut().expect("item operation").inventory(client).item_stats);
    }

    fn item_skill_callbacks(
        &mut self,
        game: Option<&mut Game>,
        frame: u32,
        unit: UnitId,
        before: &std::collections::BTreeMap<u32, i32>,
        before_charges: &[(i32, u32)],
        packets: &mut Vec<Vec<u8>>,
    ) {
        let effects = self.with_game_ctx(game, |ctx| crate::item::skill_use::item_stat_callback(ctx, unit, before, packets));
        for what in effects.unported {
            self.st.events.push(Event::Unported { frame, unit, what });
        }
        // Removing charged equipment on unequip or swap also removes its skill and updates the pet
        // cap.
        let after_charges: Vec<(i32, u32)> =
            super::item_charges::charged_skills(&self.st, unit).into_iter().map(|c| (c.skill, c.owner)).collect();
        let removed_charges: Vec<(i32, u32)> =
            before_charges.iter().copied().filter(|pair| !after_charges.contains(pair)).collect();
        if !removed_charges.is_empty() || !effects.pet_max.is_empty() {
            self.with_ctx(|ctx| {
                for (skill_id, owner) in removed_charges {
                    ctx.remove_item_skill(unit, skill_id, owner);
                }
                for skill_id in effects.pet_max {
                    ctx.update_pet_max(unit, skill_id);
                }
            });
        }
    }

    fn send_item_skill_packets<'a>(
        &mut self,
        game: &mut Game,
        client: usize,
        unit: UnitId,
        previous_right: Option<i32>,
        packets: impl IntoIterator<Item = &'a Vec<u8>>,
    ) {
        let mut selected = false;
        let mut right_selected = false;
        for p in packets {
            game.clients[client].queue_packet(p);
            if p.first() == Some(&0x23) {
                selected = true;
                right_selected |= p.get(6) == Some(&0);
            }
        }
        if selected && crate::item::skill_select::apply_selection(&mut self.st, client) {
            if let Some(vitals) = game.clients[client].unit.as_mut() {
                vitals.no_mana_regen = false;
            }
        }
        if right_selected || (selected && self.st.combat.right_skill.get(&unit).copied() != previous_right) {
            self.init_right_aura(Some(game), unit, previous_right);
        }
    }

    /// Remove a stack item (0x22). Return `None` without loot.
    pub(crate) fn remove_stack_item(&self, client: usize, packet: &[u8]) -> Option<crate::item::pickup::Status> {
        Some(self.st.loot.as_ref()?.remove_stack_item(client, packet))
    }

    /// Handle cursor, equipment, item use and weapon swap messages. Send direct owner packets
    /// immediately and batch item changes with frame updates. Return `None` without loot or a
    /// player.
    pub(crate) fn move_item(&mut self, game: &mut Game, client: usize, packet: &[u8]) -> Option<crate::item::pickup::Status> {
        self.move_item_with_object(game, client, packet, false)
    }

    /// A live object takes precedence over the inventory's item, NPC or trade partner
    /// for the duration of this operation. The next operation resolves its own target.
    pub(crate) fn move_item_with_object(
        &mut self,
        game: &mut Game,
        client: usize,
        packet: &[u8],
        interacting_with_object: bool,
    ) -> Option<crate::item::pickup::Status> {
        use crate::item::pickup::Status;
        if packet.first() == Some(&0x27) {
            return self.use_item_on_item_at(game, client, packet, None, None);
        }
        let (unit, mut before, before_charges) = self.begin_item_op(game, client)?;
        let old_max = EquipmentMaxima::capture(&self.st.units[unit as usize]);
        let native = self.st.rules.native_d2r;
        let current = wearer(&self.st, unit);
        let guid = self.st.units[unit as usize].guid;
        let pos = self.st.units[unit as usize].pos;
        let room = self.st.units[unit as usize].room;
        let in_town = self.st.map.room_in_town(self.st.map.room_at(pos.0, pos.1));
        let busy = self.st.combat.current_skill.contains_key(&unit);
        let dead = matches!(self.st.units[unit as usize].mode, pmode::DEATH | pmode::DEAD);
        let expansion = self.st.rules.expansion;
        let open_host = self.st.quests.as_ref().is_some_and(|quests| quests.open_host);
        let loot = self.st.loot.as_mut()?;
        if interacting_with_object {
            loot.inventory(client).interact_target = InteractTarget::Other;
        }
        let status = match packet.first()? {
            0x17 => loot.drop_cursor_item(&mut self.st.map, client, guid, pos, room, game, packet),
            0x18 => loot.item_to_inventory(client, guid, current.class_id, packet, in_town),
            // Check movement permission before picking an item up to the cursor (0x19).
            0x19 => loot.pick_up_to_cursor(client, packet, |loot, item| loot.move_permission(client, item)),
            0x1A => loot.equip_item(client, &current, packet),
            0x1C => loot.unequip_to_cursor(client, packet),
            opcode @ (0x1B | 0x1D | 0x1E) => {
                let mut remaining = current;
                let pending = match *opcode {
                    0x1B => loot.begin_opposite_exchange(client, &current, packet),
                    0x1D => loot.begin_body_exchange(client, &current, packet),
                    _ => loot.begin_two_hand_exchange(client, &mut remaining, packet, native),
                };
                match pending {
                    Err(status) => status,
                    Ok(exchange) => {
                        if !native {
                            let inventory = loot.inventory(client);
                            for packet in inventory.direct.drain(..) {
                                game.clients[client].queue_packet(&packet);
                            }
                            exchange.detach(inventory);
                            self.withdraw_equipment_skills(game, client, unit, &mut before);
                            remaining = wearer(&self.st, unit);
                        }
                        let loot = self.st.loot.as_mut()?;
                        match *opcode {
                            0x1B => loot.equip_to_swap_slot(client, &remaining, exchange),
                            0x1D => loot.swap_body_item(client, &remaining, exchange),
                            _ => loot.equip_to_weapon_swap(client, &remaining, exchange, native),
                        }
                    }
                }
            }
            0x1F => loot.swap_cursor_and_grid_item(client, guid, current.class_id, packet),
            0x21 => loot.merge_stackables(client, guid, packet),
            0x23 => loot.item_to_belt(client, guid, packet),
            0x24 => loot.item_from_belt(client, guid, packet),
            0x25 => loot.swap_belt_item(client, guid, packet),
            0x28 => loot.socket_item_in_game(client, packet, self.st.ladder, open_host),
            0x29 => loot.scroll_into_book(&mut self.st.map, client, guid, pos, packet),
            0x2A => loot.item_to_cube(client, guid, current.class_id, pos, packet),
            // A failed swap that reports completion counts as invalid parameters.
            0x60 => match crate::item::swap::weapon_swap_status(packet, expansion, busy, dead) {
                Some(status) => status,
                None => {
                    // Clear pending spell icons before either weapon loses its stats.
                    let inventory = loot.inventory(client);
                    inventory.send_stackable_usage_packets();
                    for packet in inventory.direct.drain(..) {
                        game.clients[client].queue_packet(&packet);
                    }
                    let result = if native {
                        loot.weapon_swap_items(client)
                    } else if let Ok(found) = loot.take_weapon_set(client) {
                        // Save the old hands before withdrawing their grants. The incoming
                        // set can grant the same skill again before confirming the switch.
                        self.withdraw_equipment_skills(game, client, unit, &mut before);
                        self.st.loot.as_mut()?.put_weapon_set(client, found)
                    } else {
                        Err(())
                    };
                    if result.is_ok() { Status::Ok } else { Status::BadParams }
                }
            },
            0x63 => loot.item_to_belt_auto(client, guid, packet),
            _ => Status::BadData,
        };
        // The inventory refresh links the player during the command. Later monster
        // updates in the same room prepend ahead of the player's item packets.
        let inventory = self.st.loot.as_mut()?.inventory(client);
        if inventory.refresh || inventory.observer_sound().is_some() {
            crate::egress::frame::link_unit(game, client);
        }
        self.end_item_op_with_maxima(game, client, unit, &before, &before_charges, old_max);
        Some(status)
    }

    /// Handle item use on another item (0x27). Infer town status from the area when unspecified and
    /// use the world's portal cast for scrolls. Other non-identify effects apply to the player.
    /// Schedule state expiry for drinks.
    pub(crate) fn use_item_on_item_at(
        &mut self,
        game: &mut Game,
        client: usize,
        packet: &[u8],
        in_town: Option<bool>,
        town_portal: Option<&mut dyn FnMut(&mut crate::path::CollisionMap) -> bool>,
    ) -> Option<crate::item::pickup::Status> {
        let (unit, before, before_charges) = self.begin_item_op(game, client)?;
        let pos = self.st.units[unit as usize].pos;
        let in_town = in_town.unwrap_or_else(|| self.st.map.room_in_town(self.st.map.room_at(pos.0, pos.1)));
        let used = crate::item::belt_use::use_on_item_in_area(&mut self.st, game, client, packet, in_town, town_portal);
        self.end_item_op(game, client, unit, &before, &before_charges);
        let used = used?;
        self.with_ctx(|ctx| {
            if let Some(at) = used.state_event {
                ctx.set_event_kind(used.player, crate::monster::live::EVENT_REMOVE_STATE, at, 0, 0);
            }
        });
        self.award_item_experience(game, &used);
        self.sync_players_in(game);
        used.status
    }

    /// Reject player targets beyond 0x32 subtiles. Beyond 8, walk to the target and retry on
    /// arrival. Pick up a dead body if neither side is interacting with a player. Otherwise queue a
    /// trade check in [`Area::trade_starts`].
    pub(crate) fn interact_player(
        &mut self,
        game: &mut Game,
        client: usize,
        player: UnitId,
        picker: &crate::item::pickup::Picker,
        guid: u32,
        to_cursor: bool,
    ) -> crate::item::pickup::Status {
        use crate::item::pickup::Status;
        let corpse = self.st.combat.corpses.iter().position(|c| c.guid == guid);
        let (pos, dead) = match corpse {
            Some(at) => (self.st.combat.corpses[at].pos, true),
            None => match self.st.actor_by_guid(UNIT_PLAYER, guid) {
                Some(u) => (u.pos, u.mode == pmode::DEAD),
                None => return Status::BadTarget,
            },
        };
        let dist = crate::monster::live::distance_between((picker.pos, PLAYER_SIZE), (pos, PLAYER_SIZE));
        if dist > PLAYER_RANGE {
            return Status::BadTarget;
        }
        if dist > INTERACT_RANGE {
            // Walk to the player and retry the interaction on arrival.
            if let Some(loot) = self.st.loot.as_mut() {
                let unit_type = crate::item::pickup::UNIT_PLAYER;
                loot.walk_requests.push(crate::item::walk::WalkRequest::interact(client, unit_type, guid, to_cursor));
            }
            return Status::Ok;
        }
        // The player and the body both enter Dead. A click on the original
        // player ends at the body check, without falling through to trade.
        if dead {
            let player_client = |id| {
                self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER && u.guid == id).find_map(|u| u.client)
            };
            let interacting = |seat| {
                self.st.loot.as_ref()
                    .and_then(|loot| loot.inventories.iter().find(|i| i.client == seat))
                    .and_then(|i| i.interact)
                    .is_some_and(|(kind, other)| u32::from(kind) == UNIT_PLAYER && player_client(other).is_some())
            };
            if !interacting(client) && !player_client(guid).is_some_and(interacting) {
                if let Some(at) = corpse {
                    self.pickup_corpse(game, client, player, picker, at);
                }
                return Status::Ok;
            }
        }
        self.trade_starts.push((client, guid));
        Status::Ok
    }

    /// Check the corpse state and the owner's loot permission before awarding stored experience and
    /// recovering equipment. Unassign an empty body immediately for everyone. The next client
    /// pass sends its removal to players holding the body's room. Play 0x17 if items remain.
    fn pickup_corpse(&mut self, game: &mut Game, client: usize, player: UnitId, picker: &crate::item::pickup::Picker, at: usize) {
        let corpse = &self.st.combat.corpses[at];
        if !corpse.states.get(STATE_PLAYERBODY) {
            return;
        }
        let corpse_guid = corpse.guid;
        let owner_guid = self.st.units.get(corpse.owner as usize).map_or(u32::MAX, |u| u.guid);
        let owned = owner_guid == picker.guid
            || game
                .clients
                .iter()
                .find(|c| c.guid == owner_guid)
                .and_then(|c| c.list_entry(picker.guid))
                .is_some_and(|entry| entry.relationship_flags & 1 != 0);
        if !owned {
            return;
        }
        let experience = self.st.combat.corpses[at].experience;
        if owner_guid == picker.guid && experience != 0 {
            // Clear stored experience before awarding it at the picker's level.
            self.st.combat.corpses[at].experience = 0;
            let level = self.st.units[player as usize].stat(stat::LEVEL);
            self.with_ctx(|ctx| ctx.player_update_experience(player, level, experience as u32));
            // The new experience (and a level-up's vitals) go to the egress unit before the
            // item operation syncs the players in again.
            self.sync_players_out(game);
        }
        let Some((_, before, before_charges)) = self.begin_item_op(game, client) else { return };
        let maxima = EquipmentMaxima::capture(&self.st.units[player as usize]);
        // Recovery can raise the player's level. Read current stats and let each pass add
        // the bonuses from the items carried at that point.
        let mut other = wearer(&self.st, player);
        other.strength -= before.get(&STAT_KEY_STRENGTH).copied().unwrap_or(0);
        other.dexterity -= before.get(&STAT_KEY_DEXTERITY).copied().unwrap_or(0);
        let Some(loot) = self.st.loot.as_mut() else { return };
        let pending = loot.quest_item_events.len();
        let empty = loot.equip_corpse_items(client, picker, &other, corpse_guid);
        if loot.quest_item_events.len() > pending {
            // Recovered items notify quests before unassignment and the final recovery sound.
            crate::monster::live::quest_hooks::flush_pickup(&mut self.st, game, client, pending, true);
            crate::monster::live::combat::flush_direct(&mut self.st, game);
        }
        // A saved slot can accept arrows before their bow qualifies. Recheck all gear and
        // request an inventory refresh even when the pickup moved nothing.
        crate::item::stats::recalc_equipment(&mut self.st, player, client, None);
        maxima.rescale(&mut self.st.units[player as usize], Some(game));
        let Some(loot) = self.st.loot.as_mut() else { return };
        let sound = if empty {
            let corpse = self.st.combat.corpses.remove(at);
            self.timers.cancel(TimerFamily::Player, &corpse.owner, summon::EVENT_ALLY_INFO, corpse.guid as i32);
            // A permitted teammate searches their own list, leaving the owner's entry intact.
            game.clients[client].corpses.retain(|&g| g != corpse_guid);
            if corpse.room.is_some() {
                loot.deleted.push((corpse.room, UNIT_PLAYER as u8, corpse_guid));
            }
            let unassign = crate::egress::writers::corpse_assign(false, picker.guid, corpse_guid);
            for index in self.st.units.iter().filter_map(|u| u.client) {
                game.clients[index].queue_packet(&unassign);
            }
            // Pickup clears the body's size vector, then unlink clears its path cross.
            // Both use the player flag, even for a saved body that landed without a footprint.
            if let Some(room) = corpse.room {
                let (x, y) = corpse.pos;
                let room = self.st.map.room_at_near(Some(room as usize), x, y);
                self.st.map.remove_vector(room, x, y, PLAYER_SIZE as u32, PLAYER_SIZE as u32, crate::path::COLLIDE_PLAYER);
                PLAYER_FOOTPRINT.remove(&mut self.st.map, room, x, y);
            }
            SOUND_CORPSE_TAKEN
        } else {
            SOUND_CORPSE_REFUSED
        };
        loot.inventory(client).set_owner_sound(sound);
        self.apply_item_changes(game, client, player, &before, &before_charges);
    }
}

/// Strength and dexterity keys use the stat ID in the high 16 bits.
const STAT_KEY_STRENGTH: u32 = 0;
const STAT_KEY_DEXTERITY: u32 = 2 << 16;

impl Ctx<'_> {
    /// Move hand and equipped items to corpse clones or, without a corpse, ground clones with
    /// despawn timers. Drop belt overflow at the player and send the owner 0x42 immediately. Return
    /// `None` without carried items.
    pub(super) fn death_items(&mut self, player: UnitId, corpse: Option<u32>) -> Option<crate::item::corpse::DeathItems> {
        let client = carried_client(self.st, player)?;
        let u = self.u(player);
        let (guid, class_id, pos, room) = (u.guid, u.class_id, u.pos, u.room);
        let frame = self.now();
        let mut loot = self.st.loot.take()?;
        let out = match corpse {
            Some(body) => loot.create_corpse_items(&mut self.st.map, client, guid, class_id, body, pos, room, frame),
            None => loot.drop_all_items(&mut self.st.map, client, guid, pos, room, frame),
        };
        loot.drop_ground_drops(&mut self.st.map, client, pos, room, frame);
        for (_, what) in loot.unported.drain(..) {
            self.st.events.push(Event::Unported { frame, unit: player, what });
        }
        for packet in std::mem::take(&mut loot.inventory(client).direct) {
            self.st.combat.direct.push((client, packet));
        }
        self.st.loot = Some(loot);
        if let Some(guid) = corpse {
            crate::monster::live::quest_hooks::flush_body_pickups(self.st, guid);
        }
        // Death removes equipment outside the normal item operation. Withdraw its
        // bonuses before the rest of the death handler reads the player's stats.
        crate::item::stats::sync_player(self.st, player, client);
        sync_arms(self.st, player);
        Some(out)
    }
}

impl Area {
    /// Simulate the killing blow that fixture monsters cannot deal.
    pub(crate) fn player_death(&mut self, unit: UnitId) {
        self.with_ctx(|ctx| ctx.handle_player_death(unit));
    }
}

/// Supply player stats, local time and special outputs for cube recipes.
struct CubeArea<'a, 'b> {
    area: &'a mut Area,
    game: &'a mut Game,
    unit: UnitId,
    special: &'b mut dyn FnMut(crate::item::cube::SpecialOutput, &mut Area, &mut Game) -> bool,
}

/// Local day of month (1–31) and weekday (Sunday 0 through Saturday 6).
#[allow(unsafe_code)]
pub(crate) fn host_local_date() -> crate::item::cube::LocalDate {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        unsafe extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTime);
        }
        let mut st = SystemTime { year: 0, month: 0, day_of_week: 0, day: 0, hour: 0, minute: 0, second: 0, milliseconds: 0 };
        // SAFETY: `st` is a valid writable SYSTEMTIME passed to Win32 GetLocalTime.
        unsafe { GetLocalTime(&mut st) };
        crate::item::cube::LocalDate { day: st.day, day_of_week: st.day_of_week }
    }
    #[cfg(unix)]
    {
        #[repr(C)]
        struct Tm {
            tm_sec: i32,
            tm_min: i32,
            tm_hour: i32,
            tm_mday: i32,
            tm_mon: i32,
            tm_year: i32,
            tm_wday: i32,
            tm_yday: i32,
            tm_isdst: i32,
            tm_gmtoff: std::ffi::c_long,
            tm_zone: *const std::ffi::c_char,
        }
        unsafe extern "C" {
            fn time(tloc: *mut std::ffi::c_long) -> std::ffi::c_long;
            fn localtime_r(timep: *const std::ffi::c_long, result: *mut Tm) -> *mut Tm;
        }
        let mut tm = Tm {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 0,
            tm_mon: 0,
            tm_year: 0,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        // SAFETY: `now` and `tm` are valid stack locals passed to POSIX time / localtime_r.
        let ok = unsafe {
            let now = time(std::ptr::null_mut());
            !localtime_r(&now, &mut tm).is_null()
        };
        if ok && (1..=31).contains(&tm.tm_mday) && (0..=6).contains(&tm.tm_wday) {
            return crate::item::cube::LocalDate { day: tm.tm_mday as u16, day_of_week: tm.tm_wday as u16 };
        }
        utc_date()
    }
    #[cfg(not(any(windows, unix)))]
    {
        utc_date()
    }
}

#[cfg(not(windows))]
fn utc_date() -> crate::item::cube::LocalDate {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    // Civil-from-days (1970-01-01 was a Thursday).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u16;
    crate::item::cube::LocalDate { day, day_of_week: ((days + 4).rem_euclid(7)) as u16 }
}

impl crate::item::cube::CubeHost for CubeArea<'_, '_> {
    /// Read the calendar day and weekday from the host's local clock.
    fn local_date(&mut self) -> crate::item::cube::LocalDate {
        host_local_date()
    }

    /// Cube stat inputs include current and base values and their difference as the bonus.
    fn player_stat(&mut self, read: crate::item::cube::StatRead, id: i32) -> i32 {
        use crate::item::cube::StatRead;
        let id = id as u32;
        let unit = &self.area.st.units[self.unit as usize];
        let current = unit.stat(id);
        let base = unit.base_stats().get(&id).copied().unwrap_or(0);
        match read {
            StatRead::Current => current,
            StatRead::Base => base,
            StatRead::Bonus => current.wrapping_sub(base),
        }
    }

    fn special_output(&mut self, output: crate::item::cube::SpecialOutput) -> bool {
        (self.special)(output, self.area, self.game)
    }
}

impl Area {
    /// Transmute for the client's player. Send removed inputs immediately (0x9D) and batch outputs
    /// with frame updates. Return `None` without loot or a player.
    #[allow(dead_code)]
    pub(crate) fn cube_transmute(&mut self, game: &mut Game, client: usize) -> Option<crate::item::cube::Transmute> {
        self.cube_transmute_with(game, client, &mut |_, _, _| false)
    }

    /// [`Area::cube_transmute`] with a host callback to open portals.
    pub(crate) fn cube_transmute_with(
        &mut self,
        game: &mut Game,
        client: usize,
        special: &mut dyn FnMut(crate::item::cube::SpecialOutput, &mut Area, &mut Game) -> bool,
    ) -> Option<crate::item::cube::Transmute> {
        let (unit, before, before_charges) = self.begin_item_op(game, client)?;
        let u = &self.st.units[unit as usize];
        let player = crate::item::cube::CubePlayer {
            guid: u.guid,
            class_id: u.class_id,
            level: u.stat(stat::LEVEL),
            difficulty: self.st.rules.difficulty,
            expansion: self.st.rules.expansion,
            item_format: if self.st.rules.expansion { 0x65 } else { 2 },
            // Exclude ladder-only recipes only in closed non-ladder realm games.
            ladder_excluded: self.st.closed_non_ladder(),
        };
        let mut loot = self.st.loot.take()?;
        // A portal quest can replace an earlier sound while the inventory is
        // detached. Keep its listener on the player until the recipe resolves.
        if !self.st.rules.native_d2r {
            let inventory = loot.inventory(client);
            if let Some(sound) = inventory.sound.take() {
                let public = std::mem::take(&mut inventory.sound_to_room);
                self.attach_player_event_sound(game, client, sound, !public);
            }
        }
        let result = {
            let mut host = CubeArea { area: self, game, unit, special };
            loot.transmute(client, &player, &mut host)
        };
        // The transmute sound links the player before the next command can link
        // another object. A portal from this recipe is already linked at this point.
        if result.special.iter().any(|&(_, opened)| opened)
            && let Some(sound) = loot.inventory(client).sound.take_if(|s| *s == crate::item::cube::SOUND_TRANSMUTE)
        {
            super::attach_player_sound(&mut self.st, unit, sound);
            crate::egress::frame::link_unit(game, client);
        } else if !self.st.rules.native_d2r && result.steps.iter().any(|s| matches!(s, crate::item::cube::CubeStep::Sound { .. })) {
            crate::egress::frame::link_unit(game, client);
        }
        self.st.loot = Some(loot);
        self.end_item_op(game, client, unit, &before, &before_charges);
        Some(result)
    }
}
