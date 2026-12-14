//! Native fire casts through the ordinary skill marker, missile timers and defenses.

use super::*;
use skill_fire::{APOCALYPSE, RING, WAVE};

const AIM: (i32, i32) = (110, 100);

fn field(combat: &CombatRules, positions: &[(i32, i32)]) -> Area {
    let mut area = miasma::field(combat, positions);
    area.st.units[0].class = 7;
    area.st.units[0].class_id = 7;
    area
}

fn cast(area: &mut Area, skill: i32, level: i32) {
    area.st.combat.skill_levels.entry(0).or_default().insert(skill, level);
    area.with_ctx(|ctx| {
        assert_eq!(ctx.can_use_skill(0, skill), can_use::CANUSE_OK);
        ctx.spawn_missile_function(0, skill);
    });
}

fn step(area: &mut Area) {
    area.st.frame += 1;
    let ids = area.st.combat.flights.keys().copied().collect::<Vec<_>>();
    for guid in ids {
        area.with_ctx(|ctx| ctx.missile_step(guid));
    }
}

fn hp(area: &Area, unit: usize) -> i32 {
    area.st.units[unit].stat(stat::HITPOINTS)
}

fn eligibility(combat: &CombatRules) {
    let mut area = field(combat, &[]);
    for (skill, func) in [(RING, 154), (WAVE, 156), (APOCALYPSE, 123)] {
        assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, skill)), can_use::CANUSE_NO_LEVEL);
        assert!(!area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, skill, 0, func)));
        area.st.rules.native_d2r = false;
        assert!(!area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, skill, 1, func)));
        area.st.rules.native_d2r = true;
        area.st.units[0].mode = pmode::DEAD;
        assert!(!area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, skill, 1, func)));
        area.st.units[0].mode = pmode::NEUTRAL;
    }
    assert!(area.st.combat.flights.is_empty());
    assert!(area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, 244, 1, 123)));
    assert_eq!(area.st.combat.flights.values().next().unwrap().missile, missile::VOLCANO);

    // An item effect supplies its own level and does not require the caster
    // to know the skill or belong to its character class.
    let mut area = miasma::field(combat, &[]);
    let mana = area.st.units[0].stat(cstat::MANA);
    assert!(area.with_ctx(|ctx| ctx.spawn_item_effect_skill(0, RING, 1, true)));
    assert_eq!(area.st.combat.flights.len(), 16);
    assert_eq!(area.st.units[0].stat(cstat::MANA), mana);
}

fn ring(combat: &CombatRules) {
    for (level, count) in [(9, 16), (10, 32)] {
        let mut area = field(combat, &[]);
        cast(&mut area, RING, level);
        let shots = &area.st.combat.flights;
        assert_eq!(shots.len(), count);
        assert!(shots.values().all(|f| f.missile == 689 && f.total == 11 && cell(f.fixed) == (100, 100)));
        assert_eq!(shots.values().map(|f| f.direction).collect::<BTreeSet<_>>().len(), count);
    }
    let mut area = field(combat, &[(102, 100), (104, 100)]);
    area.st.combat.skill_levels.insert(0, [(WAVE, 5)].into());
    cast(&mut area, RING, 1);
    let [a, b] = [hp(&area, 1), hp(&area, 2)];
    let ids = area.st.combat.flights.keys().copied().take(2).collect::<Vec<_>>();
    let f = area.st.combat.flights.get_mut(&ids[0]).unwrap();
    f.remaining -= 4;
    // Five hard points in Flame Wave add 50% before the frame bonus.
    assert_eq!((f.stat(cstat::FIREMINDAM), f.stat(cstat::FIREMAXDAM)), (9 << 8, 15 << 8));
    let roll = (9 << 8) + f.seed.clone().draw_below(6 << 8) as i32;
    for guid in ids {
        area.with_ctx(|ctx| ctx.hits(guid, None, true));
    }
    assert_eq!(hp(&area, 1), a - roll * 120 / 100);
    assert_eq!(hp(&area, 2), b);
    assert!(!area.st.units[1].state(STATE_JUSTHIT));
}

fn wave(combat: &CombatRules) {
    let mut area = field(combat, &[AIM]);
    let before = hp(&area, 1);
    cast(&mut area, WAVE, 1);
    assert_eq!(area.with_ctx(|ctx| ctx.can_use_skill(0, WAVE)), can_use::CANUSE_DELAY);
    assert_eq!(area.st.combat.flights.values().next().unwrap().missile, 708);
    for _ in 0..17 {
        step(&mut area);
    }
    let front = &area.st.combat.flights;
    assert_eq!(front.len(), 9);
    assert!(front.values().all(|f| f.missile == 690 && f.total == 40 && cell(f.fixed).0 == 100));
    assert_eq!(front.values().map(|f| cell(f.fixed).1).collect::<BTreeSet<_>>(), (96..=104).collect());
    step(&mut area);
    assert!(area.st.combat.flights.values().all(|f| cell(f.fixed).0 == 101));
    step(&mut area);
    let fire = area.st.combat.flights.values().find(|f| f.missile == 716).unwrap();
    assert_eq!((fire.total, fire.stat(cstat::FIREMINDAM), fire.stat(cstat::FIREMAXDAM)), (75, 7 << 8, 10 << 8));
    for _ in 0..10 {
        step(&mut area);
    }
    assert!(hp(&area, 1) < before);
    assert!(!area.st.units[1].state(STATE_JUSTHIT));
}

fn apocalypse(combat: &CombatRules) {
    for (level, radius) in [(9, 13), (10, 15), (19, 15), (20, 17)] {
        let mut area = field(combat, &[]);
        cast(&mut area, APOCALYPSE, level);
        let f = area.st.combat.flights.values().next().unwrap();
        assert_eq!((f.missile, cell(f.fixed), f.radius, f.total), (722, AIM, radius, 50));
    }
    // Ordinary targets take the full -5. Immune targets get one fifth,
    // and only pierceable resistance takes the extra 8 from the attacker.
    for (resist, sunder, percent) in [(0, 0, 113), (110, 0, 0), (110, 300, 14)] {
        let mut area = field(combat, &[(112, 100), (124, 100), (110, 102)]);
        area.st.combat.pal.unselectable.insert(3);
        area.st.units[0].set(189, sunder);
        area.st.units[0].set(333, 8);
        area.st.units[1].set(39, resist);
        let caster_seed = area.st.units[0].seed.clone();
        let before = [1, 2, 3].map(|i| hp(&area, i));
        cast(&mut area, APOCALYPSE, 1);
        assert_eq!(area.st.units[0].seed, caster_seed);
        assert_eq!(area.st.combat.flights.len(), 1);
        let f = area.st.combat.flights.values().next().unwrap();
        let roll = (80 << 8) + f.seed.clone().draw_below(20 << 8) as i32;
        area.st.combat.sorc.cursor.insert(0, (135, 100));
        for _ in 0..49 {
            step(&mut area);
        }
        assert_eq!([1, 2, 3].map(|i| hp(&area, i)), before);
        step(&mut area);
        assert_eq!(hp(&area, 1), before[0] - roll * percent / 100);
        assert_eq!([hp(&area, 2), hp(&area, 3)], [before[1], before[2]]);
        assert_eq!(area.st.units[1].stat(39), resist);
        assert!(area.st.units[1].states.by_state(229).is_none());
        assert!(area.st.combat.flights.is_empty());
    }
    let mut area = field(combat, &[AIM]);
    let before = hp(&area, 1);
    cast(&mut area, APOCALYPSE, 1);
    area.remove_player(0);
    for _ in 0..50 {
        step(&mut area);
    }
    assert_eq!(hp(&area, 1), before);
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and native D2_SERVER_TEST_DATA_D2R"]
fn installed_warlock_fire_casts() {
    let paths = env::var_os("D2_SERVER_TEST_DATA_D2R").expect("set D2_SERVER_TEST_DATA_D2R");
    for path in env::split_paths(&paths) {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 0).unwrap();
        eligibility(&combat);
        ring(&combat);
        wave(&combat);
        apocalypse(&combat);
    }
}
