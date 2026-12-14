//! `serve-tcpip`: the live-world multiplayer scenarios over the TCP/IP hosting path. Clients
//! create the game with 0x67 or join it with 0x68, upload their characters in 0x6C parts and get
//! every save back in 0xB3 parts; the host stops when its standard input ends.
//!
//! Each participant receives its own save on the game connection.

use d2_gs::open_game::{ReturnAssembler, join_request, upload_parts};
use d2_gs::system_error::code;
use d2_items::items::InvPage;

use super::item_spells::stored;
use super::pvp::{self, KILLER, KILLER_STATS, LEVEL, Table, VICTIM, VICTIM_STATS, WATCHER, leveled_save};
use super::trade::{self, click, has_frame, item_frames, trade_actions, words};
use super::*;

/// The 0x67 game flags of an expansion client: the arena flags of a normal expansion game.
pub(super) const EXPANSION_GAME_FLAGS: u32 = 0x0010_0004;
/// The arena flag of a hardcore game.
const HARDCORE_ARENA: u32 = 0x800;
pub(super) const SAVED_STATUS: usize = 36;
const SAVED_TIMESTAMP: usize = 0x30;
const STATUS_HARDCORE: u8 = 0x04;
const STATUS_DIED: u8 = 0x08;
pub(super) const STAT_GOLD: u32 = 14;
pub(super) const OFFER: u32 = 100;
pub(super) const TRADER_GOLD: u32 = 1_000;
pub(super) const PARTNER_GOLD: u32 = 500;
/// The leave writes the save and the terminal messages at once; the reads end with the socket.
pub(super) const LEAVE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn data() -> std::ffi::OsString {
    env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA")
}

/// `serve-tcpip` on a loopback port with the live seed, stopped by the end of its input.
pub(super) fn open_host(args: &[&str]) -> (Host, SocketAddr) {
    Host::spawn(open_host_command(args))
}

/// [`open_host`] with its standard error written to `stderr`.
#[cfg(unix)]
pub(super) fn open_host_logged(args: &[&str], stderr: Stdio) -> (Host, SocketAddr) {
    let mut command = open_host_command(args);
    command.stderr(stderr);
    Host::spawn(command)
}

fn open_host_command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-tcpip", "-ip", "127.0.0.1:0", "--exit-on-input-end", "--data-dir"])
        .arg(data())
        .arg("--game-seed")
        .arg(live_game_seed().to_string())
        .args(args)
        .stdin(Stdio::piped());
    command
}

/// The readiness messages of a normal expansion game with `arena` flags: 0x01, 0x00, 0x02.
fn ready_bytes(arena: u32) -> [u8; CHARACTER_READY.len()] {
    let mut ready = CHARACTER_READY;
    ready[2..6].copy_from_slice(&arena.to_le_bytes());
    ready
}

/// A client creates (`create`) or joins the open game with `save`, uploads it and sends JoinAct.
pub(super) fn open_seat(address: SocketAddr, create: bool, name: &'static str, class_id: u8, save: &[u8], arena: u32) -> Seat {
    let mut wire = connect(address, true);
    register_seat(&mut wire, create, name, class_id, arena);
    upload_seat(wire, name, save)
}

fn register_seat(wire: &mut Inbound<TcpStream>, create: bool, name: &str, class_id: u8, arena: u32) {
    let logon = if create {
        ClientMessage::NewGame(c2s::NewGame {
            game_name: b"TcpLive".to_vec(),
            game_type: 2,
            class_id,
            template: 0,
            difficulty: 0,
            client_name: name.as_bytes().to_vec(),
            arena: 0,
            game_flags: arena,
            unused_2b: 0,
            unused_2c: 0,
            locale: 0,
        })
    } else {
        ClientMessage::JoinGame(join_request(0, class_id, true, 0, name.as_bytes()))
    };
    wire.write_all(&logon.encode()).unwrap();
    let mut ready = [0; CHARACTER_READY.len()];
    wire.read_exact(&mut ready).unwrap();
    assert_eq!(ready, ready_bytes(arena), "{name}: the readiness messages");
}

fn upload_seat(mut wire: Inbound<TcpStream>, name: &'static str, save: &[u8]) -> Seat {
    for part in upload_parts(save).unwrap() {
        wire.write_all(&ClientMessage::SaveUpload(part).encode()).unwrap();
    }
    send_join_act(&mut wire);
    Seat::new(name, wire)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_delayed_upload_keeps_the_logon_order_of_join_scores() {
    let tables = item_tables(Path::new(&data()));
    let first = live_save(ALPHA, ALPHA_STATS, &[], &tables);
    let second = live_save(BETA, BETA_STATS, &[], &tables);
    let (server, address) = open_host(&["--game-name", "Delayed"]);
    // Beta connects first, registers second and enters the game while Alpha
    // is still waiting to upload. Only the logon order determines the scores.
    let mut beta = connect(address, true);
    let mut alpha = connect(address, true);
    register_seat(&mut alpha, false, ALPHA.name, ALPHA.class_id, EXPANSION_GAME_FLAGS);
    register_seat(&mut beta, false, BETA.name, BETA.class_id, EXPANSION_GAME_FLAGS);
    let mut beta = upload_seat(beta, BETA.name, &second);
    until_ready(&mut [&mut beta]);
    let mut alpha = upload_seat(alpha, ALPHA.name, &first);
    until_ready(&mut [&mut beta, &mut alpha]);
    for _ in 0..20 {
        if alpha.relations.iter().filter(|packet| packet[0] == 0x65).count() >= 2 {
            break;
        }
        exchange(&mut [&mut beta, &mut alpha]);
    }
    let scores: Vec<_> = alpha.relations.iter().filter_map(|packet| match ServerMessage::decode(packet) {
        Ok(ServerMessage::PlayerKillCount(score)) => Some(score.unit_id),
        _ => None,
    }).collect();
    assert_eq!(scores, [beta.guid.unwrap(), alpha.guid.unwrap()]);
    open_leave(&mut alpha);
    open_leave(&mut beta);
    stop(server, "delayed upload");
}

/// Every complete save the seat got back, in order.
pub(super) fn returned_saves(seat: &Seat) -> Vec<Vec<u8>> {
    let mut assembler = ReturnAssembler::new();
    let mut saves = Vec::new();
    for frame in &seat.returned {
        let Ok(ServerMessage::SavePart(part)) = ServerMessage::decode(frame) else {
            panic!("{}: undecodable 0xB3 {frame:02x?}", seat.name);
        };
        if let Some(save) = assembler.push(&part).unwrap() {
            saves.push(save);
        }
    }
    saves
}

/// 0x69: the save comes back ahead of 0xB0, and the connection ends. Returns that save.
pub(super) fn open_leave(seat: &mut Seat) -> Vec<u8> {
    let saves = returned_saves(seat).len();
    seat.send(&[0x69]);
    seat.wire.get_mut().set_read_timeout(Some(LEAVE_TIMEOUT)).unwrap();
    let frames = seat.drain_to_end();
    let opcodes: Vec<u8> = frames.iter().map(|frame| frame[0]).collect();
    let terminal = opcodes.iter().position(|&op| op == 0xb0).unwrap_or_else(|| panic!("{} leave: {opcodes:02x?}", seat.name));
    assert!(opcodes[..terminal].contains(&0xb3), "{} leave: the save ahead of 0xB0: {opcodes:02x?}", seat.name);
    let mut all = returned_saves(seat);
    assert!(all.len() > saves, "{}: no leave save", seat.name);
    all.pop().unwrap()
}

/// The end of the game for a seat that stays: 0xB0, its save in 0xB3 parts and 0x06, then the
/// end of the stream. Returns that save.
pub(super) fn game_end(seat: &mut Seat) -> Vec<u8> {
    let saves = returned_saves(seat).len();
    seat.wire.get_mut().set_read_timeout(Some(LEAVE_TIMEOUT)).unwrap();
    let frames = seat.drain_to_end();
    let opcodes: Vec<u8> = frames.iter().map(|frame| frame[0]).collect();
    let terminal = opcodes.iter().position(|&op| op == 0xb0).unwrap_or_else(|| panic!("{} game end: {opcodes:02x?}", seat.name));
    assert!(opcodes[terminal..].contains(&0xb3) && opcodes.ends_with(&[0x06]), "{} game end: {opcodes:02x?}", seat.name);
    let mut all = returned_saves(seat);
    assert!(all.len() > saves, "{}: no save at the game end", seat.name);
    all.pop().unwrap()
}

/// A client that only sends its join request: the frames until the connection closes.
fn refused_join(address: SocketAddr, name: &str) -> Vec<Vec<u8>> {
    let mut wire = connect(address, true);
    wire.write_all(&ClientMessage::JoinGame(join_request(0, 1, true, 0, name.as_bytes())).encode()).unwrap();
    let mut frames = Vec::new();
    while let Some(frame) = next_frame(&mut wire) {
        frames.push(frame);
    }
    frames
}

pub(super) fn pvp_name(name: &str) -> [u8; 16] {
    let mut field = [0; 16];
    field[..name.len()].copy_from_slice(name.as_bytes());
    field
}

fn system_error(error_code: u32) -> Vec<u8> {
    ServerMessage::SystemError(s2c::SystemError { error_code }).encode()
}

/// The save with its timestamp and checksum cleared: the fields a host writes on every save.
fn kept_fields(save: &[u8]) -> Vec<u8> {
    let mut kept = save.to_vec();
    kept[12..16].fill(0);
    kept[SAVED_TIMESTAMP..SAVED_TIMESTAMP + 4].fill(0);
    kept
}

/// The byte ranges where two saves differ.
fn differences(a: &[u8], b: &[u8]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for at in 0..a.len().max(b.len()) {
        if a.get(at) != b.get(at) {
            match ranges.last_mut() {
                Some((_, end)) if *end == at => *end = at + 1,
                _ => ranges.push((at, at + 1)),
            }
        }
    }
    ranges
}

pub(super) fn item_codes(save: &[u8], tables: &ItemSaveTables) -> Vec<[u8; 4]> {
    saved_state(save, tables).1.into_iter().map(|(code, _)| code).collect()
}

pub(super) fn gold(save: &[u8], tables: &ItemSaveTables) -> u32 {
    saved_state(save, tables).0.get(&STAT_GOLD).copied().unwrap_or(0)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_restores_right_skill_before_control_and_remaps_item_owner() {
    let tables = item_tables(Path::new(&data()));
    let caster = CharacterFixture { ranks: &[(26, 1)], ..ALPHA };
    let wearer = CharacterFixture { name: BETA.name, ..caster };
    let save = |character, items: &[Item], left: [u8; 4], right: [u8; 4], swapped: bool| {
        let mut bytes = live_save(character, ALPHA_STATS, items, &tables);
        bytes[0x10] = u8::from(swapped);
        for slot in 0..HOTKEY_SLOTS {
            set_fixture_hotkey(&mut bytes, slot, [0xff, 0xff, 0, 0]);
        }
        set_fixture_hotkey(&mut bytes, 0, right);
        bytes[0x78..0x7c].copy_from_slice(&left);
        bytes[0x7c..0x80].copy_from_slice(&right);
        finalize_character_save(&mut bytes);
        bytes
    };
    // Two earlier item allocations keep the axe's live ID distinct from both its saved
    // ordinal and the joining player. The scroll also grants a quantity before selection.
    let first = save(caster, &[belt_potion(0), town_portal_scroll(0, 0)], [0; 4], [62, 0, 0, 0], false);
    // The axe grants Teleport only. The learned skill on the left has the wrong owner.
    let second = save(wearer, &[npc_gamble_imbue::charged_axe()], [62, 0, 1, 0], [54, 0, 1, 0], true);
    let (server, address) = open_host(&[]);
    let mut alpha = open_seat(address, true, caster.name, caster.class_id, &first, EXPANSION_GAME_FLAGS);
    alpha.log = Some(Vec::new());
    until_ready(&mut [&mut alpha]);
    assert_eq!(alpha.guid, Some(1));
    let mut beta = open_seat(address, false, wearer.name, wearer.class_id, &second, EXPANSION_GAME_FLAGS);
    beta.log = Some(Vec::new());
    until_ready(&mut [&mut alpha, &mut beta]);
    let axe = beta.owned.iter()
        .find_map(|(&id, item)| (*item == (*b"hax ", ItemMode::Equip)).then_some(id))
        .expect("equipped axe");
    assert!(![0, 1, beta.guid.unwrap(), u32::MAX].contains(&axe));

    for (seat, left, right, owner) in [(&alpha, 0, 62, u32::MAX), (&beta, 62, 54, axe)] {
        let unit_id = seat.guid.unwrap();
        let select = |hand, skill| ServerMessage::SetSkill(s2c::SetSkill { unit_type: 0, unit_id, hand, skill, owner_id: owner });
        let mut expected = vec![select(0, right)];
        if owner == axe {
            expected.push(ServerMessage::WeaponSwitch(s2c::WeaponSwitch {}));
        }
        expected.extend([
            ServerMessage::GameHandshake(s2c::GameHandshake { unit_type: 0, unit_id }),
            ServerMessage::SkillHotkey(s2c::SkillHotkey { slot: 0, skill: right, hand: 0, item_id: owner }),
            select(1, left),
            select(0, right),
        ]);
        let log = seat.log.as_ref().unwrap();
        let messages: Vec<_> = log.iter()
            .filter(|p| matches!(p[0], 0x23 | 0x97 | 0x0b | 0x7b))
            .map(|p| ServerMessage::decode(p).unwrap())
            .collect();
        assert_eq!(messages, expected, "{} owner messages", seat.name);
        let at = |op| seat.join_ops.iter().position(|&id| id == op).unwrap();
        assert!(at(0x59) < at(0x94) && at(0x94) < at(0x23));
        let vitals = seat.join_ops.iter().position(|&op| matches!(op, 0x18 | 0x95)).expect("initial vitals");
        assert!(seat.join_ops.iter().rposition(|&op| op == 0x23).unwrap() < vitals);
        if owner == u32::MAX {
            assert!(at(0x94) < at(0x22) && at(0x22) < at(0x23));
        }
    }
    let returned = open_leave(&mut beta);
    assert_eq!(&returned[0x7c..0x80], &[54, 0, 1, 0]);
    open_leave(&mut alpha);
    stop(server, "selected skills");
}

/// Three players in a created game: the creator (0x67) and two joiners (0x68) declare
/// hostility, fight until one dies (corpse, ear, slain event), make peace and party. The victim
/// gets the save of its death with the dead flag; every leave returns the save, the remaining
/// players see the departure, and the creator's leave ends the game for the last one. The save
/// the killer got back joins a second game and comes back unchanged.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_players_fight_party_and_return_their_saves() {
    let data = data();
    let tables = item_tables(Path::new(&data));
    let killer_save = leveled_save(KILLER, KILLER_STATS, LEVEL as u8, &tables);
    let (server, address) = open_host(&[]);
    let mut killer = open_seat(address, true, KILLER.name, KILLER.class_id, &killer_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut killer]);
    let mut victim = open_seat(address, false, VICTIM.name, VICTIM.class_id, &leveled_save(VICTIM, VICTIM_STATS, LEVEL as u8, &tables), EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut killer, &mut victim]);
    let mut watcher = open_seat(address, false, WATCHER.name, WATCHER.class_id, &leveled_save(WATCHER, ALPHA_STATS, 1, &tables), EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut killer, &mut victim, &mut watcher]);
    // A frame's 0x5B rows can reach a seated client an exchange after the entrant's 0x04.
    for _ in 0..3 {
        exchange(&mut [&mut killer, &mut victim, &mut watcher]);
    }
    let (killer_guid, victim_guid, watcher_guid) = (killer.guid.unwrap(), victim.guid.unwrap(), watcher.guid.unwrap());
    for seat in [&killer, &victim, &watcher] {
        for guid in [killer_guid, victim_guid, watcher_guid] {
            assert!(seat.joined.contains_key(&guid), "{} sees player {guid}: {}", seat.name, seat.summary());
        }
    }

    let mut fails = pvp::play_pvp(&mut killer, &mut victim, &mut watcher, &data);
    let death_saves: Vec<Vec<u8>> = returned_saves(&victim)
        .into_iter()
        .filter(|save| save[SAVED_STATUS] & STATUS_DIED != 0)
        .collect();
    if death_saves.is_empty() {
        fails.push(format!("the victim got no save with the dead flag: {:?}", returned_saves(&victim).iter().map(|s| s[SAVED_STATUS]).collect::<Vec<_>>()));
    }
    // The killer and the watcher moved and fought: they see each other move and attack.
    if !watcher.others_moved.contains(&killer_guid) || !killer.others_moved.contains(&victim_guid) {
        fails.push(format!("movement of the others: watcher {:?}, killer {:?}", watcher.others_moved, killer.others_moved));
    }

    // The watcher leaves: its save comes back, the others get the 0x5C and the leave event.
    let marks = [killer.players_removed.len(), victim.players_removed.len()];
    let watcher_left = open_leave(&mut watcher);
    assert_eq!(saved_state(&watcher_left, &tables).0.get(&12), Some(&1), "the watcher's level");
    for _ in 0..4 {
        exchange(&mut [&mut killer, &mut victim]);
    }
    // 0x5A: type, color, argument, argument types, then the character name.
    let leave_event = |seat: &Seat| seat.relations.iter().any(|f| f.len() == 40 && f[..2] == [0x5A, 3] && f[8..24] == pvp_name(WATCHER.name));
    for (seat, mark) in [(&killer, marks[0]), (&victim, marks[1])] {
        if !seat.players_removed[mark..].contains(&watcher_guid) || !leave_event(seat) {
            fails.push(format!("{} after the watcher left: removed {:?}, relations {:02x?}", seat.name, &seat.players_removed[mark..], seat.relations.iter().rev().take(4).collect::<Vec<_>>()));
        }
    }
    let victim_left = open_leave(&mut victim);
    assert_eq!(victim_left[SAVED_STATUS] & STATUS_DIED, STATUS_DIED, "the victim's dead flag stays in its leave save");
    let killer_left = open_leave(&mut killer);
    stop(server, "tcpip pvp");

    // The returned save joins a game made at startup and comes back the same.
    let (server, address) = open_host(&["--game-name", "Rejoin"]);
    let mut rejoined = open_seat(address, false, KILLER.name, KILLER.class_id, &killer_left, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut rejoined]);
    for _ in 0..4 {
        exchange(&mut [&mut rejoined]);
    }
    let again = open_leave(&mut rejoined);
    stop(server, "tcpip rejoin");
    let changed = differences(&kept_fields(&killer_left), &kept_fields(&again));
    if !changed.is_empty() {
        fails.push(format!("the rejoined save differs at {changed:x?} (sizes {} / {})", killer_left.len(), again.len()));
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

/// Two players trade an item for gold (0x4F, 0x77), then one drops an item that the other picks
/// up; the saves both get back carry the result.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_players_trade_and_hand_over_items() {
    let data = data();
    let tables = item_tables(Path::new(&data));
    let mut trader_stats = ALPHA_STATS.to_vec();
    trader_stats.push((STAT_GOLD, TRADER_GOLD));
    let mut partner_stats = ALPHA_STATS.to_vec();
    partner_stats.push((STAT_GOLD, PARTNER_GOLD));
    let trader_save = live_save(KILLER, &trader_stats, &[stored(b"hax ", 0, 0, None, true), stored(b"axe ", 2, 0, None, true)], &tables);
    let partner_save = live_save(VICTIM, &partner_stats, &[], &tables);
    let (server, address) = open_host(&[]);
    let mut trader = open_seat(address, true, KILLER.name, KILLER.class_id, &trader_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut trader]);
    let mut partner = open_seat(address, false, VICTIM.name, VICTIM.class_id, &partner_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut trader, &mut partner]);
    let find = |seat: &Seat, code: &[u8; 4]| seat.owned.iter().find(|(_, (owned, _))| owned == code).map(|(&guid, _)| guid).unwrap();
    let (hand_axe, axe) = (find(&trader, b"hax "), find(&trader, b"axe "));
    let mut spent = 0;
    while !partner.approach(trader.position().unwrap(), 3) {
        exchange(&mut [&mut trader, &mut partner]);
        spent += 1;
        assert!(spent < trade::TRADE_BUDGET, "the partner beside the trader: {}", partner.summary());
    }

    // The hand axe for 100 gold.
    trade::request_trade(&mut trader, &mut partner);
    trade::accept_request(&mut trader, &mut partner);
    trade::offer(&mut trader, &mut partner, hand_axe, b"hax ");
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    partner.send(&click(8, OFFER));
    trade::until(&mut trader, &mut partner, "the gold offer's 0x79", |trader, partner| {
        let gold = |own: u8| {
            let mut frame = vec![0x79, own];
            frame.extend_from_slice(&OFFER.to_le_bytes());
            frame
        };
        has_frame(trader, marks.0, &gold(0)) && has_frame(partner, marks.1, &gold(1))
    });
    trade::settle(&mut trader, &mut partner, 4);
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    trader.send(&click(4, 0));
    trade::until(&mut trader, &mut partner, "the first accept's 0x77 05", |_, partner| trade_actions(partner, marks.1).contains(&5));
    partner.send(&click(4, 0));
    trade::until(&mut trader, &mut partner, "the swap's 0x77 0d", |trader, partner| {
        trade_actions(trader, marks.0).contains(&0x0d) && trade_actions(partner, marks.1).contains(&0x0d)
    });
    trade::settle(&mut trader, &mut partner, 2);
    assert!(
        item_frames(&partner, marks.1).iter().any(|f| f.code == Some(*b"hax ") && f.page == Some(InvPage::Inventory)),
        "the partner's new hand axe: {:?}",
        item_frames(&partner, marks.1)
    );

    // The axe to the cursor and onto the ground; the partner picks it up.
    trader.send(&words(0x19, &[axe]));
    trade::settle(&mut trader, &mut partner, 3);
    trader.send(&words(0x17, &[axe]));
    trade::until(&mut trader, &mut partner, "the axe on the ground", |_, partner| partner.ground.values().any(|(code, _)| code == b"axe "));
    let (&dropped, &(_, at)) = partner.ground.iter().find(|(_, (code, _))| code == b"axe ").unwrap();
    let mut spent = 0;
    while !partner.approach(at, 1) {
        exchange(&mut [&mut trader, &mut partner]);
        spent += 1;
        assert!(spent < trade::TRADE_BUDGET, "the partner at the axe: {}", partner.summary());
    }
    partner.send(&words(0x16, &[UNIT_ITEM, dropped, 0]));
    trade::until(&mut trader, &mut partner, "the partner's axe", |_, partner| partner.owned.values().any(|(code, _)| code == b"axe "));
    trade::settle(&mut trader, &mut partner, 2);

    let partner_left = open_leave(&mut partner);
    let trader_left = open_leave(&mut trader);
    stop(server, "tcpip trade");
    let (partner_items, trader_items) = (item_codes(&partner_left, &tables), item_codes(&trader_left, &tables));
    assert!(partner_items.contains(b"hax ") && partner_items.contains(b"axe "), "the partner's save: {partner_items:?}");
    assert!(!trader_items.contains(b"hax ") && !trader_items.contains(b"axe "), "the trader's save: {trader_items:?}");
    assert_eq!(gold(&partner_left, &tables), PARTNER_GOLD - OFFER, "the partner's gold");
    assert_eq!(gold(&trader_left, &tables), TRADER_GOLD + OFFER, "the trader's gold");
}

/// Eight players fill the game; a ninth is refused with 0xB4 0x04 until one of them drops, then
/// takes its place. The end of the host's input ends the game: every player gets 0xB0, its save
/// and 0x06, and the host exits with status 0.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_eight_players_fill_the_game_and_the_stop_saves_them() {
    const NAMES: [&str; 9] = ["TcpOne", "TcpTwo", "TcpThree", "TcpFour", "TcpFive", "TcpSix", "TcpSeven", "TcpEight", "TcpNine"];
    let data = data();
    let tables = item_tables(Path::new(&data));
    let save = |index: usize| {
        let fixture = CharacterFixture { name: NAMES[index], class_id: (index % 7) as u8, ..PRIMARY_CHARACTER };
        live_save(fixture, ALPHA_STATS, &[], &tables)
    };
    let (server, address) = open_host(&[]);
    let mut seats: Vec<Seat> = Vec::new();
    for index in 0..8 {
        seats.push(open_seat(address, index == 0, NAMES[index], (index % 7) as u8, &save(index), EXPANSION_GAME_FLAGS));
        let mut all: Vec<&mut Seat> = seats.iter_mut().collect();
        until_ready(&mut all);
    }
    for _ in 0..4 {
        exchange(&mut seats.iter_mut().collect::<Vec<_>>());
    }
    let guids: Vec<u32> = seats.iter().map(|seat| seat.guid.unwrap()).collect();
    for seat in &seats {
        let seen: Vec<u32> = guids.iter().copied().filter(|guid| seat.joined.contains_key(guid)).collect();
        assert_eq!(seen, guids, "{} sees every player: {}", seat.name, seat.summary());
    }
    assert_eq!(refused_join(address, NAMES[8]), [system_error(code::GAME_FULL)], "the ninth player");

    // The eighth player's connection drops: the others get its 0x5C, and the seat is free.
    let dropped = seats.pop().unwrap();
    let dropped_guid = dropped.guid.unwrap();
    dropped.wire.get_ref().shutdown(std::net::Shutdown::Both).unwrap();
    drop(dropped);
    for _ in 0..200 {
        if seats.iter().all(|seat| seat.players_removed.contains(&dropped_guid)) {
            break;
        }
        exchange(&mut seats.iter_mut().collect::<Vec<_>>());
    }
    for seat in &seats {
        assert!(seat.players_removed.contains(&dropped_guid), "{} after the drop: {}", seat.name, seat.summary());
    }
    seats.push(open_seat(address, false, NAMES[8], 1, &save(8), EXPANSION_GAME_FLAGS));
    until_ready(&mut seats.iter_mut().collect::<Vec<_>>());

    // The host stop.
    let mut server = server;
    drop(server.child.stdin.take());
    for (index, seat) in seats.iter_mut().enumerate() {
        let saved = game_end(seat);
        let name = if index == 7 { NAMES[8] } else { NAMES[index] };
        assert_eq!(&saved[20..20 + name.len()], name.as_bytes(), "the stop save of {name}");
    }
    let started = Instant::now();
    while server.child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(10));
    }
    server.finish();
}

/// A hardcore game made at startup: the victim's death returns its save with the hardcore and
/// dead flags, its resurrect request (0x41) disconnects it with the "left" event, and that save
/// cannot join again (0xB4 0x15).
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_hardcore_death_marks_the_returned_save() {
    let data = data();
    let tables = item_tables(Path::new(&data));
    let hardcore = |character, stats, level| {
        let mut save = leveled_save(character, stats, level, &tables);
        save[SAVED_STATUS] |= STATUS_HARDCORE;
        finalize_character_save(&mut save);
        save
    };
    let arena = EXPANSION_GAME_FLAGS | HARDCORE_ARENA;
    let (server, address) = open_host(&["--game-name", "Hardcore", "--hardcore"]);
    let mut killer = open_seat(address, false, KILLER.name, KILLER.class_id, &hardcore(KILLER, KILLER_STATS, LEVEL as u8), arena);
    until_ready(&mut [&mut killer]);
    let mut victim = open_seat(address, false, VICTIM.name, VICTIM.class_id, &hardcore(VICTIM, VICTIM_STATS, LEVEL as u8), arena);
    until_ready(&mut [&mut killer, &mut victim]);
    let mut watcher = open_seat(address, false, WATCHER.name, WATCHER.class_id, &hardcore(WATCHER, ALPHA_STATS, 1), arena);
    until_ready(&mut [&mut killer, &mut victim, &mut watcher]);
    let victim_guid = victim.guid.unwrap();
    let mut table = Table { killer: &mut killer, victim: &mut victim, watcher: &mut watcher };
    for _ in 0..3 {
        table.exchange();
    }
    table.killer.send(&pvp::screen(4, 1, victim_guid));
    for _ in 0..6 {
        table.exchange();
    }
    table.walk(pvp::FIGHT_WAYPOINT);
    table.fight("the hardcore kill");
    table.until("the death save", false, |t| returned_saves(t.victim).iter().any(|save| save[SAVED_STATUS] & STATUS_DIED != 0));
    let dead = returned_saves(table.victim).into_iter().rfind(|save| save[SAVED_STATUS] & STATUS_DIED != 0).unwrap();
    assert_eq!(dead[SAVED_STATUS] & (STATUS_HARDCORE | STATUS_DIED), STATUS_HARDCORE | STATUS_DIED, "the dead hardcore save");

    // The dead hardcore client asks to resurrect: the server disconnects it. It gets 0xB0 and
    // the end of the stream; the others get the "left" event and its 0x5C.
    let relation_marks = [killer.relations.len(), watcher.relations.len()];
    victim.send(&[0x41]);
    let frames = victim.drain_to_end();
    let opcodes: Vec<u8> = frames.iter().map(|frame| frame[0]).collect();
    assert_eq!(opcodes.last(), Some(&0xb0), "the dead hardcore client's 0x41: {opcodes:02x?}");
    assert!(!opcodes.contains(&0x06), "a disconnect sends no exit byte: {opcodes:02x?}");
    let left_event = |seat: &Seat, mark: usize| {
        seat.relations[mark..].iter().any(|f| f.len() == 40 && f[..2] == [0x5A, 3] && f[8..24] == pvp_name(VICTIM.name))
    };
    for _ in 0..100 {
        if killer.players_removed.contains(&victim_guid) && watcher.players_removed.contains(&victim_guid) {
            break;
        }
        exchange(&mut [&mut killer, &mut watcher]);
    }
    for _ in 0..4 {
        exchange(&mut [&mut killer, &mut watcher]);
    }
    for (seat, mark) in [(&killer, relation_marks[0]), (&watcher, relation_marks[1])] {
        assert!(
            seat.players_removed.contains(&victim_guid) && left_event(seat, mark),
            "{} after the disconnect: removed {:?}, relations {:02x?}",
            seat.name,
            seat.players_removed,
            &seat.relations[mark..]
        );
    }
    let victim_left = returned_saves(&victim).pop().unwrap();
    assert_eq!(victim_left[SAVED_STATUS] & STATUS_DIED, STATUS_DIED, "the last save keeps the dead flag");

    // The dead character cannot join again.
    let mut wire = connect(address, true);
    wire.write_all(&ClientMessage::JoinGame(join_request(0, VICTIM.class_id, true, 0, VICTIM.name.as_bytes())).encode()).unwrap();
    let mut ready = [0; CHARACTER_READY.len()];
    wire.read_exact(&mut ready).unwrap();
    for part in upload_parts(&victim_left).unwrap() {
        wire.write_all(&ClientMessage::SaveUpload(part).encode()).unwrap();
    }
    send_join_act(&mut wire);
    let mut frames = Vec::new();
    while let Some(frame) = next_frame(&mut wire) {
        frames.push(frame);
    }
    assert!(frames.contains(&system_error(0x15)), "the dead hardcore character's join: {frames:02x?}");

    open_leave(&mut watcher);
    open_leave(&mut killer);
    stop(server, "tcpip hardcore");
}
