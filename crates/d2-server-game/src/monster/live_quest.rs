//! Connect kills, NPC interactions, item changes and timers to area quests.
//!
//! The quest control sits in [`State::quests`]; its packets join the area's direct sends
//! (`combat::flush_direct`), so they leave in the frame's direct-send order.


use crate::egress::frame::Game;
use crate::item::walk::{InteractionMove, WalkRequest};

use super::combat::{pmode, summon::montype};
use super::{Area, Ctx, State, UNIT_MONSTER, UNIT_PLAYER, UnitId, ai_view::collision_distance, distance_between, room_level, size_x};
use crate::item::{generate, ground::{BodyPickup, QuestItemEvent}};
use crate::quest::{Quests, Request, Seeds, Spawn, Target, UnitRef, a5q5, hooks, unit as qunit};
use crate::seed::Seed;

/// Party credit checks the current player interaction, including a pending trade invitation.
/// A departed player's unit can still be present without a client.
pub(crate) fn sync_quest_trades(quests: &mut Quests, loot: Option<&crate::item::ground::Loot>, units: &[super::Unit]) {
    for player in quests.players.iter_mut().filter(|p| !p.left) {
        player.trading = loot
            .and_then(|loot| loot.inventories.iter().find(|inv| inv.client == player.client))
            .and_then(|inv| inv.interact)
            .is_some_and(|(kind, guid)| {
                u32::from(kind) == UNIT_PLAYER && units.iter().any(|u| u.kind == UNIT_PLAYER && u.guid == guid && u.client.is_some())
            });
    }
}

/// Refresh each live player's quest-visible item list from the live inventory.
pub(crate) fn sync_quest_items(st: &mut State) {
    let (Some(quests), Some(loot)) = (st.quests.as_deref_mut(), st.loot.as_ref()) else { return };
    refresh_quest_items(quests, loot, st.rules.difficulty);
}

fn refresh_quest_items(quests: &mut Quests, loot: &crate::item::ground::Loot, difficulty: u8) {
    for player in quests.players.iter_mut().filter(|p| !p.left) {
        if let Some(inv) = loot.inventories.iter().find(|inv| inv.client == player.client) {
            player.items = crate::world::act45_live::live_quest_items(&loot.data.tables, inv, difficulty);
        }
    }
}

impl Seeds for State {
    fn collides(&mut self, unit: UnitRef, x: i32, y: i32, mask: u32) -> bool {
        self.units
            .iter()
            .find(|u| u.kind == u32::from(unit.unit_type) && u.guid == unit.guid)
            .is_some_and(|u| super::ai_view::collides_to(self, u, x, y, mask))
    }

    fn player_seed(&mut self, client: usize) -> Option<&mut Seed> {
        self.units.iter_mut().find(|unit| unit.kind == UNIT_PLAYER && unit.client == Some(client)).map(|unit| &mut unit.seed)
    }

    fn is_boss(&mut self, unit: UnitRef) -> bool {
        self.boss_drop_level(unit).is_some()
    }

    fn boss_drop_level(&mut self, unit: UnitRef) -> Option<i32> {
        if unit.unit_type != qunit::MONSTER {
            return None;
        }
        let u = self.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == unit.guid)?;
        let flags = self.combat.summon.mon_type.get(&u.id).copied().unwrap_or(0);
        let boss = flags & (montype::SUPERUNIQUE | montype::CHAMPION | montype::UNIQUE) != 0
            || self.class_rules(u.id).class.flag(super::flag::BOSS);
        boss.then(|| u.stat(super::stat::LEVEL).max(1))
    }

    fn player_alive(&mut self, client: usize) -> bool {
        self.units
            .iter()
            .find(|u| u.kind == UNIT_PLAYER && u.client == Some(client))
            .is_some_and(|u| !matches!(u.mode, pmode::DEATH | pmode::DEAD))
    }

    fn drop_sound(&mut self, code: u32) -> u16 {
        let Some(loot) = self.loot.as_ref() else { return 0 };
        let Some(class_id) = loot.data.tables.class_from_code(code) else { return 0 };
        loot.data.tables.item(class_id).map_or(0, |row| row.drop_sound())
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        let Spawn::ItemDrop { at, code, level, quality } = spawn else {
            return None;
        };
        let source = self.units.iter().find(|u| u.kind == u32::from(at.unit_type) && u.guid == at.guid)?;
        let (pos, room) = (source.pos, source.room?);
        let expansion = self.rules.expansion;
        let difficulty = self.rules.difficulty;
        // A quest drop without an explicit level uses the slain monster's current level.
        let ilvl = if *level <= 0 && source.kind == UNIT_MONSTER {
            source.stat(super::stat::LEVEL).max(1)
        } else {
            (*level).max(1)
        };
        let mut loot = self.loot.take()?;
        let Some(class_id) = loot.data.tables.class_from_code(*code) else {
            self.loot = Some(loot);
            return None;
        };
        // Find an open drop spot before creating the item.
        let Some((room, drop_pos)) = loot.find_best_spot(&self.map, Some(room), pos) else {
            self.loot = Some(loot);
            return None;
        };
        let q = i32::from(*quality).max(crate::item::drop::quality::NORMAL);
        let ctx = generate::drop_context(class_id, q, -1, 0, -1, ilvl, drop_pos, expansion, difficulty);
        let item = loot.generate_ground_item(&ctx);
        let target = item.map(|item| {
            let guid = item.guid;
            loot.put_treasure(&mut self.map, item, room);
            Target {
                guid,
                class: class_id,
                unit_type: qunit::ITEM,
                mode: 3,
                room: Some(room),
                x: drop_pos.0,
                y: drop_pos.1,
            }
        });
        self.loot = Some(loot);
        target
    }

    fn monsters_near(
        &mut self,
        rooms_of: crate::quest::UnitRef,
        class: i32,
        near: crate::quest::UnitRef,
        max_distance: i32,
        modes: crate::quest::ModeFilter,
    ) -> Vec<Target> {
        let Some(base_room) = self
            .units
            .iter()
            .find(|u| u.kind == u32::from(rooms_of.unit_type) && u.guid == rooms_of.guid)
            .and_then(|u| u.room)
        else {
            return Vec::new();
        };
        let Some(origin) = self
            .units
            .iter()
            .find(|u| u.kind == u32::from(near.unit_type) && u.guid == near.guid)
        else {
            return Vec::new();
        };
        let origin_size = size_x(self, origin);
        // Kill callbacks temporarily take the quest control out of the area. The live room
        // still has its neighbors, including the room itself.
        let adjacent = self.ai.rooms.get(&base_room).map(|r| &r.near)
            .or_else(|| self.quests.as_ref()?.adjacent_rooms.get(&base_room));
        self.units
            .iter()
            .filter(|u| {
                u.kind == UNIT_MONSTER
                    && u.class_id == class
                    && u.room.is_some_and(|r| adjacent.is_none_or(|adj| adj.contains(&r)))
                    && match modes {
                        crate::quest::ModeFilter::Only(want) => u.mode as u8 == want,
                        crate::quest::ModeFilter::Except(a, b) => u.mode as u8 != a && u.mode as u8 != b,
                    }
                    && collision_distance(u.pos, size_x(self, u), origin.pos, origin_size) < max_distance
            })
            .map(|u| Target {
                guid: u.guid,
                class: u.class_id,
                unit_type: crate::quest::unit::MONSTER,
                room: u.room,
                mode: u.mode as u8,
                x: u.pos.0,
                y: u.pos.1,
            })
            .collect()
    }
}

impl State {
    /// Run `f` on the quest control (taken out of the state for the call); its packets join
    /// the direct sends. `None` without quests.
    pub(crate) fn with_quests<R>(&mut self, f: impl FnOnce(&mut Quests, &mut State) -> R) -> Option<R> {
        let mut quests = self.quests.take()?;
        let result = f(&mut quests, self);
        self.combat.direct.extend(quests.drain());
        self.quests = Some(quests);
        Some(result)
    }

    pub(super) fn quest_target(&self, unit: UnitId) -> Target {
        let unit = &self.units[unit as usize];
        Target {
            guid: unit.guid,
            class: unit.class_id,
            unit_type: if unit.kind == UNIT_PLAYER { 0 } else { 1 },
            mode: unit.mode as u8,
            room: unit.room,
            x: unit.pos.0,
            y: unit.pos.1,
        }
    }

    fn quest_player(&self, quests: &Quests, unit: UnitId) -> Option<usize> {
        let u = &self.units[unit as usize];
        if u.kind == UNIT_PLAYER {
            return quests.player_by_client(u.client?);
        }
        // Credit minion, pet and hireling kills to their player owner.
        if u.kind == UNIT_MONSTER
            && let Some(ai) = u.ai.as_ref()
            && ai.ai.owner_ex_type == UNIT_PLAYER
        {
            let owner_guid = ai.ai.owner_ex_guid;
            let owner = self.units.iter().find(|p| p.kind == UNIT_PLAYER && p.guid == owner_guid)?;
            return quests.player_by_client(owner.client?);
        }
        None
    }

    /// Resolve the superunique's quest index from `SuperUniques.txt`.
    fn super_unique_hc_idx(&self, victim: UnitId) -> Option<i32> {
        let flags = self.combat.summon.mon_type.get(&victim).copied().unwrap_or(0);
        if flags & montype::SUPERUNIQUE == 0 {
            return None;
        }
        let boss_no = self.combat.monskill.boss_no.get(&victim).copied()?;
        if boss_no < 0 {
            return None;
        }
        let row = boss_no as usize;
        self.ai
            .super_unique_hc_idx
            .get(row)
            .copied()
            .or_else(|| self.ai.super_unique_hardcoded.iter().position(|&r| r == i32::from(boss_no)).map(|hc| hc as i32))
    }
}

/// Count hostile kills only when the victim counted toward its level's population.
pub(super) fn count_kill(st: &mut State, victim: UnitId, alignment: i32) {
    if alignment != 0 || st.units[victim as usize].summoner {
        return;
    }
    let (level, room) = (st.units[victim as usize].level, st.units[victim as usize].room);
    st.with_quests(|quests, _| {
        if let Some(level) = level.or_else(|| room.and_then(|room| quests.room_levels.get(&room).copied())) {
            quests.count_kill(level);
        }
    });
}

/// Resurrection decrements the level kill count with unsigned wraparound.
pub(crate) fn uncount_kill(st: &mut State, unit: UnitId, alignment: i32) {
    if alignment != 0 || st.units[unit as usize].summoner {
        return;
    }
    let (level, room) = (st.units[unit as usize].level, st.units[unit as usize].room);
    st.with_quests(|quests, _| {
        if let Some(level) = level.or_else(|| room.and_then(|room| quests.room_levels.get(&room).copied())) {
            let region = quests.regions.entry(level).or_default();
            region.kill = region.kill.wrapping_sub(1);
        }
    });
}

/// Resolve explicit alignment before Conversion and the class default.
pub(crate) fn alignment(st: &State, unit: UnitId) -> i32 {
    match st.combat.summon.alignment.get(&unit) {
        Some(&a) => a,
        None => st.combat.pal.alignment.get(&unit).copied().unwrap_or_else(|| i32::from(st.class_rules(unit).class.align)),
    }
}

fn can_turn_hostile(st: &State, unit: UnitId) -> bool {
    matches!(st.units[unit as usize].class_id, 0x15F..=0x161)
        || !st.combat.summon.has_flag(unit, super::combat::summon::uflag::ISREVIVE)
}

/// Reject hostile alignment for revived units before changing either the override or its stat.
pub(crate) fn set_alignment(st: &mut State, unit: UnitId, value: i32, count: bool) -> bool {
    if value == 0 && !can_turn_hostile(st, unit) {
        return false;
    }
    let previous = alignment(st, unit);
    st.combat.summon.alignment.insert(unit, value);
    alignment_changed(st, unit, previous, count);
    true
}

/// Conversion uses a separate override while the monster belongs to its caster.
pub(crate) fn set_conversion(st: &mut State, unit: UnitId, active: bool, count: bool) {
    let previous = alignment(st, unit);
    if active {
        // A prior return to hostile (for example curse expiry) must not mask conversion.
        st.combat.summon.alignment.remove(&unit);
        st.combat.pal.alignment.insert(unit, 1);
    } else if can_turn_hostile(st, unit) {
        st.combat.pal.alignment.remove(&unit);
    } else {
        return;
    }
    alignment_changed(st, unit, previous, count);
}

fn alignment_changed(st: &mut State, unit: UnitId, previous: i32, count: bool) {
    let current = alignment(st, unit);
    let u = &st.units[unit as usize];
    if u.kind != UNIT_MONSTER || previous == current {
        return;
    }
    if count && !u.summoner && !super::combat::summon::check_for_mode_zero_death(st, unit) {
        shift_alignment_spawn(st, unit, previous, current);
    }
    let u = &st.units[unit as usize];
    if u.room.is_some() && !u.dead() {
        super::refresh_monster_collision(st, unit);
    }
}

/// Live units use 1 for friendly and 2 for neutral. The alignment stat and inactive
/// records use the reverse encoding, so the same swap works in both directions.
pub(super) fn swap_alignment_encoding(value: i32) -> i32 {
    match value {
        1 => 2,
        2 => 1,
        other => other,
    }
}

fn shift_alignment_spawn(st: &mut State, unit: UnitId, previous: i32, current: i32) {
    let u = &st.units[unit as usize];
    let previous = swap_alignment_encoding(previous);
    let current = swap_alignment_encoding(current);
    let (level, room) = (u.level, u.room);
    st.with_quests(|quests, st| {
        let Some(level) = level.or_else(|| room.and_then(|room| quests.room_levels.get(&room).copied())) else { return };
        let quest = st.combat.rules.as_ref().and_then(|r| r.sorc.level_quest.get(level as usize).copied()).is_some_and(|q| q != 0);
        let shift = crate::preset_resources::act1_town::moor_border::room_population::alignment_spawn_shift(quest, previous, current);
        if shift != 0 {
            quests.shift_spawn(level, shift);
        }
    });
}

/// On resurrection, attach the monster to the room level's nonzero quest ID from `Levels.txt` at
/// offset 0x30.
pub(crate) fn attach_to_unit(st: &mut State, unit: UnitId) {
    let Some(room) = st.units[unit as usize].room else { return };
    let Some(level) = st.with_quests(|quests, _| quests.room_levels.get(&room).copied()).flatten() else {
        return;
    };
    attach_to_level(st, unit, level);
}

/// [`attach_to_unit`] with the unit's level already resolved.
pub(super) fn attach_to_level(st: &mut State, unit: UnitId, level: i32) {
    let guid = st.units[unit as usize].guid;
    st.with_quests(|quests, st| {
        if level <= 0 {
            return;
        }
        let quest_id = st
            .combat
            .rules
            .as_ref()
            .and_then(|r| r.sorc.level_quest.get(level as usize).copied())
            .unwrap_or(0);
        if quest_id != 0 {
            quests.attach(guid, quest_id);
        }
    });
}

/// Kill callbacks share the live map and game stream with loot and the timer queue
/// with the Ancients' and Baal's death effects.
impl Seeds for Ctx<'_> {
    fn ancients_experience_now(&mut self, client: usize, amount: u32) -> Option<Vec<(usize, Vec<u8>)>> {
        self.game.as_ref()?;
        let first = self.st.combat.direct.len();
        self.apply_ancients_experience(client, amount);
        // The level-up notices follow the recipient's quest record and precede
        // the next quest's activation. Keep earlier combat sends in place.
        Some(self.st.combat.direct.split_off(first))
    }

    fn attach_sound_now(&mut self, client: usize, sound: u16) -> bool {
        let Some(owner) = self.game.as_deref_mut().and_then(|g| g.clients.get_mut(client)) else { return false };
        let Some(player) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)) else { return false };
        let id = player.id;
        // Replace the previous sound without moving an existing player link.
        owner.event_sound = None;
        self.link_player_for_update(id);
        super::combat::attach_player_sound(self.st, id, sound);
        true
    }

    fn drop_gold_now(&mut self, at: Target, amount: i32) -> bool {
        let (Some(loot), Some(room)) = (&mut self.st.loot, at.room) else { return false };
        loot.spawn_gold_piles(&mut self.st.map, (at.x, at.y), room, self.st.rules.expansion, amount);
        true
    }

    fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
        let Spawn::Missile { class, source, x, y } = *spawn else { return self.st.spawn(spawn) };
        if source.unit_type != qunit::MONSTER {
            return None;
        }
        let owner = self.find_monster(source.guid)?;
        let (guid, room) = match class {
            crate::quest::a5q5::MISSILE_ANCIENT_DEATH_CENTER => (self.launch_quest_missile(owner, class, (x, y))?, None),
            crate::quest::a5q6::MISSILE_BAALFX_CONTROL => {
                let (guid, room) = self.launch_baal_death_effect(owner, (x, y))?;
                (guid, Some(room as u32))
            }
            _ => return None,
        };
        Some(Target { guid, class, unit_type: qunit::MISSILE, room, x, y, ..Target::default() })
    }

    fn player_seed(&mut self, client: usize) -> Option<&mut Seed> {
        self.st.player_seed(client)
    }

    fn is_boss(&mut self, unit: UnitRef) -> bool {
        self.st.is_boss(unit)
    }

    fn boss_drop_level(&mut self, unit: UnitRef) -> Option<i32> {
        self.st.boss_drop_level(unit)
    }

    fn player_alive(&mut self, client: usize) -> bool {
        self.st.player_alive(client)
    }

    fn drop_sound(&mut self, code: u32) -> u16 {
        self.st.drop_sound(code)
    }

    fn monsters_near(&mut self, rooms_of: UnitRef, class: i32, near: UnitRef, max_distance: i32, modes: crate::quest::ModeFilter) -> Vec<Target> {
        self.st.monsters_near(rooms_of, class, near, max_distance, modes)
    }
}

/// A player can change rooms during the frame. Recount the summit from live room
/// links after the victim enters Death, before any corpse or town relocation.
pub(super) fn on_player_death(st: &mut State, victim: UnitId) {
    let Some(quests) = st.quests.as_ref() else { return };
    let victim = &st.units[victim as usize];
    let (Some(client), Some(room)) = (victim.client, victim.room) else { return };
    let Some(player) = quests.player_by_client(client) else { return };
    if room_level(st, room).or_else(|| quests.room_levels.get(&room).copied()) != Some(a5q5::ARREAT_SUMMIT) {
        return;
    }
    st.with_quests(|quests, st| {
        for p in quests.players.iter_mut().filter(|p| !p.left) {
            let Some(u) = st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(p.client)) else { continue };
            p.room = u.room;
            p.level = u.room.and_then(|r| room_level(st, r).or_else(|| quests.room_levels.get(&r).copied()));
            if let Some(level) = p.level {
                p.client_act = crate::quest::act_of_level(level);
            }
        }
        a5q5::on_player_leaves_summit(quests, player, st);
    });
}

/// After death, dispatch the kill with the attacking player or pet owner when available.
pub(super) fn on_monster_killed(ctx: &mut Ctx<'_>, victim: UnitId, attacker: Option<UnitId>) {
    let Ctx { st, timers, game } = ctx;
    let target = st.quest_target(victim);
    let boss_hc_idx = st
        .super_unique_hc_idx(victim)
        .or_else(|| st.combat.monskill.boss_no.get(&victim).copied().map(i32::from));
    let cleanup = st.with_quests(|quests, st| {
        for p in &mut quests.players {
            if p.left {
                continue;
            }
            if let Some(u) = st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(p.client)) {
                p.x = u.pos.0;
                p.y = u.pos.1;
                // Movement and kill experience can both change eligibility after the
                // frame's quest snapshot, including for a party member in another area.
                p.char_level = u.stat(super::stat::LEVEL);
                p.room = u.room;
                p.level = u.room.and_then(|r| quests.room_levels.get(&r).copied());
                if let Some(level) = p.level {
                    p.client_act = crate::quest::act_of_level(level);
                }
            }
        }
        // Kill callbacks inspect live carried items, including recent trades, drops and moves.
        if let Some(loot) = st.loot.as_ref() {
            refresh_quest_items(quests, loot, st.rules.difficulty);
        }
        let killer = attacker.and_then(|unit| st.quest_player(quests, unit));
        // A kill can fall between quest passes. The ending measures real time from
        // the kill itself, even when the next few simulation frames run together.
        quests.tick_ms = st.ai.host_tick();
        let first = quests.requests.len();
        let mut ctx = Ctx { st, timers: *timers, game: game.as_deref_mut() };
        quests.on_monster_killed(target, killer, boss_hc_idx, &mut ctx);
        ctx.attach_quest_sounds(quests, first);

        // A live final seal boss clears the level before the next timer or room update.
        // Restore the quest state and queue its notification before entering Death.
        ctx.game.as_ref()?;
        quests.requests.extract_if(first.., |r| matches!(r, Request::KillLevelMonsters { .. })).next()
    });
    if let Some(Request::KillLevelMonsters { level, except_class }) = cleanup.flatten() {
        let rooms: Vec<_> = ctx.st.ai.room_order.iter().copied().filter(|&room| room_level(ctx.st, room) == Some(level)).collect();
        ctx.kill_level_monsters(rooms, except_class);
    }
}

impl Ctx<'_> {
    /// A stationary NPC's departure and the players' completion sounds share a room update pass.
    pub(super) fn play_quest_sounds(&mut self, play: fn(&mut Quests)) {
        let Ctx { st, timers, game } = self;
        st.with_quests(|quests, st| {
            let first = quests.requests.len();
            play(quests);
            let mut ctx = Ctx { st, timers: *timers, game: game.as_deref_mut() };
            ctx.attach_quest_sounds(quests, first);
        });
    }

    /// Attach only this callback's owner sounds. Leave earlier requests and listeners
    /// without a live player update for the host.
    fn attach_quest_sounds(&mut self, quests: &mut Quests, first: usize) {
        quests.requests.extract_if(first.., |request| {
            let Request::Sound { client, sound, only_self: true } = *request else { return false };
            self.attach_sound_now(client, sound)
        }).for_each(drop);
    }

    /// Cap the reward at one class level. Only grants crossing a threshold replace
    /// LASTEXP and publish the normal level-up attributes.
    pub(crate) fn apply_ancients_experience(&mut self, client: usize, amount: u32) {
        use super::stat;

        let Some(player) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.client == Some(client)).map(|u| u.id) else {
            return;
        };
        let class = self.u(player).class;
        let level = self.u(player).stat(stat::LEVEL);
        let table = &self.st.rules.experience;
        let max_level = table.max_level(class);
        if level >= max_level {
            return;
        }
        let one_level = table.line_level(class, level + 1).wrapping_sub(table.line_level(class, level));
        let mut remaining = if (amount as i32) > (one_level as i32) { one_level } else { amount };
        while remaining > 0 {
            let cur_level = self.u(player).stat(stat::LEVEL);
            if cur_level >= max_level {
                break;
            }
            let threshold = self.st.rules.experience.line_level(class, cur_level);
            let current = self.u(player).stat(stat::EXPERIENCE) as u32;
            let needed = threshold.saturating_sub(current);
            if remaining < needed {
                self.um(player).set(stat::EXPERIENCE, current.wrapping_add(remaining) as i32);
                break;
            }
            self.link_player_for_update(player);
            if needed == 0 {
                self.apply_experience_and_level(player, cur_level, remaining);
                break;
            }
            self.apply_experience_and_level(player, cur_level, needed);
            remaining -= needed;
        }

        // A deferred award can run after this frame's vitals were exported.
        if let Some(c) = self.game.as_deref_mut().and_then(|game| game.clients.get_mut(client)) {
            let u = &mut self.st.units[player as usize];
            let new_level = u.stat(stat::LEVEL);
            c.level = new_level as u16;
            if let Some(vitals) = c.unit.as_mut() {
                vitals.experience = u.stat(stat::EXPERIENCE) as u32;
                if new_level > level {
                    vitals.hitpoints = u.stat(stat::HITPOINTS);
                    super::combat::sync_resource_vitals(u, vitals);
                }
            }
        }
    }

    /// Death can place treasure and cancel pending attacks. Visit rooms in act order and
    /// check each monster when reached, since an earlier death can kill another target.
    pub(crate) fn kill_level_monsters(&mut self, rooms: impl IntoIterator<Item = u32>, except_class: i32) {
        for room in rooms {
            for (_, id) in self.st.room_monster_order(room, |u| u.class_id != except_class) {
                let victim = id as UnitId;
                if !super::combat::summon::check_for_mode_zero_death(self.st, victim) && alignment(self.st, victim) == 0 {
                    // Clearing the Sanctuary changes mode without dealing damage.
                    // A client entering later sees the corpse's remaining life.
                    self.lifecycle_transition(victim, super::ai::init_mode_change(super::mode::DEATH), true);
                }
            }
        }
    }

    pub(crate) fn kill_hostile_level_monsters(&mut self, rooms: impl IntoIterator<Item = u32>, killer: UnitId) -> usize {
        use crate::monster::tables::flag;
        let mut killed = 0usize;
        for room in rooms {
            for (_, id) in self.st.room_monster_order(room, |_| true) {
                let victim = id as UnitId;
                if self.st.combat.summon.freed.contains(&victim)
                    || super::combat::summon::check_for_mode_zero_death(self.st, victim)
                {
                    continue;
                }
                let class = &self.st.class_rules(victim).class;
                if !class.flag(flag::KILLABLE) || class.flag(flag::NPC) {
                    continue;
                }
                if alignment(self.st, victim) != 0 {
                    continue;
                }
                if self.ai_owner(victim).is_some_and(|owner| self.u(owner).kind == UNIT_PLAYER) {
                    continue;
                }
                self.um(victim).set(super::stat::HITPOINTS, 0);
                self.kill_monster_by(victim, Some(killer), true);
                killed += 1;
            }
        }
        killed
    }

    /// Resetting the arena unlinks each Ancient without freeing it or awarding a kill.
    /// The original room delivers the removal during its next update.
    pub(crate) fn reset_ancient(&mut self, guid: u32) {
        const EVENT_PERIODIC_STATS: u8 = 9;
        let Some(unit) = self.find_monster(guid) else { return };
        if self.u(unit).state(super::STATE_UNINTERRUPTABLE) {
            self.set_state(unit, super::STATE_UNINTERRUPTABLE, false);
        }
        if self.u(unit).room.is_none() {
            return;
        }
        self.lifecycle_transition(unit, super::ai::init_mode_change(super::mode::DEAD), true);
        self.remove_kind(unit, super::combat::aura::EVENT_PERIODIC_SKILLS);
        self.remove_kind(unit, EVENT_PERIODIC_STATS);
        self.alloc_drlg_delete(unit);
        let class = &self.st.class_rules(unit).class;
        let (sx, sy) = (u32::from(class.size_x), u32::from(class.size_y));
        let u = &mut self.st.units[unit as usize];
        if let Some(path) = u.path.dynamic.as_mut() {
            self.st.map.remove_vector(path.room, u.pos.0, u.pos.1, sx, sy, path.collision_flag);
            path.room = None;
        }
        u.room = None;
        u.update_link = 0;
        u.pending_spawn = false;
        u.revealed.clear();
    }

    fn kill_quest_monster(&mut self, victim: UnitId, instant: bool) {
        self.um(victim).set(super::stat::HITPOINTS, 0);
        let mode = if instant {
            self.remove_kind(victim, super::EVENT_AI_THINK);
            super::mode::DEAD
        } else {
            super::mode::DEATH
        };
        self.lifecycle_transition(victim, super::ai::init_mode_change(mode), true);
    }
}

/// Pickup and its quest callback write the same player sound. Ground-to-grid
/// pickup sets it first. Cursor pickup and corpse recovery set it last.
pub(super) fn flush_pickup(st: &mut State, game: &mut Game, client: usize, start: usize, sound_follows: bool) {
    let Some(loot) = st.loot.as_mut() else { return };
    if loot.quest_item_events.len() == start { return; }
    let events = loot.quest_item_events.split_off(start);
    let first = st.quests.as_ref().map_or(0, |q| q.requests.len());
    dispatch_item_events(st, events, Some(game));
    let (Some(quests), Some(loot)) = (&mut st.quests, &mut st.loot) else { return };
    quests.requests.extract_if(first.., |request| {
        let Request::Sound { client: listener, sound, only_self: true } = *request else { return false };
        if listener != client {
            return false;
        }
        if !sound_follows {
            loot.inventory(client).set_owner_sound(sound);
        }
        true
    }).for_each(drop);
}

/// Each body sees its own pickups in placement order. It shares the owner's
/// client for direct quest updates, but starts with empty quest bits and items.
fn body_pickup_player(quests: &mut Quests, st: &State, owner: usize, body: BodyPickup) -> usize {
    quests.players[owner].items.retain(|item| item.guid != body.original);
    if let Some(player) = quests.player_by_guid(body.guid).filter(|&p| quests.players[p].is_body) {
        return player;
    }
    let owner = &quests.players[owner];
    let level = body.room.and_then(|room| {
        quests.room_levels.get(&room).copied()
            .or_else(|| super::room_level(st, room))
            .or(owner.level.filter(|_| owner.room == body.room))
    });
    let (client, class, act) = (owner.client, owner.class, owner.client_act);
    let player = quests.add_player(client, body.guid, class, crate::egress::frame::NO_PARTY, [0; 48]);
    let unit = &mut quests.players[player];
    unit.is_body = true;
    unit.client_act = act;
    unit.room = body.room;
    unit.level = level;
    (unit.x, unit.y) = body.pos;
    player
}

/// Body clones notify quests before the body is assigned. They have no
/// persistent client record and leave unrelated item events in place.
pub(super) fn flush_body_pickups(st: &mut State, guid: u32) {
    let Some(loot) = st.loot.as_mut() else { return };
    let events: Vec<_> = loot.quest_item_events.extract_if(.., |ev| ev.body.is_some_and(|body| body.guid == guid)).collect();
    if !events.is_empty() {
        dispatch_item_events(st, events, None);
    }
}

/// Flush queued quest item pickups (event 4) and drops (event 5).
pub(crate) fn flush_quest_item_events(st: &mut State, game: &mut Game) {
    let events = match st.loot.as_mut() {
        Some(loot) if !loot.quest_item_events.is_empty() => std::mem::take(&mut loot.quest_item_events),
        _ => return,
    };
    dispatch_item_events(st, events, Some(game));
}

/// Check whether a picked-up quest item meets the current game difficulty rule
/// used by live quest inventory lookups.
fn quest_item_event_eligible(st: &State, client: usize, ev: &QuestItemEvent) -> bool {
    let Some(loot) = st.loot.as_ref() else { return true };
    let item = match ev.body {
        Some(body) => loot
            .corpses
            .iter()
            .find(|c| c.guid == body.guid)
            .and_then(|c| c.inventory.items.iter().find(|i| i.guid == ev.guid)),
        None => loot
            .inventories
            .iter()
            .find(|inv| inv.client == client)
            .and_then(|inv| inv.items.iter().find(|i| i.guid == ev.guid)),
    };
    item.is_none_or(|item| crate::item::trade::quest_item_eligible(&loot.data.tables, item, st.rules.difficulty))
}

fn dispatch_item_events(st: &mut State, events: Vec<QuestItemEvent>, mut game: Option<&mut Game>) {
    st.with_quests(|quests, st| {
        // Creation queues every clone together. Only these callbacks need a
        // quest slot for the body. Subsequent recovery belongs to the picker.
        let player_count = quests.players.len();
        for ev in events {
            let Some(client) = ev.client else { continue };
            let Some(owner) = quests.player_by_client(client) else { continue };
            let player = ev.body.map_or(owner, |body| body_pickup_player(quests, st, owner, body));
            let internal = ev.quest_id.saturating_sub(1);
            quests.attach_unit(UnitRef { unit_type: qunit::ITEM, guid: ev.guid }, internal);
            if ev.picked_up {
                if quest_item_event_eligible(st, client, &ev)
                    && !quests.players[player].items.iter().any(|i| i.guid == ev.guid)
                {
                    quests.players[player].items.push(crate::quest::QuestItem {
                        guid: ev.guid,
                        code: ev.code,
                        quest: ev.quest_id,
                    });
                }
            } else {
                quests.players[player].items.retain(|i| i.guid != ev.guid);
            }
            let target = Target {
                guid: ev.guid,
                class: ev.code as i32,
                unit_type: qunit::ITEM,
                mode: ev.mode,
                room: ev.room,
                x: ev.pos.0,
                y: ev.pos.1,
            };
            if ev.picked_up {
                quests.on_item_picked_up(player, target, st);
            } else {
                quests.on_item_dropped(player, target, st);
            }
            if ev.body.is_none()
                && let Some(c) = game.as_deref_mut().and_then(|g| g.clients.get_mut(client))
            {
                c.quest_record = quests.players[player].record.to_vec();
            }
        }
        quests.players.truncate(player_count);
    });
}

/// The MonStats `interact` flag of a class (bit 9 of the flag bytes).
fn interacts(st: &State, class: i32) -> bool {
    super::ai_view::monster_interacts(st, class)
}

/// Check whether a quest wants the NPC to interact with this player.
pub(super) fn npc_wants_interact(st: &mut State, player: UnitId, npc: UnitId) -> bool {
    if st.units[npc as usize].kind != UNIT_MONSTER {
        return false;
    }
    let target = st.quest_target(npc);
    let flag = interacts(st, target.class);
    st.with_quests(|quests, st| match st.quest_player(quests, player) {
        Some(p) => quests.npc_wants_interact(p, target, flag),
        None => false,
    })
    .unwrap_or(false)
}

/// A player's current interaction, cursor item or pending cutscene blocks NPC greetings and new interactions.
pub(crate) fn player_trade_busy(st: &State, player: UnitId) -> bool {
    let unit = &st.units[player as usize];
    if unit.kind != UNIT_PLAYER {
        return false;
    }
    let Some(client) = unit.client else { return false };
    let inventory = st.loot.as_ref().and_then(|loot| loot.inventories.iter().find(|i| i.client == client));
    inventory.is_some_and(|i| i.trade_busy()) || world_busy(st, client)
}

pub(super) fn world_busy(st: &State, client: usize) -> bool {
    st.ai.object_interactions.get(client).copied().unwrap_or(false)
        || st.quests.as_ref().is_some_and(|q| q.player_by_client(client).is_some_and(|p| q.players[p].cutscene_pending))
}

/// Check for any open NPC session or one belonging to a specific player.
pub(super) fn npc_busy(st: &State, npc: UnitId, player: Option<UnitId>) -> bool {
    let Some(quests) = st.quests.as_ref() else { return false };
    let guid = st.units[npc as usize].guid;
    match player {
        None => quests.npc_busy(guid, None),
        Some(player) => st.units[player as usize].client.is_some_and(|client| quests.npc_busy(guid, Some(client))),
    }
}

/// Without monster AI the check fails. Without a player record it passes. Otherwise require a
/// nonzero interaction state.
pub(super) fn npc_state_isnt_zero(st: &State, npc: Option<UnitId>, client: usize) -> bool {
    let Some(npc) = npc else { return false };
    let unit = &st.units[npc as usize];
    if unit.kind != UNIT_MONSTER || unit.ai.is_none() {
        return false;
    }
    st.quests.as_ref().and_then(|q| q.npc_session_state(unit.guid, client)).is_none_or(|state| state >= 1)
}

/// NPC classes that heal during interaction.
const HEALERS: [i32; 6] = [0x94, 0x201, 0xB0, 0xB2, 0x195, 0xFF];

/// What a host-side NPC command did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NpcCommand {
    /// The NPC session started.
    Began,
    /// The NPC was beyond six subtiles (at 7 and 8 the player walks to it).
    TooFar(i32),
    /// No such NPC, no interact flag, no quests, or an existing interaction.
    Refused,
}

impl Area {
    /// Install the quest control.
    pub(crate) fn set_quests(&mut self, quests: Quests) {
        self.st.quests = Some(Box::new(quests));
    }

    pub(crate) fn quests(&self) -> Option<&Quests> {
        self.st.quests.as_deref()
    }

    pub(crate) fn quests_mut(&mut self) -> Option<&mut Quests> {
        self.st.quests.as_deref_mut()
    }

    /// Run `f` on the quests with the area's player seeds; packets join the direct sends.
    pub(crate) fn with_quests<R>(&mut self, f: impl FnOnce(&mut Quests, &mut dyn Seeds) -> R) -> Option<R> {
        self.st.with_quests(|quests, st| f(quests, st))
    }

    /// Access quest state outside unit processing, including commands, room changes and quest
    /// timers.
    pub(crate) fn with_quests_queued<R>(&mut self, game: &mut Game, f: impl FnOnce(&mut Quests, &mut dyn Seeds) -> R) -> Option<R> {
        let mut quests = self.st.quests.take()?;
        let result = f(&mut quests, &mut self.st);
        for (client, packet) in quests.drain() {
            if let Some(c) = game.clients.get_mut(client) {
                c.queue_packet(&packet);
            }
        }
        self.st.quests = Some(quests);
        Some(result)
    }

    fn monster_by_guid(&self, guid: u32) -> Option<UnitId> {
        self.st.units.iter().find(|unit| unit.kind == UNIT_MONSTER && unit.guid == guid).map(|unit| unit.id)
    }

    fn player_unit(&self, client: usize) -> Option<UnitId> {
        self.st.units.iter().find(|unit| unit.kind == UNIT_PLAYER && unit.client == Some(client)).map(|unit| unit.id)
    }

    /// Begin an interaction with an eligible NPC within six subtiles and notify quests.
    pub(crate) fn npc_interact(&mut self, game: &mut Game, client: usize, guid: u32) -> NpcCommand {
        self.npc_interact_with_offers(game, client, guid, |_| Vec::new())
    }

    fn npc_interact_with_offers(&mut self, game: &mut Game, client: usize, guid: u32, offers: impl FnOnce(i32) -> Vec<Vec<u8>>) -> NpcCommand {
        let (Some(npc), Some(player)) = (self.monster_by_guid(guid), self.player_unit(client)) else { return NpcCommand::Refused };
        let class = self.st.units[npc as usize].class_id;
        if !interacts(&self.st, class) || self.st.quests.is_none() {
            return NpcCommand::Refused;
        }
        let distance = distance_between((self.st.units[player as usize].pos, 2), (self.st.units[npc as usize].pos, 2));
        if distance > 6 {
            return NpcCommand::TooFar(distance);
        }
        let target = self.st.quest_target(npc);
        let began = self.with_quests_queued(game, |quests, seeds| {
            let Some(player) = quests.player_by_client(client) else { return false };
            if quests.npc_busy(guid, Some(client)) {
                return false;
            }
            // Only a new conversation rolls the seller's list, before the quest dialogue.
            for packet in offers(class) {
                quests.send(player, packet);
            }
            quests.begin_npc_interaction(player, target, 0, seeds)
        });
        if began != Some(true) {
            return NpcCommand::Refused;
        }
        // Record the NPC as the player's interaction target.
        if let Some(inventory) = self.st.loot.as_mut().and_then(|loot| loot.inventories.iter_mut().find(|i| i.client == client)) {
            inventory.interact = Some((UNIT_MONSTER as u8, guid));
        }
        NpcCommand::Began
    }

    /// Both greeting and closing require a live NPC AI in the player's act. A delayed
    /// close after travel must leave the old conversation intact.
    fn dialogue_units(&self, client: usize, guid: u32) -> Result<(UnitId, UnitId), crate::item::pickup::Status> {
        use crate::item::pickup::Status;
        let npc = self.monster_by_guid(guid).filter(|id| !self.st.combat.summon.freed.contains(id)).ok_or(Status::BadTarget)?;
        if self.st.units[npc as usize].ai.is_none() {
            return Err(Status::BadParams);
        }
        let player = self.player_unit(client).ok_or(Status::BadTarget)?;
        let act = |id: UnitId| self.st.units[id as usize].room.map_or(0, |room| self.st.map.room_act(room as usize));
        if act(player) != act(npc) {
            return Err(Status::BadData);
        }
        Ok((player, npc))
    }

    pub(crate) fn npc_cancel_target(&self, client: usize, guid: u32) -> Option<Target> {
        let (_, npc) = self.dialogue_units(client, guid).ok()?;
        Some(self.st.quest_target(npc))
    }

    /// Notify quests before ending the NPC session (0x30).
    pub(crate) fn npc_cancel(&mut self, game: &mut Game, client: usize, guid: u32) {
        let Some(target) = self.npc_cancel_target(client, guid) else { return };
        let session = self.st.quests.as_ref().and_then(|q| q.npc_session_state(guid, client)).is_some();
        self.with_quests_queued(game, |quests, seeds| {
            if let Some(p) = quests.player_by_client(client) {
                quests.end_npc_interaction(p, target, seeds);
            }
        });
        // Remove the player's session record and clear the monster interaction.
        if session {
            if let Some(inventory) = self.st.loot.as_mut().and_then(|loot| loot.inventories.iter_mut().find(|i| i.client == client)) {
                if inventory.interact.is_some_and(|(kind, _)| u32::from(kind) == UNIT_MONSTER) {
                    inventory.interact = None;
                }
            }
        }
    }

    /// Validate a nine-byte 0x2F request, monster AI and range of ten on each axis. Advance state 0
    /// to 1 and trigger healer effects only on that transition.
    pub(crate) fn npc_state_interact(&mut self, game: &mut Game, client: usize, packet: &[u8]) -> crate::item::pickup::Status {
        use crate::item::pickup::Status;
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let guid = u32::from_le_bytes(packet[5..9].try_into().expect("four bytes"));
        let (player, npc) = match self.dialogue_units(client, guid) {
            Ok(units) => units,
            Err(status) => return status,
        };
        let (p, n) = (self.st.units[player as usize].pos, self.st.units[npc as usize].pos);
        if (p.0 - n.0).abs() > 10 || (p.1 - n.1).abs() > 10 {
            return Status::BadTarget;
        }
        let moved = self.st.quests.as_mut().is_some_and(|q| q.npc_move_state_0_to_1(guid, client));
        if moved && HEALERS.contains(&self.st.units[npc as usize].class_id) {
            self.heal_by_npc(game, client, player, npc);
        }
        Status::Ok
    }

    /// Stop an eligible NPC within 0x32 subtiles and reschedule its AI for the next frame. At
    /// distance 7 or 8, the movement host starts an approach. Within six, refuse busy players and
    /// otherwise stop the player before attempting dialogue.
    pub(crate) fn npc_interact_or_pick(
        &mut self,
        game: &mut Game,
        npc: UnitId,
        request: WalkRequest,
        offers: impl FnOnce(i32) -> Vec<Vec<u8>>,
    ) -> InteractionMove {
        let WalkRequest { client, guid, .. } = request;
        let Some(player) = self.player_unit(client) else { return InteractionMove::Keep };
        let distance = distance_between((self.st.units[player as usize].pos, 2), (self.st.units[npc as usize].pos, 2));
        if distance > 0x32 {
            return InteractionMove::Keep;
        }
        let class = self.st.units[npc as usize].class_id;
        if super::ai_view::monster_flag(&self.st, class, 8) && super::ai_view::monster_flag(&self.st, class, 9) {
            // Clear the target's path points.
            if let Some(path) = self.st.units[npc as usize].path.dynamic.as_mut() {
                path.zero_path_points_size();
            }
            if let Some(ai) = self.st.units[npc as usize].ai.as_mut() {
                ai.ai.arg0 = 0x28;
            }
            self.with_ctx(|c| {
                c.remove_kind(npc, super::EVENT_AI_THINK);
                let frame = c.now() + 1;
                c.set_event_kind(npc, super::EVENT_AI_THINK, frame, 0, 0);
            });
        }
        if distance > 6 {
            return if distance <= 8 { InteractionMove::Approach(request) } else { InteractionMove::Keep };
        }
        if player_trade_busy(&self.st, player) {
            return InteractionMove::Keep;
        }
        // Even a monster without dialogue stops an eligible player in reach.
        crate::item::walk::zero_path_points_size(&mut self.st, client);
        self.npc_interact_with_offers(game, client, guid, offers);
        InteractionMove::Stop
    }

    /// Refresh passive skill lists and recalculate pet limits.
    pub(crate) fn update_passives_and_pets(&mut self, unit: UnitId) {
        self.st.reconcile_state_vitals(unit);
        let _ = crate::monster::live::combat::skill_cast::update_all_passive_skills(&mut self.st, unit);
        self.st.reconcile_state_vitals(unit);
        if self.st.units.get(unit as usize).is_some_and(|u| u.kind == UNIT_PLAYER) {
            self.with_ctx(|ctx| ctx.recalc_pet_limits(unit));
        }
    }

    /// For an interactive NPC, stop movement, reschedule AI for the next frame and set all three
    /// command arguments. Return false for other units.
    pub(crate) fn command_npc_unit(&mut self, npc: UnitId, arg0: i32, arg1: i32, arg2: i32) -> bool {
        let class = self.st.units[npc as usize].class_id;
        if !(super::ai_view::monster_flag(&self.st, class, 8)
            && super::ai_view::monster_flag(&self.st, class, 9))
        {
            return false;
        }
        if let Some(path) = self.st.units[npc as usize].path.dynamic.as_mut() {
            path.points = 0;
        }
        self.with_ctx(|c| {
            c.remove_kind(npc, super::EVENT_AI_THINK);
            let frame = c.now().wrapping_add(1);
            c.set_event_kind(npc, super::EVENT_AI_THINK, frame, 0, 0);
        });
        if let Some(ai) = self.st.units[npc as usize].ai.as_mut() {
            ai.ai.arg0 = arg0;
            ai.ai.arg1 = arg1;
            ai.ai.arg2 = arg2;
        }
        true
    }

    /// Read `(arg0, arg1, arg2)` from a monster's AI block (tests).
    #[cfg(test)]
    pub(crate) fn npc_ai_args(&self, npc: UnitId) -> Option<(i32, i32, i32)> {
        let ai = self.st.units.get(npc as usize)?.ai.as_ref()?;
        Some((ai.ai.arg0, ai.ai.arg1, ai.ai.arg2))
    }

    /// Only the player's active healer can restore vitals, clear curable states and play the healing
    /// sound.
    fn heal_by_npc(&mut self, game: &mut Game, client: usize, player: UnitId, npc: UnitId) {
        const STATE_FREEZE: u32 = 1;
        const STATE_POISON: u32 = 2;
        const CURABLE: u32 = 12;
        const SOUND_AIRESET: u16 = 10;
        let npc_guid = self.st.units[npc as usize].guid;
        let interacted = self.st.loot.as_ref().and_then(|loot| loot.inventories.iter().find(|i| i.client == client)).and_then(|i| i.interact);
        if interacted != Some((UNIT_MONSTER as u8, npc_guid)) {
            return;
        }
        let Some(vitals) = game.clients.get_mut(client).and_then(|c| c.unit.as_mut()) else { return };
        let mut changed = false;
        let mut packets = Vec::new();
        for (current, max, id) in [
            (&mut vitals.hitpoints, vitals.max_life, super::stat::HITPOINTS),
            (&mut vitals.mana, vitals.max_mana, super::combat::cstat::MANA),
            (&mut vitals.stamina, vitals.max_stamina, super::combat::cstat::STAMINA),
        ] {
            if (*current as u32) < max as u32 {
                *current = max;
                packets.push(crate::item::pickup::set_attribute(id as u8, max as u32));
                self.st.units[player as usize].set(id, max);
                changed = true;
            }
        }
        let rules = &self.st.rules.states;
        let cure = |states: &mut super::states::UnitStates, extra: bool| {
            let mut removed = false;
            let mut drop = |states: &mut super::states::UnitStates, state: u32| {
                if let Some(index) = states.by_state(state) {
                    states.lists.remove(index);
                    states.set(rules, state, false);
                    removed = true;
                }
            };
            if extra {
                drop(states, STATE_POISON);
                drop(states, STATE_FREEZE);
            }
            for state in 0..rules.flags.len() as u32 {
                if states.get(state) && rules.flag(state, CURABLE) {
                    drop(states, state);
                }
            }
            if !extra {
                drop(states, STATE_POISON);
                drop(states, STATE_FREEZE);
            }
            removed
        };
        let player_states = cure(&mut self.st.units[player as usize].states, true);
        changed |= player_states;
        let pets: Vec<u32> = self.st.combat.summon.pets.get(&player).map(|lists| lists.iter().flat_map(|l| l.pets.iter().copied()).collect()).unwrap_or_default();
        for guid in pets {
            let Some(pet) = self.monster_by_guid(guid) else { continue };
            let unit = &mut self.st.units[pet as usize];
            let max = unit.stat(super::stat::MAXHP);
            if unit.stat(super::stat::HITPOINTS) < max {
                unit.set(super::stat::HITPOINTS, max);
                changed = true;
            }
            changed |= cure(&mut self.st.units[pet as usize].states, false);
        }
        if player_states {
            super::combat::item_events::sync_player_item_events(&mut self.st, player);
        }
        let client_state = &mut game.clients[client];
        for packet in &packets {
            client_state.queue_packet(packet);
        }
        if player_states {
            crate::egress::frame::link_unit(game, client);
        }
        if changed {
            self.st.ai.sounds.insert(npc, (SOUND_AIRESET, None));
        }
    }

    /// Only a live monster can supply the speaker's class. Object GUIDs use a
    /// separate counter and can coincide with a monster's GUID.
    pub(crate) fn npc_gossip_target(&self, guid: u32) -> Option<Target> {
        if guid == u32::MAX {
            return None;
        }
        let freed = &self.st.combat.summon.freed;
        self.st.units.iter()
            .find(|u| u.kind == UNIT_MONSTER && u.guid == guid && !freed.contains(&u.id))
            .map(|u| self.st.quest_target(u.id))
    }

    /// Forward the selected gossip entry to quests (0x31).
    pub(crate) fn npc_gossip(&mut self, game: &mut Game, client: usize, guid: u32, index: u16) {
        let npc = self.npc_gossip_target(guid);
        self.with_quests_queued(game, |quests, seeds| {
            if let Some(p) = quests.player_by_client(client) {
                quests.on_npc_gossip(p, npc, index, seeds);
            }
        });
    }

    /// Queue quest status (0x28) and any applicable progress details (0x50).
    pub(crate) fn refresh_quest_data(&mut self, game: &mut Game, client: usize) {
        self.with_quests_queued(game, |quests, _| {
            if let Some(p) = quests.player_by_client(client) {
                hooks::refresh_quest_data(quests, p);
            }
        });
    }

    /// Process quest timers using `tick_ms` as the current time.
    pub(crate) fn process_quest_timers(&mut self, game: &mut Game, tick_ms: u32) {
        self.with_quests_queued(game, |quests, seeds| {
            quests.tick_ms = tick_ms;
            quests.process_timers(seeds);
        });
    }

    /// The live monster GUIDs with their rooms (for a host that attaches quests to spawns).
    pub(crate) fn monster_guids(&self) -> Vec<(u32, Option<u32>, bool)> {
        self.st.units.iter().filter(|unit| unit.kind == UNIT_MONSTER).map(|unit| (unit.guid, unit.room, unit.dead())).collect()
    }

    /// Set life to zero and credit the scripted kill to the client's player.
    pub(crate) fn kill_scripted(&mut self, guid: u32, client: usize) -> bool {
        self.kill_scripted_with_game(guid, client, None)
    }

    pub(crate) fn kill_scripted_with_game(&mut self, guid: u32, client: usize, game: Option<&mut Game>) -> bool {
        let (Some(victim), Some(attacker)) = (self.monster_by_guid(guid), self.player_unit(client)) else { return false };
        if self.st.units[victim as usize].dead() {
            return false;
        }
        self.st.units[victim as usize].set(super::stat::HITPOINTS, 0);
        self.with_game_ctx(game, |ctx| ctx.kill_monster(victim, attacker));
        true
    }

    /// Resolve a landed physical hit through damage reduction, life loss and the kill callback.
    #[cfg(test)]
    pub(crate) fn hit_quest_monster(&mut self, attacker: UnitId, victim: UnitId, physical: i32) {
        self.with_ctx(|ctx| {
            let mut damage = super::Damage { phys: physical, result_flags: 1, ..Default::default() };
            ctx.apply_damage_to_unit(attacker, victim, &mut damage, true);
            ctx.get_hit_calculation(attacker, victim, &mut damage);
        });
    }

    #[cfg(test)]
    pub(crate) fn set_pet_owner(&mut self, unit: UnitId, owner_type: u32, owner_guid: u32) {
        if let Some(ai) = self.st.units[unit as usize].ai.as_mut() {
            ai.ai.owner_ex_type = owner_type;
            ai.ai.owner_ex_guid = owner_guid;
        }
    }

    /// Scripted quest cleanup requests an animation transition directly. It
    /// must not dispatch another quest kill or re-register a removed target.
    pub(crate) fn kill_quest_monster(&mut self, guid: u32, instant: bool) -> bool {
        let Some(victim) = self.monster_by_guid(guid) else { return false };
        if self.st.units[victim as usize].dead() {
            return false;
        }
        self.with_ctx(|ctx| ctx.kill_quest_monster(victim, instant));
        true
    }

    /// Keep the live unit's flags and its eligibility for inactive storage in sync.
    pub(crate) fn init_quest_monster_flags(&mut self, guid: u32) {
        const IS_INIT: u32 = 0x0100_0000;
        const IS_RESURRECT: u32 = 0x0200_0000;
        if let Some(id) = self.monster_by_guid(guid) {
            self.st.units[id as usize].resurrect = true;
            super::ai_view::set_unit_flag_bits(&mut self.st, id, IS_INIT | IS_RESURRECT);
        }
    }

    /// Change a quest-controlled monster's animation mode.
    pub(crate) fn set_quest_monster_mode(&mut self, guid: u32, mode: u32) {
        if let Some(id) = self.monster_by_guid(guid) {
            self.st.units[id as usize].mode = mode;
        }
    }

    /// Schedule a quest-controlled monster event.
    pub(crate) fn set_quest_monster_event(&mut self, guid: u32, event: u8, delay: u32) {
        if let Some(id) = self.monster_by_guid(guid) {
            self.with_ctx(|ctx| {
                let frame = ctx.now().wrapping_add(delay);
                ctx.set_event_kind(id, event, frame, 0, 0);
            });
        }
    }
}

/// NPC data for menu selection and interaction range checks.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MenuNpc {
    pub(crate) class: i32,
    pub(crate) pos: (i32, i32),
    /// Whether the monster has AI.
    pub(crate) has_ai: bool,
    /// Whether the monster class permits interaction.
    pub(crate) interact: bool,
}

impl Area {
    /// Look up the NPC menu target by monster GUID.
    pub(crate) fn menu_npc(&self, guid: u32) -> Option<MenuNpc> {
        let npc = self.monster_by_guid(guid)?;
        let unit = &self.st.units[npc as usize];
        Some(MenuNpc {
            class: unit.class_id,
            pos: unit.pos,
            has_ai: unit.ai.is_some(),
            interact: super::ai_view::monster_flag(&self.st, unit.class_id, 9),
        })
    }

    /// The GUID of a monster of `class` whose init packet reached client `client`.
    pub(crate) fn revealed_monster_of_class(&self, client: usize, class: i32) -> Option<u32> {
        self.st
            .units
            .iter()
            .find(|unit| unit.kind == UNIT_MONSTER && unit.class_id == class && unit.revealed.contains(&client))
            .map(|unit| unit.guid)
    }
}
