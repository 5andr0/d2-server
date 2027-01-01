use super::*;
use crate::monster::live_tests::kill_award_area;

const OATH: i32 = 378;

fn set_life(ctx: &mut Ctx<'_>, unit: UnitId, hp: i32) {
    ctx.um(unit).set(stat::HITPOINTS, hp);
    ctx.um(unit).set(stat::MAXHP, hp);
}

/// Exercise both installed formulas with a real summon and a refreshed passive.
pub(super) fn installed_transfer(mut area: Area) {
    area.with_ctx(|ctx| {
        let row = ctx.skill_row(OATH);
        assert_eq!(row.srvstfunc, 66);
        assert_eq!((row.auraevent[0], row.auraeventfunc[0]), (16, 35));
        assert_eq!(ctx.skill_calc_value(OWNER, row.calc[1], OATH, 1), 3);
        let pet = summon(ctx, 373, 103);
        set_life(ctx, OWNER, 200 << 8);
        set_life(ctx, pet, 100 << 8);
        ctx.um(OWNER).set(crate::monster::defense::stat::FIRERESIST, 50);
        for (points, bonus, percent) in [(1, 0, 3), (19, 1, 25)] {
            ctx.st.combat.set_player_skill(OWNER, OATH, points);
            skill_cast::apply_passive_skills(ctx.st, OWNER);
            // The event reads the current effective rank even between passive refreshes.
            ctx.um(OWNER).set(cstat::ITEM_ALLSKILLS, bonus);
            let before = ctx.u(pet).stat(stat::HITPOINTS);
            let mut hit = Damage { fire: 100 << 8, result_flags: 1, ..Damage::default() };
            ctx.apply_damage_to_unit(ENEMY, OWNER, &mut hit, true);
            let share = (50 << 8) * percent / 100;
            assert_eq!(hit.fire, 50 << 8);
            assert_eq!(hit.dmg_total, (50 << 8) - share);
            assert_eq!(ctx.u(pet).stat(stat::HITPOINTS), before - share);
        }
    });
}

// Use a two-pet limit and a fixed 25% share to check the split independently of installed data.
const ATTACKER: UnitId = 2;
const PET: UnitId = 3;
const LIFE: i32 = 100 << 8;

fn roster() -> Area {
    let mut area = kill_award_area();
    let pets = [0, 1, 2].map(|i| SpawnSpec {
        guid: 100 + i, x: 100 + 3 * i as i32, y: 105, seed: (i, 42), room: 1, class: None, creation_level: None,
    });
    area.add_spawns(&Game::default(), &pets, 2);
    area.st.rules.native_d2r = true;
    area.st.rules.states.flags.resize(196, 0);
    let mut rows = vec![SkillRow::default(); skill_bind::BIND as usize + 1];
    let bind = &mut rows[skill_bind::BIND as usize];
    bind.native = true;
    bind.pettype = 2;
    let row = &mut rows[OATH as usize];
    row.native = true;
    row.srvstfunc = 66;
    row.passivestate = 195;
    row.passivestat = [-1; 14];
    row.pettype = 1;
    row.auraevent[0] = 16;
    row.auraeventfunc[0] = 35;
    row.calc[..2].copy_from_slice(&[1, 4]);
    area.st.combat.rules = Some(CombatRules {
        skills: rows.into(), skill_code: vec![0, 7, 25, 0, 7, 2, 0].into(), ..Default::default()
    });
    area.with_ctx(|ctx| {
        ctx.um(OWNER).class_id = 7;
        ctx.um(OWNER).class = 7;
        set_life(ctx, OWNER, LIFE);
        ctx.st.combat.set_player_skill(OWNER, OATH, 1);
        skill_cast::apply_passive_skills(ctx.st, OWNER);
        let mut list = summon::PetList { max: 3, pets: Vec::new() };
        for (id, class) in (PET..).zip(742..=744) {
            ctx.um(id).class_id = class;
            list.pets.push(ctx.u(id).guid);
            ctx.assign_minion_owner(id, Some(OWNER), false, false);
            set_life(ctx, id, LIFE);
        }
        ctx.st.combat.summon.pets.insert(OWNER, vec![Default::default(), list]);
    });
    area
}

fn resolved(ctx: &mut Ctx<'_>, amount: i32, flags: u16) -> i32 {
    let mut hit = Damage { phys: amount, result_flags: flags, ..Damage::default() };
    ctx.apply_damage_to_unit(ATTACKER, OWNER, &mut hit, true);
    hit.dmg_total
}

#[test]
fn blood_oath_splits_once_and_retires_a_lethal_recipient() {
    roster().with_ctx(|ctx| {
        assert_eq!(resolved(ctx, 1028, 1), 771);
        assert_eq!(ctx.u(OWNER).stat(stat::HITPOINTS), LIFE - 771);
        assert_eq!(ctx.u(PET).stat(stat::HITPOINTS), LIFE - 128);
        assert_eq!(ctx.u(PET + 1).stat(stat::HITPOINTS), LIFE - 128);
        assert_eq!(ctx.u(PET + 2).stat(stat::HITPOINTS), LIFE);
        set_life(ctx, PET, 1 << 8);
        assert_eq!(resolved(ctx, 16 << 8, 1), 12 << 8);
        assert!(ctx.mode_zero_death(PET));
        assert!(!ctx.st.combat.summon.pets[&OWNER][1].pets.contains(&ctx.u(PET).guid));
        assert_eq!(resolved(ctx, 8 << 8, 1), 6 << 8);
        assert_eq!(ctx.u(PET + 2).stat(stat::HITPOINTS), LIFE - (1 << 8));
    });
}

#[test]
fn blood_oath_shares_the_pool_with_bound_monsters_after_summons() {
    roster().with_ctx(|ctx| {
        let bound = PET + 2;
        ctx.um(bound).class_id = 20;
        let lists = ctx.st.combat.summon.pets.get_mut(&OWNER).unwrap();
        let guid = lists[1].pets.pop().unwrap();
        lists.push(summon::PetList { max: 1, pets: vec![guid] });
        assert_eq!(resolved(ctx, 400, 1), 300);
        assert_eq!(ctx.u(bound).stat(stat::HITPOINTS), LIFE);
        ctx.um(PET).mode = mode::DEAD;
        assert_eq!(resolved(ctx, 400, 1), 300);
        assert_eq!(ctx.u(PET + 1).stat(stat::HITPOINTS), LIFE - 100);
        assert_eq!(ctx.u(bound).stat(stat::HITPOINTS), LIFE - 50);
        ctx.um(PET + 1).mode = mode::DEAD;
        assert_eq!(resolved(ctx, 400, 1), 300);
        assert_eq!(ctx.u(bound).stat(stat::HITPOINTS), LIFE - 150);
    });
}

#[test]
fn blood_oath_runs_once_at_reduction_even_for_suppressed_hit_events() {
    roster().with_ctx(|ctx| {
        let mut hit = Damage { phys: 400, result_flags: 0x21, hit_class: 0x8d, ..Damage::default() };
        crate::monster::defense::apply_defensive_reduction(ctx, ATTACKER, OWNER, &mut hit);
        assert_eq!(hit.dmg_total, 300);
        assert_eq!(ctx.u(PET).stat(stat::HITPOINTS), LIFE - 50);
        assert_eq!(ctx.u(PET).last_hit_class, 0x8d);
        ctx.apply_damage_to_unit(ATTACKER, OWNER, &mut hit, false);
        assert_eq!(ctx.u(OWNER).stat(stat::HITPOINTS), LIFE - 300);
        assert_eq!(ctx.u(PET).stat(stat::HITPOINTS), LIFE - 50);
        assert_eq!(resolved(ctx, 4, 0), 3);
        assert_eq!(ctx.u(PET).stat(stat::HITPOINTS), LIFE - 50);
    });
}

#[test]
fn blood_oath_requires_native_passive_and_live_owned_demons() {
    roster().with_ctx(|ctx| {
        ctx.st.rules.native_d2r = false;
        assert_eq!(resolved(ctx, 400, 1), 400);
        ctx.st.rules.native_d2r = true;
        let mut forced = Damage { dmg_total: 400, result_flags: 1, hit_flags: 0x1000, ..Damage::default() };
        ctx.apply_damage_to_unit(PET, OWNER, &mut forced, false);
        assert_eq!(forced.dmg_total, 400);
        ctx.st.combat.set_player_skill(OWNER, OATH, 0);
        skill_cast::apply_passive_skills(ctx.st, OWNER);
        assert_eq!(resolved(ctx, 400, 1), 400);
        ctx.st.combat.set_player_skill(OWNER, OATH, 1);
        skill_cast::apply_passive_skills(ctx.st, OWNER);
        ctx.assign_minion_owner(PET, Some(1), false, false);
        ctx.um(PET + 1).mode = mode::DEAD;
        ctx.um(PET + 2).room = None;
        assert_eq!(resolved(ctx, 400, 1), 400);
        ctx.um(PET + 2).room = Some(1);
        ctx.um(PET + 2).class_id = 5;
        assert_eq!(resolved(ctx, 400, 1), 400);
        ctx.um(PET + 2).class_id = 744;
        assert_eq!(resolved(ctx, 400, 1), 300);
        assert_eq!(ctx.u(PET).stat(stat::HITPOINTS), LIFE);
        assert_eq!(ctx.u(PET + 1).stat(stat::HITPOINTS), LIFE);
        assert_eq!(ctx.u(PET + 2).stat(stat::HITPOINTS), LIFE - 100);
    });
}
