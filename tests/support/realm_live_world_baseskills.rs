//! Cast Town Portal from the skill bar with a second client watching. Select
//! skill 219 or 220 on the right hand (0x3C) and cast at a location (0x0C).
//! The first matching item in list order supplies the spell. A belt scroll
//! disappears with 0x9C. A tome sends 0x7C for the cast, then 0x3E and 0x7C
//! for the charge.

use super::item_spells::stored;
use super::tcpip_worlds::until;
use super::*;
use d2_save::save_header::SaveHeader;
use std::path::PathBuf;

const CASTER: CharacterFixture = CharacterFixture {
    name: "BarPortal",
    ..PRIMARY_CHARACTER
};
const WATCHER: CharacterFixture = CharacterFixture {
    name: "BarWatcher",
    ..SECONDARY_CHARACTER
};
/// skills.txt Scroll of Town Portal and Book of Town Portal.
const SCROLL_OF_TOWN_PORTAL: u16 = 219;
const BOOK_OF_TOWN_PORTAL: u16 = 220;
const TOME_CHARGES: u32 = 5;
const STEP_BUDGET: u32 = 250;
/// Exchanges before each cast.
const SETTLE: u32 = 25;

/// Select the right-hand skill without an owner item (0x3C).
fn select_right(skill: u16) -> Vec<u8> {
    ClientMessage::SelectSkill(c2s::SelectSkill { skill, hand: 0, source: u32::MAX }).encode()
}

/// Cast the right-hand skill at a location (0x0C).
fn right_at(at: [i32; 2]) -> Vec<u8> {
    ClientMessage::Cast(CastCommand {
        hand: CastHand::Right,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Point { x: at[0] as u16, y: at[1] as u16 },
    }).encode()
}

fn owned(seat: &Seat, code: &[u8; 4]) -> u32 {
    seat.owned
        .iter()
        .find(|(_, (owned, _))| owned == code)
        .map(|(&guid, _)| guid)
        .unwrap_or_else(|| panic!("the carried {}: {}", String::from_utf8_lossy(code), seat.summary()))
}

/// The caster walks the route into the Blood Moor, the watcher following.
fn walk_out(caster: &mut Seat, watcher: &mut Seat) {
    let mut next = 0;
    let mut spent = 0;
    loop {
        let outside = caster.position().is_some_and(|at| !in_town(at)) && next >= LIVE_ROUTE_MOOR_FROM + 3;
        if outside {
            return;
        }
        assert!(next < LIVE_ROUTE.len(), "the route ends in town: {}", caster.summary());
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

/// Selects `skill` on the right hand, casts it at the caster's position and waits for a new
/// Town Portal beside it. Returns the portal and the caster's 0x7C casts and 0x3E frames since
/// the cast.
fn cast_portal(caster: &mut Seat, watcher: &mut Seat, skill: u16) -> (u32, Vec<u32>, usize) {
    // A cast is not interrupted by the next one: the previous animation ends first.
    for _ in 0..SETTLE {
        exchange(&mut [&mut *caster, &mut *watcher]);
    }
    let cast_at = caster.position().expect("placed");
    let known: BTreeSet<u32> = caster.objects.keys().copied().collect();
    let casts = caster.item_casts.len();
    let stat_frames = caster.item_frames.iter().filter(|f| f[0] == 0x3E).count();
    caster.send(&select_right(skill));
    exchange(&mut [&mut *caster, &mut *watcher]);
    caster.send(&right_at(cast_at));
    let portal = |seat: &Seat| {
        seat.objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && distance(*at, cast_at) <= 8)
            .map(|(&guid, _)| guid)
    };
    for _ in 0..STEP_BUDGET {
        if let Some(field) = portal(caster) {
            // The book charge's 0x3E and 0x7C follow within the frame.
            exchange(&mut [&mut *caster, &mut *watcher]);
            let frames = caster.item_frames.iter().filter(|f| f[0] == 0x3E).count() - stat_frames;
            return (field, caster.item_casts[casts..].to_vec(), frames);
        }
        exchange(&mut [&mut *caster, &mut *watcher]);
    }
    panic!(
        "skill {skill}: no field portal, casts {:?}, item events {:?}, item frames {:02x?}: {}",
        caster.item_casts,
        caster.item_events,
        &caster.item_frames[caster.item_frames.len().saturating_sub(8)..],
        caster.summary()
    );
}

fn portal_saves(dir: &Path, tables: &ItemSaveTables, charges: u32) -> (PathBuf, PathBuf) {
    let caster_path = dir.join("BarPortal.d2s");
    let watcher_path = dir.join("BarWatcher.d2s");
    let items = [belt_town_portal_scroll(0), stored(b"tbk ", 0, 0, Some(charges), true)];
    fs::write(&caster_path, live_save(CASTER, ALPHA_STATS, &items, tables)).unwrap();
    fs::write(&watcher_path, live_save(WATCHER, ALPHA_STATS, &[], tables)).unwrap();
    (caster_path, watcher_path)
}

fn start_pair(data: &std::ffi::OsStr, caster_path: &Path, watcher_path: &Path) -> (Host, Seat, Seat) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(data)
        .arg("--save")
        .arg(caster_path)
        .arg("--peer-save")
        .arg(watcher_path)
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
    (server, caster, watcher)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_casts_town_portal_from_the_skill_bar() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let (caster_path, watcher_path) = portal_saves(dir.path(), &tables, TOME_CHARGES);

    let (server, mut caster, mut watcher) = start_pair(&data, &caster_path, &watcher_path);
    let scroll = owned(&caster, b"tsc ");
    let tome = owned(&caster, b"tbk ");
    walk_out(&mut caster, &mut watcher);
    let mut fails = Vec::new();

    // Scroll of Town Portal: the belt scroll, consumed from the belt.
    let events = caster.item_events.len();
    let (field, casts, _) = cast_portal(&mut caster, &mut watcher, SCROLL_OF_TOWN_PORTAL);
    if casts != [scroll] {
        fails.push(format!("scroll 0x7C: {casts:?}"));
    }
    if !caster.item_events[events..].contains(&(0x9C, scroll)) {
        fails.push(format!("scroll: no belt removal: {:?}", &caster.item_events[events..]));
    }
    if !caster.owned.contains_key(&tome) {
        fails.push("scroll: the tome left".into());
    }
    until_observed(&mut caster, &mut watcher, STEP_BUDGET, |w| w.objects.contains_key(&field));
    if !watcher.objects.contains_key(&field) {
        fails.push(format!("the watcher sees no field portal {field}"));
    }

    // Book of Town Portal: the tome loses a charge and stays carried.
    let events = caster.item_events.len();
    let (_, casts, charge_frames) = cast_portal(&mut caster, &mut watcher, BOOK_OF_TOWN_PORTAL);
    if casts != [tome, tome] {
        fails.push(format!("tome 0x7C: {casts:?}"));
    }
    if charge_frames != 1 {
        fails.push(format!("tome: {charge_frames} 0x3E charge updates"));
    }
    if !caster.owned.contains_key(&tome) || caster.item_events[events..].contains(&(0x9D, tome)) {
        fails.push(format!("the tome stays carried: {:?}", &caster.item_events[events..]));
    }

    leave(&mut watcher);
    leave(&mut caster);
    stop(server, "skill bar town portal");
    assert!(fails.is_empty(), "{fails:#?}");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn depleted_portal_items_keep_hotkeys_but_cannot_cast_after_a_cold_rejoin() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let (caster_path, watcher_path) = portal_saves(dir.path(), &tables, 1);
    let keys = [(3, SCROLL_OF_TOWN_PORTAL), (7, BOOK_OF_TOWN_PORTAL)];
    let (server, mut caster, mut watcher) = start_pair(&data, &caster_path, &watcher_path);
    for (hotkey, skill) in keys {
        caster.send(&ClientMessage::BindHotkey(c2s::BindHotkey {
            skill, left: false, hotkey, item_id: u32::MAX,
        }).encode());
    }
    walk_out(&mut caster, &mut watcher);
    let guid = caster.guid.unwrap();
    for (_, skill) in keys {
        let hands = caster.set_skills.len();
        let frames = caster.item_frames.len();
        let (field, _, _) = cast_portal(&mut caster, &mut watcher, skill);
        until_observed(&mut caster, &mut watcher, STEP_BUDGET, |w| w.objects.contains_key(&field));
        assert!(watcher.objects.contains_key(&field));
        assert!(caster.set_skills[hands..].contains(&(0, guid, false, 0, u32::MAX)));
        assert!(caster.item_frames[frames..].iter().any(|frame| matches!(
            ServerMessage::decode(frame),
            Ok(ServerMessage::ItemSkill(s)) if s.unit_id == guid && s.skill == skill && s.quantity == 0
        )));
    }
    leave(&mut watcher);
    leave(&mut caster);
    stop(server, "deplete the belt scroll and last tome charge");

    // Hotkeys survive independently of the active hand and remaining items.
    let save = fs::read(&caster_path).unwrap();
    let right = SaveHeader::parse(&save).unwrap().selected_skills[1];
    assert_eq!((right.skill_id(), right.item_index), (Some(0), 0));
    let mut at = CountedCharacterSections::parse(&save, make_save_file_rules::vanilla_stat_width).unwrap().items_offset;
    let saved = read_item_list(&save, &mut at, &tables).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].code, *b"tbk ");
    assert_eq!(saved[0].ext.as_ref().unwrap().quantity, Some(0));

    let (server, mut caster, mut watcher) = start_pair(&data, &caster_path, &watcher_path);
    let guid = caster.guid.unwrap();
    let selected = caster.set_skills.iter().rev().find(|&&(kind, id, left, _, _)| kind == 0 && id == guid && !left);
    assert_eq!(selected, Some(&(0, guid, false, 0, u32::MAX)));
    assert_eq!(caster.owned.len(), 1);
    let tome = owned(&caster, b"tbk ");
    for (slot, skill) in keys {
        assert!(caster.trade_frames.iter().any(|frame| matches!(
            ServerMessage::decode(frame),
            Ok(ServerMessage::SkillHotkey(k))
                if u16::from(k.slot) == slot && k.skill == skill && k.hand == 0 && k.item_id == u32::MAX
        )));
    }

    // A town restriction would mask a replenished charge. Retry outside town.
    walk_out(&mut caster, &mut watcher);
    for _ in 0..SETTLE {
        exchange(&mut [&mut caster, &mut watcher]);
    }
    for (_, skill) in keys {
        let hands = caster.set_skills.len();
        caster.send(&select_right(skill));
        until(&mut [&mut caster, &mut watcher], "reselect depleted portal skill", STEP_BUDGET, |seats| {
            seats[0].set_skills[hands..].contains(&(0, guid, false, skill, u32::MAX))
        });
        caster.send(&right_at(caster.position().unwrap()));
        for _ in 0..SETTLE {
            exchange(&mut [&mut caster, &mut watcher]);
        }
        assert!(caster.item_casts.is_empty(), "skill {skill} used an item after depletion");
        assert!(caster.owned.contains_key(&tome));
        for seat in [&caster, &watcher] {
            assert!(!seat.objects.values().any(|&(class, _)| class == TOWN_PORTAL), "{}", seat.summary());
        }
    }
    leave(&mut watcher);
    leave(&mut caster);
    stop(server, "empty portal skills after cold rejoin");
}
