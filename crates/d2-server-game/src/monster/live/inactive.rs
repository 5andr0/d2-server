//! Save monsters when a room becomes idle and restore them when it reopens.
//!
//! Preserve position, class, stats, AI, ownership, minions, modifiers and death state. The world
//! supplies the name seed and boss index. NPCs also retain map AI and command 10 arguments. Restored
//! corpses use dead collision. Restored monsters remain eligible for later saves even if the level
//! normally discards them.

use super::{Area, Unit, UnitId, mode, stat, UNIT_MONSTER, UNIT_PLAYER};
use super::combat::{colossal::Encounter, summon::uflag};
use crate::unit_timers::TimerFamily;

/// Vacant unit type. Keep the slot because unit IDs index the vector.
pub(crate) const UNIT_FREED: u32 = u32::MAX;

/// Restore full life after this many inactive frames.
const FULL_LIFE_FRAMES: u32 = 0x1d4c;

/// Sentinel marking the second AI argument as flags for suppressing experience (1) and treasure (2).
pub(crate) const STATE_SENTINEL: u32 = 0xdead_dead;

/// Monster flags saved during deactivation.
pub(crate) mod type_flag {
    pub(crate) const BIT0: u32 = 1;
    pub(crate) const CHAMPION: u32 = 2;
    pub(crate) const DEAD: u32 = 4;
    /// Owner AI flag 1 transferred with the minion list.
    pub(crate) const OWNER_FLAG1: u32 = 8;
    /// The owner's AI flag 2.
    pub(crate) const OWNER_FLAG2: u32 = 0x10;
    pub(crate) const MINION: u32 = 0x20;
    pub(crate) const MONSTER_FLAG2: u32 = 0x40;
    pub(crate) const ALIGN1: u32 = 0x80;
    pub(crate) const ALIGN2: u32 = 0x100;
    pub(crate) const ALIGN0: u32 = 0x200;
    pub(crate) const NODE: u32 = 0x400;
    pub(crate) const SUPERUNIQUE: u32 = 0x800;
}

/// Saved monster data needed on room activation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InactiveMonster {
    pub(crate) guid: u32,
    colossal: Option<Box<ColossalParticipant>>,
    /// Saved type flags, including the death bit mirrored in [`InactiveMonster::dead`].
    pub(crate) type_flags: u32,
    /// AI function ID.
    pub(crate) ai_cmd_type: i32,
    /// Saved AI arguments.
    pub(crate) ai_argument: u32,
    pub(crate) ai_argument2: u32,
    /// Monster modifiers.
    pub(crate) umods: [u8; 9],
    /// Optional owner and minion GUIDs in list order.
    pub(crate) owner: Option<u32>,
    pub(crate) minions: Vec<u32>,
    /// Whether to suppress treasure drops.
    pub(crate) notc: bool,
    pub(crate) class_id: i32,
    /// Position on the dynamic path.
    pub(crate) pos: (i32, i32),
    /// Frame when saved.
    pub(crate) frame: u32,
    pub(crate) experience: i32,
    pub(super) terror: Option<super::TerrorStats>,
    /// Includes any pack bonus applied after the base level was rolled.
    level: i32,
    /// Maximum life at deactivation.
    pub(crate) max_hp: i32,
    pub(crate) hitpoints: i32,
    /// Bit 2 records Death or Dead mode.
    pub(crate) dead: bool,
    /// NPC map AI entries as (action, x, y).
    pub(crate) map_ai: Option<Vec<(i32, i32, i32)>>,
    /// Superunique boss index supplied by the world after saving and used only on restore.
    pub(crate) boss_no: i32,
    /// Flag 0x100 marks a listed hireling that remains allocated. Relocate the existing unit on
    /// restore.
    pub(crate) deleted: bool,
}

const UA_ESCALATION: u32 = 210;
const UA_DEFEATED: u32 = 211;

/// A room restore keeps the GUID but allocates a different slot in the area.
/// Only participants need a link to the previous slot and their AI progress.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ColossalParticipant {
    slot: UnitId,
    escalation: i32,
    defeated: i32,
    // Nest and Blizzard deadlines, or the frenzy spirit's lifetime Bash count.
    arguments: [i32; 2],
}

impl Encounter {
    fn contains_participant(&self, id: UnitId) -> bool {
        self.ancients.contains(&Some(id)) || self.spirits.contains(&id)
    }
}

impl InactiveMonster {
    pub(crate) fn is_colossal_participant(&self) -> bool {
        self.colossal.is_some()
    }

    /// The last death can clear the spirit list while a spirit's room is idle.
    pub(super) fn expired_colossal_participant(&self, fight: &Encounter) -> bool {
        self.colossal.as_ref().is_some_and(|saved| !fight.contains_participant(saved.slot))
    }
}

/// Classes that always retain command 10 arguments.
const CMD10_CLASSES: [i32; 2] = [0x10b, 0xf3];
/// Base class and AI argument index to preserve.
const AI_ARG_BASES: [(i32, i32); 2] = [(0x44, 3), (0x21f, 1)];
/// Classes that preserve appearance slot 10. Class 0x138 also copies it into slot 11 on restore.
const COMPONENT_CLASSES: [i32; 2] = [0x138, 0x137];
/// Hireling pet type retained after death.
const PET_TYPE_HIRELING: i32 = 7;

/// Bits 0–2 of the second monster flag byte select classes that preserve command 10 arguments and
/// map AI.
const NPC_STATE_FLAGS: u8 = 7;

/// External table inputs for the save decision.
pub(crate) struct SaveRules {
    /// Whether the level saves monsters.
    pub(crate) save_monsters: bool,
    /// Class restore setting from MonStats2.
    pub(crate) restore: u8,
}

/// Classes never saved after death.
const NEVER_SAVED_DEAD: [i32; 2] = [0x16b, 0x16c];

impl Area {
    /// Retirement follows the unit update pass. Queue its legacy pet notifications
    /// before the next frame's input replies, leaving dispatch to the normal send tick.
    pub(crate) fn with_room_retirement<T>(&mut self, game: &mut super::Game, retire: impl FnOnce(&mut Self, u32) -> T) -> T {
        let first = self.st.combat.direct.len();
        let result = retire(self, game.frame);
        if !self.st.rules.native_d2r {
            for (client, packet) in self.st.combat.direct.drain(first..) {
                if let Some(viewer) = game.clients.get_mut(client) {
                    viewer.queue_packet(&packet);
                }
            }
        }
        result
    }

    /// Room monsters in reverse link order.
    pub(crate) fn room_monsters(&self, room: u32) -> Vec<UnitId> {
        let mut units: Vec<&Unit> = self.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.room == Some(room)).collect();
        units.sort_by(|a, b| b.room_link.cmp(&a.room_link));
        units.iter().map(|u| u.id).collect()
    }

    /// Room players and monsters in reverse link order.
    pub(crate) fn room_unit_list(&self, room: u32) -> Vec<UnitId> {
        let mut units: Vec<&Unit> = self
            .st
            .units
            .iter()
            .filter(|u| (u.kind == UNIT_MONSTER || u.kind == UNIT_PLAYER) && u.room == Some(room))
            .collect();
        units.sort_by(|a, b| b.room_link.cmp(&a.room_link));
        units.iter().map(|u| u.id).collect()
    }

    /// The monster's class.
    pub(crate) fn monster_class(&self, id: UnitId) -> i32 {
        self.st.units[id as usize].class_id
    }

    pub(crate) fn monster_guid(&self, id: UnitId) -> u32 {
        self.st.units[id as usize].guid
    }

    /// The room a live monster is linked into.
    pub(crate) fn monster_room(&self, id: UnitId) -> Option<u32> {
        let unit = &self.st.units[id as usize];
        if unit.kind == UNIT_MONSTER { unit.room } else { None }
    }

    fn monster_alignment_stat(&self, id: UnitId) -> i32 {
        super::quest_hooks::swap_alignment_encoding(self.unit_alignment(id))
    }

    fn monster_type(&self, id: UnitId) -> u16 {
        self.st.combat.summon.mon_type.get(&id).copied().unwrap_or(0)
    }

    /// Decide whether to save the monster before freeing it. Draw `kick_roll` from the room seed
    /// only in Dead mode.
    pub(crate) fn save_or_free_monster(&mut self, id: UnitId, rules: &SaveRules, kick_roll: &mut dyn FnMut() -> u32) -> Option<InactiveMonster> {
        let unit = &self.st.units[id as usize];
        // Save eligibility honors the live death flag as well as both death modes.
        let dead = super::combat::summon::check_for_mode_zero_death(&self.st, id);
        let class_id = unit.class_id;
        let mut save = rules.save_monsters || unit.resurrect;
        if unit.mode == mode::DEAD && kick_roll() % 3 != 0 {
            save = false;
        }
        if dead {
            if self.with_ctx(|ctx| ctx.has_udead_state(id)) {
                save = false;
            }
            if self.monster_alignment_stat(id) == 2 {
                save = false;
            }
        }
        // The first eight node tables hold players and their summons.
        let player_node = self.st.combat.summon.player_nodes.values().any(|list| list.contains(&id));
        let mut gates = true;
        if player_node {
            if !dead {
                save = true;
                crate::monster::live::quest_hooks::set_alignment(&mut self.st, id, 0, true);
                self.with_ctx(|ctx| ctx.free_unit_nodes(id));
                gates = false;
            } else {
                save = false;
            }
        }
        if gates && dead && NEVER_SAVED_DEAD.contains(&class_id) {
            save = false;
        }
        // Dead unique or minion.
        if self.monster_type(id) & 0x18 != 0 && dead {
            save = false;
        }
        // Flag 31 triggers pet cleanup for a player owner.
        let mut pet_record = false;
        if self.st.combat.summon.has_flag(id, super::combat::summon::uflag::ISREVIVE) {
            if let Some(owner) = self.owner_player(id) {
                pet_record = self.handle_dead_pet(owner, id);
            }
            save = false;
        }
        // Flag 9 marks a hireling.
        if self.st.combat.merc.mercs.contains(&id) {
            save = false;
        }
        match rules.restore {
            0 => save = false,
            2 => save = true,
            _ => {}
        }
        let participant = self.st.rules.native_d2r && self.st.colossal.contains_participant(id);
        let mut record = save.then(|| self.deactivate_monster(id, participant));
        if pet_record {
            if let Some(record) = record.as_mut() {
                record.deleted = true;
            }
            // Unlink the listed hireling from the room but keep its unit allocated.
            self.st.units[id as usize].room = None;
            return record;
        }
        // Quest callbacks look up live GUIDs before falling back to inactive storage.
        if let Some(quests) = self.st.quests.as_mut() {
            let guid = self.st.units[id as usize].guid;
            quests.units.remove(&crate::quest::UnitRef { unit_type: crate::quest::unit::MONSTER, guid });
        }
        // The encounter retains its ordered slots across retirement. Neither
        // the final kill nor a join should act on a detached unit.
        if participant {
            self.st.combat.summon.freed.insert(id);
        }
        self.free_server_unit(id);
        record
    }

    /// Resolve the AI owner only if it is a player.
    fn owner_player(&self, id: UnitId) -> Option<UnitId> {
        let ai = self.st.units[id as usize].ai.as_ref()?;
        let (kind, guid) = (ai.ai.owner_ex_type, ai.ai.owner_ex_guid);
        if kind != UNIT_PLAYER {
            return None;
        }
        let freed = &self.st.combat.summon.freed;
        self.st.units.iter().find(|u| u.kind == kind && u.guid == guid && !freed.contains(&u.id)).map(|u| u.id)
    }

    /// Remove non-hireling pets and notify the owner. Return whether this GUID is still listed under
    /// its pet type.
    fn handle_dead_pet(&mut self, owner: UnitId, pet: UnitId) -> bool {
        if !self.st.combat.summon.pets.contains_key(&owner) {
            return false;
        }
        let guid = self.st.units[pet as usize].guid;
        let pet_type = self.st.combat.summon.owners_pet_type(owner, guid);
        if pet_type != PET_TYPE_HIRELING {
            self.with_ctx(|ctx| ctx.remove_pet_by_guid(owner, guid, false));
        }
        self.st.combat.summon.pets.get(&owner).and_then(|lists| lists.get(pet_type as usize)).is_some_and(|list| list.pets.contains(&guid))
    }

    /// Build the inactive record and transfer the minion list.
    fn deactivate_monster(&mut self, id: UnitId, participant: bool) -> InactiveMonster {
        let summon = &self.st.combat.summon;
        let (noxp, notc) = (summon.has_flag(id, super::combat::summon::uflag::NOXP), summon.has_flag(id, super::combat::summon::uflag::NOTC));
        let (mut ai_argument, mut ai_argument2) = (0, 0);
        if noxp {
            ai_argument2 |= 1;
            ai_argument = STATE_SENTINEL;
        }
        if notc {
            ai_argument = STATE_SENTINEL;
            ai_argument2 |= 2;
        }
        let monster_type = u32::from(self.monster_type(id));
        let mut flags = 0;
        for (bit, flag) in [(4, type_flag::CHAMPION), (2, type_flag::SUPERUNIQUE), (1, type_flag::BIT0), (0x10, type_flag::MINION)] {
            if monster_type & bit != 0 {
                flags |= flag;
            }
        }
        flags |= match self.monster_alignment_stat(id) {
            2 => type_flag::ALIGN2,
            0 => type_flag::ALIGN0,
            1 => type_flag::ALIGN1,
            _ => 0,
        };
        // Preserve the summoner marker.
        if self.st.units[id as usize].summoner {
            flags |= type_flag::MONSTER_FLAG2;
        }
        if self.st.ai.has_node(id) {
            flags |= type_flag::NODE;
        }
        // Only the animation mode determines whether to restore a corpse.
        let dead = self.st.units[id as usize].dead();
        if dead {
            flags |= type_flag::DEAD;
        }
        let mut umods = [0u8; 9];
        for (slot, &umod) in umods.iter_mut().zip(summon.umods.get(&id).into_iter().flatten()) {
            *slot = umod;
        }
        // A monster owner transfers its GUID, AI flags and minion list.
        let mut owner = None;
        let mut minions = Vec::new();
        let unit = &self.st.units[id as usize];
        let ai_cmd_type = unit.ai.as_ref().map_or(0, |ai| ai.ai.function_id);
        if unit.ai.as_ref().is_some_and(|ai| ai.ai.owner_ex_type == UNIT_MONSTER) {
            let list = self.st.combat.summon.minions.remove(&id).unwrap_or_default();
            let ai = self.st.units[id as usize].ai.as_mut().expect("monster AI");
            let guid = ai.ai.owner_ex_guid;
            let (flag1, flag2) = (ai.ai.has(1), ai.ai.has(2));
            ai.ai.owner_ex_guid = crate::monster::ai::NO_OWNER;
            if guid != crate::monster::ai::NO_OWNER {
                owner = Some(guid);
                minions = list;
                if flag1 {
                    flags |= type_flag::OWNER_FLAG1;
                }
                if flag2 {
                    flags |= type_flag::OWNER_FLAG2;
                }
            }
        }
        // After the reward sentinel, save NPC command 10 arguments if the second is set and transfer
        // map AI to the record.
        let mut map_ai = None;
        if self.st.class_rules(id).class.flags[1] & NPC_STATE_FLAGS != 0 {
            let cmd = *self.st.ai.cmd_if_not_exists(id, 10);
            if cmd[1] != 0 {
                ai_argument = cmd[1] as u32;
                ai_argument2 = cmd[2] as u32;
            }
            map_ai = self.st.ai.take_map_ai(id);
        }
        // The superunique boss 6 check sees zero type flags at this stage.
        let class_id = self.st.units[id as usize].class_id;
        if CMD10_CLASSES.contains(&class_id) {
            let cmd = *self.st.ai.cmd_if_not_exists(id, 10);
            ai_argument = cmd[1] as u32;
            ai_argument2 = cmd[2] as u32;
        }
        let base = self.st.class_rules(id).class.base_id;
        if let Some(&(_, number)) = AI_ARG_BASES.iter().find(|(b, _)| *b == base) {
            ai_argument = self.ai_argument(id, number) as u32;
        }
        if COMPONENT_CLASSES.contains(&class_id) {
            ai_argument = u32::from(self.st.units[id as usize].components[10]);
        }
        let unit = &self.st.units[id as usize];
        // Unique population restores always add a counted spawn. A live Herald
        // needs the uncounted placement path, then its own leader data below.
        if unit.terror.and_then(|t| t.herald?.live_name).is_some() {
            flags &= !type_flag::BIT0;
        }
        InactiveMonster {
            guid: unit.guid,
            colossal: participant.then(|| Box::new(ColossalParticipant {
                slot: id,
                escalation: unit.stat(UA_ESCALATION),
                defeated: unit.stat(UA_DEFEATED),
                arguments: [self.ai_argument(id, 1), self.ai_argument(id, 2)],
            })),
            type_flags: flags,
            ai_cmd_type,
            ai_argument,
            ai_argument2,
            umods,
            owner,
            minions,
            notc,
            class_id: unit.class_id,
            pos: unit.path.dynamic.as_ref().map_or((0, 0), |path| {
                let [x, y] = path.subtile();
                (i32::from(x), i32::from(y))
            }),
            frame: self.st.frame,
            experience: unit.stat(stat::EXPERIENCE),
            terror: unit.terror,
            level: unit.stat(stat::LEVEL),
            max_hp: unit.stat(stat::MAXHP),
            hitpoints: unit.stat(stat::HITPOINTS),
            dead,
            map_ai,
            boss_no: 0,
            deleted: false,
        }
    }

    /// Read one of the three AI arguments by index.
    fn ai_argument(&self, id: UnitId, number: i32) -> i32 {
        let Some(ai) = self.st.units[id as usize].ai.as_ref() else { return 0 };
        match number {
            1 => ai.ai.arg0,
            2 => ai.ai.arg1,
            3 => ai.ai.arg2,
            _ => 0,
        }
    }

    /// Clear timers, collision, targeting nodes, AI, room links and references from other units.
    pub(crate) fn free_server_unit(&mut self, id: UnitId) {
        self.with_ctx(|ctx| ctx.free_server_unit(id));
    }
}

impl super::Ctx<'_> {
    /// Also used when a scripted departure frees its own unit inside a timer callback.
    pub(super) fn free_server_unit(&mut self, id: UnitId) {
        for kind in 0..=u8::MAX {
            self.timers.cancel(TimerFamily::Monster, id, kind);
        }
        let st = &mut *self.st;
        if let Some(path) = st.units[id as usize].path.dynamic.take() {
            path.remove_unit_collision(&mut st.map);
        }
        for other in &mut st.units {
            if other.target == Some(id) {
                other.target = None;
            }
            if let Some(path) = other.path.dynamic.as_mut()
                && path.target_unit.is_some_and(|t| t.kind == crate::path::UnitKind::Monster && t.id == id)
            {
                path.set_target(None);
            }
            if other.last_attacker == Some(id) {
                other.last_attacker = None;
            }
            other.combat_queue.retain(|entry| entry.target != id);
        }
        st.ai.forget_unit(id);
        st.combat.summon.minions.remove(&id);
        if let Some(items) = st.combat.summon.equipment.remove(&id)
            && let Some(loot) = st.loot.as_mut()
        {
            for item in items {
                loot.cancel_item_replenish(&item);
            }
        }
        st.combat.summon.items.remove(&id);
        let unit = &mut st.units[id as usize];
        unit.item_stats.clear();
        unit.kind = UNIT_FREED;
        unit.room = None;
        unit.revealed.clear();
        unit.ai = None;
        unit.queue.clear();
    }
}

impl Area {
    /// Restore the path and velocity and clear the deletion flag. Resume AI in occupied rooms and
    /// clear updates elsewhere. Dead monsters use pattern 5 and collision type 0x8000.
    fn relocate_deleted(&mut self, id: UnitId, (x, y): (i32, i32), occupied: &dyn Fn(u32) -> bool) {
        self.with_ctx(|ctx| {
            ctx.relocate_monster(id, x, y);
            ctx.set_velocity_and_transition(id, x, y);
        });
        if self.st.units[id as usize].room.is_some_and(occupied) {
            self.with_ctx(|ctx| ctx.reschedule_think(id));
        } else {
            let unit = &mut self.st.units[id as usize];
            unit.do_update = false;
            unit.upgrade_life = false;
            unit.queue.clear();
            unit.states.clear_changes();
            unit.hover_changed = false;
        }
        if self.st.units[id as usize].dead() {
            let st = &mut self.st;
            if let Some(path) = st.units[id as usize].path.dynamic.as_mut() {
                path.remove_unit_collision(&mut st.map);
                path.collision_pattern = 5;
                path.change_collision_type(&mut st.map, 0x8000);
            }
        }
    }

    /// Restore experience, maximum life and saved life. After [`FULL_LIFE_FRAMES`] restore full life
    /// instead.
    ///
    /// A room is occupied if it has at least one client.
    pub(crate) fn restore_monster(&mut self, record: &InactiveMonster, occupied: &dyn Fn(u32) -> bool) {
        let frame = self.st.frame;
        let Some(index) = self.st.units.iter().rposition(|u| u.kind == UNIT_MONSTER && u.guid == record.guid) else {
            return;
        };
        if record.deleted {
            // Relocate the existing unit and discard the saved minion list.
            self.relocate_deleted(index as UnitId, record.pos, occupied);
            return;
        }
        // Direct restores can omit population traits. Only ordinary records use the saved
        // death mode. Unique and minion spawns select their own starting mode.
        if record.dead && record.type_flags & (type_flag::BIT0 | type_flag::MINION) == 0
            && self.st.units[index].mode != mode::DEAD
        {
            self.with_ctx(|ctx| ctx.place_dead_monster(index as UnitId));
        }
        let unit = &mut self.st.units[index];
        // Mark the monster as restored and initialized.
        unit.resurrect = true;
        unit.set(stat::EXPERIENCE, record.experience);
        unit.set(stat::MAXHP, record.max_hp);
        let hp = if frame.wrapping_sub(record.frame) >= FULL_LIFE_FRAMES { record.max_hp } else { record.hitpoints };
        unit.set(stat::HITPOINTS, hp);
        // Restore minions, AI, targeting nodes, modifier changes, alignment and treasure
        // eligibility.
        self.with_ctx(|ctx| ctx.restore_world_record(index as UnitId, record));
        if record.terror.is_some() || self.st.units[index].desecrated() {
            // A direct restore can omit the pack initializer, or replay a changed modifier.
            let unit = &mut self.st.units[index];
            unit.terror = record.terror;
            unit.states.set(&self.st.rules.states, super::DESECRATED, record.terror.is_some());
            if let Some(herald) = record.terror.and_then(|terror| terror.herald) {
                // Life was saved after all modifiers. Restore the other tier
                // effects without looking up the current zone or boosting again.
                unit.states.set(&self.st.rules.states, super::HERALD, true);
                unit.set(crate::item::tc::native::HERALD_TIER, herald.tier);
                unit.set(super::combat::cstat::DAMAGEPERCENT, herald.damage_percent);
                if let Some(name) = herald.live_name {
                    unit.summoner = true;
                    unit.set(stat::HPREGEN, 0);
                    self.st.combat.monskill.name_seed.insert(unit.id, name);
                    self.st.combat.summon.mon_type.insert(unit.id, 1 | super::combat::summon::montype::UNIQUE);
                    let modifiers = record.umods.iter().copied().take_while(|&id| id != 0).collect();
                    self.st.combat.summon.umods.insert(unit.id, modifiers);
                }
            }
            unit.set(stat::LEVEL, record.level);
            unit.set(stat::EXPERIENCE, record.experience);
        }
        // Restore NPC command 10 arguments, clear the fourth argument and transfer map AI back to
        // the monster.
        let id = index as UnitId;
        if self.st.class_rules(id).class.flags[1] & NPC_STATE_FLAGS != 0 {
            let cmd = self.st.ai.cmd_if_not_exists(id, 10);
            cmd[1] = record.ai_argument as i32;
            cmd[2] = record.ai_argument2 as i32;
            cmd[3] = 0;
            if let Some(path) = record.map_ai.clone() {
                self.set_map_ai(id, path);
            }
        }
        // The class-specific state.
        let class_id = record.class_id;
        let boss6 = record.type_flags & type_flag::SUPERUNIQUE != 0 && record.boss_no == 6;
        if (CMD10_CLASSES.contains(&class_id) || boss6) && (record.ai_argument != 0 || record.ai_argument2 != 0) {
            let cmd = self.st.ai.cmd_if_not_exists(id, 10);
            cmd[1] = record.ai_argument as i32;
            cmd[2] = record.ai_argument2 as i32;
        }
        let base = self.st.class_rules(id).class.base_id;
        if let Some(&(_, number)) = AI_ARG_BASES.iter().find(|(b, _)| *b == base)
            && let Some(ai) = self.st.units[index].ai.as_mut()
        {
            // Restore the selected AI argument.
            let value = record.ai_argument as i32;
            match number {
                1 => ai.ai.arg0 = value,
                3 => ai.ai.arg2 = value,
                _ => {}
            }
        }
        let byte = record.ai_argument as u8;
        let unit = &mut self.st.units[index];
        match class_id {
            0x138 => {
                unit.components[10] = byte;
                unit.components[11] = byte;
            }
            0x137 => unit.components[10] = byte,
            _ => {}
        }
        if let Some(saved) = &record.colossal {
            let fight = &mut self.st.colossal;
            if let Some(slot) = fight.ancients.iter_mut().find(|slot| **slot == Some(saved.slot)) {
                *slot = Some(id);
                // A corpse belongs to its statue but never rejoins the living list.
                if let Some(living) = fight.living.iter_mut().find(|slot| **slot == saved.slot) {
                    *living = id;
                    // The second death may have occurred in another room.
                    self.st.combat.summon.set_flag(id, uflag::NOTC, fight.living.len() > 1);
                }
                unit.set(UA_ESCALATION, saved.escalation);
                unit.set(UA_DEFEATED, saved.defeated);
            } else if let Some(spirit) = fight.spirits.iter_mut().find(|slot| **slot == saved.slot) {
                *spirit = id;
                self.st.combat.summon.set_flag(id, uflag::NOXP, true);
                self.st.combat.summon.set_flag(id, uflag::NOTC, true);
            }
            if let Some(ai) = unit.ai.as_mut() {
                [ai.ai.arg0, ai.ai.arg1] = saved.arguments;
            }
        }
    }
}

#[test]
fn native_colossal_mixed_retirement_keeps_ai_progress_and_observes_other_room_deaths() {
    use super::SpawnSpec;
    use crate::{egress::frame::Game, monster::live_tests::fixture_rules};

    let rules = |class| {
        let mut rules = fixture_rules();
        rules.native_d2r = true;
        rules.class.id = class;
        rules
    };
    let game = Game::default();
    let spawns = [745, 746, 747, 750].map(|class| SpawnSpec {
        guid: class as u32, x: 100 + (class - 745) * 4, y: 100, seed: (17, 666), room: 0,
        class: Some(class), creation_level: None,
    });
    let mut area = Area::with_classes(rules(745), vec![rules(746), rules(747), rules(750)], &game, &[], &spawns, Default::default());
    area.st.colossal.spirits.push(3);
    area.st.colossal.summoned[2] = 1;
    area.st.units[3].ai.as_mut().unwrap().ai.arg0 = 3;
    let ai = &mut area.st.units[2].ai.as_mut().unwrap().ai;
    ai.arg0 = 123;
    ai.arg1 = 456;
    let save = SaveRules { save_monsters: true, restore: 1 };
    area.with_ctx(|ctx| ctx.on_colossal_death(0));
    let records = [2, 3].map(|id| area.save_or_free_monster(id, &save, &mut || 0).unwrap());
    assert!(records[0].notc);
    area.with_ctx(|ctx| ctx.on_colossal_death(1));
    assert_eq!(area.st.colossal.living, [2]);
    area.add_spawns_with_restores(&game, &spawns[2..], 1, &records);
    for record in &records {
        area.restore_monster(record, &|_| false);
    }
    assert_eq!(area.st.colossal.living, [4]);
    assert!(area.st.colossal.survivor);
    assert!(!area.st.combat.summon.has_flag(4, uflag::NOTC));
    let ai = &area.st.units[4].ai.as_ref().unwrap().ai;
    assert_eq!((ai.arg0, ai.arg1), (123, 456));
    assert_eq!(area.st.colossal.spirits, [5]);
    assert_eq!(area.st.units[5].ai.as_ref().unwrap().ai.arg0, 3);
    let spirit = area.save_or_free_monster(5, &save, &mut || 0).unwrap();
    area.with_ctx(|ctx| ctx.on_colossal_death(4));
    assert!(area.st.colossal.living.is_empty());
    assert!(area.st.colossal.spirits.is_empty());
    area.add_spawns_with_restores(&game, &spawns[3..], 1, &[spirit]);
    assert!(!area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.guid == spawns[3].guid));
}
