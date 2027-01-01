use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

use super::{
    HostClock, LiveWorld, STAT_EXPERIENCE, STAT_GOLD, STAT_HITPOINTS, STAT_LEVEL, STAT_MANA,
    STAT_MAXHP, STAT_MAXMANA, STAT_MAXSTAMINA, STAT_NEWSKILLS, STAT_STATPTS, Slot, Walker,
    live_party, live_trade, live_world_act, live_world_clone, live_world_cmds, live_world_npc,
    live_world_points,
};
use crate::{
    character::coordinate_movement::CoordinateMovement,
    data_source::DataRoot,
    egress::{
        frame::{Client, Game, STATE_IN_GAME},
        vitals::{PlayerVitals, regen_hp},
    },
    item::{
        ground::{Loot, LootData},
        tables::ItemTables,
    },
    monster::{
        ai::{UnitId, mode},
        damage::Damage,
        live::{
            SpawnSpec,
            ai_view::LiveRoom,
            combat::{self, ClassLevel, cstat},
            stat,
        },
        live_tests::kill_award_area,
        tables::flag,
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    npc::{CharStatsRow, NpcTables, SkillAllocRow},
    path::{DynamicPath, RoomGrid},
    quest::{Quests, real},
    seed::{Seed, streams::GameRng},
    unit_guids::UnitGuids,
};

const HOST_GUID: u32 = 1;
const GUEST_GUID: u32 = 2;
const HOST_PEER: Peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
const GUEST_PEER: Peer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
const STAT_STRENGTH: u32 = 0;
const STAT_ENERGY: u32 = 1;
const STAT_DEXTERITY: u32 = 2;
const STAT_VITALITY: u32 = 3;
const STATE_POISON: u32 = 2;
const STATE_BURNING: u32 = 115;

fn chat_packet(msg: &str) -> Vec<u8> {
    let mut pkt = vec![0x15, 0x01, 0x00];
    pkt.extend_from_slice(msg.as_bytes());
    pkt.push(0);
    pkt.push(0);
    pkt
}

fn synthetic_world() -> LiveWorld {
    let mut area = kill_award_area();
    area.st.map.rooms.clear();
    area.st.map.add_room(RoomGrid::new(0, 0, 32, 32, false));
    area.st.map.add_room(RoomGrid::new(90, 90, 32, 32, false));
    area.st.map.add_room(RoomGrid::new(150, 150, 32, 32, false));
    area.st.map.room_acts = vec![0, 0, 0];
    area.st.ai.rooms.insert(
        1,
        LiveRoom { rect: [90, 90, 32, 32], near: vec![1], seed: Seed::from_words(1, 2), town: false, los_draw: false, level: 2, populated: true },
    );
    area.st.ai.rooms.insert(
        2,
        LiveRoom { rect: [150, 150, 32, 32], near: vec![2], seed: Seed::from_words(1, 2), town: false, los_draw: false, level: 3, populated: true },
    );

    let mut combat_rules = combat::CombatRules::default();
    combat_rules.classes.push(ClassLevel {
        minimum_casting_delay: 0,
        life_per_level: 2,
        mana_per_level: 2,
        stamina_per_level: 1,
        stat_per_level: 5,
        skills_per_level: 1,
        block_factor: 0,
        walk_velocity: 6,
        run_velocity: 9,
    });
    area.st.combat.rules = Some(combat_rules);

    let loot_data = Arc::new(LootData::new(ItemTables::synthetic(Vec::new(), Vec::new(), Vec::new())));
    area.st.loot = Some(Loot::new(loot_data, 1));
    let mut quests = Quests::new(1, true, 0);
    quests.acts_loaded[0] = true;
    area.set_quests(quests);

    let mut game = Game::default();
    let mut slots = Vec::new();
    for (idx, (peer, guid, name)) in [
        (HOST_PEER, HOST_GUID, b"HostHero".as_slice()),
        (GUEST_PEER, GUEST_GUID, b"GuestHero".as_slice()),
    ]
    .into_iter()
    .enumerate()
    {
        let mut vitals = PlayerVitals {
            hitpoints: 100 << 8,
            max_life: 100 << 8,
            mana: 60 << 8,
            max_mana: 60 << 8,
            stamina: 80 << 8,
            max_stamina: 80 << 8,
            experience: 1000,
            position: (100 + 3 * idx as u32, 100),
            ..PlayerVitals::default()
        };
        vitals.last_sent_hp_pct = 0x80;
        let client = Client {
            client_no: (idx + 1) as i32,
            connection_state: STATE_IN_GAME,
            unit: Some(vitals),
            guid,
            class: 0,
            char_name: name.to_vec(),
            level: 2,
            room: Some(1),
            adjacent_rooms: vec![1],
            ..Client::default()
        };
        game.clients.push(client);
        let unit = &mut area.st.units[idx];
        unit.guid = guid;
        unit.client = Some(idx);
        unit.class = 0;
        unit.room = Some(1);
        unit.set(STAT_LEVEL, 2);
        unit.set(STAT_EXPERIENCE, 1000);
        unit.set(STAT_STRENGTH, 20);
        unit.set(STAT_ENERGY, 15);
        unit.set(STAT_DEXTERITY, 25);
        unit.set(STAT_VITALITY, 20);
        unit.set(STAT_STATPTS, 0);
        unit.set(STAT_NEWSKILLS, 0);
        unit.set(STAT_HITPOINTS, 100 << 8);
        unit.set(STAT_MAXHP, 100 << 8);
        unit.set(STAT_MANA, 60 << 8);
        unit.set(STAT_MAXMANA, 60 << 8);
        unit.set(cstat::STAMINA, 80 << 8);
        unit.set(STAT_MAXSTAMINA, 80 << 8);

        let path = DynamicPath::new_player(100 + 3 * idx as u16, 100, Some(1), 2);
        slots.push(Some(Slot {
            peer,
            pending_sale: None,
            terminal_save_taken: false,
            walker: Walker {
                path,
                moving: None,
                motion_link: 0,
                target: None,
                entity_target: None,
                warp_target: None,
                do_update: false,
                room_link: 0,
                strength: 20,
                dexterity: 25,
            },
            items_live: false,
            native_items: false,
            stash_source: None,
            corpse_live: false,
            hotkeys: live_world_cmds::LiveHotkeys::default(),
            cutscene_pending: false,
            skills_dirty: false,
            progression: 0,
            died: false,
            coordinate_movement: CoordinateMovement::default(),
        }));
    }

    let mut npc_tables = NpcTables::default();
    npc_tables.char_stats.push(CharStatsRow {
        str_base: 20,
        dex_base: 25,
        int_base: 15,
        vit_base: 20,
        life_per_vitality: 3,
        stamina_per_vitality: 1,
        mana_per_magic: 2,
        mana_regen: 1,
    });
    npc_tables.skill_alloc.resize(10, SkillAllocRow { charclass: -1, ..SkillAllocRow::default() });
    npc_tables.skill_alloc[6] = SkillAllocRow {
        charclass: 0,
        in_game: true,
        passivestate: -1,
        maxlvl: 20,
        skpoints: -1,
        reqlevel: 1,
        reqstr: 0,
        reqdex: 0,
        reqint: 0,
        reqvit: 0,
        reqskill: [-1; 3],
    };

    let rng = GameRng::create(1, &mut HostClock);
    let guids = UnitGuids::starting_at(|t| rng.guid_counter(t));

    let mut world = LiveWorld {
        acts: [None, None, None, None, None],
        client_acts: vec![0, 0],
        waypoints: vec![[0; 8], [0; 8]],
        portal_flags: vec![0, 0],
        shared_guids: guids,
        area,
        game,
        rng,
        slots,
        tohit_factors: vec![0],
        death_saves: Vec::new(),
        disconnects: Vec::new(),
        departed: BTreeMap::new(),
        difficulty: 0,
        terror: None,
        trade: live_trade::new_trade(),
        party: live_party::PartyControl::default(),
        npc: live_world_npc::NpcHost::new(Some(Arc::new(npc_tables))),
        data_root: DataRoot::legacy("."),
        expansion: true,
        sync_warp: live_world_points::SyncWarpState::default(),
        save_file_requests: VecDeque::new(),
        leave_requested: false,
        act_builds: live_world_act::ActBuilds::default(),
        clone_trigger: live_world_clone::CloneTrigger::default(),
        pending_travel: Vec::new(),
        mod_outbox: Vec::new(),
        peer_mod_outbox: BTreeMap::new(),
        packet_injections: Vec::new(),
        peer_injected_packets: BTreeMap::new(),
        dev_chat_enabled: false,
        host_seat: None,
    };
    world.bind_host_seat(HOST_GUID);
    world.bind_host_seat(GUEST_GUID);
    assert_eq!(world.host_seat(), Some(HOST_GUID));
    world
}

fn drain_packets(world: &mut LiveWorld, peer: Peer) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for node in world.flush(peer, false) {
        let mut rest = node.as_slice();
        while !rest.is_empty() {
            let FrameLen::Complete(n) = s2c_frame_len(rest) else {
                panic!("incomplete S2C frame: {rest:02x?}");
            };
            out.push(rest[..n].to_vec());
            rest = &rest[n..];
        }
    }
    out
}

fn system_chats(packets: &[Vec<u8>]) -> Vec<String> {
    packets
        .iter()
        .filter_map(|pkt| match ServerMessage::decode(pkt).ok()? {
            ServerMessage::Chat(c) if c.chat_type == 0x04 => String::from_utf8(c.message).ok(),
            _ => None,
        })
        .collect()
}

#[test]
fn dev_chat_commands_require_enabled_gate_and_host_seat() {
    let mut world = synthetic_world();

    // Disabled by default: host is refused and no game state mutates.
    world.apply(HOST_PEER, &chat_packet("/god"));
    assert!(!world.player_god_mode(HOST_PEER));
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Dev commands are disabled."]);
    assert!(drain_packets(&mut world, GUEST_PEER).is_empty());

    world.apply(HOST_PEER, &chat_packet("/gold 500"));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, 0);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Dev commands are disabled."]);

    // Normal chat and /players still work untouched while dev commands are disabled.
    world.apply(HOST_PEER, &chat_packet("hello world"));
    let host_pkts = drain_packets(&mut world, HOST_PEER);
    let guest_pkts = drain_packets(&mut world, GUEST_PEER);
    assert!(host_pkts.iter().any(|p| p[0] == 0x26 && p[1] == 0x01));
    assert!(guest_pkts.iter().any(|p| p[0] == 0x26 && p[1] == 0x01));

    world.apply(HOST_PEER, &chat_packet("/players 4"));
    assert_eq!(world.difficulty_scaling(), (Some(4), 4));
    let _ = drain_packets(&mut world, HOST_PEER);
    let _ = drain_packets(&mut world, GUEST_PEER);

    // Enabled gate: non-host guest is refused; host is allowed.
    world.set_dev_chat_enabled(true);
    world.apply(GUEST_PEER, &chat_packet("/god"));
    assert!(!world.player_god_mode(GUEST_PEER));
    assert_eq!(
        system_chats(&drain_packets(&mut world, GUEST_PEER)),
        vec!["Only the session host may use dev commands."]
    );
    assert!(drain_packets(&mut world, HOST_PEER).is_empty());

    world.apply(HOST_PEER, &chat_packet("/devhelp"));
    assert_eq!(
        system_chats(&drain_packets(&mut world, HOST_PEER)),
        vec!["Dev commands: /god, /gold [amount], /heal, /level <n>, /respec, /killall"]
    );
    world.apply(HOST_PEER, &chat_packet("/debug"));
    assert_eq!(
        system_chats(&drain_packets(&mut world, HOST_PEER)),
        vec!["Dev commands: /god, /gold [amount], /heal, /level <n>, /respec, /killall"]
    );

    world.apply(HOST_PEER, &chat_packet("/god on"));
    assert!(world.player_god_mode(HOST_PEER));
    world.set_dev_chat_enabled(false);
    assert!(!world.player_god_mode(HOST_PEER));
    assert!(!world.game.clients[0].unit.as_ref().unwrap().god_mode);
}

#[test]
fn dev_god_toggles_and_blocks_all_incoming_damage_until_disabled() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    // Injure host before turning god mode ON to verify immediate full refill.
    world.area.st.units[0].set(STAT_HITPOINTS, 20 << 8);
    world.area.st.units[0].set(STAT_MANA, 5 << 8);
    world.area.st.units[0].set(cstat::STAMINA, 10 << 8);
    world.apply(HOST_PEER, &chat_packet("/god"));
    assert!(world.player_god_mode(HOST_PEER));
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 100 << 8);
    assert_eq!(world.area.st.units[0].stat(STAT_MANA), 60 << 8);
    assert_eq!(world.area.st.units[0].stat(cstat::STAMINA), 80 << 8);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["God mode ON"]);

    // Lethal melee/spell damage via apply_damage_to_unit deals 0 damage.
    let mut melee = Damage { phys: 500 << 8, dmg_total: 500 << 8, result_flags: 1, ..Damage::default() };
    world.area.with_game_ctx(Some(&mut world.game), |ctx| {
        ctx.apply_damage_to_target(2, 0, &mut melee);
    });
    assert_eq!(melee.dmg_total, 0);
    assert_eq!(melee.result_flags & 3, 0);
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 100 << 8);

    // Lethal trap/barrel counterattack deals 0 damage.
    let mut trap = Damage { fire: 500 << 8, dmg_total: 500 << 8, result_flags: 1, ..Damage::default() };
    world.area.with_game_ctx(Some(&mut world.game), |ctx| {
        ctx.apply_object_counter_attack(5, 0, &mut trap);
    });
    assert_eq!(trap.dmg_total, 0);
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 100 << 8);

    // Poison and burning cannot attach, and negative player regen cannot reduce HP.
    world.area.with_ctx(|ctx| {
        ctx.apply_poison(Some(2), 50, 100, 0);
        ctx.apply_burning(2, 50, 100, 0);
    });
    assert!(!world.area.st.units[0].state(STATE_POISON));
    assert!(!world.area.st.units[0].state(STATE_BURNING));
    let vitals = world.game.clients[0].unit.as_mut().unwrap();
    vitals.hpregen = -(20 << 8);
    assert!(vitals.god_mode);
    let _ = regen_hp(vitals);
    assert_eq!(vitals.hitpoints, 100 << 8);

    // Toggle OFF via /godmode alias: normal damage resumes.
    world.apply(HOST_PEER, &chat_packet("/godmode"));
    assert!(!world.player_god_mode(HOST_PEER));
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["God mode OFF"]);

    let mut hit = Damage { phys: 10 << 8, dmg_total: 10 << 8, result_flags: 1, ..Damage::default() };
    world.area.with_game_ctx(Some(&mut world.game), |ctx| {
        ctx.apply_damage_to_target(2, 0, &mut hit);
    });
    assert!(
        world.area.st.units[0].stat(STAT_HITPOINTS) < (100 << 8),
        "damage must resume once god mode is OFF"
    );
}

#[test]
fn dev_gold_adds_clamps_and_emits_wide_stat_sync() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    // Level 2 carry cap = 20_000. Adding 500 emits 0x1E (u16 wide stat for values 255..=65534).
    world.apply(HOST_PEER, &chat_packet("/gold 500"));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, 500);
    assert_eq!(world.game.clients[0].unit.unwrap().gold, 500);
    let pkts = drain_packets(&mut world, HOST_PEER);
    assert!(
        pkts.iter().any(|p| p == &[0x1E, STAT_GOLD as u8, 0xF4, 0x01]),
        "expected 0x1E gold stat packet, got {pkts:02x?}"
    );
    assert_eq!(system_chats(&pkts), vec!["Gold: 500."]);

    // Adding past cap clamps cleanly to 20_000 and emits updated 0x1E.
    world.apply(HOST_PEER, &chat_packet("/gold 50000"));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, 20_000);
    let pkts = drain_packets(&mut world, HOST_PEER);
    let expected_cap = 20_000u16.to_le_bytes();
    assert!(
        pkts.iter().any(|p| p == &[0x1E, STAT_GOLD as u8, expected_cap[0], expected_cap[1]]),
        "expected clamped 0x1E gold packet, got {pkts:02x?}"
    );
    assert_eq!(system_chats(&pkts), vec!["Gold: 20000 (clamped to cap 20000)."]);

    // Invalid arg refused without modifying gold.
    world.apply(HOST_PEER, &chat_packet("/gold nope"));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, 20_000);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Usage: /gold [amount]"]);

    // Omitted arg fills to level cap.
    world.area.st.loot.as_mut().unwrap().inventory(0).gold = 100;
    world.apply(HOST_PEER, &chat_packet("/gold"));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).gold, 20_000);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Gold set to 20000 (max 20000)."]);
}

#[test]
fn dev_heal_restores_vitals_and_cures_harmful_states() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    world.area.st.units[0].set(STAT_HITPOINTS, 15 << 8);
    world.area.st.units[0].set(STAT_MANA, 3 << 8);
    world.area.st.units[0].set(cstat::STAMINA, 5 << 8);
    world.area.with_ctx(|ctx| {
        ctx.apply_poison(Some(2), 25, 100, 0);
        ctx.apply_burning(2, 25, 100, 0);
    });
    assert!(world.area.st.units[0].state(STATE_POISON));
    assert!(world.area.st.units[0].state(STATE_BURNING));

    world.apply(HOST_PEER, &chat_packet("/heal"));
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 100 << 8);
    assert_eq!(world.area.st.units[0].stat(STAT_MANA), 60 << 8);
    assert_eq!(world.area.st.units[0].stat(cstat::STAMINA), 80 << 8);
    assert!(!world.area.st.units[0].state(STATE_POISON));
    assert!(!world.area.st.units[0].state(STATE_BURNING));
    let vitals = world.game.clients[0].unit.unwrap();
    assert_eq!((vitals.hitpoints, vitals.mana, vitals.stamina), (100 << 8, 60 << 8, 80 << 8));
    let pkts = drain_packets(&mut world, HOST_PEER);
    assert!(pkts.iter().any(|p| matches!(p[0], 0x1D..=0x1F) && p[1] == STAT_HITPOINTS as u8));
    assert!(pkts.iter().any(|p| matches!(p[0], 0x1D..=0x1F) && p[1] == STAT_MANA as u8));
    assert!(pkts.iter().any(|p| matches!(p[0], 0x1D..=0x1F) && p[1] == cstat::STAMINA as u8));
    assert_eq!(system_chats(&pkts), vec!["Full heal."]);
}

#[test]
fn dev_level_raises_level_and_rejects_invalid_args() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    // Out-of-range and non-increasing levels are rejected cleanly.
    world.apply(HOST_PEER, &chat_packet("/level 0"));
    assert_eq!(world.area.st.units[0].stat(STAT_LEVEL), 2);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Level must be between 1 and 4."]);

    world.apply(HOST_PEER, &chat_packet("/level 99"));
    assert_eq!(world.area.st.units[0].stat(STAT_LEVEL), 2);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Level must be between 1 and 4."]);

    world.apply(HOST_PEER, &chat_packet("/level 2"));
    assert_eq!(world.area.st.units[0].stat(STAT_LEVEL), 2);
    assert_eq!(
        system_chats(&drain_packets(&mut world, HOST_PEER)),
        vec!["Character is already level 2; target must be higher."]
    );

    world.apply(HOST_PEER, &chat_packet("/level bad"));
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Usage: /level <n>"]);

    // Valid target raises cleanly to level 4 and awards stat/skill points.
    world.apply(HOST_PEER, &chat_packet("/level 4"));
    assert_eq!(world.area.st.units[0].stat(STAT_LEVEL), 4);
    assert_eq!(world.game.clients[0].level, 4);
    assert_eq!(world.area.st.units[0].stat(STAT_STATPTS), 10);
    assert_eq!(world.area.st.units[0].stat(STAT_NEWSKILLS), 2);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Level set to 4."]);
}

#[test]
fn dev_respec_refunds_stats_and_skills_without_quest_reward() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    // Invest attributes and a class skill with Den of Evil / Akara respec quest completely untouched.
    world.area.st.units[0].set(STAT_STRENGTH, 30);
    world.area.st.units[0].set(STAT_DEXTERITY, 30);
    world.area.st.units[0].set(STAT_ENERGY, 20);
    world.area.st.units[0].set(STAT_VITALITY, 25);
    world.area.st.units[0].set(STAT_STATPTS, 0);
    world.area.st.units[0].set(STAT_NEWSKILLS, 0);
    world.area.st.combat.skill_levels.entry(0).or_default().insert(6, 4);

    let quest_word_before = world.area.quests().and_then(|q| q.players.first()).map(|p| p.record[usize::from(real::RESPEC)]);

    world.apply(HOST_PEER, &chat_packet("/respec"));
    assert_eq!(world.area.st.units[0].stat(STAT_STRENGTH), 20);
    assert_eq!(world.area.st.units[0].stat(STAT_DEXTERITY), 25);
    assert_eq!(world.area.st.units[0].stat(STAT_ENERGY), 15);
    assert_eq!(world.area.st.units[0].stat(STAT_VITALITY), 20);
    assert_eq!(world.area.st.units[0].stat(STAT_STATPTS), 25);
    assert_eq!(world.area.st.units[0].stat(STAT_NEWSKILLS), 4);
    assert_eq!(
        world.area.st.combat.skill_levels.get(&0).and_then(|m| m.get(&6)).copied().unwrap_or(0),
        0
    );
    let quest_word_after = world.area.quests().and_then(|q| q.players.first()).map(|p| p.record[usize::from(real::RESPEC)]);
    assert_eq!(quest_word_after, quest_word_before, "respec command must not touch Akara quest reward");
    assert_eq!(
        system_chats(&drain_packets(&mut world, HOST_PEER)),
        vec!["Character stats and skills reset."]
    );
}

#[test]
fn dev_killall_kills_hostiles_in_level_and_spares_npcs_pets_tokens_and_other_levels() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    // Base zombie class is index 0 (KILLABLE, align 0). Add synthetic classes for NPC, pet, and controller token.
    let set_flag = |flags: &mut [u8; 4], bit: usize, on: bool| {
        if on {
            flags[bit >> 3] |= 1 << (bit & 7);
        } else {
            flags[bit >> 3] &= !(1 << (bit & 7));
        }
    };

    let base_rules = world.area.st.rules.clone();
    let hostile_class = base_rules.class.id;
    let npc_class = hostile_class + 1;
    let token_class = hostile_class + 2;
    let pet_class = hostile_class + 3;

    let mut npc_rules = base_rules.clone();
    npc_rules.class.id = npc_class;
    set_flag(&mut npc_rules.class.flags, flag::NPC, true);
    set_flag(&mut npc_rules.class.flags, flag::IN_TOWN, true);
    set_flag(&mut npc_rules.class.flags, flag::KILLABLE, false);
    npc_rules.class.align = 2;

    let mut token_rules = base_rules.clone();
    token_rules.class.id = token_class;
    set_flag(&mut token_rules.class.flags, flag::KILLABLE, false);
    token_rules.class.align = 0;

    let mut pet_rules = base_rules.clone();
    pet_rules.class.id = pet_class;
    pet_rules.class.align = 1;

    world.area.st.classes = vec![base_rules, npc_rules, token_rules, pet_rules];

    // Spawn a same-level hostile, town NPC, non-killable token, player pet, and other-level hostile.
    let spawn = |world: &mut LiveWorld, guid: u32, room: u32, class: i32| -> UnitId {
        let before = world.area.st.units.len();
        world.area.add_spawns(
            &world.game,
            &[SpawnSpec {
                guid,
                x: 108,
                y: 100,
                seed: (1, 2),
                room,
                class: Some(class),
                creation_level: None,
            }],
            2,
        );
        before as UnitId
    };
    let hostile_same_level = spawn(&mut world, 0x101, 1, hostile_class);
    let town_npc = spawn(&mut world, 0x102, 1, npc_class);
    let controller_token = spawn(&mut world, 0x103, 1, token_class);
    let player_pet = spawn(&mut world, 0x104, 1, pet_class);
    world.area.st.combat.summon.alignment.insert(player_pet, 1);
    let hostile_other_level = spawn(&mut world, 0x105, 2, hostile_class);

    // Original zombie (unit 2) + hostile_same_level = 2 killable hostiles in level 2.
    world.apply(HOST_PEER, &chat_packet("/killall"));
    assert_eq!(world.area.st.units[2].mode, mode::DEATH);
    assert_eq!(world.area.st.units[2].stat(stat::HITPOINTS), 0);
    assert_eq!(world.area.st.units[hostile_same_level as usize].mode, mode::DEATH);
    assert_eq!(world.area.st.units[hostile_same_level as usize].stat(stat::HITPOINTS), 0);

    // NPC, non-killable token, player pet, and monster in another level are untouched.
    assert_ne!(world.area.st.units[town_npc as usize].mode, mode::DEATH);
    assert_ne!(world.area.st.units[controller_token as usize].mode, mode::DEATH);
    assert_ne!(world.area.st.units[player_pet as usize].mode, mode::DEATH);
    assert_ne!(world.area.st.units[hostile_other_level as usize].mode, mode::DEATH);
    assert_eq!(system_chats(&drain_packets(&mut world, HOST_PEER)), vec!["Killed 2 monsters."]);
}

#[test]
fn dev_heal_and_god_preserve_dead_state_and_clear_knockback() {
    let mut world = synthetic_world();
    world.set_dev_chat_enabled(true);

    // Put host in DEAD mode with 0 HP and dead vitals flag.
    world.area.st.units[0].mode = super::pmode::DEAD;
    world.area.st.units[0].set(STAT_HITPOINTS, 0);
    if let Some(vitals) = world.game.clients[0].unit.as_mut() {
        vitals.hitpoints = 0;
        vitals.dead = true;
    }

    // /heal refuses while dead and leaves HP/vitals/mode untouched.
    world.apply(HOST_PEER, &chat_packet("/heal"));
    assert_eq!(world.area.st.units[0].mode, super::pmode::DEAD);
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 0);
    assert_eq!(world.game.clients[0].unit.as_ref().unwrap().hitpoints, 0);
    assert!(world.game.clients[0].unit.as_ref().unwrap().dead);
    let heal_pkts = drain_packets(&mut world, HOST_PEER);
    assert_eq!(system_chats(&heal_pkts), vec!["Cannot heal while dead."]);
    assert!(
        !heal_pkts.iter().any(|p| matches!(p.first(), Some(0x1D..=0x1F))),
        "dead /heal must not send SetAttribute HP/mana/stamina packets"
    );

    // /god on while dead enables god_mode for after respawn without restoring HP.
    world.apply(HOST_PEER, &chat_packet("/god on"));
    assert!(world.player_god_mode(HOST_PEER));
    assert_eq!(world.area.st.units[0].mode, super::pmode::DEAD);
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 0);
    assert_eq!(world.game.clients[0].unit.as_ref().unwrap().hitpoints, 0);
    let god_pkts = drain_packets(&mut world, HOST_PEER);
    assert_eq!(system_chats(&god_pkts), vec!["God mode ON"]);
    assert!(
        !god_pkts.iter().any(|p| matches!(p.first(), Some(0x1D..=0x1F))),
        "dead /god must not send SetAttribute HP/mana/stamina packets"
    );

    // Living god-mode player clears hit, lethal, hit-recovery, and knockback bits (0x0F).
    world.area.st.units[0].mode = super::pmode::NEUTRAL;
    world.area.st.units[0].set(STAT_HITPOINTS, 100 << 8);
    let mut damage = Damage {
        phys: 80 << 8,
        result_flags: 0x0F,
        ..Damage::default()
    };
    world.area.with_game_ctx(Some(&mut world.game), |ctx| {
        ctx.apply_damage_to_target(2, 0, &mut damage);
    });
    assert_eq!(damage.result_flags & 0x0F, 0);
    assert_eq!(damage.phys, 0);
    assert_eq!(world.area.st.units[0].stat(STAT_HITPOINTS), 100 << 8);
}

#[test]
#[ignore = "requires the DevTools mod directory in D2_SERVER_TEST_DEVTOOLS"]
fn world_commands_use_the_negotiated_wasm_channel() {
    use serde_json::{Value, json};
    let dir = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DEVTOOLS").unwrap());
    let install = |permitted: bool| {
        let mut manager = d2_mod::ModManager::new(Arc::new(d2_mod::HookRegistry::new()));
        manager.set_server_mode(true);
        let mut manifest = d2_mod::ModManifest::load_from_file(&dir.join("mod.toml")).unwrap();
        manifest.enabled = true;
        if !permitted {
            manifest.permissions.clear();
        }
        manager
            .register_manifest(manifest, Some(dir.clone()))
            .unwrap();
        manager.enable_all().unwrap();
        crate::mods::ServerMods::from_enabled_manager(manager).unwrap()
    };
    let mut world = synthetic_world();
    for slot in world.slots.iter_mut().flatten() {
        slot.native_items = true;
    }
    let send = |world: &mut LiveWorld, peer, op: Value| -> Value {
        let channel = crate::mods::channel_for_mod("devtools").unwrap();
        let id = 0xfe342109u32.to_le_bytes();
        let mut data = id.to_vec();
        data.extend(op.to_string().as_bytes());
        world.handle_mod_message(peer, channel, &data);
        let packets = world.take_mod_messages(peer);
        assert_eq!(packets.len(), 1, "{op}");
        let (actual, payload) = d2_gs::d2r::decode_mod_message(&packets[0]).unwrap();
        assert_eq!(actual, channel);
        assert_eq!(payload[..4], id);
        let reply: Value = serde_json::from_slice(&payload[4..]).unwrap();
        eprintln!("{} ok={} error={}", op["op"], reply["ok"], reply["error"]);
        reply
    };
    world.set_open_host(true);
    let disabled = install(false);
    assert_eq!(
        send(&mut world, HOST_PEER, json!({"op":"god"}))["ok"],
        false
    );
    assert!(!world.player_god_mode(HOST_PEER));
    drop(disabled);
    let _active = install(true);
    // A legacy seat cannot run a command or receive a mod-channel reply.
    world.slots[0].as_mut().unwrap().native_items = false;
    let channel = crate::mods::channel_for_mod("devtools").unwrap();
    world.handle_mod_message(HOST_PEER, channel, b"\x01\0\0\0{\"op\":\"god\"}");
    assert!(world.take_mod_messages(HOST_PEER).is_empty());
    assert!(!world.player_god_mode(HOST_PEER));
    world.slots[0].as_mut().unwrap().native_items = true;
    world.set_open_host(false);
    assert_eq!(
        send(&mut world, HOST_PEER, json!({"op":"god"}))["ok"],
        false
    );
    world.set_open_host(true);
    assert_eq!(
        send(&mut world, GUEST_PEER, json!({"op":"god"}))["ok"],
        false
    );
    assert!(!world.player_god_mode(HOST_PEER) && !world.player_god_mode(GUEST_PEER));
    let menu = send(&mut world, HOST_PEER, json!({"op":"commands"}));
    assert_eq!(menu["commands"].as_array().unwrap().len(), 14);
    for command in menu["commands"].as_array().unwrap() {
        assert_eq!(command["args"]["type"], "object");
    }
    for op in ["player", "warp", "monster", "spawn-monster", "spawn-corpse"] {
        let entry = menu["commands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["op"] == op)
            .unwrap();
        let description = entry["description"].as_str().unwrap();
        assert!(
            description.contains("life and max_life") && description.contains("256"),
            "{op}"
        );
    }
    // A fractional hit point must survive discovery and the reply without rounding.
    world.area.st.units[0].set(STAT_HITPOINTS, (38 << 8) + 153);
    let player = send(&mut world, HOST_PEER, json!({"op":"player"}));
    assert_eq!(player["life"], (38 << 8) + 153);
    assert_eq!(player["max_life"], 100 << 8);
    let mut run = |op| send(&mut world, HOST_PEER, op);
    assert_eq!(run(json!({"op":"god","name":"GuestHero"}))["ok"], false);
    assert_eq!(run(json!({"op":"god"}))["on"], true);
    assert_eq!(run(json!({"op":"gold","amount":7}))["gold"], 7);
    assert_eq!(run(json!({"op":"heal"}))["healed"], true);
    assert_eq!(run(json!({"op":"level","level":3}))["level"], 3);
    assert_eq!(run(json!({"op":"players","count":9}))["ok"], false);
    assert_eq!(run(json!({"op":"players","count":5}))["effective"], 5);
    assert_eq!(run(json!({"op":"players","count":"auto"}))["effective"], 2);
    assert_eq!(run(json!({"op":"player"}))["guid"], HOST_GUID);
    assert_eq!(run(json!({"op":"killall"}))["ok"], true);
    assert_eq!(run(json!({"op":"respec"}))["ok"], true);
    assert_eq!(
        run(json!({"op":"spawn-monster","class":99999}))["ok"],
        false
    );
    assert_eq!(run(json!({"op":"spawn-corpse","count":65}))["ok"], false);
    assert_eq!(run(json!({"op":"spawn-item","code":"?"}))["ok"], false);
    assert_eq!(run(json!({"op":"monster","guid":99999}))["ok"], false);
    assert_eq!(run(json!({"op":"warp","level":-1}))["ok"], false);
    assert_eq!(run(json!({"op":"unknown"}))["ok"], false);
    assert!(world.take_mod_messages(GUEST_PEER).is_empty());
}
