//! Exercise monster AI decisions through the live area.
//!
//! Use installed monster tables with fixed room geometry, positions and seeds.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

use crate::data_source::DataSource;
use crate::egress::frame::{Client, Game};
use crate::egress::vitals::PlayerVitals;

use super::ai_view::{AiView, LiveObject, LiveRoom, OBJECT_BASE, SpawnRow, ai_id, sound_packet};
use super::{Area, Event, PlayerSpec, Rules, SpawnSpec, stat};
use crate::monster::ai::{AiHost, AiMonster, UnitId, mode};
use crate::monster::boundary::B;
use crate::monster::components::{MonsterRegion, RegionField};
use crate::monster::monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER, MonStatsTable};
use crate::monster::tables::{ANIMDATA_MEMBER, AnimData, MonClassTable};
use crate::live_handoff::{ClassTables, LiveGame};
use crate::seed::Seed;

#[path = "live_ai/act_two_tests.rs"]
mod act_two;
#[path = "live_ai/jerhyn_tests.rs"]
mod jerhyn;
#[path = "live_ai/curse_choice_tests.rs"]
mod curse_choice;
#[path = "live_ai/corpse_tests.rs"]
mod corpse;
#[path = "live_ai/deadline_tests.rs"]
mod deadline;
#[path = "live_ai/diablo_timer_tests.rs"]
mod diablo_timer;
#[path = "live_ai/diablo_portal_tests.rs"]
mod diablo_portal;
#[path = "live_ai/defiler_tests.rs"]
mod defiler;
#[path = "live_ai/level_context_tests.rs"]
mod level_context;
#[path = "live_ai/mon_spc_walk_tests.rs"]
mod mon_spc_walk;
#[path = "live_ai/group_seed_tests.rs"]
mod group_seed;
#[path = "live_ai/dead_preset_tests.rs"]
mod dead_preset;
#[path = "live_ai/mon_equip_tests.rs"]
mod mon_equip;
#[path = "live_ai/region_behavior_tests.rs"]
mod region_behavior;
#[path = "live_ai/level_difficulty_tests.rs"]
mod level_difficulty;
#[path = "live_ai/heading_tests.rs"]
mod heading;
#[path = "live_ai/flight_tests.rs"]
mod flight;
#[path = "live_ai/free_cell_tests.rs"]
mod free_cell;
#[path = "live_ai/state_filter_tests.rs"]
mod state_filters;
#[path = "live_ai/charge_count_tests.rs"]
mod charge_count;
#[path = "live_ai/shadow_callback_tests.rs"]
mod shadow_callbacks;
#[path = "live_ai/shadow_drain_tests.rs"]
mod shadow_drain;
#[path = "live_ai/catapult_tests.rs"]
mod catapult;
#[path = "live_ai/summit_and_siege_tests.rs"]
mod summit_and_siege;
#[path = "live_ai/colossal_tests.rs"]
mod colossal;
#[path = "live_ai/statue_room_tests.rs"]
mod statue_room;
#[path = "live_ai/kill_monster_tests.rs"]
mod kill_monster;
#[path = "live_ai/rescue_tests.rs"]
mod rescue;
#[path = "live_ai/wisp_tests.rs"]
mod wisp;
#[path = "live_ai/owner_path_tests.rs"]
mod owner_path;
#[path = "live_ai/path_replan_tests.rs"]
mod path_replan;
#[path = "live_ai/update_order_tests.rs"]
mod update_order;
#[path = "live_ai/pet_tests.rs"]
mod pet;
#[path = "live_ai/player_identity_tests.rs"]
mod player_identity;
#[path = "live_ai/departure_tests.rs"]
mod departure;
#[path = "live_ai/stat_set_tests.rs"]
mod stat_set;
#[path = "live_ai/overlay_tests.rs"]
mod overlay;
#[path = "live_ai/target_tests.rs"]
mod target;
#[path = "live_ai/hidden_target_tests.rs"]
mod hidden_target;
#[path = "live_ai/minion_tests.rs"]
mod minions;
#[path = "live_ai/monster_lookups_tests.rs"]
mod monster_lookups;

const SUPERUNIQUES_MEMBER: &str = r"data\global\excel\superuniques.bin";
const ROOM: u32 = 1;
/// The fixture room: subtiles 80..130 on both axes.
const RECT: [i32; 4] = [80, 80, 50, 50];
const ROOM_SEED: (u32, u32) = (0x5EED, 666);
const CLASSIC: LiveGame = LiveGame { difficulty: 0, expansion: false, multiplayer: true };
const EXPANSION: LiveGame = LiveGame { difficulty: 0, expansion: true, multiplayer: true };

/// AI indices used by the monster table.
const AI_NPC: i16 = 32;
const AI_IMP: i16 = 122;
const AI_CATAPULT_SPOTTER: i16 = 126;
const AI_NPC_BARB: i16 = 127;
const AI_GENERIC_SPAWNER: i16 = 129;
const AI_BAAL_THRONE: i16 = 134;
const CLASS_ZOMBIE: i32 = 5;
const CLASS_AKARA: i32 = 0x94;
const CLASS_ORMUS: i32 = 0xFF;
const CLASS_CAIN_TRISTRAM: i32 = 0x109;
const CLASS_KORIC: i32 = 0x21C;
const CLASS_BAAL: i32 = 0x22F;
/// Class transformation requires bit 1 of the fourth flag byte.
const TRANSFORM_FLAG: u8 = 2;

struct Installed {
    tables: ClassTables,
    monstats: Vec<u8>,
    monstats2: Vec<u8>,
    anim: Vec<u8>,
    superuniques: Vec<u8>,
}

fn installed() -> Installed {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
    let monstats = read(MONSTATS_MEMBER);
    let monstats2 = read(MONSTATS2_MEMBER);
    let anim = read(ANIMDATA_MEMBER);
    let superuniques = read(SUPERUNIQUES_MEMBER);
    let tables = ClassTables::read(&mut archives).unwrap();
    Installed { tables, monstats, monstats2, anim, superuniques }
}

struct Fixture<'a> {
    game: LiveGame,
    monsters: &'a [(i32, (i32, i32))],
    players: &'a [(i32, i32)],
    /// Classes the area has rules for without a unit.
    extra: &'a [i32],
    town: bool,
    region: MonsterRegion,
}

impl<'a> Fixture<'a> {
    fn new(game: LiveGame, monsters: &'a [(i32, (i32, i32))], players: &'a [(i32, i32)]) -> Self {
        Self { game, monsters, players, extra: &[], town: false, region: MonsterRegion::default() }
    }
}

impl Installed {
    fn table(&self) -> MonStatsTable {
        MonStatsTable::parse(&self.monstats, &self.monstats2).unwrap()
    }

    /// The classes whose MonStats.AI is `ai`.
    fn with_ai(&self, ai: i16) -> Vec<i32> {
        let table = self.table();
        (0..table.len() as i32).filter(|&c| table.ai(c).is_some_and(|row| row.ai == ai)).collect()
    }

    fn spawn_rows(&self) -> BTreeMap<i32, SpawnRow> {
        let anim = AnimData::parse(&self.anim).unwrap();
        let classes = MonClassTable::parse(&self.monstats, &self.monstats2, &anim).unwrap();
        (0..self.table().len() as i32)
            .filter_map(|id| classes.class(id).map(|c| (id, SpawnRow { size_x: c.size_x, spawn_col: c.spawn_col.unwrap_or(0) })))
            .collect()
    }

    fn rules(&self, class: i32, game: LiveGame) -> Rules {
        self.tables.rules(class, game).unwrap()
    }

    /// Players first (live 0..), then the monsters in order, all in one fixture room.
    fn area(&self, f: Fixture<'_>) -> Area {
        let mut rules: Vec<Rules> = Vec::new();
        for class in f.monsters.iter().map(|m| m.0).chain(f.extra.iter().copied()) {
            if !rules.iter().any(|r| r.class.id == class) {
                rules.push(self.rules(class, f.game));
            }
        }
        let primary = rules.remove(0);
        let clients = f.players.iter().enumerate().map(|(i, &pos)| client(i, pos)).collect();
        let game = Game { clients, ..Game::default() };
        let players: Vec<PlayerSpec> = (0..f.players.len()).map(player_spec).collect();
        let spawns: Vec<SpawnSpec> = f
            .monsters
            .iter()
            .enumerate()
            .map(|(i, &(class, (x, y)))| SpawnSpec {
                guid: 0x20 + i as u32,
                x,
                y,
                seed: (0x1000 + i as u32, 666),
                room: ROOM,
                class: Some(class),
                creation_level: None,
            })
            .collect();
        let mut area = Area::with_classes(primary, rules, &game, &players, &spawns, f.region);
        let level = if f.town { 1 } else { 2 };
        area.set_rooms([(ROOM, LiveRoom { rect: RECT, near: vec![ROOM], seed: Seed::from_words(ROOM_SEED.0, ROOM_SEED.1), town: f.town, los_draw: false, level, populated: true })]);
        area.set_monstats(self.table(), self.spawn_rows());
        area
    }
}

fn client(index: usize, position: (i32, i32)) -> Client {
    let unit = PlayerVitals {
        hitpoints: 0x400 << 8,
        max_life: 0x400 << 8,
        mana: 0x20 << 8,
        max_mana: 0x20 << 8,
        stamina: 0x80 << 8,
        max_stamina: 0x80 << 8,
        last_sent_hp_pct: 0x80,
        position: (position.0 as u32, position.1 as u32),
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    };
    Client {
        client_no: index as i32 + 1,
        guid: index as u32 + 1,
        class: 4,
        char_name: format!("Hook{index}").into_bytes(),
        account: b"qa-ai2".to_vec(),
        level: 1,
        party_id: 0xFFFF,
        near_rooms_active: true,
        unit: Some(unit),
        room: Some(ROOM),
        ..Client::default()
    }
}

fn player_spec(client: usize) -> PlayerSpec {
    PlayerSpec {
        client,
        strength: 30,
        dexterity: 20,
        armor_class: 10,
        tohit: 0,
        tohit_factor: 20,
        seed: (0x0BAD_F00D + client as u32, 666),
        vitality: 25,
        energy: 10,
        stats: &[],
    }
}

/// Run one live AI decision.
fn think(area: &mut Area, unit: UnitId) {
    area.with_ctx(|ctx| ctx.execute_ai(unit));
}

fn thinks(area: &Area, unit: UnitId) -> Vec<&'static str> {
    area.st.events.iter().filter_map(|e| if let Event::Think { unit: u, function, .. } = *e { (u == unit).then_some(function) } else { None }).collect()
}

fn modes(area: &Area, unit: UnitId) -> Vec<u32> {
    area.st.events.iter().filter_map(|e| if let Event::Mode { unit: u, mode, .. } = *e { (u == unit).then_some(mode) } else { None }).collect()
}

fn unported(area: &Area) -> Vec<&'static str> {
    area.st.events.iter().filter_map(|e| if let Event::Unported { what, .. } = *e { Some(what) } else { None }).collect()
}

fn calls_of(area: &Area, b: B) -> Vec<Vec<i32>> {
    area.st.ai.calls.iter().filter(|(c, _)| *c == b).map(|(_, a)| a.clone()).collect()
}

fn monster_ai(area: &mut Area, unit: UnitId) -> &mut AiMonster {
    area.st.units[unit as usize].ai.as_mut().expect("monster AI")
}

fn with_view<R>(area: &mut Area, unit: UnitId, f: impl FnOnce(&mut AiView<'_, '_>) -> R) -> R {
    area.with_ctx(|ctx| f(&mut AiView { ctx, unit }))
}

/// Two nearby monsters, with a candidate eligible for both resurrection and minion buffs.
fn alignment_pair() -> (Area, AiMonster) {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 0x1C5;
    rules.ai.base_id = 0x1C5;
    rules.ai.flags[1] |= 8;
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn, SpawnSpec { guid: 33, x: 104, ..spawn }]);
    let mut m = monster_ai(&mut area, 0).clone();
    m.id = ai_id(0);
    (area, m)
}

#[test]
fn siege_beast_checks_stomp_strictly_inside_the_fifth_skill_parameter() {
    use super::combat::{CombatRules, SkillRow};
    use crate::monster::ai::{AiParam, run_think};

    for (distance, casts) in [(11, true), (12, false)] {
        let (mut area, mut m) = alignment_pair();
        let mut stomp = SkillRow::default();
        stomp.param[3] = 6;
        stomp.param[4] = 12;
        area.st.combat.rules = Some(CombatRules { skills: vec![SkillRow::default(), stomp].into(), ..Default::default() });
        m.stats.skills[0] = 1;
        m.stats.sk_mode[0] = mode::SKILL1 as u8;
        m.stats.aip[4] = [100; 3];
        let p = AiParam { target: Some(ai_id(1)), distance, engaged: false };
        with_view(&mut area, 0, |v| assert!(run_think(v, &mut m, &p, "ThinkSiegeBeast")));
        assert_eq!(calls_of(&area, B::GetSkillByIdAndOwner).contains(&vec![m.id as i32, 1, -1]), casts);
    }
}

#[test]
fn live_ai_reads_duration_and_level_scaling_from_zero_based_skill_parameters() {
    use super::combat::{CombatRules, SkillRow};
    use crate::monster::ai_pet::skill_level_param;

    let (mut area, _) = alignment_pair();
    let mut skill = SkillRow::default();
    skill.param[..6].copy_from_slice(&[7, 11, 13, 2, 17, 3]);
    area.st.combat.rules = Some(CombatRules { skills: vec![skill].into(), ..Default::default() });
    with_view(&mut area, 0, |v| {
        assert_eq!(v.skill_param(0, 1), 11); // Bone Wall lifetime
        assert_eq!(skill_level_param(v, 0, 3, 2, 3), 17); // Death Sentry bolt speed
        assert_eq!(skill_level_param(v, 0, 3, 4, 5), 23); // Raven attack count
        assert_eq!(v.skill_param(-1, 4), 0);
        assert_eq!(v.skill_param(0, usize::MAX), 0);
    });
}

#[test]
fn greater_mummy_scan_skips_good_allies() {
    let (mut area, mut m) = alignment_pair();
    area.st.units[1].mode = mode::DEAD;
    for (live, eligible) in [(0, true), (1, false)] {
        for unit in [0, 1] {
            super::quest_hooks::set_alignment(&mut area.st, unit, live, false);
        }
        with_view(&mut area, 0, |v| {
            let other = ai_id(1);
            assert_eq!(v.call(B::IsAllyOf, &[m.id as i32, other as i32]), 1);
            let mut scan = [0; 10];
            scan[4] = 100;
            crate::monster::ai_act2::find_monster_to_resurrect(v, &mut m, other, &mut scan);
            assert_eq!(scan[0], if eligible { other as i32 } else { 0 });
            assert_eq!(scan[3], i32::from(eligible));
        });
    }
}

#[test]
fn overseer_buff_excludes_good_but_allows_neutral_casters() {
    for (live, buffs) in [(0, true), (1, false), (2, true)] {
        let (mut area, mut m) = alignment_pair();
        // Ownership keeps the minion eligible even when its caster is neutral.
        let owner = area.st.units[0].guid;
        let minion = &mut monster_ai(&mut area, 1).ai;
        minion.owner_ex_guid = owner;
        minion.owner_ex_type = crate::monster::ai::UNIT_MONSTER;
        super::quest_hooks::set_alignment(&mut area.st, 0, live, false);
        m.stats.skills[1] = -1;
        m.stats.skills[2] = 42;
        m.stats.sk_mode[2] = mode::SKILL1 as u8;
        m.stats.aip[2] = [100; 3];
        with_view(&mut area, 0, |v| {
            assert!(crate::monster::ai::run_think(v, &mut m, &Default::default(), "ThinkOverseer"));
        });
        let selected = calls_of(&area, B::GetSkillByIdAndOwner);
        assert_eq!(selected.contains(&vec![m.id as i32, 42, -1]), buffs, "live alignment {live}");
    }
}

#[test]
fn target_acquisition_leaves_good_monsters_vision_unchanged() {
    for (live, updates) in [(0, true), (1, false), (2, true)] {
        let (mut area, mut m) = alignment_pair();
        super::quest_hooks::set_alignment(&mut area.st, 0, live, false);
        area.st.combat.summon.switch_ai.insert(0, (2, area.st.units[1].guid));
        m.ai.flags = 0;
        m.vision = Some(Default::default());
        let target = with_view(&mut area, 0, |v| crate::monster::ai::find_best_target(v, &mut m, &mut Default::default()));
        assert_eq!(target, Some(ai_id(1)));
        assert_eq!(m.ai.flags & 8 != 0, updates);
        assert_eq!(m.vision.as_ref().unwrap().active(), updates);
    }
}

#[test]
fn spawn_vision_follows_the_supplied_entry_across_equal_grid_indices() {
    let (mut area, _) = alignment_pair();
    assert!(monster_ai(&mut area, 0).vision.is_none());
    let list = super::ai_view::LiveCoords {
        origin: [20, 20],
        entries: vec![(3, [100, 100, 105, 105]), (3, [105, 100, 110, 105])],
        cells: vec![0, 1],
        stride: 2,
    };
    area.replace_coord_lists([(0, list.clone())]);
    let spawn = SpawnSpec { guid: 34, x: 101, y: 102, seed: (1, 666), room: 0, class: None, creation_level: None };
    let next = SpawnSpec { guid: 35, x: 106, ..spawn };
    area.add_spawns(&Game::default(), &[spawn, next, SpawnSpec { guid: 36, x: 109, ..spawn }], 1);
    area.apply_monster_traits(&[super::MonsterTraits { guid: 36, spawn_coord: Some((0, 0)), ..Default::default() }]);
    let first = monster_ai(&mut area, 2).vision.clone().unwrap();
    first.set_active(true);
    assert!(!monster_ai(&mut area, 3).vision.as_ref().unwrap().active());
    assert!(monster_ai(&mut area, 4).vision.as_ref().unwrap().active());
    // Reusing a retired room slot must not reactivate its replacement.
    area.replace_coord_lists_in_range(0, 1, []);
    area.replace_coord_lists_in_range(0, 1, [(0, list)]);
    area.add_spawns(&Game::default(), &[SpawnSpec { guid: 37, ..spawn }], 1);
    assert!(!monster_ai(&mut area, 5).vision.as_ref().unwrap().active());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn generated_room_los_and_shared_spawn_vision_control_target_acquisition() {
    use crate::monster::ai::find_best_target;
    use crate::preset_resources::act1_town::moor_border::room_population::PopulationStart;
    use crate::world::generated::{MOOR_LEVEL, World, WorldSource};

    fn scan(area: &mut Area, unit: UnitId, m: &mut AiMonster) -> Option<UnitId> {
        m.id = ai_id(unit);
        with_view(area, unit, |view| find_best_target(view, m, &mut Default::default()))
    }

    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let start = PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    };
    let mut world = World::new(&source, stage, start, EXPANSION).unwrap();
    let mut map = world.map.take().unwrap();
    for outdoors in [true, false] {
        let room = world.rooms.iter().position(|r| {
            r.level >= MOOR_LEVEL && (!outdoors || r.level == MOOR_LEVEL)
                && (r.flags & 0x80000 != 0) == outdoors && r.size[0] >= 5 && r.size[1] >= 3
        }).expect("generated outdoor and indoor rooms");
        world.init_room_ex(&mut map, room).unwrap();
        let [tx, ty] = world.rooms[room].origin;
        let (x, y) = (tx * 5 + 6, ty * 5 + 7);
        // Force exact placement so the same horizontal sight line works on either terrain.
        let (guid, spawns) = world.spawn_quest_monster_at(&mut map, room, [x, y], CLASS_ZOMBIE, 1, -1, 0xc0).unwrap();
        assert_eq!(spawns.len(), 1);
        assert_eq!(guid, Some(spawns[0].guid));
        let mut player = client(0, (x + 12, y));
        player.room = Some(room as u32);
        let game = Game { clients: vec![player], ..Default::default() };
        let rules = source.classes.rules(CLASS_ZOMBIE, EXPANSION).unwrap();
        let mut area = Area::with_map(rules, Vec::new(), &game, &[player_spec(0)], &[], MonsterRegion::default(), map);
        let (table, rows) = source.classes.spawn_tables().unwrap();
        area.set_monstats(table, rows);
        world.push_rooms(&mut area);
        let slot = area.ai_ext().coord_lists[&(room as u32)].slot_at(x, y).unwrap();
        assert_eq!(world.spawn_traits[0].spawn_coord, Some((room as u32, slot)));
        area.add_spawns(&game, &spawns, 1);
        area.apply_monster_traits(&std::mem::take(&mut world.spawn_traits));
        let mut first = monster_ai(&mut area, 1).clone();
        let entry = first.vision.clone().expect("population spawn entry");
        assert!(!entry.active());
        for col in x..=x + 12 {
            *area.map_mut().cell_at_mut(col, y).unwrap() &= !4;
        }
        *area.map_mut().cell_at_mut(x + 6, y).unwrap() |= 4;
        with_view(&mut area, 1, |view| {
            assert_eq!(view.room_los_draw(room as u32), outdoors);
            assert!(view.collision_blocks(ai_id(1), ai_id(0), 4));
        });

        first.ai.flags = 0x40;
        assert_eq!(scan(&mut area, 1, &mut first), None);
        assert_eq!(first.ai.flags & 0x48, 0);
        assert_eq!(scan(&mut area, 1, &mut first), outdoors.then_some(ai_id(0)));
        assert!(!entry.active());
        if !outdoors {
            *area.map_mut().cell_at_mut(x + 6, y).unwrap() &= !4;
            assert_eq!(scan(&mut area, 1, &mut first), Some(ai_id(0)));
            assert!(entry.active());
            // A later spawn on the same tile sees the previous activation after a room refresh.
            world.push_rooms(&mut area);
            let peer = area.with_ctx(|ctx| {
                ctx.spawn_monster_at_room_pos(1, room as u32, (x + 2, y), CLASS_ZOMBIE, mode::NEUTRAL, -1, 0xc0)
            }).unwrap();
            let mut second = monster_ai(&mut area, peer).clone();
            assert!(second.vision.as_ref().unwrap().active());
            *area.map_mut().cell_at_mut(x + 6, y).unwrap() |= 4;
            second.ai.flags = 0x40;
            assert_eq!(scan(&mut area, peer, &mut second), None);
            assert!(entry.active());
            assert_eq!(scan(&mut area, peer, &mut second), Some(ai_id(0)));
            assert!(!entry.active());
            assert_eq!(scan(&mut area, 1, &mut first), Some(ai_id(0)));
            assert!(entry.active());
        }
        assert_eq!(first.ai.flags & 0x48, 8);
        map = std::mem::take(area.map_mut());
    }
}

#[test]
fn switch_target_scan_restores_the_original_alignment() {
    let (mut area, mut m) = alignment_pair();
    for (live, stat) in [(0, 0), (1, 2), (2, 1)] {
        super::quest_hooks::set_alignment(&mut area.st, 0, live, false);
        area.st.combat.summon.switch_ai.insert(0, (3, 0));
        with_view(&mut area, 0, |v| {
            assert_eq!(v.call(B::StatsGetAlignment, &[m.id as i32]), stat);
            crate::monster::ai_scan::find_switch_ai_target(v, &mut m, false, false);
            assert_eq!(v.alignment(m.id), live);
        });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn switch_target_probes_the_player_before_taking_a_nearby_bone_wall() {
    use crate::monster::ai::{AiParam, find_best_target};
    use crate::path::{TargetRef, UnitKind};

    const CLASS_BONE_WALL: i32 = 344;
    let monsters = [(CLASS_ZOMBIE, (100, 100)), (CLASS_BONE_WALL, (100, 105))];
    let mut area = installed().area(Fixture::new(CLASSIC, &monsters, &[(110, 100)]));
    area.st.ai.add_node(2, 9);
    let mut m = monster_ai(&mut area, 1).clone();
    m.id = ai_id(1);
    let previous = Some(TargetRef { kind: UnitKind::Monster, id: 2 });
    let path = area.st.units[1].path.dynamic.as_mut().unwrap();
    path.set_path_type(13);
    path.set_sp1(0x8123, 0x9234);
    for (blocked, expected, distance) in [(false, ai_id(0), 10), (true, ai_id(2), 5)] {
        area.st.units[1].path.dynamic.as_mut().unwrap().set_target(previous);
        if blocked {
            // Block every first step without obscuring either target or leaving a partial route.
            for x in 99..=101 {
                for y in 99..=101 {
                    if (x, y) != (100, 100) {
                        *area.st.map.cell_at_mut(x, y).unwrap() |= 1;
                    }
                }
            }
        }
        let mut p = AiParam::default();
        let target = with_view(&mut area, 1, |v| find_best_target(v, &mut m, &mut p));
        assert_eq!((target, p.distance), (Some(expected), distance));
        let path = area.st.units[1].path.dynamic.as_ref().unwrap();
        assert_eq!(path.saved_target, [110, 100]);
        assert_eq!(path.points == 0, blocked);
        assert_eq!(path.target_unit, None);
        assert_eq!(path.path_type, 13);
        assert_eq!(path.target, [0x8123, 0x9234]);
    }
}

#[test]
fn player_proxy_rejects_a_lone_low_threat_target() {
    use crate::monster::{ai_pet, ai_scan};

    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.ai.threat = 1;
    let game = Game { clients: vec![client(0, (100, 100))], ..Game::default() };
    let pet = SpawnSpec { guid: 32, x: 96, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let enemy = SpawnSpec { guid: 33, x: 104, ..pet };
    let mut area = Area::new(rules, &game, &[player_spec(0)], &[pet, enemy]);
    super::quest_hooks::set_alignment(&mut area.st, 1, 1, false);
    let mut m = monster_ai(&mut area, 1).clone();
    m.id = ai_id(1);
    with_view(&mut area, 1, |v| {
        let (player, enemy) = (ai_id(0), ai_id(2));
        v.set_unit_flags(enemy, v.unit_flags(enemy) | 4);
        let mut proxy = m.clone();
        proxy.id = player;
        assert!(ai_scan::is_valid_target(v, &proxy, enemy));
        assert_eq!(ai_pet::find_best_target_for(v, &mut m, player), None);
    });
    assert!(!calls_of(&area, B::AiGetSwitchAiParam1).contains(&vec![ai_id(0) as i32]));
}

#[test]
fn walking_history_samples_only_steps_past_both_thresholds() {
    let game = Game { clients: vec![client(0, (100, 100)), client(1, (110, 110))], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0), player_spec(1)], &[]);
    let history = |area: &mut Area, owner| with_view(area, 0, |v| v.player_position_history(ai_id(owner)));
    area.st.ai.history_tick_ms = Some(25);
    area.record_player_step(0, [100, 100]);
    area.st.ai.history_tick_ms = Some(26);
    area.sync_players_in(&game);
    // The first step also measures from the preceding (zero-filled) slot.
    area.record_player_step(0, [6, 3]);
    assert_eq!(history(&mut area, 0).0, 0);
    area.record_player_step(0, [100, 100]);
    area.record_player_step(1, [110, 110]);
    assert_eq!(history(&mut area, 1).1[0], (110, 110));

    area.st.ai.history_tick_ms = Some(51);
    area.record_player_step(0, [107, 100]);
    area.st.ai.history_tick_ms = Some(52);
    area.record_player_step(0, [106, 103]);
    assert_eq!(history(&mut area, 0).0, 1);
    // A rejected point does not restart the clock.
    area.st.ai.history_tick_ms = Some(53);
    area.record_player_step(0, [107, 100]);
    let (next, ring) = history(&mut area, 0);
    assert_eq!(next, 2);
    assert_eq!(&ring[..2], &[(100, 100), (107, 100)]);
}

#[test]
fn walking_history_includes_the_final_knockback_position() {
    use super::combat::pmode;
    use crate::path::DynamicPath;

    let mut game = Game { clients: vec![client(0, (100, 100))], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0)], &[]);
    area.st.ai.history_tick_ms = Some(100);
    // The path has reached its destination and has no points left to traverse.
    let player = &mut area.st.units[0];
    player.room = Some(0);
    player.mode = pmode::KNOCKBACK;
    player.path.dynamic = Some(Box::new(DynamicPath::new_player(107, 100, Some(0), 2)));
    let mut arrivals = Vec::new();
    area.move_units(&mut game, &mut arrivals);
    assert!(arrivals.is_empty());
    assert_eq!(area.st.units[0].mode, pmode::NEUTRAL);
    let (next, ring) = with_view(&mut area, 0, |v| v.player_position_history(ai_id(0)));
    assert_eq!((next, ring[0]), (1, (107, 100)));
}

#[test]
fn walking_history_wraps_and_measures_from_slot_nineteen() {
    let game = Game { clients: vec![client(0, (100, 100))], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0)], &[]);
    for i in 0..20u16 {
        area.st.ai.history_tick_ms = Some(26 * (u32::from(i) + 1));
        area.record_player_step(0, [100 + 7 * i, 100]);
    }
    area.st.ai.history_tick_ms = Some(546);
    area.record_player_step(0, [239, 103]);
    let (next, ring) = with_view(&mut area, 0, |v| v.player_position_history(ai_id(0)));
    assert_eq!(next, 0);
    assert_eq!(ring[19], (233, 100));
    area.record_player_step(0, [240, 100]);
    let (next, ring) = with_view(&mut area, 0, |v| v.player_position_history(ai_id(0)));
    assert_eq!(next, 1);
    assert_eq!(&ring[..2], &[(240, 100), (107, 100)]);
    assert_eq!(ring[19], (233, 100));
}

#[test]
fn walking_history_compares_the_wrapped_deadline_as_unsigned() {
    let game = Game { clients: vec![client(0, (100, 100))], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0)], &[]);
    area.st.ai.history_tick_ms = Some(u32::MAX - 10);
    area.record_player_step(0, [100, 100]);
    area.st.ai.history_tick_ms = Some(u32::MAX - 9);
    area.record_player_step(0, [107, 100]);
    area.st.ai.history_tick_ms = Some(15);
    area.record_player_step(0, [114, 100]);
    area.st.ai.history_tick_ms = Some(16);
    area.record_player_step(0, [115, 100]);
    let (next, ring) = with_view(&mut area, 0, |v| v.player_position_history(ai_id(0)));
    assert_eq!(next, 3);
    assert_eq!(&ring[..3], &[(100, 100), (107, 100), (115, 100)]);
}

#[test]
fn relocation_reveal_expires_on_the_first_callback_for_each_player() {
    use crate::unit_timers::TimerFamily::Player;

    let game = Game { clients: vec![client(0, (100, 100)), client(1, (110, 110))], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0), player_spec(1)], &[]);
    let reveal = |area: &mut Area, owner| with_view(area, 0, |v| v.player_reveal_coords(ai_id(owner)));
    assert_eq!(reveal(&mut area, 0), (0, 0));
    area.st.frame = 10;
    area.st.ai.history_tick_ms = Some(100);
    area.record_player_relocation(0, (120, 120));
    area.st.frame = 20;
    area.st.ai.history_tick_ms = Some(110);
    area.record_player_relocation(0, (121, 120));
    area.record_player_relocation(1, (110, 115));
    // A default cooldown shares the timer kind but has its own lifetime.
    area.with_ctx(|ctx| ctx.set_event_kind(0, 14, 75, 0, 0));
    let expiries: Vec<_> = area.timers.pending_delayed(Player)
        .filter_map(|(at, timer)| (timer.unit == 0 && timer.kind == 14 && timer.callback.is_some()).then_some(at))
        .collect();
    assert_eq!(expiries, [60, 70]);
    area.st.ai.history_tick_ms = Some(135);
    area.record_player_step(0, [129, 120]);
    area.st.ai.history_tick_ms = Some(136);
    area.record_player_step(0, [130, 120]);
    let (index, history) = with_view(&mut area, 0, |v| v.player_position_history(ai_id(0)));
    assert_eq!(index, 3);
    assert_eq!(&history[..3], &[(120, 120), (121, 120), (130, 120)]);

    area.st.frame = 59;
    area.dispatch_timer_families(59, &[Player]);
    assert_eq!(reveal(&mut area, 0), (121, 120));
    area.st.frame = 60;
    area.dispatch_timer_families(60, &[Player]);
    assert_eq!(reveal(&mut area, 0), (0, 0));
    assert_eq!(area.timers.pending_frame(Player, &0, 14), 75);
    assert_eq!(reveal(&mut area, 1), (110, 115));
    area.record_player_relocation(0, (116, 117));
    area.st.frame = 70;
    area.dispatch_timer_families(70, &[Player]);
    assert_eq!(reveal(&mut area, 1), (0, 0));
    assert_eq!(reveal(&mut area, 0), (116, 117));
    area.remove_player(0);
    assert_eq!(reveal(&mut area, 0), (0, 0));
    assert_eq!(area.timers.pending_frame(Player, &0, 14), 0);
}

#[test]
fn relocation_keeps_the_placement_party_poll_and_its_rearm() {
    use crate::unit_timers::TimerFamily::Player;

    let game = Game { frame: 5, clients: vec![client(0, (100, 100))], ..Game::default() };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0)], &[]);
    let polls = |area: &Area| {
        area.timers.pending_delayed(Player).filter_map(|(at, timer)| (timer.kind == 11).then_some(at)).collect::<Vec<_>>()
    };
    area.st.frame = 240;
    area.record_player_relocation(0, (110, 115));
    assert_eq!(polls(&area), [255]);
    area.st.frame = 255;
    area.dispatch_timer_families(255, &[Player]);
    assert_eq!(polls(&area), [285]);
    assert_eq!(area.timers.pending_frame(Player, &0, 14), 290);
}

#[test]
fn prisoner_prompt_uses_selected_client_and_player_adjacent_barricades() {
    use crate::monster::ai::run_think;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut selected = client(1, (103, 100));
    selected.room = Some(2);
    let game = Game { clients: vec![client(0, (125, 100)), selected], ..Game::default() };
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 0x216;
    let mut door = rules.clone();
    door.class.id = 0x1B2;
    let prisoner = SpawnSpec { guid: 0x8123_4567, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let barricade = SpawnSpec { guid: 0x21, x: 124, room: 3, class: Some(door.class.id), ..prisoner };
    let mut area = Area::with_classes(rules, vec![door], &game, &[player_spec(0), player_spec(1)], &[prisoner, barricade], MonsterRegion::default());
    let room = |near| LiveRoom { rect: RECT, near, seed: Seed::initial_default(), town: false, los_draw: false, level: 0x6F, populated: true };
    area.set_rooms([(ROOM, room(vec![ROOM, 2])), (2, room(vec![ROOM, 2, 3]))]);

    let mut npc = monster_ai(&mut area, 2).clone();
    npc.id = ai_id(2);
    let mut decide = |area: &mut Area, roll| {
        npc.seed = Seed::from_words(0, roll);
        with_view(area, 2, |v| assert!(run_think(v, &mut npc, &Default::default(), "ThinkWussie")));
        npc.seed.words()
    };
    area.st.units[3].mode = mode::DEAD;
    assert_eq!(decide(&mut area, 99), (0, 99), "a dead door near the player skips the draw");
    assert!(area.st.combat.direct.is_empty());
    area.st.units[3].mode = mode::DEATH;
    assert_eq!(decide(&mut area, 100), (100, 0), "a dying door allows the draw");
    assert!(area.st.combat.direct.is_empty());
    area.st.units[3].mode = mode::DEAD;
    area.st.units[3].room = Some(4);
    assert_eq!(decide(&mut area, 99), (99, 0));
    let expected = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: prisoner.guid });
    assert_eq!(area.st.combat.direct, [(1, expected.encode())]);
}

#[test]
fn warriv_turns_for_the_queued_animation_after_the_last_walk_wait() {
    check_queued_animation(0x9B, 0x34);
}

#[test]
fn charsi_clears_the_self_target_when_the_queued_animation_ends() {
    check_queued_animation(0x9A, 0x38);
}

fn check_queued_animation(class: i32, direction: u8) {
    use crate::unit_timers::TimerFamily::Monster;

    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = class;
    rules.ai.ai = AI_NPC;
    rules.monster_anims[mode::SKILL1 as usize].frames = 8;
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    // Arrive with one wait left on command 4 and a pending command 7 at the same spot.
    area.st.ai.new_cmd(0, [10, 100, 100, 0, 0]);
    area.st.ai.new_cmd(0, [7, mode::SKILL1 as i32, 100, 100, 4]);
    area.st.ai.new_cmd(0, [4, 100, 100, 1, 10]);
    area.st.units[0].mode = mode::WALK;
    area.with_ctx(|ctx| ctx.end_of_frame_ai_dispatch(0));
    assert_eq!(area.st.units[0].mode, mode::NEUTRAL);
    assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().new_direction, 0);
    assert_eq!(area.timers.pending_frame(Monster, &0, super::EVENT_AI_THINK), 10);

    area.st.frame = 10;
    area.dispatch_timer_families(10, &[Monster]);
    let path = area.st.units[0].path.dynamic.as_ref().unwrap();
    assert_eq!((path.direction, path.new_direction), (0, direction));
    assert_eq!(area.st.units[0].mode, mode::SKILL1);
    assert_eq!(area.st.units[0].target, Some(0));
    assert_eq!(path.target_unit, area.st.units[0].path_target_ref());
    assert_eq!(area.ai_ext().commands(0)[1], [7, 0, 100, 100, 4]);

    let end = area.timers.pending_frame(Monster, &0, super::EVENT_END_ANIM);
    assert!(end > 10);
    for frame in 11..=end {
        area.st.frame = frame as u32;
        area.dispatch_timer_families(frame, &[Monster]);
    }
    let npc = &area.st.units[0];
    let path = npc.path.dynamic.as_ref().unwrap();
    assert_eq!((npc.mode, npc.target), (mode::NEUTRAL, None));
    assert_eq!((path.target_unit, path.target), (None, [0, 0]));
    assert!(area.timers.pending_frame(Monster, &0, super::EVENT_AI_THINK) > end);
}

#[test]
fn monster_melee_skips_the_hit_roll_when_the_target_leaves_during_windup() {
    for departed in [false, true] {
        let mut area = crate::monster::live_tests::kill_award_area();
        area.with_ctx(|ctx| {
            let change = super::ModeChange { mode: mode::ATTACK1, target: Some(1), x: 0, y: 0, path_type: None };
            assert_eq!(ctx.lifecycle_transition(2, change, true), 1);
            assert_eq!(ctx.u(2).target, Some(1));
        });
        if departed {
            area.remove_player(1);
        }
        let seed = area.st.units[2].seed.words();
        area.with_ctx(|ctx| ctx.mon_process_skill_cast(2));
        let attacker = &area.st.units[2];
        let resolved = area.st.events.iter().any(|e| matches!(e, Event::Hit { attacker: 2, victim: 1, .. }));
        assert_eq!(resolved, !departed);
        if departed {
            assert_eq!(attacker.seed.words(), seed);
            assert_eq!(attacker.target, None);
            assert_eq!(attacker.path.dynamic.as_ref().unwrap().target_unit, None);
        } else {
            assert_ne!(attacker.seed.words(), seed);
        }
    }
}

#[test]
fn mode_changes_skip_path_updates_for_a_monster_without_a_dynamic_path() {
    let changes = [
        (mode::ATTACK1, Some(1), 0, 0),
        (mode::WALK, None, 110, 100),
        (mode::SKILL1, None, 104, 100),
        (mode::GET_HIT, Some(0), 0, 0),
        (mode::NEUTRAL, None, 106, 100),
        (mode::DEATH, None, 106, 100),
        (mode::KNOCKBACK, None, 106, 100),
    ];
    for (anim, target, x, y) in changes {
        let mut area = crate::monster::live_tests::kill_award_area();
        area.st.rules.class.mdt[0] |= 1 << 3;
        area.st.rules.class.mdt[1] |= 1 << (0xd - 8);
        area.with_ctx(|ctx| {
            if let Some(path) = ctx.um(2).path.dynamic.take() {
                path.remove_unit_collision(&mut ctx.st.map);
            }
            let change = super::ModeChange { mode: anim, target, x, y, path_type: None };
            ctx.lifecycle_transition(2, change, true);
            let unit = ctx.u(2);
            assert!(unit.path.dynamic.is_none());
            if anim != mode::GET_HIT {
                assert_eq!(unit.target, target);
            }
            assert_ne!(unit.mode, mode::KNOCKBACK, "{anim}: knockback needs a path");
            ctx.mode_update(2);
            ctx.walk_step(2);
            assert_eq!(ctx.mon_process_unit_movement(2), 2, "{anim}: movement ends without a path");
            assert!(ctx.u(2).path.dynamic.is_none());
        });
    }
}

#[test]
fn charge_refuses_a_monster_without_a_dynamic_path() {
    use super::combat::{CombatRules, SkillRow};
    const CHARGE: i32 = 107;
    let mut area = crate::monster::live_tests::kill_award_area();
    let mut skills = vec![SkillRow::default(); CHARGE as usize + 1];
    skills[CHARGE as usize] = SkillRow { srvstfunc: 31, flags: 1 << 8, ..Default::default() };
    area.st.combat.rules = Some(CombatRules { skills: skills.into(), ..Default::default() });
    area.with_ctx(|ctx| {
        if let Some(path) = ctx.um(2).path.dynamic.take() {
            path.remove_unit_collision(&mut ctx.st.map);
        }
        ctx.st.combat.current_skill.insert(2, CHARGE);
        assert_eq!(ctx.mon_start_current_skill(2), 0);
        assert!(ctx.u(2).path.dynamic.is_none());
    });
}

#[test]
fn animation_completion_keeps_a_live_external_target() {
    let rules = crate::monster::live_tests::fixture_rules();
    let game = Game { clients: vec![client(0, (104, 100))], ..Game::default() };
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    let mut area = Area::new(rules, &game, &[player_spec(0)], &[spawn]);
    area.with_ctx(|ctx| {
        let change = super::ModeChange { mode: mode::SKILL1, target: Some(0), x: 0, y: 0, path_type: None };
        ctx.lifecycle_transition(1, change, true);
        assert_eq!(ctx.u(1).mode, mode::SKILL1);
        ctx.end_animation(1);
    });
    let unit = &area.st.units[1];
    assert_eq!((unit.mode, unit.target), (mode::NEUTRAL, Some(0)));
    assert_eq!(unit.path.dynamic.as_ref().unwrap().target_unit, area.st.units[0].path_target_ref());
}

#[test]
fn town_npc_prompts_and_approaches_the_first_eligible_room_viewer() {
    use crate::quest::Quests;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.id = 0xFD; // Hratli
    rules.ai.ai = AI_NPC;
    rules.ai.flags[1] |= 2; // interact
    let mut game = Game { clients: vec![client(0, (103, 100)), client(1, (92, 100))], ..Default::default() };
    game.clients[0].room = Some(ROOM + 1);
    game.clients[0].adjacent_rooms = vec![ROOM + 1, ROOM];
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
    // The resident comes first in the unit list, but the neighboring viewer has the first client slot.
    let mut area = Area::new(rules, &game, &[player_spec(1), player_spec(0)], &[spawn]);
    let room = LiveRoom { rect: RECT, near: vec![ROOM, ROOM + 1], seed: Seed::initial_default(), town: true, los_draw: false, level: 75, populated: true };
    area.set_rooms([(ROOM, room)]);
    let mut quests = Quests::new(1, false, 0);
    for (index, client) in game.clients.iter().enumerate() {
        let player = quests.add_player(index, client.guid, client.class, client.party_id, [0; 48]);
        quests.players[player].client_act = 2;
        quests.on_player_join(player, 0, &mut area.st);
    }
    quests.drain();
    area.set_quests(quests);
    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: spawn.guid }).encode();
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.execute_ai(2); // Remember home.
        ctx.execute_ai(2);
    });
    assert_eq!(std::mem::take(&mut area.st.combat.direct), [(0, prompt.clone())]);
    assert_eq!(area.st.units[2].mode, mode::NEUTRAL);
    assert_eq!(area.timers.pending_frame(crate::unit_timers::TimerFamily::Monster, &2, super::EVENT_AI_THINK), 20);

    // Once the first client stops viewing the room, the NPC walks toward the other player.
    game.clients[0].adjacent_rooms.pop();
    area.with_game_ctx(Some(&mut game), |ctx| ctx.execute_ai(2));
    assert_eq!(area.st.combat.direct, [(1, prompt)]);
    assert_eq!(area.st.units[2].mode, mode::WALK);
}

/// A town NPC records home in command 10, checks quest interaction and follows map positions using
/// command 4.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn town_npc_runs_the_command_ring_map_ai_and_quest_interaction() {
    let data = installed();
    let table = data.table();
    assert_eq!(table.ai(CLASS_AKARA).unwrap().ai, AI_NPC, "Akara uses ThinkNpc");
    let interacts = table.ai(CLASS_AKARA).unwrap().flags[1] & 2 != 0;
    let mut area = data.area(Fixture { town: true, ..Fixture::new(CLASSIC, &[(CLASS_AKARA, (100, 100))], &[(108, 100)]) });
    let akara = 1;
    let home = (100, 100);
    let spot = (104, 96);
    area.set_map_ai(akara, vec![(1, spot.0, spot.1)]);

    think(&mut area, akara);
    assert_eq!(thinks(&area, akara), ["ThinkNpc"]);
    assert_eq!(area.ai_ext().commands(akara), vec![[10, home.0, home.1, 0, 0]], "command 10 holds the home position");

    // Later thinks: the 66% map-AI roll eventually walks to the map-AI spot.
    let mut walked = false;
    for _ in 0..40 {
        think(&mut area, akara);
        let ring = area.ai_ext().commands(akara);
        if ring.iter().any(|c| c[0] == 4) {
            assert_eq!(ring, vec![[4, spot.0, spot.1, 0xC, 10], [10, home.0, home.1, 0, 0]], "command 4 inserted before command 10");
            walked = true;
            break;
        }
    }
    assert!(walked, "map AI walk\n{:#?}", area.st.events);
    assert!(modes(&area, akara).contains(&mode::WALK), "the walk starts\n{:#?}", area.st.events);
    if interacts {
        assert!(calls_of(&area, B::QuestNpcWantsInteract).contains(&vec![ai_id(0) as i32, ai_id(akara) as i32]));
    }
    // A distant command 4 target continues the walk, increments the counter and consumes one
    // remaining step.
    area.st.units[akara as usize].mode = mode::NEUTRAL;
    area.st.units[akara as usize].pos = home;
    let counter = area.ai_ext().command_counter();
    think(&mut area, akara);
    assert_eq!(area.ai_ext().command_counter(), counter + 1);
    assert_eq!(area.ai_ext().commands(akara)[0], [4, spot.0, spot.1, 0xB, 10]);
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn flavie_prompts_busy_players_without_rolling_or_playing_the_greeting() {
    use crate::item::ground::{Loot, LootData};
    use crate::monster::ai::run_think;
    use crate::quest::Quests;
    use d2_gs::d2gs_messages::{ServerMessage, s2c};

    let mut area = installed().area(Fixture::new(CLASSIC, &[(0x10A, (100, 100))], &[(125, 100), (103, 100)]));
    let mut quests = Quests::new(1, false, 0);
    let player = quests.add_player(1, area.st.units[1].guid, 4, 0xFFFF, [0; 48]);
    quests.on_player_join(player, 0, &mut area.st);
    quests.drain();
    area.set_quests(quests);

    let mut flavie = monster_ai(&mut area, 2).clone();
    flavie.id = ai_id(2);
    let unit_id = area.st.units[2].guid;
    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id }).encode();
    let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 1, unit_id, sound: 0x12 }).encode();
    let check = |area: &mut Area, busy: bool, case: &str| {
        let mut npc = flavie.clone();
        npc.seed = Seed::from_words(0, 1); // The first draw would greet the nearby player.
        with_view(area, 2, |v| assert!(run_think(v, &mut npc, &Default::default(), "ThinkNavi")));
        assert_eq!(std::mem::take(&mut area.st.combat.direct), [(1, prompt.clone())], "{case}");
        assert_eq!(npc.seed.words(), if busy { (0, 1) } else { (1, 0) }, "{case}");
        assert_eq!(npc.ai.arg1, if busy { 0 } else { 0x3C }, "{case}");
        let unit = &area.st.units[2];
        assert_eq!(sound_packet(&area.st, unit, Some(1)), (!busy).then(|| sound.clone()), "{case}");
        assert_eq!(sound_packet(&area.st, unit, Some(0)), None, "{case}");
    };

    area.quests_mut().unwrap().players[player].cutscene_pending = true;
    check(&mut area, true, "quest cutscene before inventory is available");
    area.quests_mut().unwrap().players[player].cutscene_pending = false;

    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let mut loot = Loot::new(std::sync::Arc::new(LootData::load(&mut archives).unwrap()), 1);
    loot.place(&mut area.st.map, *b"hp1 ", (103, 100), ROOM, false, None).unwrap();
    let mut item = loot.take_from_ground(&mut area.st.map, 0);
    item.mode = crate::item::generate::mode::CURSOR;
    loot.inventory(1).items.push(item);
    area.st.loot = Some(loot);
    check(&mut area, true, "cursor item");
    let inv = area.st.loot.as_mut().unwrap().inventory(1);
    inv.items.clear();
    inv.interact = Some((2, 77));
    check(&mut area, true, "object interaction");
    let inv = area.st.loot.as_mut().unwrap().inventory(1);
    inv.interact = None;
    inv.cutscene_pending = true;
    check(&mut area, true, "inventory cutscene");
    let loot = area.st.loot.as_mut().unwrap();
    loot.inventory(1).cutscene_pending = false;
    loot.inventory(0).interact = Some((2, 77));
    check(&mut area, false, "only the distant player is busy");
}

/// Without quest flags Cain and Ormus fall back to ordinary NPC behavior. Cain reports his position
/// and Jerhyn runs without delay.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_npcs_read_the_fresh_game_quest_out_parameters() {
    let data = installed();
    let monsters = [(CLASS_CAIN_TRISTRAM, (100, 100)), (CLASS_ORMUS, (110, 110))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(120, 120)]));
    for unit in [1, 2] {
        think(&mut area, unit);
        think(&mut area, unit);
    }
    assert_eq!(calls_of(&area, B::Quest04GetCainPortalCoordinates), vec![Vec::<i32>::new()], "Cain's second think");
    assert_eq!(calls_of(&area, B::Quest20GetSerpentLocation), vec![Vec::<i32>::new()], "Ormus's second think");
    assert!(calls_of(&area, B::Quest04SetTristramActiveFlag).is_empty(), "no portal: no Tristram flag");
    assert!(calls_of(&area, B::Quest20ActivateSerpentObject).is_empty(), "no serpent: no activation");
    assert_eq!(thinks(&area, 1), ["ThinkNpc", "ThinkNpc"]);

    let cain = ai_id(1) as i32;
    assert_eq!(with_view(&mut area, 1, |v| v.quest_out(B::Quest04GetCainPosition, &[cain])), (1, [100, 100]));
    assert_eq!(with_view(&mut area, 1, |v| v.quest_out(B::QuestJerhynNpcAILogic, &[cain])), (0, [1, 0]));
    assert_eq!(with_view(&mut area, 1, |v| v.quest_out(B::Quest33GetAnyaOrPortalCoords, &[cain])), (0, [0, 0]));
}

/// Two players in the Plains of Despair. The second has already finished the quest.
fn izual_quests() -> crate::quest::Quests {
    use crate::quest::{Quests, qs, real};

    let mut q = Quests::new(1, true, 0);
    q.picked = true;
    for client in 0..2 {
        let player = q.add_player(client, client as u32 + 1, 4, u16::MAX, [0; 48]);
        q.players[player].level = Some(105);
        q.players[player].room = Some(ROOM);
        q.players[player].client_act = 3;
    }
    q.qset(1, real::FALLEN_ANGEL, qs::COMPLETED);
    q
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn izual_first_combat_decision_sends_the_quest_update_once() {
    use crate::quest::{int, quest_state};

    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(0x100, (100, 100))], &[(106, 100), (120, 100)]));
    let izual = 2;
    let mut q = izual_quests();
    let index = q.find(int::FALLEN_ANGEL).unwrap();
    q.list[index].state = 3;
    q.list[index].prev = 1;
    q.list[index].packet_flags = 1;
    area.set_quests(q);

    // The boss greeting has played. A queued delay keeps both decisions out of skill selection.
    monster_ai(&mut area, izual).ai.set(0x10);
    for _ in 0..2 {
        monster_ai(&mut area, izual).ai.arg1 = 10;
        think(&mut area, izual);
        assert_eq!(area.st.combat.direct, [(0, quest_state(int::FALLEN_ANGEL, 0, 2, 0))]);
    }
    assert_eq!(thinks(&area, izual), ["ThinkIzual", "ThinkIzual"]);
    assert_eq!(calls_of(&area, B::Quest26NotifyIzualKilledToPlayers).len(), 1);
    let quest = &area.quests().unwrap().list[index];
    assert_eq!((quest.state, quest.prev, quest.packet_flags), (3, 2, 0));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn izual_spirit_waits_for_dialogue_and_player_clearance_before_completion_sound() {
    use crate::quest::{Request, Target, int, qs, real, unit};

    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(0x196, (100, 100))], &[(120, 100), (100, 120)]));
    let spirit = 2;
    let mut q = izual_quests();
    let index = q.find(int::FALLEN_ANGEL).unwrap();
    q.list[index].state = 4;
    q.list[index].prev = 3;
    q.qset(0, real::FALLEN_ANGEL, qs::JUST_COMPLETED);
    q.qset(0, real::FALLEN_ANGEL, qs::REWARD_AWAITS);
    area.set_quests(q);

    think(&mut area, spirit);
    assert_eq!(thinks(&area, spirit), ["ThinkNpcStationary"]);
    assert_eq!(calls_of(&area, B::Quest26CheckIzualNearPlayer), [vec![ai_id(spirit) as i32]]);
    assert!(area.quests().unwrap().requests.is_empty(), "no dialogue yet");

    area.st.units[0].pos = (104, 100);
    think(&mut area, spirit);
    assert_eq!(calls_of(&area, B::Quest26CheckIzualNearPlayer).len(), 1, "the player still needs dialogue");
    let npc = Target { guid: area.st.units[spirit as usize].guid, class: 0x196, unit_type: unit::MONSTER, ..Target::default() };
    area.with_quests(|q, seeds| q.on_npc_gossip(0, Some(npc), 0x2A3, seeds));
    area.st.units[0].pos = (120, 100);

    // Both footprints are two subtiles wide. Even the finished player blocks departure at gap 4.
    area.st.units[1].pos = (106, 100);
    think(&mut area, spirit);
    assert_eq!(calls_of(&area, B::Quest26CheckIzualNearPlayer).len(), 2);
    assert!(area.quests().unwrap().requests.is_empty());

    area.st.units[1].pos = (107, 100);
    think(&mut area, spirit);
    assert_eq!(calls_of(&area, B::Quest26PlayIzualCompleteSoundToAll).len(), 1);
    assert_eq!(area.quests().unwrap().requests, [Request::Sound { client: 0, sound: 0x4A, only_self: true }]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn act_three_npcs_consume_their_quest_actions_after_dialogue() {
    use crate::quest::{QuestItem, Quests, Request, Target, a3q3, a3q5, code, int, qs, real, unit};

    const ALKOR: i32 = 0xFE;
    let data = installed();
    let monsters = [(CLASS_ORMUS, (100, 100)), (ALKOR, (110, 110))];
    let mut area = data.area(Fixture { town: true, ..Fixture::new(CLASSIC, &monsters, &[(105, 105)]) });
    let mut q = Quests::new(1, false, 0);
    let player = q.add_player(0, 1, 4, u16::MAX, [0; 48]);
    q.players[player].level = Some(0x4B);
    let blade = q.find(int::BLADE).unwrap();
    let bird = q.find(int::GOLDEN_BIRD).unwrap();
    q.list[blade].sp.a3q3.blade_item_count = 1;
    q.list[bird].sp.a3q4.bird_item_count = 1;
    q.qset(player, real::BLADE, qs::STEP5);
    let altar = Target { guid: 70, unit_type: unit::OBJECT, x: 108, y: 100, room: Some(ROOM), ..Target::default() };
    q.units.insert(altar.unit(), altar);
    a3q3::init_altar(&mut q, altar, 0x580);
    for (npc, item, message) in [(1, code(b"g33 "), 0x24B), (2, code(b"g34 "), 0x216)] {
        let target = area.st.quest_target(npc);
        q.players[player].items.push(QuestItem { code: item, ..QuestItem::default() });
        q.on_npc_gossip(player, Some(target), message, &mut area.st);
        q.end_npc_interaction(player, target, &mut area.st);
    }
    assert_eq!(a3q3::serpent_location(&q), Some((108, 100)));
    assert!(a3q5::golden_bird_dropped(&q));
    q.requests.clear();
    area.set_quests(q);

    // Both NPCs establish home before checking their pending actions.
    for npc in [1, 2] {
        think(&mut area, npc);
        think(&mut area, npc);
        assert_eq!(thinks(&area, npc), ["ThinkNpc", "ThinkNpc"]);
    }
    let q = area.quests().unwrap();
    assert!(!a3q5::golden_bird_dropped(q));
    assert!(q.qget(player, real::GOLDEN_BIRD, qs::REWARD_AWAITS));
    assert_eq!(a3q3::serpent_location(q), Some((108, 100)), "Ormus is still walking");
    assert!(q.requests.is_empty());

    area.with_ctx(|ctx| ctx.relocate_monster(1, 105, 100));
    area.st.units[1].mode = mode::NEUTRAL;
    think(&mut area, 1);
    let q = area.quests().unwrap();
    assert_eq!(a3q3::serpent_location(q), None);
    assert_eq!(q.list[blade].sp.a3q3.quest_stage, 2);
    let unit = altar.unit();
    assert_eq!(q.requests, [Request::SetMode { unit, mode: 1 }, Request::SetEvent { unit, event: 1, delay: 6 }]);
    assert_eq!(calls_of(&area, B::Quest20ActivateSerpentObject).len(), 1);
    assert_eq!(calls_of(&area, B::Quest21ClearGoldenBirdQuestFlag).len(), 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dark_wanderer_checks_the_path_once_and_arms_one_portal_timer() {
    use crate::quest::{Quests, Request, Spawn, int};

    let data = installed();
    let mut area = data.area(Fixture::new(CLASSIC, &[(0x170, (100, 120))], &[(107, 114)]));
    let mut q = Quests::new(1, false, 0);
    let index = q.find(int::UNKNOWN_DUPLICATE1).unwrap();
    let wanderer = &mut q.list[index].sp.a3q7;
    wanderer.has_spawn_coords = true;
    wanderer.x = 100;
    wanderer.y = 120;
    area.set_quests(q);

    // The line to y=100 is blocked, but the shorter line to y=109 is clear.
    *area.st.map.cell_at_mut(100, 105).unwrap() |= 1;
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkDarkWanderer"]);
    assert_eq!(monster_ai(&mut area, 1).ai.arg0, 2);
    let q = area.quests().unwrap();
    let wanderer = &q.list[index].sp.a3q7;
    assert!(wanderer.coords_adjusted);
    assert_eq!((wanderer.x, wanderer.y), (100, 109));
    assert!(q.timers.is_empty());

    area.with_ctx(|ctx| ctx.relocate_monster(1, 100, 109));
    area.st.units[1].mode = mode::NEUTRAL;
    let target = area.st.quest_target(1);
    area.quests_mut().unwrap().units.insert(target.unit(), target);
    think(&mut area, 1);
    let timer = B::Quest24StartDarkWandererPortalTimer;
    assert_eq!(calls_of(&area, timer), [vec![ai_id(1) as i32]]);
    with_view(&mut area, 1, |v| v.call(timer, &[ai_id(1) as i32]));
    let q = area.quests().unwrap();
    let wanderer = &q.list[index].sp.a3q7;
    assert!(wanderer.timer_started);
    assert_eq!(wanderer.wanderer_guid, target.guid);
    assert_eq!(q.timers.len(), 1);
    assert_eq!((q.timers[0].quest, q.timers[0].timeout), (int::UNKNOWN_DUPLICATE1, 2));
    area.with_quests(|q, seeds| {
        for _ in 0..3 {
            q.process_timers(seeds);
        }
        assert!(q.list[index].sp.a3q7.portals_spawned);
        assert!(q.timers.is_empty());
        assert!(q.requests.iter().any(|r| matches!(r, Request::Spawn(Spawn::Found { inner, .. })
            if matches!(**inner, Spawn::Object { class: 0x83, .. }))));
    });
}

#[test]
fn anya_and_nihlathak_thinks_use_live_quest_progress_once() {
    use crate::quest::{Quests, int, quest_state};

    let mut anya = crate::monster::live_tests::fixture_rules();
    anya.class.id = 0x20F;
    anya.ai.ai = 31;
    let mut boss = anya.clone();
    boss.class.id = 0x20E;
    boss.ai.ai = 128;
    let spawn = SpawnSpec { guid: 70, x: 100, y: 101, seed: (1, 666), room: 0, class: None, creation_level: None };
    let other = SpawnSpec { guid: 71, x: 115, class: Some(boss.class.id), ..spawn };
    let mut area = Area::with_classes(anya, vec![boss], &Game::default(), &[], &[spawn, other], MonsterRegion::default());
    let mut q = Quests::new(1, true, 0);
    let player = q.add_player(0, 7, 0, 0xFFFF, [0; 48]);
    q.players[player].level = Some(0x72);
    let ice = q.find(int::PRISON_OF_ICE).unwrap();
    area.set_quests(q);

    think(&mut area, 0);
    let data = &area.quests().unwrap().list[ice].sp.a5q3;
    assert!(data.anya_position_valid);
    assert_eq!(data.anya_position, (100, 101));
    assert!(calls_of(&area, B::Quest33StartAnyaRescuePhase).is_empty());
    for _ in 0..2 {
        think(&mut area, 0);
        think(&mut area, 1);
    }
    assert_eq!(area.ai_ext().commands(0), [[3, 103, 104, 1, 0]], "still frozen, no walk attempts");
    assert_eq!(area.st.combat.direct, [
        (0, quest_state(int::PRISON_OF_ICE, 0, 2, 0)),
        (0, quest_state(int::BETRAYAL, 0, 3, 0)),
    ]);

    let coords = |area: &mut Area| with_view(area, 0, |v| v.quest_out(B::Quest33GetAnyaOrPortalCoords, &[ai_id(0) as i32]));
    assert_eq!(coords(&mut area), (0, [0, 0]));
    area.st.units[0].pos = (103, 104);
    area.quests_mut().unwrap().list[ice].sp.a5q3.anya_state = 1;
    assert_eq!(coords(&mut area), (1, [103, 104]));
    area.quests_mut().unwrap().list[ice].sp.a5q3.anya_portal_created = true;
    assert_eq!(coords(&mut area), (1, [100, 101]));
}

/// An unlisted barbarian NPC joins the head of table 8.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn npc_barbarian_joins_the_unit_node_table() {
    let data = installed();
    let barb = *data.with_ai(AI_NPC_BARB).first().expect("an NpcBarb class");
    let monsters = [(barb, (100, 100)), (barb, (104, 100))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(120, 100)]));
    think(&mut area, 1);
    assert_eq!(area.ai_ext().node_table(8), [1]);
    think(&mut area, 2);
    assert_eq!(area.ai_ext().node_table(8), [2, 1], "head first");
    think(&mut area, 1);
    assert_eq!(calls_of(&area, B::AddNodeToTable), vec![vec![2, 0, 8], vec![3, 0, 8]], "only while the index is 0xB");
    assert_eq!(with_view(&mut area, 1, |v| v.node_table_index(ai_id(1))), 8);
    assert_eq!(thinks(&area, 1), ["ThinkNpcBarb", "ThinkNpcBarb"]);

    area.st.units[1].mode = mode::DEATH;
    assert_eq!(with_view(&mut area, 2, |v| v.unit_node_chain(8)), vec![ai_id(2)]);
    assert_eq!(with_view(&mut area, 2, |v| v.node_table_index(ai_id(1))), 0xB);
}

/// Multi-act hosting: when the player of node table 0 is outside the active act, the table is
/// empty. Its summons must not become the head, because the scans assert a player head and skip
/// the whole table on the head's act (`ai.rs` player node table scan, `ai_act4.rs`
/// `select_target_with`).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_player_outside_the_active_act_empties_its_node_table() {
    let data = installed();
    let barb = *data.with_ai(AI_NPC_BARB).first().expect("an NpcBarb class");
    let mut area = data.area(Fixture::new(EXPANSION, &[(barb, (100, 100))], &[(120, 100)]));
    let player = area.st.units.iter().find(|u| u.kind == 0).expect("fixture player").id;
    area.st.combat.summon.player_nodes.insert(0, vec![1]);
    let rooms = area.st.map.rooms.len();
    area.st.map.room_acts = vec![0; rooms];
    area.st.map.active_act = Some(0);
    assert_eq!(with_view(&mut area, 1, |v| v.unit_node_chain(0)), vec![ai_id(player), ai_id(1)], "player head, then the summon");
    area.st.units[player as usize].room = None;
    assert_eq!(with_view(&mut area, 1, |v| v.unit_node_chain(0)), Vec::<UnitId>::new(), "no summon-headed table");
}

/// A boss below 30% life with flag 0x20 tries to teleport. Draw x before y from the room seed.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hurt_boss_teleports_to_a_room_seed_spawn_point() {
    let data = installed();
    let mut area = data.area(Fixture::new(CLASSIC, &[(CLASS_ZOMBIE, (100, 100))], &[(104, 100)]));
    let zombie = 1;
    monster_ai(&mut area, zombie).ai.flags |= 0x20;
    area.st.units[zombie as usize].set(stat::HITPOINTS, 1 << 8);
    let mut found = None;
    for _ in 0..400 {
        area.st.units[zombie as usize].mode = mode::NEUTRAL;
        let before = area.ai_ext().rooms[&ROOM].seed.clone();
        area.st.ai.calls.clear();
        let events = area.st.events.len();
        think(&mut area, zombie);
        if let Some(args) = calls_of(&area, B::SpawnFindRandomPositionForMonster).first() {
            found = Some((before, args.clone(), area.st.events[events..].to_vec()));
            break;
        }
    }
    let (before, args, events) = found.expect("the 15% teleport roll within 400 thinks");
    let base = i32::from(data.table().ai(CLASS_ZOMBIE).unwrap().base_id);
    assert_eq!(args, vec![ROOM as i32, 0, base, 0]);
    let mut seed = before;
    let [x0, y0, w, h] = RECT;
    let x = seed.draw_below(w - 1) as i32 + x0 + 1;
    let y = seed.draw_below(h - 1) as i32 + y0 + 1;
    for _ in 0..3 {
        seed.draw();
    }
    assert_eq!(area.ai_ext().rooms[&ROOM].seed, seed, "two draws for the point, three in the probe");
    assert!(events.iter().any(|e| matches!(*e, Event::Mode { unit, mode: 4, .. } if unit == zombie)), "teleport cast to ({x}, {y})\n{events:#?}");
    assert_eq!(area.st.units[zombie as usize].target, None, "the cast names a point");
}

#[test]
fn boss_teleport_heals_before_cast_without_changing_the_rolls() {
    use crate::monster::ai_special::check_if_boss_needs_to_teleport;
    use crate::monster::hit::STATE_PREVENTHEAL;

    // Both seeds pass the teleport rolls. The heal rolls are 24 and 25 respectively.
    let hp = (1 << 8) + 32;
    let cap = (4 << 8) + 128;
    for (seed, max, prevent, heal) in [
        (2358, 8 << 8, false, 4 << 8),
        (2358, cap, false, cap - hp),
        (2358, cap, true, 0),
        (244, cap, false, 0),
    ] {
        let mut rules = crate::monster::live_tests::fixture_rules();
        rules.ai.base_id = rules.class.id as i16;
        rules.class.spawn_col = Some(0);
        let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: ROOM, class: None, creation_level: None };
        let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
        let mut room_seed = Seed::from_words(ROOM_SEED.0, ROOM_SEED.1);
        area.set_rooms([(ROOM, LiveRoom { rect: RECT, near: vec![ROOM], seed: room_seed.clone(), town: false, los_draw: false, level: 2, populated: true })]);
        for _ in 0..5 {
            room_seed.draw();
        }
        let boss = &mut area.st.units[0];
        boss.set(stat::LEVEL, 4);
        boss.set(stat::MAXHP, max);
        boss.set(stat::HITPOINTS, 1 << 8);
        boss.item_stats.insert(stat::HITPOINTS << 16, 32);
        boss.states.set(&area.st.rules.states, STATE_PREVENTHEAL, prevent);
        let mut m = monster_ai(&mut area, 0).clone();
        m.id = ai_id(0);
        m.ai.flags |= 0x20;
        m.seed = Seed::from_initial(seed);
        let mut expected = m.seed.clone();
        for _ in 0..3 {
            expected.draw();
        }
        area.st.ai.calls.clear();
        assert!(with_view(&mut area, 0, |v| check_if_boss_needs_to_teleport(v, &mut m, &Default::default())));
        assert_eq!(m.seed, expected, "Prevent Heal is checked after the heal roll");
        assert_eq!(area.ai_ext().rooms[&ROOM].seed, room_seed, "only the position and spawn probe use the room seed");
        assert_eq!(area.st.units[0].stat(stat::HITPOINTS), hp + heal);
        assert_eq!(m.mode, mode::ATTACK1);

        let me = m.id as i32;
        let mut calls = Vec::new();
        if heal != 0 {
            calls.push((B::StatsGetCurrentStat, vec![me, stat::LEVEL as i32, 0]));
            calls.push((B::StatsGetCurrentStat, vec![me, stat::HITPOINTS as i32, 0]));
            calls.push((B::StatListGetMaxLifeFromUnit, vec![me]));
            calls.push((B::StatListAddUnitStat, vec![me, stat::HITPOINTS as i32, heal, 0]));
        }
        calls.push((B::GetSkillByIdAndOwner, vec![me, 184, -1]));
        let actual: Vec<_> = area.st.ai.calls.iter()
            .filter(|(b, _)| matches!(b, B::StatsGetCurrentStat | B::StatListGetMaxLifeFromUnit | B::StatListAddUnitStat | B::GetSkillByIdAndOwner))
            .cloned()
            .collect();
        assert_eq!(actual, calls);
    }
}

/// The throne's first wave uses the first superunique row with index 0x3D.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_throne_wave_names_its_super_unique_and_sounds() {
    let data = installed();
    let throne = *data.with_ai(AI_BAAL_THRONE).first().expect("a BaalThrone class");
    let mut area = data.area(Fixture::new(EXPANSION, &[(throne, (100, 100))], &[(125, 125)]));
    area.set_super_uniques(&data.superuniques);
    // The raw records: count, then 0x34 bytes with Class at 4 and hcIdx at 8.
    let su = &data.superuniques;
    let word = |at: usize| i32::from_le_bytes(su[at..at + 4].try_into().unwrap());
    let row = (0..word(0) as usize).find(|&i| word(4 + i * 0x34 + 8) == 0x3D).expect("hcIdx 0x3D");
    let class = word(4 + row * 0x34 + 4);

    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkBaalThrone"]);
    assert_eq!(calls_of(&area, B::ServerUnitQueuePacket0xA4).first(), Some(&vec![ai_id(1) as i32, class]));
    let ai = &area.st.units[1].ai.as_ref().unwrap().ai;
    assert_eq!((ai.arg1 & 1, ai.arg2), (1, area.st.frame as i32 + 0xFA));
    let unit = area.st.units[1].clone();
    let mut want = vec![0x2C, 1];
    want.extend_from_slice(&unit.guid.to_le_bytes());
    want.extend_from_slice(&0x10u16.to_le_bytes());
    assert_eq!(sound_packet(&area.st, &unit, Some(0)), Some(want));
}

/// After wave five the throne enters Neutral and advertises Baal's class to new and existing observers.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn baal_throne_transforms_into_baal() {
    use crate::monster::ai::UNIT_MONSTER;
    use crate::monster::states::{delta_packets, list_packet, send_width};
    use d2_gs::unit_states::{StateMessage, StateStat, decode_state_message};

    let data = installed();
    let table = data.table();
    assert_ne!(table.ai(CLASS_BAAL).unwrap().flags[3] & TRANSFORM_FLAG, 0, "Baal's row allows the transform");
    let throne = *data.with_ai(AI_BAAL_THRONE).first().unwrap();
    let setup = || data.area(Fixture { extra: &[CLASS_BAAL], ..Fixture::new(EXPANSION, &[(throne, (100, 100))], &[(125, 125)]) });
    let mut area = setup();
    let mut direct = setup();
    assert_eq!(direct.with_ctx(|ctx| super::ai_view::transform_monster_class(ctx, 1, CLASS_BAAL, 1)), 1);
    let expected_seed = direct.st.units[1].seed.words();
    assert_ne!(expected_seed, area.st.units[1].seed.words());
    let guid = area.st.units[1].guid;
    area.st.units[1].states.clear_changes();
    let ai = &mut monster_ai(&mut area, 1).ai;
    ai.arg0 = 5;
    ai.arg1 = 1;
    think(&mut area, 1);
    let unit = &area.st.units[1];
    assert_eq!(unit.class_id, CLASS_BAAL);
    let monster = unit.ai.as_ref().unwrap();
    assert_eq!(monster.class_id, CLASS_BAAL);
    assert_eq!(unit.seed.words(), expected_seed);
    assert_eq!(monster.seed.words(), expected_seed);
    assert_eq!(monster.stats.ai, table.ai(CLASS_BAAL).unwrap().ai);
    assert!(modes(&area, 1).contains(&mode::NEUTRAL), "ChangeAnimMode(unit, 1)");
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));

    assert!(unit.states.get(142));
    assert_eq!(unit.states.lists.iter().filter(|list| list.state == 142).count(), 1);
    let list = &unit.states.lists[unit.states.by_state(142).expect("class-change list")];
    assert_eq!((list.owner_type, list.owner_guid), (UNIT_MONSTER, guid));
    assert_eq!((list.flags, list.timeout), (0, 0));
    assert_eq!(list.stats, [(355 << 16, CLASS_BAAL)]);

    let rules = &area.st.rules.states;
    let decode = |packet: &[u8]| {
        let (message, len) = decode_state_message(packet, |stat| send_width(rules, stat)).unwrap();
        assert_eq!(len, packet.len());
        message
    };
    let stats = vec![StateStat { stat: 355, param: 0, value: CLASS_BAAL }];
    let full = list_packet(unit.kind as u8, unit.guid, &unit.states, rules);
    let StateMessage::All { unit_type, unit_id, states } = decode(&full) else { panic!("expected full state list") };
    assert_eq!((unit_type, unit_id), (UNIT_MONSTER as u8, guid));
    assert!(states.contains(&(142, Some(stats.clone()))), "{states:?}");
    let deltas = delta_packets(unit.kind as u8, unit.guid, &unit.states, rules);
    let expected = StateMessage::Set { unit_type: UNIT_MONSTER as u8, unit_id: guid, state: 142, stats };
    assert!(deltas.iter().any(|packet| decode(packet) == expected), "missing {expected:?}");
}

impl Area {
    pub(crate) fn stage_mutual_attacks(&mut self, a: UnitId, b: UnitId) {
        for (actor, target) in [(a, b), (b, a)] {
            let unit = &mut self.st.units[actor as usize];
            unit.mode = mode::ATTACK1;
            unit.target = Some(target);
        }
    }
}

/// Both players see the monster in room 2. Only the first sees the target in room 1.
fn mode_observers() -> (Game, Area) {
    let mut game = Game { clients: vec![client(0, (94, 100)), client(1, (106, 100))], ..Game::default() };
    game.clients[0].adjacent_rooms = vec![2];
    game.clients[1].room = Some(3);
    game.clients[1].adjacent_rooms = vec![2];
    let spawn = SpawnSpec { guid: 0x20, x: 100, y: 100, seed: ROOM_SEED, room: 2, class: None, creation_level: None };
    let area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[player_spec(0), player_spec(1)], &[spawn]);
    (game, area)
}

#[test]
fn lightning_burst_marks_health_and_hit_recovery_until_suppressed() {
    use super::combat::{summon::montype, umod::UmodPhase};

    let (game, mut area) = mode_observers();
    area.st.init_mark = area.st.units.len();
    area.st.combat.summon.mon_type.insert(2, montype::UNIQUE);
    area.st.combat.summon.umods.insert(2, vec![17]);
    let monster = &mut area.st.units[2];
    monster.set(stat::MAXHP, 100 << 8);
    monster.set(stat::HITPOINTS, 50 << 8);
    monster.upgrade_life = true;
    monster.do_update = true;
    monster.mode = mode::GET_HIT;

    // A second trigger inside the cooldown clears the marker even on a lightning-enchanted unique.
    for (frame, expected) in [(10, 0xBF), (19, 0x3F), (20, 0xBF)] {
        area.st.frame = frame;
        area.with_ctx(|ctx| ctx.umod_dispatch(2, UmodPhase::Event));
        let packets = area.monster_update(&game, 0, 2, Some(0));
        let hit = packets.iter().find(|p| p[0] == 0x69).unwrap();
        let health = packets.iter().find(|p| p[0] == 0x0C).unwrap();
        assert_eq!((hit[10], health[8]), (expected, expected));
        assert_eq!(area.st.units[2].stat(stat::LAST_SENT_HP_PCT), 64);
    }
}

#[test]
fn monster_updates_hide_self_until_animation_completion() {
    use d2_gs::d2gs_messages::ServerMessage;
    use d2_gs::monsters::{MonsterPacket, decode};
    use d2_gs::skill_casts::CastPacket;

    let (game, mut area) = mode_observers();
    area.with_ctx(|ctx| {
        ctx.um(2).path.dynamic.as_mut().unwrap().set_sp1(97, 103);
        let change = super::ModeChange { mode: mode::SKILL1, target: Some(2), x: 0, y: 0, path_type: None };
        ctx.lifecycle_transition(2, change, true);
    });

    // The animation uses the last path point (no steps), while a cast uses the stored aim.
    let reveal = area.init_unit_packets(&game, 0, 2);
    let MonsterPacket::ActionAt { action: 0x0C, target, position, .. } = decode(reveal.last().unwrap()).unwrap().unwrap().0 else {
        panic!("expected coordinate animation")
    };
    assert_eq!((target.x, target.y, position.x, position.y), (0, 0, 100, 100));
    area.st.combat.current_skill.insert(2, 1);
    let update = area.monster_update(&game, 0, 2, Some(0));
    assert!(matches!(ServerMessage::decode(&update[0]).unwrap(), ServerMessage::Cast(CastPacket::AtPoint { skill: 1, x: 97, y: 103, .. })));

    let unit = &area.st.units[2];
    assert_eq!(unit.target, Some(2));
    assert_eq!(unit.path.dynamic.as_ref().unwrap().target_unit, unit.path_target_ref());
    area.with_ctx(|ctx| ctx.end_animation(2));
    let unit = &area.st.units[2];
    assert_eq!((unit.mode, unit.target), (mode::NEUTRAL, None));
    assert_eq!(unit.path.dynamic.as_ref().unwrap().target_unit, None);
}

#[test]
fn monster_mode_target_visibility_is_per_recipient_on_reveal_and_update() {
    use d2_gs::monsters::{MonsterPacket, decode};

    let (mut game, mut area) = mode_observers();
    let monster = &mut area.st.units[2];
    monster.target = Some(0);
    monster.mode = mode::RUN;
    let path = monster.path.dynamic.as_mut().unwrap();
    path.path_type = 0;
    path.points = 1;
    path.path_points[0] = [96, 101];

    let far = area.init_unit_packets(&game, 1, 2);
    let near = area.init_unit_packets(&game, 0, 2);
    let MonsterPacket::Move { action: 0x17, position, .. } = decode(far.last().unwrap()).unwrap().unwrap().0 else {
        panic!("expected coordinate run")
    };
    assert_eq!((position.x, position.y), (96, 101));
    let MonsterPacket::MoveToTarget { action: 0x18, target, .. } = decode(near.last().unwrap()).unwrap().unwrap().0 else {
        panic!("expected targeted run")
    };
    assert_eq!((target.unit_type, target.id.0), (0, game.clients[0].guid));

    area.st.units[2].mode = mode::ATTACK1;
    area.st.units[2].do_update = true;
    let far = area.monster_update(&game, 1, 2, Some(1));
    let MonsterPacket::ActionAt { action: 0x0B, target, position, .. } = decode(&far[0]).unwrap().unwrap().0 else {
        panic!("expected coordinate attack")
    };
    assert_eq!((target.x, target.y, position.x, position.y), (96, 101, 100, 100));
    game.clients[1].adjacent_rooms.push(1);
    let near = area.monster_update(&game, 1, 2, Some(1));
    let MonsterPacket::TargetActionAt { action: 0x0A, target, .. } = decode(&near[0]).unwrap().unwrap().0 else {
        panic!("expected targeted attack")
    };
    assert_eq!((target.unit_type, target.id.0), (0, game.clients[0].guid));
    area.st.units[0].room = None;
    assert_eq!(area.monster_update(&game, 1, 2, Some(1))[0], far[0]);
    assert_eq!(area.st.units[2].target, Some(0));
}

#[test]
fn monster_reveal_can_target_a_unit_in_the_room_being_added() {
    let (mut game, mut area) = mode_observers();
    game.clients[1].adjacent_rooms.clear();
    area.st.units[0].room = Some(2);
    area.st.units[2].mode = mode::ATTACK1;
    area.st.units[2].target = Some(0);
    assert_eq!(area.init_unit_packets(&game, 1, 2).last().unwrap()[0], 0x6C);
}

#[test]
fn monster_reveal_seeds_pierce_index_and_each_neutral_send_advances_it() {
    use super::combat::cstat::PIERCE_IDX;

    let (game, mut area) = mode_observers();
    let monster = &mut area.st.units[2];
    monster.pos = (40_000, 30_000);
    monster.mode = mode::ATTACK1;
    monster.set(PIERCE_IDX, 17);
    assert_eq!(area.init_unit_packets(&game, 0, 2)[0][0], 0xAC);
    assert_eq!(area.st.units[2].stat(PIERCE_IDX), 4464);

    area.st.units[2].pos = (100, 101);
    area.st.units[2].mode = mode::NEUTRAL;
    assert_eq!(area.init_unit_packets(&game, 1, 2).last().unwrap()[0], 0x6D);
    assert_eq!(area.st.units[2].stat(PIERCE_IDX), 202);
    area.st.units[2].do_update = true;
    for recipient in 0..2 {
        let packets = area.monster_update(&game, recipient, 2, Some(recipient as UnitId));
        assert_eq!(packets[0][0], 0x6D);
        assert_eq!(area.st.units[2].stat(PIERCE_IDX), 203 + recipient as i32);
    }
    area.st.combat.current_skill.insert(2, 1);
    assert_eq!(area.monster_update(&game, 0, 2, Some(0))[0][0], 0x4D);
    assert_eq!(area.st.units[2].stat(PIERCE_IDX), 204);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn evil_hut_reveals_its_current_spawn_class_before_states() {
    use d2_gs::d2gs_messages::ServerMessage;

    let data = installed();
    let players = [(104, 100), (106, 100)];
    let mut area = data.area(Fixture::new(EXPANSION, &[(528, (100, 100)), (CLASS_ZOMBIE, (110, 100))], &players));
    let game = Game { clients: vec![client(0, players[0]), client(1, players[1])], ..Game::default() };
    for (index, spawn) in [(0, -1), (1, CLASS_ZOMBIE)] {
        monster_ai(&mut area, 2).ai.generic_spawner = spawn;
        let packets = area.init_unit_packets(&game, index, 2);
        assert_eq!([packets[0][0], packets[1][0], packets[2][0]], [0xAC, 0x98, 0xAA]);
        let ServerMessage::MinionSpawn(msg) = ServerMessage::decode(&packets[1]).unwrap() else { panic!("missing spawn class") };
        assert_eq!((msg.unit_id, msg.monstats), (0x20, spawn as u16));
    }
    monster_ai(&mut area, 3).ai.generic_spawner = CLASS_ZOMBIE;
    let packets = area.init_unit_packets(&game, 0, 3);
    assert_eq!([packets[0][0], packets[1][0]], [0xAC, 0xAA]);
}

/// A generic spawner selects an eligible class from the level roster.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn generic_spawner_takes_a_class_of_the_region_roster() {
    let data = installed();
    let table = data.table();
    let spawner = *data.with_ai(AI_GENERIC_SPAWNER).first().expect("a GenericSpawner class");
    // Fixture roster: the Blood Moor's mon1..mon3 classes (Levels.txt Blood Moor) and one
    // genericSpawn class.
    let generic = (0..table.len() as i32).find(|&c| table.ai(c).is_some_and(|r| r.flags[2] & 0x20 != 0)).expect("a genericSpawn class");
    let roster = [CLASS_ZOMBIE, 19, generic];
    let field = |class: i32| RegionField { class_id: class as u16, rarity: 1, count: 1, variants: [[0; 16]; 3] };
    let region = MonsterRegion { fields: roster.iter().map(|&c| field(c)).collect() };
    let mut area = data.area(Fixture { region, ..Fixture::new(EXPANSION, &[(spawner, (100, 100))], &[(104, 100)]) });
    monster_ai(&mut area, 1).ai.generic_spawner = -1;
    think(&mut area, 1);
    let picked = area.st.units[1].ai.as_ref().unwrap().ai.generic_spawner;
    let allowed: Vec<i32> = roster.iter().copied().filter(|&c| table.ai(c).is_some_and(|r| r.flags[2] & 0x20 != 0)).collect();
    assert!(allowed.contains(&picked), "picked {picked}, genericSpawn roster classes {allowed:?}\n{:#?}", area.st.events);
}

#[test]
fn door_check_refreshes_only_zero_velocity_paths_across_the_unit_width() {
    use crate::path::{COLLIDE_DOOR, COLLIDE_MONSTER, COLLIDE_UNIT_RELATED, COLLIDE_WALL};

    let rules = crate::monster::live_tests::fixture_rules();
    let spawn = SpawnSpec { guid: 32, x: 100, y: 100, seed: (1, 666), room: 0, class: None, creation_level: None };
    let mut area = Area::new(rules, &Game::default(), &[], &[spawn]);
    *area.st.map.cell_at_mut(101, 100).unwrap() |= COLLIDE_DOOR | 0x8000;
    *area.st.map.cell_at_mut(101, 101).unwrap() |= COLLIDE_WALL;
    let path = area.st.units[0].path.dynamic.as_mut().unwrap();
    path.collision_result = COLLIDE_WALL;
    assert_ne!(path.velocity, 0);
    let check = |area: &mut Area| with_view(area, 0, |v| v.path_collision_flags(ai_id(0)));
    assert_eq!(check(&mut area), u32::from(COLLIDE_WALL));

    area.st.units[0].path.dynamic.as_mut().unwrap().velocity = 0;
    let footprint = COLLIDE_MONSTER | COLLIDE_UNIT_RELATED;
    assert_eq!(check(&mut area), u32::from(footprint | COLLIDE_DOOR));
    assert_eq!(area.st.units[0].path.dynamic.as_ref().unwrap().collision_result, footprint | COLLIDE_DOOR);
    *area.st.map.cell_at_mut(101, 100).unwrap() &= !COLLIDE_DOOR;
    assert_eq!(check(&mut area), u32::from(footprint));
}

/// A blocked monster that can open doors searches for the nearest closed door.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_on_a_door_reaches_the_door_hooks() {
    let data = installed();
    let table = data.table();
    let class = (0..table.len() as i32)
        .find(|&c| table.ai(c).is_some_and(|r| r.flags[0] & 8 != 0) && c != 0)
        .expect("a class with opendoors");
    let mut area = data.area(Fixture::new(EXPANSION, &[(class, (100, 100))], &[(115, 100)]));
    let door = |monster_ok| LiveObject { guid: 0x80, class: 13, pos: (102, 100), size_x: 0, footprint: None, room: Some(ROOM), mode: 0, is_door: true, monster_ok };
    let id = area.add_object(door(false));
    assert_eq!(id, OBJECT_BASE);
    area.st.units[1].path.dynamic.as_mut().unwrap().collision_result = 0x800;
    assert_eq!(with_view(&mut area, 1, |v| v.nearest_door(ai_id(1), 9)), Some(OBJECT_BASE));
    assert_eq!(with_view(&mut area, 1, |v| v.call(B::IsDoor, &[OBJECT_BASE as i32])), 1);
    think(&mut area, 1);
    assert!(unported(&area).is_empty(), "no MonsterOK: no interaction");
    assert!(area.st.combat.summon.object_operates.is_empty(), "no MonsterOK: not queued");
    area.st.ai.objects[0].monster_ok = true;
    let path = area.st.units[1].path.dynamic.as_mut().unwrap();
    path.velocity = 0;
    path.collision_result = 0;
    *area.st.map.cell_at_mut(100, 100).unwrap() |= crate::path::COLLIDE_DOOR;
    think(&mut area, 1);
    assert!(unported(&area).is_empty(), "door interaction ported cleanly: {:?}", unported(&area));
    assert_eq!(area.st.combat.summon.object_operates, vec![(1, 0x80)]);
    assert_eq!(area.st.ai.objects[0].mode, 1, "closed door transitions to opening mode");
    // Reset door to closed to test range and open-door skip rules.
    area.st.ai.objects[0].mode = 0;
    // Squared distance 9 is not below 9; an open door (mode 1) is skipped.
    area.st.ai.objects[0].pos = (103, 100);
    assert_eq!(with_view(&mut area, 1, |v| v.nearest_door(ai_id(1), 9)), None);
    area.st.ai.objects[0].pos = (102, 100);
    area.st.ai.objects[0].mode = 1;
    assert_eq!(with_view(&mut area, 1, |v| v.nearest_door(ai_id(1), 9)), None);
}

#[test]
fn confuse_scan_only_relaxes_los_for_an_alerted_ally_on_the_same_grid() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags2 |= 1 << super::flag::IS_ATT;
    rules.ai.threat = 2;
    // The player keeps the room in the scan. Monsters are visited newest first, so the
    // alerted ally is seen before the player-aligned monster behind the wall.
    let game = Game { clients: vec![client(0, (120, 100))], ..Game::default() };
    let scanner = SpawnSpec { guid: 32, x: 100, y: 100, seed: (2, 666), room: ROOM, class: None, creation_level: None };
    let target = SpawnSpec { guid: 33, x: 115, ..scanner };
    let ally = SpawnSpec { guid: 34, x: 105, ..scanner };
    let mut area = Area::new(rules, &game, &[player_spec(0)], &[scanner, target, ally]);
    super::quest_hooks::set_alignment(&mut area.st, 2, 1, false);
    monster_ai(&mut area, 3).ai.set(8);
    *area.st.map.cell_at_mut(110, 100).unwrap() |= 4;
    let mut m = monster_ai(&mut area, 1).clone();
    m.id = ai_id(1);

    for (ally_grid, expected) in [(7, None), (3, Some(ai_id(2)))] {
        let coords = super::ai_view::LiveCoords {
            origin: [20, 20],
            entries: vec![(3, [100, 100, 105, 105]), (ally_grid, [105, 100, 125, 105])],
            cells: vec![0, 1, 1, 1, 1],
            stride: 5,
        };
        area.replace_coord_lists([(ROOM, coords)]);
        area.st.combat.summon.switch_ai.insert(1, (3, 0));
        m.seed = Seed::from_initial(2); // Keep the scanner hostile during Confuse.
        let found = with_view(&mut area, 1, |v| {
            assert!(v.collision_blocks(ai_id(2), m.id, 4));
            crate::monster::ai_scan::find_switch_ai_target(v, &mut m, true, false)
        });
        assert_eq!(found.map(|(id, _)| id), expected, "ally grid {ally_grid}");
    }
}

/// Check the target and both side points for a clear line under mask 0x805.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn line_of_hit_checks_use_the_area_collision() {
    let data = installed();
    let mut area = data.area(Fixture::new(CLASSIC, &[(CLASS_ZOMBIE, (100, 100))], &[(110, 100), (100, 110)]));
    let (zombie, first, second) = (ai_id(2), ai_id(0), ai_id(1));
    assert!(with_view(&mut area, 2, |v| v.can_hit_target(zombie, first)));
    for y in 90..=112 {
        *area.st.map.cell_at_mut(105, y).unwrap() |= 1;
    }
    assert!(!with_view(&mut area, 2, |v| v.can_hit_target(zombie, first)), "a wall across all three lines");
    assert_eq!(with_view(&mut area, 2, |v| v.call(B::TestIfMonsterCanHitTarget, &[zombie as i32, first as i32])), 0);
    assert_eq!(with_view(&mut area, 2, |v| v.call(B::TestCollisionByCoordinates, &[zombie as i32, 110, 100, 0x805])), 1);
    assert!(with_view(&mut area, 2, |v| v.can_hit_target(zombie, second)), "the second player stands clear");
    let alt = with_view(&mut area, 2, |v| v.los_alternative(zombie, first));
    assert_eq!(alt.map(|a| a.0), Some(second));
    for x in 90..=112 {
        *area.st.map.cell_at_mut(x, 105).unwrap() |= 1;
    }
    assert_eq!(with_view(&mut area, 2, |v| v.los_alternative(zombie, first)), None);
}

/// Koric aims past the target without changing path type or applying movement velocity.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn koric_charges_without_a_path() {
    let data = installed();
    let koric = data.table().ai(CLASS_KORIC).unwrap().clone();
    let skill = i32::from(koric.skills[0]);
    let (aip0, reach) = (i32::from(koric.aip[0][0]), i32::from(koric.aip[3][0]));
    let row = format!("skills {:?} sk_mode {:?} aip0..3 {:?}", koric.skills, koric.sk_mode, &koric.aip[..4]);
    // Stay outside melee range but within the first AI parameter. Size-2 units reduce the gap by
    // two.
    let gap = aip0 - 2;
    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_KORIC, (100, 100))], &[(100 + gap, 100)]));
    for _ in 0..100 {
        area.st.units[1].mode = mode::NEUTRAL;
        area.st.units[0].pos = (100 + gap, 100);
        area.st.units[1].pos = (100, 100);
        let path_type = area.st.units[1].path.dynamic.as_ref().unwrap().path_type;
        let skill_calls = calls_of(&area, B::SkillsGetSkillByEnum).len();
        think(&mut area, 1);
        let calls = calls_of(&area, B::SkillsGetSkillByEnum);
        if calls.len() == skill_calls {
            continue;
        }
        assert_eq!(calls.last().unwrap(), &vec![2, skill], "{row}");
        assert!(!calls_of(&area, B::SetCurrentSkill).is_empty());
        let unit = &area.st.units[1];
        let path = unit.path.dynamic.as_ref().unwrap();
        assert_eq!(path.path_type, path_type, "no path calculation ({row})");
        assert_eq!(unit.path.velocity, 0);
        assert_eq!(path.target, [(100 + gap + reach) as u16, 100], "aip3 subtiles past the target");
        assert_eq!(unit.mode, mode::NEUTRAL, "StartSequence is not in the live mode table");
        assert!(thinks(&area, 1).iter().all(|&f| f == "ThinkAncient"));
        return;
    }
    panic!("no charge in 100 thinks at gap {gap}: {row}");
}

/// Imp and Catapult Spotter decisions need other classes from the installed monster table.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn act5_monsters_think_against_the_whole_monstats_table() {
    let data = installed();
    let imp = *data.with_ai(AI_IMP).first().expect("an Imp class");
    let spotter = *data.with_ai(AI_CATAPULT_SPOTTER).first().expect("a CatapultSpotter class");
    let monsters = [(imp, (100, 100)), (spotter, (90, 90))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(106, 100)]));
    for _ in 0..30 {
        for unit in [1, 2] {
            area.st.units[unit as usize].mode = mode::NEUTRAL;
            think(&mut area, unit);
        }
        let arg0 = area.st.units[2].ai.as_ref().unwrap().ai.arg0;
        assert!((0..5).contains(&arg0), "spotter direction {arg0}");
    }
    assert!(thinks(&area, 1).contains(&"ThinkImp"), "{:#?}", area.st.events);
    assert!(thinks(&area, 2).contains(&"ThinkCatapultSpotter"), "{:#?}", area.st.events);
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));
}

// Blood Moor aggression.
//
// Basic AI skips its decision without a target. Ignore players in town and require distance strictly
// below the configured radius, defaulting to 35.

const CLASS_FALLEN: i32 = 0x13;
const CLASS_QUILL_RAT: i32 = 0x3F;
const AI_ZOMBIE: i16 = 3;
const AI_FALLEN: i16 = 6;
const AI_QUILL_RAT: i16 = 14;

/// Thinks `unit` `count` times from Neutral and returns each mode change with the unit's target
/// right after it.
fn think_from_neutral(area: &mut Area, unit: UnitId, count: usize) -> Vec<(u32, Option<UnitId>)> {
    let mut seen = Vec::new();
    for _ in 0..count {
        area.st.units[unit as usize].mode = mode::NEUTRAL;
        let before = area.st.events.len();
        think(area, unit);
        for e in &area.st.events[before..] {
            if let Event::Mode { unit: u, mode, .. } = *e
                && u == unit
            {
                seen.push((mode, area.st.units[unit as usize].target));
            }
        }
    }
    seen
}

/// A player 34 subtiles away falls within the default search radius for all three classes.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn blood_moor_rows_target_a_player_inside_the_default_ai_radius() {
    let data = installed();
    let table = data.table();
    let rows = [
        (CLASS_ZOMBIE, AI_ZOMBIE, "ThinkZombie"),
        (CLASS_FALLEN, AI_FALLEN, "ThinkFallen"),
        (CLASS_QUILL_RAT, AI_QUILL_RAT, "ThinkQuillRat"),
    ];
    let mut failures = Vec::new();
    for (class, ai, function) in rows {
        let row = table.ai(class).unwrap();
        assert_eq!((row.ai, row.aidist), (ai, [0, 0, 0]), "class {class:#x}");
        for (dx, town, targeted) in [(34, false, true), (35, false, false), (4, true, false)] {
            let monsters = [(class, (82, 100))];
            let players = [(82 + dx, 100)];
            let mut area = data.area(Fixture { town, ..Fixture::new(EXPANSION, &monsters, &players) });
            think(&mut area, 1);
            let expected: &[&str] = if targeted { &[function] } else { &[] };
            if thinks(&area, 1) != expected {
                failures.push(format!("{function} dx {dx} town {town}: thinks {:?}", thinks(&area, 1)));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// An ownerless Fallen skips the taunt branch and approaches a player seven subtiles away.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fallen_walks_to_a_near_player_and_attacks_it_once_engaged() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_FALLEN, (100, 100))], &[(107, 100)]));
    let seen = think_from_neutral(&mut area, 1, 1);
    assert_eq!(seen, [(mode::WALK, Some(0))], "{:#?}", area.st.events);

    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_FALLEN, (100, 100))], &[(101, 100)]));
    let seen = think_from_neutral(&mut area, 1, 80);
    assert!(seen.iter().all(|&(m, target)| [4, 5, 9].contains(&m) && target == Some(0)), "{seen:?}");
    assert!(seen.iter().any(|&(m, _)| m == 4) && seen.iter().any(|&(m, _)| m == 5), "{seen:?}");
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));
}

/// Quill Rats wander at range 10 or beyond. Inside that range a 35% roll can trigger a shot.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quill_rat_wanders_beyond_aip1_and_shoots_inside_it() {
    let data = installed();
    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_QUILL_RAT, (100, 100))], &[(112, 100)]));
    let seen = think_from_neutral(&mut area, 1, 30);
    assert!(seen.iter().all(|&(m, _)| m != 4 && m != 5), "{seen:?}");
    assert_eq!(thinks(&area, 1).len(), 30);

    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_QUILL_RAT, (100, 100))], &[(106, 100)]));
    let seen = think_from_neutral(&mut area, 1, 40);
    assert!(seen.iter().any(|&s| s == (5, Some(0))), "{seen:?}");
    assert!(seen.iter().all(|&(m, _)| m != 4), "not engaged at 6: {seen:?}");

    let mut area = data.area(Fixture::new(EXPANSION, &[(CLASS_QUILL_RAT, (100, 100))], &[(101, 100)]));
    assert_eq!(think_from_neutral(&mut area, 1, 1), [(4, Some(0))]);
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));
}

/// A successful leader taunt sends a new command to each Fallen minion.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fallen_taunt_sends_its_pack_at_the_player() {
    use crate::monster::ai::UNIT_MONSTER;
    let data = installed();
    let monsters = [(CLASS_FALLEN, (100, 100)), (CLASS_FALLEN, (100, 104))];
    let mut area = data.area(Fixture::new(EXPANSION, &monsters, &[(112, 100)]));
    let (leader, minion) = (1, 2);
    let leader_guid = area.st.units[leader as usize].guid;
    let minion_guid = area.st.units[minion as usize].guid;
    for unit in [leader, minion] {
        let ai = &mut monster_ai(&mut area, unit).ai;
        ai.owner_ex_guid = leader_guid;
        ai.owner_ex_type = UNIT_MONSTER;
    }
    area.st.combat.summon.minions.insert(leader, vec![minion_guid]);

    let mut taunted = false;
    for _ in 0..60 {
        if think_from_neutral(&mut area, leader, 1).iter().any(|&s| s == (mode::SKILL2, Some(0))) {
            taunted = true;
            break;
        }
        assert!(area.ai_ext().commands(minion).is_empty(), "no command before the taunt");
    }
    assert!(taunted, "the 30% taunt within 60 thinks\n{:#?}", area.st.events);
    assert_eq!(area.ai_ext().commands(minion), vec![[1, 0, 0, 0, 0]], "CreateMinion");
    assert_eq!(area.ai_ext().commands(leader), vec![[1, 0, 0, 0, 0]], "CreateAiCmdAndFill");

    assert_eq!(think_from_neutral(&mut area, minion, 1), [(mode::WALK, Some(0))], "the minion runs at the player");
    assert_eq!(think_from_neutral(&mut area, leader, 1), [(mode::WALK, Some(0))], "so does the leader");
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));
}

/// Check special skill mode rows for Diablo and Baal variants.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn special_mode_chart_skill_casts_end_and_neutral_spawns_think() {
    use crate::monster::anim::EVENT_END_ANIM;
    use crate::unit_timers::TimerFamily;
    const DIABLO: i32 = 243;
    const THRONE_BAAL: i32 = 543;
    const UBER_DIABLO: i32 = 0x2C1;
    const UBER_BAAL: i32 = 0x2C5;
    const DEMON_HOLE: i32 = 0x2C7;
    const BOSS: UnitId = 1;
    const AT: (i32, i32) = (100, 100);
    let data = installed();
    let mut fails: Vec<String> = Vec::new();
    let boss_area = |class: i32, extra: &[i32]| {
        let monsters = [(class, AT)];
        data.area(Fixture { extra, ..Fixture::new(EXPANSION, &monsters, &[(130, 100)]) })
    };

    for (class, anim_mode) in [(DIABLO, 10), (DIABLO, 11), (UBER_DIABLO, 10), (UBER_DIABLO, 11), (THRONE_BAAL, 10), (UBER_BAAL, 10)] {
        let mut area = boss_area(class, &[]);
        let chart = area.st.class_rules(BOSS).class.spl_get_mode_chart;
        let row = super::mode_table_row(class, chart, anim_mode);
        if chart == 0 || row == anim_mode {
            fails.push(format!("class {class} mode {anim_mode}: chart {chart}, row {row}"));
        }
        let now = area.st.frame as i32;
        area.with_ctx(|ctx| {
            let change = crate::monster::ai::ModeChange { mode: anim_mode, target: None, x: AT.0, y: AT.1, path_type: None };
            ctx.lifecycle_transition(BOSS, change, true);
        });
        let end = area.timers.pending_frame(TimerFamily::Monster, &BOSS, EVENT_END_ANIM);
        let actual = area.st.units[BOSS as usize].mode;
        if actual != anim_mode || end <= now {
            fails.push(format!("class {class} mode {anim_mode}: mode {actual}, end-of-animation event {end} at frame {now}"));
        }
    }
    for anim_mode in 0..16 {
        if super::mode_table_row(DIABLO, 0, anim_mode) != anim_mode {
            fails.push(format!("without the chart mode {anim_mode} moved rows"));
        }
    }

    let mut area = boss_area(UBER_DIABLO, &[DEMON_HOLE]);
    let now = area.st.frame as i32;
    match area.with_ctx(|ctx| ctx.spawn_monster_at_unit(BOSS, DEMON_HOLE, mode::NEUTRAL, 4, 0x40)) {
        Some(hole) => {
            let think = area.timers.pending_frame(TimerFamily::Monster, &hole, crate::monster::live::EVENT_AI_THINK);
            if area.st.units[hole as usize].mode != mode::NEUTRAL || think <= now {
                fails.push(format!("Neutral demon hole: mode {}, think {think} at frame {now}", area.st.units[hole as usize].mode));
            }
        }
        None => fails.push("the demon hole did not spawn".into()),
    }

    assert!(fails.is_empty(), "{fails:#?}");
}

#[path = "live_ai/baal_clone_tests.rs"]
mod baal_clone;

#[path = "live_ai/boss_teleport_tests.rs"]
mod boss_teleport;

#[path = "live_ai_uber_tests.rs"]
mod uber;

#[path = "assignment_tests.rs"]
mod assignment;

/// Huts and Nihlathak spawn the callback-selected class two subtiles along both axes in Neutral.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn hut_and_nihlathak_npc_spawn_the_class_callback_answers() {
    const BASE_NIHLATHAK_NPC: i32 = 526;
    const BASE_HUT: i32 = 528;
    const AI_SAND_MAGGOT_QUEEN: i16 = 66;
    const UNITFLAG_NOXP: u32 = 0x0400_0000;
    let data = installed();
    let table = data.table();
    let based: Vec<i32> = (0..table.len() as i32)
        .filter(|&c| table.ai(c).is_some_and(|r| matches!(i32::from(r.base_id), BASE_NIHLATHAK_NPC | BASE_HUT)))
        .collect();
    assert!(based.contains(&BASE_NIHLATHAK_NPC) && based.contains(&BASE_HUT), "own-base rows: {based:?}");
    let queens: Vec<i32> = based.iter().copied().filter(|&c| table.ai(c).unwrap().ai == AI_SAND_MAGGOT_QUEEN).collect();
    assert!(queens.is_empty(), "no installed Hut or Nihlathak NPC row thinks as the Sand Maggot Queen: {queens:?}");

    for class in [BASE_HUT, BASE_NIHLATHAK_NPC] {
        let mut area = data.area(Fixture { extra: &[CLASS_ZOMBIE], ..Fixture::new(EXPANSION, &[(class, (100, 100))], &[(104, 100)]) });
        let answer = with_view(&mut area, 1, |v| v.spawn_parameters(ai_id(1), Some(CLASS_ZOMBIE)));
        assert_eq!(answer, (CLASS_ZOMBIE, 102, 102, mode::NEUTRAL), "class {class} with a callback");
        assert!(unported(&area).is_empty(), "class {class}: {:?}", unported(&area));
        let answer = with_view(&mut area, 1, |v| v.spawn_parameters(ai_id(1), None));
        assert_eq!(answer, (0, 102, 102, mode::NEUTRAL), "class {class} without a callback");
        assert_eq!(unported(&area), ["MonsterGetSpawnParameters Hut / Nihlathak NPC base without a class callback"]);
    }

    // The generator's spawn phase creates a zombie worth no experience near (102, 102).
    let mut area = data.area(Fixture { extra: &[CLASS_ZOMBIE], ..Fixture::new(EXPANSION, &[(BASE_HUT, (100, 100))], &[(104, 100)]) });
    let hut = monster_ai(&mut area, 1);
    hut.ai.function = Some("ThinkSandMaggotQueen");
    hut.ai.generic_spawner = CLASS_ZOMBIE;
    hut.ai.arg0 = 0;
    hut.ai.arg1 = 1;
    hut.ai.arg2 = 0;
    let before = area.st.units.len();
    think(&mut area, 1);
    assert_eq!(thinks(&area, 1), ["ThinkSandMaggotQueen"], "{:#?}", area.st.events);
    assert!(unported(&area).is_empty(), "{:?}", unported(&area));
    let spawned: Vec<UnitId> = (before..area.st.units.len()).map(|u| u as UnitId).collect();
    assert_eq!(spawned.len(), 1, "{:#?}", area.st.events);
    let zombie = &area.st.units[spawned[0] as usize];
    assert_eq!(zombie.class_id, CLASS_ZOMBIE);
    assert_eq!(zombie.mode, mode::NEUTRAL);
    let asked: Vec<Vec<i32>> = calls_of(&area, B::SpawnMonsterAtRoomPos).into_iter().map(|a| a[1..].to_vec()).collect();
    assert_eq!(asked, [vec![102, 102, CLASS_ZOMBIE, mode::NEUTRAL as i32, 2, 0x42]], "spawned at {:?}", zombie.pos);
    let flags = with_view(&mut area, 1, |v| v.unit_flags(ai_id(spawned[0])));
    assert_ne!(flags & UNITFLAG_NOXP, 0, "NOXP spawn, flags {flags:#x}");
    let hut = monster_ai(&mut area, 1);
    assert_eq!((hut.ai.arg0, hut.ai.arg1, hut.ai.arg2), (1, 0, 1));
}

/// Spawn counts use the creation room's level even when the monster ends up in another level.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_monster_takes_the_region_of_the_level_it_was_created_for() {
    const CLASS: i32 = 361;
    const CONTAINING_LEVEL: i32 = 106;
    const CREATION_LEVEL: i32 = 107;
    let data = installed();
    let mut area = data.area(Fixture { extra: &[CLASS], ..Fixture::new(CLASSIC, &[], &[(104, 100)]) });
    let field = |class: i32, count: u8, right_hand: [u8; 3]| {
        let mut variants = [[0; 16]; 3];
        for (set, piece) in variants.iter_mut().zip(right_hand) {
            set[5] = piece;
        }
        RegionField { class_id: class as u16, rarity: 1, count, variants }
    };
    let containing = MonsterRegion { fields: vec![field(CLASS_ZOMBIE, 1, [0; 3])] };
    let creation = MonsterRegion { fields: vec![field(CLASS, 3, [2, 1, 3])] };
    area.set_level_regions([(CONTAINING_LEVEL, containing.clone()), (CREATION_LEVEL, creation.clone())]);
    let room = LiveRoom {
        rect: RECT,
        near: vec![ROOM],
        seed: Seed::from_words(ROOM_SEED.0, ROOM_SEED.1),
        town: false,
        los_draw: false,
        level: CONTAINING_LEVEL,
        populated: true,
    };
    area.set_rooms([(ROOM, room)]);
    let spawn = |guid: u32, creation_level: Option<i32>| SpawnSpec {
        guid,
        x: 100,
        y: 100,
        seed: (0xDBE7_1284, 666),
        room: ROOM,
        class: Some(CLASS),
        creation_level: creation_level.map(|id| super::CreationLevel { id, ..Default::default() }),
    };
    area.add_spawns(&Game::default(), &[spawn(0x40, Some(CREATION_LEVEL)), spawn(0x41, None)], 1);
    let components = |guid: u32| area.st.units.iter().find(|u| u.guid == guid).expect("spawned").components;
    let mut pack = [0; 16];
    pack[5] = 1;
    assert_eq!(components(0x40), pack);
    assert_eq!(components(0x41), [0; 16]);
    assert_eq!(area.st.level_regions[&CONTAINING_LEVEL], containing);
    assert_eq!(area.st.level_regions[&CREATION_LEVEL], creation);
}
