//! End-to-end verification of the `d2-mod` 3-tier modular mod system in `d2-server`.
//!
//! Tests run serialized with `--test-threads=1` because `d2_mod::global_hooks()` is process-wide.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use d2_mod::{
    HookFlow, LifecycleShutdown, ModContext, ModManager, ModPlugin, ModResult, Phase, PluginId,
    PluginMetadata, TableParseTsv, TableParseTsvPayload, WasmLimits, WasmPlugin,
};
use d2_server::{
    data_source::DataRoot,
    mod_hooks::{
        SERVER_HOOK_IDS, ServerCombatHit, ServerCombatHitPayload, ServerCubeTransmute,
        ServerCubeTransmutePayload, ServerDropRoll, ServerDropRollPayload, ServerSkillCast,
        ServerSkillCastPayload, ServerUnitKilled, ServerUnitKilledPayload,
    },
    mods::{apply_table_and_asset_hooks, init_server_mods},
};

struct RustMinDamPlugin {
    meta: PluginMetadata,
    handles: Vec<d2_mod::HookHandle>,
}

impl ModPlugin for RustMinDamPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.meta.clone()
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        let handle = ctx.register_hook::<TableParseTsv, _>(
            Phase::After,
            10,
            |payload: &mut TableParseTsvPayload| {
                if payload.table_name.eq_ignore_ascii_case("weapons")
                    && let Some(row) = payload.table.find_row_index("code", "hax")
                {
                    let _ = payload.table.set_cell(row, "mindam", "15");
                }
                HookFlow::Continue
            },
        );
        self.handles.push(handle);
        Ok(())
    }

    fn on_disable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        for h in self.handles.drain(..) {
            ctx.deregister_hook(h);
        }
        Ok(())
    }
}

/// Encodes an unsigned LEB128 integer for a minimal valid Core Wasm module.
fn push_leb_u32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    push_leb_u32(out, body.len() as u32);
    out.extend_from_slice(body);
}

/// Builds a minimal Core Wasm module that registers a `server.unit.killed` hook in `d2r_mod_init`
/// and cancels the kill XP event in `d2r_mod_invoke` (returning flow=Cancel, unchanged payload).
fn build_cancel_xp_wasm() -> Vec<u8> {
    let hook_id = b"server.unit.killed";
    let mut wasm = Vec::new();
    wasm.extend_from_slice(b"\0asm\x01\0\0\0");

    // Type section:
    // 0: (i32, i32, i32, i32, i32) -> i64  (d2r_host.register_hook)
    // 1: (i32) -> i32                       (d2r_mod_alloc)
    // 2: () -> ()                           (d2r_mod_init)
    // 3: (i32, i32, i32) -> i64             (d2r_mod_invoke)
    let mut types = Vec::new();
    push_leb_u32(&mut types, 4);
    types.extend_from_slice(&[0x60, 5, 0x7f, 0x7f, 0x7f, 0x7f, 0x7f, 1, 0x7e]);
    types.extend_from_slice(&[0x60, 1, 0x7f, 1, 0x7f]);
    types.extend_from_slice(&[0x60, 0, 0]);
    types.extend_from_slice(&[0x60, 3, 0x7f, 0x7f, 0x7f, 1, 0x7e]);
    push_section(&mut wasm, 1, &types);

    // Import section: d2r_host.register_hook (func 0, type 0)
    let mut imports = Vec::new();
    push_leb_u32(&mut imports, 1);
    push_leb_u32(&mut imports, 8);
    imports.extend_from_slice(b"d2r_host");
    push_leb_u32(&mut imports, 13);
    imports.extend_from_slice(b"register_hook");
    imports.push(0x00);
    push_leb_u32(&mut imports, 0);
    push_section(&mut wasm, 2, &imports);

    // Function section: alloc (1->type1), init (2->type2), invoke (3->type3)
    let mut funcs = Vec::new();
    push_leb_u32(&mut funcs, 3);
    funcs.extend_from_slice(&[1, 2, 3]);
    push_section(&mut wasm, 3, &funcs);

    // Memory section: 1 page
    let mut mem = Vec::new();
    push_leb_u32(&mut mem, 1);
    mem.extend_from_slice(&[0x00, 1]);
    push_section(&mut wasm, 5, &mem);

    // Export section: memory, d2r_mod_alloc, d2r_mod_init, d2r_mod_invoke
    let mut exports = Vec::new();
    push_leb_u32(&mut exports, 4);
    for (name, kind, idx) in [
        ("memory", 0x02u8, 0u32),
        ("d2r_mod_alloc", 0x00, 1),
        ("d2r_mod_init", 0x00, 2),
        ("d2r_mod_invoke", 0x00, 3),
    ] {
        push_leb_u32(&mut exports, name.len() as u32);
        exports.extend_from_slice(name.as_bytes());
        exports.push(kind);
        push_leb_u32(&mut exports, idx);
    }
    push_section(&mut wasm, 7, &exports);

    // Code section
    let mut code = Vec::new();
    push_leb_u32(&mut code, 3);

    // func 1: d2r_mod_alloc(len) -> 1024
    let mut f_alloc = vec![0u8]; // 0 locals
    f_alloc.push(0x41);
    push_leb_u32(&mut f_alloc, 1024);
    f_alloc.push(0x0b);
    push_leb_u32(&mut code, f_alloc.len() as u32);
    code.extend_from_slice(&f_alloc);

    // func 2: d2r_mod_init() -> call register_hook(0, hook_id.len(), phase=After(2), priority=50, cb=1); drop
    let mut f_init = vec![0u8];
    for val in [0u32, hook_id.len() as u32, 2, 50, 1] {
        f_init.push(0x41);
        push_leb_u32(&mut f_init, val);
    }
    f_init.extend_from_slice(&[0x10, 0x00, 0x1a, 0x0b]); // call 0; drop; end
    push_leb_u32(&mut code, f_init.len() as u32);
    code.extend_from_slice(&f_init);

    // func 3: d2r_mod_invoke(cb, ptr, len) -> i64.const -1 (SLEB128 0x7f = unchanged + HookFlow::Cancel)
    let f_invoke = vec![0u8, 0x42, 0x7f, 0x0b];
    push_leb_u32(&mut code, f_invoke.len() as u32);
    code.extend_from_slice(&f_invoke);
    push_section(&mut wasm, 10, &code);

    // Data section: hook_id string at offset 0
    let mut data = Vec::new();
    push_leb_u32(&mut data, 1);
    data.extend_from_slice(&[0x00, 0x41, 0x00, 0x0b]);
    push_leb_u32(&mut data, hook_id.len() as u32);
    data.extend_from_slice(hook_id);
    push_section(&mut wasm, 11, &data);

    wasm
}

#[test]
fn data_patch_and_rust_plugin_merge_on_server_excel_table_and_teardown_cleanly() {
    assert!(!d2_mod::has_global_hooks(), "global hooks start empty");

    let dir = tempfile::tempdir().unwrap();
    let mod_dir = dir.path().join("axe-boost");
    fs::create_dir_all(&mod_dir).unwrap();
    fs::write(
        mod_dir.join("mod.toml"),
        r#"
id = "axe-boost"
name = "Axe Boost"
version = "1.0.0"

[[data_patches.tables]]
table = "weapons"
key_column = "code"
row_key = "hax"
column = "maxdam"
op = "set"
value = "77"
"#,
    )
    .unwrap();

    let shutdown_count = Arc::new(AtomicUsize::new(0));
    {
        let mut server_mods = init_server_mods(Some(dir.path()), false, None)
            .unwrap()
            .expect("mods loaded");
        let shutdown_ref = Arc::clone(&shutdown_count);
        let shutdown_handle = server_mods
            .manager()
            .hooks()
            .register::<LifecycleShutdown, _>(PluginId::from("test-observer"), Phase::After, 0, move |_| {
                shutdown_ref.fetch_add(1, Ordering::SeqCst);
                HookFlow::Continue
            });

        server_mods
            .manager_mut()
            .register_plugin(Box::new(RustMinDamPlugin {
                meta: PluginMetadata::new("rust-mindam", "Rust MinDam", "1.0.0"),
                handles: Vec::new(),
            }))
            .unwrap();
        server_mods.manager_mut().enable_mod("rust-mindam").unwrap();

        let base_tsv = b"name\tcode\tmindam\tmaxdam\r\nHand Axe\thax\t3\t6\r\n".to_vec();
        let (patched, modified) = apply_table_and_asset_hooks(r"data\global\excel\weapons.txt", base_tsv, true);
        assert!(modified, "hooks mutated weapons.txt");
        let text = String::from_utf8(patched).unwrap();
        assert!(text.contains("Hand Axe\thax\t15\t77"), "merged both data patch (77) and Rust plugin (15): {text:?}");

        // Deregister observer after verifying Drop triggers LifecycleShutdown.
        let hooks = Arc::clone(server_mods.manager().hooks());
        drop(server_mods);
        assert_eq!(shutdown_count.load(Ordering::SeqCst), 1, "Drop fires lifecycle.shutdown");
        hooks.deregister(shutdown_handle);
    }

    assert!(!d2_mod::has_global_hooks(), "teardown leaves zero global hooks");
}

#[test]
fn server_gameplay_hooks_compose_rust_and_wasm_and_support_cancel() {
    assert!(!d2_mod::has_global_hooks(), "global hooks start empty");
    assert!(SERVER_HOOK_IDS.contains(&"server.drop.roll"));
    assert!(SERVER_HOOK_IDS.contains(&"server.combat.hit"));
    assert!(SERVER_HOOK_IDS.contains(&"server.unit.killed"));
    assert!(SERVER_HOOK_IDS.contains(&"server.skill.cast"));
    assert!(SERVER_HOOK_IDS.contains(&"server.cube.transmute"));

    let hooks = Arc::clone(d2_mod::global_hooks());
    let mut manager = ModManager::new(Arc::clone(&hooks));

    // Register a real Core Wasm plugin cancelling `server.unit.killed`.
    let wasm = build_cancel_xp_wasm();
    let wasm_plugin = WasmPlugin::from_bytes(
        PluginMetadata::new("wasm-no-xp", "Wasm No XP", "1.0.0"),
        wasm,
        WasmLimits::default(),
    );
    manager.register_plugin(Box::new(wasm_plugin)).unwrap();
    manager.enable_mod("wasm-no-xp").unwrap();

    // Register native Rust callbacks on drop, combat hit, skill cast, and cube transmute.
    let h_drop = hooks.register::<ServerDropRoll, _>(
        PluginId::from("rust-balance"),
        Phase::Before,
        0,
        |p| {
            p.magic_find += 100;
            p.extra_picks += 1;
            HookFlow::Continue
        },
    );
    let h_hit = hooks.register::<ServerCombatHit, _>(
        PluginId::from("rust-balance"),
        Phase::After,
        0,
        |p| {
            p.dmg_total *= 2;
            HookFlow::Continue
        },
    );
    let h_kill = hooks.register::<ServerUnitKilled, _>(
        PluginId::from("rust-balance"),
        Phase::Before,
        0,
        |p| {
            p.base_experience *= 3;
            HookFlow::Continue
        },
    );
    let h_skill = hooks.register::<ServerSkillCast, _>(
        PluginId::from("rust-balance"),
        Phase::Before,
        0,
        |p| {
            p.skill_level += 2;
            HookFlow::Continue
        },
    );
    let h_cube = hooks.register::<ServerCubeTransmute, _>(
        PluginId::from("rust-balance"),
        Phase::Before,
        0,
        |p| {
            if p.input_codes.iter().any(|c| c == "r01") {
                HookFlow::Cancel
            } else {
                HookFlow::Continue
            }
        },
    );

    let mut drop_payload = ServerDropRollPayload {
        treasure_class: 42,
        difficulty: 2,
        expansion: true,
        magic_find: 50,
        forced_quality: 0,
        max_items: 6,
        extra_picks: 0,
    };
    let report = hooks.dispatch::<ServerDropRoll>(&mut drop_payload);
    assert!(!report.cancelled && report.errors.is_empty());
    assert_eq!((drop_payload.magic_find, drop_payload.extra_picks), (150, 1));

    let mut hit_payload = ServerCombatHitPayload {
        attacker_guid: 1,
        attacker_kind: 0,
        victim_guid: 2,
        victim_kind: 1,
        victim_class: 5,
        phys: 256,
        fire: 0,
        light: 0,
        cold: 0,
        mag: 0,
        pois: 0,
        dmg_total: 256,
        hit_flags: 0,
    };
    let report = hooks.dispatch::<ServerCombatHit>(&mut hit_payload);
    assert!(!report.cancelled && hit_payload.dmg_total == 512);

    // Rust Before (3x) runs first, then Wasm After cancels!
    let mut kill_payload = ServerUnitKilledPayload {
        attacker_guid: 1,
        killer_guid: 1,
        victim_guid: 2,
        victim_class: 5,
        victim_level: 10,
        base_experience: 100,
    };
    let report = hooks.dispatch::<ServerUnitKilled>(&mut kill_payload);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(kill_payload.base_experience, 300);
    assert!(report.cancelled, "Wasm After callback cancelled XP");

    let mut cast_payload = ServerSkillCastPayload {
        caster_guid: 1,
        caster_kind: 0,
        skill_id: 36,
        skill_level: 5,
    };
    let report = hooks.dispatch::<ServerSkillCast>(&mut cast_payload);
    assert!(!report.cancelled && cast_payload.skill_level == 7);

    let mut cube_payload = ServerCubeTransmutePayload {
        player_class: 1,
        player_level: 30,
        difficulty: 0,
        recipe_index: 3,
        input_codes: vec!["r01".to_owned(), "r01".to_owned(), "r01".to_owned()],
    };
    let report = hooks.dispatch::<ServerCubeTransmute>(&mut cube_payload);
    assert!(report.cancelled, "El rune recipe cancelled by hook");

    for h in [h_drop, h_hit, h_kill, h_skill, h_cube] {
        hooks.deregister(h);
    }
    manager.disable_mod("wasm-no-xp").unwrap();
    assert!(!d2_mod::has_global_hooks(), "all hooks cleaned up");
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn installed_legacy_data_source_compiles_mod_patched_weapons_bin() {
    assert!(!d2_mod::has_global_hooks());
    let install = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));

    let read_hax_maxdam = || -> u8 {
        let mut source = DataRoot::legacy(&install).open(true).unwrap();
        let bin = source
            .compiled_table(r"data\global\excel\weapons.bin", u32::MAX)
            .unwrap()
            .expect("weapons.bin");
        let count = u32::from_le_bytes(bin.bytes[..4].try_into().unwrap()) as usize;
        // Classic 1.14d weapons.bin record stride is 0x1A8; code at 0x80..0x84, maxdam at 0xFF.
        let stride = (bin.bytes.len() - 4) / count;
        for row in 0..count {
            let rec = &bin.bytes[4 + row * stride..4 + (row + 1) * stride];
            if &rec[0x80..0x84] == b"hax " {
                return rec[0xff];
            }
        }
        panic!("hax row not found in weapons.bin");
    };

    let stock_maxdam = read_hax_maxdam();
    assert_ne!(stock_maxdam, 77, "stock Hand Axe maxdam differs from modded 77");

    let dir = tempfile::tempdir().unwrap();
    let mod_dir = dir.path().join("hand-axe-mod");
    fs::create_dir_all(&mod_dir).unwrap();
    fs::write(
        mod_dir.join("mod.toml"),
        r#"
id = "hand-axe-mod"
name = "Hand Axe Mod"
version = "1.0.0"

[[data_patches.tables]]
table = "weapons"
key_column = "code"
row_key = "hax"
column = "maxdam"
op = "set"
value = "77"
"#,
    )
    .unwrap();

    let server_mods = init_server_mods(Some(dir.path()), false, None)
        .unwrap()
        .expect("mods enabled");
    assert_eq!(read_hax_maxdam(), 77, "compiled weapons.bin reflects keyed mod.toml patch");
    drop(server_mods);

    assert!(!d2_mod::has_global_hooks());
    assert_eq!(read_hax_maxdam(), stock_maxdam, "unmodded reload restores stock weapons.bin");
}
