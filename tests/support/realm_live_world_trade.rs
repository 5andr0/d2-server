//! Two clients trade items and gold. A request sends 0x77 00 to the initiator
//! and 0x77 01 to the partner. Acceptance opens both grids with the other
//! player's name and GUID (0x78). Each offer creates a copy on the partner's
//! grid. Withdrawing removes the copy and sends 0x77 0e to both.
//!
//! Gold offers use 0x79 with a separate ownership flag for each player. The
//! second acceptance transfers items and gold and sends 0x77 0d. Cancelling
//! restores carried items as new units from the backup and sends 0x77 0c.
//!
//! Stash buttons require an active interaction. Withdrawing above the carried
//! limit plays sound 0x13. Only the owner sees equipped hireling items, which
//! arrive after the player's items with the hireling as their owner.

use d2_gs::d2gs_messages::ServerMessage;
use d2_items::items::InvPage;

use super::item_spells::stored;
use super::*;

const TRADER: CharacterFixture = CharacterFixture {
    name: "TradeAlpha",
    ..PRIMARY_CHARACTER
};
const PARTNER: CharacterFixture = CharacterFixture {
    name: "TradeBeta",
    ..SECONDARY_CHARACTER
};
const STAT_GOLD: u32 = 14;
const STAT_GOLD_BANK: u32 = 15;
const PARTNER_GOLD: u32 = 500;
const TRADER_BANK: u32 = 20_000;
const OFFER: u32 = 100;
/// Stash object class in objects.txt.
const STASH: u16 = 0x10b;
/// Event sound for a refused withdrawal.
const SOUND_REFUSED: u16 = 0x13;
/// Hireling equipment acceptance and refusal sounds.
const SOUND_MERC_REJECT: u16 = 0x55;
const SOUND_MERC_EQUIP_OK: u16 = 0x57;
/// Five seconds at 40 ms per frame and the ten-second acceptance lock.
pub(super) const TRADE_BUDGET: u32 = 400;

/// One 0x9C / 0x9D: opcode, action, item GUID, owner, code, page.
#[derive(Debug, Clone, Copy)]
pub(super) struct ItemFrame {
    pub(super) op: u8,
    pub(super) action: u8,
    pub(super) guid: u32,
    pub(super) owner: Option<u32>,
    pub(super) code: Option<[u8; 4]>,
    pub(super) page: Option<InvPage>,
}

pub(super) fn item_frames(seat: &Seat, from: usize) -> Vec<ItemFrame> {
    seat.trade_frames[from..]
        .iter()
        .filter(|frame| matches!(frame[0], 0x9C | 0x9D))
        .filter_map(|frame| {
            let (action, guid, owner, bits) = match ServerMessage::decode(frame) {
                Ok(ServerMessage::ItemWorld(item)) => (item.action, item.item_id, None, item.bits),
                Ok(ServerMessage::ItemOwned(item)) => (item.action, item.item_id, Some(item.owner_id), item.bits),
                _ => return None,
            };
            let decoded = decode_item_bits(&bits);
            let code = match decoded.base {
                Some(ItemBase::Code(code)) => Some(code.0),
                _ => None,
            };
            let page = match decoded.location {
                Some(ItemLocation::Stored { page, .. }) => page,
                _ => None,
            };
            Some(ItemFrame { op: frame[0], action, guid, owner, code, page })
        })
        .collect()
}

/// The 0x77 actions after `from`.
pub(super) fn trade_actions(seat: &Seat, from: usize) -> Vec<u8> {
    seat.trade_frames[from..].iter().filter(|frame| frame[0] == 0x77 && frame.len() == 2).map(|frame| frame[1]).collect()
}

pub(super) fn has_frame(seat: &Seat, from: usize, frame: &[u8]) -> bool {
    seat.trade_frames[from..].iter().any(|f| f == frame)
}

pub(super) fn click(button: u16, gold: u32) -> Vec<u8> {
    let mut packet = vec![0x4F];
    packet.extend_from_slice(&button.to_le_bytes());
    packet.extend_from_slice(&((gold >> 16) as u16).to_le_bytes());
    packet.extend_from_slice(&(gold as u16).to_le_bytes());
    packet
}

pub(super) fn words(op: u8, values: &[u32]) -> Vec<u8> {
    let mut packet = vec![op];
    for value in values {
        packet.extend_from_slice(&value.to_le_bytes());
    }
    packet
}

/// The last value of `stat` among the attribute updates after `from`.
fn last_attribute(seat: &Seat, from: usize, stat: u32) -> Option<u32> {
    seat.attributes[from..].iter().rev().find(|(id, _)| u32::from(*id) == stat).map(|&(_, value)| value)
}

/// Both seats exchange until `done` holds; the partner keeps beside the trader.
pub(super) fn until(trader: &mut Seat, partner: &mut Seat, what: &str, mut done: impl FnMut(&Seat, &Seat) -> bool) {
    for _ in 0..TRADE_BUDGET {
        if done(trader, partner) {
            return;
        }
        exchange(&mut [&mut *trader, &mut *partner]);
    }
    let tail = |seat: &Seat| seat.trade_frames[seat.trade_frames.len().saturating_sub(16)..].iter().map(|f| format!("{:02x?}", &f[..f.len().min(8)])).collect::<Vec<_>>();
    panic!("{what}: trader {:?} {}, partner {:?} {}", tail(trader), trader.summary(), tail(partner), partner.summary());
}

pub(super) fn settle(trader: &mut Seat, partner: &mut Seat, frames: u32) {
    for _ in 0..frames {
        exchange(&mut [&mut *trader, &mut *partner]);
    }
}

/// Retry 0x16 until the trade request arrives. For five seconds after the last
/// trade the host sends a wait message instead.
pub(super) fn request_trade(trader: &mut Seat, partner: &mut Seat) {
    let partner_guid = partner.guid.expect("the partner's 0x59");
    for _ in 0..TRADE_BUDGET / 4 {
        let marks = (trader.trade_frames.len(), partner.trade_frames.len());
        trader.send(&words(0x16, &[0, partner_guid, 0]));
        for _ in 0..4 {
            exchange(&mut [&mut *trader, &mut *partner]);
            if trade_actions(trader, marks.0).contains(&0) && trade_actions(partner, marks.1).contains(&1) {
                return;
            }
        }
    }
    panic!("no trade request: {} / {}", trader.summary(), partner.summary());
}

/// The partner accepts the request: 0x77 06 and the other's 0x78 on both sides.
pub(super) fn accept_request(trader: &mut Seat, partner: &mut Seat) {
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    partner.send(&click(3, 0));
    let (trader_guid, partner_guid) = (trader.guid.unwrap(), partner.guid.unwrap());
    until(trader, partner, "the accepted request", |trader, partner| {
        let accepted = |seat: &Seat, from: usize, other: u32| {
            seat.trade_frames[from..].iter().any(|f| f[0] == 0x78 && f.len() == 21 && f[17..21] == other.to_le_bytes())
        };
        accepted(trader, marks.0, partner_guid) && accepted(partner, marks.1, trader_guid)
    });
    assert!(trade_actions(trader, marks.0).starts_with(&[6]) && trade_actions(partner, marks.1).starts_with(&[6]), "TradeSendTradeCompleteToPlayers");
}

/// 0x19 off the inventory, then 0x18 onto trade grid 2 at the origin: the partner's clone.
pub(super) fn offer(trader: &mut Seat, partner: &mut Seat, guid: u32, code: &[u8; 4]) -> u32 {
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    trader.send(&words(0x19, &[guid]));
    until(trader, partner, "the 0x19 permission's 0x77 06", |trader, partner| {
        trade_actions(trader, marks.0).contains(&6) && trade_actions(partner, marks.1).contains(&6)
    });
    trader.send(&words(0x18, &[guid, 0, 0, 2]));
    until(trader, partner, "the partner's trade grid 1 clone", |_, partner| {
        item_frames(partner, marks.1).iter().any(|f| f.code == Some(*code) && f.page == Some(InvPage::TradeOffer))
    });
    let clone = item_frames(partner, marks.1).into_iter().find(|f| f.code == Some(*code) && f.page == Some(InvPage::TradeOffer)).unwrap();
    assert_ne!(clone.guid, guid, "the clone is a new item unit");
    assert!(
        !item_frames(trader, marks.0).iter().any(|f| f.guid == clone.guid),
        "the clone reaches only the partner: {:?}",
        item_frames(trader, marks.0)
    );
    assert!(
        item_frames(trader, marks.0).iter().any(|f| f.guid == guid && f.page == Some(InvPage::Trade)),
        "the offer on the trader's grid 2: {:?}",
        item_frames(trader, marks.0)
    );
    clone.guid
}

fn trade_pair(data: &Path, trader_path: &Path, partner_path: &Path) -> (Host, Seat, Seat) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(data)
        .arg("--save")
        .arg(trader_path)
        .arg("--peer-save")
        .arg(partner_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut trader = Seat::new(TRADER.name, ready_saved_character(address, false, false, TRADER));
    send_join_act(&mut trader.wire);
    until_ready(&mut [&mut trader]);
    let mut partner = Seat::new(PARTNER.name, ready_saved_character(address, false, false, PARTNER));
    send_join_act(&mut partner.wire);
    until_ready(&mut [&mut trader, &mut partner]);
    (server, trader, partner)
}

/// The owner can move an item both ways during one stash visit. A second player
/// standing nearby and the owner after closing have no stash access.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_withdraws_a_ring_during_the_same_stash_visit() {
    use d2_gs::d2gs_messages::{ClientMessage, c2s};

    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let trader_path = dir.path().join("TradeAlpha.d2s");
    let partner_path = dir.path().join("TradeBeta.d2s");
    let ring = stored(b"rin ", 4, 0, None, true);
    let mut amulet = stored(b"amu ", 1, 0, None, true);
    amulet.page = 5;
    fs::write(&trader_path, live_save(TRADER, ALPHA_STATS, &[ring, amulet.clone()], &tables)).unwrap();
    fs::write(&partner_path, live_save(PARTNER, ALPHA_STATS, &[amulet], &tables)).unwrap();
    let (server, mut trader, mut partner) = trade_pair(Path::new(&data), &trader_path, &partner_path);
    let guid = |seat: &Seat, code: &[u8; 4]| seat.owned.iter().find(|(_, (c, _))| c == code).map(|(&id, _)| id).unwrap();
    let ring = guid(&trader, b"rin ");
    let amulet = guid(&trader, b"amu ");
    let other = guid(&partner, b"amu ");
    let take = |item_id| ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }).encode();
    let put = |page| ClientMessage::ItemToBuffer(c2s::ItemToBuffer { item_id: ring, x: 0, y: 3, page }).encode();
    let (&stash, &(_, at)) = trader.objects.iter().find(|(_, (class, _))| *class == STASH).unwrap();
    for _ in 0..TRADE_BUDGET {
        if trader.approach(at, 3) {
            break;
        }
        exchange(&mut [&mut trader, &mut partner]);
    }
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    trader.send(&interact_object(stash));
    until(&mut trader, &mut partner, "stash open", |owner, _| trade_actions(owner, marks.0).contains(&0x10));
    partner.send(&take(other));
    let owner = trader.guid;
    for (command, op, action, page) in [
        (take(ring), 0x9d, 5, None),
        (put(4), 0x9c, 4, Some(InvPage::Stash)),
        (take(ring), 0x9d, 5, None),
        (put(0), 0x9c, 4, Some(InvPage::Inventory)),
    ] {
        let start = trader.trade_frames.len();
        trader.send(&command);
        until(&mut trader, &mut partner, "one ring move", |seat, _| {
            item_frames(seat, start).iter().any(|f| f.guid == ring && (f.op, f.action) == (op, action))
        });
        let items = item_frames(&trader, start);
        let change = items.iter().find(|f| f.guid == ring && f.action == action).unwrap();
        if let Some(page) = page {
            assert_eq!(change.page, Some(page));
        } else {
            assert_eq!(change.owner, owner);
        }
    }
    trader.send(&click(0x12, 0));
    trader.send(&take(amulet));
    settle(&mut trader, &mut partner, 4);
    let updates = item_frames(&trader, marks.0);
    assert_eq!(
        updates.iter().filter(|f| f.guid == ring).map(|f| (f.op, f.action)).collect::<Vec<_>>(),
        [(0x9d, 5), (0x9c, 4), (0x9d, 5), (0x9c, 4)]
    );
    assert!(!updates.iter().any(|f| f.guid == amulet || f.guid == other));
    assert!(!item_frames(&partner, marks.1).iter().any(|f| [ring, amulet, other].contains(&f.guid)));
    leave(&mut partner);
    leave(&mut trader);
    stop(server, "stash transfers");
    let saved = fs::read(&trader_path).unwrap();
    let mut at = CountedCharacterSections::parse(&saved, make_save_file_rules::vanilla_stat_width).unwrap().items_offset;
    let items = read_item_list(&saved, &mut at, &tables).unwrap();
    let saved_at = |code: &[u8; 4]| {
        let item = items.iter().find(|item| &item.code == code).unwrap();
        (item.page, item.x, item.y)
    };
    assert_eq!(items.len(), 2);
    assert_eq!(saved_at(b"rin "), (1, 0, 3));
    assert_eq!(saved_at(b"amu "), (5, 1, 0));
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_trades_items_and_gold_and_banks_gold_at_the_stash() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let trader_path = dir.path().join("TradeAlpha.d2s");
    let partner_path = dir.path().join("TradeBeta.d2s");
    let mut trader_stats = ALPHA_STATS.to_vec();
    trader_stats.push((STAT_GOLD_BANK, TRADER_BANK));
    let mut partner_stats = ALPHA_STATS.to_vec();
    partner_stats.push((STAT_GOLD, PARTNER_GOLD));
    let trader_items = [
        stored(b"hax ", 0, 0, None, true),
        stored(b"axe ", 2, 0, None, true),
        stored(b"sbw ", 4, 0, None, true),
        stored(b"gth ", 6, 0, None, true),
    ];
    let partner_items = [stored(b"tbk ", 0, 0, Some(5), true)];
    // Hotkey 0: Attack with saved item index 2 (the axe); hotkey 1: Attack with index 9, past the
    // four-item list; the others empty (0xFFFF).
    let mut trader_save = live_save(TRADER, &trader_stats, &trader_items, &tables);
    for slot in 0..16 {
        let record: [u8; 4] = match slot {
            0 => [0, 0, 2, 0],
            1 => [0, 0, 9, 0],
            _ => [0xff, 0xff, 0, 0],
        };
        trader_save[0x38 + slot * 4..0x3c + slot * 4].copy_from_slice(&record);
    }
    // The hireling's `JM` list goes between the corpse list's `jf` and the golem's
    //  `kf`. Equip the hand axe on the right arm.
    assert!(trader_save.ends_with(b"jfkf\0"), "an expansion save without hireling items");
    let mut hireling_list = b"JM\x01\0".to_vec();
    let mut worn = stored(b"hax ", 0, 0, None, true);
    (worn.mode, worn.body_loc, worn.page) = (MODE_EQUIP, 4, 0);
    write_item(&mut hireling_list, &worn, &tables).unwrap();
    let kf = trader_save.len() - 3;
    trader_save.splice(kf..kf, hireling_list);
    trader_save[0xaf..0xbf].copy_from_slice(&HIRELING_RECORD);
    finalize_character_save(&mut trader_save);
    fs::write(&trader_path, trader_save).unwrap();
    fs::write(&partner_path, live_save(PARTNER, &partner_stats, &partner_items, &tables)).unwrap();

    let (server, mut trader, mut partner) = trade_pair(Path::new(&data), &trader_path, &partner_path);
    let trader_guid = trader.guid.expect("the own 0x59");
    let partner_guid = partner.guid.expect("the own 0x59");
    let find = |seat: &Seat, code: &[u8; 4]| seat.owned.iter().find(|(_, (owned, _))| owned == code).map(|(&guid, _)| guid).unwrap();
    let (hand_axe, axe, short_bow, gothic_plate) = (
        find(&trader, b"hax "),
        find(&trader, b"axe "),
        find(&trader, b"sbw "),
        find(&trader, b"gth "),
    );
    let tome = find(&partner, b"tbk ");
    // Hotkey item indices are one-based. An index past the inventory list resolves to -1.
    let hotkeys: Vec<&Vec<u8>> = trader.trade_frames.iter().filter(|f| f[0] == 0x7B).collect();
    let mut axe_hotkey = vec![0x7B, 0, 0, 0];
    axe_hotkey.extend_from_slice(&axe.to_le_bytes());
    assert_eq!(hotkeys, [&axe_hotkey, &vec![0x7B, 1, 0, 0, 0xff, 0xff, 0xff, 0xff]], "the trader's item hotkeys");
    assert!(!partner.owned.contains_key(&hand_axe) && !trader.owned.contains_key(&tome), "carried items reach only their owner");
    // The hireling item gets the next GUID after the player's inventory. Only
    // the player sees 0x9D action 6 with the hireling as owner (type 1).
    let merc = *trader.hirelings().iter().next().expect("the trader's hireling (0x81)");
    let hireling_item = [hand_axe, axe, short_bow, gothic_plate].into_iter().max().unwrap() + 1;
    let equipped = |seat: &Seat| {
        seat.trade_frames
            .iter()
            .filter(|f| f[0] == 0x9D && f.get(4..8) == Some(&hireling_item.to_le_bytes()[..]))
            .map(|f| (f[1], f[8], u32::from_le_bytes(f[9..13].try_into().unwrap())))
            .collect::<Vec<_>>()
    };
    assert_eq!(equipped(&trader), [(6, 1, merc)], "the hireling's hand axe to its owner: {:?}", item_frames(&trader, 0));
    assert_eq!(equipped(&partner), [], "the hireling's items reach only the owner");
    // The level-three Rogue reports her base damage. The axe is sent separately.
    let merc_min_dmg = trader.merc_stats.iter().rev().find(|s| s.1 == merc && s.0 == 0x15).map(|s| s.2);
    let merc_max_dmg = trader.merc_stats.iter().rev().find(|s| s.1 == merc && s.0 == 0x16).map(|s| s.2);
    assert_eq!((merc_min_dmg, merc_max_dmg), (Some(1), Some(3)), "{:?}", trader.merc_stats);

    // Use 0x61 to unequip the Rogue Scout's axe (slot 4 to cursor), reject
    // re-equipping the axe (wrong item type -> sound 0x55), equip the Short Bow (allowed -> 0x57),
    // and reject Gothic Plate (reqstr 70 > Rogue str -> sound 0x55).
    let (marks_t, marks_p) = (trader.trade_frames.len(), partner.trade_frames.len());
    trader.send(&[0x61, 4, 0]);
    until(&mut trader, &mut partner, "0x61 unequip merc hax to cursor", |trader, _| {
        item_frames(trader, marks_t).iter().any(|f| f.op == 0x9D && f.action == 8 && f.guid == hireling_item && f.owner == Some(merc))
            && item_frames(trader, marks_t).iter().any(|f| f.op == 0x9C && f.action == 0x12 && f.code == Some(*b"hax "))
    });
    assert!(
        !item_frames(&partner, marks_p).iter().any(|f| f.guid == hireling_item),
        "merc unequip reaches only the owner"
    );
    let merc_hax_cursor = item_frames(&trader, marks_t)
        .into_iter()
        .find(|f| f.op == 0x9C && f.action == 0x12 && f.code == Some(*b"hax "))
        .unwrap()
        .guid;
    // Try equipping the axe onto the Rogue Scout: wrong item type -> sound 0x55 to owner only.
    let (ms_t, ms_p) = (trader.monster_sounds.len(), partner.monster_sounds.len());
    trader.send(&[0x61, 0, 0]);
    until(&mut trader, &mut partner, "0x61 reject axe on Rogue Scout (sound 0x55)", |trader, _| {
        trader.monster_sounds[ms_t..].contains(&(merc, SOUND_MERC_REJECT))
    });
    assert!(!partner.monster_sounds[ms_p..].contains(&(merc, SOUND_MERC_REJECT)), "merc reject sound is owner-only");
    // Store the unequipped hax at (8, 0), pick up Short Bow and equip it on the Rogue Scout.
    let marks_t = trader.trade_frames.len();
    trader.send(&words(0x18, &[merc_hax_cursor, 8, 0, 0]));
    until(&mut trader, &mut partner, "store unequipped merc hax", |trader, _| {
        item_frames(trader, marks_t).iter().any(|f| f.guid == merc_hax_cursor && f.page == Some(InvPage::Inventory))
    });
    let marks_t = trader.trade_frames.len();
    trader.send(&words(0x19, &[short_bow]));
    until(&mut trader, &mut partner, "pick up short bow for merc", |trader, _| {
        item_frames(trader, marks_t).iter().any(|f| f.guid == short_bow && f.action == 5)
    });
    let (marks_t, ms_t) = (trader.trade_frames.len(), trader.monster_sounds.len());
    trader.send(&[0x61, 0, 0]);
    until(&mut trader, &mut partner, "0x61 equip short bow on Rogue Scout", |trader, _| {
        item_frames(trader, marks_t)
            .iter()
            .any(|f| f.op == 0x9D && f.action == 6 && f.owner == Some(merc) && f.code == Some(*b"sbw "))
            && trader.monster_sounds[ms_t..].contains(&(merc, SOUND_MERC_EQUIP_OK))
    });
    // Pick up Gothic Plate (reqstr 70 > Rogue str): rejected with sound 0x55, then return to (6, 0).
    let marks_t = trader.trade_frames.len();
    trader.send(&words(0x19, &[gothic_plate]));
    until(&mut trader, &mut partner, "pick up gothic plate for merc req check", |trader, _| {
        item_frames(trader, marks_t).iter().any(|f| f.guid == gothic_plate && f.action == 5)
    });
    let ms_t = trader.monster_sounds.len();
    trader.send(&[0x61, 0, 0]);
    until(&mut trader, &mut partner, "0x61 reject gothic plate on Rogue Scout (reqstr -> sound 0x55)", |trader, _| {
        trader.monster_sounds[ms_t..].contains(&(merc, SOUND_MERC_REJECT))
    });
    let marks_t = trader.trade_frames.len();
    trader.send(&words(0x18, &[gothic_plate, 6, 0, 0]));
    until(&mut trader, &mut partner, "return gothic plate to inventory", |trader, _| {
        item_frames(trader, marks_t).iter().any(|f| f.guid == gothic_plate && f.page == Some(InvPage::Inventory))
    });
    // Beside each other for the 0x16 (the interact range).
    let mut spent = 0;
    while !partner.approach(trader.position().unwrap(), 3) {
        exchange(&mut [&mut trader, &mut partner]);
        spent += 1;
        assert!(spent < TRADE_BUDGET, "the partner beside the trader: {}", partner.summary());
    }

    // Trade 1: the hand axe for 100 gold.
    request_trade(&mut trader, &mut partner);
    accept_request(&mut trader, &mut partner);
    let clone = offer(&mut trader, &mut partner, hand_axe, b"hax ");
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    partner.send(&click(8, OFFER));
    until(&mut trader, &mut partner, "the gold offer's 0x79", |trader, partner| {
        let gold = |own: u8| {
            let mut frame = vec![0x79, own];
            frame.extend_from_slice(&OFFER.to_le_bytes());
            frame
        };
        has_frame(trader, marks.0, &gold(0)) && has_frame(partner, marks.1, &gold(1))
    });
    // The lock of the 0x19 (0x400000, trade state 7 -> 8 -> 3) settles in two frames.
    settle(&mut trader, &mut partner, 4);
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    let attributes = (trader.attributes.len(), partner.attributes.len());
    trader.send(&click(4, 0));
    until(&mut trader, &mut partner, "the first accept's 0x77 05", |_, partner| trade_actions(partner, marks.1).contains(&5));
    partner.send(&click(4, 0));
    until(&mut trader, &mut partner, "the swap's 0x77 0d", |trader, partner| {
        trade_actions(trader, marks.0).contains(&0x0d) && trade_actions(partner, marks.1).contains(&0x0d)
    });
    settle(&mut trader, &mut partner, 2);
    let received: Vec<ItemFrame> = item_frames(&partner, marks.1)
        .into_iter()
        .filter(|f| f.code == Some(*b"hax ") && f.page == Some(InvPage::Inventory) && f.owner.is_none_or(|owner| owner == partner_guid))
        .collect();
    assert!(
        received.iter().any(|f| f.guid != hand_axe && f.guid != clone),
        "the partner's inventory gets a new hand axe: {:?}",
        item_frames(&partner, marks.1)
    );
    assert!(
        item_frames(&trader, marks.0).iter().any(|f| f.op == 0x9D && f.action == 5 && f.guid == hand_axe),
        "the trader's grid 2 item leaves with 0x9D action 5: {:?}",
        item_frames(&trader, marks.0)
    );
    assert!(
        item_frames(&partner, marks.1).iter().any(|f| f.op == 0x9D && f.action == 5 && f.guid == clone),
        "the partner's grid 1 clone leaves with 0x9D action 5: {:?}",
        item_frames(&partner, marks.1)
    );
    assert!(
        !item_frames(&trader, marks.0).iter().any(|f| received.iter().any(|r| r.guid == f.guid)),
        "the received item reaches only its new owner"
    );
    // The carried gold arrives with the next vitals pass.
    until(&mut trader, &mut partner, "the trader's and the partner's gold", |trader, partner| {
        last_attribute(trader, attributes.0, STAT_GOLD) == Some(OFFER) && last_attribute(partner, attributes.1, STAT_GOLD) == Some(PARTNER_GOLD - OFFER)
    });

    // Trade 2: the axe offered, taken back, offered again, then the partner cancels.
    request_trade(&mut trader, &mut partner);
    accept_request(&mut trader, &mut partner);
    let first = offer(&mut trader, &mut partner, axe, b"axe ");
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    trader.send(&words(0x19, &[axe]));
    until(&mut trader, &mut partner, "ServerTradeTransferItemToCursor's 0x77 0e", |trader, partner| {
        trade_actions(trader, marks.0).contains(&0x0e) && trade_actions(partner, marks.1).contains(&0x0e)
    });
    settle(&mut trader, &mut partner, 2);
    assert!(
        item_frames(&partner, marks.1).iter().any(|f| f.guid == first && f.op == 0x9D),
        "the partner's clone leaves: {:?}",
        item_frames(&partner, marks.1)
    );
    trader.send(&words(0x18, &[axe, 0, 0, 2]));
    until(&mut trader, &mut partner, "the second clone", |_, partner| {
        item_frames(partner, marks.1).iter().any(|f| f.code == Some(*b"axe ") && f.page == Some(InvPage::TradeOffer) && f.guid != first)
    });
    settle(&mut trader, &mut partner, 4);
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    partner.send(&click(2, 0));
    until(&mut trader, &mut partner, "the cancel's 0x77 0c", |trader, partner| {
        trade_actions(trader, marks.0).contains(&0x0c) && trade_actions(partner, marks.1).contains(&0x0c)
    });
    settle(&mut trader, &mut partner, 2);
    for (seat, from, subject) in [(&trader, marks.0, trader_guid), (&partner, marks.1, partner_guid)] {
        let mut removal = vec![0x92, 0];
        removal.extend_from_slice(&subject.to_le_bytes());
        assert!(has_frame(seat, from, &removal), "{}: RemoveTradeItemMabye's 0x92", seat.name);
    }
    let restored = |seat: &Seat, from: usize| {
        let mut codes: Vec<[u8; 4]> = item_frames(seat, from).iter().filter(|f| f.page == Some(InvPage::Inventory)).filter_map(|f| f.code).collect();
        codes.sort();
        codes
    };
    assert_eq!(restored(&trader, marks.0), [*b"axe ", *b"gth ", *b"hax "], "the trader's backup restored: {:?}", item_frames(&trader, marks.0));
    assert_eq!(restored(&partner, marks.1), [*b"hax ", *b"tbk "], "the partner's backup restored: {:?}", item_frames(&partner, marks.1));
    assert!(
        item_frames(&trader, marks.0).iter().all(|f| f.guid != axe),
        "the restore makes new item units: {:?}",
        item_frames(&trader, marks.0)
    );

    // The stash: deposit 60, a withdraw over the inventory limit, withdraw 50, close.
    let stash = trader.objects.iter().find(|(_, (class, _))| *class == STASH).map(|(&guid, &(_, at))| (guid, at));
    let (stash, stash_at) = stash.unwrap_or_else(|| panic!("no stash 0x51: {:?}", trader.objects));
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    let mut spent = 0;
    while !trader.approach(stash_at, 3) {
        exchange(&mut [&mut trader, &mut partner]);
        spent += 1;
        assert!(spent < TRADE_BUDGET, "beside the stash: {}", trader.summary());
    }
    trader.send(&interact_object(stash));
    until(&mut trader, &mut partner, "ObjectOpenStash's 0x77 10", |trader, _| trade_actions(trader, marks.0).contains(&0x10));
    let attributes = trader.attributes.len();
    trader.send(&click(0x14, 60));
    until(&mut trader, &mut partner, "the deposit", |trader, _| last_attribute(trader, attributes, STAT_GOLD_BANK) == Some(TRADER_BANK + 60));
    until(&mut trader, &mut partner, "the deposit's gold", |trader, _| last_attribute(trader, attributes, STAT_GOLD) == Some(OFFER - 60));
    let sounds = trader.sounds.len();
    trader.send(&click(0x13, 15_000));
    until(&mut trader, &mut partner, "the refused withdraw's sound 0x13", |trader, _| {
        trader.sounds[sounds..].contains(&(trader_guid, SOUND_REFUSED))
    });
    let attributes = trader.attributes.len();
    trader.send(&click(0x13, 50));
    until(&mut trader, &mut partner, "the withdraw", |trader, _| last_attribute(trader, attributes, STAT_GOLD_BANK) == Some(TRADER_BANK + 10));
    until(&mut trader, &mut partner, "the withdraw's gold", |trader, _| last_attribute(trader, attributes, STAT_GOLD) == Some(OFFER - 10));
    // Withdraw 9_800 more so trader carries 9_890 / 10_000 (level 1 cap) for the trade gold
    // overflow check below, leaving TRADER_BANK - 9_790 in the stash.
    let attributes = trader.attributes.len();
    trader.send(&click(0x13, 9_800));
    until(&mut trader, &mut partner, "withdraw near gold cap", |trader, _| {
        last_attribute(trader, attributes, STAT_GOLD) == Some(OFFER - 10 + 9_800)
    });
    trader.send(&click(0x12, 0));
    settle(&mut trader, &mut partner, 2);
    let marks = trader.trade_frames.len();
    let attributes = trader.attributes.len();
    trader.send(&click(0x14, 10));
    until(&mut trader, &mut partner, "the closed stash's 0x77 0c", |trader, _| trade_actions(trader, marks).contains(&0x0c));
    settle(&mut trader, &mut partner, 2);
    assert_eq!(last_attribute(&trader, attributes, STAT_GOLD_BANK), None, "no deposit after the close");

    // The partner offers 200 gold with only 110 free under the trader's cap.
    // Button 8 limits the offer in 0x79 to 110, bringing the balance to 10,000.
    let mut spent = 0;
    while !trader.approach(partner.position().unwrap(), 3) {
        exchange(&mut [&mut trader, &mut partner]);
        spent += 1;
        assert!(spent < TRADE_BUDGET, "trader back beside partner: {}", trader.summary());
    }
    request_trade(&mut trader, &mut partner);
    accept_request(&mut trader, &mut partner);
    let clamped_offer = 10_000 - (OFFER - 10 + 9_800);
    assert_eq!(clamped_offer, 110);
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    partner.send(&click(8, 200));
    until(&mut trader, &mut partner, "clamped gold offer 0x79 (110)", |trader, partner| {
        let mut g0 = vec![0x79, 0];
        g0.extend_from_slice(&clamped_offer.to_le_bytes());
        let mut g1 = vec![0x79, 1];
        g1.extend_from_slice(&clamped_offer.to_le_bytes());
        has_frame(trader, marks.0, &g0) && has_frame(partner, marks.1, &g1)
    });
    settle(&mut trader, &mut partner, 4);
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    let attributes = (trader.attributes.len(), partner.attributes.len());
    trader.send(&click(4, 0));
    until(&mut trader, &mut partner, "clamped trade first accept", |_, partner| trade_actions(partner, marks.1).contains(&5));
    partner.send(&click(4, 0));
    until(&mut trader, &mut partner, "clamped trade execute 0x77 0d", |trader, partner| {
        trade_actions(trader, marks.0).contains(&0x0d) && trade_actions(partner, marks.1).contains(&0x0d)
    });
    settle(&mut trader, &mut partner, 2);
    until(&mut trader, &mut partner, "trader capped at level 1 gold limit, partner paid clamped gold", |trader, partner| {
        last_attribute(trader, attributes.0, STAT_GOLD) == Some(10_000)
            && last_attribute(partner, attributes.1, STAT_GOLD) == Some(PARTNER_GOLD - OFFER - clamped_offer)
    });

    leave(&mut partner);
    leave(&mut trader);
    stop(server, "trade live world");
    let (trader_stats, trader_saved) = saved_state(&fs::read(&trader_path).unwrap(), &tables);
    let (partner_stats, partner_saved) = saved_state(&fs::read(&partner_path).unwrap(), &tables);
    assert_eq!(trader_stats.get(&STAT_GOLD).copied(), Some(10_000), "the trader's saved gold");
    assert_eq!(trader_stats.get(&STAT_GOLD_BANK).copied(), Some(TRADER_BANK + 10 - 9_800), "the trader's saved stash gold");
    assert_eq!(partner_stats.get(&STAT_GOLD).copied(), Some(PARTNER_GOLD - OFFER - clamped_offer), "the partner's saved gold");
    let codes = |items: &[([u8; 4], u32)]| {
        let mut codes: Vec<[u8; 4]> = items.iter().map(|(code, _)| *code).collect();
        codes.sort();
        codes
    };
    assert_eq!(codes(&trader_saved), [*b"axe ", *b"gth ", *b"hax "], "the trader's saved items");
    assert_eq!(codes(&partner_saved), [*b"hax ", *b"tbk "], "the partner's saved items");
}
