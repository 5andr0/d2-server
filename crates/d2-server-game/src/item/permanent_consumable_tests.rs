//! Instant spell 3 consumables that add to stats outside the vitals: unspent points, gold,
//! experience and saved counters that cap their own formulas.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::generate::mode;
use super::ground::{Loot, LootData};
use super::item_save_replenish_tests::make_item;
use super::tables::{ITEMS_STRIDE, ItemRow, ItemTables, StatSave};
use crate::egress::frame::{Client, Game};
use crate::egress::vitals::PlayerVitals;
use crate::monster::live::{Area, PlayerSpec};
use crate::monster::tables::ExperienceTable;

pub(super) const STATPTS: u32 = 4;
pub(super) const NEWSKILLS: u32 = 5;
pub(super) const MAXMANA: u32 = 9;
pub(super) const MAXSTAMINA: u32 = 11;
pub(super) const LEVEL: u32 = 12;
pub(super) const EXPERIENCE: u32 = 13;
pub(super) const GOLD: u32 = 14;
pub(super) const GOLDBANK: u32 = 15;
/// A saved counter that the point formulas read to stop granting points.
pub(super) const COUNTER: u32 = 200;
/// A saved stat whose 8-bit save field is signed.
pub(super) const SIGNED: u32 = 201;
/// A saved stat capped by `maxstat` row [`GEARED_MAX`].
pub(super) const GEARED: u32 = 202;
pub(super) const GEARED_MAX: u32 = 203;
/// An unsaved stat with a `ValShift` past the `i32` width.
pub(super) const WIDE: u32 = 204;
/// An unsigned 32-bit saved stat other than experience.
pub(super) const WIDE_SAVED: u32 = 205;
/// A saved counter past the IDs attribute messages carry.
pub(super) const COUNTER_HI: u32 = 370;
const STAT_COUNT: usize = 0x210;
const CSV_SIGNED: u32 = 1 << 13;
const SAVED: u32 = 1 << 12;
const NO_MAX_STAT: u16 = u16::MAX;

/// Offsets of the formulas in [`fixture`]'s item code.
pub(super) struct Formulas {
    pub(super) one: u32,
    /// `max(1 - stat(counter) / 500, 0)`, which stops at 500.
    pub(super) points_until_500: u32,
    /// `max(1 - stat(counter) / 501, 0)`, which stops at 501.
    pub(super) points_until_501: u32,
    /// `150 * stat(level)`.
    pub(super) gold: u32,
    pub(super) bank: u32,
    /// `250 * stat(level)`.
    pub(super) experience: u32,
}

fn push_i16(code: &mut Vec<u8>, value: i16) {
    code.push(0x08);
    code.extend_from_slice(&value.to_le_bytes());
}

fn push_stat(code: &mut Vec<u8>, stat: u32) {
    push_i16(code, stat as i16);
    code.extend_from_slice(&[0x07, 0, 0x01, 3]);
}

fn formula(code: &mut Vec<u8>, build: impl FnOnce(&mut Vec<u8>)) -> u32 {
    let at = code.len() as u32;
    build(code);
    code.push(0x00);
    at
}

fn points_until(code: &mut Vec<u8>, limit: i16) -> u32 {
    formula(code, |c| {
        push_i16(c, 1);
        push_stat(c, COUNTER);
        push_i16(c, limit);
        // Divide, subtract, then max(.., 0).
        c.extend_from_slice(&[0x13, 0x11]);
        push_i16(c, 0);
        c.extend_from_slice(&[0x01, 1]);
    })
}

fn level_times(code: &mut Vec<u8>, factor: i16) -> u32 {
    formula(code, |c| {
        push_i16(c, factor);
        push_stat(c, LEVEL);
        c.push(0x12);
    })
}

/// A spell 3 row without a duration or state and with up to three stat formulas.
pub(super) fn row(code: &[u8; 4], slots: &[(u32, u32)]) -> ItemRow {
    let mut bytes = vec![0u8; ITEMS_STRIDE];
    bytes[0x80..0x84].copy_from_slice(code);
    bytes[0x94..0x98].copy_from_slice(&3i32.to_le_bytes());
    bytes[0x11D] = 1;
    for i in 0..3 {
        let (stat, calc) = slots.get(i).map_or((-1, 0), |&(stat, calc)| (stat as i16, calc));
        bytes[0x9E + 2 * i..0xA0 + 2 * i].copy_from_slice(&stat.to_le_bytes());
        bytes[0xA4 + 4 * i..0xA8 + 4 * i].copy_from_slice(&calc.to_le_bytes());
    }
    ItemRow(bytes)
}

/// Stat costs and formulas, with the rows `rows` builds from the formula offsets.
pub(super) fn fixture(rows: impl FnOnce(&Formulas) -> Vec<ItemRow>) -> LootData {
    let mut code = vec![0x00];
    let formulas = Formulas {
        one: formula(&mut code, |c| push_i16(c, 1)),
        points_until_500: points_until(&mut code, 500),
        points_until_501: points_until(&mut code, 501),
        gold: level_times(&mut code, 150),
        bank: formula(&mut code, |c| push_i16(c, 5000)),
        experience: level_times(&mut code, 250),
    };
    let mut stat_save = vec![StatSave { max_stat: NO_MAX_STAT, ..StatSave::default() }; STAT_COUNT];
    let saved = [
        (STATPTS, 11), (NEWSKILLS, 8), (MAXMANA, 21), (MAXSTAMINA, 21), (EXPERIENCE, 32), (GOLD, 25), (GOLDBANK, 25),
        (COUNTER, 12), (SIGNED, 8), (GEARED, 12), (WIDE_SAVED, 32), (COUNTER_HI, 12), (0x1FF, 8), (0x200, 8),
    ];
    for (stat, csv_bits) in saved {
        stat_save[stat as usize].flags = SAVED;
        stat_save[stat as usize].csv_bits = csv_bits;
    }
    stat_save[SIGNED as usize].flags |= CSV_SIGNED;
    stat_save[GEARED as usize].max_stat = GEARED_MAX as u16;
    stat_save[MAXMANA as usize].val_shift = 8;
    stat_save[MAXSTAMINA as usize].val_shift = 8;
    stat_save[WIDE as usize].val_shift = 40;
    let mut tables = ItemTables::synthetic(rows(&formulas), vec![], vec![]);
    tables.stat_save = stat_save;
    let mut data = LootData::new(tables);
    data.items_code = code;
    data.states_count = 128;
    data
}

fn area_with_items(data: LootData, codes: &[&[u8; 4]], level: u16, experience: u32, gold: i32) -> (Area, Game, Vec<u32>) {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.experience = ExperienceTable::from_rows(vec![[4; 8], [0; 8], [1000; 8], [2000; 8], [3000; 8], [4000; 8]]);
    let mut game = Game::default();
    game.clients.push(Client {
        guid: 10,
        level,
        unit: Some(PlayerVitals { hitpoints: 50 << 8, max_life: 50 << 8, experience, position: (100, 100), ..PlayerVitals::default() }),
        ..Client::default()
    });
    let spec = PlayerSpec {
        client: 0,
        strength: 20,
        dexterity: 20,
        armor_class: 0,
        tohit: 0,
        tohit_factor: 5,
        seed: (1, 2),
        vitality: 20,
        energy: 15,
        stats: &[],
    };
    let mut area = Area::new(rules, &game, &[spec], &[]);
    let data = Arc::new(data);
    let mut loot = Loot::new(Arc::clone(&data), 0);
    let inventory = loot.inventory(0);
    inventory.gold = gold;
    let guids = codes
        .iter()
        .enumerate()
        .map(|(i, code)| {
            let guid = 0x40 + i as u32;
            let mut item = make_item(&data.tables, guid, code, mode::CONTAINER, 0, 0);
            item.pos = (i as i32, 0);
            inventory.items.push(item);
            guid
        })
        .collect();
    area.st.loot = Some(loot);
    (area, game, guids)
}

fn carried(area: &mut Area, guid: u32) -> bool {
    area.st.loot.as_mut().unwrap().inventory(0).items.iter().any(|item| item.guid == guid)
}

fn base(area: &Area, stat: u32) -> i32 {
    area.st.units[0].base_stats().get(&stat).copied().unwrap_or(0)
}

#[test]
fn point_items_raise_saved_stats_until_their_counter_stops_them() {
    let data = fixture(|f| vec![row(b"pts ", &[(STATPTS, f.points_until_500), (COUNTER, f.points_until_501)])]);
    let (mut area, mut game, guids) = area_with_items(data, &[b"pts "; 3], 1, 0, 0);
    area.st.units[0].set(COUNTER, 499);
    let expected = [(true, 1, 500), (true, 1, 501), (false, 1, 501)];
    for (&guid, (consumed, points, counter)) in guids.iter().zip(expected) {
        game.clients[0].changed_stats.clear();
        area.use_stored_item(&mut game, 0, guid, false, None);
        assert_eq!((!carried(&mut area, guid), base(&area, STATPTS), base(&area, COUNTER)), (consumed, points, counter));
        if consumed {
            assert!(game.clients[0].changed_stats.contains(&(COUNTER as u16, counter as u32)));
        }
    }
    // The counter persists in the character save.
    let stat_save = &area.st.loot.as_ref().unwrap().data.tables.stat_save;
    let saved: Vec<_> = crate::character::live_world::extra_saved_stats(area.st.units[0].base_stats(), stat_save).collect();
    assert_eq!(saved, [(COUNTER, 501)]);
}

#[test]
fn gold_and_experience_items_respect_the_carry_limit_and_level_up() {
    let data = fixture(|f| vec![row(b"gld ", &[(GOLD, f.gold)]), row(b"bnk ", &[(GOLDBANK, f.bank)]), row(b"exp ", &[(EXPERIENCE, f.experience)])]);
    let (mut area, mut game, guids) = area_with_items(data, &[b"gld ", b"gld ", b"bnk ", b"exp "], 2, 1500, 19_900);
    area.use_stored_item(&mut game, 0, guids[0], false, None);
    // 150 per level, but only 100 fits under 10000 per level.
    assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).gold, 20_000);
    area.use_stored_item(&mut game, 0, guids[1], false, None);
    assert!(carried(&mut area, guids[1]), "a full purse keeps the item");
    area.use_stored_item(&mut game, 0, guids[2], false, None);
    assert_eq!(base(&area, GOLDBANK), 5000);
    area.use_stored_item(&mut game, 0, guids[3], false, None);
    let unit = &area.st.units[0];
    assert_eq!((unit.stat(EXPERIENCE), unit.stat(LEVEL)), (2000, 3));
    assert_eq!(game.clients[0].unit.unwrap().experience, 2000);
    assert!(!carried(&mut area, guids[3]));
}

#[test]
fn only_saved_stats_between_stash_gold_and_the_list_terminator_join_the_character_save() {
    let base = BTreeMap::from([
        (STATPTS, 3), (GOLDBANK, 10), (COUNTER, 123), (WIDE, 7), (COUNTER_HI, 8), (0x1FF, 1), (0x200, 2), (1000, 9),
    ]);
    let data = fixture(|_| Vec::new());
    let saved: Vec<_> = crate::character::live_world::extra_saved_stats(&base, &data.tables.stat_save).collect();
    assert_eq!(saved, [(COUNTER, 123), (COUNTER_HI, 8)]);
}

#[test]
fn saved_counters_past_the_attribute_ids_stay_off_the_wire_but_in_the_save() {
    let data = fixture(|f| vec![row(b"hi  ", &[(COUNTER_HI, f.one)])]);
    let (mut area, mut game, guids) = area_with_items(data, &[b"hi  "; 2], 1, 0, 0);
    for (&guid, counter) in guids.iter().zip(1..) {
        area.use_stored_item(&mut game, 0, guid, false, None);
        assert!(!carried(&mut area, guid));
        assert_eq!(base(&area, COUNTER_HI), counter);
        assert!(game.clients[0].changed_stats.iter().all(|&(stat, _)| u32::from(stat) <= crate::character::LAST_SENT_STAT));
        crate::egress::frame::update_single_client(&mut game, 0).expect("attribute messages stay sendable");
    }
    let stat_save = &area.st.loot.as_ref().unwrap().data.tables.stat_save;
    let saved: Vec<_> = crate::character::live_world::extra_saved_stats(area.st.units[0].base_stats(), stat_save).collect();
    assert_eq!(saved, [(COUNTER_HI, 2)]);
}

#[test]
fn maximum_mana_and_stamina_gains_survive_the_next_vitals_sync() {
    let data = fixture(|f| vec![row(b"max ", &[(MAXMANA, f.one), (MAXSTAMINA, f.one)])]);
    let (mut area, mut game, guids) = area_with_items(data, &[b"max "], 1, 0, 0);
    let vitals = game.clients[0].unit.as_mut().unwrap();
    (vitals.max_mana, vitals.max_stamina) = (10 << 8, 20 << 8);
    area.sync_players_in(&game);
    area.use_stored_item(&mut game, 0, guids[0], false, None);
    area.sync_players_in(&game);
    let vitals = game.clients[0].unit.unwrap();
    assert_eq!((vitals.max_mana, vitals.max_stamina), (11 << 8, 21 << 8));
    let unit = &area.st.units[0];
    assert_eq!((unit.stat(MAXMANA), unit.stat(MAXSTAMINA)), (11 << 8, 21 << 8));
    assert!(game.clients[0].changed_stats.contains(&(MAXMANA as u16, 11 << 8)));
}
