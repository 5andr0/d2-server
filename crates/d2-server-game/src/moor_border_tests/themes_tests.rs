//! Room themes, stand and rack drops, random grid items and javelin replacement. Skill tests cover
//! item targeting (0x06), golem load errors (0x17), town restrictions and description codes
//! 0x17..=0x25 and 0x2B..=0x30.

use std::{collections::HashMap, io, sync::Arc};

use crate::preset_resources::act1_town::moor_border::{
    populate_fns::{LevelObjectRng, PopulateHost, PopulateObject},
    themes::{
        ThemeHost, always_return_one, populate_grid_items, populate_grid_objects,
        roll_and_dispatch_populate_fn, roll_armor_stand, roll_weapon_rack,
    },
};
use crate::seed::Seed;

/// Synthetic room implementing both `PopulateHost` and `ThemeHost` for deterministic theme tests.
struct FakeThemeRoom {
    coords: [i32; 4],
    control: crate::preset_resources::act1_town::moor_border::room_population::ControlStream,
    room: Seed,
    rng: LevelObjectRng,
    cells: HashMap<[i32; 2], u16>,
    created_objects: Vec<(i32, [i32; 2])>,
    grid_items: Vec<[i32; 2]>,
    sizes: HashMap<i32, [i32; 2]>,
}

impl FakeThemeRoom {
    fn new(coords: [i32; 4], seed: u32, level_rooms: i32, rooms: i32) -> Self {
        let [xs, ys, xz, yz] = coords;
        let mut cells = HashMap::new();
        for y in ys..ys + yz {
            for x in xs..xs + xz {
                cells.insert([x, y], 0);
            }
        }
        let mut sizes = HashMap::new();
        sizes.insert(7, [1, 1]);
        sizes.insert(0x68, [2, 2]);
        sizes.insert(0x69, [2, 2]);
        sizes.insert(0x6a, [2, 2]);
        sizes.insert(0x6b, [2, 2]);
        Self {
            coords,
            control: crate::preset_resources::act1_town::moor_border::room_population::ControlStream::new(Seed::from_initial(seed)),
            room: Seed::from_initial(seed ^ 0x1234),
            rng: LevelObjectRng { level_rooms, rooms, ..LevelObjectRng::default() },
            cells,
            created_objects: Vec::new(),
            grid_items: Vec::new(),
            sizes,
        }
    }
}

impl PopulateHost for FakeThemeRoom {
    fn control(&mut self) -> &mut crate::preset_resources::act1_town::moor_border::room_population::ControlStream {
        &mut self.control
    }
    fn room_seed(&mut self) -> &mut Seed {
        &mut self.room
    }
    fn coords(&self) -> [i32; 4] {
        self.coords
    }
    fn check_vector(&mut self, [x, y]: [i32; 2], [vx, vy]: [i32; 2], mask: u16) -> u16 {
        if vx <= 1 && vy <= 1 {
            return self.cells.get(&[x, y]).copied().unwrap_or(0xffff) & mask;
        }
        let (l, b) = (x - (vx >> 1), y - (vy >> 1));
        let mut hit = 0;
        for yy in b..b + vy {
            for xx in l..l + vx {
                hit |= self.cells.get(&[xx, yy]).copied().unwrap_or(0xffff) & mask;
            }
        }
        hit
    }
    fn object(&self, class: i32) -> io::Result<PopulateObject> {
        let size = self.sizes.get(&class).copied().unwrap_or([1, 1]);
        Ok(PopulateObject { size, ..PopulateObject::default() })
    }
    fn create(&mut self, class: i32, at: [i32; 2]) -> io::Result<usize> {
        let idx = self.created_objects.len();
        self.created_objects.push((class, at));
        Ok(idx)
    }
    fn mode(&self, _unit: usize) -> usize {
        0
    }
    fn position(&self, unit: usize) -> [i32; 2] {
        self.created_objects[unit].1
    }
    fn set_targetable(&mut self, _unit: usize, _targetable: bool) {}
    fn shrine(&self, _unit: usize) -> i32 {
        0
    }
    fn set_shrine(&mut self, _unit: usize, _shrine: i32) {}
    fn set_class(&mut self, unit: usize, class: i32) {
        self.created_objects[unit].0 = class;
    }
    fn select_random_shrine_type(&mut self, _level: u32, _category: u8) -> io::Result<i32> {
        Ok(1)
    }
    fn level_rng(&mut self) -> &mut LevelObjectRng {
        &mut self.rng
    }
}

impl ThemeHost for FakeThemeRoom {
    fn spawn_grid_item(&mut self, at: [i32; 2]) {
        self.grid_items.push(at);
    }
}

#[test]
fn ga_object_populate_table_dispatch_and_thresholds() {
    assert_eq!(always_return_one(), 1);

    // Negative `level_rooms` returns 0 without drawing from control seed.
    let mut neg = FakeThemeRoom::new([100, 100, 20, 20], 77, -1, 1);
    let before = neg.control.words();
    assert_eq!(roll_and_dispatch_populate_fn(&mut neg, 0x7f).unwrap(), 0);
    assert_eq!(neg.control.words(), before);

    // Search deterministic seeds that exercise all 5 enabled entries (1, 2, 4, 5, 6) and
    // disabled entry 3 (and out-of-range choice 7) under `populate_mask = 0x7f`.
    let mut hit = [false; 8];
    for seed in 1..2000u32 {
        let mut probe = Seed::from_initial(seed);
        let roll = (probe.draw() % 100) as i32;
        if roll >= 22 {
            continue;
        }
        let picked = probe.draw_below(7) as usize;
        let choice = (picked + 1) as i32;
        let mut room = FakeThemeRoom::new([100, 100, 24, 24], seed, 20, 18); // density_pct = 10 -> cutoff 22
        let res = roll_and_dispatch_populate_fn(&mut room, 0x7f).unwrap();
        match choice {
            1 => {
                assert_eq!(res, 1);
                assert!(room.created_objects.is_empty() && room.grid_items.is_empty());
            }
            2 => {
                assert_eq!(res, 1);
                assert!(!room.created_objects.is_empty());
                assert!(room.created_objects.iter().all(|&(c, _)| c == 0x07 || c == 0x0b));
            }
            3 | 7 => {
                // Entry 3 is disabled. Choice 7 equals the enabled count and fails the strict upper
                // bound.
                assert_eq!(res, 0);
                assert!(room.created_objects.is_empty() && room.grid_items.is_empty());
            }
            4 => {
                assert_eq!(res, 1);
                assert!(!room.grid_items.is_empty());
            }
            5 | 6 => {
                assert_eq!(res, 1);
            }
            _ => unreachable!(),
        }
        hit[choice as usize] = true;
        if (1..=7).all(|c| hit[c]) {
            break;
        }
    }
    for c in 1..=7 {
        assert!(hit[c], "expected to hit theme choice {c}");
    }

    // With only bit 5 set, choice 6 exceeds the enabled count of 1, so the result is 0.
    for seed in 1..500u32 {
        let mut probe = Seed::from_initial(seed);
        if (probe.draw() % 100) < 12 {
            let mut room = FakeThemeRoom::new([100, 100, 24, 24], seed, 20, 1);
            assert_eq!(roll_and_dispatch_populate_fn(&mut room, 1 << 5).unwrap(), 0);
            break;
        }
    }
}

#[test]
fn grid_objects_grid_items_and_racks_match_expected_rules() {
    // Visit every second subtile and draw even at blocked borders. Spawn up to 32 objects of class
    // 0x0b when the low two bits are zero, otherwise 0x07.
    let mut room = FakeThemeRoom::new([100, 100, 30, 30], 42, 10, 1);
    let mut expected_seed = Seed::from_initial(42);
    let mut expected = Vec::new();
    'outer: for x in (100..131).step_by(2) {
        for y in (100..131).step_by(2) {
            let draw = expected_seed.draw();
            // A one-cell object requires both coordinates strictly between 102 and 129 and a clear
            // 3×3 neighborhood.
            if x > 102 && y > 102 && x < 129 && y < 129 {
                let class = if draw & 3 != 0 { 0x07 } else { 0x0b };
                expected.push((class, [x, y]));
                if expected.len() >= 32 {
                    break 'outer;
                }
            }
        }
    }
    assert_eq!(populate_grid_objects(&mut room).unwrap(), 1);
    assert_eq!(room.created_objects.len(), 32);
    assert_eq!(room.created_objects, expected);
    assert_eq!(room.control.words(), expected_seed.words());

    // The item grid starts one subtile in and visits every second subtile over at most 12 per axis.
    let mut item_room = FakeThemeRoom::new([200, 200, 30, 30], 99, 10, 1);
    assert_eq!(populate_grid_items(&mut item_room), 1);
    // x in {201, 203, 205, 207, 209, 211}, y in same; `spawn_collision_simple` requires x > 202,
    // y > 202 (and < 229) -> {203, 205, 207, 209, 211} x {203, 205, 207, 209, 211} = 25 items.
    assert_eq!(item_room.grid_items.len(), 25);
    assert_eq!(item_room.grid_items[0], [203, 203]);
    assert_eq!(*item_room.grid_items.last().unwrap(), [211, 211]);

    // Each stand or rack draws one low bit from the control seed and returns 1.
    let mut stand_room = FakeThemeRoom::new([100, 100, 24, 24], 123, 10, 1);
    let mut ref_seed = Seed::from_initial(123);
    let _ = ref_seed.draw();
    assert_eq!(roll_armor_stand(&mut stand_room).unwrap(), 1);
    assert_eq!(stand_room.control.words(), ref_seed.words());

    let mut rack_room = FakeThemeRoom::new([100, 100, 24, 24], 456, 10, 1);
    let mut ref_seed2 = Seed::from_initial(456);
    let _ = ref_seed2.draw();
    assert_eq!(roll_weapon_rack(&mut rack_room).unwrap(), 1);
    assert_eq!(rack_room.control.words(), ref_seed2.words());
}

#[test]
fn skilldesc_eval_desc_calc_value_passive_element_and_descmissile_codes() {
    use crate::monster::live::combat::{
        SkillRow,
        skills::{SkillCalc, SkillUnit},
    };

    struct FakeSkillUnit {
        seed: Seed,
    }

    impl SkillUnit for FakeSkillUnit {
        fn stat(&self, _id: u32) -> i32 {
            0
        }
        fn base_level(&self, _skill: i32) -> Option<i32> {
            Some(5)
        }
        fn total_level(&self, _skill: i32) -> i32 {
            5
        }
        fn seed(&mut self) -> &mut Seed {
            &mut self.seed
        }
        fn attack_rate(&self) -> i32 {
            0
        }
        fn is_player(&self) -> bool {
            true
        }
        fn missile_special_param(&mut self, missile_id: i32, param_id: u8, level: i32) -> i32 {
            // Encode `(missile_id, param_id, level)` so assertions verify exact routing.
            missile_id * 10_000 + i32::from(param_id) * 100 + level
        }
    }

    // Skill code blob: three literal expressions returning 17, 23, 31 (opcode 7 = i8 literal, 0 = end).
    let skill_code: Vec<u8> = vec![7, 17, 0, 7, 23, 0, 7, 31, 0];
    let mut row = SkillRow::default();
    row.passivestat = std::array::from_fn(|k| [0x156, 0x15A, 0x158].get(k).copied().unwrap_or(-1)); // fire min, cold max, light min
    row.passivecalc = std::array::from_fn(|k| [0, 3, 6].get(k).copied().unwrap_or(-1));
    row.descmissile = [Some(11), Some(22), Some(33)];

    let rows = [row];
    let mut unit = FakeSkillUnit { seed: Seed::from_initial(1) };
    let mut calc = SkillCalc::new(&rows, &skill_code, &mut unit);

    // Passive element codes 0x17..=0x19.
    assert_eq!(calc.param(0x17, 0, 5), 17);
    assert_eq!(calc.param(0x18, 0, 5), 23);
    assert_eq!(calc.param(0x19, 0, 5), 31);
    assert_eq!(calc.param(0x17, 0, 0), 0);

    // Scaled min/max elem damage and length (`0x1A..=0x22`, descmissile[0..=2]).
    assert_eq!(calc.param(0x1A, 0, 5), 11 * 10_000 + 0x13 * 100 + 5);
    assert_eq!(calc.param(0x1B, 0, 5), 11 * 10_000 + 0x14 * 100 + 5);
    assert_eq!(calc.param(0x1C, 0, 5), 11 * 10_000 + 0x15 * 100 + 5);
    assert_eq!(calc.param(0x1D, 0, 5), 22 * 10_000 + 0x13 * 100 + 5);
    assert_eq!(calc.param(0x1E, 0, 5), 22 * 10_000 + 0x14 * 100 + 5);
    assert_eq!(calc.param(0x1F, 0, 5), 22 * 10_000 + 0x15 * 100 + 5);
    assert_eq!(calc.param(0x20, 0, 5), 33 * 10_000 + 0x13 * 100 + 5);
    assert_eq!(calc.param(0x21, 0, 5), 33 * 10_000 + 0x14 * 100 + 5);
    assert_eq!(calc.param(0x22, 0, 5), 33 * 10_000 + 0x15 * 100 + 5);
    assert_eq!(calc.param(0x1A, 0, 0), 0);

    // Missile range codes 0x23..=0x25 also accept nonpositive levels.
    assert_eq!(calc.param(0x23, 0, 0), 11 * 10_000 + 0x1C * 100);
    assert_eq!(calc.param(0x24, 0, 4), 22 * 10_000 + 0x1C * 100 + 4);
    assert_eq!(calc.param(0x25, 0, 4), 33 * 10_000 + 0x1C * 100 + 4);

    // Unshifted elemental damage codes 0x2B..=0x30 use integer division by 3 for the missile index.
    assert_eq!(calc.param(0x2B, 0, 5), 11 * 10_000 + 0x16 * 100 + 5);
    assert_eq!(calc.param(0x2D, 0, 5), 11 * 10_000 + 0x16 * 100 + 5); // (0x2D - 0x2B) / 3 == 0
    assert_eq!(calc.param(0x2F, 0, 5), 22 * 10_000 + 0x16 * 100 + 5); // (0x2F - 0x2B) / 3 == 1
    assert_eq!(calc.param(0x2C, 0, 5), 11 * 10_000 + 0x17 * 100 + 5);
    assert_eq!(calc.param(0x2E, 0, 5), 11 * 10_000 + 0x17 * 100 + 5); // (0x2E - 0x2C) / 3 == 0
    assert_eq!(calc.param(0x30, 0, 5), 22 * 10_000 + 0x17 * 100 + 5); // (0x30 - 0x2C) / 3 == 1
    assert!(calc.unported.is_empty(), "unexpected unported codes: {:?}", calc.unported);
}

fn minimal_rules(expansion: bool) -> crate::monster::live::Rules {
    use crate::monster::{
        ai::MonStatsAi,
        live::Rules,
        states::StateRules,
        tables::{ExperienceTable, MonClass},
    };
    Rules {
        difficulty: 0,
        expansion,
        multiplayer: false,
        class: MonClass::default(),
        ai: MonStatsAi::default(),
        monlvl: Vec::new(),
        experience: ExperienceTable::from_rows(vec![[99; 8], [0; 8]]),
        monster_anims: Vec::new(),
        player_attack: Vec::new(),
        states: StateRules::default(),
        native_d2r: false,
        cold_divisor: 1,
    }
}

fn minimal_player_spec(client: usize) -> crate::monster::live::PlayerSpec {
    crate::monster::live::PlayerSpec {
        client,
        strength: 30,
        dexterity: 30,
        armor_class: 10,
        tohit: 10,
        tohit_factor: 20,
        seed: (11, 22),
        vitality: 25,
        energy: 25,
        stats: &[],
    }
}

#[test]
fn load_golem_error_0x17_and_town_return_idle_mode_without_unported() {
    use crate::egress::{
        frame::{Client, Game},
        vitals::PlayerVitals,
    };
    use crate::monster::live::{
        Area,
        combat::{CombatRules, SkillRow, merc_load::MercEvent, pmode},
    };

    let mut game = Game::default();
    let client = Client {
        guid: 1,
        class: 2, // Necromancer
        unit: Some(PlayerVitals { position: (100, 100), ..PlayerVitals::default() }),
        ..Client::default()
    };
    game.clients.push(client);
    let mut area = Area::new(minimal_rules(true), &game, &[minimal_player_spec(0)], &[]);

    let mut skills = vec![SkillRow::default(); 95];
    // Disable town use for Iron Golem (90) to exercise the movement fallback.
    skills[90].flags = 0;
    let mut combat = CombatRules::default();
    combat.skills = Arc::new(skills);
    area.st.combat.rules = Some(combat);

    // 1. Missing Iron Golem skill -> `Err(0x17)` and `MercEvent::GolemLoadError { client: 0, code: 0x17 }`.
    assert_eq!(area.respawn_iron_golem(&game, 0, 777), Err(0x17));
    assert!(area.st.combat.merc.log.contains(&MercEvent::GolemLoadError { client: 0, code: 0x17 }));
    assert!(!area.st.combat.merc.log.iter().any(|e| matches!(e, MercEvent::Unported { .. })));

    // With Iron Golem learned and no room assigned, the town restriction clears the current skill
    // and returns the player to town neutral mode (5).
    area.st.combat.merc.log.clear();
    area.set_learned_skills(0, &[(90, 3)]);
    let owner = area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    area.st.units[owner as usize].mode = pmode::CAST;
    assert_eq!(area.respawn_iron_golem(&game, 0, 777), Ok(None));
    assert!(!area.st.combat.current_skill.contains_key(&owner));
    assert_eq!(area.st.units[owner as usize].mode, pmode::TOWN_NEUTRAL);
    assert!(!area.st.combat.merc.log.iter().any(|e| matches!(e, MercEvent::Unported { .. })));
}

#[test]
fn scmd_0x06_attack_and_throw_on_object_rejected_without_unported() {
    use crate::egress::{
        frame::{Client, Game},
        vitals::PlayerVitals,
    };
    use crate::monster::live::{
        Area, Event,
        combat::{Arms, CombatRules, SkillRow, pmode, skill},
    };

    let mut game = Game::default();
    game.clients.push(Client {
        guid: 1,
        class: 1, // Sorceress
        unit: Some(PlayerVitals { position: (100, 100), ..PlayerVitals::default() }),
        ..Client::default()
    });
    let mut area = Area::new(minimal_rules(true), &game, &[minimal_player_spec(0)], &[]);
    let mut skills = vec![SkillRow::default(); 50];
    // Attack (0) and Throw (2) have `InGame` (0x400) but do NOT have `TargetItem` (bit 27).
    skills[skill::ATTACK as usize].flags = 0x400;
    skills[skill::ATTACK as usize].anim = 7;
    skills[skill::THROW as usize].flags = 0x400;
    skills[skill::THROW as usize].anim = 11;
    // Telekinesis (43) has `InGame` (0x400) + `TargetItem` (bit 27) and cast anim (10).
    skills[43].flags = 0x400 | (1 << 27);
    skills[43].anim = 10;
    let mut combat = CombatRules::default();
    combat.skills = Arc::new(skills);
    area.st.combat.rules = Some(combat);

    let player = 0;
    area.st.combat.arms.insert(player, Arms::default());
    area.st.combat.summon.set_skill_object(500, (105, 105), true);

    // Attack and Throw fail the item-target check without reporting unsupported behavior.
    for s in [skill::ATTACK, skill::THROW] {
        area.st.combat.left_skill.insert(player, s);
        area.with_ctx(|ctx| ctx.skill_on_object_hand(player, true, 500));
        assert_eq!(area.st.units[player as usize].mode, pmode::NEUTRAL);
    }
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { .. })));

    // Skill with `TargetItem` set (43) -> accepted and starts casting on the object.
    area.st.combat.skill_levels.entry(player).or_default().insert(43, 1);
    area.st.combat.right_skill.insert(player, 43);
    area.with_ctx(|ctx| ctx.skill_on_object_hand(player, false, 500));
    assert_eq!(area.st.units[player as usize].mode, pmode::CAST);
    assert_eq!(area.st.combat.summon.object_target.get(&player), Some(&500));
    assert!(!area.st.events.iter().any(|e| matches!(e, Event::Unported { .. })));
}

fn pop_start(seed: u32) -> crate::preset_resources::act1_town::moor_border::room_population::PopulationStart {
    crate::preset_resources::act1_town::moor_border::room_population::PopulationStart {
        game_seed: Seed::from_initial(seed),
        region_seed: seed.wrapping_mul(37).wrapping_add(1),
        control_draw: seed.wrapping_mul(101).wrapping_add(7),
        guids: [0; 3],
    }
}

/// Real installed-MPQ verification across Act I (Tower Cellar 1-5, Catacombs 1-4) and Act III
/// (Lower Kurast, Kurast Bazaar, Upper Kurast, Durance of Hate 1-3) themed levels:
/// zero `"special object theme populate entry"` unsupported errors and deterministic population.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn themed_levels_across_acts_populate_cleanly_and_deterministically() {
    use crate::data_source::DataSource;
    use crate::live_handoff::LiveGame;
    use crate::world::generated::{World, WorldSource};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut archives = DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let live = LiveGame { difficulty: 0, expansion: true, multiplayer: true };

    // Act I: Forgotten Tower (0x15..=0x19) and Catacombs (0x22..=0x25) across two runs for determinism.
    let mut act1_snapshots = Vec::new();
    for _ in 0..2 {
        let (source, stage) = WorldSource::generate_for_difficulty(&mut archives, 7, 0).unwrap();
        let mut world = World::new(&source, stage, pop_start(100), live).unwrap();
        let mut map = world.map.take().unwrap();
        let mut themed_rooms = 0usize;
        for room in 0..world.rooms.len() {
            if matches!(world.rooms[room].level, 0x15..=0x19 | 0x22..=0x25) {
                world.swap_active(&mut map, None, Some(room)).unwrap();
                themed_rooms += 1;
            }
        }
        assert!(themed_rooms > 0, "expected Tower/Catacombs rooms");
        world.init_new_rooms(&mut map).unwrap();
        let objects: Vec<(i32, [i32; 2])> = world.objects.iter().map(|o| (o.class, o.position)).collect();
        act1_snapshots.push((objects, world.population.grid_items.clone()));
    }
    assert_eq!(act1_snapshots[0], act1_snapshots[1], "Act I themed population must be deterministic");

    // Act III: Lower Kurast (0x4f), Kurast Bazaar (0x50), Upper Kurast (0x51), Durance 1-3 (0x64..=0x66).
    let (source3, stage3) = WorldSource::generate_act3_for_difficulty(&mut archives, 7, 0).unwrap();
    let mut world3 = World::new(&source3, stage3, pop_start(200), live).unwrap();
    let mut map3 = world3.map.take().unwrap();
    let mut act3_rooms = 0usize;
    for room in 0..world3.rooms.len() {
        if matches!(world3.rooms[room].level, 0x4f | 0x50 | 0x51 | 0x64..=0x66) {
            world3.swap_active(&mut map3, None, Some(room)).unwrap();
            act3_rooms += 1;
        }
    }
    assert!(act3_rooms > 0, "expected Lower Kurast / Bazaar / Upper Kurast / Durance rooms");
    world3.init_new_rooms(&mut map3).unwrap();
    assert!(!world3.objects.is_empty(), "Act III themed levels populated objects cleanly");
}

/// Check stand (19), rack (20) and grid item drops with installed tables, then verify javelin
/// replacement packets against the live inventory.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn armor_stand_weapon_rack_grid_item_drops_and_live_throw_reequip() {
    use crate::{
        data_source::DataSource,
        egress::{
            frame::{Client, Game},
            vitals::PlayerVitals,
        },
    };
    use crate::live_handoff::LiveGame;
    use crate::{
        item::{
            equip::body,
            generate::{mode as item_mode, stat as item_stat},
            ground::{Loot, LootData},
            pickup::{PAGE_INVENTORY, Update},
        },
        monster::live::{Area, combat::{cstat, item_bridge::sync_arms}},
        world::{
            generated::{World, WorldSource},
            object_effects::drain_object_requests,
            object_ops::{ObjectRequest, OperateContext},
        },
    };

    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut archives = DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let (source, stage) = WorldSource::generate_for_difficulty(&mut archives, 3, 0).unwrap();
    let live = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
    let mut world = World::new(&source, stage, pop_start(11), live).unwrap();
    let mut map = world.map.take().unwrap();
    let moor_room = (0..world.rooms.len()).find(|&r| world.rooms[r].level == 2).expect("Blood Moor room");
    world.swap_active(&mut map, None, Some(moor_room)).unwrap();
    world.init_new_rooms(&mut map).unwrap();

    let origin = [world.rooms[moor_room].origin[0] * 5 + 10, world.rooms[moor_room].origin[1] * 5 + 10];
    let stand_guid = world.create_object(&mut map, 0x68, origin, moor_room, 0).unwrap();
    let rack_guid = world.create_object(&mut map, 0x6a, [origin[0] + 4, origin[1]], moor_room, 0).unwrap();
    assert_eq!(world.object(stand_guid).unwrap().shape.operate, 19);
    assert_eq!(world.object(rack_guid).unwrap().shape.operate, 20);

    let mut game = Game::default();
    game.clients.push(Client {
        client_no: 1,
        guid: 1,
        class: 0, // Amazon
        level: 20,
        room: Some(moor_room as u32),
        unit: Some(PlayerVitals { position: (origin[0] as u32, origin[1] as u32), ..PlayerVitals::default() }),
        ..Client::default()
    });
    let (rules, classes) = world.roster_rules().unwrap();
    let mut area = Area::with_map(rules, classes, &game, &[minimal_player_spec(0)], &[], world.region(), map);
    area.st.combat.rules = Some((*world.combat).clone());
    let loot_data = Arc::new(LootData::load(&mut archives).unwrap());
    area.st.loot = Some(Loot::new(Arc::clone(&loot_data), 77));

    // Operate Armor Stand (19) and Weapon Rack (20).
    let mut no_key = || false;
    let mut no_well = |_| false;
    let mut ctx = OperateContext {
        client: 0,
        player_guid: 1,
        player_class: 0,
        hand_item: false,
        trade_busy: false,
        in_town: false,
        tick: 1000,
        has_gem: false,
        consume_key: &mut no_key,
        apply_well_healing: &mut no_well,
    };
    let out_stand = world.operate_object(area.map_mut(), stand_guid, &mut ctx).unwrap();
    assert!(out_stand.result);
    assert_eq!(world.object(stand_guid).unwrap().mode, 2);
    assert!(!world.object(stand_guid).unwrap().targetable);

    let out_rack = world.operate_object(area.map_mut(), rack_guid, &mut ctx).unwrap();
    assert!(out_rack.result);
    assert_eq!(world.object(rack_guid).unwrap().mode, 2);
    assert!(!world.object(rack_guid).unwrap().targetable);

    // Queue the same request as an item grid.
    world.object_requests.push(ObjectRequest::GridItem { room: moor_room, pos: [origin[0] + 2, origin[1] + 2] });

    drain_object_requests(&mut world, &mut area, &mut game).unwrap();
    let loot = area.st.loot.as_ref().unwrap();
    let tables = &loot.data.tables;
    assert_eq!(loot.items.len(), 3, "Armor Stand + Weapon Rack + GridItem should drop 3 items");
    let armor_guid = loot.items[0].item.guid;
    let armor_class = loot.items[0].item.class_id as usize;
    assert!(
        (tables.weapons..tables.weapons + tables.armor).contains(&armor_class),
        "Armor Stand dropped non-armor class {armor_class}"
    );
    let weapon_class = loot.items[1].item.class_id as usize;
    assert!(weapon_class < tables.weapons, "Weapon Rack dropped non-weapon class {weapon_class}");

    // Clicking an already-opened Armor Stand / Weapon Rack drops nothing further.
    let out_again = world.operate_object(area.map_mut(), stand_guid, &mut ctx).unwrap();
    assert!(out_again.result);
    assert!(world.object_requests.is_empty());

    // Attack and Throw (0x06) fail the item-target check on dropped items without reporting
    // unsupported behavior.
    let player = 0;
    area.st.combat.arms.insert(player, Default::default());
    for s in [crate::monster::live::combat::skill::ATTACK, crate::monster::live::combat::skill::THROW] {
        area.st.combat.left_skill.insert(player, s);
        area.with_ctx(|ctx| ctx.skill_on_ground_item_hand(player, true, armor_guid));
        assert_eq!(area.st.units[player as usize].mode, crate::monster::live::combat::pmode::NEUTRAL);
    }

    // Exhausting a javelin stack removes it (0x9D action 8) and equips a stored stack (action
    // 0x14).
    area.st.units[player as usize].set(crate::monster::live::stat::LEVEL, 20);
    area.st.units[player as usize].set(crate::monster::live::stat::STRENGTH, 50);
    area.st.units[player as usize].set(crate::monster::live::stat::DEXTERITY, 50);

    let (jav_guid, sword_guid) = {
        let loot = area.st.loot.as_mut().unwrap();
        let jg = loot.place(&mut crate::path::CollisionMap::default(), *b"jav ", (origin[0], origin[1]), moor_room as u32, true, None).unwrap();
        let ji = loot.find(jg).unwrap();
        let mut jav = loot.take_from_ground(&mut crate::path::CollisionMap::default(), ji);
        jav.mode = item_mode::EQUIPMENT;
        jav.body_loc = body::RIGHT_ARM;
        jav.quality = 2;
        jav.set(item_stat::QUANTITY, 0);
        let sg = loot.place(&mut crate::path::CollisionMap::default(), *b"ssd ", (origin[0], origin[1]), moor_room as u32, true, None).unwrap();
        let si = loot.find(sg).unwrap();
        let mut sword = loot.take_from_ground(&mut crate::path::CollisionMap::default(), si);
        sword.mode = item_mode::CONTAINER;
        sword.page = PAGE_INVENTORY;
        sword.pos = (0, 0);
        let inv = loot.inventory(0);
        inv.player_guid = 1;
        inv.class_id = Some(0);
        inv.expansion = true;
        inv.weapon_guid = Some(sg);
        inv.items.push(jav);
        inv.items.push(sword);
        (jg, sg)
    };
    sync_arms(&mut area.st, player);
    area.st.combat.arms.get_mut(&player).unwrap().weapon.as_mut().unwrap().stats.insert(cstat::QUANTITY, 0);
    area.with_ctx(|ctx| ctx.check_weapon_quantity(player));

    assert_eq!(area.st.combat.reloads.len(), 1);
    assert_eq!(area.st.combat.reloads[0].removed, jav_guid);
    assert_eq!(area.st.combat.reloads[0].reequipped, Some(sword_guid));
    let inv = &area.st.loot.as_ref().unwrap().inventories[0];
    assert!(
        inv.updates.iter().any(|&(g, u)| g == jav_guid && matches!(u, Update::Ex(8) | Update::UnitEx(8))),
        "expected 0x9D action 8 take, got {:?}",
        inv.updates
    );
    assert!(
        inv.updates.iter().any(|&(g, u)| g == sword_guid && matches!(u, Update::Ex(0x14) | Update::UnitEx(0x14))),
        "expected 0x9D action 0x14 reequip, got {:?}",
        inv.updates
    );
    assert!(!area.st.events.iter().any(|e| matches!(e, crate::monster::live::Event::Unported { .. })));
}
