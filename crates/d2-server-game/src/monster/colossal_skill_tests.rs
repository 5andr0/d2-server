//! Native Ancient actions through the monster sequence and item effect paths.

use super::*;
use crate::live_handoff::LiveGame;
use crate::monster::live::unit_queue::QueuedMsg;
use crate::path::{COLLIDE_MONSTER, COLLIDE_UNIT_RELATED, CollisionMap};
use skill_bar::sflag;

const CASTER: UnitId = 1;
const ESCALATION: u32 = 210;
const DEFEATED: u32 = 211;
const WHIRL: i32 = 410;
const LEAP: i32 = 407;
const HEAL: i32 = 415;
const DISK: i32 = 426;
const NEST: i32 = 167;
const NEST_MASK: u16 = COLLIDE_MONSTER | COLLIDE_UNIT_RELATED;

fn field(combat: &CombatRules, class: i32) -> Area {
    let game = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
    let rules = combat.summon.classes.as_ref().unwrap().rules(class, game).unwrap();
    assert!(rules.native_d2r);
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 112, y: 100, seed: (17, 666), room: 0, class: None, creation_level: None };
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(64, 64, 96, 80, false));
    map.adjacent = vec![vec![0]];
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[spawn], Default::default(), map);
    area.st.combat.rules = Some(combat.clone());
    mon_skill::init_spawned_skills(&mut area.st);
    area
}

fn start(ctx: &mut Ctx<'_>, skill: i32) {
    ctx.st.combat.current_skill.insert(CASTER, skill);
    let caster = ctx.um(CASTER);
    caster.target = (skill == LEAP).then_some(0);
    caster.path.dynamic.as_mut().unwrap().set_sp1(132, 100);
    assert_eq!(ctx.mon_start_sequence(CASTER), 1);
    assert!(ctx.u(CASTER).anim.seq.is_some());
    assert!(ctx.u(CASTER).state(STATE_UNINTERRUPTABLE));
}

fn casts(ctx: &Ctx<'_>, effect: u32) -> Vec<(u8, i32, i32)> {
    ctx.u(CASTER).queue.iter().filter_map(|m| match *m {
        QueuedMsg::CastAtPoint { skill, level, x, y, .. } if skill == effect => Some((level, i32::from(x), i32::from(y))),
        _ => None,
    }).collect()
}

fn nest_field(combat: &CombatRules) -> Area {
    use crate::monster::live::ai_view::LiveRoom;

    let mut area = field(combat, 746);
    area.set_rooms([(0, LiveRoom {
        rect: [64, 64, 96, 80], near: vec![0], seed: Seed::from_words(17, 666),
        town: false, los_draw: false, level: 137, populated: true,
    })]);
    area
}

fn reserve_nest(ctx: &mut Ctx<'_>, count: u8) {
    ctx.st.colossal.pending[1] = count;
    start(ctx, NEST);
    assert_eq!(ctx.st.map.cell(Some(0), 112, 102).unwrap() & NEST_MASK, NEST_MASK);
}

fn release_nest(ctx: &mut Ctx<'_>) {
    for _ in 0..96 {
        ctx.st.frame += 1;
        ctx.mon_update_skill_cast_animation(CASTER);
        if !ctx.u(CASTER).state(STATE_UNINTERRUPTABLE) {
            assert_eq!(ctx.st.colossal.pending[1], 0);
            return;
        }
    }
    panic!("Nest sequence never released the reservation");
}

fn lethal_hit(ctx: &mut Ctx<'_>) {
    let hp = ctx.u(CASTER).stat(stat::HITPOINTS);
    let mut hit = Damage { result_flags: 1, hit_class: 0x40, dmg_total: hp, ..Damage::default() };
    ctx.apply_damage_to_unit(0, CASTER, &mut hit, false);
    ctx.get_hit_calculation(0, CASTER, &mut hit);
    assert!(ctx.u(CASTER).state(STATE_DEATH_DELAY));
    assert!(!ctx.u(CASTER).dead());
}

fn check_nest_cleared(ctx: &Ctx<'_>) {
    assert_eq!(ctx.st.colossal.pending, [0; 3]);
    for (x, y) in [(112, 102), (112, 101), (112, 103), (111, 102), (113, 102)] {
        assert_eq!(ctx.st.map.cell(Some(0), x, y).unwrap() & NEST_MASK, 0, "at {x},{y}");
    }
}

fn nest_death(combat: &CombatRules) {
    // A previous successful spawn still counts after it dies. The pending
    // timed cast must leave the entire remaining allowance to the death burst.
    nest_field(combat).with_ctx(|ctx| {
        let other = ctx.spawn_monster_at_room_pos(CASTER, 0, (138, 100), 745, mode::NEUTRAL, -1, 0).unwrap();
        reserve_nest(ctx, 1);
        release_nest(ctx);
        let first = ctx.st.colossal.spirits[0];
        ctx.kill_monster_by(first, None, false);
        reserve_nest(ctx, 1);
        lethal_hit(ctx);
        let before = ctx.st.units.len();
        release_nest(ctx);
        assert!(ctx.u(CASTER).dead());
        assert_eq!(ctx.st.colossal.living, [other]);
        assert_eq!(ctx.st.units.len(), before + 4);
        assert_eq!(ctx.st.colossal.summoned, [0, 5, 0]);
        assert_eq!(ctx.st.colossal.spirits.len(), 5);
        assert!(ctx.st.colossal.spirits.iter().all(|&id| ctx.u(id).class_id == 749));
        check_nest_cleared(ctx);
    });

    // A direct kill bypasses the action frame. A delayed kill reenters
    // death from inside it. Neither may leave a spirit after the last kill.
    for delayed in [false, true] {
        nest_field(combat).with_ctx(|ctx| {
            reserve_nest(ctx, 1);
            release_nest(ctx);
            let spirit = ctx.st.colossal.spirits[0];
            reserve_nest(ctx, 4);
            let before = ctx.st.units.len();
            if delayed {
                lethal_hit(ctx);
                release_nest(ctx);
            } else {
                ctx.kill_monster_by(CASTER, None, false);
            }
            assert!(ctx.u(CASTER).dead() && ctx.u(spirit).dead());
            assert!(ctx.st.colossal.living.is_empty() && ctx.st.colossal.spirits.is_empty());
            assert_eq!(ctx.st.colossal.summoned, [0, 1, 0]);
            assert_eq!(ctx.st.units.len(), before);
            check_nest_cleared(ctx);
        });
    }
}

fn nest_reset(combat: &CombatRules) {
    for released in [false, true] {
        nest_field(combat).with_ctx(|ctx| {
            reserve_nest(ctx, 1);
            let occupant = if released {
                release_nest(ctx);
                assert_eq!(ctx.st.colossal.spirits.len(), 1);
                // A monster outside the encounter can take the cell after release.
                ctx.relocate_monster(CASTER, 130, 100);
                Some(ctx.spawn_monster_at_room_pos(CASTER, 0, (112, 102), 749, mode::NEUTRAL, -1, 0).unwrap())
            } else {
                lethal_hit(ctx);
                ctx.relocate_monster(CASTER, 130, 100);
                None
            };
            let before = ctx.st.units.len();
            assert!(ctx.reset_colossal_fight());
            assert!(!ctx.reset_colossal_fight());
            assert!(ctx.st.combat.death.arena_kills.is_empty());
            assert!(!ctx.st.combat.current_skill.contains_key(&CASTER));
            assert_eq!(ctx.st.units.len(), before);
            let remaining = ctx.st.units.iter().filter(|u| u.kind == UNIT_MONSTER).map(|u| u.id);
            assert!(remaining.eq(occupant));
            assert_eq!(ctx.st.colossal.summoned, [0; 3]);
            if released {
                assert_eq!(ctx.st.map.cell(Some(0), 112, 102).unwrap() & NEST_MASK, NEST_MASK);
            } else {
                check_nest_cleared(ctx);
            }
        });
    }
}

#[test]
#[ignore = "requires native D2R data"]
fn installed_colossal_nest_release() {
    let paths = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter().filter_map(env::var_os)
        .flat_map(|paths| env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty()).collect::<Vec<_>>();
    assert!(!paths.is_empty(), "set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in paths {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 2).unwrap();
        nest_death(&combat);
        nest_reset(&combat);
    }
}

fn live_pierce(combat: &CombatRules) {
    use crate::monster::defense::stat::{COLDRESIST, FIRERESIST, LIGHTRESIST};

    for (class, pierce, state, resistance) in [
        (745, 423, 224, FIRERESIST), (746, 424, 225, LIGHTRESIST), (747, 425, 226, COLDRESIST),
    ] {
        let mut area = field(combat, class);
        area.st.frame = 1;
        // A sole survivor has finished both heals and its initial alert.
        area.st.colossal.heal = [2; 3];
        area.st.units[CASTER as usize].ai.as_mut().unwrap().ai.set(0x10);
        area.st.units[0].set(stat::MAXHP, 10000 << 8);
        area.st.units[0].set(stat::HITPOINTS, 10000 << 8);
        let storm_tick = area.with_ctx(|ctx| {
            if class == 746 {
                ctx.spawn_missile_function_at(CASTER, 409, 40);
                assert!(ctx.u(CASTER).state(222));
            }
            ctx.execute_ai(CASTER);
            assert_eq!(ctx.st.combat.right_skill[&CASTER], pierce);
            assert!(ctx.u(CASTER).state(state));
            assert!(!ctx.u(0).state(state));
            if class != 746 {
                return None;
            }
            assert_eq!(ctx.st.combat.current_skill[&CASTER], 414);
            ctx.mon_process_skill_cast(CASTER);
            assert!(ctx.u(CASTER).state(38));
            ctx.mon_clear_current_skill(CASTER);
            let level = skill_level(ctx.st, ctx.u(CASTER), 414);
            Some(ctx.calc_per_delay_interval(CASTER, &combat.skills[414], 414, level))
        });
        // The right-hand aura and the separately cast storm have independent timers.
        let mut ticks = vec![51];
        ticks.extend(storm_tick);
        ticks.sort_unstable();
        ticks.dedup();
        for tick in ticks {
            area.st.frame = tick as u32;
            area.dispatch_timer_families(tick, &[TimerFamily::Monster]);
        }
        assert!(area.st.units[0].state(state));
        assert_eq!(area.st.units[0].stat(resistance), -100);
        assert_eq!(area.st.combat.right_skill[&CASTER], pierce);
        if class == 746 {
            assert!(area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { owner: CASTER, missile: 741, .. })));
        }
    }
}

#[test]
fn colossal_dispatch_requires_native_rules_and_rows() {
    for (native_d2r, native) in [(false, true), (true, false)] {
        let mut rows = vec![SkillRow::default(); 10];
        for (row, func) in rows[6..].iter_mut().zip(168..=171) {
            row.native = native;
            row.srvdofunc = func;
        }
        let combat = CombatRules { skills: rows.into(), ..Default::default() };
        let mut area = miasma::field(&combat, &[]);
        area.st.rules.native_d2r = native_d2r;
        area.with_ctx(|ctx| {
            let seed = ctx.u(0).seed.clone();
            for (skill, func) in (6..=9).zip(168..=171) {
                assert!(!ctx.dispatch_srvdofunc(0, skill, 1, func));
            }
            assert_eq!(ctx.u(0).seed, seed);
            assert!(ctx.st.combat.flights.is_empty());
            assert!(!ctx.st.combat.do_done.contains(&0));
        });
    }
}

fn spin_stops(ctx: &Ctx<'_>, unit: UnitId, id: i32) -> usize {
    ctx.u(unit).queue.iter().filter(|msg| matches!(msg, QueuedMsg::SkillStop { skill, .. } if i32::from(*skill) == id)).count()
}

fn check_spin_end(ctx: &Ctx<'_>, unit: UnitId, id: i32) {
    assert_eq!(ctx.st.combat.barb.skills[&(unit, id)].flags, 0);
    assert!(!ctx.u(unit).state(STATE_UNINTERRUPTABLE));
    assert!(!ctx.u(unit).state(skill_bar::STATE_SKILL_MOVE));
    let aura = ctx.skill_row(id).aurastate as u32;
    assert!(!ctx.u(unit).state(aura));
    assert!(ctx.u(unit).states.by_state(aura).is_none());
    assert_eq!(spin_stops(ctx, unit, id), 1);
}

fn player_whirlwind_timing(combat: &CombatRules) {
    const SPIN: i32 = 151;
    let mut area = field(combat, 540);
    area.st.frame = 20;
    area.with_ctx(|ctx| {
        ctx.um(0).class_id = 4;
        ctx.um(0).class = 4;
        ctx.st.combat.current_skill.insert(0, SPIN);
        ctx.st.combat.sorc.cursor.insert(0, (100, 116));
        assert!(ctx.bar_start(0, SPIN, 1));
        assert_eq!(&ctx.st.combat.barb.skills[&(0, SPIN)].params[2..], &[-1, 0]);
        ctx.set_event_kind(0, EVENT_END_ANIM, 30, 0, 0);
    });
    let markers = |area: &Area| area.timers.pending_delayed(TimerFamily::Player)
        .filter(|(_, t)| t.unit == 0 && t.kind == EVENT_MODE_CHANGE)
        .map(|(at, t)| (at, t.arg1, t.arg2)).collect::<Vec<_>>();
    assert_eq!(markers(&area), [(21, 4, 0), (22, 4, 0)]);

    // Both swings can select the same victim outside melee reach. Their intervals
    // are six and five frames, so the pair is due again after six.
    let hand = |guid, wsm| Equipped {
        guid,
        profile: WeaponProfile { wclass: "1HS".into(), wsm, types: vec![45, 46], ..Default::default() },
        ..Default::default()
    };
    let mut attack = AnimRecord::default_record();
    attack.name = *b"BAA11HS\0";
    attack.frames = 13;
    attack.flags[6] = 1;
    area.st.combat.arms.insert(0, Arms { weapon: Some(hand(1, 0)), other: Some(hand(2, -20)), attack, ..Default::default() });
    area.st.units[CASTER as usize].pos = (105, 100);
    let action = |area: &mut Area, frame, expected, next| {
        area.st.frame = frame;
        area.with_ctx(|ctx| assert!(ctx.bar_do(0, SPIN, 1)));
        let hits = area.st.combat.barb.log.iter().filter(|e| matches!(e,
            skill_bar::BarbEvent::Whirl { frame: at, unit: 0, victim: CASTER } if *at == frame
        )).count();
        assert_eq!((hits, area.st.combat.barb.skills[&(0, SPIN)].params[3]), (expected, next));
    };
    action(&mut area, 23, 2, 29);
    assert_eq!(markers(&area), [(24, 1, 0)]);
    assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM), 30);
    action(&mut area, 28, 0, 29);
    area.st.combat.arms.get_mut(&0).unwrap().other.as_mut().unwrap().broken = true;
    action(&mut area, 31, 1, 37);
    assert_ne!(area.st.combat.barb.skills[&(0, SPIN)].flags & sflag::WHIRL_TOGGLE, 0);
    area.st.rules.expansion = false;
    action(&mut area, 32, 1, 37);
}

fn ordinary_whirlwind(combat: &CombatRules) {
    const SPIN: i32 = 151;
    for interrupted in [false, true] {
        field(combat, 540).with_ctx(|ctx| {
            start(ctx, SPIN);
            let mut seed = ctx.u(CASTER).seed.clone();
            if !interrupted {
                ctx.mon_set_skill_flags(CASTER, SPIN, sflag::MOVE | sflag::ENDED);
                seed.draw();
                assert!(ctx.bar_do(CASTER, SPIN, 1));
            }
            ctx.mon_clear_current_skill(CASTER);
            assert_eq!(ctx.u(CASTER).seed, seed);
            check_spin_end(ctx, CASTER, SPIN);
            assert_eq!(ctx.u(CASTER).path.dynamic.as_ref().unwrap().move_test_mask, 0x3c01);
        });
    }

    for interrupted in [false, true] {
        let mut area = field(combat, 540);
        let mut loot = crate::item::ground::Loot::new(super::inventory_moves::loot_data(), 1);
        let grant = (97 << 16) | SPIN as u32;
        let class_grant = (107 << 16) | SPIN as u32;
        loot.inventory(0).item_stats.insert(grant, 1);
        loot.inventory(0).item_stats.insert(class_grant, 1);
        area.st.loot = Some(loot);
        area.with_ctx(|ctx| {
            ctx.um(0).class_id = 4;
            ctx.um(0).class = 4;
            ctx.st.combat.current_skill.insert(0, SPIN);
            ctx.st.combat.sorc.cursor.insert(0, (100, 116));
            assert!(ctx.bar_start(0, SPIN, 1));
            let aura = ctx.skill_row(SPIN).aurastate as u32;
            let list = &ctx.u(0).states.lists[ctx.u(0).states.by_state(aura).unwrap()];
            assert_eq!((list.base(aura::MODIFIERLIST_SKILL), list.base(aura::MODIFIERLIST_LEVEL)), (SPIN, 1));
            assert!(ctx.u(0).state(skill_bar::STATE_SKILL_MOVE));
            let [x, y, ..] = ctx.st.combat.barb.skills[&(0, SPIN)].params;
            let bit = crate::path::COLLIDE_PLAYER;
            assert_ne!(ctx.st.map.cell(Some(0), x, y).unwrap() & bit, 0);
            // Removing one of two grants leaves the same player-owned skill in use.
            let stats = &mut ctx.st.loot.as_mut().unwrap().inventory(0).item_stats;
            let before = stats.clone();
            stats.remove(&class_grant);
            crate::item::skill_use::item_stat_callback(ctx, 0, &before, &mut Vec::new());
            assert_eq!(ctx.st.combat.current_skill.get(&0), Some(&SPIN));
            assert_eq!(spin_stops(ctx, 0, SPIN), 0);
            if !interrupted {
                let spin = ctx.st.combat.barb.skills.get_mut(&(0, SPIN)).unwrap();
                spin.flags |= sflag::ENDED;
                spin.params[2] = 123;
                assert!(ctx.bar_do(0, SPIN, 1));
                assert_eq!(ctx.st.combat.barb.skills[&(0, SPIN)].params[2], -1);
            }
            let before = std::mem::take(&mut ctx.st.loot.as_mut().unwrap().inventory(0).item_stats);
            crate::item::skill_use::item_stat_callback(ctx, 0, &before, &mut Vec::new());
            assert!(!ctx.st.combat.current_skill.contains_key(&0));
            check_spin_end(ctx, 0, SPIN);
            assert_eq!(ctx.st.map.cell(Some(0), x, y).unwrap() & bit, 0);
            assert_eq!(ctx.u(0).path.dynamic.as_ref().unwrap().move_test_mask, crate::path::PLAYER_MOVE_MASK);
        });
    }
}

fn whirlwind(combat: &CombatRules) {
    field(combat, 745).with_ctx(|ctx| {
        start(ctx, WHIRL);
        let mut seed = ctx.u(CASTER).seed.clone();
        // No victim in reach. Both the zero chance and the ordinary spin draw.
        seed.draw_below(100);
        seed.draw();
        assert!(ctx.dispatch_srvdofunc(CASTER, WHIRL, 1, 168));
        assert_eq!(ctx.u(CASTER).seed, seed);
        assert!(ctx.st.combat.flights.is_empty());
        ctx.um(CASTER).set(ESCALATION, 1);
        let mut points = Vec::new();
        for _ in 0..96 {
            ctx.st.frame += 1;
            let action = ctx.u(CASTER).anim.action_frame;
            ctx.mon_update_skill_cast_animation(CASTER);
            let ended = ctx.mon_skill_flags(CASTER, WHIRL) & sflag::MOVE == 0;
            if action == 1 || ended {
                let (x, y) = ctx.u(CASTER).pos;
                points.push((20, x, y));
            }
            if ended {
                break;
            }
            assert!(!ctx.st.combat.do_done.contains(&CASTER));
            assert_eq!(ctx.target_or_cursor(CASTER), (132, 100));
        }
        assert!(points.len() > 1);
        assert_eq!(casts(ctx, 412), points);
        assert_eq!(ctx.st.combat.flights.len(), 3 * points.len());
        check_spin_end(ctx, CASTER, WHIRL);
        assert!(ctx.st.combat.flights.values().all(|f| f.skill == 412 && f.level == 20 && f.path.is_some()));
    });

    let mut area = field(combat, 745);
    std::sync::Arc::make_mut(&mut area.st.combat.rules.as_mut().unwrap().skills)[412].item_effect = 0;
    area.with_ctx(|ctx| {
        start(ctx, WHIRL);
        ctx.um(CASTER).set(ESCALATION, 2);
        assert!(ctx.dispatch_srvdofunc(CASTER, WHIRL, 1, 168));
        assert!(casts(ctx, 412).is_empty() && ctx.st.combat.flights.is_empty());
        assert_ne!(ctx.mon_skill_flags(CASTER, WHIRL) & sflag::MOVE, 0);
        ctx.mon_clear_current_skill(CASTER);
        check_spin_end(ctx, CASTER, WHIRL);
        assert_eq!(ctx.mon_skill_flags(CASTER, WHIRL), 0);
        assert_eq!(ctx.u(CASTER).path.dynamic.as_ref().unwrap().move_test_mask, 0x3c01);
    });
}

fn leap(combat: &CombatRules) {
    field(combat, 747).with_ctx(|ctx| {
        start(ctx, LEAP);
        assert_eq!(ctx.u(CASTER).path.dynamic.as_ref().unwrap().path_type, 9);
        assert_ne!(ctx.mon_skill_flags(CASTER, LEAP) & sflag::LEAP_FLIGHT, 0);
        ctx.um(CASTER).set(ESCALATION, 1);
        let mut points = Vec::new();
        let mut landed = false;
        let mut struck = false;
        for _ in 0..96 {
            ctx.st.frame += 1;
            let action = ctx.u(CASTER).anim.action_frame;
            ctx.mon_update_skill_cast_animation(CASTER);
            let landing = !landed && ctx.mon_skill_flags(CASTER, LEAP) == sflag::LEAP_LANDED;
            if action == 1 || landing {
                let (x, y) = ctx.u(CASTER).pos;
                points.push((20, x, y));
                if landed {
                    struck = true;
                    break;
                }
            }
            landed |= landing;
        }
        assert!(struck && points.len() > 2);
        assert_eq!(casts(ctx, 406), points);
        let centers: Vec<_> = ctx.st.combat.flights.values().filter(|f| f.skill == 406)
            .map(|f| (f.level as u8, cell(f.fixed).0, cell(f.fixed).1)).collect();
        assert_eq!(centers, points);
        assert!(!ctx.u(CASTER).state(STATE_UNINTERRUPTABLE));
        assert_eq!(ctx.u(CASTER).path.dynamic.as_ref().unwrap().path_type, 2);
    });
}

fn heal_and_disk(combat: &CombatRules) {
    field(combat, 746).with_ctx(|ctx| {
        let seed = ctx.u(CASTER).seed.clone();
        for (defeated, max, before, expected) in [(0, 400, 200, 400), (1, 400, 150, 300),
            (1, 400, 375, 375), (2, 400, 310, 400), (1, 1, 0, 1)]
        {
            let caster = ctx.um(CASTER);
            caster.set(DEFEATED, defeated);
            caster.set(stat::MAXHP, max);
            caster.set(stat::HITPOINTS, before);
            assert!(ctx.dispatch_srvdofunc(CASTER, HEAL, 1, 169));
            assert_eq!(ctx.u(CASTER).stat(stat::HITPOINTS), expected);
        }
        assert_eq!(ctx.u(CASTER).seed, seed);
        assert!(!ctx.colossal_cast(CASTER, HEAL, 1));
        let origin = ctx.u(CASTER).pos;
        assert!(ctx.colossal_cast(CASTER, DISK, 40));
        assert_eq!(casts(ctx, DISK as u32), [(40, origin.0, origin.1)]);
        let bolts = &ctx.st.combat.flights;
        assert_eq!(bolts.len(), 36);
        let mut aims = Vec::new();
        for f in bolts.values() {
            assert_eq!((f.owner, f.skill, f.level, f.missile, cell(f.fixed)), (CASTER, DISK, 40, 735, origin));
            aims.push((f.sp1.0 - origin.0, f.sp1.1 - origin.1));
            let mut seed = Seed::from_words(f.sp1.0 as u32, 666);
            let path = missile_fns::randomized_path(origin, f.sp1, f.total.min(0x4d) as u8, &mut seed);
            assert_eq!(f.path.as_ref().unwrap().0, path);
            assert_eq!(f.seed, seed);
        }
        assert_eq!(&aims[..3], &[(14, -14), (-18, -8), (-8, -18)]);
        assert_eq!(&aims[32..], &[(0, -20), (14, 14), (-14, 14), (-14, -14)]);
    });
    for (count, expected) in [(-1, 8), (0, 8), (1, 1), (2, 10), (100, 64)] {
        let mut area = miasma::field(combat, &[]);
        let rules = area.st.combat.rules.as_mut().unwrap();
        let code = std::sync::Arc::make_mut(&mut rules.skill_code);
        std::sync::Arc::make_mut(&mut rules.skills)[DISK as usize].calc[0] = code.len() as i32;
        code.extend([7, count as u8, 0]);
        assert!(area.with_ctx(|ctx| ctx.dispatch_srvdofunc(0, DISK, 1, 171)));
        assert_eq!(area.st.combat.flights.len(), expected, "count {count}");
    }
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and native D2_SERVER_TEST_DATA_D2R"]
fn installed_colossal_skills() {
    let paths = env::var_os("D2_SERVER_TEST_DATA_D2R").expect("set D2_SERVER_TEST_DATA_D2R");
    for path in env::split_paths(&paths) {
        let mut data = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (combat, _) = crate::world::generated::installed_combat_rules(&mut data, 2).unwrap();
        live_pierce(&combat);
        heal_and_disk(&combat);
        player_whirlwind_timing(&combat);
        ordinary_whirlwind(&combat);
        whirlwind(&combat);
        leap(&combat);
    }
}
