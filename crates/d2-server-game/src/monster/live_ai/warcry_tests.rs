//! Live monster AI and curse lifetimes on a small open room.

use super::*;
use crate::monster::ai::{AiHost, NO_OWNER};
use crate::monster::boundary::B;
use crate::monster::live::EVENT_AI_THINK;
use crate::monster::live::ai_view::{AiView, ai_id};
use crate::monster::states::flag::CURSE;
use skill_nec::{STATE_TAUNT, STATE_TERROR};

fn room(xs: &[i32]) -> Area {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags[2] |= 1;
    rules.class.flags2 |= 1 << 9;
    rules.class.mdt[0] |= 4;
    rules.ai.mdt[0] |= 4;
    for state in [STATE_TAUNT, STATE_TERROR] {
        rules.states.flags[state as usize] |= 1 << CURSE;
    }
    let mut caster = archer_client(0xFFFF, 0).client;
    caster.room = Some(1);
    let game = Game { frame: 100, clients: vec![caster], ..Default::default() };
    let spawns: Vec<_> = xs
        .iter()
        .enumerate()
        .map(|(i, &x)| SpawnSpec { guid: ZOMBIE_GUID + i as u32, x, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None })
        .collect();
    let mut area = Area::new(rules, &game, &[archer_spec()], &spawns);
    let mut rows = vec![SkillRow::default(); 138];
    rows[137] = SkillRow {
        srvdofunc: 71, auratargetstate: STATE_TAUNT as i32, auralencalc: 0,
        aurastat: [stat::TOHIT as i32, -1, -1, -1, -1, -1], aurastatcalc: [3; 6], ..Default::default()
    };
    rows[77] = SkillRow {
        srvdofunc: 30, auratargetstate: STATE_TERROR as i32, auralencalc: 0,
        aurarangecalc: 6, aurafilter: 2, aurastat: [-1; 6], ..Default::default()
    };
    // Constant expressions for ten frames, -7 attack rating and a radius of two.
    let mut combat = CombatRules {
        skills: rows.into(), skill_code: vec![7, 10, 0, 7, (-7i8) as u8, 0, 7, 2, 0].into(), ..Default::default()
    };
    combat.summon.stat_events = vec![[0; 4]; 20];
    area.st.combat.rules = Some(combat);
    area.st.units[0].target = Some(1);
    area
}

fn assert_caster(area: &Area, victim: usize) {
    let u = &area.st.units[victim];
    assert_eq!(u.target, Some(0));
    assert_eq!(u.path.dynamic.as_ref().unwrap().target_unit, Some(TargetRef { kind: UnitKind::Player, id: 0 }));
}

#[test]
fn switch_mode_limit_is_independent_of_animation_and_preserves_guid_bits() {
    let mut area = room(&[108]);
    area.st.units[1].mode = mode::RUN;
    area.with_ctx(|ctx| {
        let mut view = AiView { ctx, unit: 1 };
        let id = ai_id(1) as i32;
        assert_eq!(view.call(B::AiSetSwitchAiTargetParams, &[id, 4, -2]), 1);
        assert_eq!(view.call(B::AiSetSwitchAiTargetParams, &[ai_id(0) as i32, 1, 9]), 0);
        view.ctx.um(1).mode = mode::NEUTRAL;
        assert_eq!(view.call(B::AiSetSwitchAiTargetParams, &[id, 5, 9]), 0);
        view.ctx.st.rules.class.flags[2] &= !1;
        assert_eq!(view.call(B::AiSetSwitchAiTargetParams, &[id, 1, 9]), 0);
        assert_eq!(view.ctx.st.combat.summon.switch_ai[&1], (4, 0xFFFF_FFFE));
    });
}

#[test]
fn howl_initializes_from_caster_and_consumes_switch_target_on_first_flee() {
    let mut area = room(&[108]);
    area.with_ctx(|ctx| ctx.terrorize(0, 1, 10));
    assert_caster(&area, 1);
    assert_eq!(area.st.combat.summon.switch_ai[&1], (1, ARCHER_GUID));
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &1, EVENT_AI_THINK), 101);
    area.with_ctx(|ctx| {
        ctx.st.frame = 101;
        ctx.execute_ai(1);
        let ai = &ctx.u(1).ai.as_ref().unwrap().ai;
        assert_eq!((ai.function_id, ai.arg2), (11, 1));
        assert!(!ctx.st.combat.summon.switch_ai.contains_key(&1));
        ctx.st.frame = 110;
        ctx.remove_stat_lists_after_timeout(1);
        assert!(!ctx.u(1).state(STATE_TERROR));
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 11);
        ctx.execute_ai(1);
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 0);
    });
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &1, EVENT_AI_THINK), 111);
}

#[test]
fn terror_curse_keeps_existing_monster_target_and_restores_ai_on_expiry() {
    let mut area = room(&[108, 116]);
    area.with_ctx(|ctx| {
        ctx.um(1).path.dynamic.as_mut().unwrap().set_target(Some(TargetRef { kind: UnitKind::Monster, id: 2 }));
        ctx.nec_do(0, 77, 1);
        assert_eq!(ctx.st.combat.summon.switch_ai[&1], (2, ZOMBIE_GUID + 1));
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 11);
        ctx.st.frame = 110;
        ctx.remove_stat_lists_after_timeout(1);
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 0);
        assert!(!ctx.u(1).state(STATE_TERROR));
    });
}

#[test]
fn refreshing_howl_with_equal_level_terror_retains_default_expiry() {
    let mut area = room(&[108]);
    area.with_ctx(|ctx| {
        ctx.terrorize(0, 1, 5);
        ctx.nec_do(0, 77, 1);
        let states = &ctx.u(1).states;
        let list = &states.lists[states.by_state(STATE_TERROR).unwrap()];
        assert_eq!((list.expire, list.timeout), (Expire::Default, 110));
    });
}

#[test]
fn taunt_pursues_caster_refreshes_and_expires_through_curse_callback() {
    let mut area = room(&[108]);
    area.with_ctx(|ctx| {
        let ai = &mut ctx.um(1).ai.as_mut().unwrap().ai;
        ai.owner_guid = ARCHER_GUID;
        ai.owner_type = UNIT_PLAYER;
        ctx.bar_do(0, 137, 1);
        let ai = &ctx.u(1).ai.as_ref().unwrap().ai;
        assert_eq!((ai.function_id, ai.owner_guid, ai.owner_type), (12, NO_OWNER, UNIT_MONSTER));
        let states = &ctx.u(1).states;
        let list = &states.lists[states.by_state(STATE_TAUNT).unwrap()];
        assert_eq!((list.expire, list.timeout, list.base(stat::TOHIT)), (Expire::NecCurse, 110, -7));
    });
    assert_caster(&area, 1);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &1, EVENT_AI_THINK), 101);
    area.with_ctx(|ctx| {
        ctx.st.frame = 101;
        ctx.execute_ai(1);
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.arg0, 1);
        ctx.st.frame = 105;
        ctx.bar_do(0, 137, 1);
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.arg0, 0);
        ctx.st.frame = 110;
        ctx.remove_stat_lists_after_timeout(1);
        assert!(ctx.u(1).state(STATE_TAUNT));
        ctx.st.frame = 115;
        ctx.remove_stat_lists_after_timeout(1);
        assert!(!ctx.u(1).state(STATE_TAUNT));
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 0);
    });
}

#[test]
fn untimed_taunt_loses_pursuit_but_keeps_curse_when_target_disappears() {
    let mut area = room(&[108]);
    let rules = area.st.combat.rules.as_mut().unwrap();
    std::sync::Arc::make_mut(&mut rules.skills)[137].auralencalc = -1;
    area.with_ctx(|ctx| {
        ctx.bar_do(0, 137, 1);
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 12);
        ctx.um(1).path.dynamic.as_mut().unwrap().set_target(None);
        ctx.st.frame = 101;
        ctx.remove_stat_lists_after_timeout(1);
        ctx.execute_ai(1);
        assert!(ctx.u(1).state(STATE_TAUNT));
        assert_eq!(ctx.u(1).ai.as_ref().unwrap().ai.function_id, 0);
    });
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &1, EVENT_AI_THINK), 102);
}

#[test]
fn taunt_skips_player_owned_and_unique_monsters_and_finds_nearest() {
    let mut area = room(&[103, 106, 109, 112]);
    area.with_ctx(|ctx| {
        let ai = &mut ctx.um(1).ai.as_mut().unwrap().ai;
        ai.owner_ex_guid = 123;
        ai.owner_ex_type = UNIT_PLAYER;
        ctx.set_monster_data_flags(2, summon::montype::UNIQUE, true);
        ctx.bar_do(0, 137, 1);
        for id in 1..=4 {
            assert_eq!(ctx.u(id).state(STATE_TAUNT), id == 3);
        }
    });
    assert_caster(&area, 3);
}

#[test]
fn rejected_taunt_curse_still_redirects_without_installing_special_ai() {
    for (resistance, monster_type) in [(100, 0), (0, 0x20)] {
        let mut area = room(&[108]);
        area.with_ctx(|ctx| {
            ctx.um(1).set(stat::CURSE_RESISTANCE, resistance);
            ctx.set_monster_data_flags(1, monster_type, true);
            ctx.bar_do(0, 137, 1);
        });
        assert_caster(&area, 1);
        assert!(!area.st.units[1].state(STATE_TAUNT));
        assert_eq!(area.st.units[1].ai.as_ref().unwrap().ai.function_id, 0);
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &1, EVENT_AI_THINK), 101);
    }
}
