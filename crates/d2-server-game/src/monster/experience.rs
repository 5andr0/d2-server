//! Solo kill experience without a hireling or party. Products wrap at 32 bits and the level ratio
//! uses unsigned multiplication.

use super::hit::apply_percent;
use super::tables::ExperienceTable;

const HIGHER_DEFENDER: [i32; 11] = [0x100, 0x100, 0x100, 0x100, 0x100, 0x100, 0xCF, 0x9F, 0x6E, 0x3D, 0xD];
const HIGHER_ATTACKER: [i32; 11] = [0x100, 0x100, 0x100, 0x100, 0x100, 0x100, 0xE1, 0xAE, 0x5C, 0x26, 0x5];

/// Apply the level difference penalty with the player in the defender slot and victim in the
/// attacker slot.
pub(crate) fn level_diff_penalty(experience: i32, defender_level: i32, attacker_level: i32) -> i32 {
    if attacker_level <= defender_level {
        let difference = (defender_level - attacker_level).min(10);
        let percent = HIGHER_DEFENDER[difference as usize];
        if percent == 0x100 {
            return experience;
        }
        return apply_percent(experience, percent, 0x100);
    }
    if defender_level >= 25 && attacker_level > 0 {
        return apply_percent(experience, defender_level, attacker_level);
    }
    let difference = (attacker_level - defender_level).min(10);
    let percent = HIGHER_ATTACKER[difference as usize];
    if percent != 0x100 {
        return apply_percent(experience, percent, 0x100);
    }
    experience
}

/// Scale experience by the level ratio.
pub(crate) fn apply_level_exp_ratio(table: &ExperienceTable, level: i32, experience: i32) -> i32 {
    if experience <= 0 {
        return experience;
    }
    let ratio = table.exp_ratio(level);
    let shift = table.exp_ratio(0);
    if shift.wrapping_sub(1) > 0x1E {
        return experience;
    }
    let count = ((((ratio as i32) >> (shift & 31)) as u8 as i8 as i32).wrapping_add(shift as u8 as i32)) & 31;
    if experience > 0x7FFF_FFFF >> count {
        return (experience >> (shift & 31)).wrapping_mul(ratio as i32);
    }
    (ratio.wrapping_mul(experience as u32) as i32) >> (shift & 31)
}

/// Calculate the player award with the item's `add_experience` bonus.
pub(crate) fn experience_for_player(
    table: &ExperienceTable,
    victim_level: i32,
    base_experience: i32,
    class: i32,
    player_level: i32,
    add_experience: i32,
) -> u32 {
    let base = base_experience.min(0x7F_FFFF);
    if base <= 0 {
        return 1;
    }
    if player_level >= table.max_level(class) {
        return 0;
    }
    let penalised = level_diff_penalty(base, player_level, victim_level);
    let mut value = apply_level_exp_ratio(table, player_level, penalised) as u32;
    if add_experience != 0 {
        value = value.wrapping_add(apply_percent(value as i32, add_experience, 100) as u32);
    }
    value
}

/// Result of updating the player's experience.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ExperienceUpdate {
    /// Experience gained after applying the cap.
    pub(crate) last: u32,
    /// Updated experience stat.
    pub(crate) experience: u32,
    /// Level changes trigger level-up processing and event 0xC.
    pub(crate) level_up: Option<i32>,
}

/// Update player experience and check for a level gain.
pub(crate) fn player_update_experience(
    table: &ExperienceTable,
    class: i32,
    previous_level: i32,
    current: u32,
    gain: u32,
) -> ExperienceUpdate {
    let max = table.line_level(class, table.max_level(class) - 1);
    let mut value = current.wrapping_add(gain);
    if value > max {
        value = max;
    }
    let level = table.level_from_experience(class, value);
    ExperienceUpdate {
        last: value.wrapping_sub(current),
        experience: value,
        level_up: (level != previous_level).then_some(level),
    }
}
