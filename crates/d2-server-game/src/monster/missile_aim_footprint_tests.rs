//! Missile target coordinates, owner movement, Cyclone Armor updates and collision footprints.

use super::*;

use super::missile_fns::randomized_path;
use super::skill_druid;
use super::skill_sor::{self, Other};
use crate::monster::ai::UNIT_MONSTER;

fn aim_area(levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.rules.class.flags2 |= 1 << 9;
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.units[0].set(cstat::MANA, 50_000);
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.st.units[0].room = area.st.units[z as usize].room;
    (area, z)
}

/// The launches of `missile` in creation order: (guid, aim).
fn launches(area: &Area, missile: usize) -> Vec<(u32, (i32, i32))> {
    area.st
        .combat
        .events
        .iter()
        .filter_map(|e| if let MissileEvent::Launch { guid, missile: m, aim, .. } = e { (*m == missile).then_some((*guid, *aim)) } else { None })
        .collect()
}

/// Seed each wandering bolt from the path target x coordinate plus its index.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charged_bolt_seeds_from_sp1() {
    let (mut area, _) = aim_area(&[(38, 1)]);
    area.st.combat.sorc.cursor.insert(0, (112, 100));
    area.with_ctx(|ctx| ctx.sorc_do(0, 38, 1));
    let bolts = launches(&area, 56);
    assert!(bolts.len() >= 2, "{bolts:?}");
    let mut differs = false;
    for (i, (guid, aim)) in bolts.iter().enumerate() {
        assert_eq!(*aim, (112, 100));
        let f = &area.st.combat.flights[guid];
        assert_eq!(f.sp1, (112, 100), "bolt {i}");
        let dist = (f.total as u8).min(0x4D);
        let want = randomized_path((100, 100), (112, 100), dist, &mut Seed::from_initial(112 + i as u32));
        let (path, _) = f.path.as_ref().expect("path type 10");
        assert_eq!(*path, want, "bolt {i}");
        differs |= randomized_path((100, 100), (112, 100), dist, &mut Seed::from_initial(100 + i as u32)) != want;
    }
    assert!(differs, "the start-cell seed would give the same walks");
}

/// A moving missile aimed at its own cell offsets the target to establish a direction.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn own_cell_aim_nudges_sp1() {
    let (mut area, _) = aim_area(&[(38, 1)]);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &skill_sor::missile_args(56, 38, 1, Some((100, 100)), (100, 100)))).expect("bolt");
    assert_eq!(area.st.combat.flights[&guid].sp1, (101, 101));
    area.with_ctx(|ctx| ctx.set_path_from_total_frames(guid));
    let f = &area.st.combat.flights[&guid];
    let dist = (f.total.min(0xFF) as u8).min(0x4D);
    let want = randomized_path((100, 100), (101, 101), dist, &mut Seed::from_initial(101));
    assert_eq!(f.path.as_ref().expect("path type 10").0, want);
}

/// Hit 48 launches from the current cell toward the original path target, even after the missile
/// changes direction.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hit48_aims_at_sp1() {
    let rules = &shared().rules;
    let rows: Vec<usize> = (0..rules.missiles.len()).filter(|&m| rules.missiles[m].srv_hit_func == 48 && rules.missiles[m].hit_sub_missile[0] >= 0).collect();
    assert!(!rows.is_empty(), "installed hit 48 rows");
    let (mut area, _) = aim_area(&[(240, 1)]);
    for &m in &rows {
        let sub = rules.missiles[m].hit_sub_missile[0] as usize;
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &skill_sor::missile_args(m as i32, 240, 1, Some((100, 100)), (110, 104)))).unwrap_or_else(|| panic!("missile {m}"));
        area.st.combat.flights.get_mut(&guid).unwrap().fixed = center((104, 96));
        let before = launches(&area, sub).len();
        assert_eq!(area.with_ctx(|ctx| ctx.druid_hit_function(guid, None)), Some(1), "missile {m}");
        let after = launches(&area, sub);
        assert_eq!(after.len(), before + 1, "missile {m}: one HitSubMissile1 {sub}");
        let (child, aim) = *after.last().unwrap();
        assert_eq!(aim, (110, 104), "missile {m}: sub-missile {sub} aims at SP1");
        if let Some(f) = area.st.combat.flights.get(&child) {
            assert_eq!(cell(f.fixed), (104, 96), "missile {m}: sub-missile {sub} starts at the missile");
        }
        area.st.combat.flights.remove(&guid);
    }
}

/// An owner-following missile carries a footprint only when the collision byte at offset 0x184 is
/// set. Blade Creeper and Rabies both leave the map unchanged.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn owner_path_rows_have_no_footprint() {
    let rules = &shared().rules;
    let rows: Vec<(usize, i32, bool)> =
        (0..rules.missiles.len()).filter(|&m| matches!(rules.missiles[m].srv_do_func, 20 | 30)).map(|m| (m, rules.missiles[m].srv_do_func, rules.missiles[m].collision)).collect();
    assert!(rows.iter().any(|r| r.1 == 20) && rows.iter().any(|r| r.1 == 30), "{rows:?}");
    assert!(rows.iter().all(|r| !r.2), "{rows:?}");
    let with: Vec<usize> = (0..rules.missiles.len()).filter(|&m| rules.missiles[m].collision).collect();
    println!("installed rows with Collision: {with:?}");
}

/// Cyclone Armor resends the state in 0xA8 whenever the remaining percentage changes by at least
/// five percentage points from the last reported value.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cyclone_armor_resends_its_state() {
    let (mut area, z) = aim_area(&[(235, 1)]);
    area.with_ctx(|ctx| ctx.sorc_do(0, 235, 1));
    assert!(area.st.units[0].states.get(151));
    let index = area.st.units[0].states.by_state(151).unwrap();
    let base = |area: &Area, id: u32| area.st.units[0].states.lists[index].stats.iter().find(|(k, _)| *k == id << 16).map_or(0, |(_, v)| *v);
    let row = shared().rules.skills[235];
    let (pool, max) = (base(&area, row.aurastat[0] as u32), base(&area, row.aurastat[1] as u32));
    assert!(pool > 20 && max >= pool, "pool {pool} max {max}");
    area.st.units[0].states.clear_changes();
    // A hit of a fifth of the pool: the percent moves by at least 5 from the stored one.
    let mut hit = Damage { fire: pool / 5, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, Other::Unit(z), Some(&mut hit)));
    let left = base(&area, row.aurastat[0] as u32);
    let pct = left * 100 / max;
    assert_eq!(base(&area, skill_druid::STAT_UNSENTPARAM1), pct);
    assert!(area.st.units[0].states.has_changes(), "the state goes out again");
    let packets = crate::monster::states::delta_packets(0, ARCHER_GUID, &area.st.units[0].states, &area.st.rules.states);
    assert!(packets.iter().any(|p| p[0] == 0xA8 && p.len() > 7 && p[7] == 151), "{packets:02x?}");
    // One more point: under 5 percent, no resend.
    area.st.units[0].states.clear_changes();
    let mut hit = Damage { fire: 1, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, Other::Unit(z), Some(&mut hit)));
    assert!(!area.st.units[0].states.has_changes());
    assert_eq!(base(&area, skill_druid::STAT_UNSENTPARAM1), pct);
    // Another fifth of the pool: a downward drop of at least 5 percentage points also resends.
    area.st.units[0].states.clear_changes();
    let mut hit = Damage { fire: pool / 5, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, Other::Unit(z), Some(&mut hit)));
    let left2 = base(&area, row.aurastat[0] as u32);
    let pct2 = left2 * 100 / max;
    assert!(pct - pct2 >= 5, "pct {pct} -> {pct2}");
    assert_eq!(base(&area, skill_druid::STAT_UNSENTPARAM1), pct2);
    assert!(area.st.units[0].states.has_changes(), "downward 5% drop resends state");
    let packets = crate::monster::states::delta_packets(0, ARCHER_GUID, &area.st.units[0].states, &area.st.rules.states);
    assert!(packets.iter().any(|p| p[0] == 0xA8 && p.len() > 7 && p[7] == 151), "{packets:02x?}");
}


/// Select the overlap shape by width and candidate size. Skip size zero, cap size at three and
/// reject widths outside 1 through 3. Combined footprints range from a single cell to a five-cell
/// square.
#[test]
fn collision_overlap_vectors() {
    use super::super::collision_overlaps as hit;
    let o = (10, 10);
    for w in [0, 4] {
        assert!(!hit(o, o, 2, w), "width {w}");
    }
    assert!(!hit(o, o, 0, 2));
    // Width 1 (the former `overlaps`).
    assert!(hit(o, o, 1, 1) && !hit(o, (11, 10), 1, 1));
    assert!(hit(o, (11, 10), 2, 1) && !hit(o, (11, 11), 2, 1));
    assert!(hit(o, (11, 11), 3, 1) && !hit(o, (12, 10), 3, 1));
    // Width 2: a size-2 zombie two cells off (a Blizzard shard beside the zombie).
    assert!(hit(o, (11, 10), 1, 2) && !hit(o, (11, 11), 1, 2));
    assert!(hit(o, (12, 10), 2, 2) && hit(o, (11, 11), 2, 2) && !hit(o, (12, 11), 2, 2) && !hit(o, (13, 10), 2, 2));
    assert!(hit(o, (12, 11), 3, 2) && hit(o, (11, 12), 3, 2) && !hit(o, (12, 12), 3, 2) && !hit(o, (13, 10), 3, 2));
    // Width 3.
    assert!(hit(o, (11, 11), 1, 3) && !hit(o, (12, 10), 1, 3));
    assert!(hit(o, (12, 11), 2, 3) && !hit(o, (12, 12), 2, 3));
    assert!(hit(o, (12, 12), 3, 3) && hit(o, (12, 12), 7, 3) && !hit(o, (13, 12), 3, 3));
}
