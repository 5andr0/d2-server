use std::{collections::HashMap, io, sync::Arc};

use d2_save::save_sections::SKILL_COUNT;
use d2_tables::table::Table;
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, unit_states::{SendWidth, StateMessage, StateStat}};

use crate::player_classes::PlayerClasses;

pub(super) const ATTACK: u16 = 0;
pub(super) const PLAYER_UNIT_TYPE: u8 = 0;
const ALIGNMENT_STATE: u8 = 105;
const ALIGNMENT_STAT: u16 = 172;
const PLAYER_ALIGNMENT: i32 = 2;
const STATE_STAT_COLUMNS: &[&str] = &["ID", "Send Bits", "Send Param Bits", "Signed"];

#[derive(Clone, Copy)]
pub(super) struct OwnerAlignmentMetadata {
    pub(super) width: SendWidth,
    pub(super) nosend: bool,
}

#[derive(Clone, Copy)]
pub(super) struct OwnerAlignment {
    pub(super) state: u8,
    pub(super) base_stat: StateStat,
    metadata: OwnerAlignmentMetadata,
}

impl OwnerAlignment {
    pub(super) fn new(metadata: OwnerAlignmentMetadata) -> Self {
        Self {
            state: ALIGNMENT_STATE,
            base_stat: StateStat {
                stat: ALIGNMENT_STAT,
                param: 0,
                value: PLAYER_ALIGNMENT,
            },
            metadata,
        }
    }

    fn packet(self, unit_id: u32) -> io::Result<ServerMessage> {
        let states = if self.metadata.nosend {
            Vec::new()
        } else {
            vec![(self.state, Some(vec![self.base_stat]))]
        };
        StateMessage::All {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id,
            states,
        }
        .to_server_message(|id| (id == ALIGNMENT_STAT).then_some(self.metadata.width))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

fn unique_column(table: &Table, name: &str) -> Option<usize> {
    let mut columns = table
        .header
        .iter()
        .enumerate()
        .filter(|(_, header)| header.eq_ignore_ascii_case(name));
    let (index, _) = columns.next()?;
    columns.next().is_none().then_some(index)
}

pub(super) fn qualified_alignment_width(stat_cost: &Table) -> Option<SendWidth> {
    let id = unique_column(stat_cost, "ID")?;
    let bits = unique_column(stat_cost, "Send Bits")?;
    let param_bits = unique_column(stat_cost, "Send Param Bits")?;
    let signed = unique_column(stat_cost, "Signed")?;
    let mut rows = stat_cost.rows.iter().filter(|row| {
        row.get(id)
            .is_some_and(|cell| cell.trim().parse::<u16>() == Ok(ALIGNMENT_STAT))
    });
    let row = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    let width = |column: usize| {
        let cell = row.get(column)?.trim();
        if !cell.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        cell.parse::<u8>().ok()
    };
    let signed = match row.get(signed)?.trim() {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    // The admitted base value is 2. A signed representation needs a sign bit.
    let min_bits = if signed { 3 } else { 2 };
    let bits = width(bits).filter(|bits| (min_bits..=32).contains(bits))?;
    let param_bits = width(param_bits).filter(|&bits| bits <= 32)?;
    Some(SendWidth {
        bits,
        param_bits,
        signed,
    })
}

pub(super) fn alignment_nosend(states: &Table) -> io::Result<bool> {
    let column = |name: &str| {
        unique_column(states, name)
            .ok_or_else(|| invalid_data(format!("states.txt requires one {name} column")))
    };
    let name = column("state")?;
    let nosend = column("nosend")?;
    let records = states.records();
    let mut alignment = records.iter().enumerate().filter(|(_, row)| {
        row.get(name)
            .is_some_and(|cell| cell.trim().eq_ignore_ascii_case("alignment"))
    });
    let Some((index, row)) = alignment.next() else {
        return Err(invalid_data("states.txt has no alignment record"));
    };
    if index != usize::from(ALIGNMENT_STATE) || alignment.next().is_some() {
        return Err(invalid_data(
            "states.txt requires a unique alignment record at 105",
        ));
    }
    match row.get(nosend).map(|cell| cell.trim()) {
        Some("" | "0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(invalid_data(
            "states.txt has an invalid alignment nosend cell",
        )),
    }
}

pub(super) struct CharacterBootstrap {
    skill_count: usize,
    default_skills: Vec<u16>,
    class_skills: [u16; SKILL_COUNT],
    plain_skill_rows: Option<Arc<[bool]>>,
    level_cap: u8,
    alignment_width: SendWidth,
}

impl CharacterBootstrap {
    #[cfg(test)]
    pub(super) fn from_tables(
        skills: &Table,
        classes: &Table,
        experience: &Table,
        stat_cost: &Table,
        class_id: u8,
    ) -> io::Result<Self> {
        Self::from_tables_with_cap(skills, classes, stat_cost, class_id, PlayerClasses::Legacy, || {
            text_skill_cap(experience)
        })
    }

    pub(super) fn from_tables_with_cap(
        skills: &Table,
        classes: &Table,
        stat_cost: &Table,
        class_id: u8,
        roster: PlayerClasses,
        read_level_cap: impl FnOnce() -> io::Result<u8>,
    ) -> io::Result<Self> {
        let class_index = usize::from(class_id);
        let class_code = roster.codes()
            .get(class_index)
            .ok_or_else(|| invalid_data("invalid character class for starting skills"))?;
        let id_column = if roster == PlayerClasses::RotW { "*Id" } else { "Id" };
        required_columns(skills, &["skill", id_column, "charclass"])?;
        let skill_rows = skills.records();
        let skill_count = skill_rows.len();
        let mut skills_by_name = HashMap::with_capacity(skill_count);
        let mut class_skills = Vec::with_capacity(SKILL_COUNT);
        for (index, row) in skill_rows.iter().enumerate() {
            let id = skills
                .get(row, id_column)
                .parse::<u16>()
                .ok()
                .filter(|&id| usize::from(id) == index)
                .ok_or_else(|| {
                    invalid_data(format!("skills.txt ID does not match record {index}"))
                })?;
            let name = skills.get(row, "skill").to_ascii_lowercase();
            if name.is_empty() || skills_by_name.insert(name, id).is_some() {
                return Err(invalid_data(format!("invalid skill name for record {id}")));
            }
            if skills
                .get(row, "charclass")
                .eq_ignore_ascii_case(class_code)
            {
                class_skills.push(id);
            }
        }
        let class_skills = class_skills.try_into().map_err(|ids: Vec<u16>| {
            invalid_data(format!(
                "{class_code} has {} skill records, expected {SKILL_COUNT}",
                ids.len()
            ))
        })?;

        let class_rows = classes.records();
        let row = class_rows
            .get(class_index)
            .ok_or_else(|| invalid_data(format!("charstats.txt has no class record {class_id}")))?;
        let mut default_skills = vec![ATTACK];
        for slot in 1..=10 {
            let column = format!("Skill {slot}");
            required_columns(classes, &[&column])?;
            let name = classes.get(row, &column).trim();
            if name.is_empty() {
                continue;
            }
            let id = skills_by_name
                .get(&name.to_ascii_lowercase())
                .copied()
                .ok_or_else(|| invalid_data(format!("unknown starting skill {name:?}")))?;
            if default_skills.contains(&id) {
                return Err(invalid_data(format!("duplicate starting skill {name:?}")));
            }
            default_skills.push(id);
        }

        Self::from_skill_ids(
            skill_count,
            default_skills,
            class_skills,
            None,
            stat_cost,
            read_level_cap,
        )
    }

    pub(super) fn from_skill_ids(
        skill_count: usize,
        default_skills: Vec<u16>,
        class_skills: [u16; SKILL_COUNT],
        plain_skill_rows: Option<Arc<[bool]>>,
        stat_cost: &Table,
        read_level_cap: impl FnOnce() -> io::Result<u8>,
    ) -> io::Result<Self> {
        let level_cap = read_level_cap()?;

        required_columns(stat_cost, STATE_STAT_COLUMNS)?;
        let alignment = state_stat_rows(stat_cost, ALIGNMENT_STAT)
            .next()
            .ok_or_else(|| invalid_data("itemstatcost.txt has no alignment stat"))?;
        let alignment_width = read_stat_send_width(stat_cost, alignment, "alignment")?;
        let bootstrap = Self {
            skill_count,
            default_skills,
            class_skills,
            plain_skill_rows,
            level_cap,
            alignment_width,
        };
        // Check the installed send widths when opening the application.
        bootstrap.default_alignment().packet(0)?;
        Ok(bootstrap)
    }

    pub(super) fn skill_count(&self) -> usize {
        self.skill_count
    }

    pub(super) fn held_skills_are_plain(&self, skills: &[s2c::SkillLevel]) -> bool {
        !skills.is_empty()
            && self.plain_skill_rows.as_deref().is_some_and(|plain| {
                skills
                    .iter()
                    .all(|held| held.level > 0 && plain.get(usize::from(held.skill)) == Some(&true))
            })
    }

    pub(super) fn base_skill_levels(&self, ranks: &[u8]) -> Vec<s2c::SkillLevel> {
        let mut skills: Vec<_> = self
            .default_skills
            .iter()
            .map(|&skill| s2c::SkillLevel { skill, level: 1 })
            .collect();
        // Restore saved ranks in class table order. A skill already granted during
        // player creation keeps its original place in the list.
        for (skill, rank) in self.class_skills.into_iter().zip(ranks.iter().copied()) {
            if rank == 0 {
                continue;
            }
            let level = rank.min(self.level_cap);
            if let Some(entry) = skills.iter_mut().find(|entry| entry.skill == skill) {
                entry.level = level;
            } else {
                skills.push(s2c::SkillLevel { skill, level });
            }
        }
        skills
    }

    pub(super) fn packets(
        &self,
        assignment: s2c::CreatePlayer,
        base_skills: &[s2c::SkillLevel],
    ) -> io::Result<Vec<ServerMessage>> {
        self.packets_with_alignment(assignment, base_skills, self.default_alignment())
    }

    pub(super) fn packets_with_alignment(
        &self,
        assignment: s2c::CreatePlayer,
        base_skills: &[s2c::SkillLevel],
        alignment: OwnerAlignment,
    ) -> io::Result<Vec<ServerMessage>> {
        let unit_id = assignment.unit_id;
        Ok(vec![
            ServerMessage::CreatePlayer(assignment),
            alignment.packet(unit_id)?,
            // Clear hover text before loading skill ranks.
            ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id,
            }),
            ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                unit_id,
                skills: base_skills.to_vec(),
            }),
        ])
    }

    fn default_alignment(&self) -> OwnerAlignment {
        OwnerAlignment::new(OwnerAlignmentMetadata {
            width: self.alignment_width,
            nosend: false,
        })
    }
}

/// Resolve the unique usable wire layout for an optional authored state stat.
pub(super) fn state_stat_send_width(stat_cost: &Table, stat: u16) -> Option<SendWidth> {
    // The nine-bit state-stat list reserves 0x1ff as its terminator.
    if stat >= 0x1ff {
        return None;
    }
    required_columns(stat_cost, STATE_STAT_COLUMNS).ok()?;
    let mut matching = state_stat_rows(stat_cost, stat);
    let row = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    read_stat_send_width(stat_cost, row, "state stat")
        .ok()
        .filter(|width| (1..=32).contains(&width.bits) && width.param_bits <= 32)
}

fn state_stat_rows(stat_cost: &Table, stat: u16) -> impl Iterator<Item = &[String]> {
    stat_cost
        .rows
        .iter()
        .map(Vec::as_slice)
        .filter(move |row| stat_cost.get(row, "ID").parse::<u16>() == Ok(stat))
}

fn read_stat_send_width(stat_cost: &Table, row: &[String], label: &str) -> io::Result<SendWidth> {
    let field = |column| {
        let text = stat_cost.get(row, column).trim();
        if text.is_empty() {
            return Ok(0);
        }
        text.parse::<u8>()
            .map_err(|_| invalid_data(format!("invalid {label} {column} in itemstatcost.txt")))
    };
    Ok(SendWidth {
        bits: field("Send Bits")?,
        param_bits: field("Send Param Bits")?,
        signed: field("Signed")? != 0,
    })
}

pub(super) fn text_skill_cap(experience: &Table) -> io::Result<u8> {
    required_columns(experience, &["Level", "Amazon"])?;
    experience
        .rows
        .first()
        .filter(|row| experience.get(row, "Level").eq_ignore_ascii_case("MaxLvl"))
        .and_then(|row| experience.get(row, "Amazon").parse::<u8>().ok())
        .filter(|&cap| cap != 0)
        .ok_or_else(|| invalid_data("experience.txt has no valid Amazon MaxLvl"))
}

fn required_columns(table: &Table, columns: &[&str]) -> io::Result<()> {
    for column in columns {
        if table.col(column).is_none() {
            return Err(invalid_data(format!("{} is missing {column}", table.name)));
        }
    }
    Ok(())
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use crate::data_source::DataSource;

    use super::{super::read_excel, *};

    #[test]
    fn optional_state_stat_width_requires_a_unique_usable_requested_row() {
        let table = Table::parse(
            "itemstatcost.txt",
            b"ID\tSend Bits\tSend Param Bits\tSigned\n\
              20\t 7 \t 3 \t 1 \n\
              21\t8\t\t\n\
              22\t8\t0\t0\n\
              22\t8\t0\t0\n\
              23\t0\t0\t0\n\
              24\t33\t0\t0\n\
              25\t8\t33\t0\n\
              26\t8\tbad\t0\n\
              27\t8\t0\tbad\n\
              28\tbad\t0\t0\n\
              510\t32\t32\t0\n\
              511\t8\t0\t0\n\
              512\t8\t0\t0\n",
        );
        assert_eq!(
            state_stat_send_width(&table, 20),
            Some(SendWidth {
                bits: 7,
                param_bits: 3,
                signed: true,
            })
        );
        assert_eq!(
            state_stat_send_width(&table, 21),
            Some(SendWidth {
                bits: 8,
                param_bits: 0,
                signed: false,
            })
        );
        assert_eq!(
            state_stat_send_width(&table, 510),
            Some(SendWidth {
                bits: 32,
                param_bits: 32,
                signed: false,
            })
        );
        for stat in [19, 22, 23, 24, 25, 26, 27, 28, 511, 512] {
            assert_eq!(state_stat_send_width(&table, stat), None, "stat {stat}");
        }

        let incomplete = Table::parse("itemstatcost.txt", b"ID\tSend Bits\tSigned\n20\t7\t1\n");
        assert_eq!(state_stat_send_width(&incomplete, 20), None);
    }

    #[test]
    fn default_skill_hotkey_changes_stay_in_one_slot_state() {
        use super::super::{
            CharacterSave, CharacterSlot, Hotkeys, UnplacedPlayer, hotkeys::HOTKEYS,
        };
        use d2_save::save_header::HEADER_LEN;
        use d2_gs::d2gs_messages::{ClientMessage, c2s};
        use std::num::NonZeroU32;

        let mut source = vec![0xa5; HEADER_LEN];
        source[0x38..0x3c].copy_from_slice(&[0xff, 0xff, 0, 0]);
        let new_slot = || {
            let bootstrap = CharacterBootstrap {
                skill_count: SKILL_COUNT + 1,
                default_skills: vec![ATTACK],
                class_skills: std::array::from_fn(|index| index as u16 + 1),
                plain_skill_rows: None,
                level_cap: 99,
                alignment_width: SendWidth {
                    bits: 2,
                    param_bits: 0,
                    signed: false,
                },
            };
            let base_skills = bootstrap.base_skill_levels(&[0; SKILL_COUNT]);
            CharacterSlot {
                save: CharacterSave {
                    name: b"TestSlot".to_vec(),
                    class_id: 0,
                    level: 1,
                    status: 0x20,
                    progression: 0,
                    selected_skills: [d2_save::save_header::SavedSkillSelection {
                        skill_word: 0,
                        item_index: 0,
                    }; 4],
                    bytes: source.clone(),
                },
                bootstrap,
                backpack_grid: None,
                created: false,
                player: Some(UnplacedPlayer {
                    unit_id: NonZeroU32::new(1).unwrap(),
                    peer: None,
                    base_skills,
                    intrinsic_skills: None,
                    roster_level: None,
                    life_percent: None,
                    saved_backpack: None,
                    quest_records: [[0; 48]; 3],
                    bindings: Hotkeys::read(&source).unwrap(),
                    load_priming_at: None,
                }),
            }
        };
        let saved_records = |slot: &CharacterSlot| {
            let mut bytes = slot.save.bytes.clone();
            bytes[HOTKEYS].copy_from_slice(&slot.player.as_ref().unwrap().bindings.image());
            bytes
        };
        let mut first = new_slot();
        let second = new_slot();
        first.apply_command(
            None,
            &ClientMessage::BindHotkey(c2s::BindHotkey {
                skill: ATTACK,
                left: true,
                hotkey: 0,
                item_id: u32::MAX,
            }),
        );
        let mut expected = source.clone();
        expected[0x38..0x3c].copy_from_slice(&[0, 0x80, 0, 0]);
        assert_eq!(saved_records(&first), expected);
        assert_eq!(saved_records(&second), source);
        assert_eq!(first.save.bytes, source);
        assert_eq!(saved_records(&new_slot()), source);
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn admission_releases_players_and_fences_reused_seats() {
        use std::{env, fs, path::Path};

        use d2_save::{save_header::{MAGIC, VERSION, checksum}, save_sections::{STATS_OFFSET, encode_stats}};
        use crate::{
            multi_peer::{ConnectionId, MultiPeerApplication, Peer, PeerInput},
            session::{Application, ApplicationLoad},
        };
        use d2_gs::d2gs_messages::{ClientMessage, c2s};

        use super::super::{
            CharacterAdmission, CharacterSave, CharacterSnapshot, PRIMARY_CHARACTER,
            PairedCharacterAdmission, PreparedCharacterTables, SECONDARY_CHARACTER,
        };

        let grouped = |load: io::Result<ApplicationLoad>| {
            let ApplicationLoad::ReadyGrouped(packets) = load.unwrap() else {
                panic!("expected grouped player bootstrap");
            };
            packets
        };
        let fixture = |name: &[u8], quest_marker: &[u8; 4], first_rank: u8| {
            let mut bytes = vec![0; STATS_OFFSET];
            bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
            bytes[335..339].copy_from_slice(quest_marker);
            bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
            for offset in [641, 665, 689] {
                bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
            }
            bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
            bytes.extend(encode_stats(&[], |_| None).unwrap());
            bytes.extend_from_slice(b"if");
            let mut ranks = [0; SKILL_COUNT];
            ranks[0] = first_rank;
            bytes.extend_from_slice(&ranks);
            bytes.extend_from_slice(b"JM\0\0JM\0\0jfkf\0");
            bytes[..4].copy_from_slice(&MAGIC);
            bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
            let len = u32::try_from(bytes.len()).unwrap();
            bytes[8..12].copy_from_slice(&len.to_le_bytes());
            bytes[20..20 + name.len()].copy_from_slice(name);
            bytes[36] = 0x20;
            bytes[0x2a] = SKILL_COUNT as u8;
            bytes[43] = 1;
            let sum = checksum(&bytes);
            bytes[12..16].copy_from_slice(&sum.to_le_bytes());
            CharacterSave::parse(bytes, 0, 0).unwrap().1
        };
        let install = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let mut archives = DataSource::open_legacy(Path::new(&install), true).unwrap();
        let tables = PreparedCharacterTables::read(&mut archives).unwrap();
        let bind = |peer| {
            [PeerInput::sent(
                peer,
                ClientMessage::BindHotkey(c2s::BindHotkey {
                    skill: ATTACK,
                    left: true,
                    hotkey: 0,
                    item_id: u32::MAX,
                }),
                true,
            )]
        };

        let mut pair = PairedCharacterAdmission {
            quest_game: Default::default(),
            slots: [
                tables.slot(fixture(b"First", b"Woo!", 3)).unwrap(),
                tables.slot(fixture(b"Second", b"Woo!", 7)).unwrap(),
            ],
            validation: tables.validation.clone(),
            owner_rooms: None,
            walk_rooms: None,
            saved_item_ids: Default::default(),
            companion: None,
            room_visibility_limit: None,
            act_timer: None,
            visibility: Default::default(),
            shared_encounter: None,
            room_latch: None,
            ground_item: None,
            overhead: Default::default(),
            public_chat: None,
            roster: Default::default(),
            party: Default::default(),
            party_automap: Default::default(),
            trade: crate::character::paired_trade::PairedTrade::new(
                crate::character::paired_trade::DEFAULT_TICK_ORIGIN,
            ),
            persisted: [None, None],
            game_frame: 0,
            egress_frames: None,
            departure_removals: Vec::new(),
        };
        let old = Peer {
            identity: PRIMARY_CHARACTER,
            connection: ConnectionId(1),
        };
        let current = Peer {
            connection: ConnectionId(3),
            ..old
        };
        let other = Peer {
            identity: SECONDARY_CHARACTER,
            connection: ConnectionId(2),
        };
        let initial = grouped(pair.load(old));
        let sibling = grouped(pair.load(other));
        for (slot, packets, level) in [(0, &initial, 3), (1, &sibling, 7)] {
            let player = pair.slots[slot].player.as_ref().unwrap();
            let ServerMessage::BaseSkillLevels(list) = &packets[3] else {
                panic!("missing owner base skill levels");
            };
            assert_eq!(list.unit_id, player.unit_id.get());
            assert_eq!(list.skills, player.base_skills);
            assert!(
                player
                    .base_skills
                    .contains(&s2c::SkillLevel { skill: 6, level })
            );
        }
        pair.save(old).unwrap();
        assert!(pair.slots[0].player.is_none());
        let replacement = grouped(pair.load(current));
        assert_eq!(initial, replacement);
        assert_eq!(
            replacement[0],
            ServerMessage::CreatePlayer(s2c::CreatePlayer {
                unit_id: 1,
                class_id: 0,
                name: b"First".to_vec(),
                x: 0,
                y: 0,
            }),
        );

        assert!(pair.load(old).is_err());
        assert!(pair.load(current).is_err());
        pair.save(old).unwrap();
        pair.advance(0, &bind(old)).unwrap();
        let player = pair.slots[0].player.as_ref().unwrap();
        assert_eq!(player.peer, Some(current));
        assert_eq!(&player.bindings.image()[..4], &[0, 0, 0, 0]);
        pair.advance(0, &bind(current)).unwrap();
        assert_eq!(
            &pair.slots[0].player.as_ref().unwrap().bindings.image()[..4],
            &[0, 0x80, 0, 0],
        );
        pair.save(current).unwrap();
        pair.slots[0].save = fixture(b"First", b"bad!", 3);
        assert!(matches!(
            pair.load(Peer {
                connection: ConnectionId(4),
                ..current
            })
            .unwrap(),
            ApplicationLoad::Refused(s2c::SystemError { error_code: 2 }),
        ));
        assert!(pair.slots[0].player.is_none());
        assert_eq!(pair.slots[1].player.as_ref().unwrap().peer, Some(other));

        // A Ladder mismatch takes precedence over dead Hardcore, insufficient Hell progress,
        // the fresh marker, and the bad quest.
        let mut dead = fixture(b"RealmProbe", b"bad!", 0).bytes;
        dead[36] |= 0x0d;
        let sum = checksum(&dead);
        dead[12..16].copy_from_slice(&sum.to_le_bytes());
        for (save, expected_ladder, reason) in [(dead.clone(), true, 0x19), (dead, false, 0x15)] {
            let (_, mut realm) = CharacterAdmission::from_realm_mode_save(
                save,
                1,
                "RealmProbe",
                true,
                true,
                2,
                expected_ladder,
                &tables,
            )
            .unwrap();
            assert!(matches!(
                realm.load().unwrap(),
                ApplicationLoad::Refused(error) if error.error_code == reason
            ));
            assert!(realm.realm_save_image().is_none());
        }

        let mut local =
            CharacterAdmission::from_tables(fixture(b"Local", b"Woo!", 11), &tables, 0, None)
                .unwrap();
        let initial = grouped(local.load());
        local.save().unwrap();
        assert!(local.realm_save_image().is_none());
        assert_eq!(grouped(local.load()), initial);
        assert!(local.take_realm_save_image().is_some());
        assert!(local.realm_save_image().is_none());

        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.d2s");
        let output = directory.path().join("output.d2s");
        fs::write(&source, &local.slot.save.bytes).unwrap();
        local.snapshot = Some(
            CharacterSnapshot::open(&source, &fs::File::open(&source).unwrap(), &output).unwrap(),
        );
        fs::write(&output, b"occupied").unwrap();
        grouped(local.load());
        assert_eq!(
            local.save().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(local.realm_save_image().is_none());
        assert_eq!(grouped(local.load()), initial);
        assert_eq!(fs::read(output).unwrap(), b"occupied");
    }

    #[test]
    fn restores_ranks_in_catalog_order_without_reordering_default_skills() {
        let mut skill_text = String::from("skill\tId\tcharclass\nAttack\t0\t\n");
        for id in 1..=SKILL_COUNT {
            if id == 15 {
                skill_text.push_str("Expansion\n");
            }
            writeln!(skill_text, "Synthetic skill {id}\t{id}\tama").unwrap();
        }
        let mut class_text = String::from("class");
        for slot in 1..=10 {
            write!(class_text, "\tSkill {slot}").unwrap();
        }
        class_text.push_str("\nSynthetic class\tSynthetic skill 5\t\tSynthetic skill 2\n");
        let bootstrap = CharacterBootstrap::from_tables(
            &Table::parse("skills.txt", skill_text.as_bytes()),
            &Table::parse("charstats.txt", class_text.as_bytes()),
            &Table::parse("experience.txt", b"Level\tAmazon\nMaxLvl\t22\n"),
            &Table::parse(
                "itemstatcost.txt",
                b"ID\tSend Bits\tSend Param Bits\tSigned\n172\t2\t\t\n",
            ),
            0,
        )
        .unwrap();
        assert_eq!(bootstrap.skill_count(), SKILL_COUNT + 1);
        let mut ranks = [0; SKILL_COUNT];
        ranks[4] = 4;
        ranks[2] = 30;
        ranks[29] = 7;
        let assignment = s2c::CreatePlayer {
            unit_id: 0x0403_0201,
            ..Default::default()
        };
        let base_skills = bootstrap.base_skill_levels(&ranks);
        assert!(!bootstrap.held_skills_are_plain(&base_skills));
        let packets = bootstrap.packets(assignment.clone(), &base_skills).unwrap();
        assert_eq!(
            packets
                .iter()
                .map(ServerMessage::opcode)
                .collect::<Vec<_>>(),
            [0x59, 0xaa, 0x76, 0x94]
        );
        assert_eq!(packets[2].encode(), [0x76, 0, 1, 2, 3, 4]);
        assert_eq!(
            packets[3],
            ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                unit_id: 0x0403_0201,
                skills: [(0, 1), (5, 4), (2, 1), (3, 22), (30, 7),]
                    .map(|(skill, level)| s2c::SkillLevel { skill, level })
                    .to_vec(),
            }),
        );
        let mut extended_ranks = ranks.to_vec();
        extended_ranks.resize(usize::from(u8::MAX), u8::MAX);
        assert_eq!(bootstrap.base_skill_levels(&extended_ranks), base_skills);
        assert_eq!(
            bootstrap.packets(assignment, &base_skills).unwrap(),
            packets
        );
    }

    #[test]
    #[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
    fn installed_admission_skill_catalog_covers_all_save_classes() {
        use std::{env, path::Path};

        // CharStats supplies the default skill order and Experience caps levels at 99. Each case
        // fixes its sparse saved ranks and expected skill IDs.
        const COMMON_DEFAULTS: &[u16] = &[0, 2, 1, 217, 218, 219, 220, 3];
        const BARBARIAN_DEFAULTS: &[u16] = &[0, 2, 1, 217, 218, 219, 220, 4, 5, 3];
        const ASSASSIN_DEFAULTS: &[u16] = &[0, 2, 1, 217, 218, 219, 220, 5, 3];
        let cases = [
            (
                "Amazon",
                0,
                COMMON_DEFAULTS,
                [(29, 255), (7, 8), (0, 3)],
                [(6, 3), (13, 8), (35, 99)],
            ),
            (
                "Sorceress",
                1,
                COMMON_DEFAULTS,
                [(29, 120), (11, 1), (0, 5)],
                [(36, 5), (47, 1), (65, 99)],
            ),
            (
                "Necromancer",
                2,
                COMMON_DEFAULTS,
                [(29, 98), (14, 11), (0, 9)],
                [(66, 9), (80, 11), (95, 98)],
            ),
            (
                "Paladin",
                3,
                COMMON_DEFAULTS,
                [(29, 100), (13, 20), (0, 2)],
                [(96, 2), (109, 20), (125, 99)],
            ),
            (
                "Barbarian",
                4,
                BARBARIAN_DEFAULTS,
                [(29, 42), (20, 17), (0, 6)],
                [(126, 6), (146, 17), (155, 42)],
            ),
            (
                "Druid",
                5,
                COMMON_DEFAULTS,
                [(29, 255), (16, 8), (0, 1)],
                [(221, 1), (237, 8), (250, 99)],
            ),
            (
                "Assassin",
                6,
                ASSASSIN_DEFAULTS,
                [(29, 99), (9, 12), (0, 22)],
                [(251, 22), (260, 12), (280, 99)],
            ),
        ];

        let install = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
        let mut archives = DataSource::open_legacy(Path::new(&install), true).unwrap();
        let skills = read_excel(&mut archives, "skills.txt").unwrap();
        let classes = read_excel(&mut archives, "charstats.txt").unwrap();
        let experience = read_excel(&mut archives, "experience.txt").unwrap();
        let stat_cost = read_excel(&mut archives, "itemstatcost.txt").unwrap();
        let compiled = super::super::skill_catalog_bin::read(&mut archives).unwrap();
        assert!(matches!(
            &compiled,
            super::super::skill_catalog_bin::SkillCatalogSource::Compiled(_)
        ));

        for (class, class_id, defaults, saved, ranked) in cases {
            let text_bootstrap = CharacterBootstrap::from_tables(
                &skills,
                &classes,
                &experience,
                &stat_cost,
                class_id,
            )
            .unwrap_or_else(|error| panic!("{class} TXT catalog: {error}"));
            let bootstrap = compiled
                .bootstrap(&stat_cost, class_id, || text_skill_cap(&experience))
                .unwrap_or_else(|error| panic!("{class} BIN catalog: {error}"));
            assert_eq!(bootstrap.skill_count(), 357);
            assert_eq!(bootstrap.skill_count(), text_bootstrap.skill_count());
            assert_eq!(
                bootstrap.base_skill_levels(&[1; SKILL_COUNT]),
                text_bootstrap.base_skill_levels(&[1; SKILL_COUNT]),
                "{class} complete ranked and default catalog",
            );
            assert!(
                bootstrap.held_skills_are_plain(&bootstrap.base_skill_levels(&[])),
                "{class} defaults",
            );
            if class_id == 0 {
                // In the installed catalog these ranks are IDs 6 and 7, with passive ID 9.
                assert!(bootstrap.held_skills_are_plain(&bootstrap.base_skill_levels(&[1, 1])));
                assert!(
                    !bootstrap.held_skills_are_plain(&bootstrap.base_skill_levels(&[1, 1, 0, 1]))
                );
            }
            let mut ranks = [0; SKILL_COUNT];
            for (slot, rank) in saved {
                ranks[slot] = rank;
            }
            let unit_id = 0x0403_0201 + u32::from(class_id);
            let base_skills = bootstrap.base_skill_levels(&ranks);
            let packets = bootstrap
                .packets(
                    s2c::CreatePlayer {
                        unit_id,
                        class_id,
                        name: b"MatrixHero".to_vec(),
                        ..Default::default()
                    },
                    &base_skills,
                )
                .unwrap();
            assert_eq!(
                packets
                    .iter()
                    .map(ServerMessage::opcode)
                    .collect::<Vec<_>>(),
                [0x59, 0xaa, 0x76, 0x94],
                "{class} prefix order",
            );
            let expected = defaults
                .iter()
                .map(|&skill| (skill, 1))
                .chain(ranked)
                .map(|(skill, level)| s2c::SkillLevel { skill, level })
                .collect();
            assert_eq!(
                ServerMessage::decode(&packets[3].encode()).unwrap(),
                ServerMessage::BaseSkillLevels(s2c::BaseSkillLevels {
                    unit_id,
                    skills: expected,
                }),
                "{class} default and ranked skill order",
            );
        }

        assert!(matches!(
            CharacterBootstrap::from_tables(&skills, &classes, &experience, &stat_cost, 7),
            Err(error) if error.kind() == io::ErrorKind::InvalidData
        ));
    }
}
