//! Two players join Harrogath on Hell. Three keys open a red portal to one
//! of levels 0x85..=0x87. After the round trip, combine three organs on a free
//! spot to open Uber Tristram (0x88). Both players see the portals. The town
//! observer sees the hero leave and return without changing areas.
//!
//! In Uber Tristram check the three bosses and the return portal. A belt scroll
//! must play sound 0x18 without creating a blue portal or spending the scroll.
//! Re-enter and approach the bosses to trigger minion spawns. The hero can die
//! before reaching all three, so require at least one group and log the others.

use d2_items::item_codec::{Extended, NormalData, Quality};
use d2_items::items::{InvPage, decode_item_bits};

use super::*;

const UBER_HERO: CharacterFixture = CharacterFixture {
    name: "UberRunner",
    ..PRIMARY_CHARACTER
};
const UBER_OBSERVER: CharacterFixture = CharacterFixture {
    name: "UberWatcher",
    ..SECONDARY_CHARACTER
};

const UBER_STATS: &[(u32, u32)] = &[
    (0, 150),
    (1, 50),
    (2, 150),
    (3, 100),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 200 << 8),
    (9, 200 << 8),
    (10, 2000 << 8),
    (11, 2000 << 8),
    (12, 99),
];

const UNIT_OBJECT: u32 = 2;
const HARROGATH: u8 = 0x6d;
const MATRONS_DEN: u8 = 0x85;
const FORGOTTEN_SANDS: u8 = 0x86;
const FURNACE_OF_PAIN: u8 = 0x87;
const UBER_TRISTRAM: u8 = 0x88;

const BLUE_PORTAL: u16 = 0x3b;
const RED_PORTAL: u16 = 0x3c;
const SOUND_IMPOSSIBLE: u16 = 0x18;

const ACTION_REMOVE_FROM_CONTAINER: u8 = 5;
const BUFFER_CUBE: u32 = 3;
const BUTTON_CLOSE_CUBE: u16 = 0x17;
const BUTTON_TRANSMUTE: u16 = 0x18;
const STEP_BUDGET: u32 = 300;
/// The hero's life (stat 7 of `UBER_STATS`).
const UBER_LIFE: u32 = 8000;
const DEMON_HOLE: u16 = 0x2C7;
const PIT_LORD: u16 = 0x2C8;
/// How close the hero walks to a boss: inside the 25-subtile trigger range (the boss measures
/// from its own size), outside melee.
const BOSS_REACH: i32 = 20;
/// Exchanges for the whole boss fight.
const FIGHT_BUDGET: u32 = 2500;
/// Each spawner in Uber Tristram, its class and the classes it spawns: Pandemonium Diablo's
/// demon hole, Uber Mephisto's skeletons, Uber Baal's Specters and Dark Lords, and the hole's
/// Pit Lords. Pandemonium Diablo comes first: walking at him brings the hero from the portal to
/// the middle, where all three bosses engage.
const UBER_SPAWNS: [(&str, u16, &[u16]); 4] = [
    ("Pandemonium Diablo", 0x2C1, &[DEMON_HOLE]),
    ("Uber Mephisto", 0x2C0, &[0x2D5, 0x2D6, 0x2D7, 0x2D8, 0x2D9, 0x2DA]),
    ("Uber Baal", 0x2C5, &[0x2DB, 0x2DC]),
    ("the demon hole", DEMON_HOLE, &[PIT_LORD]),
];

fn compact_item(code: &[u8; 4], mode: u32, page: u32, x: u32, y: u32) -> Item {
    Item {
        flags: F_COMPACT | F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode,
        ground: None,
        body_loc: 0,
        x,
        y,
        page,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

/// A normal Plated Belt worn in the belt location: four belt rows.
fn plated_belt() -> Item {
    const BELT_LOC: u32 = 8;
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_EQUIP,
        ground: None,
        body_loc: BELT_LOC,
        x: 0,
        y: 0,
        page: 0,
        ear: None,
        code: *b"hbl ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x1111_0008,
            ilvl: 60,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: Some(10),
            max_dur: Some(24),
            cur_dur: Some(24),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn hell_act5_save(character: CharacterFixture, items: &[Item], tables: &ItemSaveTables) -> Vec<u8> {
    let mut bytes = live_save(character, UBER_STATS, items, tables);
    // Expansion Hell progression (10 = Champion/Patriarch) and saved act = Act V (4) on Hell.
    bytes[0x25] = 10;
    bytes[0xa8] = 0x00;
    bytes[0xa9] = 0x00;
    bytes[0xaa] = 0x84;
    finalize_character_save(&mut bytes);
    bytes
}

fn ready_hell_character(address: SocketAddr, character: CharacterFixture) -> Inbound<TcpStream> {
    let mut peer = connect(address, false);
    send_character_logon(&mut peer, character.name, character.class_id);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::GameFlags(s2c::GameFlags {
            difficulty: 2,
            arena_flags: 0x0010_0004 | (2 << 12),
            expansion: 1,
            ..Default::default()
        }),
        "0x01 GameFlags must report Hell difficulty (2)",
    );
    assert!(matches!(receive(&mut peer), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(&mut peer), ServerMessage::LoadSuccessful(_)));
    peer
}

fn click_button(button: u16) -> Vec<u8> {
    let mut packet = vec![0x4F];
    packet.extend_from_slice(&button.to_le_bytes());
    packet.extend_from_slice(&[0; 4]);
    packet
}

fn pick_to_cursor(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x19];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn to_buffer(guid: u32, x: u32, y: u32, buffer: u32) -> Vec<u8> {
    let mut packet = vec![0x18];
    for word in [guid, x, y, buffer] {
        packet.extend_from_slice(&word.to_le_bytes());
    }
    packet
}

fn interact_object(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x13];
    packet.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn use_belt(guid: u32) -> Vec<u8> {
    let mut packet = vec![0x26];
    packet.extend_from_slice(&guid.to_le_bytes());
    packet.extend_from_slice(&[0; 8]);
    packet
}

fn owned_guid_of(seat: &Seat, code: &[u8; 4]) -> u32 {
    seat.owned
        .iter()
        .find(|(_, (c, _))| *c == *code)
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("missing carried {:?}: {}", String::from_utf8_lossy(code), seat.summary()))
}

fn item_put_in_cube(seat: &Seat, from: usize, guid: u32) -> bool {
    seat.item_messages[from..].iter().any(|frame| {
        let (item_id, bits) = match ServerMessage::decode(frame) {
            Ok(ServerMessage::ItemWorld(item)) => (item.item_id, item.bits),
            Ok(ServerMessage::ItemOwned(item)) => (item.item_id, item.bits),
            _ => return false,
        };
        if item_id != guid {
            return false;
        }
        matches!(
            decode_item_bits(&bits).location,
            Some(ItemLocation::Stored { page: Some(InvPage::Cube), .. })
        )
    })
}

fn item_removed(seat: &Seat, from: usize, guid: u32) -> bool {
    seat.item_messages[from..].iter().any(|frame| {
        frame.first().copied() == Some(0x9D)
            && frame.get(1).copied() == Some(ACTION_REMOVE_FROM_CONTAINER)
            && match ServerMessage::decode(frame) {
                Ok(ServerMessage::ItemOwned(item)) => item.item_id == guid,
                _ => false,
            }
    })
}

fn move_inv_to_cube(hero: &mut Seat, observer: &mut Seat, code: &[u8; 4], cell: (u32, u32)) -> u32 {
    let guid = owned_guid_of(hero, code);
    let from = hero.item_messages.len();
    hero.send(&pick_to_cursor(guid));
    for _ in 0..STEP_BUDGET {
        if hero.item_messages[from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::ItemOwned(i)) if i.item_id == guid)
                || matches!(ServerMessage::decode(f), Ok(ServerMessage::ItemWorld(i)) if i.item_id == guid)
        }) {
            break;
        }
        exchange(&mut [hero, observer]);
    }
    let from = hero.item_messages.len();
    hero.send(&to_buffer(guid, cell.0, cell.1, BUFFER_CUBE));
    for _ in 0..STEP_BUDGET {
        if item_put_in_cube(hero, from, guid) {
            return guid;
        }
        exchange(&mut [hero, observer]);
    }
    panic!("could not move {:?} ({guid}) into cube: {}", String::from_utf8_lossy(code), hero.summary());
}

/// Drinks a rejuvenation potion once the hero's life falls under half, at most every ten
/// exchanges (the life report follows the drink): the belt ones first, then the inventory ones.
fn drink_when_low(hero: &mut Seat, potions: &mut Vec<(u32, ItemMode)>, drank_at: &mut u32) {
    let low = hero.lives.last().is_some_and(|&(life, _)| life < UBER_LIFE / 2);
    if low && hero.exchanges >= *drank_at + 10 && let Some((guid, mode)) = potions.pop() {
        let packet = match mode {
            ItemMode::InBelt => use_belt(guid),
            _ => use_item_at(guid, hero.position().expect("placed")),
        };
        hero.send(&packet);
        *drank_at = hero.exchanges;
    }
}

fn enter_red_portal(hero: &mut Seat, observer: &mut Seat, portal_guid: u32, expected_areas: &[u8], label: &str) -> u8 {
    let at = hero.objects.get(&portal_guid).expect("red portal known").1;
    let warp_count = hero.samples.iter().filter(|s| matches!(s, Sample::Warp(_))).count();
    let areas_before = hero.areas.clone();
    for attempt in 0..STEP_BUDGET {
        let warped = hero.samples.iter().filter(|s| matches!(s, Sample::Warp(_))).count() > warp_count;
        if warped {
            if let Some(&area) = expected_areas.iter().find(|a| {
                hero.areas.contains(a) && (!areas_before.contains(a) || expected_areas.len() == 1)
            }) {
                exchange(&mut [hero, observer]);
                return area;
            }
        }
        if hero.approach(at, 4) && attempt % 8 == 0 {
            hero.send(&interact_object(portal_guid));
        }
        exchange(&mut [hero, observer]);
    }
    panic!("{label}: did not enter red portal {portal_guid} to {expected_areas:02x?}: {}", hero.summary());
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn pandemonium_cube_portals_uber_tristram_and_tp_refusal_over_tcp() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let hero_path = dir.path().join("UberRunner.d2s");
    let observer_path = dir.path().join("UberWatcher.d2s");

    let mut items = vec![
        // Plated Belt (16 belt slots)
        plated_belt(),
        // Horadric Cube in inventory (page 1)
        compact_item(b"box ", MODE_STORED, 1, 0, 0),
        // 3 Keys pre-loaded in Cube (page 4)
        compact_item(b"pk1 ", MODE_STORED, 4, 0, 0),
        compact_item(b"pk2 ", MODE_STORED, 4, 1, 0),
        compact_item(b"pk3 ", MODE_STORED, 4, 2, 0),
        // 3 Organs in inventory (page 1)
        compact_item(b"dhn ", MODE_STORED, 1, 2, 0),
        compact_item(b"bey ", MODE_STORED, 1, 3, 0),
        compact_item(b"mbr ", MODE_STORED, 1, 4, 0),
        // Belt Town Portal scroll (slot 0)
        compact_item(b"tsc ", MODE_BELT, 0, 0, 0),
    ];
    // Full rejuvenation potions for the boss fight: belt slots 1..=15 and the inventory below the
    // organs (rows 1..=3, columns 2..=9)
    items.extend((1..16).map(|slot| compact_item(b"rvl ", MODE_BELT, 0, slot, 0)));
    items.extend((1..4).flat_map(|y| (2..10).map(move |x| compact_item(b"rvl ", MODE_STORED, 1, x, y))));
    fs::write(&hero_path, hell_act5_save(UBER_HERO, &items, &tables)).unwrap();
    fs::write(&observer_path, hell_act5_save(UBER_OBSERVER, &[], &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--difficulty", "2", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&hero_path)
        .arg("--peer-save")
        .arg(&observer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);

    let mut hero = Seat::new(UBER_HERO.name, ready_hell_character(address, UBER_HERO));
    // Act V generates all 28 levels (0x6d..=0x88) on first join; allow 90s under load (matching act5_maze).
    hero.wire.get_mut().set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    send_join_act(&mut hero.wire);
    until_ready(&mut [&mut hero]);
    hero.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let hero_guid = hero.guid.expect("own 0x59");
    assert!(hero.areas.contains(&HARROGATH), "hero must join directly in Harrogath (0x6d): {}", hero.summary());

    let mut observer = Seat::new(UBER_OBSERVER.name, ready_hell_character(address, UBER_OBSERVER));
    send_join_act(&mut observer.wire);
    until_ready(&mut [&mut hero, &mut observer]);
    assert_eq!(
        observer.areas.iter().copied().collect::<Vec<_>>(),
        [HARROGATH],
        "observer must join Harrogath: {}",
        observer.summary()
    );

    let cube_guid = owned_guid_of(&hero, b"box ");
    let key_guids = [
        owned_guid_of(&hero, b"pk1 "),
        owned_guid_of(&hero, b"pk2 "),
        owned_guid_of(&hero, b"pk3 "),
    ];
    let belt_tsc = owned_guid_of(&hero, b"tsc ");

    // 1. Open Horadric Cube and transmute 3 Keys -> permanent red portal to mini-Uber (0x85/0x86/0x87).
    let at = hero.position().expect("placed in Harrogath");
    hero.send(&use_item_at(cube_guid, at));
    exchange(&mut [&mut hero, &mut observer]);
    exchange(&mut [&mut hero, &mut observer]);

    let existing_red: BTreeSet<u32> = hero
        .objects
        .iter()
        .filter(|(_, (class, _))| *class == RED_PORTAL)
        .map(|(&g, _)| g)
        .collect();
    let msg_from = hero.item_messages.len();
    hero.send(&click_button(BUTTON_TRANSMUTE));
    let mut mini_portal = None;
    for _ in 0..STEP_BUDGET {
        if let Some(g) = hero.objects.iter().find_map(|(&g, &(class, _))| {
            (class == RED_PORTAL && !existing_red.contains(&g)).then_some(g)
        }) {
            mini_portal = Some(g);
            break;
        }
        exchange(&mut [&mut hero, &mut observer]);
    }
    let mini_portal = mini_portal.expect("3 Keys transmute should open a permanent red portal in Harrogath");
    until_observed(&mut hero, &mut observer, STEP_BUDGET, |o| o.objects.contains_key(&mini_portal));
    assert!(
        observer.objects.contains_key(&mini_portal),
        "observer in Harrogath must see the newly opened mini-Uber red portal"
    );
    for g in key_guids {
        assert!(item_removed(&hero, msg_from, g), "Key {g} should be consumed on transmute");
    }
    // Transmuting leaves the cube open. Close it before interacting with the portal.
    hero.send(&click_button(BUTTON_CLOSE_CUBE));
    exchange(&mut [&mut hero, &mut observer]);

    // 2. Enter mini-Uber portal -> verify mini-Uber area, monsters, return red portal -> return to Harrogath.
    let obs_removed = observer.players_removed.len();
    let mini_area = enter_red_portal(
        &mut hero,
        &mut observer,
        mini_portal,
        &[MATRONS_DEN, FORGOTTEN_SANDS, FURNACE_OF_PAIN],
        "enter mini-uber",
    );
    assert!(
        matches!(mini_area, MATRONS_DEN | FORGOTTEN_SANDS | FURNACE_OF_PAIN),
        "entered unexpected mini-uber area {mini_area:#x}"
    );
    until_observed(&mut hero, &mut observer, STEP_BUDGET, |o| o.players_removed[obs_removed..].contains(&hero_guid));
    assert!(
        observer.players_removed[obs_removed..].contains(&hero_guid),
        "observer must receive 0x0A when hero enters mini-Uber"
    );
    let mini_return_portal = hero
        .objects
        .iter()
        .filter(|(g, (class, _))| *class == RED_PORTAL && **g != mini_portal && !existing_red.contains(*g))
        .min_by_key(|(_, (_, pos))| distance(hero.position().unwrap(), *pos))
        .map(|(&g, _)| g)
        .expect("return red portal inside mini-uber level");
    hero.assert_no_jumps("mini-uber entry");

    let obs_creates = observer.player_creates.len();
    enter_red_portal(&mut hero, &mut observer, mini_return_portal, &[HARROGATH], "return from mini-uber");
    until_observed(&mut hero, &mut observer, STEP_BUDGET, |o| o.player_creates[obs_creates..].contains(&hero_guid));
    assert!(
        observer.player_creates[obs_creates..].contains(&hero_guid),
        "observer must receive 0x59 when hero returns to Harrogath"
    );
    hero.assert_no_jumps("mini-uber return");

    // 3. Step a few tiles aside, move 3 Organs into Cube, transmute -> Uber Tristram (0x88) red portal.
    let back_pos = hero.position().unwrap();
    let shifted = [back_pos[0] + 4, back_pos[1]];
    hero.run_to(shifted);
    for _ in 0..20 {
        exchange(&mut [&mut hero, &mut observer]);
    }
    let at_now = hero.position().unwrap();
    hero.send(&use_item_at(cube_guid, at_now));
    exchange(&mut [&mut hero, &mut observer]);
    exchange(&mut [&mut hero, &mut observer]);

    let organ_guids = [
        move_inv_to_cube(&mut hero, &mut observer, b"dhn ", (0, 0)),
        move_inv_to_cube(&mut hero, &mut observer, b"bey ", (1, 0)),
        move_inv_to_cube(&mut hero, &mut observer, b"mbr ", (2, 0)),
    ];

    let known_red: BTreeSet<u32> = hero
        .objects
        .iter()
        .filter(|(_, (class, _))| *class == RED_PORTAL)
        .map(|(&g, _)| g)
        .collect();
    let msg_from = hero.item_messages.len();
    hero.send(&click_button(BUTTON_TRANSMUTE));
    let mut ut_portal = None;
    for _ in 0..STEP_BUDGET {
        if let Some(g) = hero.objects.iter().find_map(|(&g, &(class, _))| {
            (class == RED_PORTAL && !known_red.contains(&g)).then_some(g)
        }) {
            ut_portal = Some(g);
            break;
        }
        exchange(&mut [&mut hero, &mut observer]);
    }
    let ut_portal = ut_portal.expect("3 Organs transmute should open Uber Tristram red portal");
    until_observed(&mut hero, &mut observer, STEP_BUDGET, |o| o.objects.contains_key(&ut_portal));
    assert!(
        observer.objects.contains_key(&ut_portal),
        "observer in Harrogath must see the newly opened Uber Tristram red portal"
    );
    for g in organ_guids {
        assert!(item_removed(&hero, msg_from, g), "Organ {g} should be consumed on transmute");
    }
    hero.send(&click_button(BUTTON_CLOSE_CUBE));
    exchange(&mut [&mut hero, &mut observer]);

    // 4. Enter Uber Tristram (0x88), verify 0x07/0x51/zero jumps. Uber Tristram populates only
    //    the three bosses: every minion assign from here on comes from their spawning (step 7).
    let assigns_before = hero.monster_assigns.len();
    let obs_removed = observer.players_removed.len();
    let entered_ut = enter_red_portal(&mut hero, &mut observer, ut_portal, &[UBER_TRISTRAM], "enter Uber Tristram");
    assert_eq!(entered_ut, UBER_TRISTRAM);
    until_observed(&mut hero, &mut observer, STEP_BUDGET, |o| o.players_removed[obs_removed..].contains(&hero_guid));
    assert!(
        observer.players_removed[obs_removed..].contains(&hero_guid),
        "observer must receive 0x0A when hero enters Uber Tristram"
    );
    let ut_return_portal = hero
        .objects
        .iter()
        .filter(|(g, (class, _))| *class == RED_PORTAL && !known_red.contains(*g) && **g != ut_portal)
        .min_by_key(|(_, (_, pos))| distance(hero.position().unwrap(), *pos))
        .map(|(&g, _)| g)
        .expect("return red portal inside Uber Tristram");
    hero.assert_no_jumps("Uber Tristram entry");

    // 5. Attempt belt Town Portal scroll inside Uber Tristram (0x88): must be refused (sound 0x18,
    //    zero blue portal 0x3b created, scroll NOT consumed).
    let sounds_before = hero.sounds.len();
    let blues_before = hero.objects.values().filter(|&&(c, _)| c == BLUE_PORTAL).count();
    let items_before = hero.item_messages.len();
    hero.send(&use_belt(belt_tsc));
    for _ in 0..20 {
        exchange(&mut [&mut hero, &mut observer]);
    }
    assert!(
        hero.sounds[sounds_before..]
            .iter()
            .any(|&(u, s)| u == hero_guid && s == SOUND_IMPOSSIBLE),
        "TP scroll in Uber Tristram must play refusal sound 0x18, got {:?}",
        &hero.sounds[sounds_before..]
    );
    let blues_after = hero.objects.values().filter(|&&(c, _)| c == BLUE_PORTAL).count();
    assert_eq!(blues_after, blues_before, "TP scroll in Uber Tristram must not spawn a blue portal");
    assert!(
        !item_removed(&hero, items_before, belt_tsc),
        "refused TP scroll in Uber Tristram must not be consumed"
    );

    // 6. Return to Harrogath through the Uber Tristram red portal.
    let obs_creates = observer.player_creates.len();
    enter_red_portal(&mut hero, &mut observer, ut_return_portal, &[HARROGATH], "return from Uber Tristram");
    until_observed(&mut hero, &mut observer, STEP_BUDGET, |o| o.player_creates[obs_creates..].contains(&hero_guid));
    assert!(
        observer.player_creates[obs_creates..].contains(&hero_guid),
        "observer must receive 0x59 when hero returns from Uber Tristram"
    );
    assert_eq!(
        observer.areas.iter().copied().collect::<Vec<_>>(),
        [HARROGATH],
        "observer must stay strictly in Harrogath"
    );
    hero.assert_no_jumps("return from Uber Tristram");
    observer.assert_no_jumps("observer in Harrogath");

    // 7. Back into Uber Tristram through the Harrogath red portal: the bosses fight and spawn
    //    their minions (`ai_uber`). Walking at Pandemonium Diablo brings the hero from the portal
    //    to the middle, where all three bosses engage and spawn together: Diablo's demon hole at
    //    his target, Uber Mephisto's skeletons, Uber Baal's Specters and Dark Lords. Then the hero
    //    walks at each boss still missing its minions and stands at the hole for its Pit Lords. The fight comes last: the minions crowd the way
    //    back to the portal.
    let reentered = enter_red_portal(&mut hero, &mut observer, ut_portal, &[UBER_TRISTRAM], "re-enter Uber Tristram");
    assert_eq!(reentered, UBER_TRISTRAM);
    let mut potions: Vec<(u32, ItemMode)> =
        hero.owned.iter().filter(|(_, (code, _))| code == b"rvl ").map(|(&g, &(_, mode))| (g, mode)).collect();
    potions.sort_by_key(|&(_, mode)| mode == ItemMode::InBelt);
    let mut drank_at = 0;
    let unseen = |h: &Seat| {
        UBER_SPAWNS
            .iter()
            .filter(|(_, _, classes)| !h.monster_assigns[assigns_before..].iter().any(|a| classes.contains(&a.1)))
            .map(|&(name, spawner, _)| (name, spawner))
            .collect::<Vec<_>>()
    };
    let mut closest_to_hole = i32::MAX;
    for _ in 0..FIGHT_BUDGET {
        let missing = unseen(&hero);
        let Some(&(name, spawner)) = missing.first() else { break };
        if hero.dead() {
            break;
        }
        let here = hero.position().expect("placed in Uber Tristram");
        let at = hero.monsters.values().filter(|m| m.class == spawner && m.alive).map(|m| m.at).min_by_key(|&at| distance(here, at));
        let at = at.unwrap_or_else(|| panic!("{name} ({spawner:#x}) is not in Uber Tristram: {}", hero.summary()));
        if spawner == DEMON_HOLE {
            closest_to_hole = closest_to_hole.min(distance(here, at));
        }
        hero.approach(at, if spawner == DEMON_HOLE { 3 } else { BOSS_REACH });
        drink_when_low(&mut hero, &mut potions, &mut drank_at);
        exchange(&mut [&mut hero, &mut observer]);
    }
    // A lone hero against the three bosses: they may kill him before every spawner had its turn
    // (the demon hole acts only on a target within 5 subtiles). Each spawn rule is checked
    // deterministically by `uber_bosses_spawn_their_minions`; here at least one boss spawns its
    // minions over the wire, and the spawners not seen are logged.
    let missing: Vec<&str> = unseen(&hero).into_iter().map(|(name, _)| name).collect();
    eprintln!(
        "Uber Tristram: no minion of {missing:?} (hero dead: {}, closest to the hole {closest_to_hole})",
        hero.dead()
    );
    assert!(
        UBER_SPAWNS[..3].iter().any(|(name, _, _)| !missing.contains(name)),
        "no boss minion within {FIGHT_BUDGET} exchanges (hero dead: {}, closest to the hole {closest_to_hole}); new assigns {:x?}; lives {:?}; {}",
        hero.dead(),
        hero.monster_assigns[assigns_before..].iter().map(|a| a.1).collect::<Vec<_>>(),
        &hero.lives[hero.lives.len().saturating_sub(30)..],
        hero.summary()
    );

    leave(&mut observer);
    leave(&mut hero);
    stop(server, "ubers");
}
