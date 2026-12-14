//! Town Portal, identification and Telekinesis with a nearby observer. A portal
//! tome loses one charge (0x3E stat 0x46, 0x7C). An identification scroll or
//! tome starts targeting with 0x3F. Identifying a stored item sends the update
//! only to its owner and plays sound 6. The scroll disappears or the tome loses
//! one charge. A chest opened with Telekinesis changes mode for everyone in view.

use d2_items::item_codec::{Extended, NormalData, Quality};

use super::*;

/// A Sorceress with Telekinesis (class skill 7, rank 1) and the mana for its casts.
const CASTER: CharacterFixture = CharacterFixture {
    name: "ItemsCaster",
    ranks: &[(4, 3), (7, 1), (12, 7)],
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "ItemsWatcher",
    ..SECONDARY_CHARACTER
};
const CASTER_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 90 << 8),
    (9, 90 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 1),
];
/// skills.txt Telekinesis.
const TELEKINESIS: u32 = 43;
/// Event sound for identifying an item.
const SOUND_IDENTIFY: u16 = 6;
const TOME_CHARGES: u32 = 5;
/// Chest and container operation indices in objects.txt.
const CHEST_OPERATES: [&str; 3] = ["1", "3", "14"];
const STEP_BUDGET: u32 = 250;

/// A carried (page 1) item at `(x, y)`.
pub(super) fn stored(code: &[u8; 4], x: u32, y: u32, quantity: Option<u32>, identified: bool) -> Item {
    let weapon = matches!(code, b"hax " | b"axe ");
    let compact = quantity.is_none() && !weapon;
    Item {
        flags: if identified { F_IDENTIFIED } else { 0 } | F_JUSTSAVED | if compact { F_COMPACT } else { 0 },
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y,
        page: 1,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: (!compact).then(|| Extended {
            n_socketed: 0,
            seed: 0x1357_9bdf ^ x,
            ilvl: 3,
            // The 5-bit book spell of a tome: 0 Town Portal, 1 Identify.
            quality: Quality::Normal(NormalData {
                scroll: (quantity.is_some()).then_some(u32::from(code == b"ibk ")),
                ..NormalData::default()
            }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: weapon.then_some(24),
            cur_dur: weapon.then_some(24),
            gold: None,
            quantity,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// objects.txt rows whose `OperateFn` opens a chest: the object classes of the 0x51.
fn chest_classes(data: &Path) -> BTreeSet<u16> {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let bytes = archives.read(r"data\global\excel\objects.txt").unwrap().unwrap().bytes;
    let objects = Table::parse("objects", &bytes);
    objects
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| CHEST_OPERATES.contains(&objects.get(row, "OperateFn")))
        .map(|(index, row)| objects.get(row, "Id").parse().unwrap_or(index as u16))
        .collect()
}

fn owned_guid(seat: &Seat, code: &[u8; 4]) -> u32 {
    seat.owned
        .iter()
        .find(|(_, (owned, _))| owned == code)
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("the carried {}: {}", String::from_utf8_lossy(code), seat.summary()))
}

/// Identify an item with a scroll or tome, target first (0x27).
fn use_item_on_item(target: u32, scroll: u32) -> Vec<u8> {
    let mut packet = vec![0x27];
    packet.extend_from_slice(&target.to_le_bytes());
    packet.extend_from_slice(&scroll.to_le_bytes());
    packet
}

/// Select a skill with the left-hand bit and no owner item (0x3C).
fn select_left(skill: u32) -> Vec<u8> {
    let mut packet = vec![0x3C];
    packet.extend_from_slice(&(skill | 0x8000_0000).to_le_bytes());
    packet.extend_from_slice(&u32::MAX.to_le_bytes());
    packet
}

/// Both clients exchange until `done` holds, the watcher keeping beside the caster.
fn until(caster: &mut Seat, watcher: &mut Seat, what: &str, mut done: impl FnMut(&Seat, &Seat) -> bool) {
    for _ in 0..STEP_BUDGET {
        if done(caster, watcher) {
            return;
        }
        if let Some(at) = caster.position() {
            watcher.approach(at, 5);
        }
        exchange(&mut [&mut *caster, &mut *watcher]);
    }
    let frames = &caster.item_frames[caster.item_frames.len().saturating_sub(12)..];
    panic!("{what}: item frames {frames:02x?}, events {:?}, casts {:?}: {}", caster.item_events, caster.item_casts, caster.summary());
}

/// The caster walks the route into the Blood Moor until a closed chest is in view, the watcher
/// following. Returns the chest's GUID and subtile.
fn walk_to_a_chest(caster: &mut Seat, watcher: &mut Seat, chests: &BTreeSet<u16>) -> (u32, [i32; 2]) {
    let mut next = 0;
    let mut spent = 0;
    loop {
        let found = caster
            .objects
            .iter()
            .filter(|(_, (class, at))| chests.contains(class) && !in_town(*at))
            .min_by_key(|(_, (_, at))| caster.position().map_or(i32::MAX, |p| distance(p, *at)))
            .map(|(&guid, &(_, at))| (guid, at));
        // The Town Portal needs the caster out of the encampment.
        let outside = caster.position().is_some_and(|at| !in_town(at)) && next >= LIVE_ROUTE_MOOR_FROM + 3;
        if let Some(found) = found.filter(|_| outside) {
            return found;
        }
        assert!(next < LIVE_ROUTE.len(), "no chest along the route: {}", caster.summary());
        if caster.approach(cell(LIVE_ROUTE[next]), 2) {
            next += 1;
            spent = 0;
        }
        if let Some(at) = caster.position() {
            watcher.approach(at, 6);
        }
        spent += 1;
        assert!(spent < WAYPOINT_BUDGET, "waypoint {next} not reached: {}", caster.summary());
        exchange(&mut [&mut *caster, &mut *watcher]);
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_casts_item_spells_and_telekinesis_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let chests = chest_classes(Path::new(&data));
    assert!(!chests.is_empty(), "objects.txt chests");
    let dir = tempfile::tempdir().unwrap();
    let caster_path = dir.path().join("ItemsCaster.d2s");
    let watcher_path = dir.path().join("ItemsWatcher.d2s");
    let items = [
        stored(b"tbk ", 0, 0, Some(TOME_CHARGES), true),
        stored(b"isc ", 1, 0, None, true),
        stored(b"ibk ", 2, 0, Some(TOME_CHARGES), true),
        stored(b"hax ", 3, 0, None, false),
        stored(b"axe ", 4, 0, None, false),
    ];
    fs::write(&caster_path, live_save(CASTER, CASTER_STATS, &items, &tables)).unwrap();
    fs::write(&watcher_path, live_save(WATCHER, ALPHA_STATS, &[], &tables)).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&caster_path)
        .arg("--peer-save")
        .arg(&watcher_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut caster = Seat::new(CASTER.name, ready_saved_character(address, false, false, CASTER));
    send_join_act(&mut caster.wire);
    until_ready(&mut [&mut caster]);
    let mut watcher = Seat::new(WATCHER.name, ready_saved_character(address, false, false, WATCHER));
    send_join_act(&mut watcher.wire);
    until_ready(&mut [&mut caster, &mut watcher]);
    let caster_guid = caster.guid.expect("the own 0x59");
    let mut codes: Vec<[u8; 4]> = caster.owned.values().map(|&(code, _)| code).collect();
    codes.sort();
    assert_eq!(codes, [*b"axe ", *b"hax ", *b"ibk ", *b"isc ", *b"tbk "], "the saved items");
    let [tome, scroll, book, hand_axe, axe] = [b"tbk ", b"isc ", b"ibk ", b"hax ", b"axe "].map(|code| owned_guid(&caster, code));

    let (chest, chest_at) = walk_to_a_chest(&mut caster, &mut watcher, &chests);
    let mut fails = Vec::new();

    // Tome of Town Portal (0x20) in the Blood Moor.
    let cast_at = caster.position().expect("placed");
    let known: BTreeSet<u32> = caster.objects.keys().copied().collect();
    let casts = caster.item_casts.len();
    let stat_frames = caster.item_frames.iter().filter(|f| f[0] == 0x3E).count();
    caster.send(&use_item_at(tome, cast_at));
    let portal = |seat: &Seat| {
        seat.objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && distance(*at, cast_at) <= 8)
            .map(|(&guid, _)| guid)
    };
    until(&mut caster, &mut watcher, "the tome's field portal", |caster, _| portal(caster).is_some());
    let field = portal(&caster).unwrap();
    // The cast and the charge each send 0x7C, in that order.
    if caster.item_casts[casts..] != [tome, tome] {
        fails.push(format!("tome 0x7C: {:?}", &caster.item_casts[casts..]));
    }
    if caster.item_frames.iter().filter(|f| f[0] == 0x3E).count() != stat_frames + 1 {
        fails.push("tome: no 0x3E charge update".into());
    }
    if !caster.owned.contains_key(&tome) || caster.item_events.contains(&(0x9D, tome)) {
        fails.push(format!("the tome stays carried: {:?}", caster.item_events));
    }
    exchange(&mut [&mut caster, &mut watcher]);
    until_observed(&mut caster, &mut watcher, STEP_BUDGET, |w| w.objects.contains_key(&field));
    if !watcher.objects.contains_key(&field) {
        fails.push(format!("the watcher sees no field portal {field}"));
    }

    // Identify: 0x20 starts the cursor spell, 0x27 identifies an unidentified axe (the scroll the
    // hand axe, the tome the axe).
    for (spell, axe, book_use) in [(scroll, hand_axe, false), (book, axe, true)] {
        let icons = caster.item_frames.len();
        caster.send(&use_item_at(spell, caster.position().unwrap()));
        until(&mut caster, &mut watcher, "the identify cursor 0x3F", |caster, _| {
            caster.item_frames[icons..].iter().any(|f| f[0] == 0x3F && f[1] != 0xFF && f[2..6] == spell.to_le_bytes())
        });
        let events = caster.item_events.len();
        let watched = watcher.item_events.len();
        let sounds = caster.sounds.iter().filter(|&&s| s == (caster_guid, SOUND_IDENTIFY)).count();
        let casts = caster.item_casts.len();
        let frames = caster.item_frames.len();
        caster.send(&use_item_on_item(axe, spell));
        until(&mut caster, &mut watcher, "the identify sound", |caster, _| {
            caster.sounds.iter().filter(|&&s| s == (caster_guid, SOUND_IDENTIFY)).count() > sounds
        });
        exchange(&mut [&mut caster, &mut watcher]);
        let new_events = &caster.item_events[events..];
        if !new_events.contains(&(0x9D, axe)) {
            fails.push(format!("identify {spell}: no 0x9D update of the axe: {new_events:?}"));
        }
        if watcher.item_events[watched..].iter().any(|&(_, guid)| guid == axe || guid == spell) {
            fails.push(format!("identify {spell}: the watcher saw a stored item: {:?}", &watcher.item_events[watched..]));
        }
        if book_use {
            if caster.item_casts[casts..] != [spell] {
                fails.push(format!("identify tome 0x7C: {:?}", &caster.item_casts[casts..]));
            }
            if !caster.item_frames[frames..].iter().any(|f| f[0] == 0x3E) {
                fails.push("identify tome: no 0x3E charge update".into());
            }
            if new_events.contains(&(0x9D, spell)) {
                fails.push("identify tome: the tome was consumed".into());
            }
        } else if !new_events.contains(&(0x9D, spell)) {
            fails.push(format!("identify scroll: no ItemModeConsumeItem 0x9D: {new_events:?}"));
        }
    }

    // Telekinesis (0x3C left, then 0x06 with the chest).
    let mut spent = 0;
    while !caster.approach(chest_at, 6) {
        if let Some(at) = caster.position() {
            watcher.approach(at, 5);
        }
        exchange(&mut [&mut caster, &mut watcher]);
        spent += 1;
        assert!(spent < STEP_BUDGET, "beside the chest {chest} at {chest_at:?}: {}", caster.summary());
    }
    caster.send(&select_left(TELEKINESIS));
    exchange(&mut [&mut caster, &mut watcher]);
    caster.attack(UNIT_OBJECT, chest);
    until(&mut caster, &mut watcher, "the chest's 0x0E", |caster, watcher| {
        let opened = |seat: &Seat| seat.object_states.iter().any(|&(guid, mode)| guid == chest && mode != 0);
        opened(caster) && opened(watcher)
    });

    leave(&mut watcher);
    leave(&mut caster);
    stop(server, "item_spells live world");
    assert!(fails.is_empty(), "{fails:#?}");
}
