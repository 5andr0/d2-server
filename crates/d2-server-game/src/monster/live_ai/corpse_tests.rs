use super::*;
use crate::monster::ai::{AiParam, UNIT_PLAYER, run_think};
use crate::monster::general_ai_table::GENERAL_AI;
use crate::monster::live::combat::{cstat, mon_skill, tests::installed_combat_rules};
use crate::monster::tables::flag::DEAD_COL;

const CORPSE_SEL: u32 = 1 << 7;

#[test]
fn corpse_search_uses_target_room_order_and_inclusive_circle() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags2 |= CORPSE_SEL;
    let game = Game { clients: vec![client(0, (100, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 82, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let spawns = [
        spawn,
        SpawnSpec { guid: 33, x: 106, y: 108, room: 2, ..spawn },
        SpawnSpec { guid: 34, x: 106, room: 2, ..spawn },
        SpawnSpec { guid: 35, x: 107, y: 108, room: 2, ..spawn },
        SpawnSpec { guid: 36, x: 101, ..spawn },
    ];
    let mut area = Area::new(rules, &game, &[player_spec(0)], &spawns);
    let room = LiveRoom {
        rect: [80, 80, 25, 50],
        near: vec![2, ROOM],
        seed: Seed::initial_default(),
        town: false,
        los_draw: false,
        level: 2,
        populated: true,
    };
    area.set_rooms([(2, LiveRoom { rect: [105, 80, 25, 50], town: true, ..room.clone() }), (ROOM, room)]);
    for u in &mut area.st.units[2..] {
        u.mode = mode::DEAD;
    }
    // Re-entering the room puts the more distant corpse at the front of its list.
    area.st.units[2].room_link = crate::unit_guids::next_room_link();
    let seeds = |area: &Area| area.st.units.iter().map(|u| u.seed.words()).collect::<Vec<_>>();
    let before = seeds(&area);
    let caster = ai_id(1) as i32;
    let target = ai_id(0) as i32;
    let find = |area: &mut Area, args: &[i32]| with_view(area, 1, |v| v.call(B::SkillsFindNearbyCorpse, args));
    for args in [[0, target, 312, 1], [caster, 0, 312, 1], [caster, target, 312, 0], [caster, target, 351, -1]] {
        assert_eq!(find(&mut area, &args), 0);
    }
    let args = [caster, target, -1, 1];
    assert_eq!(find(&mut area, &args), ai_id(2) as i32);
    assert_eq!(find(&mut area, &[caster, target, 351, 20]), ai_id(2) as i32);
    area.st.rules.states.flags[96] = 1 << 33;
    area.st.units[2].states.set(&area.st.rules.states, 96, true);
    assert_eq!(find(&mut area, &args), ai_id(3) as i32);
    area.st.units[3].mode = mode::DEATH;
    assert_eq!(find(&mut area, &args), ai_id(5) as i32);
    area.st.combat.summon.freed.insert(5);
    assert_eq!(find(&mut area, &args), 0);
    area.st.units[0].room = None;
    area.st.units[3].mode = mode::DEAD;
    assert_eq!(find(&mut area, &args), 0);
    assert_eq!(seeds(&area), before);
}

#[test]
fn pet_corpse_search_checks_dead_collision_and_ownership_without_consuming() {
    let (mut area, _) = alignment_pair();
    let pet = ai_id(0) as i32;
    let corpse = ai_id(1) as i32;
    let find = |area: &mut Area, radius| with_view(area, 0, |v| v.call(B::EnemySkillFindNearbyCorpse, &[pet, corpse, radius]));
    area.st.units[1].mode = mode::DEAD;
    area.st.rules.class.flags2 |= CORPSE_SEL;
    area.st.rules.class.velocity = 0;
    assert_eq!(find(&mut area, 4), 0, "allied");
    super::super::quest_hooks::set_alignment(&mut area.st, 0, 1, false);
    assert_eq!(find(&mut area, 3), 0);
    let seed = area.st.units[0].seed.clone();
    // The second argument is not an explicit exclusion, even when it names the candidate.
    assert_eq!(find(&mut area, 4), corpse);
    assert_eq!(find(&mut area, 4), corpse);
    assert_eq!(area.st.units[0].seed, seed);
    area.st.rules.class.flags2 |= 1 << DEAD_COL;
    assert_eq!(find(&mut area, 4), 0);
    with_view(&mut area, 0, |v| assert_eq!(v.call(B::SkillsFindNearbyCorpse, &[pet, pet, 312, 1]), corpse));
    area.st.rules.class.flags2 &= !((1 << DEAD_COL) | CORPSE_SEL);
    assert_eq!(find(&mut area, 4), 0);
    area.st.rules.class.flags2 |= CORPSE_SEL;
    let guid = area.st.units[0].guid;
    let ai = &mut monster_ai(&mut area, 1).ai;
    ai.owner_ex_type = crate::monster::ai::UNIT_MONSTER;
    ai.owner_ex_guid = guid;
    assert_eq!(find(&mut area, 4), 0, "the pet owns the corpse");
}

fn caller(data: &Installed, class: i32, player_x: i32, corpse_x: i32) -> (Area, AiMonster) {
    // The trap acquires a living enemy. Other callers encounter a spent corpse first.
    let other_x = if class == 416 { 120 } else { 101 };
    let monsters = [(class, (100, 100)), (CLASS_ZOMBIE, (corpse_x, 100)), (CLASS_ZOMBIE, (other_x, 100))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(player_x, 100)]));
    area.st.combat.rules = Some(installed_combat_rules());
    mon_skill::init_spawned_skills(&mut area.st);
    area.st.frame = 100;
    area.st.units[2].mode = mode::DEAD;
    if class != 416 {
        area.st.units[3].mode = mode::DEAD;
        area.st.units[3].states.set(&area.st.rules.states, 172, true);
    }
    if class != 526 {
        let guid = area.st.units[0].guid;
        let ai = &mut monster_ai(&mut area, 1).ai;
        ai.owner_ex_type = UNIT_PLAYER;
        ai.owner_ex_guid = guid;
    }
    let mut m = monster_ai(&mut area, 1).clone();
    m.id = ai_id(1);
    m.seed = Seed::from_words(0, 1);
    area.st.ai.calls.clear();
    (area, m)
}

fn decide(area: &mut Area, m: &mut AiMonster, p: AiParam) {
    let name = GENERAL_AI[m.stats.ai as usize].main;
    with_view(area, 1, |v| assert!(run_think(v, m, &p, name)));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn nihlathak_and_death_sentry_search_by_target_and_select_the_corpse_skill() {
    let data = installed();
    let (mut area, mut boss) = caller(&data, 526, 112, 114);
    decide(&mut area, &mut boss, AiParam { target: Some(ai_id(0)), distance: 12, engaged: false });
    assert_eq!(calls_of(&area, B::SkillsFindNearbyCorpse), [vec![boss.id as i32, ai_id(0) as i32, 351, 1]]);
    assert_eq!(calls_of(&area, B::GetSkillByIdAndOwner)[0], [boss.id as i32, 351, -1]);

    for repeated in [false, true] {
        let (mut area, mut trap) = caller(&data, 416, 95, 122);
        let guid = area.st.units[2].guid as i32;
        trap.ai.arg0 = if repeated { guid } else { -1 };
        trap.ai.arg1 = 3;
        decide(&mut area, &mut trap, AiParam::default());
        assert_eq!(calls_of(&area, B::SkillsFindNearbyCorpse), [vec![trap.id as i32, ai_id(3) as i32, 312, 1]]);
        assert_eq!((trap.ai.arg0, trap.ai.arg1), (guid, if repeated { 3 } else { 2 }));
        let casts = calls_of(&area, B::GetSkillByIdAndOwner);
        if repeated {
            // The target is beyond lightning range, so no fallback roll is needed.
            assert!(casts.is_empty());
            assert_eq!(trap.seed, Seed::from_words(0, 1));
        } else {
            assert_eq!(casts, [vec![trap.id as i32, 312, -1]]);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn vines_and_dire_wolf_skip_spent_corpses_before_healing_or_pursuit() {
    let data = installed();
    for (class, skill, resource) in [(426, 307, stat::HITPOINTS), (427, 325, cstat::MANA)] {
        let (mut area, mut vine) = caller(&data, class, 95, 102);
        area.st.units[0].set(resource, 1 << 8);
        vine.ai.arg1 = 0;
        decide(&mut area, &mut vine, AiParam::default());
        assert_eq!(calls_of(&area, B::EnemySkillFindNearbyCorpse).len(), 1);
        assert_eq!(calls_of(&area, B::GetSkillByIdAndOwner), [vec![vine.id as i32, skill, -1]]);
        assert_eq!(vine.ai.arg1, 100);
        assert!(calls_of(&area, B::GetCollisionDistance).contains(&vec![vine.id as i32, ai_id(2) as i32]));
    }
    let (mut area, mut wolf) = caller(&data, 421, 95, 109);
    decide(&mut area, &mut wolf, AiParam::default());
    assert_eq!(calls_of(&area, B::EnemySkillFindNearbyCorpse), [vec![wolf.id as i32, ai_id(0) as i32, 10]]);
    assert_eq!((wolf.ai.arg0, wolf.ai.arg1), (1, area.st.units[2].guid as i32));
}
