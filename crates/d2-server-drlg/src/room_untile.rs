//! Untile eligibility for a single active room, using caller-owned world data.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActSide {
    Server,
    Client,
}

/// Whether the current level requires every extended room to allow retirement.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LevelClass {
    Ordinary,
    Protected,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DungeonMode {
    /// The dungeon's low flag bit is clear.
    Server,
    FlagOneSet,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UntileLevel {
    pub dungeon: Option<DungeonMode>,
    pub class: LevelClass,
}

/// Facts from the active room's extended record. A present room must have one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UntileRoom {
    pub portal_hold: bool,
    pub status: u8,
    pub level: Option<UntileLevel>,
}

/// Report invalid inputs separately from an ordinary retirement veto.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UntileError {
    MissingAct,
    ClientAct,
    MissingRoom,
    MissingLevel,
    MissingDungeon,
    DungeonFlagOneSet,
}

/// Evaluate the caller's current snapshot. For a protected level, the supplier
/// must yield the finite list of extended-room statuses in level-head order,
/// including entries with no realized room. Supply a lazy iterator to preserve
/// short-circuit reads. An ordinary level never invokes the supplier.
pub fn can_untile<I: IntoIterator<Item = u8>>(
    act: Option<ActSide>,
    room: Option<UntileRoom>,
    level_statuses: impl FnOnce() -> I,
) -> Result<bool, UntileError> {
    match act {
        None => return Err(UntileError::MissingAct),
        Some(ActSide::Client) => return Err(UntileError::ClientAct),
        Some(ActSide::Server) => {}
    }

    let room = room.ok_or(UntileError::MissingRoom)?;
    if room.portal_hold {
        return Ok(false);
    }
    let level = room.level.ok_or(UntileError::MissingLevel)?;
    if level.dungeon.ok_or(UntileError::MissingDungeon)? == DungeonMode::FlagOneSet {
        return Err(UntileError::DungeonFlagOneSet);
    }

    let eligible = |status: u8| status > 1;
    if !eligible(room.status) {
        return Ok(false);
    }
    Ok(match level.class {
        LevelClass::Ordinary => true,
        LevelClass::Protected => level_statuses().into_iter().all(eligible),
    })
}
