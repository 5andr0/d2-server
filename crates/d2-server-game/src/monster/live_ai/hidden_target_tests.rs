use super::*;
use crate::monster::ai::TargetKind;
use crate::monster::general_ai_table::GENERAL_AI;
use crate::monster::live::EVENT_AI_THINK;
use crate::unit_timers::TimerFamily::Monster;

const SAND_MAGGOT: i32 = 68;
const FROG_DEMON: i32 = 247;
const FRAME: u32 = 10;

fn encounter(data: &Installed, class: i32, dx: i32) -> Area {
    let mut area = data.area(Fixture::new(EXPANSION, &[(class, (90, 100))], &[(90 + dx, 100)]));
    let m = monster_ai(&mut area, 1);
    let (index, kind) = match class {
        SAND_MAGGOT => (15, TargetKind::Multilayer),
        FROG_DEMON => {
            m.ai.arg2 = 2; // Already above ground.
            (52, TargetKind::Hidden)
        }
        _ => unreachable!(),
    };
    assert_eq!((m.stats.ai, m.stats.aidist[0]), (index, 0));
    assert_eq!(GENERAL_AI[index as usize].kind, kind);
    area
}

fn decide(area: &mut Area, high: u32, draws: usize) {
    let mut expected = Seed::from_words(0, high);
    area.st.units[1].seed = expected.clone();
    area.with_ctx(|ctx| ctx.set_event_kind(1, EVENT_AI_THINK, FRAME, 0, 0));
    area.st.frame = FRAME;
    area.dispatch_timer_families(FRAME as i32, &[Monster]);
    for _ in 0..draws {
        expected.draw();
    }
    assert_eq!(area.st.units[1].seed, expected, "seed (0, {high}), expected {draws} draws");
    assert!(unported(area).is_empty(), "{:?}", unported(area));
}

fn retry_delays(area: &Area) -> Vec<i32> {
    area.timers
        .pending_delayed(Monster)
        .filter_map(|(frame, timer)| (timer.unit == 1 && timer.kind == EVENT_AI_THINK).then_some(frame - FRAME as i32))
        .collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hidden_search_excludes_distance_35_and_requires_initial_sight() {
    let data = installed();
    for class in [SAND_MAGGOT, FROG_DEMON] {
        let mut area = encounter(&data, class, 34);
        if class == SAND_MAGGOT {
            // At long range the approach and egg rolls (75, 99) both fail.
            decide(&mut area, 75, 2);
            assert_eq!(thinks(&area, 1), ["ThinkSandMaggot"]);
            assert_eq!(retry_delays(&area), [12]);
        } else {
            decide(&mut area, 50, 1);
            assert_eq!(thinks(&area, 1), ["ThinkFrogDemon"]);
            assert_eq!((area.st.units[1].mode, area.st.units[1].target), (mode::WALK, Some(0)));
        }
        assert!(monster_ai(&mut area, 1).ai.has(8));

        for (dx, obstacle) in [(35, 0), (12, 4)] {
            let mut area = encounter(&data, class, dx);
            *area.st.map.cell_at_mut(96, 100).unwrap() |= obstacle;
            area.with_ctx(|ctx| ctx.set_event_kind(1, EVENT_AI_THINK, FRAME + 3, 0, 0));
            decide(&mut area, 50, 0);
            assert!(!monster_ai(&mut area, 1).ai.has(8));
            assert_eq!((area.st.units[1].mode, area.st.units[1].target), (mode::NEUTRAL, None));
            if class == SAND_MAGGOT {
                assert!(thinks(&area, 1).is_empty());
                assert_eq!(retry_delays(&area), [20]);
            } else {
                // The surfaced frog still thinks and replaces the 20-frame retry with 32.
                assert_eq!(thinks(&area, 1), ["ThinkFrogDemon"]);
                assert_eq!(retry_delays(&area), [32]);
            }
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blocked_hidden_search_walks_five_subtiles_before_dispatch() {
    let data = installed();
    for class in [SAND_MAGGOT, FROG_DEMON] {
        let mut area = encounter(&data, class, 35);
        *area.st.map.cell_at_mut(90, 100).unwrap() |= 0x40;
        // Choose the X axis, zero lateral offset, then negative X and positive Y.
        decide(&mut area, 1, 4);
        let unit = &area.st.units[1];
        assert_eq!((unit.mode, unit.target), (mode::WALK, None));
        assert_eq!(unit.path.last_target, (None, 85, 100));
        if class == SAND_MAGGOT {
            assert!(thinks(&area, 1).is_empty());
            assert!(retry_delays(&area).is_empty());
        } else {
            assert_eq!(thinks(&area, 1), ["ThinkFrogDemon"]);
            assert_eq!(retry_delays(&area), [32]);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sand_maggot_only_rolls_for_the_first_attack_when_engaged() {
    let data = installed();
    // The larger footprint extends melee reach to four subtiles. Outside it
    // the first roll goes straight to the nearby target's 35% attack gate.
    for (dx, high, draws, expected) in [
        (4, 34, 1, mode::ATTACK1),
        (4, 74, 1, mode::ATTACK1),
        (4, 275, 2, mode::ATTACK2), // 75 misses the first attack, 31 passes the second.
        (5, 34, 1, mode::ATTACK2),
    ] {
        let mut area = encounter(&data, SAND_MAGGOT, dx);
        decide(&mut area, high, draws);
        assert_eq!(thinks(&area, 1), ["ThinkSandMaggot"]);
        let maggot = &area.st.units[1];
        assert_eq!((maggot.mode, maggot.target), (expected, Some(0)), "dx {dx}, seed (0, {high})");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn surfaced_frog_uses_melee_reach_and_the_ranged_attack_cutoff() {
    let data = installed();
    // At three subtiles the frog is engaged. At four, the same rolls (20, 64)
    // miss both the ranged attack and approach gates. The ranged attack ends at 12.
    for (dx, high, draws, expected, target) in [
        (3, 19, 1, mode::ATTACK2, Some(0)),
        (3, 220, 2, mode::ATTACK1, Some(0)),
        (3, 25, 3, mode::NEUTRAL, None), // 25, 65, 75 miss both attacks and the approach.
        (4, 220, 2, mode::NEUTRAL, None),
        (11, 19, 1, mode::ATTACK2, Some(0)),
        (12, 19, 2, mode::WALK, Some(0)), // Approach rolls again for the direction.
        (12, 50, 1, mode::WALK, Some(0)),
    ] {
        let mut area = encounter(&data, FROG_DEMON, dx);
        decide(&mut area, high, draws);
        assert_eq!(thinks(&area, 1), ["ThinkFrogDemon"]);
        let frog = &area.st.units[1];
        assert_eq!((frog.mode, frog.target), (expected, target), "dx {dx}, seed (0, {high})");
        if expected == mode::NEUTRAL {
            assert_eq!(retry_delays(&area), [15]);
        }
    }
}
