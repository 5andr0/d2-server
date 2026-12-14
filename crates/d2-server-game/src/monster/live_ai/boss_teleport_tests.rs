use super::*;
use crate::egress::frame::STATE_IN_GAME;
use crate::monster::anim::{EVENT_END_ANIM, EVENT_MODE_CHANGE};
use crate::monster::live::{EVENT_AI_THINK, MonsterTraits};
use crate::path::CollisionMap;
use crate::preset_resources::act1_town::moor_border::room_population::PopulationStart;
use crate::unit_timers::TimerFamily;
use crate::world::generated::{COMMITTED_MAP_SEED, World, WorldSource};
use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c, s2c_frame_len};
use d2_gs::skill_casts::CastPacket;

const BOSS: UnitId = 1;
const TELEPORT: i32 = 184;

/// Keep the generated room, its objects and the boss's population handoff. Only the
/// boss and its observer need live timers for this encounter.
fn populate_durance(world: &mut World<'_>, map: &mut CollisionMap) -> (SpawnSpec, MonsterTraits) {
    let mut previous = None;
    for room in 0..world.rooms.len() {
        if world.rooms[room].level != 102 {
            continue;
        }
        world.swap_active(map, previous, Some(room)).unwrap();
        let spawns = world.init_new_rooms(map).unwrap();
        for traits in std::mem::take(&mut world.spawn_traits) {
            if traits.boss_no.is_some() && traits.umods.contains(&26) {
                let spawn = spawns.iter().find(|s| s.guid == traits.guid).unwrap();
                return (*spawn, traits);
            }
        }
        previous = Some(room);
    }
    panic!("expected Wyand Voidbringer in Durance of Hate Level 3");
}

/// Predict the council member's first open spawn probe from the population stream.
/// A grid miss consumes only the coordinates. Each radius-zero probe draws three more times.
fn destination(world: &World<'_>, area: &Area, spawn: SpawnSpec, size: i32, seed: &mut Seed) -> (i32, i32) {
    let room = spawn.room as usize;
    let grid = world.population.live_coords(room).unwrap();
    let (index, [left, top, right, bottom]) = grid.entries[grid.slot_at(spawn.x, spawn.y).unwrap()];
    for _ in 0..20 {
        let x = left + 1 + seed.draw_below(right - left - 1) as i32;
        let y = top + 1 + seed.draw_below(bottom - top - 1) as i32;
        if grid.slot_at(x, y).and_then(|i| grid.entries.get(i)).map(|e| e.0) != Some(index) {
            continue;
        }
        for _ in 0..3 {
            seed.draw();
        }
        if area.map().block_all_width(Some(room), x, y, size, 0x3c01) == 0 {
            return (x, y);
        }
    }
    panic!("no open council spawn point in room {room}");
}

fn advance_to(area: &mut Area, game: &mut Game, kind: u8) {
    let frame = area.timers.pending_frame(TimerFamily::Monster, &BOSS, kind);
    assert!(frame > game.frame as i32, "missing event {kind} at frame {}", game.frame);
    while game.frame < frame as u32 {
        area.game_loop(game).unwrap();
    }
}

fn observer_updates(game: &mut Game) -> Vec<ServerMessage> {
    let bytes = std::mem::take(&mut game.clients[0].queue).chain().concat();
    let mut rest = bytes.as_slice();
    let mut updates = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(len) = s2c_frame_len(rest) else { panic!("incomplete observer update") };
        if let Ok(msg @ (ServerMessage::Cast(_) | ServerMessage::Reassign(_))) = ServerMessage::decode(&rest[..len]) {
            updates.push(msg);
        }
        rest = &rest[len..];
    }
    updates
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn populated_boss_heals_casts_and_warps_once_at_the_action_frame() {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, false).unwrap();
    let (source, stage) = WorldSource::generate_act3(&mut archives, COMMITTED_MAP_SEED).unwrap();
    let start = PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    };
    let mut world = World::new(&source, stage, start, EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    let (spawn, traits) = populate_durance(&mut world, &mut map);
    let room = spawn.room as usize;
    assert!(world.populated[room]);
    let origin = (spawn.x, spawn.y);
    let rules = source.classes.rules(spawn.class.unwrap(), EXPANSION).unwrap();
    let (table, rows) = source.classes.spawn_tables().unwrap();
    let base = rows[&i32::from(rules.ai.base_id)];
    let size = i32::from(base.size_x);
    assert_eq!(base.spawn_col, 0);
    let at = (-5i32..=5).flat_map(|x| (-5i32..=5).map(move |y| (x, y)))
        .filter(|&(x, y)| x.abs().max(y.abs()) == 5)
        .map(|(x, y)| (spawn.x + x, spawn.y + y))
        .find(|&(x, y)| {
            map.room_at(x, y) == Some(room)
                && map.block_all_width(Some(room), x, y, 2, 0x3c01) == 0
                && !crate::path::unit_line_collision(&map, Some(room), origin, size, (x, y), 2, 4)
        })
        .expect("nearby observer in sight");
    let mut observer = client(0, at);
    observer.connection_state = STATE_IN_GAME;
    observer.room = Some(spawn.room);
    observer.unit_room = observer.room;
    observer.level_act = Some(2);
    let mut game = Game { clients: vec![observer], ..Game::default() };
    let mut area = Area::with_map(rules, Vec::new(), &game, &[player_spec(0)], &[], world.region(), map);
    area.st.combat.rules = Some((*world.combat).clone());
    area.set_monstats(table, rows);
    world.push_rooms(&mut area);
    area.add_spawns(&game, &[spawn], 1);
    area.apply_monster_traits(std::slice::from_ref(&traits));
    let mut room_seed = world.population.active(room).unwrap().seed.clone();
    assert_eq!(area.ai_ext().rooms[&spawn.room].seed, room_seed);
    assert_eq!(area.st.units[BOSS as usize].seed.words(), traits.seed.unwrap());
    assert_eq!(area.st.combat.skill_levels[&BOSS][&TELEPORT], 1);
    assert_eq!(area.st.combat.monskill.modes[&(BOSS, TELEPORT)], mode::ATTACK1);
    assert_ne!(monster_ai(&mut area, BOSS).ai.flags & 0x20, 0);

    // Reveal, then let the first close-player decision play the boss greeting.
    area.game_loop(&mut game).unwrap();
    advance_to(&mut area, &mut game, EVENT_AI_THINK);
    assert_ne!(monster_ai(&mut area, BOSS).ai.flags & 0x10, 0);
    game.clients[0].queue = Default::default();
    area.st.ai.calls.clear();
    let (x, y) = destination(&world, &area, spawn, size, &mut room_seed);
    let cell = |area: &Area, (x, y)| area.map().cell(Some(room), x, y).unwrap() & 0x1100;
    let footprint = cell(&area, origin);
    assert_ne!(footprint, 0);
    assert_eq!(cell(&area, (x, y)), 0);

    // Fix only the decision rolls. The room still has the seed left by population.
    let boss = &mut area.st.units[BOSS as usize];
    boss.set(stat::HITPOINTS, 1 << 8);
    let healed = ((1 + boss.stat(stat::LEVEL)) << 8).min(boss.stat(stat::MAXHP));
    boss.seed = Seed::from_initial(2358);
    let mut unit_seed = boss.seed.clone();
    assert!(unit_seed.draw() % 100 < 40);
    assert!(unit_seed.draw() % 100 < 15);
    assert!(unit_seed.draw() % 100 < 25);
    let game_seed = area.st.combat.game_seed.words();
    advance_to(&mut area, &mut game, EVENT_AI_THINK);
    let order: Vec<_> = area.st.ai.calls.iter().map(|&(op, _)| op)
        .filter(|op| matches!(op, B::SpawnFindRandomPositionForMonster | B::StatListAddUnitStat | B::SetCurrentSkill))
        .collect();
    assert_eq!(order, [B::SpawnFindRandomPositionForMonster, B::StatListAddUnitStat, B::SetCurrentSkill]);
    let boss = &area.st.units[BOSS as usize];
    assert_eq!(boss.mode, mode::ATTACK1);
    assert_eq!(area.st.combat.current_skill[&BOSS], TELEPORT);
    assert_eq!(boss.stat(stat::HITPOINTS), healed);
    assert_eq!(boss.pos, origin);
    assert_eq!(boss.target, None);
    assert_eq!(boss.path.dynamic.as_ref().unwrap().target, [x as u16, y as u16]);
    assert_eq!(boss.seed, unit_seed);
    assert_eq!(area.ai_ext().rooms[&spawn.room].seed, room_seed);
    assert_eq!(observer_updates(&mut game), [ServerMessage::Cast(CastPacket::AtPoint {
        queued: false, unit_type: 1, unit_id: spawn.guid, skill: TELEPORT as u32,
        level: 1, x: x as u16, y: y as u16, item_effect: 0,
    })]);

    world.pull_room_seeds(&area);
    assert_eq!(world.population.active(room).unwrap().seed, room_seed);
    world.push_rooms(&mut area);
    advance_to(&mut area, &mut game, EVENT_MODE_CHANGE);
    let boss = &area.st.units[BOSS as usize];
    assert_eq!(boss.pos, (x, y));
    assert_eq!(boss.stat(stat::HITPOINTS), healed);
    assert_eq!(boss.room, Some(spawn.room));
    assert_eq!(boss.path.dynamic.as_ref().unwrap().subtile(), [x as u16, y as u16]);
    assert_eq!(cell(&area, origin), 0);
    assert_eq!(cell(&area, (x, y)), footprint);
    assert_eq!(observer_updates(&mut game), [ServerMessage::Reassign(s2c::Reassign {
        unit_type: 1, unit_id: spawn.guid, x: x as u16, y: y as u16, reassign: 1,
    })]);
    assert!(area.st.teleported.is_empty());
    advance_to(&mut area, &mut game, EVENT_END_ANIM);
    assert!(observer_updates(&mut game).is_empty());
    assert_eq!(area.st.units[BOSS as usize].seed, unit_seed);
    assert_eq!(area.ai_ext().rooms[&spawn.room].seed, room_seed);
    assert_eq!(area.st.combat.game_seed.words(), game_seed);
}
