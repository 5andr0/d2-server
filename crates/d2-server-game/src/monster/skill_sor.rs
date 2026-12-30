//! Sorceress casting, persistent effects, movement, missile patterns and defensive events.

use std::io;

use super::*;
use crate::monster::hit::StateArgs;
use crate::monster::live::{EVENT_AI_THINK, EVENT_REMOVE_STATE};
use crate::monster::states::{Expire, StatList};
use super::summon::{PetCast, montype};

/// Freeze state.
pub(crate) const STATE_FREEZE: u32 = 1;
/// Inferno channel state.
pub(crate) const STATE_INFERNO: u32 = 12;
/// Burning state.
pub(crate) const STATE_BURNING: u32 = 115;
/// Object unit type.
pub(crate) const UNIT_OBJECT: u8 = 2;
/// Telekinesis sound for an item that cannot be picked up.
const TELEKINESIS_SOUND: u16 = 0x13;
/// Item types eligible for Telekinesis pickup.
const ITYPE_GOLD: i32 = 4;
const ITYPE_POTION: i32 = 9;
const ITYPE_SCROLL: i32 = 22;
const ITYPE_MISSILE_POTION: i32 = 38;
const ITYPE_KEY: i32 = 41;
const ITYPE_MISSILE: i32 = 56;
/// Skill and level recorded on a stat list.
pub(crate) const STAT_MODIFIER_SKILL: u32 = 350;
pub(crate) const STAT_MODIFIER_LEVEL: u32 = 351;
const STAT_MODIFIER_CAST_ID: u32 = 202;
const COLOSSAL_THUNDER_STORM: i32 = 414;
/// Life regeneration stat.
const STAT_HPREGEN: u32 = 74;
/// Resistance stat used for each damage element.
fn resist_stat(etype: i32) -> Option<u32> {
    match etype {
        1 => Some(39),
        2 => Some(41),
        3 => Some(37),
        4 => Some(43),
        5 => Some(45),
        _ => None,
    }
}

/// Periodic skill timer kind.
#[allow(unused_imports)]
pub(crate) use super::aura::EVENT_PERIODIC_SKILLS;

/// Difficulty table record size.
const DIFFICULTY_STRIDE: usize = 0x58;
/// State record size and group offset.
const STATES_STRIDE: usize = 0x3C;
const STATES_GROUP: usize = 0x1E;
/// Level record size and offsets for Teleport (0x04) and Quest (0x30).
const LEVELS_STRIDE: usize = 0x220;
const LEVELS_TELEPORT: usize = 4;
const LEVELS_QUEST: usize = 0x30;

/// The Sorceress table columns.
#[derive(Clone, Debug, Default)]
pub(crate) struct SorcRules {
    /// `MonsterFreezeDivisor` (0x14).
    pub(crate) freeze_divisor: i32,
    /// `StaticFieldMin` (0x40).
    pub(crate) static_field_min: i32,
    /// states.txt `group` per state.
    pub(crate) state_groups: Vec<i16>,
    /// levels.txt `Teleport` per level.
    pub(crate) level_teleport: Vec<u8>,
    /// Quest column at level record offset 0x30.
    pub(crate) level_quest: Vec<u8>,
    /// levels.txt `MonLvl[3]` (0x10) and `MonLvlEx[3]` (0x16) per level.
    pub(crate) level_mon_lvl: Vec<[[i16; 3]; 2]>,
}

/// Difficulty settings for the current area.
pub(crate) fn difficulty_columns(difficultylevels: &[u8], difficulty: u8) -> io::Result<SorcRules> {
    let (_, rows) = crate::preset_resources::table_records(difficultylevels, "difficultylevels.bin", DIFFICULTY_STRIDE)?;
    let row = rows
        .chunks_exact(DIFFICULTY_STRIDE)
        .nth(usize::from(difficulty))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "difficultylevels.bin has no row for the difficulty"))?;
    let at = |o: usize| i32::from_le_bytes(row[o..o + 4].try_into().unwrap());
    Ok(SorcRules { freeze_divisor: at(0x14), static_field_min: at(0x40), ..SorcRules::default() })
}

/// The states.txt groups and the levels.txt Teleport column.
pub(crate) fn load_tables(rules: &mut SorcRules, states: &[u8], levels: &[u8]) -> io::Result<()> {
    let (_, rows) = crate::preset_resources::table_records(states, "states.bin", STATES_STRIDE)?;
    rules.state_groups = rows.chunks_exact(STATES_STRIDE).map(|r| i16::from_le_bytes([r[STATES_GROUP], r[STATES_GROUP + 1]])).collect();
    let (_, rows) = crate::preset_resources::table_records(levels, "levels.bin", LEVELS_STRIDE)?;
    rules.level_teleport = rows.chunks_exact(LEVELS_STRIDE).map(|r| r[LEVELS_TELEPORT]).collect();
    rules.level_quest = rows.chunks_exact(LEVELS_STRIDE).map(|r| r[LEVELS_QUEST]).collect();
    let short = |r: &[u8], o: usize| i16::from_le_bytes([r[o], r[o + 1]]);
    rules.level_mon_lvl = rows
        .chunks_exact(LEVELS_STRIDE)
        .map(|r| [[0, 1, 2].map(|d| short(r, 0x10 + 2 * d)), [0, 1, 2].map(|d| short(r, 0x16 + 2 * d))])
        .collect();
    Ok(())
}

/// Unit event retained until its queue owner removes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UnitEvent {
    /// Event kind.
    pub(crate) kind: u8,
    pub(crate) skill: i32,
    pub(crate) level: i32,
    /// Item event handler selected by `auraeventfunc`.
    pub(crate) func: i32,
    /// Queue zero holds one-shot events.
    pub(crate) queue: i32,
    /// Aura state that owns the event.
    pub(crate) owner: i32,
}

/// The other unit of a dispatched event: a unit, a missile (event 0), or none (events 0xC/0xD).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Other {
    Unit(UnitId),
    Missile(u32),
    None,
}

/// What the Sorceress code did, for assertions next to the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SorcEvent {
    /// A start (`st`) or do function ran (`ok` its result).
    Skill { frame: u32, unit: UnitId, skill: i32, level: i32, func: i32, ok: bool },
    /// An item event handler ran.
    UnitEvent { frame: u32, kind: u8, unit: UnitId, func: i32, result: i32 },
    Teleport { frame: u32, unit: UnitId, from: (i32, i32), to: (i32, i32) },
    Freeze { frame: u32, victim: UnitId, until: i32 },
    Burn { frame: u32, victim: UnitId, rate: i32, until: i32 },
    /// Telekinesis item or object action. The pickup flag requests an inventory transfer.
    Telekinesis { frame: u32, player: UnitId, unit_type: u8, guid: u32, pick: bool },
    Absorb { frame: u32, unit: UnitId, absorbed: i32, mana: i32 },
    StaticField { frame: u32, unit: UnitId, victim: UnitId, drain: i32 },
    ThunderStrike { frame: u32, unit: UnitId, target: Option<UnitId> },
    Periodic { frame: u32, unit: UnitId, skill: i32, next: u32 },
}

/// The per-area Sorceress state.
#[derive(Clone, Debug, Default)]
pub(crate) struct SorcState {
    /// Persistent storms need an identity independent of the caster's later attacks.
    storm_serial: i32,
    /// Last location cast point.
    pub(crate) cursor: BTreeMap<UnitId, (i32, i32)>,
    /// Unit events in newest-first order.
    pub(crate) unit_events: BTreeMap<UnitId, Vec<UnitEvent>>,
    /// First two persistent skill parameters.
    pub(crate) params: BTreeMap<(UnitId, i32), [i32; 2]>,
    /// Players a Teleport moved since the last sync.
    pub(crate) teleported: BTreeSet<UnitId>,
    /// Room changes already sent to observers before the world walker catches up.
    pub(crate) notified_teleports: BTreeSet<UnitId>,
    /// Players whose location cast changed the path target since the last sync. Velocity packets
    /// 0x95 and 0x96 read this point.
    pub(crate) cast_sp1: BTreeSet<UnitId>,
    /// Last walk sync frame and whether that step changed cells.
    pub(crate) walk_flag: BTreeMap<UnitId, (u32, bool)>,
    pub(crate) log: Vec<SorcEvent>,
}

impl SorcState {
    /// Remove matching events by queue and owner.
    pub(crate) fn remove_events(&mut self, unit: UnitId, queue: i32, owner: i32) {
        if let Some(list) = self.unit_events.get_mut(&unit) {
            list.retain(|e| !(e.queue == queue && e.owner == owner));
        }
    }

    /// Prepend an aura event.
    pub(crate) fn add_event(&mut self, unit: UnitId, event: UnitEvent) {
        self.unit_events.entry(unit).or_default().insert(0, event);
    }
}

/// Weight the longer axis fully and the shorter by half.
pub(crate) fn distance_to_xy(from: (i32, i32), to: (i32, i32)) -> i32 {
    let (dx, dy) = ((to.0 - from.0).abs(), (to.1 - from.1).abs());
    (dx.min(dy) + 2 * dx.max(dy)) / 2
}

/// Schedule the next periodic tick one frame after an interval boundary.
pub(crate) fn periodic_frame(frame: u32, per: i32) -> u32 {
    let per = per.max(5) as u32;
    (frame.wrapping_sub(1) + per) / per * per + 1
}

/// Static Field drain before resistance, or `None` for an excluded target.
pub(crate) fn static_drain(hp: i32, max_hp: i32, minimum: i32, pct: i32, floor_pct: i32) -> Option<i32> {
    let hp = hp >> 8;
    if hp < 1 {
        return None;
    }
    if floor_pct != 0 && hp <= apply_percent(max_hp >> 8, floor_pct, 100) {
        return None;
    }
    let mut drain = apply_percent(hp, pct, 100);
    if hp - drain < 1 {
        drain = hp - 1;
    }
    drain <<= 8;
    Some(drain.max(minimum))
}

/// Absorb each positive field up to the available mana budget. Spend `absorbed * ratio / 16` mana
/// and return total absorption and remaining mana.
pub(crate) fn mana_absorb(fields: &mut [&mut i32], mut mana: i32, pct: i32, ratio: i32) -> (i32, i32) {
    let ratio = if ratio <= 0 { 1 } else { ratio };
    let mut total = 0;
    for v in fields.iter_mut() {
        if **v <= 0 {
            continue;
        }
        let absorb = apply_percent(**v, pct, 100).min(apply_percent(mana, 16, ratio));
        **v -= absorb;
        total += absorb;
        mana -= apply_percent(absorb, ratio, 16);
        if mana < 0 {
            mana = 0;
        }
    }
    (total, mana)
}

pub(super) fn missile_args(id: i32, skill: i32, level: i32, origin: Option<(i32, i32)>, aim: (i32, i32)) -> MissileArgs {
    MissileArgs { id: id as usize, skill, level, origin, aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None }
}

impl Ctx<'_> {
    fn sorc_log(&mut self, event: SorcEvent) {
        self.st.combat.sorc.log.push(event);
    }

    fn sorc_rules(&self) -> SorcRules {
        self.combat_rules().map(|r| r.sorc.clone()).unwrap_or_default()
    }

    pub(super) fn param(&self, unit: UnitId, skill: i32) -> [i32; 2] {
        self.st.combat.sorc.params.get(&(unit, skill)).copied().unwrap_or([0, 0])
    }

    pub(super) fn set_param(&mut self, unit: UnitId, skill: i32, k: usize, value: i32) {
        self.st.combat.sorc.params.entry((unit, skill)).or_insert([0, 0])[k] = value;
    }

    #[cfg(test)]
    pub(crate) fn in_town_at(&self, at: (i32, i32)) -> bool {
        let room = self.st.map.room_at(at.0, at.1);
        self.st.map.room_in_town(room)
    }

    /// Map grid index corresponding to `unit`'s room.
    pub(super) fn unit_map_room(&self, unit: UnitId) -> Option<RoomId> {
        let room = self.u(unit).room?;
        // Standalone areas share one collision grid across their logical rooms.
        Some(if !self.st.map_rooms && self.st.map.rooms.len() == 1 { 0 } else { room as usize })
    }

    /// Resolve the room containing `at` from `caster`'s room and its listed neighbors.
    pub(super) fn room_near(&self, caster: UnitId, at: (i32, i32)) -> Option<RoomId> {
        self.nearby_missile_room(self.unit_map_room(caster)?, at)
    }

    /// Whether `at` resolves to a town room from `caster`'s room.
    pub(crate) fn in_town_near(&self, caster: UnitId, at: (i32, i32)) -> bool {
        self.room_near(caster, at).is_some_and(|room| self.st.map.room_in_town(Some(room)))
    }

    pub(crate) fn unit_in_town(&self, unit: UnitId) -> bool {
        // Different acts can have rooms at the same coordinates.
        self.u(unit).room.is_some_and(|room| self.effect_room_in_town(room))
    }

    pub(super) fn flight_in_town(&self, flight: &Flight) -> bool {
        flight.room.is_some_and(|room| self.effect_room_in_town(room as u32))
    }

    /// Return the unit's current target if it is still registered in the live unit table
    /// and is not the unit itself.
    pub(super) fn live_target(&self, unit: UnitId) -> Option<UnitId> {
        use crate::item::generate::mode as item;

        let id = self.u(unit).target?;
        if id == unit {
            return None;
        }
        let target = self.st.units.get(id as usize)?;
        let current = target.path_target_ref()?;
        // Departing players retain a slot but no longer belong to the live unit table.
        if current.kind == UnitKind::Player && target.client.is_none() && target.room.is_none() {
            return None;
        }
        if current.kind == UnitKind::Item
            && (target.mode == u32::from(item::EQUIPMENT) || target.mode == u32::from(item::BELT))
        {
            return None;
        }
        (crate::monster::ai::AiHost::find_unit(self, target.kind, target.guid) == Some(id)).then_some(id)
    }

    /// Use the registered target unit's position or the last cast point, defaulting to the origin.
    pub(super) fn target_or_cursor(&self, unit: UnitId) -> (i32, i32) {
        self.live_target(unit).map_or_else(|| self.saved_cast_point(unit), |t| self.u(t).pos)
    }

    pub(super) fn saved_cast_point(&self, unit: UnitId) -> (i32, i32) {
        if self.u(unit).kind == UNIT_MONSTER {
            self.u(unit).path.dynamic.as_ref().map_or((0, 0), |p| (i32::from(p.target[0]), i32::from(p.target[1])))
        } else {
            self.st.combat.sorc.cursor.get(&unit).copied().unwrap_or((0, 0))
        }
    }

    // ---- start functions ----

    /// Dispatch Sorceress skill starts 11 through 14.
    pub(super) fn sorc_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match row.srvstfunc {
            11 => self.inferno_start(player, skill_id, level, &row),
            12 => self.telekinesis_start(player, skill_id, level, &row),
            13 => {
                // Thunder Storm starts with no previous target and a pending refresh.
                self.st.combat.sorc.params.insert((player, skill_id), [-1, 1]);
                true
            }
            14 => match self.u(player).room {
                None => false,
                Some(_) => {
                    let aim = self.ranged_release_aim(player);
                    if aim.0 == 0 || aim.1 == 0 {
                        false
                    } else if self.st.rules.native_d2r || row.native {
                        !self.in_town_near(player, aim)
                    } else {
                        // Hydra must resolve the point locally before paying the cast cost.
                        self.room_near(player, aim).is_some_and(|target| !self.st.map.room_in_town(Some(target)))
                    }
                }
            },
            _ => true,
        };
        let frame = self.now();
        self.sorc_log(SorcEvent::Skill { frame, unit: player, skill: skill_id, level, func: row.srvstfunc, ok });
        ok
    }

    /// Inferno requires initial mana for a new 20-frame channel. Continuing resets the timeout to
    /// six frames and runs one tick.
    fn inferno_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let channel = self.u(player).state(STATE_INFERNO);
        if !channel && self.u(player).stat(cstat::MANA) < i32::from(row.startmana) << 8 {
            return false;
        }
        if row.srvmissile[1] < 0 {
            return false;
        }
        let now = self.now() as i32;
        if self.u(player).kind == UNIT_MONSTER {
            let duration = self.skill_calc_value(player, row.calc[1], skill_id, level).max(1);
            self.set_param(player, skill_id, 0, now.wrapping_add(duration));
        }
        match self.u(player).states.by_state(STATE_INFERNO) {
            None => {
                let (kind, guid) = (self.u(player).kind, self.u(player).guid);
                let mut list = StatList::new(2, now + 0x14, kind, guid);
                list.state = STATE_INFERNO;
                list.expire = Expire::ClearStateSetFlag;
                self.set_event_kind(player, EVENT_REMOVE_STATE, (now + 0x14) as u32, 0, 0);
                self.um(player).states.attach(list);
                self.set_state(player, STATE_INFERNO, true);
                self.set_param(player, skill_id, 0, 0);
            }
            Some(index) => {
                // Rearm animation events with one frame of delay first.
                self.setup_anim_events_with_delay(player, 1);
                self.um(player).states.lists[index].set_timeout(now + 6);
                self.set_event_kind(player, EVENT_REMOVE_STATE, (now + 6) as u32, 0, 0);
                self.cast_inferno_tick(player, skill_id, level, row.srvmissile[1]);
            }
        }
        true
    }

    /// Arm Inferno on the first tick. Later ticks with a target launch a missile lasting at least
    /// one frame.
    fn cast_inferno_tick(&mut self, player: UnitId, skill_id: i32, level: i32, missile: i32) -> bool {
        let aim = self.ranged_release_aim(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        if self.param(player, skill_id)[0] != 0 {
            let calc = self.skill_row(skill_id).calc[0];
            let frames = self.skill_calc_value(player, calc, skill_id, level).max(1);
            let mut args = missile_args(missile, skill_id, level, None, aim);
            args.frames = Some(frames);
            self.creating_missile(player, &args);
        }
        self.set_param(player, skill_id, 0, 1);
        if self.u(player).kind != UNIT_MONSTER {
            self.setup_anim_events_with_delay(player, 1);
        } else {
            self.um(player).anim.gfx_frame = 0xB00;
            let end = self.param(player, skill_id)[0];
            let now = self.now();
            if (now as i32) < end && self.u(player).state(STATE_INFERNO) {
                self.remove_kind(player, EVENT_END_ANIM);
                self.set_event_kind(player, EVENT_MODE_CHANGE, now + 2, 4, 0);
            } else {
                self.on_inferno_expire(player);
            }
        }
        true
    }

    /// Clear Inferno and cancel mode changes. End the animation after the monster's channel
    /// recovery length, defaulting to one frame.
    fn on_inferno_expire(&mut self, unit: UnitId) {
        self.set_state(unit, STATE_INFERNO, false);
        self.remove_kind(unit, EVENT_MODE_CHANGE);
        let frames = if self.u(unit).kind == UNIT_MONSTER {
            u32::from(self.st.class_rules(unit).class.inferno_len)
        } else {
            1
        };
        let at = self.now() + frames;
        self.set_event_kind(unit, EVENT_END_ANIM, at, 0, 0);
    }

    /// st 12 `Telekinesis`: a target within `aurarangecalc`, attackable and outside town.
    fn telekinesis_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        // Resolve an area unit or use the static position of the targeted ground item or object.
        let target = self.u(player).target;
        let at = match target {
            Some(target) => self.u(target).pos,
            None => match self.static_skill_target(player) {
                Some((_, _, pos)) => pos,
                None => return false,
            },
        };
        let range = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        let a = self.u(player).pos;
        let (dx, dy) = (a.0 - at.0, a.1 - at.1);
        if dx * dx + dy * dy > range.wrapping_mul(range) {
            return false;
        }
        let Some(target) = target else { return true };
        self.u(target).kind > UNIT_MONSTER
            || (HitHost::can_attack(self, player, target) && !self.unit_in_town(target) && !self.unit_in_town(player))
    }

    /// The item (type 4) or object (type 2) target of `client command 0x06` with its static position.
    pub(crate) fn static_skill_target(&self, player: UnitId) -> Option<(u8, u32, (i32, i32))> {
        let summon = &self.st.combat.summon;
        if let Some(&guid) = summon.item_target.get(&player) {
            let loot = self.st.loot.as_ref()?;
            let index = loot.find(guid)?;
            return Some((crate::item::pickup::UNIT_ITEM, guid, loot.items[index].item.pos));
        }
        let &guid = summon.object_target.get(&player)?;
        let pos = summon.skill_objects.get(&guid)?.pos;
        Some((UNIT_OBJECT, guid, pos))
    }

    // ---- do functions ----

    /// Dispatch Sorceress effects 17 through 29, 144 and 151.
    pub(super) fn sorc_do(&mut self, player: UnitId, skill_id: i32, level: i32) {
        let func = i32::from(self.skill_row(skill_id).srvdofunc);
        self.sorc_do_func(player, skill_id, level, func);
    }

    /// The Sorceress do functions with an explicit `srvdofunc` (e.g. `ItemEffect` override 151).
    pub(super) fn sorc_do_func(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match func {
            17 => self.charged_bolt(player, skill_id, level, &row),
            18 => self.armor(player, skill_id, level, &row),
            19 => row.srvmissile[1] >= 0 && self.cast_inferno_tick(player, skill_id, level, row.srvmissile[1]),
            20 => self.static_field(player, skill_id, level, &row),
            21 => self.telekinesis(player, skill_id, level, &row),
            22 => self.nova(player, skill_id, level, &row),
            23 => self.energy_shield(player, skill_id, level, &row),
            24 => self.fire_wall(player, skill_id, level, &row),
            25 => self.enchant(player, skill_id, level, &row),
            26 => self.chain_lightning(player, skill_id, level, &row),
            27 => self.teleport(player, skill_id, level),
            28 => self.meteor(player, skill_id, level, &row),
            29 => self.thunder_storm(player, skill_id, level, &row),
            144 => self.hydra(player, skill_id, level, &row),
            151 => self.launch_offset_directional_missile(player, skill_id, level, &row),
            _ => false,
        };
        let frame = self.now();
        self.sorc_log(SorcEvent::Skill { frame, unit: player, skill: skill_id, level, func, ok });
        ok
    }

    /// Launch `calc[0]` bolts toward the target. Each wandering path uses the x coordinate plus
    /// its index as seed and lasts at most 0x4D frames.
    fn charged_bolt(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        let missile = self.charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        let count = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let start = self.u(player).pos;
        if count > 0 {
            let aim = self.ranged_release_aim(player);
            if aim.0 != 0 && aim.1 != 0 {
                for i in 0..count {
                    let args = missile_args(missile, skill_id, level, Some(start), aim);
                    self.creating_missile_with(player, &args, |ctx, guid| ctx.init_charged_bolt_path(guid, i));
                }
            }
        }
        true
    }

    /// Remove active states and lists in the same nonzero group. Keep the requested state unless
    /// removal alone was requested.
    pub(super) fn update_state_group(&mut self, unit: UnitId, state: i32, remove_only: bool) -> bool {
        let groups = self.sorc_rules().state_groups;
        let Some(&group) = groups.get(state as usize) else { return false };
        if group == 0 {
            return false;
        }
        let mut removed = false;
        for (s, &g) in groups.iter().enumerate() {
            if (s as i32 == state && !remove_only) || g != group || !self.u(unit).state(s as u32) {
                continue;
            }
            removed = true;
            self.set_state(unit, s as u32, false);
            if let Some(index) = self.u(unit).states.by_state(s as u32) {
                self.remove_stat_list(unit, index);
            }
        }
        removed
    }

    /// Return the timed list unless the state is invalid, the target rejects states or the same
    /// skill is active at a higher level.
    pub(super) fn state_with_expiry(&mut self, args: StateArgs) -> Option<usize> {
        let lower = self.u(args.target).states.by_state(args.state).is_some_and(|i| {
            let list = &self.u(args.target).states.lists[i];
            list.skill == args.skill && args.skill_level < list.skill_level
        });
        let target = args.target;
        let state = args.state;
        HitHost::set_state_with_expiry(self, args);
        if lower {
            return None;
        }
        self.u(target).states.by_state(state)
    }

    pub(super) fn skill_state(&mut self, unit: UnitId, target: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> Option<usize> {
        let duration = self.skill_calc_value(unit, row.auralencalc, skill_id, level);
        let args = StateArgs {
            unit,
            target,
            skill: skill_id as u32,
            skill_level: level,
            duration_frames: duration,
            stat: u32::MAX,
            skill_calc: 0,
            state: row.aurastate as u32,
        };
        self.state_with_expiry(args)
    }

    /// Apply up to six nonzero aura stats. Mirror attack rate into the other animation rate
    /// before refreshing speed.
    pub(super) fn set_aura_stats(&mut self, unit: UnitId, index: usize, skill_id: i32, level: i32, row: &SkillRow) {
        for k in 0..6 {
            let id = row.aurastat[k];
            if id < 0 {
                continue;
            }
            let value = self.skill_calc_value(unit, row.aurastatcalc[k], skill_id, level);
            if value == 0 {
                continue;
            }
            let list = &mut self.um(unit).states.lists[index];
            list.set_stat(id as u32, value, 0);
            if id as u32 == stat::ATTACKRATE {
                list.set_stat(stat::OTHER_ANIMRATE, value, 0);
            }
        }
        item_events::sync_state_item_events(self.st, unit, row.aurastat);
        self.update_anim_speed(unit);
    }

    /// Apply passive stats and record the skill and level.
    pub(super) fn set_passive_stats(&mut self, unit: UnitId, index: usize, skill_id: i32, level: i32, row: &SkillRow) {
        for k in 0..row.passivestat.len() {
            let id = row.passivestat[k];
            if id < 0 {
                continue;
            }
            let value = self.skill_calc_value(unit, row.passivecalc[k], skill_id, level);
            self.um(unit).states.lists[index].set_stat(id as u32, value, 0);
        }
        let list = &mut self.um(unit).states.lists[index];
        list.set_stat(STAT_MODIFIER_SKILL, skill_id, 0);
        list.set_stat(STAT_MODIFIER_LEVEL, level, 0);
        item_events::sync_state_item_events(self.st, unit, row.passivestat);
    }

    /// Replace queue-one events for this aura with up to three new handlers.
    pub(super) fn set_aura_events(&mut self, unit: UnitId, skill_id: i32, level: i32, row: &SkillRow) {
        if row.auraevent[0] < 0 {
            return;
        }
        self.st.combat.sorc.remove_events(unit, 1, row.aurastate);
        for k in 0..3 {
            if row.auraevent[k] < 0 {
                break;
            }
            let event = UnitEvent { kind: row.auraevent[k] as u8, skill: skill_id, level, func: row.auraeventfunc[k], queue: 1, owner: row.aurastate };
            self.st.combat.sorc.add_event(unit, event);
        }
    }

    /// Replace the active armor in the group and register the new timed bonuses and events.
    fn armor(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.aurastate < 0 {
            return false;
        }
        self.st.combat.do_done.insert(player);
        self.update_state_group(player, row.aurastate, true);
        let Some(index) = self.skill_state(player, player, skill_id, level, row) else { return false };
        self.set_aura_stats(player, index, skill_id, level, row);
        let index = self.u(player).states.by_state(row.aurastate as u32).unwrap_or(index);
        self.set_passive_stats(player, index, skill_id, level, row);
        self.set_aura_events(player, skill_id, level, row);
        true
    }

    /// do 23 (Energy Shield, Blaze): the state for `auralencalc` frames, the passive stats and
    /// the pair, the events. Blaze's trail runs from `blaze_path` on movement.
    fn energy_shield(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.aurastat[0] < -1 || row.aurastate < 0 {
            return false;
        }
        if self.st.rules.native_d2r && skill_hex::is_hex(skill_id) {
            self.update_state_group(player, row.aurastate, false);
        }
        let Some(index) = self.skill_state(player, player, skill_id, level, row) else { return false };
        self.set_passive_stats(player, index, skill_id, level, row);
        self.set_aura_events(player, skill_id, level, row);
        true
    }

    /// State 13 is Blaze only when a trail skill (do 23 with a second missile) grants it.
    pub(super) fn has_blaze(&self, unit: UnitId) -> bool {
        self.u(unit).state(STATE_BLAZE)
            && self.combat_rules().map(|r| &r.skills).filter(|s| !s.is_empty()).is_none_or(|skills| {
                skills.iter().any(|row| row.srvdofunc == 23 && row.srvmissile[1] >= 0 && row.aurastate == STATE_BLAZE as i32)
            })
    }

    /// Blaze checks movement before the step. The session has already moved the player, so use
    /// the previous step's flag and the current step's starting cell.
    pub(crate) fn walk_callback(&mut self, unit: UnitId, before: (i32, i32), after: (i32, i32), walking: bool) {
        let frame = self.now();
        let moved = before != after;
        let previous = self.st.combat.sorc.walk_flag.get(&unit).copied();
        if let Some((f, m)) = previous
            && f == frame
        {
            self.st.combat.sorc.walk_flag.insert(unit, (frame, m || moved));
            return;
        }
        self.st.combat.sorc.walk_flag.insert(unit, (frame, moved));
        let flag = previous.is_some_and(|(f, m)| m && f.wrapping_add(1) == frame);
        if flag && (walking || moved) && self.has_blaze(unit) {
            self.blaze_path(unit, before);
        }
    }

    /// Outside town, spawn the Blaze missile at the walker using the stored skill and a minimum
    /// level of one.
    pub(crate) fn blaze_path(&mut self, unit: UnitId, at: (i32, i32)) {
        let Some(index) = self.u(unit).states.by_state(STATE_BLAZE) else { return };
        // Read the list's base value on layer zero.
        let list = &self.u(unit).states.lists[index];
        let base = |stat: u32| list.stats.iter().find(|(k, _)| *k == stat << 16).map_or(0, |(_, v)| *v);
        let (skill_id, level) = (base(STAT_MODIFIER_SKILL), base(STAT_MODIFIER_LEVEL));
        let count = self.combat_rules().map_or(0, |r| r.skills.len()) as i32;
        if skill_id <= 0 || skill_id >= count {
            return;
        }
        let level = if level < 0 { 1 } else { level };
        let missile = self.skill_row(skill_id).srvmissile[1];
        if missile < 0 || self.missile_row(missile as usize).is_none() {
            return;
        }
        let room = self.st.map.room_at(at.0, at.1);
        if self.st.map.room_in_town(room) {
            return;
        }
        self.creating_missile(unit, &missile_args(missile, skill_id, level, Some(at), (0, 0)));
    }

    /// Enchant the targeted ally or fall back to the caster.
    fn enchant(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.aurastate < 0 {
            return false;
        }
        // Use the caster when the target is ineligible for allied effects.
        let target = match self.u(player).target {
            Some(t) if self.can_target_ally(player, t) => t,
            _ => player,
        };
        let Some(index) = self.skill_state(player, target, skill_id, level, row) else { return false };
        for k in 0..6 {
            let id = row.aurastat[k];
            if id < 0 {
                continue;
            }
            let value = self.skill_calc_value(player, row.aurastatcalc[k], skill_id, level);
            self.um(target).states.lists[index].set_stat(id as u32, value, 0);
        }
        item_events::sync_state_item_events(self.st, target, row.aurastat);
        true
    }

    /// Apply Static Field within the aura radius, approximating the filter with living attackable
    /// units.
    fn static_field(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let minimum = self.skill_calc_value(player, row.calc[1], skill_id, level);
        let pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let floor = if self.st.rules.expansion { self.sorc_rules().static_field_min } else { 0 };
        let length = self.skill_calc(player, |c| c.elemental_length(skill_id, level));
        let range = self.skill_calc_value(player, row.aurarangecalc, skill_id, level);
        if range <= 0 {
            return true;
        }
        // Visit targets within the aura radius.
        self.apply_area_effect(player, (0, 0), range, row.aurafilter as u32, false, |ctx, victim| {
            let (hp, max) = (ctx.u(victim).stat(stat::HITPOINTS), ctx.u(victim).stat(stat::MAXHP));
            let Some(drain) = static_drain(hp, max, minimum, pct, floor) else { return false };
            ctx.static_field_hit(player, victim, drain, length, row);
            true
        });
        true
    }

    /// Apply the calculated Static Field drain as damage.
    fn static_field_hit(&mut self, player: UnitId, victim: UnitId, drain: i32, length: i32, row: &SkillRow) {
        let mut drain = drain;
        if let Some(id) = resist_stat(row.etype) {
            let resist = self.u(victim).stat(id);
            if resist < 0 {
                drain = apply_percent(drain, 100, 100 - resist);
            }
        }
        let mut damage = Damage::default();
        let seed = &mut self.um(player).seed;
        skill_cast::append_damage(&mut damage, seed, row.etype, drain, length);
        damage.hit_class |= 0xD;
        damage.result_flags = 0x4001;
        self.apply_damage_to_unit(player, victim, &mut damage, true);
        self.get_hit_calculation(player, victim, &mut damage);
        let frame = self.now();
        self.sorc_log(SorcEvent::StaticField { frame, unit: player, victim, drain });
        self.log(Event::Hit { frame, attacker: player, victim, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
    }

    /// A player can lift an item or start interacting after paying for the cast.
    /// Check readiness at the action frame, before consuming the target or rolling damage.
    fn telekinesis_busy(&self, player: UnitId) -> bool {
        !self.st.rules.native_d2r && crate::monster::live::quest_hooks::player_trade_busy(self.st, player)
    }

    /// Telekinesis requires an attackable unit and both endpoints outside town. Roll knockback on
    /// the caster seed before applying skill damage and defense.
    fn telekinesis(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.u(player).kind != UNIT_PLAYER || self.telekinesis_busy(player) {
            return false;
        }
        let Some(target) = self.u(player).target else {
            return self.telekinesis_static(player);
        };
        self.st.combat.do_done.insert(player);
        if !HitHost::can_attack(self, player, target) || self.unit_in_town(target) || self.unit_in_town(player) {
            return false;
        }
        let knockback = ((self.um(player).seed.draw() % 100) as i32) < row.param[0];
        let mut damage = Damage::default();
        self.add_random_skill_damage(player, &mut damage, skill_id, level);
        self.set_damage_on_event(player, &mut damage, skill_id, level, row);
        damage.result_flags |= row.result_flags as u16;
        damage.hit_flags |= row.hit_flags;
        if row.hit_class != 0 {
            damage.hit_class = row.hit_class;
        }
        if knockback {
            damage.result_flags |= 9;
        }
        self.apply_damage_to_unit(player, target, &mut damage, true);
        self.get_hit_calculation(player, target, &mut damage);
        let frame = self.now();
        self.log(Event::Hit { frame, attacker: player, victim: target, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
        true
    }

    /// Classic world actions share a single order with scrolls and books.
    /// A preceding action can consume the item or replace the portal.
    pub(super) fn defer_telekinesis(&mut self, player: UnitId, skill: i32, level: i32) -> bool {
        use super::skill_base::{TelekinesisCast, WorldSkillUse};
        if !self.st.combat.ordered_object_casts || self.u(player).target.is_some() {
            return false;
        }
        let Some(client) = self.u(player).client else { return false };
        if self.st.combat.world_skill_uses.iter().any(|(_, req)| matches!(req, WorldSkillUse::Telekinesis(cast) if cast.player == player)) {
            return true;
        }
        let summon = &mut self.st.combat.summon;
        let item = summon.item_target.remove(&player);
        let object = summon.object_target.remove(&player);
        let (kind, guid) = match (item, object) {
            (Some(guid), _) => (crate::item::pickup::UNIT_ITEM, guid),
            (_, Some(guid)) => (UNIT_OBJECT, guid),
            _ => return false,
        };
        let cast = TelekinesisCast { player, skill, level, kind, guid };
        self.st.combat.world_skill_uses.push((client, WorldSkillUse::Telekinesis(cast)));
        true
    }

    pub(crate) fn release_telekinesis(
        &mut self,
        cast: super::skill_base::TelekinesisCast,
        object_present: bool,
    ) -> Option<super::skill_base::WorldSkillUse> {
        use super::skill_base::{TelekinesisCast, WorldSkillUse};
        let TelekinesisCast { player, skill, level, kind, guid } = cast;
        let result = if self.telekinesis_busy(player) || (kind == UNIT_OBJECT && !object_present) {
            None
        } else {
            self.telekinesis_effect(player, kind, guid)
        };
        let frame = self.now();
        let ok = result.is_some();
        self.sorc_log(SorcEvent::Skill { frame, unit: player, skill, level, func: 21, ok });
        self.finish_skill_action(player, skill, level, self.skill_row(skill), ok);
        match result {
            Some(_) if kind == UNIT_OBJECT => Some(WorldSkillUse::OperateObject(guid)),
            Some(true) => Some(WorldSkillUse::Pickup(guid)),
            _ => None,
        }
    }

    /// Hosts without ordered world actions handle a static target immediately.
    fn telekinesis_static(&mut self, player: UnitId) -> bool {
        let Some((kind, guid, _)) = self.static_skill_target(player) else { return false };
        self.st.combat.summon.item_target.remove(&player);
        self.st.combat.summon.object_target.remove(&player);
        let Some(pick) = self.telekinesis_effect(player, kind, guid) else { return false };
        if kind == UNIT_OBJECT {
            self.st.combat.summon.object_operates.push((player, guid));
        } else if pick && let Some(client) = self.u(player).client {
            self.st.combat.world_skill_uses.push((client, super::skill_base::WorldSkillUse::Pickup(guid)));
        }
        true
    }

    /// A missing target fails before the execution flag. A surviving target
    /// counts as an action even if the operation itself has no effect.
    fn telekinesis_effect(&mut self, player: UnitId, kind: u8, guid: u32) -> Option<bool> {
        use crate::item::generate::mode;
        let mut pick = false;
        if kind != UNIT_OBJECT {
            let loot = self.st.loot.as_ref()?;
            // A transfer to storage keeps the unit registered. Equipment and
            // belt slots invalidate the target, as does a fully merged stack.
            let item = loot.find(guid).map(|i| &loot.items[i].item).or_else(|| {
                loot.inventories.iter().flat_map(|inv| &inv.items).find(|item| item.guid == guid)
            })?;
            if matches!(item.mode, mode::EQUIPMENT | mode::BELT) {
                return None;
            }
            let tables = &loot.data.tables;
            pick = [ITYPE_SCROLL, ITYPE_GOLD, ITYPE_MISSILE_POTION, ITYPE_MISSILE, ITYPE_POTION, ITYPE_KEY]
                .into_iter().any(|t| tables.is_a(item.class_id, t));
            if !pick {
                attach_player_sound(self.st, player, TELEKINESIS_SOUND);
            }
        }
        self.st.combat.do_done.insert(player);
        let frame = self.now();
        self.sorc_log(SorcEvent::Telekinesis { frame, player, unit_type: kind, guid, pick });
        Some(pick)
    }

    /// Roll skill damage from the minimum up to the exclusive maximum on the unit seed.
    pub(crate) fn add_random_skill_damage(&mut self, unit: UnitId, damage: &mut Damage, skill_id: i32, level: i32) {
        if self.combat_rules().is_none_or(|r| skill_id < 0 || skill_id as usize >= r.skills.len()) {
            return;
        }
        let (min, max) = self.skill_calc(unit, |c| (c.calc_min_damage(skill_id, level), c.calc_max_damage(skill_id, level)));
        let roll = self.um(unit).seed.draw_below(max.wrapping_sub(min)) as i32;
        damage.phys = damage.phys.wrapping_add(roll.wrapping_add(min));
    }

    /// Spawn three Hydra heads around a valid point outside town. Each gets its own class, skill,
    /// buffs and shared expiry. Hirelings cast through their owners.
    fn hydra(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        const DX: [i32; 3] = [-1, 0, 1];
        const DY: [i32; 3] = [-1, 0, -1];
        let (class, mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = row.pettype as u8 as i8 as i32;
        if pet_type < 0 || pet_type >= self.pet_type_count() {
            return false;
        }
        let at = self.ranged_release_aim(player);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        let Some(room) = self.room_near(player, at) else {
            return false;
        };
        if self.st.map.room_in_town(Some(room)) {
            return false;
        }
        let mut owner = player;
        if self.u(player).kind == UNIT_MONSTER && self.is_hireling(player) {
            owner = self.ai_owner(player).unwrap_or(player);
        }
        let expire = self.now() as i32 + missile_druid::skill_range(row, level);
        let skill_calc = self.skill_calc_value(owner, row.petmax, skill_id, level);
        let mut ok = false;
        for i in 0..3 {
            let cast = PetCast { owner, class: class + i as i32, mode, flags: 1, at: (at.0 + DX[i], at.1 + DY[i]), pet_type, skill_calc, function_id: 0 };
            let Some(pet) = self.create_summon(cast) else { continue };
            self.st.combat.skill_levels.entry(pet).or_default().insert(skill_id, level);
            self.apply_summon_buffs(owner, pet, skill_id, level, 0);
            ok = true;
            if let Some(ai) = self.um(pet).ai.as_mut() {
                ai.ai.arg0 = expire;
            }
            if self.u(owner).kind == UNIT_MONSTER {
                let alignment = crate::monster::ai::AiHost::alignment(self, owner);
                crate::monster::live::quest_hooks::set_alignment(self.st, pet, alignment, true);
            }
        }
        ok
    }

    /// Launch Nova or Frost Nova missiles in a 64-point ring around the caster.
    fn nova(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        let missile = self.charge_up_missile(player, skill_id);
        if missile < 0 {
            return false;
        }
        let Some(mrow) = self.missile_row(missile as usize) else { return false };
        let extra = self.skill_calc_value(player, row.calc[0], skill_id, level);
        // Use unshifted base velocity plus `VelLev * lvl / 8`.
        let velocity = (mrow.vel_lev * level) / 8 + mrow.vel + extra;
        let at = self.u(player).pos;
        for k in 0..64 {
            let aim = (at.0 + missile_fns::SPREAD_X[k], at.1 + missile_fns::SPREAD_Y[k]);
            let mut args = missile_args(missile, skill_id, level, Some(at), aim);
            if velocity != 0 {
                args.velocity = Some(velocity << 8);
            }
            self.creating_missile(player, &args);
        }
        true
    }

    /// Cast clearance uses a square of the missile's size, starting from the caster's room.
    pub(super) fn check_missile_collision(&mut self, player: UnitId, missile: i32) -> Option<(i32, i32)> {
        let size = self.missile_row(missile as usize)?.size as u32;
        let caster = self.u(player);
        let room = self.st.map.room_at_near(Some(caster.room? as usize), caster.pos.0, caster.pos.1)?;
        let aim = self.ranged_release_aim(player);
        if aim.0 == 0 || aim.1 == 0 {
            return None;
        }
        (self.st.map.check_vector(Some(room), aim.0, aim.1, size, size, 5) == 0).then_some(aim)
    }

    /// do 24 `FireWall`: two `srvmissile[1]` makers (flags 0x21) at the target point heading
    /// both ways along the perpendicular of the cast line, then `srvmissile[2]` (flags 1) on
    /// the point.
    fn fire_wall(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.srvmissile[1] < 0 {
            return false;
        }
        let Some((tx, ty)) = self.check_missile_collision(player, row.srvmissile[1]) else { return false };
        if self.in_town_near(player, (tx, ty)) {
            return false;
        }
        let (ux, uy) = self.u(player).pos;
        for aim in [(tx - (uy - ty), ux - tx + ty), (uy - ty + tx, ty - (ux - tx))] {
            let args = missile_args(row.srvmissile[1], skill_id, level, Some((tx, ty)), aim);
            self.creating_missile(player, &args);
        }
        if row.srvmissile[2] >= 0 {
            let args = missile_args(row.srvmissile[2], skill_id, level, Some((tx, ty)), (tx, ty));
            self.creating_missile(player, &args);
        }
        true
    }

    /// Launch Chain Lightning toward the target with `calc[0]` remaining jumps.
    fn chain_lightning(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        if row.srvmissile[1] < 0 {
            return false;
        }
        let aim = self.ranged_release_aim(player);
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let args = missile_args(row.srvmissile[1], skill_id, level, None, aim);
        let Some(guid) = self.creating_missile(player, &args) else { return false };
        let chain = self.skill_calc_value(player, row.calc[0], skill_id, level);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.0 = chain;
        }
        true
    }

    /// Meteor and Blizzard place the missile at the target after checking collision.
    pub(super) fn meteor(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        if row.srvmissile[1] < 0 {
            return false;
        }
        let Some(aim) = self.check_missile_collision(player, row.srvmissile[1]) else { return false };
        self.create_missile_at_target(player, row.srvmissile[1], skill_id, level, aim).is_some()
    }

    pub(super) fn create_missile_at_target(&mut self, player: UnitId, missile: i32, skill_id: i32, level: i32, at: (i32, i32)) -> Option<u32> {
        if distance_to_xy(self.u(player).pos, at) > 0x64 {
            return None;
        }
        let args = missile_args(missile, skill_id, level, Some(at), at);
        self.creating_missile(player, &args)
    }

    fn colossal_storm(&self, caster: UnitId, skill: i32, row: &SkillRow) -> bool {
        skill == COLOSSAL_THUNDER_STORM && self.st.rules.native_d2r && row.native && self.u(caster).kind == UNIT_MONSTER
    }

    /// Each strike inherits the original cast even after the monster has selected another skill.
    pub(super) fn thunder_storm_bolt(&mut self, caster: UnitId, skill: i32, level: i32, row: &SkillRow, pos: (i32, i32)) -> Option<u32> {
        let guid = self.create_missile_at_target(caster, row.srvmissile[1], skill, level, pos)?;
        if self.colossal_storm(caster, skill, row) {
            let states = &self.u(caster).states;
            let id = states.by_state(row.aurastate as u32)
                .map(|index| &states.lists[index])
                .filter(|list| list.skill == skill as u32)
                .map_or(0, |list| list.base(STAT_MODIFIER_CAST_ID));
            if id != 0 && let Some(flight) = self.st.combat.flights.get_mut(&guid) {
                flight.stats.insert(STAT_MODIFIER_CAST_ID, id);
            }
        }
        Some(guid)
    }

    /// Start or refresh Thunder Storm on cast. Periodic strikes advance through nearby GUIDs even
    /// when town prevents a launch. Resolve each missile immediately and send the skill update.
    fn thunder_storm(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if row.srvmissile[1] < 0 || row.aurastate < 0 {
            return false;
        }
        let [p1, p2] = self.param(player, skill_id);
        if !self.u(player).state(row.aurastate as u32) || p2 != 0 {
            if let Some(index) = self.skill_state(player, player, skill_id, level, row) {
                if self.colossal_storm(player, skill_id, row) {
                    // A refresh can reuse the list. Only a successful cast advances the ID.
                    let id = self.st.combat.sorc.storm_serial.wrapping_add(1).max(1);
                    self.st.combat.sorc.storm_serial = id;
                    self.um(player).states.lists[index].set_stat(STAT_MODIFIER_CAST_ID, id, 0);
                }
                let list = &mut self.um(player).states.lists[index];
                list.set_stat(STAT_MODIFIER_SKILL, skill_id, 0);
                list.set_stat(STAT_MODIFIER_LEVEL, level, 0);
            }
        } else {
            let next = self.next_area_target_by_guid(player, (0, 0), row.param[6], 3, p1 as u32);
            let frame = self.now();
            match next {
                Some(target) => {
                    if !self.unit_in_town(target) && !self.unit_in_town(player) {
                        let pos = self.u(target).pos;
                        if let Some(guid) = self.thunder_storm_bolt(player, skill_id, level, row, pos) {
                            self.hits(guid, Some(target), true);
                            if self.st.combat.flights.contains_key(&guid) {
                                self.retire(guid, pos, Retire::Expired);
                            }
                            self.send_unit_message(player, Some(target), skill_id as u16, level as u16, 0, 0, 0);
                        }
                        self.sorc_log(SorcEvent::ThunderStrike { frame, unit: player, target: Some(target) });
                    }
                    let tguid = self.u(target).guid;
                    self.set_param(player, skill_id, 0, tguid as i32);
                }
                None => {
                    self.set_param(player, skill_id, 0, -1);
                    self.sorc_log(SorcEvent::ThunderStrike { frame, unit: player, target: None });
                }
            }
        }
        self.set_param(player, skill_id, 1, 0);
        true
    }

    /// Level rule 0 forbids teleporting. Rule 2 checks the line to the requested
    /// point before the separate search for a free landing.
    pub(super) fn teleport(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let _ = (skill_id, level);
        let aim = self.ranged_release_aim(player);
        if !self.teleport_to(player, aim) {
            return false;
        }
        // Followers use the resolved landing after the caster's visibility and history updates.
        let caster = self.u(player);
        if caster.kind == UNIT_PLAYER && let Some(room) = caster.room {
            self.relocate_pets(player, caster.pos, room);
        }
        true
    }

    pub(super) fn teleport_to(&mut self, player: UnitId, aim: (i32, i32)) -> bool {
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let rules = self.sorc_rules();
        let src_level = self
            .u(player)
            .room
            .and_then(|r| self.st.ai.rooms.get(&r).map(|room| room.level))
            .unwrap_or(self.st.combat.level_id);
        let rule = rules.level_teleport.get(src_level as usize).copied().unwrap_or(1);
        if rule == 0 {
            return false;
        }
        if rule == 2 && crate::monster::live::ai_view::collides_to(self.st, self.u(player), aim.0, aim.1, 0x804) {
            return false;
        }
        let from = self.u(player).pos;
        let old_room = self.st.map.room_at(from.0, from.1);
        let room = self.st.map.room_at(aim.0, aim.1).or_else(|| self.st.map.find_better_nearby_room(old_room, aim.0, aim.1));
        if room.is_none() {
            return false;
        }
        let size = size_x(self.st, self.u(player));
        // The landing mask includes unit presence. Keep the caster's center
        // occupied until the destination footprint has cleared the search.
        let mut point = [aim.0, aim.1];
        let found = crate::world::free_coords::with_neighbour_rooms(&self.st.map, room, &mut point, size, 0x1C09, false);
        let Some(room_idx) = found else { return false };
        let to = (point[0], point[1]);
        crate::monster::live::PLAYER_FOOTPRINT.remove(&mut self.st.map, old_room, from.0, from.1);
        crate::monster::live::PLAYER_FOOTPRINT.add(&mut self.st.map, Some(room_idx), to.0, to.1);
        // Reveal the destination map tile to the player.
        if let Some(client) = self.u(player).client
            && let Some(r) = self.st.map.rooms.get(room_idx)
        {
            let dest_level = self
                .st
                .ai
                .rooms
                .get(&(room_idx as u32))
                .map(|room| room.level)
                .unwrap_or(self.st.combat.level_id);
            let reveal = d2_gs::d2gs_messages::ServerMessage::RoomAdd(d2_gs::d2gs_messages::s2c::RoomAdd {
                x: r.x0.div_euclid(5) as u16,
                y: r.y0.div_euclid(5) as u16,
                area: dest_level as u8,
            })
            .encode();
            self.st.combat.direct.push((client, reveal));
            // Reveal the landing before notifying observers of this relocation.
            if let Some(game) = self.game.as_deref_mut() {
                flush_direct(self.st, game);
            }
        }
        // Standalone areas share one collision grid across their logical rooms.
        let unit = self.u(player);
        let destination = if self.st.map_rooms || self.st.map.rooms.len() != 1 {
            Some(room_idx as u32)
        } else {
            unit.room
        };
        let previous = unit.room;
        // Reserve the player's place among timer updates now. A room change
        // replaces even an earlier link in the old room.
        if let Some(client) = unit.client
            && (destination != unit.room
                || unit.update_link == 0 && self.game.as_deref().is_none_or(|game| !game.clients[client].linked))
        {
            if let Some(game) = self.game.as_deref() {
                self.st.link_marks.insert(player as usize, crate::egress::frame::link_mark(game));
            }
            self.um(player).update_link = crate::unit_guids::next_room_link();
        }
        let u = self.um(player);
        u.pos = to;
        // A later target scan in this frame sees the new room's insertion order.
        u.sync_player_room(destination);
        // Reset the dynamic path so pending knockback cannot move the unit back after
        // teleporting.
        u.path.dynamic = None;
        self.st.combat.knockback.remove(&player);
        self.st.combat.knockback_ended.remove(&player);
        self.st.combat.sorc.teleported.insert(player);
        // Another caster can act before the world copies positions back to its paths.
        // Finish this caster's visibility changes before that next map reveal.
        let caster = &self.st.units[player as usize];
        if let (Some(client), Some(new), Some(game)) = (caster.client, destination, self.game.as_deref_mut())
            && previous != destination
        {
            crate::world::transition::teleport_visibility(game, self.st, caster, client, previous, new);
            self.st.combat.sorc.notified_teleports.insert(player);
        }
        self.record_relocation(player, to);
        let frame = self.now();
        self.sorc_log(SorcEvent::Teleport { frame, unit: player, from, to });
        true
    }

    // ---- periodic skills ----

    // The aura module schedules and dispatches periodic skill effects.

    // ---- unit events ----

    /// Launch the directional missile with the supplied offset and store `calc[0]` in `TargetX`.
    fn launch_offset_directional_missile(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let id = row.srvmissile[1];
        if id < 0 || self.missile_row(id as usize).is_none() {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let target_x = self.skill_calc_value(player, row.calc[0], skill_id, level);
        let pos = self.u(player).pos;
        let tracked = if self.u(player).kind == UNIT_PLAYER {
            self.u(player).target.is_some()
        } else {
            self.u(player).path.dynamic.as_ref().is_some_and(|p| p.target_unit.is_some())
        };
        let (dx, dy, aim) = if !tracked {
            match self.u(player).target {
                Some(t) => {
                    let tp = self.u(t).pos;
                    (tp.0 - pos.0, tp.1 - pos.1, tp)
                }
                None => (0, 0, self.saved_cast_point(player)),
            }
        } else if let Some(t) = self.get_target_ex(player) {
            let tp = self.u(t).pos;
            (tp.0 - pos.0, tp.1 - pos.1, tp)
        } else {
            let path = &self.u(player).path;
            let [x, y] = path.dynamic.as_ref().map_or(path.walk_target, |p| p.target);
            (0, 0, (i32::from(x), i32::from(y)))
        };
        if aim.0 == 0 || aim.1 == 0 {
            return false;
        }
        let origin = (pos.0 + dx, pos.1 + dy);
        let args = missile_args(id, skill_id, level, Some(origin), aim);
        let Some(guid) = self.creating_missile(player, &args) else { return false };
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.0 = target_x;
        }
        true
    }

    /// Dispatch matching events newest first. Remove one-shot entries after use and return the
    /// last result.
    pub(crate) fn dispatch_sorc_events(&mut self, kind: u8, unit: UnitId, other: Other, mut damage: Option<&mut Damage>) -> i32 {
        let Some(events) = self.st.combat.sorc.unit_events.get(&unit).cloned() else { return 0 };
        let mut result = 0;
        for event in events.into_iter().filter(|e| e.kind == kind) {
            // An earlier callback may have removed it (flag 2).
            let live = self.st.combat.sorc.unit_events.get(&unit).is_some_and(|l| l.contains(&event));
            if !live {
                continue;
            }
            result = match event.func {
                1 => self.launch_missile_on_owner(unit, other, event),
                2 => self.apply_freeze_damage(unit, other, damage.as_deref_mut(), event),
                3 => self.apply_hit_damage(unit, other, event),
                24 => self.sor_aura_mana_absorb(unit, other, damage.as_deref_mut(), event),
                25 => self.cyclone_armor_absorb(unit, other, damage.as_deref_mut(), event),
                33 | 34 if self.st.rules.native_d2r && event.skill == skill_sigil::DEATH => {
                    self.sigil_event(unit, damage.as_deref_mut(), event)
                }
                36 | 37 | 39 | 40 if self.st.rules.native_d2r => self.hex_event(unit, other, damage.as_deref_mut(), event),
                38 if self.st.rules.native_d2r && event.skill == skill_pet::HEALTH_LINK => {
                    self.health_link_event(unit, other, damage.as_deref_mut(), event)
                }
                4 | 5 | 22 | 23 | 26 | 27 => self.nec_event(unit, other, damage.as_deref_mut(), event).unwrap_or(0),
                _ => self.item_event(kind, unit, other, damage.as_deref_mut(), event).unwrap_or(0),
            };
            if event.queue == 0
                && let Some(list) = self.st.combat.sorc.unit_events.get_mut(&unit)
                && let Some(i) = list.iter().position(|e| *e == event)
            {
                list.remove(i);
            }
            let frame = self.now();
            self.sorc_log(SorcEvent::UnitEvent { frame, kind, unit, func: event.func, result });
        }
        result
    }

    /// When the incoming missile has flag 0x200, retaliate against its attackable owner.
    fn launch_missile_on_owner(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Missile(guid) = other else { return 0 };
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return 0 };
        let owner = flight.owner;
        if !self.missile_owner_present(owner) || !HitHost::can_attack(self, unit, owner) {
            return 0;
        }
        let row = self.skill_row(event.skill);
        let id = row.srvmissile[1];
        if id < 0 {
            return 0;
        }
        let level = if event.level < 0 { 1 } else { event.level };
        let Some(hit_row) = self.missile_row(flight.missile) else { return 0 };
        if hit_row.flags & 0x200 == 0 {
            return 0;
        }
        let (from, aim) = (self.u(unit).pos, self.u(owner).pos);
        let args = missile_args(id, event.skill, level, Some(from), aim);
        self.creating_missile(unit, &args);
        1
    }

    /// Frozen Armor freezes a player or monster that dealt physical damage for `calc[0]` frames.
    fn apply_freeze_damage(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if !matches!(self.u(target).kind, UNIT_PLAYER | UNIT_MONSTER) {
            return 0;
        }
        if damage.is_none_or(|d| d.phys <= 0) {
            return 0;
        }
        let Some(row) = self.combat_rules().and_then(|rules| rules.skills.get(event.skill as usize)).copied() else {
            return 0;
        };
        let mut freeze = Damage { result_flags: 0x20, ..Damage::default() };
        freeze.frz_len = self.skill_calc_value(unit, row.calc[0], event.skill, event.level);
        self.apply_damage_to_unit(unit, target, &mut freeze, true);
        // The attacking unit receives the overlay even when it can only be chilled.
        self.set_unit_overlay(target, row.cltoverlaya);
        1
    }

    /// Shiver Armor returns skill damage with hit class 0xD and result 0x4021.
    fn apply_hit_damage(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if !matches!(self.u(target).kind, UNIT_PLAYER | UNIT_MONSTER) {
            return 0;
        }
        let row = self.skill_row(event.skill);
        let mut damage = Damage::default();
        self.set_damage_on_event(unit, &mut damage, event.skill, event.level, &row);
        damage.hit_class |= 0xD;
        damage.result_flags = 0x4021;
        self.apply_damage_to_unit(unit, target, &mut damage, true);
        self.get_hit_calculation(unit, target, &mut damage);
        let frame = self.now();
        self.log(Event::Hit { frame, attacker: unit, victim: target, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
        1
    }

    /// Energy Shield absorbs a percentage of damage up to available mana. Include leech fields
    /// only against non-hireling monsters and remove the shield when mana runs out.
    fn sor_aura_mana_absorb(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Some(damage) = damage else { return 0 };
        let row = self.skill_row(event.skill);
        if row.aurastate < 0 {
            return 0;
        }
        if self.u(unit).states.by_state(row.aurastate as u32).is_none() {
            return 0;
        }
        let pct = self.skill_calc_value(unit, row.calc[0], event.skill, event.level);
        if pct <= 0 {
            return 0;
        }
        let ratio = self.skill_calc_value(unit, row.calc[1], event.skill, event.level);
        let mana = self.u(unit).stat(cstat::MANA);
        let monster_only = match other {
            Other::Unit(t) => self.u(t).kind == UNIT_MONSTER && !self.is_hireling(t),
            Other::Missile(_) | Other::None => true,
        };
        let (absorbed, left) = if monster_only {
            let mut fields = [
                &mut damage.phys,
                &mut damage.fire,
                &mut damage.ltng,
                &mut damage.cold,
                &mut damage.mag,
                &mut damage.life_leech,
                &mut damage.mana_leech,
                &mut damage.stam_leech,
            ];
            mana_absorb(&mut fields, mana, pct, ratio)
        } else {
            let mut fields = [&mut damage.phys, &mut damage.fire, &mut damage.ltng, &mut damage.cold, &mut damage.mag];
            mana_absorb(&mut fields, mana, pct, ratio)
        };
        self.um(unit).set(cstat::MANA, left);
        // The last hit still flashes on the shield, even when it spends the remaining mana.
        if absorbed > 0 && row.prgoverlay >= 0 {
            let source = match other {
                Other::Unit(t) => Some(self.u(t).pos),
                Other::Missile(guid) => self.st.combat.flights.get(&guid).map(|flight| cell(flight.fixed)),
                Other::None => None,
            };
            if let Some(pos) = source {
                let dir = super::super::direction_to(self.u(unit).pos, pos);
                self.set_unit_overlay(unit, row.prgoverlay + mon_skill::direction_octant(dir) as i32);
            }
        }
        let frame = self.now();
        self.sorc_log(SorcEvent::Absorb { frame, unit, absorbed, mana: left });
        if left > 0 {
            return 1;
        }
        match self.u(unit).states.by_state(row.aurastate as u32) {
            Some(i) => self.remove_stat_list(unit, i),
            None => self.set_state(unit, row.aurastate as u32, false),
        }
        1
    }

    // ---- freeze and burning ----

    /// Freeze the victim for the requested duration.
    pub(crate) fn apply_freeze(&mut self, attacker: UnitId, frames: i32, victim: UnitId) {
        if frames <= 0 {
            return;
        }
        let kind = self.u(victim).kind;
        if kind == UNIT_PLAYER {
            return self.apply_cold(attacker, frames, victim);
        }
        if kind != UNIT_MONSTER || self.u(victim).state(STATE_UNINTERRUPTABLE) {
            return;
        }
        // Bosses, uniques and hirelings receive cold instead.
        if self.marked_boss(victim) || self.check_monster_type(victim, montype::UNIQUE) || self.is_hireling(victim) {
            return self.apply_cold(attacker, frames, victim);
        }
        let d = usize::from(self.st.rules.difficulty.min(2));
        if self.st.class_rules(victim).class.cold_effect[d] >= 0 {
            return;
        }
        let divisor = self.sorc_rules().freeze_divisor;
        let frames = if divisor != 0 { frames / divisor } else { frames };
        let now = self.now() as i32;
        let mut expire = now.wrapping_add(frames);
        match self.u(victim).states.by_state(STATE_FREEZE) {
            None => {
                self.set_state(victim, STATE_FREEZE, true);
                let (owner_type, owner_guid) = (self.u(attacker).kind, self.u(attacker).guid);
                let mut list = StatList::new(2, expire, owner_type, owner_guid);
                list.state = STATE_FREEZE;
                list.expire = Expire::ResumeAi;
                self.um(victim).states.attach(list);
            }
            Some(index) => {
                let timeout = self.u(victim).states.lists[index].timeout;
                if timeout < expire {
                    self.um(victim).states.lists[index].set_timeout(expire);
                } else {
                    expire = timeout;
                }
            }
        }
        self.set_event_kind(victim, EVENT_REMOVE_STATE, expire as u32, 0, 0);
        self.remove_kind(victim, EVENT_AI_THINK);
        self.set_event_kind(victim, EVENT_AI_THINK, (now + frames + 1) as u32, 0, 0);
        let frame = self.now();
        self.sorc_log(SorcEvent::Freeze { frame, victim, until: expire });
    }

    /// Burning applies negative life regeneration until expiry. Replace an existing rate only
    /// with an equal or stronger one.
    pub(crate) fn apply_burning(&mut self, attacker: UnitId, rate: i32, frames: i32, victim: UnitId) {
        if frames <= 0 || rate <= 0 || (self.u(victim).kind == UNIT_PLAYER && self.u(victim).god_mode) {
            return;
        }
        let now = self.now();
        if self.u(victim).kind == UNIT_MONSTER {
            self.remove_kind(victim, EVENT_STAT_REGEN);
            self.set_event_kind(victim, EVENT_STAT_REGEN, now + 1, 0, 0);
        }
        let end = (now as i32).wrapping_add(frames);
        match self.u(victim).states.by_state(STATE_BURNING) {
            None => {
                self.set_state(victim, STATE_BURNING, true);
                let (owner_type, owner_guid) = (self.u(attacker).kind, self.u(attacker).guid);
                let mut list = StatList::new(2, end, owner_type, owner_guid);
                list.set_stat(STAT_HPREGEN, -rate, 0);
                list.state = STATE_BURNING;
                list.expire = Expire::Default;
                self.um(victim).states.attach(list);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, end as u32, 0, 0);
            }
            Some(index) => {
                let list = &self.u(victim).states.lists[index];
                let cur = list.stats.iter().find(|(k, _)| *k == STAT_HPREGEN << 16).map_or(0, |(_, v)| *v);
                if !(-rate == cur || rate > -cur) {
                    return;
                }
                let list = &mut self.um(victim).states.lists[index];
                list.set_timeout(end);
                list.set_stat(STAT_HPREGEN, -rate, 0);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, end as u32, 0, 0);
            }
        }
        let frame = self.now();
        self.sorc_log(SorcEvent::Burn { frame, victim, rate, until: end });
    }

    /// Clear the state and combat, return to neutral and resume monster decisions after the AI
    /// delay, defaulting to 15 frames.
    pub(crate) fn resume_ai_expire(&mut self, unit: UnitId, state: u32) {
        self.set_state(unit, state, false);
        if self.u(unit).kind != UNIT_MONSTER {
            return;
        }
        self.change_anim_mode(unit, mode::NEUTRAL);
        let d = usize::from(self.st.rules.difficulty.min(2));
        let delay = i32::from(self.st.class_rules(unit).class.aidel[if self.st.rules.multiplayer { d } else { 0 }]);
        let delay = if delay <= 0 { 0xF } else { delay };
        self.remove_kind(unit, EVENT_AI_THINK);
        let frame = self.now() + delay as u32;
        self.set_event_kind(unit, EVENT_AI_THINK, frame, 0, 0);
    }

    /// Point and unit swings use the same equipped Attack1 record and starting frame.
    pub(in crate::monster::live) fn human_melee_animation(&mut self, player: UnitId, arms: &Arms) -> (AnimState, u32) {
        let rate = self.skill_attack_rate(player, skill::ATTACK, arms);
        let speed = anim::player_attack_speed(&arms.attack, rate);
        let bonus = anim::player_frame_bonus(self.u(player).class, arms.weapon_anim_class);
        (AnimState::init(arms.attack.clone(), speed), bonus)
    }

    /// Attack a point using weapon or form timing. Bows and crossbows check ammunition and fire
    /// on the action frame. Melee-only states require a unit target at startup.
    fn start_attack_at_xy(&mut self, player: UnitId, x: i32, y: i32, arms: &Arms) {
        self.barb_idle(player);
        self.st.combat.sorc.cursor.insert(player, (x, y));
        self.st.combat.sorc.cast_sp1.insert(player);
        let class = self.u(player).class;
        let melee_only = self.any_state_flag(player, shapeshift::STATE_FLAG_MELEEONLY);
        if !melee_only && let Some(weapon) = self.attack_bow(player, arms) {
            // A town cancellation must bypass the point attack's early ammunition upkeep.
            if !self.town_blocks_skill(player, skill::ATTACK) && !self.check_ranged_start_ammo(player, skill::ATTACK, weapon) {
                return;
            }
            let rate = self.skill_attack_rate(player, skill::ATTACK, arms);
            let record = arms.attack.clone();
            let speed = anim::player_attack_speed(&record, rate);
            let bonus = anim::player_frame_bonus(class, arms.weapon_anim_class);
            let frame = self.now();
            let u = self.um(player);
            u.mode = pmode::ATTACK1;
            u.target = None;
            u.anim = AnimState::init(record, speed);
            u.do_update = true;
            self.st.combat.current_skill.insert(player, skill::ATTACK);
            self.st.combat.current_owner.remove(&player);
            self.st.combat.ranged.insert(player);
            self.st.combat.do_done.remove(&player);
            self.log(Event::Mode { frame, unit: player, mode: pmode::ATTACK1 });
            self.remove_kind(player, EVENT_MODE_CHANGE);
            self.remove_kind(player, EVENT_END_ANIM);
            self.setup_anim_events(player, bonus);
            self.cancel_town_skill(player, skill::ATTACK);
            return;
        }
        let (state, bonus) = self.form_attack1(player).unwrap_or_else(|| self.human_melee_animation(player, arms));
        let frame = self.now();
        let u = self.um(player);
        u.mode = pmode::ATTACK1;
        u.target = None;
        u.anim = state;
        u.do_update = true;
        self.init_form_attack_frame(player, skill::ATTACK);
        self.st.combat.current_skill.insert(player, skill::ATTACK);
        self.st.combat.current_owner.remove(&player);
        self.st.combat.ranged.remove(&player);
        self.st.combat.do_done.remove(&player);
        self.log(Event::Mode { frame, unit: player, mode: pmode::ATTACK1 });
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        self.setup_anim_events(player, bonus);
        if !self.cancel_town_skill(player, skill::ATTACK) && melee_only {
            self.remove_kind(player, EVENT_MODE_CHANGE);
            self.set_idle_mode_with(player, pmode::TOWN_NEUTRAL);
        }
    }

    /// Store the throw point, check the weapon and ammunition and arm the throw animation so the
    /// action marker releases the missile.
    fn start_throw_at_xy(&mut self, player: UnitId, x: i32, y: i32, arms: &Arms) {
        self.barb_idle(player);
        self.st.combat.sorc.cursor.insert(player, (x, y));
        self.st.combat.sorc.cast_sp1.insert(player);
        if self.ordinary_throw_weapon(player, arms).is_none() {
            return;
        }
        let rate = self.skill_attack_rate(player, skill::THROW, arms);
        let record = arms.throw.clone();
        let speed = anim::player_attack_speed(&record, rate);
        let frame = self.now();
        let u = self.um(player);
        u.mode = pmode::THROW;
        u.target = None;
        u.anim = AnimState::init(record, speed);
        u.do_update = true;
        self.st.combat.current_skill.insert(player, skill::THROW);
        self.st.combat.current_owner.remove(&player);
        self.st.combat.ranged.insert(player);
        self.st.combat.do_done.remove(&player);
        self.log(Event::Mode { frame, unit: player, mode: pmode::THROW });
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        self.setup_anim_events(player, 0);
        if !self.cancel_town_skill(player, skill::THROW) && !self.check_throwable_ammo(player) {
            self.change_anim_mode_neutral(player);
        }
    }
}

/// Blaze state.
const STATE_BLAZE: u32 = 13;

impl crate::monster::live::Area {
    /// Start the client's left skill at the supplied point.
    pub(crate) fn player_skill_at(&mut self, game: &Game, client: usize, x: i32, y: i32) {
        self.player_skill_at_hand(game, client, true, x, y);
    }

    /// Start or repeat the client's right skill at a point.
    pub(crate) fn player_right_skill_at(&mut self, game: &Game, client: usize, x: i32, y: i32) {
        self.player_skill_at_hand(game, client, false, x, y);
    }

    /// Store the cast point and start the selected hand's skill for initial and repeated casts.
    pub(crate) fn player_skill_at_hand(&mut self, game: &Game, client: usize, left: bool, x: i32, y: i32) {
        self.sync_players_in(game);
        self.with_ctx(|ctx| {
            let Some(player) = ctx.st.units.iter().position(|u| u.client == Some(client)) else { return };
            let player = player as UnitId;
            let Some(skill_id) = ctx.begin_skill_command(player, left, (x, y), None) else { return };
            if ctx.combat_rules().is_none() || matches!(ctx.u(player).mode, pmode::DEATH | pmode::DEAD) {
                return;
            }
            // Check usability with the Attack fallback. Notify the player if mana is
            // insufficient.
            let skill_id = match ctx.cast_usability_hand(player, left, skill_id) {
                Ok(skill_id) => skill_id,
                Err(code) => {
                    if code == can_use::CANUSE_MANA {
                        ctx.send_not_enough_mana(player);
                    }
                    return;
                }
            };
            if !ctx.can_start_skill_command(player, skill_id) {
                return;
            }
            let Some(arms) = ctx.st.combat.arms.get(&player).cloned() else { return };
            if skill_id == skill::ATTACK {
                ctx.start_attack_at_xy(player, x, y, &arms);
                return;
            }
            if skill_id == skill::THROW {
                ctx.start_throw_at_xy(player, x, y, &arms);
                return;
            }
            // An interrupted knockback still owns the path until idle. Replace its
            // target with the cast point before the next path and vitals updates.
            if let Some(path) = ctx.um(player).path.dynamic.as_mut()
                && path.path_type == 8
            {
                path.set_sp1(x as u16, y as u16);
            }
            ctx.st.combat.sorc.cursor.insert(player, (x, y));
            ctx.st.combat.sorc.cast_sp1.insert(player);
            ctx.start_skill_hand(player, None, left, skill_id, &arms);
        });
    }
}

#[cfg(test)]
mod class_gate_tests {
    use super::*;
    use crate::monster::live_tests::kill_award_area;

    #[test]
    fn passive_slots_six_to_fourteen_load_and_apply() {
        use crate::monster::live::combat::tables as ctables;
        let records = |count: usize, stride: usize| {
            let mut bytes = vec![0; 4 + count * stride];
            bytes[..4].copy_from_slice(&(count as i32).to_le_bytes());
            bytes
        };
        let classes = records(1, ctables::CHARSTATS_STRIDE);
        let mut skills = records(1, ctables::SKILLS_STRIDE);
        let mut ext = records(1, 0x90);
        let missiles = records(1, ctables::MISSILES_STRIDE);
        // Slot `k` grants stat `100 + k`; the calc offsets past the code table evaluate to zero until replaced.
        for k in 0..5 {
            skills[4 + 0x98 + 2 * k..][..2].copy_from_slice(&(100 + k as i16).to_le_bytes());
        }
        for k in 5..14 {
            ext[4 + 0x48 + 2 * (k - 5)..][..2].copy_from_slice(&(100 + k as i16).to_le_bytes());
            ext[4 + 0x5C + 4 * (k - 5)..][..4].copy_from_slice(&(k as i32).to_le_bytes());
        }
        let items = crate::item::tables::ItemTables::synthetic(vec![], vec![], vec![]);
        let mut rules = CombatRules {
            classes: ctables::class_levels(&classes, crate::player_classes::PlayerClasses::RotW).unwrap(),
            skills: ctables::skill_rows(&skills, &items).unwrap().into(),
            missiles: ctables::missile_rows(&missiles).unwrap(),
            ..Default::default()
        };
        assert_eq!(rules.skills[0].passivestat[5..], [-1; 9]);
        ctables::load_native_parameters(&mut rules, &classes, &skills, &ext, &missiles).unwrap();
        let mut row = rules.skills[0];
        assert_eq!(row.passivestat, std::array::from_fn(|k| 100 + k as i32));
        assert_eq!(row.passivecalc[5..], std::array::from_fn::<i32, 9, _>(|k| k as i32 + 5));

        let code = d2_tables::calc::compile(b"7", d2_tables::calc::CalcKind::Skills, &d2_tables::calc::MapResolver::default()).unwrap();
        row.passivecalc = [0; 14];
        let mut area = kill_award_area();
        area.st.combat.rules = Some(CombatRules { skills: vec![row].into(), skill_code: code.into(), ..Default::default() });
        area.st.units[0].states.attach(StatList::new(0, 0, 0, 10));
        area.with_ctx(|ctx| ctx.set_passive_stats(0, 0, 0, 1, &row));
        let list = &area.st.units[0].states.lists[0];
        for k in 0..14 {
            assert_eq!(list.base(100 + k), 7, "passive slot {}", k + 1);
        }
    }

    #[test]
    fn blaze_needs_the_trail_skill() {
        let rules = crate::monster::states::StateRules { flags: vec![0; 256], ..Default::default() };
        let mut area = kill_award_area();
        area.st.units[0].states.set(&rules, STATE_BLAZE, true);
        let trail = SkillRow { srvdofunc: 23, aurastate: STATE_BLAZE as i32, srvmissile: [0, 1, -1, -1], ..Default::default() };
        for (row, blaze) in [(trail, true), (SkillRow { srvdofunc: 68, ..trail }, false)] {
            area.st.combat.rules = Some(CombatRules { skills: vec![row].into(), ..Default::default() });
            assert_eq!(area.with_ctx(|ctx| ctx.has_blaze(0)), blaze);
        }
    }
}
