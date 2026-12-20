//! Regression tests for `S2C 0xAC` (`AddMonster`) `stored_owner`, Amazon Decoy (`28`) and
//! Valkyrie (`32`), Assassin Shadow Warrior (`268`) / Shadow Master (`279`), AOI observer reveals,
//! recast reliability under movement input, and clean combat/recast death transitions.

use super::*;

use std::collections::BTreeMap;

use d2_gs::monsters::{self as wire, AssignBits, AssignStop, MonsterPacket};

use super::summon_tests::{class_area, install_monstats, katars, no_arms, session, summon_classes, Step};
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::live::Damage;
use crate::monster::msg::{self, UmodBlock};

include!("../../../../tests/support/live_world_route.rs");

const CASTER: UnitId = 0;
const DECOY_CLASS: i32 = 356;
const VALKYRIE_CLASS: i32 = 357;
const SHADOW_WARRIOR_CLASS: i32 = 417;
const SHADOW_MASTER_CLASS: i32 = 418;
const STATE_VALKYRIE: u8 = 93;
const STATE_SKILLDELAY: u8 = 121;
const OVERLAY_DECOY: u16 = 0xAB;

fn decode_assign(packet: &[u8]) -> (u32, u16, AssignBits) {
    let Some((MonsterPacket::Assign(assign), _)) = wire::decode(packet).expect("valid 0xAC packet") else {
        panic!("expected 0xAC Assign packet, got opcode {:#04x}", packet[0]);
    };
    let bits = wire::decode_assign_bits(assign.class, &assign.bits, None);
    assert_eq!(bits.stop, AssignStop::Complete, "0xAC bitstream stopped early: {bits:?}");
    (assign.id.0, assign.class.0, bits)
}

fn split_frames(chunks: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    let raw: Vec<u8> = chunks.into_iter().flatten().collect();
    let mut rest = raw.as_slice();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(n) = s2c_frame_len(rest) else {
            panic!("incomplete S2C frame in stream: {:02x?}", &rest[..rest.len().min(16)]);
        };
        out.push(rest[..n].to_vec());
        rest = &rest[n..];
    }
    out
}

pub(super) fn take_packets(game: &mut crate::egress::frame::Game, client_idx: usize) -> Vec<Vec<u8>> {
    use crate::egress::flush::{self, GameType};
    let client = &mut game.clients[client_idx];
    let state = client.connection_state;
    let mut nodes = Vec::new();
    let mut send = |bytes: &[u8]| {
        nodes.push(bytes.to_vec());
        bytes.len().max(1)
    };
    flush::flush_client(&mut client.queue, GameType::Closed, false, state, &mut |_| {}, &mut send);
    split_frames(nodes)
}

fn has_0x69_action(stream: &[Vec<u8>], guid: u32, action: u8) -> bool {
    stream.iter().any(|p| p.len() >= 6 && p[0] == 0x69 && p[1..5] == guid.to_le_bytes() && p[5] == action)
}

fn has_0x7a_remove(stream: &[Vec<u8>], guid: u32) -> bool {
    stream.iter().any(|p| p.len() == 13 && p[0] == 0x7A && p[1] == 0 && p[9..13] == guid.to_le_bytes())
}

fn has_0x11_overlay(stream: &[Vec<u8>], guid: u32, overlay: u16) -> bool {
    stream
        .iter()
        .any(|p| p.len() >= 8 && p[0] == 0x11 && p[1] == 1 && p[2..6] == guid.to_le_bytes() && p[6..8] == overlay.to_le_bytes())
}

fn has_0xa9_state_end(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> bool {
    stream.iter().any(|p| p.len() >= 7 && p[0] == 0xA9 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && p[6] == state)
}

/// Round-trip owner bits with and without a modifier block. Presence adds a 31-bit GUID masked by
/// 0x8FFF_FFFF after the presence bit.
#[test]
fn add_monster_stored_owner_wire_round_trip() {
    let zero_comp = [0u8; 16];

    // Absent owner -> stored_owner: None.
    let plain = msg::add_monster_full(0x100, DECOY_CLASS as u16, 100, 100, 128, 1, &zero_comp, &zero_comp, None, None, None);
    let (id, cls, bits) = decode_assign(&plain);
    assert_eq!((id, cls, bits.stored_owner), (0x100, DECOY_CLASS as u16, None));

    // Ordinary player GUID -> preserved verbatim.
    let owned = msg::add_monster_full(0x101, VALKYRIE_CLASS as u16, 102, 104, 128, 1, &zero_comp, &zero_comp, None, Some(1), None);
    let (id, cls, bits) = decode_assign(&owned);
    assert_eq!((id, cls, bits.stored_owner), (0x101, VALKYRIE_CLASS as u16, Some(1)));

    // High bits in owner GUID: `& 0x8FFF_FFFF` written in 31 bits clears bits 28..31.
    let masked = msg::add_monster_full(0x102, SHADOW_MASTER_CLASS as u16, 105, 106, 128, 1, &zero_comp, &zero_comp, None, Some(0x9234_5678), None);
    let (_, _, bits) = decode_assign(&masked);
    assert_eq!(bits.stored_owner, Some(0x0234_5678));

    // Coexistence with UmodBlock (unique flags, umod list, name seed, no hireling owner).
    let umod = UmodBlock {
        monster_type: 8, // Unique
        boss_no: -1,
        umods: vec![5, 17],
        name_seed: 0x1234,
        ..Default::default()
    };
    let with_umod = msg::add_monster_full(0x103, DECOY_CLASS as u16, 110, 110, 128, 1, &zero_comp, &zero_comp, Some(&umod), Some(0x2A), None);
    let (_, _, bits) = decode_assign(&with_umod);
    assert_eq!(bits.stored_owner, Some(0x2A));
    let unique = bits.unique.expect("unique block present");
    assert!(unique.unique);
    assert_eq!(unique.umods, vec![5, 17]);
    assert_eq!(unique.name_seed, 0x1234);
}

/// Check owner GUIDs on spawn and late reveal. Decoys stay idle beside an attacker and replacement
/// removes each exactly once, even after its lifetime ends. Combat death clears the Valkyrie's
/// player node after the death and removal updates.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn decoy_valkyrie_and_shadows_stored_owner_ai_and_death() {
    let want_owner = Some(ARCHER_GUID & 0x0FFF_FFFF);

    // ---- Part 1: Amazon Decoy (initial spawn, AOI reveal, idle AI under attack, max 1, no stale 0x7A) ----
    let (mut area, zombies) = class_area(0, &[(28, 10), (32, 10)], 200, &[(103, 100)]);
    install_monstats(&mut area);
    for r in &summon_classes().rules {
        area.add_class(r.clone());
    }
    let zombie = zombies[0];
    // Enable melee attacks on the fixture zombie with AI 3.
    {
        let ai = area.st.units[zombie as usize].ai.as_mut().expect("zombie AI state");
        ai.stats.ai = 3;
        ai.ai.function = Some("ThinkZombie");
    }
    area.with_ctx(|ctx| ctx.reschedule_think(zombie));

    let mut caster_client = archer_client(0xFFFF, 0).client;
    caster_client.connection_state = crate::egress::frame::STATE_IN_GAME;
    caster_client.class = 0;
    caster_client.room = Some(1);
    caster_client.adjacent_rooms = vec![1];
    caster_client.unit.as_mut().unwrap().mana = 50_000 << 8;

    let mut obs_client = observer_client(0xFFFF).client;
    obs_client.connection_state = crate::egress::frame::STATE_IN_GAME;
    // Observer initially out of room 1 so we can test late-arriving AOI room reveal.
    obs_client.room = None;
    obs_client.adjacent_rooms = Vec::new();
    let mut game = crate::egress::frame::Game { clients: vec![caster_client, obs_client], ..Default::default() };

    let cast_amazon_skill = |area: &mut Area, game: &mut crate::egress::frame::Game, skill: i32, x: i32, y: i32| {
        area.st.combat.right_skill.insert(CASTER, skill);
        area.player_skill_at_hand(game, 0, false, x, y);
        let mut caster_pkts = Vec::new();
        let mut obs_pkts = Vec::new();
        for _ in 0..20 {
            area.game_loop(game).unwrap();
            caster_pkts.extend(take_packets(game, 0));
            obs_pkts.extend(take_packets(game, 1));
        }
        (caster_pkts, obs_pkts)
    };

    // Cast Decoy right next to the active Zombie.
    let (caster_pkts, _) = cast_amazon_skill(&mut area, &mut game, 28, 102, 100);
    let decoy1_assign = caster_pkts
        .iter()
        .filter(|p| p[0] == 0xAC)
        .map(|p| decode_assign(p))
        .find(|&(_, cls, _)| cls == DECOY_CLASS as u16)
        .expect("initial Decoy 0xAC packet");
    assert_eq!(decoy1_assign.2.stored_owner, want_owner, "initial Decoy 0xAC stored_owner");
    let decoy1_guid = decoy1_assign.0;
    assert!(has_0x11_overlay(&caster_pkts, decoy1_guid, OVERLAY_DECOY), "Decoy 0x11 overlay 0xAB missing on spawn");

    // Late-arriving observer enters room 1 AOI: must receive 0xAC with stored_owner.
    game.clients[1].room = Some(1);
    game.clients[1].adjacent_rooms = vec![1];
    area.reveal_room(&mut game, 1, 1);
    let obs_reveal = take_packets(&mut game, 1);
    let obs_decoy = obs_reveal
        .iter()
        .filter(|p| p[0] == 0xAC)
        .map(|p| decode_assign(p))
        .find(|&(g, cls, _)| g == decoy1_guid && cls == DECOY_CLASS as u16)
        .expect("observer AOI reveal Decoy 0xAC");
    assert_eq!(obs_decoy.2.stored_owner, want_owner, "observer AOI reveal Decoy 0xAC stored_owner");

    // Tick 120 frames next to the active attacking Zombie: Decoy must NEVER enter attack or skill mode.
    let decoy1_uid = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == decoy1_guid).unwrap();
    for _ in 0..120 {
        area.game_loop(&mut game).unwrap();
        let mode = area.st.units[decoy1_uid].mode;
        assert!(
            !matches!(mode, 4 | 5 | 10 | 11 | 12 | 13),
            "Decoy entered forbidden attack/skill mode {mode} at frame {}",
            game.frame
        );
        for p in take_packets(&mut game, 0) {
            if matches!(p[0], 0x69 | 0x6A | 0x6C) && p.len() >= 6 && p[1..5] == decoy1_guid.to_le_bytes() {
                if p[0] == 0x6A || p[0] == 0x6C {
                    panic!("Decoy emitted attack/skill packet {:02x?}", p);
                }
                assert!(!matches!(p[5], 4 | 5 | 10 | 11 | 12 | 13), "Decoy 0x69 action {}", p[5]);
            }
        }
        let _ = take_packets(&mut game, 1);
    }

    // Recast Decoy 3 more times: max 1 active, clean DEATH (8) -> DEAD (9), player_nodes cleaned.
    let mut prev_guid = decoy1_guid;
    let mut replaced_guids = Vec::new();
    for k in 0..3 {
        let (mut c_pkts, mut o_pkts) = cast_amazon_skill(&mut area, &mut game, 28, 102 + k, 102);
        // Advance 30 more frames so the 23-frame DEATH -> DEAD transition completes.
        for _ in 0..30 {
            area.game_loop(&mut game).unwrap();
            c_pkts.extend(take_packets(&mut game, 0));
            o_pkts.extend(take_packets(&mut game, 1));
        }
        let new_assign = c_pkts
            .iter()
            .filter(|p| p[0] == 0xAC)
            .map(|p| decode_assign(p))
            .find(|&(_, cls, _)| cls == DECOY_CLASS as u16)
            .expect("recast Decoy 0xAC");
        assert_eq!(new_assign.2.stored_owner, want_owner);
        assert!(has_0x7a_remove(&c_pkts, prev_guid), "recast #{k}: old Decoy {prev_guid:#x} missing 0x7A remove");
        assert!(has_0x69_action(&c_pkts, prev_guid, 8), "recast #{k}: old Decoy missing 0x69 DEATH on caster");
        assert!(has_0x69_action(&c_pkts, prev_guid, 9), "recast #{k}: old Decoy missing 0x69 DEAD on caster");
        assert!(has_0x69_action(&o_pkts, prev_guid, 8), "recast #{k}: old Decoy missing 0x69 DEATH on observer");
        assert!(has_0x69_action(&o_pkts, prev_guid, 9), "recast #{k}: old Decoy missing 0x69 DEAD on observer");

        let alive_decoys: Vec<u32> = area
            .st
            .units
            .iter()
            .filter(|u| u.kind == UNIT_MONSTER && u.class_id == DECOY_CLASS && !u.dead())
            .map(|u| u.guid)
            .collect();
        assert_eq!(alive_decoys, vec![new_assign.0], "must have exactly 1 active Decoy after recast #{k}");
        let prev_uid = area.st.units.iter().position(|u| u.guid == prev_guid).unwrap() as UnitId;
        assert!(
            !area.st.combat.summon.player_nodes.values().any(|list| list.contains(&prev_uid)),
            "dead Decoy {prev_uid} still present in player_nodes"
        );
        replaced_guids.push(prev_guid);
        prev_guid = new_assign.0;
    }

    // Advance beyond the original lifetimes and check for duplicate removals.
    for _ in 0..1400 {
        area.game_loop(&mut game).unwrap();
        for p in take_packets(&mut game, 0) {
            if p.len() == 13 && p[0] == 0x7A && p[1] == 0 {
                let g = u32::from_le_bytes(p[9..13].try_into().unwrap());
                assert!(!replaced_guids.contains(&g), "stale EVENT_UMOD emitted bogus 0x7A for already-dead Decoy {g:#x}");
            }
        }
        let _ = take_packets(&mut game, 1);
    }

    // ---- Part 2: Valkyrie (0xAC stored_owner on spawn + AOI reveal, real combat death DEATH -> DEAD) ----
    // Put observer out of room 1 again to verify Valkyrie late-arriving AOI reveal.
    game.clients[1].room = None;
    game.clients[1].adjacent_rooms = Vec::new();
    let (c_pkts, _) = cast_amazon_skill(&mut area, &mut game, 32, 102, 100);
    let valk_assign = c_pkts
        .iter()
        .filter(|p| p[0] == 0xAC)
        .map(|p| decode_assign(p))
        .find(|&(_, cls, _)| cls == VALKYRIE_CLASS as u16)
        .expect("Valkyrie 0xAC");
    assert_eq!(valk_assign.2.stored_owner, want_owner, "initial Valkyrie 0xAC stored_owner");
    let valk_guid = valk_assign.0;

    game.clients[1].room = Some(1);
    game.clients[1].adjacent_rooms = vec![1];
    area.reveal_room(&mut game, 1, 1);
    let obs_valk = take_packets(&mut game, 1)
        .iter()
        .filter(|p| p[0] == 0xAC)
        .map(|p| decode_assign(p))
        .find(|&(g, cls, _)| g == valk_guid && cls == VALKYRIE_CLASS as u16)
        .expect("observer AOI reveal Valkyrie 0xAC");
    assert_eq!(obs_valk.2.stored_owner, want_owner, "observer AOI reveal Valkyrie 0xAC stored_owner");

    // Kill Valkyrie via real combat damage (`apply_damage_to_unit` + `get_hit_calculation` from
    // hostile Zombie) and verify she transitions cleanly DEATH (0x69 action=8, 0x7A remove,
    // 0xA9 state 93) -> DEAD (0x69 action=9).
    let valk_uid = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == valk_guid).unwrap();
    area.with_ctx(|ctx| {
        let mut dmg = Damage {
            phys: 500_000 << 8,
            dmg_total: 500_000 << 8,
            result_flags: 1,
            hit_flags: 1,
            ..Default::default()
        };
        ctx.apply_damage_to_unit(zombie, valk_uid as UnitId, &mut dmg, true);
        ctx.get_hit_calculation(zombie, valk_uid as UnitId, &mut dmg);
    });

    let mut death_c = Vec::new();
    let mut death_o = Vec::new();
    let mut killed = false;
    for _ in 0..40 {
        area.game_loop(&mut game).unwrap();
        death_c.extend(take_packets(&mut game, 0));
        death_o.extend(take_packets(&mut game, 1));
        if area.st.units[valk_uid].mode == 12 {
            killed = true;
            break;
        }
    }
    assert!(killed, "Valkyrie did not reach DEAD mode (12); current mode={}", area.st.units[valk_uid].mode);
    assert!(has_0x7a_remove(&death_c, valk_guid), "combat-killed Valkyrie missing 0x7A remove");
    assert!(has_0x69_action(&death_c, valk_guid, 8), "combat-killed Valkyrie missing 0x69 DEATH on caster");
    assert!(has_0x69_action(&death_c, valk_guid, 9), "combat-killed Valkyrie missing 0x69 DEAD on caster");
    assert!(has_0x69_action(&death_o, valk_guid, 8), "combat-killed Valkyrie missing 0x69 DEATH on observer");
    assert!(has_0x69_action(&death_o, valk_guid, 9), "combat-killed Valkyrie missing 0x69 DEAD on observer");
    assert!(has_0xa9_state_end(&death_c, 1, valk_guid, STATE_VALKYRIE), "combat-killed Valkyrie missing 0xA9 state 93 clear");
    assert!(
        !area.st.combat.summon.player_nodes.values().any(|list| list.contains(&(valk_uid as UnitId))),
        "combat-killed Valkyrie still present in player_nodes"
    );

    // ---- Part 3: Assassin Shadow Warrior (417) & Shadow Master (418) stored_owner on spawn + AOI reveal ----
    let (mut ass_area, _) = class_area(6, &[(268, 5), (279, 5)], 200, &[(115, 100)]);
    install_monstats(&mut ass_area);
    for r in &summon_classes().rules {
        ass_area.add_class(r.clone());
    }
    let mut ass_caster = archer_client(0xFFFF, 0).client;
    ass_caster.connection_state = crate::egress::frame::STATE_IN_GAME;
    ass_caster.class = 6;
    ass_caster.room = Some(1);
    ass_caster.adjacent_rooms = vec![1];
    ass_caster.unit.as_mut().unwrap().mana = 50_000 << 8;
    let mut ass_obs = observer_client(0xFFFF).client;
    ass_obs.connection_state = crate::egress::frame::STATE_IN_GAME;
    ass_obs.room = None;
    ass_obs.adjacent_rooms = Vec::new();
    let mut ass_game = crate::egress::frame::Game { clients: vec![ass_caster, ass_obs], ..Default::default() };

    for (skill, class) in [(268, SHADOW_WARRIOR_CLASS), (279, SHADOW_MASTER_CLASS)] {
        ass_game.clients[1].room = None;
        ass_game.clients[1].adjacent_rooms = Vec::new();
        ass_area.st.combat.right_skill.insert(CASTER, skill);
        ass_area.player_skill_at_hand(&ass_game, 0, false, 102, 100);
        let mut c_pkts = Vec::new();
        for _ in 0..20 {
            ass_area.game_loop(&mut ass_game).unwrap();
            c_pkts.extend(take_packets(&mut ass_game, 0));
            let _ = take_packets(&mut ass_game, 1);
        }
        let spawned = c_pkts
            .iter()
            .filter(|p| p[0] == 0xAC)
            .map(|p| decode_assign(p))
            .find(|&(_, cls, _)| cls == class as u16)
            .unwrap_or_else(|| panic!("shadow class {class} 0xAC missing"));
        assert_eq!(spawned.2.stored_owner, want_owner, "initial shadow class {class} stored_owner");

        ass_game.clients[1].room = Some(1);
        ass_game.clients[1].adjacent_rooms = vec![1];
        ass_area.reveal_room(&mut ass_game, 1, 1);
        let obs_shadow = take_packets(&mut ass_game, 1)
            .iter()
            .filter(|p| p[0] == 0xAC)
            .map(|p| decode_assign(p))
            .find(|&(g, cls, _)| g == spawned.0 && cls == class as u16)
            .unwrap_or_else(|| panic!("observer AOI reveal shadow class {class} 0xAC missing"));
        assert_eq!(obs_shadow.2.stored_owner, want_owner, "observer AOI reveal shadow class {class} stored_owner");

        // Wait out the 150-frame Shadow skill delay before casting the second shadow.
        for _ in 0..160 {
            ass_area.game_loop(&mut ass_game).unwrap();
            let _ = take_packets(&mut ass_game, 0);
            let _ = take_packets(&mut ass_game, 1);
        }
    }
}

/// Check summon ownership on all three TCP streams. In the live world, exercise town casts,
/// replacements, running during a cast or skill delay and late observer reveals for both active
/// summons.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_summons_over_tcp_and_live_world() {
    use crate::{
        egress::{frame::Client, vitals::PlayerVitals},
        multi_peer::{ConnectionId, Peer, PeerIdentity},
    };
    use crate::character::live_world::{LivePlayer, LiveWorld};

    let want_tcp_owner = Some(ARCHER_GUID & 0x0FFF_FFFF);

    // ---- Part 1: Real TCP (Amazon Decoy 3x + Valkyrie 2x, Assassin Shadow Warrior + Shadow Master) ----
    let ama_steps = [
        Step::At(28, 102, 100),
        Step::At(28, 103, 100),
        Step::At(28, 102, 102),
        Step::At(32, 104, 100),
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::At(32, 104, 102),
    ];
    let ama_run = session(0, b"Amazon", &ama_steps, &[(0x20, 114, 100)], 400, Vec::new(), no_arms);
    for (stream, who) in [(&ama_run.caster, "caster"), (&ama_run.observer, "observer"), (&ama_run.idle, "idle")] {
        let decoys: Vec<_> = stream
            .iter()
            .filter(|p| p[0] == 0xAC && p.len() >= 7 && u16::from_le_bytes([p[5], p[6]]) == DECOY_CLASS as u16)
            .map(|p| decode_assign(p))
            .collect();
        let valks: Vec<_> = stream
            .iter()
            .filter(|p| p[0] == 0xAC && p.len() >= 7 && u16::from_le_bytes([p[5], p[6]]) == VALKYRIE_CLASS as u16)
            .map(|p| decode_assign(p))
            .collect();
        assert_eq!(decoys.len(), 3, "TCP {who}: expected 3 Decoy 0xAC packets, got {}", decoys.len());
        assert_eq!(valks.len(), 2, "TCP {who}: expected 2 Valkyrie 0xAC packets, got {}", valks.len());
        for (g, _, bits) in decoys.iter().chain(valks.iter()) {
            assert_eq!(bits.stored_owner, want_tcp_owner, "TCP {who}: summon {g:#x} stored_owner");
        }
        // Replaced Decoys (first 2) and replaced Valkyrie (first 1) cleanly emit DEATH (8) -> DEAD (9).
        for &(g, _, _) in &decoys[..2] {
            assert!(has_0x69_action(stream, g, 8), "TCP {who}: replaced Decoy {g:#x} missing 0x69 DEATH");
            assert!(has_0x69_action(stream, g, 9), "TCP {who}: replaced Decoy {g:#x} missing 0x69 DEAD");
        }
        assert!(has_0x69_action(stream, valks[0].0, 8), "TCP {who}: replaced Valkyrie missing 0x69 DEATH");
        assert!(has_0x69_action(stream, valks[0].0, 9), "TCP {who}: replaced Valkyrie missing 0x69 DEAD");
        assert!(has_0x11_overlay(stream, decoys[0].0, OVERLAY_DECOY), "TCP {who}: Decoy missing 0x11 overlay 0xAB");
    }

    let ass_steps = [
        Step::At(268, 102, 98),
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::Wait,
        Step::At(279, 102, 102),
    ];
    let ass_run = session(6, b"Assassin", &ass_steps, &[(0x20, 114, 100)], 400, Vec::new(), katars);
    for (stream, who) in [(&ass_run.caster, "caster"), (&ass_run.observer, "observer"), (&ass_run.idle, "idle")] {
        for class in [SHADOW_WARRIOR_CLASS as u16, SHADOW_MASTER_CLASS as u16] {
            let found: Vec<_> = stream
                .iter()
                .filter(|p| p[0] == 0xAC && p.len() >= 7 && u16::from_le_bytes([p[5], p[6]]) == class)
                .map(|p| decode_assign(p))
                .collect();
            assert_eq!(found.len(), 1, "TCP {who}: expected 1 shadow class {class} 0xAC");
            assert_eq!(found[0].2.stored_owner, want_tcp_owner, "TCP {who}: shadow class {class} stored_owner");
        }
    }

    // ---- Part 2: Real LiveWorld (Amazon + late-arriving Observer, town + 10 Valkyrie recasts + AOI) ----
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let make_player = |guid: u32, class: u8, name: &[u8], skills: Vec<(i32, i32)>| {
        let client = Client {
            guid,
            client_no: guid as i32,
            class,
            level: 30,
            char_name: name.to_vec(),
            unit: Some(PlayerVitals {
                hitpoints: 800 << 8,
                max_life: 800 << 8,
                mana: 5000 << 8,
                max_mana: 5000 << 8,
                stamina: 200 << 8,
                max_stamina: 200 << 8,
                ..PlayerVitals::default()
            }),
            party_id: crate::egress::frame::NO_PARTY,
            ..Client::default()
        };
        let player = LivePlayer {
            native_items: None,
            client: client.clone(),
            strength: 50,
            dexterity: 50,
            vitality: 50,
            energy: 50,
            armor_class: 10,
            stat_points: 0,
            new_skills: 0,
            gold_bank: 0,
            saved_stats: Vec::new(),
            spoken: 0,
            intro2: 0,
            items: None,
            gold: 0,
            expansion: true,
            difficulty: 0,
            ladder: false,
            quest_record: [0; 48],
            hireling: None,
            act: 0,
            skills,
            golem: None,
            hands: None,
            hotkeys: None,
            hireling_items: Vec::new(),
            waypoints: [0x0102, 1, 0, 0, 0, 0, 0, 0],
            created: false,
            corpse: None,
        };
        (client, player)
    };

    let amazon_guid = 1u32;
    let observer_guid = 2u32;
    let (ama_client, ama_player) = make_player(amazon_guid, 0, b"Amazon", vec![(28, 10), (32, 10)]);
    let (obs_client, obs_player) = make_player(observer_guid, 4, b"Observer", Vec::new());
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &ama_player, crate::world::generated::COMMITTED_MAP_SEED).unwrap();
    let ama_peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let obs_peer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    world.admit(ama_peer, ama_client, &ama_player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.admit(obs_peer, obs_client, &obs_player, &[], None, &|_, _, _| Ok(())).unwrap();

    let mut frame_no = 1u32;
    let step_world = |world: &mut LiveWorld, frame_no: &mut u32| -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        world.frame(*frame_no, BTreeMap::new()).unwrap();
        *frame_no += 1;
        (split_frames(world.flush(ama_peer, false)), split_frames(world.flush(obs_peer, false)))
    };
    for _ in 0..5 {
        let _ = step_world(&mut world, &mut frame_no);
    }

    let select_right = |world: &mut LiveWorld, skill: u32| {
        let mut sel = vec![0x3C];
        sel.extend_from_slice(&skill.to_le_bytes());
        sel.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        world.apply(ama_peer, &sel);
    };

    // 2A: Cast Valkyrie in Rogue Encampment town (InTown = 1).
    select_right(&mut world, 32);
    let _ = step_world(&mut world, &mut frame_no);
    let mut town_cast = vec![0x0C];
    town_cast.extend_from_slice(&(LIVE_TOWN_START[0] + 2).to_le_bytes());
    town_cast.extend_from_slice(&LIVE_TOWN_START[1].to_le_bytes());
    world.apply(ama_peer, &town_cast);
    let mut town_valk = None;
    for _ in 0..25 {
        let (ama_pkts, _) = step_world(&mut world, &mut frame_no);
        for p in ama_pkts {
            if p[0] == 0xAC && p.len() >= 7 && u16::from_le_bytes([p[5], p[6]]) == VALKYRIE_CLASS as u16 {
                let (g, _, bits) = decode_assign(&p);
                assert_eq!(bits.stored_owner, Some(amazon_guid));
                town_valk = Some(g);
            }
        }
    }
    let _town_valk = town_valk.expect("Valkyrie failed to cast in town");

    // 2B: Walk Amazon into Blood Moor while Observer stays in town.
    let target_idx = LIVE_ROUTE_MOOR_FROM + 4;
    for &[x, y] in &LIVE_ROUTE[..=target_idx] {
        let mut run = vec![0x03];
        run.extend_from_slice(&x.to_le_bytes());
        run.extend_from_slice(&y.to_le_bytes());
        world.apply(ama_peer, &run);
        for _ in 0..25 {
            let _ = step_world(&mut world, &mut frame_no);
        }
    }
    let [mx, my] = LIVE_ROUTE[target_idx];

    // Recast at the old summon, on the player and at nearby points. Run three frames into two
    // casts. Without concentration, the installed interrupt bit decides whether movement cancels
    // the cast before its animation event. Otherwise Run is refused.
    let valk_interrupt = {
        let (area, _) = class_area(0, &[], 100, &[]);
        let rules = area.st.combat.rules.clone().expect("installed combat rules");
        (rules.skills[32].flags >> 24) & 0x80 != 0
    };
    let mut prev_valk_guid = 0u32;
    let mut cur_valk_xy = (mx + 2, my);
    let valk_cases: [(u8, i32, i32, bool); 11] = [
        (0x0C, 2, 0, false),     // #0 initial in Blood Moor
        (0x0C, 999, 999, false), // #1 recast on exact old Valkyrie (x, y)
        (0x0D, 0, 0, false),     // #2 recast via right-click unit (0x0D) on old Valkyrie
        (0x0C, 0, 0, false),     // #3 recast on exact player (x, y)
        (0x0C, 3, 0, true),      // #4 recast + 0x03 Run 3 frames after 0x0C (see valk_interrupt)
        (0x0C, -2, 0, false),    // #5 recast west
        (0x0C, 0, 2, false),     // #6 recast south
        (0x0C, 0, -2, true),     // #7 recast + second 0x03 Run 3 frames after 0x0C
        (0x0C, 2, 2, false),     // #8 recast SE
        (0x0C, -2, -2, false),   // #9 recast NW
        (0x0C, 999, 999, false), // #10 recast on exact old Valkyrie (x, y) again
    ];
    for (idx, (op, ox, oy, move_after)) in valk_cases.into_iter().enumerate() {
        if op == 0x0D {
            let mut pkt = vec![0x0D];
            pkt.extend_from_slice(&1u32.to_le_bytes());
            pkt.extend_from_slice(&prev_valk_guid.to_le_bytes());
            world.apply(ama_peer, &pkt);
        } else {
            let (tx, ty) = if ox == 999 {
                cur_valk_xy
            } else {
                ((mx as i32 + ox) as u16, (my as i32 + oy) as u16)
            };
            let mut pkt = vec![0x0C];
            pkt.extend_from_slice(&tx.to_le_bytes());
            pkt.extend_from_slice(&ty.to_le_bytes());
            world.apply(ama_peer, &pkt);
        }

        let mut spawned = None;
        let mut saw_delay_end = false;
        let mut collected = Vec::new();
        for f in 0..185 {
            if move_after && f == 3 {
                // Move mid-cast: cancels the cast when the Valkyrie row has the interrupt bit.
                let mut run = vec![0x03];
                run.extend_from_slice(&(mx + 1).to_le_bytes());
                run.extend_from_slice(&my.to_le_bytes());
                world.apply(ama_peer, &run);
            }
            let (ama_pkts, _) = step_world(&mut world, &mut frame_no);
            for p in &ama_pkts {
                if p[0] == 0xAC && p.len() >= 11 && u16::from_le_bytes([p[5], p[6]]) == VALKYRIE_CLASS as u16 {
                    let (g, _, bits) = decode_assign(p);
                    assert_eq!(bits.stored_owner, Some(amazon_guid), "recast #{idx}: Valkyrie stored_owner");
                    let vx = u16::from_le_bytes([p[7], p[8]]);
                    let vy = u16::from_le_bytes([p[9], p[10]]);
                    spawned = Some((g, vx, vy));
                }
                if has_0xa9_state_end(std::slice::from_ref(p), 0, amazon_guid, STATE_SKILLDELAY) {
                    saw_delay_end = true;
                }
            }
            collected.extend(ama_pkts);
            if spawned.is_some() && saw_delay_end && f >= 165 {
                break;
            }
        }
        if move_after && valk_interrupt {
            assert!(spawned.is_none(), "cast #{idx}: the 0x03 interrupts the Valkyrie cast before its anim event");
            assert!(!has_0x7a_remove(&collected, prev_valk_guid), "cast #{idx}: the old Valkyrie stays after the interrupted cast");
            continue;
        }
        let (new_guid, vx, vy) = spawned.unwrap_or_else(|| panic!("Valkyrie cast #{idx} (op={op:#04x}, move_after={move_after}) failed to spawn"));
        if idx >= 1 {
            assert_ne!(new_guid, prev_valk_guid, "recast #{idx}: new Valkyrie must have a fresh GUID");
            assert!(has_0x7a_remove(&collected, prev_valk_guid), "recast #{idx}: old Valkyrie {prev_valk_guid:#x} missing 0x7A remove");
            assert!(has_0x69_action(&collected, prev_valk_guid, 8), "recast #{idx}: old Valkyrie missing 0x69 DEATH");
            assert!(has_0x69_action(&collected, prev_valk_guid, 9), "recast #{idx}: old Valkyrie missing 0x69 DEAD");
        }
        prev_valk_guid = new_guid;
        cur_valk_xy = (vx, vy);
    }

    // 2D: Spawn an active Decoy right beside Amazon too, then walk Observer from town into Blood Moor AOI.
    select_right(&mut world, 28);
    let _ = step_world(&mut world, &mut frame_no);
    let mut decoy_cast = vec![0x0C];
    decoy_cast.extend_from_slice(&(mx.saturating_sub(2)).to_le_bytes());
    decoy_cast.extend_from_slice(&my.to_le_bytes());
    world.apply(ama_peer, &decoy_cast);
    let mut active_decoy_guid = None;
    for _ in 0..25 {
        let (ama_pkts, _) = step_world(&mut world, &mut frame_no);
        for p in ama_pkts {
            if p[0] == 0xAC && p.len() >= 7 && u16::from_le_bytes([p[5], p[6]]) == DECOY_CLASS as u16 {
                let (g, _, bits) = decode_assign(&p);
                assert_eq!(bits.stored_owner, Some(amazon_guid));
                active_decoy_guid = Some(g);
            }
        }
    }
    let active_decoy_guid = active_decoy_guid.expect("Blood Moor Decoy did not spawn");

    // Walk Observer along LIVE_ROUTE from Rogue Encampment into Blood Moor AOI.
    let mut obs_saw_decoy = false;
    let mut obs_saw_valk = false;
    for &[x, y] in &LIVE_ROUTE[..=target_idx] {
        let mut run = vec![0x03];
        run.extend_from_slice(&x.to_le_bytes());
        run.extend_from_slice(&y.to_le_bytes());
        world.apply(obs_peer, &run);
        for _ in 0..25 {
            let (_, obs_pkts) = step_world(&mut world, &mut frame_no);
            for p in obs_pkts {
                if p[0] == 0xAC && p.len() >= 7 {
                    let cls = u16::from_le_bytes([p[5], p[6]]);
                    if cls == DECOY_CLASS as u16 {
                        let (g, _, bits) = decode_assign(&p);
                        if g == active_decoy_guid {
                            assert_eq!(bits.stored_owner, Some(amazon_guid), "Observer Blood Moor AOI Decoy stored_owner");
                            obs_saw_decoy = true;
                        }
                    } else if cls == VALKYRIE_CLASS as u16 {
                        let (g, _, bits) = decode_assign(&p);
                        if g == prev_valk_guid {
                            assert_eq!(bits.stored_owner, Some(amazon_guid), "Observer Blood Moor AOI Valkyrie stored_owner");
                            obs_saw_valk = true;
                        }
                    }
                }
            }
        }
    }
    assert!(obs_saw_decoy, "Observer walking into Blood Moor AOI did not receive active Decoy 0xAC");
    assert!(obs_saw_valk, "Observer walking into Blood Moor AOI did not receive active Valkyrie 0xAC");
}
