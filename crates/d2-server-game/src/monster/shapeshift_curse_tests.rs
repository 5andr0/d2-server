//! Lycanthropy formulas, Druid form restrictions and movement, elemental damage and Blood Golem
//! healing.

use super::super::skill_druid::DruidEvent;
use super::super::skill_nec::NecEvent;
use super::super::skill_sor::Other;
use super::*;

/// The raw records of an installed excel table (`count` dword, then the records).
fn raw_rows(member: &str, stride: usize) -> Vec<Vec<u8>> {
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let bytes = archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
    bytes[4..].chunks_exact(stride).map(<[u8]>::to_vec).collect()
}

/// Render skill bytecode as infix text independently of evaluation. Parameters and signed
/// constants use one, two or four bytes. Only `sklvl` takes three arguments.
pub(super) fn decode_calc(code: &[u8], offset: i32) -> String {
    if offset < 0 || offset as usize >= code.len() {
        return String::new();
    }
    let code = &code[offset as usize..];
    let mut stack: Vec<String> = Vec::new();
    let mut pc = 0usize;
    let names = ["min", "max", "rand", "skill", "miss", "stat", "sklvl"];
    let args = [2usize, 2, 2, 2, 2, 2, 3];
    let pop = |s: &mut Vec<String>| s.pop().unwrap_or_else(|| "0".into());
    while pc < code.len() {
        let op = code[pc];
        let rd = |n: usize| -> i32 {
            let b = &code[pc + 1..pc + 1 + n];
            match n {
                1 => i32::from(b[0] as i8),
                2 => i32::from(i16::from_le_bytes([b[0], b[1]])),
                _ => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            }
        };
        match op {
            1 => {
                let m = usize::from(code[pc + 1]);
                let n = args.get(m).copied().unwrap_or(0);
                let mut a: Vec<String> = (0..n).map(|_| pop(&mut stack)).collect();
                a.reverse();
                stack.push(format!("{}({})", names.get(m).copied().unwrap_or("?"), a.join(", ")));
                pc += 2;
            }
            4 | 5 | 6 => {
                let n = [1, 2, 4][usize::from(op - 4)];
                stack.push(format!("p{:#x}", rd(n) as u8));
                pc += 1 + n;
            }
            7 | 8 | 9 => {
                let n = [1, 2, 4][usize::from(op - 7)];
                stack.push(rd(n).to_string());
                pc += 1 + n;
            }
            10..=20 => {
                let b = pop(&mut stack);
                let a = pop(&mut stack);
                let o = ["<", ">", "<=", ">=", "==", "!=", "+", "-", "*", "/", "^"][usize::from(op - 10)];
                stack.push(format!("({a} {o} {b})"));
                pc += 1;
            }
            21 => {
                let a = pop(&mut stack);
                stack.push(format!("-{a}"));
                pc += 1;
            }
            22 => {
                let c = pop(&mut stack);
                let b = pop(&mut stack);
                let a = pop(&mut stack);
                stack.push(format!("({a} ? {b} : {c})"));
                pc += 1;
            }
            _ => break,
        }
    }
    stack.pop().unwrap_or_default()
}

/// Prints the installed rows the shapeshift derivations start from (table data only).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_installed_rows() {
    let rules = &shared().rules;
    let code = &rules.skill_code;
    let raw_skills = raw_rows(SKILLS_MEMBER, 0x23C);
    for id in [36usize, 64, 223, 224, 225, 228, 233, 242, 249, 67, 84, 93, 85, 0] {
        let s = &rules.skills[id];
        let r = &raw_skills[id];
        let states: Vec<i16> = (0..3).map(|k| i16::from_le_bytes([r[0x22A + 2 * k], r[0x22B + 2 * k]])).collect();
        println!("skill {id} restrict {} state {:?} flags {:#x} flags_hi {:#x}", r[0x228] as i8, states, s.flags, s.flags_hi);
        println!("  {s:?}");
        let mut calcs =
            vec![("auralen", s.auralencalc), ("dmgsym", s.dmg_sym_per_calc), ("edmgsym", s.e_dmg_sym_per_calc), ("elensym", s.e_len_sym_per_calc), ("tohit", s.to_hit_calc)];
        for k in 0..6 {
            calcs.push(("aurastat", s.aurastatcalc[k]));
        }
        for k in 0..5 {
            calcs.push(("passive", s.passivecalc[k]));
        }
        for k in 0..4 {
            calcs.push(("calc", s.calc[k]));
        }
        for (name, offset) in calcs {
            if offset > 0 {
                let end = (offset as usize + 24).min(code.len());
                println!("  {name} @{offset}: {}   bytes {:02x?}", decode_calc(code, offset), &code[offset as usize..end]);
            }
        }
        for m in s.srvmissile.iter().filter(|&&m| m >= 0) {
            println!("  missile {m}: {:?}", rules.missiles[*m as usize]);
        }
    }
    let states = super::sorc::installed_states();
    for state in [139u32, 140] {
        println!("state {state} restrict(17) {} meleeonly(38) {} transform(3) {}", states.flag(state, 17), states.flag(state, 38), states.flag(state, 3));
    }
    let restrict: Vec<u32> = (0..200).filter(|&s| states.valid(s) && states.flag(s, 17)).collect();
    let melee: Vec<u32> = (0..200).filter(|&s| states.valid(s) && states.flag(s, 38)).collect();
    println!("restrict states {restrict:?} meleeonly states {melee:?}");
    let monstats = raw_rows(crate::monster::monstats::MONSTATS_MEMBER, 0x1A8);
    let i16_at = |r: &[u8], o: usize| i16::from_le_bytes([r[o], r[o + 1]]);
    for (id, r) in monstats.iter().enumerate() {
        let base = i16_at(r, 2);
        if matches!(id, 430 | 431) || base == 0x3F {
            let aip3: Vec<i16> = (0..3).map(|d| i16_at(r, 0x56 + 12 + 2 * d)).collect();
            let miss: Vec<i16> = (0..8).map(|k| i16_at(r, 0x3A + 2 * k)).collect();
            println!(
                "monstats {id} base {base} flags {:02x?} velocity {} run {} walkanim {} runanim {} aip3 {aip3:?} missiles {miss:?}",
                &r[0x0C..0x10],
                i16_at(r, 0x32),
                i16_at(r, 0x34),
                i16_at(r, 0x36),
                i16_at(r, 0x38)
            );
        }
    }
    println!("druid charstats {:?}", rules.classes.get(5));
}

// Independent evaluator for the skill formula cases below.

/// Evaluate the formula subset used here. Parameter reads use the given level and method 3 looks
/// up the learned skill level, defaulting to zero. Reject unexpected codes.
fn eval_calc(rules: &CombatRules, offset: i32, skill: i32, level: i32, levels: &BTreeMap<i32, i32>) -> i32 {
    let code = &rules.skill_code[offset as usize..];
    let mut stack: Vec<i32> = Vec::new();
    let mut pc = 0usize;
    let rd = |pc: usize, n: usize| -> i32 {
        let b = &code[pc + 1..pc + 1 + n];
        match n {
            1 => i32::from(b[0] as i8),
            2 => i32::from(i16::from_le_bytes([b[0], b[1]])),
            _ => i32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    };
    loop {
        let op = code[pc];
        match op {
            1 => {
                assert_eq!(code[pc + 1], 3, "only skill() is used by these calcs");
                let c = stack.pop().unwrap();
                let s = stack.pop().unwrap();
                let l = levels.get(&s).copied().unwrap_or(0);
                stack.push(desc_value(rules, c as u8, s, l, levels));
                pc += 2;
            }
            4..=6 => {
                let n = [1, 2, 4][usize::from(op - 4)];
                stack.push(desc_value(rules, rd(pc, n) as u8, skill, level, levels));
                pc += 1 + n;
            }
            7..=9 => {
                let n = [1, 2, 4][usize::from(op - 7)];
                stack.push(rd(pc, n));
                pc += 1 + n;
            }
            16..=19 => {
                let b = stack.pop().unwrap();
                let a = stack.pop().unwrap();
                stack.push(match op {
                    16 => a.wrapping_add(b),
                    17 => a.wrapping_sub(b),
                    18 => a.wrapping_mul(b),
                    _ => {
                        if b == 0 {
                            0
                        } else {
                            a.wrapping_div(b)
                        }
                    }
                });
                pc += 1;
            }
            _ => break,
        }
    }
    stack.pop().unwrap_or(0)
}

/// Resolve description codes 0 through 0x10 and 0x29.
fn desc_value(rules: &CombatRules, code: u8, skill: i32, level: i32, levels: &BTreeMap<i32, i32>) -> i32 {
    let p = rules.skills[skill as usize].param;
    let linear = |a: usize, b: usize| {
        if level <= 0 { 0 } else { (level - 1) * p[b] + p[a] }
    };
    let dim = |a: usize, b: usize| {
        if level <= 0 {
            return 0;
        }
        let v = level * 0x6E / (level + 6) * (p[b] - p[a]) / 100 + p[a];
        v.min(p[b])
    };
    match code {
        0 => linear(0, 1),
        1 => dim(0, 1),
        2 => linear(2, 3),
        3 => dim(2, 3),
        4 => linear(4, 5),
        5 => dim(4, 5),
        6 => linear(6, 7),
        7 => dim(6, 7),
        8..=0xF => p[usize::from(code - 8)],
        0x10 => level,
        0x29 => levels.get(&skill).copied().unwrap_or(0),
        _ => panic!("calc code {code:#x} is outside the vectors"),
    }
}

fn druid_area(levels: &[(i32, i32)]) -> (Area, UnitId) {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.combat.skill_levels.insert(0, levels.iter().copied().collect());
    area.st.units[0].class = 5;
    area.st.units[0].set(cstat::MANA, 50_000);
    let i = shared();
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, 5, None, None));
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    area.st.units[0].room = area.st.units[z as usize].room;
    (area, z)
}

/// Werewolf and Werebear read Lycanthropy's level-dependent bonuses through skill 224.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn lycanthropy_calcs_decode_independently() {
    let rules = &shared().rules;
    let (wolf, bear) = (&rules.skills[223], &rules.skills[228]);
    assert_eq!(decode_calc(&rules.skill_code, wolf.auralencalc), "(1000 + skill(224, 0))");
    assert_eq!(decode_calc(&rules.skill_code, bear.auralencalc), "(1000 + skill(224, 0))");
    assert_eq!(decode_calc(&rules.skill_code, wolf.aurastatcalc[3]), "(p0x9 + skill(224, 2))");
    assert_eq!(decode_calc(&rules.skill_code, bear.aurastatcalc[2]), "(p0xc + skill(224, 2))");
    assert_eq!((wolf.aurastat[3], bear.aurastat[2]), (76, 76), "maxhp percent");
    assert_eq!(rules.skills[224].param[..4], [1000, 500, 20, 5]);
    let mut fails = Vec::new();
    for (lycan, want) in [(0, [1000, 25, 75]), (1, [2000, 45, 95]), (5, [4000, 65, 115]), (20, [11500, 140, 190])] {
        let mut levels = vec![(223, 1), (228, 1)];
        if lycan > 0 {
            levels.push((224, lycan));
        }
        let map: BTreeMap<i32, i32> = levels.iter().copied().collect();
        let independent =
            [eval_calc(rules, wolf.auralencalc, 223, 1, &map), eval_calc(rules, wolf.aurastatcalc[3], 223, 1, &map), eval_calc(rules, bear.aurastatcalc[2], 228, 1, &map)];
        let (mut area, _) = druid_area(&levels);
        let port = area.with_ctx(|ctx| {
            [ctx.skill_calc_value(0, wolf.auralencalc, 223, 1), ctx.skill_calc_value(0, wolf.aurastatcalc[3], 223, 1), ctx.skill_calc_value(0, bear.aurastatcalc[2], 228, 1)]
        });
        if independent != want || port != want {
            fails.push(format!("lycanthropy {lycan}: hand {want:?} independent {independent:?} port {port:?}"));
        }
        // The bear's own duration reads the same calc.
        let bear_len = area.with_ctx(|ctx| ctx.skill_calc_value(0, bear.auralencalc, 228, 1));
        if bear_len != want[0] {
            fails.push(format!("lycanthropy {lycan}: bear duration {bear_len}"));
        }
    }
    // Werewolf attack rate (`p0x3`, diminishing Param3..Param4 = 10..80): 20 at 1, 45 at 5.
    for (level, want) in [(1, 20), (5, 45)] {
        let map: BTreeMap<i32, i32> = [(223, level)].into_iter().collect();
        let got = eval_calc(rules, wolf.aurastatcalc[1], 223, level, &map);
        let (mut area, _) = druid_area(&[(223, level)]);
        let port = area.with_ctx(|ctx| ctx.skill_calc_value(0, wolf.aurastatcalc[1], 223, level));
        if got != want || port != want {
            fails.push(format!("werewolf {level}: attackrate {got} / {port}, want {want}"));
        }
    }
    // The druid life bonus as a live state stat: Werewolf at Lycanthropy 5 puts 65 on 139.
    let (mut area, _) = druid_area(&[(223, 1), (224, 5)]);
    area.with_ctx(|ctx| ctx.druid_do(0, 223, 1));
    let list = area.st.units[0].states.by_state(139).map(|i| area.st.units[0].states.lists[i].stats.clone()).unwrap_or_default();
    if !list.contains(&((76 << 16), 65)) {
        fails.push(format!("state 139 stats {list:?}"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Check form restrictions and the cast fallback. Maul requires the bear state.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn form_restriction_and_attack_fallback() {
    let rules = &shared().rules;
    assert_eq!((rules.skills[233].restrict, rules.skills[233].restrict_states), (2, [140, -1, -1]));
    assert_eq!((rules.skills[242].restrict, rules.skills[242].restrict_states), (2, [139, 140, -1]));
    assert_eq!((rules.skills[0].restrict, rules.skills[225].restrict, rules.skills[223].restrict), (1, 0, 1));
    assert_eq!((rules.skills[233].flags >> 24) & 0x10, 0x10);
    assert_eq!((rules.skills[225].flags >> 24) & 0x10, 0);
    let levels = [(223, 1), (228, 1), (233, 1), (242, 1), (225, 1), (36, 1)];
    let fails = std::cell::RefCell::new(Vec::new());
    let check = |what: &str, got: Option<i32>, want: Option<i32>| {
        if got != want {
            fails.borrow_mut().push(format!("{what}: {got:?} want {want:?}"));
        }
    };
    let (mut area, _) = druid_area(&levels);
    check("no form: maul", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 233)), Some(0));
    check("no form: hunger", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 242)), Some(0));
    check("no form: firestorm", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 225)), Some(225));
    area.with_ctx(|ctx| ctx.druid_do(0, 223, 1));
    assert!(area.st.units[0].states.get(139));
    check("wolf: hunger", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 242)), Some(242));
    check("wolf: maul", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 233)), Some(0));
    check("wolf: firestorm", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 225)), None);
    check("wolf: fire bolt", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 36)), None);
    check("wolf: werebear", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 228)), Some(228));
    let codes: Vec<(i32, i32, i32)> =
        area.st.combat.druid.log.iter().filter_map(|e| if let DruidEvent::CanUse { skill, code, used, .. } = e { Some((*skill, *code, *used)) } else { None }).collect();
    if codes != [(233, 0, 0), (242, 0, 0), (225, 0, 225), (242, 0, 242), (233, 0, 0), (225, 4, 225), (36, 4, 36), (228, 0, 228)] {
        fails.borrow_mut().push(format!("CanUse log {codes:?}"));
    }
    let (mut area, _) = druid_area(&levels);
    area.with_ctx(|ctx| ctx.druid_do(0, 228, 1));
    assert!(area.st.units[0].states.get(140));
    check("bear: maul", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 233)), Some(233));
    check("bear: hunger", area.with_ctx(|ctx| ctx.usable_cast_skill(0, 242)), Some(242));
    let fails = fails.into_inner();
    assert!(
        fails.is_empty(),
        "{}",
        fails.join(
            "
"
        )
    );
}

/// Werewolf uses monster attack timing without a frame bonus. At level one its attack rate is
/// 120. Druid walk and run speeds of 6 and 9 add 50 percent while running.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn form_speed_vectors() {
    use super::shapeshift::{calc_attack_frames, run_velocity_bonus, weapon_attack_speed};
    assert_eq!(calc_attack_frames(0x1300, 0x13), 0x100);
    assert_eq!(calc_attack_frames(0x13FF, 0x13), 0x100);
    assert_eq!(calc_attack_frames(0x0D00, 0x13), 0xAF);
    assert_eq!(calc_attack_frames(0x1300, 0), 0);
    assert_eq!(weapon_attack_speed(None, 0, 0), 0x2D);
    let mut record = AnimRecord::default_record();
    (record.frames, record.speed) = (16, 256);
    assert_eq!(weapon_attack_speed(Some(&record), 0, 0), 16);
    // (100 + 20 - 10) * 256 / 100 = 281; 4096 / 281 = 14.
    assert_eq!(weapon_attack_speed(Some(&record), 20, -10), 14);
    assert_eq!(run_velocity_bonus(6, 9), Some(50));
    assert_eq!(run_velocity_bonus(0, 9), None);

    let (mut area, _) = druid_area(&[(223, 1)]);
    let rate_before = area.st.units[0].stat(stat::ATTACKRATE);
    area.with_ctx(|ctx| ctx.druid_do(0, 223, 1));
    let rate = area.st.units[0].stat(stat::ATTACKRATE);
    assert_eq!(rate - rate_before, 20, "the Werewolf's attackrate aura stat at level 1");
    area.st.units[0].anim.frame_count = 0x1300;
    let (state, bonus) = area.with_ctx(|ctx| ctx.form_attack1(0)).expect("a form");
    assert!(state.record.name.starts_with(b"40A1"), "{:?}", String::from_utf8_lossy(&state.record.name));
    assert_eq!(bonus, 0, "UnitsGetFrameBonus of the transformed type");
    // Unarmed attack duration gives 0x100 before scaling to 120 percent.
    assert_eq!(state.speed, 0x100 * rate.clamp(0xF, 0xAF) / 100);
    let logged: Vec<(i32, i32)> =
        area.st.combat.druid.log.iter().filter_map(|e| if let DruidEvent::FormSpeed { speed, attack_frames, .. } = e { Some((*speed, *attack_frames)) } else { None }).collect();
    assert_eq!(logged.last(), Some(&(state.speed, 0x100)));

    let form = area.with_ctx(|ctx| ctx.active_form(0)).expect("the Werewolf form");
    assert_eq!(area.st.combat.human_movement_percent(&area.st.units[0]), None);
    let pct = area.st.units[0].stat(stat::VELOCITYPERCENT);
    let walk = area.with_ctx(|ctx| ctx.form_motion(0, pmode::WALK, None)).expect("walk");
    let run = area.with_ctx(|ctx| ctx.form_motion(0, pmode::RUN, None)).expect("run");
    assert_eq!(form.monster.velocity, 6);
    let base = pct.max(0x19);
    assert_eq!((walk.run_bonus, walk.speed, walk.velocity), (None, form.monster.walk_anim_speed * base / 100, (6 << 8) * base / 100), "{walk:?}");
    let base = (pct + 50).max(0x19);
    assert_eq!((run.run_bonus, run.speed, run.velocity), (Some(50), form.monster.run_anim_speed * base / 100, (6 << 8) * base / 100), "{run:?}");
    assert!(walk.record.starts_with(b"40") && run.record.starts_with(b"40"), "{walk:?} {run:?}");
}

/// Apply elemental breakpoints, synergy and mastery in order. With three level-99 synergies,
/// Armageddon's percentage product overflows 32 bits and the damage roll returns zero.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn elemental_damage_vectors() {
    #[allow(clippy::type_complexity)]
    let cases: [(i32, i32, &[(i32, i32)], i32, [i32; 5]); 9] = [
        (36, 1, &[], 0, [768, 1536, 768, 1536, 788]),
        (36, 20, &[(47, 10), (56, 5)], 30, [39603, 52659, 51483, 68456, 52382]),
        (64, 1, &[], 0, [10240, 11520, 10240, 11520, 10654]),
        (64, 25, &[(39, 20)], 50, [119526, 125619, 179289, 188428, 179748]),
        (225, 1, &[], 0, [12, 24, 12, 24, 16]),
        (225, 30, &[(229, 20), (234, 20)], 0, [9465, 10567, 9465, 10567, 9794]),
        (249, 1, &[], 0, [6400, 19200, 6400, 19200, 19122]),
        (249, 40, &[(225, 20), (229, 20), (244, 20)], 0, [2603724, 2909337, 2603724, 2909337, 2626254]),
        (249, 99, &[(225, 99), (229, 99), (244, 99)], 0, [-6716477, -4045859, -6716477, -4045859, 0]),
    ];
    let mut fails = Vec::new();
    for (k, (skill, level, synergies, mastery, want)) in cases.into_iter().enumerate() {
        let mut levels = vec![(skill, level)];
        levels.extend_from_slice(synergies);
        let (mut area, _) = druid_area(&levels);
        let id = if shared().rules.skills[skill as usize].etype == 1 { cstat::PASSIVE_FIRE_MASTERY } else { cstat::PASSIVE_COLD_MASTERY };
        area.st.units[0].set(id, mastery);
        let got = area.with_ctx(|ctx| {
            ctx.skill_calc(0, |c| {
                [
                    c.server_min_damage(skill, level, false),
                    c.server_max_damage(skill, level, false),
                    c.server_min_damage(skill, level, true),
                    c.server_max_damage(skill, level, true),
                ]
            })
        });
        let mut seed = Seed::from_words(0x1234_5678 + k as u32, 0x9ABC);
        let roll = super::super::roll_elemental_mastery(&mut seed, got[0], got[1], mastery);
        let all = [got[0], got[1], got[2], got[3], roll];
        if all != want {
            fails.push(format!("skill {skill} level {level} {synergies:?} mastery {mastery}: {all:?} want {want:?}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Maul scales the unarmed damage bonus by stack count and caps stacks by level. Hunger reduces
/// damage by 75 percent and applies diminishing life and mana leech.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn maul_and_hunger_vectors() {
    let rules = &shared().rules;
    let (maul, hunger) = (&rules.skills[233], &rules.skills[242]);
    let mut fails = Vec::new();
    for (stacks, pct, want) in [(0, 0, 771), (1, 20, 1609), (3, 60, 1418)] {
        let (mut area, z) = druid_area(&[(233, 1)]);
        let aura = if stacks == 0 { 0 } else { area.with_ctx(|ctx| ctx.skill_calc_value(0, maul.aurastatcalc[0], 233, stacks)) };
        let bonus = area.with_ctx(|ctx| ctx.skill_calc_value(0, maul.calc[0], 233, 1));
        let u = &mut area.st.units[0];
        u.set(stat::STRENGTH, 25);
        u.set(stat::MINDAMAGE, 2);
        u.set(stat::MAXDAMAGE, 5);
        u.set(cstat::DAMAGEPERCENT, aura);
        u.seed = Seed::from_words(0xC0FFEE, 0x1D);
        let phys = area.with_ctx(|ctx| crate::monster::damage::calculate_physical_damage(ctx, 0, true, None, 0, 0, bonus, 0, 0x80)) as i32;
        let _ = z;
        if (aura, bonus, phys) != (pct, 0, want) {
            fails.push(format!("maul {stacks} stacks: aura {aura} bonus {bonus} phys {phys}, want {pct} 0 {want}"));
        }
    }
    for (level, cap) in [(1, 3), (10, 8)] {
        let (mut area, _) = druid_area(&[(233, level)]);
        let got = area.with_ctx(|ctx| ctx.skill_calc_value(0, maul.calc[1], 233, level));
        if got != cap {
            fails.push(format!("maul {level}: cap {got} want {cap}"));
        }
    }
    for (level, leech) in [(1, 72), (10, 152)] {
        let (mut area, _) = druid_area(&[(242, level)]);
        let calcs = area.with_ctx(|ctx| {
            [ctx.skill_calc_value(0, hunger.calc[0], 242, level), ctx.skill_calc_value(0, hunger.calc[1], 242, level), ctx.skill_calc_value(0, hunger.calc[2], 242, level)]
        });
        let u = &mut area.st.units[0];
        u.set(stat::STRENGTH, 25);
        u.set(stat::MINDAMAGE, 2);
        u.set(stat::MAXDAMAGE, 5);
        u.seed = Seed::from_words(0xC0FFEE, 0x1D);
        let phys = area.with_ctx(|ctx| crate::monster::damage::calculate_physical_damage(ctx, 0, true, None, 0, 0, 0, 0, 0x80)) as i32;
        let after = phys + apply_percent(phys, calcs[0], 100);
        if (calcs, phys, after) != ([-75, leech, leech], 771, 193) {
            fails.push(format!("hunger {level}: calcs {calcs:?} phys {phys} after {after}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Blood Golem life steal scales from 75 to 150 percent with a 30 percent owner share. Iron
/// Maiden distributes 20 percent of drained reflection, paying the owner first.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blood_golem_leech_vectors() {
    let rules = &shared().rules;
    assert_eq!(rules.skills[85].param[..3], [75, 150, 30]);
    let mut fails = Vec::new();
    for (level, steal) in [(1, 86), (5, 112), (20, 138)] {
        let got = super::super::skills::diminishing(level, 75, 150);
        if got != steal {
            fails.push(format!("steal {level}: {got} want {steal}"));
        }
    }
    let (mut area, z) = necro_area();
    area.st.combat.sorc.cursor.insert(0, (102, 100));
    area.st.units[0].target = None;
    area.with_ctx(|ctx| ctx.nec_do(0, 85, 1));
    let golem = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.class_id == 290).map(|u| u.id).expect("a Blood Golem");
    let drain = |area: &Area, unit: UnitId| i32::from(area.st.class_rules(unit).class.drain[0]);
    let zombie_drain = drain(&area, z);
    // The golem bites the zombie: 0x3000 physical, zombie life 0x2000.
    area.st.units[golem as usize].set(stat::HITPOINTS, 0x100);
    area.st.units[golem as usize].set(stat::MAXHP, 0x100000);
    area.st.units[0].set(stat::HITPOINTS, 0x100);
    area.st.units[0].set(stat::MAXHP, 0x100000);
    area.st.units[z as usize].set(stat::HITPOINTS, 0x2000);
    let event = super::super::skill_sor::UnitEvent { kind: 0, skill: 85, level: 1, func: 23, queue: 0, owner: -1 };
    // Discard any cast overlay. Only a successful drain queues the healing effect.
    area.st.combat.overlays.clear();
    let mut miss = Damage::default();
    area.with_ctx(|ctx| ctx.nec_event(golem, Other::Unit(z), Some(&mut miss), event));
    assert!(area.st.combat.overlays.is_empty());
    let mut bite = Damage { phys: 0x3000, ..Damage::default() };
    area.with_ctx(|ctx| ctx.nec_event(golem, Other::Unit(z), Some(&mut bite), event));
    assert_eq!(area.st.combat.overlays, std::collections::BTreeMap::from([(golem, 0x97), (0, 0x97)]));
    let pct = if zombie_drain != 100 { apply_percent(0x3000, zombie_drain, 100) } else { 0x3000 };
    let leech = apply_percent(pct.min(0x2000), 86, 100);
    let to_owner = apply_percent(leech, 30, 100);
    let (golem_hp, owner_hp) = (area.st.units[golem as usize].stat(stat::HITPOINTS), area.st.units[0].stat(stat::HITPOINTS));
    if zombie_drain > 0 && (owner_hp, golem_hp) != (0x100 + to_owner, 0x100 + leech - to_owner) {
        fails.push(format!("life steal: drain {zombie_drain} owner {owner_hp:#x} golem {golem_hp:#x}, want {:#x} {:#x}", 0x100 + to_owner, 0x100 + leech - to_owner));
    }
    // Iron Maiden on the zombie (its `domeleedamage` event): the cursed zombie hits a hostile
    // (alignment 0) Blood Golem and takes `calc[0]` percent back; the golem class's `Drain`
    // percent of that is the leech, 20 % of it heals the zombie (no owner).
    area.st.combat.sorc.cursor.insert(0, (104, 100));
    area.with_ctx(|ctx| ctx.nec_do(0, 76, 1));
    if !area.st.units[z as usize].states.get(rules.skills[76].auratargetstate as u32) {
        fails.push("iron maiden state".into());
    }
    let pct = area.with_ctx(|ctx| ctx.skill_calc_value(0, rules.skills[76].calc[0], 76, 1));
    area.st.combat.summon.alignment.insert(golem, 0);
    area.st.units[golem as usize].set(stat::HITPOINTS, 0x100000);
    area.st.units[z as usize].set(stat::MAXHP, 0x100000);
    area.st.units[z as usize].set(stat::HITPOINTS, 0x80000);
    area.st.combat.overlays.clear();
    let before = area.st.events.len();
    let mut hit = Damage { phys: 0x1000, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, z, Other::Unit(golem), Some(&mut hit)));
    assert_eq!(area.st.combat.overlays.get(&z), Some(&0x97));
    let back: Vec<i32> = area.st.events[before..].iter().filter_map(|e| if let Event::Hit { victim, damage, .. } = e { (*victim == z).then_some(*damage) } else { None }).collect();
    let golem_drain = drain(&area, golem);
    let tails: Vec<(i32, i32)> =
        area.st.combat.nec_log.iter().filter_map(|e| if let NecEvent::ThornsLeech { leech, heal, .. } = e { Some((*leech, *heal)) } else { None }).collect();
    let reflected = apply_percent(0x1000, pct, 100);
    let leech = if golem_drain != 100 { apply_percent(reflected, golem_drain, 100) } else { reflected };
    let heal = apply_percent(leech, 0x14, 100);
    let hp = area.st.units[z as usize].stat(stat::HITPOINTS);
    if golem_drain <= 0 || back != [reflected] || tails != [(leech, heal)] || hp != 0x80000 - reflected + heal {
        fails.push(format!(
            "thorns leech: pct {pct} drain {golem_drain} back {back:?} tails {tails:?} zombie {hp:#x}, want {reflected:#x} ({leech}, {heal}) {:#x}",
            0x80000 - reflected + heal
        ));
    }
    // A player-side golem (the live alignment) stops before the tail.
    area.st.combat.summon.alignment.insert(golem, 1);
    area.st.combat.overlays.clear();
    let before = area.st.combat.nec_log.len();
    let mut hit = Damage { phys: 0x1000, ..Damage::default() };
    area.with_ctx(|ctx| ctx.dispatch_sorc_events(5, z, Other::Unit(golem), Some(&mut hit)));
    assert!(!area.st.combat.overlays.contains_key(&z));
    if area.st.combat.nec_log[before..].iter().any(|e| matches!(e, NecEvent::ThornsLeech { .. })) {
        fails.push("thorns leech on an allied golem".into());
    }
    println!("blood golem drain {golem_drain}, zombie drain {zombie_drain}, tails {tails:?}");
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

/// Place the Necromancer at (100, 100) and the zombie at (104, 100) with summon classes
/// available.
fn necro_area() -> (Area, UnitId) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.class = 2;
    let game = crate::egress::frame::Game { clients: vec![client], ..Default::default() };
    let spawns = [SpawnSpec { guid: ZOMBIE_GUID, x: 104, y: 100, seed: (0x1357, 666), room: 1, class: None, creation_level: None }];
    let classes = super::summon_tests::summon_classes().rules.clone();
    let mut base = monster_rules(0, [200; 3]);
    base.states = super::sorc::installed_states().clone();
    // Give the fixture zombie the movement and AI flags needed for revival.
    base.class.mdt[0] |= 4;
    base.ai.mdt[0] |= 4;
    base.class.flags[2] |= 1;
    base.class.flags2 |= (1 << 7) | (1 << 8) | (1 << 9);
    let mut area = Area::with_classes(base, classes, &game, &[archer_spec()], &spawns, Default::default());
    let i = shared();
    area.st.combat.rules = Some(i.rules.clone());
    area.st.rules.states = super::sorc::installed_states().clone();
    area.st.units[0].class = 2;
    area.st.units[0].room = Some(1);
    area.st.units[0].set(cstat::MANA, 50_000);
    area.st.combat.arms.insert(0, ctables::arms(&i.anim, 2, None, None));
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
    area.st.combat.skill_levels.insert(0, [(85, 1), (76, 1)].into_iter().collect());
    let z = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
    (area, z)
}

// ---- TCP: one batched run per caster class, observed by a second client ----

/// Read 0xA8 stats least-significant bit first. Each nine-bit ID precedes its parameter and
/// value. Extend signed values and stop at 0x1FF.
fn state_stats(stream: &[Vec<u8>], unit_type: u8, guid: u32, state: u8) -> Vec<Vec<(u32, u32, i32)>> {
    let sends = &super::sorc::installed_states().stats;
    stream
        .iter()
        .filter(|p| p.len() > 8 && p[0] == 0xA8 && p[1] == unit_type && p[2..6] == guid.to_le_bytes() && p[7] == state)
        .map(|p| {
            let body = &p[8..];
            let mut bit = 0usize;
            let mut read = |n: u8| -> u32 {
                let mut v = 0u32;
                for k in 0..u32::from(n) {
                    let at = bit + k as usize;
                    if at / 8 < body.len() && body[at / 8] >> (at % 8) & 1 != 0 {
                        v |= 1 << k;
                    }
                }
                bit += usize::from(n);
                v
            };
            let mut out = Vec::new();
            loop {
                let id = read(9);
                if id == 0x1FF || id as usize >= sends.len() {
                    break;
                }
                let send = sends[id as usize];
                let param = read(send.param_bits);
                let raw = read(send.bits);
                let value = if send.signed && send.bits > 0 && send.bits < 32 && raw >> (send.bits - 1) & 1 != 0 { (raw | (u32::MAX << send.bits)) as i32 } else { raw as i32 };
                out.push((id, param, value));
            }
            out
        })
        .collect()
}

/// The observer's 0x4C / 0x4D casts of the caster (guid 1) with the skill.
fn skill_casts(stream: &[Vec<u8>], skill_id: u16) -> usize {
    stream.iter().filter(|p| matches!(p[0], 0x4C | 0x4D) && p.len() >= 8 && p[2..6] == ARCHER_GUID.to_le_bytes() && p[6..8] == skill_id.to_le_bytes()).count()
}

/// The installed states.txt send flags on the fixture zombie's rules (the area's base rules).
fn installed_send_flags(area: &mut Area) {
    area.st.rules.states = super::sorc::installed_states().clone();
}

/// Run a TCP session per caster with an observer and an idle client.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn tcp_forms_and_necro_curses() {
    use super::summon_tests::{
        Step::{At, Unit},
        no_arms, session_with, units_of,
    };
    let mut fails: Vec<String> = Vec::new();
    // Keep Attack and Maul within unarmed reach throughout the form changes.
    // Casting Werebear while transformed first ends Werewolf and starts the skill delay.
    let zombie_x = 103;
    let steps = [
        At(224, 100, 100),
        At(223, 100, 100),
        Unit(0, ZOMBIE_GUID),
        Unit(233, ZOMBIE_GUID),
        At(225, zombie_x, 100),
        At(228, 100, 100),
        Unit(233, ZOMBIE_GUID),
        At(228, 100, 100),
        Unit(233, ZOMBIE_GUID),
        Unit(233, ZOMBIE_GUID),
    ];
    let run = session_with(5, b"Druid", &steps, &[(ZOMBIE_GUID, zombie_x, 100)], 2000, Vec::new(), no_arms, Vec::new());
    let wolf: Vec<Vec<(u32, u32, i32)>> = state_stats(&run.observer, 0, ARCHER_GUID, 139);
    let own: Vec<Vec<(u32, u32, i32)>> = state_stats(&run.caster, 0, ARCHER_GUID, 139);
    let life = |lists: &[Vec<(u32, u32, i32)>]| lists.iter().flatten().find(|s| s.0 == 76).map(|s| s.2);
    if life(&wolf) != Some(45) || life(&own) != Some(45) {
        fails.push(format!("werewolf 0xA8 maxhp%: observer {wolf:?} own {own:?}"));
    }
    if skill_casts(&run.observer, 223) != 1 || skill_casts(&run.observer, 228) != 2 {
        fails.push(format!("form casts: werewolf {} werebear {}", skill_casts(&run.observer, 223), skill_casts(&run.observer, 228)));
    }
    let speeds: Vec<(i32, i32)> =
        run.report.druid.iter().filter_map(|e| if let DruidEvent::FormSpeed { speed, attack_frames, .. } = e { Some((*speed, *attack_frames)) } else { None }).collect();
    if speeds.is_empty() || speeds.iter().any(|s| s.0 <= 0) {
        fails.push(format!("werewolf attack speed {speeds:?}"));
    }
    let can: Vec<(i32, i32, i32)> =
        run.report.druid.iter().filter_map(|e| if let DruidEvent::CanUse { skill, code, used, .. } = e { Some((*skill, *code, *used)) } else { None }).collect();
    let skills: Vec<(i32, bool)> = run.report.druid.iter().filter_map(|e| if let DruidEvent::Skill { skill, ok, .. } = e { Some((*skill, *ok)) } else { None }).collect();
    if skills.iter().filter(|s| s.0 == 228).map(|s| s.1).collect::<Vec<_>>() != [false, true] {
        fails.push(format!("werebear do 116 twice (unshift, form): {skills:?}"));
    }
    let wolf_off = run.report.druid.iter().any(|e| matches!(e, DruidEvent::Shapeshift { state: 139, on: false, .. }));
    if !wolf_off {
        fails.push("the wolf form never ended".into());
    }
    if can.iter().filter(|c| **c == (233, 0, 0)).count() < 2 {
        fails.push(format!("maul falls back to Attack in the wolf and without a form: {can:?}"));
    }
    for want in [(233, 0, 0), (225, 4, 225), (233, 0, 233)] {
        if !can.contains(&want) {
            fails.push(format!("CanUse {want:?} missing from {can:?}"));
        }
    }
    if skill_casts(&run.observer, 225) != 0 {
        fails.push("firestorm cast in the wolf".into());
    }
    if skill_casts(&run.observer, 233) == 0 {
        fails.push("no maul cast in the bear".into());
    }
    let bear: Vec<Vec<(u32, u32, i32)>> = state_stats(&run.observer, 0, ARCHER_GUID, 140);
    if bear.is_empty() || life(&bear) != Some(95) {
        fails.push(format!("werebear 0xA8 {bear:?}"));
    }
    println!("druid: speeds {speeds:?} can {can:?}");

    // Necromancer.
    let steps = [At(85, 102, 100), At(76, 104, 100), At(76, 104, 100)];
    let run = session_with(2, b"Necro", &steps, &[(ZOMBIE_GUID, 104, 100)], 2000, Vec::new(), installed_send_flags, Vec::new());
    let golems = units_of(&run, 290);
    if golems.len() != 1 || skill_casts(&run.observer, 85) != 1 {
        fails.push(format!("blood golem: units {golems:?} casts {}\n{}", skill_casts(&run.observer, 85), super::summon_tests::diag(&run)));
    }
    let curses: Vec<(u32, i32)> = run.report.nec.iter().filter_map(|e| if let NecEvent::Curse { state, duration, .. } = e { Some((*state, *duration)) } else { None }).collect();
    let sent = |stream: &[Vec<u8>]| {
        stream.iter().any(|p| p.len() >= 7 && p[1] == 1 && p[2..6] == ZOMBIE_GUID.to_le_bytes() && ((p[0] == 0xA7 && p[6] == 55) || (p[0] == 0xA8 && p.len() > 7 && p[7] == 55)))
    };
    if !curses.iter().any(|c| c.0 == 55) || !sent(&run.observer) || !sent(&run.caster) {
        fails.push(format!("iron maiden: curses {curses:?} observer {} caster {}", sent(&run.observer), sent(&run.caster)));
    }
    println!("necro: curses {curses:?} golems {golems:?}");
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
