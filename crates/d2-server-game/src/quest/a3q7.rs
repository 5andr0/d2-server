//! A3Q7 After Mephisto's death the Dark Wanderer walks to his destination in Kurast Docks. His
//! timer opens the portals and grants Act III players access to Act IV.

use super::quests::handlers;
use super::{Args, Kind, QuestData, Quests, Seeds, SeqFilter, Spawn, StatusFilter, Target, ev, int, qs, real};

/// The Dark Wanderer's monster class.
const DARK_WANDERER: i32 = 0x170;
/// Portal object class.
const PORTAL: i32 = 0x83;
/// Collision mask for choosing the Wanderer's destination.
const COLLISION_MASK: u32 = 0x3C01;
/// Portal offsets (x, y).
const PORTAL_OFFSETS: [(i32, i32); 8] = [(-3, -3), (-3, 0), (-3, 3), (0, -3), (0, 3), (3, -3), (3, 0), (-3, 3)];
const TIMER_PORTALS: u8 = 0;

/// Wanderer placement and portal timing.
#[derive(Clone, Debug, Default)]
pub struct Data {
    pub has_spawn_coords: bool,
    /// The Wanderer has yet to spawn.
    pub spawn_pending: bool,
    pub coords_adjusted: bool,
    pub x: i32,
    pub y: i32,
    pub portals_spawned: bool,
    pub timer_started: bool,
    pub wanderer_guid: u32,
}

/// Share Hratli's quest record without gossip or sequence filtering.
pub fn init(quest: &mut QuestData) {
    quest.handlers = handlers(&[ev::STARTED_GAME]);
    quest.gossip = &[];
    quest.active = true;
    quest.state = 0;
    quest.prev = 0;
    quest.sp.a3q7 = Data { spawn_pending: true, ..Data::default() };
    quest.real = real::SPOKE_TO_HRATLI;
    quest.status = StatusFilter::False;
    quest.seq = SeqFilter::None;
    quest.kind = Kind::DarkWanderer;
}

pub fn call(q: &mut Quests, index: usize, event: u8, args: &Args, _seeds: &mut dyn Seeds) {
    if event != ev::STARTED_GAME {
        return;
    }
    let Some(player) = args.player else { return };
    if !q.qget(player, real::UNKNOWN_DUPLICATE1, qs::COMPLETED) {
        return;
    }
    q.set_game_flag(real::UNKNOWN_DUPLICATE1, qs::JUST_COMPLETED);
    q.list[index].sp.a3q7.spawn_pending = false;
}

/// The Wanderer offers no quest dialogue.
pub fn active(_q: &Quests, _index: usize, _class: i32, _player: usize) -> bool {
    false
}

/// Adjust the walk target once to avoid occupied positions.
pub fn spawn_coords(q: &mut Quests, wanderer: Target, seeds: &mut dyn Seeds) -> Option<(i32, i32)> {
    let index = q.find(int::UNKNOWN_DUPLICATE1)?;
    let data = &q.list[index].sp.a3q7;
    if !data.has_spawn_coords {
        return None;
    }
    let (sx, sy) = (data.x, data.y);
    if data.coords_adjusted {
        return Some((sx, sy));
    }
    q.list[index].sp.a3q7.coords_adjusted = true;
    let unit = wanderer.unit();
    let mut collides = |x, y| seeds.collides(unit, x, y, COLLISION_MASK);
    let (mut x, mut y) = (sx, sy - 0x14);
    if collides(x, y) {
        y += 9;
        if collides(x, y) {
            x += 2;
            if collides(x, y) {
                x -= 4;
                if collides(x, y) {
                    x = sx;
                    y = sy - 8;
                    if collides(x, y) {
                        y += 5;
                    }
                }
            }
        }
    }
    let data = &mut q.list[index].sp.a3q7;
    data.x = x;
    data.y = y;
    Some((x, y))
}

/// Spawn the Wanderer seven subtiles east of the marker.
pub fn init_dark_wanderer(q: &mut Quests, object: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::UNKNOWN_DUPLICATE1) else { return };
    if q.list[index].sp.a3q7.spawn_pending {
        let (x, y) = (object.x + 7, object.y);
        q.list[index].sp.a3q7.x = x;
        q.list[index].sp.a3q7.y = y;
        // Use the marker's room until the world resolves the nearby position.
        let spawn = Spawn::MonsterAt { class: DARK_WANDERER, room: object.room, x, y, mode: 1, radius: -1, flags: 0 };
        if q.spawn(spawn, seeds).is_some() {
            q.list[index].sp.a3q7.spawn_pending = false;
        }
    }
    q.list[index].sp.a3q7.has_spawn_coords = true;
}

/// Grant Act IV access to eligible Act III players.
fn set_able_act4(q: &mut Quests, _index: usize, player: usize) {
    if q.qget(player, real::UNKNOWN_DUPLICATE1, qs::COMPLETED) || q.players[player].room.is_none() {
        return;
    }
    if q.player_act(player) == Some(2) {
        q.qset(player, real::UNKNOWN_DUPLICATE1, qs::COMPLETED);
    }
}

/// Select portal positions from a single quest seed draw.
pub fn portal_offsets(draw: u32) -> &'static [(i32, i32)] {
    &PORTAL_OFFSETS[(draw & 1) as usize..]
}

/// Spawn the portals and grant Act IV access.
pub fn timer(q: &mut Quests, index: usize, _tag: u8, seeds: &mut dyn Seeds) -> bool {
    if q.list[index].sp.a3q7.portals_spawned {
        return true;
    }
    q.for_players(index, set_able_act4);
    q.list[index].sp.a3q7.portals_spawned = true;
    q.list[index].sp.a3q7.timer_started = false;
    let guid = q.list[index].sp.a3q7.wanderer_guid;
    let Some(wanderer) = q.unit(super::unit::MONSTER, guid) else { return true };
    let draw = q.seed.draw();
    for &(dx, dy) in portal_offsets(draw) {
        let portal = Spawn::Object { class: PORTAL, room: wanderer.room, x: wanderer.x + dx, y: wanderer.y + dy, mode: 0 };
        q.spawn(Spawn::Found { size: 3, mask: 0x3F11, distance: 0xB, inner: Box::new(portal) }, seeds);
    }
    true
}

/// Arm the timer when the Wanderer reaches his destination.
pub fn start_portal_timer(q: &mut Quests, wanderer: Target) {
    let Some(index) = q.find(int::UNKNOWN_DUPLICATE1) else { return };
    let data = &mut q.list[index].sp.a3q7;
    if data.portals_spawned || data.timer_started {
        return;
    }
    data.timer_started = true;
    data.wanderer_guid = wanderer.guid;
    q.add_timer(int::UNKNOWN_DUPLICATE1, super::TimerFn::Quest(TIMER_PORTALS), 2);
}
