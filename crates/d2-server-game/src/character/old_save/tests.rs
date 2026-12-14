//! Character saves built from their version's layout, rewritten and loaded.

use std::path::PathBuf;

use d2_items::item_codec::{self, Quality};
use d2_save::save_header::checksum;
use d2_save::save_sections::{CountedCharacterSections, SKILL_COUNT, STATS_OFFSET};

use super::*;
use crate::character::{CharacterAdmission, PreparedCharacterTables};
use crate::session::{Application, ApplicationLoad};

mod cold_snapshot;

const VERSION_109: u32 = 0x5c;

struct Fixture {
    archives: DataSource,
    character: PreparedCharacterTables,
    old: OldSaveTables,
}

impl Fixture {
    fn rewrite(&self, bytes: &[u8]) -> Result<Vec<u8>, Refusal> {
        let validation = &self.character.validation;
        rewrite(bytes, &self.old, &validation.item_tables, validation.hirelings.as_ref())
    }
}

fn fixture() -> Fixture {
    let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let character = PreparedCharacterTables::read(&mut archives).unwrap();
    let old = OldSaveTables::read(&mut archives).unwrap();
    Fixture { archives, character, old }
}

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    fn put(&mut self, value: u32, bits: u32) -> &mut Self {
        for i in 0..bits as usize {
            if self.len % 8 == 0 {
                self.bytes.push(0);
            }
            if (u64::from(value) >> i) & 1 != 0 {
                *self.bytes.last_mut().unwrap() |= 1 << (self.len % 8);
            }
            self.len += 1;
        }
        self
    }

    fn code(&mut self, code: &[u8; 4]) -> &mut Self {
        self.put(u32::from_le_bytes(*code), 32)
    }
}

fn stat_width(old: &OldSaveTables, id: u32) -> (u32, i32) {
    let row = old.stat(id).unwrap();
    (u32::from(row.save_bits[1]), row.save_add[1])
}

/// Item record head: "JM", flags, version 0, stored position, code.
fn head(flags: u32, mode: u32, x: u32, page: u32, code: &[u8; 4]) -> Bits {
    let mut b = Bits::default();
    b.put(0x4d4a, 16).put(flags, 32).put(0, 10).put(mode, 3).put(0, 4).put(x, 4).put(0, 4).put(page, 3).code(code);
    b
}

/// A belt potion in the compact form of the version: no quest difficulty and the realm bit.
fn compact_potion() -> Vec<u8> {
    let mut b = head(F_COMPACT | 0x10, 2, 0, 0, b"hp1 ");
    b.put(0, 1);
    b.bytes
}

/// A magic cap with the item widths of the version: the old stat columns, eight durability bits, a charged skill
/// in its packed form and a +1 to each class's skills that loads as +1 to all skills.
fn magic_cap(old: &OldSaveTables, prefix: u32, suffix: u32) -> Vec<u8> {
    let mut b = head(0x10, 0, 1, 1, b"cap ");
    b.put(0, 3).put(0x1234_5678, 32).put(10, 7).put(QUALITY_MAGIC, 4).put(0, 1).put(0, 1);
    b.put(prefix, 11).put(suffix, 11);
    b.put(0, 1);
    let (bits, add) = stat_width(old, STAT_ARMORCLASS);
    b.put((3 + add) as u32, bits);
    let (bits, add) = stat_width(old, STAT_MAXDURABILITY);
    b.put((12 + add) as u32, bits);
    b.put(10, 8);
    let (bits, add) = stat_width(old, STAT_STRENGTH);
    b.put(STAT_STRENGTH, 9).put((5 + add) as u32, bits);
    b.put(204, 9).put(54 | (3 << 9) | (5 << 14) | (10 << 22), 30);
    for id in 83..=87 {
        b.put(id, 9).put(1, 3);
    }
    b.put(STAT_END, 9);
    b.bytes
}

/// A set item stored by its set and code, as the version stores set items.
fn set_amulet(old: &OldSaveTables) -> (Vec<u8>, usize) {
    let amulet = u32::from_le_bytes(*b"amu ");
    let (row, &(_, set)) = old.set_items.iter().enumerate().find(|(_, (code, _))| *code == amulet).unwrap();
    let mut b = head(0x10, 0, 2, 1, b"amu ");
    b.put(0, 3).put(0x0bad_cafe, 32).put(20, 7).put(QUALITY_SET, 4).put(0, 1).put(0, 1);
    b.put(set as u32, 12);
    b.put(0, 1);
    b.put(0, 5);
    b.put(STAT_END, 9);
    (b.bytes, row)
}

/// A version-96 save as a save of version 0x5C: masked stats and the given item records.
fn version_109(v96: &[u8], old: &OldSaveTables, items: &[Vec<u8>]) -> Vec<u8> {
    let sections = CountedCharacterSections::parse(v96, |id| old.csv_width(id)).unwrap();
    let mut out = v96[..STATS_OFFSET].to_vec();
    out[4..8].copy_from_slice(&VERSION_109.to_le_bytes());
    out[0x29] = 16;
    let mut mask = 0u16;
    let mut values = Vec::new();
    for stat in sections.stats.iter().filter(|s| s.id < 16) {
        mask |= 1 << stat.id;
        values.extend_from_slice(&stat.value.to_le_bytes());
    }
    out.extend_from_slice(b"gf");
    out.extend_from_slice(&mask.to_le_bytes());
    out.extend(values);
    out.extend_from_slice(b"if");
    out.extend_from_slice(sections.skill_ranks);
    out.extend_from_slice(b"JM");
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    for item in items {
        out.extend_from_slice(item);
    }
    out.extend_from_slice(b"JM\0\0");
    if out[0x24] & 0x20 != 0 {
        out.extend_from_slice(b"jfkf\0");
    }
    finish(&mut out);
    out
}

fn player_items(save: &[u8], f: &Fixture) -> Vec<item_codec::Item> {
    let tables = f.character.item_save_tables();
    let sections = CountedCharacterSections::parse(save, |id| f.old.csv_width(id)).unwrap();
    let mut pos = sections.items_offset;
    assert_eq!(&save[pos..pos + 2], b"JM");
    let count = u16::from_le_bytes([save[pos + 2], save[pos + 3]]);
    pos += 4;
    (0..count).map(|_| item_codec::read_item(save, &mut pos, tables).unwrap()).collect()
}

fn old_character(f: &Fixture) -> (Vec<u8>, Vec<u8>, usize) {
    let v96 = f.character.empty_save("Oldtimer", 1, true).unwrap();
    let (amulet, set_row) = set_amulet(&f.old);
    let items = [compact_potion(), magic_cap(&f.old, 1, 2), amulet];
    (version_109(&v96, &f.old, &items), v96, set_row)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn long_stats_preserve_signed_layers_and_clearing_writes() {
    let mut f = fixture();
    let mut save = f.character.empty_save("Oldtimer", 1, true).unwrap();
    let sections = CountedCharacterSections::parse(&save, |id| f.old.csv_width(id)).unwrap();
    let skills_at = sections.items_offset - sections.skill_ranks.len() - 2;
    // Stock character rows are unsigned and parameterless. Give one extra row a signed
    // five-bit value and three-bit layer to exercise both fields of the long format.
    let row = &mut f.old.stats[42];
    row.csv_bits = 5;
    row.csv_param = 3;
    row.csv_signed = true;
    let stats = [
        CharStat { id: 42, param: 5, value: 21 },
        CharStat { id: 0, param: 0, value: 25 },
        CharStat { id: 42, param: 1, value: 7 },
        CharStat { id: 0, param: 0, value: 0 },
        CharStat { id: 13, param: 0, value: u32::MAX },
    ];
    let block = encode_stats(&stats, |id| f.old.csv_width(id)).unwrap();
    save.splice(STATS_OFFSET..skills_at, block);
    save[4..8].copy_from_slice(&0x5f_u32.to_le_bytes());
    finish(&mut save);

    let rewritten = f.rewrite(&save).unwrap();
    let after = CountedCharacterSections::parse(&rewritten, |id| f.old.csv_width(id)).unwrap();
    assert_eq!(after.stats, stats);
    let schema = crate::character::SavedStatSchema::from_table(&Table::parse(
        "itemstatcost.txt",
        b"ID\tSaved\tCSvBits\tCSvParam\tCSvSigned\n0\t1\t10\t0\t0\n13\t1\t32\t0\t0\n42\t1\t5\t3\t1\n",
    )).unwrap();
    let loaded = schema.inspect(&rewritten).unwrap();
    let values: Vec<_> = loaded.base_entries().map(|stat| (stat.id, stat.layer, stat.value)).collect();
    assert_eq!(values, [(13, 0, -1), (42, 1, 7), (42, 0xfffd, -11)]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn old_saves_rewrite_load_save_and_reload() {
    let mut f = fixture();
    let (old, v96, set_row) = old_character(&f);

    // The rewrite: a version-96 save with the same character stats and skill ranks.
    let rewritten = f.rewrite(&old).unwrap();
    assert_eq!(u32::from_le_bytes(rewritten[4..8].try_into().unwrap()), CURRENT_VERSION);
    assert_eq!(u32::from_le_bytes(rewritten[8..12].try_into().unwrap()) as usize, rewritten.len());
    assert_eq!(checksum(&rewritten), u32::from_le_bytes(rewritten[12..16].try_into().unwrap()));
    let before = CountedCharacterSections::parse(&v96, |id| f.old.csv_width(id)).unwrap();
    let after = CountedCharacterSections::parse(&rewritten, |id| f.old.csv_width(id)).unwrap();
    assert_eq!(before.stats, after.stats);
    assert_eq!(before.skill_ranks, after.skill_ranks);
    assert_eq!(after.skill_ranks.len(), SKILL_COUNT);

    // The items as the version-96 writer keeps them.
    let items = player_items(&rewritten, &f);
    assert_eq!(items.len(), 3);
    assert_eq!(&items[0].code, b"hp1 ");
    assert_ne!(items[0].flags & F_COMPACT, 0);
    assert_ne!(items[0].flags & F_JUSTSAVED, 0);
    assert_eq!((items[0].mode, items[0].page), (2, 0));

    let cap = &items[1];
    assert_eq!(&cap.code, b"cap ");
    assert_eq!((cap.x, cap.page), (1, 1));
    let ext = cap.ext.as_ref().unwrap();
    assert_eq!((ext.seed, ext.ilvl), (0x1234_5678, 10));
    assert_eq!(ext.quality, Quality::Magic { prefix: 1, suffix: 2 });
    assert_eq!((ext.defense, ext.max_dur, ext.cur_dur), (Some(3), Some(12), Some(10)));
    let list = &ext.lists[0];
    let find = |id: u32| list.iter().find(|s| s.id == id).map(|s| (s.param, s.value));
    assert_eq!(find(STAT_STRENGTH), Some((0, 5)));
    let charged_bits = f.old.charged_level_bits;
    assert_eq!(find(STAT_CHARGED), Some((3 + (54 << charged_bits), 5 + (10 << 8))));
    assert_eq!(find(STAT_ALLSKILLS), Some((0, 1)));
    assert_eq!(find(STAT_ADDCLASSSKILLS), None);

    let amulet = &items[2];
    assert_eq!(&amulet.code, b"amu ");
    let ext = amulet.ext.as_ref().unwrap();
    assert_eq!(ext.quality, Quality::Set(set_row as u32));
    assert_eq!(ext.set_mask, Some(0));

    // The local open: the old save loads.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Oldtimer.d2s");
    std::fs::write(&path, &old).unwrap();
    let (_, mut admission) = CharacterAdmission::open(&path, 7, 9, &mut f.archives).unwrap();
    admission.load().unwrap();

    // An open game's upload: load the old save, save it and load the saved version-96 file again.
    let spec = crate::save_transfer::UploadGameSpec {
        char_name: "Oldtimer",
        expansion: true,
        hardcore: false,
        difficulty: 0,
        ladder: false,
        is_bnet: false,
    };
    let mut hosted = CharacterAdmission::from_network_save(&old, &spec, &f.character).unwrap().unwrap();
    hosted.load().unwrap();
    let saved = hosted.network_save().unwrap().expect("a save file");
    assert_eq!(u32::from_le_bytes(saved[4..8].try_into().unwrap()), CURRENT_VERSION);
    let codes = |save: &[u8]| player_items(save, &f).iter().map(|item| item.code).collect::<Vec<_>>();
    assert_eq!(codes(&saved), codes(&rewritten));
    let mut reloaded = CharacterAdmission::from_network_save(&saved, &spec, &f.character).unwrap().unwrap();
    reloaded.load().unwrap();
}

#[test]
fn hireling_candidates_require_a_row_for_the_saved_game_mode() {
    use crate::character::{EXPANSION_STATUS, discard_unknown_hireling};
    use crate::monster::live::combat::merc_load::{HirelingTables, HirelingTxt};

    let rows = HirelingTables::from_rows(
        vec![HirelingTxt { version: 100, id: 8, level: 7, ..Default::default() }],
        vec![],
    );
    let mut header = [0; HEADER_LEN];
    header[0xb9] = 8;
    header[0xbf] = 1;
    // Neither the ID nor the reserved words alone request a unit.
    assert!(!discard_unknown_hireling(&mut header, Some(&rows)));
    for offset in [0xb3, 0xb7, 0xbb] {
        let mut candidate = header;
        candidate[offset] = 1;
        assert!(!discard_unknown_hireling(&mut candidate, None));
        candidate[0x24] = EXPANSION_STATUS;
        // The first row can start above level one.
        assert!(!discard_unknown_hireling(&mut candidate, Some(&rows)));
        assert_eq!(candidate[offset], 1);
        candidate[0x24] = 0;
        assert!(discard_unknown_hireling(&mut candidate, Some(&rows)));
        assert_eq!(&candidate[0xaf..0xbf], &[0; 16]);
        assert_eq!(candidate[0xbf], 1);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hireling_row_selects_the_inventory_layout_across_save_versions() {
    let f = fixture();
    let spec = crate::save_transfer::UploadGameSpec {
        char_name: "Oldtimer",
        expansion: true,
        hardcore: false,
        difficulty: 0,
        ladder: false,
        is_bnet: false,
    };
    let v96 = f.character.empty_save("Oldtimer", 1, true).unwrap();
    let masked = version_109(&v96, &f.old, &[]);
    let mut replacement = CharacterAdmission::from_network_save(&v96, &spec, &f.character).unwrap().unwrap();
    for version in FIRST_VERSION..=CURRENT_VERSION {
        let base = if version <= 0x5e { &masked } else { &v96 };
        // Stock IDs end at 29. Exercise both an unassigned ID and one beyond the index.
        for (id, present) in [(30u16, false), (0x100, false), (0, true)] {
            let mut save = base.strip_suffix(b"jfkf\0").unwrap().to_vec();
            save[4..8].copy_from_slice(&version.to_le_bytes());
            save[0xb3] = 7;
            save[0xb9..0xbb].copy_from_slice(&id.to_le_bytes());
            save.extend_from_slice(b"jf");
            let inventory_at = save.len();
            if present {
                save.extend_from_slice(b"JM\0\0");
            }
            save.extend_from_slice(b"kf\0");
            finish(&mut save);

            assert_eq!(replacement.load_network_save(&save).unwrap(), Ok(()));
            assert_eq!(replacement.slot.save.saved_hireling().map(|merc| merc.hireling_id), present.then_some(id));
            let mut host = CharacterAdmission::from_network_save(&save, &spec, &f.character).unwrap().unwrap();
            assert_eq!(host.slot.save.saved_hireling().map(|merc| merc.hireling_id), present.then_some(id));
            assert!(!matches!(host.load().unwrap(), ApplicationLoad::Refused(_)));
            let saved = host.network_save().unwrap().unwrap();
            let header = d2_save::save_header::SaveHeader::parse(&saved).unwrap();
            assert_eq!(header.hireling.map(|merc| merc.hireling_id), present.then_some(id));

            // Both a missing required list and an unexpected list in place of the golem fail.
            save.truncate(inventory_at);
            if !present {
                save.extend_from_slice(b"JM\0\0");
            }
            save.extend_from_slice(b"kf\0");
            finish(&mut save);
            match CharacterAdmission::from_network_save(&save, &spec, &f.character).unwrap() {
                Err(code) => assert_eq!(code, refusal::HIRELING),
                Ok(mut host) => assert!(matches!(
                    host.load().unwrap(),
                    ApplicationLoad::Refused(error) if error.error_code == refusal::HIRELING
                )),
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn masked_stats_count_padding_bits_only_for_the_size_check() {
    let f = fixture();
    let spec = crate::save_transfer::UploadGameSpec {
        char_name: "Oldtimer",
        expansion: false,
        hardcore: false,
        difficulty: 0,
        ladder: false,
        is_bnet: false,
    };
    let base = f.character.empty_save("Oldtimer", 1, false).unwrap();
    let mut host = CharacterAdmission::from_network_save(&base, &spec, &f.character).unwrap().unwrap();
    for version in FIRST_VERSION..=0x5e {
        // Level is the last declared stat. The three set padding bits raise the
        // minimum to 16 bytes, but skills still start just after the level.
        for ranks in [1u8, 2] {
            let mut save = base[..STATS_OFFSET].to_vec();
            save[4..8].copy_from_slice(&version.to_le_bytes());
            save[0x29] = 13;
            save[0x2a] = ranks;
            save.extend_from_slice(b"gf\x00\xf0");
            save.extend_from_slice(&1u32.to_le_bytes());
            save.extend_from_slice(b"if");
            save.extend_from_slice(&[1, 0][..usize::from(ranks)]);
            save.extend_from_slice(b"JM\0\0JM\0\0");
            finish(&mut save);

            let admitted = CharacterAdmission::from_network_save(&save, &spec, &f.character).unwrap();
            if ranks == 1 {
                assert_eq!(admitted.err(), Some(refusal::STATS));
                assert_eq!(host.load_network_save(&save).unwrap(), Err(refusal::STATS));
            } else {
                assert!(admitted.is_ok());
                assert_eq!(host.load_network_save(&save).unwrap(), Ok(()));
                let sections = CountedCharacterSections::parse(&host.slot.save.bytes, |id| f.old.csv_width(id)).unwrap();
                assert_eq!(sections.skill_ranks[0], 1);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn old_uploads_check_the_header_first_and_accept_short_optional_tails() {
    let f = fixture();
    let v96 = f.character.empty_save("Oldtimer", 1, true).unwrap();
    let old = version_109(&v96, &f.old, &[]);
    let spec = crate::save_transfer::UploadGameSpec {
        char_name: "Oldtimer",
        expansion: true,
        hardcore: false,
        difficulty: 0,
        ladder: false,
        is_bnet: false,
    };
    let mut host = CharacterAdmission::from_network_save(&v96, &spec, &f.character).unwrap().unwrap();
    for (offset, value, code) in [(0x14, b'X', 0x01), (0x24, 0, 0x17), (HEADER_LEN, 0, 0x02)] {
        let mut bad = old[..STATS_OFFSET].to_vec();
        bad[offset] = value;
        finish(&mut bad);
        assert_eq!(host.load_network_save(&bad).unwrap(), Err(code));
        assert_eq!(CharacterAdmission::from_network_save(&bad, &spec, &f.character).unwrap().err(), Some(code));
    }

    for tail in [b"".as_slice(), b"j", b"jf", b"jfk"] {
        let mut short = old.strip_suffix(b"jfkf\0").unwrap().to_vec();
        short.extend_from_slice(tail);
        finish(&mut short);
        assert_eq!(host.load_network_save(&short).unwrap(), Ok(()));
        assert_eq!(&host.slot.save.bytes[4..8], &CURRENT_VERSION.to_le_bytes());
    }
    for offset in [old.len() - 5, old.len() - 3] {
        let mut bad = old.clone();
        bad[offset] = 0;
        finish(&mut bad);
        assert_eq!(host.load_network_save(&bad).unwrap(), Err(0x0a));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn old_uploads_require_the_iron_golem_item_and_each_socket_filler() {
    let f = fixture();
    let spec = crate::save_transfer::UploadGameSpec {
        char_name: "Oldtimer",
        expansion: true,
        hardcore: false,
        difficulty: 0,
        ladder: false,
        is_bnet: false,
    };
    let mut v96 = f.character.empty_save("Oldtimer", 2, true).unwrap();
    let sections = CountedCharacterSections::parse(&v96, |id| f.old.csv_width(id)).unwrap();
    let ranks = sections.items_offset - sections.skill_ranks.len();
    v96[ranks + (90 - 66)] = 1; // Iron Golem in the Necromancer skill list.
    finish(&mut v96);
    let masked = version_109(&v96, &f.old, &[]);
    let mut host = CharacterAdmission::from_network_save(&v96, &spec, &f.character).unwrap().unwrap();

    // Use known codes and complete bit streams. Only the set index is invalid.
    let bad_set = |mode, code: &[u8; 4]| {
        let mut b = head(0x10, mode, 0, 0, code);
        b.put(0, 3).put(1, 32).put(20, 7).put(QUALITY_SET, 4).put(0, 2);
        b.put(0xfff, 12).put(0, 1).put(0, 5).put(STAT_END, 9);
        b.bytes
    };
    let mut rune = head(F_COMPACT | 0x10, 6, 0, 0, b"r01 ");
    rune.put(0, 1);
    for version in FIRST_VERSION..=LAST_VERSION {
        let base = if version <= 0x5e { &masked } else { &v96 };
        let mut save = base.strip_suffix(b"kf\0").unwrap().to_vec();
        save[4..8].copy_from_slice(&version.to_le_bytes());
        save.extend_from_slice(b"kf\x01");
        let start = save.len();
        let index = usize::from(version == 0x5c);
        let width = |id| u32::from(f.old.stat(id).unwrap().save_bits[index]);
        let mut sword = head(F_SOCKETED | 0x10, 1, 0, 0, b"ssd ");
        sword.put(1, 3).put(1, 32).put(20, 7).put(QUALITY_NORMAL, 4).put(0, 3);
        sword.put(20, width(STAT_MAXDURABILITY)).put(18, 8).put(1, width(STAT_NUMSOCKETS)).put(STAT_END, 9);

        for record in [bad_set(1, b"amu "), [sword.bytes.clone(), bad_set(6, b"jew ")].concat()] {
            save.truncate(start);
            save.extend(record);
            finish(&mut save);
            assert_eq!(host.load_network_save(&save).unwrap(), Err(0x0a));
            assert_eq!(CharacterAdmission::from_network_save(&save, &spec, &f.character).unwrap().err(), Some(0x0a));
        }
        save.truncate(start);
        save.extend(sword.bytes);
        save.extend_from_slice(&rune.bytes);
        finish(&mut save);
        assert_eq!(host.load_network_save(&save).unwrap(), Ok(()));
        let converted = &host.slot.save.bytes;
        let at = CountedCharacterSections::parse(converted, |id| f.old.csv_width(id)).unwrap().items_offset;
        let params = d2_save::layout::item_lists::Params { expansion: true, mercenary: false };
        let records = d2_save::item_save::read_item_section_records(converted, at, &params, f.character.item_save_tables()).unwrap();
        let golem = records.golem.unwrap();
        assert_eq!(golem.item.code, *b"ssd ");
        assert_eq!(golem.socketed[0].item.code, *b"r01 ");
        assert_eq!(records.end, converted.len());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn old_saves_refuse_bad_envelopes_and_unknown_items() {
    let f = fixture();
    let (old, v96, _) = old_character(&f);

    let mut damaged = old.clone();
    damaged[0x30] ^= 1;
    assert_eq!(f.rewrite(&damaged).unwrap_err().code, refusal::HEADER);

    for (end, code) in [(HEADER_LEN, 0x02), (633, 0x03), (713, 0x0b), (STATS_OFFSET, 0x04)] {
        let mut short = old[..end].to_vec();
        finish(&mut short);
        assert_eq!(f.rewrite(&short).unwrap_err().code, code);
    }
    let sections = CountedCharacterSections::parse(&v96, |id| f.old.csv_width(id)).unwrap();
    let mut bad_skills = v96.clone();
    bad_skills[4..8].copy_from_slice(&0x5f_u32.to_le_bytes());
    bad_skills[sections.items_offset - sections.skill_ranks.len() - 2] = 0;
    finish(&mut bad_skills);
    assert_eq!(f.rewrite(&bad_skills).unwrap_err().code, 0x05);

    let unknown = version_109(&v96, &f.old, &[head(F_COMPACT, 0, 0, 1, b"zz9 ").bytes]);
    assert_eq!(f.rewrite(&unknown).unwrap_err().code, refusal::ITEMS);

    // An item whose set and code name no set item fails to load and is left out; the rest load.
    let mut orphan = head(0x10, 0, 3, 1, b"amu ");
    orphan.put(0, 3).put(1, 32).put(20, 7).put(QUALITY_SET, 4).put(0, 1).put(0, 1);
    orphan.put(f.old.set_count as u32 + 1, 12).put(0, 1).put(0, 5).put(STAT_END, 9);
    let save = version_109(&v96, &f.old, &[orphan.bytes, compact_potion()]);
    let rewritten = f.rewrite(&save).unwrap();
    let items = player_items(&rewritten, &f);
    assert_eq!(items.iter().map(|item| item.code).collect::<Vec<_>>(), vec![*b"hp1 "]);

    // Other versions stay with the version-96 path.
    assert!(!is_rewritten_version(&v96));
    let mut older = old.clone();
    older[4..8].copy_from_slice(&0x5b_u32.to_le_bytes());
    assert!(!is_rewritten_version(&older));
}
