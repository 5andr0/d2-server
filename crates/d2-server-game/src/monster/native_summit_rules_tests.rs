use super::*;
use crate::live_handoff::LiveGame;

#[test]
fn prevent_heal_uses_class_ids_only_in_legacy_games() {
    let spawn = SpawnSpec { guid: 1, x: 100, y: 100, seed: (1, 2), room: 0, class: None, creation_level: None };
    for (class, exempt) in [(703, false), (704, true), (709, true), (710, false), (745, false)] {
        let mut rules = crate::monster::live_tests::fixture_rules();
        rules.class.id = class;
        // A conflicting flag makes both directions of the edition switch observable.
        rules.class.no_prevent_monster_heal = !exempt;
        let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
        assert_eq!(area.with_ctx(|ctx| ctx.prevent_heal_exempt(0)), exempt);
        area.st.rules.native_d2r = true;
        assert_eq!(area.with_ctx(|ctx| ctx.prevent_heal_exempt(0)), !exempt);
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn installed_summit_rules_and_calculations() {
    let mut paths = Vec::new();
    for key in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        if let Some(value) = env::var_os(key) {
            paths.extend(env::split_paths(&value).filter(|path| !path.as_os_str().is_empty()));
        }
    }
    assert!(!paths.is_empty(), "set a native D2R data path");
    for path in paths {
        eprintln!("{}", path.display());
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut source, 2).unwrap();
        check_skills_and_missiles(&combat);
        let mut area = summit_area(combat);
        check_monsters(&area);
        area.with_ctx(check_calculations);
        area.with_ctx(check_prevent_heal);
    }
}

fn summit_area(combat: CombatRules) -> Area {
    let hell = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
    let rules = combat.summon.classes.as_ref().unwrap().rules(745, hell).unwrap();
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut area = Area::new(rules, &game, &[archer_spec()], &[]);
    area.st.combat.rules = Some(combat);
    let spawns = [745, 746, 747, 748, 749, 750].map(|class| {
        assert!(area.with_ctx(|ctx| ctx.ensure_class(class)), "summon class {class}");
        SpawnSpec {
            guid: class as u32, x: 105 + (class - 745) * 4, y: 100, seed: (1, 2),
            room: 0, class: Some(class), creation_level: None,
        }
    });
    area.add_spawns(&game, &spawns, 1);
    area
}

fn check_monsters(area: &Area) {
    let stats = &area.st.rules.states.stats;
    assert_eq!((stats[210].bits, stats[211].bits), (8, 8));
    let skills: [&[i16]; 6] = [
        &[410, 167, 413, 52, 415, 423, 412],
        &[138, 167, 409, 414, 415, 424, 426],
        &[407, 167, 408, 59, 415, 425, 406, 427],
        &[151], &[], &[215, 126],
    ];
    let attacks = [b"0DA1HTH", b"0FA1HTH", b"0EA1HTH", b"0AA11HS", b"0AA11HS", b"0AA12HS"];
    for (i, slots) in skills.into_iter().enumerate() {
        let unit = (i + 1) as UnitId;
        let rules = area.st.class_rules(unit);
        let (class, ai) = (&rules.class, &rules.ai);
        assert!(rules.native_d2r && class.cannot_herald);
        assert_eq!(class.no_prevent_monster_heal, i < 3);
        assert_eq!((class.id, ai.ai), (745 + i as i32, 149 + i as i16));
        assert_eq!(class.skills, ai.skills);
        assert_eq!(&ai.skills[..slots.len()], slots);
        assert!(ai.skills[slots.len()..].iter().all(|&id| id == -1));
        for (slot, &skill) in slots.iter().enumerate() {
            let skill = i32::from(skill);
            assert_eq!(area.st.combat.skill_levels[&unit][&skill], i32::from(ai.sk_lvl[slot]) + 7);
            assert_eq!(area.st.combat.monskill.modes[&(unit, skill)], u32::from(ai.sk_mode[slot]));
        }
        let attack = &rules.monster_anims[mode::ATTACK1 as usize];
        assert_eq!(&attack.name[..7], attacks[i]);
        assert_eq!(attack.frames, [16, 16, 19, 17, 17, 16][i]);
        if i < 3 {
            assert_eq!((class.spawn, class.spawn_x, class.spawn_y, class.spawn_mode), (748 + i as i16, 0, 2, 1));
            assert_eq!((ai.sk_mode[1], ai.sk_seq[1], ai.sk_lvl[1]), (14, 45, 30));
            assert_eq!(ai.sk_lvl[6], [50, 40, 40][i]);
            assert_eq!((ai.aip[5], ai.aip[6]), ([5; 3], [66, 33, 75]));
            let cast = &rules.monster_anims[mode::CAST as usize];
            assert_eq!((cast.frames, cast.flags[9]), (14, 1));
        }
    }
    let st = &area.st;
    assert_eq!(st.class_rules(1).ai.sk_seq[0], 47);
    assert_eq!(st.class_rules(3).ai.sk_seq[0], 51);
    assert_eq!(st.class_rules(4).ai.sk_seq[0], 47);
    assert_eq!(&st.class_rules(2).class.missiles[..2], &[731, 525]);
    assert_eq!(st.class_rules(5).class.missiles[0], 525);
    let throw = &st.class_rules(2).monster_anims[mode::ATTACK1 as usize];
    assert_eq!((throw.flags[8], throw.flags[12]), (2, 2));
}

fn check_skills_and_missiles(rules: &CombatRules) {
    assert_eq!(rules.monskill.bonus, [0, 3, 7]);
    for (id, frames) in [(45usize, 33), (47, 8), (51, 17)] {
        assert_eq!(rules.monskill.seqs[id].unwrap().rows.len(), frames);
    }
    let skills = &rules.skills;
    assert_eq!((skills[167].srvstfunc, skills[167].srvdofunc), (49, 91));
    assert_eq!((skills[151].srvstopfunc, skills[410].srvstopfunc), (1, 1));
    let functions = [28, 170, 25, 25, 168, 109, 118, 123, 29, 169, 2, 9, 2, 164, 65, 0, 0, 66, 66, 66, 171, 2];
    for (id, function) in (406usize..=427).zip(functions) {
        let row = &skills[id];
        assert!(row.native);
        assert_eq!(row.srvdofunc, function, "skill {id}");
        let allowed = matches!(id, 406 | 408 | 409 | 412 | 413 | 416 | 421 | 422 | 426);
        assert_eq!(row.item_effect, i16::from(allowed), "skill {id}");
    }
    for (skill, missile) in [(406usize, 725), (407, 685), (412, 732), (413, 479), (414, 741)] {
        assert_eq!(skills[skill].srvmissile[1], missile);
    }
    assert_eq!(skills[426].srvmissile[1..], [735; 3]);
    assert_eq!((skills[421].srvmissile[0], skills[422].srvmissile[0]), (733, 734));
    assert_eq!((skills[408].aurastate, skills[409].aurastate), (223, 222));
    for (id, state, resist) in [(423usize, 224, 39), (424, 225, 41), (425, 226, 43)] {
        let row = &skills[id];
        assert_eq!((row.aurastate, row.auratargetstate, row.aurastat[0]), (state, state, resist));
    }
    let axe = &rules.missiles[731];
    assert_eq!((axe.srv_hit_func, axe.hit_par1, axe.hit_par2, axe.hit_sub_missile[0]), (60, 5, 3, 56));
    assert_eq!(rules.missiles[725].sub_missile[0], 726);
    for (id, skill, range) in [
        (726, 406, 84), (727, 406, 84), (732, 412, 50), (733, 421, 50),
        (734, 422, 50), (735, 426, 98), (741, 414, 9),
    ] {
        assert_eq!(rules.missiles[id].skill, skill);
        assert_eq!(rules.missile_base_range(id), Some(range));
    }
}

fn check_calculations(ctx: &mut Ctx<'_>) {
    let (talic, madawc, korlic) = (1, 2, 3);
    let spin = ctx.skill_row(410);
    let leap = ctx.skill_row(407);
    let heal = ctx.skill_row(415);
    // Vary the two stats independently so an alias between them cannot pass.
    for (step, defeated, twister, volcano, fissure, percent) in [
        (0, 0, 0, 0, 0, 100), (1, 0, 412, 0, 406, 100),
        (2, 1, 412, 413, 406, 75), (2, 2, 412, 413, 406, 100),
    ] {
        ctx.um(talic).set(210, step);
        ctx.um(talic).set(211, defeated);
        ctx.um(korlic).set(210, step);
        let values = [1, 2, 3, 4, 5, 6].map(|k| ctx.skill_calc_value(talic, spin.calc[k], 410, 8));
        assert_eq!(values, [20, if step > 0 { 100 } else { 0 }, 30, if step == 2 { 100 } else { 0 }, twister, volcano]);
        assert_eq!(ctx.skill_calc_value(korlic, leap.calc[4], 407, 37), fissure);
        assert_eq!(ctx.skill_calc_value(korlic, leap.calc[5], 407, 37), 20);
        assert_eq!(ctx.skill_calc_value(talic, heal.calc[0], 415, 8), percent);
    }
    let disk = ctx.skill_row(426);
    assert_eq!(ctx.skill_calc_value(madawc, disk.calc[0], 426, 47), 32);
    for (caster, skill) in [(talic, 423), (madawc, 424), (korlic, 425)] {
        let pierce = ctx.skill_row(skill);
        assert_eq!(ctx.skill_calc_value(caster, pierce.aurarangecalc, skill, 27), 20);
        assert_eq!(ctx.skill_calc_value(caster, pierce.aurastatcalc[0], skill, 27), -100);
    }
}

fn check_prevent_heal(ctx: &mut Ctx<'_>) {
    ctx.um(0).set(hit::stat::ITEM_PREVENTHEAL, 1);
    for target in 1..=6 {
        ctx.um(0).seed = Seed::from_words(0, 1);
        assert!(hit::roll_attack_hit(ctx, 0, target, 0, false));
        assert_eq!(ctx.u(target).state(hit::STATE_PREVENTHEAL), target > 3, "class {}", ctx.u(target).class_id);
    }
}
