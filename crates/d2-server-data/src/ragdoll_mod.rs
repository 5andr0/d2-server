//! Built-in opt-in server companion plugin for `ragdoll-physics`
//! (Author: Idea by 4Spartah, <https://www.nexusmods.com/diablo2resurrected/mods/1402>).
//!
//! Activates only when a `ragdoll-physics` mod package (with `builtin_plugin = "ragdoll-physics"`)
//! is enabled in `--mods-dir` (offline TCP/IP or modded D2R 3.4 Realms). Keeps unmodded / vanilla
//! servers completely untouched via a single relaxed-atomic [`is_ragdoll_active`] check.
//!
//! ## Wire sub-protocol on the `ragdoll-physics` dynamic `0xEC` channel (canonical LE binary)
//! - `0x01` **S2C `CorpseGrab`** (`15` bytes):
//!   `[0x01][corpse_id: u32 LE][caster_id: u32 LE][skill_id: u16 LE][missile_id: u32 LE]`
//!   - Exclusively locks a grounded corpse to `(caster_id, skill_id, missile_id)` for vortex
//!     skills: Whirlwind (`151`), Twister (`240`), Tornado (`245`), Hurricane (`250`).
//!   - `missile_id` is `0` for caster-centered vortexes (Whirlwind, Hurricane) or the server's
//!     active missile GUID for moving vortex missiles (Tornado, Twister).
//!   - Marks the corpse `airborne = true` (unclickable/untargetable on server) with zero per-frame
//!     position spam while carried.
//! - `0x02` **S2C `CorpseLaunch`** (`15` bytes):
//!   `[0x02][corpse_id: u32 LE][origin_x: f32 LE][origin_y: f32 LE][skill_id: u16 LE]`
//!   - Launches nearby grounded, unlocked corpses for Corpse Explosion (`74`, excluding the
//!     detonated corpse), Leap (`132`), Leap Attack (`143`), and War Cry (`154`), marking them
//!     `airborne = true` during flight.
//! - `0x03` **S2C `CorpseLand`** (`13` bytes):
//!   `[0x03][corpse_id: u32 LE][target_x: f32 LE][target_y: f32 LE]`
//!   - Broadcast once when the launched or vortex-released corpse settles (either via a client
//!     `C2S 0x04` resting-spot report or when the 3-second fallback timer expires), after snapping
//!     to the nearest walkable tile, updating the corpse's authoritative `(x, y)` + room + `0x69`
//!     position sync, and clearing `airborne = false`.
//! - `0x04` **S2C `GrabRelease`** (`5` bytes):
//!   `[0x04][corpse_id: u32 LE]`
//!   - Broadcast immediately when the owning vortex ends so clients release the corpse along its
//!     live tangential velocity vector (spiral + gravity + ground slide) while the corpse stays
//!     `airborne = true` during its gliding fallback window.
//! - `0x04` **C2S `RequestCorpseTransport`** (`15` bytes, optional bounded client sync):
//!   `[0x04][corpse_id: u32 LE][target_x: f32 LE][target_y: f32 LE][flight_ticks: u16 LE]`

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use d2_mod::{
    HookFlow, LifecycleFrameTick, ModContext, ModNetTarget, ModPlugin, ModResult, Phase,
    PluginMetadata,
};

pub const RAGDOLL_BUILTIN_NAME: &str = "ragdoll-physics";

/// S2C sub-opcode `0x01`: exclusive vortex corpse grab (`15` bytes).
pub const SUB_OP_CORPSE_GRAB: u8 = 0x01;
/// S2C sub-opcode `0x02`: radial explosion/stomp corpse launch (`15` bytes).
pub const SUB_OP_CORPSE_LAUNCH: u8 = 0x02;
/// S2C sub-opcode `0x03`: authoritative corpse landing on walkable tile (`13` bytes).
pub const SUB_OP_CORPSE_LAND: u8 = 0x03;
/// S2C sub-opcode `0x04`: vortex ended; release corpse to glide/slide along tangential velocity (`5` bytes).
pub const SUB_OP_GRAB_RELEASE: u8 = 0x04;
/// C2S sub-opcode `0x04`: optional bounded client transport / resting-spot report (`15` bytes).
pub const SUB_OP_REQUEST_TRANSPORT: u8 = 0x04;

pub const SKILL_CORPSE_EXPLOSION: u16 = 74;
pub const SKILL_LEAP: u16 = 132;
pub const SKILL_LEAP_ATTACK: u16 = 143;
pub const SKILL_WHIRLWIND: u16 = 151;
pub const SKILL_WAR_CRY: u16 = 154;
pub const SKILL_TWISTER: u16 = 240;
pub const SKILL_TORNADO: u16 = 245;
pub const SKILL_HURRICANE: u16 = 250;

const LAUNCH_FLIGHT_TICKS: u16 = 75;
const VORTEX_GLIDE_FALLBACK_TICKS: u16 = 75;
const MAX_CLIENT_FLIGHT_TICKS: u16 = 75;
const MAX_CLIENT_DISPLACEMENT: i32 = 28;

const fn launch_throw_dist(skill_id: u16) -> i32 {
    match skill_id {
        SKILL_CORPSE_EXPLOSION => 14,
        SKILL_LEAP | SKILL_LEAP_ATTACK => 10,
        SKILL_WAR_CRY => 8,
        _ => 8,
    }
}

static RAGDOLL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Lock-free ~1 ns check for whether the optional `ragdoll-physics` server companion is enabled.
#[inline]
pub fn is_ragdoll_active() -> bool {
    RAGDOLL_ACTIVE.load(Ordering::Relaxed)
}

/// Exclusive owner key for a vortex effect carrying grabbed corpses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct VortexKey {
    pub caster_id: u32,
    pub skill_id: u16,
    pub missile_id: u32,
}

/// Live vortex snapshot supplied by the game loop on each frame when [`is_ragdoll_active`] is true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveVortex {
    pub caster_id: u32,
    pub skill_id: u16,
    pub missile_id: u32,
    pub x: i32,
    pub y: i32,
    pub radius: i32,
}

impl ActiveVortex {
    pub const fn key(&self) -> VortexKey {
        VortexKey {
            caster_id: self.caster_id,
            skill_id: self.skill_id,
            missile_id: self.missile_id,
        }
    }
}

/// Authoritative explosion / stomp launch impulse supplied by game skill handlers when
/// [`is_ragdoll_active`] is true.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RagdollBlast {
    pub origin_x: i32,
    pub origin_y: i32,
    pub skill_id: u16,
    pub radius: i32,
    /// Corpse GUID to exclude (e.g. the detonated corpse itself on Corpse Explosion `74`).
    pub exclude_corpse_id: Option<u32>,
}

thread_local! {
    static FRAME_ACTIVE_VORTEXES: RefCell<Vec<ActiveVortex>> = const { RefCell::new(Vec::new()) };
    static FRAME_PENDING_BLASTS: RefCell<Vec<RagdollBlast>> = const { RefCell::new(Vec::new()) };
}

/// Publish the current frame's active vortexes (`Whirlwind`, `Hurricane`, `Tornado`, `Twister`)
/// on the game frame thread before dispatching `lifecycle.frame_tick`.
pub fn set_active_vortexes(vortexes: Vec<ActiveVortex>) {
    FRAME_ACTIVE_VORTEXES.with(|cell| {
        *cell.borrow_mut() = vortexes;
    });
}

/// Queue a radial corpse-launch impulse (`Corpse Explosion`, `Leap`, `Leap Attack`, `War Cry`)
/// on the game frame thread.
pub fn record_ragdoll_blast(blast: RagdollBlast) {
    if !is_ragdoll_active() {
        return;
    }
    FRAME_PENDING_BLASTS.with(|cell| {
        cell.borrow_mut().push(blast);
    });
}

fn take_frame_vortexes() -> Vec<ActiveVortex> {
    FRAME_ACTIVE_VORTEXES.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

fn take_pending_blasts() -> Vec<RagdollBlast> {
    FRAME_PENDING_BLASTS.with(|cell| std::mem::take(&mut *cell.borrow_mut()))
}

/// Encode S2C `0x01 CorpseGrab` (`15` bytes) for the `ragdoll-physics` dynamic `0xEC` channel.
pub fn encode_corpse_grab(
    corpse_id: u32,
    caster_id: u32,
    skill_id: u16,
    missile_id: u32,
) -> [u8; 15] {
    let mut out = [0u8; 15];
    out[0] = SUB_OP_CORPSE_GRAB;
    out[1..5].copy_from_slice(&corpse_id.to_le_bytes());
    out[5..9].copy_from_slice(&caster_id.to_le_bytes());
    out[9..11].copy_from_slice(&skill_id.to_le_bytes());
    out[11..15].copy_from_slice(&missile_id.to_le_bytes());
    out
}

/// Encode S2C `0x02 CorpseLaunch` (`15` bytes) for the `ragdoll-physics` dynamic `0xEC` channel.
pub fn encode_corpse_launch(
    corpse_id: u32,
    origin_x: f32,
    origin_y: f32,
    skill_id: u16,
) -> [u8; 15] {
    let mut out = [0u8; 15];
    out[0] = SUB_OP_CORPSE_LAUNCH;
    out[1..5].copy_from_slice(&corpse_id.to_le_bytes());
    out[5..9].copy_from_slice(&origin_x.to_le_bytes());
    out[9..13].copy_from_slice(&origin_y.to_le_bytes());
    out[13..15].copy_from_slice(&skill_id.to_le_bytes());
    out
}

/// Encode S2C `0x03 CorpseLand` (`13` bytes) for the `ragdoll-physics` dynamic `0xEC` channel.
pub fn encode_corpse_land(corpse_id: u32, target_x: f32, target_y: f32) -> [u8; 13] {
    let mut out = [0u8; 13];
    out[0] = SUB_OP_CORPSE_LAND;
    out[1..5].copy_from_slice(&corpse_id.to_le_bytes());
    out[5..9].copy_from_slice(&target_x.to_le_bytes());
    out[9..13].copy_from_slice(&target_y.to_le_bytes());
    out
}

/// Encode S2C `0x04 GrabRelease` (`5` bytes) for the `ragdoll-physics` dynamic `0xEC` channel.
pub fn encode_grab_release(corpse_id: u32) -> [u8; 5] {
    let mut out = [0u8; 5];
    out[0] = SUB_OP_GRAB_RELEASE;
    out[1..5].copy_from_slice(&corpse_id.to_le_bytes());
    out
}

#[derive(Clone, Copy, Debug)]
struct GrabbedCorpse {
    owner: VortexKey,
    last_x: i32,
    last_y: i32,
}

#[derive(Clone, Copy, Debug)]
struct LaunchedCorpse {
    land_frame: u64,
    anchor_x: i32,
    anchor_y: i32,
    target_x: i32,
    target_y: i32,
}

#[derive(Default)]
struct RagdollState {
    last_frame: u64,
    /// Corpses exclusively locked to an active vortex `(caster_id, skill_id, missile_id)`.
    grabbed: BTreeMap<u32, GrabbedCorpse>,
    /// Corpses currently flying/gliding from a radial blast launch or vortex release.
    launched: BTreeMap<u32, LaunchedCorpse>,
}

fn clamp_displacement(req_x: i32, req_y: i32, anchor_x: i32, anchor_y: i32) -> (i32, i32) {
    let dx = (req_x - anchor_x).clamp(-MAX_CLIENT_DISPLACEMENT, MAX_CLIENT_DISPLACEMENT);
    let dy = (req_y - anchor_y).clamp(-MAX_CLIENT_DISPLACEMENT, MAX_CLIENT_DISPLACEMENT);
    (anchor_x + dx, anchor_y + dy)
}

fn closer_anchor(req_x: i32, req_y: i32, a: (i32, i32), b: (i32, i32)) -> (i32, i32) {
    let dist2 = |(ax, ay): (i32, i32)| -> i64 {
        let dx = i64::from(req_x) - i64::from(ax);
        let dy = i64::from(req_y) - i64::from(ay);
        dx * dx + dy * dy
    };
    if dist2(a) <= dist2(b) { a } else { b }
}

fn project_launch_landing(
    corpse_x: i32,
    corpse_y: i32,
    origin_x: i32,
    origin_y: i32,
    throw_dist: i32,
    corpse_id: u32,
) -> (i32, i32) {
    let mut dx = corpse_x - origin_x;
    let mut dy = corpse_y - origin_y;
    if dx == 0 && dy == 0 {
        dx = if corpse_id & 1 == 0 { 1 } else { -1 };
        dy = if corpse_id & 2 == 0 { 1 } else { -1 };
    }
    let norm = ((dx * dx + dy * dy) as f64).sqrt().max(1.0);
    let tx = corpse_x + ((dx as f64 / norm) * f64::from(throw_dist)).round() as i32;
    let ty = corpse_y + ((dy as f64 / norm) * f64::from(throw_dist)).round() as i32;
    (tx, ty)
}

fn project_vortex_release(last_x: i32, last_y: i32, corpse_id: u32) -> (i32, i32) {
    const OFFSETS: [(i32, i32); 8] = [
        (5, 0),
        (4, 4),
        (0, 5),
        (-4, 4),
        (-5, 0),
        (-4, -4),
        (0, -5),
        (4, -4),
    ];
    let (ox, oy) = OFFSETS[(corpse_id as usize) % OFFSETS.len()];
    (last_x + ox, last_y + oy)
}

/// Server-side built-in companion plugin for `ragdoll-physics`.
pub struct RagdollPhysicsPlugin {
    meta: PluginMetadata,
    state: Arc<Mutex<RagdollState>>,
}

impl RagdollPhysicsPlugin {
    pub fn new() -> Self {
        let mut meta = PluginMetadata::new(RAGDOLL_BUILTIN_NAME, "Ragdoll Physics", "1.0.0");
        meta.min_version = "1.0.0".to_owned();
        meta.required = false;
        meta.description = "Authoritative multiplayer corpse grab, launch, and walkable landing sync for ragdoll-physics.".to_owned();
        Self {
            meta,
            state: Arc::new(Mutex::new(RagdollState::default())),
        }
    }
}

impl Default for RagdollPhysicsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RagdollPhysicsPlugin {
    fn drop(&mut self) {
        RAGDOLL_ACTIVE.store(false, Ordering::Relaxed);
    }
}

impl ModPlugin for RagdollPhysicsPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.meta.clone()
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        RAGDOLL_ACTIVE.store(true, Ordering::Relaxed);
        let state_tick = Arc::clone(&self.state);
        let plugin_id = ctx.plugin_id().clone();

        ctx.register_hook::<LifecycleFrameTick, _>(Phase::After, 0, move |payload| {
            let frame = payload.frame_index;
            let active_vortexes = take_frame_vortexes();
            let pending_blasts = take_pending_blasts();
            let channel_id = crate::mods::channel_for_mod(plugin_id.as_str());

            let Ok(units) = crate::mods::query_active_world_units() else {
                let mut st = state_tick.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = frame;
                return HookFlow::Continue;
            };

            let live_corpses: BTreeMap<u32, d2_mod::WorldUnitSnapshot> = units
                .into_iter()
                .filter(|u| u.is_corpse)
                .map(|u| (u.unit_id, u))
                .collect();

            let vortex_map: BTreeMap<VortexKey, ActiveVortex> = active_vortexes
                .iter()
                .copied()
                .map(|v| (v.key(), v))
                .collect();

            let mut to_land: Vec<(u32, i32, i32)> = Vec::new();
            let mut released_events: Vec<u32> = Vec::new();
            let mut grabbed_events: Vec<(u32, VortexKey)> = Vec::new();
            let mut launched_events: Vec<(u32, i32, i32, u16)> = Vec::new();

            {
                let mut st = state_tick.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = frame;

                // Drop stale state for corpses that were removed/despawned from the area.
                st.grabbed.retain(|id, _| live_corpses.contains_key(id));
                st.launched.retain(|id, _| live_corpses.contains_key(id));

                // 1. Update grabbed corpses whose owning vortex is still alive; release any whose
                //    owning vortex ended with S2C 0x04 GrabRelease + gliding fallback window.
                let mut released = Vec::new();
                for (&corpse_id, entry) in &mut st.grabbed {
                    if let Some(v) = vortex_map.get(&entry.owner) {
                        entry.last_x = v.x;
                        entry.last_y = v.y;
                    } else {
                        let (tx, ty) =
                            project_vortex_release(entry.last_x, entry.last_y, corpse_id);
                        released.push((corpse_id, entry.last_x, entry.last_y, tx, ty));
                    }
                }
                for (corpse_id, anchor_x, anchor_y, tx, ty) in released {
                    st.grabbed.remove(&corpse_id);
                    st.launched.insert(
                        corpse_id,
                        LaunchedCorpse {
                            land_frame: frame
                                .saturating_add(u64::from(VORTEX_GLIDE_FALLBACK_TICKS)),
                            anchor_x,
                            anchor_y,
                            target_x: tx,
                            target_y: ty,
                        },
                    );
                    released_events.push(corpse_id);
                }

                // 2. Collect due fallback landings from radial launch flights and vortex glides.
                let due_launches: Vec<(u32, i32, i32)> = st
                    .launched
                    .iter()
                    .filter(|(_, l)| l.land_frame <= frame)
                    .map(|(&id, l)| (id, l.target_x, l.target_y))
                    .collect();
                for (corpse_id, tx, ty) in due_launches {
                    st.launched.remove(&corpse_id);
                    to_land.push((corpse_id, tx, ty));
                }

                // 3. Exclusive vortex grab pass: only grounded, unlocked corpses may be picked up.
                for v in &active_vortexes {
                    if !matches!(
                        v.skill_id,
                        SKILL_WHIRLWIND | SKILL_TWISTER | SKILL_TORNADO | SKILL_HURRICANE
                    ) {
                        continue;
                    }
                    let r2 = v.radius * v.radius;
                    let key = v.key();
                    for unit in live_corpses.values() {
                        if unit.airborne
                            || st.grabbed.contains_key(&unit.unit_id)
                            || st.launched.contains_key(&unit.unit_id)
                        {
                            continue;
                        }
                        let dx = unit.x - v.x;
                        let dy = unit.y - v.y;
                        if dx * dx + dy * dy <= r2
                            && crate::mods::set_active_corpse_airborne(unit.unit_id, true)
                                .unwrap_or(false)
                        {
                            st.grabbed.insert(
                                unit.unit_id,
                                GrabbedCorpse {
                                    owner: key,
                                    last_x: v.x,
                                    last_y: v.y,
                                },
                            );
                            grabbed_events.push((unit.unit_id, key));
                        }
                    }
                }

                // 4. Radial explosion/stomp launch pass: Corpse Explosion (74), Leap (132),
                //    Leap Attack (143), War Cry (154).
                for blast in pending_blasts {
                    if !matches!(
                        blast.skill_id,
                        SKILL_CORPSE_EXPLOSION | SKILL_LEAP | SKILL_LEAP_ATTACK | SKILL_WAR_CRY
                    ) {
                        continue;
                    }
                    let r2 = blast.radius * blast.radius;
                    for unit in live_corpses.values() {
                        if Some(unit.unit_id) == blast.exclude_corpse_id
                            || unit.airborne
                            || st.grabbed.contains_key(&unit.unit_id)
                            || st.launched.contains_key(&unit.unit_id)
                        {
                            continue;
                        }
                        let dx = unit.x - blast.origin_x;
                        let dy = unit.y - blast.origin_y;
                        if dx * dx + dy * dy <= r2
                            && crate::mods::set_active_corpse_airborne(unit.unit_id, true)
                                .unwrap_or(false)
                        {
                            let (tx, ty) = project_launch_landing(
                                unit.x,
                                unit.y,
                                blast.origin_x,
                                blast.origin_y,
                                launch_throw_dist(blast.skill_id),
                                unit.unit_id,
                            );
                            st.launched.insert(
                                unit.unit_id,
                                LaunchedCorpse {
                                    land_frame: frame.saturating_add(u64::from(LAUNCH_FLIGHT_TICKS)),
                                    anchor_x: unit.x,
                                    anchor_y: unit.y,
                                    target_x: tx,
                                    target_y: ty,
                                },
                            );
                            launched_events.push((
                                unit.unit_id,
                                blast.origin_x,
                                blast.origin_y,
                                blast.skill_id,
                            ));
                        }
                    }
                }
            }

            // Broadcast 0x04 GrabRelease, 0x01 CorpseGrab, and 0x02 CorpseLaunch events.
            if let Some(ch) = channel_id {
                for corpse_id in released_events {
                    let msg = encode_grab_release(corpse_id);
                    let _ = crate::mods::enqueue_active_mod_message(
                        ModNetTarget::Broadcast,
                        ch,
                        &msg,
                    );
                }
                for (corpse_id, key) in grabbed_events {
                    let msg = encode_corpse_grab(
                        corpse_id,
                        key.caster_id,
                        key.skill_id,
                        key.missile_id,
                    );
                    let _ = crate::mods::enqueue_active_mod_message(
                        ModNetTarget::Broadcast,
                        ch,
                        &msg,
                    );
                }
                // Broadcast 0x02 CorpseLaunch events.
                for (corpse_id, ox, oy, skill_id) in launched_events {
                    let msg = encode_corpse_launch(corpse_id, ox as f32, oy as f32, skill_id);
                    let _ = crate::mods::enqueue_active_mod_message(
                        ModNetTarget::Broadcast,
                        ch,
                        &msg,
                    );
                }
            }

            // Land every released/completed corpse on its authoritative walkable tile + emit 0x03.
            for (corpse_id, tx, ty) in to_land {
                if let Ok(Some((lx, ly))) = crate::mods::land_active_corpse(corpse_id, tx, ty)
                    && let Some(ch) = channel_id
                {
                    let msg = encode_corpse_land(corpse_id, lx as f32, ly as f32);
                    let _ = crate::mods::enqueue_active_mod_message(
                        ModNetTarget::Broadcast,
                        ch,
                        &msg,
                    );
                }
            }

            HookFlow::Continue
        });
        Ok(())
    }

    fn on_disable(&mut self, _ctx: &mut ModContext) -> ModResult<()> {
        RAGDOLL_ACTIVE.store(false, Ordering::Relaxed);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.grabbed.clear();
        st.launched.clear();
        Ok(())
    }

    fn on_net_message(
        &mut self,
        ctx: &mut ModContext,
        _sender_id: u32,
        channel_id: u16,
        payload: &[u8],
    ) -> ModResult<()> {
        if payload.len() == 15 && payload[0] == SUB_OP_REQUEST_TRANSPORT {
            let corpse_id = u32::from_le_bytes(payload[1..5].try_into().unwrap());
            let target_x = f32::from_le_bytes(payload[5..9].try_into().unwrap());
            let target_y = f32::from_le_bytes(payload[9..13].try_into().unwrap());
            let flight_ticks = u16::from_le_bytes(payload[13..15].try_into().unwrap())
                .min(MAX_CLIENT_FLIGHT_TICKS);
            if !target_x.is_finite() || !target_y.is_finite() {
                return Ok(());
            }

            let units = ctx.query_monsters_and_corpses()?;
            let Some(corpse) = units.iter().find(|u| u.unit_id == corpse_id && u.is_corpse) else {
                return Ok(());
            };
            let req_x = target_x.round() as i32;
            let req_y = target_y.round() as i32;

            // Never let a client steal a corpse currently locked by an active vortex.
            let launched_entry = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.grabbed.contains_key(&corpse_id) {
                    return Ok(());
                }
                if flight_ticks == 0 {
                    st.launched.remove(&corpse_id)
                } else {
                    None
                }
            };

            let (anchor_x, anchor_y) = match launched_entry {
                Some(entry) => closer_anchor(
                    req_x,
                    req_y,
                    (entry.anchor_x, entry.anchor_y),
                    (corpse.x, corpse.y),
                ),
                None => (corpse.x, corpse.y),
            };
            let (clamped_x, clamped_y) = clamp_displacement(req_x, req_y, anchor_x, anchor_y);

            if flight_ticks == 0 {
                if let Some((lx, ly)) = ctx.land_corpse(corpse_id, clamped_x, clamped_y)? {
                    let msg = encode_corpse_land(corpse_id, lx as f32, ly as f32);
                    let _ =
                        ctx.send_mod_message_on_channel(ModNetTarget::Broadcast, channel_id, &msg);
                }
            } else if !corpse.airborne && ctx.set_corpse_airborne(corpse_id, true)? {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let land_frame = st.last_frame.saturating_add(u64::from(flight_ticks));
                st.launched.insert(
                    corpse_id,
                    LaunchedCorpse {
                        land_frame,
                        anchor_x: corpse.x,
                        anchor_y: corpse.y,
                        target_x: clamped_x,
                        target_y: clamped_y,
                    },
                );
                let msg = encode_corpse_launch(
                    corpse_id,
                    corpse.x as f32,
                    corpse.y as f32,
                    SKILL_WAR_CRY,
                );
                let _ = ctx.send_mod_message_on_channel(ModNetTarget::Broadcast, channel_id, &msg);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_mod::{
        HookRegistry, LifecycleFrameTickPayload, ModManager, ModNetSender, ModWorldBridge,
        OutboundModMessage, WorldUnitSnapshot,
    };

    struct MockWorld {
        units: Mutex<Vec<WorldUnitSnapshot>>,
    }

    impl ModWorldBridge for MockWorld {
        fn query_monsters_and_corpses(&self) -> Result<Vec<WorldUnitSnapshot>, String> {
            Ok(self.units.lock().unwrap().clone())
        }

        fn set_corpse_airborne(&self, unit_id: u32, airborne: bool) -> Result<bool, String> {
            let mut guard = self.units.lock().unwrap();
            let Some(u) = guard.iter_mut().find(|u| u.unit_id == unit_id && u.is_corpse) else {
                return Ok(false);
            };
            u.airborne = airborne;
            Ok(true)
        }

        fn land_corpse(
            &self,
            unit_id: u32,
            target_x: i32,
            target_y: i32,
        ) -> Result<Option<(i32, i32)>, String> {
            let mut guard = self.units.lock().unwrap();
            let Some(u) = guard.iter_mut().find(|u| u.unit_id == unit_id && u.is_corpse) else {
                return Ok(None);
            };
            u.x = target_x;
            u.y = target_y;
            u.airborne = false;
            Ok(Some((u.x, u.y)))
        }
    }

    struct VecSender(Arc<Mutex<Vec<OutboundModMessage>>>);
    impl ModNetSender for VecSender {
        fn channel_for_mod(&self, mod_id: &str) -> Option<u16> {
            (mod_id == RAGDOLL_BUILTIN_NAME).then_some(1)
        }

        fn send_mod_message(
            &self,
            target: ModNetTarget,
            channel_id: u16,
            payload: &[u8],
        ) -> Result<(), String> {
            self.0.lock().unwrap().push(OutboundModMessage {
                target,
                channel_id,
                payload: payload.to_vec(),
            });
            Ok(())
        }
    }

    fn corpse(unit_id: u32, x: i32, y: i32) -> WorldUnitSnapshot {
        WorldUnitSnapshot {
            unit_id,
            class_id: 1,
            x,
            y,
            hp: 0,
            alive: false,
            is_corpse: true,
            airborne: false,
            rarity: 0,
        }
    }

    fn encode_request_transport(
        corpse_id: u32,
        target_x: f32,
        target_y: f32,
        flight_ticks: u16,
    ) -> [u8; 15] {
        let mut out = [0u8; 15];
        out[0] = SUB_OP_REQUEST_TRANSPORT;
        out[1..5].copy_from_slice(&corpse_id.to_le_bytes());
        out[5..9].copy_from_slice(&target_x.to_le_bytes());
        out[9..13].copy_from_slice(&target_y.to_le_bytes());
        out[13..15].copy_from_slice(&flight_ticks.to_le_bytes());
        out
    }

    #[test]
    fn vortex_exclusive_grab_prevents_steal_releases_with_grab_release_and_fallback_lands() {
        let world = Arc::new(MockWorld {
            units: Mutex::new(vec![corpse(777, 102, 101)]),
        });
        let sent = Arc::new(Mutex::new(Vec::<OutboundModMessage>::new()));

        let hooks = Arc::new(HookRegistry::new());
        let mut mgr = ModManager::new(Arc::clone(&hooks));
        mgr.set_net_sender(Arc::new(VecSender(Arc::clone(&sent))));
        mgr.set_world_bridge(Arc::clone(&world) as Arc<dyn ModWorldBridge>);
        mgr.register_plugin(Box::new(RagdollPhysicsPlugin::new()))
            .unwrap();
        mgr.enable_all().unwrap();
        assert!(is_ragdoll_active());
        let _guard = crate::mods::ServerMods::from_enabled_manager(mgr).unwrap();
        let ch = crate::mods::channel_for_mod(RAGDOLL_BUILTIN_NAME).unwrap();

        let mut outbox = Vec::new();
        let mut injections = Vec::new();
        let bridge: Arc<dyn ModWorldBridge> = Arc::clone(&world) as Arc<dyn ModWorldBridge>;

        // Frame 10: Tornado A (missile_id = 55) sweeps over corpse 777 -> grabs exclusively.
        set_active_vortexes(vec![ActiveVortex {
            caster_id: 1,
            skill_id: SKILL_TORNADO,
            missile_id: 55,
            x: 100,
            y: 100,
            radius: 4,
        }]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 10,
                dt_seconds: 0.04,
            });
        });
        assert!(world.units.lock().unwrap()[0].airborne);
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].channel_id, ch);
        assert_eq!(
            outbox[0].payload,
            encode_corpse_grab(777, 1, SKILL_TORNADO, 55)
        );
        outbox.clear();

        // Frame 11: Tornado A moves to (115, 112), while Tornado B (missile_id = 99) and
        // Whirlwind (caster 3, skill 151, missile 0) overlap the corpse -> NO steal, NO spam!
        set_active_vortexes(vec![
            ActiveVortex {
                caster_id: 1,
                skill_id: SKILL_TORNADO,
                missile_id: 55,
                x: 115,
                y: 112,
                radius: 4,
            },
            ActiveVortex {
                caster_id: 2,
                skill_id: SKILL_TORNADO,
                missile_id: 99,
                x: 102,
                y: 101,
                radius: 4,
            },
            ActiveVortex {
                caster_id: 3,
                skill_id: SKILL_WHIRLWIND,
                missile_id: 0,
                x: 102,
                y: 101,
                radius: 5,
            },
        ]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 11,
                dt_seconds: 0.04,
            });
        });
        assert!(world.units.lock().unwrap()[0].airborne);
        assert!(outbox.is_empty(), "no per-frame spam or steal allowed: {outbox:?}");

        // Frame 12: Tornado A ends -> emits 0x04 GrabRelease immediately and enters gliding
        // fallback window while staying airborne (no immediate 0x03 slam!).
        set_active_vortexes(vec![]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 12,
                dt_seconds: 0.04,
            });
        });
        assert!(world.units.lock().unwrap()[0].airborne);
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].payload, encode_grab_release(777));
        outbox.clear();

        // Frame 30 (mid-glide): another Tornado overlapping cannot re-grab until settled, and
        // fallback has not expired yet.
        set_active_vortexes(vec![ActiveVortex {
            caster_id: 2,
            skill_id: SKILL_TORNADO,
            missile_id: 101,
            x: 102,
            y: 101,
            radius: 6,
        }]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 30,
                dt_seconds: 0.04,
            });
        });
        assert!(world.units.lock().unwrap()[0].airborne);
        assert!(outbox.is_empty(), "must not land or be re-grabbed mid-glide: {outbox:?}");

        // Frame 87 (12 + VORTEX_GLIDE_FALLBACK_TICKS): fallback lands with spiral scatter (4..6 subtiles).
        set_active_vortexes(vec![]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 12 + u64::from(VORTEX_GLIDE_FALLBACK_TICKS),
                dt_seconds: 0.04,
            });
        });
        let landed = world.units.lock().unwrap()[0].clone();
        assert!(!landed.airborne);
        let dx = landed.x - 115;
        let dy = landed.y - 112;
        let dist2 = dx * dx + dy * dy;
        assert!(
            (16..=36).contains(&dist2),
            "fallback vortex release scatter should be 4..6 subtiles, got ({dx}, {dy})"
        );
        assert_eq!(outbox.len(), 1);
        assert_eq!(
            outbox[0].payload,
            encode_corpse_land(777, landed.x as f32, landed.y as f32)
        );
    }

    #[test]
    fn vortex_release_early_settlement_allows_second_tornado_regrab_without_teleport() {
        let world = Arc::new(MockWorld {
            units: Mutex::new(vec![corpse(888, 100, 100)]),
        });
        let sent = Arc::new(Mutex::new(Vec::<OutboundModMessage>::new()));

        let hooks = Arc::new(HookRegistry::new());
        let mut mgr = ModManager::new(Arc::clone(&hooks));
        mgr.set_net_sender(Arc::new(VecSender(Arc::clone(&sent))));
        mgr.set_world_bridge(Arc::clone(&world) as Arc<dyn ModWorldBridge>);
        mgr.register_plugin(Box::new(RagdollPhysicsPlugin::new()))
            .unwrap();
        mgr.enable_all().unwrap();
        let _guard = crate::mods::ServerMods::from_enabled_manager(mgr).unwrap();
        let ch = crate::mods::channel_for_mod(RAGDOLL_BUILTIN_NAME).unwrap();

        let mut outbox = Vec::new();
        let mut injections = Vec::new();
        let bridge: Arc<dyn ModWorldBridge> = Arc::clone(&world) as Arc<dyn ModWorldBridge>;

        // Frame 10: Tornado 1 grabs corpse 888 at (100, 100).
        set_active_vortexes(vec![ActiveVortex {
            caster_id: 1,
            skill_id: SKILL_TORNADO,
            missile_id: 10,
            x: 100,
            y: 100,
            radius: 4,
        }]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 10,
                dt_seconds: 0.04,
            });
        });
        outbox.clear();

        // Frame 15: Tornado 1 carries corpse to (125, 100). Client C2S 0x04 while actively grabbed
        // must be rejected so active vortexes cannot be stolen.
        set_active_vortexes(vec![ActiveVortex {
            caster_id: 1,
            skill_id: SKILL_TORNADO,
            missile_id: 10,
            x: 125,
            y: 100,
            radius: 4,
        }]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 15,
                dt_seconds: 0.04,
            });
        });
        let steal_req = encode_request_transport(888, 110.0, 110.0, 0);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            crate::mods::dispatch_mod_net_message(1, ch, &steal_req).unwrap();
        });
        assert!(world.units.lock().unwrap()[0].airborne);
        assert!(outbox.is_empty(), "must reject C2S 0x04 while grabbed");

        // Frame 20: Tornado 1 ends -> broadcasts 0x04 GrabRelease(888).
        set_active_vortexes(vec![]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 20,
                dt_seconds: 0.04,
            });
        });
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].payload, encode_grab_release(888));
        outbox.clear();

        // Frame 35: Client reports corpse slid to (145, 106) (45 subtiles from start (100, 100),
        // 20 subtiles from Tornado 1's last position (125, 100) -> accepted via closer anchor!).
        let land_req = encode_request_transport(888, 145.0, 106.0, 0);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            crate::mods::dispatch_mod_net_message(1, ch, &land_req).unwrap();
        });
        {
            let u = world.units.lock().unwrap()[0].clone();
            assert!(!u.airborne);
            assert_eq!((u.x, u.y), (145, 106));
        }
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].payload, encode_corpse_land(888, 145.0, 106.0));
        outbox.clear();

        // Frame 95 (20 + VORTEX_GLIDE_FALLBACK_TICKS): early settlement removed corpse 888 from
        // st.launched, so no duplicate fallback landing fires.
        set_active_vortexes(vec![]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 20 + u64::from(VORTEX_GLIDE_FALLBACK_TICKS),
                dt_seconds: 0.04,
            });
        });
        assert!(outbox.is_empty(), "early settlement must cancel fallback landing");

        // Frame 96: Tornado 2 sweeps over (144, 106) -> picks up corpse 888 cleanly from its new
        // slid resting spot with zero teleporting!
        set_active_vortexes(vec![ActiveVortex {
            caster_id: 1,
            skill_id: SKILL_TORNADO,
            missile_id: 20,
            x: 144,
            y: 106,
            radius: 4,
        }]);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 96,
                dt_seconds: 0.04,
            });
        });
        assert!(world.units.lock().unwrap()[0].airborne);
        assert_eq!(outbox.len(), 1);
        assert_eq!(
            outbox[0].payload,
            encode_corpse_grab(888, 1, SKILL_TORNADO, 20)
        );
    }

    #[test]
    fn corpse_explosion_launches_with_skill_throw_dist_and_early_settlement_enables_chain_relaunch() {
        let world = Arc::new(MockWorld {
            units: Mutex::new(vec![
                corpse(500, 200, 200),
                corpse(501, 203, 200),
                corpse(502, 200, 203),
            ]),
        });
        let sent = Arc::new(Mutex::new(Vec::<OutboundModMessage>::new()));

        let hooks = Arc::new(HookRegistry::new());
        let mut mgr = ModManager::new(Arc::clone(&hooks));
        mgr.set_net_sender(Arc::new(VecSender(Arc::clone(&sent))));
        mgr.set_world_bridge(Arc::clone(&world) as Arc<dyn ModWorldBridge>);
        mgr.register_plugin(Box::new(RagdollPhysicsPlugin::new()))
            .unwrap();
        mgr.enable_all().unwrap();
        let _guard = crate::mods::ServerMods::from_enabled_manager(mgr).unwrap();
        let ch = crate::mods::channel_for_mod(RAGDOLL_BUILTIN_NAME).unwrap();

        let mut outbox = Vec::new();
        let mut injections = Vec::new();
        let bridge: Arc<dyn ModWorldBridge> = Arc::clone(&world) as Arc<dyn ModWorldBridge>;

        assert_eq!(launch_throw_dist(SKILL_CORPSE_EXPLOSION), 14);
        assert_eq!(launch_throw_dist(SKILL_LEAP), 10);
        assert_eq!(launch_throw_dist(SKILL_LEAP_ATTACK), 10);
        assert_eq!(launch_throw_dist(SKILL_WAR_CRY), 8);

        // Detonate corpse 500 at (200, 200) -> excludes 500, launches nearby 501 and 502.
        record_ragdoll_blast(RagdollBlast {
            origin_x: 200,
            origin_y: 200,
            skill_id: SKILL_CORPSE_EXPLOSION,
            radius: 6,
            exclude_corpse_id: Some(500),
        });
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 100,
                dt_seconds: 0.04,
            });
        });
        {
            let u = world.units.lock().unwrap();
            assert!(!u[0].airborne, "detonated corpse 500 must be excluded");
            assert!(u[1].airborne, "nearby corpse 501 must be launched");
            assert!(u[2].airborne, "nearby corpse 502 must be launched");
        }
        assert_eq!(outbox.len(), 2);
        assert_eq!(
            outbox[0].payload,
            encode_corpse_launch(501, 200.0, 200.0, SKILL_CORPSE_EXPLOSION)
        );
        assert_eq!(
            outbox[1].payload,
            encode_corpse_launch(502, 200.0, 200.0, SKILL_CORPSE_EXPLOSION)
        );
        outbox.clear();

        // At frame 116 (old premature cutoff), neither corpse has landed yet.
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 116,
                dt_seconds: 0.04,
            });
        });
        assert!(outbox.is_empty(), "must not cut off ballistic arc at 16 ticks");

        // At frame 130, client reports corpse 501 slid to rest at (218, 201) (15 subtiles from
        // launch anchor (203, 200) -> within MAX_CLIENT_DISPLACEMENT = 28).
        let settle_501 = encode_request_transport(501, 218.0, 201.0, 0);
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            crate::mods::dispatch_mod_net_message(1, ch, &settle_501).unwrap();
        });
        {
            let u501 = world.units.lock().unwrap()[1].clone();
            assert!(!u501.airborne);
            assert_eq!((u501.x, u501.y), (218, 201));
        }
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].payload, encode_corpse_land(501, 218.0, 201.0));
        outbox.clear();

        // Chain Corpse Explosion near corpse 501's new slid resting spot immediately re-launches it!
        record_ragdoll_blast(RagdollBlast {
            origin_x: 215,
            origin_y: 201,
            skill_id: SKILL_CORPSE_EXPLOSION,
            radius: 6,
            exclude_corpse_id: None,
        });
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 131,
                dt_seconds: 0.04,
            });
        });
        assert!(world.units.lock().unwrap()[1].airborne);
        assert_eq!(outbox.len(), 1);
        assert_eq!(
            outbox[0].payload,
            encode_corpse_launch(501, 215.0, 201.0, SKILL_CORPSE_EXPLOSION)
        );
        outbox.clear();

        // Advance to frame 175 (100 + LAUNCH_FLIGHT_TICKS): corpse 502 (no client report) lands
        // via fallback at (200, 203 + 14) = (200, 217), while corpse 501 is still on its new arc.
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(Arc::clone(&bridge)), || {
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 100 + u64::from(LAUNCH_FLIGHT_TICKS),
                dt_seconds: 0.04,
            });
        });
        {
            let u = world.units.lock().unwrap();
            assert!(u[1].airborne, "re-launched corpse 501 must stay airborne until its own landing");
            assert!(!u[2].airborne);
            assert_eq!((u[2].x, u[2].y), (200, 217));
        }
        assert_eq!(outbox.len(), 1);
        assert_eq!(outbox[0].payload, encode_corpse_land(502, 200.0, 217.0));
    }
}
