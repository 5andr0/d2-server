use super::*;
use crate::egress::vitals::PlayerVitals;
use crate::monster::live_tests::fixture_rules;

const SPAWN: SpawnSpec = SpawnSpec {
    guid: 42, x: 106, y: 100, room: 0, seed: (3, 4), class: None, creation_level: None,
};

fn fixture(native: bool) -> (Area, Game) {
    let mut rules = fixture_rules();
    rules.native_d2r = native;
    rules.class.flags[flag::L_UNDEAD >> 3] |= 1 << (flag::L_UNDEAD & 7);
    let mut game = Game::default();
    let mut area = Area::new(rules, &game, &[], &[SPAWN]);
    for client in 0..2 {
        game.clients.push(Client {
            guid: 10 + client as u32, room: Some(0), connection_state: STATE_JOINING,
            unit: Some(PlayerVitals { position: (100 + 3 * client as u32, 100), ..Default::default() }),
            ..Default::default()
        });
        // Admission assigns the room before attaching the control unit and its item stats.
        area.reveal_monster(&mut game, client, 0);
        assert_eq!(game.clients[client].queue.chain()[0][0], 0xAC);
        let spec = PlayerSpec {
            client, strength: 20, dexterity: 20, armor_class: 0, tohit: 0, tohit_factor: 5,
            seed: (1, 2), vitality: 20, energy: 15, stats: &[],
        };
        area.add_player(&game, &spec, &[]);
        game.clients[client].connection_state = STATE_IN_GAME;
    }
    (area, game)
}

fn check(area: &mut Area, game: &mut Game, expected: [Option<(u8, u8)>; 2]) {
    let before: Vec<_> = game.clients.iter().map(|c| c.queue.chain().concat()).collect();
    let seeds: Vec<_> = area.st.units.iter().map(|u| u.seed.words()).collect();
    area.sync_monster_statuses(game).unwrap();
    assert_eq!(seeds, area.st.units.iter().map(|u| u.seed.words()).collect::<Vec<_>>());
    for ((client, prefix), status) in game.clients.iter_mut().zip(before).zip(expected) {
        let bytes = std::mem::take(&mut client.queue).chain().concat();
        let added = bytes.strip_prefix(prefix.as_slice()).unwrap();
        if let Some((level, immunities)) = status {
            let event = NativeEvent::MonsterStatus { unit_id: SPAWN.guid, level, immunities };
            assert_eq!(added, event.encode().unwrap());
        } else {
            assert!(added.is_empty(), "unexpected status {added:?}");
        }
    }
}

#[test]
fn live_level_curses_and_observer_equipment_refresh_idle_monsters() {
    let (mut area, mut game) = fixture(true);
    area.st.units[0].set(39, 110);
    area.st.units[0].set(36, 100);
    area.st.units[1].item_stats.insert(189 << 16, 300);
    area.st.units[2].item_stats.insert(333 << 16, 50); // Pierce alone cannot break immunity.
    check(&mut area, &mut game, [Some((1, 1)), Some((1, 5))]);
    check(&mut area, &mut game, [None; 2]);
    area.st.units[1].item_stats.clear();
    check(&mut area, &mut game, [Some((1, 5)), None]);
    let mut curse = StatList::new(0, 0, UNIT_PLAYER, 10);
    curse.state = 61;
    curse.set_stat(39, -11, 0);
    area.st.units[0].states.attach(curse);
    check(&mut area, &mut game, [Some((1, 1)); 2]);
    area.st.units[0].states.lists.pop().unwrap();
    area.st.units[0].set_combat(stat::LEVEL, 4);
    check(&mut area, &mut game, [Some((5, 5)); 2]);
    area.st.units[0].set(stat::LEVEL, 95);
    check(&mut area, &mut game, [Some((99, 5)); 2]);
    area.st.units[2].states.set(&area.st.rules.states, defense::STATE_SANCTUARY, true);
    check(&mut area, &mut game, [None, Some((99, 4))]);
}

#[test]
fn mask_uses_damage_rows_only_in_protocol_order() {
    let (mut area, mut game) = fixture(true);
    area.st.units[0].set(110, 150); // Poison duration is independent of poison damage.
    for (bit, stat) in [36, 37, 39, 41, 43, 45].into_iter().enumerate() {
        area.st.units[0].set(stat, 100);
        check(&mut area, &mut game, [Some((1, 1 << bit)); 2]);
        area.st.units[0].set(stat, 99);
    }
    check(&mut area, &mut game, [Some((1, 0)); 2]);
}

#[test]
fn removal_reveal_and_guid_reuse_reset_only_the_assigned_view() {
    let (mut area, mut game) = fixture(true);
    check(&mut area, &mut game, [Some((1, 0)); 2]);
    area.remove_monster_for(&mut game, 0, 0);
    assert_eq!(game.clients[0].queue.chain()[0][0], 0x0A);
    area.st.units[0].set(43, 100);
    check(&mut area, &mut game, [None, Some((1, 16))]);
    assert!(area.st.monster_views[&0].assigned.is_empty());
    area.reveal_room(&mut game, 0, 0);
    check(&mut area, &mut game, [Some((1, 16)), None]);
    area.free_server_unit(0);
    area.add_spawns(&game, &[SPAWN], 2);
    area.st.units[3].set(43, 100);
    area.st.init_mark = 3;
    for packet in area.monster_update(&game, 1, 3, Some(2)) {
        game.clients[1].queue_packet(&packet);
    }
    assert_eq!(game.clients[1].queue.chain()[0][0], 0xAC);
    check(&mut area, &mut game, [None, Some((1, 16))]);
    area.remove_player(1);
    assert!(!area.st.monster_views.contains_key(&1));
}

#[test]
fn no_snapshot_outside_held_rooms_or_after_a_same_frame_removal() {
    let (mut area, mut game) = fixture(true);
    game.clients[0].room = Some(2);
    area.remove_monster_for(&mut game, 1, 0);
    area.st.units[0].set(stat::LEVEL, 256);
    check(&mut area, &mut game, [None; 2]);
    game.clients[0].adjacent_rooms.push(0);
    area.reveal_monster(&mut game, 0, 0);
    assert!(area.sync_monster_statuses(&mut game).is_err());
    area.st.units[0].set(stat::LEVEL, 80);
    check(&mut area, &mut game, [Some((80, 0)), None]);
}

#[test]
fn silent_follow_only_resumes_status_for_an_assigned_rider() {
    let (mut area, mut game) = fixture(true);
    check(&mut area, &mut game, [Some((1, 0)); 2]);
    area.remove_monster_for(&mut game, 1, 0);
    game.clients[1].room = Some(2);
    area.st.init_mark = area.st.units.len();
    area.st.units[0].followed_across_rooms = true;
    area.st.units[0].room = Some(2);
    area.st.units[0].set(37, 100);
    area.reveal_rooms(&mut game);
    check(&mut area, &mut game, [None; 2]);
    area.st.units[0].room = Some(0);
    area.reveal_rooms(&mut game);
    check(&mut area, &mut game, [Some((1, 2)), None]);
}

#[test]
fn classic_assignments_and_changes_have_no_native_status() {
    let (mut area, mut game) = fixture(false);
    let (_, native) = fixture(true);
    for (classic, native) in game.clients.iter().zip(native.clients) {
        assert_eq!(classic.queue.chain(), native.queue.chain());
    }
    check(&mut area, &mut game, [None; 2]);
    area.st.units[0].set(45, 100);
    check(&mut area, &mut game, [None; 2]);
    assert!(area.st.monster_views.is_empty());
}

fn decode_native_events(mut bytes: &[u8]) -> Vec<NativeEvent> {
    let mut events = Vec::new();
    while !bytes.is_empty() {
        let len = d2_gs::d2r::frame_len(bytes).unwrap().unwrap();
        events.push(NativeEvent::decode(&bytes[..len]).unwrap());
        bytes = &bytes[len..];
    }
    events
}

fn attach_owned_hireling(area: &mut Area, merc_slot: usize, owner_slot: usize, merc_class: i32) {
    let owner_id = area.st.units[owner_slot].id;
    let owner_guid = area.st.units[owner_slot].guid;
    let merc_guid = area.st.units[merc_slot].guid;
    area.st.units[merc_slot].class_id = merc_class;
    area.st.units[merc_slot].set(stat::ATTACKRATE, 100);
    let ai = area.st.units[merc_slot].ai.as_mut().expect("monster ai");
    ai.ai.owner_ex_type = UNIT_PLAYER;
    ai.ai.owner_ex_guid = owner_guid;
    area.st.combat.summon.pets.entry(owner_id).or_default().resize_with(8, Default::default);
    area.st.combat.summon.pets.get_mut(&owner_id).unwrap()[super::combat::merc_load::PETTYPE_HIREABLE]
        .pets
        .push(merc_guid);
}

#[test]
fn hireling_speeds_follow_assignment_and_gear_without_buffs() {
    let (mut area, mut game) = fixture(true);
    // Unowned merc-class NPC (e.g. Flavie / town Rogue) never emits HirelingSpeeds.
    area.st.units[0].class_id = 271;
    check(&mut area, &mut game, [Some((1, 0)); 2]);

    // Attach ownership as client 0's hireling (Act II Guard, class 338) and re-reveal both peers.
    attach_owned_hireling(&mut area, 0, 1, 338);
    for client in 0..2 {
        area.remove_monster_for(&mut game, client, 0);
        std::mem::take(&mut game.clients[client].queue);
        area.reveal_monster(&mut game, client, 0);
        assert_eq!(game.clients[client].queue.chain()[0][0], 0xAC);
        std::mem::take(&mut game.clients[client].queue);
    }

    // Spawn sends MonsterStatus + HirelingSpeeds(100, 0) to both owner and observer.
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        let added = std::mem::take(&mut client.queue).chain().concat();
        assert_eq!(
            decode_native_events(&added),
            vec![
                NativeEvent::MonsterStatus { unit_id: SPAWN.guid, level: 1, immunities: 0 },
                NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 100, cast_speed: 0 },
            ]
        );
    }

    // Second frame with no gear change sends nothing.
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        assert!(std::mem::take(&mut client.queue).chain().is_empty());
    }

    // Temporary buffs/debuffs (Fanaticism, Decrepify, Chill) and combat-list bonuses do NOT change
    // base hireling speeds and emit no HirelingSpeeds packet.
    let mut buff = StatList::new(0, 0, UNIT_PLAYER, 10);
    buff.state = 49;
    buff.set_stat(stat::ATTACKRATE, 35, 0);
    buff.set_stat(STAT_ITEM_FASTERATTACKRATE, 20, 0);
    buff.set_stat(STAT_ITEM_FASTERCASTRATE, 50, 0);
    area.st.units[0].states.attach(buff);
    area.st.units[0].set_combat(stat::ATTACKRATE, -25);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        assert!(std::mem::take(&mut client.queue).chain().is_empty());
    }

    // Equipping FCR-only gear on a non-Act III hireling (Act II Guard) never calculates FCR:
    // cast_speed stays 0 and NO update is broadcast.
    area.st.units[0].item_stats.insert(STAT_ITEM_FASTERCASTRATE << 16, 35);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        assert!(std::mem::take(&mut client.queue).chain().is_empty());
    }

    // Equipping a weapon with -10 WSM (+10 ATTACKRATE) and +45 IAS (diminished(45) = 32)
    // broadcasts attack_speed = 110 + 32 = 142 and cast_speed = 0 to every visible observer.
    area.st.units[0].item_stats.insert(stat::ATTACKRATE << 16, 10);
    area.st.units[0].item_stats.insert(STAT_ITEM_FASTERATTACKRATE << 16, 45);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        let added = std::mem::take(&mut client.queue).chain().concat();
        assert_eq!(
            decode_native_events(&added),
            vec![NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 142, cast_speed: 0 }]
        );
    }

    // Non-speed item stat changes (e.g. strength) emit nothing.
    area.st.units[0].item_stats.insert(stat::STRENGTH << 16, 15);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        assert!(std::mem::take(&mut client.queue).chain().is_empty());
    }

    // Once observer 1 loses sight of the hireling, a gear change broadcasts ONLY to observer 0.
    area.remove_monster_for(&mut game, 1, 0);
    std::mem::take(&mut game.clients[1].queue);
    area.st.units[0].item_stats.insert(STAT_ITEM_FASTERATTACKRATE << 16, 20);
    area.sync_monster_statuses(&mut game).unwrap();
    let added0 = std::mem::take(&mut game.clients[0].queue).chain().concat();
    assert_eq!(
        decode_native_events(&added0),
        vec![NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 127, cast_speed: 0 }]
    );
    assert!(std::mem::take(&mut game.clients[1].queue).chain().is_empty());

    // Re-reveal for observer 1 resends both status and current base speeds only to observer 1.
    area.reveal_room(&mut game, 1, 0);
    std::mem::take(&mut game.clients[1].queue);
    area.sync_monster_statuses(&mut game).unwrap();
    assert!(std::mem::take(&mut game.clients[0].queue).chain().is_empty());
    let added1 = std::mem::take(&mut game.clients[1].queue).chain().concat();
    assert_eq!(
        decode_native_events(&added1),
        vec![
            NativeEvent::MonsterStatus { unit_id: SPAWN.guid, level: 1, immunities: 0 },
            NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 127, cast_speed: 0 },
        ]
    );

    // Act III Iron Wolf (class 359) calculates cast_speed = (100 + diminished(fcr)).min(175).
    area.st.units[0].class_id = crate::item::hireling::merc_class::IRON_WOLF;
    area.st.units[0].item_stats.clear();
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        let added = std::mem::take(&mut client.queue).chain().concat();
        assert_eq!(
            decode_native_events(&added),
            vec![NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 100, cast_speed: 100 }]
        );
    }
    area.st.units[0].item_stats.insert(STAT_ITEM_FASTERCASTRATE << 16, 35);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        let added = std::mem::take(&mut client.queue).chain().concat();
        assert_eq!(
            decode_native_events(&added),
            vec![NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 100, cast_speed: 127 }]
        );
    }
    area.st.units[0].item_stats.insert(STAT_ITEM_FASTERCASTRATE << 16, 250);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        let added = std::mem::take(&mut client.queue).chain().concat();
        assert_eq!(
            decode_native_events(&added),
            vec![NativeEvent::HirelingSpeeds { unit_id: SPAWN.guid, attack_speed: 100, cast_speed: 175 }]
        );
    }
}

#[test]
fn classic_hireling_never_emits_hireling_speeds() {
    let (mut area, mut game) = fixture(false);
    attach_owned_hireling(&mut area, 0, 1, 338);
    area.st.units[0].item_stats.insert(STAT_ITEM_FASTERATTACKRATE << 16, 45);
    area.sync_monster_statuses(&mut game).unwrap();
    for client in &mut game.clients {
        let added = std::mem::take(&mut client.queue).chain().concat();
        assert!(added.iter().all(|&b| b != d2_gs::d2r::HIRELING_SPEEDS));
    }
    assert!(area.st.monster_views.is_empty());
}
