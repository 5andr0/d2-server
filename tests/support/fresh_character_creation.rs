//! New-character creation over TCP for every class.
//!
//! The level-one Paladin fixture fixes the header, quest, waypoint, NPC and stat
//! sections, item flags, belt and inventory cells and equipped records. Other
//! classes use their own starting stats and items from `charstats.txt`.

use d2_items::{item_codec::{F_JUSTSAVED, F_NEW, F_STARTER, Item, Stat, read_item}};
use d2_save::save_sections::SKILL_COUNT;
use d2_server::seed::Seed;

use super::*;

/// Complete level-one Paladin save.
const RETAIL_PALADIN: &[&str] = &[
    "55aa55aa60000000d40300009231380600000000666767676767000000000000000000002000000003101e0100000000",
    "573b086bffffffffffff0000ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000ffff0000",
    "ffff0000ffff0000ffff0000ffff0000ffff0000ffff000000000000000000000000000000000000ffffffffff11ff4f",
    "ffffffffffffffffffffffffffffffffffffffffffffffff800000b69aff160000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000057",
    "6f6f21060000002a01000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000",
    "000000000000000000575301000000500002010100000000000000000000000000000000000000000002010100000000",
    "000000000000000000000000000000000002010100000000000000000000000000000000000000000001773400000000",
    "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000676600",
    "3208f080000a06646000e0061c00b80108001e40028007a000200b2c00c8020c02ff0169660000000000000000000000",
    "000000000000000000000000000000000000004a4d08004a4d1020a20065080080061703024a4d1020a2006508028006",
    "1703024a4d1020a20065080480061703024a4d1020a20065080680061703024a4d1020a20065007242373706024a4d10",
    "20a20065005292363706024a4d102082006584083037470602f794aba5800003c37f4a4d1020820065a40a2056370602",
    "a65b6ea78000020c0cfe034a4d00006a666b6600",
];
const RETAIL_CLASS: u8 = 3;
/// The character name occupies 0x14..0x24 in the save header.
const NAME: std::ops::Range<usize> = 0x14..0x24;
const TIME: std::ops::Range<usize> = 0x30..0x34;
const RIGHT_SKILL: std::ops::Range<usize> = 0x7c..0x80;
const APPEARANCE: std::ops::Range<usize> = 0x88..0xa8;
const INIT_SEED: std::ops::Range<usize> = 0xab..0xaf;
const STATS_END_RETAIL: usize = 803;
const ITEMS_RETAIL: usize = 835;
/// Alternate graphics indices from the item tables. The Paladin fixture checks
/// `ssd` (17) and `buc` (79) directly. Other indices lack an independent check.
const WEAPON_GFX: [(u8, &str, u8); 7] = [
    (0, "jav", 0x1b),
    (1, "sst", 0x25),
    (2, "wnd", 0x09),
    (3, "ssd", 0x11),
    (4, "hax", 0x04),
    (5, "clb", 0x0c),
    (6, "ktr", 0x2d),
];
const BUCKLER_GFX: u8 = 0x4f;
const NAMES: [&str; 7] = [
    "FreshAmazon",
    "FreshSorceress",
    "FreshNecro",
    "FreshPaladin",
    "FreshBarbarian",
    "FreshDruid",
    "FreshAssassin",
];

fn retail() -> Vec<u8> {
    let text: String = RETAIL_PALADIN.concat();
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

struct Installed {
    item_tables: ItemSaveTables,
    stat_cost: Table,
    charstats: Table,
    skills: Table,
    weapons: Table,
    armor: Table,
}

impl Installed {
    fn read(data: &Path) -> Self {
        let mut archives = LegacyArchives::open(data, true).unwrap();
        let [stat_cost, item_types, weapons, armor, misc, charstats, skills] = [
            "itemstatcost",
            "itemtypes",
            "weapons",
            "armor",
            "misc",
            "charstats",
            "skills",
        ]
        .map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            Table::parse(name, &archives.read(&path).unwrap().unwrap().bytes)
        });
        let item_tables =
            ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap();
        Self {
            item_tables,
            stat_cost,
            charstats,
            skills,
            weapons,
            armor,
        }
    }

    fn class_row(&self, class_id: u8) -> &Vec<String> {
        self.charstats
            .records()
            .into_iter()
            .filter(|row| self.charstats.get(row, "class") != "Expansion")
            .nth(usize::from(class_id))
            .unwrap()
    }

    fn class_int(&self, class_id: u8, column: &str) -> u32 {
        u32::try_from(self.charstats.int(self.class_row(class_id), column)).unwrap()
    }

    /// `charstats.txt` StartSkill resolved by `skills.txt` skill name; -1 without one.
    fn start_skill(&self, class_id: u8) -> Option<u32> {
        let name = self.charstats.get(self.class_row(class_id), "StartSkill");
        if name.is_empty() {
            return None;
        }
        let row = self
            .skills
            .records()
            .into_iter()
            .find(|row| self.skills.get(row, "skill").eq_ignore_ascii_case(name))
            .unwrap();
        Some(u32::try_from(self.skills.int(row, "Id")).unwrap())
    }

    fn widths(&self, id: u32) -> Option<(u32, u32)> {
        let row = self
            .stat_cost
            .records()
            .into_iter()
            .find(|row| self.stat_cost.int(row, "ID") == i64::from(id))?;
        Some((
            u32::try_from(self.stat_cost.int(row, "CSvBits")).ok()?,
            u32::try_from(self.stat_cost.int(row, "CSvParam")).ok()?,
        ))
    }

    fn base(&self, code: &str, column: &str) -> i64 {
        for table in [&self.weapons, &self.armor] {
            if let Some(row) = table
                .records()
                .into_iter()
                .find(|row| table.get(row, "code") == code)
            {
                return table.int(row, column);
            }
        }
        panic!("no installed base {code}");
    }

    /// Level-one stats from the class row, with life, mana and stamina in Q8.
    fn stats(&self, class_id: u8) -> Vec<u8> {
        let value = |column| self.class_int(class_id, column);
        let life = (value("vit") + value("hpadd")) << 8;
        let stat = |id, value| CharStat { id, param: 0, value };
        let stats = [
            stat(0, value("str")),
            stat(1, value("int")),
            stat(2, value("dex")),
            stat(3, value("vit")),
            stat(6, life),
            stat(7, life),
            stat(8, value("int") << 8),
            stat(9, value("int") << 8),
            stat(10, value("stamina") << 8),
            stat(11, value("stamina") << 8),
            stat(12, 1),
        ];
        encode_stats(&stats, |id| self.widths(id)).unwrap()
    }
}

/// Armour rolls durability first, then defense in the inclusive minac..=maxac range.
fn armor_defense(seed: u32, min_ac: i64, max_ac: i64) -> i64 {
    let mut seed = Seed::from_initial(seed);
    seed.draw();
    i64::from(seed.roll_offset(min_ac as i32, (max_ac - min_ac + 1) as u32))
}

fn decode_items(bytes: &[u8], start: usize, tables: &ItemSaveTables) -> (Vec<Item>, usize) {
    assert_eq!(&bytes[start..start + 2], b"JM");
    let count = u16::from_le_bytes([bytes[start + 2], bytes[start + 3]]);
    let mut cursor = start + 4;
    let items = (0..count)
        .map(|_| read_item(bytes, &mut cursor, tables).unwrap())
        .collect();
    (items, cursor)
}

fn first_difference(written: &[u8], expected: &[u8]) -> Option<usize> {
    written
        .iter()
        .zip(expected)
        .enumerate()
        // Report a content byte before the checksum that covers it.
        .position(|(offset, (left, right))| left != right && !(0x0c..0x10).contains(&offset))
        .or_else(|| (written[0x0c..0x10] != expected[0x0c..0x10]).then_some(0x0c))
        .or((written.len() != expected.len()).then(|| written.len().min(expected.len())))
}

fn save_difference(written: &[u8], expected: &[u8], what: &str) -> Option<String> {
    first_difference(written, expected).map(|offset| {
        let window = |bytes: &[u8]| {
            bytes
                .get(offset.saturating_sub(8)..(offset + 24).min(bytes.len()))
                .map(|slice| format!("{slice:02x?}"))
                .unwrap_or_default()
        };
        format!(
            "{what}: first difference at byte {offset} (lengths {} / {})\nwritten  {}\nexpected {}",
            written.len(),
            expected.len(),
            window(written),
            window(expected),
        )
    })
}

/// Expected first save for this class, using the generated seeds and save time.
fn expected_created(
    installed: &Installed,
    retail: &[u8],
    retail_items: &[Item],
    class_id: u8,
    name: &str,
    written: &[u8],
) -> Vec<u8> {
    let tables = &installed.item_tables;
    let mut header = retail[..HEADER_LEN].to_vec();
    header[NAME].fill(0);
    header[0x14..0x14 + name.len()].copy_from_slice(name.as_bytes());
    header[0x28] = class_id;
    header[TIME].copy_from_slice(&written[TIME]);
    header[INIT_SEED].copy_from_slice(&written[INIT_SEED]);
    let start_skill = installed.start_skill(class_id);
    header[RIGHT_SKILL].copy_from_slice(&start_skill.unwrap_or(0).to_le_bytes());
    let (_, weapon_code, weapon_gfx) = WEAPON_GFX[usize::from(class_id)];
    let has_buckler = installed.charstats.get(installed.class_row(class_id), "item2") == "buc";
    let mut appearance = [0xff; 32];
    appearance[5] = weapon_gfx;
    if has_buckler {
        appearance[7] = BUCKLER_GFX;
    }
    header[APPEARANCE].copy_from_slice(&appearance);

    let mut expected = header;
    expected.extend_from_slice(&retail[HEADER_LEN..STATS_OFFSET]);
    expected.extend_from_slice(&installed.stats(class_id));
    expected.extend_from_slice(b"if");
    expected.extend_from_slice(&[0; SKILL_COUNT]);

    // Written item seeds, in save order; the decoded records give the seeds only.
    let items_start = expected.len();
    let (written_items, _) = decode_items(written, items_start, tables);
    let seed_of = |code: &str| {
        written_items
            .iter()
            .find(|item| item.code == item_code(code))
            .and_then(|item| item.ext.as_ref())
            .map(|ext| ext.seed)
            .unwrap_or_else(|| panic!("{name}: no written {code}"))
    };
    // Reuse the compact potion and scroll records.
    let mut items: Vec<Item> = retail_items
        .iter()
        .filter(|item| item.ext.is_none())
        .cloned()
        .collect();
    let template = retail_items
        .iter()
        .find(|item| item.code == item_code("ssd"))
        .unwrap();
    let mut weapon = template.clone();
    weapon.code = item_code(weapon_code);
    let ext = weapon.ext.as_mut().unwrap();
    ext.seed = seed_of(weapon_code);
    let durability = installed.base(weapon_code, "durability").min(0xff);
    ext.max_dur = Some(durability);
    ext.cur_dur = Some(durability);
    // Starter stacks fill to maxstack, capped at 0x1ff. The first entry
    // grants the class starting skill at rank 1.
    if installed.base(weapon_code, "stackable") != 0 {
        ext.quantity = Some(installed.base(weapon_code, "maxstack").min(0x1ff) as u32);
    }
    if let Some(skill) = start_skill {
        ext.lists = vec![vec![Stat {
            id: tables.stat_id("item_singleskill").unwrap(),
            param: skill,
            value: 1,
        }]];
    }
    items.push(weapon);
    if has_buckler {
        let mut buckler = retail_items
            .iter()
            .find(|item| item.code == item_code("buc"))
            .unwrap()
            .clone();
        let ext = buckler.ext.as_mut().unwrap();
        ext.seed = seed_of("buc");
        ext.defense = Some(armor_defense(
            ext.seed,
            installed.base("buc", "minac"),
            installed.base("buc", "maxac"),
        ));
        items.push(buckler);
    }
    expected.extend_from_slice(b"JM");
    expected.extend_from_slice(&(items.len() as u16).to_le_bytes());
    for item in &items {
        write_item(&mut expected, item, tables).unwrap();
    }
    expected.extend_from_slice(b"JM\0\0jfkf\0");
    finalize_character_save(&mut expected);
    expected
}

fn item_code(code: &str) -> [u8; 4] {
    let mut word = *b"    ";
    word[..code.len()].copy_from_slice(code.as_bytes());
    word
}

/// Reload clears NEW on every item. Only the save time otherwise changes.
fn expected_reloaded(
    created: &[u8],
    written: &[u8],
    items: usize,
    tables: &ItemSaveTables,
) -> Vec<u8> {
    let mut expected = created.to_vec();
    expected[TIME].copy_from_slice(&written[TIME]);
    let (mut records, end) = decode_items(created, items, tables);
    for item in &mut records {
        assert_ne!(item.flags & F_NEW, 0);
        item.flags &= !F_NEW;
    }
    let mut list = b"JM".to_vec();
    list.extend_from_slice(&(records.len() as u16).to_le_bytes());
    for item in &records {
        write_item(&mut list, item, tables).unwrap();
    }
    expected.splice(items..end, list);
    finalize_character_save(&mut expected);
    expected
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn retail_paladin_capture_matches_the_creation_rules() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let installed = Installed::read(Path::new(&data));
    let retail = retail();
    assert_eq!(&retail[..4], &MAGIC);
    assert_eq!(retail[0x28], RETAIL_CLASS);
    assert_eq!(&retail[STATS_OFFSET..STATS_END_RETAIL], installed.stats(RETAIL_CLASS));
    let (items, end) = decode_items(&retail, ITEMS_RETAIL, &installed.item_tables);
    assert_eq!(&retail[end..], b"JM\0\0jfkf\0");
    let mut reencoded = Vec::new();
    for item in &items {
        write_item(&mut reencoded, item, &installed.item_tables).unwrap();
    }
    assert_eq!(reencoded, &retail[ITEMS_RETAIL + 4..end]);
    for item in &items {
        // Created items keep NEW until reload. Saving also sets the saved flag.
        assert_eq!(
            item.flags & !F_COMPACT,
            F_IDENTIFIED | F_NEW | F_STARTER | F_JUSTSAVED
        );
    }
    let buckler = items.iter().find(|item| item.code == item_code("buc")).unwrap();
    let ext = buckler.ext.as_ref().unwrap();
    assert_eq!(
        ext.defense,
        Some(armor_defense(
            ext.seed,
            installed.base("buc", "minac"),
            installed.base("buc", "maxac")
        ))
    );
    assert_eq!(retail[APPEARANCE][5], WEAPON_GFX[3].2);
    assert_eq!(retail[APPEARANCE][7], BUCKLER_GFX);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn fresh_characters_of_every_class_are_created_saved_and_reloaded() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data = Path::new(&data);
    let installed = Installed::read(data);
    let retail = retail();
    let (retail_items, _) = decode_items(&retail, ITEMS_RETAIL, &installed.item_tables);
    let directory = tempfile::tempdir().unwrap();
    let unbound: [ExpectedHotkey; HOTKEY_SLOTS] = std::array::from_fn(|slot| (slot as u8, None));
    let mut failures = Vec::new();

    for (class_id, name) in NAMES.into_iter().enumerate() {
        let class_id = class_id as u8;
        let character = CharacterFixture {
            name,
            class_id,
            strength: None,
            ranks: &[],
        };
        // The client's new-character file: a header with the new-character status bit.
        let path = directory.path().join(format!("{name}.d2s"));
        let mut fresh = retail[..HEADER_LEN].to_vec();
        fresh[NAME].fill(0);
        fresh[0x14..0x14 + name.len()].copy_from_slice(name.as_bytes());
        fresh[0x24] = 0x21;
        fresh[0x28] = class_id;
        fresh[0x88..0xa8].fill(0xff);
        fresh[INIT_SEED].fill(0);
        finalize_character_save(&mut fresh);
        fs::write(&path, &fresh).unwrap();

        let session = |expected_saved: Option<&[u8]>| {
            let mut command = Host::character_command(data, &path, false, 1);
            command.arg("--persist");
            let (server, address) = Host::spawn(command);
            let mut peer = ready_saved_character(address, false, false, character);
            send_join_act(&mut peer);
            assert_character_bootstrap_with_portal_flags(
                &mut peer,
                character,
                1,
                &unbound,
                installed_owner_portal_flags(),
            );
            // The Act I load that follows the bootstrap is not this test's subject.
            peer.write_all(&ADMISSION_PING).unwrap();
            while receive(&mut peer) != ServerMessage::Motion(ServerMotion::Pong { module: 0 }) {}
            if let Some(saved) = expected_saved {
                assert_eq!(fs::read(&path).unwrap(), saved, "{name}: saved before leave");
            }
            let before = SystemTime::now();
            leave_character(&mut peer);
            server.finish();
            let after = SystemTime::now();
            let written = fs::read(&path).unwrap();
            let time = u64::from(u32::from_le_bytes(written[TIME].try_into().unwrap()));
            let since = |moment: SystemTime| moment.duration_since(UNIX_EPOCH).unwrap().as_secs();
            assert!(
                (since(before)..=since(after)).contains(&time),
                "{name}: save time {time}"
            );
            written
        };

        let created = session(Some(&fresh));
        let expected = expected_created(&installed, &retail, &retail_items, class_id, name, &created);
        failures.extend(save_difference(&created, &expected, &format!("{name} created")));

        let reloaded = session(None);
        let items = STATS_OFFSET + installed.stats(class_id).len() + 2 + SKILL_COUNT;
        let expected = expected_reloaded(&created, &reloaded, items, &installed.item_tables);
        failures.extend(save_difference(&reloaded, &expected, &format!("{name} reloaded")));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
