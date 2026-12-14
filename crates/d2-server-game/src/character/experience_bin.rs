use std::io;

use d2_tables::table::Table;
use crate::data_source::DataSource;

use crate::player_classes::PlayerClasses;
use crate::preset_resources::table_records;

use super::bootstrap::text_skill_cap;

const BIN_MEMBER: &str = r"data\global\excel\experience.bin";
// The archive reader decodes the whole member. Bound its allocation independently
// of the format's signed record count.
const MAX_BIN_BYTES: u32 = 1 << 20;

pub(super) enum SkillCapSource {
    Compiled(u8),
    Text(Table),
}

impl SkillCapSource {
    pub(super) fn level_cap(&self) -> io::Result<u8> {
        match self {
            Self::Compiled(cap) => Ok(*cap),
            Self::Text(table) => text_skill_cap(table),
        }
    }
}

pub(super) fn read(archives: &mut DataSource) -> io::Result<SkillCapSource> {
    let Some(member) = archives
        .read_gameplay_bounded(BIN_MEMBER, MAX_BIN_BYTES)
        .map_err(io::Error::other)?
    else {
        return super::read_excel(archives, "experience.txt").map(SkillCapSource::Text);
    };
    decode_for(&member.bytes, PlayerClasses::for_source(archives))
        .map(SkillCapSource::Compiled)
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("{BIN_MEMBER} from {}: {error}", member.archive),
            )
        })
}

fn decode_for(bytes: &[u8], roster: PlayerClasses) -> io::Result<u8> {
    let (_, records) = table_records(bytes, "experience.bin", roster.experience_stride())?;
    // The base-skill writer uses row zero's Class[0] MaxLvl cap for every class.
    let cap = i32::from_le_bytes(*records.first_chunk::<4>().unwrap());
    if cap <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid Class[0] MaxLvl {cap}"),
        ));
    }
    // A cap beyond the saved rank's byte width leaves all saved ranks unchanged.
    Ok(u8::try_from(cap).unwrap_or(u8::MAX))
}

#[cfg(test)]
mod tests {
    use std::{fmt::Write as _, fs, path::Path};

    use d2_save::{save_header::{MAGIC, VERSION, checksum}, save_sections::{SKILL_COUNT, STATS_OFFSET, encode_stats}};
    use crate::session::{Application, ApplicationLoad};
    use d2_gs::d2gs_messages::ServerMessage;
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    use super::*;
    use crate::{
        character::CharacterAdmission, preset_resources::fixtures::authored_character_archives,
    };

    fn decode(bytes: &[u8]) -> io::Result<u8> {
        decode_for(bytes, PlayerClasses::Legacy)
    }

    fn compiled(cap: i32) -> Vec<u8> {
        let mut bytes = vec![0; 4 + 2 * 32];
        bytes[..4].copy_from_slice(&2_i32.to_le_bytes());
        bytes[4..8].copy_from_slice(&cap.to_le_bytes());
        bytes[8..12].copy_from_slice(&41_i32.to_le_bytes());
        bytes[36..40].copy_from_slice(&90_i32.to_le_bytes());
        bytes
    }

    fn write_archive(directory: &Path, archive_name: &str, members: &[(&str, &[u8])]) {
        let mut archive =
            MpqArchive::create(directory.join(archive_name), CreateOptions::default()).unwrap();
        for &(name, bytes) in members {
            archive
                .add_file_from_bytes(name, bytes, AddFileOptions::default())
                .unwrap();
        }
    }

    fn classic_save(class_id: u8) -> Vec<u8> {
        let mut bytes = vec![0; STATS_OFFSET];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[20..28].copy_from_slice(b"CapProbe");
        bytes[40] = class_id;
        bytes[0x2a] = SKILL_COUNT as u8;
        bytes[43] = 1;
        for record in bytes[super::super::hotkeys::HOTKEYS].chunks_exact_mut(4) {
            record[..2].copy_from_slice(&u16::MAX.to_le_bytes());
        }
        bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
        bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
        for offset in [641, 665, 689] {
            bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
        }
        bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
        bytes.extend(encode_stats(&[], |_| None).unwrap());
        bytes.extend_from_slice(b"if");
        let mut ranks = [0; SKILL_COUNT];
        ranks[0] = 30;
        bytes.extend(ranks);
        bytes.extend_from_slice(b"JM\0\0JM\0\0");
        let length = bytes.len() as u32;
        bytes[8..12].copy_from_slice(&length.to_le_bytes());
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        bytes
    }

    #[test]
    fn compiled_row_zero_class_zero_cap_reaches_the_owner_skill_packet() {
        let directory = authored_character_archives();
        let path = directory.path().join("CapProbe.d2s");
        let save = classic_save(0);
        fs::write(&path, &save).unwrap();

        let assert_base_ranks = |path: &Path, first_skill: u8, rank: u8| {
            let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
            let (_, mut admission) = CharacterAdmission::open(path, 7, 9, &mut archives).unwrap();
            let ApplicationLoad::ReadyGrouped(packets) = admission.load().unwrap() else {
                panic!("expected grouped owner bootstrap");
            };
            let mut levels = packets
                .iter()
                .filter(|packet| matches!(packet, ServerMessage::BaseSkillLevels(_)));
            assert_eq!(
                levels.next().unwrap().encode(),
                [0x94, 2, 1, 0, 0, 0, 0, 0, 1, first_skill, 0, rank]
            );
            assert!(levels.next().is_none());
        };

        // The base archive provides only Experience TXT with MaxLvl 99.
        assert_base_ranks(&path, 1, 30);

        let mut skills = String::from("skill\tId\tcharclass\nAttack\t0\t\n");
        for (first, class) in [(1, "ama"), (SKILL_COUNT + 1, "sor")] {
            for id in first..first + SKILL_COUNT {
                writeln!(skills, "SavedSkill{id}\t{id}\t{class}").unwrap();
            }
        }
        let mut classes = String::from("class");
        for id in 1..=10 {
            write!(classes, "\tSkill {id}").unwrap();
        }
        classes.push_str("\nAmazon\nSorceress\n");
        write_archive(
            directory.path(),
            "d2exp.mpq",
            &[
                (BIN_MEMBER, &compiled(29)),
                (r"data\global\excel\skills.txt", skills.as_bytes()),
                (r"data\global\excel\charstats.txt", classes.as_bytes()),
            ],
        );
        assert_base_ranks(&path, 1, 29);
        write_archive(
            directory.path(),
            "Patch_D2.mpq",
            &[(BIN_MEMBER, &compiled(22))],
        );
        assert_base_ranks(&path, 1, 22);

        // A class-specific lookup would use Class[1] = 41 and leave this rank at 30.
        let sorceress_path = directory.path().join("CapProbeSor.d2s");
        let sorceress_save = classic_save(1);
        fs::write(&sorceress_path, &sorceress_save).unwrap();
        assert_base_ranks(&sorceress_path, 31, 22);
        assert_eq!(fs::read(path).unwrap(), save);
        assert_eq!(fs::read(sorceress_path).unwrap(), sorceress_save);
    }

    #[test]
    fn session_save_caps_loaded_and_changed_class_ranks() {
        use crate::character::live_world::LiveSave;
        use d2_save::save_sections::CountedCharacterSections;

        let directory = authored_character_archives();
        write_archive(directory.path(), "d2exp.mpq", &[(BIN_MEMBER, &compiled(22))]);
        let path = directory.path().join("CapProbe.d2s");
        fs::write(&path, classic_save(0)).unwrap();
        let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
        let (_, mut admission) = CharacterAdmission::open(&path, 7, 9, &mut archives).unwrap();
        admission.host_open_game().unwrap();
        let ApplicationLoad::ReadyGrouped(packets) = admission.load().unwrap() else {
            panic!("expected grouped owner bootstrap");
        };
        let announced = packets
            .iter()
            .find_map(|packet| match packet {
                ServerMessage::BaseSkillLevels(list) => list.skills.iter().find(|entry| entry.skill == 1),
                _ => None,
            })
            .unwrap();
        assert_eq!(announced.level, 22);

        let mut expected = [0; SKILL_COUNT];
        expected[0] = announced.level;
        let saved = admission.network_save().unwrap().unwrap();
        let sections = CountedCharacterSections::parse(&saved, |_| None).unwrap();
        assert_eq!(sections.skill_ranks, &expected);

        let mut ranks = vec![0; SKILL_COUNT];
        ranks[0] = 7;
        ranks[SKILL_COUNT - 1] = 255;
        admission.set_live_save(LiveSave {
            skills: Some(ranks),
            ..Default::default()
        });
        expected[0] = 7;
        expected[SKILL_COUNT - 1] = 22;
        let saved = admission.network_save().unwrap().unwrap();
        let sections = CountedCharacterSections::parse(&saved, |_| None).unwrap();
        assert_eq!(sections.skill_ranks, &expected);
    }

    #[test]
    fn compiled_only_and_invalid_winning_member_have_no_text_dependency() {
        let directory = tempfile::tempdir().unwrap();
        write_archive(
            directory.path(),
            "d2data.mpq",
            &[(BIN_MEMBER, &compiled(59))],
        );
        let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
        assert_eq!(read(&mut archives).unwrap().level_cap().unwrap(), 59);
        drop(archives);

        let directory = authored_character_archives();
        let path = directory.path().join("CapProbe.d2s");
        fs::write(&path, classic_save(0)).unwrap();
        write_archive(
            directory.path(),
            "d2exp.mpq",
            &[(BIN_MEMBER, &compiled(59))],
        );
        let truncated = compiled(22);
        let oversized = vec![0; MAX_BIN_BYTES as usize + 1];
        for (invalid, expected) in [
            (&truncated[..truncated.len() - 1], "payload bytes"),
            (oversized.as_slice(), "read limit"),
        ] {
            write_archive(directory.path(), "Patch_D2.mpq", &[(BIN_MEMBER, invalid)]);
            let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
            let error = CharacterAdmission::open(&path, 7, 9, &mut archives)
                .err()
                .expect("invalid winning member must not fall through");
            let detail = error.to_string();
            assert!(
                detail.contains("experience.bin")
                    && detail.contains("Patch_D2.mpq")
                    && detail.contains(expected),
                "{detail}"
            );
        }
    }

    #[test]
    fn compiled_boundaries_use_signed_count_and_cap() {
        assert_eq!(decode(&compiled(255)).unwrap(), 255);
        assert_eq!(decode(&compiled(300)).unwrap(), 255);
        for invalid in [0, -1, i32::MIN] {
            let error = decode(&compiled(invalid)).unwrap_err();
            assert!(error.to_string().contains("Class[0] MaxLvl"));
        }
        for invalid in [0_i32, -1, i32::MAX] {
            let mut bytes = compiled(22);
            bytes[..4].copy_from_slice(&invalid.to_le_bytes());
            assert!(
                decode(&bytes)
                    .unwrap_err()
                    .to_string()
                    .contains("record count")
            );
        }
        let mut trailing = compiled(22);
        trailing.push(0);
        assert!(
            decode(&trailing)
                .unwrap_err()
                .to_string()
                .contains("payload bytes")
        );
    }
}
