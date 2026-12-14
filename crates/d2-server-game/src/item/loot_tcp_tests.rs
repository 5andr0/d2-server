//! Loot over TCP and against the independent client decoder (`d2_items::items`), with
//! the installed tables. A child module of `monster::live_tests` for its scripted client.

use std::sync::Arc;

use d2_items::items::{
    self as wire, InvPage, ItemAction, ItemBase, ItemLocation, ItemMode, ItemQuality, NormalTypes, SaveWidth, StatLists,
    TailLayout,
};

use super::*;
use crate::item::generate::{Item, flag, stat};
use crate::item::ground::{Loot, LootData};
use crate::item::pickup::Status;
use crate::item::serialize::{self, action};
use crate::item::tables::item_type;
use crate::monster::encounter::LootConfig;

const FORCED_SEED: u32 = 0x00C0_FFEE;

fn installed_loot() -> Arc<LootData> {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    Arc::new(LootData::load(&mut archives).unwrap())
}

fn save(data: &LootData, id: u32) -> SaveWidth {
    let s = &data.tables.stat_save[id as usize];
    SaveWidth { bits: s.save_bits, add: s.save_add as u32 }
}

/// Decode one serialized 0x9C with the client decoder and compare it with the server item.
fn check_wire_item(data: &LootData, item: &Item, packet: &[u8], expected_action: ItemAction) {
    let tables = &data.tables;
    let row = tables.item(item.class_id).unwrap();
    let (decoded, len) = wire::decode_item_packet(packet).unwrap().expect("whole packet");
    let what = format!("{:?} {:02x?}", row.code().to_le_bytes(), packet);
    assert_eq!(len, packet.len(), "{what}");
    assert_eq!(decoded.opcode, 0x9C);
    assert_eq!(decoded.action, expected_action, "{what}");
    assert_eq!(decoded.component, row.component(), "{what}");
    assert_eq!(decoded.item_id, item.guid);
    let bits = &decoded.item;
    assert_eq!(bits.format, Some(item.version), "{what}");
    assert_eq!(bits.base, Some(ItemBase::Code(wire::ItemCode(row.code().to_le_bytes()))), "{what}");
    match item.mode {
        3 | 5 => {
            assert_eq!(bits.mode, Some(if item.mode == 3 { ItemMode::OnGround } else { ItemMode::Dropping }));
            assert_eq!(bits.location, Some(ItemLocation::Ground { x: item.pos.0 as u16, y: item.pos.1 as u16 }), "{what}");
        }
        _ => {
            let Some(ItemLocation::Stored { x, y, .. }) = bits.location else { panic!("stored location {what}") };
            assert_eq!((i32::from(x), i32::from(y)), item.pos, "{what}");
        }
    }
    let flags = bits.flags.unwrap().0;
    assert_ne!(flags & 0x10, 0, "identified {what}");
    assert_eq!(flags & 0x0080_0000, 0x0080_0000, "SerializeItemToBitBuffer sets 0x800000 {what}");
    if row.compact_save() {
        assert_eq!(flags & 0x0020_0000, 0x0020_0000, "{what}");
        if tables.is_a(item.class_id, item_type::GOLD) {
            assert_eq!(bits.compact_gold(), Some(item.stat(stat::GOLD) as u32), "{what}");
        }
        return;
    }
    let types = NormalTypes {
        charm: tables.is_a(item.class_id, item_type::CHARM),
        monster_body_part: tables.is_a(item.class_id, item_type::BODY_PART)
            && !tables.is_a(item.class_id, item_type::PLAYER_BODY_PART),
        scroll_or_book: tables.is_a(item.class_id, item_type::SCROLL) || tables.is_a(item.class_id, item_type::BOOK),
    };
    let armor = tables.is_a(item.class_id, item_type::ANY_ARMOR);
    let layout = TailLayout {
        armor,
        weapon: !armor && tables.is_a(item.class_id, item_type::WEAPON),
        gold: !armor && tables.is_a(item.class_id, item_type::GOLD),
        stackable: row.stackable(),
        armor_class: save(data, stat::ARMORCLASS),
        max_durability: save(data, stat::MAXDURABILITY),
        durability: save(data, stat::DURABILITY),
        sockets: SaveWidth { bits: save(data, stat::ITEM_NUMSOCKETS).bits, add: 0 },
    };
    let full = bits.continue_tail(Some(types), layout);
    let header = full.complete.expect("complete header");
    assert_eq!(header.quality, ItemQuality::Normal, "{what}");
    assert_eq!(i32::from(header.item_level), item.item_level.clamp(1, 99), "{what}");
    let tail = full.tail.expect("tail");
    assert_eq!(tail.stop, None, "{what}");
    if armor {
        assert_eq!(tail.armor_class.value(), Some(i64::from(item.stat(stat::ARMORCLASS))), "{what}");
    }
    if layout.armor || layout.weapon {
        let durability = tail.durability.value().unwrap();
        assert_eq!(durability.max, i64::from(item.stat(stat::MAXDURABILITY)), "{what}");
    }
    if layout.stackable {
        assert_eq!(tail.quantity.value(), Some(item.stat(stat::QUANTITY) as u16), "{what}");
    }
    if item.flags & 0x800 != 0 {
        assert_eq!(tail.sockets.value(), Some(item.stat(stat::ITEM_NUMSOCKETS) as u8), "{what}");
    }
    assert_eq!(tail.stat_lists, StatLists::Empty, "{what}");
    // The terminator is the last field: the stream ends in its last byte.
    let end = tail.stats_bit.unwrap() + 9;
    assert_eq!(end.div_ceil(8), bits.bitstream_len, "{what}");
}

/// Serializer: gold (both widths), a potion, a gem, an armor, a weapon and a stack, each
/// generated by the item path and decoded by the client decoder.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_items_serialize_into_the_client_item_format() {
    let data = installed_loot();
    let mut loot = Loot::new(Arc::clone(&data), FORCED_SEED);
    let cases: [([u8; 4], Option<i32>); 9] = [
        (*b"gld ", Some(1234)),
        (*b"gld ", Some(0x1000)),
        (*b"hp1 ", None),
        (*b"gcv ", None),
        (*b"cap ", None),
        (*b"lea ", None),
        (*b"hax ", None),
        (*b"jav ", None),
        (*b"aqv ", None),
    ];
    for (i, (code, gold)) in cases.iter().enumerate() {
        let guid = loot.place(&mut crate::path::CollisionMap::default(), *code, (200 + i as i32, 300), 1, true, *gold).expect("placed");
        let item = loot.items[loot.find(guid).unwrap()].item.clone();
        let packet = serialize::item_packet(&data.tables, &item, action::ADD_TO_GROUND, 0)
            .unwrap_or_else(|| panic!("serializable {code:?}: {:?}", item.unported));
        check_wire_item(&data, &item, &packet, ItemAction::AddToGround);
    }
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// Check that zombie drops from installed treasure classes reach the client at their chosen
/// positions before the death update (0x69).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_zombie_kills_drop_treasure_onto_the_ground() {
    let rules = installed_rules();
    let data = installed_loot();
    let attacks: Vec<u32> = (30..1200).step_by(20).collect();
    let mut dropped = 0;
    let mut runs = Vec::new();
    for spawn_seed in 1..=12u32 {
        let mut config = encounter(rules.clone(), (103, 100), 1240, &attacks);
        config.spawns[0].seed = (0x1357_9BDF ^ spawn_seed.wrapping_mul(0x9E37_79B9), 666 + spawn_seed);
        config.loot = Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground: Vec::new(), carried: Vec::new() });
        let mut script = logon();
        for _ in &attacks {
            script.extend(left_skill_on(1, ZOMBIE_GUID));
        }
        let (stream, report) = serve(config, script);
        let all = packets(&stream);
        let log = format!("seed {spawn_seed}: {:?}\n{:#?}", report.ground_items, report.events);
        assert!(report.events.iter().any(|e| matches!(e, Event::Kill { victim: 1, .. })), "{log}");
        let death = all
            .iter()
            .position(|p| matches!(monsters::decode(p), Ok(Some((MonsterPacket::Action { action: 8, .. }, _)))))
            .expect("0x69 Death");
        let items: Vec<(usize, &Vec<u8>)> = all.iter().enumerate().filter(|(_, p)| p[0] == 0x9C).collect();
        let serialized_missing = report
            .events
            .iter()
            .filter(|e| matches!(e, Event::Unported { what: "item serialization (affix stat lists)", .. }))
            .count();
        assert_eq!(items.len() + serialized_missing, report.ground_items.len(), "{log}");
        if let Some((last, _)) = items.last() {
            assert_eq!(last + 1, death, "the drops and the death share one update pass\n{log}");
        }
        let mut previous_guid = u32::MAX;
        let mut previous_index = None;
        for (index, packet) in &items {
            assert!(*index < death, "drops precede the dying monster's update\n{log}");
            if let Some(p) = previous_index {
                assert_eq!(*index, p + 1, "one update pass\n{log}");
            }
            previous_index = Some(*index);
            let (decoded, _) = wire::decode_item_packet(packet).unwrap().unwrap();
            assert_eq!(decoded.action, ItemAction::AddToGround);
            assert!(decoded.item_id < previous_guid, "newest first\n{log}");
            previous_guid = decoded.item_id;
            let &(_, class_id, x, y) = report.ground_items.iter().find(|g| g.0 == decoded.item_id).expect("known guid");
            assert_eq!(decoded.item.location, Some(ItemLocation::Ground { x: x as u16, y: y as u16 }), "{log}");
            let row = data.tables.item(class_id).unwrap();
            assert_eq!(decoded.item.base, Some(ItemBase::Code(wire::ItemCode(row.code().to_le_bytes()))));
            assert_ne!(decoded.item.flags.unwrap().0 & 0x2000, 0, "ITEMFLAG_NEW on the first send\n{log}");
        }
        // Start at the victim's offset (2, 3) and use distinct nearest free cells for subsequent
        // drops.
        let victim = (103 + 2, 100 + 3);
        let mut cells: Vec<(i32, i32)> = report.ground_items.iter().map(|g| (g.2, g.3)).collect();
        if let Some(first) = cells.first() {
            assert!((first.0 - victim.0).abs() <= 1 && (first.1 - victim.1).abs() <= 1, "{log}");
        }
        cells.sort_unstable();
        cells.dedup();
        assert_eq!(cells.len(), report.ground_items.len(), "{log}");
        dropped += report.ground_items.len();
        runs.push((spawn_seed, report.ground_items.len(), items.len()));
    }
    assert!(dropped > 0, "no run dropped anything: {runs:?}");
    eprintln!("zombie drops per spawn seed (seed, created, sent): {runs:?}");
}

fn interact(unit_type: u32, guid: u32, to_cursor: u32) -> Vec<u8> {
    let mut out = vec![0x16];
    out.extend(unit_type.to_le_bytes());
    out.extend(guid.to_le_bytes());
    out.extend(to_cursor.to_le_bytes());
    out
}

/// Pick up two gold piles, a potion and a gem with 0x16. Check the first gold total (0x1E) and the
/// smaller second increase (0x19).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_picks_up_gold_a_potion_and_a_gem() {
    let data = installed_loot();
    let ground = vec![
        (*b"gld ", 101, 100, 1, Some(1234)),
        (*b"hp1 ", 100, 101, 1, None),
        (*b"gcv ", 99, 100, 1, None),
        (*b"gld ", 100, 99, 1, Some(100)),
    ];
    // The guids the item stream allocates for these placements.
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    let guids: Vec<u32> =
        ground.iter().map(|&(code, x, y, room, gold)| probe.place(&mut crate::path::CollisionMap::default(), code, (x, y), room, true, gold).unwrap()).collect();
    let config = EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: fixture_rules(),
        frames: 90,
        huffman: false,
        commands: vec![
            (10, Command::Interact { client: 0 }),
            (20, Command::Interact { client: 0 }),
            (30, Command::Interact { client: 0 }),
            (40, Command::Interact { client: 0 }),
            (50, Command::Interact { client: 0 }),
        ],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground, carried: Vec::new() }),
    };
    let mut script = logon();
    for &guid in &guids[..3] {
        script.extend(interact(4, guid, 0));
    }
    // A second pickup fails because the pile is gone.
    script.extend(interact(4, guids[0], 0));
    script.extend(interact(4, guids[3], 0));
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}", report.events, report.interactions);
    assert_eq!(report.placed, guids);
    assert_eq!(
        report.interactions.iter().map(|&(f, _, s)| (f, s)).collect::<Vec<_>>(),
        vec![(10, Status::Ok), (20, Status::Ok), (30, Status::Ok), (40, Status::BadTarget), (50, Status::Ok)],
        "{log}"
    );
    assert!(report.ground_items.is_empty(), "{log}");
    assert_eq!(report.gold, vec![(0, 1334)]);

    // Send four ground additions newest first.
    let adds: Vec<u32> = all
        .iter()
        .filter(|p| p[0] == 0x9C && p[1] == 0)
        .map(|p| u32::from_le_bytes(p[4..8].try_into().unwrap()))
        .collect();
    assert_eq!(adds, vec![guids[3], guids[2], guids[1], guids[0]], "{log}");

    let remove = |guid: u32| {
        let mut p = vec![0x0A, 4];
        p.extend(guid.to_le_bytes());
        all.iter().position(|q| *q == p).unwrap_or_else(|| panic!("0x0A for {guid}\n{log}"))
    };
    let player_tail = |op: u8| {
        let mut p = vec![op, 0, 0];
        p.extend(PLAYER_GUID.to_le_bytes());
        p.extend([0, 0, 0, 0]);
        p
    };
    let mut sound = vec![0x2C, 0];
    sound.extend(PLAYER_GUID.to_le_bytes());
    sound.extend(1u16.to_le_bytes());

    // The carried gold on the wire: only the vitals pass sends it (0x19, or 0x1D/0x1E/0x1F 14).
    let gold_at = |from: usize| {
        all.iter()
            .enumerate()
            .skip(from)
            .find(|(_, p)| p.len() == 2 && p[0] == 0x19 || p.len() > 1 && matches!(p[0], 0x1D..=0x1F) && p[1] == 14)
            .map(|(i, _)| i)
    };

    // Gold: removal and the sound; the vitals pass sends the new gold after the frame's
    // updates (1234 = 0x04D2 from 0 -> 0x1E), before the next pickup.
    let at = remove(guids[0]);
    assert_eq!(all[at + 1], sound, "{log}");
    let sent = gold_at(at).unwrap_or_else(|| panic!("the first gold\n{log}"));
    assert!(sent > at + 1 && sent < remove(guids[1]), "{log}");
    assert_eq!(all[sent], vec![0x1E, 14, 0xD2, 0x04], "{log}");
    assert_eq!(gold_at(sent + 1), Some(gold_at(remove(guids[3])).unwrap()), "one gold update per pile\n{log}");

    // The second pile: removal and the sound; a raise of 100 within 0xFE is the 0x19 delta.
    let at = remove(guids[3]);
    assert_eq!(all[at + 1], sound, "{log}");
    let sent = gold_at(at).unwrap_or_else(|| panic!("the second gold\n{log}"));
    assert_eq!(all[sent], vec![0x19, 100], "{log}");
    assert_eq!(gold_at(sent + 1), None, "{log}");

    // Potion removal precedes placement in belt slot 0, 0x47, 0x48 and sound.
    let carried = |guid: u32| report.carried.iter().find(|c| c.1 == guid).copied().expect("carried");
    let (_, _, _, potion_mode, slot, _) = carried(guids[1]);
    assert_eq!((potion_mode, slot), (2, 0), "auto-belted into the first column\n{log}");
    let at = remove(guids[1]);
    let potion_packet = all[at + 1].clone();
    let (decoded, _) = wire::decode_item_packet(&potion_packet).unwrap().unwrap();
    assert_eq!((decoded.action, decoded.item_id), (ItemAction::PutInBelt, guids[1]), "{log}");
    assert_eq!(decoded.item.mode, Some(ItemMode::InBelt));
    assert!(matches!(decoded.item.location, Some(ItemLocation::Stored { x: 0, y: 0, page: None, .. })), "{decoded:?}");
    assert_eq!(all[at + 2], player_tail(0x47));
    assert_eq!(all[at + 3], player_tail(0x48));
    assert_eq!(all[at + 4], sound, "{log}");

    // Gem removal precedes inventory placement at (9, 3), 0x47, 0x48 and sound.
    let (_, _, _, gem_mode, gx, gy) = carried(guids[2]);
    assert_eq!((gem_mode, gx, gy), (0, 9, 3), "{log}");
    let at = remove(guids[2]);
    let (decoded, _) = wire::decode_item_packet(&all[at + 1]).unwrap().unwrap();
    assert_eq!((decoded.action, decoded.item_id), (ItemAction::PutInContainer, guids[2]), "{log}");
    assert_eq!(decoded.item.mode, Some(ItemMode::Stored));
    let Some(ItemLocation::Stored { x: 9, y: 3, page: Some(_), .. }) = decoded.item.location else {
        panic!("grid cell (9, 3) on a page: {decoded:?}")
    };
    assert_eq!(all[at + 2], player_tail(0x47));
    assert_eq!(all[at + 3], player_tail(0x48));
    assert_eq!(all[at + 4], sound, "{log}");
    // The belted potion on the wire decodes as the server item at its belt slot.
    let mut potion = probe.items[probe.find(guids[1]).unwrap()].item.clone();
    potion.mode = 2;
    potion.page = crate::item::generate::PAGE_NONE;
    potion.pos = (0, 0);
    check_wire_item(&data, &potion, &potion_packet, ItemAction::PutInBelt);
}

fn use_item(guid: u32, use_merc: u32) -> Vec<u8> {
    let mut out = vec![0x26];
    out.extend(guid.to_le_bytes());
    out.extend(use_merc.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out
}

/// Mana regeneration at offset 0x3A in each 0xC4-byte `charstats.bin` record.
fn installed_mana_regen(class: usize) -> u8 {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let member = archives.read(crate::item::tables::CHARSTATS_MEMBER).unwrap().expect("charstats.bin");
    member.bytes[4 + class * 0xC4 + 0x3A]
}

/// Pick up and drink automatically belted healing and mana potions. Reusing the consumed item ID
/// must fail as a bad target.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_drinks_belt_potions() {
    let data = installed_loot();
    let ground = vec![(*b"hp1 ", 100, 101, 1, None), (*b"mp1 ", 101, 100, 1, None)];
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    let guids: Vec<u32> =
        ground.iter().map(|&(code, x, y, room, gold)| probe.place(&mut crate::path::CollisionMap::default(), code, (x, y), room, true, gold).unwrap()).collect();
    let mut client = host_client();
    const HALF: i32 = 0x200 << 8;
    {
        let unit = client.client.unit.as_mut().unwrap();
        unit.hitpoints = HALF;
        unit.last_sent_hp_pct = crate::egress::vitals::hp_percent128(unit);
        unit.charstats_mana_regen = Some(installed_mana_regen(4));
    }
    let config = EncounterHost {
        clients: vec![client],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: fixture_rules(),
        frames: 240,
        huffman: false,
        commands: vec![
            (10, Command::Interact { client: 0 }),
            (20, Command::Interact { client: 0 }),
            (30, Command::UseBelt { client: 0 }),
            (40, Command::UseBelt { client: 0 }),
            (50, Command::UseBelt { client: 0 }),
        ],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground, carried: Vec::new() }),
    };
    let mut script = logon();
    for &guid in &guids {
        script.extend(interact(4, guid, 0));
    }
    script.extend(use_item(guids[0], 0));
    script.extend(use_item(guids[1], 0));
    script.extend(use_item(guids[0], 0));
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}\n{:#?}", report.events, report.interactions, report.belt_uses);
    assert_eq!(
        report.belt_uses.iter().map(|&(f, _, s)| (f, s)).collect::<Vec<_>>(),
        vec![(30, Status::Ok), (40, Status::Ok), (50, Status::BadTarget)],
        "{log}"
    );
    assert!(report.carried.is_empty(), "both potions consumed\n{log}");
    assert!(!report.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");

    // Each potion clears the spell icon before belt removal, in drinking order.
    let mut drink_at = Vec::new();
    for &guid in &guids {
        let mut cursor = vec![0x3F, 0xFF];
        cursor.extend(guid.to_le_bytes());
        cursor.extend([0xFF, 0xFF]);
        let at = all.iter().position(|p| *p == cursor).unwrap_or_else(|| panic!("0x3F for {guid}\n{log}"));
        let (decoded, _) = wire::decode_item_packet(&all[at + 1]).unwrap().unwrap();
        assert_eq!((decoded.action, decoded.item_id), (ItemAction::RemoveFromBelt, guid), "{log}");
        assert_ne!(decoded.item.flags.unwrap().0 & flag::REMOVED, 0, "ITEMFLAG_REMOVED {log}");
        assert_eq!(decoded.item.mode, Some(ItemMode::InBelt));
        drink_at.push(at);
    }
    assert!(drink_at[0] < drink_at[1]);
    assert_eq!(all.iter().filter(|p| p[0] == 0x3F).count(), 2, "{log}");

    let state_on = |state: u8, bits: &[u8]| {
        let mut p = vec![0xA8, 0];
        p.extend(PLAYER_GUID.to_le_bytes());
        p.push(8 + bits.len() as u8);
        p.push(state);
        p.extend(bits);
        p
    };
    let state_off = |state: u8| {
        let mut p = vec![0xA9, 0];
        p.extend(PLAYER_GUID.to_le_bytes());
        p.push(state);
        p
    };
    // Health regeneration has no transmitted bits, so the state carries only the 0x1FF terminator.
    let on = state_on(100, &[0xFF, 0x01]);
    let on_at = all.iter().position(|p| *p == on).unwrap_or_else(|| panic!("0xA8 healthpot\n{log}"));
    assert!(drink_at[0] < on_at && on_at < drink_at[1], "{log}");
    // The player's first update also sends alignment state 105.
    assert_eq!(all.iter().filter(|p| p[0] == 0xA8 && p[7] == 105).count(), 1, "{log}");
    assert_eq!(all.iter().filter(|p| p[0] == 0xA8 && p[7] != 105).count(), 1, "{log}");
    let mana_off = all.iter().position(|p| *p == state_off(106)).unwrap_or_else(|| panic!("0xA9 manapot\n{log}"));
    let health_off = all.iter().position(|p| *p == state_off(100)).unwrap_or_else(|| panic!("0xA9 healthpot\n{log}"));
    assert!(drink_at[1] < mana_off && mana_off < health_off, "{log}");
    assert_eq!(all.iter().filter(|p| p[0] == 0xA9).count(), 2, "{log}");

    // Roll against vitality 25 before checking the chance to double healing. The Barbarian's class
    // bonus doubles the base gain over 192 frames. Expiration at frame 222 runs before that frame's
    // regeneration, leaving 191 healing ticks from frame 31.
    let mut seed = crate::seed::Seed::from_words(0x0BAD_F00D, 666);
    let r = seed.draw_below(25);
    let roll = seed.draw_below(100);
    let total = if roll < r >> 1 { 30 << 8 << 2 } else { 30 << 8 << 1 };
    assert_eq!(report.final_hitpoints, vec![HALF + total / 192 * 191], "r {r} roll {roll}\n{log}");
    assert_eq!(report.final_mana, vec![0x20 << 8], "{log}");
}

/// Compact column 0 from rows 1 and 3 to 0 and 1. Both moves queue stat updates (0x15) alongside
/// 0x47 and 0x48. Column 1 stays put.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_belt_column_sorts_down() {
    let data = installed_loot();
    let mut loot = Loot::new(Arc::clone(&data), FORCED_SEED);
    let mut belt = Vec::new();
    for (slot, code) in [(4, *b"hp1 "), (12, *b"mp1 "), (1, *b"hp1 ")] {
        let guid = loot.place(&mut crate::path::CollisionMap::default(), code, (100, 100), 1, true, None).unwrap();
        let mut item = loot.items.remove(loot.find(guid).unwrap()).item;
        item.mode = 2;
        item.page = crate::item::generate::PAGE_NONE;
        item.pos = (slot, 0);
        belt.push(item);
    }
    let guids: Vec<u32> = belt.iter().map(|i| i.guid).collect();
    loot.inventory(0).items = belt;
    crate::item::belt_use::sort_belt_column(loot.inventory(0), 0);
    let inv = loot.inventory(0);
    let slots: Vec<(u32, i32, u32)> = inv.items.iter().map(|i| (i.guid, i.pos.0, i.flags & (flag::SORTED | flag::RELOAD))).collect();
    let sorted = flag::SORTED | flag::RELOAD;
    assert_eq!(slots, vec![(guids[2], 1, 0), (guids[0], 0, sorted), (guids[1], 4, sorted)]);
    assert!(inv.refresh);
    let packets = loot.player_packets(0, PLAYER_GUID);
    let stats: Vec<&Vec<u8>> = packets.iter().filter(|p| p[0] == 0x9D).collect();
    assert_eq!(stats.len(), 2, "{packets:02x?}");
    // Send queued items in insertion order.
    for (packet, &guid) in stats.iter().zip([guids[0], guids[1]].iter()) {
        let (decoded, len) = wire::decode_item_packet(packet).unwrap().expect("whole 0x9D");
        assert_eq!(len, packet.len());
        assert_eq!((decoded.action, decoded.item_id), (ItemAction::UpdateStats, guid), "{packet:02x?}");
        // [0x9D][action][size][component][item guid][owner type][owner guid]
        assert_eq!(packet[8], 0, "owner type player");
        assert_eq!(u32::from_le_bytes(packet[9..13].try_into().unwrap()), PLAYER_GUID);
    }
    assert!(packets.iter().any(|p| p[0] == 0x47) && packets.iter().any(|p| p[0] == 0x48), "{packets:02x?}");
    loot.end_frame();
    // Frame cleanup clears reload but preserves the sorted flag.
    let flags: Vec<u32> = loot.inventory(0).items.iter().map(|i| i.flags & (flag::SORTED | flag::RELOAD)).collect();
    assert_eq!(flags, vec![0, flag::SORTED, flag::SORTED], "end-of-update flags");
}

/// Identified compact healing potion records for belt cells 0 and 1.
const EXPECTED_BELT_CELL: [[u8; 14]; 2] = [
    [0x4a, 0x4d, 0x10, 0x00, 0xa0, 0x00, 0x02, 0x08, 0x00, 0x80, 0x06, 0x17, 0x03, 0x02],
    [0x4a, 0x4d, 0x10, 0x00, 0xa0, 0x00, 0x02, 0x08, 0x02, 0x80, 0x06, 0x17, 0x03, 0x02],
];

/// Pick up a zombie drop and two potions, consume one and rejoin after saving. Compare the
/// remaining item records and verify that another save preserves the list.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_zombie_loot_survives_a_save_and_restart() {
    let rules = installed_rules();
    let data = installed_loot();
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let ground = vec![(*b"hp1 ", 99, 101, 1, None), (*b"hp1 ", 100, 101, 1, None)];
    let attacks: Vec<u32> = (30..1200).step_by(20).collect();
    // The offset drop is within the pickup distance of four.
    const ZOMBIE_AT: (i32, i32) = (101, 98);
    let loot_config = |carried| LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground: ground.clone(), carried };

    // Probe: the first spawn seed whose kill drops a compact, non-gold item in pickup range.
    let mut chosen = None;
    let mut runs = Vec::new();
    for spawn_seed in 1..=24u32 {
        let mut config = encounter(rules.clone(), ZOMBIE_AT, 1240, &attacks);
        config.spawns[0].seed = (0x1357_9BDF ^ spawn_seed.wrapping_mul(0x9E37_79B9), 666 + spawn_seed);
        config.loot = Some(loot_config(Vec::new()));
        let mut script = logon();
        for _ in &attacks {
            script.extend(left_skill_on(1, ZOMBIE_GUID));
        }
        let (_, report) = serve(config, script);
        let Some(kill) = report.events.iter().find_map(|e| match e {
            Event::Kill { frame, victim: 1, .. } => Some(*frame),
            _ => None,
        }) else {
            continue;
        };
        let drop = report.ground_items.iter().find(|&&(guid, class_id, x, y)| {
            let row = data.tables.item(class_id).unwrap();
            !report.placed.contains(&guid)
                && row.compact_save()
                && !data.tables.is_a(class_id, item_type::GOLD)
                && !data.tables.is_a(class_id, item_type::SCROLL)
                && !data.tables.is_a(class_id, item_type::BOOK)
                && distance_between(((100, 100), 2), ((x, y), 1)) <= 4
        });
        runs.push((
            spawn_seed,
            kill,
            report
                .ground_items
                .iter()
                .filter(|g| !report.placed.contains(&g.0))
                .map(|&(_, class_id, x, y)| {
                    let row = data.tables.item(class_id).unwrap();
                    (String::from_utf8_lossy(&row.code().to_le_bytes()).into_owned(), row.compact_save(), (x, y), distance_between(((100, 100), 2), ((x, y), 1)))
                })
                .collect::<Vec<_>>(),
        ));
        if let Some(&(guid, class_id, _, _)) = drop {
            chosen = Some((spawn_seed, kill, guid, class_id));
            break;
        }
    }
    let (spawn_seed, kill, drop_guid, drop_class) = chosen.unwrap_or_else(|| panic!("no compact drop in range: {runs:?}"));
    eprintln!("zombie loot across a save: spawn seed {spawn_seed}, kill frame {kill}, drop class {drop_class}");
    // With no matching potion column, the first item needs AutoBelt as well
    // as a belt-compatible type. A stamina potion can be placed manually.
    let drop_row = data.tables.item(drop_class).unwrap();
    let starts_belt = drop_row.auto_belt()
        && drop_row.inv_width() == 1
        && drop_row.inv_height() == 1
        && data.tables.item_type_row(drop_row.item_type()).is_some_and(|t| t.beltable());

    // The session: the same fight, then pick up the drop and both potions, drink the second.
    let fight: Vec<u32> = attacks.iter().copied().filter(|&f| f <= kill).collect();
    let mut config = encounter(rules.clone(), ZOMBIE_AT, kill + 70, &fight);
    config.spawns[0].seed = (0x1357_9BDF ^ spawn_seed.wrapping_mul(0x9E37_79B9), 666 + spawn_seed);
    config.loot = Some(loot_config(Vec::new()));
    for (offset, command) in [
        (10, Command::Interact { client: 0 }),
        (20, Command::Interact { client: 0 }),
        (30, Command::Interact { client: 0 }),
        (40, Command::UseBelt { client: 0 }),
    ] {
        config.commands.push((kill + offset, command));
    }
    let mut script = logon();
    for _ in &fight {
        script.extend(left_skill_on(1, ZOMBIE_GUID));
    }
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    let placed: Vec<u32> =
        ground.iter().map(|&(code, x, y, room, gold)| probe.place(&mut crate::path::CollisionMap::default(), code, (x, y), room, true, gold).unwrap()).collect();
    let potion_version = probe.items[probe.find(placed[0]).unwrap()].item.version;
    script.extend(interact(4, drop_guid, 0));
    script.extend(interact(4, placed[0], 0));
    script.extend(interact(4, placed[1], 0));
    script.extend(use_item(placed[1], 0));
    let (_, session) = serve(config, script);
    let log = format!("seed {spawn_seed} kill {kill}\n{:#?}\n{:#?}\n{:#?}", session.events, session.interactions, session.belt_uses);
    assert_eq!(session.placed, placed);
    assert!(session.events.iter().any(|e| matches!(e, Event::Kill { victim: 1, frame, .. } if *frame == kill)), "{log}");
    assert_eq!(session.interactions.iter().map(|i| i.2).collect::<Vec<_>>(), vec![Status::Ok; 3], "{log}");
    assert_eq!(session.belt_uses.iter().map(|u| u.2).collect::<Vec<_>>(), vec![Status::Ok], "{log}");
    let kept: Vec<(u32, i32, u8, i32, i32)> =
        session.carried.iter().map(|&(_, guid, class_id, mode, x, y)| (guid, class_id, mode, x, y)).collect();
    assert_eq!(kept.iter().map(|k| k.0).collect::<Vec<_>>(), vec![drop_guid, placed[0]], "{log}");
    use crate::item::generate::mode;
    assert_eq!(kept[0].2, if starts_belt { mode::BELT } else { mode::CONTAINER }, "first drop placement\n{log}");
    let potion_slot = i32::from(starts_belt);
    assert_eq!((kept[1].2, kept[1].3), (mode::BELT, potion_slot), "the kept potion's belt cell\n{log}");

    // Save the player list in inventory order on leaving.
    let (_, list) = session.saved_lists.iter().find(|l| l.0 == 0).cloned().expect("saved list");
    assert_eq!(&list[..4], &[b'J', b'M', 2, 0]);
    let base = character.empty_save("Encounter", 4, true).unwrap();
    let gold = session.gold.iter().find(|g| g.0 == 0).map_or(0, |g| g.1);
    let d2s = character.write_with_carried(&base, true, &list, gold, 0).unwrap();
    let (range, records) = character.player_items(&d2s).unwrap();
    assert_eq!(&d2s[range.clone()], &list[..], "MakeSaveFile writes the list as SaveSerializeInventoryItems built it");
    assert!(d2s[range.end..].starts_with(b"JM\0\0"), "an empty corpse list follows");
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].code, data.tables.item(drop_class).unwrap().code().to_le_bytes());
    assert_eq!(records[1].code, *b"hp1 ");
    assert_eq!((records[1].mode, records[1].x), (2, potion_slot as u32));
    // Check the kept potion's identified, compact and just-saved flags. Preserve the format
    // assigned during creation.
    assert_eq!(records[1].format, u32::from(potion_version));
    let mut expected = EXPECTED_BELT_CELL[potion_slot as usize];
    expected[6] = potion_version as u8;
    expected[7] = expected[7] & !3 | (potion_version >> 8) as u8 & 3;
    let hp1_record = &list[list.len() - 14..];
    assert_eq!(hp1_record, &expected, "{hp1_record:02x?}");

    // Restart: a fresh host loads the save and the client rejoins.
    let mut config = EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: rules.clone(),
        frames: 10,
        huffman: false,
        commands: Vec::new(),
        loot: Some(loot_config(vec![(0, records.clone(), gold)])),
    };
    config.loot.as_mut().unwrap().ground = Vec::new();
    let (stream, restarted) = serve(config, logon());
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}", restarted.events, restarted.carried);
    assert!(!restarted.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");
    assert_eq!(restarted.carried.len(), 2, "{log}");
    let sent: Vec<(ItemAction, u32, Option<ItemLocation>)> = all
        .iter()
        .filter(|p| p[0] == 0x9C)
        .map(|p| {
            let (decoded, _) = wire::decode_item_packet(p).unwrap().unwrap();
            (decoded.action, decoded.item_id, decoded.item.location)
        })
        .collect();
    // Updates follow insertion order, first the drop and then the potion.
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!((sent[1].0, sent[1].1), (ItemAction::PutInBelt, restarted.carried[1].1), "{sent:?}");
    let drop_action = if records[0].mode == 2 { ItemAction::PutInBelt } else { ItemAction::PutInContainer };
    assert_eq!((sent[0].0, sent[0].1), (drop_action, restarted.carried[0].1), "{sent:?}");
    for (saved, restored) in records.iter().zip(&restarted.carried) {
        assert_eq!((u32::from(restored.3), restored.4 as u32, restored.5 as u32), (saved.mode, saved.x, if saved.mode == 2 { 0 } else { saved.y }));
    }
    assert_eq!(restarted.gold, vec![(0, gold)]);
    // The restarted host saves the same list.
    let (_, again) = restarted.saved_lists.iter().find(|l| l.0 == 0).cloned().expect("saved list");
    assert_eq!(again, list);
}

/// Pick up a gem to the cursor with 0x16. A busy hand prevents both ruby and gold pickup.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_picks_items_to_the_cursor() {
    let data = installed_loot();
    let ground = vec![(*b"gcv ", 99, 100, 1, None), (*b"gcr ", 100, 101, 1, None), (*b"gld ", 101, 100, 1, Some(77))];
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    let guids: Vec<u32> =
        ground.iter().map(|&(code, x, y, room, gold)| probe.place(&mut crate::path::CollisionMap::default(), code, (x, y), room, true, gold).unwrap()).collect();
    let config = EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: fixture_rules(),
        frames: 40,
        huffman: false,
        commands: vec![
            (10, Command::Interact { client: 0 }),
            (20, Command::Interact { client: 0 }),
            (30, Command::Interact { client: 0 }),
        ],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground, carried: Vec::new() }),
    };
    let mut script = logon();
    for &guid in &guids {
        script.extend(interact(4, guid, 1));
    }
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}", report.events, report.interactions);
    assert_eq!(report.interactions.iter().map(|i| i.2).collect::<Vec<_>>(), vec![Status::Ok; 3], "{log}");
    assert!(!report.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");
    assert_eq!(report.carried.iter().map(|c| (c.1, c.3)).collect::<Vec<_>>(), vec![(guids[0], 4)], "{log}");
    assert_eq!(report.ground_items.iter().map(|g| g.0).collect::<Vec<_>>(), vec![guids[1], guids[2]], "{log}");
    assert_eq!(report.gold, vec![(0, 0)]);
    let mut removal = vec![0x0A, 4];
    removal.extend(guids[0].to_le_bytes());
    let at = all.iter().position(|p| *p == removal).unwrap_or_else(|| panic!("0x0A\n{log}"));
    let (decoded, _) = wire::decode_item_packet(&all[at + 1]).unwrap().unwrap();
    // Pickup action 1 clears both static coordinates.
    assert_eq!((decoded.action, decoded.item_id), (ItemAction::GroundToCursor, guids[0]), "{log}");
    assert_eq!(decoded.item.mode, Some(ItemMode::OnCursor));
    assert!(matches!(decoded.item.location, Some(ItemLocation::Stored { x: 0, y: 0, .. })), "{decoded:?}");
    assert_eq!((all[at + 2][0], all[at + 3][0], all[at + 4][0]), (0x47, 0x48, 0x2C), "{log}");
    let mut ruby = vec![0x0A, 4];
    ruby.extend(guids[1].to_le_bytes());
    assert!(!all.contains(&ruby), "{log}");
    assert!(!all.iter().any(|p| p[0] == 0x1D && p[1] == 14), "{log}");
    assert_eq!(all.iter().filter(|p| p[0] == 0x0A).count(), 1, "{log}");
}

/// Rejoin twice with extended items and check that each reload preserves the equipment, storage and
/// socket updates.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_extended_items_rejoin_after_a_restart() {
    use crate::item::generate::mode;

    const GOLD: i32 = 4321;
    let rules = installed_rules();
    let data = installed_loot();
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let placed = crate::item::affix_tests::every_placement_fixture(&data);
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    probe.inventory(0).items = placed.clone();
    let list = probe.carried_item_list(0);
    assert!(probe.unported.is_empty(), "{:?}", probe.unported);
    let base = character.empty_save("Encounter", 4, true).unwrap();
    let equipped = placed.iter().filter(|i| i.mode == mode::EQUIPMENT).count();

    let mut save = character.write_with_carried(&base, true, &list, GOLD, 0).unwrap();
    for run in ["first host", "restarted host"] {
        let (range, records) = character.player_items(&save).unwrap();
        assert_eq!(&save[range], &list[..], "{run}");
        assert_eq!(records.len(), placed.len() + 1, "{run}: the socket filler is its own record after the parent");
        let config = EncounterHost {
            clients: vec![host_client()],
            players: vec![player_spec()],
            spawns: Vec::new(),
            rules: rules.clone(),
            frames: 10,
            huffman: false,
            commands: Vec::new(),
            loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground: Vec::new(), carried: vec![(0, records.clone(), GOLD)] }),
        };
        let (stream, report) = serve(config, logon());
        let all = packets(&stream);
        let log = format!("{run}\n{:#?}\n{:#?}", report.events, report.carried);
        let unported: Vec<&str> = report
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Unported { what, .. } => Some(*what),
                _ => None,
            })
            .collect();
        let _ = equipped;
        assert!(unported.is_empty(), "{log}");
        assert_eq!(report.carried.len(), placed.len(), "{log}");

        let sent: Vec<_> = all
            .iter()
            .filter(|p| p[0] == 0x9C || p[0] == 0x9D)
            .map(|p| {
                let (decoded, len) = wire::decode_item_packet(p).unwrap().expect("whole packet");
                assert_eq!(len, p.len(), "{run} {p:02x?}");
                decoded
            })
            .collect();
        // Each filler follows its parent as 0x9D action 0x13 with the parent item (type 4) as
        // owner.
        let filler_at = sent.iter().position(|d| d.action == ItemAction::ItemInSocket).expect("the socket filler packet");
        assert_eq!(sent.iter().filter(|d| d.action == ItemAction::ItemInSocket).count(), 1, "{log}");
        let (parent, filler) = (&sent[filler_at - 1], &sent[filler_at]);
        assert_eq!(filler.opcode, 0x9D);
        assert_eq!(filler.owner.map(|o| (o.unit_type, o.unit_id)), Some((4, parent.item_id)), "{run}");
        assert_eq!(filler.item.base, Some(ItemBase::Code(wire::ItemCode(*b"gcv "))), "{run}");
        assert_eq!(filler.item.mode, Some(ItemMode::Socketed), "{run}");
        assert_eq!(parent.item.complete.as_ref().map(|c| c.sockets_filled), Some(1), "{run}");
        let sent: Vec<_> = sent.into_iter().filter(|d| d.action != ItemAction::ItemInSocket).collect();
        assert_eq!(sent.len(), placed.len(), "{log}");
        // Restoration queues updates in record order.
        let roots: Vec<_> = records.iter().filter(|r| r.mode != d2_items::item_codec::MODE_SOCKETED).collect();
        assert_eq!(roots.len(), report.carried.len(), "{log}");
        for ((decoded, carried), record) in sent.iter().zip(report.carried.iter()).zip(roots.iter()) {
            let &(_, guid, class_id, item_mode, x, y) = carried;
            let row = data.tables.item(class_id).unwrap();
            let what = format!("{run} {:?}", row.code().to_le_bytes());
            assert_eq!(record.code, row.code().to_le_bytes(), "{what}");
            assert_eq!(decoded.item_id, guid, "{what}");
            assert_eq!(decoded.item.base, Some(ItemBase::Code(wire::ItemCode(row.code().to_le_bytes()))), "{what}");
            let body = record.body_loc as u8;
            let source = placed
                .iter()
                .find(|i| {
                    i.code == row.code()
                        && i.mode == item_mode
                        && i.pos == (x, y)
                        && (item_mode != mode::EQUIPMENT || i.body_loc == body)
                        && (item_mode != mode::CONTAINER || u32::from(i.page) + 1 == record.page)
                })
                .expect("a placed item");
            let Some(ItemLocation::Stored { body_loc, x: cell_x, y: cell_y, page }) = decoded.item.location else {
                panic!("stored location {what}")
            };
            match item_mode {
                mode::CONTAINER => {
                    assert_eq!((decoded.opcode, decoded.action), (0x9C, ItemAction::PutInContainer), "{what}");
                    let want = match source.page {
                        0 => InvPage::Inventory,
                        3 => InvPage::Cube,
                        _ => InvPage::Stash,
                    };
                    assert_eq!((i32::from(cell_x), i32::from(cell_y), page), (x, y, Some(want)), "{what}");
                }
                mode::EQUIPMENT => {
                    assert_eq!((decoded.opcode, decoded.action), (0x9D, ItemAction::Equip), "{what}");
                    assert_eq!((body_loc.raw(), cell_x, cell_y), (source.body_loc, source.body_loc, 0), "{what}");
                    assert_eq!(page, None, "{what}");
                }
                mode::CURSOR => {
                    assert_eq!((decoded.opcode, decoded.action), (0x9C, ItemAction::ToCursor), "{what}");
                }
                other => panic!("unexpected restored mode {other} {what}"),
            }
            const QUALITIES: [ItemQuality; 9] = [
                ItemQuality::Inferior,
                ItemQuality::Normal,
                ItemQuality::Superior,
                ItemQuality::Magic,
                ItemQuality::Set,
                ItemQuality::Rare,
                ItemQuality::Unique,
                ItemQuality::Crafted,
                ItemQuality::Tempered,
            ];
            let quality = decoded.item.complete.as_ref().map(|c| c.quality);
            assert_eq!(quality, QUALITIES.get(source.quality as usize - 1).copied(), "{what}");
        }
        assert_eq!(report.gold, vec![(0, GOLD)], "{log}");
        let (_, again) = report.saved_lists.iter().find(|l| l.0 == 0).cloned().expect("saved list");
        assert_eq!(again, list, "{run}: the leave save writes the original list");
        save = character.write_with_carried(&base, true, &again, GOLD, 0).unwrap();
    }
}

/// Test automatic walking for distant inventory and cursor pickups. The controlling client receives
/// no movement echo (0x0F or 0x10).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_walks_to_far_items_before_the_pickup() {
    let data = installed_loot();
    let ground = vec![(*b"gcv ", 110, 100, 1, None), (*b"gcr ", 112, 106, 1, None)];
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    let guids: Vec<u32> =
        ground.iter().map(|&(code, x, y, room, gold)| probe.place(&mut crate::path::CollisionMap::default(), code, (x, y), room, true, gold).unwrap()).collect();
    let config = EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: fixture_rules(),
        frames: 90,
        huffman: false,
        commands: vec![(10, Command::Interact { client: 0 }), (50, Command::Interact { client: 0 })],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground, carried: Vec::new() }),
    };
    let mut script = logon();
    script.extend(interact(4, guids[0], 0));
    script.extend(interact(4, guids[1], 1));
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}\n{:?}", report.events, report.interactions, report.tracks);
    assert_eq!(report.interactions.iter().map(|&(f, _, s)| (f, s)).collect::<Vec<_>>(), vec![(10, Status::Ok), (50, Status::Ok)], "{log}");
    assert!(!report.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");
    assert!(report.ground_items.is_empty(), "{log}");
    let carried = |guid: u32| report.carried.iter().find(|c| c.1 == guid).copied().unwrap_or_else(|| panic!("carried {guid}\n{log}"));
    assert_eq!(carried(guids[0]).3, 0, "the gem goes to the inventory\n{log}");
    assert_eq!(carried(guids[1]).3, 4, "the ruby goes to the cursor\n{log}");

    // Read Barbarian run velocity and stamina drain from the installed class row.
    let row = &data.charstats[4 * 0xC4..5 * 0xC4];
    let (walk, run, run_drain) = (i32::from(row[0x40]), i32::from(row[0x41]), i32::from(row[0x42]));
    let walk_velocity = walk << 8;
    let run_velocity = walk_velocity * (run * 100 / walk).max(0x19) / 100;
    let step = (run_velocity * 0x400) >> 6;
    // The first walk runs straight along x from the subtile centre of (100, 100).
    let first: Vec<_> = report.tracks.iter().filter(|t| (11..50).contains(&t.0)).collect();
    let max_stamina = 0x80 << 8;
    // Running costs twice the class drain each frame, including arrival.
    let run_frames: Vec<_> = first.iter().filter(|t| t.3 == max_stamina - 2 * run_drain * (t.0 as i32 - 10)).collect();
    let running = run_frames.len() as i64;
    assert_eq!(run_frames.last().map(|t| t.0), Some(10 + running as u32), "consecutive Run frames from frame 11
{log}");
    // Before the arrival frame (whose last step snaps to the path point) x advances by the step.
    for t in &run_frames[..run_frames.len().saturating_sub(1)] {
        let k = i64::from(t.0 - 10);
        let x = ((100i64 << 16) + 0x8000 + k * i64::from(step)) >> 16;
        assert_eq!(t.2, (x as u32, 100), "frame {} run step {k}
{log}", t.0);
    }
    assert!(running >= 8, "at least 8 Run frames before the arrival\n{log}");
    let arrival = first.iter().find(|t| t.0 == 10 + running as u32).expect("arrival frame").2;
    assert!(crate::monster::live::distance_between(((arrival.0 as i32, arrival.1 as i32), 2), ((110, 100), 1)) <= 4, "{log}");
    assert!(!report.tracks.iter().any(|t| (t.0 < 11) && t.2 != (100, 100)), "{log}");

    let removal = |guid: u32| {
        let mut p = vec![0x0A, 4];
        p.extend(guid.to_le_bytes());
        all.iter().position(|q| *q == p).unwrap_or_else(|| panic!("0x0A for {guid}\n{log}"))
    };
    let at = removal(guids[0]);
    let (decoded, _) = wire::decode_item_packet(&all[at + 1]).unwrap().unwrap();
    assert_eq!((decoded.action, decoded.item_id), (ItemAction::PutInContainer, guids[0]), "{log}");
    let at = removal(guids[1]);
    let (decoded, _) = wire::decode_item_packet(&all[at + 1]).unwrap().unwrap();
    assert_eq!((decoded.action, decoded.item_id), (ItemAction::GroundToCursor, guids[1]), "{log}");
    let own_move = |p: &Vec<u8>| matches!(p[0], 0x0F | 0x10) && p.len() > 5 && p[1] == 0 && p[2..6] == PLAYER_GUID.to_le_bytes();
    assert!(!all.iter().any(own_move), "{log}");
}

/// Write `(value, width)` fields least significant bit first.
fn bit_stream(fields: &[(u32, u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0usize;
    for &(value, width) in fields {
        for bit in 0..width {
            if at / 8 == out.len() {
                out.push(0);
            }
            if value >> bit & 1 != 0 {
                out[at / 8] |= 1 << (at % 8);
            }
            at += 1;
        }
    }
    out
}

fn state_message(opcode: u8, unit_type: u8, guid: u32, state: u8, stats: Option<&[(u32, u32)]>) -> Vec<u8> {
    let mut p = vec![opcode, unit_type];
    p.extend(guid.to_le_bytes());
    if let Some(stats) = stats {
        let mut fields = stats.to_vec();
        fields.push((0x1FF, 9));
        let body = bit_stream(&fields);
        p.push(8 + body.len() as u8);
        p.push(state);
        p.extend(body);
    } else {
        p.push(state);
    }
    p
}

const MERC_GUID: u32 = 0x30;

/// Load four belt potions from a save because the first three do not automatically belt on pickup.
/// Apply poison and cold, then drink stamina, antidote and thawing potions. Check removal before
/// replacement, the 750-frame buffs and stamina up to one fixed-point unit above maximum.
///
/// Target the hireling with healing. Its regeneration restarts and the state carries only a
/// terminator before expiring after 192 frames.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_drinks_buff_potions_and_feeds_the_hireling() {
    use crate::item::generate::{PAGE_NONE, mode};
    let data = installed_loot();
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let character = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    for (slot, code) in [*b"vps ", *b"yps ", *b"wms ", *b"hp1 "].into_iter().enumerate() {
        let guid = probe.place(&mut crate::path::CollisionMap::default(), code, (100, 100), 1, true, None).unwrap();
        let index = probe.find(guid).unwrap();
        let mut item = probe.take_from_ground(&mut crate::path::CollisionMap::default(), index);
        item.mode = mode::BELT;
        item.page = PAGE_NONE;
        item.pos = (slot as i32, 0);
        probe.inventory(0).items.push(item);
    }
    let list = probe.carried_item_list(0);
    let save = character.write_with_carried(&character.empty_save("Encounter", 4, true).unwrap(), true, &list, 0, 0).unwrap();
    let (_, records) = character.player_items(&save).unwrap();
    // The guids the restore allocates, by belt slot.
    let mut restored = Loot::new(Arc::clone(&data), FORCED_SEED);
    restored.restore_carried(0, &records, 0);
    let guids: Vec<u32> = (0..4).map(|slot| restored.inventory(0).items.iter().find(|i| i.pos.0 == slot).expect("belted").guid).collect();
    let mut client = host_client();
    client.client.unit.as_mut().unwrap().stamina = 0x20 << 8;
    let mut rules = fixture_rules();
    rules.states = StateRules::parse(&read_member(&mut archives, STATES_MEMBER), &read_member(&mut archives, ITEMSTATCOST_MEMBER)).unwrap();
    let (player, merc) = (0, 1);
    let config = EncounterHost {
        clients: vec![client],
        players: vec![player_spec()],
        // Beyond the fixture zombie's 20-subtile charge range.
        spawns: vec![SpawnSpec { guid: MERC_GUID, x: 130, y: 100, seed: (0x1357_9BDF, 666), room: 1, class: None, creation_level: None }],
        rules,
        frames: 840,
        huffman: false,
        commands: vec![
            (45, Command::Hire { client: 0, unit: merc }),
            (50, Command::TimedState { source: merc, target: player, state: 2, frames: 400 }),
            (50, Command::TimedState { source: merc, target: player, state: 11, frames: 400 }),
            (60, Command::UseBelt { client: 0 }),
            (70, Command::UseBelt { client: 0 }),
            (80, Command::UseBelt { client: 0 }),
            (90, Command::UseBelt { client: 0 }),
        ],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground: Vec::new(), carried: vec![(0, records, 0)] }),
    };
    let mut script = logon();
    for (i, &guid) in guids.iter().enumerate() {
        script.extend(use_item(guid, u32::from(i == 3)));
    }
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}", report.events, report.belt_uses);
    assert_eq!(
        report.belt_uses.iter().map(|&(f, _, s)| (f, s)).collect::<Vec<_>>(),
        vec![(60, Status::Ok), (70, Status::Ok), (80, Status::Ok), (90, Status::Ok)],
        "{log}"
    );
    assert!(report.carried.is_empty(), "all four consumed\n{log}");
    assert!(!report.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");
    assert!(!all.iter().any(|p| p[0] == 0x7C), "{log}");

    let player_state = |op: u8, state: u8, stats: Option<&[(u32, u32)]>| state_message(op, 0, PLAYER_GUID, state, stats);
    let find = |p: &Vec<u8>| all.iter().position(|q| q == p).unwrap_or_else(|| panic!("{p:02x?} missing\n{log}"));
    // The monster's lists on the player: no stats (0xA7).
    let poison_on = find(&player_state(0xA7, 2, None));
    let cold_on = find(&player_state(0xA7, 11, None));
    let stamina_on = find(&player_state(0xA8, 180, Some(&[(28, 9), (5000, 16)])));
    let poison_off = find(&player_state(0xA9, 2, None));
    let antidote_on = find(&player_state(0xA8, 178, Some(&[(45, 9), (50, 9), (46, 9), (10, 9)])));
    let cold_off = find(&player_state(0xA9, 11, None));
    let thawing_on = find(&player_state(0xA8, 179, Some(&[(43, 9), (50, 9), (44, 9), (10, 9)])));
    let stamina_off = find(&player_state(0xA9, 180, None));
    let antidote_off = find(&player_state(0xA9, 178, None));
    let thawing_off = find(&player_state(0xA9, 179, None));
    let order = [poison_on.min(cold_on), stamina_on, poison_off, antidote_on, cold_off, thawing_on, stamina_off, antidote_off, thawing_off];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}\n{log}");
    assert_eq!(poison_off + 1, antidote_on, "{log}");
    assert_eq!(cold_off + 1, thawing_on, "{log}");

    // The stamina fill: below max before the drink, max + 0x100 from the drink's frame.
    let filled = report.tracks.iter().position(|t| t.3 == (0x80 << 8) + 0x100).unwrap_or_else(|| panic!("{:?}", report.tracks));
    assert_eq!(report.tracks[filled].0, 61, "{:?}", report.tracks);
    assert!(report.tracks[..filled].iter().all(|t| t.3 < 0x80 << 8), "{:?}", report.tracks);

    // The hireling's healthpot list, on and off 192 frames later.
    let merc_on = find(&state_message(0xA8, 1, MERC_GUID, 100, Some(&[])));
    let merc_off = find(&state_message(0xA9, 1, MERC_GUID, 100, None));
    assert!(thawing_on < merc_on && merc_on < merc_off && merc_off < stamina_off, "{log}");
    assert!(!all.iter().any(|p| p[0] == 0xA8 && p[1] == 0 && p[6] == 100 + 8), "no player healthpot\n{log}");
    let &(_, _, hp, max) = report.monsters.iter().find(|m| m.0 == MERC_GUID).expect("merc");
    assert_eq!(hp, max, "{log}");
}

fn select_skill(skill: u16, left: bool, owner: u32) -> Vec<u8> {
    let mut out = vec![0x3C];
    out.extend(skill.to_le_bytes());
    out.extend(if left { 0x8000u16 } else { 0 }.to_le_bytes());
    out.extend(owner.to_le_bytes());
    out
}

/// Reject unlearned Bash and an out-of-range skill. Selecting Town Portal on the right and Attack
/// on the left sends 0x23 with hand 0 or 1 and owner -1.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_player_selects_skills_with_0x3c() {
    let data = installed_loot();
    let config = EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: fixture_rules(),
        frames: 50,
        huffman: false,
        commands: vec![
            (10, Command::SelectSkill { client: 0 }),
            (20, Command::SelectSkill { client: 0 }),
            (30, Command::SelectSkill { client: 0 }),
            (40, Command::SelectSkill { client: 0 }),
        ],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground: Vec::new(), carried: Vec::new() }),
    };
    let mut script = logon();
    script.extend(select_skill(126, false, u32::MAX));
    script.extend(select_skill(0x7FFF, false, u32::MAX));
    script.extend(select_skill(219, false, u32::MAX));
    script.extend(select_skill(0, true, u32::MAX));
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}", report.events, report.skill_selects);
    assert_eq!(
        report.skill_selects.iter().map(|&(f, _, s)| (f, s)).collect::<Vec<_>>(),
        vec![(10, Status::BadParams), (20, Status::BadParams), (30, Status::Ok), (40, Status::Ok)],
        "{log}"
    );
    let set_skill = |hand: u8, skill: u16| {
        let mut p = vec![0x23, 0];
        p.extend(PLAYER_GUID.to_le_bytes());
        p.push(hand);
        p.extend(skill.to_le_bytes());
        p.extend(u32::MAX.to_le_bytes());
        p
    };
    let sent: Vec<&Vec<u8>> = all.iter().filter(|p| p[0] == 0x23).collect();
    assert_eq!(sent, vec![&set_skill(0, 219), &set_skill(1, 0)], "{log}");
    assert!(!report.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");
}

/// Drop into a crowded area. Picking up an item releases its collision bit so the next drop reuses
/// the start cell (102, 103).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_cursor_drops_take_the_expected_spots_and_reuse_a_freed_cell() {
    let data = installed_loot();
    // Room 1 is the fixture's room id; its collision is the area's one open room.
    let ground = vec![
        (*b"gcv ", 102, 103, 1, None),
        (*b"gcv ", 101, 103, 1, None),
        (*b"gcr ", 99, 100, 1, None),
        (*b"gcb ", 100, 99, 1, None),
    ];
    let mut probe = Loot::new(Arc::clone(&data), FORCED_SEED);
    let guids: Vec<u32> = ground
        .iter()
        .map(|&(code, x, y, room, gold)| probe.place(&mut crate::path::CollisionMap::default(), code, (x, y), room, true, gold).unwrap())
        .collect();
    let drop = |guid: u32| {
        let mut p = vec![0x17];
        p.extend(guid.to_le_bytes());
        p
    };
    let config = EncounterHost {
        clients: vec![host_client()],
        players: vec![player_spec()],
        spawns: Vec::new(),
        rules: fixture_rules(),
        frames: 50,
        huffman: false,
        commands: vec![
            (10, Command::Interact { client: 0 }),
            (12, Command::MoveItem { client: 0, opcode: 0x17 }),
            (20, Command::Interact { client: 0 }),
            (22, Command::MoveItem { client: 0, opcode: 0x17 }),
            (30, Command::Interact { client: 0 }),
            (30, Command::MoveItem { client: 0, opcode: 0x17 }),
        ],
        loot: Some(LootConfig { data: Arc::clone(&data), forced_seed: FORCED_SEED, ground, carried: Vec::new() }),
    };
    let mut script = logon();
    for guid in [guids[2], guids[3], guids[0]] {
        script.extend(interact(4, guid, 1));
        script.extend(drop(guid));
    }
    let (stream, report) = serve(config, script);
    let all = packets(&stream);
    let log = format!("{:#?}\n{:#?}\n{:#?}\n{:?}", report.events, report.interactions, report.item_moves, report.ground_items);
    assert_eq!(report.placed, guids);
    assert_eq!(report.interactions.iter().map(|i| (i.0, i.2)).collect::<Vec<_>>(), vec![(10, Status::Ok), (20, Status::Ok), (30, Status::Ok)], "{log}");
    assert_eq!(report.item_moves.iter().map(|m| (m.0, m.2, m.3)).collect::<Vec<_>>(), vec![(12, 0x17, Status::Ok), (22, 0x17, Status::Ok), (30, 0x17, Status::Ok)], "{log}");
    assert!(!report.events.iter().any(|e| matches!(e, Event::Unported { .. })), "{log}");
    assert!(report.carried.is_empty(), "every picked item went back to the ground\n{log}");
    // A pickup command can also carry a ground location.
    let ground_sends = |guid: u32| -> Vec<(ItemAction, (u16, u16))> {
        all.iter()
            .filter(|p| p[0] == 0x9C)
            .filter_map(|p| {
                let (decoded, _) = wire::decode_item_packet(p).ok()??;
                match decoded.item.location {
                    Some(ItemLocation::Ground { x, y }) if decoded.item_id == guid => Some((decoded.action, (x, y))),
                    _ => None,
                }
            })
            .collect()
    };
    // Every 0x0A / 0x9C of `guid` in stream order: (index, opcode, action).
    let trace = |guid: u32| -> Vec<(usize, u8, u8)> {
        all.iter()
            .enumerate()
            .filter(|(_, p)| {
                (p[0] == 0x0A && p.len() >= 6 && p[2..6] == guid.to_le_bytes())
                    || (p[0] == 0x9C && p.len() >= 8 && p[4..8] == guid.to_le_bytes())
            })
            .map(|(i, p)| (i, p[0], p[1]))
            .collect()
    };
    for (guid, start, cell) in [(guids[2], (99, 100), (103, 103)), (guids[3], (100, 99), (102, 102)), (guids[0], (102, 103), (102, 103))] {
        let sends = ground_sends(guid);
        // The third drop reuses its freed cell before the pending pickup clears the coordinates.
        let mut expected = vec![(ItemAction::AddToGround, start), (ItemAction::DropToGround, cell)];
        let final_pos = if guid == guids[0] {
            expected.push((ItemAction::GroundToCursor, (0, 0)));
            (0, 0)
        } else {
            cell
        };
        assert_eq!(sends, expected, "ground sends of {guid}: {:?}\n{log}", trace(guid));
        let final_cell = report.ground_items.iter().find(|g| g.0 == guid).map(|g| (g.2, g.3));
        assert_eq!(final_cell, Some((i32::from(final_pos.0), i32::from(final_pos.1))), "{log}");
    }
    assert_eq!(report.ground_items.len(), 4, "{log}");
}
