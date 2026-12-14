//! Hire, replace and resurrect hirelings in a live area.
//!
//! The host manages shops, payment, hire slots and replies. The area manages units, sharing summon
//! ownership and hireling level calculations.

use super::merc_load::{LEVEL_MESSAGE, PETTYPE_HIREABLE, PetData, base_experience, level_stats, pet_params_packet};
use super::summon::uflag;
use super::*;
use crate::item::statlist::{UnitRef, unit_type};
use crate::monster::live::ai_view::{SpawnRow, spawn_row};
use crate::monster::live::{Area, attach_monster_path, push_live_monster, SpawnSpec};

/// Hirelings use friendly alignment.
const ALIGN_GOOD_LIVE: i32 = 1;
/// Initial hireling modifier.
const UMOD_MERC: u8 = 0x13;
/// Freeze, shatter and recycled states.
const STATE_FREEZE: u32 = 1;
const STATE_SHATTER: u32 = 107;
const STATE_RECYCLED: u32 = 154;

/// An NPC as the menu and trade handlers read it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NpcView {
    pub(crate) guid: u32,
    pub(crate) class: i32,
    pub(crate) pos: (i32, i32),
    pub(crate) room: Option<u32>,
    /// MonStats flag 9 (`interact`).
    pub(crate) interacts: bool,
    /// Whether the unit has monster AI.
    pub(crate) has_ai: bool,
}

/// Hire slot and rolled stats for one hireling.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hire {
    /// Monster class of the hireling.
    pub(crate) class_id: i32,
    /// Hireling record ID.
    pub(crate) hireling_id: i32,
    pub(crate) name_id: u16,
    pub(crate) seed: u32,
    pub(crate) level: i32,
    pub(crate) experience: i32,
    /// Number of skill records.
    pub(crate) skills_count: i32,
}

impl Area {
    /// Look up an active monster by GUID, excluding freed units.
    pub(crate) fn npc_view(&self, guid: u32) -> Option<NpcView> {
        let freed = &self.st.combat.summon.freed;
        let unit = self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !freed.contains(&u.id))?;
        Some(NpcView {
            guid,
            class: unit.class_id,
            pos: unit.pos,
            room: unit.room,
            interacts: crate::monster::live::ai_view::monster_flag(&self.st, unit.class_id, 9),
            has_ai: unit.ai.is_some(),
        })
    }

    /// The player unit of `client`: GUID, position and level.
    pub(crate) fn npc_player(&self, client: usize) -> Option<(u32, (i32, i32), Option<u32>, i32)> {
        let unit = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?;
        Some((unit.guid, unit.pos, unit.room, unit.stat(stat::LEVEL)))
    }

    /// Queue direct replies immediately to preserve command order between frames.
    pub(crate) fn npc_flush(&mut self, game: &mut Game) {
        flush_direct(&mut self.st, game);
    }

    /// Exhaust the seller's four rings before trying the player's four in their own room.
    pub(crate) fn paid_merc_position(&mut self, client: usize, npc: &NpcView, class: i32) -> Option<((i32, i32), u32)> {
        let (_, pos, room, _) = self.npc_player(client)?;
        self.with_ctx(|ctx| {
            if !ctx.ensure_class(class) {
                return None;
            }
            let row = ctx.hire_spawn_row(class);
            [(npc.pos, npc.room), (pos, room)].into_iter().find_map(|(origin, room)| {
                ctx.spawn_monster_at_unit_pos(origin, room?, row, 4)
            })
        })
    }

    /// Free hirelings spawn around the player. A failed search leaves the offer taken.
    pub(crate) fn quest_merc_position(&mut self, client: usize, class: i32) -> Option<((i32, i32), u32)> {
        let (_, pos, room, _) = self.npc_player(client)?;
        let room = room?;
        self.with_ctx(|ctx| {
            let row = ctx.hire_spawn_row(class);
            [4, 6, 12].into_iter().find_map(|radius| ctx.spawn_monster_at_unit_pos(pos, room, row, radius))
        })
    }

    pub(crate) fn finish_merc_hire(
        &mut self,
        client: usize,
        hire: &Hire,
        guid: u32,
        seed: (u32, u32),
        (at, room): ((i32, i32), u32),
    ) -> Option<u32> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        self.with_ctx(|ctx| ctx.hire_and_replace(owner, hire, guid, seed, at, room))?;
        if let Some(loot) = self.st.loot.as_mut() {
            loot.inventory(client).hireling = Some(guid);
        }
        let owner_guid = self.st.units[owner as usize].guid;
        let recast = pet_params_packet(PETTYPE_HIREABLE as u8, hire.class_id as u16, owner_guid, guid, hire.seed, u32::from(hire.name_id));
        let players: Vec<usize> = self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER).filter_map(|u| u.client).collect();
        // Remove the previous hireling before announcing the replacement with 0x81.
        for to in players {
            self.st.combat.direct.push((to, recast.clone()));
        }
        self.st.combat.direct.push((client, crate::quest::npc_info(1, guid, &[(3, LEVEL_MESSAGE)])));
        Some(guid)
    }

    /// Apply pet travel rules at the player's landing point.
    pub(crate) fn teleport_player_pets(&mut self, game: Option<&mut Game>, client: usize, at: (i32, i32), room: u32) -> usize {
        let Some(owner) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
            return 0;
        };
        self.with_game_ctx(game, |ctx| ctx.relocate_pets(owner, at, room))
    }

    /// First listed hireling and its level, including dead hirelings.
    pub(crate) fn npc_hireling(&self, client: usize) -> Option<(u32, i32, bool)> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        let guid = *self.st.combat.summon.pets.get(&owner)?.get(PETTYPE_HIREABLE)?.pets.first()?;
        let freed = &self.st.combat.summon.freed;
        let unit = self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !freed.contains(&u.id))?;
        Some((guid, unit.stat(stat::LEVEL), self.st.combat.summon.merc_dying.contains(&unit.id)))
    }

    /// Return the hireling still listed after the paid revival, if any.
    pub(crate) fn resurrect_merc(&mut self, game: Option<&mut Game>, client: usize, guid: u32) -> Option<u32> {
        let owner = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))?.id;
        let merc = self.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid)?.id;
        let (at, room) = (self.st.units[owner as usize].pos, self.st.units[owner as usize].room?);
        let revived = self.with_game_ctx(game, |ctx| ctx.resurrect_hireling(owner, merc, at, room));
        if let Some(loot) = self.st.loot.as_mut() {
            loot.inventory(client).hireling = revived;
            if let Some(guid) = revived {
                loot.set_hireling_placed(guid, true);
            }
        }
        revived
    }
}

/// Small gains are deltas. The wide fallback sends the pre-award total.
fn merc_experience_packet(unit_id: u32, old: u32, new: u32) -> Vec<u8> {
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let stat = stat::EXPERIENCE as u8;
    let delta = new.wrapping_sub(old);
    if delta < 0xFF {
        ServerMessage::MercAddExpByte(s2c::MercAddExpByte { stat, unit_id, value: delta as u8 })
    } else if delta < 0xFFFF {
        ServerMessage::MercAddExpWord(s2c::MercAddExpWord { stat, unit_id, value: delta as u16 })
    } else {
        ServerMessage::MercStatDword(s2c::MercStatDword { stat, unit_id, value: old })
    }
    .encode()
}

impl Ctx<'_> {
    /// Find the owner's hireling, optionally including dead units.
    pub(in crate::monster::live) fn hireling_of(&self, owner: UnitId, include_dead: bool) -> Option<UnitId> {
        let list = self.st.combat.summon.pets.get(&owner)?.get(PETTYPE_HIREABLE)?;
        for &guid in &list.pets {
            let Some(unit) = self.find_monster(guid) else { continue };
            if include_dead || !self.st.combat.summon.merc_dying.contains(&unit) {
                return Some(unit);
            }
            return None;
        }
        None
    }

    /// Clear the previous hireling's owner, notify the player and remove the unit. Only hiring sends
    /// 0x9B with an empty name and zero cost.
    fn replace_hireling(&mut self, owner: UnitId, old: UnitId, revive_cost_reset: bool) {
        if revive_cost_reset && let Some(client) = self.u(owner).client {
            self.st.combat.direct.push((client, crate::npc::packets::merc_revive_cost(0xFFFF, 0)));
        }
        self.assign_minion_owner(old, None, false, false);
        let guid = self.u(old).guid;
        self.remove_pet_by_guid(owner, guid, false);
        self.st.combat.merc.pet_data.remove(&(owner, guid));
        if let Some(loot) = self.st.loot.as_mut() {
            loot.remove_hireling_inventories(|h| h.guid == guid);
        }
        self.free_unlisted_hireling(old);
    }

    /// The cap uses the current row for both thresholds. Apply it before reducing
    /// another unit's kill, then double the truncated award.
    pub(super) fn award_hireling_experience(&mut self, owner: UnitId, attacker: UnitId, victim_level: i32, base: i32) {
        use crate::world::shrines::shrine_stat::ITEM_ADDEXPERIENCE;

        let Some(merc) = self.hireling_of(owner, false) else { return };
        if self.ai_owner(merc) != Some(owner) {
            return;
        }
        let guid = self.u(merc).guid;
        let level = self.u(merc).stat(stat::LEVEL);
        let table = &self.st.rules.experience;
        let max_level = table.max_level(0) - 1;
        if level >= self.u(owner).stat(stat::LEVEL) || level >= max_level {
            return;
        }
        let Some(&pet) = self.st.combat.merc.pet_data.get(&(owner, guid)) else { return };
        let Some(tables) = self.st.combat.merc.tables.as_ref() else { return };
        let Some(row) = tables.text(self.st.rules.expansion, pet.kind, level) else { return };
        let per_level = row.exp_per_lvl;
        let floor = base_experience(level, per_level);
        let cap = (base_experience(level + 1, per_level).wrapping_sub(floor) as u32) >> 6;
        let bonus = self.u(merc).stat(ITEM_ADDEXPERIENCE);
        let mut gain = experience::experience_for_player(table, victim_level, base, 0, level, bonus).min(cap) as i32;
        if attacker != merc {
            gain = gain.wrapping_mul(86) / 256;
        }
        if gain <= 0 {
            return;
        }
        let old = self.u(merc).stat(stat::EXPERIENCE) as u32;
        let new = old.wrapping_add((gain as u32).wrapping_mul(2));
        self.um(merc).set(stat::EXPERIENCE, new as i32);
        if let Some(client) = self.u(owner).client {
            self.st.combat.direct.push((client, merc_experience_packet(guid, old, new)));
        }

        let mut reached = level;
        while reached < max_level && base_experience(reached + 1, per_level) as u32 <= new {
            reached += 1;
        }
        if reached > level {
            if let Some(client) = self.u(owner).client {
                self.st.combat.direct.push((client, crate::quest::npc_info(1, guid, &[(3, LEVEL_MESSAGE)])));
            }
            let skills_count = self.combat_rules().map_or(0, |rules| rules.skills.len() as i32);
            self.apply_merc_level(merc, pet.kind, reached, new as i32, skills_count);
            self.send_merc_packets(merc);
            self.st.ai.sounds.insert(merc, (0x5B, Some(owner)));
            self.dispatch_sorc_events(0xC, merc, skill_sor::Other::None, None);
        }
    }

    fn apply_merc_level(&mut self, unit: UnitId, kind: i32, level: i32, experience: i32, skills_count: i32) {
        self.um(unit).set(stat::LEVEL, level);
        let expansion = self.st.rules.expansion;
        let max_level = self.st.rules.experience.max_level(0);
        let Some(tables) = self.st.combat.merc.tables.as_ref() else { return };
        if let Some(applied) = level_stats(tables, expansion, kind, level, experience, max_level, skills_count) {
            for (id, value) in applied.stats {
                self.um(unit).set(id, value);
            }
            for (skill, value) in applied.skills {
                super::mon_skill::add_skill(self.st, unit, skill, value);
            }
        }
    }

    /// Spawn beside the NPC and replace the player's previous hireling.
    fn hire_and_replace(&mut self, owner: UnitId, hire: &Hire, guid: u32, seed: (u32, u32), at: (i32, i32), room: u32) -> Option<UnitId> {
        if !self.ensure_class(hire.class_id) {
            self.st.combat.merc.log.push(super::merc_load::MercEvent::Unported { what: "hireling class outside the installed monster tables" });
            return None;
        }
        let spec = SpawnSpec { guid, x: at.0, y: at.1, seed, room, class: Some(hire.class_id), creation_level: None };
        let prev_act = self.st.map.active_act;
        let new_act = self.st.map.room_act(room as usize);
        if !self.st.map.room_acts.is_empty() {
            self.st.map.active_act = Some(new_act);
        }
        let monster = push_live_monster(self.st, &spec, 0);
        let unit = self.finish_monster_init(monster);
        attach_monster_path(self.st, unit as usize);
        self.set_neutral_spawn_target(unit);
        self.st.map.active_act = prev_act;
        if let Some(ai) = self.um(unit).ai.as_mut() {
            ai.act = new_act;
        }
        // Disable experience and treasure rewards, mark the hireling friendly and join the player's
        // node table.
        self.st.combat.summon.set_flag(unit, uflag::NOXP | uflag::NOTC, true);
        self.st.combat.merc.mercs.insert(unit);
        self.st.combat.summon.alignment.insert(unit, ALIGN_GOOD_LIVE);
        self.create_player_node(owner, unit);
        if let Some(old) = self.hireling_of(owner, true) {
            self.replace_hireling(owner, old, true);
        }
        // Update the type-7 pet entry with seed, name and ID. The host queues 0x81.
        if !self.kill_pet_on_recast(owner, Some(unit), PETTYPE_HIREABLE) {
            self.st.combat.merc.log.push(super::merc_load::MercEvent::Unported { what: "KillPetOnRecast refused the hired hireling" });
        }
        let data = PetData { seed: hire.seed, name_id: u32::from(hire.name_id), kind: hire.hireling_id };
        self.st.combat.merc.pet_data.insert((owner, guid), data);
        self.st.combat.summon.set_flag(unit, uflag::ISREVIVE, true);
        self.assign_minion_owner(unit, Some(owner), false, false);
        // Without a level override, set experience, apply level stats and send updates.
        self.um(unit).set(stat::EXPERIENCE, hire.experience);
        self.apply_merc_level(unit, hire.hireling_id, hire.level, hire.experience, hire.skills_count);
        self.send_merc_packets(unit);
        self.init_umods(unit, UMOD_MERC, false);
        let u = self.um(unit);
        for k in [0, 5, 6, 7, 1] {
            u.components[k] = 0;
        }
        // A hire between frames still needs its creation update. A room reveal
        // would restart the placement timer and repeat the alignment state.
        u.pending_spawn = true;
        self.reschedule_think(unit);
        Some(unit)
    }

    /// Revive and place the hireling.
    fn resurrect_hireling(&mut self, owner: UnitId, merc: UnitId, at: (i32, i32), room: u32) -> Option<u32> {
        if let Some(old) = self.hireling_of(owner, false) {
            self.replace_hireling(owner, old, false);
            // A living target is itself the active hireling. Its entry is gone before
            // resummoning, but the remaining pets still follow their travel rules.
            if old == merc {
                self.relocate_pets(owner, at, room);
                return None;
            }
        }
        let class = self.u(merc).class_id;
        self.ensure_class(class);
        let max = self.u(merc).stat(stat::MAXHP);
        // Announce the revived pet before managing the other lists can send dismissals.
        self.st.combat.summon.set_flag(merc, uflag::ISDEAD, false);
        self.st.combat.summon.merc_dying.remove(&merc);
        self.st.combat.summon.freed.remove(&merc);
        self.um(merc).mode = mode::NEUTRAL;
        self.um(merc).request_mode_update();
        self.um(merc).set(stat::HITPOINTS, max);
        let guid = self.u(merc).guid;
        let data = self.st.combat.merc.pet_data.get(&(owner, guid)).copied();
        let (seed, name) = data.map_or((0, 0), |d| (d.seed, d.name_id));
        let recast = pet_params_packet(PETTYPE_HIREABLE as u8, class as u16, self.u(owner).guid, guid, seed, name);
        for to in self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER).filter_map(|u| u.client) {
            self.st.combat.direct.push((to, recast.clone()));
        }
        self.create_player_node(owner, merc);
        let rules = &self.st.rules.states;
        for state in [STATE_FREEZE, STATE_SHATTER, STATE_RECYCLED] {
            self.st.units[merc as usize].states.set(rules, state, false);
        }
        self.st.combat.summon.set_flag(merc, uflag::NOXP | uflag::NOTC, true);
        // Refresh equipment bonuses after restoring life, leaving disabled slots alone.
        if let Some(loot) = &self.st.loot {
            let unit = self.u(merc);
            let items = loot.hireling_items(unit.guid);
            if !items.is_empty() {
                let monster = UnitRef { kind: unit_type::MONSTER, guid: unit.guid, class_id: class };
                let (stats, flats) =
                    crate::item::stats::monster_item_stats_and_flats(&loot.data.tables, items, monster, unit.base_stats());
                if !self.st.rules.native_d2r {
                    super::item_events::sync_item_events(self.st, merc, &stats);
                }
                let merc_unit = self.um(merc);
                merc_unit.item_stats = stats;
                [merc_unit.flat_item_life, merc_unit.flat_item_mana, merc_unit.flat_item_stamina] = flats;
                self.sync_item_auras(merc, &BTreeMap::new());
            }
        }
        // Clear stale viewers before placement. Entering a room reveals the hireling
        // with its pending load messages before we queue the full stat block.
        let old_room = self.u(merc).room;
        if old_room.is_none() || old_room == Some(room) {
            self.um(merc).revealed.clear();
        }
        self.relocate_pets(owner, at, room);
        self.send_merc_packets(merc);
        Some(guid)
    }

    /// Monster footprint size (`MonStats2.SizeX`) for `class_id`, defaulting to 2.
    fn merc_size(&self, class_id: i32) -> i32 {
        if self.st.rules.class.id == class_id {
            return i32::from(self.st.rules.class.size_x.max(1));
        }
        self.st
            .classes
            .iter()
            .find(|r| r.class.id == class_id)
            .map_or(2, |r| i32::from(r.class.size_x.max(1)))
    }

    /// A new hire uses the monster class's spawn mask. A travelling pet has its own landing rules.
    fn hire_spawn_row(&mut self, class: i32) -> SpawnRow {
        self.ensure_class(class);
        spawn_row(self.st, class).unwrap_or_else(|| SpawnRow { size_x: self.merc_size(class) as u8, spawn_col: 0 })
    }

    /// Search square perimeters around `origin` in increments of three subtiles up to three times
    /// the requested radius.
    fn spawn_monster_at_unit_pos(&mut self, origin: (i32, i32), room: u32, row: SpawnRow, spawn_radius: i32) -> Option<((i32, i32), u32)> {
        if spawn_radius < 0 {
            return Some((origin, room));
        }
        let size = i32::from(row.size_x);
        let mask = row.collision_mask();
        let prev_act = self.st.map.active_act;
        if !self.st.map.room_acts.is_empty() {
            self.st.map.active_act = Some(self.st.map.room_act(room as usize));
        }
        let Some(live_room) = self.st.ai.rooms.get_mut(&room) else {
            self.st.map.active_act = prev_act;
            return None;
        };
        let [rx, ry, rw, rh] = live_room.rect;
        let max_walk_radius = spawn_radius * 3;
        let mut radius = 3i32;
        while radius <= max_walk_radius {
            let side = radius * 2;
            let odd = (live_room.seed.draw() & 1) == 0;
            let (mut ox, mut oy, mut dx, mut dy) = if !odd {
                (radius, live_room.seed.draw_below(side >> 1) as i32, 1i32, 0i32)
            } else {
                (live_room.seed.draw_below(side >> 1) as i32, radius, 0i32, 1i32)
            };
            if live_room.seed.draw() & 1 != 0 {
                ox = -ox;
            }
            if live_room.seed.draw() & 1 != 0 {
                oy = -oy;
            }
            let mut x = origin.0 + ox;
            let mut y = origin.1 + oy;
            let left = origin.0 - radius;
            let right = left + side;
            let top = origin.1 - radius;
            let bottom = top + side;
            let mut steps = radius * 8;
            while steps > 0 {
                if x == left && y == top {
                    (dx, dy) = (0, 1);
                }
                if x == right {
                    if y == top {
                        (dx, dy) = (1, 0);
                    }
                    if y == bottom {
                        (dx, dy) = (0, -1);
                    }
                }
                if x == left {
                    if y == bottom {
                        (dx, dy) = (-1, 0);
                    }
                    if y == top && x == right && y == bottom {
                        (dx, dy) = (0, 0);
                    }
                }
                y += dx;
                x += dy;
                let in_rect = x >= rx && x < rx + rw && y >= ry && y < ry + rh;
                if in_rect && self.st.map.block_all_width(Some(room as usize), x, y, size, mask) == 0 {
                    self.st.map.active_act = prev_act;
                    return Some(((x, y), room));
                }
                steps -= 1;
            }
            radius += 3;
        }
        self.st.map.active_act = prev_act;
        None
    }

    /// Move the existing path to the owner's resolved cell, even when it is occupied.
    pub(crate) fn teleport_pet_to_room(&mut self, pet: UnitId, at: (i32, i32), room: u32) {
        let id = pet as usize;
        let old_room = self.u(pet).room;
        let act = self.st.map.room_act(room as usize);
        let unit = &mut self.st.units[id];
        unit.pos = at;
        unit.room = Some(room);
        if let Some(path) = unit.path.dynamic.as_mut() {
            // Different acts can use the same coordinates. Detach first so the old
            // room cannot win the path's local room lookup at the destination.
            if path.room.is_some_and(|r| self.st.map.room_act(r) != act) {
                path.move_unit_to_position(&mut self.st.map, None, [0, 0]);
            }
            path.move_unit_to_position(&mut self.st.map, Some(room as usize), [at.0, at.1]);
        } else {
            // A hireling loaded dead has never had a path.
            attach_monster_path(self.st, id);
        }

        if old_room != Some(room) {
            let unit = self.um(pet);
            unit.room_link = crate::unit_guids::next_room_link();
            unit.update_link = unit.room_link;
            if let Some(ai) = unit.ai.as_mut() {
                ai.vision = None;
            }
            if !self.st.relocated.iter().any(|&(id, _)| id == pet) {
                self.st.relocated.push((pet, old_room));
            }
            // Pet announcements precede the room's visibility changes.
            if let Some(game) = self.game.as_deref_mut() {
                flush_direct(self.st, game);
            }
            self.reveal_skill_relocation(pet);
        }
        if let Some(ai) = self.um(pet).ai.as_mut() {
            ai.act = act;
        }
        self.um(pet).link_for_update();
        self.st.teleported.insert(pet);
        self.reschedule_think(pet);
        let unit = &mut self.st.units[id];
        if !unit.dead() && let Some(path) = unit.path.dynamic.as_mut() {
            path.change_collision_type(&mut self.st.map, crate::path::COLLIDE_MONSTER);
        }
    }
}

#[cfg(test)]
#[path = "pet_warp_tests.rs"]
mod pet_warp_tests;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use d2_gs::d2gs_messages::{ServerMessage, s2c};
    use d2_save::save_header::SavedHireling;

    use crate::{
        data_source::DataSource,
        egress::{
            frame::{Client, Game},
            vitals::PlayerVitals,
        },
    };

    use super::{Hire, LEVEL_MESSAGE, NpcView, PETTYPE_HIREABLE, UnitId, merc_experience_packet, stat};
    use crate::monster::unit_queue::QueuedMsg;
    use crate::item::{
        belt_use,
        generate::{self, mode as item_mode},
        ground::{Loot, LootData},
    };
    use crate::monster::live::{Area, PlayerSpec, SpawnSpec};
    use crate::monster::live::combat::{CombatRules, merc_load::{HirelingTables, HirelingTxt}, skill_sor::UnitEvent};
    use crate::live_handoff::LiveGame;
    use crate::preset_resources::act1_town::moor_border::{
        room_population::PopulationStart,
    };
    use crate::seed::Seed;
    use crate::world::generated::{COMMITTED_MAP_SEED, World, WorldSource};

    const TEST_GAME: LiveGame = LiveGame { difficulty: 0, expansion: true, multiplayer: true };

    const OWNER: UnitId = 0;
    const OTHER: UnitId = 1;
    pub(super) const VICTIM: UnitId = 2;
    const MERC_GUID: u32 = 0x1234;

    fn award_area(experience: u32) -> (Area, UnitId) {
        let mut area = crate::monster::live_tests::kill_award_area();
        let mut rules = CombatRules::default();
        rules.summon.pet_types.resize(PETTYPE_HIREABLE + 1, Default::default());
        rules.summon.pet_types[PETTYPE_HIREABLE].basemax = 1;
        rules.classes.resize(5, Default::default());
        rules.skills = Arc::new(vec![Default::default(); 2]);
        area.st.combat.rules = Some(rules);
        // Level one starts at 1280 and level two at 7680. The award cap is 100.
        let row = HirelingTxt {
            version: 100, id: 1, class_id: 5, act: 1, difficulty: 1, level: 1, exp_per_lvl: 640,
            hp: 50, hp_per_lvl: 7, skills: [1, 0, 0, 0, 0, 0], skill_level: [3, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        area.set_hireling_tables(Arc::new(HirelingTables::from_rows(vec![row], vec![0, 2])));
        let saved = SavedHireling { seed: 1, name_index: 0, hireling_id: 1, experience, dead: false };
        let plan = area.plan_hireling(&saved, 0).unwrap();
        let merc = area.place_loaded_hireling(0, &plan, MERC_GUID, (1, 2), (110, 100), 1).unwrap();
        area.st.units[merc as usize].queue.clear();
        area.st.combat.direct.clear();
        (area, merc)
    }

    pub(super) fn travel_area(flags: u8) -> (Area, UnitId) {
        let (mut area, merc) = award_area(1280);
        for unit in &mut area.st.units {
            unit.room = Some(0);
        }
        let types = &mut area.st.combat.rules.as_mut().unwrap().summon.pet_types;
        types[PETTYPE_HIREABLE].flags = 1;
        types[2].flags = flags;
        types[2].basemax = 1;
        area.with_ctx(|ctx| ctx.resummon_pet(OWNER, Some(VICTIM), 2, 1));
        area.st.combat.direct.clear();
        (area, merc)
    }

    #[test]
    fn cross_act_pets_leave_old_observer_and_reveal_to_owner_and_new_observer() {
        use d2_gs::d2gs_messages::{FrameLen, s2c_frame_len};

        let (mut area, merc) = travel_area(1);
        let mut map = crate::path::CollisionMap::default();
        map.add_room(crate::path::RoomGrid::new(200, 200, 40, 40, true));
        let dest = area.st.map.append_act(1, map) as u32;
        let mut game = Game::default();
        for room in [0, 0, dest] {
            game.clients.push(Client { room: Some(room), ..Client::default() });
        }
        for id in [VICTIM, merc] {
            area.st.units[id as usize].revealed.extend([0, 1]);
        }
        let companion = area.st.units[VICTIM as usize].guid;
        area.warp_player_to_act(0, 220, 220, dest);
        area.clear_room(&mut game, 0, 0, false);
        game.clients[0].room = Some(dest);
        area.reveal_room(&mut game, 0, dest);
        assert_eq!(area.teleport_player_pets(Some(&mut game), 0, (220, 220), dest), 2);
        assert!(area.st.relocated.is_empty());

        let removed = [companion, MERC_GUID].map(|unit_id| {
            ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: super::UNIT_MONSTER as u8, unit_id }).encode()
        });
        assert_eq!(game.clients[1].queue.chain().concat(), removed.concat());
        for index in [0, 2] {
            let bytes = game.clients[index].queue.chain().concat();
            let mut rest = bytes.as_slice();
            let mut assigned = Vec::new();
            while !rest.is_empty() {
                let FrameLen::Complete(len) = s2c_frame_len(rest) else { panic!("incomplete reveal for client {index}") };
                if let Ok(ServerMessage::AssignNpc(msg)) = ServerMessage::decode(&rest[..len]) {
                    assigned.push(msg.unit_id);
                }
                rest = &rest[len..];
            }
            assert_eq!(assigned, [companion, MERC_GUID], "client {index}");
        }
        for id in [VICTIM, merc] {
            assert_eq!(area.st.units[id as usize].revealed, [0, 2]);
        }
    }

    pub(super) fn revival_area(flags: u8) -> (Area, UnitId) {
        let (mut area, merc) = travel_area(flags);
        area.st.combat.summon.merc_dying.insert(merc);
        area.st.combat.summon.set_flag(merc, super::uflag::ISDEAD, true);
        area.st.units[merc as usize].mode = super::mode::DEAD;
        area.st.units[merc as usize].set(stat::HITPOINTS, 0);
        (area, merc)
    }

    #[test]
    fn hireling_life_polls_pause_until_revival() {
        use crate::monster::live::combat::summon::EVENT_ALLY_INFO;
        use crate::unit_timers::TimerFamily;

        let (mut area, merc) = travel_area(1);
        area.st.combat.rules.as_mut().unwrap().summon.pet_types[PETTYPE_HIREABLE].flags |= 4;
        let poll = |area: &mut Area| {
            area.st.combat.direct.clear();
            let due = area.timers.pending_frame(TimerFamily::Player, &OWNER, EVENT_ALLY_INFO);
            assert!(due > area.st.frame as i32);
            while (area.st.frame as i32) < due {
                area.st.frame += 1;
                area.dispatch_timer_families(area.st.frame as i32, &[TimerFamily::Player]);
            }
            area.st.combat.direct.iter().filter_map(|(to, bytes)| match ServerMessage::decode(bytes) {
                Ok(ServerMessage::AllyPartyInfo(info)) if info.is_player == 0 => Some((*to, info.unit_id, info.life_percent)),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let unit = &mut area.st.units[merc as usize];
        unit.set(stat::MAXHP, 100 << 8);
        unit.set(stat::HITPOINTS, 100 << 8);
        assert_eq!(poll(&mut area), [(0, MERC_GUID as i32, 100)]);
        area.st.units[merc as usize].set(stat::HITPOINTS, 6 << 8);
        assert_eq!(poll(&mut area), [(0, MERC_GUID as i32, 6)]);

        area.with_ctx(|ctx| ctx.remove_pet_from_unit(OWNER, merc));
        area.st.units[merc as usize].set(stat::HITPOINTS, 0);
        area.st.units[merc as usize].mode = super::mode::DEAD;
        // A small life change would normally send on the seventh poll.
        for _ in 0..7 {
            assert!(poll(&mut area).is_empty());
            assert_eq!(area.st.combat.summon.life_sent[&merc], (6, 0));
        }

        assert_eq!(area.resurrect_merc(None, 0, MERC_GUID), Some(MERC_GUID));
        assert_eq!(poll(&mut area), [(0, MERC_GUID as i32, 100)]);
    }

    #[test]
    fn hireling_revival_relocates_the_owners_warp_companion_in_pet_type_order() {
        let (mut area, merc) = revival_area(1);
        let room = area.st.map.add_room(crate::path::RoomGrid::new(200, 200, 40, 40, true)) as u32;
        area.relocate_player_to_room(0, 220, 220, Some(room));
        area.st.units[merc as usize].revealed.push(1);

        assert_eq!(area.resurrect_merc(None, 0, MERC_GUID), Some(MERC_GUID));
        assert_eq!(area.st.relocated, [(VICTIM, Some(0)), (merc, Some(0))]);
        for id in [VICTIM, merc] {
            let pet = &area.st.units[id as usize];
            assert!(!pet.dead());
            assert_eq!(pet.room, Some(room));
            assert!(area.st.map.rooms[room as usize].contains(pet.pos.0, pet.pos.1));
        }
        let mut game = Game::default();
        game.clients.push(Client::default());
        game.clients.push(Client { room: Some(0), ..Client::default() });
        area.relocate_monsters(&mut game);
        let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: super::UNIT_MONSTER as u8, unit_id: MERC_GUID });
        assert_eq!(game.clients[1].queue.chain().concat(), removal.encode());
    }

    #[test]
    fn hireling_revival_announces_the_merc_before_dismissing_a_stationary_companion() {
        let (mut area, _) = revival_area(0);
        let companion = area.st.units[VICTIM as usize].guid;
        assert_eq!(area.resurrect_merc(None, 0, MERC_GUID), Some(MERC_GUID));
        assert!(area.st.combat.summon.pets[&OWNER][2].pets.is_empty());
        for index in [0, 1] {
            let updates: Vec<_> = area.st.combat.direct.iter().filter(|(to, _)| *to == index).filter_map(|(_, bytes)| {
                match ServerMessage::decode(bytes).ok()? {
                    ServerMessage::AssignMerc(msg) => Some((true, msg.pet_id)),
                    ServerMessage::PetUpdate(msg) if msg.add == 0 => Some((false, msg.pet_id)),
                    _ => None,
                }
            }).collect();
            assert_eq!(updates, [(true, MERC_GUID), (false, companion)]);
        }
    }

    #[test]
    fn same_act_travel_honors_warp_before_range_even_in_classic() {
        let (mut area, merc) = travel_area(3);
        area.st.rules.expansion = false;
        let room = area.st.map.add_room(crate::path::RoomGrid::new(200, 200, 40, 40, false)) as u32;
        area.teleport_player_pets(None, 0, (220, 220), room);
        for id in [VICTIM, merc] {
            let pet = &area.st.units[id as usize];
            assert!(!pet.dead());
            assert_eq!(pet.room, Some(room));
            assert!(area.st.map.rooms[room as usize].contains(pet.pos.0, pet.pos.1));
        }
    }

    #[test]
    fn range_pets_stay_at_forty_subtiles_and_are_removed_beyond() {
        let (mut area, merc) = travel_area(2);
        area.st.combat.summon.merc_dying.insert(merc);
        let pet = area.st.units[VICTIM as usize].pos;
        let merc_pos = area.st.units[merc as usize].pos;
        area.teleport_player_pets(None, 0, (pet.0 - 24, pet.1 - 32), 0);
        assert_eq!(area.st.units[VICTIM as usize].pos, pet);
        assert_eq!(area.st.combat.summon.pets[&OWNER][2].pets.len(), 1);
        area.teleport_player_pets(None, 0, (pet.0 - 25, pet.1 - 32), 0);
        assert!(area.st.combat.summon.pets[&OWNER][2].pets.is_empty());
        assert!(area.st.units[VICTIM as usize].dead());
        assert_eq!(area.st.units[merc as usize].pos, merc_pos);
    }

    #[test]
    fn act_travel_dismisses_pets_without_warp_or_range_and_keeps_the_limit() {
        let (mut area, merc) = travel_area(4);
        let mut map = crate::path::CollisionMap::default();
        map.add_room(crate::path::RoomGrid::new(200, 200, 40, 40, true));
        let room = area.st.map.append_act(1, map) as u32;
        area.warp_player_to_act(0, 220, 220, room);
        assert_eq!(area.teleport_player_pets(None, 0, (220, 220), room), 1);
        assert_eq!(area.st.units[merc as usize].room, Some(room));
        assert!(area.st.units[VICTIM as usize].dead());
        let list = &area.st.combat.summon.pets[&OWNER][2];
        assert!(list.pets.is_empty());
        assert_eq!(list.max, 1);
    }

    #[test]
    fn classic_act_travel_dismisses_warp_pets_and_keeps_hireling_for_revival() {
        let (mut area, merc) = travel_area(1);
        area.st.rules.expansion = false;
        area.warp_player_to_act(0, 60, 100, 0);
        assert_eq!(area.teleport_player_pets(None, 0, (60, 100), 0), 0);
        assert!(area.st.units[VICTIM as usize].dead());
        let lists = &area.st.combat.summon.pets[&OWNER];
        assert!(lists[2].pets.is_empty());
        assert_eq!(lists[2].max, 1);
        assert_eq!(lists[PETTYPE_HIREABLE].pets, [MERC_GUID]);
        assert!(area.st.combat.summon.merc_dying.contains(&merc));
        assert!(area.st.combat.direct.iter().any(|(client, packet)| *client == 0 && packet[0] == 0x9B));
    }

    #[test]
    fn act_travel_removes_only_the_travellers_disguise_states_and_bonuses() {
        use crate::monster::states::{Expire, StatList};

        let mut area = crate::monster::live_tests::kill_award_area();
        let mut rules = CombatRules::default();
        rules.druid.transforms = vec![139, 140];
        area.st.combat.rules = Some(rules);
        area.st.rules.states.flags.resize(141, 0);
        let strength = area.st.units[0].stat(stat::STRENGTH);
        area.with_ctx(|ctx| {
            for id in [OWNER, OTHER] {
                let mut form = StatList::new(2, 500, ctx.u(id).kind, ctx.u(id).guid);
                form.state = 139;
                form.expire = Expire::Shapeshift;
                form.set_stat(stat::STRENGTH, 20, 0);
                ctx.um(id).states.attach(form);
                ctx.set_state(id, 139, true);
                ctx.set_state(id, 140, true);
                ctx.set_state(id, 100, true);
                ctx.um(id).states.clear_changes();
            }
        });
        area.teleport_player_pets(None, 0, (95, 100), 0);
        assert_eq!(area.st.units[0].stat(stat::STRENGTH), strength + 20);
        area.warp_player_to_act(0, 80, 100, 0);
        let player = &area.st.units[0];
        assert!(!player.state(139) && !player.state(140) && player.state(100));
        assert!(player.states.by_state(139).is_none());
        assert_eq!(player.stat(stat::STRENGTH), strength);
        assert!(player.states.has_changes());
        let other = &area.st.units[1];
        assert!(other.state(139) && other.state(140) && other.state(100));
        assert!(other.states.by_state(139).is_some());
        assert!(!other.states.has_changes());
    }

    #[test]
    fn hireling_gain_uses_strict_delta_widths_and_old_total() {
        let unit_id = MERC_GUID;
        let stat = 13;
        let old = u32::MAX - 10;
        for (delta, expected) in [
            (254, ServerMessage::MercAddExpByte(s2c::MercAddExpByte { stat, unit_id, value: 254 })),
            (255, ServerMessage::MercAddExpWord(s2c::MercAddExpWord { stat, unit_id, value: 255 })),
            (65534, ServerMessage::MercAddExpWord(s2c::MercAddExpWord { stat, unit_id, value: 65534 })),
            (65535, ServerMessage::MercStatDword(s2c::MercStatDword { stat, unit_id, value: old })),
        ] {
            assert_eq!(merc_experience_packet(unit_id, old, old.wrapping_add(delta)), expected.encode());
        }
    }

    #[test]
    fn owner_kill_caps_hireling_before_reduction_and_party_split() {
        let (mut area, merc) = award_area(1280);
        area.st.combat.parties.insert(OWNER, 1);
        area.st.combat.party_lists.insert(1, vec![OTHER, OWNER]);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 120);
        area.with_ctx(|ctx| ctx.kill_experience(OWNER, VICTIM));
        // Each player gets (120 + 41) / 2. The hireling gets 2 * floor(100 * 86 / 256).
        assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), 1080);
        assert_eq!(area.st.units[1].stat(stat::EXPERIENCE), 1080);
        assert_eq!(area.merc_save_data(0).unwrap().experience, 1346);
        assert_eq!(area.st.combat.direct, [(0, merc_experience_packet(MERC_GUID, 1280, 1346))]);
        assert!(area.st.units[merc as usize].queue.is_empty());
        assert!(area.st.ai.sounds.is_empty());
    }

    #[test]
    fn hireling_messages_combine_base_damage_and_keep_current_life() {
        let (mut area, merc) = award_area(1280);
        let unit = &mut area.st.units[merc as usize];
        for (id, value) in [(21, 2), (22, 4), (23, 3), (24, 7), (7, 50 << 8), (6, 55 << 8)] {
            unit.set(id, value);
        }
        unit.item_stats.insert(23 << 16, 1);
        unit.item_stats.insert(24 << 16, 4);
        unit.item_stats.insert(7 << 16, 10 << 8);
        area.with_ctx(|ctx| ctx.send_merc_packets(merc));

        let unit = &area.st.units[merc as usize];
        assert_eq!((unit.stat(23), unit.stat(24), unit.stat(7)), (4, 11, 60 << 8));
        assert_eq!(unit.queue[3], QueuedMsg::MercStat { stat: 7, value: 50 << 8 });
        assert_eq!(unit.queue[4], QueuedMsg::MercStat { stat: 6, value: 55 << 8 });
        assert_eq!(unit.queue[8], QueuedMsg::MercStat { stat: 21, value: 5 });
        assert_eq!(unit.queue[9], QueuedMsg::MercStat { stat: 22, value: 11 });
    }

    #[test]
    fn hireling_kill_levels_and_notifies_before_owner_level_up() {
        let (mut area, merc) = award_area(7500);
        area.st.units[0].set(stat::EXPERIENCE, 1940);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 60);
        area.st.units[merc as usize].item_stats.insert(85 << 16, 50);
        area.st.combat.sorc.add_event(merc, UnitEvent { kind: 12, skill: 1, level: 1, func: 1, queue: 0, owner: 0 });
        area.with_ctx(|ctx| ctx.kill_experience(merc, VICTIM));
        let direct = &area.st.combat.direct;
        assert_eq!(direct[0], (0, merc_experience_packet(MERC_GUID, 7500, 7680)));
        assert_eq!(direct[1], (0, crate::quest::npc_info(1, MERC_GUID, &[(3, LEVEL_MESSAGE)])));
        assert_eq!(direct[2], (0, super::party_info(1, 0xFFFF, 3, 0, 1)));
        assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), 2000);
        let unit = &area.st.units[merc as usize];
        assert_eq!((unit.stat(stat::LEVEL), unit.stat(stat::HITPOINTS)), (2, 57 << 8));
        assert_eq!(area.st.combat.skill_levels[&merc][&1], 3);
        assert_eq!(unit.queue.len(), 14);
        assert_eq!(unit.queue[0], QueuedMsg::MercStat { stat: 12, value: 2 });
        assert_eq!(unit.queue[6], QueuedMsg::MercStat { stat: 13, value: 7680 });
        assert_eq!(unit.queue[7], QueuedMsg::MercStat { stat: 30, value: 23040 });
        assert_eq!(area.st.ai.sounds[&merc], (0x5B, Some(OWNER)));
        assert!(area.st.combat.sorc.unit_events[&merc].is_empty());
        let saved = area.merc_save_data(0).unwrap();
        let reload = SavedHireling {
            seed: saved.seed, name_index: saved.name_index, hireling_id: saved.hireling_id,
            experience: saved.experience, dead: saved.dead,
        };
        assert_eq!(area.plan_hireling(&reload, 0).unwrap().level, Some(2));
    }

    #[test]
    fn hireling_eligibility_uses_pre_kill_levels_and_live_pet_record() {
        let (mut area, merc) = award_area(7680);
        area.st.units[0].set(stat::EXPERIENCE, 1990);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 10);
        area.with_ctx(|ctx| ctx.kill_experience(OWNER, VICTIM));
        assert_eq!(area.st.units[0].stat(stat::LEVEL), 3);
        assert_eq!(area.merc_save_data(0).unwrap().experience, 7680);
        area.st.combat.direct.clear();
        area.st.combat.summon.merc_dying.insert(merc);
        area.with_ctx(|ctx| ctx.kill_experience(OWNER, VICTIM));
        area.st.combat.summon.merc_dying.remove(&merc);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 2);
        area.with_ctx(|ctx| ctx.kill_experience(OWNER, VICTIM));
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 10);
        area.st.combat.merc.pet_data.remove(&(OWNER, MERC_GUID));
        area.with_ctx(|ctx| ctx.kill_experience(OWNER, VICTIM));
        assert_eq!(area.st.units[merc as usize].stat(stat::EXPERIENCE), 7680);
        assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), 2022);
        assert!(area.st.combat.direct.is_empty());
    }

    #[test]
    fn maximum_hireling_level_stops_gains_even_below_owner() {
        let (mut area, merc) = award_area(23040);
        area.st.units[0].set(stat::LEVEL, 4);
        area.st.units[0].set(stat::EXPERIENCE, 3000);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 10);
        area.with_ctx(|ctx| ctx.kill_experience(merc, VICTIM));
        assert_eq!(area.merc_save_data(0).unwrap().experience, 23040);
        assert!(area.st.combat.direct.is_empty());
    }

    #[test]
    fn victim_experience_state_overrides_hireling_kill_credit() {
        use crate::monster::states::{StatList, flag};

        let (mut area, merc) = award_area(1280);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 10);
        area.st.rules.states.flags[5] = 1 << flag::EXP;
        for (unit, caster) in [(merc, OWNER), (VICTIM, OTHER)] {
            let caster = &area.st.units[caster as usize];
            let mut list = StatList::new(0x800, 0, caster.kind, caster.guid);
            list.state = 5;
            let states = &mut area.st.units[unit as usize].states;
            states.set(&area.st.rules.states, 5, true);
            states.attach(list);
        }
        area.with_ctx(|ctx| ctx.kill_experience(merc, VICTIM));
        assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), 1000);
        assert_eq!(area.st.units[1].stat(stat::EXPERIENCE), 1010);
        assert_eq!(area.merc_save_data(0).unwrap().experience, 1280);
        assert!(area.st.combat.direct.is_empty());
    }

    #[test]
    fn departed_experience_state_owner_gets_no_kill_credit_or_party_update() {
        let (mut area, merc) = award_area(1280);
        area.st.units[VICTIM as usize].set(stat::EXPERIENCE, 10);
        // The award would level the caster and notify the remaining player.
        area.st.units[OTHER as usize].set(stat::EXPERIENCE, 1999);
        area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
        area.st.rules.states.flags[5] = 1 << crate::monster::states::flag::EXP;
        area.timed_state(OTHER, VICTIM, 5, 50);
        assert_eq!(area.with_ctx(|ctx| ctx.kill_experience_owner(merc, VICTIM)), Some(OTHER));

        area.remove_player(1);
        area.with_ctx(|ctx| ctx.kill_experience(merc, VICTIM));
        assert_eq!(area.st.units[OTHER as usize].stat(stat::EXPERIENCE), 1999);
        assert_eq!(area.st.units[OWNER as usize].stat(stat::EXPERIENCE), 1000);
        assert_eq!(area.merc_save_data(0).unwrap().experience, 1280);
        assert!(area.st.combat.direct.is_empty());
    }

    fn test_start() -> PopulationStart {
        PopulationStart {
            game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
            region_seed: 0x13579bdf,
            control_draw: 0x0badf00d,
            guids: [41, 17, 3],
        }
    }

    fn installed() -> DataSource {
        let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        DataSource::open_legacy(&root, true).expect("open installed archives")
    }

    /// Check placement near the NPC, transfer of living and dead hirelings across acts, visibility
    /// after resurrection and potion use for living hirelings.
    #[test]
    #[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
    fn hireling_spawn_ring_cross_act_resurrect_and_belt_drink_rules() {
        let mut archives = installed();
        let (source1, stage1) = WorldSource::generate(&mut archives, COMMITTED_MAP_SEED).unwrap();
        let mut world1 = World::new(&source1, stage1, test_start(), TEST_GAME).unwrap();
        let mut map1 = world1.map.take().unwrap();
        let town_room1 = source1.start.room;
        let town_pt1 = source1.start.subtile;
        world1.swap_active(&mut map1, None, Some(town_room1)).unwrap();
        world1.init_new_rooms(&mut map1).unwrap();

        let loot_data = Arc::new(LootData::load(&mut archives).unwrap());
        let strings = archives.load_strings().unwrap();
        let npc_tables = crate::npc::NpcTables::load(&mut archives, &loot_data.tables, &strings).unwrap();
        let merc_tables = Arc::new(
            crate::monster::live::combat::merc_load::HirelingTables::load(&mut archives, &strings).unwrap(),
        );

        let mut game = Game::default();
        game.clients.push(Client {
            client_no: 1,
            guid: 1,
            class: 3,
            char_name: b"MercTester".to_vec(),
            level: 24,
            party_id: 0xFFFF,
            unit: Some(PlayerVitals {
                hitpoints: 200 << 8,
                max_life: 200 << 8,
                mana: 100 << 8,
                max_mana: 100 << 8,
                stamina: 100 << 8,
                max_stamina: 100 << 8,
                position: (town_pt1[0] as u32, town_pt1[1] as u32),
                last_sent_hp_pct: 0x80,
                ..PlayerVitals::default()
            }),
            room: Some(town_room1 as u32),
            ..Client::default()
        });

        let (rules1, classes1) = world1.roster_rules().unwrap();
        let spec = PlayerSpec {
            client: 0,
            strength: 60,
            dexterity: 40,
            armor_class: 10,
            tohit: 10,
            tohit_factor: 20,
            seed: (11, 22),
            vitality: 40,
            energy: 20,
            stats: &[],
        };
        let kashya_pos = (town_pt1[0] + 3, town_pt1[1]);
        let kashya_spec = SpawnSpec {
            guid: 500,
            x: kashya_pos.0,
            y: kashya_pos.1,
            room: town_room1 as u32,
            seed: (0x1111, 0x2222),
            class: Some(0x96),
            creation_level: None,
        };
        let mut area = Area::with_map(rules1, classes1, &game, &[spec], &[kashya_spec], world1.region(), map1);
        area.st.combat.rules = Some((*world1.combat).clone());
        area.st.loot = Some(Loot::new(Arc::clone(&loot_data), 1));
        area.st.combat.merc.tables = Some(merc_tables);
        world1.push_rooms(&mut area);

        let kashya_view = NpcView {
            guid: 500,
            class: 0x96,
            pos: kashya_pos,
            room: Some(town_room1 as u32),
            interacts: true,
            has_ai: true,
        };

        // 1. Hire a Rogue Scout (Act I) at Kashya: ring search spawns near Kashya in a valid room.
        let roll = crate::npc::rolls::roll_merc_stats(&npc_tables.hirelings, true, 24, 0x1234_5678, 0, 0).unwrap();
        let row = &npc_tables.hirelings[roll.row];
        let hire = Hire {
            class_id: row.class,
            hireling_id: roll.id,
            name_id: row.name_first,
            seed: 0x1234_5678,
            level: roll.level,
            experience: roll.experience,
            skills_count: npc_tables.skills.len() as i32,
        };
        let position = area.paid_merc_position(0, &kashya_view, hire.class_id).expect("space for hireling");
        let merc_guid = area.finish_merc_hire(0, &hire, 777, (0xaaaa, 0xbbbb), position).expect("hire succeeds");
        assert_eq!(merc_guid, 777);
        let merc_idx = area
            .st
            .units
            .iter()
            .position(|u| u.kind == crate::monster::live::UNIT_MONSTER && u.guid == merc_guid)
            .expect("hired merc unit");
        let merc_uid = area.st.units[merc_idx].id;
        let merc_pos = area.st.units[merc_idx].pos;
        let dx = (merc_pos.0 - kashya_pos.0).abs();
        let dy = (merc_pos.1 - kashya_pos.1).abs();
        assert!(
            dx <= 14 && dy <= 14 && merc_pos != kashya_pos,
            "expected ring spawn near Kashya {kashya_pos:?}, got {merc_pos:?}"
        );
        assert!(area.st.units[merc_idx].room.is_some());

        // Give the player two hp1 belt potions to test shift-drink on alive vs dead merc.
        let (hp1_a, hp1_b) = {
            let loot = area.st.loot.as_mut().unwrap();
            let class_id = loot_data.tables.class_from_code(u32::from_le_bytes(*b"hp1 ")).unwrap();
            let mut make_pot = |slot: i32| {
                let ctx = generate::drop_context(class_id, 2, -1, 0, -1, 1, (slot, 0), true, 0);
                let mut item = generate::create_item_instance(&loot_data.tables, &mut loot.rng, &ctx).unwrap();
                item.mode = item_mode::BELT;
                item.pos = (slot, 0);
                let guid = item.guid;
                loot.inventory(0).items.push(item);
                guid
            };
            (make_pot(0), make_pot(1))
        };

        // A damaged hireling receives healing state 100 from the first potion.
        let max_hp = area.st.units[merc_idx].stat(6);
        area.st.units[merc_idx].set(6, max_hp / 2);
        let used = belt_use::use_belt_in_area(&mut area.st, &mut game, 0, hp1_a, true, true, None).unwrap();
        assert_eq!(used.merc, Some(merc_uid), "shift-drink targets living merc");
        assert!(
            area.st.units[merc_idx].states.get(100),
            "living merc gains STATE_HEALTHPOT"
        );

        // With a dead hireling the second potion falls back to the player.
        area.st.combat.summon.merc_dying.insert(merc_uid);
        area.st.units[merc_idx].set(6, 0);
        let used_dead = belt_use::use_belt_in_area(&mut area.st, &mut game, 0, hp1_b, true, true, None).unwrap();
        assert_eq!(used_dead.merc, None, "shift-drink ignores dead merc");
        assert_eq!(area.st.units[merc_idx].stat(6), 0, "dead merc HP stays 0");

        // 3. Change act to Act II (Lut Gholein) while the hireling is dead:
        //    hireling survives change_act, stays dead & unlinked, and resurrects cleanly in Act II!
        let (source2, stage2) = WorldSource::generate_act2(&mut archives, COMMITTED_MAP_SEED).unwrap();
        let mut world2 = World::new(&source2, stage2, test_start(), TEST_GAME).unwrap();
        let mut map2 = world2.map.take().unwrap();
        let town_room2 = source2.start.room;
        let town_pt2 = source2.start.subtile;
        world2.swap_active(&mut map2, None, Some(town_room2)).unwrap();
        world2.init_new_rooms(&mut map2).unwrap();
        let (rules2, classes2) = world2.roster_rules().unwrap();

        area.change_act(
            rules2,
            classes2,
            world2.region(),
            map2,
            (*world2.combat).clone(),
            &[(0, (town_pt2[0], town_pt2[1]), town_room2 as u32)],
        );

        assert!(!area.st.combat.summon.freed.contains(&merc_uid), "dead hireling preserved across act change");
        assert!(area.st.combat.summon.merc_dying.contains(&merc_uid));
        assert_eq!(area.st.units[merc_idx].room, None);

        // The dead hireling has a stale defense bonus, a worn cap and disabled armor.
        let loot = area.st.loot.as_mut().unwrap();
        let mut equipment = crate::item::pickup::Inventory::default();
        for (code, slot, defense, flags) in [(*b"cap ", 1, 5, 0), (*b"qui ", 3, 10, generate::flag::DISABLED)] {
            let class_id = loot_data.tables.class_from_code(u32::from_le_bytes(code)).unwrap();
            let ctx = generate::drop_context(class_id, 2, -1, 0, -1, 1, (0, 0), true, 0);
            let mut item = generate::create_item_instance(&loot_data.tables, &mut loot.rng, &ctx).unwrap();
            item.mode = item_mode::EQUIPMENT;
            item.body_loc = slot;
            item.flags = generate::flag::IDENTIFIED | flags;
            item.set(generate::stat::ARMORCLASS, defense);
            equipment.items.push(item);
        }
        loot.hirelings.push(crate::item::hireling::HirelingInventory { guid: merc_guid, owner_client: 0, inventory: equipment });
        let merc = &mut area.st.units[merc_idx];
        let base_defense = merc.base_stats().get(&generate::stat::ARMORCLASS).copied().unwrap_or(0);
        let defense = merc.stat(generate::stat::ARMORCLASS) + 5;
        merc.item_stats.insert(generate::stat::ARMORCLASS << 16, 99);
        let queued = merc.queue.len();

        // Resurrect in Act II: links into town_room2, clears revealed, restores full HP.
        area.st.units[merc_idx].revealed.push(0);
        let res = area
            .resurrect_merc(None, 0, merc_guid)
            .expect("cross-act resurrect succeeds");
        assert_eq!(res, merc_guid);
        let u = &area.st.units[merc_idx];
        assert!(!area.st.combat.summon.merc_dying.contains(&merc_uid));
        assert_eq!(u.room, Some(town_room2 as u32));
        assert!(u.revealed.is_empty(), "resurrect clears revealed so fresh 0xAC is sent");
        assert!(u.stat(6) > 0 && u.stat(6) == u.stat(7), "resurrect restores full HP");
        assert_eq!(u.stat(generate::stat::ARMORCLASS), defense);
        let updates: Vec<_> = u.queue[queued..]
            .iter()
            .filter_map(|msg| match msg {
                QueuedMsg::MercStat { stat: 0x1F, value } => Some(*value),
                _ => None,
            })
            .collect();
        assert_eq!(updates, [base_defense as u32]);

        // 4. Change act again (to Act V Harrogath) while the hireling is ALIVE:
        //    hireling is preserved and relocated to the owner's position in Harrogath.
        let (source5, stage5) = WorldSource::generate_act5(&mut archives, COMMITTED_MAP_SEED).unwrap();
        let mut world5 = World::new(&source5, stage5, test_start(), TEST_GAME).unwrap();
        let mut map5 = world5.map.take().unwrap();
        let town_room5 = source5.start.room;
        let town_pt5 = source5.start.subtile;
        world5.swap_active(&mut map5, None, Some(town_room5)).unwrap();
        world5.init_new_rooms(&mut map5).unwrap();
        let (rules5, classes5) = world5.roster_rules().unwrap();

        area.change_act(
            rules5,
            classes5,
            world5.region(),
            map5,
            (*world5.combat).clone(),
            &[(0, (town_pt5[0], town_pt5[1]), town_room5 as u32)],
        );

        let u5 = &area.st.units[merc_idx];
        assert!(
            !area.st.combat.summon.freed.contains(&merc_uid) && !area.st.combat.summon.merc_dying.contains(&merc_uid),
            "living hireling preserved across act change"
        );
        assert_eq!(u5.room, Some(town_room5 as u32), "living hireling relocated into new act town");
        assert_eq!(u5.pos, (town_pt5[0], town_pt5[1]));
    }
}
