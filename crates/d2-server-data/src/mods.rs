//! Modular 3-tier mod loader, data/table hook dispatch, zero-overhead 256-bit on-demand packet
//! interception/injection, D2R 3.4 dynamic mod-channel runtime, and authoritative world bridge
//! for `d2-server`.
//!
//! Powered by [`d2_mod`], this module keeps unmodded 1.14d runs on a single relaxed-atomic
//! fast path (`d2_mod::has_global_hooks() == false`, `has_any_c2s_packet_hooks() == false`,
//! `has_any_s2c_packet_hooks() == false`) while allowing `--mods-dir` packages to compose
//! cleanly across Legacy, D2R, and native D2R sessions.

use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use d2_gs::d2gs_messages::{FrameLen, s2c_frame_len};
use d2_gs::d2r::{ModManifest as WireModManifest, ModManifestEntry};
use d2_gs::mod_packets;
use d2_mod::{
    AssetReadRaw, AssetReadRawPayload, AssetReader, AtomicOpcodeMask, HookPoint,
    LifecycleShutdown, LifecycleShutdownPayload, LifecycleStartup, LifecycleStartupPayload,
    ModChannelMap, ModManager, ModNetSender, ModNetTarget, ModWorldBridge, OpcodeMask,
    OutboundModMessage, OutboundPacketInjection, PacketDirection, PacketVerdict, TableParseTsv,
    TableParseTsvPayload, TsvTable, WorldUnitSnapshot, MAX_MOD_MESSAGE_PAYLOAD,
    MAX_MOD_PACKET_BIN,
};

/// Result of running on-demand decoded packet hooks on a C2S or S2C frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InterceptedPacket {
    /// Forward/process original bytes unchanged.
    Allow,
    /// Suppress/drop the packet completely.
    Block,
    /// Replace original bytes with the newly encoded bytes from the mutated structured packet.
    Modify(Vec<u8>),
}

/// Process-wide lock-free 256-bit masks for ~1 ns on-demand packet hook checks.
static C2S_PACKET_MASK: AtomicOpcodeMask = AtomicOpcodeMask::new();
static S2C_PACKET_MASK: AtomicOpcodeMask = AtomicOpcodeMask::new();
static ACTIVE_PACKET_TABLES: OnceLock<RwLock<Option<Arc<dyn mod_packets::ModPacketTables>>>> =
    OnceLock::new();

fn packet_tables_slot() -> &'static RwLock<Option<Arc<dyn mod_packets::ModPacketTables>>> {
    ACTIVE_PACKET_TABLES.get_or_init(|| RwLock::new(None))
}

/// Bind host `.txt` table lookups for decoding and re-encoding bit-packed S2C packets
/// (`0x9C`/`0x9D`, `0xAC`, `0xA8`, `0xAA`) when a mod subscribes to those opcodes.
pub fn set_mod_packet_tables(tables: Option<Arc<dyn mod_packets::ModPacketTables>>) {
    let mut slot = packet_tables_slot().write().unwrap_or_else(|e| e.into_inner());
    *slot = tables;
}

fn active_packet_tables() -> Option<Arc<dyn mod_packets::ModPacketTables>> {
    packet_tables_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[inline]
pub fn has_c2s_packet_hook(opcode: u8) -> bool {
    C2S_PACKET_MASK.contains(opcode)
}

#[inline]
pub fn has_s2c_packet_hook(opcode: u8) -> bool {
    S2C_PACKET_MASK.contains(opcode)
}

#[inline]
pub fn has_any_c2s_packet_hooks() -> bool {
    !C2S_PACKET_MASK.is_empty()
}

#[inline]
pub fn has_any_s2c_packet_hooks() -> bool {
    !S2C_PACKET_MASK.is_empty()
}

thread_local! {
    /// Thread-local outbound `0xEC` mod-message queue bound by the active game's frame thread.
    static ACTIVE_MOD_OUTBOX: RefCell<Option<Vec<OutboundModMessage>>> = const { RefCell::new(None) };
    /// Thread-local outbound injected D2GS packet queue bound by the active game's frame thread.
    static ACTIVE_PACKET_INJECTIONS: RefCell<Option<Vec<OutboundPacketInjection>>> = const { RefCell::new(None) };
    /// Thread-local authoritative world/corpse bridge bound by the active game's frame thread.
    static ACTIVE_WORLD_BRIDGE: RefCell<Option<Arc<dyn ModWorldBridge>>> = const { RefCell::new(None) };
}

struct OutboxGuard<'a> {
    target: &'a mut Vec<OutboundModMessage>,
    previous: Option<Vec<OutboundModMessage>>,
}

impl Drop for OutboxGuard<'_> {
    fn drop(&mut self) {
        let taken = ACTIVE_MOD_OUTBOX.with(|cell| {
            let mut slot = cell.borrow_mut();
            std::mem::replace(&mut *slot, self.previous.take())
        });
        if let Some(messages) = taken {
            self.target.extend(messages);
        }
    }
}

struct PacketInjectionGuard<'a> {
    target: &'a mut Vec<OutboundPacketInjection>,
    previous: Option<Vec<OutboundPacketInjection>>,
}

impl Drop for PacketInjectionGuard<'_> {
    fn drop(&mut self) {
        let taken = ACTIVE_PACKET_INJECTIONS.with(|cell| {
            let mut slot = cell.borrow_mut();
            std::mem::replace(&mut *slot, self.previous.take())
        });
        if let Some(packets) = taken {
            self.target.extend(packets);
        }
    }
}

struct WorldBridgeGuard {
    previous: Option<Arc<dyn ModWorldBridge>>,
}

impl Drop for WorldBridgeGuard {
    fn drop(&mut self) {
        ACTIVE_WORLD_BRIDGE.with(|cell| {
            *cell.borrow_mut() = self.previous.take();
        });
    }
}

/// Bind `outbox` on the current thread for the duration of `f`.
pub fn with_mod_outbox<R>(outbox: &mut Vec<OutboundModMessage>, f: impl FnOnce() -> R) -> R {
    let previous = ACTIVE_MOD_OUTBOX.with(|cell| cell.borrow_mut().replace(Vec::new()));
    let _guard = OutboxGuard {
        target: outbox,
        previous,
    };
    f()
}

/// Bind `packets` injection queue on the current thread for the duration of `f`.
pub fn with_packet_injections<R>(
    packets: &mut Vec<OutboundPacketInjection>,
    f: impl FnOnce() -> R,
) -> R {
    let previous = ACTIVE_PACKET_INJECTIONS.with(|cell| cell.borrow_mut().replace(Vec::new()));
    let _guard = PacketInjectionGuard {
        target: packets,
        previous,
    };
    f()
}

/// Bind a [`ModWorldBridge`] on the current thread for the duration of `f`.
pub fn with_world_bridge<R>(bridge: Arc<dyn ModWorldBridge>, f: impl FnOnce() -> R) -> R {
    let previous = ACTIVE_WORLD_BRIDGE.with(|cell| cell.borrow_mut().replace(bridge));
    let _guard = WorldBridgeGuard { previous };
    f()
}

/// Bind outbound mod messages, outbound packet injections, and an optional world bridge together.
pub fn with_mod_frame_io<R>(
    outbox: &mut Vec<OutboundModMessage>,
    packets: &mut Vec<OutboundPacketInjection>,
    bridge: Option<Arc<dyn ModWorldBridge>>,
    f: impl FnOnce() -> R,
) -> R {
    with_mod_outbox(outbox, || {
        with_packet_injections(packets, || match bridge {
            Some(b) => with_world_bridge(b, f),
            None => f(),
        })
    })
}

/// Enqueue a `0xEC` mod message into the current thread's active game outbox.
pub fn enqueue_active_mod_message(
    target: ModNetTarget,
    channel_id: u16,
    payload: &[u8],
) -> Result<(), String> {
    if channel_id == 0 {
        return Err("mod channel_id must be non-zero".to_owned());
    }
    if payload.len() > MAX_MOD_MESSAGE_PAYLOAD {
        return Err(format!(
            "mod message payload ({} bytes) exceeds limit ({MAX_MOD_MESSAGE_PAYLOAD})",
            payload.len()
        ));
    }
    ACTIVE_MOD_OUTBOX.with(|cell| {
        let mut slot = cell.borrow_mut();
        let Some(queue) = slot.as_mut() else {
            return Err("no active game session bound for send_mod_message".to_owned());
        };
        queue.push(OutboundModMessage {
            target,
            channel_id,
            payload: payload.to_vec(),
        });
        Ok(())
    })
}

/// Encode a validated S2C canonical binary packet injection payload back into raw D2GS wire bytes.
pub fn encode_s2c_injection_bytes(packet_bin: &[u8]) -> Option<Vec<u8>> {
    let tables = active_packet_tables();
    let (_, encoded) =
        mod_packets::encode_s2c_bytes_from_bin_with_tables(packet_bin, tables.as_deref()).ok()?;
    Some(encoded)
}

/// Enqueue a validated canonical binary D2GS packet injection into the current thread's active queue.
pub fn enqueue_active_packet_injection(
    target: ModNetTarget,
    opcode: u8,
    packet_bin: &[u8],
) -> Result<(), String> {
    if packet_bin.len() > MAX_MOD_PACKET_BIN {
        return Err(format!(
            "injected packet binary ({} bytes) exceeds limit ({MAX_MOD_PACKET_BIN})",
            packet_bin.len()
        ));
    }
    // Validate and verify opcode against d2-gs's official typed codec immediately.
    let tables = active_packet_tables();
    let (decoded_op, _) = match target {
        ModNetTarget::Player(_) | ModNetTarget::Broadcast => {
            mod_packets::encode_s2c_bytes_from_bin_with_tables(packet_bin, tables.as_deref())?
        }
        ModNetTarget::Server => mod_packets::encode_c2s_bytes_from_bin(packet_bin)?,
    };
    if decoded_op != opcode {
        return Err(format!(
            "injected packet opcode mismatch: header 0x{opcode:02X}, payload 0x{decoded_op:02X}"
        ));
    }
    ACTIVE_PACKET_INJECTIONS.with(|cell| {
        let mut slot = cell.borrow_mut();
        let Some(queue) = slot.as_mut() else {
            return Err("no active game session bound for send_packet".to_owned());
        };
        queue.push(OutboundPacketInjection {
            target,
            opcode,
            packet_bin: packet_bin.to_vec(),
        });
        Ok(())
    })
}

/// Query live monsters and corpses from the active game world bound on the current thread.
pub fn query_active_world_units() -> Result<Vec<WorldUnitSnapshot>, String> {
    let bridge = ACTIVE_WORLD_BRIDGE.with(|cell| cell.borrow().clone());
    let Some(bridge) = bridge else {
        return Err("no active world bridge bound on this thread".to_owned());
    };
    bridge.query_monsters_and_corpses()
}

/// Set or clear the authoritative `airborne` state on a dead monster corpse in the active world.
pub fn set_active_corpse_airborne(unit_id: u32, airborne: bool) -> Result<bool, String> {
    let bridge = ACTIVE_WORLD_BRIDGE.with(|cell| cell.borrow().clone());
    let Some(bridge) = bridge else {
        return Err("no active world bridge bound on this thread".to_owned());
    };
    bridge.set_corpse_airborne(unit_id, airborne)
}

/// Land an airborne corpse on the nearest valid walkable tile in the active world.
pub fn land_active_corpse(
    unit_id: u32,
    target_x: i32,
    target_y: i32,
) -> Result<Option<(i32, i32)>, String> {
    let bridge = ACTIVE_WORLD_BRIDGE.with(|cell| cell.borrow().clone());
    let Some(bridge) = bridge else {
        return Err("no active world bridge bound on this thread".to_owned());
    };
    bridge.land_corpse(unit_id, target_x, target_y)
}

struct ServerModNetSender {
    channels: ModChannelMap,
}

impl ModNetSender for ServerModNetSender {
    fn send_mod_message(
        &self,
        target: ModNetTarget,
        channel_id: u16,
        payload: &[u8],
    ) -> Result<(), String> {
        enqueue_active_mod_message(target, channel_id, payload)
    }

    fn channel_for_mod(&self, mod_id: &str) -> Option<u16> {
        self.channels.channel_for(mod_id)
    }

    fn send_packet(
        &self,
        target: ModNetTarget,
        opcode: u8,
        packet_bin: &[u8],
    ) -> Result<(), String> {
        enqueue_active_packet_injection(target, opcode, packet_bin)
    }
}

struct ServerWorldBridgeProxy;

impl ModWorldBridge for ServerWorldBridgeProxy {
    fn query_monsters_and_corpses(&self) -> Result<Vec<WorldUnitSnapshot>, String> {
        query_active_world_units()
    }

    fn set_corpse_airborne(&self, unit_id: u32, airborne: bool) -> Result<bool, String> {
        set_active_corpse_airborne(unit_id, airborne)
    }

    fn land_corpse(
        &self,
        unit_id: u32,
        target_x: i32,
        target_y: i32,
    ) -> Result<Option<(i32, i32)>, String> {
        land_active_corpse(unit_id, target_x, target_y)
    }
}

struct ServerModRuntime {
    channels: ModChannelMap,
    manifest: WireModManifest,
    manager: Mutex<ModManager>,
}

static ACTIVE_SERVER_MODS: OnceLock<RwLock<Option<Arc<ServerModRuntime>>>> = OnceLock::new();

fn active_slot() -> &'static RwLock<Option<Arc<ServerModRuntime>>> {
    ACTIVE_SERVER_MODS.get_or_init(|| RwLock::new(None))
}

fn current_runtime() -> Option<Arc<ServerModRuntime>> {
    active_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Active process-level mod runtime guard. Dropping it emits `lifecycle.shutdown`, clears the
/// global mod manifest/channel registry and opcode masks, and deregisters every loaded mod's
/// hooks from [`d2_mod::global_hooks`].
pub struct ServerMods {
    runtime: Arc<ServerModRuntime>,
}

impl ServerMods {
    /// Installs an already-enabled [`ModManager`] as the process-wide server mod runtime,
    /// assigning dynamic non-zero `u16` channel IDs, publishing the 256-bit packet opcode masks,
    /// and building the validated D2R `0xE9` [`WireModManifest`].
    pub fn from_enabled_manager(mut manager: ModManager) -> io::Result<Self> {
        let mut channels = ModChannelMap::new();
        let mut entries = Vec::new();
        for meta in manager.enabled_metadata() {
            let channel_id = channels
                .assign(meta.id.as_str())
                .map_err(|err| io::Error::other(format!("failed to assign mod channel: {err}")))?;
            entries.push(ModManifestEntry {
                channel_id,
                mod_id: meta.id.as_str().to_owned(),
                min_version: meta.min_version,
                required: meta.required,
            });
        }
        let manifest = WireModManifest { mods: entries };
        manifest.validate()?;

        let sender: Arc<dyn ModNetSender> = Arc::new(ServerModNetSender {
            channels: channels.clone(),
        });
        let world_bridge: Arc<dyn ModWorldBridge> = Arc::new(ServerWorldBridgeProxy);
        manager.set_net_sender(sender);
        manager.set_world_bridge(world_bridge);

        let c2s_mask = manager.c2s_opcode_mask();
        let s2c_mask = manager.s2c_opcode_mask();

        let runtime = Arc::new(ServerModRuntime {
            channels,
            manifest,
            manager: Mutex::new(manager),
        });
        *active_slot().write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&runtime));
        C2S_PACKET_MASK.store(c2s_mask);
        S2C_PACKET_MASK.store(s2c_mask);
        Ok(Self { runtime })
    }

    pub fn channels(&self) -> &ModChannelMap {
        &self.runtime.channels
    }

    pub fn manifest(&self) -> &WireModManifest {
        &self.runtime.manifest
    }

    /// Re-syncs the lock-free 256-bit C2S/S2C packet masks after dynamic mod enable/disable.
    pub fn refresh_packet_masks(&self) {
        let guard = self.runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        C2S_PACKET_MASK.store(guard.c2s_opcode_mask());
        S2C_PACKET_MASK.store(guard.s2c_opcode_mask());
    }

    pub fn with_manager<R>(&self, f: impl FnOnce(&ModManager) -> R) -> R {
        let guard = self.runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    pub fn with_manager_mut<R>(&self, f: impl FnOnce(&mut ModManager) -> R) -> R {
        let mut guard = self.runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        let res = f(&mut guard);
        C2S_PACKET_MASK.store(guard.c2s_opcode_mask());
        S2C_PACKET_MASK.store(guard.s2c_opcode_mask());
        res
    }
}

impl Drop for ServerMods {
    fn drop(&mut self) {
        {
            let mut slot = active_slot().write().unwrap_or_else(|e| e.into_inner());
            if slot
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.runtime))
            {
                *slot = None;
                C2S_PACKET_MASK.store(OpcodeMask::EMPTY);
                S2C_PACKET_MASK.store(OpcodeMask::EMPTY);
                set_mod_packet_tables(None);
            }
        }
        let mut manager = self.runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        let hooks = manager.hooks().clone();
        if hooks.has_hooks(LifecycleShutdown::ID) {
            let mut payload = LifecycleShutdownPayload {
                reason: "server_exit".to_owned(),
            };
            let _ = hooks.dispatch::<LifecycleShutdown>(&mut payload);
        }
        manager.disable_all();
    }
}

/// Returns the active server [`WireModManifest`] (`0xE9`) for D2R 3.4 mod negotiation.
pub fn active_mod_manifest() -> WireModManifest {
    current_runtime()
        .map(|rt| rt.manifest.clone())
        .unwrap_or_default()
}

/// Resolves a dynamically assigned session `u16` channel ID back to its active `mod_id`.
pub fn mod_for_channel(channel_id: u16) -> Option<String> {
    current_runtime().and_then(|rt| rt.channels.mod_for_channel(channel_id).map(str::to_owned))
}

/// Resolves an active `mod_id` to its dynamically assigned session `u16` channel ID.
pub fn channel_for_mod(mod_id: &str) -> Option<u16> {
    current_runtime().and_then(|rt| rt.channels.channel_for(mod_id))
}

/// Routes an inbound C2S `0xEC` mod message by `channel_id` to the owning mod's Tier 2 Wasm
/// (`d2r_mod_on_net_message`) and/or Tier 3 Rust (`ModPlugin::on_net_message`) callbacks.
pub fn dispatch_mod_net_message(
    sender_id: u32,
    channel_id: u16,
    payload: &[u8],
) -> io::Result<bool> {
    let Some(runtime) = current_runtime() else {
        return Ok(false);
    };
    let Some(mod_id) = runtime.channels.mod_for_channel(channel_id) else {
        return Ok(false);
    };
    let mut manager = runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
    manager
        .dispatch_net_message(mod_id, sender_id, channel_id, payload)
        .map_err(|err| io::Error::other(format!("mod '{mod_id}' on_net_message failed: {err}")))
}

/// A one-shot receipt bound to this runtime, package and inbound sender.
pub struct PendingCommand {
    runtime: Arc<ServerModRuntime>,
    package: String,
    player: u32,
    request: u32,
    pub bytes: Vec<u8>,
}

impl PendingCommand {
    pub fn reply(self, bytes: &[u8]) -> io::Result<()> {
        self.runtime
            .manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dispatch_world_reply(&self.package, self.player, self.request, bytes)
            .map_err(io::Error::other)
    }
}

/// Dispatch under the manager lock and release it before the caller runs any game code.
pub fn dispatch_host_message(
    sender: u32,
    channel: u16,
    bytes: &[u8],
) -> io::Result<Option<PendingCommand>> {
    let Some(runtime) = current_runtime() else {
        return Ok(None);
    };
    let Some(package) = runtime.channels.mod_for_channel(channel) else {
        return Ok(None);
    };
    let (_, pending) = runtime
        .manager
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dispatch_with_commands(package, sender, channel, bytes, true)
        .map_err(io::Error::other)?;
    Ok(pending.map(|(request, bytes)| PendingCommand {
        runtime: Arc::clone(&runtime),
        package: package.to_owned(),
        player: sender,
        request,
        bytes,
    }))
}

/// On-demand C2S decoded packet hook. Returns `Allow` immediately in ~1 ns if no active mod
/// subscribed to `frame[0]`.
#[inline]
pub fn intercept_c2s_frame(peer_id: u32, frame: &[u8]) -> InterceptedPacket {
    let Some(&opcode) = frame.first() else {
        return InterceptedPacket::Allow;
    };
    if !has_c2s_packet_hook(opcode) {
        return InterceptedPacket::Allow;
    }
    intercept_c2s_frame_slow(peer_id, opcode, frame)
}

#[cold]
fn intercept_c2s_frame_slow(peer_id: u32, opcode: u8, frame: &[u8]) -> InterceptedPacket {
    let Some(runtime) = current_runtime() else {
        return InterceptedPacket::Allow;
    };
    let Ok((decoded_op, mut packet_bin)) = mod_packets::decode_c2s_frame_to_bin(frame) else {
        return InterceptedPacket::Allow;
    };
    debug_assert_eq!(decoded_op, opcode);
    let verdict = {
        let mut manager = runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        manager.dispatch_packet(PacketDirection::C2S, peer_id, opcode, &mut packet_bin)
    };
    match verdict {
        PacketVerdict::Allow => InterceptedPacket::Allow,
        PacketVerdict::Block => InterceptedPacket::Block,
        PacketVerdict::Modify => match mod_packets::encode_c2s_bytes_from_bin(&packet_bin) {
            Ok((_, bytes)) => InterceptedPacket::Modify(bytes),
            Err(err) => {
                eprintln!(
                    "d2-mod: invalid modified C2S 0x{opcode:02X} binary packet ({err}); keeping original"
                );
                InterceptedPacket::Allow
            }
        },
    }
}

/// On-demand S2C decoded packet hook. Returns `Allow` immediately in ~1 ns if no active mod
/// subscribed to `frame[0]`.
#[inline]
pub fn intercept_s2c_frame(peer_id: u32, frame: &[u8]) -> InterceptedPacket {
    let Some(&opcode) = frame.first() else {
        return InterceptedPacket::Allow;
    };
    if !has_s2c_packet_hook(opcode) {
        return InterceptedPacket::Allow;
    }
    intercept_s2c_frame_slow(peer_id, opcode, frame)
}

#[cold]
fn intercept_s2c_frame_slow(peer_id: u32, opcode: u8, frame: &[u8]) -> InterceptedPacket {
    let Some(runtime) = current_runtime() else {
        return InterceptedPacket::Allow;
    };
    let tables = active_packet_tables();
    let Ok((decoded_op, mut packet_bin)) =
        mod_packets::decode_s2c_frame_to_bin_with_tables(frame, tables.as_deref())
    else {
        return InterceptedPacket::Allow;
    };
    debug_assert_eq!(decoded_op, opcode);
    let verdict = {
        let mut manager = runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        manager.dispatch_packet(PacketDirection::S2C, peer_id, opcode, &mut packet_bin)
    };
    match verdict {
        PacketVerdict::Allow => InterceptedPacket::Allow,
        PacketVerdict::Block => InterceptedPacket::Block,
        PacketVerdict::Modify => {
            match mod_packets::encode_s2c_bytes_from_bin_with_tables(&packet_bin, tables.as_deref())
            {
                Ok((_, bytes)) => InterceptedPacket::Modify(bytes),
                Err(err) => {
                    eprintln!(
                        "d2-mod: invalid modified S2C 0x{opcode:02X} binary packet ({err}); keeping original"
                    );
                    InterceptedPacket::Allow
                }
            }
        }
    }
}

/// Filters a concatenated S2C packet batch on-demand. Returns `group` immediately with zero
/// allocations when no S2C opcodes are subscribed.
#[inline]
pub fn filter_s2c_packet_group(peer_id: u32, group: Vec<u8>) -> Vec<u8> {
    if !has_any_s2c_packet_hooks() || group.is_empty() {
        return group;
    }
    filter_s2c_packet_group_slow(peer_id, group)
}

#[cold]
fn filter_s2c_packet_group_slow(peer_id: u32, group: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(group.len());
    let mut pos = 0;
    let mut any_changed = false;
    while pos < group.len() {
        let rest = &group[pos..];
        let op = rest[0];
        let pkt_len = if (0xe0..=0xec).contains(&op) {
            match d2_gs::d2r::frame_len(rest) {
                Ok(Some(n)) => n,
                _ => {
                    out.extend_from_slice(rest);
                    break;
                }
            }
        } else {
            match s2c_frame_len(rest) {
                FrameLen::Complete(n) if n > 0 && pos + n <= group.len() => n,
                _ => {
                    out.extend_from_slice(rest);
                    break;
                }
            }
        };
        let pkt = &rest[..pkt_len];
        if !has_s2c_packet_hook(op) {
            out.extend_from_slice(pkt);
        } else {
            match intercept_s2c_frame_slow(peer_id, op, pkt) {
                InterceptedPacket::Allow => out.extend_from_slice(pkt),
                InterceptedPacket::Block => any_changed = true,
                InterceptedPacket::Modify(mutated) => {
                    any_changed = true;
                    out.extend_from_slice(&mutated);
                }
            }
        }
        pos += pkt_len;
    }
    if any_changed { out } else { group }
}

/// Discover and enable modular mods from `mods_dir` into [`d2_mod::global_hooks`], register
/// built-in server companions (such as `ragdoll-physics`), assign dynamic `u16` channel IDs,
/// publish the 256-bit packet masks, and expose the active [`WireModManifest`].
pub fn init_server_mods(
    mods_dir: Option<&Path>,
    disabled: bool,
    asset_reader: Option<Arc<dyn AssetReader>>,
) -> io::Result<Option<ServerMods>> {
    if disabled {
        return Ok(None);
    }
    let Some(dir) = mods_dir else {
        return Ok(None);
    };
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("mods directory {} does not exist or is not a directory", dir.display()),
        ));
    }

    let hooks = Arc::clone(d2_mod::global_hooks());
    let mut manager = ModManager::new(Arc::clone(&hooks));
    manager.set_server_mode(true);
    manager
        .builtins_mut()
        .register(crate::ragdoll_mod::RAGDOLL_BUILTIN_NAME, || {
            Box::new(crate::ragdoll_mod::RagdollPhysicsPlugin::new())
        });
    if let Some(reader) = asset_reader {
        manager.set_asset_reader(reader);
    }
    let discovered = manager
        .discover_dir(dir)
        .map_err(|err| io::Error::other(format!("failed to discover mods in {}: {err}", dir.display())))?;
    let enabled = manager
        .enable_all()
        .map_err(|err| io::Error::other(format!("failed to enable mods in {}: {err}", dir.display())))?;

    let enabled_names: Vec<String> = enabled.iter().map(|id| id.as_str().to_owned()).collect();
    let server_mods = ServerMods::from_enabled_manager(manager)?;

    if hooks.has_hooks(LifecycleStartup::ID) {
        let mut payload = LifecycleStartupPayload {
            mods_dir: Some(dir.display().to_string()),
            enabled_mods: enabled_names.clone(),
        };
        let report = hooks.dispatch::<LifecycleStartup>(&mut payload);
        for err in report.errors {
            eprintln!("mod hook error in {} ({}): {}", err.plugin_id, err.hook_id, err.message);
        }
    }

    if !discovered.is_empty() {
        let summary: Vec<String> = server_mods
            .manifest()
            .mods
            .iter()
            .map(|m| {
                format!(
                    "{} (ch={}, min>={}, {})",
                    m.mod_id,
                    m.channel_id,
                    m.min_version,
                    if m.required { "required" } else { "optional" }
                )
            })
            .collect();
        eprintln!(
            "d2-mod: enabled {}/{} server mod(s) from {}: {}",
            enabled_names.len(),
            discovered.len(),
            dir.display(),
            summary.join(", ")
        );
    }
    Ok(Some(server_mods))
}

/// Fast-path check for whether any `asset.read_raw` or `table.parse_tsv` hooks are active.
#[inline]
pub fn has_table_or_asset_hooks() -> bool {
    if !d2_mod::has_global_hooks() {
        return false;
    }
    let hooks = d2_mod::global_hooks();
    hooks.has_hooks(AssetReadRaw::ID) || hooks.has_hooks(TableParseTsv::ID)
}

/// Apply active `asset.read_raw` and (when `is_tsv` is true) `table.parse_tsv` hooks to
/// `bytes` for virtual asset `member`. Returns `(bytes, modified)`.
pub fn apply_table_and_asset_hooks(member: &str, bytes: Vec<u8>, is_tsv: bool) -> (Vec<u8>, bool) {
    if !d2_mod::has_global_hooks() {
        return (bytes, false);
    }
    let hooks = d2_mod::global_hooks();
    let has_raw = hooks.has_hooks(AssetReadRaw::ID);
    let has_tsv = is_tsv && hooks.has_hooks(TableParseTsv::ID);
    if !has_raw && !has_tsv {
        return (bytes, false);
    }

    let virtual_path = normalize_virtual_path(member);
    let mut current = bytes;
    let mut modified = false;

    if has_raw {
        let before = current.clone();
        let mut payload = AssetReadRawPayload {
            path: virtual_path.clone(),
            bytes: current,
        };
        let report = hooks.dispatch::<AssetReadRaw>(&mut payload);
        for err in report.errors {
            eprintln!("mod hook error in {} ({}): {}", err.plugin_id, err.hook_id, err.message);
        }
        if payload.bytes != before {
            modified = true;
        }
        current = payload.bytes;
    }

    if has_tsv {
        let table_name = TsvTable::table_name_from_path(&virtual_path);
        let decoded = match std::str::from_utf8(&current) {
            Ok(text) => std::borrow::Cow::Borrowed(text),
            Err(_) => std::borrow::Cow::Owned(current.iter().map(|&b| char::from(b)).collect()),
        };
        let original = TsvTable::parse_str(&decoded);
        let mut payload = TableParseTsvPayload {
            path: virtual_path,
            table_name,
            table: original.clone(),
        };
        let report = hooks.dispatch::<TableParseTsv>(&mut payload);
        for err in report.errors {
            eprintln!("mod hook error in {} ({}): {}", err.plugin_id, err.hook_id, err.message);
        }
        if payload.table != original {
            current = payload.table.to_tsv_bytes();
            modified = true;
        }
    }

    (current, modified)
}

fn normalize_virtual_path(member: &str) -> String {
    member
        .trim_start_matches(['\\', '/'])
        .replace('\\', "/")
        .to_ascii_lowercase()
}
