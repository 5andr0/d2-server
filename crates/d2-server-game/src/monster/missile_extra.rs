//! Additional missile flight, impact and damage handlers.
//!
//! Flight handlers run before basic movement. Impact handlers can spawn missiles, monsters or
//! portals. Resolve chest rewards during flight so later timers see their items.

use super::*;

/// Flight handlers implemented here.
pub(crate) const EXTRA_PORTED_DO: [i32; 19] = [8, 9, 11, 12, 14, 17, 18, 19, 21, 22, 24, 26, 29, 31, 32, 33, 34, 36, 37];

/// Horizontal and vertical offsets for directional missiles.
const DIR_SPREAD_X: [i32; 8] = [0, 2, 2, 2, 0, -2, -2, -2];
const DIR_SPREAD_Y: [i32; 8] = [2, 2, 0, -2, -2, -2, 0, 2];

/// Horizontal and vertical offsets for the eight-direction impact pattern.
const SPREAD_8_X: [i32; 8] = [0x10, 0x10, 0, -0x10, -0x10, -0x10, 0, 0x10];
const SPREAD_8_Y: [i32; 8] = [0, 0x10, 0x10, 0x10, 0, -0x10, -0x10, -0x10];

/// Redemption skill ID.
const SKILL_REDEMPTION: i32 = 124;
/// Redeemed corpse state.
const STATE_REDEEMED: u32 = 99;
/// Bit 9 identifies a hireling.
const UNITFLAG_ISMERC: u32 = 0x200;
/// Bit 17 suppresses treasure drops.
const UNITFLAG_NOTC: u32 = 0x20000;

/// Keep opening and gold placement in flight order so earlier drops occupy their cells first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TowerChestEffect {
    Sound(u32),
    Open(u32),
    Gold((i32, i32)),
}

/// Observable side effects from extra missile server functions (portals, objects, overlays,
/// Tyrael, drains, monster spawns).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExtraMissileEvent {
    /// Open a portal from the Cairn Stones or a wall impact.
    SpawnPortal { frame: u32, owner: UnitId, room: Option<RoomId>, at: (i32, i32), level: i32 },
    /// Set or release the room's portal hold.
    RoomPortalFlag { frame: u32, room: Option<RoomId>, on: bool },
    /// Spawn Tyrael during the final quest.
    SpawnTyrael { frame: u32, room: Option<RoomId>, at: (i32, i32), eve_active: bool },
    /// Activate the object on wall impact.
    ActivateObject { frame: u32, object_guid: u32 },
    /// Drain a percentage of the target's mana.
    ManaDrain { frame: u32, target: UnitId, amount: i32 },
    /// Apply life leech, direct healing or delayed recovery.
    VitalRestore { frame: u32, unit: UnitId, mana: bool, amount: i32 },
    /// Spawn a fixed, random or skill-selected monster at impact.
    MonsterSpawn { frame: u32, class: i32, at: (i32, i32), spawned: Option<UnitId> },
    /// Suppress treasure for the target.
    SetNotc { frame: u32, target: UnitId },
}

/// The flight room selects the act that owns the hit.
#[derive(Clone, Copy, Debug)]
pub(crate) enum MissileObjectHit {
    ReleaseRoom,
    ActivateObject(u32),
}

/// Per-area log and portal-flag state for `missile_extra`.
#[derive(Clone, Debug, Default)]
pub(crate) struct ExtraMissileState {
    pub(crate) log: Vec<ExtraMissileEvent>,
    /// Rooms marked as containing portals.
    pub(crate) portal_rooms: BTreeSet<RoomId>,
    /// Fallback roster for random spawns when the region is empty.
    pub(crate) level_monsters: Vec<i32>,
    /// Pending portals for the host to place.
    pub(crate) portals: Vec<MissilePortal>,
    /// SuperUnique presets need the act's placement, pack and modifier tables.
    pub(crate) super_uniques: Vec<MissileSuperUnique>,
    pub(crate) object_hits: Vec<(RoomId, MissileObjectHit)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MissileSuperUnique {
    pub(crate) room: RoomId,
    pub(crate) at: [i32; 2],
    pub(crate) row: i32,
}

/// Red portal from the missile's cell to `level`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MissilePortal {
    pub(crate) owner: UnitId,
    pub(crate) room: RoomId,
    pub(crate) at: (i32, i32),
    pub(crate) level: i32,
    /// The stones release their launch room after the host attempts placement.
    pub(crate) release_room: bool,
}

fn simple_args(id: i32, flight: &Flight, origin: (i32, i32), aim: (i32, i32)) -> MissileArgs {
    MissileArgs {
        id: id as usize,
        skill: flight.skill,
        level: flight.level,
        origin: Some(origin),
        aim,
        activate: None,
        flag2: false,
        quantity: -1,
        velocity: None,
        frames: None,
        sub_loop: None,
    }
}

impl Ctx<'_> {
    fn extra_log(&mut self, event: ExtraMissileEvent) {
        self.st.combat.extra.log.push(event);
    }

    /// Dispatch additional flight effects before basic movement.
    pub(super) fn extra_missile_do(&mut self, guid: u32, row: &MissileRow) {
        match row.srv_do_func {
            8 => self.mon_blizz_center(guid, row),
            9 => self.bat_lightning_bolt(guid, row),
            11 => self.finger_mage_spider(guid, row),
            12 => self.fire_wall_maker(guid, row),
            14 => self.grim_ward_do(guid, row),
            17 => self.cairn_stones(guid, row),
            19 => self.radament_death_do(guid),
            21 => self.distraction_do(guid, row),
            22 => self.lightning_trailing_javelin(guid, row),
            24 => self.druid_missile_do(guid, &MissileRow { srv_do_func: 23, ..*row }),
            26 => self.vines_do(guid, row),
            29 => self.recycler_delay(guid, row, false),
            31 => self.twin_wave_maker(guid, row),
            32 => self.tiger_fury(guid, row),
            33 => self.recycler_delay(guid, row, true),
            34 => self.baal_taunt_control(guid, row),
            36 => self.baal_fx_control(guid),
            37 => self.timed_sub_missiles(guid, row),
            _ => {}
        }
    }

    // ---- Do functions ----

    /// Flight 8 expands the blizzard radius and shortens its period as level increases. Keep the
    /// period at three frames or more.
    fn mon_blizz_center(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let divisor = row.param[2].max(1);
        let step = flight.level / divisor;
        let radius = row.param[0] + step.max(2);
        let period = (row.param[1] - step).max(3);
        self.spawn_periodic_random(guid, radius, row.sub_missile[0], 5, period);
    }

    /// Flight 9 leaves a lightning bolt whenever the missile changes cells.
    fn bat_lightning_bolt(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        if row.sub_missile[0] < 0 || !flight.moved {
            return;
        }
        let at = cell(flight.fixed);
        let a = simple_args(row.sub_missile[0], &flight, at, at);
        self.creating_missile(flight.owner, &a);
    }

    /// Flight 11 periodically steers toward the missile's target or the owner's fallback target.
    /// Default to five frames.
    fn finger_mage_spider(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let target = self.missile_target(guid).or_else(|| {
            registered_actor(self.st, flight.owner)?;
            self.get_target_ex(flight.owner)
        });
        let Some(target) = target else { return };
        let interval = if row.param[0] <= 0 { 5 } else { row.param[0] };
        if flight.remaining % interval != 0 {
            return;
        }
        let at = cell(flight.fixed);
        let tpos = self.u(target).pos;
        let tsize = crate::monster::ai::AiHost::unit_size_x(self, target);
        let dist = skill_nec::missile_collision_distance(at, row.size, tpos, tsize);
        if dist > row.param[1] {
            return;
        }
        let step = row.param[2].max(1);
        let dx = if tpos.0 > at.0 {
            step
        } else if tpos.0 < at.0 {
            -step
        } else {
            0
        };
        let dy = if tpos.1 > at.1 {
            step
        } else if tpos.1 < at.1 {
            -step
        } else {
            0
        };
        let aim = (at.0 + dx, at.1 + dy);
        // A point replaces the spider's unit target, so later turns consult its owner.
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target = None;
        }
        self.missile_path_toward(guid, aim);
    }

    /// Flight 14 invokes the configured Grim Ward skill at least one frame apart.
    fn grim_ward_do(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let interval = row.param[0].max(1);
        if Self::elapsed(&flight) % interval != 0 {
            return;
        }
        if flight.skill <= 0 || flight.level <= 0 {
            self.retire(guid, cell(flight.fixed), Retire::Expired);
            return;
        }
        self.dispatch_missile_skill_do(guid, &flight, row.param[1], None);
    }

    /// Dispatch a skill from a missile for flight 14 or hit 23.
    ///
    /// War Cry (68) centers its 64 spokes on the totem. Carry the totem GUID in `target_xy.0` so hit
    /// 28 can check distance.
    fn dispatch_missile_skill_do(&mut self, guid: u32, flight: &Flight, func: i32, target: Option<UnitId>) {
        if func <= 0 {
            return;
        }
        if func == 163 && self.st.rules.native_d2r && flight.skill == skill_fire::APOCALYPSE {
            self.apocalypse_impact(flight);
            return;
        }
        if func == 30 {
            let row = self.skill_row(flight.skill);
            self.cast_curse_aoe_at(flight.owner, flight.skill, flight.level, &row, Some(cell(flight.fixed)));
            return;
        }
        if func == 68 {
            let missile = self.charge_up_missile(flight.owner, flight.skill);
            if missile >= 0 {
                let at = cell(flight.fixed);
                for k in 0..64 {
                    let aim = (at.0 + missile_fns::SPREAD_X[k], at.1 + missile_fns::SPREAD_Y[k]);
                    let a = simple_args(missile, flight, at, aim);
                    if let Some(child) = self.creating_missile(flight.owner, &a)
                        && let Some(f) = self.st.combat.flights.get_mut(&child)
                    {
                        f.target_xy.0 = guid as i32;
                    }
                }
            }
            return;
        }
        let prev_target = self.u(flight.owner).target;
        if let Some(t) = target {
            self.um(flight.owner).target = Some(t);
        }
        self.dispatch_srvdofunc(flight.owner, flight.skill, flight.level, func);
        if target.is_some() {
            self.um(flight.owner).target = prev_target;
        }
    }

    /// Mark the portal as opened and record its destination and the missile's cell for the host.
    fn spawn_missile_portal(&mut self, guid: u32, flight: &Flight, level: i32, release_room: bool) {
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.0 = 1;
        }
        let at = cell(flight.fixed);
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::SpawnPortal { frame, owner: flight.owner, room: flight.room, at, level });
        if let Some(room) = flight.room {
            self.st.combat.extra.portals.push(MissilePortal { owner: flight.owner, room, at, level, release_room });
        }
        self.toggle_room_portal_flag(flight.room, !release_room);
    }

    pub(super) fn toggle_room_portal_flag(&mut self, room: Option<RoomId>, on: bool) {
        if let Some(r) = room {
            if on {
                self.st.combat.extra.portal_rooms.insert(r);
            } else {
                self.st.combat.extra.portal_rooms.remove(&r);
            }
        }
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::RoomPortalFlag { frame, room, on });
    }

    /// Flight 17 scatters Cairn Stones missiles between the opening and closing delays.
    fn cairn_stones(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let cur = flight.remaining;
        let range = if row.range_calc.is_some() { flight.total } else { row.range };
        if row.sub_missile[0] > 0 && cur < range - row.param[0] && cur > row.param[0] {
            self.spawn_periodic_random(guid, row.param[2], row.sub_missile[0], 5, row.param[1]);
        }
        if row.param[3] >= 0 && flight.target_xy.0 == 0 && cur <= row.param[4] + row.param[0] {
            self.spawn_missile_portal(guid, &flight, row.param[3], true);
        }
    }

    /// Target Y latches at the opening frame, even when the object has disappeared.
    /// The opening frame itself can produce the first gold pile.
    pub(super) fn tower_chest_spawner(
        &mut self,
        guid: u32,
        flight: &Flight,
        row: &MissileRow,
        apply: &mut dyn FnMut(&mut State, RoomId, TowerChestEffect),
    ) {
        let Some(room) = flight.room else { return };
        let cur = flight.remaining;
        let object = flight.target_xy.0 as u32;
        if cur == 1 {
            apply(self.st, room, TowerChestEffect::Sound(object));
        }
        let range = if row.range_calc.is_some() { flight.total } else { row.range };
        let opening = cur == range - row.param[0];
        if opening {
            apply(self.st, room, TowerChestEffect::Open(object));
        }
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return };
        if opening {
            flight.target_xy.1 = 1;
        }
        if flight.target_xy.1 == 0 || cur % (row.param[1] * 4).max(1) != 0 {
            return;
        }
        let spread = row.param[2];
        let width = spread * 2 + 1;
        let (x, y) = cell(flight.fixed);
        let x = x + flight.seed.draw_below(width) as i32 - spread;
        let y = y + flight.seed.draw_below(width) as i32 - spread;
        apply(self.st, room, TowerChestEffect::Gold((x, y)));
    }

    /// Flight 19 rolls for each nearby corpse on frames 2–24 and skips the roll on the last frame.
    fn radament_death_do(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let cur = flight.remaining;
        let skip_chance = if (2..=0x18).contains(&cur) {
            false
        } else if cur == 1 {
            true
        } else {
            return;
        };
        let skill_row = self.skill_row(SKILL_REDEMPTION);
        let range = missile_druid::skill_range(&skill_row, 1);
        let r2 = range.wrapping_mul(range);
        let at = cell(flight.fixed);
        let Some(room) = flight.room.and_then(|room| self.nearby_missile_room(room, at)) else { return };
        let shared_grid = !self.st.map_rooms && self.st.map.rooms.len() == 1;
        let rooms = self.effect_rooms(if shared_grid { flight.standalone_room } else { room as u32 });
        // The missile spends its rolls in nearby room order, newest link first within each room.
        let mut corpses = Vec::new();
        for unit in &self.st.units {
            let Some(room) = unit.room else { continue };
            if unit.kind != UNIT_MONSTER || unit.mode != mode::DEAD || skill_nec::distance_squared(at, unit.pos) > r2 {
                continue;
            }
            let Some(index) = rooms.iter().position(|&id| id == room) else { continue };
            if !self.effect_room_in_town(room) && !self.st.combat.summon.freed.contains(&unit.id) {
                corpses.push((index, std::cmp::Reverse(unit.room_link), unit.id));
            }
        }
        corpses.sort_unstable();
        let owner = flight.owner;
        for (_, _, corpse) in corpses {
            if !self.is_redeemable_corpse(corpse) {
                continue;
            }
            if !skip_chance {
                let chance = self.skill_calc_value(owner, skill_row.calc[0], SKILL_REDEMPTION, 1);
                let roll = self.st.combat.flights.get_mut(&guid).map_or(100, |f| (f.seed.draw() % 100) as i32);
                if roll >= chance {
                    continue;
                }
            }
            self.set_state(corpse, STATE_REDEEMED, true);
            self.st.combat.pal.unselectable.insert(corpse);
            let frame = self.now();
            self.st.combat.pal.log.push(skill_pal::PalEvent::Redeem { frame, caster: owner, corpse });
        }
    }

    /// Flight 21 emits a distraction missile after movement if a child is configured.
    fn distraction_do(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        if row.sub_missile[0] > 0 && flight.moved {
            let at = cell(flight.fixed);
            self.create_missile_at_target(flight.owner, row.sub_missile[0], flight.skill, flight.level, at);
        }
        self.ass_missile_do(guid, &MissileRow { srv_do_func: 20, ..*row });
    }

    /// Flight 22 caches a perpendicular vector during the first two frames. Each move fires two
    /// children in opposite directions. Stop without a valid child.
    fn lightning_trailing_javelin(&mut self, guid: u32, row: &MissileRow) {
        let Some(mut flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let at = cell(flight.fixed);
        if row.sub_missile[0] <= 0 {
            self.retire(guid, at, Retire::Expired);
            return;
        }
        if Self::elapsed(&flight) < 2 {
            let p1 = flight.sp1.0 - at.0;
            let p2 = flight.sp1.1 - at.1;
            flight.target_xy = (-p2, p1);
            if let Some(f) = self.st.combat.flights.get_mut(&guid) {
                f.target_xy = flight.target_xy;
            }
        }
        if !flight.moved {
            return;
        }
        let (tx, ty) = flight.target_xy;
        let sub_loop = (row.param[0] > 0).then_some(row.param[0]);
        for (dx, dy) in [(tx, ty), (-tx, -ty)] {
            let mut a = simple_args(row.sub_missile[0], &flight, at, (at.0 + dx, at.1 + dy));
            a.flag2 = true;
            a.sub_loop = sub_loop;
            self.creating_missile(flight.owner, &a);
        }
    }

    /// Flight 26 periodically leaves vine missiles. Stop without a valid child.
    fn vines_do(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let at = cell(flight.fixed);
        if row.sub_missile[0] <= 0 {
            self.retire(guid, at, Retire::Expired);
            return;
        }
        let interval = row.param[0].max(1);
        if Self::elapsed(&flight) % interval == 0 {
            self.create_missile_at_target(flight.owner, row.sub_missile[0], flight.skill, flight.level, at);
        }
    }

    /// Flights 29 and 33 restore a percentage of maximum life or mana after a delay. Require a
    /// living owner, cap at the maximum and apply the configured overlay.
    fn recycler_delay(&mut self, guid: u32, row: &MissileRow, mana: bool) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let owner = flight.owner;
        if self.mode_zero_death(owner) {
            return;
        }
        if Self::elapsed(&flight) != row.param[0] {
            return;
        }
        let (cur_stat, max_stat) = if mana { (cstat::MANA, cstat::MAXMANA) } else { (stat::HITPOINTS, stat::MAXHP) };
        let cur = self.u(owner).stat(cur_stat) >> 8;
        let max_v = self.u(owner).stat(max_stat) >> 8;
        if cur >= max_v {
            return;
        }
        let calc = self.skill_row(flight.skill).calc[0];
        let pct = self.skill_calc_value(owner, calc, flight.skill, flight.level);
        let gain = apply_percent(max_v, pct, 100);
        let next = (cur + gain).min(max_v);
        self.um(owner).set(cur_stat, next << 8);
        if row.prog_overlay > 0 {
            self.st.combat.overlays.insert(owner, row.prog_overlay as u16);
        }
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::VitalRestore { frame, unit: owner, mana, amount: (next - cur) << 8 });
    }

    /// Flight 31 emits twin waves on movement and stops without a valid child.
    fn twin_wave_maker(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let at = cell(flight.fixed);
        if row.sub_missile[0] < 0 {
            return self.retire(guid, at, Retire::Expired);
        }
        if !self.missile_owner_present(flight.owner) {
            // Only AlwaysExplode runs the hit handler. Even a surviving hit ends this maker.
            self.hits(guid, None, false);
            return self.retire(guid, at, Retire::Expired);
        }
        if !flight.moved {
            return;
        }
        let (tx, ty) = flight.target_xy;
        for (dx, dy) in [(tx, ty), (-tx, -ty)] {
            let a = simple_args(row.sub_missile[0], &flight, at, (at.0 + dx, at.1 + dy));
            self.creating_missile(flight.owner, &a);
        }
    }

    /// Flight 32 leaves a child on each move and stops without a valid child.
    fn tiger_fury(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let at = cell(flight.fixed);
        if row.sub_missile[0] < 0 {
            self.retire(guid, at, Retire::Expired);
            return;
        }
        if flight.moved {
            let a = simple_args(row.sub_missile[0], &flight, at, at);
            self.creating_missile(flight.owner, &a);
        }
        self.guided_missile(guid, row);
    }

    /// Flight 34 chooses among consecutive valid taunt and interval pairs using the x coordinate as
    /// seed. Resolve a due child immediately, then apply stationary cloud behavior.
    fn baal_taunt_control(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let at = cell(flight.fixed);
        let mut count = 0usize;
        while count < 3 {
            if row.sub_missile[count] < 0 || row.param[1 + count] <= 0 {
                break;
            }
            count += 1;
        }
        if count == 0 {
            self.retire(guid, at, Retire::Expired);
            return;
        }
        let elapsed = Self::elapsed(&flight);
        if elapsed >= row.param[0] {
            let idx = {
                let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
                f.seed = Seed::from_initial(at.0 as u32);
                f.seed.draw_below(count as i32) as usize
            };
            let interval = row.param[1 + idx];
            if elapsed % interval == 0 {
                let a = simple_args(row.sub_missile[idx], &flight, at, at);
                if let Some(spawned) = self.creating_missile(flight.owner, &a) {
                    self.hits(spawned, None, true);
                }
            }
        }
        // Continue with stationary cloud behavior.
        self.missile_do_before(guid, &MissileRow { srv_do_func: 3, ..*row });
    }

    /// Flight 36 checks the final quest once when at most 100 frames remain.
    fn baal_fx_control(&mut self, guid: u32) {
        if self.st.combat.flights.get(&guid).is_some_and(|flight| flight.remaining <= 100) {
            self.portal_arrival(guid);
        }
    }

    /// Handle Tyrael and portal arrival for flight 36 and hit 57.
    fn portal_arrival(&mut self, guid: u32) {
        use crate::quest::{Request, Target, hooks, int, unit};

        let frame = self.now();
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return };
        if flight.target_xy.0 != 0 {
            return;
        }
        // Both handlers consume the same trigger, including when the quest is ineligible.
        flight.target_xy.0 = 1;
        let room = flight.room;
        let at = cell(flight.fixed);
        let eve_active = self.st.quests.as_ref().is_some_and(|q| hooks::check_introduction_flag(q, int::EVE));
        if let (Some(q), Some(room)) = (&mut self.st.quests, room) {
            let room = room as u32;
            if eve_active {
                let missile = Target {
                    guid, class: flight.missile as i32, unit_type: unit::MISSILE, room: Some(room),
                    x: at.0, y: at.1, ..Target::default()
                };
                q.request(Request::SpawnTyrael { at: missile });
            }
            q.request(Request::RoomPortalFlag { room, on: false });
        }
        self.extra_log(ExtraMissileEvent::SpawnTyrael { frame, room, at, eve_active });
        self.toggle_room_portal_flag(room, false);
    }

    /// Flight 37 triggers each of three child slots at its configured elapsed frame.
    fn timed_sub_missiles(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let elapsed = Self::elapsed(&flight);
        let at = cell(flight.fixed);
        for i in 0..3 {
            if row.sub_missile[i] > 0 && elapsed == row.param[i] {
                self.create_missile_at_target(flight.owner, row.sub_missile[i], flight.skill, flight.level, at);
            }
        }
    }

    // ---- Hit functions ----

    /// Dispatch hit effects shared across classes.
    pub(super) fn extra_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        let out = match row.srv_hit_func {
            5 => self.hit_spawn_spread_sub_missiles(&flight, &row),
            6 => self.hit_spawn_monster_at_hit(&flight, &row),
            11 => self.hit_spawn_hit_sub_missiles(&flight, &row, target),
            15 => self.hit_spawn_stationary_sub_missile(&flight, &row),
            16 => self.hit_apply_aura_state_to_target(&flight, target, false),
            19 => self.hit_apply_aura_state_to_target(&flight, target, true),
            23 => self.hit_dispatch_srv_do_func(guid, &flight, &row, target),
            24 => self.hit_area_physical_damage_explosion(guid, &flight, &row, target),
            25 => self.hit_spawn_directional_sub_missiles(&flight, &row, target),
            27 => 1, // No hit effect.
            28 => self.hit_apply_terror_near_minion(&flight, target),
            31 => self.hit_leech_hp_to_owner(guid, &flight, &row, target),
            32 => self.hit_spawn_portal_on_wall_hit(guid, &flight, &row, target),
            33 => self.hit_release_room(&flight, target),
            35 => self.hit_activate_object_on_wall_hit(&flight, target),
            39 => self.hit_spawn_random_monster_at_hit(&flight),
            40 => self.hit_cast_scatter_missiles(guid, &flight, &row),
            43 => self.hit_heal_target_random(guid, &flight, &row, target),
            44 => self.area_splash_damage(guid, &flight, &row, target),
            50 => self.hit_block_hit_until_frame(&flight, &row, target),
            52 => self.hit_spawn_eight_direction_sub_missiles(&flight, &row),
            54 => self.hit_spawn_monster_from_skill_param(&flight, target),
            55 => self.hit_drain_target_mana_percent(&row, target),
            57 => self.hit_spawn_tyrael_and_open_portal(guid, target),
            58 => self.hit_spawn_random_offset_sub_missile(guid, &flight, &row),
            59 => self.hit_spawn_dual_radial_sub_missiles(&flight, &row),
            _ => return None,
        };
        Some(out)
    }

    /// Hit 5 steps through the 64 spread directions using the first hit parameter as stride, at
    /// least one.
    fn hit_spawn_spread_sub_missiles(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        let at = cell(flight.fixed);
        let step = row.hit_par1.max(1) as usize;
        for k in (0..64).step_by(step) {
            let offset = (missile_fns::SPREAD_X[k], missile_fns::SPREAD_Y[k]);
            let mut a = simple_args(sub, flight, at, (at.0 + offset.0, at.1 + offset.1));
            a.flag2 = true;
            if let Some(child) = self.creating_missile(flight.owner, &a)
                && let Some(f) = self.st.combat.flights.get_mut(&child)
            {
                f.target_xy = offset;
            }
        }
        3
    }

    /// Spawn the requested monster in the room and return its unit ID on success.
    fn spawn_monster_at_pos(&mut self, owner: UnitId, room: Option<RoomId>, at: (i32, i32), class: i32, anim_mode: u32, radius: i32) -> Option<UnitId> {
        let frame = self.now();
        if class < 0 || !self.ensure_class(class) {
            self.extra_log(ExtraMissileEvent::MonsterSpawn { frame, class, at, spawned: None });
            return None;
        }
        let room_u32 = room.map(|r| r as u32).or_else(|| self.u(owner).room).unwrap_or(0);
        let placed = if self.st.ai.rooms.contains_key(&room_u32) {
            match crate::monster::live::ai_view::place_monster(self, owner, room_u32, at, class, radius, 0) {
                Some(p) => p,
                None => {
                    self.extra_log(ExtraMissileEvent::MonsterSpawn { frame, class, at, spawned: None });
                    return None;
                }
            }
        } else {
            at
        };
        // Use the room seed for placement and the game seed for the new unit.
        let seed = self.st.combat.game_seed.fork();
        let spec = crate::monster::live::SpawnSpec {
            guid: self.next_monster_guid(),
            x: placed.0,
            y: placed.1,
            seed: seed.words(),
            room: room_u32,
            class: Some(class),
            creation_level: None,
        };
        let monster = crate::monster::live::push_live_monster(self.st, &spec, 0);
        let created = self.finish_monster_init(monster);
        crate::monster::live::attach_monster_path(self.st, created as usize);
        if anim_mode != mode::NEUTRAL {
            let change = crate::monster::ai::ModeChange { mode: anim_mode, target: None, x: placed.0, y: placed.1, path_type: None };
            self.lifecycle_transition(created, change, true);
        } else {
            self.set_neutral_spawn_target(created);
        }
        self.extra_log(ExtraMissileEvent::MonsterSpawn { frame, class, at: placed, spawned: Some(created) });
        Some(created)
    }

    /// Hit 6 spawns the configured monster at impact. Invalid modes fall back to Neutral.
    fn hit_spawn_monster_at_hit(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let class = row.hit_par1;
        if class < 0 {
            return 1;
        }
        let anim_mode = if (0..0x10).contains(&row.hit_par2) { row.hit_par2 as u32 } else { mode::NEUTRAL };
        let at = cell(flight.fixed);
        self.spawn_monster_at_pos(flight.owner, flight.room, at, class, anim_mode, 1);
        1
    }

    /// Hit 11 spawns the same children as hit 4 but returns 1 instead of 3.
    fn hit_spawn_hit_sub_missiles(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let at = cell(flight.fixed);
        for sub in row.hit_sub_missile {
            if sub <= 0 {
                continue;
            }
            let a = simple_args(sub, flight, at, at);
            if let Some(spawned) = self.creating_missile(flight.owner, &a)
                && row.hit_par1 > 0
            {
                self.hits(spawned, target, true);
            }
        }
        1
    }

    /// Hit 15 places a stationary child in this cell. Return 1 for an invalid child and zero on
    /// success.
    fn hit_spawn_stationary_sub_missile(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        let at = cell(flight.fixed);
        let a = simple_args(sub, flight, at, at);
        self.creating_missile(flight.owner, &a);
        0
    }

    /// Hits 16 and 19 apply an aura to the target. Hit 16 uses the fourth calculation with a
    /// five-frame minimum. Hit 19 uses aura duration.
    fn hit_apply_aura_state_to_target(&mut self, flight: &Flight, target: Option<UnitId>, use_auralen: bool) -> u32 {
        let Some(t) = target else { return if use_auralen { 1 } else { 0 } };
        let skill_row = self.skill_row(flight.skill);
        if skill_row.auratargetstate < 0 {
            return 1;
        }
        let state = skill_row.auratargetstate as u32;
        if state as usize >= self.st.rules.states.flags.len() && !self.st.rules.states.flags.is_empty() {
            return 1;
        }
        let owner = flight.owner;
        let calc = if use_auralen { skill_row.auralencalc } else { skill_row.calc[3] };
        let duration = self.skill_calc_value(owner, calc, flight.skill, flight.level).max(5);
        let expiry = self.now() as i32 + duration;
        // Only a list present before impact receives aura stats. The first hit
        // attaches an empty timed list, and every hit requests a state update.
        if let Some(index) = self.u(t).states.by_state(state) {
            self.set_aura_stats(t, index, flight.skill, flight.level, &skill_row);
            self.reconcile_state_vitals(t);
            self.um(t).states.lists[index].set_timeout(expiry);
        } else {
            let mut list = StatList::new(2, expiry, self.u(owner).kind, self.u(owner).guid);
            list.state = state;
            self.um(t).states.attach(list);
            self.set_state(t, state, true);
        }
        self.toggle_gfx(t, state);
        self.set_event_kind(t, EVENT_REMOVE_STATE, expiry as u32, 0, 0);
        if use_auralen { 3 } else { 0 }
    }

    /// Hit 23 assigns the impact target before dispatching the configured skill.
    fn hit_dispatch_srv_do_func(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        if flight.skill <= 0 || flight.level <= 0 {
            return 1;
        }
        if let Some(t) = target
            && let Some(f) = self.st.combat.flights.get_mut(&guid)
        {
            f.target = Some(t);
        }
        self.dispatch_missile_skill_do(guid, flight, row.hit_par1, target);
        1
    }

    /// Hit 24 deals physical explosion damage. Fall back to the first calculation for radius and
    /// require at least one.
    fn hit_area_physical_damage_explosion(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let owner = flight.owner;
        let mut radius = row.hit_par1;
        if radius <= 0 {
            let calc = self.skill_row(flight.skill).calc[0];
            radius = self.skill_calc_value(owner, calc, flight.skill, flight.level).max(1);
        }
        let mut flight = flight.clone();
        let mut damage = self.missile_set_damage(&mut flight, target);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let at = cell(flight.fixed);
        self.apply_area_damage(owner, at, radius, &damage);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed;
        }
        1
    }

    /// The impact supplies the center, but creation searches from the owner's current room.
    /// Every child shares this origin, so reject the whole pattern before allocating any of them.
    pub(super) fn radial_hit_origin(&self, flight: &Flight, target: Option<UnitId>) -> Option<(i32, i32)> {
        let room = self.u(flight.owner).room? as usize;
        // Standalone areas share one collision grid across their logical rooms.
        let from = if !self.st.map_rooms && self.st.map.rooms.len() == 1 { 0 } else { room };
        let at = target.map_or_else(|| cell(flight.fixed), |t| self.u(t).pos);
        self.nearby_missile_room(from, at)?;
        Some(at)
    }

    /// Hit 25 emits directional missiles around the target or the missile if no target exists.
    fn hit_spawn_directional_sub_missiles(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 || !self.missile_owner_present(flight.owner) {
            return 1;
        }
        // Once the owner resolves, failed child creation still permits impact damage.
        let Some(sub_row) = self.missile_row(sub as usize) else { return 3 };
        let Some(at) = self.radial_hit_origin(flight, target) else { return 3 };
        let stride = row.hit_par1.max(1) as usize;
        let vel = sub_row.param[0] << 7;
        let sub_loop = Some(flight.level - 1);
        for k in (0..8).step_by(stride) {
            let aim = (at.0 + DIR_SPREAD_X[k], at.1 + DIR_SPREAD_Y[k]);
            let mut a = simple_args(sub, flight, at, aim);
            a.velocity = Some(vel);
            a.sub_loop = sub_loop;
            self.creating_missile(flight.owner, &a);
        }
        3
    }

    /// Hit 28 uses the stored totem GUID to check distance before applying Grim Ward terror.
    fn hit_apply_terror_near_minion(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        let Some(t) = target else { return 1 };
        if self.u(t).kind != UNIT_MONSTER {
            return 1;
        }
        let totem_guid = flight.target_xy.0 as u32;
        let Some(totem) = self.st.combat.flights.get(&totem_guid).cloned() else { return 1 };
        let skill_row = self.skill_row(flight.skill);
        let range = missile_druid::skill_range(&skill_row, flight.level);
        let totem_pos = cell(totem.fixed);
        let tpos = self.u(t).pos;
        let (dx, dy) = (totem_pos.0 - tpos.0, totem_pos.1 - tpos.1);
        if dx * dx + dy * dy < range * range {
            // Skill parameter five sets the terror duration in frames.
            self.terrorize(flight.owner, t, skill_row.param[5]);
        }
        1
    }

    /// Hit 31 returns positive rolled elemental damage to the owner as life.
    fn hit_leech_hp_to_owner(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        if target.is_none() {
            return 1;
        }
        let mut flight = flight.clone();
        let rolled = self.calculate_elemental_damage(&mut flight, row);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed;
        }
        let total = match row.etype {
            0 => rolled.phys,
            1 => rolled.fire,
            2 => rolled.ltng,
            3 => rolled.mag,
            4 | 12 => rolled.cold,
            5 => rolled.pois,
            11 => rolled.burn,
            _ => 0,
        };
        let owner = flight.owner;
        let cur = self.u(owner).stat(stat::HITPOINTS);
        let max_hp = self.u(owner).stat(stat::MAXHP);
        let gain = total.max(0);
        let next = cur.saturating_add(gain).min(max_hp);
        self.um(owner).set(stat::HITPOINTS, next);
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::VitalRestore { frame, unit: owner, mana: false, amount: next - cur });
        if row.collide_kill { 3 } else { 2 }
    }

    /// Hit 32 opens the configured portal once on wall impact or expiry.
    fn hit_spawn_portal_on_wall_hit(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        if target.is_none() && flight.target_xy.0 == 0 {
            self.spawn_missile_portal(guid, flight, row.param[3], false);
        }
        0
    }

    /// Hit 33 releases the launch hold on wall impact or expiry.
    fn hit_release_room(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        if target.is_none() && let Some(room) = flight.room {
            self.toggle_room_portal_flag(Some(room), false);
            self.st.combat.extra.object_hits.push((room, MissileObjectHit::ReleaseRoom));
        }
        0
    }

    /// Hit 35 activates the stored object on wall impact or expiry and releases its room.
    fn hit_activate_object_on_wall_hit(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        if target.is_some() {
            return 0;
        }
        let obj_guid = flight.target_xy.0 as u32;
        let Some(pos) = self.st.ai.objects.iter().position(|o| o.guid == obj_guid) else {
            // Generated objects live in the host's world, outside the AI object list.
            if let Some(room) = flight.room {
                self.st.combat.extra.object_hits.push((room, MissileObjectHit::ActivateObject(obj_guid)));
                return 1;
            }
            return 0;
        };
        let room = self.st.ai.objects[pos].room.map(|r| r as RoomId);
        if room.is_some() {
            self.toggle_room_portal_flag(room, false);
        }
        if self.st.ai.objects[pos].mode == 0 {
            self.st.ai.objects[pos].mode = 1;
        }
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::ActivateObject { frame, object_guid: obj_guid });
        1
    }

    /// Hit 39 chooses a random spawnable class from the level roster.
    fn hit_spawn_random_monster_at_hit(&mut self, flight: &Flight) -> u32 {
        let mut candidates: Vec<i32> = self.st.region.fields.iter().map(|f| i32::from(f.class_id)).collect();
        if candidates.is_empty() {
            candidates = self.st.combat.extra.level_monsters.clone();
        }
        if candidates.is_empty() {
            candidates.push(self.st.rules.class.id);
        }
        let count = candidates.len();
        let room_u32 = flight.room.map(|r| r as u32).or_else(|| self.u(flight.owner).room).unwrap_or(0);
        let mut idx = match self.st.ai.rooms.get_mut(&room_u32) {
            Some(r) => r.seed.draw_below(count as i32) as usize,
            None => self.st.combat.game_seed.draw_below(count as i32) as usize,
        };
        let mut chosen = -1;
        for _ in 0..count {
            idx = (idx + 1) % count;
            let class = candidates[idx];
            let spawnable = self
                .st
                .ai
                .monstats_ai(class)
                .map_or(true, |r| r.flags[0] & 1 != 0);
            if spawnable {
                chosen = class;
                break;
            }
        }
        if chosen >= 0 {
            let at = cell(flight.fixed);
            self.spawn_monster_at_pos(flight.owner, flight.room, at, chosen, mode::NEUTRAL, 5);
        }
        1
    }

    /// Hit 40 scales projectile count with level and uses one quarter of that count for spread.
    fn hit_cast_scatter_missiles(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 || !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let mut count = (flight.level - 1) * row.hit_par2 + row.hit_par1;
        if count <= 0 {
            let Some(skill) = self.combat_rules().and_then(|r| r.skills.get(flight.skill as usize)) else { return 1 };
            count = self.skill_calc_value(flight.owner, skill.calc[3], flight.skill, flight.level).max(1);
        }
        let spread = count / 4;
        let at = cell(flight.fixed);
        let aim = flight.sp1;
        let mut seed = Seed::from_initial(aim.0 as u32);
        if count <= 1 || spread < 2 {
            let a = simple_args(sub, flight, at, aim);
            if let Some(child) = self.creating_missile(flight.owner, &a) {
                self.create_missile_from_unit_frames(child, aim);
            }
        } else {
            for _ in 0..count {
                let ux = seed.draw_below(spread * 2) as i32 + (aim.0 - spread);
                let uy = seed.draw_below(spread * 2) as i32 + (aim.1 - spread);
                let (dx, dy) = (at.0 - ux, at.1 - uy);
                if dx * dx + dy * dy >= 4 {
                    let a = simple_args(sub, flight, at, (ux, uy));
                    if let Some(child) = self.creating_missile(flight.owner, &a) {
                        self.create_missile_from_unit_frames(child, (ux, uy));
                    }
                }
            }
        }
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.seed = seed;
        }
        1
    }

    /// Hit 43 rolls healing between the skill damage bounds with the missile seed and caps it at
    /// maximum life.
    fn hit_heal_target_random(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let Some(t) = target else { return 1 };
        let (owner, skill, level) = (flight.owner, flight.skill, flight.level);
        if self.combat_rules().is_none_or(|r| skill < 0 || (skill as usize) >= r.skills.len()) {
            return 1;
        }
        let (min_h, max_h) = self.skill_calc(owner, |c| (c.calc_min_damage(skill, level), c.calc_max_damage(skill, level)));
        let heal = {
            let Some(f) = self.st.combat.flights.get_mut(&guid) else { return 1 };
            f.seed.draw_below(max_h.wrapping_sub(min_h)) as i32 + min_h
        };
        let cur = self.u(t).stat(stat::HITPOINTS);
        let max_hp = self.u(t).stat(stat::MAXHP);
        if cur != max_hp && row.prog_overlay > 0 {
            self.st.combat.overlays.insert(t, row.prog_overlay as u16);
        }
        let next = cur.saturating_add(heal).min(max_hp);
        self.um(t).set(stat::HITPOINTS, next);
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::VitalRestore { frame, unit: t, mana: false, amount: next - cur });
        u32::from(row.collide_kill)
    }

    /// Hit 50 blocks targeted hits while the remaining frames exceed the first hit parameter.
    fn hit_block_hit_until_frame(&self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        if target.is_some() && Self::elapsed(flight) < flight.total - row.hit_par1 {
            2
        } else {
            0
        }
    }

    /// Hit 52 steps through eight cardinal and diagonal directions.
    fn hit_spawn_eight_direction_sub_missiles(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        let at = cell(flight.fixed);
        let stride = row.hit_par1.max(1) as usize;
        for k in (0..8).step_by(stride) {
            let offset = (SPREAD_8_X[k], SPREAD_8_Y[k]);
            let mut a = simple_args(sub, flight, at, (at.0 + offset.0, at.1 + offset.1));
            a.flag2 = true;
            if let Some(child) = self.creating_missile(flight.owner, &a)
                && let Some(f) = self.st.combat.flights.get_mut(&child)
            {
                f.target_xy = offset;
            }
        }
        1
    }

    /// The caster can finish the animation before impact. Read the parameter of
    /// the skill recorded on the missile, including presets above the class range.
    fn hit_spawn_monster_from_skill_param(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        if target.is_some() || !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let owner = flight.owner;
        let code = if self.u(owner).kind == UNIT_MONSTER {
            if !mon_skill::has_skill(self.st, owner, flight.skill) {
                return 1;
            }
            self.st.combat.monskill.param1.get(&(owner, flight.skill)).copied()
        } else {
            self.st.combat.skill_params.get(&owner).map(|p| p[0])
        };
        let Some(code) = code.filter(|&code| code >= 0) else { return 1 };
        let classes = crate::monster::live::ai_view::monstats_count(self);
        let at = cell(flight.fixed);
        if code < classes {
            self.spawn_monster_at_pos(owner, flight.room, at, code, mode::NEUTRAL, 1);
        } else if let Some(room) = flight.room
            && ((code - classes) as usize) < self.st.ai.super_unique_hc_idx.len()
        {
            self.st.combat.extra.super_uniques.push(MissileSuperUnique { room, at: [at.0, at.1], row: code - classes });
        }
        1
    }

    /// Hit 55 drains a percentage of current player mana, bounded by one and the available amount.
    /// Ignore non-player targets.
    fn hit_drain_target_mana_percent(&mut self, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let Some(t) = target else { return 2 };
        if self.u(t).kind != UNIT_PLAYER {
            return 2;
        }
        if row.hit_par1 <= 0 {
            return 1;
        }
        let cur = self.u(t).stat(cstat::MANA);
        if cur <= 0 {
            return 1;
        }
        let pct = row.hit_par1.clamp(1, 100);
        let drain = apply_percent(cur, pct, 100).clamp(1, cur);
        self.um(t).set(cstat::MANA, cur - drain);
        let frame = self.now();
        self.extra_log(ExtraMissileEvent::ManaDrain { frame, target: t, amount: drain });
        2
    }

    /// Hit 57 handles Tyrael and portal arrival once on wall impact or expiry.
    fn hit_spawn_tyrael_and_open_portal(&mut self, guid: u32, target: Option<UnitId>) -> u32 {
        if target.is_none() {
            self.portal_arrival(guid);
        }
        0
    }

    /// Hit 58 reseeds from x and draws both child offsets using the first hit parameter.
    fn hit_spawn_random_offset_sub_missile(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 || !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let at = cell(flight.fixed);
        let max_off = row.hit_par1.max(1);
        let width = max_off * 2 + 1;
        let (ux, uy) = {
            let Some(f) = self.st.combat.flights.get_mut(&guid) else { return 1 };
            f.seed = Seed::from_initial(at.0 as u32);
            let ux = f.seed.draw_below(width) as i32 + (at.0 - max_off);
            let uy = f.seed.draw_below(width) as i32 + (at.1 - max_off);
            (ux, uy)
        };
        let a = simple_args(sub, flight, at, (ux, uy));
        self.creating_missile(flight.owner, &a);
        1
    }

    /// Hit 59 emits two radial patterns with separate strides.
    fn hit_spawn_dual_radial_sub_missiles(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        let at = cell(flight.fixed);
        self.spawn_radial_pattern(flight.owner, at, sub, flight.skill, flight.level, row.hit_par1.max(1), 2, 0);
        1
    }

    // ---- Damage functions ----

    /// Dispatch shared damage effects 6, 8 and 13.
    pub(super) fn extra_damage_function(&mut self, flight: &mut Flight, row: &MissileRow, target: UnitId, damage: &mut Damage) -> bool {
        match row.srv_dmg_func {
            6 => {
                // Suppress the target's treasure drops unless the missile owner is a hireling.
                let owner_flags = crate::monster::live::ai_view::unit_flags(self, flight.owner);
                if owner_flags & UNITFLAG_ISMERC == 0 {
                    crate::monster::live::ai_view::set_unit_flag(self, target, UNITFLAG_NOTC, true);
                    self.st.combat.summon.set_flag(target, summon::uflag::NOTC, true);
                    let frame = self.now();
                    self.extra_log(ExtraMissileEvent::SetNotc { frame, target });
                }
            }
            8 => {
                // Apply the progress overlay to the target.
                if row.prog_overlay > 0 {
                    self.st.combat.overlays.insert(target, row.prog_overlay as u16);
                }
            }
            13 => {
                // Against monsters, scale physical damage by the owner's damage percentage before
                // applying the elemental bonus.
                if self.u(target).kind != UNIT_MONSTER {
                    return true;
                }
                let pct = self.u(flight.owner).stat(cstat::DAMAGEPERCENT);
                let phys = damage.phys;
                damage.phys = pct.wrapping_mul(phys) / 100 + phys;
                self.elemental_bonus_vs_undead_demon(flight, row, target, damage);
            }
            _ => return false,
        }
        true
    }
}
