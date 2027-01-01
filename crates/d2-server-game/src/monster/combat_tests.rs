//! Check missile steps, damage, packets, party sharing, interrupts and level gains. TCP encounters
//! pair a scripted archer with an idle observer. Fixed monster stats keep outcomes deterministic.

use std::env;
use std::path::PathBuf;

use super::tables::{self as ctables, MISSCODE_MEMBER, MISSILES_MEMBER, SKILLSCODE_MEMBER};
use super::*;
use crate::item::ground::LootData;
use crate::item::tables::{CHARSTATS_MEMBER, ItemTables, SKILLS_MEMBER};
use crate::monster::states::DIFFICULTYLEVELS_MEMBER;
use crate::monster::tables::{ANIMDATA_MEMBER, AnimData, EXPERIENCE_MEMBER, ExperienceTable};

// ---- installed rows ----

struct Installed {
    tables: ItemTables,
    anim: AnimData,
    rules: CombatRules,
    experience: ExperienceTable,
}

fn installed() -> Installed {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
    let charstats = read(CHARSTATS_MEMBER);
    let difficulty = read(DIFFICULTYLEVELS_MEMBER);
    let missiles = read(MISSILES_MEMBER);
    let skills = read(SKILLS_MEMBER);
    let skill_code = read(SKILLSCODE_MEMBER);
    let miss_code = read(MISSCODE_MEMBER);
    let anim = AnimData::parse(&read(ANIMDATA_MEMBER)).unwrap();
    let experience = ExperienceTable::parse(&read(EXPERIENCE_MEMBER)).unwrap();
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let tables = LootData::load(&mut archives).unwrap().tables;
    let mut rules = ctables::combat_rules(&charstats, &difficulty, &missiles, &skills, &skill_code, &miss_code, &tables, &anim, 0).unwrap();
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
    let (states, levels) = (read(crate::item::tables::STATES_MEMBER), read(r"data\global\excel\levels.bin"));
    crate::monster::live::combat::skill_sor::load_tables(&mut rules.sorc, &states, &levels).unwrap();
    let (monstats, monstats2) = (read(crate::monster::monstats::MONSTATS_MEMBER), read(crate::monster::monstats::MONSTATS2_MEMBER));
    crate::monster::live::combat::skill_druid::load_tables(&mut rules.druid, &states, &monstats, &monstats2, &anim).unwrap();
    crate::monster::live::combat::summon::load_tables(&mut rules.summon, &mut archives).unwrap();
    crate::monster::live::combat::mon_skill::load_tables(&mut rules.monskill, &mut archives).unwrap();
    Installed { tables, anim, rules, experience }
}

fn code(text: &[u8; 3]) -> u32 {
    u32::from_le_bytes([text[0], text[1], text[2], b' '])
}

fn profile(i: &Installed, item: &[u8; 3]) -> WeaponProfile {
    let class = i.tables.class_from_code(code(item)).unwrap_or_else(|| panic!("{item:?}"));
    WeaponProfile::from_tables(&i.tables, class).unwrap()
}

/// Check installed data used by the expected combat values.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_rows_match_the_derivation_inputs() {
    let i = installed();
    let arrow = &i.rules.missiles[missile::ARROW];
    assert_eq!(
        (arrow.vel, arrow.range, arrow.activate, arrow.size, arrow.flags, arrow.src_damage, arrow.hit_shift),
        (24, 40, 0, 1, 0x24D, 128, 8)
    );
    assert!(arrow.to_hit && arrow.collide_kill && !arrow.always_explode && !arrow.next_hit);
    assert_eq!((arrow.min_damage, arrow.max_damage, arrow.dmg_sym_per_calc, arrow.e_dmg_sym_per_calc), (0, 0, -1, -1));
    assert_eq!((arrow.srv_hit_func, arrow.srv_dmg_func, arrow.skill, arrow.hit_class, arrow.knockback), (0, 0, -1, 10, 0));
    assert_eq!(i.rules.missiles[missile::BOLT].range, 50);
    let javelin = &i.rules.missiles[1];
    assert_eq!((javelin.vel, javelin.range, javelin.hit_class, javelin.src_damage, javelin.size), (24, 40, 6, 128, 1));
    let bow = profile(&i, b"sbw");
    assert_eq!((bow.wclass.as_str(), bow.wsm, bow.dex_bonus, bow.str_bonus, bow.two_handed), ("BOW", 5, 100, 0, true));
    assert_eq!((bow.min_dam, bow.max_dam, bow.min_dam2, bow.max_dam2), (0, 0, 1, 4));
    assert!(bow.is_a(ITYPE_BOW) && !bow.throwable);
    let quiver = profile(&i, b"aqv");
    assert!(quiver.stackable && !quiver.throwable);
    assert_eq!(quiver.max_stack, 350);
    let jav = profile(&i, b"jav");
    assert_eq!((jav.wclass.as_str(), jav.wsm, jav.str_bonus, jav.dex_bonus, jav.missile_type), ("1HT", -10, 75, 75, 1));
    assert_eq!((jav.min_dam, jav.max_dam, jav.min_mis_dam, jav.max_mis_dam, jav.max_stack), (1, 5, 6, 14, 60));
    assert!(jav.throwable && jav.stackable && !jav.two_handed);
    let a1 = i.anim.record("AMA1BOW").unwrap();
    assert_eq!((a1.frames, a1.speed, a1.flags[6]), (14, 256, 2));
    let th = i.anim.record("AMTH1HT").unwrap();
    assert_eq!((th.frames, th.speed, th.flags[9]), (16, 256, 2));
    assert!(i.rules.classes[0].life_per_level == 8 && i.rules.classes[0].mana_per_level == 6);
    assert_eq!((i.rules.classes[0].stamina_per_level, i.rules.classes[0].stat_per_level, i.rules.classes[0].block_factor), (4, 5, 25));
    assert_eq!((i.rules.steal_divisor, i.rules.death_exp_penalty), ((1, 1), 0));
    assert!(i.rules.skills[skill::THROW as usize].thrown_gate && !i.rules.skills[0].thrown_gate);
    assert_eq!(i.rules.skills[6].charclass, 0, "Magic Arrow is an Amazon skill");
    assert_eq!(i.rules.skills[0].flags >> 31, 1, "Attack has the interrupt flag");
    assert_eq!(i.rules.skills[1].flags >> 31, 0, "Kick has not");
    let (penalty, _) = ctables::difficulty_row(&read_installed(DIFFICULTYLEVELS_MEMBER), 1).unwrap();
    assert_eq!(penalty, 5);
    assert_eq!((i.experience.line_level(0, 1), i.experience.line_level(0, 2), i.experience.line_level(0, 3)), (500, 1500, 3750));
}

fn read_installed(member: &str) -> Vec<u8> {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    archives.read(member).unwrap().unwrap().bytes
}

// ---- CPU vectors ----

/// Velocity 4608 moves 0x12000 along x per frame from the center of (100, 100). The fixed-point
/// endpoint is (0x65A000, 0x648000), entering cell (101, 100).
#[test]
fn arrow_step_follows_the_fixture_vector() {
    let row = MissileRow { vel: 24, max_vel: 24, ..MissileRow::default() };
    assert_eq!(missile_velocity(&row, 1, None, &UnitStates::default()), (4608, 24 << 8));
    assert_eq!(direction((100, 100), (106, 100)), (4096, 0));
    assert_eq!(direction((100, 100), (100, 90)), (0, -4096));
    assert_eq!(direction((100, 100), (95, 105)), (-2896, 2896));
    let open = |_: i32, _: i32| Some(0u16);
    let mut fixed = center((100, 100));
    let mut saved = Vec::new();
    assert_eq!(trace(&open, &mut fixed, &mut saved, (4096, 0), 4608), Motion::Clear);
    assert_eq!(fixed, (0x65A000, 0x648000));
    assert_eq!(saved, vec![(101, 100)]);
    assert_eq!(trace(&open, &mut fixed, &mut saved, (4096, 0), 4608), Motion::Clear);
    assert_eq!((fixed, saved.clone()), ((0x66C000, 0x648000), vec![(102, 100)]));
    let wall = |x: i32, _: i32| Some(if x == 101 { 4u16 } else { 0 });
    let mut fixed = center((100, 100));
    assert_eq!(trace(&wall, &mut fixed, &mut saved, (4096, 0), 4608), Motion::Wall);
    assert_eq!(fixed, center((100, 100)));
    let edge = |x: i32, _: i32| (x < 101).then_some(0u16);
    let mut fixed = center((100, 100));
    assert_eq!(trace(&edge, &mut fixed, &mut saved, (4096, 0), 4608), Motion::RoomBoundary);
    let mut fixed = center((100, 100));
    trace(&open, &mut fixed, &mut saved, (4096, 0), 32000);
    assert_eq!(saved, (101..=108).map(|x| (x, 100)).collect::<Vec<_>>());
}

/// Footprint 0 is empty, 1 covers one cell, 2 covers a cross and 3 or more covers a 3x3 box.
#[test]
fn unit_size_overlap_matches_the_collision_sizes() {
    assert!(!overlaps((5, 5), (5, 5), 0));
    assert!(overlaps((5, 5), (5, 5), 1) && !overlaps((5, 5), (6, 5), 1));
    assert!(overlaps((5, 5), (6, 5), 2) && !overlaps((5, 5), (6, 6), 2));
    assert!(overlaps((5, 5), (6, 6), 3) && !overlaps((5, 5), (7, 5), 3));
}

/// Pack 0x3E least significant bit first with GUID 0x10, equipped bit 1, nine-bit stat 70 and value
/// 9.
#[test]
fn quantity_update_packet_is_hand_assembled() {
    let packet = update_item_stats(0x10, true, 70, 9, 0);
    assert_eq!(packet.len(), 0x22);
    assert_eq!(&packet[..7], &[0x3E, 0x07, 0x20, 0x1A, 0x91, 0x00, 0x00]);
    assert!(packet[7..].iter().all(|&b| b == 0));
    assert_eq!(update_item_stats(0x10, true, 70, 0x1234, 0)[1], 8);
}

/// 0x75 (13 bytes), the 0x0D player mode message (life percent `(hp >> 8) * 100 /
/// (maxhp >> 8)`), the 0x11 overlay (8 bytes) and the 0x5A event (40 bytes) by hand.
#[test]
fn party_info_mode_overlay_and_event_messages_are_hand_assembled() {
    assert_eq!(party_info(1, 0xFFFF, 2, 0, 1), vec![0x75, 1, 0, 0, 0, 0xFF, 0xFF, 2, 0, 0, 0, 1, 0]);
    assert_eq!(party_info(1, 1, 2, 0x0102, 1), vec![0x75, 1, 0, 0, 0, 1, 0, 2, 0, 2, 1, 1, 0]);
    assert_eq!(player_mode_packet(1, 6, (100, 100), 0x11, 0x2000, 0x4000), vec![0x0D, 0, 1, 0, 0, 0, 6, 100, 0, 100, 0, 0x11, 50]);
    assert_eq!(player_mode_packet(1, 8, (1, 2), 0, 0, 0)[12], 0, "no max life: 0 percent");
    assert_eq!(overlay_packet(0, 7, 0x97), vec![0x11, 0, 7, 0, 0, 0, 0x97, 0]);
    let event = death_message(5, 1, b"Archer", b"");
    assert_eq!(event.len(), 40);
    assert_eq!(&event[..8], &[0x5A, 6, 4, 5, 0, 0, 0, 1]);
    assert_eq!(&event[8..14], b"Archer");
    assert!(event[14..].iter().all(|&b| b == 0));
    let pvp = death_message(-1, 0, b"Archer", b"Observer");
    assert_eq!(&pvp[3..7], &[0xFF; 4]);
    assert_eq!(&pvp[24..32], b"Observer");
}

/// Divide the party pool by total levels before multiplying by each member's level. The final cases
/// distinguish 64 significant bits from a 24-bit calculation.
#[test]
fn party_shares_follow_the_x87_formula() {
    assert_eq!(party_shares(100, &[1, 1]), vec![67, 67]);
    assert_eq!(party_shares(33, &[1, 1]), vec![22, 22]);
    assert_eq!(party_shares(1000, &[1, 2, 3]), vec![282, 565, 847]);
    assert_eq!(party_shares(145506, &[7, 35]), vec![32682, 163410]);
    assert_eq!(party_shares(576737, &[23, 8, 33, 3, 96, 46, 52])[6], 354590);
    assert_eq!(party_shares(1980987102, &[54, 38]), vec![1163244400, 818579392]);
    assert_eq!(x87_share(1, 5, 0), i32::MIN, "a zero sum is the integer indefinite");
    assert_eq!(x87_share(3, i32::MAX, 1), i32::MIN, "out of range");
}

/// Use 64 significant bits, rounding to nearest before final truncation. Memory operands preserve
/// division order.
#[cfg(target_arch = "x86_64")]
#[allow(unsafe_code)]
fn x87_hardware(level: i32, pool: i32, sum: i32) -> i32 {
    let mut out: i32 = 0;
    let mut saved: u16 = 0;
    let precise: u16 = 0x037F;
    let truncate: u16 = 0x0F7F;
    // SAFETY: x87 control-word loads and integer loads/stores through valid local pointers;
    // the control word is restored and every x87 register is declared clobbered.
    unsafe {
        std::arch::asm!(
            "fnstcw word ptr [{saved}]",
            "fldcw word ptr [{precise}]",
            "fild dword ptr [{pool}]",
            "fidiv dword ptr [{sum}]",
            "fimul dword ptr [{level}]",
            "fldcw word ptr [{truncate}]",
            "fistp dword ptr [{out}]",
            "fldcw word ptr [{saved}]",
            saved = in(reg) &mut saved,
            precise = in(reg) &precise,
            truncate = in(reg) &truncate,
            pool = in(reg) &pool,
            sum = in(reg) &sum,
            level = in(reg) &level,
            out = in(reg) &mut out,
            out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
            out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
        );
    }
    out
}

/// Compare integer rounding with hardware results for typical party sizes and extreme operands.
#[cfg(target_arch = "x86_64")]
#[test]
fn x87_share_matches_the_fpu() {
    let mut seed = Seed::from_words(0x1234_5678, 666);
    let mut cases = vec![(35, 145506 + 145506 * 0x59 / 256, 42), (1, 5, 0), (3, i32::MAX, 1), (-7, 100, 3), (7, -100, 3)];
    for _ in 0..200_000 {
        let level = (seed.draw() % 99 + 1) as i32;
        let pool = match seed.draw() % 3 {
            0 => (seed.draw() % 100_000) as i32,
            1 => seed.draw() as i32,
            _ => (seed.draw() >> 8) as i32,
        };
        let sum = (seed.draw() % 792 + 1) as i32;
        cases.push((level, pool, sum));
    }
    for (level, pool, sum) in cases {
        assert_eq!(x87_share(level, pool, sum), x87_hardware(level, pool, sum), "level {level} pool {pool} sum {sum}");
    }
}

/// The Amazon gains 8, 6 and 4 quarter points of life, mana and stamina per level plus five stat
/// points. Block factor is 25 and walk and run speeds are 6 and 9.
fn amazon() -> ClassLevel {
    ClassLevel { minimum_casting_delay: 0, life_per_level: 8, mana_per_level: 6, stamina_per_level: 4, stat_per_level: 5, skills_per_level: 1, block_factor: 25, walk_velocity: 6, run_velocity: 9 }
}

/// Grow maxima by `(PerLevel * delta) << 6`. Refill life only if positive, always refill mana and
/// stamina and award points per level.
#[test]
fn level_up_recomputes_the_vitals() {
    let before = Vitals { hp: 1024, max_hp: 1024, mana: 512, max_mana: 1536, stamina: 1280, max_stamina: 1280, statpts: 0, newskills: 0 };
    let after = level_up_vitals(before, &amazon(), 1);
    // 1024 + 8 * 64, 1536 + 6 * 64, 1280 + 4 * 64: two life, one and a half mana, one stamina.
    assert_eq!(after, Vitals { hp: 1536, max_hp: 1536, mana: 1920, max_mana: 1920, stamina: 1536, max_stamina: 1536, statpts: 5, newskills: 1 });
    let two = level_up_vitals(before, &amazon(), 2);
    assert_eq!((two.max_hp, two.max_mana, two.max_stamina, two.statpts, two.newskills), (2048, 2304, 1792, 10, 2), "the maxima grow per level gained");
    assert_eq!(level_up_vitals(Vitals { hp: 0, ..before }, &amazon(), 1).hp, 0);
    assert_eq!(level_up_vitals(before, &amazon(), 0), before);
}

#[test]
fn kill_experience_applies_each_players_combined_bonus_after_sharing() {
    use crate::world::shrines::{shrine_stat::ITEM_ADDEXPERIENCE, shrine_state};

    for party in [false, true] {
        let mut area = crate::monster::live_tests::kill_award_area();
        area.st.combat.rules = Some(CombatRules::default());
        let mut shrine = StatList::new(0, 3600, 2, 1);
        shrine.state = shrine_state::EXPERIENCE;
        shrine.set_stat(ITEM_ADDEXPERIENCE, 50, 0);
        area.st.units[0].states.lists.push(shrine);
        area.st.units[0].item_stats.insert(ITEM_ADDEXPERIENCE << 16, 10);
        area.st.units[1].item_stats.insert(ITEM_ADDEXPERIENCE << 16, 5);
        if party {
            area.st.combat.parties.insert(0, 1);
            area.st.combat.party_lists.insert(1, vec![1, 0]);
        }
        // The two equal shares truncate to (127 + 44) / 2 = 85. Combining the
        // shrine and item before rounding gives 51 extra XP to the killer.
        area.st.units[2].set(stat::EXPERIENCE, if party { 127 } else { 85 });
        area.with_ctx(|ctx| ctx.kill_experience(0, 2));
        assert_eq!(area.st.units[0].stat(stat::LASTEXP), 136);
        assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), 1136);
        assert_eq!(area.st.units[1].stat(stat::EXPERIENCE), if party { 1089 } else { 1000 });
        assert!(area.st.combat.visits.is_empty());
    }
}

#[test]
fn party_kill_experience_includes_victim_distance_squared_6400_but_excludes_6401() {
    use skill_sor::{SorcEvent, UnitEvent};

    // The killer stands six cells west of the victim. Measuring from the killer
    // would exclude the eastern ally and include the western one.
    for (offset, dead, shares) in [((80, 0), false, true), ((-80, 1), false, false), ((-3, 0), true, false)] {
        let mut area = crate::monster::live_tests::kill_award_area();
        let mut rules = CombatRules::default();
        rules.classes.resize(5, amazon());
        area.st.combat.rules = Some(rules);
        area.st.combat.parties.extend([(0, 1), (1, 1)]);
        area.st.combat.party_lists.insert(1, vec![1, 0]);
        area.st.units[2].set(stat::EXPERIENCE, 100);
        let (x, y) = area.st.units[2].pos;
        assert_eq!(area.st.units[0].pos, (x - 6, y));
        let ally = &mut area.st.units[1];
        ally.pos = (x + offset.0, y + offset.1);
        ally.set(stat::EXPERIENCE, 1933);
        if dead {
            ally.mode = pmode::DEAD;
            ally.set(stat::HITPOINTS, 0);
        }
        // Observe level-up dispatch with zero cast chance, without installed skill tables.
        let trigger = UnitEvent { kind: 0xC, skill: 199 << 16, level: 1, func: 30, queue: 1, owner: 0 };
        area.st.combat.sorc.add_event(1, trigger);
        area.with_ctx(|ctx| ctx.kill_monster(2, 0));

        // The two equal shares truncate to (100 + 34) / 2, exactly enough to level the ally.
        let killer = &area.st.units[0];
        let ally = &area.st.units[1];
        assert_eq!(killer.stat(stat::EXPERIENCE), if shares { 1067 } else { 1100 }, "{offset:?}");
        assert_eq!(ally.stat(stat::EXPERIENCE), if shares { 2000 } else { 1933 }, "{offset:?}");
        assert_eq!(ally.stat(stat::LEVEL), if shares { 3 } else { 2 }, "{offset:?}");
        let triggers = area.st.combat.sorc.log.iter().filter(|event| {
            matches!(event, SorcEvent::UnitEvent { kind: 0xC, unit: 1, func: 30, .. })
        }).count();
        assert_eq!(triggers, usize::from(shares), "{offset:?}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn party_kill_experience_dark_wood_victim_range_and_private_awards() {
    use crate::egress::vitals::send_player_vital_stats;
    use crate::monster::live::MonsterTraits;
    use crate::umod_init::UmodInit;
    use crate::live_handoff::{ClassTables, LiveGame};
    use crate::monster::live::ai_view::LiveRoom;

    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let rules = ClassTables::read(&mut archives).unwrap()
        .rules(166, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();

    // Both positions of the ally are within 80 cells of the killer. Only the second
    // is in range of the victim, exactly on the inclusive boundary.
    for (ally, y, distance_sq, killer_distance_sq, gains) in [
        ((15535, 5873), 5848, 6401, 6201, [23, 0]),
        ((15531, 5850), 5850, 6400, 6242, [17, 14]),
    ] {
        let mut game = Game { clients: vec![archer_client(1, 0).client, observer_client(1).client], ..Default::default() };
        for (client, (level, pos)) in game.clients.iter_mut().zip([(36, (15610, 5849)), (31, ally)]) {
            client.room = Some(1);
            client.level = level;
            let xp = rules.experience.line_level(i32::from(client.class), i32::from(level) - 1);
            client.basics.experience = xp;
            let unit = client.unit.as_mut().unwrap();
            unit.experience = xp;
            unit.position = pos;
        }
        let victim = SpawnSpec { guid: ZOMBIE_GUID, x: 15611, y, seed: (3, 0), room: 1, class: None, creation_level: None };
        let mut area = Area::new(rules.clone(), &game, &[archer_spec(), observer_spec()], &[victim]);
        area.set_rooms([(1, LiveRoom {
            rect: [15520, 5840, 100, 40], near: vec![1], seed: Seed::from_words(3, 0),
            town: false, los_draw: false, level: 5, populated: true,
        })]);
        area.st.combat.rules = Some(installed_combat_rules());
        // Both lancers belong to a Spectral Hit pack. Minions receive the
        // four default pack modifiers before the shared unique modifier.
        area.apply_monster_traits(&[MonsterTraits {
            guid: ZOMBIE_GUID,
            monster_type: summon::montype::MINION,
            umods: vec![27],
            umod_inits: [1, 2, 3, 4, 27].into_iter()
                .map(|umod| UmodInit { umod, apply: false, ..Default::default() })
                .collect(),
            ..Default::default()
        }]);
        area.sync_players_in(&game);
        let (x, y) = area.st.units[1].pos;
        let squared = |(a, b): (i32, i32)| (x - a).pow(2) + (y - b).pow(2);
        assert_eq!(squared(area.st.units[2].pos), distance_sq);
        assert_eq!(squared(area.st.units[0].pos), killer_distance_sq);

        area.with_game_ctx(Some(&mut game), |ctx| ctx.kill_monster(2, 0));
        flush_direct(&mut area.st, &mut game);
        area.sync_players_out(&mut game);
        for (client, gain) in game.clients.iter_mut().zip(gains) {
            let unit = client.unit.as_ref().unwrap();
            assert_eq!(unit.experience - client.basics.experience, gain, "distance² {distance_sq}, player {}", client.guid);
            let mut ticker = 20;
            send_player_vital_stats(&mut ticker, &mut client.basics, Some(unit), 0, &mut client.queue);
            let notices: Vec<_> = split_packets(&client.queue.chain().concat()).into_iter()
                .filter(|p| matches!(p[0], 0x1A..=0x1C)).collect();
            let expected = if gain == 0 { vec![] } else { vec![vec![0x1A, gain as u8]] };
            assert_eq!(notices, expected, "distance² {distance_sq}, player {}", client.guid);
        }
    }
}

#[test]
fn kill_level_sound_links_the_player_before_death_for_both_viewers() {
    for (already_linked, owner, peer) in [
        (false, [0x75, 0x69, 0x47, 0x48, 0x2C, 0x1D], [0x75, 0x69, 0x47, 0x48, 0x20]),
        (true, [0x75, 0x47, 0x48, 0x2C, 0x1D, 0x69], [0x75, 0x47, 0x48, 0x20, 0x69]),
    ] {
        let mut area = crate::monster::live_tests::kill_award_area();
        let mut rules = CombatRules::default();
        rules.classes.resize(5, amazon());
        area.st.combat.rules = Some(rules);
        area.st.init_mark = area.st.units.len();
        area.clear_update_data();
        area.st.units[0].set(stat::EXPERIENCE, 1999);
        let mut observer = observer_client(0xFFFF).client;
        observer.room = Some(1);
        let mut game = Game { clients: vec![placed_archer(), observer], ..Default::default() };

        area.with_game_ctx(Some(&mut game), |ctx| {
            // A pending attack keeps its original place when Death replaces it.
            if already_linked {
                ctx.set_anim_mode(2, mode::ATTACK1);
            }
            ctx.kill_monster(2, 0);
        });
        assert_eq!(area.st.units[0].stat(stat::LEVEL), 3);
        flush_direct(&mut area.st, &mut game);
        area.link_dirty_units(&mut game);
        for (index, expected) in [owner.as_slice(), peer.as_slice()].into_iter().enumerate() {
            area.send_unit_updates(&mut game, index, (0, 0), &mut |_, _, _, _| Vec::new());
            let packets = split_packets(&game.clients[index].queue.chain().concat());
            let opcodes: Vec<_> = packets.iter().map(|p| p[0]).collect();
            assert_eq!(opcodes, expected, "recipient {index}, pending attack {already_linked}");
        }
    }
}

#[test]
fn kill_experience_reports_a_lower_level_without_level_up_rewards() {
    use crate::egress::frame::update_single_client;

    // Level two now starts at 1000 XP. At the level cap even a zero award
    // checks the saved level against the current table.
    for (level, xp, gain, expected) in [(2, 500, 10, 1), (2, 1000, 10, 2), (4, 0, 0, 1), (4, 1500, 0, 2), (4, 3000, 0, 4)] {
        let mut area = crate::monster::live_tests::kill_award_area();
        let mut rules = CombatRules::default();
        rules.classes.resize(5, amazon());
        area.st.combat.rules = Some(rules);
        area.st.units[0].set(stat::LEVEL, level);
        area.st.units[0].set(stat::EXPERIENCE, xp);
        area.st.units[2].set(stat::EXPERIENCE, 10);
        area.with_ctx(|ctx| ctx.kill_experience(0, 2));

        let player = &area.st.units[0];
        assert_eq!(player.stat(stat::EXPERIENCE), xp + gain);
        assert_eq!(player.stat(stat::LASTEXP), gain);
        assert_eq!(player.stat(stat::LEVEL), expected);
        assert!(!area.st.combat.visits.contains_key(&0));
        assert!(area.st.combat.direct.is_empty());

        let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
        flush_direct(&mut area.st, &mut game);
        area.sync_players_out(&mut game);
        assert_eq!(game.clients[0].level, expected as u16);
        assert!(game.clients[1].changed_stats.is_empty());
        update_single_client(&mut game, 0).unwrap();
        let packets = split_packets(&game.clients[0].queue.chain().concat());
        if expected < level {
            assert_eq!(area.st.units[0].stat(cstat::NEXTEXP), expected * 1000);
            assert_eq!(packets, [vec![0x1D, 12, expected as u8]]);
        } else {
            assert!(packets.is_empty());
        }
    }
}

/// Add BlockFactor and scale by dexterity and level under expansion rules, capped at 75.
#[test]
fn player_block_rate_follows_the_shield_branch() {
    assert_eq!(block_rate(0, 25, 40, 1, false), 25);
    assert_eq!(block_rate(0, 25, 20, 1, true), 62);
    assert_eq!(block_rate(0, 25, 20, 0, true), 62, "level clamps to 1");
    assert_eq!(block_rate(10, 25, 40, 2, true), 75);
    assert_eq!(block_rate(80, 0, 0, 1, false), 75);
}

/// Check each interrupt rule with an empty cursor.
#[test]
fn interrupt_rules_follow_the_mode_table() {
    use pmode::*;
    // Death, Neutral, TownNeutral and Dead always start.
    for new in [DEATH, NEUTRAL, TOWN_NEUTRAL, DEAD] {
        for current in [DEATH, GETHIT, BLOCK, DEAD, ATTACK1, KICK, SEQUENCE] {
            assert!(can_interrupt(new, current, 0, false, false));
        }
    }
    // Death, GetHit, Block and Dead never yield to anything else.
    for current in [DEATH, GETHIT, BLOCK, DEAD] {
        assert!(!can_interrupt(GETHIT, current, 0, true, true));
        assert!(!can_interrupt(ATTACK1, current, 0, true, true));
    }
    // The attacks, cast and throw yield to GetHit and Block, otherwise near their end.
    for current in [ATTACK1, ATTACK2, CAST, THROW] {
        assert!(can_interrupt(GETHIT, current, 0, false, false));
        assert!(can_interrupt(BLOCK, current, 0, false, false));
        assert!(!can_interrupt(ATTACK1, current, 0, false, false));
        assert!(can_interrupt(ATTACK1, current, 0, true, false));
    }
    assert!(!can_interrupt(GETHIT, KICK, 0, false, false) && can_interrupt(GETHIT, KICK, 0, true, false));
    assert!(!can_interrupt(GETHIT, SKILL1, 0, true, false), "Skill1 does not yield for the Amazon");
    assert!(can_interrupt(GETHIT, SKILL1, 3, false, false));
    assert!(!can_interrupt(GETHIT, 15, 5, true, false) && can_interrupt(GETHIT, 15, 4, false, false));
    assert!(!can_interrupt(GETHIT, SEQUENCE, 0, false, false));
    assert!(can_interrupt(GETHIT, SEQUENCE, 0, false, true) && can_interrupt(GETHIT, SEQUENCE, 0, true, false));
    // Walk, Run and the other modes yield.
    assert!(can_interrupt(GETHIT, 2, 0, false, false) && can_interrupt(GETHIT, 3, 0, false, false));
}

/// A bow with a quiver uses two hands. A lone one-handed weapon returns -1. A versatile Barbarian
/// sword can share the off hand.
#[test]
fn weapon_handedness_follows_the_inventory_rule() {
    let bow = WeaponProfile { two_handed: true, ..WeaponProfile::default() };
    let quiver = WeaponProfile::default();
    let sword = WeaponProfile { one_or_two_handed: true, ..WeaponProfile::default() };
    assert_eq!(weapon_handedness(0, Some(&bow), Some(&quiver)), 2);
    assert_eq!(weapon_handedness(0, Some(&bow), None), 2);
    assert_eq!(weapon_handedness(0, Some(&quiver), None), -1);
    assert_eq!(weapon_handedness(0, None, None), -1);
    assert_eq!(weapon_handedness(4, Some(&sword), Some(&quiver)), 1);
    assert_eq!(weapon_handedness(4, Some(&sword), None), 2);
    assert_eq!(weapon_handedness(0, Some(&sword), None), -1);
}

/// Check mastery, source scaling and owner bonuses with base fire damage 10-20 and duration 25.
#[test]
fn missile_formula_scales_owner_damage() {
    let row = MissileRow {
        flags: 0x100,
        etype: 1,
        emin: 10,
        emax: 20,
        elen: 25,
        src_damage: 64,
        dmg_sym_per_calc: -1,
        e_dmg_sym_per_calc: -1,
        ..MissileRow::default()
    };
    let stats: BTreeMap<u32, i32> = [
        (cstat::PASSIVE_FIRE_MASTERY, 50),
        (cstat::FIREMINDAM, 3),
        (cstat::FIREMAXDAM, 5),
        (cstat::POISONMINDAM, 7),
        (cstat::POISONMAXDAM, 9),
        (cstat::POISONLENGTH, 100),
        (cstat::POISON_COUNT, 2),
        (cstat::SECONDARY_MINDAMAGE, 2),
        (cstat::SECONDARY_MAXDAMAGE, 6),
        (stat::DEXTERITY, 25),
        (cstat::DAMAGEPERCENT, 10),
        (cstat::ITEM_MAXDAMAGE_PERCENT, 30),
        (cstat::ITEM_MINDAMAGE_PERCENT, 20),
    ]
    .into();
    let read = |id: u32| stats.get(&id).copied().unwrap_or(0);
    let bow = WeaponProfile { two_handed: true, dex_bonus: 100, types: vec![27], ..WeaponProfile::default() };
    let owner = Owner { stat: &read, class: 0, weapon: Some(&bow), other: None, bonus: [0; 3], skill: None, merc: false };
    let mut seed = Seed::from_words(1, 2);
    let mut unported = Vec::new();
    let d = evaluate_missile_formula(&row, 1, &owner, &mut seed, &mut unported);
    assert!(unported.is_empty());
    assert_eq!((d.min, d.max), (256, 768));
    // DmgPct = 10 + dex 25 * 100 / 100, plus max(20, 30).
    assert_eq!(d.dmg_pct, 65);
    // Fire: (15 + 768) / 2, (30 + 1280) / 2; length 25 / 2.
    assert_eq!((d.fire_min, d.fire_max, d.fire_len), (391, 655, 12));
    // Poison from the owner: 7 / 2, 9 / 2, length 100 / 2, count 2 / 2.
    assert_eq!((d.pois_min, d.pois_max, d.pois_len, d.pois_count), (3, 4, 50, 1));
    assert_eq!(d.flags, 1, "weapon damage, no critical roll (one owner draw)");
    let mut reference = Seed::from_words(1, 2);
    reference.draw();
    assert_eq!(seed, reference);
    let (s, unit_flags) = set_damage_stats(&d, 1);
    assert_eq!(unit_flags, 1);
    assert_eq!(s[&cstat::FIRELENGTH], 0, "the burning length overwrites the fire length");
    assert_eq!(s[&cstat::DAMAGEPERCENT], 65);
}

/// Always roll critical strike. Roll deadly strike and weapon bonuses only when present and no
/// earlier roll succeeded.
#[test]
fn bonus_stats_draw_in_source_order() {
    let row = MissileRow { src_damage: 128, dmg_sym_per_calc: -1, e_dmg_sym_per_calc: -1, ..MissileRow::default() };
    let crit: BTreeMap<u32, i32> = [(cstat::PASSIVE_CRITICAL_STRIKE, 51)].into();
    let read = |id: u32| crit.get(&id).copied().unwrap_or(0);
    let owner = Owner { stat: &read, class: 0, weapon: None, other: None, bonus: [0; 3], skill: None, merc: false };
    let mut seed = Seed::from_words(0, 50);
    let d = evaluate_missile_formula(&row, 1, &owner, &mut seed, &mut Vec::new());
    assert_eq!(d.flags & 2, 2, "50 < 51");
    let (s, _) = set_damage_stats(&d, 1);
    assert_eq!(s[&cstat::DEADLYSTRIKE], 1);
    let none: BTreeMap<u32, i32> = [(cstat::PASSIVE_CRITICAL_STRIKE, 50)].into();
    let read = |id: u32| none.get(&id).copied().unwrap_or(0);
    let owner = Owner { stat: &read, class: 0, weapon: None, other: None, bonus: [0; 3], skill: None, merc: false };
    let mut seed = Seed::from_words(0, 50);
    assert_eq!(evaluate_missile_formula(&row, 1, &owner, &mut seed, &mut Vec::new()).flags & 2, 0);
}

/// A hireling without a weapon seeds the damage percent with its dexterity; any other owner
/// starts from zero.
#[test]
fn a_weaponless_hireling_adds_its_dexterity_to_the_damage_percent() {
    let row = MissileRow { src_damage: 128, dmg_sym_per_calc: -1, e_dmg_sym_per_calc: -1, ..MissileRow::default() };
    let stats: BTreeMap<u32, i32> = [(stat::DEXTERITY, 40), (cstat::DAMAGEPERCENT, 10)].into();
    let read = |id: u32| stats.get(&id).copied().unwrap_or(0);
    for (merc, percent) in [(false, 10), (true, 50)] {
        let owner = Owner { stat: &read, class: 0, weapon: None, other: None, bonus: [0; 3], skill: None, merc };
        let mut seed = Seed::from_words(0, 50);
        let d = evaluate_missile_formula(&row, 1, &owner, &mut seed, &mut Vec::new());
        assert_eq!(d.dmg_pct, percent, "merc {merc}");
    }
}

// ---- area checks ----

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use crate::egress::frame::{Client, PlayerListEntry};
use crate::egress::{host::HostClient, vitals::PlayerVitals};
use d2_gs::{d2gs_messages::{ClientMessage, FrameLen, c2s, s2c_frame_len}, monsters::{self, MonsterPacket}};

use crate::monster::ai::MonStatsAi;
use crate::monster::encounter::{Command, EncounterHost, EncounterReport, serve_encounter_with};
use crate::monster::live::{Area, PlayerSpec, Rules, SpawnSpec};
use crate::monster::states::{StatSend, StateRules};
use crate::monster::tables::{MonClass, MonLvl};
use crate::path::RoomGrid;

const ARCHER_GUID: u32 = 1;
const OBSERVER_GUID: u32 = 2;
const ZOMBIE_GUID: u32 = 0x20;
const WEAPON_GUID: u32 = 0x10;
const QUIVER_GUID: u32 = 0x11;

fn shared() -> &'static Installed {
    static INSTALLED: OnceLock<Installed> = OnceLock::new();
    INSTALLED.get_or_init(installed)
}

/// The installed combat tables (skills, missiles, states) for other live fixtures.
pub(in crate::monster) fn installed_combat_rules() -> CombatRules {
    shared().rules.clone()
}

/// Stationary fixture zombie with fixed armor and life, experience 22 and drain 50. Two players
/// raise life and experience by 50 percent.
fn monster_rules(ac: i16, hp: [i16; 3]) -> Rules {
    let mut class = MonClass {
        id: 5,
        base_id: 5,
        velocity: 2,
        run: 4,
        aidel: [8, 8, 8],
        level: [1; 3],
        min_hp: hp,
        max_hp: hp,
        ac: [ac; 3],
        a1_th: [20; 3],
        a2_th: [20; 3],
        exp: [22; 3],
        a1_min: [1; 3],
        a1_max: [3; 3],
        a2_min: [1; 3],
        a2_max: [3; 3],
        mdt: [0x08, 0],
        flags2: 1 << crate::monster::tables::flag::IS_ATT,
        size_x: 2,
        hit_class: 1,
        drain: [50; 3],
        base_weapon: *b"HTH",
        // No MonStats missile (MissA1..MissSQ empty, as on the installed zombie rows).
        missiles: [-1; 8],
        ..MonClass::default()
    };
    class.flags[1] |= 0x80;
    let ai = MonStatsAi { ai: 1, flags: [0x02, 0, 0, 0], aidist: [0; 3], aip: [[0; 3]; 8], mdt: [0x08, 0], ..Default::default() };
    let percent = MonLvl { ac: [100; 6], th: [100; 6], hp: [100; 6], dm: [100; 6], xp: [100; 6] };
    let mut stats = vec![StatSend::default(); 360];
    for id in [67, 68, 69] {
        stats[id] = StatSend { bits: 8, signed: true, ..Default::default() };
    }
    Rules {
        difficulty: 0,
        expansion: true,
        multiplayer: true,
        class,
        ai,
        monlvl: vec![percent; 4],
        experience: shared().experience.clone(),
        monster_anims: {
            let mut anims = vec![AnimRecord::default_record(); 16];
            for (mode, frames) in [(0, 10), (1, 8), (2, 8), (3, 6), (12, 1), (15, 8)] {
                anims[mode].frames = frames;
                anims[mode].speed = 0x100;
            }
            anims
        },
        player_attack: vec![shared().anim.record_or_default("AMA1HTH"); 7],
        states: StateRules { flags: vec![0; 120], stats, ..Default::default() },
        native_d2r: false,
        cold_divisor: 2,
    }
}

/// The archer: Amazon (class 0) at (100, 100) with 4/4 life, 2/6 mana, 5/5 stamina.
fn archer_client(party: u16, experience: u32) -> HostClient {
    let unit = PlayerVitals {
        hitpoints: 4 << 8,
        max_life: 4 << 8,
        mana: 2 << 8,
        max_mana: 6 << 8,
        stamina: 5 << 8,
        max_stamina: 5 << 8,
        experience,
        last_sent_hp_pct: 0x80,
        position: (100, 100),
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    };
    let client = Client {
        client_no: 1,
        guid: ARCHER_GUID,
        class: 0,
        char_name: b"Archer".to_vec(),
        account: b"qa-combat".to_vec(),
        level: 1,
        party_id: party,
        near_rooms_active: true,
        unit: Some(unit),
        ..Client::default()
    };
    HostClient { client, prime: None, join_frame: 0, room: 1, adjacent_rooms: vec![1] }
}

/// Standalone combat fixtures skip the host's player placement step.
fn placed_archer() -> Client {
    let mut host = archer_client(0xFFFF, 0);
    host.client.room = Some(host.room);
    host.client
}

/// The idle observer: a barbarian (class 4) at (96, 104), off the missile's line. In a party
/// its player list marks the archer as partied with relation flags 2 (fixture).
fn observer_client(party: u16) -> HostClient {
    let mut host = archer_client(party, 0);
    host.client.client_no = 2;
    host.client.guid = OBSERVER_GUID;
    host.client.class = 4;
    host.client.char_name = b"Observer".to_vec();
    if party != 0xFFFF {
        host.client.player_list =
            vec![PlayerListEntry { guid: ARCHER_GUID, is_partied: 1, relationship_flags: 2, hostile_delay: 0 }];
    }
    let unit = host.client.unit.as_mut().unwrap();
    unit.position = (96, 104);
    unit.max_mana = 2 << 8;
    host
}

/// Amazon fixture stats: dexterity 25, strength 20, tohit 0, ToHitFactor 5: attack rating
/// `0 + 5 * (25 - 7) + 5 = 95`; seed (0, 50); life leech 10 (`lifedrainmindam`, fixture).
fn archer_spec() -> PlayerSpec {
    PlayerSpec {
        client: 0,
        strength: 20,
        dexterity: 25,
        armor_class: 0,
        tohit: 0,
        tohit_factor: 5,
        seed: (0, 50),
        vitality: 20,
        energy: 15,
        stats: &[(cstat::LIFEDRAINMINDAM, 10)],
    }
}

fn observer_spec() -> PlayerSpec {
    PlayerSpec { client: 1, strength: 30, dexterity: 20, armor_class: 0, tohit: 0, tohit_factor: 20, seed: (0x0BAD_F00D, 666), vitality: 25, energy: 10, stats: &[] }
}

fn item(i: &Installed, code: &[u8; 3], guid: u32, stats: &[(u32, i32)]) -> Equipped {
    Equipped { guid, profile: profile(i, code), stats: stats.iter().copied().collect(), quality: 2, broken: false, disabled: false }
}

/// Install the combat rows, the archer's arms (the item damage stats on the player unit) and
/// the game seed (0, 7).
fn equip(area: &mut Area, weapon: Equipped, other: Option<Equipped>) {
    let i = shared();
    area.st.combat.rules = Some(i.rules.clone());
    for arm in std::iter::once(&weapon).chain(other.as_ref()) {
        for (id, value) in weapon_damage_stats(&arm.profile) {
            area.st.units[0].set(id, value);
        }
    }
    let arms = ctables::arms(&i.anim, 0, Some(weapon), other);
    area.st.combat.arms.insert(0, arms);
    area.st.combat.game_seed = crate::seed::streams::GameStream::new(Seed::from_words(0, 7));
}

/// The recorded path starts extend east and south of the grid around the units.
fn extend_path_grid(area: &mut Area) {
    let grid = &mut area.st.map.rooms[0];
    let mut extended = RoomGrid::new(grid.x0, grid.y0, 256, 256, grid.town);
    for (src, dst) in grid.cells.chunks(grid.width as usize).zip(extended.cells.chunks_mut(extended.width as usize)) {
        dst[..src.len()].copy_from_slice(src);
    }
    *grid = extended;
}

/// Split the area's room at `x` into two rooms (the cells keep their collision).
fn split_rooms(area: &mut Area, at: i32) {
    let grid = area.st.map.rooms.remove(0);
    let part = |x0: i32, x1: i32| {
        let mut g = RoomGrid::new(x0, grid.y0, x1 - x0, grid.height, false);
        for y in 0..grid.height {
            for x in x0..x1 {
                g.cells[(y * (x1 - x0) + (x - x0)) as usize] = grid.cells[(y * grid.width + (x - grid.x0)) as usize];
            }
        }
        g
    };
    let (a, b) = (part(grid.x0, at), part(at, grid.x0 + grid.width));
    area.st.map.add_room(a);
    area.st.map.add_room(b);
}

/// Two players join in one command. Host join order places the archer first for experience, while
/// unit synchronization alone would put the observer first.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn party_lists_follow_the_party_control_order() {
    let mut game = crate::egress::frame::Game {
        clients: vec![archer_client(0xFFFF, 0).client, observer_client(0xFFFF).client],
        ..Default::default()
    };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    let mut sync_order = Area::new(monster_rules(1, [8, 8, 8]), &game, &[archer_spec(), observer_spec()], &[spawn]);
    let mut area = Area::new(monster_rules(1, [8, 8, 8]), &game, &[archer_spec(), observer_spec()], &[spawn]);
    let id = |area: &Area, guid: u32| area.st.units.iter().find(|u| u.client.is_some() && u.guid == guid).unwrap().id;
    let (archer, observer) = (id(&area, ARCHER_GUID), id(&area, OBSERVER_GUID));
    sync_in(&mut sync_order.st, &game);
    sync_in(&mut area.st, &game);
    for client in &mut game.clients {
        client.party_id = 1;
    }
    sync_in(&mut sync_order.st, &game);
    assert_eq!(sync_order.st.combat.party_lists.get(&1), Some(&vec![observer, archer]));
    area.st.combat.party_order = Some(vec![(1, vec![ARCHER_GUID, OBSERVER_GUID])]);
    sync_in(&mut area.st, &game);
    assert_eq!(area.st.combat.party_lists.get(&1), Some(&vec![archer, observer]));
}

fn area_with_zombie() -> Area {
    let game = crate::egress::frame::Game { clients: vec![placed_archer()], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    Area::new(monster_rules(1, [8, 8, 8]), &game, &[archer_spec()], &[spawn])
}

#[test]
fn sanctuary_cleanup_preserves_life_for_later_corpse_reveals() {
    let mut area = area_with_zombie();
    let victim = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap().id;
    let life = area.monster_max_hitpoints(victim) / 2;
    assert!(life > 0);
    area.st.units[victim as usize].set(stat::HITPOINTS, life);
    area.with_ctx(|ctx| ctx.kill_level_monsters([1], 0xf3));
    assert!(area.st.units[victim as usize].dead());
    assert_eq!(area.monster_hitpoints(victim), life);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn kill_experience_triggers_the_equipped_facet_once_per_level_change() {
    use crate::item::{drop::quality, generate::{drop_context, flag, mode}, ground::Loot};
    use crate::monster::live::unit_queue::QueuedMsg;
    use inventory_moves::{LOOT_SEED, carry, equipped, loot_data};

    // The fifth unique jewel casts level 41 Nova on a level change. Its level
    // requirement is 49, so an inactive helm can become usable on this kill.
    let data = loot_data();
    let jewel = code(b"jew");
    let (index, _) = data.tables.uniques.iter().enumerate().filter(|(_, row)| row.code == jewel).nth(4).unwrap();
    let class = data.tables.class_from_code(jewel).unwrap();
    let drop = drop_context(class, quality::UNIQUE, index as i32 + 1, 0, -1, 85, (100, 100), true, 0);
    let table = &shared().experience;
    let at = |level| table.line_level(0, level - 1);
    for (level, xp, expected, ancients) in [
        (48, at(49) - 1, 49, false),
        (49, at(50) - 2, 49, false),
        (49, at(50) - 1, 50, false),
        (49, at(50) - 1, 50, true),
        // Saves from different thresholds can gain several levels at once
        // or fall below the old cap even on a zero award.
        (49, at(51) - 1, 51, false),
        (99, at(98), 98, false),
        (99, at(99), 99, false),
    ] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(installed_combat_rules());
        area.st.units[0].set(stat::LEVEL, level);
        area.st.units[0].set(stat::EXPERIENCE, xp as i32);
        area.st.units[1].set(stat::LEVEL, level);
        area.st.units[1].set(stat::EXPERIENCE, 1);
        let mut loot = Loot::new(data.clone(), LOOT_SEED);
        let mut facet = loot.generate_ground_item(&drop).unwrap();
        assert_eq!(facet.file_index, index as i32);
        facet.mode = mode::SOCKETED;
        facet.flags |= flag::IDENTIFIED;
        carry(&mut loot, b"cap ", |helm| {
            equipped(1)(helm);
            helm.flags |= flag::SOCKETED;
            if level < 49 {
                helm.flags |= flag::DISABLED;
            }
            helm.socketed.push(facet);
        });
        area.st.loot = Some(loot);
        item_bridge::sync_loaded_equipment(&mut area.st, 0, 0);
        let has_event = area.st.combat.sorc.unit_events.get(&0).is_some_and(|events| {
            events.iter().any(|e| e.kind == 0xC && e.func == 30)
        });
        assert_eq!(has_event, level >= 49);
        let seed = area.st.units[0].seed.words();
        if ancients {
            let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
            crate::world::act45_live::apply_ancients_experience(&mut area, &mut game, 0, 1);
        } else {
            area.with_ctx(|ctx| ctx.kill_experience(0, 1));
        }
        let player = &area.st.units[0];
        assert_eq!(player.stat(stat::LEVEL), expected);
        assert_eq!(player.stat(stat::LASTEXP), i32::from(level < 99));
        let casts = player.queue.iter().filter(|m| {
            // The ring originates at the player, but the queued cast retains the idle path point.
            matches!(m, QueuedMsg::CastAtPoint { skill: 48, level: 41, x: 0, y: 0, item_effect: 0 })
        }).count();
        let triggered = !ancients && level != expected;
        assert_eq!(casts, usize::from(triggered), "level {level} to {expected}, Ancients {ancients}");
        assert_eq!(area.st.combat.flights.len(), if triggered { 64 } else { 0 });
        if !triggered {
            assert_eq!(player.seed.words(), seed);
        }
    }
}

fn hell_leech_area() -> Area {
    let mut archer = archer_client(0xFFFF, 0).client;
    archer.room = Some(1);
    archer.player_list.push(PlayerListEntry {
        guid: OBSERVER_GUID,
        relationship_flags: crate::egress::frame::relation::HOSTILE,
        ..Default::default()
    });
    let mut observer = observer_client(0xFFFF).client;
    observer.room = Some(1);
    let vitals = observer.unit.as_mut().unwrap();
    vitals.hitpoints = 200 << 8;
    vitals.max_life = vitals.hitpoints;
    let game = crate::egress::frame::Game { clients: vec![archer, observer], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.difficulty = 2;
    let mut area = Area::new(rules, &game, &[archer_spec(), observer_spec()], &[spawn]);
    area.set_resist_penalty(-100);
    area.st.combat.rules = Some(CombatRules { steal_divisor: (3, 3), ..Default::default() });
    sync_in(&mut area.st, &game);
    area
}

#[test]
fn hell_pvp_leech_scales_player_and_hireling_steal_before_player_divisors() {
    // At 17%, 100 physical becomes 17 and 12% steal becomes 2%. Only players divide
    // the scaled steal by three, truncating 128 to 42 before applying it to damage.
    for (attacker, steal, restored) in [(0, 42, 28), (2, 128, 87)] {
        let mut area = hell_leech_area();
        if attacker == 2 {
            area.st.units[2].class_id = 271;
            area.with_ctx(|ctx| ctx.assign_minion_owner(2, Some(0), false, false));
        }
        let unit = &mut area.st.units[attacker as usize];
        unit.set(stat::HITPOINTS, 512);
        unit.set(stat::MAXHP, 1024);
        unit.set(cstat::MANA, 512);
        unit.set(cstat::MAXMANA, 1024);
        let mut damage = Damage { result_flags: 1, phys: 100 << 8, life_leech: 12, mana_leech: 12, ..Damage::default() };
        area.with_ctx(|ctx| ctx.apply_damage_to_unit(attacker, 1, &mut damage, true));
        assert_eq!((damage.phys, damage.dmg_total), (17 << 8, 17 << 8));
        assert_eq!((damage.life_leech, damage.mana_leech), (steal, steal));
        let unit = &area.st.units[attacker as usize];
        assert_eq!(unit.stat(stat::HITPOINTS), 512 + restored);
        assert_eq!(unit.stat(cstat::MANA), 512 + restored);
    }
}

#[test]
fn hell_plain_monster_drains_still_take_the_resistance_penalty() {
    let mut area = hell_leech_area();
    let mut damage = Damage { phys: 100 << 8, life_leech: 12, mana_leech: 8, stam_leech: 4, ..Damage::default() };
    area.with_ctx(|ctx| crate::monster::defense::apply_defensive_reduction(ctx, 2, 1, &mut damage));
    assert_eq!((damage.life_leech, damage.mana_leech, damage.stam_leech), (24, 16, 8));
    assert_eq!(damage.dmg_total, (100 << 8) + 24);
}

#[test]
fn player_form_monster_leeches_percent_life_and_mana_without_player_steal_divisors() {
    const STATE_VALKYRIE: u32 = 93;
    const STATE_ZERO_GFX: u32 = 99;
    const STATE_SHADOWWARRIOR: u32 = 113;
    const STATE_WOLF: u32 = 139;

    let transforms = vec![
        (STATE_VALKYRIE, 2, 0),
        (STATE_ZERO_GFX, 0, 0),
        (STATE_WOLF, 1, 430),
        (STATE_SHADOWWARRIOR, 2, 6),
    ];
    let setup = || {
        let mut area = hell_leech_area();
        area.st.rules.states.flags.resize(160, 0);
        area.st.combat.rules.as_mut().unwrap().monskill.transforms = transforms.clone();
        area
    };

    // Player (0) takes the Hell steal divisor (/3); Valkyrie and Shadow (2 with gfxtype 2)
    // leech by percent of physical damage without the divisor.
    for (attacker, states, want_steal, want_restored) in [
        (0, &[][..], 256, 1024),
        (2, &[STATE_VALKYRIE][..], 768, 3072),
        (2, &[STATE_ZERO_GFX, STATE_SHADOWWARRIOR][..], 768, 3072),
    ] {
        let mut area = setup();
        for &state in states {
            area.with_ctx(|ctx| ctx.set_state(attacker, state, true));
            assert!(area.st.units[attacker as usize].state(state));
        }
        let unit = &mut area.st.units[attacker as usize];
        unit.set(stat::HITPOINTS, 512);
        unit.set(stat::MAXHP, 8192);
        unit.set(cstat::MANA, 512);
        unit.set(cstat::MAXMANA, 8192);
        let mut damage = Damage { phys: 100 << 8, life_leech: 12, mana_leech: 12, ..Damage::default() };
        area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, attacker, &mut damage));
        assert_eq!((damage.life_leech, damage.mana_leech), (want_steal, want_steal));
        let unit = &area.st.units[attacker as usize];
        assert_eq!(unit.stat(stat::HITPOINTS), 512 + want_restored);
        assert_eq!(unit.stat(cstat::MANA), 512 + want_restored);
        assert!(matches!(area.st.combat.overlays.get(&attacker).copied(), Some(0x97 | 0x98)));
    }

    // Life-only and mana-only leech on a player-form monster select 0x97 (no seed draw) and 0x98.
    let mut area = setup();
    area.with_ctx(|ctx| ctx.set_state(2, STATE_VALKYRIE, true));
    area.st.units[2].set(stat::HITPOINTS, 512);
    area.st.units[2].set(stat::MAXHP, 8192);
    area.st.units[2].set(cstat::MANA, 512);
    area.st.units[2].set(cstat::MAXMANA, 8192);
    let seed_before = area.st.units[2].seed.clone();
    let mut life_only = Damage { phys: 100 << 8, life_leech: 12, ..Damage::default() };
    area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, 2, &mut life_only));
    assert_eq!(area.st.units[2].stat(stat::HITPOINTS), 512 + 3072);
    assert_eq!(area.st.units[2].stat(cstat::MANA), 512);
    assert_eq!(area.st.units[2].seed, seed_before);
    assert_eq!(area.st.combat.overlays.get(&2).copied(), Some(0x97));
    let mut mana_only = Damage { phys: 100 << 8, mana_leech: 12, ..Damage::default() };
    area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, 2, &mut mana_only));
    assert_eq!(area.st.units[2].stat(stat::HITPOINTS), 512 + 3072);
    assert_eq!(area.st.units[2].stat(cstat::MANA), 512 + 3072);
    assert_eq!(area.st.combat.overlays.get(&2).copied(), Some(0x98));

    // Normal monsters and monster-form transforms (gfxtype 1 ahead of gfxtype 2) stay on the
    // fixed-point monster drain branch: life gains all three raw drains and mana stays untouched.
    for states in [&[][..], &[STATE_WOLF, STATE_SHADOWWARRIOR][..]] {
        let mut area = setup();
        for &state in states {
            area.with_ctx(|ctx| ctx.set_state(2, state, true));
            assert!(area.st.units[2].state(state));
        }
        area.st.units[1].set(cstat::MANA, 100);
        area.st.units[1].set(cstat::STAMINA, 100);
        area.st.units[2].set(stat::HITPOINTS, 512);
        area.st.units[2].set(stat::MAXHP, 8192);
        area.st.units[2].set(cstat::MANA, 512);
        area.st.units[2].set(cstat::MAXMANA, 8192);
        let mut damage = Damage { phys: 100 << 8, life_leech: 12, mana_leech: 8, stam_leech: 4, ..Damage::default() };
        area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, 2, &mut damage));
        assert_eq!((damage.life_leech, damage.mana_leech), (12, 8));
        assert_eq!(area.st.units[2].stat(stat::HITPOINTS), 512 + 24);
        assert_eq!(area.st.units[2].stat(cstat::MANA), 512);
        assert_eq!(area.st.combat.overlays.get(&2).copied(), Some(0x97));
    }
}

/// With installed states.bin, Valkyrie and Shadow Warrior/Master transform states take the
/// percentage leech path without player Hell divisors, while plain monsters take fixed-point drain.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn installed_valkyrie_and_shadow_states_use_player_form_leech() {
    let mut rules = shared().rules.clone();
    rules.steal_divisor = (3, 3);
    let shadow_warrior = rules.skills[268].aurastate as u32;
    let shadow_master = rules.skills[279].aurastate as u32;
    let states = sorc::installed_states().clone();
    for state in [super::summon::STATE_VALKYRIE, shadow_warrior, shadow_master] {
        let mut area = hell_leech_area();
        area.st.rules.states = states.clone();
        area.st.combat.rules = Some(rules.clone());
        area.with_ctx(|ctx| ctx.set_state(2, state, true));
        assert!(area.st.units[2].state(state), "state {state}");
        area.st.units[2].set(stat::HITPOINTS, 512);
        area.st.units[2].set(stat::MAXHP, 8192);
        area.st.units[2].set(cstat::MANA, 512);
        area.st.units[2].set(cstat::MAXMANA, 8192);
        let mut damage = Damage { phys: 100 << 8, life_leech: 12, mana_leech: 12, ..Damage::default() };
        area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, 2, &mut damage));
        assert_eq!((damage.life_leech, damage.mana_leech), (768, 768), "state {state}");
        assert_eq!(area.st.units[2].stat(stat::HITPOINTS), 512 + 3072, "state {state}");
        assert_eq!(area.st.units[2].stat(cstat::MANA), 512 + 3072, "state {state}");
    }
}

/// With drain 50, life leech heals 102 after fixed-point truncation and selects overlay 0x97
/// without a draw. Mana leech caps at maximum and uses 0x98.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn player_leech_heals_and_picks_the_overlay() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.units[0].set(stat::HITPOINTS, 512);
    let seed_before = area.st.units[0].seed.clone();
    let mut damage = Damage { phys: 0x800, life_leech: 10, ..Damage::default() };
    area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, 0, &mut damage));
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), 512 + 102);
    assert_eq!(damage.life_leech, 640);
    assert_eq!(area.st.units[0].seed, seed_before);
    assert_eq!(area.st.combat.overlays.get(&0).copied(), Some(0x97));
    area.st.units[0].set(cstat::MANA, 1500);
    area.st.units[0].set(cstat::MAXMANA, 1536);
    let mut damage = Damage { phys: 0x800, mana_leech: 10, ..Damage::default() };
    area.with_ctx(|ctx| ctx.apply_life_and_mana_leech(1, 0, &mut damage));
    assert_eq!(area.st.units[0].stat(cstat::MANA), 1536);
    assert_eq!(area.st.combat.overlays.get(&0).copied(), Some(0x98));
    area.with_ctx(|ctx| ctx.drain(0, cstat::MANA, 1000));
    assert_eq!(area.st.units[0].stat(cstat::MANA), 536);
    area.with_ctx(|ctx| ctx.drain(0, cstat::MANA, 0x200));
    assert_eq!(area.st.units[0].stat(cstat::MANA), 0, "24 is below 0x100");
}

/// Hit recovery interrupts a ranged Attack but cannot cancel Kick, an uninterruptible state or an
/// active block.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn get_hit_cancels_by_the_skill_interrupt_flag() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    let attack = |area: &mut Area, skill_id: i32| {
        area.st.units[0].mode = pmode::ATTACK1;
        area.st.combat.current_skill.insert(0, skill_id);
        area.with_ctx(|ctx| ctx.move_to_location(0, pmode::GETHIT))
    };
    assert!(attack(&mut area, skill::ATTACK));
    assert_eq!(area.st.units[0].mode, pmode::GETHIT);
    assert!(!attack(&mut area, 1), "Kick has no interrupt flag");
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, true));
    assert!(!attack(&mut area, skill::ATTACK));
    area.with_ctx(|ctx| ctx.set_state(0, STATE_UNINTERRUPTABLE, false));
    area.st.units[0].mode = pmode::BLOCK;
    assert!(!area.with_ctx(|ctx| ctx.move_to_location(0, pmode::GETHIT)));
    area.st.combat.current_skill.clear();
    area.st.units[0].mode = pmode::ATTACK1;
    assert!(area.with_ctx(|ctx| ctx.move_to_location(0, pmode::GETHIT)), "no current skill");
}

/// Classless Attack takes the full nonclass bonus and reaches level 8. Magic Arrow caps that bonus
/// at three and reaches level 7, or zero when absent.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_level_adds_the_item_bonuses() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    assert_eq!(skill_level(&area.st, &area.st.units[0], skill::ATTACK), 1);
    let u = &mut area.st.units[0];
    u.set(cstat::ITEM_ALLSKILLS, 1);
    u.set(layer(0, cstat::NONCLASSSKILL), 5);
    u.set(layer(0, cstat::ITEM_SINGLESKILL), 1);
    u.set(layer(0, cstat::ADDCLASSSKILLS), 2);
    u.set(layer(6, cstat::NONCLASSSKILL), 5);
    assert_eq!(skill_level(&area.st, &area.st.units[0], skill::ATTACK), 8);
    assert_eq!(skill_level(&area.st, &area.st.units[0], 6), 0, "not learned: no pSkill");
    area.st.combat.skill_levels.insert(0, [(6, 1)].into());
    assert_eq!(skill_level(&area.st, &area.st.units[0], 6), 7);
}

#[test]
fn skill_level_bonus_uses_the_players_class_and_one_based_page() {
    let mut player = super::super::blank_unit(0, UNIT_PLAYER, 1, 1, Seed::from_words(1, 2));
    player.class = 1;
    player.set(layer(1, cstat::ADDCLASSSKILLS), 2);
    player.set(layer(10, cstat::ITEM_ADDSKILL_TAB), 4);
    player.set(layer(7, cstat::ITEM_ADDSKILL_TAB), 8);
    player.set(layer(0, cstat::ITEM_ELEMSKILL), 16);
    player.set(layer(39, cstat::NONCLASSSKILL), 5);
    let mut row = SkillRow { charclass: 1, skill_page: 3, ..SkillRow::default() };
    assert_eq!(skill_level_bonus(&player, 39, 0, &row), 2 + 4 + 3);
    row.skill_page = 0;
    assert_eq!(skill_level_bonus(&player, 39, 0, &row), 2 + 3);
}

#[test]
fn skill_level_bonus_caps_nonplayers_only_with_positive_base() {
    let mut monster = super::super::blank_unit(1, UNIT_MONSTER, 2, 0, Seed::from_words(1, 2));
    monster.set(layer(0, cstat::ADDCLASSSKILLS), 7);
    monster.set(layer(0, cstat::ITEM_ADDSKILL_TAB), 8);
    monster.set(layer(1, cstat::ITEM_ELEMSKILL), 2);
    monster.set(layer(7, cstat::NONCLASSSKILL), 5);
    let mut row = SkillRow { charclass: 0, skill_page: 1, etype: 1, ..SkillRow::default() };
    assert_eq!(skill_level_bonus(&monster, 7, 0, &row), 5 + 2);
    row.charclass = -1;
    assert_eq!(skill_level_bonus(&monster, 7, 1, &row), 3 + 2);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_level_combines_installed_fire_bolt_tab_and_element() {
    const FIRE_BOLT: i32 = 36;
    let mut area = area_with_zombie();
    let mut rules = shared().rules.clone();
    let desc = read_installed(crate::item::skill_select::SKILLDESC_MEMBER);
    ctables::load_skilldesc(&mut rules, &desc).unwrap();
    let selection = crate::item::skill_select::parse_rules(&read_installed(SKILLS_MEMBER), &desc).unwrap();
    let page = selection[FIRE_BOLT as usize].skill_page;
    assert!((1..=3).contains(&page));
    let tab = 8 + page as u32 - 1;
    area.st.combat.rules = Some(rules);
    area.st.combat.skill_levels.insert(0, [(FIRE_BOLT, 2)].into());
    let player = &mut area.st.units[0];
    player.item_stats.insert((cstat::ITEM_ADDSKILL_TAB << 16) | tab, 4);
    player.item_stats.insert((cstat::ITEM_ELEMSKILL << 16) | 1, 3);
    player.item_stats.insert((cstat::ITEM_ELEMSKILL << 16) | 2, 9);
    player.set(layer(FIRE_BOLT, cstat::NONCLASSSKILL), 5);
    assert_eq!(skill_level(&area.st, &area.st.units[0], FIRE_BOLT), 2 + 5 + 3, "Amazon");
    area.st.units[0].class_id = 1;
    area.st.units[0].class = 1;
    assert_eq!(skill_level(&area.st, &area.st.units[0], FIRE_BOLT), 2 + 3 + 4 + 3, "Sorceress");
}

#[test]
fn arena_kills_drain_in_order_without_consuming_saves_or_warps() {
    let mut area = crate::monster::live_tests::kill_award_area();
    let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
    game.arena.monster_kill = 20;
    game.arena.player_kill_percent = 50;
    game.arena.monster_death = -3;
    let requests = &mut area.st.combat.death;
    requests.saves.extend([1, 0]);
    requests.town_warps.push((1, 1));
    // The second kill uses the score earned by the first.
    requests.arena_kills.extend([(1, 2), (0, 1)]);
    requests.drain_arena_kills(&area.st.units, &mut game);
    assert_eq!((game.clients[0].score, game.clients[1].score), (10, 20));
    // A later drain only applies newly queued kills.
    requests.arena_kills.push((2, 0));
    requests.drain_arena_kills(&area.st.units, &mut game);
    assert_eq!((game.clients[0].score, game.clients[1].score), (7, 20));
    assert_eq!(requests.saves, [1, 0]);
    assert_eq!(requests.town_warps, [(1, 1)]);
}

#[test]
fn arena_scores_follow_the_death_stop_once_in_the_kill_frame() {
    use crate::egress::frame::STATE_IN_GAME;
    use d2_gs::d2gs_messages::ServerMessage;

    let mut game = Game { clients: vec![placed_archer(), observer_client(0xFFFF).client], ..Default::default() };
    for client in &mut game.clients {
        client.connection_state = STATE_IN_GAME;
        client.room = Some(0);
        client.adjacent_rooms = vec![0];
    }
    game.arena.player_kill = 7;
    game.arena.player_death = -3;
    // Unit indices differ from client indices.
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[observer_spec(), archer_spec()], &[]);
    area.st.combat.rules = Some(CombatRules::default());
    area.game_loop_with_objects(
        &mut game,
        &mut |_, _| Ok(()),
        &mut |_, _, _, _| {},
        &mut |area, _| {
            area.st.units[1].set(stat::HITPOINTS, 0);
            area.with_ctx(|ctx| ctx.player_death(1, Some(HitSource::Unit(0))));
            Ok(())
        },
        &mut |_, _| Ok(()),
        &mut |_, _, _| Ok(()),
    ).unwrap();

    assert!(area.st.combat.death.arena_kills.is_empty());
    assert!(!game.scores_dirty);
    for (client, score) in game.clients.iter_mut().zip([-3, 7]) {
        assert_eq!(client.score, score);
        assert!(!client.score_dirty);
        let sent = split_packets(&client.queue.chain().concat());
        let stop = sent.iter().position(|p| p[0] == 0x0D && p[6] == 8).unwrap();
        let mut scores = sent.iter().enumerate().filter(|(_, p)| p[0] == 0x65);
        let (at, packet) = scores.next().unwrap();
        assert!(stop < at);
        assert!(matches!(ServerMessage::decode(packet).unwrap(), ServerMessage::PlayerKillCount(s)
            if (s.unit_id, s.kill_count) == (client.guid, score as u16)));
        assert!(scores.next().is_none());
        client.queue = Default::default();
    }

    area.game_loop(&mut game).unwrap();
    for (client, score) in game.clients.iter().zip([-3, 7]) {
        assert_eq!(client.score, score);
        assert!(!split_packets(&client.queue.chain().concat()).iter().any(|p| p[0] == 0x65));
    }
}

/// Nightmare takes 112 experience from 2000, but at 1550 the level floor limits the recorded loss
/// to 50 and leaves 1501. The level-3 Amazon loses 30 gold. Both clients see the killer and Death
/// ends in Dead.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn player_death_applies_the_penalties_and_announces_the_killer() {
    let i = shared();
    let nightmare = ctables::combat_rules(
        &read_installed(CHARSTATS_MEMBER),
        &read_installed(DIFFICULTYLEVELS_MEMBER),
        &read_installed(MISSILES_MEMBER),
        &read_installed(SKILLS_MEMBER),
        &read_installed(SKILLSCODE_MEMBER),
        &read_installed(MISSCODE_MEMBER),
        &i.tables,
        &i.anim,
        1,
    )
    .unwrap();
    for (experience, lost, after) in [(2000, 112, 1888), (1550, 50, 1501)] {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(nightmare.clone());
        area.st.combat.names.insert(0, b"Archer".to_vec());
        area.st.combat.gold.insert(0, 1000);
        let u = &mut area.st.units[0];
        u.set(stat::LEVEL, 3);
        u.set(stat::EXPERIENCE, experience);
        let damage = Damage { result_flags: 2, ..Damage::default() };
        area.with_ctx(|ctx| ctx.player_get_hit(1, 0, &damage));
        assert_eq!(area.st.units[0].mode, pmode::DEATH);
        assert_eq!(area.st.units[0].stat(stat::EXPERIENCE), after);
        assert_eq!(area.st.combat.exp_loss[&0], lost);
        assert_eq!(area.st.units[0].stat(cstat::GOLDLOST), 30);
        assert!(area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::DeathPenalty { unit: 0, experience: l, gold: 30, .. } if *l == lost)));
        assert_eq!(area.st.combat.direct, vec![(0, death_message(5, 1, b"Archer", b""))]);
        // Ignore a second lethal hit and enter Dead at animation end.
        area.with_ctx(|ctx| ctx.player_get_hit(1, 0, &damage));
        assert_eq!(area.st.combat.direct.len(), 1);
        assert!(area.with_ctx(|ctx| ctx.player_combat_end_anim(0)));
        assert_eq!(area.st.units[0].mode, pmode::DEAD);
    }
}

/// Replenishment rate 50 schedules the first tick after 51 frames. Each tick adds one up to 60.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn replenish_adds_quantity_until_the_stack_is_full() {
    let mut area = area_with_zombie();
    let javelins = item(shared(), b"jav", WEAPON_GUID, &[(cstat::QUANTITY, 58), (cstat::ITEM_REPLENISH_QUANTITY, 50)]);
    equip(&mut area, javelins, None);
    area.st.frame = 10;
    area.with_ctx(|ctx| ctx.refresh_quantity(WEAPON_GUID, 50));
    let pending = |area: &Area| area.timers.pending_frame(TimerFamily::Item, &WEAPON_GUID, EVENT_STAT_REGEN);
    assert_eq!(pending(&area), 61);
    let run = |area: &mut Area, frame: u32| {
        area.st.frame = frame;
        area.dispatch_timer_families(frame as i32, &[TimerFamily::Item]);
    };
    run(&mut area, 61);
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 59);
    assert_eq!(area.st.combat.direct, vec![(0, update_item_stats(WEAPON_GUID, true, cstat::QUANTITY, 59, 0))]);
    assert_eq!(pending(&area), 61 + 0x7D);
    run(&mut area, 61 + 0x7D);
    run(&mut area, 61 + 2 * 0x7D);
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 60);
    assert_eq!(area.st.combat.events.iter().filter(|e| matches!(e, MissileEvent::Replenish { .. })).count(), 2);
}

// ---- TCP encounters ----

fn logon(class_id: u8, name: &[u8]) -> Vec<u8> {
    let mut out = ClientMessage::JoinGame(c2s::JoinGame {
        token: 0x1234,
        game_id: 1,
        class_id,
        version: 0x0e,
        product_constant: 0xED5DCC50,
        join_constant: 0x91A519B6,
        locale: 0,
        client_name: name.to_vec(),
    })
    .encode();
    out.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    out
}

/// Five Attack commands, 20 frames apart from frame 93.
const ATTACKS: [u32; 5] = [93, 113, 133, 153, 173];

fn encounter(archer_party: u16, observer_party: u16, archer_xp: u32, hp: i16, select: Option<u32>) -> EncounterHost {
    let mut commands: Vec<(u32, Command)> = select.iter().map(|&frame| (frame, Command::SelectSkill { client: 0 })).collect();
    commands.extend(ATTACKS.iter().map(|&frame| (frame, Command::LeftSkillOnUnit { client: 0 })));
    EncounterHost {
        clients: vec![archer_client(archer_party, archer_xp), observer_client(observer_party)],
        players: vec![archer_spec(), observer_spec()],
        spawns: vec![SpawnSpec { guid: ZOMBIE_GUID, x: 106, y: 100, seed: (0x1357_9BDF, 666), room: 1, class: None, creation_level: None }],
        // Armor 95 against rating 95: chance `2 * 1 * 50 / 2 = 50`.
        rules: monster_rules(95, [hp; 3]),
        frames: 200,
        huffman: false,
        commands,
        loot: None,
    }
}

/// Standalone walks use the class movement rows and paths held by the loot system,
/// even when the players carry no items.
fn mobile_encounter(hp: i16) -> EncounterHost {
    let mut config = encounter(1, 1, 0, hp, None);
    config.commands.clear();
    config.loot = Some(crate::monster::encounter::LootConfig {
        data: inventory_moves::loot_data(),
        forced_seed: 0,
        ground: Vec::new(),
        carried: Vec::new(),
    });
    config
}

/// Skill and equipment checks consult the carried inventory whenever the
/// encounter supports movement. Build the combat hands from the same items.
fn equip_mobile_player(area: &mut Area, arms: &[&[u8; 4]]) {
    let loot = area.st.loot.as_mut().expect("mobile encounter");
    for (loc, &code) in [4, 5].into_iter().zip(arms) {
        inventory_moves::carry(loot, code, |item| {
            inventory_moves::equipped(loc)(item);
            if code == b"tax " {
                item.set(cstat::QUANTITY, 40);
            }
        });
    }
    inventory_moves::install_arms(area);
    crate::item::stats::sync_player(&mut area.st, 0, 0);
}

/// The zombie moves away from its starting cell, the player follows, and a
/// subsequent swing resolves in melee range.
fn followed_knockback(report: &EncounterReport, zombie: UnitId) -> bool {
    let Some(pushed) = report.summon_tracks.iter().find_map(|&(frame, guid, (x, _))| {
        (guid == ZOMBIE_GUID && x > 102).then_some(frame)
    }) else { return false };
    let Some(moved) = report.tracks.iter().find_map(|&(frame, client, (x, _), _)| {
        (frame > pushed && client == 0 && x > 100).then_some(frame)
    }) else { return false };
    report.events.iter().any(|e| matches!(e, Event::Hit { frame, attacker: 0, victim, .. } if *victim == zombie && *frame > moved))
}

/// Serve an encounter with `setup`, the archer's script (an optional 0x3C, then the 0x06s) and
/// the observer's logon; both read to EOF.
fn serve_two(config: EncounterHost, select: Option<u16>, setup: impl FnOnce(&mut Area) + Send + 'static) -> (Vec<u8>, Vec<u8>, EncounterReport) {
    let mut archer_script = logon(0, b"Archer");
    if let Some(skill_id) = select {
        // Select skill with hand bit 0x8000 for left and no item ID.
        archer_script.push(0x3C);
        archer_script.extend(skill_id.to_le_bytes());
        archer_script.extend(0x8000u16.to_le_bytes());
        archer_script.extend(u32::MAX.to_le_bytes());
    }
    for _ in ATTACKS {
        archer_script.push(0x06);
        archer_script.extend(1u32.to_le_bytes());
        archer_script.extend(ZOMBIE_GUID.to_le_bytes());
    }
    serve_script(config, archer_script, setup)
}

/// Serve an encounter with `setup`, the archer's `script` and the idle observer's logon.
fn serve_script(config: EncounterHost, archer_script: Vec<u8>, setup: impl FnOnce(&mut Area) + Send + 'static) -> (Vec<u8>, Vec<u8>, EncounterReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || serve_encounter_with(&listener, &config, setup));
    let read = |script: Vec<u8>| {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
        wire.write_all(&script).unwrap();
        thread::spawn(move || {
            let mut received = Vec::new();
            wire.read_to_end(&mut received).unwrap();
            received
        })
    };
    let archer = read(archer_script);
    let observer = read(logon(4, b"Observer"));
    let report = server.join().unwrap().unwrap();
    (archer.join().unwrap(), observer.join().unwrap(), report)
}

#[path = "pierce_tests.rs"]
mod pierce_tests;
#[path = "sunder_tests.rs"]
mod sunder_tests;
#[path = "gameplay_parity_tests.rs"]
mod gameplay_parity_tests;
#[path = "colossal_jewel_tests.rs"]
mod colossal_jewels;
#[path = "ranged_timing_tests.rs"]
mod ranged_timing;
#[path = "melee_timing_tests.rs"]
mod melee_timing;

/// The bow setup: short bow (grid 4) and a quiver of 50 arrows (grid 5); the area split into
/// two rooms at x = 103 so every arrow crosses into the second room.
fn bow_setup(area: &mut Area) {
    area.st.rules.class.flags2 |= 1 << crate::monster::tables::flag::IS_ATT;
    let i = shared();
    let bow = item(i, b"sbw", WEAPON_GUID, &[]);
    let quiver = item(i, b"aqv", QUIVER_GUID, &[(cstat::QUANTITY, 50)]);
    equip(area, bow, Some(quiver));
    split_rooms(area, 103);
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
}

fn packets(stream: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(&stream[..2], &[0xAF, 0x00], "raw handshake");
    split_packets(&stream[2..])
}

fn split_packets(mut rest: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else {
            panic!("unsplittable server packet {:02x?}", &rest[..rest.len().min(16)])
        };
        out.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    out
}

fn zombie_packets(all: &[Vec<u8>]) -> Vec<MonsterPacket> {
    all.iter()
        .filter(|packet| matches!(packet[0], 0x67..=0x6D | 0xAB | 0xAC))
        .filter_map(|packet| {
            let (decoded, _) = monsters::decode(packet).unwrap().unwrap();
            (decoded.unit_id().0 == ZOMBIE_GUID && decoded.is_monster()).then_some(decoded)
        })
        .collect()
}

/// 0x95 life, mana and stamina: three 15-bit fields after the opcode, LSB first.
fn vitals(all: &[Vec<u8>]) -> Vec<(u32, u32, u32)> {
    all.iter()
        .filter(|p| p[0] == 0x95)
        .map(|p| {
            let bits = u64::from_le_bytes(p[1..9].try_into().unwrap());
            ((bits & 0x7FFF) as u32, (bits >> 15 & 0x7FFF) as u32, (bits >> 30 & 0x7FFF) as u32)
        })
        .collect()
}

fn in_order(all: &[Vec<u8>], sequence: &[&[u8]]) {
    let mut from = position(all, sequence[0]);
    for packet in &sequence[1..] {
        let Some(next) = all[from + 1..].iter().position(|p| p == packet) else {
            panic!("{packet:02x?} not after index {from}\n{all:02x?}")
        };
        from += 1 + next;
    }
}

fn position(all: &[Vec<u8>], packet: &[u8]) -> usize {
    all.iter().position(|p| p == packet).unwrap_or_else(|| panic!("{packet:02x?} not on the wire"))
}

fn count(all: &[Vec<u8>], packet: &[u8]) -> usize {
    all.iter().filter(|p| p.as_slice() == packet).count()
}

/// The 0x3E item stat updates on a stream (one item updates per encounter).
fn quantities(all: &[Vec<u8>]) -> Vec<Vec<u8>> {
    all.iter().filter(|p| p[0] == 0x3E).cloned().collect()
}

fn quantity_updates(guid: u32, values: &[u32]) -> Vec<Vec<u8>> {
    values
        .iter()
        .map(|&q| {
            let packet = update_item_stats(guid, true, cstat::QUANTITY, q, 0);
            packet[..usize::from(packet[1])].to_vec()
        })
        .collect()
}

fn hits(report: &EncounterReport) -> Vec<(u16, i32)> {
    report
        .events
        .iter()
        .filter_map(|e| match *e {
            Event::Hit { attacker: 0, result, damage, .. } => Some((result, damage)),
            _ => None,
        })
        .collect()
}

/// Each arrow consumes one game draw for its seed. The archer rolls critical strike on launch and
/// hit chance on contact. Only rolls 30 and 15 land. Damage of 636 and 1021 against 1536 life kills
/// the zombie on arrow five.
const LANDED: [bool; 5] = [true, false, false, false, true];
const DAMAGE: [i32; 2] = [636, 1021];

/// Five bow attacks launch at +7 and end at +15. Each arrow crosses rooms on step three and
/// contacts the zombie on step four. Both clients see leech. The kill awards 33 experience and
/// raises the archer to level 2.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn archer_kills_an_idle_zombie_with_arrows_and_levels_up() {
    let (archer_stream, observer_stream, report) = serve_two(encounter(0xFFFF, 0xFFFF, 467, 4, None), None, bow_setup);
    let archer = packets(&archer_stream);
    let observer = packets(&observer_stream);
    let log = format!("{:#?}\n{:#?}", report.missiles, report.events);

    let mut expected = Vec::new();
    for (k, &start) in ATTACKS.iter().enumerate() {
        let guid = k as u32 + 1;
        expected.push(MissileEvent::Launch { frame: start + 7, guid, owner: 0, missile: 0, quantity: 49 - k as i32, aim: (106, 100) });
        expected.push(MissileEvent::Room { frame: start + 10, guid, room: 1 });
        expected.push(MissileEvent::Retire { frame: start + 11, guid, cell: (105, 100), why: Retire::Hit { target: 2, landed: LANDED[k] } });
    }
    assert_eq!(report.missiles, expected, "{log}");
    let hits = hits(&report);
    assert_eq!(hits.iter().map(|h| h.1).collect::<Vec<_>>(), DAMAGE.to_vec(), "{log}");
    assert!(report.events.iter().any(|e| matches!(e, Event::Kill { victim: 2, killer: 0, frame: 184 })), "{log}");
    assert!(report.events.contains(&Event::Experience { frame: 184, unit: 0, gain: 33, total: 500, level_up: Some(2) }), "{log}");
    assert_eq!(report.final_experience, vec![500, 0]);
    assert_eq!(report.monsters[0].1, crate::monster::ai::mode::DEAD);

    // Owner: one 0x3E per launch (49..45) for the quiver.
    assert_eq!(quantities(&archer), quantity_updates(QUIVER_GUID, &[49, 48, 47, 46, 45]));
    assert!(observer.iter().all(|p| p[0] != 0x3E), "the quantity update is the owner's");
    // Observer: the 0x4C cast per attack (skill 0, level 1, monster 0x20); never to the owner.
    let cast = [0x4C, 0, 1, 0, 0, 0, 0, 0, 1, 1, 0x20, 0, 0, 0, 0, 0];
    assert_eq!(count(&observer, &cast), 5, "{observer:02x?}");
    assert!(archer.iter().all(|p| p[0] != 0x4C));
    // The leech overlay of the two landed hits, to both clients.
    let overlay = [0x11, 0, 1, 0, 0, 0, 0x97, 0];
    assert_eq!((count(&archer, &overlay), count(&observer, &overlay)), (2, 2));

    for stream in [&archer, &observer] {
        let zombie = zombie_packets(stream);
        let death = zombie.iter().position(|p| matches!(p, MonsterPacket::Action { action: 8, .. })).expect("Death");
        let dead = zombie.iter().position(|p| matches!(p, MonsterPacket::Action { action: 9, .. })).expect("Dead");
        assert!(death < dead);
    }

    // The owner receives the new level and party record, equipment refresh, sound 2 and attribute
    // updates.
    let roster = [0x75, 1, 0, 0, 0, 0xFF, 0xFF, 2, 0, 0, 0, 1, 0];
    let sequence: Vec<&[u8]> = vec![
        &roster,
        &[0x47, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
        &[0x48, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
        &[0x2C, 0, 1, 0, 0, 0, 2, 0],
        &[0x1D, 0x0C, 2],
        &[0x1D, 0x04, 5],
        &[0x1D, 0x05, 1],
        &[0x1E, 0x07, 0x00, 0x06],
        &[0x1E, 0x09, 0x80, 0x07],
        &[0x1E, 0x0B, 0x00, 0x06],
    ];
    in_order(&archer, &sequence);
    assert!(vitals(&archer).contains(&(6, 7, 6)), "{:?}", vitals(&archer));
    assert!(archer.iter().any(|p| p == &[0x1A, 33]));
    // The observer: the roster entry (no list entry: flags 0, not partied), the archer's item
    // refresh and the others' level update 0x20; no sound.
    let roster_other = [0x75, 1, 0, 0, 0, 0xFF, 0xFF, 2, 0, 0, 0, 0, 0];
    let other: Vec<&[u8]> = vec![
        &roster_other,
        &[0x47, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
        &[0x48, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
        &[0x20, 1, 0, 0, 0, 0x0C, 2, 0, 0, 0],
    ];
    in_order(&observer, &other);
    assert_eq!(count(&observer, &[0x2C, 0, 1, 0, 0, 0, 2, 0]), 0);
    assert!(observer.iter().all(|p| p[0] != 0x1A));
}

/// Two level-1 party members receive 22 each, newest first. The archer reaches 500 experience. The
/// observer sees relation flags 2 and shared party status.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn party_kill_splits_the_experience_and_levels_the_archer() {
    let (archer_stream, observer_stream, report) = serve_two(encounter(1, 1, 478, 4, None), None, bow_setup);
    let archer = packets(&archer_stream);
    let observer = packets(&observer_stream);
    let log = format!("{:#?}", report.events);
    let gains: Vec<&Event> = report.events.iter().filter(|e| matches!(e, Event::Experience { .. })).collect();
    assert_eq!(
        gains,
        vec![
            &Event::Experience { frame: 184, unit: 1, gain: 22, total: 22, level_up: None },
            &Event::Experience { frame: 184, unit: 0, gain: 22, total: 500, level_up: Some(2) },
        ],
        "{log}"
    );
    assert_eq!(report.final_experience, vec![500, 22]);
    assert!(archer.iter().any(|p| p == &[0x1A, 22]));
    assert!(observer.iter().any(|p| p == &[0x1A, 22]));
    position(&archer, &[0x75, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 1, 0]);
    position(&observer, &[0x75, 1, 0, 0, 0, 1, 0, 2, 0, 2, 0, 1, 0]);
    position(&observer, &[0x20, 1, 0, 0, 0, 0x0C, 2, 0, 0, 0]);
}

/// Both owners start one point short of leveling. The larger award takes the Amazon
/// through two thresholds. The Sorceress gains one level in either case.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn party_kills_refill_both_owners_to_their_new_maxima_only_on_level_gain() {
    // At levels 1 and 3 the party splits pools of 44 and 4140 in a 1:3 ratio.
    for (award, shares, amazon_levels) in [(33, [11, 33], 1), (3072, [1035, 3105], 2)] {
        let mut game = Game { clients: vec![archer_client(1, 499).client, observer_client(1).client], ..Default::default() };
        game.clients[1].class = 1;
        game.clients[1].level = 3;
        game.clients[1].unit.as_mut().unwrap().experience = 3749;
        let bases = [[50, 15, 84], [42, 39, 76]];
        for (client, [life, mana, stamina]) in game.clients.iter_mut().zip(bases) {
            client.room = Some(1);
            let v = client.unit.as_mut().unwrap();
            v.max_life = life << 8;
            v.max_mana = mana << 8;
            v.max_stamina = stamina << 8;
            v.hitpoints = 7 << 8;
            v.mana = if client.class == 0 { 0 } else { 5 << 8 };
            v.stamina = 3 << 8;
        }
        let zombie = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
        let other = SpawnSpec { guid: ZOMBIE_GUID + 1, x: 106, ..zombie };
        let mut area = Area::new(monster_rules(1, [8; 3]), &game, &[archer_spec(), observer_spec()], &[zombie, other]);
        area.st.combat.rules = Some(installed_combat_rules());
        area.sync_players_in(&game);
        let maxima = [stat::MAXHP, cstat::MAXMANA, cstat::MAXSTAMINA];
        let current = [stat::HITPOINTS, cstat::MANA, cstat::STAMINA];
        // Flat bonuses affect refills but must never become part of the owner's base stats.
        let bonuses = [[2, 0, 3], [0, 4, 0]];
        for (unit, bonus) in area.st.units.iter_mut().zip(bonuses) {
            for (id, value) in maxima.into_iter().zip(bonus) {
                unit.item_stats.insert(id << 16, value << 8);
            }
        }
        area.st.units[2].set(stat::EXPERIENCE, award);
        area.with_game_ctx(Some(&mut game), |ctx| ctx.kill_monster(2, 0));
        flush_direct(&mut area.st, &mut game);
        area.sync_players_out(&mut game);
        area.sync_players_in(&game);

        for (i, levels, growth) in [(0usize, amazon_levels, [512, 384, 256]), (1, 1, [256, 512, 256])] {
            let unit = &area.st.units[i];
            let client = &mut game.clients[i];
            let v = client.unit.as_mut().unwrap();
            let level = [1, 3][i] + levels;
            assert_eq!(unit.stat(stat::LASTEXP), shares[i]);
            assert_eq!(v.experience, ([499, 3749][i] + shares[i]) as u32);
            assert_eq!(unit.stat(stat::LEVEL), level);
            assert_eq!(client.level, level as u16);
            let base: [i32; 3] = std::array::from_fn(|j| (bases[i][j] << 8) + levels * growth[j]);
            let full: [i32; 3] = std::array::from_fn(|j| base[j] + (bonuses[i][j] << 8));
            assert_eq!(maxima.map(|id| unit.base_stats()[&id]), base);
            assert_eq!(maxima.map(|id| unit.stat(id)), full);
            assert_eq!(current.map(|id| unit.stat(id)), full);
            assert_eq!([v.max_life, v.max_mana, v.max_stamina], full);
            assert_eq!([v.hitpoints, v.mana, v.stamina], full);
            let changed = std::mem::take(&mut client.changed_stats);
            assert_eq!(changed, [
                (4, (5 * levels) as u32), (5, levels as u32), (7, base[0] as u32),
                (9, base[1] as u32), (11, base[2] as u32), (12, level as u32),
            ]);
            v.hitpoints -= 256;
            v.mana -= 512;
            v.stamina -= 768;
        }

        // Reverse the killer. Neither share reaches the next threshold.
        let before = [0usize, 1].map(|i| game.clients[i].unit.unwrap());
        area.sync_players_in(&game);
        area.with_game_ctx(Some(&mut game), |ctx| ctx.kill_monster(3, 1));
        flush_direct(&mut area.st, &mut game);
        area.sync_players_out(&mut game);
        for (client, old) in game.clients.iter().zip(before) {
            let v = client.unit.unwrap();
            assert!(v.experience > old.experience);
            assert!(client.changed_stats.is_empty());
            assert_eq!([v.max_life, v.max_mana, v.max_stamina], [old.max_life, old.max_mana, old.max_stamina]);
            assert_eq!([v.hitpoints, v.mana, v.stamina], [old.hitpoints, old.mana, old.stamina]);
        }
    }
}

/// A party member on another level receives nothing. The archer gets all 33 experience and reaches
/// level 2.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn party_member_in_another_level_gets_no_kill_experience() {
    use crate::monster::live::ai_view::LiveRoom;
    let mut config = encounter(1, 1, 478, 4, None);
    config.clients[1].room = 2;
    config.clients[1].adjacent_rooms = vec![2];
    let setup = |area: &mut Area| {
        bow_setup(area);
        let room = |rect: [i32; 4], level: i32, id: u32| LiveRoom { rect, near: vec![id], seed: Seed::from_words(id, 0), town: false, los_draw: false, level, populated: true };
        area.set_rooms([(1, room([80, 80, 23, 40], 2, 1)), (2, room([103, 80, 30, 40], 3, 2))]);
    };
    let (_archer, _observer, report) = serve_two(config, None, setup);
    let log = format!("{:#?}", report.events);
    let gains: Vec<&Event> = report.events.iter().filter(|e| matches!(e, Event::Experience { .. })).collect();
    assert_eq!(gains, vec![&Event::Experience { frame: 184, unit: 0, gain: 33, total: 511, level_up: Some(2) }], "{log}");
    assert_eq!(report.final_experience, vec![511, 0]);
}

/// The javelin marker fires at +9. The first throw deals 4762 damage and schedules replenishment at
/// frame 153. The emptied magic stack breaks but stays equipped and refills before throw four.
/// The fifth command fails the ammunition check at startup, before the marker can spend a javelin.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn archer_throws_javelins_and_the_stack_replenishes() {
    let setup = |area: &mut Area| {
        let mut javelins = item(shared(), b"jav", WEAPON_GUID, &[(cstat::QUANTITY, 3), (cstat::ITEM_REPLENISH_QUANTITY, 50)]);
        javelins.quality = 4;
        equip(area, javelins, None);
    };
    let (archer_stream, observer_stream, report) = serve_two(encounter(0xFFFF, 0xFFFF, 0, 200, Some(90)), Some(2), setup);
    let archer = packets(&archer_stream);
    let observer = packets(&observer_stream);
    let log = format!("{:#?}\n{:#?}", report.missiles, report.events);
    let landed = [true, false, false, false];
    let mut expected = Vec::new();
    for (k, &start) in ATTACKS[..4].iter().enumerate() {
        let guid = k as u32 + 1;
        if k == 3 {
            expected.push(MissileEvent::Replenish { frame: 153, item: WEAPON_GUID, quantity: 1 });
        }
        let quantity = [2, 1, 0, 0][k];
        expected.push(MissileEvent::Launch { frame: start + 9, guid, owner: 0, missile: 1, quantity, aim: (106, 100) });
        expected.push(MissileEvent::Retire { frame: start + 13, guid, cell: (105, 100), why: Retire::Hit { target: 2, landed: landed[k] } });
    }
    assert_eq!(report.missiles, expected, "{log}");
    assert_eq!(hits(&report).iter().map(|h| h.1).collect::<Vec<_>>(), vec![4762], "{log}");
    let fifth_modes: Vec<_> = report.events.iter().filter_map(|e| match *e {
        Event::Mode { frame, unit: 0, mode } if frame == ATTACKS[4] => Some(mode),
        _ => None,
    }).collect();
    assert_eq!(fifth_modes, [pmode::THROW, pmode::NEUTRAL], "{log}");
    let mut want = quantity_updates(WEAPON_GUID, &[2, 1, 0, 1, 0]);
    let broken = update_item_stats(WEAPON_GUID, true, cstat::DURABILITY, 0, 0);
    want.insert(3, broken[..usize::from(broken[1])].to_vec());
    assert_eq!(quantities(&archer), want);
    assert_eq!(count(&observer, &cast_packet(skill::THROW as u16, 1)), 4, "{observer:02x?}");
    assert!(unported(&report).contains(&"cannot refresh equipment stats and set bonuses without a carried item"), "{log}");
    assert!(report.reloads.is_empty(), "{:?}", report.reloads);
}

fn unported(report: &EncounterReport) -> Vec<&'static str> {
    report.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect()
}

/// Count allowed casts and check that all refusals use shared delay code 8. Repeated inputs can
/// arrive while a delayed skill is cooling down.
fn delay_gated(report: &EncounterReport, skill: i32) -> (usize, bool) {
    let codes: Vec<i32> = report
        .druid
        .iter()
        .filter_map(|e| match *e {
            super::skill_druid::DruidEvent::CanUse { unit: 0, skill: s, code, .. } if s == skill => Some(code),
            _ => None,
        })
        .collect();
    (codes.iter().filter(|&&c| c == 0).count(), codes.iter().all(|&c| c == 0 || c == 8))
}

fn launches(report: &EncounterReport) -> Vec<(u32, usize, (i32, i32))> {
    report
        .missiles
        .iter()
        .filter_map(|e| match *e {
            MissileEvent::Launch { frame, owner: 0, missile, aim, .. } => Some((frame, missile, aim)),
            _ => None,
        })
        .collect()
}

/// The observer's 0x4C identifies player 1, the skill and level, and the zombie target.
fn cast_packet(skill_id: u16, level: u8) -> Vec<u8> {
    let [lo, hi] = skill_id.to_le_bytes();
    vec![0x4C, 0, 1, 0, 0, 0, lo, hi, level, 1, 0x20, 0, 0, 0, 0, 0]
}

// Amazon skills, passives, reload and death.

/// Passive values scale by `level * 110 / (level + 6)` percent of the parameter span, capped at the
/// upper bound. Critical Strike rises from 16 to 42 at level five. Reapplying unchanged levels
/// leaves the other stats intact.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn passive_skills_follow_the_diminishing_calc() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.skill_levels.insert(0, [(9, 1), (13, 1), (18, 1), (29, 1), (33, 1)].into());
    let values = |area: &Area| [337, 338, 339, 340, 166].map(|id| area.st.units[0].stat(id));
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    assert_eq!(values(&area), [16, 18, 24, 18, 23]);
    area.st.combat.skill_levels.get_mut(&0).unwrap().insert(9, 5);
    skill_cast::apply_passive_skills(&mut area.st, 0);
    assert_eq!(values(&area), [42, 18, 24, 18, 23]);
    skill_cast::apply_passive_skills(&mut area.st, 0);
    assert_eq!(values(&area), [42, 18, 24, 18, 23]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn learned_critical_strike_doubles_arrow_damage_below_42_percent() {
    let mut area = area_with_zombie();
    bow_setup(&mut area);
    area.st.combat.skill_levels.insert(0, [(9, 5)].into());
    assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
    let archer = &mut area.st.units[0];
    assert_eq!(archer.stat(cstat::PASSIVE_CRITICAL_STRIKE), 42);
    // The short bow adds 25 from dexterity. Combat and item bonuses bring the total to 50.
    archer.set_combat(cstat::DAMAGEPERCENT, 15);
    archer.item_stats.insert(cstat::DAMAGEPERCENT << 16, 10);
    let args = skill_sor::missile_args(missile::ARROW as i32, skill::ATTACK, 1, None, (102, 100));
    for (roll, critical, physical) in [(41, 1, 6 << 8), (42, 0, 3 << 8)] {
        area.st.units[0].seed = Seed::from_words(0, roll);
        let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
        assert_eq!(area.st.units[0].seed, Seed::from_words(roll, 0));
        let mut flight = area.st.combat.flights[&guid].clone();
        assert_eq!(flight.stat(cstat::DEADLYSTRIKE), critical);
        assert_eq!(flight.stat(cstat::DAMAGEPERCENT), 50);
        // Roll two damage on both arrows before the percentage and critical multiplier.
        flight.seed = Seed::from_words(0, 1 << 8);
        let hit = area.with_ctx(|ctx| ctx.missile_set_damage(&mut flight, None));
        assert_eq!(hit.phys, physical);
        assert_eq!(hit.result_flags & 0x2000 != 0, critical != 0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn learned_fire_mastery_applies_once_to_meteor_and_meteorfire() {
    for (mastery, impact, fire) in [(0, (80 << 8, 100 << 8), (120, 200)), (30, (104 << 8, 130 << 8), (156, 260))] {
        let mut area = area_with_zombie();
        area.st.units[0].class = 1;
        area.st.combat.rules = Some(shared().rules.clone());
        let learned = area.st.combat.skill_levels.entry(0).or_default();
        learned.insert(56, 1);
        if mastery != 0 {
            learned.insert(61, 1);
        }
        assert!(skill_cast::apply_passive_skills(&mut area.st, 0).is_empty());
        assert_eq!(area.st.units[0].stat(cstat::PASSIVE_FIRE_MASTERY), mastery);
        let bounds = |flight: &Flight| (flight.stat(cstat::FIREMINDAM), flight.stat(cstat::FIREMAXDAM));
        let launch = |area: &mut Area, id| {
            let args = skill_sor::missile_args(id, 56, 1, None, (102, 100));
            area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap()
        };
        let center = launch(&mut area, 101);
        assert_eq!(bounds(&area.st.combat.flights[&center]), impact);
        // The child carries Meteor's skill ID but uses its own 15..25 bounds shifted by three.
        area.st.combat.source_missile = Some(center);
        let child = launch(&mut area, 240);
        assert_eq!(bounds(&area.st.combat.flights[&child]), fire);
    }
}

/// Dodge and Avoid start Skill1 against the attacker. Evade only plays a configured sound.
/// Knockback halves distance five and adds one cell, moving the archer from (100, 100) to (97, 100)
/// before returning to idle.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hit_reactions_dodge_evade_and_knock_back() {
    let fresh = || {
        let mut area = area_with_zombie();
        area.st.combat.rules = Some(shared().rules.clone());
        area.st.combat.skill_levels.insert(0, [(13, 1), (18, 1), (29, 1)].into());
        skill_cast::apply_passive_skills(&mut area.st, 0);
        let zombie = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ZOMBIE_GUID).unwrap() as UnitId;
        (area, zombie)
    };
    let hit = |area: &mut Area, zombie: UnitId, flags: u16| {
        let damage = Damage { result_flags: flags, ..Damage::default() };
        area.with_ctx(|ctx| ctx.player_get_hit(zombie, 0, &damage));
    };
    for (flags, skill_id) in [(0x80, 13), (0x100, 18)] {
        let (mut area, zombie) = fresh();
        hit(&mut area, zombie, flags);
        let u = &area.st.units[0];
        assert_eq!((u.mode, u.target), (pmode::SKILL1, Some(zombie)), "flags {flags:#x}");
        assert_eq!(area.st.combat.current_skill.get(&0), Some(&skill_id), "flags {flags:#x}");
        assert!(area.st.combat.cast_to_owner.contains(&0));
    }

    let (mut area, zombie) = fresh();
    assert!(shared().rules.skills[29].stsound > 0);
    hit(&mut area, zombie, 0x200);
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    assert_eq!(area.st.combat.visits[&0].sound, Some(EVADE_EVENT_SOUND));

    let (mut area, zombie) = fresh();
    assert_eq!((area.st.units[0].pos, area.st.units[zombie as usize].pos), ((100, 100), (102, 100)));
    hit(&mut area, zombie, 8);
    assert_eq!(area.st.units[0].mode, pmode::KNOCKBACK);
    let mut cells = vec![area.st.units[0].pos];
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    let mut arrivals = Vec::new();
    for _ in 0..50 {
        if area.st.units[0].mode != pmode::KNOCKBACK {
            break;
        }
        area.st.frame += 1;
        area.move_units(&mut game, &mut arrivals);
        cells.push(area.st.units[0].pos);
    }
    assert!(arrivals.is_empty());
    assert_eq!(area.st.units[0].pos, (97, 100), "{cells:?}");
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL, "{cells:?}");
    assert!(cells.windows(2).all(|w| w[1].0 <= w[0].0 && w[1].1 == 100), "{cells:?}");
}

#[test]
fn knockback_keeps_the_walk_origin_and_restores_its_speed_on_the_next_move() {
    let game = Game { clients: vec![placed_archer()], ..Default::default() };
    let spawn = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, seed: (1, 2), room: 1, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[spawn]);
    let mut walk = DynamicPath::new_player(100, 100, area.map().room_at(100, 100), 2);
    walk.fixed[0] -= 0x4000;
    walk.set_velocities(0x600);
    area.mirror_player_path(0, &walk);

    area.with_ctx(|ctx| ctx.player_knockback(0, 1));
    let start = area.take_player_combat_path(0).unwrap();
    assert_eq!((start.fixed, start.target), (walk.fixed, [97, 100]));
    assert_eq!((start.velocity, start.velocity_xy), (0x1000, [-0x6000, 0]));
    for step in 1..=3 {
        area.with_ctx(|ctx| assert!(ctx.player_knockback_step(0).is_none()));
        if step < 3 {
            let path = area.take_player_combat_path(0).unwrap();
            assert_eq!(path.fixed, [walk.fixed[0] - step * 0x10000, walk.fixed[1]]);
            assert_eq!(path.velocity_xy, [-0x10000, 0]);
        }
    }

    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    let mut stopped = area.take_player_combat_path(0).unwrap();
    assert!(area.take_player_combat_path(0).is_none());
    assert_eq!((stopped.subtile(), stopped.points, stopped.path_type), ([97, 100], 0, 8));
    assert_eq!((stopped.velocity, stopped.velocity_xy), (0x1000, [0, 0]));
    stopped.restore_velocity_and_path_type();
    assert_eq!((stopped.path_type, stopped.velocity), (7, walk.velocity));
}

/// Concentration allows cancellation when the roll reaches the threshold. Seed (0, 50) cancels at
/// 50 and preserves the attack at 51.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn concentration_rolls_against_the_cancel() {
    const CONCENTRATION: i32 = 113;
    let (mut area, _) = summon_tests::class_area(3, &[(CONCENTRATION, 1)], 8, &[]);
    area.with_ctx(|ctx| ctx.pal_do(0, CONCENTRATION, 1));
    let index = area.st.units[0].states.by_state(STATE_CONCENTRATION).expect("Concentration aura");
    // A separate bonus must not raise the aura's cancellation threshold.
    area.st.units[0].set(cstat::SKILL_CONCENTRATION, 100);
    let attack = |area: &mut Area, pct: i32, mode: u32| {
        area.st.units[0].seed = Seed::from_words(0, 50);
        area.st.units[0].states.lists[index].set_stat(cstat::SKILL_CONCENTRATION, pct, 0);
        area.st.units[0].mode = mode;
        area.st.combat.current_skill.insert(0, skill::ATTACK);
        let cancelled = area.with_ctx(|ctx| ctx.move_to_location(0, pmode::GETHIT));
        (cancelled, area.st.units[0].seed.clone())
    };
    let drawn = {
        let mut s = Seed::from_words(0, 50);
        assert_eq!(s.draw() % 100, 50);
        s
    };
    assert_eq!(attack(&mut area, 50, pmode::ATTACK1), (true, drawn.clone()));
    assert_eq!(area.st.units[0].mode, pmode::GETHIT);
    assert_eq!(attack(&mut area, 51, pmode::ATTACK1), (false, drawn.clone()));
    assert_eq!(area.st.units[0].mode, pmode::ATTACK1);
    assert!(attack(&mut area, 51, pmode::NEUTRAL).0);

    // Concentrate prevents interruption even on a passing roll, but the aura still rolls.
    area.with_ctx(|ctx| ctx.set_state(0, STATE_CONCENTRATE, true));
    assert_eq!(attack(&mut area, 50, pmode::ATTACK1), (false, drawn));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn concentrate_prevents_melee_cancellation_without_an_aura_roll() {
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    area.st.combat.current_skill.insert(0, skill::ATTACK);
    area.st.units[0].mode = pmode::ATTACK1;
    let seed = area.st.units[0].seed.clone();
    area.with_ctx(|ctx| {
        ctx.set_state(0, item_events::STATE_OPENWOUNDS, true);
        ctx.set_state(0, 91, true); // Red
        assert!(ctx.try_cancel(0, pmode::GETHIT));
        assert_eq!(ctx.u(0).seed, seed);
        ctx.set_state(0, 15, true); // Concentrate
        assert!(!ctx.try_cancel(0, pmode::GETHIT));
        assert_eq!(ctx.u(0).seed, seed);
    });
}

/// Check grids 4 then 5. Replace an empty quiver with the first matching spare. Throwable holders
/// stay at zero, magic javelins break and normal javelins without a spare trigger re-equipping.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn depleted_stacks_reload_or_break() {
    let i = shared();
    let (bowq, jav) = (profile(i, b"aqv"), profile(i, b"jav"));
    assert_eq!((bowq.reload, bowq.reequip), (true, false));
    assert_eq!((jav.reload, jav.reequip), (true, true));
    let unported_of = |area: &Area| -> Vec<&'static str> {
        area.st.events.iter().filter_map(|e| if let Event::Unported { what, .. } = e { Some(*what) } else { None }).collect()
    };

    // Bow: the empty quiver is replaced by the spare (guid 0x12).
    let mut area = area_with_zombie();
    equip(&mut area, item(i, b"sbw", WEAPON_GUID, &[]), Some(item(i, b"aqv", QUIVER_GUID, &[(cstat::QUANTITY, 1)])));
    area.st.combat.arms.get_mut(&0).unwrap().reserve.push(item(i, b"aqv", 0x12, &[(cstat::QUANTITY, 50)]));
    area.st.frame = 30;
    assert_eq!(area.with_ctx(|ctx| ctx.bow_decrease_quantity(0, true)), 1);
    assert_eq!(area.st.combat.reloads, vec![skill_cast::Reload { frame: 30, unit: 0, removed: QUIVER_GUID, equipped: Some(0x12), reequipped: None }]);
    let arms = &area.st.combat.arms[&0];
    assert_eq!((arms.weapon.as_ref().unwrap().guid, arms.other.as_ref().unwrap().guid), (WEAPON_GUID, 0x12));
    assert!(arms.reserve.is_empty());

    // The item_throwable holder: quantity 0, kept.
    let mut area = area_with_zombie();
    equip(&mut area, item(i, b"jav", WEAPON_GUID, &[(cstat::QUANTITY, 0), (cstat::ITEM_THROWABLE, 1)]), None);
    area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
    assert!(area.st.combat.reloads.is_empty());
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().unwrap().stat(cstat::QUANTITY), 0);

    // This arms-only fixture has no carried inventory to refresh when the magic stack breaks.
    let mut area = area_with_zombie();
    let mut magic = item(i, b"jav", WEAPON_GUID, &[(cstat::QUANTITY, 0)]);
    magic.quality = 4;
    equip(&mut area, magic, None);
    area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
    assert!(area.st.combat.reloads.is_empty());
    let weapon = area.st.combat.arms[&0].weapon.as_ref().unwrap();
    assert!(weapon.broken);
    assert_eq!(weapon.stat(cstat::DURABILITY), 0);
    assert_eq!(area.st.combat.broken.iter().map(|b| (b.1, b.2)).collect::<Vec<_>>(), vec![(0, WEAPON_GUID)]);
    assert!(unported_of(&area).contains(&"cannot refresh equipment stats and set bonuses without a carried item"));

    // Remove normal javelins without a spare and re-equip the remembered melee weapon.
    let mut area = area_with_zombie();
    equip(&mut area, item(i, b"jav", WEAPON_GUID, &[(cstat::QUANTITY, 0)]), None);
    let sword = item(i, b"ssd", 0x33, &[]);
    let arms = area.st.combat.arms.get_mut(&0).unwrap();
    arms.reserve.push(sword);
    arms.reequip_weapon = Some(0x33);
    area.with_ctx(|ctx| ctx.check_weapon_quantity(0));
    assert_eq!(area.st.combat.reloads, vec![skill_cast::Reload { frame: 0, unit: 0, removed: WEAPON_GUID, equipped: None, reequipped: Some(0x33) }]);
    assert_eq!(area.st.combat.arms[&0].weapon.as_ref().map(|w| w.guid), Some(0x33));
    assert!(area.st.combat.arms[&0].reequip_weapon.is_none());
    assert!(unported_of(&area).is_empty(), "unexpected unported: {:?}", unported_of(&area));
}

/// Corpses retain 75 percent of lost experience. Above 0x100000 divide by 100 first. Also check
/// town selection at act boundaries.
#[test]
fn corpse_experience_and_town_levels_follow_the_source() {
    use death_tail::{act_of_level, corpse_experience, town_level};
    assert_eq!(corpse_experience(112), 84);
    assert_eq!(corpse_experience(0x10_0000), 0x10_0000 * 75 / 100);
    assert_eq!(corpse_experience(0x20_0000), 20971 * 75);
    assert_eq!((0..5).map(town_level).collect::<Vec<_>>(), vec![1, 40, 75, 103, 109]);
    let acts: Vec<i32> = [1, 39, 40, 74, 75, 102, 103, 108, 109, 132].into_iter().map(act_of_level).collect();
    assert_eq!(acts, vec![0, 0, 1, 1, 2, 2, 3, 3, 4, 4]);
}

/// Scale short directions by four below squared length 4 or two below 16. For a perpendicular,
/// halve until squared length is at most 3 and rotate to (dy, -dx).
#[test]
fn direction_normalizers_follow_the_source() {
    for ((x, y), want) in [((6, 0), (6, 0)), ((1, 0), (4, 0)), ((1, 1), (4, 4)), ((2, 1), (4, 2)), ((0, 0), (0, 0))] {
        let (mut dx, mut dy) = (x, y);
        skill_cast::normalize_direction_min(&mut dx, &mut dy);
        assert_eq!((dx, dy), want, "min {x},{y}");
    }
    for ((x, y), want) in [((6, 0), (0, -1)), ((4, 4), (1, -1)), ((0, -8), (-1, 0)), ((1, 1), (1, -1))] {
        let (mut dx, mut dy) = (x, y);
        skill_cast::normalize_direction_perp(&mut dx, &mut dy);
        assert_eq!((dx, dy), want, "perp {x},{y}");
    }
}

/// The element determines the damage field, hit class and duration.
#[test]
fn append_damage_routes_by_element() {
    let mut seed = Seed::from_words(0, 50);
    let mut damage = Damage::default();
    skill_cast::append_damage(&mut damage, &mut seed, 1, 300, 0);
    skill_cast::append_damage(&mut damage, &mut seed, 4, 200, 75);
    skill_cast::append_damage(&mut damage, &mut seed, 5, 100, 50);
    assert_eq!((damage.fire, damage.cold, damage.cold_len, damage.pois, damage.pois_len, damage.hit_class), (300, 200, 75, 100, 50, 0x50));
    assert_eq!(seed, Seed::from_words(0, 50), "no draw outside the random element");
    let mut damage = Damage::default();
    skill_cast::append_damage(&mut damage, &mut seed, 0, 64, 0);
    assert_eq!(damage.phys, 64);
}

/// Mana costs `(lvlmana * max(lvl - 1, 0) + mana) << manashift` from the installed rows:
/// Magic Arrow 12 << 5 = 384 (lvlmana -1: 320 at level 3), Fire Arrow 24 << 5 = 768, Cold Arrow
/// 28 << 5 = 896, Multiple Shot 4 << 8 = 1024 and (4 + 4) << 8 = 2048 at level 5, Exploding
/// Arrow 10 << 7 = 1280, Power Strike 8 << 6 = 512, Poison Javelin 16 << 6 = 1024, Jab 512.
/// Multiple Shot's `calc1` is `min(24, ln12)` (param 2 + 1 per level): 2 arrows at level 1, 6 at
/// level 5, 24 at level 30; `calc3` (the center count) is 2.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_costs_and_spreads_follow_the_rows() {
    let rows = &shared().rules.skills;
    let cost = |id: usize, level: i32| skills::mana_cost(&rows[id], level);
    let got: Vec<i32> = [(6, 1), (6, 3), (7, 1), (11, 1), (12, 1), (12, 5), (16, 1), (14, 1), (15, 1), (10, 1)].iter().map(|&(id, l)| cost(id, l)).collect();
    assert_eq!(got, vec![384, 320, 768, 896, 1024, 2048, 1280, 512, 1024, 512]);
    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    let row = rows[12];
    let spread: Vec<i32> = [1, 5, 30].iter().map(|&l| area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[0], 12, l))).collect();
    assert_eq!(spread, vec![2, 6, 24]);
    assert_eq!(area.with_ctx(|ctx| ctx.skill_calc_value(0, row.calc[2], 12, 5)), 2);
}

/// Fire Arrow pays 768 at start. Magic Arrow pays 384 when its missile launches. Insufficient
/// starting mana returns the player to idle.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skill_mana_is_paid_at_the_start_or_the_do() {
    let mut area = area_with_zombie();
    bow_setup(&mut area);
    area.st.combat.skill_levels.insert(0, [(6, 1), (7, 1)].into());
    let start = |area: &mut Area, skill_id: i32, mana: i32| {
        area.st.units[0].set(cstat::MANA, mana);
        let arms = area.st.combat.arms[&0].clone();
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), skill_id, &arms));
        (area.st.units[0].mode, area.st.units[0].stat(cstat::MANA))
    };
    assert_eq!(start(&mut area, 7, 2000), (pmode::ATTACK1, 2000 - 768));
    assert_eq!(start(&mut area, 6, 2000), (pmode::ATTACK1, 2000));
    area.with_ctx(|ctx| ctx.spawn_missile_function(0, 6));
    assert_eq!(area.st.units[0].stat(cstat::MANA), 2000 - 384);
    assert!(area.st.combat.events.iter().any(|e| matches!(e, MissileEvent::Launch { missile: 27, quantity: -1, .. })));
    assert_eq!(start(&mut area, 7, 700).0, pmode::NEUTRAL);
}

#[test]
fn player_sync_keeps_passives_off_from_death_until_resurrection() {
    let mut game = Game { clients: vec![placed_archer()], ..Default::default() };
    game.clients[0].class = 1;
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[]);
    let mut skills = vec![SkillRow::default(); 64];
    skills[63] = SkillRow { charclass: 1, passivestate: 72, passivestat: [-1; 14], ..Default::default() };
    area.st.combat.rules = Some(CombatRules { skills: skills.into(), ..Default::default() });
    area.st.combat.skill_levels.insert(0, [(63, 1)].into());
    let mastery = |area: &Area| {
        let states = &area.st.units[0].states;
        (states.get(72), states.by_state(72).is_some())
    };
    area.sync_players_in(&game);
    assert_eq!(mastery(&area), (true, true));
    area.clear_update_data();

    area.st.units[0].set(stat::HITPOINTS, 0);
    area.with_ctx(|ctx| ctx.player_death(0, None));
    area.sync_players_out(&mut game);
    area.sync_players_in(&game);
    assert_eq!(area.st.units[0].mode, pmode::DEATH);
    assert_eq!(mastery(&area), (false, false));
    let player = &area.st.units[0];
    let changes = crate::monster::states::delta_packets(UNIT_PLAYER as u8, player.guid, &player.states, &area.st.rules.states);
    let off = d2_gs::unit_states::StateMessage::Off { unit_type: UNIT_PLAYER as u8, unit_id: player.guid, state: 72 };
    assert!(changes.contains(&off.to_server_message(|_| None).unwrap().encode()));
    area.clear_update_data();

    assert!(area.with_ctx(|ctx| ctx.player_combat_end_anim(0)));
    area.sync_players_out(&mut game);
    area.sync_players_in(&game);
    assert_eq!(area.st.units[0].mode, pmode::DEAD);
    assert_eq!(mastery(&area), (false, false));
    assert!(!area.st.units[0].states.has_changes());

    assert!(area.with_ctx(|ctx| ctx.resurrect(0, 1)));
    assert_eq!(mastery(&area), (true, true));
}

/// Nightmare death transfers 84 of 112 lost experience, equipment and gold to corpse 2. Both
/// clients receive 0x8E. Only a one-byte 0x41 restores vitals and requests town. Repeating it has
/// no effect.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn death_tail_leaves_a_corpse_and_resurrect_returns_to_town() {
    let i = shared();
    let nightmare = ctables::combat_rules(
        &read_installed(CHARSTATS_MEMBER),
        &read_installed(DIFFICULTYLEVELS_MEMBER),
        &read_installed(MISSILES_MEMBER),
        &read_installed(SKILLS_MEMBER),
        &read_installed(SKILLSCODE_MEMBER),
        &read_installed(MISSCODE_MEMBER),
        &i.tables,
        &i.anim,
        1,
    )
    .unwrap();
    let mut area = area_with_zombie();
    bow_setup(&mut area);
    area.st.combat.rules = Some(nightmare);
    area.st.combat.level_id = 2;
    area.st.combat.names.insert(0, b"Archer".to_vec());
    area.st.combat.gold.insert(0, 1000);
    let u = &mut area.st.units[0];
    u.set(stat::LEVEL, 3);
    u.set(stat::EXPERIENCE, 2000);
    // The maxima the host syncs in (archer_client: mana 6, stamina 5).
    u.set(cstat::MAXMANA, 6 << 8);
    u.set(cstat::MAXSTAMINA, 5 << 8);
    let damage = Damage { result_flags: 2, ..Damage::default() };
    area.with_ctx(|ctx| ctx.player_get_hit(1, 0, &damage));
    assert_eq!(area.st.combat.exp_loss[&0], 112);
    let gold = area.st.combat.gold[&0];
    area.st.combat.direct.clear();
    assert!(area.with_ctx(|ctx| ctx.player_combat_end_anim(0)));
    assert_eq!(area.st.units[0].mode, pmode::DEAD);
    assert_eq!(area.st.units[0].stat(stat::HITPOINTS), 0);
    assert_eq!(area.st.combat.corpses.len(), 1);
    let corpse = &area.st.combat.corpses[0];
    assert_eq!((corpse.guid, corpse.owner, corpse.pos, corpse.experience, corpse.gold), (2, 0, (100, 100), 84, gold));
    assert_eq!(corpse.items.iter().map(|e| e.guid).collect::<Vec<_>>(), vec![WEAPON_GUID, QUIVER_GUID]);
    let arms = &area.st.combat.arms[&0];
    assert!(arms.weapon.is_none() && arms.other.is_none());
    assert_eq!((area.st.combat.gold[&0], area.st.combat.exp_loss[&0]), (0, 0));
    let assign = vec![0x8E, 1, 1, 0, 0, 0, 2, 0, 0, 0];
    assert_eq!(crate::egress::writers::corpse_assign(true, 1, 2), assign);
    assert_eq!(area.st.combat.direct, vec![(0, assign)]);
    assert_eq!(area.st.combat.death.saves, vec![0]);

    area.st.combat.direct.clear();
    assert!(!area.with_ctx(|ctx| ctx.resurrect(0, 2)));
    assert_eq!(area.st.units[0].mode, pmode::DEAD);
    assert!(area.with_ctx(|ctx| ctx.resurrect(0, 1)));
    let u = &area.st.units[0];
    assert_eq!((u.stat(stat::HITPOINTS), u.stat(cstat::MANA), u.stat(cstat::STAMINA)), (1024, 1536, 1280));
    assert_eq!(u.mode, pmode::NEUTRAL);
    let attributes: Vec<(usize, Vec<u8>)> = [[0x1E, 6, 0x00, 0x04], [0x1E, 8, 0x00, 0x06], [0x1E, 10, 0x00, 0x05]].iter().map(|p| (0, p.to_vec())).collect();
    assert_eq!(area.st.combat.direct, attributes);
    assert_eq!(area.st.combat.death.town_warps, vec![(0, 1)]);
    assert!(area.with_ctx(|ctx| ctx.resurrect(0, 1)));
    assert_eq!(area.st.combat.death.town_warps.len(), 1);
}

/// One skill encounter: the archer (mana 60 at maximum, `skill_id` at `level`) selects the
/// skill on the left at frame 90 and uses it five times (0x06) on the zombie (life `hp`).
fn cast(skill_id: u16, level: i32, zombie_x: i32, setup: impl FnOnce(&mut Area) + Send + 'static) -> (Vec<Vec<u8>>, Vec<Vec<u8>>, EncounterReport) {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 200, Some(90));
    config.spawns[0].x = zombie_x;
    let unit = config.clients[0].client.unit.as_mut().unwrap();
    unit.mana = 60 << 8;
    unit.max_mana = 60 << 8;
    let (archer, observer, report) = serve_two(config, Some(skill_id), move |area| {
        setup(area);
        area.st.combat.skill_levels.insert(0, [(i32::from(skill_id), level)].into());
    });
    (packets(&archer), packets(&observer), report)
}

/// Javelins (50) in the hand, no spare.
fn javelin_setup(area: &mut Area) {
    equip(area, item(shared(), b"jav", WEAPON_GUID, &[(cstat::QUANTITY, 50)]), None);
}

#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and D2_SERVER_TEST_DATA_D2R_INSTALL"]
fn native_impale_plans_the_boosted_swing_and_slows_only_on_impact() {
    let check = |rules: CombatRules, native: bool, leave: bool| {
        let mut area = area_with_zombie();
        area.st.rules.native_d2r = native;
        let row = rules.skills[19];
        area.st.combat.rules = Some(rules);
        area.st.combat.set_player_skill(0, 19, 1);
        area.st.units[0].pos = (101, 100);
        area.st.units[0].set(stat::ATTACKRATE, 100);
        area.st.units[0].set(cstat::MANA, 100 << 8);
        area.st.units[0].seed = Seed::from_words(0, 99);
        area.st.units[1].set(stat::HITPOINTS, 10000 << 8);
        let arms = Arms { weapon_anim_class: 3, ..Arms::default() };
        let now = area.st.frame as i32;
        area.with_ctx(|ctx| ctx.start_skill(0, Some(1), 19, &arms));
        let speed = if native { 256 } else { 179 };
        assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), if native { 130 } else { 100 });
        assert_eq!(area.st.units[0].anim.seq.as_ref().unwrap().speed, speed);
        let marker = area.timers.pending_frame(TimerFamily::Player, &0, EVENT_MODE_CHANGE);
        assert_eq!(marker - now, if native { 13 } else { 19 });
        assert_eq!(area.timers.pending_frame(TimerFamily::Player, &0, EVENT_END_ANIM) - now, if native { 21 } else { 31 });
        assert_eq!(area.st.units[0].combat_queue[0].damage.result_flags & 1 != 0, native);
        let state = row.auratargetstate as u32;
        assert!(area.st.units[1].states.by_state(state).is_none());
        if leave {
            area.st.units[1].pos = (130, 100);
        }
        area.st.frame = marker as u32;
        area.dispatch_timer_families(marker, &[TimerFamily::Player]);
        assert!(area.st.units[0].combat_queue.is_empty());
        let target = &area.st.units[1].states;
        let slow = target.by_state(state);
        assert_eq!(slow.is_some(), native && !leave);
        if let Some(i) = slow {
            assert!(target.lists[i].timeout > marker);
            for &id in &row.aurastat[..3] {
                assert!(target.lists[i].base(id as u32) < 0);
            }
        }
        area.with_ctx(|ctx| ctx.barb_idle(0));
        assert_eq!(area.st.units[0].stat(stat::ATTACKRATE), 100);
    };
    check(shared().rules.clone(), false, false);
    let roots = env::var_os("D2_SERVER_TEST_DATA_D2R_INSTALL").expect("set D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in env::split_paths(&roots) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let (rules, _) = crate::world::generated::installed_combat_rules(&mut source, 0).unwrap();
        check(rules.clone(), true, false);
        check(rules, true, true);
    }
}

/// At 80% attack rate the sequence advances 204/256 of a row per tick. Jab reaches rows 3, 9 and 15
/// at +4, +12 and +19, and Impale reaches row 13 at +17. The next order at +20 can restart
/// either sequence while its end timer (+23 or +27) is still pending.
const JAB_OFFSETS: &[u32] = &[4, 12, 19];
const IMPALE_OFFSETS: &[u32] = &[17];

/// Count misses as attack events and check the physical javelin class on landed hits.
fn javelin_sequence_matches(report: &EncounterReport, offsets: &[u32]) -> bool {
    let mut frames = Vec::new();
    let mut landed = false;
    for event in &report.events {
        if let Event::Hit { attacker: 0, frame, result, damage, hit_class, .. } = *event {
            frames.push(frame);
            if result & 1 != 0 {
                if damage <= 0 || hit_class != 6 {
                    return false;
                }
                landed = true;
            }
        }
    }
    let expected = ATTACKS.iter().flat_map(|&start| offsets.iter().map(move |&offset| start + offset));
    landed && frames.into_iter().eq(expected)
}

/// Bow skills launch at +7. Magic Arrow consumes no ammunition, Fire and Cold Arrow consume one
/// each and Exploding Arrow spawns missile 656 on contact. Level-five Multiple Shot consumes one
/// arrow for six shots. The observer sees one cast per volley.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_bow_skills_fire_their_missiles() {
    for (skill_id, missile, ammo) in [(6u16, 27usize, false), (7, 12, true), (11, 40, true), (16, 41, true)] {
        let (archer, observer, report) = cast(skill_id, 1, 106, bow_setup);
        let log = format!("skill {skill_id}\n{:#?}\n{:#?}", report.missiles, report.events);
        let main: Vec<_> = launches(&report).into_iter().filter(|l| l.1 == missile).collect();
        let want: Vec<_> = ATTACKS.iter().map(|&s| (s + 7, missile, (106, 100))).collect();
        assert_eq!(main, want, "{log}");
        let quantities_want = if ammo { quantity_updates(QUIVER_GUID, &[49, 48, 47, 46, 45]) } else { Vec::new() };
        assert_eq!(quantities(&archer), quantities_want, "{log}");
        assert_eq!(count(&observer, &cast_packet(skill_id, 1)), 5, "{log}");
        if skill_id == 16 {
            let contacts: Vec<u32> = report.missiles.iter().filter_map(|e| match *e {
                MissileEvent::Retire { frame, guid, why: Retire::Hit { .. }, .. } if report.missiles.iter().any(|l| matches!(l, MissileEvent::Launch { guid: g, missile: 41, .. } if *g == guid)) => Some(frame),
                _ => None,
            }).collect();
            let subs: Vec<_> = launches(&report).into_iter().filter(|l| l.1 == 656).collect();
            assert_eq!(subs, contacts.iter().map(|&f| (f, 656, (105, 100))).collect::<Vec<_>>(), "{log}");
            assert_eq!(contacts.len(), 5, "{log}");
            assert!(hits(&report).len() >= 5, "{log}");
        }
    }
    let (archer, observer, report) = cast(12, 5, 106, bow_setup);
    let log = format!("{:#?}\n{:#?}", report.missiles, report.events);
    let want: Vec<_> = ATTACKS.iter().flat_map(|&s| (0..6).map(move |k| (s + 7, 213, (106, 103 - k)))).collect();
    assert_eq!(launches(&report), want, "{log}");
    assert_eq!(quantities(&archer), quantity_updates(QUIVER_GUID, &[49, 48, 47, 46, 45]), "{log}");
    assert_eq!(count(&observer, &cast_packet(12, 5)), 5, "{log}");
}

/// Against an adjacent zombie, Power Strike adds lightning without a missile. Poison Javelin
/// consumes ammunition and leaves clouds along its path. Jab attacks at sequence rows 3, 9 and 15.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_javelin_skills_strike_and_throw() {
    let (archer, observer, report) = cast(14, 1, 102, javelin_setup);
    let log = format!("{:#?}\n{:#?}", report.missiles, report.events);
    assert!(launches(&report).is_empty(), "{log}");
    assert!(quantities(&archer).is_empty(), "{log}");
    assert_eq!(count(&observer, &cast_packet(14, 1)), 5, "{log}");
    let strikes = report.events.iter().filter_map(|e| match *e {
        Event::Hit { attacker: 0, result, damage, hit_class, .. } => Some((result, damage, hit_class)),
        _ => None,
    });
    let landed: Vec<_> = strikes.filter(|h| h.0 & 1 != 0).collect();
    assert!(!landed.is_empty(), "{log}");
    assert!(landed.iter().all(|h| h.1 > 0 && h.2 & 0xF0 == 0x40), "{log}");

    let (archer, observer, report) = cast(15, 1, 106, javelin_setup);
    let log = format!("{:#?}\n{:#?}", report.missiles, report.events);
    let want: Vec<_> = ATTACKS.iter().map(|&s| (s + 9, 38, (106, 100))).collect();
    let javelins: Vec<_> = launches(&report).into_iter().filter(|l| l.1 == 38).collect();
    assert_eq!(javelins, want, "{log}");
    assert_eq!(quantities(&archer), quantity_updates(WEAPON_GUID, &[49, 48, 47, 46, 45]), "{log}");
    assert_eq!(count(&observer, &cast_packet(15, 1)), 5, "{log}");
    let trail = shared().rules.missiles[38].sub_missile[0];
    assert!(trail > 0, "{log}");
    let clouds: Vec<_> = launches(&report).into_iter().filter(|l| l.1 == trail as usize).collect();
    for &start in &ATTACKS {
        assert!(clouds.iter().any(|c| c.0 > start + 9 && c.0 <= start + 20), "no trail after {start}\n{log}");
    }
    assert!(!unported(&report).iter().any(|w| w.contains("missile server do function")), "{log}");

    let (_, observer, report) = cast(10, 1, 102, javelin_setup);
    let log = format!("{:#?}", report.events);
    assert!(javelin_sequence_matches(&report, JAB_OFFSETS), "{log}");
    assert!(!unported(&report).iter().any(|w| w.contains("sequence")), "{log}");
    assert_eq!(count(&observer, &cast_packet(10, 1)), ATTACKS.len(), "{log}");
}

/// A state change of the zombie (0xA7 without stats, 0xA8 with stats) carrying `state`.
fn zombie_state(all: &[Vec<u8>], state: u8) -> bool {
    let guid = ZOMBIE_GUID.to_le_bytes();
    all.iter().any(|p| p.len() > 7 && p[1] == 1 && p[2..6] == guid && ((p[0] == 0xA7 && p[6] == state) || (p[0] == 0xA8 && p[7] == state)))
}

/// Check remaining Amazon skills in separate TCP encounters with five requests each. Test missile
/// selection and aim, adjacent strikes, timed states, sequence interruptions and replacement of
/// older summons. Lightning Strike falls back to the same zombie, nudging the target by (+1, +1).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn amazon_uses_every_remaining_skill_on_the_zombie() {
    enum Want {
        Launch { missile: usize, marker: u32 },
        Aimed { missile: usize, at: (i32, i32) },
        Sequence(&'static [u32]),
        Strike,
        State,
        Summon,
    }
    let rules = &shared().rules;
    let skills: [(u16, bool, i32, Want); 17] = [
        (20, false, 106, Want::Launch { missile: 205, marker: 9 }),
        (21, true, 106, Want::Launch { missile: 28, marker: 7 }),
        (25, false, 106, Want::Launch { missile: 43, marker: 9 }),
        (27, true, 106, Want::Launch { missile: 85, marker: 7 }),
        (31, true, 106, Want::Launch { missile: 87, marker: 7 }),
        (35, false, 106, Want::Launch { missile: 206, marker: 9 }),
        (22, true, 106, Want::Launch { missile: 86, marker: 7 }),
        (26, true, 106, Want::Aimed { missile: 682, at: (106, 100) }),
        (34, false, 102, Want::Aimed { missile: 232, at: (103, 101) }),
        (19, false, 102, Want::Sequence(IMPALE_OFFSETS)),
        (24, false, 102, Want::Strike),
        (30, false, 102, Want::Strike),
        (8, true, 106, Want::State),
        (17, true, 106, Want::State),
        (28, true, 106, Want::Summon),
        (32, true, 106, Want::Summon),
        (10, false, 102, Want::Sequence(JAB_OFFSETS)),
    ];
    let mut failures = Vec::new();
    for (skill_id, bow, zombie_x, want) in skills {
        let mut config = encounter(0xFFFF, 0xFFFF, 0, 200, Some(90));
        config.spawns[0].x = zombie_x;
        // Enable MonStats2 isAtt (bit 9) so timed states can apply to the fixture monster.
        config.rules.class.flags2 |= 1 << 9;
        let unit = config.clients[0].client.unit.as_mut().unwrap();
        unit.mana = 500 << 8;
        unit.max_mana = 500 << 8;
        let (archer, observer, report) = serve_two(config, Some(skill_id), move |area| {
            if bow { bow_setup(area) } else { javelin_setup(area) }
            area.st.combat.skill_levels.insert(0, [(i32::from(skill_id), 1)].into());
        });
        let (_archer, observer) = (packets(&archer), packets(&observer));
        let log = format!("skill {skill_id}\n{:#?}\n{:#?}", report.missiles, report.events);
        let casts = count(&observer, &cast_packet(skill_id, 1));
        let ok = casts == ATTACKS.len()
            && match want {
                Want::Launch { missile, marker } => {
                    let main: Vec<_> = launches(&report).into_iter().filter(|l| l.1 == missile).collect();
                    main == ATTACKS.iter().map(|&s| (s + marker, missile, (zombie_x, 100))).collect::<Vec<_>>()
                }
                Want::Aimed { missile, at } => {
                    let main: Vec<_> = launches(&report).into_iter().filter(|l| l.1 == missile).collect();
                    main.len() >= 5 && main.iter().all(|l| l.2 == at)
                }
                Want::Sequence(offsets) => javelin_sequence_matches(&report, offsets) && !unported(&report).contains(&"SkillInitChargedBoltPath"),
                Want::Strike => !hits(&report).is_empty() && !unported(&report).contains(&"SkillInitChargedBoltPath"),
                Want::State => {
                    let state = rules.skills[usize::from(skill_id)].auratargetstate;
                    state > 0 && zombie_state(&observer, state as u8)
                }
                Want::Summon => {
                    let class = rules.skills[usize::from(skill_id)].summon;
                    let spawns = report.summon_log.iter().filter(|e| matches!(e, super::summon::SummonEvent::Spawn { class: c, owner: 0, .. } if *c == class)).count();
                    class >= 0 && spawns == 5
                }
            };
        if !ok {
            failures.push(format!("skill {skill_id}: casts {casts}\n{log}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

/// The attacking fixture zombie charges within 20 subtiles and uses 12-frame attack animations.
fn attacker_rules() -> Rules {
    let mut rules = monster_rules(0, [8; 3]);
    let mut aip = [[0i16; 3]; 8];
    aip[0] = [100; 3];
    aip[1] = [20; 3];
    aip[3] = [50; 3];
    rules.ai = MonStatsAi { ai: 3, flags: [0x02, 0, 0, 0], aidist: [0; 3], aip, mdt: [0x08, 0], ..Default::default() };
    for mode in [4, 5] {
        let mut record = AnimRecord::default_record();
        record.frames = 12;
        record.speed = 0x100;
        record.flags[6] = 1;
        rules.monster_anims[mode] = record;
    }
    rules
}

fn death_encounter() -> EncounterHost {
    let mut config = encounter(0xFFFF, 0xFFFF, 0, 4, None);
    config.rules = attacker_rules();
    config.spawns[0].x = 102;
    config.clients[0].client.unit.as_mut().unwrap().hitpoints = 1 << 8;
    config.clients[0].client.unit.as_mut().unwrap().gold = 1000;
    config.commands = vec![(190, Command::Resurrect { client: 0 })];
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let data = std::sync::Arc::new(LootData::load(&mut archives).unwrap());
    config.loot = Some(crate::monster::encounter::LootConfig { data, forced_seed: 0, ground: Vec::new(), carried: Vec::new() });
    config
}

/// With both players vulnerable, the attacker can reach the observer after the first death.
/// Each assignment must identify a different owner and arrive exactly once on both connections.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn consecutive_deaths_assign_distinct_bodies_to_both_clients() {
    let mut script = logon(0, b"Archer");
    script.push(0x41);
    let (archer, observer, report) = serve_script(death_encounter(), script, bow_setup);
    let bodies: Vec<_> = report.corpses.iter().map(|body| (body.owner, body.guid)).collect();
    assert_eq!(bodies, [(0, 3), (1, 4)]);
    assert_eq!(report.death.saves, [0, 1]);
    assert_eq!(report.death.town_warps, [(0, 1)]);
    for wire in [archer, observer] {
        let packets = packets(&wire);
        let assignments: Vec<_> = packets.iter().filter(|p| p[0] == 0x8E).map(Vec::as_slice).collect();
        assert_eq!(assignments, [
            &[0x8E, 1, 1, 0, 0, 0, 3, 0, 0, 0][..],
            &[0x8E, 1, 2, 0, 0, 0, 4, 0, 0, 0][..],
        ]);
    }
}

/// The archer loses 10 gold and drops 990. Both clients receive 0x8E for corpse 3. The observer
/// sees the corpse assignment, body state and dead mode. A late 0x41 restores vitals and requests
/// the Rogue Encampment.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn archer_dies_and_resurrects_in_town() {
    let mut config = death_encounter();
    // Keep this observer alive throughout the resurrection window.
    let observer = config.clients[1].client.unit.as_mut().unwrap();
    observer.max_life = 100 << 8;
    observer.hitpoints = observer.max_life;
    let mut script = logon(0, b"Archer");
    script.push(0x41);
    let (archer, observer, report) = serve_script(config, script, bow_setup);
    let (archer, observer) = (packets(&archer), packets(&observer));
    let log = format!("{:#?}", report.events);
    let assign = [0x8E, 1, 1, 0, 0, 0, 3, 0, 0, 0];
    assert_eq!((count(&archer, &assign), count(&observer, &assign)), (1, 1), "{log}");
    assert_eq!(report.corpses.len(), 1, "{log}");
    assert_eq!((report.corpses[0].owner, report.corpses[0].guid), (0, 3));
    assert_eq!(report.death.saves, vec![0]);
    assert_eq!(report.death.town_warps, vec![(0, 1)]);
    in_order(&archer, &[&assign, &[0x1E, 6, 0x00, 0x04], &[0x1E, 8, 0x00, 0x06], &[0x1E, 10, 0x00, 0x05]]);
    assert!(observer.iter().all(|p| !(p[0] == 0x1E && matches!(p[1], 6 | 8 | 10))));

    // The gold penalty and the pile.
    assert!(report.missiles.iter().any(|e| matches!(e, MissileEvent::DeathPenalty { unit: 0, gold: 10, .. })), "{log}");
    assert_eq!(report.ground_items.len(), 1, "{:?}\n{log}", report.ground_items);
    let pile = report.ground_items[0];
    assert!((pile.2 - 102).abs() <= 2 && (pile.3 - 103).abs() <= 2, "{pile:?}");
    assert!(observer.iter().any(|p| p[0] == 0x9C), "the pile reaches the observer");
    assert_eq!(report.corpses[0].gold, 0);

    // The body's room reveal to the observer.
    let mut name = [0u8; 16];
    name[..6].copy_from_slice(b"Archer");
    let mut player = vec![0x59, 3, 0, 0, 0, 0];
    player.extend_from_slice(&name);
    player.extend_from_slice(&[100, 0, 100, 0]);
    let sync = [0x74, 1, 1, 0, 0, 0, 3, 0, 0, 0];
    let dead = [0x0D, 0, 3, 0, 0, 0, 9, 100, 0, 100, 0, 0, 0];
    in_order(&observer, &[&player, &sync]);
    let at = position(&observer, &sync);
    assert_eq!(at, position(&observer, &player) + 7);
    assert_eq!(observer[at - 6], crate::egress::writers::roster_update(3, 0xFFFF, 0, 0, 0));
    assert!(matches!(observer.get(at + 1), Some(p) if p[0] == 0xAA && p[1] == 0 && p[2..6] == [3, 0, 0, 0]), "{:02x?}", &observer[at..]);
    assert_eq!(observer.get(at + 2).map(Vec::as_slice), Some(&dead[..]));
    assert_eq!(observer[at + 3], [0x76, 0, 3, 0, 0, 0]);
    assert_eq!(count(&observer, &player), 1);
}

/// Check level-three gold penalties when no ground tables can place a pile. Multiplayer can charge
/// the stash for a shortfall. Single player protects 1500 gold. Corpse creation uses the next
/// shared player GUID.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn gold_penalty_and_corpse_guid_follow_the_source() {
    let cases = [(true, false, 1000, 5000, 0, 5000, 180), (true, false, 100, 5000, 0, 4947, 153), (true, true, 100, 5000, 153, 4947, 153), (false, false, 1000, 0, 0, 0, 0)];
    for (multiplayer, by_player, gold, bank, want_gold, want_bank, want_lost) in cases {
        let mut area = area_with_zombie();
        area.st.rules.multiplayer = multiplayer;
        area.st.combat.gold.insert(0, gold);
        let u = &mut area.st.units[0];
        u.set(stat::LEVEL, 3);
        u.set(cstat::GOLDBANK, bank);
        let lost = area.with_ctx(|ctx| ctx.apply_gold_penalty_on_death(0, by_player));
        let u = &area.st.units[0];
        let got = (area.st.combat.gold[&0], u.stat(cstat::GOLDBANK), u.stat(cstat::GOLDLOST), lost);
        assert_eq!(got, (want_gold, want_bank, want_lost, want_lost), "multiplayer {multiplayer} by player {by_player} gold {gold}");
    }

    let mut area = area_with_zombie();
    area.st.combat.rules = Some(shared().rules.clone());
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(77));
    area.set_player_guid_counter(std::sync::Arc::clone(&counter));
    area.with_ctx(|ctx| ctx.create_dead_body(0));
    assert_eq!(area.st.combat.corpses[0].guid, 77);
    assert_eq!(counter.load(std::sync::atomic::Ordering::Relaxed), 78);
    assert!(area.st.combat.corpses[0].states.get(7), "STATE_playerbody");
}

#[path = "pending_interaction_tests.rs"]
mod pending_interaction;

#[path = "player_replan_tests.rs"]
mod player_replan;

#[path = "sorc_tests.rs"]
mod sorc;

#[path = "pal_tests.rs"]
mod pal_tests;
#[path = "native_bolt_tests.rs"]
mod native_bolts;
#[path = "druid_tests.rs"]
mod druid;
#[path = "barb_tests.rs"]
mod barb;
#[path = "find_corpse_tests.rs"]
mod find_corpse;
#[path = "melee_speed_tests.rs"]
mod melee_speed;
#[path = "bow_hands_tests.rs"]
mod bow_hands;

#[path = "ass_tests.rs"]
mod ass_tests;
#[path = "kick_boots_tests.rs"]
mod kick_boots;
#[path = "item_event_state_tests.rs"]
mod item_event_state;
#[path = "nec_tests.rs"]
mod nec;
#[path = "demon_tests.rs"]
mod demon_tests;
#[path = "caster_missile_tests.rs"]
mod caster_missiles;
#[path = "target_release_tests.rs"]
mod target_release_tests;
#[path = "area_release_tests.rs"]
mod area_release_tests;
#[path = "summon_release_tests.rs"]
mod summon_release_tests;
#[path = "town_target_checks_tests.rs"]
mod town_target_checks_tests;
#[path = "moonfall_release_tests.rs"]
mod moonfall_release_tests;
#[path = "vital_percent_tests.rs"]
mod vital_percent_tests;
#[path = "pet_limit_tests.rs"]
mod pet_limits;
#[path = "summon_tests.rs"]
mod summon_tests;
#[path = "nec_missile_owner_tests.rs"]
mod nec_missile_owner;
#[path = "pet_skill_damage_tests.rs"]
mod pet_skill_damage;
#[path = "granted_skill_tests.rs"]
mod granted_skills;
#[path = "umod_tests.rs"]
mod umod_tests;
#[path = "umod_vectors.rs"]
mod umod_vectors;
#[path = "boss_kill_vectors.rs"]
mod boss_kill_vectors;
#[path = "spawn_death_hook_tests.rs"]
mod spawn_death_hooks;
#[path = "amazon_skills_tests.rs"]
mod amazon_skills;
#[path = "death_collision_tests.rs"]
mod death_collision;
#[path = "mon_skill_tests.rs"]
mod mon_skill_tests;
#[path = "colossal_skill_tests.rs"]
mod colossal_skills;
#[path = "inventory_moves_tests.rs"]
mod inventory_moves;
#[path = "treasure_tests.rs"]
mod treasure;
#[path = "andariel_gem_tests.rs"]
mod andariel_gems;
#[path = "missile_aim_footprint_tests.rs"]
mod missile_aim_footprints;
#[path = "equipment_swap_corpse_tests.rs"]
mod equipment_swap_corpse;
#[path = "death_clone_sweep_tests.rs"]
mod death_clone_sweep;
#[path = "death_clone_flags_tests.rs"]
mod death_clone_flags;
#[path = "item_state_tests.rs"]
mod item_states;
#[path = "shapeshift_curse_tests.rs"]
mod shapeshift_curses;
#[path = "form_timing_tests.rs"]
mod form_timing;
#[path = "item_identify_corpse_tests.rs"]
mod item_identify_corpse;
#[path = "npc_healing_item_effects_tests.rs"]
mod npc_healing_item_effects;
#[path = "skill_eligibility_tests.rs"]
mod skill_eligibility;
#[path = "skill_charges_regen_tests.rs"]
mod skill_charges_regen;
#[path = "skill_ai_pet_reach_tests.rs"]
mod skill_ai_pet_reach;
#[path = "alignment_count_tests.rs"]
mod alignment_count;
#[path = "amazon_summons_tests.rs"]
mod amazon_summons;
#[path = "valkyrie_passives_tests.rs"]
mod valkyrie_passives;
#[path = "combat_synergy_tests.rs"]
mod combat_synergy;
#[path = "missiles_tests.rs"]
mod missiles_tests;
#[path = "native_parameters_tests.rs"]
mod native_parameters;
#[path = "native_summit_rules_tests.rs"]
mod native_summit_rules;
#[path = "missile_creation_tests.rs"]
mod missile_creation;
#[path = "missile_controller_tests.rs"]
mod missile_controller;
#[path = "miasma_tests.rs"]
mod miasma;
#[path = "sigil_tests.rs"]
mod sigil;
#[path = "warlock_cast_tests.rs"]
mod warlock_cast;
#[path = "warlock_weapon_tests.rs"]
mod warlock_weapon;
#[path = "skill_fire_tests.rs"]
mod warlock_fire;
#[path = "missile_direct_tests.rs"]
mod missile_direct;
#[path = "missile_collision_tests.rs"]
mod missile_collision;
#[path = "tornado_tests.rs"]
mod tornado;
#[path = "missile_critical_tests.rs"]
mod missile_critical;
#[path = "missile_path_tests.rs"]
mod missile_path;
#[path = "missile_assignment_tests.rs"]
mod missile_reveal;
#[path = "cairn_secondary_tests.rs"]
mod cairn_secondary;
#[path = "periodic_child_tests.rs"]
mod periodic_child;
#[path = "radial_hit_tests.rs"]
mod radial_hit;
#[path = "area_effect_tests.rs"]
mod area_effect;
#[path = "meteor_armageddon_tests.rs"]
mod meteor_armageddon;
#[path = "scatter_hit_tests.rs"]
mod scatter_hit;
#[path = "missile_town_tests.rs"]
mod missile_town;
#[path = "stationary_collision_tests.rs"]
mod stationary_collision;
#[path = "colossal_auxiliary_tests.rs"]
mod colossal_auxiliary;
#[path = "forgotten_tower_tests.rs"]
mod forgotten_tower;
#[path = "slow_missiles_tests.rs"]
mod slow_missiles;
#[path = "corpsehold_tests.rs"]
mod corpsehold;
#[path = "deadaudit_tests.rs"]
mod deadaudit;
#[path = "skill_base_tests.rs"]
mod skill_base_tests;
#[path = "left_throw_damage_tests.rs"]
mod left_throw_damage;
#[path = "ordinary_throw_tests.rs"]
mod ordinary_throw;
#[path = "thrown_mastery_tests.rs"]
mod thrown_mastery;
#[path = "durability_tests.rs"]
mod durability_tests;
#[path = "item_aura_blood_golem_tests.rs"]
mod item_aura_blood_golem_tests;

/// Each hireling act has one type. Both Act V classes share it. Other classes have none.
#[test]
fn hireling_types_follow_the_class() {
    use crate::monster::monstats::merc_type;
    for (class, kind) in [(271, 1), (338, 2), (359, 3), (560, 4), (561, 4), (0, 0), (270, 0), (272, 0), (562, 0), (-1, 0)] {
        assert_eq!(merc_type(class), kind, "class {class}");
    }
}
