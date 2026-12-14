//! Quest record indices and the act of a level.

/// Internal indices into the quest records.
pub mod int {
    pub const WARRIV: u8 = 0;
    pub const DEN: u8 = 1;
    pub const BURIAL: u8 = 2;
    pub const TOOLS: u8 = 3;
    pub const CAIN: u8 = 4;
    pub const TOWER: u8 = 5;
    pub const ANDARIEL: u8 = 6;
    pub const SPOKE_TO_JERHYN: u8 = 7;
    pub const RADAMENT: u8 = 8;
    pub const STAFF: u8 = 9;
    pub const TAINTED_SUN: u8 = 10;
    pub const ARCANE: u8 = 11;
    pub const SUMMONER: u8 = 12;
    pub const TOMBS: u8 = 13;
    pub const SPOKE_TO_HRATLI: u8 = 14;
    pub const LAM_ESEN: u8 = 15;
    pub const KHALIM: u8 = 16;
    pub const BLADE: u8 = 17;
    pub const GOLDEN_BIRD: u8 = 18;
    pub const TEMPLE: u8 = 19;
    pub const GUARDIAN: u8 = 20;
    pub const SPOKE_TO_TYRAEL: u8 = 21;
    pub const FALLEN_ANGEL: u8 = 22;
    pub const TERRORS_END: u8 = 23;
    pub const FORGE: u8 = 24;
    pub const UNKNOWN_DUPLICATE2: u8 = 25;
    pub const GUARD4_GOSSIP: u8 = 26;
    pub const GUARD5_GOSSIP: u8 = 27;
    pub const UNKNOWN_DUPLICATE1: u8 = 28;
    pub const SPOKE_TO_MALACHAI: u8 = 29;
    pub const RESPEC: u8 = 30;
    pub const SIEGE: u8 = 31;
    pub const RESCUE: u8 = 32;
    pub const PRISON_OF_ICE: u8 = 33;
    pub const BETRAYAL: u8 = 34;
    pub const RITE: u8 = 35;
    pub const EVE: u8 = 36;
    pub const SIMPLE1: u8 = 37;
    pub const SIMPLE2: u8 = 38;
    pub const SIMPLE3: u8 = 39;
    pub const SIMPLE4: u8 = 40;
}

/// Determine the act from the town level boundaries at 1, 40, 75, 103 and 109.
pub fn act_of_level(level: i32) -> u8 {
    match level {
        ..40 => 0,
        40..75 => 1,
        75..103 => 2,
        103..109 => 3,
        _ => 4,
    }
}
