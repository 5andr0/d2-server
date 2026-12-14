//! Owner skill bonuses on the monster's temporary combat list.

use super::*;
use crate::monster::ai::{ModeChange, init_mode_change};

fn combat_stats(pet: &Unit) -> (i32, i32, i32) {
    let stats = &pet.combat;
    (stats[&stat::MINDAMAGE], stats[&stat::MAXDAMAGE], stats[&stat::TOHIT])
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn druid_pets_use_the_current_owner_skill_on_attack() {
    // Cast at eight, then cross the first damage breakpoint before the attack.
    // The wolves and bear also have 50, 150 and 300 attack rating on Attack1.
    for (skill, class, expected) in [
        (221, 419, (10, 12, 220)),
        (227, 420, (11, 15, 285)),
        (237, 421, (24, 29, 460)),
        (247, 428, (115, 145, 760)),
    ] {
        let (mut area, zombies) = summon_tests::class_area(5, &[(skill, 8)], 500, &[(106, 100)]);
        area.st.combat.sorc.cursor.insert(0, (104, 100));
        area.with_ctx(|ctx| {
            ctx.druid_do(0, skill, 8);
            let pet = ctx.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == class).expect("summoned pet").id;
            assert_eq!(ctx.ai_owner(pet), Some(0));
            assert_eq!(i32::from(ctx.st.class_rules(pet).class.skill_damage), skill);
            ctx.um(0).set(cstat::ITEM_ALLSKILLS, 1);
            let change = ModeChange { target: Some(zombies[0]), ..init_mode_change(mode::ATTACK1) };
            ctx.lifecycle_transition(pet, change, true);
            assert_eq!(combat_stats(ctx.u(pet)), expected, "class {class}");
        });
    }
}

fn pet_area() -> Area {
    let mut area = crate::monster::live_tests::kill_award_area();
    let class = &mut area.st.rules.class;
    class.skill_damage = 6;
    class.a2_min = [10; 3];
    class.a2_max = [20; 3];
    class.a2_th = [30; 3];
    class.s1_min = [3; 3];
    class.s1_max = [7; 3];
    class.s1_th = [10; 3];
    let mut skills = vec![SkillRow::default(); 7];
    skills[6] = SkillRow {
        src_dam: 64, hit_shift: 7, min_dam: 5, max_dam: 9,
        min_lev_dam: [2; 5], max_lev_dam: [4; 5], dmg_sym_per_calc: -1,
        to_hit: 20, lev_to_hit: 5, to_hit_calc: -1,
        ..Default::default()
    };
    area.st.combat.rules = Some(CombatRules { skills: skills.into(), ..Default::default() });
    area.st.combat.skill_levels.insert(0, [(6, 3)].into());
    area.st.units[0].set(stat::MINDAMAGE, 10);
    area.st.units[0].set(stat::MAXDAMAGE, 14);
    area.with_ctx(|ctx| ctx.assign_minion_owner(2, Some(0), false, false));
    area
}

#[test]
fn pet_skill_adds_to_each_mode_before_scaling_without_a_draw() {
    pet_area().with_ctx(|ctx| {
        let seeds = |ctx: &Ctx<'_>| (ctx.u(0).seed.words(), ctx.u(2).seed.words());
        let before = seeds(ctx);
        // Half weapon damage, level-three increments and a seven-bit shift give 7..12 and +30.
        for (anim, expected) in [
            (mode::ATTACK1, (8, 15, 50)),
            (mode::ATTACK2, (17, 32, 60)),
            (mode::CAST, (10, 19, 40)),
            (mode::SKILL1, (10, 19, 40)),
        ] {
            ctx.recalculate_combat_stats(2, anim);
            assert_eq!(combat_stats(ctx.u(2)), expected);
        }
        ctx.st.rules.difficulty = 1;
        ctx.um(2).set(stat::MONSTER_PLAYERCOUNT, 3);
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(combat_stats(ctx.u(2)), (9, 16, 56));
        ctx.st.rules.expansion = false;
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(combat_stats(ctx.u(2)), (6, 12, 33));
        assert_eq!(seeds(ctx), before);
    });
}

#[test]
fn pet_skill_uses_the_owners_rank_and_two_handed_item_during_a_charged_cast() {
    pet_area().with_ctx(|ctx| {
        ctx.st.combat.current_skill.insert(0, 6);
        ctx.st.combat.current_owner.insert(0, (6, WEAPON_GUID));
        ctx.st.combat.arms.entry(0).or_default().weapon = Some(Equipped {
            guid: WEAPON_GUID,
            profile: WeaponProfile { two_handed: true, ..Default::default() },
            stats: [(cstat::SECONDARY_MINDAMAGE, 16), (cstat::SECONDARY_MAXDAMAGE, 24)].into(),
            ..Default::default()
        });
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(combat_stats(ctx.u(2)), (9, 17, 50));
    });
}

#[test]
fn self_owned_monster_reads_damage_before_replacing_the_combat_list() {
    pet_area().with_ctx(|ctx| {
        ctx.assign_minion_owner(2, Some(2), false, false);
        ctx.um(2).combat.insert(stat::MINDAMAGE, 14);
        ctx.um(2).combat.insert(stat::MAXDAMAGE, 22);
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        // Level zero still supplies 5..9 plus half the previous 14..22, shifted down once.
        assert_eq!(combat_stats(ctx.u(2)), (7, 13, 20));
    });
}

#[test]
fn pet_skill_distinguishes_unlearned_from_unresolved() {
    pet_area().with_ctx(|ctx| {
        ctx.st.combat.skill_levels.remove(&0);
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(combat_stats(ctx.u(2)), (6, 11, 20));
        for skill in [-1, 0, 7, 8] {
            ctx.st.rules.class.skill_damage = skill;
            ctx.recalculate_combat_stats(2, mode::ATTACK1);
            assert_eq!(combat_stats(ctx.u(2)), (1, 3, 20));
        }
        ctx.st.rules.class.skill_damage = 6;
        ctx.store_owner(2, Some(0));
        ctx.clear_minion_owner(2);
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(combat_stats(ctx.u(2)), (1, 3, 20));
    });
}
