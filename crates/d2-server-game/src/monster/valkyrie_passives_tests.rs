//! Passive ranks and combat rolls on a summoned Valkyrie.

use super::*;
use crate::monster::damage;

const VALKYRIE: i32 = 32;
const PASSIVES: [(i32, u32, i32); 4] = [
    (13, hit::stat::PASSIVE_DODGE, 18),
    (18, hit::stat::PASSIVE_AVOID, 24),
    (29, hit::stat::PASSIVE_EVADE, 18),
    (9, cstat::PASSIVE_CRITICAL_STRIKE, 16),
];

fn summon_valkyrie(rank: i32, bonus: i32) -> (Area, UnitId, UnitId) {
    let mut levels = vec![(VALKYRIE, 1)];
    levels.extend(PASSIVES.map(|(skill, _, _)| (skill, rank)));
    let (mut area, zombies) = summon_tests::class_area(0, &levels, 500, &[(106, 100)]);
    for (skill, _, _) in PASSIVES {
        if bonus > 0 {
            area.st.units[0].item_stats.insert((cstat::ITEM_SINGLESKILL << 16) | skill as u32, bonus);
        }
        assert_eq!(skill_level(&area.st, &area.st.units[0], skill), rank + bonus);
    }
    area.st.combat.sorc.cursor.insert(0, (104, 100));
    let pet = area.with_ctx(|ctx| {
        let row = ctx.skill_row(VALKYRIE);
        assert!(ctx.dispatch_srvdofunc(0, VALKYRIE, 1, row.srvdofunc));
        ctx.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 357).expect("Valkyrie").id
    });
    (area, pet, zombies[0])
}

fn combat_rolls(area: &mut Area, pet: UnitId, zombie: UnitId) -> ([u32; 3], bool) {
    area.with_ctx(|ctx| {
        // Roll just below each rank-one threshold, skipping shield block.
        let evasion = [(mode::NEUTRAL, false, 17), (mode::NEUTRAL, true, 23), (mode::WALK, false, 17)].map(|(mode, missile, roll)| {
            ctx.um(pet).mode = mode;
            ctx.um(pet).seed = Seed::from_words(0, roll);
            hit::check_block_and_evasion(ctx, zombie, pet, missile, false, 1)
        });
        ctx.um(pet).mode = mode::ATTACK1;
        // Physical damage draws first, then Critical Strike rolls 3 out of 100.
        ctx.um(pet).seed = Seed::from_words(0, 7);
        let mut damage = Damage::default();
        damage::calculate_offensive_damage(ctx, pet, zombie, &mut damage, 0, 0x80);
        (evasion, damage.result_flags & damage::RESULT_CRITICAL_STRIKE != 0)
    })
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn valkyrie_uses_inherited_hard_points_in_combat() {
    for bonus in [0, 2] {
        let (mut area, pet, zombie) = summon_valkyrie(1, bonus);
        let unit = &area.st.units[pet as usize];
        for (skill, stat, chance) in PASSIVES {
            assert_eq!(area.st.combat.skill_levels[&pet][&skill], 1);
            let state = shared().rules.skills[skill as usize].passivestate as u32;
            assert!(unit.state(state), "skill {skill}");
            let list = &unit.states.lists[unit.states.by_state(state).expect("passive list")];
            assert_eq!((list.owner_type, list.owner_guid), (UNIT_MONSTER, unit.guid));
            assert_eq!((list.base(aura::MODIFIERLIST_SKILL), list.base(aura::MODIFIERLIST_LEVEL)), (skill, 1));
            assert_eq!((list.base(stat), unit.stat(stat)), (chance, chance), "skill {skill}");
        }
        assert_eq!(combat_rolls(&mut area, pet, zombie), ([4, 2, 8], true));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn weapon_swap_disables_the_helm_but_preserves_valkyrie_passives() {
    use super::inventory_moves::{LOOT_SEED, carry, equipped, loot_data, run};
    use crate::item::{generate::flag, ground::Loot, pickup::Status};
    use d2_gs::ui_commands::UiCommand;

    let (mut area, pet, _) = summon_valkyrie(1, 0);
    let mut loot = Loot::new(loot_data(), LOOT_SEED);
    carry(&mut loot, b"ssd ", |sword| {
        equipped(4)(sword);
        sword.set(stat::STRENGTH, 10);
    });
    carry(&mut loot, b"hlm ", |helm| {
        equipped(1)(helm);
        helm.flags &= !flag::ETHEREAL;
        helm.set(cstat::ITEM_ALLSKILLS, 1);
    });
    area.st.loot = Some(loot);
    area.st.units[0].set(stat::LEVEL, 30);
    area.st.units[0].set(stat::STRENGTH, 20);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    let boosted = area.st.units[0].stat(cstat::PASSIVE_CRITICAL_STRIKE);
    assert!(boosted > 16);

    // The sword qualifies the helm. Only the Amazon receives its extra skill rank.
    for (disabled, chance) in [(true, 16), (false, boosted)] {
        assert_eq!(run(&mut area, UiCommand::SwapWeaponSets.encode()), Status::Ok);
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        let helm = &inv.items[inv.at_body_loc(1).unwrap()];
        assert_eq!(helm.flags & flag::DISABLED != 0, disabled);
        assert_eq!(area.st.units[0].stat(cstat::PASSIVE_CRITICAL_STRIKE), chance);
        assert!(!area.st.units[pet as usize].dead());
        assert_eq!(area.st.units[pet as usize].stat(cstat::PASSIVE_CRITICAL_STRIKE), 16);
        area.st.loot.as_mut().unwrap().end_frame();
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn valkyrie_skips_zero_ranks_with_and_without_item_bonuses() {
    for bonus in [0, 2] {
        let (mut area, pet, zombie) = summon_valkyrie(0, bonus);
        let unit = &area.st.units[pet as usize];
        for (skill, stat, _) in PASSIVES {
            assert!(!area.st.combat.skill_levels.get(&pet).is_some_and(|levels| levels.contains_key(&skill)));
            let state = shared().rules.skills[skill as usize].passivestate as u32;
            assert!(!unit.state(state), "skill {skill}");
            assert_eq!(unit.states.by_state(state), None, "skill {skill}");
            assert_eq!(unit.stat(stat), 0, "skill {skill}");
        }
        assert_eq!(combat_rolls(&mut area, pet, zombie), ([0, 0, 0], false));
    }
}
