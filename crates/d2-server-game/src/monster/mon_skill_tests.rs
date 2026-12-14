//! Monster skill lists, animation modes, sequences and effects.
//!
//! Use installed rows and calculate seed expectations with `low * 0x6AC690C5 + high`.

use super::*;

use std::collections::{BTreeMap, BTreeSet};

use super::summon_tests::{Run, Step, class_area, diag, katars, no_arms, session_check, session_with, spawns, summon_classes, units_of, wire_positions};
use crate::monster::live::{EVENT_AI_THINK, STATE_FREEZE};
use crate::monster::live::combat::mon_skill as ms;

/// Advance the seed word pair.
fn roll(seed: &mut (u32, u32)) -> u32 {
    let z = u64::from(seed.0) * 0x6AC6_90C5 + u64::from(seed.1);
    *seed = (z as u32, (z >> 32) as u32);
    seed.0
}

/// Seed each missile with target x plus index. A roll of at least 20 out of 100 selects path type
/// 10.
#[test]
fn randomize_missile_path_roll_vectors() {
    let pinned = [(100, 0, 0xB590_8F8E, 41, true), (100, 1, 0x2057_2053, 42, false), (100, 2, 0x8B1D_B118, 42, false), (100, 3, 0xF5E4_41DD, 42, true), (57, 0, 0xC636_3E77, 23, false), (57, 1, 0x30FC_CF3C, 24, true)];
    for (x, index, low, high, random) in pinned {
        let (seed, got) = ms::random_path_roll(x, index);
        assert_eq!((seed.words(), got), ((low, high), random), "x {x} index {index}");
    }
    for x in [-3i32, 0, 1, 255, 0x1234, 25_000] {
        for index in 0..8 {
            let mut s = (x.wrapping_add(index) as u32, 666);
            let draw = roll(&mut s);
            let (seed, got) = ms::random_path_roll(x, index);
            assert_eq!((seed.words(), got), (s, draw % 100 >= 0x14), "x {x} index {index}");
        }
    }
}

/// Encode AI skill handles as `(unit + 1) << 16 | skill`. Zero means no skill.
#[test]
fn skill_handles_round_trip() {
    assert_eq!(ms::handle(0, 47), 0x1_002F);
    assert_eq!(ms::handle(5, 0x1FF), 0x6_01FF);
    assert_eq!(ms::decode(0x6_01FF), Some((5, 0x1FF)));
    assert_eq!(ms::decode(0), None);
    assert_eq!(ms::decode(0xFFFF), None);
}

/// The installed MonStats table.
fn monstats() -> crate::monster::monstats::MonStatsTable {
    let c = summon_classes();
    crate::monster::monstats::MonStatsTable::parse(&c.monstats, &c.monstats2).unwrap()
}

/// First Fallen Shaman row with AI 13.
fn shaman_class() -> i32 {
    let table = monstats();
    (0..table.len() as i32).find(|&id| table.ai(id).is_some_and(|r| r.ai == 13)).expect("a Fallen Shaman row")
}

/// The Fallen Shaman's class rules (`ClassTables::rules`, normal, expansion, multiplayer).
fn shaman_rules() -> Rules {
    installed_rules(shaman_class())
}

/// One installed class's rules (`ClassTables::rules`, normal, expansion, multiplayer).
pub(super) fn installed_rules(class: i32) -> Rules {
    use crate::live_handoff::{ClassTables, LiveGame};
    static TABLES: std::sync::OnceLock<ClassTables> = std::sync::OnceLock::new();
    static RULES: std::sync::Mutex<BTreeMap<i32, Rules>> = std::sync::Mutex::new(BTreeMap::new());
    let tables = TABLES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        ClassTables::read(&mut archives).unwrap()
    });
    let mut cache = RULES.lock().unwrap();
    cache.entry(class).or_insert_with(|| tables.rules(class, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap()).clone()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_run_adds_the_player_form_bonus_until_the_mode_changes() {
    use crate::monster::ai::ModeChange;

    for skill in [268, 279] {
        let row = &shared().rules.skills[skill];
        let (mut area, ids) = fx(&[row.summon], &[]);
        let unit = ids[0];
        area.with_ctx(|ctx| {
            ctx.set_state(unit, row.aurastate as u32, true);
            assert_eq!(ctx.mon_player_form(unit), Some(6));
            let run = ModeChange { mode: mode::RUN, target: None, x: 108, y: 96, path_type: None };
            assert_eq!(ctx.lifecycle_transition(unit, run, true), 1);
            // The Assassin's walk/run speeds are 6 and 9. Add 50 to the monster's base 75.
            let shadow = ctx.u(unit);
            assert_eq!(shadow.stat(stat::VELOCITYPERCENT), 125);
            assert_eq!(shadow.anim.speed, 0x65 * 125 / 100);
            assert_eq!(shadow.path.dynamic.as_ref().unwrap().velocity, 1920);
            for _ in 0..2 {
                ctx.mon_process_unit_movement(unit);
            }
            assert_eq!(ctx.u(unit).pos, (105, 99));

            // Reissuing Run replaces only the path modifier. Knockback has fixed speed.
            ctx.um(unit).path.override_velocity = 20;
            assert_eq!(ctx.lifecycle_transition(unit, run, true), 1);
            assert_eq!(ctx.u(unit).stat(stat::VELOCITYPERCENT), 145);
            assert_eq!(ctx.u(unit).anim.speed, 0x65 * 145 / 100);
            assert_eq!(ctx.u(unit).path.dynamic.as_ref().unwrap().velocity, (6 << 8) * 145 / 100);
            ctx.set_anim_mode(unit, mode::KNOCKBACK);
            assert_eq!(ctx.u(unit).stat(stat::VELOCITYPERCENT), 125);
            assert_eq!(ctx.u(unit).path.dynamic.as_ref().unwrap().velocity, 0x1000);
            ctx.set_anim_mode(unit, mode::WALK);
            assert_eq!(ctx.u(unit).stat(stat::VELOCITYPERCENT), 75);
            assert_eq!(ctx.u(unit).path.dynamic.as_ref().unwrap().velocity, 1152);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_drops_dragon_tail_rate_on_mode_change() {
    let master = &shared().rules.skills[279];
    let tail = &shared().rules.skills[270];
    let (mut area, ids) = fx(&[master.summon], &[]);
    let unit = ids[0];
    ms::add_skill(&mut area.st, unit, 270, 1);
    area.with_ctx(|ctx| {
        ctx.set_state(unit, master.aurastate as u32, true);
        assert_eq!(ctx.mon_player_form(unit), Some(6));
        ctx.set_anim_mode(unit, mode::ATTACK2);
        let rate = ctx.u(unit).stat(stat::ATTACKRATE);
        let speed = ctx.u(unit).anim.speed;

        // Dragon Tail applies its modifier even when the target has disappeared.
        ctx.um(unit).target = None;
        ctx.st.combat.current_skill.insert(unit, 270);
        assert_eq!(ctx.mon_start_attack_or_skill(unit, mode::ATTACK1), 1);
        assert!(tail.param[3] < 0);
        assert_eq!(ctx.u(unit).stat(stat::ATTACKRATE), rate + tail.param[3]);
        ctx.set_anim_mode(unit, mode::ATTACK1);
        assert_eq!(ctx.u(unit).stat(stat::ATTACKRATE), rate + tail.param[3]);

        ctx.end_of_frame_ai_dispatch(unit);
        assert_eq!(ctx.u(unit).mode, mode::NEUTRAL);
        assert_eq!(ctx.u(unit).stat(stat::ATTACKRATE), rate);
        ctx.set_anim_mode(unit, mode::ATTACK2);
        assert_eq!(ctx.u(unit).anim.speed, speed);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn soul_killer_death_finishes_on_the_unarmed_animation_deadline() {
    use crate::monster::anim::EVENT_END_ANIM;
    use crate::unit_timers::TimerFamily;

    let (mut area, ids) = fx(&[144], &[]);
    let victim = ids[0];
    let class = &area.st.class_rules(victim).class;
    let death = shared().anim.record(&format!("{}DTHTH", class.token())).unwrap();
    let duration = (death.frames << 8).div_ceil(death.speed as u32);
    let end = area.st.frame + duration;
    area.with_ctx(|ctx| ctx.kill_monster_by(victim, None, true));
    assert_eq!(area.st.units[victim as usize].mode, mode::DEATH);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &victim, EVENT_END_ANIM), end as i32);
    area.clear_update_data();
    area.st.frame = end;
    area.dispatch_timer_families(end as i32, &[TimerFamily::Monster]);
    let corpse = &area.st.units[victim as usize];
    assert_eq!(corpse.mode, mode::DEAD);
    assert!(corpse.do_update);
}

/// Check installed class chains, skill slots and difficulty bonuses.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_skill_tables_on_installed_rows() {
    let rules = &shared().rules;
    let table = monstats();
    let chain = &rules.monskill.chain;
    let mut fails: Vec<String> = Vec::new();
    assert_eq!(chain.len(), table.len());
    for head in (0..table.len() as i32).filter(|&id| table.ai(id).is_some_and(|r| i32::from(r.base_id) == id)) {
        let mut cur = head;
        for k in 0..=0xFF {
            if chain[cur as usize] != k as u8 {
                fails.push(format!("chain: row {cur} (head {head}) index {}, want {k}", chain[cur as usize]));
            }
            let next = i32::from(table.ai(cur).unwrap().next_in_class);
            if next < 0 || next == cur {
                break;
            }
            cur = next;
        }
    }

    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let bytes = archives.read(r"data\global\excel\monseq.bin").unwrap().unwrap().bytes;
    let (count, _) = crate::preset_resources::table_records(&bytes, "monseq.bin", 6).unwrap();
    let seqs = &rules.monskill.seqs;
    let rows: usize = seqs.iter().flatten().map(|s| s.rows.len()).sum();
    if rows != count as usize || seqs.iter().flatten().any(|s| s.rows.is_empty() || s.counter1 != s.rows.len() as i32 || s.counter2 != s.counter1) {
        fails.push(format!("monseq: {rows} rows in {} sequences, {count} records", seqs.iter().flatten().count()));
    }

    let shaman = shaman_rules();
    let mut classes: Vec<Rules> = [261usize, 262, 271, 272, 276, 268, 279, 80]
        .iter()
        .filter_map(|&s| summon_classes().rules.iter().find(|r| r.class.id == rules.skills[s].summon).cloned())
        .collect();
    classes.push(shaman);
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns: Vec<SpawnSpec> = classes.iter().enumerate().map(|(k, r)| SpawnSpec { guid: 0x40 + k as u32, x: 110 + k as i32, y: 100, seed: (0x40 + k as u32, 666), room: 1, class: Some(r.class.id), creation_level: None }).collect();
    let mut area = Area::with_classes(monster_rules(0, [1; 3]), classes.clone(), &game, &[archer_spec()], &spawns, Default::default());
    area.st.combat.rules = Some(rules.clone());
    ms::init_spawned_skills(&mut area.st);
    let bonus = rules.monskill.bonus[0];
    for r in &classes {
        let unit = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == r.class.id).unwrap().id;
        let mut want_order: Vec<i32> = Vec::new();
        let mut want: BTreeMap<i32, (i32, u32)> = BTreeMap::new();
        for i in 0..8 {
            let (skill, level) = (i32::from(r.ai.skills[i]), i32::from(r.ai.sk_lvl[i] as i8));
            if skill < 0 || level <= 0 {
                continue;
            }
            if !want_order.contains(&skill) {
                want_order.push(skill);
                want.insert(skill, (0, rules.skills[skill as usize].monanim as u32));
            }
            let mode = r.ai.sk_mode[i] as i8;
            let entry = want.get_mut(&skill).unwrap();
            entry.0 = bonus + level;
            if mode >= 0 {
                entry.1 = mode as u32;
            }
        }
        let order = area.st.combat.monskill.order.get(&unit).cloned().unwrap_or_default();
        let got: BTreeMap<i32, (i32, u32)> = order
            .iter()
            .map(|&s| (s, (area.st.combat.skill_levels.get(&unit).and_then(|m| m.get(&s)).copied().unwrap_or(-1), area.st.combat.monskill.modes.get(&(unit, s)).copied().unwrap_or(u32::MAX))))
            .collect();
        if order != want_order || got != want {
            fails.push(format!("class {}: skills {order:?} {got:?}, want {want_order:?} {want:?}", r.class.id));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Collect cast, skill and sequence modes. Optionally include both basic attacks for shadow skills.
fn skill_modes_of(run: &Run, unit: UnitId, attacks: bool) -> BTreeSet<u32> {
    run.report
        .events
        .iter()
        .filter_map(|e| if let Event::Mode { unit: u, mode, .. } = e { (*u == unit && (matches!(mode, 7..=11 | 14) || (attacks && matches!(mode, 4 | 5)))).then_some(*mode) } else { None })
        .collect()
}

fn skill_modes(run: &Run, unit: UnitId) -> BTreeSet<u32> {
    skill_modes_of(run, unit, false)
}

fn launches(run: &Run, units: &BTreeSet<UnitId>) -> usize {
    run.report.missiles.iter().filter(|e| matches!(e, MissileEvent::Launch { owner, .. } if units.contains(owner))).count()
}

/// No teleport and no drift of a monster that is not a summon: its server track
/// (`summon_tracks`) moves at most 2 cells per axis per frame from its spawn cell, and every
/// position the observer and the idle client receive is one the server held.
fn monster_check(run: &Run, guid: u32, at: (i32, i32), who: &str, fails: &mut Vec<String>) {
    let track: Vec<(u32, (i32, i32))> = run.report.summon_tracks.iter().filter(|t| t.1 == guid).map(|t| (t.0, t.2)).collect();
    let mut prev = (0u32, at);
    for &(f, pos) in &track {
        let span = f.saturating_sub(prev.0).max(1) as i32;
        if (pos.0 - prev.1.0).abs() > 2 * span || (pos.1 - prev.1.1).abs() > 2 * span {
            fails.push(format!("{who}: {guid:#x} jumps {:?} -> {pos:?} at frame {f}", prev.1));
            break;
        }
        prev = (f, pos);
    }
    let held: BTreeSet<(i32, i32)> = track.iter().map(|t| t.1).chain([at]).collect();
    for (stream, name) in [(&run.observer, "observer"), (&run.idle, "idle")] {
        let seen = wire_positions(stream, guid);
        if seen.is_empty() {
            fails.push(format!("{who}: {guid:#x} never reached the {name}"));
        }
        if let Some(p) = seen.iter().find(|p| !held.contains(p)) {
            fails.push(format!("{who}: {guid:#x} at {p:?} on the {name}, never on the server: {track:?}"));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_melee_attack_drops_a_deleted_target() {
    let (mut area, ids) = fx(&[418, 5], &[]);
    let (master, target) = (ids[0], ids[1]);
    let (x, y) = upos(&area, target);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(master, Some(PLAYER), false, false);
        ctx.relocate_monster(master, x - 1, y);
    });
    cast_monster_slot(&mut area, master, 6, Some(target));
    assert_eq!(area.st.combat.current_skill[&master], skill::ATTACK);
    area.with_ctx(|ctx| {
        ctx.free_unit(target);
        assert_eq!(ctx.u(master).target, Some(target));
        let seed = ctx.u(master).seed.words();
        ctx.mon_process_skill_cast(master);
        assert_eq!(ctx.u(master).seed.words(), seed);
        assert_eq!(ctx.u(master).target, None);
        assert_eq!(ctx.u(master).path.dynamic.as_ref().unwrap().target_unit, None);
        assert!(ctx.st.combat.do_done.contains(&master));
    });
}

/// With one stationary enemy in reach, the Master can repeat the second attack without
/// approaching or switching targets. Each completed attack has one action marker.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn shadow_master_attack_cycles_over_tcp() {
    let ground = vec![(*b"hp1 ", 92, 92, 1, None)];
    let run = super::summon_tests::session(6, b"Assassin", &[], &[(0x20, 106, 100)], 1000, ground, |area| {
        katars(area);
        area.st.combat.sorc.cursor.insert(0, (104, 100));
        area.with_ctx(|ctx| ctx.ass_do(0, 279, 1));
        let master = monsters_of(area, shared().rules.skills[279].summon)[0];
        let attack = area.with_ctx(|ctx| ctx.mon_player_form_anim(master, mode::ATTACK2)).unwrap();
        assert!(attack.record.name.starts_with(b"AIA2HT2"), "unexpected attack animation {:?}", attack.record.name);
        // Give the AI just one attack slot so a sequence or a missile cannot interrupt the sample.
        assert!(ms::has_skill(&area.st, master, skill::ATTACK));
        area.st.combat.monskill.order.insert(master, vec![skill::ATTACK]);
        area.st.combat.monskill.modes.insert((master, skill::ATTACK), mode::ATTACK2);
    });
    let mut fails = Vec::new();
    session_check(&run, &[], "Shadow Master", &mut fails);
    let masters = units_of(&run, shared().rules.skills[279].summon);
    assert_eq!(masters.len(), 1);
    let mut starts = Vec::new();
    let mut hits = Vec::new();
    for event in &run.report.events {
        match *event {
            Event::Mode { frame, unit, mode: mode::ATTACK2 } if masters.contains(&unit) => starts.push(frame),
            Event::Hit { frame, attacker, .. } if masters.contains(&attacker) => hits.push(frame),
            Event::Mode { unit, mode: mode::RUN, .. } | Event::Unported { unit, .. } if masters.contains(&unit) => fails.push(format!("Shadow Master: {event:?}")),
            _ => {}
        }
    }
    // The session may end between the last start and its action marker.
    let paired = (hits.len()..=hits.len() + 1).contains(&starts.len())
        && hits.iter().enumerate().all(|(i, &hit)| starts[i] < hit && starts.get(i + 1).is_none_or(|&next| hit < next));
    if !paired || hits.len() < 3 || hits.windows(2).any(|w| w[1] - w[0] < 10) || starts.windows(2).any(|w| w[1] - w[0] < 10) {
        fails.push(format!("Shadow Master hits {hits:?} A2 entries {starts:?}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Check monster skill movement and packets with an observer and an idle client.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_skills_over_tcp() {
    use Step::{At, Unit, Wait};
    let rules = &shared().rules;
    let mut fails: Vec<String> = Vec::new();

    // ---- Assassin, sentries, shadows and a Fallen Shaman ----
    let shaman = shaman_rules();
    let shaman_skill = i32::from(shaman.ai.skills[1]);
    let shaman_mode = u32::from(shaman.ai.sk_mode[1]);
    const SHAMAN: u32 = 0x30;
    let shaman_at = (116, 102);
    // 0x23 stands next to the Shadow Master's cast point. Other targets require an approach.
    let zombies = [(0x20, 108, 100), (0x21, 110, 104), (0x22, 112, 96), (0x23, 101, 104)];
    // The Shadow Master follows the Shadow Warrior after the shared 150-frame delay.
    let steps = [At(261, 104, 98), At(271, 103, 99), At(276, 102, 100), At(262, 104, 102), At(272, 103, 101), At(268, 102, 98), Wait, Wait, Wait, Wait, Wait, Wait, At(279, 102, 102)];
    // A ground item loads the equipment tables needed by the shadows.
    let ground = vec![(*b"hp1 ", 92, 92, 1, None)];
    let run = session_with(6, b"Assassin", &steps, &zombies, 400, ground, katars, vec![(SHAMAN, shaman_at.0, shaman_at.1, shaman)]);
    session_check(&run, &steps, "assassin", &mut fails);
    for skill in [261usize, 271, 276, 262, 272] {
        let units = units_of(&run, rules.skills[skill].summon);
        let modes: BTreeSet<u32> = units.iter().flat_map(|&u| skill_modes(&run, u)).collect();
        if units.is_empty() || launches(&run, &units) == 0 {
            fails.push(format!("assassin: sentry of skill {skill} ({} units, modes {modes:?}) launched nothing; {}", units.len(), diag(&run)));
        }
    }
    for skill in [268usize, 279] {
        let units = units_of(&run, rules.skills[skill].summon);
        let modes: BTreeSet<u32> = units.iter().flat_map(|&u| skill_modes_of(&run, u, true)).collect();
        if modes.is_empty() {
            let all: Vec<(u32, UnitId, u32)> = run.report.events.iter().filter_map(|e| if let Event::Mode { frame, unit, mode } = e { units.contains(unit).then_some((*frame, *unit, *mode)) } else { None }).collect();
            fails.push(format!("assassin: shadow of skill {skill} ({} units, modes {all:?}) entered no skill mode; {}", units.len(), diag(&run)));
        }
    }
    // The Master can strike twice in one sequence and pursue another target. Only A2
    // entries share the second attack's timing in this mixed encounter.
    let masters = units_of(&run, rules.skills[279].summon);
    let warriors = units_of(&run, rules.skills[268].summon);
    let melee_end = run.report.missiles.iter().filter_map(|e| if let MissileEvent::Launch { frame, owner, .. } = *e { masters.contains(&owner).then_some(frame) } else { None }).min().unwrap_or(u32::MAX);
    let hits: Vec<u32> = run.report.events.iter().filter_map(|e| if let Event::Hit { frame, attacker, .. } = e { (masters.contains(attacker) && *frame < melee_end).then_some(*frame) } else { None }).collect();
    let a2: Vec<u32> = run.report.events.iter().filter_map(|e| if let Event::Mode { frame, unit, mode: mode::ATTACK2 } = e { (masters.contains(unit) && *frame < melee_end).then_some(*frame) } else { None }).collect();
    let unported: Vec<&Event> = run.report.events.iter().filter(|e| matches!(e, Event::Unported { frame, unit, .. } if *frame < melee_end && (masters.contains(unit) || warriors.contains(unit)))).collect();
    if hits.is_empty() || a2.windows(2).any(|w| w[1] - w[0] < 10) || !unported.is_empty() {
        fails.push(format!("assassin: Shadow Master hits {hits:?} A2 entries {a2:?} unported {unported:?}"));
    }
    let shaman_unit: BTreeSet<UnitId> = run.report.events.iter().filter_map(|e| if let Event::Think { unit, function: "ThinkFallenShaman", .. } = e { Some(*unit) } else { None }).collect();
    let modes: BTreeSet<u32> = shaman_unit.iter().flat_map(|&u| skill_modes(&run, u)).collect();
    if shaman_unit.is_empty() || !modes.contains(&shaman_mode) || launches(&run, &shaman_unit) == 0 {
        fails.push(format!("assassin: Fallen Shaman skill {shaman_skill} mode {shaman_mode}: units {shaman_unit:?} modes {modes:?} launches {}; {}", launches(&run, &shaman_unit), diag(&run)));
    }
    monster_check(&run, SHAMAN, shaman_at, "assassin: Fallen Shaman", &mut fails);

    // Use installed monster classes that cast melee skills unavailable among Act I monsters.
    let casters = [
        (0x40u32, (110, 100), 78, "ThinkSandLeaper"),
        (0x41, (90, 100), 540, "ThinkAncient"),
        (0x42, (100, 110), 186, "ThinkPinHead"),
        (0x43, (100, 88), 436, "ThinkReanimatedHorde"),
    ];
    let others = casters.iter().map(|&(guid, at, class, _)| (guid, at.0, at.1, installed_rules(class))).collect();
    let run = session_with(4, b"Barbarian", &[], &[], 400, Vec::new(), no_arms, others);
    for &(guid, at, class, think) in &casters {
        let rules = installed_rules(class);
        let units: BTreeSet<UnitId> = run.report.events.iter().filter_map(|e| if let Event::Think { unit, function, .. } = e { (*function == think).then_some(*unit) } else { None }).collect();
        let slots: Vec<(i16, u8)> = rules.ai.skills.iter().zip(rules.ai.sk_mode.iter()).filter(|(s, _)| matches!(**s, 97 | 107 | 132 | 151)).map(|(s, m)| (*s, *m)).collect();
        let modes: BTreeSet<u32> = units.iter().flat_map(|&u| skill_modes_of(&run, u, true)).collect();
        let unported: Vec<&Event> = run.report.events.iter().filter(|e| matches!(e, Event::Unported { unit, .. } if units.contains(unit))).collect();
        let hits = run.report.events.iter().filter(|e| matches!(e, Event::Hit { attacker, .. } if units.contains(attacker))).count();
        if units.is_empty() || !slots.iter().all(|(_, m)| modes.contains(&u32::from(*m))) || !unported.is_empty() {
            fails.push(format!("barbarian: {think} class {class} units {units:?} slots {slots:?} modes {modes:?} hits {hits} unported {unported:?}"));
        }
        monster_check(&run, guid, at, think, &mut fails);
    }

    // ---- Necromancer, a Skeletal Mage ----
    const A: u32 = 0x20;
    const B: u32 = 0x21;
    const C: u32 = 0x22;
    let zombies = [(A, 104, 100), (B, 104, 102), (C, 106, 100), (0x23, 100, 110), (0x24, 96, 108), (0x25, 108, 110)];
    // Bone Spear along y 100 kills A and C, Teeth kills B; the mage is raised from B.
    let steps = [At(84, 107, 100), At(67, 104, 102), Unit(80, B)];
    let run = session_with(2, b"Necro", &steps, &zombies, 1, Vec::new(), no_arms, Vec::new());
    session_check(&run, &steps, "necro", &mut fails);
    let mages = units_of(&run, rules.skills[80].summon);
    let modes: BTreeSet<u32> = mages.iter().flat_map(|&u| skill_modes(&run, u)).collect();
    if mages.is_empty() || launches(&run, &mages) == 0 {
        fails.push(format!("necro: Skeletal Mage ({} units, spawns {:?}, modes {modes:?}) launched nothing; {}", mages.len(), spawns(&run).len(), diag(&run)));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

mod charged_bolt_vectors {
    include!("charged_bolt_path_vectors.rs");
}

/// Charged Bolt caps total and remaining frames at 0x4D before generating its path.
#[test]
fn charged_bolt_path_matches_recorded_vectors() {
    use super::missile_fns::randomized_path;
    for &(start, sp1, index, total, path_type, dist_max, points, seed, set_total, set_current) in charged_bolt_vectors::CHARGED_BOLT_PATHS {
        let name = format!("start {start:?} sp1 {sp1:?} index {index} total {total}");
        let capped = total >= 0x4E;
        assert_eq!((set_total, set_current), if capped { (Some(0x4D), Some(0x4D)) } else { (None, None) }, "{name}");
        let frames = if capped { 0x4D } else { total };
        assert_eq!((path_type, (frames as u8).min(0x4D)), (10, dist_max), "{name}");
        let mut s = Seed::from_initial(u32::from(sp1.0 as u16).wrapping_add(index as u32));
        assert_eq!(randomized_path(start, sp1, dist_max, &mut s), points, "{name}");
        assert_eq!(s.words(), seed, "{name}");
    }
}

/// The same vectors through the live flight (`Ctx::init_charged_bolt_path` on a Twister
/// missile 477 created at the start cell toward SP1, installed rows): the frame cap, the path
/// waypoints and the missile seed.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn charged_bolt_path_on_live_flights() {
    const TWISTER: i32 = 240;
    const TWISTER_MISSILE: i32 = 477;
    let (mut area, _) = class_area(5, &[(TWISTER, 1)], 20, &[]);
    extend_path_grid(&mut area);
    for &(start, sp1, index, total, _, _, points, seed, _, _) in charged_bolt_vectors::CHARGED_BOLT_PATHS {
        let name = format!("start {start:?} sp1 {sp1:?} index {index} total {total}");
        let args = super::skill_sor::missile_args(TWISTER_MISSILE, TWISTER, 1, Some(start), sp1);
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap_or_else(|| panic!("{name}: no missile"));
        {
            // Aiming at the origin shifts both coordinates by one. Use the supplied path
            // destination.
            let f = area.st.combat.flights.get_mut(&guid).unwrap();
            f.total = total;
            f.sp1 = sp1;
        }
        area.with_ctx(|ctx| ctx.init_charged_bolt_path(guid, index));
        let f = &area.st.combat.flights[&guid];
        assert_eq!(f.total, total.min(0x4D), "{name}");
        assert_eq!(f.path.as_ref().map(|(p, _)| p.as_slice()), Some(points), "{name}");
        assert_eq!(f.seed.words(), seed, "{name}");
        area.st.combat.flights.remove(&guid);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn poison_creeper_spreads_from_the_live_target_or_saved_point() {
    for (removed, point) in [(false, [104, 92]), (true, [104, 92]), (true, [0, 92]), (true, [0, 0])] {
        let (mut area, ids) = fx(&[425, 5], &[]);
        let (vine, target) = (ids[0], ids[1]);
        // Level three gives five missiles. The fifth repeats the first direction
        // with a new path seed.
        area.st.combat.skill_levels.get_mut(&vine).unwrap().insert(294, 3);
        area.st.units[vine as usize].path.dynamic.as_mut().unwrap().set_sp1(point[0], point[1]);
        cast_monster_slot(&mut area, vine, 0, Some(target));
        assert_eq!(area.st.combat.current_skill[&vine], 294);
        if removed {
            area.with_ctx(|ctx| ctx.free_unit(target));
        } else {
            area.with_ctx(|ctx| ctx.relocate_monster(target, 106, 101));
        }
        let seed = area.st.combat.game_seed.words();
        area.with_ctx(|ctx| ctx.mon_process_skill_cast(vine));
        let caster = &area.st.units[vine as usize];
        assert_eq!(caster.target, (!removed).then_some(target));
        let path = caster.path.dynamic.as_ref().unwrap();
        assert_eq!(path.target_unit.map(|t| t.id), caster.target);
        assert_eq!(path.target, point);
        let flights = &area.st.combat.flights;
        if point[0] == 0 {
            assert!(flights.is_empty());
            assert_eq!(area.st.combat.game_seed.words(), seed);
            continue;
        }
        let at = if removed { (104, 92) } else { (106, 101) };
        assert_eq!(flights.len(), 5);
        for (i, (f, (dx, dy))) in flights.values().zip([(0, 1), (0, -1), (1, 0), (-1, 0), (0, 1)]).enumerate() {
            assert_eq!((f.owner, f.missile, cell(f.fixed)), (vine, 474, at));
            assert_eq!(f.sp1, (at.0 + dx, at.1 + dy));
            let mut expected = (f.sp1.0 as u32 + i as u32, 666);
            for _ in 0..10 {
                roll(&mut expected);
            }
            assert_eq!(f.seed.words(), expected);
            assert_eq!(f.path.as_ref().unwrap().0.len(), 11);
        }
    }
}

mod direct_path_vectors {
    include!("direct_path_vectors.rs");
}

/// Re-aim Guided Arrow from a fixed-point position. A failed turn retains direction and a shot at
/// the target center stops. Both cases update the destination.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guided_reaim_matches_the_recorded_direct_path_vectors() {
    use direct_path_vectors::{DIRECT_PATHS, OLD_DIRECTION, VELOCITY};
    const GUIDED_ARROW: i32 = 22;
    // Guided Arrow uses missile 86, flight 7 and hit 10.
    const GUIDED_MISSILE: i32 = 86;
    let (mut area, z) = class_area(0, &[(GUIDED_ARROW, 1)], 20, &[(110, 100)]);
    extend_path_grid(&mut area);
    let z = z[0];
    for &(fixed, target, ret, sp1, direction, (_, _, velocity)) in DIRECT_PATHS {
        let name = format!("fixed ({:#x}, {:#x}) target {target:?}", fixed.0, fixed.1);
        // Launch toward the next cell before setting the test coordinates because initial aim
        // rejects a 100-cell distance.
        let at = cell(fixed);
        let args = super::skill_sor::missile_args(GUIDED_MISSILE, GUIDED_ARROW, 1, Some(at), (at.0 + 1, at.1));
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap_or_else(|| panic!("{name}: no missile"));
        {
            let f = area.st.combat.flights.get_mut(&guid).unwrap();
            f.fixed = fixed;
            f.direction = OLD_DIRECTION;
            f.velocity = VELOCITY;
        }
        area.st.units[z as usize].pos = target;
        area.with_ctx(|ctx| ctx.guided_steer(guid, z, 4));
        let f = &area.st.combat.flights[&guid];
        assert_eq!((f.sp1.0 as u16, f.sp1.1 as u16), sp1, "{name}: SP1");
        if ret == 0 {
            assert_eq!((f.direction, f.velocity), (OLD_DIRECTION, VELOCITY), "{name}: unchanged");
        } else {
            assert_eq!(f.direction, direction, "{name}: direction");
            assert_eq!(f.velocity == 0, velocity == 0, "{name}: stopped");
        }
        area.st.combat.flights.remove(&guid);
    }
}

/// Each octant spans eight directions, with octant zero split across the wrap.
#[test]
fn direction_octant_matches_reference_table() {
    let mut table = vec![0usize; 4];
    for octant in 1..8 {
        table.extend(std::iter::repeat_n(octant, 8));
    }
    table.extend([0; 4]);
    for (dir, want) in table.iter().enumerate() {
        assert_eq!(ms::direction_octant(dir as u8), *want, "direction {dir}");
    }
}

/// A walking zombie retains bit 3 from its last cell change to trigger the trail.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn walk_trails_blaze_and_spider_lay() {
    const STATE_BLAZE: u32 = 13;
    const STATE_SPIDERLAY: u32 = 22;
    const SPIDERGOOLAY: usize = 143;
    let (mut area, z) = class_area(1, &[(46, 1)], 20, &[(110, 100)]);
    let z = z[0];
    area.with_ctx(|ctx| ctx.sorc_do(0, 46, 1));
    assert!(area.st.units[0].states.get(STATE_BLAZE), "Blaze on the caster");
    area.st.units[z as usize].states = area.st.units[0].states.clone();
    let states = area.st.rules.states.clone();
    area.st.units[z as usize].states.set(&states, STATE_SPIDERLAY, true);
    let blaze = shared().rules.skills[46].srvmissile[1] as usize;
    let launches = |area: &Area, missile: usize| -> Vec<(u32, (i32, i32))> {
        area.st.combat.events.iter().filter_map(|e| match e {
            MissileEvent::Launch { guid, missile: m, aim, .. } if *m == missile => Some((*guid, *aim)),
            _ => None,
        }).collect()
    };
    let cell_of = |area: &Area, guid: u32| area.st.combat.flights.get(&guid).map(|f| cell(f.fixed));
    area.st.units[z as usize].mode = mode::WALK;
    let at = area.st.units[z as usize].pos;
    {
        let path = area.st.units[z as usize].path.dynamic.as_mut().unwrap();
        path.flags &= !ms::PATH_FLAG_MOVED;
        path.new_direction = 0;
    }
    area.st.frame = 300;
    area.with_ctx(|ctx| ctx.mon_walk_trails(z));
    assert!(launches(&area, blaze).is_empty() && launches(&area, SPIDERGOOLAY).is_empty(), "no flag 8");
    area.st.units[z as usize].path.dynamic.as_mut().unwrap().flags |= ms::PATH_FLAG_MOVED;
    area.st.frame = 301;
    area.with_ctx(|ctx| ctx.mon_walk_trails(z));
    let b = launches(&area, blaze);
    let s = launches(&area, SPIDERGOOLAY);
    assert_eq!(b.len(), 1, "one Blaze trail missile");
    assert_eq!(cell_of(&area, b[0].0), Some(at), "Blaze at the walker's cell");
    assert_eq!(s.len(), 1, "one Spidergoolay");
    assert_eq!(cell_of(&area, s[0].0), Some((at.0 - 2, at.1 - 2)), "spawn one offset away");
    assert_eq!(s[0].1, (at.0 - 6, at.1 - 6), "target three offsets away");
    let unported: Vec<&Event> = area.st.events.iter().filter(|e| matches!(e, Event::Unported { .. })).collect();
    assert!(unported.is_empty(), "{unported:?}");
}

/// Select only auras whose level thresholds the monster reaches.
#[test]
fn aura_enchanted_pick_vectors() {
    let cases = [
        ((5, 0, -1, 0), (98, 1)),
        ((12, 0x1234, -1, 0), (123, 1)),
        ((30, 0xBEEF, -1, 0), (102, 5)),
        ((30, 0xFFFF, -1, 0), (118, 3)),
        ((19, 7, -1, 0), (102, 3)),
        ((20, 7, -1, 0), (98, 3)),
        ((40, 0x1506, 0x25, 0), (122, 5)),
        ((40, 1, -1, 0x2C0), (123, 20)),
        ((0, 0, -1, 0), (98, 1)),
    ];
    for ((level, seed, boss, class), want) in cases {
        assert_eq!(ms::aura_enchanted_pick(level, seed, boss, class), want, "level {level} seed {seed:#x}");
    }
    let mut s = (0x1234, 666);
    assert_eq!(roll(&mut s), 0xA683_449E);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn population_aura_reaches_later_spawns_only_on_the_periodic_pulse() {
    use crate::monster::live::MonsterTraits;
    use crate::unit_timers::TimerFamily;
    use d2_gs::unit_states::StateMessage;

    let (mut area, ids) = class_area(2, &[], 20, &[(110, 97), (110, 100), (113, 100), (110, 103)]);
    let [earlier, boss, minion, later] = <[_; 4]>::try_from(ids).unwrap();
    area.st.frame = 10;
    area.st.units[boss as usize].set(crate::monster::live::stat::LEVEL, 40);
    // The last member of the pack can have a higher GUID than a later restored spawn.
    area.st.units[later as usize].guid = 12;
    let init = crate::umod_init::UmodInit {
        umod: 30, apply: true, boss_no: 0x25, aura_last_monster: Some(area.st.units[minion as usize].guid), ..Default::default()
    };
    let guid = area.st.units[boss as usize].guid;
    area.apply_monster_traits(&[MonsterTraits { guid, umod_inits: vec![init], ..Default::default() }]);
    for id in [earlier, boss, minion] {
        assert!(area.st.units[id as usize].state(49), "missing initial Fanaticism on {id}");
    }
    let states = &area.st.units[later as usize].states;
    assert!(!states.get(49));
    assert!(states.by_state(49).is_none());
    area.clear_update_data();

    let tick = area.timers.pending_frame(TimerFamily::Monster, &boss, super::super::aura::EVENT_PERIODIC_SKILLS);
    assert_eq!(tick, 51);
    area.st.frame = tick as u32;
    area.dispatch_timer_families(tick, &[TimerFamily::Monster]);
    assert!(matches!(state_messages(&mut area, later).as_slice(),
        [StateMessage::Set { unit_type: 1, unit_id: 12, state: 49, stats }] if !stats.is_empty()));
    assert!(state_messages(&mut area, minion).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blessed_aim_monster_keeps_the_passive_state_without_its_bonus() {
    use crate::monster::states::{list_packet, send_width};
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let (mut area, ids) = class_area(2, &[], 20, &[(110, 100), (112, 100)]);
    let (boss, ally) = (ids[0], ids[1]);
    area.st.units[boss as usize].set(crate::monster::live::stat::LEVEL, 30);
    // With seven eligible auras, name seed 1 selects Blessed Aim.
    area.st.combat.monskill.name_seed.insert(boss, 1);
    area.with_ctx(|ctx| ctx.init_umods(boss, 30, true));
    assert_eq!(area.st.combat.right_skill[&boss], 108);
    let rules = &area.st.rules.states;
    for id in [boss, ally] {
        let u = &area.st.units[id as usize];
        let packet = list_packet(u.kind as u8, u.guid, &u.states, rules);
        let (StateMessage::All { states, .. }, _) = decode_state_message(&packet, |s| send_width(rules, s)).unwrap() else {
            panic!("expected full monster states");
        };
        assert!(states.iter().any(|(state, stats)| *state == 40 && stats.is_some()));
        let passive = states.iter().find(|(state, _)| *state == 67);
        assert_eq!(passive.map(|(_, stats)| stats.is_some()), (id == boss).then_some(false));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guard_reselecting_blessed_aim_resends_penetrate_only_on_selection() {
    use crate::monster::boundary::B;
    use crate::monster::live::combat::{aura::EVENT_PERIODIC_SKILLS, merc_load::{HirelingTables, PETTYPE_HIREABLE}, npc_merc::Hire, summon::PetList};
    use crate::unit_timers::TimerFamily;
    use d2_gs::unit_states::StateMessage;

    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    game.clients[0].level = 31;
    let mut area = Area::new(installed_rules(338), &game, &[archer_spec()], &[]);
    area.st.combat.rules = Some(shared().rules.clone());
    let mut lists = vec![PetList::default(); PETTYPE_HIREABLE + 1];
    lists[PETTYPE_HIREABLE].max = 1;
    area.st.combat.summon.pets.insert(0, lists);
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let strings = archives.load_strings().unwrap();
    let tables = HirelingTables::load(&mut archives, &strings).unwrap();
    let level = 30;
    let row = (0..256).filter_map(|id| tables.text(true, id, level))
        .find(|r| r.class_id == 338 && r.skills.contains(&108)).expect("Blessed Aim Guard");
    let hire = Hire {
        class_id: row.class_id, hireling_id: row.id, name_id: row.name_first, seed: 1, level,
        experience: merc_load::base_experience(level, row.exp_per_lvl), skills_count: shared().rules.skills.len() as i32,
    };
    area.set_hireling_tables(std::sync::Arc::new(tables));
    area.finish_merc_hire(0, &hire, 0x500, (2, 666), ((102, 100), 1)).unwrap();
    let guard = area.with_ctx(|ctx| ctx.hireling_of(0, false)).unwrap();
    let select = |area: &mut Area, skill| {
        area.with_ctx(|ctx| ctx.mon_skill_call(B::ServerSelectSkill, &[0, 0, skill, -1], &[Some(guard)]));
        assert_eq!(area.st.combat.right_skill[&guard], skill);
    };
    let right_ticks = |area: &Area| area.timers.pending_delayed(TimerFamily::Monster)
        .filter_map(|(at, t)| (t.unit == guard && t.kind == EVENT_PERIODIC_SKILLS && t.arg1 == -1).then_some(at))
        .collect::<Vec<_>>();

    // Hiring registers the passive before the AI first selects the aura.
    let states = &area.st.units[guard as usize].states;
    let passive = states.lists[states.by_state(67).unwrap()].stats.clone();
    assert!(states.get(67) && !states.get(40));
    let rating = shared().rules.skills[108].aurastat[0] as u32;
    for frame in [10, 11] {
        area.clear_update_data();
        area.st.frame = frame;
        select(&mut area, 108);
        let changes = state_messages(&mut area, guard);
        assert!(matches!(changes.as_slice(), [
            StateMessage::Set { unit_type: 1, unit_id: 0x500, state: 40, stats },
            StateMessage::On { unit_type: 1, unit_id: 0x500, state: 67 },
        ] if !stats.is_empty()), "frame {frame}: {changes:?}");
        let states = &area.st.units[guard as usize].states;
        assert!(states.by_state(67).is_none());
        let bonus = states.lists[states.by_state(40).unwrap()].base(rating);
        assert!(bonus > 0);
        assert_eq!(states.stat(rating), bonus);
        assert_eq!(right_ticks(&area).len(), 1);
    }

    // A pulse extends the existing list without tearing it down.
    area.clear_update_data();
    let tick = right_ticks(&area)[0];
    let states = &area.st.units[guard as usize].states;
    let expiry = states.lists[states.by_state(40).unwrap()].timeout;
    let bonus = states.stat(rating);
    area.st.frame = tick as u32;
    area.with_ctx(|ctx| ctx.periodic_skills_callback(guard, -1, 0));
    assert!(state_messages(&mut area, guard).is_empty());
    let states = &area.st.units[guard as usize].states;
    assert!(states.lists[states.by_state(40).unwrap()].timeout > expiry);
    assert!(states.get(67) && states.by_state(67).is_none());
    assert_eq!(states.stat(rating), bonus);
    assert!(matches!(right_ticks(&area).as_slice(), [next] if *next > tick));

    area.clear_update_data();
    select(&mut area, 10); // Jab
    let states = &area.st.units[guard as usize].states;
    assert!(!states.get(40) && states.by_state(40).is_none());
    assert!(states.get(67));
    assert_eq!(states.lists.iter().filter(|l| l.state == 67).count(), 1);
    assert_eq!(states.lists[states.by_state(67).unwrap()].stats, passive);
    assert!(right_ticks(&area).is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blessed_aim_death_removes_the_aura_before_its_passive_can_return() {
    use d2_gs::unit_states::StateMessage;

    let (mut area, ids) = class_area(2, &[], 20, &[(110, 100), (112, 100)]);
    let (boss, ally) = (ids[0], ids[1]);
    area.st.units[boss as usize].set(crate::monster::live::stat::LEVEL, 30);
    area.st.combat.monskill.name_seed.insert(boss, 1);
    area.with_ctx(|ctx| ctx.init_umods(boss, 30, true));
    let u = &area.st.units[boss as usize];
    let guid = u.guid;
    let deadline = u.states.lists[u.states.by_state(40).unwrap()].timeout;
    assert!(deadline > 0 && u.state(67));
    area.clear_update_data();

    area.with_ctx(|ctx| ctx.kill_monster_by(boss, None, true));
    let changes = state_messages(&mut area, boss);
    for state in [40, 67] {
        assert!(changes.contains(&StateMessage::Off { unit_type: UNIT_MONSTER as u8, unit_id: guid, state }));
        assert!(area.st.units[boss as usize].states.by_state(u32::from(state)).is_none());
    }
    assert!(area.st.units[ally as usize].state(40));

    area.st.frame = deadline as u32;
    area.with_ctx(|ctx| {
        ctx.remove_stat_lists_after_timeout(boss);
        ctx.remove_stat_lists_after_timeout(ally);
    });
    assert!(state_messages(&mut area, boss).is_empty());
    assert!(!area.st.units[ally as usize].state(40));
}

/// Modifier 1 takes the low word of one seed draw for the name. Modifier 30 grants and activates the
/// aura.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn aura_enchanted_umods_on_installed_rules() {
    let (mut area, z) = class_area(2, &[], 20, &[(110, 100), (114, 100)]);
    let mut fails = Vec::new();
    area.st.units[z[0] as usize].set(crate::monster::live::stat::LEVEL, 30);
    area.st.units[z[1] as usize].set(crate::monster::live::stat::LEVEL, 5);
    let mut words = area.st.units[z[0] as usize].seed.words();
    let name_seed = roll(&mut words) as u16;
    area.with_ctx(|ctx| ctx.init_umods(z[0], 1, true));
    if area.st.combat.monskill.name_seed.get(&z[0]) != Some(&name_seed) || area.st.units[z[0] as usize].seed.words() != words {
        fails.push(format!("name seed {:?} want {name_seed:#x}", area.st.combat.monskill.name_seed.get(&z[0])));
    }
    for (unit, (level, seed)) in [(z[0], (30, name_seed)), (z[1], (5, 0))] {
        area.with_ctx(|ctx| ctx.init_umods(unit, 30, true));
        let (skill, skill_level) = ms::aura_enchanted_pick(level, seed, -1, 0);
        let state = area.with_ctx(|ctx| ctx.skill_row(skill).aurastate);
        let u = &area.st.units[unit as usize];
        let got = (
            area.st.combat.right_skill.get(&unit).copied(),
            area.st.combat.skill_levels.get(&unit).and_then(|l| l.get(&skill)).copied(),
            state >= 0 && u.state(state as u32),
            u.states.by_state(state as u32).is_some(),
        );
        if got != (Some(skill), Some(skill_level), true, true) {
            fails.push(format!("unit {unit}: {got:?} want skill {skill} level {skill_level} state {state}"));
        }
    }
    // A new name seed and a second pick: the previous aura's state and list are removed.
    let first = ms::aura_enchanted_pick(5, 0, -1, 0).0;
    area.st.combat.monskill.name_seed.insert(z[1], 0xFFFF);
    area.st.units[z[1] as usize].set(crate::monster::live::stat::LEVEL, 30);
    area.with_ctx(|ctx| ctx.init_umods(z[1], 30, true));
    let second = ms::aura_enchanted_pick(30, 0xFFFF, -1, 0).0;
    let (s1, s2) = area.with_ctx(|ctx| (ctx.skill_row(first).aurastate as u32, ctx.skill_row(second).aurastate as u32));
    let u = &area.st.units[z[1] as usize];
    if u.state(s1) || u.states.by_state(s1).is_some() || !u.state(s2) || area.st.combat.right_skill.get(&z[1]) != Some(&second) {
        fails.push(format!("switch {first} -> {second}: old {} new {}", u.state(s1), u.state(s2)));
    }
    let unported: Vec<_> = area.st.events.iter().filter(|e| matches!(e, Event::Unported { .. })).collect();
    if !unported.is_empty() {
        fails.push(format!("unported {unported:?}"));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// A missing target leaves combat stats alone. With a target, even a miss uses the Skill1
/// columns. Against 1000 armor a roll of 80 would hit with the stale rating.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_jab_refreshes_skill1_before_the_hit_roll() {
    let jab = skill_of(false, 7);
    assert_eq!(jab, 10);
    // Normal multiplayer damage and rating for Dung Soldier, Duriel and Vile Lancer.
    for (class, expected) in [(91, (0, 0, 126)), (211, (0, 0, 442)), (615, (2, 3, 42))] {
        let (mut area, ids) = fx(&[class], &[]);
        let unit = ids[0];
        assert!(ms::has_skill(&area.st, unit, jab));
        let level = level_of(&area, unit, jab);
        area.with_ctx(|ctx| {
            let (x, y) = ctx.u(PLAYER).pos;
            ctx.relocate_monster(unit, x + 1, y);
            ctx.um(PLAYER).set(stat::ARMORCLASS, 1000);
            ctx.recalculate_combat_stats(unit, ms::MODE_SEQUENCE);
            ctx.um(unit).combat.insert(stat::TOHIT, 10_000);
            ctx.um(unit).seed = Seed::from_words(0, 80);
            ctx.spawn_missile_function_at(unit, jab, level);
            assert_eq!(ctx.u(unit).stat(stat::TOHIT), 10_000);
            assert_eq!(ctx.u(unit).seed.words(), (0, 80));

            ctx.um(unit).target = Some(PLAYER);
            ctx.spawn_missile_function_at(unit, jab, level);
            let u = ctx.u(unit);
            assert_eq!((u.stat(stat::MINDAMAGE), u.stat(stat::MAXDAMAGE), u.stat(stat::TOHIT)), expected, "class {class}");
            assert_eq!(u.seed.words(), (80, 0));
            assert!(u.combat_queue.is_empty());
            assert!(ctx.st.events.iter().any(|e| matches!(e, Event::Hit { attacker, victim: PLAYER, result: 0, .. } if *attacker == unit)));
        });
    }
}

/// A Spear Cat carries a buckler. Both a block and a failed block advance its own
/// seed once. A Fallen can switch between shields, an empty slot and a torch.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_block_uses_the_current_shield_component() {
    let (mut area, ids) = fx(&[338, 394, 19, 359], &[]);
    let (guard, cat, fallen, iron_wolf) = (ids[0], ids[1], ids[2], ids[3]);
    area.with_ctx(|ctx| {
        let guard_seed = ctx.u(guard).seed.words();
        assert_eq!(HitHost::block_rate(ctx, cat, 1), 16);
        for (roll, blocked) in [(15, 1), (16, 0)] {
            ctx.um(cat).seed = Seed::from_words(0, roll);
            assert_eq!(hit::check_block_and_evasion(ctx, guard, cat, false, true, 1), blocked);
            assert_eq!(ctx.u(cat).seed.words(), (roll, 0));
        }
        assert_eq!(ctx.u(guard).seed.words(), guard_seed);
        ctx.um(cat).set(stat::TOBLOCK, 90);
        assert_eq!(HitHost::block_rate(ctx, cat, 1), 75);

        for (variant, rate) in [(0, 0), (1, 9), (2, 9), (3, 0), (4, 0)] {
            ctx.um(fallen).components[7] = variant;
            assert_eq!(HitHost::block_rate(ctx, fallen, 1), rate, "variant {variant}");
        }
        ctx.um(fallen).components[7] = 3;
        let seed = ctx.u(fallen).seed.words();
        assert_eq!(hit::check_block_and_evasion(ctx, guard, fallen, false, true, 1), 0);
        assert_eq!(ctx.u(fallen).seed.words(), seed);

        // The Iron Wolf's buckler is cosmetic even with a block bonus.
        ctx.um(iron_wolf).set(stat::TOBLOCK, 25);
        assert_eq!(HitHost::block_rate(ctx, iron_wolf, 1), 0);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_block_respects_act_and_class_overrides() {
    let mut skeleton = installed_rules(0).class;
    // Change the ordinary appearance without changing the Act II palette.
    skeleton.shield_variants.fill(false);
    assert!(!skeleton.can_block(1, false));
    assert!(skeleton.can_block(1, true));
    assert!(!skeleton.can_block(0, true));
    assert!(!skeleton.can_block(5, true));

    let mut class = crate::monster::tables::MonClass::default();
    for id in [243, 310, 333] {
        class.id = id;
        assert!(class.can_block(0, false));
    }
    class.id = 359;
    assert!(!class.can_block(0, false));
    class.flags[3] |= 4;
    assert!(class.can_block(0, false));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quill_rat_attack_two_releases_one_spike_with_its_mode_rating() {
    use crate::monster::ai::ModeChange;

    let (mut area, ids) = fx(&[63], &[]);
    let rat = ids[0];
    let rating = area.with_ctx(|ctx| {
        ctx.remove_kind(rat, EVENT_AI_THINK);
        let change = ModeChange { mode: mode::ATTACK2, target: Some(PLAYER), x: 0, y: 0, path_type: None };
        assert_eq!(ctx.lifecycle_transition(rat, change, true), 1);
        ctx.u(rat).combat[&stat::TOHIT]
    });
    let end = area.timers.pending_frame(TimerFamily::Monster, &rat, EVENT_END_ANIM);
    for frame in area.st.frame as i32 + 1..end {
        area.st.frame = frame as u32;
        area.dispatch_timer_families(frame, &[TimerFamily::Monster]);
    }
    let mut shots = area.st.combat.flights.values().filter(|f| f.owner == rat);
    let spike = shots.next().unwrap();
    assert_eq!((spike.missile, spike.tohit, spike.sp1), (7, rating, upos(&area, PLAYER)));
    assert!(shots.next().is_none());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn rogue_arrow_snapshots_base_and_equipment_rating_at_release() {
    let (mut area, ids) = fx(&[271, 5], &[]);
    let (rogue, target) = (ids[0], ids[1]);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(rogue, Some(PLAYER), false, false);
        ctx.um(rogue).set(stat::TOHIT, 10);
    });
    cast_monster_slot(&mut area, rogue, 0, Some(target));
    let skill = area.st.combat.current_skill[&rogue];
    assert_eq!(skill, 336);
    area.with_ctx(|ctx| {
        ctx.um(rogue).item_stats.insert(stat::TOHIT << 16, 20);
        assert!(ctx.mon_do(rogue, skill, 1));
        ctx.um(rogue).item_stats.remove(&(stat::TOHIT << 16));
        let shot = &ctx.st.combat.flights[&ctx.st.combat.missile_counter];
        assert_eq!((shot.owner, shot.missile, shot.tohit), (rogue, 120, 30));
    });
}

/// The guard's Skill1 columns are empty. Each thrust replaces only the combat list, leaving
/// hireling damage, equipment, sequence progress and experience credit intact.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn act2_guard_jab_refreshes_each_thrust_and_keeps_owner_credit() {
    let (mut area, ids) = fx(&[338, 91], &[]);
    let (guard, target) = (ids[0], ids[1]);
    area.st.combat.current_skill.insert(guard, 10);
    area.with_ctx(|ctx| {
        ctx.assign_minion_owner(guard, Some(PLAYER), false, false);
        let (x, y) = ctx.u(target).pos;
        ctx.relocate_monster(guard, x - 1, y);
        ctx.um(guard).target = Some(target);
        ctx.um(guard).set(stat::MINDAMAGE, 7);
        ctx.um(guard).set(stat::MAXDAMAGE, 14);
        ctx.um(guard).item_stats.insert(stat::TOHIT << 16, 20);
        ctx.set_anim_mode(guard, ms::MODE_SEQUENCE);
        for frame in 0..10 {
            ctx.um(guard).combat.insert(stat::MINDAMAGE, 100);
            ctx.um(guard).combat.insert(stat::MAXDAMAGE, 100);
            ctx.um(guard).combat.insert(stat::TOHIT, 100);
            ctx.um(guard).seed = Seed::from_words(0, 99);
            ctx.mon_update_skill_cast_animation(guard);
            let u = ctx.u(guard);
            assert_eq!(u.anim.seq.as_ref().unwrap().frame, (frame + 1) << 8);
            if matches!(frame, 5 | 9) {
                assert_eq!((u.stat(stat::MINDAMAGE), u.stat(stat::MAXDAMAGE), u.stat(stat::TOHIT)), (7, 14, 20));
                assert_eq!(u.seed.words(), (99, 0));
                assert!(u.combat_queue.is_empty());
                assert_eq!(ctx.kill_experience_owner(guard, target), Some(PLAYER));
            } else {
                assert_eq!(u.stat(stat::TOHIT), 120);
                assert_eq!(u.seed.words(), (0, 99));
            }
        }
    });
}

/// Count advances to each action marker and to the end of the guard's Jab sequence.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn act2_guard_jab_uses_attack_rate_and_diminished_ias() {
    let (mut area, ids) = fx(&[338], &[]);
    let guard = ids[0];
    area.st.combat.current_skill.insert(guard, 10);
    area.with_ctx(|ctx| {
        ctx.um(guard).set(stat::OTHER_ANIMRATE, 50);
        for (rate, ias, speed, markers, duration) in [
            (100, 0, 256, [5, 9], 14),
            (100, 60, 358, [4, 7], 11),
            (110, 60, 384, [4, 6], 10),
            (130, 120, 448, [3, 6], 8),
        ] {
            ctx.um(guard).set(stat::ATTACKRATE, rate);
            ctx.um(guard).item_stats.insert(93 << 16, ias);
            ctx.set_anim_mode(guard, ms::MODE_SEQUENCE);
            let anim = &ctx.u(guard).anim;
            assert_eq!((anim.speed, anim.seq.as_ref().unwrap().speed), (speed, speed));
            let mut actions = Vec::new();
            for tick in 1..=duration {
                ctx.mon_advance(guard);
                let anim = &ctx.u(guard).anim;
                if anim.action_frame == 1 {
                    actions.push(tick);
                }
                assert_eq!(anim.frame_count <= 0, tick == duration);
            }
            assert_eq!(actions, markers, "rate {rate}, IAS {ias}");
        }
    });
}

/// Recompute active playback without restarting the sequence or scaling a non-attack clock.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_sequence_rate_updates_preserve_progress_and_respect_skill_flags() {
    let (mut area, ids) = fx(&[338, 87], &[]);
    for (unit, skill, expected) in [(ids[0], 10, 358), (ids[1], 166, 256)] {
        area.st.combat.current_skill.insert(unit, skill);
        area.with_ctx(|ctx| {
            ctx.um(unit).set(stat::OTHER_ANIMRATE, 50);
            ctx.set_anim_mode(unit, ms::MODE_SEQUENCE);
            ctx.mon_advance(unit);
            let remaining = ctx.u(unit).anim.frame_count;
            ctx.um(unit).item_stats.insert(93 << 16, 60);
            ctx.update_anim_speed(unit);
            let anim = &ctx.u(unit).anim;
            let seq = anim.seq.as_ref().unwrap();
            assert_eq!((seq.frame, seq.speed, anim.frame_count), (256, expected, remaining));
            ctx.mon_advance(unit);
            assert_eq!(ctx.u(unit).anim.frame_count, remaining - expected);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_whirlwind_scales_path_velocity_without_changing_the_sequence_clock() {
    let (mut area, ids) = fx(&[540], &[]);
    let unit = ids[0];
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| {
        ctx.relocate_monster(unit, x + 12, y);
        ctx.um(unit).set(stat::VELOCITYPERCENT, 70);
    });
    cast_sequence_slot(&mut area, unit, 0, Some(PLAYER));
    area.with_ctx(|ctx| {
        let base = i32::from(ctx.st.class_rules(unit).class.velocity) << 8;
        let skill = ctx.st.combat.current_skill[&unit];
        assert_eq!(ctx.mon_skill_flags(unit, skill), skill_bar::sflag::MOVE);
        let velocity = |ctx: &Ctx<'_>| ctx.u(unit).path.dynamic.as_ref().unwrap().velocity;
        assert_eq!(velocity(ctx), base * 70 / 100);
        let clock = ctx.u(unit).anim.seq.as_ref().unwrap().speed;
        ctx.um(unit).set(stat::VELOCITYPERCENT, 120);
        ctx.update_anim_speed(unit);
        assert_eq!(velocity(ctx), base * 120 / 100);
        assert_eq!(ctx.u(unit).anim.seq.as_ref().unwrap().speed, clock);
        ctx.mon_set_skill_flags(unit, skill, skill_bar::sflag::MOVE | skill_bar::sflag::LEAP_ATTACK);
        ctx.um(unit).set(stat::VELOCITYPERCENT, 90);
        ctx.update_anim_speed(unit);
        assert_eq!(velocity(ctx), base * 120 / 100);
    });
}

/// Level application appends missing hireling skills so AI can use them.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hireling_skills_join_the_monster_skill_list() {
    use crate::monster::boundary::B;
    use crate::monster::live::combat::merc_load::HirelingTables;
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let strings = archives.load_strings().unwrap();
    let tables = HirelingTables::load(&mut archives, &strings).unwrap();
    let tables = std::sync::Arc::new(tables);
    let mut fails = Vec::new();
    let mut aura_checked = false;
    for id in 1..=8u16 {
        let (mut area, _) = class_area(2, &[], 20, &[]);
        area.set_hireling_tables(tables.clone());
        let saved = d2_save::save_header::SavedHireling { seed: 0x1234, name_index: 0, hireling_id: id, experience: 5000, dead: false };
        let Some(plan) = area.plan_hireling(&saved, 0) else { continue };
        let Some(merc) = area.place_loaded_hireling(0, &plan, 0x500, (1, 666), (110, 100), 1) else { continue };
        let learned: Vec<(i32, i32)> = area.st.combat.skill_levels.get(&merc).map(|l| l.iter().map(|(&s, &v)| (s, v)).collect()).unwrap_or_default();
        for &(skill, _) in &learned {
            if !ms::has_skill(&area.st, merc, skill) {
                fails.push(format!("hireling {id}: skill {skill} missing from the skill list"));
            }
        }
        let aura = learned.iter().map(|&(s, _)| s).find(|&s| area.with_ctx(|ctx| ctx.skill_row(s).aura()));
        let Some(aura) = aura.filter(|_| !aura_checked) else { continue };
        aura_checked = true;
        area.with_ctx(|ctx| ctx.mon_skill_call(B::ServerSelectSkill, &[0, 0, aura, -1], &[Some(merc)]));
        let state = area.with_ctx(|ctx| ctx.skill_row(aura).aurastate);
        if area.st.combat.right_skill.get(&merc) != Some(&aura) || state < 0 || !area.st.units[merc as usize].state(state as u32) {
            fails.push(format!("hireling {id}: aura {aura} state {state} not on"));
        }
    }
    assert!(aura_checked, "no installed hireling learns an aura");
    assert!(fails.is_empty(), "{fails:#?}");
}


/// Round-trip the hireling seed, relative name index, ID and experience through load and save.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_loaded_hireling_saves_its_header_record() {
    use crate::monster::live::combat::merc_load::HirelingTables;
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let strings = archives.load_strings().unwrap();
    let tables = HirelingTables::load(&mut archives, &strings).unwrap();
    let tables = std::sync::Arc::new(tables);
    let mut placed = 0;
    for id in 1..=8u16 {
        let (mut area, _) = class_area(2, &[], 20, &[]);
        area.set_hireling_tables(tables.clone());
        assert_eq!(area.merc_save_data(0), None, "no hireling yet");
        let saved = d2_save::save_header::SavedHireling { seed: 0x1234, name_index: 3, hireling_id: id, experience: 5000, dead: false };
        let Some(plan) = area.plan_hireling(&saved, 0) else { continue };
        let Some(merc) = area.place_loaded_hireling(0, &plan, 0x500, (1, 666), (110, 100), 1) else { continue };
        placed += 1;
        let data = area.merc_save_data(0).unwrap_or_else(|| panic!("hireling {id}: no save data"));
        assert_eq!(
            (data.guid, data.seed, data.name_index, data.hireling_id, data.experience, data.dead),
            (0x500, 0x1234, 3, id, 5000, false),
            "hireling {id}"
        );
        area.st.units[merc as usize].mode = 0;
        assert!(area.merc_save_data(0).is_some_and(|data| data.dead), "hireling {id}: mode 0 saves the death flag");
    }
    assert!(placed > 0, "no installed hireling id places");
}

// Monster skill start and action handlers.

/// The start and do functions of this set.
const PORTED_ST: [i32; 12] = [42, 43, 44, 45, 47, 48, 49, 54, 55, 60, 62, 63];
const PORTED_DO: [i32; 15] = [87, 88, 89, 90, 91, 103, 104, 107, 108, 111, 127, 128, 129, 131, 135];

/// The monster users of each start and do function: the skills.txt rows with the function and
/// the MonStats rows (class, base, animation code) listing the skill. Each function has a
/// skill row; the users the public skill documentation names exist (Fire Hit: the sand
/// raiders; Nest: the nests; Diablo's run and prison; the mosquito; the regurgitator; the
/// Fetish Shaman; the overseers; the minion spawners; the cycle of life; the parasite hosts).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ported_monster_functions_and_their_users() {
    let rules = &shared().rules;
    let table = monstats();
    let mut report = Vec::new();
    let mut unused = Vec::new();
    let funcs = PORTED_ST.iter().map(|&f| ("st", f)).chain(PORTED_DO.iter().map(|&f| ("do", f)));
    for (kind, func) in funcs {
        let skills: Vec<i32> = (0..rules.skills.len() as i32)
            .filter(|&s| {
                let r = &rules.skills[s as usize];
                if kind == "st" { r.srvstfunc == func } else { r.srvdofunc == func }
            })
            .collect();
        assert!(!skills.is_empty(), "{kind} {func}: no skills.txt row");
        for skill in skills {
            let users: Vec<String> = (0..table.len() as i32)
                .filter(|&id| table.ai(id).is_some_and(|r| r.skills.contains(&(skill as i16))))
                .map(|id| {
                    let c = installed_rules(id).class;
                    format!("{id}/{}/{}", c.base_id, String::from_utf8_lossy(&c.code).trim_end_matches(['\0', ' ']))
                })
                .collect();
            if users.is_empty() {
                unused.push(format!("{kind} {func} skill {skill}"));
            }
            report.push(format!("{kind} {func:>3} skill {skill:>3}: {}", users.join(" ")));
        }
    }
    println!("{}", report.join("\n"));
    println!("no monster user: {unused:?}");
    for (kind, func) in [("st", 42), ("st", 44), ("st", 49), ("st", 54), ("st", 55), ("st", 62), ("st", 63), ("do", 88), ("do", 104), ("do", 107), ("do", 108), ("do", 111), ("do", 128), ("do", 131), ("do", 135)] {
        assert!(report.iter().any(|l| l.starts_with(&format!("{kind} {func:>3} ")) && !l.ends_with(": ")), "{kind} {func}: no monster user");
    }
}

/// Dumps the rows the CPU checks below read.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_ported_monster_skill_rows() {
    let rules = &shared().rules;
    for (s, r) in rules.skills.iter().enumerate() {
        if PORTED_ST.contains(&r.srvstfunc) || PORTED_DO.contains(&r.srvdofunc) {
            println!(
                "skill {s} st {} do {} calc {:?} param {:?} srvmissile {:?} summon {} summode {} aurastate {} auratargetstate {} auralencalc {} sumumod {} sumoverlay {} srvoverlay {} result {:#x} hit {:#x} class {:#x} anim {} seq {}",
                r.srvstfunc, r.srvdofunc, r.calc, r.param, r.srvmissile, r.summon, r.summode, r.aurastate, r.auratargetstate, r.auralencalc, r.sumumod, r.sumoverlay, r.srvoverlay, r.result_flags, r.hit_flags, r.hit_class, r.anim, r.seqnum
            );
        }
    }
}

const PLAYER: UnitId = 0;
const UNITFLAG_TARGET_BITS: u32 = 0x0E;

/// An area with the archer and one monster per class in `spawn` (4, 8, .. cells east of the
/// archer), the classes of `load` loaded for spawns and transforms, every unit in map room 0,
/// the installed combat rules and the monsters' skill lists.
fn fx(spawn: &[i32], load: &[i32]) -> (Area, Vec<UnitId>) {
    let rules = &shared().rules;
    let classes: Vec<Rules> = spawn.iter().chain(load).map(|&c| installed_rules(c)).collect();
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let spawns: Vec<SpawnSpec> =
        spawn.iter().enumerate().map(|(k, &c)| SpawnSpec { guid: 0x40 + k as u32, x: 104 + 4 * k as i32, y: 100, seed: (0x40 + k as u32, 666), room: 1, class: Some(c), creation_level: None }).collect();
    let mut base = monster_rules(0, [1; 3]);
    // The primary class takes precedence over the list. When a case requests
    // the installed zombie, keep its movement and corpse eligibility flags.
    if let Some(installed) = classes.iter().find(|r| r.class.id == base.class.id) {
        base = installed.clone();
    }
    base.states = installed_states().clone();
    let mut area = Area::with_classes(base, classes, &game, &[archer_spec()], &spawns, Default::default());
    area.st.combat.rules = Some(rules.clone());
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    ms::init_spawned_skills(&mut area.st);
    for u in area.st.units.iter_mut() {
        u.room = Some(0);
    }
    assert_eq!(area.st.units[PLAYER as usize].kind, UNIT_PLAYER);
    let (px, py) = area.st.units[PLAYER as usize].pos;
    let ids: Vec<UnitId> = (0..spawn.len()).map(|k| area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == 0x40 + k as u32).unwrap() as UnitId).collect();
    for (k, &m) in ids.iter().enumerate() {
        area.with_ctx(|c| c.relocate_monster(m, px + 4 + 4 * k as i32, py));
    }
    (area, ids)
}

/// The installed states.txt rows (the fixture rules hold only the first 120).
fn installed_states() -> &'static StateRules {
    static STATES: std::sync::OnceLock<StateRules> = std::sync::OnceLock::new();
    STATES.get_or_init(|| {
        let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
        let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
        let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
        let states = read(crate::item::tables::STATES_MEMBER);
        StateRules::parse(&states, &read(crate::item::tables::ITEMSTATCOST_MEMBER)).unwrap()
    })
}

/// The first skills.txt row with start (`st`) or do function `func`.
fn skill_of(st: bool, func: i32) -> i32 {
    shared().rules.skills.iter().position(|r| if st { r.srvstfunc == func } else { r.srvdofunc == func }).unwrap() as i32
}

fn level_of(area: &Area, unit: UnitId, skill: i32) -> i32 {
    area.st.combat.skill_levels.get(&unit).and_then(|l| l.get(&skill)).copied().unwrap_or(1).max(1)
}

/// Param1..4 of `skill` on `unit`.
fn params(area: &Area, unit: UnitId, skill: i32) -> [i32; 4] {
    let p12 = area.st.combat.sorc.params.get(&(unit, skill)).copied().unwrap_or([0, 0]);
    let p34 = area.st.combat.monskill.params34.get(&(unit, skill)).copied().unwrap_or([0, 0]);
    [p12[0], p12[1], p34[0], p34[1]]
}

fn set_params(area: &mut Area, unit: UnitId, skill: i32, p: [i32; 4]) {
    area.st.combat.sorc.params.insert((unit, skill), [p[0], p[1]]);
    area.st.combat.monskill.params34.insert((unit, skill), [p[2], p[3]]);
}

fn unported_of(area: &Area) -> Vec<&'static str> {
    area.st.events.iter().filter_map(|e| if let Event::Unported { what, .. } = *e { Some(what) } else { None }).collect()
}

fn calc(area: &mut Area, unit: UnitId, skill: i32, k: usize) -> i32 {
    let offset = shared().rules.skills[skill as usize].calc[k];
    let level = level_of(area, unit, skill);
    area.with_ctx(|c| c.skill_calc_value(unit, offset, skill, level))
}

fn flags_of(area: &mut Area, unit: UnitId) -> u32 {
    area.with_ctx(|c| crate::monster::live::ai_view::unit_flags(c, unit))
}

fn cell_at(area: &Area, at: (i32, i32)) -> u16 {
    area.st.map.cell(Some(0), at.0, at.1).unwrap_or(0)
}

fn upos(area: &Area, unit: UnitId) -> (i32, i32) {
    area.st.units[unit as usize].pos
}

fn monsters_of(area: &Area, class: i32) -> Vec<UnitId> {
    area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == class && !area.st.combat.summon.freed.contains(&u.id)).map(|u| u.id).collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fire_hit_skips_the_queued_strike_and_reroll_after_departure() {
    let (mut area, ids) = fx(&[29], &[]);
    let raider = ids[0];
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| ctx.relocate_monster(raider, x + 1, y));
    cast_sequence_slot(&mut area, raider, 0, Some(PLAYER));
    assert_eq!(area.st.combat.current_skill[&raider], 156);
    assert_eq!(area.st.units[raider as usize].combat_queue[0].target, PLAYER);
    area.remove_player(0);
    let seed = area.st.units[raider as usize].seed.words();
    let before = area.st.events.len();
    area.with_ctx(|ctx| {
        ctx.um(raider).anim.action_frame = 1;
        ctx.mon_update_skill_cast_animation(raider);
    });
    let caster = &area.st.units[raider as usize];
    assert_eq!(caster.target, None);
    assert_eq!(caster.path.dynamic.as_ref().unwrap().target_unit, None);
    assert_eq!(caster.seed.words(), seed);
    assert!(!area.st.events[before..].iter().any(|e| matches!(e, Event::Hit { victim: PLAYER, .. })));
}

/// Start 42 queues a Sand Raider hit at scale 0x80.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st42_fire_hit_queues_the_hit() {
    let (mut area, m) = fx(&[29], &[]);
    let (m, skill) = (m[0], skill_of(true, 42));
    assert_eq!(skill, 156);
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    assert!(!area.with_ctx(|c| c.mon_start(m, skill, level)), "no target");
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, level)));
    let queue = &area.st.units[m as usize].combat_queue;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].target, PLAYER);
    assert!(unported_of(&area).is_empty(), "{:?}", unported_of(&area));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_monster_frenzy_keeps_start_64_and_effect_109() {
    let (mut area, monsters) = fx(&[29], &[]);
    let monster = monsters[0];
    let skill = skill_of(false, 109);
    assert_eq!(shared().rules.skills[skill as usize].srvstfunc, 64);
    area.st.combat.current_skill.insert(monster, skill);
    assert!(!area.with_ctx(|ctx| ctx.srv_start_skill(monster, skill)));
    set_monster_target(&mut area, monster, Some(PLAYER));
    area.with_ctx(|ctx| {
        assert!(ctx.srv_start_skill(monster, skill));
        assert!(ctx.dispatch_srvdofunc(monster, skill, 1, 109));
        assert!(ctx.st.combat.do_done.contains(&monster));
        assert!(!ctx.st.combat.barb.skills.contains_key(&(monster, skill)));
        assert!(ctx.st.combat.world_skill_uses.is_empty());
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_monster_frenzy_skips_the_hit_roll_after_departure() {
    for (class, skill) in [(127, 215), (506, 328)] {
        let (mut area, ids) = fx(&[class], &[]);
        let unit = ids[0];
        let (x, y) = upos(&area, PLAYER);
        area.with_ctx(|ctx| ctx.relocate_monster(unit, x + 1, y));
        cast_monster_slot(&mut area, unit, 0, Some(PLAYER));
        assert_eq!(area.st.combat.current_skill[&unit], skill);
        assert_eq!(area.st.units[unit as usize].target, Some(PLAYER));
        area.remove_player(0);
        let seed = area.st.units[unit as usize].seed.words();
        let before = params(&area, unit, skill);
        area.st.combat.do_done.remove(&unit);
        area.with_ctx(|ctx| ctx.mon_process_skill_cast(unit));
        let caster = &area.st.units[unit as usize];
        assert_eq!(caster.target, None);
        assert_eq!(caster.path.dynamic.as_ref().unwrap().target_unit, None);
        assert_eq!(caster.seed.words(), seed);
        assert_eq!(params(&area, unit, skill), before);
        assert!(!area.st.combat.do_done.contains(&unit));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_monster_frenzy_refreshes_on_each_hit_even_at_the_stack_limit() {
    use crate::monster::states::{delta_packets, send_width};
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let (mut area, ids) = fx(&[506], &[]);
    let unit = ids[0];
    let skill = 328;
    let level = 1;
    ms::add_skill(&mut area.st, unit, skill, level);
    area.st.combat.current_skill.insert(unit, skill);
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| ctx.relocate_monster(unit, x + 1, y));
    set_monster_target(&mut area, unit, Some(PLAYER));
    area.with_ctx(|ctx| {
        let row = ctx.skill_row(skill);
        assert_eq!(row.srvdofunc, 109);
        let state = row.aurastate as u32;
        ctx.um(PLAYER).set(stat::HITPOINTS, 1000 << 8);
        let duration = ctx.skill_calc_value(unit, row.auralencalc, skill, level);
        // Accuracy is clamped to 5..95. A miss between hits must leave the first timeout intact.
        for (frame, roll, last_hit) in [(1, 1, 1), (2, 99, 1), (3, 1, 3)] {
            ctx.st.frame = frame;
            ctx.um(unit).states.clear_changes();
            ctx.um(unit).seed = Seed::from_words(0, roll);
            assert!(ctx.dispatch_srvdofunc(unit, skill, level, row.srvdofunc));
            let monster = ctx.u(unit);
            assert!(monster.state(state));
            let list = &monster.states.lists[monster.states.by_state(state).unwrap()];
            assert_eq!(list.base(skill_bar::STAT_SKILL_FRENZY), 1);
            assert_eq!(list.timeout, last_hit + duration);
            let rules = &ctx.st.rules.states;
            let packets = delta_packets(UNIT_MONSTER as u8, monster.guid, &monster.states, rules);
            let refreshed = packets.iter().any(|packet| {
                let (message, _) = decode_state_message(packet, |stat| send_width(rules, stat)).unwrap();
                matches!(message, StateMessage::Set { unit_id, state: id, stats, .. }
                    if unit_id == monster.guid && u32::from(id) == state && !stats.is_empty())
            });
            assert_eq!(refreshed, frame == last_hit as u32);
        }
    });
}

/// Select the installed skill and mode through the same slot used by the monster's AI.
fn cast_monster_slot(area: &mut Area, unit: UnitId, slot: usize, target: Option<UnitId>) {
    use crate::monster::live::ai_view::{AiView, ai_id};

    let mut monster = area.st.units[unit as usize].ai.clone().unwrap();
    monster.id = ai_id(unit);
    monster.seed = area.st.units[unit as usize].seed.clone();
    area.with_ctx(|ctx| {
        let mut view = AiView { ctx, unit };
        assert!(crate::monster::ai_act2::cast_slot(&mut view, &mut monster, slot, target.map(ai_id)));
    });
}

fn cast_sequence_slot(area: &mut Area, unit: UnitId, slot: usize, target: Option<UnitId>) {
    cast_monster_slot(area, unit, slot, target);
    assert_eq!(area.st.units[unit as usize].mode, ms::MODE_SEQUENCE);
}

/// The hidden sequence keeps ticking after its last row. At intermediate range the frog
/// waits until the previous decision count exceeds 64 before trying to surface.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn submerged_frog_thinks_each_frame_until_it_emerges() {
    let (mut area, ids) = fx(&[249], &[]);
    let unit = ids[0];
    let (x, y) = area.st.units[PLAYER as usize].pos;
    area.with_ctx(|ctx| {
        ctx.relocate_monster(unit, x + 16, y);
        ctx.execute_ai(unit);
    });
    let frog = &area.st.units[unit as usize];
    assert_eq!(frog.mode, mode::SEQUENCE);
    let skill = area.st.combat.current_skill[&unit];
    let seed = frog.seed.words();
    let rows = frog.anim.seq.as_ref().unwrap().rows.len() as i32;
    for tick in 1..=rows + 66 {
        area.st.frame += 1;
        let frame = area.st.frame as i32;
        area.dispatch_timer_families(frame, &[TimerFamily::Monster]);
        let frog = &area.st.units[unit as usize];
        let ai = &frog.ai.as_ref().unwrap().ai;
        if tick == rows + 66 {
            assert_eq!((frog.mode, ai.arg2), (mode::SKILL1, 2));
            break;
        }
        assert_eq!((frog.mode, ai.arg2), (mode::SEQUENCE, 1));
        assert_eq!(area.st.combat.current_skill.get(&unit), Some(&skill));
        assert_eq!(frog.seed.words(), seed);
        assert_eq!(ai.arg1, (tick - rows).max(0));
        if tick > rows {
            assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_AI_THINK), frame + 24);
        }
    }
}

/// Egg collision changes immediately, while the brood and the death transition await the marker.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st43_egg_sequence_replaces_live_collision_before_hatching() {
    for class in [190, 191, 192, 193, 194, 681] {
        let (mut area, ids) = fx(&[class], &[]);
        let egg = ids[0];
        let (x, y) = upos(&area, egg);
        assert_eq!(cell_at(&area, (x, y)) & 0x9100, 0x1100);
        let path = area.st.units[egg as usize].path.dynamic.as_mut().unwrap();
        let center = path.fixed;
        path.fixed[0] += 0x1000;
        path.fixed[1] -= 0x1000;
        let seed = area.st.units[egg as usize].seed.words();
        let game = area.st.combat.game_seed.words();
        cast_sequence_slot(&mut area, egg, 0, None);
        assert_eq!(area.st.combat.current_skill[&egg], 159);
        assert_eq!(flags_of(&mut area, egg) & UNITFLAG_TARGET_BITS, 0);
        assert_eq!(area.st.units[egg as usize].path.dynamic.as_ref().unwrap().fixed, center);
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                let expected = if dx.abs() <= 1 && dy.abs() <= 1 { 0x8000 } else { 0 };
                assert_eq!(cell_at(&area, (x + dx, y + dy)) & 0x9100, expected, "egg {class} at ({dx}, {dy})");
            }
        }
        assert!(area.st.combat.death.arena_kills.is_empty());
        assert_eq!(area.st.units[egg as usize].seed.words(), seed);
        assert_eq!(area.st.combat.game_seed.words(), game);
    }
}

/// Start 44 restores the Sand Maggot's target flags and small footprint on a free cell.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st44_maggot_up_surfaces() {
    let (mut area, m) = fx(&[68], &[]);
    let (m, skill) = (m[0], skill_of(true, 44));
    assert_eq!(skill, 161);
    assert!(area.with_ctx(|c| c.mon_start(m, skill_of(true, 45), 1)), "burrow first");
    assert_eq!(flags_of(&mut area, m) & UNITFLAG_TARGET_BITS, 0);
    let at = upos(&area, m);
    assert_eq!(cell_at(&area, at) & 0x1000, 0);
    area.st.units[m as usize].do_update = false;
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert_eq!(upos(&area, m), at, "its own cell is free");
    assert_eq!(flags_of(&mut area, m) & UNITFLAG_TARGET_BITS, UNITFLAG_TARGET_BITS);
    assert_ne!(cell_at(&area, at) & 0x1000, 0);
    assert!(area.st.teleported.contains(&m));
    assert!(!area.st.units[m as usize].do_update);
}

/// Start 45 removes target flags and the small footprint when burrowing.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st45_maggot_down_burrows() {
    let (mut area, m) = fx(&[68], &[]);
    let (m, skill) = (m[0], skill_of(true, 45));
    assert_eq!(skill, 162);
    assert!(area.with_ctx(|c| c.mon_start(m, skill_of(true, 44), 1)));
    let at = upos(&area, m);
    assert_ne!(cell_at(&area, at) & 0x1000, 0);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert_eq!(flags_of(&mut area, m) & UNITFLAG_TARGET_BITS, 0);
    assert_eq!(cell_at(&area, at) & 0x1000, 0);
}

/// Start 47 computes the mirrored landing point across the target and stores it in the skill
/// parameters.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st47_jump_reserves_the_landing_point() {
    let (mut area, m) = fx(&[29], &[]);
    let (m, skill) = (m[0], skill_of(true, 47));
    assert_eq!(skill, 165);
    area.st.combat.current_skill.insert(m, skill);
    area.st.units[m as usize].target = Some(PLAYER);
    let (u, t) = (upos(&area, m), upos(&area, PLAYER));
    let leap = (2 * t.0 - u.0, 2 * t.1 - u.1);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    let guid = area.st.units[PLAYER as usize].guid as i32;
    assert_eq!(params(&area, m, skill), [leap.0, leap.1, UNIT_PLAYER as i32, guid]);
    assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 0x80);
    assert!(area.st.units[m as usize].states.get(hit::STATE_UNINTERRUPTABLE));
    assert_ne!(cell_at(&area, leap) & 0x100, 0);
    assert_eq!(area.st.units[m as usize].combat_queue.len(), 1);

    let (mut area, m) = fx(&[29], &[]);
    let m = m[0];
    area.st.combat.current_skill.insert(m, skill);
    let sp1 = (upos(&area, m).0 + 3, upos(&area, m).1 + 2);
    area.st.units[m as usize].path.dynamic.as_mut().unwrap().set_sp1(sp1.0 as u16, sp1.1 as u16);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert_eq!(params(&area, m, skill), [sp1.0, sp1.1, 0, -1]);
    assert!(area.st.units[m as usize].combat_queue.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_whirlwind_rolls_each_action_before_searching_for_a_target() {
    let (mut area, ids) = fx(&[540], &[]);
    let unit = ids[0];
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| ctx.relocate_monster(unit, x + 12, y));
    cast_sequence_slot(&mut area, unit, 0, Some(PLAYER));
    let skill = area.st.combat.current_skill[&unit];
    area.with_ctx(|ctx| {
        // Keep the player outside the search radius to isolate the strike roll from combat.
        let mut flags = skill_bar::sflag::MOVE;
        for high in [3, 4, 6, 7] {
            ctx.um(unit).seed = Seed::from_words(0, high);
            let mut seed = (0, high);
            if roll(&mut seed) & 1 == 0 {
                flags ^= skill_bar::sflag::WHIRL_TOGGLE;
            }
            ctx.bar_do(unit, skill, 1);
            let state = &ctx.st.combat.barb.skills[&(unit, skill)];
            assert_eq!(ctx.u(unit).seed.words(), seed);
            assert_eq!(state.flags, flags);
            assert_eq!(&state.params[2..], &[-1, 0]);
        }
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn ancient_leap_attack_holds_the_sequence_until_monster_landing() {
    let (mut area, ids) = fx(&[542], &[]);
    let unit = ids[0];
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| ctx.relocate_monster(unit, x + 12, y));
    cast_sequence_slot(&mut area, unit, 0, Some(PLAYER));
    let skill = area.st.combat.current_skill[&unit];
    let [dx, dy, _, _] = area.st.combat.barb.skills[&(unit, skill)].params;
    assert!(dx < x);
    area.with_ctx(|ctx| {
        let run = i32::from(ctx.st.class_rules(unit).class.run) << 8;
        let mut held = false;
        for _ in 0..64 {
            assert_eq!(ctx.u(unit).mode, ms::MODE_SEQUENCE);
            ctx.mon_update_skill_cast_animation(unit);
            let path = ctx.u(unit).path.dynamic.as_ref().unwrap();
            let flags = ctx.mon_skill_flags(unit, skill);
            if flags & skill_bar::sflag::LEAP_FLIGHT != 0 {
                assert_eq!((path.path_type, path.velocity, path.collision_flag, path.move_test_mask), (9, run, 0, 0));
                held |= ctx.st.combat.seq_data.get(&unit) == Some(&10);
            }
            if flags == skill_bar::sflag::LEAP_LANDED {
                assert!(held);
                assert_eq!(ctx.u(unit).pos, (dx, dy));
                assert_eq!((path.path_type, path.collision_flag, path.move_test_mask), (2, crate::path::COLLIDE_MONSTER, 0x3c01));
                assert!(!ctx.u(unit).state(hit::STATE_UNINTERRUPTABLE));
                assert!(!ctx.u(unit).state(skill_bar::STATE_SKILL_MOVE));
                return;
            }
        }
        panic!("Leap Attack did not land");
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn sand_leaper_holds_then_charges_past_its_stored_target() {
    let (mut area, ids) = fx(&[78], &[]);
    let unit = ids[0];
    let (x, y) = upos(&area, PLAYER);
    let skill = 132;
    area.st.combat.current_skill.insert(unit, skill);
    area.with_ctx(|ctx| {
        let guid = ctx.u(PLAYER).guid as i32;
        ctx.st.combat.barb.skills.insert((unit, skill), skill_bar::BarbSkill {
            params: [x - 4, y, UNIT_PLAYER as i32, guid],
            flags: skill_bar::sflag::LEAP_DEST,
        });
        ctx.bar_do(unit, skill, 1);
        ctx.bar_do(unit, skill, 1);
        assert_eq!(ctx.st.combat.seq_data[&unit], 8);
        ctx.relocate_monster(unit, x - 4, y);
        ctx.bar_do(unit, skill, 1);
        assert_eq!(ctx.st.combat.seq_data[&unit], 12);
        assert_eq!(ctx.mon_skill_flags(unit, skill), skill_bar::sflag::MOVE);
        let path = ctx.u(unit).path.dynamic.as_ref().unwrap();
        assert_eq!((path.path_type, path.target.map(i32::from)), (8, [x - 12, y]));
    });
}

/// Effect 89 launches without collision and holds the frame until landing. Check collision
/// restoration, the sand leaper's additional dash and the queued hit on action frame 2.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do89_charge_leap_launches_and_lands() {
    for charge in [false, true] {
        let (mut area, m) = fx(&[29], &[]);
        let (m, skill) = (m[0], skill_of(false, 89));
        assert_eq!(skill, 165);
        if charge {
            area.st.classes.iter_mut().filter(|r| r.class.id == 29).for_each(|r| r.class.base_id = 0x4E);
        }
        area.st.combat.current_skill.insert(m, skill);
        area.st.units[m as usize].target = Some(PLAYER);
        assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
        let p = params(&area, m, skill);
        assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)));
        assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 0x101);
        {
            let path = area.st.units[m as usize].path.dynamic.as_ref().unwrap();
            assert_eq!((path.move_test_mask, path.collision_flag), (0, 0));
            assert_eq!([i32::from(path.target[0]), i32::from(path.target[1])], [p[0], p[1]]);
        }
        let away = upos(&area, m);
        assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)), "still in the air");
        assert_eq!(area.st.combat.seq_data.get(&m).copied(), Some(if charge { 8 } else { 0 }));
        assert_eq!(upos(&area, m), away);
        area.with_ctx(|c| c.relocate_monster(m, p[0], p[1]));
        assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)));
        assert!(!area.st.units[m as usize].states.get(hit::STATE_UNINTERRUPTABLE));
        let path = area.st.units[m as usize].path.dynamic.as_ref().unwrap();
        assert_eq!((path.move_test_mask, path.collision_flag), (0x3C01, 0x100));
        let path_type = path.path_type;
        if charge {
            assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 1);
            assert_eq!(area.st.combat.seq_data.get(&m).copied(), Some(0xC));
            let t = upos(&area, PLAYER);
            let path = area.st.units[m as usize].path.dynamic.as_ref().unwrap();
            assert_eq!(path.path_type, 8);
            assert_eq!([i32::from(path.target[0] as i16), i32::from(path.target[1] as i16)], [3 * p[0] - 2 * t.0, 3 * p[1] - 2 * t.1]);
        } else {
            // The landing path type 0x65 lies outside the 18-entry path type table, so the
            // path keeps its type here (open question).
            assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 0);
            let _ = path_type;
        }
        area.st.units[m as usize].anim.action_frame = 2;
        assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)));
        assert_eq!(area.st.units[m as usize].anim.action_frame, 0);
        assert!(unported_of(&area).is_empty(), "{:?}", unported_of(&area));
    }
}

/// Start 48 needs a target and a usable swarm path.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st48_swarm_move_paths_to_the_target() {
    let (mut area, m) = fx(&[87], &[]);
    let (m, skill) = (m[0], skill_of(true, 48));
    assert_eq!(skill, 166);
    area.st.combat.current_skill.insert(m, skill);
    assert!(!area.with_ctx(|c| c.mon_start(m, skill, 1)), "no target");
    area.st.units[m as usize].target = Some(PLAYER);
    {
        // The skill mode change sets the path target and distance before the start function.
        let path = area.st.units[m as usize].path.dynamic.as_mut().unwrap();
        path.set_target(Some(crate::path::TargetRef { kind: crate::path::UnitKind::Player, id: PLAYER }));
        path.set_distance(0x14);
    }
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 1);
    assert!(area.st.units[m as usize].path.dynamic.as_ref().unwrap().points > 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do94_submerge_holds_the_head_and_limb_sequences_until_emergence() {
    for class in [260, 263] {
        let (mut area, ids) = fx(&[class], &[]);
        let unit = ids[0];
        cast_sequence_slot(&mut area, unit, 0, None);
        let skill = area.st.combat.current_skill[&unit];
        assert_eq!(shared().rules.skills[skill as usize].srvdofunc, 94);
        area.with_ctx(|c| {
            let rows = c.u(unit).anim.seq.as_ref().unwrap().rows.len();
            for _ in 0..rows {
                c.mon_update_skill_cast_animation(unit);
            }
            let anim = &c.u(unit).anim;
            let seq = anim.seq.as_ref().unwrap();
            assert_eq!((anim.gfx_frame >> 8, seq.speed), (0, 0));
            let held = (seq.frame, anim.frame_count);
            assert!(held.1 > 0);
            c.mon_update_skill_cast_animation(unit);
            let anim = &c.u(unit).anim;
            assert_eq!((anim.seq.as_ref().unwrap().frame, anim.frame_count), held);
        });
        assert_eq!(flags_of(&mut area, unit) & UNITFLAG_TARGET_BITS, 0);

        // Emerge plays Skill1 forward after Submerge holds its reverse sequence at frame zero.
        cast_monster_slot(&mut area, unit, 1, Some(unit));
        let emerge = area.st.combat.current_skill[&unit];
        assert_eq!(shared().rules.skills[emerge as usize].srvstfunc, 52);
        let monster = &area.st.units[unit as usize];
        assert_eq!(monster.mode, mode::SKILL1);
        assert!(monster.anim.seq.is_none());
        assert!(monster.anim.speed > 0);
        assert_eq!(flags_of(&mut area, unit) & UNITFLAG_TARGET_BITS, UNITFLAG_TARGET_BITS);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do94_clears_the_action_and_checks_the_whole_displayed_frame() {
    let (mut area, ids) = fx(&[260], &[]);
    let unit = ids[0];
    cast_sequence_slot(&mut area, unit, 0, None);
    let skill = area.st.combat.current_skill[&unit];
    area.with_ctx(|c| {
        let speed = c.u(unit).anim.seq.as_ref().unwrap().speed;
        assert!(speed > 0);
        for (frame, expected) in [(0x100, speed), (0xff, 0), (-1, 0)] {
            let anim = &mut c.um(unit).anim;
            anim.seq.as_mut().unwrap().speed = speed;
            anim.gfx_frame = frame;
            anim.action_frame = 4;
            assert!(c.mon_do(unit, skill, 1));
            let anim = &c.u(unit).anim;
            assert_eq!((anim.action_frame, anim.seq.as_ref().unwrap().speed), (0, expected));
        }
    });
}

/// All six eggs share one skill. Its sequence marker hatches the egg's own brood.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do84_egg_sequence_hatches_each_installed_brood() {
    let skill = skill_of(false, 84);
    assert_eq!(skill, 159);
    let row = &shared().rules.skills[skill as usize];
    assert_eq!((row.srvstfunc, row.summon), (43, -1));
    for (class, baby, count) in [(190, 180, 2), (191, 181, 3), (192, 182, 4), (193, 183, 4), (194, 184, 5), (681, 680, 5)] {
        let (mut area, ids) = fx(&[class], &[baby]);
        let egg = ids[0];
        let seed = area.st.units[egg as usize].seed.words();
        let mut game = area.st.combat.game_seed.words();
        area.st.combat.current_skill.insert(egg, skill);
        assert_eq!(area.with_ctx(|c| c.mon_start_sequence(egg)), 1);
        assert_eq!(flags_of(&mut area, egg) & UNITFLAG_TARGET_BITS, 0);
        area.with_ctx(|c| {
            for _ in 0..14 {
                if c.u(egg).anim.action_frame == 4 {
                    break;
                }
                c.mon_update_skill_cast_animation(egg);
            }
            assert_eq!(c.u(egg).anim.action_frame, 4);
        });
        assert!(monsters_of(&area, baby).is_empty());
        area.with_ctx(|c| c.mon_update_skill_cast_animation(egg));
        let brood = monsters_of(&area, baby);
        assert_eq!(brood.len(), count, "egg {class}");
        for child in brood {
            assert_eq!(area.st.units[child as usize].mode, mode::SKILL1);
            assert!(area.st.combat.summon.has_flag(child, super::summon::uflag::NOXP));
            assert!(!area.st.combat.summon.has_flag(child, super::summon::uflag::NOTC));
            roll(&mut game);
        }
        assert_eq!(area.st.combat.game_seed.words(), game);
        assert_eq!(area.st.units[egg as usize].seed.words(), seed);
        assert_eq!(area.st.units[egg as usize].mode, mode::DEATH);
        assert_eq!(area.st.combat.death.arena_kills, [(egg, egg)]);
    }
}

/// A generic spawner can supply a missing class. Only the first placement takes the egg's mode.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do84_requires_a_current_skill_and_resolves_the_first_spawn_mode() {
    for (spawn_mode, first) in [(4, mode::ATTACK1), (-1, mode::NEUTRAL), (16, mode::NEUTRAL)] {
        let (mut area, ids) = fx(&[190], &[180]);
        let (egg, skill) = (ids[0], skill_of(false, 84));
        let game = area.st.combat.game_seed.words();
        assert!(!area.with_ctx(|c| c.mon_do(egg, skill, 2)));
        area.st.combat.current_skill.insert(egg, skill);
        assert_eq!(area.with_ctx(|c| c.mon_start_sequence(egg)), 1);
        let class = &mut area.st.classes.iter_mut().find(|r| r.class.id == 190).unwrap().class;
        class.spawn = -1;
        class.spawn_mode = spawn_mode;
        class.spawn_x = 5;
        class.spawn_y = -2;
        // Keep the sequence observable after the effect by suppressing the death transition.
        let killable = crate::monster::tables::flag::KILLABLE;
        class.flags[killable / 8] &= !(1 << (killable % 8));
        assert!(!area.with_ctx(|c| c.mon_do(egg, skill, 2)));
        assert_eq!(area.st.combat.game_seed.words(), game);
        assert!(area.st.combat.death.arena_kills.is_empty());
        let caster = &mut area.st.units[egg as usize];
        assert!(caster.anim.seq.as_ref().unwrap().speed > 0);
        caster.ai.as_mut().unwrap().ai.generic_spawner = 180;
        let pos = caster.pos;
        assert!(area.with_ctx(|c| c.mon_do(egg, skill, 2)));
        assert_eq!(area.st.units[egg as usize].anim.seq.as_ref().unwrap().speed, 0);
        let brood = monsters_of(&area, 180);
        assert_eq!(brood.len(), 2);
        assert_eq!(upos(&area, brood[0]), pos);
        assert_eq!(area.st.units[brood[0] as usize].mode, first);
        assert_eq!(area.st.units[brood[1] as usize].mode, mode::SKILL1);
    }
}

/// In a blocked room the point probe costs three draws, then each ring costs four.
/// Each retry starts its search at the innermost ring.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do84_failed_placements_exhaust_the_retry_budget_and_kill_the_egg() {
    use crate::monster::live::ai_view::LiveRoom;

    for (level, draws) in [(0, 0), (1, 3 + 4 * (1 + 2)), (3, 3 + 4 * (1 + 2 + 3 + 4))] {
        let (mut area, ids) = fx(&[190], &[180]);
        let (egg, skill) = (ids[0], skill_of(false, 84));
        let (x, y) = upos(&area, egg);
        let mut room = (37, 666);
        let seed = Seed::from_words(room.0, room.1);
        area.set_rooms([(0, LiveRoom { rect: [x - 2, y - 2, 5, 5], near: vec![0], seed, town: false, los_draw: false, level: 2, populated: true })]);
        *area.st.map.cell_at_mut(x, y).unwrap() |= 1;
        let game = area.st.combat.game_seed.words();
        area.st.combat.current_skill.insert(egg, skill);
        assert!(area.with_ctx(|c| c.mon_do(egg, skill, level)));
        for _ in 0..draws {
            roll(&mut room);
        }
        assert_eq!(area.st.ai.rooms[&0].seed.words(), room, "level {level}");
        assert_eq!(area.st.combat.game_seed.words(), game);
        assert!(monsters_of(&area, 180).is_empty());
        assert_eq!(area.st.combat.death.arena_kills, [(egg, egg)]);
    }
}

/// Install an open room so placement has to check collision and advance the room seed.
fn maggot_room(area: &mut Area, (x, y): (i32, i32)) -> (u32, u32) {
    use crate::monster::live::ai_view::LiveRoom;

    let words = (37, 666);
    let seed = Seed::from_words(words.0, words.1);
    area.set_rooms([(0, LiveRoom { rect: [x - 8, y - 8, 17, 17], near: vec![0], seed, town: false, los_draw: false, level: 2, populated: true })]);
    words
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn maggot_spit_rechecks_the_target_at_release_and_keeps_the_saved_aim() {
    use crate::monster::ai::ModeChange;

    for (leave, point) in [(false, [104, 92]), (true, [104, 92]), (true, [0, 0])] {
        let (mut area, ids) = fx(&[69], &[]);
        let unit = ids[0];
        let player_pos = upos(&area, PLAYER);
        area.with_ctx(|ctx| {
            ctx.remove_kind(unit, EVENT_AI_THINK);
            ctx.um(unit).path.dynamic.as_mut().unwrap().set_sp1(point[0], point[1]);
            let change = ModeChange { mode: mode::ATTACK2, target: Some(PLAYER), x: 0, y: 0, path_type: None };
            assert_eq!(ctx.lifecycle_transition(unit, change, true), 1);
        });
        assert_eq!(area.st.units[unit as usize].target, Some(PLAYER));
        if leave {
            area.remove_player(0);
        }
        let end = area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_END_ANIM);
        assert!(end > area.st.frame as i32);
        for frame in area.st.frame as i32 + 1..end {
            area.st.frame = frame as u32;
            area.dispatch_timer_families(frame, &[TimerFamily::Monster]);
        }
        let caster = &area.st.units[unit as usize];
        let path = caster.path.dynamic.as_ref().unwrap();
        assert_eq!(caster.target, (!leave).then_some(PLAYER));
        assert_eq!(path.target_unit.map(|t| t.id), caster.target);
        assert_eq!(path.target, point);
        let mut shots = area.st.combat.flights.values().filter(|f| f.owner == unit && f.missile == 71);
        if point == [0, 0] {
            assert!(shots.next().is_none());
        } else {
            let aim = if leave { (i32::from(point[0]), i32::from(point[1])) } else { player_pos };
            let shot = shots.next().unwrap();
            assert_eq!((shot.sp1, shot.direction), (aim, direction(caster.pos, aim)));
            assert!(shots.next().is_none());
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn finger_mage_turns_only_toward_a_live_target_and_keeps_the_saved_aim() {
    for leave in [false, true] {
        let (mut area, ids) = fx(&[305], &[]);
        let mage = ids[0];
        let (x, y) = upos(&area, mage);
        let saved = (x, y - 8);
        area.st.units[mage as usize].path.dynamic.as_mut().unwrap().set_sp1(saved.0 as u16, saved.1 as u16);
        cast_monster_slot(&mut area, mage, 0, Some(PLAYER));
        let skill = area.st.combat.current_skill[&mage];
        let level = level_of(&area, mage, skill);
        assert_eq!(skill, 196);
        let player = upos(&area, PLAYER);
        let path = area.st.units[mage as usize].path.dynamic.as_mut().unwrap();
        path.set_direction_and_new(9);
        let toward = crate::path::direction_from_precise(path.fixed, crate::path::center([player.0 as u16, player.1 as u16])) as u8;
        assert_ne!(toward, 9);
        if leave {
            area.remove_player(0);
        }
        assert!(area.with_ctx(|ctx| ctx.mon_do(mage, skill, level)));
        let caster = &area.st.units[mage as usize];
        let path = caster.path.dynamic.as_ref().unwrap();
        assert_eq!(caster.target, (!leave).then_some(PLAYER));
        assert_eq!(path.target_unit.map(|t| t.id), caster.target);
        assert_eq!(path.target, [saved.0 as u16, saved.1 as u16]);
        assert_eq!((path.direction, path.new_direction), (9, if leave { 9 } else { toward }));
        let shot = &area.st.combat.flights[&area.st.combat.missile_counter];
        assert_eq!((shot.owner, shot.missile, shot.sp1), (mage, 177, if leave { saved } else { player }));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn abyss_knight_missile_requires_the_target_at_release() {
    for leave in [false, true] {
        let (mut area, ids) = fx(&[311], &[]);
        let knight = ids[0];
        area.st.units[knight as usize].path.dynamic.as_mut().unwrap().set_sp1(104, 92);
        cast_monster_slot(&mut area, knight, 0, Some(PLAYER));
        let skill = area.st.combat.current_skill[&knight];
        let level = level_of(&area, knight, skill);
        assert_eq!(area.st.units[knight as usize].target, Some(PLAYER));
        if leave {
            area.remove_player(0);
        }
        let seed = area.st.combat.game_seed.words();
        assert_eq!(area.with_ctx(|ctx| ctx.mon_do(knight, skill, level)), !leave);
        let caster = &area.st.units[knight as usize];
        assert_eq!(caster.target, (!leave).then_some(PLAYER));
        let path = caster.path.dynamic.as_ref().unwrap();
        assert_eq!(path.target_unit.map(|t| t.id), caster.target);
        assert_eq!(path.target, [104, 92]);
        if leave {
            assert!(area.st.combat.flights.is_empty());
            assert_eq!(area.st.combat.game_seed.words(), seed);
        } else {
            let shot = &area.st.combat.flights[&area.st.combat.missile_counter];
            assert_eq!((shot.owner, shot.sp1), (knight, upos(&area, PLAYER)));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn rogue_arrow_requires_a_registered_target_at_release() {
    for removed in [false, true] {
        let (mut area, ids) = fx(&[271, 5], &[]);
        let (rogue, target) = (ids[0], ids[1]);
        area.with_ctx(|ctx| {
            ctx.assign_minion_owner(rogue, Some(PLAYER), false, false);
            ctx.um(rogue).path.dynamic.as_mut().unwrap().set_sp1(104, 92);
        });
        cast_monster_slot(&mut area, rogue, 0, Some(target));
        let skill = area.st.combat.current_skill[&rogue];
        assert_eq!(skill, 336);
        area.with_ctx(|ctx| {
            // A corpse can still be tracked until another skill consumes it.
            ctx.um(target).mode = mode::DEAD;
            if removed {
                ctx.free_unit(target);
            }
            let seed = ctx.st.combat.game_seed.words();
            assert_eq!(ctx.mon_do(rogue, skill, 1), !removed);
            let caster = ctx.u(rogue);
            let path = caster.path.dynamic.as_ref().unwrap();
            assert_eq!(path.target, [104, 92]);
            assert_eq!(caster.target, (!removed).then_some(target));
            assert_eq!(path.target_unit.map(|t| t.id), caster.target);
            if removed {
                assert!(ctx.st.combat.flights.is_empty());
                assert_eq!(ctx.st.combat.game_seed.words(), seed);
            } else {
                let shot = &ctx.st.combat.flights[&ctx.st.combat.missile_counter];
                assert_eq!((shot.owner, shot.sp1), (rogue, ctx.u(target).pos));
            }
        });
    }
}

fn start_egg_sequence(area: &mut Area, caster: UnitId) {
    cast_sequence_slot(area, caster, 2, Some(PLAYER));
    assert_eq!(area.st.combat.current_skill[&caster], skill_of(false, 87));
    area.with_ctx(|c| {
        for _ in 0..13 {
            if c.u(caster).anim.action_frame == 1 {
                break;
            }
            c.mon_update_skill_cast_animation(caster);
        }
        assert_eq!(c.u(caster).anim.action_frame, 1);
    });
}

/// The seven Sand Maggots cast from slot 3. Exercise all eight directions across the family.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do87_maggot_sequence_lays_each_installed_egg_away_from_the_target() {
    let skill = skill_of(false, 87);
    assert_eq!(skill, 163);
    assert_eq!(shared().rules.skills[skill as usize].summon, -1);
    for (class, egg, dx, dy) in [
        (68, 190, 1, 1),
        (69, 191, 0, 1),
        (70, 192, -1, 1),
        (71, 193, -1, 0),
        (72, 194, -1, -1),
        (679, 681, 0, -1),
        (716, 681, 1, -1),
        (68, 190, 1, 0),
    ] {
        let (mut area, ids) = fx(&[class], &[egg]);
        let caster = ids[0];
        let (px, py) = upos(&area, PLAYER);
        let (x, y) = (px - 6 * dx, py - 6 * dy);
        area.with_ctx(|c| c.relocate_monster(caster, x, y));
        let mut room = maggot_room(&mut area, (x, y));
        let mut game = area.st.combat.game_seed.words();
        let caster_seed = area.st.units[caster as usize].seed.words();
        start_egg_sequence(&mut area, caster);
        assert!(monsters_of(&area, egg).is_empty());
        assert_eq!(area.st.ai.rooms[&0].seed.words(), room);
        area.with_ctx(|c| c.mon_update_skill_cast_animation(caster));
        let eggs = monsters_of(&area, egg);
        assert_eq!(eggs.len(), 1, "caster {class}");
        let child = eggs[0];
        assert_eq!(upos(&area, child), (x - 2 * dx, y - 2 * dy));
        assert_eq!(area.st.units[child as usize].mode, mode::SKILL1);
        assert!(area.st.combat.summon.has_flag(child, super::summon::uflag::NOXP));
        assert!(!area.st.combat.summon.has_flag(child, super::summon::uflag::NOTC));
        assert!(!area.st.combat.do_done.contains(&caster));
        for _ in 0..3 {
            roll(&mut room);
        }
        roll(&mut game);
        assert_eq!(area.st.ai.rooms[&0].seed.words(), room);
        assert_eq!(area.st.combat.game_seed.words(), game);
        assert_eq!(area.st.units[caster as usize].seed.words(), caster_seed);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do87_skips_egg_placement_when_the_player_leaves_before_release() {
    let (mut area, ids) = fx(&[72], &[194]);
    let caster = ids[0];
    let pos = upos(&area, caster);
    let room = maggot_room(&mut area, pos);
    let game = area.st.combat.game_seed.words();
    start_egg_sequence(&mut area, caster);
    assert_eq!(area.st.units[caster as usize].target, Some(PLAYER));
    area.remove_player(0);
    area.with_ctx(|c| c.mon_update_skill_cast_animation(caster));

    let unit = &area.st.units[caster as usize];
    assert_eq!(unit.target, None);
    assert!(unit.path.dynamic.as_ref().unwrap().target_unit.is_none());
    assert!(monsters_of(&area, 194).is_empty());
    assert_eq!(area.st.ai.rooms[&0].seed.words(), room);
    assert_eq!(area.st.combat.game_seed.words(), game);
}

// Direct effect and animation tests bypass the transition that sets both target fields.
pub(super) fn set_monster_target(area: &mut Area, caster: UnitId, target: Option<UnitId>) {
    let tracked = target.and_then(|id| area.st.units[id as usize].path_target_ref());
    let unit = &mut area.st.units[caster as usize];
    unit.target = target;
    unit.path.dynamic.as_mut().unwrap().set_target(tracked);
}

/// A rejected cast keeps its marker. Once placement starts, even a blocked point consumes it.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do87_checks_the_target_before_probing_only_the_lay_point() {
    let (mut area, ids) = fx(&[68, 69], &[190]);
    let (caster, lost, skill) = (ids[0], ids[1], skill_of(false, 87));
    let (x, y) = upos(&area, caster);
    let mut room = maggot_room(&mut area, (x, y));
    let game = area.st.combat.game_seed.words();
    area.st.units[caster as usize].anim.action_frame = 1;
    area.with_ctx(|c| c.free_unit(lost));
    for target in [None, Some(caster), Some(lost)] {
        set_monster_target(&mut area, caster, target);
        assert!(!area.with_ctx(|c| c.mon_do(caster, skill, 1)));
        assert_eq!(area.st.units[caster as usize].anim.action_frame, 1);
    }
    assert_eq!(area.st.units[caster as usize].target, None);
    assert_eq!(area.st.ai.rooms[&0].seed.words(), room);
    set_monster_target(&mut area, caster, Some(PLAYER));
    *area.st.map.cell_at_mut(x + 2, y).unwrap() |= 1;
    assert!(!area.with_ctx(|c| c.mon_do(caster, skill, 1)));
    assert_eq!(area.st.units[caster as usize].anim.action_frame, 0);
    assert!(monsters_of(&area, 190).is_empty());
    for _ in 0..3 {
        roll(&mut room);
    }
    assert_eq!(area.st.ai.rooms[&0].seed.words(), room);
    assert_eq!(area.st.combat.game_seed.words(), game);
}

/// The fallback replaces only the class. Placement still uses the aim direction and spawn mode.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do87_generic_spawner_keeps_the_mode_and_ignores_spawn_offsets() {
    let (mut area, ids) = fx(&[68], &[191]);
    let (caster, skill) = (ids[0], skill_of(false, 87));
    let (x, y) = upos(&area, caster);
    let class = &mut area.st.classes.iter_mut().find(|r| r.class.id == 68).unwrap().class;
    class.spawn = -1;
    class.spawn_mode = 1;
    class.spawn_x = 8;
    class.spawn_y = -4;
    set_monster_target(&mut area, caster, Some(PLAYER));
    area.st.units[caster as usize].anim.action_frame = 1;
    assert!(!area.with_ctx(|c| c.mon_do(caster, skill, 3)));
    assert_eq!(area.st.units[caster as usize].anim.action_frame, 1);
    area.st.units[caster as usize].ai.as_mut().unwrap().ai.generic_spawner = 191;
    assert!(area.with_ctx(|c| c.mon_do(caster, skill, 3)));
    assert_eq!(area.st.units[caster as usize].anim.action_frame, 0);
    let eggs = monsters_of(&area, 191);
    assert_eq!(eggs.len(), 1);
    assert_eq!(upos(&area, eggs[0]), (x + 2, y));
    assert_eq!(area.st.units[eggs[0] as usize].mode, mode::NEUTRAL);
}

/// Effect 90 selects the second calculated sequence frame when flag 2 is set and then clears it.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do90_sequence_frame_from_calc() {
    let (mut area, m) = fx(&[87], &[]);
    let (m, skill) = (m[0], skill_of(false, 90));
    assert_eq!(skill, 166);
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    let (c0, c1) = (calc(&mut area, m, skill, 0), calc(&mut area, m, skill, 1));
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!(area.st.combat.seq_data.get(&m).copied(), Some(c0));
    area.with_ctx(|c| c.mon_set_skill_flags(m, skill, 2));
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!(area.st.combat.seq_data.get(&m).copied(), Some(c1));
    assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 0);
}

/// Start 49 stores nest spawn data and reserves the destination.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st49_nest_spawn_reserves_the_spawn() {
    let nest = installed_rules(206).class;
    let (mut area, m) = fx(&[206], &[i32::from(nest.spawn)]);
    let (m, skill) = (m[0], skill_of(true, 49));
    assert_eq!(skill, 167);
    area.st.combat.current_skill.insert(m, skill);
    let at = upos(&area, m);
    let spawn_at = (at.0 + i32::from(nest.spawn_x), at.1 + i32::from(nest.spawn_y));
    let mode = if (0..16).contains(&nest.spawn_mode) { i32::from(nest.spawn_mode) } else { 1 };
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert_eq!(params(&area, m, skill), [i32::from(nest.spawn), spawn_at.0, spawn_at.1, mode]);
    assert_ne!(cell_at(&area, spawn_at) & 0x100, 0);
    assert!(area.st.units[m as usize].states.get(hit::STATE_UNINTERRUPTABLE));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quick_strike_rechecks_the_victim_before_consuming_the_queued_hit() {
    let (mut area, ids) = fx(&[267], &[]);
    let raven = ids[0];
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| ctx.relocate_monster(raven, x + 7, y));
    cast_sequence_slot(&mut area, raven, 1, Some(PLAYER));
    assert_eq!(area.st.combat.current_skill[&raven], 168);
    assert_eq!(area.st.units[raven as usize].combat_queue[0].target, PLAYER);
    area.remove_player(0);
    area.with_ctx(|ctx| {
        ctx.um(raven).anim.action_frame = 2;
        ctx.mon_update_skill_cast_animation(raven);
    });
    let caster = &area.st.units[raven as usize];
    assert_eq!(caster.target, None);
    assert_eq!(caster.path.dynamic.as_ref().unwrap().target_unit, None);
    assert_eq!(caster.combat_queue.len(), 1);
    assert!(area.st.combat.flights.is_empty());
}

/// Effect 91 spawns near the reserved point without rewards and makes the nest interruptible again.
/// A zero x coordinate fails.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do91_nest_spawns_its_minion() {
    let nest = installed_rules(206).class;
    let class = i32::from(nest.spawn);
    let (mut area, m) = fx(&[206], &[class]);
    let (m, skill) = (m[0], skill_of(false, 91));
    area.st.combat.current_skill.insert(m, skill);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    let p = params(&area, m, skill);
    assert!(monsters_of(&area, class).is_empty());
    assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)));
    let spawned = monsters_of(&area, class);
    assert_eq!(spawned.len(), 1);
    let s = spawned[0];
    assert!((upos(&area, s).0 - p[1]).abs() <= 2 && (upos(&area, s).1 - p[2]).abs() <= 2, "{:?} near {p:?}", upos(&area, s));
    assert!(area.st.combat.summon.has_flag(s, super::summon::uflag::NOXP) && area.st.combat.summon.has_flag(s, super::summon::uflag::NOTC));
    assert!(!area.st.units[m as usize].states.get(hit::STATE_UNINTERRUPTABLE));
    set_params(&mut area, m, skill, [class, 0, p[2], p[3]]);
    assert!(!area.with_ctx(|c| c.mon_do(m, skill, 1)), "x 0 fails");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do91_lethal_hit_finishes_the_spawn_and_releases_death() {
    use crate::monster::live::EVENT_STAT_REGEN;
    use d2_gs::unit_states::{StateMessage, decode_state_message};

    let child = i32::from(installed_rules(298).class.spawn);
    for departed in [false, true] {
        let (mut area, ids) = fx(&[298], &[child]);
        let parent = ids[0];
        let guid = area.st.units[parent as usize].guid;
        cast_monster_slot(&mut area, parent, 0, None);
        let skill = area.st.combat.current_skill[&parent];
        assert_eq!(shared().rules.skills[skill as usize].srvdofunc, 91);
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();

        area.with_ctx(|ctx| {
            let next = ctx.now() + 1;
            ctx.set_event_kind(parent, EVENT_STAT_REGEN, next, 0, 0);
            let hp = ctx.u(parent).stat(stat::HITPOINTS);
            let mut hit = Damage { result_flags: 1, hit_class: 0x40, dmg_total: hp, ..Damage::default() };
            ctx.apply_damage_to_unit(PLAYER, parent, &mut hit, false);
            ctx.get_hit_calculation(PLAYER, parent, &mut hit);
            assert!(ctx.u(parent).state(STATE_DEATH_DELAY));
            assert!(!ctx.u(parent).dead());
            if departed {
                ctx.um(PLAYER).client = None;
            }
            assert!(ctx.mon_do(parent, skill, 1));
        });

        assert_eq!(monsters_of(&area, child).len(), 1);
        assert_eq!(area.st.units[parent as usize].mode, mode::DEATH);
        assert_eq!(area.st.units[parent as usize].last_hit_class, 0x40);
        for kind in [EVENT_AI_THINK, EVENT_STAT_REGEN] {
            assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &parent, kind), 0);
        }
        assert!(area.timers.pending_frame(TimerFamily::Monster, &parent, EVENT_END_ANIM) > 0);
        if departed {
            assert!(area.st.combat.death.arena_kills.is_empty());
            continue;
        }
        assert_eq!(area.st.combat.death.arena_kills, [(PLAYER, parent)]);
        let packets = area.monster_update(&room0_game(), 0, parent as usize, Some(PLAYER));
        let (death, _) = monsters::decode(&packets[0]).unwrap().unwrap();
        assert!(matches!(death, MonsterPacket::Action { action: 8, .. }));
        let rules = &area.st.rules.states;
        let deltas: Vec<_> = packets[1..].iter().map(|packet| {
            decode_state_message(packet, |s| crate::monster::states::send_width(rules, s)).unwrap().0
        }).collect();
        assert_eq!(deltas, [STATE_UNINTERRUPTABLE, STATE_DEATH_DELAY].map(|state| StateMessage::Off {
            unit_type: UNIT_MONSTER as u8, unit_id: guid, state: state as u8,
        }));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn diablo_cold_strike_completes_without_hitting_a_departed_player() {
    let (mut area, ids) = fx(&[243], &[]);
    let diablo = ids[0];
    cast_monster_slot(&mut area, diablo, 1, Some(PLAYER));
    let skill = area.st.combat.current_skill[&diablo];
    assert_eq!(skill, 194);
    assert_eq!(area.st.units[diablo as usize].target, Some(PLAYER));
    area.remove_player(0);
    let level = level_of(&area, diablo, skill);
    let life = area.st.units[PLAYER as usize].stat(stat::HITPOINTS);
    let seed = area.st.units[diablo as usize].seed.words();
    area.st.combat.do_done.remove(&diablo);
    assert!(area.with_ctx(|ctx| ctx.mon_do(diablo, skill, level)));
    assert!(area.st.combat.do_done.contains(&diablo));
    let caster = &area.st.units[diablo as usize];
    assert_eq!(caster.target, None);
    assert_eq!(caster.path.dynamic.as_ref().unwrap().target_unit, None);
    assert_eq!(caster.seed.words(), seed);
    assert_eq!(area.st.units[PLAYER as usize].stat(stat::HITPOINTS), life);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do102_wall_paths_use_the_missile_target_and_index() {
    let (mut area, ids) = fx(&[243], &[]);
    let (caster, skill) = (ids[0], 197);
    let target = upos(&area, PLAYER);
    assert_ne!(upos(&area, caster).0, target.0);
    area.st.combat.current_skill.insert(caster, skill);
    area.st.units[caster as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_do(caster, skill, 3)));

    let flights: Vec<_> = area.st.combat.flights.values().filter(|f| f.owner == caster && f.missile == 179).collect();
    assert_eq!(flights.len(), 3);
    for (index, flight) in flights.into_iter().enumerate() {
        assert_eq!(flight.sp1, target);
        let mut seed = (target.0 as u32 + index as u32, 666);
        let random = roll(&mut seed) % 100 >= 20;
        assert_eq!(flight.path.is_some(), random);
        if random {
            for _ in 0..flight.total / 2 {
                roll(&mut seed);
            }
        }
        assert_eq!(flight.seed.words(), seed);
    }
}

/// Start 54 saves target identity but aims the run at its current position.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st54_diab_run_heads_for_the_target() {
    use crate::monster::live::MonsterOutput;
    use d2_gs::skill_casts::{CastPacket, parse_cast};

    let (mut area, m) = fx(&[243], &[]);
    let (m, skill) = (m[0], skill_of(true, 54));
    assert_eq!(skill, 198);
    let slot = area.st.class_rules(m).ai.skills.iter().position(|&id| i32::from(id) == skill).unwrap();
    area.with_ctx(|c| c.mon_set_skill_flags(m, skill, 3));
    cast_sequence_slot(&mut area, m, slot, Some(PLAYER));
    assert_eq!(area.st.combat.current_skill[&m], skill);
    let guid = area.st.units[PLAYER as usize].guid as i32;
    assert_eq!(params(&area, m, skill)[..2], [guid, UNIT_PLAYER as i32]);
    assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 0);
    let t = upos(&area, PLAYER);
    let path = area.st.units[m as usize].path.dynamic.as_ref().unwrap();
    assert_eq!(path.target, [t.0 as u16, t.1 as u16]);
    assert!(path.target_unit.is_none());

    // Even the targeted player, in the same room, sees a cast at the original point.
    let packet = MonsterOutput { st: &mut area.st }.update_packet(&room0_game(), 0, m as usize).unwrap();
    let cast = parse_cast(&packet).unwrap().0;
    assert!(matches!(cast, CastPacket::AtPoint { skill: 198, x, y, .. } if (i32::from(x), i32::from(y)) == t));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do103_charge_cannot_strike_a_departed_player() {
    let (mut area, ids) = fx(&[243], &[]);
    let (m, skill) = (ids[0], skill_of(false, 103));
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, level)));
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|c| c.relocate_monster(m, x + 2, y));
    area.remove_player(0);
    assert!(area.with_ctx(|c| HitHost::in_melee_range(c, m, PLAYER, 0)), "the retained slot is still in reach");
    let seed = area.st.units[m as usize].seed.words();
    let life = area.st.units[PLAYER as usize].stat(stat::HITPOINTS);
    area.st.units[m as usize].anim.action_frame = 1;
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!(area.st.units[m as usize].anim.action_frame, 1);
    assert_eq!(area.st.units[m as usize].seed.words(), seed);
    assert_eq!(area.st.units[PLAYER as usize].stat(stat::HITPOINTS), life);
}

/// Effect 103 restarts the charge sequence at frame 14 with frame count 8 when flag 2 is set.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do103_charge_and_strike_frames() {
    let (mut area, m) = fx(&[243], &[]);
    let (m, skill) = (m[0], skill_of(false, 103));
    assert_eq!(skill, 198);
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    area.with_ctx(|c| c.mon_set_skill_flags(m, skill, 2));
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!((area.st.units[m as usize].anim.frame_count, area.st.combat.seq_data.get(&m).copied()), (8 << 8, Some(14)));
    assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 0);

    area.st.units[m as usize].target = Some(PLAYER);
    area.st.units[m as usize].anim.gfx_frame = 5 << 8;
    let base = calc(&mut area, m, skill, 0).wrapping_mul(0x100).max(0x100);
    let pct = area.st.units[m as usize].stat(stat::VELOCITYPERCENT);
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!(area.with_ctx(|c| c.mon_skill_flags(m, skill)), 1);
    assert_eq!(area.st.units[m as usize].path.dynamic.as_ref().unwrap().velocity, apply_percent(base, pct, 100));

    area.st.units[m as usize].anim.gfx_frame = 13 << 8;
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!((area.st.units[m as usize].anim.frame_count, area.st.combat.seq_data.get(&m).copied()), (16 << 8, Some(6)));

    let t = upos(&area, PLAYER);
    area.with_ctx(|c| c.relocate_monster(m, t.0 + 2, t.1));
    let guid = area.st.units[PLAYER as usize].guid as i32;
    set_params(&mut area, m, skill, [guid, UNIT_PLAYER as i32, 0, 0]);
    area.st.units[m as usize].anim.gfx_frame = 0;
    area.st.units[m as usize].anim.action_frame = 1;
    let before = area.st.events.len();
    let in_range = area.with_ctx(|c| HitHost::in_melee_range(c, m, PLAYER, 0));
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    let hits = area.st.events[before..].iter().filter(|e| matches!(e, Event::Hit { attacker, victim: PLAYER, .. } if *attacker == m)).count();
    assert!(in_range, "Diablo two cells from the archer is in melee range");
    assert_eq!(area.st.units[m as usize].anim.action_frame, 0);
    assert_eq!(hits, 1);
}

/// Effect 104 surrounds the target with Diablo's prison using summon class 340.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do104_diablo_prison_spawns_the_pattern() {
    let (mut area, m) = fx(&[243], &[340, 341, 342, 343]);
    let (m, skill) = (m[0], skill_of(false, 104));
    assert_eq!(skill, 199);
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)));
    let t = upos(&area, PLAYER);
    let leader = monsters_of(&area, 340);
    assert_eq!(leader.len(), 1);
    let leader = leader[0];
    assert_eq!(area.with_ctx(|c| c.ai_owner(leader)), Some(leader));
    for (class, d) in [(341, (1, -1)), (342, (-1, -1)), (343, (-1, 1))] {
        let got = monsters_of(&area, class);
        assert_eq!(got.len(), 1, "class {class}");
        assert_eq!(area.with_ctx(|c| c.ai_owner(got[0])), Some(leader), "class {class} owner");
        let at = upos(&area, got[0]);
        assert!((at.0 - t.0 - d.0).abs() <= 2 && (at.1 - t.1 - d.1).abs() <= 2, "class {class} at {at:?}");
    }
    assert!(unported_of(&area).is_empty(), "{:?}", unported_of(&area));
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_frenzy_stacks_on_the_current_hit_and_resets_the_target_order() {
    for (skill, start, action) in [(147, 0, 9), (215, 64, 109), (328, 37, 109)] {
        let row = &shared().rules.skills[skill];
        assert_eq!((row.srvstfunc, row.srvdofunc), (start, action));
        assert!(!skill_bar::native_frenzy(skill as i32, row));
    }
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        for skill in [147, 215, 328] {
            let (mut area, ids) = fx(&[5, 5], &[]);
            area.st.rules.native_d2r = true;
            area.st.combat.rules = Some(rules.clone());
            let (unit, target) = if skill == 147 {
                area.st.combat.set_player_skill(PLAYER, skill, 3);
                (PLAYER, ids[0])
            } else {
                ms::add_skill(&mut area.st, ids[0], skill, 3);
                (ids[0], PLAYER)
            };
            area.st.combat.current_skill.insert(unit, skill);
            area.with_ctx(|ctx| {
                let row = ctx.skill_row(skill);
                assert_eq!((row.srvstfunc, row.srvdofunc), (67, 9));
                assert!(skill_bar::native_frenzy(skill, &row));
                ctx.st.combat.current_skill.remove(&unit);
                assert!(!ctx.dispatch_srvdofunc(unit, skill, 3, 9));
                ctx.st.combat.current_skill.insert(unit, skill);
                let anim = &mut ctx.um(unit).anim;
                anim.seq = None;
                anim.frame_count = 12 << 8;
                anim.speed = 384;
                anim.record.flags.fill(0);
                anim.record.flags[4] = 1;
                anim.record.flags[9] = 1;
                let (x, y) = ctx.u(PLAYER).pos;
                ctx.relocate_monster(ids[0], x + 1, y);
                ctx.relocate_monster(ids[1], x - 1, y);
                ctx.um(target).set(stat::HITPOINTS, 1000 << 8);
                ctx.um(unit).set(cstat::MANA, 100 << 8);
                ctx.um(unit).target = Some(target);
                assert!(ctx.srv_start_skill(unit, skill));
                // Accuracy is clamped to 5..95. Roll 1 on the first action and 99 on the next.
                ctx.um(unit).seed = Seed::from_words(0, 1);
                ctx.spawn_missile_function_at(unit, skill, 3);
                assert_eq!(ctx.u(unit).stat(skill_bar::STAT_SKILL_FRENZY), 1, "first hit of {skill}");
                assert_eq!(&ctx.st.combat.barb.skills[&(unit, skill)].params[..2], &[1152, 1]);
                assert!(!ctx.st.combat.do_done.contains(&unit));
                let state = row.aurastate as u32;
                let list = ctx.u(unit).states.by_state(state).unwrap();
                let expiry = ctx.u(unit).states.lists[list].timeout;
                ctx.st.frame += 1;
                ctx.um(unit).seed = Seed::from_words(0, 99);
                ctx.spawn_missile_function_at(unit, skill, 3);
                assert_eq!(ctx.u(unit).stat(skill_bar::STAT_SKILL_FRENZY), 1, "miss of {skill}");
                assert_eq!(ctx.u(unit).states.lists[list].timeout, expiry);
                assert_eq!(ctx.st.combat.barb.skills[&(unit, skill)].params[1], 2);
                assert!(ctx.st.combat.do_done.contains(&unit));
                if skill == 147 {
                    assert_eq!(ctx.u(unit).target, Some(ids[1]));
                    ctx.um(unit).target = Some(target);
                    assert!(ctx.srv_start_skill(unit, skill));
                    assert_eq!(&ctx.st.combat.barb.skills[&(unit, skill)].params[..2], &[0, 0]);
                    ctx.spawn_missile_function_at(unit, skill, 3);
                    assert_eq!(ctx.u(unit).target, Some(target));

                    // At rank one, another hit refreshes the deadline even at the cap.
                    let duration = ctx.skill_calc_value(unit, row.auralencalc, skill, 1);
                    for _ in 0..2 {
                        ctx.st.frame += 1;
                        ctx.um(unit).seed = Seed::from_words(0, 1);
                        assert!(ctx.srv_start_skill(unit, skill));
                        assert!(ctx.dispatch_srvdofunc(unit, skill, 1, 9));
                        let aura = &ctx.u(unit).states.lists[list];
                        assert_eq!(aura.base(skill_bar::STAT_SKILL_FRENZY), 1);
                        assert_eq!(aura.timeout, ctx.now() as i32 + duration);
                    }

                    // Losing the initial target before the first marker restarts the GUID search.
                    assert!(ctx.srv_start_skill(unit, skill));
                    ctx.free_unit(target);
                    assert!(ctx.dispatch_srvdofunc(unit, skill, 3, 9));
                    assert_eq!(ctx.u(unit).target, Some(ids[1]));
                    ctx.free_unit(ids[1]);
                    let seed = ctx.u(unit).seed.clone();
                    assert!(!ctx.dispatch_srvdofunc(unit, skill, 3, 9));
                    assert_eq!(ctx.st.combat.barb.skills[&(unit, skill)].params[1], 2);
                    assert_eq!(ctx.u(unit).seed, seed);
                }
            });
        }
    }
}

/// Start 55 rolls the mosquito hit count from the sum of both GUIDs.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st55_mosquito_rolls_its_hits() {
    let (mut area, m) = fx(&[114], &[]);
    let (m, skill) = (m[0], skill_of(true, 55));
    assert_eq!(skill, 206);
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    area.st.units[m as usize].target = Some(PLAYER);
    let (c0, c1) = (calc(&mut area, m, skill, 0), calc(&mut area, m, skill, 1));
    let guid = area.st.units[PLAYER as usize].guid;
    let mut s = (area.st.units[m as usize].guid.wrapping_add(guid), 666);
    let draw = if c1 - c0 > 0 { roll(&mut s) % (c1 - c0) as u32 } else { 0 };
    assert!(area.with_ctx(|c| c.mon_start(m, skill, level)));
    assert_eq!(params(&area, m, skill)[..3], [(draw as i32 + c0).max(1), guid as i32, UNIT_PLAYER as i32]);
}

/// Effect 107 rolls three times for a variable damage range, decrements the hit count and replays
/// from frame 12. Reject targets outside melee range.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do107_mosquito_leech_hits() {
    let (mut area, m) = fx(&[114], &[]);
    let (m, skill) = (m[0], skill_of(false, 107));
    assert_eq!(skill, 206);
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    let guid = area.st.units[PLAYER as usize].guid as i32;
    set_params(&mut area, m, skill, [3, guid, UNIT_PLAYER as i32, 0]);
    assert!(!area.with_ctx(|c| c.mon_do(m, skill, level)), "out of melee range");
    let t = upos(&area, PLAYER);
    area.with_ctx(|c| c.relocate_monster(m, t.0 + 1, t.1));
    let (wmin, wmax) = (area.st.units[m as usize].stat(stat::MINDAMAGE), area.st.units[m as usize].stat(stat::MAXDAMAGE));
    let min = area.with_ctx(|c| c.skill_calc(m, |k| k.calc_min_damage_with(skill, level, Some(wmin)))) >> 8;
    let max = area.with_ctx(|c| c.skill_calc(m, |k| k.calc_max_damage_with(skill, level, Some(wmax)))) >> 8;
    let before = area.st.events.len();
    let seed = area.st.units[m as usize].seed.words();
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    let hits = area.st.events[before..].iter().filter(|e| matches!(e, Event::Hit { victim: PLAYER, .. })).count();
    assert_eq!(hits, 1);
    assert_eq!(params(&area, m, skill)[0], 2);
    assert_eq!(area.st.combat.seq_data.get(&m).copied(), Some(12));
    if max - min > 0 {
        let mut s = seed;
        let rolls: Vec<u32> = (0..3).map(|_| roll(&mut s)).collect();
        assert!(rolls.len() == 3);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mosquito_stops_biting_when_the_stored_player_leaves() {
    let (mut area, ids) = fx(&[114], &[]);
    let unit = ids[0];
    let (x, y) = upos(&area, PLAYER);
    area.with_ctx(|ctx| ctx.relocate_monster(unit, x + 1, y));
    cast_sequence_slot(&mut area, unit, 0, Some(PLAYER));
    let skill = area.st.combat.current_skill[&unit];
    assert_eq!(skill, 206);
    let level = level_of(&area, unit, skill);
    // The sequence uses its own saved target even if the path no longer tracks it.
    set_monster_target(&mut area, unit, None);
    assert!(area.with_ctx(|ctx| ctx.mon_do(unit, skill, level)));
    let remaining = params(&area, unit, skill);
    assert!(remaining[0] > 1);
    area.remove_player(0);
    assert!(area.with_ctx(|ctx| HitHost::in_melee_range(ctx, unit, PLAYER, 0)));
    let seed = area.st.units[unit as usize].seed.words();
    let before = area.st.events.len();
    assert!(!area.with_ctx(|ctx| ctx.mon_do(unit, skill, level)));
    assert_eq!(area.st.units[unit as usize].seed.words(), seed);
    assert_eq!(params(&area, unit, skill), remaining);
    assert!(!area.st.events[before..].iter().any(|e| matches!(e, Event::Hit { victim: PLAYER, .. })));
}

/// Effect 108 consumes a corpse to heal the Regurgitator and rejects living targets.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do108_regurgitator_eats_a_corpse() {
    let (mut area, ids) = fx(&[307, 29], &[]);
    let (m, t, skill) = (ids[0], ids[1], skill_of(false, 108));
    assert_eq!(skill, 214);
    let level = level_of(&area, m, skill);
    set_monster_target(&mut area, m, Some(t));
    assert!(!area.with_ctx(|c| c.mon_do(m, skill, level)), "alive");
    area.st.units[t as usize].mode = mode::DEAD;
    let max = area.st.units[m as usize].stat(stat::MAXHP);
    area.st.units[m as usize].set(stat::HITPOINTS, 1 << 8);
    let tmax = area.st.units[t as usize].stat(stat::MAXHP);
    let pct = calc(&mut area, m, skill, 0);
    let new = (1 << 8) + apply_percent(tmax, pct, 100);
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert!(area.st.combat.summon.freed.contains(&t));
    assert_eq!(area.st.units[m as usize].stat(stat::HITPOINTS), if new.max(1) < max { new.max(1) } else { max });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do108_regurgitator_cannot_heal_from_a_corpse_consumed_during_windup() {
    let (mut area, ids) = fx(&[307, 5], &[]);
    let (eater, corpse) = (ids[0], ids[1]);
    area.st.units[corpse as usize].mode = mode::DEAD;
    cast_monster_slot(&mut area, eater, 0, Some(corpse));
    assert_eq!(area.st.combat.current_skill[&eater], 214);
    area.with_ctx(|ctx| {
        assert!(ctx.corpse_consumable(corpse, false));
        // Raising a skeleton unlinks the corpse before the eater reaches its action frame.
        ctx.free_unit(corpse);
        assert_eq!(ctx.u(eater).target, Some(corpse));
        ctx.um(eater).set(stat::HITPOINTS, 1 << 8);
        ctx.mon_process_skill_cast(eater);
        assert_eq!(ctx.u(eater).stat(stat::HITPOINTS), 1 << 8);
        assert_eq!(ctx.u(eater).target, None);
        assert_eq!(ctx.u(eater).path.dynamic.as_ref().unwrap().target_unit, None);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do108_removes_the_corpse_once_per_nearby_viewer_on_the_room_update() {
    use crate::item::ground::Loot;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let (mut area, ids) = fx(&[309, 29], &[]);
    let (eater, corpse, skill) = (ids[0], ids[1], skill_of(false, 108));
    let level = level_of(&area, eater, skill);
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    area.st.loot = Some(Loot::new(inventory_moves::loot_data(), inventory_moves::LOOT_SEED));
    set_monster_target(&mut area, eater, Some(corpse));
    let target = &mut area.st.units[corpse as usize];
    target.mode = mode::DEAD;
    target.revealed.extend([0, 1]);
    let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_MONSTER as u8, unit_id: target.guid }).encode();

    assert!(area.with_ctx(|ctx| ctx.mon_do(eater, skill, level)));
    assert!(area.st.combat.direct.is_empty());
    assert_eq!(area.st.units[eater as usize].target, None);
    assert!(!area.with_ctx(|ctx| ctx.mon_do(eater, skill, level)), "the corpse is gone");

    let mut game = room0_game();
    let mut neighbor = observer_client(u16::MAX).client;
    neighbor.room = Some(1);
    neighbor.adjacent_rooms = vec![1, 0];
    game.clients.push(neighbor);
    let mark = crate::egress::frame::link_mark(&game);
    for index in 0..2 {
        area.send_unit_updates(&mut game, index, mark, &mut |_, _, _, _| Vec::new());
        let packets = split_packets(&game.clients[index].queue.chain().concat());
        assert_eq!(packets.first(), Some(&removal), "viewer {index}");
        assert_eq!(packets.iter().filter(|p| **p == removal).count(), 1);
    }
    let loot = area.st.loot.as_mut().unwrap();
    assert!(loot.remove_packets(&[1]).is_empty());
    loot.end_frame();
    assert!(loot.remove_packets(&[0]).is_empty());
}

/// Effect 111 buffs allied Fetishes in a radius of ten plus twice the skill level.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do111_fetish_aura_on_the_fetishes() {
    let (mut area, ids) = fx(&[278, 0x8D, 29], &[]);
    let (m, fetish, other, skill) = (ids[0], ids[1], ids[2], skill_of(false, 111));
    assert_eq!(skill, 177);
    let level = level_of(&area, m, skill);
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert!(!area.st.units[fetish as usize].states.get(25));
    assert!(!area.st.units[other as usize].states.get(25));
    assert!(area.st.units[fetish as usize].states.lists.iter().all(|l| l.state != 25));
    assert!(unported_of(&area).is_empty(), "{:?}", unported_of(&area));
}

/// Start 60 queues leech with hit flag 2 on success and nothing on a miss.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st60_suck_blood_start_queues_a_leech_hit() {
    let (mut area, m) = fx(&[29], &[]);
    let (m, skill) = (m[0], skill_of(true, 60));
    assert_eq!(skill, 289);
    let level = level_of(&area, m, skill);
    assert!(!area.with_ctx(|c| c.mon_start(m, skill, level)), "no target");
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, level)));
    if let Some(e) = area.st.units[m as usize].combat_queue.first() {
        assert_ne!(e.damage.result_flags & 1, 0);
        assert_ne!(e.damage.hit_flags & 2, 0);
    }
}

/// Start 62 stores the minion spawn class, position and mode.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st62_minion_spawner_reads_its_spawn() {
    let spawner = installed_rules(484).class;
    let (mut area, m) = fx(&[484], &[]);
    let (m, skill) = (m[0], skill_of(true, 62));
    assert_eq!(skill, 302);
    area.st.combat.current_skill.insert(m, skill);
    let at = upos(&area, m);
    let mode = if (0..16).contains(&spawner.spawn_mode) { i32::from(spawner.spawn_mode) } else { 1 };
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert_eq!(params(&area, m, skill), [i32::from(spawner.spawn), at.0 + i32::from(spawner.spawn_x), at.1 + i32::from(spawner.spawn_y), mode]);
}

/// Effect 135 assigns the spawner as owner and overlay 202 to the rewardless summon.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do135_spawner_spawns_from_params() {
    let class = i32::from(installed_rules(484).class.spawn);
    let (mut area, m) = fx(&[484], &[class]);
    let (m, skill) = (m[0], skill_of(false, 135));
    area.st.combat.current_skill.insert(m, skill);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    let before = area.st.events.len();
    assert!(area.with_ctx(|c| c.mon_do(m, skill, 1)));
    let spawned = monsters_of(&area, class);
    assert_eq!(spawned.len(), 1);
    let s = spawned[0];
    assert!(area.st.combat.summon.has_flag(s, super::summon::uflag::NOXP) && area.st.combat.summon.has_flag(s, super::summon::uflag::NOTC));
    assert_eq!(area.st.combat.summon.stored_owner.get(&s), Some(&m));
    assert!(area.st.events[before..].iter().any(|e| matches!(e, Event::Overlay { unit, overlay: 202, .. } if *unit == s)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do136_death_maul_starts_at_the_target_and_scales_lifetime_from_the_caster() {
    let (mut area, ids) = fx(&[530], &[]);
    extend_path_grid(&mut area);
    let (caster, skill) = (ids[0], 308);
    let level = level_of(&area, caster, skill);
    let (x, y) = upos(&area, caster);
    let target = upos(&area, PLAYER);
    let point = (x + 12, y);
    let unit = &mut area.st.units[caster as usize];
    unit.path.dynamic.as_mut().unwrap().set_sp1(point.0 as u16, point.1 as u16);
    unit.target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_do(caster, skill, level)));
    let strike = &area.st.combat.flights[&area.st.combat.missile_counter];
    assert_eq!((strike.owner, strike.missile, strike.fixed, strike.velocity), (caster, 502, center(target), 0));
    let close_frames = strike.total;
    assert_eq!(strike.remaining, close_frames);

    // At twelve subtiles the cast point gives the full lifetime. The player was four away.
    area.st.units[caster as usize].target = None;
    assert!(area.with_ctx(|c| c.mon_do(caster, skill, level)));
    let strike = &area.st.combat.flights[&area.st.combat.missile_counter];
    assert_eq!(strike.fixed, center(point));
    assert_eq!(close_frames, 4 * strike.total / 24 + strike.total / 2);

    area.st.units[caster as usize].path.dynamic.as_mut().unwrap().set_sp1((x + 101) as u16, y as u16);
    assert!(!area.with_ctx(|c| c.mon_do(caster, skill, level)));
    assert_eq!(area.st.combat.flights.len(), 2);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dire_wolf_rechecks_the_corpse_at_the_bite() {
    // Both skeletons and zombies pass the search. Only the zombie is soft.
    for (class, removed, claimed) in [(0, false, false), (5, false, false), (5, true, false), (5, false, true)] {
        let (mut area, ids) = fx(&[421, class, 426], &[]);
        let (wolf, corpse, vine) = (ids[0], ids[1], ids[2]);
        area.st.units[corpse as usize].mode = mode::DEAD;
        assert!(area.with_ctx(|ctx| ctx.is_selectable_corpse(corpse)));
        cast_monster_slot(&mut area, wolf, 0, Some(corpse));
        assert_eq!(area.st.combat.current_skill[&wolf], 314);
        assert_eq!(area.st.units[wolf as usize].target, Some(corpse));
        if removed {
            area.with_ctx(|ctx| ctx.free_unit(corpse));
        } else if claimed {
            area.with_ctx(|ctx| ctx.assign_minion_owner(vine, Some(PLAYER), false, false));
            cast_monster_slot(&mut area, vine, 0, Some(corpse));
            assert!(area.st.units[corpse as usize].state(item_events::STATE_CORPSE_NOSELECT));
        }
        area.with_ctx(|ctx| ctx.mon_process_skill_cast(wolf));
        let caster = &area.st.units[wolf as usize];
        let eaten = class == 5 && !removed && !claimed;
        assert_eq!(caster.state(138), eaten);
        assert_eq!(area.st.units[corpse as usize].state(skill_bar::STATE_CORPSE_NODRAW), eaten);
        assert_eq!(caster.target, (!removed).then_some(corpse));
        assert_eq!(caster.path.dynamic.as_ref().unwrap().target_unit.map(|t| t.id), caster.target);
    }
}

/// Start 63 makes the corpse unselectable and launches Cycle of Life missile 498.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn st63_corpse_cycler_takes_a_corpse() {
    let (mut area, ids) = fx(&[426, 29, 29], &[]);
    let (m, owner, corpse, skill) = (ids[0], ids[1], ids[2], skill_of(true, 63));
    assert_eq!(skill, 307);
    area.st.units[m as usize].target = Some(corpse);
    if let Some(ai) = area.st.units[m as usize].ai.as_mut() {
        ai.ai.owner_ex_guid = u32::MAX;
    }
    assert!(!area.with_ctx(|c| c.mon_start(m, skill, 1)), "no AI owner");
    area.with_ctx(|c| c.assign_minion_owner(m, Some(owner), false, false));
    assert_eq!(area.with_ctx(|c| c.ai_owner(m)), Some(owner));
    let guid = area.st.units[corpse as usize].guid;
    assert!(area.with_ctx(|c| c.mon_start(m, skill, 1)));
    assert!(area.st.units[corpse as usize].states.get(super::item_events::STATE_CORPSE_NOSELECT));
    assert!(area.st.combat.flights.values().any(|f| f.missile == 498 && f.owner == owner));
    assert!(area.st.units[m as usize].queue.iter().any(|q| matches!(q, crate::monster::unit_queue::QueuedMsg::Progressive { skill: 307, level: 1, target_guid, .. } if *target_guid == guid)));
    assert!(!area.with_ctx(|c| c.mon_start(m, skill, 1)), "taken");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dire_wolf_rage_adds_damage_until_the_aura_expires() {
    let (mut area, ids) = fx(&[421, 5], &[]);
    let (wolf, corpse) = (ids[0], ids[1]);
    area.st.units[corpse as usize].mode = mode::DEAD;
    cast_monster_slot(&mut area, wolf, 0, Some(corpse));
    let before = area.st.units[wolf as usize].stat(cstat::DAMAGEPERCENT);
    area.with_ctx(|ctx| ctx.mon_process_skill_cast(wolf));
    let caster = &area.st.units[wolf as usize];
    let rage = &caster.states.lists[caster.states.by_state(138).unwrap()];
    assert_eq!(rage.timeout, area.st.frame as i32 + 500);
    assert_eq!(rage.base(cstat::DAMAGEPERCENT), 100);
    assert_eq!(caster.stat(cstat::DAMAGEPERCENT), before + 100);
    area.st.frame = rage.timeout as u32;
    area.with_ctx(|ctx| ctx.remove_stat_lists_after_timeout(wolf));
    let caster = &area.st.units[wolf as usize];
    assert!(!caster.state(138));
    assert_eq!(caster.stat(cstat::DAMAGEPERCENT), before);
}

/// Effect 88 fires Andariel's spray without a skill ID. Missing aim coordinates and target prevent
/// firing.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do88_andariel_spray_fires_from_the_body() {
    let (mut area, m) = fx(&[156], &[]);
    let (m, skill) = (m[0], skill_of(false, 88));
    assert_eq!(skill, 164);
    let level = level_of(&area, m, skill);
    area.st.combat.current_skill.insert(m, skill);
    area.st.units[m as usize].path.dynamic.as_mut().unwrap().set_sp1(0, 0);
    assert!(!area.with_ctx(|c| c.mon_do(m, skill, level)), "no point");
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_start(m, skill, level)), "st 46 stores the point");
    area.st.units[m as usize].anim.gfx_frame = 6 << 8;
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    let f: Vec<_> = area.st.combat.flights.values().filter(|f| f.missile == 32).collect();
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].owner, f[0].skill, f[0].level), (m, 0, level));
}

/// Effect 127 requires a queued hit and heals from damage capped at the victim's life before the hit
/// lands.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do127_suck_blood_heals_on_the_hit() {
    let (mut area, m) = fx(&[29], &[]);
    let (m, skill) = (m[0], skill_of(false, 127));
    assert_eq!(skill, 289);
    let level = level_of(&area, m, skill);
    area.st.units[m as usize].target = Some(PLAYER);
    assert!(!area.with_ctx(|c| c.mon_do(m, skill, level)), "no queued hit");
    let phys = 40 << 8;
    area.st.units[m as usize].combat_queue.push(crate::monster::live::CombatEntry { target: PLAYER, damage: Damage { result_flags: 1, phys, ..Damage::default() } });
    let max = area.st.units[m as usize].stat(stat::MAXHP);
    area.st.units[m as usize].set(stat::HITPOINTS, 1 << 8);
    let dealt = phys.min(area.st.units[PLAYER as usize].stat(stat::HITPOINTS));
    let new = (1 << 8) + apply_percent(dealt, calc(&mut area, m, skill, 0), 100);
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert_eq!(area.st.units[m as usize].stat(stat::HITPOINTS), if new.max(1) < max { new.max(1) } else { max });
    assert!(area.st.units[m as usize].combat_queue.is_empty());
}

/// Effect 128 gives each minion command 1 until the calculated deadline and marks the target with
/// overlay 133.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do128_cry_for_help_commands_the_minions() {
    let (mut area, ids) = fx(&[479, 29], &[]);
    let (m, minion, skill) = (ids[0], ids[1], skill_of(false, 128));
    assert_eq!(skill, 290);
    let level = level_of(&area, m, skill);
    area.with_ctx(|c| {
        c.assign_minion_owner(m, Some(m), true, false);
        c.assign_minion_owner(minion, Some(m), false, false);
        c.add_minion_to_list(m, Some(minion));
    });
    area.st.units[m as usize].target = Some(PLAYER);
    let until = area.st.frame as i32 + calc(&mut area, m, skill, 0).max(1);
    let before = area.st.events.len();
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    let guid = area.st.units[PLAYER as usize].guid as i32;
    assert_eq!(area.st.ai.current_cmd(minion), Some([1, UNIT_PLAYER as i32, guid, until, 0]));
    assert!(area.st.events[before..].iter().any(|e| matches!(e, Event::Overlay { unit: PLAYER, overlay: 133, .. })));
}

fn imp_timer_pass(area: &mut Area, frame: u32) {
    area.st.frame = frame;
    area.dispatch_timer_families(frame as i32, &[crate::unit_timers::TimerFamily::Monster]);
}

/// Effect 129 mounts and dismounts an Imp using attachment state 143.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do129_imp_attaches_and_detaches() {
    use crate::monster::live::combat::skill_druid::DruidEvent;
    for low_life in [false, true] {
        let (mut area, ids) = fx(&[492, 0x1B3], &[]);
        let (imp, host, skill) = (ids[0], ids[1], skill_of(false, 129));
        assert_eq!(skill, 330);
        let level = level_of(&area, imp, skill);
        area.st.units[imp as usize].target = Some(host);
        assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
        assert_eq!(upos(&area, imp), upos(&area, host));
        assert!(area.st.units[imp as usize].states.get(143));
        assert_eq!(area.st.combat.summon.stored_owner.get(&imp), Some(&host));
        assert_eq!(area.st.combat.summon.stored_owner.get(&host), Some(&imp));
        assert_eq!(flags_of(&mut area, imp) & UNITFLAG_TARGET_BITS, 0);
        if low_life {
            let max = area.st.units[imp as usize].stat(stat::MAXHP);
            area.st.units[imp as usize].set(stat::HITPOINTS, max / 20);
        }
        area.st.units[imp as usize].target = Some(PLAYER);
        assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
        assert!(!area.st.units[imp as usize].states.get(143));
        assert_eq!(source_unit(&area, imp), None);
        assert_eq!(source_unit(&area, host), None);
        assert!(area.st.combat.summon.stored_owner.is_empty());
        let before = area.st.combat.druid.log.len();
        let landing = upos(&area, imp);
        imp_timer_pass(&mut area, 1);
        assert_eq!(upos(&area, imp), landing);
        if low_life {
            assert!(area.st.events.iter().any(|e| matches!(e, Event::Kill { victim, .. } if *victim == imp)) || area.st.units[imp as usize].mode == mode::DEATH);
            assert_eq!(flags_of(&mut area, imp) & UNITFLAG_TARGET_BITS, 0);
            area.with_ctx(|c| c.free_unit(imp));
            imp_timer_pass(&mut area, 2);
            assert_eq!(&area.st.combat.druid.log[before..], &[DruidEvent::Skill { frame: 1, unit: imp, skill, level, func: 147, ok: true }]);
        } else {
            assert_eq!(area.st.combat.druid.log.len(), before, "a surviving rider cancels the follow timer");
            assert_eq!(flags_of(&mut area, imp) & UNITFLAG_TARGET_BITS, UNITFLAG_TARGET_BITS);
            assert_ne!(upos(&area, imp), upos(&area, host));
        }
    }
}

/// The recurring callback follows the stored host even when the rider has a different AI owner.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do147_imp_follows_only_the_stored_host() {
    use crate::monster::live::combat::skill_druid::DruidEvent;
    let (mut area, ids) = fx(&[492, 0x1B3], &[]);
    let (imp, host, skill) = (ids[0], ids[1], 330);
    let rules = &shared().rules;
    assert_eq!((rules.skills[330].srvdofunc, rules.skills[330].aurastate, rules.druid.active_func[143]), (129, 143, 147));
    let level = level_of(&area, imp, skill);
    let callback = |frame| DruidEvent::Skill { frame, unit: imp, skill, level, func: 147, ok: true };
    let start = area.st.combat.druid.log.len();
    area.st.units[imp as usize].target = Some(host);
    assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
    assert_eq!(area.st.combat.druid.log.len(), start);
    // The initial warp put them on the same cell. The next tick clears the movement flag.
    let rider = &mut area.st.units[imp as usize];
    rider.do_update = false;
    rider.path.dynamic.as_mut().unwrap().flags |= ms::PATH_FLAG_MOVED;
    imp_timer_pass(&mut area, 1);
    assert_eq!(&area.st.combat.druid.log[start..], &[callback(1)]);
    let rider = &area.st.units[imp as usize];
    assert!(!rider.do_update);
    assert_eq!(rider.path.dynamic.as_ref().unwrap().flags & ms::PATH_FLAG_MOVED, 0);

    let (x, y) = upos(&area, host);
    area.with_ctx(|c| {
        c.set_owner_guid_and_type(imp, PLAYER);
        c.relocate_monster(host, x + 4, y);
    });
    // Keep the host off-center to distinguish following its path from snapping to its cell.
    area.st.units[host as usize].path.dynamic.as_mut().unwrap().fixed[0] += 0x1000;
    imp_timer_pass(&mut area, 2);
    assert_eq!(upos(&area, imp), (x + 4, y));
    let rider = &area.st.units[imp as usize];
    assert!(!rider.do_update);
    let path = rider.path.dynamic.as_ref().unwrap();
    assert_eq!(path.fixed, area.st.units[host as usize].path.dynamic.as_ref().unwrap().fixed);
    assert_ne!(path.flags & ms::PATH_FLAG_MOVED, 0);

    area.with_ctx(|c| {
        c.relocate_monster(host, x, y);
        c.free_unit(host);
    });
    imp_timer_pass(&mut area, 3);
    assert_eq!(upos(&area, imp), (x + 4, y));
    area.with_ctx(|c| c.free_unit(imp));
    imp_timer_pass(&mut area, 4);
    assert_eq!(&area.st.combat.druid.log[start..], &[callback(1), callback(2), callback(3)]);
    assert!(unported_of(&area).is_empty(), "{:?}", unported_of(&area));
}

/// Losing the target between the cast and its action frame leaves the stored point usable.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do129_imp_uses_cast_point_when_host_disappears() {
    let (mut area, ids) = fx(&[492, 441], &[]);
    let (imp, host, skill) = (ids[0], ids[1], 330);
    let level = level_of(&area, imp, skill);
    let (x, y) = upos(&area, host);
    let rider = &mut area.st.units[imp as usize];
    rider.target = Some(host);
    let path = rider.path.dynamic.as_mut().unwrap();
    path.set_sp1(x as u16, y as u16);
    path.set_target(Some(crate::path::TargetRef { kind: crate::path::UnitKind::Monster, id: host }));
    area.with_ctx(|c| {
        c.relocate_monster(host, x + 4, y);
        c.free_unit(host);
        assert!(c.mon_do(imp, skill, level));
    });
    assert_eq!(area.st.units[imp as usize].target, None);
    assert_eq!(upos(&area, imp), (x, y));
    assert!(!area.st.units[imp as usize].states.get(143));
    assert_eq!(source_unit(&area, imp), None);
}

/// A lost host leaves the rider's states and callback in place. Remounting replaces the
/// source and the callback, and a subsequent jump clears both sides of the new link.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do147_imp_remounts_after_host_loss_and_stops_on_detach() {
    use crate::monster::live::combat::skill_druid::DruidEvent;
    let (mut area, ids) = fx(&[492, 435, 441], &[]);
    let (imp, tower, beast, skill) = (ids[0], ids[1], ids[2], 330);
    let level = level_of(&area, imp, skill);
    let [imp_source, tower_source, beast_source] = [imp, tower, beast].map(|u| Some((UNIT_MONSTER as i32, area.st.units[u as usize].guid as i32)));
    let cast = |area: &mut Area, target| {
        area.st.units[imp as usize].target = Some(target);
        assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
    };
    let start = area.st.combat.druid.log.len();
    cast(&mut area, tower);
    area.with_ctx(|c| c.free_unit(tower));
    imp_timer_pass(&mut area, 1);
    assert!(area.st.units[imp as usize].states.get(143));
    assert_eq!(source_unit(&area, imp), tower_source);
    assert_eq!(flags_of(&mut area, imp) & UNITFLAG_TARGET_BITS, 0);

    cast(&mut area, beast);
    assert!(area.st.units[imp as usize].states.get(143));
    assert_eq!(source_unit(&area, imp), beast_source);
    assert_eq!(source_unit(&area, beast), imp_source);
    assert_eq!(upos(&area, imp), upos(&area, beast));
    let (x, y) = upos(&area, beast);
    area.with_ctx(|c| c.relocate_monster(beast, x + 4, y));
    imp_timer_pass(&mut area, 2);
    assert_eq!(upos(&area, imp), (x + 4, y));

    cast(&mut area, PLAYER);
    assert!(!area.st.units[imp as usize].states.get(143));
    assert!(!area.st.combat.summon.stored_owner.contains_key(&imp));
    assert!(!area.st.combat.summon.stored_owner.contains_key(&beast));
    assert_eq!(source_unit(&area, imp), None);
    assert_eq!(source_unit(&area, beast), None);
    assert_eq!(flags_of(&mut area, imp) & UNITFLAG_TARGET_BITS, UNITFLAG_TARGET_BITS);
    imp_timer_pass(&mut area, 3);
    let callback = |frame| DruidEvent::Skill { frame, unit: imp, skill, level, func: 147, ok: true };
    assert_eq!(&area.st.combat.druid.log[start..], &[callback(1), callback(2)]);
}

/// The state messages queued for `unit` since the last `clear_changes`, decoded; the changes
/// are cleared afterwards.
fn state_messages(area: &mut Area, unit: UnitId) -> Vec<d2_gs::unit_states::StateMessage> {
    let rules = &area.st.rules.states;
    let u = &area.st.units[unit as usize];
    let packets = crate::monster::states::delta_packets(u.kind as u8, u.guid, &u.states, rules);
    let decoded = packets
        .iter()
        .map(|p| {
            let (message, len) = d2_gs::unit_states::decode_state_message(p, |s| crate::monster::states::send_width(rules, s)).unwrap();
            assert_eq!(len, p.len());
            message
        })
        .collect();
    area.st.units[unit as usize].states.clear_changes();
    decoded
}

/// State 98 `sourceunit` of `unit`: its list's (353 `source_unit_type`, 354 `source_unit_id`).
fn source_unit(area: &Area, unit: UnitId) -> Option<(i32, i32)> {
    let states = &area.st.units[unit as usize].states;
    if !states.get(98) {
        assert!(states.by_state(98).is_none(), "a 98 list without the state");
        return None;
    }
    let list = &states.lists[states.by_state(98).expect("state 98 list")];
    Some((list.base(353), list.base(354)))
}

/// do 129 states: attaching sets `attached` (143) on the imp and `sourceunit` (98) with
/// 353/354 = the other unit's type and GUID on both units, sent as 0xA7 143 and 0xA8 98 with
/// its two stats; the jump-off detach ends both (0xA9) and frees the 98 lists. Host death: a
/// Siege Beast (class 441, base 0x1B9, `deathDmg`) makes the rider cast the skill at a free
/// cell, whose do detaches it; a Barricade Tower (class 435, base 0x1B3, `SplEndDeath` 2) kills
/// the rider at its death end, the rider's corpse keeping both states (`monstaydeath`).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do129_imp_attach_states_and_host_death() {
    use d2_gs::unit_states::StateMessage as M;
    let skill = skill_of(false, 129);
    for (host_class, how) in [(435, "jump"), (441, "beast death"), (435, "tower death")] {
        let (mut area, ids) = fx(&[492, host_class], &[]);
        let (imp, host) = (ids[0], ids[1]);
        let (imp_guid, host_guid) = (area.st.units[imp as usize].guid, area.st.units[host as usize].guid);
        let level = level_of(&area, imp, skill);
        let _ = state_messages(&mut area, imp);
        let _ = state_messages(&mut area, host);
        area.st.units[imp as usize].target = Some(host);
        assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)), "{how}");
        assert!(area.st.units[imp as usize].states.get(143), "{how}");
        assert_eq!(source_unit(&area, imp), Some((UNIT_MONSTER as i32, host_guid as i32)), "{how}");
        assert_eq!(source_unit(&area, host), Some((UNIT_MONSTER as i32, imp_guid as i32)), "{how}");
        let sent = state_messages(&mut area, imp);
        let set98 = |guid: u32, other: u32| M::Set {
            unit_type: UNIT_MONSTER as u8,
            unit_id: guid,
            state: 98,
            stats: vec![
                d2_gs::unit_states::StateStat { stat: 353, param: 0, value: UNIT_MONSTER as i32 },
                d2_gs::unit_states::StateStat { stat: 354, param: 0, value: other as i32 },
            ],
        };
        assert!(sent.contains(&M::On { unit_type: UNIT_MONSTER as u8, unit_id: imp_guid, state: 143 }), "{how}: {sent:?}");
        assert!(sent.contains(&set98(imp_guid, host_guid)), "{how}: {sent:?}");
        let host_sent = state_messages(&mut area, host);
        assert_eq!(host_sent, vec![set98(host_guid, imp_guid)], "{how}");

        let off = |guid: u32, state: u8| M::Off { unit_type: UNIT_MONSTER as u8, unit_id: guid, state };
        match how {
            "jump" => {
                area.st.units[imp as usize].target = Some(PLAYER);
                assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
            }
            "beast death" => {
                area.with_ctx(|c| c.kill_monster_by(host, Some(PLAYER), true));
                assert_eq!(area.st.units[host as usize].mode, mode::DEATH);
                let imp_mode = u32::from(installed_rules(492).ai.sk_mode[0]);
                assert_eq!(i32::from(installed_rules(492).ai.skills[0]), skill);
                assert_eq!(area.st.units[imp as usize].mode, imp_mode, "the rider casts its jump-off");
                assert_eq!(area.st.combat.current_skill.get(&imp).copied(), Some(skill));
                assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
            }
            _ => {
                area.with_ctx(|c| c.kill_monster_by(host, Some(PLAYER), true));
                assert_eq!(area.st.units[host as usize].mode, mode::DEATH);
                assert_ne!(area.st.units[imp as usize].mode, mode::DEATH, "the rider lives until the death end");
                area.with_ctx(|c| c.handle_special_end_death(host));
                assert_eq!(area.st.units[host as usize].mode, mode::DEAD);
                assert_eq!(area.st.units[imp as usize].mode, mode::DEATH, "the tower takes its rider");
                assert_eq!(flags_of(&mut area, imp) & UNITFLAG_TARGET_BITS, 0);
                assert!(area.st.units[imp as usize].states.get(143));
                assert_eq!(source_unit(&area, imp), Some((UNIT_MONSTER as i32, host_guid as i32)));
                let sent = state_messages(&mut area, imp);
                assert!(!sent.contains(&off(imp_guid, 143)) && !sent.contains(&off(imp_guid, 98)), "{sent:?}");
                continue;
            }
        }
        assert!(!area.st.units[imp as usize].states.get(143), "{how}");
        assert_eq!(source_unit(&area, imp), None, "{how}");
        assert_eq!(source_unit(&area, host), None, "{how}");
        assert!(area.st.combat.summon.stored_owner.is_empty(), "{how}");
        let sent = state_messages(&mut area, imp);
        assert!(sent.contains(&off(imp_guid, 143)) && sent.contains(&off(imp_guid, 98)), "{how}: {sent:?}");
        let host_sent = state_messages(&mut area, host);
        assert!(host_sent.contains(&off(host_guid, 98)), "{how}: {host_sent:?}");
    }
}

/// do 129 states on the wire: after the mount the next frame queues 0xA7 143 and 0xA8 98 (353,
/// 354) of the imp and 0xA8 98 of the host to the client in view; after the jump-off the next
/// frame queues 0xA9 143 and 0xA9 98 of the imp and 0xA9 98 of the host.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do129_imp_states_reach_the_client() {
    use d2_gs::unit_states::{StateMessage as M, decode_state_message};
    let (mut area, ids) = fx(&[492, 435], &[]);
    let (imp, host) = (ids[0], ids[1]);
    let (imp_guid, host_guid) = (area.st.units[imp as usize].guid, area.st.units[host as usize].guid);
    let mut client = archer_client(0xFFFF, 0).client;
    client.connection_state = crate::egress::frame::STATE_IN_GAME;
    client.room = Some(0);
    client.adjacent_rooms = vec![0];
    let mut game = crate::egress::frame::Game { clients: vec![client], ..Default::default() };
    area.game_loop(&mut game).unwrap();
    let _ = super::amazon_summons::take_packets(&mut game, 0);
    let frame_states = |area: &mut Area, game: &mut crate::egress::frame::Game| -> Vec<M> {
        area.game_loop(game).unwrap();
        let rules = &area.st.rules.states;
        super::amazon_summons::take_packets(game, 0)
            .iter()
            .filter(|p| matches!(p[0], 0xA7 | 0xA8 | 0xA9))
            .map(|p| decode_state_message(p, |s| crate::monster::states::send_width(rules, s)).unwrap().0)
            .filter(|m| matches!(m.unit(), (1, g) if g == imp_guid || g == host_guid))
            .collect()
    };
    let skill = skill_of(false, 129);
    let level = level_of(&area, imp, skill);
    area.st.units[imp as usize].target = Some(host);
    assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
    let sent = frame_states(&mut area, &mut game);
    let set98 = |guid: u32, other: u32| M::Set {
        unit_type: 1,
        unit_id: guid,
        state: 98,
        stats: vec![d2_gs::unit_states::StateStat { stat: 353, param: 0, value: 1 }, d2_gs::unit_states::StateStat { stat: 354, param: 0, value: other as i32 }],
    };
    assert!(sent.contains(&M::On { unit_type: 1, unit_id: imp_guid, state: 143 }), "{sent:?}");
    assert!(sent.contains(&set98(imp_guid, host_guid)), "{sent:?}");
    assert!(sent.contains(&set98(host_guid, imp_guid)), "{sent:?}");

    area.st.units[imp as usize].target = Some(PLAYER);
    assert!(area.with_ctx(|c| c.mon_do(imp, skill, level)));
    let sent = frame_states(&mut area, &mut game);
    for (guid, state) in [(imp_guid, 143), (imp_guid, 98), (host_guid, 98)] {
        assert!(sent.contains(&M::Off { unit_type: 1, unit_id: guid, state }), "{guid:#x} {state}: {sent:?}");
    }
}

/// Run the Imp's decision through the game loop with a Demon Imp and Crush Beast from the Frigid
/// Highlands.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn imp_ai_mounts_a_crush_beast_on_the_wire() {
    use d2_gs::skill_casts::{CastPacket, parse_cast};
    use d2_gs::unit_states::{StateMessage as M, decode_state_message};
    let skill = skill_of(false, 129);
    assert_eq!(skill, 330);
    assert_eq!((i32::from(installed_rules(492).ai.skills[0]), installed_rules(492).ai.sk_mode[0]), (330, 8));
    assert_eq!(installed_rules(442).class.base_id, 0x1B9);
    let (mut area, ids) = fx(&[492, 442], &[]);
    // Load the four Imp class rows needed by the AI.
    super::summon_tests::install_monstats(&mut area);
    let (imp, beast) = (ids[0], ids[1]);
    let (imp_guid, beast_guid) = (area.st.units[imp as usize].guid, area.st.units[beast as usize].guid);
    assert_eq!(area.st.units[imp as usize].ai.as_ref().map(|m| m.ai.arg0), Some(-1), "InitializeImp");
    let mut client = archer_client(0xFFFF, 0).client;
    // The game loop imports life from the client before every frame. Keep the archer
    // alive as an AI target through the attacks preceding the mount.
    let archer = client.unit.as_mut().unwrap();
    archer.max_life = 0x7FFF << 8;
    archer.hitpoints = archer.max_life;
    client.connection_state = crate::egress::frame::STATE_IN_GAME;
    client.room = Some(0);
    client.adjacent_rooms = vec![0];
    let mut game = crate::egress::frame::Game { clients: vec![client], ..Default::default() };
    let ours = |p: &[u8]| -> bool {
        let guid = |at: usize| p.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        matches!(guid(2), Some(g) if g == imp_guid || g == beast_guid) || matches!(guid(1), Some(g) if g == imp_guid || g == beast_guid)
    };
    let mut log: Vec<Vec<u8>> = Vec::new();
    let frame = |area: &mut Area, game: &mut crate::egress::frame::Game, log: &mut Vec<Vec<u8>>| {
        area.game_loop(game).unwrap();
        let packets = super::amazon_summons::take_packets(game, 0);
        log.extend(packets.into_iter().filter(|p| ours(p)));
    };
    let mounted = |area: &Area| area.st.combat.summon.stored_owner.get(&imp) == Some(&beast);
    for _ in 0..600 {
        frame(&mut area, &mut game, &mut log);
        assert!(area.st.units[PLAYER as usize].stat(stat::HITPOINTS) > 0, "the Imp lost its target at frame {}", game.frame);
        if mounted(&area) {
            break;
        }
    }
    let trace = |log: &[Vec<u8>]| log.iter().map(|p| format!("{:02x?}", p)).collect::<Vec<_>>().join("\n");
    let imp_events = |area: &Area| {
        let unit_of = |e: &&Event| match e {
            Event::Think { unit, .. } | Event::Unported { unit, .. } | Event::Mode { unit, .. } => Some(*unit),
            _ => None,
        };
        area.st.events.iter().filter(|e| unit_of(e) == Some(imp)).map(|e| format!("{e:?}")).take(40).collect::<Vec<_>>().join("\n")
    };
    assert!(
        mounted(&area),
        "the imp never mounted; arg0 {:?}\n{}\n{}",
        area.st.units[imp as usize].ai.as_ref().map(|m| m.ai.arg0),
        trace(&log),
        imp_events(&area)
    );
    let before_mount = log.len();
    frame(&mut area, &mut game, &mut log);
    let rules = &area.st.rules.states;
    // One mode change sends exactly one 0x4C cast of skill 330 targeting the beast.
    let casts_330 = |log: &[Vec<u8>]| -> Vec<CastPacket> {
        log.iter()
            .filter_map(|p| parse_cast(p).map(|(c, _)| c))
            .filter(|c| matches!(*c, CastPacket::OnUnit { unit_id, skill: 330, .. } | CastPacket::AtPoint { unit_id, skill: 330, .. } if unit_id == imp_guid))
            .collect()
    };
    let casts = casts_330(&log);
    assert_eq!(casts.len(), 1, "one 330 cast message for the mount\n{}", trace(&log));
    assert!(
        matches!(casts[0], CastPacket::OnUnit { queued: false, unit_type: 1, target_type: 1, target_id, .. } if target_id == beast_guid),
        "no 0x4C 330 on the beast\n{}",
        trace(&log)
    );
    assert!(
        !log[..before_mount].iter().any(|p| matches!(p[0], 0x6B | 0x6C) && p[1..5] == imp_guid.to_le_bytes() && matches!(p[5], 0x0C | 0x0D)),
        "a Skill1 mode-table message for the casting imp\n{}",
        trace(&log)
    );
    let states: Vec<M> = log
        .iter()
        .filter(|p| matches!(p[0], 0xA7 | 0xA8 | 0xA9))
        .map(|p| decode_state_message(p, |s| crate::monster::states::send_width(rules, s)).unwrap().0)
        .collect();
    let set98 = |guid: u32, other: u32| M::Set {
        unit_type: 1,
        unit_id: guid,
        state: 98,
        stats: vec![d2_gs::unit_states::StateStat { stat: 353, param: 0, value: 1 }, d2_gs::unit_states::StateStat { stat: 354, param: 0, value: other as i32 }],
    };
    assert!(states.contains(&M::On { unit_type: 1, unit_id: imp_guid, state: 143 }), "{states:?}");
    assert!(states.contains(&set98(imp_guid, beast_guid)), "{states:?}");
    assert!(states.contains(&set98(beast_guid, imp_guid)), "{states:?}");
    assert_eq!(upos(&area, imp), upos(&area, beast));
    // Relocation sends the rider's warp (0x15) onto the beast's cell.
    let warp = |guid: u32, (x, y): (i32, i32)| {
        let mut p = vec![0x15, 1];
        p.extend_from_slice(&guid.to_le_bytes());
        p.extend_from_slice(&(x as u16).to_le_bytes());
        p.extend_from_slice(&(y as u16).to_le_bytes());
        p.push(1);
        p
    };
    assert!(log.contains(&warp(imp_guid, upos(&area, beast))), "no 0x15 onto the beast\n{}", trace(&log));
    println!("mount:\n{}", trace(&log));

    // The beast dies: the rider jumps off at a free cell and its do detaches it.
    log.clear();
    area.with_ctx(|c| c.kill_monster_by(beast, Some(PLAYER), true));
    assert_eq!(area.st.units[imp as usize].mode, 8, "the rider casts its jump-off");
    let sp1 = area.st.units[imp as usize].path.dynamic.as_ref().map(|p| p.target).unwrap();
    for _ in 0..200 {
        frame(&mut area, &mut game, &mut log);
        if !area.st.units[imp as usize].states.get(143) {
            break;
        }
    }
    frame(&mut area, &mut game, &mut log);
    let rules = &area.st.rules.states;
    // Exactly one 0x4D at SP1: the relocation is a warp, not a second cast message at a reset
    // path point.
    let casts = casts_330(&log);
    assert_eq!(casts.len(), 1, "one 330 cast message for the jump-off\n{}", trace(&log));
    assert!(
        matches!(casts[0], CastPacket::AtPoint { queued: false, unit_type: 1, x, y, .. } if [x, y] == sp1),
        "no 0x4D 330 at {sp1:?}\n{}",
        trace(&log)
    );
    assert!(log.contains(&warp(imp_guid, upos(&area, imp))), "no 0x15 to the jump-off cell\n{}", trace(&log));
    let states: Vec<M> = log
        .iter()
        .filter(|p| matches!(p[0], 0xA7 | 0xA8 | 0xA9))
        .map(|p| decode_state_message(p, |s| crate::monster::states::send_width(rules, s)).unwrap().0)
        .collect();
    for (guid, state) in [(imp_guid, 143), (imp_guid, 98), (beast_guid, 98)] {
        assert!(states.contains(&M::Off { unit_type: 1, unit_id: guid, state }), "{guid:#x} {state}: {states:?}");
    }
    assert!(area.st.combat.summon.stored_owner.is_empty());
    println!("jump-off:\n{}", trace(&log));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do131_bloodlust_preserves_the_minions_current_walk_speed() {
    let (mut area, ids) = fx(&[479, 455], &[]);
    let (caster, minion) = (ids[0], ids[1]);
    let skill = skill_of(false, 131);
    let level = level_of(&area, caster, skill);
    assert!(calc(&mut area, caster, skill, 0) > 0);
    area.with_ctx(|ctx| {
        ctx.set_anim_mode(caster, mode::ATTACK1);
        ctx.set_anim_mode(minion, mode::WALK);
        let caster_speed = ctx.u(caster).anim.speed;
        assert!(caster_speed > 0);
        ctx.um(caster).anim.speed = 0;
        ctx.um(caster).target = Some(minion);
        ctx.um(caster).seed = Seed::from_words(0, 100); // Roll zero to grant the buff.
        let velocity = |unit: &crate::monster::live::Unit| unit.path.dynamic.as_ref().unwrap().velocity;
        let before = ctx.u(minion);
        let (speed, walk, percent) = (before.anim.speed, velocity(before), before.stat(stat::VELOCITYPERCENT));

        assert!(ctx.mon_do(caster, skill, level));
        assert_eq!(ctx.u(caster).anim.speed, caster_speed);
        let buffed = ctx.u(minion);
        assert!(buffed.states.get(141));
        assert!(buffed.stat(stat::VELOCITYPERCENT) > percent);
        assert_eq!((buffed.anim.speed, velocity(buffed)), (speed, walk));

        ctx.set_anim_mode(minion, mode::NEUTRAL);
        ctx.set_anim_mode(minion, mode::WALK);
        assert!(velocity(ctx.u(minion)) > walk);
    });
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do131_transformation_cancels_the_minions_pending_think() {
    use crate::monster::anim::EVENT_END_ANIM;
    use crate::monster::live::EVENT_REMOVE_STATE;
    use crate::unit_timers::TimerFamily::Monster;

    let (mut area, ids) = fx(&[479, 453], &[461]);
    let (caster, minion) = (ids[0], ids[1]);
    let skill = skill_of(false, 131);
    let level = level_of(&area, caster, skill);
    let due = area.st.frame + 4;
    area.with_ctx(|ctx| {
        ctx.remove_kind(minion, EVENT_AI_THINK);
        ctx.set_event_kind(minion, EVENT_AI_THINK, due, 0, 0);
        ctx.set_event_kind(minion, EVENT_REMOVE_STATE, due + 1, 0, 0);
        ctx.um(caster).target = Some(minion);
        ctx.um(caster).seed = Seed::from_words(0, 99); // Roll 99 to transform.
        assert!(ctx.mon_do(caster, skill, level));
    });
    assert_eq!(area.st.units[minion as usize].class_id, 461);
    assert_eq!(area.timers.pending_frame(Monster, &minion, EVENT_AI_THINK), 0);
    assert_eq!(area.timers.pending_frame(Monster, &minion, EVENT_REMOVE_STATE), 0);
    assert!(area.timers.pending_frame(Monster, &minion, EVENT_END_ANIM) > due as i32);

    area.st.frame = due;
    area.dispatch_timer_families(due as i32, &[Monster]);
    assert_eq!(area.st.units[minion as usize].mode, mode::SKILL1);
}

/// Effect 131 buffs ordinary targets. An eligible minion transforms along class 461's chain unless
/// the Overseer's roll grants the buff.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn do131_whip_buffs_or_transforms() {
    let rules = &shared().rules;
    let table = monstats();
    let minion = (0..table.len() as i32).find(|&id| table.ai(id).is_some_and(|r| i32::from(r.base_id) == 0x1C5)).unwrap();
    let skill = skill_of(false, 131);
    assert_eq!(skill, 295);
    let steps = i32::from(rules.monskill.chain[minion as usize]);
    let mut upgraded = installed_rules(461).class.base_id;
    for _ in 0..steps {
        upgraded = i32::from(table.ai(upgraded).unwrap().next_in_class);
    }

    let (mut area, ids) = fx(&[479, 29], &[]);
    let (m, other) = (ids[0], ids[1]);
    let level = level_of(&area, m, skill);
    area.st.units[m as usize].target = Some(other);
    assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
    assert!(area.st.units[other as usize].states.get(141), "buff");

    let classes = [461, upgraded];
    let game = crate::egress::frame::Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    for (spare, preload) in [(true, false), (false, true), (false, false)] {
        let (mut area, ids) = fx(&[479, minion], if preload { &classes } else { &[] });
        if !preload {
            super::summon_tests::install_monstats(&mut area);
        }
        let (m, t) = (ids[0], ids[1]);
        let _ = area.init_unit_packets(&game, 0, t as usize);
        assert!(area.st.units[t as usize].states.get(105));
        let seed = area.st.units[t as usize].seed.words();
        let level = level_of(&area, m, skill);
        let chance = calc(&mut area, m, skill, 0);
        let low = (1u32..).find(|&low| {
            let mut s = (low, 666);
            ((roll(&mut s) % 100) < chance as u32) == spare
        });
        area.st.units[m as usize].seed = Seed::from_words(low.unwrap(), 666);
        area.st.units[m as usize].target = Some(t);
        assert!(area.with_ctx(|c| c.mon_do(m, skill, level)));
        if spare {
            assert!(area.st.units[t as usize].states.get(141));
            assert!(area.st.units[t as usize].states.get(105));
            assert_eq!(area.st.units[t as usize].class_id, minion);
        } else {
            // Reassignment must not recreate the old class's alignment list.
            assert!(area.st.units[t as usize].states.by_state(105).is_none());
            let _ = area.init_unit_packets(&game, 0, t as usize);
            let changed = &area.st.units[t as usize];
            assert!(!changed.states.get(105));
            assert!(changed.states.by_state(105).is_none());
            assert_eq!(changed.class_id, upgraded, "transformed");
            assert_eq!(changed.ai.as_ref().unwrap().class_id, upgraded);
            assert_eq!(changed.path.dynamic.as_ref().unwrap().target, [0, 0]);
            // The new class initializes from the minion's current seed, just as on a fresh spawn.
            let spawn = SpawnSpec { guid: 1, x: 100, y: 100, seed, room: 0, class: None, creation_level: None };
            let fresh = Area::new(installed_rules(upgraded), &crate::egress::frame::Game::default(), &[], &[spawn]);
            assert_eq!(changed.components, fresh.st.units[0].components);
            assert_eq!(changed.seed.words(), fresh.st.units[0].seed.words());
            assert!(changed.states.get(142));
            let list = changed.states.lists.iter().find(|l| l.state == 142).expect("change class list");
            assert_eq!(list.base(355), upgraded);
        }
        assert!(unported_of(&area).is_empty(), "{:?}", unported_of(&area));
    }
}

/// Exercise every act boss skill against the archer, including clone and Pandemonium variants.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn act_boss_skills_reach_no_unported_function() {
    let rules = &shared().rules;
    let table = monstats();
    let mut fails = Vec::new();
    for boss in [156, 211, 242, 243, 544, 333, 704, 705, 706, 707, 708, 709] {
        // 562..=566: the tentacles Baal's skill 315 spawns.
        let (mut area, ids) = fx(&[boss], &[340, 341, 342, 343, 562, 563, 564, 565, 566]);
        let m = ids[0];
        let code = String::from_utf8_lossy(&installed_rules(boss).class.code).into_owned();
        let skills: Vec<i32> = table.ai(boss).unwrap().skills.iter().filter(|&&s| s >= 0).map(|&s| i32::from(s)).collect();
        println!("boss {boss} ({code}) skills {skills:?}");
        for skill in skills {
            let row = rules.skills[skill as usize];
            let level = level_of(&area, m, skill);
            area.st.units[m as usize].target = Some(PLAYER);
            area.st.combat.current_skill.insert(m, skill);
            let before = area.st.events.len();
            if area.with_ctx(|c| c.srv_start_skill(m, skill)) {
                area.with_ctx(|c| c.dispatch_srvdofunc(m, skill, level, row.srvdofunc));
            }
            for e in &area.st.events[before..] {
                if let Event::Unported { what, .. } = e {
                    fails.push(format!("boss {boss} ({code}) skill {skill} st {} do {}: {what}", row.srvstfunc, row.srvdofunc));
                }
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// The client in view of map room 0 for the game-loop cases.
fn room0_game() -> crate::egress::frame::Game {
    let mut client = archer_client(0xFFFF, 0).client;
    client.connection_state = crate::egress::frame::STATE_IN_GAME;
    client.room = Some(0);
    client.adjacent_rooms = vec![0];
    crate::egress::frame::Game { clients: vec![client], ..Default::default() }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_corpse_wave_visits_rooms_then_newest_links_before_sending_states() {
    use super::{skill_bar::STATE_CORPSE_NODRAW, skill_nec::NecEvent};
    use crate::monster::live::ai_view::LiveRoom;

    let (mut area, ids) = fx(&[543, 29, 29, 29, 29, 29], &[]);
    let baal = ids[0];
    let (x, y) = upos(&area, baal);
    let room = LiveRoom {
        rect: [x - 6, y - 5, 12, 10], near: vec![1, 0, 2], seed: Seed::initial_default(),
        town: false, los_draw: false, level: 131, populated: true,
    };
    area.set_rooms([
        (1, LiveRoom { rect: [x + 6, y - 5, 12, 10], ..room.clone() }),
        (2, LiveRoom { rect: [x + 18, y - 5, 12, 10], town: true, ..room.clone() }),
        (0, room),
    ]);
    for (&id, room) in ids[1..].iter().zip([0, 1, 1, 1, 2]) {
        let corpse = &mut area.st.units[id as usize];
        corpse.room = Some(room);
        corpse.mode = mode::DEAD;
    }
    // The oldest of the three monsters entered the neighboring room last.
    area.st.units[ids[2] as usize].room_link = crate::unit_guids::next_room_link();
    let aim = [x as u16, y as u16];
    area.with_ctx(|ctx| {
        ctx.um(baal).path.dynamic.as_mut().unwrap().set_sp1(aim[0], aim[1]);
        let change = crate::monster::ai::ModeChange { mode: mode::SKILL3, target: Some(baal), x: 0, y: 0, path_type: None };
        assert_eq!(ctx.lifecycle_transition(baal, change, true), 1);
    });
    area.clear_update_data();
    assert!(area.with_ctx(|ctx| ctx.mon_do(baal, 285, 1)));
    let exploded: Vec<_> = area.st.combat.nec_log.iter().filter_map(|event| match event {
        NecEvent::CorpseExplosion { corpse, .. } => Some(*corpse),
        _ => None,
    }).collect();
    assert_eq!(exploded, [ids[2], ids[4], ids[3], ids[1]]);
    // The room sends the most recently queued state first.
    let mut updates = [ids[2], ids[3], ids[4]];
    for id in updates {
        let corpse = &area.st.units[id as usize];
        assert!(corpse.states.get(STATE_CORPSE_NODRAW));
        assert_ne!(corpse.update_link, 0);
    }
    updates.sort_by_key(|&id| std::cmp::Reverse(area.st.units[id as usize].update_link));
    assert_eq!(updates, [ids[3], ids[4], ids[2]]);
    assert!(!area.st.units[ids[5] as usize].states.get(STATE_CORPSE_NODRAW));

    // The last corpse replaces the self target, so Neutral keeps the aim point.
    area.with_ctx(|ctx| {
        assert_eq!(ctx.u(baal).target, Some(ids[1]));
        ctx.end_animation(baal);
        let caster = ctx.u(baal);
        let path = caster.path.dynamic.as_ref().unwrap();
        assert_eq!((caster.mode, caster.target), (mode::NEUTRAL, Some(ids[1])));
        assert_eq!(path.target_unit, ctx.u(ids[1]).path_target_ref());
        assert_eq!(path.target, aim);
    });
}

/// Effect 140 rolls Uber Baal's tentacle count as difficulty plus two plus the low seed word modulo
/// three.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_tentacle_spawns_tentacles_from_spawn_parameters() {
    const UBER_BAAL: i32 = 709;
    const TENTACLES: [i32; 5] = [562, 563, 564, 565, 566];
    const SKILL_BAAL_TENTACLE: i32 = 315;
    let rules = &shared().rules;
    let mut fails = Vec::new();
    if rules.skills[285].srvdofunc != 141 || rules.skills[SKILL_BAAL_TENTACLE as usize].srvdofunc != 140 {
        fails.push(format!("skill rows: 285 do {}, 315 do {}", rules.skills[285].srvdofunc, rules.skills[315].srvdofunc));
    }
    for start in 0..9u32 {
        let (mut area, ids) = fx(&[UBER_BAAL], &TENTACLES);
        let baal = ids[0];
        let diff = (start % 3) as u8;
        area.st.rules.difficulty = diff;
        area.st.units[baal as usize].target = Some(PLAYER);
        area.st.units[baal as usize].seed = Seed::from_words(0x0BAA_0000 + start, 666);
        let mut expect = (0x0BAA_0000 + start, 666);
        let count = i32::from(diff) + 2 + (roll(&mut expect) % 3) as i32;
        let steps = (roll(&mut expect) & 1) as usize + usize::from(diff);
        roll(&mut expect);
        roll(&mut expect);
        let mut cells = Vec::new();
        let center = area.st.units[PLAYER as usize].pos;
        for _ in 0..count {
            let x = (roll(&mut expect) % 0x12) as i32 - 9 + center.0;
            let y = (roll(&mut expect) % 0x12) as i32 - 9 + center.1;
            cells.push((x, y));
        }
        let class = TENTACLES[steps];
        let before = area.st.units.len();
        let frame = area.st.frame as i32;
        let level = level_of(&area, baal, SKILL_BAAL_TENTACLE);
        if !area.with_ctx(|c| c.mon_do(baal, SKILL_BAAL_TENTACLE, level)) {
            fails.push(format!("seed {start}: do 140 refused"));
            continue;
        }
        if area.st.units[baal as usize].seed.words() != expect {
            fails.push(format!("seed {start}: Baal seed {:?}, want {expect:?}", area.st.units[baal as usize].seed.words()));
        }
        let spawned: Vec<UnitId> = (before..area.st.units.len()).map(|u| u as UnitId).collect();
        if spawned.is_empty() || spawned.len() > count as usize {
            fails.push(format!("seed {start}: {} spawned of {count}", spawned.len()));
        }
        for &t in &spawned {
            let u = &area.st.units[t as usize];
            if u.class_id != class || u.mode != mode::ATTACK1 || !cells.contains(&u.pos) {
                fails.push(format!("seed {start}: minion class {} mode {} at {:?}, want class {class} Attack1 on {cells:?}", u.class_id, u.mode, u.pos));
            }
            let flags = area.st.combat.summon.has_flag(t, super::summon::uflag::NOXP) && area.st.combat.summon.has_flag(t, super::summon::uflag::NOTC);
            let think = area.timers.pending_frame(crate::unit_timers::TimerFamily::Monster, &t, crate::monster::live::EVENT_AI_THINK);
            let owner = area.st.combat.summon.stored_owner.get(&t).copied();
            if !flags || think != frame + 0xF || owner != Some(baal) {
                fails.push(format!("seed {start}: minion flags {flags} think {think} (frame {frame}) owner {owner:?}"));
            }
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// Uber Diablo's Diablogeddon sets Armageddon and schedules the active state eight frames later.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn uber_diablo_armageddon_ticks_through_the_monster_timer() {
    use crate::monster::live::combat::skill_druid::{DruidEvent, EVENT_ACTIVE_STATE};
    const UBER_DIABLO: i32 = 705;
    const DIABLOGEDDON: i32 = 349;
    let row = shared().rules.skills[DIABLOGEDDON as usize];
    assert_eq!((row.srvdofunc, row.param[3]), (124, 8));
    let (mut area, ids) = fx(&[UBER_DIABLO], &[]);
    let diablo = ids[0];
    let tough = 0x7FFF << 8;
    area.st.units[PLAYER as usize].set(stat::MAXHP, tough);
    area.st.units[PLAYER as usize].set(stat::HITPOINTS, tough);
    let level = level_of(&area, diablo, DIABLOGEDDON);
    area.st.units[diablo as usize].target = Some(PLAYER);
    area.st.combat.current_skill.insert(diablo, DIABLOGEDDON);
    let frame = area.st.frame as i32;
    assert!(area.with_ctx(|c| c.dispatch_srvdofunc(diablo, DIABLOGEDDON, level, 124)));
    assert!(area.st.units[diablo as usize].state(row.aurastate as u32), "state {}", row.aurastate);
    let tick = area.timers.pending_frame(crate::unit_timers::TimerFamily::Monster, &diablo, EVENT_ACTIVE_STATE);
    assert_eq!(tick, frame + 8);
    let mut game = room0_game();
    for _ in 0..40 {
        area.game_loop(&mut game).unwrap();
    }
    let ticks = area.st.combat.druid.log.iter().filter(|e| matches!(e, DruidEvent::Tick { unit, func: 146, .. } if *unit == diablo)).count();
    let missile = row.srvmissile[1];
    let launches = area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Launch { missile: m, owner, .. } if *m == missile as usize && *owner == diablo)).count();
    assert!(ticks >= 3 && launches >= 1, "ticks {ticks} launches {launches} of missile {missile}: {:?}", area.st.combat.druid.log);
}

/// Placing a Neutral monster in an occupied room schedules its AI two frames ahead.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn spawn_in_an_occupied_room_reschedules_the_think() {
    const CLASS: i32 = 562;
    let mut thinks = Vec::new();
    for occupied in [false, true] {
        let (mut area, ids) = fx(&[CLASS], &[]);
        if occupied {
            area.st.occupied_rooms.insert(0);
        }
        let at = area.st.units[PLAYER as usize].pos;
        let frame = area.st.frame as i32;
        let m = area.with_ctx(|c| c.spawn_monster_at_room_pos(ids[0], 0, (at.0 - 6, at.1 + 6), CLASS, mode::NEUTRAL, -1, 0)).expect("spawn");
        let think = area.timers.pending_frame(crate::unit_timers::TimerFamily::Monster, &m, crate::monster::live::EVENT_AI_THINK);
        thinks.push(think - frame);
    }
    assert_eq!(thinks[1], 2, "think offsets (empty, occupied) {thinks:?}");
    assert_ne!(thinks[0], 2, "think offsets (empty, occupied) {thinks:?}");
}

/// Run a fresh animation through its action frames, stopping just before the end timer fires.
fn monster_at_mode_end(class: i32, start: u32, row: u32) -> (Area, UnitId) {
    let (mut area, ids) = fx(&[class], &[]);
    let unit = ids[0];
    let case = format!("class {class} mode {start}");
    assert_ne!(area.st.class_rules(unit).class.spl_get_mode_chart, 0, "{case}");
    area.with_ctx(|c| {
        assert_eq!(c.mode_row(unit, start), row, "{case}");
        c.remove_kind(unit, EVENT_AI_THINK);
        let (x, y) = c.u(unit).pos;
        let change = crate::monster::ai::ModeChange { mode: start, target: None, x, y, path_type: None };
        assert_eq!(c.lifecycle_transition(unit, change, true), 1, "{case}");
    });
    let end = area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_END_ANIM);
    assert!(end > area.st.frame as i32, "{case}: missing end timer");
    for frame in area.st.frame as i32 + 1..end {
        area.st.frame = frame as u32;
        area.dispatch_timer_families(frame, &[TimerFamily::Monster]);
    }
    assert_eq!(area.st.units[unit as usize].mode, start, "{case}");
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_AI_THINK), 0, "{case}");
    // Wait until the last frame so the action cannot kill the player. The ending
    // reads its target through the dynamic path before returning to Neutral.
    set_monster_target(&mut area, unit, Some(PLAYER));
    area.st.combat.current_skill.insert(unit, skill::ATTACK);
    area.st.frame = end as u32;
    area.st.events.clear();
    (area, unit)
}

fn check_neutral_end(class: i32, start: u32, row: u32) {
    let (mut area, unit) = monster_at_mode_end(class, start, row);
    let frame = area.st.frame;
    let case = format!("class {class} mode {start}");
    area.with_ctx(|c| c.set_state(unit, STATE_UNINTERRUPTABLE, true));
    area.dispatch_timer_families(frame as i32, &[TimerFamily::Monster]);
    let monster = &area.st.units[unit as usize];
    assert_eq!(area.st.events, [Event::Mode { frame, unit, mode: mode::NEUTRAL }], "{case}");
    assert_eq!((monster.mode, monster.target), (mode::NEUTRAL, Some(PLAYER)), "{case}");
    assert!(!monster.state(STATE_UNINTERRUPTABLE), "{case}");
    assert!(!area.st.combat.current_skill.contains_key(&unit), "{case}");
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_END_ANIM), 0, "{case}");
    let delay = i32::from(area.st.class_rules(unit).class.aidel[0]);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_AI_THINK), frame as i32 + delay, "{case}");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn diablo_skill3_and_skill4_end_in_neutral_with_a_delayed_think() {
    // Diablo, Diablo Clone and Pandemonium Diablo share both overrides.
    for class in [243, 333, 705] {
        check_neutral_end(class, mode::SKILL3, 17);
        check_neutral_end(class, mode::SKILL4, 16);
    }
}

const SOUL_MODES: [(u32, u32); 4] = [(mode::ATTACK1, 18), (mode::ATTACK2, 18), (mode::SKILL1, 19), (mode::SKILL2, 19)];

/// AI may change mode again, so check the transition before the decision.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trapped_soul_ends_attack_and_skill_in_skill1_with_a_think() {
    for (start, row) in SOUL_MODES {
        let (mut area, unit) = monster_at_mode_end(403, start, row);
        let frame = area.st.frame;
        area.dispatch_timer_families(frame as i32, &[TimerFamily::Monster]);
        let expected = [Event::Mode { frame, unit, mode: mode::SKILL1 }, Event::Think { frame, unit, function: "ThinkTrappedSoul" }];
        assert!(area.st.events.starts_with(&expected), "mode {start}: {:?}", area.st.events);
        assert!(!area.st.combat.current_skill.contains_key(&unit), "mode {start}");
    }
}

/// The timer dispatcher skips frozen units. Exercise the end callback's own freeze check directly.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn frozen_trapped_soul_restarts_skill1_without_thinking() {
    for (start, row) in SOUL_MODES {
        let (mut area, unit) = monster_at_mode_end(403, start, row);
        let frame = area.st.frame;
        area.with_ctx(|c| {
            c.set_state(unit, STATE_FREEZE, true);
            c.end_animation(unit);
        });
        assert_eq!(area.st.events, [Event::Mode { frame, unit, mode: mode::SKILL1 }], "mode {start}");
        assert_eq!(area.st.units[unit as usize].target, Some(PLAYER), "mode {start}");
        assert!(!area.st.combat.current_skill.contains_key(&unit), "mode {start}");
        assert!(area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_END_ANIM) > frame as i32, "mode {start}");
        assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &unit, EVENT_AI_THINK), 0, "mode {start}");
    }
}

/// Stop before the immediate AI decision can replace the restart's target.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trapped_soul_drops_a_departed_target_before_restarting_skill1() {
    for (start, row) in SOUL_MODES {
        let (mut area, unit) = monster_at_mode_end(403, start, row);
        area.remove_player(0);
        area.with_ctx(|c| {
            assert_eq!(c.u(unit).target, Some(PLAYER));
            c.set_state(unit, STATE_FREEZE, true);
            c.end_animation(unit);
            let soul = c.u(unit);
            let path = soul.path.dynamic.as_ref().unwrap();
            assert_eq!((soul.mode, soul.target), (mode::SKILL1, None), "mode {start}");
            assert!(path.target_unit.is_none(), "mode {start}");
            assert_eq!(path.target, [0, 0], "mode {start}");
        });
    }
}

/// The second Trapped Soul has the chart flag too, but keeps the ordinary attack and skill rows.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trapped_soul_404_ends_attack_and_skill_in_neutral() {
    for (start, _) in SOUL_MODES {
        check_neutral_end(404, start, start);
    }
}

#[path = "death_damage_tests.rs"]
mod death_damage_tests;

#[path = "death_spawn_tests.rs"]
mod death_spawn_tests;

#[path = "imp_host_visibility_tests.rs"]
mod imp_host_visibility_tests;

#[path = "imp_inferno_tests.rs"]
mod imp_inferno_tests;

#[path = "imp_update_order_tests.rs"]
mod imp_update_order_tests;

#[path = "imp_relocation_tests.rs"]
mod imp_relocation_tests;
#[path = "imp_walk_tests.rs"]
mod imp_walk_tests;

#[path = "mon_type_tests.rs"]
mod mon_type_tests;

#[path = "reanimated_horde_tests.rs"]
mod reanimated_horde_tests;

#[path = "resurrect_tests.rs"]
mod resurrect_tests;
