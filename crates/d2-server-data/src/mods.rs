//! Modular 3-tier mod loader, data/table hook dispatch, and D2R 3.4 dynamic mod-channel
//! runtime for `d2-server`.
//!
//! Powered by [`d2_mod`], this module keeps unmodded 1.14d runs on a single relaxed-atomic
//! fast path (`d2_mod::has_global_hooks() == false`) while allowing `--mods-dir` packages
//! (keyed `mod.toml` patches, sandboxed `wasmi` Wasm plugins, and native Rust plugins) to
//! compose cleanly on top of Legacy, D2R, and native D2R Excel `.txt` tables, advertise active
//! server mods during the D2R `0xE9`/`0xEA`/`0xEB` handshake with dynamically assigned `u16`
//! channel IDs, and route bidirectional `0xEC` mod messages.

use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use d2_gs::d2r::{ModManifest as WireModManifest, ModManifestEntry};
use d2_mod::{
    AssetReadRaw, AssetReadRawPayload, AssetReader, HookPoint, LifecycleShutdown,
    LifecycleShutdownPayload, LifecycleStartup, LifecycleStartupPayload, ModChannelMap,
    ModManager, ModNetSender, ModNetTarget, OutboundModMessage, TableParseTsv,
    TableParseTsvPayload, TsvTable, MAX_MOD_MESSAGE_PAYLOAD,
};

thread_local! {
    /// Thread-local outbound mod-message queue bound by the active game's frame thread so
    /// concurrent realm games never mix mod messages across game instances.
    static ACTIVE_MOD_OUTBOX: RefCell<Option<Vec<OutboundModMessage>>> = const { RefCell::new(None) };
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

/// Bind `outbox` on the current thread for the duration of `f` so any server mod invoking
/// `ModContext::send_mod_message` or Wasm `d2r_host.send_mod_message` appends to this game's
/// outbound queue.
pub fn with_mod_outbox<R>(outbox: &mut Vec<OutboundModMessage>, f: impl FnOnce() -> R) -> R {
    let previous = ACTIVE_MOD_OUTBOX.with(|cell| cell.borrow_mut().replace(Vec::new()));
    let _guard = OutboxGuard {
        target: outbox,
        previous,
    };
    f()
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

    fn channel_for_mod(&self, mod_id: &str) -> Option<u16> {
        self.channels.channel_for(mod_id)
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
/// global mod manifest/channel registry, and deregisters every loaded mod's hooks from
/// [`d2_mod::global_hooks`].
pub struct ServerMods {
    runtime: Arc<ServerModRuntime>,
}

impl ServerMods {
    /// Installs an already-enabled [`ModManager`] as the process-wide server mod runtime,
    /// assigning dynamic non-zero `u16` channel IDs and building the validated D2R `0xE9`
    /// [`WireModManifest`].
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
        manager.set_net_sender(sender);

        let runtime = Arc::new(ServerModRuntime {
            channels,
            manifest,
            manager: Mutex::new(manager),
        });
        *active_slot().write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&runtime));
        Ok(Self { runtime })
    }

    pub fn channels(&self) -> &ModChannelMap {
        &self.runtime.channels
    }

    pub fn manifest(&self) -> &WireModManifest {
        &self.runtime.manifest
    }

    pub fn with_manager<R>(&self, f: impl FnOnce(&ModManager) -> R) -> R {
        let guard = self.runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    pub fn with_manager_mut<R>(&self, f: impl FnOnce(&mut ModManager) -> R) -> R {
        let mut guard = self.runtime.manager.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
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
/// Returns an empty manifest when no server mods are loaded.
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
///
/// Returns `Ok(true)` if an active server mod owns `channel_id` and handled the message, or
/// `Ok(false)` if no active mod matches `channel_id`.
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

/// Discover and enable modular mods from `mods_dir` into [`d2_mod::global_hooks`], assign
/// dynamic `u16` channel IDs, and publish the active [`WireModManifest`] for D2R handshakes.
///
/// Client-only mods (explicit `client_only = true` / `side = "client"`, visual/shader/UI-only
/// mods, or client built-ins such as `ragdoll-physics`) are cleanly skipped without failing
/// server startup.
///
/// Returns `Ok(None)` without touching the global registry when `disabled` is true or
/// `mods_dir` is `None`.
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
///
/// Unmodded runs return immediately after one relaxed atomic load.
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
        // Classic MPQ tables can hold Latin-1 bytes in comment columns; decode losslessly to
        // preserve byte identity when no hook mutates the table.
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
