//! Check skill availability codes and weapon swap packets.

use super::*;

/// Weapon validation and swaps reset only for weapon or quantity failure (2) and missing level (7).
#[test]
fn unusable_codes_are_weapon_and_level() {
    let codes: Vec<i32> = (0..8).filter(|&c| unusable(c)).collect();
    assert_eq!(codes, vec![2, 7]);
}

/// Expansion weapon swap (0x60) takes one byte. An active skill or dying player yields success
/// without swapping.
#[test]
fn weapon_swap_status_follows_scmd_0x60() {
    use crate::item::pickup::Status;
    use crate::item::swap::weapon_swap_status;
    assert_eq!(weapon_swap_status(&[0x60, 0], true, false, false), Some(Status::BadParams));
    assert_eq!(weapon_swap_status(&[0x60], false, false, false), Some(Status::BadParams));
    assert_eq!(weapon_swap_status(&[0x60], true, true, false), Some(Status::Ok));
    assert_eq!(weapon_swap_status(&[0x60], true, false, true), Some(Status::Ok));
    assert_eq!(weapon_swap_status(&[0x60], true, false, false), None);
}
