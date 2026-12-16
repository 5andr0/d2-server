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
        let server_mods = init_server_mods(Some(dir.path()), false, None)
            .unwrap()
            .expect("mods loaded");
        let shutdown_ref = Arc::clone(&shutdown_count);
        let shutdown_handle = server_mods.with_manager(|m| {
            m.hooks().register::<LifecycleShutdown, _>(
                PluginId::from("test-observer"),
                Phase::After,
                0,
                move |_| {
                    shutdown_ref.fetch_add(1, Ordering::SeqCst);
                    HookFlow::Continue
                },
            )
        });

        server_mods.with_manager_mut(|m| {
            m.register_plugin(Box::new(RustMinDamPlugin {
                meta: PluginMetadata::new("rust-mindam", "Rust MinDam", "1.0.0"),
                handles: Vec::new(),
            }))
            .unwrap();
            m.enable_mod("rust-mindam").unwrap();
        });

        let base_tsv = b"name\tcode\tmindam\tmaxdam\r\nHand Axe\thax\t3\t6\r\n".to_vec();
        let (patched, modified) = apply_table_and_asset_hooks(r"data\global\excel\weapons.txt", base_tsv, true);
        assert!(modified, "hooks mutated weapons.txt");
        let text = String::from_utf8(patched).unwrap();
        assert!(text.contains("Hand Axe\thax\t15\t77"), "merged both data patch (77) and Rust plugin (15): {text:?}");

        // Deregister observer after verifying Drop triggers LifecycleShutdown.
        let hooks = server_mods.with_manager(|m| Arc::clone(m.hooks()));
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
        caster_x: 100,
        caster_y: 100,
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

#[test]
fn server_mods_skips_client_only_mods_negotiates_and_routes_mod_messages_over_tcp() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use d2_gs::d2gs_compression::Inbound;
    use d2_gs::d2gs_messages::{c2s, s2c, ClientMessage, ServerMessage};
    use d2_gs::d2r::{
        self, ClientModEntry, Event, ModNegotiationError, ModRejectReason, Profile,
        ALL_CAPABILITIES,
    };
    use d2_mod::{ModManager, ModNetTarget, ModPlugin, PluginMetadata};
    use d2_server::host::StopHandle;
    use d2_server::mods::{
        active_mod_manifest, channel_for_mod, dispatch_mod_net_message, mod_for_channel,
        with_mod_outbox, ServerMods,
    };
    use d2_server::multi_peer::{
        self, AuthorizedPeer, ConnectionId, MultiPeerApplication, OpenClaim, OpenLogon, Peer,
        PeerIdentity, PeerInput, PeerReply,
    };
    use d2_server::session::{ApplicationLoad, JoinTicket};
    use d2_server::transport::Compression;

    // 1. Shared mods directory with unregistered client-only builtin + shader mod + server table mod + built-in ragdoll-physics companion.
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("camera-zoom")).unwrap();
    fs::write(
        dir.path().join("camera-zoom/mod.toml"),
        r#"
id = "camera-zoom"
name = "Camera Zoom"
version = "1.0.0"
builtin_plugin = "camera-zoom"
"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("ragdoll-physics")).unwrap();
    fs::write(
        dir.path().join("ragdoll-physics/mod.toml"),
        r#"
id = "ragdoll-physics"
name = "Ragdoll Physics"
version = "1.0.0"
required = false
builtin_plugin = "ragdoll-physics"
"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("ui-theme")).unwrap();
    fs::write(
        dir.path().join("ui-theme/mod.toml"),
        r#"
id = "ui-theme"
name = "UI Theme"
version = "0.5.0"

[[shader_overrides]]
slot = "hud_pass"
wgsl = "// custom"
"#,
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("balance-mod")).unwrap();
    fs::write(
        dir.path().join("balance-mod/mod.toml"),
        r#"
id = "balance-mod"
name = "Balance Mod"
version = "2.1.0"
min_version = "2.0.0"
required = true

[[data_patches.tables]]
table = "weapons"
row_key = "hax"
column = "maxdam"
op = "add"
number = 1
"#,
    )
    .unwrap();

    {
        let server_mods = init_server_mods(Some(dir.path()), false, None)
            .unwrap()
            .expect("mods loaded");
        let manifest = active_mod_manifest();
        assert_eq!(manifest.mods.len(), 2, "client-only mods skipped; balance-mod + ragdoll-physics active: {manifest:?}");
        let balance = manifest.mods.iter().find(|m| m.mod_id == "balance-mod").unwrap();
        assert_eq!(balance.min_version, "2.0.0");
        assert!(balance.required);
        let ragdoll = manifest.mods.iter().find(|m| m.mod_id == "ragdoll-physics").unwrap();
        assert!(!ragdoll.required);
        assert_ne!(balance.channel_id, ragdoll.channel_id);
        assert_eq!(channel_for_mod("balance-mod"), Some(balance.channel_id));
        assert_eq!(mod_for_channel(ragdoll.channel_id).as_deref(), Some("ragdoll-physics"));
        drop(server_mods);
    }
    assert!(active_mod_manifest().mods.is_empty(), "Drop clears active mod manifest");

    // 2. End-to-end TCP + Huffman test: negotiation accept/reject + multi-chunk (>1 KiB) 0xEC echo.
    struct EchoNetMod {
        meta: PluginMetadata,
    }
    impl ModPlugin for EchoNetMod {
        fn metadata(&self) -> PluginMetadata {
            self.meta.clone()
        }
        fn on_enable(&mut self, _ctx: &mut ModContext) -> d2_mod::ModResult<()> {
            Ok(())
        }
        fn on_net_message(
            &mut self,
            ctx: &mut ModContext,
            sender_id: u32,
            channel_id: u16,
            payload: &[u8],
        ) -> d2_mod::ModResult<()> {
            assert_eq!(ctx.channel_id(), Some(channel_id));
            let mut out = b"echo:".to_vec();
            out.extend_from_slice(payload);
            ctx.send_mod_message(ModNetTarget::Player(sender_id), &out)
        }
    }

    let hooks = Arc::clone(d2_mod::global_hooks());
    let mut manager = ModManager::new(hooks);
    let mut meta = PluginMetadata::new("echo-net", "Echo Net", "1.5.0");
    meta.min_version = "1.2.0".into();
    meta.required = true;
    manager
        .register_plugin(Box::new(EchoNetMod { meta }))
        .unwrap();
    manager.enable_all().unwrap();
    let _guard = ServerMods::from_enabled_manager(manager).unwrap();

    struct ModNetApp {
        profile: Profile,
        outbox: Vec<d2_mod::OutboundModMessage>,
        per_peer: std::collections::BTreeMap<Peer, Vec<Vec<u8>>>,
    }
    impl MultiPeerApplication for ModNetApp {
        fn open_d2r_profile(&self) -> Option<Profile> {
            Some(self.profile)
        }
        fn game_flags(&self, _peer: Peer) -> s2c::GameFlags {
            s2c::GameFlags::default()
        }
        fn save(&mut self, _peer: Peer) -> std::io::Result<()> {
            Ok(())
        }
        fn claim_open(
            &mut self,
            _connection: ConnectionId,
            _logon: &OpenLogon,
            available: &[PeerIdentity],
        ) -> std::io::Result<OpenClaim> {
            let ticket = JoinTicket::new(0, 1, "ModTester")?;
            Ok(OpenClaim::Accepted(AuthorizedPeer {
                identity: available[0],
                ticket,
            }))
        }
        fn receive_d2r_upload(&mut self, _peer: Peer, _save: &[u8]) -> std::io::Result<bool> {
            Ok(true)
        }
        fn load(&mut self, _peer: Peer) -> std::io::Result<ApplicationLoad> {
            Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
                s2c::LoadComplete {},
            )]))
        }
        fn mod_message_request(
            &mut self,
            peer: Peer,
            channel_id: u16,
            payload: Vec<u8>,
        ) -> std::io::Result<()> {
            let mut out = std::mem::take(&mut self.outbox);
            let handled = with_mod_outbox(&mut out, || {
                dispatch_mod_net_message(1, channel_id, &payload)
            })?;
            assert!(handled);
            for msg in out {
                let encoded = d2r::encode_mod_message(msg.channel_id, &msg.payload)?;
                self.per_peer.entry(peer).or_default().push(encoded);
            }
            Ok(())
        }
        fn take_mod_messages(&mut self, peer: Peer) -> Vec<Vec<u8>> {
            self.per_peer.remove(&peer).unwrap_or_default()
        }
        fn advance(&mut self, _frame: u32, _inputs: &[PeerInput]) -> std::io::Result<Vec<PeerReply>> {
            Ok(Vec::new())
        }
    }

    let profile = Profile::new(95032, ALL_CAPABILITIES);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = StopHandle::default();
    let server_stop = stop.clone();

    let server_thread = std::thread::spawn(move || {
        let mut app = ModNetApp {
            profile,
            outbox: Vec::new(),
            per_peer: std::collections::BTreeMap::new(),
        };
        multi_peer::run_open(
            listener,
            Compression::Huffman,
            &[PeerIdentity(1)],
            &mut app,
            &server_stop,
        )
    });

    // 2a. Client with outdated mod version is rejected with structured 0xEB ModReject.
    {
        let mut bad = TcpStream::connect(addr).unwrap();
        bad.set_nodelay(true).unwrap();
        bad.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        bad.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let err = d2r::negotiate_client_with_mods(
            &mut bad,
            profile,
            &[ClientModEntry {
                mod_id: "echo-net".into(),
                version: "1.0.0".into(),
            }],
        )
        .unwrap_err();
        match err {
            ModNegotiationError::Rejected(reject) => {
                assert!(!reject.accepted);
                assert_eq!(reject.issues.len(), 1);
                assert_eq!(reject.issues[0].reason, ModRejectReason::Outdated);
                assert_eq!(reject.issues[0].mod_id, "echo-net");
                assert_eq!(reject.issues[0].min_version, "1.2.0");
                assert_eq!(reject.issues[0].client_version, "1.0.0");
            }
            other => panic!("expected ModReject, got {other:?}"),
        }
    }

    // 2b. Client with valid mod version negotiates dynamic channel_id and exchanges a 2.5 KiB 0xEC payload over Huffman.
    {
        let mut tcp = TcpStream::connect(addr).unwrap();
        tcp.set_nodelay(true).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let manifest = d2r::negotiate_client_with_mods(
            &mut tcp,
            profile,
            &[ClientModEntry {
                mod_id: "echo-net".into(),
                version: "1.5.0".into(),
            }],
        )
        .unwrap();
        assert_eq!(manifest.mods.len(), 1);
        let ch = manifest.mods[0].channel_id;
        assert_eq!(manifest.mods[0].mod_id, "echo-net");
        assert_ne!(ch, 0);

        let mut stream = Inbound::new(tcp);
        let mut greeting = [0u8; 2];
        stream.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, [0xAF, 1]);
        stream.apply_compression_info(&greeting, &mut Vec::new());

        // Minimal open join + 1-part upload + JoinAct to reach Active state.
        let join = c2s::JoinGame {
            token: 0,
            game_id: 1,
            client_name: b"ModTester\0\0\0\0\0\0\0".to_vec(),
            ..Default::default()
        };
        stream.write_all(&ClientMessage::JoinGame(join).encode()).unwrap();
        // Read readiness packets until 0x02 LoadSuccessful.
        let read_next_s2c = |s: &mut Inbound<TcpStream>| -> Vec<u8> {
            let mut buf = Vec::new();
            loop {
                let mut b = [0u8; 1];
                s.read_exact(&mut b).unwrap();
                buf.push(b[0]);
                if matches!(
                    d2_gs::d2gs_messages::s2c_frame_len(&buf),
                    d2_gs::d2gs_messages::FrameLen::Complete(n) if n == buf.len()
                ) {
                    return buf;
                }
            }
        };
        loop {
            let pkt = read_next_s2c(&mut stream);
            if pkt[0] == 0x02 {
                break;
            }
        }

        let upload = c2s::SaveUpload {
            save_size: 4,
            data: vec![1, 2, 3, 4],
            pad_trailer: 0,
        };
        stream.write_all(&ClientMessage::SaveUpload(upload).encode()).unwrap();
        stream.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode()).unwrap();
        stream.flush().unwrap();

        // Wait for 0x04 LoadComplete.
        loop {
            let pkt = read_next_s2c(&mut stream);
            if pkt[0] == 0x04 {
                break;
            }
        }

        // Send a 2500-byte C2S 0xEC payload (exceeds 512-byte Huffman chunk size and 1460-byte default C2S buffer!).
        let large_payload: Vec<u8> = (0..2500u32).map(|i| (i % 251) as u8).collect();
        let req = d2r::encode_mod_message(ch, &large_payload).unwrap();
        stream.write_all(&req).unwrap();
        stream.flush().unwrap();

        // Read S2C 0xEC echo back through Huffman Inbound!
        let mut hdr = [0u8; 5];
        stream.read_exact(&mut hdr).unwrap();
        assert_eq!(hdr[0], d2r::MOD_MESSAGE);
        let reply_len = u16::from_le_bytes([hdr[3], hdr[4]]) as usize;
        let mut full = hdr.to_vec();
        full.resize(5 + reply_len, 0);
        stream.read_exact(&mut full[5..]).unwrap();
        let Event::ModMessage { channel_id, payload } = Event::decode(&full).unwrap() else {
            panic!("expected ModMessage");
        };
        assert_eq!(channel_id, ch);
        let mut expected = b"echo:".to_vec();
        expected.extend_from_slice(&large_payload);
        assert_eq!(payload, expected);
    }

    stop.request_stop();
    server_thread.join().unwrap().unwrap();
}

#[test]
fn on_demand_decoded_packet_hooks_block_mutate_and_inject_over_tcp() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Mutex;
    use std::time::Duration;

    use d2_gs::d2gs::Position;
    use d2_gs::d2gs_compression::Inbound;
    use d2_gs::d2gs_messages::{c2s, s2c, ClientMessage, ServerMessage};
    use d2_gs::d2r::{self, ClientModEntry, Profile, ALL_CAPABILITIES};
    use d2_gs::movement::MoveCommand;
    use d2_gs::skill_casts::CastPacket;
    use d2_mod::{
        ModManager, ModNetTarget, ModPlugin, OpcodeMask, PacketDirection, PacketVerdict,
        PluginMetadata,
    };
    use d2_server::host::StopHandle;
    use d2_server::mods::{
        has_c2s_packet_hook, has_s2c_packet_hook, with_packet_injections, ServerMods,
    };
    use d2_server::multi_peer::{
        self, AuthorizedPeer, ConnectionId, MultiPeerApplication, OpenClaim, OpenLogon, Peer,
        PeerIdentity, PeerInput, PeerReply,
    };
    use d2_server::session::{ApplicationLoad, JoinTicket};
    use d2_server::transport::Compression;

    struct PacketFilterMod {
        meta: PluginMetadata,
    }
    impl ModPlugin for PacketFilterMod {
        fn metadata(&self) -> PluginMetadata {
            self.meta.clone()
        }
        fn on_enable(&mut self, _ctx: &mut ModContext) -> d2_mod::ModResult<()> {
            Ok(())
        }
        fn subscribed_c2s_opcodes(&self) -> OpcodeMask {
            OpcodeMask::from_opcodes(&[0x01, 0x03])
        }
        fn subscribed_s2c_opcodes(&self) -> OpcodeMask {
            OpcodeMask::from_opcodes(&[0x0C, 0x11])
        }
        fn on_packet(
            &mut self,
            _ctx: &mut ModContext,
            dir: PacketDirection,
            _peer_id: u32,
            opcode: u8,
            packet_bin: &mut Vec<u8>,
        ) -> d2_mod::ModResult<PacketVerdict> {
            match (dir, opcode) {
                // Mutate C2S 0x01 Walk coordinates [1, 0, 0x01, x_lo, x_hi, y_lo, y_hi] to (333, 444).
                (PacketDirection::C2S, 0x01) => {
                    assert_eq!(packet_bin.len(), 7);
                    packet_bin[3..5].copy_from_slice(&333u16.to_le_bytes());
                    packet_bin[5..7].copy_from_slice(&444u16.to_le_bytes());
                    Ok(PacketVerdict::Modify)
                }
                // Block C2S 0x03 Run completely.
                (PacketDirection::C2S, 0x03) => Ok(PacketVerdict::Block),
                // Mutate S2C 0x0C UnitHit life at byte 10 from 64 -> 17.
                (PacketDirection::S2C, 0x0C) => {
                    assert_eq!(packet_bin.len(), 11);
                    packet_bin[10] = 17;
                    Ok(PacketVerdict::Modify)
                }
                // Block S2C 0x11 Overlay completely.
                (PacketDirection::S2C, 0x11) => Ok(PacketVerdict::Block),
                _ => Ok(PacketVerdict::Allow),
            }
        }
    }

    let hooks = Arc::clone(d2_mod::global_hooks());
    let mut manager = ModManager::new(hooks);
    let mut meta = PluginMetadata::new("pkt-filter", "Packet Filter", "1.0.0");
    meta.min_version = "1.0.0".into();
    meta.required = false;
    manager
        .register_plugin(Box::new(PacketFilterMod { meta }))
        .unwrap();
    manager.enable_all().unwrap();
    let _guard = ServerMods::from_enabled_manager(manager).unwrap();

    // Verify 256-bit masks: only subscribed opcodes are set; everything else is 0.
    assert!(has_c2s_packet_hook(0x01));
    assert!(has_c2s_packet_hook(0x03));
    assert!(!has_c2s_packet_hook(0x05));
    assert!(has_s2c_packet_hook(0x0C));
    assert!(has_s2c_packet_hook(0x11));
    assert!(!has_s2c_packet_hook(0x15));

    let observed_c2s: Arc<Mutex<Vec<ClientMessage>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_ref = Arc::clone(&observed_c2s);

    struct PacketApp {
        profile: Profile,
        observed: Arc<Mutex<Vec<ClientMessage>>>,
        injected: std::collections::BTreeMap<Peer, Vec<Vec<u8>>>,
    }
    impl MultiPeerApplication for PacketApp {
        fn open_d2r_profile(&self) -> Option<Profile> {
            Some(self.profile)
        }
        fn game_flags(&self, _peer: Peer) -> s2c::GameFlags {
            s2c::GameFlags::default()
        }
        fn save(&mut self, _peer: Peer) -> std::io::Result<()> {
            Ok(())
        }
        fn claim_open(
            &mut self,
            _connection: ConnectionId,
            _logon: &OpenLogon,
            available: &[PeerIdentity],
        ) -> std::io::Result<OpenClaim> {
            let ticket = JoinTicket::new(0, 1, "PktTester")?;
            Ok(OpenClaim::Accepted(AuthorizedPeer {
                identity: available[0],
                ticket,
            }))
        }
        fn receive_d2r_upload(&mut self, _peer: Peer, _save: &[u8]) -> std::io::Result<bool> {
            Ok(true)
        }
        fn load(&mut self, _peer: Peer) -> std::io::Result<ApplicationLoad> {
            Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
                s2c::LoadComplete {},
            )]))
        }
        fn advance(&mut self, _frame: u32, inputs: &[PeerInput]) -> std::io::Result<Vec<PeerReply>> {
            let mut replies = Vec::new();
            for input in inputs {
                self.observed.lock().unwrap().push(input.message.clone());
                if matches!(input.message, ClientMessage::Move(MoveCommand::Walk(_))) {
                    // Emit 0x11 Overlay (will be BLOCKED) + 0x0C UnitHit life=64 (will be MUTATED to 17).
                    replies.push(PeerReply {
                        to: input.peer.connection,
                        message: ServerMessage::Cast(CastPacket::Overlay {
                            unit_type: 1,
                            unit_id: 9,
                            overlay: 5,
                        }),
                    });
                    replies.push(PeerReply {
                        to: input.peer.connection,
                        message: ServerMessage::Cast(CastPacket::UnitHit {
                            unit_type: 1,
                            unit_id: 9,
                            message: 6,
                            hit_class: 1,
                            life: 64,
                        }),
                    });
                    // Also test outbound send_packet injection (bypasses S2C hooks, keeps life=99).
                    let mut pkt_queue = Vec::new();
                    with_packet_injections(&mut pkt_queue, || {
                        let injected_msg = ServerMessage::Cast(CastPacket::UnitHit {
                            unit_type: 1,
                            unit_id: 77,
                            message: 6,
                            hit_class: 2,
                            life: 99,
                        });
                        let (_, bin) =
                            d2_gs::mod_packets::decode_s2c_frame_to_bin(&injected_msg.encode())
                                .unwrap();
                        d2_server::mods::enqueue_active_packet_injection(
                            ModNetTarget::Player(1),
                            0x0C,
                            &bin,
                        )
                        .unwrap();
                    });
                    for inj in pkt_queue {
                        let (_, raw) =
                            d2_gs::mod_packets::encode_s2c_bytes_from_bin(&inj.packet_bin).unwrap();
                        self.injected.entry(input.peer).or_default().push(raw);
                    }
                }
            }
            Ok(replies)
        }
        fn take_injected_packets(&mut self, peer: Peer) -> Vec<Vec<u8>> {
            self.injected.remove(&peer).unwrap_or_default()
        }
    }

    let profile = Profile::new(95032, ALL_CAPABILITIES);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = StopHandle::default();
    let server_stop = stop.clone();

    let server_thread = std::thread::spawn(move || {
        let mut app = PacketApp {
            profile,
            observed: observed_ref,
            injected: std::collections::BTreeMap::new(),
        };
        multi_peer::run_open(
            listener,
            Compression::Huffman,
            &[PeerIdentity(1)],
            &mut app,
            &server_stop,
        )
    });

    let mut tcp = TcpStream::connect(addr).unwrap();
    tcp.set_nodelay(true).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let _ = d2r::negotiate_client_with_mods(
        &mut tcp,
        profile,
        &[ClientModEntry {
            mod_id: "pkt-filter".into(),
            version: "1.0.0".into(),
        }],
    )
    .unwrap();

    let mut stream = Inbound::new(tcp);
    let mut greeting = [0u8; 2];
    stream.read_exact(&mut greeting).unwrap();
    stream.apply_compression_info(&greeting, &mut Vec::new());

    let read_next_s2c = |s: &mut Inbound<TcpStream>| -> Vec<u8> {
        let mut buf = Vec::new();
        loop {
            let mut b = [0u8; 1];
            s.read_exact(&mut b).unwrap();
            buf.push(b[0]);
            if matches!(
                d2_gs::d2gs_messages::s2c_frame_len(&buf),
                d2_gs::d2gs_messages::FrameLen::Complete(n) if n == buf.len()
            ) {
                return buf;
            }
        }
    };

    let join = c2s::JoinGame {
        token: 0,
        game_id: 1,
        client_name: b"PktTester\0\0\0\0\0\0\0".to_vec(),
        ..Default::default()
    };
    stream.write_all(&ClientMessage::JoinGame(join).encode()).unwrap();
    loop {
        if read_next_s2c(&mut stream)[0] == 0x02 {
            break;
        }
    }
    let upload = c2s::SaveUpload {
        save_size: 4,
        data: vec![1, 2, 3, 4],
        pad_trailer: 0,
    };
    stream.write_all(&ClientMessage::SaveUpload(upload).encode()).unwrap();
    stream.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode()).unwrap();
    stream.flush().unwrap();
    loop {
        if read_next_s2c(&mut stream)[0] == 0x04 {
            break;
        }
    }

    // Send C2S 0x03 Run (BLOCKED) followed by C2S 0x01 Walk(100, 200) (MUTATED to (333, 444)).
    stream
        .write_all(&ClientMessage::Move(MoveCommand::Run(Position { x: 10, y: 20 })).encode())
        .unwrap();
    stream
        .write_all(&ClientMessage::Move(MoveCommand::Walk(Position { x: 100, y: 200 })).encode())
        .unwrap();
    stream.flush().unwrap();

    // First S2C packet received MUST be the mutated 0x0C UnitHit (life=17) because 0x11 Overlay was BLOCKED!
    let first = ServerMessage::decode(&read_next_s2c(&mut stream)).unwrap();
    assert_eq!(
        first,
        ServerMessage::Cast(CastPacket::UnitHit {
            unit_type: 1,
            unit_id: 9,
            message: 6,
            hit_class: 1,
            life: 17,
        })
    );

    // Second S2C packet received MUST be the injected 0x0C UnitHit (unit_id=77, life=99)!
    let second = ServerMessage::decode(&read_next_s2c(&mut stream)).unwrap();
    assert_eq!(
        second,
        ServerMessage::Cast(CastPacket::UnitHit {
            unit_type: 1,
            unit_id: 77,
            message: 6,
            hit_class: 2,
            life: 99,
        })
    );

    drop(stream);
    stop.request_stop();
    server_thread.join().unwrap().unwrap();

    // Server observed ONLY the mutated Walk(333, 444); blocked Run never reached advance().
    let seen = observed_c2s.lock().unwrap();
    assert!(
        seen.iter()
            .all(|m| !matches!(m, ClientMessage::Move(MoveCommand::Run(_)))),
        "blocked C2S 0x03 Run leaked into advance: {seen:?}"
    );
    assert!(
        seen.contains(&ClientMessage::Move(MoveCommand::Walk(Position {
            x: 333,
            y: 444,
        }))),
        "mutated C2S 0x01 Walk not observed: {seen:?}"
    );
}

#[test]
fn bitstream_packet_hooks_decode_and_reencode_items_npc_and_states() {
    use d2_gs::d2gs_messages::{s2c, ServerMessage};
    use d2_gs::mod_packets::{
        self, DecodedItem, DecodedItemPosition, DecodedItemStat, DecodedQualityData,
        ModPacketTables,
    };
    use d2_gs::monsters::{
        AssignBits, AssignStop, AssignTables, MonsterClassId, SentStat, UniqueInfo,
    };
    use d2_gs::unit_states::{SendWidth, StateMessage, StateStat};
    use d2_mod::{ModManager, ModPlugin, OpcodeMask, PacketDirection, PacketVerdict, PluginMetadata};
    use d2_server::mods::{
        intercept_s2c_frame, set_mod_packet_tables, InterceptedPacket, ServerMods,
    };
    use d2_tables::{BaseColumns, SaveTables, StatColumns};

    struct MockPacketTables;
    impl SaveTables for MockPacketTables {
        fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
            match &code {
                b"cap " => Some(BaseColumns {
                    armor: true,
                    ..BaseColumns::default()
                }),
                _ => None,
            }
        }
        fn stat(&self, id: u16) -> Option<StatColumns> {
            Some(match id {
                0 => StatColumns {
                    save_bits: 8,
                    save_add: 32,
                    ..StatColumns::default()
                },
                31 => StatColumns {
                    save_bits: 11,
                    save_add: 10,
                    ..StatColumns::default()
                },
                72 | 73 => StatColumns {
                    save_bits: 8,
                    ..StatColumns::default()
                },
                194 => StatColumns {
                    save_bits: 4,
                    ..StatColumns::default()
                },
                _ => return None,
            })
        }
    }
    impl AssignTables for MockPacketTables {
        fn comp_info(&self, _class: MonsterClassId, _component: usize) -> Option<u32> {
            Some(4)
        }
        fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
            (stat == 67).then_some((0, 7))
        }
    }
    impl ModPacketTables for MockPacketTables {
        fn item_tables(&self) -> Option<&dyn SaveTables> {
            Some(self)
        }
        fn assign_tables(&self) -> Option<&dyn AssignTables> {
            Some(self)
        }
        fn state_stat_width(&self, stat: u16) -> Option<SendWidth> {
            (stat == 39).then_some(SendWidth {
                bits: 8,
                param_bits: 0,
                signed: true,
            })
        }
    }

    struct BitstreamMutator(PluginMetadata);
    impl ModPlugin for BitstreamMutator {
        fn metadata(&self) -> PluginMetadata {
            self.0.clone()
        }
        fn on_enable(&mut self, _ctx: &mut ModContext) -> d2_mod::ModResult<()> {
            Ok(())
        }
        fn subscribed_s2c_opcodes(&self) -> OpcodeMask {
            OpcodeMask::from_opcodes(&[0x9C, 0xAC, 0xA8])
        }
        fn on_packet(
            &mut self,
            _ctx: &mut ModContext,
            dir: PacketDirection,
            _peer_id: u32,
            opcode: u8,
            packet_bin: &mut Vec<u8>,
        ) -> d2_mod::ModResult<PacketVerdict> {
            use d2_gs::mod_packets::binary::{
                deserialize_from_reader, read_decoded_assign, read_decoded_item,
                read_decoded_state_stats, serialize_into, write_decoded_assign, write_decoded_item,
                write_decoded_state_stats, BinReader, BinWriter, DIR_S2C, MOD_BIN_ABI_VERSION,
            };
            if dir != PacketDirection::S2C {
                return Ok(PacketVerdict::Allow);
            }
            match opcode {
                0x9C => {
                    let mut r = BinReader::new(&packet_bin[3..]);
                    let pkt: s2c::ItemWorld = deserialize_from_reader(&mut r).unwrap();
                    let mut item = r.read_opt(read_decoded_item).unwrap().unwrap();
                    r.finish().unwrap();
                    assert_eq!(item.code.as_deref(), Some("cap"));
                    assert_eq!(item.defense, Some(15));
                    item.defense = Some(77);
                    item.stats[0].value = 25;
                    let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0x9C];
                    serialize_into(&pkt, &mut out).unwrap();
                    let mut w = BinWriter::new();
                    w.write_opt(&Some(item), write_decoded_item).unwrap();
                    out.extend_from_slice(w.as_slice());
                    *packet_bin = out;
                    Ok(PacketVerdict::Modify)
                }
                0xAC => {
                    let mut r = BinReader::new(&packet_bin[3..]);
                    let pkt: s2c::AssignNpc = deserialize_from_reader(&mut r).unwrap();
                    let mut assign = r.read_opt(read_decoded_assign).unwrap().unwrap();
                    r.finish().unwrap();
                    assert_eq!(assign.unique.as_ref().unwrap().umods, vec![5]);
                    assign.unique.as_mut().unwrap().umods.push(17);
                    let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0xAC];
                    serialize_into(&pkt, &mut out).unwrap();
                    let mut w = BinWriter::new();
                    w.write_opt(&Some(assign), write_decoded_assign).unwrap();
                    out.extend_from_slice(w.as_slice());
                    *packet_bin = out;
                    Ok(PacketVerdict::Modify)
                }
                0xA8 => {
                    let mut r = BinReader::new(&packet_bin[3..]);
                    let pkt: s2c::SetState = deserialize_from_reader(&mut r).unwrap();
                    let mut stats = r.read_opt(read_decoded_state_stats).unwrap().unwrap();
                    r.finish().unwrap();
                    assert_eq!(stats[0].value, -10);
                    stats[0].value = 50;
                    let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0xA8];
                    serialize_into(&pkt, &mut out).unwrap();
                    let mut w = BinWriter::new();
                    w.write_opt(&Some(stats), |w, l| write_decoded_state_stats(w, l))
                        .unwrap();
                    out.extend_from_slice(w.as_slice());
                    *packet_bin = out;
                    Ok(PacketVerdict::Modify)
                }
                _ => Ok(PacketVerdict::Allow),
            }
        }
    }

    let hooks = Arc::clone(d2_mod::global_hooks());
    let mut manager = ModManager::new(hooks);
    let meta = PluginMetadata::new("bitstream-mutator", "Bitstream Mutator", "1.0.0");
    manager
        .register_plugin(Box::new(BitstreamMutator(meta)))
        .unwrap();
    manager.enable_all().unwrap();
    let _guard = ServerMods::from_enabled_manager(manager).unwrap();
    let tables = Arc::new(MockPacketTables);
    set_mod_packet_tables(Some(Arc::clone(&tables) as Arc<dyn ModPacketTables>));

    // 1. 0x9C ItemWorld
    let item = DecodedItem {
        id: 1001,
        action: 0,
        code: Some("cap".into()),
        flags: 0x10 | 0x800,
        format: 101,
        mode: 3,
        position: DecodedItemPosition::Ground { x: 5010, y: 5020 },
        n_socketed: Some(0),
        ilvl: Some(42),
        quality: Some(4),
        gfx: None,
        auto_affix: None,
        quality_data: Some(DecodedQualityData::Magic {
            prefix: Some(10),
            suffix: Some(20),
        }),
        runeword: None,
        ear: None,
        personal_name: None,
        defense: Some(15),
        durability: Some(12),
        max_durability: Some(12),
        quantity: None,
        gold: None,
        quest_difficulty: None,
        sockets: Some(2),
        set_mask: None,
        stats: vec![DecodedItemStat {
            id: 0,
            param: 0,
            value: 5,
        }],
        set_stats: Vec::new(),
        runeword_stats: Vec::new(),
    };
    let raw_9c = ServerMessage::ItemWorld(s2c::ItemWorld {
        action: 0,
        component: 1,
        item_id: 1001,
        bits: mod_packets::encode_item_bits(&item, tables.as_ref()).unwrap(),
    })
    .encode();
    let InterceptedPacket::Modify(mod_9c) = intercept_s2c_frame(1, &raw_9c) else {
        panic!("expected Modify for 0x9C");
    };
    let (_, bin_9c) =
        mod_packets::decode_s2c_frame_to_bin_with_tables(&mod_9c, Some(tables.as_ref())).unwrap();
    let mut r_9c = mod_packets::BinReader::new(&bin_9c[3..]);
    let _: s2c::ItemWorld = mod_packets::binary::deserialize_from_reader(&mut r_9c).unwrap();
    let out_9c = r_9c.read_opt(mod_packets::binary::read_decoded_item).unwrap().unwrap();
    assert_eq!(out_9c.defense, Some(77));
    assert_eq!(out_9c.stats[0].value, 25);

    // 2. 0xAC AssignNpc
    let assign = AssignBits {
        mode: 1,
        components: Some([1; 16]),
        unique: Some(UniqueInfo {
            unique: true,
            umods: vec![5],
            name_seed: 99,
            ..UniqueInfo::default()
        }),
        stored_owner: None,
        stats: vec![SentStat {
            stat: 67,
            param: 0,
            value: 10,
        }],
        padding_bits: 0,
        stop: AssignStop::Complete,
    };
    let raw_ac = ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: 88,
        class_id: 1,
        x: 5000,
        y: 5000,
        life: 128,
        bits: d2_gs::monsters::encode_assign_bits(MonsterClassId(1), &assign, Some(tables.as_ref()))
            .unwrap(),
    })
    .encode();
    let InterceptedPacket::Modify(mod_ac) = intercept_s2c_frame(1, &raw_ac) else {
        panic!("expected Modify for 0xAC");
    };
    let (_, bin_ac) =
        mod_packets::decode_s2c_frame_to_bin_with_tables(&mod_ac, Some(tables.as_ref())).unwrap();
    let mut r_ac = mod_packets::BinReader::new(&bin_ac[3..]);
    let _: s2c::AssignNpc = mod_packets::binary::deserialize_from_reader(&mut r_ac).unwrap();
    let out_ac = r_ac.read_opt(mod_packets::binary::read_decoded_assign).unwrap().unwrap();
    assert_eq!(out_ac.unique.unwrap().umods, vec![5, 17]);

    // 3. 0xA8 SetState
    let raw_a8 = StateMessage::Set {
        unit_type: 0,
        unit_id: 1,
        state: 10,
        stats: vec![StateStat {
            stat: 39,
            param: 0,
            value: -10,
        }],
    }
    .to_server_message(|id| tables.state_stat_width(id))
    .unwrap()
    .encode();
    let InterceptedPacket::Modify(mod_a8) = intercept_s2c_frame(1, &raw_a8) else {
        panic!("expected Modify for 0xA8");
    };
    let (_, bin_a8) =
        mod_packets::decode_s2c_frame_to_bin_with_tables(&mod_a8, Some(tables.as_ref())).unwrap();
    let mut r_a8 = mod_packets::BinReader::new(&bin_a8[3..]);
    let _: s2c::SetState = mod_packets::binary::deserialize_from_reader(&mut r_a8).unwrap();
    let out_a8 = r_a8
        .read_opt(mod_packets::binary::read_decoded_state_stats)
        .unwrap()
        .unwrap();
    assert_eq!(out_a8[0].value, 50);
}
