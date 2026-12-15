//! Modular 3-tier mod loader and data/table hook dispatch for `d2-server`.
//!
//! Powered by [`d2_mod`], this module keeps unmodded 1.14d runs on a single relaxed-atomic
//! fast path (`d2_mod::has_global_hooks() == false`) while allowing `--mods-dir` packages
//! (keyed `mod.toml` patches, sandboxed `wasmi` Wasm plugins, and native Rust plugins) to
//! compose cleanly on top of Legacy, D2R, and native D2R Excel `.txt` tables.

use std::io;
use std::path::Path;
use std::sync::Arc;

use d2_mod::{
    AssetReadRaw, AssetReadRawPayload, AssetReader, HookPoint, LifecycleShutdown,
    LifecycleShutdownPayload, LifecycleStartup, LifecycleStartupPayload, ModManager, TableParseTsv,
    TableParseTsvPayload, TsvTable,
};

/// Active process-level mod manager guard. Dropping it emits `lifecycle.shutdown` and
/// deregisters every loaded mod's hooks from [`d2_mod::global_hooks`].
pub struct ServerMods {
    manager: ModManager,
}

impl ServerMods {
    pub fn manager(&self) -> &ModManager {
        &self.manager
    }

    pub fn manager_mut(&mut self) -> &mut ModManager {
        &mut self.manager
    }
}

impl Drop for ServerMods {
    fn drop(&mut self) {
        let hooks = self.manager.hooks().clone();
        if hooks.has_hooks(LifecycleShutdown::ID) {
            let mut payload = LifecycleShutdownPayload {
                reason: "server_exit".to_owned(),
            };
            let _ = hooks.dispatch::<LifecycleShutdown>(&mut payload);
        }
        self.manager.disable_all();
    }
}

/// Discover and enable modular mods from `mods_dir` into [`d2_mod::global_hooks`].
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
        eprintln!(
            "d2-mod: enabled {}/{} mod(s) from {}: {}",
            enabled_names.len(),
            discovered.len(),
            dir.display(),
            enabled_names.join(", ")
        );
    }
    Ok(Some(ServerMods { manager }))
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
