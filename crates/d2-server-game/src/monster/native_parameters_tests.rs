use super::*;
use super::skills::SkillUnit;

fn field(rules: CombatRules) -> Area {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut fixture = crate::monster::live_tests::fixture_rules();
    fixture.states.flags.resize(186, 0);
    let mut area = Area::new(fixture, &game, &[archer_spec()], &[]);
    area.st.combat.rules = Some(rules);
    area
}

fn records(count: i32, stride: usize) -> Vec<u8> {
    let mut bytes = vec![0; 4 + count as usize * stride];
    bytes[..4].copy_from_slice(&count.to_le_bytes());
    bytes
}

#[test]
fn native_parameters_follow_companion_rows_and_preserve_full_missile_offsets() {
    let mut classes = records(1, ctables::CHARSTATS_STRIDE);
    classes[4 + 0x3b] = 12;
    let mut skills = records(2, ctables::SKILLS_STRIDE);
    let mut ext = records(2, 0x90);
    ext[4 + 0x90 + 0x80..4 + 0x90 + 0x82].copy_from_slice(&1i16.to_le_bytes());
    let mut missiles = records(1, ctables::MISSILES_STRIDE);
    let skill = &mut skills[4 + ctables::SKILLS_STRIDE..];
    skill[0x190..0x194].copy_from_slice(&21i32.to_le_bytes());
    skill[0xb8..0xbc].copy_from_slice(&45i32.to_le_bytes());
    for (i, slot) in ext[4 + 0x90..][..0x48].chunks_exact_mut(4).enumerate() {
        slot.copy_from_slice(&(i as i32 - 6).to_le_bytes());
    }
    missiles[4 + 0x96..4 + 0x9a].copy_from_slice(&0x12345i32.to_le_bytes());
    missiles[4 + 0x190..4 + 0x194].copy_from_slice(&0i32.to_le_bytes());
    let items = ItemTables::synthetic(vec![], vec![], vec![]);
    let mut rules = CombatRules {
        classes: ctables::class_levels(&classes, crate::player_classes::PlayerClasses::RotW).unwrap(),
        skills: ctables::skill_rows(&skills, &items).unwrap().into(),
        missiles: ctables::missile_rows(&missiles).unwrap(),
        ..Default::default()
    };
    assert_eq!((rules.missiles[0].range, rules.missiles[0].lev_range), (0x2345, 1));
    assert_eq!(rules.skills[1].global_delay, -1);
    assert_eq!(rules.skills[1].srvstopfunc, 0);
    assert_eq!(rules.skills[1].calc[4..], [-1; 6]);
    assert!(ctables::load_native_parameters(&mut rules, &classes, &skills, &records(1, 0x90), &missiles).is_err());
    ctables::load_native_parameters(&mut rules, &classes, &skills, &ext, &missiles).unwrap();
    assert_eq!(rules.classes[0].minimum_casting_delay, 12);
    let row = rules.skills[1];
    assert!(row.native);
    assert_eq!((rules.skills[0].srvstopfunc, row.srvstopfunc), (0, 1));
    assert_eq!((row.delay, row.global_delay), (21, 45));
    assert_eq!(rules.skills[0].param[8..], [0; 12]);
    assert_eq!(row.param[8..], [-6, -5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5]);
    assert_eq!(row.calc[4..], [6, 7, 8, 9, 10, 11]);
    let missile = rules.missiles[0];
    assert_eq!((missile.range, missile.lev_range), (0, 0));
    assert_eq!((missile.range_calc, missile.radius_calc), (Some(0x12345), Some(0)));
}

#[test]
fn native_parameters_dispatch_extended_pairs_calcs_and_live_stats() {
    let mut row = SkillRow { native: true, ..Default::default() };
    row.param[8..].copy_from_slice(&[1, 101, 2, 102, 3, 103, 4, 104, 5, 105, 6, 106]);
    row.calc[4..].copy_from_slice(&[0, 3, 6, 9, 12, 15]);
    let mut code = Vec::new();
    for p in [0x50, 0x52, 0x69, 0x6b, 0x6d, 0x6f] {
        code.extend([4, p, 0]);
    }
    for stat in [358i16, 359, 367, 368] {
        let [lo, hi] = stat.to_le_bytes();
        code.extend([8, lo, hi, 7, 0, 1, 5, 0]);
    }
    let mut area = field(CombatRules { skills: vec![row].into(), skill_code: code.into(), ..Default::default() });
    for id in [358, 359, 367, 368] {
        area.st.units[0].set(id, id as i32 + 1);
    }
    area.with_ctx(|ctx| ctx.skill_calc(0, |calc| {
        for (i, (ln, dm, clc)) in [(0x54, 0x55, 0x58), (0x56, 0x57, 0x59), (0x71, 0x75, 0x65),
            (0x72, 0x76, 0x66), (0x73, 0x77, 0x67), (0x74, 0x78, 0x68)].into_iter().enumerate()
        {
            let base = i as i32 + 1;
            assert_eq!(calc.param(clc, 0, 6), base);
            assert_eq!(calc.param(ln, 0, 6), base + 5 * (base + 100));
            assert_eq!(calc.param(dm, 0, 6), base + 55);
            assert_eq!(calc.param(ln, 0, 0), 0);
        }
        assert_eq!(calc.param(0x70, 0, 6), 106);
        assert_eq!([18, 26, 34, 42].map(|off| calc.calc(off, 0, 1)), [359, 360, 368, 0]);
    }));
    std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[0].native = false;
    area.with_ctx(|ctx| ctx.skill_calc(0, |calc| {
        assert_eq!(calc.param(0x50, 0, 1), 0);
        assert_eq!([18, 26].map(|off| calc.calc(off, 0, 1)), [359, 0]);
    }));
}

#[test]
fn native_parameters_masteries_and_passive_formulas_read_the_casting_unit() {
    let row = SkillRow {
        native: true, etype: 1, hit_shift: 8, min_dam: 4, max_dam: 10, dmg_sym_per_calc: -1,
        passivestat: std::array::from_fn(|k| [166, 206, 203].get(k).copied().unwrap_or(-1)), passivecalc: std::array::from_fn(|k| [0, 3, 6].get(k).copied().unwrap_or(-1)),
        descmissile: [None, None, Some(0)], ..Default::default()
    };
    let mut rules = CombatRules {
        skills: vec![row].into(),
        skill_code: vec![7, 7, 0, 7, 11, 0, 7, 253, 0, 4, 0x10, 0].into(),
        missiles: vec![MissileRow { etype: 1, hit_shift: 8, emin: 6, emax: 10, e_dmg_sym_per_calc: -1, ..Default::default() }],
        ..Default::default()
    };
    rules.summon.native_passives.push([(-1, -1); 9]);
    rules.summon.native_passives[0][8] = (367, 9);
    let mut area = field(rules);
    area.st.units[0].set(cstat::PASSIVE_FIRE_MASTERY, 50);
    area.st.units[0].set(363, 9);
    area.with_ctx(|ctx| ctx.skill_calc(0, |calc| {
        assert_eq!([0x49, 0x4a, 0x4b, 0x4c].map(|p| calc.param(p, 0, 3)), [4, 10, 1024, 2560]);
        assert_eq!([0x4d, 0x4e, 0x4f, 0x63].map(|p| calc.param(p, 0, 3)), [50, 7, 11, -3]);
        assert_eq!([0x5a, 0x62, 0x64].map(|p| calc.param(p, 0, 3)), [0, 3, 9]);
        assert_eq!([0x7d, 0x7e].map(|p| calc.param(p, 0, 3)), [9, 15]);
    }));
}

#[test]
fn native_parameters_independent_cooldowns_and_shared_delay() {
    let row = SkillRow { flags: 0x400, native: true, delay: 0, global_delay: -1, srvmissile: [-1; 4], ..Default::default() };
    let other = SkillRow { delay: 3, ..row };
    let shared = SkillRow { delay: -1, global_delay: 0, ..row };
    let mut area = field(CombatRules {
        classes: vec![ClassLevel { minimum_casting_delay: 12, ..Default::default() }],
        skills: vec![row, other, shared, shared].into(),
        skill_code: vec![7, 5, 0, 7, 20, 0].into(),
        ..Default::default()
    });
    area.st.frame = 100;
    area.with_ctx(|ctx| {
        ctx.spawn_missile_function_at(0, 0, 1);
        assert_eq!(ctx.u(0).stat(layer(0, STAT_SKILL_COOLDOWN)), 112);
        assert_eq!(ctx.can_use_skill(0, 0), can_use::CANUSE_DELAY);
        assert_eq!(ctx.can_use_skill(0, 1), can_use::CANUSE_OK);
        ctx.spawn_missile_function_at(0, 1, 1);
        ctx.st.frame = 112;
        ctx.remove_stat_lists_after_timeout(0);
        assert!(ctx.u(0).state(STATE_COOLDOWN));
        assert_eq!(ctx.can_use_skill(0, 0), can_use::CANUSE_OK);
        assert_eq!(ctx.can_use_skill(0, 1), can_use::CANUSE_DELAY);
        ctx.st.frame = 120;
        ctx.remove_stat_lists_after_timeout(0);
        assert!(!ctx.u(0).state(STATE_COOLDOWN));
        ctx.spawn_missile_function_at(0, 2, 1);
        assert_eq!(ctx.can_use_skill(0, 3), can_use::CANUSE_DELAY);
        let states = &ctx.u(0).states;
        assert_eq!(states.lists[states.by_state(STATE_SKILLDELAY).unwrap()].timeout, 132);
    });
}

#[test]
fn native_parameters_missile_uses_cast_level_owner_synergy_and_frame_override() {
    let skill = SkillRow { native: true, auralencalc: 0, dmg_sym_per_calc: -1, e_dmg_sym_per_calc: -1, e_len_sym_per_calc: -1, ..Default::default() };
    let row = MissileRow {
        native: true, skill: 0, range_calc: Some(0), radius_calc: Some(7), sub_loop: true, sub_start: 2, sub_stop: 5,
        activate: 3, dmg_sym_per_calc: -1, e_dmg_sym_per_calc: -1, ..Default::default()
    };
    let mut area = field(CombatRules {
        skills: vec![skill; 2].into(),
        skill_code: vec![4, 0x10, 7, 5, 18, 0].into(),
        missiles: vec![row],
        // Range reads the linked skill duration. Radius reads another skill's level.
        miss_code: vec![7, 0, 7, 0x36, 1, 3, 0, 7, 1, 7, 0x10, 1, 3, 0, 9, 0, 0, 1, 0, 0].into(),
        ..Default::default()
    });
    area.st.combat.skill_levels.entry(0).or_default().insert(1, 2);
    let mut args = skill_sor::missile_args(0, 0, 7, None, (105, 100));
    args.sub_loop = Some(2);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    let f = &area.st.combat.flights[&guid];
    assert_eq!((f.total, f.remaining, f.activation, f.radius), (41, 41, 38, 2));
    area.with_ctx(|ctx| ctx.skill_calc(0, |calc| {
        assert_eq!(calc.unit.missile_special_param(0, 0x1c, 7), 35);
        assert_eq!(calc.unit.missile_special_param(0, 0x2d, 7), 2);
    }));
    args.frames = Some(8);
    area.st.combat.rules.as_mut().unwrap().missiles[0].radius_calc = Some(14);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    let f = &area.st.combat.flights[&guid];
    assert_eq!((f.remaining, f.radius), (8, 0x7fff));
}

#[test]
#[ignore = "requires native D2R data via D2_SERVER_TEST_DATA_D2R"]
fn native_parameters_installed_missile_expressions() {
    let paths = env::var_os("D2_SERVER_TEST_DATA_D2R").unwrap();
    for root in env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
        eprintln!("{}", root.display());
        check_missile_expressions(&root);
    }
}

fn check_missile_expressions(root: &std::path::Path) {
    let mut source = crate::data_source::DataSource::open_native_d2r(root).unwrap();
    let mut read = |name| source.read_gameplay(name).unwrap().unwrap().bytes;
    let classes = read(CHARSTATS_MEMBER);
    let skills = read(SKILLS_MEMBER);
    let missiles = read(MISSILES_MEMBER);
    let extra = read(r"data\global\excel\skills_ext.bin");
    let items = ItemTables::synthetic(vec![], vec![], vec![]);
    let mut rules = CombatRules {
        classes: ctables::class_levels(&classes, crate::player_classes::PlayerClasses::RotW).unwrap(),
        skills: ctables::skill_rows(&skills, &items).unwrap().into(),
        missiles: ctables::missile_rows(&missiles).unwrap(),
        skill_code: read(SKILLSCODE_MEMBER).into(),
        miss_code: read(MISSCODE_MEMBER).into(),
        ..Default::default()
    };
    ctables::load_native_parameters(&mut rules, &classes, &skills, &extra, &missiles).unwrap();
    let mut area = field(rules);
    area.with_ctx(|ctx| ctx.skill_calc(0, |calc| {
        let unit = &mut *calc.unit;
        // The chain maker limits its count, the chains use the cast's aura length,
        // and Apocalypse takes its radius from the cast's aura range.
        assert_eq!([1, 8, 24].map(|level| unit.missile_special_param(711, 0x2b, level)), [5, 7, 10]);
        assert_eq!(unit.missile_special_param(712, 0x1c, 7), 125);
        assert_eq!(unit.missile_special_param(712, 0x2d, 7), 2);
        assert_eq!([9, 10, 20].map(|level| unit.missile_special_param(722, 0x2d, level)), [13, 15, 17]);
    }));
}
