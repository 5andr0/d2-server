//! External resurrection at the caster's action frame and the separate self-revival event.

use super::*;
use crate::monster::ai_move::{command_skill_sequence, validate_skill_at_position};
use crate::monster::live::ai_view::{AiView, ai_id};
use crate::monster::live::combat::summon::uflag;
use crate::path::{PATTERN_BIG_UNIT, PATTERN_SMALL_UNIT};

const RESURRECT: i32 = 181;
const RESURRECT2: i32 = 327;
const RAISE_SEQUENCE: i32 = 158;

fn class(token: &[u8; 2]) -> i32 {
    let rows = &summon_classes().monstats[4..];
    rows.chunks_exact(0x1A8)
        .enumerate()
        .find_map(|(id, row)| {
            // Use a skeleton variant sharing another class's MonStats2 row.
            let ex = usize::from(u16::from_le_bytes([row[0x18], row[0x19]]));
            (&row[0x10..0x12] == token && (token != b"SK" || ex != id)).then_some(id as i32)
        })
        .expect("installed monster class")
}

fn corpse(caster: &[u8; 2], target: &[u8; 2]) -> (Area, UnitId, UnitId) {
    let (mut area, ids) = fx(&[class(caster), class(target)], &[]);
    let (caster, target) = (ids[0], ids[1]);
    area.with_ctx(|c| {
        c.um(target).set(stat::HITPOINTS, 0);
        c.on_death(target);
        c.change_anim_mode(target, mode::DEAD);
        let tracked = c.u(target).path_target_ref();
        c.um(caster).path.dynamic.as_mut().unwrap().set_target(tracked);
        c.um(caster).target = Some(target);
    });
    (area, caster, target)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do97_mummy_sequence_raises_the_targets_own_sequence() {
    let (mut area, caster, target) = corpse(b"GY", b"SK");
    let mut m = area.st.units[caster as usize].ai.clone().unwrap();
    m.id = ai_id(caster);
    assert_eq!(i32::from(m.stats.skills[0]), RESURRECT2);
    assert_eq!(shared().rules.skills[RESURRECT2 as usize].srvdofunc, 97);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(target, Some(PLAYER), false, false);
        let mut view = AiView { ctx, unit: caster };
        assert!(validate_skill_at_position(&mut view, &m, RESURRECT2, Some(ai_id(target)), 0, 0));
        assert_eq!(command_skill_sequence(&mut view, &mut m, RESURRECT2, Some(ai_id(target)), 0, 0), 1);
    });
    area.with_ctx(|c| {
        for _ in 0..32 {
            if c.u(caster).anim.action_frame == 2 {
                break;
            }
            c.mon_update_skill_cast_animation(caster);
        }
        assert_eq!(c.u(caster).anim.action_frame, 2);
        assert_eq!(c.u(target).mode, mode::DEAD);
        // Corpse usability can change after selection. This state has udead but not hide.
        c.set_state(target, 172, true);
        assert!(c.has_udead_state(target));
        c.mon_update_skill_cast_animation(caster);
        assert!(c.st.combat.do_done.contains(&caster));
        assert_eq!(c.u(target).mode, ms::MODE_SEQUENCE);
        assert!(c.u(target).anim.seq.is_some());
        assert_eq!(c.st.combat.current_skill[&target], RAISE_SEQUENCE);
        assert_eq!(c.st.combat.current_skill[&caster], RESURRECT2);
        assert_eq!(c.ai_owner(target), Some(PLAYER));
        assert!(!c.st.combat.summon.has_flag(target, uflag::ISREVIVE));
        assert!(c.st.combat.summon.has_flag(target, uflag::NOXP));
        assert!(c.st.combat.summon.has_flag(target, uflag::NOTC));
        assert!(c.u(target).stat(stat::MAXHP) > 0);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), c.u(target).stat(stat::MAXHP));
    });
    assert_eq!(flags_of(&mut area, target) & UNITFLAG_TARGET_BITS, UNITFLAG_TARGET_BITS);
    assert_eq!(cell_at(&area, upos(&area, target)) & 0x9100, 0x9100);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do97_missing_sequence_skill_falls_back_without_granting_a_skill() {
    let (mut area, caster, target) = corpse(b"GY", b"SK");
    area.st.combat.monskill.order.remove(&target);
    area.st.combat.skill_levels.remove(&target);
    area.with_ctx(|c| {
        assert!(c.mon_do(caster, RESURRECT2, 1));
        assert_eq!(c.u(target).mode, mode::NEUTRAL);
        assert!(!ms::has_skill(c.st, target, RAISE_SEQUENCE));
        assert!(!c.st.combat.current_skill.contains_key(&target));
        assert_eq!(c.u(target).stat(stat::HITPOINTS), c.u(target).stat(stat::MAXHP));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do97_action_rechecks_hide_room_and_the_current_footprint() {
    for (pattern, dx, dy, mask) in [(PATTERN_SMALL_UNIT, 1, 0, 1), (PATTERN_BIG_UNIT, 1, 1, 0x2000)] {
        let (mut area, caster, target) = corpse(b"FS", b"FA");
        let (x, y) = upos(&area, target);
        area.st.units[target as usize].path.dynamic.as_mut().unwrap().collision_pattern = pattern;
        area.st.map.add_width(Some(0), x + dx, y + dy, 1, mask);
        assert!(!area.with_ctx(|c| c.mon_do(caster, RESURRECT, 1)));
        assert!(area.st.combat.do_done.contains(&caster));
        assert_eq!(cell_at(&area, (x, y)) & 0x9100, 0x8000);
        assert_eq!(area.st.units[target as usize].stat(stat::HITPOINTS), 0);
        assert!(!area.st.combat.summon.has_flag(target, uflag::NOXP));
        assert!(!area.st.combat.summon.has_flag(target, uflag::NOTC));
    }

    let (mut area, caster, target) = corpse(b"GY", b"SK");
    // Isolate hide from udead, which is also present on every installed hidden state.
    area.st.rules.states.flags[104] = 1 << 2;
    area.with_ctx(|c| {
        c.set_state(target, 104, true);
        assert!(!c.mon_do(caster, RESURRECT2, 1));
        c.set_state(target, 104, false);
        c.um(target).room = None;
        assert!(!c.mon_do(caster, RESURRECT2, 1));
        assert_eq!(c.u(target).mode, mode::DEAD);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), 0);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do97_shaman_starts_skill1_and_rebuilds_the_live_footprint() {
    let (mut area, caster, target) = corpse(b"FS", b"FA");
    let (x, y) = upos(&area, target);
    assert_eq!(shared().rules.skills[RESURRECT as usize].srvdofunc, 97);
    area.st.units[target as usize].path.dynamic.as_mut().unwrap().collision_pattern = PATTERN_BIG_UNIT;
    area.with_ctx(|c| {
        c.change_anim_mode(target, mode::DEATH);
        c.st.combat.current_skill.insert(target, RESURRECT);
        assert!(c.mon_do(caster, RESURRECT, 1));
        assert_eq!(c.u(target).mode, mode::SKILL1);
        assert!(!c.st.combat.current_skill.contains_key(&target));
        assert_eq!(c.u(target).path.dynamic.as_ref().unwrap().collision_pattern, PATTERN_SMALL_UNIT);
        assert!(!c.mon_do(caster, RESURRECT, 1));
    });
    assert_eq!(cell_at(&area, (x + 1, y + 1)) & 0x100, 0);
    assert!(area.timers.pending_frame(TimerFamily::Monster, &target, EVENT_END_ANIM) > 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn find_item_rolls_treasure_after_a_resurrected_fallen_dies_again() {
    use crate::item::ground::Loot;

    const FIND_ITEM: i32 = 142;
    let (mut area, shaman, fallen) = corpse(b"FS", b"FA");
    let loot = Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED);
    let mut game_seed = loot.rng.game();
    area.st.loot = Some(loot);
    area.with_ctx(|c| {
        assert!(c.mon_do(shaman, RESURRECT, 1));
        assert!(c.st.combat.summon.has_flag(fallen, uflag::NOTC));
        c.um(fallen).seed = Seed::from_words(0, 1);
        c.um(fallen).set(stat::HITPOINTS, 0);
        c.kill_monster_by(fallen, Some(PLAYER), false);
        assert_eq!(c.u(fallen).mode, mode::DEATH);
        assert_eq!(c.u(fallen).seed.words(), (0, 1));
        assert!(c.st.loot.as_ref().unwrap().items.is_empty());
        c.change_anim_mode(fallen, mode::DEAD);

        // The player rolls success and tier. The corpse rolls once, selecting
        // gold at the start of the weighted entries because Find Item skips NoDrop.
        c.um(PLAYER).target = Some(fallen);
        c.um(PLAYER).seed = Seed::from_words(0, 1);
        assert!(c.bar_start(PLAYER, FIND_ITEM, 20));
        c.bar_do(PLAYER, FIND_ITEM, 20);
        assert_eq!(c.u(PLAYER).seed.words(), (0x6AC6_90C5, 0));
        assert_eq!(c.u(fallen).seed.words(), (1, 0));
        assert!(c.st.combat.summon.has_flag(fallen, uflag::NOTC));
        let loot = c.st.loot.as_ref().unwrap();
        assert_eq!(loot.items.len(), 1);
        assert_eq!(loot.items[0].item.code.to_le_bytes(), *b"gld ");
        assert_eq!(loot.items[0].item.init_seed, game_seed.draw());
        game_seed.draw(); // Item modifier seed.
        assert_eq!(loot.rng.game(), game_seed);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do97_rejects_stale_targets_and_neutral_restarts_thinking() {
    let (mut area, caster, target) = corpse(b"GY", b"re");
    area.with_ctx(|c| {
        c.st.combat.summon.freed.insert(target);
        assert!(!c.mon_do(caster, RESURRECT2, 1));
        assert!(!c.st.combat.do_done.contains(&caster));
        assert!(c.u(caster).path.dynamic.as_ref().unwrap().target_unit.is_none());
        c.st.combat.summon.freed.remove(&target);
        let tracked = c.u(target).path_target_ref();
        c.um(caster).path.dynamic.as_mut().unwrap().set_target(tracked);
        assert!(c.mon_do(caster, RESURRECT2, 1));
        assert_eq!(c.u(caster).target, Some(target));
        assert_eq!(c.u(target).mode, mode::NEUTRAL);
    });
    assert!(area.timers.pending_frame(TimerFamily::Monster, &target, EVENT_AI_THINK) > 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn self_revival_keeps_its_own_corpse_and_reward_rules() {
    let (mut area, _, target) = corpse(b"GY", b"re");
    area.st.combat.summon.umods.insert(target, vec![34]);
    area.with_ctx(|c| {
        c.set_state(target, 172, true);
        c.umod_event(target);
        assert_eq!(c.u(target).mode, mode::DEAD);
        c.set_state(target, 172, false);
        c.umod_event(target);
        assert_eq!(c.u(target).mode, mode::SKILL1);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), c.u(target).stat(stat::MAXHP));
        assert!(!c.st.combat.summon.has_flag(target, uflag::NOXP));
        assert!(!c.st.combat.summon.has_flag(target, uflag::NOTC));
    });
    assert_eq!(flags_of(&mut area, target) & UNITFLAG_TARGET_BITS, 0);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &target, EVENT_AI_THINK), area.st.frame as i32 + 51);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do97_binds_target_after_room_gate_and_applies_overlay_after_mode_change() {
    const OVERLAY: i32 = 1;
    let (mut area, caster, target) = corpse(b"FS", b"FA");
    let (x, y) = upos(&area, target);
    std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[RESURRECT as usize].srvoverlay = OVERLAY;

    area.st.events.clear();
    area.with_ctx(|c| {
        let tracked = c.u(target).path_target_ref();
        c.um(caster).target = None;

        // Room and collision gates reject before binding the caster target or reviving.
        c.um(target).room = None;
        assert!(!c.mon_do(caster, RESURRECT, 1));
        assert_eq!(c.u(caster).target, None);
        assert_eq!(c.u(target).mode, mode::DEAD);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), 0);

        c.um(target).room = Some(0);
        c.um(target).path.dynamic.as_mut().unwrap().room = None;
        assert!(!c.mon_do(caster, RESURRECT, 1));
        assert_eq!(c.u(caster).target, None);
        assert_eq!(c.u(target).mode, mode::DEAD);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), 0);

        c.um(target).path.dynamic.as_mut().unwrap().room = Some(0);
        c.st.map.add_width(Some(0), x, y, 1, 1);
        assert!(!c.mon_do(caster, RESURRECT, 1));
        assert_eq!(c.u(caster).target, None);
        assert_eq!(c.u(target).mode, mode::DEAD);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), 0);
        assert!(c.st.combat.overlays.get(&target).is_none());
        assert!(c.st.events.is_empty());

        // Once the gates pass, bind the target, revive, transition mode and then set overlay.
        c.st.map.remove_width(Some(0), x, y, 1, 1);
        assert!(c.mon_do(caster, RESURRECT, 1));
        assert_eq!(c.u(caster).target, Some(target));
        assert_eq!(c.u(caster).path.dynamic.as_ref().unwrap().target_unit, tracked);
        assert_eq!(c.u(target).stat(stat::HITPOINTS), c.u(target).stat(stat::MAXHP));
        assert_eq!(c.u(target).mode, mode::SKILL1);
        assert_eq!(c.st.combat.overlays.get(&target).copied(), Some(OVERLAY as u16));
    });

    let frame = area.st.frame;
    assert_eq!(
        area.st.events,
        [
            Event::Mode { frame, unit: target, mode: mode::SKILL1 },
            Event::Overlay { frame, unit: target, overlay: OVERLAY as u16 },
        ]
    );
}
