use super::*;
use crate::monster::live_tests::kill_award_area;
use combat::cstat as s;

fn elemental_area() -> Area {
    let mut area = kill_award_area();
    let class = &mut area.st.rules.class;
    class.el_mode = [mode::ATTACK1 as u8; 3];
    class.el_pct = [[100; 3]; 3];
    class.el1_min = [17; 3];
    class.el1_max = [33; 3];
    class.el1_dur = [49; 3];
    area
}

#[test]
fn transition_rolls_in_slot_order_and_get_hit_retains_the_list() {
    let mut area = elemental_area();
    let class = &mut area.st.rules.class;
    class.el_type = [10, 1, 4];
    class.el_pct = [[6; 3], [55; 3], [100; 3]];
    class.el1_dur = [0; 3];
    area.with_ctx(|ctx| {
        let change = |mode| ModeChange { mode, target: None, x: 0, y: 0, path_type: None };
        let mut ai = ctx.um(2).ai.take().unwrap();
        ai.seed = Seed::from_words(0, 5);
        let mut expected = ai.seed.clone();
        assert_eq!(expected.draw_below(100), 5);
        assert_eq!(expected.draw_below(5), 3); // cold, with the random 25-frame default
        assert_eq!(expected.draw_below(100), 55); // equality misses
        AiHost::transition(ctx, &mut ai, change(mode::ATTACK1), false);
        assert_eq!(ai.seed, expected);
        assert_eq!(ctx.u(2).seed, expected);
        let list = ctx.u(2).combat.clone();
        assert_eq!(list.get(&s::COLDMINDAM), Some(&17));
        assert_eq!(list.get(&s::COLDMAXDAM), Some(&33));
        // The third slot replaces the first and removes its zeroed duration.
        assert!(!list.contains_key(&s::COLDLENGTH));
        assert!(!list.contains_key(&s::FIREMINDAM));
        AiHost::transition(ctx, &mut ai, change(mode::GET_HIT), false);
        assert_eq!(ctx.u(2).combat, list);
        AiHost::transition(ctx, &mut ai, change(mode::NEUTRAL), false);
        assert_eq!(ctx.u(2).stat(s::COLDMINDAM), 0);
        assert_eq!(ai.seed, expected);
    });
}

#[test]
fn combat_list_replaces_only_its_own_damage_and_feeds_the_attack_roll() {
    let mut area = elemental_area();
    area.st.rules.class.el_type = [2, 2, 5];
    area.with_ctx(|ctx| {
        let u = ctx.um(2);
        u.set(s::LIGHTMINDAM, 2);
        u.item_stats.insert(s::LIGHTMINDAM << 16, 3);
        let mut list = StatList::new(0, 0, UNIT_MONSTER, u.guid);
        list.set_stat(s::LIGHTMINDAM, 4, 0);
        u.states.attach(list);
        let seed = u.seed.clone();
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(ctx.u(2).seed, seed);
        assert_eq!(ctx.u(2).stat(s::LIGHTMINDAM), 26);
        let mut damage = Damage::default();
        damage::calculate_offensive_damage(ctx, 2, 0, &mut damage, 0, 0x80);
        assert!((26 * 256..33 * 256).contains(&damage.ltng));
        assert!((170..330).contains(&damage.pois));
        assert_eq!(damage.pois_len, 98);
        ctx.recalculate_combat_stats(2, mode::ATTACK2);
        assert_eq!(ctx.u(2).stat(s::LIGHTMINDAM), 9);
        assert_eq!(ctx.u(2).stat(s::POISONLENGTH), 0);
    });
}

#[test]
fn expansion_scales_bounds_and_duration_before_conversion_and_random_fallback() {
    let mut area = elemental_area();
    area.st.rules.difficulty = 1;
    area.st.rules.class.el_type = [5, 11, 9];
    area.with_ctx(|ctx| {
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        let u = ctx.u(2);
        assert_eq!((u.stat(s::POISONMINDAM), u.stat(s::POISONMAXDAM), u.stat(s::POISONLENGTH)), (180, 350, 104));
        assert_eq!((u.stat(s::BURNINGMIN), u.stat(s::BURNINGMAX), u.stat(s::FIRELENGTH)), (18, 35, 52));
        assert_eq!(u.stat(s::STUNLENGTH), 52);
        ctx.st.rules.class.el_type = [10, 0, 0];
        ctx.st.rules.class.el1_dur[1] = 0;
        ctx.um(2).seed = Seed::from_words(0, 3);
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(ctx.u(2).stat(s::COLDLENGTH), 25);
        assert!(quest_hooks::set_alignment(ctx.st, 2, 2, false));
        ctx.st.rules.class.el_type = [1, 3, 12];
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!((ctx.u(2).stat(s::FIREMINDAM), ctx.u(2).stat(s::MAGICMAXDAM)), (17, 33));
        assert!(quest_hooks::set_alignment(ctx.st, 2, 0, false));
        ctx.st.rules.class.el_type = [6, 7, 8];
        ctx.st.rules.expansion = false;
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        let u = ctx.u(2);
        assert_eq!((u.stat(s::LIFEDRAINMINDAM), u.stat(s::MANADRAINMAXDAM), u.stat(s::STAMDRAINMINDAM)), (17, 33, 17));
    });
}

#[test]
fn disabled_slots_skip_draws_and_unscaled_bounds_go_to_skill_one() {
    let mut area = elemental_area();
    let rules = &mut area.st.rules;
    rules.class.flags[0] |= 1 << 2;
    rules.class.el_mode[0] = 0;
    rules.class.el_pct = [[50; 3], [0; 3], [101; 3]];
    rules.class.el_type = [10, 10, 4];
    let scaled = level_scaled(rules, true, 1, 0x42);
    assert_eq!((scaled.s1, scaled.el, scaled.el_dur), ((17, 33), (0, 0), 49));
    area.with_ctx(|ctx| {
        let seed = ctx.u(2).seed.clone();
        ctx.recalculate_combat_stats(2, 0);
        ctx.recalculate_combat_stats(2, mode::ATTACK1);
        assert_eq!(ctx.u(2).seed, seed);
        assert_eq!(ctx.u(2).stat(s::COLDLENGTH), 49);
        assert!(!ctx.u(2).combat.contains_key(&s::COLDMINDAM));
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_elemental_modes_use_each_trigger_with_first_slot_values() {
    use crate::monster::monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER};
    use crate::monster::tables::{ANIMDATA_MEMBER, AnimData, MONLVL_MEMBER, MonClassTable, MonLvlTable};

    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
    let anim = AnimData::parse(&read(ANIMDATA_MEMBER)).unwrap();
    let classes = MonClassTable::parse(&read(MONSTATS_MEMBER), &read(MONSTATS2_MEMBER), &anim).unwrap();
    let levels = MonLvlTable::parse(&read(MONLVL_MEMBER)).unwrap();
    let mut area = kill_award_area();
    area.st.rules.monlvl = (0..levels.len()).map(|i| *levels.row(i).unwrap()).collect();
    area.with_ctx(|ctx| {
        ctx.um(2).set(stat::MONSTER_PLAYERCOUNT, 1);
        for (class, difficulty, level, anim, high, draws, lightning, poison, cold) in [
            (10, 1, 43, mode::ATTACK1, 1, 1, (50, 64), (0, 0), (0, 0, 0)),
            (118, 0, 21, mode::CAST, 1, 0, (1, 8), (0, 0), (0, 0, 0)),
            (446, 0, 40, mode::ATTACK2, 1, 1, (0, 0), (0, 0), (8, 12, 50)),
            // Scarab2: rolls (7, 3), (1, 85) and (60, 0) exercise independent chances.
            (92, 1, 45, mode::ATTACK1, 7, 2, (5, 11), (50, 110), (0, 0, 0)),
            (92, 1, 45, mode::ATTACK1, 1, 2, (5, 11), (0, 0), (0, 0, 0)),
            (92, 1, 45, mode::ATTACK1, 60, 2, (0, 0), (50, 110), (0, 0, 0)),
            (292, 0, 1, mode::ATTACK1, 1, 1, (0, 0), (0, 0), (0, 0, 0)),
        ] {
            ctx.st.rules.class = classes.class(class).unwrap().clone();
            ctx.st.rules.difficulty = difficulty;
            let u = ctx.um(2);
            u.class_id = class;
            u.set(stat::LEVEL, level);
            u.seed = Seed::from_words(0, high);
            let mut expected = u.seed.clone();
            for _ in 0..draws {
                expected.draw();
            }
            ctx.recalculate_combat_stats(2, anim);
            let u = ctx.u(2);
            assert_eq!(u.seed, expected, "class {class}");
            assert_eq!((u.stat(s::LIGHTMINDAM), u.stat(s::LIGHTMAXDAM)), lightning, "class {class}");
            assert_eq!((u.stat(s::POISONMINDAM), u.stat(s::POISONMAXDAM)), poison, "class {class}");
            assert_eq!(u.stat(s::POISONLENGTH), 0);
            assert_eq!((u.stat(s::COLDMINDAM), u.stat(s::COLDMAXDAM), u.stat(s::COLDLENGTH)), cold, "class {class}");
            assert_eq!((u.stat(s::FIREMINDAM), u.stat(s::FIREMAXDAM)), (0, 0));
        }
    });
}
