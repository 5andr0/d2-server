//! Admission for initialized retail characters on a native data source. Keep the parsed
//! save intact. Only the live projection receives load-time fixes and runtime item IDs.

use std::{io, num::NonZeroU32, sync::Arc};

use d2_gs::{
    d2gs_messages::{ServerMessage, s2c},
    system_error::code,
};
use d2_save::{
    d2r::{D2rError, D2rSave, game_version},
    save_header::SavedHireling,
};
use d2_tables::{SaveTables, TxtSaveTables};

use crate::{
    data_source::DataSource, item::resistance_scroll, player_classes::PlayerClasses,
    save_transfer::{UploadGameSpec, valid_d2r_save_size},
    session::ApplicationLoad,
};

use super::{
    CharacterBootstrap, DEAD_STATUS, HARDCORE_STATUS, HotkeyImage, Hotkeys, LADDER_STATUS, NEW_CHARACTER_STATUS,
    PLAYER_UNIT_TYPE, SavedStatSchema, SavedStats, admitted_saved_stats, admitted_stat,
    egress_client::{LAST_SENT_STAT, OwnerIdentity, owner_client},
    experience_bin, levels,
    live_world::LivePlayer,
    native_items, read_excel,
    save_file::{self, SavedHands},
    skill_catalog_bin, stat_cost_bin,
};

pub struct NativeTables {
    stash_supported: bool,
    save: Arc<TxtSaveTables>,
    schema: SavedStatSchema,
    classes: Vec<Arc<CharacterBootstrap>>,
    level_cap: u8,
    portal_flags: u32,
}

impl NativeTables {
    pub fn read(archives: &mut DataSource) -> io::Result<Self> {
        if !archives.is_native_d2r() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected native D2R data"));
        }
        // The text reader indexes implicit stat IDs by row. The gameplay table supplies
        // explicit IDs, signedness and change tracking for the same ordinals.
        let isc = read_excel(archives, "itemstatcost.txt")?;
        let types = read_excel(archives, "itemtypes.txt")?;
        let weapons = read_excel(archives, "weapons.txt")?;
        let armor = read_excel(archives, "armor.txt")?;
        let misc = read_excel(archives, "misc.txt")?;
        let save = if archives.is_native_base() {
            TxtSaveTables::from_d2r_base(&isc, &types, [&weapons, &armor, &misc])
        } else {
            TxtSaveTables::from_d2r(&isc, &types, [&weapons, &armor, &misc])
        }
        .map_err(|detail| io::Error::new(io::ErrorKind::InvalidData, detail))?;
        let stat_cost = stat_cost_bin::read(archives)?;
        let schema = SavedStatSchema::from_table(&stat_cost)?;
        let skills = skill_catalog_bin::read(archives)?;
        let level_cap = experience_bin::read(archives)?.level_cap()?;
        let classes = (0..PlayerClasses::for_source(archives).count())
            .map(|class| {
                skills
                    .bootstrap(&stat_cost, class as u8, || Ok(level_cap))
                    .map(Arc::new)
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            stash_supported: archives.data_build().map_err(io::Error::other)? == Some(95032),
            save: Arc::new(save),
            schema,
            classes,
            level_cap,
            portal_flags: levels::native_owner_portal_flags(archives)?,
        })
    }

    pub fn save_tables(&self) -> &TxtSaveTables {
        &self.save
    }

    /// Fully decode an initialized realm save for the roster. A dead hardcore
    /// character still belongs on the list, even though it cannot join a game.
    pub fn inspect_realm(&self, bytes: &[u8]) -> io::Result<D2rSave> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid native realm character");
        if !valid_d2r_save_size(bytes.len()) {
            return Err(invalid());
        }
        let save = D2rSave::parse_native(bytes, self.save_tables()).map_err(|_| invalid())?;
        let header = &save.head.header;
        let name = save.name();
        let edition = save.game_version();
        let valid_edition = matches!(edition, game_version::CLASSIC | game_version::EXPANSION | game_version::WARLOCK);
        if !valid_edition
            || save.expansion() != (edition != game_version::CLASSIC)
            || (save.class() == 7 && edition != game_version::WARLOCK)
            || (save.class() > 4 && edition == game_version::CLASSIC)
            || header.status & NEW_CHARACTER_STATUS != 0
            || !super::native_starter::valid_name(&name)
            || header.preview_name[name.len()..].iter().any(|&b| b != 0)
            || self.classes.get(usize::from(save.class())).is_none()
        {
            return Err(invalid());
        }
        let stats = self.project_stats(&save).map_err(|_| invalid())?;
        if admitted_stat(&stats, save_file::STAT_LEVEL) != i32::from(save.level()) {
            return Err(invalid());
        }
        Ok(save)
    }

    fn project_stats(&self, save: &D2rSave) -> Result<SavedStats, u32> {
        let mut words = Vec::with_capacity(save.stats.stats.len());
        for word in &save.stats.stats {
            if word.id == 0x1ff {
                break;
            }
            let id = u32::from(word.id);
            let row = self.save.stat(word.id).ok_or(code::BAD_STATS)?;
            if !(1..=32).contains(&row.csv_bits)
                || row.csv_param > 16
                || self.schema.widths(id) != Some((row.csv_bits, row.csv_param))
            {
                return Err(code::BAD_STATS);
            }
            // The native reader already bounded both fields to their table widths.
            words.push((
                id,
                word.param.ok_or(code::BAD_STATS)? as u32,
                word.value.ok_or(code::BAD_STATS)? as u32,
            ));
        }
        let mut stats = self.schema.project_words(words).map_err(|_| code::BAD_STATS)?;
        let level = admitted_stat(&stats, save_file::STAT_LEVEL);
        if !(1..=i32::from(self.level_cap)).contains(&level) {
            return Err(code::BAD_STATS);
        }
        stats.untrack_past(LAST_SENT_STAT);
        Ok(stats)
    }
}

fn refusal(error: D2rError) -> u32 {
    match error {
        D2rError::Size { .. } | D2rError::Checksum { .. } => code::BAD_FILE,
        D2rError::Classic => code::VERSION_MISMATCH,
        D2rError::Layout { section, .. } | D2rError::NotInTables { section, .. } => match section {
            "quests" => code::BAD_QUESTS,
            "waypoints" => code::BAD_WAYPOINTS,
            "player intro" => code::BAD_INTRODUCTIONS,
            "character stats" => code::BAD_STATS,
            "skills" => code::BAD_SKILLS,
            "items" => code::BAD_INVENTORY,
            "corpses" => code::BAD_CORPSES,
            "golem" | "demon" | "demon stats" => code::BAD_HIRELINGS,
            _ => code::BAD_HEADER,
        },
        _ => code::BAD_HEADER,
    }
}

fn check_game<'a>(save: &'a D2rSave, game: &UploadGameSpec<'_>, edition: u8) -> Result<&'a [u8], u32> {
    let header = &save.head.header;
    let end = header
        .preview_name
        .iter()
        .position(|&b| b == 0)
        .ok_or(code::BAD_CHARACTER)?;
    let name = &header.preview_name[..end];
    if !(1..=15).contains(&end)
        || !name.eq_ignore_ascii_case(game.char_name.as_bytes())
        || std::str::from_utf8(name)
            .map_err(|_| code::BAD_CHARACTER)?
            .chars()
            .any(char::is_control)
    {
        return Err(code::BAD_CHARACTER);
    }
    // In v105 the edition selects the roster and act count.
    if save.expansion() != game.expansion {
        return Err(if game.expansion {
            code::CLASSIC_IN_EXPANSION
        } else {
            code::EXPANSION_IN_CLASSIC
        });
    }
    if save.game_version() != edition
        || (save.class() == 7 && edition != game_version::WARLOCK)
        || (save.class() > 4 && edition == game_version::CLASSIC)
    {
        return Err(code::VERSION_MISMATCH);
    }
    let ladder = header.status & LADDER_STATUS != 0;
    if game.is_bnet && ladder != game.ladder {
        return Err(if ladder {
            code::ILLEGAL_JOIN_2
        } else {
            code::JOIN_FAILED
        });
    }
    let hardcore = header.status & HARDCORE_STATUS != 0;
    if hardcore && header.status & DEAD_STATUS != 0 {
        return Err(code::DEAD_HARDCORE);
    }
    if hardcore != game.hardcore {
        return Err(if hardcore {
            code::HARDCORE_IN_SOFTCORE
        } else {
            code::SOFTCORE_IN_HARDCORE
        });
    }
    let title = header.progression & 0x1f;
    let acts = if game.expansion { 5 } else { 4 };
    match game.difficulty {
        1 if title < acts => return Err(code::NIGHTMARE_LOCKED),
        2 if title < 2 * acts => return Err(code::HELL_LOCKED),
        0..=2 => {}
        _ => return Err(code::ILLEGAL_JOIN),
    }
    if header.status & NEW_CHARACTER_STATUS != 0 {
        return Err(code::BAD_HEADER);
    }
    Ok(name)
}

pub struct NativeAdmission {
    save: Arc<D2rSave>,
    name_len: usize,
    difficulty: u8,
    ladder: bool,
    stats: SavedStats,
    bootstrap: Arc<CharacterBootstrap>,
    skills: Vec<s2c::SkillLevel>,
    portal_flags: u32,
    inventory: native_items::NativeItems,
    priming_at: Option<usize>,
}

impl NativeAdmission {
    /// Retain the character baseline only for a negotiated paired session.
    pub fn enable_shared_stash(&mut self, tables: &NativeTables) -> io::Result<()> {
        if !tables.stash_supported || self.inventory.stash_source.is_some() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid shared stash admission"));
        }
        self.inventory.stash_source = Some((Arc::clone(&tables.save), Arc::clone(&self.save)));
        Ok(())
    }

    /// Upload errors are peer refusals. The game has already prepared the table bank.
    pub fn from_network_save(
        bytes: &[u8],
        game: &UploadGameSpec<'_>,
        expected_edition: u8,
        tables: &NativeTables,
    ) -> io::Result<Result<Self, u32>> {
        if !valid_d2r_save_size(bytes.len()) {
            return Ok(Err(code::BAD_FILE));
        }
        Ok(D2rSave::parse_native(bytes, tables.save_tables())
            .map_err(refusal)
            .and_then(|save| Self::prepare(save, game, expected_edition, tables)))
    }

    fn prepare(save: D2rSave, game: &UploadGameSpec<'_>, edition: u8, tables: &NativeTables) -> Result<Self, u32> {
        let name_len = check_game(&save, game, edition)?.len();
        let stats = tables.project_stats(&save)?;
        let bootstrap = tables.classes.get(usize::from(save.class())).ok_or(code::BAD_HEADER)?;
        let skills = bootstrap.base_skill_levels(&save.skills.ranks);
        if save.items.tail.as_ref().is_some_and(|tail| tail.golem.item.is_some())
            && !skills.iter().any(|row| {
                i32::from(row.skill) == crate::monster::live::combat::merc_load::SKILL_IRON_GOLEM && row.level > 0
            })
        {
            return Err(code::BAD_HIRELINGS);
        }
        let inventory = native_items::load(&save, tables.save_tables()).map_err(|_| code::BAD_INVENTORY)?;
        let save = Arc::new(save);
        Ok(Self {
            save,
            name_len,
            difficulty: game.difficulty,
            ladder: game.ladder,
            stats,
            bootstrap: Arc::clone(bootstrap),
            skills,
            portal_flags: tables.portal_flags,
            inventory,
            priming_at: None,
        })
    }

    pub fn save(&self) -> &D2rSave {
        &self.save
    }

    /// An immutable source for a realm checkpoint that may outlive this seat.
    pub fn shared_save(&self) -> Arc<D2rSave> {
        self.save.clone()
    }

    pub fn game_flags(&self) -> s2c::GameFlags {
        super::character_game_flags(self.save.expansion(), self.difficulty, self.ladder)
    }

    pub fn name(&self) -> &[u8] {
        &self.save.head.header.preview_name[..self.name_len]
    }

    pub fn saved_class_and_level(&self) -> (u8, u8) {
        (self.save.class(), self.save.level())
    }

    pub fn saved_act(&self) -> u8 {
        let act = self.save.head.header.town[usize::from(self.difficulty)] & 0x7f;
        if act < 4 || (act == 4 && self.save.expansion()) {
            act
        } else {
            0
        }
    }

    /// All character checks precede act preparation.
    pub fn load_will_be_refused(&self) -> bool {
        false
    }

    pub fn load_priming_at(&self) -> Option<usize> {
        self.priming_at
    }

    fn hotkeys(&self) -> HotkeyImage {
        let mut image = [0; 64];
        for (row, key) in image.chunks_exact_mut(4).zip(&self.save.head.header.skill_keys) {
            row[..2].copy_from_slice(&key.skill.to_le_bytes());
            row[2..].copy_from_slice(&key.key.to_le_bytes());
        }
        image
    }

    /// Live placement interleaves the quest callbacks, item messages and resolved hand
    /// selections with this prefix. The world supplies the act seed and clock after priming.
    pub fn load_for_peer(&mut self, unit_id: NonZeroU32) -> io::Result<ApplicationLoad> {
        let assignment = s2c::CreatePlayer {
            unit_id: unit_id.get(),
            class_id: self.save.class(),
            name: self.name().to_vec(),
            x: 0,
            y: 0,
        };
        let mut messages = self.bootstrap.packets(assignment, &self.skills)?;
        if self.save.head.header.weapon_switch & 1 != 0 {
            messages.push(ServerMessage::WeaponSwitch(s2c::WeaponSwitch {}));
        }
        messages.extend([
            ServerMessage::GameHandshake(s2c::GameHandshake {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id: unit_id.get(),
            }),
            ServerMessage::PortalFlags(s2c::PortalFlags {
                flags: self.portal_flags,
            }),
        ]);
        messages.extend(Hotkeys::from_native_image(&self.hotkeys()).bootstrap_messages(self.bootstrap.skill_count()));
        self.priming_at = Some(messages.len());
        Ok(ApplicationLoad::ReadyGrouped(messages))
    }

    pub fn live_player(&self, unit_id: NonZeroU32) -> io::Result<LivePlayer> {
        let head = &self.save.head;
        let header = &head.header;
        let stat = |id| admitted_stat(&self.stats, id);
        let level = stat(save_file::STAT_LEVEL);
        let mut client = owner_client(
            OwnerIdentity {
                guid: unit_id.get(),
                class: header.class,
                name: self.name(),
                level: level as u8,
            },
            &self.stats,
            None,
            None,
            None,
        );
        client.hardcore = header.status & HARDCORE_STATUS != 0;
        client.refresh_inventory = self.save.items.player.count != 0;
        let gold = checked_gold(stat(save_file::STAT_GOLD), level * 10_000);
        if let Some(unit) = &mut client.unit {
            unit.gold = gold as u32;
            // A nonempty list defers these caps until the equipment bonuses are known.
            if self.save.items.player.count == 0 {
                let (life, mana) = (unit.max_life, unit.max_mana);
                restore_resources(unit, life, mana);
            }
        }

        // parse_native checks the complete fixed-size head before admission.
        let bank = usize::from(self.difficulty);
        let quests = std::array::from_fn(|index| {
            head.quests.records[index]
                .words
                .as_slice()
                .try_into()
                .expect("48 quest words")
        });
        client.other_scroll_bonus = resistance_scroll::other_difficulties(&quests, bank);
        let intro = |bytes: &[u8]| u64::from_le_bytes(bytes.try_into().expect("eight introduction bytes"));
        let mut waypoints: [u16; 8] = head.waypoints.records[bank]
            .history
            .as_slice()
            .try_into()
            .expect("eight waypoint words");
        if waypoints[0] != d2_gs::waypoints::HISTORY_MARKER {
            waypoints = crate::world::object_ops::new_waypoints();
        }
        waypoints[1] |= 1;
        let merc = &header.merc;
        let hireling = self.save.has_mercenary().then_some(SavedHireling {
            seed: merc.seed,
            name_index: merc.name,
            hireling_id: merc.hireling_id,
            experience: merc.experience,
            dead: merc.flags & (1 << 16) != 0,
        });
        let hands = SavedHands::from_selections(
            header.weapon_switch & 1 != 0,
            std::array::from_fn(|index| {
                let selection = &header.selected_skills[index];
                (selection.skill, selection.item_index)
            }),
        );
        Ok(LivePlayer {
            client,
            hands: Some(hands),
            strength: stat(0),
            dexterity: stat(2),
            vitality: stat(3),
            energy: stat(1),
            armor_class: stat(31),
            stat_points: stat(4),
            new_skills: stat(5),
            gold_bank: checked_gold(stat(save_file::STAT_GOLD_BANK), save_file::STASH_GOLD_LIMIT),
            saved_stats: admitted_saved_stats(&self.stats),
            hotkeys: Some((self.hotkeys(), self.bootstrap.skill_count())),
            spoken: intro(&head.intro.quest_intro[bank]),
            intro2: intro(&head.intro.npc_intro[bank]),
            native_items: Some(self.inventory.clone()),
            items: None,
            corpse: None,
            hireling_items: Vec::new(),
            golem: None,
            gold,
            expansion: self.save.expansion(),
            difficulty: self.difficulty,
            ladder: self.ladder,
            quest_record: quests[bank],
            waypoints,
            hireling,
            act: self.saved_act(),
            skills: self
                .skills
                .iter()
                .map(|row| (i32::from(row.skill), i32::from(row.level)))
                .collect(),
            created: false,
        })
    }
}

fn checked_gold(gold: i32, cap: i32) -> i32 {
    if (0..=cap).contains(&gold) { gold } else { 0 }
}

/// Equipment contributes to the caps, while the base maxima stay unchanged for placement.
pub(super) fn restore_resources(unit: &mut crate::egress::vitals::PlayerVitals, life: i32, mana: i32) {
    if unit.hitpoints == 0 {
        unit.hitpoints = life;
        unit.mana = mana;
    } else {
        unit.hitpoints = unit.hitpoints.min(life);
        unit.mana = unit.mana.min(mana);
    }
}

#[cfg(test)]
pub(super) mod tests;
