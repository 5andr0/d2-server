//! Build an egress client for the loaded scalar owner (`serve-character --egress-frames`).
//!
//! Restore base vitals, gold and experience from the save. This projection excludes item modifiers
//! and potion effects, so life regeneration is zero and mana regeneration depends only on the
//! class. Send changed base stats in ascending ID order.
//!
//! Start with an inventory refresh pending, no party, zero score and a fresh room ticker. Open and
//! TCP/IP join and departure events use an empty account. Realm joins supply the account
//! separately.
//!
//! The path target starts at zero. The live world updates it on walks, steps and casts at a
//! position and retains it across relocation.

use crate::egress::{
    frame::{Client, NO_PARTY},
    vitals::PlayerVitals,
};
use crate::monster::live::stat::LAST_SENT_HP_PCT;

use std::io;

use crate::data_source::DataSource;

use super::{CharacterAdmission, read_excel, saved_stats::SavedStats};

const LIFE: u32 = 6;
const MAX_LIFE: u32 = 7;
const MANA: u32 = 8;
const MAX_MANA: u32 = 9;
const MAX_STAMINA: u32 = 11;
const EXPERIENCE: u32 = 13;
const GOLD: u32 = 14;
/// Attribute messages 0x1D through 0x1F require stat IDs below 0xFF.
pub(crate) const LAST_SENT_STAT: u32 = 0xFE;

pub(super) struct OwnerIdentity<'a> {
    pub(super) guid: u32,
    pub(super) class: u8,
    pub(super) name: &'a [u8],
    pub(super) level: u8,
}

/// `room` is the owner's room id and `adjacent` its adjacent-room list (itself included);
/// `None` for an unplaced owner, which never joins an update list.
pub(super) fn owner_client(
    owner: OwnerIdentity<'_>,
    stats: &SavedStats,
    position: Option<[u16; 2]>,
    room: Option<(u32, Vec<u32>)>,
    charstats_mana_regen: Option<u8>,
) -> Client {
    let stat = |id: u32| {
        stats
            .base_entries()
            .find(|entry| entry.id == id && entry.layer == 0)
            .map_or(0, |entry| entry.value)
    };
    let [x, y] = position.unwrap_or_default();
    let unit = PlayerVitals {
        hitpoints: stat(LIFE),
        max_life: stat(MAX_LIFE),
        // This cache advances when a health update is queued. Restoring life
        // alone leaves an absent cache at zero.
        last_sent_hp_pct: stat(LAST_SENT_HP_PCT) as u8,
        mana: stat(MANA),
        max_mana: stat(MAX_MANA),
        // Restore full stamina before sending initial vitals.
        stamina: stat(MAX_STAMINA),
        max_stamina: stat(MAX_STAMINA),
        gold: stat(GOLD) as u32,
        experience: stat(EXPERIENCE) as u32,
        position: (u32::from(x), u32::from(y)),
        path_sp1: Some((0, 0)),
        charstats_mana_regen,
        ..PlayerVitals::default()
    };
    let changed_stats = stats
        .changed_entries()
        .filter(|entry| entry.layer == 0 && entry.id <= LAST_SENT_STAT)
        .map(|entry| (entry.id as u16, entry.value as u32))
        .collect();
    let (room, adjacent_rooms) = match room {
        Some((room, adjacent)) => (Some(room), adjacent),
        None => (None, Vec::new()),
    };
    Client {
        client_no: 1,
        guid: owner.guid,
        class: owner.class,
        char_name: owner.name.to_vec(),
        level: u16::from(owner.level),
        party_id: NO_PARTY,
        unit: Some(unit),
        changed_stats,
        refresh_inventory: true,
        room,
        adjacent_rooms,
        ..Client::default()
    }
}

/// Read the class's `ManaRegen` (record offset 0x3A) from the skill catalog's chosen source,
/// preferring `charstats.bin` over `charstats.txt`.
pub(super) fn class_mana_regen(archives: &mut DataSource, class: u8) -> io::Result<Option<u8>> {
    const ROW: usize = 0xc4;
    const MANA_REGEN: usize = 0x3a;
    let class = usize::from(class);
    let missing =
        || io::Error::new(io::ErrorKind::InvalidData, "CharStats has no record for the class");
    if class >= crate::player_classes::PlayerClasses::for_source(archives).count() {
        return Err(missing());
    }
    if let Some(member) = archives
        .read_gameplay(r"data\global\excel\charstats.bin")
        .map_err(io::Error::other)?
    {
        let (count, rows) =
            crate::preset_resources::table_records(&member.bytes, "charstats.bin", ROW)?;
        if count < 0 || class >= count as usize {
            return Err(missing());
        }
        Ok(Some(rows[class * ROW + MANA_REGEN]))
    } else {
        let classes = read_excel(archives, "charstats.txt")?;
        let rows = classes.records();
        let row = rows.get(class).ok_or_else(missing)?;
        Ok(classes.get(row, "ManaRegen").trim().parse().ok())
    }
}

impl CharacterAdmission {
    /// `--egress-frames`: the in-game output goes through the egress game.
    pub(crate) fn enable_egress_frames(&mut self, archives: &mut DataSource) -> io::Result<()> {
        self.egress_frames = Some(class_mana_regen(archives, self.slot.save.class_id)?);
        Ok(())
    }
}
