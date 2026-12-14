//! Check the dead flag separately from animation modes. The general check honors both, while the
//! monster-only check uses modes alone. Cover idle transitions, hireling saves and resurrection.

use super::summon_tests::class_area;
use crate::monster::live::Area;
use crate::monster::ai::{AiHost, UnitId, mode};
use crate::monster::boundary::B;
use crate::monster::live::ai_view::{AiView, ai_id};
use crate::monster::live::combat::summon::{check_for_mode_zero_death, uflag};

/// Player modes are Death 0, Neutral 1, Walk 2 and Dead 17.
const P_DEATH: u32 = 0;
const P_NEUTRAL: u32 = 1;
const P_WALK: u32 = 2;
const P_DEAD: u32 = 17;
/// Monster modes are Death 0, Neutral 1, Walk 2, Attack1 4 and Dead 12.
const M_DEATH: u32 = 0;
const M_NEUTRAL: u32 = 1;
const M_WALK: u32 = 2;
const M_ATTACK1: u32 = 4;
const M_DEAD: u32 = 12;
/// `class_area`'s player unit (the caster).
const PLAYER: UnitId = 0;

#[test]
fn isdead_flag_and_modes_follow_check_for_mode_zero_death() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    assert_eq!((mode::DEATH, mode::NEUTRAL, mode::DEAD), (M_DEATH, M_NEUTRAL, M_DEAD), "monster mode ordinals");
    let (mut area, ids) = class_area(2, &[], 20, &[(110, 100)]);
    let zombie = ids[0];
    assert_eq!(area.st.units[PLAYER as usize].kind, crate::monster::ai::UNIT_PLAYER);

    let mut fails = Vec::new();
    let mut check = |area: &mut Area, what: &str, unit: UnitId, unit_mode: u32, flag: bool, want: bool| {
        area.st.units[unit as usize].mode = unit_mode;
        area.st.combat.summon.set_flag(unit, uflag::ISDEAD, flag);
        let got = check_for_mode_zero_death(&area.st, unit);
        if got != want {
            fails.push(format!("{what}: mode {unit_mode} flag {flag} -> {got}, want {want}"));
        }
    };
    // Monster death includes modes 0 and 12 or the dead flag.
    check(&mut area, "monster neutral", zombie, M_NEUTRAL, false, false);
    check(&mut area, "monster walk", zombie, M_WALK, false, false);
    check(&mut area, "monster attack1", zombie, M_ATTACK1, false, false);
    check(&mut area, "monster death", zombie, M_DEATH, false, true);
    check(&mut area, "monster dead", zombie, M_DEAD, false, true);
    check(&mut area, "monster neutral + ISDEAD", zombie, M_NEUTRAL, true, true);
    check(&mut area, "monster walk + ISDEAD", zombie, M_WALK, true, true);
    // Players die in modes 0 and 17. Mode 12 is a live kick.
    check(&mut area, "player neutral", PLAYER, P_NEUTRAL, false, false);
    check(&mut area, "player walk", PLAYER, P_WALK, false, false);
    check(&mut area, "player kick", PLAYER, 12, false, false);
    check(&mut area, "player death", PLAYER, P_DEATH, false, true);
    check(&mut area, "player dead", PLAYER, P_DEAD, false, true);
    check(&mut area, "player neutral + ISDEAD", PLAYER, P_NEUTRAL, true, true);
    // Clearing the flag returns the live answer.
    check(&mut area, "monster neutral, flag cleared", zombie, M_NEUTRAL, false, false);
    // A null unit is dead.
    let missing = area.st.units.len() as UnitId + 7;
    if !check_for_mode_zero_death(&area.st, missing) {
        fails.push("null unit: alive, want dead".into());
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn ai_boundary_separates_mode_zero_death_from_check_if_monster_is_dead() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    let (mut area, ids) = class_area(2, &[], 20, &[(110, 100)]);
    let zombie = ids[0];
    let call = |area: &mut Area, b: B, unit: UnitId| area.with_ctx(|ctx| AiView { ctx, unit: zombie }.call(b, &[ai_id(unit) as i32]));
    let mut rows = Vec::new();
    for (unit_mode, flag) in [(M_NEUTRAL, false), (M_NEUTRAL, true), (M_DEATH, false), (M_DEAD, false)] {
        area.st.units[zombie as usize].mode = unit_mode;
        area.st.combat.summon.set_flag(zombie, uflag::ISDEAD, flag);
        rows.push((unit_mode, flag, call(&mut area, B::CheckForModeZeroDeath, zombie), call(&mut area, B::CheckIfMonsterIsDead, zombie)));
    }
    // Only the general death check reads the flag.
    assert_eq!(rows, vec![(M_NEUTRAL, false, 0, 0), (M_NEUTRAL, true, 1, 0), (M_DEATH, false, 1, 1), (M_DEAD, false, 1, 1)]);
    area.st.combat.summon.set_flag(zombie, uflag::ISDEAD, false);
    area.st.units[zombie as usize].mode = M_NEUTRAL;
    // The monster-only check rejects players. The general check uses player modes.
    area.st.units[PLAYER as usize].mode = P_DEAD;
    assert_eq!((call(&mut area, B::CheckForModeZeroDeath, PLAYER), call(&mut area, B::CheckIfMonsterIsDead, PLAYER)), (1, 0), "dead player");
    area.st.units[PLAYER as usize].mode = P_NEUTRAL;
    assert_eq!((call(&mut area, B::CheckForModeZeroDeath, PLAYER), call(&mut area, B::CheckIfMonsterIsDead, PLAYER)), (0, 0), "live player");
}

#[test]
fn request_neutral_keeps_an_isdead_unit_out_of_neutral() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    // Ending a walk requests a return to idle.
    let (mut area, ids) = class_area(2, &[], 20, &[(110, 100)]);
    let zombie = ids[0];
    area.st.units[zombie as usize].mode = M_WALK;
    area.with_ctx(|ctx| ctx.end_animation(zombie));
    assert_eq!(area.st.units[zombie as usize].mode, M_NEUTRAL, "a live walker returns to Neutral");

    area.st.units[zombie as usize].mode = M_WALK;
    area.st.combat.summon.set_flag(zombie, uflag::ISDEAD, true);
    area.with_ctx(|ctx| ctx.end_animation(zombie));
    assert_eq!(area.st.units[zombie as usize].mode, M_WALK, "UNITFLAG_ISDEAD: RequestNeutral returns 1 without StartNeutral");
}

#[test]
fn a_saved_dead_hireling_carries_isdead_until_resurrected() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    use crate::monster::live::combat::merc_load::HirelingTables;
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let strings = archives.load_strings().unwrap();
    let tables = HirelingTables::load(&mut archives, &strings).unwrap();
    let tables = std::sync::Arc::new(tables);
    let mut checked = 0;
    let mut fails = Vec::new();
    for id in 1..=8u16 {
        let (mut area, _) = class_area(2, &[], 20, &[]);
        area.set_hireling_tables(tables.clone());
        let saved = d2_save::save_header::SavedHireling { seed: 0x1234, name_index: 3, hireling_id: id, experience: 5000, dead: true };
        let Some(plan) = area.plan_hireling(&saved, 0) else { continue };
        let Some(merc) = area.place_loaded_hireling(0, &plan, 0x500, (1, 666), (110, 100), 1) else { continue };
        checked += 1;
        // Loading a dead hireling sets the flag before entering mode 12.
        let loaded = (area.st.combat.summon.has_flag(merc, uflag::ISDEAD), area.st.units[merc as usize].mode);
        if loaded != (true, M_DEAD) {
            fails.push(format!("hireling {id}: loaded (ISDEAD, mode) {loaded:?}, want (true, 12)"));
        }
        // The flag alone keeps the saved hireling dead.
        area.st.units[merc as usize].mode = M_NEUTRAL;
        if area.merc_save_data(0).map(|d| d.dead) != Some(true) {
            fails.push(format!("hireling {id}: Neutral with ISDEAD does not save dead"));
        }
        // Resurrection clears the flag and enters mode 1 so the hireling saves alive.
        area.st.units[merc as usize].mode = M_DEAD;
        if area.resurrect_merc(None, 0, 0x500) != Some(0x500) {
            fails.push(format!("hireling {id}: resurrect refused"));
            continue;
        }
        let revived = (area.st.combat.summon.has_flag(merc, uflag::ISDEAD), area.st.units[merc as usize].mode, area.merc_save_data(0).map(|d| d.dead));
        if revived != (false, M_NEUTRAL, Some(false)) {
            fails.push(format!("hireling {id}: revived (ISDEAD, mode, saved dead) {revived:?}, want (false, 1, Some(false))"));
        }
    }
    assert!(checked > 0, "no installed hireling id places");
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
