//! A4Q2 Terror's End. Five seals and three seal bosses control Diablo's arrival in the Chaos
//! Sanctuary. This module also handles the Act V portal and Pandemonium Fortress gate. Quest
//! callbacks live in [`super::acts`].

use super::{ObjectOperate, Quests, Request, Seeds, Spawn, Target, TimerFn, UnitRef, int, qs, quest_state, real, unit};

const DIABLO: i32 = 0xF3;
/// Seal classes 0x188..=0x18C in activation array order.
const SEAL_FIRST: i32 = 0x188;
/// Glow marking a seal boss spawn.
pub(crate) const SEAL_GLOW: i32 = 0x83;
/// Act V portal object.
const ACT5_PORTAL: i32 = 0x236;
const CHAOS_SANCTUARY: i32 = 0x6C;
const HARROGATH: i32 = 0x6D;
/// Neutral monster animation mode.
const MODE_NEUTRAL: u8 = 1;
/// Superunique rows for Infector of Souls, Grand Vizier of Chaos and Lord De Seis.
const BOSS_INFECTOR: i32 = 0x24;
const BOSS_SEIS: i32 = 0x25;
const BOSS_VISIER: i32 = 0x26;

/// Seal and portal state stored in [`super::Specific`].
#[derive(Clone, Debug, Default)]
pub struct Data {
    /// Diablo's start point object, absent until loaded.
    pub seal_object: Option<u32>,
    pub diablo_spawned: bool,
    pub all_seals_activated: bool,
    pub infector: (i32, i32),
    pub seis: (i32, i32),
    pub visier: (i32, i32),
    /// Mode for the next Act V portal.
    pub last_portal_mode: i32,
}

/// Try to place Diablo at the target with radii -1, 5 and 10.
pub fn spawn_diablo(q: &mut Quests, index: usize, room: Option<u32>, x: i32, y: i32, seeds: &mut dyn Seeds) -> Option<Target> {
    let mut diablo = None;
    for radius in [-1, 5, 10] {
        let spawn = Spawn::MonsterAt { class: DIABLO, room, x, y, mode: MODE_NEUTRAL, radius, flags: 0 };
        diablo = q.spawn_now(&spawn, seeds);
        if diablo.is_some() {
            break;
        }
    }
    let diablo = diablo?;
    q.request(Request::InitFlags { unit: diablo.unit() });
    q.list[index].sp.a4q2.diablo_spawned = true;
    Some(diablo)
}

/// After ten timer runs, spawn Diablo at the start point. Returning true removes the timer.
pub fn wait_for_diablo(q: &mut Quests, index: usize, seeds: &mut dyn Seeds) -> bool {
    let sp = &mut q.list[index].sp;
    sp.kill_tick = sp.kill_tick.wrapping_add(1);
    if sp.kill_tick < 10 || !sp.waiting_seal_spawn {
        return false;
    }
    let Some(object) = sp.a4q2.seal_object.and_then(|guid| q.unit(unit::OBJECT, guid)) else { return false };
    if spawn_diablo(q, index, object.room, object.x, object.y, seeds).is_none() {
        return false;
    }
    let sp = &mut q.list[index].sp;
    sp.waiting_spawn = false;
    sp.spawn_started = false;
    true
}

/// Check whether all five seals are active.
pub fn all_seals_activated(q: &Quests) -> bool {
    q.find(int::TERRORS_END).is_some_and(|index| q.list[index].sp.a4q2.all_seals_activated)
}

/// Read the flag set by the Diablo kill broadcast.
pub fn is_diablo_spawned(q: &Quests) -> bool {
    q.find(int::TERRORS_END).is_some_and(|index| q.list[index].sp.killed_broadcast)
}

/// A classic game is complete when the quest is absent or Diablo's death has been broadcast.
pub fn is_classic_game_completed(q: &Quests) -> bool {
    if q.expansion {
        return false;
    }
    q.find(int::TERRORS_END).map_or(true, |index| q.list[index].sp.killed_broadcast)
}

/// Send event 0xC, then kill all living hostile monsters (alignment 0) in the Chaos Sanctuary
/// except Diablo.
pub fn activate_all_seals_kill_chaos(q: &mut Quests, index: usize) {
    if q.list[index].sp.a4q2.all_seals_activated {
        return;
    }
    q.list[index].sp.a4q2.all_seals_activated = true;
    q.notify_players_about_event(0xC);
    q.request(Request::KillLevelMonsters { level: CHAOS_SANCTUARY, except_class: DIABLO });
}

/// Recheck the five seals and three boss kills after a seal opens, a boss dies or the start point
/// loads.
fn check_seals_and_bosses(q: &mut Quests, index: usize) {
    let sp = &q.list[index].sp;
    if !sp.seals.iter().all(|&seal| seal) || sp.seal_kills != 3 {
        return;
    }
    activate_all_seals_kill_chaos(q, index);
    start_diablo_spawn(q, index);
}

/// Arm the one-tick spawn timer only once.
pub fn start_diablo_spawn(q: &mut Quests, index: usize) {
    let sp = &mut q.list[index].sp;
    if sp.spawn_started {
        return;
    }
    sp.kill_tick = 0;
    sp.waiting_spawn = true;
    sp.diablo_killed = false;
    sp.spawn_started = true;
    q.add_timer(int::TERRORS_END, TimerFn::QuitAfterDiablo, 1);
}

/// Register Diablo's start point and recheck spawn conditions.
pub fn init_diablo_start_point(q: &mut Quests, object: Option<Target>) {
    let Some(index) = q.find(int::TERRORS_END) else { return };
    if q.list[index].sp.a4q2.diablo_spawned {
        return;
    }
    q.list[index].sp.waiting_seal_spawn = true;
    q.list[index].sp.a4q2.seal_object = object.map(|object| object.guid);
    check_seals_and_bosses(q, index);
}

/// Open a neutral seal in mode 1, schedule the animation end after `FrameCnt[1] >> 7` frames and
/// record activation.
pub fn seal_activate(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if op.object.mode != 0 {
        return 0;
    }
    let object = op.object.unit();
    q.request(Request::SetMode { unit: object, mode: 1 });
    q.request(Request::SetEvent { unit: object, event: 1, delay: op.frame_count1 >> 7 });
    let Some(index) = q.find(int::TERRORS_END) else { return 0 };
    if let Some(seal) = usize::try_from(op.object.class - SEAL_FIRST).ok().filter(|&seal| seal < 5) {
        q.list[index].sp.seals[seal] = true;
    }
    check_seals_and_bosses(q, index);
    0
}

/// Find a size 3 location for glow 0x83 using mask 0x3F11 and distances 13, 14 and 15 for seals 1,
/// 3 and 5. Save the result for the boss.
fn create_seal_glow(q: &mut Quests, op: &ObjectOperate, point: (i32, i32), seal: u8, seeds: &mut dyn Seeds) -> Option<(i32, i32)> {
    let room = seeds.nearby_room(op.object.room?, point.0, point.1)?;
    let distance = match seal {
        1 => 0xD,
        3 => 0xE,
        _ => 0xF,
    };
    let glow = Spawn::Object { class: SEAL_GLOW, room: Some(room), x: point.0, y: point.1, mode: 0 };
    // A failed attempt leaves the seal closed until another interaction.
    let glow = q.spawn_now(&Spawn::Found { size: 3, mask: 0x3F11, distance, inner: Box::new(glow) }, seeds)?;
    if let Some(room) = glow.room {
        q.request(Request::RoomPortalFlag { room, on: true });
    }
    seal_activate(q, op);
    Some((glow.x, glow.y))
}

/// Create glows 1, 2 and 3 for seals 1, 3 and 5 at offsets (-12, -52), (-39, 33) and (32, 16)
/// respectively.
pub fn seal_create_glow(q: &mut Quests, op: &ObjectOperate, glow: u8, seeds: &mut dyn Seeds) -> u32 {
    if op.object.mode != 0 {
        return 0;
    }
    let Some(index) = q.find(int::TERRORS_END) else { return 0 };
    let (dx, dy, seal) = match glow {
        1 => (-0xC, -0x34, 1),
        2 => (-0x27, 0x21, 3),
        _ => (0x20, 0x10, 5),
    };
    let point = (op.object.x + dx, op.object.y + dy);
    set_boss_point(q, index, glow, point);
    if let Some(found) = create_seal_glow(q, op, point, seal, seeds) {
        set_boss_point(q, index, glow, found);
    }
    0
}

fn set_boss_point(q: &mut Quests, index: usize, glow: u8, point: (i32, i32)) {
    let data = &mut q.list[index].sp.a4q2;
    match glow {
        1 => data.infector = point,
        2 => data.seis = point,
        _ => data.visier = point,
    }
}

/// Glow event 7 in the Chaos Sanctuary spawns a boss at the saved point. Retry after ten frames on
/// failure.
pub fn spawn_seal_boss(q: &mut Quests, glow: Target, seeds: &mut dyn Seeds) {
    let Some(index) = q.find(int::TERRORS_END) else { return };
    let data = &q.list[index].sp.a4q2;
    let at = (glow.x, glow.y);
    let (boss, point) = if at == data.infector {
        (BOSS_INFECTOR, data.infector)
    } else if at == data.seis {
        (BOSS_SEIS, data.seis)
    } else if at == data.visier {
        (BOSS_VISIER, data.visier)
    } else {
        return;
    };
    let spawn = Spawn::SuperUnique { super_unique: boss, room: glow.room, x: point.0, y: point.1 };
    if q.spawn_now(&spawn, seeds).is_none() {
        q.request(Request::SetEvent { unit: glow.unit(), event: 7, delay: 10 });
    }
}

/// Start the portal in mode 1 on first load, then mode 2.
pub fn init_last_last_portal(q: &mut Quests, object: UnitRef) {
    let Some(index) = q.find(int::TERRORS_END) else { return };
    let data = &mut q.list[index].sp.a4q2;
    let mode = if data.last_portal_mode != 2 {
        data.last_portal_mode = 2;
        1
    } else {
        2
    };
    q.request(Request::SetMode { unit: object, mode });
}

/// Place portal 0x236 five subtiles east of Tyrael using size 2, mask 0x400 and up to 12 attempts.
pub fn spawn_diablo_portal(q: &mut Quests, index: usize, tyrael: Option<Target>, seeds: &mut dyn Seeds) {
    let Some(tyrael) = tyrael else { return };
    let portal = Spawn::Object { class: ACT5_PORTAL, room: tyrael.room, x: tyrael.x + 5, y: tyrael.y, mode: 1 };
    let Some(portal) = q.spawn(Spawn::Found { size: 2, mask: 0x400, distance: 0xC, inner: Box::new(portal) }, seeds) else { return };
    let sp = &mut q.list[index].sp;
    sp.portal_check = false;
    sp.portal_spawned = true;
    q.request(Request::InitFlags { unit: portal.unit() });
}

/// After Terror's End in an expansion game, grant the Act IV player access to Act V. Send quest
/// state 0x17 alert 2 and the act transition when allowed, then move to Harrogath and enable its
/// waypoint.
pub fn pandemonium_fortress_gate(q: &mut Quests, op: &ObjectOperate) -> u32 {
    if !q.expansion {
        return 0;
    }
    let player = op.player;
    if !q.qget(player, real::TERRORS_END, qs::COMPLETED) && !q.qget(player, real::TERRORS_END, qs::JUST_COMPLETED) {
        q.sound(player, 0x13);
        return 0;
    }
    if q.players[player].room.is_none() || q.player_act(player) != Some(3) {
        return 0;
    }
    let client = q.players[player].client;
    if !q.qget(player, real::ABLE_ACT5, qs::COMPLETED) {
        q.qset(player, real::ABLE_ACT5, qs::COMPLETED);
        q.qset(player, real::ABLE_ACT5, qs::JUST_COMPLETED);
        if !q.players[player].trade_busy {
            q.request(Request::ClearInteraction { client });
            q.players[player].cutscene_pending = true;
            q.send(player, quest_state(int::TERRORS_END, 2, 0, 0));
            q.send(player, super::ServerMessage::Cinematic(super::s2c::Cinematic { cinematic: 5 }).encode());
        }
    }
    // Move the player to Harrogath in Act V.
    q.request(Request::Warp { client, level: HARROGATH, mode: 5, object: None });
    q.send_quest_info(player);
    q.request(Request::EnableWaypoint { client, level: HARROGATH });
    0
}
