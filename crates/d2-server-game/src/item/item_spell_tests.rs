//! Check the installed item-use choices before any spell callbacks run.

use super::belt_use::item_spell;
use super::drop::quality;
use super::generate::{create_item_instance, drop_context};
use super::ground::LootData;
use super::tables::ItemTables;
use crate::data_source::{DataKind, DataRoot};
use crate::seed::streams::{GameRng, HostClock};

// Zero includes quest rewards handled by code and usable items with no spell.
// Spawnability controls random selection, not whether an owned item can be used.
const CLASSIC: &[(&[u8; 4], i32)] = &[
    (b"isc ", 1), (b"ibk ", 1), (b"tsc ", 2), (b"tbk ", 2),
    (b"hp1 ", 3), (b"hp2 ", 3), (b"hp3 ", 3), (b"hp4 ", 3), (b"hp5 ", 3),
    (b"mp1 ", 3), (b"mp2 ", 3), (b"mp3 ", 3), (b"mp4 ", 3), (b"mp5 ", 3),
    (b"rvs ", 5), (b"rvl ", 5), (b"yps ", 6), (b"wms ", 6),
    (b"box ", 7), (b"elx ", 8), (b"vps ", 9),
    (b"ass ", 0), (b"xyz ", 0), (b"hpo ", 0), (b"mpo ", 0), (b"hpf ", 0), (b"mpf ", 0),
];

const EXPANSION_ONLY: &[(&[u8; 4], i32)] = &[
    (b"hrb ", 9), (b"tr2 ", 0), (b"toa ", 0), (b"0sc ", 0),
    (b"rps ", 0), (b"rpl ", 0), (b"bps ", 0), (b"bpl ", 0),
];

fn check_rows(tables: &ItemTables) {
    // Scan all three item tables, including rows that never pass the use gate.
    for row in &tables.items {
        let code = row.code_bytes();
        let name = String::from_utf8_lossy(&code);
        assert!(!matches!(row.p_spell(), 10 | 11), "{name} has pSpell {}", row.p_spell());
        let expected = CLASSIC.iter().chain(EXPANSION_ONLY).find(|&&(key, _)| key == &code);
        assert_eq!(row.useable(), expected.is_some(), "{name} useable");
        assert_eq!(row.p_spell(), expected.map_or(0, |&(_, spell)| spell), "{name} pSpell");
        if row.p_spell() == 3 {
            let state = if code.starts_with(b"hp") { 100 } else { 106 };
            assert_eq!(row.state(), state, "{name} state");
        }
    }
    // The Inifuss scrolls remain present but unusable. Later shards are absent.
    for code in [b"bks ", b"bkd "] {
        let class = tables.class_from_code(u32::from_le_bytes(*code)).unwrap();
        assert!(!tables.item(class).unwrap().useable());
    }
    for code in [b"xa1 ", b"xa2 ", b"xa3 ", b"xa4 ", b"xa5 "] {
        assert!(tables.class_from_code(u32::from_le_bytes(*code)).is_none(), "{code:?}");
    }

    // The third Books row has no matching scroll or tome.
    assert_eq!(tables.affix.book_spells, [(-1, 2), (0, 1), (-1, 0)]);
    let (scroll, tome) = tables.affix.books[2];
    assert!(tables.class_from_code(scroll).is_none());
    assert!(tables.class_from_code(tome).is_none());
}

fn check_item_spells(root: DataRoot) {
    let data = LootData::load(&mut root.open(true).unwrap()).unwrap();
    let tables = &data.tables;
    check_rows(tables);

    let mut rng = GameRng::create(0xC0FFEE, &mut HostClock);
    for &(code, spell) in CLASSIC.iter().chain(EXPANSION_ONLY) {
        let name = std::str::from_utf8(code).unwrap();
        let class = tables.class_from_code(u32::from_le_bytes(*code)).expect(name);
        if code == b"hrb " {
            // The herb has a buff in the table even though it cannot spawn at random.
            assert!(!tables.item(class).unwrap().spawnable());
        }
        for expansion in [false, true] {
            let ctx = drop_context(class, quality::NORMAL, -1, 0, 0, 1, (0, 0), expansion, 0);
            let item = create_item_instance(tables, &mut rng, &ctx);
            if !expansion && EXPANSION_ONLY.contains(&(code, spell)) {
                assert!(item.is_none(), "{name} available in Classic");
                continue;
            }
            let mut item = item.expect(name);
            let expected = match code {
                b"isc " | b"ibk " => Some((1, 218, Some(0))),
                b"tsc " | b"tbk " => Some((2, 220, Some(255))),
                b"0sc " => {
                    assert_eq!(usize::from(item.suffixes[0]), tables.affix.books.len());
                    None
                }
                _ if spell == 0 => None,
                _ => Some((spell, -1, Some(255))),
            };
            let choice = item_spell(tables, &item);
            assert!(!matches!(choice, Some((10 | 11, _, _))), "{name} selected {choice:?}");
            assert_eq!(choice, expected, "{name} expansion={expansion}");

            // Stock scrolls agree with their base spell. Vary only the suffix to
            // distinguish Books precedence from fallback to the base item.
            if code == b"isc " {
                item.suffixes[0] = 0;
                assert_eq!(item_spell(tables, &item), Some((2, 220, Some(255))));
                item.suffixes[0] = 2;
                assert_eq!(item_spell(tables, &item).map(|s| (s.0, s.2)), Some((1, Some(255))));
            }
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn installed_item_spells_follow_classic_tables() {
    check_item_spells(DataRoot::legacy(std::env::var_os("D2_SERVER_TEST_DATA").unwrap()));
}

#[test]
#[ignore = "requires converted data via D2_SERVER_TEST_DATA_D2R"]
fn installed_item_spells_follow_converted_d2r_tables() {
    let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R") else { return };
    for path in std::env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
        eprintln!("{}", path.display());
        check_item_spells(DataRoot::new(DataKind::D2r, path));
    }
}
