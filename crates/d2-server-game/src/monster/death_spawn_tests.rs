use super::*;
use crate::monster::live::combat::summon::uflag;
use crate::monster::tables::flag;
use d2_gs::unit_states::StateMessage;

const DEFILER: i32 = 546;
const HOST: i32 = 29;
const WORM: i32 = 551;
const IMPREGNATE: i32 = 300;
const PREGNANT: u32 = 110;

fn fixture() -> (Area, UnitId, UnitId) {
    let (mut area, ids) = fx(&[DEFILER, HOST], &[WORM, WORM + 1]);
    area.st.combat.level_id = 112;
    area.st.units[ids[0] as usize].target = Some(ids[1]);
    (area, ids[0], ids[1])
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do133_host_death_spawns_one_level_variant_after_caster_death() {
    let (mut area, caster, host) = fixture();
    let row = &shared().rules.skills[IMPREGNATE as usize];
    assert_eq!((row.srvdofunc, row.summon, row.summode), (133, WORM, mode::NEUTRAL as i32));
    area.merge_level_bases([((112, WORM), WORM + 1)]);
    let guid = area.st.units[host as usize].guid;
    assert!(area.with_ctx(|c| c.mon_do(caster, IMPREGNATE, 3)));
    let states = &area.st.units[host as usize].states;
    let list = &states.lists[states.by_state(PREGNANT).unwrap()];
    assert_eq!((list.owner_type, list.owner_guid), (UNIT_MONSTER, area.st.units[caster as usize].guid));
    assert_eq!((list.skill, list.skill_level, list.expire), (IMPREGNATE as u32, 3, Expire::DeathSpawn));
    assert_eq!((list.flags, list.timeout), (0, 0));
    assert!(list.stats.is_empty());
    assert!(state_messages(&mut area, host).contains(&StateMessage::On { unit_type: UNIT_MONSTER as u8, unit_id: guid, state: PREGNANT as u8 }));

    area.with_ctx(|c| c.kill_monster_by(caster, None, true));
    assert_eq!(area.st.units[caster as usize].mode, mode::DEATH);
    area.st.frame = 1000;
    area.with_ctx(|c| {
        c.remove_stat_lists_after_timeout(host);
        assert!(c.u(host).state(PREGNANT));
        c.kill_monster_by(host, None, true);
        assert_eq!(c.u(host).mode, mode::DEATH);
        assert!(!c.u(host).state(PREGNANT));
        assert!(c.u(host).states.by_state(PREGNANT).is_none());
    });
    assert!(state_messages(&mut area, host).contains(&StateMessage::Off { unit_type: UNIT_MONSTER as u8, unit_id: guid, state: PREGNANT as u8 }));
    let worms = monsters_of(&area, WORM + 1);
    assert_eq!(worms.len(), 1);
    let worm = worms[0];
    assert_eq!(upos(&area, worm), upos(&area, host));
    assert_eq!(area.st.units[worm as usize].mode, mode::NEUTRAL);
    assert_eq!(area.with_ctx(|c| c.ai_owner(worm)), None);
    assert_eq!(source_unit(&area, worm), None);
    area.with_ctx(|c| c.handle_special_end_death(host));
    assert_eq!(monsters_of(&area, WORM + 1), worms);
    assert!(monsters_of(&area, WORM).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do133_live_removal_allows_recast_and_unpopulated_death_consumes_the_list() {
    let (mut area, caster, host) = fixture();
    let count = area.st.units.len();
    area.with_ctx(|c| {
        assert!(c.mon_do(caster, IMPREGNATE, 1));
        let index = c.u(host).states.by_state(PREGNANT).unwrap();
        c.remove_stat_list(host, index);
        assert!(!c.u(host).state(PREGNANT));
        assert_eq!(c.st.units.len(), count);
        assert!(c.mon_do(caster, IMPREGNATE, 1));
        c.st.combat.level_id = 0;
        c.kill_monster_by(host, None, true);
        assert!(!c.u(host).state(PREGNANT));
        assert!(c.u(host).states.by_state(PREGNANT).is_none());
        assert_eq!(c.st.units.len(), count);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do133_state_rejection_still_completes_the_cast_without_arming_death() {
    let (mut area, caster, host) = fixture();
    let rules = area.st.classes.iter_mut().find(|r| r.class.id == HOST).unwrap();
    rules.class.flags2 &= !(1 << flag::IS_ATT);
    assert!(area.with_ctx(|c| c.mon_do(caster, IMPREGNATE, 1)));
    let states = &area.st.units[host as usize].states;
    assert!(!states.get(PREGNANT));
    assert!(states.by_state(PREGNANT).is_none());
    area.with_ctx(|c| c.kill_monster_by(host, None, true));
    assert!(monsters_of(&area, WORM).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do133_persistent_list_waits_for_explicit_removal_on_a_dead_host() {
    let (mut area, caster, host) = fixture();
    area.st.rules.states.flags[PREGNANT as usize] |= 1 << crate::monster::states::flag::MON_STAY_DEATH;
    area.with_ctx(|c| {
        assert!(c.mon_do(caster, IMPREGNATE, 1));
        c.kill_monster_by(host, None, true);
        c.handle_special_end_death(host);
        assert!(c.u(host).state(PREGNANT));
    });
    assert!(monsters_of(&area, WORM).is_empty());
    area.with_ctx(|c| {
        let index = c.u(host).states.by_state(PREGNANT).unwrap();
        c.remove_stat_list(host, index);
        assert!(!c.u(host).state(PREGNANT));
    });
    assert_eq!(monsters_of(&area, WORM).len(), 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do133_expiry_reads_the_list_skill_and_defaults_class_and_mode_independently() {
    for (skill, summon, anim, class, expected_mode) in [
        (u32::MAX, WORM + 1, 12, WORM, mode::NEUTRAL),
        (IMPREGNATE as u32, 0, 12, WORM, mode::DEAD),
        (IMPREGNATE as u32, i16::MAX as i32, 12, WORM, mode::DEAD),
        (IMPREGNATE as u32, WORM + 1, 16, WORM + 1, mode::NEUTRAL),
    ] {
        let (mut area, caster, host) = fixture();
        let row = &mut std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[IMPREGNATE as usize];
        row.summon = summon;
        row.summode = anim;
        area.with_ctx(|c| {
            assert!(c.mon_do(caster, IMPREGNATE, 1));
            let index = c.u(host).states.by_state(PREGNANT).unwrap();
            c.um(host).states.lists[index].skill = skill;
            c.st.combat.summon.set_flag(host, uflag::ISDEAD, true);
            c.remove_stat_list(host, index);
            assert!(!c.u(host).state(PREGNANT));
        });
        let worms = monsters_of(&area, class);
        assert_eq!(worms.len(), 1);
        assert_eq!(area.st.units[worms[0] as usize].mode, expected_mode);
    }
}
