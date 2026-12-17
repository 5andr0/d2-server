//! Initialize an edition-three character before its first realm admission.

use std::io;

use d2_items::item_codec::{ItemSaveData, MODE_EQUIP};
use d2_save::{
    character::SavedItem,
    d2r::{D2rSave, game_version},
    layout::{
        char_stats::CharStat,
        d2r_head::{HeaderLadder, LadderV104, PreviewItem, QuestRecord, SkillKey, WaypointRecord},
        d2r_item_lists::DemonSection,
    },
    save_sections::SKILL_COUNT,
};

use super::{
    HARDCORE_STATUS, LADDER_STATUS, ItemSaveTables, appearance, native_items, read_excel, stat_cost_bin,
    native_load::{NativeAdmission, NativeTables},
    new_character::{StarterMode, StarterTables, roll_starters},
    save_file::{InventoryImage, item_metadata},
};
use crate::{
    data_source::DataSource,
    item::equip::body,
    player_classes::PlayerClasses,
    save_transfer::UploadGameSpec,
    seed::streams::{GameRng, HostClock, UnitType},
    world::object_ops::new_waypoints,
};

pub(super) fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (2..=15).contains(&bytes.len())
        && bytes[0].is_ascii_alphabetic()
        && bytes[bytes.len() - 1].is_ascii_alphabetic()
        && bytes.iter().all(|&b| b.is_ascii_alphabetic() || matches!(b, b'-' | b'_'))
        && name.matches(['-', '_']).count() <= 1
}

/// Build a complete level-one v105 save for Reign of the Warlock (edition 3).
/// The seed follows the game creation convention (u32::MAX requests clock seeding).
/// Both character timestamps are Unix seconds.
pub fn create(
    source: &mut DataSource,
    name: &str,
    class: u8,
    hardcore: bool,
    ladder: bool,
    seed: u32,
    timestamp: u32,
) -> io::Result<Vec<u8>> {
    create_for_edition(
        source,
        name,
        class,
        game_version::WARLOCK,
        hardcore,
        ladder,
        seed,
        timestamp,
    )
}

/// Build a complete level-one v105 save for native edition `1` (Classic), `2` (Expansion),
/// or `3` (Reign of the Warlock). `source` must match the edition's excel root (`/excel/base/`
/// for editions 1 and 2, `/excel/` for edition 3).
#[allow(clippy::too_many_arguments)]
pub fn create_for_edition(
    source: &mut DataSource,
    name: &str,
    class: u8,
    edition: u8,
    hardcore: bool,
    ladder: bool,
    seed: u32,
    timestamp: u32,
) -> io::Result<Vec<u8>> {
    if !source.is_native_d2r() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected native D2R data"));
    }
    let (expansion, max_class) = match edition {
        game_version::CLASSIC => (false, 4u8),
        game_version::EXPANSION => (true, 6u8),
        game_version::WARLOCK => (true, (PlayerClasses::RotW.count() - 1) as u8),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native D2R edition must be 1 (classic), 2 (expansion) or 3 (rotw)",
            ));
        }
    };
    if (edition != game_version::WARLOCK) != source.is_native_base() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "native data source does not match requested edition",
        ));
    }
    if class > max_class || !valid_name(name) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid new character name or class"));
    }
    let tables = NativeTables::read(source)?;
    // The full classic admission reader also prepares town geometry and
    // announces it on stdout. Starters need only item and appearance data.
    let stat_cost = stat_cost_bin::read(source)?;
    let types = read_excel(source, "itemtypes.txt")?;
    let weapons = read_excel(source, "weapons.txt")?;
    let armor = read_excel(source, "armor.txt")?;
    let misc = read_excel(source, "misc.txt")?;
    let invalid = |detail: String| io::Error::new(io::ErrorKind::InvalidData, detail);
    let item_tables = ItemSaveTables::from_tables(&stat_cost, &types, &weapons, &armor, &misc)
        .map_err(invalid)?;
    let starters = StarterTables::read(
        source, &types, &weapons, &armor, &misc, item_tables.stat_id("item_singleskill"),
    ).map_err(invalid)?;
    let appearance = appearance::AppearanceTable::from_archives(
        source, &types, &weapons, &armor, &misc,
    ).map_err(invalid)?;

    let mut rng = GameRng::create(seed, &mut HostClock);
    let player = rng.create_unit(UnitType::Player);
    rng.link_player(player.guid);
    let mut inventory = InventoryImage::default();
    let mut items = Vec::new();
    let (base, right) =
        roll_starters(&starters, &item_tables, class, StarterMode::Native { expansion }, &mut rng, |item| {
            inventory.carried.push(item_metadata(&item, None, &item_tables));
            items.push(SavedItem { item, pad_bits: 0, d2r: Default::default(), socketed: Vec::new() });
            Ok(())
        })?;
    let mut save = D2rSave::default();
    let head = &mut save.head;
    let header = &mut head.header;
    header.version = d2_gs::d2r::SAVE_VERSION;
    header.class = class;
    header.level = 1;
    header.stats = 16;
    header.skills = SKILL_COUNT as u8;
    header.status = (u8::from(hardcore) * HARDCORE_STATUS) | (u8::from(ladder) * LADDER_STATUS);
    header.create_time = timestamp;
    header.last_time = timestamp;
    header.play_time = u32::MAX;
    header.map_seed = rng.map_seed();
    header.town = vec![0x80, 0, 0];
    header.ladder = HeaderLadder::LadderV104(LadderV104 {
        game_version: edition,
        save_times: vec![0; 6],
        experiences: vec![0; 6],
        ..Default::default()
    });
    header.preview_name = name.as_bytes().to_vec();
    header.preview_name.resize(96, 0);
    let look = appearance::appearance(&inventory, class, &appearance, &Default::default());
    header.component = look[..16].to_vec();
    header.comp_color = look[16..].to_vec();
    header.preview_items.resize(4, Default::default());
    for item in inventory.carried.iter().filter(|item| item.mode == MODE_EQUIP) {
        let slot = match item.body_loc as u8 {
            body::RIGHT_ARM => 0,
            body::LEFT_ARM => 1,
            _ => continue,
        };
        header.preview_items[slot] = PreviewItem {
            code: u32::from_le_bytes(item.code),
            quality: item.appearance_data.quality as u8,
            flags: item.appearance_data.flags,
            ..Default::default()
        };
    }

    // The starter weapon adds the skill to the player. It consumes no hard point
    // and is selected as a player skill, without a charged-item index.
    header.skill_keys = vec![SkillKey { skill: u16::MAX, key: 0 }; 16];
    header.selected_skills.resize(4, Default::default());
    header.selected_skills[1].skill = right;
    save.skills.ranks = vec![0; SKILL_COUNT];
    for (id, param, value) in base.act_one_stats() {
        save.stats.stats.push(CharStat { id: id as u16, param: Some(u64::from(param)), value: Some(value as u64) });
    }
    save.stats.stats.push(CharStat { id: 0x1ff, ..Default::default() });

    head.quests.version = 6;
    head.quests.size = 298;
    head.quests.records = vec![QuestRecord { words: vec![0; 48] }; 3];
    head.waypoints.unk_02 = 1;
    head.waypoints.size = 80;
    head.waypoints.records = vec![WaypointRecord { history: new_waypoints().to_vec(), ..Default::default() }; 3];
    head.intro.size = 52;
    head.intro.quest_intro = vec![vec![0; 8]; 3];
    head.intro.npc_intro = vec![vec![0; 8]; 3];
    save.items.player = native_items::list(&items, tables.save_tables())?;
    if expansion {
        let tail = save.items.tail.get_or_insert_default();
        if edition == game_version::WARLOCK {
            tail.demon = Some(DemonSection { section_version: 1, ..Default::default() });
        }
    }

    let bytes =
        save.encode_native(tables.save_tables()).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let game = UploadGameSpec { char_name: name, expansion, hardcore, difficulty: 0, ladder, is_bnet: true };
    NativeAdmission::from_network_save(&bytes, &game, edition, &tables)?
        .map_err(|code| io::Error::new(io::ErrorKind::InvalidData, format!("native starter refused ({code})")))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
