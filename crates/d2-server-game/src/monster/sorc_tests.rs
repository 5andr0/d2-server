//! Sorceress skill calculations, defensive events and casting over TCP.

use super::*;

/// Prints the installed Sorceress skill rows (36..=65) and their missiles.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_sorceress_rows() {
    let rules = &shared().rules;
    let mut missiles = std::collections::BTreeSet::new();
    for id in 36..=65usize {
        let s = &rules.skills[id];
        println!("skill {id} {s:?}");
        missiles.extend(s.srvmissile.iter().filter(|&&m| m >= 0).map(|&m| m as usize));
    }
    let mut queue: Vec<usize> = missiles.iter().copied().collect();
    while let Some(m) = queue.pop() {
        let r = &rules.missiles[m];
        for n in r.sub_missile.iter().chain(&r.hit_sub_missile).filter(|&&n| n >= 0) {
            if missiles.insert(*n as usize) {
                queue.push(*n as usize);
            }
        }
    }
    for m in missiles {
        println!("missile {m} {:?}", rules.missiles[m]);
    }
}

use std::collections::BTreeMap;

use super::skill_sor::{self, Other, SorcEvent};
use super::summon::montype;
use crate::monster::ai::UNIT_MONSTER;
use crate::monster::live::STATE_COLD;

// Damage, timing and missile calculations.

/// Distance adds the longer axis to half the shorter, rounding down.
#[test]
fn sorc_distance_to_xy_vectors() {
    assert_eq!(skill_sor::distance_to_xy((100, 100), (106, 103)), 7);
    assert_eq!(skill_sor::distance_to_xy((0, 0), (-5, 5)), 7);
    assert_eq!(skill_sor::distance_to_xy((10, 10), (10, 6)), 4);
}

/// The next tick falls one frame past an interval boundary. The minimum interval is five frames.
#[test]
fn sorc_periodic_frame_vectors() {
    assert_eq!(skill_sor::periodic_frame(93, 25), 101);
    assert_eq!(skill_sor::periodic_frame(93, 3), 96);
    assert_eq!(skill_sor::periodic_frame(1, 25), 26);
    assert_eq!(skill_sor::periodic_frame(101, 25), 126);
}

/// Static Field drains a percentage of current life and stops at the difficulty floor.
#[test]
fn sorc_static_drain_vectors() {
    assert_eq!(skill_sor::static_drain(100 << 8, 100 << 8, 0, 25, 0), Some(25 << 8));
    assert_eq!(skill_sor::static_drain(40 << 8, 100 << 8, 0, 25, 50), None);
    assert_eq!(skill_sor::static_drain(60 << 8, 100 << 8, 0, 25, 50), Some(15 << 8));
    assert_eq!(skill_sor::static_drain(1 << 8, 100 << 8, 0, 25, 0), Some(0));
    assert_eq!(skill_sor::static_drain(0x80, 100 << 8, 0, 25, 0), None);
    assert_eq!(skill_sor::static_drain(100 << 8, 100 << 8, 0x1000, 1, 0), Some(0x1000));
}

/// Energy Shield absorbs at most the available mana budget. A ratio of 32 costs two mana per
/// point absorbed.
#[test]
fn sorc_mana_absorb_vectors() {
    let (mut phys, mut fire, mut cold) = (1000, 0, 200);
    assert_eq!(skill_sor::mana_absorb(&mut [&mut phys, &mut fire, &mut cold], 5000, 75, 32), (900, 3200));
    assert_eq!((phys, fire, cold), (250, 0, 50));
    let mut phys = 1000;
    assert_eq!(skill_sor::mana_absorb(&mut [&mut phys], 100, 100, 32), (50, 0));
    assert_eq!(phys, 950);
}

/// Check missile rotation, frame timing and movement calculations.
#[test]
fn sorc_missile_function_vectors() {
    assert_eq!(missile_fns::nova_turn((10, 4)), (3, 7));
    assert_eq!(missile_fns::nova_turn((-3, 5)), (-4, 1));
    assert_eq!(missile_fns::orb_index(-70, 60), (6, 2));
    assert_eq!(missile_fns::orb_index(130, 0), (2, 2));
    let mut row = SkillRow::default();
    row.param[2..4].copy_from_slice(&[10, 2]);
    assert_eq!(missile_fns::bolt_speed(&row, 3), 14);
    assert_eq!(missile_fns::bolt_speed(&row, 0), 0);
    for (collide, mask) in [0, 0x84, 0x104, 0x184, 0, 0x104, 4, 0x40, 0x185].into_iter().enumerate() {
        assert_eq!(missile_fns::collide_mask(&MissileRow { collide_type: collide as i32, ..MissileRow::default() }), mask);
    }
}

/// Periodic offsets restart the seed at `(x + elapsed, 666)` before drawing both coordinates.
#[test]
fn sorc_periodic_random_vectors() {
    let (seed, offsets) = missile_fns::periodic_random_offsets(106, 4, 3);
    assert_eq!((offsets, seed.words()), ((-2, -1), (3738731629, 1576718306)));
    let (seed, offsets) = missile_fns::periodic_random_offsets(200, 17, 5);
    assert_eq!((offsets, seed.words()), ((3, 1), (3243098509, 911900921)));
}

/// Check the difficulty table's Static Field floors at 0x40 and freeze divisors at 0x14.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorc_installed_columns() {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let difficulty = archives.read(DIFFICULTYLEVELS_MEMBER).unwrap().unwrap().bytes;
    let columns: Vec<(i32, i32)> = (0..3)
        .map(|d| {
            let c = skill_sor::difficulty_columns(&difficulty, d).unwrap();
            (c.static_field_min, c.freeze_divisor)
        })
        .collect();
    println!("difficulty columns (StaticFieldMin, MonsterFreezeDivisor): {columns:?}");
    assert_eq!(columns.iter().map(|c| c.0).collect::<Vec<_>>(), vec![0, 33, 50]);
    assert!(columns.iter().all(|c| c.1 > 0));
    let rules = &shared().rules.sorc;
    let g = &rules.state_groups;
    println!("armor groups {} {} {}", g[10], g[88], g[20]);
    assert!(g[10] > 0 && g[10] == g[88] && g[10] == g[20]);
    assert!(rules.level_teleport.len() > 100 && rules.level_teleport.iter().all(|&t| t <= 2));
    assert_eq!(rules.level_teleport[2], 1);
}

/// Check level-one recovery and mastery bonuses from the passive formulas.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorc_passives_set_their_stats() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.skill_levels.insert(0, [(37, 1), (61, 1), (63, 1), (65, 1)].into());
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    assert_eq!([27, 329, 330, 335].map(|id| area.st.units[0].stat(id)), [30, 30, 50, 20]);
}

/// Trigger armor and shield events on a player after casting.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorc_armor_and_shield_procs() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    // Set cold effect to -50 because nonnegative values prevent freezing.
    area.st.rules.class.cold_effect = [-50; 3];
    area.st.combat.skill_levels.insert(0, [(40, 1), (50, 1), (58, 1), (60, 1)].into());
    area.st.units[0].set(cstat::MANA, 5000);
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    let events = |area: &Area| -> Vec<(u8, i32)> {
        area.st.combat.sorc.unit_events.get(&0).map(|l| l.iter().map(|e| (e.kind, e.func)).collect()).unwrap_or_default()
    };
    area.with_ctx(|ctx| ctx.sorc_do(0, 40, 1));
    assert!(area.st.units[0].states.get(10), "frozen armor state");
    assert_eq!(events(&area), vec![(1, 2)]);
    let mut hit = Damage { phys: 0x400, ..Damage::default() };
    assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, 0, Other::Unit(z), Some(&mut hit))), 1);
    assert!(area.st.units[z as usize].states.get(skill_sor::STATE_FREEZE), "{:?}", area.st.combat.sorc.log);
    assert!(area.st.combat.sorc.log.iter().any(|e| matches!(e, SorcEvent::Freeze { victim, .. } if *victim == z)));

    area.with_ctx(|ctx| ctx.sorc_do(0, 50, 1));
    assert!(!area.st.units[0].states.get(10) && area.st.units[0].states.get(88));
    assert_eq!(events(&area), vec![(3, 3)]);
    let before = area.st.events.len();
    assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(3, 0, Other::Unit(z), None)), 1);
    let shiver: Vec<_> = area.st.events[before..].iter().filter(|e| matches!(e, Event::Hit { attacker: 0, .. })).collect();
    assert!(matches!(shiver.as_slice(), [Event::Hit { result, .. }] if result & 0x4001 == 0x4001), "{shiver:?}");

    area.with_ctx(|ctx| ctx.sorc_do(0, 60, 1));
    assert!(!area.st.units[0].states.get(88) && area.st.units[0].states.get(20));
    assert_eq!(events(&area), vec![(0, 1)]);

    area.with_ctx(|ctx| ctx.sorc_do(0, 58, 1));
    assert!(area.st.units[0].states.get(30));
    assert_eq!(events(&area), vec![(11, 24), (0, 1)]);
    let mut hit = Damage { phys: 0x1000, ..Damage::default() };
    assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, Other::Unit(z), Some(&mut hit))), 1);
    let mana = area.st.units[0].stat(cstat::MANA);
    assert!(hit.phys < 0x1000 && mana < 5000, "{hit:?} {mana}");
    assert!(area.st.combat.sorc.log.iter().any(|e| matches!(e, SorcEvent::Absorb { absorbed, mana: m, .. } if *absorbed == 0x1000 - hit.phys && *m == mana)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn energy_shield_flashes_toward_the_attacker_only_on_absorption() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.skill_levels.insert(0, [(58, 1)].into());
    area.st.units[0].set(cstat::MANA, 5000);
    let z = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap().id;
    area.with_ctx(|ctx| ctx.sorc_do(0, 58, 1));
    let hit = |area: &mut Area, source, phys| {
        let mut damage = Damage { phys, ..Damage::default() };
        assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(11, 0, source, Some(&mut damage))), 1);
    };
    hit(&mut area, Other::Unit(z), 0);
    hit(&mut area, Other::None, 0x400);
    assert!(area.st.combat.overlays.is_empty());

    let base = shared().rules.skills[58].prgoverlay as u16;
    hit(&mut area, Other::Unit(z), 0x400);
    assert_eq!(area.st.combat.overlays.get(&0), Some(&(base + 7)));
    area.st.units[z as usize].pos = (98, 100);
    area.st.units[0].set(cstat::MANA, 2);
    hit(&mut area, Other::Unit(z), 0x400);
    assert_eq!(area.st.combat.overlays.get(&0), Some(&(base + 3)));
    assert!(!area.st.units[0].states.get(30));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn frozen_armor_shows_the_attackers_overlay_to_both_players() {
    use crate::egress::frame::{Game, STATE_IN_GAME};

    let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Game::default() };
    for client in &mut game.clients {
        client.connection_state = STATE_IN_GAME;
        client.room = Some(1);
        client.adjacent_rooms = vec![1];
    }
    let mut area = Area::new(monster_rules(1, [8, 8, 8]), &game, &[archer_spec(), observer_spec()], &[]);
    area.st.combat.rules = Some(shared().rules.clone());
    let armor = &shared().rules.skills[40];
    assert_eq!(armor.cltoverlaya, 0x2A);
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.set_aura_events(1, 40, 1, armor);
        let mut hit = Damage::default();
        assert_eq!(ctx.dispatch_sorc_events(1, 1, Other::Unit(0), Some(&mut hit)), 0);
        assert!(ctx.st.combat.overlays.is_empty());
        hit.phys = 0x400;
        assert_eq!(ctx.dispatch_sorc_events(1, 1, Other::Unit(0), Some(&mut hit)), 1);
    });
    area.link_dirty_units(&mut game);
    for client in [0, 1] {
        area.send_unit_updates(&mut game, client, (0, 0), &mut |_, _, _, _| Vec::new());
        let packets = super::amazon_summons::take_packets(&mut game, client);
        let overlays: Vec<_> = packets.into_iter().filter(|p| p[0] == 0x11).collect();
        assert_eq!(overlays, [overlay_packet(0, ARCHER_GUID, armor.cltoverlaya as u16)]);
    }
}

/// Promoting the same monster class to unique changes Frozen Armor from freeze to chill.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorc_frozen_armor_chills_a_promoted_unique() {
    for promoted in [false, true] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.rules.class.cold_effect = [-50; 3];
        area.st.combat.skill_levels.insert(0, [(40, 1)].into());
        let z = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap().id;
        if promoted {
            assert!(area.promote_monster_to_unique(z, |_| {}, |_, _| false));
        }
        assert!(!area.with_ctx(|ctx| ctx.marked_boss(z)));
        assert_eq!(area.monster_type_flags(z) & montype::UNIQUE != 0, promoted);
        area.with_ctx(|ctx| ctx.sorc_do(0, 40, 1));
        let mut hit = Damage { phys: 0x400, ..Damage::default() };
        assert_eq!(area.with_ctx(|ctx| ctx.dispatch_sorc_events(1, 0, Other::Unit(z), Some(&mut hit))), 1);
        let states = &area.st.units[z as usize].states;
        assert_eq!(states.get(STATE_COLD), promoted, "promoted={promoted}");
        assert_eq!(states.get(skill_sor::STATE_FREEZE), !promoted, "promoted={promoted}");
        assert_eq!(area.st.combat.overlays.get(&z).copied(), Some(shared().rules.skills[40].cltoverlaya as u16));
    }
}

/// Other monster type bits alone do not confer the unique monster's freeze protection.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorc_freeze_checks_only_the_unique_type_bit() {
    for (flags, chilled) in [
        (montype::SUPERUNIQUE, false),
        (montype::CHAMPION, false),
        (montype::MINION, false),
        (montype::UNIQUE, true),
        (montype::CHAMPION | montype::UNIQUE, true),
    ] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.rules.class.cold_effect = [-50; 3];
        area.with_ctx(|ctx| {
            ctx.set_monster_data_flags(1, flags, true);
            ctx.apply_freeze(0, 50, 1);
        });
        let states = &area.st.units[1].states;
        assert_eq!(states.get(STATE_COLD), chilled, "flags={flags:#x}");
        assert_eq!(states.get(skill_sor::STATE_FREEZE), !chilled, "flags={flags:#x}");
    }
}

/// Burning reduces life regeneration until expiry. A weaker burn leaves the stronger rate intact.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorc_burning_sets_negative_regen() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.with_ctx(|ctx| ctx.apply_burning(0, 10, 50, z));
    assert!(area.st.units[z as usize].states.get(skill_sor::STATE_BURNING));
    assert_eq!(area.st.units[z as usize].stat(74), -10);
    area.with_ctx(|ctx| ctx.apply_burning(0, 5, 50, z));
    assert_eq!(area.st.units[z as usize].stat(74), -10);
    area.with_ctx(|ctx| ctx.apply_burning(0, 20, 50, z));
    assert_eq!(area.st.units[z as usize].stat(74), -20);
    assert!(area.st.combat.sorc.log.iter().any(|e| matches!(e, SorcEvent::Burn { victim, .. } if *victim == z)));
}

// ---- TCP: a scripted Sorceress against the idle zombie ----

#[derive(Clone, Copy, Debug)]
enum Aim {
    Zombie,
    At(i32, i32),
}

struct SorcRun {
    /// Messages received by the casting Sorceress.
    own: Vec<Vec<u8>>,
    observer: Vec<Vec<u8>>,
    report: EncounterReport,
}

/// One Sorceress encounter: class 1 at (100, 100) with mana 120, no weapon (`SOSCHTH`), the
/// skill at `level` (and `extra` levels) selected on the left at frame 90, one cast per aim
/// every 25 frames from frame 93 (0x06 on the zombie or 0x05 at a point); the zombie (life 2000
/// fixture, so no skill kills it: a 0x06 on a dead target is dropped) at `zombie_x`, with the
/// installed states.txt send flags; 300 frames.
fn sorc_run(skill_id: u16, level: i32, aims: &[Aim], zombie_x: i32, extra: &[(i32, i32)]) -> SorcRun {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 2000, None);
    config.rules.states = installed_states().clone();
    // Set the fixture zombie's attackable flag so aura filter 0x80 accepts it.
    config.rules.class.flags2 |= 1 << 9;
    config.frames = 300;
    config.spawns[0].x = zombie_x;
    // Fixture MonStats ColdEffect -50 (the freeze needs a negative value).
    config.rules.class.cold_effect = [-50; 3];
    let client = &mut config.clients[0].client;
    client.class = 1;
    client.char_name = b"Sorc".to_vec();
    let unit = client.unit.as_mut().unwrap();
    unit.mana = 120 << 8;
    unit.max_mana = 120 << 8;
    let mut script = logon(1, b"Sorc");
    script.push(0x3C);
    script.extend(skill_id.to_le_bytes());
    script.extend(0x8000u16.to_le_bytes());
    script.extend(u32::MAX.to_le_bytes());
    config.commands = vec![(90, Command::SelectSkill { client: 0 })];
    for (k, aim) in aims.iter().enumerate() {
        let frame = 93 + 25 * k as u32;
        match *aim {
            Aim::Zombie => {
                config.commands.push((frame, Command::LeftSkillOnUnit { client: 0 }));
                script.push(0x06);
                script.extend(1u32.to_le_bytes());
                script.extend(ZOMBIE_GUID.to_le_bytes());
            }
            Aim::At(x, y) => {
                config.commands.push((frame, Command::LeftSkillOnLocation { client: 0 }));
                script.push(0x05);
                script.extend((x as u16).to_le_bytes());
                script.extend((y as u16).to_le_bytes());
            }
        }
    }
    let mut levels: BTreeMap<i32, i32> = extra.iter().copied().collect();
    levels.insert(i32::from(skill_id), level);
    let (own, observer, report) = serve_script(config, script, move |area| {
        let i = shared();
        area.st.combat.rules = Some(i.rules.clone());
        area.st.combat.arms.insert(0, ctables::arms(&i.anim, 1, None, None));
        area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
        area.st.combat.skill_levels.insert(0, levels);
        // The Blood Moor (levels.txt Teleport 1).
        area.st.combat.level_id = 2;
    });
    SorcRun { own: packets(&own), observer: packets(&observer), report }
}

/// The installed states.txt / itemstatcost.txt state rules (the fixture's are all zero).
pub(super) fn installed_states() -> &'static StateRules {
    static STATES: std::sync::OnceLock<StateRules> = std::sync::OnceLock::new();
    STATES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
        let (states, cost) = (read(crate::monster::states::STATES_MEMBER), read(crate::monster::states::ITEMSTATCOST_MEMBER));
        StateRules::parse(&states, &cost).unwrap()
    })
}

/// The observer's 0x4C / 0x4D casts of the Sorceress (guid 1) with the skill.
fn casts(run: &SorcRun, skill_id: u16) -> usize {
    run.observer
        .iter()
        .filter(|p| matches!(p[0], 0x4C | 0x4D) && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes())
        .count()
}

/// The missiles the Sorceress (unit 0) launched with the id.
fn launched(run: &SorcRun, missile: usize) -> usize {
    launches(&run.report).iter().filter(|l| l.1 == missile).count()
}

/// A 0xA7 / 0xA8 state set of the unit on the observer's stream.
fn state_sent(run: &SorcRun, unit_type: u8, guid: u32, state: u8) -> bool {
    run.observer.iter().any(|p| {
        p.len() >= 7
            && p[1] == unit_type
            && p[2..6] == guid.to_le_bytes()
            && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p.len() > 7 && p[7] == state))
    })
}

fn sorc_events(run: &SorcRun, pick: impl Fn(&SorcEvent) -> bool) -> usize {
    run.report.sorc.iter().filter(|e| pick(e)).count()
}

/// Run a TCP encounter per castable Sorceress skill. Check unit and point casts from the
/// observer's stream.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sorceress_skills_cast_on_a_live_zombie() {
    use Aim::{At, Zombie};
    let mut fails: Vec<String> = Vec::new();
    let mut check = |skill: u16, ok: bool, what: &str, run: &SorcRun| {
        if !ok {
            let unported: Vec<&str> = run.report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect();
            let modes: Vec<(u32, u32)> = run.report.events.iter().filter_map(|e| if let Event::Mode { frame, unit: 0, mode } = e { Some((*frame, *mode)) } else { None }).collect();
            fails.push(format!(
                "skill {skill}: {what}\n  launches {:?}\n  sorc {:?}\n  unported {unported:?}\n  modes {modes:?}\n  mana {:?}\n  states {:02x?} nosend(1) {}",
                launches(&run.report).iter().map(|l| (l.0, l.1)).take(40).collect::<Vec<_>>(),
                run.report.sorc,
                run.report.final_mana,
                run.observer.iter().filter(|p| matches!(p[0], 0xA7..=0xAA)).collect::<Vec<_>>(),
                installed_states().flag(1, crate::monster::states::flag::NOSEND)
            ));
        }
    };
    let freeze = |run: &SorcRun| sorc_events(run, |e| matches!(e, SorcEvent::Freeze { .. }));
    let z5 = [Zombie; 5];

    // Each missile cast produces one primary missile. At 25 mana per cast, 120 mana covers four
    // Frozen Orbs.
    for (skill, missile) in [(36u16, 58usize), (39, 59), (45, 91), (47, 62), (55, 96), (64, 260)] {
        let aims = if skill == 64 { 4 } else { 5 };
        let run = sorc_run(skill, 1, &z5[..aims], 106, &[]);
        // Level-one Frozen Orb rejects casts within its 25-frame delay with code 8.
        let (allowed, delay_only) = delay_gated(&run.report, i32::from(skill));
        let n = if skill == 64 { allowed } else { aims };
        check(skill, n > 0 && delay_only && casts(&run, skill) == n, &format!("{n} casts on the observer"), &run);
        check(skill, launched(&run, missile) == n, &format!("{n} launches of {missile}"), &run);
        check(skill, !hits(&run.report).is_empty(), "a hit on the zombie", &run);
        if matches!(skill, 45 | 55) {
            check(skill, freeze(&run) > 0, "a freeze", &run);
            check(skill, state_sent(&run, 1, ZOMBIE_GUID, skill_sor::STATE_FREEZE as u8), "the zombie's freeze state on the wire", &run);
        }
        if skill == 64 {
            check(skill, launched(&run, 261) > 0, "Frozen Orb bolts (261)", &run);
            check(skill, launched(&run, 262) > 0, "Frozen Orb nova (262)", &run);
        }
    }
    // Charged Bolt (do 17): at least one bolt per cast.
    let run = sorc_run(38, 1, &z5, 106, &[]);
    check(38, casts(&run, 38) == 5, "5 casts", &run);
    check(38, launched(&run, 56) >= 5, "bolts 56", &run);
    // Lightning and Chain Lightning reject requests during an uninterruptible sequence.
    for (skill, missile, func) in [(53u16, 93usize, 26), (49, 98, 0)] {
        let run = sorc_run(skill, 1, &z5, 106, &[]);
        let dos = if func == 0 { casts(&run, skill) } else { sorc_events(&run, |e| matches!(e, SorcEvent::Skill { func: f, ok: true, .. } if *f == func)) };
        check(skill, casts(&run, skill) > 0, "a cast on the observer", &run);
        check(skill, dos > 0 && launched(&run, missile) == dos, &format!("one {missile} per do ({dos})"), &run);
    }
    // Inferno's first tick primes the channel. Delayed animation events launch subsequent
    // missiles.
    let run = sorc_run(41, 1, &z5, 106, &[]);
    check(41, sorc_events(&run, |e| matches!(e, SorcEvent::Skill { func: 11, ok: true, .. })) > 0, "the Inferno start", &run);
    check(41, sorc_events(&run, |e| matches!(e, SorcEvent::Skill { func: 19, .. })) > 0, "the Inferno tick", &run);
    // Telekinesis (do 21) on the zombie: the knockback hit.
    let run = sorc_run(43, 1, &z5, 106, &[]);
    check(43, casts(&run, 43) == 5, "5 casts", &run);
    check(43, !hits(&run.report).is_empty(), "a hit on the zombie", &run);
    // Novas (do 22) at the Sorceress's cell: the ring missile.
    for (skill, missile) in [(44u16, 119usize), (48, 90)] {
        let run = sorc_run(skill, 1, &[At(100, 100); 3], 103, &[]);
        check(skill, casts(&run, skill) == 3, "3 casts", &run);
        check(skill, launched(&run, missile) >= 3, &format!("ring missiles {missile}"), &run);
        check(skill, !hits(&run.report).is_empty(), "a nova hit", &run);
    }
    // Static Field (do 20) with the zombie in range.
    let run = sorc_run(42, 1, &[At(100, 100); 2], 103, &[]);
    check(42, casts(&run, 42) == 2, "2 casts", &run);
    check(42, sorc_events(&run, |e| matches!(e, SorcEvent::StaticField { drain, .. } if *drain > 0)) > 0, "a static drain", &run);
    // Armors, Blaze, Enchant, Energy Shield, Thunder Storm: the aura state on the Sorceress.
    for (skill, state) in [(40u16, 10u8), (50, 88), (60, 20), (46, 13), (52, 16), (58, 30), (57, 38)] {
        let run = sorc_run(skill, 1, &[At(100, 100)], 106, &[]);
        check(skill, casts(&run, skill) == 1, "1 cast", &run);
        check(skill, state_sent(&run, 0, ARCHER_GUID, state), &format!("state {state} on the wire"), &run);
        if skill == 57 {
            check(skill, sorc_events(&run, |e| matches!(e, SorcEvent::Periodic { .. })) > 0, "the periodic timer", &run);
            let strikes = sorc_events(&run, |e| matches!(e, SorcEvent::ThunderStrike { target: Some(_), .. }));
            check(skill, strikes > 0, "a strike on the zombie", &run);
            // Each Thunder Storm strike sends 0xA3 with skill 57 and parameter zero.
            let mut want = vec![0xA3, 0];
            want.extend(57u16.to_le_bytes());
            want.extend(1u16.to_le_bytes());
            want.push(0);
            want.extend(ARCHER_GUID.to_le_bytes());
            want.push(1);
            want.extend(ZOMBIE_GUID.to_le_bytes());
            want.extend([0u8; 8]);
            let sent = |s: &[Vec<u8>]| s.iter().filter(|p| **p == want).count();
            let other = |s: &[Vec<u8>]| s.iter().filter(|p| p[0] == 0xA3 && **p != want).count();
            let (seen, own) = (sent(&run.observer), sent(&run.own));
            check(skill, seen == strikes && own == strikes && other(&run.observer) + other(&run.own) == 0, &format!("one 0xA3 per strike on both streams ({strikes}: {seen} / {own})"), &run);
        }
    }
    // Fire Wall creates two spreading missiles and a centre missile. Meteor and Blizzard place
    // one missile at the target. Stationary Blizzard shards check a width of two for collisions.
    for (skill, maker, per_cast, sub) in [(51u16, 68usize, 2usize, 69usize), (56, 101, 1, 240), (59, 158, 1, 159)] {
        let run = sorc_run(skill, 1, &[At(106, 100); 3], 106, &[]);
        // Fire Wall, Meteor and Blizzard have level-one delays of 35, 30 and 45 frames. Requests
        // 25 frames apart can fall inside the delay.
        let (n, delay_only) = delay_gated(&run.report, i32::from(skill));
        check(skill, n > 0 && delay_only && casts(&run, skill) == n, &format!("{n} casts"), &run);
        check(skill, launched(&run, maker) == n * per_cast, &format!("{} launches of {maker}", n * per_cast), &run);
        check(skill, launched(&run, sub) > 0, &format!("sub-missiles {sub}"), &run);
        check(skill, !hits(&run.report).is_empty(), "a hit on the zombie", &run);
    }
    // Teleport (do 27): three hops; each 0x15 carries the cell, each hop starts at the last.
    let hops = [(110, 96), (104, 108), (100, 100)];
    let run = sorc_run(54, 1, &hops.map(|(x, y)| At(x, y)), 106, &[]);
    check(54, casts(&run, 54) == 3, "3 casts", &run);
    let moves: Vec<((i32, i32), (i32, i32))> = run.report.sorc.iter().filter_map(|e| if let SorcEvent::Teleport { from, to, .. } = e { Some((*from, *to)) } else { None }).collect();
    let want: Vec<_> = [(100, 100), (110, 96), (104, 108)].into_iter().zip(hops).collect();
    check(54, moves == want, &format!("hops {moves:?}"), &run);
    for (x, y) in hops {
        let mut wire = vec![0x15, 0];
        wire.extend(ARCHER_GUID.to_le_bytes());
        wire.extend((x as u16).to_le_bytes());
        wire.extend((y as u16).to_le_bytes());
        check(54, run.observer.iter().any(|p| p.starts_with(&wire)), &format!("0x15 to ({x}, {y})"), &run);
    }
    // Check the visible Hydra cast separately from head creation.
    let run = sorc_run(62, 1, &[At(104, 100)], 106, &[]);
    check(62, casts(&run, 62) == 1, "1 cast", &run);

    assert!(fails.is_empty(), "{} failing verdicts\n{}", fails.len(), fails.join("\n"));
}
