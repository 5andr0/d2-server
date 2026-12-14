//! Walk to a distant or obstructed item, player, corpse or NPC and retry the interaction on
//! arrival. Queue -1 for inventory pickup or -2 for cursor pickup. Corpse collision remains in
//! place during pathfinding.
//!
//! Running drains stamina outside town and falls back to walking at zero. Stop when the path ends
//! or no points are available. Other clients see movement toward the target or the next path point.
//! The controlling client receives no movement echo.

use crate::egress::frame::Game;

use super::generate::mode;
use super::ground::Loot;
use super::pickup::{UNIT_ITEM, UNIT_PLAYER as TARGET_PLAYER};
use crate::monster::live::{Area, State, combat::{pmode::TOWN_NEUTRAL, shapeshift::run_velocity_bonus}};
use crate::path::{CollisionMap, DynamicPath, PathEnv, PathTarget, TargetRef, UnitKind};

/// Neutral, walking and running modes.
pub(crate) const PLAYER_NEUTRAL: u32 = 1;
pub(crate) const PLAYER_WALK: u32 = 2;
pub(crate) const PLAYER_RUN: u32 = 3;
/// Player and item collision widths.
const PLAYER_SIZE: i32 = 2;
const ITEM_SIZE: i32 = 1;
/// Stamina and item stamina drain reduction.
const STAT_STAMINA: u32 = 10;
pub(crate) const STAT_ITEM_STAMINADRAINPCT: u32 = 154;
/// Torso equipment slot.
const BODY_TORSO: u8 = 3;
/// Player and monster unit types.
const UNIT_PLAYER: u32 = 0;
pub(crate) const UNIT_MONSTER: u32 = 1;

/// A unit order occupies the same pending slot as a pickup or interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WalkAction {
    Interact { to_cursor: bool },
    Skill { id: i32, left: bool },
}

/// Action to perform when this player's movement finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WalkRequest {
    pub(crate) client: usize,
    /// Target type for an item, object, player or NPC interaction.
    pub(crate) unit_type: u8,
    pub(crate) guid: u32,
    pub(crate) action: WalkAction,
}

impl WalkRequest {
    pub(crate) fn interact(client: usize, unit_type: u8, guid: u32, to_cursor: bool) -> Self {
        Self { client, unit_type, guid, action: WalkAction::Interact { to_cursor } }
    }

    pub(crate) fn to_cursor(self) -> bool {
        matches!(self.action, WalkAction::Interact { to_cursor: true })
    }
}

/// The movement host applies this decision to the player's current path.
pub(crate) enum InteractionMove {
    Keep,
    Stop,
    Approach(WalkRequest),
}

/// One player's movement in a standalone area.
#[derive(Clone, Debug)]
pub(crate) struct PlayerWalk {
    pub(crate) client: usize,
    path: DynamicPath,
    active: bool,
}

/// Class movement values for fixed-point walking speed, run bonus and stamina drain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ClassMovement {
    pub(crate) walk_velocity: i32,
    pub(crate) run_bonus: i32,
    pub(crate) run_drain: i32,
}

impl ClassMovement {
    /// Read walk speed (0x40), run speed (0x41) and drain (0x42).
    pub(crate) fn from_row(row: &[u8]) -> Option<Self> {
        let (walk, run, drain) = (i32::from(*row.get(0x40)?), i32::from(*row.get(0x41)?), i32::from(*row.get(0x42)?));
        Some(Self { walk_velocity: walk << 8, run_bonus: run_velocity_bonus(walk, run)?, run_drain: drain })
    }

    /// Run adds percentage points to the current modifiers before the shared speed floor.
    pub(crate) fn velocity(self, running: bool, percent: i32) -> i32 {
        let bonus = if running { self.run_bonus } else { 0 };
        self.walk_velocity.wrapping_mul(percent.wrapping_add(bonus).max(25)) / 100
    }
}

fn item_target(map: &CollisionMap, pos: (i32, i32)) -> PathTarget {
    PathTarget {
        kind: UnitKind::Item,
        pos: [pos.0 as u16, pos.1 as u16],
        size_x: ITEM_SIZE,
        door_orientation_1: None,
        room: map.room_at(pos.0, pos.1),
        removable: None,
    }
}

/// Clear the path target if the ground item disappears.
fn target_pos(loot: &Loot, guid: u32) -> Option<(i32, i32)> {
    loot.find(guid).map(|i| &loot.items[i].item).filter(|item| item.mode == mode::GROUND).map(|item| item.pos)
}

fn path_kind(unit_type: u8) -> UnitKind {
    match unit_type {
        TARGET_PLAYER => UnitKind::Player,
        t if u32::from(t) == UNIT_MONSTER => UnitKind::Monster,
        _ => UnitKind::Item,
    }
}

fn unit_type(kind: UnitKind) -> u8 {
    match kind {
        UnitKind::Player => TARGET_PLAYER,
        UnitKind::Monster => UNIT_MONSTER as u8,
        _ => UNIT_ITEM,
    }
}

/// Resolve the target's position and room, returning `None` when it disappears.
fn target_of(st: &State, kind: UnitKind, guid: u32) -> Option<PathTarget> {
    match kind {
        UnitKind::Player => {
            if let Some(body) = st.combat.corpses.iter().find(|c| c.guid == guid) {
                return Some(PathTarget {
                    kind: UnitKind::Player,
                    pos: [body.pos.0 as u16, body.pos.1 as u16],
                    size_x: PLAYER_SIZE,
                    door_orientation_1: None,
                    room: st.map.room_at(body.pos.0, body.pos.1),
                    removable: None,
                });
            }
            let unit = st.actor_by_guid(UNIT_PLAYER, guid)?;
            Some(crate::monster::live::path_target(st, unit.id))
        }
        UnitKind::Monster => {
            let unit = st.actor_by_guid(UNIT_MONSTER, guid)?;
            Some(crate::monster::live::path_target(st, unit.id))
        }
        _ => st.loot.as_ref().and_then(|loot| target_pos(loot, guid)).map(|pos| item_target(&st.map, pos)),
    }
}

/// Start a path at `pos` and move the player's collision with it if the player changed position
/// outside the walk.
fn player_walk<'w>(walks: &'w mut Vec<PlayerWalk>, map: &mut CollisionMap, client: usize, pos: (i32, i32)) -> &'w mut PlayerWalk {
    let cell = [pos.0 as u16, pos.1 as u16];
    let index = match walks.iter().position(|w| w.client == client) {
        Some(i) => i,
        None => {
            let path = DynamicPath::new_player(cell[0], cell[1], map.room_at(pos.0, pos.1), PLAYER_SIZE);
            walks.push(PlayerWalk { client, path, active: false });
            walks.len() - 1
        }
    };
    let walk = &mut walks[index];
    if walk.path.subtile() != cell {
        walk.path.remove_unit_collision(map);
        walk.path = DynamicPath::new_player(cell[0], cell[1], map.room_at(pos.0, pos.1), PLAYER_SIZE);
        walk.path.add_unit_collision(map);
        walk.active = false;
    }
    walk
}

/// Outside town, double the class drain, scale by torso speed and apply item reductions. Drain at
/// least one and return false at zero stamina.
pub(crate) fn drain_stamina(stamina: &mut i32, run_drain: i32, torso_speed: Option<i32>, drain_pct: i32) -> bool {
    let mut drain = run_drain * 2;
    if let Some(speed) = torso_speed {
        drain *= speed / 10 + 1;
    }
    if drain_pct != 0 {
        drain += drain_pct * drain / -100;
    }
    if drain < 1 {
        drain = 1;
    }
    *stamina -= drain;
    if *stamina <= 0 {
        *stamina = 0;
        return false;
    }
    true
}

/// A new unit target replaces both the path and the pending interaction.
pub(crate) fn cancel(st: &mut State, client: usize) {
    st.pending_interacts.remove(&client);
    if let Some(loot) = st.loot.as_mut()
        && let Some(walk) = loot.walks.iter_mut().find(|w| w.client == client)
    {
        walk.active = false;
        walk.path.zero_path_points_size();
    }
}

/// A nearby NPC stops the walk. The movement callback still owns the
/// pending action and retries it once when it sees the empty path.
pub(crate) fn zero_path_points_size(st: &mut State, client: usize) {
    if let Some(loot) = st.loot.as_mut()
        && let Some(walk) = loot.walks.iter_mut().find(|w| w.client == client)
    {
        walk.path.zero_path_points_size();
    }
}

/// Take only the request generated by this interaction.
pub(crate) fn take_request(st: &mut State, client: usize, unit_type: u8, guid: u32) -> InteractionMove {
    let Some(loot) = st.loot.as_mut() else { return InteractionMove::Keep };
    let Some(i) = loot.walk_requests.iter().position(|r| r.client == client && r.unit_type == unit_type && r.guid == guid) else {
        return InteractionMove::Keep;
    };
    InteractionMove::Approach(loot.walk_requests.remove(i))
}

/// Standalone areas run the approach themselves. A refused mode change still
/// replaces the pending action without disturbing the current route.
pub(crate) fn start(area: &mut Area, game: &mut Game, request: WalkRequest) -> bool {
    let started = if area.st.loot.is_some() && area.interaction_move_gate(request.client) {
        cancel(&mut area.st, request.client);
        start_one(&mut area.st, game, request)
    } else {
        false
    };
    area.st.pending_interacts.insert(request.client, request);
    started
}

pub(crate) fn start_skill(area: &mut Area, game: &mut Game, request: WalkRequest) {
    start(area, game, request);
}

fn idle_mode(map: &CollisionMap, path: &DynamicPath) -> u32 {
    if map.room_in_town(path.room) { TOWN_NEUTRAL } else { PLAYER_NEUTRAL }
}

fn start_one(st: &mut State, game: &mut Game, request: WalkRequest) -> bool {
    let player_guid = game.clients[request.client].guid;
    let Some(unit) = st.units.iter().position(|u| u.kind == UNIT_PLAYER && u.guid == player_guid) else { return false };
    let prev_act = st.map.active_act;
    if !st.map.room_acts.is_empty() {
        st.map.active_act = st.units[unit].room.map(|r| st.map.room_act(r as usize));
    }
    let kind = path_kind(request.unit_type);
    // Skip missing targets.
    let Some(target) = target_of(st, kind, request.guid) else {
        st.map.active_act = prev_act;
        return false;
    };
    let Some(loot) = st.loot.as_mut() else {
        st.map.active_act = prev_act;
        return false;
    };
    let Some(movement) = loot.data.class_movement(st.units[unit].class_id) else {
        loot.unported.push((request.guid, "walk start requires the class charstats row"));
        st.map.active_act = prev_act;
        return false;
    };
    let pos = st.units[unit].pos;
    let walk = player_walk(&mut loot.walks, &mut st.map, request.client, pos);
    // Set the target before starting the path.
    walk.path.room = st.map.room_at(pos.0, pos.1);
    walk.path.set_target(Some(TargetRef { kind, id: request.guid }));
    walk.path.restore_velocity_and_path_type();
    // Run without stamina falls back to Walk.
    let run = st.units[unit].stat(STAT_STAMINA) != 0;
    let points = walk.path.calculate_path(
        &mut PathEnv { map: &mut st.map, target: Some(target), owner_collision_removable: true, can_be_in_town: true, seed: None },
        false,
    );
    st.units[unit].do_update = true;
    if points == 0 {
        st.units[unit].mode = idle_mode(&st.map, &walk.path);
    } else {
        // Update velocity for the new movement mode.
        st.units[unit].mode = if run { PLAYER_RUN } else { PLAYER_WALK };
        let percent = st.combat.human_movement_percent(&st.units[unit]).unwrap_or(100);
        walk.path.set_velocities(movement.velocity(run, percent));
    }
    walk.active = points != 0;
    write_position(st, game, unit, request.client);
    st.map.active_act = prev_act;
    true
}

fn write_position(st: &mut State, game: &mut Game, unit: usize, client: usize) {
    let Some(walk) = st.loot.as_ref().and_then(|l| l.walks.iter().find(|w| w.client == client)) else { return };
    let [x, y] = walk.path.subtile();
    st.units[unit].pos = (i32::from(x), i32::from(y));
    st.units[unit].mirror_walk_path(&walk.path);
    let sp1 = walk.path.target;
    if let Some(vitals) = game.clients[client].unit.as_mut() {
        vitals.position = (u32::from(x), u32::from(y));
        // Path target used for velocity bytes in 0x95 and 0x96.
        vitals.path_sp1 = Some((u32::from(sp1[0]), u32::from(sp1[1])));
    }
}

/// Return target type, ID, room and next path point for observer movement messages.
pub(crate) fn move_target(st: &State, client: usize) -> Option<(Option<(u8, u32, Option<u32>)>, [u16; 2])> {
    let loot = st.loot.as_ref()?;
    let walk = loot.walks.iter().find(|w| w.client == client)?;
    let target = walk.path.target_unit.and_then(|t| {
        let room = match t.kind {
            UnitKind::Player => match st.combat.corpses.iter().find(|c| c.guid == t.id) {
                Some(body) => body.room,
                None => st.actor_by_guid(UNIT_PLAYER, t.id)?.room,
            },
            UnitKind::Monster => st.actor_by_guid(UNIT_MONSTER, t.id)?.room,
            _ => loot.items[loot.find(t.id)?].room,
        };
        Some((unit_type(t.kind), t.id, room))
    });
    Some((target, walk.path.target))
}

/// Advance active paths. Only movement completion consumes a pending interaction.
pub(crate) fn step(st: &mut State, game: &mut Game) -> Vec<WalkRequest> {
    let mut arrivals = Vec::new();
    let clients: Vec<usize> = st.loot.as_ref().map_or(Vec::new(), |l| l.walks.iter().filter(|w| w.active).map(|w| w.client).collect());
    for client in clients {
        let player_guid = game.clients[client].guid;
        let Some(unit) = st.units.iter().position(|u| u.kind == UNIT_PLAYER && u.guid == player_guid) else { continue };
        if !matches!(st.units[unit].mode, PLAYER_WALK | PLAYER_RUN) {
            continue;
        }
        let prev_act = st.map.active_act;
        if !st.map.room_acts.is_empty() {
            st.map.active_act = st.units[unit].room.map(|r| st.map.room_act(r as usize));
        }
        let target_ref = st.loot.as_ref().and_then(|l| l.walks.iter().find(|w| w.client == client)).and_then(|w| w.path.target_unit);
        let target = target_ref.and_then(|t| target_of(st, t.kind, t.id));
        let Some(loot) = st.loot.as_mut() else {
            st.map.active_act = prev_act;
            return arrivals;
        };
        let class_id = st.units[unit].class_id;
        let Some(movement) = loot.data.class_movement(class_id) else {
            st.map.active_act = prev_act;
            continue;
        };
        let index = loot.walks.iter().position(|w| w.client == client).expect("walk");
        if target_ref.is_some() && target.is_none() {
            loot.walks[index].path.set_target(None);
        }
        if st.units[unit].mode == PLAYER_RUN && !st.map.room_in_town(loot.walks[index].path.room) {
            let mut stamina = st.units[unit].stat(STAT_STAMINA);
            let (torso_speed, drain_pct) = loot.torso_speed_and_drain_pct(client);
            let left = drain_stamina(&mut stamina, movement.run_drain, torso_speed, drain_pct);
            st.units[unit].set(STAT_STAMINA, stamina);
            if let Some(vitals) = game.clients[client].unit.as_mut() {
                vitals.stamina = stamina;
            }
            if !left {
                // Start the path and update movement mode.
                let walk = &mut loot.walks[index];
                walk.path.restore_velocity_and_path_type();
                let points = walk.path.calculate_path(
                    &mut PathEnv { map: &mut st.map, target, owner_collision_removable: true, can_be_in_town: true, seed: None },
                    false,
                );
                st.units[unit].do_update = true;
                if points == 0 {
                    walk.active = false;
                    st.units[unit].mode = idle_mode(&st.map, &walk.path);
                    write_position(st, game, unit, client);
                    st.ai.record_player_history(st.units[unit].id, st.units[unit].pos);
                    st.map.active_act = prev_act;
                    continue;
                }
                st.units[unit].mode = PLAYER_WALK;
                walk.path.set_velocities(movement.walk_velocity);
            }
        }
        let walk = &mut loot.walks[index];
        if let Some(percent) = st.combat.human_movement_percent(&st.units[unit]) {
            walk.path.set_velocities(movement.velocity(st.units[unit].mode == PLAYER_RUN, percent));
        }
        let moving = walk.path.advance_unit_along_path(
            &mut PathEnv { map: &mut st.map, target, owner_collision_removable: true, can_be_in_town: true, seed: None },
            0x400,
        );
        st.map.active_act = prev_act;
        st.units[unit].do_update |= walk.path.take_owner_update();
        let [x, y] = walk.path.subtile();
        st.ai.record_player_history(st.units[unit].id, (i32::from(x), i32::from(y)));
        if !moving {
            // Enter idle mode before retrying the pending interaction.
            st.units[unit].mode = idle_mode(&st.map, &walk.path);
            st.units[unit].do_update = true;
            walk.active = false;
            if let Some(request) = st.pending_interacts.remove(&client) {
                arrivals.push(request);
            }
        }
        write_position(st, game, unit, client);
    }
    arrivals
}

impl Loot {
    /// Read torso speed and the stamina drain reduction from equipped items.
    pub(crate) fn torso_speed_and_drain_pct(&self, client: usize) -> (Option<i32>, i32) {
        let Some(inventory) = self.inventories.iter().find(|i| i.client == client) else { return (None, 0) };
        let tables = &self.data.tables;
        let torso = inventory.items.iter().find(|i| i.mode == mode::EQUIPMENT && i.body_loc == BODY_TORSO);
        let speed = torso.and_then(|i| tables.item(i.class_id)).map(|row| row.speed());
        (speed, inventory.item_stats.get(&(STAT_ITEM_STAMINADRAINPCT << 16)).copied().unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Use fixed-point walk speed and a minimum run percentage of 0x19.
    #[test]
    fn class_movement_follows_update_anim_speed() {
        let mut row = vec![0u8; 0xC4];
        row[0x40] = 6;
        row[0x41] = 9;
        row[0x42] = 20;
        let movement = ClassMovement::from_row(&row).unwrap();
        assert_eq!(movement, ClassMovement { walk_velocity: 1536, run_bonus: 50, run_drain: 20 });
        assert_eq!(movement.velocity(true, 100), 2304);
        row[0x41] = 1;
        assert_eq!(ClassMovement::from_row(&row).unwrap().velocity(true, 100), 1536 * 0x19 / 100);
        row[0x40] = 0;
        assert_eq!(ClassMovement::from_row(&row), None);
    }

    /// Check doubled drain, torso scaling, percentage reduction, minimum cost of one and exhaustion
    /// at zero.
    #[test]
    fn drain_stamina_follows_the_source() {
        let mut stamina = 1000;
        assert!(drain_stamina(&mut stamina, 20, None, 0));
        assert_eq!(stamina, 960);
        assert!(drain_stamina(&mut stamina, 20, Some(10), 0));
        assert_eq!(stamina, 880);
        assert!(drain_stamina(&mut stamina, 20, Some(5), 50));
        assert_eq!(stamina, 860);
        assert!(drain_stamina(&mut stamina, 20, None, 200));
        assert_eq!(stamina, 859);
        let mut low = 30;
        assert!(!drain_stamina(&mut low, 20, None, 0));
        assert_eq!(low, 0);
    }
}
