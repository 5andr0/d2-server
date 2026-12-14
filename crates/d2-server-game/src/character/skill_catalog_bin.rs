use std::{io, sync::Arc};

use d2_save::save_sections::SKILL_COUNT;
use d2_tables::table::Table;
use crate::{archives::ArchiveMember, data_source::DataSource};

use crate::preset_resources::table_records;

use crate::player_classes::PlayerClasses;
use super::bootstrap::{ATTACK, CharacterBootstrap};

const SKILLS_MEMBER: &str = r"data\global\excel\skills.bin";
const CHARSTATS_MEMBER: &str = r"data\global\excel\charstats.bin";
// Record sizes are fixed and the skill count must stay below 0x7fff.
const SKILL_BYTES: usize = 0x23c;
const CHARSTAT_BYTES: usize = 0xc4;
const MAX_SKILLS: usize = 0x7ffe;
const MAX_SKILL_BYTES: u32 = (4 + SKILL_BYTES * MAX_SKILLS) as u32;
const FIRST_DEFAULT: usize = 0xae;
const DEFAULT_COUNT: usize = 10;
// Mask for passive and aura flags, followed by the passive state field offset.
const PASSIVE_OR_AURA: u8 = 0x30;
const PASSIVE_STATE: usize = 0x94;
type RankedSkills = Vec<[u16; SKILL_COUNT]>;

pub(super) enum SkillCatalogSource {
    Text { skills: Table, classes: Table, roster: PlayerClasses },
    Compiled(CompiledSkillCatalog),
}

pub(super) struct CompiledSkillCatalog {
    plain_skill_rows: Arc<[bool]>,
    class_skills: RankedSkills,
    default_skills: Vec<Vec<u16>>,
}

impl SkillCatalogSource {
    pub(super) fn bootstrap(
        &self,
        stat_cost: &Table,
        class_id: u8,
        read_level_cap: impl FnOnce() -> io::Result<u8>,
    ) -> io::Result<CharacterBootstrap> {
        match self {
            Self::Text { skills, classes, roster } => CharacterBootstrap::from_tables_with_cap(
                skills,
                classes,
                stat_cost,
                class_id,
                *roster,
                read_level_cap,
            ),
            Self::Compiled(catalog) => {
                let index = usize::from(class_id);
                let defaults = catalog
                    .default_skills
                    .get(index)
                    .ok_or_else(|| invalid_data("invalid character class for starting skills"))?;
                CharacterBootstrap::from_skill_ids(
                    catalog.plain_skill_rows.len(),
                    defaults.clone(),
                    catalog.class_skills[index],
                    Some(Arc::clone(&catalog.plain_skill_rows)),
                    stat_cost,
                    read_level_cap,
                )
            }
        }
    }
}

pub(super) fn read(archives: &mut DataSource) -> io::Result<SkillCatalogSource> {
    let roster = PlayerClasses::for_source(archives);
    let max_classes = (4 + CHARSTAT_BYTES * roster.count()) as u32;
    let skills = archives
        .read_gameplay_bounded(SKILLS_MEMBER, MAX_SKILL_BYTES)
        .map_err(io::Error::other)?;
    let classes = archives
        .read_gameplay_bounded(CHARSTATS_MEMBER, max_classes)
        .map_err(io::Error::other)?;
    match (skills, classes) {
        (None, None) => Ok(SkillCatalogSource::Text {
            skills: super::read_excel(archives, "skills.txt")?,
            classes: super::read_excel(archives, "charstats.txt")?,
            roster,
        }),
        (Some(skills), Some(classes)) => {
            let (class_skills, plain_skill_rows) = decode_skills(&skills.bytes, roster)
                .map_err(|error| member_error(SKILLS_MEMBER, &skills, error))?;
            let default_skills = decode_defaults(&classes.bytes, plain_skill_rows.len(), roster)
                .map_err(|error| member_error(CHARSTATS_MEMBER, &classes, error))?;
            Ok(SkillCatalogSource::Compiled(CompiledSkillCatalog {
                plain_skill_rows,
                class_skills,
                default_skills,
            }))
        }
        (Some(skills), None) => Err(invalid_data(format!(
            "{SKILLS_MEMBER} from {} requires {CHARSTATS_MEMBER}",
            skills.archive,
        ))),
        (None, Some(classes)) => Err(invalid_data(format!(
            "{CHARSTATS_MEMBER} from {} requires {SKILLS_MEMBER}",
            classes.archive,
        ))),
    }
}

fn decode_skills(bytes: &[u8], roster: PlayerClasses) -> io::Result<(RankedSkills, Arc<[bool]>)> {
    let (count, records) = table_records(bytes, "skills.bin", SKILL_BYTES)?;
    let count = count as usize;
    if count > MAX_SKILLS {
        return Err(invalid_data(format!("invalid skill record count {count}")));
    }

    let mut plain_skill_rows = Vec::with_capacity(count);
    let mut ranked = vec![[0; SKILL_COUNT]; roster.count()];
    let mut counts = vec![0_usize; roster.count()];
    for (ordinal, record) in records.chunks_exact(SKILL_BYTES).enumerate() {
        let id = u16::from_le_bytes([record[0], record[1]]);
        if usize::from(id) != ordinal {
            return Err(invalid_data(format!(
                "skill ID {id} does not match record {ordinal}",
            )));
        }
        let passive_state = i16::from_le_bytes([record[PASSIVE_STATE], record[PASSIVE_STATE + 1]]);
        plain_skill_rows
            .push(record[0x04] & PASSIVE_OR_AURA == 0 && matches!(passive_state, -1 | 0));
        let class = record[0x0c] as i8;
        if class == -1 {
            continue;
        }
        let class_index = class as usize;
        let slots = ranked
            .get_mut(class_index)
            .ok_or_else(|| invalid_data(format!("skill {id} has invalid class {class}")))?;
        let next = &mut counts[class_index];
        let slot = slots.get_mut(*next).ok_or_else(|| {
            invalid_data(format!(
                "{} has more than {SKILL_COUNT} skill records",
                roster.codes()[class_index],
            ))
        })?;
        *slot = id;
        *next += 1;
    }
    for (code, count) in roster.codes().iter().zip(counts) {
        if count != SKILL_COUNT {
            return Err(invalid_data(format!(
                "{code} has {count} skill records, expected {SKILL_COUNT}",
            )));
        }
    }
    Ok((ranked, plain_skill_rows.into()))
}

fn decode_defaults(bytes: &[u8], skill_count: usize, roster: PlayerClasses) -> io::Result<Vec<Vec<u16>>> {
    let (count, records) = table_records(bytes, "charstats.bin", CHARSTAT_BYTES)?;
    if count as usize != roster.count() {
        return Err(invalid_data(format!(
            "charstats.bin has {count} class records, expected {}", roster.count(),
        )));
    }

    let mut classes = vec![vec![ATTACK]; roster.count()];
    for (class, (defaults, record)) in classes
        .iter_mut()
        .zip(records.chunks_exact(CHARSTAT_BYTES))
        .enumerate()
    {
        // StartSkill at 0xac is a separate field. Bootstrap grants Skill 1 through Skill 10.
        let fields = &record[FIRST_DEFAULT..FIRST_DEFAULT + DEFAULT_COUNT * 2];
        for (slot, word) in fields.chunks_exact(2).enumerate() {
            let raw = i16::from_le_bytes([word[0], word[1]]);
            if raw == -1 {
                continue;
            }
            let id = u16::try_from(raw)
                .ok()
                .filter(|&id| usize::from(id) < skill_count)
                .ok_or_else(|| {
                    invalid_data(format!(
                        "class {class} Skill {} has invalid skill ID {raw}",
                        slot + 1,
                    ))
                })?;
            if defaults.contains(&id) {
                return Err(invalid_data(format!(
                    "class {class} has duplicate starting skill ID {id}",
                )));
            }
            defaults.push(id);
        }
    }
    Ok(classes)
}

fn member_error(path: &str, member: &ArchiveMember, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{path} from {}: {error}", member.archive),
    )
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use d2_gs::d2gs_messages::{ServerMessage, s2c};
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    use super::*;

    const CLASS_COUNT: usize = PlayerClasses::Legacy.count();
    const SKILL_COUNT_WITH_UTILITY: usize = CLASS_COUNT * SKILL_COUNT + 2;
    const UTILITY_SKILL: u16 = (SKILL_COUNT_WITH_UTILITY - 1) as u16;

    fn records(count: usize, stride: usize) -> Vec<u8> {
        let mut bytes = vec![0; 4 + count * stride];
        bytes[..4].copy_from_slice(&(count as i32).to_le_bytes());
        bytes
    }

    fn record(bytes: &mut [u8], stride: usize, ordinal: usize) -> &mut [u8] {
        let begin = 4 + stride * ordinal;
        &mut bytes[begin..begin + stride]
    }

    fn skill_rows() -> Vec<u8> {
        let mut bytes = records(SKILL_COUNT_WITH_UTILITY, SKILL_BYTES);
        for id in 0..SKILL_COUNT_WITH_UTILITY {
            let row = record(&mut bytes, SKILL_BYTES, id);
            row[..2].copy_from_slice(&(id as u16).to_le_bytes());
            row[0x0c] = if id == 0 || id == usize::from(UTILITY_SKILL) {
                0xff
            } else {
                ((id - 1) % CLASS_COUNT) as u8
            };
        }
        bytes
    }

    fn charstat_rows() -> Vec<u8> {
        let mut bytes = records(CLASS_COUNT, CHARSTAT_BYTES);
        for class in 0..CLASS_COUNT {
            let row = record(&mut bytes, CHARSTAT_BYTES, class);
            row[FIRST_DEFAULT..FIRST_DEFAULT + DEFAULT_COUNT * 2].fill(0xff);
            // This intentionally out-of-range StartSkill must never be read.
            row[0xac..FIRST_DEFAULT].copy_from_slice(&i16::MIN.to_le_bytes());
        }
        set_default(&mut bytes, 0, 0, 1);
        set_default(&mut bytes, 0, 2, UTILITY_SKILL as i16);
        bytes
    }

    fn set_default(bytes: &mut [u8], class: usize, slot: usize, id: i16) {
        let row = record(bytes, CHARSTAT_BYTES, class);
        let offset = FIRST_DEFAULT + slot * 2;
        row[offset..offset + 2].copy_from_slice(&id.to_le_bytes());
    }

    fn write_archive(dir: &Path, name: &str, members: &[(&str, &[u8])]) {
        let mut archive = MpqArchive::create(dir.join(name), CreateOptions::default()).unwrap();
        for &(member, bytes) in members {
            archive
                .add_file_from_bytes(member, bytes, AddFileOptions::default())
                .unwrap();
        }
    }

    #[test]
    fn native_d2r_progression_keeps_class_seven_out_of_legacy() {
        let mut skills = records(403, SKILL_BYTES);
        for id in 0..403 {
            let row = record(&mut skills, SKILL_BYTES, id);
            row[..2].copy_from_slice(&(id as u16).to_le_bytes());
            row[0x0c] = match id {
                1..=210 => ((id - 1) / SKILL_COUNT) as u8,
                373..=402 => 7,
                _ => 0xff,
            };
        }
        let (ranked, _) = decode_skills(&skills, PlayerClasses::RotW).unwrap();
        assert_eq!(ranked[7], std::array::from_fn(|i| 373 + i as u16));
        assert!(decode_skills(&skills, PlayerClasses::Legacy).is_err());
        assert!(decode_defaults(&charstat_rows(), 403, PlayerClasses::RotW).is_err());
        record(&mut skills, SKILL_BYTES, 402)[0x0c] = 0xff;
        assert!(decode_skills(&skills, PlayerClasses::RotW).unwrap_err().to_string().contains("war has 29"));

        let dir = tempfile::tempdir().unwrap();
        write_archive(dir.path(), "d2data.mpq", &[(CHARSTATS_MEMBER, &charstat_rows())]);
        let mut legacy = DataSource::open_legacy(dir.path(), false).unwrap();
        assert!(crate::character::ordinary_walk::velocities(&mut legacy, [0, 7]).is_err());
    }

    #[test]
    fn native_d2r_progression_installed() {
        use crate::character::{egress_client, experience_bin, ordinary_walk, read_excel};
        use crate::monster::{
            live::combat::tables::{arms, class_levels},
            tables::{ANIMDATA_MEMBER, AnimData, EXPERIENCE_MEMBER, ExperienceTable},
        };

        let paths: Vec<_> = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
            .into_iter()
            .filter_map(std::env::var_os)
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .collect();
        if paths.is_empty() {
            eprintln!("skipped: no D2R extraction or installation configured");
            return;
        }
        let stat_cost = Table::parse(
            "itemstatcost.txt",
            b"ID\tSend Bits\tSend Param Bits\tSigned\n172\t2\t\t\n",
        );
        for path in paths {
            let mut data = DataSource::open_native_d2r(&path).unwrap();
            let roster = PlayerClasses::for_source(&data);
            assert_eq!(roster, PlayerClasses::RotW);
            let cap = experience_bin::read(&mut data).unwrap().level_cap().unwrap();
            assert_eq!(cap, 99);
            let catalog = read(&mut data).unwrap();
            let SkillCatalogSource::Compiled(compiled) = &catalog else {
                panic!("expected gameplay records for {}", path.display());
            };
            assert_eq!(compiled.class_skills[7], std::array::from_fn(|i| 373 + i as u16));
            assert!(catalog.bootstrap(&stat_cost, 8, || Ok(cap)).is_err());

            let skills = read_excel(&mut data, "skills.txt").unwrap();
            let classes = read_excel(&mut data, "charstats.txt").unwrap();
            let text = SkillCatalogSource::Text { skills, classes, roster };
            let bootstrap = catalog.bootstrap(&stat_cost, 7, || Ok(cap)).unwrap();
            let mut ranks = [0; SKILL_COUNT];
            ranks[0] = 3;
            ranks[29] = 4;
            let levels = bootstrap.base_skill_levels(&ranks);
            assert_eq!(levels, text.bootstrap(&stat_cost, 7, || Ok(cap)).unwrap().base_skill_levels(&ranks));
            assert_eq!(levels[levels.len() - 2].skill, 373);
            assert_eq!(levels.last().unwrap().skill, 402);
            assert!(!levels.iter().any(|entry| entry.skill == 395)); // StartSkill is not a grant.

            let member = data.read_gameplay(CHARSTATS_MEMBER).unwrap().unwrap();
            let (_, rows) = table_records(&member.bytes, "charstats.bin", CHARSTAT_BYTES).unwrap();
            let warlock = &rows[7 * CHARSTAT_BYTES..];
            assert_eq!(&warlock[0x30..0x36], &[15, 20, 20, 25, 86, 30]);
            let level = class_levels(&member.bytes, roster).unwrap()[7];
            assert_eq!((level.life_per_level, level.stamina_per_level, level.mana_per_level), (8, 4, 6));
            assert_eq!((level.stat_per_level, level.skills_per_level), (5, 1));
            assert_eq!(ordinary_walk::velocities(&mut data, [7, 0]).unwrap()[0], (6, 9));
            assert!(ordinary_walk::velocities(&mut data, [0, 8]).is_err());
            assert_eq!(egress_client::class_mana_regen(&mut data, 7).unwrap(), Some(120));

            let experience = data.read_gameplay(EXPERIENCE_MEMBER).unwrap().unwrap();
            let xp = ExperienceTable::parse_for(&experience.bytes, roster).unwrap();
            assert_eq!((xp.max_level(7), xp.exp_ratio(0)), (99, 10));
            assert_eq!((xp.line_level(7, 98), xp.exp_ratio(98)), (3_520_485_254, 6));
            let anim = data.read(ANIMDATA_MEMBER).unwrap().unwrap();
            let anim = AnimData::parse_for(&anim.bytes, roster).unwrap();
            assert_eq!(&arms(&anim, 7, None, None).attack.name, b"WKA1HTH\0");
        }
    }

    #[test]
    fn separate_winning_bins_feed_typed_owner_skill_levels_without_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut compiled_skills = skill_rows();
        record(&mut compiled_skills, SKILL_BYTES, 0)[PASSIVE_STATE..PASSIVE_STATE + 2]
            .copy_from_slice(&(-1_i16).to_le_bytes());
        record(&mut compiled_skills, SKILL_BYTES, 1)[0x04] = 0x40;
        record(&mut compiled_skills, SKILL_BYTES, 2)[0x04] = 0x10;
        record(&mut compiled_skills, SKILL_BYTES, 3)[0x04] = 0x20;
        for (id, state) in [(4, 1_i16), (5, -2)] {
            record(&mut compiled_skills, SKILL_BYTES, id)[PASSIVE_STATE..PASSIVE_STATE + 2]
                .copy_from_slice(&state.to_le_bytes());
        }
        write_archive(
            dir.path(),
            "d2data.mpq",
            &[
                (SKILLS_MEMBER, &compiled_skills),
                (CHARSTATS_MEMBER, b"superseded"),
            ],
        );
        write_archive(
            dir.path(),
            "Patch_D2.mpq",
            &[(CHARSTATS_MEMBER, &charstat_rows())],
        );
        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let catalog = read(&mut archives).unwrap();
        let stat_cost = Table::parse(
            "itemstatcost.txt",
            b"ID\tSend Bits\tSend Param Bits\tSigned\n172\t2\t\t\n",
        );
        let bootstrap = catalog.bootstrap(&stat_cost, 0, || Ok(22)).unwrap();
        assert_eq!(bootstrap.skill_count(), SKILL_COUNT_WITH_UTILITY);
        let mut ranks = [0; SKILL_COUNT];
        ranks[0] = 3;
        ranks[1] = 30;
        let skills = bootstrap.base_skill_levels(&ranks);
        assert!(bootstrap.held_skills_are_plain(&skills));
        assert!(!bootstrap.held_skills_are_plain(&[]));
        for skill in [2, 3, 4, 5, u16::MAX] {
            let mut held = skills.clone();
            held.push(s2c::SkillLevel { skill, level: 1 });
            assert!(
                !bootstrap.held_skills_are_plain(&held),
                "held skill {skill}"
            );
        }
        assert!(!bootstrap.held_skills_are_plain(&[s2c::SkillLevel {
            skill: ATTACK,
            level: 0,
        }]));
        let unit_id = 0x0403_0201;
        let packets = bootstrap
            .packets(
                s2c::CreatePlayer {
                    unit_id,
                    ..Default::default()
                },
                &skills,
            )
            .unwrap();
        assert_eq!(
            packets
                .iter()
                .map(ServerMessage::opcode)
                .collect::<Vec<_>>(),
            [0x59, 0xaa, 0x76, 0x94],
        );
        let wire = packets[3].encode();
        assert_eq!(
            wire,
            [
                0x94, 0x04, 0x01, 0x02, 0x03, 0x04, 0x00, 0x00, 0x01, 0x01, 0x00, 0x03, 0xd3, 0x00,
                0x01, 0x08, 0x00, 0x16
            ],
        );
        assert_eq!(
            ServerMessage::decode(&wire).unwrap(),
            ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                unit_id,
                skills: [(ATTACK, 1), (1, 3), (UTILITY_SKILL, 1), (8, 22)]
                    .map(|(skill, level)| s2c::SkillLevel { skill, level })
                    .to_vec(),
            }),
        );
        assert!(catalog.bootstrap(&stat_cost, 7, || Ok(22)).is_err());
    }

    #[test]
    fn only_a_genuinely_absent_pair_uses_existing_text_sources() {
        const SKILLS_TXT: &str = r"data\global\excel\skills.txt";
        const CHARSTATS_TXT: &str = r"data\global\excel\charstats.txt";
        let text = [
            (SKILLS_TXT, &b"skill\tId\tcharclass\nAttack\t0\t\n"[..]),
            (
                CHARSTATS_TXT,
                &b"class\tSkill 1\nAmazon\nExpansion\nDruid\n"[..],
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        write_archive(dir.path(), "d2data.mpq", &text);
        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let SkillCatalogSource::Text { skills, classes, .. } = read(&mut archives).unwrap() else {
            panic!("expected the original TXT source");
        };
        assert_eq!(skills.records().len(), 1);
        assert_eq!(classes.rows.len(), 3);
        assert_eq!(classes.records().len(), 2);

        for (member, missing, bytes) in [
            (SKILLS_MEMBER, "charstats.bin", skill_rows()),
            (CHARSTATS_MEMBER, "skills.bin", charstat_rows()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_archive(dir.path(), "d2data.mpq", &text);
            write_archive(dir.path(), "Patch_D2.mpq", &[(member, &bytes)]);
            let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
            let error = read(&mut archives).err().unwrap().to_string();
            assert!(
                error.contains(member) && error.contains("Patch_D2.mpq") && error.contains(missing),
                "{error}"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        write_archive(
            dir.path(),
            "d2data.mpq",
            &[
                (SKILLS_MEMBER, &skill_rows()),
                (CHARSTATS_MEMBER, &charstat_rows()),
            ],
        );
        write_archive(dir.path(), "Patch_D2.mpq", &[(SKILLS_MEMBER, b"bad")]);
        let mut archives = DataSource::open_legacy(dir.path(), false).unwrap();
        let error = read(&mut archives).err().unwrap().to_string();
        assert!(
            error.contains(SKILLS_MEMBER)
                && error.contains("Patch_D2.mpq")
                && error.contains("record count"),
            "{error}"
        );
    }

    #[test]
    fn checks_compiled_counts_ordinals_class_shapes_and_default_references() {
        let skills = skill_rows();
        let classes = charstat_rows();
        let expected = decode_skills(&skills, PlayerClasses::Legacy).unwrap();
        let mut adjacent = skills.clone();
        // The name linker writes only the first two bytes of a Skills record.
        for bytes in [[0x01, 0x00], [0x00, 0x80]] {
            record(&mut adjacent, SKILL_BYTES, 1)[2..4].copy_from_slice(&bytes);
            assert_eq!(decode_skills(&adjacent, PlayerClasses::Legacy).unwrap(), expected);
        }
        assert!(
            decode_skills(&skills[..skills.len() - 1], PlayerClasses::Legacy)
                .unwrap_err()
                .to_string()
                .contains("payload bytes")
        );
        assert!(
            decode_defaults(
                &records(CLASS_COUNT - 1, CHARSTAT_BYTES),
                SKILL_COUNT_WITH_UTILITY,
                PlayerClasses::Legacy,
            )
            .unwrap_err()
            .to_string()
            .contains("expected 7")
        );
        for (class_byte, expected) in [
            (0xfe, "invalid class -2"),
            (7, "invalid class 7"),
            (0xff, "ama has 29 skill records"),
            (1, "sor has more than 30 skill records"),
        ] {
            let mut bad = skills.clone();
            record(&mut bad, SKILL_BYTES, 1)[0x0c] = class_byte;
            assert!(
                decode_skills(&bad, PlayerClasses::Legacy)
                    .unwrap_err()
                    .to_string()
                    .contains(expected),
                "{expected}"
            );
        }
        let mut bad = skills;
        record(&mut bad, SKILL_BYTES, 1)[0] = 0;
        assert!(
            decode_skills(&bad, PlayerClasses::Legacy)
                .unwrap_err()
                .to_string()
                .contains("skill ID 0 does not match record 1")
        );

        for (id, expected) in [
            (-2, "invalid skill ID -2"),
            (SKILL_COUNT_WITH_UTILITY as i16, "invalid skill ID 212"),
            (0, "duplicate starting skill ID 0"),
            (1, "duplicate starting skill ID 1"),
        ] {
            let mut bad = classes.clone();
            set_default(&mut bad, 0, 1, id);
            assert!(
                decode_defaults(&bad, SKILL_COUNT_WITH_UTILITY, PlayerClasses::Legacy)
                    .unwrap_err()
                    .to_string()
                    .contains(expected),
                "{expected}"
            );
        }
    }
}
