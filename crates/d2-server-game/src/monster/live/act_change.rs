//! Act changes and lazy registration of multiple acts in [`Area`].
//!
//! In concurrent multi-act hosting, [`Area::register_act_map`] appends a lazily-initialized act's
//! collision map, monster classes and monster region alongside the existing acts, and
//! [`Area::warp_player_to_act`] moves the traveler. The host moves eligible followers separately
//! after switching the client's rooms and updating the player's visibility.

use super::{Area, MonsterRegion, PLAYER_FOOTPRINT, Rules, TimerFamily, UNIT_MONSTER, UNIT_PLAYER, UnitId, inactive::UNIT_FREED};
use super::combat::CombatRules;
use crate::path::CollisionMap;

impl Area {
    /// Register the act's collision map, class rules and monster region on demand. Return its global
    /// room offset in `self.st.map`.
    pub(crate) fn register_act_map(
        &mut self,
        act: u8,
        rules: Rules,
        classes: Vec<Rules>,
        regions: Vec<(i32, MonsterRegion)>,
        map: CollisionMap,
    ) -> usize {
        let room_base = self.st.map.append_act(act, map);
        self.add_class_if_missing(rules);
        for class in classes {
            self.add_class_if_missing(class);
        }
        self.set_level_regions(regions);
        room_base
    }

    /// Install monster regions by level ID.
    pub(crate) fn set_level_regions(&mut self, regions: impl IntoIterator<Item = (i32, MonsterRegion)>) {
        self.st.level_regions.extend(regions);
    }

    /// Classic dismisses pets before the move. Both editions drop active disguises, including
    /// any attached stat bonuses, while the player is still in the old act.
    fn prepare_act_travel(&mut self, player: UnitId) {
        self.with_ctx(|ctx| {
            if !ctx.st.rules.expansion {
                ctx.free_all_pets_by_type(player);
            }
            let Some(rules) = ctx.st.combat.rules.as_ref() else { return };
            for state in rules.druid.transforms.clone() {
                if !ctx.u(player).state(state) {
                    continue;
                }
                if let Some(index) = ctx.u(player).states.by_state(state) {
                    ctx.remove_stat_list(player, index);
                }
                ctx.set_state(player, state, false);
            }
        });
    }

    /// Move one player to the global destination room. Preserve
    /// other players, loot and quest sessions.
    pub(crate) fn warp_player_to_act(&mut self, client: usize, x: i32, y: i32, new_room: u32) {
        let Some(id) = self.st.units.iter().position(|unit| unit.kind == UNIT_PLAYER && unit.client == Some(client)) else {
            return;
        };
        let player_unit_id = id as UnitId;
        self.prepare_act_travel(player_unit_id);
        let (old_x, old_y) = self.st.units[id].pos;
        let old_room = self.st.units[id].room.map(|r| r as usize);
        let old_map_room = self.st.map.room_at_near(old_room, old_x, old_y);
        PLAYER_FOOTPRINT.remove(&mut self.st.map, old_map_room, old_x, old_y);
        // Act travel detaches the player before placing them. With no source room,
        // the second move leaves the landing free for another traveler.
        self.st.units[id].pos = (x, y);
        self.st.units[id].room = Some(new_room);
        self.st.units[id].revealed.clear();

        // Travel replaces pending approaches. An open NPC dialogue belongs to the
        // player and the NPC, and normally closes before the travel request.
        self.st.pending_interacts.remove(&client);
        if let Some(loot) = self.st.loot.as_mut() {
            loot.walks.retain(|walk| walk.client != client);
            loot.walk_requests.retain(|req| req.client != client);
            if let Some(inventory) = loot.inventories.iter_mut().find(|inv| inv.client == client)
                && inventory.interact.is_some_and(|(kind, _)| !matches!(u32::from(kind), UNIT_PLAYER | UNIT_MONSTER))
            {
                inventory.interact = None;
            }
        }

        // Clear stale AI targets pointing at the departing player from monsters in the old act.
        for unit in &mut self.st.units {
            if unit.kind != UNIT_MONSTER || unit.kind == UNIT_FREED {
                continue;
            }
            if unit.target == Some(player_unit_id) {
                unit.target = None;
            }
        }
    }

    /// Replace the act's map, regions and rules and remove its ground and inactive items. Keep
    /// players, corpses, travelling pets and dead hirelings awaiting resurrection.
    /// Return the number of freed units.
    #[allow(dead_code)]
    pub(crate) fn change_act(
        &mut self,
        rules: Rules,
        mut classes: Vec<Rules>,
        region: MonsterRegion,
        map: CollisionMap,
        combat: CombatRules,
        players: &[(usize, (i32, i32), u32)],
    ) -> usize {
        // Resolve dismissals while the old paths still exist. Defer placement until the map swap.
        let mut kept_pets = Vec::new();
        for &(client, pos, room) in players {
            let Some(owner) = self
                .st
                .units
                .iter()
                .find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))
                .map(|u| u.id)
            else {
                continue;
            };
            self.prepare_act_travel(owner);
            self.with_ctx(|ctx| {
                ctx.manage_pets_for_travel(owner, pos, |_, pet| kept_pets.push((pet, Some((pos, room)))));
                if let Some(merc) = ctx.hireling_of(owner, true)
                    && ctx.st.combat.summon.merc_dying.contains(&merc)
                {
                    kept_pets.push((merc, None));
                }
            });
        }
        // Preserve monster class rules for surviving pets absent from the new act.
        for &(pet, _) in &kept_pets {
            let class_id = self.st.units[pet as usize].class_id;
            if rules.class.id != class_id && !classes.iter().any(|r| r.class.id == class_id) {
                if self.st.rules.class.id == class_id {
                    classes.push(self.st.rules.clone());
                } else if let Some(existing) = self.st.classes.iter().find(|r| r.class.id == class_id) {
                    classes.push(existing.clone());
                }
            }
        }
        let old: Vec<u32> = self
            .st
            .units
            .iter()
            .filter(|unit| {
                unit.kind != UNIT_PLAYER
                    && unit.kind != UNIT_FREED
                    && !kept_pets.iter().any(|&(pet, _)| pet == unit.id)
            })
            .map(|unit| unit.id)
            .collect();
        for &id in &old {
            self.free_server_unit(id);
        }
        // Detach surviving pets from the old act's collision map, timers, and reveal lists.
        for &(pet, _) in &kept_pets {
            if let Some(path) = self.st.units[pet as usize].path.dynamic.as_mut() {
                path.remove_unit_collision(&mut self.st.map);
                path.room = None;
                path.room_next = None;
            }
            for kind in 0..15 {
                self.timers.cancel(TimerFamily::Monster, &pet, kind, 0);
            }
            let u = &mut self.st.units[pet as usize];
            u.room = None;
            u.revealed.clear();
        }
        self.st.map = map;
        self.st.rules = rules;
        self.st.classes = classes;
        self.st.region = region;
        self.st.combat.rules = Some(combat);
        self.st.relocated.clear();
        self.st.pending_interacts.clear();
        if let Some(loot) = self.st.loot.as_mut() {
            loot.items.clear();
            loot.inactive_items.clear();
            loot.walks.clear();
            loot.walk_requests.clear();
            for inventory in &mut loot.inventories {
                if inventory.interact.is_some_and(|(kind, _)| u32::from(kind) != UNIT_PLAYER) {
                    inventory.interact = None;
                }
            }
        }
        if let Some(quests) = self.quests_mut() {
            quests.sessions.clear();
            quests.moved_sessions.clear();
            quests.trade_sessions.clear();
        }
        for &(client, (x, y), room) in players {
            let Some(unit) = self.st.units.iter_mut().find(|unit| unit.kind == UNIT_PLAYER && unit.client == Some(client)) else { continue };
            unit.pos = (x, y);
            unit.room = Some(room);
            unit.revealed.clear();
            let map_room = self.st.map.room_at(x, y);
            PLAYER_FOOTPRINT.add(&mut self.st.map, map_room, x, y);
        }
        for (pet, destination) in kept_pets {
            if let Some((pos, room)) = destination {
                self.with_ctx(|ctx| ctx.teleport_pet_to_room(pet, pos, room));
            }
        }
        old.len()
    }
}
