//! Amazon weapon skills, passive stats, cast formulas, depleted stacks and player death.

use super::*;
use super::skills::{SkillCalc, SkillUnit};
use crate::monster::live::combat::skill_ama::{AmaEvent, pack_target_offset, unpack_target_offset};

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn arrow_skills_release_at_the_registered_unit_or_retained_point() {
    for (skill, missile) in [(6, 27), (7, 12), (11, 40), (16, 41), (21, 28), (27, 85), (31, 87)] {
        for (remove, point, aim) in [
            (false, [107, 101], Some((102, 100))),
            (true, [107, 101], Some((107, 101))),
            (true, [0, 101], None),
        ] {
            let mut area = area_with_zombie();
            area.st.rules.states = super::sorc::installed_states().clone();
            bow_setup(&mut area);
            area.st.combat.skill_levels.insert(0, [(skill, 1)].into());
            area.st.combat.sorc.cursor.insert(0, (95, 98));
            area.st.units[0].path.walk_target = point;
            area.st.units[0].set(cstat::MANA, 10_000);
            let arms = area.st.combat.arms[&0].clone();
            area.with_ctx(|ctx| {
                ctx.start_skill(0, Some(1), skill, &arms);
                assert_eq!(ctx.u(0).mode, pmode::ATTACK1);
                if remove {
                    ctx.free_unit(1);
                } else {
                    ctx.um(1).mode = mode::DEAD;
                    ctx.um(1).set(stat::HITPOINTS, 0);
                }
                ctx.player_mode_event(0, 2, 0);
                assert_eq!(ctx.u(0).target, (!remove).then_some(1), "skill {skill}");
                assert_eq!(ctx.u(0).path.walk_target, point);
                assert_eq!(ctx.st.combat.sorc.cursor[&0], (95, 98));
                let combat = &ctx.st.combat;
                let arrows = combat.arms[&0].other.as_ref().unwrap().stat(cstat::QUANTITY);
                assert_eq!(arrows, if skill == 6 { 50 } else { 49 });
                assert_eq!(combat.flights.len(), usize::from(aim.is_some()));
                assert_eq!(combat.flights.values().next().map(|f| (f.missile, f.sp1)), aim.map(|at| (missile, at)));
                if skill == 6 {
                    assert_eq!(ctx.u(0).stat(cstat::MANA), 10_000 - 384);
                }
                if skill == 27 {
                    assert!(ctx.u(0).state(STATE_SKILLDELAY));
                }
            });
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fire_arrow_rolls_physical_then_fire_on_the_missile_seed() {
    let mut area = area_with_zombie();
    bow_setup(&mut area);
    area.st.combat.skill_levels.insert(0, [(7, 1)].into());
    area.st.units[0].set(cstat::MANA, 10_000);
    let arms = area.st.combat.arms[&0].clone();
    area.with_ctx(|ctx| {
        ctx.start_skill(0, Some(1), 7, &arms);
        ctx.player_mode_event(0, 2, 0);
        let mut arrow = ctx.st.combat.flights.values().next().unwrap().clone();
        assert_eq!((arrow.missile, arrow.seed.words()), (12, (7, 666)));
        let owner = ctx.u(0).seed.clone();
        // Both ranges are [256, 1024). The residues are 253 and 435.
        // Dexterity adds 25% to 509, then Fire Arrow moves 3% of 636 to fire.
        let mut damage = ctx.missile_set_damage(&mut arrow, Some(1));
        assert_eq!((damage.phys, damage.fire), (636, 691));
        ctx.missile_damage_function(&mut arrow, &shared().rules.missiles[12], 1, &mut damage);
        assert_eq!((damage.phys, damage.fire), (617, 710));
        assert_eq!(arrow.seed.words(), (2_529_961_395, 1_647_453_407));
        assert_eq!(ctx.u(0).seed, owner);
    });
}

/// A unit for the calc coverage: every stat 1, the skill at the level asked.
struct CalcUnit {
    seed: crate::seed::Seed,
    level: i32,
}

impl SkillUnit for CalcUnit {
    fn stat(&self, _id: u32) -> i32 {
        1
    }
    fn base_level(&self, _skill: i32) -> Option<i32> {
        Some(self.level)
    }
    fn total_level(&self, _skill: i32) -> i32 {
        self.level
    }
    fn seed(&mut self) -> &mut crate::seed::Seed {
        &mut self.seed
    }
    fn attack_rate(&self) -> i32 {
        1
    }
    fn is_player(&self) -> bool {
        true
    }
}

/// Evaluate all server skill and missile formulas in the installed tables at levels 1, 8 and 20.
/// Every callback and method used by those formulas must be supported.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn calc_vm_reaches_every_installed_server_code() {
    let rules = &shared().rules;
    let mut missing = std::collections::BTreeMap::<&'static str, Vec<String>>::new();
    for (id, row) in rules.skills.iter().enumerate() {
        let mut offsets = vec![row.auralencalc, row.aurarangecalc, row.petmax, row.skpoints, row.delay, row.to_hit_calc];
        offsets.extend(row.calc);
        offsets.extend(row.aurastatcalc);
        offsets.extend(row.passivecalc);
        offsets.extend(row.sumskcalc);
        offsets.extend([row.dmg_sym_per_calc, row.e_dmg_sym_per_calc, row.e_len_sym_per_calc, row.perdelay]);
        offsets.extend(row.prgcalc);
        for level in [1, 8, 20] {
            let mut unit = CalcUnit { seed: crate::seed::Seed::from_words(7, 666), level };
            let mut calc = SkillCalc::new(&rules.skills, &rules.skill_code, &mut unit);
            for &offset in &offsets {
                calc.calc(offset, id as i32, level);
            }
            for what in calc.unported.drain(..) {
                missing.entry(what).or_default().push(format!("skill {id} level {level}"));
            }
        }
    }
    for (id, row) in rules.missiles.iter().enumerate() {
        for offset in [row.srv_calc1, row.dmg_calc1, row.s_hit_calc1] {
            for level in [1, 8, 20] {
                let mut unported = Vec::new();
                skill_cast::missile_calc(&rules.miss_code, offset, row, level, &mut unported);
                for what in unported {
                    missing.entry(what).or_default().push(format!("missile {id} offset {offset} level {level}"));
                }
            }
        }
    }
    // The installed missile formula uses code 0x12 for the skill level and multiplies it by two.
    let mut vectors = 0;
    for row in &rules.missiles {
        for offset in [row.srv_calc1, row.dmg_calc1, row.s_hit_calc1] {
            if rules.miss_code.get(offset as usize..offset as usize + 6) == Some(&[4, 18, 7, 2, 18, 0][..]) {
                for level in [1, 8, 20] {
                    let mut unported = Vec::new();
                    assert_eq!(skill_cast::missile_calc(&rules.miss_code, offset, row, level, &mut unported), 2 * level);
                }
                vectors += 1;
            }
        }
    }
    assert!(vectors > 0, "no missile calc with the level * 2 blob");
    for list in missing.values_mut() {
        list.dedup();
    }
    assert!(missing.is_empty(), "{missing:#?}");
}


// ---- CPU vectors ----

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn javelin_strikes_recheck_the_victim_before_each_release() {
    for (skill, thrusts) in [(10, 0), (10, 1), (10, 2), (14, 0), (19, 0), (24, 0), (34, 0)] {
        let (mut area, ids) = super::summon_tests::class_area(0, &[(skill, 1)], 500, &[(102, 100), (100, 102)]);
        javelin_setup(&mut area);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.start_skill(0, Some(ids[0]), skill, &arms);
            assert_eq!(ctx.st.combat.current_skill.get(&0), Some(&skill));
            assert_eq!(ctx.u(0).combat_queue.len(), usize::from(skill != 10));
            for marker in 0..thrusts {
                ctx.player_mode_event(0, 1, marker);
            }
            let hits = |events: &[Event]| events.iter().filter(|e| matches!(e, Event::Hit { attacker: 0, .. })).count();
            assert_eq!(hits(&ctx.st.events), thrusts as usize);
            ctx.free_unit(ids[0]);
            let seed = ctx.u(0).seed.clone();
            let mana = ctx.u(0).stat(cstat::MANA);
            ctx.player_mode_event(0, 1, thrusts);
            assert_eq!(ctx.u(0).target, None, "skill {skill}, thrust {thrusts}");
            assert_eq!(ctx.u(0).seed, seed);
            assert_eq!(ctx.u(0).stat(cstat::MANA), mana);
            assert_eq!(hits(&ctx.st.events), thrusts as usize);
            assert!(ctx.st.combat.flights.is_empty());
            assert_eq!(ctx.st.combat.do_done.contains(&0), matches!(skill, 14 | 19 | 24));
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charged_strike_still_releases_bolts_at_a_registered_corpse() {
    let (mut area, ids) = super::summon_tests::class_area(0, &[(24, 1)], 500, &[(102, 100)]);
    javelin_setup(&mut area);
    let arms = area.st.combat.arms[&0].clone();
    area.with_ctx(|ctx| {
        ctx.start_skill(0, Some(ids[0]), 24, &arms);
        ctx.um(ids[0]).mode = mode::DEAD;
        ctx.um(ids[0]).set(stat::HITPOINTS, 0);
        ctx.player_mode_event(0, 1, 0);
        assert_eq!(ctx.u(0).target, Some(ids[0]));
        assert_eq!(ctx.st.combat.flights.values().filter(|f| f.missile == 215).count(), 3);
    });
}

/// Decode signed halves after packing `deltaY * 0x10000 + deltaX`. A negative x borrows from the
/// high half before y is sign-extended.
#[test]
fn target_offset_packs_and_unpacks_like_the_source() {
    for (dx, dy) in [(18, 0), (-3, 4), (5, -7), (-1, -1), (0, -40), (0x7FFF, -0x8000)] {
        let packed = pack_target_offset(dx, dy);
        assert_eq!(packed, dy.wrapping_mul(0x10000).wrapping_add(dx), "({dx}, {dy})");
        let (x, y) = unpack_target_offset(packed);
        let borrow = if dx < 0 { 1 } else { 0 };
        assert_eq!((x, y), (dx, dy - borrow), "({dx}, {dy})");
    }
}

/// An active aura removes the passive list but keeps its state bit. Clearing the aura restores the
/// calculated value until the skill reaches level zero. Dodge at level 1 grants stat 338 a value of
/// 18. State 100 supplies the missing aura for this case.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn passive_stats_follow_the_aura_state_and_the_level() {
    let set_state = |area: &mut Area, on: bool| {
        let st = &mut area.st;
        st.units[0].states.set(&st.rules.states, 100, on);
    };
    let mut rules = shared().rules.clone();
    let mut skills = rules.skills.to_vec();
    skills[13].aurastate = 100;
    rules.skills = skills.into();
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(rules);
    area.st.combat.skill_levels.insert(0, [(13, 1)].into());
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    assert_eq!(area.st.units[0].stat(338), 18);
    assert!(area.st.units[0].states.get(65), "passivestate");

    set_state(&mut area, true);
    skill_cast::update_all_passive_skills(&mut area.st, 0);
    assert_eq!(area.st.units[0].stat(338), 0, "aurastate removes the list");
    assert!(area.st.units[0].states.get(65), "the passive state bit stays");

    set_state(&mut area, false);
    skill_cast::update_all_passive_skills(&mut area.st, 0);
    assert_eq!(area.st.units[0].stat(338), 18, "the list returns");

    area.st.combat.skill_levels.get_mut(&0).unwrap().insert(13, 0);
    skill_cast::update_all_passive_skills(&mut area.st, 0);
    assert_eq!(area.st.units[0].stat(338), 0, "level 0 removes the list");
}

/// Above 15 corpses, drop equipment and clear gold before checking the drop amount. The now-empty
/// balance prevents a pile. No new corpse or 0x8E is sent.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sixteen_corpses_drop_everything_instead() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    for _ in 0..16 {
        area.with_ctx(|ctx| ctx.create_dead_body(0));
    }
    assert_eq!(area.st.combat.corpses.len(), 16);
    bow_setup(&mut area);
    area.st.combat.gold.insert(0, 500);
    area.st.combat.direct.clear();
    area.with_ctx(|ctx| ctx.create_dead_body(0));
    assert_eq!(area.st.combat.corpses.len(), 16);
    let drops = &area.st.combat.death.drop_all;
    assert_eq!(drops.len(), 1);
    assert_eq!(drops[0].0, 0);
    assert_eq!(drops[0].1.iter().map(|e| e.guid).collect::<Vec<_>>(), vec![WEAPON_GUID, QUIVER_GUID]);
    let arms = &area.st.combat.arms[&0];
    assert!(arms.weapon.is_none() && arms.other.is_none());
    assert_eq!(area.st.combat.gold[&0], 0);
    assert!(area.st.combat.direct.iter().all(|(_, p)| p[0] != 0x8E), "{:02x?}", area.st.combat.direct);
}

/// Corpse creation (0x8E) precedes pet removal (0x7A). The Valkyrie leaves the list. The hireling
/// stays listed and enters Death once. The player ends at zero life with corpse mask 0x8000 and no
/// 0x89.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn player_death_frees_the_pets_after_the_body() {
    use super::super::summon::{PetList, SummonEvent};
    let i = shared();
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns: Vec<SpawnSpec> = [(104, 100), (100, 104)]
        .iter()
        .enumerate()
        .map(|(k, &(x, y))| SpawnSpec { guid: ZOMBIE_GUID + k as u32, x, y, seed: (0x1357 + k as u32, 666), room: 1, class: None, creation_level: None })
        .collect();
    let mut area = Area::new(monster_rules(1, [8, 8, 8]), &game, &[archer_spec()], &spawns);
    area.st.combat.rules = Some(i.rules.clone());
    let valk_type = i.rules.skills[32].pettype as usize;
    let types = i.rules.summon.pet_types.len();
    assert!(types > 7 && valk_type > 0 && valk_type != 7, "pet types {types}, valkyrie {valk_type}");
    let mut lists: Vec<PetList> = (0..types).map(|_| PetList { max: 1, pets: Vec::new() }).collect();
    lists[valk_type].pets.push(ZOMBIE_GUID);
    lists[7].pets.push(ZOMBIE_GUID + 1);
    area.st.combat.summon.pets.insert(0, lists);
    let merc = area.st.units.iter().position(|u| u.guid == ZOMBIE_GUID + 1 && u.kind == crate::monster::ai::UNIT_MONSTER).unwrap() as UnitId;
    // A level-30 hireling costs 30 * 30 / 2 * 15 = 6750 to revive.
    area.st.combat.merc.pet_data.insert((0, ZOMBIE_GUID + 1), crate::monster::live::combat::merc_load::PetData { seed: 1, name_id: 0x0F2A, kind: 1 });
    area.st.units[merc as usize].set(stat::LEVEL, 30);
    area.st.combat.direct.clear();
    area.with_ctx(|ctx| ctx.handle_player_death(0));

    let direct: Vec<u8> = area.st.combat.direct.iter().map(|(_, p)| p[0]).collect();
    let assign = direct.iter().position(|&p| p == 0x8E).expect("0x8E");
    let pets: Vec<usize> = direct.iter().enumerate().filter(|(_, p)| **p == 0x7A).map(|(k, _)| k).collect();
    assert!(!pets.is_empty() && pets.iter().all(|&k| k > assign), "{direct:02x?}");
    assert!(!direct.contains(&0x89), "{direct:02x?}");
    let removed: Vec<u32> = area.st.combat.summon.log.iter().filter_map(|e| if let SummonEvent::Pet { action: 0, guid, .. } = e { Some(*guid) } else { None }).collect();
    assert!(removed.contains(&ZOMBIE_GUID) && removed.contains(&(ZOMBIE_GUID + 1)), "{removed:?}");
    let lists = &area.st.combat.summon.pets[&0];
    assert!(!lists[valk_type].pets.contains(&ZOMBIE_GUID));
    assert_eq!(lists[7].pets, vec![ZOMBIE_GUID + 1], "the hireling keeps its entry");
    assert!(area.st.combat.summon.merc_dying.contains(&merc));
    assert!(matches!(area.st.units[merc as usize].mode, mode::DEATH | mode::DEAD), "mode {}", area.st.units[merc as usize].mode);
    // Send 0x7A, then on the first death send the owner 0x9B with a 16-bit name ID and 32-bit cost.
    let revive: Vec<&(usize, Vec<u8>)> = area.st.combat.direct.iter().filter(|(_, p)| p[0] == 0x9B).collect();
    assert_eq!(revive.len(), 1, "{direct:02x?}");
    assert_eq!(revive[0].0, 0);
    assert_eq!(revive[0].1, [0x9B, 0x2A, 0x0F, 0x5E, 0x1A, 0, 0]);
    match d2_gs::d2gs_messages::ServerMessage::decode(&revive[0].1).unwrap() {
        d2_gs::d2gs_messages::ServerMessage::MercReviveCost(cost) => assert_eq!((cost.name_id, cost.cost), (0x0F2A, 6750)),
        other => panic!("{other:?}"),
    }
    let cost_at = direct.iter().position(|&p| p == 0x9B).unwrap();
    assert_eq!(direct[..cost_at].iter().filter(|&&p| p == 0x7A).count(), pets.len(), "{direct:02x?}");
    let u = &area.st.units[0];
    assert_eq!((u.mode, u.stat(stat::HITPOINTS)), (pmode::DEAD, 0));
    assert!(area.st.map.cell_at(u.pos.0, u.pos.1).is_some_and(|c| c & 0x8000 != 0), "corpse mask at {:?}", u.pos);
    assert_eq!(u.pos, (100, 100));

    // A second death does not kill the hireling again (flag bit 0).
    let deaths = |area: &Area| area.st.combat.summon.merc_dying.len();
    let before = deaths(&area);
    area.st.units[0].mode = pmode::NEUTRAL;
    area.st.combat.direct.clear();
    area.with_ctx(|ctx| ctx.handle_player_death(0));
    assert_eq!(deaths(&area), before);
    assert!(!area.st.combat.direct.iter().any(|(_, p)| p[0] == 0x9B), "bit 0 set: no second 0x9B");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fend_replaces_a_departed_player_only_with_an_eligible_target() {
    for replacement in [true, false] {
        let (mut area, ids) = super::summon_tests::class_area(0, &[(30, 1)], 500, &[(102, 100), (100, 102)]);
        javelin_setup(&mut area);
        let mut peer = observer_client(0xFFFF).client;
        peer.room = Some(1);
        peer.unit.as_mut().unwrap().position = (98, 100);
        let game = Game { clients: vec![placed_archer(), peer], ..Default::default() };
        let target = area.add_player(&game, &observer_spec(), &[]);
        area.st.combat.player_lists.insert(0, vec![ListEntry {
            guid: OBSERVER_GUID, relationship_flags: crate::egress::frame::relation::HOSTILE, ..Default::default()
        }]);
        // The lowest monster GUID is in reach but cannot be selected.
        area.st.combat.pal.unselectable.insert(ids[0]);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| ctx.start_skill(0, Some(target), 30, &arms));
        assert_eq!(area.st.combat.skill_params[&0], [2, UNIT_PLAYER as i32, OBSERVER_GUID as i32]);
        area.remove_player(1);
        if !replacement {
            area.st.combat.pal.unselectable.insert(ids[1]);
        }
        area.with_ctx(|ctx| {
            let seed = ctx.u(0).seed.clone();
            ctx.player_mode_event(0, 1, 0);
            let victims: Vec<_> = ctx.st.events.iter().filter_map(|e| match e {
                Event::Hit { attacker: 0, victim, .. } => Some(*victim),
                _ => None,
            }).collect();
            if replacement {
                assert_eq!(victims, [ids[1]]);
                assert_eq!(ctx.st.combat.skill_params[&0], [1, UNIT_MONSTER as i32, (ZOMBIE_GUID + 1) as i32]);
            } else {
                assert!(victims.is_empty());
                assert_eq!(ctx.u(0).seed, seed);
                assert_eq!(ctx.st.combat.skill_params[&0][0], 2);
            }
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fend_keeps_a_registered_corpse_until_its_scheduled_swing() {
    let (mut area, ids) = super::summon_tests::class_area(0, &[(30, 1)], 500, &[(102, 100), (100, 102)]);
    javelin_setup(&mut area);
    let arms = area.st.combat.arms[&0].clone();
    area.with_ctx(|ctx| {
        ctx.start_skill(0, Some(ids[0]), 30, &arms);
        ctx.um(ids[0]).mode = mode::DEAD;
        ctx.um(ids[0]).set(stat::HITPOINTS, 0);
        ctx.player_mode_event(0, 1, 0);
        assert!(ctx.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 0, victim, .. } if *victim == ids[0])));
        assert_eq!(ctx.st.combat.skill_params[&0], [1, UNIT_MONSTER as i32, (ZOMBIE_GUID + 1) as i32]);
    });
}

/// Revive cost is `level * level / 2 * 15`, capped at 50000.
#[test]
fn revive_cost_follows_get_revive_cost() {
    use super::super::summon::revive_cost;
    for (level, cost) in [(0, 0), (1, 0), (2, 30), (3, 60), (30, 6750), (81, 49200), (82, 50000), (99, 50000)] {
        assert_eq!(revive_cost(level), cost, "level {level}");
    }
}

// ---- TCP: one launch, one encounter per case ----

#[derive(Clone, Copy)]
enum Step {
    Select(u16),
    Unit(u32),
    Point(u16, u16),
}

struct AmaRun {
    archer: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// The archer (mana 500, `levels`, bow or javelins) at (100, 100) with the observer; fixture
/// zombies (`monster_rules` armor 0, life 200, `isAtt`) with guids 0x20.. at `zombies` (unit
/// ids 2..); the archer's `steps` at their frames.
fn ama_run(zombies: &[(i32, i32)], steps: &[(u32, Step)], levels: &[(i32, i32)], bow: bool, frames: u32) -> AmaRun {
    ama_run_with(zombies, steps, levels, bow, frames, |_| {})
}

/// [`ama_run`] with `tweak` applied to the encounter before it is served.
fn ama_run_with(zombies: &[(i32, i32)], steps: &[(u32, Step)], levels: &[(i32, i32)], bow: bool, frames: u32, tweak: impl FnOnce(&mut EncounterHost)) -> AmaRun {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 200, None);
    config.rules = monster_rules(0, [200; 3]);
    config.rules.class.flags2 |= 1 << 9;
    config.spawns = zombies
        .iter()
        .enumerate()
        .map(|(k, &(x, y))| SpawnSpec { guid: ZOMBIE_GUID + k as u32, x, y, seed: (0x1357_9BDF + k as u32, 666), room: 1, class: None, creation_level: None })
        .collect();
    config.frames = frames;
    let unit = config.clients[0].client.unit.as_mut().unwrap();
    unit.mana = 500 << 8;
    unit.max_mana = 500 << 8;
    let mut script = logon(0, b"Archer");
    config.commands = steps
        .iter()
        .map(|&(frame, step)| {
            let command = match step {
                Step::Select(skill) => {
                    script.push(0x3C);
                    script.extend(skill.to_le_bytes());
                    script.extend(0x8000u16.to_le_bytes());
                    script.extend(u32::MAX.to_le_bytes());
                    Command::SelectSkill { client: 0 }
                }
                Step::Unit(guid) => {
                    script.push(0x06);
                    script.extend(1u32.to_le_bytes());
                    script.extend(guid.to_le_bytes());
                    Command::LeftSkillOnUnit { client: 0 }
                }
                Step::Point(x, y) => {
                    script.push(0x05);
                    script.extend(x.to_le_bytes());
                    script.extend(y.to_le_bytes());
                    Command::LeftSkillOnLocation { client: 0 }
                }
            };
            (frame, command)
        })
        .collect();
    tweak(&mut config);
    // Skill delay (121) and dodge states exceed the fixture's 120 states.
    config.rules.states = super::sorc::installed_states().clone();
    let levels: BTreeMap<i32, i32> = levels.iter().copied().collect();
    let (archer, observer, report) = serve_script(config, script, move |area| {
        if bow { bow_setup(area) } else { javelin_setup(area) }
        area.st.combat.skill_levels.insert(0, levels);
    });
    AmaRun { archer: packets(&archer), observer: packets(&observer), report }
}

/// No drift or teleport: no 0x15 for the archer on either stream and the archer's track keeps
/// its cell (100, 100).
fn still(run: &AmaRun) -> Result<(), String> {
    let moved = [&run.archer, &run.observer].iter().any(|s| s.iter().any(|p| p[0] == 0x15 && p.len() >= 6 && p[2..6] == ARCHER_GUID.to_le_bytes()));
    let cells: BTreeSet<(u32, u32)> = run.report.tracks.iter().filter(|t| t.1 == 0).map(|t| t.2).collect();
    if moved || cells.iter().any(|&c| c != (100, 100)) {
        return Err(format!("the archer moved: 0x15 {moved}, track {cells:?}"));
    }
    Ok(())
}

/// A 0xA7 / 0xA8 state set of the unit on a stream (a `NOSEND` state never reaches it).
fn state_sent(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u32) -> bool {
    let states = super::sorc::installed_states();
    if !states.valid(state) || states.flag(state, crate::monster::states::flag::NOSEND) {
        return true;
    }
    let state = state as u8;
    stream.iter().any(|p| p.len() >= 7 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state)))
}

/// The archer's 0x4C / 0x4D casts of `skill` on a stream.
fn casts(stream: &[Vec<u8>], skill: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p.len() >= 8 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill.to_le_bytes()).count()
}

fn victims(run: &AmaRun) -> Vec<UnitId> {
    run.report.events.iter().filter_map(|e| if let Event::Hit { attacker: 0, victim, .. } = e { Some(*victim) } else { None }).collect()
}

fn steers(run: &AmaRun) -> Vec<(u32, UnitId, i32, (i32, i32))> {
    run.report.ama.iter().filter_map(|e| if let AmaEvent::Steer { frame, target, distance, direction, .. } = e { Some((*frame, *target, *distance, *direction)) } else { None }).collect()
}

fn hit_fns(run: &AmaRun) -> Vec<(i32, Option<UnitId>, u32)> {
    run.report.ama.iter().filter_map(|e| if let AmaEvent::HitFn { func, target, result, .. } = e { Some((*func, *target, *result)) } else { None }).collect()
}

/// Check each Amazon skill over TCP with the archer stationary at (100, 100). Guided Arrow tracks
/// its target past other units or acquires the lowest GUID within 15 tiles after a point cast.
/// Lightning Strike contacts the original zombie before bouncing to the next GUID. Immolation Arrow
/// fills clear cells within radius three and shows skill delay to both clients. Lightning Fury
/// targets up to two nearby units, Charged Strike launches three bolts and Dodge plays Skill1 on
/// both streams.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_branches_on_live_monsters() {
    use Step::{Point, Select, Unit};
    let mut fails: Vec<String> = Vec::new();
    let mut check = |what: &str, result: Result<(), String>, run: &AmaRun| {
        if let Err(why) = result.and_then(|_| still(run)) {
            fails.push(format!(
                "{what}: {why}\n  ama {:?}\n  launches {:?}\n  hits {:?}\n  unported {:?}",
                run.report.ama.iter().take(60).collect::<Vec<_>>(),
                launches(&run.report).iter().take(30).collect::<Vec<_>>(),
                victims(run),
                unported(&run.report).into_iter().collect::<BTreeSet<_>>()
            ));
        }
    };
    let ported = |run: &AmaRun| -> Result<(), String> {
        let bad: Vec<&str> = unported(&run.report).into_iter().filter(|w| w.contains("hit function") || w.contains("do function") || w.contains("InitChargedBoltPath")).collect();
        if bad.is_empty() { Ok(()) } else { Err(format!("unported {bad:?}")) }
    };

    // Guided Arrow on a unit.
    let run = ama_run(&[(118, 100)], &[(90, Select(22)), (93, Unit(ZOMBIE_GUID))], &[(22, 1)], true, 200);
    let result = (|| {
        ported(&run)?;
        let arrows: Vec<_> = launches(&run.report).into_iter().filter(|l| l.1 == 86).collect();
        if arrows != vec![(100, 86, (118, 100))] {
            return Err(format!("launch {arrows:?}"));
        }
        let s = steers(&run);
        if s.is_empty() || s.iter().any(|t| t.1 != 2 || t.3.0 <= 0) || s.windows(2).any(|w| w[1].2 > w[0].2) {
            return Err(format!("steer {s:?}"));
        }
        if !victims(&run).contains(&2) {
            return Err("no hit".into());
        }
        Ok(())
    })();
    check("guided on a unit", result, &run);

    // Guided Arrow past another monster.
    let run = ama_run(&[(110, 100), (118, 100)], &[(90, Select(22)), (93, Unit(ZOMBIE_GUID + 1))], &[(22, 1)], true, 200);
    let result = (|| {
        ported(&run)?;
        let f = hit_fns(&run);
        if !f.contains(&(10, Some(2), 4)) {
            return Err(format!("no pass at the first monster: {f:?}"));
        }
        let v = victims(&run);
        if v.contains(&2) || !v.contains(&3) {
            return Err(format!("victims {v:?}"));
        }
        if steers(&run).iter().any(|t| t.1 != 3) {
            return Err("steered at the wrong unit".into());
        }
        Ok(())
    })();
    check("guided past a monster", result, &run);

    // Guided Arrow at a point.
    let run = ama_run(&[(110, 108)], &[(90, Select(22)), (93, Point(118, 100))], &[(22, 1)], true, 400);
    let result = (|| {
        ported(&run)?;
        let arrows: Vec<_> = launches(&run.report).into_iter().filter(|l| l.1 == 86).collect();
        if arrows != vec![(100, 86, (118, 100))] {
            return Err(format!("launch {arrows:?}"));
        }
        let retargets: Vec<_> = run.report.ama.iter().filter_map(|e| if let AmaEvent::Retarget { frame, target, target_x, range, recalc, .. } = e { Some((*frame, *target, *target_x, *range, *recalc)) } else { None }).collect();
        if retargets.len() != 1 || (retargets[0].1, retargets[0].2, retargets[0].3, retargets[0].4) != (Some(2), 5, 128, true) {
            return Err(format!("retarget {retargets:?}"));
        }
        let s = steers(&run);
        if s.is_empty() || s.iter().any(|t| t.1 != 2 || t.0 < retargets[0].0) {
            return Err(format!("steer {s:?}"));
        }
        if !victims(&run).contains(&2) {
            return Err("no hit".into());
        }
        Ok(())
    })();
    check("guided at a point", result, &run);

    // Lightning Strike chain.
    let run = ama_run(&[(102, 100), (106, 100)], &[(90, Select(34)), (93, Unit(ZOMBIE_GUID))], &[(34, 1)], false, 200);
    let result = (|| {
        ported(&run)?;
        let bolts: Vec<(i32, i32)> = launches(&run.report).into_iter().filter(|l| l.1 == 232).map(|l| l.2).collect();
        if bolts != vec![(106, 100), (106, 100)] {
            return Err(format!("bolts {bolts:?}"));
        }
        if !victims(&run).contains(&3) {
            return Err("the chain missed 0x21".into());
        }
        Ok(())
    })();
    check("lightning strike chain", result, &run);

    // Immolation Arrow.
    let run = ama_run(&[(106, 100)], &[(90, Select(27)), (93, Unit(ZOMBIE_GUID))], &[(27, 1)], true, 200);
    let result = (|| {
        ported(&run)?;
        let patterns: Vec<_> = run.report.ama.iter().filter_map(|e| if let AmaEvent::Pattern { missile, cells, .. } = e { Some((*missile, cells.clone())) } else { None }).collect();
        if patterns.len() != 1 || patterns[0].0 != 230 || patterns[0].1.is_empty() {
            return Err(format!("pattern {patterns:?}"));
        }
        let cells = &patterns[0].1;
        let centre = cells.iter().fold((0, 0), |a, c| (a.0 + c.0, a.1 + c.1));
        let centre = (centre.0 / cells.len() as i32, centre.1 / cells.len() as i32);
        if cells.iter().any(|c| (c.0 - centre.0).pow(2) + (c.1 - centre.1).pow(2) > 9) {
            return Err(format!("cells outside radius 3 of {centre:?}"));
        }
        let clouds: Vec<(i32, i32)> = launches(&run.report).into_iter().filter(|l| l.1 == 230).map(|l| l.2).collect();
        if &clouds != cells {
            return Err(format!("clouds {clouds:?}"));
        }
        if !hit_fns(&run).iter().any(|f| f.0 == 9 && f.2 == 3) {
            return Err("no hit 9".into());
        }
        if !state_sent(&run.archer, 0, ARCHER_GUID, STATE_SKILLDELAY) || !state_sent(&run.observer, 0, ARCHER_GUID, STATE_SKILLDELAY) {
            return Err("no STATE_skilldelay on the streams".into());
        }
        Ok(())
    })();
    check("immolation arrow", result, &run);

    // Lightning Fury.
    let run = ama_run(&[(106, 100), (108, 102), (109, 98)], &[(90, Select(35)), (93, Unit(ZOMBIE_GUID))], &[(35, 1)], false, 200);
    let result = (|| {
        ported(&run)?;
        let sets: Vec<Vec<UnitId>> = run.report.ama.iter().filter_map(|e| if let AmaEvent::AtFrame { targets, .. } = e { Some(targets.clone()) } else { None }).collect();
        if sets.len() != 1 || sets[0].len() != 2 {
            return Err(format!("targets {sets:?}"));
        }
        let at = |u: UnitId| [(106, 100), (108, 102), (109, 98)][u as usize - 2];
        let want: Vec<(i32, i32)> = sets[0].iter().map(|&u| at(u)).collect();
        let subs: Vec<(i32, i32)> = launches(&run.report).into_iter().filter(|l| l.1 == 231).map(|l| l.2).collect();
        if subs != want {
            return Err(format!("sub-missiles {subs:?} want {want:?}"));
        }
        Ok(())
    })();
    check("lightning fury", result, &run);

    // Charged Strike.
    let run = ama_run(&[(102, 100)], &[(90, Select(24)), (93, Unit(ZOMBIE_GUID))], &[(24, 1)], false, 200);
    let result = (|| {
        ported(&run)?;
        let bolts = launches(&run.report).into_iter().filter(|l| l.1 == 215).count();
        if bolts != 3 {
            return Err(format!("{bolts} bolts"));
        }
        Ok(())
    })();
    check("charged strike", result, &run);

    // Dodge against a monster attacker.
    let run = ama_run_with(&[(102, 100)], &[], &[(13, 20)], true, 200, |config| {
        config.rules = attacker_rules();
        let unit = config.clients[0].client.unit.as_mut().unwrap();
        unit.hitpoints = 4000 << 8;
        unit.max_life = 4000 << 8;
    });
    let result = (|| {
        let dodges = casts(&run.observer, 13);
        if dodges == 0 || casts(&run.archer, 13) != dodges {
            return Err(format!("dodge casts: observer {dodges}, archer {}", casts(&run.archer, 13)));
        }
        let skill1 = run.report.events.iter().filter(|e| matches!(e, Event::Mode { unit: 0, mode: pmode::SKILL1, .. })).count();
        if skill1 != dodges {
            return Err(format!("{skill1} Skill1 modes for {dodges} casts"));
        }
        if run.report.events.iter().any(|e| matches!(e, Event::Mode { unit: 0, mode: pmode::DEAD, .. })) {
            return Err("the archer died".into());
        }
        Ok(())
    })();
    check("dodge", result, &run);

    assert!(fails.is_empty(), "{}", fails.join("\n\n"));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn area_scan_skills_reject_walled_in_town_and_out_of_reach_targets() {
    use crate::path::CollisionMap;

    let build_scene = |spawns: &[(u32, i32, i32, u32)], wall: Option<(i32, i32)>| {
        let mut client = placed_archer();
        client.room = Some(0);
        let game = Game { clients: vec![client], ..Default::default() };
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(90, 90, 18, 20, false));
        map.add_room(RoomGrid::new(108, 90, 14, 20, true));
        map.room_acts = vec![0, 0];
        map.adjacent = vec![vec![0, 1], vec![1, 0]];
        if let Some((wx, wy)) = wall {
            map.add_width(Some(0), wx, wy, 1, 4);
        }
        let mut rules = monster_rules(0, [200; 3]);
        rules.states = super::sorc::installed_states().clone();
        let specs: Vec<_> = spawns.iter().map(|&(guid, x, y, room)| SpawnSpec {
            guid, x, y, room, class: None, creation_level: None, seed: (1, 2),
        }).collect();
        let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &specs, Default::default(), map);
        area.st.map_rooms = true;
        area.st.combat.rules = Some(shared().rules.clone());
        area
    };

    // Strafe skips walled-off and in-town targets.
    {
        let mut area = build_scene(&[
            (ZOMBIE_GUID, 105, 100, 0),
            (ZOMBIE_GUID + 1, 109, 100, 1),
            (ZOMBIE_GUID + 2, 100, 104, 0),
        ], Some((103, 100)));
        let i = shared();
        let bow = item(i, b"sbw", WEAPON_GUID, &[]);
        let quiver = item(i, b"aqv", QUIVER_GUID, &[(cstat::QUANTITY, 50)]);
        equip(&mut area, bow, Some(quiver));
        area.st.combat.skill_levels.insert(0, [(26, 1)].into());
        area.st.units[0].set(cstat::MANA, 10_000);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.start_skill(0, None, 26, &arms);
            assert_eq!(ctx.st.combat.skill_params[&0][1..], [UNIT_MONSTER as i32, (ZOMBIE_GUID + 2) as i32]);
            ctx.dispatch_srvdofunc(0, 26, 1, 12);
            let aims: Vec<_> = ctx.st.combat.flights.values().map(|f| f.sp1).collect();
            assert_eq!(aims, vec![(100, 104)]);
            assert_eq!(ctx.st.combat.skill_params[&0][1..], [UNIT_MONSTER as i32, (ZOMBIE_GUID + 2) as i32]);
        });
    }

    // Guided Arrow leg-2 retarget skips walled-off and in-town targets.
    {
        let mut area = build_scene(&[
            (ZOMBIE_GUID, 105, 100, 0),
            (ZOMBIE_GUID + 1, 109, 100, 1),
            (ZOMBIE_GUID + 2, 100, 104, 0),
        ], Some((103, 100)));
        let clear = 3;
        area.with_ctx(|ctx| {
            let args = super::skill_sor::missile_args(86, 22, 1, Some((102, 100)), (106, 100));
            let guid = ctx.creating_missile(0, &args).unwrap();
            let f = ctx.st.combat.flights.get_mut(&guid).unwrap();
            f.target = None;
            f.target_xy = (2, pack_target_offset(6, 0));
            f.remaining = 0;
            assert_eq!(ctx.ama_hit_function(guid, None), Some(4));
            let f = &ctx.st.combat.flights[&guid];
            assert_eq!(f.target, Some(clear));
            assert_eq!(f.target_xy.0, 5);
        });
    }

    // Lightning Strike skips walled-off and in-town targets when bouncing.
    {
        let mut area = build_scene(&[
            (ZOMBIE_GUID, 101, 100, 0),
            (ZOMBIE_GUID + 1, 105, 100, 0),
            (ZOMBIE_GUID + 2, 109, 100, 1),
            (ZOMBIE_GUID + 3, 101, 103, 0),
        ], Some((103, 100)));
        javelin_setup(&mut area);
        area.st.combat.skill_levels.insert(0, [(34, 1)].into());
        area.st.units[0].set(cstat::MANA, 10_000);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.start_skill(0, Some(1), 34, &arms);
            ctx.player_mode_event(0, 1, 0);
            let bolts: Vec<_> = ctx.st.combat.flights.values().filter(|f| f.missile == 232).map(|f| f.sp1).collect();
            assert_eq!(bolts, vec![(101, 103)]);
        });
    }

    // Fury enforces melee reach (0x20003) and keeps a registered corpse for its queued swing.
    {
        let mut area = build_scene(&[
            (ZOMBIE_GUID, 102, 100, 0),
            (ZOMBIE_GUID + 1, 104, 100, 0),
            (ZOMBIE_GUID + 2, 109, 100, 1),
        ], None);
        let (in_reach, too_far) = (1, 2);
        area.st.units[0].class = 5;
        area.st.units[0].class_id = 5;
        area.st.combat.arms.insert(0, ctables::arms(&shared().anim, 5, None, None));
        area.st.combat.skill_levels.insert(0, [(248, 3)].into());
        area.st.combat.current_skill.insert(0, 248);
        area.with_ctx(|ctx| {
            assert!(HitHost::in_melee_range(ctx, 0, in_reach, 0));
            assert!(!HitHost::in_melee_range(ctx, 0, too_far, 0));
            // Verify too_far passes an unfiltered 0xa783 scan within melee_range + 4, so only
            // the 0x20000 melee-reach flag excludes it from Fury.
            let r = ctx.melee_range_plus_four(0);
            assert_eq!(ctx.find_next_unit_in_area(0, (0, 0), r, ZOMBIE_GUID).0, Some(too_far));

            // Living in_reach target: next swing stays on in_reach rather than picking too_far or in_town.
            ctx.set_skill_params(0, [3, UNIT_MONSTER as i32, ZOMBIE_GUID as i32]);
            ctx.dispatch_srvdofunc(0, 248, 3, 13);
            let hits: Vec<_> = ctx.st.events.iter().filter_map(|e| match e {
                Event::Hit { attacker: 0, victim, .. } => Some(*victim),
                _ => None,
            }).collect();
            assert_eq!(hits, vec![in_reach]);
            assert_eq!(ctx.st.combat.skill_params[&0], [2, UNIT_MONSTER as i32, ZOMBIE_GUID as i32]);

            // Freshly killed registered corpse still takes the queued swing, then finds no living replacement in reach.
            ctx.st.events.clear();
            ctx.um(in_reach).mode = mode::DEAD;
            ctx.um(in_reach).set(stat::HITPOINTS, 0);
            ctx.dispatch_srvdofunc(0, 248, 3, 13);
            let corpse_hits: Vec<_> = ctx.st.events.iter().filter_map(|e| match e {
                Event::Hit { attacker: 0, victim, .. } => Some(*victim),
                _ => None,
            }).collect();
            assert_eq!(corpse_hits, vec![in_reach]);
            assert_eq!(ctx.st.combat.skill_params[&0], [1, UNIT_MONSTER as i32, ZOMBIE_GUID as i32]);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guided_arrow_departed_target_and_zero_aim_preserve_costs() {
    // Target departs mid-windup with valid retained SP1 -> ground-point retarget mode (flag 2).
    {
        let mut area = area_with_zombie();
        area.st.rules.states = super::sorc::installed_states().clone();
        bow_setup(&mut area);
        area.st.combat.skill_levels.insert(0, [(22, 1)].into());
        area.st.combat.sorc.cursor.insert(0, (95, 98));
        area.st.units[0].path.walk_target = [110, 100];
        area.st.units[0].set(cstat::MANA, 10_000);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.start_skill(0, Some(1), 22, &arms);
            ctx.free_unit(1);
            ctx.player_mode_event(0, 2, 0);
            assert_eq!(ctx.u(0).target, None);
            assert_eq!(ctx.st.combat.flights.len(), 1);
            let f = ctx.st.combat.flights.values().next().unwrap();
            assert_eq!((f.missile, f.target, f.target_xy.0, f.sp1), (86, None, 2, (110, 100)));
            let arrows = ctx.st.combat.arms[&0].other.as_ref().unwrap().stat(cstat::QUANTITY);
            assert_eq!(arrows, 49);
        });
    }

    // Target departs mid-windup with zero SP1 -> do-func fails, arrow is NOT consumed.
    {
        let mut area = area_with_zombie();
        area.st.rules.states = super::sorc::installed_states().clone();
        bow_setup(&mut area);
        area.st.combat.skill_levels.insert(0, [(22, 1)].into());
        area.st.units[0].path.walk_target = [0, 0];
        area.st.units[0].set(cstat::MANA, 10_000);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.start_skill(0, Some(1), 22, &arms);
            let mana_after_start = ctx.u(0).stat(cstat::MANA);
            ctx.free_unit(1);
            ctx.player_mode_event(0, 2, 0);
            assert!(ctx.st.combat.flights.is_empty());
            let arrows = ctx.st.combat.arms[&0].other.as_ref().unwrap().stat(cstat::QUANTITY);
            assert_eq!(arrows, 50, "failed (0, 0) Guided Arrow must not consume an arrow");
            assert_eq!(ctx.u(0).stat(cstat::MANA), mana_after_start);
        });
    }

    // Zero cursor on release (including when mana is charged at do-time) spends neither arrow nor mana.
    {
        let mut area = area_with_zombie();
        area.st.rules.states = super::sorc::installed_states().clone();
        bow_setup(&mut area);
        let mut rules = shared().rules.clone();
        let mut skills = rules.skills.to_vec();
        skills[22].srvstfunc = 0;
        rules.skills = skills.into();
        area.st.combat.rules = Some(rules);
        area.st.combat.skill_levels.insert(0, [(22, 1)].into());
        area.st.combat.sorc.cursor.insert(0, (0, 0));
        area.st.units[0].set(cstat::MANA, 10_000);
        area.with_ctx(|ctx| {
            ctx.spawn_missile_function_at(0, 22, 1);
            assert!(ctx.st.combat.flights.is_empty());
            let arrows = ctx.st.combat.arms[&0].other.as_ref().unwrap().stat(cstat::QUANTITY);
            assert_eq!(arrows, 50);
            assert_eq!(ctx.u(0).stat(cstat::MANA), 10_000);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn strafe_and_fend_departed_target_and_strafe_corpse_volley() {
    // Strafe ignores a departed target at start, shoots a freshly killed corpse for the queued
    // volley arrow, then advances to the next living target.
    {
        let (mut area, ids) = super::summon_tests::class_area(0, &[(26, 1)], 500, &[(102, 100), (100, 102)]);
        let i = shared();
        let bow = item(i, b"sbw", WEAPON_GUID, &[]);
        let quiver = item(i, b"aqv", QUIVER_GUID, &[(cstat::QUANTITY, 50)]);
        equip(&mut area, bow, Some(quiver));
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.free_unit(ids[0]);
            ctx.start_skill(0, Some(ids[0]), 26, &arms);
            assert_eq!(ctx.st.combat.skill_params[&0][1..], [UNIT_MONSTER as i32, (ZOMBIE_GUID + 1) as i32]);
        });
    }
    {
        let (mut area, ids) = super::summon_tests::class_area(0, &[(26, 1)], 500, &[(102, 100), (100, 102)]);
        let i = shared();
        let bow = item(i, b"sbw", WEAPON_GUID, &[]);
        let quiver = item(i, b"aqv", QUIVER_GUID, &[(cstat::QUANTITY, 50)]);
        equip(&mut area, bow, Some(quiver));
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.start_skill(0, Some(ids[0]), 26, &arms);
            assert_eq!(ctx.st.combat.skill_params[&0][1..], [UNIT_MONSTER as i32, ZOMBIE_GUID as i32]);
            // Kill the queued target before the first volley arrow fires: the registered corpse
            // still receives this arrow before the volley cycles to the living second target.
            ctx.um(ids[0]).mode = mode::DEAD;
            ctx.um(ids[0]).set(stat::HITPOINTS, 0);
            ctx.dispatch_srvdofunc(0, 26, 1, 12);
            let aims: Vec<_> = ctx.st.combat.flights.values().map(|f| f.sp1).collect();
            assert_eq!(aims, vec![(102, 100)]);
            assert_eq!(ctx.st.combat.skill_params[&0][1..], [UNIT_MONSTER as i32, (ZOMBIE_GUID + 1) as i32]);
        });
    }

    // Fend ignores a departed target at start and falls back to the remaining living target.
    {
        let (mut area, ids) = super::summon_tests::class_area(0, &[(30, 1)], 500, &[(102, 100), (100, 102)]);
        javelin_setup(&mut area);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| {
            ctx.free_unit(ids[0]);
            ctx.start_skill(0, Some(ids[0]), 30, &arms);
            assert_eq!(ctx.st.combat.skill_params[&0], [1, UNIT_MONSTER as i32, (ZOMBIE_GUID + 1) as i32]);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hunger_and_mind_blast_skip_mana_cost_when_do_func_fails() {
    use super::skill_ass::AssEvent;
    use super::skill_druid::DruidEvent;

    const HUNGER: i32 = 242;
    const SHOCK_WEB: i32 = 256;
    const MIND_BLAST: i32 = 273;
    const MANA: i32 = 500 << 8;

    // Hunger (Druid, srvstfunc == 0, srvdofunc == 122): fails without a target and keeps mana.
    {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.rules.states = super::sorc::installed_states().clone();
        area.st.units[0].class = 5;
        area.st.units[0].class_id = 5;
        area.st.units[0].set(cstat::MANA, MANA);
        area.st.combat.arms.insert(0, ctables::arms(&shared().anim, 5, None, None));
        area.st.combat.skill_levels.insert(0, [(HUNGER, 1)].into());
        area.with_ctx(|ctx| {
            ctx.um(0).target = None;
            ctx.spawn_missile_function_at(0, HUNGER, 1);
            assert!(ctx.st.combat.druid.log.iter().any(|e| matches!(e, DruidEvent::Skill { unit: 0, skill: HUNGER, func: 122, ok: false, .. })));
            assert_eq!(ctx.u(0).stat(cstat::MANA), MANA, "failed Hunger must not spend mana");

            ctx.um(0).target = Some(1);
            ctx.spawn_missile_function_at(0, HUNGER, 1);
            assert!(ctx.st.combat.druid.log.iter().any(|e| matches!(e, DruidEvent::Skill { unit: 0, skill: HUNGER, func: 122, ok: true, .. })));
            assert!(ctx.u(0).stat(cstat::MANA) < MANA, "successful Hunger must spend mana");
        });
    }

    // Mind Blast (51) and Shock Web (43) (Assassin, srvstfunc == 0): fail on (0, 0) aim without spending mana.
    for (skill_id, func) in [(MIND_BLAST, 51), (SHOCK_WEB, 43)] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.rules.states = super::sorc::installed_states().clone();
        area.st.units[0].class = 6;
        area.st.units[0].class_id = 6;
        area.st.units[0].set(cstat::MANA, MANA);
        area.st.combat.arms.insert(0, ctables::arms(&shared().anim, 6, None, None));
        area.st.combat.skill_levels.insert(0, [(skill_id, 1)].into());
        area.with_ctx(|ctx| {
            ctx.um(0).target = None;
            ctx.st.combat.sorc.cursor.insert(0, (0, 0));
            ctx.spawn_missile_function_at(0, skill_id, 1);
            assert!(ctx.st.combat.ass.log.iter().any(|e| matches!(e, AssEvent::Skill { unit: 0, skill, func: f, ok: false, .. } if *skill == skill_id && *f == func)));
            assert_eq!(ctx.u(0).stat(cstat::MANA), MANA, "failed skill {skill_id} must not spend mana");

            ctx.st.combat.sorc.cursor.insert(0, (105, 100));
            ctx.spawn_missile_function_at(0, skill_id, 1);
            assert!(ctx.st.combat.ass.log.iter().any(|e| matches!(e, AssEvent::Skill { unit: 0, skill, func: f, ok: true, .. } if *skill == skill_id && *f == func)));
            assert!(ctx.u(0).stat(cstat::MANA) < MANA, "successful skill {skill_id} must spend mana");
        });
    }
}
