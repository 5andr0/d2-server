//! Built-in opt-in server companion plugin for `ragdoll-physics`.
//!
//! Activates only when a `ragdoll-physics` mod package (with `builtin_plugin = "ragdoll-physics"`)
//! is enabled in `--mods-dir` (offline TCP/IP or modded D2R 3.4 Realms). Keeps unmodded servers
//! completely untouched.
//!
//! ## Wire sub-protocol on the `ragdoll-physics` dynamic `0xEC` channel
//! - `0x01` **S2C `CorpseAirborne`** (`8` bytes): `[0x01][unit_id: u32 LE][impulse_kind: u8][flight_ticks: u16 LE]`
//!   - `impulse_kind`: `1` = Whirlwind, `2` = Tornado/Twister/Hurricane, `3` = Blast/Knockback
//! - `0x02` **S2C `CorpseLanded`** (`13` bytes): `[0x02][unit_id: u32 LE][x: i32 LE][y: i32 LE]`
//!   - Broadcast ONCE when the corpse lands on its authoritative walkable tile (`airborne = false`).
//! - `0x03` **C2S `RequestCorpseTransport`** (`15` bytes):
//!   `[0x03][unit_id: u32 LE][target_x: i32 LE][target_y: i32 LE][flight_ticks: u16 LE]`
//!   - Optional bounded client sync request (`flight_ticks <= 75`, displacement `<= 25` subtiles).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use d2_mod::{
    HookFlow, LifecycleFrameTick, ModContext, ModNetTarget, ModPlugin, ModResult, Phase,
    PluginMetadata, SerializedHookOutcome,
};

pub const RAGDOLL_BUILTIN_NAME: &str = "ragdoll-physics";
pub const SUB_OP_CORPSE_AIRBORNE: u8 = 0x01;
pub const SUB_OP_CORPSE_LANDED: u8 = 0x02;
pub const SUB_OP_REQUEST_TRANSPORT: u8 = 0x03;

const IMPULSE_WHIRLWIND: u8 = 1;
const IMPULSE_TORNADO: u8 = 2;
const IMPULSE_BLAST: u8 = 3;

const MAX_CLIENT_FLIGHT_TICKS: u16 = 75;
const MAX_CLIENT_DISPLACEMENT: i32 = 25;

#[derive(Clone, Copy, Debug)]
struct ImpulseSpec {
    kind: u8,
    radius: i32,
    throw_dist: i32,
    flight_ticks: u16,
    swirl: bool,
}

fn classify_skill_impulse(skill_id: i32) -> Option<ImpulseSpec> {
    match skill_id {
        // Whirlwind
        151 => Some(ImpulseSpec {
            kind: IMPULSE_WHIRLWIND,
            radius: 6,
            throw_dist: 5,
            flight_ticks: 18,
            swirl: true,
        }),
        // Twister (240), Tornado (245), Hurricane (250)
        240 | 245 | 250 => Some(ImpulseSpec {
            kind: IMPULSE_TORNADO,
            radius: 7,
            throw_dist: 6,
            flight_ticks: 22,
            swirl: true,
        }),
        // Corpse Explosion (74), Smite (97), Bash (126), Leap (132), Leap Attack (143),
        // War Cry (154), Molten Boulder (229), Shock Wave (243), Mind Blast (273)
        74 | 97 | 126 | 132 | 143 | 154 | 229 | 243 | 273 => Some(ImpulseSpec {
            kind: IMPULSE_BLAST,
            radius: 6,
            throw_dist: 5,
            flight_ticks: 16,
            swirl: false,
        }),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingImpulse {
    origin_x: i32,
    origin_y: i32,
    spec: ImpulseSpec,
}

#[derive(Clone, Copy, Debug)]
struct InFlightCorpse {
    land_frame: u64,
    target_x: i32,
    target_y: i32,
}

#[derive(Default)]
struct RagdollState {
    last_frame: u64,
    pending_impulses: Vec<PendingImpulse>,
    in_flight: BTreeMap<u32, InFlightCorpse>,
}

/// Encode `0x01 CorpseAirborne` payload for the `ragdoll-physics` dynamic `0xEC` channel.
pub fn encode_corpse_airborne(unit_id: u32, impulse_kind: u8, flight_ticks: u16) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0] = SUB_OP_CORPSE_AIRBORNE;
    out[1..5].copy_from_slice(&unit_id.to_le_bytes());
    out[5] = impulse_kind;
    out[6..8].copy_from_slice(&flight_ticks.to_le_bytes());
    out
}

/// Encode `0x02 CorpseLanded` payload for the `ragdoll-physics` dynamic `0xEC` channel.
pub fn encode_corpse_landed(unit_id: u32, x: i32, y: i32) -> [u8; 13] {
    let mut out = [0u8; 13];
    out[0] = SUB_OP_CORPSE_LANDED;
    out[1..5].copy_from_slice(&unit_id.to_le_bytes());
    out[5..9].copy_from_slice(&x.to_le_bytes());
    out[9..13].copy_from_slice(&y.to_le_bytes());
    out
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
        meta.description =
            "Authoritative corpse airborne transport and walkable landing sync for ragdoll-physics."
                .to_owned();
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

fn project_landing(
    corpse_x: i32,
    corpse_y: i32,
    origin_x: i32,
    origin_y: i32,
    spec: ImpulseSpec,
    unit_id: u32,
) -> (i32, i32) {
    let mut dx = corpse_x - origin_x;
    let mut dy = corpse_y - origin_y;
    if dx == 0 && dy == 0 {
        // Deterministic direction when corpse sits directly on cast origin.
        dx = if unit_id & 1 == 0 { 1 } else { -1 };
        dy = if unit_id & 2 == 0 { 1 } else { -1 };
    }
    if spec.swirl {
        // Tangential swirl + slight outward fling: rotate (dx, dy) ~60 deg.
        let (rx, ry) = (dx - dy, dx + dy);
        dx = rx;
        dy = ry;
    }
    let norm = ((dx * dx + dy * dy) as f64).sqrt().max(1.0);
    let tx = corpse_x + ((dx as f64 / norm) * f64::from(spec.throw_dist)).round() as i32;
    let ty = corpse_y + ((dy as f64 / norm) * f64::from(spec.throw_dist)).round() as i32;
    (tx, ty)
}

impl ModPlugin for RagdollPhysicsPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.meta.clone()
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        let state_cast = Arc::clone(&self.state);
        ctx.register_serialized_hook("server.skill.cast", Phase::After, 0, move |payload_json| {
            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(payload_json)
                && let Some(skill_id) = val.get("skill_id").and_then(serde_json::Value::as_i64)
                && let Some(spec) = classify_skill_impulse(skill_id as i32)
            {
                let origin_x = val
                    .get("caster_x")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0) as i32;
                let origin_y = val
                    .get("caster_y")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0) as i32;
                if origin_x != 0 || origin_y != 0 {
                    let mut st = state_cast.lock().unwrap_or_else(|e| e.into_inner());
                    st.pending_impulses.push(PendingImpulse {
                        origin_x,
                        origin_y,
                        spec,
                    });
                }
            }
            Ok(SerializedHookOutcome::Unchanged(HookFlow::Continue))
        });

        let state_tick = Arc::clone(&self.state);
        let plugin_id = ctx.plugin_id().clone();
        ctx.register_hook::<LifecycleFrameTick, _>(Phase::After, 0, move |payload| {
            let frame = payload.frame_index;
            let (impulses, due_landings) = {
                let mut st = state_tick.lock().unwrap_or_else(|e| e.into_inner());
                st.last_frame = frame;
                let impulses = std::mem::take(&mut st.pending_impulses);
                let due: Vec<(u32, i32, i32)> = st
                    .in_flight
                    .iter()
                    .filter(|(_, f)| f.land_frame <= frame)
                    .map(|(&id, f)| (id, f.target_x, f.target_y))
                    .collect();
                for (id, _, _) in &due {
                    st.in_flight.remove(id);
                }
                (impulses, due)
            };

            let channel_id = crate::mods::channel_for_mod(plugin_id.as_str());

            // 1. Apply any skill impulses to nearby dead, grounded corpses.
            if !impulses.is_empty()
                && let Ok(units) = crate::mods::query_active_world_units()
            {
                let mut st = state_tick.lock().unwrap_or_else(|e| e.into_inner());
                for impulse in impulses {
                    let r2 = impulse.spec.radius * impulse.spec.radius;
                    for unit in &units {
                        if !unit.is_corpse
                            || unit.airborne
                            || st.in_flight.contains_key(&unit.unit_id)
                        {
                            continue;
                        }
                        let dx = unit.x - impulse.origin_x;
                        let dy = unit.y - impulse.origin_y;
                        if dx * dx + dy * dy <= r2
                            && crate::mods::set_active_corpse_airborne(unit.unit_id, true)
                                .unwrap_or(false)
                        {
                            let (tx, ty) = project_landing(
                                unit.x,
                                unit.y,
                                impulse.origin_x,
                                impulse.origin_y,
                                impulse.spec,
                                unit.unit_id,
                            );
                            st.in_flight.insert(
                                unit.unit_id,
                                InFlightCorpse {
                                    land_frame: frame.saturating_add(u64::from(impulse.spec.flight_ticks)),
                                    target_x: tx,
                                    target_y: ty,
                                },
                            );
                            if let Some(ch) = channel_id {
                                let msg = encode_corpse_airborne(
                                    unit.unit_id,
                                    impulse.spec.kind,
                                    impulse.spec.flight_ticks,
                                );
                                let _ = crate::mods::enqueue_active_mod_message(
                                    ModNetTarget::Broadcast,
                                    ch,
                                    &msg,
                                );
                            }
                        }
                    }
                }
            }

            // 2. Land every airborne corpse whose flight timer completed and notify clients ONCE.
            for (unit_id, tx, ty) in due_landings {
                if let Ok(Some((lx, ly))) = crate::mods::land_active_corpse(unit_id, tx, ty)
                    && let Some(ch) = channel_id
                {
                    let msg = encode_corpse_landed(unit_id, lx, ly);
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

    fn on_net_message(
        &mut self,
        ctx: &mut ModContext,
        _sender_id: u32,
        channel_id: u16,
        payload: &[u8],
    ) -> ModResult<()> {
        if payload.len() == 15 && payload[0] == SUB_OP_REQUEST_TRANSPORT {
            let unit_id = u32::from_le_bytes(payload[1..5].try_into().unwrap());
            let target_x = i32::from_le_bytes(payload[5..9].try_into().unwrap());
            let target_y = i32::from_le_bytes(payload[9..13].try_into().unwrap());
            let flight_ticks = u16::from_le_bytes(payload[13..15].try_into().unwrap())
                .min(MAX_CLIENT_FLIGHT_TICKS);

            let units = ctx.query_monsters_and_corpses()?;
            let Some(corpse) = units.iter().find(|u| u.unit_id == unit_id && u.is_corpse) else {
                return Ok(());
            };
            // Clamp client-requested target within bounded displacement around current corpse pos.
            let dx = (target_x - corpse.x).clamp(-MAX_CLIENT_DISPLACEMENT, MAX_CLIENT_DISPLACEMENT);
            let dy = (target_y - corpse.y).clamp(-MAX_CLIENT_DISPLACEMENT, MAX_CLIENT_DISPLACEMENT);
            let clamped_x = corpse.x + dx;
            let clamped_y = corpse.y + dy;

            if flight_ticks == 0 {
                if let Some((lx, ly)) = ctx.land_corpse(unit_id, clamped_x, clamped_y)? {
                    let msg = encode_corpse_landed(unit_id, lx, ly);
                    let _ = ctx.send_mod_message_on_channel(ModNetTarget::Broadcast, channel_id, &msg);
                }
            } else if ctx.set_corpse_airborne(unit_id, true)? {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let land_frame = st.last_frame.saturating_add(u64::from(flight_ticks));
                st.in_flight.insert(
                    unit_id,
                    InFlightCorpse {
                        land_frame,
                        target_x: clamped_x,
                        target_y: clamped_y,
                    },
                );
                let msg = encode_corpse_airborne(unit_id, IMPULSE_BLAST, flight_ticks);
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

    #[test]
    fn whirlwind_impulse_and_client_transport_lifecycle() {
        let world = Arc::new(MockWorld {
            units: Mutex::new(vec![WorldUnitSnapshot {
                unit_id: 777,
                class_id: 1,
                x: 103,
                y: 101,
                hp: 0,
                alive: false,
                is_corpse: true,
                airborne: false,
                rarity: 0,
            }]),
        });
        let sent = Arc::new(Mutex::new(Vec::<OutboundModMessage>::new()));

        let hooks = Arc::new(HookRegistry::new());
        let mut mgr = ModManager::new(Arc::clone(&hooks));
        mgr.set_net_sender(Arc::new(VecSender(Arc::clone(&sent))));
        mgr.set_world_bridge(Arc::clone(&world) as Arc<dyn ModWorldBridge>);
        mgr.register_plugin(Box::new(RagdollPhysicsPlugin::new()))
            .unwrap();
        mgr.enable_all().unwrap();

        // 1. Trigger Whirlwind (skill_id = 151) near corpse 777 at (100, 100).
        let mut cast_json =
            br#"{"caster_unit_id":1,"skill_id":151,"skill_level":1,"caster_x":100,"caster_y":100}"#
                .to_vec();
        let _ = hooks.dispatch_serialized("server.skill.cast", &mut cast_json);

        let mut outbox = Vec::new();
        let mut injections = Vec::new();
        let bridge: Arc<dyn ModWorldBridge> = Arc::clone(&world) as Arc<dyn ModWorldBridge>;
        crate::mods::with_mod_frame_io(&mut outbox, &mut injections, Some(bridge), || {
            // Frame 10: picks up pending impulse -> corpse becomes airborne.
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 10,
                dt_seconds: 0.04,
            });
            assert!(world.units.lock().unwrap()[0].airborne);
            // Frames 11..27: in-flight, remains airborne.
            for f in 11..28 {
                hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                    frame_index: f,
                    dt_seconds: 0.04,
                });
            }
            assert!(world.units.lock().unwrap()[0].airborne);
            // Frame 28 (10 + 18): corpse lands and airborne clears.
            hooks.dispatch::<LifecycleFrameTick>(&mut LifecycleFrameTickPayload {
                frame_index: 28,
                dt_seconds: 0.04,
            });
            let u = &world.units.lock().unwrap()[0];
            assert!(!u.airborne);
            assert_ne!((u.x, u.y), (103, 101));
        });

        // 2. Client 0x03 RequestCorpseTransport with huge target (9999, 9999) and flight_ticks = 0
        //    must clamp displacement to <= 25 tiles and emit 0x02 CorpseLanded once.
        let before_pos = {
            let u = &world.units.lock().unwrap()[0];
            (u.x, u.y)
        };
        let mut req = Vec::with_capacity(15);
        req.push(SUB_OP_REQUEST_TRANSPORT);
        req.extend_from_slice(&777u32.to_le_bytes());
        req.extend_from_slice(&9999i32.to_le_bytes());
        req.extend_from_slice(&9999i32.to_le_bytes());
        req.extend_from_slice(&0u16.to_le_bytes());
        mgr.dispatch_net_message(RAGDOLL_BUILTIN_NAME, 1, 1, &req)
            .unwrap();
        let after_pos = {
            let u = &world.units.lock().unwrap()[0];
            (u.x, u.y)
        };
        assert_eq!(after_pos, (before_pos.0 + 25, before_pos.1 + 25));
        let msgs = sent.lock().unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].payload.len(), 13);
        assert_eq!(msgs[0].payload[0], SUB_OP_CORPSE_LANDED);
        assert_eq!(
            i32::from_le_bytes(msgs[0].payload[5..9].try_into().unwrap()),
            after_pos.0
        );
        assert_eq!(
            i32::from_le_bytes(msgs[0].payload[9..13].try_into().unwrap()),
            after_pos.1
        );
    }
}
