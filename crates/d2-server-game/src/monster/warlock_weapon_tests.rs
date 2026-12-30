//! Native weapon skills through player action markers and live missile steps.

use super::*;
use crate::path::CollisionMap;

const ECHO: i32 = 388;
const WARP: i32 = 390;
const CLEAVE: i32 = 391;
const MIRROR: i32 = 392;
const AIM: (i32, i32) = (110, 100);

fn field(combat: CombatRules, positions: &[(i32, i32)]) -> Area {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let zombies: Vec<_> = positions.iter().enumerate().map(|(i, &(x, y))| SpawnSpec {
        guid: ZOMBIE_GUID + i as u32, x, y, seed: (1, 2), room: 0, class: None, creation_level: None,
    }).collect();
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, 80, 60, false));
    map.adjacent = vec![vec![0]];
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.native_d2r = true;
    rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    rules.class.min_hp = [200; 3];
    rules.class.max_hp = [200; 3];
    rules.states.flags.resize(232, 0);
    rules.states.stats.resize(370, Default::default());
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &zombies, Default::default(), map);
    let mut attack = AnimRecord::default_record();
    attack.frames = 12;
    attack.flags[6] = 1;
    let profile = WeaponProfile {
        types: vec![ITYPE_WEAPON, combat.skills[ECHO as usize].itypea1], range_adder: 2, ..Default::default()
    };
    area.st.combat.arms.insert(0, Arms {
        attack, weapon: Some(Equipped { guid: WEAPON_GUID, profile, ..Default::default() }), ..Default::default()
    });
    area.st.combat.rules = Some(combat);
    area.st.combat.skill_levels.insert(0, [(ECHO, 1), (WARP, 1), (CLEAVE, 1), (MIRROR, 1)].into());
    area.st.combat.sorc.cursor.insert(0, AIM);
    area.st.units[0].set(cstat::MANA, 100 << 8);
    area.st.units[0].set(cstat::MINDAMAGE, 4);
    area.st.units[0].set(cstat::MAXDAMAGE, 4);
    area
}

fn synthetic() -> CombatRules {
    let mut code = Vec::new();
    let mut constant = |v: i16| {
        let offset = code.len() as i32;
        code.push(8);
        code.extend(v.to_le_bytes());
        code.push(0);
        offset
    };
    let blank = SkillRow {
        native: true, flags: 0x400, itypea1: 46, srvmissile: [-1; 4], calc: [-1; 10],
        mana: 2, manashift: 8, delay: -1, global_delay: -1, to_hit_calc: -1,
        e_dmg_sym_per_calc: -1, dmg_sym_per_calc: -1, e_len_sym_per_calc: -1, ..Default::default()
    };
    let mut skills = vec![blank; MIRROR as usize + 1];
    let bane = &mut skills[385];
    bane.srvdofunc = 23;
    bane.aurastate = 198;
    bane.auratargetstate = 199;
    bane.auralencalc = constant(100);
    bane.calc[0] = constant(50);
    bane.aurastat = [-1; 6];
    bane.passivestat = [-1; 14];
    // Only the explicit hex trigger can mark a target in this fixture.
    bane.auraevent = [15, -1, -1];
    bane.auraeventfunc[0] = 36;
    for (skill, seqnum, func, count, scale) in [(CLEAVE, 24, 164, 1, 3), (MIRROR, 25, 166, 3, 60)] {
        let row = &mut skills[skill as usize];
        row.anim = 18;
        row.seqnum = seqnum;
        row.srvstfunc = 68;
        row.srvdofunc = func;
        row.src_dam = 128;
        row.aurafilter = 0x8583;
        row.calc[2] = constant(12);
        row.calc[4] = constant(count);
        row.calc[5] = constant(scale);
    }
    let mirror = &mut skills[MIRROR as usize];
    mirror.itypea1 = ITYPE_WEAPON;
    mirror.param[10] = 1;
    mirror.calc[7] = constant(16);
    let echo = &mut skills[ECHO as usize];
    echo.srvdofunc = 166;
    echo.srvmissile[1] = 1;
    echo.src_dam = 128;
    echo.calc[0] = constant(30);
    echo.calc[4] = constant(2);
    echo.calc[5] = constant(25);
    echo.to_hit = 10;
    echo.param[11] = 1;
    let warp = &mut skills[WARP as usize];
    warp.srvdofunc = 166;
    warp.srvmissile[1] = 2;
    warp.calc[4] = constant(1);
    warp.delay = constant(20);
    warp.aurarangecalc = constant(4);
    warp.etype = 3;
    warp.hit_shift = 8;
    warp.emin = 8;
    warp.emax = 8;
    let missile = MissileRow {
        native: true, range: 20, vel: 24, size: 1, always_explode: true, collide_type: 3, ..Default::default()
    };
    let missiles = vec![
        MissileRow { src_damage: 128, ..missile },
        MissileRow {
            skill: ECHO, srv_do_func: 44, srv_hit_func: 34, srv_dmg_func: 16,
            next_hit: true, next_delay: 20, hit_flags: 128, ..missile
        },
        MissileRow { skill: WARP, srv_do_func: 1, srv_hit_func: 42, result_flags: 5, hit_flags: 32, ..missile },
    ];
    CombatRules { skills: skills.into(), skill_code: code.into(), missiles, ..Default::default() }
}

fn hits(area: &Area, target: UnitId) -> usize {
    area.st.events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, victim, .. } if *victim == target)).count()
}

#[test]
fn weapon_sequences_schedule_their_own_action_and_end() {
    for (skill, class, action, frames) in [
        (CLEAVE, 0, 12, 19), (CLEAVE, 3, 9, 16), (CLEAVE, 6, 10, 20),
        (CLEAVE, 5, 10, 18), (CLEAVE, 4, 10, 22),
        (MIRROR, 0, 12, 17), (MIRROR, 2, 10, 16), (MIRROR, 6, 11, 21),
        (MIRROR, 5, 12, 19), (MIRROR, 4, 8, 17), (MIRROR, 1, 11, 18),
    ] {
        let mut area = field(synthetic(), &[(102, 100)]);
        let mut arms = area.st.combat.arms[&0].clone();
        arms.weapon_anim_class = class;
        let now = area.st.frame as i32;
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), skill, &arms));
        let anim = &area.st.units[0].anim;
        assert_eq!(anim.frame_count, frames << 8);
        assert_eq!(anim.record.flags[action as usize], 1);
        assert_eq!(anim.record.flags.iter().filter(|&&flag| flag != 0).count(), 1);
        let ticks = |row: i32| ((row << 8) + anim.speed - 1) / anim.speed;
        let due = |kind| area.timers.pending_frame(TimerFamily::Player, &0, kind) - now;
        assert_eq!(due(EVENT_MODE_CHANGE), ticks(action), "skill {skill}, class {class}");
        assert_eq!(due(EVENT_END_ANIM), ticks(frames), "skill {skill}, class {class}");
    }
}

#[test]
fn sequences_use_one_marker_and_only_swing_at_eligible_targets() {
    for skill in [CLEAVE, MIRROR] {
        let mut area = field(synthetic(), &[(102, 100), (102, 102), (98, 100), (109, 100), (102, 98)]);
        area.st.combat.pal.unselectable.insert(5);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            let base = ctx.u(0).stat(stat::ATTACKRATE);
            let rate = ctx.skill_attack_rate(0, skill, &arms);
            ctx.start_skill(0, Some(1), skill, &arms);
            assert_eq!(ctx.u(0).mode, pmode::SEQUENCE);
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), base + 12);
            assert_eq!(ctx.u(0).anim.speed, anim::player_attack_speed(&arms.attack, rate + 12));
            ctx.player_mode_event(0, 1, 0);
            ctx.player_mode_event(0, 1, 1);
            assert_eq!(ctx.u(0).stat(cstat::MANA), 98 << 8);
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), base + 12);
            ctx.set_idle_mode(0);
            assert_eq!(ctx.u(0).stat(stat::ATTACKRATE), base);
        });
        let expected = if skill == CLEAVE { [1, 1, 0, 0, 0] } else { [3, 0, 0, 0, 0] };
        assert_eq!([1, 2, 3, 4, 5].map(|id| hits(&area, id)), expected);
    }
}

#[test]
fn mirrored_arrows_share_ammo_and_only_copies_scale_damage() {
    let mut area = field(synthetic(), &[AIM]);
    let arms = area.st.combat.arms.get_mut(&0).unwrap();
    arms.weapon_anim_class = 1;
    arms.weapon.as_mut().unwrap().profile.types = vec![ITYPE_WEAPON, ITYPE_BOW];
    arms.other = Some(Equipped {
        guid: QUIVER_GUID,
        profile: WeaponProfile { stackable: true, ..Default::default() },
        stats: [(cstat::QUANTITY, 5)].into(), ..Default::default()
    });
    let arms = arms.clone();
    area.with_ctx(|ctx| {
        assert_eq!(ctx.can_use_skill(0, ECHO), can_use::CANUSE_WEAPON);
        ctx.start_skill(0, Some(1), MIRROR, &arms);
        ctx.player_mode_event(0, 2, 0);
        assert_eq!(ctx.st.combat.arms[&0].other.as_ref().unwrap().stat(cstat::QUANTITY), 4);
        assert_eq!(ctx.st.combat.flights.len(), 3);
        for id in 1..=3 {
            let flight = ctx.st.combat.flights[&id].clone();
            let mut hit = Damage { phys: 1000, fire: 200, ..Default::default() };
            ctx.weapon_copy_hit(&flight, 1, &mut hit);
            assert_eq!((hit.phys, hit.fire, hit.extra), if id == 1 { (1000, 200, 0) } else { (600, 120, 16) });
        }
    });
}

#[test]
fn echoes_pierce_independently_and_return_once() {
    let mut area = field(synthetic(), &[(106, 100), (112, 100)]);
    area.with_ctx(|ctx| {
        ctx.dispatch_srvdofunc(0, 385, 1, 23);
        ctx.spawn_missile_function(0, ECHO);
    });
    assert_eq!(area.st.combat.flights.len(), 2);
    for f in area.st.combat.flights.values() {
        assert_eq!((f.tohit, f.stat(cstat::DAMAGEPERCENT)), (10, 30));
    }
    for _ in 0..40 {
        area.st.frame += 1;
        area.with_ctx(|ctx| {
            for guid in [1, 2] {
                ctx.missile_step(guid);
            }
        });
    }
    assert!(area.st.combat.flights.is_empty());
    assert_eq!([1, 2].map(|id| hits(&area, id)), [4, 4]);
    assert!(!area.st.units[1].state(STATE_JUSTHIT));
    assert!(area.st.units[1].state(199) && area.st.units[2].state(199));
}

#[test]
fn warp_resolves_at_impact_with_one_cooldown_and_one_area_roll() {
    let mut area = field(synthetic(), &[(110, 103), (110, 106)]);
    let before = area.st.units[1].stat(stat::HITPOINTS);
    area.with_ctx(|ctx| {
        ctx.spawn_missile_function(0, WARP);
        assert_eq!(ctx.u(0).pos, (100, 100));
        assert_eq!(ctx.can_use_skill(0, WARP), can_use::CANUSE_DELAY);
        assert_eq!(ctx.u(0).stat(cstat::MANA), 98 << 8);
        ctx.st.combat.sorc.cursor.insert(0, (100, 115));
    });
    for _ in 0..20 {
        if area.st.combat.flights.is_empty() {
            break;
        }
        area.st.frame += 1;
        area.with_ctx(|ctx| ctx.missile_step(1));
    }
    assert_eq!(area.st.units[0].pos, AIM);
    assert_eq!([1, 2].map(|id| hits(&area, id)), [1, 0]);
    assert!(area.st.units[1].stat(stat::HITPOINTS) < before);
}

#[test]
fn native_weapon_gate_rejects_empty_or_broken_arms_and_legacy_dispatch() {
    let mut area = field(synthetic(), &[]);
    area.st.rules.native_d2r = false;
    area.with_ctx(|ctx| assert!(!ctx.dispatch_srvdofunc(0, ECHO, 1, 166)));
    area.st.rules.native_d2r = true;
    area.st.combat.arms.get_mut(&0).unwrap().weapon.as_mut().unwrap().broken = true;
    for _ in 0..2 {
        area.with_ctx(|ctx| {
            for skill in [ECHO, WARP, CLEAVE, MIRROR] {
                assert_eq!(ctx.can_use_skill(0, skill), can_use::CANUSE_WEAPON);
                ctx.spawn_missile_function(0, skill);
            }
        });
        area.st.combat.arms.remove(&0);
    }
    assert_eq!(area.st.units[0].stat(cstat::MANA), 100 << 8);
    assert!(area.st.combat.flights.is_empty());
}

#[test]
fn native_attack_count_caps_and_ternary_precedence() {
    let mut source = |file: &str| {
        let text = match file {
            "skillcalc.txt" => "code\r\nln12\r\n",
            "skills.txt" => concat!(
                "skill\tParam1\tParam2\tcalc5\tcalc6\tcalc7\r\n",
                "Test\t2\t2\t(ln12>=6)?6:ln12+3\t(ln12>=6)?6:(ln12+3)\tmin(max(ln12,3),6)\r\n",
            ),
            _ => "*comment\r\nrow\r\n",
        };
        Some(text.as_bytes().to_vec())
    };
    let compiled = crate::data_tables::compile_native(&mut source, &|_| 0);
    assert_eq!(compiled.error, None);
    let bins = compiled.bins;
    let items = ItemTables::synthetic(vec![], vec![], vec![]);
    let mut rules = CombatRules {
        skills: ctables::skill_rows(&bins["skills.bin"], &items).unwrap().into(),
        skill_code: bins["skillscode.bin"].clone().into(),
        ..Default::default()
    };
    ctables::load_native_parameters(
        &mut rules, &bins["charstats.bin"], &bins["skills.bin"], &bins["skills_ext.bin"], &bins["missiles.bin"],
    ).unwrap();
    let mut area = field(synthetic(), &[]);
    area.st.combat.rules = Some(rules);
    area.with_ctx(|ctx| {
        let row = ctx.skill_row(0);
        // The linear parameter takes the values 2, 4, 6 and 8.
        for (slot, expected) in [(4, [5, 7, 9, 9]), (5, [5, 7, 6, 6]), (6, [3, 4, 6, 6])] {
            let actual = [1, 2, 3, 4].map(|level| ctx.skill_calc_value(0, row.calc[slot], 0, level));
            assert_eq!(actual, expected, "calc{}", slot + 1);
        }
    });
}

#[test]
#[ignore = "requires a native D2R data directory"]
fn installed_warlock_weapon_formulas() {
    let paths = env::var_os("D2_SERVER_TEST_DATA_D2R").or_else(|| env::var_os("D2_SERVER_TEST_DATA")).unwrap();
    for path in env::split_paths(&paths) {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 0).unwrap();
        let mut area = field(combat, &[(102, 100)]);
        area.st.combat.skill_levels.get_mut(&0).unwrap().insert(MIRROR, 10);
        area.with_ctx(|ctx| {
            let cleave = ctx.skill_row(CLEAVE);
            let mirror = ctx.skill_row(MIRROR);
            for (id, row, func) in [(CLEAVE, &cleave, 164), (MIRROR, &mirror, 166)] {
                assert_eq!((row.srvstfunc, row.srvdofunc), (68, func));
                assert_eq!(ctx.skill_calc_value(0, row.calc[2], id, 5), 20);
            }
            // The conditional caps the level before adding ten slices, reaching a full circle.
            let slices = [1, 19, 20, 21].map(|level| ctx.skill_calc_value(0, cleave.calc[4], CLEAVE, level));
            assert_eq!(slices, [11, 29, 30, 30], "Cleave in {}", path.display());
            assert_eq!(ctx.skill_calc_value(0, cleave.calc[5], CLEAVE, 20), 30);
            let attacks = [1, 14, 15, 20].map(|level| ctx.skill_calc_value(0, mirror.calc[4], MIRROR, level));
            assert_eq!(attacks, [2, 4, 5, 5], "Mirrored Blades in {}", path.display());
            let echo = ctx.skill_row(ECHO);
            // Ten learned mirror levels and one warp level give 55% on top of the base 30%.
            assert_eq!(ctx.skill_calc_value(0, echo.calc[9], ECHO, 1), 55);
            // Three attacks split the damage evenly before the copy penalty halves it.
            assert_eq!(ctx.skill_calc_value(0, echo.calc[5], ECHO, 1), 16);
            ctx.spawn_missile_function(0, ECHO);
            assert_eq!(ctx.st.combat.flights.len(), 3);
            assert!(ctx.st.combat.flights.values().all(|f| f.tohit == 10 && f.stat(cstat::DAMAGEPERCENT) == 85));
            ctx.spawn_missile_function(0, WARP);
            let warp = ctx.st.combat.flights.values().find(|f| f.skill == WARP).unwrap();
            // Echo and Mirror add 24% per learned level after the fixed-point shift.
            let damage = [8, 10].map(|base| (base << 8) * (100 + 11 * 24) / 100);
            assert_eq!([warp.stat(cstat::MAGICMINDAM), warp.stat(cstat::MAGICMAXDAM)], damage);
        });
    }
}
